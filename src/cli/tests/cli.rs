//! Unit tests for CLI parsing, dispatch, and `RealRuntime` fake-binary lifecycles.

use std::fs;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::routing::any;
use axum::Router;
use clap::Parser;
use tempfile::tempdir;
use tokio::net::TcpListener;

use crate::browser::BrowserInfo;
use crate::cli::{create_tb_tab, run_with_runtime, BrowserMode, CliArgs, RealRuntime, Runtime};
use crate::error::Result;
use crate::state::{state_path, write_state, HostState};

struct FakeRuntime {
    dir: PathBuf,
    browsers: Vec<BrowserInfo>,
    calls: Mutex<Vec<String>>,
}

impl Runtime for FakeRuntime {
    fn state_dir(&self) -> PathBuf {
        self.dir.clone()
    }
    fn pid_alive(&self, _pid: u32) -> bool {
        true
    }
    fn list_tb_browsers(&self) -> Vec<BrowserInfo> {
        self.browsers.clone()
    }
    fn reuse_chrome<'a>(
        &'a self,
        state: &'a HostState,
        _url: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = String> + Send + 'a>> {
        if let Ok(mut g) = self.calls.lock() {
            g.push(format!("reuse_chrome:{}", state.host));
        }
        Box::pin(async { "reused chrome".to_string() })
    }
    fn reuse_firefox(&self, state: &HostState) -> String {
        if let Ok(mut g) = self.calls.lock() {
            g.push(format!("reuse_firefox:{}", state.host));
        }
        "reused firefox".to_string()
    }
    fn reuse_tb(&self, state: &HostState, _url: Option<&str>) -> String {
        if let Ok(mut g) = self.calls.lock() {
            g.push(format!("reuse_tb:{}", state.host));
        }
        "reused tb".to_string()
    }
    fn launch_chrome<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>> {
        if let Ok(mut g) = self.calls.lock() {
            g.push(format!("launch_chrome:{}", args.target));
        }
        Box::pin(async { Ok(0) })
    }
    fn launch_firefox<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>> {
        if let Ok(mut g) = self.calls.lock() {
            g.push(format!("launch_firefox:{}", args.target));
        }
        Box::pin(async { Ok(0) })
    }
    fn launch_tb<'a>(
        &'a self,
        args: &'a CliArgs,
    ) -> Pin<Box<dyn Future<Output = Result<i32>> + Send + 'a>> {
        if let Ok(mut g) = self.calls.lock() {
            g.push(format!("launch_tb:{}", args.target));
        }
        Box::pin(async { Ok(0) })
    }
}

fn write_exec(dir: &Path, name: &str, script: &str) -> PathBuf {
    let p = dir.join(name);
    fs::write(&p, script).expect("write script");
    let mut perms = fs::metadata(&p).expect("meta").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&p, perms).expect("chmod");
    p
}

#[test]
fn clap_parses_remote_local_short_flags_and_rejects_bad_input() {
    let a = CliArgs::try_parse_from(["abp", "my-vm"]).expect("remote");
    assert_eq!(a.target, "my-vm");
    assert_eq!(a.browser, BrowserMode::Chrome);
    assert_eq!(a.port, 9222);

    let b = CliArgs::try_parse_from([
        "abp",
        "local",
        "https://example.com",
        "-b",
        "tb",
        "-p",
        "9223",
    ])
    .expect("local");
    assert_eq!(b.target, "local");
    assert_eq!(b.url.as_deref(), Some("https://example.com"));
    assert_eq!(b.browser, BrowserMode::Tb);
    assert_eq!(b.port, 9223);

    let _ = CliArgs::try_parse_from(["abp"]).expect_err("missing target");
    let _ = CliArgs::try_parse_from(["abp", "my-vm", "--port", "0"]).expect_err("port 0");
    let _ =
        CliArgs::try_parse_from(["abp", "my-vm", "--browser", "safari"]).expect_err("bad browser");

    let ff = CliArgs::try_parse_from(["abp", "my-vm", "-b", "firefox"]).expect("firefox");
    assert_eq!(ff.browser, BrowserMode::Firefox);
}

