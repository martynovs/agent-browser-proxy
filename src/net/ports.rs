//! Loopback TCP port allocation, probing, and CDP `Host` header rewriting.
//!
//! Uses `127.0.0.1` exclusively so proxies and Chrome CDP endpoints never
//! bind public interfaces or silently fall back to IPv6.

use std::net::TcpListener;
use std::time::{Duration, Instant};

use tokio::net::TcpStream;

use crate::error::{AbpError, Result};

/// Rewrite upstream loopback `127.0.0.1:<port>` and `localhost:<port>` references
/// in CDP discovery JSON to the client's requested `Host` header.
pub fn rewrite_upstream_host(text: &str, upstream_port: u16, client_host: &str) -> String {
    text.replace(&format!("127.0.0.1:{upstream_port}"), client_host)
        .replace(&format!("localhost:{upstream_port}"), client_host)
}

/// Allocate an unused ephemeral TCP port on `127.0.0.1`.
pub fn get_free_port() -> Result<u16> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

/// Return `true` if `127.0.0.1:<port>` accepts a TCP connection.
pub async fn is_port_in_use(port: u16) -> bool {
    TcpStream::connect(("127.0.0.1", port)).await.is_ok()
}

/// Poll `127.0.0.1:<port>` until it accepts connections or `timeout` elapses.
pub async fn wait_for_port(port: u16, timeout: Duration) -> Result<()> {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if is_port_in_use(port).await {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(AbpError::Timeout(format!("127.0.0.1:{port}")))
}
