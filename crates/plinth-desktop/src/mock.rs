//! Shared state and helpers of the mock backend.

use crate::catalog::Hw;
use plinth_core::msg::{Code, Coded};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{atomic::AtomicBool, Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter};

/// A coded message from a code and `(name, value)` parameters.
pub fn coded(code: Code, params: &[(&str, Value)]) -> Coded {
    let mut c = Coded::new(code);
    for (k, v) in params {
        c = c.with(k, v.clone());
    }
    c
}

/// The JSON of a coded message (the shape the real backend sends).
pub fn mp(code: Code, params: &[(&str, Value)]) -> Value {
    coded(code, params).to_json()
}

pub fn m(code: Code) -> Value {
    Coded::new(code).to_json()
}

/// The error string of a command: the code and its parameters as JSON text.
pub fn err(code: Code, params: &[(&str, Value)]) -> String {
    mp(code, params).to_string()
}

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

#[derive(Clone, Serialize)]
pub struct LogLine {
    pub ts_ms: u64,
    pub level: &'static str,
    pub source: &'static str,
    pub text: String,
}

#[derive(Clone, Serialize)]
pub struct LibFile {
    /// The library id (`owner/repo/revision/file.gguf`): the per-model launch file and the page deep links are keyed by it.
    pub id: String,
    pub name: String,
    pub size_gb: f64,
    pub hash_state: &'static str, // ok | unchecked
    /// `model`, `mmproj`, `draft` or `ple`: the file's role in its family (issue #163), the same words the real backend sends.
    pub kind: &'static str,
}

#[derive(Clone, Serialize)]
pub struct LibEntry {
    pub id: String,
    pub repo: String,
    pub name: String,
    /// The pinned commit a download was taken at, when it is one: the real library listing sends it (`revision`) and
    /// the parameter editor keys a fixed revision's launch file to it. Empty means "a folder name, not a commit" and is
    /// left out of the answer, the same shape the real backend sends for `main` and imported folders.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub revision: String,
    pub source: &'static str, // download | import
    pub path: String,
    pub files: Vec<LibFile>,
    pub size_gb: f64,
    pub added_ms: u64,
}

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
    pub message: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_warning: Option<Value>,
}

impl Instance {
    pub fn stopped() -> Self {
        Instance { state: "stopped", repo: String::new(), name: String::new(), file: String::new(), engine: String::new(), port: 0, pid: 0, vram_mb: 0, ram_mb: 0, ctx: 0, started_ms: 0, tok_s_hint: 0.0, message: Value::Null, runtime_warning: None }
    }
}

#[derive(Clone)]
pub struct Plan {
    pub id: String,
    pub repo: String,
    pub file: String,
    pub engine: String,
    pub library_root: String,
    pub json: Value,
}

#[derive(Default)]
pub struct TaskCtl {
    pub paused: AtomicBool,
    pub cancelled: AtomicBool,
}

pub struct Inner {
    pub settings: Value,
    pub settings_path: PathBuf,
    pub library: Vec<LibEntry>,
    pub engines_installed: HashSet<String>,
    pub scan_dirs: Vec<String>,
    pub found: Vec<Value>,
    pub instance: Instance,
    pub plans: HashMap<String, Plan>,
    pub tasks: HashMap<String, Arc<TaskCtl>>,
    /// The prepare runs still going, shaped like the real backend's `task_active` answer (issue #130).
    pub runs: HashMap<String, Value>,
    pub logs: VecDeque<LogLine>,
    pub chat_cancel: HashSet<String>,
    pub seq: u64,
    pub requests: u64,
    pub gateway_error: Option<Value>,
    pub fail_used: HashSet<String>,
    pub update: Option<Value>, // the demo backend's app-update status, set by a proof for issue #79
}

pub struct Mock {
    pub inner: Mutex<Inner>,
}

