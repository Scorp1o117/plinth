//! The performance monitor (release plan item 8): live samples, the model state and the request history of
//! `plinth-engines`' `MetricsService`, forwarded to the webview.
//!
//! Events (`metrics://sample`, `metrics://request`, `metrics://state`) carry the service's own serde types. Samples are
//! only forwarded while the window is shown and not minimised, so a hidden Plinth costs the webview nothing; the page
//! asks `metrics_snapshot` for the last 15 minutes when it comes back. History queries read the JSONL files of the library.

use super::state::{now_ms, App, Instance, Owner, Slot};
use plinth_core::msg::{Code, Coded};
use plinth_engines::host::{Ended, LoadOrigin, Published, RunInfo};
use plinth_engines::metrics::{self, store, Bucket, MetricsEvent, MetricsService, ModelState, RequestRecord, RequestResult, Sample};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tauri::{AppHandle, Emitter, Manager, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// The most requests one history answer carries to the table. Totals and charts are computed from all of them.
const TABLE_ROWS: usize = 500;

pub async fn service(app: &Arc<App>) -> Option<MetricsService> {
    match &*app.slot.lock().await {
        Slot::Host(h) => Some(h.metrics.clone()),
        _ => None,
    }
}

/// True while the user can see the window. On Windows the minimised state is asked of the OS each time: the shell's own
/// `is_minimized` keeps answering "true" after the window is restored from outside the app (taskbar, Win+D).
fn window_shown(h: &AppHandle) -> bool {
    let Some(w) = h.get_webview_window("main") else { return false };
    if !w.is_visible().unwrap_or(false) {
        return false;
    }
    #[cfg(windows)]
    if let Ok(hwnd) = w.hwnd() {
        // SAFETY: IsIconic only reads the window's state; a stale handle just answers false.
        return unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(hwnd.0 as usize as _) == 0 };
    }
    !w.is_minimized().unwrap_or(false)
}

/// Forwards the service's events to the webview and keeps the instance the UI shows in step with the model state when
/// something other than the UI changed it (a remote device loaded or stopped a model through the management API).
/// `running` is the host's own word on the model it published: the metrics service can say `Ready` before the host has
/// published it (the native-API probe comes first), so a load that began elsewhere has no origin until this changes, and
/// a crash's reason and exit code come with the cleared publish, never from the metrics service afterwards.
pub fn spawn_pump(
    app: Arc<App>,
    handle: AppHandle,
    mut rx: tokio::sync::broadcast::Receiver<MetricsEvent>,
    mut running: tokio::sync::watch::Receiver<Published>,
) {
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::select! {
                ev = rx.recv() => match ev {
                    Ok(ev) => {
                        if matches!(ev, MetricsEvent::Sample(_)) && !window_shown(&handle) {
                            continue;
                        }
                        let _ = handle.emit(ev.name(), ev.payload());
                        if let MetricsEvent::State(st) = &ev {
                            instance_sync(&AppWorld { app: &app, handle: &handle, watch: &running }, st).await;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
                changed = running.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    publish_sync(&AppWorld { app: &app, handle: &handle, watch: &running }).await;
                }
            }
        }
    });
}

/// Who may receive a provisional transition from a metrics event.
fn may_write(g: &Instance) -> bool {
    matches!(g.owner, Owner::None | Owner::Monitor { .. }) || (g.state == "starting" && g.origin == "external")
}

/// A new Host publication supersedes a finished UI error or a UI run the Host has since replaced. UI starts and stops
/// in progress keep ownership. Seeing the same running instance again also leaves its UI state alone.
fn may_take_over(page: &Instance, run: &RunInfo) -> bool {
    match page.owner {
        Owner::None => true,
        // The watch must finish a running takeover before a successor can replace it. A Ready event for the next
        // model can arrive first and would otherwise skip the old generation's crash and exit code.
        Owner::Monitor { generation } => page.state == "error" && run.generation > generation,
        Owner::Ui => match page.state {
            "error" => page.instance_id != run.instance,
            "running" => !page.instance_id.is_empty() && page.instance_id != run.instance,
            _ => false,
        },
    }
}

/// What must still hold for the monitor to write the page's instance. The check and the write happen in one critical
/// section ([`commit_if`]), so a start, a stop, a newer publish or a late metrics event that happened in the meantime
/// is never overwritten.
#[derive(Clone, Debug, PartialEq)]
enum CommitFor {
    /// Take over the model of this generation: the page must be writable by the monitor (I1), and the Host must still
    /// serve that generation with the instance the build was made for (I2).
    Takeover { generation: u64, instance: String },
    /// End the instance the monitor took over for this generation: the page must still be that instance, and the Host
    /// must no longer serve that generation.
    End { generation: u64 },
    /// An external stop of a UI-started model: the Idle event must name the displayed engine, and that engine must
    /// no longer be published. The watch alone handles the end of a monitor-owned model.
    UiStopped { instance: String },
    Context { instance: String, limit: u32 },
    /// A transition the metrics events alone decide: the page must still be the instance it was decided from, and the
    /// event must name that instance (I2).
    From { state: &'static str, origin: &'static str, instance: String },
}

/// The one place the monitor writes the page's instance: one lock, the checks and the write in one critical section.
/// Returns whether it wrote; the caller logs and emits then, never between the check and the write.
fn commit_if(page: &std::sync::Mutex<Instance>, published: &tokio::sync::watch::Receiver<Published>, for_: CommitFor, build: Instance) -> bool {
    let mut g = page.lock().unwrap();
    let now = published.borrow();
    let ok = match &for_ {
        CommitFor::Context { instance, limit } => {
            if g.state != "running" || g.instance_id != *instance || instance.is_empty()
                || now.run.as_ref().is_none_or(|r| r.instance != *instance) {
                return false;
            }
            g.ctx = *limit;
            return true;
        }
        CommitFor::Takeover { generation, instance } => now.run.as_ref().is_some_and(|r| r.generation == *generation && r.instance == *instance && may_take_over(&g, r)),
        CommitFor::End { generation } => {
            g.state == "running" && matches!(g.owner, Owner::Monitor { generation: g_gen } if g_gen == *generation) && now.run.as_ref().is_none_or(|r| r.generation != *generation)
        }
        CommitFor::UiStopped { instance } => g.owner == Owner::Ui && g.state == "running" && !instance.is_empty()
            && g.instance_id == *instance && now.run.as_ref().is_none_or(|r| r.instance != *instance),
        // A stopped page has no instance id yet (the load is about to be shown); every other transition must name the
        // instance the page shows, so a late event of an older engine cannot act on the newer one.
        CommitFor::From { state, origin, instance } => may_write(&g) && g.state == *state && g.origin == *origin && (g.instance_id.is_empty() || g.instance_id == *instance),
    };
    if !ok {
        return false;
    }
    *g = build;
    true
}

