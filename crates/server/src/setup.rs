//! `/api/setup`: claiming a Library with no user. Every route refuses once
//! the Library has a user, and refuses anything that doesn't carry the Setup
//! code this process printed at start, before it looks at anything else.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use chrono::Utc;
use serde_json::{Value, json};
use zayla_core::auth::password::{self, PASSWORD_RULE};
use zayla_core::provider::ProviderChoice;
use zayla_core::reading_languages::reading_languages_from;
use zayla_core::setup::{self, SetupChoices, SetupError};

use crate::AppState;
use crate::provider::{destination_from, models_at, named_provider};
use crate::session::session_cookie;
use crate::{error, json_body};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/setup/code", post(check_code))
        .route("/api/setup/models", post(models))
        .route("/api/setup", post(finish))
}

fn setup_closed() -> Response {
    error(StatusCode::FORBIDDEN, SetupError::Closed.to_string())
}

/// Why this request may not go on with Setup, or None when it may: Setup is
/// over once anyone exists, and closed without the code.
fn refuse(state: &AppState, body: &Value) -> Option<Response> {
    if state.library().has_users() {
        return Some(setup_closed());
    }
    // Everyone was removed (`auth-reset`) after this process started with a
    // user, so it printed no code: only a restart prints one.
    let Some(code) = state.setup_code() else {
        return Some(error(
            StatusCode::FORBIDDEN,
            "restart the server, and it will print a Setup code",
        ));
    };
    let typed = body.get("code").and_then(Value::as_str);
    if !typed.is_some_and(|typed| setup::is_code(typed, code)) {
        return Some(error(
            StatusCode::FORBIDDEN,
            "that isn't the Setup code in the server's logs",
        ));
    }
    None
}

/// A key as a Setup body gives it: trimmed, and None when there is none.
fn api_key(body: &Value) -> Option<String> {
    body.get("apiKey")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
}

/// Check the code alone, so a wrong one is refused before anything else is asked.
async fn check_code(State(state): State<AppState>, body: Bytes) -> Response {
    if let Some(refused) = refuse(&state, &json_body(&body)) {
        return refused;
    }
    Json(json!({ "ok": true })).into_response()
}

/// "List models" for Setup's Provider step, which has no session yet: the
/// code stands in for one. The key is the one typed, or none.
async fn models(State(state): State<AppState>, body: Bytes) -> Response {
    let body = json_body(&body);
    if let Some(refused) = refuse(&state, &body) {
        return refused;
    }
    match destination_from(&body) {
        Ok(destination) => models_at(destination, api_key(&body)).await,
        Err(why) => error(StatusCode::BAD_REQUEST, why),
    }
}

/// The Provider a Setup body chose, None for none, or why it chose badly.
fn provider_from(value: Option<&Value>) -> Result<Option<ProviderChoice>, String> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let (destination, model) = named_provider(value)?;
    Ok(Some(ProviderChoice {
        kind: destination.kind,
        base_url: destination.base_url,
        model,
        api_key: api_key(value),
        zero_retention: destination.zero_retention,
    }))
}

/// Finish: create the owner with a password, Reading languages and maybe a
/// Provider, all at once, and sign them in.
async fn finish(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let body = json_body(&body);
    if let Some(refused) = refuse(&state, &body) {
        return refused;
    }
    let Some(typed) = body
        .get("password")
        .and_then(Value::as_str)
        .filter(|p| password::is_acceptable(p))
        .map(str::to_owned)
    else {
        return error(StatusCode::BAD_REQUEST, PASSWORD_RULE);
    };
    let reading_languages =
        match reading_languages_from(body.get("languages").unwrap_or(&Value::Null)) {
            Ok(languages) => languages,
            Err(why) => return error(StatusCode::BAD_REQUEST, why),
        };
    let provider = match provider_from(body.get("provider")) {
        Ok(provider) => provider,
        Err(why) => return error(StatusCode::BAD_REQUEST, why),
    };
    let hashed = state.password_limits.run(move || password::hash(&typed));
    let password_hash = match hashed.await {
        Ok(hash) => hash,
        Err(not_done) => return not_done.into_response(),
    };
    let choices = SetupChoices {
        password_hash,
        reading_languages,
        provider: provider.map(ProviderChoice::chosen_now),
    };
    let now = Utc::now();
    let mut library = state.library();
    // Checked again here, after hashing: two Setups racing are told apart.
    let owner = match library.complete_setup(choices, now) {
        Ok(owner) => owner,
        Err(SetupError::Closed) => return setup_closed(),
        Err(SetupError::Io(e)) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let token = match library.create_session(&owner.id, now) {
        Ok(token) => token,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    drop(library);
    (
        [(SET_COOKIE, session_cookie(&headers, &token))],
        Json(json!({
            "authenticated": true,
            "user": { "id": owner.id, "username": owner.file.username },
        })),
    )
        .into_response()
}
