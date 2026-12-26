//! Tauri commands of the real backend. Names, `req` objects and JSON shapes are the ones the UI already uses
//! (see ADR 0002 and the README). Errors are plain Chinese sentences; structured errors travel in task events.

use super::{
    appdata, cache, chat, diag, engine, errors::UiErr, feedback, hfupd, hubmap, hw, instances, linuxupd, updater,
    library::{self, local_card, local_probe},
    prepare::{self, PlanReq},
    remote,
    settings,
    state::{now_ms, App, LogLine, Owner},
};
use serde::{Deserialize, Deserializer};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

#[tauri::command]
pub async fn hardware_profile(app: A<'_>) -> R<Value> {
    let p = app.hardware().await;
    Ok(hw::profile_json(&p))
}

#[derive(Deserialize)]
pub struct SearchReq {
    #[serde(default)]
    query: String,
    #[serde(default)]
    sort: String,
}

#[tauri::command]
pub async fn hub_search(app: A<'_>, req: SearchReq) -> R<Vec<Value>> {
    let app = app.inner().clone();
    let q = req.query.trim().to_string();
    // `local/<folder>` is a folder of this PC, and its name may hold a space: it never goes to the Hub.
    if let Some(repo) = library::local_repo(&q) {
        return Ok(vec![local_card(&app, &repo).await?]);
    }
    match hubmap::search(&app, &q, &req.sort).await {
        Ok(v) => Ok(v),
        Err(e) => {
            // Offline or Hub down: a repo that is already in the library can still be shown from its files.
            if let Some(repo) = hubmap::local_fallback_repo(&q) {
                if let Ok(c) = local_card(&app, &repo).await {
                    return Ok(vec![c]);
                }
            }
            Err(e)
        }
    }
}

#[derive(Deserialize)]
pub struct SearchPageReq {
    #[serde(default)]
    query: String,
    #[serde(default)]
    sort: String,
    /// Opaque cursor from the previous page; absent for the first page.
    #[serde(default)]
    cursor: Option<String>,
}

/// One page of model search: the first six cards and, when more matches remain, a cursor
/// for the next page (`hub_search` stays the first-page-only command older callers use).
#[tauri::command]
pub async fn hub_search_page(app: A<'_>, req: SearchPageReq) -> R<Value> {
    let app = app.inner().clone();
    let q = req.query.trim().to_string();
    // `local/<folder>` is a folder of this PC, and its name may hold a space: it never goes to the Hub.
    if let Some(repo) = library::local_repo(&q) {
        return Ok(json!({ "cards": vec![local_card(&app, &repo).await?], "next": null, "has_more": false }));
    }
    match hubmap::search_page(&app, &q, &req.sort, req.cursor.as_deref()).await {
        Ok(v) => Ok(v),
        Err(e) => {
            // Offline or Hub down: a repo that is already in the library can still be shown from its files.
            if req.cursor.is_none() {
                if let Some(repo) = hubmap::local_fallback_repo(&q) {
                    if let Ok(c) = local_card(&app, &repo).await {
                        return Ok(json!({ "cards": vec![c], "next": null, "has_more": false }));
                    }
                }
            }
            Err(e)
        }
    }
}

#[derive(Deserialize)]
pub struct RepoReq {
    repo: String,
    revision: Option<String>,
    /// `huggingface` / `modelscope`, from the card the detail dialog opened.
    #[serde(default)]
    source: Option<String>,
    /// The exact file the caller is asking about, when it knows one (the parameters editor). The library answer is then
    /// about that file, never about another file of the same row (issue #279).
    #[serde(default)]
    file: Option<String>,
    /// The exact library file id the page names (`owner/repo/<folder>/<file>`, as `library_list` writes it). When it is
    /// given, the probe answers that row's own file and never another folder's file or a Hub lookup.
    #[serde(default)]
    library_id: Option<String>,
}

#[tauri::command]
pub async fn hub_probe(app: A<'_>, req: RepoReq) -> R<Value> {
    // A page that names one exact library row is answered by that row or not at all: a row that has gone since the page
    // was drawn must not be probed as another folder, nor fetched from the Hub (it is a local row).
    if let Some(id) = req.library_id.as_deref().map(str::trim).filter(|id| !id.is_empty()) {
        return library::listed_probe(app.inner(), &req.repo, req.revision.as_deref(), req.file.as_deref(), id).await;
    }
    // What this PC holds comes first, whatever the row is called: an import, a Hub download and a file the Hub route
    // reused by hash are the same bytes, and the file's own header is the only answer that is about those bytes
    // (issue #279). A repo that is not in the library is asked on the Hub as before.
    if let Ok(v) = library::library_probe(app.inner(), &req.repo, req.revision.as_deref(), req.file.as_deref()).await {
        return Ok(v);
    }
    if req.repo.starts_with("local/") {
        return local_probe(app.inner(), &req.repo).await;
    }
    hubmap::probe_json(app.inner(), &req.repo, req.revision.as_deref(), req.source.as_deref()).await
}

#[derive(Deserialize)]
pub struct CompatReq {
    repo: String,
    file: Option<String>,
}

#[tauri::command]
pub async fn hub_compat(app: A<'_>, req: CompatReq) -> R<Value> {
    hubmap::compat(app.inner(), &req.repo, req.file.as_deref()).await
}

#[derive(Deserialize)]
pub struct TierReq {
    vram_gb: Option<f64>,
}

#[tauri::command]
pub async fn catalog_starters(app: A<'_>, req: TierReq) -> R<Value> {
    Ok(hubmap::starters(app.inner(), req.vram_gb).await)
}

/// Fetch a fresh model list from the Hub (or the configured mirror) and keep it next to the settings.
#[tauri::command]
pub async fn catalog_refresh(app: A<'_>) -> R<Value> {
    let (when, n) = hubmap::refresh_catalog(app.inner()).await?;
    Ok(json!({ "generated": when, "count": n }))
}

#[tauri::command]
pub async fn library_list(app: A<'_>, handle: AppHandle) -> R<Vec<Value>> {
    let root = app.library_root().await;
    // The scan runs on its own thread: it can take seconds on a large library, and the window is already drawn.
    let (rows, capped) = tokio::task::spawn_blocking(move || library::list_with_warnings(&root)).await.map_err(|e| e.to_string())?;
    // A folder whose listing was cut (a source tree imported beside a model) is named once per walk, so the row that lists only
    // part of it has a visible reason (issue #137). Nothing else of the library listing changes shape.
    for c in capped {
        app.log(
            &handle,
            "warn",
            "library",
            format!(
                "{} holds {} files directly: only {} are listed (the model files first). A folder this large beside a model is not part of it",
                c.dir.display(),
                c.files,
                c.listed
            ),
        );
    }
    Ok(rows)
}

#[derive(Deserialize)]
pub struct ImportReq {
    path: String,
    #[serde(default)]
    confirm: bool,
    /// The candidates to import (their ids from the scan); empty imports every one of them.
    #[serde(default)]
    only: Vec<String>,
    /// The person was told which model is already in the library with other files, and chose to replace it (issue #145).
    #[serde(default)]
    replace: bool,
    /// Explicit shared-companion choices made in the import preview; applied only after the
    /// confirmed import and revalidated against the library listing (never on a preview scan).
    #[serde(default)]
    shared_bindings: Vec<super::shared_bindings::SharedBindingRequest>,
}

#[tauri::command]
pub async fn library_import_folder(handle: AppHandle, app: A<'_>, req: ImportReq) -> R<Value> {
    // An import writes into the library without a task entry: a move waits for it, and it waits for a move.
    let _write = app.begin_write()?;
    library::import_folder_with_shared(app.inner(), &handle, req.path, req.confirm, req.only, req.replace, req.shared_bindings).await
}

#[derive(Deserialize)]
pub struct RemoveReq {
    id: String,
    #[serde(default)]
    sources: Vec<plinth_runtime::RemovalFile>,
    #[serde(default)]
    delete_source: bool,
}

/// What removing this model would do (read-only): the files, the sources, and the space that really comes back.
#[tauri::command]
pub async fn library_remove_plan(app: A<'_>, req: RemoveReq) -> R<Value> {
    library::removal_plan(app.inner(), req.id, req.delete_source).await
}

/// Remove the model; with `delete_source` its source files go to the Recycle Bin first.
#[tauri::command]
pub async fn library_remove(app: A<'_>, req: RemoveReq) -> R<Value> {
    let _write = app.begin_write()?;
    library::remove(app.inner(), req.id, req.delete_source, req.sources).await
}

#[tauri::command]
pub async fn pick_folder(handle: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    handle.dialog().file().set_title(crate::i18n::tr("dialog.pick_folder", &[])).blocking_pick_folder().map(|p| p.to_string())
}

/// Choose the PLE table file yourself (issue #62): the GGUF that holds `per_layer_token_embd.weight`,
/// usually the last shard of a multi-shard model. The caller validates it before using it.
#[tauri::command]
pub async fn pick_ple_file(handle: AppHandle) -> Option<String> {
    use tauri_plugin_dialog::DialogExt;
    handle.dialog().file().set_title(crate::i18n::tr("dialog.pick_ple_file", &[])).add_filter(crate::i18n::tr("dialog.gguf_filter", &[]), &["gguf"]).blocking_pick_file().map(|p| p.to_string())
}

