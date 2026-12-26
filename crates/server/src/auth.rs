//! `/api/auth`: who is signed in, passwords, passkeys and signing out.
//!
//! Passkeys are bound to `ZAYLA_URL`, never to the request's own host or
//! scheme, which behind a reverse proxy are the local hop's. A ceremony's
//! state lives a few minutes in memory, named by a cookie; a restart in the
//! middle of one costs nothing but trying again.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::header::SET_COOKIE;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post, put};
use chrono::Utc;
use serde_json::{Value, json};
use zayla_core::auth::passkeys::{
    PublicKeyCredential, RegisterPublicKeyCredential, Registration, SignIn,
};
use zayla_core::auth::password::{self, PASSWORD_RULE};
use zayla_core::auth::random_token;
use zayla_core::library::User;

use crate::AppState;
use crate::session::{
    SESSION_COOKIE, SignedIn, Unauthorized, cookie, session_cookie, set_cookie, signed_in,
};
use crate::{error, json_body};

/// The cookie a passkey ceremony in flight is named by.
pub const CHALLENGE_COOKIE: &str = "zayla_challenge";

/// How long a passkey ceremony may take.
const CEREMONY_TTL: Duration = Duration::from_secs(5 * 60);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/me", get(me))
        .route("/api/auth/register/options", post(register_options))
        .route("/api/auth/register/verify", post(register_verify))
        .route("/api/auth/login/options", post(login_options))
        .route("/api/auth/login/verify", post(login_verify))
        .route("/api/auth/password/login", post(password_login))
        .route("/api/auth/password", put(choose_password))
        .route("/api/auth/logout", post(logout))
}

/// A passkey ceremony in flight.
enum Ceremony {
    Registration(Registration),
    SignIn(SignIn),
}

/// The passkey ceremonies in flight, each by the id its cookie carries. Each
/// is used once, and only within [`CEREMONY_TTL`].
#[derive(Default)]
pub struct Ceremonies(Mutex<HashMap<String, (Instant, Ceremony)>>);

impl Ceremonies {
    /// Hold a ceremony, giving the id to carry in its cookie.
    fn hold(&self, ceremony: Ceremony) -> String {
        let id = random_token(18);
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        held.insert(id.clone(), (Instant::now(), ceremony));
        id
    }

    /// Take the ceremony with this id, if it is held and still fresh. Stale
    /// ones are swept on the way.
    fn take(&self, id: &str) -> Option<Ceremony> {
        let mut held = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let taken = held.remove(id);
        held.retain(|_, (at, _)| at.elapsed() < CEREMONY_TTL);
        taken
            .filter(|(at, _)| at.elapsed() < CEREMONY_TTL)
            .map(|(_, ceremony)| ceremony)
    }
}

/// The answer every passkey ceremony gives while `ZAYLA_URL` is unset.
fn no_passkeys() -> Response {
    error(
        StatusCode::CONFLICT,
        "passkeys need ZAYLA_URL, the address Zayla is opened at",
    )
}

fn challenge_expired() -> Response {
    error(StatusCode::BAD_REQUEST, "challenge expired")
}

/// `value` as JSON, with these `Set-Cookie` headers.
fn with_cookies(cookies: &[String], value: Value) -> Response {
    let mut response = Json(value).into_response();
    for c in cookies {
        if let Ok(header) = c.parse() {
            response.headers_mut().append(SET_COOKIE, header);
        }
    }
    response
}

