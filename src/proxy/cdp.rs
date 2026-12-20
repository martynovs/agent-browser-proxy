//! Axum-based HTTP + WebSocket CDP proxy that intercepts `Target.createTarget`.
//!
//! Electron's offscreen CDP rejects `Target.createTarget` with `Not supported`,
//! breaking `agent-browser --pin-tab` and `tab new`. This proxy forwards all
//! other CDP traffic verbatim and delegates tab creation to [`TabCreator`].

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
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
use crate::proxy::label::{
    build_bidi_preload_command, build_cdp_inject_commands, extract_and_strip_label,
    extract_attached_page_session, extract_ws_path_from_version, SYNTH_ID_BASE,
};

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
    next_client: Arc<AtomicUsize>,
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
        next_client: Arc::new(AtomicUsize::new(1)),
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

struct WsInjectState {
    label: String,
    is_bidi: bool,
    next_synth_id: u64,
    synth_ids: HashSet<u64>,
    bidi_session_new_id: Option<u64>,
    injected_sessions: HashSet<String>,
}

impl WsInjectState {
    fn new(label: String, is_bidi: bool) -> Self {
        Self {
            label,
            is_bidi,
            next_synth_id: SYNTH_ID_BASE,
            synth_ids: HashSet::new(),
            bidi_session_new_id: None,
            injected_sessions: HashSet::new(),
        }
    }

    fn alloc_id(&mut self) -> u64 {
        self.next_synth_id += 1;
        self.synth_ids.insert(self.next_synth_id);
        self.next_synth_id
    }

    fn on_client_text(&mut self, text: &str) {
        if !self.is_bidi {
            return;
        }
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(text) {
            if val.get("method").and_then(serde_json::Value::as_str) == Some("session.new") {
                self.bidi_session_new_id = val.get("id").and_then(serde_json::Value::as_u64);
            }
        }
    }

    /// Returns `(forward_to_client, extra_upstream_messages)`.
    fn on_upstream_text(&mut self, text: &str) -> (bool, Vec<String>) {
        let Ok(val) = serde_json::from_str::<serde_json::Value>(text) else {
            return (true, Vec::new());
        };
        if let Some(id) = val.get("id").and_then(serde_json::Value::as_u64) {
            if self.synth_ids.remove(&id) {
                return (false, Vec::new());
            }
            if self.is_bidi && self.bidi_session_new_id == Some(id) {
                self.bidi_session_new_id = None;
                if val.get("type").and_then(serde_json::Value::as_str) == Some("success") {
                    let preload_id = self.alloc_id();
                    return (
                        true,
                        vec![build_bidi_preload_command(&self.label, preload_id)],
                    );
                }
            }
        }
        if !self.is_bidi {
            if let Some(sid) = extract_attached_page_session(&val) {
                if self.injected_sessions.insert(sid.clone()) {
                    let id1 = self.alloc_id();
                    let id2 = self.alloc_id();
                    return (
                        true,
                        build_cdp_inject_commands(&self.label, Some(&sid), id1, id2).to_vec(),
                    );
                }
            }
        }
        (true, Vec::new())
    }
}

pub(crate) async fn resolve_upstream_ws_path(upstream_port: u16, clean_path: String) -> String {
    if clean_path != "/devtools/browser" && clean_path != "/devtools/browser/" {
        return clean_path;
    }
    if let Ok(res) = http_request(upstream_port, "GET", "/json/version").await {
        if let Some(resolved) = extract_ws_path_from_version(&res.body) {
            return resolved;
        }
    }
    clean_path
}

async fn bridge_ws(client: WebSocket, state: ProxyState, path_and_query: String) {
    let (clean_path, explicit_label) = extract_and_strip_label(&path_and_query);
    let label = explicit_label.unwrap_or_else(|| {
        let n = state.next_client.fetch_add(1, Ordering::Relaxed);
        format!("agent-{n}")
    });
    let is_bidi = clean_path.starts_with("/session");
    let is_direct_page = clean_path.starts_with("/devtools/page/");
    let resolved_path = resolve_upstream_ws_path(state.upstream_port, clean_path).await;
    let upstream_url = format!("ws://127.0.0.1:{}{resolved_path}", state.upstream_port);
    let Ok((upstream, _)) = tokio_tungstenite::connect_async(&upstream_url).await else {
        return;
    };

    let (mut client_tx, mut client_rx) = client.split();
    let (mut up_tx, mut up_rx) = upstream.split();
    let mut inject = WsInjectState::new(label, is_bidi);

    if is_direct_page {
        let id1 = inject.alloc_id();
        let id2 = inject.alloc_id();
        for cmd in build_cdp_inject_commands(&inject.label, None, id1, id2) {
            if up_tx.send(TungMsg::Text(cmd.into())).await.is_err() {
                return;
            }
        }
    }

    loop {
        tokio::select! {
            msg = client_rx.next() => {
                let Some(Ok(frame)) = msg else { break };
                if !handle_client_frame(frame, &state, &mut inject, &mut client_tx, &mut up_tx).await {
                    break;
                }
            }
            msg = up_rx.next() => {
                let Some(Ok(frame)) = msg else { break };
                if !forward_upstream_frame(frame, &mut inject, &mut client_tx, &mut up_tx).await {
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
    inject: &mut WsInjectState,
    client_tx: &mut C,
    up_tx: &mut U,
) -> bool
where
    C: futures_util::Sink<AxumMsg> + Unpin,
    U: futures_util::Sink<TungMsg> + Unpin,
{
    match frame {
        AxumMsg::Text(text) => {
            inject.on_client_text(text.as_str());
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

async fn forward_upstream_frame<C, U>(
    frame: TungMsg,
    inject: &mut WsInjectState,
    client_tx: &mut C,
    up_tx: &mut U,
) -> bool
where
    C: futures_util::Sink<AxumMsg> + Unpin,
    U: futures_util::Sink<TungMsg> + Unpin,
{
    let mapped = match frame {
        TungMsg::Text(text) => {
            let (forward, extra) = inject.on_upstream_text(text.as_str());
            for cmd in extra {
                if up_tx.send(TungMsg::Text(cmd.into())).await.is_err() {
                    return false;
                }
            }
            if !forward {
                return true;
            }
            AxumMsg::Text(text.to_string().into())
        }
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
