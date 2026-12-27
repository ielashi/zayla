//! `/api/auth`: who is signed in, passwords, passkeys and signing out.
//!
//! Nothing here takes a Connection's access token: every change asks for a
//! session. Adding or removing a passkey and changing the password also ask
//! for the current password, when there is one, since a session alone could be
//! a browser left signed in.
//!
//! Passkeys are bound to `ZAYLA_URL`, never to the request's own host or
//! scheme, which behind a reverse proxy are the local hop's. A ceremony's
//! state lives a few minutes in memory, named by a cookie; a restart in the
//! middle of one costs nothing but trying again.

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, State};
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
use zayla_core::auth::{CredentialError, random_token, token_hash};
use zayla_core::library::User;

use crate::AppState;
use crate::expiring::Expiring;
use crate::session::{
    SESSION_COOKIE, SignedIn, SignedInBy, Unauthorized, cookie, session_cookie, set_cookie,
    signed_in,
};
use crate::{error, json_body, not_found};

/// The cookie a passkey ceremony in flight is named by.
pub const CHALLENGE_COOKIE: &str = "zayla_challenge";

/// How long a passkey ceremony may take.
const CEREMONY_TTL: Duration = Duration::from_secs(5 * 60);

/// How many sign-ins may be in flight. Anyone can start one, so past this the
/// oldest gives way: a crowd can cut short a sign-in under way, but only while
/// it lasts.
const MAX_SIGN_INS: usize = 2000;

/// How many passkeys may be being added at once, across all users.
const MAX_REGISTRATIONS: usize = 100;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/auth/me", get(me))
        .route("/api/auth/register/options", post(register_options))
        .route("/api/auth/register/verify", post(register_verify))
        .route("/api/auth/login/options", post(login_options))
        .route("/api/auth/login/verify", post(login_verify))
        .route("/api/auth/password/login", post(password_login))
        .route("/api/auth/password", put(choose_password))
        .route("/api/auth/passkeys", get(list_passkeys))
        .route("/api/auth/passkeys/{id}/remove", post(remove_passkey))
        .route("/api/auth/logout", post(logout))
        .route("/api/auth/logout/others", post(logout_others))
}

/// The passkey ceremonies in flight, each by the id its cookie carries. Each
/// is used once, and only within [`CEREMONY_TTL`]. The two kinds are held
/// apart, so that sign-ins, which anyone can start, never push out a passkey
/// a signed-in user is adding.
pub struct Ceremonies {
    /// Each with the hash of the token of the session that began it.
    registrations: Mutex<Expiring<(String, Registration)>>,
    sign_ins: Mutex<Expiring<SignIn>>,
}

impl Default for Ceremonies {
    fn default() -> Self {
        Ceremonies {
            registrations: Mutex::new(Expiring::new(MAX_REGISTRATIONS, CEREMONY_TTL)),
            sign_ins: Mutex::new(Expiring::new(MAX_SIGN_INS, CEREMONY_TTL)),
        }
    }
}

fn lock<T>(ceremonies: &Mutex<Expiring<T>>) -> MutexGuard<'_, Expiring<T>> {
    ceremonies.lock().unwrap_or_else(|e| e.into_inner())
}

impl Ceremonies {
    /// Hold a passkey being added by `user_id` from the session of `token`,
    /// giving the id to carry in its cookie.
    fn hold_registration(&self, user_id: &str, token: &str, ceremony: Registration) -> String {
        let id = random_token(18);
        lock(&self.registrations).hold(id.clone(), user_id, (token_hash(token), ceremony));
        id
    }

    /// Hold a sign-in, giving the id to carry in its cookie.
    fn hold_sign_in(&self, ceremony: SignIn) -> String {
        let id = random_token(18);
        lock(&self.sign_ins).hold(id.clone(), "", ceremony);
        id
    }

    /// The passkey being added under `id`, if the session of `token` began it:
    /// that is the one the current password was given for.
    fn take_registration(&self, id: &str, token: &str) -> Option<Registration> {
        let (begun_by, ceremony) = lock(&self.registrations).take(id)?;
        (begun_by == token_hash(token)).then_some(ceremony)
    }

    /// Drop every passkey `user_id` is adding.
    fn drop_registrations(&self, user_id: &str) {
        lock(&self.registrations).drop_all_of(user_id);
    }

