//! One writer at a time. A process that changes the Library holds
//! `lock.yaml` under its root, recording its process id and what it is; the
//! server holds it for as long as it runs. Nothing watches the files for
//! changes made by someone else, so a second writer is refused rather than
//! left to overwrite the first one's work.
//!
//! The protocol is the TypeScript backend's, so that the two backends refuse
//! each other too: the lock is written beside and linked into place (a link
//! is made only where there is no file yet), and a stale lock is removed
//! under an exclusive SQLite transaction on `lock.yaml.guard`, which the
//! operating system lets go of should the process die.

use std::collections::HashSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::files::lock_path;

/// What the server names itself as when it holds the lock.
pub const SERVER: &str = "server";

/// What holds the lock: its process id, and what it is ([`SERVER`], or a CLI command).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockHolder {
    pub pid: i64,
    pub by: String,
}

/// Why the lock couldn't be taken.
#[derive(Debug)]
pub enum LockError {
    /// Another writer holds it.
    Locked(LockHolder),
    Io(io::Error),
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LockError::Locked(h) => {
                write!(f, "the library is held by {} (process {})", h.by, h.pid)
            }
            LockError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for LockError {}

impl From<io::Error> for LockError {
    fn from(e: io::Error) -> Self {
        LockError::Io(e)
    }
}

impl From<rusqlite::Error> for LockError {
    fn from(e: rusqlite::Error) -> Self {
        LockError::Io(io::Error::other(e))
    }
}

/// The locks this process holds, by path. A lock file naming this process's
/// id is this process's only if it is here: otherwise an earlier process with
/// the same id left it (a container's server is process 1 every time it
/// starts), and it is as stale as any other.
static HELD: Mutex<Option<HashSet<PathBuf>>> = Mutex::new(None);

fn held_here(path: &Path) -> bool {
    HELD.lock()
        .unwrap()
        .as_ref()
        .is_some_and(|held| held.contains(path))
}

/// The lock, held by this process until it is dropped.
#[derive(Debug)]
pub struct WriterLock {
    path: PathBuf,
}

impl Drop for WriterLock {
    fn drop(&mut self) {
        if let Some(held) = HELD.lock().unwrap().as_mut() {
            held.remove(&self.path);
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Take the writer lock of the Library at `root` as `by`, or say who holds it.
pub fn take_writer_lock(root: &Path, by: &str) -> Result<WriterLock, LockError> {
    let path = lock_path(root);
    let mine = LockHolder {
        pid: i64::from(std::process::id()),
        by: by.to_owned(),
    };
    let tmp = path.with_file_name(format!(
        "lock.yaml.{}.{}.tmp",
        mine.pid,
        uuid::Uuid::new_v4()
    ));
    std::fs::write(
        &tmp,
        serde_norway::to_string(&mine).map_err(io::Error::other)?,
    )?;
    let taken = loop {
        match std::fs::hard_link(&tmp, &path) {
            Ok(()) => break Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => break Err(LockError::Io(e)),
        }
        if let Err(e) = remove_if_stale(&path) {
            break Err(e);
        }
    };
    let _ = std::fs::remove_file(&tmp);
    taken?;
    HELD.lock()
        .unwrap()
        .get_or_insert_with(HashSet::new)
        .insert(path.clone());
    Ok(WriterLock { path })
}

/// Remove the lock at `path` if the process that left it is gone, so the
/// caller can try again; refuse if a live process holds it.
fn remove_if_stale(path: &Path) -> Result<(), LockError> {
    let mut guard_path = path.as_os_str().to_owned();
    guard_path.push(".guard");
    let mut guard = rusqlite::Connection::open(PathBuf::from(guard_path))?;
    guard.busy_timeout(Duration::from_secs(10))?;
    let _exclusive = guard.transaction_with_behavior(rusqlite::TransactionBehavior::Exclusive)?;
    let Some(holder) = holder_of(path)? else {
        return Ok(());
    };
    if held_here(path) || is_another_live_process(holder.pid) {
        return Err(LockError::Locked(holder));
    }
    // Its process is gone, so nothing is writing: take it over.
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// What the lock file at `path` says holds it; none once it has gone.
fn holder_of(path: &Path) -> io::Result<Option<LockHolder>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let read: serde_norway::Value = serde_norway::from_str(&text).unwrap_or_default();
    let pid = match &read["pid"] {
        serde_norway::Value::Number(n) => n.as_i64().unwrap_or(0),
        serde_norway::Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    };
    let by = read["by"].as_str().unwrap_or("another process").to_owned();
    Ok(Some(LockHolder { pid, by }))
}

/// Whether `pid` is a process other than this one that is still running.
/// Signal 0 checks without signalling: it fails with ESRCH when there is no
/// such process, and with EPERM when there is one this process may not signal.
fn is_another_live_process(pid: i64) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 0 || i64::from(pid) == i64::from(std::process::id()) {
        return false;
    }
    // SAFETY: kill with signal 0 sends nothing; it only checks the process.
    #[allow(unsafe_code)]
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    alive || io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_writer_is_refused_while_the_first_holds_the_lock() {
        let root = tempfile::tempdir().unwrap();
        let first = take_writer_lock(root.path(), SERVER).unwrap();
        match take_writer_lock(root.path(), "import") {
            Err(LockError::Locked(holder)) => assert_eq!(
                holder,
                LockHolder {
                    pid: i64::from(std::process::id()),
                    by: SERVER.into()
                }
            ),
            other => panic!("expected a refusal, got {other:?}"),
        }
        drop(first);
        assert!(take_writer_lock(root.path(), "import").is_ok());
    }

    #[test]
    fn a_lock_left_by_a_process_that_is_gone_is_taken_over() {
        let root = tempfile::tempdir().unwrap();
        // This process's id, but not held by it: as a restarted container's
        // server finds the lock its previous run left.
        std::fs::write(
            lock_path(root.path()),
            format!("pid: {}\nby: server\n", std::process::id()),
        )
        .unwrap();
        let lock = take_writer_lock(root.path(), "import").unwrap();
        let text = std::fs::read_to_string(lock_path(root.path())).unwrap();
        assert!(text.contains("by: import"), "{text}");
        drop(lock);
        assert!(!lock_path(root.path()).exists());
    }
}
