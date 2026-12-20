//! `/api/connections`: the signed-in user's Connections, as Settings shows
//! them under "connected apps": the address to give an agent, and each agent
//! they let in, which they can remove.

use axum::Router;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{delete, get};
use serde_json::json;

use crate::oauth::{issuer, mcp_resource};
use crate::session::SignedIn;
use crate::{AppState, not_found};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/connections", get(list))
        .route("/api/connections/{id}", delete(remove))
}

/// The address is null while `ZAYLA_URL` is unset: there is then nothing an
/// agent could connect to, and Settings says why. Nothing listed would let
/// anyone use a Connection.
async fn list(State(state): State<AppState>, SignedIn(user): SignedIn) -> Response {
    let library = state.library();
    let connections: Vec<_> = library
        .connections(&user.id)
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "name": c.name,
                "redirectDomain": c.redirect_domain,
                "grantedAt": c.granted_at,
                "lastUsedAt": c.last_used_at,
            })
        })
        .collect();
    drop(library);
    Json(json!({
        "address": issuer(&state).map(mcp_resource),
        "connections": connections,
    }))
    .into_response()
}

/// Remove one of the user's Connections. Its agent is cut off at once: its
/// access tokens and refresh token are good only while the Connection is in
/// its user's file.
async fn remove(
    State(state): State<AppState>,
    SignedIn(user): SignedIn,
    Path(id): Path<String>,
) -> Response {
    let removed = state.library().remove_connection(&user.id, &id);
    match removed {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => not_found(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}
