//! MTP updates of a GGUF shard (item 112) from the desktop: the status of a file, the one-time hash job, the plan of an upgrade,
//! the upgrade itself and "Not now". The engine side is `plinth_engines::mtp`; this file only binds it to the app's library, its
//! settings and its task/event stream, and refuses what must not run (a model the engine has loaded).

use super::{
    errors::{self, err, m, ui},
    prepare::{ev, ev_err},
    state::{App, TaskCtl},
};
use plinth_core::msg::Code;
use plinth_engines::{
    adapter::{Progress, ProgressEvent},
    download::RuntimeDownloader,
    mtp::{self, Mode},
};
use plinth_runtime::DownloaderConfig;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{atomic::Ordering, Arc},
};
use tauri::{AppHandle, Emitter, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

fn lib_of(root: &Path) -> plinth_engines::Library {
    plinth_engines::Library::new(root)
}

/// The sentence when `path` is the model the engine has loaded (or is loading), so the upgrade must wait.
fn running(app: &Arc<App>, path: &Path) -> Option<String> {
    let i = app.instance.lock().unwrap().clone();
    if i.state == "stopped" || i.state == "error" || i.file.is_empty() {
        return None;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    name.eq_ignore_ascii_case(&i.file).then(|| {
        format!(
            "{} is running in the engine ({}). Stop it before the MTP upgrade: Plinth never patches a file that is in use.",
            name,
            if i.engine.is_empty() { "a model is loaded" } else { &i.engine }
        )
    })
}

#[derive(Deserialize)]
pub struct PathsReq {
    paths: Vec<String>,
}

/// The cheap status of local shard files: name and size against the pinned table, then Plinth's recorded digest. No file is read.
/// `dismissed` says whether "Not now" hides a notice for the file's digest.
#[tauri::command]
pub async fn mtp_status(app: A<'_>, req: PathsReq) -> R<Value> {
    let root = app.library_root().await;
    let dismissed = app.settings().mtp_not_now;
    let lib = lib_of(&root);
    let mut files = Vec::new();
    for p in req.paths {
        let path = PathBuf::from(&p);
        let mut row = match mtp::check(&lib, &path) {
            Ok(c) => c.json(),
            Err(e) => json!({ "state": "error", "error": e.to_string() }),
        };
        let digest = row["digest"].as_str().map(str::to_ascii_lowercase);
        row["path"] = json!(p);
        row["dismissed"] = json!(digest.is_some_and(|d| dismissed.iter().any(|x| x.eq_ignore_ascii_case(&d))));
        row["running"] = json!(running(app.inner(), &path).is_some());
        files.push(row);
    }
    Ok(json!({ "files": files }))
}

/// Progress of a hash job or an upgrade: `task://progress` events the models screen listens to, shaped like a prepare run.
struct Sink {
    h: AppHandle,
    task: String,
    ctl: Arc<TaskCtl>,
    /// `download` for the patch, `apply` for the patch itself.
    kind: &'static str,
}

impl Progress for Sink {
    fn event(&self, e: ProgressEvent) {
        let step = if e.task.starts_with("download") || self.kind == "download" { "download" } else { "apply" };
        let pct = e.total_bytes.filter(|t| *t > 0).map(|t| (e.done_bytes as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0);
        ev(
            &self.h,
            &self.task,
            step,
            "running",
            json!({ "message": e.message.clone().unwrap_or_else(|| e.task.clone()), "file": e.task, "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct }),
        );
    }

    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}

/// One MTP job at a time (a hash or an upgrade): both read the same disk, and a second one would only compete with it.
fn busy_guard(app: &Arc<App>) -> Result<(), String> {
    let busy = app.tasks.lock().unwrap().iter().any(|(id, c)| id.starts_with("mtp-") && !c.done.load(Ordering::SeqCst));
    if busy {
        return Err(ui(Code::Unsupported, &[("detail", json!("Another MTP job is running; wait for it to finish."))], &[]).plain());
    }
    Ok(())
}

struct DoneOnDrop(Arc<TaskCtl>);
impl Drop for DoneOnDrop {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::SeqCst);
    }
}

#[derive(Deserialize)]
pub struct PathReq {
    path: String,
}

/// Read the file once (only when Plinth has no valid digest for it) and report what it is. A background task with progress and a
/// cancel button, because a 12.9-40.5 GB file takes a while; one at a time (the UI starts it from the model's card).
#[tauri::command]
pub async fn mtp_check(handle: AppHandle, app: A<'_>, req: PathReq) -> R<Value> {
    let root = app.library_root().await;
    let path = PathBuf::from(&req.path);
    if let Some(why) = running(app.inner(), &path) {
        return Err(ui(Code::Unsupported, &[("detail", json!(why))], &[]).plain());
    }
    if mtp::check(&lib_of(&root), &path).map(|c| c.state != mtp::State::Unknown).unwrap_or(false) {
        return Err(ui(Code::Unsupported, &[("detail", json!("This file already has a recorded SHA-256; there is nothing to read."))], &[]).plain());
    }
    busy_guard(app.inner())?;
    let task = app.next_id("mtp");
    let ctl = Arc::new(TaskCtl::default());
    app.tasks.lock().unwrap().insert(task.clone(), ctl.clone());
    let (h, t, c) = (handle.clone(), task.clone(), ctl.clone());
    tauri::async_runtime::spawn(async move {
        let _done = DoneOnDrop(c.clone());
        let sink = Sink { h: h.clone(), task: t.clone(), ctl: c.clone(), kind: "apply" };
        let p = path.clone();
        let lib = lib_of(&root);
        let r = tokio::task::spawn_blocking(move || mtp::check_hashed(&lib, &p, &sink)).await;
        match r {
            Ok(Ok(c)) => {
                ev(&h, &t, "apply", "done", json!({ "pct": 1.0, "message": m(Code::QengReady), "check": c.json() }));
                let _ = h.emit("mtp://status", json!({ "task_id": t, "check": c.json() }));
            }
            Ok(Err(e)) => ev_err(&h, &t, "apply", &errors::from_engines(&e)),
            Err(e) => ev_err(&h, &t, "apply", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[])),
        }
        c.done.store(true, Ordering::SeqCst);
    });
    Ok(json!({ "task_id": task }))
}

#[derive(Deserialize)]
pub struct PlanReq {
    path: String,
    #[serde(default)]
    in_place: bool,
}

/// What an upgrade would do, and why it cannot start: the confirm dialog shows this (download, mode, space).
#[tauri::command]
pub async fn mtp_plan(app: A<'_>, req: PlanReq) -> R<Value> {
    let root = app.library_root().await;
    let path = PathBuf::from(&req.path);
    let mut out = json!({ "path": req.path });
    if let Some(why) = running(app.inner(), &path) {
        out["refused"] = json!(why);
        return Ok(out);
    }
    if let Some(why) = mtp::in_use(&path) {
        out["refused"] = json!(why);
        return Ok(out);
    }
    match mtp::plan(&lib_of(&root), &path, req.in_place) {
        Ok(p) => out["plan"] = p.json(),
        Err(e) => out["refused"] = json!(e.to_string()),
    }
    Ok(out)
}

#[derive(Deserialize)]
pub struct UpgradeReq {
    path: String,
    /// `safe` (a verified second copy, then one atomic replace) or `in-place` (a journal first; offered when the space is short).
    mode: String,
    /// The user's yes in the confirm dialog. Nothing runs without it.
    confirmed: bool,
}

/// Upgrade the shard: download the patch (charged to the library's ledger), verify it, patch in the chosen mode, verify the result,
/// record the new digest and delete the patch. Refuses without `confirmed`, while the model runs, and when the file is open.
#[tauri::command]
pub async fn mtp_upgrade(handle: AppHandle, app: A<'_>, req: UpgradeReq) -> R<Value> {
    if !req.confirmed {
        return Err(err(Code::GuardRefused, &[]));
    }
    let mode = match req.mode.as_str() {
        "in-place" | "in_place" => Mode::InPlace,
        _ => Mode::Safe,
    };
    let root = app.library_root().await;
    let path = PathBuf::from(&req.path);
    if let Some(why) = running(app.inner(), &path) {
        return Err(ui(Code::Unsupported, &[("detail", json!(why))], &[]).plain());
    }
    busy_guard(app.inner())?;
    let task = app.next_id("mtp");
    let ctl = Arc::new(TaskCtl::default());
    app.tasks.lock().unwrap().insert(task.clone(), ctl.clone());
    let (h, t, c, a) = (handle.clone(), task.clone(), ctl.clone(), app.inner().clone());
    tauri::async_runtime::spawn(async move {
        let _done = DoneOnDrop(c.clone());
        let sink = Sink { h: h.clone(), task: t.clone(), ctl: c.clone(), kind: "apply" };
        let (p, r, settings) = (path.clone(), root.clone(), a.settings());
        let res = tokio::task::spawn_blocking(move || {
            let lib = lib_of(&r);
            let dl = RuntimeDownloader::with_config(&r, DownloaderConfig::from_settings(&settings))?;
            mtp::upgrade(&lib, &p, mode, &dl, &sink)
        })
        .await;
        let stopped = c.cancelled.load(Ordering::SeqCst);
        match res {
            Ok(Ok(out)) => {
                // The model's plan and probe are stale now: the next plan reads the new file.
                a.plans.lock().unwrap().clear();
                a.probes.lock().unwrap().clear();
                a.log(&h, "info", "mtp", format!("MTP upgrade of {} done ({}): the new shard is verified", path.display(), out.mode.as_str()));
                ev(&h, &t, "apply", "done", json!({ "pct": 1.0, "message": m(Code::QengReady), "outcome": out.json() }));
            }
            Ok(Err(e)) => {
                // A rollback that could not finish must not be reported as a clean cancel: the file is half patched and its journal
                // is what restores it, so the app says so and the model cannot be started until it is replayed.
                if matches!(e, plinth_engines::Error::NeedsRecovery { .. }) {
                    a.log(&h, "error", "mtp", format!("The MTP upgrade of {} needs recovery: {}", path.display(), e));
                    ev_err(&h, &t, "apply", &errors::from_engines(&e));
                } else if stopped {
                    a.log(&h, "warn", "mtp", format!("The MTP upgrade of {} was cancelled; the original is back", path.display()));
                    ev(&h, &t, "apply", "cancelled", json!({ "message": m(Code::PrepCancelledCleaned) }));
                } else {
                    a.log(&h, "error", "mtp", format!("The MTP upgrade of {} failed: {}", path.display(), e));
                    ev_err(&h, &t, "apply", &errors::from_engines(&e));
                }
            }
            Err(e) => ev_err(&h, &t, "apply", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[])),
        }
        c.done.store(true, Ordering::SeqCst);
    });
    Ok(json!({ "task_id": task }))
}

#[derive(Deserialize)]
pub struct CancelReq {
    task_id: String,
}

/// Cancel a hash job or an upgrade (an upgrade that already started restores the original from its journal).
#[tauri::command]
pub fn mtp_cancel(app: A<'_>, req: CancelReq) -> R<()> {
    if let Some(c) = app.tasks.lock().unwrap().get(&req.task_id) {
        c.cancelled.store(true, Ordering::SeqCst);
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct NotNowReq {
    digest: String,
    /// true = hide the notice for this digest ("Not now"), false = show it again ("Check for an MTP update").
    #[serde(default = "default_true")]
    hide: bool,
}

fn default_true() -> bool {
    true
}

/// "Not now": keep the notice for this shard's digest hidden (persisted in the settings) until the user asks again.
#[tauri::command]
pub async fn mtp_not_now(app: A<'_>, req: NotNowReq) -> R<()> {
    let d = req.digest.trim().to_ascii_lowercase();
    if d.len() != 64 || !d.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(err(Code::InvalidHash, &[("value", json!(req.digest))]));
    }
    app.change_settings(move |s| {
        s.mtp_not_now.retain(|x| !x.eq_ignore_ascii_case(&d));
        if req.hide {
            s.mtp_not_now.push(d.clone());
        }
    })
    .await
    .map_err(|e| err(Code::SettingsNotSaved, &[("detail", json!(e.to_string()))]))
}

/// Recover every unfinished in-place upgrade of the library (a crash left a journal): put the old bytes back and verify them.
pub async fn recover_at_start(app: &Arc<App>, h: &AppHandle, root: PathBuf) {
    let a = app.clone();
    let h = h.clone();
    let r = tokio::task::spawn_blocking(move || {
        let lib = lib_of(&root);
        plinth_engines::mtp::recover_all(&lib, &plinth_engines::adapter::NoProgress)
    })
    .await;
    match r {
        Ok(Ok(v)) if !v.is_empty() => {
            for x in v {
                a.log(&h, "warn", "mtp", format!("An unfinished MTP upgrade of {} was rolled back from its journal; the old shard is verified", x.path.display()));
            }
        }
        Ok(Ok(_)) => {}
        Ok(Err(e)) => a.log(&h, "error", "mtp", format!("An MTP journal could not be replayed: {e}")),
        Err(e) => a.log(&h, "error", "mtp", format!("The MTP journal check could not run: {e}")),
    }
}
