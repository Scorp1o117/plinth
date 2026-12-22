//! Hugging Face HTTP client: endpoint list with fallback, timeouts, retries, small concurrency, byte accounting.
//!
//! Every request goes to the configured endpoints in order (default `hf-mirror.com`, then
//! `huggingface.co`). A network error, timeout, HTTP 429 or 5xx is retried on the same endpoint
//! (`retries`), then the next endpoint is tried; 404/401/403 move on to the next endpoint at once because
//! a mirror may lag behind or lack a gated repository. An endpoint that failed at the network level is
//! skipped for `cooldown` so a dead mirror costs one timeout, not one per request.
//!
//! The access token is optional and is only ever sent to `https://huggingface.co` (the rule is
//! `plinth_core::origin::TokenOrigins`, the same one the downloaders use). The decision is made for the URL of each
//! request and again for every redirect hop, which this client follows itself: HTTP, sub-domains, mirrors and custom
//! sources get no credentials. The token is marked sensitive and is never part of an error message or `Debug` output.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::sync::Semaphore;

use plinth_core::origin::{TokenOrigins, OFFICIAL_ORIGIN};

use crate::error::{HubError, Result};
use crate::repo::{files_from_tree, RepoFile, TreeEntry};
use crate::util::pct_encode;

pub const DEFAULT_ENDPOINTS: [&str; 2] = ["https://hf-mirror.com", "https://huggingface.co"];

/// A secret string that never prints itself.
#[derive(Clone)]
pub struct Secret(String);

impl Secret {
    pub fn new(s: impl Into<String>) -> Self {
        Secret(s.into())
    }
    pub(crate) fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

#[derive(Debug, Clone)]
pub struct HubConfig {
    /// Base URLs without trailing slash, tried in order.
    pub endpoints: Vec<String>,
    pub token: Option<Secret>,
    /// Origins (`scheme://host[:port]`) that may receive the token. Defaults to the official `https://huggingface.co`
    /// only. Anything else is dropped except plain `http` to a loopback host, which tests use for a fake server.
    pub token_origins: Vec<String>,
    /// Optional proxy URL (`http://127.0.0.1:7890`). Without it the system proxy settings apply.
    pub proxy: Option<String>,
    pub connect_timeout: Duration,
    /// Total time for one request when it transfers little; large Range reads get extra time.
    pub request_timeout: Duration,
    /// Maximum requests in flight.
    pub max_concurrency: usize,
    /// Extra attempts on the same endpoint after a retryable failure.
    pub retries: u32,
    pub retry_backoff: Duration,
    /// How long an endpoint that failed at the network level is tried last.
    pub cooldown: Duration,
    pub user_agent: String,
}

impl Default for HubConfig {
    fn default() -> Self {
        HubConfig {
            endpoints: DEFAULT_ENDPOINTS.iter().map(|s| s.to_string()).collect(),
            token: None,
            token_origins: vec![OFFICIAL_ORIGIN.to_string()],
            proxy: None,
            connect_timeout: Duration::from_secs(8),
            request_timeout: Duration::from_secs(30),
            max_concurrency: 4,
            retries: 1,
            retry_backoff: Duration::from_millis(300),
            cooldown: Duration::from_secs(60),
            user_agent: concat!("plinth-hub/", env!("CARGO_PKG_VERSION")).to_string(),
        }
    }
}

#[derive(Debug, Default)]
struct Counters {
    bytes: AtomicU64,
    requests: AtomicU64,
    failed_attempts: AtomicU64,
}

/// What the client has transferred so far (response bodies only, headers not counted).
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq)]
pub struct Usage {
    pub bytes_read: u64,
    pub requests: u64,
    pub failed_attempts: u64,
}

impl Usage {
    pub fn since(self, earlier: Usage) -> Usage {
        Usage {
            bytes_read: self.bytes_read - earlier.bytes_read,
            requests: self.requests - earlier.requests,
            failed_attempts: self.failed_attempts - earlier.failed_attempts,
        }
    }
}

struct Inner {
    http: reqwest::Client,
    cfg: HubConfig,
    sem: Semaphore,
    counters: Counters,
    dead_until: Mutex<Vec<Option<Instant>>>,
    origins: TokenOrigins,
}

