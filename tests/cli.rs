//! End-to-end CLI binary tests for `abp`.

use std::process::Command;

#[test]
fn binary_prints_help_and_version_and_reports_errors() {
    let bin = env!("CARGO_BIN_EXE_abp");

    let help = Command::new(bin).arg("--help").output().expect("help");
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(help_out.contains("abp"));
    assert!(help_out.contains("For AI coding agents"));
    assert!(help_out.contains("agent-browser --cdp 9222"));

    let ver = Command::new(bin).arg("--version").output().expect("ver");
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).contains(env!("CARGO_PKG_VERSION")));

    // Trigger main() error branch cleanly (local port already occupied)
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let dir = tempfile::tempdir().expect("tempdir");
    let err = Command::new(bin)
        .args(["local", "-b", "chrome", "-p", &port.to_string()])
        .env("XDG_STATE_HOME", dir.path())
        .output()
        .expect("err");
    assert!(!err.status.success());
    assert!(String::from_utf8_lossy(&err.stderr).contains("already in use"));
}
