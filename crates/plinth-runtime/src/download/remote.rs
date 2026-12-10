//! HTTP plumbing shared by the downloader and the CLI: client, URLs, file lookup.

use std::sync::Once;
use std::time::Duration;

use reqwest::header::{HeaderValue, AUTHORIZATION, RANGE};
use reqwest::{Client, RequestBuilder, Url};
use serde::{Deserialize, Serialize};

use plinth_core::origin::TokenOrigins;

use crate::error::{Error, Result};

static TLS_PROVIDER: Once = Once::new();

/// The only origins that may receive the Hugging Face token. A mirror, any other URL and every
/// cross-origin redirect target get requests without credentials.
pub const TOKEN_ORIGINS: [&str; 1] = [plinth_core::origin::OFFICIAL_ORIGIN];

/// The only origin that may receive a ModelScope token by default (issue #80). A custom ModelScope base
/// (a loopback fake server in tests) replaces it in [`HttpConfig::modelscope_token_origins`].
pub const MODELSCOPE_TOKEN_ORIGINS: [&str; 1] = ["https://modelscope.cn"];

/// Network settings for one client.
#[derive(Debug, Clone)]
pub struct HttpConfig {
    pub proxy: Option<String>,
    /// Sent per request, and only to [`token_origins`](Self::token_origins); never a client default.
    pub token: Option<String>,
    /// Origins (`scheme://host[:port]`) that may receive the token. Defaults to [`TOKEN_ORIGINS`].
    /// Plain `http` is accepted for loopback hosts only (tests).
    pub token_origins: Vec<String>,
    /// The ModelScope token (issue #80), kept apart from the Hugging Face one: each goes only to its own
    /// registry's origin, so a download that falls back from one source to the other never offers the
    /// wrong registry's credentials. `None` is the usual case — public ModelScope files need no token.
    pub modelscope_token: Option<String>,
    /// Origins that may receive the ModelScope token. Defaults to [`MODELSCOPE_TOKEN_ORIGINS`]; a
    /// configured ModelScope base replaces it (the downloader derives it from the bases it was given).
    pub modelscope_token_origins: Vec<String>,
    pub connect_timeout: Duration,
    /// A transfer that receives no byte for this long counts as failed (the `hf_xet` stall case).
    pub read_timeout: Duration,
}

impl Default for HttpConfig {
    fn default() -> Self {
        HttpConfig {
            proxy: None,
            token: None,
            token_origins: TOKEN_ORIGINS.iter().map(|s| s.to_string()).collect(),
            modelscope_token: None,
            modelscope_token_origins: MODELSCOPE_TOKEN_ORIGINS.iter().map(|s| s.to_string()).collect(),
            connect_timeout: Duration::from_secs(10),
            read_timeout: Duration::from_secs(30),
        }
    }
}

/// Build the shared client: rustls (ring) with the system certificate store, optional proxy
/// (the system proxy is used when none is set). The client carries no credentials; the token is
/// added per request by [`Authorizer::apply`].
pub fn build_client(cfg: &HttpConfig) -> Result<Client> {
    client_builder(cfg)?.build().map_err(|e| Error::Http(e.to_string()))
}

/// The same client, following no redirects: a lookup that reads the redirect's own headers
/// (`x-linked-etag`) needs the first answer, not the CDN's. Shared by the Hugging Face and
/// ModelScope lookups.
pub fn no_redirect_client(cfg: &HttpConfig) -> Result<Client> {
    client_builder(cfg)?
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| Error::Http(e.to_string()))
}

/// A URL's shape for a diagnostic message (scheme, host, port and path — never userinfo or a query,
/// which is where a signed CDN address keeps its `auth_key`). endpoints print through this helper.
pub fn redact_url_shape(url: &str) -> String {
    plinth_core::redact::url_shape_for_diagnostics(url)
}

fn is_loopback_host(h: &str) -> bool {
    plinth_core::origin::is_loopback_host(h)
}

/// Decides, per request, whether the token may be sent. The rule is `plinth_core::origin::TokenOrigins`, shared with
/// the hub client and the engine downloader; it works on the parsed URL (scheme, host and port compared exactly),
/// so `https://huggingface.co.evil.test` or a userinfo trick does not match.
#[derive(Clone)]
pub struct Authorizer {
    token: Option<HeaderValue>,
    origins: TokenOrigins,
}

