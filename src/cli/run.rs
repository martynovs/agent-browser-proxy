//! Top-level orchestration for `abp <ssh-host|local> [url]`.
//!
//! Uses [`Runtime`] and configurable binary paths on [`RealRuntime`] so both
//! unit tests and fake-binary lifecycle tests cover every code path cleanly.

use std::collections::HashSet;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::process::Command;

use crate::browser::{
    build_chrome_args, build_ssh_chrome_args, build_ssh_tb_args, build_tb_args, find_chrome_bin,
    parse_browsers_json, parse_page_targets, BrowserInfo,
};
use crate::cli::{BrowserMode, CliArgs};
use crate::error::{AbpError, Result};
use crate::net::{
    get_free_port, http_request, is_port_in_use, percent_encode_query, wait_for_port,
};
use crate::proxy::{start_proxy, CdpTarget, TabCreator};
use crate::state::{
    is_pid_alive, read_live_state, remove_state, resolve_state_dir, sanitize_host, write_state,
    HostState,
};

/// Abstraction over OS process spawning and state directory lookup.
pub trait Runtime: Send + Sync {
    /// Directory where per-host state files and Chrome profiles live.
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
    /// Reuse an existing `terminal-browser` instance (open optional URL, focus Rex tab).
    fn reuse_tb(&self, state: &HostState, url: Option<&str>) -> String;
    /// Launch a fresh Chrome session for `args`.
    fn launch_chrome<'a>(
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
    let dir = rt.state_dir();
    let existing = read_live_state(
        &args.target,
        &dir,
        |key| rt.list_tb_browsers().iter().any(|b| b.key == key),
        |pid| rt.pid_alive(pid),
    );

    if let Some(state) = existing {
        let msg = if state.browser == "chrome" {
            rt.reuse_chrome(&state, args.url.as_deref()).await
        } else {
            rt.reuse_tb(&state, args.url.as_deref())
        };
        println!("{msg}");
        return Ok(0);
    }

    match args.browser {
        BrowserMode::Chrome => rt.launch_chrome(args).await,
        BrowserMode::Tb => rt.launch_tb(args).await,
    }
}

/// Production [`Runtime`] backed by OS executables (`ssh`, Chrome, `terminal-browser`).
#[derive(Debug, Clone)]
pub struct RealRuntime {
    /// Executable used for SSH tunnels (default: `"ssh"`).
    pub ssh_bin: PathBuf,
    /// Executable used for `terminal-browser` (default: `"terminal-browser"`).
    pub tb_bin: PathBuf,
    /// Executable used for `rex` window focus (default: `"rex"`).
    pub rex_bin: PathBuf,
    /// Optional executable used to focus Chrome on reuse (default: `"open"` on macOS).
    pub focus_chrome_bin: Option<PathBuf>,
    /// Optional explicit Chrome executable path (skips auto-discovery when set).
    pub chrome_bin: Option<PathBuf>,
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
            focus_chrome_bin: cfg!(target_os = "macos").then(|| PathBuf::from("open")),
            chrome_bin: None,
            state_dir_override: None,
            poll_timeout: Duration::from_secs(15),
        }
    }
}

