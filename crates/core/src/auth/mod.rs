//! Who is signed in, and how: users, their sessions as the user files hold
//! them, passwords and passkeys, and the address passkeys are bound to.
//!
//! Every change to a user writes their file first and the Library's memory
//! only once it is written, so a write that fails leaves the user as they were.

use std::io;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, SecondsFormat, Utc};

use crate::files::user::{self, SessionFile, UserFile};
use crate::library::{Library, User};

pub mod passkeys;
pub mod password;
pub mod zayla_url;

/// How long a session lasts: 30 days.
pub const SESSION_TTL: Duration = Duration::days(30);

/// A URL-safe random token carrying `bytes` bytes of entropy.
pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("the system has a source of randomness");
    URL_SAFE_NO_PAD.encode(buf)
}

/// A moment as the Library's files write it, as JavaScript's `toISOString` does.
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Whether a session that expires at `expires_at` has lapsed by `now`. An
/// expiry that can't be read never lapses, as in the TypeScript backend.
fn lapsed(expires_at: &str, now: DateTime<Utc>) -> bool {
    DateTime::parse_from_rfc3339(expires_at).is_ok_and(|at| at < now)
}

impl Library {
    /// Whether anyone exists yet; until someone does, the Library needs Setup.
    pub fn has_users(&self) -> bool {
        !self.users.is_empty()
    }

    /// Create a user with everything their file starts with, in one write.
    pub fn create_user(&mut self, file: UserFile) -> io::Result<User> {
        if self
            .users
            .values()
            .any(|u| u.file.username == file.username)
        {
            return Err(io::Error::other(format!(
                "a user named {} already exists",
                file.username
            )));
        }
        let user = User {
            id: uuid::Uuid::new_v4().to_string(),
            file,
        };
        self.update_user(user.clone())?;
        Ok(user)
    }

    /// Replace a user with `next`: their file first, then the Library's memory.
    pub fn update_user(&mut self, next: User) -> io::Result<()> {
        user::write(self.root(), &next.id, &next.file)?;
        self.users.insert(next.id.clone(), next);
        Ok(())
    }

    /// Change the user with this id by `change`, written through to their file.
    pub(crate) fn change_user(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut UserFile),
    ) -> io::Result<()> {
        let Some(mut next) = self.users.get(id).cloned() else {
            return Err(io::Error::other(format!("no user with id: {id}")));
        };
        change(&mut next.file);
        self.update_user(next)
    }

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

    /// The user a session token signs in, as [`Library::session_user`]; a
    /// lapsed session found on the way is deleted from its user's file.
    pub fn signed_in(&mut self, token: &str, now: DateTime<Utc>) -> Option<User> {
        if let Some(user) = self.session_user(token, now) {
            return Some(user.clone());
        }
        let owner = self
            .users
            .values()
            .find(|u| u.file.sessions.iter().any(|s| s.token == token))
            .map(|u| u.id.clone());
        if let Some(owner) = owner {
            // Gone from memory even if the file can't be written: it has lapsed.
            if let Err(e) = self.end_session(token) {
                eprintln!("a lapsed session stays in {owner}'s file: {e}");
            }
        }
        None
    }

    /// Sign `user_id` in with a new session, whose token goes in the cookie.
    /// Their sessions that have lapsed go while the file is written anyway.
    pub fn create_session(&mut self, user_id: &str, now: DateTime<Utc>) -> io::Result<String> {
        let token = random_token(32);
        let session = SessionFile {
            token: token.clone(),
            created_at: iso(now),
            expires_at: iso(now + SESSION_TTL),
        };
        self.change_user(user_id, |file| {
            file.sessions.retain(|s| !lapsed(&s.expires_at, now));
            file.sessions.push(session);
        })?;
        Ok(token)
    }

    /// End the session with this token, if anyone has it.
    pub fn end_session(&mut self, token: &str) -> io::Result<()> {
        let owner = self
            .users
            .values()
            .find(|u| u.file.sessions.iter().any(|s| s.token == token))
            .map(|u| u.id.clone());
        match owner {
            Some(id) => self.change_user(&id, |file| file.sessions.retain(|s| s.token != token)),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> (tempfile::TempDir, Library) {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::open(dir.path(), None).unwrap();
        (dir, library)
    }

    fn owner() -> UserFile {
        UserFile {
            username: "owner".into(),
            ..UserFile::default()
        }
    }

    #[test]
    fn a_session_signs_its_user_in_until_it_lapses_and_then_is_deleted() {
        let (dir, mut library) = library();
        let user = library.create_user(owner()).unwrap();
        let now = Utc::now();
        let token = library.create_session(&user.id, now).unwrap();

        assert_eq!(
            library.signed_in(&token, now).map(|u| u.id),
            Some(user.id.clone())
        );
        let later = now + SESSION_TTL + Duration::seconds(1);
        assert!(library.signed_in(&token, later).is_none());

        let reopened = Library::open(dir.path(), None).unwrap();
        assert!(reopened.user(&user.id).unwrap().file.sessions.is_empty());
    }

    #[test]
    fn a_second_user_by_the_same_name_is_refused() {
        let (_dir, mut library) = library();
        library.create_user(owner()).unwrap();
        assert!(library.create_user(owner()).is_err());
    }
}
