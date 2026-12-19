//! Unit tests for domain pattern matching and PAC generation.

use crate::proxy::{
    build_pac_data_url, effective_proxy_patterns, matches_any_pattern, matches_domain_pattern,
    render_pac_script,
};

#[test]
fn domain_pattern_matching_handles_exact_wildcards_and_edge_cases() {
    assert!(matches_domain_pattern("localhost", "localhost"));
    assert!(matches_domain_pattern("LOCALHOST.", "localhost"));
    assert!(matches_domain_pattern("[::1]", "::1"));
    assert!(!matches_domain_pattern("my-localhost", "localhost"));

    assert!(matches_domain_pattern(
        "app.docker.localhost",
        "*.localhost"
    ));
    assert!(matches_domain_pattern("a.b.mydev.test.", "*.mydev.test"));
    assert!(!matches_domain_pattern("mydev.test", "*.mydev.test"));
    assert!(!matches_domain_pattern("evilmydev.test", "*.mydev.test"));

    assert!(matches_domain_pattern("anything.example.com", "*"));
    assert!(!matches_domain_pattern("", "localhost"));
    assert!(!matches_domain_pattern("localhost", ""));

    let pats = vec!["*.mydev.test".to_string(), "api.internal".to_string()];
    assert!(matches_any_pattern("web.mydev.test", &pats));
    assert!(matches_any_pattern("api.internal", &pats));
    assert!(!matches_any_pattern("github.com", &pats));
}

#[test]
fn effective_patterns_and_pac_generation() {
    let remote = effective_proxy_patterns(
        true,
        &["*.internal".to_string(), " ".to_string()],
        &["*.mydev.test".to_string(), String::new()],
    );
    assert!(remote.contains(&"localhost".to_string()));
    assert!(remote.contains(&"*.localhost".to_string()));
    assert!(remote.contains(&"127.0.0.1".to_string()));
    assert!(remote.contains(&"::1".to_string()));
    assert!(remote.contains(&"*.internal".to_string()));
    assert!(remote.contains(&"*.mydev.test".to_string()));

    let local_empty = effective_proxy_patterns(false, &[], &[]);
    assert_eq!(local_empty, Vec::<String>::new());

    let local_map = effective_proxy_patterns(false, &[], &["*.mydev.test".to_string()]);
    assert_eq!(local_map, vec!["*.mydev.test".to_string()]);

    let script = render_pac_script(
        50001,
        &[
            "localhost".to_string(),
            "*.mydev.test".to_string(),
            "*".to_string(),
            String::new(),
            "a\"b\\c\nd\re".to_string(),
        ],
    );
    assert!(script.contains("SOCKS5 127.0.0.1:50001"));
    assert!(script.contains("h === \"localhost\""));
    assert!(script.contains("h.endsWith(\".mydev.test\")"));
    assert!(script.contains("true"));
    assert!(script.contains("a\\\"b\\\\c\\nd\\re"));

    let empty_script = render_pac_script(50001, &[]);
    assert!(empty_script.contains("if (false)"));

    // Exercise base64 padding branches (lengths mod 3 == 0, 1, 2)
    for port in [80u16, 8080, 50001] {
        let url = build_pac_data_url(port, &["localhost".to_string()]);
        assert!(url.starts_with("data:application/x-ns-proxy-autoconfig;base64,"));
    }
    let url_short = build_pac_data_url(1, &["a".to_string()]);
    let url_mid = build_pac_data_url(1, &["ab".to_string()]);
    let url_long = build_pac_data_url(1, &["abc".to_string()]);
    assert!(url_short.len() > 40 && url_mid.len() > 40 && url_long.len() > 40);
}
