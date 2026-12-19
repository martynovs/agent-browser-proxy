//! Integration tests for the Axum HTTP + WebSocket CDP proxy.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use axum::extract::ws::{Message as AxumMsg, WebSocketUpgrade};
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as TungMsg;

use crate::error::AbpError;
use crate::net::http_request;
use crate::proxy::cdp::percent_decode_query;
use crate::proxy::{start_proxy, CdpTarget, TabCreator};

#[test]
fn percent_decodes_valid_and_invalid_sequences() {
    assert_eq!(
        percent_decode_query("https%3a%2f%2Fwrq.local%2Fhosts%3Fa%3D1"),
        "https://wrq.local/hosts?a=1"
    );
    assert_eq!(percent_decode_query("%ZZplain%2"), "%ZZplain%2");
}

async fn spawn_mock_upstream() -> (u16, tokio::task::JoinHandle<()>) {
    let up_listener = TcpListener::bind("127.0.0.1:0").await.expect("bind up");
    let up_port = up_listener.local_addr().expect("up addr").port();

    let up_app = Router::new().fallback(any(
        move |uri: axum::http::Uri,
              ws: std::result::Result<
            WebSocketUpgrade,
            axum::extract::ws::rejection::WebSocketUpgradeRejection,
        >| async move {
            if let Ok(upgrade) = ws {
                return upgrade
                    .on_upgrade(|mut sock| async move {
                        while let Some(Ok(frame)) = sock.next().await {
                            match frame {
                                AxumMsg::Text(t) => {
                                    if let Ok(v) = serde_json::from_str::<Value>(t.as_str()) {
                                        if v.get("method").and_then(Value::as_str) == Some("CLOSE_ME") {
                                            drop(sock.send(AxumMsg::Ping(vec![7].into())).await);
                                            drop(sock.send(AxumMsg::Close(None)).await);
                                            break;
                                        }
                                        let reply = json!({
                                            "id": v.get("id"),
                                            "result": { "echoed": v.get("method") }
                                        });
                                        drop(sock.send(AxumMsg::Text(reply.to_string().into())).await);
                                    }
                                }
                                AxumMsg::Binary(b) => {
                                    drop(sock.send(AxumMsg::Binary(b)).await);
                                }
                                AxumMsg::Ping(p) => {
                                    drop(sock.send(AxumMsg::Pong(p)).await);
                                }
                                AxumMsg::Close(_) => break,
                                AxumMsg::Pong(_) => {}
                            }
                        }
                    })
                    .into_response();
            }
            if uri.path() == "/json/version" {
                let body = json!({
                    "Browser": "MockChrome/1.0",
                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{up_port}/devtools/browser/mock")
                });
                return (
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    body.to_string(),
                )
                    .into_response();
            }
            (axum::http::StatusCode::NOT_FOUND, "nope").into_response()
        },
    ));

    let up_task = tokio::spawn(async move {
        drop(axum::serve(up_listener, up_app).await);
    });
    (up_port, up_task)
}

fn make_mock_creator() -> TabCreator {
    let counter = Arc::new(AtomicUsize::new(0));
    Arc::new(move |url: String| {
        let c = Arc::clone(&counter);
        Box::pin(async move {
            if url == "https://fail.example" {
                return Err(AbpError::Http("boom".to_string()));
            }
            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
            Ok(CdpTarget {
                id: format!("TARGET_{n}"),
                kind: "page".to_string(),
                url,
                title: "Created".to_string(),
            })
        })
    })
}

#[tokio::test]
async fn proxy_rewrites_http_and_handles_json_new() {
    let (up_port, up_task) = spawn_mock_upstream().await;
    let mut proxy = start_proxy(0, up_port, make_mock_creator())
        .await
        .expect("start_proxy");

    let ver = http_request(proxy.port, "GET", "/json/version")
        .await
        .expect("ver");
    assert_eq!(ver.status, 200);
    assert!(ver.body.contains(&format!("127.0.0.1:{}", proxy.port)));

    let created = http_request(
        proxy.port,
        "PUT",
        "/json/new?https%3A%2F%2Fwrq.local%2Fhosts",
    )
    .await
    .expect("new");
    assert_eq!(created.status, 200);
    assert!(created.body.contains("TARGET_1"));

    let failed = http_request(proxy.port, "PUT", "/json/new?https%3A%2F%2Ffail.example")
        .await
        .expect("new fail");
    assert_eq!(failed.status, 500);

    proxy.stop();
    up_task.abort();
}