#[derive(Deserialize)]
pub struct PlanArgs {
    smart_source_commit: Option<String>,
    #[serde(default)]
    confirm: bool,
    repo: String,
    file: Option<String>,
    engine: Option<String>,
    library_root: Option<String>,
    revision: Option<String>,
    /// `huggingface` / `modelscope`, when the card came from a registry search or a link.
    #[serde(default)]
    source: Option<String>,
    /// The exact library file id the page picked; absent for the old repo/file lookup.
    #[serde(default)]
    library_id: Option<String>,
    /// Explicit user choice to fetch the published vision projector (never implied by a normal plan/run).
    #[serde(default)]
    download_projector: bool,
    /// Explicit installed build chosen on the Prepare page; absent means the active build.
    #[serde(default)]
    build: Option<String>,
}

impl From<PlanArgs> for PlanReq {
    fn from(a: PlanArgs) -> PlanReq {
        PlanReq { repo: a.repo, file: a.file, engine: a.engine, library_root: a.library_root, revision: a.revision, smart_source_commit: a.smart_source_commit, source: a.source, library_id: a.library_id, download_projector: a.download_projector }
    }
}

#[tauri::command]
pub async fn prepare_plan(handle: AppHandle, app: A<'_>, req: PlanArgs) -> R<Value> {
    let build = req.build.clone();
    prepare::plan_with_build(app.inner(), &handle, req.into(), build).await
}

#[derive(Deserialize)]
pub struct RunReq {
    plan_id: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    confirm: bool,
}

#[tauri::command]
pub fn prepare_run(handle: AppHandle, app: A<'_>, req: RunReq) -> R<String> {
    let mode = if req.mode.is_empty() { "prepare_and_start" } else { &req.mode };
    prepare::spawn_run(app.inner(), handle, &req.plan_id, mode, req.confirm)
}

/// Get the native Basalt pack the prepare plan recommends (the patch from the official base, or the full download). The plan's
/// `q4.native_pack` block is the approval; `confirm` carries the user's yes for a big one.
#[tauri::command]
pub fn basalt_pack_run(handle: AppHandle, app: A<'_>, req: RunReq) -> R<String> {
    super::basalt_pack::spawn_run(app.inner(), handle, &req.plan_id, req.confirm)
}

#[tauri::command]
pub async fn download_start(handle: AppHandle, app: A<'_>, req: PlanArgs) -> R<Value> {
    let confirm = req.confirm;
    let build = req.build.clone();
    let plan = prepare::plan_with_build(app.inner(), &handle, req.into(), build).await?;
    let id = plan["id"].as_str().unwrap_or_default().to_string();
    let task = prepare::spawn_run(app.inner(), handle, &id, "download_only", confirm)?;
    Ok(json!({ "task_id": task, "plan": plan }))
}

#[derive(Deserialize)]
pub struct TaskReq {
    task_id: String,
    #[serde(default)]
    paused: bool,
}

