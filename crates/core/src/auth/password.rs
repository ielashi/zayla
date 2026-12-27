//! Passwords: only ever kept as an argon2id hash in PHC form, made with the
//! parameters the TypeScript backend uses (64 MiB, two passes, one lane), so
//! that either backend checks the other's hashes.
//!
//! Hashing is slow on purpose; a server calls these off its async workers.

use std::io;
use std::sync::OnceLock;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::{Algorithm, Argon2, Params, Version};
use chrono::{DateTime, Utc};

use super::CredentialError;
use crate::library::{Library, User};

/// The one rule a password has to meet.
pub const MIN_PASSWORD_LENGTH: usize = 8;

/// What to tell someone whose password breaks that rule.
pub const PASSWORD_RULE: &str = "a password needs at least 8 characters";

/// Whether `password` can be used. Characters are counted as code points, so
/// an emoji is one.
pub fn is_acceptable(password: &str) -> bool {
    password.chars().count() >= MIN_PASSWORD_LENGTH
}

fn argon2() -> Argon2<'static> {
    let params = Params::new(65536, 2, 1, Some(32)).expect("valid argon2 parameters");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

/// The argon2id hash of a password, to be stored.
pub fn hash(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    argon2()
        .hash_password(password.as_bytes(), &salt)
        .expect("argon2 hashes any password")
        .to_string()
}

/// Whether `password` is the one `hash` was made from. A hash that can't be
/// read matches nothing.
pub fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash).is_ok_and(|parsed| {
        // The parameters are read from the hash itself.
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok()
    })
}

/// A hash of nothing anyone knows, checked when nobody has a password, so a
/// refusal takes as long whether or not one exists.
fn decoy() -> &'static str {
    static DECOY: OnceLock<String> = OnceLock::new();
    DECOY.get_or_init(|| hash(&uuid::Uuid::new_v4().to_string()))
}

/// The password hashes of every user who has one, to check a password
/// against without holding the Library.
pub fn hashes(library: &Library) -> Vec<(String, String)> {
    library
        .users()
        .filter_map(|u| Some((u.id.clone(), u.file.password_hash.clone()?)))
        .collect()
}

/// The user, among `hashes`, whose password this is, with the hash it matched.
/// No username is asked while a Library has one user, so every one is tried;
/// with none to try, a decoy is checked anyway.
pub fn whose(password: &str, hashes: &[(String, String)]) -> Option<(String, String)> {
    if hashes.is_empty() {
        verify(password, decoy());
        return None;
    }
    hashes
        .iter()
        .find(|(_, hash)| verify(password, hash))
        .cloned()
}

impl User {
    /// Whether they can sign in with a password.
    pub fn has_password(&self) -> bool {
        self.file.password_hash.is_some()
    }
}

impl Library {
    /// Give the user `token` signs in a password already hashed with [`hash`],
    /// replacing any they had, and end their other sessions. Returns the token
    /// of the new session that takes this one's place. Passkeys, Connections
    /// and Me are left as they are.
    pub fn change_password(
        &mut self,
        token: &str,
        hash: String,
        now: DateTime<Utc>,
    ) -> Result<String, CredentialError> {
        self.change_and_sign_out_others(token, now, |file| {
            file.password_hash = Some(hash);
            Ok(())
        })
    }

    /// [`Library::change_password`] from the terminal, where there is no
    /// session to keep: all of `user_id`'s end.
    pub fn reset_password(&mut self, user_id: &str, hash: String) -> io::Result<()> {
        self.change_user(user_id, |file| {
            file.password_hash = Some(hash);
            file.sessions.clear();
        })
    }

    /// Sign `user_id` in with a new session, if `checked`, the hash their
    /// password was checked against, is still theirs. Checking one takes a
    /// while, and one replaced meanwhile must not outlast its replacement.
    pub fn sign_in_with_password(
        &mut self,
        user_id: &str,
        checked: &str,
        now: DateTime<Utc>,
    ) -> io::Result<Option<String>> {
        let stands = self
            .user(user_id)
            .is_some_and(|u| u.file.password_hash.as_deref() == Some(checked));
        if !stands {
            return Ok(None);
        }
        self.create_session(user_id, now).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_password_is_counted_in_characters_not_bytes() {
        assert!(!is_acceptable("seven77"));
        assert!(!is_acceptable("🔑🔑🔑🔑"));
        assert!(is_acceptable("🔑🔑🔑🔑🔑🔑🔑🔑"));
    }

    #[test]
    fn a_password_replaced_while_it_was_checked_signs_nobody_in() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path(), None).unwrap();
        let user = library
            .create_user(crate::files::user::UserFile {
                username: "owner".into(),
                password_hash: Some("old".into()),
                ..Default::default()
            })
            .unwrap();
        let now = Utc::now();
        let token = library
            .sign_in_with_password(&user.id, "old", now)
            .unwrap()
            .unwrap();

        library.change_password(&token, "new".into(), now).unwrap();

        assert_eq!(
            library.sign_in_with_password(&user.id, "old", now).unwrap(),
            None
        );
        assert_eq!(library.user(&user.id).unwrap().file.sessions.len(), 1);
        library.reset_password(&user.id, "newer".into()).unwrap();
        assert!(library.user(&user.id).unwrap().file.sessions.is_empty());
    }

    #[test]
    fn a_hash_made_by_bun_is_checked() {
        // Bun.password.hash("correct horse", { algorithm: "argon2id" })
        let bun = "$argon2id$v=19$m=65536,t=2,p=1$FSvXmWTN9p/tuFu1D25KB71EkVp6A6AdpnA7ElWURlU$V4zatf1r/CnJ3C6tZMk4e847vfUSA87jn00D40lIIJ8";
        assert!(verify("correct horse", bun));
        assert!(!verify("correct horses", bun));
    }

    #[test]
    fn a_hash_is_argon2id_with_the_typescript_parameters() {
        let made = hash("correct horse battery");
        assert!(made.starts_with("$argon2id$v=19$m=65536,t=2,p=1$"));
        assert!(verify("correct horse battery", &made));
    }
}
