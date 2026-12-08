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
    let (info, st) = {
        let slot = app.slot.lock().await;
        match &*slot {
            Slot::Host(h) => (h.running(), h.metrics.model_status()),
            _ => return,
        }
    };
    let Some(info) = info else { return };
    if !shows_someone_elses_load(&app.instance.lock().unwrap()) {
        return;
    }
    let i = instance_from_host(app, &info, &st).await;
    app.log(handle, "info", "engines", if i.origin == "auto" { format!("A request triggered an automatic load: {}", i.name) } else { format!("The model {} was loaded from another device", i.name) });
    *app.instance.lock().unwrap() = i;
    app.emit_instance(handle);
}

/// True when the instance the UI shows is one the UI did not start itself: nothing, or a load that began elsewhere and
/// was shown as `starting`/`external` before its origin was known. A start or stop of the UI's own keeps its state.
fn shows_someone_elses_load(i: &Instance) -> bool {
    i.state == "stopped" || (i.state == "starting" && i.origin == "external")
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
    instance_from_parts(info, repo, file, name, port, pid, st.ctx_max, ram_mb)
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
}
