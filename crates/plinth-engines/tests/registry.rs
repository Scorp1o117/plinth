//! The instance registry (`docs/instances-v1.md` sections 2, 4.1, 8): one runner per alias,
//! created from the store's definition, duplicate refusal, remove-while-running refusal, and
//! stop isolation.
//!
//! The gateway half (routing answers, `/v1/models`, the queue over HTTP) is tested in
//! `tests/gateway_instances.rs`; this file proves the registry itself through the fake engine,
//! with no gateway and no GPU.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use plinth_engines::contract::fake::{FakeConfig, FakeEngine, FakeHealth};
use plinth_engines::contract::{
    Capabilities, ContractResult, DeviceSet, Engine, EngineBuild, EngineManifest, Fut, Health,
    LaunchSpec, ModelFormat, ModelRef, Prepared, StopPlan,
};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::instances::registry::{InstanceStart, RouteKind, RouteOutcome};
use plinth_engines::instances::{
    EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams,
    ModelRef as InstanceModelRef, QueueParams,
};
use plinth_engines::library::Library;
use plinth_engines::port::PortRegistry;
use plinth_engines::runner::{FileLock, RunnerState};
use plinth_engines::types::{Backend, LaunchOptions, Preset, PresetId};

fn helper() -> PathBuf {
    if let Some(path) = std::env::var_os("PLINTH_FAKE_ENGINE") {
        return PathBuf::from(path);
    }
    option_env!("CARGO_BIN_EXE_plinth_fake_engine")
        .map(PathBuf::from)
        .unwrap_or_else(plinth_engines::contract::fake::helper_executable)
}

/// A fake engine whose launch can be held at one exact point, so a test can make a start race
/// another lifecycle operation without depending on filesystem timing.
struct BlockingLaunchEngine {
    inner: FakeEngine,
    entered: mpsc::Sender<()>,
    release: StdMutex<mpsc::Receiver<()>>,
    first_launch: std::sync::atomic::AtomicBool,
}

impl Engine for BlockingLaunchEngine {
    fn manifest(&self) -> &EngineManifest {
        self.inner.manifest()
    }

    fn capabilities(&self, build: &EngineBuild, hw: &HardwareFacts) -> Capabilities {
        self.inner.capabilities(build, hw)
    }

    fn device_set(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        self.inner.device_set(prepared, hw)
    }

    fn device_set_readonly(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        self.inner.device_set_readonly(prepared, hw)
    }

    fn launch(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        if self.first_launch.swap(false, std::sync::atomic::Ordering::SeqCst) {
            let _ = self.entered.send(());
            let release = self.release.lock().unwrap_or_else(|p| p.into_inner());
            let _ = release.recv();
        }
        self.inner.launch(prepared, preset, hw, port)
    }

    fn health<'a>(&'a self, spec: &'a LaunchSpec) -> Fut<'a, Health> {
        self.inner.health(spec)
    }

    fn stop(&self, spec: &LaunchSpec) -> Option<StopPlan> {
        self.inner.stop(spec)
    }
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

/// One prepared plan for the fake engine, with the model alias the endpoint will carry.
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

fn model_locks(dir: &Path, alias: &str) -> Vec<FileLock> {
    plinth_engines::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))])
        .expect("the model's start lock")
}

fn definition(alias: &str, model_alias: Option<&str>) -> Instance {
    Instance::new(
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
    )
}

fn registry(dir: &Path, ports: Arc<PortRegistry>) -> InstanceRegistry {
    let lib = Library::new(dir.join("lib"));
    // The model the definitions name (`owner/repo/rev/model.gguf`): section 1.3 resolves every
    // start's identity from it, so a library without it starts nothing.
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    // Two definitions on disk before the registry opens: it must load both (stopped).
    for def in [
        definition("default", Some("Qwen3-0.6B-Q8_0")),
        definition("coder", Some("coder-1.7B")),
    ] {
        store.put(&def).expect("a valid definition");
    }
    InstanceRegistry::new(store, ports)
}

