//! Mock task runners: prepare (check, download, convert, launch), instance start/stop, chat streaming.

use crate::{
    catalog,
    mock::{coded, m, mp, now_ms, Instance, LibEntry, LibFile, Mock, Plan, TaskCtl},
};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::sync::{atomic::Ordering, Arc};
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::time::sleep;

fn ev(app: &AppHandle, task: &str, step: &str, state: &str, extra: Value) {
    let mut p = json!({ "task_id": task, "kind": "prepare", "step": step, "state": state, "ts_ms": now_ms() });
    if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
        for (k, v) in e {
            o.insert(k.clone(), v.clone());
        }
    }
    // The demo backend's `task_active` answer is kept here, from the same events the page gets (issue #130): a reloaded
    // page asks for the run again instead of losing it.
    if let Some(m) = app.try_state::<Arc<Mock>>() {
        let done = extra["finished"] == json!(true) || state == "error" || state == "cancelled";
        let mut g = m.inner.lock().unwrap();
        if done {
            g.runs.remove(task);
        } else if let Some(run) = g.runs.get_mut(task) {
            run["steps"][step] = p.clone();
        }
    }
    let _ = app.emit("task://progress", p);
}

/// The error event: the code and parameters of `c`, and the buttons (label key, action).
fn err_payload(c: &Value, next: &[(&str, &str)]) -> Value {
    json!({ "error": { "code": c["code"], "params": c["params"], "next": next.iter().map(|(k, a)| json!({ "key": k, "action": a })).collect::<Vec<_>>() }, "message": c })
}

