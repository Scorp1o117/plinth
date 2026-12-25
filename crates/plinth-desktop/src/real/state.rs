//! Shared state of the real backend: settings, hardware, the engine host, the instance the UI sees, logs and tasks.

use plinth_engines::{
    gateway::{Gateway, GatewayConfig},
    host::EngineHost,
};
use plinth_hub::{catalog::Catalog, HfClient, HubConfig, MsClient, MsConfig, ProbeReport, Secret};
use plinth_runtime::{HardwareProfile, Settings, SettingsStore};
use plinth_core::msg::{Code, Coded};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter};

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[cfg(test)]
thread_local! {
    /// One-shot test switch: the next [`App::restore_ui`] fails, so the save can be checked to report a
    /// failed undo instead of a clean refusal. Test only; a normal build has no such path.
    pub(crate) static RESTORE_UI_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A deterministic test pause point owned by the app (test builds only).
#[cfg(test)]
pub(crate) struct TestGate {
    reached: tokio::sync::Semaphore,
    go: tokio::sync::Semaphore,
}

#[cfg(test)]
impl TestGate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self { reached: tokio::sync::Semaphore::new(0), go: tokio::sync::Semaphore::new(0) })
    }

    pub(crate) async fn reached(&self) {
        self.reached.acquire().await.expect("gate closed").forget();
    }

    pub(crate) fn open(&self) {
        self.go.add_permits(1);
    }

    async fn pass(&self) {
        self.reached.add_permits(1);
        self.go.acquire().await.expect("gate closed").forget();
    }
}

/// A synchronous deterministic pause point for callbacks that run outside an async task (test builds only).
#[cfg(test)]
pub(crate) struct SyncGate {
    state: Mutex<(bool, bool)>,
    cv: std::sync::Condvar,
}

#[cfg(test)]
impl SyncGate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self { state: Mutex::new((false, false)), cv: std::sync::Condvar::new() })
    }

    pub(crate) fn pass(&self) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.0 = true;
        self.cv.notify_all();
        while !s.1 {
            s = self.cv.wait(s).unwrap_or_else(|p| p.into_inner());
        }
    }

    pub(crate) fn wait_reached(&self) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        while !s.0 {
            s = self.cv.wait(s).unwrap_or_else(|p| p.into_inner());
        }
    }

    pub(crate) fn open(&self) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.1 = true;
        self.cv.notify_all();
    }
}

/// Memory, VRAM and free disk space are in GiB (what Windows shows as GB); file and download sizes are decimal GB (what the Hub shows).
pub const GIB: f64 = 1073741824.0;
pub fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1e9
}
pub fn gib(bytes: u64) -> f64 {
    bytes as f64 / GIB
}

/// The `.part.json` files of a library's downloads folder: downloads that stopped somewhere and were never finished
/// (issue #130). They are read only — the downloader resumes from them when the same file is downloaded again, but no
/// task in this process can take one over, and the page must not pretend it can.
fn partial_states(root: &std::path::Path) -> Vec<plinth_runtime::download::state::PartState> {
    let Ok(dir) = std::fs::read_dir(root.join("downloads")) else { return vec![] };
    dir.flatten()
        .map(|e| e.path())
        .filter(|p| p.to_string_lossy().ends_with(".part.json"))
        .filter_map(|p| plinth_runtime::download::state::PartState::load(&p))
        .collect()
}

#[derive(Clone, Serialize)]
pub struct LogLine {
    pub ts_ms: u64,
    pub level: &'static str,
    pub source: &'static str,
    pub text: String,
}

/// Who put the page's instance there. The monitor protects UI operations in progress, and reconciles a finished UI
/// error or an externally ended UI run against the Host's current publication.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Owner {
    /// Nothing runs (a stopped page): anybody may write it.
    None,
    /// The UI (or the desktop's own crash handler) owns it.
    Ui,
    /// The monitor wrote it from the Host's publish of this generation.
    Monitor { generation: u64 },
}

/// What the UI sees as "the instance" (`instance://state`).
#[derive(Clone, Serialize)]
pub struct Instance {
    pub state: &'static str, // stopped | starting | running | stopping | error
    pub repo: String,
    /// Commit of the loaded file independent of the UI selection.
    pub revision: Option<String>,
    /// The exact library file this instance loaded (`owner/repo/<folder>/<file>`, the listing's own id), when it came from
    /// this library. It names the row even when two folders of a repository hold a file with the same name: a page or a
    /// chat never has to guess `main` from the repository and the file name (issue #378).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_id: Option<String>,
    pub name: String,
    pub file: String,
    pub engine: String,
    /// The build this instance actually runs, when known (an additive status field; never persisted).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<plinth_engines::types::BuildRef>,
    pub port: u16,
    pub pid: u32,
    pub vram_mb: u32,
    pub ram_mb: u32,
    pub ctx: u32,
    pub started_ms: u64,
    pub tok_s_hint: f64,
    pub message: Option<Coded>,
    /// An advisory notice about this running launch (for example a CUDA llama.cpp build that fell back to the CPU
    /// because its runtime libraries are missing). It never changes or blocks the launch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_warning: Option<Coded>,
    /// One cleanup failure on the desktop. Never send the internal run identity to the UI.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_retry: Option<String>,
    /// The `model` name API clients use (the alias llama-server was started with).
    pub alias: String,
    /// Who loaded it: `manual` (this app or a person on the management API), `auto` (the gateway, for a request) or `external`
    /// (a load that started elsewhere and whose origin is not known until it is ready).
    pub origin: &'static str,
    /// The saved launch profile it was started with, if any.
    pub profile: String,
    /// When a start failed, the next engine of the recommendation order ([`plinth_engines::recommend::next_after`]) and why it is
    /// next: the UI offers one button that starts it. Nothing switches engine by itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback: Option<FallbackOffer>,
    /// Who owns this page instance (see [`Owner`]). Not serialized: the page does not need it.
    #[serde(skip)]
    pub owner: Owner,
    /// The supervisor's id of the engine this instance is about (`RunInfo::instance`, `ModelStatus::instance`), so a
    /// late metrics event of an older instance cannot act on this one. Empty while nothing is known. Not serialized.
    #[serde(skip)]
    pub instance_id: String,
    /// The vision choice **this instance was started with** (`RunInfo::options::mmproj`): the host's effective
    /// choice (the resolved projector file, `Off` when automatic resolved none, or `None` only where the engine keeps
    /// automatic pairing itself), never the saved setting, which belongs to the next start. A chat on the running
    /// model reads this, so turning pictures off (or on) in the settings cannot change what the engine that is running
    /// right now was given (issue #282). Not serialized: the page does not need it.
    #[serde(skip)]
    pub mmproj: Option<plinth_engines::types::MmprojChoice>,
}

/// The engine a failed start offers next, in words the UI can show in either language.
#[derive(Clone, Serialize)]
pub struct FallbackOffer {
    pub engine: String,
    pub name: String,
    pub reason: Coded,
}

impl Instance {
    pub fn stopped() -> Self {
        Instance {
            state: "stopped",
            revision: None,
            library_id: None,
            repo: String::new(),
            name: String::new(),
            file: String::new(),
            engine: String::new(),
            build: None,
            port: 0,
            pid: 0,
            vram_mb: 0,
            ram_mb: 0,
            ctx: 0,
            started_ms: 0,
            tok_s_hint: 0.0,
            message: None,
            runtime_warning: None,
            alias: String::new(),
            origin: "manual",
            profile: String::new(),
            fallback: None,
            owner: Owner::None,
            instance_id: String::new(),
            stop_retry: None,
            mmproj: None,
        }
    }
}

/// A prepare plan the UI asked for, kept until it is run.
#[derive(Clone)]
#[allow(dead_code)]
pub struct PlanRec {
    pub id: String,
    pub repo: String,
    pub revision: String,
    pub file_label: String,
    pub engine: String,
    pub library_root: PathBuf,
    /// (path inside the repo, size, sha256)
    pub files: Vec<(String, u64, Option<String>)>,
    pub json: Value,
}

#[derive(Default)]
pub struct TaskCtl {
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
    /// Set when the size guard (`PLINTH_MAX_NEW_BYTES`) stopped the task, and how much it had written by then.
    pub guard_hit: AtomicBool,
    pub written: AtomicU64,
    /// Set when the task's future has returned (success, error or cancel).
    pub done: AtomicBool,
}

