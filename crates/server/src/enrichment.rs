//! Having a Document read by the asking user's Provider:
//! `POST /api/documents/{hash}/enrich`.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::post;
use serde_json::json;
use zayla_core::enrichment::{Outcome, provider_for};
use zayla_core::library::Document;
use zayla_core::render::page_count;

use crate::documents::ApiDocument;
use crate::session::SignedIn;
use crate::{AppState, error, not_found};

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/documents/{hash}/enrich", post(enrich))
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
