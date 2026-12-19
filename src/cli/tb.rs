//! `terminal-browser` launch, tab creation shim, CDP proxy, and SSH reverse tunnel.
//!
//! Spawns `terminal-browser open`, discovers the new instance's Electron CDP port,
//! starts the local `Target.createTarget` proxy, and reverse-tunnels it to the host.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::process::Command;

use crate::browser::{build_ssh_tb_args, build_tb_args, parse_page_targets, BrowserInfo};
use crate::cli::run::{wait_or_ctrl_c, RealRuntime, Runtime};
use crate::cli::CliArgs;
use crate::error::{AbpError, Result};
use crate::net::{http_request, is_port_in_use};
use crate::proxy::{start_proxy, CdpTarget, TabCreator};
use crate::state::{remove_state, write_state, HostState};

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

/// Launch a `terminal-browser` session with background CDP proxy and SSH reverse tunnel.
pub(crate) async fn launch_tb_real(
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
        remove_state(&target_clone, remote_port, &dir_clone);
    });

    let code = wait_or_ctrl_c(&mut tb).await;
    let _sent = stop_tx.send(()).is_ok();
    drop(bg.await);
    remove_state(&args.target, args.port, &state_dir);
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
