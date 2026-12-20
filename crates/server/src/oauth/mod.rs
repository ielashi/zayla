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

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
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
use crate::session;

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
        .route("/oauth/register", post(register))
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
    client: Client,
    redirect_uri: String,
    /// Whether the agent named `redirect_uri`, so must name it again for its token.
    named_redirect: bool,
    code_challenge: String,
    state: Option<String>,
    created_at: Instant,
}

/// A code the agent was sent back with, which it exchanges once for tokens.
#[derive(Debug)]
struct IssuedCode {
    connection: ConnectionRef,
    client_id: String,
    redirect_uri: String,
    named_redirect: bool,
    code_challenge: String,
    created_at: Instant,
}

/// What an access token lets its bearer do: read as one user, through one Connection.
#[derive(Debug)]
struct AccessToken {
    connection: ConnectionRef,
    created_at: Instant,
}

/// What the authorization server holds between requests, in memory only. A
/// restart forgets it: a client registers again, and an agent part way
/// through connecting starts over. Nothing here is a Connection, which is in
/// its user's file.
#[derive(Debug, Default)]
pub struct Grants(Mutex<Held>);

#[derive(Debug, Default)]
struct Held {
    clients: HashMap<String, Client>,
    /// Approval pages shown and not yet answered, by the id their form carries.
    approvals: HashMap<String, PendingApproval>,
    /// Authorization codes not yet exchanged, by code.
    codes: HashMap<String, IssuedCode>,
    /// Access tokens, by token.
    tokens: HashMap<String, AccessToken>,
}

impl Grants {
    fn held(&self) -> MutexGuard<'_, Held> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// Whether something made at `created_at` is older than `ttl`.
fn lapsed(created_at: Instant, ttl: Duration) -> bool {
    created_at.elapsed() > ttl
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
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({
            "error": "connected apps need ZAYLA_URL, the address Zayla is opened at"
        })),
    )
        .into_response()
}

/// The connection an access token reads through, or None for a token that
/// is unknown, lapsed, or whose Connection is gone.
pub(crate) fn token_connection(state: &AppState, token: &str) -> Option<ConnectionRef> {
    let connection = {
        let mut held = state.grants.held();
        let access = held.tokens.get(token)?;
        if lapsed(access.created_at, ACCESS_TOKEN_TTL) {
            held.tokens.remove(token);
            return None;
        }
        access.connection.clone()
    };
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
async fn register(State(state): State<AppState>, body: Bytes) -> Response {
    if issuer(&state).is_none() {
        return no_connected_apps();
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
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
    state
        .grants
        .held()
        .clients
        .insert(client.id.clone(), client);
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
    let Some(client) = state.grants.held().clients.get(&client_id).cloned() else {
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
    let challenge = field(&params, "code_challenge").filter(|c| !c.is_empty());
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
    let page = pages::approval(&client.name, &redirect_domain(&redirect_uri), &id);
    let mut held = state.grants.held();
    held.approvals
        .retain(|_, pending| !lapsed(pending.created_at, APPROVAL_TTL));
    held.approvals.insert(
        id,
        PendingApproval {
            user_id: user.id,
            client,
            redirect_uri,
            named_redirect: asked.is_some(),
            code_challenge,
            state: state_param,
            created_at: Instant::now(),
        },
    );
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
    let pending =
        field(&answer, "request").and_then(|id| state.grants.held().approvals.remove(&id));
    let user = session::signed_in(&state, &headers);
    let (Some(pending), Some(user)) = (pending, user) else {
        return expired();
    };
    if pending.user_id != user.id || lapsed(pending.created_at, APPROVAL_TTL) {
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

    let agent = Agent {
        name: pending.client.name.clone(),
        redirect_domain: redirect_domain(&pending.redirect_uri),
        client_id: pending.client.id.clone(),
    };
    let made = state
        .library()
        .create_connection(&user.id, agent, chrono::Utc::now());
    let connection = match made {
        Ok(connection) => connection,
        Err(e) => return internal_error(&e),
    };
    let code = random_token(32);
    {
        let mut held = state.grants.held();
        held.codes
            .retain(|_, issued| !lapsed(issued.created_at, CODE_TTL));
        held.codes.insert(
            code.clone(),
            IssuedCode {
                connection: ConnectionRef {
                    user_id: user.id,
                    connection_id: connection.id,
                },
                client_id: pending.client.id.clone(),
                redirect_uri: pending.redirect_uri.clone(),
                named_redirect: pending.named_redirect,
                code_challenge: pending.code_challenge.clone(),
                created_at: Instant::now(),
            },
        );
    }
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
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": e.to_string() })),
    )
        .into_response()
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
            let held = state.library().refresh_token_connection(
                &field("refresh_token").unwrap_or_default(),
                &field("client_id").unwrap_or_default(),
            );
            match held {
                Some(connection) => tokens_for(&state, &connection),
                None => oauth_error(
                    "invalid_grant",
                    "the refresh token is unknown, used, not this client's, or its Connection removed",
                ),
            }
        }
        Some("authorization_code") => {
            let code = field("code").unwrap_or_default();
            let issued = state.grants.held().codes.remove(&code);
            let verifier = field("code_verifier").unwrap_or_default();
            let redirect = field("redirect_uri");
            let honoured = issued.filter(|issued| {
                !lapsed(issued.created_at, CODE_TTL)
                    && field("client_id").as_deref() == Some(issued.client_id.as_str())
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
    {
        let mut held = state.grants.held();
        held.tokens
            .retain(|_, access| !lapsed(access.created_at, ACCESS_TOKEN_TTL));
        held.tokens.insert(
            access_token.clone(),
            AccessToken {
                connection: connection.clone(),
                created_at: Instant::now(),
            },
        );
    }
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
}
