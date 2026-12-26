//! Host normalisation: the one place a raw host string becomes a [`DomainName`].
//!
//! Pure and always compiled. Every host-based decision of this crate goes through
//! [`normalize_host`], so a host that cannot be normalised is never central and never a tenant.

use laravel::http::Request;

use crate::domain::DomainName;

/// Longest port, in digits, that [`normalize_host`] strips (the framework allows five too).
const MAX_PORT_DIGITS: usize = 5;

/// What `Request::host` reports when the request has no usable host.
const LOCALHOST: &str = "localhost";

/// The proxy header the framework's `Request::host` prefers over `Host`.
const X_FORWARDED_HOST: &str = "x-forwarded-host";

/// The authority of a URL such as `https://example.com:8080/x`: what is between the scheme and
/// the path. A value without a scheme is read as an authority.
#[cfg(any(feature = "postgres", feature = "mysql", feature = "sqlite"))]
pub(crate) fn authority(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or_default()
}

/// Normalises the host of a request into a [`DomainName`], or `None` when it is not a plain
/// ASCII host name.
///
/// In order:
///
/// 1. ASCII whitespace around the value is trimmed.
/// 2. **One** trailing `:<digits>` port (one to five digits) is removed.
/// 3. **One** trailing dot is removed; a second one makes the host invalid.
/// 4. [`DomainName::parse`] lowercases the value and accepts only `[a-z0-9-]` labels separated by
///    dots, which rejects an IPv6 literal, userinfo (`@`), a path (`/`), a backslash, NUL and
///    every other control or non-ASCII character.
///
/// IPv4 literals (`127.0.0.1`) are valid [`DomainName`]s and are returned as they are; IPv6
/// literals (`[::1]`) never are. Only ASCII hosts are supported: an internationalised host must
/// arrive as punycode (`xn--..`), and a Unicode host is `None`.
///
/// The function never panics, for any input, and `normalize_host(name.as_str())` returns `name`
/// again.
#[must_use]
pub fn normalize_host(raw: &str) -> Option<DomainName> {
    let host = raw.trim_matches(|c: char| c.is_ascii_whitespace());
    let host = strip_port(host);
    // Exactly one trailing dot goes; a second one is an empty label and must stay invalid, but
    // `DomainName::parse` would drop it as well, so it is rejected here.
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.is_empty() || host.ends_with('.') || host.starts_with('[') {
        return None;
    }
    DomainName::parse(host).ok()
}

/// The normalised host of `request`, as [`Request::host`] reports it, or `None` when there is no
/// usable host. Every host decision of this crate starts here.
///
/// [`Request::host`] reads the `Host` header, or the URI authority, and falls back to the literal
/// `localhost` when neither is a valid host (an empty `Host`, `Host: a@b`, no `Host` at all).
/// That fallback must never be mistaken for a real host: it would make a request without a
/// usable host look like the central domain or a tenant domain of `localhost` on a development
/// machine. So `localhost` is accepted only when the `Host` header or the URI authority really
/// names it; any other `localhost` (which includes one that a trusted proxy forwarded) is `None`,
/// which callers treat as "not found".
///
/// Nothing is read from a forwarded header here: `Request::host` is the single source of the
/// host, and the framework's kernel has already removed the forwarded headers of every peer that
/// is not a configured trusted proxy.
#[must_use]
pub(crate) fn request_host(request: &Request) -> Option<DomainName> {
    let host = normalize_host(&request.host())?;
    if host.as_str() == LOCALHOST && !names_localhost(request) {
        return None;
    }
    Some(host)
}

