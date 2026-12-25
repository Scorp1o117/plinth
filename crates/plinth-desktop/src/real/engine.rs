//! plinth-engines in the app: engine builds, the engine host (gateway + supervisor), start and stop of the one resident
//! instance, and the watcher that tells the UI when it died.

use super::{
    errors::{self, ui, UiErr, GO_MODELS, GO_PARAMS, GO_PREPARE, GO_WORKSPACE, OPEN_SETTINGS},
    hw::engine_facts,
    qeng,
    state::{now_ms, App, FallbackOffer, Instance, Owner, Slot},
};
use plinth_engines::{
    adapter::{EngineAdapter, Progress, ProgressEvent},
    modelmeta::{resolve_draft_with, resolve_launch, resolve_model_file, MmprojSetting, ModelStore},
    download::RuntimeDownloader,
    host::{AdoptedRun, EngineHost},
    llama_cpp::{catalog as lcat, LlamaCppAdapter},
    supervisor::{EngineEvent, InstanceState, StartOptions},
    update::SmokeStep, Backend, BuildRef, ConversationCache, EngineId, FoundBuild, HardwareFacts, InstalledBuild, LaunchOptions, Library as EngLibrary, MmprojChoice, ModelFiles, PresetId, Tuning,
};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tauri::{AppHandle, Emitter};

pub(super) mod basalt_approved;
pub(super) mod last_good;
mod llama_builds;
pub(super) mod workbench;

/// Folders where an existing llama.cpp build may already live (read-only scan; a build found there is hardlinked, never moved).
pub fn scan_dirs(app: &App, include_saved: bool) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = vec![];
    if let Some(s) = std::env::var_os("PLINTH_ENGINE_SCAN") {
        v.extend(std::env::split_paths(&s));
    }
    if include_saved {
        if let Some(a) = app.ui.lock().unwrap().get("engine_scan").and_then(|a| a.as_array()) {
            v.extend(a.iter().filter_map(|x| x.as_str()).map(PathBuf::from));
        }
    }
    v
}

pub fn adapter(app: &App, root: &Path) -> LlamaCppAdapter {
    scan_adapter(app, root, false)
}

fn scan_adapter(app: &App, root: &Path, include_saved: bool) -> LlamaCppAdapter {
    let settings = app.settings();
    // First installs must use the same explicit proxy and per-source time limits as updates.
    let config = plinth_engines::download::engine_asset_config_with_proxy(settings.proxy.as_deref());
    let dl = RuntimeDownloader::with_config(root, config).expect("RuntimeDownloader::with_config is infallible");
    let mut a = LlamaCppAdapter::new(EngLibrary::new(root), Arc::new(dl)).with_mirrors(plinth_engines::mirrors::EngineMirrors::of_settings(&settings));
    for d in scan_dirs(app, include_saved) {
        a = a.with_scan_dir(d, "a folder you specified");
    }
    a
}

struct Fwd<F: Fn(ProgressEvent) + Send + Sync>(F);
impl<F: Fn(ProgressEvent) + Send + Sync> Progress for Fwd<F> {
    fn event(&self, ev: ProgressEvent) {
        (self.0)(ev)
    }
}

pub struct BuildInfo {
    pub installed: bool,
    pub found_existing: Option<String>,
    pub label: String,
    pub size_mb: u64,
}

/// What `ensure_build` would do, without doing it.
pub fn build_info(app: &App, root: &Path, facts: &HardwareFacts) -> BuildInfo {
    let a = adapter(app, root);
    let want = a.recommend_build(facts);
    let priority = |backend| (want.as_ref().is_some_and(|b| b.backend == backend), Backend::rank(backend));
    // A build the person already has is used even when the catalog would not install it for this card (the CUDA 12.4 build on an
    // RTX 50 runs through the driver's JIT; the plan warns), so the app never replaces a working build or refuses the start for it.
    let usable = |backend| plinth_engines::install::usable_build(EngineId::LlamaCpp, facts, backend);
    if let Some(b) = preferred_llama(&a, root, facts) {
        return BuildInfo { installed: true, found_existing: None, label: format!("llama.cpp {} · {}", b.build.version, b.build.backend.label()), size_mb: 0 };
    }
    if let Some(f) = a.discover_existing().into_iter().filter(|f| usable(f.backend)).max_by_key(|f| (priority(f.backend), f.version == lcat::RELEASE)) {
        return BuildInfo { installed: false, found_existing: Some(f.root.to_string_lossy().into_owned()), label: format!("llama.cpp {} · {}", f.version, f.backend.label()), size_mb: 0 };
    }
    match want {
        Some(b) => {
            let mb = lcat::assets(b.backend).iter().map(|x| x.size).sum::<u64>() / 1_000_000;
            BuildInfo { installed: false, found_existing: None, label: format!("llama.cpp {} · {}", b.version, b.backend.label()), size_mb: mb }
        }
        None => BuildInfo { installed: false, found_existing: None, label: "llama.cpp".into(), size_mb: 0 },
    }
}

fn preferred_llama(a: &LlamaCppAdapter, root: &Path, facts: &HardwareFacts) -> Option<InstalledBuild> {
    let active = plinth_engines::active::read(&EngLibrary::new(root), EngineId::LlamaCpp);
    let wanted = a.recommend_build(facts);
    a.installed().into_iter().filter(|b| plinth_engines::install::usable_build(EngineId::LlamaCpp, facts, b.build.backend))
        .max_by_key(|b| (
            active.as_ref().is_some_and(|p| p.active == plinth_engines::active::dir_name(b)),
            wanted.as_ref().is_some_and(|w| w.backend == b.build.backend), Backend::rank(b.build.backend),
        ))
}

fn internal(detail: String) -> UiErr {
    UiErr::of(Coded::new(Code::InternalError).with("detail", detail))
}

fn internal_plain(detail: String) -> UiErr {
    UiErr::new(Coded::new(Code::InternalError).with("detail", detail), &[])
}

/// Make sure a llama.cpp build is in the library: already there, hardlinked from an existing one, or downloaded (pinned, hash-checked).
pub async fn ensure_build(app: &Arc<App>, handle: &AppHandle, root: &Path, on_progress: impl Fn(ProgressEvent) + Send + Sync + 'static) -> Result<InstalledBuild, UiErr> {
    acquire_build(app, handle, root, true, on_progress).await
}

async fn acquire_build(app: &Arc<App>, handle: &AppHandle, root: &Path, allow_download: bool, on_progress: impl Fn(ProgressEvent) + Send + Sync + 'static) -> Result<InstalledBuild, UiErr> {
    let facts = engine_facts(&*app.hardware().await);
    let (app2, h2) = (app.clone(), handle.clone());
    let root2 = root.to_path_buf();
    let res = tokio::task::spawn_blocking(move || -> Result<(InstalledBuild, &'static str), plinth_engines::Error> {
        let a = adapter(&app2, &root2);
        let sink = Fwd(on_progress);
        let want = a.recommend_build(&facts);
        let priority = |backend| (want.as_ref().is_some_and(|b| b.backend == backend), Backend::rank(backend));
        // The same rule as `build_info`: a build that is already here and runs (also through the JIT) is used, not replaced.
        let usable = |backend| plinth_engines::install::usable_build(EngineId::LlamaCpp, &facts, backend);
        if let Some(b) = preferred_llama(&a, &root2, &facts) {
            return Ok((b, "installed"));
        }
        let found = a.discover_existing();
        if let Some(f) = found.into_iter().filter(|f| usable(f.backend)).max_by_key(|f| (priority(f.backend), f.version == lcat::RELEASE)) {
            app2.log(&h2, "info", "engines", format!("Found llama.cpp {} on this computer ({}). Hard-linking it instead of downloading", f.version, f.root.display()));
            return a.import(&f, &sink).map(|b| (b, "linked"));
        }
        // Decide here, after the last scan. A previously discovered folder may have disappeared.
        if !allow_download {
            return Err(plinth_engines::Error::NoBuild { engine: "llama.cpp".into() });
        }
        let want: BuildRef = want.ok_or_else(|| plinth_engines::Error::Unsupported("no llama.cpp build is available for this computer".into()))?;
        app2.log(&h2, "info", "engines", format!("Downloading llama.cpp {} ({}) to {}", want.version, want.backend.label(), root2.display()));
        a.install(&want, &sink).map(|b| (b, "downloaded"))
    })
    .await
    .map_err(|e| internal(e.to_string()))?;
    match res {
        Ok((b, how)) => {
            app.log(handle, "info", "engines", format!("Engine ready ({how}): llama.cpp {} · {} · {}", b.build.version, b.build.backend.label(), b.server_exe.display()));
            Ok(b)
        }
        Err(plinth_engines::Error::NoBuild { engine }) if !allow_download => Err(ui(Code::QengNotInstalled, &[("engine", json!(engine))], &[GO_PREPARE])),
        Err(e) => {
            let u = errors::from_engines(&e);
            app.log(handle, "error", "engines", format!("The engine could not be prepared: {e}"));
            Err(u)
        }
    }
}

/// The engine host for `root`, created on first use around the gateway that started with the app.
/// A new host gets its own pump for the supervisor's push events.
pub async fn ensure_host(app: &Arc<App>, handle: &AppHandle, root: &Path) -> Result<Arc<EngineHost>, UiErr> {
    ensure_host_inner(app, Some(handle), root).await
}

/// The host lookup/creation with an optional Tauri handle: commands pass `Some`, a library test
/// that already installed the host passes `None` and never creates a new host without a handle.
pub(super) async fn ensure_host_inner(app: &Arc<App>, handle: Option<&AppHandle>, root: &Path) -> Result<Arc<EngineHost>, UiErr> {
    let mut g = app.slot.lock().await;
    match std::mem::replace(&mut *g, Slot::Empty) {
        Slot::Pending(gw) => {
            let Some(handle) = handle else {
                *g = Slot::Pending(gw);
                return Err(UiErr::new(Coded::new(Code::InternalState), &[]));
            };
            let h = Arc::new(EngineHost::new(EngLibrary::new(root), gw));
            on_new_host(app, handle, &h);
            *g = Slot::Host(h.clone());
            Ok(h)
        }
        Slot::Host(h) => {
            if same_host_root(h.library.root(), root) {
                *g = Slot::Host(h.clone());
                return Ok(h);
            }
            if h.supervisor.status().await.is_some() {
                *g = Slot::Host(h);
                return Err(UiErr::new(Coded::new(Code::LibMoveBlockedRunning), &[GO_WORKSPACE]));
            }
            // The 0.1.9 instances own child processes and ports too (docs/instances-v1.md section 2.3): a library change
            // waits for every one of them to be stopped, so a running instance is never taken away from its model files.
            if super::instances::busy(app).await {
                *g = Slot::Host(h);
                return Err(UiErr::new(Coded::new(Code::LibMoveBlockedRunning), &[GO_WORKSPACE]));
            }
            let Some(handle) = handle else {
                *g = Slot::Host(h);
                return Err(UiErr::new(Coded::new(Code::InternalState), &[]));
            };
            match Arc::try_unwrap(h) {
                Ok(old) => {
                    old.metrics.shutdown();
                    let EngineHost { gateway, .. } = old;
                    let h = Arc::new(EngineHost::new(EngLibrary::new(root), gateway));
                    on_new_host(app, handle, &h);
                    *g = Slot::Host(h.clone());
                    Ok(h)
                }
                Err(h) => {
                    *g = Slot::Host(h);
                    Err(UiErr::new(Coded::new(Code::LibMoveBlockedBusy), &[]))
                }
            }
        }
        Slot::Failed => {
            *g = Slot::Failed;
            let why = app.gateway_error.lock().unwrap().clone().unwrap_or_else(|| Coded::new(Code::GatewayOpenFailed).with("detail", ""));
            Err(UiErr::new(why, &[OPEN_SETTINGS]))
        }
        Slot::Empty => Err(UiErr::new(Coded::new(Code::InternalState), &[])),
    }
}
/// What every new engine host gets: the pump for supervisor events, the pump that forwards metrics to the webview, and the
/// management API (load, switch, stop; the gateway lets other devices use it only when remote management is on).
fn on_new_host(app: &Arc<App>, handle: &AppHandle, h: &Arc<EngineHost>) {
    spawn_event_pump(app.clone(), handle.clone(), h.events());
    super::monitor::spawn_pump(app.clone(), handle.clone(), h.metrics.subscribe(), h.running_watch());
    let factory = management_factory(app.clone(), h.library.root().to_path_buf());
    let manager = plinth_engines::manage::HostManager::attach(h, factory);
    // The 0.1.9 instance host (docs/instances-v1.md sections 2.3, 4.6 and 6.3) comes with the engine host of this
    // library: the definitions under `<library>/instances`, the eager 0.1.x migration (once, idempotently, `default`
    // only when no instance exists) and the registry the instances screen drives. The `HostManager` above is the
    // launcher a start goes through. The gateway routes `/v1` by instance only when this host's switch says so
    // (`instances::host_instance_routing`, off in this release), so the 0.1.7 workspace flow is untouched.
    let inst = super::instances::bind(app, h, manager, &super::settings::data_dir());
    let (level, text) = inst.migration.log_line();
    app.log(handle, level, "instances", text);
    if let Some(refused) = &inst.refused {
        app.log(handle, "warn", "instances", format!("Instances: the library is another Plinth process's gateway ({}); this app keeps the single-model flow and lists the definitions only", refused.english()));
    }
    app.log(
        handle,
        "info",
        "instances",
        if inst.routing {
            format!("Instances: {} definition(s) in {}; the unified API routes /v1 by instance", inst.store.aliases().len(), inst.store.dir().display())
        } else {
            format!("Instances: {} definition(s) in {}; the unified API keeps the single-model flow (the instances screen comes next)", inst.store.aliases().len(), inst.store.dir().display())
        },
    );
}

/// The factory the management API and auto-load build adapters through: every engine, built the way a person's own
/// start builds it (llama.cpp with the app's scan folders, the three Strata-family engines through `qeng::make` with
/// the settings downloader). Split out of [`on_new_host`] so a test can ask it for each engine without a host.
fn management_factory(app: Arc<App>, root: PathBuf) -> plinth_engines::manage::AdapterFactory {
    let weak = Arc::downgrade(&app);
    Arc::new(move |id| {
        let app = weak.upgrade().ok_or_else(|| plinth_engines::Error::Unsupported("Plinth is shutting down".into()))?;
        Ok(match id {
            plinth_engines::EngineId::LlamaCpp => Arc::new(adapter(&app, &root)) as Arc<dyn EngineAdapter>,
            other => qeng::make(&app, &root, other).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?,
        })
    })
}

pub(super) fn proc_mem_mb(pid: u32) -> u32 {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        plinth_runtime::dialogs::no_system_error_dialogs();
        let out = std::process::Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"]).creation_flags(0x0800_0000).output();
        if let Ok(o) = out {
            let s = String::from_utf8_lossy(&o.stdout);
            if let Some(last) = s.lines().next().and_then(|l| l.rsplit("\",\"").next()) {
                let digits: String = last.chars().filter(|c| c.is_ascii_digit()).collect();
                if let Ok(kb) = digits.parse::<u64>() {
                    return (kb / 1024) as u32;
                }
            }
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        // Linux: resident pages from `/proc/<pid>/statm`.
        let statm = std::fs::read_to_string(format!("/proc/{pid}/statm"));
        if let Ok(text) = statm {
            if let Some(pages) = text.split_whitespace().nth(1).and_then(|s| s.parse::<u64>().ok()) {
                let page = unsafe {
                    unsafe extern "C" {
                        fn sysconf(name: i32) -> i64;
                    }
                    let v = unsafe { sysconf(30) };
                    if v > 0 { v as u64 } else { 4096 }
                };
                return ((pages * page) / (1024 * 1024)) as u32;
            }
        }
    }
    let _ = pid;
    0
}

pub(crate) fn set_instance(app: &Arc<App>, handle: &AppHandle, f: impl FnOnce(&mut Instance)) {
    set_instance_opt(app, Some(handle), f);
}

/// The same page mutation with an optional handle: commands emit to the window; a backend test
/// that has no Tauri window still updates the same page state and verifies it.
pub(super) fn set_instance_opt(app: &Arc<App>, handle: Option<&AppHandle>, f: impl FnOnce(&mut Instance)) {
    {
        let mut g = app.instance.lock().unwrap();
        f(&mut g);
        // The UI owns the operation. A stopped page is free, and a new Host publication can succeed a finished UI error.
        g.owner = if g.state == "stopped" { Owner::None } else { Owner::Ui };
    }
    if let Some(handle) = handle {
        app.emit_instance(handle);
    }
}

/// The options the Parameters screen saved for this file (the `preset` value it sends), or the sentence that refuses
/// them. The extra arguments are the person's own argv list (issue #74), checked for shape here; which engine takes
/// them is decided at the start, because this mapping does not know the engine.
fn preset_options(preset: &Value) -> Result<(PresetId, LaunchOptions), String> {
    let (id, mut o) = preset_from(preset);
    o.extra_args = extra_args_from(preset)?;
    Ok((id, o))
}

fn preset_from(preset: &Value) -> (PresetId, LaunchOptions) {
    let id = preset.get("preset").and_then(|v| v.as_str()).and_then(|s| s.parse().ok()).unwrap_or(PresetId::Balanced);
    let mut o = LaunchOptions::default();
    if let Some(c) = preset.get("ctx").and_then(|v| v.as_u64()) {
        o.context = Some(c as u32);
    }
    // Only an explicit partial offload overrides the adapter's own split; 99 (the UI default) means "let the preset decide".
    if let Some(n) = preset.get("ngl").and_then(|v| v.as_u64()).filter(|n| *n < 99) {
        o.gpu_layers = Some(n as u32);
    }
    o.tuning = tuning_from(preset);
    (id, o)
}

