//! Opt-in, anonymous comparison of the first two mirrors of a model plan.
//! One downloader owns one immutable network configuration. Never cache URLs from
//! redirects or sample bytes, and never feed sample bytes into the partial file.
use super::{remote, source, source_resolve_url, Control, DownloadRequest, DownloaderConfig, SourceEndpoint, SourceKind};
use futures_util::{AsyncReadExt, TryStreamExt};
use plinth_core::msg::Code;
use reqwest::{header, Client, Url};
use serde::Deserialize;
use std::time::Duration;
use tokio::sync::{watch, Mutex};
use tokio::time::{timeout_at, Instant};

#[cfg(test)]
mod tests;

pub(super) const MIN_REMAINING: u64 = 64 << 20;
const DEADLINE: Duration = Duration::from_secs(2);
const TTL: Duration = Duration::from_secs(90);
const LIST_LIMIT: usize = 64 << 10;
const SAMPLE: usize = (256 << 10) - LIST_LIMIT;

pub(super) struct Selector {
    cache: Mutex<Option<Entry>>,
    pub min_remaining: u64,
}

impl Default for Selector {
    fn default() -> Self {
        Self {
            cache: Mutex::new(None),
            min_remaining: MIN_REMAINING,
        }
    }
}

struct Entry {
    at: Instant,
    repo: String,
    revision: String,
    pair: [SourceEndpoint; 2],
    result: Option<Comparison>,
}

struct Comparison {
    listings: [Vec<File>; 2],
    elapsed: [Duration; 2],
    slow: Option<usize>,
}

#[derive(Deserialize)]
struct File {
    #[serde(alias = "Path")]
    path: String,
    #[serde(alias = "Size")]
    size: u64,
    #[serde(default, alias = "Type", rename = "type")]
    kind: String,
    #[serde(default, rename = "Sha256")]
    sha: Option<String>,
    lfs: Option<Lfs>,
}

#[derive(Deserialize)]
struct Lfs {
    oid: String,
    size: u64,
}

fn matches_file(files: &[File], req: &DownloadRequest, kind: SourceKind) -> bool {
    let mut entries = files.iter().filter(|f| f.path == req.file);
    let (Some(file), None, Some(sha)) = (entries.next(), entries.next(), &req.expected_sha256) else {
        return false;
    };
    if Some(file.size) != req.expected_size {
        return false;
    }
    match kind {
        SourceKind::HuggingFace => {
            file.kind == "file"
                && file
                    .lfs
                    .as_ref()
                    .is_some_and(|l| l.size == file.size && l.oid.eq_ignore_ascii_case(sha))
        }
        SourceKind::ModelScope => file.kind == "blob" && file.sha.as_ref().is_some_and(|s| s.eq_ignore_ascii_case(sha)),
    }
}

pub(super) struct Decision {
    pub code: Code,
    pub swap: bool,
    pub alternate: Option<Duration>,
}

impl Entry {
    fn decision(&self, req: &DownloadRequest, cached: bool) -> Decision {
        let Some(result) = self
            .result
            .as_ref()
            .filter(|r| r.listings.iter().all(|l| matches_file(l, req, self.pair[0].kind)))
        else {
            return Decision {
                code: Code::SmartSourceFallback,
                swap: false,
                alternate: None,
            };
        };
        if let Some(index) = result.slow {
            return Decision {
                code: Code::SmartSourceSlow,
                swap: index == 0,
                alternate: None,
            };
        }
        let [first, second] = result.elapsed;
        // A small timing difference is noise. Honour the original order on a tie.
        let swap = first > second + Duration::from_millis(35) && first > second * 5 / 4;
        let code = if cached {
            Code::SmartSourceCached
        } else if swap {
            Code::SmartSourceFaster
        } else {
            Code::SmartSourceOrder
        };
        Decision {
            code,
            swap,
            alternate: Some(if swap { first } else { second }),
        }
    }
}