impl RealRuntime {
    fn home_dir() -> PathBuf {
        std::env::var_os("HOME").map_or_else(
            || std::env::var_os("USERPROFILE").map_or_else(|| PathBuf::from("."), PathBuf::from),
            PathBuf::from,
        )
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
            if let Some(ref open_bin) = self.focus_chrome_bin {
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
        Box::pin(async move { launch_chrome_real(&rt, args).await })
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

/// Create a new tab via `<tb_bin> new-tab` and poll `/json/list` until it appears.
pub async fn create_tb_tab(
    tb_bin: &Path,
    upstream_port: u16,
    browser_key: &str,
    url: &str,
    timeout: Duration,
) -> Result<CdpTarget> {
    let before_res = http_request(upstream_port, "GET", "/json/list").await?;
    let before: HashSet<String> = parse_page_targets(&before_res.body)?
        .into_iter()
        .map(|t| t.id)
        .collect();
    let target_url = if url.is_empty() { "about:blank" } else { url };

    let out = Command::new(tb_bin)
        .args(["new-tab", "--browser", browser_key, target_url])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .await?;
    if !out.status.success() {
        return Err(AbpError::CommandFailed {
            cmd: "terminal-browser new-tab".to_string(),
            detail: String::from_utf8_lossy(&out.stderr).trim().to_string(),
        });
    }

    let start = Instant::now();
    while start.elapsed() < timeout {
        let after_res = http_request(upstream_port, "GET", "/json/list").await?;
        if let Some(created) = parse_page_targets(&after_res.body)?
            .into_iter()
            .find(|t| !before.contains(&t.id))
        {
            return Ok(created);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err(AbpError::Timeout(
        "new terminal-browser tab in CDP /json/list".to_string(),
    ))
}

async fn launch_chrome_real(rt: &RealRuntime, args: &CliArgs) -> Result<i32> {
    let state_dir = rt.state_dir();
    let is_local = args.target == "local";
    if is_local && is_port_in_use(args.port).await {
        return Err(AbpError::PortInUse(args.port));
    }
    let socks_port = if is_local {
        None
    } else {
        Some(get_free_port()?)
    };
    let local_cdp_port = if is_local {
        args.port
    } else {
        get_free_port()?
    };
    let profile_dir = state_dir.join(format!("chrome-{}", sanitize_host(&args.target)));
    std::fs::create_dir_all(&profile_dir)?;

    let mut tunnel = if let Some(socks) = socks_port {
        let ssh_args = build_ssh_chrome_args(&args.target, socks, args.port, local_cdp_port);
        Some(
            Command::new(&rt.ssh_bin)
                .args(&ssh_args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::inherit())
                .spawn()?,
        )
    } else {
        None
    };

    if let Some(socks) = socks_port {
        if let Err(err) = wait_for_port(socks, rt.poll_timeout).await {
            if let Some(mut child) = tunnel {
                drop(child.kill().await);
            }
            return Err(err);
        }
    }

    let chrome_bin = match rt.chrome_bin {
        Some(ref bin) => bin.clone(),
        None => find_chrome_bin(
            std::env::consts::OS,
            std::env::var("CHROME_PATH").ok().as_deref(),
            std::env::var("PATH").ok().as_deref(),
        )?,
    };
    let chrome_args = build_chrome_args(
        &profile_dir,
        local_cdp_port,
        socks_port,
        args.url.as_deref(),
    );
    let mut chrome = Command::new(&chrome_bin)
        .args(&chrome_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;

    write_state(
        &HostState {
            pid: std::process::id(),
            host: args.target.clone(),
            browser: "chrome".to_string(),
            local_port: local_cdp_port,
            remote_port: args.port,
            socks_port,
            browser_key: None,
            cdp_port: local_cdp_port,
            rex_window_id: None,
        },
        &state_dir,
    )?;

    if let Some(socks) = socks_port {
        println!(
            "abp: chrome open for {} (remote cdp {}, local {}, socks {})",
            args.target, args.port, local_cdp_port, socks
        );
    } else {
        println!("abp: chrome open locally (cdp {local_cdp_port})");
    }

    let code = wait_or_ctrl_c(&mut chrome).await;
    if let Some(ref mut child) = tunnel {
        drop(child.kill().await);
    }
    remove_state(&args.target, &state_dir);
    Ok(code)
}

async fn launch_tb_real(
    rt: &RealRuntime,
    args: &CliArgs,
    before_keys: HashSet<String>,
) -> Result<i32> {
    let state_dir = rt.state_dir();
    let is_local = args.target == "local";
    if is_local && is_port_in_use(args.port).await {
        return Err(AbpError::PortInUse(args.port));
    }

    let tb_args = build_tb_args(&args.target, args.url.as_deref());
    let mut tb = Command::new(&rt.tb_bin).args(&tb_args).spawn()?;

    let rt_bg = rt.clone();
    let target_clone = args.target.clone();
    let remote_port = args.port;
    let dir_clone = state_dir.clone();

    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
    let bg = tokio::spawn(async move {
        let Some(info) = wait_for_new_tb(&rt_bg, &before_keys, &mut stop_rx).await else {
            return;
        };
        let creator = make_tb_tab_creator(
            rt_bg.tb_bin.clone(),
            info.cdp_port,
            info.key.clone(),
            rt_bg.poll_timeout,
        );
        let bind_port = if is_local { remote_port } else { 0 };
        let Ok(mut proxy) = start_proxy(bind_port, info.cdp_port, creator).await else {
            return;
        };
        let mut tunnel = if is_local {
            None
        } else {
            let ssh_args = build_ssh_tb_args(&target_clone, remote_port, proxy.port);
            Command::new(&rt_bg.ssh_bin)
                .args(&ssh_args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok()
        };

        drop(write_state(
            &HostState {
                pid: std::process::id(),
                host: target_clone.clone(),
                browser: "tb".to_string(),
                local_port: proxy.port,
                remote_port,
                socks_port: None,
                browser_key: Some(info.key),
                cdp_port: info.cdp_port,
                rex_window_id: info.pane.and_then(|p| p.tab),
            },
            &dir_clone,
        ));

        drop(stop_rx.await);
        if let Some(ref mut child) = tunnel {
            drop(child.kill().await);
        }
        proxy.stop();
        remove_state(&target_clone, &dir_clone);
    });

    let code = wait_or_ctrl_c(&mut tb).await;
    let _sent = stop_tx.send(()).is_ok();
    drop(bg.await);
    remove_state(&args.target, &state_dir);
    Ok(code)
}

pub(crate) fn make_tb_tab_creator(
    tb_bin: PathBuf,
    upstream_port: u16,
    browser_key: String,
    timeout: Duration,
) -> TabCreator {
    Arc::new(move |url: String| {
        let bin = tb_bin.clone();
        let key = browser_key.clone();
        Box::pin(async move { create_tb_tab(&bin, upstream_port, &key, &url, timeout).await })
    })
}

async fn wait_for_new_tb(
    rt: &RealRuntime,
    before_keys: &HashSet<String>,
    stop_rx: &mut tokio::sync::oneshot::Receiver<()>,
) -> Option<BrowserInfo> {
    let start = Instant::now();
    while start.elapsed() < rt.poll_timeout {
        if let Some(found) = rt
            .list_tb_browsers()
            .into_iter()
            .find(|b| !before_keys.contains(&b.key))
        {
            return Some(found);
        }
        tokio::select! {
            _ = &mut *stop_rx => return None,
            () = tokio::time::sleep(Duration::from_millis(25)) => {}
        }
    }
    None
}

async fn wait_or_ctrl_c(child: &mut tokio::process::Child) -> i32 {
    tokio::select! {
        status = child.wait() => status.ok().and_then(|s| s.code()).unwrap_or(0),
        _ = tokio::signal::ctrl_c() => { drop(child.kill().await); 130 }
    }
}