async fn start_alias_with<'a>(
    reg: &InstanceRegistry,
    engine: &Arc<dyn Engine>,
    prepared: &Prepared,
    dir: &Path,
    alias: &str,
) -> plinth_engines::runner::RunnerOutcome {
    let args = InstanceStart {
        engine: engine.clone(),
        prepared,
        preset: &preset(),
        hw: &hardware(),
        locks: model_locks(dir, alias),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    reg.start(alias, args).await.expect("the start publishes")
}

async fn start_alias(
    reg: &InstanceRegistry,
    engine: &Arc<dyn Engine>,
    prepared: &Prepared,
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

async fn chat(port: u16, model: &str) -> std::result::Result<serde_json::Value, reqwest::Error> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()?
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .json(
            &serde_json::json!({"model": model, "messages": [{"role": "user", "content": "ping"}]}),
        )
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
}

async fn wait_until(mut check: impl FnMut() -> bool, within: Duration, what: &str) {
    let deadline = Instant::now() + within;
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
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
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn create_refuses_duplicates_and_remove_refuses_a_running_instance() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports.clone());

    // Both definitions loaded stopped; the one map routes both names of each.
    let map = reg.snapshot().await;
    assert_eq!(map.len(), 2);
    assert_eq!(
        map.route_model(Some("coder-1.7B")),
        RouteOutcome::Instance {
            alias: "coder".into(),
            kind: RouteKind::Id
        }
    );
    assert!(reg.runner_handle("default").await.is_some());
    assert!(reg.runner_handle("coder").await.is_some());
    assert_ne!(
        Arc::as_ptr(&reg.runner_handle("default").await.unwrap()),
        Arc::as_ptr(&reg.runner_handle("coder").await.unwrap()),
        "one runner per alias, never a shared one"
    );

    // Duplicate alias and duplicate model_alias are both refused, before anything is written.
    let dup_alias = reg
        .create(definition("coder", Some("other")))
        .await
        .unwrap_err();
    assert_eq!(dup_alias.status, 409);
    assert_eq!(dup_alias.code, "instance_alias_conflict");
    let dup_model = reg
        .create(definition("third", Some("coder-1.7B")))
        .await
        .unwrap_err();
    assert_eq!(dup_model.status, 409);
    assert_eq!(dup_model.code, "instance_alias_conflict");
    assert!(
        reg.runner_handle("third").await.is_none(),
        "a refused create left no runner"
    );
    assert_eq!(
        reg.snapshot().await.len(),
        2,
        "a refused create left the map untouched"
    );

    // A fresh create is visible to the very next routing read (read-your-writes, section 4.1).
    reg.create(definition("scribe", Some("scribe-3b")))
        .await
        .expect("a fresh alias");
    // The reverse cross-collision: a new instance alias may not take an existing
    // model_alias (section 4.1: one id, one owner), and the refusal changes neither the
    // original record nor its route.
    let scribe = reg.store().get("scribe").expect("scribe's definition");
    let scribe_path = reg.store().path("scribe").expect("scribe's path");
    let scribe_bytes = std::fs::read(&scribe_path).expect("scribe's file");
    let reverse = reg
        .create(definition("scribe-3b", Some("other")))
        .await
        .unwrap_err();
    assert_eq!(reverse.status, 409);
    assert_eq!(reverse.code, "instance_alias_conflict");
    assert_eq!(
        reverse.params.get("alias").and_then(|v| v.as_str()),
        Some("scribe-3b")
    );
    assert_eq!(
        reverse.params.get("other").and_then(|v| v.as_str()),
        Some("scribe")
    );
    assert!(
        reg.runner_handle("scribe-3b").await.is_none(),
        "a refused create left no runner for the taken model_alias"
    );
    assert!(
        !reg.store().exists("scribe-3b"),
        "a refused create wrote no definition"
    );
    assert_eq!(
        reg.store().get("scribe").expect("scribe still readable"),
        scribe,
        "the refused create did not edit the original record"
    );
    assert_eq!(
        std::fs::read(&scribe_path).expect("scribe's file still readable"),
        scribe_bytes,
        "the refused create did not rewrite the original file"
    );
    let map = reg.snapshot().await;
    assert_eq!(
        map.route_model(Some("scribe-3b")),
        RouteOutcome::Instance {
            alias: "scribe".into(),
            kind: RouteKind::Id
        }
    );
    assert_eq!(map.len(), 3);

    // Remove a stopped instance: gone from the map in the same acknowledgement.
    reg.remove("scribe")
        .await
        .expect("a stopped instance removes");
    let map = reg.snapshot().await;
    assert_eq!(map.len(), 2);
    assert_eq!(
        map.route_model(Some("scribe-3b")),
        RouteOutcome::NotFound {
            id: "scribe-3b".into(),
            known: map.known_ids()
        }
    );
    assert!(reg.runner_handle("scribe").await.is_none());
    let gone = reg.remove("scribe").await.unwrap_err();
    assert_eq!(gone.code, "instance_unknown");

    // Start coder through the registry: remove now refuses without stopping it.
    let concrete = FakeEngine::new(helper());
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::new(helper()));
    let prepared = prepared_for(&concrete, dir.path(), "coder");
    let out = start_alias(&reg, &engine, &prepared, dir.path(), "coder").await;
    assert!(out.published, "coder publishes: {:?}", out.error);
    let running = reg.remove("coder").await.unwrap_err();
    assert_eq!(running.status, 409);
    assert_eq!(running.code, "instance_running");
    assert_eq!(running.params["alias"], serde_json::json!("coder"));
    assert_eq!(running.params["state"], serde_json::json!("running"));
    // The runner is untouched: still running, still serving on its port.
    let handle = reg.runner_handle("coder").await.expect("coder's runner");
    assert_eq!(handle.view().state, RunnerState::Running);
    let port = out.port.expect("a published port");
    let v = chat(port, "coder-1.7B").await.expect("coder still serves");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );

    // Stop it, then remove succeeds.
    let stopped = reg.stop("coder").await.expect("stop");
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    let coder_handle = reg.runner_handle("coder").await.expect("coder's runner");
    wait_until(
        || coder_handle.view().state == RunnerState::Stopped,
        Duration::from_secs(15),
        "coder to be stopped",
    )
    .await;
    reg.remove("coder")
        .await
        .expect("a stopped instance removes");
    assert!(reg.runner_handle("coder").await.is_none());
    assert_eq!(reg.snapshot().await.len(), 1);
    assert!(!reg.store().exists("coder"), "the definition file is gone");
    let _ = Backend::Cpu;
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_is_refused_while_a_start_is_inside_launch_preparation() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports);

    let concrete = FakeEngine::new(helper());
    let prepared = prepared_for(&concrete, dir.path(), "coder");
    let locks = model_locks(dir.path(), "coder");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let engine: Arc<dyn Engine> = Arc::new(BlockingLaunchEngine {
        inner: FakeEngine::new(helper()),
        entered: entered_tx,
        release: StdMutex::new(release_rx),
        first_launch: std::sync::atomic::AtomicBool::new(true),
    });

    let start_reg = reg.clone();
    let start_task = tokio::spawn(async move {
        let hw = hardware();
        let preset = preset();
        start_reg
            .start(
                "coder",
                InstanceStart {
                    engine,
                    prepared: &prepared,
                    preset: &preset,
                    hw: &hw,
                    locks,
                    ready_timeout: Some(Duration::from_secs(20)),
                    poll_interval: Some(Duration::from_millis(25)),
                },
            )
            .await
    });

    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(10)))
        .await
        .expect("the entered wait joins")
        .expect("the start reached the engine's launch construction");
    assert_eq!(
        reg.runner_handle("coder").await.expect("coder's runner").view().state,
        RunnerState::Stopped,
        "the child has not been spawned yet, so the runner still reports stopped"
    );

    let removal = reg.remove("coder").await;
    release_tx.send(()).expect("let the launch continue");
    let started = start_task
        .await
        .expect("the start task joins")
        .expect("the start publishes");
    assert!(started.published, "{:?}", started.error);

    if removal.is_ok() {
        // If this regression fails, the removed entry leaves no route through which to stop the
        // child. Ask the fake helper itself to exit so the failure does not leak it either.
        if let Some(port) = started.port {
            let _ = reqwest::Client::builder()
                .timeout(Duration::from_secs(2))
                .no_proxy()
                .build()
                .expect("client")
                .post(format!("http://127.0.0.1:{port}/shutdown"))
                .send()
                .await;
        }
    } else {
        let stopped = reg.stop("coder").await.expect("stop coder");
        assert!(stopped.error.is_none(), "{:?}", stopped.error);
    }

    let removal = removal.expect_err("remove must refuse while a start is in progress");
    assert_eq!(removal.status, 409);
    assert_eq!(removal.code, "instance_running");
    assert_eq!(removal.params["state"], serde_json::json!("starting"));
    assert!(reg.runner_handle("coder").await.is_some(), "the entry was not removed");
    assert!(reg.store().exists("coder"), "the definition file was not removed");
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_waits_for_a_start_inside_launch_preparation_and_stops_the_publish() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports);

    let concrete = FakeEngine::new(helper());
    let prepared = prepared_for(&concrete, dir.path(), "coder");
    let locks = model_locks(dir.path(), "coder");
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let engine: Arc<dyn Engine> = Arc::new(BlockingLaunchEngine {
        inner: FakeEngine::new(helper()),
        entered: entered_tx,
        release: StdMutex::new(release_rx),
        first_launch: std::sync::atomic::AtomicBool::new(true),
    });

    let start_reg = reg.clone();
    let start_task = tokio::spawn(async move {
        let hw = hardware();
        let preset = preset();
        start_reg
            .start(
                "coder",
                InstanceStart {
                    engine,
                    prepared: &prepared,
                    preset: &preset,
                    hw: &hw,
                    locks,
                    ready_timeout: Some(Duration::from_secs(20)),
                    poll_interval: Some(Duration::from_millis(25)),
                },
            )
            .await
    });
    tokio::task::spawn_blocking(move || entered_rx.recv_timeout(Duration::from_secs(10)))
        .await
        .expect("the entered wait joins")
        .expect("the start reached the engine's launch construction");

    let stop_reg = reg.clone();
    let (stop_done_tx, stop_done_rx) = mpsc::channel();
    let stop_task = tokio::spawn(async move {
        let outcome = stop_reg.stop("coder").await;
        let _ = stop_done_tx.send(());
        outcome
    });
    let answered_early = stop_done_rx.recv_timeout(Duration::from_millis(200)).is_ok();
    release_tx.send(()).expect("let the launch continue");

    let started = start_task
        .await
        .expect("the start task joins")
        .expect("the start publishes");
    assert!(started.published, "{:?}", started.error);
    let stopped = stop_task
        .await
        .expect("the stop task joins")
        .expect("the stop answers");
    if answered_early {
        // The no-op stop this regression catches leaves the child running. Stop it now through the
        // registry so the failing test does not leak it either.
        let cleanup = reg.stop("coder").await.expect("cleanup stop");
        assert!(cleanup.error.is_none(), "{:?}", cleanup.error);
        panic!("stop answered before the blocked start had finished");
    }
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    assert_eq!(
        reg.runner_handle("coder").await.expect("coder's runner").view().state,
        RunnerState::Stopped
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_is_refused_while_a_crash_restart_is_pending() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports);

    // Give coder a two-second crash restart backoff. The registry refresh is part of the normal
    // file-watching path: the definition on disk is the same definition the start later reads.
    let mut def = reg.store().get("coder").expect("coder's definition");
    def.restart = plinth_engines::instances::RestartPolicy {
        mode: plinth_engines::instances::RestartMode::OnFailure,
        max_attempts: 1,
        backoff_secs: vec![2],
    };
    reg.store().put(&def).expect("write the restart policy");
    assert!(reg.refresh().await, "the edited definition is picked up");
    assert_eq!(
        reg.get("coder").await.expect("coder").definition.restart.backoff_secs,
        vec![2],
        "the running entry reads the edited restart policy"
    );

    let concrete = FakeEngine::new(helper());
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::new(helper()));
    let prepared = prepared_for(&concrete, dir.path(), "coder");
    let out = start_alias(&reg, &engine, &prepared, dir.path(), "coder").await;
    assert!(out.published, "coder publishes: {:?}", out.error);
    let handle = reg.runner_handle("coder").await.expect("coder's runner");
    let pid1 = handle.view().pid.expect("the first launch's pid");

    kill_pid(pid1);
    wait_until(
        || handle.view().state == RunnerState::Failed,
        Duration::from_secs(10),
        "the crash to be recorded",
    )
    .await;
    let run1 = handle.view().run_dir.clone().expect("the crashed launch's run folder");
    wait_until(
        || std::fs::read_to_string(run1.join("stderr.log"))
            .unwrap_or_default()
            .contains("restart attempt 1 of 1 after 2s"),
        Duration::from_secs(5),
        "the first restart to use the configured first backoff",
    )
    .await;

    let removal = reg.remove("coder").await;
    if removal.is_ok() {
        // The watcher still owns the launch even though the registry entry is gone. Prove that
        // it can relaunch detached, then kill the detached child so the failing regression does
        // not leak it.
        wait_until(
            || handle.view().pid.is_some_and(|pid| pid != pid1),
            Duration::from_secs(5),
            "the pending crash restart to relaunch detached",
        )
        .await;
        if let Some(pid) = handle.view().pid {
            kill_pid(pid);
        }
        panic!("remove succeeded while a crash restart was still pending");
    }

    let removal = removal.expect_err("remove must refuse while a crash restart is pending");
    assert_eq!(removal.status, 409);
    assert_eq!(removal.code, "instance_running");
    assert!(reg.runner_handle("coder").await.is_some(), "the entry was not removed");
    assert!(reg.store().exists("coder"), "the definition file was not removed");

    // Let the pending restart spawn, then kill it. The restart cap is already used, so its own
    // watcher records the exit and cleans the launch up without leaking the child.
    wait_until(
        || handle.view().pid.is_some_and(|pid| pid != pid1),
        Duration::from_secs(10),
        "the pending crash restart to spawn",
    )
    .await;
    if let Some(pid) = handle.view().pid {
        kill_pid(pid);
    }
    wait_until(
        || handle.view().pid.is_none(),
        Duration::from_secs(10),
        "the capped restart to clean up",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_a_leaves_b_serving_through_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports.clone());

    let concrete = FakeEngine::with_config(
        helper(),
        FakeConfig {
            chat_text: "Hello from the fake engine.".into(),
            ..FakeConfig::default()
        },
    );
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::with_config(
        helper(),
        FakeConfig {
            chat_text: "Hello from the fake engine.".into(),
            ..FakeConfig::default()
        },
    ));
    let pa = prepared_for(&concrete, dir.path(), "default");
    let pc = prepared_for(&concrete, dir.path(), "coder");

    let out_a = start_alias(&reg, &engine, &pa, dir.path(), "default").await;
    let out_c = start_alias(&reg, &engine, &pc, dir.path(), "coder").await;
    assert!(out_a.published && out_c.published, "{out_a:?} {out_c:?}");
    let (port_a, port_c) = (out_a.port.unwrap(), out_c.port.unwrap());
    assert_ne!(port_a, port_c);

    let v = chat(port_a, "default").await.expect("default serves");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );
    let v = chat(port_c, "coder").await.expect("coder serves");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );

    // Stop default while coder runs: coder's next request still succeeds, default's port is
    // released and its queue is walled, coder's queue and map entry are untouched.
    let stopped = reg.stop("default").await.expect("stop default");
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    let default_handle = reg
        .runner_handle("default")
        .await
        .expect("default's runner");
    wait_until(
        || default_handle.view().state == RunnerState::Stopped,
        Duration::from_secs(15),
        "default to stop",
    )
    .await;
    let v = chat(port_c, "coder")
        .await
        .expect("coder still serves after default stopped");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );
    assert_eq!(
        reg.runner_handle("coder").await.unwrap().view().state,
        RunnerState::Running
    );
    assert_eq!(
        reg.snapshot().await.len(),
        2,
        "stopping never removes a map entry"
    );

    let stopped_c = reg.stop("coder").await.expect("stop coder");
    assert!(stopped_c.error.is_none(), "{:?}", stopped_c.error);
}