/// A prepare / download run the page can find again after a reload (issue #130). The WebView's own run state only
/// lives in memory, while the task keeps downloading in this process: the plan it started from and the latest
/// `task://progress` event of each step are kept here, so `task_active` can hand the page back its run.
/// The run itself is untouched: this is a snapshot taken from the events `prepare::ev` already emits.
pub struct RunRec {
    pub task_id: String,
    /// `prepare_and_start`, `download_only` or `pack_only`.
    pub mode: String,
    /// The plan JSON the page showed (the same value `prepare_plan` answered), so the page can draw it again.
    pub plan: Value,
    pub repo: String,
    pub revision: String,
    pub engine: String,
    pub library_root: PathBuf,
    /// The repository-relative files the run downloads; a `.part.json` of one of them is not a leftover.
    pub files: Vec<String>,
    pub started_ms: u64,
    /// step -> the last `task://progress` event of that step.
    pub steps: Mutex<HashMap<String, Value>>,
    pub ctl: Arc<TaskCtl>,
}

impl RunRec {
    /// The snapshot the page resumes from: its own `S.run` shape, plus flat progress and what may be done to the task.
    pub fn json(&self) -> Value {
        let steps = self.steps.lock().unwrap().clone();
        let dl = steps.get("download").cloned().unwrap_or(Value::Null);
        let state = dl["state"].as_str().unwrap_or("");
        let paused = self.ctl.paused.load(Ordering::SeqCst);
        json!({
            "task_id": self.task_id,
            "kind": "prepare",
            "mode": self.mode,
            "plan": self.plan,
            "repo": self.repo,
            "revision": self.revision,
            "engine": self.engine,
            "library_root": self.library_root.display().to_string(),
            "target_files": self.files,
            "started_ms": self.started_ms,
            "paused": paused,
            "can_pause": state == "running" && !paused,
            "can_resume": state == "paused",
            "can_cancel": !self.ctl.cancelled.load(Ordering::SeqCst),
            "progress": {
                "state": dl["state"],
                "phase": dl["phase"],
                "retry": dl["retry"],
                "bytes_done": dl["bytes_done"],
                "bytes_total": dl["bytes_total"],
                "pct": dl["pct"],
                "rate_bps": dl["rate_bps"],
                "eta_s": dl["eta_s"],
                "file": dl["file"],
                "endpoint": dl["endpoint"],
                "source": dl["source"],
                "switched": dl["switched"],
                // When the last event of the step was emitted: the page keeps the speed of the last sample for a short
                // window after a reload (issue #228) instead of showing nothing until the next tick.
                "ts_ms": dl["ts_ms"],
            },
            "steps": steps,
        })
    }
}

/// The engine host needs the gateway, which must be up before any library is chosen.
pub enum Slot {
    /// Gateway listening, no engine host yet.
    Pending(Gateway),
    Host(Arc<EngineHost>),
    /// The gateway could not be started (port busy).
    Failed,
    /// Only while the slot is being swapped.
    Empty,
}

pub struct App {
    pub store: SettingsStore,
    pub ui_path: PathBuf,
    pub settings: Mutex<Settings>,
    /// Held from reading the settings to publishing them, so two changes (the remote switch, a key, a library choice) cannot
    /// interleave their listen change, save and publish. Held across awaits, hence the async mutex.
    pub settings_gate: tokio::sync::Mutex<()>,
    /// Serializes committing a new active library with the short pre-stop validation and stop of a
    /// healthy backend. Lock order: `settings_gate -> library_switch`; starts take their own
    /// `switch_gate -> host.operation -> library_switch` before stopping, never the reverse, and
    /// preparation/host waits never hold this gate. `settings::set`/`change_settings` take it only
    /// around the settings commit, so a library switch cannot land between the final approval
    /// check and the stop it authorises.
    pub library_switch: tokio::sync::Mutex<()>,
    /// Desktop-only preferences: theme, tutorial progress, current model, saved parameter sets.
    pub ui: Mutex<Value>,
    pub hw: Mutex<Option<Arc<HardwareProfile>>>,
    pub slot: tokio::sync::Mutex<Slot>,
    /// Shared by launches from selection through publication. Root changes
    /// take exclusive access through commit, rollback or the background move.
    pub audio_library: Arc<tokio::sync::RwLock<()>>,
    /// Port reservations shared by every explicitly selected managed audio host of this app.
    pub audio_ports: Arc<plinth_engines::port::PortRegistry>,
    pub gateway_error: Mutex<Option<Coded>>,
    pub gateway_addr: Mutex<String>,
    pub instance: Mutex<Instance>,
    /// Serializes publication of the page together with its `launch_spec`/`run_dir` metadata and
    /// the cleanup/diagnostics of old adopted-exit callbacks. Lock order: `page_publication` ->
    /// `instance` -> `run_dir`/`launch_spec` (never the reverse), so a callback that passed its
    /// token check can never clear or overwrite a successor's metadata, log an old crash after
    /// the successor is published, or notify for a run that is no longer shown.
    pub page_publication: Mutex<()>,
    /// One explicit model switch at a time (issue #163): the action stops the running engine and loads the chosen
    /// model under the same single-switch rule as `/v1`; a second request is refused while it runs.
    pub switch_gate: tokio::sync::Mutex<()>,
    pub launch_spec: Mutex<Option<String>>,
    /// Scope digest -> confirmed preview digest. No launch parameters are kept here.
    pub pending_restore: Mutex<HashMap<String, String>>,
    pub run_dir: Mutex<Option<PathBuf>>,
    pub logs: Mutex<VecDeque<LogLine>>,
    pub plans: Mutex<HashMap<String, PlanRec>>,
    pub tasks: Mutex<HashMap<String, Arc<TaskCtl>>>,
    /// The prepare / download runs still going: what a reloaded page binds to again (issue #130).
    pub runs: Mutex<HashMap<String, Arc<RunRec>>>,
    /// Libraries with a missed checkpoint during this session.
    pub history_errors: Mutex<HashSet<PathBuf>>,
    pub chat_cancel: Mutex<HashSet<String>>,
    pub seq: AtomicU64,
    pub probes: Mutex<HashMap<String, (Instant, Arc<ProbeReport>, u64)>>,
    /// The recent free-text model searches, kept so "Load more" continues through the same
    /// ordered, deduplicated hit list and never repeats or reorders a previous page. A small
    /// ring: a new query starts a new cursor and old cursors fall out without affecting it.
    pub searches: Mutex<VecDeque<Arc<super::hubmap::SearchSession>>>,
    pub hub: Mutex<Option<Arc<HfClient>>>,
    /// The ModelScope client (issue: ModelScope as a full source), built from the same settings and
    /// cleared whenever a network setting changes.
    pub ms_hub: Mutex<Option<Arc<MsClient>>>,
    pub catalog: Mutex<Arc<Catalog>>,
    pub http: reqwest::Client,
    /// Set once Quit was chosen, so the exit handler does not keep the app alive.
    pub quitting: AtomicBool,
    /// Set while the model library is being moved: no download, conversion, install, import or cleanup may start, because
    /// it would write into the folder whose files are moving. Checked in the same lock a task is registered in, so the
    /// check and the registration cannot interleave (issue #125, follow-up).
    pub library_moving: AtomicBool,
    /// The imports, removals and cleanups running now (the commands that write without a task entry). A move waits for
    /// none, and they are refused while it runs; `library_writer_gate` is the lock both transitions are made under.
    pub library_writers: AtomicUsize,
    pub library_writer_gate: Mutex<()>,
    /// The engine update screen: whether an update is running, its progress and the last result.
    pub eng_update: Mutex<super::engupd::Status>,
    /// The 0.1.9 instance host of the library this app serves (`docs/instances-v1.md` sections 2.3, 4.6 and 6.3):
    /// the definitions under `<library>/instances`, the eager 0.1.x migration and the registry. Built with the first
    /// engine host of a library and dropped when that library changes; never a `static`, so two libraries' definitions
    /// can never be served by one app.
    pub instances: Mutex<Option<Arc<super::instances::Instances>>>,
    /// Named pause points used only by deterministic unit tests.
    #[cfg(test)]
    pub(crate) test_gates: Mutex<HashMap<&'static str, Arc<TestGate>>>,
    /// Synchronous pause points for callback races in deterministic tests.
    #[cfg(test)]
    pub(crate) sync_gates: Mutex<HashMap<&'static str, Arc<SyncGate>>>,
}

/// The gate a library move holds until it ends, however it ends: while it lives no new task may start.
pub struct MoveStart(Arc<App>);