#[tokio::test]
async fn run_with_runtime_dispatches_fresh_and_reuse_paths() {
    let dir = tempdir().expect("tempdir");
    let rt = FakeRuntime {
        dir: dir.path().to_path_buf(),
        browsers: vec![BrowserInfo {
            key: "k-1".to_string(),
            cdp_port: 50000,
            pane: None,
        }],
        calls: Mutex::new(Vec::new()),
    };

    let tb_args = CliArgs::try_parse_from(["abp", "vm1", "-b", "tb"]).expect("args");
    assert_eq!(run_with_runtime(&tb_args, &rt).await.expect("tb"), 0);

    let ch_args = CliArgs::try_parse_from(["abp", "vm2"]).expect("args");
    assert_eq!(run_with_runtime(&ch_args, &rt).await.expect("ch"), 0);

    let ff_args = CliArgs::try_parse_from(["abp", "vm3", "-b", "firefox"]).expect("args");
    assert_eq!(run_with_runtime(&ff_args, &rt).await.expect("ff"), 0);

    write_state(
        &HostState {
            pid: std::process::id(),
            host: "vm1".to_string(),
            browser: "tb".to_string(),
            local_port: 50001,
            remote_port: 9222,
            socks_port: None,
            browser_key: Some("k-1".to_string()),
            cdp_port: 50000,
            rex_window_id: None,
        },
        dir.path(),
    )
    .expect("write tb");
    assert_eq!(run_with_runtime(&tb_args, &rt).await.expect("reuse tb"), 0);

    write_state(
        &HostState {
            pid: std::process::id(),
            host: "vm2".to_string(),
            browser: "chrome".to_string(),
            local_port: 50002,
            remote_port: 9222,
            socks_port: None,
            browser_key: None,
            cdp_port: 50002,
            rex_window_id: None,
        },
        dir.path(),
    )
    .expect("write ch");
    assert_eq!(run_with_runtime(&ch_args, &rt).await.expect("reuse ch"), 0);

    write_state(
        &HostState {
            pid: std::process::id(),
            host: "vm3".to_string(),
            browser: "firefox".to_string(),
            local_port: 50003,
            remote_port: 9222,
            socks_port: None,
            browser_key: None,
            cdp_port: 50003,
            rex_window_id: None,
        },
        dir.path(),
    )
    .expect("write ff");
    assert_eq!(run_with_runtime(&ff_args, &rt).await.expect("reuse ff"), 0);

    let calls = rt.calls.lock().expect("lock").clone();
    assert_eq!(
        calls,
        vec![
            "launch_tb:vm1",
            "launch_chrome:vm2",
            "launch_firefox:vm3",
            "reuse_tb:vm1",
            "reuse_chrome:vm2",
            "reuse_firefox:vm3",
        ]
    );
}

#[tokio::test]
async fn real_runtime_chrome_local_and_reuse_and_port_in_use() {
    let dir = tempdir().expect("tempdir");
    let fake_chrome = write_exec(dir.path(), "fake-chrome", "#!/bin/sh\nexit 0\n");

    let fake_focus = write_exec(dir.path(), "fake-open", "#!/bin/sh\nexit 0\n");
    let rt = RealRuntime {
        focus_app_bin: Some(fake_focus),
        chrome_bin: Some(fake_chrome),
        state_dir_override: Some(dir.path().to_path_buf()),
        poll_timeout: Duration::from_millis(300),
        ..RealRuntime::default()
    };

    // Default state_dir + pid_alive sanity
    assert!(rt.pid_alive(std::process::id()));
    assert!(!RealRuntime::default().state_dir().as_os_str().is_empty());

    // Local chrome launch succeeds and cleans up state file on exit
    let port = crate::net::get_free_port().expect("port");
    let args = CliArgs::try_parse_from([
        "abp",
        "local",
        "https://example.com",
        "-b",
        "chrome",
        "-p",
        &port.to_string(),
    ])
    .expect("args");
    assert_eq!(run_with_runtime(&args, &rt).await.expect("run"), 0);
    assert!(!state_path("local", port, dir.path()).exists());

    // Port already in use returns PortInUse
    let occupied = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let occ_port = occupied.local_addr().expect("addr").port();
    let busy_args =
        CliArgs::try_parse_from(["abp", "local", "-b", "chrome", "-p", &occ_port.to_string()])
            .expect("args");
    let _ = run_with_runtime(&busy_args, &rt)
        .await
        .expect_err("port in use");
    drop(occupied);

    // reuse_chrome attempts PUT /json/new cleanly even when port is closed
    let state = HostState {
        pid: std::process::id(),
        host: "local".to_string(),
        browser: "chrome".to_string(),
        local_port: occ_port,
        remote_port: occ_port,
        socks_port: None,
        browser_key: None,
        cdp_port: occ_port,
        rex_window_id: None,
    };
    let msg = rt.reuse_chrome(&state, Some("https://example.com")).await;
    assert!(msg.contains("already open for local"));

    // Local Firefox launch + reuse_firefox
    let ff_port = crate::net::get_free_port().expect("ff port");
    let ff_rt = RealRuntime {
        focus_app_bin: Some(write_exec(
            dir.path(),
            "fake-open-ff",
            "#!/bin/sh\nexit 0\n",
        )),
        firefox_bin: Some(write_exec(dir.path(), "fake-ff", "#!/bin/sh\nexit 0\n")),
        state_dir_override: Some(dir.path().to_path_buf()),
        poll_timeout: Duration::from_millis(300),
        ..RealRuntime::default()
    };
    let ff_args =
        CliArgs::try_parse_from(["abp", "local", "-b", "firefox", "-p", &ff_port.to_string()])
            .expect("ff args");
    assert_eq!(run_with_runtime(&ff_args, &ff_rt).await.expect("ff run"), 0);
    let ff_msg = ff_rt.reuse_firefox(&state);
    assert!(ff_msg.contains("already open for local (firefox"));
}

