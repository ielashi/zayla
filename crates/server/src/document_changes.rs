//! What changes the archive's Documents: adding them (`POST /api/documents`),
//! the Owner's date (`PATCH /api/documents/{hash}`) and Delete (`DELETE
//! /api/documents/{hash}`). PATCH and DELETE take the full hash, never a prefix.

use std::path::Path as FsPath;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Multipart, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{patch, post};
use serde_json::{Value, json};
use zayla_core::document_edits::is_calendar_date;
use zayla_core::files::document::OwnerFields;
use zayla_core::import::{DeleteError, Imported};
use zayla_core::library::Document;
use zayla_core::render::page_count;

use crate::documents::ApiDocument;
use crate::session::SignedIn;
use crate::{AppState, not_found};

/// As much as Bun lets a request carry by default.
const IMPORT_LIMIT: usize = 128 * 1024 * 1024;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/documents",
            post(add).layer(DefaultBodyLimit::max(IMPORT_LIMIT)),
        )
        .route(
            "/api/documents/{hash}",
            patch(set_owner).delete(delete).fallback(not_found_fallback),
        )
}

async fn not_found_fallback() -> Response {
    not_found()
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

/// `d` as the gallery gets it, counting its pages off the async runtime.
async fn api_document(state: &AppState, d: Document, languages: Vec<String>) -> Value {
    let root = state.library().root().to_owned();
    let renderer = state.renderer.clone();
    tokio::task::spawn_blocking(move || {
        let pages = page_count(&root, &d, renderer.as_ref());
        serde_json::to_value(ApiDocument::new(&d, &languages, pages)).unwrap_or(Value::Null)
    })
    .await
    .unwrap_or(Value::Null)
}

/// Add one or more files (multipart, field `files`), each answered in order:
/// the Document and whether it was there already, or why it wasn't added.
async fn add(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    mut form: Multipart,
) -> Response {
    let mut received: Vec<(String, Bytes)> = Vec::new();
    loop {
        match form.next_field().await {
            Ok(Some(field)) => {
                if field.name() != Some("files") {
                    continue;
                }
                let Some(name) = field.file_name().map(str::to_owned) else {
                    continue;
                };
                match field.bytes().await {
                    Ok(bytes) => received.push((name, bytes)),
                    Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text()),
                }
            }
            Ok(None) => break,
            Err(e) => return error(StatusCode::BAD_REQUEST, &e.body_text()),
        }
    }
    if received.is_empty() {
        return error(
            StatusCode::BAD_REQUEST,
            "no files in upload (field 'files')",
        );
    }
    let languages = user.reading_languages();
    let mut answers = Vec::new();
    for (name, bytes) in received {
        let state_for_import = state.clone();
        let filename = name.clone();
        let imported =
            tokio::task::spawn_blocking(move || import_bytes(&state_for_import, &filename, &bytes))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
        let filed = imported.and_then(|imported| {
            let document = state.library().document(&imported.hash).cloned();
            document
                .map(|document| (document, imported.deduped))
                .ok_or_else(|| "import succeeded but record vanished".to_owned())
        });
        match filed {
            Ok((document, deduped)) => {
                let mut answer = api_document(&state, document, languages.clone()).await;
                if let Value::Object(map) = &mut answer {
                    map.insert("deduped".into(), Value::Bool(deduped));
                }
                answers.push(answer);
            }
            Err(message) => answers.push(json!({ "filename": name, "error": message })),
        }
    }
    Json(answers).into_response()
}

/// Write a file received to a folder of its own under its own name (without any
/// folder it claims), and add it from there.
fn import_bytes(state: &AppState, name: &str, bytes: &[u8]) -> Result<Imported, String> {
    let dir = tempfile::Builder::new()
        .prefix("zayla-import-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    let base = FsPath::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "upload".into());
    let path = dir.path().join(base);
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    let imported = state.library().import_file(&path);
    imported.map_err(|e| e.to_string())
}

/// What a PATCH body says the owner set: `Some(fields)`, `Some(None)` to drop
/// them, or none when the body says neither.
fn body_owner(body: &Value) -> Option<Option<OwnerFields>> {
    let owner = body.as_object()?.get("owner")?;
    if owner.is_null() {
        return Some(None);
    }
    match owner.as_object()?.get("date")? {
        Value::Null => Some(Some(OwnerFields { date: None })),
        Value::String(date) if is_calendar_date(date) => Some(Some(OwnerFields {
            date: Some(date.clone()),
        })),
        _ => None,
    }
}

/// Set the Owner's date: `{ owner: { date } }`, a null date for "no date", or
/// `{ owner: null }` to go back to the date the Enrichment read.
async fn set_owner(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(hash): Path<String>,
    body: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let Some(owner) = body_owner(&body) else {
        return error(
            StatusCode::BAD_REQUEST,
            "expected { owner: { date } } with a yyyy-mm-dd date or null, or { owner: null }",
        );
    };
    let updated = {
        let mut library = state.library();
        match library.set_owner(&hash, owner) {
            Ok(true) => library.document(&hash).cloned(),
            Ok(false) => None,
            Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        }
    };
    let Some(updated) = updated else {
        return not_found();
    };
    Json(api_document(&state, updated, user.reading_languages()).await).into_response()
}

/// Delete one Document, for good: there is no trash.
async fn delete(State(state): State<AppState>, _: SignedIn, Path(hash): Path<String>) -> Response {
    let deleted = state.library().delete_document(&hash);
    match deleted {
        Ok(d) => Json(json!({ "hash": d.hash, "filename": d.filename })).into_response(),
        Err(DeleteError::NoDocument(_)) => not_found(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}
