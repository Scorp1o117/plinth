//! Getting the native Basalt pack from the prepare screen: the full 34.4 GB download, or the 4.17 GB patch applied to the
//! official base pack in the library. The plan shown on the page (`q4.native_pack`) is what the user approves; this task checks the
//! same bytes again, streams with progress and leaves the pack in `<library>/official/basalt/` with its digest recorded.

use super::{
    errors::{self, err, m, ui, UiErr},
    guard,
    prepare::{ev, ev_err},
    state::{App, PlanRec, TaskCtl},
};
use plinth_core::msg::Code;
use plinth_engines::{
    adapter::{Progress, ProgressEvent},
    basalt::native_pack::{self, Limits, PackPlan},
    download::{Downloader, RuntimeDownloader},
};
use plinth_runtime::DownloaderConfig;
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Arc};
use tauri::AppHandle;

/// Start the pack task for a plan the prepare screen showed. The plan's `q4.native_pack` block is the approval: a big one needs the
/// user's yes, and a refused one never starts.
pub fn spawn_run(app: &Arc<App>, handle: AppHandle, plan_id: &str, confirmed: bool) -> Result<String, String> {
    let plan = app.plans.lock().unwrap().get(plan_id).cloned().ok_or_else(|| err(Code::PlanExpired, &[]))?;
    let np = plan.json["q4"]["native_pack"].clone();
    if np.is_null() || np["selected"] == json!(true) {
        return Err(err(Code::PlanExpired, &[]));
    }
    guard::check_run(&json!({ "confirm": np["confirm"] }), confirmed).map_err(|u| u.plain())?;
    let (task, ctl) = app.register_task("task")?;
    // A reloaded page finds this pack task again too (issue #130): it is the same kind of long download.
    app.track_run(super::state::RunRec {
        task_id: task.clone(),
        mode: "pack_only".into(),
        plan: plan.json.clone(),
        repo: plan.repo.clone(),
        revision: plan.revision.clone(),
        engine: plan.engine.clone(),
        library_root: plan.library_root.clone(),
        files: plan.files.iter().map(|f| f.0.clone()).collect(),
        started_ms: super::state::now_ms(),
        steps: std::sync::Mutex::new(std::collections::HashMap::new()),
        ctl: ctl.clone(),
    })?;
    let (a, h, t, c) = (app.clone(), handle, task.clone(), ctl.clone());
    tauri::async_runtime::spawn(async move {
        // `done` is set however the future ends (return, early error, panic), so the task never stays busy
        let _done = DoneOnDrop(c.clone());
        run(a, h, t, plan, c).await
    });
    Ok(task)
}

struct DoneOnDrop(Arc<TaskCtl>);
impl Drop for DoneOnDrop {
    fn drop(&mut self) {
        self.0.done.store(true, Ordering::SeqCst);
    }
}

/// Progress from the downloader and the applier, shaped like a prepare run: the download step, then the apply step.
struct Sink {
    h: AppHandle,
    task: String,
    ctl: Arc<TaskCtl>,
}

impl Progress for Sink {
    fn event(&self, e: ProgressEvent) {
        let step = if e.task.starts_with("download ") { "download" } else { "convert" };
        let pct = e.total_bytes.filter(|t| *t > 0).map(|t| (e.done_bytes as f64 / t as f64).clamp(0.0, 1.0)).unwrap_or(0.0);
        ev(&self.h, &self.task, step, "running", json!({ "message": e.message.clone().unwrap_or_else(|| e.task.clone()), "file": e.task, "bytes_done": e.done_bytes, "bytes_total": e.total_bytes, "pct": pct }));
    }

    fn cancelled(&self) -> bool {
        self.ctl.cancelled.load(Ordering::SeqCst)
    }
}

/// The approved numbers of the pack block: (route, download + write).
fn approved(np: &Value) -> (String, u64) {
    let route = np["route"].as_str().unwrap_or("full").to_string();
    let bytes = np["download_bytes"].as_u64().unwrap_or(0).saturating_add(np["write_bytes"].as_u64().unwrap_or(0));
    (route, bytes)
}

