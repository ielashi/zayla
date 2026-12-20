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

/// The id of the user, among `hashes`, whose password this is. No username is
/// asked while a Library has one user, so every one is tried; with none to
/// try, a decoy is checked anyway.
pub fn whose(password: &str, hashes: &[(String, String)]) -> Option<String> {
    if hashes.is_empty() {
        verify(password, decoy());
        return None;
    }
    hashes
        .iter()
        .find(|(_, hash)| verify(password, hash))
        .map(|(id, _)| id.clone())
}

impl User {
    /// Whether they can sign in with a password.
    pub fn has_password(&self) -> bool {
        self.file.password_hash.is_some()
    }
}

impl Library {
    /// Give `user_id` a password already hashed with [`hash`], replacing any
    /// they had. Passkeys, sessions and Me are left as they are.
    pub fn store_password_hash(&mut self, user_id: &str, hash: String) -> io::Result<()> {
        self.change_user(user_id, |file| file.password_hash = Some(hash))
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
