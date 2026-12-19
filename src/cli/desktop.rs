//! Desktop browser (Chrome and Firefox) launch, split-tunnel proxy, and cleanup.
//!
//! Coordinates SSH SOCKS5/reverse tunnels, optional local SOCKS5 domain-mapping
//! shims, PAC generation, isolated browser profiles, and child process cleanup.

use std::path::{Path, PathBuf};
use std::process::Stdio;

use tokio::process::Command;

use crate::browser::{
    build_chrome_args, build_firefox_args, build_ssh_chrome_args, find_chrome_bin,
    find_firefox_bin, write_firefox_user_js,
};
use crate::cli::run::{wait_or_ctrl_c, RealRuntime, Runtime};
use crate::cli::CliArgs;
use crate::error::{AbpError, Result};
use crate::net::{get_free_port, is_port_in_use, wait_for_port};
use crate::proxy::{
    build_pac_data_url, effective_proxy_patterns, start_host_rewrite_proxy, start_socks_shim,
    SocksHandle, SocksUpstream,
};
use crate::state::{remove_state, sanitize_host, write_state, HostState};

/// Launch a desktop Chrome or Firefox session and block until it exits or receives Ctrl-C.
pub(crate) async fn launch_desktop_real(
    rt: &RealRuntime,
    args: &CliArgs,
    is_firefox: bool,
) -> Result<i32> {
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
    let local_port = if is_local {
        args.port
    } else {
        get_free_port()?
    };
    let kind = if is_firefox { "firefox" } else { "chrome" };
    let bin = resolve_desktop_bin(rt, is_firefox)?;
    let profile_dir = state_dir.join(format!(
        "{kind}-{}-{}",
        sanitize_host(&args.target),
        args.port
    ));

    let local_rdp_port = allocate_firefox_rdp(is_firefox, is_local).await?;
    let extra_forward = local_rdp_port.map(|l_rdp| (firefox_remote_rdp_port(args.port), l_rdp));

    let mut bidi_proxy = if is_firefox && !is_local {
        Some(start_host_rewrite_proxy(0, local_port).await?)
    } else {
        None
    };
    let tunnel_target_port = bidi_proxy.as_ref().map_or(local_port, |p| p.port);
    let mut tunnel =
        spawn_ssh_tunnel(rt, args, socks_port, tunnel_target_port, extra_forward).await?;

    let (pac_url, mut shim) = setup_desktop_proxy(args, socks_port).await?;
    if is_firefox {
        write_firefox_user_js(&profile_dir, pac_url.as_deref())?;
    } else {
        std::fs::create_dir_all(&profile_dir)?;
    }

    let launch_args = build_desktop_args(
        is_firefox,
        &profile_dir,
        local_port,
        local_rdp_port,
        pac_url.as_deref(),
        args.url.as_deref(),
    );
    let mut browser = match Command::new(&bin)
        .args(&launch_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            kill_child(&mut tunnel).await;
            return Err(err.into());
        }
    };

    write_state(
        &HostState {
            pid: std::process::id(),
            host: args.target.clone(),
            browser: kind.to_string(),
            local_port,
            remote_port: args.port,
            socks_port,
            browser_key: None,
            cdp_port: local_port,
            rex_window_id: None,
        },
        &state_dir,
    )?;

    if let Some(socks) = socks_port {
        println!(
            "abp: {kind} open for {} (remote port {}, local {}, socks {})",
            args.target, args.port, local_port, socks
        );
    } else {
        println!("abp: {kind} open locally (port {local_port})");
    }

    let code = wait_or_ctrl_c(&mut browser).await;
    if let Some(ref mut handle) = shim {
        handle.stop();
    }
    if let Some(ref mut proxy) = bidi_proxy {
        proxy.stop();
    }
    kill_child(&mut tunnel).await;
    remove_state(&args.target, args.port, &state_dir);
    Ok(code)
}

pub(crate) async fn allocate_firefox_rdp(is_firefox: bool, is_local: bool) -> Result<Option<u16>> {
    if !is_firefox {
        return Ok(None);
    }
    if is_local && !is_port_in_use(6000).await {
        return Ok(Some(6000));
    }
    Ok(Some(get_free_port()?))
}

fn firefox_remote_rdp_port(remote_bidi_port: u16) -> u16 {
    6000u16.saturating_add(remote_bidi_port.abs_diff(9222))
}

async fn spawn_ssh_tunnel(
    rt: &RealRuntime,
    args: &CliArgs,
    socks_port: Option<u16>,
    tunnel_target_port: u16,
    extra_forward: Option<(u16, u16)>,
) -> Result<Option<tokio::process::Child>> {
    let Some(socks) = socks_port else {
        return Ok(None);
    };
    let ssh_args = build_ssh_chrome_args(
        &args.target,
        socks,
        args.port,
        tunnel_target_port,
        extra_forward,
    );
    let mut child = Command::new(&rt.ssh_bin)
        .args(&ssh_args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()?;
    if let Err(err) = wait_for_port(socks, rt.poll_timeout).await {
        drop(child.kill().await);
        return Err(err);
    }
    Ok(Some(child))
}

async fn kill_child(child: &mut Option<tokio::process::Child>) {
    if let Some(ref mut c) = *child {
        drop(c.kill().await);
    }
}

async fn setup_desktop_proxy(
    args: &CliArgs,
    ssh_socks: Option<u16>,
) -> Result<(Option<String>, Option<SocksHandle>)> {
    let is_remote = ssh_socks.is_some();
    let patterns = effective_proxy_patterns(is_remote, &args.proxy_domains, &args.map_domains);
    if patterns.is_empty() {
        return Ok((None, None));
    }
    let (browser_socks, shim) = if args.map_domains.is_empty() {
        (ssh_socks.unwrap_or(0), None)
    } else {
        let upstream = ssh_socks.map_or(SocksUpstream::DirectLoopback, SocksUpstream::Socks5);
        let handle = start_socks_shim(0, upstream, args.map_domains.clone()).await?;
        let port = handle.port;
        (port, Some(handle))
    };
    Ok((Some(build_pac_data_url(browser_socks, &patterns)), shim))
}

pub(crate) fn resolve_desktop_bin(rt: &RealRuntime, is_firefox: bool) -> Result<PathBuf> {
    if is_firefox {
        match rt.firefox_bin {
            Some(ref b) => Ok(b.clone()),
            None => find_firefox_bin(
                std::env::consts::OS,
                std::env::var("FIREFOX_PATH").ok().as_deref(),
                std::env::var("PATH").ok().as_deref(),
            ),
        }
    } else {
        match rt.chrome_bin {
            Some(ref b) => Ok(b.clone()),
            None => find_chrome_bin(
                std::env::consts::OS,
                std::env::var("CHROME_PATH").ok().as_deref(),
                std::env::var("PATH").ok().as_deref(),
            ),
        }
    }
}

fn build_desktop_args(
    is_firefox: bool,
    profile_dir: &Path,
    local_port: u16,
    local_rdp_port: Option<u16>,
    pac_url: Option<&str>,
    initial_url: Option<&str>,
) -> Vec<String> {
    if is_firefox {
        build_firefox_args(
            profile_dir,
            local_port,
            local_rdp_port.unwrap_or(6000),
            initial_url,
        )
    } else {
        build_chrome_args(profile_dir, local_port, pac_url, initial_url)
    }
}
