//! Real Windows fake-engine child + real loopback gateway HTTP regression for gateway switching
//! after an adopted registry publication (Devin severe finding on b2d1a60): a request for an
//! allowed model must stop the exact adopted runner and serve the successor; a failed cleanup
//! must map to a structured conflict and leave the adopted run, route and locks intact.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{local_token, run_fake_engine, signed, FakeAdapter};
use plinth_engines::adapter::NoProgress;
use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef as ContractModelRef, Prepared as ContractPrepared};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::host::{EngineHost, IfRunning, LoadOrigin, RunInfo};
use plinth_engines::instances::registry::InstanceStart;
use plinth_engines::instances::{EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams, ModelRef as InstanceModelRef};
use plinth_engines::library::Library;
use plinth_engines::manage::{AdapterFactory, HostManager, Management};
use plinth_engines::port::PortRegistry;
use plinth_engines::runner::{RunnerState, RunnerToken};
use plinth_engines::supervisor::StartOptions;
use plinth_engines::types::{Backend, BuildRef, EngineId, LaunchOptions, Preset, PresetId, Tuning};
use plinth_engines::update::{UpdateOptions, Updater};
use plinth_hub::gguf::builder::{GgufBuilder, V};
use serde_json::{json, Value};

const ALPHA: &str = "o/r/main/alpha.gguf";
const BETA: &str = "o/r/main/beta.gguf";

#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn helper() -> PathBuf {
    plinth_engines::contract::fake::helper_executable()
}

fn hardware() -> HardwareFacts {
    HardwareFacts { gpus: Vec::new(), ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) }
}

fn fast() -> StartOptions {
    StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(25) }
}

fn preset() -> Preset {
    Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "test preset".into() }
}

fn tiny_gguf() -> Vec<u8> {
    let mut b = GgufBuilder::new()
        .kv("general.architecture", V::Str("llama".into()))
        .kv("llama.block_count", V::U32(4))
        .kv("llama.embedding_length", V::U32(256))
        .kv("llama.attention.head_count", V::U32(4))
        .kv("llama.attention.head_count_kv", V::U32(4))
        .kv("llama.feed_forward_length", V::U32(512))
        .kv("llama.context_length", V::U32(4096))
        .tensor("token_embd.weight", &[256, 1000], 1);
    for i in 0..4 {
        b = b.tensor(&format!("blk.{i}.attn_q.weight"), &[256, 256], 1).tensor(&format!("blk.{i}.ffn_up.weight"), &[256, 512], 1);
    }
    b.build(4096)
}

fn put_model(root: &Path, id: &str) -> u64 {
    let p = root.join("lib").join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let bytes = tiny_gguf();
    std::fs::write(&p, &bytes).unwrap();
    bytes.len() as u64
}

fn definition(alias: &str, library_id: &str, size: u64) -> Instance {
    Instance::new(
        alias,
        None,
        EngineRef::no_build_selected(EngineId::LlamaCpp),
        InstanceModelRef { sha256: None, library_id: library_id.into(), name: "model.gguf".into(), size_bytes: size, shards: 1 },
        LaunchParams::default(),
    )
}

fn prepared_for(engine: &FakeEngine, dir: &Path, model_path: &Path) -> ContractPrepared {
    let build: EngineBuild = engine.manifest().resolve(dir).expect("fake helper resolves");
    ContractPrepared {
        build,
        model: ContractModelRef { name: "contract-model".into(), format: ModelFormat::Gguf, files: vec![model_path.to_path_buf()], companions: Vec::new(), total_bytes: std::fs::metadata(model_path).unwrap().len() },
        options: LaunchOptions {
            alias: Some("alpha".to_string()),
            context: Some(512),
            tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() },
            ..Default::default()
        },
        artifacts: BTreeMap::new(),
        fingerprint: "0".repeat(64),
    }
}

