//! Performance monitor backend (release plan item 8): live samples, the model state, a record per
//! gateway request, a history on disk and the events and queries the desktop needs.
//!
//! ```text
//! sampler thread  every interval (0.5 to 5 s, default 1 s): GPU (NVML / one nvidia-smi child / PDH),
//!                 RAM, engine process group and Plinth's own process -> `Sample`
//!                 -> ring buffer (15 min) -> `metrics://sample`; folded into one `SampleRow` per
//!                 minute -> samples-YYYY-MM-DD.jsonl
//! probe thread    every second while a model runs: the engine's /slots and /metrics -> context
//!                 used / max, busy slots, engine speed; loading percentage from the engine's log
//! gateway         per request: `RequestRecord` (tokens and speeds from the engine's usage and timings)
//!                 -> requests-YYYY-MM-DD.jsonl + `metrics://request`
//! host/supervisor `engine_started/ready/crashed/stopped` -> model state -> `metrics://state`
//! ```
//!
//! Events: [`MetricsEvent::SAMPLE`] `metrics://sample`, [`MetricsEvent::REQUEST`]
//! `metrics://request`, [`MetricsEvent::STATE`] `metrics://state`; read them with
//! [`MetricsService::subscribe`]. Queries: [`MetricsService::query_requests`],
//! [`query_request_series`](MetricsService::query_request_series),
//! [`query_samples`](MetricsService::query_samples) and the CSV exports.

pub mod gpu;
pub mod probe;
pub mod store;
pub mod sys;
pub mod types;
pub mod usage;

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tokio::sync::broadcast;

pub use gpu::GpuMode;
pub use store::{Store, DEFAULT_RETENTION_DAYS};
pub use types::*;

use crate::error::Result;
use crate::library::Library;
use crate::supervisor::InstanceStatus;
use crate::types::EngineId;

pub const MIN_INTERVAL: Duration = Duration::from_millis(500);
pub const MAX_INTERVAL: Duration = Duration::from_secs(5);
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(1);
/// Live samples kept in memory.
pub const RING_MINUTES: u64 = 15;
const RECENT_REQUESTS: usize = 500;

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// `30s`, `15m`, `1h`, `7d`, `2w` (also `1h30m`). `None` for anything else, zero included.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim().to_ascii_lowercase();
    let mut total = 0u64;
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
        } else {
            let n: u64 = num.parse().ok()?;
            num.clear();
            total = total.checked_add(n.checked_mul(match c {
                's' => 1,
                'm' => 60,
                'h' => 3600,
                'd' => 86_400,
                'w' => 604_800,
                _ => return None,
            })?)?;
        }
    }
    (num.is_empty() && total > 0).then(|| Duration::from_secs(total))
}

#[derive(Debug, Clone)]
pub struct MetricsConfig {
    /// Sampling interval, clamped to 0.5..5 s.
    pub interval: Duration,
    pub retention_days: u32,
    /// Where the history lives; `None` keeps everything in memory only.
    pub history_dir: Option<PathBuf>,
    pub gpu: GpuMode,
    /// Ask the engine's /slots and /metrics (llama.cpp) once a second.
    pub probe_engine: bool,
}

impl Default for MetricsConfig {
    fn default() -> Self {
        Self { interval: DEFAULT_INTERVAL, retention_days: DEFAULT_RETENTION_DAYS, history_dir: None, gpu: GpuMode::Auto, probe_engine: true }
    }
}

impl MetricsConfig {
    /// History in `<library>/metrics`.
    pub fn for_library(lib: &Library) -> Self {
        Self { history_dir: Some(lib.root().join("metrics")), ..Self::default() }
    }
}

/// What the sampler is doing, for a settings page and for the cost measurement.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MetricsStatus {
    pub interval_ms: u64,
    /// `nvml`, `nvidia-smi`, `pdh`, or `none` (no GPU source works), or `starting`.
    pub gpu_source: String,
    pub samples_taken: u64,
    pub requests_recorded: u64,
    /// CPU time Windows charged to the sampler and probe threads, and that as a share of one core.
    /// Windows rounds thread times to the scheduler tick (15.6 ms), so short bursts show as 0:
    /// overhead_busy_* is the better figure.
    pub overhead_cpu_ms: f64,
    pub overhead_cpu_percent_of_one_core: f64,
    /// Wall-clock time the sampler thread spent taking samples (an upper bound of its CPU use) and that
    /// as a share of one core since start. The engine probe thread (one HTTP call a second, mostly
    /// waiting) is not in this figure; its CPU time is in overhead_cpu_ms.
    pub overhead_busy_ms: f64,
    pub overhead_busy_percent_of_one_core: f64,
    pub uptime_ms: u64,
    pub history_dir: Option<PathBuf>,
    pub history_bytes: u64,
    pub retention_days: u32,
}

#[derive(Default)]
struct Tracker {
    base: ModelState,
    since_ms: i64,
    /// The supervisor's id of the instance this state is about (see [`ModelStatus::instance`]).
    instance: Option<String>,
    engine: Option<EngineId>,
    alias: Option<String>,
    pid: Option<u32>,
    port: Option<u16>,
    run_dir: Option<PathBuf>,
    started: Option<Instant>,
    /// How many requests had been recorded when the engine instance that runs now was launched. The
    /// ones recorded after it are its own; the earlier ones were served by a model that is gone (a
    /// switch, a restart) or were read back from the history, so they say nothing about the context
    /// and the speed of the instance that runs now. Counted, not timed: two events can share a millisecond.
    requests_at_start: u64,
    error: Option<String>,
    progress: Option<f32>,
    /// llama.cpp: the furthest stage the log shows, and what was told about the file before the launch.
    stage: probe::LoadStage,
    hint: Option<LoadHint>,
    expected_load_ms: u64,
    probe: probe::EngineProbe,
    /// Generation counter: the probe thread drops results that belong to an older instance.
    epoch: u64,
}

/// What the host knows about the model before it launches the engine (see [MetricsService::set_load_hint]).
#[derive(Debug, Clone, PartialEq)]
struct LoadHint {
    file: String,
    bytes: u64,
}

type LiveSource = Arc<dyn Fn() -> LiveRequest + Send + Sync>;

