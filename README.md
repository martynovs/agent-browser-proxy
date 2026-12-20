# agent-browser-proxy (`abp`)

**Share a live browser with your AI coding agents — even when they run on a headless remote VM.**

When an AI coding agent uses [`agent-browser`](https://github.com/vercel-labs/agent-browser) on a remote server over SSH, its headless browser is invisible — you can't see the page, click through a flow, or open DevTools alongside it. `abp` runs the browser on **your** machine (desktop Chrome/Chromium, Firefox, or [`terminal-browser`](https://github.com/zenbu-labs/terminal-browser) in a terminal pane) and connects your agents to it over CDP / WebDriver BiDi so you and your agents share the exact same live tabs.

## What it solves

- **Co-browse with remote agents:** Your agent drives tabs on your workstation over a reverse CDP tunnel (`127.0.0.1:9222` on the VM) while you watch live, take over with mouse/keyboard, sign in, or inspect DevTools — with zero browser RAM used on the VM.
- **Split-tunnel + zero `/etc/hosts`:** By default on remote hosts, only `localhost` / `*.localhost` (`127.0.0.1`, `::1`, `*.docker.localhost`) route through SSH SOCKS5 while all other internet traffic leaves your workstation directly. Add `--proxy-domain <pattern>` for remote-network hostnames or `--map-domain <pattern>` to resolve custom dev domains (e.g. `*.mydev.test`) to `127.0.0.1` on ports 80/443/any without editing `/etc/hosts`.
- **Multiple agents, multiple instances, multiple hosts:** Concurrent agents share one browser with separate pinned tabs (`agent-browser --cdp 9222 --session <name> --pin-tab`), multiple browser instances can connect to the **same** VM on different ports (`abp my-vm --port 9222`, `abp my-vm --port 9223 --browser firefox`), and multiple VMs + `abp local` run side by side without collisions.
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

- **`<ssh-host>`** (e.g. `my-vm`, `dev@build-box`) — any SSH host or `~/.ssh/config` alias. `abp` launches the browser on your workstation, routes `localhost` / `*.localhost` (plus any `--proxy-domain` / `--map-domain`) through `<ssh-host>` while sending other traffic directly, and reverse-tunnels CDP / BiDi to `<ssh-host>:9222`.
- **`local`** — reserved keyword for agents running on the **same machine** as the browser. Skips SSH and exposes CDP / BiDi directly on `127.0.0.1:<port>` (still supports `--map-domain`).

```bash
# Remote SSH host with desktop Chrome / Chromium (default; proxies localhost + *.localhost)
abp my-vm https://example.com

# Also proxy remote-network domains and map custom dev domains to 127.0.0.1 (no /etc/hosts needed)
abp my-vm --proxy-domain '*.corp.internal' --map-domain '*.mydev.test'

# Remote SSH host with desktop Firefox (WebDriver BiDi)
abp my-vm https://example.com --browser firefox --map-domain '*.mydev.test'

# Remote SSH host with terminal-browser (in-terminal Kitty graphics)
abp my-vm https://example.com --browser tb

# Local machine (no SSH tunnel; optional --map-domain for local Traefik/Caddy)
abp local https://example.com --port 9223 --map-domain '*.mydev.test'
```

Then from any agent (on the remote SSH host or locally):

```bash
agent-browser --cdp 9222 --session my-agent --pin-tab open http://localhost:5173
agent-browser --cdp 9222 --session my-agent snapshot
```

To show a custom persistent `[<label>]` title prefix and colored-dot favicon on the tab (surviving full page reloads and navigations across Chrome, Firefox, and `terminal-browser`):

```bash
# Chrome / terminal-browser
agent-browser --cdp 'ws://127.0.0.1:9222/devtools/browser?label=wrq-ui' --session wrq-ui --pin-tab open http://localhost:5173

# Firefox (WebDriver BiDi)
agent-browser --cdp 'ws://127.0.0.1:9222/session?label=wrq-ui' --session wrq-ui open http://localhost:5173
```

Without `?label=`, `abp` auto-labels tabs as `[agent-1]`, `[agent-2]`, etc.

> **Firefox note:** `agent-browser --cdp 9222` speaks WebDriver BiDi directly to Firefox (`--remote-debugging-port`), with the same split-tunnel PAC, `--proxy-domain`, and `--map-domain` routing as Chrome. Omit `--pin-tab` with Firefox (it is CDP-only).

## Development

```bash
just clippy   # pedantic + strict clippy under -D warnings
just gate     # clippy, rustdoc, nextest, CRAP ≤30, ≥90% per-function line coverage
just fmt      # cargo fmt --all
just build    # release binary (stripped, LTO)
```