fn run_info(alias: &str, port: u16) -> RunInfo {
    RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef { engine: EngineId::LlamaCpp, version: "test".into(), backend: Backend::Cpu },
        commit: None,
        model_name: "alpha".into(),
        model_path: PathBuf::from("model.gguf"),
        options: LaunchOptions::default(),
        preset: PresetId::Balanced,
        hardware: HardwareFacts::default(),
        origin: LoadOrigin::Manual,
        port,
        alias: alias.into(),
        instance: alias.into(),
        ready_ms: 0,
        generation: 0,
    }
}

fn port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn process_stopped(pid: u32) -> bool {
    #[cfg(windows)]
    {
        !plinth_engines::job::process_alive(pid)
    }
    #[cfg(not(windows))]
    {
        !std::path::PathBuf::from(format!("/proc/{pid}")).exists()
    }
}

async fn wait_until(mut check: impl FnMut() -> bool, within: Duration, what: &str) {
    let deadline = Instant::now() + within;
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn client() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

async fn post(c: &reqwest::Client, base: &str, path: &str, body: &Value) -> (u16, Option<String>, Value) {
    let url = format!("{base}{path}");
    let rb = match url.find("/plinth/v1/") {
        Some(i) => signed(c, &url[..i], "POST", &url[i..], Some(body)).await,
        None => c.post(url).json(body),
    };
    let r = rb.send().await.unwrap();
    let status = r.status().as_u16();
    let retry = r.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).map(String::from);
    (status, retry, r.json().await.unwrap_or(Value::Null))
}

async fn models_on(port: u16) -> Vec<String> {
    let c = client();
    let v: Value = c.get(format!("http://127.0.0.1:{port}/v1/models")).send().await.expect("probe answers").json().await.expect("JSON");
    v["data"].as_array().map(|a| a.iter().filter_map(|m| (m["loaded"] == true).then(|| m["id"].as_str().map(str::to_string)).flatten()).collect()).unwrap_or_default()
}

struct Rig {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    lib: Library,
    reg: InstanceRegistry,
    host: Arc<EngineHost>,
    manager: Arc<HostManager>,
    base: String,
    gw_port: u16,
    alpha_port: u16,
    alpha_pid: u32,
    alpha_token: RunnerToken,
    alpha_pub: u64,
    alpha_instance: String,
    alpha_runner: Arc<plinth_engines::runner::InstanceRunner>,
    alpha_lock_path: PathBuf,
    alpha_model_path: PathBuf,
}

async fn rig(fault_age: Option<Duration>) -> Rig {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let alpha_size = put_model(&dir, ALPHA);
    let _beta_size = put_model(&dir, BETA);
    let alpha_model_path = lib.root().join("models").join(ALPHA.replace('/', std::path::MAIN_SEPARATOR_STR));
    let alpha_lock_path = dir.join("model-alpha-holder.gguf");
    std::fs::write(&alpha_lock_path, b"lock-target").unwrap();
    let store = InstanceStore::new(&lib);
    store.put(&definition("alpha", ALPHA, alpha_size)).unwrap();
    let reg = InstanceRegistry::new(store, Arc::new(PortRegistry::new()));
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::with_config(helper(), FakeConfig { graceful_stop: false, ..Default::default() }));
    let prepared = prepared_for(&FakeEngine::new(helper()), &dir, &alpha_model_path);

    let runner = reg.runner_handle("alpha").await.unwrap();
    let events1 = runner.subscribe();
    let hw = hardware();
    let p = preset();
    let args = InstanceStart {
        engine: engine.clone(),
        prepared: &prepared,
        preset: &p,
        hw: &hw,
        locks: plinth_engines::mtp::lock_paths(&[alpha_lock_path.clone()]).expect("model lock"),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    if let Some(age) = fault_age {
        runner.fail_next_job_query_for_tests(age);
        runner.set_stop_confirm_margin_for_tests(Duration::from_millis(250));
    }
    let out = reg.start("alpha", args).await.expect("adopted runner publishes");
    let alpha_port = out.port.expect("alpha port");
    let alpha_pid = out.pid.expect("alpha pid");
    let alpha_token = runner.token();

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(local_token()), ..Default::default() }).await.unwrap();
    let gw_port = gw.addr().port();
    let base = format!("http://127.0.0.1:{gw_port}");
    let host = Arc::new(EngineHost::new(lib.clone(), gw));
    host.set_adopted_registry(Some(reg.clone()));
    let alpha_pub = host.adopt_runner_run(run_info("alpha", alpha_port), alpha_token.generation, runner.clone(), events1).expect("adopted publication");
    let alpha_instance = host.running().unwrap().instance;

    let loads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (l2, lib2) = (loads.clone(), lib.clone());
    let factory: AdapterFactory = Arc::new(move |_| {
        let mut a = FakeAdapter::new(&lib2, "fake-engine");
        a.starts = Some(l2.clone());
        Ok(Arc::new(a))
    });
    let manager = HostManager::attach(&host, factory);
    manager.set_hardware_override(Some(hardware()));
    let c = client();
    let (s, _retry, v) = post(&c, &base, "/plinth/v1/models/settings", &json!({"model": BETA, "auto_load": "allow"})).await;
    assert_eq!(s, 200, "{v}");

    Rig { _tmp: tmp, dir, lib, reg, host, manager, base, gw_port, alpha_port, alpha_pid, alpha_token, alpha_pub, alpha_instance, alpha_runner: runner, alpha_lock_path, alpha_model_path }
}