pub async fn run_prepare(app: AppHandle, mock: Arc<Mock>, task: String, plan: Plan, mode: String, ctl: Arc<TaskCtl>) {
    let j = &plan.json;
    let engine = plan.engine.clone();
    let name = plan.repo.rsplit('/').next().unwrap_or(&plan.repo).to_string();
    mock.log(&app, "info", "prepare", format!("Preparing {} with {} (task {})", plan.repo, engine, task));

    // 1. check
    ev(&app, &task, "check", "running", json!({ "message": m(Code::PrepChecking) }));
    sleep(Duration::from_millis(900)).await;
    if j["ok"] != json!(true) {
        let why = j["problems"].as_array().and_then(|a| a.first()).cloned().unwrap_or_else(|| mp(Code::PlanDiskLow, &[("drive", json!("D")), ("free", json!(0)), ("needed", json!(0))]));
        mock.log(&app, "error", "prepare", "The check did not pass: not enough free space");
        ev(&app, &task, "check", "error", err_payload(&why, &[("act.choose_location", "choose_location"), ("act.choose_smaller", "choose_file")]));
        return;
    }
    ev(&app, &task, "check", "done", json!({ "message": m(Code::PrepCheckDone) }));

    // 2. download or reuse. The phases below are the ones the real downloader reports (issue #228): connecting to the
    // source, the engine build, transferring, a mirror switch, verifying, done.
    let mut endpoint = "hf-mirror.com".to_string();
    ev(&app, &task, "download", "running", json!({ "phase": "connecting", "message": m(Code::PrepDownloadPreparing), "endpoint": endpoint, "source": "huggingface", "pct": 0.0 }));
    sleep(Duration::from_millis(120)).await;
    let downloads = j["downloads"].as_array().cloned().unwrap_or_default();
    let reuse_gb = j["reuse_gb"].as_f64().unwrap_or(0.0);
    if reuse_gb > 0.0 {
        mock.log(&app, "info", "prepare", format!("Reusing existing files ({:.2} GB); the SHA-256 matches, so nothing is downloaded", reuse_gb));
    }
    // engine build first
    if j["engine_install"]["needed"] == json!(true) {
        let label = j["engine_install"]["label"].as_str().unwrap_or("engine").to_string();
        for i in 0..=8 {
            if ctl.cancelled.load(Ordering::SeqCst) {
                ev(&app, &task, "download", "cancelled", json!({ "message": m(Code::PrepCancelled) }));
                return;
            }
            ev(&app, &task, "download", "running", json!({ "phase": "engine", "message": mp(Code::PrepInstallingEngine, &[("detail", json!(label))]), "file": label, "pct": i as f64 / 8.0 * 0.05, "endpoint": endpoint }));
            sleep(Duration::from_millis(140)).await;
        }
        mock.inner.lock().unwrap().engines_installed.insert(engine.clone());
        mock.log(&app, "info", "engines", format!("Installed {label}"));
    }
    let total: f64 = downloads.iter().filter(|d| d["reuse"] != json!(true)).map(|d| d["size_gb"].as_f64().unwrap_or(0.0) * 1e9).sum();
    if total > 0.0 {
        let secs = (total / 1e9 * 0.7).clamp(5.0, 12.0);
        let ticks = (secs / 0.15) as u32;
        let step = total / ticks as f64;
        let mut done = 0.0f64;
        let fail = mock.fail_mode();
        let mut switched = false;
        let mut was_paused = false;
        for t in 0..ticks {
            while ctl.paused.load(Ordering::SeqCst) && !ctl.cancelled.load(Ordering::SeqCst) {
                if !was_paused {
                    was_paused = true;
                    ev(&app, &task, "download", "paused", json!({ "phase": "paused", "message": m(Code::PrepPaused), "bytes_done": done, "bytes_total": total, "pct": done / total, "endpoint": endpoint }));
                }
                sleep(Duration::from_millis(120)).await;
            }
            was_paused = false;
            if ctl.cancelled.load(Ordering::SeqCst) {
                mock.log(&app, "warn", "prepare", "Download cancelled; the .part file is kept so it can resume");
                ev(&app, &task, "download", "cancelled", json!({ "message": m(Code::PrepCancelled), "bytes_done": done, "bytes_total": total }));
                return;
            }
            if t == ticks * 35 / 100 && fail == "download" && mock.fail_once("download") {
                mock.log(&app, "warn", "prepare", "hf-mirror.com dropped; switching to huggingface.co and resuming");
                // The note the runtime sends on a switch: the endpoint that failed, why, and the one being tried next.
                ev(&app, &task, "download", "running", json!({ "phase": "retrying", "retry": { "from": "hf-mirror.com", "to": "huggingface.co", "reason": "timeout" }, "bytes_done": done, "bytes_total": total, "pct": done / total, "endpoint": endpoint, "file": "" }));
                endpoint = "huggingface.co".into();
                switched = true;
                sleep(Duration::from_millis(400)).await;
            }
            if t == ticks * 35 / 100 && fail == "download_all" && mock.fail_once("download_all") {
                mock.log(&app, "error", "prepare", "Neither hf-mirror.com nor huggingface.co could be reached; the download stopped and can resume");
                ev(&app, &task, "download", "error", err_payload(&mp(Code::AllEndpointsFailed, &[("attempts", json!(2)), ("last", json!("hf-mirror.com, huggingface.co"))]), &[("act.retry", "retry"), ("act.open_network", "open_settings")]));
                return;
            }
            done += step;
            let rate = step / 0.15;
            let eta = ((total - done) / rate).max(0.0);
            let idx = ((done / total) * downloads.iter().filter(|d| d["reuse"] != json!(true)).count() as f64).floor() as usize;
            let file = downloads.iter().filter(|d| d["reuse"] != json!(true)).nth(idx.min(downloads.len().saturating_sub(1))).and_then(|d| d["name"].as_str()).unwrap_or("").to_string();
            ev(&app, &task, "download", "running", json!({ "phase": "downloading", "bytes_done": done, "bytes_total": total, "pct": done / total, "rate_bps": rate, "eta_s": eta, "endpoint": endpoint, "switched": switched, "file": file, "message": mp(Code::PrepDownloading, &[("file", json!(file))]) }));
            sleep(Duration::from_millis(150)).await;
        }
        // The transfer is over, the fingerprint is checked before anything is stored.
        for _ in 0..2 {
            ev(&app, &task, "download", "running", json!({ "phase": "verifying", "bytes_done": total, "bytes_total": total, "pct": 1.0, "endpoint": endpoint, "message": mp(Code::PrepVerifyingFile, &[("file", json!(downloads.last().and_then(|d| d["name"].as_str()).unwrap_or("")))]) }));
            sleep(Duration::from_millis(150)).await;
        }
        mock.log(&app, "info", "prepare", format!("Downloaded {:.2} GB; the SHA-256 check passed", total / 1e9));
    }
    ev(&app, &task, "download", "done", json!({ "message": if total > 0.0 { m(Code::PrepDone) } else { m(Code::PrepAllReused) }, "pct": 1.0 }));

    // 3. convert (only engines that need a derived pack)
    if j["needs_convert"] == json!(true) {
        for i in 0..=20 {
            if ctl.cancelled.load(Ordering::SeqCst) {
                ev(&app, &task, "convert", "cancelled", json!({ "message": m(Code::PrepCancelled) }));
                return;
            }
            ev(&app, &task, "convert", "running", json!({ "pct": i as f64 / 20.0, "message": m(Code::QengConvertPreparing) }));
            sleep(Duration::from_millis(150)).await;
        }
        ev(&app, &task, "convert", "done", json!({ "message": m(Code::QengConvertDone) }));
    } else {
        ev(&app, &task, "convert", "skipped", json!({ "message": m(Code::PrepNoConvert) }));
    }

    // register in the library
    let card = catalog::card_for(&plan.repo, mock.hw());
    let (files, size_gb) = match &card {
        Some(c) => {
            let f = c.files.iter().find(|f| f.name == plan.file).or(c.files.first());
            match f {
                Some(f) => (vec![LibFile { id: format!("{}/main/{}", plan.repo, f.name), name: f.name.clone(), size_gb: f.size_gb, hash_state: "ok", kind: "model" }], f.size_gb),
                None => (vec![], 0.0),
            }
        }
        None => (vec![], 0.0),
    };
    {
        let mut g = mock.inner.lock().unwrap();
        if !g.library.iter().any(|l| l.repo == plan.repo && l.files.iter().any(|f| files.iter().any(|x| x.name == f.name))) {
            let id = format!("lib-{}", g.library.len() + 1);
            let path = format!("{}\\models\\{}", plan.library_root, plan.repo.replace('/', "\\"));
            g.library.push(LibEntry { id, repo: plan.repo.clone(), name: name.clone(), revision: String::new(), source: "download", path, files, size_gb, added_ms: now_ms() });
        }
    }

    // 4. launch
    if mode == "prepare_and_start" {
        ev(&app, &task, "launch", "running", json!({ "message": mp(Code::PrepStarting, &[("name", json!(name))]) }));
        match start_instance(&app, &mock, &plan.repo, &plan.file, &engine, Value::Null).await {
            Ok(()) => ev(&app, &task, "launch", "done", json!({ "message": m(Code::PrepReady), "finished": true })),
            Err(e) => ev(&app, &task, "launch", "error", err_payload(&e.to_json(), &[("act.try_again", "retry_launch"), ("act.open_logs", "open_logs")])),
        }
    } else {
        ev(&app, &task, "launch", "ready", json!({ "message": m(Code::PrepReadyAnytime), "finished": true }));
    }
}

