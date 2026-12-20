//! Unit and WebSocket integration tests for persistent tab label injection.

use std::sync::Arc;

use axum::extract::ws::{Message as AxumMsg, WebSocket, WebSocketUpgrade};
use axum::http::Uri;
use axum::response::IntoResponse;
use axum::routing::any;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio_tungstenite::tungstenite::Message as TungMsg;

use crate::proxy::{
    build_bidi_preload_command, build_cdp_inject_commands, extract_and_strip_label,
    extract_attached_page_session, extract_ws_path_from_version, render_cdp_label_script,
    render_label_fn, start_host_rewrite_proxy, SYNTH_ID_BASE,
};

#[test]
fn label_extraction_script_builders_and_parsers() {
    assert_eq!(
        extract_and_strip_label("/devtools/browser"),
        ("/devtools/browser".to_string(), None)
    );
    assert_eq!(
        extract_and_strip_label("/devtools/browser?label=wrq-ui"),
        ("/devtools/browser".to_string(), Some("wrq-ui".to_string()))
    );
    assert_eq!(
        extract_and_strip_label("/session?devtools=6000&label=my%20agent&"),
        (
            "/session?devtools=6000".to_string(),
            Some("my agent".to_string())
        )
    );
    assert_eq!(
        extract_and_strip_label("/session?label="),
        ("/session".to_string(), None)
    );

    let fn_js = render_label_fn("wrq-ui");
    assert!(fn_js.starts_with("() => {"));
    assert!(fn_js.contains("\"wrq-ui\""));
    assert!(fn_js.contains("DOMContentLoaded"));
    assert!(render_cdp_label_script("wrq-ui").ends_with(")()"));

    let [preload, eval] = build_cdp_inject_commands("wrq-ui", Some("S1"), 900_000_001, 900_000_002);
    let preload_json: Value = serde_json::from_str(&preload).expect("preload json");
    let eval_json: Value = serde_json::from_str(&eval).expect("eval json");
    assert_eq!(
        preload_json.get("method").and_then(Value::as_str),
        Some("Page.addScriptToEvaluateOnNewDocument")
    );
    assert_eq!(
        preload_json.get("sessionId").and_then(Value::as_str),
        Some("S1")
    );
    assert_eq!(
        eval_json.get("method").and_then(Value::as_str),
        Some("Runtime.evaluate")
    );

    let bidi: Value =
        serde_json::from_str(&build_bidi_preload_command("ff-1", 900_000_001)).expect("bidi json");
    assert_eq!(
        bidi.get("method").and_then(Value::as_str),
        Some("script.addPreloadScript")
    );

    assert_eq!(
        extract_attached_page_session(&json!({
            "method": "Target.attachedToTarget",
            "params": { "sessionId": "S9", "targetInfo": { "type": "page" } }
        })),
        Some("S9".to_string())
    );
    assert_eq!(
        extract_attached_page_session(&json!({
            "method": "Target.attachedToTarget",
            "params": { "sessionId": "S9", "targetInfo": { "type": "worker" } }
        })),
        None
    );

    assert_eq!(
        extract_ws_path_from_version(
            r#"{"webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/browser/abc-123"}"#
        ),
        Some("/devtools/browser/abc-123".to_string())
    );
    assert_eq!(
        extract_ws_path_from_version(
            r#"{"webSocketDebuggerUrl":"wss://127.0.0.1:9222/devtools/browser/xyz"}"#
        ),
        Some("/devtools/browser/xyz".to_string())
    );
    assert_eq!(extract_ws_path_from_version("not-json"), None);
}

async fn spawn_mock_label_upstream() -> (u16, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>)
{
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_up = Arc::clone(&seen);
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let up_port = listener.local_addr().expect("addr").port();
    let app = Router::new().fallback(any(
        move |uri: Uri,
              ws: std::result::Result<
            WebSocketUpgrade,
            axum::extract::ws::rejection::WebSocketUpgradeRejection,
        >| {
            let log = Arc::clone(&seen_up);
            async move {
                if let Ok(upgrade) = ws {
                    let path = uri.path().to_string();
                    return upgrade
                        .on_upgrade(move |socket: WebSocket| handle_mock_ws(socket, path, log))
                        .into_response();
                }
                if uri.path() == "/json/version" {
                    return json!({
                        "webSocketDebuggerUrl": format!("ws://127.0.0.1:{up_port}/devtools/browser/real-uuid")
                    })
                    .to_string()
                    .into_response();
                }
                "ok".into_response()
            }
        },
    ));
    let up_task = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });
    (up_port, seen, up_task)
}

