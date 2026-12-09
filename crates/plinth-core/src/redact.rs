//! Addresses in messages.
//!
//! A person (or an agent) may pass an address that carries a secret: `http://user:password@proxy:8080`, a path or query with
//! a token. An error message that repeats the address puts that secret in a console, a log or a JSON line. Messages use
//! [`url_for_message`] instead: it keeps the scheme, host and port, which is what helps to find the mistake, and drops the user
//! name, password, path, query and fragment. Text that is not an address at all becomes a fixed phrase, so no part of it is
//! repeated.

/// `scheme://host[:port]` of `s`, without user info, path, query and fragment. `<not a valid address>` when `s` has no
/// `scheme://host` shape.
pub fn url_for_message(s: &str) -> String {
    const NOT_AN_ADDRESS: &str = "<not a valid address>";
    let s = s.trim();
    let Some((scheme, rest)) = s.split_once("://") else { return NOT_AN_ADDRESS.into() };
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return NOT_AN_ADDRESS.into();
    }
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    // everything before the last '@' is user info
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let port_ok = |p: &str| p.is_empty() || p.chars().all(|c| c.is_ascii_digit());
    let plausible = !host_port.is_empty()
        && host_port.len() <= 260
        && match host_port.strip_prefix('[') {
            Some(v6) => v6.split_once(']').is_some_and(|(ip, after)| ip.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') && (after.is_empty() || after.strip_prefix(':').is_some_and(port_ok))),
            None => {
                let (h, p) = host_port.rsplit_once(':').unwrap_or((host_port, ""));
                !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')) && port_ok(p)
            }
        };
    if !plausible {
        return NOT_AN_ADDRESS.into();
    }
    format!("{}://{}", scheme.to_ascii_lowercase(), host_port)
}

/// `scheme://host[:port]/path` of `s`, without user info, query and fragment: the address as it stands,
/// for recording where a request actually ended up (a mirror answers some paths with a 308 to the
/// official host, and a failed download is undiagnosable without naming that final address).
/// Credentials never survive; anything that is not a plausible address becomes a fixed phrase.
pub fn url_shape_for_diagnostics(s: &str) -> String {
    const NOT_AN_ADDRESS: &str = "<not a valid address>";
    let s = s.trim();
    let Some((scheme, rest)) = s.split_once("://") else { return NOT_AN_ADDRESS.into() };
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return NOT_AN_ADDRESS.into();
    }
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let authority = authority.split(['?', '#']).next().unwrap_or(authority);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let port_ok = |p: &str| p.is_empty() || p.chars().all(|c| c.is_ascii_digit());
    let plausible = !host_port.is_empty()
        && host_port.len() <= 260
        && match host_port.strip_prefix('[') {
            Some(v6) => v6.split_once(']').is_some_and(|(ip, after)| ip.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') && (after.is_empty() || after.strip_prefix(':').is_some_and(port_ok))),
            None => {
                let (h, p) = host_port.rsplit_once(':').unwrap_or((host_port, ""));
                !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_')) && port_ok(p)
            }
        };
    if !plausible {
        return NOT_AN_ADDRESS.into();
    }
    let path_only = path.split(['?', '#']).next().unwrap_or(path);
    let path_only = if path_only.len() <= 400 && !path_only.chars().any(|c| c.is_control()) { path_only } else { "" };
    format!("{}://{}{}", scheme.to_ascii_lowercase(), host_port, path_only)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_scheme_host_and_port_only() {
        assert_eq!(url_for_message("http://127.0.0.1:7890"), "http://127.0.0.1:7890");
        assert_eq!(url_for_message("http://user:s3cret@proxy.example:8080/path?token=abc#frag"), "http://proxy.example:8080");
        assert_eq!(url_for_message("https://a:b@c@host.test/x"), "https://host.test");
        assert_eq!(url_for_message("socks5://[::1]:1080/x"), "socks5://[::1]:1080");
        assert_eq!(url_for_message("  HTTP://Host.Test  "), "http://Host.Test");
    }

    #[test]
    fn the_diagnostic_shape_keeps_the_path_and_drops_credentials_query_and_fragment() {
        assert_eq!(url_shape_for_diagnostics("https://hf-mirror.com/api/models/a/b?x=1#f"), "https://hf-mirror.com/api/models/a/b");
        assert_eq!(url_shape_for_diagnostics("https://user:pw@huggingface.co/o/r/resolve/main/m.gguf?token=x"), "https://huggingface.co/o/r/resolve/main/m.gguf");
        assert_eq!(url_shape_for_diagnostics("http://127.0.0.1:7890/x"), "http://127.0.0.1:7890/x");
        assert_eq!(url_shape_for_diagnostics("not a url with secret=hunter2"), "<not a valid address>");
    }

    #[test]
    fn anything_else_is_not_repeated() {
        for bad in ["", "not a url with secret=hunter2", "://host", "http://", "http://user:pw@", "http://ho st:80", "http://[zz]:1", "http://h:99x"] {
            let out = url_for_message(bad);
            assert_eq!(out, "<not a valid address>", "{bad:?}");
            assert!(!out.contains("hunter2") && !out.contains("pw"));
        }
    }
}
