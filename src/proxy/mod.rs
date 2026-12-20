//! CDP/`BiDi` HTTP + WebSocket proxy, tab label injection, PAC generation, and SOCKS5 shim.

mod cdp;
mod label;
mod pac;
mod socks;

#[cfg(test)]
mod tests;

pub use cdp::{start_host_rewrite_proxy, start_proxy, CdpTarget, ProxyHandle, TabCreator};
pub use label::{
    build_bidi_preload_command, build_cdp_inject_commands, extract_and_strip_label,
    extract_attached_page_session, extract_ws_path_from_version, render_cdp_label_script,
    render_label_fn, SYNTH_ID_BASE,
};
pub use pac::{
    build_pac_data_url, effective_proxy_patterns, matches_any_pattern, matches_domain_pattern,
    render_pac_script, DEFAULT_REMOTE_PATTERNS,
};
pub use socks::{start_socks_shim, SocksHandle, SocksUpstream};
