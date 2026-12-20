//! Request-driven auto-load per instance, and the two 0.1.7 routes (`docs/instances-v1.md` sections
//! 5.3, 4.4, 6.4) through the real gateway:
//!
//! * a request that names a stopped instance may start it, but only when the record says
//!   `auto_load: allow` and (for a request from another device) the gateway agrees; `deny` starts
//!   nothing;
//! * the request waits up to `gateway.auto_load_wait_secs` (else `autoload.json`'s `timeout_secs`,
//!   else 120) and is answered `504 load_timeout` when the start outlives that — never a hang;
//! * a request that arrives while the instance is `starting` queues behind that start, in the
//!   queue's own places (a fifth waiter is still refused with 429) and for its own clock;
//! * `/plinth/v1/models/load` and `/plinth/v1/stop` drive the `default` instance, and a library
//!   with no `default` answers `503 no_model_running` exactly as 0.1.7 did.
//!
//! Fake engines only (`plinth_fake_engine`, a real child on a loopback port): no GPU, no model.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{local_token, signed};
use plinth_engines::contract::fake::{FakeConfig, FakeEngine, FakeHealth};
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef as ContractModelRef, Prepared as ContractPrepared};
use plinth_engines::gateway::{Gateway, GatewayConfig, GatewayAutoLoad};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::instances::{
    attach, AutoLoad, EngineRef, Instance, InstanceLaunch, InstanceLauncher, InstanceRegistry,
    LaunchFut, LaunchParams, ModelRef, QueueParams,
};
use plinth_engines::library::Library;
use plinth_engines::manage::ManageError;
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
    HardwareFacts { gpus: Vec::new(), ram_total_bytes: 16 << 30, ram_free_bytes: Some(8 << 30) }
}

fn preset() -> Preset {
    Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "the test preset".into() }
}

fn prepared_for(engine: &FakeEngine, dir: &Path, alias: &str) -> ContractPrepared {
    let model_file = dir.join(format!("model-{alias}.gguf"));
    std::fs::write(&model_file, b"GGUF").expect("a tiny model file");
    let build: EngineBuild = engine.manifest().resolve(dir).expect("the fake helper resolves");
    ContractPrepared {
        build,
        model: ContractModelRef { name: "contract-model".into(), format: ModelFormat::Gguf, files: vec![model_file], companions: Vec::new(), total_bytes: 4 },
        options: LaunchOptions {
            alias: Some(alias.to_string()),
            context: Some(512),
            tuning: plinth_engines::types::Tuning { devices: Some(Devices::Cpu), ..Default::default() },
            ..Default::default()
        },
        artifacts: BTreeMap::new(),
        fingerprint: "0".repeat(64),
    }
}

fn definition(alias: &str, model_alias: &str, auto_load: AutoLoad, queue: QueueParams) -> Instance {
    let mut d = Instance::new(
        alias,
        Some(model_alias.to_string()),
        EngineRef::no_build_selected(EngineId::LlamaCpp),
        ModelRef { sha256: None, library_id: "owner/repo/rev/model.gguf".into(), name: "model.gguf".into(), size_bytes: 4, shards: 1 },
        LaunchParams::default(),
    );
    d.auto_load = auto_load;
    d.queue = queue;
    d
}

/// The launcher a host hands the gateway. `health` is the fake engine's own answer: `Slow` waits
/// three seconds (so a test can see the instance `starting`, and a request waiting behind it) and
/// `Unhealthy` is the engine refusing to start, in its own words.
struct FakeLauncher {
    dir: PathBuf,
    health: FakeHealth,
}

impl InstanceLauncher for FakeLauncher {
    fn prepare<'a>(&'a self, definition: &'a Instance) -> LaunchFut<'a, Result<InstanceLaunch, ManageError>> {
        let alias = definition.alias.clone();
        let dir = self.dir.clone();
        let health = self.health.clone();
        Box::pin(async move {
            let engine = FakeEngine::with_config(helper(), FakeConfig { health, chat_text: format!("answer from {alias}"), ..FakeConfig::default() });
            let prepared = prepared_for(&engine, &dir, &alias);
            let locks = plinth_engines::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))])
                .map_err(|e| ManageError::new(500, plinth_core::msg::Code::Internal, e.to_string()))?;
            Ok(InstanceLaunch {
                engine: Arc::new(engine) as Arc<dyn Engine>,
                prepared,
                preset: preset(),
                hw: hardware(),
                locks,
                ready_timeout: Some(Duration::from_secs(30)),
                poll_interval: Some(Duration::from_millis(25)),
                content: None,
            })
        })
    }
}

