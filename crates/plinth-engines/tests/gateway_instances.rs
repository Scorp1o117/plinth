//! The multi-backend gateway (`docs/instances-v1.md` sections 3–5): routing by `model` and by
//! `/i/<alias>/` path through the registry, `/v1/models` from the one routing map, the
//! per-instance queue over HTTP, and the access log's `alias`/`route`.
//!
//! Two fake engines (distinct chat texts) run through the registry; the gateway must send each
//! request to the instance that declares it. No GPU, no model.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef, Prepared};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::instances::registry::InstanceStart;
use plinth_engines::instances::{
    EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams, ModelRef as InstanceModelRef,
    QueueParams,
};
use plinth_engines::library::Library;
use plinth_engines::port::PortRegistry;
use plinth_engines::types::{LaunchOptions, Preset, PresetId};

fn helper() -> PathBuf {
    if let Some(path) = std::env::var_os("PLINTH_FAKE_ENGINE") {
        return PathBuf::from(path);
    }
    option_env!("CARGO_BIN_EXE_plinth_fake_engine")
        .map(PathBuf::from)
        .unwrap_or_else(plinth_engines::contract::fake::helper_executable)
}

fn hardware() -> HardwareFacts {
    HardwareFacts {
        gpus: Vec::new(),
        ram_total_bytes: 16 << 30,
        ram_free_bytes: Some(8 << 30),
    }
}

fn preset() -> Preset {
    Preset {
        id: PresetId::Balanced,
        label: "Balanced".into(),
        summary: "the test preset".into(),
    }
}

fn prepared_for(engine: &FakeEngine, dir: &Path, alias: &str) -> Prepared {
    let model_file = dir.join(format!("model-{alias}.gguf"));
    std::fs::write(&model_file, b"GGUF").expect("a tiny model file");
    let build: EngineBuild = engine
        .manifest()
        .resolve(dir)
        .expect("the fake helper resolves");
    Prepared {
        build,
        model: ModelRef {
            name: "contract-model".into(),
            format: ModelFormat::Gguf,
            files: vec![model_file.clone()],
            companions: Vec::new(),
            total_bytes: 4,
        },
        options: LaunchOptions {
            alias: Some(alias.to_string()),
            context: Some(512),
            tuning: plinth_engines::types::Tuning {
                devices: Some(Devices::Cpu),
                ..Default::default()
            },
            ..Default::default()
        },
        artifacts: BTreeMap::new(),
        fingerprint: "0".repeat(64),
    }
}

fn model_locks(dir: &Path, alias: &str) -> Vec<plinth_engines::runner::FileLock> {
    plinth_engines::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))])
        .expect("the model's start lock")
}

fn definition(alias: &str, model_alias: Option<&str>, queue: QueueParams) -> Instance {
    let mut d = Instance::new(
        alias,
        model_alias.map(str::to_string),
        EngineRef::no_build_selected(plinth_engines::types::EngineId::LlamaCpp),
        InstanceModelRef {
            sha256: None,
            library_id: "owner/repo/rev/model.gguf".into(),
            name: "model.gguf".into(),
            size_bytes: 4,
            shards: 1,
        },
        LaunchParams::default(),
    );
    d.queue = queue;
    d
}

fn engine_for(chat_text: &str) -> Arc<dyn Engine> {
    Arc::new(FakeEngine::with_config(
        helper(),
        FakeConfig {
            chat_text: chat_text.to_string(),
            ..FakeConfig::default()
        },
    ))
}

/// A fake engine whose SSE body outlives the moment it starts: a test can look at the gateway
/// while the response streams (section 5.1: the slot is held to the end of the body).
fn slow_streaming_engine(chat_text: &str) -> Arc<dyn Engine> {
    Arc::new(FakeEngine::with_config(
        helper(),
        FakeConfig {
            chat_text: chat_text.to_string(),
            streaming_chunks: 4,
            stream_delay_ms: 150,
            ..FakeConfig::default()
        },
    ))
}

struct Rig {
    base: String,
    reg: InstanceRegistry,
    log_path: PathBuf,
    dir: tempfile::TempDir,
}

/// The model file the definitions name (`owner/repo/rev/model.gguf`): section 1.3 resolves a
/// start's identity from it (the record carries no hash here, so the first start hashes it once).
fn library_model(lib: &Library) {
    let f = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, b"GGUF").unwrap();
}

