//! Zayla as its own OAuth 2.1 authorization server, for agents that connect
//! over MCP (ADR 0004): the metadata that says where everything is (RFC 8414,
//! RFC 9728), dynamic client registration (RFC 7591), the authorize step that
//! ends in a Connection, and the token endpoint for the authorization-code
//! grant with PKCE (S256) and the refresh-token grant, which keeps a
//! Connection going past its access tokens and past a restart. `/mcp` itself
//! is in [`crate::mcp`].
//!
//! Everything is named from `ZAYLA_URL`, never from the request's Host
//! header: behind a reverse proxy that is the local hop, and an issuer a
//! request can choose is one an attacker can choose. Without `ZAYLA_URL`
//! there is no issuer, and every endpoint here says connected apps are
//! unavailable.

use std::collections::HashSet;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{get, post};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use url::Url;
use url::form_urlencoded;
use zayla_core::auth::random_token;
use zayla_core::connections::{Agent, ConnectionRef};

use crate::AppState;
use crate::expiring::Expiring;
use crate::session;
use crate::{error, json_body};

mod pages;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_server),
        )
        // A client that knows only `/mcp` finds the issuer here. Served at the
        // resource's own well-known address and at the bare one, which
        // clients written before RFC 9728's path form still ask for.
        .route(PROTECTED_RESOURCE_PATH, get(protected_resource))
        .route(
            "/.well-known/oauth-protected-resource",
            get(protected_resource),
        )
        .route(
            "/oauth/register",
            post(register).layer(DefaultBodyLimit::max(MAX_REGISTRATION_BYTES)),
        )
        .route("/oauth/authorize", get(authorize).post(answer_approval))
        .route("/oauth/token", post(token))
}

/// The protected-resource metadata for `/mcp`, at the address RFC 9728 gives it.
pub const PROTECTED_RESOURCE_PATH: &str = "/.well-known/oauth-protected-resource/mcp";

/// How long an access token lasts.
const ACCESS_TOKEN_TTL: Duration = Duration::from_secs(60 * 60);

/// How long an approval page, once shown, can still be answered.
const APPROVAL_TTL: Duration = Duration::from_secs(10 * 60);

/// How long a code can be exchanged for: only as long as the agent takes to do it.
const CODE_TTL: Duration = Duration::from_secs(60);

/// The longest name a client is shown under, in UTF-16 code units as
/// JavaScript counts them; past it, the name is cut.
const MAX_CLIENT_NAME: usize = 100;

/// How large a registration may be. Clients send well under a kilobyte; the
/// rest is room for metadata that isn't used here, such as a signed statement.
const MAX_REGISTRATION_BYTES: usize = 16 * 1024;

/// How many addresses a client may have, and how long each may be, in bytes.
/// With [`MAX_CLIENTS`], this keeps all of them under 3 MB.
const MAX_REDIRECT_URIS: usize = 10;
const MAX_REDIRECT_URI_BYTES: usize = 512;

/// How many clients are held. Anyone can register one, so past this the least
/// recently used gives way rather than the new one being refused: a crowd can
/// make an app that hasn't reached its approval page start over, but only
/// while it lasts, where refusing would keep new ones out until the crowd's
/// had expired.
const MAX_CLIENTS: usize = 500;

/// How long a client is held after it was last used.
const CLIENT_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How many approval pages may be open at once, across all users.
const MAX_APPROVALS: usize = 100;

// The clients with an approval page open are spared, so there must always be
// others to let go of.
const _: () = assert!(MAX_APPROVALS < MAX_CLIENTS);

/// How many codes may be waiting to be exchanged.
const MAX_CODES: usize = 100;

/// How many access tokens are held. An agent whose token was let go of is told
/// to refresh, as it is when one lapses.
const MAX_ACCESS_TOKENS: usize = 1000;

/// The longest `state` an agent may have carried through an approval, in bytes.
const MAX_STATE_BYTES: usize = 4096;

