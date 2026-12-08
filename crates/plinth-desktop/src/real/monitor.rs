//! The performance monitor (release plan item 8): live samples, the model state and the request history of
//! `plinth-engines`' `MetricsService`, forwarded to the webview.
//!
//! Events (`metrics://sample`, `metrics://request`, `metrics://state`) carry the service's own serde types. Samples are
//! only forwarded while the window is shown and not minimised, so a hidden Plinth costs the webview nothing; the page
//! asks `metrics_snapshot` for the last 15 minutes when it comes back. History queries read the JSONL files of the library.

use super::state::{now_ms, App, Instance, Slot};
use plinth_core::msg::{Code, Coded};
use plinth_engines::host::{LoadOrigin, RunInfo};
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
/// published it (the native-API probe comes first), so a load that began elsewhere has no origin until this changes.
pub fn spawn_pump(
    app: Arc<App>,
    handle: AppHandle,
    mut rx: tokio::sync::broadcast::Receiver<MetricsEvent>,
    mut running: tokio::sync::watch::Receiver<Option<RunInfo>>,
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
                            sync_instance(&app, &handle, st).await;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                },
                changed = running.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    sync_published(&app, &handle).await;
                }
            }
        }
    });
}

/// A model loaded or stopped by something other than the UI must show on the workspace too: another device through the
/// management API, or the gateway itself loading it for a request (auto-load) and unloading it when it was idle. The UI's
/// own starts and stops go through `starting` and `stopping`, which this leaves alone.
async fn sync_instance(app: &Arc<App>, handle: &AppHandle, st: &metrics::ModelStatus) {
    let (cur, origin) = {
        let g = app.instance.lock().unwrap();
        (g.state, g.origin)
    };
    let next = match (st.state, cur) {
        (ModelState::Idle, "running") => Some(Instance::stopped()),
        // A load that began elsewhere: show it as starting, with the progress the metrics service reports.
        (ModelState::Loading, "stopped") => Some(Instance {
            state: "starting",
            name: st.alias.clone().unwrap_or_default(),
            engine: st.engine.map(|e| e.as_str().to_string()).unwrap_or_default(),
            origin: "external",
            message: Some(Coded::new(Code::InstExternalLoading)),
            ..Instance::stopped()
        }),
        // That load failed or timed out: nothing is running.
        (ModelState::Idle | ModelState::Error, "starting") if origin == "external" => Some(Instance::stopped()),
        (ModelState::Ready | ModelState::Generating, "stopped") => running_from_host(app, st).await,
        (ModelState::Ready | ModelState::Generating, "starting") if origin == "external" => running_from_host(app, st).await,
        _ => None,
    };
    if let Some(i) = next {
        if i.state == "running" {
            app.log(handle, "info", "engines", if i.origin == "auto" { format!("A request triggered an automatic load: {}", i.name) } else { format!("The model {} was loaded from another device", i.name) });
        }
        *app.instance.lock().unwrap() = i;
        app.emit_instance(handle);
    }
}

/// The instance the UI shows for a model somebody else loaded, from what the engine host knows about it.
async fn running_from_host(app: &Arc<App>, st: &metrics::ModelStatus) -> Option<Instance> {
    let info = match &*app.slot.lock().await {
        Slot::Host(h) => h.running(),
        _ => None,
    }?;
    Some(instance_from_host(app, &info, st).await)
}

/// The Host published the model it serves (another device through the management API, or the gateway's auto-load) after
/// the metrics service may already have reported it ready: take the instance, and the origin only the Host knows, from
/// the Host's own published state. A start or stop the UI itself is doing is left alone.
async fn sync_published(app: &Arc<App>, handle: &AppHandle) {
    publish_sync(&AppWorld { app, handle }).await;
}

/// The Host's published model and the metrics status, read together.
#[derive(Clone)]
struct HostView {
    running: Option<RunInfo>,
    status: metrics::ModelStatus,
}