/// The page's next instance after the Host says the model of `generation` ended: the crash the watch carried (with its
/// exit code, shown the way the desktop shows a crash of its own start), or stopped for a normal stop or a replacement.
/// A crash stays owned by the monitor for that generation, so the next generation may still take the page over; a stop or
/// a replacement leaves a page nobody owns.
fn ended_instance(cur: &Instance, generation: u64, why: &Ended) -> Instance {
    match why {
        Ended::Crashed { exit_code, detail, run_dir } => {
            let mut i = cur.clone();
            i.state = "error";
            i.owner = Owner::Monitor { generation };
            i.pid = 0;
            i.message = Some(
                Coded::new(Code::EngineCrashed)
                    .with("exit_code", exit_code.map_or("?".to_string(), |c| c.to_string()))
                    .with("engine_error", detail.clone().unwrap_or_default())
                    .with("run_dir", run_dir.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default()),
            );
            i
        }
        Ended::Stopped | Ended::Replaced => Instance::stopped(),
    }
}

/// What one published-model sync needs from the app: the Host's publish value and metrics status, the page's instance,
/// and the memory read that awaits in the middle. The tests use a stand-in that pauses there and starts a model, the race
/// [`commit_if`] closes.
trait PublishedWorld {
    fn watch(&self) -> &tokio::sync::watch::Receiver<Published>;
    async fn status(&self) -> Option<metrics::ModelStatus>;
    async fn build_instance(&self, run: &RunInfo, status: &metrics::ModelStatus) -> Instance;
    fn instance(&self) -> Instance;
    fn commit(&self, for_: CommitFor, build: Instance) -> bool;
    fn emit(&self);
    fn log_running(&self, i: &Instance);
    fn log_ended(&self, i: &Instance, why: &Ended);
}

struct AppWorld<'a> {
    app: &'a Arc<App>,
    handle: &'a AppHandle,
    watch: &'a tokio::sync::watch::Receiver<Published>,
}

impl PublishedWorld for AppWorld<'_> {
    fn watch(&self) -> &tokio::sync::watch::Receiver<Published> {
        self.watch
    }

    async fn status(&self) -> Option<metrics::ModelStatus> {
        match &*self.app.slot.lock().await {
            Slot::Host(h) => Some(h.metrics.model_status()),
            _ => None,
        }
    }

    async fn build_instance(&self, run: &RunInfo, status: &metrics::ModelStatus) -> Instance {
        instance_from_host(self.app, run, status).await
    }

    fn instance(&self) -> Instance {
        self.app.instance.lock().unwrap().clone()
    }

    fn commit(&self, for_: CommitFor, build: Instance) -> bool {
        let _page = self.app.page_publication.lock().unwrap_or_else(|p| p.into_inner());
        commit_if(&self.app.instance, self.watch, for_, build)
    }

    fn emit(&self) {
        self.app.emit_instance(self.handle);
    }

    fn log_running(&self, i: &Instance) {
        self.app.log(self.handle, "info", "engines", if i.origin == "auto" { format!("A request triggered an automatic load: {}", i.name) } else { format!("The model {} was loaded from another device", i.name) });
    }

    fn log_ended(&self, i: &Instance, why: &Ended) {
        let detail = match why {
            Ended::Crashed { exit_code, detail, .. } => match detail {
                Some(d) => format!("the engine exited (exit code {}): {d}", exit_code.map_or("unknown".to_string(), |c| c.to_string())),
                None => format!("the engine exited (exit code {})", exit_code.map_or("unknown".to_string(), |c| c.to_string())),
            },
            Ended::Stopped => "it was stopped".to_string(),
            Ended::Replaced => "another model replaced it".to_string(),
        };
        self.app.log(self.handle, "info", "engines", format!("The model {} stopped: {detail}.", i.name));
    }
}

/// A model the Host published is taken over only while the page may be written by the monitor. The instance is built
/// first (the memory read awaits); `commit_if` checks the page owner and the published generation again in one critical
/// section, so a start, a stop or a newer publish begun meanwhile wins.
async fn take_over(w: &impl PublishedWorld, run: &RunInfo, st: &metrics::ModelStatus) {
    // Only the metrics status of the very engine the Host published speaks for it: a Ready of an older instance (or of
    // an instance the supervisor already replaced) is not evidence about this one.
    if st.instance.as_deref() != Some(run.instance.as_str()) {
        return;
    }
    if !may_take_over(&w.instance(), run) {
        return;
    }
    let i = w.build_instance(run, st).await;
    if w.commit(CommitFor::Takeover { generation: run.generation, instance: run.instance.clone() }, i.clone()) {
        w.log_running(&i);
        w.emit();
    }
}

/// The Host's publish changed: it serves a model now, or the generation it served ended. This is the first thing that
/// takes a model over, and the only thing that ends a takeover — the last end the Host knows (`last_end`) keeps the
/// reason of generation N even when generation N+1 is already published, so a crash is never taken for a replacement.
async fn publish_sync(w: &impl PublishedWorld) {
    let p = w.watch().borrow().clone();
    let cur = w.instance();
    if let ("running", Owner::Monitor { generation }) = (cur.state, cur.owner) {
        let gone = match &p.run {
            Some(r) => r.generation != generation,
            None => p.generation != 0,
        };
        if gone {
            let why = match &p.last_end {
                Some((gen, why)) if *gen == generation => why.clone(),
                _ => Ended::Replaced,
            };
            let build = ended_instance(&cur, generation, &why);
            if w.commit(CommitFor::End { generation }, build.clone()) {
                w.log_ended(&build, &why);
                w.emit();
            }
        }
    }
    // Take over the model the Host serves now, unless the UI is starting or stopping one.
    if let Some(run) = p.run.as_ref() {
        if let Some(st) = w.status().await {
            take_over(w, run, &st).await;
        }
    }
}

