//! `/api/documents` and what hangs off a Document: the gallery's list, and a
//! Document's Original, thumbnail, pages and Transcription.

use std::path::{Path as FsPath, PathBuf};

use axum::Router;
use axum::extract::{Path, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, get};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::Serialize;
use serde_json::Value;
use zayla_core::documents::has_transcription;
use zayla_core::files;
use zayla_core::files::document::Party;
use zayla_core::library::Document;
use zayla_core::naming::NameInDocument;
use zayla_core::render::{self, Renderer, page_count};

use crate::session::SignedIn;
use crate::{AppState, not_found};

pub fn routes() -> Router<AppState> {
    // What hangs off a Document answers every method, as the TypeScript
    // backend's does.
    Router::new()
        .route("/api/documents", get(list))
        .route("/api/documents/{hash}/original", any(original))
        .route("/api/documents/{hash}/thumb", any(thumb))
        .route("/api/documents/{hash}/pages/{n}", any(page))
        .route("/api/documents/{hash}/transcription", any(transcription))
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
    pub names: Vec<ApiName>,
    pub read_by: Option<String>,
    pub transcription: Option<ApiTranscription>,
    pub pages: Option<u32>,
}

/// A name the Document writes, and the entity whose page it leads to.
#[derive(Debug, Serialize)]
pub struct ApiName {
    pub name: String,
    pub kind: &'static str,
    pub id: u64,
}

/// That a Document has a Transcription, and which model made it, when that
/// is recorded.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiTranscription {
    pub read_by: Option<String>,
}

impl ApiDocument {
    /// `d`, of the Library at `root`, as a user reading in `languages` is
    /// shown it, with the `names` it writes. It looks at files, and may have
    /// `renderer` count its pages.
    pub fn new(
        root: &FsPath,
        d: &Document,
        names: Vec<NameInDocument>,
        languages: &[String],
        renderer: &dyn Renderer,
    ) -> Self {
        let shown = d.shown_text(languages);
        let f = &d.file;
        ApiDocument {
            hash: d.hash.clone(),
            filename: f.filename.clone(),
            mime: f.mime.clone(),
            ext: f.ext.clone(),
            bytes: f.bytes,
            added_at: f.added_at.clone(),
            status: f.status.as_str().to_owned(),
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
            names: names
                .into_iter()
                .map(|n| ApiName {
                    name: n.name,
                    kind: n.kind.as_str(),
                    id: n.id,
                })
                .collect(),
            read_by: d.read_by().map(str::to_owned),
            transcription: has_transcription(root, &d.hash).then(|| ApiTranscription {
                read_by: f.transcription.as_ref().map(|t| t.model.clone()),
            }),
            pages: page_count(root, d, renderer),
        }
    }
}

/// `d` as the gallery gets it, looked up off the async runtime.
pub async fn api_document(state: &AppState, d: Document, languages: Vec<String>) -> Value {
    let (root, names) = {
        let library = state.library();
        let naming = library.naming();
        let names = naming.names_in(&d.file, &naming.answers_for());
        (library.root().to_owned(), names)
    };
    let renderer = state.renderer.clone();
    tokio::task::spawn_blocking(move || {
        serde_json::to_value(ApiDocument::new(
            &root,
            &d,
            names,
            &languages,
            renderer.as_ref(),
        ))
        .unwrap_or(Value::Null)
    })
    .await
    .unwrap_or(Value::Null)
}