#[tokio::test(flavor = "multi_thread")]
async fn gateway_request_switch_after_adoption_stops_old_and_serves_successor() {
    let rig = rig(None).await;
    let c = client();
    assert_eq!(models_on(rig.gw_port).await, vec!["alpha".to_string()]);

    let (s, retry, v) = post(&c, &rig.base, "/v1/chat/completions", &json!({"model": "beta", "messages": [{"role": "user", "content": "hi"}]})).await;
    assert_eq!(s, 200, "the request switch after adoption must serve beta, not map the adopted refusal to 500: {v}");
    assert!(retry.is_none(), "{v}");
    assert_eq!(v["seen_model"], "beta", "{v}");
    assert!(!plinth_engines::job::process_alive(rig.alpha_pid), "the adopted alpha process must be stopped before beta starts");
    assert!(port_free(rig.alpha_port), "alpha's port must be released");
    assert!(plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_ok(), "alpha's model lock must be released");
    let run = rig.host.running().expect("beta is published");
    assert_eq!(run.model_name, "beta");
    assert_eq!(run.origin, LoadOrigin::Auto);
    assert!(rig.host.adopted_run().is_none(), "the adopted publication was replaced");
    assert_ne!(rig.host.gateway.backend().map(|b| b.port), Some(rig.alpha_port));
    assert_eq!(models_on(rig.gw_port).await, vec![run.alias.clone()], "gateway advertises the successor backend");
    rig.host.stop().await.unwrap();
}

async fn start_alpha_with_registry(rig: &Rig) -> (u16, u32, RunnerToken, Arc<plinth_engines::runner::InstanceRunner>, u64, String) {
    let runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::with_config(helper(), FakeConfig { graceful_stop: false, ..Default::default() }));
    let prepared = prepared_for(&FakeEngine::new(helper()), &rig.dir, &rig.alpha_model_path);
    let hw = hardware();
    let p = preset();
    let args = InstanceStart {
        engine,
        prepared: &prepared,
        preset: &p,
        hw: &hw,
        locks: plinth_engines::mtp::lock_paths(&[rig.alpha_lock_path.clone()]).expect("model lock"),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let out = rig.reg.start("alpha", args).await.expect("replacement alpha runner publishes");
    let port = out.port.unwrap();
    let pid = out.pid.unwrap();
    let token = runner.token();
    let pub_id = rig.host.adopt_runner_run(run_info("alpha", port), token.generation, runner.clone(), events).expect("replacement adoption");
    let instance = rig.host.running().unwrap().instance;
    (port, pid, token, runner, pub_id, instance)
}

