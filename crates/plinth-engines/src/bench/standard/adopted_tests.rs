//! Private synthetic verification for the #368 standard-benchmark settings adaptation.
//!
//! The registry starts the real `plinth_fake_engine` helper through the same adopted-run path the
//! desktop uses; no real engine, GPU, model or user profile is involved.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::contract::fake::{FakeConfig, FakeEngine, FakeHealth};
use crate::contract::{
    Capabilities, DeviceSet, Engine, EngineBuild, EngineKey, EngineManifest, Fut, Health,
    LaunchSpec, ModelFormat, ModelRef as ContractModelRef, Prepared, StopPlan,
};
use crate::gateway::{Gateway, GatewayConfig};
use crate::hardware::{Devices, HardwareFacts};
use crate::host::{EngineHost, LoadOrigin, RunInfo};
use crate::instances::registry::InstanceStart;
use crate::instances::{
    EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams,
    ModelRef as InstanceModelRef, RestartPolicy,
};
use crate::library::Library;
use crate::metrics::{GpuMode, MetricsConfig, MetricsService};
use crate::port::PortRegistry;
use crate::runner::RunnerToken;
use crate::types::{
    Backend, BuildRef, EngineId, LaunchOptions, Preset, PresetId, Tuning,
};

fn helper() -> PathBuf {
    if let Some(path) = std::env::var_os("PLINTH_FAKE_ENGINE") {
        return PathBuf::from(path);
    }
    let path = crate::contract::fake::helper_executable();
    assert!(
        path.is_file(),
        "build the helper first (cargo build --bin plinth_fake_engine): {}",
        path.display()
    );
    path
}

/// The real loopback helper, presented as llama.cpp with the typed flags the standard benchmark
/// projects. The helper tolerates unknown engine arguments; the flags live only in the launch
/// spec the runner recorded, never in a user profile or definition.
pub(super) struct LlamaFlagsEngine {
    inner: FakeEngine,
    manifest: EngineManifest,
    threads: u32,
    batch: u32,
    gpu_layers: u32,
    cpu_moe_flags: Vec<String>,
}

impl LlamaFlagsEngine {
    pub(super) fn new(executable: PathBuf) -> Self {
        Self::with_launch(executable, FakeConfig::default(), 8, 512)
    }

    pub(super) fn with_launch(
        executable: PathBuf,
        config: FakeConfig,
        threads: u32,
        batch: u32,
    ) -> Self {
        let inner = FakeEngine::with_config(executable, config);
        let mut manifest = inner.manifest().clone();
        manifest.engine_id = EngineKey::new("llama_cpp").expect("valid engine key");
        Self {
            inner,
            manifest,
            threads,
            batch,
            gpu_layers: 0,
            cpu_moe_flags: Vec::new(),
        }
    }

    pub(super) fn with_gpu_layers(mut self, gpu_layers: u32) -> Self {
        self.gpu_layers = gpu_layers;
        self
    }

    pub(super) fn with_cpu_moe_flags(mut self, flags: &[&str]) -> Self {
        self.cpu_moe_flags = flags.iter().map(|flag| (*flag).to_string()).collect();
        self
    }
}

impl Engine for LlamaFlagsEngine {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    fn capabilities(&self, build: &EngineBuild, hw: &HardwareFacts) -> Capabilities {
        self.inner.capabilities(build, hw)
    }

    fn device_set(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        self.inner.device_set(prepared, hw)
    }

    fn launch(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> crate::contract::ContractResult<LaunchSpec> {
        let mut spec = self.inner.launch(prepared, preset, hw, port)?;
        spec.engine_id = self.manifest.engine_id.clone();
        spec.args.extend(vec![
            "-t".to_string(), self.threads.to_string(),
            "-ngl".to_string(), self.gpu_layers.to_string(),
            "-b".to_string(), self.batch.to_string(),
            "-np".to_string(), "1".to_string(),
            "-fa".to_string(), "on".to_string(),
            "--cache-type-k".to_string(), "f16".to_string(),
            "--cache-type-v".to_string(), "f16".to_string(),
        ]);
        spec.args.extend(self.cpu_moe_flags.iter().cloned());
        Ok(spec)
    }

    fn health<'a>(&'a self, spec: &'a LaunchSpec) -> Fut<'a, Health> {
        self.inner.health(spec)
    }

    fn stop(&self, spec: &LaunchSpec) -> Option<StopPlan> {
        self.inner.stop(spec)
    }
}

fn hardware() -> HardwareFacts {
    HardwareFacts { gpus: Vec::new(), ram_total_bytes: 16 << 30, ram_free_bytes: Some(8 << 30) }
}

fn preset() -> Preset {
    Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "test preset".into() }
}