impl Drop for MoveStart {
    fn drop(&mut self) {
        self.0.library_moving.store(false, Ordering::SeqCst);
    }
}

/// One library writer (an import, a removal, a cleanup) that runs outside the task table.
pub struct WriteStart(Arc<App>);

impl Drop for WriteStart {
    fn drop(&mut self) {
        self.0.library_writers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl App {
    pub fn next_id(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.seq.fetch_add(1, Ordering::SeqCst) + 1)
    }

    /// The tasks and engine updates still running: what a move would have to overtake. Empty when nothing is writing.
    pub fn running_tasks(&self) -> Vec<String> {
        let tasks = self.tasks.lock().unwrap_or_else(|p| p.into_inner());
        self.writers(&tasks)
    }

    /// The ids of the tasks still running, plus the engine update's task when one is running. Called with the task lock
    /// held so it sees the same set a registration would.
    fn writers(&self, tasks: &HashMap<String, Arc<TaskCtl>>) -> Vec<String> {
        let mut names: Vec<String> = tasks.iter().filter(|(_, c)| !c.done.load(Ordering::SeqCst)).map(|(id, _)| id.clone()).collect();
        let eng = self.eng_update.lock().unwrap_or_else(|p| p.into_inner());
        if eng.busy {
            names.push(eng.progress.as_ref().and_then(|p| p["task_id"].as_str()).map(str::to_string).unwrap_or_else(|| "engupd".to_string()));
        }
        drop(eng);
        names.sort();
        names.dedup();
        names
    }

    /// Take the move gate: refuse while any download, conversion, install or engine update is running (naming them), and
    /// hold new ones out until the guard drops. The check and the flag are set under the lock every task registration
    /// takes, so a task either started before the move and is named, or cannot start until it is over.
    pub fn begin_move(self: &Arc<Self>) -> Result<MoveStart, String> {
        {
            // The writer gate serialises the two transitions: a writer is either counted before this check (and named
            // below) or refused once the flag is set, and never slips in between.
            let _gate = self.library_writer_gate.lock().unwrap_or_else(|p| p.into_inner());
            if self.library_moving.load(Ordering::SeqCst) {
                return Err(super::errors::err(Code::LibMoveInProgress, &[]));
            }
            let tasks = self.tasks.lock().unwrap_or_else(|p| p.into_inner());
            let writers = self.writers(&tasks);
            if !writers.is_empty() {
                return Err(super::errors::err(Code::LibMoveWriting, &[("tasks", json!(writers))]));
            }
            if self.library_writers.load(Ordering::SeqCst) > 0 {
                return Err(super::errors::err(Code::LibMoveWritingOther, &[]));
            }
            self.library_moving.store(true, Ordering::SeqCst);
        }
        Ok(MoveStart(self.clone()))
    }

    /// Hold this while a command writes into the library without a task entry (an import, a removal, a cleanup): refused
    /// while the library moves, and a move is refused while it runs. Released when it drops, however it ends.
    pub fn begin_write(self: &Arc<Self>) -> Result<WriteStart, String> {
        let _gate = self.library_writer_gate.lock().unwrap_or_else(|p| p.into_inner());
        if self.library_moving.load(Ordering::SeqCst) {
            return Err(super::errors::err(Code::LibMoveInProgress, &[]));
        }
        self.library_writers.fetch_add(1, Ordering::SeqCst);
        Ok(WriteStart(self.clone()))
    }

    /// Register a task where the move gate can see it. Refused while the library is moving, in the same lock the gate
    /// takes, so a task cannot slip in between the gate's check and its own registration.
    pub fn register_task(&self, prefix: &str) -> Result<(String, Arc<TaskCtl>), String> {
        let mut tasks = self.tasks.lock().unwrap_or_else(|p| p.into_inner());
        if self.library_moving.load(Ordering::SeqCst) {
            return Err(super::errors::err(Code::LibMoveInProgress, &[]));
        }
        let id = format!("{prefix}-{}", self.seq.fetch_add(1, Ordering::SeqCst) + 1);
        let ctl = Arc::new(TaskCtl::default());
        tasks.insert(id.clone(), ctl.clone());
        Ok((id, ctl))
    }

    /// Remember a prepare / download run, so the page can find it again after a reload (issue #130).
    pub fn track_run(&self, rec: RunRec) -> Result<Option<String>, String> {
        let mut runs = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        if !rec.plan["manifest"].is_null() {
            if let Some(old) = runs.values().find(|old| !old.ctl.done.load(Ordering::SeqCst)
                && old.library_root == rec.library_root && old.repo == rec.repo
                && old.revision == rec.revision && old.plan["file"] == rec.plan["file"]) {
                // A smart HF pin changes the bytes, but still writes to main.
                if old.plan["revision"] != rec.plan["revision"] || (rec.plan["revision"].is_null()
                    && old.plan["smart_source_commit"] != rec.plan["smart_source_commit"]) {
                    return Err(super::errors::err(Code::DownloadTargetBusy, &[]));
                }
                return Ok(Some(old.task_id.clone()));
            }
            if let Err(e) = super::download_history::checkpoint(&rec, &Value::Null) {
                self.history_errors.lock().unwrap().insert(rec.library_root.clone());
                eprintln!("Could not checkpoint download: {e}");
            }
        }
        runs.insert(rec.task_id.clone(), Arc::new(rec));
        Ok(None)
    }

    /// Keep the latest progress event of each step of a tracked run (`prepare::ev` calls this for every event).
    pub fn note_run_step(&self, task: &str, event: &Value) {
        let Some(rec) = self.runs.lock().unwrap_or_else(|e| e.into_inner()).get(task).cloned() else { return };
        if let Some(step) = event["step"].as_str() {
            let mut steps = rec.steps.lock().unwrap();
            let mut next = event.clone();
            let previous = &steps.get(step).cloned().unwrap_or_default();
            if step == "download" {
                for key in ["bytes_done", "bytes_total", "phase", "pct"] {
                    if next[key].is_null() && !previous[key].is_null() { next[key] = previous[key].clone(); }
                }
            }
            let boundary = previous["state"] != next["state"] || previous["phase"] != next["phase"];
            // Bound same-phase writes by time or a significant jump (including
            // short transfers that complete within a single clock interval).
            let bucket = |v: &Value| {
                let done = v["bytes_done"].as_u64().unwrap_or_default() as u128;
                let total = v["bytes_total"].as_u64().unwrap_or_default() as u128;
                if total == 0 { 0 } else { done.min(total) * 20 / total }
            };
            let interval = |v: &Value| v["ts_ms"].as_u64().unwrap_or_default() / 5000;
            let progress = step == "download" && next["bytes_done"] != previous["bytes_done"]
                && (bucket(&next) != bucket(previous) || interval(&next) != interval(previous));
            steps.insert(step.to_string(), next);
            drop(steps);
            if boundary || progress || event["finished"] == true {
                if let Err(e) = super::download_history::checkpoint(&rec, event) {
                    self.history_errors.lock().unwrap().insert(rec.library_root.clone());
                    eprintln!("Could not update download history: {e}");
                }
            }
        }
    }

    /// What `task_active` answers: the runs still going (newest first), and the `.part.json` leftovers of runs that no
    /// longer exist. A leftover is a file only: the downloader resumes from it when the same file is downloaded again,
    /// but nothing in this process can take it over, and the page says so instead of pretending it can.
    pub fn active_runs_json(&self) -> Value {
        let mut g = self.runs.lock().unwrap_or_else(|e| e.into_inner());
        g.retain(|_, r| !r.ctl.done.load(Ordering::SeqCst));
        let mut tasks: Vec<Value> = g.values().filter(|r| !r.steps.lock().unwrap().values().any(|s|
            s["finished"] == true || matches!(s["state"].as_str(), Some("cancelled" | "error")))).map(|r| r.json()).collect();
        tasks.sort_by_key(|t| std::cmp::Reverse(t["started_ms"].as_u64().unwrap_or(0)));
        // Each task's library as the settings card names it (`resolved_display`), answered with the task: the page
        // binds a task by the folder the backend resolved, never by the spelling its root happens to carry — the page
        // sends the resolved spelling with a plan while the stored one can be a junction, an 8.3 name, another case or
        // carry a trailing separator (review of #274, R3).
        for t in tasks.iter_mut() {
            let Some(root) = t["library_root"].as_str() else { continue };
            t["library_root_resolved"] = json!(plinth_runtime::library::resolved_display(Path::new(root)).to_string_lossy().into_owned());
        }
        let live: Vec<_> = g.values().flat_map(|r| r.files.iter().map(move |f|
            (r.library_root.clone(), r.repo.clone(), r.revision.clone(), f.clone()))).collect();
        let mut roots: Vec<PathBuf> = g.values().map(|r| r.library_root.clone()).collect();
        drop(g);
        // Nothing running (the usual case after a restart): the library that is chosen now is where leftovers are.
        let current = self.settings().active_library;
        roots.extend(current.clone());
        let history = current.as_ref().map(|root| super::download_history::recent(self, root, false)).transpose();
        let history_error = history.is_err() || current.as_ref().is_some_and(|root| self.history_errors.lock().unwrap().contains(root));
        let history = history.ok().flatten().unwrap_or_default();
        // The active library as the settings card names it (`resolved_display`, #126): the page compares this with the
        // root it shows instead of comparing spellings, so a junction, an 8.3 name, another case or a trailing
        // separator is still one library (review of #274, F1).
        let current_resolved = current
            .as_ref()
            .map(|root| plinth_runtime::library::resolved_display(root).to_string_lossy().into_owned());
        roots.sort();
        roots.dedup();
        let mut partials: Vec<Value> = vec![];
        for root in roots {
            for p in partial_states(&root) {
                if live.iter().any(|(dir, repo, rev, file)| *dir == root && *repo == p.repo && *rev == p.revision && *file == p.file) {
                    continue;
                }
                partials.push(json!({
                    "repo": p.repo, "revision": p.revision,
                    "file": p.file,
                    "size": p.size,
                    "done": p.done_total(),
                    "updated_unix": p.updated_unix,
                    "root": root.display().to_string(),
                }));
            }
        }
        partials.sort_by_key(|p| std::cmp::Reverse(p["updated_unix"].as_u64().unwrap_or(0)));
        json!({ "tasks": tasks, "partials": partials, "history": history, "history_error": history_error, "library_root": current, "library_root_resolved": current_resolved })
    }

    pub fn log(&self, app: &AppHandle, level: &'static str, source: &'static str, text: impl Into<String>) {
        let line = LogLine { ts_ms: now_ms(), level, source, text: text.into() };
        {
            let mut g = self.logs.lock().unwrap();
            g.push_back(line.clone());
            while g.len() > 800 {
                g.pop_front();
            }
        }
        let _ = app.emit("log://line", &line);
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    /// Change the settings under the gate: read, change, validate, save, publish. Nothing is published when the save fails.
    pub async fn change_settings(&self, f: impl FnOnce(&mut Settings)) -> Result<(), plinth_runtime::Error> {
        let _gate = self.settings_gate.lock().await;
        let _library_gate = self.library_switch.lock().await;
        let mut s = self.settings();
        f(&mut s);
        super::diag::track_secrets(&s);
        self.store.save(&s)?;
        *self.settings.lock().unwrap() = s;
        drop(_library_gate);
        Ok(())
    }

    /// The hardware profile, probed once (about a second) and cached. Call from a blocking context.
    pub fn hardware_blocking(&self) -> Arc<HardwareProfile> {
        if let Some(h) = self.hw.lock().unwrap().clone() {
            return h;
        }
        let p = Arc::new(HardwareProfile::probe());
        *self.hw.lock().unwrap() = Some(p.clone());
        p
    }

    pub async fn hardware(self: &Arc<Self>) -> Arc<HardwareProfile> {
        if let Some(h) = self.hw.lock().unwrap().clone() {
            return h;
        }
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.hardware_blocking()).await.unwrap_or_else(|_| Arc::new(HardwareProfile::probe()))
    }

    /// Re-probe (disk space and free VRAM change).
    pub async fn refresh_hardware(self: &Arc<Self>) -> Arc<HardwareProfile> {
        let p = tokio::task::spawn_blocking(HardwareProfile::probe).await.map(Arc::new);
        match p {
            Ok(p) => {
                *self.hw.lock().unwrap() = Some(p.clone());
                p
            }
            Err(_) => self.hardware().await,
        }
    }

    /// The library new files go to: the one in settings, else the platform's default folder.
    pub async fn library_root(self: &Arc<Self>) -> PathBuf {
        if let Some(p) = self.settings().active_library {
            return p;
        }
        let hw = self.hardware().await;
        plinth_runtime::Library::default_root(&hw).unwrap_or_else(|| {
            // Windows keeps the letter the old builds named when the probe listed no disk at all. On
            // Unix `default_root` names the person's own folder; when even the environment names none,
            // this is empty and `Library::open` refuses it with the folder to choose (#289), instead of
            // `D:\Plinth`, which on Unix was a relative folder named that way.
            #[cfg(windows)]
            {
                PathBuf::from("D:\\Plinth")
            }
            #[cfg(unix)]
            {
                PathBuf::new()
            }
            #[cfg(not(any(windows, unix)))]
            {
                PathBuf::new()
            }
        })
    }

    pub fn hub_client(&self) -> Result<Arc<HfClient>, String> {
        if let Some(c) = self.hub.lock().unwrap().clone() {
            return Ok(c);
        }
        let s = self.settings();
        let cfg = HubConfig {
            endpoints: s.endpoints.clone(),
            token: s.hf_token.clone().map(Secret::new),
            proxy: s.proxy.clone(),
            request_timeout: Duration::from_secs(25),
            ..HubConfig::default()
        };
        let c = Arc::new(HfClient::new(cfg).map_err(|e| super::errors::err(Code::NetworkSettingsBad, &[("detail", json!(e.to_string()))]))?);
        *self.hub.lock().unwrap() = Some(c.clone());
        self.probes.lock().unwrap().clear();
        Ok(c)
    }

    /// The ModelScope client for search, probes and file listings. Built from the settings'
    /// ModelScope bases (the official origin when an order names ModelScope but no base was
    /// configured) with the ModelScope token, never the Hugging Face one.
    pub fn ms_client(&self) -> Result<Arc<MsClient>, String> {
        if let Some(c) = self.ms_hub.lock().unwrap().clone() {
            return Ok(c);
        }
        let s = self.settings();
        let mut endpoints = s.modelscope_endpoints.clone();
        if endpoints.is_empty() {
            endpoints = plinth_runtime::download::source::DEFAULT_MODELSCOPE_ENDPOINTS.iter().map(|e| e.to_string()).collect();
        }
        // A saved token may only reach the bases this app talks to (and loopback bases in tests).
        let mut token_origins = vec![plinth_runtime::download::source::MODELSCOPE_ORIGIN.to_string()];
        token_origins.extend(endpoints.iter().cloned());
        token_origins.sort();
        token_origins.dedup();
        let cfg = MsConfig {
            endpoints,
            token: s.modelscope_token.clone().map(Secret::new),
            token_origins,
            proxy: s.proxy.clone(),
            request_timeout: Duration::from_secs(25),
            ..MsConfig::default()
        };
        let c = Arc::new(MsClient::new(cfg).map_err(|e| super::errors::err(Code::NetworkSettingsBad, &[("detail", json!(e.to_string()))]))?);
        *self.ms_hub.lock().unwrap() = Some(c.clone());
        Ok(c)
    }

    pub fn drop_hub_client(&self) {
        *self.hub.lock().unwrap() = None;
        *self.ms_hub.lock().unwrap() = None;
        self.probes.lock().unwrap().clear();
    }

    pub fn save_ui(&self) {
        // Hold the same lock a caller that must not publish an unsaved change holds, so a concurrent
        // `save_ui` cannot write a snapshot taken before that caller's commit and undo it.
        let v = self.ui.lock().unwrap();
        let _ = self.write_ui(&v);
    }

    /// Write the desktop preferences with a temp file and a rename. Best-effort callers use [`save_ui`];
    /// a caller that must not publish an unsaved change gets the error instead of a silent write.
    pub fn write_ui(&self, v: &Value) -> std::io::Result<()> {
        if let Some(dir) = self.ui_path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = self.ui_path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(v).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &self.ui_path)
    }