#[derive(Clone)]
pub struct HfClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for HfClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HfClient").field("endpoints", &self.inner.cfg.endpoints).finish()
    }
}

/// One request to every endpoint in turn.
pub(crate) struct Req<'a> {
    /// Path and query, starting with `/`.
    pub path: &'a str,
    /// `(start, length)` for a Range read.
    pub range: Option<(u64, u64)>,
    /// Stop reading the body after this many bytes.
    pub max_body: u64,
    /// For messages.
    pub what: &'a str,
}

pub(crate) struct Resp {
    pub status: u16,
    pub body: Vec<u8>,
    pub endpoint: String,
    /// The URL the answer actually came from, after every redirect hop (a mirror may 308 to the
    /// official host); recorded in failures so a failed request says where it ended up.
    pub final_url: String,
    /// Total size from `Content-Range: bytes a-b/total`.
    pub total_size: Option<u64>,
    /// `rel="next"` target of a `Link` header (path and query).
    pub next: Option<String>,
    /// The body was cut at `max_body`.
    pub cut: bool,
}

enum Fail {
    /// Network error, timeout, 429, 5xx: try again here, then move on.
    Retry(String),
    /// Move to the next endpoint. `redirected` says a 3xx was followed first, so the final URL in
    /// `why` differs from the endpoint the request started from.
    Next { why: String, kind: FailKind, redirected: bool },
}

#[derive(Clone, Copy, PartialEq)]
enum FailKind {
    NotFound,
    Auth,
    Other,
}

impl HfClient {
    pub fn new(cfg: HubConfig) -> Result<HfClient> {
        if cfg.endpoints.is_empty() {
            return Err(HubError::Input("at least one endpoint is required".into()));
        }
        // Redirects are followed by `once`, one hop at a time, so the token decision is made for every hop.
        let mut b = reqwest::Client::builder()
            .connect_timeout(cfg.connect_timeout)
            .user_agent(cfg.user_agent.clone())
            .redirect(reqwest::redirect::Policy::none());
        if let Some(p) = &cfg.proxy {
            let proxy = reqwest::Proxy::all(p).map_err(|e| HubError::Input(format!("proxy {}: {}", plinth_core::redact::url_for_message(p), e.without_url())))?;
            b = b.proxy(proxy);
        }
        let http = b.build().map_err(|e| HubError::Input(format!("http client: {e}")))?;
        let n = cfg.endpoints.len();
        Ok(HfClient {
            inner: Arc::new(Inner {
                http,
                sem: Semaphore::new(cfg.max_concurrency.max(1)),
                counters: Counters::default(),
                dead_until: Mutex::new(vec![None; n]),
                origins: TokenOrigins::only(&cfg.token_origins),
                cfg,
            }),
        })
    }

    pub fn config(&self) -> &HubConfig {
        &self.inner.cfg
    }

    pub fn usage(&self) -> Usage {
        let c = &self.inner.counters;
        Usage {
            bytes_read: c.bytes.load(Ordering::Relaxed),
            requests: c.requests.load(Ordering::Relaxed),
            failed_attempts: c.failed_attempts.load(Ordering::Relaxed),
        }
    }

    fn endpoint_order(&self) -> Vec<usize> {
        let now = Instant::now();
        let dead = self.inner.dead_until.lock().unwrap();
        let (mut live, mut down): (Vec<usize>, Vec<usize>) =
            (0..self.inner.cfg.endpoints.len()).partition(|i| dead[*i].map(|t| t <= now).unwrap_or(true));
        live.append(&mut down);
        live
    }

    fn mark_dead(&self, i: usize) {
        self.inner.dead_until.lock().unwrap()[i] = Some(Instant::now() + self.inner.cfg.cooldown);
    }

    /// Would a request to this URL carry the token? (For tests and diagnostics; the request path uses `token_for`.)
    pub fn sends_token_to(&self, url: &str) -> bool {
        reqwest::Url::parse(url).ok().is_some_and(|u| self.token_for(&u).is_some())
    }