/// The free video memory of every graphics card of this PC added up, in MiB, when every card reports it.
fn free_vram_of_all(f: &HardwareFacts) -> Option<u64> {
    let mut total = 0u64;
    for g in &f.gpus {
        total += g.vram_free_mib?;
    }
    (!f.gpus.is_empty()).then_some(total)
}

/// The engine tuning the parameters screen saved for this file. An absent or empty value is Plinth's default, which is why a
/// missing field stays `None` here; the four controls the screen shows are the ones every engine may take (which of them an
/// engine really has is said by [`plinth_engines::types::Tuning::supported`] and the screen disables the others).
fn tuning_from(preset: &Value) -> Tuning {
    let mut t = Tuning::default();
    if let Some(s) = preset.get("kv").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        t.cache_type = s.parse().ok();
    }
    match preset.get("fa") {
        Some(Value::Bool(b)) => t.flash_attn = Some(*b),
        Some(Value::String(s)) if s == "on" => t.flash_attn = Some(true),
        Some(Value::String(s)) if s == "off" => t.flash_attn = Some(false),
        _ => {}
    }
    // the projector's own choice (`--no-mmproj-offload`): on, off, or nothing at all (Plinth's rule), never a number
    match preset.get("projector_on_cpu") {
        Some(Value::Bool(b)) => t.projector_on_cpu = Some(*b),
        Some(Value::String(s)) if s == "on" => t.projector_on_cpu = Some(true),
        Some(Value::String(s)) if s == "off" => t.projector_on_cpu = Some(false),
        _ => {}
    }
    // the Strata GGUF route's two reader choices (issue #377), saved by the same screen when it wrote the older settings presets:
    // mapped experts on/off, and the picture reader on the CPU (empty or "cpu") or the card ("gpu")
    match preset.get("mmap_experts") {
        Some(Value::Bool(b)) => t.mmap_experts = Some(*b),
        Some(Value::String(s)) if s == "on" => t.mmap_experts = Some(true),
        Some(Value::String(s)) if s == "off" => t.mmap_experts = Some(false),
        _ => {}
    }
    match preset.get("vision_gpu") {
        Some(Value::Bool(b)) => t.vision_gpu = Some(*b),
        Some(Value::String(s)) if s == "gpu" || s == "on" => t.vision_gpu = Some(true),
        Some(Value::String(s)) if s == "cpu" || s == "off" => t.vision_gpu = Some(false),
        _ => {}
    }
    let n = |k: &str| preset.get(k).and_then(|v| v.as_u64()).and_then(|x| u32::try_from(x).ok()).filter(|x| *x > 0);
    t.batch = n("batch");
    t.threads = n("threads");
    t.parallel = n("parallel");
    t.ram_keep_gib = n("ram_keep_gib");
    t.prefill = n("prefill");
    // 0 is a real value for these two (leave nothing free / no worker pool), so only an absent or empty control is Plinth's default;
    // the screen sends '' for an empty box.
    let zero = |k: &str| preset.get(k).and_then(|v| v.as_u64()).and_then(|x| u32::try_from(x).ok());
    t.vram_reserve_mib = zero("vram_reserve_mib");
    t.pool_workers = zero("pool_workers");
    // the reader's per-picture image limit: 0 is the engine's own no-limit word there too, so only an absent box is Plinth's default
    t.vision_max_tokens = zero("vision_max_tokens");
    // the conversation cache: a number of MiB (0 is off), or `auto` for the engine to size it from the free RAM itself. The field
    // is a text box so `auto` can be shown as itself; a box holding a number still means that number. Empty is Plinth's default.
    t.conversation_cache_mib = match preset.get("conversation_cache_mib") {
        Some(Value::Number(n)) => n.as_u64().and_then(|x| u32::try_from(x).ok()).map(ConversationCache::Mib),
        Some(Value::String(s)) if s.trim().eq_ignore_ascii_case("auto") => Some(ConversationCache::Auto),
        Some(Value::String(s)) if !s.trim().is_empty() => s.trim().parse::<u32>().ok().map(ConversationCache::Mib),
        _ => None,
    };
    // speculative decoding (issue #135): PolyStrata's own words only. An empty control is Plinth's default, which is auto (the
    // engine uses the model's MTP when it has one); "off" is a real choice and is passed on as such, so only an explicit off
    // makes a start without a drafter
    t.drafting = preset.get("drafting").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).and_then(|s| s.parse().ok());
    // which graphics cards (`auto`, `cpu`, or an array of card numbers): an empty control is `auto`, the field stays unset
    t.devices = match preset.get("devices") {
        Some(Value::Array(a)) => a.iter().map(|v| v.as_u64().and_then(|n| usize::try_from(n).ok())).collect::<Option<Vec<usize>>>().map(plinth_engines::Devices::Cards),
        Some(Value::String(s)) if !s.trim().is_empty() => s.parse().ok(),
        _ => None,
    };
    t
}

/// The extra arguments the Parameters screen saved for this file: a list of strings (one element per argument), each
/// checked by the shape rules, or the sentence that refuses the whole list. A lone string is split the way a person
/// typed it (quotes group one element), so a value saved by hand or by another client still means one thing.
fn extra_args_from(preset: &Value) -> Result<Vec<String>, String> {
    let args = match preset.get("extra_args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().map(String::from).ok_or_else(|| "every extra argument must be text (one element per argument)".to_string()))
            .collect::<Result<Vec<String>, String>>()?,
        Some(Value::String(s)) => plinth_engines::split_extra_args(s)?,
        Some(_) => return Err("the extra arguments must be a list of text (one element per argument)".into()),
    };
    plinth_engines::validate_extra_args(&args)?;
    Ok(args)
}

/// The vision setting a model has saved, as the launch options want it (`None` = use a projector from the folder if there is one).
/// Also read by the chat's capability answer (issue #239), so a picture is refused when the launch really has no projector.
pub(crate) fn mmproj_choice(lib: &EngLibrary, id: &str) -> Option<MmprojChoice> {
    match ModelStore::new(lib).get(id).ok()?.mmproj {
        MmprojSetting::Auto => None,
        MmprojSetting::Off => Some(MmprojChoice::Off),
        MmprojSetting::File { file } => Some(MmprojChoice::File(resolve_model_file(lib, &file).unwrap_or_else(|_| lib.root().join("models").join(&file)))),
    }
}

/// Is there a per-model launch file for this model (issue #219)? A file that exists but cannot be parsed still counts,
/// so the start refuses with its sentence instead of falling back to other options. `resolve_launch` reads and validates it.
fn launch_file_of(id: &str) -> Result<bool, UiErr> {
    let files = plinth_engines::launchfile::LaunchFiles::default_root()
        .map_err(|e| ui(Code::ParamsFileUnwritable, &[("detail", json!(e))], &[GO_PARAMS]))?;
    match files.read(id) {
        Ok(Some(_)) => Ok(true),
        Ok(None) => Ok(false),
        Err(e) => {
            let (code, detail) = plinth_engines::launchfile::coded(e);
            Err(ui(code, &[("detail", json!(detail)), ("path", json!(files.path_for(id).map(|p| p.display().to_string()).unwrap_or_default()))], &[GO_PARAMS]))
        }
    }
}

/// The refusal a start gives when a saved launch profile was named but the model library does not list the file the
/// start resolved (a source an import in place no longer holds, or a file beside it). The saved profile is kept where it
/// is and one model's launch options are never applied to another file; the sentence names the profile and the file and
/// offers the models page, so the file is imported into the library or the model is started from its row.
fn profile_not_in_library(name: &str, file: &Path) -> UiErr {
    ui(Code::ProfileNotInLibrary, &[("profile", json!(name)), ("file", json!(file.display().to_string()))], &[GO_MODELS])
}

fn arg_after(args: &[String], flag: &str) -> Option<String> {
    args.iter().position(|a| a == flag).and_then(|i| args.get(i + 1)).cloned()
}

/// Whether the host still serves an adopted registry publication: its runner owns the live
/// process, port and model locks until the exact adopted identity is stopped and cleared.
async fn active_adopted_run(app: &Arc<App>) -> Option<AdoptedRun> {
    let g = app.slot.lock().await;
    match &*g {
        Slot::Host(h) => h.adopted_run(),
        _ => None,
    }
}

/// A switch from a page showing an error (for example a failed `CleanupStuck` stop) must still
/// stop the adopted run that actually owns the process before a successor may start.
fn stop_before_start(switching: bool, adopted_pending: bool) -> bool {
    switching || adopted_pending
}

/// Start (or switch to) a model. The instance state is pushed to the UI as it changes.
/// Start a model without any new download or conversion that needs confirmation. The optional
/// approval holds the start to the content recorded by a specialist engine's prepare plan.
#[allow(clippy::too_many_arguments)]
pub async fn start_instance_approved(app: &Arc<App>, handle: &AppHandle, repo: &str, file: &str, engine: &str, preset: Value, profile: Option<String>, approved: Option<plinth_engines::types::InputIdentity>, revision: Option<&str>, library_id: Option<&str>) -> Result<(), UiErr> {
    // Every model start/switch shares the single switch gate; the body below assumes it is held.
    let _gate = app.switch_gate.lock().await;
    start_resolved_locked(app, handle, repo, file, engine, preset, profile, approved, revision, library_id, false, None, None).await
}

/// [`start_instance_approved`] with the explicit build chosen on Prepare (or none for the active build).
#[allow(clippy::too_many_arguments)]
pub async fn start_instance_approved_with_build(app: &Arc<App>, handle: &AppHandle, repo: &str, file: &str, engine: &str, preset: Value, profile: Option<String>, approved: Option<plinth_engines::types::InputIdentity>, revision: Option<&str>, library_id: Option<&str>, build: Option<&plinth_engines::types::BuildRef>) -> Result<(), UiErr> {
    let _gate = app.switch_gate.lock().await;
    start_resolved_locked(app, handle, repo, file, engine, preset, profile, approved, revision, library_id, false, None, build).await
}

/// [`start_instance_approved`] held to the exact shard paths, sizes and SHA-256 digests an
/// approved Prepare plan recorded for a plain llama.cpp row. A changed first/renamed-canonical
/// copy or later shard refuses with `plan_input_changed` before any healthy backend is stopped.
#[allow(clippy::too_many_arguments)]
pub async fn start_instance_approved_checked(app: &Arc<App>, handle: &AppHandle, repo: &str, file: &str, engine: &str, preset: Value, profile: Option<String>, approved: Option<plinth_engines::types::InputIdentity>, revision: Option<&str>, library_id: Option<&str>, approved_shards: Option<&[Value]>) -> Result<(), UiErr> {
    let _gate = app.switch_gate.lock().await;
    start_resolved_locked(app, handle, repo, file, engine, preset, profile, approved, revision, library_id, false, approved_shards, None).await
}

fn parse_approved_shards(approved: &[Value]) -> Option<Vec<plinth_engines::types::ApprovedShard>> {
    if approved.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(approved.len());
    for want in approved {
        let want_path = want["path"].as_str().filter(|s| !s.is_empty())?;
        let want_size = want["size"].as_u64()?;
        let want_sha = want["sha256"].as_str().filter(|s| !s.is_empty())?;
        out.push(plinth_engines::types::ApprovedShard { path: PathBuf::from(want_path), size: want_size, sha256: want_sha.to_string() });
    }
    Some(out)
}

/// The library row id the instance records for a resolved start file. resolve_choice has already validated the supplied
/// id. A co-located first shard can be opened through a hardlink or a manifest-matched copy outside the row, and a
/// mixed split's verified source alias may carry a downloader-renamed basename; keep the selected split row's id
/// instead of guessing from the physical alias. Do not retain a companion id when the resolver redirected it to a
/// different file.
pub(super) fn launch_model_id(root: &Path, path: &Path, revision: Option<&str>, library_id: Option<&str>) -> Option<String> {
    let split_id = library_id.map(str::trim).filter(|id| {
        if revision.is_some() { return false; }
        let Some(row_file) = id.rsplit('/').next() else { return false };
        let Some(want) = plinth_core::shard::parse_shard_name(row_file) else { return false };
        if want.index != 1 || want.total <= 1 { return false; }
        let Some(actual) = path.file_name().and_then(|n| n.to_str()).and_then(plinth_core::shard::parse_shard_name) else { return false };
        actual.index == 1 && actual.total == want.total && actual.base == want.base
    });
    split_id.map(str::to_owned)
        .or_else(|| super::hub::split_model_path(root, path).map(|t| t.2))
        .or_else(|| plinth_engines::manage::model_id_of_file(&EngLibrary::new(root), path))
}

