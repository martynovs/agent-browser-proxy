# agent-browser-proxy (`abp`)

**Share a live browser with your AI coding agents — even when they run on a headless remote VM.**

[`agent-browser`](https://github.com/vercel-labs/agent-browser) is great for autonomous automation, but when an agent runs on a remote server over SSH you can't see the page, click through a flow, or open DevTools alongside it. `abp` runs the browser on **your** machine (desktop Chrome/Chromium or [`terminal-browser`](https://github.com/zenbu-labs/terminal-browser) in a terminal pane) and wires your agents into it over CDP so you and your agents look at and interact with the exact same tabs.

## What it solves

- **Co-browse with remote agents:** Your agent drives tabs on your workstation over a reverse CDP tunnel (`127.0.0.1:9222` on the VM) while you watch live, take over with mouse/keyboard, sign in, or inspect DevTools — with zero browser RAM used on the VM.
- **Remote dev servers just work:** Browser DNS and traffic route through SSH SOCKS5 to the VM, so `http://localhost:<port>` and `*.docker.localhost` (Traefik/Docker) open in your browser with no manual `-L` port forwarding.
- **Multiple agents, multiple hosts:** Concurrent agents on the same VM pin separate tabs (`agent-browser --cdp 9222 --session <name> --pin-tab`); multiple VMs (`abp vm-a`, `abp vm-b`) and `abp local` run side by side without port collisions.
- **Fixes `terminal-browser` tab creation:** Electron's offscreen CDP rejects `Target.createTarget`, breaking `--pin-tab` and `tab new`. `abp` shims `Target.createTarget` to `terminal-browser new-tab` automatically.

## Install

Download the native Rust binary for your platform from [GitHub Releases](https://github.com/martynovs/agent-browser-proxy/releases):

- **macOS:** `abp-macos-arm64` (Apple Silicon) / `abp-macos-x86_64` (Intel)
- **Linux:** `abp-linux-x86_64` / `abp-linux-arm64`
- **Windows:** `abp-windows-x86_64.exe`

Or install with [mise](https://mise.jdx.dev):

```bash
mise use -g github:martynovs/agent-browser-proxy
```

Or build from source with Cargo:

```bash
cargo build --release
# ./target/release/abp
```

## Usage

The first positional argument is the **target** where your coding agents run:

- **`<ssh-host>`** (e.g. `my-vm`, `dev@build-box`) — any SSH host or `~/.ssh/config` alias. `abp` launches the browser on your workstation, routes all browser DNS & traffic through `<ssh-host>` (so `localhost:<port>` and `*.docker.localhost` resolve on the remote machine), and reverse-tunnels CDP to `<ssh-host>:9222`.
- **`local`** — reserved keyword for agents running on the **same machine** as the browser. Skips SSH/SOCKS5 and exposes CDP directly on `127.0.0.1:<port>`.

```bash
# Remote SSH host with terminal-browser (default)
abp my-vm https://example.com

# Remote SSH host with desktop Chrome / Chromium
abp my-vm https://example.com --browser chrome

# Local machine (no SSH tunnel)
abp local https://example.com --browser chrome --port 9223
```

Then from any agent (on the remote SSH host or locally):

```bash
agent-browser --cdp 9222 --session my-agent --pin-tab open http://localhost:5173
agent-browser --cdp 9222 --session my-agent snapshot
```

## Development

```bash
just clippy   # pedantic + strict clippy under -D warnings
just gate     # clippy, rustdoc, nextest, CRAP ≤30, ≥90% per-function line coverage
just fmt      # cargo fmt --all
just build    # release binary (stripped, LTO)
```
