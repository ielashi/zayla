//! How much password work the server takes on at once.
//!
//! Checking or making an argon2id hash takes 64 MiB, and anyone who can reach
//! the sign-in page can ask for one. Every hash the server computes goes
//! through [`PasswordLimits`]: a few run at once, a few more wait, and the
//! rest are refused without hashing.
//!
//! Repeated wrong passwords also slow sign-in down, for everyone alike: a
//! request says nothing about who sent it that can be trusted, since headers
//! can be forged and behind a proxy the address is the proxy's. So the delay
//! is short and capped, and there is no lockout. Someone who keeps every place
//! taken can still have others refused for as long as they keep at it; passkeys
//! and sessions don't come through here, so those stay a way in.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use axum::http::StatusCode;
use axum::http::header::RETRY_AFTER;
use axum::response::{IntoResponse, Response};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::task::{JoinError, spawn_blocking};

use crate::auth::internal;
use crate::error;

/// How many hashes are computed at once, across the whole server.
const HASHING: usize = 2;

/// How many sign-ins may be under way at once, waiting ones included. One that
/// waits costs next to nothing, and the fewer the places, the easier it is to
/// take them all and keep the owner out, so there are more than for the rest.
const SIGN_INS: usize = 32;

/// How many other pieces of password work (changing a password, finishing
/// Setup) may be under way at once, waiting ones included. They are counted
/// apart from sign-ins, so that a crowd at the sign-in page can't keep out
/// someone who is already signed in.
const OTHERS: usize = 4;

/// How many wrong passwords in a row are answered before sign-in slows down,
/// so a few typos cost nothing.
const FREE_TRIES: u32 = 5;

/// How long a sign-in waits once it slows down, doubling with each wrong
/// password up to [`LONGEST_DELAY`].
const FIRST_DELAY: Duration = Duration::from_millis(500);

const LONGEST_DELAY: Duration = Duration::from_secs(2);

/// How long to tell someone who was refused to wait, in seconds.
const RETRY_AFTER_SECONDS: &str = "3";

/// Why password work gave no answer.
#[derive(Debug)]
pub(crate) enum NotDone {
    /// Too much is under way already. Nothing was hashed.
    TooMany,
    /// The work itself failed.
    Failed(JoinError),
}

impl IntoResponse for NotDone {
    fn into_response(self) -> Response {
        match self {
            NotDone::TooMany => (
                [(RETRY_AFTER, RETRY_AFTER_SECONDS)],
                error(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Too many password attempts right now. Try again in a few seconds.",
                ),
            )
                .into_response(),
            NotDone::Failed(e) => internal(e),
        }
    }
}

/// The server's one allowance of password work.
pub(crate) struct PasswordLimits {
    hashing: Arc<Semaphore>,
    sign_ins: Arc<Semaphore>,
    others: Arc<Semaphore>,
    /// Wrong passwords since the last right one.
    wrong_in_a_row: Arc<AtomicU32>,
}

impl Default for PasswordLimits {
    fn default() -> Self {
        PasswordLimits {
            hashing: Arc::new(Semaphore::new(HASHING)),
            sign_ins: Arc::new(Semaphore::new(SIGN_INS)),
            others: Arc::new(Semaphore::new(OTHERS)),
            wrong_in_a_row: Arc::default(),
        }
    }
}

impl PasswordLimits {
    /// Check a sign-in's password with `check`, which gives whose it is, after
    /// a delay when the last ones were wrong. The delay comes before the check,
    /// so hanging up early gains nothing. Meanwhile the sign-in holds a place
    /// among the [`SIGN_INS`], but keeps no hash from running.
    pub(crate) async fn sign_in<T: Send + 'static>(
        &self,
        check: impl FnOnce() -> Option<T> + Send + 'static,
    ) -> Result<Option<T>, NotDone> {
        let place = place_in(&self.sign_ins)?;
        let delay = delay_after(self.wrong_in_a_row.load(Ordering::Relaxed));
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
        let wrong_in_a_row = self.wrong_in_a_row.clone();
        // Counted with the check, so it counts even if the client has gone.
        self.hash(place, move || {
            let whose = check();
            if whose.is_some() {
                wrong_in_a_row.store(0, Ordering::Relaxed);
            } else {
                wrong_in_a_row.fetch_add(1, Ordering::Relaxed);
            }
            whose
        })
        .await
    }

    /// Do any other work that hashes a password.
    pub(crate) async fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, NotDone> {
        let place = place_in(&self.others)?;
        self.hash(place, work).await
    }

    /// Do `work` once fewer than [`HASHING`] others are being done. A request
    /// dropped before then leaves the queue. One dropped after can't stop the
    /// work, so the work itself holds the permits until it ends.
    async fn hash<T: Send + 'static>(
        &self,
        place: OwnedSemaphorePermit,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, NotDone> {
        let hashing = self.hashing.clone().acquire_owned().await;
        let hashing = hashing.expect("the semaphore is never closed");
        spawn_blocking(move || {
            let _held = (hashing, place);
            work()
        })
        .await
        .map_err(NotDone::Failed)
    }
}

/// How long a sign-in waits after this many wrong passwords in a row.
fn delay_after(wrong: u32) -> Duration {
    let Some(doublings) = wrong.checked_sub(FREE_TRIES) else {
        return Duration::ZERO;
    };
    FIRST_DELAY
        .saturating_mul(2u32.saturating_pow(doublings))
        .min(LONGEST_DELAY)
}