pub fn volumes() -> Vec<Value> {
    let mut v = vec![];
    for c in b'C'..=b'Z' {
        let root = format!("{}:\\", c as char);
        let p = std::path::Path::new(&root);
        if !p.exists() {
            continue;
        }
        let (Ok(free), Ok(total)) = (fs4::available_space(p), fs4::total_space(p)) else { continue };
        if total == 0 {
            continue;
        }
        let media = if c == b'C' || c == b'D' { "nvme" } else { "unknown" };
        // The folder Plinth proposes on this disk and the free space of that folder (#289): the two fields the real
        // profile sends (`real::hw::profile_json`), made with the same two rules, so the prepare page's location list
        // offers every disk in the demo as it does in the real app. The folder is measured where it is, or at the
        // nearest parent that exists; Windows keeps the disk's own figure when it cannot be read.
        let library = plinth_runtime::Library::library_dir_on(&root);
        let library_free = library.as_deref().and_then(plinth_runtime::library::free_bytes_at).unwrap_or(free);
        v.push(json!({ "mount": root, "label": Value::Null, "drive": format!("{}:", c as char), "library": library.map(|p| p.to_string_lossy().into_owned()), "library_free_gb": library_free as f64 / 1e9, "total_gb": total as f64 / 1e9, "free_gb": free as f64 / 1e9, "media": media, "system": c == b'C' }));
    }
    v
}

/// The figure a plan reports as the free space of the folder it writes to. `fail` is the demo's own simulated-failure
/// switch (the Logs page's "space" leaves 2 GB free, so a low-disk plan can be walked without a full disk); everything
/// else is the reading of the folder itself.
pub fn plan_free_gb(root: &str, fail: &str) -> Option<f64> {
    if fail == "space" {
        return Some(2.0);
    }
    library_free_gb(root)
}

/// The free space of the folder a plan writes to, in GB, by the real backend's rule (`real::hw::free_bytes_for`): read
/// where the folder actually is (or at the nearest parent that exists, since a library folder is made on its first
/// write), Windows keeps the volume's own figure when the folder itself cannot be measured, and a folder whose disk is
/// not there is unknown. The demo used to answer a disk it could not find with `100.0` GB, which made a plan for a
/// folder on a missing disk look like it had space (#289's observation).
pub fn library_free_gb(root: &str) -> Option<f64> {
    let measured = plinth_runtime::library::free_bytes_at(std::path::Path::new(root));
    #[cfg(windows)]
    let measured = measured.or_else(|| {
        // The cached figure of the disk the path names: the fallback the real profile keeps on Windows, so a folder that
        // cannot be measured does not lose the answer it always had.
        let letter = root.chars().next()?.to_ascii_uppercase();
        volumes()
            .iter()
            .find(|v| v["mount"].as_str().and_then(|m| m.chars().next()) == Some(letter))
            .and_then(|v| v["free_gb"].as_f64())
            .map(|gb| (gb * 1e9).round() as u64)
    });
    measured.map(|bytes| bytes as f64 / 1e9)
}

/// Whether a demo plan's folder can start a run: the disk that holds it is there. The demo writes no files, so a folder
/// that has not been made yet is usable when its disk is (the real backend makes the library folder when it is chosen and
/// refuses a start only when the folder it planned into is gone); a folder whose disk is not there cannot hold a run.
/// Free space is never asked here: a plan whose figure is unknown was let through at the plan (#289), and an unknown
/// figure is not evidence that the disk is gone. The start's refusal is the real start's `plan_root_gone` (see
/// `spawn_prepare`).
pub fn root_usable(root: &str) -> bool {
    let path = std::path::Path::new(root);
    if path.is_dir() {
        return true;
    }
    // A path that names a Windows disk by its letter: the disk is there whether or not its proposal folder has been
    // made. A letter this machine does not have is a disk that is not there, whatever the folder is spelled like.
    if root.chars().nth(1) == Some(':') {
        if let Some(letter) = root.chars().next() {
            return std::path::Path::new(&format!("{letter}:\\")).exists();
        }
    }
    // A path with no drive letter (the demo's proposals on other spellings, or a Unix path): the nearest folder that
    // exists is its disk. Every folder gone means there is nothing to start on.
    path.ancestors().skip(1).any(|p| p.is_dir())
}