#[tokio::test(flavor = "multi_thread")]
async fn external_edit_and_unparsable_file_follow_the_visibility_guard() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports);
    assert_eq!(reg.snapshot().await.len(), 2);

    // A hand edit of coder's model_alias is picked up by the next refresh: the new id routes,
    // the old one does not, and both agree with the listing (the same map object).
    let mut edited = reg.store().get("coder").expect("coder's definition");
    edited.model_alias = Some("coder-2".into());
    reg.store().put(&edited).expect("the hand edit writes");
    assert!(reg.refresh().await, "a changed stat rebuilds the map");
    let map = reg.snapshot().await;
    assert_eq!(
        map.route_model(Some("coder-2")),
        RouteOutcome::Instance {
            alias: "coder".into(),
            kind: RouteKind::Id
        }
    );
    assert_eq!(
        map.route_model(Some("coder-1.7B")),
        RouteOutcome::NotFound {
            id: "coder-1.7B".into(),
            known: map.known_ids()
        }
    );
    assert!(!reg.refresh().await, "no stat change, no rebuild");

    // A file truncated mid-write keeps the previous map serving for that alias (section 1.5):
    // coder keeps routing on coder-2, default is untouched, nothing is rewritten.
    let path = reg.store().path("coder").unwrap();
    let good = std::fs::read(&path).unwrap();
    std::fs::write(&path, &good[..good.len() / 2]).expect("truncate");
    let _ = reg.refresh().await;
    let map = reg.snapshot().await;
    assert_eq!(
        map.route_model(Some("coder-2")),
        RouteOutcome::Instance {
            alias: "coder".into(),
            kind: RouteKind::Id
        },
        "the half-written record never became a map"
    );
    assert_eq!(map.len(), 2);
    // Completing the write swaps the new map in one step.
    std::fs::write(&path, &good).expect("complete the write");
    // mtime may not move within one filesystem tick; force a size change back and forth.
    let bigger = format!("{}\n", String::from_utf8_lossy(&good));
    std::fs::write(&path, bigger.as_bytes()).expect("a different size");
    assert!(reg.refresh().await, "the completed write rebuilds");
    let map = reg.snapshot().await;
    assert_eq!(
        map.route_model(Some("coder-2")),
        RouteOutcome::Instance {
            alias: "coder".into(),
            kind: RouteKind::Id
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_definition_for_a_new_alias_appears_on_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports);
    // Written behind the registry's back (the CLI-with-no-gateway case, section 4.1).
    reg.store()
        .put(&definition("scribe", Some("scribe-3b")))
        .expect("put");
    assert!(reg.refresh().await);
    let map = reg.snapshot().await;
    assert_eq!(map.len(), 3);
    assert_eq!(
        map.route_model(Some("scribe")),
        RouteOutcome::Instance {
            alias: "scribe".into(),
            kind: RouteKind::Id
        }
    );
    assert!(reg.runner_handle("scribe").await.is_some());
    let _ = QueueParams::default();
}