pub async fn start_instance(app: &AppHandle, mock: &Arc<Mock>, repo: &str, file: &str, engine: &str, preset: Value) -> Result<(), Coded> {
    let was_running = mock.inner.lock().unwrap().instance.state == "running";
    if was_running {
        stop_instance(app, mock).await;
    }
    let card = catalog::card_for(repo, mock.hw());
    let verdict = card.as_ref().and_then(|c| c.files.iter().find(|f| f.name == file).or(c.files.get(c.recommended)).map(|f| f.verdict.clone()));
    let name = repo.rsplit('/').next().unwrap_or(repo).to_string();
    let port: u16 = if engine == "llama_cpp" { 18081 } else { 18082 };
    {
        let mut g = mock.inner.lock().unwrap();
        g.instance = Instance { state: "starting", repo: repo.into(), name: name.clone(), file: file.into(), engine: engine.into(), port, pid: 0, vram_mb: 0, ram_mb: 0, ctx: 0, started_ms: 0, tok_s_hint: 0.0, message: m(Code::InstLoading) };
    }
    mock.emit_instance(app);
    let ctx = preset["ctx"].as_u64().map(|c| c as u32).or(verdict.as_ref().map(|v| v.ctx)).unwrap_or(8192);
    let ngl = match &verdict { Some(v) if v.cpu_moe => " --cpu-moe".to_string(), Some(v) if v.gpu_layers.is_some() => format!(" -ngl {}", v.gpu_layers.unwrap()), _ => " -ngl 99".to_string() };
    mock.log(app, "info", "engines", format!("Starting {}.exe -m {} -c {}{} --host 127.0.0.1 --port {}", if engine == "llama_cpp" { "llama-server" } else { engine }, file, ctx, ngl, port));
    sleep(Duration::from_millis(1800)).await;
    if mock.fail_mode() == "start" && mock.fail_once("start") {
        let c = coded(Code::StartPortInUse, &[("detail", json!(format!("port {port}")))]);
        {
            let mut g = mock.inner.lock().unwrap();
            g.instance.state = "error";
            g.instance.message = c.to_json();
        }
        mock.log(app, "error", "engines", format!("Port {port} is in use by another program, so the engine could not start"));
        mock.emit_instance(app);
        return Err(c);
    }
    {
        let mut g = mock.inner.lock().unwrap();
        g.seq += 1;
        let seq = g.seq;
        let i = &mut g.instance;
        i.state = "running";
        i.pid = 18400 + seq as u32;
        i.vram_mb = verdict.as_ref().map(|v| (v.vram_gb * 1024.0) as u32).unwrap_or(6000);
        i.ram_mb = verdict.as_ref().map(|v| (v.ram_gb * 1024.0) as u32).unwrap_or(2000);
        i.ctx = ctx;
        i.started_ms = now_ms();
        i.tok_s_hint = match verdict.as_ref().map(|v| v.level) { Some("slow") => 11.0, _ => 44.0 };
        i.message = m(Code::InstRunning);
    }
    mock.log(app, "info", "engines", format!("{name} is ready at http://127.0.0.1:17870/v1"));
    mock.emit_instance(app);
    Ok(())
}

