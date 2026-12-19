//! Desktop Firefox discovery, `user.js` PAC configuration, and argument builders.
//!
//! Launches an isolated per-host Firefox profile with `WebDriver` `BiDi` enabled
//! (`--remote-debugging-port`) and optional split-tunnel PAC + remote DNS
//! preferences for headless VM dev servers and `--map-domain`.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{AbpError, Result};

/// Locate a Firefox executable on the current host.
pub fn find_firefox_bin(
    os: &str,
    firefox_path_env: Option<&str>,
    path_env: Option<&str>,
) -> Result<PathBuf> {
    let candidates = platform_firefox_candidates(os, firefox_path_env);
    find_firefox_in_paths(&candidates, path_env, Path::is_file)
}

/// Search explicit candidate paths and `PATH` directories using `exists` predicate.
pub fn find_firefox_in_paths<F>(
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
            for name in ["firefox", "firefox-esr", "firefox.exe"] {
                let candidate = dir.join(name);
                if exists(&candidate) {
                    return Ok(candidate);
                }
            }
        }
    }
    Err(AbpError::FirefoxNotFound)
}

fn platform_firefox_candidates(os: &str, firefox_path_env: Option<&str>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(env_path) = firefox_path_env.filter(|v| !v.is_empty()) {
        out.push(PathBuf::from(env_path));
    }
    match os {
        "macos" => {
            out.push(PathBuf::from(
                "/Applications/Firefox.app/Contents/MacOS/firefox",
            ));
            out.push(PathBuf::from(
                "/Applications/Firefox Developer Edition.app/Contents/MacOS/firefox",
            ));
        }
        "windows" => {
            out.push(PathBuf::from(
                r"C:\Program Files\Mozilla Firefox\firefox.exe",
            ));
            out.push(PathBuf::from(
                r"C:\Program Files (x86)\Mozilla Firefox\firefox.exe",
            ));
        }
        _ => {}
    }
    out
}

const DEVTOOLS_PREFS: &str = concat!(
    "user_pref(\"devtools.debugger.remote-enabled\", true);\n",
    "user_pref(\"devtools.chrome.enabled\", true);\n",
    "user_pref(\"devtools.debugger.prompt-connection\", false);\n",
);

/// Render `user.js` preferences for an isolated Firefox profile.
pub fn render_firefox_user_js(pac_url: Option<&str>) -> String {
    if let Some(pac) = pac_url {
        format!(
            concat!(
                "{devtools}",
                "user_pref(\"network.proxy.type\", 2);\n",
                "user_pref(\"network.proxy.autoconfig_url\", \"{pac}\");\n",
                "user_pref(\"network.proxy.socks_remote_dns\", true);\n",
                "user_pref(\"network.proxy.allow_hijacking_localhost\", true);\n",
                "user_pref(\"network.proxy.no_proxies_on\", \"\");\n",
            ),
            devtools = DEVTOOLS_PREFS,
            pac = pac
        )
    } else {
        format!("{DEVTOOLS_PREFS}user_pref(\"network.proxy.type\", 0);\n")
    }
}

/// Write `user.js` into `profile_dir` configuring PAC proxy (or direct mode).
pub fn write_firefox_user_js(profile_dir: &Path, pac_url: Option<&str>) -> Result<()> {
    fs::create_dir_all(profile_dir)?;
    fs::write(profile_dir.join("user.js"), render_firefox_user_js(pac_url))?;
    Ok(())
}

/// Build command-line arguments for launching Firefox with an isolated profile,
/// `WebDriver` `BiDi` port, and `DevTools` RDP server port.
pub fn build_firefox_args(
    profile_dir: &Path,
    local_bidi_port: u16,
    local_rdp_port: u16,
    initial_url: Option<&str>,
) -> Vec<String> {
    let mut args = vec![
        "--no-remote".to_string(),
        "--profile".to_string(),
        profile_dir.display().to_string(),
        "--remote-debugging-port".to_string(),
        local_bidi_port.to_string(),
        "--start-debugger-server".to_string(),
        local_rdp_port.to_string(),
    ];
    if let Some(url) = initial_url {
        args.push(url.to_string());
    }
    args
}
