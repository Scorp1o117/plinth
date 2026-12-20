//! Real Windows fake-engine children + loopback gateway + concurrent supervisor event pump:
//! a late supervisor crash/stop after an adopted registry publication takes over must never
//! rewrite the adopted run's metrics state or publication identity.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{FakeAdapter, run_fake_engine};
use plinth_engines::adapter::NoProgress;
use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef as ContractModelRef, Prepared as ContractPrepared};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::host::{EngineHost, LoadOrigin, RunInfo};
use plinth_engines::instances::registry::InstanceStart;
use plinth_engines::instances::{EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams, ModelRef as InstanceModelRef};
use plinth_engines::library::Library;
use plinth_engines::metrics::ModelState;
use plinth_engines::port::PortRegistry;
use plinth_engines::supervisor::{InstanceState, StartOptions};
use plinth_engines::types::{Backend, BuildRef, EngineId, LaunchOptions, ModelFiles, Preset, PresetId, Tuning};

#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn helper() -> PathBuf {
    plinth_engines::contract::fake::helper_executable()
}

fn hardware() -> HardwareFacts {
    HardwareFacts { gpus: Vec::new(), ram_total_bytes: 16 << 30, ram_free_bytes: Some(8 << 30) }
}

fn preset() -> Preset {
    Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "test preset".into() }
}

fn fast() -> StartOptions {
    StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(25) }
}