    /// The token for this exact request URL, or `None`. Called for the first URL and for each redirect target.
    fn token_for(&self, url: &reqwest::Url) -> Option<&Secret> {
        let t = self.inner.cfg.token.as_ref()?;
        self.inner
            .origins
            .allows(url.scheme(), url.host_str().unwrap_or(""), url.port_or_known_default(), !url.username().is_empty() || url.password().is_some())
            .then_some(t)
    }

    pub(crate) async fn fetch(&self, req: &Req<'_>) -> Result<Resp> {
        let _permit = self.inner.sem.acquire().await.map_err(|_| HubError::Input("client closed".into()))?;
        let mut notes: Vec<String> = Vec::new();
        let (mut saw_404, mut saw_auth, mut saw_other, mut saw_redirect) = (false, false, false, false);
        for i in self.endpoint_order() {
            let ep = self.inner.cfg.endpoints[i].trim_end_matches('/').to_string();
            for attempt in 0..=self.inner.cfg.retries {
                self.inner.counters.requests.fetch_add(1, Ordering::Relaxed);
                match self.once(&ep, req).await {
                    Ok(r) => return Ok(r),
                    Err(Fail::Retry(why)) => {
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        notes.push(format!("{ep}: {why}"));
                        if attempt == self.inner.cfg.retries {
                            self.mark_dead(i);
                        } else {
                            tokio::time::sleep(self.inner.cfg.retry_backoff * (attempt + 1)).await;
                        }
                    }
                    Err(Fail::Next { why, kind, redirected }) => {
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        notes.push(format!("{ep}: {why}"));
                        if redirected { saw_redirect = true; }
                        match kind {
                            FailKind::NotFound => saw_404 = true,
                            FailKind::Auth => saw_auth = true,
                            FailKind::Other => saw_other = true,
                        }
                        break;
                    }
                }
            }
        }
        // Prefer the most informative answer: a login problem beats "not found" (mirrors report gated repos as 404).
        if saw_auth {
            return Err(HubError::AuthRequired { what: req.what.to_string() });
        }
        if saw_404 && !saw_other && !saw_redirect && notes.iter().all(|n| n.contains("HTTP 404")) {
            // One plain 404 and no redirect in the story: the short answer. When a redirect was
            // followed the final URL is the diagnosis a mirror's 308 needs, so the attempts stay
            // visible in the Unreachable text instead of collapsing to a bare "not found".
            return Err(HubError::NotFound { what: req.what.to_string() });
        }
        Err(HubError::Unreachable { what: req.what.to_string(), attempts: notes.join("; ") })
    }

