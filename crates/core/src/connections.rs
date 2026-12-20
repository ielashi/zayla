//! Connections: each one a user's permission for one agent to read the
//! Library on their behalf (ADR 0004). A Connection is kept in its user's
//! file, like everything else about them, so removing the user removes their
//! Connections with them. The OAuth exchanges that make and use them are the
//! server's; what is kept, and what a refresh token is good for, is here.

use std::io;

use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};

use crate::auth::random_token;
use crate::files::user::ConnectionFile;
use crate::js_compat::iso;
use crate::library::Library;

/// The agent a user allows: what it calls itself, where it is sent back to,
/// and the client id it registered under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Agent {
    pub name: String,
    pub redirect_domain: String,
    pub client_id: String,
}

/// One Connection, by its user and its own id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionRef {
    pub user_id: String,
    pub connection_id: String,
}

/// A refresh token as the user file keeps it: SHA-256, in lowercase hex.
fn hash_of(token: &str) -> String {
    Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl Library {
    /// Record that `user_id` let `agent` read as them, from `now`.
    pub fn create_connection(
        &mut self,
        user_id: &str,
        agent: Agent,
        now: DateTime<Utc>,
    ) -> io::Result<ConnectionFile> {
        let connection = ConnectionFile {
            id: uuid::Uuid::new_v4().to_string(),
            name: agent.name,
            redirect_domain: agent.redirect_domain,
            client_id: agent.client_id,
            granted_at: iso(now),
            refresh_token_sha256: None,
            last_used_at: None,
        };
        let kept = connection.clone();
        self.change_user(user_id, |file| file.connections.push(kept))?;
        Ok(connection)
    }

    /// Whether the Connection still stands: both it and its user exist.
    /// Every token is good only while this holds.
    pub fn connection_stands(&self, connection: &ConnectionRef) -> bool {
        self.user(&connection.user_id).is_some_and(|user| {
            user.file
                .connections
                .iter()
                .any(|c| c.id == connection.connection_id)
        })
    }

    /// Give a Connection a new refresh token, from now on the only one that
    /// works for it, and record that its agent used it `now`. Only the
    /// token's hash is written, so the user's file never holds one that
    /// works. None when the Connection is gone.
    pub fn issue_refresh_token(
        &mut self,
        connection: &ConnectionRef,
        now: DateTime<Utc>,
    ) -> io::Result<Option<String>> {
        if !self.connection_stands(connection) {
            return Ok(None);
        }
        let token = random_token(32);
        let hash = hash_of(&token);
        self.change_user(&connection.user_id, |file| {
            for c in &mut file.connections {
                if c.id == connection.connection_id {
                    c.refresh_token_sha256 = Some(hash.clone());
                    c.last_used_at = Some(iso(now));
                }
            }
        })?;
        Ok(Some(token))
    }

    /// The Connection `token` is the current refresh token of, for the client
    /// `client_id`; None for one replaced, never issued, issued to another
    /// client, or whose Connection is gone.
    pub fn refresh_token_connection(&self, token: &str, client_id: &str) -> Option<ConnectionRef> {
        let hash = hash_of(token);
        self.users().find_map(|user| {
            user.file
                .connections
                .iter()
                .find(|c| {
                    c.refresh_token_sha256.as_deref() == Some(hash.as_str())
                        && c.client_id == client_id
                })
                .map(|c| ConnectionRef {
                    user_id: user.id.clone(),
                    connection_id: c.id.clone(),
                })
        })
    }

    /// The Connections `user_id` has made, oldest first.
    pub fn connections(&self, user_id: &str) -> &[ConnectionFile] {
        self.user(user_id)
            .map_or(&[], |user| user.file.connections.as_slice())
    }

    /// Remove one of `user_id`'s Connections, cutting its agent off at once.
    /// Whether there was one to remove.
    pub fn remove_connection(&mut self, user_id: &str, connection_id: &str) -> io::Result<bool> {
        if !self
            .connections(user_id)
            .iter()
            .any(|c| c.id == connection_id)
        {
            return Ok(false);
        }
        self.change_user(user_id, |file| {
            file.connections.retain(|c| c.id != connection_id);
        })?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::user::UserFile;

    fn agent(client_id: &str) -> Agent {
        Agent {
            name: "Example Agent".into(),
            redirect_domain: "agent.example.org".into(),
            client_id: client_id.into(),
        }
    }

    fn connected() -> (tempfile::TempDir, Library, ConnectionRef) {
        let dir = tempfile::tempdir().unwrap();
        let mut library = Library::open(dir.path(), None).unwrap();
        let user = library
            .create_user(UserFile {
                username: "owner".into(),
                ..UserFile::default()
            })
            .unwrap();
        let made = library
            .create_connection(&user.id, agent("client-1"), Utc::now())
            .unwrap();
        let connection = ConnectionRef {
            user_id: user.id,
            connection_id: made.id,
        };
        (dir, library, connection)
    }

    #[test]
    fn a_refresh_token_works_once_for_its_own_client_and_is_kept_only_as_its_hash() {
        let (dir, mut library, connection) = connected();
        let first = library
            .issue_refresh_token(&connection, Utc::now())
            .unwrap()
            .unwrap();
        assert_eq!(
            library.refresh_token_connection(&first, "client-1"),
            Some(connection.clone())
        );
        assert_eq!(library.refresh_token_connection(&first, "client-2"), None);

        let second = library
            .issue_refresh_token(&connection, Utc::now())
            .unwrap()
            .unwrap();
        assert_eq!(library.refresh_token_connection(&first, "client-1"), None);
        assert_eq!(
            library.refresh_token_connection(&second, "client-1"),
            Some(connection.clone())
        );

        let file = std::fs::read_to_string(
            dir.path()
                .join("users")
                .join(format!("{}.yaml", connection.user_id)),
        )
        .unwrap();
        assert!(!file.contains(&second));
        // The SHA-256 of "abc", as `sha256sum` writes it.
        assert_eq!(
            hash_of("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn a_removed_connection_buys_nothing_and_is_not_removed_twice() {
        let (_dir, mut library, connection) = connected();
        let token = library
            .issue_refresh_token(&connection, Utc::now())
            .unwrap()
            .unwrap();

        assert!(
            library
                .remove_connection(&connection.user_id, &connection.connection_id)
                .unwrap()
        );
        assert!(!library.connection_stands(&connection));
        assert_eq!(library.refresh_token_connection(&token, "client-1"), None);
        assert_eq!(
            library
                .issue_refresh_token(&connection, Utc::now())
                .unwrap(),
            None
        );
        assert!(
            !library
                .remove_connection(&connection.user_id, &connection.connection_id)
                .unwrap()
        );
    }
}