impl Authorizer {
    pub fn new(cfg: &HttpConfig) -> Result<Authorizer> {
        Self::from_parts(cfg.token.as_deref(), &cfg.token_origins)
    }

    /// The ModelScope twin of [`new`](Self::new): the ModelScope token, allowed only to ModelScope
    /// origins. Kept a separate value so the two tokens can never be swapped by a fallback.
    pub fn new_ms(cfg: &HttpConfig) -> Result<Authorizer> {
        Self::from_parts(cfg.modelscope_token.as_deref(), &cfg.modelscope_token_origins)
    }

    fn from_parts(token: Option<&str>, origins: &[String]) -> Result<Authorizer> {
        let token = match token {
            Some(t) => {
                let mut v = HeaderValue::from_str(&format!("Bearer {t}")).map_err(|_| Error::Http("invalid token characters".into()))?;
                v.set_sensitive(true);
                Some(v)
            }
            None => None,
        };
        Ok(Authorizer { token, origins: TokenOrigins::only(origins) })
    }

    /// May the token go to this URL?
    pub fn allows(&self, url: &Url) -> bool {
        self.token.is_some()
            && self.origins.allows(url.scheme(), url.host_str().unwrap_or(""), url.port_or_known_default(), !url.username().is_empty() || url.password().is_some())
    }

    /// Add the `Authorization` header to the request when its URL is a token origin.
    pub fn apply(&self, rb: RequestBuilder, url: &Url) -> RequestBuilder {
        match (&self.token, self.allows(url)) {
            (Some(t), true) => rb.header(AUTHORIZATION, t.clone()),
            _ => rb,
        }
    }
}

impl std::fmt::Debug for Authorizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authorizer").field("token", &self.token.as_ref().map(|_| "<hidden>")).field("origins", &self.origins).finish()
    }
}