/// How long an S256 challenge is: a SHA-256 in base64url.
const CHALLENGE_LENGTH: usize = 43;

/// A client as it registered itself: what it calls itself, and where it may
/// be sent back to.
#[derive(Debug, Clone)]
struct Client {
    id: String,
    name: String,
    redirect_uris: Vec<String>,
}

/// What an agent asked for, held while its user decides.
#[derive(Debug)]
struct PendingApproval {
    user_id: String,
    agent: Agent,
    redirect_uri: String,
    /// Whether the agent named `redirect_uri`, so must name it again for its token.
    named_redirect: bool,
    code_challenge: String,
    state: Option<String>,
}

/// A code the agent was sent back with, which it exchanges once for tokens.
#[derive(Debug)]
struct IssuedCode {
    connection: ConnectionRef,
    client_id: String,
    redirect_uri: String,
    named_redirect: bool,
    code_challenge: String,
}

/// What the authorization server holds between requests, in memory only. A
/// restart forgets it: a client registers again, and an agent part way
/// through connecting starts over. Nothing here is a Connection, which is in
/// its user's file, and outlasts its client here.
#[derive(Debug)]
pub struct Grants(Mutex<Held>);

#[derive(Debug)]
struct Held {
    clients: Expiring<Client>,
    /// Approval pages shown and not yet answered, by the id their form carries.
    approvals: Expiring<PendingApproval>,
    /// Authorization codes not yet exchanged, by code.
    codes: Expiring<IssuedCode>,
    /// The Connection each access token reads through, by token.
    tokens: Expiring<ConnectionRef>,
}

impl Default for Grants {
    fn default() -> Self {
        Grants(Mutex::new(Held {
            clients: Expiring::new(MAX_CLIENTS, CLIENT_TTL),
            approvals: Expiring::new(MAX_APPROVALS, APPROVAL_TTL),
            codes: Expiring::new(MAX_CODES, CODE_TTL),
            tokens: Expiring::new(MAX_ACCESS_TOKENS, ACCESS_TOKEN_TTL),
        }))
    }
}

impl Held {
    /// Hold a client that registered, sparing those with an approval page open.
    fn add_client(&mut self, client: Client) {
        let asking: HashSet<&str> = self
            .approvals
            .values()
            .map(|pending| pending.agent.client_id.as_str())
            .collect();
        self.clients
            .hold_sparing(client.id.clone(), "", client, |id| asking.contains(id));
    }
}

impl Grants {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The issuer: the origin of `ZAYLA_URL`, when it is set.
pub(crate) fn issuer(state: &AppState) -> Option<&str> {
    state.zayla_url.as_ref().map(|url| url.origin.as_str())
}

/// The address of the MCP endpoint an issuer serves: the resource tokens are for.
pub(crate) fn mcp_resource(issuer: &str) -> String {
    format!("{issuer}/mcp")
}

/// The answer every endpoint for agents gives while `ZAYLA_URL` is unset.
pub(crate) fn no_connected_apps() -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "connected apps need ZAYLA_URL, the address Zayla is opened at",
    )
}

/// The connection an access token reads through, or None for a token that
/// is unknown, lapsed, or whose Connection is gone.
pub(crate) fn token_connection(state: &AppState, token: &str) -> Option<ConnectionRef> {
    let connection = state.grants.held().tokens.get(token)?.clone();
    state
        .library()
        .connection_stands(&connection)
        .then_some(connection)
}

/// JSON answered with `Cache-Control: no-store`, as every token-bearing or
/// OAuth error answer is.
fn uncached(status: StatusCode, body: Value) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(body),
    )
        .into_response()
}

/// An OAuth error, as RFC 6749 shapes one.
fn oauth_error(error: &str, description: &str) -> Response {
    uncached(
        StatusCode::BAD_REQUEST,
        json!({ "error": error, "error_description": description }),
    )
}

