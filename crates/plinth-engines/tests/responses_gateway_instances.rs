//! Published multi-instance coverage for `POST /v1/responses` (#359).
//!
//! Two in-repo fake engine processes (no real engine binary, no model download) are published
//! through the real `InstanceRegistry` and gateway. The tests cover exact alias/model_alias/path
//! routing, raw Responses grammar and tool-call round-trip pass-through, unknown targets, the
//! stopped-instance state answer, per-instance busy refusal and queue-slot reclamation when a
//! streaming Responses client disconnects.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef, Prepared};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::instances::registry::InstanceStart;
use plinth_engines::instances::{
    EngineRef, Instance, InstanceQueue, InstanceRegistry, InstanceStore, LaunchParams,
    ModelRef as InstanceModelRef, QueueParams, QueueSnapshot,
};
use plinth_engines::library::Library;
use plinth_engines::metrics::{self, GpuMode, MetricsConfig, MetricsService};
use plinth_engines::port::PortRegistry;
use plinth_engines::types::{EngineId, LaunchOptions, Preset, PresetId};
use serde_json::{json, Value};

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
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    plinth_engines::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))])
        .expect("the model's start lock")
}

fn definition(alias: &str, model_alias: Option<&str>, queue: QueueParams) -> Instance {
    let mut d = Instance::new(
        alias,
        model_alias.map(str::to_string),
        EngineRef::no_build_selected(EngineId::LlamaCpp),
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

fn engine_for(chat_text: &str, streaming_chunks: usize, stream_delay_ms: u64) -> Arc<dyn Engine> {
    Arc::new(FakeEngine::with_config(
        helper(),
        FakeConfig {
            chat_text: chat_text.to_string(),
            streaming_chunks,
            stream_delay_ms,
            ..FakeConfig::default()
        },
    ))
}

struct Rig {
    base: String,
    reg: InstanceRegistry,
    gw: Gateway,
    dir: tempfile::TempDir,
}

fn library_model(lib: &Library) {
    let f = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, b"GGUF").unwrap();
}

async fn rig(defs: &[Instance]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    library_model(&lib);
    let store = InstanceStore::new(&lib);
    for d in defs {
        store.put(d).expect("a valid definition");
    }
    let ports = Arc::new(PortRegistry::new());
    let reg = InstanceRegistry::new(store, ports);
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    gw.set_registry(Some(reg.clone()));
    let base = format!("http://{}", gw.addr());
    Rig {
        base,
        reg,
        gw,
        dir,
    }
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

async fn post_responses(
    c: &reqwest::Client,
    base: &str,
    path: &str,
    body: Value,
) -> (u16, String, Value) {
    let r = c
        .post(format!("{base}{path}"))
        .json(&body)
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let ct = r
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let text = r.text().await.unwrap();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    (status, ct, v)
}

async fn wait_queue(
    queue: &InstanceQueue,
    what: &str,
    f: impl Fn(&QueueSnapshot) -> bool,
) -> QueueSnapshot {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let s = queue.snapshot();
        if f(&s) {
            return s;
        }
        assert!(Instant::now() < deadline, "{what}: {s:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn published_instances_route_responses_and_reject_unknown_targets() {
    let q = QueueParams::default();
    let rig = rig(&[
        definition("alpha", Some("alpha-model"), q),
        definition("beta", Some("beta-model"), q),
    ])
    .await;
    let ea = engine_for("answer from alpha", 2, 0);
    let eb = engine_for("answer from beta", 2, 0);
    let concrete = FakeEngine::new(helper());
    let pa = prepared_for(&concrete, rig.dir.path(), "alpha");
    let pb = prepared_for(&concrete, rig.dir.path(), "beta");
    start(&rig, &ea, &pa, "alpha").await;
    start(&rig, &eb, &pb, "beta").await;
    let c = client();

    // Exact alias and model_alias routing to the published instance; raw Responses body.
    for (model, expected) in [
        ("alpha", "answer from alpha"),
        ("alpha-model", "answer from alpha"),
        ("beta", "answer from beta"),
        ("beta-model", "answer from beta"),
    ] {
        let (s, ct, v) = post_responses(
            &c,
            &rig.base,
            "/v1/responses",
            json!({"model": model, "input": "ping", "stream": false}),
        )
        .await;
        assert_eq!(s, 200, "{model}: {v}");
        assert!(ct.starts_with("application/json"), "{model}: {ct}");
        assert_eq!(v["object"], "response", "{model}: {v}");
        assert_eq!(v["output"][0]["content"][0]["text"], expected, "{model}: {v}");
    }

    // `/i/<alias>/` wins over the body model; the query string is passed through.
    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/i/alpha/v1/responses?trace=1",
        json!({"model": "beta", "input": "ping", "stream": false}),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["output"][0]["content"][0]["text"], "answer from alpha", "{v}");

    // Tool-call round-trip grammar is preserved; the simulated tool is never executed by the gateway.
    let tools = json!([{
        "type": "function",
        "name": "lookup",
        "description": "offline lookup",
        "parameters": {"type": "object", "properties": {"q": {"type": "string"}}, "required": ["q"]}
    }]);
    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/v1/responses",
        json!({
            "model": "alpha",
            "input": [{"role": "user", "content": [{"type": "input_text", "text": "lookup"}]}],
            "tools": tools,
            "stream": false
        }),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["output"][0]["type"], "function_call", "{v}");
    assert_eq!(v["output"][0]["call_id"], "call_fake_1", "{v}");
    assert_eq!(v["output"][0]["name"], "lookup", "{v}");
    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/v1/responses",
        json!({
            "model": "alpha",
            "previous_response_id": "resp_fake_tool",
            "input": [{"type": "function_call_output", "call_id": "call_fake_1", "output": "42"}],
            "tools": tools,
            "stream": false
        }),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["output"][0]["content"][0]["text"], "fake:tool-result:42", "{v}");

    // Unknown model and unknown path alias keep the existing distinct 404 codes.
    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/v1/responses",
        json!({"model": "missing", "input": "ping"}),
    )
    .await;
    assert_eq!(s, 404, "{v}");
    assert_eq!(v["error"]["code"], "model_not_found", "{v}");

    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/i/missing/v1/responses",
        json!({"model": "alpha", "input": "ping"}),
    )
    .await;
    assert_eq!(s, 404, "{v}");
    assert_eq!(v["error"]["code"], "instance_unknown", "{v}");

    // A stopped instance answers through the existing state path, not route_not_found.
    rig.reg.stop("alpha").await.unwrap();
    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/v1/responses",
        json!({"model": "alpha", "input": "ping"}),
    )
    .await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "instance_not_running", "{v}");
    assert_eq!(v["error"]["params"]["alias"], "alpha", "{v}");
    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/i/alpha/v1/responses",
        json!({"model": "beta", "input": "ping"}),
    )
    .await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "instance_not_running", "{v}");

    // The other published instance keeps serving.
    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/v1/responses",
        json!({"model": "beta", "input": "ping"}),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["output"][0]["content"][0]["text"], "answer from beta", "{v}");

    let _ = rig.reg.stop("beta").await;
    let Rig { gw, .. } = rig;
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn published_instance_responses_busy_queue_reclaims_after_stream_disconnect() {
    let alpha_q = QueueParams {
        waiters: 1,
        wait_secs: 30,
    };
    let rig = rig(&[
        definition("alpha", Some("alpha-model"), alpha_q),
        definition("beta", Some("beta-model"), QueueParams::default()),
    ])
    .await;
    let ea = engine_for("answer from alpha", 4, 150);
    let eb = engine_for("answer from beta", 2, 0);
    let concrete = FakeEngine::new(helper());
    let pa = prepared_for(&concrete, rig.dir.path(), "alpha");
    let pb = prepared_for(&concrete, rig.dir.path(), "beta");
    start(&rig, &ea, &pa, "alpha").await;
    start(&rig, &eb, &pb, "beta").await;
    let queue = rig.reg.queue_handle("alpha").await.expect("alpha queue");
    let c = client();

    // A streaming Responses request takes alpha's only slot and stays open.
    let mut streamed = c
        .post(format!("{}/v1/responses", rig.base))
        .json(&json!({"model": "alpha", "input": "hold", "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(streamed.status().as_u16(), 200);
    let ct = streamed
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(ct.starts_with("text/event-stream"), "{ct}");
    let first = tokio::time::timeout(Duration::from_secs(5), async {
        let mut acc = Vec::new();
        while !String::from_utf8_lossy(&acc).contains("response.created") {
            let chunk = streamed
                .chunk()
                .await
                .unwrap()
                .expect("stream ended before response.created");
            acc.extend_from_slice(&chunk);
        }
        acc
    })
    .await
    .expect("first Responses SSE event arrives");
    assert!(String::from_utf8_lossy(&first).contains("response.created"));
    wait_queue(&queue, "responses stream holds alpha's slot", |s| {
        s.in_flight == 1 && s.queued == 0
    })
    .await;

    // One waiter queues behind it; a further request is refused busy with Retry-After.
    let cc = c.clone();
    let base = rig.base.clone();
    let queued = tokio::spawn(async move {
        let r = cc
            .post(format!("{base}/v1/responses"))
            .json(&json!({"model": "alpha", "input": "waiter", "stream": false}))
            .send()
            .await
            .unwrap();
        let status = r.status().as_u16();
        let v: Value = r.json().await.unwrap_or(Value::Null);
        (status, v)
    });
    wait_queue(&queue, "second responses request queues", |s| {
        s.in_flight == 1 && s.queued == 1
    })
    .await;

    let busy = c
        .post(format!("{}/v1/responses", rig.base))
        .json(&json!({"model": "alpha", "input": "busy", "stream": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(busy.status().as_u16(), 429);
    assert_eq!(
        busy.headers().get("retry-after").and_then(|v| v.to_str().ok()),
        Some("5")
    );
    let v: Value = busy.json().await.unwrap();
    assert_eq!(v["error"]["code"], "instance_busy", "{v}");
    assert_eq!(v["error"]["params"]["alias"], "alpha", "{v}");

    // Per-instance admission: beta is not delayed by alpha's busy queue.
    let (s, _, v) = post_responses(
        &c,
        &rig.base,
        "/v1/responses",
        json!({"model": "beta", "input": "independent", "stream": false}),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["output"][0]["content"][0]["text"], "answer from beta", "{v}");

    // Dropping the Responses client cancels the stream, releases the permit and admits the waiter.
    drop(streamed);
    let (s, v) = tokio::time::timeout(Duration::from_secs(10), queued)
        .await
        .expect("queued responses request is admitted after disconnect")
        .expect("the task did not panic");
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["output"][0]["content"][0]["text"], "answer from alpha", "{v}");
    wait_queue(&queue, "alpha queue is idle after reclamation", |s| {
        s.in_flight == 0 && s.queued == 0
    })
    .await;
    let deadline = Instant::now() + Duration::from_secs(5);
    while rig.gw.activity().in_flight != 0 {
        assert!(Instant::now() < deadline, "gateway in_flight did not return to zero");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let health = c.get(format!("{}/health", rig.base)).send().await.unwrap();
    assert_eq!(health.status().as_u16(), 200);

    let _ = rig.reg.stop("alpha").await;
    let _ = rig.reg.stop("beta").await;
    let Rig { gw, .. } = rig;
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn published_instance_responses_record_tokens_ttft_speed_and_isolate_concurrency() {
    let rig = rig(&[
        definition("alpha", Some("alpha-model"), QueueParams::default()),
        definition("beta", Some("beta-model"), QueueParams::default()),
    ])
    .await;
    let metrics = MetricsService::start(MetricsConfig {
        history_dir: Some(rig.dir.path().join("metrics")),
        gpu: GpuMode::Off,
        probe_engine: false,
        ..Default::default()
    })
    .unwrap();
    rig.gw.set_metrics(Some(metrics.clone()));

    let ea = engine_for("alpha answer", 4, 25);
    let eb = engine_for("beta answer", 3, 10);
    let concrete = FakeEngine::new(helper());
    let pa = prepared_for(&concrete, rig.dir.path(), "alpha");
    let pb = prepared_for(&concrete, rig.dir.path(), "beta");
    start(&rig, &ea, &pa, "alpha").await;
    start(&rig, &eb, &pb, "beta").await;
    let c = client();
    let (base_a, base_b) = (rig.base.clone(), rig.base.clone());
    let (ca, cb) = (c.clone(), c.clone());
    let alpha = tokio::spawn(async move {
        let resp = ca
            .post(format!("{base_a}/v1/responses"))
            .json(&json!({"model": "alpha-model", "input": "hello", "stream": true}))
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let text = resp.text().await.unwrap();
        (status, ct, text)
    });
    let beta = tokio::spawn(async move {
        let resp = cb
            .post(format!("{base_b}/v1/responses"))
            .json(&json!({"model": "beta-model", "input": "hello", "stream": true}))
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let ct = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let text = resp.text().await.unwrap();
        (status, ct, text)
    });
    let (alpha_result, beta_result) = tokio::join!(alpha, beta);
    let (sa, cta, ta) = alpha_result.expect("alpha request completed");
    let (sb, ctb, tb) = beta_result.expect("beta request completed");
    assert_eq!(sa, 200, "{ta}");
    assert_eq!(sb, 200, "{tb}");
    assert!(cta.starts_with("text/event-stream"), "{cta}");
    assert!(ctb.starts_with("text/event-stream"), "{ctb}");
    assert!(ta.contains("alpha answer") && ta.contains("response.output_text.delta"), "{ta}");
    assert!(tb.contains("beta answer") && tb.contains("response.output_text.delta"), "{tb}");

    let deadline = Instant::now() + Duration::from_secs(10);
    let recs = loop {
        let recs = metrics.recent_requests(100);
        if recs.len() >= 2 {
            break recs;
        }
        assert!(Instant::now() < deadline, "timed out waiting for two responses records: {recs:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(recs.len(), 2);
    for (alias, requested, prompt, completion) in [
        ("alpha", "alpha-model", 1, 1),
        ("beta", "beta-model", 1, 1),
    ] {
        let rec = recs.iter().find(|r| r.model.as_deref() == Some(alias)).unwrap_or_else(|| panic!("no record for {alias}: {recs:?}"));
        assert_eq!(rec.requested_model.as_deref(), Some(requested));
        assert_eq!((rec.status, rec.result), (200, metrics::RequestResult::Ok));
        assert!(rec.stream && rec.path == "/v1/responses");
        assert_eq!((rec.prompt_tokens, rec.completion_tokens), (Some(prompt), Some(completion)));
        assert!(!rec.tokens_estimated, "{rec:?}");
        let ttft = rec.ttft_ms.expect("responses first text time is measured on instance streams");
        assert_eq!(rec.ttft_source.as_deref(), Some("measured"));
        assert!(rec.total_ms > ttft, "generation interval measured: {rec:?}");
        let decode = rec.decode_tps.expect("generation speed is derived");
        let expected = completion as f64 * 1000.0 / (rec.total_ms - ttft) as f64;
        assert!((decode - expected).abs() <= expected * 1e-6, "{alias}: decode {decode}, expected {expected}, {rec:?}");
        assert_eq!(rec.speed_source.as_deref(), Some("estimated"));
        assert!(!serde_json::to_string(rec).unwrap().contains("answer"), "no answer text is stored: {rec:?}");
    }
    let stored = metrics::Store::reader(rig.dir.path().join("metrics"))
        .read_requests(metrics::now_ms() - 3_600_000, metrics::now_ms() + 1_000);
    assert_eq!(stored.len(), 2, "both instance records reach the metrics store");
    let mut stored = stored
        .iter()
        .map(|r| (r.requested_model.as_deref(), r.prompt_tokens, r.completion_tokens))
        .collect::<Vec<_>>();
    stored.sort();
    assert_eq!(stored, vec![(Some("alpha-model"), Some(1), Some(1)), (Some("beta-model"), Some(1), Some(1))]);
    assert!(metrics.recent_requests(100).iter().all(|r| r.ttft_ms.is_some() && r.decode_tps.is_some()));

    let _ = rig.reg.stop("alpha").await;
    let _ = rig.reg.stop("beta").await;
    metrics.shutdown();
    let Rig { gw, .. } = rig;
    gw.shutdown().await;
}

#[test]
fn model_locks_stay_in_the_throwaway_lock_directory() {
    let lock_dir = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    assert_eq!(plinth_runtime::filelock::lock_directory(), Some(lock_dir.clone()));
    assert!(lock_dir.starts_with(std::env::temp_dir()), "throwaway lock folder is under the test temp directory: {lock_dir:?}");
    let tmp = tempfile::tempdir().unwrap();
    let model = tmp.path().join("lock-probe.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let locks = plinth_engines::mtp::lock_paths(&[model]).expect("the test model lock");
    assert_eq!(locks.len(), 1);
    let lock_files: Vec<String> = std::fs::read_dir(&lock_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".lock"))
        .collect();
    assert_eq!(lock_files.len(), 1, "the lock file landed in the throwaway folder: {lock_files:?}");
    drop(locks);
}
