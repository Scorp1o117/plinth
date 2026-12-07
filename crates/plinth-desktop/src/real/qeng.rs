//! Strata (native pack and GGUF-derived), PolyStrata and Basalt through plinth-engines.
//! All three were verified with one model only (Qwen4-35B-A3B from SC117); a model outside that set is
//! planned with a warning and the engine decides, and this module refuses only what cannot be built
//! (a missing file the engine reads).
//!
//! Install and prepare are blocking calls in plinth-engines. They run in `spawn_blocking`, report through `Progress`
//! (events out, `cancelled()` in) and are watched by the size guard.

use super::{
    errors::{self, m, mp, ui, UiErr},
    guard::{self, Big},
    hw::engine_facts,
    prepare::{ev, ev_err},
    state::{gb, App, PlanRec, TaskCtl},
};
use plinth_engines::{
    adapter::{EngineAdapter, Progress, ProgressEvent},
    basalt::{self, BasaltAdapter},
    download::{Downloader, RuntimeDownloader},
    install,
    polystrata::{self, PolyStrataAdapter},
    strata::{self, StrataAdapter},
    Backend, BuildRef, EngineId, FoundBuild, HardwareFacts, InstalledBuild, LaunchOptions, Library as EngLibrary, ModelFiles, PrepPlan, Support, SupportLevel,
};
use plinth_core::msg::{Code, Coded};
use plinth_runtime::DownloaderConfig;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
    time::Duration,
};
use tauri::AppHandle;

pub const Q4: [EngineId; 3] = [EngineId::Strata, EngineId::Polystrata, EngineId::Basalt];

pub fn is_q4(engine: &str) -> bool {
    matches!(engine, "strata" | "polystrata" | "basalt")
}

pub fn engine_id(s: &str) -> Option<EngineId> {
    s.parse().ok()
}

pub fn label(id: EngineId) -> &'static str {
    match id {
        EngineId::LlamaCpp => "llama.cpp",
        EngineId::Strata => "Strata",
        EngineId::Polystrata => "PolyStrata",
        EngineId::Basalt => "Basalt",
    }
}

/// The Basalt gate is gone: nothing here reads a switch or `PLINTH_EXPERIMENTAL`.

fn downloader(app: &App, root: &Path) -> Option<Arc<dyn Downloader>> {
    RuntimeDownloader::with_config(root, DownloaderConfig::from_settings(&app.settings())).ok().map(|d| Arc::new(d) as Arc<dyn Downloader>)
}

/// An adapter for one of the three. Build it inside `spawn_blocking` (the downloader owns a blocking runtime).
pub fn make(app: &App, root: &Path, id: EngineId) -> Result<Arc<dyn EngineAdapter>, UiErr> {
    let lib = EngLibrary::new(root);
    let dl = downloader(app, root);
    let scans = super::engine::scan_dirs(app);
    let origin = "a folder you chose";
    Ok(match id {
        EngineId::Strata => {
            let mut a = StrataAdapter::new(lib);
            if let Some(d) = dl {
                a = a.with_downloader(d);
            }
            for s in scans {
                a = a.with_scan_dir(s, origin);
            }
            Arc::new(a)
        }
        EngineId::Polystrata => {
            let mut a = PolyStrataAdapter::new(lib);
            if let Some(d) = dl {
                a = a.with_downloader(d);
            }
            for s in scans {
                a = a.with_scan_dir(s, origin);
            }
            Arc::new(a)
        }
        EngineId::Basalt => {
            let mut a = BasaltAdapter::new(lib);
            if let Some(d) = dl {
                a = a.with_downloader(d);
            }
            for s in scans {
                a = a.with_scan_dir(s, origin);
            }
            Arc::new(a)
        }
        EngineId::LlamaCpp => return Err(ui(Code::InternalError, &[("detail", json!("llama.cpp does not use this path"))], &[])),
    })
}

fn level(l: SupportLevel) -> &'static str {
    match l {
        SupportLevel::Recommended => "recommended",
        SupportLevel::Works => "works",
        SupportLevel::Limited => "limited",
        SupportLevel::Unsupported => "unsupported",
    }
}

fn build_version(id: EngineId) -> &'static str {
    match id {
        EngineId::Strata => strata::ENGINE_VERSION,
        EngineId::Polystrata => polystrata::ENGINE_VERSION,
        _ => basalt::VERSION,
    }
}

/// One engine row for `engine_list`. Reads the library and the hardware facts only; nothing is scanned or downloaded.
pub fn info(app: &App, root: &Path, facts: &HardwareFacts, id: EngineId) -> Value {
    let (role, name) = ("specialist", label(id));
    let Ok(a) = make(app, root, id) else { return json!({ "id": id.as_str(), "name": name, "role": role, "installed": false, "note": Value::Null, "size_mb": 0 }) };
    let sup = a.probe_support(facts);
    let installed = a.installed();
    let lib = EngLibrary::new(root);
    let plan = install::plan_install(&lib, id).ok();
    let missing: u64 = plan.as_ref().map(|p| p.download_bytes()).unwrap_or(0);
    let note = match id {
        EngineId::Strata => m(Code::EngineNoteStrata),
        EngineId::Polystrata => m(Code::EngineNotePolystrata),
        _ => m(Code::EngineNoteBasalt),
    };
    json!({
        "id": id.as_str(), "name": name, "role": role, "note": note,
        "build": installed.first().map(|b| format!("{} {} · {}", name, b.build.version, b.build.backend.label())).unwrap_or_default(),
        "size_mb": missing / 1_000_000, "needs_convert": id != EngineId::Polystrata, "installed": !installed.is_empty(),
        "ram": ram_json(id, ram_now(id)),
        "support": { "level": level(sup.level), "reasons": sup.reasons },
        "install_parts": plan.as_ref().map(|p| p.items.iter().map(|i| json!({ "name": i.name, "label": i.label, "bytes": i.assets.iter().map(|a| a.size).sum::<u64>(), "present": i.present })).collect::<Vec<_>>()).unwrap_or_default(),
        "install_note": plan.as_ref().and_then(|p| p.note.clone()),
    })
}

