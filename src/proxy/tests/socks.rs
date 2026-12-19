//! Integration tests for the local SOCKS5 domain-mapping shim.

use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use crate::proxy::{start_socks_shim, SocksUpstream};

async fn socks_connect_domain(proxy_port: u16, host: &str, target_port: u16) -> TcpStream {
    let mut s = TcpStream::connect(("127.0.0.1", proxy_port))
        .await
        .expect("connect proxy");
    s.write_all(&[0x05, 0x01, 0x00]).await.expect("greeting");
    let mut auth = [0u8; 2];
    s.read_exact(&mut auth).await.expect("auth reply");
    assert_eq!(auth, [0x05, 0x00]);

    let mut req = vec![
        0x05,
        0x01,
        0x00,
        0x03,
        u8::try_from(host.len()).expect("len"),
    ];
    req.extend_from_slice(host.as_bytes());
    req.extend_from_slice(&target_port.to_be_bytes());
    s.write_all(&req).await.expect("connect req");

    let mut rep = [0u8; 10];
    s.read_exact(&mut rep).await.expect("connect reply");
    assert_eq!(rep[0], 0x05);
    assert_eq!(rep[1], 0x00);
    s
}

#[tokio::test]
async fn direct_loopback_maps_domain_and_forwards_stream() {
    let echo = TcpListener::bind("127.0.0.1:0").await.expect("echo bind");
    let echo_port = echo.local_addr().expect("addr").port();
    let echo_task = tokio::spawn(async move {
        if let Ok((mut s, _)) = echo.accept().await {
            let mut buf = [0u8; 4];
            if s.read_exact(&mut buf).await.is_ok() {
                drop(s.write_all(&buf).await);
            }
        }
    });

    let mut shim = start_socks_shim(
        0,
        SocksUpstream::DirectLoopback,
        vec!["*.mydev.test".to_string()],
    )
    .await
    .expect("start shim");

    let mut client = socks_connect_domain(shim.port, "app.mydev.test", echo_port).await;
    client.write_all(b"ping").await.expect("write");
    let mut pong = [0u8; 4];
    client.read_exact(&mut pong).await.expect("read");
    assert_eq!(&pong, b"ping");

    // Connecting to an unused port returns SOCKS5 0x05 (connection refused)
    let dead_port = crate::net::get_free_port().expect("dead port");
    let mut refused = TcpStream::connect(("127.0.0.1", shim.port))
        .await
        .expect("connect");
    refused.write_all(&[0x05, 0x01, 0x00]).await.expect("g");
    let mut auth = [0u8; 2];
    refused.read_exact(&mut auth).await.expect("auth");
    let mut req = vec![0x05, 0x01, 0x00, 0x01, 127, 0, 0, 1];
    req.extend_from_slice(&dead_port.to_be_bytes());
    refused.write_all(&req).await.expect("req");
    let mut rep = [0u8; 10];
    refused.read_exact(&mut rep).await.expect("rep");
    assert_eq!(rep[1], 0x05);

    shim.stop();
    echo_task.abort();
}