struct Inner {
    interval_ms: AtomicU64,
    stop: AtomicBool,
    started: Instant,
    store: Option<Arc<Store>>,
    retention_days: u32,
    ring: Mutex<VecDeque<Sample>>,
    events: broadcast::Sender<MetricsEvent>,
    tracker: Mutex<Tracker>,
    last_emitted: Mutex<Option<(ModelState, Option<String>, Option<String>, Option<u32>)>>,
    in_flight: AtomicU32,
    /// Where each running request can be looked at, by id (see [InFlight::set_live]).
    live: Mutex<HashMap<u64, LiveSource>>,
    live_seq: AtomicU64,
    load_hint: Mutex<Option<LoadHint>>,
    requests_total: AtomicU64,
    samples_taken: AtomicU64,
    recent: Mutex<VecDeque<RequestRecord>>,
    pid_source: Mutex<Option<Arc<dyn Fn() -> Vec<u32> + Send + Sync>>>,
    gpu_source: Mutex<String>,
    thread_cpu_100ns: AtomicU64,
    probe_cpu_100ns: AtomicU64,
    /// Wall-clock time the sampler thread spent taking samples (not sleeping): an upper bound of
    /// its CPU use, and unlike thread times it is not rounded to the 15.6 ms scheduler tick.
    busy_wall_ns: AtomicU64,
    /// Start of the minute whose rows are not on disk yet.
    unflushed_from_ms: AtomicU64,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

/// Cheap to clone; all clones share one sampler. The threads stop when the last clone is dropped
/// (or on [`shutdown`](MetricsService::shutdown), which also writes the partial minute).
#[derive(Clone)]
pub struct MetricsService {
    inner: Arc<Inner>,
}

impl MetricsService {
    /// Starts the sampler and probe threads. Does not need a Tokio runtime.
    pub fn start(cfg: MetricsConfig) -> Result<Self> {
        let now = now_ms();
        let store = match &cfg.history_dir {
            Some(d) => Some(Arc::new(Store::open(d, cfg.retention_days, now)?)),
            None => None,
        };
        let (events, _) = broadcast::channel(256);
        let interval = cfg.interval.clamp(MIN_INTERVAL, MAX_INTERVAL);
        let inner = Arc::new(Inner {
            interval_ms: AtomicU64::new(interval.as_millis() as u64),
            stop: AtomicBool::new(false),
            started: Instant::now(),
            store: store.clone(),
            retention_days: cfg.retention_days,
            ring: Mutex::new(VecDeque::new()),
            events,
            tracker: Mutex::new(Tracker { since_ms: now, ..Default::default() }),
            last_emitted: Mutex::new(None),
            in_flight: AtomicU32::new(0),
            live: Mutex::new(HashMap::new()),
            live_seq: AtomicU64::new(1),
            load_hint: Mutex::new(None),
            requests_total: AtomicU64::new(0),
            samples_taken: AtomicU64::new(0),
            recent: Mutex::new(VecDeque::new()),
            pid_source: Mutex::new(None),
            gpu_source: Mutex::new("starting".into()),
            thread_cpu_100ns: AtomicU64::new(0),
            probe_cpu_100ns: AtomicU64::new(0),
            busy_wall_ns: AtomicU64::new(0),
            unflushed_from_ms: AtomicU64::new((now - now.rem_euclid(60_000)) as u64),
            threads: Mutex::new(Vec::new()),
        });
        // load the newest requests so the averages and "last request" survive a restart
        if let Some(s) = &store {
            let mut recent = inner.recent.lock().unwrap();
            recent.extend(s.read_requests(now - 6 * 3_600_000, now + 1).into_iter().rev().take(RECENT_REQUESTS).collect::<Vec<_>>().into_iter().rev());
        }
        let sampler = {
            let w = Arc::downgrade(&inner);
            let gpu = cfg.gpu;
            std::thread::Builder::new()
                .name("plinth-metrics".into())
                .spawn(move || sampler_thread(w, store, gpu))
                .map_err(|e| crate::error::Error::Io { path: PathBuf::from("metrics sampler thread"), source: e })?
        };
        let mut threads = vec![sampler];
        if cfg.probe_engine {
            let w = Arc::downgrade(&inner);
            let t = std::thread::Builder::new()
                .name("plinth-metrics-probe".into())
                .spawn(move || probe_thread(w))
                .map_err(|e| crate::error::Error::Io { path: PathBuf::from("metrics probe thread"), source: e })?;
            threads.push(t);
        }
        *inner.threads.lock().unwrap() = threads;
        Ok(Self { inner })
    }

    /// Stops the threads and writes the minute that was in progress.
    pub fn shutdown(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
        let me = std::thread::current().id();
        let ts: Vec<_> = std::mem::take(&mut *self.inner.threads.lock().unwrap());
        for t in ts {
            if t.thread().id() != me {
                let _ = t.join();
            }
        }
    }

    // ----- configuration

    pub fn interval(&self) -> Duration {
        Duration::from_millis(self.inner.interval_ms.load(Ordering::Relaxed))
    }

    /// Takes effect at the next sample. Clamped to 0.5..5 s. (An `nvidia-smi -lms` child, used only
    /// when NVML is missing, keeps the interval it was started with.)
    pub fn set_interval(&self, d: Duration) {
        self.inner.interval_ms.store(d.clamp(MIN_INTERVAL, MAX_INTERVAL).as_millis() as u64, Ordering::Relaxed);
    }

    /// Where to find the process ids of the running engine (its job object). Without it only the
    /// first process of the instance is measured.
    pub fn set_pid_source(&self, f: Arc<dyn Fn() -> Vec<u32> + Send + Sync>) {
        *self.inner.pid_source.lock().unwrap() = Some(f);
    }

    pub fn status(&self) -> MetricsStatus {
        let i = &self.inner;
        let cpu_ms = (i.thread_cpu_100ns.load(Ordering::Relaxed) + i.probe_cpu_100ns.load(Ordering::Relaxed)) as f64 / 10_000.0;
        let busy_ms = i.busy_wall_ns.load(Ordering::Relaxed) as f64 / 1e6;
        let up = i.started.elapsed();
        MetricsStatus {
            interval_ms: i.interval_ms.load(Ordering::Relaxed),
            gpu_source: i.gpu_source.lock().unwrap().clone(),
            samples_taken: i.samples_taken.load(Ordering::Relaxed),
            requests_recorded: i.requests_total.load(Ordering::Relaxed),
            overhead_cpu_ms: cpu_ms,
            overhead_cpu_percent_of_one_core: if up.as_millis() > 0 { cpu_ms / up.as_millis() as f64 * 100.0 } else { 0.0 },
            overhead_busy_ms: busy_ms,
            overhead_busy_percent_of_one_core: if up.as_millis() > 0 { busy_ms / up.as_millis() as f64 * 100.0 } else { 0.0 },
            uptime_ms: up.as_millis() as u64,
            history_dir: i.store.as_ref().map(|s| s.dir().to_path_buf()),
            history_bytes: i.store.as_ref().map_or(0, |s| s.disk_bytes()),
            retention_days: i.retention_days,
        }
    }

    // ----- events and live data

    /// `metrics://sample`, `metrics://request` and `metrics://state` as they happen. A receiver that
    /// falls 256 events behind skips the oldest.
    pub fn subscribe(&self) -> broadcast::Receiver<MetricsEvent> {
        self.inner.events.subscribe()
    }

    /// The newest sample, if one was taken yet.
    pub fn latest(&self) -> Option<Sample> {
        self.inner.ring.lock().unwrap().back().cloned()
    }

