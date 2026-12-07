//! The one rule for where a Hugging Face token may be sent.
//!
//! The token goes only to `https://huggingface.co` (default port, no user name or password in the address),
//! decided for each request URL and again for every redirect hop. Plain HTTP, sub-domains, mirrors and custom
//! sources get no credentials. The hub client, the runtime downloader and the engine downloader all call
//! [`TokenOrigins::allows`], so the three layers cannot drift apart.
//!
//! The caller parses its URL (any URL type) and passes the parts; this crate has no URL parser. Parse
//! the URL first: comparing strings (prefix, suffix, `split("://")`) is how `https://huggingface.co.evil.test`
//! and `https://huggingface.co@evil.test` slip through.

/// The only origin that gets a Hugging Face token by default.
pub const OFFICIAL_ORIGIN: &str = "https://huggingface.co";

/// `(scheme, host, port)`, host in lower case, port always set (the scheme's default when the URL has none).
pub type Origin = (String, String, u16);

/// Host names that mean this machine. Plain `http` is accepted for these only, and only as an extra origin (tests).
pub fn is_loopback_host(host: &str) -> bool {
    matches!(host.to_ascii_lowercase().as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1")
}

/// Parse `scheme://host[:port]` (no path) into an origin. `https` always; `http` for a loopback host only.
/// Returns `None` for anything else.
pub fn parse_origin(s: &str) -> Option<Origin> {
    let (scheme, rest) = s.split_once("://")?;
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || rest.contains(['/', '?', '#', '@']) {
        return None;
    }
    let scheme = scheme.to_ascii_lowercase();
    let default = match scheme.as_str() {
        "https" => 443,
        "http" => 80,
        _ => return None,
    };
    // `[::1]:8080` keeps the brackets in the host, a plain host splits at the last colon
    let (host, port) = match rest.rfind(':') {
        Some(i) if !rest[i..].contains(']') => (&rest[..i], rest[i + 1..].parse::<u16>().ok()?),
        _ => (rest, default),
    };
    let host = host.to_ascii_lowercase();
    if host.is_empty() || (scheme == "http" && !is_loopback_host(&host)) {
        return None;
    }
    Some((scheme, host, port))
}

/// The origins that may receive the token.
#[derive(Debug, Clone, PartialEq)]
pub struct TokenOrigins {
    list: Vec<Origin>,
}

impl Default for TokenOrigins {
    /// Hugging Face's own HTTPS address only.
    fn default() -> Self {
        TokenOrigins { list: vec![parse_origin(OFFICIAL_ORIGIN).expect("the official origin parses")] }
    }
}

impl TokenOrigins {
    /// The official origin plus `extra` (`http://127.0.0.1:1234` for a local fake server in a test). An entry that is
    /// not `https` or a loopback `http` origin is dropped.
    pub fn with_extra<S: AsRef<str>>(extra: &[S]) -> Self {
        let mut t = TokenOrigins::default();
        for e in extra {
            if let Some(o) = parse_origin(e.as_ref()) {
                if !t.list.contains(&o) {
                    t.list.push(o);
                }
            }
        }
        t
    }

    /// Exactly these origins (a configuration list that already holds the official one).
    pub fn only<S: AsRef<str>>(origins: &[S]) -> Self {
        TokenOrigins { list: origins.iter().filter_map(|o| parse_origin(o.as_ref())).collect() }
    }

    /// May the token go to the URL with these parts? `port` is the URL's port or the scheme's default,
    /// `has_userinfo` is true when the address carries a user name or password.
    pub fn allows(&self, scheme: &str, host: &str, port: Option<u16>, has_userinfo: bool) -> bool {
        let Some(port) = port else { return false };
        !has_userinfo && self.list.iter().any(|(s, h, p)| s.eq_ignore_ascii_case(scheme) && h.eq_ignore_ascii_case(host) && *p == port)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(scheme: &str, host: &str, port: u16) -> bool {
        TokenOrigins::default().allows(scheme, host, Some(port), false)
    }

    #[test]
    fn only_the_official_https_origin_is_allowed() {
        assert!(d("https", "huggingface.co", 443));
        assert!(d("HTTPS", "HuggingFace.CO", 443));
        for (s, h, p) in [
            ("http", "huggingface.co", 80),
            ("http", "huggingface.co", 443),
            ("https", "huggingface.co", 444),
            ("https", "cdn-lfs.huggingface.co", 443),
            ("https", "hf.co", 443),
            ("https", "hf-mirror.com", 443),
            ("https", "huggingface.co.evil.test", 443),
            ("https", "huggingface.co.", 443),
            ("https", "evilhuggingface.co", 443),
            ("https", "127.0.0.1", 443),
        ] {
            assert!(!d(s, h, p), "{s}://{h}:{p}");
        }
        assert!(!TokenOrigins::default().allows("https", "huggingface.co", Some(443), true), "user name in the address");
        assert!(!TokenOrigins::default().allows("https", "huggingface.co", None, false), "no port, no decision");
    }

    #[test]
    fn extra_origins_are_https_or_loopback_http_only() {
        let t = TokenOrigins::with_extra(&["http://127.0.0.1:5", "http://example.com", "https://example.org", "ftp://x", "http://127.0.0.1:5/path"]);
        assert!(t.allows("http", "127.0.0.1", Some(5), false));
        assert!(!t.allows("http", "127.0.0.1", Some(6), false));
        assert!(!t.allows("http", "example.com", Some(80), false), "plain http to a remote host");
        assert!(t.allows("https", "example.org", Some(443), false));
        assert!(t.allows("https", "huggingface.co", Some(443), false));
        assert_eq!(parse_origin("http://[::1]:9"), Some(("http".into(), "[::1]".into(), 9)));
        assert_eq!(parse_origin("https://user@huggingface.co"), None);
    }
}
