//! Engine updates in the desktop (Settings, "Engine updates").
//!
//! * `engine_updates_check`: asks GitHub (through `plinth_engines::update::Updater`, with the user's mirrors and proxy) about the
//!   four engines and returns one entry each: installed and latest version, size, where the SHA-256 would come from, whether
//!   Plinth may install it (`can_update`) and, when it may not, why (`why`, `blocked`).
//! * `engine_update_run`: any of the four engines. Download, verify, unpack, start-up test, switch, through
//!   `EngineHost::update_engine` so a running model is stopped, started again on the new build and, when it does not start there,
//!   put back on the old build. Progress and the result go to the window as `engupd://state`.
//! * `engine_rollback`: points an engine back at the previous build.
//!
//! Only builds whose SHA-256 is pinned in Plinth or published by GitHub's own API are installed. A checksum that only a download
//! mirror vouches for is shown as "can't verify" and no button is offered; `Updater::update` refuses it anyway.
//! Strata, PolyStrata and Basalt carry what the update found out about the files prepared for a model (`derived`: do they still
//! work with the new build, and if not, how big and how long a conversion would be). The window words it; nothing converts by itself.

use super::{
    engine,
    errors::{self, UiErr},
    state::{now_ms, App, Instance, Slot},
};
use plinth_core::msg::{Code, Coded};
use plinth_engines::{
    adapter::{Progress, ProgressEvent},
    host::{IfRunning, RunInfo, UpdateAndRestart},
    update::{ChecksumTrust, EngineUpdateInfo, IssueState, UpdateOptions, UpdateOutcome, UpdateSupport, Updater},
    EngineId, Library as EngLibrary,
};
use plinth_hub::compat::LlamaCppBuild;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

/// What the window may ask for between events: is an update running, how far, and what the last one did.
#[derive(Default)]
pub struct Status {
    pub busy: bool,
    /// Only this workbench publication can serve desktop turns during deferred replacement.
    pub(super) staging_instance: Option<String>,
    /// Workspace Stop vetoes both automatic starts for this publication. This
    /// is independent of cancelling the download or an explicit later launch.
    pub(super) stop_requested: Option<String>,
    pub progress: Option<Value>,
    pub last: Option<Value>,
    pub cancel: Option<Arc<AtomicBool>>,
}

#[cfg(debug_assertions)]
fn is_loopback_http(base: &str) -> bool {
    match reqwest::Url::parse(base) {
        Ok(u) => u.scheme() == "http" && matches!(u.host_str(), Some("127.0.0.1" | "localhost")),
        Err(_) => false,
    }
}

/// Test builds (debug) can point the GitHub address at a local fake release server: `PLINTH_TEST_GITHUB=http://127.0.0.1:<port>`.
/// The release build has no such switch, and a base address that is not plain loopback http is ignored.
#[cfg(debug_assertions)]
fn with_test_github(u: Updater, lib: &EngLibrary) -> Updater {
    use plinth_engines::update::GithubClient;
    match std::env::var("PLINTH_TEST_GITHUB") {
        Ok(base) if is_loopback_http(&base) => match GithubClient::new(lib, &[], None) {
            Ok(gh) => u.with_github(gh.with_bases(&base, &base).with_token(None)),
            Err(_) => u,
        },
        _ => u,
    }
}

#[cfg(not(debug_assertions))]
fn with_test_github(u: Updater, _lib: &EngLibrary) -> Updater {
    u
}

pub(crate) fn make_updater(app: &App, root: &Path) -> Result<Updater, UiErr> {
    let s = app.settings();
    let lib = EngLibrary::new(root);
    let mirrors = if std::env::var_os("PLINTH_NO_MIRROR").is_some() { vec![] } else { s.github_mirrors.clone() };
    let u = Updater::new(lib.clone(), &mirrors, s.proxy.as_deref()).map_err(|e| errors::from_engines(&e))?.with_compat_tag(LlamaCppBuild::pinned().tag.clone());
    Ok(with_test_github(u, &lib))
}

fn trust_str(t: ChecksumTrust) -> &'static str {
    match t {
        ChecksumTrust::Pinned => "pinned",
        ChecksumTrust::SignedManifest => "signed_manifest",
        ChecksumTrust::GithubOfficial => "github_official",
        ChecksumTrust::MirrorOnly => "mirror_only",
        ChecksumTrust::Missing => "missing",
    }
}

/// One engine's entry for the window. No sentence is built here: `why` and `blocked` are codes the window words.
pub(crate) fn engine_json(u: &Updater, i: &EngineUpdateInfo) -> Value {
    let installed = i.installed_version.is_some();
    let automatic = i.support == UpdateSupport::Automatic;
    let trusted = i.checksum_trust.is_some_and(|t| t.is_trusted());
    // why the button is missing for an engine that is updated automatically
    let baseline = if i.engine == EngineId::Polystrata { i.installed_release.as_ref().or(i.installed_version.as_ref()) } else { i.installed_version.as_ref() };
    let ordering = i.latest_version.as_ref().zip(baseline).and_then(|(new, old)| match i.engine {
        EngineId::Strata => plinth_engines::strata::packages::component_order(new, old),
        _ => plinth_engines::update::issues::compare_versions(new, old),
    });
    let blocked = if i.source == Some(plinth_engines::update::FetchOrigin::StaleCache) {
        Some("offline")
    } else if let Some(reason) = &i.blocked {
        Some(reason.as_str())
    } else if ordering.is_some_and(|o| o.is_lt()) {
        Some("ahead")
    } else if installed && i.latest_version.is_some() && ordering.is_none() {
        Some("unknown_version")
    } else if !automatic || i.problem.is_some() || !i.update_available {
        None
    } else if !installed {
        Some("not_installed")
    } else if !trusted {
        Some(if i.checksum_trust == Some(ChecksumTrust::MirrorOnly) { "mirror_only" } else { "no_checksum" })
    } else {
        None
    };
    let can_update = blocked.is_none() && automatic && installed && i.update_available && trusted && i.problem.is_none();
    let previous = u.builds(i.engine).into_iter().find(|b| b.previous).map(|b| json!({ "folder": b.folder, "version": b.version, "backend": b.backend.as_str() }));
    json!({
        "id": i.engine.as_str(),
        "label": i.engine.label(),
        "support": match i.support { UpdateSupport::Automatic => "automatic", UpdateSupport::CheckOnly => "check_only", UpdateSupport::ManualImportOnly => "manual_import" },
        "installed": installed,
        "installed_version": i.installed_version,
        "installed_backend": i.installed_backend.map(|b| b.as_str()),
        "installed_release": i.installed_release,
        "latest_version": i.latest_version,
        "upstream_version": i.upstream_version,
        "verified_version": if trusted && i.problem.is_none() && i.blocked.as_deref() != Some("conflict") { i.latest_version.as_ref() } else { None },
        "latest_release": i.latest_release,
        "published_at": i.published_at,
        "notes_url": i.release_notes_url,
        "download_bytes": i.download_bytes,
        "update_available": i.update_available,
        "control_repair": i.control_repair,
        "sha256_published": i.sha256_published,
        "trust": i.checksum_trust.map(trust_str),
        "can_update": can_update,
        "blocked": blocked,
        "previous": previous,
        "model_list_older": i.compat_data.as_ref().is_some_and(|c| c.older_than_latest),
        // the files prepared for a model, against the new build (Strata, PolyStrata, Basalt): codes and numbers, the window words them
        "derived": i.derived.as_ref().map(|d| json!({
            "status": d.status,
            "what": d.what,
            "conversion_bytes": d.conversion_bytes,
            "conversion_minutes": d.conversion_minutes,
        })),
        "other_gpus": i.other_gpus.is_some(),
        "fixed_upstream": i.known_issues.iter().filter(|k| k.state == IssueState::FixedUpstream).count(),
        "problem": i.problem,
        "from_cache": i.source.as_ref().map(|s| format!("{s:?}").to_lowercase()),
        "checked_at": i.checked_at,
    })
}

#[derive(Deserialize)]
pub struct CheckReq {
    #[serde(default)]
    refresh: bool,
}