async fn run(app: Arc<App>, h: AppHandle, task: String, plan: PlanRec, ctl: Arc<TaskCtl>) {
    let root = plan.library_root.clone();
    let shown = plan.json["q4"]["native_pack"].clone();
    let (want_route, want_bytes) = approved(&shown);
    app.log(&h, "info", "prepare", format!("Getting the native Basalt pack (task {task})"));
    ev(&h, &task, "download", "running", json!({ "message": m(Code::QengConvertPreparing), "pct": 0.0 }));
    let res = {
        let (a2, h2, r2, t2, c2, shown2) = (app.clone(), h.clone(), root.clone(), task.clone(), ctl.clone(), shown.clone());
        tokio::task::spawn_blocking(move || -> Result<native_pack::GetReport, UiErr> {
            let sink = Sink { h: h2, task: t2, ctl: c2 };
            let lib = plinth_engines::Library::new(&r2);
            // Plan again from the library as it is now: the route and the bytes must be the ones the user approved (the base may
            // have been removed or replaced since the page showed the plan).
            let fresh: PackPlan = native_pack::plan(&lib, None, true, &sink).map_err(|e| errors::from_engines(&e))?;
            let now = fresh.download_bytes.saturating_add(fresh.write_bytes);
            // A pack that appeared since the page was shown needs no bytes; anything else changed is a new plan the user must approve.
            if !fresh.ready && (fresh.route.name() != want_route || now != want_bytes) {
                return Err(ui(Code::QengWriteChanged, &[("confirmed", json!(want_bytes)), ("now", json!(now))], &[errors::REPREPARE_RETRY]));
            }
            // P2: the confirm checked the library root's ledger, not a ledger under official/basalt; check the same root again with the
            // numbers as they are now, before the first byte is written.
            let guard_target = fresh.target.parent().unwrap_or(&r2).to_path_buf();
            let guard_plan = guard::Big { download_bytes: fresh.download_bytes, write_bytes: fresh.write_bytes, target: guard_target, ledger_root: r2.clone(), free_bytes: None };
            if let Some(r) = guard_plan.refused() {
                return Err(UiErr::new(r, &[errors::REPREPARE_RETRY]));
            }
            let _ = shown2;
            let budget = plinth_runtime::budget::Budget::from_env(&r2).map_err(|e| errors::from_engines(&plinth_engines::Error::from(e)))?;
            // the same ledger for the download and the patch it may apply: the bytes are charged as they are written, and the
            // pack's path records them (`native_pack::get` does that for the download; the applier's own meter for the output)
            let dl: Arc<dyn Downloader> = Arc::new(
                RuntimeDownloader::with_config(&r2, DownloaderConfig::from_settings(&a2.settings()))
                    .map_err(|e| errors::from_engines(&e))?
                    .with_budget(budget.clone()),
            );
            // the output is the approved size (the patch route); the full route is the downloader's own write
            let limits = Limits::capped(fresh.write_bytes).with_budget(budget);
            native_pack::get(&lib, &fresh, dl.as_ref(), None, &limits, &sink).map_err(|e| errors::from_engines(&e))
        })
        .await
    };
    let stopped = ctl.cancelled.load(Ordering::SeqCst);
    match res {
        Ok(Ok(r)) => {
            app.log(&h, "info", "prepare", format!("The native Basalt pack is at {} ({} bytes, {:.1}s)", r.path.display(), r.written_bytes.max(r.downloaded_bytes), r.seconds));
            if let Some(m) = &r.model {
                app.log(&h, "info", "prepare", format!("The native Basalt pack is also a model of its own: {} ({})", m.display(), native_pack::MODEL_NAME));
            }
            ev(&h, &task, "download", "done", json!({ "pct": 1.0, "message": m(Code::QengReady), "model_path": r.model.as_ref().map(|p| p.to_string_lossy()), "model_name": native_pack::MODEL_NAME }));
            if r.route == "patch" {
                ev(&h, &task, "convert", "done", json!({ "pct": 1.0, "message": m(Code::QengConvertDone) }));
            } else {
                ev(&h, &task, "convert", "skipped", json!({ "message": m(Code::QengConvertReuse) }));
            }
            ev(&h, &task, "launch", "ready", json!({ "message": m(Code::PrepReadyAnytime), "finished": true }));
        }
        Ok(Err(u)) => {
            if stopped {
                end_cancelled(&app, &h, &task);
            } else {
                app.log(&h, "error", "prepare", format!("Getting the native Basalt pack failed: {}", u.english()));
                ev_err(&h, &task, "download", &u);
            }
        }
        Err(e) => ev_err(&h, &task, "download", &ui(Code::InternalError, &[("detail", json!(e.to_string()))], &[])),
    }
}

fn end_cancelled(app: &Arc<App>, h: &AppHandle, task: &str) {
    app.log(h, "warn", "prepare", "Getting the native Basalt pack was cancelled; the unfinished output was removed");
    ev(h, task, "download", "cancelled", json!({ "message": m(Code::PrepCancelledCleaned) }));
}
