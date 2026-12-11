//! Which registry a repository lives on, and how a person's address names it.
//!
//! Hugging Face ids (`owner/name`, `owner/name@revision`, `huggingface.co/...`) keep their
//! historical meaning. ModelScope came later and is addressed three ways:
//!
//! * the page or API address a person copies out of a browser:
//!   `https://modelscope.cn/models/<owner>/<repo>` (optionally `/tree/<revision>`);
//! * a Plinth address: `modelscope:<owner>/<repo>[@revision]`;
//! * the repository id ModelScope itself calls a model repo: `modelrepo:<owner>/<repo>`.
//!
//! A bare `owner/name` names no registry. It is resolved by the settings' source order, with
//! Hugging Face as the identity authority while it answers ([`RepoAddress::source`] is `None`).
//! An address that names ModelScope explicitly is never silently redirected to a Hugging Face
//! repository of the same name: the explicit prefix is the whole point.

use reqwest::Url;

/// The registry a repository lives on. Serialised as `huggingface` / `modelscope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RepoSource {
    HuggingFace,
    ModelScope,
}

impl Default for RepoSource {
    fn default() -> Self {
        RepoSource::HuggingFace
    }
}

impl RepoSource {
    pub fn as_str(self) -> &'static str {
        match self {
            RepoSource::HuggingFace => "huggingface",
            RepoSource::ModelScope => "modelscope",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            RepoSource::HuggingFace => "Hugging Face",
            RepoSource::ModelScope => "ModelScope",
        }
    }

    pub fn parse(s: &str) -> Option<RepoSource> {
        match s.trim().to_ascii_lowercase().as_str() {
            "huggingface" | "hf" => Some(RepoSource::HuggingFace),
            "modelscope" | "ms" => Some(RepoSource::ModelScope),
            _ => None,
        }
    }
}

/// A repository address as the person wrote it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoAddress {
    /// `None` for a bare `owner/name`: the settings' order decides which registry answers.
    pub source: Option<RepoSource>,
    /// `owner/name`.
    pub repo: String,
    /// `main` when the address names none. ModelScope lists `main` at `master`.
    pub revision: String,
}

/// Parse a repository address (or `owner/name`) into its registry, id and revision.
pub fn parse_repo_address(input: &str) -> Result<RepoAddress, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err("a repository address must not be empty".into());
    }
    let (source, rest) = if let Some(r) = strip_prefix_ci(raw, "modelscope:") {
        (Some(RepoSource::ModelScope), r)
    } else if let Some(r) = strip_prefix_ci(raw, "modelrepo:") {
        (Some(RepoSource::ModelScope), r)
    } else if let Some(r) = strip_prefix_ci(raw, "huggingface:") {
        (Some(RepoSource::HuggingFace), r)
    } else if let Some(r) = strip_prefix_ci(raw, "hf:") {
        (Some(RepoSource::HuggingFace), r)
    } else {
        (None, raw)
    };
    // A no-scheme browser address (`modelscope.cn/models/...`) gets its scheme back so it parses
    // as a URL rather than as a malformed owner/name.
    let low = rest.to_ascii_lowercase();
    let with_scheme = if !rest.contains("://")
        && (low.starts_with("modelscope.cn/")
            || low.starts_with("www.modelscope.cn/")
            || low.starts_with("huggingface.co/")
            || low.starts_with("hf-mirror.com/"))
    {
        format!("https://{rest}")
    } else {
        rest.to_string()
    };
    if with_scheme.contains("://") {
        return parse_url(&with_scheme, source).ok_or_else(|| format!("{input:?} is not a repository address Plinth recognises"));
    }
    // `modelrepo/owner/name` is the long spelling of the `modelrepo:` prefix.
    let (source, rest) = match strip_prefix_ci(rest, "modelrepo/") {
        Some(r) => (Some(RepoSource::ModelScope), r),
        None => (source, rest),
    };
    let (repo, revision) = split_repo_rev(rest)?;
    Ok(RepoAddress { source, repo, revision })
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    s.get(..prefix.len()).filter(|p| p.eq_ignore_ascii_case(prefix)).map(|_| &s[prefix.len()..])
}

fn parse_url(s: &str, hinted: Option<RepoSource>) -> Option<RepoAddress> {
    let url = Url::parse(s).ok()?;
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let source = match host.as_str() {
        "huggingface.co" | "hf-mirror.com" | "www.huggingface.co" => RepoSource::HuggingFace,
        "modelscope.cn" | "www.modelscope.cn" | "modelscope.com" => RepoSource::ModelScope,
        _ => return None,
    };
    if hinted.is_some_and(|h| h != source) {
        // A prefix that contradicts the host is a typo, not a request to cross registries.
        return None;
    }
    let segments: Vec<String> = url.path_segments()?.filter(|p| !p.is_empty()).map(str::to_string).collect();
    // `modelscope.cn/models/<owner>/<repo>` and `huggingface.co/<owner>/<repo>`.
    let start = match source {
        RepoSource::ModelScope if segments.first().is_some_and(|s| s == "models") => 1,
        RepoSource::ModelScope => return None,
        RepoSource::HuggingFace => 0,
    };
    let repo = format!("{}/{}", segments.get(start)?, segments.get(start + 1)?);
    let repo = validate_repo(&repo).ok()?;
    let mut revision = "main".to_string();
    if let Some(kind) = segments.get(start + 2) {
        if matches!(kind.as_str(), "tree" | "blob" | "resolve") {
            if let Some(rev) = segments.get(start + 3) {
                revision = rev.clone();
            }
        }
    }
    // ModelScope's file page keeps the revision in the query (`?Revision=master`).
    if source == RepoSource::ModelScope {
        if let Some(rev) = url.query_pairs().find_map(|(k, v)| (k.eq_ignore_ascii_case("revision") && !v.is_empty()).then_some(v.into_owned())) {
            revision = rev;
        }
    }
    Some(RepoAddress { source: Some(source), repo, revision })
}