/// Which engines can run this model. Header and file sizes decide (the adapters' own check), not the name.
pub fn engines_for(app: &App, root: &Path, model: &ModelFiles, facts: &HardwareFacts) -> Vec<(EngineId, Support)> {
    Q4.iter()
        .filter_map(|id| {
            let a = make(app, root, *id).ok()?;
            let s = a.probe_model(model, facts);
            (s.level != SupportLevel::Unsupported).then_some((*id, s))
        })
        .collect()
}

pub fn model_files(path: &Path) -> Result<ModelFiles, UiErr> {
    let r = if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("strata")) { strata::native_model(path) } else { ModelFiles::from_gguf(path) };
    r.map_err(|e| errors::from_engines(&e))
}

/// What the conversion of this model is expected to write, when no build is installed yet and the adapter cannot plan: the
/// verified file set (content proven by its SHA-256) has its measured sizes, any other file or files that only have its sizes the upper bound of its own tensors (never the reference model's
/// size). The plan made after the install is the one the approval is held to.
fn estimated_write(lib: &EngLibrary, id: EngineId, model: &ModelFiles) -> u64 {
    plinth_engines::write_estimate::preview(lib, id, model).map_or(15 << 20, |e| e.bytes)
}

/// The most the run may have written in its conversion folder: what the user approved in the plan (the conversion's size, an
/// estimate unless the files are the verified set), plus what an earlier, interrupted run already left there (it counts too),
/// plus the allowance for the folder's own small files. The executor stops a run past it.
pub fn approved_write_cap(plan: &Value) -> u64 {
    let approved = plan["confirm"]["write_bytes"].as_u64().unwrap_or(0);
    let held = plan["q4"]["derived"]["written_bytes"].as_u64().unwrap_or(0);
    approved.saturating_add(held).saturating_add(plinth_engines::convert::CAP_SLACK)
}

/// The identity of the model files the user was shown when they approved (`q4.inputs` of the plan), if the plan had one.
pub fn approved_inputs(plan: &Value) -> Option<plinth_engines::types::InputIdentity> {
    serde_json::from_value(plan["q4"]["inputs"].clone()).ok()
}

fn existing_builds(a: &dyn EngineAdapter, root: &Path) -> Vec<FoundBuild> {
    a.discover_existing().into_iter().filter(|f| !f.root.starts_with(root)).collect()
}

/// Free RAM PolyStrata needs before it starts: it maps the 11.5 GB PLE table into memory, so about 12 GB must be free
/// (the owner's figure; the machine's 6 GB floor for test runs is separate). Strata and Basalt have no such figure here.
/// The engine host enforces the same floor on every start; this copy only drives the friendlier pre-check in the UI.
pub use plinth_engines::POLYSTRATA_FREE_RAM_BYTES;

pub fn ram_need(id: EngineId) -> Option<u64> {
    (id == EngineId::Polystrata).then_some(POLYSTRATA_FREE_RAM_BYTES)
}

/// Free RAM now (a fresh probe, not the cached hardware profile), if the engine has a need at all.
pub fn ram_now(id: EngineId) -> Option<u64> {
    ram_need(id)?;
    HardwareFacts::probe_basic().ram_free_bytes
}

/// The UI's view of the RAM need: `null` for engines without one.
pub fn ram_json(id: EngineId, free: Option<u64>) -> Value {
    let Some(need) = ram_need(id) else { return Value::Null };
    json!({ "need_gb": (gb(need) * 10.0).round() / 10.0, "free_gb": free.map(|f| (gb(f) * 10.0).round() / 10.0), "ok": free.map_or(true, |f| f >= need) })
}

/// Refuses to start an engine when there is not enough free RAM. The words say what it needs and what is free.
pub fn ram_shortfall(id: EngineId, free: Option<u64>) -> Option<UiErr> {
    let need = ram_need(id)?;
    let free = free?;
    (free < need).then(|| UiErr::new(ram_coded(id, free), &[]))
}

pub fn ram_coded(id: EngineId, free: u64) -> Coded {
    Coded::new(Code::QengRamShortfall).with("engine", label(id)).with("needed", ram_need(id).unwrap_or(0)).with("free", free)
}

pub struct QPlan {
    pub json: Value,
    pub big: Big,
}

