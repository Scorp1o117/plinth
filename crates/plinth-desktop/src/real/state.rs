//! Shared state of the real backend: settings, hardware, the engine host, the instance the UI sees, logs and tasks.

use plinth_engines::{
    gateway::{Gateway, GatewayConfig},
    host::EngineHost,
};
use plinth_hub::{catalog::Catalog, HfClient, HubConfig, ProbeReport, Secret};
use plinth_runtime::{HardwareProfile, Settings, SettingsStore};
use plinth_core::msg::{Code, Coded};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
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

/// Memory, VRAM and free disk space are in GiB (what Windows shows as GB); file and download sizes are decimal GB (what the Hub shows).
pub const GIB: f64 = 1073741824.0;
pub fn gb(bytes: u64) -> f64 {
    bytes as f64 / 1e9
}
pub fn gib(bytes: u64) -> f64 {
    bytes as f64 / GIB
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
    pub name: String,
    pub file: String,
    pub engine: String,
    pub port: u16,
    pub pid: u32,
    pub vram_mb: u32,
    pub ram_mb: u32,
    pub ctx: u32,
    pub started_ms: u64,
    pub tok_s_hint: f64,
    pub message: Option<Coded>,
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
            repo: String::new(),
            name: String::new(),
            file: String::new(),
            engine: String::new(),
            port: 0,
            pid: 0,
            vram_mb: 0,
            ram_mb: 0,
            ctx: 0,
            started_ms: 0,
            tok_s_hint: 0.0,
            message: None,
            alias: String::new(),
            origin: "manual",
            profile: String::new(),
            fallback: None,
            owner: Owner::None,
            instance_id: String::new(),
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
    /// Desktop-only preferences: theme, tutorial progress, current model, saved parameter sets.
    pub ui: Mutex<Value>,
    pub hw: Mutex<Option<Arc<HardwareProfile>>>,
    pub slot: tokio::sync::Mutex<Slot>,
    pub gateway_error: Mutex<Option<Coded>>,
    pub gateway_addr: Mutex<String>,
    pub instance: Mutex<Instance>,
    pub launch_spec: Mutex<Option<String>>,
    pub run_dir: Mutex<Option<PathBuf>>,
    pub logs: Mutex<VecDeque<LogLine>>,
    pub plans: Mutex<HashMap<String, PlanRec>>,
    pub tasks: Mutex<HashMap<String, Arc<TaskCtl>>>,
    pub chat_cancel: Mutex<HashSet<String>>,
    pub seq: AtomicU64,
    pub probes: Mutex<HashMap<String, (Instant, Arc<ProbeReport>, u64)>>,
    pub hub: Mutex<Option<Arc<HfClient>>>,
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
        let mut s = self.settings();
        f(&mut s);
        super::diag::track_secrets(&s);
        self.store.save(&s)?;
        *self.settings.lock().unwrap() = s;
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

    /// The library new files go to: the one in settings, else the fixed disk with the most free space.
    pub async fn library_root(self: &Arc<Self>) -> PathBuf {
        if let Some(p) = self.settings().active_library {
            return p;
        }
        let hw = self.hardware().await;
        plinth_runtime::Library::default_root(&hw).unwrap_or_else(|| PathBuf::from("D:\\Plinth"))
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

    pub fn drop_hub_client(&self) {
        *self.hub.lock().unwrap() = None;
        self.probes.lock().unwrap().clear();
    }

    pub fn save_ui(&self) {
        let v = self.ui.lock().unwrap().clone();
        if let Some(dir) = self.ui_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.ui_path.with_extension("json.tmp");
        if std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, &self.ui_path);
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

    pub fn gateway_status_json(&self) -> Value {
        let addr = self.gateway_addr.lock().unwrap().clone();
        let err = self.gateway_error.lock().unwrap().clone();
        let inst = self.instance.lock().unwrap().clone();
        let requests = self
            .run_dir
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|d| std::fs::read_to_string(d.join("access.jsonl")).ok())
            .map(|s| s.lines().filter(|l| l.contains("\"path\":\"/v1/")).count())
            .unwrap_or(0);
        json!({
            "mock": false,
            "listening": err.is_none(),
            "address": addr,
            "base_url": format!("http://{addr}/v1"),
            "error": err.map(|c| c.to_json()),
            "requests": requests,
            "active_model": if inst.state == "running" { json!(inst.name) } else { Value::Null },
        })
    }
}

/// Start the gateway on the configured loopback port. A busy port is reported, not fatal.
pub async fn start_gateway(app: &Arc<App>) -> Slot {
    let s = app.settings();
    let port = s.gateway_port;
    // The app's own requests (chat, health) always use the loopback address, whatever the gateway listens on.
    *app.gateway_addr.lock().unwrap() = format!("127.0.0.1:{port}");
    let cfg = match super::remote::gateway_config(&s) {
        Ok(c) => c,
        Err(_) => GatewayConfig { listen: ([127, 0, 0, 1], port).into(), local_token: super::hub::local_token(), api_thinking_off: s.api.thinking_off_by_default, ..GatewayConfig::default() },
    };
    match Gateway::start(cfg).await {
        Ok(g) => {
            // The /admin page may switch the LAN mode in this app, and reads its program settings from it.
            g.set_admin_actions(Some(super::remote::desktop_admin(app)));
            *app.gateway_error.lock().unwrap() = None;
            Slot::Pending(g)
        }
        Err(e) => {
            let text = e.to_string();
            let msg = if text.contains("10048") || text.to_ascii_lowercase().contains("in use") || text.contains("another program") {
                Coded::new(Code::GatewayPortTaken).with("port", port)
            } else {
                Coded::new(Code::GatewayOpenFailed).with("detail", text)
            };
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
            ui: Mutex::new(super::settings::load_ui(&dir.join("desktop-ui.json"))),
            hw: Mutex::new(None),
            slot: tokio::sync::Mutex::new(Slot::Empty),
            gateway_error: Mutex::new(None),
            gateway_addr: Mutex::new(String::new()),
            instance: Mutex::new(Instance::stopped()),
            launch_spec: Mutex::new(None),
            run_dir: Mutex::new(None),
            logs: Mutex::new(VecDeque::new()),
            plans: Mutex::new(HashMap::new()),
            tasks: Mutex::new(HashMap::new()),
            chat_cancel: Mutex::new(HashSet::new()),
            seq: AtomicU64::new(0),
            probes: Mutex::new(HashMap::new()),
            hub: Mutex::new(None),
            catalog: Mutex::new(Arc::new(super::hubmap::load_catalog(dir))),
            http: reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().expect("http client"),
            quitting: AtomicBool::new(false),
            library_moving: AtomicBool::new(false),
            library_writers: AtomicUsize::new(0),
            library_writer_gate: Mutex::new(()),
            eng_update: Mutex::new(super::engupd::Status::default()),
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