/// Split `owner/name@revision` (the historical rule) and validate the id.
pub fn split_repo_rev(input: &str) -> Result<(String, String), String> {
    let s = input.trim().trim_matches('/');
    let (repo, rev) = match s.split_once('@') {
        Some((r, v)) if !v.is_empty() => (r, v),
        Some((r, _)) => (r, "main"),
        None => (s, "main"),
    };
    let repo = validate_repo(repo)?;
    Ok((repo, rev.to_string()))
}

fn validate_repo(repo: &str) -> Result<String, String> {
    let parts: Vec<&str> = repo.split('/').collect();
    let ok = parts.len() == 2
        && parts.iter().all(|p| {
            !p.is_empty()
                && !p.starts_with('.')
                && !p.ends_with('.')
                && p.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        });
    if !ok {
        return Err(format!("{repo:?} is not a repository id (expected owner/name)"));
    }
    Ok(repo.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hugging_face_addresses_keep_their_meaning() {
        for input in ["Qwen/Qwen3-8B-GGUF", "Qwen/Qwen3-8B-GGUF@v1", "https://huggingface.co/Qwen/Qwen3-8B-GGUF", "https://hf-mirror.com/Qwen/Qwen3-8B-GGUF/tree/main"] {
            let a = parse_repo_address(input).unwrap();
            assert_eq!(a.repo, "Qwen/Qwen3-8B-GGUF", "{input}");
            assert_eq!(a.source, if input.contains("://") { Some(RepoSource::HuggingFace) } else { None }, "{input}");
        }
        assert_eq!(parse_repo_address("https://huggingface.co/a/b/tree/v2").unwrap().revision, "v2");
        assert_eq!(parse_repo_address("a/b@abc").unwrap().revision, "abc");
    }

    #[test]
    fn modelscope_pages_and_prefixes_name_the_modelscope_registry() {
        let cases = [
            "https://modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF",
            "modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF",
            "modelscope:Qwen/Qwen2.5-0.5B-Instruct-GGUF",
            "modelrepo:Qwen/Qwen2.5-0.5B-Instruct-GGUF",
            "modelrepo/Qwen/Qwen2.5-0.5B-Instruct-GGUF",
        ];
        for input in cases {
            let a = parse_repo_address(input).unwrap();
            assert_eq!(a.source, Some(RepoSource::ModelScope), "{input}");
            assert_eq!(a.repo, "Qwen/Qwen2.5-0.5B-Instruct-GGUF", "{input}");
            assert_eq!(a.revision, "main", "{input}");
        }
        let a = parse_repo_address("https://modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF/tree/v1.2").unwrap();
        assert_eq!(a.revision, "v1.2");
        let a = parse_repo_address("https://modelscope.cn/models/Qwen/Qwen2.5-0.5B-Instruct-GGUF/file?Revision=master&FilePath=a.gguf").unwrap();
        assert_eq!(a.revision, "master", "the file page names its revision in the query");
        assert_eq!(parse_repo_address("modelscope:Qwen/Qwen2.5@0123abc").unwrap().revision, "0123abc");
    }

    #[test]
    fn a_bare_id_names_no_registry_and_a_contradictory_prefix_is_refused() {
        assert_eq!(parse_repo_address("Qwen/Qwen3-8B-GGUF").unwrap().source, None);
        assert!(parse_repo_address("modelscope:huggingface.co/a/b").is_err());
        assert!(parse_repo_address("hf:modelscope.cn/models/a/b").is_err());
        assert!(parse_repo_address("https://example.com/a/b").is_err());
        assert!(parse_repo_address("modelscope.cn/a/b").is_err(), "a ModelScope address without /models is not a model repo");
        assert!(parse_repo_address("not a repo").is_err());
        assert!(parse_repo_address("").is_err());
    }

    #[test]
    fn sources_have_stable_words() {
        for s in [RepoSource::HuggingFace, RepoSource::ModelScope] {
            assert_eq!(RepoSource::parse(s.as_str()), Some(s));
            assert!(!s.label().is_empty());
        }
        assert_eq!(RepoSource::parse("MS"), Some(RepoSource::ModelScope));
        assert_eq!(RepoSource::parse("nonsense"), None);
    }
}