/// One entry per engine. Never fails because GitHub could not be reached: that is written into the entry (`problem`).
#[tauri::command]
pub async fn engine_updates_check(app: A<'_>, req: CheckReq) -> R<Value> {
    check_all(app.inner(), req.refresh).await
}

/// The same answer as [`engine_updates_check`] without a Tauri command around it: the window and the gateway's `/admin`
/// page both show it. `refresh` asks GitHub even when the saved answer is younger than a day.
pub(crate) async fn check_all(app: &Arc<App>, refresh: bool) -> Result<Value, String> {
    let root = app.library_root().await;
    let a2 = app.clone();
    tokio::task::spawn_blocking(move || -> Result<Value, UiErr> {
        let u = make_updater(&a2, &root)?;
        let list = u.check_all(refresh);
        let engines: Vec<Value> = list.iter().map(|i| engine_json(&u, i)).collect();
        // Where a checksum can come from when api.github.com does not answer: the signed engine list. Its state is part of
        // the answer, so "could not check" is never a silent mystery (see docs/engine-manifest.md).
        let signed = u.signed_manifest();
        Ok(json!({
            "checked_ms": now_ms(),
            "engines": engines,
            "signed_manifest": {
                "via": signed.via,
                "sequence": signed.doc.as_ref().map(|d| d.sequence),
                "problem": signed.problem.as_ref().map(|p| p.sentence()),
            },
        }))
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|u| u.plain())
}

/// What the window needs when it opens: whether an update is running, its last progress and the last result.
#[tauri::command]
pub fn engine_update_status(app: A<'_>) -> Value {
    let g = app.eng_update.lock().unwrap();
    json!({ "busy": g.busy, "progress": g.progress, "last": g.last })
}

#[tauri::command]
pub fn engine_update_cancel(app: A<'_>) {
    if let Some(c) = &app.eng_update.lock().unwrap().cancel {
        c.store(true, Ordering::SeqCst);
    }
}

#[derive(Deserialize)]
pub struct RunReq {
    engine: String,
    #[serde(default)]
    pick_sample: bool,
    /// The generation of the running instance the person saw in the confirm dialog (from `engine_update_prepare`) and agreed to
    /// stop. Absent: nothing was confirmed, and a running model is never stopped.
    #[serde(default)]
    confirmed_generation: Option<u64>,
}

fn emit(app: &App, h: &AppHandle, payload: Value, last: bool) {
    {
        let mut g = app.eng_update.lock().unwrap();
        if last {
            g.last = Some(payload.clone());
            g.progress = None;
            g.busy = false;
            g.cancel = None;
        } else {
            g.progress = Some(payload.clone());
        }
    }
    let _ = h.emit("engupd://state", payload);
}

/// Taken for the length of an update or rollback. The coded error says which: a library move is running (the update would
/// write into the folder whose files are moving), or another update is (issue #125).
pub(super) fn begin(app: &App) -> Result<Arc<AtomicBool>, Coded> {
    if app.library_moving.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(Coded::new(Code::LibMoveInProgress));
    }
    let mut g = app.eng_update.lock().unwrap();
    if g.busy {
        return Err(Coded::new(Code::EngineUpdateBusy));
    }
    let c = Arc::new(AtomicBool::new(false));
    g.busy = true;
    g.stop_requested = None;
    g.cancel = Some(c.clone());
    g.progress = None;
    Ok(c)
}

/// The engine an update or rollback request names.
pub(crate) fn parse_engine(name: &str) -> Result<EngineId, UiErr> {
    name.parse::<EngineId>().map_err(|_| errors::from_engines(&plinth_engines::Error::Unsupported(format!("{name} is not an engine Plinth updates"))))
}

/// The model of `engine` the engine host runs right now. The update asks this, not the window's copy of the state: a model that an
/// auto-load or a person started after the window drew its confirm text is seen here.
async fn live_engine(app: &App, engine: EngineId) -> Option<RunInfo> {
    let g = app.slot.lock().await;
    match &*g {
        Slot::Host(h) => h.running().filter(|r| r.engine == engine),
        _ => None,
    }
}

/// The generation a page confirms when it says "yes" without a dialog: the instance that runs now (nothing running is
/// `None`). The host checks it again under its lock before it stops anything.
pub(crate) async fn current_generation(app: &App, engine: EngineId) -> Option<u64> {
    live_engine(app, engine).await.map(|r| r.generation)
}

/// What an update or a rollback may do with a running model. A person who confirmed nothing gets `Refuse`. One who confirmed the
/// instance with generation `g` (the one the dialog showed) gets a stop of that instance only, and the host checks under its
/// lock that it is still that instance (see `IfRunning::StopIfGeneration`): a model that replaced it while the dialog was open
/// or the request was on its way is refused, never stopped.
fn if_running_for(confirmed_generation: Option<u64>) -> IfRunning {
    match confirmed_generation {
        Some(g) => IfRunning::StopIfGeneration(g),
        None => IfRunning::Refuse,
    }
}

/// The instance the confirm dialog shows, from the live host.
fn live_json(live: Option<&RunInfo>) -> Value {
    match live {
        Some(r) => json!({ "running": true, "model": r.model_name, "generation": r.generation }),
        None => json!({ "running": false, "model": Value::Null, "generation": Value::Null }),
    }
}

/// Does what the person confirmed match the instance that runs now? Nothing running needs no confirmation. A running instance needs
/// the confirmation of exactly that generation; otherwise the error names the model that runs now (`engine_update_needs_stop`),
/// and the window asks again about that one.
fn check_confirmation(live: Option<&RunInfo>, confirmed_generation: Option<u64>) -> Result<(), UiErr> {
    match live {
        Some(r) if confirmed_generation != Some(r.generation) => Err(UiErr::new(Coded::new(Code::EngineUpdateNeedsStop).with("model", r.model_name.clone()), &[])),
        _ => Ok(()),
    }
}

/// Called when the confirm dialog opens: the instance that runs right now (its model and generation), read from the engine host.
/// The window shows this model and sends its generation back with the confirmation, so the consent belongs to this instance and
/// to no other.
#[tauri::command]
pub async fn engine_update_prepare(app: A<'_>, req: PrepareReq) -> R<Value> {
    let engine = parse_engine(&req.engine).map_err(|u| u.plain())?;
    Ok(live_json(live_engine(app.inner(), engine).await.as_ref()))
}

#[derive(Deserialize)]
pub struct PrepareReq {
    engine: String,
}

struct Sink {
    app: Arc<App>,
    handle: AppHandle,
    task: String,
    engine: EngineId,
    cancel: Arc<AtomicBool>,
    stage: Mutex<String>,
    last_emit: Mutex<Instant>,
}

impl Progress for Sink {
    fn event(&self, ev: ProgressEvent) {
        let stage_event = if let Some(s) = ev.task.strip_prefix("update: ") {
            *self.stage.lock().unwrap() = s.to_string();
            true
        } else {
            false
        };
        let finished = ev.total_bytes.is_some_and(|t| t > 0 && ev.done_bytes >= t);
        {
            let mut l = self.last_emit.lock().unwrap();
            if !stage_event && !finished && l.elapsed() < Duration::from_millis(150) {
                return;
            }
            *l = Instant::now();
        }
        let pct = ev.total_bytes.filter(|t| *t > 0).map(|t| (ev.done_bytes as f64 / t as f64).min(1.0));
        let stage = self.stage.lock().unwrap().clone();
        emit(
            &self.app,
            &self.handle,
            json!({ "task_id": self.task, "kind": "update", "engine": self.engine.as_str(), "state": "running", "stage": stage, "pct": if stage_event { Value::Null } else { json!(pct) }, "done_bytes": ev.done_bytes, "total_bytes": ev.total_bytes, "ts_ms": now_ms() }),
            false,
        );
    }
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
}