fn prepared_for(engine: &LlamaFlagsEngine, dir: &Path, alias: &str) -> Prepared {
    let model_file = dir.join(format!("model-{alias}.gguf"));
    std::fs::write(&model_file, b"GGUF").expect("tiny fake model file");
    let build = engine.manifest().resolve(dir).expect("fake helper resolves");
    Prepared {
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

pub(super) fn definition(alias: &str, restart: RestartPolicy) -> Instance {
    let mut def = Instance::new(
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
    );
    def.restart = restart;
    def
}

fn model_locks(dir: &Path, alias: &str) -> Vec<crate::mtp::FileLock> {
    crate::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))]).expect("model start lock")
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

pub(super) async fn start_alias(
    reg: &InstanceRegistry,
    engine: &Arc<dyn Engine>,
    prepared: &Prepared,
    dir: &Path,
    alias: &str,
) -> crate::runner::RunnerOutcome {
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
    .expect("the start publishes")
}

pub(super) fn expected_settings() -> serde_json::Value {
    serde_json::json!({
        "n_gpu_layers": 0,
        "n_threads": 8,
        "n_batch": 512,
        "flash_attn": true,
        "cache_type_k": "f16",
        "total_slots": 1,
        "cpu_moe": "off"
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn adopted_standard_settings_come_from_the_started_spec_not_a_later_preset_edit() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    store.put(&definition("alpha", RestartPolicy::default())).unwrap();
    let reg = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
    let engine: Arc<LlamaFlagsEngine> = Arc::new(LlamaFlagsEngine::new(helper()));
    let engine_dyn: Arc<dyn Engine> = engine.clone();
    let prepared = prepared_for(&engine, &dir, "alpha");
    let runner = reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let out = start_alias(&reg, &engine_dyn, &prepared, &dir, "alpha").await;
    let port = out.port.expect("published port");
    let gen = runner.token().generation;

    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let metrics = MetricsService::start(MetricsConfig {
        gpu: GpuMode::Off,
        probe_engine: false,
        ..Default::default()
    })
    .unwrap();
    let host = Arc::new(EngineHost::with_metrics(lib.clone(), gw, metrics));
    host.set_adopted_registry(Some(reg.clone()));
    let publication = host
        .adopt_runner_run(run_info("alpha", port), gen, runner.clone(), events)
        .expect("adopted publication");
    assert_ne!(publication, 0);
    let instance = host.running().expect("adopted run").instance;

    let from_start = host.bench_settings(&instance).await;

    // The later saved preset/definition is different: the benchmark must never read it as the
    // configuration of the runner that is already running.
    let mut edited = definition("alpha", RestartPolicy::default());
    edited.launch.preset = PresetId::LongContext;
    edited.launch.threads = Some(99);
    edited.launch.batch_size = Some(4096);
    edited.launch.n_cpu_moe = Some(12);
    store.put(&edited).unwrap();
    let _ = reg.refresh().await;
    let after_edit = host.bench_settings(&instance).await;

    // Missing metadata must stay missing: an unknown instance and another runner generation do
    // not borrow the live runner's settings.
    let unknown = host.bench_settings("adopted:alpha:999:999").await;
    let _ = host.stop().await;

    assert_eq!(from_start, expected_settings());
    assert_eq!(after_edit, expected_settings());
    assert_eq!(unknown, serde_json::Value::Null);
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_or_missing_started_metadata_is_not_borrowed() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    let restart = RestartPolicy {
        mode: crate::instances::RestartMode::OnFailure,
        max_attempts: 1,
        backoff_secs: vec![0],
    };
    store.put(&definition("alpha", restart)).unwrap();
    let reg = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
    let engine: Arc<LlamaFlagsEngine> = Arc::new(LlamaFlagsEngine::new(helper()));
    let engine_dyn: Arc<dyn Engine> = engine.clone();
    let prepared = prepared_for(&engine, &dir, "alpha");
    let runner = reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();

    // Nothing started yet and unknown aliases/runners have no settings.
    assert_eq!(
        reg.started_bench_settings("alpha", RunnerToken { runner_id: 1, generation: 1 }, 1).await,
        None
    );
    assert_eq!(
        reg.started_bench_settings("missing", RunnerToken { runner_id: 1, generation: 1 }, 1).await,
        None
    );

    let out = start_alias(&reg, &engine_dyn, &prepared, &dir, "alpha").await;
    let port = out.port.expect("published port");
    let (view, token) = runner.view_with_token();
    assert!(view.is_published());
    assert_eq!(
        reg.started_bench_settings("alpha", token, port).await,
        Some(expected_settings())
    );
    assert_eq!(
        reg.started_bench_settings("alpha", RunnerToken { runner_id: token.runner_id, generation: token.generation + 1 }, port).await,
        None,
        "a different generation must not borrow the started spec"
    );
    assert_eq!(
        reg.started_bench_settings("alpha", token, port.wrapping_add(1)).await,
        None,
        "a different port must not borrow the started spec"
    );

    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let metrics = MetricsService::start(MetricsConfig {
        gpu: GpuMode::Off,
        probe_engine: false,
        ..Default::default()
    })
    .unwrap();
    let host = Arc::new(EngineHost::with_metrics(lib.clone(), gw, metrics));
    host.set_adopted_registry(Some(reg.clone()));
    host.adopt_runner_run(run_info("alpha", port), token.generation, runner.clone(), events)
        .expect("adopted publication");
    let instance = host.running().expect("adopted run").instance;
    assert_eq!(host.bench_settings(&instance).await, expected_settings());

    // An unrequested engine exit triggers the runner's crash relaunch: the runner generation
    // advances but Entry.started (generation + spec) still belongs to the old launch. Both the
    // old token and the relaunched generation must read as missing, never as comparable
    // metadata borrowed from either the old spec or a later saved preset.
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let _ = client.post(format!("http://127.0.0.1:{port}/shutdown")).send().await;
    let old_generation = token.generation;
    let mut relaunched = None;
    for _ in 0..800 {
        let (view, current) = runner.view_with_token();
        if current.generation > old_generation && view.is_published() {
            relaunched = Some((view, current));
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (new_view, new_token) = relaunched.expect("the runner relaunches the same launch on a new generation");
    assert!(new_token.generation > token.generation);
    let new_port = new_view.port.expect("relaunched port");
    assert_ne!(new_token, token);
    assert_eq!(
        reg.started_bench_settings("alpha", token, port).await,
        None,
        "the old generation is stale"
    );
    assert_eq!(
        reg.started_bench_settings("alpha", new_token, new_port).await,
        None,
        "Entry.started was not refreshed for the relaunched generation; it is missing, not valid settings"
    );
    assert_eq!(
        host.bench_settings(&instance).await,
        serde_json::Value::Null,
        "a stale adopted instance never returns old settings"
    );
    let _ = reg.stop("alpha").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reusing_running_instance_with_different_request_keeps_original_settings() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    store.put(&definition("alpha", RestartPolicy::default())).unwrap();
    let reg = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
    let engine: Arc<LlamaFlagsEngine> = Arc::new(LlamaFlagsEngine::new(helper()));
    let engine_dyn: Arc<dyn Engine> = engine.clone();
    let prepared = prepared_for(&engine, &dir, "alpha");
    let runner = reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let out = start_alias(&reg, &engine_dyn, &prepared, &dir, "alpha").await;
    let port = out.port.expect("published port");
    let token = runner.token();

    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let metrics = MetricsService::start(MetricsConfig {
        gpu: GpuMode::Off,
        probe_engine: false,
        ..Default::default()
    })
    .unwrap();
    let host = Arc::new(EngineHost::with_metrics(lib.clone(), gw, metrics));
    host.set_adopted_registry(Some(reg.clone()));
    host.adopt_runner_run(run_info("alpha", port), token.generation, runner.clone(), events)
        .expect("adopted publication");
    let instance = host.running().expect("adopted run").instance;
    assert_eq!(host.bench_settings(&instance).await, expected_settings());

    // A second start while the instance is published is an idempotent reuse: its new
    // requested flags were never passed to the engine, so they must not replace the record.
    let engine2: Arc<LlamaFlagsEngine> =
        Arc::new(LlamaFlagsEngine::with_launch(helper(), FakeConfig::default(), 4, 256));
    let engine2_dyn: Arc<dyn Engine> = engine2.clone();
    let prepared2 = prepared_for(&engine2, &dir, "alpha");
    let out2 = start_alias(&reg, &engine2_dyn, &prepared2, &dir, "alpha").await;
    assert_eq!(out2.port, Some(port), "idempotent start returns the published port");
    assert_eq!(runner.token(), token, "idempotent start does not spawn a new generation");
    assert_eq!(
        host.bench_settings(&instance).await,
        expected_settings(),
        "the reused launch keeps the settings it actually started with"
    );
    assert_eq!(
        reg.started_bench_settings("alpha", token, port).await,
        Some(expected_settings())
    );
    let _ = host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn joining_a_crash_relaunch_keeps_missing_started_metadata_missing() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    let restart = RestartPolicy {
        mode: crate::instances::RestartMode::OnFailure,
        max_attempts: 1,
        backoff_secs: vec![0],
    };
    store.put(&definition("alpha", restart)).unwrap();
    let reg = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
    let slow = FakeConfig { health: FakeHealth::Slow, ..Default::default() };
    let engine: Arc<LlamaFlagsEngine> =
        Arc::new(LlamaFlagsEngine::with_launch(helper(), slow.clone(), 8, 512));
    let engine_dyn: Arc<dyn Engine> = engine.clone();
    let prepared = prepared_for(&engine, &dir, "alpha");
    let runner = reg.runner_handle("alpha").await.unwrap();
    let out = start_alias(&reg, &engine_dyn, &prepared, &dir, "alpha").await;
    let port = out.port.expect("published port");
    let token = runner.token();
    assert_eq!(
        reg.started_bench_settings("alpha", token, port).await,
        Some(expected_settings())
    );

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(3))
        .build()
        .unwrap();
    let _ = client
        .post(format!("http://127.0.0.1:{port}/shutdown"))
        .send()
        .await;
    let mut relaunch_starting = false;
    for _ in 0..800 {
        let view = runner.view();
        if view.generation > token.generation
            && view.state == crate::runner::RunnerState::Starting
        {
            relaunch_starting = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(relaunch_starting, "the crash relaunch entered its publish gate");

    // A person starts the same alias while the crash relaunch is still in its publish gate.
    // This start joins the existing relaunch; its different new request settings were never
    // launched, and the relaunch's generation must still read as missing metadata.
    let engine2: Arc<LlamaFlagsEngine> =
        Arc::new(LlamaFlagsEngine::with_launch(helper(), slow, 4, 256));
    let engine2_dyn: Arc<dyn Engine> = engine2.clone();
    let prepared2 = prepared_for(&engine2, &dir, "alpha");
    let joined = start_alias(&reg, &engine2_dyn, &prepared2, &dir, "alpha").await;
    let (view, current) = runner.view_with_token();
    assert!(joined.published);
    assert!(current.generation > token.generation);
    assert_eq!(joined.port, view.port);
    assert_eq!(
        reg.started_bench_settings("alpha", current, view.port.unwrap()).await,
        None,
        "a joined crash relaunch must not borrow the joining request's settings"
    );
    let _ = reg.stop("alpha").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn restarting_same_alias_never_borrows_old_started_settings_even_on_reused_port() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    store.put(&definition("alpha", RestartPolicy::default())).unwrap();
    let reg = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
    let engine: Arc<LlamaFlagsEngine> = Arc::new(LlamaFlagsEngine::new(helper()));
    let engine_dyn: Arc<dyn Engine> = engine.clone();
    let prepared = prepared_for(&engine, &dir, "alpha");
    let runner = reg.runner_handle("alpha").await.unwrap();

    let out1 = start_alias(&reg, &engine_dyn, &prepared, &dir, "alpha").await;
    let port1 = out1.port.expect("first published port");
    let token1 = runner.token();
    assert_eq!(
        reg.started_bench_settings("alpha", token1, port1).await,
        Some(expected_settings())
    );
    let stopped = reg.stop("alpha").await.unwrap();
    assert!(stopped.error.is_none(), "{:?}", stopped.error);

    let out2 = start_alias(&reg, &engine_dyn, &prepared, &dir, "alpha").await;
    let port2 = out2.port.expect("second published port");
    let token2 = runner.token();
    assert_ne!(token2.generation, token1.generation, "same alias advanced to a new generation");
    assert_eq!(
        reg.started_bench_settings("alpha", token2, port2).await,
        Some(expected_settings()),
        "the new generation has its own started settings"
    );
    assert_eq!(
        reg.started_bench_settings("alpha", token1, port2).await,
        None,
        "the old generation token cannot borrow the replacement's settings"
    );
    assert_eq!(
        reg.started_bench_settings("alpha", token2, port1).await,
        None,
        "the new generation token is bound to its own port"
    );
    assert_eq!(
        reg.started_bench_settings("alpha", token1, port1).await,
        None,
        "the stopped generation and its old port are stale whether or not the port is reused"
    );
    let _ = reg.stop("alpha").await;
}

async fn adopted_cpu_moe_observation(
    cpu_moe_flags: &[&str],
) -> (serde_json::Value, Vec<&'static str>, serde_json::Value) {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    store.put(&definition("alpha", RestartPolicy::default())).unwrap();
    let reg = InstanceRegistry::new(store.clone(), Arc::new(PortRegistry::new()));
    let engine: Arc<LlamaFlagsEngine> = Arc::new(
        LlamaFlagsEngine::new(helper())
            .with_gpu_layers(99)
            .with_cpu_moe_flags(cpu_moe_flags),
    );
    let engine_dyn: Arc<dyn Engine> = engine.clone();
    let prepared = prepared_for(&engine, &dir, "alpha");
    let runner = reg.runner_handle("alpha").await.unwrap();
    let events = runner.subscribe();
    let out = start_alias(&reg, &engine_dyn, &prepared, &dir, "alpha").await;
    let port = out.port.expect("published port");
    let token = runner.token();

    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let metrics = MetricsService::start(MetricsConfig {
        gpu: GpuMode::Off,
        probe_engine: false,
        ..Default::default()
    })
    .unwrap();
    let host = Arc::new(EngineHost::with_metrics(lib.clone(), gw, metrics));
    host.set_adopted_registry(Some(reg.clone()));
    let mut info = run_info("alpha", port);
    info.build.version = "b1234".into();
    info.model_path = lib
        .root()
        .join("models/Qwen/Qwen3-8B-GGUF/main/demo-Q4_K_M.gguf");
    info.options = LaunchOptions {
        alias: Some("alpha".into()),
        tuning: Tuning {
            devices: Some(Devices::Auto),
            ..Default::default()
        },
        ..Default::default()
    };
    info.hardware = hardware();
    host.adopt_runner_run(info, token.generation, runner.clone(), events)
        .expect("adopted publication");
    let run = host.running().expect("adopted run");
    let flags = host.bench_settings(&run.instance).await;
    let mut props = serde_json::json!({"default_generation_settings": {"n_ctx": 16384}});
    if let Some(fields) = flags.as_object() {
        for (key, value) in fields {
            props[key] = value.clone();
        }
    }
    let (report, issues) = super::metadata(
        lib.root(),
        &run,
        &props,
        Some("AMD Example 123".into()),
        false,
    );
    let _ = host.stop().await;
    let _ = reg.stop("alpha").await;
    (report, issues, flags)
}

#[tokio::test(flavor = "multi_thread")]
async fn adopted_automatic_cpu_expert_placement_disqualifies_comparability() {
    let (off_report, off_issues, off_flags) = adopted_cpu_moe_observation(&[]).await;
    assert_eq!(off_flags["n_gpu_layers"], serde_json::json!("all"));
    assert_eq!(off_flags["cpu_moe"], serde_json::json!("off"));
    assert_eq!(off_report["settings"]["cpu_moe"], serde_json::json!("off"));
    assert!(off_issues.is_empty(), "{off_issues:?}");

    let (split_report, split_issues, split_flags) =
        adopted_cpu_moe_observation(&["--n-cpu-moe", "12"]).await;
    assert_eq!(split_flags["n_gpu_layers"], serde_json::json!("all"));
    assert_eq!(split_flags["cpu_moe"], serde_json::json!(12));
    assert_eq!(split_report["settings"]["gpu_layers"], serde_json::json!("all"));
    assert_eq!(split_report["settings"]["cpu_moe"], serde_json::json!(12));
    assert_eq!(split_report["settings"]["custom"], serde_json::json!(true));
    assert_eq!(
        split_issues,
        vec!["custom"],
        "automatic CPU expert split must not be comparable"
    );
    assert_ne!(off_report["settings"], split_report["settings"]);
}
