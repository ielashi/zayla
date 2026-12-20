//! `/api/documents` and what hangs off a Document: the gallery's list and a
//! Document's Original.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, get};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;
use zayla_core::files::document::{Deadline, Party};
use zayla_core::library::Document;
use zayla_core::render::page_count;

use crate::session::SignedIn;
use crate::{AppState, not_found};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/documents", get(list))
        // Answers every method, as the TypeScript backend's does.
        .route("/api/documents/{hash}/original", any(original))
}

/// A Document as the gallery gets it: `ApiDocument` in `src/shared.ts`, the
/// wire contract with the frontend, in the same key order.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiDocument {
    pub hash: String,
    pub filename: String,
    pub mime: String,
    pub ext: String,
    pub bytes: u64,
    pub added_at: String,
    pub status: String,
    pub title: Option<String>,
    pub people: Vec<String>,
    pub date: Option<String>,
    pub read_date: Option<String>,
    pub date_set_by_owner: bool,
    pub languages: Vec<String>,
    pub keywords: Vec<String>,
    pub summary: Option<String>,
    pub sender: Option<Party>,
    pub receiver: Option<Party>,
    pub deadlines: Vec<Deadline>,
    pub read_by: Option<String>,
    pub pages: Option<u32>,
}

impl ApiDocument {
    /// `d` as a user reading in `languages` is shown it, with `pages` pages.
    pub fn new(d: &Document, languages: &[String], pages: Option<u32>) -> Self {
        let shown = d.shown_text(languages);
        let f = &d.file;
        ApiDocument {
            hash: d.hash.clone(),
            filename: f.filename.clone(),
            mime: f.mime.clone(),
            ext: f.ext.clone(),
            bytes: f.bytes,
            added_at: f.added_at.clone(),
            status: f.status.clone(),
            title: shown.map(|t| t.title.clone()),
            people: f.people.clone().unwrap_or_default(),
            date: d.date().map(str::to_owned),
            read_date: f.date.clone(),
            date_set_by_owner: f.owner.is_some(),
            languages: f.languages.clone().unwrap_or_default(),
            keywords: f.keywords.clone().unwrap_or_default(),
            summary: shown.map(|t| t.summary.clone()).filter(|s| !s.is_empty()),
            sender: f.sender.clone(),
            receiver: f.receiver.clone(),
            deadlines: f.deadlines.clone().unwrap_or_default(),
            read_by: d.read_by().map(str::to_owned),
            pages,
        }
    }
}

/// Every Document, the latest filed first, in the user's Reading languages.
async fn list(State(state): State<AppState>, SignedIn(user): SignedIn) -> Response {
    let (root, documents) = {
        let library = state.library();
        let documents: Vec<Document> = library.list_documents().into_iter().cloned().collect();
        (library.root().to_owned(), documents)
    };
    let languages = user.reading_languages();
    let renderer = state.renderer.clone();
    let listed = tokio::task::spawn_blocking(move || {
        documents
            .iter()
            .map(|d| ApiDocument::new(d, &languages, page_count(&root, d, renderer.as_ref())))
            .collect::<Vec<_>>()
    })
    .await;
    match listed {
        Ok(listed) => Json(listed).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// The types a browser may open in place, which run nothing from the file.
/// It lists what is known to be safe, so a type nobody thought about is
/// downloaded.
const OPENS_IN_PLACE: &[&str] = &[
    "application/pdf",
    "image/jpeg",
    "image/png",
    "image/gif",
    "image/webp",
];

/// What JavaScript's `encodeURIComponent` leaves as it is.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// A Document's Original, byte for byte. Anyone may have written it, and it is
/// served from the origin the owner is signed in to, so anything that doesn't
/// open in place is downloaded and sandboxed. A PDF gets no sandbox, which
/// would keep it from the browser's viewer.
async fn original(
    State(state): State<AppState>,
    _: SignedIn,
    Path(hash): Path<String>,
) -> Response {
    let found = {
        let library = state.library();
        library.find_document(&hash).map(|d| {
            (
                library.original_path(d),
                d.file.mime.clone(),
                d.file.filename.clone(),
            )
        })
    };
    let Some((path, mime, filename)) = found else {
        return not_found();
    };
    let Ok(bytes) = tokio::fs::read(&path).await else {
        return not_found();
    };
    let in_place = OPENS_IN_PLACE.contains(&mime.as_str());
    let disposition = format!(
        "{}; filename=\"{}\"",
        if in_place { "inline" } else { "attachment" },
        utf8_percent_encode(&filename, URI_COMPONENT)
    );
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    let header_value = |text: &str| {
        HeaderValue::from_str(text).unwrap_or(HeaderValue::from_static("application/octet-stream"))
    };
    headers.insert(header::CONTENT_TYPE, header_value(&mime));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    if let Ok(value) = HeaderValue::from_str(&disposition) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    if !in_place {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("sandbox; default-src 'none'"),
        );
    }
    response
}
