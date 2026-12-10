//! Resumable downloader into the plinth-core store (ADR 0002, "plinth-runtime").
//!
//! One download is: dedup check, size probe, `.part` file preallocated at full size, chunks
//! fetched with HTTP `Range` by a bounded number of workers, an in-order streaming SHA-256 that
//! follows the contiguous written prefix, then `Cas::import` (hardlink) and a link under
//! `models/<owner>/<repo>/<revision>/`. Progress survives a crash in `<name>.part.json`.
//!
//! * Endpoints are tried in order. A failure that exhausts the retries of one endpoint moves the
//!   download to the next one, keeping every byte already written (the state is endpoint-neutral).
//! * At most `max_parallel_files` (2 by default, a setting) downloads run at once; a paused download gives its slot back.
//!   Each file is fetched by at most `chunk_concurrency` (4 by default, also a setting) `Range` requests at a time.
//! * Free space that must remain after a download (`space_reserve_bytes`, 512 MiB).
//! * A hash mismatch moves the file to `downloads/quarantine/`. Nothing unverified enters the store.

pub mod links;
pub mod remote;
pub mod state;

use std::collections::VecDeque;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use plinth_core::cas::{CopyPolicy, ImportOptions, Placement};
use plinth_core::msg::{Code, Coded, HasCode};
use reqwest::header::{CONTENT_RANGE, RANGE};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch, Notify, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use crate::budget::{Budget, BudgetError, Deleted, Tally};
use crate::error::{Error, IoContext, Result};
use crate::library::{DownloadStage, Library};
use crate::progress::{ProgressSink, TaskKind, TaskProgress, TaskState};
use crate::settings::Settings;
use crate::util::{read_at, write_all_at};
use remote::{build_client, parse_content_range, probe_size, resolve_url, Authorizer, HttpConfig};
use state::{part_paths, plan_chunk_size, PartState};

pub use remote::{lookup_file, RemoteFile};

const WRITE_BUF: usize = 1 << 20;
const HASH_BLOCK: usize = 4 << 20;

/// Files fetched at the same time (all downloads in one process share this many slots).
pub const DEFAULT_PARALLEL_FILES: usize = 2;
/// `Range` requests per file.
pub const DEFAULT_CHUNK_CONCURRENCY: usize = 4;
/// Free space that must remain on the drive after the download. A half GiB is far more than Windows needs to survive a failed
/// write, and the whole GiB it was before refused a download a drive with room for it.
pub const DEFAULT_SPACE_RESERVE_BYTES: u64 = 512 << 20;
/// The widest values the settings accept (more only annoys a mirror or the uplink).
pub const MAX_PARALLEL_FILES: u32 = 16;
pub const MAX_CHUNK_CONCURRENCY: u32 = 32;

#[derive(Debug, Clone)]
pub struct DownloaderConfig {
    /// Endpoints in the order they are tried.
    pub endpoints: Vec<String>,
    pub http: HttpConfig,
    pub max_parallel_files: usize,
    /// Parallel range requests per file.
    pub chunk_concurrency: usize,
    pub chunk_size: u64,
    /// Free space that must remain after the download.
    pub space_reserve_bytes: u64,
    /// Consecutive failures without progress on one endpoint before moving to the next.
    pub retries_per_endpoint: u32,
    pub retry_backoff: Duration,
    pub save_interval: Duration,
    pub progress_interval: Duration,
}

impl Default for DownloaderConfig {
    fn default() -> Self {
        DownloaderConfig {
            endpoints: crate::settings::DEFAULT_ENDPOINTS.iter().map(|s| s.to_string()).collect(),
            http: HttpConfig::default(),
            max_parallel_files: DEFAULT_PARALLEL_FILES,
            chunk_concurrency: DEFAULT_CHUNK_CONCURRENCY,
            chunk_size: 16 << 20,
            space_reserve_bytes: DEFAULT_SPACE_RESERVE_BYTES,
            retries_per_endpoint: 3,
            retry_backoff: Duration::from_millis(500),
            save_interval: Duration::from_secs(1),
            progress_interval: Duration::from_millis(250),
        }
    }
}

impl DownloaderConfig {
    pub fn from_settings(s: &Settings) -> DownloaderConfig {
        let mut cfg = DownloaderConfig {
            endpoints: s.endpoints.clone(),
            http: HttpConfig { proxy: s.proxy.clone(), token: s.hf_token.clone(), ..HttpConfig::default() },
            ..DownloaderConfig::default()
        };
        // Both are settings of the app and flags of `plinth dl --concurrency`. No number keeps the defaults above.
        if let Some(n) = s.downloads.parallel_files {
            cfg.max_parallel_files = n as usize;
        }
        if let Some(n) = s.downloads.range_requests {
            cfg.chunk_concurrency = n as usize;
        }
        cfg
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadRequest {
    /// `owner/name`.
    pub repo: String,
    pub revision: String,
    /// Path inside the repo, forward slashes.
    pub file: String,
    /// SHA-256 (`lfs.oid`). With it the download is verified and deduplicated before it starts.
    pub expected_sha256: Option<String>,
    pub expected_size: Option<u64>,
}

impl DownloadRequest {
    pub fn new(repo: &str, file: &str) -> DownloadRequest {
        DownloadRequest {
            repo: repo.into(),
            revision: "main".into(),
            file: file.into(),
            expected_sha256: None,
            expected_size: None,
        }
    }

    fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::InvalidRequest(m.into()));
        if self.repo.is_empty() || self.revision.is_empty() || self.file.is_empty() {
            return bad("repo, revision and file must not be empty");
        }
        if self.file.split('/').any(|p| p == ".." || p.is_empty() || p.contains(['\\', ':'])) || self.file.starts_with('/') {
            return bad("file must be a relative path inside the repo");
        }
        if let Some(h) = &self.expected_sha256 {
            plinth_core::hash::check_sha256(h)?;
        }
        Ok(())
    }

    fn label(&self) -> String {
        if self.repo == ASSET_REPO {
            return self.file.clone();
        }
        format!("{}/{}", self.repo, self.file)
    }

    /// Reference key recorded in the store index.
    pub fn manifest_id(&self) -> String {
        format!("{}@{}", self.repo, self.revision)
    }

    fn owner_repo(&self) -> (&str, &str) {
        self.repo.split_once('/').unwrap_or(("_", &self.repo))
    }
}

/// Synthetic repo name that marks a download as a pinned asset (see [`AssetRequest`]).
const ASSET_REPO: &str = "asset";

/// A pinned file at fixed URLs that is not a Hugging Face model file: an engine build, a tool, a
/// runtime library. It uses the same resumable, endpoint-ordered, hash-checking transfer as model
/// files, but the verified file is moved to `dest` instead of into the content store.
///
/// `urls` are tried in order (mirror first, official source last) and each one is the complete
/// URL of the file. `sha256` and `size` are required: an asset without a pin is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssetRequest {
    /// File name shown to the user and used for the partial file.
    pub name: String,
    pub urls: Vec<String>,
    pub sha256: String,
    pub size: u64,
    /// Where the verified file ends up. Must be on the same volume as `<library>/downloads`.
    pub dest: PathBuf,
}

