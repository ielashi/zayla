//! Each user's Reading languages: `/api/reading-languages`.

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::{Value, json};
use zayla_core::reading_languages::reading_languages_from;

use crate::session::SignedIn;
use crate::{AppState, error, json_body};

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/reading-languages",
        get(reading_languages).put(choose_reading_languages),
    )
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