#[tokio::test]
async fn proxy_forwards_ws_and_intercepts_create_target() {
    let (up_port, up_task) = spawn_mock_upstream().await;
    let mut proxy = start_proxy(0, up_port, make_mock_creator())
        .await
        .expect("start_proxy");

    let ws_url = format!("ws://127.0.0.1:{}/devtools/browser/mock", proxy.port);
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .expect("ws connect");

    ws.send(TungMsg::Text(
        json!({"id": 1, "method": "Browser.getVersion"})
            .to_string()
            .into(),
    ))
    .await
    .expect("send 1");
    ws.send(TungMsg::Text(
        json!({"id": 2, "method": "Target.createTarget", "params": {"url": "http://app.docker.localhost"}})
            .to_string()
            .into(),
    ))
    .await
    .expect("send 2");
    ws.send(TungMsg::Text(
        json!({"id": 3, "method": "Target.createTarget", "params": {"url": "https://fail.example"}})
            .to_string()
            .into(),
    ))
    .await
    .expect("send 3");
    ws.send(TungMsg::Binary(vec![1, 2, 3].into()))
        .await
        .expect("send bin");
    ws.send(TungMsg::Ping(vec![9].into()))
        .await
        .expect("send ping");

    let mut replies = std::collections::HashMap::<i64, Value>::new();
    let mut got_bin = false;
    while replies.len() < 3 || !got_bin {
        match ws.next().await.expect("frame").expect("ok") {
            TungMsg::Text(t) => {
                let v: Value = serde_json::from_str(t.as_str()).expect("json");
                if let Some(id) = v.get("id").and_then(Value::as_i64) {
                    replies.insert(id, v);
                }
            }
            TungMsg::Binary(b) => {
                assert_eq!(b.as_ref(), &[1, 2, 3]);
                got_bin = true;
            }
            TungMsg::Pong(_) | TungMsg::Ping(_) | TungMsg::Frame(_) => {}
            TungMsg::Close(_) => break,
        }
    }
    ws.send(TungMsg::Text(
        json!({"id": 99, "method": "CLOSE_ME"}).to_string().into(),
    ))
    .await
    .expect("send close trigger");
    while let Some(Ok(frame)) = ws.next().await {
        if matches!(frame, TungMsg::Close(_)) {
            break;
        }
    }
    drop(ws.close(None).await);

    assert_eq!(
        replies
            .get(&1)
            .and_then(|v| v.pointer("/result/echoed"))
            .and_then(Value::as_str),
        Some("Browser.getVersion")
    );
    assert_eq!(
        replies
            .get(&2)
            .and_then(|v| v.pointer("/result/targetId"))
            .and_then(Value::as_str),
        Some("TARGET_1")
    );
    assert_eq!(
        replies
            .get(&3)
            .and_then(|v| v.pointer("/error/code"))
            .and_then(Value::as_i64),
        Some(-32000)
    );

    proxy.stop();
    up_task.abort();
}

#[tokio::test]
async fn proxy_handles_dead_upstream_gracefully() {
    let dead_port = crate::net::get_free_port().expect("dead port");
    let dead_creator: TabCreator =
        Arc::new(|_| Box::pin(async { Err(AbpError::Http("unused".to_string())) }));
    let mut dead_proxy = start_proxy(0, dead_port, dead_creator)
        .await
        .expect("dead proxy");
    let bad = http_request(dead_proxy.port, "GET", "/json/version")
        .await
        .expect("502");
    assert_eq!(bad.status, 502);
    let dead_ws = format!("ws://127.0.0.1:{}/devtools/browser/x", dead_proxy.port);
    if let Ok((mut s, _)) = tokio_tungstenite::connect_async(&dead_ws).await {
        let _ = s.next().await;
    }
    dead_proxy.stop();
}

#[tokio::test]
async fn host_rewrite_proxy_passes_through_http_and_ws() {
    let (up_port, up_task) = spawn_mock_upstream().await;
    let mut proxy = crate::proxy::start_host_rewrite_proxy(0, up_port)
        .await
        .expect("start_host_rewrite_proxy");

    // HTTP /json/version is forwarded with Host rewritten to upstream
    let ver = http_request(proxy.port, "GET", "/json/version")
        .await
        .expect("version");
    assert_eq!(ver.status, 200);

    // WebSocket messages pass through untouched without intercepting Target.createTarget
    let ws_url = format!("ws://127.0.0.1:{}/devtools/browser/mock", proxy.port);
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url)
        .await
        .expect("ws connect");
    ws.send(TungMsg::Text(
        json!({"id": 1, "method": "Target.createTarget", "params": {"url": "https://a"}})
            .to_string()
            .into(),
    ))
    .await
    .expect("send");
    let reply = ws.next().await.expect("frame").expect("ok");
    let text = reply.into_text().expect("text frame");
    assert!(text.contains("Target.createTarget"));

    proxy.stop();
    up_task.abort();
}