impl AssetRequest {
    fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(Error::InvalidRequest(m.into()));
        if self.name.is_empty() || self.name.contains(['/', '\\', ':']) {
            return bad("asset name must be a plain file name");
        }
        if self.urls.is_empty() {
            return bad("asset has no URL");
        }
        if self.size == 0 {
            return bad("asset size must be known");
        }
        for u in &self.urls {
            let parsed = Url::parse(u).map_err(|e| Error::InvalidRequest(format!("asset URL {}: {e}", plinth_core::redact::url_for_message(u))))?;
            if parsed.scheme() != "https" && !matches!(parsed.host_str(), Some("127.0.0.1" | "localhost")) {
                return bad("asset URLs must be https");
            }
        }
        plinth_core::hash::check_sha256(&self.sha256)?;
        Ok(())
    }

    fn as_request(&self) -> DownloadRequest {
        DownloadRequest {
            repo: ASSET_REPO.into(),
            revision: self.sha256[..16].into(),
            file: self.name.clone(),
            expected_sha256: Some(self.sha256.clone()),
            expected_size: Some(self.size),
        }
    }
}

/// Where a finished download goes.
#[derive(Debug, Clone)]
enum Target {
    /// Content store plus a link under `models/`.
    Store,
    /// The same Hub transfer and CAS, with its link staged outside the model library.
    Staged { stage: DownloadStage, dest: PathBuf },
    /// Complete URLs in order; the verified file is renamed to `dest`.
    Asset { urls: Vec<String>, dest: PathBuf },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadPlacement {
    /// Downloaded, verified and hardlinked into the store.
    Stored,
    /// The store already had this hash; nothing was downloaded.
    AlreadyInStore,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadOutcome {
    pub task_id: String,
    pub placement: DownloadPlacement,
    pub sha256: String,
    pub size: u64,
    pub blob: PathBuf,
    /// `models/<owner>/<repo>/<revision>/<file>`
    pub materialized: PathBuf,
    /// `true` when the SHA-256 was compared with an expected value (otherwise only computed).
    pub verified: bool,
    /// Bytes that were already on disk from an earlier run.
    pub resumed_bytes: u64,
    /// Endpoint that delivered the last bytes (None when skipped).
    pub endpoint: Option<String>,
    /// Endpoints that failed during this download, with the reason.
    pub failed_endpoints: Vec<String>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Run,
    Pause,
    Cancel,
}

/// Pause, resume or cancel a running download, or wait for it.
pub struct DownloadHandle {
    task_id: String,
    control: watch::Sender<Control>,
    join: tokio::task::JoinHandle<Result<DownloadOutcome>>,
}

impl DownloadHandle {
    pub fn task_id(&self) -> &str {
        &self.task_id
    }

    /// Stop transferring, keep the `.part` file and give the download slot back.
    pub fn pause(&self) {
        self.control.send_if_modified(|c| {
            let change = *c == Control::Run;
            if change {
                *c = Control::Pause;
            }
            change
        });
    }

    pub fn resume(&self) {
        self.control.send_if_modified(|c| {
            let change = *c == Control::Pause;
            if change {
                *c = Control::Run;
            }
            change
        });
    }

    /// Stop and delete the partial file and its state.
    pub fn cancel(&self) {
        self.control.send_replace(Control::Cancel);
    }

    /// Stop at once without any cleanup or state save, as if the process had crashed. The
    /// `.part` file and the last saved `.part.json` stay; a later `start` resumes from them.
    pub fn abort(&self) {
        self.join.abort();
    }

    pub fn is_finished(&self) -> bool {
        self.join.is_finished()
    }

    pub async fn wait(self) -> Result<DownloadOutcome> {
        match self.join.await {
            Ok(r) => r,
            Err(e) => Err(Error::Internal(format!("download task failed: {e}"))),
        }
    }
}

struct Inner {
    library: Library,
    cfg: DownloaderConfig,
    client: Client,
    /// Adds the token to a request only when its URL is a token origin.
    auth: Authorizer,
    files: Arc<Semaphore>,
    sink: Arc<dyn ProgressSink>,
    /// PLINTH_MAX_NEW_BYTES guard of this library; None = no limit.
    budget: Option<Budget>,
}

#[derive(Clone)]
pub struct Downloader {
    inner: Arc<Inner>,
}

/// Removes the download from the active set when the task ends, however it ends.
struct ActiveGuard {
    inner: Arc<Inner>,
    key: String,
}

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.inner.library.active_downloads().remove(&self.key);
    }
}

impl Downloader {
    /// The disk budget comes from `PLINTH_MAX_NEW_BYTES` (see [`crate::budget`]); a value that is
    /// not a number is an error.
    pub fn new(library: Library, cfg: DownloaderConfig, sink: Arc<dyn ProgressSink>) -> Result<Downloader> {
        let budget = Budget::from_env(library.root())?;
        Self::with_budget(library, cfg, sink, budget)
    }

    /// [`new`](Self::new) with the disk budget given instead of read from the environment.
    pub fn with_budget(library: Library, cfg: DownloaderConfig, sink: Arc<dyn ProgressSink>, budget: Option<Budget>) -> Result<Downloader> {
        if cfg.endpoints.is_empty() {
            return Err(Error::InvalidRequest("no endpoints configured".into()));
        }
        let client = build_client(&cfg.http)?;
        let auth = Authorizer::new(&cfg.http)?;
        let files = Arc::new(Semaphore::new(cfg.max_parallel_files.max(1)));
        Ok(Downloader { inner: Arc::new(Inner { library, cfg, client, auth, files, sink, budget }) })
    }

    pub fn library(&self) -> &Library {
        &self.inner.library
    }

    /// Queue a download. Must be called inside a tokio runtime.
    pub fn start(&self, req: DownloadRequest) -> Result<DownloadHandle> {
        req.validate()?;
        self.start_target(req, Target::Store)
    }

    /// Stage one Hub file while a caller validates and commits a complete model set.
    pub fn start_staged(&self, req: DownloadRequest, stage: &DownloadStage) -> Result<DownloadHandle> {
        req.validate()?;
        if !stage.path().starts_with(self.inner.library.downloads_dir()) || !stage.path().is_dir() {
            return Err(Error::InvalidRequest("A staged Hub model must stay under downloads".into()));
        }
        if req.file.split('/').any(|part| part.ends_with(['.', ' ']) || part.contains(['\0', '*', '?', '"', '<', '>', '|'])) {
            return Err(Error::InvalidRequest("A staged Hub path must be a regular file name".into()));
        }
        let dest = stage.path().join(&req.file);
        self.start_target(req, Target::Staged { stage: stage.clone(), dest })
    }

    /// Queue a pinned asset (see [`AssetRequest`]). Must be called inside a tokio runtime.
    pub fn start_asset(&self, asset: &AssetRequest) -> Result<DownloadHandle> {
        asset.validate()?;
        self.start_target(asset.as_request(), Target::Asset { urls: asset.urls.clone(), dest: asset.dest.clone() })
    }

    /// Start an asset and wait.
    pub async fn download_asset(&self, asset: &AssetRequest) -> Result<DownloadOutcome> {
        self.start_asset(asset)?.wait().await
    }

