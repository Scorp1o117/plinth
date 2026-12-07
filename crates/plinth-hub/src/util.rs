//! Small helpers shared by the modules.

/// Percent-encode a URL path or query component. `/` is kept when `keep_slash` is set.
pub fn pct_encode(s: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved || (keep_slash && b == b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Split `owner/name@revision` into `(repo, revision)`; the revision defaults to `main`.
pub fn split_repo_rev(input: &str) -> Result<(String, String), String> {
    let s = input.trim();
    let s = s
        .strip_prefix("https://huggingface.co/")
        .or_else(|| s.strip_prefix("https://hf-mirror.com/"))
        .unwrap_or(s);
    let (repo, rev) = match s.split_once('@') {
        Some((r, v)) if !v.is_empty() => (r, v),
        Some((r, _)) => (r, "main"),
        None => (s, "main"),
    };
    let repo = repo.trim_matches('/');
    let ok = repo.split('/').count() == 2
        && repo.split('/').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')));
    if !ok {
        return Err(format!("{input:?} is not a Hugging Face repo id (expected owner/name or owner/name@revision)"));
    }
    Ok((repo.to_string(), rev.to_string()))
}

/// Binary size, one decimal, for messages ("12.3 GiB").
pub fn human_bytes(n: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < U.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", U[i])
    }
}

pub const GIB: u64 = 1 << 30;
pub const MIB: u64 = 1 << 20;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes() {
        assert_eq!(pct_encode("refs/pr/1", false), "refs%2Fpr%2F1");
        assert_eq!(pct_encode("a b/c+d.gguf", true), "a%20b/c%2Bd.gguf");
        assert_eq!(pct_encode("Q4_K_M-é", true), "Q4_K_M-%C3%A9");
    }

    #[test]
    fn repo_ids() {
        assert_eq!(split_repo_rev("unsloth/gemma-3-270m-it-GGUF").unwrap(), ("unsloth/gemma-3-270m-it-GGUF".into(), "main".into()));
        assert_eq!(split_repo_rev("a/b@abc123").unwrap().1, "abc123");
        assert_eq!(split_repo_rev("https://huggingface.co/a/b").unwrap().0, "a/b");
        assert_eq!(split_repo_rev("a/b@").unwrap().1, "main");
        assert!(split_repo_rev("justname").is_err());
        assert!(split_repo_rev("a/b/c").is_err());
        assert!(split_repo_rev("a/b c").is_err());
    }

    #[test]
    fn sizes() {
        assert_eq!(human_bytes(512), "512 B");
        assert_eq!(human_bytes(3 * GIB / 2), "1.5 GiB");
    }
}
