# Working in this repo

`agent-browser-proxy` (`abp`) shares a live local browser (desktop Chrome/Chromium, Firefox, or `terminal-browser`) with remote and local AI coding agents over CDP / WebDriver BiDi.

## Principles

- **Think before coding:** state assumptions explicitly, surface tradeoffs, and ask when uncertain.
- **Simplicity first:** minimum code that solves the problem — no speculative flags, abstractions, or error handling for impossible scenarios.
- **Surgical changes:** touch only what directly serves the request; match existing style.
- **Goal-driven execution:** verify every change against tests and the full quality gate before finishing.

## Workflow & gate

- **Order after non-trivial changes:** `just fmt` → `just clippy` → `just gate` (re-check `just clippy` after `just fmt` so line-wrapping never trips `too_many_lines`).
- **Task runner is `just`** (`just --list`):
  - `just test` — run tests with `cargo nextest`
  - `just clippy` — pedantic + strict clippy under `RUSTFLAGS="-D warnings"`
  - `just doc` — `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items`
  - `just gate` — clippy, doc, nextest (`--profile limits`: 5 s soft / 10 s hard), `llvm-cov`, **CRAP ≤ 30**, and **≥ 90% per-function line coverage**
  - `just large-files` — flag any `.rs` file over 30 KB in `src/`
  - `just build` — stripped LTO release binary (`target/release/abp`)
- **Lints:** `unsafe_code = "deny"`, `missing_docs = "deny"`, `unused = "deny"`, `clippy::pedantic`, plus strict panic/unwrap/slicing/async lints in `Cargo.toml`.
- **No real Chrome, Firefox, `terminal-browser`, or SSH in gate tests:** inject fake scripts via `RealRuntime` and mock Axum/WebSocket servers so tests are fast, hermetic, and deterministic.

## Module structure

- **`src/lib.rs` and every `mod.rs` (including `src/*/tests/mod.rs`) are import-only** (module declarations and re-exports; `src/main.rs` is the exception).
- **Organize by domain under `src/`:**
  - `src/cli/` — `clap` argument parsing (`args.rs`), runtime dispatch (`run.rs`), desktop browser lifecycle (`desktop.rs`), and `terminal-browser` lifecycle (`tb.rs`)
  - `src/browser/` — Chrome (`chrome.rs`), Firefox (`firefox.rs`), and `terminal-browser` (`terminal.rs`) discovery and arg builders
  - `src/proxy/` — Axum HTTP + WebSocket CDP/`BiDi` proxy (`cdp.rs`), persistent tab label injection (`label.rs`), split-tunnel PAC generator (`pac.rs`), and local SOCKS5 domain-mapping shim (`socks.rs`)
  - `src/net/` — loopback TCP port helpers (`ports.rs`) and minimal HTTP/1.1 client (`http.rs`, zero TLS deps)
  - `src/state/` — OS-independent state directory and per-host session state (`store.rs`)
  - `src/error.rs` — typed `AbpError` enum (`thiserror`)
- **Concise module docs:** every production `.rs` file starts with a 2–4 line `//!` doc stating what it owns and how it works.
- **Tests:** `#[cfg(test)]` unit tests live in `src/<domain>/tests/` (with import-only `mod.rs`); binary integration tests live in `tests/`.

## Conventions

- Scratch files and logs live in `./tmp/` (git-ignored).
- **Commit or push only when asked.**
