//! The gate: a request is let through when its session cookie names a
//! session in a user file that hasn't lapsed. A handler asks for
//! [`SignedIn`] to be gated, and gets the user it is for, or for
//! [`SignedInBy`] to get the session's token too.

use axum::extract::FromRequestParts;
use axum::http::header::COOKIE;
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use percent_encoding::percent_decode_str;
use zayla_core::library::User;

use crate::AppState;

/// The cookie a browser holds a session in.
pub const SESSION_COOKIE: &str = "zayla_session";

/// The user a request is signed in as.
#[derive(Debug, Clone)]
pub struct SignedIn(pub User);

/// [`SignedIn`], for a handler that changes how the user signs in: with the
/// session's token, which the change is asked for by.
#[derive(Clone)]
pub struct SignedInBy {
    pub user: User,
    pub token: String,
}

/// The answer to a request carrying no valid session, wherever the gate is.
#[derive(Debug, Clone, Copy)]
pub struct Unauthorized;

impl IntoResponse for Unauthorized {
    fn into_response(self) -> Response {
        crate::error(StatusCode::UNAUTHORIZED, "unauthorized")
    }
}

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = Unauthorized;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Unauthorized> {
        signed_in(state, &parts.headers)
            .map(SignedIn)
            .ok_or(Unauthorized)
    }
}

impl FromRequestParts<AppState> for SignedInBy {
    type Rejection = Unauthorized;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Unauthorized> {
        let user = signed_in(state, &parts.headers).ok_or(Unauthorized)?;
        let token = cookie(&parts.headers, SESSION_COOKIE).ok_or(Unauthorized)?;
        Ok(SignedInBy { user, token })
    }
}

/// The user the request's session cookie signs in, if any. A lapsed session
/// is deleted on the way.
pub fn signed_in(state: &AppState, headers: &HeaderMap) -> Option<User> {
    let token = cookie(headers, SESSION_COOKIE)?;
    state.library().signed_in(&token, chrono::Utc::now())
}

/// The value of the cookie called `name`, decoded, if the request carries it.
pub fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut found = None;
    for header in headers.get_all(COOKIE) {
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

/// Whether the browser reached Zayla over HTTPS. Behind a TLS-terminating
/// proxy the request itself is plain HTTP, so the browser's `Origin` and the
/// proxy's `X-Forwarded-Proto` say what the browser saw. Not `ZAYLA_URL`: the
/// same Library may also be opened at a LAN address over plain HTTP, where a
/// Secure cookie would never come back.
fn came_over_https(headers: &HeaderMap) -> bool {
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if let Some(origin) = header("origin") {
        return origin.starts_with("https://");
    }
    if let Some(forwarded) = header("x-forwarded-proto") {
        return forwarded.split(',').next().map(str::trim) == Some("https");
    }
    false
}

/// A `Set-Cookie` value for the request with these `headers`: `value` under
/// `name` for `max_age` seconds (0, with no value, clears it).
pub fn set_cookie(headers: &HeaderMap, name: &str, value: &str, max_age: i64) -> String {
    let secure = if came_over_https(headers) {
        "; Secure"
    } else {
        ""
    };
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
}

/// The `Set-Cookie` value that holds a new session.
pub fn session_cookie(headers: &HeaderMap, token: &str) -> String {
    set_cookie(
        headers,
        SESSION_COOKIE,
        token,
        zayla_core::auth::SESSION_TTL.num_seconds(),
    )
}
