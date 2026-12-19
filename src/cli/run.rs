//! Top-level orchestration for `abp <ssh-host|local> [url]`.
//!
//! Defines the [`Runtime`] trait, flag validation, and [`RealRuntime`],
//! delegating browser launch lifecycles to `cli::desktop` and `cli::tb`.

use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::time::Duration;

use crate::browser::{parse_browsers_json, BrowserInfo};
use crate::cli::desktop::launch_desktop_real;
use crate::cli::tb::launch_tb_real;
use crate::cli::{BrowserMode, CliArgs};
use crate::error::{AbpError, Result};
use crate::net::{http_request, percent_encode_query};
use crate::state::{is_pid_alive, read_live_state, resolve_state_dir, HostState};

/// Abstraction over OS process spawning and state directory lookup.
pub trait Runtime: Send + Sync {
    /// Directory where per-host state files and browser profiles live.
    fn state_dir(&self) -> PathBuf;
    /// Check whether a process ID is currently alive.
    fn pid_alive(&self, pid: u32) -> bool;
    /// Return all running `terminal-browser` instances.
    fn list_tb_browsers(&self) -> Vec<BrowserInfo>;
    /// Reuse an existing Chrome instance (open optional URL, focus app).
    fn reuse_chrome<'a>(
        &'a self,
        state: &'a HostState,
        url: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>>;
    /// Reuse an existing Firefox instance (focus app).
    fn reuse_firefox(&self, state: &HostState) -> String;
    /// Reuse an existing `terminal-browser` instance (open optional URL, focus Rex tab).
    fn reuse_tb(&self, state: &HostState, url: Option<&str>) -> String;
    /// Launch a fresh Chrome session for `args`.
    fn launch_chrome<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>>;
    /// Launch a fresh Firefox session for `args`.
    fn launch_firefox<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>>;
    /// Launch a fresh `terminal-browser` session for `args`.
    fn launch_tb<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>>;
}

/// Dispatch `args` using `rt`, returning the process exit code.
pub async fn run_with_runtime(args: &CliArgs, rt: &dyn Runtime) -> Result<i32> {
    validate_args(args)?;
    let dir = rt.state_dir();
    let existing = read_live_state(
        &args.target,
        args.port,
        &dir,
        |key| rt.list_tb_browsers().iter().any(|b| b.key == key),
        |pid| rt.pid_alive(pid),
    );

    if let Some(state) = existing {
        let msg = match state.browser.as_str() {
            "chrome" => rt.reuse_chrome(&state, args.url.as_deref()).await,
            "firefox" => rt.reuse_firefox(&state),
            _ => rt.reuse_tb(&state, args.url.as_deref()),
        };
        println!("{msg}");
        return Ok(0);
    }

    match args.browser {
        BrowserMode::Chrome => rt.launch_chrome(args).await,
        BrowserMode::Firefox => rt.launch_firefox(args).await,
        BrowserMode::Tb => rt.launch_tb(args).await,
    }
}

fn validate_args(args: &CliArgs) -> Result<()> {
    if args.browser == BrowserMode::Tb
        && (!args.proxy_domains.is_empty() || !args.map_domains.is_empty())
    {
        return Err(AbpError::UnsupportedFlag(
            "--proxy-domain and --map-domain require --browser chrome or --browser firefox"
                .to_string(),
        ));
    }
    if args.target == "local" && !args.proxy_domains.is_empty() {
        return Err(AbpError::UnsupportedFlag(
            "--proxy-domain only applies to remote SSH hosts (use --map-domain for local)"
                .to_string(),
        ));
    }
    Ok(())
}

/// Production [`Runtime`] backed by OS executables (`ssh`, Chrome, Firefox, `terminal-browser`).
#[derive(Debug, Clone)]
pub struct RealRuntime {
    /// Executable used for SSH tunnels (default: `"ssh"`).
    pub ssh_bin: PathBuf,
    /// Executable used for `terminal-browser` (default: `"terminal-browser"`).
    pub tb_bin: PathBuf,
    /// Executable used for `rex` window focus (default: `"rex"`).
    pub rex_bin: PathBuf,
    /// Optional executable used to focus desktop browsers on reuse (default: `"open"` on macOS).
    pub focus_app_bin: Option<PathBuf>,
    /// Optional explicit Chrome executable path (skips auto-discovery when set).
    pub chrome_bin: Option<PathBuf>,
    /// Optional explicit Firefox executable path (skips auto-discovery when set).
    pub firefox_bin: Option<PathBuf>,
    /// Optional explicit state directory (skips OS resolution when set).
    pub state_dir_override: Option<PathBuf>,
    /// Timeout when waiting for a new `terminal-browser` instance or tab.
    pub poll_timeout: Duration,
}

