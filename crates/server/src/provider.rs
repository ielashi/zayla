//! Each user's Provider: `/api/provider` and `/api/provider/models`.
//!
//! The request-body rules ([`destination_from`], [`named_provider`],
//! [`models_at`]) are shared with Setup, which asks the same questions
//! without a session.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Value, json};
use zayla_core::provider::{
    ProviderChoice, ProviderKind, SavedProvider, is_open_router_address, list_models,
    list_open_router_models, open_router_address,
};

use crate::session::SignedIn;
use crate::{AppState, error, json_body};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/provider",
            get(provider_of).put(choose_provider).delete(clear_provider),
        )
        .route("/api/provider/models", post(models))
}

/// A user's Provider as Settings shows it: `ApiProvider` in `src/shared.ts`.
/// Whether a key is held, never the key.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiProvider {
    pub kind: &'static str,
    pub base_url: String,
    pub model: String,
    pub has_key: bool,
    pub zero_retention: bool,
    pub chosen_at: String,
}

impl From<SavedProvider> for ApiProvider {
    fn from(p: SavedProvider) -> Self {
        ApiProvider {
            kind: p.kind.as_str(),
            base_url: p.base_url,
            model: p.model,
            has_key: p.api_key.is_some(),
            zero_retention: p.zero_retention,
            chosen_at: p.chosen_at,
        }
    }
}

/// Where a body sends Documents, both to choose a Provider and to list its
/// models: the address they go to, and whether with Zero retention.
#[derive(Debug, Clone, PartialEq)]
pub struct Destination {
    pub kind: ProviderKind,
    pub base_url: String,
    /// Always false for a Custom Provider, which has none to offer.
    pub zero_retention: bool,
}

/// An http(s) address, trimmed; None when it is not one.
fn http_address(v: &Value) -> Option<String> {
    let s = v.as_str()?.trim();
    let parsed = url::Url::parse(s).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| s.to_owned())
}

/// Where a body sends Documents, or why it names nowhere. A body naming no
/// kind is Custom. OpenRouter takes no address, and has Zero retention unless
/// the body turns it off; Custom takes any address but OpenRouter's, which is
/// reached only by choosing it.
pub fn destination_from(body: &Value) -> Result<Destination, String> {
    let kind = body.get("kind");
    if kind.and_then(Value::as_str) == Some("openrouter") {
        return Ok(Destination {
            kind: ProviderKind::OpenRouter,
            base_url: open_router_address(),
            zero_retention: body.get("zeroRetention") != Some(&Value::Bool(false)),
        });
    }
    if kind.is_some_and(|k| k.as_str() != Some("custom")) {
        return Err("a provider is either OpenRouter or Custom".into());
    }
    let base_url = body
        .get("baseUrl")
        .and_then(http_address)
        .ok_or("a Custom provider needs an http(s) address")?;
    if is_open_router_address(&base_url) {
        return Err("that is OpenRouter's address: choose OpenRouter instead".into());
    }
    Ok(Destination {
        kind: ProviderKind::Custom,
        base_url,
        zero_retention: false,
    })
}

/// The Provider a body names, and its model, before its key; or why it names none.
pub fn named_provider(body: &Value) -> Result<(Destination, String), String> {
    let destination = destination_from(body)?;
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if model.is_empty() {
        return Err("a provider needs a model".into());
    }
    Ok((destination, model.to_owned()))
}

/// The models a destination offers, as an answer: OpenRouter's that read
/// Documents, and whatever a Custom address lists. An address that doesn't
/// answer is a 502: it was asked and couldn't say, which isn't offering none.
pub async fn models_at(destination: Destination, api_key: Option<String>) -> Response {
    let listed = tokio::task::spawn_blocking(move || match destination.kind {
        ProviderKind::OpenRouter => list_open_router_models(
            &destination.base_url,
            api_key.as_deref(),
            destination.zero_retention,
        ),
        ProviderKind::Custom => list_models(&destination.base_url, api_key.as_deref()),
    })
    .await;
    match listed {
        Ok(Ok(models)) => Json(json!({ "models": models })).into_response(),
        Ok(Err(message)) => error(StatusCode::BAD_GATEWAY, message),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// The asking user's Provider.
async fn provider_of(State(state): State<AppState>, SignedIn(user): SignedIn) -> Response {
    let provider = state
        .library()
        .user(&user.id)
        .and_then(|u| u.provider())
        .map(ApiProvider::from);
    Json(json!({ "provider": provider })).into_response()
}

/// Choose the asking user's Provider. A key left out keeps the one held, but
/// only for the address it was given for; a null or empty key removes it.
async fn choose_provider(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let (destination, model) = match named_provider(&body) {
        Ok(named) => named,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    let mut library = state.library();
    let api_key = match body.get("apiKey") {
        None => library
            .user(&user.id)
            .and_then(|u| u.key_for(&destination.base_url)),
        Some(Value::String(key)) => Some(key.trim().to_owned()),
        Some(_) => None,
    };
    let choice = ProviderChoice {
        kind: destination.kind,
        base_url: destination.base_url,
        model,
        api_key,
        zero_retention: destination.zero_retention,
    };
    if let Err(e) = library.save_provider(&user.id, choice) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let provider = library
        .user(&user.id)
        .and_then(|u| u.provider())
        .map(ApiProvider::from);
    Json(json!({ "provider": provider })).into_response()
}

/// Leave the asking user with no Provider.
async fn clear_provider(State(state): State<AppState>, SignedIn(user): SignedIn) -> Response {
    if let Err(e) = state.library().clear_provider(&user.id) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    Json(json!({ "provider": null })).into_response()
}

/// The models an address offers, for choosing before the Provider is saved.
/// Without a key, the one the asking user holds for that address is used.
async fn models(State(state): State<AppState>, SignedIn(user): SignedIn, body: Bytes) -> Response {
    let body = json_body(&body);
    let destination = match destination_from(&body) {
        Ok(destination) => destination,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    let given = body
        .get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| !k.is_empty())
        .map(str::to_owned);
    let api_key = given.or_else(|| {
        state
            .library()
            .user(&user.id)
            .and_then(|u| u.key_for(&destination.base_url))
    });
    models_at(destination, api_key).await
}
