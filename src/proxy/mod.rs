//! CDP HTTP + WebSocket proxy, PAC generation, and local SOCKS5 domain-mapping shim.

mod cdp;
mod pac;
mod socks;

#[cfg(test)]
mod tests;

pub use cdp::{start_host_rewrite_proxy, start_proxy, CdpTarget, ProxyHandle, TabCreator};
pub use pac::{
    build_pac_data_url, effective_proxy_patterns, matches_any_pattern, matches_domain_pattern,
    render_pac_script, DEFAULT_REMOTE_PATTERNS,
};
pub use socks::{start_socks_shim, SocksHandle, SocksUpstream};