/// The result of an update as the window shows it: what happened, the start-up test, and what became of the user's model.
fn update_result(r: &UpdateAndRestart) -> Value {
    let model = (r.kept_running || r.restarted.is_some() || r.rolled_back.is_some() || r.rollback_error.is_some() || r.old_build_restarted.is_some()).then(|| json!({
        "kept_running": r.kept_running,
        "restarted": r.restarted.unwrap_or(false),
        "restart_error": r.restart_error.is_some(),
        "rolled_back": r.rolled_back,
        "rollback_failed": r.rollback_error.is_some(),
        "rollback_error": r.rollback_error,
        "old_build_restarted": r.old_build_restarted,
    }));
    let Some(u) = &r.update else {
        let detail = r.update_error.clone().unwrap_or_default();
        let mut error = json!({ "outcome": "error", "result": Coded::new(Code::EngineError).with("detail", detail).to_json() });
        if r.kept_running {
            error["model"] = json!(model);
        }
        return error;
    };
    let smoke = u.smoke.as_ref().map(|s| {
        json!({
            "passed": s.passed,
            "kind": match s.kind { plinth_engines::update::SmokeKind::Model => "model", plinth_engines::update::SmokeKind::VersionAndHealth => "version_and_health" },
            "model": s.model,
            "version_line": s.version_line,
            "steps": s.steps.iter().map(|st| json!({ "name": st.name, "ok": st.ok })).collect::<Vec<_>>(),
            "failure": s.failure_code.as_ref().map(|c| c.to_json()),
        })
    });
    json!({
        "engine": u.engine.as_str(),
        "derived": u.derived.as_ref().map(|d| json!({ "status": d.status, "what": d.what, "conversion_bytes": d.conversion_bytes, "conversion_minutes": d.conversion_minutes })),
        "outcome": match u.outcome { UpdateOutcome::Updated => "updated", UpdateOutcome::SwitchedToExisting => "switched", UpdateOutcome::AlreadyLatest => "already_latest", UpdateOutcome::Failed => "failed" },
        "from": u.from,
        "to": u.to,
        "active_version": u.active_version,
        "previous_build": u.previous_build,
        "failed_step": u.failed_step,
        "result": u.result.to_json(),
        "smoke": smoke,
        "checksum_trust": u.checksum_trust.map(trust_str),
        "downloaded_bytes": u.downloaded_bytes,
        "elapsed_ms": u.elapsed_ms,
        "pruned": u.pruned.len(),
        "reclaimed_bytes": u.reclaimed_bytes,
        // what became of the user's model (null = none was running)
        "model": model,
    })
}

/// The exact adopted definition to restart after an update, before the host stops it. The
/// original pin is used unless the update really switched the active build.
fn adopted_restart_match(app: &Arc<App>, host: &plinth_engines::host::EngineHost) -> Option<super::instance_adopt::AdoptMatch> {
    let adopted = host.adopted_run()?;
    let layer = app.instances.lock().unwrap().clone()?;
    let def = layer.store.get(&adopted.alias).ok()?;
    super::instance_adopt::verify_alias_checked(
        host.library.root(),
        &adopted.alias,
        &def.model.library_id,
        Some(def.model.size_bytes),
        def.model.sha256.as_deref(),
    )
}

/// After an update that stopped the model: the instance the window sees follows what the host really runs now.
async fn sync_instance(app: &Arc<App>, handle: &AppHandle, host: &plinth_engines::host::EngineHost, model_was_up: bool) {
    if !model_was_up {
        return;
    }
    // Update/rollback returned with the operation lock released. Take it again while reading and
    // committing the page so a desktop start cannot replace the host between the adopted snapshot
    // and the commit. Runner-exit events do not take this lock, so the generation is checked again
    // under the page lock as well.
    let _operation = host.operation().await;
    // An adopted registry runner has no supervisor status. Update/rollback may have been
    // refused, or its exact stop may have failed: while that adoption is still published, restore
    // the truthful running state without discarding the page's model, projector or run metadata.
    // Once the exact runner really stops, its adopted-exit watch clears the publication and the
    // ordinary status path below is allowed to stop the page too.
    if let Some(info) = host.running().filter(|_| host.adopted_run().is_some()) {
        let generation = info.generation;
        let instance = info.instance.clone();
        // Recover the exact adopted runner's process metadata too. Clearing a failed old
        // restart must not leave a healthy successor with PID 0 or a stale run directory.
        let adopted = host.adopted_run().filter(|ad| ad.generation == generation);
        let previous_page = app.instance.lock().unwrap().clone();
        let layer = app.instances.lock().unwrap().clone();
        let workbench = match &layer {
            Some(layer) => layer.registry.is_workbench(&info.alias).await,
            None => false,
        };
        let (pid, run_dir) = match (adopted, layer) {
            (Some(adopted), Some(layer)) => match layer.registry.runner_handle(&info.alias).await {
                Some(runner) => {
                    let (view, token) = runner.view_with_token();
                    if token == adopted.runner_token() && view.port == Some(info.port)
                        && (view.is_published() || (workbench && view.cleanup_stuck)) {
                        (view.pid.unwrap_or(0), view.run_dir)
                    } else {
                        (0, None)
                    }
                }
                None => (0, None),
            },
            _ if previous_page.instance_id == instance => (previous_page.pid, app.run_dir.lock().unwrap().clone()),
            _ => (0, None),
        };
        #[cfg(test)]
        app.cross_test_gate("engupd.sync.snapshot").await;
        let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        let current = host.adopted_run().is_some_and(|ad| ad.generation == generation)
            && host.running().is_some_and(|run| run.generation == generation && run.instance == instance);
        if !current {
            return;
        }
        let runtime_warning = super::runtime_warning::for_running(
            host.library.root(),
            info.engine,
            Some(&info.build),
            &info.options,
            &[],
            run_dir.as_deref(),
        );
        if let Some(w) = &runtime_warning {
            app.log(handle, "warn", "engines", format!("Runtime notice: {}", w.english()));
        }
        *app.run_dir.lock().unwrap() = run_dir;
        if !workbench {
            *app.launch_spec.lock().unwrap() = None;
        }
        {
            let mut g = app.instance.lock().unwrap();
            g.state = "running";
            if !workbench {
                g.alias = info.alias;
                g.port = info.port;
            }
            g.engine = info.engine.to_string();
            g.build = Some(info.build.clone());
            if g.instance_id != info.instance {
                g.started_ms = now_ms();
            }
            g.pid = pid;
            g.instance_id = info.instance;
            g.mmproj = info.options.mmproj;
            g.runtime_warning = runtime_warning;
            g.message = Some(Coded::new(Code::InstRunning));
        }
        app.emit_instance(handle);
        return;
    }
    let status = host.supervisor.status().await;
    let known = host.running().map(|r| (r.build, r.options));
    {
        let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        match status {
            Some(st) if st.pid.is_some() && !matches!(st.state, plinth_engines::supervisor::InstanceState::Crashed { .. }) => {
                let runtime_warning = known.as_ref().and_then(|(b, options)| {
                    super::runtime_warning::for_running(host.library.root(), st.engine, Some(b), options, &[], Some(&st.run_dir))
                });
                if let Some(w) = &runtime_warning {
                    app.log(handle, "warn", "engines", format!("Runtime notice: {}", w.english()));
                }
                *app.run_dir.lock().unwrap() = Some(st.run_dir.clone());
                *app.launch_spec.lock().unwrap() = None;
                {
                    let mut g = app.instance.lock().unwrap();
                    g.state = "running";
                    g.alias = st.alias.clone();
                    g.engine = st.engine.to_string();
                    g.build = known.as_ref().map(|(b, _)| b.clone());
                    g.port = st.port;
                    g.pid = st.pid.unwrap_or(0);
                    g.instance_id = st.id.clone();
                    g.started_ms = now_ms();
                    g.runtime_warning = runtime_warning;
                    g.message = Some(Coded::new(Code::InstRunning));
                }
            }
            _ => {
                *app.run_dir.lock().unwrap() = None;
                *app.launch_spec.lock().unwrap() = None;
                *app.instance.lock().unwrap() = Instance::stopped();
            }
        }
    }
    app.emit_instance(handle);
}

