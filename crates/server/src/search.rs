//! `/api/search`: the Documents a query finds, in Best match order. The
//! gallery holds the Documents themselves, and does every other sort itself.

use axum::Router;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde::{Deserialize, Serialize};
use zayla_core::search::{SearchHit, Snippet};

use crate::AppState;
use crate::session::SignedIn;

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/search", get(search))
}

/// One Document a search found: `ApiSearchHit` in `src/shared.ts`.
#[derive(Debug, Serialize)]
pub struct ApiSearchHit {
    pub hash: String,
    pub tier: u8,
    pub snippet: Option<ApiSnippet>,
}

/// `Snippet` in `src/shared.ts`.
#[derive(Debug, Serialize)]
pub struct ApiSnippet {
    pub text: String,
    pub marks: Vec<[usize; 2]>,
}

impl From<SearchHit> for ApiSearchHit {
    fn from(hit: SearchHit) -> Self {
        ApiSearchHit {
            hash: hit.hash,
            tier: hit.tier,
            snippet: hit
                .snippet
                .map(|Snippet { text, marks }| ApiSnippet { text, marks }),
        }
    }
}

#[derive(Debug, Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
}

async fn search(
    State(state): State<AppState>,
    _: SignedIn,
    Query(SearchQuery { q }): Query<SearchQuery>,
) -> Response {
    let found = state.library().search(&q);
    match found {
        Ok(hits) => {
            Json(hits.into_iter().map(ApiSearchHit::from).collect::<Vec<_>>()).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}