    /// Put the desktop file back exactly as the previous save found it: its bytes when it existed,
    /// or no file when it did not. Used when the matching runtime save fails after the desktop file
    /// was written, so a restart cannot see a preference this save did not complete.
    pub fn restore_ui(&self, before: &Option<Vec<u8>>) -> std::io::Result<()> {
        #[cfg(test)]
        if RESTORE_UI_FAILS.with(|f| f.replace(false)) {
            return Err(std::io::Error::other("test: the desktop file cannot be restored"));
        }
        match before {
            Some(bytes) => {
                if let Some(dir) = self.ui_path.parent() {
                    std::fs::create_dir_all(dir)?;
                }
                let tmp = self.ui_path.with_extension("json.tmp");
                std::fs::write(&tmp, bytes)?;
                std::fs::rename(&tmp, &self.ui_path)
            }
            None => match std::fs::remove_file(&self.ui_path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e),
            },
        }
    }

    pub fn emit_instance(&self, app: &AppHandle) {
        let inst = self.instance.lock().unwrap().clone();
        let _ = app.emit("instance://state", &inst);
        let tip = match inst.state {
            "running" => crate::i18n::tr("tray.running", &[("name", json!(inst.name))]),
            "starting" => crate::i18n::tr("tray.starting", &[]),
            "error" => crate::i18n::tr("tray.error", &[]),
            _ => crate::i18n::tr("tray.idle", &[]),
        };
        crate::set_tray(app, inst.state == "running", &tip);
    }

    /// The address a gateway that is actually serving publishes. The loopback form is what this PC's own clients
    /// (chat, health, `/admin` links) use, whatever the listener was bound to; a successful start also clears the
    /// failure that kept the page saying "offline".
    pub(crate) fn gateway_is_live(&self, addr: SocketAddr) {
        *self.gateway_addr.lock().unwrap() = format!("127.0.0.1:{}", addr.port());
        *self.gateway_error.lock().unwrap() = None;
    }

    /// No gateway serves. The address is dropped with it: while a start failed, the port can belong to another
    /// program, and nothing may keep offering or copying that program's address as Plinth's unified API.
    pub(crate) fn gateway_is_down(&self) {
        self.gateway_addr.lock().unwrap().clear();
    }

    pub async fn gateway_status_json(&self) -> Value {
        let published = self.gateway_addr.lock().unwrap().clone();
        let err = self.gateway_error.lock().unwrap().clone();
        // What is live comes from the gateway itself, not from the last thing published: a closed listener (a failed
        // remote save can close it) must not keep answering "listening", and a rebind must report the port it bound.
        // While the async start has not stored its slot yet (Empty), the published address — set only after a
        // successful bind — is the live one; an empty one is still "not listening".
        let (slot_live, slot_addr) = {
            let g = self.slot.lock().await;
            match &*g {
                Slot::Host(h) => (Some(h.gateway.is_listening()), Some(h.gateway.addr().port())),
                Slot::Pending(gw) => (Some(gw.is_listening()), Some(gw.addr().port())),
                Slot::Failed => (Some(false), None),
                Slot::Empty => (None, None),
            }
        };
        let (listening, addr) = match slot_live {
            Some(open) if open => (true, slot_addr.map(|p| format!("127.0.0.1:{p}")).unwrap_or_default()),
            Some(_) => (false, String::new()),
            None if err.is_none() && !published.is_empty() => (true, published),
            None => (false, String::new()),
        };
        let inst = self.instance.lock().unwrap().clone();
        let requests = self
            .run_dir
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|d| std::fs::read_to_string(d.join("access.jsonl")).ok())
            .map(|s| s.lines().filter(|l| l.contains("\"path\":\"/v1/")).count())
            .unwrap_or(0);
        // Not listening is also "no address": an empty address must never become the string `http:///v1`, and a
        // failed bind must not hand out the address of whatever program holds that port.
        let (address, base_url) = if listening && !addr.is_empty() {
            (addr.clone(), format!("http://{addr}/v1"))
        } else {
            (String::new(), String::new())
        };
        // A serving gateway makes an error recorded before it started moot; the page reads the live state, not the history.
        let error = if listening { Value::Null } else { err.map(|c| c.to_json()).unwrap_or(Value::Null) };
        json!({
            "mock": false,
            "listening": listening,
            "address": address,
            "base_url": base_url,
            "error": error,
            "requests": requests,
            "active_model": if inst.state == "running" { json!(inst.name) } else { Value::Null },
        })
    }
}

