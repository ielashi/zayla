//! Setup: how a Library with no user gets its owner. It exists exactly while
//! there is no user, and is guarded by a one-time code the server prints at
//! start, so whoever reaches an exposed port first can't claim the Library.

use std::fmt;
use std::io;

use chrono::{DateTime, Utc};

use crate::files::user::{ProviderFile, UserFile};
use crate::js_compat::iso;
use crate::library::{Library, User};

/// Crockford's base32: no I, L, O or U, so nothing in a log is misread.
const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A fresh Setup code: 12 characters in groups of four, 60 bits, far too
/// many to guess over the network. Never stored; it lives as long as the
/// process that printed it.
pub fn new_code() -> String {
    let mut bytes = [0u8; 12];
    getrandom::fill(&mut bytes).expect("the system has a source of randomness");
    let chars: Vec<char> = bytes
        .iter()
        .map(|b| char::from(CODE_ALPHABET[usize::from(*b) % CODE_ALPHABET.len()]))
        .collect();
    chars
        .chunks(4)
        .map(|group| group.iter().collect::<String>())
        .collect::<Vec<_>>()
        .join("-")
}

/// A code as typed, compared without its case, spaces or dashes, and with
/// the letters base32 leaves out read as the digits they look like.
fn normalized(code: &str) -> Vec<u8> {
    code.to_uppercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect::<String>()
        .into_bytes()
}

/// Whether `typed` is the Setup code `expected`, compared in constant time.
pub fn is_code(typed: &str, expected: &str) -> bool {
    let (a, b) = (normalized(typed), normalized(expected));
    a.len() == b.len() && a.iter().zip(&b).fold(0u8, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// Why Setup can't be finished: a user already exists.
#[derive(Debug)]
pub enum SetupError {
    Closed,
    Io(io::Error),
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SetupError::Closed => f.write_str("this library already has an owner"),
            SetupError::Io(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for SetupError {}

/// What Setup asks for.
pub struct SetupChoices {
    /// The owner's password, hashed (see [`crate::auth::password::hash`]).
    pub password_hash: String,
    /// Uppercase codes, in order of preference.
    pub reading_languages: Vec<String>,
    /// None when the Provider step was skipped.
    pub provider: Option<ProviderFile>,
}

impl Library {
    /// Create the owner with everything Setup asked, written in one file at
    /// once, so no user exists without a password.
    pub fn complete_setup(
        &mut self,
        choices: SetupChoices,
        now: DateTime<Utc>,
    ) -> Result<User, SetupError> {
        if self.has_users() {
            return Err(SetupError::Closed);
        }
        self.create_user(UserFile {
            username: "owner".into(),
            display_name: Some("owner".into()),
            created_at: iso(now),
            password_hash: Some(choices.password_hash),
            reading_languages: choices.reading_languages,
            provider: choices.provider,
            ..UserFile::default()
        })
        .map_err(SetupError::Io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_three_groups_of_four_from_crockfords_alphabet() {
        let code = new_code();
        let groups: Vec<&str> = code.split('-').collect();
        assert_eq!(groups.len(), 3);
        assert!(
            groups
                .iter()
                .all(|g| g.len() == 4 && g.bytes().all(|b| CODE_ALPHABET.contains(&b)))
        );
        assert_ne!(new_code(), code);
    }

    #[test]
    fn a_code_is_recognised_however_loosely_it_is_typed() {
        assert!(is_code("ab1d 0efg-hjk1", "AB1D-0EFG-HJK1"));
        assert!(is_code("abld-oefg-hjki", "AB1D-0EFG-HJK1"));
        assert!(!is_code("AB1D-0EFG-HJK2", "AB1D-0EFG-HJK1"));
        assert!(!is_code("", "AB1D-0EFG-HJK1"));
    }

    #[test]
    fn setup_creates_the_owner_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path(), None).unwrap();
        let choices = || SetupChoices {
            password_hash: "$argon2id$hash".into(),
            reading_languages: vec!["DE".into(), "EN".into()],
            provider: None,
        };

        let owner = library.complete_setup(choices(), Utc::now()).unwrap();
        assert_eq!(owner.file.username, "owner");
        assert_eq!(owner.file.reading_languages, ["DE", "EN"]);
        assert!(matches!(
            library.complete_setup(choices(), Utc::now()),
            Err(SetupError::Closed)
        ));
        let reopened = Library::open(dir.path(), None).unwrap();
        assert_eq!(reopened.users().count(), 1);
    }
}