async fn rig(defs: &[Instance], access_log: bool) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    library_model(&lib);
    let store = InstanceStore::new(&lib);
    for d in defs {
        store.put(d).expect("a valid definition");
    }
    let ports = Arc::new(PortRegistry::new());
    let reg = InstanceRegistry::new(store, ports);
    let log_path = dir.path().join("access.jsonl");
    let mut cfg = GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    };
    if access_log {
        cfg.access_log = Some(log_path.clone());
    }
    let gw = Gateway::start(cfg).await.unwrap();
    gw.set_registry(Some(reg.clone()));
    let base = format!("http://{}", gw.addr());
    let rig = Rig {
        base,
        reg,
        log_path,
        dir,
    };
    // The gateway is leaked for the test's lifetime (its accept loop holds the state); the
    // tempdir cleanup at test end removes the library while engines are stopped by the test.
    std::mem::forget(gw);
    rig
}

async fn start(rig: &Rig, engine: &Arc<dyn Engine>, prepared: &Prepared, alias: &str) {
    let hw = hardware();
    let preset = preset();
    let args = InstanceStart {
        engine: engine.clone(),
        prepared,
        preset: &preset,
        hw: &hw,
        locks: model_locks(rig.dir.path(), alias),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let out = rig.reg.start(alias, args).await.expect("the start publishes");
    assert!(out.published, "start {alias}: {:?}", out.error);
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .no_proxy()
        .build()
        .unwrap()
}

/// One chat request; returns the status, the JSON body and `Retry-After` when the answer has one.
async fn chat(c: &reqwest::Client, base: &str, path: &str, model: serde_json::Value) -> (u16, serde_json::Value, Option<String>) {
    let r = c
        .post(format!("{base}{path}"))
        .json(&serde_json::json!({"model": model, "messages": [{"role": "user", "content": "ping"}]}))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let retry = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
    let v: serde_json::Value = r.json().await.unwrap_or(serde_json::Value::Null);
    (status, v, retry)
}

fn content(v: &serde_json::Value) -> &str {
    v["choices"][0]["message"]["content"].as_str().unwrap_or("")
}

fn log_lines(path: &Path) -> Vec<serde_json::Value> {
    if !path.is_file() {
        return Vec::new();
    }
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

/// Waits until `f` holds, or fails the test with `what` (the queue's counters move in real time
/// under the gateway, so nothing is asserted on a bare `sleep`).
async fn wait_for_snapshot(queue: &plinth_engines::instances::InstanceQueue, what: &str, f: impl Fn(&plinth_engines::instances::QueueSnapshot) -> bool) -> plinth_engines::instances::QueueSnapshot {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let s = queue.snapshot();
        if f(&s) {
            return s;
        }
        assert!(std::time::Instant::now() < deadline, "{what}: {:?}", s);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn chat_uses_the_published_launch_context_without_desktop_metrics() {
    let q = QueueParams::default();
    let rig = rig(
        &[definition("default", None, q), definition("coder", None, q)],
        false,
    )
    .await;
    let engine = engine_for("test");
    let helper = FakeEngine::new(helper());
    let a = prepared_for(&helper, rig.dir.path(), "default");
    let mut b = prepared_for(&helper, rig.dir.path(), "coder");
    b.options.context = Some(1536);
    start(&rig, &engine, &a, "default").await;
    start(&rig, &engine, &b, "coder").await;
    let c = client();
    for (alias, limit) in [("default", Some(512)), ("coder", Some(1536)), ("coder", None)] {
        if limit.is_none() {
            b.options.context = None;
            start(&rig, &engine, &b, "coder").await;
        }
        let model = c.post(format!("{}/chat/session", rig.base))
            .header("origin", &rig.base).header("x-plinth-chat", "-")
            .json(&serde_json::json!({})).send().await.unwrap()
            .json::<serde_json::Value>().await.unwrap()["model"].clone();
        let _ = rig.reg.stop(alias).await;
        assert_eq!(model["id"], alias);
        // the display name is the engine's own row for this instance, matched by identity (`default`) or the
        // instance's own alias when the engine is not asked at all (`coder`) — never the first row of its list
        assert_eq!(model["name"], alias);
        assert_eq!(model["context"].as_u64(), limit);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_model_routes_to_the_instance_that_declares_it() {
    let q = QueueParams::default();
    let rig = rig(
        &[
            definition("default", Some("Qwen3-0.6B-Q8_0"), q),
            definition("coder", Some("coder-1.7B"), q),
        ],
        true,
    )
    .await;
    let ea = engine_for("answer from default");
    let ec = engine_for("answer from coder");
    let concrete_a = FakeEngine::new(helper());
    let concrete_c = FakeEngine::new(helper());
    let pa = prepared_for(&concrete_a, rig.dir.path(), "default");
    let pc = prepared_for(&concrete_c, rig.dir.path(), "coder");
    start(&rig, &ea, &pa, "default").await;
    start(&rig, &ec, &pc, "coder").await;

    let c = client();
    // By model_alias.
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("Qwen3-0.6B-Q8_0")).await;
    assert_eq!(s, 200);
    assert_eq!(content(&v), "answer from default", "{v}");
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("coder-1.7B")).await;
    assert_eq!(s, 200);
    assert_eq!(content(&v), "answer from coder", "{v}");
    // By alias, case-insensitive and trimmed.
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!(" CODER ")).await;
    assert_eq!(s, 200);
    assert_eq!(content(&v), "answer from coder", "{v}");

    // /v1/models lists only the map's ids, each routing where the listing says.
    let v: serde_json::Value = c.get(format!("{}/v1/models", rig.base)).send().await.unwrap().json().await.unwrap();
    let ids: Vec<&str> = v["data"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
    assert_eq!(ids, vec!["coder", "coder-1.7B", "default", "Qwen3-0.6B-Q8_0"], "{v}");
    for m in v["data"].as_array().unwrap() {
        assert_eq!(m["loaded"], serde_json::json!(true), "{m}");
        // engine_model is present (possibly "unknown") as display only: it equals an id here
        // only because the fake engine reports its own alias; the ids themselves come from the
        // map (asserted above), and routing ignores engine_model (design section 4.2).
        assert!(m.get("engine_model").is_some(), "{m}");
        assert!(m["instance"].as_str().is_some(), "{m}");
    }
    // Every listed id routes to the instance that declares it.
    for id in &ids {
        let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!(id)).await;
        assert_eq!(s, 200, "{id}");
        let expect = if *id == "default" || *id == "Qwen3-0.6B-Q8_0" { "answer from default" } else { "answer from coder" };
        assert_eq!(content(&v), expect, "{id}: {v}");
    }

    // Empty model → default; a missing model field too.
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("")).await;
    assert_eq!(s, 200);
    assert_eq!(content(&v), "answer from default", "{v}");
    let r = c
        .post(format!("{}/v1/chat/completions", rig.base))
        .json(&serde_json::json!({"messages": [{"role": "user", "content": "ping"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let v: serde_json::Value = r.json().await.unwrap();
    assert_eq!(content(&v), "answer from default", "{v}");

    // The path form wins even when the body names another instance.
    let (s, v, _) = chat(&c, &rig.base, "/i/coder/v1/chat/completions", serde_json::json!("default")).await;
    assert_eq!(s, 200);
    assert_eq!(content(&v), "answer from coder", "{v}");
    // Unknown path alias → 404 instance_unknown.
    let (s, v, _) = chat(&c, &rig.base, "/i/nope/v1/chat/completions", serde_json::json!("coder")).await;
    assert_eq!(s, 404);
    assert_eq!(v["error"]["code"], "instance_unknown", "{v}");

    // Section 3's own status routes: the alias's health and its ids.
    let v: serde_json::Value = c.get(format!("{}/i/coder/health", rig.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["alias"], "coder", "{v}");
    assert_eq!(v["state"], "running", "{v}");
    assert_eq!(v["model_alias"], "coder-1.7B", "{v}");
    let v: serde_json::Value = c.get(format!("{}/i/coder/v1/models", rig.base)).send().await.unwrap().json().await.unwrap();
    let ids: Vec<&str> = v["data"].as_array().unwrap().iter().filter_map(|m| m["id"].as_str()).collect();
    assert_eq!(ids, vec!["coder", "coder-1.7B"], "{v}");
    // Section 4.5: /health keeps `backend` (the default instance) and gains `instances`.
    let v: serde_json::Value = c.get(format!("{}/health", rig.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["backend"]["alias"], "default", "{v}");
    assert!(v["backend"]["port"].as_u64().is_some(), "{v}");
    let aliases: Vec<&str> = v["instances"].as_array().unwrap().iter().filter_map(|i| i["alias"].as_str()).collect();
    assert_eq!(aliases, vec!["coder", "default"], "{v}");

    // The access log carries alias and route for each decision.
    let lines = log_lines(&rig.log_path);
    let routed: Vec<&serde_json::Value> = lines.iter().filter(|l| l["path"].as_str().is_some_and(|p| p.contains("chat/completions"))).collect();
    assert!(routed.iter().any(|l| l["alias"] == "default" && l["route"] == "id"), "{lines:?}");
    assert!(routed.iter().any(|l| l["alias"] == "coder" && l["route"] == "id"), "{lines:?}");
    assert!(routed.iter().any(|l| l["alias"] == "default" && l["route"] == "default"), "{lines:?}");
    assert!(routed.iter().any(|l| l["alias"] == "coder" && l["route"] == "path"), "{lines:?}");

    let _ = rig.reg.stop("default").await;
    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_model_with_two_instances_is_404_with_the_list() {
    let q = QueueParams::default();
    let rig = rig(
        &[
            definition("default", Some("Qwen3-0.6B-Q8_0"), q),
            definition("coder", Some("coder-1.7B"), q),
        ],
        false,
    )
    .await;
    let ea = engine_for("answer from default");
    let ec = engine_for("answer from coder");
    let concrete = FakeEngine::new(helper());
    let pa = prepared_for(&concrete, rig.dir.path(), "default");
    let pc = prepared_for(&concrete, rig.dir.path(), "coder");
    start(&rig, &ea, &pa, "default").await;
    start(&rig, &ec, &pc, "coder").await;

    let c = client();
    // An explicit unknown name never falls back to default with two instances.
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("gpt-4o")).await;
    assert_eq!(s, 404);
    assert_eq!(v["error"]["code"], "model_not_found", "{v}");
    assert_eq!(v["error"]["params"]["id"], "gpt-4o", "{v}");
    let known = v["error"]["params"]["known"].as_array().cloned().unwrap_or_default();
    let known: Vec<&str> = known.iter().filter_map(|k| k.as_str()).collect();
    assert_eq!(known, vec!["coder", "coder-1.7B", "default", "Qwen3-0.6B-Q8_0"], "{v}");

    let _ = rig.reg.stop("default").await;
    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unknown_model_with_one_instance_uses_compat_and_logs_it() {
    let q = QueueParams::default();
    let rig = rig(&[definition("coder", Some("coder-1.7B"), q)], true).await;
    let ec = engine_for("answer from coder");
    let concrete = FakeEngine::new(helper());
    let pc = prepared_for(&concrete, rig.dir.path(), "coder");
    start(&rig, &ec, &pc, "coder").await;

    let c = client();
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("gpt-4o")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from coder", "{v}");

    let lines = log_lines(&rig.log_path);
    assert!(
        lines.iter().any(|l| l["alias"] == "coder" && l["route"] == "compat"),
        "{lines:?}"
    );

    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_a_while_b_serves_and_stopped_answers_instance_not_running() {
    let q = QueueParams::default();
    let rig = rig(
        &[
            definition("default", Some("Qwen3-0.6B-Q8_0"), q),
            definition("coder", Some("coder-1.7B"), q),
        ],
        false,
    )
    .await;
    let ea = engine_for("answer from default");
    let ec = engine_for("answer from coder");
    let concrete = FakeEngine::new(helper());
    let pa = prepared_for(&concrete, rig.dir.path(), "default");
    let pc = prepared_for(&concrete, rig.dir.path(), "coder");
    start(&rig, &ea, &pa, "default").await;
    start(&rig, &ec, &pc, "coder").await;

    let c = client();
    let (s, _, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("coder")).await;
    assert_eq!(s, 200);

    let _ = rig.reg.stop("default").await.expect("stop default");
    // B's next request still succeeds.
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("coder")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from coder", "{v}");
    // A stopped instance answers its state, never a stale port.
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("default")).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "instance_not_running", "{v}");

    let _ = rig.reg.stop("coder").await;
}

/// One instance stopped or crashed keeps its own name and its own error; the other instance
/// keeps its process, port and model-name route, and nothing falls back to it for the failed name.
#[tokio::test(flavor = "multi_thread")]
async fn stopping_or_failing_one_instance_keeps_the_other_serving_its_own_model_name() {
    let q = QueueParams::default();
    let rig = rig(
        &[
            definition("default", Some("main-model"), q),
            definition("coder", Some("coder-model"), q),
        ],
        false,
    )
    .await;
    let ea = engine_for("answer from default");
    let ec = engine_for("answer from coder");
    let concrete = FakeEngine::new(helper());
    let pa = prepared_for(&concrete, rig.dir.path(), "default");
    let pc = prepared_for(&concrete, rig.dir.path(), "coder");
    start(&rig, &ea, &pa, "default").await;
    start(&rig, &ec, &pc, "coder").await;

    let c = client();
    for (model, text) in [("main-model", "answer from default"), ("coder-model", "answer from coder")] {
        let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!(model)).await;
        assert_eq!(s, 200, "{model}: {v}");
        assert_eq!(content(&v), text, "{model}: {v}");
    }
    let default = rig.reg.get("default").await.expect("default");
    let default_port = default.view.port;
    let default_pid = default.view.pid;

    // Stopped: the other model name still routes to its own instance, and the stopped name is
    // answered as stopped rather than falling back to the healthy instance.
    rig.reg.stop("coder").await.expect("stop coder");
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("main-model")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from default", "{v}");
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("coder-model")).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "instance_not_running", "{v}");
    assert_eq!(v["error"]["params"]["alias"], "coder", "{v}");
    let default = rig.reg.get("default").await.expect("default");
    assert_eq!(default.view.port, default_port, "the healthy instance keeps its port");
    assert_eq!(default.view.pid, default_pid, "the healthy instance keeps its process");

    // Explicitly started again, then killed behind the runner: the failed name carries its own
    // status and detail, while the other instance stays untouched and serves its own name.
    start(&rig, &ec, &pc, "coder").await;
    let coder_pid = rig.reg.get("coder").await.expect("coder").view.pid.expect("coder pid");
    kill_pid(coder_pid);
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    loop {
        let state = rig.reg.get("coder").await.map(|i| i.view.state);
        if state == Some(plinth_engines::runner::RunnerState::Failed) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "coder did not record its crash: {state:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("main-model")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from default", "{v}");
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("coder-model")).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "instance_failed", "{v}");
    assert_eq!(v["error"]["params"]["alias"], "coder", "{v}");
    assert!(v["error"]["params"]["detail"].as_str().is_some(), "the failure carries its detail: {v}");
    let default = rig.reg.get("default").await.expect("default");
    assert_eq!(default.view.port, default_port, "the healthy instance keeps its port");
    assert_eq!(default.view.pid, default_pid, "the healthy instance keeps its process");
    let health: serde_json::Value = c.get(format!("{}/health", rig.base)).send().await.unwrap().json().await.unwrap();
    let state = |alias: &str| health["instances"].as_array().unwrap().iter().find(|i| i["alias"] == alias).map(|i| i["state"].clone()).unwrap_or(serde_json::Value::Null);
    assert_eq!(state("default"), "running", "{health}");
    assert_eq!(state("coder"), "failed", "{health}");

    let _ = rig.reg.stop("default").await;
    let _ = rig.reg.stop("coder").await;
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .creation_flags(0x0800_0000)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_instances_keeps_no_model_running() {
    let rig = rig(&[], false).await;
    let c = client();
    let v: serde_json::Value = c.get(format!("{}/v1/models", rig.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(v, serde_json::json!({"object": "list", "data": []}), "{v}");
    let (s, v, _) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("anything")).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "no_model_running", "{v}");
}

// ---------------------------------------------------------------------------------------------
// The queue over HTTP (section 5): a holder that never answers until told, waiters behind it.
// ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn fifth_waiter_gets_429_and_a_stopping_instance_fails_fast() {
    // The fake engine answers instantly, so the slot is held here at the registry level: take
    // the slot directly, queue four waiters through the gateway, then a fifth.
    let q = QueueParams { waiters: 4, wait_secs: 30 };
    let rig = rig(&[definition("default", Some("Qwen3-0.6B-Q8_0"), q)], false).await;
    let ea = engine_for("answer from default");
    let concrete = FakeEngine::new(helper());
    let pa = prepared_for(&concrete, rig.dir.path(), "default");
    start(&rig, &ea, &pa, "default").await;

    let queue = rig.reg.queue_handle("default").await.expect("the queue");
    let held = queue.acquire().await.expect("the slot held by the test");

    let c = client();
    // Four waiters queue behind the held slot.
    let mut joins = Vec::new();
    for _ in 0..4 {
        let cc = c.clone();
        let base = rig.base.clone();
        joins.push(tokio::spawn(async move {
            chat(&cc, &base, "/v1/chat/completions", serde_json::json!("default")).await
        }));
    }
    // Wait until all four are queued.
    wait_for_snapshot(&queue, "four waiters queued", |s| s.queued == 4).await;
    // The fifth waiter is refused at once with 429 + Retry-After.
    let (s, v, retry) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("default")).await;
    assert_eq!(s, 429, "{v}");
    assert_eq!(v["error"]["code"], "instance_busy", "{v}");
    assert_eq!(retry.as_deref(), Some("5"), "Retry-After: 5");

    // A disconnected waiter frees its place: abort one, queue shrinks, a new waiter fits.
    joins.pop().expect("a waiter").abort();
    wait_for_snapshot(&queue, "a cancelled waiter returns its place", |s| s.queued == 3).await;
    assert!(queue.snapshot().cancelled_total >= 1, "{:?}", queue.snapshot());
    let cc = c.clone();
    let base = rig.base.clone();
    joins.push(tokio::spawn(async move {
        chat(&cc, &base, "/v1/chat/completions", serde_json::json!("default")).await
    }));
    wait_for_snapshot(&queue, "the place is taken again", |s| s.queued == 4).await;

    // A state change fails the queue fast (section 5.2): the wall the registry puts up when an
    // instance stops answers every waiter at once, and the next request with `instance_stopping`
    // instead of waiting out `queue.wait_secs`.
    queue.fail_all(plinth_engines::instances::QueueRefusal::Stopping);
    for j in joins {
        let (s, v, retry) = tokio::time::timeout(Duration::from_secs(10), j)
            .await
            .expect("a queued waiter is answered at once, not after its timeout")
            .expect("the task did not panic");
        assert_eq!(s, 503, "{v}");
        assert_eq!(v["error"]["code"], "instance_stopping", "{v}");
        assert_eq!(retry.as_deref(), Some("5"), "{v}");
    }
    let (s, v, retry) = chat(&c, &rig.base, "/v1/chat/completions", serde_json::json!("default")).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "instance_stopping", "{v}");
    assert_eq!(retry.as_deref(), Some("5"), "Retry-After: 5");

    // The holder was never revoked (section 5.2): its permit is still one request's, and
    // dropping it leaves the queue empty.
    assert_eq!(queue.snapshot().in_flight, 1);
    drop(held);
    queue.reset();
    wait_for_snapshot(&queue, "an idle queue after the holder leaves", |s| s.in_flight == 0 && s.queued == 0).await;
    let _ = rig.reg.stop("default").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_slot_is_held_for_the_whole_stream_and_a_cancelled_stream_frees_it() {
    let q = QueueParams { waiters: 4, wait_secs: 30 };
    let rig = rig(&[definition("default", Some("Qwen3-0.6B-Q8_0"), q)], false).await;
    let ea = slow_streaming_engine("answer from default");
    let concrete = FakeEngine::new(helper());
    let pa = prepared_for(&concrete, rig.dir.path(), "default");
    start(&rig, &ea, &pa, "default").await;

    let queue = rig.reg.queue_handle("default").await.expect("the queue");
    let c = client();
    // A streaming request: the slot is taken before the engine answers and stays taken while the
    // body streams (section 5.1's "from admission to the end of the response stream").
    let streamed = c
        .post(format!("{}/v1/chat/completions", rig.base))
        .json(&serde_json::json!({"model": "default", "stream": true, "messages": [{"role": "user", "content": "ping"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status().as_u16(), 200);
    wait_for_snapshot(&queue, "the streaming request holds the only slot", |s| s.in_flight == 1 && s.queued == 0).await;

    // A second request queues behind it instead of running beside it.
    let cc = c.clone();
    let base = rig.base.clone();
    let second = tokio::spawn(async move {
        chat(&cc, &base, "/v1/chat/completions", serde_json::json!("default")).await
    });
    wait_for_snapshot(&queue, "the second request waits", |s| s.queued == 1).await;

    // Abandoning the stream returns the slot: the waiting request is forwarded and answered.
    drop(streamed);
    let (s, v, _) = tokio::time::timeout(Duration::from_secs(10), second)
        .await
        .expect("the waiter is admitted once the stream is gone")
        .expect("the task did not panic");
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from default", "{v}");
    wait_for_snapshot(&queue, "the queue is idle again", |s| s.in_flight == 0 && s.queued == 0).await;

    let _ = rig.reg.stop("default").await;
}