/// Start the gateway on the configured loopback port. A busy port is reported, not fatal.
pub async fn start_gateway(app: &Arc<App>, handle: &tauri::AppHandle) -> Slot {
    let s = app.settings();
    let port = s.gateway_port;
    let cfg = match super::remote::gateway_config(&s) {
        Ok(c) => c,
        Err(_) => GatewayConfig { listen: ([127, 0, 0, 1], port).into(), local_token: super::hub::local_token(), api_thinking_off: s.api.thinking_off_by_default, ..GatewayConfig::default() },
    };
    match Gateway::start(cfg).await {
        Ok(g) => {
            // The /admin page may switch the LAN mode in this app, and reads its program settings from it.
            g.set_admin_actions(Some(super::remote::desktop_admin(app, handle)));
            // Published only now that the listener exists: the app's own requests and the page follow the real port.
            app.gateway_is_live(g.addr());
            Slot::Pending(g)
        }
        Err(e) => {
            app.gateway_is_down();
            let msg = super::launch_check::gateway_failure(&e, port);
            *app.gateway_error.lock().unwrap() = Some(msg);
            Slot::Failed
        }
    }
}

#[cfg(test)]
impl App {
    /// A minimal app for unit tests: the default settings and interface preferences under `dir`, no network calls.
    /// The files are read the way the first start reads them, so a test can write an old `settings.json` first.
    pub(crate) fn for_test(dir: &std::path::Path) -> App {
        let store = SettingsStore::at(dir.join("settings.json"));
        let settings = store.load().unwrap_or_default();
        App {
            store,
            ui_path: dir.join("desktop-ui.json"),
            settings: Mutex::new(settings),
            settings_gate: tokio::sync::Mutex::new(()),
            library_switch: tokio::sync::Mutex::new(()),
            ui: Mutex::new(super::settings::load_ui(&dir.join("desktop-ui.json"))),
            hw: Mutex::new(None),
            slot: tokio::sync::Mutex::new(Slot::Empty),
            audio_library: Default::default(),
            audio_ports: Arc::new(plinth_engines::port::PortRegistry::new()),
            gateway_error: Mutex::new(None),
            gateway_addr: Mutex::new(String::new()),
            instance: Mutex::new(Instance::stopped()),
            page_publication: Mutex::new(()),
            switch_gate: tokio::sync::Mutex::new(()),
            launch_spec: Mutex::new(None),
            pending_restore: Mutex::new(HashMap::new()),
            run_dir: Mutex::new(None),
            logs: Mutex::new(VecDeque::new()),
            plans: Mutex::new(HashMap::new()),
            tasks: Mutex::new(HashMap::new()),
            history_errors: Mutex::default(),
            runs: Mutex::new(HashMap::new()),
            chat_cancel: Mutex::new(HashSet::new()),
            seq: AtomicU64::new(0),
            probes: Mutex::new(HashMap::new()),
            searches: Mutex::new(VecDeque::new()),
            hub: Mutex::new(None),
            ms_hub: Mutex::new(None),
            catalog: Mutex::new(Arc::new(super::hubmap::load_catalog(dir))),
            http: reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().expect("http client"),
            quitting: AtomicBool::new(false),
            library_moving: AtomicBool::new(false),
            library_writers: AtomicUsize::new(0),
            library_writer_gate: Mutex::new(()),
            eng_update: Mutex::new(super::engupd::Status::default()),
            instances: Mutex::new(None),
            test_gates: Mutex::new(HashMap::new()),
            sync_gates: Mutex::new(HashMap::new()),
        }
    }

    /// Register a deterministic pause point for the next time the code reaches `point`.
    pub(crate) fn test_gate(&self, point: &'static str) -> Arc<TestGate> {
        let g = TestGate::new();
        self.test_gates.lock().unwrap().insert(point, g.clone());
        g
    }

    /// Wait at `point` when a test registered a gate for it; a no-op otherwise.
    pub(crate) async fn cross_test_gate(&self, point: &'static str) {
        let g = self.test_gates.lock().unwrap().remove(point);
        if let Some(g) = g {
            g.pass().await;
        }
    }

    /// Register a synchronous pause point for a callback test.
    pub(crate) fn sync_test_gate(&self, point: &'static str) -> Arc<SyncGate> {
        let g = SyncGate::new();
        self.sync_gates.lock().unwrap().insert(point, g.clone());
        g
    }

    /// Block at `point` while a test holds the gate; a no-op when none is registered.
    pub(crate) fn cross_sync_test_gate(&self, point: &'static str) {
        let g = self.sync_gates.lock().unwrap().remove(point);
        if let Some(g) = g {
            g.pass();
        }
    }
}

