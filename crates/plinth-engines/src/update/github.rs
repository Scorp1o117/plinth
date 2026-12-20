//! Small, cached, rate-limit-aware GitHub lookups.
//!
//! * One request per question (`releases/latest`, `releases/tags/<tag>`): a few KB each.
//! * The answer is cached in `<library>/cache/updates/` for 24 hours. After that a conditional
//!   request (`If-None-Match`) asks again; a `304` costs nothing against GitHub's limit.
//! * Addresses are tried in the order the user set: every mirror (`<mirror>/<official url>`), then
//!   the official address. A source that answered "rate limit exceeded" is not asked again until
//!   its limit resets (remembered in the cache folder), and the older cached answer is used when
//!   nothing answers.
//! * A token (`GITHUB_TOKEN` or `GH_TOKEN` in the environment, the user's own) is sent only to the
//!   official API address, never to a mirror, and is never logged or cached. It only raises the
//!   request limit; without one everything still works.
//! * A mirror is trusted for bytes and for the news ("a new build exists"), never as the only
//!   source of a checksum: see [`GithubClient::official_get`] and `Updater::update`.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::mpsc;
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::library::Library;

pub const DEFAULT_API: &str = "https://api.github.com";
pub const DEFAULT_WEB: &str = "https://github.com";
pub const CACHE_TTL: Duration = Duration::from_secs(24 * 3600);

/// Runs a future on a private runtime and waits for it on a plain thread. Works from any
/// thread, including one that belongs to another tokio runtime.
fn run<F>(f: F) -> F::Output
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    let rt = RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().thread_name("plinth-update").build().expect("tokio runtime")
    });
    let (tx, rx) = mpsc::channel();
    rt.spawn(async move {
        let _ = tx.send(f.await);
    });
    rx.recv().expect("the update runtime stopped")
}

fn now_secs() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// How an answer was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchOrigin {
    /// A fresh answer from the network.
    Network,
    /// The server said the cached answer is still current (HTTP 304).
    NotModified,
    /// The cached answer is younger than 24 hours; nothing was asked.
    Cache,
    /// Nothing answered; this is an older cached answer.
    StaleCache,
}

#[derive(Debug, Clone)]
pub struct Fetched {
    pub body: String,
    pub origin: FetchOrigin,
    /// The address that gave this answer (`https://api.github.com` or `<mirror>/https://api.github.com`).
    pub via: String,
    /// Seconds since the answer was fetched from the network.
    pub age_secs: u64,
    /// Plain-language note when something went wrong on the way (a source was rate limited).
    pub note: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CacheEntry {
    path: String,
    etag: Option<String>,
    via: String,
    fetched_at: u64,
    body: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RateFile {
    /// source base -> unix time when its limit resets
    blocked_until: BTreeMap<String, u64>,
}

#[derive(Clone)]
pub struct GithubClient {
    http: reqwest::Client,
    cache_dir: PathBuf,
    /// Official API base, no trailing slash.
    pub api: String,
    /// Official web base (github.com), no trailing slash.
    pub web: String,
    pub mirrors: Vec<String>,
    pub ttl: Duration,
    /// The user's GitHub token, for the official API address only.
    token: Option<String>,
}

impl std::fmt::Debug for GithubClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GithubClient").field("api", &self.api).field("mirrors", &self.mirrors).field("token", &self.token.as_ref().map(|_| "<set>")).finish()
    }
}