#[allow(clippy::too_many_arguments)]
async fn start_resolved_locked(app: &Arc<App>, handle: &AppHandle, repo: &str, file: &str, engine: &str, preset: Value, profile: Option<String>, approved: Option<plinth_engines::types::InputIdentity>, revision: Option<&str>, library_id: Option<&str>, switching: bool, approved_shards: Option<&[Value]>, build: Option<&plinth_engines::types::BuildRef>) -> Result<(), UiErr> {
    let adopted_pending = active_adopted_run(app).await.is_some();
    let stop_first = stop_before_start(switching, adopted_pending);
    let fail_with = |u: UiErr, offer: Option<FallbackOffer>| -> UiErr {
        let u = super::launch_check::redacted(u);
        app.log(handle, "error", "engines", format!("Start failed: {}", u.english()));
        super::notify::send_coded(app, handle, "error", "model_failed", &u.coded);
        // During switch validation the old resident still owns the status and port. A refusal
        // raised before the host operation lock stops that resident also keeps its page state.
        let still_serving = app.slot.try_lock().ok().is_some_and(|g| match &*g {
            Slot::Host(h) => h.running().is_some() || h.adopted_run().is_some(),
            _ => false,
        });
        if (switching || still_serving) && app.instance.lock().unwrap().state == "running" {
            return u;
        }
        let c = u.coded.clone();
        set_instance(app, handle, |i| {
            i.state = "error";
            i.message = Some(c);
            i.fallback = offer;
        });
        u
    };
    let fail = |u: UiErr| fail_with(u, None);
    let parsed_shards = match approved_shards {
        Some(shards) => Some(parse_approved_shards(shards).ok_or_else(|| fail(ui(Code::PlanInputChanged, &[("model", json!(repo))], &[errors::REPREPARE_RETRY])))?),
        None => None,
    };
    let pack_engine = super::native_hub::engine(file);
    if let Some(id) = pack_engine.filter(|id| !engine.is_empty() && engine != id.as_str()) {
        return Err(fail(super::native_hub::wrong_engine(file, id)));
    }
    let engine = pack_engine.map(|id| id.as_str()).unwrap_or(engine);
    let q4 = qeng::engine_id(engine).filter(|i| qeng::Q4.contains(i));
    if !engine.is_empty() && engine != "llama_cpp" && q4.is_none() {
        return Err(fail(ui(Code::EngineUnknown, &[("engine", json!(engine))], &[GO_WORKSPACE])));
    }
    // Nothing here refuses a start on a RAM figure: PolyStrata's 11.5 GB table is mapped and pageable, and the engine
    // decides whether it runs (audit row 22). The plan and the engine list show the figure as a label.
    let root = app.library_root().await;
    // The exact row the selection names, when it carries one: a row that is gone refuses the start, and no other folder is
    // substituted for it (no `main`, no first folder, no download).
    let (root2, repo2, file2, rev2, id2) = (root.clone(), repo.to_string(), file.to_string(), revision.map(str::to_string), library_id.map(str::to_string));
    let allow_missing_last = q4 == Some(EngineId::Strata);
    let (repo, path) = tokio::task::spawn_blocking(move || {
        if allow_missing_last {
            super::library::resolve_choice_allowing_missing_last(&root2, &repo2, rev2.as_deref(), &file2, id2.as_deref())
        } else {
            super::library::resolve_choice(&root2, &repo2, rev2.as_deref(), &file2, id2.as_deref())
        }
    })
    .await
    .map_err(|e| fail(ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[errors::OPEN_LOGS])))?;
    let repo = repo.as_str();
    let name = repo.rsplit('/').next().unwrap_or(repo).trim_end_matches("-GGUF").to_string();
    let Some(path) = path else {
        return Err(fail(ui(Code::ModelFilesMissing, &[("path", json!(root.display().to_string())), ("repo", json!(repo))], &[GO_PREPARE])));
    };
    // A referenced import stays on its source volume. Its library id comes from the import sidecar. The instance carries
    // the exact row it loaded, so the page never has to guess it from repo/file/revision (two folders can hold both).
    let model_id = launch_model_id(&root, &path, revision, library_id);
    let eng_label = q4.map(qeng::label).unwrap_or("llama.cpp");
    let eng_id = q4.map(|i| i.as_str()).unwrap_or("llama_cpp");
    if let Some(want) = build {
        let check_lib = EngLibrary::new(&root);
        if plinth_engines::engine_build::selected_build(&check_lib, q4.unwrap_or(EngineId::LlamaCpp), Some(want)).is_none() {
            return Err(fail(ui(Code::NoBuild, &[("engine", json!(eng_label))], &[])));
        }
    }
    let show_starting = || set_instance(app, handle, |i| {
        *i = Instance { state: "starting", repo: repo.into(), revision: super::library::loaded_revision(&root, &path), library_id: model_id.clone(), name: name.clone(), file: file.into(), engine: eng_id.into(), build: build.cloned(), message: Some(Coded::new(Code::InstPreparing)), ..Instance::stopped() };
    });
    if !stop_first { show_starting(); }
    // A download can change the selected library while the old host still serves requests.
    // Check its listener in place. Rebind only after validating the new model and options.
    let cross_library = switching && matches!(&*app.slot.lock().await, Slot::Host(h) if h.library.root() != root);
    let host = if cross_library {
        if super::instances::busy(app).await {
            return Err(fail(UiErr::new(Coded::new(Code::LibMoveBlockedRunning), &[GO_WORKSPACE])));
        }
        if let Slot::Host(h) = &*app.slot.lock().await {
            super::launch_check::listener(&h.gateway).map_err(fail)?;
            if Arc::strong_count(h) != 1 {
                return Err(fail(UiErr::new(Coded::new(Code::LibMoveBlockedBusy), &[])));
            }
        }
        None
    } else {
        let host = ensure_host(app, handle, &root).await.map_err(fail)?;
        super::launch_check::listener(&host.gateway).map_err(fail)?;
        Some(host)
    };
    let wanted = profile.as_deref().map(str::trim).filter(|p| !p.is_empty()).map(str::to_string);
    // An explicitly approved Basalt page is held to its complete approved inputs (including the
    // resolved vision choice) before readiness or any engine preparation can turn a drifted
    // approval into a different message or side effect.
    if approved.is_some() && q4 == Some(EngineId::Basalt) {
        let (r2, p2, mid2, a2) = (root.clone(), path.clone(), model_id.clone(), approved.clone());
        tokio::task::spawn_blocking(move || {
            qeng::hold_to_approved_for_start_with_model(&r2, &p2, EngineId::Basalt, None, mid2.as_deref(), a2.as_ref())
        })
        .await
        .map_err(|e| fail(internal_plain(e.to_string())))?
        .map_err(fail)?;
    }
    let (adapter_dyn, llama): (Arc<dyn EngineAdapter>, _) = if let Some(id) = q4 {
        let (a2, r2, p2) = (app.clone(), root.clone(), path.clone());
        let wanted_for_ready = wanted.clone();
        let model_for_ready = model_id.clone();
        let facts = engine_facts(&*app.hardware().await);
        let build = build.cloned();
        let pre = tokio::task::spawn_blocking(move || qeng::ready_or_explain_for_model_with_build(&a2, &r2, id, &p2, model_for_ready.as_deref(), build.as_ref(), &facts, wanted_for_ready.as_deref()).and_then(|w| qeng::make(&a2, &r2, id).map(|a| (w, a))))
            .await
            .map_err(|e| UiErr::new(Coded::new(Code::InternalError).with("detail", e.to_string()), &[]))
            .map_err(fail)?
            .map_err(fail)?;
        for w in &pre.0 {
            app.log(handle, "warn", "engines", w.clone());
        }
        (pre.1, None)
    } else {
        // Direct starts only reuse local builds. Prepare owns downloads and their confirmations.
        acquire_build(app, handle, &root, false, |_| {}).await.map_err(fail)?;
        let (a2, r2) = (app.clone(), root.clone());
        let ad = tokio::task::spawn_blocking(move || adapter(&a2, &r2)).await.map_err(|e| internal_plain(e.to_string())).map_err(fail)?;
        let ad = Arc::new(ad);
        (ad.clone(), Some(ad))
    };
    let lib = EngLibrary::new(&root);
    // Resolve the PLE table the chosen profile / launch file / saved setting will use before the strict model open:
    // for Strata's GGUF route a proven missing last PLE piece opens through that explicit table; other engines keep
    // the strict opener. This is the same resolution the options below use, so prepare/approval/start agree.
    let pre_open_ple = if q4 == Some(EngineId::Strata) {
        match model_id.as_deref() {
            Some(id) => qeng::ple_options_for_profile_with_model(&lib, &root, &path, Some(id), adapter_dyn.side_inputs(), wanted.as_deref())
                .map_err(fail)?
                .ple_gguf,
            None => None,
        }
    } else {
        None
    };
    let p2 = path.clone();
    let ple_open = pre_open_ple.clone();
    let mut model = tokio::task::spawn_blocking(move || -> Result<ModelFiles, UiErr> {
        match q4 {
            Some(engine) => qeng::model_files_for_launch(&p2, engine, ple_open.as_deref()),
            None => ModelFiles::from_gguf(&p2).map_err(|e| errors::from_engines(&e)),
        }
    })
    .await
    .map_err(|e| internal_plain(e.to_string()))
    .map_err(fail)?
    .map_err(fail)?;
    // The model this start loads is the one that was approved, by its content: looked up again by name, it may be another file now.
    if q4.is_some() && approved.is_some() {
        let (r2, p2, ple, mid2, a2, engine_id) = (root.clone(), path.clone(), pre_open_ple.clone(), model_id.clone(), approved.clone(), q4.unwrap_or(EngineId::LlamaCpp));
        tokio::task::spawn_blocking(move || qeng::hold_to_approved_for_start_with_model(&r2, &p2, engine_id, ple.as_deref(), mid2.as_deref(), a2.as_ref()))
            .await
            .map_err(|e| internal_plain(e.to_string()))
            .map_err(fail)?
            .map_err(fail)?;
    }
    let wanted = wanted.as_deref();
    let resolve_options = || -> Result<_, UiErr> {
        // Match last_good::preview even for callers that did not supply the UI default.
        let implicit = if let (Some(id), None) = (model_id.as_deref(), wanted) {
            let has_file = launch_file_of(id).map_err(fail)?;
            let l = resolve_launch(&lib, id, None, false)
                .map_err(|e| fail(ui(Code::ParamsFileInvalid, &[("detail", json!(e.message))], &[GO_PARAMS])))?;
            (has_file || (l.profile.is_some() && l.engine.as_str() == eng_id)).then_some(l)
        } else { None };
        let (preset_id, mut opts, profile_used) = match (model_id.as_deref(), wanted) {
            // A saved launch profile (the model's own folder keeps it): engine, preset and options come from it.
            (Some(id), Some(name)) => {
                let l = resolve_launch(&lib, id, Some(name), false).map_err(|e| fail(ui(Code::ProfileUnusable, &[("detail", json!(e.message))], &[GO_PARAMS])))?;
                if l.engine.as_str() != eng_id {
                    return Err(fail(ui(Code::ProfileEngineMismatch, &[("profile", json!(name)), ("profile_engine", json!(l.engine.label())), ("current_engine", json!(eng_label))], &[GO_WORKSPACE])));
                }
                // A saved draft model is looked up only when this engine reads one: a draft saved for llama.cpp that is gone must not
                // refuse a native engine's start of the same profile.
                let mut o = l.options;
                // the profile's draft, or the MTP draft layer beside the model when drafting is Auto (issue #163)
                o.draft_model = resolve_draft_with(&lib, l.draft.as_deref(), adapter_dyn.side_inputs(), &path, o.tuning.drafting)
                    .map_err(|e| fail(ui(Code::ProfileUnusable, &[("detail", json!(e.message))], &[GO_PARAMS])))?;
                // the chosen PLE table (issue #62), looked up only when this engine reads one
                o.ple_gguf = qeng::ple_for_launch(&lib, &path, id, l.ple.as_deref(), adapter_dyn.side_inputs()).map_err(fail)?;
                // the profile's extra arguments are judged for the engine that starts: a list saved for another engine is
                // refused whole (saying so), never silently stripped to the part this engine takes
                plinth_engines::check_extra_args_for(qeng::engine_id(eng_id).unwrap_or(EngineId::LlamaCpp), qeng::is_strata_native_engine(qeng::engine_id(eng_id).unwrap_or(EngineId::LlamaCpp), &path), &o.extra_args)
                    .map_err(|e| fail(ui(Code::ProfileUnusable, &[("detail", json!(e))], &[GO_PARAMS])))?;
                (l.preset, o, l.profile)
            }
            (None, Some(name)) => return Err(fail(profile_not_in_library(name, &path))),
            // The model's own launch file (issue #219) drives a start with no profile chosen. It is read as it is on disk,
            // and a file that cannot be used refuses the start instead of starting with different options.
            (Some(id), None) if implicit.is_some() => {
                let l = implicit.unwrap();
                if l.engine.as_str() != eng_id {
                    let detail = format!("this model's launch file starts {}; this start uses {eng_label}. Change the engine in Prepare or edit the file.", l.engine.label());
                    return Err(fail(ui(Code::ParamsFileInvalid, &[("detail", json!(detail))], &[GO_PARAMS])));
                }
                let mut o = l.options;
                o.draft_model = resolve_draft_with(&lib, l.draft.as_deref(), adapter_dyn.side_inputs(), &path, o.tuning.drafting)
                    .map_err(|e| fail(ui(Code::ProfileUnusable, &[("detail", json!(e.message))], &[GO_PARAMS])))?;
                o.ple_gguf = qeng::ple_for_launch(&lib, &path, id, l.ple.as_deref(), adapter_dyn.side_inputs()).map_err(fail)?;
                plinth_engines::check_extra_args_for(qeng::engine_id(eng_id).unwrap_or(EngineId::LlamaCpp), qeng::is_strata_native_engine(qeng::engine_id(eng_id).unwrap_or(EngineId::LlamaCpp), &path), &o.extra_args)
                    .map_err(|e| fail(ui(Code::InvalidPreset, &[("detail", json!(e))], &[GO_PARAMS])))?;
                (l.preset, o, l.profile)
            }
            // No profile and no launch file: the options saved for this file in the parameters tab, plus the model's vision setting.
            (id, None) => {
                let (p, mut o) = preset_options(&preset).map_err(|e| fail(ui(Code::InvalidPreset, &[("detail", json!(e))], &[GO_PARAMS])))?;
                if let Some(id) = id {
                    o.mmproj = mmproj_choice(&lib, id);
                    o.ple_gguf = qeng::ple_for_launch(&lib, &path, id, None, adapter_dyn.side_inputs()).map_err(fail)?;
                }
                // Auto (the default) pairs the MTP draft layer next to the model; Off leaves it out (issue #163)
                o.draft_model = resolve_draft_with(&lib, None, adapter_dyn.side_inputs(), &path, o.tuning.drafting)
                    .map_err(|e| fail(ui(Code::ProfileUnusable, &[("detail", json!(e.message))], &[GO_PARAMS])))?;
                // what the engine does not take is refused whole, before anything is stopped or started
                plinth_engines::check_extra_args_for(qeng::engine_id(eng_id).unwrap_or(EngineId::LlamaCpp), qeng::is_strata_native_engine(qeng::engine_id(eng_id).unwrap_or(EngineId::LlamaCpp), &path), &o.extra_args)
                    .map_err(|e| fail(ui(Code::InvalidPreset, &[("detail", json!(e))], &[GO_PARAMS])))?;
                (p, o, None)
            }
        };
        // An explicit Off is the one choice that stops every drafter: the model's own MTP blocks and the paired draft file.
        if opts.tuning.drafting == Some(plinth_engines::Drafting::Off) {
            opts.mtp = false;
        }
        if let Some(want) = build {
            if plinth_engines::engine_build::selected_build(&lib, adapter_dyn.id(), Some(want)).is_none() {
                return Err(fail(ui(Code::NoBuild, &[("engine", json!(eng_label))], &[])));
            }
            opts.build = Some((*want).clone());
        }
        Ok((preset_id, opts, profile_used))
    };
    let initial = resolve_options()?;
    let (preset_id, mut opts, profile_used) = initial.clone();
    if let Some(id) = model_id.as_deref() {
        last_good::apply_once(app, &lib, id, adapter_dyn.id(), preset_id, profile_used.as_deref(), &mut opts).map_err(fail)?;
    }
    if let Some(want) = build {
        opts.build = Some((*want).clone());
    }
    // The actual resolved PLE table (saved choice, profile or launch file) is part of the approval identity: check it now,
    // before an existing model is stopped, and let the host check it again under its locks before the process starts.
    if approved.is_some() && q4 == Some(EngineId::Strata) {
        let (r2, p2, ple, a2) = (root.clone(), path.clone(), opts.ple_gguf.clone(), approved.clone());
        tokio::task::spawn_blocking(move || qeng::hold_to_approved_with_ple(&r2, &p2, ple.as_deref(), a2.as_ref()))
            .await
            .map_err(|e| internal_plain(e.to_string()))
            .map_err(fail)?
            .map_err(fail)?;
    }
    // The desktop tears down its previous instance (possibly in another library) before the
    // host gets control. Check the build selected by the final profile/launch options before
    // that teardown. Keep the pin local to this start, not in the user's saved preferences.
    let checked_opts = if switching && q4 == Some(EngineId::Basalt) {
        let (ad, m, o) = (adapter_dyn.clone(), model.clone(), opts.clone());
        Some(tokio::task::spawn_blocking(move || plinth_engines::basalt::checked_switch_options(ad.as_ref(), &m, o))
            .await.map_err(|e| fail(internal_plain(e.to_string())))?
            .map_err(|e| fail(errors::from_engines(&e)))?)
    } else {
        None
    };
    // A stale restore must fail before stopping the running model. Validate the
    // actual resolved options once, then use that same set for the new start.
    // A same-library start stops the current resident inside the host's operation lock after
    // its approved shards are verified there; only a cross-library switch (which has no host
    // for the new root yet) stops the old host's instance here.
    if stop_first && host.is_none() {
        // Retried by the adopted publication's actual runner identity inside; a failure keeps
        // the publication/page ownership and returns before anything of the successor starts.
        // The active library is checked under the library switch guard so a switch cannot land
        // between approval validation and stopping the healthy current model.
        let library_guard = app.library_switch.lock().await;
        let active_before_stop = app.library_root().await;
        if !same_host_root(&active_before_stop, &root) {
            return Err(fail(ui(Code::InstanceInvalid, &[("detail", json!(format!("the active library changed to {} while {repo} was being prepared for {}; nothing was stopped or started", active_before_stop.display(), root.display())))], &[])));
        }
        stop_instance_locked(app, handle).await?;
        drop(library_guard);
        show_starting();
    }
    let host = match host {
        Some(h) => h,
        None => ensure_host(app, handle, &root).await.map_err(fail)?,
    };
    let facts = tokio::task::spawn_blocking(HardwareFacts::probe_basic).await.unwrap_or_default();
    // A **measurement**, not an estimate: the free video memory of the whole PC before the start and after it, so the difference is
    // what this start (on any number of cards) took. Which cards it will use, and every figure the plan shows, comes from the
    // engine's own effective set (`plinth_engines::GpuPlan`), never from this sum.
    let vram_before = free_vram_of_all(&facts);
    // The engine a failed start offers next: the shared order for this model, one step after the engine being started. The offer is
    // shown, never started: the person picks it (and it is then remembered as their choice). llama.cpp is the last offer.
    let offer = {
        let (a2, r2, f2, m2) = (app.clone(), root.clone(), facts.clone(), model.clone());
        let started = q4.unwrap_or(plinth_engines::EngineId::LlamaCpp);
        tokio::task::spawn_blocking(move || {
            let of = |id: plinth_engines::EngineId| qeng::make(&a2, &r2, id).ok();
            let order = plinth_engines::recommend::engine_order_with(&f2, &m2, &of);
            plinth_engines::recommend::next_after(&order, started).map(|c| FallbackOffer { engine: c.engine.as_str().into(), name: c.engine.label().into(), reason: c.reason.clone() })
        })
        .await
        .ok()
        .flatten()
    };
    app.log(handle, "info", "engines", format!("Starting {} ({}, {}), preset {}", model.name, eng_label, path.display(), preset_id.as_str()));
    let old_serving = host.running().is_some() || host.adopted_run().is_some();
    // Wait for the host operation lock at the documented pause point, take both locks in the
    // established order (operation -> library switch), then revalidate the library row and the
    // actual files the engine will open before the host verifies the approved SHA-256 digests
    // and only then stops the healthy resident. A change while waiting refuses with the old
    // backend, route, process and model lock untouched.
    host.wait_switch_requested().await;
    let op_guard = host.operation().await;
    host.wait_switch_locked().await;
    let library_guard = app.library_switch.lock().await;
    let active_before_stop = app.library_root().await;
    if !same_host_root(&active_before_stop, &root) {
        return Err(fail(ui(Code::InstanceInvalid, &[("detail", json!(format!("the active library changed to {} while {repo} was being prepared for {}; nothing was stopped or started", active_before_stop.display(), root.display())))], &[])));
    }
    if let Some(shards) = parsed_shards.as_ref() {
        if let Some(id) = library_id.map(str::trim).filter(|id| !id.is_empty()) {
            let (r2, repo2, rev2, file2, id2) = (root.clone(), repo.to_string(), revision.map(str::to_string), file.to_string(), id.to_string());
            let fresh = tokio::task::spawn_blocking(move || super::prepare::resolve_confirmed_engine_model(&r2, &repo2, rev2.as_deref(), &file2, &id2))
                .await
                .map_err(|e| internal_plain(e.to_string()))
                .map_err(fail)?;
            match fresh {
                Some(m) => model = m,
                None => return Err(fail(ui(Code::PlanInputChanged, &[("model", json!(repo))], &[errors::REPREPARE_RETRY]))),
            }
        }
        if model.shards.is_empty() || model.shards.len() != shards.len() {
            return Err(fail(ui(Code::PlanInputChanged, &[("model", json!(repo))], &[errors::REPREPARE_RETRY])));
        }
    }
    if !old_serving {
        set_instance(app, handle, |i| i.message = Some(Coded::new(Code::InstLoading)));
    }
    // Only a successfully attached, explicitly routed host owns session routes.
    // PolyStrata rechecks its own approval and requires an already prepared tokenizer.
    let mut adoption = None;
    let route = match (llama, q4) {
        (Some(adapter), None) if approved.is_none() => Some(workbench::Route::Llama(adapter)),
        (None, Some(EngineId::Polystrata)) => Some(workbench::Route::Polystrata(adapter_dyn.clone(), approved.clone())),
        _ => None,
    };
    let routed = if let Some(route) = route {
        match (super::instances::layer(app).ok(), model_id.as_ref()) {
            (Some(layer), Some(id)) if layer.routing && layer.lock.is_some()
                && same_host_root(layer.library.root(), &root) => {
                let req = workbench::Request {
                    route, library: lib.clone(), id: id.clone(), model: model.clone(),
                    opts: opts.clone(), preset: preset_id, profile: profile_used.clone(),
                    hw: facts.clone(), shards: parsed_shards.clone(),
                };
                let outcome = workbench::start(app, req, &host, layer, None, || Ok(resolve_options()? == initial))
                    .await.map_err(|u| fail_with(u, offer.clone()))?;
                if outcome.is_none() && q4 == Some(EngineId::Polystrata) {
                    return Err(fail(ui(Code::InstanceInvalid, &[("detail", json!("could not verify the selected PolyStrata launch"))], &[])));
                }
                outcome
            }
            _ => None,
        }
    } else { None };
    let basalt_report = match (q4, approved.as_ref(), model_id.as_deref()) {
        (Some(EngineId::Basalt), Some(inputs), Some(id)) => {
            let layer = super::instances::layer(app).map_err(fail)?;
            if let Some(refusal) = &layer.refused {
                return Err(fail(UiErr::of(refusal.clone())));
            }
            if layer.routing && layer.lock.is_none() {
                return Err(fail(ui(Code::InstanceInvalid, &[("detail", json!("Basalt gateway ownership changed"))], &[])));
            }
            let Some((report, watch, restart)) = basalt_approved::start(
                &host, &layer, adapter_dyn.clone(), &model, checked_opts.as_ref().unwrap_or(&opts),
                preset_id, profile_used.clone(), &facts, &root, id, inputs, None, &|| false,
            ).await.map_err(|u| fail_with(u, offer.clone()))? else { return Ok(()) };
            adoption = Some((watch, restart));
            Some(report)
        }
        _ => None,
    };
    let rep = if let Some(report) = basalt_report {
        report
    } else {
        match routed {
            Some(workbench::Outcome::Current) => return Ok(()),
            Some(workbench::Outcome::Started(report, watch, restart)) => {
                adoption = Some((watch, restart));
                report
            }
            None => host
            .switch_to_approved_under_operation(adapter_dyn, &model, checked_opts.as_ref().unwrap_or(&opts), preset_id, &facts, &StartOptions::configured(), approved.as_ref(), parsed_shards.as_deref(), &Fwd(|_| {}))
            .await
            .map_err(|e| errors::from_engines(&e))
            .map_err(|u| fail_with(u, offer.clone()))?,
        }
    };
    let guards = (library_guard, op_guard);
    let _publication = if adoption.is_some() { Some(guards) } else { drop(guards); None };
    if let Some(id) = model_id.as_deref() {
        last_good::record(app, &lib, id, &rep, &opts);
    }
    let cmd = rep.spec.command_line();
    app.log(handle, "info", "engines", format!("Command line: {cmd}"));
    for s in &rep.explanation_steps {
        app.log(handle, "info", "engines", s.clone());
    }
    for n in &rep.notes {
        app.log(handle, "info", "engines", n.clone());
    }
    let after = tokio::task::spawn_blocking(HardwareFacts::probe_basic).await.unwrap_or_default();
    let vram_used = match (vram_before, free_vram_of_all(&after)) {
        (Some(b), Some(a)) if b > a => (b - a) as u32,
        _ => 0,
    };
    let pid = rep.status.pid.unwrap_or(0);
    let ram = tokio::task::spawn_blocking(move || proc_mem_mb(pid)).await.unwrap_or(0);
    let ctx = if adoption.is_some() && rep.spec.engine == EngineId::Polystrata {
        plinth_engines::polystrata::bridge::workbench_context(&rep.spec.files).unwrap_or_default()
    } else {
        ["-c", "--max-ctx", "--max-context", "--max_context"].iter().find_map(|f| arg_after(&rep.spec.args, f)).and_then(|c| c.parse().ok()).unwrap_or(0)
    };
    // Commit the complete successor identity in one page write, after the host published it and
    // before any old adopted callback can clear the page. A monitor takeover that landed during
    // the start is replaced here; later monitor events see this exact instance id as UI-owned.
    let port = app.settings.lock().unwrap().gateway_port;
    let revision_page = super::library::loaded_revision(&root, &path);
    let actual_build = host.running().map(|r| r.build).or_else(|| rep.options.build.clone()).or_else(|| build.cloned());
    let runtime_warning = super::runtime_warning::for_running(
        &root,
        rep.spec.engine,
        actual_build.as_ref(),
        &rep.options,
        &rep.spec.args,
        Some(&rep.status.run_dir),
    );
    if let Some(w) = &runtime_warning {
        app.log(handle, "warn", "engines", format!("Runtime notice: {}", w.english()));
    }
    let successor = Instance {
        state: "running",
        repo: repo.to_string(),
        revision: revision_page,
        library_id: model_id.clone(),
        name: name.clone(),
        file: file.to_string(),
        engine: eng_id.to_string(),
        build: actual_build,
        port,
        pid,
        vram_mb: vram_used,
        ram_mb: ram,
        ctx,
        started_ms: now_ms(),
        tok_s_hint: 0.0,
        message: Some(Coded::new(Code::InstRunning)),
        runtime_warning,
        alias: rep.spec.endpoint.alias.clone(),
        origin: "manual",
        profile: profile_used.clone().unwrap_or_default(),
        fallback: None,
        owner: Owner::Ui,
        instance_id: rep.status.id.clone(),
        stop_retry: None,
        // What the engine was really given: the host resolved an automatic projector to the
        // effective file (or Off), so the page and the chat's vision check do not re-pair a
        // different row or lose a pinned revision's projector.
        mmproj: rep.options.mmproj.clone(),
    };
    // Publish the page and its metadata under the one publication lock a late old adopted exit
    // callback also holds: either the old callback finishes its token check/cleanup before this
    // successor is committed, or it sees the successor token and touches nothing.
    {
        let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        set_instance(app, handle, move |i| {
            *i = successor;
        });
        *app.launch_spec.lock().unwrap() = Some(cmd);
        *app.run_dir.lock().unwrap() = Some(rep.status.run_dir.clone());
    }
    if let Some((watch, restart)) = adoption {
        workbench::watch_page(app, handle, &host, watch, restart).await?;
    }
    let addr = app.gateway_addr.lock().unwrap().clone();
    app.log(handle, "info", "engines", format!("{name} is ready · {eng_label} · unified API http://{addr}/v1 · about {vram_used} MB of video memory"));
    super::notify::send(app, handle, "ready", "model_ready", &[("name", json!(name)), ("engine", json!(eng_label)), ("addr", json!(addr))]);
    Ok(())
}

