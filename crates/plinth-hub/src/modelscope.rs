//! ModelScope (modelscope.cn) as a full model source: search, metadata, file listing, header reads.
//!
//! Endpoints used (verified against the live service, no token needed for public repositories):
//!
//! * search: `GET {base}/openapi/v1/models?search=<utf-8>&page_number=1&page_size=<n>&sort=downloads&filter.library=gguf`
//!   answers `{"success":true,"data":{"models":[...],"total_count":N,...}}`. The `search` parameter is
//!   a plain UTF-8 query, so Chinese queries work; this client builds it with `Url::query_pairs_mut`.
//! * detail: `GET {base}/openapi/v1/models/{owner}/{name}` answers `{"success":true,"data":{...}}` with
//!   downloads, likes, tasks, tags, gated, private and timestamps, but no commit.
//! * commit: `GET {base}/api/v1/models/{owner}/{name}/revisions` answers
//!   `{"Code":200,"Data":{"RevisionMap":{"Branches":[{"Revision":"master","Sha":"<40 hex>"}],"Tags":[]}}}`.
//! * files: `GET {base}/api/v1/models/{owner}/{name}/repo/files?Revision={rev}&Recursive=true` answers
//!   `{"Code":200,"Data":{"Files":[{"Path","Type","Size","Sha256","Revision"}]}}`. Unlike Hugging
//!   Face, `Sha256` is the content digest for plain files too. The endpoint caps a listing at 3000
//!   entries and silently truncates beyond that; this client re-lists per directory when it happens.
//! * bytes: `GET {base}/models/{owner}/{name}/resolve/{revision}/{file}`, the same shape as Hugging
//!   Face. An LFS file redirects to a signed CDN address that honours `Range`.
//!
//! Default branch: ModelScope calls it `master`. A listing for `main` is asked for as `master`; a
//! download address keeps the revision as written because both names resolve there. A commit is a
//! 40-hex SHA and is asked for as written.
//!
//! The token, when one is saved, is sent as `Authorization: Bearer` to the ModelScope origin only —
//! never to a mirror, Hugging Face or the CDN a redirect points at (`reqwest` strips the header on a
//! cross-host redirect; the request is only ever built with it for an allowed origin).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::{AUTHORIZATION, CONTENT_RANGE, RANGE};
use reqwest::Url;
use serde::Deserialize;
use serde_json::Value;

use plinth_core::origin::TokenOrigins;

use crate::client::{RangeRead, Secret, Usage};
use crate::discovery::ModelHit;
use crate::error::{HubError, Result};
use crate::registry::{BoxFuture, RepoApi, RepoInfo, RepoMeta};
use crate::repo::RepoFile;
use crate::source::RepoSource;
use crate::util::pct_encode;

/// The official ModelScope origin, the default base and the only origin a token may reach by default.
pub const MODELSCOPE_ORIGIN: &str = "https://modelscope.cn";
/// The server caps one `repo/files` answer at this many entries and truncates silently beyond it.
pub const FILE_LIST_LIMIT: usize = 3000;

#[derive(Debug, Clone)]
pub struct MsConfig {
    pub endpoints: Vec<String>,
    pub token: Option<Secret>,
    /// Origins (`scheme://host[:port]`) that may receive the token.
    pub token_origins: Vec<String>,
    pub proxy: Option<String>,
    pub connect_timeout: Duration,
    pub request_timeout: Duration,
    /// Extra attempts on the same endpoint after a retryable failure.
    pub retries: u32,
    pub retry_backoff: Duration,
    /// How long an endpoint that failed at the network level is tried last.
    pub cooldown: Duration,
    pub user_agent: String,
}