#[cfg(test)]
mod gate_tests {
    use super::*;

    /// Issue #125: a move may not start while a task (a download, a conversion, an install) is writing into the library,
    /// and the refusal names the task. Once the move runs, no new task starts; both checks are in the one lock a task is
    /// registered in, so neither can slip past the other.
    #[test]
    fn a_move_is_refused_while_a_task_runs_and_new_tasks_wait_for_it() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        let (task, ctl) = app.register_task("task").unwrap();
        let err = app.begin_move().err().expect("a running task refuses the move");
        assert!(err.contains(&task), "the refusal names the task: {err}");
        assert!(err.contains("lib_move_writing"), "and carries a code the screen words: {err}");
        assert!(!app.library_moving.load(Ordering::SeqCst), "a refused move leaves the gate open");
        // The task finishes: the move may start now, and a new task waits until it is over.
        ctl.done.store(true, Ordering::SeqCst);
        assert!(app.running_tasks().is_empty());
        let gate = app.begin_move().unwrap();
        let err = app.register_task("task").err().expect("a move refuses a new task");
        assert!(err.contains("lib_move_in_progress"), "a task started during a move is refused: {err}");
        drop(gate);
        let (after, after_ctl) = app.register_task("task").expect("a task starts again once the move is over");
        after_ctl.done.store(true, Ordering::SeqCst);
        assert!(app.begin_move().is_ok(), "the gate is free again too, with that task finished");
        assert_eq!(after, "task-2", "the refused registration used no id");
        assert!(!app.library_moving.load(Ordering::SeqCst));
    }

    /// An import, a removal or a cleanup writes into the library without a task entry: it is refused while the library
    /// moves, and a move is refused while one runs. Both are transitions under the same writer gate.
    #[test]
    fn an_import_is_a_writer_too() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        let write = app.begin_write().unwrap();
        let err = app.begin_move().err().expect("an import refuses the move");
        assert!(err.contains("lib_move_writing_other"), "{err}");
        drop(write);
        let gate = app.begin_move().unwrap();
        let err = app.begin_write().err().expect("a move refuses an import");
        assert!(err.contains("lib_move_in_progress"), "{err}");
        drop(gate);
        assert!(app.begin_write().is_ok(), "and the import starts again once the move is over");
    }

    /// An engine update writes into `engines/`: it is refused while the library moves, and a move is refused while it runs,
    /// naming its task.
    #[test]
    fn an_engine_update_is_a_writer_too() {
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        {
            let mut g = app.eng_update.lock().unwrap();
            g.busy = true;
            g.progress = Some(json!({ "task_id": "engupd-4" }));
        }
        assert_eq!(app.running_tasks(), vec!["engupd-4".to_string()]);
        let err = app.begin_move().err().expect("a running update refuses the move");
        assert!(err.contains("engupd-4"), "{err}");
        assert!(err.contains("lib_move_writing"), "{err}");
        // While a move runs, the update's own gate refuses with the move's code.
        app.eng_update.lock().unwrap().busy = false;
        let gate = app.begin_move().unwrap();
        let coded = super::super::engupd::begin(&app).err().expect("a move refuses the update");
        assert_eq!(coded.code, Code::LibMoveInProgress);
        drop(gate);
        assert!(super::super::engupd::begin(&app).is_ok());
    }
}

#[cfg(test)]
mod task_active_tests {
    use super::*;

    fn run_rec(root: &std::path::Path, ctl: &Arc<TaskCtl>) -> RunRec {
        RunRec {
            task_id: "task-1".into(),
            mode: "download_only".into(),
            plan: json!({ "repo": "o/r", "file": "a.gguf", "engine": "llama_cpp" }),
            repo: "o/r".into(),
            revision: "main".into(),
            engine: "llama_cpp".into(),
            library_root: root.to_path_buf(),
            files: vec!["a.gguf".into()],
            started_ms: 5,
            steps: Mutex::new(HashMap::new()),
            ctl: ctl.clone(),
        }
    }

