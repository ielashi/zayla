//! Opening the Library a command works on: `LIBRARY_DIR`, or `./library`.

use std::path::PathBuf;

use zayla_core::lock::{LockError, LockHolder, SERVER};
use zayla_core::{Library, OpenError};

use crate::Failure;

fn library_root() -> PathBuf {
    std::env::var_os("LIBRARY_DIR").map_or_else(|| PathBuf::from("./library"), PathBuf::from)
}

/// Open the Library to read it. Reading needs no lock, so this works while
/// the server runs.
pub fn to_read() -> Result<Library, Failure> {
    Library::open(library_root(), None).map_err(|e| Failure(e.to_string()))
}

/// Open the Library to change it, as its one writer `by` (the command's
/// name, or the server): refused while the server, or another command that
/// changes it, is running.
pub fn to_write(by: &str) -> Result<Library, Failure> {
    Library::open(library_root(), Some(by)).map_err(|e| match e {
        OpenError::Lock(LockError::Locked(holder)) => Failure(locked_message(&holder)),
        e => Failure(e.to_string()),
    })
}

/// Why a command that changes the Library may not run while `holder` holds it.
fn locked_message(holder: &LockHolder) -> String {
    if holder.by == SERVER {
        format!(
            "the Zayla server (process {}) is using this library. Stop the server, or make this change in the web interface.",
            holder.pid
        )
    } else {
        format!(
            "zayla {} (process {}) is changing this library. Wait for it to finish, then try again.",
            holder.by, holder.pid
        )
    }
}