/// The prepare plan for a Qwen4 engine. Blocking: call from `spawn_blocking`.
pub fn plan_blocking(app: &App, root: &Path, id: EngineId, model_path: &Path, facts: &HardwareFacts, free: Option<u64>) -> Result<QPlan, UiErr> {
    let a = make(app, root, id)?;
    let model = model_files(model_path)?;
    let native = model_path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("strata"));
    let sup = a.probe_model(&model, facts);
    if sup.level == SupportLevel::Unsupported {
        return Err(ui(Code::QengUnsupported, &[("engine", json!(label(id))), ("reason", json!(sup.reasons.join(" ")))], &[errors::SWITCH_LLAMACPP]));
    }
    let lib = EngLibrary::new(root);
    let ip = install::plan_install(&lib, id).map_err(|e| errors::from_engines(&e))?;
    let installed = a.installed();
    let found = if installed.is_empty() { existing_builds(a.as_ref(), root) } else { vec![] };
    let linkable = !found.is_empty();
    let install_bytes = if installed.is_empty() && !linkable { ip.download_bytes() } else { 0 };
    let mut steps: Vec<Value> = vec![];
    #[allow(unused_assignments)]
    let (mut write_bytes, mut derived_json) = (0u64, Value::Null);
    // One coded warning for a model outside the verified set (worded by the UI in both languages) and the plain engine
    // warnings that give the details. None of them refuses the plan: the engine decides at start.
    let mut warnings: Vec<Value> = Vec::new();
    if !sup.warnings.is_empty() {
        warnings.push(Coded::new(Code::QengModelUnverified).with("engine", label(id)).to_json());
    }
    let mut exact = false;
    // the identity of a native pack's tokenizer files, from the plan of the installed engine (none before it is installed)
    let mut native_inputs: Option<plinth_engines::types::InputIdentity> = None;
    if !installed.is_empty() {
        let plan: PrepPlan = a.plan(&model, &LaunchOptions::default()).map_err(|e| errors::from_engines(&e))?;
        steps = plan.steps.iter().map(|s| json!(s)).collect();
        warnings.extend(plan.warnings.iter().filter(|w| !sup.warnings.contains(w)).map(|w| json!(w)));
        exact = plan.derived.as_ref().is_none_or(|d| d.state == "ready" || d.write_exact);
        if native {
            native_inputs = plan.input_identity.clone();
        }
        if let Some(d) = &plan.derived {
            let need = if d.state == "ready" { 0 } else { d.needs_bytes };
            write_bytes = need;
                        derived_json = json!({ "dir": d.dir.to_string_lossy(), "fingerprint": d.fingerprint, "state": d.state, "needs_bytes": d.needs_bytes, "write_exact": d.write_exact, "written_bytes": d.written_bytes, "free_bytes": d.free_bytes, "steps": d.conversion_steps });
        } else {
            write_bytes = plan.extra_disk_bytes;
        }
    } else {
        warnings.extend(sup.warnings.iter().skip(1).map(|w| json!(w)));
        write_bytes = estimated_write(&lib, id, &model);
        steps.push(if linkable { mp(Code::QengStepInstallLink, &[("engine", json!(label(id)))]) } else { mp(Code::QengStepInstallDl, &[("engine", json!(label(id))), ("size", json!(install_bytes))]) });
        steps.push(m(Code::QengStepSizesApprox));
    }
    let big = Big { download_bytes: install_bytes, write_bytes, target: root.to_path_buf(), free_bytes: free };
    let mut problems: Vec<Value> = vec![];
    if let Some(f) = free {
        let need = install_bytes + write_bytes + plinth_engines::convert::SPACE_MARGIN;
        if f < need {
            problems.push(mp(Code::PlanDiskLow, &[("drive", json!(root.to_string_lossy().chars().next().unwrap_or('D').to_ascii_uppercase().to_string())), ("free", json!(f)), ("needed", json!(need))]));
        }
    }
    let free_ram = ram_now(id);
    let ram = ram_json(id, free_ram);
    if ram["ok"] == json!(false) {
        problems.push(ram_coded(id, free_ram.unwrap_or(0)).to_json());
    }
    let json = json!({
        "ram": ram,
        "engine": id.as_str(), "engine_name": label(id), "needs_convert": write_bytes > 0 || !derived_json.is_null(),
        "support": { "level": level(sup.level), "reasons": sup.reasons },
        "engine_install": {
            "needed": installed.is_empty(), "label": if let Some(b) = installed.first() { format!("{} {}", label(id), b.build.version) } else { format!("{} {}", label(id), build_version(id)) },
            "size_mb": install_bytes / 1_000_000, "link_existing": found.first().map(|f| f.root.to_string_lossy().into_owned()),
            "parts": ip.items.iter().map(|i| json!({ "name": i.name, "label": i.label, "bytes": i.assets.iter().map(|x| x.size).sum::<u64>(), "present": i.present })).collect::<Vec<_>>(),
            "note": ip.note,
        },
        "derived": derived_json, "write_gb": gb(write_bytes), "write_exact": exact, "model_gb": gb(model.total_bytes), "native": native,
        // the identity of the model files the user approves (digests when Plinth has them, else a preview of path, size and time);
        // the run holds the files to it
        "inputs": if native { json!(native_inputs) } else { json!(plinth_engines::qwen4::input_identity(&lib, &model)) },
        "steps_detail": steps, "warnings": warnings, "problems": problems,
    });
    Ok(QPlan { json, big })
}

/// Progress that forwards events and answers `cancelled()` from the task controls.
struct Sink<F: Fn(&ProgressEvent) + Send + Sync> {
    ctl: Arc<TaskCtl>,
    f: F,
}

impl<F: Fn(&ProgressEvent) + Send + Sync> Progress for Sink<F> {
    fn event(&self, ev: ProgressEvent) {
        (self.f)(&ev)
    }
    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}