async fn authorization_server(State(state): State<AppState>) -> Response {
    let Some(issuer) = issuer(&state) else {
        return no_connected_apps();
    };
    Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/oauth/authorize"),
        "token_endpoint": format!("{issuer}/oauth/token"),
        "registration_endpoint": format!("{issuer}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": ["none"],
        "authorization_response_iss_parameter_supported": true,
    }))
    .into_response()
}

async fn protected_resource(State(state): State<AppState>) -> Response {
    let Some(issuer) = issuer(&state) else {
        return no_connected_apps();
    };
    Json(json!({
        "resource": mcp_resource(issuer),
        "authorization_servers": [issuer],
        "bearer_methods_supported": ["header"],
    }))
    .into_response()
}

/// Whether a client may be sent back to `uri`. HTTPS anywhere, plain HTTP
/// only on this machine (an agent like Claude Code listening on a local
/// port), and an app's own scheme (RFC 8252), but never one that would run
/// or read something here instead.
fn is_redirect_uri(uri: &str) -> bool {
    let Ok(url) = Url::parse(uri) else {
        return false;
    };
    if url.fragment().is_some_and(|f| !f.is_empty()) {
        return false;
    }
    match url.scheme() {
        "javascript" | "data" | "vbscript" | "file" | "blob" | "about" => false,
        "http" => matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        "https" => url.host_str().is_some_and(|h| !h.is_empty()),
        _ => true,
    }
}

/// `text` cut to at most `max` UTF-16 code units, as JavaScript's `slice` cuts.
fn cut(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (at, c) in text.char_indices() {
        units += c.len_utf16();
        if units > max {
            return &text[..at];
        }
    }
    text
}

/// Register a client (RFC 7591). Anyone may: a client is only a name and the
/// addresses it may be sent back to, and nothing comes of it until a user
/// approves it. Every client is public, proving itself with PKCE alone.
/// It is held only within limits, since nothing else stands in the way of it.
async fn register(State(state): State<AppState>, body: Result<Bytes, BytesRejection>) -> Response {
    if issuer(&state).is_none() {
        return no_connected_apps();
    }
    let body = match body {
        Ok(body) => json_body(&body),
        Err(refused) if refused.status() == StatusCode::PAYLOAD_TOO_LARGE => {
            return oauth_error(
                "invalid_client_metadata",
                &format!("a registration can be at most {MAX_REGISTRATION_BYTES} bytes"),
            );
        }
        Err(refused) => return refused.into_response(),
    };
    let too_long = |uri: &Value| {
        uri.as_str()
            .is_some_and(|uri| uri.len() > MAX_REDIRECT_URI_BYTES)
    };
    if let Some(uris) = body.get("redirect_uris").and_then(Value::as_array)
        && (uris.len() > MAX_REDIRECT_URIS || uris.iter().any(too_long))
    {
        return oauth_error(
            "invalid_redirect_uri",
            &format!(
                "a client can have at most {MAX_REDIRECT_URIS} redirect_uris, each at most {MAX_REDIRECT_URI_BYTES} bytes"
            ),
        );
    }
    let uris: Option<Vec<String>> = body
        .get("redirect_uris")
        .and_then(Value::as_array)
        .filter(|uris| !uris.is_empty())
        .and_then(|uris| {
            uris.iter()
                .map(|u| u.as_str().filter(|u| is_redirect_uri(u)).map(str::to_owned))
                .collect()
        });
    let Some(redirect_uris) = uris else {
        return oauth_error(
            "invalid_redirect_uri",
            "redirect_uris must be HTTPS addresses, HTTP ones on this machine, or an app's own scheme",
        );
    };
    let name = match body
        .get("client_name")
        .and_then(Value::as_str)
        .map(str::trim)
    {
        Some(name) if !name.is_empty() => cut(name, MAX_CLIENT_NAME).to_owned(),
        _ => "An unnamed app".to_owned(),
    };
    let client = Client {
        id: random_token(16),
        name,
        redirect_uris,
    };
    let answer = json!({
        "client_id": client.id,
        "client_id_issued_at": chrono::Utc::now().timestamp(),
        "client_name": client.name,
        "redirect_uris": client.redirect_uris,
        "token_endpoint_auth_method": "none",
        "grant_types": ["authorization_code", "refresh_token"],
        "response_types": ["code"],
    });
    state.grants.held().add_client(client);
    uncached(StatusCode::CREATED, answer)
}