    async fn once(&self, ep: &str, req: &Req<'_>) -> std::result::Result<Resp, Fail> {
        let first = reqwest::Url::parse(&format!("{ep}{}", req.path))
            .map_err(|e| Fail::Next { why: format!("not a usable address: {e}"), kind: FailKind::Other, redirected: false })?;
        let mut timeout = self.inner.cfg.request_timeout;
        let (start, want) = match req.range {
            Some((s, l)) => {
                // allow roughly 256 KiB/s on top of the base time
                timeout += Duration::from_secs(l / (256 * 1024));
                (s, l.min(req.max_body))
            }
            None => (0, req.max_body),
        };
        let mut url = first;
        let mut hops = 0;
        let mut resp = loop {
            let mut rb = self.inner.http.get(url.clone()).timeout(timeout);
            if let Some((s, l)) = req.range {
                rb = rb.header(reqwest::header::RANGE, format!("bytes={}-{}", s, s + l - 1));
            }
            // decided for this URL only: a redirect to another origin, to a sub-domain or from https to http gets no header
            if let Some(t) = self.token_for(&url) {
                let mut v = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", t.expose()))
                    .map_err(|_| Fail::Next { why: "token contains characters not allowed in a header".into(), kind: FailKind::Other, redirected: hops > 0 })?;
                v.set_sensitive(true);
                rb = rb.header(reqwest::header::AUTHORIZATION, v);
            }
            let r = rb.send().await.map_err(|e| Fail::Retry(format!("{} at {}", describe(&e), plinth_core::redact::url_shape_for_diagnostics(url.as_str()))))?;
            if !r.status().is_redirection() || r.status().as_u16() == 304 {
                break r;
            }
            let Some(loc) = r.headers().get(reqwest::header::LOCATION).and_then(|v| v.to_str().ok()) else { break r };
            hops += 1;
            let next = url.join(loc).map_err(|e| Fail::Next { why: format!("bad redirect target: {e}"), kind: FailKind::Other, redirected: hops > 0 })?;
            if hops > 10 || !matches!(next.scheme(), "http" | "https") {
                return Err(Fail::Next { why: format!("too many or unusable redirects (last: {})", plinth_core::redact::url_shape_for_diagnostics(url.as_str())), kind: FailKind::Other, redirected: true });
            }
            url = next;
        };
        let status = resp.status().as_u16();
        match status {
            200 | 206 | 416 => {}
            404 => return Err(Fail::Next { why: format!("HTTP 404 at {}", plinth_core::redact::url_shape_for_diagnostics(url.as_str())), kind: FailKind::NotFound, redirected: hops > 0 }),
            401 | 403 => return Err(Fail::Next { why: format!("HTTP {status} at {}", plinth_core::redact::url_shape_for_diagnostics(url.as_str())), kind: FailKind::Auth, redirected: hops > 0 }),
            429 | 500..=599 => return Err(Fail::Retry(format!("HTTP {status} at {}", plinth_core::redact::url_shape_for_diagnostics(url.as_str())))),
            s => return Err(Fail::Next { why: format!("HTTP {s} at {}", plinth_core::redact::url_shape_for_diagnostics(url.as_str())), kind: FailKind::Other, redirected: hops > 0 }),
        }
        let total_size = resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit('/').next())
            .and_then(|t| t.parse::<u64>().ok());
        let next = resp
            .headers()
            .get(reqwest::header::LINK)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_link_next);
        // A server that ignores Range answers 200 with the whole file: skip to `start`, keep `want`, drop the rest.
        let mut skip = if status == 200 && req.range.is_some() { start } else { 0 };
        let mut body = Vec::with_capacity(want.min(1 << 20) as usize);
        let mut cut = false;
        if status != 416 {
            loop {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        self.inner.counters.bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                        let mut c: &[u8] = &chunk;
                        if skip > 0 {
                            let s = skip.min(c.len() as u64);
                            skip -= s;
                            c = &c[s as usize..];
                        }
                        let room = want - body.len() as u64;
                        if c.len() as u64 >= room {
                            body.extend_from_slice(&c[..room as usize]);
                            // Reached what we asked for. If the server has more we stop reading (the connection is dropped).
                            cut = c.len() as u64 > room;
                            if !cut {
                                if let Ok(Some(more)) = resp.chunk().await {
                                    self.inner.counters.bytes.fetch_add(more.len() as u64, Ordering::Relaxed);
                                    cut = !more.is_empty();
                                }
                            }
                            break;
                        }
                        body.extend_from_slice(c);
                    }
                    Ok(None) => break,
                    Err(e) => return Err(Fail::Retry(format!("reading body: {} at {}", describe(&e), plinth_core::redact::url_shape_for_diagnostics(url.as_str())))),
                }
            }
        }
        Ok(Resp { status, body, endpoint: ep.to_string(), final_url: plinth_core::redact::url_shape_for_diagnostics(url.as_str()), total_size, next, cut })
    }

    // ---- typed helpers ----

    pub(crate) async fn get_json<T: DeserializeOwned>(&self, path: &str, what: &str) -> Result<(T, Resp)> {
        let r = self.fetch(&Req { path, range: None, max_body: 64 << 20, what }).await?;
        let v = serde_json::from_slice(&r.body).map_err(|e| HubError::BadResponse {
            endpoint: r.endpoint.clone(),
            what: what.to_string(),
            detail: e.to_string(),
        })?;
        Ok((v, r))
    }

    /// All files of `repo` at `rev` with sizes and LFS hashes (follows pagination), and the endpoint that answered.
    pub async fn list_files(&self, repo: &str, rev: &str) -> Result<(Vec<RepoFile>, String)> {
        let what = format!("file list of {repo}@{rev}");
        let mut path = format!("/api/models/{}/tree/{}?recursive=true&expand=false", repo, pct_encode(rev, false));
        let mut all: Vec<TreeEntry> = Vec::new();
        for _ in 0..100 {
            let (mut page, resp): (Vec<TreeEntry>, Resp) = self.get_json(&path, &what).await?;
            all.append(&mut page);
            match resp.next {
                Some(n) => path = n,
                None => return Ok((files_from_tree(all), resp.endpoint)),
            }
        }
        Err(HubError::BadResponse { endpoint: String::new(), what, detail: "more than 100 pages".into() })
    }

    /// Whole small file (`config.json`), at most `max` bytes; larger files are an error rather than a silent cut.
    pub async fn get_file(&self, repo: &str, rev: &str, path: &str, max: u64) -> Result<Vec<u8>> {
        let what = format!("{repo}@{rev}:{path}");
        let url = format!("/{}/resolve/{}/{}", repo, pct_encode(rev, false), pct_encode(path, true));
        let r = self.fetch(&Req { path: &url, range: None, max_body: max, what: &what }).await?;
        if r.cut {
            return Err(HubError::BadResponse { endpoint: r.endpoint, what, detail: format!("file is larger than {max} bytes") });
        }
        Ok(r.body)
    }

    /// `len` bytes starting at `start`. Returns fewer at the end of the file. Also returns the total file size when the server says it.
    pub async fn read_range(&self, repo: &str, rev: &str, path: &str, start: u64, len: u64) -> Result<RangeRead> {
        let what = format!("{repo}@{rev}:{path} bytes {start}+{len}");
        let url = format!("/{}/resolve/{}/{}", repo, pct_encode(rev, false), pct_encode(path, true));
        let r = self.fetch(&Req { path: &url, range: Some((start, len)), max_body: len, what: &what }).await?;
        Ok(RangeRead { bytes: r.body, total_size: r.total_size, endpoint: r.endpoint, past_end: r.status == 416 })
    }

    /// Search/listing endpoint `GET /api/models?...`.
    pub async fn list_models(&self, query: &str) -> Result<Vec<serde_json::Value>> {
        let what = format!("model list ?{query}");
        let (v, _): (Vec<serde_json::Value>, _) = self.get_json(&format!("/api/models?{query}"), &what).await?;
        Ok(v)
    }

    /// `GET /api/models/{repo}` (or the revision variant): tags, downloads, gating and the resolved commit.
    pub async fn model_info(&self, repo: &str, rev: &str) -> Result<serde_json::Value> {
        let what = format!("model info of {repo}@{rev}");
        let path = if rev == "main" {
            format!("/api/models/{repo}")
        } else {
            format!("/api/models/{repo}/revision/{}", pct_encode(rev, false))
        };
        let (v, _) = self.get_json(&path, &what).await?;
        Ok(v)
    }
}

