//! `zayla serve [<port>]`: the server, as the Library's writer for as long as
//! it runs.

use zayla_core::lock::SERVER;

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
    let library = open::to_write(SERVER)?;
    let runtime = tokio::runtime::Runtime::new().map_err(|e| Failure(e.to_string()))?;
    runtime
        .block_on(zayla_server::serve(
            library,
            port,
            zayla_server::shutdown_signal(),
        ))
        .map_err(|e| Failure(e.to_string()))
}