    fn start_target(&self, req: DownloadRequest, target: Target) -> Result<DownloadHandle> {
        let key = state::key(&req.repo, &req.revision, &req.file);
        {
            let mut active = self.inner.library.active_downloads();
            if !active.insert(key.clone()) {
                return Err(Error::InvalidRequest(format!("{} is already being downloaded", req.label())));
            }
        }
        let guard = ActiveGuard { inner: self.inner.clone(), key: key.clone() };
        let task_id = format!("download:{key}");
        let (tx, rx) = watch::channel(Control::Run);
        let inner = self.inner.clone();
        let id = task_id.clone();
        let join = tokio::spawn(async move {
            let _guard = guard;
            let label = req.label();
            let result = Job::run(inner.clone(), req, target, id.clone(), rx).await;
            let (state, message) = match &result {
                Ok(o) if o.placement == DownloadPlacement::AlreadyInStore => (TaskState::Skipped, Some(Coded::new(Code::ProgressAlreadyStored))),
                Ok(_) => (TaskState::Done, None),
                Err(Error::Cancelled) => (TaskState::Cancelled, None),
                Err(e) => (TaskState::Failed, Some(e.coded())),
            };
            let (size, endpoint) = match &result {
                Ok(o) => (o.size, o.endpoint.clone()),
                Err(_) => (0, None),
            };
            inner.sink.emit(&TaskProgress {
                task_id: id,
                kind: TaskKind::Download,
                state,
                label,
                bytes_done: size,
                bytes_total: size,
                rate_bps: 0,
                eta_secs: None,
                endpoint,
                message,
            });
            result
        });
        Ok(DownloadHandle { task_id, control: tx, join })
    }

    /// Start and wait.
    pub async fn download(&self, req: DownloadRequest) -> Result<DownloadOutcome> {
        self.start(req)?.wait().await
    }
}

// ------------------------------------------------------------------------------------------

enum Msg {
    Written { idx: usize, n: u64 },
}

enum RoundEnd {
    Complete,
    Paused,
    Cancelled,
    /// The disk budget ran out while writing (the error is in Job::budget_err).
    Budget,
    Failed(String),
}

#[derive(Clone, Copy)]
struct ChunkJob {
    idx: usize,
    pos: u64,
    end: u64, // inclusive
}

/// Smoothed transfer rate.
struct Meter {
    last_at: Instant,
    last_bytes: u64,
    rate: f64,
}

impl Meter {
    fn new(bytes: u64) -> Meter {
        Meter { last_at: Instant::now(), last_bytes: bytes, rate: 0.0 }
    }
    fn update(&mut self, bytes: u64) -> u64 {
        let dt = self.last_at.elapsed().as_secs_f64();
        if dt >= 0.1 {
            let inst = bytes.saturating_sub(self.last_bytes) as f64 / dt;
            self.rate = if self.rate == 0.0 { inst } else { self.rate * 0.7 + inst * 0.3 };
            self.last_at = Instant::now();
            self.last_bytes = bytes;
        }
        self.rate as u64
    }
    fn reset(&mut self, bytes: u64) {
        *self = Meter::new(bytes);
    }
}

struct Job {
    inner: Arc<Inner>,
    req: DownloadRequest,
    target: Target,
    task_id: String,
    control: watch::Receiver<Control>,
    permit: Option<OwnedSemaphorePermit>,
    part: PathBuf,
    state_path: PathBuf,
    state: PartState,
    done: u64,
    first_open: usize,
    file: Arc<File>,
    frontier: Arc<AtomicU64>,
    wake_hasher: Arc<Notify>,
    meter: Meter,
    last_save: Instant,
    last_emit: Instant,
    endpoint: Option<String>,
    message: Option<Coded>,
    /// Disk-budget accounting of this download.
    tally: Option<Tally>,
    /// The first budget overrun reported while writing.
    budget_err: Option<BudgetError>,
}

enum Gate {
    Run,
    Cancelled,
}

impl Job {
    async fn run(inner: Arc<Inner>, req: DownloadRequest, target: Target, task_id: String, mut control: watch::Receiver<Control>) -> Result<DownloadOutcome> {
        let started = Instant::now();
        let emit = |state: TaskState, msg: Option<Coded>| {
            inner.sink.emit(&TaskProgress {
                task_id: task_id.clone(),
                kind: TaskKind::Download,
                state,
                label: req.label(),
                bytes_done: 0,
                bytes_total: req.expected_size.unwrap_or(0),
                rate_bps: 0,
                eta_secs: None,
                endpoint: None,
                message: msg,
            });
        };

        // Wait for one of the parallel-file slots.
        emit(TaskState::Queued, None);
        let permit = match acquire(&inner.files, &mut control).await {
            Some(p) => p,
            None => return Err(Error::Cancelled),
        };
        emit(TaskState::Starting, None);

        let lib = inner.library.clone();
        let manifest_id = req.manifest_id();

        // 1. Dedup before download.
        if let (Target::Asset { dest, .. }, Some(hash)) = (&target, req.expected_sha256.clone()) {
            // A pinned asset that is already in place and correct is not fetched again.
            let dest = dest.clone();
            let size = req.expected_size;
            let present = tokio::task::spawn_blocking(move || -> Option<u64> {
                let len = std::fs::metadata(&dest).ok()?.len();
                if size.is_some_and(|s| s != len) {
                    return None;
                }
                let (sha, _) = plinth_core::hash::sha256_file(&dest).ok()?;
                (sha == hash).then_some(len)
            })
            .await
            .map_err(|e| Error::Internal(e.to_string()))?;
            if let Some(len) = present {
                let Target::Asset { dest, .. } = &target else { unreachable!() };
                return Ok(DownloadOutcome {
                    task_id,
                    placement: DownloadPlacement::AlreadyInStore,
                    sha256: req.expected_sha256.clone().unwrap_or_default(),
                    size: len,
                    blob: dest.clone(),
                    materialized: dest.clone(),
                    verified: true,
                    resumed_bytes: 0,
                    endpoint: None,
                    failed_endpoints: vec![],
                    elapsed_ms: started.elapsed().as_millis() as u64,
                });
            }
        }
        if let (Target::Store | Target::Staged { .. }, Some(hash)) = (&target, req.expected_sha256.clone()) {
            let lib2 = lib.clone();
            let req2 = req.clone();
            let staged = match &target { Target::Staged { stage, dest } => Some((stage.clone(), dest.clone())), _ => None };
            let hit = tokio::task::spawn_blocking(move || -> Result<Option<DownloadOutcome>> {
                let _g = lib2.lock_store();
                let mut cas = lib2.open_cas()?;
                match cas.stored_size(&hash) {
                    Some(size) if req2.expected_size.is_none_or(|s| s == size) => {
                        let dest = if let Some((stage, dest)) = staged {
                            cas.verify_blob(&hash)?;
                            stage.materialize(&cas, &hash, &dest)?
                        } else {
                            cas.add_refs(&req2.manifest_id(), [hash.as_str()])?;
                            materialize_into_models(&lib2, &cas, &req2, &hash)?
                        };
                        Ok(Some(DownloadOutcome {
                            task_id: String::new(),
                            placement: DownloadPlacement::AlreadyInStore,
                            blob: cas.blob_path(&hash)?,
                            sha256: hash,
                            size,
                            materialized: dest,
                            verified: true,
                            resumed_bytes: 0,
                            endpoint: None,
                            failed_endpoints: vec![],
                            elapsed_ms: 0,
                        }))
                    }
                    _ => Ok(None),
                }
            })
            .await
            .map_err(|e| Error::Internal(e.to_string()))??;
            if let Some(mut o) = hit {
                o.task_id = task_id;
                o.elapsed_ms = started.elapsed().as_millis() as u64;
                return Ok(o);
            }
        }

        let endpoints = match &target {
            Target::Store | Target::Staged { .. } => inner.cfg.endpoints.clone(),
            Target::Asset { urls, .. } => urls.clone(),
        };
        let mut failed: Vec<String> = Vec::new();

        // 2. Resume state, or probe the size and start fresh.
        let downloads = lib.downloads_dir();
        std::fs::create_dir_all(&downloads).at(&downloads)?;
        let (part, state_path) = part_paths(&downloads, &req.repo, &req.revision, &req.file);
        let part_len = std::fs::metadata(&part).map(|m| m.len()).ok();
        let existing = PartState::load(&state_path).filter(|s| {
            s.belongs_to(&req.repo, &req.revision, &req.file, req.expected_size, req.expected_sha256.as_deref())
                && part_len == Some(s.size)
        });

        let mut start_idx = 0usize;
        let mut tally: Option<Tally> = None;
        let (state, resumed) = match existing {
            Some(s) => {
                let resumed = s.done_total();
                // Only the bytes still missing are new.
                if let Some(b) = &inner.budget {
                    tally = Some(b.begin(&req.label(), s.size.saturating_sub(resumed))?);
                }
                (s, resumed)
            }
            None => {
                let size = match req.expected_size {
                    Some(s) => s,
                    None => {
                        let mut found = None;
                        for (i, ep) in endpoints.iter().enumerate() {
                            let url = source_url(&target, ep, &req)?;
                            match probe_size(&inner.auth, &inner.client, url).await {
                                Ok(p) => {
                                    found = Some(p.size);
                                    start_idx = i;
                                    break;
                                }
                                Err(e) => failed.push(format!("{ep}: {e}")),
                            }
                        }
                        found.ok_or_else(|| Error::AllEndpointsFailed { attempts: failed.clone() })?
                    }
                };
                // The disk budget is asked before the file is allocated.
                if let Some(b) = &inner.budget {
                    tally = Some(b.begin(&req.label(), size)?);
                }
                // Free space is checked before the file is allocated.
                let allocated = part_len.unwrap_or(0);
                check_space(&downloads, size.saturating_sub(allocated), inner.cfg.space_reserve_bytes)?;
                let _ = std::fs::remove_file(&state_path);
                let f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&part).at(&part)?;
                f.set_len(size).at(&part)?;
                drop(f);
                let mut chunk = plan_chunk_size(size, inner.cfg.chunk_size);
                // A pinned asset may sit behind a server that ignores `Range` (GitHub source
                // archives). It then has to arrive as one request, so make it one chunk.
                if let Target::Asset { urls, .. } = &target {
                    if let Some(first) = urls.first() {
                        let probe = remote::HttpConfig { connect_timeout: Duration::from_secs(10), ..remote::HttpConfig::default() };
                        if let Ok(h) = remote::head_url(&probe, first).await {
                            if h.status / 100 == 2 && !h.ranges {
                                chunk = size;
                            }
                        }
                    }
                }
                let mut st = PartState::new(&req.repo, &req.revision, &req.file, size, chunk, req.expected_sha256.clone());
                st.save(&state_path)?;
                (st, 0)
            }
        };