/// The metrics service's state changed. Every event names its engine instance; an event of an instance that is neither
/// the one the page shows nor the one the Host published is ignored, so a late `Idle` cannot clear its successor. The
/// transitions the metrics service alone decides (loading, idle, a failed load) are committed against the page state and
/// instance they were decided from; `Ready`/`Generating` can arrive before the Host published (the native-API probe comes
/// first), so a model is taken over from the watch value here as well, through the same [`commit_if`].
async fn instance_sync(w: &impl PublishedWorld, st: &metrics::ModelStatus) {
    let page = w.instance();
    let p = w.watch().borrow().clone();
    let id = st.instance.clone().unwrap_or_default();
    let known = !id.is_empty()
        && (id == page.instance_id || p.run.as_ref().is_some_and(|r| r.instance == id) || (page.state == "stopped" && page.owner == Owner::None));
    if !known {
        return;
    }
    match (st.state, page.state, page.origin) {
        // A load that began elsewhere: show it as starting, with the progress the metrics service reports.
        (ModelState::Loading, "stopped", _) => {
            let i = Instance {
                state: "starting",
                name: st.alias.clone().unwrap_or_default(),
                engine: st.engine.map(|e| e.as_str().to_string()).unwrap_or_default(),
                origin: "external",
                instance_id: id.clone(),
                message: Some(Coded::new(Code::InstExternalLoading)),
                ..Instance::stopped()
            };
            if w.commit(CommitFor::From { state: "stopped", origin: page.origin, instance: id }, i) {
                w.emit();
            }
        }
        (ModelState::Idle, "running", _) if page.owner == Owner::Ui => {
            if w.commit(CommitFor::UiStopped { instance: id }, Instance::stopped()) {
                w.emit();
            }
        }
        // That load failed or timed out: nothing is running.
        (ModelState::Idle | ModelState::Error, "starting", "external") => {
            if w.commit(CommitFor::From { state: "starting", origin: "external", instance: id }, Instance::stopped()) {
                w.emit();
            }
        }
        (ModelState::Ready | ModelState::Generating, "running", _) if id == page.instance_id && st.ctx_max.is_some_and(|n| n > 0 && n != page.ctx) => {
            if w.commit(CommitFor::Context { instance: id, limit: st.ctx_max.unwrap() }, page) {
                w.emit();
            }
        }
        (ModelState::Ready | ModelState::Generating, _, _) => {
            if let Some(run) = p.run {
                take_over(w, &run, st).await;
            }
        }
        _ => {}
    }
}

/// The instance the UI shows for a model the Host published. `pid` and `ctx_max` come from the metrics status (the last
/// one the service reported), `ram_mb` from the process itself.
async fn instance_from_host(app: &Arc<App>, info: &RunInfo, st: &metrics::ModelStatus) -> Instance {
    let root = app.library_root().await;
    let (repo, file) = super::hub::split_model_path(&root, &info.model_path).map(|(r, f, _)| (r, f)).unwrap_or_default();
    let name = if repo.is_empty() { info.model_name.clone() } else { repo.rsplit('/').next().unwrap_or(&repo).trim_end_matches("-GGUF").to_string() };
    let pid = st.pid.unwrap_or(0);
    let ram_mb = tokio::task::spawn_blocking(move || super::engine::proc_mem_mb(pid)).await.unwrap_or(0);
    let port = app.settings.lock().unwrap().gateway_port;
    let mut i = instance_from_parts(info, repo, file, name, port, pid, st.ctx_max, ram_mb);
    // The exact row the engine's file belongs to, so the page can name the folder too (two folders of one repository can
    // hold a file with the same name). Read from the path the engine was really given, never from the UI selection.
    i.revision = super::library::loaded_revision(&root, &info.model_path);
    i.library_id = super::hub::split_model_path(&root, &info.model_path).map(|(_, _, id)| id)
        .or_else(|| plinth_engines::manage::model_id_of_file(&plinth_engines::Library::new(&root), &info.model_path));
    // This instance is the monitor's, for the generation and the engine it was published for: the Host's publish going
    // away (or a newer publish) ends it, and a metrics event of an older engine cannot act on it.
    i.owner = Owner::Monitor { generation: info.generation };
    i.instance_id = info.instance.clone();
    let run_dir = app.run_dir.lock().unwrap().clone();
    i.runtime_warning = super::runtime_warning::for_running(&root, info.engine, Some(&info.build), &info.options, &[], run_dir.as_deref());
    i
}

/// The instance the UI shows for a published model, with the origin the metrics events cannot carry. The UI's auto-load
/// badge (workspace and monitor) is drawn from `origin == "auto"`.
#[allow(clippy::too_many_arguments)]
fn instance_from_parts(info: &RunInfo, repo: String, file: String, name: String, port: u16, pid: u32, ctx_max: Option<u32>, ram_mb: u32) -> Instance {
    let auto = info.origin == LoadOrigin::Auto;
    Instance {
        state: "running",
        repo,
        name,
        file,
        engine: info.engine.as_str().to_string(),
        build: Some(info.build.clone()),
        port,
        pid,
        ram_mb,
        ctx: ctx_max.or(info.options.context).unwrap_or(0),
        started_ms: now_ms(),
        alias: info.alias.clone(),
        origin: if auto { "auto" } else { "manual" },
        message: Some(Coded::new(if auto { Code::InstAutoRunning } else { Code::InstRemoteRunning })),
        // what this start was given, so the chat reads this run's own choice and never the saved setting (issue #282)
        mmproj: info.options.mmproj.clone(),
        ..Instance::stopped()
    }
}
fn f64_of(v: Option<f32>) -> Value {
    v.map_or(Value::Null, |x| json!((x as f64 * 10.0).round() / 10.0))
}

/// One line per sample for the sparklines: the first GPU, RAM, nothing else.
fn compact(samples: &[Sample]) -> Value {
    const MIB: f64 = 1024.0 * 1024.0;
    let mut ts = vec![];
    let (mut vram, mut ram, mut util, mut temp, mut power) = (vec![], vec![], vec![], vec![], vec![]);
    for s in samples {
        ts.push(json!(s.ts_ms));
        let g = s.gpus.first();
        vram.push(g.and_then(|g| g.vram_used_mib).map_or(Value::Null, |v| json!(v)));
        ram.push(s.ram.map_or(Value::Null, |r| json!((r.used_bytes as f64 / MIB).round())));
        util.push(f64_of(g.and_then(|g| g.gpu_util_percent)));
        temp.push(f64_of(g.and_then(|g| g.temperature_c)));
        power.push(f64_of(g.and_then(|g| g.power_w)));
    }
    json!({ "ts": ts, "vram_mib": vram, "ram_mib": ram, "gpu_util": util, "temp_c": temp, "power_w": power })
}