/// Two independent libraries in one process, each with a `shared` definition but its own model_alias:
/// changes to A's definition (hand edit/refresh, remove, recreate) leave B's file bytes, store query,
/// stopped state and routing map untouched. Pure registry only: no gateway, engine start or child process.
#[tokio::test(flavor = "multi_thread")]
async fn two_libraries_keep_the_same_alias_and_different_model_alias_isolated() {
    let dir_a = tempfile::tempdir().unwrap();
    let dir_b = tempfile::tempdir().unwrap();
    let lib_a = library_with_model(dir_a.path(), b"GGUF");
    let lib_b = library_with_model(dir_b.path(), b"GGUF");
    let store_a = InstanceStore::new(&lib_a);
    let store_b = InstanceStore::new(&lib_b);
    let reg_a = InstanceRegistry::new(store_a.clone(), Arc::new(PortRegistry::new()));
    let reg_b = InstanceRegistry::new(store_b.clone(), Arc::new(PortRegistry::new()));

    let a = reg_a.create(definition("shared", Some("shared-a"))).await.expect("A's shared definition");
    let b = reg_b.create(definition("shared", Some("shared-b"))).await.expect("B's shared definition");
    assert_eq!((a.alias.as_str(), a.model_alias.as_deref()), ("shared", Some("shared-a")), "{a:?}");
    assert_eq!((b.alias.as_str(), b.model_alias.as_deref()), ("shared", Some("shared-b")), "{b:?}");

    let b_path = store_b.path("shared").expect("B's definition path");
    let b_bytes = std::fs::read(&b_path).expect("B's definition bytes");
    let b_definition = store_b.get("shared").expect("B's definition query");
    let b_runner_token = reg_b.runner_handle("shared").await.expect("B's runner").token();
    let b_live = reg_b.get("shared").await.expect("B's live entry");
    assert_eq!((b_live.view.state, b_live.view.published, b_live.view.pid, b_live.view.port), (RunnerState::Stopped, false, None, None), "{b_live:?}");
    let b_map = reg_b.snapshot().await;
    let b_entries = b_map.entries().to_vec();
    let b_known = b_map.known_ids();
    assert_eq!(b_known.len(), 2, "{b_known:?}");
    assert_eq!(b_known[0].as_str(), "shared", "{b_known:?}");
    assert_eq!(b_known[1].as_str(), "shared-b", "{b_known:?}");
    let b_route_shared = b_map.route_model(Some("shared"));
    let b_route_alias = b_map.route_model(Some("shared-b"));
    let b_route_empty = b_map.route_model(None);
    assert_eq!(b_route_shared, RouteOutcome::Instance { alias: "shared".into(), kind: RouteKind::Id });
    assert_eq!(b_route_alias, RouteOutcome::Instance { alias: "shared".into(), kind: RouteKind::Id });
    assert_eq!(b_route_empty, RouteOutcome::Instance { alias: "shared".into(), kind: RouteKind::Default });

    // A lifecycle step 1: hand edit A's definition, refresh A's map.
    let mut edited = store_a.get("shared").expect("A's definition before edit");
    edited.model_alias = Some("shared-a2".into());
    store_a.put(&edited).expect("A's edit writes");
    assert!(reg_a.refresh().await, "A's edit rebuilds A's map");
    let map_a = reg_a.snapshot().await;
    let known_a = map_a.known_ids();
    assert_eq!(known_a.len(), 2, "{known_a:?}");
    assert_eq!(known_a[0].as_str(), "shared", "{known_a:?}");
    assert_eq!(known_a[1].as_str(), "shared-a2", "{known_a:?}");
    assert_eq!(reg_a.get("shared").await.unwrap().definition.model_alias.as_deref(), Some("shared-a2"));
    assert_eq!(std::fs::read(&b_path).unwrap(), b_bytes, "editing A must not rewrite B's definition bytes");
    assert_eq!(store_b.get("shared").unwrap(), b_definition, "editing A must not change B's definition query");
    let live_b = reg_b.get("shared").await.expect("B's live entry after A edit");
    assert_eq!(live_b.definition, b_definition, "{live_b:?}");
    assert_eq!((live_b.view.state, live_b.view.published, live_b.view.pid, live_b.view.port), (RunnerState::Stopped, false, None, None), "{live_b:?}");
    assert_eq!(reg_b.runner_handle("shared").await.expect("B's runner after A edit").token(), b_runner_token);
    let map_b = reg_b.snapshot().await;
    assert_eq!(map_b.entries(), b_entries.as_slice(), "editing A must not change B's routing entries");
    let known_b = map_b.known_ids();
    assert_eq!(known_b.len(), 2, "{known_b:?}");
    assert_eq!(known_b[0].as_str(), "shared", "{known_b:?}");
    assert_eq!(known_b[1].as_str(), "shared-b", "{known_b:?}");
    assert_eq!(map_b.route_model(Some("shared")), b_route_shared);
    assert_eq!(map_b.route_model(Some("shared-b")), b_route_alias);
    assert_eq!(map_b.route_model(None), b_route_empty);

    // A lifecycle step 2: remove A's shared definition entirely.
    reg_a.remove("shared").await.expect("A's shared definition removes");
    assert!(!store_a.exists("shared"), "A's definition file is gone");
    assert!(reg_a.get("shared").await.is_none(), "A's registry entry is gone");
    let map_a = reg_a.snapshot().await;
    assert_eq!(map_a.len(), 0, "A's map is empty");
    assert_eq!(map_a.known_ids(), Vec::<String>::new(), "A has no routed ids");
    assert_eq!(std::fs::read(&b_path).unwrap(), b_bytes, "removing A must not rewrite B's definition bytes");
    assert_eq!(store_b.get("shared").unwrap(), b_definition, "removing A must not change B's definition query");
    let live_b = reg_b.get("shared").await.expect("B's live entry after A remove");
    assert_eq!(live_b.definition, b_definition, "{live_b:?}");
    assert_eq!((live_b.view.state, live_b.view.published, live_b.view.pid, live_b.view.port), (RunnerState::Stopped, false, None, None), "{live_b:?}");
    assert_eq!(reg_b.runner_handle("shared").await.expect("B's runner after A remove").token(), b_runner_token);
    let map_b = reg_b.snapshot().await;
    assert_eq!(map_b.entries(), b_entries.as_slice(), "removing A must not change B's routing entries");
    let known_b = map_b.known_ids();
    assert_eq!(known_b.len(), 2, "{known_b:?}");
    assert_eq!(known_b[0].as_str(), "shared", "{known_b:?}");
    assert_eq!(known_b[1].as_str(), "shared-b", "{known_b:?}");
    assert_eq!(map_b.route_model(Some("shared")), b_route_shared);
    assert_eq!(map_b.route_model(Some("shared-b")), b_route_alias);
    assert_eq!(map_b.route_model(None), b_route_empty);

    // A lifecycle step 3: recreate A's shared definition with another model_alias.
    let recreated = reg_a.create(definition("shared", Some("shared-a3"))).await.expect("A's shared definition recreates");
    assert_eq!((recreated.alias.as_str(), recreated.model_alias.as_deref()), ("shared", Some("shared-a3")), "{recreated:?}");
    let live_a = reg_a.get("shared").await.expect("A's recreated entry");
    assert_eq!((live_a.view.state, live_a.view.published, live_a.view.pid, live_a.view.port), (RunnerState::Stopped, false, None, None), "{live_a:?}");
    let map_a = reg_a.snapshot().await;
    let known_a = map_a.known_ids();
    assert_eq!(known_a.len(), 2, "{known_a:?}");
    assert_eq!(known_a[0].as_str(), "shared", "{known_a:?}");
    assert_eq!(known_a[1].as_str(), "shared-a3", "{known_a:?}");
    assert_eq!(map_a.route_model(Some("shared-a3")), RouteOutcome::Instance { alias: "shared".into(), kind: RouteKind::Id });
    assert_eq!(std::fs::read(&b_path).unwrap(), b_bytes, "recreating A must not rewrite B's definition bytes");
    assert_eq!(store_b.get("shared").unwrap(), b_definition, "recreating A must not change B's definition query");
    let live_b = reg_b.get("shared").await.expect("B's live entry after A recreate");
    assert_eq!(live_b.definition, b_definition, "{live_b:?}");
    assert_eq!((live_b.view.state, live_b.view.published, live_b.view.pid, live_b.view.port), (RunnerState::Stopped, false, None, None), "{live_b:?}");
    assert_eq!(reg_b.runner_handle("shared").await.expect("B's runner after A recreate").token(), b_runner_token);
    let map_b = reg_b.snapshot().await;
    assert_eq!(map_b.entries(), b_entries.as_slice(), "recreating A must not change B's routing entries");
    let known_b = map_b.known_ids();
    assert_eq!(known_b.len(), 2, "{known_b:?}");
    assert_eq!(known_b[0].as_str(), "shared", "{known_b:?}");
    assert_eq!(known_b[1].as_str(), "shared-b", "{known_b:?}");
    assert_eq!(map_b.route_model(Some("shared")), b_route_shared);
    assert_eq!(map_b.route_model(Some("shared-b")), b_route_alias);
    assert_eq!(map_b.route_model(None), b_route_empty);
}