        let file = Arc::new(
            std::fs::OpenOptions::new().read(true).write(true).open(&part).at(&part)?,
        );
        let size = state.size;
        let frontier = Arc::new(AtomicU64::new(0));
        let wake = Arc::new(Notify::new());
        let hasher = spawn_hasher(file.clone(), size, frontier.clone(), wake.clone());

        let done = state.done_total();
        let mut job = Job {
            inner: inner.clone(),
            req: req.clone(),
            target: target.clone(),
            task_id: task_id.clone(),
            control,
            permit: Some(permit),
            part: part.clone(),
            state_path: state_path.clone(),
            state,
            done,
            first_open: 0,
            file,
            frontier,
            wake_hasher: wake,
            meter: Meter::new(done),
            last_save: Instant::now(),
            last_emit: Instant::now() - Duration::from_secs(10),
            endpoint: None,
            message: if resumed > 0 { Some(Coded::new(Code::ProgressResumed).with("bytes", resumed)) } else { None },
            tally,
            budget_err: None,
        };
        job.advance();

        // 3. Rounds: one endpoint at a time, rotate on failure.
        let mut idx = start_idx;
        let mut no_progress = 0usize;
        let mut budget_abort = false;
        let outcome = loop {
            match job.gate().await {
                Gate::Cancelled => break Err(Error::Cancelled),
                Gate::Run => {}
            }
            let ep = endpoints[idx].clone();
            job.endpoint = Some(ep.clone());
            job.state.endpoint = Some(ep.clone());
            job.meter.reset(job.done);
            job.emit(TaskState::Downloading);
            let before = job.done;
            match job.round(&ep).await {
                RoundEnd::Complete => break Ok(()),
                RoundEnd::Cancelled => break Err(Error::Cancelled),
                RoundEnd::Budget => {
                    budget_abort = true;
                    let e = job.budget_err.take().map(Error::from).unwrap_or_else(|| Error::Internal("disk budget stop without a reason".into()));
                    break Err(e);
                }
                RoundEnd::Paused => {
                    job.save();
                    job.permit = None; // free the slot while paused
                    job.message = Some(Coded::new(Code::ProgressPaused));
                    job.emit(TaskState::Paused);
                    // gate() at the top of the loop waits for resume
                    continue;
                }
                RoundEnd::Failed(why) => {
                    failed.push(format!("{ep}: {why}"));
                    job.save();
                    no_progress = if job.done > before { 0 } else { no_progress + 1 };
                    if no_progress >= endpoints.len() {
                        break Err(Error::AllEndpointsFailed { attempts: failed.clone() });
                    }
                    idx = (idx + 1) % endpoints.len();
                    job.message = Some(Coded::new(Code::ProgressSwitching).with("from", ep.to_string()).with("reason", why.to_string()).with("to", endpoints[idx].to_string()));
                }
            }
        };

        match outcome {
            Err(Error::Cancelled) => {
                hasher.abort();
                let (p, s) = (job.part.clone(), job.state_path.clone());
                let tally = job.tally.take();
                drop(job);
                let freed = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                if really_deleted(&p) {
                    let _ = std::fs::remove_file(&s);
                    give_the_part_back(&inner, &p, freed, tally.as_ref(), "the cancelled download's partial file");
                }
                return Err(Error::Cancelled);
            }
            Err(e) if budget_abort => {
                // The budget ran out: delete the partial file, there is no room to resume into.
                hasher.abort();
                let (p, s) = (job.part.clone(), job.state_path.clone());
                let tally = job.tally.take();
                drop(job);
                let freed = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                if really_deleted(&p) {
                    let _ = std::fs::remove_file(&s);
                    give_the_part_back(&inner, &p, freed, tally.as_ref(), "the partial file of a download that passed the disk budget");
                }
                return Err(e);
            }
            Err(e) => {
                hasher.abort();
                let no_ranges = matches!(&e, Error::AllEndpointsFailed { attempts } if attempts.iter().any(|a| a.contains("ignored the Range header")));
                if no_ranges {
                    // Such a server cannot resume, so a half file is of no use: start over next time.
                    let (p, s) = (job.part.clone(), job.state_path.clone());
                    let tally = job.tally.take();
                    drop(job);
                    let freed = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                    if really_deleted(&p) {
                        let _ = std::fs::remove_file(&s);
                        give_the_part_back(&inner, &p, freed, tally.as_ref(), "the partial file of a server that cannot resume");
                    }
                } else {
                    job.save();
                }
                return Err(e);
            }
            Ok(()) => {}
        }

        // 4. Verify, then store.
        job.frontier.store(size, Ordering::Release);
        job.wake_hasher.notify_one();
        job.message = Some(Coded::new(Code::ProgressVerifying));
        job.emit(TaskState::Verifying);
        let digest = hasher.finish().await?;
        let final_endpoint = job.endpoint.clone();
        // The completed file's bytes were charged on the partial file as they came in; the meter stays here so the record can
        // follow them to where they end up (the store blob, the asset's destination, or the quarantine folder).
        let tally = job.tally.take();
        drop(job); // closes the file handles

