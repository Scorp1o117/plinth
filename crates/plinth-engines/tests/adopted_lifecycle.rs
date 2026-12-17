//! Persistent regression for the adopted registry publication lifecycle (findings
//! r4963680026/r4963680040 and the same-scope lifecycle findings): real isolated Windows child
//! process (`plinth_fake_engine`), loopback gateway probes, exact run identity, cleanup on
//! crash/stop, resource release, stale-generation stop, and replacement isolation. No real engine,
//! no GPU, no model loading, no network beyond loopback.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{
    Engine, EngineBuild, ModelFormat, ModelRef as ContractModelRef, Prepared as ContractPrepared,
};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::host::{adopted_ended_reason, AdoptedRun, Ended, EngineHost, LoadOrigin, RunInfo};
use plinth_engines::instances::registry::InstanceStart;
use plinth_engines::instances::{
    EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams, ModelRef as InstanceModelRef,
};
use plinth_engines::library::Library;
use plinth_engines::port::PortRegistry;
use plinth_engines::runner::{InstanceView, RunnerEvent, RunnerState};
use plinth_engines::types::{Backend, BuildRef, EngineId, LaunchOptions, Preset, PresetId, Tuning};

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
    Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "test preset".into() }
}

fn prepared_for(engine: &FakeEngine, dir: &Path, alias: &str) -> ContractPrepared {
    let model_file = dir.join(format!("model-{alias}.gguf"));
    std::fs::write(&model_file, b"GGUF").expect("tiny fake model file");
    let build: EngineBuild = engine.manifest().resolve(dir).expect("fake helper resolves");
    ContractPrepared {
        build,
        model: ContractModelRef {
            name: "contract-model".into(),
            format: ModelFormat::Gguf,
            files: vec![model_file],
            companions: Vec::new(),
            total_bytes: 4,
        },
        options: LaunchOptions {
            alias: Some(alias.to_string()),
            context: Some(512),
            tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() },
            ..Default::default()
        },
        artifacts: BTreeMap::new(),
        fingerprint: "0".repeat(64),
    }
}

fn model_locks(dir: &Path, alias: &str) -> Vec<plinth_engines::mtp::FileLock> {
    plinth_engines::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))]).expect("model start lock")
}