/// Whether the request names its host more than once in ways that disagree: a repeated `Host`
/// header (RFC 9112 requires exactly one), or a `Host` header that differs from the URI
/// authority after normalisation. The authority comes from an absolute-form request line in
/// HTTP/1.1. The framework's own server never speaks HTTP/2
/// (`laravel-rust-0.5.0/src/foundation/connections.rs:79`), so the `:authority` case applies only
/// when something in front of the app delivers an HTTP/2 request, for example an app-provided
/// server. Behind an HTTP/2 proxy, the app sees HTTP/1.1 from the proxy. A proxy or CDN may
/// route or authenticate on the other value, so such a request is refused (fail closed) rather
/// than served by one of them.
/// One side that does not parse while the other does is a disagreement too.
///
/// `X-Forwarded-Host` (which only reaches here from a trusted proxy: the kernel strips it from
/// every other peer) must be one value on one line. The framework uses the first line and the
/// first entry of a list, which is the client's own value behind a proxy that appends.
pub(crate) fn host_is_ambiguous(request: &Request) -> bool {
    if forwarded_host_is_ambiguous(request) {
        return true;
    }
    let mut headers = request
        .headers()
        .get_all(laravel::http::header::HOST)
        .iter();
    let first = headers.next();
    if headers.next().is_some() {
        return true;
    }
    let (Some(header), Some(authority)) = (first, request.uri().authority()) else {
        return false;
    };
    let header = header.to_str().ok().and_then(normalize_host);
    header != normalize_host(authority.as_str())
}

/// More than one `X-Forwarded-Host` line, or a comma-separated list in one line.
fn forwarded_host_is_ambiguous(request: &Request) -> bool {
    let mut lines = request.headers().get_all(X_FORWARDED_HOST).iter();
    let Some(first) = lines.next() else {
        return false;
    };
    lines.next().is_some() || first.as_bytes().contains(&b',')
}

/// Whether the `Host` header or the URI authority of `request` is `localhost`.
fn names_localhost(request: &Request) -> bool {
    let header = request
        .headers()
        .get(laravel::http::header::HOST)
        .and_then(|value| value.to_str().ok());
    let authority = request
        .uri()
        .authority()
        .map(|authority| authority.as_str());
    [header, authority]
        .into_iter()
        .flatten()
        .filter_map(normalize_host)
        .any(|name| name.as_str() == LOCALHOST)
}