#[tauri::command]
pub fn download_pause(app: A<'_>, req: TaskReq) -> R<()> {
    let t = app.tasks.lock().unwrap().get(&req.task_id).cloned().ok_or_else(|| super::errors::err(Code::NoSuchTask, &[]))?;
    t.paused.store(req.paused, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
pub fn download_cancel(app: A<'_>, req: TaskReq) -> R<()> {
    let t = app.tasks.lock().unwrap().get(&req.task_id).cloned().ok_or_else(|| super::errors::err(Code::NoSuchTask, &[]))?;
    t.cancelled.store(true, std::sync::atomic::Ordering::SeqCst);
    t.paused.store(false, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

/// The prepare / download runs that are still going, with their latest progress (issue #130). The page asks this when
/// it starts and after a reload: a WebView reload loses the page's own run state, while the backend task keeps
/// downloading. Each task carries its id, the plan, the step it is on, bytes done and total, rate, the file it is on,
/// and whether it can be paused, resumed or cancelled. `partials` are `.part.json` leftovers of runs that no longer
/// exist: files only, never a task the page could resume.
#[tauri::command]
pub fn task_active(app: A<'_>) -> Value {
    app.active_runs_json()
}

#[tauri::command]
pub fn download_history_clear(app: A<'_>) -> R<()> {
    if let Some(root) = app.settings().active_library {
        super::download_history::recent(&app, &root, true).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub async fn download_retry_plan(handle: AppHandle, app: A<'_>, req: TaskReq) -> R<Value> {
    let expired = || super::errors::err(plinth_core::msg::Code::PlanExpired, &[]);
    let root = app.settings().active_library.ok_or_else(expired)?;
    let record = super::download_history::recent(&app, &root, false).map_err(|e| e.to_string())?
        .into_iter().find(|r| r["id"] == req.task_id && matches!(r["outcome"].as_str(), Some("failed" | "cancelled" | "interrupted")))
        .ok_or_else(expired)?;
    let field = |key: &str| record[key].as_str().map(str::to_owned);
    let input = PlanReq {
        repo: field("repo").ok_or_else(expired)?, file: field("file"), engine: field("engine"),
        library_root: Some(root.to_string_lossy().into_owned()), revision: field("revision"),
        source: field("authority"),
        // ModelScope already uses the pinned revision as its local key. The separate
        // network pin is only needed for an automatic HF download stored under main.
        smart_source_commit: if record["revision"].is_null() { field("smart_source_commit") } else { None },
        library_id: None,
        download_projector: false,
    };
    let result = prepare::plan(app.inner(), &handle, input).await?;
    let mut plans = app.plans.lock().unwrap();
    let plan = plans.get_mut(result["id"].as_str().ok_or_else(expired)?).ok_or_else(expired)?;
    if plan.library_root != root || record["manifest"] != super::download_history::manifest(plan) {
        return Err(expired());
    }
    plan.json["download_id"] = record["id"].clone();
    Ok(plan.json.clone())
}

#[tauri::command]
pub async fn engine_list(app: A<'_>) -> R<Value> {
    let root = app.library_root().await;
    let facts = hw::engine_facts(&*app.hardware().await);
    let a = app.inner().clone();
    tokio::task::spawn_blocking(move || engine::engine_list_json(&a, &root, &facts)).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn engine_scan_list(app: A<'_>) -> Value {
    engine::engine_scan_json(app.inner())
}

#[tauri::command]
pub fn engine_scan_add(app: A<'_>, req: PathReq) -> R<Value> {
    engine::engine_scan_add(app.inner(), &req.path)
}

#[tauri::command]
pub fn engine_scan_remove(app: A<'_>, req: PathReq) -> R<Value> {
    engine::engine_scan_remove(app.inner(), &req.path)
}

#[tauri::command]
pub fn engine_preview_description(req: crate::custom_engine_preview::CustomEnginePreviewReq) -> R<Value> {
    crate::custom_engine_preview::preview_description(req).map_err(|error| error.to_string())
}

#[derive(Deserialize)]
pub struct UseFoundReq {
    #[serde(default)]
    pick_sample: bool,
    #[serde(default)]
    health_only: bool,
    engine: String,
    root: String,
    /// Exact executable inside root when one folder contains several NInfer builds.
    #[serde(default)]
    exe: Option<String>,
}

/// Bring a build found in one of the engine folders into the library and use it, if its start-up test passes.
#[tauri::command]
pub async fn engine_use_found(app: A<'_>, handle: AppHandle, req: UseFoundReq) -> R<Value> {
    let sample = if req.pick_sample && req.engine == "llama_cpp" {
        let Some(path) = engine::pick_sample(&handle) else { return Ok(serde_json::json!({"cancelled": true})); };
        Some(path)
    } else { None };
    engine::use_found(app.inner(), handle, req.engine, req.root, req.exe, sample, req.health_only).await
}

/// Marks a task finished when its future ends, whichever way it ends.
struct DoneOnDrop(Arc<super::state::TaskCtl>);
impl Drop for DoneOnDrop {
    fn drop(&mut self) {
        self.0.done.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Deserialize)]
pub struct EngineReq {
    engine: String,
    #[serde(default)]
    confirm: bool,
}

/// What installing an engine would download, with the confirm block the big-action dialog shows.
#[tauri::command]
pub async fn engine_install_plan(app: A<'_>, req: EngineReq) -> R<Value> {
    let Some(id) = super::qeng::engine_id(&req.engine).filter(|i| *i != plinth_engines::EngineId::LlamaCpp) else {
        return Ok(json!({ "engine": req.engine, "confirm": { "required": false }, "download_bytes": 0 }));
    };
    let root = app.library_root().await;
    let hw = app.hardware().await;
    let free = hw::free_bytes_for(&hw, &root);
    let facts = hw::engine_facts(&hw);
    let a = app.inner().clone();
    tokio::task::spawn_blocking(move || super::qeng::install_plan_blocking(&a, &root, id, &facts, free))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|u| u.json().to_string())
}

#[tauri::command]
pub async fn engine_install(handle: AppHandle, app: A<'_>, req: EngineReq) -> R<String> {
    let app = app.inner().clone();
    let q4 = super::qeng::engine_id(&req.engine).filter(|i| *i != plinth_engines::EngineId::LlamaCpp);
    if let Some(id) = q4 {
        // Same rule as every big action: the exact size is shown and confirmed first.
        let root = app.library_root().await;
        let hw = app.hardware().await;
        let free = hw::free_bytes_for(&hw, &root);
        let facts = hw::engine_facts(&hw);
        let planning_facts = facts.clone();
        let (a, r2) = (app.clone(), root.clone());
        let plan = tokio::task::spawn_blocking(move || super::qeng::install_plan_blocking(&a, &r2, id, &planning_facts, free))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|u| u.json().to_string())?;
        super::guard::check_run(&plan, req.confirm).map_err(|u| u.plain())?;
        let approved_bytes = plan["download_bytes"].as_u64().unwrap_or(0);
        let (task, ctl) = app.register_task("engine")?;
        let t = task.clone();
        tauri::async_runtime::spawn(async move {
            let _done = DoneOnDrop(ctl.clone());
            super::qeng::install_run(app, handle, t, root, id, facts, approved_bytes, ctl).await;
        });
        return Ok(task);
    }
    let (task, ctl) = app.register_task("engine")?;
    let t = task.clone();
    tauri::async_runtime::spawn(async move {
        let _done = DoneOnDrop(ctl);
        let emit = |h: &AppHandle, state: &str, pct: f64, message: Value, error: Option<Value>| {
            let mut p = json!({ "task_id": t, "kind": "engine", "step": "download", "state": state, "pct": pct, "message": message, "ts_ms": now_ms() });
            if let Some(e) = error {
                p["error"] = e;
            }
            let _ = h.emit("task://progress", p);
        };
        if req.engine != "llama_cpp" {
            let u = super::errors::ui(Code::NoSuchEngine, &[("engine", json!(req.engine))], &[]);
            return emit(&handle, "error", 0.0, u.coded.to_json(), Some(u.json()));
        }
        emit(&handle, "running", 0.0, Coded::new(Code::ProgressCheckingEngine).to_json(), None);
        let root = app.library_root().await;
        let (h2, t2) = (handle.clone(), t.clone());
        let r = engine::ensure_build(&app, &handle, &root, move |p| {
            let pct = p.total_bytes.filter(|b| *b > 0).map(|b| p.done_bytes as f64 / b as f64).unwrap_or(0.0);
            let _ = h2.emit(
                "task://progress",
                json!({ "task_id": t2, "kind": "engine", "step": "download", "state": "running", "pct": pct, "message": Coded::new(Code::ProgressInstallingEngine).with("detail", p.message.clone().unwrap_or_else(|| p.task.clone())).to_json(), "ts_ms": now_ms() }),
            );
        })
        .await;
        match r {
            Ok(_) => emit(&handle, "done", 1.0, Coded::new(Code::ProgressInstallDone).to_json(), None),
            Err(u) => emit(&handle, "error", 0.0, u.coded.to_json(), Some(u.json())),
        }
    });
    Ok(task)
}
/// Publish an instance this screen just started as the unified port's backend and as the run the monitor and
/// the speed test read, preserving the record's exact library identity in `app.instance`.
pub(super) async fn publish_instance(
    app: &Arc<App>,
    handle: &AppHandle,
    layer: &instances::Instances,
    alias: &str,
    port: Option<u64>,
    watch: Option<instances::AdoptionWatch>,
) -> Result<(), UiErr> {
    publish_instance_inner(app, Some(handle), layer, alias, port, watch, None, None).await
}

/// The publication with an optional Tauri handle: a backend test without a window still publishes
/// the adopted run, its host watcher and route; only page events/watchers are skipped.
pub(super) async fn publish_instance_inner(
    app: &Arc<App>,
    handle: Option<&AppHandle>,
    layer: &instances::Instances,
    alias: &str,
    port: Option<u64>,
    watch: Option<instances::AdoptionWatch>,
    // Outer None: no newly prepared snapshot, so the runner's own recorded launch choice is used.
    // Inner None is a real prepared automatic choice, never a later saved Off/file setting.
    effective_mmproj: Option<Option<plinth_engines::types::MmprojChoice>>,
    effective_build: Option<plinth_engines::types::BuildRef>,
) -> Result<(), UiErr> {
    let port = match port {
        Some(p) if p != 0 => p as u16,
        _ => {
            return Err(UiErr::of(Coded::new(Code::InstanceFailed).with("alias", alias.to_string()).with("detail", "the instance did not publish a port")));
        }
    };
    let active_root = app.library_root().await;
    let host = engine::ensure_host_inner(app, handle, &active_root).await?;
    if !same_instance_root(layer.library.root(), host.library.root()) {
        return Err(UiErr::of(Coded::new(Code::InstanceInvalid).with("detail", format!("the instance layer belongs to library {} but the active host belongs to {}", layer.library.root().display(), host.library.root().display()))));
    }
    let root = host.library.root().to_path_buf();
    let def = layer.store.get(alias).map_err(|e| UiErr::of(e.coded()))?;
    let watch = match watch {
        Some(w) => w,
        None => instances::subscribe_adoption(layer, alias).await.ok_or_else(|| UiErr::of(Coded::new(Code::InstanceUnknown).with("alias", alias.to_string())))?,
    };
    let instances::AdoptionWatch { runner, host_events, page_events } = watch;
    let (view, runner_token) = runner.view_with_token();
    if !view.is_published() || view.port != Some(port) {
        let detail = view.last_exit_line.clone().unwrap_or_else(|| format!("instance {alias:?} is not published on port {port}"));
        return Err(UiErr::of(Coded::new(Code::InstanceFailed).with("alias", alias.to_string()).with("detail", detail)));
    }
    let runner_generation = runner_token.generation;
    let pid = view.pid.unwrap_or(0);
    let lib = plinth_engines::library::Library::new(&root);
    let mut info = plinth_engines::manage::run_info_for_instance(&lib, &def, port).map_err(|e| UiErr::of(e.coded()))?;
    // A fresh prepared start supplies the build explicitly. AlreadyRunning has no new
    // preparation, so recover the same snapshot retained by this runner generation instead of
    // reconstructing an older pin from the definition.
    if let Some(build) = effective_build.or_else(|| view.build.clone()) {
        info.build = build.clone();
        info.options.build = Some(build);
    }
    let mmproj = match effective_mmproj {
        Some(prepared) => prepared,
        None => view.mmproj.clone(),
    };
    info.options.mmproj = mmproj.clone();
    let actual_build = info.build.clone();
    let Some(publication_generation) = host.adopt_runner_run(info, runner_generation, runner.clone(), host_events) else {
        return Err(UiErr::of(Coded::new(Code::InstanceFailed).with("alias", alias.to_string()).with("detail", "the instance exited before it could be published")));
    };
    let adopted = plinth_engines::host::AdoptedRun {
        generation: publication_generation,
        alias: def.alias.clone(),
        runner_generation,
        runner_id: runner_token.runner_id,
    };
    let token = engine::adopted_page_token(&adopted);
    // The chat page reads `app.instance`; keep the record's exact row id, repository, revision and file,
    // never a synthesized `repo/imported/file` identity or a repository prefix guess.
    let identity = super::instance_adopt::identity_of_library_id(&def.model.library_id);
    let repo = identity.as_ref().map(|i| i.repo.clone()).unwrap_or_default();
    let revision = identity.as_ref().and_then(|i| i.revision.clone());
    let file = identity.as_ref().map(|i| i.file.clone()).unwrap_or_else(|| def.model.name.clone());
    let engine = def.engine.id.to_string();
    let ctx = def.launch.context.unwrap_or(0);
    let library_id = def.model.library_id.clone();
    let name = def.alias.clone();
    let page_token = token.clone();
    {
        let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        let mmproj = mmproj.clone();
        engine::set_instance_opt(app, handle, move |i| {
            i.state = "running";
            i.port = port;
            i.pid = pid;
            i.alias = name.clone();
            i.repo = repo;
            i.revision = revision;
            i.name = name;
            i.file = file;
            i.engine = engine;
            i.build = Some(actual_build);
            i.ctx = ctx;
            i.started_ms = super::state::now_ms();
            i.library_id = Some(library_id);
            i.mmproj = mmproj;
            i.instance_id = page_token;
            i.owner = Owner::Ui;
        });
    }
    if let Some(handle) = handle {
        engine::spawn_adopted_page_watch(app.clone(), handle.clone(), token.clone(), runner_generation, runner.clone(), page_events);
    }
    // Takeover race: the process may have exited between the start returning and the publication
    // above. Recheck after the publish; a dead run is never left reported as running.
    let after = runner.view();
    if !after.is_published() || after.generation != runner_generation || after.port != Some(port) {
        let why = if after.generation > runner_generation {
            plinth_engines::host::Ended::Replaced
        } else if after.state == plinth_engines::runner::RunnerState::Failed {
            plinth_engines::host::Ended::Crashed {
                exit_code: after.last_exit_code,
                detail: after.last_exit_line.clone(),
                run_dir: after.run_dir.clone(),
            }
        } else {
            plinth_engines::host::Ended::Stopped
        };
        host.clear_adopted_generation(publication_generation, why.clone());
        if let Some(handle) = handle {
            engine::adopted_page_exit(app, handle, &token, &why);
        }
        let detail = after.last_exit_line.clone().unwrap_or_else(|| format!("instance {alias:?} exited during takeover"));
        return Err(UiErr::of(Coded::new(Code::InstanceFailed).with("alias", alias.to_string()).with("detail", detail)));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct StartReq {
    repo: String,
    file: String,
    #[serde(default)]
    engine: String,
    #[serde(default)]
    preset: Value,
    /// A saved launch profile of the model (see `hub.rs`). Empty: the options saved for the file.
    #[serde(default)]
    profile: Option<String>,
    revision: Option<String>,
    /// The exact library file id the person picked, when the selection has one (a folder written by the CLI, `v2`, is not
    /// a revision and cannot be named as one). Empty or absent: the old `repo`/`file`/`revision` resolution, unchanged.
    #[serde(default)]
    library_id: Option<String>,
    /// Explicit installed build chosen in Parameters/Prepare (`version-backend`); absent keeps the active default.
    #[serde(default)]
    build: Option<String>,
}

pub(super) fn parse_start_build(engine: &str, file: &str, build: Option<&str>) -> Result<Option<plinth_engines::BuildRef>, String> {
    match build.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(text) => {
            let id = engine.parse::<plinth_engines::EngineId>().ok()
                .or_else(|| super::native_hub::engine(file))
                .unwrap_or(plinth_engines::EngineId::LlamaCpp);
            plinth_engines::engine_build::parse_build_ref(id, text)
                .map(Some)
                .ok_or_else(|| super::errors::err(Code::NoBuild, &[("engine", json!(id.label()))]))
        }
    }
}

/// The saved instance a normal start adopts, if any: only without an explicit build, preset or
/// profile, only for the exact selected live row, and only when its engine has a saved-instance
/// launch path. Everything else keeps the ordinary direct start path.
async fn normal_start_adopt_match(root: &std::path::Path, req: &StartReq, has_build: bool) -> Option<super::instance_adopt::AdoptMatch> {
    let explicit_preset = !req.preset.is_null() && req.preset != json!({});
    let explicit_profile = req.profile.as_deref().is_some_and(|p| !p.trim().is_empty());
    if has_build || explicit_preset || explicit_profile {
        return None;
    }
    let matched = super::prepare::match_instance_for(root, &req.repo, &req.file, req.revision.as_deref(), req.library_id.as_deref()).await?;
    super::instance_adopt::engine_choice_allows(Some(&req.engine), &matched.engine).then_some(matched)
}

#[tauri::command]
pub fn instance_start(handle: AppHandle, app: A<'_>, req: StartReq) -> R<()> {
    if req.repo.is_empty() {
        return Err(super::errors::err(Code::NoModelChosen, &[]));
    }
    let build = parse_start_build(&req.engine, &req.file, req.build.as_deref())?;
    let app = app.inner().clone();
    tauri::async_runtime::spawn(async move {
        // A recorded instance whose model is exactly the selected live library row is started as-is,
        // but only when the caller did not make an explicit engine/preset/profile choice that differs
        // (explicit choices win, and a profile or preset names its own launch).
        let root = app.library_root().await;
        if let Some(matched) = normal_start_adopt_match(&root, &req, build.is_some()).await {
            if let Err(u) = super::prepare::start_adopted(&app, &handle, &matched).await {
                let u = super::launch_check::redacted(u);
                app.log(&handle, "error", "engines", format!("Start failed: {}", u.english()));
                super::notify::send_coded(&app, &handle, "error", "model_failed", &u.coded);
                // A pre-stop refusal (CleanupStuck) restores the page to the current run;
                // keep its truthful running state and ownership token instead of painting error.
                if app.instance.lock().unwrap().state != "running" {
                    let coded = u.coded.clone();
                    engine::set_instance(&app, &handle, move |i| {
                        i.state = "error";
                        i.message = Some(coded.clone());
                        i.owner = Owner::Ui;
                    });
                }
            }
            return;
        }
        // On failure `start_instance` has already put the instance into the error state and written the log.
        let _ = engine::start_instance_approved_with_build(&app, &handle, &req.repo, &req.file, &req.engine, req.preset, req.profile, None, req.revision.as_deref(), req.library_id.as_deref(), build.as_ref()).await;
    });
    Ok(())
}

/// Switch models while one runs (issue #163): stop it, then load the chosen file. The answer is the start's own
/// result, so a refusal (`already_loading`, a missing file, a failed load) reaches the page as the coded error a manual
/// start shows; progress arrives as `instance://state` events. `/v1` keeps its own rules: a request-driven load and this
/// switch share the engine host's one-at-a-time operation lock.
#[tauri::command]
pub async fn instance_switch(handle: AppHandle, app: A<'_>, req: StartReq) -> R<()> {
    if req.repo.is_empty() {
        return Err(super::errors::err(Code::NoModelChosen, &[]));
    }
    let build = parse_start_build(&req.engine, &req.file, req.build.as_deref())?;
    let app = app.inner().clone();
    engine::switch_instance_with_build(&app, &handle, &req.repo, &req.file, &req.engine, req.preset, req.profile, req.revision.as_deref(), req.library_id.as_deref(), build.as_ref())
        .await
        .map_err(|u| u.json().to_string())
}

#[tauri::command]
pub fn instance_stop(handle: AppHandle, app: A<'_>) {
    let stop = engine::stop_instance(app.inner(), &handle);
    tauri::async_runtime::spawn(async move {
        let _ = stop.await;
    });
}

#[tauri::command]
pub async fn instance_retry_stop(handle: AppHandle, app: A<'_>, req: String) -> R<()> {
    engine::retry_failed_stop(app.inner(), &handle, &req).await.map_err(|u| u.json().to_string())
}

#[tauri::command]
pub fn instance_status(app: A<'_>) -> Value {
    json!({ "instance": app.instance.lock().unwrap().clone(), "launch_spec": app.launch_spec.lock().unwrap().clone() })
}

// ---------------------------------------------------------------------------------------------
// the 0.1.9 instance definitions (docs/instances-v1.md sections 2.3, 4.6 and 6.3)
//
// These answer with the same codes the `/plinth/v1/instances` routes answer, so one refusal is one message in the
// screen: `instance_alias_conflict`, `instance_running`, `instance_unknown`, `instance_unreadable`,
// `instance_invalid` (which is also what a record with no build selected gets), `instance_model_mismatch`. The
// lifecycle commands carry the plural prefix because the 0.1.7 workspace above already owns `instance_start` and
// `instance_stop`, and a command name is one global string.
//
// `routing: {enabled, source}` in `instances_list` (the host's switch, `instances::host_instance_routing`, and who
// decided it, `instances::routing_source`) tells the screen which `/v1` it is looking at: `enabled: false` means
// the gateway still serves the single-model flow, so the page shows the definitions and their own ports instead of
// claiming the unified API routes them.

/// Every instance definition of the library with its live state, the last exit, its run folder and the store's notes.
#[tauri::command]
pub async fn instances_list(handle: AppHandle, app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let layer = instances::ensure(&app, &handle).await.map_err(|u| u.plain())?;
    instances::list(&layer).await.map_err(|u| u.plain())
}

#[derive(Deserialize)]
pub struct InstanceCreateReq {
    /// The instance record (§1.2), as the screen's form builds it or as `instances_list` reported it.
    instance: Value,
}

/// Create a definition. It is never started here: starting is a separate command, exactly as `/models/load` and
/// `/models/fit` are separate.
#[tauri::command]
pub async fn instance_create(handle: AppHandle, app: A<'_>, req: InstanceCreateReq) -> R<Value> {
    let app = app.inner().clone();
    // A definition is a file under `instances/`: it is refused while the library itself is being moved, and a move
    // waits for it to be written (the same writer gate every import and removal takes).
    let _write = app.begin_write()?;
    let layer = instances::ensure(&app, &handle).await.map_err(|u| u.plain())?;
    let out = instances::create(&layer, req.instance).await.map_err(|u| u.plain())?;
    app.log(&handle, "info", "instances", format!("Instance {} created; the library holds {} definition(s)", out["instance"]["alias"].as_str().unwrap_or("?"), layer.store.aliases().len()));
    Ok(out)
}

#[derive(Deserialize)]
pub struct AliasReq {
    alias: String,
}

/// Remove a stopped definition. Refused with `instance_running` while it runs: Plinth never stops an instance in
/// order to delete it.
#[tauri::command]
pub async fn instance_remove(handle: AppHandle, app: A<'_>, req: AliasReq) -> R<Value> {
    let app = app.inner().clone();
    let _write = app.begin_write()?;
    let layer = instances::ensure(&app, &handle).await.map_err(|u| u.plain())?;
    let out = instances::remove(&layer, &req.alias).await.map_err(|u| u.plain())?;
    app.log(&handle, "info", "instances", format!("Instance {} removed", req.alias));
    Ok(out)
}

fn same_instance_root(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || plinth_runtime::library::resolved_display(a) == plinth_runtime::library::resolved_display(b)
}

/// Start one instance. Idempotent: one that already runs answers with its state and nothing is started twice.
#[tauri::command]
pub async fn instances_start(handle: AppHandle, app: A<'_>, req: AliasReq) -> R<Value> {
    let app = app.inner().clone();
    instances_start_inner(&app, Some(&handle), &req.alias).await.map_err(|u| u.plain())
}

/// The command body with an optional window handle (backend tests drive the same path).
pub(super) async fn instances_start_inner(app: &Arc<App>, handle: Option<&AppHandle>, alias: &str) -> Result<Value, UiErr> {
    let _gate = app.switch_gate.lock().await;
    let layer = instances::ensure_inner(app, handle).await?;
    // Refuse an unknown/unreadable alias before touching the current adopted publication.
    instances::definition_exists(&layer, alias)?;
    // Validate and prepare the successor before stopping the model that is working now. A missing
    // model/build/config is refused here while the current adopted/supervisor publication, route,
    // process, port and locks stay exactly as they are.
    let prepared = instances::prepare_start(&layer, alias).await?;
    let root = layer.library.root().to_path_buf();
    // Serialize the whole stop-old/start-new/publish replacement with every host switch.
    let host = engine::host_for_root(app, &root).await?;
    let _op = host.operation().await;
    let active = app.library_root().await;
    if !same_instance_root(&active, &root) {
        return Err(UiErr::of(Coded::new(Code::InstanceInvalid).with(
            "detail",
            format!("the active library changed to {} while {} was being prepared for {}; nothing was stopped or started", active.display(), alias, root.display()),
        )));
    }
    let prepared = instances::revalidate_prepared_start(&layer, alias, prepared).await?;
    #[cfg(test)]
    app.cross_test_gate("instances.before.stop").await;
    // Final approval check and the stop it authorises are one critical section with library commits:
    // no active-library switch can land after the checks below and before a healthy backend is stopped.
    let library_guard = app.library_switch.lock().await;
    let active = app.library_root().await;
    if !same_instance_root(&active, &root) {
        return Err(UiErr::of(Coded::new(Code::InstanceInvalid).with(
            "detail",
            format!("the active library changed to {} while {} was being prepared for {}; nothing was stopped or started", active.display(), alias, root.display()),
        )));
    }
    match &prepared {
        instances::PreparedStartOutcome::AlreadyRunning { definition, token, .. } => {
            instances::verify_already_running_before_stop(&layer, definition, *token).await?;
        }
        instances::PreparedStartOutcome::Prepared(prepared) => {
            instances::verify_prepared_start_before_stop(&layer, prepared).await?;
        }
    }
    let watch = instances::subscribe_adoption(&layer, alias).await;
    let effective_mmproj = match &prepared {
        instances::PreparedStartOutcome::Prepared(prepared) => Some(prepared.launch.prepared.options.mmproj.clone()),
        instances::PreparedStartOutcome::AlreadyRunning { .. } => None,
    };
    let outcome = engine::stop_current_adopted_for_start(app, handle, alias, false).await?;
    drop(library_guard);
    let out = match prepared {
        instances::PreparedStartOutcome::AlreadyRunning { row, .. } => row,
        instances::PreparedStartOutcome::Prepared(mut prepared) => {
            if outcome == engine::StartStopOutcome::Stopped {
                instances::refresh_launch_hardware(&host, &mut prepared.launch).await;
            }
            instances::start_prepared(&layer, prepared).await?
        }
    };
    if let Some(h) = handle {
        app.log(h, "info", "instances", format!("Instance {} is {}", alias, out["state"].as_str().unwrap_or("?")));
    }
    if outcome != engine::StartStopOutcome::KeptCurrent {
        let active_after_start = app.library_root().await;
        if !same_instance_root(&active_after_start, &root) {
            if let Some(token) = layer.registry.runner_handle(alias).await.map(|r| r.token()) {
                instances::stop_generation_reported(&layer, alias, token).await?;
            }
            return Err(UiErr::of(Coded::new(Code::InstanceInvalid).with("detail", format!("the active library changed to {} while instance {:?} was starting; it was stopped and not published", active_after_start.display(), alias))));
        }
        publish_instance_inner(app, handle, &layer, alias, out["port"].as_u64(), watch, effective_mmproj, None).await?;
    }
    Ok(out)
}

/// Stop one instance and wait for its processes to empty (the port and the model's files are free afterwards).
#[tauri::command]
pub async fn instances_stop(handle: AppHandle, app: A<'_>, req: AliasReq) -> R<Value> {
    let app = app.inner().clone();
    instances_stop_inner(&app, Some(&handle), &req.alias).await.map_err(|u| u.plain())
}

pub(super) async fn instances_stop_inner(app: &Arc<App>, handle: Option<&AppHandle>, alias: &str) -> Result<Value, UiErr> {
    let _gate = app.switch_gate.lock().await;
    let layer = match instances::ensure_inner(app, handle).await {
        Ok(layer) => layer,
        Err(switch_err) => {
            // The active library may have changed while an old-library runner was still
            // starting/stopping. Stop must stay controllable: if the already-bound layer owns a
            // live runner for this alias, use that layer (never starts/publishes anything) so
            // the exact process, port and model locks can be released/retried.
            let active = app.library_root().await;
            let built = instances::layer(app).ok().filter(|l| !same_instance_root(l.library.root(), &active));
            let Some(built) = built else { return Err(switch_err); };
            let busy = built
                .registry
                .get(alias)
                .await
                .is_some_and(|r| r.view.pid.is_some() || r.view.cleanup_stuck || matches!(r.view.state, plinth_engines::runner::RunnerState::Running | plinth_engines::runner::RunnerState::Starting | plinth_engines::runner::RunnerState::Stopping));
            if !busy {
                return Err(switch_err);
            }
            built
        }
    };
    let host = engine::current_host(app).await;
    let _op = match &host {
        Some(h) => Some(h.operation().await),
        None => None,
    };
    let adopted_before = host
        .as_ref()
        .and_then(|h| h.adopted_run())
        .filter(|a| a.alias.eq_ignore_ascii_case(alias));
    let out = instances::stop(&layer, alias).await?;
    if let Some(h) = handle {
        app.log(h, "info", "instances", format!("Instance {} is {}", alias, out["state"].as_str().unwrap_or("?")));
    }
    // A stop through this screen clears only the exact adopted publication that ended, never a
    // newer replacement or the ordinary supervisor model; the page is moved to stopped too.
    if let (Some(h), Some(ad)) = (&host, adopted_before) {
        h.clear_adopted_generation(ad.generation, plinth_engines::host::Ended::Stopped);
        let token = engine::adopted_page_token(&ad);
        let applied = {
            let _page = app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
            let mut i = app.instance.lock().unwrap();
            if i.instance_id == token {
                *app.run_dir.lock().unwrap() = None;
                *app.launch_spec.lock().unwrap() = None;
                *i = super::state::Instance::stopped();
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
    }
    Ok(out)
}

/// Stop then start, reported as two operations (§2.2: there is no `restarting` state).
#[tauri::command]
pub async fn instances_restart(handle: AppHandle, app: A<'_>, req: AliasReq) -> R<Value> {
    let app = app.inner().clone();
    instances_restart_inner(&app, Some(&handle), &req.alias).await.map_err(|u| u.plain())
}

pub(super) async fn instances_restart_inner(app: &Arc<App>, handle: Option<&AppHandle>, alias: &str) -> Result<Value, UiErr> {
    let _gate = app.switch_gate.lock().await;
    let layer = instances::ensure_inner(app, handle).await?;
    instances::definition_exists(&layer, alias)?;
    // Validate/prepare the restarted successor before stopping the old one: a missing model,
    // invalid build or config refusal leaves the working instance and gateway backend untouched.
    let mut prepared = instances::prepare_restart(&layer, alias).await?;
    let root = layer.library.root().to_path_buf();
    let host = engine::host_for_root(app, &root).await?;
    let _op = host.operation().await;
    let active = app.library_root().await;
    if !same_instance_root(&active, &root) {
        return Err(UiErr::of(Coded::new(Code::InstanceInvalid).with(
            "detail",
            format!("the active library changed to {} while {} was being prepared for {}; nothing was stopped or started", active.display(), alias, root.display()),
        )));
    }
    #[cfg(test)]
    app.cross_test_gate("instances.before.stop").await;
    let library_guard = app.library_switch.lock().await;
    let active = app.library_root().await;
    if !same_instance_root(&active, &root) {
        return Err(UiErr::of(Coded::new(Code::InstanceInvalid).with(
            "detail",
            format!("the active library changed to {} while {} was being prepared for {}; nothing was stopped or started", active.display(), alias, root.display()),
        )));
    }
    instances::verify_prepared_start_before_stop(&layer, &prepared).await?;
    let watch = instances::subscribe_adoption(&layer, alias).await;
    // Stop the current adopted publication first by its exact identity (in multi-instance routing
    // mode an unrelated adopted alias is left running); a failed cleanup keeps ownership/route/locks
    // and returns before the restart starts anything.
    engine::stop_current_adopted_for_start(app, handle, alias, true).await?;
    let stopped = instances::stop(&layer, alias).await?;
    drop(library_guard);
    instances::refresh_launch_hardware(&host, &mut prepared.launch).await;
    let effective_mmproj = Some(prepared.launch.prepared.options.mmproj.clone());
    let started = instances::start_prepared(&layer, prepared).await?;
    let active_after_start = app.library_root().await;
    if !same_instance_root(&active_after_start, &root) {
        if let Some(token) = layer.registry.runner_handle(alias).await.map(|r| r.token()) {
            instances::stop_generation_reported(&layer, alias, token).await?;
        }
        return Err(UiErr::of(Coded::new(Code::InstanceInvalid).with("detail", format!("the active library changed to {} while instance {:?} was starting; it was stopped and not published", active_after_start.display(), alias))));
    }
    let out = json!({
        "schema": plinth_engines::instances::SCHEMA,
        "alias": alias,
        "state": started["state"],
        "stop": stopped,
        "start": started,
    });
    if let Some(h) = handle {
        app.log(h, "info", "instances", format!("Instance {} restarted; it is {}", alias, out["state"].as_str().unwrap_or("?")));
    }
    // The restarted process has a fresh port and runner generation: republish the unified backend
    // and the desktop page for that exact new row, never leave `/v1` on the old port.
    publish_instance_inner(app, handle, &layer, alias, out["start"]["port"].as_u64(), watch, effective_mmproj, None).await?;
    Ok(out)
}

#[derive(Deserialize)]
pub struct InstanceLogsReq {
    alias: String,
    /// How many lines of the run folder's own log; 0 means the default of 80 (§2.5).
    #[serde(default)]
    lines: usize,
}

/// The tail of an instance's last run plus the folder itself, so the screen can offer the whole file.
#[tauri::command]
pub async fn instance_logs(handle: AppHandle, app: A<'_>, req: InstanceLogsReq) -> R<Value> {
    let app = app.inner().clone();
    let layer = instances::ensure(&app, &handle).await.map_err(|u| u.plain())?;
    instances::logs(&layer, &req.alias, req.lines).await.map_err(|u| u.plain())
}

#[tauri::command]
pub async fn gateway_status(app: A<'_>) -> R<Value> {
    // The status reads the gateway slot under an async lock, so the command owns its App for the await.
    let app = app.inner().clone();
    Ok(app.gateway_status_json().await)
}

// Use the host-owned main WebView turn instance created by the lifecycle plugin. The renderer never supplies a
// Window/owner identity, URL or key; the native confirmation shows the exact snapshot before the one POST.
#[cfg(all(windows, not(test)))]
fn current_turn_host(handle: &AppHandle) -> Result<super::byok::turn::TurnInstance<super::byok::turn::NativePresenter>, String> {
    use tauri::Manager as _;
    let host = handle.try_state::<super::byok::TurnHostState>().ok_or_else(|| super::byok::CALLER_UNVERIFIED.to_string())?;
    host.current().ok_or_else(|| super::byok::CALLER_UNVERIFIED.to_string())
}

#[tauri::command]
pub fn byok_get_turn_version(handle: AppHandle) -> R<String> {
    #[cfg(all(windows, not(test)))]
    {
        let instance = current_turn_host(&handle)?;
        instance.turn_version().map_err(String::from)
    }
    #[cfg(any(not(windows), test))]
    {
        let _ = handle;
        Err("byok_unavailable".into())
    }
}

#[tauri::command]
pub async fn byok_prepare_turn(handle: AppHandle, req: super::byok::Draft) -> R<String> {
    #[cfg(all(windows, not(test)))]
    {
        let instance = current_turn_host(&handle)?;
        let abandon = instance.clone();
        let id = tokio::task::spawn_blocking(move || instance.prepare_versioned(req))
            .await.map_err(|_| "byok_request_failed".to_string())?
            .map_err(String::from)?;
        let expired = id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            let _ = abandon.expire(&expired);
        });
        return Ok(id);
    }
    #[cfg(any(not(windows), test))]
    {
        let _ = (handle, req);
        Err("byok_unavailable".into())
    }
}

#[tauri::command]
pub async fn byok_cancel_turn(handle: AppHandle, req: super::byok::Ticket) -> R<bool> {
    #[cfg(all(windows, not(test)))]
    {
        let instance = current_turn_host(&handle)?;
        return tokio::task::spawn_blocking(move || instance.cancel(&req.id))
            .await.map_err(|_| "byok_request_failed".to_string())?
            .map_err(String::from);
    }
    #[cfg(any(not(windows), test))]
    {
        let _ = (handle, req);
        Err("byok_unavailable".into())
    }
}

#[tauri::command]
pub async fn byok_review_turn(handle: AppHandle, req: super::byok::Ticket) -> R<String> {
    #[cfg(all(windows, not(test)))]
    {
        let instance = current_turn_host(&handle)?;
        return tokio::task::spawn_blocking(move || instance.review(&req.id))
            .await.map_err(|_| "byok_request_failed".to_string())?
            .map_err(String::from);
    }
    #[cfg(any(not(windows), test))]
    {
        let _ = (handle, req);
        Err("byok_unavailable".into())
    }
}

#[tauri::command]
pub async fn byok_review_turn_meta(handle: AppHandle, req: super::byok::Ticket) -> R<Value> {
    #[cfg(all(windows, not(test)))]
    {
        let instance = current_turn_host(&handle)?;
        let reply = tokio::task::spawn_blocking(move || instance.review_reply(&req.id))
            .await.map_err(|_| "byok_request_failed".to_string())?
            .map_err(String::from)?;
        return serde_json::to_value(reply.wire()).map_err(|_| "byok_request_failed".to_string());
    }
    #[cfg(any(not(windows), test))]
    {
        let _ = (handle, req);
        Err("byok_unavailable".into())
    }
}

#[tauri::command]
pub fn byok_review_capabilities() -> Value {
    review_capabilities(cfg!(all(windows, not(test))))
}

fn review_capabilities(meta_available: bool) -> Value {
    json!({ "reviewTurnMeta": meta_available })
}

#[tauri::command]
pub async fn byok_get() -> R<Option<super::byok::Profile>> {
    super::byok::current().map_err(String::from)
}

#[tauri::command]
pub async fn byok_save(req: super::byok::Save) -> R<super::byok::Profile> {
    super::byok::replace(req).map_err(String::from)
}

#[tauri::command]
pub async fn byok_check_target(req: super::byok::KeyRef) -> R<super::byok::Profile> {
    super::byok::check_target(req).map_err(String::from)
}

#[tauri::command]
pub async fn byok_delete(req: super::byok::KeyRef) -> R<()> {
    super::byok::delete(req).map_err(String::from)
}

#[tauri::command]
pub async fn settings_get(app: A<'_>) -> R<Value> {
    Ok(settings::get(app.inner()).await)
}

#[derive(Deserialize)]
pub struct SettingsReq {
    patch: Value,
}

/// Distinguishes a missing field (outer `None`) from an explicit JSON `null` (inner `None`, meaning clear).
fn present_option<'de, D>(de: D) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Some(Option::<String>::deserialize(de)?))
}

#[derive(Deserialize)]
pub struct ModelSettingsReq {
    model: String,
    #[serde(default, deserialize_with = "present_option")]
    ple_gguf: Option<Option<String>>,
}

/// Save (or clear, with null) the PLE table file the person chose for a model (issue #62): the file
/// must be a model id below the library holding `per_layer_token_embd.weight`, checked here.
fn ple_settings_error(e: plinth_engines::manage::ManageError) -> String {
    let coded = e.coded();
    if matches!(coded.code, Code::StrataNoPleSource | Code::ShardMissing | Code::StrataPleOutsideLibrary) {
        super::errors::coded_string(&coded)
    } else {
        super::errors::coded_string(&super::errors::coded(Code::Unsupported, &[("detail", json!(e.message))]))
    }
}

#[tauri::command]
pub async fn model_settings_set(app: A<'_>, req: ModelSettingsReq) -> R<Value> {
    let Some(ple) = req.ple_gguf else { return Err(super::errors::err(Code::InvalidRequest, &[("detail", json!("ple_gguf is required"))])); };
    let root = app.library_root().await;
    save_model_ple_setting(root, req.model, ple).await
}

/// The settings-toolbar and Prepare-picker save path for the explicit PLE table (shared with the tests).
pub(super) async fn save_model_ple_setting(root: std::path::PathBuf, id: String, ple: Option<String>) -> R<Value> {
    let lib = plinth_engines::Library::new(&root);
    // The picker returns an absolute path; the settings store keeps a library file id. Map it here (never copy or
    // rename the file) and let the store validate the choice in the owning model's context before saving anything.
    let ple2 = match ple.as_deref() {
        Some(value) => Some(plinth_engines::modelmeta::ple_setting_file_id(&lib, value).map_err(ple_settings_error)?),
        None => None,
    };
    tokio::task::spawn_blocking(move || {
        let lib = plinth_engines::Library::new(&root);
        // Validate against the row's resolved model path (the verified mixed-split source alias when there is one),
        // not only the library folder's stored first shard which sees the referenced later shards as missing.
        let model_path = library::resolved_ple_model_path(&root, &id);
        plinth_engines::modelmeta::ModelStore::new(&lib).set_ple_gguf_with_model_path(&id, ple2.as_deref(), model_path.as_deref())
    })
    .await
    .map_err(|e| super::errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))?
    .map_err(ple_settings_error)?;
    Ok(json!({ "ok": true }))
}

#[tauri::command]
pub async fn settings_set(handle: AppHandle, app: A<'_>, req: SettingsReq) -> R<Value> {
    let lib_changed = req.patch.get("library_root").is_some();
    let lang_changed = req.patch.get("ui_language").is_some();
    let api_changed = req.patch.get("api").is_some();
    let mut out = settings::set(app.inner(), req.patch).await?;
    if api_changed {
        // A running gateway reads the new default on its next request: no restart and no model reload (the API default
        // for reasoning, see `plinth_engines::thinking`).
        let off = app.inner().settings().api.thinking_off_by_default;
        remote::with_slot_gateway(&app.inner().slot, |g| g.set_api_thinking_off(off)).await;
    }
    if lang_changed {
        settings::apply_language(app.inner(), &handle);
        // the answer was made before the language was applied: say which language is in force now
        out["ui_language_effective"] = json!(crate::i18n::lang());
    }
    if lib_changed {
        // The metrics history lives in the library: build the engine host around the new one now (refused while a model runs).
        let (a, h) = (app.inner().clone(), handle);
        tauri::async_runtime::spawn(async move {
            let root = a.library_root().await;
            let _ = engine::ensure_host(&a, &h, &root).await;
        });
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct TailReq {
    #[serde(default)]
    n: usize,
}

/// App log plus the tail of the running engine's own stderr (`source: "engine"`).
#[tauri::command]
pub async fn logs_tail(app: A<'_>, req: TailReq) -> R<Vec<LogLine>> {
    let n = if req.n == 0 { 200 } else { req.n };
    let app = app.inner().clone();
    tokio::task::spawn_blocking(move || read_logs_tail(&app, n)).await.map_err(|e| e.to_string())
}

fn read_logs_tail(app: &App, n: usize) -> Vec<LogLine> {
    let mut out: Vec<LogLine> = {
        let g = app.logs.lock().unwrap();
        g.iter().cloned().collect()
    };
    let run_dir = app.run_dir.lock().unwrap().clone();
    if let Some(dir) = run_dir {
        let f = dir.join("stderr.log");
        if let Ok(text) = std::fs::read_to_string(&f) {
            let ts = std::fs::metadata(&f).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or_else(now_ms);
            let lines: Vec<&str> = text.lines().collect();
            for l in lines.iter().skip(lines.len().saturating_sub(40)) {
                if !l.trim().is_empty() {
                    out.push(LogLine { ts_ms: ts, level: "info", source: "engine", text: l.trim_end().to_string() });
                }
            }
        }
    }
    let skip = out.len().saturating_sub(n);
    out.into_iter().skip(skip).collect()
}

#[derive(Deserialize)]
pub struct ChatReq {
    messages: Vec<Value>,
    summary_tokens: Option<u32>,
}

#[tauri::command]
pub fn chat_send(handle: AppHandle, app: A<'_>, req: ChatReq) -> String {
    let app = app.inner().clone();
    let id = app.next_id("chat");
    // Registered before the spawn (issue #83): a stop or clear that lands while the command is still returning
    // already finds the id in the set, so the stream is dropped at its first cancel check instead of running on.
    app.chat_cancel.lock().unwrap().remove(&id);
    let i = id.clone();
    tauri::async_runtime::spawn(async move { chat::run_chat(app, handle, i, req.messages, req.summary_tokens).await });
    id
}

/// What the chat composer may attach (issue #239): whether the running model can see, so the page can refuse a picture
/// before it is read and name the model in the sentence.
///
/// This is the **same** answer the turn itself uses ([`chat::run_facts`]), so the badge and the refusal cannot
/// disagree (issue #282): what this instance's start asked for, and what the engine that is running right now says it
/// can read. A stopped app has nothing to see with, so the answer is a plain "text only".
#[tauri::command]
pub async fn chat_capabilities(app: A<'_>) -> R<Value> {
    let app = app.inner().clone();
    let inst = app.instance.lock().unwrap().clone();
    if inst.state != "running" {
        return Ok(json!({ "vision": false, "multimodal": Value::Null, "run_vision": Value::Null, "model": inst.name, "file": inst.file }));
    }
    let facts = chat::run_facts(&app, &inst).await;
    Ok(json!({
        "vision": facts.images,
        "multimodal": facts.state.as_ref().map(|s| serde_json::to_value(s).unwrap_or(Value::Null)).unwrap_or(Value::Null),
        // the engine's own answer for this run, beside the request: an engine that says nothing is "unknown" here
        "run_vision": serde_json::to_value(facts.run).unwrap_or(Value::Null),
        "model": inst.name,
        "file": inst.file,
    }))
}

#[derive(Deserialize)]
pub struct IdReq {
    id: String,
}

#[tauri::command]
pub fn chat_cancel(app: A<'_>, req: IdReq) {
    // Idempotent (issue #83): a cancel for an id nobody has registered yet is kept, so a stop pressed before
    // chat_send returned still cancels the stream at its first check.
    app.chat_cancel.lock().unwrap().insert(req.id);
}

/// Same as the tray's "Quit": stops the running model, closes the gateway, exits. (The window's close button only hides the window.)
#[tauri::command]
pub fn quit_app(handle: AppHandle, app: A<'_>) {
    super::quit(app.inner(), &handle);
}

// ---- Updates, housekeeping, feedback -------------------------------------------------------------------------------

#[tauri::command]
pub fn update_status(handle: AppHandle, app: A<'_>) -> Value {
    updater::status(app.inner(), &handle)
}

#[derive(Deserialize)]
pub struct UpdateCheckReq {
    #[serde(default)]
    manual: bool,
}

#[tauri::command]
pub async fn update_check(handle: AppHandle, app: A<'_>, req: UpdateCheckReq) -> R<Value> {
    updater::check(app.inner(), &handle, req.manual).await
}

#[derive(Deserialize)]
pub struct UpdateDownloadReq {
    /// true: stop the model and run the installer now (the app restarts); false: keep it for the next start.
    #[serde(default)]
    install: bool,
}

#[tauri::command]
pub async fn update_download(handle: AppHandle, app: A<'_>, req: UpdateDownloadReq) -> R<Value> {
    updater::download(app.inner(), &handle, req.install).await
}

// ---- Linux package updates (0.1.7): the AppImage replaces itself; a .deb is only downloaded ---------------------------
// The page draws these from ui/js/linuxupdate.js. Every decision (may this release be used, is it newer, did the sha256
// match) is made in plinth_core::appupdate, not here.

#[tauri::command]
pub fn linux_update_status(handle: AppHandle, app: A<'_>) -> Value {
    linuxupd::status(app.inner(), &handle)
}

/// A check asked for by a person: a failure comes back as an error, otherwise the fresh status is returned.
#[tauri::command]
pub async fn linux_update_check(handle: AppHandle, app: A<'_>) -> R<Value> {
    linuxupd::check(app.inner(), &handle, true).await
}

#[tauri::command]
pub async fn linux_update_download(handle: AppHandle, app: A<'_>) -> R<Value> {
    linuxupd::download(app.inner(), &handle).await
}

/// Start the AppImage that replaced this one and quit. Only after a replacement went through.
#[tauri::command]
pub fn linux_update_relaunch(handle: AppHandle, app: A<'_>) -> R<()> {
    linuxupd::relaunch(app.inner(), &handle)
}

/// Open the folder the downloaded `.deb` (or the AppImage) is in.
#[tauri::command]
pub fn linux_update_open_folder(handle: AppHandle) -> R<()> {
    linuxupd::open_folder(&handle)
}

#[derive(Deserialize, Default)]
pub struct DiagReq {
    /// Include the engine's raw log. Off unless the user asks for it.
    #[serde(default)]
    engine_log: bool,
}

#[tauri::command]
pub async fn diagnostics_export(handle: AppHandle, app: A<'_>, req: Option<DiagReq>) -> R<Value> {
    let v = diag::export(app.inner(), req.unwrap_or_default().engine_log).await?;
    app.log(&handle, "info", "diag", format!("The diagnostics package was saved: {}", v["path"].as_str().unwrap_or("")));
    Ok(v)
}

#[derive(Deserialize)]
pub struct PathReq {
    path: String,
}

/// Show a file or open a folder in Explorer. Only paths under the data folder, the library, or a folder Plinth imported
/// from are allowed: the last is where a native package's tokenizer folder belongs (the "open the model folder" action,
/// issues #75 and #94), and it is Plinth's own record of where the model came from, never an arbitrary path.
#[tauri::command]
pub async fn reveal_path(handle: AppHandle, app: A<'_>, req: PathReq) -> R<()> {
    let p = std::path::PathBuf::from(&req.path);
    let data = settings::data_dir();
    let root = app.library_root().await;
    let canon = |x: &std::path::Path| std::fs::canonicalize(x).unwrap_or_else(|_| x.to_path_buf());
    let cp = canon(&p);
    let imported = super::library::import_source_folders(&root).into_iter().any(|d| cp.starts_with(canon(&d)));
    // Every known root may be opened, not only the active one: the storage card lists the others so the person can look
    // in them or switch back (issue #125).
    let known = app.settings().library_roots.iter().any(|r| cp.starts_with(canon(r)));
    if !(cp.starts_with(canon(&data)) || cp.starts_with(canon(&root)) || known || imported) {
        return Err(super::errors::err(Code::RevealNotAllowed, &[]));
    }
    feedback::reveal(&handle, &req.path)
}

#[tauri::command]
pub async fn cache_scan(app: A<'_>) -> R<Value> {
    cache::scan(app.inner()).await
}

#[derive(Deserialize)]
pub struct ConfirmReq {
    #[serde(default)]
    confirm: bool,
}

#[tauri::command]
pub async fn cache_clean(handle: AppHandle, app: A<'_>, req: ConfirmReq) -> R<Value> {
    let _write = app.begin_write()?;
    let v = cache::clean(app.inner(), req.confirm).await?;
    // Two numbers on purpose: the disk space freed, and what the disk budget really got back (only charged paths it deleted).
    let freed = v["freed_bytes"].as_u64().unwrap_or(0);
    let refunded = v["budget_given_back_bytes"].as_u64().unwrap_or(0);
    let paths = v["budget_given_back_paths"].as_array().map_or(0, |a| a.len());
    let dead = v["budget_dead_records"]["count"].as_u64().unwrap_or(0);
    app.log(
        &handle,
        "info",
        "cache",
        format!("Cleaning done: about {freed} bytes freed, {refunded} bytes given back to the disk budget ({paths} charged paths); {dead} charged paths are gone and stay counted"),
    );
    Ok(v)
}

#[tauri::command]
pub async fn hf_updates_check(handle: AppHandle, app: A<'_>) -> R<Value> {
    hfupd::check(app.inner(), Some(&handle)).await
}

#[derive(Deserialize)]
pub struct RepoOnly {
    repo: String,
}

#[tauri::command]
pub async fn hf_updates_dismiss(app: A<'_>, req: RepoOnly) -> R<Value> {
    Ok(hfupd::dismiss(app.inner(), &req.repo).await)
}

#[tauri::command]
pub fn feedback_info(app: A<'_>) -> Value {
    feedback::info(app.inner())
}

#[derive(Deserialize)]
pub struct UrlReq {
    url: String,
}

#[tauri::command]
pub fn open_url(handle: AppHandle, app: A<'_>, req: UrlReq) -> R<()> {
    feedback::open_external(app.inner(), &handle, &req.url)
}

#[tauri::command]
pub async fn issue_prefill(app: A<'_>, req: feedback::IssueReq) -> R<Value> {
    feedback::issue_prefill(app.inner(), req).await
}

/// Open the page of the preview the user was shown (`preview_id`). Without a matching preview nothing opens and a new preview comes back.
#[tauri::command]
pub async fn issue_open(handle: AppHandle, app: A<'_>, req: feedback::IssueReq) -> R<Value> {
    let v = feedback::issue_open(app.inner(), &handle, req).await?;
    if v["opened"] == json!(true) {
        app.log(&handle, "info", "feedback", format!("Opened the prefilled issue page ({} characters, {}/{} log lines{})", v["length"], v["log_lines_included"], v["log_lines_total"], if v["attach_diagnostics"] == json!(true) { ", the diagnostics package must be attached" } else { "" }));
    }
    Ok(v)
}

#[derive(Deserialize)]
pub struct StarReq {
    /// "page": only open the repository page.
    #[serde(default)]
    mode: String,
}

/// One-click Star: with a stored sign-in, star now; with a client id configured, start the device flow (star when it
/// completes); otherwise open the repository page.
#[tauri::command]
pub async fn github_star(handle: AppHandle, app: A<'_>, req: StarReq) -> R<Value> {
    let a = app.inner();
    // No repository yet: nothing to star and nothing to open.
    let repo_url = feedback::links(a)["repo"].as_str().unwrap_or_default().to_string();
    if repo_url.is_empty() {
        return Err(super::errors::err(Code::FbRepoNotPublished, &[]));
    }
    if req.mode != "page" {
        if feedback::token().is_some() {
            let v = feedback::star(a, &handle).await?;
            return Ok(json!({ "action": "starred", "result": v }));
        }
        if feedback::info(a)["can_sign_in"] == json!(true) {
            let v = feedback::signin_start(a, &handle, true).await?;
            return Ok(json!({ "action": "signin", "device": v }));
        }
    }
    feedback::open_external(a, &handle, &repo_url)?;
    Ok(json!({ "action": "opened_repo", "url": repo_url }))
}

#[derive(Deserialize)]
pub struct SigninReq {
    #[serde(default)]
    star: bool,
}

#[tauri::command]
pub async fn github_signin_start(handle: AppHandle, app: A<'_>, req: SigninReq) -> R<Value> {
    feedback::signin_start(app.inner(), &handle, req.star).await
}

#[tauri::command]
pub fn github_signin_cancel() {
    feedback::signin_cancel()
}

#[tauri::command]
pub fn github_signout(handle: AppHandle, app: A<'_>) -> Value {
    feedback::signout(app.inner(), &handle)
}

#[tauri::command]
pub async fn legacy_notice(app: A<'_>) -> R<Value> {
    Ok(appdata::notice(app.inner()).await)
}

#[derive(Deserialize)]
pub struct LegacyImportReq {
    paths: Vec<String>,
}

#[tauri::command]
pub async fn legacy_import(handle: AppHandle, app: A<'_>, req: LegacyImportReq) -> R<Value> {
    let _write = app.begin_write()?;
    appdata::import(app.inner(), &handle, req.paths).await
}

#[tauri::command]
pub fn legacy_dismiss(app: A<'_>) -> Value {
    appdata::dismiss(app.inner())
}
/// Version, publisher, license and the third-party notices text for the About card in Help. The notices file ships
/// next to the program (`licenses/` in the install folder); a development build reads it from the source tree.
#[tauri::command]
pub fn about_info(handle: AppHandle) -> Value {
    use tauri::Manager;
    const REL: &str = "licenses/THIRD-PARTY-NOTICES.txt";
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(d) = handle.path().resource_dir() {
        candidates.push(d.join(REL));
    }
    if let Some(d) = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf())) {
        candidates.push(d.join(REL));
    }
    candidates.push(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(REL));
    let found = candidates.into_iter().find_map(|p| std::fs::read_to_string(&p).ok().map(|t| (p, t)));
    json!({
        "version": diag::VERSION, "publisher": "SC117", "license": "Apache-2.0",
        "notices": found.as_ref().map(|(_, t)| t.as_str()).unwrap_or(""),
        "notices_path": found.as_ref().map(|(p, _)| p.display().to_string()),
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn review_capabilities_for_test(meta_available: bool) -> Value {
        review_capabilities(meta_available)
    }

    #[test]
    fn start_build_field_parses_explicit_ninfer_build_and_preserves_default() {
        assert!(parse_start_build("ninfer", "m.ninfer", None).unwrap().is_none());
        let build = parse_start_build("ninfer", "m.ninfer", Some("2025.2-cuda13")).unwrap().unwrap();
        assert_eq!(build.engine, plinth_engines::EngineId::Ninfer);
        assert_eq!((build.version.as_str(), build.backend), ("2025.2", plinth_engines::Backend::Cuda13));
        let from_pack = parse_start_build("", "m.ninfer", Some("2025.2-cuda13")).unwrap().unwrap();
        assert_eq!(from_pack.engine, plinth_engines::EngineId::Ninfer, "a native pack file supplies the engine when the request omits it");
        let err = parse_start_build("ninfer", "m.ninfer", Some("not-a-build")).unwrap_err();
        assert!(err.contains("no_build"), "an unresolved explicit start build is refused, not dropped: {err}");
    }

    fn put_saved_start_fixture(root: &std::path::Path, alias: &str, engine: plinth_engines::EngineId) -> (String, String, u64, String) {
        let repo = "acme/build";
        let file = "model.gguf";
        let dir = root.join("models/acme/build/main");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(file);
        std::fs::write(&path, b"GGUF-build").unwrap();
        let size = b"GGUF-build".len() as u64;
        let sha = plinth_core::hash::sha256_file(&path).unwrap().0;
        let id = format!("{repo}/main/{file}");
        let lib = plinth_engines::Library::new(root);
        let def = plinth_engines::instances::Instance::new(
            alias,
            None,
            plinth_engines::instances::EngineRef::new(engine, "0.1.83", plinth_engines::types::Backend::Cpu, None),
            plinth_engines::instances::ModelRef {
                sha256: Some(sha.clone()),
                library_id: id.clone(),
                name: file.to_string(),
                size_bytes: size,
                shards: 1,
            },
            plinth_engines::instances::LaunchParams::default(),
        );
        plinth_engines::instances::InstanceStore::new(&lib).put(&def).unwrap();
        (repo.to_string(), file.to_string(), size, sha)
    }

    fn normal_start_req(repo: &str, file: &str, engine: &str, library_id: &str) -> StartReq {
        StartReq {
            repo: repo.to_string(),
            file: file.to_string(),
            engine: engine.to_string(),
            preset: Value::Null,
            profile: None,
            revision: None,
            library_id: Some(library_id.to_string()),
            build: None,
        }
    }

    #[tokio::test]
    async fn a_normal_start_skips_a_saved_strata_or_ninfer_instance_and_keeps_llama_cpp_adoption() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let t = tempfile::tempdir().unwrap();
        for (name, engine) in [("strata", plinth_engines::EngineId::Strata), ("ninfer", plinth_engines::EngineId::Ninfer)] {
            let root = t.path().join(format!("lib-{name}"));
            let (repo, file, _size, _sha) = put_saved_start_fixture(&root, &format!("saved-{name}"), engine);
            let id = format!("{repo}/main/{file}");
            let req = normal_start_req(&repo, &file, engine.as_str(), &id);
            assert!(normal_start_adopt_match(&root, &req, false).await.is_none(),
                "{name}: a saved instance whose engine has no launch path must not take over the normal start");
        }
        let root = t.path().join("lib-llama");
        let (repo, file, _size, _sha) = put_saved_start_fixture(&root, "saved-llama", plinth_engines::EngineId::LlamaCpp);
        let id = format!("{repo}/main/{file}");
        let req = normal_start_req(&repo, &file, "llama_cpp", &id);
        let matched = normal_start_adopt_match(&root, &req, false).await.expect("llama.cpp adoption still works as today");
        assert_eq!(matched.alias, "saved-llama");
    }

    #[test]
    fn byok_review_capabilities_serializes_exact_platform_flag() {
        assert_eq!(review_capabilities(true), json!({ "reviewTurnMeta": true }));
        assert_eq!(review_capabilities(false), json!({ "reviewTurnMeta": false }));
        assert_eq!(
            serde_json::to_string(&review_capabilities(true)).unwrap(),
            r#"{"reviewTurnMeta":true}"#
        );
        assert_eq!(
            serde_json::to_string(&review_capabilities(false)).unwrap(),
            r#"{"reviewTurnMeta":false}"#
        );
        assert_eq!(
            byok_review_capabilities(),
            review_capabilities(cfg!(all(windows, not(test))))
        );
    }

    #[test]
    fn model_settings_request_distinguishes_a_missing_ple_field_from_json_null_clear() {
        let missing: ModelSettingsReq = serde_json::from_value(json!({ "model": "m" })).unwrap();
        assert!(missing.ple_gguf.is_none(), "a missing field is still required");
        let clear: ModelSettingsReq = serde_json::from_value(json!({ "model": "m", "ple_gguf": null })).unwrap();
        assert!(matches!(clear.ple_gguf, Some(None)), "JSON null must mean clear, not an absent field");
        let set: ModelSettingsReq = serde_json::from_value(json!({ "model": "m", "ple_gguf": "o/main/PLE.gguf" })).unwrap();
        assert!(matches!(set.ple_gguf, Some(Some(ref s)) if s == "o/main/PLE.gguf"));
    }
}