impl Default for RealRuntime {
    fn default() -> Self {
        Self {
            ssh_bin: PathBuf::from("ssh"),
            tb_bin: PathBuf::from("terminal-browser"),
            rex_bin: PathBuf::from("rex"),
            focus_app_bin: cfg!(target_os = "macos").then(|| PathBuf::from("open")),
            chrome_bin: None,
            firefox_bin: None,
            state_dir_override: None,
            poll_timeout: Duration::from_secs(15),
        }
    }
}

impl RealRuntime {
    fn home_dir() -> PathBuf {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
        home.map_or_else(|| PathBuf::from("."), PathBuf::from)
    }
}

impl Runtime for RealRuntime {
    fn state_dir(&self) -> PathBuf {
        if let Some(ref dir) = self.state_dir_override {
            return dir.clone();
        }
        resolve_state_dir(
            std::env::consts::OS,
            std::env::var("XDG_STATE_HOME").ok().as_deref(),
            std::env::var("LOCALAPPDATA").ok().as_deref(),
            &Self::home_dir(),
        )
    }

    fn pid_alive(&self, pid: u32) -> bool {
        is_pid_alive(pid)
    }

    fn list_tb_browsers(&self) -> Vec<BrowserInfo> {
        let output = std::process::Command::new(&self.tb_bin)
            .args(["ls", "--all", "--json"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .output();
        match output {
            Ok(out) => parse_browsers_json(&String::from_utf8_lossy(&out.stdout)),
            Err(_) => Vec::new(),
        }
    }

    fn reuse_chrome<'a>(
        &'a self,
        state: &'a HostState,
        url: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        Box::pin(async move {
            if let Some(target_url) = url {
                let path = format!("/json/new?{}", percent_encode_query(target_url));
                drop(http_request(state.local_port, "PUT", &path).await);
            }
            if let Some(ref open_bin) = self.focus_app_bin {
                drop(
                    std::process::Command::new(open_bin)
                        .args(["-a", "Google Chrome"])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status(),
                );
            }
            format!(
                "abp: already open for {} (chrome, remote cdp {}, local {})",
                state.host, state.remote_port, state.local_port
            )
        })
    }

    fn reuse_firefox(&self, state: &HostState) -> String {
        if let Some(ref open_bin) = self.focus_app_bin {
            drop(
                std::process::Command::new(open_bin)
                    .args(["-a", "Firefox"])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status(),
            );
        }
        format!(
            "abp: already open for {} (firefox, remote bidi {}, local {})",
            state.host, state.remote_port, state.local_port
        )
    }

    fn reuse_tb(&self, state: &HostState, url: Option<&str>) -> String {
        if let (Some(target_url), Some(key)) = (url, state.browser_key.as_deref()) {
            drop(
                std::process::Command::new(&self.tb_bin)
                    .args(["new-tab", "--browser", key, target_url])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::inherit())
                    .status(),
            );
        }
        if let Some(win) = state.rex_window_id.as_deref() {
            drop(
                std::process::Command::new(&self.rex_bin)
                    .args(["window", "focus", win])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status(),
            );
        }
        format!(
            "abp: already open for {} (remote cdp {}, local {}, browser {})",
            state.host,
            state.remote_port,
            state.local_port,
            state.browser_key.as_deref().unwrap_or("unknown")
        )
    }

    fn launch_chrome<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>> {
        let rt = self.clone();
        Box::pin(async move { launch_desktop_real(&rt, args, false).await })
    }

    fn launch_firefox<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>> {
        let rt = self.clone();
        Box::pin(async move { launch_desktop_real(&rt, args, true).await })
    }

    fn launch_tb<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>> {
        let rt = self.clone();
        let before: HashSet<String> = self.list_tb_browsers().into_iter().map(|b| b.key).collect();
        Box::pin(async move { launch_tb_real(&rt, args, before).await })
    }
}

pub(crate) async fn wait_or_ctrl_c(child: &mut tokio::process::Child) -> i32 {
    tokio::select! {
        status = child.wait() => status.ok().and_then(|s| s.code()).unwrap_or(0),
        _ = tokio::signal::ctrl_c() => { drop(child.kill().await); 130 }
    }
}