async fn handle_mock_ws(mut socket: WebSocket, path: String, log: Arc<Mutex<Vec<String>>>) {
    if path == "/devtools/browser/real-uuid" {
        let attached = json!({
            "method": "Target.attachedToTarget",
            "params": { "sessionId": "S1", "targetInfo": { "type": "page" } }
        });
        drop(
            socket
                .send(AxumMsg::Text(attached.to_string().into()))
                .await,
        );
    }
    while let Some(Ok(AxumMsg::Text(text))) = socket.recv().await {
        let raw = text.to_string();
        log.lock().await.push(raw.clone());
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let id = v.get("id").and_then(Value::as_u64).unwrap_or(0);
        let reply = if v.get("method").and_then(Value::as_str) == Some("session.new") {
            json!({"id": id, "type": "success", "result": {}})
        } else if id > SYNTH_ID_BASE {
            json!({"id": id, "result": {}})
        } else {
            json!({"id": id, "echo": true})
        };
        drop(socket.send(AxumMsg::Text(reply.to_string().into())).await);
    }
}

#[tokio::test]
async fn proxy_injects_labels_for_cdp_browser_direct_page_and_bidi() {
    let (up_port, seen, up_task) = spawn_mock_label_upstream().await;

    let mut proxy = start_host_rewrite_proxy(0, up_port)
        .await
        .expect("start proxy");

    // 1. CDP /devtools/browser?label=wrq-ui resolves via /json/version and injects on Target.attachedToTarget
    let (mut ws1, _) = tokio_tungstenite::connect_async(format!(
        "ws://127.0.0.1:{}/devtools/browser?label=wrq-ui",
        proxy.port
    ))
    .await
    .expect("ws1");
    let attached = ws1
        .next()
        .await
        .expect("ev")
        .expect("ok")
        .into_text()
        .expect("txt");
    assert!(attached.contains("Target.attachedToTarget"));
    ws1.send(TungMsg::Text(
        json!({"id": 7, "method": "Browser.getVersion"})
            .to_string()
            .into(),
    ))
    .await
    .expect("send");
    let echo = ws1
        .next()
        .await
        .expect("echo")
        .expect("ok")
        .into_text()
        .expect("txt");
    assert!(echo.contains("\"id\":7"));
    drop(ws1.close(None).await);

    // 2. Direct page WS /devtools/page/P1 auto-labels agent-1 and injects immediately
    let (mut ws2, _) =
        tokio_tungstenite::connect_async(format!("ws://127.0.0.1:{}/devtools/page/P1", proxy.port))
            .await
            .expect("ws2");
    ws2.send(TungMsg::Text(
        json!({"id": 8, "method": "Page.enable"}).to_string().into(),
    ))
    .await
    .expect("send");
    let echo2 = ws2
        .next()
        .await
        .expect("echo2")
        .expect("ok")
        .into_text()
        .expect("txt");
    assert!(echo2.contains("\"id\":8"));
    drop(ws2.close(None).await);

    let all = seen.lock().await;
    assert!(all
        .iter()
        .any(|m| m.contains("Page.addScriptToEvaluateOnNewDocument") && m.contains("wrq-ui")));
    assert!(all
        .iter()
        .any(|m| m.contains("Page.addScriptToEvaluateOnNewDocument") && m.contains("agent-1")));
    let dead_port = crate::net::get_free_port().expect("dead");
    assert_eq!(
        crate::proxy::cdp::resolve_upstream_ws_path(dead_port, "/devtools/browser".to_string())
            .await,
        "/devtools/browser"
    );

    proxy.stop();
    up_task.abort();
}

#[tokio::test]
async fn proxy_injects_bidi_preload_script() {
    let (up_port, seen, up_task) = spawn_mock_label_upstream().await;
    let mut proxy = start_host_rewrite_proxy(0, up_port)
        .await
        .expect("start proxy");

    let (mut ws3, _) = tokio_tungstenite::connect_async(format!(
        "ws://127.0.0.1:{}/session?label=ff-ui",
        proxy.port
    ))
    .await
    .expect("ws3");
    ws3.send(TungMsg::Text(
        json!({"id": 1, "method": "session.new", "params": {}})
            .to_string()
            .into(),
    ))
    .await
    .expect("send");
    let bidi_ok = ws3
        .next()
        .await
        .expect("bidi")
        .expect("ok")
        .into_text()
        .expect("txt");
    assert!(bidi_ok.contains("\"type\":\"success\""));
    ws3.send(TungMsg::Text(
        json!({"id": 2, "method": "session.status"})
            .to_string()
            .into(),
    ))
    .await
    .expect("send");
    let echo3 = ws3
        .next()
        .await
        .expect("echo3")
        .expect("ok")
        .into_text()
        .expect("txt");
    assert!(echo3.contains("\"id\":2"));
    drop(ws3.close(None).await);

    let all = seen.lock().await;
    assert!(all
        .iter()
        .any(|m| m.contains("script.addPreloadScript") && m.contains("ff-ui")));

    let dead_port = crate::net::get_free_port().expect("dead");
    assert_eq!(
        crate::proxy::cdp::resolve_upstream_ws_path(dead_port, "/devtools/browser".to_string())
            .await,
        "/devtools/browser"
    );

    proxy.stop();
    up_task.abort();
}