/// Where a client is shown as being sent back to: the host and any port of a
/// web address, or the scheme and host of an app's own.
fn redirect_domain(uri: &str) -> String {
    let Ok(url) = Url::parse(uri) else {
        return String::new();
    };
    let host = match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_owned(),
        (None, _) => String::new(),
    };
    match url.scheme() {
        "http" | "https" => host,
        scheme => format!("{scheme}://{host}"),
    }
}

/// The value of the first field called `name` in a form or query string.
fn field(pairs: &[(String, String)], name: &str) -> Option<String> {
    pairs
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.clone())
}

fn form(bytes: &[u8]) -> Vec<(String, String)> {
    form_urlencoded::parse(bytes).into_owned().collect()
}

/// Send the agent back to `redirect_uri` with `params`, and the issuer, so a
/// client talking to several servers knows which one answered (RFC 9207).
/// Each parameter replaces any of its name the address already carries.
fn send_back(
    redirect_uri: &str,
    issuer: &str,
    params: &[(&str, Option<&str>)],
    status: StatusCode,
) -> Response {
    let Ok(mut back) = Url::parse(redirect_uri) else {
        return pages::cannot_connect(
            "The address it asked to be sent back to isn't one it registered.",
        );
    };
    let mut query: Vec<(String, String)> = back.query_pairs().into_owned().collect();
    let set = |query: &mut Vec<(String, String)>, key: &str, value: &str| match query
        .iter()
        .position(|(k, _)| k == key)
    {
        Some(at) => {
            query[at].1 = value.to_owned();
            let mut seen = 0;
            query.retain(|(k, _)| {
                if k != key {
                    return true;
                }
                seen += 1;
                seen == 1
            });
        }
        None => query.push((key.to_owned(), value.to_owned())),
    };
    for (key, value) in params {
        if let Some(value) = value {
            set(&mut query, key, value);
        }
    }
    set(&mut query, "iss", issuer);
    back.query_pairs_mut().clear().extend_pairs(query);
    let location = HeaderValue::from_str(back.as_str()).unwrap_or(HeaderValue::from_static("/"));
    (
        status,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response()
}

/// The authorize step. A request that names no client this server knows, or
/// an address that client didn't register, is answered here and never sent
/// on: sending it anywhere would make this server a way to bounce people to
/// any address. Anything else wrong with it goes back to the agent. A user
/// who isn't signed in signs in first and comes back; one who is is asked.
async fn authorize(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let Some(issuer) = issuer(&state) else {
        return no_connected_apps();
    };
    let raw_query = uri.query().unwrap_or("");
    let params = form(raw_query.as_bytes());
    let client_id = field(&params, "client_id").unwrap_or_default();
    let Some(client) = state.grants.held().clients.renew(&client_id).cloned() else {
        return pages::cannot_connect(
            "It isn't registered with Zayla. Try connecting from the app again.",
        );
    };
    let asked = field(&params, "redirect_uri");
    let redirect_uri = asked
        .clone()
        .or_else(|| match client.redirect_uris.as_slice() {
            [only] => Some(only.clone()),
            _ => None,
        });
    let Some(redirect_uri) = redirect_uri.filter(|uri| client.redirect_uris.contains(uri)) else {
        return pages::cannot_connect(
            "The address it asked to be sent back to isn't one it registered.",
        );
    };
    let state_param = field(&params, "state");
    let refuse = |error: &str, description: &str| {
        send_back(
            &redirect_uri,
            issuer,
            &[
                ("error", Some(error)),
                ("error_description", Some(description)),
                ("state", state_param.as_deref()),
            ],
            StatusCode::FOUND,
        )
    };
    if field(&params, "response_type").as_deref() != Some("code") {
        return refuse("unsupported_response_type", "only code is supported");
    }
    if state_param
        .as_ref()
        .is_some_and(|state| state.len() > MAX_STATE_BYTES)
    {
        return refuse(
            "invalid_request",
            &format!("state can be at most {MAX_STATE_BYTES} bytes"),
        );
    }
    let challenge = field(&params, "code_challenge").filter(|c| c.len() == CHALLENGE_LENGTH);
    let Some(code_challenge) =
        challenge.filter(|_| field(&params, "code_challenge_method").as_deref() == Some("S256"))
    else {
        return refuse("invalid_request", "PKCE with S256 is required");
    };
    let resource = mcp_resource(issuer);
    if field(&params, "resource").is_some_and(|r| r != resource) {
        return refuse(
            "invalid_target",
            &format!("the only resource is {resource}"),
        );
    }

    let Some(user) = session::signed_in(&state, &headers) else {
        let back_here = if raw_query.is_empty() {
            uri.path().to_owned()
        } else {
            format!("{}?{raw_query}", uri.path())
        };
        let next: String = form_urlencoded::Serializer::new(String::new())
            .append_pair("next", &back_here)
            .finish();
        return (
            StatusCode::FOUND,
            [(
                header::LOCATION,
                HeaderValue::from_str(&format!("/?{next}"))
                    .unwrap_or(HeaderValue::from_static("/")),
            )],
        )
            .into_response();
    };

    let id = random_token(32);
    let agent = Agent {
        name: client.name,
        redirect_domain: redirect_domain(&redirect_uri),
        client_id: client.id,
    };
    let page = pages::approval(&agent.name, &agent.redirect_domain, &id);
    let pending = PendingApproval {
        user_id: user.id.clone(),
        agent,
        redirect_uri,
        named_redirect: asked.is_some(),
        code_challenge,
        state: state_param,
    };
    state.grants.held().approvals.hold(id, &user.id, pending);
    page
}

/// The user's answer on the approval page. The request it answers is good
/// for this one answer, by the user it was shown to, so a form posted from
/// anywhere else, or twice, grants nothing. Allowing makes the Connection,
/// then sends the agent back with a code for it; cancelling sends it back
/// with nothing.
async fn answer_approval(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(issuer) = issuer(&state) else {
        return no_connected_apps();
    };
    let answer = form(&body);
    let pending = field(&answer, "request").and_then(|id| state.grants.held().approvals.take(&id));
    let user = session::signed_in(&state, &headers);
    let (Some(pending), Some(user)) = (pending, user) else {
        return expired();
    };
    if pending.user_id != user.id {
        return expired();
    }
    if field(&answer, "decision").as_deref() != Some("allow") {
        return send_back(
            &pending.redirect_uri,
            issuer,
            &[
                ("error", Some("access_denied")),
                ("error_description", Some("the user cancelled")),
                ("state", pending.state.as_deref()),
            ],
            StatusCode::SEE_OTHER,
        );
    }

    let client_id = pending.agent.client_id.clone();
    let made = state
        .library()
        .create_connection(&user.id, pending.agent, chrono::Utc::now());
    let connection = match made {
        Ok(connection) => connection,
        Err(e) => return internal_error(&e),
    };
    let code = random_token(32);
    let issued = IssuedCode {
        connection: ConnectionRef {
            user_id: user.id.clone(),
            connection_id: connection.id,
        },
        client_id,
        redirect_uri: pending.redirect_uri.clone(),
        named_redirect: pending.named_redirect,
        code_challenge: pending.code_challenge,
    };
    let mut held = state.grants.held();
    held.codes.hold(code.clone(), &user.id, issued);
    drop(held);
    send_back(
        &pending.redirect_uri,
        issuer,
        &[("code", Some(&code)), ("state", pending.state.as_deref())],
        StatusCode::SEE_OTHER,
    )
}

fn expired() -> Response {
    pages::cannot_connect("This approval has expired. Try connecting from the app again.")
}

fn internal_error(e: &std::io::Error) -> Response {
    error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
}

/// A PKCE verifier as RFC 7636 allows one: 43 to 128 unreserved characters.
fn is_verifier(verifier: &str) -> bool {
    (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
}

/// The S256 challenge of a PKCE verifier.
fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The token endpoint. For the authorization-code grant, a code is taken the
/// moment it is presented, so it buys at most one token whatever else is
/// wrong with the request; it buys one only from the client it was issued
/// to, for the address it was sent back to, with the verifier of its
/// challenge, while its Connection still stands.
async fn token(State(state): State<AppState>, body: Bytes) -> Response {
    if issuer(&state).is_none() {
        return no_connected_apps();
    }
    let fields = form(&body);
    let field = |name: &str| field(&fields, name);
    match field("grant_type").as_deref() {
        Some("refresh_token") => {
            let client_id = field("client_id").unwrap_or_default();
            let held = state
                .library()
                .refresh_token_connection(&field("refresh_token").unwrap_or_default(), &client_id);
            match held {
                Some(connection) => {
                    // An app in use can be connected again without registering
                    // again, but its Connection doesn't need the client.
                    state.grants.held().clients.renew(&client_id);
                    tokens_for(&state, &connection)
                }
                None => oauth_error(
                    "invalid_grant",
                    "the refresh token is unknown, used, not this client's, or its Connection removed",
                ),
            }
        }
        Some("authorization_code") => {
            let code = field("code").unwrap_or_default();
            let issued = state.grants.held().codes.take(&code);
            let verifier = field("code_verifier").unwrap_or_default();
            let redirect = field("redirect_uri");
            let honoured = issued.filter(|issued| {
                field("client_id").as_deref() == Some(issued.client_id.as_str())
                    // An address named to authorize is named again here (RFC 6749 §4.1.3).
                    && if issued.named_redirect {
                        redirect.as_deref() == Some(issued.redirect_uri.as_str())
                    } else {
                        redirect.as_deref().is_none_or(|r| r == issued.redirect_uri)
                    }
                    && is_verifier(&verifier)
                    && challenge_of(&verifier) == issued.code_challenge
                    && state.library().connection_stands(&issued.connection)
            });
            match honoured {
                Some(issued) => tokens_for(&state, &issued.connection),
                None => oauth_error(
                    "invalid_grant",
                    "the code is unknown, used, expired, or not this client's",
                ),
            }
        }
        _ => oauth_error(
            "unsupported_grant_type",
            "only authorization_code and refresh_token are supported",
        ),
    }
}

/// Answer the token endpoint with a new access token for a Connection, held
/// in memory, and a new refresh token for it, which replaces any it had.
fn tokens_for(state: &AppState, connection: &ConnectionRef) -> Response {
    let issued = state
        .library()
        .issue_refresh_token(connection, chrono::Utc::now());
    let refresh_token = match issued {
        Ok(Some(token)) => token,
        Ok(None) => return oauth_error("invalid_grant", "the Connection has been removed"),
        Err(e) => return internal_error(&e),
    };
    let access_token = random_token(32);
    state.grants.held().tokens.hold(
        access_token.clone(),
        &connection.connection_id,
        connection.clone(),
    );
    uncached(
        StatusCode::OK,
        json!({
            "access_token": access_token,
            "token_type": "Bearer",
            "expires_in": ACCESS_TOKEN_TTL.as_secs(),
            "refresh_token": refresh_token,
        }),
    )
}

#[cfg(test)]
mod tests {
    use tokio::time::advance;

    use super::*;

    #[test]
    fn an_apps_own_scheme_is_shown_with_its_host_and_a_web_address_by_its_host() {
        assert_eq!(redirect_domain("myapp://callback/done"), "myapp://callback");
        assert_eq!(
            redirect_domain("https://agent.example.org/cb"),
            "agent.example.org"
        );
        assert_eq!(
            redirect_domain("http://127.0.0.1:8080/cb"),
            "127.0.0.1:8080"
        );
    }

    #[test]
    fn a_verifiers_challenge_is_its_sha256_in_base64url() {
        // RFC 7636, appendix B.
        assert_eq!(
            challenge_of("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn a_name_is_cut_as_javascript_counts_it() {
        assert_eq!(cut("abc", 2), "ab");
        assert_eq!(cut("a😀b", 2), "a");
        assert_eq!(cut("a😀b", 3), "a😀");
    }

    fn client(id: &str) -> Client {
        Client {
            id: id.into(),
            name: "Example Agent".into(),
            redirect_uris: vec!["https://agent.example.org/cb".into()],
        }
    }

    /// Register as many clients as are held, giving no thought to any other.
    fn register_crowd(held: &mut Held) {
        for _ in 0..500 {
            held.add_client(client(&random_token(16)));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_with_an_approval_page_open_is_kept_until_the_approval_lapses() {
        let mut held = Grants::default().0.into_inner().unwrap();
        held.add_client(client("asking"));
        held.approvals.hold(
            "request".into(),
            "user",
            PendingApproval {
                user_id: "user".into(),
                agent: Agent {
                    name: "Example Agent".into(),
                    redirect_domain: "agent.example.org".into(),
                    client_id: "asking".into(),
                },
                redirect_uri: "https://agent.example.org/cb".into(),
                named_redirect: true,
                code_challenge: String::new(),
                state: None,
            },
        );

        advance(Duration::from_secs(10 * 60)).await;
        register_crowd(&mut held);
        assert!(held.clients.get("asking").is_some());
        assert_eq!(held.clients.values().count(), 500);

        advance(Duration::from_secs(1)).await;
        register_crowd(&mut held);
        assert!(held.clients.get("asking").is_none());
    }

    #[test]
    fn approvals_codes_and_access_tokens_are_each_held_only_up_to_a_number() {
        let mut held = Grants::default().0.into_inner().unwrap();
        let connection = ConnectionRef {
            user_id: "user".into(),
            connection_id: "connection".into(),
        };
        for n in 0..1001 {
            let key = n.to_string();
            let pending = PendingApproval {
                user_id: "user".into(),
                agent: Agent {
                    name: "Example Agent".into(),
                    redirect_domain: "agent.example.org".into(),
                    client_id: "client".into(),
                },
                redirect_uri: "https://agent.example.org/cb".into(),
                named_redirect: true,
                code_challenge: String::new(),
                state: None,
            };
            let issued = IssuedCode {
                connection: connection.clone(),
                client_id: "client".into(),
                redirect_uri: "https://agent.example.org/cb".into(),
                named_redirect: true,
                code_challenge: String::new(),
            };
            held.approvals.hold(key.clone(), "user", pending);
            held.codes.hold(key.clone(), "user", issued);
            held.tokens.hold(key, "connection", connection.clone());
        }
        assert_eq!(held.approvals.values().count(), 100);
        assert_eq!(held.codes.values().count(), 100);
        assert_eq!(held.tokens.values().count(), 1000);
    }

    #[tokio::test(start_paused = true)]
    async fn a_client_lasts_a_week_past_its_last_use() {
        const WEEK: Duration = Duration::from_secs(7 * 24 * 60 * 60);
        let mut held = Grants::default().0.into_inner().unwrap();
        held.add_client(client("used"));
        held.add_client(client("unused"));
        advance(WEEK).await;
        assert!(held.clients.renew("used").is_some());
        advance(Duration::from_secs(1)).await;
        assert!(held.clients.get("used").is_some());
        assert!(held.clients.get("unused").is_none());
    }
}