/// A place in `queue`, if it has one left.
fn place_in(queue: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, NotDone> {
    queue
        .clone()
        .try_acquire_owned()
        .map_err(|_| NotDone::TooMany)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc::{Receiver, Sender, channel};

    use tokio::task::{JoinHandle, yield_now};
    use tokio::time::Instant;

    use super::*;

    /// Let every task that can go on do so.
    async fn settle() {
        for _ in 0..100 {
            yield_now().await;
        }
    }

    /// Work that has begun when this returns, and ends when its sender is
    /// used or dropped.
    async fn held_work(limits: &Arc<PasswordLimits>) -> (JoinHandle<()>, Sender<()>) {
        let (release, released): (_, Receiver<()>) = channel();
        let (begin, begun) = tokio::sync::oneshot::channel();
        let limits = limits.clone();
        let task = tokio::spawn(async move {
            let work = move || {
                let _ = begin.send(());
                let _ = released.recv();
            };
            limits.run(work).await.unwrap();
        });
        begun.await.unwrap();
        (task, release)
    }

    #[tokio::test]
    async fn a_third_hash_waits_for_the_work_of_a_request_that_was_dropped() {
        let limits = Arc::new(PasswordLimits::default());
        let (first, end_first) = held_work(&limits).await;
        let (second, _end_second) = held_work(&limits).await;
        // Both clients go away. Their hashes are still being computed.
        first.abort();
        second.abort();
        settle().await;

        let ended = Arc::new(AtomicUsize::new(0));
        let third = tokio::spawn({
            let (limits, ended) = (limits.clone(), ended.clone());
            async move { limits.run(move || ended.load(Ordering::SeqCst)).await }
        });
        settle().await;
        // Long enough for a third that didn't wait to have looked.
        std::thread::sleep(Duration::from_millis(20));
        ended.store(1, Ordering::SeqCst);
        end_first.send(()).unwrap();
        assert_eq!(third.await.unwrap().unwrap(), 1);
    }

    #[tokio::test]
    async fn work_past_the_queue_is_refused_without_being_done() {
        let limits = Arc::new(PasswordLimits::default());
        let running = [held_work(&limits).await, held_work(&limits).await];
        let waiting: Vec<_> = (0..2)
            .map(|_| {
                let limits = limits.clone();
                tokio::spawn(async move { limits.run(|| ()).await })
            })
            .collect();
        settle().await;

        let refused = limits.run(|| panic!("hashed anyway")).await;
        assert!(matches!(refused, Err(NotDone::TooMany)));

        // Those already waiting are answered, and there is room again.
        drop(running);
        for task in waiting {
            task.await.unwrap().unwrap();
        }
        limits.run(|| ()).await.unwrap();
    }

    #[tokio::test]
    async fn sign_ins_have_a_queue_of_their_own() {
        let limits = Arc::new(PasswordLimits::default());
        let running = [held_work(&limits).await, held_work(&limits).await];
        let sign_ins: Vec<_> = (0..32)
            .map(|_| {
                let limits = limits.clone();
                tokio::spawn(async move { limits.sign_in(|| Some(())).await })
            })
            .collect();
        settle().await;
        let refused = limits.sign_in(|| -> Option<()> { panic!("hashed anyway") });
        assert!(matches!(refused.await, Err(NotDone::TooMany)));

        let other = tokio::spawn({
            let limits = limits.clone();
            async move { limits.run(|| ()).await }
        });
        settle().await;
        drop(running);
        other.await.unwrap().unwrap();
        for task in sign_ins {
            assert!(task.await.unwrap().unwrap().is_some());
        }
    }

    /// How long a sign-in with a wrong password takes, on the tests' clock,
    /// which stands still while a hash is computed.
    async fn wrong_password(limits: &PasswordLimits) -> Duration {
        let asked = Instant::now();
        assert!(limits.sign_in(|| None::<()>).await.unwrap().is_none());
        asked.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn repeated_wrong_passwords_are_slowed_down_only_so_far() {
        let limits = PasswordLimits::default();
        let mut took = Vec::new();
        for _ in 0..10 {
            took.push(wrong_password(&limits).await.as_millis());
        }
        assert_eq!(took, [0, 0, 0, 0, 0, 500, 1000, 2000, 2000, 2000]);
    }

    #[tokio::test(start_paused = true)]
    async fn the_right_password_ends_the_slowing_down() {
        let limits = PasswordLimits::default();
        for _ in 0..8 {
            wrong_password(&limits).await;
        }
        assert!(limits.sign_in(|| Some(())).await.unwrap().is_some());
        assert_eq!(wrong_password(&limits).await, Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn a_sign_in_being_slowed_down_keeps_no_hash_from_running() {
        let limits = Arc::new(PasswordLimits::default());
        for _ in 0..8 {
            wrong_password(&limits).await;
        }
        let slowed: Vec<_> = (0..8)
            .map(|_| {
                let limits = limits.clone();
                tokio::spawn(async move { wrong_password(&limits).await })
            })
            .collect();
        settle().await;

        let asked = Instant::now();
        limits.run(|| ()).await.unwrap();
        assert_eq!(asked.elapsed(), Duration::ZERO);
        for task in slowed {
            assert_eq!(task.await.unwrap(), Duration::from_secs(2));
        }
    }
}
