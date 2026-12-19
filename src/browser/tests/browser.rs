//! Unit tests for Chrome and `terminal-browser` discovery and argument builders.

use std::fs;
use std::path::{Path, PathBuf};

use tempfile::tempdir;

use crate::browser::{
    build_chrome_args, build_firefox_args, build_ssh_chrome_args, build_ssh_tb_args, build_tb_args,
    find_chrome_bin, find_chrome_in_paths, find_firefox_bin, find_firefox_in_paths,
    parse_browsers_json, parse_page_targets, render_firefox_user_js, write_firefox_user_js,
};

#[test]
fn chrome_discovery_handles_env_candidates_path_and_missing() {
    let dir = tempdir().expect("tempdir");
    let fake = dir.path().join("chromium");
    fs::write(&fake, "").expect("fake");

    assert_eq!(
        find_chrome_bin("linux", Some(fake.to_str().expect("utf8")), None).expect("env"),
        fake
    );
    assert_eq!(
        find_chrome_bin("linux", None, Some(dir.path().to_str().expect("utf8"))).expect("path"),
        fake
    );
    let _ = find_chrome_bin("windows", None, Some("/nonexistent-dir-abp")).expect_err("missing");
    let _ = find_chrome_bin("macos", Some(fake.to_str().expect("utf8")), None).expect("macos");
    let _ = find_chrome_in_paths(&[PathBuf::from("/nope")], None, |_| false).expect_err("missing");
    assert_eq!(
        find_chrome_in_paths(&[PathBuf::from("/ok/chrome")], None, |p| p
            == Path::new("/ok/chrome"))
        .expect("predicate"),
        PathBuf::from("/ok/chrome")
    );
}

#[test]
fn chrome_and_ssh_args_include_pac_and_loopback_flags() {
    let pac = "data:application/x-ns-proxy-autoconfig;base64,QUJD";
    let remote = build_chrome_args(
        Path::new("/tmp/p"),
        50000,
        Some(pac),
        Some("http://app.docker.localhost"),
    );
    assert!(remote.contains(&"--remote-debugging-address=127.0.0.1".to_string()));
    assert!(remote.contains(&"--remote-debugging-port=50000".to_string()));
    assert!(remote.contains(&format!("--proxy-pac-url={pac}")));
    assert!(remote.contains(&"--proxy-bypass-list=<-loopback>".to_string()));
    assert_eq!(
        remote.last().map(String::as_str),
        Some("http://app.docker.localhost")
    );

    let local = build_chrome_args(Path::new("/tmp/p"), 9223, None, None);
    assert!(!local.iter().any(|a| a.starts_with("--proxy-pac-url=")));
    assert!(!local.iter().any(|a| a.starts_with("--proxy-bypass-list=")));

    let ssh = build_ssh_chrome_args("my-vm", 50001, 9222, 50000, Some((6000, 50002)));
    assert!(ssh.contains(&"ControlMaster=no".to_string()));
    assert!(ssh.contains(&"127.0.0.1:50001".to_string()));
    assert!(ssh.contains(&"127.0.0.1:9222:127.0.0.1:50000".to_string()));
    assert!(ssh.contains(&"127.0.0.1:6000:127.0.0.1:50002".to_string()));
    assert_eq!(ssh.last().map(String::as_str), Some("my-vm"));
}

#[test]
fn tb_parsing_and_arg_builders() {
    let noisy = "Gi=4207,a=q,t=d,f=24,s=1,v=1;AAAA{\"browsers\":[{\"key\":\"76152-1\",\"cdpPort\":56548,\"pane\":{\"tab\":\"window:1\",\"pane\":\"block:1\"}}]}";
    let list = parse_browsers_json(noisy);
    assert_eq!(list.len(), 1);
    assert_eq!(list.first().map(|b| b.key.as_str()), Some("76152-1"));
    assert_eq!(list.first().map(|b| b.cdp_port), Some(56548));
    assert_eq!(parse_browsers_json("no json here"), Vec::new());

    let targets = parse_page_targets(
        r#"[{"id":"A","type":"page","url":"https://x","title":"X"},{"id":"B","type":"worker","url":"","title":""}]"#,
    )
    .expect("targets");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets.first().map(|t| t.id.as_str()), Some("A"));

    assert_eq!(
        build_tb_args("my-vm", Some("https://a")),
        vec!["open", "--ssh", "my-vm", "https://a"]
    );
    assert_eq!(build_tb_args("local", None), vec!["open"]);

    let ssh = build_ssh_tb_args("my-vm", 9222, 55000);
    assert!(ssh.contains(&"127.0.0.1:9222:127.0.0.1:55000".to_string()));
    assert_eq!(ssh.last().map(String::as_str), Some("my-vm"));
}

#[test]
fn firefox_discovery_user_js_and_args() {
    let dir = tempdir().expect("tempdir");
    let fake = dir.path().join("firefox");
    fs::write(&fake, "").expect("fake");

    assert_eq!(
        find_firefox_bin("linux", Some(fake.to_str().expect("utf8")), None).expect("env"),
        fake
    );
    assert_eq!(
        find_firefox_bin("linux", None, Some(dir.path().to_str().expect("utf8"))).expect("path"),
        fake
    );
    let _ = find_firefox_bin("macos", Some(fake.to_str().expect("utf8")), None).expect("macos");
    let _ = find_firefox_bin("windows", None, Some("/nonexistent-dir-abp")).expect_err("missing");
    let _ = find_firefox_in_paths(&[PathBuf::from("/nope")], None, |_| false).expect_err("missing");
    assert_eq!(
        find_firefox_in_paths(&[PathBuf::from("/ok/ff")], None, |p| p
            == Path::new("/ok/ff"))
        .expect("predicate"),
        PathBuf::from("/ok/ff")
    );

    let pac = "data:application/x-ns-proxy-autoconfig;base64,QUJD";
    let remote_js = render_firefox_user_js(Some(pac));
    assert!(remote_js.contains("network.proxy.type\", 2"));
    assert!(remote_js.contains(pac));
    assert!(remote_js.contains("network.proxy.socks_remote_dns\", true"));
    assert!(remote_js.contains("network.proxy.allow_hijacking_localhost\", true"));

    let local_js = render_firefox_user_js(None);
    assert!(local_js.contains("network.proxy.type\", 0"));

    let profile = dir.path().join("ff-prof");
    write_firefox_user_js(&profile, Some(pac)).expect("write user.js");
    assert!(fs::read_to_string(profile.join("user.js"))
        .expect("read")
        .contains(pac));

    let args = build_firefox_args(&profile, 9222, 6000, Some("http://app.docker.localhost"));
    assert_eq!(args.first().map(String::as_str), Some("--no-remote"));
    assert!(args.contains(&"--remote-debugging-port".to_string()));
    assert!(args.contains(&"9222".to_string()));
    assert!(args.contains(&"--start-debugger-server".to_string()));
    assert!(args.contains(&"6000".to_string()));
    assert_eq!(
        args.last().map(String::as_str),
        Some("http://app.docker.localhost")
    );
}