/// Install the process-wide TLS crypto provider (ring) once. `reqwest` is built without a default
/// provider, so any code that builds a client, even for plain loopback HTTP, calls this first.
pub fn init_tls() {
    TLS_PROVIDER.call_once(|| {
        #[allow(deprecated)] // the replacement needs a crate we do not otherwise use
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn client_builder(cfg: &HttpConfig) -> Result<reqwest::ClientBuilder> {
    init_tls();
    // Fails early on a token that cannot be a header value. Both authorizers are checked here, so a
    // bad ModelScope token is refused at client build time, not in the middle of a download.
    let auth = Authorizer::new(cfg)?;
    let ms_auth = Authorizer::new_ms(cfg)?;
    let mut b = Client::builder()
        .user_agent(concat!("plinth/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(cfg.connect_timeout)
        .read_timeout(cfg.read_timeout)
        // reqwest drops `Authorization` on a redirect to another host or port. This policy also
        // refuses to follow a request that carried the token from https down to plain http.
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 10 {
                return attempt.error("too many redirects");
            }
            let downgrade = attempt.url().scheme() != "https"
                && attempt.previous().iter().any(|p| auth.allows(p) || ms_auth.allows(p));
            if downgrade && !attempt.url().host_str().is_some_and(is_loopback_host) {
                return attempt.error("redirect from the token origin to plain http");
            }
            attempt.follow()
        }));
    if let Some(p) = &cfg.proxy {
        b = b.proxy(reqwest::Proxy::all(p).map_err(|e| Error::Http(format!("bad proxy {}: {}", plinth_core::redact::url_for_message(p), e.without_url())))?);
    }
    Ok(b)
}

pub fn url_with(endpoint: &str, segments: &[&str], tail: &str) -> Result<Url> {
    let mut url = Url::parse(endpoint).map_err(|e| Error::InvalidRequest(format!("endpoint {}: {e}", plinth_core::redact::url_for_message(endpoint))))?;
    {
        let mut seg = url
            .path_segments_mut()
            .map_err(|_| Error::InvalidRequest(format!("endpoint {} cannot have a path", plinth_core::redact::url_for_message(endpoint))))?;
        seg.pop_if_empty();
        for s in segments {
            seg.extend(s.split('/').filter(|p| !p.is_empty()));
        }
        seg.extend(tail.split('/').filter(|p| !p.is_empty()));
    }
    Ok(url)
}

/// `{endpoint}/{repo}/resolve/{revision}/{file}`
pub fn resolve_url(endpoint: &str, repo: &str, revision: &str, file: &str) -> Result<Url> {
    let mut url = url_with(endpoint, &[repo, "resolve"], "")?;
    url.path_segments_mut().expect("checked above").push(revision).extend(file.split('/').filter(|p| !p.is_empty()));
    Ok(url)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoteFile {
    pub size: u64,
    /// SHA-256 of the content. Present for LFS files only; plain git files only have a SHA-1 blob id.
    pub sha256: Option<String>,
    pub endpoint: String,
}

#[derive(Deserialize)]
struct PathInfo {
    path: String,
    size: Option<u64>,
    lfs: Option<LfsInfo>,
}

#[derive(Deserialize)]
struct LfsInfo {
    oid: String,
    size: Option<u64>,
}

/// Ask the endpoints, in order, for the size and SHA-256 of one file: `paths-info` first, then the
/// `x-linked-etag` header of the resolve redirect. Small requests only; nothing is downloaded.
pub async fn lookup_file(cfg: &HttpConfig, endpoints: &[String], repo: &str, revision: &str, file: &str) -> Result<RemoteFile> {
    let mut attempts = Vec::new();
    for ep in endpoints {
        match lookup_file_one(cfg, ep, repo, revision, file).await {
            Ok(f) => return Ok(f),
            Err(e) => attempts.push(format!("{ep}: {e}")),
        }
    }
    Err(Error::AllEndpointsFailed { attempts })
}

/// One Hugging Face endpoint's lookup (see [`lookup_file`]), named so a multi-source lookup can run it
/// per base and say which source failed. The clients are built per call: a lookup is one small request
/// pair, and `source.rs` does the same for ModelScope.
pub async fn lookup_file_one(cfg: &HttpConfig, ep: &str, repo: &str, revision: &str, file: &str) -> std::result::Result<RemoteFile, String> {
    let client = build_client(cfg).map_err(|e| e.to_string())?;
    let auth = Authorizer::new(cfg).map_err(|e| e.to_string())?;
    let no_redirect = no_redirect_client(cfg).map_err(|e| e.to_string())?;
    lookup_one(&auth, &client, &no_redirect, ep, repo, revision, file).await
}

async fn lookup_one(auth: &Authorizer, client: &Client, no_redirect: &Client, ep: &str, repo: &str, revision: &str, file: &str) -> std::result::Result<RemoteFile, String> {
    // 1. paths-info
    let mut url = url_with(ep, &["api", "models", repo, "paths-info"], "").map_err(|e| e.to_string())?;
    url.path_segments_mut().expect("checked").push(revision);
    let body = serde_json::json!({ "paths": [file] });
    let first = match auth.apply(client.post(url.clone()), &url).json(&body).timeout(Duration::from_secs(15)).send().await {
        Ok(r) if r.status().is_success() => match r.json::<Vec<PathInfo>>().await {
            Ok(list) => list.into_iter().find(|p| p.path == file),
            Err(_) => None,
        },
        _ => None,
    };
    if let Some(p) = first {
        if let Some(size) = p.lfs.as_ref().and_then(|l| l.size).or(p.size) {
            let sha = p.lfs.map(|l| l.oid.to_lowercase()).filter(|h| plinth_core::hash::is_valid_sha256(h));
            return Ok(RemoteFile { size, sha256: sha, endpoint: ep.to_string() });
        }
    }

    // 2. HEAD on resolve without following the redirect: x-linked-etag/x-linked-size.
    let url = resolve_url(ep, repo, revision, file).map_err(|e| e.to_string())?;
    let req = auth.apply(no_redirect.head(url.clone()), &url).timeout(Duration::from_secs(15));
    let resp = req.send().await.map_err(|e| e.to_string())?;
    let h = resp.headers().clone();
    // Where this request ended up: the resolve path itself may answer with a redirect and no body
    // (a mirror's 308 to the official host, then to the CDN), so a bare 3xx carries no size of its
    // own — only `x-linked-size` counts there, and the redirect target is the address to record.
    let final_url = h
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .map(|loc| url.join(loc.trim()).map(|u| u.to_string()).unwrap_or_else(|_| loc.trim().to_string()))
        .unwrap_or_else(|| resp.url().to_string());
    let get = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).map(|s| s.trim().trim_matches('"').to_string());
    let sha = get("x-linked-etag").map(|s| s.to_lowercase()).filter(|s| plinth_core::hash::is_valid_sha256(s));
    let size = get("x-linked-size")
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| if resp.status().is_success() { h.get(reqwest::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|s| s.parse().ok()) } else { None });
    match (resp.status().as_u16(), size) {
        (200..=399, Some(size)) => Ok(RemoteFile { size, sha256: sha, endpoint: ep.to_string() }),
        (code, _) => Err(format!("HTTP {code} for {file} at {}", plinth_core::redact::url_shape_for_diagnostics(&final_url))),
    }
}

/// What a `Range` probe learned about the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeProbe {
    pub size: u64,
}