/// What one published-model sync needs: the Host's publish, the instance the page shows, and the memory read that awaits
/// in the middle. The tests use a stand-in that pauses there and starts a model, the race the re-check closes.
trait PublishedWorld {
    async fn host(&self) -> Option<HostView>;
    async fn build_instance(&self, info: &RunInfo, status: &metrics::ModelStatus) -> Instance;
    fn instance(&self) -> Instance;
    fn set_instance(&self, i: Instance);
    fn log_running(&self, i: &Instance);
    fn log_ended(&self, i: &Instance);
}

struct AppWorld<'a> {
    app: &'a Arc<App>,
    handle: &'a AppHandle,
}

impl PublishedWorld for AppWorld<'_> {
    async fn host(&self) -> Option<HostView> {
        let slot = self.app.slot.lock().await;
        match &*slot {
            Slot::Host(h) => Some(HostView { running: h.running(), status: h.metrics.model_status() }),
            _ => None,
        }
    }

    async fn build_instance(&self, info: &RunInfo, status: &metrics::ModelStatus) -> Instance {
        instance_from_host(self.app, info, status).await
    }

    fn instance(&self) -> Instance {
        self.app.instance.lock().unwrap().clone()
    }

    fn set_instance(&self, i: Instance) {
        *self.app.instance.lock().unwrap() = i;
        self.app.emit_instance(self.handle);
    }

    fn log_running(&self, i: &Instance) {
        self.app.log(self.handle, "info", "engines", if i.origin == "auto" { format!("A request triggered an automatic load: {}", i.name) } else { format!("The model {} was loaded from another device", i.name) });
    }

    fn log_ended(&self, i: &Instance) {
        self.app.log(self.handle, "info", "engines", if i.state == "error" { format!("The model {} stopped: the engine exited.", i.name) } else { format!("The model {} stopped: it is no longer served.", i.name) });
    }
}

async fn publish_sync(w: &impl PublishedWorld) {
    let Some(view) = w.host().await else { return };
    // An instance the monitor took over ends when the Host no longer serves its generation (a crash clears the publish)
    // or serves a newer one. The desktop's own crash handler only ends the instances the UI started.
    let cur = w.instance();
    if let Some(ended) = end_of_takeover(&cur, view.running.as_ref(), &view.status) {
        if w.instance().taken_over == cur.taken_over {
            w.log_ended(&ended);
            w.set_instance(ended);
        }
    }
    // Take the model the Host publishes now, unless the UI is starting or stopping one.
    let Some(info) = view.running else { return };
    if !shows_someone_elses_load(&w.instance()) {
        return;
    }
    let i = w.build_instance(&info, &view.status).await;
    // After the memory read: a start or stop begun meanwhile, or another published generation, wins over this take-over.
    let Some(now) = w.host().await else { return };
    if now.running.as_ref().map(|r| r.generation) != Some(info.generation) {
        return;
    }
    if !shows_someone_elses_load(&w.instance()) {
        return;
    }
    w.log_running(&i);
    w.set_instance(i);
}

/// True when the instance the UI shows is one the UI did not start itself: nothing, or a load that began elsewhere and
/// was shown as `starting`/`external` before its origin was known. A start or stop of the UI's own keeps its state.
fn shows_someone_elses_load(i: &Instance) -> bool {
    i.state == "stopped" || (i.state == "starting" && i.origin == "external")
}

/// The ended instance when the page shows a model the monitor took over for generation `gen` and the Host does not serve
/// it any more: `published` is `None` (the publish was cleared by a crash or a stop) or another generation. `None` while
/// the Host still serves that generation, or when the page shows something the UI started.
fn end_of_takeover(cur: &Instance, published: Option<&RunInfo>, status: &metrics::ModelStatus) -> Option<Instance> {
    let gen = cur.taken_over?;
    match published {
        Some(r) if r.generation == gen => None,
        // A newer model replaced this one: the old one is simply gone, nothing crashed.
        Some(_) => Some(Instance::stopped()),
        None => Some(ended_instance(cur, status)),
    }
}

/// The instance the page shows after a taken-over model went away: the crash the metrics service recorded, shown the way
/// the desktop shows a crash of its own start, or stopped when nothing was recorded.
fn ended_instance(cur: &Instance, status: &metrics::ModelStatus) -> Instance {
    if status.state != ModelState::Error {
        return Instance::stopped();
    }
    let mut i = cur.clone();
    i.state = "error";
    i.taken_over = None;
    i.pid = 0;
    i.message = Some(Coded::new(Code::EngineCrashed).with("exit_code", exit_code_of(status)));
    i
}