/// Pushes `instance://state` when the engine dies on its own. The supervisor sends the events; nothing is polled.
/// A crash while the model is still starting is reported by the start itself, so it is ignored here.
pub fn spawn_event_pump(app: Arc<App>, handle: AppHandle, mut rx: tokio::sync::broadcast::Receiver<EngineEvent>) {
    tauri::async_runtime::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(EngineEvent::Crashed { status }) => {
                    let InstanceState::Crashed { exit_code, log_tail } = &status.state else { continue };
                    let u = errors::from_engines(&plinth_engines::Error::StartFailed { reason: format!("the engine process exited (exit code {})", exit_code.map_or("unknown".to_string(), |c| c.to_string())), log_tail: log_tail.clone(), run_dir: Some(status.run_dir.clone()) });
                    let msg = if u.coded.code == Code::StartFailed {
                        // an engine that exited on its own: its last `error:` line and run folder
                        // ride along when it wrote one, instead of only the exit code
                        let engine_error = u.coded.params.get("engine_error").cloned().unwrap_or_else(|| serde_json::Value::String(String::new()));
                        let run_dir = u.coded.params.get("run_dir").cloned().unwrap_or_else(|| serde_json::Value::String(String::new()));
                        let c = Coded::new(Code::EngineCrashed).with("exit_code", exit_code.map_or("?".to_string(), |c| c.to_string())).with("engine_error", engine_error).with("run_dir", run_dir);
                        c
                    } else { u.coded.clone() };
                    // The same publication serialization as the adopted callback: a late crash
                    // of an older run cannot write its error/notification after a successor page.
                    let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
                    {
                        let mut i = app.instance.lock().unwrap();
                        if i.owner != Owner::Ui || i.state != "running" || i.instance_id != status.id {
                            continue;
                        }
                        i.state = "error";
                        i.message = Some(msg.clone());
                        i.pid = 0;
                    }
                    app.emit_instance(&handle);
                    app.log(&handle, "error", "engines", format!("The engine exited unexpectedly (exit code {exit_code:?}). Last log lines:\n{log_tail}"));
                    super::notify::send_coded(&app, &handle, "error", "model_stopped", &msg);
                }
                Ok(EngineEvent::Ready { status }) => app.log(&handle, "info", "engines", format!("Engine event: {} is ready (port {})", status.id, status.port)),
                Ok(EngineEvent::Stopped { status }) => app.log(&handle, "info", "engines", format!("Engine event: {} stopped", status.id)),
                Ok(EngineEvent::Started { .. }) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    });
}
/// The page token that ties the workspace page to one adopted registry publication. A late
/// event or an old stop can only touch the page while this exact token is still shown.
pub(super) fn adopted_page_token(adopted: &AdoptedRun) -> String {
    plinth_engines::host::adopted_instance_id(&adopted.alias, adopted.runner_generation, adopted.generation)
}

/// Update the workspace page when the adopted publication carrying `token` ends on its own.
/// A newer publish (another token) is never touched by a late event of the old run.
pub(super) fn adopted_page_exit(app: &Arc<App>, handle: &AppHandle, token: &str, why: &plinth_engines::host::Ended) {
    // The token check, the page/metadata cleanup and the crash diagnostics all happen while
    // holding the page publication lock, so a successor's page+metadata commit cannot interleave
    // between the check and the action. A callback that wins the lock finishes for the old page
    // before the successor is published; one that arrives after the successor commit sees the
    // new token and touches nothing (no metadata clear, no old error log, no stale notification).
    let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
    match why {
        plinth_engines::host::Ended::Crashed { exit_code, detail, run_dir } => {
            let still_ours = {
                let i = app.instance.lock().unwrap();
                i.instance_id == token && i.state != "stopped" && i.state != "error"
            };
            if !still_ours {
                return;
            }
            #[cfg(test)]
            app.cross_sync_test_gate("adopted.page_exit.checked");
            let msg = Coded::new(Code::EngineCrashed)
                .with("exit_code", exit_code.map_or("?".to_string(), |c| c.to_string()))
                .with("engine_error", detail.clone().unwrap_or_default())
                .with("run_dir", run_dir.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default());
            let applied = {
                let mut i = app.instance.lock().unwrap();
                if i.instance_id == token && i.state != "stopped" && i.state != "error" {
                    i.state = "error";
                    i.message = Some(msg.clone());
                    i.pid = 0;
                    i.owner = Owner::Ui;
                    true
                } else {
                    false
                }
            };
            if !applied {
                return;
            }
            app.emit_instance(handle);
            app.log(handle, "error", "engines", format!("The engine exited unexpectedly (exit code {exit_code:?}). Last log lines:\n{}", detail.clone().unwrap_or_default()));
            super::notify::send_coded(app, handle, "error", "model_stopped", &msg);
        }
        plinth_engines::host::Ended::Stopped | plinth_engines::host::Ended::Replaced => {
            let still_ours = app.instance.lock().unwrap().instance_id == token;
            if !still_ours {
                return;
            }
            #[cfg(test)]
            app.cross_sync_test_gate("adopted.page_exit.checked");
            let applied = {
                let mut i = app.instance.lock().unwrap();
                if i.instance_id == token {
                    *app.run_dir.lock().unwrap() = None;
                    *app.launch_spec.lock().unwrap() = None;
                    *i = Instance::stopped();
                    true
                } else {
                    false
                }
            };
            if applied {
                app.emit_instance(handle);
            }
        }
    }
}

/// Observe the adopted runner's lifecycle for the workspace page. The host has its own watcher
/// that clears `/v1`; this one only updates the page, with the same exact run identity checks.
pub(super) fn spawn_adopted_page_watch(
    app: Arc<App>,
    handle: AppHandle,
    token: String,
    runner_generation: u64,
    runner: Arc<plinth_engines::runner::InstanceRunner>,
    mut events: tokio::sync::broadcast::Receiver<plinth_engines::runner::RunnerEvent>,
) {
    tauri::async_runtime::spawn(async move {
        loop {
            match events.recv().await {
                Ok(ev) => {
                    if let Some(why) = plinth_engines::host::adopted_ended_reason(&ev, runner_generation) {
                        adopted_page_exit(&app, &handle, &token, &why);
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    let v = runner.view();
                    if v.generation != runner_generation || !v.is_published() {
                        let why = if v.generation > runner_generation {
                            plinth_engines::host::Ended::Replaced
                        } else if v.state == plinth_engines::runner::RunnerState::Failed {
                            plinth_engines::host::Ended::Crashed {
                                exit_code: v.last_exit_code,
                                detail: v.last_exit_line.clone(),
                                run_dir: v.run_dir.clone(),
                            }
                        } else {
                            plinth_engines::host::Ended::Stopped
                        };
                        adopted_page_exit(&app, &handle, &token, &why);
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    adopted_page_exit(&app, &handle, &token, &plinth_engines::host::Ended::Stopped);
                    break;
                }
            }
        }
    });
}

fn stop_failed_error(detail: String) -> UiErr {
    UiErr::of(Coded::new(Code::StopFailed).with("detail", detail))
}

/// Capture intent synchronously at command admission. A delayed Stop must not
/// retarget a later explicit start, even if it reuses the same model alias.
pub fn stop_instance(app: &Arc<App>, handle: &AppHandle) -> impl std::future::Future<Output = Result<(), UiErr>> + Send + 'static {
    let (app, handle) = (app.clone(), handle.clone());
    let target = {
        let mut status = app.eng_update.lock().unwrap();
        let page = app.instance.lock().unwrap();
        let id = status.staging_instance.clone().filter(|id| page.instance_id == *id || page.state == "stopped")
            .or_else(|| {
                // The update may still be looking up the build or capturing the
                // workbench. Don't lose an earlier Stop when staging is recorded.
                (status.busy && page.state == "running" && page.engine == EngineId::Polystrata.as_str()
                    && page.instance_id.starts_with("adopted:")).then(|| page.instance_id.clone())
            });
        if id.is_some() {
            status.stop_requested = id.clone();
        }
        // A retried cleanup can also wait behind another start. Bind it at
        // admission, just like the Stop that interrupted the update.
        id.or_else(|| (page.instance_id.starts_with("adopted:") && (page.state == "stopping"
            || (page.state == "error" && page.message.as_ref().is_some_and(|m| m.code == Code::StopFailed))))
            .then(|| page.instance_id.clone()))
    };
    let target = target.map(|id| (id, app.instances.lock().unwrap().as_ref().map(Arc::downgrade)));
    async move {
        let _gate = app.switch_gate.lock().await;
        let Some((id, layer)) = target else { return stop_instance_locked(&app, &handle).await };
        let Some(host) = current_host(&app).await else { return Ok(()) };
        let _op = host.operation().await;
        let Some(layer) = layer.and_then(|l| l.upgrade()) else { return Ok(()) };
        if !app.instances.lock().unwrap().as_ref().is_some_and(|active| Arc::ptr_eq(active, &layer)) {
            return Ok(());
        }
        if let Some(ad) = host.adopted_run().filter(|ad| adopted_page_token(ad) == id) {
            stop_adopted_under_operation(&app, Some(&handle), &host, ad).await?;
        }
        Ok(())
    }
}

/// A stale desktop action must never fall through to Stop on the current model.
/// Check after both gates so duplicate clicks cannot retry a subsequent failure.
pub(super) async fn retry_failed_stop(app: &Arc<App>, handle: &AppHandle, retry: &str) -> Result<(), UiErr> {
    let _gate = app.switch_gate.lock().await;
    let Some(host) = current_host(app).await else { return Ok(()) };
    let _op = host.operation().await;
    let Some(ad) = host.adopted_run() else { return Ok(()) };
    {
        let page = app.instance.lock().unwrap();
        if page.state != "error" || page.stop_retry.as_deref() != Some(retry)
            || !page.message.as_ref().is_some_and(|m| m.code == Code::StopFailed)
            || page.instance_id != adopted_page_token(&ad)
        {
            return Ok(());
        }
    }
    stop_adopted_under_operation(app, Some(handle), &host, ad).await
}

/// The body of Stop for a caller that already holds `switch_gate` (the model switch itself).
pub(super) async fn stop_instance_locked(app: &Arc<App>, handle: &AppHandle) -> Result<(), UiErr> {
    stop_instance_locked_inner(app, Some(handle)).await
}

/// The host currently stored in the app's slot, if any.
pub(super) async fn current_host(app: &Arc<App>) -> Option<Arc<EngineHost>> {
    let g = app.slot.lock().await;
    match &*g {
        Slot::Host(h) => Some(h.clone()),
        _ => None,
    }
}

fn same_host_root(a: &Path, b: &Path) -> bool {
    a == b || plinth_runtime::library::resolved_display(a) == plinth_runtime::library::resolved_display(b)
}

/// The host bound to one explicit library root. A start bound to an approved library must
/// acquire the host of that same library, never a host swapped in for another library.
pub(super) async fn host_for_root(app: &Arc<App>, root: &Path) -> Result<Arc<EngineHost>, UiErr> {
    let Some(host) = current_host(app).await else {
        return Err(UiErr::of(Coded::new(Code::InternalState)));
    };
    if same_host_root(host.library.root(), root) {
        return Ok(host);
    }
    Err(UiErr::of(Coded::new(Code::LibMoveBlockedRunning).with("detail", format!(
        "the engine host belongs to library {} but the approved library is {}",
        host.library.root().display(), root.display()
    ))))
}

/// The stop body with an optional Tauri handle: commands pass `Some` and update/emit the page;
/// a backend test with no window still stops the exact run and updates the same page state.
/// Serializes with a host switch through the host's operation lock before deciding whether the
/// current publication is an adopted registry run or an ordinary supervisor run.
pub(super) async fn stop_instance_locked_inner(app: &Arc<App>, handle: Option<&AppHandle>) -> Result<(), UiErr> {
    let host = current_host(app).await;
    if let Some(h) = &host {
        let _op = h.operation().await;
        if let Some(ad) = h.adopted_run() {
            return stop_adopted_under_operation(app, handle, h, ad).await;
        }
    }
    stop_supervisor_body(app, handle, host.as_ref()).await
}

/// Stops the exact adopted publication under a caller-held host operation lock. The registry
/// owns the process/port/model locks until the exact generation confirms cleanup; a refused stop
/// keeps the publication, route and locks and reports the truthful error state.
async fn stop_adopted_under_operation(
    app: &Arc<App>,
    handle: Option<&AppHandle>,
    host: &Arc<EngineHost>,
    ad: AdoptedRun,
) -> Result<(), UiErr> {
    let token_before = app.instance.lock().unwrap().instance_id.clone();
    set_instance_opt(app, handle, |i| {
        i.stop_retry = None;
        i.state = "stopping";
        i.message = Some(Coded::new(Code::InstStopping));
    });
    let failed = |detail: String| {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        set_instance_opt(app, handle, |i| {
            if i.instance_id == token_before {
                i.state = "error";
                i.message = Some(Coded::new(Code::StopFailed).with("detail", detail.clone()));
                if token_before == adopted_page_token(&ad) {
                    i.stop_retry = Some(NEXT.fetch_add(1, Ordering::Relaxed).to_string());
                }
            }
        });
        stop_failed_error(detail)
    };
    let layer = match super::instances::layer(app) {
        Ok(l) => l,
        Err(u) => return Err(failed(u.english())),
    };
    // A newer same-alias launch, or a runner removed and recreated with the same numeric
    // generation, is not the run this workspace published: clear only the stale publication
    // and leave the current runner untouched.
    let current_token = super::instances::runner_token(&layer, &ad.alias).await;
    if current_token != Some(ad.runner_token()) {
        host.clear_adopted_generation(ad.generation, plinth_engines::host::Ended::Replaced);
        let applied = {
            let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
            let mut i = app.instance.lock().unwrap();
            if i.instance_id == token_before {
                *app.run_dir.lock().unwrap() = None;
                *app.launch_spec.lock().unwrap() = None;
                *i = Instance::stopped();
                true
            } else {
                false
            }
        };
        if applied {
            if let Some(handle) = handle {
                app.emit_instance(handle);
            }
        }
        return Ok(());
    }
    let stopped = super::instances::stop_generation(&layer, &ad.alias, ad.runner_token()).await;
    match stopped {
        Ok(_) => {
            host.clear_adopted_generation(ad.generation, plinth_engines::host::Ended::Stopped);
            let applied = {
                let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
                let mut i = app.instance.lock().unwrap();
                if i.instance_id == token_before || i.state == "stopping" {
                    *app.run_dir.lock().unwrap() = None;
                    *app.launch_spec.lock().unwrap() = None;
                    *i = Instance::stopped();
                    true
                } else {
                    false
                }
            };
            if applied {
                if let Some(handle) = handle {
                    app.emit_instance(handle);
                }
            }
            Ok(())
        }
        Err(u) => {
            let detail = u
                .coded
                .params
                .get("detail")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| u.english());
            // The stop did not complete: the registry still owns the run and the host keeps
            // its publication unless the runner itself emitted a terminal event.
            if let Some(handle) = handle {
                app.log(handle, "error", "engines", format!("The instance could not be stopped: {detail}"));
            }
            Err(failed(detail))
        }
    }
}