    /// Live samples of the last `minutes` (at most 15), oldest first.
    pub fn recent_samples(&self, minutes: u64) -> Vec<Sample> {
        let from = now_ms() - (minutes.min(RING_MINUTES) as i64) * 60_000;
        self.inner.ring.lock().unwrap().iter().filter(|s| s.ts_ms >= from).cloned().collect()
    }

    /// The model state right now.
    pub fn model_status(&self) -> ModelStatus {
        model_status(&self.inner)
    }

    /// The newest requests (in memory, up to 500), newest last.
    pub fn recent_requests(&self, n: usize) -> Vec<RequestRecord> {
        let r = self.inner.recent.lock().unwrap();
        r.iter().skip(r.len().saturating_sub(n)).cloned().collect()
    }

    // ----- model state (called by the host)

    /// A registry runner publication was adopted by the host already ready (the runner's own
    /// publish gate passed before the desktop adopted it). Names the exact publication instance
    /// id so the monitor and the senders of late events speak about the same run.
    pub fn engine_adopted_ready(&self, engine: EngineId, alias: &str, instance: &str, pid: Option<u32>, port: u16) {
        {
            let mut t = self.inner.tracker.lock().unwrap();
            t.epoch += 1;
            t.base = ModelState::Ready;
            t.since_ms = now_ms();
            t.engine = Some(engine);
            t.alias = Some(alias.to_string());
            t.pid = pid;
            t.instance = Some(instance.to_string());
            t.port = Some(port);
            t.run_dir = None;
            t.started = Some(Instant::now());
            t.requests_at_start = self.inner.requests_total.load(Ordering::SeqCst);
            t.error = None;
            t.progress = None;
            t.stage = probe::LoadStage::Starting;
            t.expected_load_ms = 0;
            t.hint = None;
            t.probe = Default::default();
        }
        self.notify();
    }

    /// Ends an adopted model state only when the tracker still names that exact publication
    /// instance: a late old stop/clear must not wipe the successor's monitoring state.
    pub fn engine_adopted_stopped(&self, instance: &str) {
        {
            let mut t = self.inner.tracker.lock().unwrap();
            if t.instance.as_deref() != Some(instance) {
                return;
            }
            let epoch = t.epoch + 1;
            let instance = t.instance.clone();
            *t = Tracker { since_ms: now_ms(), epoch, instance, ..Default::default() };
        }
        self.notify();
    }

    /// Like [`engine_adopted_stopped`](Self::engine_adopted_stopped) for a crashed adopted run.
    pub fn engine_adopted_error(&self, instance: &str, message: impl Into<String>) {
        {
            let mut t = self.inner.tracker.lock().unwrap();
            if t.instance.as_deref() != Some(instance) {
                return;
            }
            t.base = ModelState::Error;
            t.error = Some(message.into());
            t.probe = Default::default();
        }
        self.notify();
    }

    /// A supervisor `Ready` event only applies while the tracker still names that exact supervisor
    /// instance: a late Ready from an old run can never move an adopted or newer run's state.
    pub fn engine_supervisor_ready(&self, instance: &str) {
        let mut done = None;
        {
            let mut t = self.inner.tracker.lock().unwrap();
            if t.instance.as_deref() != Some(instance) {
                return;
            }
            if t.base == ModelState::Loading {
                t.base = ModelState::Ready;
                t.progress = None;
                if let (Some(h), Some(engine), Some(since)) = (t.hint.take(), t.engine, t.started) {
                    done = Some(LoadRecord { ts_ms: now_ms(), engine: engine.as_str().to_string(), file: h.file, bytes: h.bytes, ms: since.elapsed().as_millis() as u64 });
                }
            }
        }
        if let (Some(r), Some(s)) = (done, &self.inner.store) {
            let _ = s.append_load(&r);
        }
        self.notify();
    }

    /// A supervisor error only applies while the tracker still names that exact supervisor
    /// instance; late crash/stop events after an adopted takeover are ignored.
    pub fn engine_supervisor_error(&self, instance: &str, message: impl Into<String>) {
        {
            let mut t = self.inner.tracker.lock().unwrap();
            if t.instance.as_deref() != Some(instance) {
                return;
            }
            t.base = ModelState::Error;
            t.error = Some(message.into());
            t.probe = Default::default();
        }
        self.notify();
    }

    /// A supervisor stop only applies while the tracker still names that exact supervisor
    /// instance: a late old Stopped event cannot turn an adopted or newer run Idle.
    pub fn engine_supervisor_stopped(&self, instance: &str) {
        {
            let mut t = self.inner.tracker.lock().unwrap();
            if t.instance.as_deref() != Some(instance) {
                return;
            }
            let epoch = t.epoch + 1;
            let instance = t.instance.clone();
            *t = Tracker { since_ms: now_ms(), epoch, instance, ..Default::default() };
        }
        self.notify();
    }

    /// The engine process was launched and loads the model.
    pub fn engine_started(&self, status: &InstanceStatus) {
        {
            let mut t = self.inner.tracker.lock().unwrap();
            t.epoch += 1;
            t.base = ModelState::Loading;
            t.engine = Some(status.engine);
            t.alias = Some(status.alias.clone());
            t.pid = status.pid;
            t.instance = Some(status.id.clone());
            t.port = Some(status.port);
            t.run_dir = Some(status.run_dir.clone());
            t.started = Some(Instant::now());
            t.requests_at_start = self.inner.requests_total.load(Ordering::SeqCst);
            t.error = None;
            t.progress = None;
            t.stage = probe::LoadStage::Starting;
            let hint = self.inner.load_hint.lock().unwrap().take();
            t.expected_load_ms = match &hint {
                Some(h) => {
                    let history = self.inner.store.as_ref().map(|s| s.read_loads()).unwrap_or_default();
                    probe::expected_load_ms(&history, status.engine.as_str(), &h.file, h.bytes)
                }
                None => 4000,
            };
            t.hint = hint;
            t.probe = Default::default();
        }
        self.notify();
    }

    /// Tells the service which model file the next `engine_started` is about, so the loading progress can be
    /// estimated from how long earlier loads of it took (and this load remembered for the next time). The host
    /// calls it right before it launches the engine; without it the estimate uses a default duration.
    pub fn set_load_hint(&self, model_file: &str, bytes: u64) {
        *self.inner.load_hint.lock().unwrap() = Some(LoadHint { file: model_file.to_string(), bytes });
    }

    pub fn engine_ready(&self) {
        let mut done = None;
        {
            let mut t = self.inner.tracker.lock().unwrap();
            if t.base == ModelState::Loading {
                t.base = ModelState::Ready;
                t.progress = None;
                if let (Some(h), Some(engine), Some(since)) = (t.hint.take(), t.engine, t.started) {
                    done = Some(LoadRecord { ts_ms: now_ms(), engine: engine.as_str().to_string(), file: h.file, bytes: h.bytes, ms: since.elapsed().as_millis() as u64 });
                }
            }
        }
        if let (Some(r), Some(s)) = (done, &self.inner.store) {
            let _ = s.append_load(&r);
        }
        self.notify();
    }