        let verified = req.expected_sha256.is_some();
        if let Some(expected) = &req.expected_sha256 {
            if *expected != digest {
                let quarantined = quarantine(&lib, &part, &state_path, &req, expected, &digest)?;
                // The bytes are still on disk, in the quarantine folder: the record follows the file, so the charge is not left on
                // a path that no longer exists (and a cleanup that deletes the quarantined file can give it back).
                if let Some(t) = &tally {
                    let _ = t.rename_charged(&part, &quarantined);
                }
                return Err(Error::HashMismatch { expected: expected.clone(), actual: digest, quarantined });
            }
        }

        inner.sink.emit(&TaskProgress {
            task_id: task_id.clone(),
            kind: TaskKind::Download,
            state: TaskState::Importing,
            label: req.label(),
            bytes_done: size,
            bytes_total: size,
            rate_bps: 0,
            eta_secs: None,
            endpoint: final_endpoint.clone(),
            message: Some(Coded::new(Code::ProgressStoring)),
        });
        let lib2 = lib.clone();
        let req2 = req.clone();
        let part2 = part.clone();
        let state2 = state_path.clone();
        let digest2 = digest.clone();
        let staged = match &target { Target::Staged { stage, dest } => Some((stage.clone(), dest.clone())), _ => None };
        let manifest_id2 = staged.is_none().then_some(manifest_id);
        if let Target::Asset { dest, .. } = &target {
            let (part2, state2, dest2) = (part.clone(), state_path.clone(), dest.clone());
            tokio::task::spawn_blocking(move || -> Result<()> {
                if let Some(p) = dest2.parent() {
                    std::fs::create_dir_all(p).at(p)?;
                }
                // Same volume as the partial file, so this is an atomic rename.
                if dest2.exists() {
                    std::fs::remove_file(&dest2).at(&dest2)?;
                }
                std::fs::rename(&part2, &dest2).at(&dest2)?;
                let _ = std::fs::remove_file(&state2);
                Ok(())
            })
            .await
            .map_err(|e| Error::Internal(e.to_string()))??;
            // The file was renamed onto its destination, so the bytes it holds stayed: the record moves with it.
            if let Some(t) = &tally {
                let _ = t.rename_charged(&part, dest);
            }
            return Ok(DownloadOutcome {
                task_id,
                placement: DownloadPlacement::Stored,
                sha256: digest,
                size,
                blob: dest.clone(),
                materialized: dest.clone(),
                verified,
                resumed_bytes: resumed,
                endpoint: final_endpoint,
                failed_endpoints: failed,
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
        }
        let (blob, dest, placement) = tokio::task::spawn_blocking(move || -> Result<(PathBuf, PathBuf, Placement)> {
            let _g = lib2.lock_store();
            let mut cas = lib2.open_cas()?;
            // the version of the file that was hashed while it came in: its size and modification time now, before it is linked
            let hashed_version = crate::digests::stat(&part2);
            let o = cas.import(
                &part2,
                &ImportOptions { copy: CopyPolicy::forbid(), expect_sha256: Some(digest2.clone()), manifest: manifest_id2 },
            )?;
            debug_assert!(matches!(o.placement, Placement::Hardlinked | Placement::AlreadyPresent));
            let _ = std::fs::remove_file(&part2);
            let _ = std::fs::remove_file(&state2);
            let dest = if let Some((stage, dest)) = staged {
                stage.materialize(&cas, &digest2, &dest)?
            } else {
                materialize_into_models(&lib2, &cas, &req2, &digest2)?
            };
            // Plinth hashed this file as it downloaded it and the store checked the hash again: the digest is recorded for
            // that version of the file. A link to a blob that was already in the store is another file and records nothing.
            if let Some(at) = hashed_version {
                let _ = crate::digests::record_at(lib2.root(), &dest, &digest2, crate::digests::Origin::Download, at);
            }
            Ok((o.blob, dest, o.placement))
        })
        .await
        .map_err(|e| Error::Internal(e.to_string()))??;

        // The import hardlinked the partial file's bytes into the store and removed the part: the record (exactly what this
        // ledger charged for them, this run's bytes and an earlier run's when the download was resumed) moves to the blob, so the
        // cache page gives back those bytes if it deletes the blob, and no record stays on the deleted part. A blob another
        // process had already stored keeps its own record; the part that was made here was deleted, so its bytes go back.
        match placement {
            Placement::AlreadyPresent => give_the_part_back(&inner, &part, size, tally.as_ref(), "a downloaded part the store already had"),
            _ => {
                if let Some(t) = &tally {
                    let _ = t.rename_charged(&part, &blob);
                }
            }
        }

        Ok(DownloadOutcome {
            task_id,
            placement: DownloadPlacement::Stored,
            sha256: digest,
            size,
            blob,
            materialized: dest,
            verified,
            resumed_bytes: resumed,
            endpoint: final_endpoint,
            failed_endpoints: failed,
            elapsed_ms: started.elapsed().as_millis() as u64,
        })
    }

    /// Wait while paused. On resume the download slot is taken again.
    async fn gate(&mut self) -> Gate {
        loop {
            let c = *self.control.borrow_and_update();
            match c {
                Control::Cancel => return Gate::Cancelled,
                Control::Run => {
                    if self.permit.is_none() {
                        self.emit(TaskState::Queued);
                        match acquire(&self.inner.files, &mut self.control).await {
                            Some(p) => self.permit = Some(p),
                            None => return Gate::Cancelled,
                        }
                    }
                    return Gate::Run;
                }
                Control::Pause => {
                    if self.control.changed().await.is_err() {
                        return Gate::Cancelled;
                    }
                }
            }
        }
    }

    fn advance(&mut self) {
        let st = &self.state;
        while self.first_open < st.chunks.len() && st.chunks[self.first_open] == st.chunk_len(self.first_open) {
            self.first_open += 1;
        }
        let f = if self.first_open < st.chunks.len() {
            st.chunk_start(self.first_open) + st.chunks[self.first_open]
        } else {
            st.size
        };
        self.frontier.store(f, Ordering::Release);
        self.wake_hasher.notify_one();
    }

    fn on_written(&mut self, idx: usize, n: u64) {
        if let Some(m) = &self.tally {
            // The bytes are charged on the partial file as they are written: the record then holds exactly what this run charged,
            // a resumed file adds its own bytes to the record an earlier run left on the same path (and none to bytes that were on
            // disk before the ledger existed), and the record follows the file when it becomes the store blob or the asset.
            // Both calls are made even when the first one reports an overrun: the bytes of that last write are in the ledger and
            // the record has to name them, or a refund after the failed run would leave them counted.
            if let Err(e) = m.wrote(n) {
                self.budget_err.get_or_insert(e);
            }
            if let Err(e) = m.charge_path(&self.part, n) {
                self.budget_err.get_or_insert(e);
            }
        }
        // Bytes are flowing again: the "switching endpoint" or "resumed" note is outdated.
        self.message = None;
        self.state.chunks[idx] += n;
        self.done += n;
        self.advance();
    }

    fn save(&mut self) {
        // A failed save only costs re-downloading the bytes since the last good one.
        let _ = self.state.save(&self.state_path);
        self.last_save = Instant::now();
    }

    fn emit(&mut self, state: TaskState) {
        let rate = if state == TaskState::Downloading { self.meter.update(self.done) } else { 0 };
        let remaining = self.state.size.saturating_sub(self.done);
        self.inner.sink.emit(&TaskProgress {
            task_id: self.task_id.clone(),
            kind: TaskKind::Download,
            state,
            label: self.req.label(),
            bytes_done: self.done,
            bytes_total: self.state.size,
            rate_bps: rate,
            eta_secs: (rate > 0).then(|| remaining / rate),
            endpoint: self.endpoint.clone(),
            message: self.message.clone(),
        });
        self.last_emit = Instant::now();
    }

    fn periodic(&mut self) {
        if self.last_emit.elapsed() >= self.inner.cfg.progress_interval {
            self.emit(TaskState::Downloading);
        }
        if self.last_save.elapsed() >= self.inner.cfg.save_interval {
            self.save();
        }
    }

    async fn round(&mut self, endpoint: &str) -> RoundEnd {
        let url = match source_url(&self.target, endpoint, &self.req) {
            Ok(u) => u,
            Err(e) => return RoundEnd::Failed(e.to_string()),
        };
        let mut queue = VecDeque::new();
        for i in 0..self.state.chunks.len() {
            let done = self.state.chunks[i];
            let len = self.state.chunk_len(i);
            if done < len {
                let start = self.state.chunk_start(i);
                queue.push_back(ChunkJob { idx: i, pos: start + done, end: start + len - 1 });
            }
        }
        if queue.is_empty() {
            return RoundEnd::Complete;
        }
        let workers = self.inner.cfg.chunk_concurrency.max(1).min(queue.len());
        let queue = Arc::new(Mutex::new(queue));
        let (tx, mut rx) = mpsc::channel::<Msg>(64);
        let mut set: JoinSet<std::result::Result<(), String>> = JoinSet::new();
        let ctx = Arc::new(WorkerCtx {
            client: self.inner.client.clone(),
            auth: self.inner.auth.clone(),
            url,
            file: self.file.clone(),
            size: self.state.size,
            retries: self.inner.cfg.retries_per_endpoint,
            backoff: self.inner.cfg.retry_backoff,
        });
        for _ in 0..workers {
            set.spawn(chunk_worker(ctx.clone(), queue.clone(), tx.clone()));
        }
        drop(tx);

        let mut control = self.control.clone();
        let mut tick = tokio::time::interval(self.inner.cfg.progress_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut rx_open = true;
        let mut failure: Option<String> = None;

        let end = loop {
            if !rx_open && set.is_empty() {
                break if failure.is_none() && self.first_open == self.state.chunks.len() {
                    RoundEnd::Complete
                } else {
                    RoundEnd::Failed(failure.take().unwrap_or_else(|| "download ended before all chunks were written".into()))
                };
            }
            tokio::select! {
                changed = control.changed() => {
                    if changed.is_err() { set.abort_all(); break RoundEnd::Cancelled; }
                    let c = *control.borrow_and_update();
                    match c {
                        Control::Run => {}
                        Control::Pause => { set.abort_all(); break RoundEnd::Paused; }
                        Control::Cancel => { set.abort_all(); break RoundEnd::Cancelled; }
                    }
                }
                msg = rx.recv(), if rx_open => match msg {
                    Some(Msg::Written { idx, n }) => {
                        self.on_written(idx, n);
                        if self.budget_err.is_some() { set.abort_all(); break RoundEnd::Budget; }
                        self.periodic();
                    }
                    None => rx_open = false,
                },
                res = set.join_next(), if !set.is_empty() => match res {
                    Some(Ok(Ok(()))) | None => {}
                    Some(Ok(Err(e))) => { failure = Some(e); set.abort_all(); }
                    Some(Err(e)) if e.is_cancelled() => {}
                    Some(Err(e)) => { failure = Some(format!("worker crashed: {e}")); set.abort_all(); }
                },
                _ = tick.tick() => self.periodic(),
            }
            if failure.is_some() && !set.is_empty() {
                // Aborted workers finish quickly; keep draining below.
                while set.join_next().await.is_some() {}
            }
        };

        // Count what the workers wrote before they stopped, then make sure they are gone.
        set.abort_all();
        while set.join_next().await.is_some() {}
        while let Ok(Msg::Written { idx, n }) = rx.try_recv() {
            self.on_written(idx, n);
        }
        self.save();
        end
    }
}

async fn acquire(sem: &Arc<Semaphore>, control: &mut watch::Receiver<Control>) -> Option<OwnedSemaphorePermit> {
    loop {
        if *control.borrow_and_update() == Control::Cancel {
            return None;
        }
        tokio::select! {
            p = sem.clone().acquire_owned() => return p.ok(),
            c = control.changed() => { if c.is_err() { return None; } }
        }
    }
}

struct WorkerCtx {
    client: Client,
    auth: Authorizer,
    url: Url,
    file: Arc<File>,
    size: u64,
    retries: u32,
    backoff: Duration,
}

async fn chunk_worker(ctx: Arc<WorkerCtx>, queue: Arc<Mutex<VecDeque<ChunkJob>>>, tx: mpsc::Sender<Msg>) -> std::result::Result<(), String> {
    loop {
        let job = queue.lock().unwrap_or_else(|p| p.into_inner()).pop_front();
        let Some(job) = job else { return Ok(()) };
        fetch_chunk(&ctx, job, &tx).await?;
    }
}

struct ReqError {
    msg: String,
    /// Not worth retrying on this endpoint (404, 403, wrong total size, no Range support).
    fatal: bool,
    /// The connection could not even be opened: one retry, then move on (a dead host costs
    /// seconds per attempt on Windows).
    connect: bool,
}

fn transient(e: impl std::fmt::Display) -> ReqError {
    ReqError { msg: e.to_string(), fatal: false, connect: false }
}

fn fatal(msg: impl Into<String>) -> ReqError {
    ReqError { msg: msg.into(), fatal: true, connect: false }
}

fn from_send(e: reqwest::Error) -> ReqError {
    ReqError { msg: error_chain(&e), fatal: false, connect: e.is_connect() || e.is_timeout() }
}

/// reqwest's own message hides the cause ("error sending request"); append the source chain.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut cur = e.source();
    while let Some(c) = cur {
        s.push_str(": ");
        s.push_str(&c.to_string());
        cur = c.source();
    }
    s
}

async fn fetch_chunk(ctx: &WorkerCtx, job: ChunkJob, tx: &mpsc::Sender<Msg>) -> std::result::Result<(), String> {
    let mut pos = job.pos;
    let mut failures = 0u32;
    while pos <= job.end {
        let before = pos;
        match one_request(ctx, job.idx, &mut pos, job.end, tx).await {
            Ok(()) => {}
            Err(e) => {
                if pos > before {
                    failures = 0;
                }
                failures += 1;
                let allowed = if e.connect { ctx.retries.min(1) } else { ctx.retries };
                if e.fatal || failures > allowed {
                    return Err(e.msg);
                }
                tokio::time::sleep(ctx.backoff * 2u32.saturating_pow(failures - 1)).await;
            }
        }
    }
    Ok(())
}

/// One `Range` request from `*pos` to `end`. Advances `*pos` by every byte it durably wrote.
async fn one_request(ctx: &WorkerCtx, idx: usize, pos: &mut u64, end: u64, tx: &mpsc::Sender<Msg>) -> std::result::Result<(), ReqError> {
    let resp = ctx
        .auth
        .apply(ctx.client.get(ctx.url.clone()), &ctx.url)
        .header(RANGE, format!("bytes={}-{}", *pos, end))
        .send()
        .await
        .map_err(from_send)?;
    let status = resp.status().as_u16();
    match status {
        206 => {
            let cr = resp.headers().get(CONTENT_RANGE).and_then(|v| v.to_str().ok()).and_then(parse_content_range);
            match cr {
                Some((start, _, total)) if start == *pos && total == ctx.size => {}
                Some((start, _, total)) => {
                    return Err(fatal(format!(
                        "Content-Range says start {start} of {total} bytes, expected start {} of {}",
                        *pos, ctx.size
                    )))
                }
                None => return Err(fatal("206 response without a usable Content-Range")),
            }
        }
        200 if *pos == 0 && end + 1 == ctx.size => {}
        200 => return Err(fatal(format!("the server ignored the Range header at {}", plinth_core::redact::url_shape_for_diagnostics(resp.url().as_str())))),
        408 | 425 | 429 | 500..=599 => return Err(transient(format!("HTTP {status} at {}", plinth_core::redact::url_shape_for_diagnostics(resp.url().as_str())))),
        s => return Err(fatal(format!("HTTP {s} at {}", plinth_core::redact::url_shape_for_diagnostics(resp.url().as_str())))),
    }

    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BUF);
    let mut result = Ok(());
    while *pos + (buf.len() as u64) <= end {
        match stream.next().await {
            Some(Ok(bytes)) => {
                let room = (end + 1 - *pos - buf.len() as u64) as usize;
                buf.extend_from_slice(&bytes[..bytes.len().min(room)]);
                if buf.len() >= WRITE_BUF {
                    flush(ctx, idx, pos, &mut buf, tx).await?;
                }
            }
            Some(Err(e)) => {
                result = Err(transient(e));
                break;
            }
            None => break,
        }
    }
    // Keep what arrived even when the stream broke: it is valid data and counts as progress.
    flush(ctx, idx, pos, &mut buf, tx).await?;
    result?;
    if *pos <= end {
        return Err(transient("connection closed before the range was complete"));
    }
    Ok(())
}

