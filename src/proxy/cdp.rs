//! Axum-based HTTP + WebSocket CDP proxy that intercepts `Target.createTarget`.
//!
//! Electron's offscreen CDP rejects `Target.createTarget` with `Not supported`,
//! breaking `agent-browser --pin-tab` and `tab new`. This proxy forwards all
//! other CDP traffic verbatim and delegates tab creation to [`TabCreator`].

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message as AxumMsg, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::Router;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message as TungMsg;

use crate::error::Result;
use crate::net::{http_request, rewrite_upstream_host};

/// Subset of a CDP `/json/list` page target needed for tab creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CdpTarget {
    /// Target identifier returned by CDP.
    pub id: String,
    /// Target type (e.g. `"page"`).
    #[serde(rename = "type")]
    pub kind: String,
    /// Current target URL.
    pub url: String,
    /// Current target title.
    pub title: String,
}

/// Callback invoked when a client requests a new tab via `Target.createTarget` or `/json/new`.
pub type TabCreator =
    Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<CdpTarget>> + Send>> + Send + Sync>;

#[derive(Clone)]
struct ProxyState {
    upstream_port: u16,
    create_tab: Option<TabCreator>,
}

/// Running CDP proxy server handle with its bound port and shutdown trigger.
pub struct ProxyHandle {
    /// Bound local TCP port on `127.0.0.1`.
    pub port: u16,
    shutdown: Option<oneshot::Sender<()>>,
}

impl ProxyHandle {
    /// Stop the proxy server gracefully.
    pub fn stop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _sent = tx.send(()).is_ok();
        }
    }
}

impl Drop for ProxyHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Start the CDP HTTP + WebSocket proxy on `127.0.0.1:<port>` (pass `0` for an ephemeral port).
pub async fn start_proxy(
    port: u16,
    upstream_port: u16,
    create_tab: TabCreator,
) -> Result<ProxyHandle> {
    start_proxy_inner(port, upstream_port, Some(create_tab)).await
}

/// Start a pure pass-through HTTP + WebSocket proxy that rewrites `Host` to `127.0.0.1:<upstream_port>`.
///
/// Needed for remote Firefox `WebDriver` `BiDi` tunnels because Firefox's `httpd.js`
/// rejects WebSocket upgrades whose `Host` port differs from `--remote-debugging-port`.
pub async fn start_host_rewrite_proxy(port: u16, upstream_port: u16) -> Result<ProxyHandle> {
    start_proxy_inner(port, upstream_port, None).await
}

async fn start_proxy_inner(
    port: u16,
    upstream_port: u16,
    create_tab: Option<TabCreator>,
) -> Result<ProxyHandle> {
    let listener = TcpListener::bind(("127.0.0.1", port)).await?;
    let bound_port = listener.local_addr()?.port();
    let state = ProxyState {
        upstream_port,
        create_tab,
    };
    let app = Router::new()
        .fallback(any(handle_request))
        .with_state(state);
    let (tx, rx) = oneshot::channel::<()>();

    tokio::spawn(async move {
        drop(
            axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    drop(rx.await);
                })
                .await,
        );
    });

    Ok(ProxyHandle {
        port: bound_port,
        shutdown: Some(tx),
    })
}

async fn handle_request(
    State(state): State<ProxyState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    ws: std::result::Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let path_and_query = uri
        .path_and_query()
        .map_or("/", axum::http::uri::PathAndQuery::as_str)
        .to_string();

    if let Ok(upgrade) = ws {
        return upgrade
            .on_upgrade(move |socket| bridge_ws(socket, state, path_and_query))
            .into_response();
    }

    let client_host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map_or_else(
            || format!("127.0.0.1:{}", state.upstream_port),
            str::to_string,
        );

    if uri.path() == "/json/new" {
        if let Some(ref create_tab) = state.create_tab {
            let target_url = uri
                .query()
                .filter(|q| !q.is_empty())
                .map_or_else(|| "about:blank".to_string(), percent_decode_query);
            return handle_json_new(&state, create_tab, &target_url, &client_host).await;
        }
    }

    match http_request(state.upstream_port, method.as_str(), &path_and_query).await {
        Ok(res) => {
            let status = StatusCode::from_u16(res.status).unwrap_or(StatusCode::BAD_GATEWAY);
            let body = rewrite_upstream_host(&res.body, state.upstream_port, &client_host);
            let mut resp = (status, body).into_response();
            if let Ok(ct) = HeaderValue::from_str(&res.content_type) {
                resp.headers_mut().insert(header::CONTENT_TYPE, ct);
            }
            resp
        }
        Err(err) => (StatusCode::BAD_GATEWAY, err.to_string()).into_response(),
    }
}