impl Mock {
    pub fn new() -> Self {
        let dir = std::env::var("PLINTH_DATA_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| PathBuf::from(std::env::var("APPDATA").unwrap_or_else(|_| ".".into())).join("Plinth"));
        let settings_path = dir.join("settings.json");
        // Default library root: the folder the fixed disk with the most free space proposes.
        let best = volumes()
            .into_iter()
            .max_by(|a, b| a["free_gb"].as_f64().partial_cmp(&b["free_gb"].as_f64()).unwrap())
            .and_then(|v| v["library"].as_str().map(String::from))
            .unwrap_or_else(|| "D:\\Plinth".into());
        let mut settings = json!({
            // The storage card (issue #125): one known root to begin with, and the data folder the settings live in.
            "library_roots": [best.clone()],
            "library_root": best,
            "library_root_chosen": true,
            "data_dir": dir.to_string_lossy(),
            "data_dir_env": std::env::var_os("PLINTH_DATA_DIR").is_some(),
            "endpoints": ["https://hf-mirror.com", "https://huggingface.co"],
            "modelscope_endpoints": [],
            "external_services": [],
            "github_mirrors": ["https://gh-proxy.com"],
            "source_order": "huggingface_only",
            // Where the order above came from (0.1.8 network check): the demo starts on the build's defaults.
            "network_source": "default",
            "source_plan": [{"kind": "huggingface", "endpoint": "https://hf-mirror.com"}, {"kind": "huggingface", "endpoint": "https://huggingface.co"}],
            "proxy": "",
            "token_set": false,
            "modelscope_token_set": false,
            "gateway_port": 17870,
            "version": env!("CARGO_PKG_VERSION"),
            "update_mode": "auto",
            "update_endpoint": crate::release::update_endpoint().unwrap_or_default(),
            "language": "zh-CN",
            "ui_language": "system",
            "theme": "system",
            "telemetry": false,
            "onboarding": { "done": false, "step": 0, "choices": {} },
            "chat": {},
            // the unified API for outside clients: no thinking only when a request asks (issue #104 item 3)
            "api": { "thinking_off_by_default": false },
            "mock_fail": ""
        });
        if let Ok(s) = std::fs::read_to_string(&settings_path) {
            if let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&s) {
                for (k, v) in saved {
                    settings[k] = v;
                }
            }
        }
        // A proof can put a library and a running instance in the throw-away data folder before the app starts
        // (`library.json`, `instance.json` in PLINTH_DATA_DIR), so the demo backend can draw a seeded model row and a
        // running state without a download. Neither file exists in a normal run, so the demo stays empty.
        #[derive(Deserialize)]
        struct SeedFile {
            #[serde(default)]
            id: String,
            name: String,
            size_gb: f64,
            #[serde(default = "default_hash_state")]
            hash_state: String,
            #[serde(default = "default_kind")]
            kind: String,
        }
        fn default_hash_state() -> String { "ok".into() }
        fn default_kind() -> String { "model".into() }
        #[derive(Deserialize)]
        struct SeedEntry {
            id: String,
            repo: String,
            name: String,
            #[serde(default = "default_source")]
            source: String,
            #[serde(default)]
            path: String,
            #[serde(default)]
            files: Vec<SeedFile>,
            #[serde(default)]
            size_gb: f64,
            #[serde(default)]
            added_ms: u64,
            #[serde(default)]
            revision: String,
        }
        fn default_source() -> String { "download".into() }
        let library: Vec<LibEntry> = std::fs::read_to_string(dir.join("library.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<SeedEntry>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|e| LibEntry {
                id: e.id,
                repo: e.repo,
                name: e.name,
                revision: e.revision,
                source: Box::leak(e.source.into_boxed_str()),
                path: e.path,
                files: e.files.into_iter().map(|f| LibFile { id: f.id, name: f.name, size_gb: f.size_gb, hash_state: Box::leak(f.hash_state.into_boxed_str()), kind: Box::leak(f.kind.into_boxed_str()) }).collect(),
                size_gb: e.size_gb,
                added_ms: e.added_ms,
            })
            .collect();
        #[derive(Deserialize)]
        struct SeedInstance {
            #[serde(default = "default_state")]
            state: String,
            #[serde(default)]
            repo: String,
            #[serde(default)]
            name: String,
            #[serde(default)]
            file: String,
            #[serde(default)]
            engine: String,
            #[serde(default)]
            port: u16,
            #[serde(default)]
            pid: u32,
            #[serde(default)]
            vram_mb: u32,
            #[serde(default)]
            ram_mb: u32,
            #[serde(default)]
            ctx: u32,
            #[serde(default)]
            started_ms: u64,
            #[serde(default)]
            tok_s_hint: f64,
            #[serde(default)]
            message: Value,
            #[serde(default)]
            runtime_warning: Option<Value>,
        }
        fn default_state() -> String { "stopped".into() }
        let instance: Instance = std::fs::read_to_string(dir.join("instance.json"))
            .ok()
            .and_then(|s| serde_json::from_str::<SeedInstance>(&s).ok())
            .map(|i| Instance {
                state: Box::leak(i.state.into_boxed_str()),
                repo: i.repo,
                name: i.name,
                file: i.file,
                engine: i.engine,
                port: i.port,
                pid: i.pid,
                vram_mb: i.vram_mb,
                ram_mb: i.ram_mb,
                ctx: i.ctx,
                started_ms: i.started_ms,
                tok_s_hint: i.tok_s_hint,
                message: i.message,
                runtime_warning: i.runtime_warning,
            })
            .unwrap_or_else(Instance::stopped);
        Mock {
            inner: Mutex::new(Inner {
                settings,
                settings_path,
                library,
                instance,
                engines_installed: HashSet::new(),
                scan_dirs: Vec::new(),
                found: Vec::new(),
                plans: HashMap::new(),
                tasks: HashMap::new(),
                runs: HashMap::new(),
                logs: VecDeque::new(),
                chat_cancel: HashSet::new(),
                seq: 0,
                requests: 0,
                gateway_error: None,
                fail_used: HashSet::new(),
                update: None,
            }),
        }
    }