#[tauri::command]
pub async fn engine_update_run(handle: AppHandle, app: A<'_>, req: RunReq) -> R<String> {
    let engine = parse_engine(&req.engine).map_err(|u| u.plain())?;
    let sample = if req.pick_sample && engine == EngineId::LlamaCpp {
        let Some(path) = engine::pick_sample(&handle) else { return Ok(String::new()); };
        Some(path)
    } else { None };
    start_update_with_sample(app.inner().clone(), handle, engine, req.confirmed_generation, sample).await
}

/// Starts the update job itself, with no Tauri command around it: the window and the gateway's `/admin` page both use it.
/// `confirmed_generation` is the instance the person agreed may be stopped; `None` stops nothing and refuses a running
/// model (see [`check_confirmation`]).
pub(crate) async fn start_update(app: Arc<App>, handle: AppHandle, engine: EngineId, confirmed_generation: Option<u64>) -> Result<String, String> {
    start_update_with_sample(app, handle, engine, confirmed_generation, None).await
}

async fn start_update_with_sample(app: Arc<App>, handle: AppHandle, engine: EngineId, confirmed_generation: Option<u64>, sample: Option<std::path::PathBuf>) -> Result<String, String> {
    if matches!(app.instance.lock().unwrap().state, "starting" | "stopping") {
        return Err(UiErr::new(Coded::new(Code::EngineUpdateBusy), &[]).plain());
    }
    // Is confirmation needed, and does it belong to the instance that runs? From the live instance and the generation the dialog
    // showed, not from what the window cached.
    let live = live_engine(&app, engine).await;
    check_confirmation(live.as_ref(), confirmed_generation).map_err(|u| u.plain())?;
    let if_running = if_running_for(confirmed_generation);
    let cancel = begin(&app).map_err(|c| UiErr::of(c).plain())?;
    let task = app.next_id("engupd");
    let t2 = task.clone();
    tauri::async_runtime::spawn(async move {
        let outcome = run_update(&app, &handle, &t2, engine, cancel.clone(), live.is_some(), if_running, sample).await;
        let payload = match outcome {
            Ok(result) => {
                let state = match result["outcome"].as_str() {
                    Some("updated" | "switched") => "updated",
                    Some("already_latest") => "already_latest",
                    _ if cancel.load(Ordering::SeqCst) => "cancelled",
                    _ => "failed",
                };
                json!({ "task_id": t2, "kind": "update", "engine": engine.as_str(), "state": state, "result": result, "ts_ms": now_ms() })
            }
            Err(u) => json!({ "task_id": t2, "kind": "update", "engine": engine.as_str(), "state": "failed", "result": { "outcome": "error", "result": u.coded.to_json() }, "ts_ms": now_ms() }),
        };
        app.log(&handle, if payload["state"] == "updated" || payload["state"] == "already_latest" { "info" } else { "warn" }, "engines", format!("Engine update finished: {}", payload["state"].as_str().unwrap_or("")));
        emit(&app, &handle, payload, true);
    });
    Ok(task)
}

fn mark_switching(app: &App, handle: &AppHandle, expected: Option<&str>) -> Result<(), UiErr> {
    {
        let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        let mut g = app.instance.lock().unwrap();
        if expected.is_some_and(|id| g.instance_id != id || g.state != "running") {
            return Err(UiErr::of(Coded::new(Code::SwitchBusy)));
        }
        g.state = "starting";
        g.message = Some(Coded::new(Code::InstPreparing));
    }
    app.emit_instance(handle);
    Ok(())
}

