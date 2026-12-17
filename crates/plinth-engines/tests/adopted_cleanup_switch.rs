//! Real Windows child + loopback gateway regression for the adopted stop-failure switch
//! (r4965942975): after `CleanupStuck`, a successor switch must not orphan the old run; the
//! adoption stays owned and the switch only proceeds once the exact old runner stops and its
//! process, port and model lock are released.

mod common;

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{FakeAdapter, run_fake_engine};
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
use plinth_engines::runner::{RunnerFailure, RunnerState};
use plinth_engines::supervisor::StartOptions;
use plinth_engines::types::{Backend, BuildRef, EngineId, LaunchOptions, ModelFiles, Preset, PresetId, Tuning};

/// Re-run by common::FakeAdapter as the successor engine process.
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

fn own_model(dir: &Path, name: &str, file: &str) -> ModelFiles {
    let path = dir.join(file);
    std::fs::write(&path, b"GGUF").unwrap();
    ModelFiles { name: name.into(), shards: vec![path], total_bytes: 4, facts: Default::default(), companions: vec![] }
}

fn port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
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

fn fast() -> StartOptions {
    StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(25) }
}

#[tokio::test(flavor = "multi_thread")]
async fn cleanup_stuck_switch_keeps_ownership_and_waits_for_exact_stop_release() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let model_path = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    std::fs::write(&model_path, b"GGUF").unwrap();
    let lock_path = dir.join("model-alpha.gguf");
    let store = InstanceStore::new(&lib);
    store.put(&definition("alpha")).unwrap();
    let reg = InstanceRegistry::new(store, Arc::new(PortRegistry::new()));
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::with_config(helper(), FakeConfig { graceful_stop: false, ..Default::default() }));
    let prepared = prepared_for(&FakeEngine::new(helper()), &dir);

    let runner = reg.runner_handle("alpha").await.unwrap();
    // Deterministic fault window: the real child stays alive and its job query/terminate fails.
    runner.fail_next_job_query_for_tests(Duration::from_secs(4));
    runner.set_stop_confirm_margin_for_tests(Duration::from_millis(400));
    let hw = hardware();
    let p = preset();
    let events1 = runner.subscribe();
    let start_args = InstanceStart {
        engine: engine.clone(),
        prepared: &prepared,
        preset: &p,
        hw: &hw,
        locks: plinth_engines::mtp::lock_paths(&[dir.join("model-alpha.gguf")]).expect("model lock"),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let out1 = reg.start("alpha", start_args).await.expect("old adopted start publishes");
    let port1 = out1.port.expect("old port");
    let pid1 = out1.pid.expect("old pid");
    let token1 = runner.token();
    let gen1 = token1.generation;
    assert!(plinth_engines::job::process_alive(pid1));

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let gw_port = gw.addr().port();
    let host = Arc::new(EngineHost::new(lib.clone(), gw));
    let pub1 = host.adopt_runner_run(run_info("alpha", port1), gen1, runner.clone(), events1).expect("adopted");
    let old_instance = host.running().unwrap().instance;
    assert_eq!(host.metrics.model_status().state, ModelState::Ready);
    assert_eq!(models_on(gw_port).await, vec!["alpha".to_string()]);

    // The workspace stop fails as CleanupStuck and leaves the real child, port and model lock held.
    let failed = reg.stop_generation("alpha", token1).await.expect("a failed stop is an outcome");
    assert!(matches!(failed.error, Some(RunnerFailure::CleanupStuck { .. })), "stop must fail as CleanupStuck, got {:?}", failed.error);
    let v = runner.view();
    assert_eq!(v.state, RunnerState::Stopping);
    assert!(plinth_engines::job::process_alive(pid1));
    assert!(!port_free(port1));
    assert!(plinth_engines::mtp::maintenance_lock(&lock_path).is_err());
    let queue = reg.queue_handle("alpha").await.unwrap();
    assert_eq!(queue.acquire().await.err(), Some(plinth_engines::instances::registry::QueueRefusal::Stopping));
    assert_eq!(host.adopted_run().map(|a| a.generation), Some(pub1));
    assert_eq!(host.gateway.backend().map(|b| b.port), Some(port1));
    assert_eq!(host.metrics.model_status().state, ModelState::Ready);
    assert_eq!(host.metrics.model_status().instance.as_deref(), Some(old_instance.as_str()));

    // A successor switch must be refused while the adopted publication still owns a live process.
    let successor_model = own_model(&dir, "beta", "model-beta.gguf");
    let tried = host
        .switch_to(Arc::new(FakeAdapter::new(&host.library, "alpha")), &successor_model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &plinth_engines::adapter::NoProgress)
        .await;
    assert!(tried.is_err(), "BUG: successor started while the adopted old process still held port/lock: {tried:?}");
    assert_eq!(host.adopted_run().map(|a| a.generation), Some(pub1), "adoption ownership must be preserved");
    assert_eq!(host.running().map(|r| r.instance), Some(old_instance.clone()));
    assert_eq!(host.gateway.backend().map(|b| b.port), Some(port1));
    assert_eq!(host.metrics.model_status().state, ModelState::Ready);
    assert_eq!(host.metrics.model_status().instance.as_deref(), Some(old_instance.as_str()));
    assert!(plinth_engines::job::process_alive(pid1));
    assert!(!port_free(port1));
    assert!(plinth_engines::mtp::maintenance_lock(&lock_path).is_err());
    assert_eq!(models_on(gw_port).await, vec!["alpha".to_string()]);

    // Retrying the stop by the actual adopted identity still fails while the fault window holds:
    // ownership stays on the same publication and nothing is released early.
    let adopted = host.adopted_run().expect("still adopted");
    let retry = reg.stop_generation("alpha", adopted.runner_token()).await.expect("retry is an outcome");
    assert!(matches!(retry.error, Some(RunnerFailure::CleanupStuck { .. })), "retry must still fail while the fault window holds: {:?}", retry.error);
    assert_eq!(host.adopted_run().map(|a| a.generation), Some(pub1));
    assert_eq!(host.gateway.backend().map(|b| b.port), Some(port1));
    assert!(plinth_engines::job::process_alive(pid1));
    assert!(!port_free(port1));
    assert!(plinth_engines::mtp::maintenance_lock(&lock_path).is_err());

    // The old child exits on its own; its watcher finishes cleanup once the fault window ends.
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
    let _ = client.post(format!("http://127.0.0.1:{port1}/shutdown")).send().await;
    wait_until(
        || !plinth_engines::job::process_alive(pid1) && runner.view().state == RunnerState::Stopped && port_free(port1) && plinth_engines::mtp::maintenance_lock(&lock_path).is_ok(),
        Duration::from_secs(20),
        "old cleanup completes and releases process, port and lock",
    ).await;
    wait_until(
        || host.running().is_none() && host.adopted_run().is_none() && host.gateway.backend().is_none(),
        Duration::from_secs(10),
        "late old stop clears only its own adopted publication",
    ).await;

    // Only now, with old process/port/lock confirmed released, the successor switch succeeds.
    assert!(port_free(port1), "old port released before switch");
    assert!(plinth_engines::mtp::maintenance_lock(&lock_path).is_ok(), "old model lock released before switch");
    let rep = host
        .switch_to(Arc::new(FakeAdapter::new(&host.library, "alpha")), &successor_model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &plinth_engines::adapter::NoProgress)
        .await
        .expect("successor starts after the old run is fully released");
    let new_run = host.running().expect("successor published");
    assert_ne!(new_run.port, port1);
    assert_ne!(new_run.generation, pub1);
    assert_ne!(new_run.instance, old_instance);
    assert!(host.adopted_run().is_none());
    assert_eq!(host.metrics.model_status().state, ModelState::Ready);
    assert_eq!(host.metrics.model_status().instance.as_deref(), Some(new_run.instance.as_str()));
    assert_eq!(models_on(gw_port).await, vec!["alpha".to_string()]);
    assert!(plinth_engines::job::process_alive(pid1) == false);
    let _ = rep;
    host.stop().await.expect("successor stops");
}