/// Every Document, the latest filed first, in the user's Reading languages.
async fn list(State(state): State<AppState>, SignedIn(user): SignedIn) -> Response {
    let (root, documents) = {
        let library = state.library();
        let naming = library.naming();
        let answers = naming.answers_for();
        let documents: Vec<(Document, Vec<NameInDocument>)> = library
            .list_documents()
            .into_iter()
            .map(|d| (d.clone(), naming.names_in(&d.file, &answers)))
            .collect();
        (library.root().to_owned(), documents)
    };
    let languages = user.reading_languages();
    let renderer = state.renderer.clone();
    let listed = tokio::task::spawn_blocking(move || {
        documents
            .into_iter()
            .map(|(d, names)| ApiDocument::new(&root, &d, names, &languages, renderer.as_ref()))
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

/// What a handler needs of a Document to serve it, copied out of the Library
/// so that it can let go of it before reading files or drawing.
struct Found {
    root: PathBuf,
    document: Document,
}

impl Found {
    /// The one Document `hash` (in full, or a prefix) names.
    fn by(state: &AppState, hash: &str) -> Option<Found> {
        let library = state.library();
        let document = library.find_document(hash)?.clone();
        Some(Found {
            root: library.root().to_owned(),
            document,
        })
    }

    /// Its Original, served as [`original`] serves it.
    async fn original(&self) -> Response {
        let f = &self.document.file;
        let path = files::object_path(&self.root, &self.document.hash, &f.ext);
        original_response(&path, &f.mime, &f.filename).await
    }
}

/// A Document's Original, byte for byte.
async fn original(
    State(state): State<AppState>,
    _: SignedIn,
    Path(hash): Path<String>,
) -> Response {
    match Found::by(&state, &hash) {
        Some(found) => found.original().await,
        None => not_found(),
    }
}

/// A Document's thumbnail: a PDF's first page drawn small, an image itself,
/// and nothing for anything else or a PDF that can't be drawn.
async fn thumb(State(state): State<AppState>, _: SignedIn, Path(hash): Path<String>) -> Response {
    let Some(found) = Found::by(&state, &hash) else {
        return not_found();
    };
    if found.document.file.mime.starts_with("image/") {
        return found.original().await;
    }
    let renderer = state.renderer.clone();
    let drawn = tokio::task::spawn_blocking(move || {
        render::thumbnail(&found.root, &found.document, renderer.as_ref())
    })
    .await;
    match drawn {
        Ok(Some(jpeg)) => jpeg_response(&jpeg).await,
        _ => not_found(),
    }
}

/// Page `n` (from 1) of a Document: a PDF's drawn, an image's one page
/// itself, and nothing past its last page or for a type without pages.
async fn page(
    State(state): State<AppState>,
    _: SignedIn,
    Path((hash, n)): Path<(String, String)>,
) -> Response {
    let Some(n) = page_number(&n) else {
        return not_found();
    };
    let Some(found) = Found::by(&state, &hash) else {
        return not_found();
    };
    let renderer = state.renderer.clone();
    let drawn = tokio::task::spawn_blocking(move || {
        let pages = page_count(&found.root, &found.document, renderer.as_ref());
        if pages.is_none_or(|pages| n > pages) {
            return (found, None, false);
        }
        if found.document.file.mime.starts_with("image/") {
            return (found, None, true);
        }
        let jpeg = render::page(&found.root, &found.document, n, renderer.as_ref());
        (found, jpeg, false)
    })
    .await;
    match drawn {
        Ok((found, _, true)) => found.original().await,
        Ok((_, Some(jpeg), _)) => jpeg_response(&jpeg).await,
        _ => not_found(),
    }
}

/// A page number as a path gives it: digits, not starting with 0.
fn page_number(text: &str) -> Option<u32> {
    let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits || text.starts_with('0') {
        return None;
    }
    text.parse().ok()
}

/// A Document's Transcription, exactly as written: empty for a Document
/// without words, and nothing when it has none.
async fn transcription(
    State(state): State<AppState>,
    _: SignedIn,
    Path(hash): Path<String>,
) -> Response {
    let Some(found) = Found::by(&state, &hash) else {
        return not_found();
    };
    let path = files::transcription_path(&found.root, &found.document.hash);
    match tokio::fs::read(&path).await {
        Ok(text) => ([(header::CONTENT_TYPE, "text/plain; charset=utf-8")], text).into_response(),
        Err(_) => not_found(),
    }
}

/// A drawing, as a JPEG.
async fn jpeg_response(path: &FsPath) -> Response {
    match tokio::fs::read(path).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response(),
        Err(_) => not_found(),
    }
}

/// An Original, byte for byte. Anyone may have written it, and it is served
/// from the origin the owner is signed in to, so anything that doesn't open in
/// place is downloaded and sandboxed. A PDF gets no sandbox, which would keep
/// it from the browser's viewer.
async fn original_response(path: &FsPath, mime: &str, filename: &str) -> Response {
    let Ok(bytes) = tokio::fs::read(path).await else {
        return not_found();
    };
    let in_place = OPENS_IN_PLACE.contains(&mime);
    let disposition = format!(
        "{}; filename=\"{}\"",
        if in_place { "inline" } else { "attachment" },
        utf8_percent_encode(filename, URI_COMPONENT)
    );
    let mut response = bytes.into_response();
    let headers = response.headers_mut();
    let header_value = |text: &str| {
        HeaderValue::from_str(text).unwrap_or(HeaderValue::from_static("application/octet-stream"))
    };
    headers.insert(header::CONTENT_TYPE, header_value(mime));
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