async fn flush(ctx: &WorkerCtx, idx: usize, pos: &mut u64, buf: &mut Vec<u8>, tx: &mpsc::Sender<Msg>) -> std::result::Result<(), ReqError> {
    if buf.is_empty() {
        return Ok(());
    }
    let data = std::mem::take(buf);
    let n = data.len() as u64;
    let file = ctx.file.clone();
    let off = *pos;
    tokio::task::spawn_blocking(move || write_all_at(&file, &data, off))
        .await
        .map_err(|e| fatal(format!("write task failed: {e}")))?
        .map_err(|e| fatal(format!("cannot write the partial file: {e}")))?;
    *pos += n;
    buf.reserve(WRITE_BUF);
    tx.send(Msg::Written { idx, n }).await.map_err(|_| fatal("download stopped"))?;
    Ok(())
}

/// In-order SHA-256 over the contiguous prefix that has been written. Returns the hex digest when
/// the whole file has been hashed.
/// Aborts the hash task when dropped, so an aborted download does not leave it holding the file.
struct HasherTask(Option<tokio::task::JoinHandle<Result<String>>>);

impl HasherTask {
    fn abort(&self) {
        if let Some(h) = &self.0 {
            h.abort();
        }
    }

    async fn finish(mut self) -> Result<String> {
        let h = self.0.take().expect("finish is called once");
        h.await.map_err(|e| Error::Internal(format!("hash task failed: {e}")))?
    }
}