#[tauri::command]
pub async fn metrics_snapshot(app: A<'_>) -> R<Value> {
    let Some(m) = service(app.inner()).await else {
        return Ok(json!({ "available": false }));
    };
    let m2 = m.clone();
    // The ring buffer is behind a mutex shared with the sampler; copying it is quick, but keep it off the async threads.
    tokio::task::spawn_blocking(move || {
        let samples = m2.recent_samples(15);
        json!({
            "available": true,
            "sample": m2.latest(),
            "series": compact(&samples),
            "model": m2.model_status(),
            "recent_requests": m2.recent_requests(20),
            "status": m2.status(),
        })
    })
    .await
    .map_err(|e| e.to_string())
}

#[derive(Deserialize)]
pub struct HistReq {
    /// `1h`, `24h`, `7d` or `30d`
    range: String,
    #[serde(default)]
    model: Option<String>,
}

/// (span, bucket) for each range the page offers.
fn range_of(r: &str) -> Result<(i64, Bucket), String> {
    Ok(match r {
        "1h" => (HOUR, Bucket::Minute),
        "24h" => (DAY, Bucket::Hour),
        "7d" => (7 * DAY, Bucket::Hour),
        "30d" => (30 * DAY, Bucket::Day),
        _ => return Err(super::errors::err(Code::MonitorBadRange, &[])),
    })
}

fn filtered(all: Vec<RequestRecord>, model: &Option<String>) -> Vec<RequestRecord> {
    match model.as_deref().filter(|m| !m.is_empty()) {
        Some(m) => all.into_iter().filter(|r| r.model.as_deref() == Some(m)).collect(),
        None => all,
    }
}

/// Buckets with no requests are filled in, so a chart shows the quiet minutes too.
fn series(reqs: &[RequestRecord], from: i64, to: i64, bucket: Bucket, off_min: i32) -> Vec<Value> {
    let off = off_min as i64 * 60_000;
    let have: std::collections::HashMap<i64, metrics::RequestBucket> = store::aggregate_requests(reqs, bucket, off).into_iter().map(|b| (b.ts_ms, b)).collect();
    let mut out = vec![];
    let mut t = store::bucket_start(from, bucket, off);
    while t < to {
        let b = have.get(&t).cloned().unwrap_or(metrics::RequestBucket { ts_ms: t, ..Default::default() });
        out.push(serde_json::to_value(b).unwrap_or(Value::Null));
        t += bucket.millis();
    }
    out
}

fn mean(v: impl Iterator<Item = f64>) -> Option<f64> {
    let (s, n) = v.fold((0.0, 0u32), |(s, n), x| (s + x, n + 1));
    (n > 0).then(|| s / n as f64)
}

#[tauri::command]
pub async fn metrics_history(app: A<'_>, req: HistReq) -> R<Value> {
    let (span, bucket) = range_of(&req.range)?;
    let Some(m) = service(app.inner()).await else {
        return Ok(json!({ "available": false }));
    };
    tokio::task::spawn_blocking(move || {
        let to = metrics::now_ms() + 1;
        let from = to - span;
        let off = metrics::sys::local_utc_offset_minutes();
        let all = m.query_requests(from, to);
        let mut models: Vec<String> = all.iter().filter_map(|r| r.model.clone()).collect();
        models.sort();
        models.dedup();
        let recs = filtered(all, &req.model);
        let table: Vec<&RequestRecord> = recs.iter().rev().take(TABLE_ROWS).collect();
        let summary = json!({
            "requests": recs.len(),
            "errors": recs.iter().filter(|r| r.result == RequestResult::Error).count(),
            "cancelled": recs.iter().filter(|r| r.result == RequestResult::Cancelled).count(),
            "remote": recs.iter().filter(|r| r.remote).count(),
            "prompt_tokens": recs.iter().map(|r| r.prompt_tokens.unwrap_or(0)).sum::<u64>(),
            "completion_tokens": recs.iter().map(|r| r.completion_tokens.unwrap_or(0)).sum::<u64>(),
            "avg_decode_tps": mean(recs.iter().filter_map(|r| r.decode_tps)),
            "avg_prefill_tps": mean(recs.iter().filter_map(|r| r.prefill_tps)),
            "avg_ttft_ms": mean(recs.iter().filter_map(|r| r.ttft_ms.map(|t| t as f64))),
        });
        json!({
            "available": true,
            "range": req.range,
            "from_ms": from,
            "to_ms": to,
            "bucket": bucket.as_str(),
            "bucket_ms": bucket.millis(),
            "tz_offset_minutes": off,
            "models": models,
            "summary": summary,
            "series": series(&recs, from, to, bucket, off),
            "requests": table,
            "truncated": recs.len() > TABLE_ROWS,
        })
    })
    .await
    .map_err(|e| e.to_string())
}

/// Where the save dialog is skipped in tests: the CSV goes to this file.
const EXPORT_PATH_ENV: &str = "PLINTH_EXPORT_PATH";

#[tauri::command]
pub async fn metrics_export_csv(handle: AppHandle, app: A<'_>, req: HistReq) -> R<Value> {
    use tauri_plugin_dialog::DialogExt;
    let (span, _) = range_of(&req.range)?;
    let Some(m) = service(app.inner()).await else {
        return Err(super::errors::err(Code::MonitorNoRecords, &[]));
    };
    let to = metrics::now_ms() + 1;
    let from = to - span;
    let recs = filtered(m.query_requests(from, to), &req.model);
    if recs.is_empty() {
        return Err(super::errors::err(Code::MonitorNothingToExport, &[]));
    }
    let n = recs.len();
    let csv = store::requests_to_csv(&recs);
    let path = match std::env::var_os(EXPORT_PATH_ENV) {
        Some(p) => std::path::PathBuf::from(p),
        None => {
            let name = format!("plinth-requests-{}-{}.csv", req.range, chrono_stamp(to));
            let pick = tauri::async_runtime::spawn_blocking(move || handle.dialog().file().set_title(crate::i18n::tr("dialog.export_requests", &[])).set_file_name(name).add_filter(crate::i18n::tr("dialog.csv_filter", &[]), &["csv"]).blocking_save_file())
                .await
                .map_err(|e| e.to_string())?;
            let Some(p) = pick else { return Ok(json!({ "cancelled": true })) };
            p.into_path().map_err(|e| super::errors::err(Code::MonitorNoSavePath, &[("detail", json!(e.to_string()))]))?
        }
    };
    // A UTF-8 byte order mark makes Excel read the header and the model names as UTF-8.
    let mut bytes = vec![0xEF, 0xBB, 0xBF];
    bytes.extend_from_slice(csv.as_bytes());
    std::fs::write(&path, bytes).map_err(|e| super::errors::err(Code::MonitorWriteFailed, &[("path", json!(path.display().to_string())), ("detail", json!(e.to_string()))]))?;
    Ok(json!({ "cancelled": false, "path": path.to_string_lossy(), "rows": n }))
}