pub async fn stop_instance(app: &AppHandle, mock: &Arc<Mock>) {
    {
        let mut g = mock.inner.lock().unwrap();
        if g.instance.state == "stopped" {
            return;
        }
        g.instance.state = "stopping";
        g.instance.message = m(Code::InstStopping);
    }
    mock.emit_instance(app);
    sleep(Duration::from_millis(700)).await;
    mock.inner.lock().unwrap().instance = Instance::stopped();
    mock.log(app, "info", "engines", "The instance stopped");
    mock.emit_instance(app);
}

pub fn reply_text(model: &str, prompt: &str) -> String {
    let p: String = prompt.chars().take(40).collect();
    crate::i18n::tr("demo.reply", &[("model", json!(model)), ("prompt", json!(p))])
}

pub async fn run_chat(app: AppHandle, mock: Arc<Mock>, id: String, prompt: String) {
    let (inst, ok) = {
        let g = mock.inner.lock().unwrap();
        (g.instance.clone(), g.instance.state == "running")
    };
    if !ok {
        let _ = app.emit("chat://delta", json!({ "id": id, "delta": "", "done": true, "error": err_payload(&m(Code::NoModelRunning), &[("act.go_launch", "open_workspace")])["error"] }));
        return;
    }
    let text = reply_text(&inst.name, &prompt);
    let chars: Vec<char> = text.chars().collect();
    let start = std::time::Instant::now();
    let mut tokens = 0u32;
    let per = (1000.0 / inst.tok_s_hint.max(1.0)) as u64;
    // the command returns the stream id first; without this the first words arrive before the UI knows the id and are dropped
    sleep(Duration::from_millis(120)).await;
    for chunk in chars.chunks(3) {
        if mock.inner.lock().unwrap().chat_cancel.remove(&id) {
            let _ = app.emit("chat://delta", json!({ "id": id, "delta": "", "done": true, "cancelled": true, "tokens": tokens }));
            return;
        }
        tokens += 2;
        let el = start.elapsed().as_millis() as u64;
        let _ = app.emit("chat://delta", json!({ "id": id, "delta": chunk.iter().collect::<String>(), "done": false, "tokens": tokens, "tok_s": tokens as f64 / (el.max(1) as f64 / 1000.0), "vram_mb": inst.vram_mb, "elapsed_ms": el }));
        sleep(Duration::from_millis(per * 2)).await;
    }
    let el = start.elapsed().as_millis() as u64;
    let _ = app.emit("chat://delta", json!({ "id": id, "delta": "", "done": true, "tokens": tokens, "tok_s": tokens as f64 / (el.max(1) as f64 / 1000.0), "vram_mb": inst.vram_mb, "elapsed_ms": el }));
    mock.inner.lock().unwrap().requests += 1;
}