fn public_base(ep: &SourceEndpoint) -> Option<Url> {
    let url = Url::parse(&ep.endpoint).ok()?;
    let local = matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"));
    ((url.scheme() == "https" || (local && url.scheme() == "http"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then_some(url)
}

impl Selector {
    // Do not send the next shard straight back to a mirror that became slow.
    // A late observation must never block a transfer or affect another batch.
    pub fn mark_slow(&self, req: &DownloadRequest, source: &SourceEndpoint) {
        let Ok(mut guard) = self.cache.try_lock() else { return };
        let Some(entry) = guard.as_mut().filter(|e| e.repo == req.repo && e.revision == req.revision) else {
            return;
        };
        let Some(index) = entry.pair.iter().position(|ep| ep == source) else {
            return;
        };
        if let Some(result) = &mut entry.result {
            result.slow.get_or_insert(index);
        }
    }

    pub async fn choose(
        &self,
        cfg: &DownloaderConfig,
        client: &Client,
        req: &DownloadRequest,
        plan: &[SourceEndpoint],
        control: &mut watch::Receiver<Control>,
    ) -> Option<Decision> {
        let [a, b, ..] = plan else { return None };
        if cfg.smart_source_files.is_empty()
            || req.expected_size.is_none()
            || !req.file.to_ascii_lowercase().ends_with(".gguf")
            || !plinth_core::hash::is_valid_sha256(req.expected_sha256.as_deref()?)
            || !cfg.smart_source_files.contains(&req.file)
            || a.kind != b.kind
            || req.preferred_source.is_some_and(|k| k != a.kind)
            || cfg.http.token.is_some()
            || cfg.http.modelscope_token.is_some()
            || public_base(a)? == public_base(b)?
            || *control.borrow() != Control::Run
        {
            return None;
        }
        let deadline = Instant::now() + DEADLINE;
        let lookup = async {
            // Single flight even for parallel shards. Waiting for the lock counts against the same deadline.
            let mut guard = timeout_at(deadline, self.cache.lock()).await.ok()?;
            if let Some(hit) = guard.as_ref().filter(|e| {
                e.repo == req.repo && e.revision == req.revision && plan.starts_with(&e.pair) && e.at.elapsed() < TTL
            }) {
                return Some(hit.decision(req, true));
            }
            let result = timeout_at(deadline, compare(cfg, client, req, a, b)).await.ok().flatten();
            let entry = Entry {
                at: Instant::now(),
                repo: req.repo.clone(),
                revision: req.revision.clone(),
                pair: [a.clone(), b.clone()],
                result,
            };
            let decision = entry.decision(req, false);
            *guard = Some(entry);
            Some(decision)
        };
        tokio::select! {
            biased;
            _ = control.changed() => None,
            result = lookup => result,
        }
    }
}

async fn listing(client: &Client, ep: &SourceEndpoint, req: &DownloadRequest, paths: &[String]) -> Option<Vec<File>> {
    let request = match ep.kind {
        SourceKind::HuggingFace => {
            let mut url = remote::url_with(&ep.endpoint, &["api", "models", &req.repo, "paths-info"], "").ok()?;
            url.path_segments_mut().ok()?.push(&req.revision);
            client.post(url).json(&serde_json::json!({"paths": paths}))
        }
        SourceKind::ModelScope => {
            let mut url = remote::url_with(&ep.endpoint, &["api", "v1", "models", &req.repo, "repo", "files"], "").ok()?;
            url.query_pairs_mut()
                .append_pair("Revision", source::modelscope_list_revision(&req.revision))
                .append_pair("Recursive", "true");
            client.get(url)
        }
    };
    let resp = request.header(header::ACCEPT_ENCODING, "identity").send().await.ok()?;
    if resp.status() != 200 || resp.content_length().is_some_and(|n| n > LIST_LIMIT as u64) {
        return None;
    }
    // Bound application reads even on chunked replies, including the final frame.
    let mut bytes = Vec::new();
    resp.bytes_stream()
        .map_err(std::io::Error::other)
        .into_async_read()
        .take(LIST_LIMIT as u64)
        .read_to_end(&mut bytes)
        .await
        .ok()?;
    if bytes.len() == LIST_LIMIT {
        return None;
    }
    match ep.kind {
        SourceKind::HuggingFace => serde_json::from_slice(&bytes).ok(),
        SourceKind::ModelScope => {
            let mut v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
            if v["Success"] != true || v["Code"] != 200 {
                return None;
            }
            serde_json::from_value(v.get_mut("Data")?.get_mut("Files")?.take()).ok()
        }
    }
}

async fn compare(
    cfg: &DownloaderConfig,
    client: &Client,
    req: &DownloadRequest,
    a: &SourceEndpoint,
    b: &SourceEndpoint,
) -> Option<Comparison> {
    // Only ask the configured origins for identity. Both must agree before either receives a Range.
    let meta = remote::no_redirect_client(&cfg.http).ok()?;
    let (one, two) = tokio::join!(
        listing(&meta, a, req, &cfg.smart_source_files),
        listing(&meta, b, req, &cfg.smart_source_files)
    );
    let listings = [one?, two?];
    if !listings.iter().all(|l| matches_file(l, req, a.kind)) {
        return None;
    }
    // Drop the peer request as soon as either mirror ignores Range or breaks its contract.
    let ((first, x), (second, y)) = tokio::try_join!(async { sample(client, a, req).await.ok_or(()) }, async {
        sample(client, b, req).await.ok_or(())
    })
    .ok()?;
    (x == y).then_some(Comparison {
        listings,
        elapsed: [first, second],
        slow: None,
    })
}

async fn sample(client: &Client, ep: &SourceEndpoint, req: &DownloadRequest) -> Option<(Duration, Vec<u8>)> {
    let url = source_resolve_url(ep.kind, &ep.endpoint, &req.repo, &req.revision, &req.file).ok()?;
    let last = SAMPLE as u64 - 1;
    let start = Instant::now();
    let mut resp = client
        .get(url)
        .header(header::RANGE, format!("bytes=0-{last}"))
        .header(header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .ok()?;
    // Never poll a 200 body. Requiring a framed sample also bounds the final chunk.
    if resp.status() != 206
        || resp.content_length()? != SAMPLE as u64
        || remote::parse_content_range(resp.headers().get(header::CONTENT_RANGE)?.to_str().ok()?)?
            != (0, last, req.expected_size?)
    {
        return None;
    }
    let mut bytes = Vec::with_capacity(SAMPLE);
    while bytes.len() < SAMPLE {
        let chunk = resp.chunk().await.ok()??;
        if chunk.len() > SAMPLE - bytes.len() {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    Some((start.elapsed(), bytes))
}

/// Require two consecutive five-second windows below both 512 KiB/s and a
/// quarter of the alternate's measured rate. A job spends this opportunity once.
pub(super) struct Slow {
    start: Instant,
    bytes: u64,
    alternate: Duration,
    previous: bool,
}

impl Slow {
    pub fn new(bytes: u64, alternate: Duration) -> Self {
        Self {
            start: Instant::now(),
            bytes,
            alternate,
            previous: false,
        }
    }
    pub fn sustained(&mut self, bytes: u64) -> bool {
        let elapsed = self.start.elapsed();
        if elapsed < Duration::from_secs(5) {
            return false;
        }
        let rate = bytes.saturating_sub(self.bytes) as f64 / elapsed.as_secs_f64();
        let low = rate < 512.0 * 1024.0 && rate * 4.0 * self.alternate.as_secs_f64() < SAMPLE as f64;
        let switch = self.previous && low;
        self.previous = low;
        self.start = Instant::now();
        self.bytes = bytes;
        switch
    }
}