    fn take_sign_in(&self, id: &str) -> Option<SignIn> {
        lock(&self.sign_ins).take(id)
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

/// The answer to `user` signing in with the new session of `token`: who it
/// is, with the session cookie and any `more` cookies.
fn signed_in_as(headers: &HeaderMap, user: &User, token: &str, more: &[String]) -> Response {
    let mut cookies = vec![session_cookie(headers, token)];
    cookies.extend_from_slice(more);
    with_cookies(
        &cookies,
        json!({
            "authenticated": true,
            "user": { "id": user.id, "username": user.file.username },
        }),
    )
}

/// The answer to a change that wasn't made.
fn not_changed(why: CredentialError) -> Response {
    match why {
        CredentialError::SignedOut => Unauthorized.into_response(),
        CredentialError::NoSuchPasskey => not_found(),
        CredentialError::LastWayIn => error(StatusCode::CONFLICT, why.to_string()),
        CredentialError::Io(e) => internal(e),
    }
}

/// The answer to a change that ended all of `user_id`'s sessions but the new
/// one of the browser that asked, if it was made.
fn others_signed_out(
    state: &AppState,
    headers: &HeaderMap,
    user_id: &str,
    changed: Result<String, CredentialError>,
    value: Value,
) -> Response {
    match changed {
        Ok(token) => {
            state.ceremonies.drop_registrations(user_id);
            with_cookies(&[session_cookie(headers, &token)], value)
        }
        Err(why) => not_changed(why),
    }
}

/// Whether `current` is the password `held` was made from. Someone without a
/// password has none to give. Hashes, so it runs under the password limits.
fn is_current(current: Option<&str>, held: Option<&str>) -> bool {
    match (held, current) {
        (None, _) => true,
        (Some(hash), Some(current)) => password::verify(current, hash),
        (Some(_), None) => false,
    }
}

fn wrong_current() -> Response {
    error(StatusCode::FORBIDDEN, "the current password is wrong")
}

/// Refuse a request whose `body` doesn't give `user`'s current password, when
/// they have one.
async fn confirm(state: &AppState, user: &User, body: &Bytes) -> Result<(), Response> {
    let Some(held) = user.file.password_hash.clone() else {
        return Ok(());
    };
    let current = string_field(&json_body(body), "currentPassword");
    let checked = state
        .password_limits
        .run(move || is_current(current.as_deref(), Some(&held)));
    match checked.await {
        Ok(true) => Ok(()),
        Ok(false) => Err(wrong_current()),
        Err(not_done) => Err(not_done.into_response()),
    }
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

/// Begin adding a passkey to the signed-in user, given their current password.
/// Only the session it is begun from can finish it, so the password given here
/// stands for the whole ceremony.
async fn register_options(
    State(state): State<AppState>,
    headers: HeaderMap,
    SignedInBy { user, token }: SignedInBy,
    body: Bytes,
) -> Response {
    let Some(passkeys) = state.passkeys.clone() else {
        return no_passkeys();
    };
    if let Err(refused) = confirm(&state, &user, &body).await {
        return refused;
    }
    match passkeys.start_registration(&user) {
        Ok((options, ceremony)) => {
            let id = state
                .ceremonies
                .hold_registration(&user.id, &token, ceremony);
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
    SignedInBy { token, .. }: SignedInBy,
    body: Bytes,
) -> Response {
    let ceremony = cookie(&headers, CHALLENGE_COOKIE)
        .and_then(|id| state.ceremonies.take_registration(&id, &token));
    let Some(ceremony) = ceremony else {
        return challenge_expired();
    };
    let Some(passkeys) = state.passkeys.clone() else {
        return no_passkeys();
    };
    let answer: RegisterPublicKeyCredential = match serde_json::from_slice(&body) {
        Ok(answer) => answer,
        Err(e) => return error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let now = Utc::now();
    let passkey = match passkeys.finish_registration(&answer, &ceremony, now) {
        Ok(passkey) => passkey,
        Err(e) => return error(StatusCode::BAD_REQUEST, &e.0),
    };
    let count = match state.library().add_passkey(&token, passkey, now) {
        Ok(count) => count,
        Err(why) => return not_changed(why),
    };
    with_cookies(
        &[set_cookie(&headers, CHALLENGE_COOKIE, "", 0)],
        json!({ "passkeys": count }),
    )
}

/// The signed-in user's passkeys, as Settings shows them, and whether changing
/// them takes a password, which may have been set since the page was loaded.
/// No passkey has a name yet: nothing asks for one.
async fn list_passkeys(SignedIn(user): SignedIn) -> Json<Value> {
    let has_password = user.has_password();
    let passkeys: Vec<_> = user
        .file
        .passkeys
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": null,
                "createdAt": p.created_at,
                "lastUsedAt": p.last_used_at,
            })
        })
        .collect();
    Json(json!({ "passkeys": passkeys, "hasPassword": has_password }))
}

/// Remove one of the signed-in user's passkeys, given their current password,
/// and sign out their other browsers. A POST, as the password goes in its
/// body, which some proxies drop from a DELETE.
async fn remove_passkey(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    SignedInBy { user, token }: SignedInBy,
    body: Bytes,
) -> Response {
    if let Err(refused) = confirm(&state, &user, &body).await {
        return refused;
    }
    let removed =
        state
            .library()
            .remove_passkey(&token, &id, state.passkeys.as_deref(), Utc::now());
    others_signed_out(
        &state,
        &headers,
        &user.id,
        removed,
        json!({ "removed": true }),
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
            let id = state.ceremonies.hold_sign_in(ceremony);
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
    let ceremony =
        cookie(&headers, CHALLENGE_COOKIE).and_then(|id| state.ceremonies.take_sign_in(&id));
    let Some(ceremony) = ceremony else {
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
    let session = state
        .library()
        .sign_in_with_passkey(&passkey.id, counter, &passkeys, Utc::now());
    let token = match session {
        Ok(Some(token)) => token,
        Ok(None) => return error(StatusCode::BAD_REQUEST, "unknown credential"),
        Err(e) => return internal(e),
    };
    signed_in_as(
        &headers,
        &user,
        &token,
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
    let Some((id, hash)) = whose else {
        return wrong();
    };
    let mut library = state.library();
    let Some(user) = library.user(&id).cloned() else {
        return wrong();
    };
    match library.sign_in_with_password(&id, &hash, Utc::now()) {
        Ok(Some(token)) => signed_in_as(&headers, &user, &token, &[]),
        Ok(None) => wrong(),
        Err(e) => internal(e),
    }
}

/// Add a password, or replace the signed-in user's. Never required: a
/// passkey alone stays a way in. Either way their other browsers are signed
/// out, and this one gets a new session.
async fn choose_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    SignedInBy { user, token }: SignedInBy,
    body: Bytes,
) -> Response {
    let body = json_body(&body);
    let Some(next) = string_field(&body, "password").filter(|p| password::is_acceptable(p)) else {
        return error(StatusCode::BAD_REQUEST, PASSWORD_RULE);
    };
    let current = string_field(&body, "currentPassword");
    let held = user.file.password_hash.clone();
    let hashed = state.password_limits.run(move || {
        is_current(current.as_deref(), held.as_deref()).then(|| password::hash(&next))
    });
    let hash = match hashed.await {
        Ok(Some(hash)) => hash,
        Ok(None) => return wrong_current(),
        Err(not_done) => return not_done.into_response(),
    };
    let changed = state.library().change_password(&token, hash, Utc::now());
    others_signed_out(
        &state,
        &headers,
        &user.id,
        changed,
        json!({ "hasPassword": true }),
    )
}

/// Sign out the user's other browsers, leaving their password and passkeys.
async fn logout_others(
    State(state): State<AppState>,
    headers: HeaderMap,
    SignedInBy { user, token }: SignedInBy,
) -> Response {
    let ended = state.library().sign_out_others(&token, Utc::now());
    others_signed_out(
        &state,
        &headers,
        &user.id,
        ended,
        json!({ "authenticated": true }),
    )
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

#[cfg(test)]
mod tests {
    use tokio::time::advance;
    use zayla_core::auth::passkeys::Passkeys;
    use zayla_core::auth::zayla_url::ZaylaUrl;
    use zayla_core::files::user::UserFile;

    use super::*;

    fn passkeys() -> Passkeys {
        let url = ZaylaUrl::parse(Some("https://zayla.example.com"))
            .unwrap()
            .unwrap();
        Passkeys::new(&url, "Zayla").unwrap()
    }

    fn sign_in(passkeys: &Passkeys) -> SignIn {
        passkeys.start_sign_in().unwrap().1
    }

    fn registration(passkeys: &Passkeys) -> Registration {
        let user = User {
            id: "user".into(),
            file: UserFile {
                username: "owner".into(),
                ..UserFile::default()
            },
        };
        passkeys.start_registration(&user).unwrap().1
    }

    #[tokio::test(start_paused = true)]
    async fn a_crowd_of_sign_ins_pushes_out_the_oldest_and_never_a_registration() {
        let passkeys = passkeys();
        let ceremonies = Ceremonies::default();
        let adding = ceremonies.hold_registration("user", "token", registration(&passkeys));
        let oldest = ceremonies.hold_sign_in(sign_in(&passkeys));
        let next = ceremonies.hold_sign_in(sign_in(&passkeys));
        for _ in 0..1999 {
            ceremonies.hold_sign_in(sign_in(&passkeys));
        }

        assert!(ceremonies.take_sign_in(&oldest).is_none());
        assert!(ceremonies.take_sign_in(&next).is_some());
        assert!(ceremonies.take_registration(&adding, "token").is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn a_ceremony_is_taken_once_within_five_minutes() {
        let passkeys = passkeys();
        let ceremonies = Ceremonies::default();
        let in_time = ceremonies.hold_sign_in(sign_in(&passkeys));
        advance(Duration::from_secs(299)).await;
        assert!(ceremonies.take_sign_in(&in_time).is_some());
        assert!(ceremonies.take_sign_in(&in_time).is_none());

        let late = ceremonies.hold_registration("user", "token", registration(&passkeys));
        advance(Duration::from_secs(301)).await;
        assert!(ceremonies.take_registration(&late, "token").is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_a_users_registrations_leaves_everyone_elses() {
        let passkeys = passkeys();
        let ceremonies = Ceremonies::default();
        let dropped = ceremonies.hold_registration("user", "token", registration(&passkeys));
        let kept = ceremonies.hold_registration("another", "other", registration(&passkeys));

        ceremonies.drop_registrations("user");

        assert!(ceremonies.take_registration(&dropped, "token").is_none());
        assert!(ceremonies.take_registration(&kept, "other").is_some());
    }
}