/// Stops an ordinary supervisor model (no adopted publication) and updates the page.
async fn stop_supervisor_body(app: &Arc<App>, handle: Option<&AppHandle>, host: Option<&Arc<EngineHost>>) -> Result<(), UiErr> {
    let (state, token_before) = {
        let i = app.instance.lock().unwrap();
        (i.state, i.instance_id.clone())
    };
    if state == "stopped" {
        return Ok(());
    }
    set_instance_opt(app, handle, |i| {
        i.state = "stopping";
        i.message = Some(Coded::new(Code::InstStopping));
    });
    let mut failure: Option<String> = None;
    if let Some(h) = host {
        match h.stop().await {
            Ok(st) => {
                if let Some(handle) = handle {
                    app.log(handle, "info", "engines", format!("The instance stopped ({}) and its port is free", st.id));
                }
            }
            Err(plinth_engines::Error::NotRunning) => {}
            Err(e) => {
                if let Some(handle) = handle {
                    app.log(handle, "error", "engines", format!("A problem while stopping: {e}"));
                }
                failure = Some(e.to_string());
            }
        }
    }
    if let Some(detail) = failure {
        let coded = Coded::new(Code::StopFailed).with("detail", detail.clone());
        set_instance_opt(app, handle, |i| {
            if i.instance_id == token_before || i.state == "stopping" {
                i.state = "error";
                i.message = Some(coded.clone());
            }
        });
        return Err(stop_failed_error(detail));
    }
    let applied = {
        let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        let mut i = app.instance.lock().unwrap();
        if i.instance_id == token_before || i.state == "stopping" {
            *app.run_dir.lock().unwrap() = None;
            *app.launch_spec.lock().unwrap() = None;
            *i = Instance::stopped();
            true
        } else {
            false
        }
    };
    if applied {
        if let Some(handle) = handle {
            app.emit_instance(handle);
        }
    }
    Ok(())
}

/// Stops an ordinary supervisor model for a caller already holding the host operation lock.
async fn stop_supervisor_under_operation(app: &Arc<App>, handle: Option<&AppHandle>, host: &Arc<EngineHost>) -> Result<(), UiErr> {
    let token_before = app.instance.lock().unwrap().instance_id.clone();
    set_instance_opt(app, handle, |i| {
        i.state = "stopping";
        i.message = Some(Coded::new(Code::InstStopping));
    });
    let mut failure: Option<String> = None;
    match host.stop_under_operation().await {
        Ok(st) => {
            if let Some(handle) = handle {
                app.log(handle, "info", "engines", format!("The instance stopped ({}) and its port is free", st.id));
            }
        }
        Err(plinth_engines::Error::NotRunning) => {}
        Err(e) => {
            if let Some(handle) = handle {
                app.log(handle, "error", "engines", format!("A problem while stopping: {e}"));
            }
            failure = Some(e.to_string());
        }
    }
    if let Some(detail) = failure {
        let coded = Coded::new(Code::StopFailed).with("detail", detail.clone());
        set_instance_opt(app, handle, |i| {
            if i.instance_id == token_before || i.state == "stopping" {
                i.state = "error";
                i.message = Some(coded.clone());
            }
        });
        return Err(stop_failed_error(detail));
    }
    let applied = {
        let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        let mut i = app.instance.lock().unwrap();
        if i.instance_id == token_before || i.state == "stopping" || i.state == "stopped" {
            *app.run_dir.lock().unwrap() = None;
            *app.launch_spec.lock().unwrap() = None;
            *i = Instance::stopped();
            true
        } else {
            false
        }
    };
    if applied {
        if let Some(handle) = handle {
            app.emit_instance(handle);
        }
    }
    Ok(())
}

/// What the shared pre-start ownership check did with the host's current adopted publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StartStopOutcome {
    /// There was no adopted publication to stop.
    NoAdopted,
    /// The target alias is the exact adopted runner already published; an idempotent start keeps it.
    KeptCurrent,
    /// Multi-instance routing is on and the adopted publication belongs to another alias: it is unrelated
    /// and stays running, routed and listening.
    KeptUnrelated,
    /// The exact adopted publication (or the previous supervisor model) was stopped and cleared; its
    /// process, port and locks are free.
    Stopped,
}

/// Every direct adopted start entry (Studio `instance_start`, the Prepare adopt plan, the instances
/// screen start/restart) calls this while holding `switch_gate` AND the host's operation lock.
///
/// - In multi-instance routing mode an adopted publication of another alias is unrelated and is
///   left alone; in the single-backend mode it is the model being replaced and is stopped.
/// - If the target is the exact adopted runner already published, a plain start keeps it (idempotent).
/// - Otherwise the host's adopted publication is stopped through the exact runner generation, or the
///   previous supervisor model is stopped through the same host operation lock.
///   On any failure (for example `CleanupStuck`) the host publication, route, process, port and
///   model locks stay intact, the page is restored to the state it had, and the caller returns
///   before starting any successor.
/// - A newer same-alias runner (a restart or a recreated runner) is left untouched by the exact
///   token check inside `stop_adopted_under_operation`.
pub(super) async fn stop_current_adopted_for_start(
    app: &Arc<App>,
    handle: Option<&AppHandle>,
    target_alias: &str,
    restarting: bool,
) -> Result<StartStopOutcome, UiErr> {
    let Some(host) = current_host(app).await else {
        return Ok(StartStopOutcome::NoAdopted);
    };
    let routing = super::instances::layer(app).ok().is_some_and(|l| l.routing);
    if !routing {
        if let Ok(layer) = super::instances::layer(app) {
            let adopted_alias = host.adopted_run().map(|a| a.alias);
            for other in layer.registry.list().await {
                let v = &other.view;
                let holds_tree = v.cleanup_stuck
                    || v.pid.is_some()
                    || matches!(v.state, plinth_engines::runner::RunnerState::Running | plinth_engines::runner::RunnerState::Starting | plinth_engines::runner::RunnerState::Stopping);
                if !holds_tree || other.definition.alias.eq_ignore_ascii_case(target_alias) {
                    continue;
                }
                let is_current_adopted = adopted_alias.as_ref().is_some_and(|a| a.eq_ignore_ascii_case(&other.definition.alias));
                if !is_current_adopted {
                    return Err(stop_failed_error(format!(
                        "instance {:?} is {} and still owns its process and model locks; stop it and wait for its cleanup before starting {:?}",
                        other.definition.alias,
                        v.state.as_str(),
                        target_alias
                    )));
                }
            }
        }
    }
    if let Some(ad) = host.adopted_run() {
        if routing && !ad.alias.eq_ignore_ascii_case(target_alias) {
            return Ok(StartStopOutcome::KeptUnrelated);
        }
        if !restarting && ad.alias.eq_ignore_ascii_case(target_alias) {
            if let Ok(layer) = super::instances::layer(app) {
                let token = super::instances::runner_token(&layer, &ad.alias).await;
                if token == Some(ad.runner_token()) {
                    let live = layer.registry.get(&ad.alias).await;
                    if live.as_ref().is_some_and(|l| l.view.is_published() && l.view.generation == ad.runner_generation) {
                        return Ok(StartStopOutcome::KeptCurrent);
                    }
                }
            }
        }
        let snapshot = app.instance.lock().unwrap().clone();
        return match stop_adopted_under_operation(app, handle, &host, ad).await {
            Ok(()) => Ok(StartStopOutcome::Stopped),
            Err(e) => {
                {
                    let mut i = app.instance.lock().unwrap();
                    if i.instance_id == snapshot.instance_id {
                        *i = snapshot;
                    }
                }
                if let Some(handle) = handle {
                    app.emit_instance(handle);
                }
                Err(e)
            }
        };
    }
    if routing {
        return Ok(StartStopOutcome::NoAdopted);
    }
    // Single-backend mode: the host may currently serve an ordinary supervisor model (for example
    // the successor a gateway switch just published). It is the model this start replaces and must
    // be stopped under the same operation lock before an adopted registry runner is published, or
    // its supervisor process/port/locks would be left with no owner.
    if host.running().is_some() || host.supervisor.status().await.is_some_and(|s| !matches!(s.state, plinth_engines::supervisor::InstanceState::Crashed { .. })) {
        let snapshot = app.instance.lock().unwrap().clone();
        return match stop_supervisor_under_operation(app, handle, &host).await {
            Ok(()) => Ok(StartStopOutcome::Stopped),
            Err(e) => {
                {
                    let mut i = app.instance.lock().unwrap();
                    if i.instance_id == snapshot.instance_id {
                        *i = snapshot;
                    }
                }
                if let Some(handle) = handle {
                    app.emit_instance(handle);
                }
                Err(e)
            }
        };
    }
    Ok(StartStopOutcome::NoAdopted)
}

/// What an explicit model switch does from the state the instance is in (issue #163). `Start` is the plain start of a
/// page with nothing loaded (or a failed start, which leaves no process); `StopThenStart` stops what runs first, under the
/// one switch this action may hold at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwitchAction {
    Start,
    StopThenStart,
}

/// The switch's state machine: a live engine is stopped first, a free page starts the new model, and a page that is
/// already starting or stopping is busy (`Err` carries the state, for the sentence the caller words).
pub fn switch_action(state: &str) -> Result<SwitchAction, &'static str> {
    match state {
        "running" => Ok(SwitchAction::StopThenStart),
        "stopped" | "error" => Ok(SwitchAction::Start),
        "starting" => Err("starting"),
        "stopping" => Err("stopping"),
        _ => Ok(SwitchAction::Start),
    }
}

/// Switch models while a model runs (issue #163): stop the current engine, then load the chosen one, both under the
/// single switch gate and the Host's own one-at-a-time operation lock. Progress reaches the page as the usual
/// `instance://state` events (`stopping`, then `starting`, then `running` or `error`); the answer is the start's own
/// result, so a failed load is the same coded error a manual start reports. A switch while one is running is refused
/// with `already_loading`, the 409 the `/v1` route uses for the same state.
#[allow(clippy::too_many_arguments)]
pub async fn switch_instance(
    app: &Arc<App>,
    handle: &AppHandle,
    repo: &str,
    file: &str,
    engine: &str,
    preset: Value,
    profile: Option<String>,
    revision: Option<&str>,
    library_id: Option<&str>,
) -> Result<(), UiErr> {
    switch_instance_with_build(app, handle, repo, file, engine, preset, profile, revision, library_id, None).await
}

#[allow(clippy::too_many_arguments)]
pub async fn switch_instance_with_build(
    app: &Arc<App>,
    handle: &AppHandle,
    repo: &str,
    file: &str,
    engine: &str,
    preset: Value,
    profile: Option<String>,
    revision: Option<&str>,
    library_id: Option<&str>,
    build: Option<&plinth_engines::types::BuildRef>,
) -> Result<(), UiErr> {
    let busy = |name: &str| UiErr::of(errors::coded(Code::AlreadyLoading, &[("model", json!(name))]));
    let _gate = match app.switch_gate.try_lock() {
        Ok(g) => g,
        Err(_) => {
            let name = app.instance.lock().unwrap().name.clone();
            return Err(busy(if name.is_empty() { repo } else { &name }));
        }
    };
    let (state, name) = {
        let i = app.instance.lock().unwrap();
        (i.state, if i.name.is_empty() { repo.to_string() } else { i.name.clone() })
    };
    match switch_action(state) {
        Err(_) => return Err(busy(&name)),
        Ok(SwitchAction::StopThenStart) => {
            app.log(handle, "info", "engines", format!("Checking {repo} ({file}) before switching from {name}"));
            return start_resolved_locked(app, handle, repo, file, engine, preset, profile, None, revision, library_id, true, None, build).await;
        }
        Ok(SwitchAction::Start) => {}
    }
    start_resolved_locked(app, handle, repo, file, engine, preset, profile, None, revision, library_id, false, None, build).await
}

/// Quit: stop the engine and close the gateway before the process goes.
pub async fn shutdown(app: &Arc<App>, handle: &AppHandle) {
    // Every instance this process started is stopped first, each with its own wait for its tree to empty
    // (docs/instances-v1.md section 2.3: Plinth exiting stops every instance, and one stuck cleanup never delays
    // another's stop). The layer is taken away so no command can start one mid-quit.
    let instances = app.instances.lock().unwrap_or_else(|p| p.into_inner()).take();
    if let Some(inst) = &instances {
        // Each runner takes its own tree down; the cap is the same safety valve the engine stop has, because the kernel
        // takes what is left when this process ends (the job object's kill-on-close, section 2.6).
        let _ = tokio::time::timeout(Duration::from_secs(20), inst.registry.shutdown()).await;
    }
    drop(instances);
    let slot = tokio::time::timeout(Duration::from_secs(3), app.slot.lock()).await;
    if let Ok(mut g) = slot {
        if let Slot::Host(h) = std::mem::replace(&mut *g, Slot::Empty) {
            let _ = tokio::time::timeout(Duration::from_secs(15), h.stop()).await;
            h.metrics.shutdown(); // writes the minute in progress
            match Arc::try_unwrap(h) {
                Ok(host) => host.gateway.shutdown().await,
                Err(_) => {}
            }
        } else if let Slot::Pending(gw) = std::mem::replace(&mut *g, Slot::Empty) {
            gw.shutdown().await;
        }
    }
    app.log(handle, "info", "app", "Plinth has quit and the engine is stopped");
}

pub fn engine_list_json(app: &App, root: &Path, facts: &HardwareFacts) -> Value {
    let info = build_info(app, root, facts);
    let installed = info.installed;
    let a = scan_adapter(app, root, true);
    let have = a.installed();
    let found: Vec<Value> = a.discover_existing_readonly().into_iter().filter(|f| !f.root.starts_with(root)).map(|f| {
        let linked = have.iter().any(|b| same_found_executable(b, &f));
        found_json(&f, linked)
    }).collect();
    // Existing read-only scan result: versions/backends only, no paths or role claims.
    let llama_builds_json = llama_builds::rows(have.iter().map(|b| (b.build.version.as_str(), b.build.backend.as_str())));
    let llama_warning = have.first().and_then(plinth_engines::llama_cpp::gpu_warning::known_no_device_warning).map(|w| w.to_json());
    let mut v = vec![json!({ "id": "llama_cpp", "name": "llama.cpp", "role": "general", "note": Coded::new(Code::EngineNoteLlama), "build": info.label, "builds": llama_builds_json, "linked": info.found_existing.is_some(), "size_mb": info.size_mb, "needs_convert": false, "installed": installed, "found": found, "warning": llama_warning, "support": { "level": "works", "reasons": [] } })];
    for id in qeng::Q4 {
        v.push(qeng::info(app, root, facts, id));
    }
    Value::Array(v)
}