#[tokio::test]
async fn upstream_socks5_rewrites_mapped_domains_and_preserves_unmapped() {
    let seen = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
    let seen_clone = Arc::clone(&seen);
    let up = TcpListener::bind("127.0.0.1:0").await.expect("up bind");
    let up_port = up.local_addr().expect("addr").port();

    let up_task = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = up.accept().await else {
                break;
            };
            let log = Arc::clone(&seen_clone);
            tokio::spawn(async move {
                let mut g = [0u8; 3];
                if s.read_exact(&mut g).await.is_err() {
                    return;
                }
                drop(s.write_all(&[0x05, 0x00]).await);
                let mut head = [0u8; 4];
                if s.read_exact(&mut head).await.is_err() {
                    return;
                }
                let mut frame = head.to_vec();
                match head[3] {
                    0x01 => {
                        let mut ip = [0u8; 4];
                        drop(s.read_exact(&mut ip).await);
                        frame.extend_from_slice(&ip);
                    }
                    0x03 => {
                        let mut l = [0u8; 1];
                        drop(s.read_exact(&mut l).await);
                        frame.push(l[0]);
                        let mut d = vec![0u8; usize::from(l[0])];
                        drop(s.read_exact(&mut d).await);
                        frame.extend_from_slice(&d);
                    }
                    0x04 => {
                        let mut ip = [0u8; 16];
                        drop(s.read_exact(&mut ip).await);
                        frame.extend_from_slice(&ip);
                    }
                    _ => return,
                }
                let mut port = [0u8; 2];
                drop(s.read_exact(&mut port).await);
                frame.extend_from_slice(&port);
                log.lock().await.push(frame);
                drop(
                    s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 0])
                        .await,
                );
                drop(s.write_all(b"ok").await);
            });
        }
    });

    let mut shim = start_socks_shim(
        0,
        SocksUpstream::Socks5(up_port),
        vec!["*.mydev.test".to_string()],
    )
    .await
    .expect("start shim");

    // 1. Mapped domain -> rewritten to IPv4 127.0.0.1:443
    let mut c1 = socks_connect_domain(shim.port, "app.mydev.test", 443).await;
    let mut ok = [0u8; 2];
    c1.read_exact(&mut ok).await.expect("ok1");
    assert_eq!(&ok, b"ok");

    // 2. Unmapped domain -> forwarded as domain (atyp 0x03)
    let mut c2 = socks_connect_domain(shim.port, "db.internal", 80).await;
    c2.read_exact(&mut ok).await.expect("ok2");
    assert_eq!(&ok, b"ok");

    // 3. IPv4 and IPv6 passthrough
    for raw_req in [
        vec![0x05, 0x01, 0x00, 0x01, 10, 0, 0, 1, 0x00, 0x50],
        vec![
            0x05, 0x01, 0x00, 0x04, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0x01, 0xbb,
        ],
    ] {
        let mut s = TcpStream::connect(("127.0.0.1", shim.port))
            .await
            .expect("conn");
        s.write_all(&[0x05, 0x01, 0x00]).await.expect("g");
        let mut a = [0u8; 2];
        s.read_exact(&mut a).await.expect("a");
        s.write_all(&raw_req).await.expect("req");
        let mut rep = [0u8; 10];
        s.read_exact(&mut rep).await.expect("rep");
        assert_eq!(rep[1], 0x00);
    }

    let recorded = seen.lock().await;
    assert_eq!(recorded.len(), 4);
    assert_eq!(
        recorded.first().map(Vec::as_slice),
        Some([0x05, 0x01, 0x00, 0x01, 127, 0, 0, 1, 0x01, 0xbb].as_slice())
    );
    assert_eq!(recorded.get(1).and_then(|f| f.get(3)), Some(&0x03));
    assert_eq!(recorded.get(2).and_then(|f| f.get(3)), Some(&0x01));
    assert_eq!(recorded.get(3).and_then(|f| f.get(3)), Some(&0x04));

    shim.stop();
    up_task.abort();
}

#[tokio::test]
async fn socks_shim_rejects_invalid_requests_and_failed_upstream_auth() {
    let bad_up = TcpListener::bind("127.0.0.1:0").await.expect("bad_up");
    let bad_port = bad_up.local_addr().expect("addr").port();
    let bad_task = tokio::spawn(async move {
        if let Ok((mut s, _)) = bad_up.accept().await {
            let mut g = [0u8; 3];
            drop(s.read_exact(&mut g).await);
            drop(s.write_all(&[0x05, 0xff]).await);
        }
    });

    let mut shim = start_socks_shim(0, SocksUpstream::Socks5(bad_port), Vec::new())
        .await
        .expect("shim");

    // Invalid version
    let mut s1 = TcpStream::connect(("127.0.0.1", shim.port))
        .await
        .expect("s1");
    s1.write_all(&[0x04, 0x01]).await.expect("w");
    let mut b = [0u8; 1];
    assert_eq!(s1.read(&mut b).await.expect("eof"), 0);

    // Unsupported command (0x02 BIND)
    let mut s2 = TcpStream::connect(("127.0.0.1", shim.port))
        .await
        .expect("s2");
    s2.write_all(&[0x05, 0x01, 0x00]).await.expect("g");
    let mut a = [0u8; 2];
    s2.read_exact(&mut a).await.expect("a");
    s2.write_all(&[0x05, 0x02, 0x00, 0x01]).await.expect("cmd");
    let mut rep = [0u8; 10];
    s2.read_exact(&mut rep).await.expect("rep");
    assert_eq!(rep[1], 0x07);

    // Unsupported atyp (0x09)
    let mut s3 = TcpStream::connect(("127.0.0.1", shim.port))
        .await
        .expect("s3");
    s3.write_all(&[0x05, 0x01, 0x00]).await.expect("g");
    s3.read_exact(&mut a).await.expect("a");
    s3.write_all(&[0x05, 0x01, 0x00, 0x09]).await.expect("atyp");
    s3.read_exact(&mut rep).await.expect("rep");
    assert_eq!(rep[1], 0x08);

    // Upstream auth rejected
    let mut s4 = TcpStream::connect(("127.0.0.1", shim.port))
        .await
        .expect("s4");
    s4.write_all(&[0x05, 0x01, 0x00]).await.expect("g");
    s4.read_exact(&mut a).await.expect("a");
    s4.write_all(&[0x05, 0x01, 0x00, 0x01, 127, 0, 0, 1, 0, 80])
        .await
        .expect("req");
    assert_eq!(s4.read(&mut b).await.expect("eof"), 0);

    shim.stop();
    bad_task.abort();
}
