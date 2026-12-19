//! Typed error definitions for `agent-browser-proxy`.
//!
//! All fallible operations across CLI parsing, state persistence, networking,
//! CDP proxying, and browser management return [`AbpError`].

use thiserror::Error;

/// Errors returned by `agent-browser-proxy` operations.
#[derive(Debug, Error)]
pub enum AbpError {
    /// Underlying I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON serialization or deserialization error.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),

    /// Requested local CDP port is already bound.
    #[error("127.0.0.1:{0} is already in use (pass --port <N> to pick another port)")]
    PortInUse(u16),

    /// Timed out waiting for a local TCP port or new CDP target.
    #[error("timed out waiting for {0}")]
    Timeout(String),

    /// No Chrome or Chromium executable could be located.
    #[error("no Chrome/Chromium binary found (set CHROME_PATH to override)")]
    ChromeNotFound,

    /// No Firefox executable could be located.
    #[error("no Firefox binary found (set FIREFOX_PATH to override)")]
    FirefoxNotFound,

    /// CLI flag combination is not supported for the chosen target or browser.
    #[error("unsupported option: {0}")]
    UnsupportedFlag(String),

    /// Upstream loopback HTTP request failed.
    #[error("HTTP error: {0}")]
    Http(String),

    /// External helper command exited with an error.
    #[error("command `{cmd}` failed: {detail}")]
    CommandFailed {
        /// Command name.
        cmd: String,
        /// Diagnostic detail or stderr output.
        detail: String,
    },
}

/// Convenience result alias for `agent-browser-proxy`.
pub type Result<T> = std::result::Result<T, AbpError>;