#[tokio::test(flavor = "multi_thread")]
async fn gateway_switch_after_adoption_stays_exact_under_concurrent_restart_and_late_events() {
    let rig = rig(None).await;
    let c = client();
    let gate = rig.host.gate("autoload.estimated");
    let request = tokio::spawn({
        let (c, base) = (c.clone(), rig.base.clone());
        async move {
            post(&c, &base, "/v1/chat/completions", &json!({"model": "beta", "messages": [{"role": "user", "content": "hi"}]})).await
        }
    });
    gate.reached().await;

    // While the request has passed its estimate but not taken the host switch lock, alpha is
    // restarted by its owner: the old runner stops, a new generation publishes pub2.
    let old_pid = rig.alpha_pid;
    let old_port = rig.alpha_port;
    let stopped = rig.reg.stop_generation("alpha", rig.alpha_token).await.expect("old alpha stop is an outcome");
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    wait_until(
        || !plinth_engines::job::process_alive(old_pid) && port_free(old_port) && plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_ok(),
        Duration::from_secs(15),
        "old alpha released before restart",
    ).await;
    let (port2, pid2, _token2, _runner2, pub2, _instance2) = start_alpha_with_registry(&rig).await;
    assert_ne!(pub2, rig.alpha_pub);
    assert_ne!(port2, old_port);
    gate.open();
    let (s, retry, v) = request.await.unwrap();
    assert_eq!(s, 200, "the switch must stop the exact replacement alpha generation and serve beta: {v}");
    assert!(retry.is_none(), "{v}");
    assert_eq!(v["seen_model"], "beta", "{v}");
    assert!(!plinth_engines::job::process_alive(pid2), "the replacement alpha generation is stopped before beta starts");
    assert!(port_free(port2), "replacement alpha port released");
    assert!(plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_ok(), "replacement alpha lock released");
    let run = rig.host.running().expect("beta published");
    assert_eq!(run.model_name, "beta");
    assert!(rig.host.adopted_run().is_none());
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(run.port));
    // Late Stopped/cleanup events of the old alpha generations must not clear beta's publication.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let still = rig.host.running().expect("late old events do not clear the successor");
    assert_eq!(still.generation, run.generation);
    assert_eq!(still.model_name, "beta");
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(run.port));
    assert_eq!(models_on(rig.gw_port).await, vec![run.alias.clone()]);
    rig.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn gateway_switch_cleanup_stuck_maps_conflict_and_preserves_adopted_alpha() {
    let rig = rig(Some(Duration::from_secs(3))).await;
    let c = client();

    let (s, retry, v) = post(&c, &rig.base, "/v1/chat/completions", &json!({"model": "beta", "messages": [{"role": "user", "content": "hi"}]})).await;
    assert_eq!(s, 409, "a failed adopted cleanup must map to a structured conflict, not 500 load_failed: {v}");
    assert_eq!(v["error"]["type"], "stop_failed", "{v}");
    assert!(retry.as_deref() == Some("5"), "a temporary cleanup refusal names a retry time: {retry:?} {v}");
    assert!(plinth_engines::job::process_alive(rig.alpha_pid), "alpha must stay alive on failed cleanup");
    assert!(!port_free(rig.alpha_port), "alpha keeps its port");
    assert!(plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_err(), "alpha keeps its model lock");
    assert_eq!(rig.host.adopted_run().map(|a| a.generation), Some(rig.alpha_pub), "adoption ownership stays");
    assert_eq!(rig.host.running().map(|r| r.instance), Some(rig.alpha_instance.clone()));
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(rig.alpha_port), "route stays on alpha");
    assert_eq!(models_on(rig.gw_port).await, vec!["alpha".to_string()]);
    assert!(rig.host.supervisor.status().await.is_none(), "no successor started on failed cleanup");
    assert_eq!(rig.alpha_runner.view().state, RunnerState::Stopping);

    // Let the old child exit and the watcher finish its cleanup once the fault window is over.
    let _ = c.post(format!("http://127.0.0.1:{}/shutdown", rig.alpha_port)).send().await;
    wait_until(
        || !plinth_engines::job::process_alive(rig.alpha_pid) && rig.alpha_runner.view().state == RunnerState::Stopped && port_free(rig.alpha_port) && plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_ok(),
        Duration::from_secs(20),
        "old cleanup completes",
    ).await;
    wait_until(|| rig.host.running().is_none() && rig.host.adopted_run().is_none() && rig.host.gateway.backend().is_none(), Duration::from_secs(10), "old publication clears").await;

    // The next request can switch normally now.
    let (s, _retry, v) = post(&c, &rig.base, "/v1/chat/completions", &json!({"model": "beta", "messages": [{"role": "user", "content": "hi"}]})).await;
    assert_eq!(s, 200, "after cleanup the switch succeeds: {v}");
    assert_eq!(v["seen_model"], "beta", "{v}");
    assert_eq!(rig.host.running().map(|r| r.model_name), Some("beta".to_string()));
    rig.host.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn adopted_run_is_not_evicted_when_switching_is_off_or_the_named_model_denies_auto_load() {
    let rig = rig(None).await;
    let c = client();
    let (s, _retry, v) = post(&c, &rig.base, "/plinth/v1/autoload", &json!({"switch_on_request": false})).await;
    assert_eq!((s, v["switch_on_request"].as_bool()), (200, Some(false)), "{v}");
    let (s, retry, v) = post(&c, &rig.base, "/v1/chat/completions", &json!({"model": "beta", "messages": [{"role": "user", "content": "hi"}]})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (409, Some("another_model_running")), "{v}");
    assert!(retry.is_none(), "{v}");
    assert!(plinth_engines::job::process_alive(rig.alpha_pid), "switching off must not stop the adopted run");
    assert_eq!(rig.host.adopted_run().map(|a| a.generation), Some(rig.alpha_pub));
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(rig.alpha_port));
    // A name that is not an allowed auto-load model is forwarded to the adopted model, not a reason to stop it.
    let (s, _retry, v) = post(&c, &rig.base, "/v1/chat/completions", &json!({"model": "something-else", "messages": [{"role": "user", "content": "hi"}]})).await;
    assert_eq!(s, 200, "{v}");
    assert!(plinth_engines::job::process_alive(rig.alpha_pid));
    assert_eq!(rig.host.adopted_run().map(|a| a.generation), Some(rig.alpha_pub));
    assert_eq!(models_on(rig.gw_port).await, vec!["alpha".to_string()]);
    let _ = rig.reg.stop_generation("alpha", rig.alpha_token).await;
    wait_until(|| rig.host.running().is_none(), Duration::from_secs(10), "cleanup").await;
    let _ = rig.dir;
    let _ = rig.lib;
    let _ = rig.alpha_model_path;
}