impl crate::registry::RepoApi for HfClient {
    fn source(&self) -> crate::source::RepoSource {
        crate::source::RepoSource::HuggingFace
    }

    fn usage(&self) -> Usage {
        HfClient::usage(self)
    }

    fn list_files<'a>(&'a self, repo: &'a str, rev: &'a str) -> crate::registry::BoxFuture<'a, Result<(Vec<RepoFile>, String)>> {
        Box::pin(async move { HfClient::list_files(self, repo, rev).await })
    }

    fn model_info<'a>(&'a self, repo: &'a str, rev: &'a str) -> crate::registry::BoxFuture<'a, Result<crate::registry::RepoMeta>> {
        Box::pin(async move {
            let v = HfClient::model_info(self, repo, rev).await?;
            Ok(crate::registry::repo_info_from_hf(&v))
        })
    }

    fn get_file<'a>(&'a self, repo: &'a str, rev: &'a str, path: &'a str, max: u64) -> crate::registry::BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move { HfClient::get_file(self, repo, rev, path, max).await })
    }

    fn read_range<'a>(&'a self, repo: &'a str, rev: &'a str, path: &'a str, start: u64, len: u64) -> crate::registry::BoxFuture<'a, Result<RangeRead>> {
        Box::pin(async move { HfClient::read_range(self, repo, rev, path, start, len).await })
    }

    fn quantized_variants<'a>(&'a self, repo: &'a str, limit: usize) -> crate::registry::BoxFuture<'a, Result<crate::discovery::QuantizedVariants>> {
        Box::pin(async move { crate::discovery::quantized_variants(self, repo, limit).await })
    }

    fn search<'a>(&'a self, query: &'a str, limit: usize) -> crate::registry::BoxFuture<'a, Result<Vec<crate::discovery::ModelHit>>> {
        // The CLI's generic search stays GGUF-only; the desktop searches both formats explicitly
        // through `discovery::search_models`, where NInfer results belong beside GGUF results.
        Box::pin(async move { crate::discovery::search_gguf(self, query, limit).await })
    }

    fn resolve_revision<'a>(&'a self, repo: &'a str, rev: &'a str) -> crate::registry::BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async move {
            let v = HfClient::model_info(self, repo, rev).await?;
            Ok(v.get("sha").and_then(serde_json::Value::as_str).map(str::to_string))
        })
    }
}