    /// The engine process ended on its own, or a start failed after the process was launched.
    pub fn engine_error(&self, message: impl Into<String>) {
        {
            let mut t = self.inner.tracker.lock().unwrap();
            t.base = ModelState::Error;
            t.error = Some(message.into());
            t.probe = Default::default();
        }
        self.notify();
    }

    /// The instance was stopped on purpose.
    pub fn engine_stopped(&self) {
        {
            let mut t = self.inner.tracker.lock().unwrap();
            let epoch = t.epoch + 1;
            // The stopped state still names the instance it belonged to: a late `Idle` of an engine that was replaced must
            // not clear its successor (the app checks the id), and a reader can tell the state is about that instance.
            let instance = t.instance.clone();
            *t = Tracker { since_ms: now_ms(), epoch, instance, ..Default::default() };
        }
        self.notify();
    }

    // ----- requests (called by the gateway)

    /// Marks a request as running until the guard is dropped.
    pub fn begin_request(&self) -> InFlight {
        self.inner.in_flight.fetch_add(1, Ordering::SeqCst);
        self.notify();
        InFlight { svc: self.clone(), id: self.inner.live_seq.fetch_add(1, Ordering::Relaxed) }
    }

    /// The requests that are running now and what the gateway has seen of them so far, oldest first. Only requests
    /// that registered a view with [InFlight::set_live] (the gateway's inference requests) are listed.
    pub fn live_requests(&self) -> Vec<LiveRequest> {
        collect_live(&self.inner)
    }

    /// Stores a finished request and pushes `metrics://request`.
    pub fn record_request(&self, rec: RequestRecord) {
        if let Some(s) = &self.inner.store {
            let _ = s.append_request(&rec);
        }
        self.inner.requests_total.fetch_add(1, Ordering::Relaxed);
        {
            let mut r = self.inner.recent.lock().unwrap();
            if r.len() >= RECENT_REQUESTS {
                r.pop_front();
            }
            r.push_back(rec.clone());
        }
        let _ = self.inner.events.send(MetricsEvent::Request(rec));
    }

    fn notify(&self) {
        let st = model_status(&self.inner);
        let key = (st.state, st.error.clone(), st.alias.clone(), st.pid);
        let mut last = self.inner.last_emitted.lock().unwrap();
        if last.as_ref() != Some(&key) {
            *last = Some(key);
            drop(last);
            self.inner.tracker.lock().unwrap().since_ms = now_ms();
            let mut st = st;
            st.state_since_ms = now_ms();
            let _ = self.inner.events.send(MetricsEvent::State(st));
        }
    }

    // ----- queries

    /// Requests with `from_ms <= time < to_ms`, oldest first. Reads the history on disk; without a
    /// history folder, the newest requests in memory.
    pub fn query_requests(&self, from_ms: i64, to_ms: i64) -> Vec<RequestRecord> {
        match &self.inner.store {
            Some(s) => s.read_requests(from_ms, to_ms),
            None => self.inner.recent.lock().unwrap().iter().filter(|r| r.ts_ms >= from_ms && r.ts_ms < to_ms).cloned().collect(),
        }
    }

    /// Requests grouped per minute, hour or day. `tz_offset_minutes` is the local time zone's
    /// offset from UTC (480 for China) so that day buckets start at local midnight.
    pub fn query_request_series(&self, from_ms: i64, to_ms: i64, bucket: Bucket, tz_offset_minutes: i32) -> Vec<RequestBucket> {
        store::aggregate_requests(&self.query_requests(from_ms, to_ms), bucket, tz_offset_minutes as i64 * 60_000)
    }

    /// Minute rows (the downsampled live samples) grouped per minute, hour or day. The minute in
    /// progress is included from the in-memory samples.
    pub fn query_samples(&self, from_ms: i64, to_ms: i64, bucket: Bucket, tz_offset_minutes: i32) -> Vec<SampleRow> {
        let mut rows = match &self.inner.store {
            Some(s) => s.read_sample_rows(from_ms, to_ms),
            None => Vec::new(),
        };
        let from_ring = if self.inner.store.is_some() { self.inner.unflushed_from_ms.load(Ordering::SeqCst) as i64 } else { 0 };
        let ring: Vec<Sample> = self.inner.ring.lock().unwrap().iter().filter(|s| s.ts_ms >= from_ring && s.ts_ms >= from_ms && s.ts_ms < to_ms).cloned().collect();
        let mut by_minute: std::collections::BTreeMap<i64, Vec<Sample>> = Default::default();
        for s in ring {
            by_minute.entry(s.ts_ms.div_euclid(60_000) * 60_000).or_default().push(s);
        }
        for (m, v) in by_minute {
            rows.push(rollup(m, &v));
        }
        rows.retain(|r| r.ts_ms >= from_ms - 60_000 && r.ts_ms < to_ms);
        store::aggregate_samples(&rows, bucket, tz_offset_minutes as i64 * 60_000)
    }

    /// CSV of the raw requests, or of the per-bucket series when `bucket` is given.
    pub fn export_requests_csv(&self, from_ms: i64, to_ms: i64, bucket: Option<Bucket>, tz_offset_minutes: i32) -> String {
        match bucket {
            None => store::requests_to_csv(&self.query_requests(from_ms, to_ms)),
            Some(b) => store::request_buckets_to_csv(&self.query_request_series(from_ms, to_ms, b, tz_offset_minutes), b),
        }
    }

    /// CSV of the downsampled live samples.
    pub fn export_samples_csv(&self, from_ms: i64, to_ms: i64, bucket: Bucket, tz_offset_minutes: i32) -> String {
        store::samples_to_csv(&self.query_samples(from_ms, to_ms, bucket, tz_offset_minutes))
    }