#[tokio::test]
async fn real_runtime_remote_chrome_success_and_timeout() {
    let dir = tempdir().expect("tempdir");

    let bind_ssh = write_exec(
        dir.path(),
        "bind-ssh",
        "#!/bin/sh\nwhile [ $# -gt 0 ]; do\n  if [ \"$1\" = \"-D\" ]; then\n    PORT=${2##*:}\n    exec python3 -c \"import socket,time; s=socket.socket(); s.setsockopt(socket.SOL_SOCKET,socket.SO_REUSEADDR,1); s.bind(('127.0.0.1',$PORT)); s.listen(); time.sleep(5)\"\n  fi\n  shift\ndone\n",
    );
    let remote_ok_rt = RealRuntime {
        ssh_bin: bind_ssh,
        chrome_bin: Some(write_exec(dir.path(), "ok-chrome", "#!/bin/sh\nexit 0\n")),
        state_dir_override: Some(dir.path().to_path_buf()),
        poll_timeout: Duration::from_secs(2),
        ..RealRuntime::default()
    };
    let remote_ch = CliArgs::try_parse_from(["abp", "my-vm", "-b", "chrome"]).expect("args");
    assert_eq!(
        run_with_runtime(&remote_ch, &remote_ok_rt)
            .await
            .expect("remote ok"),
        0
    );

    let fast_ssh = write_exec(dir.path(), "fast-ssh", "#!/bin/sh\nsleep 5\n");
    let remote_rt = RealRuntime {
        ssh_bin: fast_ssh,
        chrome_bin: Some(write_exec(dir.path(), "noop-chrome", "#!/bin/sh\nexit 0\n")),
        state_dir_override: Some(dir.path().to_path_buf()),
        poll_timeout: Duration::from_millis(80),
        ..RealRuntime::default()
    };
    let _ = run_with_runtime(&remote_ch, &remote_rt)
        .await
        .expect_err("socks timeout");
}

#[tokio::test]
async fn real_runtime_tb_launch_reuse_and_create_tb_tab() {
    let dir = tempdir().expect("tempdir");

    // Mock CDP /json/list server that adds a target on the second poll
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let cdp_port = listener.local_addr().expect("addr").port();
    let polls = Arc::new(AtomicUsize::new(0));
    let polls_clone = Arc::clone(&polls);
    let app = Router::new().fallback(any(move || {
        let p = Arc::clone(&polls_clone);
        async move {
            let n = p.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                r#"[{"id":"T1","type":"page","url":"https://a","title":"A"}]"#
            } else {
                r#"[{"id":"T1","type":"page","url":"https://a","title":"A"},{"id":"T2","type":"page","url":"https://b","title":"B"}]"#
            }
        }
    }));
    let srv = tokio::spawn(async move {
        drop(axum::serve(listener, app).await);
    });

    let flag_file = dir.path().join("tb-opened");
    let fake_tb = write_exec(
        dir.path(),
        "fake-tb",
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"ls\" ]; then\n  if [ -f \"{flag}\" ]; then\n    echo '{{\"browsers\":[{{\"key\":\"99-1\",\"cdpPort\":{cdp_port},\"pane\":{{\"tab\":\"window:1\"}}}}]}}'\n  else\n    echo '{{\"browsers\":[]}}'\n  fi\n  exit 0\nfi\nif [ \"$1\" = \"open\" ]; then\n  touch \"{flag}\"\n  sleep 0.25\n  exit 0\nfi\nif [ \"$1\" = \"new-tab\" ]; then\n  exit 0\nfi\nexit 0\n",
            flag = flag_file.display()
        ),
    );
    let fake_ssh = write_exec(dir.path(), "fake-ssh", "#!/bin/sh\nsleep 5\n");
    let fake_rex = write_exec(dir.path(), "fake-rex", "#!/bin/sh\nexit 0\n");

    let rt = RealRuntime {
        ssh_bin: fake_ssh,
        tb_bin: fake_tb.clone(),
        rex_bin: fake_rex,
        state_dir_override: Some(dir.path().to_path_buf()),
        poll_timeout: Duration::from_secs(2),
        ..RealRuntime::default()
    };

    // Test create_tb_tab end-to-end
    let created = create_tb_tab(
        &fake_tb,
        cdp_port,
        "99-1",
        "https://b",
        Duration::from_secs(2),
    )
    .await
    .expect("create_tb_tab");
    assert_eq!(created.id, "T2");

    // Test create_tb_tab failure when CLI fails
    let fail_tb = write_exec(dir.path(), "fail-tb", "#!/bin/sh\necho boom >&2\nexit 1\n");
    let _ = create_tb_tab(&fail_tb, cdp_port, "99-1", "", Duration::from_millis(100))
        .await
        .expect_err("cli fail");

    // Test create_tb_tab timeout when no new tab appears
    let noop_tb = write_exec(dir.path(), "noop-tb", "#!/bin/sh\nexit 0\n");
    let _ = create_tb_tab(
        &noop_tb,
        cdp_port,
        "99-1",
        "https://c",
        Duration::from_millis(80),
    )
    .await
    .expect_err("timeout");

    // Test make_tb_tab_creator wrapper directly
    let creator = crate::cli::tb::make_tb_tab_creator(
        fake_tb.clone(),
        cdp_port,
        "99-1".to_string(),
        Duration::from_millis(80),
    );
    let _ = creator("https://c".to_string())
        .await
        .expect_err("no new tab");

    // Test remote tb launch + background proxy + ssh tunnel + cleanup
    let args =
        CliArgs::try_parse_from(["abp", "my-vm", "https://example.com", "-b", "tb"]).expect("args");
    assert_eq!(run_with_runtime(&args, &rt).await.expect("tb run"), 0);
    assert!(!state_path("my-vm", 9222, dir.path()).exists());

    // Test reuse_tb
    let state = HostState {
        pid: std::process::id(),
        host: "my-vm".to_string(),
        browser: "tb".to_string(),
        local_port: 50000,
        remote_port: 9222,
        socks_port: None,
        browser_key: Some("99-1".to_string()),
        cdp_port,
        rex_window_id: Some("window:1".to_string()),
    };
    let msg = rt.reuse_tb(&state, Some("https://example.com"));
    assert!(msg.contains("already open for my-vm"));

    srv.abort();
}