pub(crate) fn internal(e: impl std::fmt::Display) -> Response {
    eprintln!("{e}");
    (StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error").into_response()
}

/// The ceremony a request's challenge cookie names, taken so it is used once.
fn take_ceremony(state: &AppState, headers: &HeaderMap) -> Option<Ceremony> {
    let id = cookie(headers, CHALLENGE_COOKIE)?;
    state.ceremonies.take(&id)
}

/// Sign `user` in: a new session, and who it is, with the session cookie and
/// any `more` cookies.
fn signed_in_as(state: &AppState, headers: &HeaderMap, user: &User, more: &[String]) -> Response {
    let token = match state.library().create_session(&user.id, Utc::now()) {
        Ok(token) => token,
        Err(e) => return internal(e),
    };
    let mut cookies = vec![session_cookie(headers, &token)];
    cookies.extend_from_slice(more);
    with_cookies(
        &cookies,
        json!({
            "authenticated": true,
            "user": { "id": user.id, "username": user.file.username },
        }),
    )
}

/// The session probe the frontend calls on load: who is signed in, and
/// whether the Library still needs Setup because nobody exists yet.
async fn me(State(state): State<AppState>, headers: HeaderMap) -> Json<Value> {
    let user = signed_in(&state, &headers);
    let needs_setup = !state.library().has_users();
    Json(json!({
        "authenticated": user.is_some(),
        "user": user.map(|u| json!({
            "id": u.id,
            "username": u.file.username,
            "displayName": u.file.display_name,
            "hasPassword": u.has_password(),
        })),
        "needsSetup": needs_setup,
        "passkeysOffered": state.passkeys.is_some(),
    }))
}

/// Begin adding a passkey to the signed-in user.
async fn register_options(
    State(state): State<AppState>,
    headers: HeaderMap,
    SignedIn(user): SignedIn,
) -> Response {
    let Some(passkeys) = state.passkeys.clone() else {
        return no_passkeys();
    };
    match passkeys.start_registration(&user) {
        Ok((options, ceremony)) => {
            let id = state.ceremonies.hold(Ceremony::Registration(ceremony));
            let cookie = set_cookie(
                &headers,
                CHALLENGE_COOKIE,
                &id,
                CEREMONY_TTL.as_secs().cast_signed(),
            );
            with_cookies(&[cookie], options)
        }
        Err(e) => internal(e.0),
    }
}

async fn register_verify(
    State(state): State<AppState>,
    headers: HeaderMap,
    signed: Result<SignedIn, Unauthorized>,
    body: Bytes,
) -> Response {
    let SignedIn(user) = match signed {
        Ok(signed) => signed,
        Err(refused) => return refused.into_response(),
    };
    let Some(Ceremony::Registration(ceremony)) = take_ceremony(&state, &headers) else {
        return challenge_expired();
    };
    let Some(passkeys) = state.passkeys.clone() else {
        return no_passkeys();
    };
    let answer: RegisterPublicKeyCredential = match serde_json::from_slice(&body) {
        Ok(answer) => answer,
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let passkey = match passkeys.finish_registration(&answer, &ceremony, Utc::now()) {
        Ok(passkey) => passkey,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.0),
    };
    let count = match state.library().add_passkey(&user.id, passkey) {
        Ok(count) => count,
        Err(e) => return internal(e),
    };
    with_cookies(
        &[set_cookie(&headers, CHALLENGE_COOKIE, "", 0)],
        json!({ "passkeys": count }),
    )
}

/// Begin a sign-in. Any passkey Zayla knows may answer, so no username is
/// asked, and the passkey must verify its user.
async fn login_options(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let Some(passkeys) = state.passkeys.clone() else {
        return no_passkeys();
    };
    match passkeys.start_sign_in() {
        Ok((options, ceremony)) => {
            let id = state.ceremonies.hold(Ceremony::SignIn(ceremony));
            let cookie = set_cookie(
                &headers,
                CHALLENGE_COOKIE,
                &id,
                CEREMONY_TTL.as_secs().cast_signed(),
            );
            with_cookies(&[cookie], options)
        }
        Err(e) => internal(e.0),
    }
}

async fn login_verify(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(Ceremony::SignIn(ceremony)) = take_ceremony(&state, &headers) else {
        return challenge_expired();
    };
    let answer: PublicKeyCredential = match serde_json::from_slice(&body) {
        Ok(answer) => answer,
        Err(_) => return error(StatusCode::BAD_REQUEST, "unknown credential"),
    };
    let found = state
        .library()
        .passkey(&answer.id)
        .map(|(user, passkey)| (user.clone(), passkey.clone()));
    let Some((user, passkey)) = found else {
        return error(StatusCode::BAD_REQUEST, "unknown credential");
    };
    let Some(passkeys) = state.passkeys.clone() else {
        return no_passkeys();
    };
    let counter = match passkeys.finish_sign_in(&answer, ceremony, &passkey) {
        Ok(counter) => counter,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.0),
    };
    if let Err(e) = state
        .library()
        .record_passkey_use(&passkey.id, counter, Utc::now())
    {
        return internal(e);
    }
    signed_in_as(
        &state,
        &headers,
        &user,
        &[set_cookie(&headers, CHALLENGE_COOKIE, "", 0)],
    )
}

/// The string field `name` of a JSON body, if it is one.
fn string_field(body: &Value, name: &str) -> Option<String> {
    body.get(name).and_then(Value::as_str).map(str::to_owned)
}

/// Sign in with a password alone: no username while the Library has one
/// user. A wrong one is refused the same way whether or not anyone has a
/// password, so the answer says nothing about the account. Too many at once,
/// or in a row, are held back by [`crate::password_limits`].
async fn password_login(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let wrong = || error(StatusCode::UNAUTHORIZED, "Wrong password");
    let Some(typed) = string_field(&body, "password") else {
        return wrong();
    };
    let hashes = password::hashes(&state.library());
    let checked = state
        .password_limits
        .sign_in(move || password::whose(&typed, &hashes));
    let whose = match checked.await {
        Ok(whose) => whose,
        Err(not_done) => return not_done.into_response(),
    };
    let user = whose.and_then(|id| state.library().user(&id).cloned());
    match user {
        Some(user) => signed_in_as(&state, &headers, &user, &[]),
        None => wrong(),
    }
}

/// Add a password, or replace the signed-in user's. Never required: a
/// passkey alone stays a way in. A session alone doesn't change a password
/// someone already has, since it could be a browser left signed in.
async fn choose_password(
    State(state): State<AppState>,
    signed: Result<SignedIn, Unauthorized>,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let SignedIn(user) = match signed {
        Ok(signed) => signed,
        Err(refused) => return refused.into_response(),
    };
    let Some(next) = string_field(&body, "password").filter(|p| password::is_acceptable(p)) else {
        return error(StatusCode::BAD_REQUEST, PASSWORD_RULE);
    };
    let current = string_field(&body, "currentPassword");
    let held = user.file.password_hash.clone();
    let hashed = state.password_limits.run(move || {
        let allowed = match (held, current) {
            (None, _) => true,
            (Some(hash), Some(current)) => password::verify(&current, &hash),
            (Some(_), None) => false,
        };
        allowed.then(|| password::hash(&next))
    });
    let hash = match hashed.await {
        Ok(Some(hash)) => hash,
        Ok(None) => return error(StatusCode::FORBIDDEN, "the current password is wrong"),
        Err(not_done) => return not_done.into_response(),
    };
    if let Err(e) = state.library().store_password_hash(&user.id, hash) {
        return internal(e);
    }
    Json(json!({ "hasPassword": true })).into_response()
}

async fn logout(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(token) = cookie(&headers, SESSION_COOKIE)
        && let Err(e) = state.library().end_session(&token)
    {
        return internal(e);
    }
    with_cookies(
        &[set_cookie(&headers, SESSION_COOKIE, "", 0)],
        json!({ "authenticated": false }),
    )
}
