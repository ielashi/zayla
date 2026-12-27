//! Zayla's HTTP server: an axum app over the core.
//!
//! One module per area, each exposing `routes()` that [`router`] merges, so
//! that work on one area rarely touches another's files:
//!
//! - [`session`]: the gate, which reads the session cookie for the signed-in user.
//! - [`auth`]: `/api/auth`, passwords, passkeys and signing out.
//! - [`setup`]: `/api/setup`, claiming a Library with no user.
//! - [`documents`]: `/api/documents` and what hangs off a Document.
//! - [`document_changes`]: adding Documents, the Owner's date, and Delete.
//! - [`entities`]: Persons, Organizations, Merges and Me, and their addresses.
//! - [`provider`]: each user's Provider, and the models an address offers.
//! - [`reading_languages`]: each user's Reading languages.
//! - [`enrichment`]: having a Document read by the asking user's Provider.
//! - [`search`]: `/api/search`, the Documents a query finds.
//! - [`oauth`]: Zayla as the OAuth authorization server connected agents use.
//! - [`mcp`]: `/mcp`, the Library as a connected agent reads it.
//! - [`connections`]: `/api/connections`, the connected apps Settings lists and removes.
//! - [`frontend`]: the embedded frontend, and the not-found answers.

use std::future::Future;
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use axum::Router;
use axum::body::Bytes;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use serde_json::{Value, json};

pub mod auth;
pub mod connections;
pub mod document_changes;
pub mod documents;
pub mod enrichment;
pub mod entities;
mod expiring;
pub mod frontend;
mod listener;
pub mod mcp;
pub mod oauth;
mod page;
mod password_limits;
pub mod provider;
pub mod reading_languages;
pub mod search;
pub mod session;
pub mod setup;
mod state;

use listener::UnstalledListener;
pub use state::AppState;

/// The whole app over `state`.
pub fn router(state: AppState) -> Router {
    Router::new()
        .merge(auth::routes())
        .merge(setup::routes())
        .merge(documents::routes())
        .merge(search::routes())
        .merge(document_changes::routes())
        .merge(entities::routes())
        .merge(provider::routes())
        .merge(reading_languages::routes())
        .merge(enrichment::routes())
        .merge(oauth::routes())
        .merge(mcp::routes())
        .merge(connections::routes())
        .merge(frontend::routes())
        .fallback(frontend::not_found)
        .with_state(state)
}

/// The answer to an API request for something that isn't there.
pub fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "not found").into_response()
}

/// A request body as JSON, or null when it isn't JSON, as the TypeScript
/// backend reads every body.
pub fn json_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or(Value::Null)
}

/// An answer of `{"error": message}` with `status`.
pub fn error(status: StatusCode, message: impl Into<String>) -> Response {
    (status, Json(json!({ "error": message.into() }))).into_response()
}

/// Serve the Library in `state` on `port` (0 for one the system picks) until
/// `shutdown` completes. Says where it serves on standard output first, which
/// is how the parity harness finds it, after the Setup code when the Library
/// has no user. The Library, and with it the lock, is let go of when this
/// returns.
pub async fn serve(
    state: AppState,
    port: u16,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let listener = bind(port).await?;
    let port = listener.local_addr()?.port();
    if let Some(code) = state.setup_code() {
        println!("This Library has no owner yet. Setup code: {code}");
    }
    println!("serving the library at http://localhost:{port}/");
    match &state.zayla_url {
        Some(url) => println!("passkeys for {}", url.origin),
        None => println!("passkeys off: set ZAYLA_URL to the address Zayla is opened at"),
    }
    println!("Ctrl-C to stop.");
    axum::serve(UnstalledListener(listener), router(state))
        .with_graceful_shutdown(shutdown)
        .await
}

/// Listen on every address, IPv6 and IPv4 alike where the system allows it.
async fn bind(port: u16) -> io::Result<tokio::net::TcpListener> {
    let any6 = SocketAddr::from((Ipv6Addr::UNSPECIFIED, port));
    match tokio::net::TcpListener::bind(any6).await {
        Ok(listener) => Ok(listener),
        Err(_) => {
            tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, port))).await
        }
    }
}

/// Completes on Ctrl-C or SIGTERM, the signals the server stops on.
pub async fn shutdown_signal() {
    let interrupt = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = interrupt => {}
        () = terminate => {}
    }
}