impl Default for MsConfig {
    fn default() -> Self {
        MsConfig {
            endpoints: vec![MODELSCOPE_ORIGIN.to_string()],
            token: None,
            token_origins: vec![MODELSCOPE_ORIGIN.to_string()],
            proxy: None,
            connect_timeout: Duration::from_secs(8),
            request_timeout: Duration::from_secs(30),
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

struct Inner {
    http: reqwest::Client,
    cfg: MsConfig,
    counters: Counters,
    dead_until: Mutex<Vec<Option<Instant>>>,
    origins: TokenOrigins,
}

#[derive(Clone)]
pub struct MsClient {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for MsClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MsClient").field("endpoints", &self.inner.cfg.endpoints).finish()
    }
}

impl MsClient {
    pub fn new(cfg: MsConfig) -> Result<MsClient> {
        if cfg.endpoints.is_empty() {
            return Err(HubError::Input("at least one ModelScope endpoint is required".into()));
        }
        let mut b = reqwest::Client::builder()
            .connect_timeout(cfg.connect_timeout)
            .user_agent(cfg.user_agent.clone())
            // Follow the CDN redirect LFS files answer with. The token is added per request and only
            // for an allowed origin; reqwest drops it on a cross-host redirect, which is exactly the
            // rule the downloader follows by hand.
            .redirect(reqwest::redirect::Policy::limited(10));
        if let Some(p) = &cfg.proxy {
            let proxy = reqwest::Proxy::all(p)
                .map_err(|e| HubError::Input(format!("proxy {}: {}", plinth_core::redact::url_for_message(p), e.without_url())))?;
            b = b.proxy(proxy);
        }
        let http = b.build().map_err(|e| HubError::Input(format!("http client: {e}")))?;
        let n = cfg.endpoints.len();
        Ok(MsClient {
            inner: Arc::new(Inner {
                http,
                counters: Counters::default(),
                dead_until: Mutex::new(vec![None; n]),
                origins: TokenOrigins::only(&cfg.token_origins),
                cfg,
            }),
        })
    }

    pub fn config(&self) -> &MsConfig {
        &self.inner.cfg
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

    fn token_for(&self, url: &Url) -> Option<&Secret> {
        let t = self.inner.cfg.token.as_ref()?;
        self.inner
            .origins
            .allows(url.scheme(), url.host_str().unwrap_or(""), url.port_or_known_default(), !url.username().is_empty() || url.password().is_some())
            .then_some(t)
    }

    async fn get_once(&self, url: &Url, range: Option<(u64, u64)>, max_body: u64) -> std::result::Result<Resp, String> {
        self.inner.counters.requests.fetch_add(1, Ordering::Relaxed);
        let mut rb = self.inner.http.get(url.clone()).timeout(self.inner.cfg.request_timeout);
        if let Some((a, b)) = range {
            rb = rb.header(RANGE, format!("bytes={a}-{b}"));
        }
        if let Some(t) = self.token_for(url) {
            let mut v = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", t.expose()))
                .map_err(|_| "token contains characters not allowed in a header".to_string())?;
            v.set_sensitive(true);
            rb = rb.header(AUTHORIZATION, v);
        }
        let resp = rb.send().await.map_err(|e| format!("{} at {}", describe(&e), plinth_core::redact::url_shape_for_diagnostics(url.as_str())))?;
        let status = resp.status().as_u16();
        if !matches!(status, 200 | 206 | 304 | 404 | 401 | 403 | 416) && !(429..=599).contains(&status) {
            return Err(format!("HTTP {status} at {}", plinth_core::redact::url_shape_for_diagnostics(url.as_str())));
        }
        let total_size = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit('/').next())
            .and_then(|t| t.parse::<u64>().ok());
        let mut body = Vec::new();
        let mut cut = false;
        let mut skip = if status == 200 && range.is_some() { range.map(|(a, _)| a).unwrap_or(0) } else { 0 };
        let mut rest = resp;
        if status != 416 {
            loop {
                match rest.chunk().await {
                    Ok(Some(chunk)) => {
                        self.inner.counters.bytes.fetch_add(chunk.len() as u64, Ordering::Relaxed);
                        let mut c: &[u8] = &chunk;
                        if skip > 0 {
                            let s = skip.min(c.len() as u64);
                            skip -= s;
                            c = &c[s as usize..];
                        }
                        let room = max_body.saturating_sub(body.len() as u64);
                        if c.len() as u64 >= room {
                            body.extend_from_slice(&c[..room as usize]);
                            cut = c.len() as u64 > room;
                            if !cut {
                                if let Ok(Some(more)) = rest.chunk().await {
                                    self.inner.counters.bytes.fetch_add(more.len() as u64, Ordering::Relaxed);
                                    cut = !more.is_empty();
                                }
                            }
                            break;
                        }
                        body.extend_from_slice(c);
                    }
                    Ok(None) => break,
                    Err(e) => return Err(format!("reading body: {} at {}", describe(&e), plinth_core::redact::url_shape_for_diagnostics(url.as_str()))),
                }
            }
        }
        Ok(Resp { status, body, total_size, cut, endpoint: String::new() })
    }

    /// One request to the endpoints in order, with one retry on a transient failure.
    async fn get(&self, build: impl Fn(&str) -> Result<Url>, range: Option<(u64, u64)>, max_body: u64, what: &str) -> Result<Resp> {
        let mut notes = Vec::new();
        let mut saw_auth = false;
        let mut saw_404 = false;
        for i in self.endpoint_order() {
            let base = self.inner.cfg.endpoints[i].trim_end_matches('/').to_string();
            let url = build(&base)?;
            for attempt in 0..=self.inner.cfg.retries {
                match self.get_once(&url, range, max_body).await {
                    Ok(mut r) if matches!(r.status, 200 | 206) => {
                        r.endpoint = base;
                        return Ok(r);
                    }
                    Ok(r) if r.status == 404 => {
                        saw_404 = true;
                        notes.push(format!("{base}: HTTP 404"));
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    Ok(r) if r.status == 401 || r.status == 403 => {
                        notes.push(format!("{base}: HTTP {}", r.status));
                        saw_auth = true;
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    Ok(r) => {
                        notes.push(format!("{base}: HTTP {}", r.status));
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        if attempt == self.inner.cfg.retries {
                            self.mark_dead(i);
                        } else {
                            tokio::time::sleep(self.inner.cfg.retry_backoff * (attempt + 1)).await;
                        }
                    }
                    Err(e) => {
                        notes.push(format!("{base}: {e}"));
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        if attempt == self.inner.cfg.retries {
                            self.mark_dead(i);
                        } else {
                            tokio::time::sleep(self.inner.cfg.retry_backoff * (attempt + 1)).await;
                        }
                    }
                }
            }
        }
        if saw_auth {
            return Err(HubError::AuthRequired { what: what.to_string() });
        }
        if saw_404 && notes.iter().all(|n| n.ends_with("HTTP 404")) {
            return Err(HubError::NotFound { what: what.to_string() });
        }
        Err(HubError::Unreachable { what: what.to_string(), attempts: notes.join("; ") })
    }

    /// One `repo/files` request across the configured endpoints, with one retry on a transient
    /// failure. An HTTP 200 `Code: 404` envelope means this endpoint does not have the repository,
    /// so it falls through to the next endpoint just like an HTTP 404. Other failed envelopes and
    /// malformed bodies are retryable, so they retry once and then fall through too; only when
    /// every endpoint reports missing does the repository count as gone.
    async fn get_files_page(&self, build: impl Fn(&str) -> Result<Url>, max_body: u64, what: &str) -> Result<(Vec<RepoFile>, String)> {
        let mut notes = Vec::new();
        let mut saw_auth = false;
        let mut saw_404 = false;
        // Any non-missing outcome (transient HTTP failure, invalid envelope/body, network error).
        // Kept as a typed flag so a provider message that happens to look like a 404 diagnostic
        // can never turn a mixed missing/transient result into NotFound.
        let mut saw_other = false;
        let mut last_invalid: Option<(String, String)> = None;
        for i in self.endpoint_order() {
            let base = self.inner.cfg.endpoints[i].trim_end_matches('/').to_string();
            let url = build(&base)?;
            for attempt in 0..=self.inner.cfg.retries {
                match self.get_once(&url, None, max_body).await {
                    Ok(r) if matches!(r.status, 200 | 206) => match parse_files_checked(&r.body) {
                        Ok(files) => return Ok((files, base)),
                        Err(FilesParseError::NotFound(_)) => {
                            saw_404 = true;
                            notes.push(format!("{base}: file list Code 404"));
                            self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                            break;
                        }
                        Err(FilesParseError::Invalid(detail)) => {
                            saw_other = true;
                            notes.push(format!("{base}: {detail}"));
                            self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                            last_invalid = Some((base.clone(), detail));
                            if attempt == self.inner.cfg.retries {
                                self.mark_dead(i);
                            } else {
                                tokio::time::sleep(self.inner.cfg.retry_backoff * (attempt + 1)).await;
                            }
                        }
                    },
                    Ok(r) if r.status == 404 => {
                        saw_404 = true;
                        notes.push(format!("{base}: HTTP 404"));
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    Ok(r) if r.status == 401 || r.status == 403 => {
                        notes.push(format!("{base}: HTTP {}", r.status));
                        saw_auth = true;
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        break;
                    }
                    Ok(r) => {
                        saw_other = true;
                        notes.push(format!("{base}: HTTP {}", r.status));
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        if attempt == self.inner.cfg.retries {
                            self.mark_dead(i);
                        } else {
                            tokio::time::sleep(self.inner.cfg.retry_backoff * (attempt + 1)).await;
                        }
                    }
                    Err(e) => {
                        saw_other = true;
                        notes.push(format!("{base}: {e}"));
                        self.inner.counters.failed_attempts.fetch_add(1, Ordering::Relaxed);
                        if attempt == self.inner.cfg.retries {
                            self.mark_dead(i);
                        } else {
                            tokio::time::sleep(self.inner.cfg.retry_backoff * (attempt + 1)).await;
                        }
                    }
                }
            }
        }
        if saw_auth {
            return Err(HubError::AuthRequired { what: what.to_string() });
        }
        if saw_404 && !saw_other {
            return Err(HubError::NotFound { what: what.to_string() });
        }
        if let Some((endpoint, detail)) = last_invalid {
            return Err(HubError::BadResponse { endpoint, what: what.to_string(), detail });
        }
        Err(HubError::Unreachable { what: what.to_string(), attempts: notes.join("; ") })
    }

    fn usage_counters(&self) -> Usage {
        let c = &self.inner.counters;
        Usage {
            bytes_read: c.bytes.load(Ordering::Relaxed),
            requests: c.requests.load(Ordering::Relaxed),
            failed_attempts: c.failed_attempts.load(Ordering::Relaxed),
        }
    }

    /// `GET /openapi/v1/models` — one page of the GGUF catalogue search. ModelScope native packs
    /// are not a download route here, so only GGUF repositories are surfaced.
    pub async fn search_page(&self, query: &str, limit: usize, sort: &str) -> Result<SearchPage> {
        let limit = limit.clamp(1, 50);
        let what = format!("ModelScope search {query:?}");
        let r = self
            .get(
                |base| {
                    let mut url = Url::parse(&format!("{base}/openapi/v1/models")).map_err(|e| HubError::Input(format!("endpoint {base}: {e}")))?;
                    {
                        let mut q = url.query_pairs_mut();
                        q.append_pair("search", query);
                        q.append_pair("page_number", "1");
                        q.append_pair("page_size", &limit.to_string());
                        if !sort.is_empty() {
                            q.append_pair("sort", sort);
                        }
                        q.append_pair("filter.library", "gguf");
                    }
                    Ok(url)
                },
                None,
                8 << 20,
                &what,
            )
            .await?;
        parse_search_page(&r.body).map_err(|detail| HubError::BadResponse {
            endpoint: self.inner.cfg.endpoints.first().cloned().unwrap_or_default(),
            what,
            detail,
        })
    }

    /// One repository's metadata and the commit `rev` resolves to.
    pub async fn detail(&self, repo: &str, rev: &str) -> Result<RepoMeta> {
        let what = format!("ModelScope model {repo}@{rev}");
        let detail = self.get(|base| openapi_detail_url(base, repo), None, 4 << 20, &what).await;
        let mut meta = match detail {
            Ok(r) => parse_detail(&r.body).map_err(|detail| HubError::BadResponse { endpoint: String::new(), what: what.clone(), detail })?,
            // Older deployments may not serve the OpenAPI detail; the legacy endpoint has the same
            // fields under `Data`, so a repository is not lost to a version skew.
            Err(HubError::NotFound { .. }) | Err(HubError::Unreachable { .. }) => {
                let r = self.get(|base| legacy_detail_url(base, repo), None, 4 << 20, &what).await?;
                parse_legacy_detail(&r.body).map_err(|detail| HubError::BadResponse { endpoint: String::new(), what: what.clone(), detail })?
            }
            Err(e) => return Err(e),
        };
        meta.resolved_sha = self.resolve_revision(repo, rev).await.unwrap_or(None);
        Ok(meta)
    }

    async fn resolve_revision(&self, repo: &str, rev: &str) -> Result<Option<String>> {
        let rev = rev.trim();
        if is_commit(rev) {
            return Ok(Some(rev.to_ascii_lowercase()));
        }
        let want = match rev {
            "" | "main" => "master",
            other => other,
        };
        let what = format!("ModelScope revisions of {repo}");
        let r = self.get(|base| revisions_url(base, repo), None, 4 << 20, &what).await?;
        let v: Value = serde_json::from_slice(&r.body).map_err(|e| HubError::BadResponse { endpoint: String::new(), what: what.clone(), detail: e.to_string() })?;
        let map = v.pointer("/Data/RevisionMap").or_else(|| v.pointer("/data/revision_map"));
        let list = |key: &str| -> Vec<(String, String)> {
            map.and_then(|m| m.get(key))
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|e| {
                            let name = e.get("Revision").or_else(|| e.get("revision")).and_then(Value::as_str)?;
                            let sha = e.get("Sha").or_else(|| e.get("sha")).and_then(Value::as_str)?;
                            is_commit(sha).then(|| (name.to_string(), sha.to_ascii_lowercase()))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        let mut all = list("Branches");
        all.extend(list("branches"));
        all.extend(list("Tags"));
        all.extend(list("tags"));
        Ok(all.into_iter().find(|(name, _)| name == want).map(|(_, sha)| sha))
    }

    /// The full file list at `rev`, walking past the server's 3000-entry cap.
    pub async fn files(&self, repo: &str, rev: &str) -> Result<(Vec<RepoFile>, String)> {
        let rev = list_revision(rev);
        let what = format!("ModelScope file list of {repo}@{rev}");
        let mut out: Vec<RepoFile> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut endpoint = String::new();
        let mut queue: Vec<Option<String>> = vec![None];
        let mut requests = 0usize;
        while let Some(root) = queue.pop() {
            requests += 1;
            if requests > 256 {
                break;
            }
            let (files, answered_by) = self
                .get_files_page(|base| files_url(base, repo, rev, root.as_deref()), 32 << 20, &what)
                .await?;
            endpoint = answered_by;
            let hit_cap = files.len() >= FILE_LIST_LIMIT;
            let mut dirs: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            if hit_cap {
                for f in &files {
                    if let Some((dir, _)) = f.path.split_once('/') {
                        let joined = match &root {
                            Some(r) => format!("{}/{}", r.trim_end_matches('/'), dir),
                            None => dir.to_string(),
                        };
                        dirs.insert(joined);
                    }
                }
            }
            // The answer hit the cap: list the folders of this root one at a time. A directory
            // holding more than the cap of direct entries cannot be enumerated; that remainder is a
            // documented gap, never a silently short plan with a made-up hash.
            append_files(&mut out, &mut seen, files);
            if !hit_cap {
                continue;
            }
            for d in dirs {
                if !queue.iter().any(|q| q.as_deref() == Some(d.as_str())) {
                    queue.push(Some(d));
                }
            }
        }
        Ok((out, endpoint))
    }

    /// Resolve address of one file: `{base}/models/{repo}/resolve/{rev}/{path}`.
    fn file_url(&self, base: &str, repo: &str, rev: &str, path: &str) -> Result<Url> {
        let mut url = Url::parse(&format!("{base}/models/{repo}/resolve/{}", rev.trim())).map_err(|e| HubError::Input(format!("endpoint {base}: {e}")))?;
        {
            let mut seg = url.path_segments_mut().map_err(|_| HubError::Input(format!("endpoint {base} cannot have a path")))?;
            seg.extend(path.split('/').filter(|p| !p.is_empty()));
        }
        Ok(url)
    }
}

fn append_files(out: &mut Vec<RepoFile>, seen: &mut std::collections::BTreeSet<String>, files: Vec<RepoFile>) {
    for f in files {
        if seen.insert(f.path.clone()) {
            out.push(f);
        }
    }
}

fn is_commit(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The revision a listing is asked for: ModelScope's default branch is `master`, not `main`.
pub fn list_revision(revision: &str) -> &str {
    match revision.trim() {
        "" | "main" => "master",
        other => other,
    }
}

fn openapi_detail_url(base: &str, repo: &str) -> Result<Url> {
    Url::parse(&format!("{base}/openapi/v1/models/{repo}")).map_err(|e| HubError::Input(format!("endpoint {base}: {e}")))
}

fn legacy_detail_url(base: &str, repo: &str) -> Result<Url> {
    Url::parse(&format!("{base}/api/v1/models/{repo}")).map_err(|e| HubError::Input(format!("endpoint {base}: {e}")))
}

fn revisions_url(base: &str, repo: &str) -> Result<Url> {
    Url::parse(&format!("{base}/api/v1/models/{repo}/revisions")).map_err(|e| HubError::Input(format!("endpoint {base}: {e}")))
}

fn files_url(base: &str, repo: &str, rev: &str, root: Option<&str>) -> Result<Url> {
    let mut url = Url::parse(&format!("{base}/api/v1/models/{repo}/repo/files")).map_err(|e| HubError::Input(format!("endpoint {base}: {e}")))?;
    {
        let mut q = url.query_pairs_mut();
        q.append_pair("Revision", rev);
        q.append_pair("Recursive", "true");
        if let Some(root) = root {
            q.append_pair("Root", root);
        }
    }
    Ok(url)
}

struct Resp {
    status: u16,
    body: Vec<u8>,
    total_size: Option<u64>,
    cut: bool,
    /// The base that answered (a fallback base is named, not the first one).
    endpoint: String,
}

/// A page of ModelScope search results.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SearchPage {
    pub models: Vec<ModelHit>,
    pub total_count: u64,
}

/// Parse the OpenAPI search envelope. Pure, so fixtures can prove the shape without a network.
pub fn parse_search_page(body: &[u8]) -> std::result::Result<SearchPage, String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))?;
    if v.get("success").and_then(Value::as_bool) == Some(false) {
        return Err(v.get("message").and_then(Value::as_str).unwrap_or("search answered success=false").to_string());
    }
    let data = v.get("data").or_else(|| v.get("Data")).ok_or_else(|| "no data in the search answer".to_string())?;
    let models = data.get("models").or_else(|| data.get("Models")).and_then(Value::as_array).cloned().unwrap_or_default();
    let total_count = data.get("total_count").or_else(|| data.get("TotalCount")).and_then(Value::as_u64).unwrap_or(models.len() as u64);
    Ok(SearchPage { models: models.iter().filter_map(model_hit).collect(), total_count })
}

fn tag_value<'a>(tags: &'a [&'a str], prefix: &str) -> Option<&'a str> {
    tags.iter().find_map(|t| t.strip_prefix(prefix))
}

/// ModelScope's catalogue row as the same [`ModelHit`] the Hugging Face search returns.
fn model_hit(v: &Value) -> Option<ModelHit> {
    let id = v.get("id").or_else(|| v.get("Id")).and_then(Value::as_str)?.to_string();
    let tags: Vec<&str> = v.get("tags").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let library = tag_value(&tags, "library:").map(str::to_string);
    let is_gguf = library.as_deref() == Some("gguf")
        || tags.iter().any(|t| *t == "custom_tag:gguf")
        || id.to_ascii_lowercase().ends_with("-gguf");
    let quant_tags = tags
        .iter()
        .filter_map(|t| t.strip_prefix("custom_tag:").or(Some(*t)))
        .filter(|t| matches!(*t, "gguf" | "awq" | "gptq" | "mlx" | "8-bit" | "4-bit" | "mxfp4" | "fp8" | "bitsandbytes" | "exl2" | "exl3" | "nvfp4" | "onnx"))
        .map(str::to_string)
        .collect();
    let base = tags.iter().find_map(|t| t.strip_prefix("base_model:")).map(|b| (b.rsplit(':').next().unwrap_or(b).to_string(), "base".to_string()));
    Some(ModelHit {
        id,
        downloads: v.get("downloads").and_then(Value::as_u64).unwrap_or(0),
        likes: v.get("likes").and_then(Value::as_u64).unwrap_or(0),
        trending_score: v.get("trending_score").or_else(|| v.get("trendingScore")).and_then(Value::as_f64),
        pipeline_tag: v.get("tasks").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str).map(str::to_string),
        library_name: library,
        created_at: v.get("created_at").or_else(|| v.get("createdAt")).and_then(Value::as_str).map(str::to_string),
        is_gguf,
        relation: base.as_ref().map(|b| b.1.clone()),
        base_model: base.map(|b| b.0),
        quant_tags,
    })
}

/// Parse the OpenAPI detail envelope into the common metadata shape.
pub fn parse_detail(body: &[u8]) -> std::result::Result<RepoMeta, String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))?;
    let data = v.get("data").or_else(|| v.get("Data")).ok_or_else(|| "no data in the model answer".to_string())?;
    let tags: Vec<String> = data.get("tags").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let tag_refs: Vec<&str> = tags.iter().map(String::as_str).collect();
    let pipeline_tag = data.get("tasks").and_then(Value::as_array).and_then(|a| a.first()).and_then(Value::as_str).map(str::to_string);
    let library_name = tag_value(&tag_refs, "library:").map(str::to_string);
    let base_models = tags.iter().filter_map(|t| t.strip_prefix("base_model:").map(|b| b.rsplit(':').next().unwrap_or(b).to_string())).collect();
    let gated = match data.get("gated") {
        Some(Value::Bool(true)) => Some("auto".to_string()),
        Some(Value::String(s)) if !s.is_empty() && s != "false" => Some(s.clone()),
        _ => None,
    };
    Ok(RepoMeta {
        resolved_sha: None,
        info: RepoInfo {
            downloads: data.get("downloads").and_then(Value::as_u64),
            likes: data.get("likes").and_then(Value::as_u64),
            pipeline_tag,
            library_name,
            gated,
            private: data.get("private").and_then(Value::as_bool),
            last_modified: data.get("last_modified").and_then(Value::as_str).map(str::to_string),
            base_models,
            tags: tags
                .iter()
                .filter(|t| !t.starts_with("base_model:") && !t.starts_with("license:") && !t.starts_with("task:"))
                .map(|t| t.strip_prefix("custom_tag:").unwrap_or(t).to_string())
                .take(24)
                .collect(),
        },
    })
}

/// Parse the older `/api/v1/models/{repo}` answer into the same shape.
pub fn parse_legacy_detail(body: &[u8]) -> std::result::Result<RepoMeta, String> {
    let v: Value = serde_json::from_slice(body).map_err(|e| format!("not JSON: {e}"))?;
    let data = v.get("Data").or_else(|| v.get("data")).ok_or_else(|| "no Data in the model answer".to_string())?;
    let tags: Vec<String> = data.get("Tags").or_else(|| data.get("tags")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let tasks: Vec<String> = data.get("Tasks").or_else(|| data.get("tasks")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let libs: Vec<String> = data.get("Libraries").or_else(|| data.get("libraries")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    let base_models: Vec<String> = data.get("BaseModel").or_else(|| data.get("base_model")).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
    Ok(RepoMeta {
        resolved_sha: None,
        info: RepoInfo {
            downloads: data.get("Downloads").and_then(Value::as_u64),
            likes: data.get("Stars").and_then(Value::as_u64),
            pipeline_tag: tasks.first().cloned(),
            library_name: libs.first().cloned(),
            gated: data.get("IsAccessible").and_then(Value::as_i64).filter(|v| *v == 0).map(|_| "manual".to_string()),
            private: data.get("Visibility").and_then(Value::as_i64).map(|v| v != 1),
            last_modified: data.get("LastUpdatedTime").and_then(Value::as_i64).map(|s| s.to_string()),
            base_models,
            tags: tags.into_iter().take(24).collect(),
        },
    })
}

#[derive(Deserialize)]
struct FilesEnvelope {
    #[serde(default, rename = "Code")]
    code: i64,
    #[serde(default, rename = "Success")]
    success: bool,
    #[serde(default, rename = "Message")]
    message: String,
    #[serde(default, rename = "Data")]
    data: Option<FilesData>,
}

#[derive(Deserialize)]
struct FilesData {
    #[serde(default, rename = "Files")]
    files: Vec<MsFile>,
}

#[derive(Deserialize)]
struct MsFile {
    #[serde(default, rename = "Path")]
    path: String,
    #[serde(default, rename = "Type")]
    kind: String,
    #[serde(default, rename = "Size")]
    size: Option<u64>,
    #[serde(default, rename = "Sha256")]
    sha256: Option<String>,
}

enum FilesParseError {
    /// The envelope identifies a repository that no longer exists (`Success: false`, `Code: 404`).
    NotFound(String),
    /// A malformed or otherwise unsuccessful answer: keep it retryable rather than treating the
    /// hit as permanently gone.
    Invalid(String),
}

impl FilesParseError {
    fn detail(&self) -> &str {
        match self {
            FilesParseError::NotFound(detail) | FilesParseError::Invalid(detail) => detail,
        }
    }
}

fn parse_files_checked(body: &[u8]) -> std::result::Result<Vec<RepoFile>, FilesParseError> {
    let env: FilesEnvelope = serde_json::from_slice(body).map_err(|e| FilesParseError::Invalid(format!("not the files envelope: {e}")))?;
    if !env.success || env.code != 200 {
        let detail = env.message.trim();
        let detail = if detail.is_empty() { format!("files answer Code {}", env.code) } else { detail.to_string() };
        return Err(if env.code == 404 { FilesParseError::NotFound(detail) } else { FilesParseError::Invalid(detail) });
    }
    let data = env.data.ok_or_else(|| FilesParseError::Invalid("no Data in the files answer".to_string()))?;
    let mut files: Vec<RepoFile> = data
        .files
        .into_iter()
        .filter(|f| f.kind.eq_ignore_ascii_case("blob") || f.kind.is_empty())
        .filter(|f| !f.path.is_empty())
        .map(|f| RepoFile {
            path: f.path,
            size: f.size.unwrap_or(0),
            sha256: f.sha256.map(|s| s.to_ascii_lowercase()).filter(|s| plinth_core::hash::is_valid_sha256(s)),
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

/// Parse one `repo/files` answer. A missing repository is reported as its own failure, never as an
/// empty list.
pub fn parse_files(body: &[u8]) -> std::result::Result<Vec<RepoFile>, String> {
    parse_files_checked(body).map_err(|e| e.detail().to_string())
}

fn describe(e: &reqwest::Error) -> String {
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

impl RepoApi for MsClient {
    fn source(&self) -> RepoSource {
        RepoSource::ModelScope
    }

    fn usage(&self) -> Usage {
        self.usage_counters()
    }

    fn list_files<'a>(&'a self, repo: &'a str, rev: &'a str) -> BoxFuture<'a, Result<(Vec<RepoFile>, String)>> {
        Box::pin(async move { MsClient::files(self, repo, rev).await })
    }

    fn model_info<'a>(&'a self, repo: &'a str, rev: &'a str) -> BoxFuture<'a, Result<RepoMeta>> {
        Box::pin(async move { MsClient::detail(self, repo, rev).await })
    }

    fn get_file<'a>(&'a self, repo: &'a str, rev: &'a str, path: &'a str, max: u64) -> BoxFuture<'a, Result<Vec<u8>>> {
        Box::pin(async move {
            let what = format!("{repo}@{rev}:{path} on ModelScope");
            let r = self
                .get(
                    |base| self.file_url(base, repo, rev, path),
                    None,
                    max.saturating_add(1),
                    &what,
                )
                .await?;
            if r.cut || r.body.len() as u64 > max {
                return Err(HubError::BadResponse { endpoint: String::new(), what, detail: format!("file is larger than {max} bytes") });
            }
            Ok(r.body)
        })
    }

    fn read_range<'a>(&'a self, repo: &'a str, rev: &'a str, path: &'a str, start: u64, len: u64) -> BoxFuture<'a, Result<RangeRead>> {
        Box::pin(async move {
            let what = format!("{repo}@{rev}:{path} bytes {start}+{len} on ModelScope");
            let r = self.get(|base| self.file_url(base, repo, rev, path), Some((start, start + len - 1)), len, &what).await?;
            Ok(RangeRead { bytes: r.body, total_size: r.total_size, endpoint: r.endpoint.clone(), past_end: r.status == 416 })
        })
    }

    fn quantized_variants<'a>(&'a self, _repo: &'a str, _limit: usize) -> BoxFuture<'a, Result<crate::discovery::QuantizedVariants>> {
        // ModelScope publishes no `base_model:quantized:<repo>` relation. Returning an empty answer
        // is honest; the search route above is how a person finds the GGUF variants there.
        Box::pin(async { Ok(crate::discovery::QuantizedVariants::default()) })
    }

    fn search<'a>(&'a self, query: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<ModelHit>>> {
        // ModelScope is a GGUF file source here: native packs (including NInfer) are prepared from
        // Hugging Face only, so a ModelScope hit must not surface a pack that preparation refuses.
        Box::pin(async move { Ok(MsClient::search_page(self, query, limit, "downloads").await?.models) })
    }

    fn resolve_revision<'a>(&'a self, repo: &'a str, rev: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async move { MsClient::resolve_revision(self, repo, rev).await })
    }
}

/// Percent-encoded path segment for a repository's file path (kept as a helper for tests and the CLI).
pub fn encode_path(path: &str) -> String {
    pct_encode(path, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = r#"{"success":true,"request_id":"x","data":{
        "models":[
          {"id":"unsloth/Qwen4-35B-A3B-GGUF","display_name":"Qwen4-35B-A3B-GGUF","downloads":2773969,"likes":261,
           "tasks":["image-text-to-text"],"created_at":"2026-12-04T02:21:44Z","last_modified":"2026-12-09T12:44:32Z",
           "tags":["license:apache-2.0","library:gguf","task:image-text-to-text","custom_tag:gguf","custom_tag:unsloth"],
           "private":false,"gated":false},
          {"id":"Qwen/Qwen3.8-27B","downloads":1153888,"likes":1959,"tasks":["image-text-to-text"],
           "tags":["model_type:qwen3_5","library:safetensors"],"gated":false}
        ],"total_count":20993,"page_number":1,"page_size":2}}"#;

    #[test]
    fn the_search_answer_becomes_the_same_hit_shape_as_hugging_face() {
        let p = parse_search_page(SEARCH.as_bytes()).unwrap();
        assert_eq!(p.total_count, 20993);
        assert_eq!(p.models.len(), 2);
        let h = &p.models[0];
        assert_eq!(h.id, "unsloth/Qwen4-35B-A3B-GGUF");
        assert_eq!(h.downloads, 2_773_969);
        assert_eq!(h.likes, 261);
        assert_eq!(h.pipeline_tag.as_deref(), Some("image-text-to-text"));
        assert_eq!(h.library_name.as_deref(), Some("gguf"));
        assert!(h.is_gguf);
        assert_eq!(h.quant_tags, vec!["gguf"], "only quantisation hints, not every custom tag");
        assert!(!p.models[1].is_gguf, "a safetensors repo is listed but not GGUF");
        // a failed envelope is an error, never an empty page
        assert!(parse_search_page(br#"{"success":false,"message":"bad query"}"#).is_err());
        assert!(parse_search_page(b"not json").is_err());
    }

    #[test]
    fn the_detail_answer_carries_downloads_likes_and_family_tags() {
        let body = r#"{"success":true,"data":{"id":"Qwen/Qwen2.5-0.5B-Instruct-GGUF","display_name":"千问2.5-0.5B-Instruct-GGUF",
            "downloads":211247,"likes":32,"tasks":["text-generation"],"private":false,"gated":false,
            "last_modified":"2025-02-26T17:40:28Z","tags":["license:apache-2.0","library:gguf","custom_tag:qwen","base_model:Qwen/Qwen2.5-0.5B-Instruct"]}}"#;
        let m = parse_detail(body.as_bytes()).unwrap();
        assert_eq!(m.info.downloads, Some(211247));
        assert_eq!(m.info.likes, Some(32));
        assert_eq!(m.info.pipeline_tag.as_deref(), Some("text-generation"));
        assert_eq!(m.info.library_name.as_deref(), Some("gguf"));
        assert_eq!(m.info.base_models, vec!["Qwen/Qwen2.5-0.5B-Instruct"]);
        assert!(m.info.tags.contains(&"qwen".to_string()));
        assert!(parse_detail(b"{}").is_err());
    }

    #[test]
    fn the_files_answer_keeps_every_digest_and_skips_trees() {
        let body = r#"{"Code":200,"Success":true,"Data":{"Files":[
            {"Path":"m.gguf","Type":"blob","Size":123,"Sha256":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"},
            {"Path":"sub","Type":"tree","Size":0},
            {"Path":"sub/n.bin","Type":"blob","Size":7,"Sha256":"not-a-digest"},
            {"Path":"README.md","Type":"blob","Size":5,"Sha256":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}
        ]}}"#;
        let files = parse_files(body.as_bytes()).unwrap();
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].path, "README.md", "sorted for a stable plan");
        assert_eq!(files[1].sha256.as_deref(), Some("a".repeat(64).as_str()));
        assert_eq!(files[2].sha256, None, "an invalid digest is dropped, never trusted");
        let missing = br#"{"Code":10990101004,"Success":false,"Message":"revision not found","Data":null}"#;
        assert!(parse_files(missing).is_err());
        let gone = br#"{"Code":404,"Success":false,"Message":"repository not found","Data":null}"#;
        assert!(matches!(parse_files_checked(gone), Err(FilesParseError::NotFound(_))), "a deleted repository keeps its missing status");
        let malformed = br#"not json"#;
        assert!(matches!(parse_files_checked(malformed), Err(FilesParseError::Invalid(_))), "malformed answers stay retryable");
        let failed = br#"{"Code":500,"Success":false,"Message":"temporary failure","Data":null}"#;
        assert!(matches!(parse_files_checked(failed), Err(FilesParseError::Invalid(_))), "a non-404 failure envelope stays retryable");
    }

    #[test]
    fn a_modelscope_listing_groups_shards_companions_and_the_vision_projector() {
        let body = r#"{"Code":200,"Success":true,"Data":{"Files":[
            {"Path":"Q4_K_M/m-00001-of-00002.gguf","Type":"blob","Size":100,"Sha256":"1111111111111111111111111111111111111111111111111111111111111111"},
            {"Path":"Q4_K_M/m-00002-of-00002.gguf","Type":"blob","Size":50,"Sha256":"2222222222222222222222222222222222222222222222222222222222222222"},
            {"Path":"mmproj-F16.gguf","Type":"blob","Size":20,"Sha256":"3333333333333333333333333333333333333333333333333333333333333333"},
            {"Path":"MTP/mtp-m-Q8_0.gguf","Type":"blob","Size":10,"Sha256":"4444444444444444444444444444444444444444444444444444444444444444"}
        ]}}"#;
        let files = parse_files(body.as_bytes()).unwrap();
        let layout = crate::repo::layout(&files, &[]);
        let models: Vec<_> = layout.models().collect();
        assert_eq!(models.len(), 1);
        let g = models[0];
        assert_eq!((g.id.as_str(), g.shards_expected, g.complete, g.total_bytes), ("Q4_K_M/m", 2, true, 150));
        assert_eq!(g.first().sha256.as_deref(), Some("1".repeat(64).as_str()));
        assert_eq!(layout.mmproj().count(), 1, "the projector is found in a ModelScope layout");
        assert_eq!(layout.gguf.iter().filter(|g| g.kind == crate::repo::GgufKind::Draft).count(), 1, "the MTP head is a companion");
    }

    #[test]
    fn legacy_detail_is_a_second_shape_of_the_same_metadata() {
        let body = r#"{"Code":200,"Success":true,"Data":{"Downloads":211237,"Stars":32,"Tasks":["text-generation"],
            "Libraries":["gguf"],"BaseModel":["Qwen/Qwen2.5-0.5B-Instruct"],"Tags":["gguf"],"IsAccessible":1,"Visibility":1,"LastUpdatedTime":1740591628}}"#;
        let m = parse_legacy_detail(body.as_bytes()).unwrap();
        assert_eq!(m.info.downloads, Some(211237));
        assert_eq!(m.info.likes, Some(32));
        assert_eq!(m.info.library_name.as_deref(), Some("gguf"));
        assert_eq!(m.info.base_models, vec!["Qwen/Qwen2.5-0.5B-Instruct"]);
    }

    #[test]
    fn main_lists_at_master_and_a_commit_is_asked_for_as_written() {
        assert_eq!(list_revision("main"), "master");
        assert_eq!(list_revision(""), "master");
        assert_eq!(list_revision("master"), "master");
        assert_eq!(list_revision("v1.2"), "v1.2");
        assert_eq!(list_revision("0123456789abcdef0123456789abcdef01234567"), "0123456789abcdef0123456789abcdef01234567");
    }

    #[test]
    fn the_token_never_prints_and_defaults_to_the_official_origin() {
        let cfg = MsConfig { token: Some(Secret::new("ms_supersecret")), ..Default::default() };
        assert!(!format!("{cfg:?}").contains("ms_supersecret"));
        let c = MsClient::new(cfg).unwrap();
        assert!(!format!("{c:?}").contains("ms_supersecret"));
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(c.token_for(&u("https://modelscope.cn/api/v1/models/a/b")).is_some());
        assert!(c.token_for(&u("https://cdn-lfs.modelscope.cn/x")).is_none());
        assert!(c.token_for(&u("https://huggingface.co/x")).is_none());
        assert!(c.token_for(&u("http://modelscope.cn/x")).is_none());
    }

    #[test]
    fn file_addresses_encode_each_segment() {
        let c = MsClient::new(MsConfig::default()).unwrap();
        let u = c.file_url("https://modelscope.cn", "Qwen/Qwen3 0.6B", "main", "sub dir/m.gguf").unwrap();
        assert_eq!(u.as_str(), "https://modelscope.cn/models/Qwen/Qwen3%200.6B/resolve/main/sub%20dir/m.gguf");
    }

    #[tokio::test]
    async fn modelscope_search_fixture_only_asks_for_gguf_and_never_surfaces_ninfer_packs() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let ninfer_requests = Arc::new(AtomicUsize::new(0));
        let counter = ninfer_requests.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let counter = counter.clone();
                tokio::spawn(async move {
                    let mut request = Vec::new();
                    let mut chunk = [0u8; 4096];
                    while !request.ends_with(b"\r\n\r\n") {
                        let Ok(n) = socket.read(&mut chunk).await else { return };
                        if n == 0 { return; }
                        request.extend_from_slice(&chunk[..n]);
                    }
                    let text = String::from_utf8_lossy(&request);
                    let target = text.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/");
                    let body = if target.contains("filter.library=gguf") {
                        r#"{"success":true,"data":{"models":[{"id":"demo/gguf-model","tags":["library:gguf"],"downloads":1}],"total_count":1}}"#
                    } else {
                        counter.fetch_add(1, Ordering::SeqCst);
                        r#"{"success":true,"data":{"models":[{"id":"demo/ninfer-model","tags":["library:ninfer"],"downloads":1}],"total_count":1}}"#
                    };
                    let header = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    let _ = socket.write_all(header.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                });
            }
        });
        let client = MsClient::new(MsConfig { endpoints: vec![base], retries: 0, ..Default::default() }).unwrap();
        let hits = RepoApi::search(&client, "demo", 5).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "demo/gguf-model");
        assert_eq!(ninfer_requests.load(Ordering::SeqCst), 0, "ModelScope search must not request a library that preparation refuses");
    }
}