struct Rig {
    base: String,
    reg: InstanceRegistry,
    gw: Arc<Gateway>,
    /// The library's gateway lock, held for as long as this rig's gateway serves it (section 8).
    _lock: plinth_engines::instances::GatewayLock,
    _dir: tempfile::TempDir,
}

/// A gateway wired the way a host wires it (`instances::attach`), with the library's model file in
/// place (section 1.3 resolves every start's identity from it) and a data folder of its own.
async fn rig(defs: &[Instance], health: FakeHealth, settings: Option<Value>) -> Rig {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = plinth_engines::instances::InstanceStore::new(&lib);
    for d in defs {
        store.put(d).expect("a valid definition");
    }
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    if let Some(s) = settings {
        std::fs::write(data.join("settings.json"), serde_json::to_vec(&s).unwrap()).unwrap();
    }
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(local_token()), ..Default::default() })
        .await
        .unwrap();
    let gw = Arc::new(gw);
    let attached = attach(&gw, &lib, Arc::new(FakeLauncher { dir: dir.path().to_path_buf(), health }), Some(&data), true)
        .expect("the library is not served by another gateway");
    assert!(matches!(&attached.migration, Ok(m) if !m.created()), "a library with no models migrates nothing");
    let base = format!("http://{}", gw.addr());
    Rig { base, reg: attached.registry, gw, _lock: attached.lock, _dir: dir }
}

fn client() -> reqwest::Client {
    plinth_runtime::local_peer::client_builder().build().unwrap()
}

async fn call(c: &reqwest::Client, base: &str, method: &str, target: &str, body: Option<&Value>) -> (u16, Value) {
    let r = signed(c, base, method, target, body).await.send().await.unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or(Value::Null))
}

async fn chat(c: &reqwest::Client, base: &str, model: &str) -> (u16, Value) {
    let r = c
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": model, "messages": [{"role": "user", "content": "ping"}]}))
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
}

fn content(v: &Value) -> &str {
    v["choices"][0]["message"]["content"].as_str().unwrap_or("")
}

fn error_code(v: &Value) -> &str {
    v["error"]["code"].as_str().unwrap_or("")
}