pub(super) fn same_found_executable(build: &InstalledBuild, found: &FoundBuild) -> bool {
    plinth_runtime::filelock::identity_of(&build.server_exe).ok()
        .zip(plinth_runtime::filelock::identity_of(&found.server_exe).ok())
        .is_some_and(|(installed, source)| installed == source)
}

/// One build found on this PC, as the engines page lists it next to the installed ones.
pub(super) fn found_json(f: &FoundBuild, linked: bool) -> Value {
    json!({
        "engine": f.engine.as_str(), "name": f.engine.label(), "version": f.version,
        "backend": f.backend.label(), "root": f.root.display().to_string(),
        "exe": f.server_exe.display().to_string(), "origin": f.origin,
        "size_bytes": f.size_bytes, "commit": f.commit, "linked": linked,
        "recognition": f.recognition, "missing": f.missing, "usable": true,
    })
}

/// A folder with something engine-shaped in it that the scan does not accept, as the engines page lists it: no version, nothing to
/// use, and the reason in one sentence (issue #124). Never offered for import.
pub(super) fn rejected_json(r: &plinth_engines::RejectedBuild) -> Value {
    json!({
        "engine": r.engine.as_str(), "name": r.engine.label(), "version": "", "backend": "",
        "root": r.root.display().to_string(), "exe": r.exe.as_ref().map(|p| p.display().to_string()),
        "origin": r.origin, "size_bytes": 0, "commit": Value::Null, "linked": false,
        "recognition": Value::Null, "missing": Vec::<String>::new(), "usable": false, "reason": r.reason,
    })
}

/// The engine folders the person added (`engine_scan` in the app's settings) and the read-only `PLINTH_ENGINE_SCAN` ones.
pub fn engine_scan_json(app: &App) -> Value {
    let folders: Vec<String> = app
        .ui
        .lock()
        .unwrap()
        .get("engine_scan")
        .and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect())
        .unwrap_or_default();
    let env: Vec<String> = std::env::var_os("PLINTH_ENGINE_SCAN")
        .map(|v| std::env::split_paths(&v).map(|d| d.display().to_string()).collect())
        .unwrap_or_default();
    json!({ "folders": folders, "env": env })
}

/// Whether two spellings name one folder (a short 8.3 path and the long one, a junction and its target).
fn same_dir(a: &Path, b: &Path) -> bool {
    let full = |p: &Path| std::fs::canonicalize(p).map(|c| c.to_string_lossy().to_ascii_lowercase()).unwrap_or_else(|_| p.to_string_lossy().to_ascii_lowercase());
    full(a) == full(b)
}

fn scan_folder(path: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path);
    if !p.is_dir() {
        return Err(errors::err(Code::EngineScanNotAFolder, &[("path", json!(path))]));
    }
    let full = std::fs::canonicalize(&p).unwrap_or(p);
    let s = full.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => full,
    })
}

/// Add a folder to the engine folders. Nothing in it is moved, copied or run: the folders are only searched.
pub fn engine_scan_add(app: &App, path: &str) -> Result<Value, String> {
    let full = scan_folder(path)?;
    let (folders, added) = {
        let mut ui = app.ui.lock().unwrap();
        let mut list: Vec<String> = ui.get("engine_scan").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect()).unwrap_or_default();
        let added = !list.iter().any(|d| same_dir(Path::new(d), &full));
        if added {
            list.push(full.display().to_string());
            ui["engine_scan"] = json!(list);
        }
        (list, added)
    };
    if added {
        app.save_ui();
    }
    let mut v = engine_scan_json(app);
    v["added"] = json!(added);
    v["folders"] = json!(folders);
    Ok(v)
}

/// Remove a folder from the engine folders. No file in it is touched.
pub fn engine_scan_remove(app: &App, path: &str) -> Result<Value, String> {
    let (folders, removed) = {
        let mut ui = app.ui.lock().unwrap();
        let list: Vec<String> = ui.get("engine_scan").and_then(|a| a.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).map(str::to_string).collect()).unwrap_or_default();
        let kept: Vec<String> = list.iter().filter(|d| !same_dir(Path::new(d), Path::new(path))).cloned().collect();
        let removed = kept.len() != list.len();
        if removed {
            ui["engine_scan"] = json!(kept);
        }
        (kept, removed)
    };
    if removed {
        app.save_ui();
    }
    let mut v = engine_scan_json(app);
    v["removed"] = json!(removed);
    v["folders"] = json!(folders);
    Ok(v)
}

/// Publish a validated build and only then update the active pointer. A failure
/// remains in the temporary library until the caller drops it.
fn switch_after_smoke(lib: &EngLibrary, id: EngineId, build: InstalledBuild, smoke: &plinth_engines::update::smoke::SmokeReport, previous: Option<String>, staged: bool) -> Value {
    let name = plinth_engines::active::dir_name(&build);
    let now = plinth_engines::active::read(lib, id).map(|p| p.active);
    let mut build_json = json!({
        "engine": build.build.engine.as_str(), "version": build.build.version, "backend": build.build.backend.label(),
        "mode": build.mode, "dir": name, "root": build.root.display().to_string(),
        "exe": build.server_exe.display().to_string(),
    });
    if !smoke.passed {
        return json!({ "ok": false, "build": build_json, "smoke": smoke, "active": now, "previous": previous, "kept": previous });
    }
    if staged {
        let dest = lib.build_dir(id, &name);
        let publish = || -> std::io::Result<()> {
            std::fs::create_dir_all(lib.engines_dir(id))?;
            if dest.exists() {
                return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "an engine build with that version and backend is already installed"));
            }
            std::fs::rename(&build.root, &dest)
        };
        if let Err(e) = publish() {
            return json!({ "ok": false, "build": build_json, "smoke": smoke, "active": now, "error": e.to_string() });
        }
        build_json["root"] = json!(dest.display().to_string());
        if let Ok(rel) = build.server_exe.strip_prefix(&build.root) {
            build_json["exe"] = json!(dest.join(rel).display().to_string());
        }
    }
    if now.as_deref() == Some(name.as_str()) {
        return json!({ "ok": true, "build": build_json, "smoke": smoke, "active": name, "previous": previous });
    }
    let note = format!("{} {} found on this PC", id.label(), build.build.version);
    match plinth_engines::active::write(lib, id, &name, previous.as_deref(), &note) {
        Ok(_) => json!({ "ok": true, "build": build_json, "smoke": smoke, "active": name, "previous": previous }),
        Err(e) => json!({ "ok": false, "build": build_json, "smoke": smoke, "active": now, "error": e.to_string() }),
    }
}

/// An installed build already at the found build's destination may be reused only when it is the same build.
/// Strata keeps its typed package-shape refusal first (q4-lite vs strata-engine); after that, the executable
/// must be the same file on disk, not merely another folder with the same version, backend and shape.
fn existing_found_build(id: EngineId, existing: InstalledBuild, found: &FoundBuild) -> Result<InstalledBuild, UiErr> {
    if id == EngineId::Strata {
        if let Some(err) = plinth_engines::strata::package_shape_conflict(&found.version, found.backend.as_str(), &existing.root, &existing.server_exe, &found.root, &found.server_exe) {
            return Err(errors::from_engines(&err));
        }
    }
    if !same_found_executable(&existing, found) {
        return Err(ui(Code::InvalidRequest, &[("detail", json!("another build with that version and backend is already installed"))], &[]));
    }
    Ok(existing)
}

/// Publish a staged Strata build after its own start-up test passed, returning the build and the smoke report
/// that belongs to it. If a concurrent importer already won the destination with the same shape, the desktop
/// reuses the same selected-build identity decision as the pre-existing branch: only the selected folder's own
/// build is reused, while a different same-shape winner is refused unchanged. The reused winner must pass its
/// own start-up test before it can be activated.
fn publish_staged_strata_after_test(
    lib: &EngLibrary,
    library: &Path,
    staged: InstalledBuild,
    found: &FoundBuild,
    staged_smoke: plinth_engines::update::smoke::SmokeReport,
    tell: &dyn Fn(&str, Option<&SmokeStep>),
) -> Result<(InstalledBuild, plinth_engines::update::smoke::SmokeReport), UiErr> {
    let _ = plinth_engines::caps::record_build(lib, &staged);
    let (published, fresh) = plinth_engines::strata::publish_staged_build(lib, &staged, found).map_err(|e| errors::from_engines(&e))?;
    if fresh {
        return Ok((published, staged_smoke));
    }
    // Another importer won the destination with a same-shape build while this staged candidate was tested.
    // Apply the same identity judgment as the pre-existing branch before testing or activating the winner:
    // a different folder/build is refused; the selected build's own winner continues to its own start-up test.
    let published = existing_found_build(EngineId::Strata, published, found)?;
    tell("test", None);
    let log_dir = library.join("logs").join("found").join(plinth_engines::active::dir_name(&published));
    let on_step = |s: &SmokeStep| tell("test", Some(s));
    let smoke = plinth_engines::update::other::start_up_test_with(&published, &log_dir, &on_step);
    Ok((published, smoke))
}

pub(super) fn pick_sample(handle: &AppHandle) -> Option<PathBuf> {
    use tauri_plugin_dialog::DialogExt;
    handle.dialog().file().set_title(crate::i18n::tr("dialog.pick_smoke_model", &[]))
        .add_filter(crate::i18n::tr("dialog.gguf_filter", &[]), &["gguf"])
        .blocking_pick_file()?.into_path().ok()
}

/// "Use this build": bring a build found in one of the engine folders into the library (a hard link, or an in-place
/// reference when it is on another disk), run the same start-up test an update runs, and make it the active build only
/// when the test passed. The folder the build came from is never moved or changed.
pub async fn use_found(app: &Arc<App>, handle: AppHandle, engine: String, root: String, exe: Option<String>, sample: Option<PathBuf>, health_only: bool) -> Result<Value, String> {
    let id: EngineId = engine.parse().map_err(|_| errors::err(Code::InvalidRequest, &[("detail", json!(format!("unknown engine {engine:?}")))]) )?;
    {
        let inst = app.instance.lock().unwrap();
        if inst.state != "stopped" {
            return Err(errors::err(Code::EngineUpdateNeedsStop, &[("model", json!(inst.name.clone()))]));
        }
    }
    let library = app.library_root().await;
    let app2 = app.clone();
    tokio::task::spawn_blocking(move || use_found_blocking(&app2, &handle, id, &library, &root, exe.as_deref(), sample, health_only))
        .await
        .map_err(|e| errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))?
        .map_err(|e| e.plain())
}

fn matching_found_build(found: Vec<FoundBuild>, root: &str, exe: Option<&str>) -> Option<FoundBuild> {
    found.into_iter().find(|f| {
        same_dir(&f.root, Path::new(root)) && exe.is_none_or(|path| f.server_exe == Path::new(path))
    })
}

