//! The server's listening socket, which isn't held up by clients that give up.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use axum::serve::Listener;
use tokio::net::{TcpListener, TcpStream};

/// How long to wait after an error of the server's own, such as having too
/// many files open, for it to pass.
const PAUSE_AFTER_ERROR: Duration = Duration::from_secs(1);

/// Accepts connections as axum does from a [`TcpListener`], except that a
/// client that is gone before it is accepted never makes the next one wait.
///
/// macOS accepts a connection the client has reset without an address, which
/// axum takes for an error of the server's own and waits a second after. Clients that open
/// `localhost` at ::1 and 127.0.0.1 at once, and drop the slower, do this all
/// the time.
pub(crate) struct UnstalledListener(pub(crate) TcpListener);

impl Listener for UnstalledListener {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        loop {
            match self.0.accept().await {
                Ok(accepted) => return accepted,
                Err(err) if client_is_gone(&err) => {}
                Err(err) => {
                    eprintln!("could not accept a connection: {err}");
                    tokio::time::sleep(PAUSE_AFTER_ERROR).await;
                }
            }
        }
    }

    fn local_addr(&self) -> io::Result<SocketAddr> {
        self.0.local_addr()
    }
}

/// Whether accepting failed only because the client had already gone.
fn client_is_gone(err: &io::Error) -> bool {
    match err.kind() {
        io::ErrorKind::ConnectionRefused
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::ConnectionReset => true,
        // The missing address. The same kind from the system itself (EINVAL)
        // is about the listening socket, and would come back at once.
        io::ErrorKind::InvalidInput => err.raw_os_error().is_none(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use tokio::time::timeout;

    use super::*;

    /// Fails without [`UnstalledListener`] only on macOS.
    #[tokio::test]
    async fn clients_gone_before_they_are_accepted_hold_up_nobody() {
        // Listening as the server does, on IPv6 and IPv4 alike, matters here.
        let mut listener = UnstalledListener(crate::bind(0).await.unwrap());
        let port = listener.local_addr().unwrap().port();
        let addr = (Ipv4Addr::LOCALHOST, port);
        for _ in 0..5 {
            let gone = TcpStream::connect(addr).await.unwrap();
            gone.set_zero_linger().unwrap();
        }
        let waiting = TcpStream::connect(addr).await.unwrap();
        let waiting_port = waiting.local_addr().unwrap().port();

        // Linux accepts the ones that are gone too.
        let accepted = async { while listener.accept().await.1.port() != waiting_port {} };
        timeout(PAUSE_AFTER_ERROR / 2, accepted)
            .await
            .expect("accepted without a pause");
    }

    #[test]
    fn only_a_client_that_is_gone_is_passed_over_at_once() {
        // As mio reports an accepted connection that has no address.
        assert!(client_is_gone(&io::ErrorKind::InvalidInput.into()));
        assert!(client_is_gone(&io::ErrorKind::ConnectionAborted.into()));

        const EINVAL: i32 = 22;
        const EMFILE: i32 = 24;
        for code in [EINVAL, EMFILE] {
            assert!(!client_is_gone(&io::Error::from_raw_os_error(code)));
        }
    }
}