    pub fn hw(&self) -> Hw {
        Hw { vram_gb: 16.0, ram_free_gb: 21.4 }
    }

    pub fn next_id(&self, prefix: &str) -> String {
        let mut g = self.inner.lock().unwrap();
        g.seq += 1;
        format!("{prefix}-{}", g.seq)
    }

    pub fn log(&self, app: &AppHandle, level: &'static str, source: &'static str, text: impl Into<String>) {
        let line = LogLine { ts_ms: now_ms(), level, source, text: text.into() };
        {
            let mut g = self.inner.lock().unwrap();
            g.logs.push_back(line.clone());
            while g.logs.len() > 500 {
                g.logs.pop_front();
            }
        }
        let _ = app.emit("log://line", &line);
    }

    pub fn fail_mode(&self) -> String {
        self.inner.lock().unwrap().settings["mock_fail"].as_str().unwrap_or("").to_string()
    }

    /// True the first time a given failure is asked for, so a retry succeeds.
    pub fn fail_once(&self, key: &str) -> bool {
        let mut g = self.inner.lock().unwrap();
        g.fail_used.insert(key.to_string())
    }

    pub fn save_settings(&self) {
        let g = self.inner.lock().unwrap();
        if let Some(dir) = g.settings_path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&g.settings_path, serde_json::to_string_pretty(&g.settings).unwrap_or_default());
    }

    pub fn emit_instance(&self, app: &AppHandle) {
        let inst = self.inner.lock().unwrap().instance.clone();
        let _ = app.emit("instance://state", &inst);
        let tip = match inst.state {
            "running" => crate::i18n::tr("tray.running", &[("name", json!(inst.name))]),
            "starting" => crate::i18n::tr("tray.starting", &[]),
            _ => crate::i18n::tr("tray.idle", &[]),
        };
        crate::set_tray(app, inst.state == "running", &tip);
    }
}

#[cfg(test)]
mod tests {
    use super::{library_free_gb, plan_free_gb, volumes};
    use std::path::Path;

    /// #289's observation, on the demo backend: a plan for a folder on a disk the demo cannot find used to answer
    /// `100.0` GB free, so the plan looked like it had space and the prepare page showed a figure nobody measured. The
    /// real rule (`real::hw::free_bytes_for`) answers `null` there: a disk that is not there is unknown, not 100 GB.
    #[test]
    fn a_folder_on_a_disk_that_is_not_there_is_unknown_never_a_hundred_gb() {
        let Some(letter) = ('C'..='Z').find(|c| !volumes().iter().any(|v| v["mount"].as_str().and_then(|m| m.chars().next()) == Some(*c))) else {
            return; // every letter this demo could list exists here: nothing to pin on this machine
        };
        let root = format!("{}:\\Plinth", letter);
        assert_eq!(library_free_gb(&root), None, "a disk that is not there has no free space to report: {root}");
        assert_eq!(plan_free_gb(&root, ""), None, "and the plan for it is unknown, not a made-up 100.0 GB");
    }

