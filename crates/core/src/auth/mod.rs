//! Who is signed in, and how: users, their sessions as the user files hold
//! them, passwords and passkeys, and the address passkeys are bound to.
//!
//! Every change to a user writes their file first and the Library's memory
//! only once it is written, so a write that fails leaves the user as they were.
//!
//! Changing a password, adding or removing a passkey and signing out other
//! browsers are asked for by a session's token, which has to be good when the
//! change is written, not only when the request came in. Each but adding a
//! passkey ends every session its user had, so a session that is still good
//! also says that the password hasn't changed since it was checked.

use std::fmt;
use std::io;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::{DateTime, Duration, Utc};
use sha2::{Digest, Sha256};

use crate::files;
use crate::files::user::{SessionFile, UserFile};
use crate::js_compat::iso;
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

/// A token as the user file keeps it: SHA-256, in lowercase hex. Fast is fine,
/// as a [`random_token`] is far too long to guess.
pub fn token_hash(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Whether a session that expires at `expires_at` has lapsed by `now`. An
/// expiry that can't be read never lapses, as in the TypeScript backend.
fn lapsed(expires_at: &str, now: DateTime<Utc>) -> bool {
    DateTime::parse_from_rfc3339(expires_at).is_ok_and(|at| at < now)
}

/// Why a change to how someone signs in wasn't made. Nothing was written.
#[derive(Debug)]
pub enum CredentialError {
    /// The session that asked for it has ended.
    SignedOut,
    /// They have no such passkey.
    NoSuchPasskey,
    /// It would leave them no way to sign in.
    LastWayIn,
    Io(io::Error),
}

impl fmt::Display for CredentialError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CredentialError::SignedOut => f.write_str("unauthorized"),
            CredentialError::NoSuchPasskey => f.write_str("not found"),
            CredentialError::LastWayIn => f.write_str(
                "this is the only way left to sign in; set a password or add another passkey first",
            ),
            CredentialError::Io(e) => e.fmt(f),
        }
    }
}

impl From<io::Error> for CredentialError {
    fn from(e: io::Error) -> Self {
        CredentialError::Io(e)
    }
}