async fn handle_json_new(
    state: &ProxyState,
    create_tab: &TabCreator,
    target_url: &str,
    client_host: &str,
) -> Response {
    match create_tab(target_url.to_string()).await {
        Ok(created) => {
            let raw = serde_json::to_string(&created).unwrap_or_default();
            let body = rewrite_upstream_host(&raw, state.upstream_port, client_host);
            let mut resp = (StatusCode::OK, body).into_response();
            resp.headers_mut().insert(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            );
            resp
        }
        Err(err) => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()).into_response(),
    }
}

async fn bridge_ws(client: WebSocket, state: ProxyState, path_and_query: String) {
    let upstream_url = format!("ws://127.0.0.1:{}{path_and_query}", state.upstream_port);
    let Ok((upstream, _)) = tokio_tungstenite::connect_async(&upstream_url).await else {
        return;
    };

    let (mut client_tx, mut client_rx) = client.split();
    let (mut up_tx, mut up_rx) = upstream.split();

    loop {
        tokio::select! {
            msg = client_rx.next() => {
                let Some(Ok(frame)) = msg else { break };
                if !handle_client_frame(frame, &state, &mut client_tx, &mut up_tx).await {
                    break;
                }
            }
            msg = up_rx.next() => {
                let Some(Ok(frame)) = msg else { break };
                if !forward_upstream_frame(frame, &mut client_tx).await {
                    break;
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct CdpCommand {
    id: Option<serde_json::Value>,
    method: Option<String>,
    params: Option<CdpCreateParams>,
}

#[derive(Deserialize)]
struct CdpCreateParams {
    url: Option<String>,
}

async fn handle_client_frame<C, U>(
    frame: AxumMsg,
    state: &ProxyState,
    client_tx: &mut C,
    up_tx: &mut U,
) -> bool
where
    C: futures_util::Sink<AxumMsg> + Unpin,
    U: futures_util::Sink<TungMsg> + Unpin,
{
    match frame {
        AxumMsg::Text(text) => {
            if let Some(reply) = maybe_intercept_create_target(text.as_str(), state).await {
                return client_tx.send(AxumMsg::Text(reply.into())).await.is_ok();
            }
            up_tx
                .send(TungMsg::Text(text.to_string().into()))
                .await
                .is_ok()
        }
        AxumMsg::Binary(bytes) => up_tx.send(TungMsg::Binary(bytes)).await.is_ok(),
        AxumMsg::Ping(bytes) => up_tx.send(TungMsg::Ping(bytes)).await.is_ok(),
        AxumMsg::Pong(bytes) => up_tx.send(TungMsg::Pong(bytes)).await.is_ok(),
        AxumMsg::Close(_) => false,
    }
}

async fn maybe_intercept_create_target(text: &str, state: &ProxyState) -> Option<String> {
    let create_tab = state.create_tab.as_ref()?;
    let cmd = serde_json::from_str::<CdpCommand>(text).ok()?;
    if cmd.method.as_deref() != Some("Target.createTarget") {
        return None;
    }
    let id = cmd.id?;
    let url = cmd
        .params
        .and_then(|p| p.url)
        .unwrap_or_else(|| "about:blank".to_string());
    let reply = match create_tab(url).await {
        Ok(created) => json!({ "id": id, "result": { "targetId": created.id } }),
        Err(err) => json!({ "id": id, "error": { "code": -32000, "message": err.to_string() } }),
    };
    Some(reply.to_string())
}

async fn forward_upstream_frame<C>(frame: TungMsg, client_tx: &mut C) -> bool
where
    C: futures_util::Sink<AxumMsg> + Unpin,
{
    let mapped = match frame {
        TungMsg::Text(text) => AxumMsg::Text(text.to_string().into()),
        TungMsg::Binary(bytes) => AxumMsg::Binary(bytes),
        TungMsg::Ping(bytes) => AxumMsg::Ping(bytes),
        TungMsg::Pong(bytes) => AxumMsg::Pong(bytes),
        TungMsg::Close(_) | TungMsg::Frame(_) => return false,
    };
    client_tx.send(mapped).await.is_ok()
}

/// Percent-decode a query string value (used for `/json/new?<url>`).
pub fn percent_decode_query(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            if let (Some(&hi), Some(&lo)) = (bytes.get(i + 1), bytes.get(i + 2)) {
                if let (Some(h), Some(l)) = (hex_val(hi), hex_val(lo)) {
                    out.push((h << 4) | l);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(b);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
