//! `zayla healthcheck [<port>]`: whether the server on this machine answers,
//! for a container's health check, so that the image needs no shell or curl.
//! It never opens the Library.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::Failure;

/// How long it waits to connect, and then for an answer.
const TIMEOUT: Duration = Duration::from_secs(4);

/// Healthy when `GET /` on 127.0.0.1 at the port (`<port>`, else `PORT`, else
/// 3000, as `serve` picks it) answers with a 2xx status.
pub fn run(port: Option<String>) -> Result<(), Failure> {
    let given = port.or_else(|| std::env::var("PORT").ok());
    let port = match given.as_deref() {
        None => 3000,
        Some(text) => text
            .trim()
            .parse::<u16>()
            .map_err(|_| Failure(format!("invalid port: {text}")))?,
    };
    let unhealthy = |why: String| Failure(format!("unhealthy: 127.0.0.1:{port} {why}"));
    let status = status_line(port).map_err(|e| unhealthy(e.to_string()))?;
    let code = status.split(' ').nth(1).unwrap_or_default();
    if code.len() == 3 && code.starts_with('2') {
        Ok(())
    } else {
        Err(unhealthy(format!("answered {status}")))
    }
}

/// The status line the server answers `GET /` with.
fn status_line(port: u16) -> std::io::Result<String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&address, TIMEOUT)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))?;
    stream.write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\n\r\n")?;
    let mut head = Vec::new();
    stream.take(1024).read_to_end(&mut head)?;
    let head = String::from_utf8_lossy(&head);
    Ok(head.lines().next().unwrap_or_default().trim().to_owned())
}