impl Drop for HasherTask {
    fn drop(&mut self) {
        self.abort();
    }
}

fn spawn_hasher(file: Arc<File>, size: u64, frontier: Arc<AtomicU64>, wake: Arc<Notify>) -> HasherTask {
    HasherTask(Some(tokio::spawn(async move {
        let mut hasher = Some(Sha256::new());
        let mut pos = 0u64;
        loop {
            let target = frontier.load(Ordering::Acquire).min(size);
            if pos < target {
                let h = hasher.take().expect("hasher present");
                let f = file.clone();
                let from = pos;
                let len = (target - pos).min(HASH_BLOCK as u64) as usize;
                let (h, n) = tokio::task::spawn_blocking(move || -> std::io::Result<(Sha256, usize)> {
                    let mut h = h;
                    let mut buf = vec![0u8; len];
                    let mut got = 0;
                    while got < len {
                        let r = read_at(&f, &mut buf[got..], from + got as u64)?;
                        if r == 0 {
                            return Err(std::io::ErrorKind::UnexpectedEof.into());
                        }
                        got += r;
                    }
                    h.update(&buf);
                    Ok((h, got))
                })
                .await
                .map_err(|e| Error::Internal(e.to_string()))?
                .map_err(|e| Error::Internal(format!("hashing the partial file: {e}")))?;
                hasher = Some(h);
                pos += n as u64;
                continue;
            }
            if pos >= size {
                return Ok(hex::encode(hasher.take().expect("hasher present").finalize()));
            }
            wake.notified().await;
        }
    })))
}

/// The URL of the file on one endpoint: Hub layout for model files, the endpoint itself for assets.
fn source_url(target: &Target, endpoint: &str, req: &DownloadRequest) -> Result<Url> {
    match target {
        Target::Store | Target::Staged { .. } => resolve_url(endpoint, &req.repo, &req.revision, &req.file),
        Target::Asset { .. } => Url::parse(endpoint).map_err(|e| Error::InvalidRequest(format!("asset URL {}: {e}", plinth_core::redact::url_for_message(endpoint)))),
    }
}

fn check_space(dir: &Path, needed: u64, reserve: u64) -> Result<()> {
    let available = fs4::available_space(dir).at(dir)?;
    if available < needed.saturating_add(reserve) {
        return Err(Error::InsufficientSpace { dir: dir.into(), needed: needed.saturating_add(reserve), available });
    }
    Ok(())
}

/// Deletes a file, and says whether its bytes are really off the disk afterwards (`false` when the delete failed and the file is
/// still there, so nothing may be given back for it).
fn really_deleted(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(_) => !path.exists(),
    }
}

/// A partial file that is gone (deleted here, or by the store import): its bytes go back to the ledger, and only those this ledger
/// charged for that path - this run's bytes and, for a resumed download, an earlier run's that were charged on the same file. Bytes
/// that were on disk before the ledger existed were never charged and are never given back. The meter is finished first, so its
/// bytes and their record reach the ledger and the refund takes them out again.
fn give_the_part_back(inner: &Inner, part: &Path, freed: u64, tally: Option<&Tally>, what: &str) {
    if part.exists() {
        return;
    }
    if let Some(t) = tally {
        let _ = t.finish();
    }
    if let Some(b) = &inner.budget {
        let _ = b.give_back_deleted(&[Deleted { path: part.to_path_buf(), freed }], what);
    }
}

/// `downloads/quarantine/<name>.<unix>.bad` plus a `.json` note. Never touches the store.
fn quarantine(lib: &Library, part: &Path, state_path: &Path, req: &DownloadRequest, expected: &str, actual: &str) -> Result<PathBuf> {
    let dir = lib.quarantine_dir();
    std::fs::create_dir_all(&dir).at(&dir)?;
    let name = part.file_name().and_then(|n| n.to_str()).unwrap_or("download.part");
    let dest = dir.join(format!("{name}.{}.bad", state::now_unix()));
    std::fs::rename(part, &dest).at(&dest)?;
    let note = serde_json::json!({
        "repo": req.repo, "revision": req.revision, "file": req.file,
        "expected_sha256": expected, "actual_sha256": actual,
        "quarantined_unix": state::now_unix(),
    });
    let note_path = dest.with_extension("bad.json");
    std::fs::write(&note_path, serde_json::to_vec_pretty(&note).unwrap_or_default()).at(&note_path)?;
    let _ = std::fs::remove_file(state_path);
    Ok(dest)
}

