//! Address checks that look at the parsed address (scheme and host compared exactly), never at a text prefix.
//! `http://127.0.0.1.evil.test` and `https://x@127.0.0.1` pass a prefix test and are not this machine.

use reqwest::Url;

/// `https` anywhere, or plain `http` to this machine only (`127.0.0.1`, `::1`, `localhost`). No credentials in the address.
pub fn https_or_loopback_http(url: &str) -> bool {
    let Ok(u) = Url::parse(url.trim()) else { return false };
    if !u.username().is_empty() || u.password().is_some() {
        return false;
    }
    match u.scheme() {
        "https" => u.host_str().is_some_and(|h| !h.is_empty()),
        "http" => host_is_loopback(&u),
        _ => false,
    }
}

/// The host is this machine: `localhost` or a loopback IP address.
pub fn host_is_loopback(u: &Url) -> bool {
    let Some(h) = u.host_str() else { return false };
    let h = h.trim_start_matches('[').trim_end_matches(']');
    h.eq_ignore_ascii_case("localhost") || h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_and_host_are_compared_exactly() {
        for ok in ["https://example.org/a.json", "http://127.0.0.1:8123/x", "http://localhost/x", "http://[::1]:9/x", "HTTPS://Example.org/"] {
            assert!(https_or_loopback_http(ok), "{ok}");
        }
        for bad in [
            "http://example.com/x",
            "http://127.0.0.1.evil.test/x",
            "http://localhost.evil.test/x",
            "http://127.0.0.1@evil.test/x",
            "https://user:pw@example.org/x",
            "http://localhost:80@evil.test/",
            "ftp://127.0.0.1/x",
            "file:///C:/x",
            "javascript:alert(1)",
            "https://",
            "",
            "127.0.0.1",
        ] {
            assert!(!https_or_loopback_http(bad), "{bad}");
        }
    }
}
