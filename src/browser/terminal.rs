//! `terminal-browser` discovery, JSON parsing, and SSH/CLI argument builders.
//!
//! Strips any leading Kitty graphics probe escape sequence before parsing
//! `terminal-browser ls --all --json` output.

use serde::Deserialize;

use crate::error::Result;
use crate::proxy::CdpTarget;

/// Rex pane/window metadata reported by `terminal-browser ls --all --json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct BrowserPane {
    /// Rex window (tab) ID.
    pub tab: Option<String>,
    /// Rex block (pane) ID.
    pub pane: Option<String>,
}

/// Running `terminal-browser` instance metadata.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserInfo {
    /// Unique `terminal-browser` instance key (e.g. `"76152-1"`).
    pub key: String,
    /// Electron upstream CDP port.
    pub cdp_port: u16,
    /// Optional Rex pane metadata.
    pub pane: Option<BrowserPane>,
}

#[derive(Deserialize)]
struct BrowserListPayload {
    #[serde(default)]
    browsers: Vec<BrowserInfo>,
}

/// Parse `terminal-browser ls --all --json` output, skipping any leading non-JSON escape text.
pub fn parse_browsers_json(raw: &str) -> Vec<BrowserInfo> {
    raw.find('{')
        .and_then(|start| raw.get(start..))
        .and_then(|slice| serde_json::from_str::<BrowserListPayload>(slice).ok())
        .map_or_default(|p| p.browsers)
}

/// Parse a CDP `/json/list` response body and return only `"page"` targets.
pub fn parse_page_targets(raw: &str) -> Result<Vec<CdpTarget>> {
    let targets: Vec<CdpTarget> = serde_json::from_str(raw)?;
    Ok(targets.into_iter().filter(|t| t.kind == "page").collect())
}

/// Build arguments for `terminal-browser open`.
pub fn build_tb_args(target: &str, initial_url: Option<&str>) -> Vec<String> {
    let mut args = vec!["open".to_string()];
    if target != "local" {
        args.push("--ssh".to_string());
        args.push(target.to_string());
    }
    if let Some(url) = initial_url {
        args.push(url.to_string());
    }
    args
}

/// Build `ssh` arguments for reverse-tunneling the local CDP proxy to `<host>:<remote_port>`.
pub fn build_ssh_tb_args(ssh_host: &str, remote_port: u16, local_port: u16) -> Vec<String> {
    vec![
        "-NT".to_string(),
        "-o".to_string(),
        "ControlMaster=no".to_string(),
        "-o".to_string(),
        "ControlPath=none".to_string(),
        "-o".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=30".to_string(),
        "-R".to_string(),
        format!("127.0.0.1:{remote_port}:127.0.0.1:{local_port}"),
        ssh_host.to_string(),
    ]
}