fn use_found_blocking(app: &Arc<App>, handle: &AppHandle, id: EngineId, library: &Path, root: &str, exe: Option<&str>, sample: Option<PathBuf>, health_only: bool) -> Result<Value, UiErr> {
    let lib = EngLibrary::new(library);
    let a: Arc<dyn EngineAdapter> = match id {
        EngineId::LlamaCpp => Arc::new(scan_adapter(app, library, true)),
        other => qeng::make_with_scan(app, library, other, true)?,
    };
    let found = matching_found_build(a.discover_existing_readonly(), root, exe)
        .ok_or_else(|| UiErr::of(Coded::new(Code::EngineFoundNone).with("engine", id.label()).path("path", Path::new(root))))?;
    let before = a.installed();
    let previous = plinth_engines::active::read(&lib, id).map(|p| p.active).or_else(|| before.first().map(plinth_engines::active::dir_name));
    let dest = lib.build_dir(id, &BuildRef { engine: id, version: found.version.clone(), backend: found.backend }.dir_name());
    app.log(handle, "info", "engines", format!("Using {} {} found at {}", id.label(), found.version, found.root.display()));
    // The window hears the test move, step by step: the import first, then each check the start-up test finishes.
    let tell = |stage: &str, step: Option<&SmokeStep>| {
        let mut p = json!({ "root": root, "engine": id.as_str(), "stage": stage });
        if let Some(s) = step {
            p["step"] = json!(s);
        }
        let _ = handle.emit("found://state", p);
    };

    let mut staging = None;
    let mut build = if let Some(existing) = before.into_iter().find(|b| b.root == dest) {
        existing_found_build(id, existing, &found)?
    } else {
        let map_io = |e: std::io::Error| internal(e.to_string());
        std::fs::create_dir_all(library).map_err(map_io)?;
        let tmp = tempfile::Builder::new().prefix(".engine-smoke-").tempdir_in(library).map_err(map_io)?;
        let importer: Arc<dyn EngineAdapter> = match id {
            EngineId::LlamaCpp => Arc::new(adapter(app, tmp.path())),
            other => qeng::make(app, tmp.path(), other)?,
        };
        tell("import", None);
        let build = importer.import(&found, &Fwd(|_| {})).map_err(|e| errors::from_engines(&e))?;
        staging = Some(tmp);
        build
    };
    tell("test", None);
    let log_dir = library.join("logs").join("found").join(plinth_engines::active::dir_name(&build));
    let mut smoke = if id == EngineId::LlamaCpp {
        let model = if health_only { None } else { sample.or_else(|| plinth_engines::update::smoke::find_tiny_model(&lib, 1_500_000_000)) };
        let on_step = |s: &SmokeStep| tell("test", Some(s));
        plinth_engines::update::smoke::run(&plinth_engines::update::smoke::SmokeOptions {
            exe: &build.server_exe,
            expect_version: Some(build.build.version.as_str()),
            backend: build.build.backend,
            model: model.as_deref(),
            log_dir: &log_dir,
            ready_timeout: Duration::from_secs(180),
            on_step: Some(&on_step),
        })
    } else {
        let on_step = |s: &SmokeStep| tell("test", Some(s));
        plinth_engines::update::other::start_up_test_with(&build, &log_dir, &on_step)
    };
    let staged_for_switch = if smoke.passed && staging.is_some() && id == EngineId::Strata {
        // The desktop stages a Strata import in a temporary library for the start-up test. Publishing it is still
        // the same per-destination compare-and-publish decision as a CLI import: a different shape is refused with
        // ImportConflict, a same-shape winner is reused unchanged, and the lock serializes it with every importer.
        let (published, tested) = publish_staged_strata_after_test(&lib, library, build, &found, smoke, &tell)?;
        build = published;
        smoke = tested;
        staging = None;
        false
    } else {
        if smoke.passed {
            let _ = plinth_engines::caps::record_build(&lib, &build);
        }
        staging.is_some()
    };
    let mut out = switch_after_smoke(&lib, id, build, &smoke, previous, staged_for_switch);
    if id == EngineId::LlamaCpp && smoke.passed && out["ok"] == json!(true) {
        let dir = out["dir"].as_str().unwrap_or_default();
        let installed = plinth_engines::llama_cpp::builds::installed(&lib)
            .into_iter()
            .find(|b| plinth_engines::active::dir_name(b) == dir);
        if let Some(b) = installed {
            if let Some(w) = plinth_engines::llama_cpp::gpu_warning::build_no_device_warning(&b, true) {
                app.log(handle, "warn", "engines", format!("Runtime notice: {}", w.english()));
                out["warning"] = w.to_json();
            }
        }
    }
    app.log(
        handle,
        if out["ok"] == json!(true) { "info" } else { "warn" },
        "engines",
        format!("{} build from {}: start-up test {}", id.label(), root, if smoke.passed { "passed" } else { "failed" }),
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_engines::{strata::StrataAdapter, CacheType, Drafting};

    #[test]
    fn desktop_import_selects_the_second_ninfer_executable_in_one_folder() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        std::fs::create_dir_all(&source).unwrap();
        let first_exe = source.join("ninfer-serve-86.exe");
        let second_exe = source.join("ninfer-serve-120a.exe");
        std::fs::write(&first_exe, b"first").unwrap();
        std::fs::write(&second_exe, b"second").unwrap();
        let adapter = plinth_engines::ninfer::NinferAdapter::new(EngLibrary::new(dir.path().join("library")))
            .with_scan_dir(source.clone(), "test");
        let found = adapter.discover_existing_readonly();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].version, "120a", "found builds are offered newest first");
        assert_eq!(found[1].version, "86");
        let chosen = matching_found_build(found, &source.to_string_lossy(), Some(&second_exe.to_string_lossy())).unwrap();
        assert_eq!(chosen.server_exe, second_exe);
        let installed = adapter.import(&chosen, &plinth_engines::adapter::NoProgress).unwrap();
        assert_eq!(installed.server_exe, second_exe);
        assert_eq!(installed.build.version, "120a");
    }

    #[test]
    fn the_parameters_screen_options_become_the_launch_tuning_and_an_empty_one_adds_nothing() {
        let (id, o) = preset_from(&json!({"preset": "balanced", "ctx": 8192, "ngl": 99}));
        assert_eq!((id, o.context, o.gpu_layers), (PresetId::Balanced, Some(8192), None));
        assert_eq!(o.tuning, Tuning::default(), "an empty control is Plinth's default");
        let (_, o) = preset_from(&json!({"preset": "long_context", "kv": "q8_0", "fa": "on", "batch": 1024, "threads": 6, "parallel": 2}));
        assert_eq!(
            o.tuning,
            Tuning { cache_type: Some(CacheType::Q8_0), flash_attn: Some(true), batch: Some(1024), threads: Some(6), parallel: Some(2), ..Default::default() }
        );
        // a set saved by an older build from the decorative controls (f16, on, 512, 8) is honoured, not dropped
        let (_, o) = preset_from(&json!({"kv": "f16", "fa": true, "batch": 512, "threads": 8}));
        assert_eq!((o.tuning.cache_type, o.tuning.flash_attn, o.tuning.batch, o.tuning.threads), (Some(CacheType::F16), Some(true), Some(512), Some(8)));
        // the Strata-family options come from the same screen; 0 is a real value there and an empty box is none
        let (_, o) = preset_from(&json!({"vram_reserve_mib": 0, "conversation_cache_mib": 4096, "pool_workers": 0, "prefill": 512, "ram_keep_gib": 3}));
        assert_eq!(
            (o.tuning.vram_reserve_mib, o.tuning.conversation_cache_mib, o.tuning.pool_workers, o.tuning.prefill, o.tuning.ram_keep_gib),
            (Some(0), Some(ConversationCache::Mib(4096)), Some(0), Some(512), Some(3))
        );
        // the conversation cache also takes `auto`, saved by hand or typed into the text box, and a box holding a number still
        // means that number (the field is text so that `auto` renders as itself)
        assert_eq!(preset_from(&json!({"conversation_cache_mib": "auto"})).1.tuning.conversation_cache_mib, Some(ConversationCache::Auto));
        assert_eq!(preset_from(&json!({"conversation_cache_mib": "2048"})).1.tuning.conversation_cache_mib, Some(ConversationCache::Mib(2048)));
        assert_eq!(preset_from(&json!({"conversation_cache_mib": ""})).1.tuning.conversation_cache_mib, None);
        // the projector's own choice is a switch of its own: on, off, or nothing at all (never "off because it is empty")
        let (_, o) = preset_from(&json!({"projector_on_cpu": "on"}));
        assert_eq!(o.tuning.projector_on_cpu, Some(true));
        let (_, o) = preset_from(&json!({"projector_on_cpu": "off"}));
        assert_eq!(o.tuning.projector_on_cpu, Some(false));
        // the Strata GGUF route's reader options: mapped experts on/off, the reader's CPU/GPU word, and the per-picture image limit
        // (0 is the engine's own no-limit word, so it is kept; an empty box is Plinth's default, never a zero)
        let (_, o) = preset_from(&json!({"mmap_experts": "off", "vision_gpu": "gpu", "vision_max_tokens": 0}));
        assert_eq!((o.tuning.mmap_experts, o.tuning.vision_gpu, o.tuning.vision_max_tokens), (Some(false), Some(true), Some(0)));
        assert_eq!(preset_from(&json!({"mmap_experts": "on"})).1.tuning.mmap_experts, Some(true));
        assert_eq!(preset_from(&json!({"vision_gpu": "cpu"})).1.tuning.vision_gpu, Some(false));
        let (_, o) = preset_from(&json!({"mmap_experts": "", "vision_gpu": "", "vision_max_tokens": ""}));
        assert_eq!((o.tuning.mmap_experts, o.tuning.vision_gpu, o.tuning.vision_max_tokens), (None, None, None));
        // empty or null is no setting, never a zero
        let (_, o) = preset_from(&json!({"threads": "", "batch": null, "kv": "", "fa": "", "projector_on_cpu": ""}));
        assert_eq!(o.tuning, Tuning::default());
        // speculative decoding: PolyStrata's own words, and the default is auto (nothing set means the engine's own behaviour);
        // off is a choice of its own and is kept, because it is the only one that tells the engine not to draft
        assert_eq!(preset_from(&json!({"drafting": "mtp"})).1.tuning.drafting, Some(Drafting::Mtp));
        assert_eq!(preset_from(&json!({"drafting": "auto"})).1.tuning.drafting, Some(Drafting::Auto));
        assert_eq!(preset_from(&json!({"drafting": "off"})).1.tuning.drafting, Some(Drafting::Off));
        assert_eq!(preset_from(&json!({"drafting": ""})).1.tuning.drafting, None);
        assert_eq!(preset_from(&json!({"drafting": "dflash2"})).1.tuning.drafting, None);
        // and nothing set is Plinth's default, which PolyStrata reads as auto rather than off
        assert_eq!(Tuning::default().drafting.unwrap_or_default(), Drafting::Auto);
        // which graphics cards: auto and an empty control are the same (every card), a number list is a choice, `cpu` is another
        assert_eq!(preset_from(&json!({"devices": "auto"})).1.tuning.devices, Some(plinth_engines::Devices::Auto));
        assert_eq!(preset_from(&json!({"devices": ""})).1.tuning.devices, None);
        assert_eq!(preset_from(&json!({"devices": [0, 1]})).1.tuning.devices, Some(plinth_engines::Devices::Cards(vec![0, 1])));
        assert_eq!(preset_from(&json!({"devices": "0,1"})).1.tuning.devices, Some(plinth_engines::Devices::Cards(vec![0, 1])));
        assert_eq!(preset_from(&json!({"devices": "cpu"})).1.tuning.devices, Some(plinth_engines::Devices::Cpu));
    }

    /// Issue #163: an explicit switch stops a live engine, starts on a free page, and is busy while another start or
    /// stop is in flight. A failed start leaves no process, so the next switch starts without a stop as well.
    #[test]
    fn a_switch_stops_a_live_engine_starts_a_free_page_and_is_busy_while_loading() {
        assert_eq!(switch_action("running"), Ok(SwitchAction::StopThenStart));
        assert_eq!(switch_action("stopped"), Ok(SwitchAction::Start));
        assert_eq!(switch_action("error"), Ok(SwitchAction::Start), "a failed start holds no process");
        assert_eq!(switch_action("starting"), Err("starting"), "a load in flight is busy");
        assert_eq!(switch_action("stopping"), Err("stopping"), "a stop in flight is busy");
        // A failed stop leaves the page on `error` while the adopted runner still owns the
        // process/port/locks: every start path must still stop that actual adoption first.
        assert!(stop_before_start(false, true), "error page with a live adopted publication must retry stop");
        assert!(stop_before_start(true, false), "a running native model still stops before the switch");
        assert!(!stop_before_start(false, false), "a genuinely free page starts directly");
    }

    /// Issue #378: the context saved on the tuning screen before a model was downloaded used to reach only the
    /// Studio's Start. The Prepare page's own start passed no set at all, so its engine (the first one a person sees)
    /// ran with Plinth's own length while the same save changed every later start. Both starts now read the same map
    /// through this mapping, and a set saved for another selection is never borrowed.
    #[test]
    fn the_prepare_pages_start_reads_the_same_saved_parameter_set_as_the_studio() {
        let ui = json!({"presets": {"acme/twin": {"model-Q4_K_M.gguf": {"ctx": 6144, "ngl": 99}}}});
        let saved = crate::real::settings::preset_for(&ui, "acme/twin", "model-Q4_K_M.gguf");
        assert_eq!(preset_from(&saved).1.context, Some(6144), "the Prepare page's start now carries the saved set");
        assert_eq!(preset_from(&Value::Null).1.context, None, "the old argument: Plinth's own context, not the saved one");
        assert_eq!(preset_from(&crate::real::settings::preset_for(&ui, "acme/other", "model-Q4_K_M.gguf")).1.context, None);
    }

    #[test]
    fn the_extra_arguments_of_the_parameters_screen_are_one_argv_list() {
        // a list as the screen saves it (one element per argument)
        let (_, o) = preset_options(&json!({"extra_args": ["--temp", "0.7", "-n", "512"]})).unwrap();
        assert_eq!(o.extra_args, ["--temp", "0.7", "-n", "512"]);
        // absent, empty and null are all "no extra arguments"
        for v in [json!({}), json!({"extra_args": []}), json!({"extra_args": null}), json!({"extra_args": ""})] {
            assert_eq!(preset_options(&v).unwrap().1.extra_args, Vec::<String>::new(), "{v}");
        }
        // a lone typed string is split the same way the field splits it (quotes group one element)
        let (_, o) = preset_options(&json!({"extra_args": "--temp 0.7 --prompt \"a b\""})).unwrap();
        assert_eq!(o.extra_args, ["--temp", "0.7", "--prompt", "a b"]);
        // a shell character, a non-text element and a wrong type are refused whole, with the reason named
        let e = preset_options(&json!({"extra_args": ["a&b"]})).unwrap_err();
        assert!(e.contains("shell"), "{e}");
        assert!(preset_options(&json!({"extra_args": [7]})).is_err());
        assert!(preset_options(&json!({"extra_args": 7})).is_err());
    }
    /// A found build that fails its start-up test must leave the current build in place; only a pass moves the active pointer
    /// (and a build this call made, then rejected, is removed again).
    #[test]
    fn a_found_build_that_fails_its_start_up_test_leaves_the_current_build_active() {
        let t = tempfile::tempdir().unwrap();
        let lib = EngLibrary::new(t.path());
        let current = lib.build_dir(EngineId::LlamaCpp, "b100-cuda");
        std::fs::create_dir_all(&current).unwrap();
        plinth_engines::active::write(&lib, EngineId::LlamaCpp, "b100-cuda", None, "the current build").unwrap();
        let stage = tempfile::tempdir_in(t.path()).unwrap();
        let dest = EngLibrary::new(stage.path()).build_dir(EngineId::LlamaCpp, "b200-cuda");
        std::fs::create_dir_all(&dest).unwrap();
        let build = InstalledBuild {
            build: BuildRef { engine: EngineId::LlamaCpp, version: "b200".into(), backend: Backend::Cuda12 },
            root: dest.clone(),
            bin_dir: dest.clone(),
            server_exe: dest.join("llama-server.exe"),
            mode: plinth_engines::InstallMode::Hardlinked,
            commit: None,
            components: Default::default(),
        };
        let failed = plinth_engines::update::smoke::SmokeReport {
            passed: false,
            kind: plinth_engines::update::smoke::SmokeKind::VersionAndHealth,
            version_line: None,
            model: None,
            steps: vec![],
            failure: Some("it did not start".into()),
            failure_code: None,
            elapsed_ms: 5,
            log_dir: t.path().join("logs"),
        };
        let out = switch_after_smoke(&lib, EngineId::LlamaCpp, build.clone(), &failed, Some("b100-cuda".into()), true);
        assert_eq!(out["ok"], false, "{out}");
        assert_eq!(plinth_engines::active::read(&lib, EngineId::LlamaCpp).unwrap().active, "b100-cuda");
        assert!(!lib.build_dir(EngineId::LlamaCpp, "b200-cuda").exists(), "a failed build is never published");

        std::fs::create_dir_all(&dest).unwrap();
        let build = InstalledBuild { root: dest.clone(), ..build };
        let passed = plinth_engines::update::smoke::SmokeReport { passed: true, failure: None, ..failed };
        let out = switch_after_smoke(&lib, EngineId::LlamaCpp, build, &passed, Some("b100-cuda".into()), true);
        assert_eq!(out["ok"], true, "{out}");
        let now = plinth_engines::active::read(&lib, EngineId::LlamaCpp).unwrap();
        assert_eq!(now.active, "b200-cuda");
        assert_eq!(now.previous.as_deref(), Some("b100-cuda"), "the build replaced is remembered for a rollback");
    }

    /// Issue #179: the factory behind the management API builds an adapter for every engine (the person's own scan
    /// folders and downloader), and refuses every engine alike once the app is gone.
    #[test]
    fn the_management_factory_builds_every_engine_and_refuses_them_all_when_the_app_is_gone() {
        let t = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(t.path()));
        let factory = management_factory(app.clone(), t.path().to_path_buf());
        for id in EngineId::ALL {
            let a = factory(id).unwrap_or_else(|e| panic!("{id} must build through the management factory: {e}"));
            assert_eq!(a.id(), id);
        }
        drop(factory);
        drop(app);
        // a fresh factory whose weak reference has no strong one left behind it
        let factory = {
            let app = Arc::new(App::for_test(t.path()));
            management_factory(app, t.path().to_path_buf())
        };
        for id in EngineId::ALL {
            matches!(factory(id), Err(plinth_engines::Error::Unsupported(_)));
        }
    }

    /// Issue #291 (the report's extra pitfall): a launch profile is stored in the model's own folder inside the model
    /// library, so a start that resolved a file the library does not list has no model to read the profile from. The
    /// refusal names the profile and the file and keeps the profile on disk: another file is never given this model's
    /// options, and a model imported into the library finds its profile again.
    #[test]
    fn a_named_profile_for_a_file_the_library_does_not_list_names_both_and_keeps_the_profile() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Remote").join("imported");
        let source = d.path().join("elsewhere");
        let kept = source.join("Remote-Q8_0.gguf");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(&kept, [9u8; 4096]).unwrap();
        std::fs::create_dir_all(&rev).unwrap();
        let sidecar = json!({
            "schema": 1, "source_folder": source, "imported_unix": 0,
            "referenced": [{ "path": "Remote-Q8_0.gguf", "absolute": kept, "size": 4096, "sha256": "" }],
        });
        std::fs::write(rev.join(plinth_runtime::library::IMPORT_SIDECAR), serde_json::to_vec(&sidecar).unwrap()).unwrap();
        let lib = EngLibrary::new(&library);
        let id = "local/Remote/imported/Remote-Q8_0.gguf";
        ModelStore::new(&lib)
            .update(id, |m| {
                m.profiles = vec![serde_json::from_value(json!({ "name": "128k-q8", "context": 65536 })).unwrap()];
                m.default_profile = Some("128k-q8".into());
                Ok(())
            })
            .unwrap();

        // The file the model folder lists keeps the model's identity, so its default profile is the launch's.
        assert_eq!(plinth_engines::manage::model_id_of_file(&lib, &kept).as_deref(), Some(id), "an import in place answers for its own file");
        assert_eq!(resolve_launch(&lib, id, None, false).unwrap().options.context, Some(65536), "the default profile applies");
        // A file beside the source that the import did not reference is not this model: no id, so no profile.
        let beside = source.join("Remote-MTP-Q8_0.gguf");
        std::fs::write(&beside, [8u8; 512]).unwrap();
        assert_eq!(plinth_engines::manage::model_id_of_file(&lib, &beside), None, "a file the library does not list has no library id");
        let saved_file = rev.join(plinth_engines::modelmeta::FILE_NAME);
        let saved_before = std::fs::read(&saved_file).unwrap();
        let u = profile_not_in_library("128k-q8", &beside);
        assert_eq!(u.coded.code, Code::ProfileNotInLibrary);
        assert_eq!(u.coded.params["profile"], json!("128k-q8"));
        assert_eq!(u.coded.params["file"], json!(beside.display().to_string()), "the sentence names the file the start resolved");
        assert!(u.next.iter().any(|n| n.1 == "choose_file"), "the sentence offers the models page: {:?}", u.next);
        // and the saved profile is still there, exactly as saved: nothing was deleted or rewritten
        assert_eq!(ModelStore::new(&lib).get(id).unwrap().default_profile.as_deref(), Some("128k-q8"));
        assert_eq!(std::fs::read(&saved_file).unwrap(), saved_before, "the saved settings file is byte-for-byte unchanged");
        assert_eq!(std::fs::read(&beside).unwrap(), [8u8; 512], "the unlisted source file is unchanged too");
    }

    fn write_fixture(path: &Path, bytes: impl AsRef<[u8]>) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, bytes).unwrap();
    }

    fn sha256_bytes(bytes: &[u8]) -> String {
        plinth_core::hash::sha256_bytes(bytes)
    }

    fn fixture_control(scan: &Path) {
        let ctl = scan.join("terminal");
        write_fixture(&ctl.join("serve/server.py"), b"# synthetic control fixture, never a server\n");
        write_fixture(&ctl.join("tools/strata_tokenizer.py"), b"# synthetic tokenizer fixture, never run\n");
        write_fixture(&ctl.join("python/python.exe"), b"SYNTHETIC-python-not-an-executable\n");
        write_fixture(&ctl.join("python/bin/python"), b"SYNTHETIC-python-not-an-executable\n");
        write_fixture(
            &ctl.join("BUNDLE.json"),
            json!({"schema_version": 1, "component": "strata-control", "version": "0.1.77"}).to_string().as_bytes(),
        );
    }

    fn make_q4_fixture(scan: &Path, version: &str, tag: &str) -> PathBuf {
        let d = scan.join("pkg");
        let q4 = format!("SYNTHETIC strata-q4-lite.exe {version} {tag}\n").into_bytes();
        let gguf = format!("SYNTHETIC strata.exe {version} {tag}\n").into_bytes();
        let build = json!({"version": version, "backend": "cuda12", "commit": format!("fixture-q4-{tag}")});
        let build_bytes = serde_json::to_vec_pretty(&build).unwrap();
        write_fixture(&d.join("strata-q4-lite.exe"), &q4);
        write_fixture(&d.join("strata.exe"), &gguf);
        write_fixture(&d.join("BUILD.json"), &build_bytes);
        let manifest = json!({
            "version": version, "backend": "cuda12",
            "files": [
                {"path": "strata-q4-lite.exe", "bytes": q4.len(), "sha256": sha256_bytes(&q4)},
                {"path": "strata.exe", "bytes": gguf.len(), "sha256": sha256_bytes(&gguf)},
            ],
        });
        write_fixture(&d.join("engine-component.json"), serde_json::to_vec_pretty(&manifest).unwrap());
        fixture_control(scan);
        d
    }

    fn make_upstream_fixture(scan: &Path, version: &str, tag: &str) -> PathBuf {
        let d = scan.join("pkg");
        let exe = format!("SYNTHETIC strata.exe {version} {tag}\n").into_bytes();
        let build = json!({"version": version, "backend": "cuda12", "commit": format!("fixture-up-{tag}")});
        let build_bytes = serde_json::to_vec_pretty(&build).unwrap();
        write_fixture(&d.join("strata.exe"), &exe);
        write_fixture(&d.join("BUILD.json"), &build_bytes);
        let manifest = json!({
            "schema_version": 2, "id": "strata-engine", "name": "strata-engine",
            "version": version, "platform": "windows-x86_64", "backend": "cuda", "variant": "cuda12",
            "entrypoint": "strata.exe",
            "files": [
                {"path": "strata.exe", "bytes": exe.len(), "sha256": sha256_bytes(&exe)},
                {"path": "BUILD.json", "bytes": build_bytes.len(), "sha256": sha256_bytes(&build_bytes)},
            ],
            "signature": {"alg": "ed25519", "key_id": "fixture", "value": "AAAA"},
        });
        write_fixture(&d.join("engine-component.json"), serde_json::to_vec_pretty(&manifest).unwrap());
        fixture_control(scan);
        d
    }

    fn discover_fixture(scan: &Path, lib: &Path) -> Vec<FoundBuild> {
        StrataAdapter::new(plinth_engines::Library::new(lib))
            .with_scan_dir(scan.to_path_buf(), "test folder")
            .discover_existing()
    }

    fn import_fixture(scan: &Path, lib: &Path) -> InstalledBuild {
        let a = StrataAdapter::new(plinth_engines::Library::new(lib)).with_scan_dir(scan.to_path_buf(), "test folder");
        let found = a.discover_existing();
        assert_eq!(found.len(), 1, "fixture discovery: {found:?}");
        a.import(&found[0], &plinth_engines::adapter::NoProgress).unwrap()
    }

    fn tree_snapshot(root: &Path) -> std::collections::BTreeMap<String, (u64, String)> {
        fn walk(base: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, (u64, String)>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(base, &p, out);
                } else if let Ok(bytes) = std::fs::read(&p) {
                    out.insert(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), (bytes.len() as u64, sha256_bytes(&bytes)));
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn passed_smoke(log_dir: &Path) -> plinth_engines::update::smoke::SmokeReport {
        plinth_engines::update::smoke::SmokeReport {
            passed: true,
            kind: plinth_engines::update::smoke::SmokeKind::VersionAndHealth,
            version_line: Some("staged candidate passed".into()),
            model: None,
            steps: Vec::new(),
            failure: None,
            failure_code: None,
            elapsed_ms: 1,
            log_dir: log_dir.to_path_buf(),
        }
    }

    fn make_winner_with_passing_startup(scan: &Path, lib: &Path, version: &str, tag: &str) -> InstalledBuild {
        let existing = import_fixture(scan, lib);
        let control = existing.root.join("control");
        write_fixture(&control.join("serve/server.py"), b"# synthetic control fixture, never a server\n");
        #[cfg(windows)]
        let script_name = "run.cmd";
        #[cfg(not(windows))]
        let script_name = "run-strata";
        let script = existing.root.join(script_name);
        #[cfg(windows)]
        write_fixture(
            &script,
            format!("@echo off\r\nif \"%1\"==\"--version\" (echo {version} & exit /b 0)\r\nexit /b 1\r\n").as_bytes(),
        );
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            write_fixture(
                &script,
                format!("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo {version}; exit 0; fi\nexit 1\n").as_bytes(),
            );
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut rec: Value = serde_json::from_slice(&std::fs::read(existing.root.join("engine.json")).unwrap()).unwrap();
        rec["server_exe"] = json!(script_name);
        rec["bin_dir"] = json!("");
        rec["components"] = json!({"control_dir": control.display().to_string()});
        write_fixture(&existing.root.join("engine.json"), serde_json::to_vec_pretty(&rec).unwrap());
        let _ = tag;
        plinth_engines::engine_build::installed_from(&existing.root).unwrap()
    }

    /// The same-shape branch must not reuse an installed Strata build from another folder (different executable
    /// identity) while reporting success for the selected folder. The typed package-shape refusal is kept, and the
    /// same folder still reuses its hardlinked build idempotently without touching it.
    #[test]
    fn a_different_same_shape_strata_folder_is_refused_instead_of_reusing_another_installed_build() {
        let t = tempfile::tempdir().unwrap();
        let lib = plinth_engines::Library::new(t.path().join("lib"));
        let scan_a = t.path().join("scan-a");
        make_q4_fixture(&scan_a, "0.1.81", "a");
        let found_a = discover_fixture(&scan_a, lib.root());
        assert_eq!(found_a.len(), 1, "{found_a:?}");
        let installed = import_fixture(&scan_a, lib.root());
        let installed_before = tree_snapshot(&installed.root);
        let active_before = plinth_engines::active::write(&lib, EngineId::Strata, "0.1.81-cuda12", Some("0.1.80-cuda12"), "before").unwrap();

        // The same folder (its imported hardlink has the same file identity) is an idempotent reuse.
        let same = existing_found_build(EngineId::Strata, installed.clone(), &found_a[0]).unwrap();
        assert_eq!(same.root, installed.root);

        // Another same-shape folder with the same version/backend is a different build: refuse it, do not test/activate
        // the existing one and report success for this folder.
        let scan_b = t.path().join("scan-b");
        make_q4_fixture(&scan_b, "0.1.81", "b");
        let found_b = discover_fixture(&scan_b, lib.root());
        assert_eq!(found_b.len(), 1, "{found_b:?}");
        let b_before = tree_snapshot(&found_b[0].root);
        let err = existing_found_build(EngineId::Strata, installed.clone(), &found_b[0]).unwrap_err();
        assert_eq!(err.coded.code, Code::InvalidRequest, "{err:?}");
        assert!(
            err.coded.params["detail"].as_str().is_some_and(|d| d.contains("already installed")),
            "{err:?}"
        );

        // A different package shape still gets the typed ImportConflict (Unsupported code), before the identity check.
        let scan_up = t.path().join("scan-up");
        make_upstream_fixture(&scan_up, "0.1.81", "up");
        let found_up = discover_fixture(&scan_up, lib.root());
        assert_eq!(found_up.len(), 1, "{found_up:?}");
        let err = existing_found_build(EngineId::Strata, installed.clone(), &found_up[0]).unwrap_err();
        assert_eq!(err.coded.code, Code::Unsupported, "{err:?}");
        let detail = err.coded.params["detail"].as_str().unwrap_or_default();
        assert!(detail.contains("already in the library") && detail.contains("q4-lite") && detail.contains("strata-engine"), "{detail}");

        assert_eq!(tree_snapshot(&installed.root), installed_before, "the installed build and its references must be untouched");
        assert_eq!(tree_snapshot(&found_b[0].root), b_before, "the selected source folder must be untouched");
        let active_after = plinth_engines::active::read(&lib, EngineId::Strata).unwrap();
        assert_eq!(active_after.active, active_before.active, "a refused folder never changes the active build");
        assert_eq!(active_after.previous, active_before.previous);
    }

    /// A selected-folder fixture whose own executable (and control Python probe) is a real script that either
    /// passes `--version`/`-c` or fails the version probe with exit 2. The same source folder is imported both
    /// as the desktop's staged candidate and as a concurrent winner, so both hardlink the same file identity.
    fn make_script_fixture(scan: &Path, lib: &Path, version: &str, pass: bool) -> (FoundBuild, PathBuf) {
        let package = make_upstream_fixture(scan, version, if pass { "script-pass" } else { "script-fail" });
        #[cfg(windows)]
        let script_name = "runner.cmd";
        #[cfg(not(windows))]
        let script_name = "runner";
        let script = package.join(script_name);
        #[cfg(windows)]
        {
            let body = if pass {
                format!("@echo off\r\nif \"%1\"==\"--version\" (echo fake {version} %~dp0 & exit /b 0)\r\nif \"%1\"==\"-c\" (echo 3 & exit /b 0)\r\nexit /b 1\r\n")
            } else {
                format!("@echo off\r\nif \"%1\"==\"--version\" (echo fake wrong & exit /b 2)\r\nif \"%1\"==\"-c\" (echo 3 & exit /b 0)\r\nexit /b 1\r\n")
            };
            write_fixture(&script, body.as_bytes());
        }
        #[cfg(not(windows))]
        {
            use std::os::unix::fs::PermissionsExt;
            let body = if pass {
                format!("#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"fake {version} $0\"; exit 0; fi\nif [ \"$1\" = \"-c\" ]; then echo 3; exit 0; fi\nexit 1\n")
            } else {
                "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"fake wrong\"; exit 2; fi\nif [ \"$1\" = \"-c\" ]; then echo 3; exit 0; fi\nexit 1\n".to_string()
            };
            write_fixture(&script, body.as_bytes());
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut found = discover_fixture(scan, lib);
        assert_eq!(found.len(), 1, "{found:?}");
        let mut f = found.remove(0);
        f.server_exe = script.clone();
        f.components.insert("python".into(), script);
        (f, package)
    }

    fn import_given(scan: &Path, lib: &Path, found: &FoundBuild) -> InstalledBuild {
        let a = StrataAdapter::new(plinth_engines::Library::new(lib)).with_scan_dir(scan.to_path_buf(), "test folder");
        a.import(found, &plinth_engines::adapter::NoProgress).unwrap()
    }

    /// r4972460547 coverage kept on the selected build itself: the concurrent winner is the same selected
    /// folder's build (same executable identity), but its own start-up probe fails. The staged candidate's
    /// passed report cannot stand in for the winner; nothing is activated and every byte stays in place.
    #[test]
    fn a_reused_same_shape_winner_must_pass_its_own_startup_test_before_activation() {
        let t = tempfile::tempdir().unwrap();
        let real = plinth_engines::Library::new(t.path().join("lib"));
        let scan_a = t.path().join("scan-a");
        let (found, _package) = make_script_fixture(&scan_a, real.root(), "0.1.81", false);
        let source_before = tree_snapshot(&scan_a);
        let active_before = plinth_engines::active::write(&real, EngineId::Strata, "0.1.80-cuda12", Some("0.1.79-cuda12"), "before").unwrap();
        let active_file = real.engines_dir(EngineId::Strata).join("active.json");
        let active_bytes = std::fs::read(&active_file).unwrap();

        let stage_root = t.path().join("stage-lib");
        let staged = import_given(&scan_a, &stage_root, &found);
        let staged_root = staged.root.clone();
        let winner = import_given(&scan_a, real.root(), &found);
        assert!(same_found_executable(&winner, &found), "the concurrent winner is the selected build's own file identity");
        let winner_before = tree_snapshot(&winner.root);

        let (published, smoke) = publish_staged_strata_after_test(
            &real,
            real.root(),
            staged,
            &found,
            passed_smoke(&stage_root.join("logs")),
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(published.root, winner.root, "a same-identity publication reuses the selected build's winner");
        assert!(!smoke.passed, "the returned winner must pass its own start-up test, not borrow the staged pass: {smoke:?}");
        assert!(smoke.failure.is_some(), "the failed start-up test carries its reason: {smoke:?}");

        let out = switch_after_smoke(
            &real,
            EngineId::Strata,
            published,
            &smoke,
            Some(active_before.active.clone()),
            false,
        );
        assert_eq!(out["ok"], json!(false), "{out}");
        let active_after = plinth_engines::active::read(&real, EngineId::Strata).unwrap();
        assert_eq!(active_after.active, active_before.active, "a winner failing its own test never becomes active");
        assert_eq!(active_after.previous, active_before.previous);
        assert_eq!(std::fs::read(&active_file).unwrap(), active_bytes, "active.json bytes are untouched");
        assert_eq!(tree_snapshot(&winner.root), winner_before, "the existing winner and its references are unchanged");
        assert_eq!(tree_snapshot(&scan_a), source_before, "the selected source folder is unchanged");
        assert!(staged_root.is_dir(), "the publish guard did not move or delete the staged folder");
    }

    /// A different same-shape winner that is healthy (would pass its own start-up test) must be refused on
    /// the concurrent return path with exactly the same identity decision as when that winner already existed
    /// before the desktop selection. Active pointer, winner/references and both source folders stay untouched.
    #[test]
    fn a_different_healthy_same_shape_winner_is_refused_like_a_preexisting_one() {
        let t = tempfile::tempdir().unwrap();
        let real = plinth_engines::Library::new(t.path().join("lib"));
        let scan_b = t.path().join("scan-b");
        make_upstream_fixture(&scan_b, "0.1.81", "winner");
        let winner = make_winner_with_passing_startup(&scan_b, real.root(), "0.1.81", "winner");
        let winner_before = tree_snapshot(&winner.root);
        let source_b_before = tree_snapshot(&scan_b);
        plinth_engines::active::write(&real, EngineId::Strata, "0.1.80-cuda12", Some("0.1.79-cuda12"), "before").unwrap();
        let active_file = real.engines_dir(EngineId::Strata).join("active.json");
        let active_bytes = std::fs::read(&active_file).unwrap();

        let scan_a = t.path().join("scan-a");
        make_upstream_fixture(&scan_a, "0.1.81", "staged");
        let found_a = discover_fixture(&scan_a, real.root());
        assert_eq!(found_a.len(), 1, "{found_a:?}");
        let source_a_before = tree_snapshot(&scan_a);
        let stage_root = t.path().join("stage-lib");
        let staged = import_given(&scan_a, &stage_root, &found_a[0]);
        let staged_root = staged.root.clone();
        let staged_before = tree_snapshot(&staged_root);

        // Pre-existing path: the different same-shape build is refused by the shared identity decision.
        let pre = existing_found_build(EngineId::Strata, winner.clone(), &found_a[0]).unwrap_err();
        assert_eq!(pre.coded.code, Code::InvalidRequest, "{pre:?}");
        let pre_detail = pre.coded.params["detail"].as_str().unwrap_or_default().to_string();
        assert!(pre_detail.contains("already installed"), "{pre:?}");

        // Concurrent return path: exactly the same refusal, before any smoke test or activation of the winner.
        let err = publish_staged_strata_after_test(
            &real,
            real.root(),
            staged,
            &found_a[0],
            passed_smoke(&stage_root.join("logs")),
            &|_, _| {},
        )
        .expect_err("a different healthy same-shape concurrent winner must be refused, not tested and activated");
        assert_eq!(err.coded.code, pre.coded.code, "pre-existing and concurrent refusals use the same error: {err:?}");
        assert_eq!(err.coded.params["detail"], json!(pre_detail), "the same identity refusal sentence: {err:?}");

        let active_after = plinth_engines::active::read(&real, EngineId::Strata).unwrap();
        assert_eq!(active_after.active, "0.1.80-cuda12", "a refused concurrent winner never changes the active build");
        assert_eq!(active_after.previous.as_deref(), Some("0.1.79-cuda12"));
        assert_eq!(std::fs::read(&active_file).unwrap(), active_bytes, "active.json bytes are untouched");
        assert_eq!(tree_snapshot(&winner.root), winner_before, "the existing healthy winner and its references are untouched");
        assert_eq!(tree_snapshot(&scan_b), source_b_before, "the winner's source folder is untouched");
        assert_eq!(tree_snapshot(&scan_a), source_a_before, "the selected source folder is untouched");
        assert!(staged_root.is_dir(), "the refused staged folder is not moved or deleted");
        assert_eq!(tree_snapshot(&staged_root), staged_before, "the staged folder is byte-for-byte untouched");
    }

    /// Positive same-identity concurrent path: the selected folder's own winner passes its own start-up test;
    /// the smoke report names the winner's executable folder (not the staged candidate) and activation keeps
    /// the previous active pointer for rollback while leaving the winner/references and source unchanged.
    #[test]
    fn a_same_identity_same_shape_winner_is_tested_itself_and_activated() {
        let t = tempfile::tempdir().unwrap();
        let real = plinth_engines::Library::new(t.path().join("lib"));
        let scan_a = t.path().join("scan-a");
        let (found, _package) = make_script_fixture(&scan_a, real.root(), "0.1.81", true);
        let source_before = tree_snapshot(&scan_a);
        plinth_engines::active::write(&real, EngineId::Strata, "0.1.80-cuda12", Some("0.1.79-cuda12"), "before").unwrap();

        let stage_root = t.path().join("stage-lib");
        let staged = import_given(&scan_a, &stage_root, &found);
        let staged_root = staged.root.clone();
        let winner = import_given(&scan_a, real.root(), &found);
        assert!(same_found_executable(&winner, &found), "the concurrent winner has the selected build's file identity");
        let winner_before = tree_snapshot(&winner.root);

        let (published, smoke) = publish_staged_strata_after_test(
            &real,
            real.root(),
            staged,
            &found,
            passed_smoke(&stage_root.join("logs")),
            &|_, _| {},
        )
        .unwrap();
        assert_eq!(published.root, winner.root);
        assert!(smoke.passed, "the final winner passed its own start-up test: {smoke:?}");
        let line = smoke.version_line.as_deref().unwrap_or_default().replace('\\', "/").to_lowercase();
        let winner_dir = winner.root.to_string_lossy().replace('\\', "/").to_lowercase();
        let staged_dir = staged_root.to_string_lossy().replace('\\', "/").to_lowercase();
        assert!(line.contains(&winner_dir), "the smoke report comes from the winner's own executable, not the staged folder: {smoke:?}");
        assert!(!line.contains(&staged_dir), "the staged candidate's execution folder must not appear in the winner smoke report: {smoke:?}");
        assert_eq!(smoke.log_dir, real.root().join("logs").join("found").join("0.1.81-cuda12"));

        let out = switch_after_smoke(&real, EngineId::Strata, published, &smoke, Some("0.1.80-cuda12".into()), false);
        assert_eq!(out["ok"], json!(true), "{out}");
        assert_eq!(out["active"], json!("0.1.81-cuda12"), "{out}");
        assert_eq!(out["build"]["root"], json!(winner.root.display().to_string()), "{out}");
        let active = plinth_engines::active::read(&real, EngineId::Strata).unwrap();
        assert_eq!(active.active, "0.1.81-cuda12");
        assert_eq!(active.previous.as_deref(), Some("0.1.80-cuda12"), "the build replaced is remembered for rollback");
        assert_eq!(tree_snapshot(&winner.root), winner_before, "activation only writes the pointer; the winner folder is unchanged");
        assert_eq!(tree_snapshot(&scan_a), source_before, "the selected source folder is unchanged");
        assert!(staged_root.is_dir(), "the staged folder was not moved or deleted by reuse");
    }
}
