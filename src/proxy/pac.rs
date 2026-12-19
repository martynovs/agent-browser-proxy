//! Domain pattern matching and Proxy Auto-Config (PAC) script generation.
//!
//! Builds a split-tunnel PAC script so browsers only send matching hostnames
//! through the SOCKS5 proxy while all other traffic leaves directly.

/// Default host patterns proxied on remote SSH targets.
pub const DEFAULT_REMOTE_PATTERNS: &[&str] = &["localhost", "*.localhost", "127.0.0.1", "::1"];

/// Check whether `host` matches a single domain `pattern`.
///
/// Supports `"*"` (all hosts), `"*.example.com"` (strict subdomains), and exact
/// hostnames (case-insensitive, ignoring any trailing dot).
#[must_use]
pub fn matches_domain_pattern(host: &str, pattern: &str) -> bool {
    let h = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let p = pattern
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if p.is_empty() || h.is_empty() {
        return false;
    }
    if p == "*" {
        return true;
    }
    if let Some(suffix) = p.strip_prefix("*.") {
        return !suffix.is_empty() && h.len() > suffix.len() && h.ends_with(&format!(".{suffix}"));
    }
    h == p
}

/// Check whether `host` matches any pattern in `patterns`.
#[must_use]
pub fn matches_any_pattern(host: &str, patterns: &[String]) -> bool {
    patterns
        .iter()
        .any(|pattern| matches_domain_pattern(host, pattern))
}

/// Collect the deduplicated list of host patterns that should route through SOCKS5.
#[must_use]
pub fn effective_proxy_patterns(
    is_remote: bool,
    proxy_domains: &[String],
    map_domains: &[String],
) -> Vec<String> {
    let mut out = Vec::new();
    let mut push_unique = |raw: &str| {
        let trimmed = raw.trim();
        if !trimmed.is_empty()
            && !out
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_string());
        }
    };
    if is_remote {
        for pat in DEFAULT_REMOTE_PATTERNS {
            push_unique(pat);
        }
        for pat in proxy_domains {
            push_unique(pat);
        }
    }
    for pat in map_domains {
        push_unique(pat);
    }
    out
}

/// Render a PAC (`FindProxyForURL`) script routing matching `patterns` to `SOCKS5 127.0.0.1:<port>`.
#[must_use]
pub fn render_pac_script(socks_port: u16, patterns: &[String]) -> String {
    let mut checks = Vec::new();
    for raw in patterns {
        let p = raw.trim().trim_end_matches('.').to_ascii_lowercase();
        if p.is_empty() {
            continue;
        }
        if p == "*" {
            checks.push("true".to_string());
        } else if let Some(suffix) = p.strip_prefix("*.") {
            let escaped = js_escape(&format!(".{suffix}"));
            checks.push(format!("h.endsWith(\"{escaped}\")"));
        } else {
            let escaped = js_escape(&p);
            checks.push(format!("h === \"{escaped}\""));
        }
    }
    let cond = if checks.is_empty() {
        "false".to_string()
    } else {
        checks.join(" || ")
    };
    format!(
        "function FindProxyForURL(url, host) {{\n  var h = host.toLowerCase().replace(/^\\[|\\]$/g, \"\").replace(/\\.$/, \"\");\n  if ({cond}) return \"SOCKS5 127.0.0.1:{socks_port}\";\n  return \"DIRECT\";\n}}\n"
    )
}

/// Encode a PAC script into a `data:application/x-ns-proxy-autoconfig;base64,...` URL.
#[must_use]
pub fn build_pac_data_url(socks_port: u16, patterns: &[String]) -> String {
    let script = render_pac_script(socks_port, patterns);
    format!(
        "data:application/x-ns-proxy-autoconfig;base64,{}",
        base64_encode(script.as_bytes())
    )
}

fn js_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let glyph = |idx: usize| char::from(TABLE.get(idx).copied().unwrap_or(b'='));
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = usize::from(chunk.first().copied().unwrap_or(0));
        let b1 = usize::from(chunk.get(1).copied().unwrap_or(0));
        let b2 = usize::from(chunk.get(2).copied().unwrap_or(0));
        out.push(glyph(b0 >> 2));
        out.push(glyph(((b0 & 0x03) << 4) | (b1 >> 4)));
        if chunk.len() > 1 {
            out.push(glyph(((b1 & 0x0f) << 2) | (b2 >> 6)));
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(glyph(b2 & 0x3f));
        } else {
            out.push('=');
        }
    }
    out
}