/// Codex r4968207048: while the gateway switch has stopped the old adopted alpha and beta is
/// ready but not yet published (`switch.probing`), a concurrent registry restart publishes
/// alpha2. The switch must not overwrite alpha2's publication without stopping it: either the
/// restart is serialized before the switch (alpha2 stopped/released before beta is published).
#[tokio::test(flavor = "multi_thread")]
async fn gateway_switch_probing_serializes_concurrent_registry_adoption_without_orphan() {
    let rig = rig(None).await;
    let c = client();
    let gate = rig.host.gate("switch.probing");
    let request = tokio::spawn({
        let (c, base) = (c.clone(), rig.base.clone());
        async move {
            post(&c, &base, "/v1/chat/completions", &json!({"model": "beta", "messages": [{"role": "user", "content": "hi"}]})).await
        }
    });
    gate.reached().await;
    assert!(rig.host.adopted_run().is_none(), "old alpha adoption was cleared before successor publish");
    let (a2_port, a2_pid, a2_token, a2_runner, a2_pub, _a2_instance) = start_alpha_with_registry(&rig).await;
    assert_eq!(rig.host.adopted_run().map(|a| a.generation), Some(a2_pub));
    gate.open();
    let (s, _retry, v) = request.await.unwrap();
    assert_eq!(s, 200, "gateway switch still succeeds on beta: {v}");
    assert_eq!(v["seen_model"], "beta", "{v}");
    let run = rig.host.running().expect("beta published");
    assert_eq!(run.model_name, "beta");
    let backend_port = rig.host.gateway.backend().map(|b| b.port);
    let models = models_on(rig.gw_port).await;
    let orphan_alive = plinth_engines::job::process_alive(a2_pid);
    let orphan_port = !port_free(a2_port);
    let orphan_lock = plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_err();
    let orphan_runner = a2_runner.view().state == RunnerState::Running;
    // Always clean up this test's own alpha2/beta before failing, so a red run leaves no child.
    if orphan_alive {
        let _ = rig.reg.stop_generation("alpha", a2_token).await;
        wait_until(|| !plinth_engines::job::process_alive(a2_pid), Duration::from_secs(15), "alpha2 cleanup").await;
    }
    rig.host.stop().await.unwrap();
    assert_eq!(backend_port, Some(run.port), "gateway route must be beta");
    assert_eq!(models, vec![run.alias.clone()], "gateway advertises beta");
    assert!(!orphan_alive, "ORPHAN: alpha2 child stayed alive after beta published (pid={a2_pid} port={a2_port})");
    assert!(!orphan_port, "ORPHAN: alpha2 port stayed bound after beta published");
    assert!(!orphan_lock, "ORPHAN: alpha2 model lock stayed held after beta published");
    assert!(!orphan_runner, "ORPHAN: alpha2 runner stayed Running after beta published");
}

