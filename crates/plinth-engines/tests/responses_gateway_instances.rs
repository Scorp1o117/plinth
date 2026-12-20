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