async fn run_update(app: &Arc<App>, handle: &AppHandle, task: &str, engine: EngineId, cancel: Arc<AtomicBool>, model_up: bool, if_running: IfRunning, sample: Option<std::path::PathBuf>) -> Result<Value, UiErr> {
    let root = app.library_root().await;
    let (a2, r2) = (app.clone(), root.clone());
    let updater = Arc::new(tokio::task::spawn_blocking(move || make_updater(&a2, &r2)).await.map_err(|e| UiErr::new(Coded::new(Code::InternalError).with("detail", e.to_string()), &[]))??);
    // Only a build with a trusted checksum is ever installed. This asks the saved answer first (no new request within 24 hours).
    let u2 = updater.clone();
    let info = tokio::task::spawn_blocking(move || u2.check(engine, false)).await.map_err(|e| UiErr::new(Coded::new(Code::InternalError).with("detail", e.to_string()), &[]))?;
    if info.problem.is_some() || info.blocked.is_some() || info.source == Some(plinth_engines::update::FetchOrigin::StaleCache)
        || (info.update_available && !info.checksum_trust.is_some_and(|t| t.is_trusted())) {
        let via = if info.checksum_trust == Some(ChecksumTrust::MirrorOnly) { "a download mirror" } else { "nowhere" };
        return Err(UiErr::new(Coded::new(Code::UpdateUnverified).with("build", info.latest_version.clone().unwrap_or_default()).with("via", via).with("has_token", false), &[]));
    }
    let host = engine::ensure_host(app, handle, &root).await?;
    let workbench = if model_up && matches!(engine, EngineId::LlamaCpp | EngineId::Polystrata | EngineId::Basalt) {
        engine::workbench::Restart::capture(app, &host).await?
    } else { None };
    let adopted_restart = if model_up && workbench.is_none() { adopted_restart_match(app, &host) } else { None };
    let has_restart = adopted_restart.is_some() || workbench.is_some();
    let previous_build = if has_restart { host.running().map(|run| run.build) } else { None };
    let mut old_pointer = if has_restart { plinth_engines::active::read(&EngLibrary::new(&root), engine) } else { None };
    let staged = matches!(engine, EngineId::Polystrata | EngineId::Basalt) && workbench.is_some();
    let stop_first = model_up && !staged;
    if stop_first {
        mark_switching(app, handle, None)?;
    } else if let Some((_, page)) = &workbench {
        // The old process still serves requests. The update mutex remains held independently.
        app.eng_update.lock().unwrap().staging_instance = Some(page.instance_id.clone());
    }
    app.log(handle, "info", "engines", format!("Updating {}{}", engine.label(), if stop_first { " (the running model is stopped and started again afterwards)" } else { "" }));
    let sink = Sink { app: app.clone(), handle: handle.clone(), task: task.to_string(), engine, cancel, stage: Mutex::new("lookup".into()), last_emit: Mutex::new(Instant::now() - Duration::from_secs(1)) };
    emit(app, handle, json!({ "task_id": task, "kind": "update", "engine": engine.as_str(), "state": "running", "stage": "lookup", "pct": Value::Null, "ts_ms": now_ms() }), false);
    let update_options = UpdateOptions { smoke_model: sample, ..Default::default() };
    #[cfg(test)]
    app.cross_test_gate("engupd.staging").await;
    let res = if staged {
        if let Some((plan, page)) = workbench.as_ref() {
            let plan = plan.clone();
            let (app, handle, id) = (app.clone(), handle.clone(), page.instance_id.clone());
            host.update_engine_with_preflight(&updater, engine, &update_options, if_running, &sink, move |report| {
                #[cfg(test)]
                app.cross_sync_test_gate("engupd.before_preflight");
                let expected = report.to.as_deref().ok_or_else(|| "the update did not name the build it made active".to_string())?;
                plan.preflight_update_build(expected).map_err(|u| u.english())?;
                // Only a successful preflight leads to an actual stop under the host lock.
                mark_switching(&app, &handle, Some(&id)).map_err(|u| u.english())
            }).await
        } else {
            host.update_engine(&updater, engine, &update_options, if_running, &sink).await
        }
    } else {
        host.update_engine(&updater, engine, &update_options, if_running, &sink).await
    };
    let follow_active = res.as_ref().ok().and_then(|r| r.update.as_ref()).is_some_and(|u| {
        matches!(u.outcome, UpdateOutcome::Updated | UpdateOutcome::SwitchedToExisting)
    });
    // A library with no active.json still has a real previous installed build. The update
    // report names its folder; retain it so a failed first start on the new build can restore
    // that exact selection instead of leaving the new pointer in place.
    if old_pointer.is_none() && follow_active {
        old_pointer = res.as_ref().ok().and_then(|r| r.update.as_ref()).and_then(|u| u.previous_build.clone()).map(|active| {
            plinth_engines::active::ActivePointer { active, previous: None, switched_at: String::new(), note: String::new() }
        });
    }
    use engine::workbench::Resume;
    let basalt_switch = res.as_ref().ok().and_then(|r| r.basalt_switch.as_ref());
    let restart = |follow: bool, restored: Option<plinth_engines::active::ActivePointer>| {
        let (workbench, adopted_restart, host, previous_build) = (&workbench, &adopted_restart, &host, &previous_build);
        async move {
            let expected = if engine == EngineId::Basalt && follow {
                let switch = plinth_engines::active::BasaltSwitch::required(basalt_switch).map_err(|e| errors::from_engines(&e))?;
                switch.check().map_err(|e| errors::from_engines(&e))?;
                Some(switch.selected())
            } else {
                restored.as_ref()
            };
            if let Some((plan, page)) = workbench.as_ref() {
                let build = if follow { None } else { previous_build.clone() };
                if engine == EngineId::Basalt {
                    plan.resume_checked(app, handle, host, page.clone(), build, expected).await
                } else {
                    plan.resume(app, handle, host, page.clone(), build).await
                }
            } else {
                let matched = adopted_restart.as_ref().expect("checked restart");
                super::prepare::start_adopted_inner_for_update(app, Some(handle), matched, None, follow, true, previous_build.clone()).await.map(|()| Resume::Started)
            }
        }
    };
    let should_restart = has_restart && host.adopted_run().is_none() && res.is_ok() && host.running().is_none()
        && !(engine == EngineId::Basalt && staged && !follow_active);
    let mut stopped_by_user = false;
    let mut stop_error = None;
    let restart_error = if should_restart {
        #[cfg(test)]
        app.cross_test_gate("engupd.stopped").await;
        match restart(follow_active, None).await {
            Ok(Resume::Started) => None,
            Ok(Resume::Stopped) => { stopped_by_user = true; None }
            // The build started. Failed cleanup must not undo the selection
            // or launch another process beside the registry's pending owner.
            Ok(Resume::StopFailed(err)) => {
                stop_error = Some(err);
                None
            }
            Err(err) => Some(err),
        }
    } else {
        None
    };
    // A successor may have won the host after the update returned. Never restore or stop that
    // successor; only an actual restart failure of our own may roll the active pointer back.
    let mut recovery_error = None;
    let mut recovered = false;
    let mut pointer_restored = false;
    let mut restored_selection = None;
    if follow_active {
        if let Some(err) = restart_error.as_ref().filter(|err| err.coded.code != Code::SwitchBusy) {
            #[cfg(test)]
            app.cross_test_gate("engupd.before_restore").await;
            // Serialize the successor check and pointer restoration with host starts. If a
            // successor won first, its model and the update it observed are left alone. If the
            // restore wins first, a later successor legitimately starts after the old pointer.
            let operation = host.operation().await;
            if host.running().is_some() {
                recovery_error = Some("a newer model started before the old build could be restored; the successor was left running".into());
            } else if engine == EngineId::Basalt {
                match plinth_engines::active::BasaltSwitch::required(basalt_switch)
                    .and_then(|s| s.restore("restored after adopted update restart failed"))
                {
                    Ok(pointer) => {
                        restored_selection = Some(pointer);
                        pointer_restored = true;
                    }
                    Err(e) => recovery_error = Some(e.to_string()),
                }
            } else {
                match old_pointer.as_ref() {
                    Some(pointer) => {
                        let note = "restored after adopted update restart failed";
                        let restore = if engine == EngineId::Polystrata && workbench.is_some() {
                            updater.restore_polystrata_switch(pointer, note).map(|p| restored_selection = Some(p))
                        } else {
                            plinth_engines::active::restore(&EngLibrary::new(&root), engine, pointer, note)
                        };
                        match restore {
                            Ok(()) => pointer_restored = true,
                            Err(e) => recovery_error = Some(e.to_string()),
                        }
                    }
                    None => recovery_error = Some("there was no active build to put back".into()),
                }
            }
            drop(operation);
            if pointer_restored {
                #[cfg(test)]
                app.cross_test_gate("engupd.recovery.before_start").await;
                if restored_selection.is_some() && plinth_engines::active::read(&EngLibrary::new(&root), engine) != restored_selection {
                    pointer_restored = false;
                    recovery_error = Some("the selected build changed before recovery; it was left untouched".into());
                } else {
                    match restart(false, restored_selection.clone()).await {
                        Ok(Resume::Started) => recovered = true,
                        Ok(Resume::Stopped) => stopped_by_user = true,
                        Ok(Resume::StopFailed(e)) => stop_error = Some(e),
                        Err(recovery) => {
                            if engine == EngineId::Basalt && plinth_engines::active::read(&EngLibrary::new(&root), engine) != restored_selection {
                                pointer_restored = false;
                            }
                            recovery_error = Some(format!("{err:?}; {recovery:?}"));
                        }
                    }
                }
            }
        }
    }
    // The exact stop already published its error and retained its exit watch.
    // A host snapshot alone cannot tell a draining runner from a serving one.
    if stop_error.is_none() {
        sync_instance(app, handle, &host, model_up).await;
    }
    {
        let mut status = app.eng_update.lock().unwrap();
        // A refused preflight may retain the original process, then release
        // the operation lock to its queued Stop before we synchronize the page.
        if stop_error.is_none() && status.stop_requested.is_some() && status.stop_requested == status.staging_instance
            && (res.as_ref().is_ok_and(|r| r.kept_running) || restart_error.is_some()) && host.running().is_none() {
            stopped_by_user = true;
        }
        status.staging_instance = None;
        status.stop_requested = None;
    }
    let mut r = res.map_err(|e| match &e {
        // a model the person did not agree to stop is running now: nothing was stopped
        plinth_engines::Error::AlreadyRunning { id } => UiErr::new(Coded::new(Code::EngineUpdateNeedsStop).with("model", id.clone()), &[]),
        _ => errors::from_engines(&e),
    })?;
    // The desktop may have resumed a model after the host returned. A successor
    // must never inherit the original runner's uninterrupted status.
    if r.kept_running {
        r.kept_running = workbench.as_ref().is_some_and(|(_, page)| {
            host.adopted_run().is_some_and(|ad| engine::adopted_page_token(&ad) == page.instance_id)
        });
    }
    // Read only the selected record for reporting. Listing all installed builds
    // here could recover unrelated records after a concurrent change of selection.
    let selected_version = || {
        let lib = EngLibrary::new(&root);
        let pointer = plinth_engines::active::read(&lib, engine)?;
        let name = Path::new(&pointer.active);
        if name.file_name()? != name.as_os_str() { return None; }
        let record = lib.build_dir(engine, &pointer.active).join("engine.json");
        serde_json::from_slice::<Value>(&std::fs::read(record).ok()?).ok()?.get("version")?.as_str().map(str::to_string)
    };
    if let Some(err) = stop_error {
        app.log(handle, "warn", "engines", err.english());
        let mut value = update_result(&r);
        value["outcome"] = json!("failed");
        value["failed_step"] = json!("stop");
        value["result"] = err.coded.to_json();
        value["active_version"] = json!(selected_version());
        // No completed stop or restart to display. Preserve a prior launch
        // failure if cleanup failed during recovery of the previous build.
        value["model"] = json!({
            "stop_failed": true, "stopped_by_user": false, "restarted": false,
            "rolled_back": pointer_restored, "restart_error": restart_error.is_some(),
            "restart_detail": restart_error.as_ref().map(UiErr::english),
        });
        return Ok(value);
    }
    if stopped_by_user && pointer_restored && recovery_error.is_none() {
        r.rolled_back = Some(true);
        if let Some(u) = &mut r.update {
            u.outcome = UpdateOutcome::Failed;
            u.failed_step = Some("restart".into());
            u.active_version = selected_version();
            u.result = Coded::new(Code::UpdateSwitchFailed);
            u.message = format!("{} The previous build was restored. The model stayed stopped at the user's request.", u.message);
        }
    } else if recovered {
        if let Some(u) = &mut r.update {
            u.outcome = UpdateOutcome::Failed;
            u.failed_step = Some("restart".into());
            u.active_version = host.running().map(|run| run.build.version);
            u.message = format!("{} The adopted model could not start on the new build, so the previous build was restored and started again; the update was not kept.", u.message);
            u.result = plinth_core::msg::Coded::new(Code::UpdateSwitchFailed);
        }
        r.rolled_back = Some(true);
        r.old_build_restarted = Some(true);
    } else if let Some(why) = recovery_error {
        r.rolled_back = Some(false);
        r.rollback_error = Some(why.clone());
        r.old_build_restarted = Some(false);
        if let Some(u) = &mut r.update {
            if pointer_restored {
                // The new pointer was undone, but the old process could not be restored. Do not
                // report the new build as successfully kept or as the active selection.
                u.outcome = UpdateOutcome::Failed;
                u.failed_step = Some("restart".into());
                u.result = plinth_core::msg::Coded::new(Code::UpdateSwitchFailed);
                u.active_version = selected_version();
                u.message = format!("{} The previous build was restored, but the adopted model could not start on it either: {why}", u.message);
            } else {
                if staged || engine == EngineId::Basalt {
                    u.outcome = UpdateOutcome::Failed;
                    u.failed_step = Some("restart".into());
                    u.result = Coded::new(Code::UpdateSwitchFailed);
                    u.active_version = selected_version();
                }
                if engine == EngineId::Basalt {
                    u.previous_build = None;
                    u.message = format!("The Basalt restart failed ({}). The previous selection could not be recovered: {why}",
                        restart_error.as_ref().map(UiErr::english).unwrap_or_default());
                } else {
                    u.message = format!("{} The adopted model could not be restored either: {why}", u.message);
                }
            }
        }
    }
    if let (Some(err), Some(u)) = (&restart_error, &mut r.update) {
        if u.failed_step.as_deref() == Some("restart") {
            u.result = Coded::new(Code::UpdateSwitchFailed).with("detail", err.english());
        }
    }
    if let Some(u) = &r.update {
        app.log(handle, if u.outcome == UpdateOutcome::Failed { "warn" } else { "info" }, "engines", u.message.clone());
    }
    let mut value = update_result(&r);
    if stopped_by_user {
        value["model"]["stopped_by_user"] = json!(true);
        value["model"]["restarted"] = json!(false);
        value["model"]["restart_error"] = json!(restart_error.is_some());
    }
    if let Some(err) = restart_error {
        value["model"]["restarted"] = json!(false);
        value["model"]["restart_error"] = json!(true);
        value["model"]["restart_detail"] = json!(err.english());
    } else if should_restart && !stopped_by_user {
        value["model"]["restarted"] = json!(true);
        value["model"]["restart_error"] = json!(false);
        value["model"]["old_build_restarted"] = json!(false);
    }
    Ok(value)
}