/// `GET bytes=0-0`: size from `Content-Range`, or from `Content-Length` when the server answers 200.
pub async fn probe_size(auth: &Authorizer, client: &Client, url: Url) -> std::result::Result<RangeProbe, String> {
    let resp = auth.apply(client.get(url.clone()), &url).header(RANGE, "bytes=0-0").send().await.map_err(|e| e.to_string())?;
    let final_url = plinth_core::redact::url_shape_for_diagnostics(resp.url().as_str());
    let status = resp.status();
    if status.as_u16() == 206 {
        let total = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_total)
            .ok_or("206 without a usable Content-Range")?;
        return Ok(RangeProbe { size: total });
    }
    if status.as_u16() == 200 {
        return resp.content_length().map(|size| RangeProbe { size }).ok_or_else(|| "200 without Content-Length".to_string());
    }
    Err(format!("HTTP {} at {}", status.as_u16(), final_url))
}

/// What a size check on one URL found. Nothing is downloaded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadInfo {
    /// HTTP status of the answer that gave the size (or the last status seen on failure).
    pub status: u16,
    pub size: Option<u64>,
    /// The URL after redirects.
    pub final_url: String,
    /// The server accepts byte ranges (resume works).
    pub ranges: bool,
    pub error: Option<String>,
}

/// Check one URL without downloading it: `HEAD` first, then the one-byte `Range` probe when the
/// server refuses `HEAD` or hides the length. An HTTP failure is reported in `error`, not as `Err`.
pub async fn head_url(cfg: &HttpConfig, url: &str) -> Result<HeadInfo> {
    let client = build_client(cfg)?;
    let auth = Authorizer::new(cfg)?;
    let parsed = Url::parse(url).map_err(|e| Error::InvalidRequest(format!("url {}: {e}", plinth_core::redact::url_for_message(url))))?;
    let mut last_status = 0u16;
    let mut last_err = None;
    match auth.apply(client.head(parsed.clone()), &parsed).timeout(Duration::from_secs(20)).send().await {
        Ok(resp) => {
            last_status = resp.status().as_u16();
            let size = resp.headers().get(reqwest::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|s| s.parse::<u64>().ok());
            let ranges = resp.headers().get(reqwest::header::ACCEPT_RANGES).and_then(|v| v.to_str().ok()).map(|v| v.eq_ignore_ascii_case("bytes")).unwrap_or(false);
            if resp.status().is_success() {
                if let Some(size) = size.filter(|s| *s > 0) {
                    return Ok(HeadInfo { status: last_status, size: Some(size), final_url: resp.url().to_string(), ranges, error: None });
                }
            }
        }
        Err(e) => last_err = Some(e.to_string()),
    }
    match auth.apply(client.get(parsed.clone()), &parsed).header(RANGE, "bytes=0-0").timeout(Duration::from_secs(20)).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let final_url = resp.url().to_string();
            let ranges = status == 206;
            let size = if status == 206 {
                resp.headers().get(reqwest::header::CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(parse_content_range_total)
            } else if status == 200 {
                resp.content_length()
            } else {
                None
            };
            let error = if size.is_none() { Some(format!("HTTP {status}")) } else { None };
            Ok(HeadInfo { status, size, final_url, ranges, error })
        }
        Err(e) => Ok(HeadInfo {
            status: last_status,
            size: None,
            final_url: url.to_string(),
            ranges: false,
            error: Some(last_err.unwrap_or_else(|| e.to_string())),
        }),
    }
}
/// `bytes 0-0/12345` -> 12345
pub fn parse_content_range_total(v: &str) -> Option<u64> {
    v.rsplit('/').next()?.trim().parse().ok()
}

