//! `zayla serve [<port>]`: the server, as the Library's writer for as long as
//! it runs.

use zayla_core::auth::zayla_url::ZaylaUrl;
use zayla_core::lock::SERVER;
use zayla_server::AppState;

use crate::{Failure, open};

pub fn run(port: Option<String>) -> Result<(), Failure> {
    let given = port.or_else(|| std::env::var("PORT").ok());
    let port = match given.as_deref() {
        None => 3000,
        Some(text) => text
            .trim()
            .parse::<u16>()
            .map_err(|_| Failure(format!("invalid port: {text}")))?,
    };
    // An address Zayla can't be served at stops it before it starts.
    let zayla_url = ZaylaUrl::from_env().map_err(Failure)?;
    let rp_name = std::env::var("RP_NAME")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "Zayla".into());
    let library = open::to_write(SERVER)?;
    let state = AppState::new(library)
        .with_zayla_url(zayla_url, &rp_name)
        .map_err(Failure)?;
    let runtime = tokio::runtime::Runtime::new().map_err(|e| Failure(e.to_string()))?;
    runtime
        .block_on(zayla_server::serve(
            state,
            port,
            zayla_server::shutdown_signal(),
        ))
        .map_err(|e| Failure(e.to_string()))
}
