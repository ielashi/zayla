//! Having a Document read by the asking user's Provider:
//! `POST /api/documents/{hash}/enrich`, or `?only=details` or `?only=text` for
//! one step of the reading.

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use serde::Deserialize;
use serde_json::{Value, json};
use zayla_core::enrichment::{Outcome, Step, provider_for};

use crate::documents::api_document;
use crate::session::SignedIn;
use crate::{AppState, error, not_found};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/{hash}/enrich", post(enrich))
}

#[derive(Debug, Deserialize)]
struct Asked {
    only: Option<String>,
}

/// Have a Document read by the asking user's Provider, in their Reading
/// languages. A user with no Provider is a state, not a failure: a 409
/// carrying `noProvider`, and the Document stays filed, waiting to be read.
/// When only part of what was asked could be read, that is filed and the
/// Document answered carrying a `problem` that says what couldn't; when none
/// of it could, a 500 says why.
async fn enrich(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(hash): Path<String>,
    Query(asked): Query<Asked>,
) -> Response {
    let steps = match asked.only.as_deref().map(Step::named) {
        None => Step::ALL.to_vec(),
        Some(Some(step)) => vec![step],
        Some(None) => return error(StatusCode::BAD_REQUEST, "only is \"details\" or \"text\""),
    };
    let found = {
        let library = state.library();
        let user = library.user(&user.id).cloned();
        library
            .find_document(&hash)
            .map(|d| (d.clone(), library.root().to_owned(), user))
    };
    let Some((document, root, Some(user))) = found else {
        return not_found();
    };
    let hash = document.hash.clone();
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
        let (provider, languages) = (provider.clone(), languages.clone());
        let renderer = state.renderer.clone();
        tokio::task::spawn_blocking(move || {
            provider.read(&root, &document, renderer.as_ref(), &languages, &steps)
        })
        .await
    };
    let Ok(reading) = read else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let cost = reading.cost_usd;
    let filed = state
        .library()
        .file_reading(&hash, &provider, reading, &languages);
    if let Some(cost) = cost {
        let status = match &filed {
            Ok(Outcome::Filed { problem: None, .. }) => "read",
            Ok(Outcome::Filed { .. }) => "partly read",
            Ok(Outcome::Deleted) => "deleted",
            Err(_) => "failed",
        };
        println!(
            "{status} {} via {} at {}: ${cost:.4}",
            &hash[..8.min(hash.len())],
            provider.model,
            provider.base_url
        );
    }
    let problem = match filed {
        Ok(Outcome::Filed { problem, .. }) => problem,
        Ok(Outcome::Deleted) => return not_found(),
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    };
    let document = state.library().document(&hash).cloned();
    let Some(document) = document else {
        return not_found();
    };
    let mut answer = api_document(&state, document, languages).await;
    if let (Value::Object(map), Some(problem)) = (&mut answer, problem) {
        map.insert("problem".into(), problem.into());
    }
    Json(answer).into_response()
}