// ---------------------------------------------------------------------------------------------
// The model reference is a hash, not a path (docs/instances-v1.md section 1.3): a start resolves
// the record's `model.sha256` to a file and refuses, before anything starts, when the content is
// not that hash. Fake engine only: no GPU, no model.
// ---------------------------------------------------------------------------------------------

fn sha256_of(bytes: &[u8]) -> String {
    use sha2::Digest as _;
    hex::encode(sha2::Sha256::digest(bytes))
}

/// A library with the model every definition here names, written from `bytes`.
fn library_with_model(dir: &Path, bytes: &[u8]) -> Library {
    let lib = Library::new(dir.join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, bytes).unwrap();
    lib
}

fn fake_engine() -> Arc<dyn Engine> {
    Arc::new(FakeEngine::with_config(helper(), FakeConfig::default()))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_whose_content_is_not_the_recorded_hash_is_a_structural_block() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library_with_model(dir.path(), b"GGUF");
    let store = InstanceStore::new(&lib);
    let mut def = definition("default", Some("Qwen3-0.6B-Q8_0"));
    let wrong = "0".repeat(64);
    def.model.sha256 = Some(wrong.clone());
    store.put(&def).expect("a valid definition");
    let reg = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
    let before = std::fs::read(store.path("default").unwrap()).unwrap();

    let engine = fake_engine();
    let concrete = FakeEngine::new(helper());
    let prepared = prepared_for(&concrete, dir.path(), "default");
    let hw = hardware();
    let preset = preset();
    let args = InstanceStart {
        engine: engine.clone(),
        prepared: &prepared,
        preset: &preset,
        hw: &hw,
        locks: model_locks(dir.path(), "default"),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let e = reg.start("default", args).await.expect_err("the start must be refused");
    assert_eq!(e.status, 422, "{e:?}");
    assert_eq!(e.code, "instance_model_mismatch", "{e:?}");
    // Both digests are shown, so a person can see which file changed.
    assert_eq!(e.params["expected"], serde_json::json!(wrong), "{e:?}");
    assert_eq!(e.params["found"], serde_json::json!(sha256_of(b"GGUF")), "{e:?}");
    assert!(e.message.contains(&wrong), "expected in the sentence: {}", e.message);
    assert!(e.message.contains("rev/model.gguf"), "the file is named: {}", e.message);

    // Nothing was started: no published route, no child, the state is the one it was.
    let view = reg.get("default").await.expect("the entry").view;
    assert_eq!(view.state, RunnerState::Stopped, "{view:?}");
    assert!(!view.is_published());
    assert!(view.pid.is_none());
    assert!(reg.published_port("default").await.is_none());
    // Nothing was rewritten: the record is byte for byte what it was, and the hash is not "repaired".
    assert_eq!(std::fs::read(store.path("default").unwrap()).unwrap(), before);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_record_without_a_hash_is_hashed_once_written_back_and_enforced_after() {
    let dir = tempfile::tempdir().unwrap();
    let lib = library_with_model(dir.path(), b"GGUF");
    let store = InstanceStore::new(&lib);
    store.put(&definition("default", Some("Qwen3-0.6B-Q8_0"))).expect("a valid definition");
    let reg = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));

    let engine = fake_engine();
    let concrete = FakeEngine::new(helper());
    let prepared = prepared_for(&concrete, dir.path(), "default");
    // The first start hashes the file it resolves and writes that hash into the record (section
    // 1.3's one exception), because the migration was asked for `--no-hash`.
    start_alias_with(&reg, &engine, &prepared, dir.path(), "default").await;
    let stored = store.get("default").unwrap();
    assert_eq!(stored.model.sha256.as_deref(), Some(sha256_of(b"GGUF").as_str()), "the first hash is written back");

    // The digest record is the marker of a hashing pass: a second start must not rewrite it.
    let record_path = plinth_engines::model_digest::cache_path(&lib);
    let record_before = std::fs::read(&record_path).expect("the first start recorded the digest");
    let _ = reg.stop("default").await.expect("stop");
    start_alias_with(&reg, &engine, &prepared, dir.path(), "default").await;
    let record_after = std::fs::read(&record_path).unwrap();
    assert_eq!(record_before, record_after, "the second start hashed the file again");
    assert_eq!(
        reg.get("default").await.unwrap().definition.model.sha256.as_deref(),
        Some(sha256_of(b"GGUF").as_str()),
        "the record still carries the hash it was given"
    );

    // From then on the rule applies with no exception: a replaced file is a mismatch, not a new model.
    let _ = reg.stop("default").await.expect("stop");
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::write(&model, b"OTHER").unwrap();
    let hw = hardware();
    let preset = preset();
    let args = InstanceStart {
        engine: engine.clone(),
        prepared: &prepared,
        preset: &preset,
        hw: &hw,
        locks: model_locks(dir.path(), "default"),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let e = reg.start("default", args).await.expect_err("the replaced file must be refused");
    assert_eq!(e.code, "instance_model_mismatch", "{e:?}");
    assert_eq!(e.params["expected"], serde_json::json!(sha256_of(b"GGUF")), "{e:?}");
    assert_eq!(e.params["found"], serde_json::json!(sha256_of(b"OTHER")), "{e:?}");
    let stored = store.get("default").unwrap();
    assert_eq!(stored.model.sha256.as_deref(), Some(sha256_of(b"GGUF").as_str()), "the record is never repaired to the new file");
}

// ---------------------------------------------------------------------------------------------
// A failed publish gate leaves the engine's own words on the instance record (sections 1.2 and
// 2.5): `last_exit.line` is what `plinth instance show`/`list` print, so it must be the engine's
// line — never a sentence Plinth worded — and `last_run.run_dir` must name the attempt whose log
// still holds the whole story.
// ---------------------------------------------------------------------------------------------

/// Starts `alias` through the registry, expecting the gate to refuse it.
async fn start_alias_refused(
    reg: &InstanceRegistry,
    engine: &Arc<dyn Engine>,
    prepared: &Prepared,
    dir: &Path,
    alias: &str,
) -> plinth_engines::manage::ManageError {
    let hw = hardware();
    let preset = preset();
    reg.start(
        alias,
        InstanceStart {
            engine: engine.clone(),
            prepared,
            preset: &preset,
            hw: &hw,
            locks: model_locks(dir, alias),
            ready_timeout: Some(Duration::from_secs(20)),
            poll_interval: Some(Duration::from_millis(25)),
        },
    )
    .await
    .expect_err("the failed gate fails the start")
}

/// The record after a failed gate, read the way a person reads it: `last_exit` failed with the
/// engine's own line (no Plinth sentence in its place), and `last_run` naming an attempt whose
/// folder is still on disk with its log.
fn assert_failed_gate_on_record(reg: &InstanceRegistry, lib: &Library, what: &str, reason: &str) {
    let stored = reg.store().get("default").expect("the record is still valid");
    let exit = stored
        .last_exit
        .as_ref()
        .unwrap_or_else(|| panic!("{what}: the failed gate wrote no last_exit"));
    assert_eq!(exit.state, "failed", "{what}: last_exit.state");
    assert_eq!(
        exit.line.as_deref(),
        Some(reason),
        "{what}: last_exit.line must be the engine's own words"
    );
    assert!(
        exit.exit_code.is_none(),
        "{what}: no process exit backed this refusal"
    );
    assert!(stored.port.is_none(), "{what}: a failed gate publishes nothing");
    let run = stored
        .last_run
        .as_ref()
        .unwrap_or_else(|| panic!("{what}: the failed gate named no run folder"));
    assert_eq!(run.state, "failed", "{what}: last_run.state");
    let run_dir = lib.root().join(&run.run_dir);
    assert!(
        run_dir.is_dir(),
        "{what}: the attempt's folder is on disk at {}",
        run_dir.display()
    );
    assert!(
        run_dir.join("stderr.log").is_file(),
        "{what}: the engine's own log is kept in {}",
        run_dir.display()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_warmup_refusal_leaves_the_engines_message_as_the_last_exit_line() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports.clone());
    let lib = Library::new(dir.path().join("lib"));
    let reason = "the first request is refused: 9 GiB needed, 7.6 GiB reserved";
    let concrete = FakeEngine::with_config(
        helper(),
        FakeConfig {
            warmup: true,
            refuse_warmup: Some(reason.into()),
            ..FakeConfig::default()
        },
    );
    let prepared = prepared_for(&concrete, dir.path(), "default");
    let engine: Arc<dyn Engine> = Arc::new(concrete);

    let e = start_alias_refused(&reg, &engine, &prepared, dir.path(), "default").await;
    assert_eq!(e.status, 502, "{e:?}");
    assert!(
        e.message.contains(reason),
        "the API answer keeps the engine's own words: {}",
        e.message
    );

    // The runner's live record (what the gateway reports) carries it, and the record on disk —
    // what `plinth instance show`/`list` read without a gateway — carries it too.
    let live = reg.get("default").await.expect("the entry");
    assert_eq!(
        live.view.last_exit_line.as_deref(),
        Some(reason),
        "the runner kept the engine's refusal: {:?}",
        live.view
    );
    assert_eq!(
        live.definition.last_exit.as_ref().and_then(|x| x.line.as_deref()),
        Some(reason),
        "the registry wrote it back: {:?}",
        live.definition.last_exit
    );
    assert_failed_gate_on_record(&reg, &lib, "warmup refused", reason);
    assert!(
        ports.is_empty(),
        "the failed start's reservation went back to the registry"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_never_becomes_healthy_leaves_its_words_and_the_run_folder() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports.clone());
    let lib = Library::new(dir.path().join("lib"));
    let reason = "the fake engine is unhealthy";
    let concrete = FakeEngine::with_config(
        helper(),
        FakeConfig {
            health: FakeHealth::Unhealthy(reason.into()),
            ..FakeConfig::default()
        },
    );
    let prepared = prepared_for(&concrete, dir.path(), "default");
    let engine: Arc<dyn Engine> = Arc::new(concrete);

    let e = start_alias_refused(&reg, &engine, &prepared, dir.path(), "default").await;
    assert_eq!(e.status, 502, "{e:?}");
    assert!(
        e.message.contains(reason),
        "the API answer keeps the engine's own words: {}",
        e.message
    );
    assert_failed_gate_on_record(&reg, &lib, "never healthy", reason);
    assert!(
        ports.is_empty(),
        "the failed start's reservation went back to the registry"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_a_crash_restart_releases_the_original_run_for_cache_scan() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path(), Arc::new(PortRegistry::new()));
    let mut def = reg.store().get("coder").unwrap();
    def.restart = plinth_engines::instances::RestartPolicy {
        mode: plinth_engines::instances::RestartMode::OnFailure,
        max_attempts: 1,
        backoff_secs: vec![1],
    };
    reg.store().put(&def).unwrap();
    assert!(reg.refresh().await);
    let prepared = prepared_for(&FakeEngine::new(helper()), dir.path(), "coder");
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::new(helper()));
    let first = start_alias(&reg, &engine, &prepared, dir.path(), "coder").await;
    let runner = reg.runner_handle("coder").await.unwrap();
    let original = runner.token();
    let old_dir = first.run_dir.unwrap();
    let running = reg.store().get("coder").unwrap();
    assert_eq!(running.last_run.as_ref().unwrap().state, "running");
    kill_pid(first.pid.unwrap());
    wait_until(
        || {
            let view = runner.view();
            view.published && view.generation > original.generation
        },
        Duration::from_secs(20),
        "automatic restart to publish",
    )
    .await;
    let (view, current) = runner.view_with_token();
    let refused = reg.stop_generation("coder", original).await.unwrap();
    let live = plinth_engines::cache::scan(reg.library().root(), 1);
    let protected = runner.view().published && reg.store().get("coder").unwrap() == running;
    let stopped = reg.stop_generation("coder", current).await.unwrap();
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    assert!(refused.error.is_some() && protected);
    assert_eq!(view.restart_attempts, 1);
    assert_ne!(view.run_dir.as_ref(), Some(&old_dir));
    assert_eq!(stopped.run_dir, view.run_dir);
    assert!(live.runs.is_empty());
    assert_eq!(live.runs_in_use, 1);
    let disk = reg.store().get("coder").unwrap();
    let plan = plinth_engines::cache::scan(reg.library().root(), 1);
    eprintln!(
        "generation {} -> {}, different_dir=true, live_in_use={}, stopped_in_use={}, old_listed={}, state={}, port_cleared={}",
        original.generation, current.generation, live.runs_in_use, plan.runs_in_use,
        plan.runs.iter().any(|item| item.path == old_dir),
        disk.last_run.as_ref().unwrap().state, disk.port.is_none()
    );
    assert_eq!(plan.runs_in_use, 0);
    assert_eq!(plan.runs.len(), 1);
    assert_eq!(plan.runs[0].path, old_dir);
    assert!(old_dir.join("stderr.log").exists());
    let last = disk.last_run.unwrap();
    assert_eq!(last.state, "stopped");
    assert_eq!(reg.library().root().join(last.run_dir), view.run_dir.unwrap());
    assert_eq!(last.started_at, view.started_at);
    assert_eq!(last.pid, None);
    assert_eq!(disk.port, None);
}