/// Link the blob at `models/<owner>/<repo>/<revision>/<file>`. A same-name entry with another content is replaced under the lock
/// protocol (see [`plinth_runtime::filelock`]): the downloader holds the entry's exclusive lock across the replace, so an engine
/// start that holds the file is told to stop first, and a start that comes after the replace sees the new identity. The old entry is
/// only a link into the store; the blob it points at stays.
fn materialize_into_models(lib: &Library, cas: &plinth_core::cas::Cas, req: &DownloadRequest, hash: &str) -> Result<PathBuf> {
    let (owner, repo) = req.owner_repo();
    let mut dest = lib.model_dir(owner, repo, &req.revision.replace('/', "_"))?;
    for part in req.file.split('/') {
        dest.push(part);
    }
    for _ in 0..3 {
        match cas.materialize(hash, &dest, CopyPolicy::forbid()) {
            Ok(o) => return Ok(o.dest),
            Err(plinth_core::Error::DestinationExists { .. }) => {}
            Err(e) => return Err(e.into()),
        }
        // The name is taken by another file. Making this blob the entry changes the directory entry, so it happens only while
        // holding the exclusive lock of the identity the path names now; then the new file is locked before it becomes the entry.
        let old = match crate::filelock::maintenance_lock(&dest) {
            Ok(l) => l,
            // the entry was replaced (or removed) between the check and the lock: start over on what the path names now
            Err(crate::filelock::LockError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        // The new file is made beside the entry (same volume, so the replace is one rename) and its identity is locked by the
        // protocol before the rename, so the new entry is never opened under an identity nobody holds.
        let tmp = download_temp_path(&dest, hash);
        let _ = std::fs::remove_file(&tmp);
        if let Err(e) = cas.materialize(hash, &tmp, CopyPolicy::forbid()) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
        let new_lock = crate::filelock::replace_locked(&dest, &tmp, &old);
        if new_lock.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        let new_lock = new_lock?;
        drop(new_lock); // the entry is the new file now; a start can take it
        drop(old);
        return Ok(dest);
    }
    Err(Error::InvalidRequest(format!(
        "{} kept being replaced while the download tried to put the new file in place; the download was not used. Try again when nothing else is changing it.",
        dest.display()
    )))
}

/// The file a download writes beside its destination before the replace: same folder (one volume), a name no plan or engine uses.
fn download_temp_path(dest: &Path, hash: &str) -> PathBuf {
    let name = dest.file_name().and_then(|n| n.to_str()).unwrap_or("model");
    let suffix: String = hash.chars().take(12).collect();
    dest.with_file_name(format!(".{name}.plinth-new-{suffix}.tmp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A same-name model entry is only replaced while holding the entry's exclusive lock, and the new file is locked before it becomes
    /// the entry: a start that holds the file (the shared lock) makes the download refuse, and while the download holds the exclusive
    /// lock a start refuses. The next start then finds the new identity.
    #[test]
    fn a_same_name_model_entry_is_replaced_only_under_the_lock_protocol() {
        use plinth_core::cas::{CopyPolicy, ImportOptions};
        // this test takes model locks, so its lock files go to a throw-away folder of the test run, never to the owner's real one
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        let lib = Library::open(t.path().join("lib")).unwrap();
        let mut cas = lib.open_cas().unwrap();
        let blob = t.path().join("blob.bin");
        std::fs::write(&blob, b"the new model bytes").unwrap();
        let imported = cas
            .import(&blob, &ImportOptions { copy: CopyPolicy::forbid(), expect_sha256: None, manifest: None })
            .unwrap();
        let req = DownloadRequest {
            repo: "owner/repo".into(),
            revision: "main".into(),
            file: "model.gguf".into(),
            expected_sha256: None,
            expected_size: None,
        };
        let dest = lib.model_dir("owner", "repo", "main").unwrap().join("model.gguf");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, b"the old model bytes").unwrap();
        // a start holds the file: the replace must refuse and leave the entry as it was
        let start = crate::filelock::start_lock(&dest).unwrap();
        let e = materialize_into_models(&lib, &cas, &req, &imported.hash).unwrap_err();
        assert!(e.to_string().contains("in use"), "a start's lock did not stop the replace: {e}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"the old model bytes");
        drop(start);
        // with the start gone the replace goes ahead, and the entry is the blob's content
        let replaced = materialize_into_models(&lib, &cas, &req, &imported.hash).unwrap();
        assert_eq!(replaced, dest);
        assert_eq!(std::fs::read(&dest).unwrap(), b"the new model bytes");
        // and while a replace holds the entry, a start refuses instead of opening the identity being replaced
        let maintenance = crate::filelock::maintenance_lock(&dest).unwrap();
        let e = crate::filelock::start_lock(&dest).unwrap_err();
        assert!(e.to_string().contains("being replaced"), "{e}");
        drop(maintenance);
        let start = crate::filelock::start_lock(&dest).unwrap();
        assert_eq!(start.identity(), crate::filelock::identity_of(&dest).unwrap());
    }

    /// Row 51 of the limits audit: one half-GiB reserve in all three places (here, the engine download in the CLI and the
    /// content store's copy), not a whole one.
    #[test]
    fn the_space_reserve_and_its_neighbours_are_the_values_the_settings_page_shows() {
        let c = DownloaderConfig::default();
        assert_eq!(c.space_reserve_bytes, 512 << 20);
        assert_eq!(c.chunk_size, 16 << 20, "the chunk size was not part of the change");
        assert_eq!((c.max_parallel_files, c.chunk_concurrency), (2, 4), "defaults unchanged unless a setting says otherwise");
        assert_eq!((DEFAULT_PARALLEL_FILES, DEFAULT_CHUNK_CONCURRENCY), (2, 4));
    }

    /// Rows 55 and 56: both numbers are settings of the app now; empty keeps the defaults above.
    #[test]
    fn the_two_concurrency_settings_are_read_from_settings_json() {
        let empty = Settings::default();
        let c = DownloaderConfig::from_settings(&empty);
        assert_eq!((c.max_parallel_files, c.chunk_concurrency), (2, 4));

        let mut s = Settings::default();
        s.downloads.parallel_files = Some(6);
        s.downloads.range_requests = Some(12);
        let c = DownloaderConfig::from_settings(&s);
        assert_eq!((c.max_parallel_files, c.chunk_concurrency), (6, 12));
        assert_eq!(c.space_reserve_bytes, DEFAULT_SPACE_RESERVE_BYTES, "a concurrency setting must not touch the reserve");
        // the endpoints and proxy still come from the same settings
        s.endpoints = vec!["https://mirror.example".into()];
        assert_eq!(DownloaderConfig::from_settings(&s).endpoints, vec!["https://mirror.example".to_string()]);
    }

    #[test]
    fn a_setting_outside_the_allowed_range_is_refused_and_does_not_start_a_download() {
        let mut s = Settings::default();
        s.downloads.parallel_files = Some(0);
        assert!(s.validate().is_err());
        s.downloads.parallel_files = Some(MAX_PARALLEL_FILES + 1);
        assert!(s.validate().is_err());
        s.downloads.parallel_files = Some(MAX_PARALLEL_FILES);
        assert!(s.validate().is_ok());
        s.downloads.range_requests = Some(MAX_CHUNK_CONCURRENCY + 1);
        assert!(s.validate().is_err());
        s.downloads.range_requests = Some(MAX_CHUNK_CONCURRENCY);
        assert!(s.validate().is_ok());
    }
}
