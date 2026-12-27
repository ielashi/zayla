// [DEBUG-probe] axum's own accept loop, or one that logs errors and goes on.
use axum::{Router, routing::any, serve::Listener};
use std::{net::SocketAddr, time::Instant};
use tokio::net::{TcpListener, TcpStream};
struct Log(TcpListener, Instant, bool);
impl Listener for Log {
    type Io = TcpStream;
    type Addr = SocketAddr;
    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        loop {
            match self.0.accept().await {
                Ok(t) => { eprintln!("  srv {:?} ok {}", self.1.elapsed(), t.1); return t }
                Err(e) => {
                    eprintln!("  srv {:?} ERR kind={:?} os={:?}", self.1.elapsed(), e.kind(), e.raw_os_error());
                    if self.2 { tokio::time::sleep(std::time::Duration::from_secs(1)).await }
                }
            }
        }
    }
    fn local_addr(&self) -> std::io::Result<SocketAddr> { self.0.local_addr() }
}
#[tokio::main]
async fn main() {
    let sleep = std::env::args().nth(1).as_deref() == Some("sleep");
    let l = TcpListener::bind("[::]:0").await.unwrap();
    println!("http://localhost:{}/", l.local_addr().unwrap().port());
    axum::serve(Log(l, Instant::now(), sleep), Router::new().route("/", any(|| async { "ok" }))).await.unwrap();
}
