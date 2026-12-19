//! CDP HTTP + WebSocket proxy implementing `Target.createTarget` for `terminal-browser`.

mod cdp;

#[cfg(test)]
mod tests;

pub use cdp::{start_proxy, CdpTarget, ProxyHandle, TabCreator};