/// `20261206-1530` in the PC's local time, for a file name.
fn chrono_stamp(ts_ms: i64) -> String {
    let local = ts_ms + metrics::sys::local_utc_offset_minutes() as i64 * 60_000;
    let days = local.div_euclid(DAY);
    let rem = local.rem_euclid(DAY);
    // civil-from-days (Howard Hinnant)
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mth = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mth <= 2 { y + 1 } else { y };
    format!("{y:04}{mth:02}{d:02}-{:02}{:02}", rem / HOUR, rem % HOUR / 60_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_name_stamp() {
        // 2026-12-06 09:30 UTC; the offset is whatever this PC has, so compare with the offset added back
        let utc = 1_796_549_400_000i64;
        let s = chrono_stamp(utc);
        assert_eq!(s.len(), 13, "{s}");
        assert!(s.starts_with("20261206") || s.starts_with("20261207") || s.starts_with("20261205"), "{s}");
    }

    #[test]
    fn ranges() {
        assert_eq!(range_of("1h").unwrap().1, Bucket::Minute);
        assert_eq!(range_of("24h").unwrap().1, Bucket::Hour);
        assert_eq!(range_of("30d").unwrap().1, Bucket::Day);
        assert!(range_of("2d").is_err());
    }

    #[test]
    fn quiet_buckets_are_filled() {
        let r = RequestRecord { ts_ms: 10 * 60_000 + 5, status: 200, completion_tokens: Some(7), ..Default::default() };
        let s = series(&[r], 8 * 60_000, 13 * 60_000, Bucket::Minute, 0);
        assert_eq!(s.len(), 5);
        assert_eq!(s[2]["requests"], 1);
        assert_eq!(s[0]["requests"], 0);
    }

    fn auto_run() -> RunInfo {
        RunInfo {
            engine: plinth_engines::EngineId::LlamaCpp,
            build: plinth_engines::BuildRef {
                engine: plinth_engines::EngineId::LlamaCpp,
                version: "b12971".into(),
                backend: plinth_engines::Backend::Cuda13,
            },
            commit: None,
            model_name: "Qwen3-0.6B-Q8_0.gguf".into(),
            model_path: std::path::PathBuf::from("D:/Plinth/models/Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf"),
            model_library_id: None,
            options: plinth_engines::LaunchOptions { context: Some(4096), ..Default::default() },
            preset: plinth_engines::PresetId::Balanced,
            hardware: plinth_engines::HardwareFacts::default(),
            origin: LoadOrigin::Auto,
            port: 17870,
            alias: "Qwen3-0.6B-Q8_0".into(),
            instance: "engine-7".into(),
            ready_ms: 0,
            generation: 7,
        }
    }

    fn ready() -> metrics::ModelStatus {
        metrics::ModelStatus { state: ModelState::Ready, instance: Some("engine-7".into()), ..Default::default() }
    }

    fn ready_for(instance: &str) -> metrics::ModelStatus {
        metrics::ModelStatus { state: ModelState::Ready, instance: Some(instance.into()), ..Default::default() }
    }

    fn idle_for(instance: &str) -> metrics::ModelStatus {
        metrics::ModelStatus { state: ModelState::Idle, instance: Some(instance.into()), ..Default::default() }
    }

    /// A page the monitor wrote for a generation.
    fn observed(generation: u64) -> Instance {
        Instance { state: "running", origin: "auto", owner: Owner::Monitor { generation }, instance_id: format!("engine-{generation}"), ..Instance::stopped() }
    }

    /// A page the UI's own start owns.
    fn ui_starting() -> Instance {
        Instance { state: "starting", origin: "manual", owner: Owner::Ui, ..Instance::stopped() }
    }

    fn serving(generation: u64) -> Published {
        let mut info = auto_run();
        info.generation = generation;
        info.instance = format!("engine-{generation}");
        Published { seq: generation, generation, run: Some(info), last_end: None }
    }

    fn ended(generation: u64, why: Ended) -> Published {
        Published { seq: generation, generation, run: None, last_end: Some((generation, why)) }
    }

    /// The commit is one check-and-set under one lock: the page must be writable by the monitor (owner rule, I1), the
    /// Host's value must still match, and a metrics transition must name the instance the page shows (I2).
    #[test]
    fn commit_if_checks_and_writes_under_one_lock() {
        let (tx, rx) = tokio::sync::watch::channel(serving(7));
        let page = std::sync::Mutex::new(Instance::stopped());
        assert!(commit_if(&page, &rx, CommitFor::Takeover { generation: 7, instance: "engine-7".into() }, observed(7)));
        // the build must be for the very instance and generation the Host serves now
        assert!(!commit_if(&page, &rx, CommitFor::Takeover { generation: 7, instance: "engine-6".into() }, observed(7)));
        assert!(!commit_if(&page, &rx, CommitFor::Takeover { generation: 8, instance: "engine-8".into() }, observed(8)));
        // a page the UI owns is never written, even when the generation matches
        let page = std::sync::Mutex::new(ui_starting());
        assert!(!commit_if(&page, &rx, CommitFor::Takeover { generation: 7, instance: "engine-7".into() }, observed(7)));
        // a newer publish makes an older takeover stale
        let page = std::sync::Mutex::new(Instance::stopped());
        tx.send(serving(8)).unwrap();
        assert!(!commit_if(&page, &rx, CommitFor::Takeover { generation: 7, instance: "engine-7".into() }, observed(7)));
        assert!(commit_if(&page, &rx, CommitFor::Takeover { generation: 8, instance: "engine-8".into() }, observed(8)));
        // the end path needs the page to still show that takeover and the Host not to serve it
        assert!(!commit_if(&page, &rx, CommitFor::End { generation: 8 }, Instance::stopped()));
        tx.send(ended(8, Ended::Stopped)).unwrap();
        assert!(commit_if(&page, &rx, CommitFor::End { generation: 8 }, Instance::stopped()));
        // a metrics transition is checked against the page instance and the event's instance id (I2)
        let page = std::sync::Mutex::new(Instance { state: "starting", origin: "external", instance_id: "engine-9".into(), ..Instance::stopped() });
        assert!(!commit_if(&page, &rx, CommitFor::From { state: "starting", origin: "external", instance: "engine-8".into() }, Instance::stopped()));
        assert!(commit_if(&page, &rx, CommitFor::From { state: "starting", origin: "external", instance: "engine-9".into() }, Instance::stopped()));
    }

    /// The stand-in: a real watch channel plus the page and the metrics status, and a memory read that can pause so a
    /// test can start, stop or publish something meanwhile.
    struct FakeWorld {
        tx: tokio::sync::watch::Sender<Published>,
        watch: tokio::sync::watch::Receiver<Published>,
        page: std::sync::Mutex<Instance>,
        status: std::sync::Mutex<metrics::ModelStatus>,
        pause: std::sync::atomic::AtomicBool,
        reached: tokio::sync::Notify,
        go: tokio::sync::Notify,
        logs: std::sync::Mutex<Vec<String>>,
    }

    impl FakeWorld {
        fn new() -> Arc<Self> {
            let (tx, watch) = tokio::sync::watch::channel(Published { seq: 0, generation: 0, run: None, last_end: None });
            Arc::new(Self {
                tx,
                watch,
                page: std::sync::Mutex::new(Instance::stopped()),
                status: std::sync::Mutex::new(ready()),
                pause: std::sync::atomic::AtomicBool::new(false),
                reached: tokio::sync::Notify::new(),
                go: tokio::sync::Notify::new(),
                logs: std::sync::Mutex::new(Vec::new()),
            })
        }

        fn serve(&self, info: RunInfo) {
            let (seq, last) = {
                let v = self.watch.borrow();
                (v.seq, v.last_end.clone())
            };
            self.tx.send(Published { seq: seq + 1, generation: info.generation, run: Some(info), last_end: last }).unwrap();
        }

        fn serve_keeping_last(&self, info: RunInfo, last: (u64, Ended)) {
            let seq = self.watch.borrow().seq;
            self.tx.send(Published { seq: seq + 1, generation: info.generation, run: Some(info), last_end: Some(last) }).unwrap();
        }

        fn end(&self, generation: u64, why: Ended) {
            let seq = self.watch.borrow().seq;
            self.tx.send(ended_with(generation, why, seq + 1)).unwrap();
        }

        fn set(&self, i: Instance) {
            *self.page.lock().unwrap() = i;
        }

        fn page(&self) -> Instance {
            self.page.lock().unwrap().clone()
        }

        fn set_status(&self, st: metrics::ModelStatus) {
            *self.status.lock().unwrap() = st;
        }

        fn pause_the_memory_read(&self) {
            self.pause.store(true, std::sync::atomic::Ordering::SeqCst);
        }

        fn log(&self, line: String) {
            self.logs.lock().unwrap().push(line);
        }
    }

    fn ended_with(generation: u64, why: Ended, seq: u64) -> Published {
        Published { seq, generation, run: None, last_end: Some((generation, why)) }
    }

    impl PublishedWorld for FakeWorld {
        fn watch(&self) -> &tokio::sync::watch::Receiver<Published> {
            &self.watch
        }

        async fn status(&self) -> Option<metrics::ModelStatus> {
            Some(self.status.lock().unwrap().clone())
        }

        async fn build_instance(&self, run: &RunInfo, _status: &metrics::ModelStatus) -> Instance {
            if self.pause.load(std::sync::atomic::Ordering::SeqCst) {
                self.reached.notify_one();
                self.go.notified().await;
            }
            let mut i = instance_from_parts(run, "repo/x".into(), "f.gguf".into(), "x".into(), 17870, 4242, None, 10);
            i.owner = Owner::Monitor { generation: run.generation };
            i.instance_id = run.instance.clone();
            i
        }

        fn instance(&self) -> Instance {
            self.page()
        }

        fn commit(&self, for_: CommitFor, build: Instance) -> bool {
            commit_if(&self.page, &self.watch, for_, build)
        }

        fn emit(&self) {}

        fn log_running(&self, _i: &Instance) {}

        fn log_ended(&self, i: &Instance, why: &Ended) {
            let detail = match why {
                Ended::Crashed { exit_code, .. } => format!("exit code {}", exit_code.map_or("unknown".to_string(), |c| c.to_string())),
                Ended::Stopped => "stopped".to_string(),
                Ended::Replaced => "replaced".to_string(),
            };
            self.log(format!("{}: {detail}", i.name));
        }
    }

    /// The instance the watch shows for an auto-load still carries the origin the metrics events cannot (the badge
    /// source) and the message the workspace words as an automatic load.
    #[test]
    fn a_published_auto_load_is_shown_as_an_auto_load() {
        let info = auto_run();
        let i = instance_from_parts(&info, "Qwen/Qwen3-0.6B-GGUF".into(), "Qwen3-0.6B-Q8_0.gguf".into(), "Qwen3-0.6B-GGUF".into(), 17870, 4242, Some(8192), 87);
        assert_eq!(i.state, "running");
        assert_eq!(i.origin, "auto");
        assert_eq!(i.message.as_ref().map(|m| m.code), Some(Code::InstAutoRunning));
        assert_eq!(i.ctx, 8192);
        assert_eq!(i.build.as_ref(), Some(&info.build), "the published instance names the build it actually runs");
    }

    #[test]
    fn a_published_manual_load_keeps_the_manual_origin() {
        let mut info = auto_run();
        info.origin = LoadOrigin::Manual;
        let i = instance_from_parts(&info, "repo".into(), "f.gguf".into(), "repo".into(), 17870, 1, None, 0);
        assert_eq!(i.origin, "manual");
        assert_eq!(i.message.as_ref().map(|m| m.code), Some(Code::InstRemoteRunning));
    }

    /// A monitor takeover reads the effective projector choice published by the adopted launch;
    /// it never replaces an explicit file or Off with automatic pairing.
    #[test]
    fn a_takeover_preserves_the_published_projector_choice() {
        let mut info = auto_run();
        let projector = std::path::PathBuf::from("D:/vision/explicit.gguf");
        info.options.mmproj = Some(plinth_engines::MmprojChoice::File(projector.clone()));
        let page = instance_from_parts(&info, "repo".into(), "f.gguf".into(), "repo".into(), 17870, 1, None, 0);
        assert_eq!(page.mmproj, Some(plinth_engines::MmprojChoice::File(projector)));
        info.options.mmproj = Some(plinth_engines::MmprojChoice::Off);
        let off = instance_from_parts(&info, "repo".into(), "f.gguf".into(), "repo".into(), 17870, 1, None, 0);
        assert_eq!(off.mmproj, Some(plinth_engines::MmprojChoice::Off));
    }

    /// The watch takes over the published model: running, the origin the metrics events cannot carry (the badge source),
    /// the generation and the engine instance the monitor now owns.
    #[tokio::test]
    async fn the_watch_takes_over_the_published_model() {
        let w = FakeWorld::new();
        w.serve(auto_run());
        publish_sync(&*w).await;
        let i = w.page();
        assert_eq!(i.state, "running");
        assert_eq!(i.origin, "auto");
        assert_eq!(i.owner, Owner::Monitor { generation: 7 });
        assert_eq!(i.instance_id, "engine-7");
        assert_eq!(i.message.as_ref().map(|m| m.code), Some(Code::InstAutoRunning));
    }

    /// P2-2 in production order: the cleared publish carries `Crashed` and the exit code, the metrics service has not
    /// said anything yet (and never does) — the page must still show the crash, not a stop, and stay the monitor's.
    #[tokio::test]
    async fn a_crash_travels_with_the_cleared_publish_and_is_not_taken_for_a_stop() {
        let w = FakeWorld::new();
        w.serve(auto_run());
        publish_sync(&*w).await;
        w.set_status(ready()); // the metrics service has not seen the crash
        w.end(7, Ended::Crashed { exit_code: Some(3), detail: None, run_dir: None });
        publish_sync(&*w).await;
        let i = w.page();
        assert_eq!(i.state, "error", "the crash was taken for a stop");
        assert_eq!(i.owner, Owner::Monitor { generation: 7 });
        assert_eq!(i.origin, "auto");
        assert_eq!(i.pid, 0);
        assert_eq!(i.message.as_ref().map(|m| m.code), Some(Code::EngineCrashed));
        assert_eq!(i.message.as_ref().and_then(|m| m.params.get("exit_code")).and_then(|v| v.as_str()), Some("3"));
        assert!(w.logs.lock().unwrap().iter().any(|l| l.contains("exit code 3")), "the log does not carry the exit code");
    }

    /// A normal stop ends stopped, not as an error, and the page is free for the next generation.
    #[tokio::test]
    async fn a_normal_stop_of_a_taken_over_model_ends_stopped() {
        let w = FakeWorld::new();
        w.serve(auto_run());
        publish_sync(&*w).await;
        w.end(7, Ended::Stopped);
        publish_sync(&*w).await;
        assert_eq!(w.page().state, "stopped");
        assert_eq!(w.page().owner, Owner::None);
    }

    /// A newer publish replaces the old takeover, and an end value of the old generation cannot end the new instance.
    #[tokio::test]
    async fn a_new_publish_replaces_the_old_takeover_and_only_its_own_end_ends_it() {
        let w = FakeWorld::new();
        w.serve(auto_run());
        publish_sync(&*w).await;
        assert_eq!(w.page().owner, Owner::Monitor { generation: 7 });
        let mut newer = auto_run();
        newer.generation = 8;
        newer.instance = "engine-8".into();
        newer.alias = "second".into();
        w.set_status(ready_for("engine-8"));
        w.serve(newer);
        publish_sync(&*w).await;
        let i = w.page();
        assert_eq!(i.owner, Owner::Monitor { generation: 8 });
        assert_eq!(i.alias, "second");
        assert_eq!(i.state, "running");
        // a late end of the older generation finds the page taken over for another one and does nothing
        assert!(!w.commit(CommitFor::End { generation: 7 }, Instance::stopped()));
        assert_eq!(w.page().owner, Owner::Monitor { generation: 8 });
        w.end(8, Ended::Stopped);
        publish_sync(&*w).await;
        assert_eq!(w.page().state, "stopped");
    }

    /// P2-1 on the metrics entry: `Ready` builds from the publish and pauses in the memory read; a manual start meanwhile
    /// must survive.
    #[tokio::test]
    async fn the_metrics_entry_keeps_a_manual_start_begun_during_its_memory_read() {
        let w = FakeWorld::new();
        w.serve(auto_run());
        w.set(Instance { state: "starting", origin: "external", instance_id: "engine-7".into(), ..Instance::stopped() });
        w.pause_the_memory_read();
        let w2 = w.clone();
        let task = tokio::spawn(async move { instance_sync(&*w2, &ready()).await });
        w.reached.notified().await;
        w.set(ui_starting());
        w.go.notify_one();
        task.await.unwrap();
        let i = w.page();
        assert_eq!(i.state, "starting", "the metrics path overwrote a manual start");
        assert_eq!(i.owner, Owner::Ui);
    }

    /// P2-1 on the metrics entry: a newer publish during the memory read wins over the older build.
    #[tokio::test]
    async fn the_metrics_entry_does_not_commit_a_build_for_an_older_generation() {
        let w = FakeWorld::new();
        w.serve(auto_run());
        w.pause_the_memory_read();
        let w2 = w.clone();
        let task = tokio::spawn(async move { instance_sync(&*w2, &ready()).await });
        w.reached.notified().await;
        let mut newer = auto_run();
        newer.generation = 8;
        newer.instance = "engine-8".into();
        w.serve(newer);
        w.go.notify_one();
        task.await.unwrap();
        assert_eq!(w.page().state, "stopped", "the build for generation 7 was committed over a newer publish");
        assert_eq!(w.page().owner, Owner::None);
    }

    /// The watch entry has the same race (kept from round 20): a manual start during the memory read wins.
    #[tokio::test]
    async fn the_watch_entry_keeps_a_manual_start_begun_during_its_memory_read() {
        let w = FakeWorld::new();
        w.serve(auto_run());
        w.pause_the_memory_read();
        let w2 = w.clone();
        let task = tokio::spawn(async move { publish_sync(&*w2).await });
        w.reached.notified().await;
        w.set(ui_starting());
        w.go.notify_one();
        task.await.unwrap();
        let i = w.page();
        assert_eq!(i.state, "starting", "the watch path overwrote a manual start");
        assert_eq!(i.owner, Owner::Ui);
    }

    /// The metrics path takes over only after the Host has published: `Ready` alone (the window the watch exists for)
    /// writes nothing.
    #[tokio::test]
    async fn the_metrics_entry_does_nothing_before_the_host_publishes() {
        let w = FakeWorld::new();
        instance_sync(&*w, &ready()).await;
        assert_eq!(w.page().state, "stopped");
        assert_eq!(w.page().owner, Owner::None);
    }

    /// Ordering 1: an old instance's `Idle` is queued while generation N+1 is already published and shown; when it is
    /// processed it must not clear the new instance (I2: the event names the old engine).
    #[tokio::test]
    async fn an_old_idle_does_not_clear_the_instance_that_replaced_it() {
        let w = FakeWorld::new();
        w.set(observed(8));
        let mut current = auto_run();
        current.generation = 8;
        current.instance = "engine-8".into();
        w.serve(current); // the page and the watch are in step
        instance_sync(&*w, &idle_for("engine-7")).await;
        let i = w.page();
        assert_eq!(i.state, "running", "an old Idle cleared the instance that replaced it");
        assert_eq!(i.owner, Owner::Monitor { generation: 8 });
        assert_eq!(i.instance_id, "engine-8");
    }

    /// Ordering 2: a crash the monitor ended (owner Monitor N) does not block the next generation: N+1 published by an
    /// auto-load or the management API takes the page over. A UI start in progress is kept.
    #[tokio::test]
    async fn a_crash_the_monitor_ended_does_not_block_the_next_generation() {
        let w = FakeWorld::new();
        // the crash the monitor ended: error, still its own
        w.serve(auto_run());
        publish_sync(&*w).await;
        w.end(7, Ended::Crashed { exit_code: Some(1), detail: None, run_dir: None });
        publish_sync(&*w).await;
        assert_eq!(w.page().state, "error");
        // N+1: an auto-load (or the management API) publishes it
        let mut next = auto_run();
        next.generation = 8;
        next.instance = "engine-8".into();
        next.alias = "after-the-crash".into();
        w.set_status(ready_for("engine-8"));
        w.serve(next);
        publish_sync(&*w).await;
        let i = w.page();
        assert_eq!(i.state, "running", "the next generation could not take the page over");
        assert_eq!(i.alias, "after-the-crash");
        assert_eq!(i.owner, Owner::Monitor { generation: 8 });
        // the same publish while the UI's own start is in progress keeps the UI's state
        let w = FakeWorld::new();
        w.set(ui_starting());
        w.serve(auto_run());
        publish_sync(&*w).await;
        assert_eq!(w.page().state, "starting");
        assert_eq!(w.page().owner, Owner::Ui);
    }

    #[tokio::test]
    async fn a_ui_crash_yields_to_a_different_published_instance() {
        for from_metrics in [false, true] {
            let w = FakeWorld::new();
            w.set(Instance { state: "error", owner: Owner::Ui, ..observed(7) });
            w.serve(auto_run());
            publish_sync(&*w).await;
            assert_eq!(w.page().state, "error", "the failed instance must not be shown as running again");

            let next = serving(8).run.unwrap();
            w.set_status(ready_for(&next.instance));
            w.serve(next);
            if from_metrics {
                instance_sync(&*w, &ready_for("engine-8")).await;
            } else {
                publish_sync(&*w).await;
            }
            assert_eq!(w.page().state, "running");
            assert_eq!(w.page().owner, Owner::Monitor { generation: 8 });
            assert_eq!(w.page().instance_id, "engine-8");
        }
    }

    #[tokio::test]
    async fn the_host_can_stop_or_replace_a_ui_started_instance() {
        let w = FakeWorld::new();
        w.set(Instance { owner: Owner::Ui, origin: "manual", ..observed(7) });
        w.serve(auto_run());
        instance_sync(&*w, &idle_for("engine-7")).await;
        assert_eq!(w.page().owner, Owner::Ui, "Idle cannot clear a model still being served");

        w.end(7, Ended::Stopped);
        instance_sync(&*w, &idle_for("engine-6")).await;
        assert_eq!(w.page().owner, Owner::Ui, "Idle must name the displayed instance");
        instance_sync(&*w, &idle_for("engine-7")).await;
        assert_eq!(w.page().state, "stopped");
        assert_eq!(w.page().owner, Owner::None);

        w.set(Instance { owner: Owner::Ui, origin: "manual", ..observed(7) });
        w.serve(serving(8).run.unwrap());
        w.set_status(ready_for("engine-8"));
        publish_sync(&*w).await;
        instance_sync(&*w, &idle_for("engine-7")).await;
        assert_eq!(w.page().owner, Owner::Monitor { generation: 8 });
        assert_eq!(w.page().instance_id, "engine-8");
    }

    /// Ordering 3: N's crash and N+1's publish are both sent before the monitor reads. The newest value keeps the crash
    /// in `last_end` (I3), so the monitor ends N with the crash and its exit code, then takes over N+1.
    #[tokio::test]
    async fn a_crash_reason_survives_a_newer_publish_before_the_monitor_reads() {
        let w = FakeWorld::new();
        w.set(observed(7));
        let mut next = auto_run();
        next.generation = 8;
        next.instance = "engine-8".into();
        // what the watch holds after `Crashed(7)` then `publish(8)`: the newer value, with the older end kept
        w.set_status(ready_for("engine-8"));
        w.serve_keeping_last(next, (7, Ended::Crashed { exit_code: Some(3), detail: None, run_dir: None }));
        instance_sync(&*w, &ready_for("engine-8")).await;
        assert_eq!(w.page().owner, Owner::Monitor { generation: 7 }, "Ready must leave the old takeover for the watch to finish");
        w.pause_the_memory_read();
        let w2 = w.clone();
        let task = tokio::spawn(async move { publish_sync(&*w2).await });
        w.reached.notified().await;
        // before N+1 replaces it, the page shows N ended with the crash the newer value carried
        let ended_page = w.page();
        assert_eq!(ended_page.state, "error", "the crash was lost to the newer publish");
        assert_eq!(ended_page.owner, Owner::Monitor { generation: 7 });
        assert_eq!(ended_page.message.as_ref().and_then(|m| m.params.get("exit_code")).and_then(|v| v.as_str()), Some("3"));
        w.go.notify_one();
        task.await.unwrap();
        let i = w.page();
        assert_eq!(i.state, "running");
        assert_eq!(i.owner, Owner::Monitor { generation: 8 });
        assert!(w.logs.lock().unwrap().iter().any(|l| l.contains("exit code 3")), "the crash log lost the exit code");
    }
}
