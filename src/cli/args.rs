//! Command-line argument definitions parsed via `clap`.
//!
//! Defines [`CliArgs`] and [`BrowserMode`] for `abp <ssh-host|local> [url]`.

use clap::{Parser, ValueEnum};

/// Browser backend managed by `abp`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum BrowserMode {
    /// Desktop Google Chrome or Chromium (CDP).
    #[value(help = "Desktop Google Chrome or Chromium (CDP)")]
    Chrome,
    /// Desktop Firefox (`WebDriver` `BiDi`).
    #[value(help = "Desktop Firefox (WebDriver BiDi)")]
    Firefox,
    /// `terminal-browser` running inside the terminal pane.
    #[value(help = "terminal-browser running inside the terminal pane")]
    Tb,
}

const AGENT_USAGE_HELP: &str = "\
Examples (run on your workstation where the visible browser opens):
  abp my-vm https://example.com                          # Chrome (default), remote SSH host
  abp my-vm --port 9223 --browser firefox                # Second instance to the same VM
  abp my-vm --proxy-domain '*.corp.internal'             # Also proxy remote-network domains
  abp my-vm --map-domain '*.mydev.test'                  # Map domain to VM 127.0.0.1 (no /etc/hosts)
  abp my-vm --browser tb                                 # terminal-browser (Kitty graphics)
  abp local --port 9223 --map-domain '*.mydev.test'      # Local agents (no SSH tunnel)

For AI coding agents (run on the target: the remote SSH VM, or locally for `abp local`):
  1. Check if abp is listening on the target's loopback port (default 9222):
       curl -sf http://127.0.0.1:9222/json/version
     If not running, ask the user to run `abp <this-host>` (from their workstation) or `abp local`.
  2. Always pass a unique `--session <name>` so concurrent agents share one browser safely:
       agent-browser --cdp 9222 --session <name> --pin-tab open http://localhost:5173
       agent-browser --cdp 9222 --session <name> snapshot
       agent-browser --cdp 9222 --session <name> click @e12
     Omit `--pin-tab` when connected to `--browser firefox` (CDP-only).
     To display a custom persistent `[<label>]` + colored dot on the tab across reloads:
       Chrome/tb: --cdp 'ws://127.0.0.1:9222/devtools/browser?label=<name>'
       Firefox:   --cdp 'ws://127.0.0.1:9222/session?label=<name>'
     (Without `?label=`, abp auto-labels tabs as `[agent-1]`, `[agent-2]`, ...)
  3. On remote VMs, `localhost:<port>` and `*.localhost` route to the VM automatically
     (no `-L` port forwarding needed); all other traffic leaves the workstation directly.
  4. Multiple instances per VM are supported via distinct `--port <N>` values;
     re-running `abp <target> [--port <N>] [url]` focuses that window and opens `[url]` in a new tab.";

/// Share a live local browser with remote & local AI coding agents over CDP / `BiDi`.
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(name = "abp", version, about, after_help = AGENT_USAGE_HELP)]
pub struct CliArgs {
    /// Remote SSH host / alias, or `local` for agents on this machine.
    pub target: String,

    /// Optional URL to open immediately.
    pub url: Option<String>,

    /// Browser backend to launch (`chrome`, `firefox`, or `tb`).
    #[arg(short = 'b', long = "browser", value_enum, default_value_t = BrowserMode::Chrome)]
    pub browser: BrowserMode,

    /// CDP / `BiDi` port exposed on the target host (or locally for `local`).
    #[arg(short = 'p', long = "port", default_value_t = 9222, value_parser = clap::value_parser!(u16).range(1..))]
    pub port: u16,

    /// Extra domain patterns routed through the remote SSH host (repeatable, e.g. `*.internal`).
    /// By default on remote hosts, only `localhost` and `*.localhost` are proxied.
    #[arg(long = "proxy-domain", value_name = "PATTERN")]
    pub proxy_domains: Vec<String>,

    /// Domain patterns resolved to `127.0.0.1` on the target host without `/etc/hosts`
    /// (repeatable, e.g. `*.mydev.test`). Implicitly proxied on remote hosts.
    #[arg(long = "map-domain", value_name = "PATTERN")]
    pub map_domains: Vec<String>,
}
