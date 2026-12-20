//! The gate: a request is let through when its session cookie names a
//! session in a user file that hasn't lapsed. A handler asks for
//! [`SignedIn`] to be gated, and gets the user it is for.

use axum::Json;
use axum::extract::FromRequestParts;
use axum::http::StatusCode;
use axum::http::header::COOKIE;
use axum::http::request::Parts;
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use zayla_core::library::User;

use crate::AppState;

/// The cookie a browser holds a session in.
pub const SESSION_COOKIE: &str = "zayla_session";

/// The user a request is signed in as.
#[derive(Debug, Clone)]
pub struct SignedIn(pub User);

/// The answer to a request carrying no valid session, wherever the gate is.
#[derive(Debug, Clone, Copy)]
pub struct Unauthorized;

impl IntoResponse for Unauthorized {
    fn into_response(self) -> Response {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "unauthorized" })),
        )
            .into_response()
    }
}

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = Unauthorized;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Unauthorized> {
        let token = cookie(parts, SESSION_COOKIE).ok_or(Unauthorized)?;
        state
            .library()
            .session_user(&token, chrono::Utc::now())
            .cloned()
            .map(SignedIn)
            .ok_or(Unauthorized)
    }
}

/// The value of the cookie called `name`, decoded, if the request carries it.
pub fn cookie(parts: &Parts, name: &str) -> Option<String> {
    let mut found = None;
    for header in parts.headers.get_all(COOKIE) {
        let Ok(header) = header.to_str() else {
            continue;
        };
        for pair in header.split(';') {
            let Some((key, value)) = pair.split_once('=') else {
                continue;
            };
            if key.trim() == name {
                let value = value.trim();
                // The last one wins, as in a map built from the header.
                found = Some(
                    percent_decode_str(value)
                        .decode_utf8()
                        .map_or_else(|_| value.to_owned(), |v| v.into_owned()),
                );
            }
        }
    }
    found
}