/// The management API must stop the registry child, not merely clear the host's adopted page.
#[tokio::test(flavor = "multi_thread")]
async fn management_stop_after_adoption_releases_the_exact_runner() {
    let rig = rig(None).await;
    let c = client();
    let (status, _retry, body) = post(&c, &rig.base, "/plinth/v1/stop", &json!({})).await;
    assert_eq!(status, 200, "the real POST /plinth/v1/stop succeeds: {body}");
    assert!(process_stopped(rig.alpha_pid), "the adopted child was actually stopped");
    assert!(port_free(rig.alpha_port), "the adopted port was released");
    assert!(plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_ok(), "the adopted model lock was released");
    assert!(rig.host.adopted_run().is_none() && rig.host.running().is_none());
    assert!(rig.host.gateway.backend().is_none(), "the adopted route was cleared only after cleanup");
}

/// A failed management cleanup retains the exact adopted route and can be retried; it never
/// reports success while the old process still owns the model.
#[tokio::test(flavor = "multi_thread")]
async fn management_stop_failure_keeps_adopted_ownership_until_retry() {
    let rig = rig(Some(Duration::from_secs(4))).await;
    let c = client();
    let (status, _retry, body) = post(&c, &rig.base, "/plinth/v1/stop", &json!({})).await;
    assert_eq!(status, 500, "injected cleanup failure reaches the management caller: {body}");
    assert_eq!(body["error"]["type"].as_str(), Some("stop_failed"), "{body}");
    assert!(plinth_engines::job::process_alive(rig.alpha_pid), "failed cleanup leaves the child alone");
    assert!(!port_free(rig.alpha_port), "failed cleanup leaves the port owned");
    assert!(plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_err(), "failed cleanup leaves the model locked");
    assert_eq!(rig.host.adopted_run().map(|a| a.generation), Some(rig.alpha_pub), "adopted ownership is retained for retry");
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(rig.alpha_port), "the live route is retained");

    tokio::time::sleep(Duration::from_millis(4300)).await;
    let (retry_status, _retry_after, retry_body) = post(&c, &rig.base, "/plinth/v1/stop", &json!({})).await;
    assert_eq!(retry_status, 200, "the exact adopted stop succeeds after the fault window: {retry_body}");
    assert!(process_stopped(rig.alpha_pid));
    assert!(port_free(rig.alpha_port));
    assert!(plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_ok());
    assert!(rig.host.adopted_run().is_none() && rig.host.gateway.backend().is_none());

    // A late terminal event from the old alpha cannot stop or clear the successor.
    let (status, _retry, body) = post(&c, &rig.base, "/v1/chat/completions", &json!({"model": "beta", "messages": [{"role": "user", "content": "hi"}]})).await;
    assert_eq!(status, 200, "the successor starts only after the old cleanup released everything: {body}");
    assert_eq!(body["seen_model"], "beta", "{body}");
    assert_eq!(rig.host.running().map(|r| r.model_name), Some("beta".to_string()));
    rig.host.stop().await.expect("the successor itself stops normally");
}