#[derive(Deserialize)]
pub struct RollbackReq {
    engine: String,
    /// As for [`RunReq::confirmed_generation`].
    #[serde(default)]
    confirmed_generation: Option<u64>,
}

/// Points an engine back at its previous build. A running model is stopped first (the old build is only switched to while
/// nothing runs from the current one) and is not started again by this: the result says so, and Studio starts it.
#[tauri::command]
pub async fn engine_rollback(handle: AppHandle, app: A<'_>, req: RollbackReq) -> R<Value> {
    let engine = parse_engine(&req.engine).map_err(|u| u.plain())?;
    start_rollback(app.inner().clone(), handle, engine, req.confirmed_generation).await
}

/// Starts a rollback with no Tauri command around it (the window and the gateway's `/admin` page both use it). The same
/// confirmation rule as [`start_update`].
pub(crate) async fn start_rollback(app: Arc<App>, handle: AppHandle, engine: EngineId, confirmed_generation: Option<u64>) -> Result<Value, String> {
    if matches!(app.instance.lock().unwrap().state, "starting" | "stopping") {
        return Err(UiErr::new(Coded::new(Code::EngineUpdateBusy), &[]).plain());
    }
    // The same rule as the update: the confirmation must belong to the instance that runs now, and the host checks it again under
    // its lock when it stops it.
    let live = live_engine(&app, engine).await;
    check_confirmation(live.as_ref(), confirmed_generation).map_err(|u| u.plain())?;
    begin(&app).map_err(|c| UiErr::of(c).plain())?;
    let out = rollback_run(&app, &handle, engine, live.is_some(), if_running_for(confirmed_generation)).await;
    let payload = match &out {
        Ok(v) => json!({ "kind": "rollback", "engine": engine.as_str(), "state": "rolled_back", "result": v, "ts_ms": now_ms() }),
        Err(u) => json!({ "kind": "rollback", "engine": engine.as_str(), "state": "failed", "result": { "outcome": "error", "result": u.coded.to_json() }, "ts_ms": now_ms() }),
    };
    emit(&app, &handle, payload, true);
    out.map_err(|u| u.plain())
}

async fn rollback_run(app: &Arc<App>, handle: &AppHandle, engine: EngineId, model_up: bool, if_running: IfRunning) -> Result<Value, UiErr> {
    let root = app.library_root().await;
    let host = engine::ensure_host(app, handle, &root).await?;
    let (a2, r2) = (app.clone(), root.clone());
    let updater = tokio::task::spawn_blocking(move || make_updater(&a2, &r2)).await.map_err(|e| UiErr::new(Coded::new(Code::InternalError).with("detail", e.to_string()), &[]))??;
    // The host stops the model (only the instance that was confirmed, checked under its lock) and points the engine back, in one operation.
    let res = host.rollback_engine(&updater, engine, if_running).await;
    sync_instance(app, handle, &host, model_up).await;
    let rep = res.map_err(|e| match &e {
        plinth_engines::Error::AlreadyRunning { id } => UiErr::new(Coded::new(Code::EngineUpdateNeedsStop).with("model", id.clone()), &[]),
        _ => errors::from_engines(&e),
    })?;
    app.log(handle, "info", "engines", rep.message.clone());
    Ok(json!({ "outcome": "rolled_back", "engine": engine.as_str(), "from": rep.from, "to": rep.to, "result": rep.result.to_json(), "model_stopped": model_up }))
}
#[cfg(test)]
pub(crate) async fn rv_accept_sync_instance(app: &Arc<App>, handle: &AppHandle, host: &plinth_engines::host::EngineHost, model_was_up: bool) {
    sync_instance(app, handle, host, model_was_up).await;
}

