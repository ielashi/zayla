//! Each user's Provider and Reading languages, and having a Document read:
//! `/api/provider`, `/api/provider/models`, `/api/reading-languages` and
//! `POST /api/documents/{hash}/enrich`.
//!
//! The request-body rules ([`destination_from`], [`named_provider`],
//! [`models_at`]) are shared with Setup, which asks the same questions
//! without a session.

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use serde::Serialize;
use serde_json::{Value, json};
use zayla_core::enrichment::{Outcome, provider_for};
use zayla_core::library::Document;
use zayla_core::provider::{
    ProviderChoice, ProviderKind, SavedProvider, is_open_router_address, list_models,
    list_open_router_models, open_router_address,
};
use zayla_core::reading_languages::reading_languages_from;
use zayla_core::render::page_count;

use crate::documents::ApiDocument;
use crate::session::SignedIn;
use crate::{AppState, not_found};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/provider",
            get(provider_of).put(choose_provider).delete(clear_provider),
        )
        .route("/api/provider/models", post(models))
        .route(
            "/api/reading-languages",
            get(reading_languages).put(choose_reading_languages),
        )
        .route("/api/documents/{hash}/enrich", post(enrich))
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

/// A request body as JSON, or null when it isn't JSON, as the TypeScript
/// backend reads every body.
pub fn json_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

/// An answer of `{"error": message}` with `status`.
pub fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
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

/// The asking user's Reading languages.
async fn reading_languages(State(state): State<AppState>, SignedIn(user): SignedIn) -> Response {
    let languages = state
        .library()
        .user(&user.id)
        .map(|u| u.reading_languages())
        .unwrap_or_default();
    Json(json!({ "languages": languages })).into_response()
}

/// Replace the asking user's Reading languages.
async fn choose_reading_languages(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let languages = match reading_languages_from(body.get("languages").unwrap_or(&Value::Null)) {
        Ok(languages) => languages,
        Err(message) => return error(StatusCode::BAD_REQUEST, message),
    };
    let mut library = state.library();
    if let Err(e) = library.set_reading_languages(&user.id, languages) {
        return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let languages = library
        .user(&user.id)
        .map(|u| u.reading_languages())
        .unwrap_or_default();
    Json(json!({ "languages": languages })).into_response()
}

/// Have a Document read by the asking user's Provider, in their Reading
/// languages. A user with no Provider is a state, not a failure: a 409
/// carrying `noProvider`, and the Document stays filed, waiting to be read.
/// Any failure to read it is a 500 saying why.
async fn enrich(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(hash): Path<String>,
) -> Response {
    let found = {
        let library = state.library();
        let user = library.user(&user.id).cloned();
        library
            .find_document(&hash)
            .map(|d| (d.clone(), library.original_path(d), user))
    };
    let Some((document, original, Some(user))) = found else {
        return not_found();
    };
    let provider = match provider_for(user.provider().as_ref(), &Default::default()) {
        Ok(provider) => provider,
        Err(no_provider) => {
            return (
                StatusCode::CONFLICT,
                Json(json!({ "error": no_provider.to_string(), "noProvider": true })),
            )
                .into_response();
        }
    };
    let languages = user.reading_languages();

    // The Provider is slow: read with the Library let go, then file what was read.
    let read = {
        let (provider, document, languages) =
            (provider.clone(), document.clone(), languages.clone());
        tokio::task::spawn_blocking(move || {
            provider.read(
                &original,
                &document.file.mime,
                &document.file.filename,
                &languages,
            )
        })
        .await
    };
    let reading = match read {
        Ok(Ok(reading)) => reading,
        Ok(Err(e)) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };
    let cost = reading.cost_usd;
    let filed = state
        .library()
        .file_reading(&document.hash, &provider, reading, &languages);
    let outcome = match filed {
        Ok(outcome) => outcome,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    if let Some(cost) = cost {
        let status = match outcome {
            Outcome::Enriched { .. } => "enriched",
            Outcome::Deleted => "deleted",
        };
        println!(
            "{status} {} via {} at {}: ${cost:.4}",
            &document.hash[..8.min(document.hash.len())],
            provider.model,
            provider.base_url
        );
    }
    respond_with(&state, &document.hash, &languages).await
}

/// The Document as it is now filed, as the gallery gets it; 404 when it was
/// deleted while it was being read.
async fn respond_with(state: &AppState, hash: &str, languages: &[String]) -> Response {
    let (root, document): (_, Option<Document>) = {
        let library = state.library();
        (library.root().to_owned(), library.document(hash).cloned())
    };
    let Some(document) = document else {
        return not_found();
    };
    let renderer = state.renderer.clone();
    let languages = languages.to_vec();
    let api = tokio::task::spawn_blocking(move || {
        ApiDocument::new(
            &document,
            &languages,
            page_count(&root, &document, renderer.as_ref()),
        )
    })
    .await;
    match api {
        Ok(api) => Json(api).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
