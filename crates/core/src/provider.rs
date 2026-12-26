//! Providers: the OpenAI-compatible server each user sends their Documents to
//! for reading, which model reads them there, and the key it takes. OpenRouter
//! is one, chosen by name; any other server is a Custom one.
//!
//! The models an address offers are asked for over HTTP, blocking, so the core
//! needs no async runtime: a server calls these off its async threads.

use std::io;
use std::time::Duration;

use chrono::Utc;
use serde_json::Value;

use crate::files::user::ProviderFile;
use crate::js_compat;
use crate::library::{Library, User};

/// OpenRouter's own address.
const OPEN_ROUTER: &str = "https://openrouter.ai/api/v1";

/// OpenRouter's one address. `OPENROUTER_BASE_URL` stands another in its
/// place, so an OpenRouter Provider can be tried offline.
pub fn open_router_address() -> String {
    std::env::var("OPENROUTER_BASE_URL")
        .ok()
        .filter(|address| !address.is_empty())
        .unwrap_or_else(|| OPEN_ROUTER.to_owned())
}

/// Whether an address is OpenRouter's, whatever its path or letter case.
pub fn is_open_router_address(address: &str) -> bool {
    url::Url::parse(address)
        .ok()
        .and_then(|u| u.host_str().map(str::to_lowercase))
        .is_some_and(|host| host == "openrouter.ai" || host.ends_with(".openrouter.ai"))
}

/// Which kind of Provider: OpenRouter, chosen by name, or any other server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    OpenRouter,
    Custom,
}

impl ProviderKind {
    /// As files and the API name it.
    pub fn as_str(self) -> &'static str {
        match self {
            ProviderKind::OpenRouter => "openrouter",
            ProviderKind::Custom => "custom",
        }
    }
}

/// A user's Provider as it is used: where their Documents go, which model
/// reads them, the key, and whether only hosts that keep nothing may read them.
#[derive(Debug, Clone, PartialEq)]
pub struct SavedProvider {
    pub kind: ProviderKind,
    /// The endpoint, up to and including `/v1`.
    pub base_url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// OpenRouter's Zero retention; a Custom Provider has none to offer.
    pub zero_retention: bool,
    pub chosen_at: String,
}

/// What choosing a Provider names: where, which model and which key. The
/// address of an OpenRouter one is OpenRouter's, whatever it names.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderChoice {
    pub kind: ProviderKind,
    pub base_url: String,
    pub model: String,
    /// None, or an empty key, is no key.
    pub api_key: Option<String>,
    /// Kept only for OpenRouter.
    pub zero_retention: bool,
}

impl ProviderChoice {
    /// The Provider as a user file stores it, chosen now.
    pub fn chosen_now(self) -> ProviderFile {
        let open_router = self.kind == ProviderKind::OpenRouter;
        ProviderFile {
            kind: Some(self.kind.as_str().to_owned()),
            base_url: if open_router {
                open_router_address()
            } else {
                self.base_url
            },
            model: self.model,
            api_key: self.api_key.filter(|key| !key.is_empty()),
            zero_retention: open_router.then_some(self.zero_retention),
            chosen_at: js_compat::iso(Utc::now()),
        }
    }
}

impl User {
    /// Their Provider, or None while they have chosen none. One written
    /// without a kind is OpenRouter when it names OpenRouter's address; an
    /// OpenRouter one always goes to OpenRouter's address, whatever its file says.
    pub fn provider(&self) -> Option<SavedProvider> {
        let file = self.file.provider.as_ref()?;
        let kind = match file.kind.as_deref() {
            Some("openrouter") => ProviderKind::OpenRouter,
            Some(_) => ProviderKind::Custom,
            None if is_open_router_address(&file.base_url) => ProviderKind::OpenRouter,
            None => ProviderKind::Custom,
        };
        let open_router = kind == ProviderKind::OpenRouter;
        Some(SavedProvider {
            kind,
            base_url: if open_router {
                open_router_address()
            } else {
                file.base_url.clone()
            },
            model: file.model.clone(),
            api_key: file.api_key.clone(),
            zero_retention: open_router && file.zero_retention != Some(false),
            chosen_at: file.chosen_at.clone(),
        })
    }

    /// The key they hold for this address: their own Provider's, and only for
    /// its address, so a key is never sent somewhere it was not given for.
    pub fn key_for(&self, base_url: &str) -> Option<String> {
        self.provider()
            .filter(|p| p.base_url == base_url)
            .and_then(|p| p.api_key)
    }
}

impl Library {
    /// Choose this user's Provider, replacing the one they had. Nothing is
    /// read again: Documents already read keep their reading.
    pub fn save_provider(&mut self, user_id: &str, choice: ProviderChoice) -> io::Result<()> {
        let file = choice.chosen_now();
        self.change_user(user_id, |user| user.provider = Some(file))
    }

