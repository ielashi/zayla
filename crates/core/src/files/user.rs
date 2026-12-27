//! `users/<id>.yaml`: one user, with their sign-in credentials, sessions,
//! settings and Connections. Fields are in the order the TypeScript backend
//! writes them; a hand-written file holding only some of them is readable.
//!
//! A Provider's key is in it in clear, as Zayla has to send it, so the file
//! and its folder are open to their owner alone.

use std::io;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Access, UnreadableFile, keeper, users_dir};
use crate::auth::token_hash;

/// The file of the user with this id.
pub fn user_path(root: &Path, id: &str) -> PathBuf {
    users_dir(root).join(format!("{id}.yaml"))
}

/// Write a user's file, whole and open to its owner alone.
pub fn write_user(root: &Path, id: &str, file: &UserFile) -> io::Result<()> {
    super::write_yaml_for(&user_path(root, id), file, Access::OwnerOnly)
}

/// Read a user's file, and whether it held a session's token in clear, as
/// versions up to 0.5 wrote them. What is returned never does: such a token
/// is hashed here, so nothing past this point can tell the two apart.
pub fn read_user(path: &Path) -> Result<(UserFile, bool), UnreadableFile> {
    let mut file: UserFile = super::read_yaml(path)?;
    let mut in_clear = false;
    for session in &mut file.sessions {
        in_clear |= session.hash_token();
    }
    Ok((file, in_clear))
}

/// Close `users/` and the user files in it to every account but their owner's,
/// with any copy of one a crash or an editor left beside it. One that can't be
/// closed doesn't keep the rest from being; the first is the error returned.
///
/// Links are left alone: what one leads to may be no part of the Library, and
/// this may run as root.
pub fn close_to_others(root: &Path) -> io::Result<()> {
    let dir = users_dir(root);
    match std::fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
        Ok(found) if found.is_symlink() => {
            return Err(io::Error::other(format!("{} is a link", dir.display())));
        }
        Ok(_) => {}
    }
    let owner = keeper(&dir)?;
    let mut done = close(&dir, 0o700, owner);
    for entry in std::fs::read_dir(&dir)? {
        let closed = entry.and_then(|entry| {
            if entry.file_name().to_string_lossy().contains(".yaml") {
                close(&entry.path(), 0o600, owner)
            } else {
                Ok(())
            }
        });
        done = done.and(closed);
    }
    done
}

/// Give `path` this mode, and as root this owner, if other accounts have any
/// access to it.
fn close(path: &Path, mode: u32, (uid, gid): (u32, u32)) -> io::Result<()> {
    let close = || {
        // Everything below is about this one file, whatever the name leads to later.
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let is_open = || io::Result::Ok(file.metadata()?.permissions().mode() & 0o077 != 0);
        if !is_open()? {
            return Ok(());
        }
        let found = file.metadata()?;
        // Closed while root's, it would shut out the account that reads it
        // now. One with a second name elsewhere isn't only the Library's.
        if found.uid() != uid && (found.is_dir() || found.nlink() == 1) {
            let _ = fchown(&file, Some(uid), Some(gid));
        }
        file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        // Some filesystems accept a mode and don't keep it.
        if is_open()? {
            return Err(io::Error::other("this filesystem doesn't keep file modes"));
        }
        Ok(())
    };
    close().map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))
}

/// A user as their file holds them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UserFile {
    pub username: String,
    pub display_name: Option<String>,
    pub created_at: String,
    /// An argon2id hash in PHC form, when they sign in with a password.
    pub password_hash: Option<String>,
    /// Uppercase codes in order of preference; missing or empty means English.
    #[serde(deserialize_with = "super::null_as_default")]
    pub reading_languages: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub me: Option<Me>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<ProviderFile>,
    #[serde(deserialize_with = "super::null_as_default")]
    pub passkeys: Vec<PasskeyFile>,
    #[serde(deserialize_with = "super::null_as_default")]
    pub sessions: Vec<SessionFile>,
    #[serde(deserialize_with = "super::null_as_default")]
    pub connections: Vec<ConnectionFile>,
}

/// The Person a user marked as Me, by the id they marked.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Me {
    pub person: u64,
    pub marked_at: String,
}

/// The Provider a user sends Documents to.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderFile {
    /// `openrouter` or `custom`; inferred from `base_url` when missing.
    pub kind: Option<String>,
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// Written only for OpenRouter.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zero_retention: Option<bool>,
    pub chosen_at: String,
}

/// A passkey, as `@simplewebauthn` registered it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PasskeyFile {
    /// The credential id, base64url.
    pub id: String,
    /// The COSE public key, base64url.
    pub public_key: String,
    pub counter: u64,
    pub transports: Option<Vec<String>>,
    /// `singleDevice` or `multiDevice`.
    pub device_type: Option<String>,
    pub backed_up: bool,
    /// The host it was made for, the only one it works at. Missing where a
    /// version before it was recorded added the passkey, until it signs in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rp_id: Option<String>,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

/// A signed-in browser: the hash of the token its cookie carries, and until when.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionFile {
    /// SHA-256, in lowercase hex. A session without one signs nobody in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_sha256: Option<String>,
    /// The token itself, where versions up to 0.5 kept it: read, never
    /// written, and taken away by [`read_user`].
    #[serde(skip_serializing)]
    pub(crate) token: Option<String>,
    pub created_at: String,
    pub expires_at: String,
}

impl SessionFile {
    /// Replace a token in clear by its hash; whether there was one. A hash
    /// already there stands: the token beside it is not one Zayla wrote.
    fn hash_token(&mut self) -> bool {
        let Some(token) = self.token.take() else {
            return false;
        };
        if self.token_sha256.is_none() && !token.is_empty() {
            self.token_sha256 = Some(token_hash(&token));
        }
        true
    }

    /// Whether this is the session of `token`, as a cookie carries it.
    pub fn is_for(&self, token: &str) -> bool {
        self.token_sha256.as_deref() == Some(token_hash(token).as_str())
    }
}

/// An agent the user let read their Library over MCP.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionFile {
    pub id: String,
    pub name: String,
    pub redirect_domain: String,
    pub client_id: String,
    pub granted_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_token_sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<String>,
}