#[test]
fn resolve_desktop_bin_discovers_binaries() {
    let rt = RealRuntime::default();
    let _chrome = crate::cli::desktop::resolve_desktop_bin(&rt, false);
    let _firefox = crate::cli::desktop::resolve_desktop_bin(&rt, true);
}

#[tokio::test]
async fn domain_flags_validate_and_launch_socks_shim() {
    let dir = tempdir().expect("tempdir");
    let fake_chrome = write_exec(dir.path(), "fake-chrome", "#!/bin/sh\nexit 0\n");
    let rt = RealRuntime {
        chrome_bin: Some(fake_chrome),
        state_dir_override: Some(dir.path().to_path_buf()),
        ..RealRuntime::default()
    };

    // --proxy-domain / --map-domain rejected on --browser tb
    let tb_args = CliArgs::try_parse_from([
        "abp",
        "my-vm",
        "--browser",
        "tb",
        "--proxy-domain",
        "*.internal",
    ])
    .expect("tb args");
    let _ = run_with_runtime(&tb_args, &rt)
        .await
        .expect_err("tb rejects proxy-domain");

    // --proxy-domain rejected on local
    let local_proxy = CliArgs::try_parse_from([
        "abp",
        "local",
        "--browser",
        "chrome",
        "--proxy-domain",
        "*.internal",
    ])
    .expect("local proxy args");
    let _ = run_with_runtime(&local_proxy, &rt)
        .await
        .expect_err("local rejects proxy-domain");

    // --map-domain accepted on local chrome (starts and stops local SOCKS5 shim)
    let free = crate::net::get_free_port().expect("free port");
    let local_map = CliArgs::try_parse_from([
        "abp",
        "local",
        "--browser",
        "chrome",
        "--port",
        &free.to_string(),
        "--map-domain",
        "*.mydev.test",
    ])
    .expect("local map args");
    assert_eq!(local_map.map_domains, vec!["*.mydev.test"]);
    assert_eq!(
        run_with_runtime(&local_map, &rt)
            .await
            .expect("local map run"),
        0
    );

    // Non-existent browser binary fails cleanly on spawn
    let bad_rt = RealRuntime {
        chrome_bin: Some(dir.path().join("missing-chrome-bin")),
        state_dir_override: Some(dir.path().to_path_buf()),
        ..RealRuntime::default()
    };
    let _ = run_with_runtime(&local_map, &bad_rt)
        .await
        .expect_err("missing bin spawn fails");

    assert!(crate::cli::desktop::allocate_firefox_rdp(true, false)
        .await
        .expect("remote rdp")
        .is_some());
}
