//! What the server holds in memory between requests, bounded.
//!
//! Much of it can be asked for by anyone who can reach the server, and nothing
//! a request says about who sent it can be trusted: headers can be forged, and
//! behind a proxy the address is the proxy's. So [`Expiring`] refuses nobody.
//! Each thing lasts only so long, and past a number of them the least recently
//! used goes, from whoever holds the most.

use std::cmp::Reverse;
use std::collections::HashMap;

// Tokio's clock, which tests can move.
use tokio::time::{Duration, Instant};

/// At most `most` things of one kind, each held under a random key for `ttl`
/// after it was last used.
#[derive(Debug)]
pub(crate) struct Expiring<T> {
    ttl: Duration,
    most: usize,
    /// How many uses there have been, which orders those of one instant.
    uses: u64,
    held: HashMap<String, Entry<T>>,
}

#[derive(Debug)]
struct Entry<T> {
    /// Whose it is: a user or a Connection, or empty where nobody is known.
    owner: String,
    used_at: Instant,
    use_number: u64,
    value: T,
}

impl<T> Expiring<T> {
    pub(crate) fn new(most: usize, ttl: Duration) -> Self {
        Expiring {
            ttl,
            most,
            uses: 0,
            held: HashMap::new(),
        }
    }

    /// Hold `value` for `owner`, first letting go of what has lapsed. When it
    /// is still full, the owner with the most loses their oldest, so nobody
    /// pushes out what belongs to someone holding less.
    pub(crate) fn hold(&mut self, key: String, owner: &str, value: T) {
        self.hold_sparing(key, owner, value, |_| false);
    }

    /// [`hold`](Self::hold), never making room by letting go of a key that is
    /// `spared`. The caller sees to it that fewer than `most` are.
    pub(crate) fn hold_sparing(
        &mut self,
        key: String,
        owner: &str,
        value: T,
        spared: impl Fn(&str) -> bool,
    ) {
        let ttl = self.ttl;
        self.held.retain(|_, entry| entry.used_at.elapsed() <= ttl);
        if self.held.len() >= self.most
            && let Some(oldest) = self.oldest_of_the_most(spared)
        {
            self.held.remove(&oldest);
        }
        self.uses += 1;
        let entry = Entry {
            owner: owner.to_owned(),
            used_at: Instant::now(),
            use_number: self.uses,
            value,
        };
        self.held.insert(key, entry);
    }

    /// The key least recently used among those of whoever holds the most.
    fn oldest_of_the_most(&self, spared: impl Fn(&str) -> bool) -> Option<String> {
        let mut holds: HashMap<&str, usize> = HashMap::new();
        for entry in self.held.values() {
            *holds.entry(&entry.owner).or_default() += 1;
        }
        self.held
            .iter()
            .filter(|(key, _)| !spared(key))
            .min_by_key(|(_, entry)| (Reverse(holds[entry.owner.as_str()]), entry.use_number))
            .map(|(key, _)| key.clone())
    }

    /// What is held under `key`, unless it has lapsed.
    pub(crate) fn get(&self, key: &str) -> Option<&T> {
        self.held
            .get(key)
            .filter(|entry| entry.used_at.elapsed() <= self.ttl)
            .map(|entry| &entry.value)
    }

    /// [`get`](Self::get), counting as a use: it now lasts another `ttl`, and
    /// is the last to be let go of.
    pub(crate) fn renew(&mut self, key: &str) -> Option<&T> {
        let ttl = self.ttl;
        let entry = self
            .held
            .get_mut(key)
            .filter(|entry| entry.used_at.elapsed() <= ttl)?;
        self.uses += 1;
        entry.used_at = Instant::now();
        entry.use_number = self.uses;
        Some(&entry.value)
    }

    /// Take what is held under `key`, so it is used once, unless it has lapsed.
    pub(crate) fn take(&mut self, key: &str) -> Option<T> {
        self.held
            .remove(key)
            .filter(|entry| entry.used_at.elapsed() <= self.ttl)
            .map(|entry| entry.value)
    }

    /// Let go of everything held for `owner`.
    pub(crate) fn drop_all_of(&mut self, owner: &str) {
        self.held.retain(|_, entry| entry.owner != owner);
    }

    /// Everything held that hasn't lapsed.
    pub(crate) fn values(&self) -> impl Iterator<Item = &T> {
        self.held
            .values()
            .filter(|entry| entry.used_at.elapsed() <= self.ttl)
            .map(|entry| &entry.value)
    }
}

#[cfg(test)]
mod tests {
    use tokio::time::advance;

    use super::*;

    const TTL: Duration = Duration::from_secs(60);

    /// A store of at most three, holding `keys` for the owners beside them.
    fn holding(keys: &[(&str, &str)]) -> Expiring<()> {
        let mut store = Expiring::new(3, TTL);
        for (key, owner) in keys {
            store.hold((*key).into(), owner, ());
        }
        store
    }

    fn held<'a>(store: &Expiring<()>, keys: &[&'a str]) -> Vec<&'a str> {
        let held = |key: &&&str| store.get(key).is_some();
        keys.iter().filter(held).copied().collect()
    }

    #[tokio::test(start_paused = true)]
    async fn a_thing_lapses_when_it_goes_unused_and_is_swept_when_another_is_held() {
        let mut store = holding(&[("used", ""), ("unused", ""), ("taken late", "")]);
        advance(TTL).await;
        assert!(store.renew("used").is_some());
        advance(Duration::from_millis(1)).await;

        assert_eq!(held(&store, &["used", "unused", "taken late"]), ["used"]);
        assert_eq!(store.values().count(), 1);
        assert!(store.renew("unused").is_none());
        assert!(store.take("taken late").is_none());
        store.hold("new".into(), "", ());
        assert_eq!(store.held.len(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn past_the_most_the_least_recently_used_goes() {
        let mut store = holding(&[("a", ""), ("b", ""), ("c", "")]);
        store.renew("a");
        store.hold("d".into(), "", ());
        assert_eq!(held(&store, &["a", "b", "c", "d"]), ["a", "c", "d"]);
    }

    #[tokio::test(start_paused = true)]
    async fn whoever_holds_the_most_makes_the_room() {
        let mut store = holding(&[("quiet", "one"), ("a", "two"), ("b", "two")]);
        for key in ["c", "d", "e"] {
            store.hold(key.into(), "two", ());
        }
        assert_eq!(
            held(&store, &["quiet", "a", "b", "c", "d", "e"]),
            ["quiet", "d", "e"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn what_is_spared_stays_however_old() {
        let mut store = holding(&[("a", ""), ("b", ""), ("c", "")]);
        store.hold_sparing("d".into(), "", (), |key| key == "a");
        assert_eq!(held(&store, &["a", "b", "c", "d"]), ["a", "c", "d"]);
    }
}