fn prepared_for(engine: &FakeEngine, dir: &Path) -> ContractPrepared {
    let model_file = dir.join("model-alpha.gguf");
    std::fs::write(&model_file, b"GGUF").expect("tiny fake model file");
    let build: EngineBuild = engine.manifest().resolve(dir).expect("fake helper resolves");
    ContractPrepared {
        build,
        model: ContractModelRef { name: "contract-model".into(), format: ModelFormat::Gguf, files: vec![model_file], companions: Vec::new(), total_bytes: 4 },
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

fn definition(alias: &str) -> Instance {
    Instance::new(
        alias,
        None,
        EngineRef::no_build_selected(EngineId::LlamaCpp),
        InstanceModelRef { sha256: None, library_id: "owner/repo/rev/model.gguf".into(), name: "model.gguf".into(), size_bytes: 4, shards: 1 },
        LaunchParams::default(),
    )
}

fn run_info(alias: &str, port: u16) -> RunInfo {
    RunInfo {
        engine: EngineId::LlamaCpp,
        build: BuildRef { engine: EngineId::LlamaCpp, version: "test".into(), backend: Backend::Cpu },
        commit: None,
        model_name: "model.gguf".into(),
        model_path: PathBuf::from("model.gguf"),
        model_library_id: None,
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

fn supervisor_model(dir: &Path) -> ModelFiles {
    let path = dir.join("supervisor-model.gguf");
    std::fs::write(&path, b"GGUF").unwrap();
    ModelFiles { name: "supervisor".into(), shards: vec![path], total_bytes: 4, facts: Default::default(), companions: vec![] }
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

async fn models_on(port: u16) -> Vec<String> {
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
    let v: serde_json::Value = client.get(format!("http://127.0.0.1:{port}/v1/models")).send().await.expect("probe answers").json().await.expect("JSON");
    v["data"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect()).unwrap_or_default()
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
        let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
}

struct Rig {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    lib: Library,
    reg: InstanceRegistry,
    engine: Arc<dyn Engine>,
    prepared: ContractPrepared,
    host: Arc<EngineHost>,
    gw_port: u16,
}

async fn rig() -> Rig {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    store.put(&definition("alpha")).unwrap();
    let reg = InstanceRegistry::new(store, Arc::new(PortRegistry::new()));
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::with_config(helper(), FakeConfig::default()));
    let prepared = prepared_for(&FakeEngine::new(helper()), &dir);
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let gw_port = gw.addr().port();
    let host = Arc::new(EngineHost::new(lib.clone(), gw));
    Rig { _tmp: tmp, dir, lib, reg, engine, prepared, host, gw_port }
}

async fn start_supervisor(rig: &Rig) {
    let model = supervisor_model(&rig.dir);
    rig.host
        .switch_to(Arc::new(FakeAdapter::new(&rig.lib, "supervisor")), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress)
        .await
        .expect("supervisor start publishes");
    assert_eq!(rig.host.running().map(|r| r.alias), Some("supervisor".into()));
}

async fn start_adopted(rig: &Rig) -> (u64, u16, String, plinth_engines::runner::RunnerToken, Arc<plinth_engines::runner::InstanceRunner>) {
    let runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let hw = hardware();
    let p = preset();
    let args = InstanceStart {
        engine: rig.engine.clone(),
        prepared: &rig.prepared,
        preset: &p,
        hw: &hw,
        locks: plinth_engines::mtp::lock_paths(&[rig.dir.join("model-alpha.gguf")]).expect("model lock"),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let out = rig.reg.start("alpha", args).await.expect("adopted runner publishes");
    let port = out.port.unwrap();
    let token = runner.token();
    let gen = token.generation;
    let pub_id = rig.host.adopt_runner_run(run_info("alpha", port), gen, runner.clone(), events).expect("adopted publication");
    let instance = rig.host.running().unwrap().instance;
    wait_until(
        || rig.host.metrics.model_status().state == ModelState::Ready && rig.host.metrics.model_status().instance.as_deref() == Some(instance.as_str()),
        Duration::from_secs(5),
        "adopted metrics ready",
    ).await;
    (pub_id, port, instance, token, runner)
}

#[tokio::test(flavor = "multi_thread")]
async fn late_supervisor_stop_and_crash_never_pollute_adopted_metrics() {
    let rig = rig().await;

    // 1) A supervisor stop event emitted after the adopted takeover must not turn the adopted run Idle.
    start_supervisor(&rig).await;
    let (pub1, port1, instance1, token1, _runner1) = start_adopted(&rig).await;
    let stopped = rig.host.supervisor.stop().await.expect("old supervisor stop completes");
    assert_eq!(stopped.state, InstanceState::Stopping);
    tokio::time::sleep(Duration::from_millis(150)).await;
    let s = rig.host.metrics.model_status();
    assert_eq!(s.state, ModelState::Ready, "late supervisor Stopped polluted adopted metrics: {s:?}");
    assert_eq!(s.instance.as_deref(), Some(instance1.as_str()), "late supervisor event changed metrics instance: {s:?}");
    assert_eq!(rig.host.running().map(|r| r.generation), Some(pub1));
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(port1));
    assert_eq!(models_on(rig.gw_port).await, vec!["alpha".to_string()]);

    // Release the adopted run, then exercise a late supervisor crash on a fresh takeover.
    let stopped = rig.reg.stop_generation("alpha", token1).await.expect("adopted stop is an outcome");
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    wait_until(|| rig.host.running().is_none() && rig.host.adopted_run().is_none(), Duration::from_secs(10), "adopted1 clears").await;

    start_supervisor(&rig).await;
    let (pub2, port2, instance2, _token2, _runner2) = start_adopted(&rig).await;
    let sup_pid = rig.host.supervisor.status().await.expect("supervisor status").pid.expect("supervisor pid");
    assert!(plinth_engines::job::process_alive(sup_pid));
    kill_pid(sup_pid);
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if matches!(rig.host.supervisor.status().await.map(|s| s.state), Some(InstanceState::Crashed { .. })) {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for supervisor child crash");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(rig.host.adopted_run().is_some(), "adopted still present");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let s = rig.host.metrics.model_status();
    assert_eq!(s.state, ModelState::Ready, "late supervisor Crashed polluted adopted metrics: {s:?}");
    assert_eq!(s.instance.as_deref(), Some(instance2.as_str()), "late supervisor crash changed metrics instance: {s:?}");
    assert_eq!(rig.host.running().map(|r| r.generation), Some(pub2));
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(port2));
    assert_eq!(models_on(rig.gw_port).await, vec!["alpha".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_stop_supervisor_event_pump_and_adoption_preserve_adopted_metrics() {
    let rig = rig().await;
    start_supervisor(&rig).await;
    // Pause the old supervisor's exit watcher right after its root process exits, before its
    // terminal stop event is emitted: adoption happens while the stop is in flight.
    let gate = rig.host.supervisor.gate("engine.exited");
    let host2 = rig.host.clone();
    let stop_task = tokio::spawn(async move { host2.supervisor.stop().await });
    gate.reached().await;
    // The registry runner is started and adopted while the old supervisor's stop is still pending.
    let (pub_id, port, instance, _token, _runner) = start_adopted(&rig).await;
    assert_eq!(rig.host.metrics.model_status().state, ModelState::Ready);
    gate.open();
    stop_task.await.expect("stop task joins").expect("stop completes");
    // The late supervisor Stopped event races the event pump after adoption; the adopted state must win.
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(25)).await;
        let s = rig.host.metrics.model_status();
        assert_eq!(s.state, ModelState::Ready, "concurrent late supervisor event polluted adopted metrics: {s:?}");
        assert_eq!(s.instance.as_deref(), Some(instance.as_str()));
    }
    assert_eq!(rig.host.running().map(|r| r.generation), Some(pub_id));
    assert_eq!(rig.host.adopted_run().map(|a| a.generation), Some(pub_id));
    assert_eq!(rig.host.gateway.backend().map(|b| b.port), Some(port));
    assert_eq!(rig.host.gateway.backend_generation(), Some(pub_id));
    assert_eq!(models_on(rig.gw_port).await, vec!["alpha".to_string()]);
}
