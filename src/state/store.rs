//! OS-independent state directory resolution and per-host session state files.
//!
//! Tracks active `abp` instances so re-running `abp <target>` focuses the
//! existing browser window and opens new tabs instead of spawning duplicates.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::Result;

/// Persisted metadata for a running `abp` session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostState {
    /// Process ID of the owning `abp` process.
    pub pid: u32,
    /// Target SSH host or `"local"`.
    pub host: String,
    /// Backend identifier (`"tb"`, `"chrome"`, or `"firefox"`).
    pub browser: String,
    /// Local CDP / `BiDi` port on the workstation.
    pub local_port: u16,
    /// CDP / `BiDi` port exposed on the target host (or locally for `"local"`).
    pub remote_port: u16,
    /// Optional local SOCKS5 port for remote desktop browser tunneling.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub socks_port: Option<u16>,
    /// Optional `terminal-browser` instance key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub browser_key: Option<String>,
    /// Upstream browser CDP / `BiDi` port.
    pub cdp_port: u16,
    /// Optional Rex window ID holding the terminal browser pane.
    pub rex_window_id: Option<String>,
}

/// Sanitize a host name for safe use in file and directory names.
pub fn sanitize_host(host: &str) -> String {
    host.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Resolve the OS-appropriate directory for `abp` state and browser profiles.
pub fn resolve_state_dir(
    os: &str,
    xdg_state_home: Option<&str>,
    local_app_data: Option<&str>,
    home: &Path,
) -> PathBuf {
    if let Some(xdg) = xdg_state_home.filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("abp");
    }
    if os == "windows" {
        let base = local_app_data
            .filter(|v| !v.is_empty())
            .map_or_else(|| home.join("AppData").join("Local"), PathBuf::from);
        return base.join("abp");
    }
    home.join(".local").join("state").join("abp")
}

/// Compute the state file path for `(host, remote_port)` inside `state_dir`.
pub fn state_path(host: &str, remote_port: u16, state_dir: &Path) -> PathBuf {
    state_dir.join(format!("{}-{remote_port}.json", sanitize_host(host)))
}

/// Check whether `pid` currently refers to a live process.
pub fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Persist `state` to disk under `state_dir`.
pub fn write_state(state: &HostState, state_dir: &Path) -> Result<()> {
    fs::create_dir_all(state_dir)?;
    let json = serde_json::to_string_pretty(state)?;
    fs::write(
        state_path(&state.host, state.remote_port, state_dir),
        format!("{json}\n"),
    )?;
    Ok(())
}

/// Remove the state file for `(host, remote_port)`, ignoring missing files.
pub fn remove_state(host: &str, remote_port: u16, state_dir: &Path) {
    drop(fs::remove_file(state_path(host, remote_port, state_dir)));
}

/// Read the state file for `(host, remote_port)`, removing and returning `None` if stale or corrupt.
pub fn read_live_state<F, P>(
    host: &str,
    remote_port: u16,
    state_dir: &Path,
    has_browser_key: F,
    pid_alive: P,
) -> Option<HostState>
where
    F: FnOnce(&str) -> bool,
    P: FnOnce(u32) -> bool,
{
    let file = state_path(host, remote_port, state_dir);
    let raw = fs::read_to_string(&file).ok()?;
    let Ok(state) = serde_json::from_str::<HostState>(&raw) else {
        drop(fs::remove_file(&file));
        return None;
    };
    if !pid_alive(state.pid) {
        drop(fs::remove_file(&file));
        return None;
    }
    if state.browser == "tb" {
        let live = state.browser_key.as_deref().is_some_and(has_browser_key);
        if !live {
            drop(fs::remove_file(&file));
            return None;
        }
    }
    Some(state)
}