fn workbench(alias: &str, version: &str, context: u32) -> Instance {
    let mut def = definition(alias, Some("My-Model"));
    def.engine = EngineRef::new(def.engine.id, version, Backend::Cpu, None);
    def.model.sha256 = Some("a".repeat(64));
    def.launch.context = Some(context);
    def
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workbench_crash_retry_after_context_change() {
    crash_retry("b1", 1024, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workbench_crash_retry_after_build_change() {
    crash_retry("b2", 512, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn workbench_crash_retry_cannot_take_another_session() {
    crash_retry("b1", 1024, true).await;
}

async fn crash_retry(build: &str, context: u32, change_session: bool) {
    use plinth_engines::instances::gateway_lock::try_acquire;
    use plinth_engines::runner::{LaunchRequest, RunnerEvent};

    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path(), Arc::new(PortRegistry::new()));
    let owner = try_acquire(reg.library(), 19876).unwrap();
    let old = "workbench-old";
    reg.register_workbench(&owner, workbench(old, "b1", 512)).await.unwrap();
    let runner = reg.runner_handle(old).await.unwrap();
    let mut retry = workbench("workbench-new", build, context);
    retry.model_alias = Some("my-model".into());
    // An unstarted reservation belongs to the launch about to use it.
    assert_eq!(reg.register_workbench(&owner, retry.clone()).await.unwrap_err().code,
        "instance_alias_conflict");
    let fake = Arc::new(FakeEngine::new(helper()));
    let prepared = prepared_for(&fake, dir.path(), "My-Model");
    let mut events = runner.subscribe();
    let out = runner.start(LaunchRequest::new(
        fake, &prepared, &preset(), &hardware(), model_locks(dir.path(), "My-Model"), "fake",
    )).await;
    assert!(out.published, "{:?}", out.error);
    let token = runner.token();
    assert_eq!(reg.register_workbench(&owner, retry.clone()).await.unwrap_err().code,
        "instance_alias_conflict");
    assert!(runner.is_published());
    kill_pid(runner.view().pid.unwrap());
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let RunnerEvent::Crashed { view } = events.recv().await.unwrap() {
                assert!(view.pid.is_none() && !view.cleanup_stuck);
                break;
            }
        }
    }).await.unwrap();

    let mut other = retry.clone();
    other.model.library_id = "owner/other/rev/model.gguf".into();
    assert_eq!(reg.register_workbench(&owner, other).await.unwrap_err().code,
        "instance_alias_conflict");
    let mut collision = retry.clone();
    collision.alias = "workbench-taken".into();
    reg.create(definition("saved", Some("workbench-taken"))).await.unwrap();
    assert_eq!(reg.register_workbench(&owner, collision).await.unwrap_err().code,
        "instance_alias_conflict");
    assert_eq!(reg.runner_handle(old).await.unwrap().token(), token);

    if change_session {
        drop(owner);
        let successor = try_acquire(reg.library(), 19876).unwrap();
        assert_eq!(reg.register_workbench(&successor, retry).await.unwrap_err().code,
            "instance_alias_conflict");
        assert_eq!(reg.runner_handle(old).await.unwrap().token(), token);
        return;
    }

    // Two different selections contend for the same model id. Only one may win.
    let mut rival = retry.clone();
    rival.alias = "workbench-rival".into();
    rival.launch.context = Some(2048);
    let (a, b) = tokio::join!(
        reg.register_workbench(&owner, retry.clone()),
        reg.register_workbench(&owner, rival.clone()),
    );
    let (winner, next, rejected) = match (a, b) {
        (Ok(next), Err(e)) => (retry, next, e),
        (Err(e), Ok(next)) => (rival, next, e),
        results => panic!("expected one successful retry, got {results:?}"),
    };
    assert_eq!(rejected.code, "instance_alias_conflict");
    assert!(reg.get(old).await.is_none());
    assert!(reg.store().exists("saved"));
    reg.retire_workbench(old, token).await;
    assert_eq!(reg.runner_handle(&winner.alias).await.unwrap().token(), next);
}
