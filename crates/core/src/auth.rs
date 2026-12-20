//! Who is signed in: sessions as the user files hold them. Passwords and
//! passkeys come here too.

use chrono::{DateTime, Utc};

use crate::library::{Library, User};

/// Whether a session that expires at `expires_at` has lapsed by `now`. An
/// expiry that can't be read never lapses, as in the TypeScript backend.
fn lapsed(expires_at: &str, now: DateTime<Utc>) -> bool {
    DateTime::parse_from_rfc3339(expires_at).is_ok_and(|at| at < now)
}

impl Library {
    /// The user a session token signs in, if it is one of theirs and hasn't lapsed.
    pub fn session_user(&self, token: &str, now: DateTime<Utc>) -> Option<&User> {
        if token.is_empty() {
            return None;
        }
        self.users.values().find(|user| {
            user.file
                .sessions
                .iter()
                .any(|s| s.token == token && !lapsed(&s.expires_at, now))
        })
    }
}