    /// Writes one of the CSV exports to a file (the desktop's "export" button).
    pub fn export_to_file(&self, path: &Path, csv: &str) -> Result<()> {
        std::fs::write(path, csv).map_err(|source| crate::error::Error::Io { path: path.to_path_buf(), source })
    }
}

/// Keeps a request counted as running until it is dropped.
pub struct InFlight {
    svc: MetricsService,
    id: u64,
}

impl InFlight {
    /// Lets `MetricsService::live_requests` and `ModelStatus::live` look at this request until it ends.
    pub fn set_live(&self, view: Arc<dyn Fn() -> LiveRequest + Send + Sync>) {
        self.svc.inner.live.lock().unwrap().insert(self.id, view);
    }
}

fn collect_live(i: &Inner) -> Vec<LiveRequest> {
    // call the views outside the map's lock: they take the request's own lock
    let views: Vec<LiveSource> = i.live.lock().unwrap().values().cloned().collect();
    let mut v: Vec<LiveRequest> = views.iter().map(|f| f()).collect();
    v.sort_by_key(|r| (r.ts_ms, r.id));
    v
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.svc.inner.live.lock().unwrap().remove(&self.id);
        self.svc.inner.in_flight.fetch_sub(1, Ordering::SeqCst);
        self.svc.notify();
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------------------------
// model status

fn avg_speed<'a>(recent: impl DoubleEndedIterator<Item = &'a RequestRecord>) -> Speed {
    let last: Vec<&RequestRecord> = recent.rev().take(20).collect();
    let mean = |f: fn(&RequestRecord) -> Option<f64>| {
        let v: Vec<f64> = last.iter().filter_map(|r| f(r)).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    };
    Speed { prefill_tps: mean(|r| r.prefill_tps), decode_tps: mean(|r| r.decode_tps) }
}

fn model_status(i: &Inner) -> ModelStatus {
    let live = collect_live(i);
    let live_decode_tps = live.iter().rev().find(|r| r.phase == LivePhase::Generating && r.decode_tps.is_some()).and_then(|r| r.decode_tps);
    let t = i.tracker.lock().unwrap();
    let in_flight = i.in_flight.load(Ordering::SeqCst);
    let recent = i.recent.lock().unwrap();
    let slots = t.probe.slots.as_ref();
    let busy = slots.map_or(0, |s| s.busy);
    let state = match t.base {
        ModelState::Ready if in_flight > 0 || busy > 0 => ModelState::Generating,
        s => s,
    };
    let loaded = matches!(t.base, ModelState::Ready);
    // what this instance served itself: a request of the model it replaced, of an earlier run of the same
    // model, or of the history read back at start-up is not what the running engine holds or how fast it is.
    // The records made since it started are the tail of `recent`; a record also names the model it was
    // served by, so one that the replaced instance was still finishing does not count either.
    let own = (i.requests_total.load(Ordering::SeqCst) - t.requests_at_start).min(recent.len() as u64) as usize;
    let mine: Vec<&RequestRecord> = recent
        .iter()
        .skip(recent.len() - own)
        .filter(|r| r.model.as_deref().is_none_or(|m| t.alias.as_deref() == Some(m)))
        .collect();
    // context: a busy slot knows exactly; otherwise what the last request left in the cache
    let last_ok = mine.iter().rev().find(|r| r.status < 400 && r.prompt_tokens.is_some());
    let (ctx_used, ctx_source) = if !loaded {
        (None, None)
    } else if let Some(u) = slots.and_then(|s| s.ctx_used_busy) {
        (Some(u), Some("slots".to_string()))
    } else if let Some(r) = last_ok {
        (Some((r.prompt_tokens.unwrap_or(0) + r.completion_tokens.unwrap_or(0)) as u32), Some("last_request".to_string()))
    } else if slots.is_some() {
        (Some(slots.and_then(|s| s.ctx_used_last).unwrap_or(0)), Some("slots".to_string()))
    } else {
        (None, None)
    };
    // Loading progress: the engine's own percentage when its log has one, else (llama.cpp) the estimate.
    let loading = t.base == ModelState::Loading;
    let elapsed_ms = t.started.map_or(0, |s| s.elapsed().as_millis() as u64);
    let (loading_progress, loading_progress_source, loading_stage, loading_expected_ms) = match (loading, t.progress, t.engine) {
        (false, ..) => (None, None, None, None),
        (true, Some(p), _) => (Some(p), Some("log".to_string()), None, None),
        (true, None, Some(EngineId::LlamaCpp)) => (
            Some(probe::estimate_progress(elapsed_ms, t.expected_load_ms, t.stage)),
            Some("estimate".to_string()),
            Some(t.stage.as_str().to_string()),
            Some(t.expected_load_ms),
        ),
        (true, None, _) => (None, None, None, None),
    };
    let last_speed = mine.iter().rev().find(|r| r.decode_tps.is_some() || r.prefill_tps.is_some()).map_or(Speed::default(), |r| Speed { prefill_tps: r.prefill_tps, decode_tps: r.decode_tps });
    ModelStatus {
        state,
        engine: t.engine,
        alias: t.alias.clone(),
        pid: t.pid,
        instance: t.instance.clone(),
        state_since_ms: t.since_ms,
        loading_progress,
        loading_progress_source,
        loading_stage,
        loading_expected_ms,
        loading_elapsed_ms: (t.base == ModelState::Loading).then(|| t.started.map_or(0, |s| s.elapsed().as_millis() as u64)),
        requests_in_flight: in_flight,
        requests_total: i.requests_total.load(Ordering::Relaxed),
        live,
        live_decode_tps,
        ctx_used,
        ctx_max: if loaded { slots.and_then(|s| s.ctx_max) } else { None },
        ctx_source,
        slots_total: slots.map(|s| s.total),
        slots_busy: slots.map(|s| s.busy),
        last_speed,
        avg_speed: avg_speed(mine.iter().copied()),
        engine_speed: t.probe.speed.filter(|s| s.prefill_tps.is_some() || s.decode_tps.is_some()),
        error: t.error.clone(),
    }
}

// ---------------------------------------------------------------------------------------------
// threads

fn sampler_thread(w: Weak<Inner>, store: Option<Arc<Store>>, mode: GpuMode) {
    let mut source: Option<Box<dyn gpu::GpuSource>> = None;
    let mut next_gpu_try = Instant::now();
    let mut engine_meter = sys::ProcMeter::default();
    let mut own_meter = sys::ProcMeter::default();
    let own_pid = std::process::id();
    let mut minute: Vec<Sample> = Vec::new();
    let mut minute_start = i64::MIN;
    let mut next = Instant::now();
    let flush = |inner: &Inner, minute: &mut Vec<Sample>, start: i64| {
        if minute.is_empty() {
            return;
        }
        let row = rollup(start, minute);
        if let Some(s) = &store {
            let _ = s.append_sample_row(&row);
        }
        inner.unflushed_from_ms.store((start + 60_000) as u64, Ordering::SeqCst);
        minute.clear();
    };
    loop {
        let Some(inner) = w.upgrade() else { break };
        if inner.stop.load(Ordering::SeqCst) {
            flush(&inner, &mut minute, minute_start);
            break;
        }
        // GPU source: (re)detected lazily, so start-up is not held up by NVML or nvidia-smi
        if mode != GpuMode::Off && source.as_mut().is_none_or(|s| !s.alive()) && Instant::now() >= next_gpu_try {
            let iv = Duration::from_millis(inner.interval_ms.load(Ordering::Relaxed));
            source = gpu::detect(mode, iv);
            *inner.gpu_source.lock().unwrap() = source.as_ref().map_or("none", |s| s.name()).to_string();
            next_gpu_try = Instant::now() + Duration::from_secs(30);
        }
        let work_start = Instant::now();
        let ts = now_ms();
        let gpus = source.as_mut().map(|s| s.sample()).unwrap_or_default();
        let pids = {
            let f = inner.pid_source.lock().unwrap().clone();
            let from_source = f.map(|f| f()).unwrap_or_default();
            if from_source.is_empty() {
                inner.tracker.lock().unwrap().pid.into_iter().collect()
            } else {
                from_source
            }
        };
        let engine_process = if pids.is_empty() { None } else { engine_meter.sample(&pids) };
        let sample = Sample {
            ts_ms: ts,
            gpus,
            ram: sys::ram(),
            engine_process,
            plinth_process: own_meter.sample(&[own_pid]),
            model: model_status(&inner),
        };
        // fold into the minute rows
        let m = ts.div_euclid(60_000) * 60_000;
        if m != minute_start {
            flush(&inner, &mut minute, minute_start);
            minute_start = m;
            if let Some(s) = &store {
                if m.rem_euclid(store::DAY_MS) < 60_000 {
                    s.prune(ts); // a new UTC day started
                }
            }
        }
        minute.push(sample.clone());
        {
            let mut ring = inner.ring.lock().unwrap();
            let keep = ts - (RING_MINUTES as i64) * 60_000;
            while ring.front().is_some_and(|s| s.ts_ms < keep) {
                ring.pop_front();
            }
            ring.push_back(sample.clone());
        }
        inner.samples_taken.fetch_add(1, Ordering::Relaxed);
        let _ = inner.events.send(MetricsEvent::Sample(sample));
        inner.busy_wall_ns.fetch_add(work_start.elapsed().as_nanos() as u64, Ordering::Relaxed);
        inner.thread_cpu_100ns.store(sys::thread_cpu_100ns(), Ordering::Relaxed);

        let iv = Duration::from_millis(inner.interval_ms.load(Ordering::Relaxed));
        drop(inner);
        next += iv;
        let now = Instant::now();
        if next <= now {
            next = now + iv; // we fell behind (suspend, debugger): do not burst
        }
        // sleep in short steps so a stop request is noticed quickly
        while Instant::now() < next {
            if w.upgrade().is_none_or(|i| i.stop.load(Ordering::SeqCst)) {
                break;
            }
            std::thread::sleep((next - Instant::now()).min(Duration::from_millis(100)));
        }
    }
    if let Some(inner) = w.upgrade() {
        flush(&inner, &mut minute, minute_start);
    } else if let Some(s) = &store {
        if !minute.is_empty() {
            let _ = s.append_sample_row(&rollup(minute_start, &minute));
        }
    }
    drop(source); // ends an nvidia-smi child
}

fn probe_thread(w: Weak<Inner>) {
    let mut metrics_enabled: Option<bool> = None;
    let mut seen_epoch = 0u64;
    loop {
        let Some(inner) = w.upgrade() else { return };
        if inner.stop.load(Ordering::SeqCst) {
            return;
        }
        let (port, run_dir, base, epoch, engine) = {
            let t = inner.tracker.lock().unwrap();
            (t.port, t.run_dir.clone(), t.base, t.epoch, t.engine)
        };
        if epoch != seen_epoch {
            seen_epoch = epoch;
            metrics_enabled = None;
        }
        if let Some(port) = port {
            match base {
                ModelState::Loading => {
                    if let Some(p) = run_dir.as_deref().and_then(probe::progress_from_logs) {
                        let mut t = inner.tracker.lock().unwrap();
                        if t.epoch == epoch {
                            t.progress = Some(p);
                        }
                    } else if let (Some(dir), Some(EngineId::LlamaCpp)) = (run_dir.as_deref(), engine) {
                        // no percentage in the log: read how far the start has come
                        let stage = ["stderr.log", "stdout.log"].iter().map(|n| probe::llama_stage(&crate::supervisor::log_tail_text(&dir.join(n), 32 * 1024))).max().unwrap_or_default();
                        let mut t = inner.tracker.lock().unwrap();
                        if t.epoch == epoch && stage > t.stage {
                            t.stage = stage;
                        }
                    }
                }
                ModelState::Ready => {
                    let p = probe::probe(port, &mut metrics_enabled);
                    let mut t = inner.tracker.lock().unwrap();
                    if t.epoch == epoch && t.base == ModelState::Ready {
                        t.probe = p;
                    }
                }
                _ => {}
            }
        }
        inner.probe_cpu_100ns.store(sys::thread_cpu_100ns(), Ordering::Relaxed);
        drop(inner);
        let mut waited = 0;
        while waited < 1000 {
            std::thread::sleep(Duration::from_millis(100));
            waited += 100;
            if w.upgrade().is_none_or(|i| i.stop.load(Ordering::SeqCst)) {
                return;
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// minute rows

fn activity(s: ModelState) -> u8 {
    match s {
        ModelState::Idle => 0,
        ModelState::Ready => 1,
        ModelState::Loading => 2,
        ModelState::Generating => 3,
        ModelState::Error => 4,
    }
}

/// Folds the samples of one minute into one row: averages, maxima, the most active model state.
pub fn rollup(minute_start_ms: i64, samples: &[Sample]) -> SampleRow {
    fn mean(v: impl Iterator<Item = f64>) -> Option<f64> {
        let (s, n) = v.fold((0.0, 0u32), |(s, n), x| (s + x, n + 1));
        (n > 0).then(|| s / n as f64)
    }
    fn max(v: impl Iterator<Item = f64>) -> Option<f64> {
        v.fold(None, |m: Option<f64>, x| Some(m.map_or(x, |m| m.max(x))))
    }
    const MIB: f64 = 1024.0 * 1024.0;
    let mut row = SampleRow { ts_ms: minute_start_ms, n: samples.len() as u32, ..Default::default() };
    let ram = || samples.iter().filter_map(|s| s.ram.map(|r| r.used_bytes as f64 / MIB));
    row.ram_used_mib_avg = mean(ram());
    row.ram_used_mib_max = max(ram());
    row.ram_total_mib = samples.iter().rev().find_map(|s| s.ram.map(|r| r.total_bytes as f64 / MIB));
    let rss = || samples.iter().filter_map(|s| s.engine_process.as_ref().map(|p| p.rss_bytes as f64 / MIB));
    row.engine_rss_mib_avg = mean(rss());
    row.engine_rss_mib_max = max(rss());
    row.engine_cpu_percent_avg = mean(samples.iter().filter_map(|s| s.engine_process.as_ref().map(|p| p.cpu_percent as f64)));
    row.plinth_cpu_percent_avg = mean(samples.iter().filter_map(|s| s.plinth_process.as_ref().map(|p| p.cpu_percent as f64)));
    let mut idx: Vec<u32> = samples.iter().flat_map(|s| s.gpus.iter().map(|g| g.index)).collect();
    idx.sort_unstable();
    idx.dedup();
    for i in idx {
        let g = || samples.iter().filter_map(move |s| s.gpus.iter().find(|g| g.index == i));
        row.gpus.push(GpuRow {
            index: i,
            name: g().last().map(|g| g.name.clone()).unwrap_or_default(),
            vram_used_mib_avg: mean(g().filter_map(|g| g.vram_used_mib.map(|v| v as f64))),
            vram_used_mib_max: max(g().filter_map(|g| g.vram_used_mib.map(|v| v as f64))),
            vram_total_mib: g().filter_map(|g| g.vram_total_mib).last().map(|v| v as f64),
            gpu_util_percent_avg: mean(g().filter_map(|g| g.gpu_util_percent.map(f64::from))),
            gpu_util_percent_max: max(g().filter_map(|g| g.gpu_util_percent.map(f64::from))),
            mem_util_percent_avg: mean(g().filter_map(|g| g.mem_util_percent.map(f64::from))),
            temperature_c_max: max(g().filter_map(|g| g.temperature_c.map(f64::from))),
            power_w_avg: mean(g().filter_map(|g| g.power_w.map(f64::from))),
            power_w_max: max(g().filter_map(|g| g.power_w.map(f64::from))),
        });
    }
    row.generating_samples = samples.iter().filter(|s| s.model.state == ModelState::Generating).count() as u32;
    row.model_state = samples.iter().map(|s| s.model.state).max_by_key(|s| activity(*s)).unwrap_or_default();
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(ts: i64, vram: u64, util: f32, state: ModelState) -> Sample {
        Sample {
            ts_ms: ts,
            gpus: vec![GpuSample { index: 0, name: "G".into(), source: "nvml".into(), vram_used_mib: Some(vram), vram_total_mib: Some(16000), gpu_util_percent: Some(util), mem_util_percent: None, temperature_c: Some(50.0 + util / 10.0), power_w: Some(100.0) }],
            ram: Some(RamSample { used_bytes: 8 << 30, total_bytes: 32 << 30 }),
            engine_process: None,
            plinth_process: Some(ProcSample { pid: 1, process_count: 1, rss_bytes: 50 << 20, cpu_percent: 0.2 }),
            model: ModelStatus { state, ..Default::default() },
        }
    }

    #[test]
    fn durations_parse() {
        assert_eq!(parse_duration("30s"), Some(Duration::from_secs(30)));
        assert_eq!(parse_duration("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_duration("1h30m"), Some(Duration::from_secs(5400)));
        assert_eq!(parse_duration("7d"), Some(Duration::from_secs(7 * 86_400)));
        assert_eq!(parse_duration("2W"), Some(Duration::from_secs(2 * 604_800)));
        for bad in ["", "0s", "h", "12", "1x", "-1h", "1.5h"] {
            assert_eq!(parse_duration(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_minute_folds_into_one_row() {
        let v = vec![sample(0, 1000, 10.0, ModelState::Ready), sample(1000, 3000, 90.0, ModelState::Generating), sample(2000, 2000, 20.0, ModelState::Ready)];
        let r = rollup(0, &v);
        assert_eq!((r.n, r.generating_samples, r.model_state), (3, 1, ModelState::Generating));
        let g = &r.gpus[0];
        assert_eq!((g.vram_used_mib_avg, g.vram_used_mib_max, g.vram_total_mib), (Some(2000.0), Some(3000.0), Some(16000.0)));
        assert_eq!((g.gpu_util_percent_avg, g.gpu_util_percent_max), (Some(40.0), Some(90.0)));
        assert_eq!((g.temperature_c_max, g.power_w_avg, g.mem_util_percent_avg), (Some(59.0), Some(100.0), None));
        assert_eq!((r.ram_used_mib_avg, r.ram_total_mib), (Some(8192.0), Some(32768.0)));
        assert!(r.engine_rss_mib_avg.is_none());
        assert!((r.plinth_cpu_percent_avg.unwrap() - 0.2).abs() < 1e-6);
    }

    #[test]
    fn model_state_follows_the_engine_and_the_requests() {
        let m = MetricsService::start(MetricsConfig { gpu: GpuMode::Off, probe_engine: false, ..Default::default() }).unwrap();
        let mut rx = m.subscribe();
        assert_eq!(m.model_status().state, ModelState::Idle);
        let st = InstanceStatus {
            id: "r1".into(),
            engine: EngineId::LlamaCpp,
            alias: "granite".into(),
            port: 1,
            pid: Some(42),
            run_dir: PathBuf::from("."),
            started_at: String::new(),
            state: crate::supervisor::InstanceState::Starting,
        };
        m.engine_started(&st);
        let s = m.model_status();
        assert_eq!((s.state, s.alias.as_deref(), s.pid), (ModelState::Loading, Some("granite"), Some(42)));
        // llama.cpp prints no percentage: an estimate, said to be one, that has not moved far yet
        assert!(s.loading_elapsed_ms.is_some() && s.loading_progress.is_some_and(|p| p < 0.1), "{s:?}");
        assert_eq!((s.loading_progress_source.as_deref(), s.loading_stage.as_deref()), (Some("estimate"), Some("starting")));
        m.engine_ready();
        assert_eq!(m.model_status().state, ModelState::Ready);
        let g = m.begin_request();
        assert_eq!((m.model_status().state, m.model_status().requests_in_flight), (ModelState::Generating, 1));
        drop(g);
        assert_eq!(m.model_status().state, ModelState::Ready);
        m.record_request(RequestRecord { ts_ms: now_ms(), status: 200, prompt_tokens: Some(100), completion_tokens: Some(20), decode_tps: Some(50.0), prefill_tps: Some(400.0), ..Default::default() });
        let s = m.model_status();
        assert_eq!((s.ctx_used, s.ctx_source.as_deref(), s.requests_total), (Some(120), Some("last_request"), 1));
        assert_eq!((s.last_speed.decode_tps, s.avg_speed.prefill_tps), (Some(50.0), Some(400.0)));
        m.engine_error("it crashed");
        let s = m.model_status();
        assert_eq!((s.state, s.error.as_deref()), (ModelState::Error, Some("it crashed")));
        m.engine_stopped();
        assert_eq!(m.model_status().state, ModelState::Idle);
        // events: loading, ready, generating, ready, request, error, idle (no duplicate for unchanged state)
        let mut names = Vec::new();
        while let Ok(e) = rx.try_recv() {
            names.push(match e {
                MetricsEvent::State(s) => format!("{:?}", s.state),
                MetricsEvent::Request(_) => "request".into(),
                MetricsEvent::Sample(_) => continue,
            });
        }
        assert_eq!(names, ["Loading", "Ready", "Generating", "Ready", "request", "Error", "Idle"]);
        m.shutdown();
    }

    #[test]
    fn samples_arrive_stream_into_the_ring_and_reach_the_history() {
        let d = tempfile::tempdir().unwrap();
        let m = MetricsService::start(MetricsConfig { history_dir: Some(d.path().join("metrics")), gpu: GpuMode::Off, probe_engine: false, interval: Duration::from_millis(500), ..Default::default() }).unwrap();
        let mut rx = m.subscribe();
        let t = Instant::now();
        let mut got = 0;
        while got < 3 && t.elapsed() < Duration::from_secs(10) {
            if let Ok(MetricsEvent::Sample(s)) = rx.try_recv() {
                assert!(s.ram.is_some() && s.plinth_process.is_some());
                got += 1;
            } else {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        assert_eq!(got, 3, "three samples within 10 s at 0.5 s");
        assert!(m.recent_samples(15).len() >= 3);
        assert!(m.latest().is_some());
        m.set_interval(Duration::from_millis(10));
        assert_eq!(m.interval(), MIN_INTERVAL, "clamped to 0.5 s");
        m.set_interval(Duration::from_secs(60));
        assert_eq!(m.interval(), MAX_INTERVAL);
        // the minute in progress shows up in a history query before it is written
        let q = m.query_samples(now_ms() - 3_600_000, now_ms() + 60_000, Bucket::Hour, 0);
        assert!(!q.is_empty() && q.iter().map(|r| r.n).sum::<u32>() >= 3);
        m.shutdown();
        // shutdown wrote the partial minute
        let rows = Store::open(d.path().join("metrics"), 30, now_ms()).unwrap().read_sample_rows(now_ms() - 3_600_000, now_ms() + 60_000);
        assert!(!rows.is_empty());
    }

    fn instance(id: &str, alias: &str) -> InstanceStatus {
        InstanceStatus {
            id: id.into(),
            engine: EngineId::LlamaCpp,
            alias: alias.into(),
            port: 1,
            pid: Some(42),
            run_dir: PathBuf::from("."),
            started_at: String::new(),
            state: crate::supervisor::InstanceState::Starting,
        }
    }

    /// What a freshly loaded engine reports: its context size, and no tokens held by any slot.
    fn fresh_probe(m: &MetricsService, ctx_max: u32) {
        m.inner.tracker.lock().unwrap().probe = probe::EngineProbe {
            slots: Some(probe::SlotsInfo { total: 1, busy: 0, ctx_max: Some(ctx_max), ctx_used_busy: None, ctx_used_last: None }),
            speed: None,
        };
    }

    /// The context and the speed a monitor shows belong to the engine that runs now, not to the model
    /// that was replaced, to an earlier run of the same model, or to the history read from disk.
    #[test]
    fn context_and_speed_belong_to_the_running_instance() {
        let m = MetricsService::start(MetricsConfig { gpu: GpuMode::Off, probe_engine: false, ..Default::default() }).unwrap();
        // model A serves one request
        m.engine_started(&instance("a", "model-a"));
        m.engine_ready();
        m.record_request(RequestRecord {
            ts_ms: now_ms(),
            status: 200,
            model: Some("model-a".into()),
            prompt_tokens: Some(4000),
            completion_tokens: Some(500),
            decode_tps: Some(50.0),
            prefill_tps: Some(400.0),
            ..Default::default()
        });
        let s = m.model_status();
        assert_eq!((s.ctx_used, s.ctx_source.as_deref()), (Some(4500), Some("last_request")), "the request of the instance that runs");
        assert_eq!(s.last_speed.decode_tps, Some(50.0));

        // switch to B: it has loaded and reports its context size, and has served nothing
        m.engine_started(&instance("b", "model-b"));
        m.engine_ready();
        fresh_probe(&m, 8192);
        let s = m.model_status();
        assert_eq!(s.alias.as_deref(), Some("model-b"));
        assert_eq!(s.ctx_max, Some(8192), "B's own context size");
        assert_eq!((s.ctx_used, s.ctx_source.as_deref()), (Some(0), Some("slots")), "A's 4500 tokens are not B's context: {s:?}");
        assert_eq!((s.last_speed.decode_tps, s.avg_speed.decode_tps), (None, None), "nor is A's speed B's: {s:?}");

        // B answers: now the figures are B's own
        m.record_request(RequestRecord { ts_ms: now_ms(), status: 200, model: Some("model-b".into()), prompt_tokens: Some(100), completion_tokens: Some(10), decode_tps: Some(30.0), ..Default::default() });
        let s = m.model_status();
        assert_eq!((s.ctx_used, s.ctx_source.as_deref()), (Some(110), Some("last_request")));
        assert_eq!((s.last_speed.decode_tps, s.avg_speed.decode_tps), (Some(30.0), Some(30.0)));

        // a request A was still finishing when B took over: newer than B's start, but not B's
        m.record_request(RequestRecord { ts_ms: now_ms(), status: 200, model: Some("model-a".into()), prompt_tokens: Some(9000), completion_tokens: Some(900), decode_tps: Some(9.0), ..Default::default() });
        let s = m.model_status();
        assert_eq!((s.ctx_used, s.ctx_source.as_deref()), (Some(110), Some("last_request")), "the record names the model it was served by: {s:?}");
        assert_eq!(s.last_speed.decode_tps, Some(30.0));

        // the same model started again: its cache is empty, the earlier run's tokens are gone
        m.engine_started(&instance("b2", "model-b"));
        m.engine_ready();
        fresh_probe(&m, 8192);
        let s = m.model_status();
        assert_eq!((s.ctx_used, s.ctx_source.as_deref()), (Some(0), Some("slots")), "a restart starts at zero: {s:?}");
        assert_eq!(s.last_speed.decode_tps, None);

        // idle: nothing runs, so there is nothing to show
        m.engine_stopped();
        let s = m.model_status();
        assert_eq!((s.state, s.ctx_used, s.ctx_max, s.ctx_source.as_deref()), (ModelState::Idle, None, None, None));
        m.shutdown();
    }

    /// The requests a restart reads back from the history are not the running instance's either.
    #[test]
    fn history_read_back_is_not_the_running_instances_context() {
        let d = tempfile::tempdir().unwrap();
        let cfg = || MetricsConfig { history_dir: Some(d.path().join("metrics")), gpu: GpuMode::Off, probe_engine: false, ..Default::default() };
        let m = MetricsService::start(cfg()).unwrap();
        m.engine_started(&instance("a", "model-a"));
        m.engine_ready();
        m.record_request(RequestRecord { ts_ms: now_ms(), status: 200, model: Some("model-a".into()), prompt_tokens: Some(4000), completion_tokens: Some(500), decode_tps: Some(50.0), ..Default::default() });
        m.shutdown();
        assert!(!m.recent_requests(10).is_empty());

        let m = MetricsService::start(cfg()).unwrap();
        assert_eq!(m.recent_requests(10).len(), 1, "the history is read back");
        m.engine_started(&instance("a", "model-a"));
        m.engine_ready();
        fresh_probe(&m, 4096);
        let s = m.model_status();
        assert_eq!((s.ctx_used, s.ctx_source.as_deref()), (Some(0), Some("slots")), "a request from before the restart is not the context now: {s:?}");
        assert_eq!(s.last_speed.decode_tps, None);
        m.shutdown();
    }
}
