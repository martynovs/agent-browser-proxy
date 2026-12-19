//! Local SOCKS5 shim that maps configured domain patterns to `127.0.0.1`.
//!
//! Supports both direct loopback connections (for `abp local --map-domain`) and
//! upstream SOCKS5 forwarding (for `abp <ssh-host> --map-domain`), preserving
//! target ports (80, 443, etc.) and HTTP `Host` / TLS SNI headers untouched.

use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

use crate::error::Result;
use crate::proxy::pac::matches_any_pattern;

/// Where the SOCKS5 shim forwards accepted connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SocksUpstream {
    /// Connect directly to `127.0.0.1:<port>` on the local machine.
    DirectLoopback,
    /// Forward over an upstream SOCKS5 proxy at `127.0.0.1:<port>` (e.g. `ssh -D`).
    Socks5(u16),
}

/// Running SOCKS5 shim handle with its bound port and shutdown trigger.
pub struct SocksHandle {
    /// Bound TCP port on `127.0.0.1`.
    pub port: u16,
    shutdown: Option<oneshot::Sender<()>>,
}

impl SocksHandle {
    /// Stop the SOCKS5 shim gracefully.
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _sent = tx.send(()).is_ok();
        }
    }
}

impl Drop for SocksHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start the local SOCKS5 shim on `127.0.0.1:<listen_port>` (pass `0` for an ephemeral port).
pub async fn start_socks_shim(
    listen_port: u16,
    upstream: SocksUpstream,
    map_domains: Vec<String>,
) -> Result<SocksHandle> {
    let listener = TcpListener::bind(("127.0.0.1", listen_port)).await?;
    let port = listener.local_addr()?.port();
    let (tx, mut rx) = oneshot::channel::<()>();
    let patterns = Arc::new(map_domains);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                _ = &mut rx => break,
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { break; };
                    let pats = Arc::clone(&patterns);
                    tokio::spawn(async move {
                        drop(handle_client(stream, upstream, &pats).await);
                    });
                }
            }
        }
    });

    Ok(SocksHandle {
        port,
        shutdown: Some(tx),
    })
}

enum SocksAddr {
    Ipv4([u8; 4]),
    Domain(String),
    Ipv6([u8; 16]),
}

async fn read_connect_request(client: &mut TcpStream) -> std::io::Result<(SocksAddr, u16)> {
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    if head[0] != 0x05 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "not SOCKS5",
        ));
    }
    let mut methods = vec![0u8; usize::from(head[1])];
    client.read_exact(&mut methods).await?;
    client.write_all(&[0x05, 0x00]).await?;

    let mut req = [0u8; 4];
    client.read_exact(&mut req).await?;
    if req[0] != 0x05 || req[1] != 0x01 {
        client
            .write_all(&[0x05, 0x07, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
            .await?;
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "unsupported SOCKS5 command",
        ));
    }

    let addr = match req[3] {
        0x01 => {
            let mut ip = [0u8; 4];
            client.read_exact(&mut ip).await?;
            SocksAddr::Ipv4(ip)
        }
        0x03 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len).await?;
            let mut buf = vec![0u8; usize::from(len[0])];
            client.read_exact(&mut buf).await?;
            SocksAddr::Domain(String::from_utf8_lossy(&buf).into_owned())
        }
        0x04 => {
            let mut ip = [0u8; 16];
            client.read_exact(&mut ip).await?;
            SocksAddr::Ipv6(ip)
        }
        _ => {
            client
                .write_all(&[0x05, 0x08, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                .await?;
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "unsupported SOCKS5 address type",
            ));
        }
    };
    let mut port_buf = [0u8; 2];
    client.read_exact(&mut port_buf).await?;
    Ok((addr, u16::from_be_bytes(port_buf)))
}

fn encode_connect_frame(addr: &SocksAddr, port: u16) -> Vec<u8> {
    let mut frame = vec![0x05, 0x01, 0x00];
    match addr {
        SocksAddr::Ipv4(ip) => {
            frame.push(0x01);
            frame.extend_from_slice(ip);
        }
        SocksAddr::Domain(host) => {
            let bytes = host.as_bytes();
            let capped = bytes
                .get(..bytes.len().min(usize::from(u8::MAX)))
                .unwrap_or(bytes);
            frame.push(0x03);
            frame.push(u8::try_from(capped.len()).unwrap_or(u8::MAX));
            frame.extend_from_slice(capped);
        }
        SocksAddr::Ipv6(ip) => {
            frame.push(0x04);
            frame.extend_from_slice(ip);
        }
    }
    frame.extend_from_slice(&port.to_be_bytes());
    frame
}

async fn handle_client(
    mut client: TcpStream,
    upstream: SocksUpstream,
    map_domains: &[String],
) -> std::io::Result<()> {
    let (addr, port) = read_connect_request(&mut client).await?;
    let target = match addr {
        SocksAddr::Domain(ref host) if matches_any_pattern(host, map_domains) => {
            SocksAddr::Ipv4([127, 0, 0, 1])
        }
        other => other,
    };

    let mut out = match upstream {
        SocksUpstream::DirectLoopback => {
            let Ok(stream) = TcpStream::connect(("127.0.0.1", port)).await else {
                drop(
                    client
                        .write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0])
                        .await,
                );
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "loopback connect refused",
                ));
            };
            client
                .write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                .await?;
            stream
        }
        SocksUpstream::Socks5(up_port) => {
            let mut stream = TcpStream::connect(("127.0.0.1", up_port)).await?;
            stream.write_all(&[0x05, 0x01, 0x00]).await?;
            let mut reply = [0u8; 2];
            stream.read_exact(&mut reply).await?;
            if reply != [0x05, 0x00] {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "upstream SOCKS5 auth failed",
                ));
            }
            stream
                .write_all(&encode_connect_frame(&target, port))
                .await?;
            stream
        }
    };

    drop(tokio::io::copy_bidirectional(&mut client, &mut out).await);
    Ok(())
}