fn pct_of(e: &ProgressEvent) -> f64 {
    e.total_bytes.filter(|t| *t > 0).map(|t| (e.done_bytes as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0)
}

/// Make sure a build is in the library: already there, hardlinked from an existing one, or downloaded (pinned and hash-checked).
fn ensure_installed(app: &Arc<App>, h: &AppHandle, root: &Path, id: EngineId, sink: &dyn Progress) -> Result<InstalledBuild, plinth_engines::Error> {
    let a = make(app, root, id).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
    if let Some(b) = a.installed().into_iter().next() {
        return Ok(b);
    }
    if let Some(f) = existing_builds(a.as_ref(), root).into_iter().next() {
        app.log(h, "info", "engines", format!("Found {} {} on this PC ({}); linking it instead of downloading", label(id), f.version, f.root.display()));
        match a.import(&f, sink) {
            Ok(b) => return Ok(b),
            Err(plinth_engines::Error::Cancelled) => return Err(plinth_engines::Error::Cancelled),
            Err(e) => {
                // The folder cannot be linked as it is (for example the engine part without its Python part). Fall back to the
                // pinned download, but only when that is small enough not to need the user's confirmation.
                let dl = install::plan_install(&EngLibrary::new(root), id).map(|p| p.download_bytes()).unwrap_or(u64::MAX);
                if dl > guard::CONFIRM_DOWNLOAD_BYTES {
                    return Err(e);
                }
                app.log(h, "warn", "engines", format!("The {} on this PC cannot be linked as it is ({e}). Downloading the pinned version instead ({:.0} MB, every file hash-checked)", label(id), dl as f64 / 1e6));
            }
        }
    }
    app.log(h, "info", "engines", format!("Downloading and installing {} (pinned version, every file hash-checked)", label(id)));
    a.install(&BuildRef { engine: id, version: build_version(id).into(), backend: Backend::Cuda13 }, sink)
}

/// Watches what the run writes. Past `PLINTH_MAX_NEW_BYTES` it cancels the task and says why. `engines/` is not watched:
/// an engine build is usually hardlinked from an existing one (no new bytes, but the file sizes would be counted); the runtime
/// budget (`.budget.json`) and `downloads/` cover the engine downloads.
/// The watchdog stops with the guard that holds it.
pub struct Watch(tokio::task::JoinHandle<()>);
impl Drop for Watch {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub fn spawn_watchdog(root: PathBuf, ctl: Arc<TaskCtl>) -> Watch {
    Watch(tokio::spawn(async move {
        let Some(cap) = guard::max_new_bytes() else { return };
        let dirs: Vec<PathBuf> = ["downloads", "components", "derived"].iter().map(|d| root.join(d)).collect();
        let base: u64 = {
            let ds = dirs.clone();
            tokio::task::spawn_blocking(move || ds.iter().map(|d| guard::dir_bytes(d)).sum()).await.unwrap_or(0)
        };
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let ds = dirs.clone();
            let now: u64 = tokio::task::spawn_blocking(move || ds.iter().map(|d| guard::dir_bytes(d)).sum()).await.unwrap_or(0);
            let grown = now.saturating_sub(base);
            ctl.written.store(grown, Ordering::SeqCst);
            if grown > cap {
                ctl.guard_hit.store(true, Ordering::SeqCst);
                ctl.cancelled.store(true, Ordering::SeqCst);
                return;
            }
        }
    }))
}

/// The whole run for a Qwen4 engine: check, install the engine if needed, convert, launch.
pub async fn run(app: Arc<App>, h: AppHandle, task: String, plan: PlanRec, mode: String, ctl: Arc<TaskCtl>) {
    let Some(id) = engine_id(&plan.engine) else { return };
    let root = plan.library_root.clone();
    let name = label(id);
    app.log(&h, "info", "prepare", format!("Preparing {} with {name} (task {task})", plan.repo));
    ev(&h, &task, "check", "running", json!({ "message": m(Code::PrepChecking) }));
    let hw = app.refresh_hardware().await;
    let facts = engine_facts(&hw);
    let confirmed_write = plan.json["confirm"]["write_bytes"].as_u64().unwrap_or(0);
    let write_cap = approved_write_cap(&plan.json);
    let approved_inputs = approved_inputs(&plan.json);
    let _watch = spawn_watchdog(root.clone(), ctl.clone());
    let model_path = match super::library::find_model_path(&root, &plan.repo, &plan.file_label) {
        Some(p) => p,
        None => {
            ev_err(&h, &task, "check", &ui(Code::QengModelMissing, &[], &[errors::GO_MODELS]));
            return;
        }
    };
    ev(&h, &task, "check", "done", json!({ "message": m(Code::PrepCheckDone) }));

    // 2. engine
    ev(&h, &task, "download", "running", json!({ "message": mp(Code::QengChecking, &[("name", json!(name))]), "pct": 0.0 }));
    let ins = {
        let (a2, h2, r2, t2, c2) = (app.clone(), h.clone(), root.clone(), task.clone(), ctl.clone());
        tokio::task::spawn_blocking(move || {
            let (h3, t3) = (h2.clone(), t2.clone());
            let sink = Sink {
                ctl: c2,
                f: move |e: &ProgressEvent| {
                    ev(&h3, &t3, "download", "running", json!({ "message": mp(Code::QengInstalling, &[("name", json!(name)), ("detail", json!(e.message.clone().unwrap_or_else(|| e.task.clone())))]), "file": e.task, "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct_of(e) }));
                },
            };
            ensure_installed(&a2, &h2, &r2, id, &sink)
        })
        .await
    };
    let stopped = |ctl: &TaskCtl| ctl.cancelled.load(Ordering::SeqCst);
    match ins {
        Ok(Ok(_)) => {}
        Ok(Err(plinth_engines::Error::Cancelled)) => return end_cancelled(&app, &h, &task, "download", &ctl),
        Ok(Err(e)) => {
            let u = errors::from_engines(&e);
            app.log(&h, "error", "engines", format!("Installing {name} failed: {e}"));
            ev_err(&h, &task, "download", &u);
            return;
        }
        Err(e) => {
            ev_err(&h, &task, "download", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[errors::OPEN_LOGS]));
            return;
        }
    }
    if stopped(&ctl) {
        return end_cancelled(&app, &h, &task, "download", &ctl);
    }
    ev(&h, &task, "download", "done", json!({ "pct": 1.0, "message": mp(Code::QengReady, &[("name", json!(name))]) }));

    // 3. convert (plan again now that a build exists: the sizes are exact)
    ev(&h, &task, "convert", "running", json!({ "message": m(Code::QengConvertPreparing), "pct": 0.0 }));
    let planned = {
        let (a2, r2, m2, f2, free) = (app.clone(), root.clone(), model_path.clone(), facts.clone(), super::hw::free_bytes_for(&hw, &root));
        tokio::task::spawn_blocking(move || plan_blocking(&a2, &r2, id, &m2, &f2, free)).await
    };
    let qp = match planned {
        Ok(Ok(q)) => q,
        Ok(Err(u)) => {
            ev_err(&h, &task, "convert", &u);
            return;
        }
        Err(e) => {
            ev_err(&h, &task, "convert", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[]));
            return;
        }
    };
    if qp.big.write_bytes > confirmed_write.saturating_add(100_000_000) {
        let u = ui(Code::QengWriteChanged, &[("confirmed", json!(confirmed_write)), ("now", json!(qp.big.write_bytes))], &[errors::REPREPARE_RETRY]);
        ev_err(&h, &task, "convert", &u);
        return;
    }
    if let Some(r) = qp.big.refused() {
        ev_err(&h, &task, "convert", &UiErr::new(r, &[]));
        return;
    }
    let need_convert = qp.big.write_bytes > 0;
    if need_convert {
        app.log(&h, "info", "prepare", format!("Converting for {}: about {:.1} GB into {}", name, gb(qp.big.write_bytes), qp.json["derived"]["dir"].as_str().unwrap_or("")));
        let (a2, r2, m2, c2, h2, t2, approved_inputs) = (app.clone(), root.clone(), model_path.clone(), ctl.clone(), h.clone(), task.clone(), approved_inputs.clone());
        let res = tokio::task::spawn_blocking(move || -> Result<(), plinth_engines::Error> {
            let a = make(&a2, &r2, id).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
            let model = model_files(&m2).map_err(|u| plinth_engines::Error::Unsupported(u.english()))?;
            let sink = Sink {
                ctl: c2,
                f: move |e: &ProgressEvent| {
                    ev(&h2, &t2, "convert", "running", json!({ "message": e.message.clone().unwrap_or_else(|| e.task.clone()), "file": e.task, "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct_of(e) }));
                },
            };
            let plan = a.plan(&model, &LaunchOptions::default())?;
            // The files must be the ones the user approved. A preview is compared with a preview first; model files nobody has
            // hashed yet are then read once (the sink shows the file and its size), and the digests are compared again.
            if let Some(ap) = &approved_inputs {
                plinth_engines::qwen4::check_against_approved(ap, &plan)?;
            }
            let mut plan = a.resolve_inputs(plan, &sink)?;
            if let Some(ap) = &approved_inputs {
                plinth_engines::qwen4::check_against_approved(ap, &plan)?;
            }
            // the conversion may not write more than the user approved, whatever its steps estimated
            plan.write_cap = Some(write_cap);
            a.prepare(&plan, &sink).map(|_| ())
        })
        .await;
        match res {
            Ok(Ok(())) => ev(&h, &task, "convert", "done", json!({ "pct": 1.0, "message": m(Code::QengConvertDone) })),
            Ok(Err(plinth_engines::Error::Cancelled)) => return end_cancelled(&app, &h, &task, "convert", &ctl),
            Ok(Err(e)) => {
                app.log(&h, "error", "prepare", format!("Conversion failed: {e}"));
                ev_err(&h, &task, "convert", &errors::from_engines(&e));
                    return;
            }
            Err(e) => {
                ev_err(&h, &task, "convert", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[]));
                return;
            }
        }
    } else {
        ev(&h, &task, "convert", "skipped", json!({ "message": m(Code::QengConvertReuse) }));
    }

    // 4. launch
    if mode == "prepare_and_start" {
        ev(&h, &task, "launch", "running", json!({ "message": mp(Code::PrepStarting, &[("name", json!(plan.repo.rsplit('/').next().unwrap_or("")))]) }));
        match super::engine::start_instance(&app, &h, &plan.repo, &plan.file_label, id.as_str(), Value::Null, None).await {
            Ok(()) => ev(&h, &task, "launch", "done", json!({ "message": m(Code::PrepReady), "finished": true })),
            Err(u) => ev_err(&h, &task, "launch", &u),
        }
    } else {
        ev(&h, &task, "launch", "ready", json!({ "message": m(Code::PrepReadyAnytime), "finished": true }));
    }
}

fn end_cancelled(app: &Arc<App>, h: &AppHandle, task: &str, step: &str, ctl: &TaskCtl) {
    if ctl.guard_hit.load(Ordering::SeqCst) {
        let w = ctl.written.load(Ordering::SeqCst);
        let c = Coded::new(Code::GuardStopped).with("written", w);
        app.log(h, "warn", "prepare", c.english());
        ev_err(h, task, step, &UiErr::new(c, &[errors::OPEN_LOGS]));
    } else {
        app.log(h, "warn", "prepare", "Cancelled; the unfinished step was cleaned up");
        ev(h, task, step, "cancelled", json!({ "message": m(Code::PrepCancelledCleaned) }));
    }
}

/// The plan for installing only the engine (the "install engine" button). Blocking.
pub fn install_plan_blocking(app: &App, root: &Path, id: EngineId, free: Option<u64>) -> Result<Value, UiErr> {
    let a = make(app, root, id)?;
    let lib = EngLibrary::new(root);
    let ip = install::plan_install(&lib, id).map_err(|e| errors::from_engines(&e))?;
    let installed = a.installed();
    let found = if installed.is_empty() { existing_builds(a.as_ref(), root) } else { vec![] };
    let dl = if installed.is_empty() && found.is_empty() { ip.download_bytes() } else { 0 };
    let big = Big { download_bytes: dl, write_bytes: 0, target: root.to_path_buf(), free_bytes: free };
    Ok(json!({
        "engine": id.as_str(), "engine_name": label(id), "installed": !installed.is_empty(),
        "link_existing": found.first().map(|f| f.root.to_string_lossy().into_owned()),
        "download_bytes": dl, "confirm": big.json(), "note": ip.note,
        "parts": ip.items.iter().map(|i| json!({ "name": i.name, "label": i.label, "bytes": i.assets.iter().map(|x| x.size).sum::<u64>(), "present": i.present })).collect::<Vec<_>>(),
    }))
}

/// An event of an engine install: same shape as the llama.cpp install's, `kind: "engine"`.
fn eev(h: &AppHandle, task: &str, state: &str, extra: Value) {
    use tauri::Emitter;
    let mut p = json!({ "task_id": task, "kind": "engine", "step": "download", "state": state, "ts_ms": super::state::now_ms() });
    if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    let _ = h.emit("task://progress", p);
}

fn eev_err(h: &AppHandle, task: &str, u: &UiErr) {
    eev(h, task, "error", json!({ "error": u.json(), "message": u.coded.to_json() }));
}

/// The engine install task behind the `engine_install` command for the three Qwen4 engines.
pub async fn install_run(app: Arc<App>, h: AppHandle, task: String, root: PathBuf, id: EngineId, ctl: Arc<TaskCtl>) {
    let name = label(id);
    let _watch = spawn_watchdog(root.clone(), ctl.clone());
    eev(&h, &task, "running", json!({ "message": mp(Code::QengChecking, &[("name", json!(name))]), "pct": 0.0 }));
    let res = {
        let (a2, h2, r2, t2, c2) = (app.clone(), h.clone(), root.clone(), task.clone(), ctl.clone());
        tokio::task::spawn_blocking(move || {
            let (h3, t3) = (h2.clone(), t2.clone());
            let sink = Sink {
                ctl: c2,
                f: move |e: &ProgressEvent| {
                    eev(&h3, &t3, "running", json!({ "message": mp(Code::QengInstalling, &[("name", json!(name)), ("detail", json!(e.message.clone().unwrap_or_else(|| e.task.clone())))]), "file": e.task, "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct_of(e) }));
                },
            };
            ensure_installed(&a2, &h2, &r2, id, &sink)
        })
        .await
    };
    match res {
        Ok(Ok(b)) => {
            app.log(&h, "info", "engines", format!("{name} {} installed", b.build.version));
            super::notify::send(&app, &h, "engine", "engine_installed", &[("name", json!(name))]);
            eev(&h, &task, "done", json!({ "pct": 1.0, "message": m(Code::ProgressInstallDone), "finished": true }));
        }
        Ok(Err(plinth_engines::Error::Cancelled)) => {
            if ctl.guard_hit.load(Ordering::SeqCst) {
                let c = Coded::new(Code::GuardStopped).with("written", ctl.written.load(Ordering::SeqCst));
                app.log(&h, "warn", "engines", c.english());
                eev_err(&h, &task, &UiErr::new(c, &[errors::OPEN_LOGS]));
            } else {
                app.log(&h, "warn", "engines", format!("Installing {name} was cancelled"));
                eev(&h, &task, "cancelled", json!({ "message": m(Code::ProgressInstallCancelled) }));
            }
        }
        Ok(Err(e)) => {
            app.log(&h, "error", "engines", format!("Installing {name} failed: {e}"));
            eev_err(&h, &task, &errors::from_engines(&e));
        }
        Err(e) => eev_err(&h, &task, &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[])),
    }
}
/// Before a start: the converted files must already be there. A start never begins a conversion by itself.
/// `Ok` holds the model-scope warnings to show at the start; the engine decides whether it can run the model.
pub fn ready_or_explain(app: &App, root: &Path, id: EngineId, model_path: &Path) -> Result<Vec<String>, UiErr> {
    let a = make(app, root, id)?;
    let model = model_files(model_path)?;
    if a.installed().is_empty() {
        return Err(ui(Code::QengNotInstalled, &[("engine", json!(label(id)))], &[errors::GO_PREPARE]));
    }
    let plan = a.plan(&model, &LaunchOptions::default()).map_err(|e| errors::from_engines(&e))?;
    if let Some(d) = &plan.derived {
        if d.state != "ready" {
            return Err(ui(
                Code::QengNeedsConvert,
                &[("engine", json!(label(id))), ("size", json!(d.needs_bytes)), ("drive", json!(root.to_string_lossy().chars().next().unwrap_or('D').to_ascii_uppercase().to_string())), ("free", json!(d.free_bytes))],
                &[errors::GO_PREPARE],
            ));
        }
    }
    Ok(plan.warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basalt_is_listed_and_startable_with_a_default_settings_file() {
        let t = tempfile::tempdir().unwrap();
        // the files the app writes when nothing was changed, plus the key an older build left behind
        std::fs::write(t.path().join("settings.json"), r#"{"schema":1,"gateway_port":17870}"#).unwrap();
        std::fs::write(t.path().join("desktop-ui.json"), r#"{"theme":"system","experimental_basalt":true}"#).unwrap();
        let app = App::for_test(t.path());
        assert!(app.ui.lock().unwrap().get("experimental_basalt").is_none(), "the old switch is ignored");
        let facts = HardwareFacts::default();
        let row = info(&app, t.path(), &facts, EngineId::Basalt);
        assert_eq!((row["id"].as_str(), row["name"].as_str(), row["role"].as_str()), (Some("basalt"), Some("Basalt"), Some("specialist")));
        assert!(row.get("gated").is_none() && row.get("experimental").is_none(), "no gate fields: {row}");
        assert_eq!(row["note"]["code"].as_str(), Some("engine_note_basalt"));
        // the start path builds its adapter without any switch (it stops at no build installed, not at a gate)
        let a = match make(&app, t.path(), EngineId::Basalt) {
            Ok(a) => a,
            Err(e) => panic!("a Basalt adapter without a setting: {}", e.plain()),
        };
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"GGUF").unwrap();
        let m = ModelFiles { name: "m".into(), shards: vec![f], total_bytes: 4, facts: Default::default(), companions: vec![] };
        let e = a.plan(&m, &LaunchOptions::default()).unwrap_err().to_string();
        assert!(!e.contains("experimental") && !e.to_lowercase().contains("switch"), "{e}");
        let s = a.probe_support(&facts);
        assert!(!s.reasons.join(" ").to_lowercase().contains("experimental"), "{:?}", s.reasons);
        // a model outside the verified set is offered by all three engines, not hidden
        let gpu = plinth_engines::GpuFacts {
            name: "RTX 5070 Ti".into(),
            vendor: plinth_engines::GpuVendor::Nvidia,
            vram_total_mib: 16_303,
            vram_free_mib: None,
            compute_capability: Some((12, 0)),
            driver_version: Some("621.40".into()),
        };
        let hw = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let other = ModelFiles {
            name: "m".into(),
            shards: vec![t.path().join("m.gguf")],
            total_bytes: 4,
            facts: plinth_engines::gguf::GgufFacts { architecture: Some("llama".into()), ..Default::default() },
            companions: vec![],
        };
        let ids: Vec<&str> = engines_for(&app, t.path(), &other, &hw).iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["strata", "polystrata", "basalt"], "a non-Qwen4 model is offered to all three");
    }

    #[test]
    fn polystrata_refuses_below_twelve_gb_free_and_says_how_much() {
        let u = ram_shortfall(EngineId::Polystrata, Some(8_000_000_000)).expect("8 GB free is not enough");
        assert_eq!(u.coded.code, Code::QengRamShortfall);
        assert_eq!((u.coded.params["needed"].as_u64(), u.coded.params["free"].as_u64()), (Some(12_000_000_000), Some(8_000_000_000)));
        assert!(ram_shortfall(EngineId::Polystrata, Some(12_000_000_000)).is_none());
        assert!(ram_shortfall(EngineId::Polystrata, None).is_none(), "an unknown figure does not block");
    }

    #[test]
    fn only_polystrata_has_a_ram_need_and_the_ui_json_says_so() {
        assert!(ram_need(EngineId::Strata).is_none() && ram_need(EngineId::Basalt).is_none());
        assert!(ram_json(EngineId::Strata, Some(1)).is_null());
        let j = ram_json(EngineId::Polystrata, Some(5_000_000_000));
        assert_eq!((j["need_gb"].as_f64(), j["free_gb"].as_f64(), j["ok"].as_bool()), (Some(12.0), Some(5.0), Some(false)));
    }
}

#[cfg(test)]
mod write_cap_tests {
    use super::*;

    #[test]
    fn the_write_cap_is_what_the_user_approved_plus_what_an_interrupted_run_left_plus_the_folders_small_files() {
        let slack = plinth_engines::convert::CAP_SLACK;
        // a fresh run: the confirmed amount
        let fresh = json!({ "confirm": { "write_bytes": 25_000_000_000u64 }, "q4": { "derived": { "written_bytes": 0 } } });
        assert_eq!(approved_write_cap(&fresh), 25_000_000_000 + slack);
        // a resumed run: the approval is for what is still to write, and the finished steps already in the folder count too
        let resumed = json!({ "confirm": { "write_bytes": 800_000_000u64 }, "q4": { "derived": { "written_bytes": 24_125_226_112u64 } } });
        assert_eq!(approved_write_cap(&resumed), 800_000_000 + 24_125_226_112 + slack);
        // no conversion in the plan: the cap is the allowance alone
        assert_eq!(approved_write_cap(&json!({ "confirm": {} })), slack);
    }

    #[test]
    fn the_size_before_an_engine_is_installed_comes_from_the_model_not_from_the_reference_model() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("other.gguf");
        std::fs::write(&f, b"GGUF").unwrap();
        let m = ModelFiles { name: "other".into(), shards: vec![f], total_bytes: 4, facts: Default::default(), companions: vec![] };
        let lib = EngLibrary::new(t.path().join("lib"));
        let basalt_size = estimated_write(&lib, EngineId::Basalt, &m);
        assert_ne!(basalt_size, basalt::PACK_BYTES);
        assert!(basalt_size < basalt::PACK_BYTES, "a 4-byte file does not need the reference model's 36.9 GB: {basalt_size}");
        let strata_size = estimated_write(&lib, EngineId::Strata, &m);
        assert!(strata_size < 24_900_000_000, "{strata_size}");
        // a Strata native pack needs only its small tokenizer conversion, sized from the files it reads
        let pack = t.path().join("p.strata");
        std::fs::write(&pack, b"x").unwrap();
        let tok = t.path().join("tokenizer.json");
        std::fs::write(&tok, vec![0u8; 1_000_000]).unwrap();
        let native = ModelFiles { name: "p".into(), shards: vec![pack], total_bytes: 1, facts: Default::default(), companions: vec![tok] };
        assert_eq!(estimated_write(&lib, EngineId::Strata, &native), 3_000_000 + (16 << 20));
    }

    #[test]
    fn the_identity_of_the_files_the_user_approved_is_read_back_from_the_plan_and_absent_without_one() {
        let approved = json!({ "q4": { "inputs": { "id": "ab", "hashed": true } } });
        let i = approved_inputs(&approved).unwrap();
        assert_eq!((i.id.as_str(), i.hashed), ("ab", true));
        // a plan made before the identity existed, or one of an engine that is not installed yet, has none: nothing to compare
        assert!(approved_inputs(&json!({ "q4": { "inputs": null } })).is_none());
        assert!(approved_inputs(&json!({ "q4": {} })).is_none());
    }
}

// ---- a native pack's tokenizer is asked for before it is converted, and held to the approved cap -------------------------------

/// The start check (`ready_or_explain`) and the prepare run (`plan` + the cap the user approved + `prepare`) of a Strata native pack
/// whose tokenizer is not converted yet. A stand-in `strata_tokenizer.py` writes a sparse `tokenizer.json` of a chosen size, run by a
/// real Python (`PLINTH_TEST_PYTHON`, else `python` or `py`; with none the tests say so and pass). No model is read.
#[cfg(test)]
mod native_tokenizer_tests {
    use super::*;
    use std::sync::Mutex;

    /// `PLINTH_MAX_NEW_BYTES` is read from the process environment: these tests run one at a time so that the one that sets it does not
    /// reach the others.
    static BUDGET_ENV: Mutex<()> = Mutex::new(());

    const FAKE_TOKENIZER_PY: &str = "import os, pathlib\n\ndef extract_hf(s, o, pre=None):\n    n = int((pathlib.Path(s) / 'size.txt').read_text())\n    d = pathlib.Path(o) / 'tokenizer'\n    d.mkdir(parents=True, exist_ok=True)\n    with open(d / 'tokenizer.json', 'wb') as f:\n        f.truncate(n)\n";

    fn python() -> Option<PathBuf> {
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(p) = std::env::var("PLINTH_TEST_PYTHON") {
            candidates.push(p);
        }
        candidates.extend(["python".to_string(), "py".to_string()]);
        candidates.into_iter().find(|c| std::process::Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false)).map(PathBuf::from)
    }

    struct Fx {
        _t: tempfile::TempDir,
        root: PathBuf,
        pack: PathBuf,
    }

    fn fixture(python: &Path, tokenizer_bytes: u64) -> Fx {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let build = root.join("engines").join("strata").join("0.1.74-cuda13");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("strata-q4-lite.exe"), b"exe").unwrap();
        let ctl = t.path().join("ctl-strata");
        std::fs::create_dir_all(ctl.join("tools")).unwrap();
        std::fs::create_dir_all(ctl.join("serve")).unwrap();
        std::fs::write(ctl.join("tools").join("strata_tokenizer.py"), FAKE_TOKENIZER_PY).unwrap();
        std::fs::write(ctl.join("serve").join("server.py"), "# strata-poly").unwrap();
        std::fs::write(
            build.join("engine.json"),
            json!({
                "engine": "strata", "version": "0.1.74", "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "",
                "components": { "python": python.to_string_lossy(), "control_dir": ctl.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(build.join("derived-identity.json"), json!({ "control_version": "strata-control 0.1.74" }).to_string()).unwrap();
        let dir = t.path().join("model");
        std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
        let pack = dir.join("m.strata");
        std::fs::write(&pack, b"pack").unwrap();
        let mut header = b"GGUF".to_vec();
        header.extend(3u32.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        header.extend(0u64.to_le_bytes());
        std::fs::write(dir.join(plinth_engines::qwen4::NATIVE_PLE.file_name()), header).unwrap();
        for p in plinth_engines::qwen4::NATIVE_TOKENIZER.iter() {
            std::fs::write(dir.join("tokenizer").join(p.file_name()), format!("tokenizer file {}", p.file_name())).unwrap();
        }
        std::fs::write(dir.join("tokenizer").join("size.txt"), tokenizer_bytes.to_string()).unwrap();
        Fx { _t: t, root, pack }
    }

    #[test]
    fn a_start_with_the_tokenizer_not_converted_is_refused_until_it_was_approved_and_converted() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let _g = BUDGET_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let fx = fixture(&py, 3_000_000);
        let app = App::for_test(&fx.root);
        // no approval was given: a start does not begin the conversion by itself
        let e = ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.pack).unwrap_err();
        assert_eq!(e.coded.code, Code::QengNeedsConvert, "{}", e.plain());
        assert!(e.coded.params["size"].as_u64().unwrap() >= 16 << 20, "the plan names the size to approve: {:?}", e.coded.params);
        assert!(!fx.root.join("derived").join("strata").exists() || std::fs::read_dir(fx.root.join("derived").join("strata")).unwrap().next().is_none(), "nothing was converted");
        // the plan the dialog shows has the conversion in it, with a size to approve
        let gpu = plinth_engines::GpuFacts { name: "RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(16_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()) };
        let facts = HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        let q = plan_blocking(&app, &fx.root, EngineId::Strata, &fx.pack, &facts, None).unwrap_or_else(|e| panic!("{}", e.plain()));
        assert_eq!(q.json["derived"]["state"], "missing", "{}", q.json);
        assert!(q.json["needs_convert"].as_bool().unwrap_or(false) && q.big.write_bytes >= 16 << 20, "{}", q.json);
        // the identity of the tokenizer files is part of what the user approves
        let approved = approved_inputs(&json!({ "q4": q.json.clone() })).expect("a native plan's identity reaches the approval");
        assert!(approved.hashed);
        // approved at the plan's own size: the conversion runs, and the start check passes afterwards
        let a = make(&app, &fx.root, EngineId::Strata).unwrap_or_else(|e| panic!("{}", e.plain()));
        let model = model_files(&fx.pack).unwrap_or_else(|e| panic!("{}", e.plain()));
        let mut plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        let need = plan.derived.as_ref().expect("a conversion to approve").needs_bytes;
        plan.write_cap = Some(approved_write_cap(&json!({ "confirm": { "write_bytes": need }, "q4": { "derived": { "written_bytes": 0 } } })));
        plinth_engines::qwen4::check_against_approved(&approved, &plan).unwrap_or_else(|e| panic!("the files are the ones approved: {e}"));
        a.prepare(&plan, &plinth_engines::NoProgress).unwrap();
        assert!(ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.pack).is_ok());
        // a tokenizer file replaced after the approval is not the approved one: the run is refused before it converts
        std::fs::write(&model.companions[0], b"another template").unwrap();
        let later = a.plan(&model, &LaunchOptions::default()).unwrap();
        let e = plinth_engines::qwen4::check_against_approved(&approved, &later).unwrap_err();
        assert_eq!(errors::from_engines(&e).coded.code, Code::PlanInputChanged, "{e}");
    }

    #[test]
    fn a_small_approved_cap_stops_the_native_tokenizer_and_nothing_is_stamped() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let _g = BUDGET_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let fx = fixture(&py, 5_000_000);
        let app = App::for_test(&fx.root);
        let a = make(&app, &fx.root, EngineId::Strata).unwrap_or_else(|e| panic!("{}", e.plain()));
        let model = model_files(&fx.pack).unwrap_or_else(|e| panic!("{}", e.plain()));
        let mut plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        // the user approved 1 MB: the run stops past it
        plan.write_cap = Some(approved_write_cap(&json!({ "confirm": { "write_bytes": 1_000_000 }, "q4": { "derived": { "written_bytes": 0 } } })) - plinth_engines::convert::CAP_SLACK);
        let e = a.prepare(&plan, &plinth_engines::NoProgress).unwrap_err();
        let u = errors::from_engines(&e);
        assert_eq!(u.coded.code, Code::ConvertWriteCapReached, "{}", u.plain());
        let err = ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.pack).unwrap_err();
        assert_eq!(err.coded.code, Code::QengNeedsConvert, "a stopped conversion is not used: {}", err.plain());
    }

    #[test]
    fn the_global_disk_budget_applies_to_the_native_tokenizer_started_from_the_app() {
        let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
        let _g = BUDGET_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let fx = fixture(&py, 50_000_000);
        let app = App::for_test(&fx.root);
        let a = make(&app, &fx.root, EngineId::Strata).unwrap_or_else(|e| panic!("{}", e.plain()));
        let model = model_files(&fx.pack).unwrap_or_else(|e| panic!("{}", e.plain()));
        let mut plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        plan.write_cap = Some(approved_write_cap(&json!({ "confirm": { "write_bytes": plan.derived.as_ref().unwrap().needs_bytes }, "q4": { "derived": { "written_bytes": 0 } } })));
        let result = {
            // SAFETY: the one test that sets it holds the lock; the variable is removed before the lock is released
            unsafe { std::env::set_var("PLINTH_MAX_NEW_BYTES", "1000000") };
            let r = a.prepare(&plan, &plinth_engines::NoProgress);
            unsafe { std::env::remove_var("PLINTH_MAX_NEW_BYTES") };
            r
        };
        let e = result.unwrap_err();
        let u = errors::from_engines(&e);
        assert!(u.coded.code.as_str().starts_with("budget_"), "{} ({:?})", u.plain(), u.coded.code);
        let err = ready_or_explain(&app, &fx.root, EngineId::Strata, &fx.pack).unwrap_err();
        assert_eq!(err.coded.code, Code::QengNeedsConvert);
    }
}
