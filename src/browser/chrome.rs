//! Desktop Chrome / Chromium discovery and argument construction.
//!
//! Launches an isolated per-host Chrome profile with loopback CDP enabled and
//! optional split-tunnel PAC routing for headless VM dev servers.

use std::path::{Path, PathBuf};

use crate::error::{AbpError, Result};

/// Locate a Chrome or Chromium binary on the current host.
pub fn find_chrome_bin(
    os: &str,
    chrome_path_env: Option<&str>,
    path_env: Option<&str>,
) -> Result<PathBuf> {
    let candidates = platform_chrome_candidates(os, chrome_path_env);
    find_chrome_in_paths(&candidates, path_env, Path::is_file)
}

/// Search explicit candidate paths and `PATH` directories using `exists` predicate.
pub fn find_chrome_in_paths<F>(
    candidates: &[PathBuf],
    path_env: Option<&str>,
    exists: F,
) -> Result<PathBuf>
where
    F: Fn(&Path) -> bool,
{
    for candidate in candidates {
        if exists(candidate) {
            return Ok(candidate.clone());
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            for name in [
                "google-chrome",
                "google-chrome-stable",
                "chromium",
                "chromium-browser",
                "brave-browser",
                "chrome",
                "chrome.exe",
            ] {
                let candidate = dir.join(name);
                if exists(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    Err(AbpError::ChromeNotFound)
}

fn platform_chrome_candidates(os: &str, chrome_path_env: Option<&str>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(env_path) = chrome_path_env.filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(env_path));
    }
    match os {
        "macos" => {
            out.push(PathBuf::from(
                "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            ));
            out.push(PathBuf::from(
                "/Applications/Chromium.app/Contents/MacOS/Chromium",
            ));
            out.push(PathBuf::from(
                "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
            ));
        }
        "windows" => {
            out.push(PathBuf::from(
                r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            ));
            out.push(PathBuf::from(
                r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
            ));
        }
        _ => {}
    }
    out
}

/// Build command-line arguments for launching Chrome with an isolated profile.
pub fn build_chrome_args(
    profile_dir: &Path,
    local_cdp_port: u16,
    pac_url: Option<&str>,
    initial_url: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        format!("--user-data-dir={}", profile_dir.display()),
        "--remote-debugging-address=127.0.0.1".to_string(),
        format!("--remote-debugging-port={local_cdp_port}"),
    ];
    if let Some(pac) = pac_url {
        args.push(format!("--proxy-pac-url={pac}"));
        args.push("--proxy-bypass-list=<-loopback>".to_string());
    }
    args.push("--no-first-run".to_string());
    args.push("--no-default-browser-check".to_string());
    if let Some(url) = initial_url {
        args.push(url.to_string());
    }
    args
}

/// Build `ssh` arguments for the combined SOCKS5 (`-D`) and reverse CDP (`-R`) tunnel,
/// plus an optional extra `(remote_port, local_port)` reverse forward (used for Firefox RDP).
pub fn build_ssh_chrome_args(
    ssh_host: &str,
    socks_port: u16,
    remote_port: u16,
    local_cdp_port: u16,
    extra_forward: Option<(u16, u16)>,
) -> Vec<String> {
    let mut args = vec![
        "-NT".to_string(),
        "-o".to_string(),
        "ControlMaster=no".to_string(),
        "-o".to_string(),
        "ControlPath=none".to_string(),
        "-o".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
        "-o".to_string(),
        "ServerAliveInterval=30".to_string(),
        "-D".to_string(),
        format!("127.0.0.1:{socks_port}"),
        "-R".to_string(),
        format!("127.0.0.1:{remote_port}:127.0.0.1:{local_cdp_port}"),
    ];
    if let Some((r_port, l_port)) = extra_forward {
        args.push("-R".to_string());
        args.push(format!("127.0.0.1:{r_port}:127.0.0.1:{l_port}"));
    }
    args.push(ssh_host.to_string());
    args
}