    #[test]
    fn download_target_serializes_pins_but_allows_distinct_revisions() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let app = App::for_test(root);
        let job = |id: &str, revision: &str, pin: &str| {
            let mut rec = run_rec(root, &Arc::new(TaskCtl::default()));
            rec.task_id = id.into();
            rec.revision = revision.into();
            rec.plan["manifest"] = json!("digest");
            rec.plan["download_id"] = json!(id);
            rec.plan["smart_source_commit"] = json!(pin.repeat(40));
            if revision != "main" { rec.plan["revision"] = json!(revision); }
            rec
        };
        let first = job("one", "main", "a");
        let ctl = first.ctl.clone();
        assert_eq!(app.track_run(first), Ok(None));
        assert_eq!(app.track_run(job("two", "main", "a")), Ok(Some("one".into())));
        assert!(app.track_run(job("three", "main", "b")).unwrap_err().contains("download_target_busy"));
        for id in ["a", "b"] {
            assert_eq!(app.track_run(job(id, &id.repeat(40), id)), Ok(None));
        }
        assert_eq!(app.active_runs_json()["tasks"].as_array().unwrap().len(), 3);
        ctl.done.store(true, Ordering::SeqCst);
        assert_eq!(app.track_run(job("again", "main", "b")), Ok(None));
    }

    #[test]
    fn history_failure_does_not_block_download_or_replace_a_directory() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let path = root.join(".plinth-download-history.json");
        std::fs::create_dir(&path).unwrap();
        let marker = path.join("keep");
        std::fs::write(&marker, "untouched").unwrap();
        let app = App::for_test(root);
        app.settings.lock().unwrap().active_library = Some(root.into());
        let mut rec = run_rec(root, &Arc::new(TaskCtl::default()));
        rec.plan["download_id"] = json!("new");
        rec.plan["manifest"] = json!("digest");
        assert_eq!(app.track_run(rec), Ok(None));
        app.note_run_step("task-1", &json!({"step":"download","state":"running","bytes_done":73}));
        let snapshot = app.active_runs_json();
        assert_eq!(snapshot["history_error"], true);
        assert_eq!(snapshot["tasks"][0]["progress"]["bytes_done"], 73);
        assert_eq!(std::fs::read_to_string(marker).unwrap(), "untouched");
    }

    #[test]
    fn history_recovers_partial_rows_and_saves_same_phase_progress() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let path = root.join(".plinth-download-history.json");
        let damaged = br#"[{"id":"old","outcome":"active","attempts":["old",{"id":"ok"}]},null,{"id":"cut"#;
        std::fs::write(&path, damaged).unwrap();
        let app = App::for_test(root);
        let mut rec = run_rec(root, &Arc::new(TaskCtl::default()));
        rec.plan["download_id"] = json!("new");
        rec.plan["manifest"] = json!("digest");
        app.track_run(rec).unwrap();
        for done in [1, 85] {
            app.note_run_step("task-1", &json!({"step":"download","state":"running","bytes_done":done,"bytes_total":100}));
        }
        let restarted = App::for_test(root);
        let rows = super::super::download_history::recent(&restarted, root, false).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.iter().find(|r| r["id"]=="new").unwrap()["bytes_done"], 85);
        let old = rows.iter().find(|r| r["id"]=="old").unwrap();
        assert_eq!(old["attempts"].as_array().unwrap().len(), 1);
        assert_eq!(old["attempts"][0]["id"], "ok");
        assert!(std::fs::read_dir(root).unwrap().flatten().any(|e| std::fs::read(e.path()).is_ok_and(|b| b == damaged)));
    }

    #[test]
    fn downloads_survive_restart_and_clear_only_removes_history() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let app = App::for_test(root);
        let mut rec = run_rec(root, &Arc::new(TaskCtl::default()));
        rec.plan["download_id"] = json!("logical");
        rec.plan["manifest"] = json!("digest");
        rec.plan["source_authority_endpoint"] = json!("https://secret@example.com");
        let second = || {
            let mut r = run_rec(root, &Arc::new(TaskCtl::default()));
            r.task_id = "task-2".into();
            r.plan["download_id"] = json!("logical");
            r.plan["manifest"] = json!("digest");
            r
        };
        assert!(app.track_run(rec).unwrap().is_none());
        assert_eq!(app.track_run(second()).unwrap().as_deref(), Some("task-1"));
        app.note_run_step("task-1", &json!({"step":"download","state":"running","phase":"verifying","bytes_done":10,"bytes_total":10}));
        let restarted = App::for_test(root);
        let recent = |clear| super::super::download_history::recent(&restarted, root, clear).unwrap();
        assert_eq!(recent(false)[0]["outcome"],"interrupted");
        let mut retry = second();
        retry.mode = "prepare_and_start".into();
        restarted.track_run(retry).unwrap();
        restarted.note_run_step("task-2", &json!({"step":"download","state":"done","bytes_done":10}));
        restarted.note_run_step("task-2", &json!({"step":"launch","state":"error","error":{"code":"start_failed","params":{"detail":"secret"}}}));
        let rows = recent(false);
        assert_eq!(rows.len(),1);
        assert_eq!(rows[0]["attempts"].as_array().unwrap().len(),2);
        assert_eq!(rows[0]["outcome"],"startup_failed");
        assert_eq!(rows[0]["bytes_done"],10);
        assert!(!serde_json::to_string(&rows).unwrap().contains("secret"));
        std::fs::write(root.join("a.gguf.part"), b"abc").unwrap();
        assert!(recent(true).is_empty());
        assert_eq!(std::fs::read(root.join("a.gguf.part")).unwrap(), b"abc");
    }

    /// Issue #130: what `task_active` answers is exactly what the page binds to again — id, plan, step, bytes, rate,
    /// and what may be done to the task (the same `TaskCtl` the pause and cancel commands write).
    #[test]
    fn a_running_task_comes_back_with_its_progress_and_controls() {
        let d = tempfile::tempdir().unwrap();
        let app = App::for_test(d.path());
        let ctl = Arc::new(TaskCtl::default());
        app.track_run(run_rec(d.path(), &ctl)).unwrap();
        // an engine or MTP task this build never tracked: recording its event is a no-op, not a panic
        app.note_run_step("task-other", &json!({ "step": "download", "state": "running" }));
        app.note_run_step("task-1", &json!({ "step": "check", "state": "done" }));
        app.note_run_step(
            "task-1",
            &json!({ "step": "download", "state": "running", "bytes_done": 42u64, "bytes_total": 100u64, "pct": 0.42, "rate_bps": 12u64, "file": "a.gguf" }),
        );

        let v = app.active_runs_json();
        let t = &v["tasks"][0];
        assert_eq!(t["task_id"], "task-1");
        assert_eq!(t["mode"], "download_only");
        assert_eq!(t["plan"]["repo"], "o/r");
        assert_eq!(t["steps"]["check"]["state"], "done");
        assert_eq!(t["steps"]["download"]["state"], "running");
        assert_eq!(t["progress"]["bytes_done"], 42);
        assert_eq!(t["progress"]["bytes_total"], 100);
        assert_eq!(t["progress"]["rate_bps"], 12);
        assert_eq!(t["progress"]["file"], "a.gguf");
        assert_eq!(t["can_pause"], true);
        assert_eq!(t["can_resume"], false);
        assert_eq!(t["can_cancel"], true);
        assert_eq!(t["target_files"][0], "a.gguf");

        // paused: the same task, with resume offered instead of pause
        ctl.paused.store(true, Ordering::SeqCst);
        app.note_run_step("task-1", &json!({ "step": "download", "state": "paused", "pct": 0.42 }));
        let v = app.active_runs_json();
        assert_eq!(v["tasks"][0]["paused"], true);
        assert_eq!(v["tasks"][0]["can_pause"], false);
        assert_eq!(v["tasks"][0]["can_resume"], true);

        // a task whose future has returned is no longer active, and its record does not linger
        ctl.done.store(true, Ordering::SeqCst);
        assert_eq!(app.active_runs_json()["tasks"].as_array().unwrap().len(), 0);
        assert!(app.runs.lock().unwrap().is_empty());
    }

    /// Issue #228: the phase and the retry note the download step reported come back with the snapshot, so a reloaded
    /// page shows the same phase (and reason) the backend was in, not a guessed "downloading".
    #[test]
    fn the_snapshot_keeps_the_phase_the_retry_note_and_the_event_time() {
        let d = tempfile::tempdir().unwrap();
        let app = App::for_test(d.path());
        let ctl = Arc::new(TaskCtl::default());
        app.track_run(run_rec(d.path(), &ctl)).unwrap();
        app.note_run_step(
            "task-1",
            &json!({
                "step": "download", "state": "running", "phase": "retrying",
                "retry": { "from": "hf-mirror.com", "to": "huggingface.co", "reason": "HTTP 404" },
                "bytes_done": 40u64, "bytes_total": 100u64, "pct": 0.4, "rate_bps": 8u64, "eta_s": 7, "ts_ms": 1700000000000u64,
            }),
        );
        let v = app.active_runs_json();
        let t = &v["tasks"][0];
        assert_eq!(t["steps"]["download"]["phase"], "retrying");
        assert_eq!(t["progress"]["phase"], "retrying");
        assert_eq!(t["progress"]["retry"]["to"], "huggingface.co");
        assert_eq!(t["progress"]["ts_ms"], 1700000000000u64);
        assert_eq!(t["progress"]["rate_bps"], 8);
    }

    /// Issue #130 item 4: a `.part.json` of a run that no longer exists is reported as a file (with the bytes it
    /// already has), never as a task; the one a live run is still writing stays out of the list.
    #[test]
    fn leftover_part_states_are_reported_and_live_ones_are_not() {
        let d = tempfile::tempdir().unwrap();
        let downloads = d.path().join("downloads");
        std::fs::create_dir_all(&downloads).unwrap();
        let app = App::for_test(d.path());
        app.settings.lock().unwrap().active_library = Some(d.path().to_path_buf());
        for (file, done) in [("gone.gguf", 4u64), ("a.gguf", 2u64)] {
            let mut st = plinth_runtime::download::state::PartState::new("o/r", "main", file, 10, 10, None);
            st.chunks[0] = done;
            let (_, state_file) = plinth_runtime::download::state::part_paths(&downloads, "o/r", "main", file);
            st.save(&state_file).unwrap();
        }
        let ctl = Arc::new(TaskCtl::default());
        app.track_run(run_rec(d.path(), &ctl)).unwrap();
        app.note_run_step("task-1", &json!({ "step": "download", "state": "running", "pct": 0.1 }));

        let v = app.active_runs_json();
        let partials = v["partials"].as_array().unwrap();
        assert_eq!(partials.len(), 1, "the file the live run writes is not a leftover");
        assert_eq!(partials[0]["file"], "gone.gguf");
        assert_eq!(partials[0]["done"], 4);
        assert_eq!(partials[0]["size"], 10);

        // After a restart there is no run at all: both files are listed, from the library that is chosen now.
        ctl.done.store(true, Ordering::SeqCst);
        let v = app.active_runs_json();
        assert_eq!(v["tasks"].as_array().unwrap().len(), 0);
        let mut files: Vec<String> = v["partials"].as_array().unwrap().iter().map(|p| p["file"].as_str().unwrap_or("").to_string()).collect();
        files.sort();
        assert_eq!(files, vec!["a.gguf".to_string(), "gone.gguf".to_string()]);
    }

    /// Review of #274 (F1): `task_active` answers the active library twice — as it is stored and as the settings card
    /// shows it (`resolved_display`). One library reached through a junction, in another case or with a trailing
    /// separator is still one library, and only the resolved spelling can say so; the rows stay the ones of that
    /// library, and a second library's rows never appear.
    #[test]
    fn the_active_library_is_answered_resolved_however_it_is_stored() {
        let profile = tempfile::tempdir().unwrap();
        let libs = tempfile::tempdir().unwrap();
        let real = libs.path().join("Real");
        let other = libs.path().join("Other");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let row = |id: &str| json!({ "id": id, "repo": "o/r", "file": "a.gguf", "outcome": "done", "ended_ms": now_ms(), "attempts": [] });
        std::fs::write(real.join(".plinth-download-history.json"), json!([row("mine")]).to_string()).unwrap();
        std::fs::write(other.join(".plinth-download-history.json"), json!([row("theirs")]).to_string()).unwrap();
        let resolved = plinth_runtime::library::resolved_display(&real).to_string_lossy().into_owned();
        let app = App::for_test(profile.path());

        let mut spellings = vec![real.clone(), PathBuf::from(format!("{}{}", real.display(), std::path::MAIN_SEPARATOR))];
        #[cfg(windows)]
        {
            let link = libs.path().join("Link");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&real)
                .output()
                .is_ok_and(|o| o.status.success());
            assert!(made, "this test needs a real junction (mklink /J)");
            spellings.push(link);
            // Another case of the same folder: Windows names it the same folder.
            spellings.push(PathBuf::from(real.to_string_lossy().to_uppercase()));
        }

        for stored in spellings {
            app.settings.lock().unwrap().active_library = Some(stored.clone());
            let v = app.active_runs_json();
            assert_eq!(v["history_error"], false, "the history of {} is readable", stored.display());
            assert_eq!(v["library_root"], json!(stored.to_string_lossy()), "the stored spelling is kept");
            assert_eq!(v["library_root_resolved"], json!(resolved), "{} resolves to the folder the settings card shows", stored.display());
            let ids: Vec<String> = v["history"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap_or("").to_string()).collect();
            assert_eq!(ids, vec!["mine".to_string()], "only this library's rows, whatever its spelling");
        }

        // A second library is another library: its rows are not answered while the first one is active.
        app.settings.lock().unwrap().active_library = Some(other.clone());
        let v = app.active_runs_json();
        let ids: Vec<String> = v["history"].as_array().unwrap().iter().map(|r| r["id"].as_str().unwrap_or("").to_string()).collect();
        assert_eq!(ids, vec!["theirs".to_string()]);
        assert_ne!(v["library_root_resolved"], json!(resolved));

        // No library chosen at all: nothing is resolved and no history is answered.
        app.settings.lock().unwrap().active_library = None;
        let v = app.active_runs_json();
        assert!(v["library_root"].is_null());
        assert!(v["library_root_resolved"].is_null());
        assert_eq!(v["history"].as_array().unwrap().len(), 0);
    }

    /// Review of #274 (R3): each task answers the library it writes to as the backend resolved it, so the page binds a
    /// task by that folder and never by the spelling its root carries. A task that writes through a junction answers the
    /// same folder as the one reached directly; a task of another library answers another folder.
    #[test]
    fn every_task_answers_its_library_resolved() {
        let profile = tempfile::tempdir().unwrap();
        let libs = tempfile::tempdir().unwrap();
        let real = libs.path().join("Real");
        let other = libs.path().join("Other");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let app = App::for_test(profile.path());
        let ctl = Arc::new(TaskCtl::default());
        let mut mine = run_rec(&real, &ctl);
        mine.task_id = "task-mine".into();
        app.track_run(mine).unwrap();
        let other_ctl = Arc::new(TaskCtl::default());
        let mut theirs = run_rec(&other, &other_ctl);
        theirs.task_id = "task-theirs".into();
        app.track_run(theirs).unwrap();
        let real_resolved = plinth_runtime::library::resolved_display(&real).to_string_lossy().into_owned();
        let other_resolved = plinth_runtime::library::resolved_display(&other).to_string_lossy().into_owned();

        let v = app.active_runs_json();
        let task = |id: &str| v["tasks"].as_array().unwrap().iter().find(|t| t["task_id"] == json!(id)).cloned().unwrap();
        assert_eq!(task("task-mine")["library_root_resolved"], json!(real_resolved));
        assert_eq!(task("task-theirs")["library_root_resolved"], json!(other_resolved));
        assert_ne!(task("task-mine")["library_root_resolved"], task("task-theirs")["library_root_resolved"]);

        // The same folder reached through a junction, in another case or with a trailing separator answers one folder.
        let mut spellings = vec![real.clone(), PathBuf::from(format!("{}{}", real.display(), std::path::MAIN_SEPARATOR))];
        #[cfg(windows)]
        {
            let link = libs.path().join("Link");
            let made = std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&link)
                .arg(&real)
                .output()
                .is_ok_and(|o| o.status.success());
            assert!(made, "this test needs a real junction (mklink /J)");
            spellings.push(link);
            spellings.push(PathBuf::from(real.to_string_lossy().to_uppercase()));
        }
        for (n, stored) in spellings.into_iter().enumerate() {
            let ctl = Arc::new(TaskCtl::default());
            let mut rec = run_rec(&stored, &ctl);
            rec.task_id = format!("task-spelled-{n}");
            app.track_run(rec).unwrap();
            let v = app.active_runs_json();
            let t = v["tasks"].as_array().unwrap().iter().find(|t| t["task_id"] == json!(format!("task-spelled-{n}"))).cloned().unwrap();
            assert_eq!(t["library_root"], json!(stored.to_string_lossy()), "the spelling the task carries is kept");
            assert_eq!(t["library_root_resolved"], json!(real_resolved), "{} resolves to the folder the settings card shows", stored.display());
        }
    }
}