/// Update and rollback confirmation applies to adopted ownership too. A refusal happens before
/// any build work and leaves the exact runner, route and model lock untouched.
#[tokio::test(flavor = "multi_thread")]
async fn update_and_rollback_refusal_preserve_the_adopted_run() {
    let rig = rig(None).await;
    let updater = Updater::new(rig.lib.clone(), &[], None).unwrap();
    let update = rig.host.update_engine(&updater, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::Refuse, &NoProgress).await;
    assert!(matches!(update, Err(plinth_engines::Error::AlreadyRunning { .. })), "update must name the live adopted model: {update:?}");
    let rollback = rig.host.rollback_engine(&updater, EngineId::LlamaCpp, IfRunning::Refuse).await;
    assert!(matches!(rollback, Err(plinth_engines::Error::AlreadyRunning { .. })), "rollback must name the live adopted model: {rollback:?}");
    assert_eq!(rig.host.adopted_run().map(|a| a.generation), Some(rig.alpha_pub));
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(rig.alpha_port));
    assert!(plinth_engines::job::process_alive(rig.alpha_pid));
    assert!(plinth_engines::mtp::maintenance_lock(&rig.alpha_lock_path).is_err());
    rig.manager.stop().await.expect("cleanup after the refusal checks");
}

/// Once the person authorizes build work, an adopted runner is really stopped before the
/// updater can touch its build. The isolated updater has no release source, so the later error
/// is expected; ownership and page synchronization must follow the stopped process, not that error.
#[tokio::test(flavor = "multi_thread")]
async fn permitted_update_and_rollback_stop_the_adopted_run_before_build_work() {
    let rig1 = rig(None).await;
    let updater = Updater::new(rig1.lib.clone(), &[], None).unwrap();
    let outcome = rig1.host.update_engine(&updater, EngineId::LlamaCpp, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await;
    assert!(outcome.as_ref().is_ok_and(|r| r.update_error.is_some()), "the isolated updater has no release source: {outcome:?}");
    assert!(process_stopped(rig1.alpha_pid), "update stopped the exact adopted child before failing");
    assert!(port_free(rig1.alpha_port) && plinth_engines::mtp::maintenance_lock(&rig1.alpha_lock_path).is_ok());
    assert!(rig1.host.adopted_run().is_none() && rig1.host.gateway.backend().is_none(), "the page/backend can now follow the genuinely stopped process");

    let rig2 = rig(None).await;
    let updater = Updater::new(rig2.lib.clone(), &[], None).unwrap();
    let outcome = rig2.host.rollback_engine(&updater, EngineId::LlamaCpp, IfRunning::StopUpdateRestart).await;
    assert!(outcome.is_err(), "the isolated library has no rollback source: {outcome:?}");
    assert!(process_stopped(rig2.alpha_pid), "rollback stopped the exact adopted child before failing");
    assert!(port_free(rig2.alpha_port) && plinth_engines::mtp::maintenance_lock(&rig2.alpha_lock_path).is_ok());
    assert!(rig2.host.adopted_run().is_none() && rig2.host.gateway.backend().is_none(), "rollback leaves no live adopted page to preserve");
}
