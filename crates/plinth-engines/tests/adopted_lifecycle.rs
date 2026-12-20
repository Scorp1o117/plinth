//! Persistent regression for the adopted registry publication lifecycle (findings
//! r4963680026/r4963680040 and the same-scope lifecycle findings): real isolated Windows child
//! process (`plinth_fake_engine`), loopback gateway probes, exact run identity, cleanup on
//! crash/stop, resource release, stale-generation stop, and replacement isolation. No real engine,
//! no GPU, no model loading, no network beyond loopback.

mod common;

use common::{process_gone, FakeAdapter};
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
use plinth_engines::supervisor::StartOptions;
use plinth_engines::host::{adopted_ended_reason, AdoptedRun, Ended, EngineHost, LoadOrigin, RunInfo};
use plinth_engines::instances::registry::InstanceStart;
use plinth_engines::instances::{
    EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams, ModelRef as InstanceModelRef,
};
use plinth_engines::library::Library;
use plinth_engines::metrics::ModelState;
use plinth_engines::port::PortRegistry;
use plinth_engines::runner::{InstanceView, RunnerEvent, RunnerState, RunnerToken};
use plinth_engines::types::{Backend, BuildRef, EngineId, LaunchOptions, ModelFiles, Preset, PresetId, Tuning};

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
            mmproj: None,
            build: None,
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
    assert_eq!(
        host.adopted_run().unwrap(),
        AdoptedRun { generation: publication_generation, alias: "alpha".into(), runner_generation: gen, runner_id: runner.id() }
    );
    assert_eq!(host.running().map(|r| (r.alias, r.port, r.generation)), Some(("alpha".into(), port, publication_generation)));
    assert_eq!(host.gateway.backend().map(|b| (b.alias, b.port)), Some(("alpha".into(), port)));
    assert_eq!(host.gateway.backend_generation(), Some(publication_generation));
    let monitor_status = host.metrics.model_status();
    assert_eq!(monitor_status.state, ModelState::Ready, "the monitor metrics state must show the adopted run as ready");
    assert_eq!(
        monitor_status.instance.as_deref(),
        host.running().as_ref().map(|r| r.instance.as_str()),
        "the metrics instance identity matches the published adopted run"
    );
    assert_eq!(monitor_status.alias.as_deref(), Some("alpha"));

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
    wait_until(|| process_gone(pid), Duration::from_secs(10), "child exit").await;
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
    let token1 = runner.token();
    let gen1 = token1.generation;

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
    let stale_token = RunnerToken { runner_id: token1.runner_id, generation: gen1 + 999 };
    let stale = rig.reg.stop_generation("alpha", stale_token).await.expect("registry answers a refused stop as an outcome");
    assert!(stale.error.is_some(), "a stale-generation stop is refused, not applied");
    assert!(runner.view().is_published());
    assert!(plinth_engines::job::process_alive(pid1));
    assert_eq!(host.running().map(|r| r.generation), Some(pub1));

    // Explicit stop of the exact published generation releases process, port, lock and publication.
    let stopped = rig.reg.stop_generation("alpha", token1).await.unwrap();
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    wait_until(|| host.running().is_none() && host.gateway.backend().is_none(), Duration::from_secs(10), "stop clears publication").await;
    wait_until(|| process_gone(pid1), Duration::from_secs(10), "stopped child exits").await;
    wait_until(|| port_free(port1), Duration::from_secs(10), "stopped port free").await;
    assert!(plinth_engines::mtp::maintenance_lock(&rig.dir.join("model-alpha.gguf")).is_ok());
    assert!(models_probe(gw_port).await.is_empty());

    // Same alias restarts on a new generation/port and is published again.
    let events2 = runner.subscribe();
    let out2 = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let port2 = out2.port.unwrap();
    let pid2 = out2.pid.unwrap();
    let token2 = runner.token();
    let gen2 = token2.generation;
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
    assert!(!host.clear_adopted_alias_generation("alpha", token1, Ended::Stopped), "old runner generation cannot clear the replacement");
    assert_eq!(host.running().map(|r| r.generation), Some(pub2));
    assert_eq!(host.gateway.backend().map(|b| b.port), Some(port2));
    assert!(runner.view().is_published() && plinth_engines::job::process_alive(pid2));
    assert_eq!(models_probe(gw_port).await, vec!["alpha".to_string()]);

    // A stale stop for the old generation also leaves the newer same-alias process running.
    let stale2 = rig.reg.stop_generation("alpha", token1).await.unwrap();
    assert!(stale2.error.is_some());
    assert_eq!(runner.view().generation, gen2);
    assert!(runner.view().is_published());

    let stopped2 = rig.reg.stop_generation("alpha", token2).await.unwrap();
    assert!(stopped2.error.is_none(), "{:?}", stopped2.error);
    wait_until(|| host.running().is_none() && host.gateway.backend().is_none(), Duration::from_secs(10), "second stop clears publication").await;
    wait_until(|| process_gone(pid2), Duration::from_secs(10), "second child exits").await;
    wait_until(|| port_free(port2), Duration::from_secs(10), "second port free").await;
    assert!(plinth_engines::mtp::maintenance_lock(&rig.dir.join("model-alpha.gguf")).is_ok());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dead_runner_is_not_adopted_and_a_normal_supervisor_backend_is_left_alone() {
    let rig = rig().await;
    let runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let out = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let token = runner.token();
    let gen = token.generation;
    rig.reg.stop_generation("alpha", token).await.unwrap();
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

/// Exact-stop regression: a stale generation stop for a newer same-runner launch is refused before
/// touching the queue, and a stale stop for a runner that was removed and recreated with the same
/// numeric generation never stops the recreated runner's live process.
#[tokio::test(flavor = "multi_thread")]
async fn refused_stale_stop_keeps_replacement_queue_and_recreated_runner_untouched() {
    let rig = rig().await;
    let old_runner = rig.reg.runner_handle("alpha").await.unwrap();
    let _out1 = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let old_token = old_runner.token();
    let gen1 = old_token.generation;
    let stop1 = rig.reg.stop_generation("alpha", old_token).await.unwrap();
    assert!(stop1.error.is_none(), "{:?}", stop1.error);

    let out2 = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let token2 = old_runner.token();
    let gen2 = token2.generation;
    let pid2 = out2.pid.unwrap();
    assert_ne!(gen1, gen2);
    let queue = rig.reg.queue_handle("alpha").await.unwrap();
    let stale_same_runner = rig.reg.stop_generation("alpha", old_token).await.unwrap();
    assert!(stale_same_runner.error.is_some(), "a stale generation stop is refused");
    assert!(queue.wall().is_none(), "a refused stale stop must not wall the replacement queue");
    let permit = queue.acquire().await.expect("the replacement queue still admits a request");
    drop(permit);
    assert!(plinth_engines::job::process_alive(pid2));

    let stop2 = rig.reg.stop_generation("alpha", token2).await.unwrap();
    assert!(stop2.error.is_none(), "{:?}", stop2.error);
    rig.reg.remove("alpha").await.unwrap();
    rig.reg.create(definition("alpha")).await.unwrap();
    let new_runner = rig.reg.runner_handle("alpha").await.unwrap();
    assert!(!Arc::ptr_eq(&old_runner, &new_runner));
    let out3 = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let new_token = new_runner.token();
    let new_gen = new_token.generation;
    let pid3 = out3.pid.unwrap();
    assert_eq!(new_gen, gen1, "the recreated runner restarts its numeric generation");
    assert_ne!(new_token.runner_id, old_token.runner_id, "the recreated runner has a new identity");
    let stale_recreated = rig.reg.stop_generation("alpha", old_token).await.unwrap();
    assert!(stale_recreated.error.is_some(), "the removed runner's stale stop must not stop the recreated runner");
    assert!(plinth_engines::job::process_alive(pid3), "the recreated runner's process is untouched");
    assert!(new_runner.view().is_published());
    let new_queue = rig.reg.queue_handle("alpha").await.unwrap();
    assert!(new_queue.wall().is_none(), "the recreated runner's queue is untouched");
    let stop3 = rig.reg.stop_generation("alpha", new_token).await.unwrap();
    assert!(stop3.error.is_none(), "{:?}", stop3.error);
}

/// A stale request/publication from a runner removed and recreated under the same alias (whose
/// numeric generation restarts at the same value) never stops, walls or clears the new runner's
/// process, queue, gateway publication or monitor state.
#[tokio::test(flavor = "multi_thread")]
async fn old_runner_identity_cannot_affect_recreated_runner_gateway_queue_or_monitor() {
    let rig = rig().await;
    let old_runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events1 = old_runner.subscribe();
    let out1 = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let old_token = old_runner.token();
    let old_gen = old_token.generation;
    let old_port = out1.port.unwrap();
    let old_pid = out1.pid.unwrap();
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let gw_port = gw.addr().port();
    let host = Arc::new(EngineHost::new(rig.lib.clone(), gw));
    let pub1 = host.adopt_runner_run(run_info("alpha", old_port), old_gen, old_runner.clone(), events1).unwrap();
    let old_instance = host.running().unwrap().instance;
    assert_eq!(host.metrics.model_status().instance.as_deref(), Some(old_instance.as_str()));
    let real_old = rig.reg.stop_generation("alpha", old_token).await.unwrap();
    assert!(real_old.error.is_none(), "{:?}", real_old.error);
    wait_until(|| host.running().is_none() && host.gateway.backend().is_none(), Duration::from_secs(10), "old publication clears").await;
    wait_until(|| process_gone(old_pid), Duration::from_secs(10), "old child exits").await;

    rig.reg.remove("alpha").await.unwrap();
    rig.reg.create(definition("alpha")).await.unwrap();
    let new_runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events2 = new_runner.subscribe();
    let out2 = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let new_token = new_runner.token();
    let new_port = out2.port.unwrap();
    let new_pid = out2.pid.unwrap();
    assert_eq!(new_token.generation, old_gen, "the recreated runner reuses the numeric generation");
    assert_ne!(new_token.runner_id, old_token.runner_id, "the runner identity differs");
    let pub2 = host.adopt_runner_run(run_info("alpha", new_port), new_token.generation, new_runner.clone(), events2).unwrap();
    let new_instance = host.running().unwrap().instance;
    assert_ne!(pub2, pub1);
    assert_ne!(new_instance, old_instance, "the adopted instance identity is unique per publication");
    assert_eq!(host.gateway.backend_generation(), Some(pub2));
    assert_eq!(host.metrics.model_status().state, ModelState::Ready);
    assert_eq!(host.metrics.model_status().instance.as_deref(), Some(new_instance.as_str()));

    // Stale identity-scoped operations and publication clears are all refused.
    let stale_stop = rig.reg.stop_generation("alpha", old_token).await.unwrap();
    assert!(stale_stop.error.is_some(), "stale recreated-runner stop is refused");
    assert!(!host.clear_adopted_generation(pub1, Ended::Stopped));
    assert!(!host.clear_adopted_alias_generation("alpha", old_token, Ended::Stopped));
    assert!(host.running().is_some());
    assert_eq!(host.gateway.backend_generation(), Some(pub2));
    assert_eq!(host.metrics.model_status().state, ModelState::Ready);
    assert_eq!(host.metrics.model_status().instance.as_deref(), Some(new_instance.as_str()));
    assert!(plinth_engines::job::process_alive(new_pid));
    let queue = rig.reg.queue_handle("alpha").await.unwrap();
    assert!(queue.wall().is_none(), "stale stop leaves the new queue open");
    let permit = queue.acquire().await.expect("new queue admits");
    drop(permit);
    assert_eq!(models_probe(gw_port).await, vec!["alpha".to_string()]);

    let stopped = rig.reg.stop_generation("alpha", new_token).await.unwrap();
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    wait_until(|| host.running().is_none() && host.gateway.backend().is_none(), Duration::from_secs(10), "new publication clears").await;
    wait_until(|| process_gone(new_pid), Duration::from_secs(10), "new child exits").await;
    wait_until(|| host.metrics.model_status().state != ModelState::Ready, Duration::from_secs(5), "monitor leaves ready").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn adopted_takeover_never_serves_previous_supervisor_bench_settings() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let rig = rig().await;
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let host = Arc::new(EngineHost::new(rig.lib.clone(), gw));
    host.set_adopted_registry(Some(rig.reg.clone()));

    let model_file = rig.dir.join("model-alpha.gguf");
    std::fs::write(&model_file, b"GGUF").unwrap();
    let model = ModelFiles {
        name: "alpha".into(),
        shards: vec![model_file],
        total_bytes: 4,
        facts: Default::default(),
        companions: vec![],
    };
    let mut adapter = FakeAdapter::new(&rig.lib, "alpha");
    adapter.llama = true;
    adapter.use_helper = true;
    host.switch_to(
        Arc::new(adapter),
        &model,
        &LaunchOptions::default(),
        PresetId::Balanced,
        &HardwareFacts::default(),
        &StartOptions {
            ready_timeout: Duration::from_secs(20),
            poll_interval: Duration::from_millis(25),
        },
        &plinth_engines::adapter::NoProgress,
    )
    .await
    .expect("the supervisor run publishes");
    let old = host.running().expect("supervisor run");
    assert_eq!(old.alias, "alpha");
    assert!(host.bench_settings(&old.instance).await.is_object());

    let runner = rig.reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let out = start_alias(&rig.reg, &rig.engine, &rig.prepared, &rig.dir, "alpha").await;
    let port = out.port.expect("adopted port");
    let token = runner.token();
    host.adopt_runner_run(run_info("alpha", port), token.generation, runner.clone(), events)
        .expect("the adopted publication replaces the supervisor publication");
    let new = host.running().expect("adopted run");
    assert_eq!(new.alias, "alpha", "same-name takeover");
    assert_ne!(new.instance, old.instance);
    assert_eq!(
        host.bench_settings(&old.instance).await,
        serde_json::Value::Null,
        "the replaced supervisor publication must not keep serving its old settings"
    );
    assert!(
        host.bench_settings(&new.instance).await.is_null(),
        "the adopted generation has no started llama settings of its own and must not inherit old supervisor ones"
    );
    let _ = rig.reg.stop("alpha").await;
    let _ = host.stop().await;
}