#[derive(Debug, Clone)]
pub struct RangeRead {
    pub bytes: Vec<u8>,
    pub total_size: Option<u64>,
    pub endpoint: String,
    /// The start was beyond the end of the file (HTTP 416).
    pub past_end: bool,
}

fn describe(e: &reqwest::Error) -> String {
    // reqwest messages can contain the URL; the URL never holds the token (it is a header), so this is safe to show.
    let kind = if e.is_timeout() {
        "timeout"
    } else if e.is_connect() {
        "connection failed"
    } else {
        "request failed"
    };
    let mut s = format!("{kind}: {e}");
    let mut src = std::error::Error::source(e);
    while let Some(c) = src {
        s.push_str(&format!(": {c}"));
        src = c.source();
    }
    s
}

/// `<https://huggingface.co/api/models/x/tree/main?cursor=abc>; rel="next"` -> `/api/models/x/tree/main?cursor=abc`
pub(crate) fn parse_link_next(h: &str) -> Option<String> {
    for part in h.split(',') {
        if part.contains("rel=\"next\"") {
            let url = part.split('<').nth(1)?.split('>').next()?;
            let after = url.split("://").nth(1).map(|r| r.find('/').map(|i| &r[i..]).unwrap_or("/")).unwrap_or(url);
            return Some(after.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_redacted_everywhere() {
        let cfg = HubConfig { token: Some(Secret::new("hf_supersecret")), ..Default::default() };
        assert!(!format!("{cfg:?}").contains("hf_supersecret"));
        let c = HfClient::new(cfg).unwrap();
        assert!(!format!("{c:?}").contains("hf_supersecret"));
    }

    #[test]
    fn token_goes_only_to_hf_hosts_by_default() {
        let c = HfClient::new(HubConfig { token: Some(Secret::new("t")), ..Default::default() }).unwrap();
        let u = |s: &str| reqwest::Url::parse(s).unwrap();
        assert!(c.token_for(&u("https://huggingface.co/api/models/a/b")).is_some());
        for no in [
            "https://hf-mirror.com/x",
            "https://evilhuggingface.co/x",
            "https://cdn-lfs.huggingface.co/x",
            "https://huggingface.co.evil.test/x",
            "http://huggingface.co/x",
            "https://huggingface.co:8443/x",
            "https://user@huggingface.co/x",
        ] {
            assert!(c.token_for(&u(no)).is_none(), "{no}");
        }
        // there is no switch that sends it to a mirror: a custom origin list only adds loopback http and https origins
        let c = HfClient::new(HubConfig { token: Some(Secret::new("t")), token_origins: vec!["http://example.com".into()], ..Default::default() }).unwrap();
        assert!(c.token_for(&u("http://example.com/x")).is_none());
        assert!(c.token_for(&u("https://hf-mirror.com/x")).is_none());
    }

    #[test]
    fn link_header() {
        let h = r#"<https://huggingface.co/api/models/a/b/tree/main?recursive=true&cursor=xyz>; rel="next""#;
        assert_eq!(parse_link_next(h).as_deref(), Some("/api/models/a/b/tree/main?recursive=true&cursor=xyz"));
        assert_eq!(parse_link_next(r#"<https://x/y>; rel="prev""#), None);
    }

    #[test]
    fn needs_an_endpoint() {
        assert!(HfClient::new(HubConfig { endpoints: vec![], ..Default::default() }).is_err());
    }
}
