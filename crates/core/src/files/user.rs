//! `users/<id>.yaml`: one user, with their sign-in credentials, sessions,
//! settings and Connections. Fields are in the order the TypeScript backend
//! writes them; a hand-written file holding only some of them is readable.

use serde::{Deserialize, Serialize};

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
    pub created_at: String,
    pub last_used_at: Option<String>,
}

/// A signed-in browser: the token its cookie carries, and until when.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionFile {
    pub token: String,
    pub created_at: String,
    pub expires_at: String,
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