    /// Leave this user with no Provider, and so with no key.
    pub fn clear_provider(&mut self, user_id: &str) -> io::Result<()> {
        if self.user(user_id).is_none_or(|u| u.file.provider.is_none()) {
            return Ok(());
        }
        self.change_user(user_id, |user| user.provider = None)
    }
}

/// How long a Provider has to list its models.
const LISTING_TIMEOUT: Duration = Duration::from_secs(30);

/// The model ids an address offers, each once and sorted, from its
/// `GET /models`. An address that doesn't answer with a list is an error, so
/// an unreachable server isn't mistaken for one that offers nothing.
pub fn list_models(base_url: &str, api_key: Option<&str>) -> Result<Vec<String>, String> {
    Ok(ids_of(&listing_at(base_url, "/models", api_key)?, "id"))
}

/// The model ids OpenRouter offers for reading Documents, sorted: those that
/// read images and answer in text, and, with Zero
/// retention, only those with a host on its `GET /endpoints/zdr`.
pub fn list_open_router_models(
    base_url: &str,
    api_key: Option<&str>,
    zero_retention: bool,
) -> Result<Vec<String>, String> {
    let listed = listing_at(base_url, "/models", api_key)?;
    let readable: Vec<Value> = listed.into_iter().filter(reads_documents).collect();
    let readable = ids_of(&readable, "id");
    if !zero_retention {
        return Ok(readable);
    }
    let hosted = ids_of(
        &listing_at(base_url, "/endpoints/zdr", api_key)?,
        "model_id",
    );
    Ok(readable
        .into_iter()
        .filter(|id| hosted.contains(id))
        .collect())
}

/// Whether an entry of OpenRouter's `GET /models` reads a Document and answers
/// in words. Images are all it has to take, as a PDF is sent as images of its
/// pages; a `:batch`
/// model is for its batch API, not a request that waits on its answer.
fn reads_documents(entry: &Value) -> bool {
    let Some(id) = entry.get("id").and_then(Value::as_str) else {
        return false;
    };
    if id.ends_with(":batch") {
        return false;
    }
    let architecture = entry.get("architecture");
    let modalities = |key: &str| {
        architecture
            .and_then(|a| a.get(key))
            .and_then(Value::as_array)
    };
    let has = |list: &Vec<Value>, what: &str| list.iter().any(|v| v.as_str() == Some(what));
    let input_ok = modalities("input_modalities").is_some_and(|i| has(i, "image"));
    let output_ok = modalities("output_modalities")
        .is_some_and(|o| o.len() == 1 && o[0].as_str() == Some("text"));
    input_ok && output_ok
}

/// The `data` list an address answers `path` with.
fn listing_at(base_url: &str, path: &str, api_key: Option<&str>) -> Result<Vec<Value>, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(LISTING_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;
    let mut request = client.get(format!("{}{path}", base_url.trim_end_matches('/')));
    if let Some(key) = api_key.filter(|k| !k.is_empty()) {
        request = request.bearer_auth(key);
    }
    let response = request.send().map_err(|e| unreachable(base_url, &e))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{base_url} answered {}", status.as_u16()));
    }
    let body: Option<Value> = response.json_value();
    match body.and_then(|b| b.get("data").cloned()) {
        Some(Value::Array(data)) => Ok(data),
        _ => Err(format!("{base_url} did not answer with a list of models")),
    }
}

/// Why an address gave no answer, in words for the owner. The error itself,
/// with what caused it, goes to the log.
pub(crate) fn unreachable(base_url: &str, e: &reqwest::Error) -> String {
    let mut log = e.to_string();
    let mut cause = std::error::Error::source(e);
    while let Some(why) = cause {
        log.push_str(&format!(": {why}"));
        cause = why.source();
    }
    eprintln!("no answer from the Provider: {log}");
    if e.is_timeout() && !e.is_connect() {
        format!("{base_url} took too long to answer")
    } else {
        format!("{base_url} could not be reached")
    }
}

/// A response's body as JSON, or None when it isn't JSON.
pub(crate) trait JsonBody {
    fn json_value(self) -> Option<Value>;
}

impl JsonBody for reqwest::blocking::Response {
    fn json_value(self) -> Option<Value> {
        self.bytes()
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
    }
}

/// The ids in a listing's `field`, each once and sorted.
fn ids_of(entries: &[Value], field: &str) -> Vec<String> {
    let mut ids: Vec<String> = entries
        .iter()
        .filter_map(|entry| entry.get(field).and_then(Value::as_str))
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .collect();
    // JavaScript's default sort: by UTF-16 code units.
    ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    ids.dedup();
    ids
}