/// `bytes 100-199/12345` -> (100, 199, 12345)
pub fn parse_content_range(v: &str) -> Option<(u64, u64, u64)> {
    let rest = v.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (a, b) = range.split_once('-')?;
    Some((a.parse().ok()?, b.parse().ok()?, total.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_are_encoded_per_segment() {
        let u = resolve_url("https://hf-mirror.com/", "Qwen/Qwen3 0.6B", "refs/pr/1", "sub dir/model #1.gguf").unwrap();
        assert_eq!(
            u.as_str(),
            "https://hf-mirror.com/Qwen/Qwen3%200.6B/resolve/refs%2Fpr%2F1/sub%20dir/model%20%231.gguf"
        );
        let l = resolve_url("http://127.0.0.1:8080", "o/r", "main", "f.bin").unwrap();
        assert_eq!(l.as_str(), "http://127.0.0.1:8080/o/r/resolve/main/f.bin");
    }

    fn authorizer(token: bool, origins: &[&str]) -> Authorizer {
        let cfg = HttpConfig {
            token: token.then(|| "hf_FAKE".to_string()),
            token_origins: origins.iter().map(|s| s.to_string()).collect(),
            ..HttpConfig::default()
        };
        Authorizer::new(&cfg).unwrap()
    }

    #[test]
    fn the_token_is_allowed_for_the_exact_official_origin_only() {
        let a = authorizer(true, &TOKEN_ORIGINS);
        let yes = |u: &str| a.allows(&Url::parse(u).unwrap());
        assert!(yes("https://huggingface.co/o/r/resolve/main/f.bin"));
        assert!(yes("https://HuggingFace.co:443/o/r"));
        assert!(!yes("https://hf-mirror.com/o/r/resolve/main/f.bin"));
        assert!(!yes("https://huggingface.co.evil.test/o/r"));
        assert!(!yes("https://evil.test/huggingface.co"));
        assert!(!yes("https://huggingface.co@evil.test/o/r"));
        assert!(!yes("https://user:pw@huggingface.co/o/r"));
        assert!(!yes("http://huggingface.co/o/r"));
        assert!(!yes("https://huggingface.co:8443/o/r"));
        assert!(!yes("https://cdn-lfs.huggingface.co/o"));
        // no token, nothing to send
        assert!(!authorizer(false, &TOKEN_ORIGINS).allows(&Url::parse("https://huggingface.co/").unwrap()));
    }

    #[test]
    fn plain_http_origins_are_accepted_for_loopback_only() {
        let a = authorizer(true, &["http://127.0.0.1:8080", "http://example.com"]);
        assert!(a.allows(&Url::parse("http://127.0.0.1:8080/x").unwrap()));
        assert!(!a.allows(&Url::parse("http://127.0.0.1:8081/x").unwrap()));
        assert!(!a.allows(&Url::parse("http://example.com/x").unwrap()));
    }

    #[test]
    fn the_client_has_no_default_credentials() {
        let cfg = HttpConfig { token: Some("hf_FAKE".into()), ..HttpConfig::default() };
        let dbg = format!("{:?}", build_client(&cfg).unwrap());
        assert!(!dbg.contains("hf_FAKE") && !dbg.contains("Bearer"), "{dbg}");
        assert!(!format!("{:?}", Authorizer::new(&cfg).unwrap()).contains("hf_FAKE"));
    }

    #[test]
    fn content_range_parsing() {
        assert_eq!(parse_content_range("bytes 100-199/1000"), Some((100, 199, 1000)));
        assert_eq!(parse_content_range_total("bytes 0-0/12345"), Some(12345));
        assert_eq!(parse_content_range("bytes */1000"), None);
        assert_eq!(parse_content_range_total("bytes 0-0/*"), None);
    }
}