fn definition(alias: &str) -> Instance {
    Instance::new(
        alias,
        None,
        EngineRef::no_build_selected(EngineId::LlamaCpp),
        InstanceModelRef {
            sha256: None,
            library_id: "owner/repo/rev/model.gguf".into(),
            name: "model.gguf".into(),
            size_bytes: 4,
            shards: 1,
        },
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

async fn start_alias(
    reg: &InstanceRegistry,
    engine: &Arc<dyn Engine>,
    prepared: &ContractPrepared,
    dir: &Path,
    alias: &str,
) -> plinth_engines::runner::RunnerOutcome {
    let hw = hardware();
    let preset = preset();
    let args = InstanceStart {
        engine: engine.clone(),
        prepared,
        preset: &preset,
        hw: &hw,
        locks: model_locks(dir, alias),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    reg.start(alias, args).await.expect("the start publishes")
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

async fn models_probe(gw_port: u16) -> Vec<String> {
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
    let v: serde_json::Value = client
        .get(format!("http://127.0.0.1:{gw_port}/v1/models"))
        .send()
        .await
        .expect("gateway loopback probe answers")
        .json()
        .await
        .expect("models JSON");
    v["data"]
        .as_array()
        .map(|a| a.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

fn port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn synthetic_crash(generation: u64) -> RunnerEvent {
    RunnerEvent::Crashed {
        view: InstanceView {
            alias: "alpha".into(),
            state: RunnerState::Failed,
            port: None,
            engine_alias: None,
            pid: None,
            pids: Vec::new(),
            run_dir: None,
            started_at: None,
            restart_attempts: 0,
            last_exit_line: Some("crashed".into()),
            last_exit_code: Some(7),
            cleanup_stuck: false,
            cleanup_active: None,
            published: false,
            generation,
        },
    }
}

struct Rig {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    lib: Library,
    reg: InstanceRegistry,
    engine: Arc<dyn Engine>,
    prepared: ContractPrepared,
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
    store.put(&definition("beta")).unwrap();
    let reg = InstanceRegistry::new(store, Arc::new(PortRegistry::new()));
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::with_config(helper(), FakeConfig::default()));
    let prepared = prepared_for(&FakeEngine::new(helper()), &dir, "alpha");
    Rig { _tmp: tmp, dir, lib, reg, engine, prepared }
}

#[tokio::test(flavor = "multi_thread")]
async fn adopted_run_serves_loopback_and_crash_clears_matching_publication_and_resources() {
    let rig = rig().await;
    let runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let out = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let port = out.port.expect("published port");
    let pid = out.pid.expect("published pid");
    assert!(plinth_engines::job::process_alive(pid));
    let gen = runner.view().generation;
    assert!(gen > 0, "the runner exposes its launch generation");

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let gw_port = gw.addr().port();
    let host = Arc::new(EngineHost::new(rig.lib.clone(), gw));
    let publication_generation = host
        .adopt_runner_run(run_info("alpha", port), gen, runner.clone(), events)
        .expect("the live registry run is adopted");
    assert_eq!(host.adopted_run().unwrap(), AdoptedRun { generation: publication_generation, alias: "alpha".into(), runner_generation: gen });
    assert_eq!(host.running().map(|r| (r.alias, r.port, r.generation)), Some(("alpha".into(), port, publication_generation)));
    assert_eq!(host.gateway.backend().map(|b| (b.alias, b.port)), Some(("alpha".into(), port)));
    assert_eq!(host.gateway.backend_generation(), Some(publication_generation));

    // Real loopback probe through the unified gateway to the fake child: /v1/models and a chat request.
    assert_eq!(models_probe(gw_port).await, vec!["alpha".to_string()]);
    let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(3)).build().unwrap();
    let chat: serde_json::Value = client
        .post(format!("http://127.0.0.1:{gw_port}/v1/chat/completions"))
        .json(&serde_json::json!({"model":"alpha","messages":[{"role":"user","content":"ping"}]}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(chat["choices"][0]["message"]["content"], "Hello from the fake engine.");

    // The process holds the model's shared lock, port and loopback route while it runs.
    let lock_path = rig.dir.join("model-alpha.gguf");
    assert!(plinth_engines::mtp::maintenance_lock(&lock_path).is_err(), "a running child holds the model lock");

    // Abnormal exit: kill the child process (never a real engine). The host watcher must clear the
    // exact publication and /v1 backend; the process, port and model lock are all released.
    kill_pid(pid);
    wait_until(
        || host.running().is_none() && host.gateway.backend().is_none() && host.adopted_run().is_none(),
        Duration::from_secs(10),
        "crash cleanup of host publication and gateway backend",
    ).await;
    wait_until(|| !plinth_engines::job::process_alive(pid), Duration::from_secs(10), "child exit").await;
    wait_until(|| port_free(port), Duration::from_secs(10), "port release").await;
    wait_until(|| plinth_engines::mtp::maintenance_lock(&lock_path).is_ok(), Duration::from_secs(10), "model lock release").await;
    assert!(models_probe(gw_port).await.is_empty(), "the cleared backend is no longer advertised");
    wait_until(|| runner.view().state == RunnerState::Failed, Duration::from_secs(10), "runner records the crash").await;
    assert_eq!(host.gateway.backend_generation(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_generation_isolates_replacements_and_late_old_events_never_clear_the_new_run() {
    let rig = rig().await;
    let runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events1 = runner.subscribe();
    let out1 = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let port1 = out1.port.unwrap();
    let pid1 = out1.pid.unwrap();
    let gen1 = runner.view().generation;

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let gw_port = gw.addr().port();
    let host = Arc::new(EngineHost::new(rig.lib.clone(), gw));
    let pub1 = host.adopt_runner_run(run_info("alpha", port1), gen1, runner.clone(), events1).unwrap();

    // Another registry instance never disturbs alpha's adopted publication.
    let beta_prepared = prepared_for(&FakeEngine::new(helper()), &rig.dir, "beta");
    let beta = start_alias(&rig.reg, &rig.engine, &beta_prepared, &rig.dir, "beta").await;
    assert!(beta.published);
    rig.reg.stop("beta").await.unwrap();
    assert_eq!(host.running().map(|r| r.port), Some(port1), "stopping another instance leaves the publication alone");
    assert_eq!(host.gateway.backend().map(|b| b.port), Some(port1));

    // A stop aimed at a different (newer) runner generation is refused and leaves the process running.
    let stale = rig.reg.stop_generation("alpha", gen1 + 999).await.expect("registry answers a refused stop as an outcome");
    assert!(stale.error.is_some(), "a stale-generation stop is refused, not applied");
    assert!(runner.view().is_published());
    assert!(plinth_engines::job::process_alive(pid1));
    assert_eq!(host.running().map(|r| r.generation), Some(pub1));

    // Explicit stop of the exact published generation releases process, port, lock and publication.
    let stopped = rig.reg.stop_generation("alpha", gen1).await.unwrap();
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    wait_until(|| host.running().is_none() && host.gateway.backend().is_none(), Duration::from_secs(10), "stop clears publication").await;
    wait_until(|| !plinth_engines::job::process_alive(pid1), Duration::from_secs(10), "stopped child exits").await;
    wait_until(|| port_free(port1), Duration::from_secs(10), "stopped port free").await;
    assert!(plinth_engines::mtp::maintenance_lock(&rig.dir.join("model-alpha.gguf")).is_ok());
    assert!(models_probe(gw_port).await.is_empty());

    // Same alias restarts on a new generation/port and is published again.
    let events2 = runner.subscribe();
    let out2 = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let port2 = out2.port.unwrap();
    let pid2 = out2.pid.unwrap();
    let gen2 = runner.view().generation;
    assert_ne!(gen2, gen1);
    let pub2 = host.adopt_runner_run(run_info("alpha", port2), gen2, runner.clone(), events2).unwrap();
    assert_eq!(host.running().map(|r| r.generation), Some(pub2));
    assert_eq!(host.gateway.backend().map(|b| b.port), Some(port2));
    assert_eq!(host.gateway.backend_generation(), Some(pub2));

    // Late event / clear from the old generation is ignored by identity, even with the same alias.
    let late = synthetic_crash(gen1);
    assert!(adopted_ended_reason(&late, gen2).is_none(), "an old-generation event is not terminal for the new launch");
    assert!(adopted_ended_reason(&synthetic_crash(gen2), gen2).is_some());
    assert!(!host.clear_adopted_generation(pub1, Ended::Stopped), "the old publication generation cannot clear the replacement");
    assert!(!host.clear_adopted_alias_generation("alpha", gen1, Ended::Stopped), "old runner generation cannot clear the replacement");
    assert_eq!(host.running().map(|r| r.generation), Some(pub2));
    assert_eq!(host.gateway.backend().map(|b| b.port), Some(port2));
    assert!(runner.view().is_published() && plinth_engines::job::process_alive(pid2));
    assert_eq!(models_probe(gw_port).await, vec!["alpha".to_string()]);

    // A stale stop for the old generation also leaves the newer same-alias process running.
    let stale2 = rig.reg.stop_generation("alpha", gen1).await.unwrap();
    assert!(stale2.error.is_some());
    assert_eq!(runner.view().generation, gen2);
    assert!(runner.view().is_published());

    let stopped2 = rig.reg.stop_generation("alpha", gen2).await.unwrap();
    assert!(stopped2.error.is_none(), "{:?}", stopped2.error);
    wait_until(|| host.running().is_none() && host.gateway.backend().is_none(), Duration::from_secs(10), "second stop clears publication").await;
    wait_until(|| !plinth_engines::job::process_alive(pid2), Duration::from_secs(10), "second child exits").await;
    wait_until(|| port_free(port2), Duration::from_secs(10), "second port free").await;
    assert!(plinth_engines::mtp::maintenance_lock(&rig.dir.join("model-alpha.gguf")).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_runner_is_not_adopted_and_a_normal_supervisor_backend_is_left_alone() {
    let rig = rig().await;
    let runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let out = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let gen = runner.view().generation;
    rig.reg.stop_generation("alpha", gen).await.unwrap();
    let _ = out.port;

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = Arc::new(EngineHost::new(rig.lib.clone(), gw));
    assert!(
        host.adopt_runner_run(run_info("alpha", 45123), gen, runner.clone(), events).is_none(),
        "a runner that already stopped cannot be published as running"
    );
    assert!(host.running().is_none());
    assert!(host.gateway.backend().is_none());

    // A normal (untagged) supervisor/gateway backend is not cleared by an adopted-generation clear.
    host.gateway.set_backend(Some(plinth_engines::gateway::ActiveBackend {
        port: 45123,
        alias: "supervisor-model".into(),
        native_messages: false,
        engine: Some(EngineId::LlamaCpp),
    }));
    assert!(!host.clear_adopted_generation(1, Ended::Stopped));
    assert_eq!(host.gateway.backend().map(|b| (b.alias, b.port)), Some(("supervisor-model".into(), 45123)));
    assert_eq!(host.gateway.backend_generation(), None);
}