#[cfg(test)]
mod gateway_status_tests {
    use super::*;

    /// The page asks for the gateway status as soon as it loads, before the async start has published anything.
    /// That state is "not listening": no address, and no `http:///v1` built from an empty address.
    #[tokio::test]
    async fn a_gateway_that_has_not_started_yet_reports_no_address() {
        let d = tempfile::tempdir().unwrap();
        let app = App::for_test(d.path());
        let status = app.gateway_status_json().await;
        assert_eq!(status["listening"], json!(false), "nothing listens yet: {status}");
        assert_eq!(status["address"], json!(""), "no address to copy yet: {status}");
        assert_eq!(status["base_url"], json!(""), "no http:///v1 from an empty address: {status}");
        assert!(status["error"].is_null(), "not started is not a failure: {status}");
    }

    /// A busy port leaves the wanted address in the settings; it must not be offered as the API address, because
    /// another program answers there. The coded failure names the port instead.
    #[tokio::test]
    async fn a_gateway_that_could_not_bind_does_not_offer_the_port_another_program_holds() {
        let d = tempfile::tempdir().unwrap();
        let app = App::for_test(d.path());
        let port = 17971;
        *app.gateway_addr.lock().unwrap() = format!("127.0.0.1:{port}");
        *app.gateway_error.lock().unwrap() = Some(Coded::new(Code::GatewayPortTaken).with("port", json!(port)));
        let status = app.gateway_status_json().await;
        assert_eq!(status["listening"], json!(false), "a failed bind is not listening: {status}");
        assert_eq!(status["address"], json!(""), "the port belongs to another program: {status}");
        assert_eq!(status["base_url"], json!(""), "and must not be copied as this app's API: {status}");
        assert_eq!(status["error"]["code"], json!("gateway_port_taken"));
        assert_eq!(status["error"]["params"]["port"], json!(port), "the failure still names the port: {status}");
    }

    /// Recovery: a gateway started after an earlier failure (the foreign program exited or the port changed) publishes
    /// its real loopback port and clears the stale failure, so the page and the app's own requests follow the new
    /// listener instead of the port that failed. A listener that is later closed is not called listening.
    #[tokio::test]
    async fn a_recovered_gateway_publishes_its_real_port_and_a_closed_one_is_not_listening() {
        let gw = Gateway::start(GatewayConfig {
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            ..GatewayConfig::default()
        })
        .await
        .expect("a throw-away loopback gateway starts");
        let port = gw.addr().port();
        let d = tempfile::tempdir().unwrap();
        let app = App::for_test(d.path());
        *app.gateway_error.lock().unwrap() = Some(Coded::new(Code::GatewayPortTaken).with("port", json!(17971)));
        app.gateway_is_down();
        assert_eq!(app.gateway_status_json().await["listening"], json!(false), "the failed state came first");
        app.gateway_is_live(gw.addr());
        *app.slot.lock().await = Slot::Pending(gw);
        let status = app.gateway_status_json().await;
        assert_eq!(status["listening"], json!(true), "the recovered gateway listens: {status}");
        assert_eq!(status["address"], json!(format!("127.0.0.1:{port}")), "the real port is published, not the failed one: {status}");
        assert_eq!(status["base_url"], json!(format!("http://127.0.0.1:{port}/v1")), "and copied from: {status}");
        assert!(status["error"].is_null(), "the stale failure is gone: {status}");
        // A later close (a failed remote save can close the listener) is not "listening" and has no address.
        {
            let g = app.slot.lock().await;
            if let Slot::Pending(gw) = &*g {
                gw.close_listener();
            }
        }
        let closed = app.gateway_status_json().await;
        assert_eq!(closed["listening"], json!(false), "a closed listener is not listening: {closed}");
        assert_eq!(closed["address"], json!(""), "and has no address: {closed}");
        assert_eq!(closed["base_url"], json!(""), "and nothing to copy: {closed}");
        let slot = std::mem::replace(&mut *app.slot.lock().await, Slot::Empty);
        if let Slot::Pending(gw) = slot {
            gw.shutdown().await;
        }
    }
}