#[cfg(test)]
pub(crate) async fn rv_accept_run_update(
    app: &Arc<App>,
    handle: &AppHandle,
    task: &str,
    engine: EngineId,
    cancel: Arc<AtomicBool>,
    model_up: bool,
    if_running: IfRunning,
    sample: Option<std::path::PathBuf>,
) -> Result<Value, UiErr> {
    run_update(app, handle, task, engine, cancel, model_up, if_running, sample).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine_info(engine: EngineId, installed: &str, latest: &str, trust: ChecksumTrust, update_available: bool) -> EngineUpdateInfo {
        EngineUpdateInfo {
            engine,
            label: engine.label().into(),
            support: UpdateSupport::Automatic,
            support_note: None,
            installed_version: Some(installed.into()),
            installed_backend: Some(plinth_engines::Backend::HipRdna4),
            installed_release: None,
            latest_version: Some(latest.into()),
            upstream_version: Some(latest.into()),
            blocked: None,
            latest_release: None,
            release_notes_url: Some("https://example.invalid/release".into()),
            published_at: None,
            download_bytes: Some(10_000_000),
            update_available,
            control_repair: false,
            sha256_published: true,
            checksum_trust: Some(trust),
            compat_data: None,
            known_issues: vec![],
            previous_build: None,
            checked_at: "2026-12-22T00:00:00Z".into(),
            source: Some(plinth_engines::update::FetchOrigin::Network),
            note: None,
            problem: None,
            derived: None,
            other_gpus: None,
        }
    }

    #[test]
    fn strata_engine_json_uses_component_order_for_can_update_and_keeps_latest_distinct_from_verified() {
        let t = tempfile::tempdir().unwrap();
        let u = Updater::new(EngLibrary::new(t.path()), &[], None).unwrap();
        // Installed RC + trusted final: the desktop must expose can_update=true (the Update button's gate)
        // and report the final package as latest/verified.
        let rc = engine_info(EngineId::Strata, "0.1.89-rc.1", "0.1.89", ChecksumTrust::GithubOfficial, true);
        let j = engine_json(&u, &rc);
        assert_eq!((j["blocked"].as_str(), j["can_update"].as_bool(), j["update_available"].as_bool()), (None, Some(true), Some(true)), "{j}");
        assert_eq!((j["installed_version"].as_str(), j["latest_version"].as_str(), j["verified_version"].as_str()), (Some("0.1.89-rc.1"), Some("0.1.89"), Some("0.1.89")), "{j}");

        // Installed final + candidate RC: the RC is older, so blocked=ahead and no Update button.
        let ahead = engine_info(EngineId::Strata, "0.1.89", "0.1.89-rc.1", ChecksumTrust::GithubOfficial, false);
        let j = engine_json(&u, &ahead);
        assert_eq!((j["blocked"].as_str(), j["can_update"].as_bool()), (Some("ahead"), Some(false)), "{j}");
        assert_eq!(j["latest_version"].as_str(), Some("0.1.89-rc.1"));
        assert_eq!(j["verified_version"].as_str(), Some("0.1.89-rc.1"), "latest and verified stay governed by trust/block rules; the candidate is not offered as an update");

        // Same-version companion repair remains available and is not reclassified as ahead.
        let mut repair = engine_info(EngineId::Strata, "0.1.89", "0.1.89", ChecksumTrust::GithubOfficial, true);
        repair.control_repair = true;
        let j = engine_json(&u, &repair);
        assert_eq!((j["blocked"].as_str(), j["can_update"].as_bool(), j["control_repair"].as_bool()), (None, Some(true), Some(true)), "{j}");

        // Unknown version ordering blocks with unknown_version.
        let unknown = engine_info(EngineId::Strata, "not-a-version", "0.1.89", ChecksumTrust::GithubOfficial, true);
        let j = engine_json(&u, &unknown);
        assert_eq!((j["blocked"].as_str(), j["can_update"].as_bool()), (Some("unknown_version"), Some(false)), "{j}");

        // Offline cache still wins over ordering.
        let mut offline = engine_info(EngineId::Strata, "0.1.89-rc.1", "0.1.89", ChecksumTrust::GithubOfficial, true);
        offline.source = Some(plinth_engines::update::FetchOrigin::StaleCache);
        let j = engine_json(&u, &offline);
        assert_eq!((j["blocked"].as_str(), j["can_update"].as_bool()), (Some("offline"), Some(false)), "{j}");

        // Untrusted final is not offered; latest_version remains the feed version while verified_version is null.
        let untrusted = engine_info(EngineId::Strata, "0.1.89-rc.1", "0.1.89", ChecksumTrust::MirrorOnly, true);
        let j = engine_json(&u, &untrusted);
        assert_eq!((j["blocked"].as_str(), j["can_update"].as_bool()), (Some("mirror_only"), Some(false)), "{j}");
        assert_eq!(j["latest_version"].as_str(), Some("0.1.89"));
        assert!(j["verified_version"].is_null(), "untrusted latest is not verified: {j}");

        // Other engines keep the existing global comparator: b13132 is newer than b12977 -> ahead.
        let llama = engine_info(EngineId::LlamaCpp, "b13132", "b12977", ChecksumTrust::GithubOfficial, false);
        let j = engine_json(&u, &llama);
        assert_eq!((j["blocked"].as_str(), j["can_update"].as_bool()), (Some("ahead"), Some(false)), "{j}");
    }

    #[test]
    fn without_a_live_model_the_update_never_stops_one() {
        // None is also what a person who did not confirm anything gets: whatever starts meanwhile is refused, not stopped.
        assert_eq!(if_running_for(None), IfRunning::Refuse);
        assert_eq!(if_running_for(Some(7)), IfRunning::StopIfGeneration(7));
    }

    fn run_info(model: &str, generation: u64) -> RunInfo {
        use plinth_engines::{types::PresetId, BuildRef};
        RunInfo {
            engine: EngineId::LlamaCpp,
            build: BuildRef { engine: EngineId::LlamaCpp, version: "b1".into(), backend: plinth_engines::Backend::Cpu },
            commit: None,
            model_name: model.into(),
            model_path: "m.gguf".into(),
            model_library_id: None,
            options: Default::default(),
            preset: PresetId::Balanced,
            hardware: Default::default(),
            origin: plinth_engines::host::LoadOrigin::Manual,
            port: 1,
            alias: model.into(),
            instance: format!("engine-{generation}"),
            ready_ms: 0,
            generation,
        }
    }

    #[test]
    fn the_confirmation_belongs_to_the_instance_the_dialog_showed() {
        // nothing runs: nothing to confirm
        assert!(check_confirmation(None, None).is_ok());
        assert!(check_confirmation(None, Some(3)).is_ok(), "the model the dialog showed has stopped meanwhile");
        // a model runs and nothing was confirmed
        let e = check_confirmation(Some(&run_info("alpha", 5)), None).unwrap_err().plain();
        assert!(e.contains("engine_update_needs_stop") && e.contains("alpha"), "{e}");
        // the dialog showed generation 4, a different model (generation 5) runs now: the old consent is not used for it, and the error
        // names the model that runs now, and the window reads the instance again and asks about that one
        let e = check_confirmation(Some(&run_info("beta", 5)), Some(4)).unwrap_err().plain();
        assert!(e.contains("beta") && !e.contains("alpha"), "{e}");
        // the one that was confirmed is the one that runs
        assert!(check_confirmation(Some(&run_info("alpha", 5)), Some(5)).is_ok());
        // what the host is told to stop is that generation and no other
        assert_eq!(if_running_for(Some(5)), IfRunning::StopIfGeneration(5));
        let shown = live_json(Some(&run_info("alpha", 5)));
        assert_eq!((shown["model"].as_str(), shown["generation"].as_u64(), shown["running"].as_bool()), (Some("alpha"), Some(5), Some(true)));
        assert_eq!(live_json(None)["running"], false);
    }

    struct NoopLauncher;

    impl plinth_engines::instances::InstanceLauncher for NoopLauncher {
        fn prepare<'a>(&'a self, _definition: &'a plinth_engines::instances::Instance) -> plinth_engines::instances::LaunchFut<'a, Result<plinth_engines::instances::InstanceLaunch, plinth_engines::manage::ManageError>> {
            Box::pin(async { unreachable!("no launch is needed for the exact-alias match") })
        }
    }

    #[tokio::test]
    async fn adopted_restart_match_uses_the_exact_alias_not_row_ambiguity() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = EngLibrary::new(tmp.path().join("lib"));
        let model = lib.root().join("models/owner/repo/rev/model.gguf");
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, b"GGUF").unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let instances = crate::real::instances::Instances::build(&lib, None, Arc::new(NoopLauncher), &data, true).unwrap();
        for alias in ["default", "named"] {
            instances.store.put(&plinth_engines::instances::Instance::new(
                alias,
                None,
                plinth_engines::instances::EngineRef::no_build_selected(EngineId::LlamaCpp),
                plinth_engines::instances::ModelRef { sha256: None, library_id: "owner/repo/rev/model.gguf".into(), name: "model.gguf".into(), size_bytes: 4, shards: 1 },
                plinth_engines::instances::LaunchParams::default(),
            )).unwrap();
        }
        let app = Arc::new(App::for_test(tmp.path()));
        *app.instances.lock().unwrap() = Some(Arc::new(instances));
        let gateway = plinth_engines::gateway::Gateway::start(plinth_engines::gateway::GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
        let host = Arc::new(plinth_engines::host::EngineHost::new(lib, gateway));
        host.adopt_run_for(run_info("named", 7), 11);
        let matched = adopted_restart_match(&app, &host).expect("the adopted named alias has an exact restart match");
        assert_eq!(matched.alias, "named");
        assert_eq!(matched.library_id, "owner/repo/rev/model.gguf");
    }

    #[tokio::test]
    async fn adopted_page_is_preserved_until_its_exact_publication_stops() {
        let tmp = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(tmp.path()));
        let handle = tauri::Builder::default().any_thread().manage(app.clone())
            .build(tauri::generate_context!()).expect("isolated Tauri handle").handle().clone();
        let gateway = plinth_engines::gateway::Gateway::start(plinth_engines::gateway::GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            ..Default::default()
        }).await.unwrap();
        let host = Arc::new(plinth_engines::host::EngineHost::new(EngLibrary::new(tmp.path().join("lib")), gateway));
        let projector = tmp.path().join("explicit.gguf");
        let mut published = run_info("alpha", 7);
        published.options.mmproj = Some(plinth_engines::MmprojChoice::File(projector.clone()));
        let publication = host.adopt_run_for(published, 11);
        let instance_id = host.running().unwrap().instance;
        *app.instance.lock().unwrap() = Instance {
            state: "starting",
            repo: "owner/repo".into(),
            file: "model.gguf".into(),
            library_id: Some("owner/repo/main/model.gguf".into()),
            mmproj: Some(plinth_engines::MmprojChoice::File(projector.clone())),
            port: 1,
            pid: 42,
            instance_id,
            ..Instance::stopped()
        };

        // A refused update/rollback leaves the adopted publication alive. Synchronization must
        // restore running without inventing a supervisor stop or losing the effective projector.
        sync_instance(&app, &handle, &host, true).await;
        let page = app.instance.lock().unwrap().clone();
        assert_eq!(page.state, "running");
        assert_eq!(page.pid, 42);
        assert_eq!(page.repo, "owner/repo");
        assert_eq!(page.library_id.as_deref(), Some("owner/repo/main/model.gguf"));
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::File(projector)));

        // Once that exact adopted publication really ends, the same synchronizer may stop it.
        assert!(host.clear_adopted_generation(publication, plinth_engines::host::Ended::Stopped));
        sync_instance(&app, &handle, &host, true).await;
        assert_eq!(app.instance.lock().unwrap().state, "stopped");

        // A successor published between the operation and page synchronization is not the old
        // stopped model: preserve its route/page too, rather than applying the old outcome to it.
        host.adopt_run_for(run_info("beta", 8), 12);
        sync_instance(&app, &handle, &host, true).await;
        let successor = app.instance.lock().unwrap().clone();
        assert_eq!(successor.state, "running");
        assert_eq!(successor.instance_id, host.running().unwrap().instance);

        // Pause after reading an adopted snapshot, then replace it before the page lock. The
        // stale alpha must not overwrite beta's identity, route or projector.
        let gate = app.test_gate("engupd.sync.snapshot");
        let mut alpha = run_info("stale-alpha", 9);
        alpha.port = 111;
        alpha.options.mmproj = Some(plinth_engines::MmprojChoice::Off);
        host.adopt_run_for(alpha, 13);
        let (app2, handle2, host2) = (app.clone(), handle.clone(), host.clone());
        let task = tokio::spawn(async move { sync_instance(&app2, &handle2, &host2, true).await });
        gate.reached().await;
        let mut beta = run_info("live-beta", 10);
        beta.port = 222;
        host.adopt_run_for(beta, 14);
        let live = host.running().unwrap();
        *app.instance.lock().unwrap() = Instance {
            state: "running",
            repo: "live/beta".into(),
            file: "beta.gguf".into(),
            port: 222,
            instance_id: live.instance,
            mmproj: None,
            ..Instance::stopped()
        };
        gate.open();
        task.await.unwrap();
        let page = app.instance.lock().unwrap().clone();
        assert_eq!(page.repo, "live/beta");
        assert_eq!(page.file, "beta.gguf");
        assert_eq!(page.port, 222);
        assert_eq!(page.instance_id, host.running().unwrap().instance);
        assert_eq!(page.mmproj, None);
    }

    #[test]
    fn a_failed_record_restore_is_shown_as_a_rollback_failure_not_a_completed_undo() {
        let report = plinth_engines::update::UpdateReport {
            engine: EngineId::Strata,
            outcome: UpdateOutcome::Updated,
            from: Some("0.1.84".into()),
            to: Some("0.1.84".into()),
            backend: Some(plinth_engines::Backend::HipRdna4),
            active_version: Some("0.1.84".into()),
            previous_build: None,
            message: "the update could not be fully undone: the previous build records could not be restored".into(),
            result: Coded::new(Code::UpdateUpdated),
            failed_step: Some("restart".into()),
            smoke: None,
            downloaded_bytes: 0,
            metadata_via: None,
            checksum_trust: None,
            pruned: vec![],
            reclaimed_bytes: 0,
            derived: None,
            log_dir: None,
            elapsed_ms: 1,
        };
        let mut r = UpdateAndRestart {
            basalt_switch: None,
            update: Some(report),
            update_error: None,
            kept_running: false,
            restarted: Some(false),
            restart_error: Some("the new build did not start".into()),
            rolled_back: Some(false),
            rollback_error: Some("the previous build records could not be restored: i/o error".into()),
            old_build_restarted: Some(false),
            old_build_restart_error: Some("the old build could not start; the previous build records could not be restored: i/o error".into()),
        };
        let v = update_result(&r);
        assert_eq!(v["outcome"], "updated", "the update is not falsely marked failed/undone: {v}");
        assert_eq!(v["failed_step"], "restart");
        assert_eq!(v["model"]["rolled_back"], false, "the desktop must not show a completed rollback: {v}");
        assert_eq!(v["model"]["rollback_failed"], true, "the desktop shows the rollback failure: {v}");
        assert!(v["model"]["rollback_error"].as_str().is_some_and(|e| e.contains("could not be restored")), "{v}");
        assert_eq!(v["model"]["old_build_restarted"], false);
        assert_eq!(v["model"]["kept_running"], false);
        // A completed rollback still reads as rolled_back=true / rollback_failed=false.
        r.rolled_back = Some(true);
        r.rollback_error = None;
        r.old_build_restarted = Some(true);
        r.old_build_restart_error = None;
        let ok = update_result(&r);
        assert_eq!(ok["model"]["rolled_back"], true, "{ok}");
        assert_eq!(ok["model"]["rollback_failed"], false, "{ok}");
        assert!(ok["model"]["rollback_error"].is_null(), "{ok}");
        assert_eq!(ok["model"]["old_build_restarted"], true);
        assert_eq!(ok["model"]["kept_running"], false);

        // An update can fail before switching, with or without an existing process.
        r.restarted = None;
        r.restart_error = None;
        r.old_build_restarted = None;
        r.rolled_back = None;
        r.update.as_mut().unwrap().outcome = UpdateOutcome::Failed;
        assert!(update_result(&r)["model"].is_null());
        r.kept_running = true;
        let kept = update_result(&r);
        assert_eq!(kept["model"]["kept_running"], true);
        assert!(kept["model"]["rolled_back"].is_null());
        assert!(kept["model"]["old_build_restarted"].is_null());
        assert_eq!(kept["model"]["restart_error"], false);
        r.rolled_back = Some(false);
        r.rollback_error = Some("pointer restore failed".into());
        let failed = update_result(&r);
        assert_eq!(failed["model"]["kept_running"], true);
        assert_eq!(failed["model"]["rollback_failed"], true);
        assert!(failed["model"]["old_build_restarted"].is_null());
        r.update = None;
        r.rolled_back = None;
        r.rollback_error = None;
        r.update_error = Some("cancelled".into());
        assert_eq!(update_result(&r)["model"]["kept_running"], true);
        r.kept_running = false;
        assert!(update_result(&r)["model"].is_null());
    }
}