/// A new session from `now`: its token, for the cookie, and what the user file keeps.
fn new_session(now: DateTime<Utc>) -> (String, SessionFile) {
    let token = random_token(32);
    let session = SessionFile {
        token_sha256: Some(token_hash(&token)),
        token: None,
        created_at: iso(now),
        expires_at: iso(now + SESSION_TTL),
    };
    (token, session)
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
        files::user::write_user(self.root(), &user.id, &user.file)?;
        self.users.insert(user.id.clone(), user.clone());
        Ok(user)
    }

    /// The user a session token signs in, if it is one of theirs and hasn't lapsed.
    pub fn session_user(&self, token: &str, now: DateTime<Utc>) -> Option<&User> {
        self.users.values().find(|user| {
            user.file
                .sessions
                .iter()
                .any(|s| s.is_for(token) && !lapsed(&s.expires_at, now))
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
            .find(|u| u.file.sessions.iter().any(|s| s.is_for(token)))
            .map(|u| u.id.clone());
        if let Some(owner) = owner {
            // Gone from memory even if the file can't be written: it has lapsed.
            if let Err(e) = self.end_session(token) {
                eprintln!("a lapsed session stays in {owner}'s file: {e}");
            }
        }
        None
    }

    /// Sign `user_id` in with a new session, whose token goes in the cookie;
    /// their file holds only its hash.
    /// Their sessions that have lapsed go while the file is written anyway.
    pub fn create_session(&mut self, user_id: &str, now: DateTime<Utc>) -> io::Result<String> {
        let (token, session) = new_session(now);
        self.change_user(user_id, |file| {
            file.sessions.retain(|s| !lapsed(&s.expires_at, now));
            file.sessions.push(session);
        })?;
        Ok(token)
    }

    /// Make `change` to the user `token` signs in and, in the same write, end
    /// all their sessions but a new one, whose token is returned for the
    /// browser that asked. The token it came with ends too, since whoever is
    /// being signed out may hold a copy of it.
    pub(crate) fn change_and_sign_out_others(
        &mut self,
        token: &str,
        now: DateTime<Utc>,
        change: impl FnOnce(&mut UserFile) -> Result<(), CredentialError>,
    ) -> Result<String, CredentialError> {
        let user = self
            .session_user(token, now)
            .ok_or(CredentialError::SignedOut)?;
        let (id, mut file) = (user.id.clone(), user.file.clone());
        change(&mut file)?;
        let (fresh, session) = new_session(now);
        file.sessions = vec![session];
        self.save_user(&id, file)?;
        Ok(fresh)
    }

    /// End every session of the user `token` signs in but a new one, whose
    /// token is returned.
    pub fn sign_out_others(
        &mut self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<String, CredentialError> {
        self.change_and_sign_out_others(token, now, |_| Ok(()))
    }

    /// Remove every user, with their passkeys, sessions, Providers,
    /// Connections and Me: each lives in its user's file, so they go with it,
    /// and the next owner of the Library makes their own. Documents are untouched.
    pub fn remove_all_users(&mut self) -> io::Result<()> {
        match std::fs::remove_dir_all(files::users_dir(self.root())) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        self.users.clear();
        Ok(())
    }

    /// End the session with this token, if anyone has it.
    pub fn end_session(&mut self, token: &str) -> io::Result<()> {
        let owner = self
            .users
            .values()
            .find(|u| u.file.sessions.iter().any(|s| s.is_for(token)))
            .map(|u| u.id.clone());
        match owner {
            Some(id) => self.change_user(&id, |file| file.sessions.retain(|s| !s.is_for(token))),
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

    #[test]
    fn removing_every_user_leaves_nobody_on_disk_or_in_memory() {
        let (dir, mut library) = library();
        library.create_user(owner()).unwrap();

        library.remove_all_users().unwrap();

        assert!(!library.has_users());
        assert!(!Library::open(dir.path(), None).unwrap().has_users());
        // A Library that never had anyone is reset just as well.
        library.remove_all_users().unwrap();
    }

    #[test]
    fn signing_out_others_leaves_one_new_session_and_everyone_else_alone() {
        let (dir, mut library) = library();
        let user = library.create_user(owner()).unwrap();
        let second = library
            .create_user(UserFile {
                username: "second".into(),
                ..UserFile::default()
            })
            .unwrap();
        let now = Utc::now();
        let asking = library.create_session(&user.id, now).unwrap();
        let other = library.create_session(&user.id, now).unwrap();
        let seconds = library.create_session(&second.id, now).unwrap();

        let fresh = library.sign_out_others(&asking, now).unwrap();

        for library in [&library, &Library::open(dir.path(), None).unwrap()] {
            assert!(library.session_user(&asking, now).is_none());
            assert!(library.session_user(&other, now).is_none());
            assert_eq!(library.session_user(&fresh, now).unwrap().id, user.id);
            assert_eq!(library.session_user(&seconds, now).unwrap().id, second.id);
        }
    }

    #[test]
    fn a_session_that_has_ended_or_lapsed_changes_nothing() {
        let (_dir, mut library) = library();
        let user = library.create_user(owner()).unwrap();
        let now = Utc::now();
        let ended = library.create_session(&user.id, now).unwrap();
        let fresh = library.sign_out_others(&ended, now).unwrap();
        let later = now + SESSION_TTL + Duration::seconds(1);

        for (token, at) in [(&ended, now), (&fresh, later)] {
            assert!(matches!(
                library.change_password(token, "a hash".into(), at),
                Err(CredentialError::SignedOut)
            ));
            assert!(matches!(
                library.sign_out_others(token, at),
                Err(CredentialError::SignedOut)
            ));
        }
        assert!(!library.user(&user.id).unwrap().has_password());
        assert!(library.session_user(&fresh, now).is_some());
    }

    #[test]
    fn a_change_that_cant_be_written_signs_nobody_out() {
        let (dir, mut library) = library();
        let user = library.create_user(owner()).unwrap();
        let now = Utc::now();
        let token = library.create_session(&user.id, now).unwrap();
        // A file where the folder was: nothing can be written under it, even as root.
        let users = dir.path().join("users");
        std::fs::rename(&users, dir.path().join("moved")).unwrap();
        std::fs::write(&users, "").unwrap();

        assert!(matches!(
            library.change_password(&token, "a hash".into(), now),
            Err(CredentialError::Io(_))
        ));

        assert!(library.session_user(&token, now).is_some());
        assert!(!library.user(&user.id).unwrap().has_password());
    }

    /// A user file as versions up to 0.5 wrote it, with `sessions` as given.
    fn old_user_file(dir: &std::path::Path, sessions: &str) -> std::path::PathBuf {
        let path = dir.join("users").join("u1.yaml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!(
                "username: owner\ncreated_at: 2026-01-02T03:04:05.000Z\nprovider:\n  \
                 kind: custom\n  base_url: http://mock.test/v1\n  model: m\n  api_key: sk-kept\n\
                 sessions:\n{sessions}"
            ),
        )
        .unwrap();
        path
    }

    /// The SHA-256 of "abc", as `sha256sum` writes it.
    const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
    const EXPIRES: &str = "2999-01-01T00:00:00.000Z";

    #[test]
    fn a_session_is_kept_only_as_its_tokens_hash_which_signs_nobody_in() {
        let (dir, mut library) = library();
        let user = library.create_user(owner()).unwrap();
        let now = Utc::now();
        let token = library.create_session(&user.id, now).unwrap();

        let path = dir.path().join("users").join(format!("{}.yaml", user.id));
        assert!(!std::fs::read_to_string(path).unwrap().contains(&token));
        let kept = library.user(&user.id).unwrap().file.sessions[0]
            .token_sha256
            .clone()
            .unwrap();
        assert!(library.signed_in(&kept, now).is_none());
        library.end_session(&kept).unwrap();
        assert!(library.signed_in(&token, now).is_some());
        library.end_session(&token).unwrap();
        assert!(library.signed_in(&token, now).is_none());
    }

    #[test]
    fn a_writer_hashes_the_tokens_an_older_version_kept_and_their_browsers_stay_signed_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = old_user_file(
            dir.path(),
            &format!("- token: abc\n  created_at: a\n  expires_at: {EXPIRES}\n"),
        );

        let library = Library::open(dir.path(), Some("test")).unwrap();

        let now = Utc::now();
        assert!(library.session_user("abc", now).is_some());
        assert!(library.session_user(ABC_SHA256, now).is_none());
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains(&format!("- token_sha256: {ABC_SHA256}")),
            "{text}"
        );
        assert!(!text.contains("token: "), "{text}");
        assert!(text.contains("api_key: sk-kept"), "{text}");
        assert!(text.contains("created_at: a"), "{text}");
        assert!(text.contains(EXPIRES), "{text}");

        // Opened again, it is already as it should be, and still works.
        drop(library);
        let library = Library::open(dir.path(), Some("test")).unwrap();
        assert!(library.session_user("abc", now).is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn a_reader_takes_an_older_versions_sessions_without_writing() {
        let dir = tempfile::tempdir().unwrap();
        let path = old_user_file(
            dir.path(),
            &format!("- token: abc\n  expires_at: {EXPIRES}\n"),
        );
        let before = std::fs::read_to_string(&path).unwrap();

        let library = Library::open(dir.path(), None).unwrap();

        assert!(library.session_user("abc", Utc::now()).is_some());
        assert!(library.session_user(ABC_SHA256, Utc::now()).is_none());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }

    #[test]
    fn a_session_with_a_hash_never_takes_its_token_field_and_an_empty_one_signs_nobody_in() {
        let dir = tempfile::tempdir().unwrap();
        // The second is what version 0.5 leaves of a session it finds hashed.
        old_user_file(
            dir.path(),
            &format!(
                "- token: {ABC_SHA256}\n  token_sha256: {ABC_SHA256}\n  expires_at: {EXPIRES}\n\
                 - token: ''\n  expires_at: {EXPIRES}\n"
            ),
        );

        let mut library = Library::open(dir.path(), Some("test")).unwrap();

        let now = Utc::now();
        assert!(library.signed_in(ABC_SHA256, now).is_none());
        assert!(library.signed_in("", now).is_none());
        assert!(library.signed_in("abc", now).is_some());
    }
}