impl GithubClient {
    pub fn new(lib: &Library, mirrors: &[String], proxy: Option<&str>) -> Result<Self> {
        let mut b = crate::download::http_client_builder()
            .user_agent(concat!("plinth/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30));
        if let Some(p) = proxy {
            b = b.proxy(reqwest::Proxy::all(p).map_err(|e| Error::Unsupported(format!("the proxy address {} is not valid ({})", plinth_core::redact::url_for_message(p), proxy_error_kind(&e))))?);
        }
        let http = b.build().map_err(|e| Error::Download { url: String::new(), reason: e.to_string() })?;
        Ok(Self {
            http,
            cache_dir: lib.root().join("cache").join("updates"),
            api: DEFAULT_API.into(),
            web: DEFAULT_WEB.into(),
            mirrors: mirrors.iter().map(|m| m.trim_end_matches('/').to_string()).collect(),
            ttl: CACHE_TTL,
            token: ["GITHUB_TOKEN", "GH_TOKEN"].iter().filter_map(|k| std::env::var(k).ok()).map(|t| t.trim().to_string()).find(|t| !t.is_empty()),
        })
    }

    // Keep manifest fixtures on loopback even when the host has a system proxy.
    #[cfg(test)]
    pub(super) fn for_manifest_test(mut self, address: std::net::SocketAddr) -> Self {
        assert!(address.ip().is_loopback());
        let base = format!("http://{address}");
        self.http = crate::download::http_client_builder()
            .no_proxy()
            .user_agent(concat!("plinth/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap();
        self.with_bases(&base, &base).with_token(None)
    }

    /// Uses this token (or none) instead of the one in the environment. Sent to the official API
    /// address only.
    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.token = token.filter(|t| !t.trim().is_empty());
        self
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    /// Points the client at other servers (tests). Mirrors are not used with a custom base.
    pub fn with_bases(mut self, api: &str, web: &str) -> Self {
        self.api = api.trim_end_matches('/').into();
        self.web = web.trim_end_matches('/').into();
        self
    }

    /// Bases to ask, in order: each mirror in front of the official address, then the official one.
    fn bases(&self, official: &str) -> Vec<String> {
        let mut v: Vec<String> = self.mirrors.iter().map(|m| format!("{m}/{official}")).collect();
        v.push(official.to_string());
        v
    }

    /// The mirror list of this client as [`crate::mirrors::EngineMirrors`], with this client's own download host
    /// added (the official one, or the local server a test points it at).
    pub fn engine_mirrors(&self) -> crate::mirrors::EngineMirrors {
        let m = crate::mirrors::EngineMirrors::new(self.mirrors.clone());
        match crate::mirrors::host_of(&self.web) {
            Some(h) => m.with_hosts(&[&h]),
            None => m,
        }
    }

    /// Download URLs of a release file in the order they are tried: every mirror, then the official address last.
    /// Mirrors carry every host an engine file comes from (`github.com` release assets, `codeload.github.com` source
    /// zips, `raw.githubusercontent.com` scripts and NVIDIA's CUDA archives), because none of them is reachable from a
    /// mainland network without one.
    pub fn download_urls(&self, official_url: &str) -> Vec<String> {
        self.engine_mirrors().candidates(official_url)
    }

    fn cache_file(&self, path: &str) -> PathBuf {
        let h = hex::encode(Sha256::digest(path.as_bytes()));
        self.cache_dir.join(format!("{}.json", &h[..20]))
    }

    fn read_cache(&self, path: &str) -> Option<CacheEntry> {
        let e: CacheEntry = serde_json::from_slice(&std::fs::read(self.cache_file(path)).ok()?).ok()?;
        (e.path == path).then_some(e)
    }

    fn write_cache(&self, e: &CacheEntry) {
        let f = self.cache_file(&e.path);
        let _ = std::fs::create_dir_all(&self.cache_dir);
        let tmp = f.with_extension("tmp");
        if let Ok(bytes) = serde_json::to_vec(e) {
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &f);
            }
        }
    }

    fn rate_file(&self) -> PathBuf {
        self.cache_dir.join("rate-limits.json")
    }

    fn read_rates(&self) -> RateFile {
        std::fs::read(self.rate_file()).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    fn write_rates(&self, r: &RateFile) {
        let _ = std::fs::create_dir_all(&self.cache_dir);
        if let Ok(b) = serde_json::to_vec(r) {
            let _ = std::fs::write(self.rate_file(), b);
        }
    }

    /// GET `<official api>/<path>` (path starts with `/`). `force` skips the 24-hour rule but still
    /// sends the stored ETag.
    pub fn get_json(&self, path: &str, force: bool) -> Result<Fetched> {
        let cached = self.read_cache(path);
        if let Some(c) = &cached {
            let age = now_secs().saturating_sub(c.fetched_at);
            if !force && age < self.ttl.as_secs() {
                return Ok(Fetched { body: c.body.clone(), origin: FetchOrigin::Cache, via: c.via.clone(), age_secs: age, note: None });
            }
        }
        let mut rates = self.read_rates();
        let mut notes: Vec<String> = Vec::new();
        let mut not_found = 0usize;
        let mut asked = 0usize;
        let mut bases = self.bases(&self.api);
        // Explicit refresh asks the origin first. Mirrors can be several releases behind.
        if force { bases.rotate_right(1); }
        for base in &bases {
            if rates.blocked_until.get(base).is_some_and(|t| *t > now_secs()) {
                notes.push(format!("{} is over its request limit until it resets; skipped.", short(base)));
                continue;
            }
            asked += 1;
            let url = format!("{base}{path}");
            let etag = cached.as_ref().filter(|c| &c.via == base).and_then(|c| c.etag.clone());
            let http = self.http.clone();
            let (url2, etag2) = (url.clone(), etag.clone());
            // the token goes to the official address only, never to a mirror
            let token2 = if base == &self.api { self.token.clone() } else { None };
            let reply = run(async move {
                let mut rq = http.get(&url2).header("Accept", "application/vnd.github+json").header("X-GitHub-Api-Version", "2022-11-28");
                if let Some(tok) = &token2 {
                    rq = rq.bearer_auth(tok);
                }
                if let Some(t) = &etag2 {
                    rq = rq.header("If-None-Match", t.as_str());
                }
                let resp = rq.send().await.map_err(|e| e.to_string())?;
                let status = resp.status().as_u16();
                let h = |n: &str| resp.headers().get(n).and_then(|v| v.to_str().ok()).map(str::to_string);
                let (etag, remaining, reset, retry_after) = (h("etag"), h("x-ratelimit-remaining"), h("x-ratelimit-reset"), h("retry-after"));
                let body = resp.text().await.map_err(|e| e.to_string())?;
                Ok::<_, String>((status, etag, remaining, reset, retry_after, body))
            });
            let (status, new_etag, remaining, reset, retry_after, body) = match reply {
                Ok(r) => r,
                Err(e) => {
                    notes.push(format!("{} did not answer ({e}).", short(base)));
                    continue;
                }
            };
            let limited = status == 429
                || (status == 403 && (remaining.as_deref() == Some("0") || retry_after.is_some() || body.to_ascii_lowercase().contains("rate limit")));
            if limited {
                let until = reset
                    .and_then(|r| r.parse::<u64>().ok())
                    .or_else(|| retry_after.and_then(|r| r.parse::<u64>().ok()).map(|s| now_secs() + s))
                    .unwrap_or(now_secs() + 3600);
                rates.blocked_until.insert(base.clone(), until);
                self.write_rates(&rates);
                notes.push(format!("{} is over its request limit; the next try is possible in about {} min.", short(base), until.saturating_sub(now_secs()) / 60 + 1));
                continue;
            }
            match status {
                200 => {
                    // Running low: remember to leave this source alone until the limit resets.
                    if let (Some(rem), Some(res)) = (remaining.as_deref().and_then(|r| r.parse::<u32>().ok()), reset.as_deref().and_then(|r| r.parse::<u64>().ok())) {
                        if rem <= 2 && base == &self.api {
                            rates.blocked_until.insert(base.clone(), res);
                            self.write_rates(&rates);
                        }
                    }
                    self.write_cache(&CacheEntry { path: path.to_string(), etag: new_etag, via: base.clone(), fetched_at: now_secs(), body: body.clone() });
                    return Ok(Fetched { body, origin: FetchOrigin::Network, via: base.clone(), age_secs: 0, note: join_notes(&notes) });
                }
                304 => {
                    if let Some(c) = cached.as_ref().filter(|c| &c.via == base && c.etag.is_some()) {
                        let mut e = CacheEntry { path: c.path.clone(), etag: c.etag.clone(), via: c.via.clone(), fetched_at: now_secs(), body: c.body.clone() };
                        if let Some(t) = new_etag {
                            e.etag = Some(t);
                        }
                        self.write_cache(&e);
                        return Ok(Fetched { body: e.body, origin: FetchOrigin::NotModified, via: base.clone(), age_secs: 0, note: join_notes(&notes) });
                    }
                    notes.push(format!("{} answered `not modified` without a cached answer.", short(base)));
                }
                404 => {
                    not_found += 1;
                    notes.push(format!("{} does not know {path}.", short(base)));
                }
                other => notes.push(format!("{} answered HTTP {other}.", short(base))),
            }
        }
        if let Some(c) = cached {
            return Ok(Fetched {
                age_secs: now_secs().saturating_sub(c.fetched_at),
                body: c.body,
                origin: FetchOrigin::StaleCache,
                via: c.via,
                note: Some(format!("GitHub could not be reached, so an older saved answer is shown. {}", notes.join(" "))),
            });
        }
        if asked > 0 && not_found == asked {
            return Err(Error::Download { url: format!("{}{path}", self.api), reason: "GitHub has no such release".into() });
        }
        Err(Error::Download { url: format!("{}{path}", self.api), reason: format!("GitHub could not be reached and nothing is saved from an earlier check. {}", notes.join(" ")) })
    }

    /// The tag in the redirect of `<web>/<repo>/releases/latest`, without using the API at all.
    /// A single tiny request; used when the API is over its limit.
    pub fn latest_tag_by_redirect(&self, repo: &str) -> Result<String> {
        let url = format!("{}/{repo}/releases/latest", self.web);
        let http = crate::download::http_client_builder()
            .user_agent(concat!("plinth/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(20))
            .build()
            .map_err(|e| Error::Download { url: url.clone(), reason: e.to_string() })?;
        let u = url.clone();
        let loc = run(async move {
            let r = http.head(&u).send().await.map_err(|e| e.to_string())?;
            Ok::<_, String>(r.headers().get("location").and_then(|v| v.to_str().ok()).map(str::to_string))
        })
        .map_err(|reason| Error::Download { url: url.clone(), reason })?;
        loc.and_then(|l| l.rsplit('/').next().map(str::to_string))
            .filter(|t| !t.is_empty())
            .ok_or_else(|| Error::Download { url, reason: "GitHub did not say which release is the latest".into() })
    }

    /// One request to the official API only (no mirror, no cache, no ETag), with the user's token
    /// when there is one. `None` when it does not answer 200 (rate limit, offline). This is where
    /// the checksum of a download comes from when the pinned data has none: a mirror can serve the
    /// bytes but must not be the only voice for their checksum.
    pub fn official_get(&self, path: &str) -> Option<String> {
        let rates = self.read_rates();
        // A saved "over the limit" was probably for requests without a token: a token may still pass.
        if self.token.is_none() && rates.blocked_until.get(&self.api).is_some_and(|t| *t > now_secs()) {
            return None;
        }
        let (http, url, token) = (self.http.clone(), format!("{}{path}", self.api), self.token.clone());
        run(async move {
            let mut rq = http.get(&url).header("Accept", "application/vnd.github+json");
            if let Some(t) = &token {
                rq = rq.bearer_auth(t);
            }
            let r = rq.send().await.ok()?;
            if r.status().as_u16() != 200 {
                return None;
            }
            r.text().await.ok()
        })
    }

    // GitHub generates source archives on request. Never send the API token to codeload.
    pub(super) fn source_zip(&self, url: String) -> Option<Vec<u8>> {
        let http = self.http.clone();
        run(async move {
            let mut r = http.get(url).send().await.ok()?.error_for_status().ok()?;
            let mut bytes = Vec::new();
            while let Some(chunk) = r.chunk().await.ok()? {
                if bytes.len() + chunk.len() > 64 << 20 { return None; }
                bytes.extend_from_slice(&chunk);
            }
            Some(bytes)
        })
    }

    /// Bytes `start..=end` of a file, with one range request to the official address. Only a `206` answer is read: a server
    /// that ignores the range (and would send the whole file) is refused, so this never downloads an archive by accident.
    pub fn range(&self, official_url: &str, start: u64, end: u64) -> Result<Vec<u8>> {
        let (http, url) = (self.http.clone(), official_url.to_string());
        let want = end - start + 1;
        run(async move {
            let r = http.get(&url).header("Range", format!("bytes={start}-{end}")).send().await.map_err(|e| e.to_string())?;
            if r.status().as_u16() != 206 {
                return Err(format!("HTTP {} (no partial answer)", r.status().as_u16()));
            }
            let b = r.bytes().await.map_err(|e| e.to_string())?;
            if b.len() as u64 != want {
                return Err(format!("{} bytes came back for a request of {want}", b.len()));
            }
            Ok(b.to_vec())
        })
        .map_err(|reason| Error::Download { url: official_url.to_string(), reason })
    }

    /// Fetch one exact address so metadata and its signature stay on the same origin.
    pub(crate) fn get_text_exact(&self, url: &str) -> std::result::Result<String, String> {
        let http = self.http.clone();
        let url = url.to_owned();
        run(async move {
            let response = http.get(url).send().await.map_err(|e| e.to_string())?;
            if !response.status().is_success() { return Err(format!("HTTP {}", response.status().as_u16())); }
            response.text().await.map_err(|e| e.to_string())
        })
    }

    pub fn get_text(&self, official_url: &str) -> Result<String> {
        let mut last = String::from("no address answered");
        for u in self.download_urls(official_url) {
            match self.get_text_exact(&u) {
                Ok(t) => return Ok(t),
                Err(e) => last = format!("{}: {e}", short(&u)),
            }
        }
        Err(Error::Download { url: official_url.to_string(), reason: last })
    }

    /// Size in bytes of a downloadable file, from a one-byte request (never downloads the file).
    /// `None` when no address could tell.
    pub fn file_size(&self, official_url: &str) -> Option<u64> {
        let cfg = plinth_runtime::download::remote::HttpConfig { connect_timeout: Duration::from_secs(10), ..Default::default() };
        for u in self.download_urls(official_url) {
            let cfg = cfg.clone();
            let size = run(async move { plinth_runtime::download::remote::head_url(&cfg, &u).await.ok().and_then(|h| h.size) });
            if size.is_some() {
                return size;
            }
        }
        None
    }
}

/// What is wrong with a proxy address, without repeating it (the error of the HTTP library may carry the address).
fn proxy_error_kind(e: &reqwest::Error) -> &'static str {
    if e.is_builder() { "it cannot be used as a proxy" } else { "it was refused" }
}

fn short(base: &str) -> String {
    base.trim_start_matches("https://").trim_start_matches("http://").split("/https://").next().unwrap_or(base).to_string()
}

fn join_notes(n: &[String]) -> Option<String> {
    (!n.is_empty()).then(|| n.join(" "))
}

/// GitHub's JSON for one release. Only the fields Plinth reads.
#[derive(Debug, Clone, Deserialize)]
pub struct GhRelease {
    pub tag_name: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub assets: Vec<GhAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct GhAsset {
    pub name: String,
    #[serde(default)]
    pub size: u64,
    /// `sha256:<hex>` as GitHub publishes it for every release file.
    #[serde(default)]
    pub digest: Option<String>,
    #[serde(default)]
    pub browser_download_url: String,
}

impl GhAsset {
    /// The published SHA-256 (lower-case hex), if there is a valid one.
    pub fn sha256(&self) -> Option<String> {
        let d = self.digest.as_deref()?.strip_prefix("sha256:")?.to_ascii_lowercase();
        plinth_core::hash::is_valid_sha256(&d).then_some(d)
    }
}

pub fn parse_release(body: &str, what: &str) -> Result<GhRelease> {
    serde_json::from_str(body).map_err(|e| Error::Download { url: what.to_string(), reason: format!("GitHub's answer for the release could not be read: {e}") })
}

impl GithubClient {
    pub fn release_latest(&self, repo: &str, force: bool) -> Result<(GhRelease, Fetched)> {
        let f = self.get_json(&format!("/repos/{repo}/releases/latest"), force)?;
        Ok((parse_release(&f.body, repo)?, f))
    }

    pub fn release_by_tag(&self, repo: &str, tag: &str, force: bool) -> Result<(GhRelease, Fetched)> {
        let f = self.get_json(&format!("/repos/{repo}/releases/tags/{tag}"), force)?;
        Ok((parse_release(&f.body, repo)?, f))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bad_proxy_address_is_not_repeated_in_the_error() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        for bad in ["http://user:hunter2@proxy.example:8080/x?token=abc d", "user:hunter2@not a url"] {
            if let Err(e) = GithubClient::new(&lib, &[], Some(bad)) {
                let m = e.to_string();
                assert!(!m.contains("hunter2") && !m.contains("token=abc"), "{m}");
            }
        }
    }
    #[test]
    fn digest_parsing() {
        let a = GhAsset { name: "x".into(), size: 1, digest: Some(format!("sha256:{}", "AB".repeat(32))), browser_download_url: String::new() };
        assert_eq!(a.sha256().unwrap(), "ab".repeat(32));
        let b = GhAsset { digest: Some("sha256:zz".into()), ..a.clone() };
        assert!(b.sha256().is_none());
        let c = GhAsset { digest: None, ..a };
        assert!(c.sha256().is_none());
    }

    #[test]
    fn base_order_and_download_urls() {
        let t = tempfile::tempdir().unwrap();
        let g = GithubClient::new(&Library::new(t.path()), &["https://m1.example/".into(), "https://m2.example".into()], None).unwrap();
        assert_eq!(g.bases("https://api.github.com"), vec!["https://m1.example/https://api.github.com", "https://m2.example/https://api.github.com", "https://api.github.com"]);
        let u = g.download_urls("https://github.com/o/r/releases/download/b1/a.zip");
        assert_eq!(u.len(), 3);
        assert_eq!(u[2], "https://github.com/o/r/releases/download/b1/a.zip");
        // a source zip and an NVIDIA archive take the mirrors too: a mainland network reaches neither host directly
        let c = g.download_urls("https://codeload.github.com/o/r/zip/abc");
        assert_eq!(c.len(), 3, "{c:?}");
        assert!(c[0].starts_with("https://m1.example/https://codeload.github.com/"));
        let n = g.download_urls("https://developer.download.nvidia.com/compute/cuda/redist/x.zip");
        assert_eq!(n.len(), 3, "{n:?}");
        // another host (a model file) is fetched from itself
        assert_eq!(g.download_urls("https://huggingface.co/a/b/x.gguf").len(), 1);
        assert_eq!(short("https://gh-proxy.com/https://api.github.com"), "gh-proxy.com");
    }
}