/// The exit code in the metrics service's crash sentence (`the engine exited (exit code 3)`), else `?`.
fn exit_code_of(status: &metrics::ModelStatus) -> String {
    status
        .error
        .as_deref()
        .and_then(|e| e.rsplit_once("exit code "))
        .map(|(_, rest)| rest.trim_end_matches(')').trim().to_string())
        .filter(|c| !c.is_empty() && c.chars().all(|ch| ch.is_ascii_digit()))
        .unwrap_or_else(|| "?".into())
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
    // This instance is the monitor's: the Host's publish going away (or a newer publish) ends it.
    i.taken_over = Some(info.generation);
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
        port,
        pid,
        ram_mb,
        ctx: info.options.context.or(ctx_max).unwrap_or(0),
        started_ms: now_ms(),
        alias: info.alias.clone(),
        origin: if auto { "auto" } else { "manual" },
        message: Some(Coded::new(if auto { Code::InstAutoRunning } else { Code::InstRemoteRunning })),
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
            options: plinth_engines::LaunchOptions { context: Some(4096), ..Default::default() },
            preset: plinth_engines::PresetId::Balanced,
            hardware: plinth_engines::HardwareFacts::default(),
            origin: LoadOrigin::Auto,
            port: 17870,
            alias: "Qwen3-0.6B-Q8_0".into(),
            ready_ms: 0,
            generation: 7,
        }
    }

    /// The window the metrics events cannot close: `Ready` is reported before the Host publishes (the native-API probe
    /// comes first), so the origin is only known when `running_watch` changes, and it must reach the instance unchanged.
    #[test]
    fn a_published_auto_load_is_shown_as_an_auto_load() {
        let i = instance_from_parts(&auto_run(), "Qwen/Qwen3-0.6B-GGUF".into(), "Qwen3-0.6B-Q8_0.gguf".into(), "Qwen3-0.6B-GGUF".into(), 17870, 4242, Some(8192), 87);
        assert_eq!(i.state, "running");
        // both badges (workspace and monitor) are drawn from exactly this value
        assert_eq!(i.origin, "auto");
        assert_eq!(i.message.as_ref().map(|m| m.code), Some(Code::InstAutoRunning));
        assert_eq!(i.ctx, 4096, "the options' context wins over the engine's maximum");
        assert_eq!(i.ram_mb, 87);
        assert_eq!(i.pid, 4242);
        assert_eq!(i.alias, "Qwen3-0.6B-Q8_0");
    }

    #[test]
    fn a_published_manual_load_keeps_the_manual_origin() {
        let mut info = auto_run();
        info.origin = LoadOrigin::Manual;
        let i = instance_from_parts(&info, "repo".into(), "f.gguf".into(), "repo".into(), 17870, 1, None, 0);
        assert_eq!(i.origin, "manual");
        assert_eq!(i.message.as_ref().map(|m| m.code), Some(Code::InstRemoteRunning));
        assert_eq!(i.ctx, 4096);
    }

    #[test]
    fn the_published_model_replaces_only_a_load_the_ui_did_not_start() {
        assert!(shows_someone_elses_load(&Instance::stopped()), "a load the UI has not shown yet");
        assert!(shows_someone_elses_load(&Instance { state: "starting", origin: "external", ..Instance::stopped() }), "the metrics events showed it starting before the publish");
        assert!(!shows_someone_elses_load(&Instance { state: "starting", origin: "manual", ..Instance::stopped() }), "the UI's own start");
        assert!(!shows_someone_elses_load(&Instance { state: "running", origin: "manual", ..Instance::stopped() }));
        assert!(!shows_someone_elses_load(&Instance { state: "stopping", origin: "manual", ..Instance::stopped() }));
    }

    fn ready() -> metrics::ModelStatus {
        metrics::ModelStatus { state: ModelState::Ready, ..Default::default() }
    }

    fn idle() -> metrics::ModelStatus {
        metrics::ModelStatus { state: ModelState::Idle, ..Default::default() }
    }

    fn error_status(error: &str) -> metrics::ModelStatus {
        metrics::ModelStatus { state: ModelState::Error, error: Some(error.into()), ..Default::default() }
    }

    fn taken_over(generation: u64) -> Instance {
        Instance { state: "running", origin: "auto", taken_over: Some(generation), ..Instance::stopped() }
    }

    /// The end rule: only the instance the monitor wrote is ended, and only when the Host no longer serves its generation.
    /// A generation the page shows but the Host has replaced ends as stopped (nothing crashed); a cleared publish ends as
    /// the metrics service's crash when it recorded one, else stopped.
    #[test]
    fn only_a_taken_over_instance_ends_and_only_when_its_generation_is_gone() {
        let cur = taken_over(7);
        assert!(end_of_takeover(&cur, Some(&auto_run()), &ready()).is_none(), "the generation the Host still serves is left alone");
        let mut newer = auto_run();
        newer.generation = 8;
        let ended = end_of_takeover(&cur, Some(&newer), &ready()).expect("a newer publish ends the old instance");
        assert_eq!(ended.state, "stopped");
        assert_eq!(ended.taken_over, None);
        let ended = end_of_takeover(&cur, None, &error_status("the engine exited (exit code 9)")).expect("a cleared publish ends it");
        assert_eq!(ended.state, "error");
        assert_eq!(ended.message.as_ref().map(|m| m.code), Some(Code::EngineCrashed));
        assert_eq!(ended.message.as_ref().and_then(|m| m.params.get("exit_code")).and_then(|v| v.as_str()), Some("9"));
        assert!(end_of_takeover(&Instance::stopped(), None, &ready()).is_none(), "nothing was taken over");
        assert!(end_of_takeover(&Instance { state: "starting", origin: "manual", ..Instance::stopped() }, None, &ready()).is_none(), "the UI's own start is left to its crash handler");
        assert_eq!(ended_instance(&taken_over(7), &idle()).state, "stopped", "no recorded crash means stopped");
    }

    /// A stand-in for the app: it holds the Host's publish and the page's instance, and can pause inside the memory read
    /// so a test can start or stop something while the sync is waiting.
    struct FakeWorld {
        host: std::sync::Mutex<Option<HostView>>,
        instance: std::sync::Mutex<Instance>,
        pause: std::sync::atomic::AtomicBool,
        reached: tokio::sync::Notify,
        go: tokio::sync::Notify,
    }

    impl FakeWorld {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                host: std::sync::Mutex::new(None),
                instance: std::sync::Mutex::new(Instance::stopped()),
                pause: std::sync::atomic::AtomicBool::new(false),
                reached: tokio::sync::Notify::new(),
                go: tokio::sync::Notify::new(),
            })
        }

        fn publish(&self, running: Option<RunInfo>, status: metrics::ModelStatus) {
            *self.host.lock().unwrap() = Some(HostView { running, status });
        }

        fn pause_the_memory_read(&self) {
            self.pause.store(true, std::sync::atomic::Ordering::SeqCst);
        }

        fn set(&self, i: Instance) {
            *self.instance.lock().unwrap() = i;
        }
    }

    impl PublishedWorld for FakeWorld {
        async fn host(&self) -> Option<HostView> {
            self.host.lock().unwrap().clone()
        }

        async fn build_instance(&self, info: &RunInfo, _status: &metrics::ModelStatus) -> Instance {
            if self.pause.load(std::sync::atomic::Ordering::SeqCst) {
                self.reached.notify_one();
                self.go.notified().await;
            }
            let mut i = instance_from_parts(info, "repo/x".into(), "f.gguf".into(), "x".into(), 17870, 4242, None, 10);
            i.taken_over = Some(info.generation);
            i
        }

        fn instance(&self) -> Instance {
            self.instance.lock().unwrap().clone()
        }

        fn set_instance(&self, i: Instance) {
            self.set(i);
        }

        fn log_running(&self, _i: &Instance) {}
        fn log_ended(&self, _i: &Instance) {}
    }

    /// (a) A taken-over auto-load that crashes leaves running: the Host clears the publish and the metrics service records
    /// the exit, so the page shows the crash instead of a model that is still running (the desktop's own crash handler never
    /// saw this instance: it only knows the run directories of the UI's starts).
    #[tokio::test]
    async fn a_taken_over_auto_load_ends_when_the_engine_crashes() {
        let w = FakeWorld::new();
        w.publish(Some(auto_run()), ready());
        publish_sync(&*w).await;
        let i = w.instance();
        assert_eq!(i.state, "running");
        assert_eq!(i.origin, "auto");
        assert_eq!(i.taken_over, Some(7));
        w.publish(None, error_status("the engine exited (exit code 3)"));
        publish_sync(&*w).await;
        let i = w.instance();
        assert_eq!(i.state, "error", "the crashed auto-load must not stay running");
        assert_eq!(i.taken_over, None);
        assert_eq!(i.origin, "auto");
        assert_eq!(i.pid, 0);
        assert_eq!(i.message.as_ref().map(|m| m.code), Some(Code::EngineCrashed));
        assert_eq!(i.message.as_ref().and_then(|m| m.params.get("exit_code")).and_then(|v| v.as_str()), Some("3"));
    }

    /// (a, without a recorded crash) An idle unload of a taken-over auto-load ends as stopped: no error is invented.
    #[tokio::test]
    async fn a_taken_over_auto_load_ends_stopped_when_the_publish_is_cleared_without_an_error() {
        let w = FakeWorld::new();
        w.publish(Some(auto_run()), ready());
        publish_sync(&*w).await;
        w.publish(None, idle());
        publish_sync(&*w).await;
        assert_eq!(w.instance().state, "stopped");
        assert_eq!(w.instance().taken_over, None);
    }

    /// (b) The memory read awaits; a person starts a model meanwhile. After the await the manual state must win.
    #[tokio::test]
    async fn a_manual_start_during_the_memory_read_is_not_overwritten() {
        let w = FakeWorld::new();
        w.publish(Some(auto_run()), ready());
        w.pause_the_memory_read();
        let w2 = w.clone();
        let task = tokio::spawn(async move { publish_sync(&*w2).await });
        w.reached.notified().await;
        w.set(Instance { state: "starting", origin: "manual", ..Instance::stopped() });
        w.go.notify_one();
        task.await.unwrap();
        let i = w.instance();
        assert_eq!(i.state, "starting", "the takeover overwrote a start that began meanwhile");
        assert_eq!(i.origin, "manual");
        assert_eq!(i.taken_over, None);
    }

    /// (b) The Host publishes another generation while the sync is paused in the memory read: the newer generation wins.
    #[tokio::test]
    async fn a_sync_paused_for_an_older_generation_does_not_replace_a_newer_publish() {
        let w = FakeWorld::new();
        w.publish(Some(auto_run()), ready());
        w.pause_the_memory_read();
        let w2 = w.clone();
        let task = tokio::spawn(async move { publish_sync(&*w2).await });
        w.reached.notified().await;
        let mut newer = auto_run();
        newer.generation = 8;
        newer.alias = "second".into();
        w.publish(Some(newer), ready());
        w.go.notify_one();
        task.await.unwrap();
        assert_eq!(w.instance().state, "stopped", "the paused sync for generation 7 took over over a newer publish");
    }

    /// (c) A newer publish replaces the instance the monitor took over; the old generation cannot end the new one, and the
    /// new generation's own end ends exactly it once.
    #[tokio::test]
    async fn a_new_publish_replaces_the_old_takeover_and_only_its_own_end_ends_it() {
        let w = FakeWorld::new();
        w.publish(Some(auto_run()), ready());
        publish_sync(&*w).await;
        assert_eq!(w.instance().taken_over, Some(7));
        let mut newer = auto_run();
        newer.generation = 8;
        newer.alias = "second".into();
        w.publish(Some(newer), ready());
        publish_sync(&*w).await;
        let i = w.instance();
        assert_eq!(i.taken_over, Some(8));
        assert_eq!(i.alias, "second");
        assert_eq!(i.state, "running");
        w.publish(None, idle());
        publish_sync(&*w).await;
        assert_eq!(w.instance().state, "stopped");
        publish_sync(&*w).await;
        assert_eq!(w.instance().state, "stopped");
    }
}
