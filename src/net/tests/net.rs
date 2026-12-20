//! Unit tests for loopback port probing, host rewriting, and HTTP/1.1 parsing.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::net::http::{decode_chunked_body, parse_http_response};
use crate::net::{
    get_free_port, http_request, is_port_in_use, percent_encode_query, rewrite_upstream_host,
    wait_for_port,
};

#[test]
fn rewrites_both_loopback_forms() {
    let raw = r#"{"a":"ws://127.0.0.1:56548/x","b":"http://localhost:56548/y"}"#;
    assert_eq!(
        rewrite_upstream_host(raw, 56548, "127.0.0.1:9222"),
        r#"{"a":"ws://127.0.0.1:9222/x","b":"http://127.0.0.1:9222/y"}"#
    );
}

#[test]
fn percent_encodes_urls_for_query() {
    assert_eq!(
        percent_encode_query("https://a.local/x?k=1&b=2"),
        "https%3A%2F%2Fa.local%2Fx%3Fk%3D1%26b%3D2"
    );
}

#[test]
fn parses_plain_and_chunked_http_responses_and_rejects_malformed() {
    let plain = b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\n\r\nhello";
    let res = parse_http_response(plain).expect("plain");
    assert_eq!(res.status, 200);
    assert_eq!(res.content_type, "text/plain");
    assert_eq!(res.body, "hello");

    let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
    let res = parse_http_response(chunked).expect("chunked");
    assert_eq!(res.body, "hello world");

    let _ = parse_http_response(b"garbage").expect_err("garbage");
    let _ = parse_http_response(b"BAD\r\n\r\n").expect_err("bad status");
    let _ = decode_chunked_body("nope").expect_err("truncated");
    let _ = decode_chunked_body("zz\r\nabc\r\n").expect_err("bad hex");
    let _ = decode_chunked_body("a\r\nshort\r\n").expect_err("short chunk");
}

#[tokio::test]
async fn free_port_probing_wait_and_http_request() {
    let free = get_free_port().expect("free port");
    assert!(!is_port_in_use(free).await);
    let _ = wait_for_port(free, Duration::from_millis(80))
        .await
        .expect_err("timeout");

    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("addr").port();
    assert!(is_port_in_use(port).await);
    wait_for_port(port, Duration::from_millis(200))
        .await
        .expect("wait");

    let http_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind http");
    let http_port = http_listener.local_addr().expect("http addr").port();
    let srv = tokio::spawn(async move {
        let (mut sock, _) = http_listener.accept().await.expect("accept");
        let mut buf = [0u8; 512];
        drop(sock.read(&mut buf).await);
        drop(
            sock.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}",
            )
            .await,
        );
    });

    let res = http_request(http_port, "GET", "/json/version")
        .await
        .expect("http");
    assert_eq!(res.status, 200);
    assert_eq!(res.body, "{\"ok\":true}");
    srv.await.expect("srv");

    // Keep-alive server with Content-Length split across writes (like Chrome DevTools) + empty EOF
    let ka_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind ka");
    let ka_port = ka_listener.local_addr().expect("ka addr").port();
    let ka_srv = tokio::spawn(async move {
        let (mut s1, _) = ka_listener.accept().await.expect("s1");
        let mut b = [0u8; 512];
        drop(s1.read(&mut b).await);
        drop(
            s1.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n")
                .await,
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
        drop(s1.write_all(b"hello").await);
        // Keep socket alive briefly to verify client doesn't wait for EOF
        tokio::time::sleep(Duration::from_millis(200)).await;

        let (s2, _) = ka_listener.accept().await.expect("s2");
        drop(s2);
    });
    let ka_res = http_request(ka_port, "GET", "/").await.expect("ka");
    assert_eq!(ka_res.body, "hello");
    let _ = http_request(ka_port, "GET", "/").await.expect_err("eof");
    ka_srv.await.expect("ka_srv");
}
