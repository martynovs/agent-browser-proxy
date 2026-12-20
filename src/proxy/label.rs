//! Tab label injection script, URL query label extraction, and CDP/`BiDi` synthetic frames.
//!
//! Generates a DOM-safe user script that prefixes `document.title` with `[<label>]`
//! and sets a color-hashed circular SVG favicon, surviving reloads and navigations
//! via CDP `Page.addScriptToEvaluateOnNewDocument` and `WebDriver` `BiDi` `script.addPreloadScript`.

use serde_json::{json, Value};

use crate::proxy::cdp::percent_decode_query;

/// First synthetic JSON-RPC message ID reserved for `abp` internal proxy commands.
pub const SYNTH_ID_BASE: u64 = 900_000_000;

/// Extract and strip any `label=<value>` query parameter from `path_and_query`.
///
/// Returns `(cleaned_path_and_query, Option<label>)`, preserving all other query parameters.
#[must_use]
pub fn extract_and_strip_label(path_and_query: &str) -> (String, Option<String>) {
    let Some((path, query)) = path_and_query.split_once('?') else {
        return (path_and_query.to_string(), None);
    };
    let mut kept = Vec::new();
    let mut label = None;
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some(raw_val) = pair.strip_prefix("label=") {
            let decoded = percent_decode_query(raw_val).trim().to_string();
            if !decoded.is_empty() {
                label = Some(decoded);
            }
        } else {
            kept.push(pair);
        }
    }
    if kept.is_empty() {
        (path.to_string(), label)
    } else {
        (format!("{path}?{}", kept.join("&")), label)
    }
}

/// Render a JavaScript arrow function `() => { ... }` that marks the tab with `[<label>]`
/// and a color-hashed dot favicon, waiting for `DOMContentLoaded` when run at `document_start`.
#[must_use]
pub fn render_label_fn(label: &str) -> String {
    let label_json = serde_json::to_string(label).unwrap_or_else(|_| "\"agent\"".to_string());
    format!(
        "() => {{\
const l = {label_json};\
const p = [\"#22c55e\",\"#3b82f6\",\"#f59e0b\",\"#ec4899\",\"#a855f7\",\"#06b6d4\",\"#ef4444\",\"#84cc16\"];\
let h = 0;\
for (const c of l) h = (h * 31 + c.charCodeAt(0)) >>> 0;\
const svg = `<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 64 64\"><circle cx=\"32\" cy=\"32\" r=\"28\" fill=\"${{p[h % p.length]}}\"/></svg>`;\
const href = \"data:image/svg+xml,\" + encodeURIComponent(svg);\
const pre = `[${{l}}] `;\
const apply = () => {{\
if (!document.head) return;\
document.querySelectorAll(\"link[rel*=icon]\").forEach((e) => e.remove());\
const k = document.createElement(\"link\");\
k.rel = \"icon\";\
k.href = href;\
document.head.appendChild(k);\
const fix = () => {{ if (!document.title.startsWith(pre)) document.title = pre + document.title.replace(/^\\[.*?\\]\\s*/, \"\"); }};\
fix();\
window.__abpTitleObs?.disconnect();\
const el = document.querySelector(\"title\") || document.head.appendChild(document.createElement(\"title\"));\
window.__abpTitleObs = new MutationObserver(fix);\
window.__abpTitleObs.observe(el, {{ childList: true, characterData: true, subtree: true }});\
}};\
if (document.readyState === \"loading\") {{ document.addEventListener(\"DOMContentLoaded\", apply, {{ once: true }}); }} else {{ apply(); }}\
}}"
    )
}

/// Render a self-invoking script suitable for CDP `Page.addScriptToEvaluateOnNewDocument`
/// and `Runtime.evaluate`.
#[must_use]
pub fn render_cdp_label_script(label: &str) -> String {
    format!("({})()", render_label_fn(label))
}

/// Build CDP `Page.addScriptToEvaluateOnNewDocument` and `Runtime.evaluate` JSON commands.
#[must_use]
pub fn build_cdp_inject_commands(
    label: &str,
    session_id: Option<&str>,
    id_preload: u64,
    id_eval: u64,
) -> [String; 2] {
    let source = render_cdp_label_script(label);
    let mut preload = json!({
        "id": id_preload,
        "method": "Page.addScriptToEvaluateOnNewDocument",
        "params": { "source": source },
    });
    let mut eval = json!({
        "id": id_eval,
        "method": "Runtime.evaluate",
        "params": { "expression": source },
    });
    if let Some(sid) = session_id {
        if let Some(obj) = preload.as_object_mut() {
            obj.insert("sessionId".to_string(), Value::String(sid.to_string()));
        }
        if let Some(obj) = eval.as_object_mut() {
            obj.insert("sessionId".to_string(), Value::String(sid.to_string()));
        }
    }
    [preload.to_string(), eval.to_string()]
}

/// Build a `WebDriver` `BiDi` `script.addPreloadScript` JSON command.
#[must_use]
pub fn build_bidi_preload_command(label: &str, id: u64) -> String {
    json!({
        "id": id,
        "method": "script.addPreloadScript",
        "params": { "functionDeclaration": render_label_fn(label) },
    })
    .to_string()
}

/// Extract a page `sessionId` from an upstream CDP `Target.attachedToTarget` event.
#[must_use]
pub fn extract_attached_page_session(msg: &Value) -> Option<String> {
    if msg.get("method").and_then(Value::as_str) == Some("Target.attachedToTarget") {
        let kind = msg
            .pointer("/params/targetInfo/type")
            .and_then(Value::as_str);
        if kind == Some("page") {
            return msg
                .pointer("/params/sessionId")
                .and_then(Value::as_str)
                .map(str::to_string);
        }
    }
    None
}

/// Extract the path from a CDP `/json/version` `webSocketDebuggerUrl` field.
#[must_use]
pub fn extract_ws_path_from_version(version_json: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(version_json).ok()?;
    let ws_url = parsed.get("webSocketDebuggerUrl")?.as_str()?;
    let after_scheme = ws_url
        .strip_prefix("ws://")
        .or_else(|| ws_url.strip_prefix("wss://"))?;
    let slash = after_scheme.find('/')?;
    after_scheme.get(slash..).map(str::to_string)
}