    /// The real rule reads the folder where it actually is (the nearest parent that exists), not the disk by its
    /// first letter alone: the plan's figure is that folder's own reading, one reading, not a second guess.
    #[test]
    fn the_free_space_a_plan_reports_is_the_folders_own_reading() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("Plinth").to_string_lossy().into_owned();
        let got = library_free_gb(&root).expect("an existing parent is measured, so the plan has a figure");
        let want = plinth_runtime::library::free_bytes_at(Path::new(&root)).expect("the same reading") as f64 / 1e9;
        // Free space moves while other work runs: the two are the same reading within 1%, or 64 MB.
        assert!((got - want).abs() <= (want / 100.0).max(0.0625), "one folder, one answer: {got} vs {want}");
        assert!(got > 0.0, "measured, not a made-up zero: {got}");
    }

    /// The demo's own simulated failure is a fixture, not a measurement: the Logs page's "space" still leaves 2 GB free
    /// so a low-disk plan can be walked on a machine that has room. The fix must not replace it with the real reading.
    #[test]
    fn the_demos_space_failure_fixture_keeps_its_two_gb() {
        assert_eq!(plan_free_gb("Z:\\Plinth", "space"), Some(2.0), "the demo's failure fixture sets its own figure");
    }

    /// #289's next question, on the demo's start: the real start refuses a run whose folder is gone
    /// (`plan_root_gone`), and the demo used to walk the same plan to "done" on a disk that is not there. The demo writes
    /// no files, so it asks the question its simulated disks can answer — is the disk that holds the folder there — never
    /// `is_dir` alone (the real backend makes the proposal folder when the location is chosen, and the demo does not), and
    /// never free space (an unknown figure is not a refusal, #289).
    #[test]
    fn a_demo_start_refuses_a_folder_whose_disk_is_not_there_and_keeps_the_usable_paths() {
        use super::root_usable;
        let Some(letter) = ('C'..='Z').find(|c| !Path::new(&format!("{c}:\\")).exists()) else {
            return; // every letter this demo could name exists here: nothing to pin on this machine
        };
        let missing = format!("{letter}:\\Plinth");
        assert!(!root_usable(&missing), "a disk that is not there cannot start a run: {missing}");
        let d = tempfile::tempdir().unwrap();
        let made = d.path().join("Plinth");
        std::fs::create_dir_all(&made).unwrap();
        assert!(root_usable(&made.to_string_lossy()), "an existing folder starts: {}", made.display());
        let not_made = d.path().join("not-made-yet").join("Plinth");
        assert!(root_usable(&not_made.to_string_lossy()), "a folder on a disk that is there starts before it is made: {}", not_made.display());
        assert!(plan_free_gb(&not_made.to_string_lossy(), "").is_some(), "...and its space is a reading, not a refusal");
        // The location list's own proposals are usable made or not: the real backend makes them at the choice.
        for v in volumes() {
            if let Some(library) = v["library"].as_str() {
                assert!(root_usable(library), "the proposal on {} starts: {v}", v["mount"]);
            }
        }
    }

    /// #289: a demo volume names the folder Plinth proposes on it and that folder's own free space, the two fields the
    /// real profile sends (`real::hw::profile_json`). The prepare page's location list reads them, so a demo volume
    /// without them offered no option there.
    #[test]
    fn every_demo_volume_names_the_folder_it_proposes_with_that_folders_own_free_space() {
        let vols = volumes();
        if vols.is_empty() {
            return; // the demo lists Windows drive letters: on another system there is no volume to pin
        }
        for v in &vols {
            let mount = v["mount"].as_str().expect("a mount point");
            let library = v["library"].as_str().expect("the proposed folder (#289)");
            assert_eq!(Path::new(library), Path::new(mount).join("Plinth"), "the name is joined to the mount: {v}");
            let free = v["library_free_gb"].as_f64().expect("the folder's own figure");
            assert!(free > 0.0, "measured, not a made-up zero: {v}");
            // The proposal sits on this disk, made or not, so its figure and the disk's are one reading. Free space
            // moves while other work runs: the two are compared with a tolerance (1%, or 64 MB), not for equality.
            let disk = v["free_gb"].as_f64().unwrap();
            assert!((free - disk).abs() <= (disk / 100.0).max(0.0625), "one folder, one answer: {free} vs {disk} ({v})");
        }
    }
}