/// `host` without one trailing `:<1 to 5 digits>`; anything else after the last colon stays, and
/// [`DomainName::parse`] then rejects the colon.
fn strip_port(host: &str) -> &str {
    match host.rsplit_once(':') {
        Some((name, port))
            if (1..=MAX_PORT_DIGITS).contains(&port.len())
                && port.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            name
        }
        _ => host,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use super::{host_is_ambiguous, normalize_host, request_host};
    use crate::resolve::testing::{forwarded, forwarded_lines, raw, request, without_host};

    #[test]
    fn a_repeated_host_header_is_ambiguous() {
        assert!(host_is_ambiguous(&raw(
            "/",
            &["acme.app.test", "globex.app.test"]
        )));
        // Even two equal values: RFC 9112 requires exactly one Host.
        assert!(host_is_ambiguous(&raw(
            "/",
            &["acme.app.test", "acme.app.test"]
        )));
    }

    #[test]
    fn a_host_that_disagrees_with_the_uri_authority_is_ambiguous() {
        let disagree = raw("http://acme.app.test/x", &["globex.app.test"]);
        assert!(host_is_ambiguous(&disagree));
        // One side that does not parse is a disagreement too (fail closed).
        assert!(host_is_ambiguous(&raw(
            "http://acme.app.test/x",
            &["a@b.test"]
        )));
        assert!(host_is_ambiguous(&raw(
            "http://[::1]/x",
            &["acme.app.test"]
        )));
    }

    #[test]
    fn a_forwarded_host_list_or_repeated_line_is_ambiguous() {
        // An appending proxy puts the client's own value first, and the framework uses it.
        for request in [
            forwarded("app.test", "globex.app.test, acme.app.test"),
            forwarded("app.test", "globex.app.test,acme.app.test"),
            forwarded("app.test", ", acme.app.test"),
            forwarded_lines("app.test", &["globex.app.test", "acme.app.test"]),
            forwarded_lines("app.test", &["acme.app.test", "acme.app.test"]),
        ] {
            assert!(host_is_ambiguous(&request), "{:?}", request.headers());
        }
        // One forwarded value is what a trusted, overwriting proxy sends.
        assert!(!host_is_ambiguous(&forwarded("app.test", "acme.app.test")));
    }

    #[test]
    fn agreeing_or_single_sources_are_not_ambiguous() {
        for request in [
            request("acme.app.test"),
            without_host(),
            raw("http://acme.app.test/x", &[]),
            // Case, port and a trailing dot are normalised before comparing.
            raw("http://ACME.app.test:8080/x", &["acme.app.test."]),
            forwarded("app.test", "acme.app.test"),
        ] {
            assert!(!host_is_ambiguous(&request), "{:?}", request.uri());
        }
    }

    fn host(raw: &str) -> Option<String> {
        normalize_host(raw).map(|name| name.as_str().to_owned())
    }

    #[test]
    fn lowercases_and_strips_port_and_trailing_dot() {
        assert_eq!(host("Acme.App.TEST").as_deref(), Some("acme.app.test"));
        assert_eq!(host("acme.app.test:8000").as_deref(), Some("acme.app.test"));
        assert_eq!(host("acme.app.test.").as_deref(), Some("acme.app.test"));
        assert_eq!(host("ACME.app.test.:443").as_deref(), Some("acme.app.test"));
        assert_eq!(host("  acme.app.test \t").as_deref(), Some("acme.app.test"));
        assert_eq!(host("127.0.0.1:8080").as_deref(), Some("127.0.0.1"));
        assert_eq!(host("localhost").as_deref(), Some("localhost"));
        assert_eq!(
            host("xn--caf-dma.test").as_deref(),
            Some("xn--caf-dma.test")
        );
    }

    #[test]
    fn rejects_empty_and_whitespace_only() {
        for raw in ["", " ", "\t\r\n", ".", ":80", " :80", "..", " . "] {
            assert!(normalize_host(raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn rejects_ipv6_literals() {
        for raw in [
            "[::1]",
            "[::1]:8000",
            "[2001:db8::1]",
            "::1",
            "[",
            "[]",
            "[::ffff:1.2.3.4]",
        ] {
            assert!(normalize_host(raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn rejects_userinfo_paths_and_backslashes() {
        for raw in [
            "a@b.test",
            "evil.test:@app.test",
            "app.test@evil.test",
            "a.test/x",
            "a.test/",
            "http://a.test",
            "a\\.test",
            "a.test\\x",
            "a.test?x",
            "a.test#x",
            "*.a.test",
        ] {
            assert!(normalize_host(raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn rejects_nul_and_control_characters() {
        for raw in [
            "a\0.test",
            "a.test\0",
            "\0",
            "a\u{1}.test",
            "a.\u{7f}test",
            "a.te\nst",
            "a.te st",
            "a\u{b}.test",
            "a.test\r\nHost: b.test",
        ] {
            assert!(normalize_host(raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn rejects_a_second_port_or_a_non_numeric_port() {
        for raw in [
            "a.test:80:90",
            "a.test:abc",
            "a.test:",
            "a.test:80.",
            "a.test:-1",
            "a.test:+1",
            "a.test:123456",
            "a.test::80",
            "a.test:8 0",
        ] {
            assert!(normalize_host(raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn rejects_a_second_trailing_dot_and_empty_labels() {
        for raw in [
            "a.test..",
            "a.test..:80",
            "a..test",
            ".a.test",
            "-a.test",
            "a-.test",
            "a_b.test",
        ] {
            assert!(normalize_host(raw).is_none(), "{raw:?}");
        }
    }

    #[test]
    fn keeps_internationalised_labels_out() {
        for raw in [
            "caf\u{e9}.test",
            "\u{43a}\u{43e}\u{442}.test",
            "a.t\u{ff45}st",
            "\u{1f600}.test",
        ] {
            assert!(normalize_host(raw).is_none(), "{raw:?}");
        }
        // The punycode form of the same name is accepted.
        assert!(normalize_host("xn--caf-dma.test").is_some());
    }

    /// Hostile and odd inputs: control characters, separators in every position, numeric names,
    /// multi-byte characters and escape sequences.
    const HOSTILE: [&str; 52] = [
        "",
        " ",
        "\0",
        "\u{ffff}",
        "\u{10ffff}",
        ":",
        "::",
        ":::",
        "[",
        "]",
        "[]",
        "[:",
        ":]",
        ".",
        "..",
        "...",
        "a.",
        ".a",
        "a:",
        ":a",
        "a:1:",
        "a:1:1",
        "@",
        "@@",
        "/",
        "//",
        "\\",
        "a@",
        "@a",
        "a/",
        "/a",
        "%00",
        "%2e%2e",
        "a%2eb",
        "\r",
        "\n",
        "\r\n",
        "\t",
        "\u{85}",
        "\u{a0}",
        "\u{200b}",
        "\u{202e}",
        "xn--",
        "xn--xn--",
        "-",
        "--",
        "a-",
        "-a",
        "1",
        "999",
        "1.2.3.4.5.6.7.8",
        "a.test:99999999999999999999",
    ];

    #[test]
    fn never_panics_on_arbitrary_input() {
        let long_label = format!("{}.test", "a".repeat(5000));
        let many_dots = ".".repeat(5000);
        let many_colons = ":".repeat(5000);
        let huge = [
            long_label.as_str(),
            many_dots.as_str(),
            many_colons.as_str(),
        ];
        assert!(HOSTILE.len() + huge.len() >= 40);
        for raw in HOSTILE.into_iter().chain(huge) {
            let _ = normalize_host(raw);
        }
    }

    #[test]
    fn idempotent_on_normalised_output() {
        for raw in [
            "Acme.App.TEST.:80",
            "127.0.0.1:1",
            "localhost",
            "XN--CAF-DMA.test",
            "a-b.c-d.test",
        ] {
            let once = normalize_host(raw).unwrap();
            let twice = normalize_host(once.as_str()).unwrap();
            assert_eq!(once, twice, "{raw:?}");
        }
    }

    fn named(request: &laravel::http::Request) -> Option<String> {
        request_host(request).map(|name| name.as_str().to_owned())
    }

    #[test]
    fn request_host_normalises_the_host_header() {
        assert_eq!(
            named(&request("Acme.App.TEST:8000")).as_deref(),
            Some("acme.app.test")
        );
        assert_eq!(named(&request("127.0.0.1")).as_deref(), Some("127.0.0.1"));
        assert!(named(&request("[::1]:8000")).is_none());
    }

    #[test]
    fn request_host_rejects_the_frameworks_localhost_fallback() {
        // `Request::host` reports `localhost` for each of these, but none of them names it.
        let fallback = [
            request(""),
            request("a@b.test"),
            request("evil.test:@app.test"),
            request("a.test/x"),
            request("a.test:abc"),
            without_host(),
        ];
        for request in &fallback {
            assert_eq!(request.host(), "localhost");
            assert!(request_host(request).is_none());
        }
    }

    #[test]
    fn request_host_accepts_a_localhost_the_client_really_named() {
        for host in ["localhost", "LOCALHOST:8000", "localhost."] {
            assert_eq!(
                named(&request(host)).as_deref(),
                Some("localhost"),
                "{host}"
            );
        }
    }

    #[test]
    fn request_host_refuses_a_localhost_that_only_a_forwarded_header_names() {
        // Behind a trusted proxy the kernel keeps `X-Forwarded-Host`. A forwarded `localhost`
        // that the `Host` header does not back is treated as the fallback: fail closed.
        let request = forwarded("proxy.internal", "localhost");
        assert_eq!(request.host(), "localhost");
        assert!(request_host(&request).is_none());
        // A normal forwarded host is the host.
        let request = forwarded("proxy.internal", "acme.app.test");
        assert_eq!(named(&request).as_deref(), Some("acme.app.test"));
    }
}
