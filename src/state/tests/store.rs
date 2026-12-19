//! Unit tests for per-host state persistence and OS directory resolution.

use std::fs;
use std::path::Path;

use tempfile::tempdir;

use crate::state::{
    is_pid_alive, read_live_state, remove_state, resolve_state_dir, sanitize_host, state_path,
    write_state, HostState,
};

#[test]
fn resolve_state_dir_handles_xdg_windows_and_posix() {
    let home = Path::new("/home/dev");
    assert_eq!(
        resolve_state_dir("macos", Some("/tmp/xdg"), None, home),
        Path::new("/tmp/xdg/abp")
    );
    assert_eq!(
        resolve_state_dir("windows", None, Some(r"C:\Local"), home),
        Path::new(r"C:\Local").join("abp")
    );
    assert_eq!(
        resolve_state_dir("windows", None, None, home),
        home.join("AppData").join("Local").join("abp")
    );
    assert_eq!(
        resolve_state_dir("linux", Some(""), None, home),
        home.join(".local").join("state").join("abp")
    );
}

#[test]
fn sanitize_and_state_path() {
    assert_eq!(sanitize_host("user@my-box:22"), "user_my-box_22");
    assert_eq!(
        state_path("user@my-box:22", 9222, Path::new("/state")),
        Path::new("/state/user_my-box_22-9222.json")
    );
    assert_eq!(
        state_path("user@my-box:22", 9223, Path::new("/state")),
        Path::new("/state/user_my-box_22-9223.json")
    );
}

#[test]
fn pid_liveness_checks_current_and_zero() {
    assert!(is_pid_alive(std::process::id()));
    assert!(!is_pid_alive(0));
}

#[test]
fn write_read_reuse_and_cleanup_lifecycle() {
    let dir = tempdir().expect("tempdir");
    let state = HostState {
        pid: std::process::id(),
        host: "my-vm".to_string(),
        browser: "chrome".to_string(),
        local_port: 50000,
        remote_port: 9222,
        socks_port: Some(50001),
        browser_key: None,
        cdp_port: 50000,
        rex_window_id: None,
    };
    write_state(&state, dir.path()).expect("write_state");
    let loaded = read_live_state("my-vm", 9222, dir.path(), |_| false, |_| true);
    assert_eq!(loaded, Some(state));
    // Distinct port on the same VM is a separate instance
    assert!(read_live_state("my-vm", 9223, dir.path(), |_| true, |_| true).is_none());

    remove_state("my-vm", 9222, dir.path());
    assert!(read_live_state("my-vm", 9222, dir.path(), |_| true, |_| true).is_none());
}

#[test]
fn stale_pid_missing_tb_key_and_corrupt_json_are_removed() {
    let dir = tempdir().expect("tempdir");
    let tb_state = HostState {
        pid: 999_999,
        host: "vm1".to_string(),
        browser: "tb".to_string(),
        local_port: 50000,
        remote_port: 9222,
        socks_port: None,
        browser_key: Some("100-1".to_string()),
        cdp_port: 56548,
        rex_window_id: Some("window:1".to_string()),
    };
    write_state(&tb_state, dir.path()).expect("write");

    assert!(read_live_state("vm1", 9222, dir.path(), |k| k == "100-1", |_| true).is_some());
    assert!(read_live_state("vm1", 9222, dir.path(), |_| false, |_| true).is_none());
    assert!(!state_path("vm1", 9222, dir.path()).exists());

    write_state(&tb_state, dir.path()).expect("rewrite");
    assert!(read_live_state("vm1", 9222, dir.path(), |_| true, |_| false).is_none());
    assert!(!state_path("vm1", 9222, dir.path()).exists());

    fs::write(state_path("broken", 9222, dir.path()), "{not-json").expect("corrupt");
    assert!(read_live_state("broken", 9222, dir.path(), |_| true, |_| true).is_none());
    assert!(!state_path("broken", 9222, dir.path()).exists());
}