/// Polls the registry until the instance is in `want`, or fails the test with `what`.
async fn wait_state(reg: &InstanceRegistry, alias: &str, want: &str, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        let state = reg.get(alias).await.map(|i| i.view.state.as_str().to_string());
        if state.as_deref() == Some(want) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {alias} to be {want}; it is {state:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Polls the registry until the instance published a route, or fails the test with `what`.
async fn wait_published(reg: &InstanceRegistry, alias: &str, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        if reg.get(alias).await.is_some_and(|i| i.view.is_published()) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {alias} to publish");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_load_allow_starts_the_instance_the_request_names() {
    let q = QueueParams::default();
    let rig = rig(&[definition("coder", "coder-1.7B", AutoLoad::Allow, q)], FakeHealth::Ready, None).await;
    let c = client();
    // The instance is stopped when the request arrives; the request itself starts it.
    assert_eq!(rig.reg.get("coder").await.unwrap().view.state.as_str(), "stopped");
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from coder", "{v}");
    // And it is running afterwards, on a published port.
    let now = rig.reg.get("coder").await.unwrap();
    assert_eq!(now.view.state.as_str(), "running", "{:?}", now.view);
    assert!(now.view.is_published());
    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_load_deny_answers_without_starting_anything() {
    let q = QueueParams::default();
    let rig = rig(&[definition("coder", "coder-1.7B", AutoLoad::Deny, q)], FakeHealth::Ready, None).await;
    let c = client();
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    // 0.1.7's state answer: the instance exists and is stopped.
    assert_eq!(s, 503, "{v}");
    assert_eq!(error_code(&v), "instance_not_running", "{v}");
    // Nothing started: still stopped, no port, no child.
    let now = rig.reg.get("coder").await.unwrap();
    assert_eq!(now.view.state.as_str(), "stopped", "{:?}", now.view);
    assert!(!now.view.is_published());
    assert!(now.view.pid.is_none(), "{:?}", now.view);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_arrives_while_the_instance_starts_waits_and_is_served() {
    let q = QueueParams { waiters: 4, wait_secs: 30 };
    // `slow`: the fake engine refuses /health for three seconds, so the instance is `starting`
    // while the request below waits.
    let rig = rig(&[definition("coder", "coder-1.7B", AutoLoad::Deny, q)], FakeHealth::Slow, None).await;
    let c = client();
    let started = {
        let c = c.clone();
        let base = rig.base.clone();
        tokio::spawn(async move { call(&c, &base, "POST", "/plinth/v1/instances/coder/start", None).await })
    };
    wait_state(&rig.reg, "coder", "starting", Duration::from_secs(10)).await;
    // The request must not be answered `instance_starting` at once: it queues behind the start and
    // is forwarded when the instance publishes (section 4.4).
    let t0 = Instant::now();
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from coder", "{v}");
    assert!(t0.elapsed() >= Duration::from_secs(1), "it did not wait for the start: {:?}", t0.elapsed());
    let (s, v) = tokio::time::timeout(Duration::from_secs(10), started).await.expect("the start route answers").unwrap();
    assert_eq!(s, 200, "{v}");
    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wait_that_outlives_the_queues_clock_answers_instance_starting() {
    // The queue's own clock bounds a request that waits behind a start: one second here, against a
    // start that takes three.
    let q = QueueParams { waiters: 4, wait_secs: 1 };
    let rig = rig(&[definition("coder", "coder-1.7B", AutoLoad::Deny, q)], FakeHealth::Slow, None).await;
    let c = client();
    let started = {
        let c = c.clone();
        let base = rig.base.clone();
        tokio::spawn(async move { call(&c, &base, "POST", "/plinth/v1/instances/coder/start", None).await })
    };
    wait_state(&rig.reg, "coder", "starting", Duration::from_secs(10)).await;
    let t0 = Instant::now();
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(error_code(&v), "instance_starting", "{v}");
    assert!(t0.elapsed() < Duration::from_secs(3), "the answer waited out the start: {:?}", t0.elapsed());
    let (s, v) = tokio::time::timeout(Duration::from_secs(20), started).await.expect("the start route answers").unwrap();
    assert_eq!(s, 200, "{v}");
    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fifth_waiter_behind_a_start_is_still_refused_with_429() {
    let q = QueueParams { waiters: 4, wait_secs: 30 };
    let rig = rig(&[definition("coder", "coder-1.7B", AutoLoad::Deny, q)], FakeHealth::Slow, None).await;
    let c = client();
    let started = {
        let c = c.clone();
        let base = rig.base.clone();
        tokio::spawn(async move { call(&c, &base, "POST", "/plinth/v1/instances/coder/start", None).await })
    };
    wait_state(&rig.reg, "coder", "starting", Duration::from_secs(10)).await;
    let queue = rig.reg.queue_handle("coder").await.expect("the queue");
    // One request takes the slot, four queue behind it — the queue's own places (section 5.1).
    let mut joins = Vec::new();
    for _ in 0..5 {
        let c = c.clone();
        let base = rig.base.clone();
        joins.push(tokio::spawn(async move { chat(&c, &base, "coder-1.7B").await }));
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let snap = queue.snapshot();
        if snap.in_flight == 1 && snap.queued == 4 {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for one slot holder and four waiters: {snap:?}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 429, "{v}");
    assert_eq!(error_code(&v), "instance_busy", "{v}");
    // Every admitted request is served once the instance publishes.
    for j in joins {
        let (s, v) = tokio::time::timeout(Duration::from_secs(20), j).await.expect("a waiting request answers").unwrap();
        assert_eq!(s, 200, "{v}");
        assert_eq!(content(&v), "answer from coder", "{v}");
    }
    let (s, v) = tokio::time::timeout(Duration::from_secs(20), started).await.expect("the start route answers").unwrap();
    assert_eq!(s, 200, "{v}");
    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gateways_own_wait_bounds_an_auto_load_and_the_start_goes_on() {
    // `gateway.auto_load_wait_secs` from the data folder's settings.json (section 6.2): one second,
    // against a start that takes three. The answer is a truthful 504, not a hang, and the start
    // goes on in the background (section 4.4).
    let q = QueueParams::default();
    let rig = rig(
        &[definition("coder", "coder-1.7B", AutoLoad::Allow, q)],
        FakeHealth::Slow,
        Some(json!({"schema": 1, "gateway": {"auto_load_wait_secs": 1}})),
    )
    .await;
    assert_eq!(rig.gw.auto_load(), GatewayAutoLoad { remote: false, wait_secs: 1 }, "the setting was read");
    let c = client();
    let t0 = Instant::now();
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 504, "{v}");
    assert_eq!(error_code(&v), "load_timeout", "{v}");
    assert_eq!(v["error"]["params"]["seconds"], json!(1), "{v}");
    assert!(t0.elapsed() < Duration::from_secs(3), "the answer waited out the start: {:?}", t0.elapsed());
    // The start kept going: it publishes without another request asking.
    wait_published(&rig.reg, "coder", Duration::from_secs(20)).await;
    // And the next request finds it ready.
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from coder", "{v}");
    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_legacy_load_and_stop_routes_drive_the_default_instance() {
    let q = QueueParams::default();
    let rig = rig(&[definition("default", "Qwen3-0.6B-Q8_0", AutoLoad::Deny, q)], FakeHealth::Ready, None).await;
    let c = client();
    assert_eq!(rig.reg.get("default").await.unwrap().view.state.as_str(), "stopped");
    // 0.1.7's load: the request and the answer shapes are unchanged, and it drives `default`.
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/models/load", Some(&json!({"model": "owner/repo/rev/model.gguf"}))).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["ready"], json!(true), "{v}");
    assert_eq!(v["state"], "ready", "{v}");
    assert_eq!(v["model"], "owner/repo/rev/model.gguf", "{v}");
    let now = rig.reg.get("default").await.unwrap();
    assert!(now.view.is_published(), "{:?}", now.view);
    // The model the old client asks for is the one that answers.
    let (s, v) = chat(&c, &rig.base, "Qwen3-0.6B-Q8_0").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from default", "{v}");

    // 0.1.7's stop: the same answer, and `default` stops.
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/stop", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["stopped"], json!(true), "{v}");
    assert_eq!(rig.reg.get("default").await.unwrap().view.state.as_str(), "stopped");
    let (s, v) = chat(&c, &rig.base, "Qwen3-0.6B-Q8_0").await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(error_code(&v), "instance_not_running", "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn with_no_default_the_legacy_routes_answer_as_0_1_7_did() {
    let q = QueueParams::default();
    // A library whose only instance is not called `default`: the old routes have nothing to drive
    // and answer exactly as 0.1.7 did with nothing running (section 6.4).
    let rig = rig(&[definition("coder", "coder-1.7B", AutoLoad::Allow, q)], FakeHealth::Ready, None).await;
    let c = client();
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/models/load", Some(&json!({"model": "owner/repo/rev/model.gguf"}))).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(error_code(&v), "no_model_running", "{v}");
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/stop", None).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(error_code(&v), "no_model_running", "{v}");
    // Nothing started either: `coder` is still stopped.
    assert_eq!(rig.reg.get("coder").await.unwrap().view.state.as_str(), "stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_auto_load_keeps_the_engines_own_words() {
    // Section 9, invariants 1 and 6: the request starts the instance the person authorised, and a
    // start that fails is answered with the engine's own line — never a verdict of Plinth's.
    let q = QueueParams::default();
    let engine_words = "the engine says: failed to allocate compute buffers";
    let rig = rig(
        &[definition("coder", "coder-1.7B", AutoLoad::Allow, q)],
        FakeHealth::Unhealthy(engine_words.to_string()),
        None,
    )
    .await;
    let c = client();
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    // The refusal is the runner's own (`engine_error`, the engine's text in `detail`), never a
    // Plinth reading of the log.
    assert_eq!(s, 502, "{v}");
    assert_eq!(v["error"]["code"].as_str(), Some("engine_error"), "{v}");
    assert_eq!(v["error"]["params"]["detail"].as_str(), Some(engine_words), "{v}");
    let shown = v["error"]["message"].as_str().unwrap_or("");
    assert!(shown.contains(engine_words), "the engine's words are kept verbatim: {v}");
    assert!(!shown.to_lowercase().contains("estimate"), "no estimate verdict replaces it: {v}");
    // The instance stays failed and nothing is published: nothing is retried behind the person's back.
    let now = rig.reg.get("coder").await.unwrap();
    assert_eq!(now.view.state.as_str(), "failed", "{:?}", now.view);
    assert!(!now.view.is_published(), "{:?}", now.view);
}
