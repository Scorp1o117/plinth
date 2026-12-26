//! Basalt instance launch-plan prototype tests.
//!
//! Every file is a tiny self-made fixture. The only process is the existing fixed-response
//! `plinth_fake_engine`; no real Basalt build, Python environment, model conversion, GPU, user
//! library, network or signing key is used. A test wrapper adds the helper's `--port` option after
//! the real Basalt bridge has produced its spec, leaving all Basalt config and readiness behavior
//! intact.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use plinth_core::hash::sha256_bytes;
use plinth_core::msg::{Code, HasCode};
use plinth_engines::adapter::{EngineAdapter, NoProgress, Progress};
use plinth_engines::basalt::BasaltAdapter;
use plinth_engines::basalt::bridge::{BasaltEngine, BasaltLaunchPlan};
use plinth_engines::contract::{
    Capabilities, ContractResult, DeviceSet, Engine, EngineBuild, EngineManifest, Fut, Health,
    LaunchSpec, ModelFormat, StopPlan,
};
use plinth_engines::hardware::{Devices, GpuFacts, GpuVendor, HardwareFacts};
use plinth_engines::instances::identity::{Artifacts, Vision, store};
use plinth_engines::instances::{
    EngineRef, Instance, InstanceLaunch, InstanceRegistry, InstanceStore, LaunchParams,
    ModelRef as InstanceModelRef,
};
use plinth_engines::library::Library;
use plinth_engines::model_digest;
use plinth_engines::port::PortRegistry;
use plinth_engines::qwen4;
use plinth_engines::types::{
    BuildRef, EngineId, FoundBuild, InputIdentity, InstalledBuild, LaunchOptions, MmprojChoice,
    ModelFiles, PrepPlan, Prepared as TypesPrepared, Preset, PresetId, Support, Tuning,
};
use plinth_engines::{Error, Result};
use plinth_hub::gguf::builder::{GgufBuilder, V};
use serde_json::json;

const MODEL_ID: &str = "owner/repo/main/tiny.gguf";

fn helper() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_plinth_fake_engine"))
}

fn tiny_gguf() -> Vec<u8> {
    GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.block_count", V::U32(40))
        .kv("qwen4exp.context_length", V::U32(4096))
        .tensor("blk.0.attn_q.weight", &[128, 128], 0)
        .build(64)
}

/// Preparation is a fixture: the converted pack already exists and `prepare` only returns its
/// prepared value. Launch-spec construction delegates to the real Basalt adapter.
struct FixtureAdapter {
    real: BasaltAdapter,
    build: InstalledBuild,
    plan: PrepPlan,
    prepared: TypesPrepared,
    prepares: Arc<AtomicUsize>,
}

impl FixtureAdapter {
    fn new(
        library: &Library,
        build: InstalledBuild,
        plan: PrepPlan,
        prepared: TypesPrepared,
        prepares: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            real: BasaltAdapter::new(library.clone()),
            build,
            plan,
            prepared,
            prepares,
        }
    }
}

impl EngineAdapter for FixtureAdapter {
    fn id(&self) -> EngineId {
        EngineId::Basalt
    }

    fn probe_support(&self, hw: &HardwareFacts) -> Support {
        self.real.probe_support(hw)
    }

    fn discover_existing(&self) -> Vec<FoundBuild> {
        Vec::new()
    }

    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        Vec::new()
    }

    fn recommend_build(&self, _hw: &HardwareFacts) -> Option<BuildRef> {
        None
    }

    fn install(&self, _version: &BuildRef, _sink: &dyn Progress) -> Result<InstalledBuild> {
        Err(Error::Unsupported("the fixture never installs".into()))
    }

    fn import(&self, _found: &FoundBuild, _sink: &dyn Progress) -> Result<InstalledBuild> {
        Err(Error::Unsupported("the fixture never imports".into()))
    }

    fn installed(&self) -> Vec<InstalledBuild> {
        vec![self.build.clone()]
    }

    fn presets(&self) -> Vec<Preset> {
        self.real.presets()
    }

    fn plan(&self, _model: &ModelFiles, _opts: &LaunchOptions) -> Result<PrepPlan> {
        Ok(self.plan.clone())
    }

    fn prepare(&self, _plan: &PrepPlan, _sink: &dyn Progress) -> Result<TypesPrepared> {
        self.prepares.fetch_add(1, Ordering::SeqCst);
        Ok(self.prepared.clone())
    }

    fn prepared_readonly(&self, _plan: &PrepPlan) -> Result<TypesPrepared> {
        Ok(self.prepared.clone())
    }

    fn launch_spec(
        &self,
        prepared: &TypesPrepared,
        preset: &Preset,
        hw: &HardwareFacts,
    ) -> plinth_engines::types::LaunchSpec {
        self.real.launch_spec(prepared, preset, hw)
    }

    fn launch_spec_preview(
        &self,
        prepared: &TypesPrepared,
        preset: &Preset,
        hw: &HardwareFacts,
    ) -> plinth_engines::types::LaunchPreview {
        self.real.launch_spec_preview(prepared, preset, hw)
    }

    fn gpu_plan(
        &self,
        build: &InstalledBuild,
        model: &ModelFiles,
        hw: &HardwareFacts,
        opts: &LaunchOptions,
    ) -> plinth_engines::gpuplan::GpuPlan {
        self.real.gpu_plan(build, model, hw, opts)
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    lib: Library,
    adapter: FixtureAdapter,
    instance: Instance,
    plan: PrepPlan,
    approved: InputIdentity,
    model_path: PathBuf,
    pack_path: PathBuf,
    python_path: PathBuf,
    prepares: Arc<AtomicUsize>,
}

impl Fixture {
    fn new() -> Self {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let tmp = tempfile::tempdir().expect("isolated fixture folder");
        let lib = Library::new(tmp.path().join("lib"));
        let build_dir = lib.build_dir(EngineId::Basalt, "v0.8.0-cuda13");
        let bin_dir = build_dir.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let exe = bin_dir.join(format!("basalt{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(helper(), &exe).expect("the tiny helper becomes the fake Basalt executable");
        let python_path = tmp
            .path()
            .join(format!("python{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&python_path, b"checked fixture interpreter; never executed").unwrap();
        let exe_rel = format!("bin/basalt{}", std::env::consts::EXE_SUFFIX);
        std::fs::write(
            build_dir.join("engine.json"),
            json!({
                "engine": "basalt",
                "version": "v0.8.0",
                "backend": "cuda13",
                "commit": null,
                "mode": "referenced",
                "server_exe": exe_rel,
                "bin_dir": "bin",
                "components": { "python": python_path.to_string_lossy() },
                "imported_from": null,
                "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        let build = plinth_engines::engine_build::installed_from(&build_dir)
            .expect("the Basalt fixture record is readable");

        let model_path = lib.root().join("models").join(MODEL_ID);
        std::fs::create_dir_all(model_path.parent().unwrap()).unwrap();
        std::fs::write(&model_path, tiny_gguf()).unwrap();
        let model = ModelFiles::from_gguf(&model_path).expect("tiny GGUF facts");
        let model_sha = model_digest::ensure(&lib, "fixture weights", &model_path, &NoProgress)
            .expect("the approved source is hashed");

        let pack_path = lib.root().join("derived/basalt/pack/tiny.basalt");
        std::fs::create_dir_all(pack_path.parent().unwrap()).unwrap();
        std::fs::write(&pack_path, b"BASALTMF tiny already-converted fixture").unwrap();

        let options = LaunchOptions {
            alias: Some("basalt-test".into()),
            context: Some(512),
            build: Some(build.build.clone()),
            mmproj: Some(MmprojChoice::Off),
            tuning: Tuning {
                parallel: Some(3),
                devices: Some(Devices::Cards(vec![0])),
                ..Default::default()
            },
            ..Default::default()
        };
        let input_identity = qwen4::basalt_input_identity(&lib, &model, options.mmproj.as_ref());
        assert!(input_identity.approvable());
        let plan = PrepPlan {
            engine: EngineId::Basalt,
            model: model.clone(),
            options: options.clone(),
            build: build.clone(),
            steps: vec!["reuse the already converted fixture pack".into()],
            extra_disk_bytes: 0,
            warnings: Vec::new(),
            derived: None,
            write_cap: None,
            input_identity: Some(input_identity.clone()),
            native_pack: None,
        };
        let prepared = TypesPrepared {
            engine: EngineId::Basalt,
            model,
            options,
            build: build.clone(),
            port: 1,
            fingerprint: "f".repeat(64),
            artifacts: BTreeMap::from([("pack".to_string(), pack_path.clone())]),
        };
        let instance = Instance::new(
            "basalt-test",
            None,
            EngineRef::from_build(&build, &lib),
            InstanceModelRef {
                sha256: Some(model_sha),
                library_id: MODEL_ID.into(),
                name: "tiny.gguf".into(),
                size_bytes: plan.model.total_bytes,
                shards: 1,
            },
            LaunchParams {
                context: Some(512),
                devices: "0".into(),
                tuning: Some(json!({"parallel": 3})),
                ..Default::default()
            },
        );
        InstanceStore::new(&lib).put(&instance).unwrap();
        let instance = InstanceStore::new(&lib).get("basalt-test").unwrap();
        let prepares = Arc::new(AtomicUsize::new(0));
        let adapter = FixtureAdapter::new(&lib, build, plan.clone(), prepared, prepares.clone());
        Self {
            _tmp: tmp,
            lib,
            adapter,
            instance,
            plan,
            approved: input_identity,
            model_path,
            pack_path,
            python_path,
            prepares,
        }
    }

    fn engine(&self) -> BasaltEngine {
        BasaltEngine::for_build_shared(
            Arc::new(BasaltAdapter::new(self.lib.clone())),
            &self.plan.build,
        )
    }

    fn hardware(&self) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts {
                name: "synthetic Blackwell fixture".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 16_384,
                vram_free_mib: Some(15_000),
                compute_capability: Some((12, 0)),
                driver_version: Some("580.0".into()),
                uuid: None,
            }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: Some(16 << 30),
        }
    }

    fn prepare_with(
        &self,
        check: &dyn Fn(&InstalledBuild) -> Result<Option<PathBuf>>,
    ) -> Result<BasaltLaunchPlan> {
        self.prepare_approval_with(&self.approved, check)
    }

    fn prepare_approval_with(
        &self,
        approved: &InputIdentity,
        check: &dyn Fn(&InstalledBuild) -> Result<Option<PathBuf>>,
    ) -> Result<BasaltLaunchPlan> {
        BasaltLaunchPlan::prepare_with_python(
            &self.lib,
            &self.adapter,
            &self.instance,
            &self.plan,
            approved,
            self.plan.options.mmproj.as_ref(),
            &NoProgress,
            check,
        )
    }

    fn preset(&self) -> Preset {
        Preset {
            id: PresetId::Balanced,
            label: "Balanced".into(),
            summary: "fixture".into(),
        }
    }
}

#[test]
fn explicit_approval_and_converted_pack_are_bound_before_launch() {
    let fx = Fixture::new();
    let original_pack = std::fs::read(&fx.pack_path).unwrap();
    for (bad, code) in [
        (
            InputIdentity {
                id: "0".repeat(64),
                hashed: true,
            },
            Code::PlanInputChanged,
        ),
        (
            InputIdentity {
                hashed: false,
                ..fx.approved.clone()
            },
            Code::PlanInputsUnresolved,
        ),
    ] {
        let err = fx
            .prepare_approval_with(&bad, &|_| -> Result<Option<PathBuf>> {
                panic!("a stale approval must not reach the Python check")
            })
            .unwrap_err();
        assert_eq!(err.coded().code, code, "{err}");
        assert_eq!(fx.prepares.load(Ordering::SeqCst), 0);
        assert_eq!(std::fs::read(&fx.pack_path).unwrap(), original_pack);
    }

    let python = fx.python_path.clone();
    let approved = fx
        .prepare_with(&|build| {
            assert_eq!(build.build.version, "v0.8.0");
            Ok(Some(python.clone()))
        })
        .expect("the exact user-approved inputs can be prepared");
    assert_eq!(fx.prepares.load(Ordering::SeqCst), 1);
    assert_eq!(
        approved.prepared.artifacts.get("serve_python"),
        Some(&fx.python_path)
    );
    assert_eq!(approved.identity().shards[0].path, MODEL_ID);
    assert!(matches!(approved.identity().vision, Vision::Off));
    match &approved.identity().artifacts {
        Artifacts::Derived { fingerprint, files } => {
            assert_eq!(fingerprint, &"f".repeat(64));
            assert_eq!(
                files.len(),
                1,
                "the serving interpreter is not a converted model artifact"
            );
            let pack = &files["pack"];
            assert_eq!(pack.path, "derived/basalt/pack/tiny.basalt");
            assert_eq!(pack.sha256, sha256_bytes(&original_pack));
            assert_eq!(pack.size_bytes, original_pack.len() as u64);
        }
        Artifacts::Direct => panic!("a GGUF launch must retain its derived pack identity"),
    }

    let engine = fx.engine();
    let first = engine
        .launch(&approved.prepared, &fx.preset(), &fx.hardware(), 43_101)
        .expect("the approved plan produces a launch spec");
    let second = engine
        .launch(&approved.prepared, &fx.preset(), &fx.hardware(), 43_102)
        .expect("a port retry does not prepare again");
    assert_eq!(first.executable, second.executable);
    assert_eq!(
        first.args, second.args,
        "the port lives only in the generated config"
    );
    assert!(
        first
            .args
            .windows(2)
            .any(|w| w[0] == "--python" && Path::new(&w[1]) == fx.python_path)
    );
    assert_eq!(first.endpoint.port, 43_101);
    assert_eq!(second.endpoint.port, 43_102);
    first.validate(&fx.plan.build.root, 43_101).unwrap();
    second.validate(&fx.plan.build.root, 43_102).unwrap();
    assert_eq!(
        fx.prepares.load(Ordering::SeqCst),
        1,
        "launch never converts or prepares"
    );
    assert_eq!(
        engine.stop(&first),
        None,
        "the registry owns the process-tree stop"
    );

    let config: serde_json::Value = serde_json::from_str(&first.files[0].contents).unwrap();
    assert_eq!(config["server"]["host"], "127.0.0.1");
    assert_eq!(config["server"]["port"], 43_101);
    assert_eq!(config["engine"]["max-running"], 3);
    assert!(config["engine"].get("resident-budget-gib").is_none());
    assert_eq!(
        config["models"][0]["model"].as_str(),
        Some(fx.pack_path.to_string_lossy().as_ref())
    );
    let devices = engine.device_set_readonly(&approved.prepared, &fx.hardware());
    assert_eq!(devices.requested, Devices::Cards(vec![0]));
    assert_eq!(devices.effective_cards(), Some(&[0][..]));
}

#[test]
fn python_recovery_failure_keeps_the_pack_and_previous_launch() {
    let fx = Fixture::new();
    let original_model = std::fs::read(&fx.model_path).unwrap();
    let original_pack = std::fs::read(&fx.pack_path).unwrap();
    let calls = AtomicUsize::new(0);
    let python = fx.python_path.clone();
    let check = |_: &InstalledBuild| {
        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Ok(Some(python.clone()));
        }
        Err(Error::refused(
            Code::BasaltServePythonUnready,
            "Basalt v0.8.0 cannot start: the fixture environment lacks jinja2. Use this build's isolated Basalt environment; do not modify the shared Python or the downloaded build folder.",
            serde_json::Map::from_iter([
                ("detail".into(), json!("lacks jinja2")),
                ("mode".into(), json!("downloaded")),
            ]),
        ))
    };
    let first = fx
        .prepare_with(&check)
        .expect("the first environment passes");
    let first_spec = fx
        .engine()
        .launch(&first.prepared, &fx.preset(), &fx.hardware(), 43_111)
        .unwrap();
    let err = fx
        .prepare_with(&check)
        .expect_err("the second dependency validation fails before preparing");
    assert_eq!(err.coded().code, Code::BasaltServePythonUnready);
    assert!(
        err.to_string().contains("isolated Basalt environment"),
        "{err}"
    );
    assert_eq!(
        fx.prepares.load(Ordering::SeqCst),
        1,
        "failure ran no preparation or conversion"
    );
    assert_eq!(std::fs::read(&fx.model_path).unwrap(), original_model);
    assert_eq!(std::fs::read(&fx.pack_path).unwrap(), original_pack);
    // A failed later check does not invalidate the already prepared value or rewrite its launch.
    let still_valid = fx
        .engine()
        .launch(&first.prepared, &fx.preset(), &fx.hardware(), 43_112)
        .unwrap();
    assert_eq!(first_spec.args, still_valid.args);
    assert_eq!(
        first_spec.files[0].contents,
        still_valid.files[0].contents.replace("43112", "43111")
    );
}

/// The helper understands the contract's readiness and warm-up requests. Basalt itself supplies
/// the real `serve --config`, generated JSON and `--python` arguments; only the helper's own port
/// and alias switches are appended by this test wrapper.
struct HelperBasalt(BasaltEngine);

impl Engine for HelperBasalt {
    fn manifest(&self) -> &EngineManifest {
        self.0.manifest()
    }

    fn capabilities(&self, build: &EngineBuild, hw: &HardwareFacts) -> Capabilities {
        self.0.capabilities(build, hw)
    }

    fn device_set(
        &self,
        prepared: &plinth_engines::contract::Prepared,
        hw: &HardwareFacts,
    ) -> DeviceSet {
        self.0.device_set(prepared, hw)
    }

    fn device_set_readonly(
        &self,
        prepared: &plinth_engines::contract::Prepared,
        hw: &HardwareFacts,
    ) -> DeviceSet {
        self.0.device_set_readonly(prepared, hw)
    }

    fn launch(
        &self,
        prepared: &plinth_engines::contract::Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        let mut spec = self.0.launch(prepared, preset, hw, port)?;
        spec.args.extend([
            "--port".into(),
            port.to_string(),
            "--alias".into(),
            spec.endpoint.alias.clone(),
        ]);
        Ok(spec)
    }

    fn health<'a>(&'a self, spec: &'a LaunchSpec) -> Fut<'a, Health> {
        self.0.health(spec)
    }

    fn stop(&self, spec: &LaunchSpec) -> Option<StopPlan> {
        self.0.stop(spec)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn approved_plan_starts_warms_up_saves_and_stops() {
    let fx = Fixture::new();
    let python = fx.python_path.clone();
    let plan = fx
        .prepare_with(&|_| Ok(Some(python.clone())))
        .expect("approved preparation");
    let registry =
        InstanceRegistry::new(InstanceStore::new(&fx.lib), Arc::new(PortRegistry::new()));
    let helper = HelperBasalt(fx.engine());
    let launch = InstanceLaunch {
        engine: Arc::new(helper),
        content: Some(plan.content.clone()),
        prepared: plan.prepared.clone(),
        preset: fx.preset(),
        hw: fx.hardware(),
        locks: plinth_engines::mtp::lock_paths(&[fx.model_path.clone()]).unwrap(),
        ready_timeout: Some(Duration::from_secs(15)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let receipt = store::PublishedLaunch::start_for(
        &registry,
        &fx.instance,
        launch,
        plan.identity().clone(),
        &fx.approved,
        &fx.approved,
    )
    .await
    .expect("the real registry publishes the approved Basalt launch");
    let outcome = receipt.outcome();
    assert!(outcome.published);
    let port = outcome.port.expect("published loopback port");
    assert!(outcome.pid.is_some());
    let config =
        std::fs::read_to_string(outcome.run_dir.as_ref().unwrap().join("basalt_config.json"))
            .expect("the registry wrote Basalt's run config");
    let config: serde_json::Value = serde_json::from_str(&config).unwrap();
    assert_eq!(config["server"]["port"], port);
    assert_eq!(config["engine"]["max-running"], 3);
    assert_eq!(config["models"][0]["alias"], "basalt-test");

    // The approval receipt binds this exact live generation; the schema-1 instance is not upgraded.
    receipt.save(plan.identity(), &fx.approved).unwrap();
    let legacy: serde_json::Value = serde_json::from_slice(
        &std::fs::read(registry.store().path("basalt-test").unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(legacy["schema"], 1);
    assert!(
        fx.lib
            .root()
            .join("launch-identities/basalt-test.json")
            .is_file()
    );

    let stopped = registry.stop("basalt-test").await.expect("stop succeeds");
    assert!(
        stopped.error.is_none(),
        "{:?}",
        stopped.error.map(|e| e.detail().to_string())
    );
    assert!(registry.published_port("basalt-test").await.is_none());
    let deadline = Instant::now() + Duration::from_secs(10);
    while std::net::TcpStream::connect(("127.0.0.1", port)).is_ok() {
        assert!(
            Instant::now() < deadline,
            "the fake Basalt process survived stop"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let current = registry.store().get("basalt-test").unwrap();
    store::recheck(
        registry.store(),
        &current,
        plan.identity(),
        &fx.approved,
        &fx.approved,
    )
    .expect("a clean stop preserves the approved launch identity");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn basalt_update_fences_route_and_adoption_on_same_build_reselection() {
    use plinth_engines::gateway::{Gateway, GatewayConfig};
    use plinth_engines::host::EngineHost;

    let mut fx = Fixture::new();
    let alias = "basalt-approved-test";
    fx.instance.alias = alias.into();
    fx.plan.options.alias = Some(alias.into());
    fx.adapter.prepared.options.alias = Some(alias.into());
    let registry = InstanceRegistry::new(InstanceStore::new(&fx.lib), Arc::new(PortRegistry::new()));
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    }).await.unwrap();
    let host = Arc::new(EngineHost::new(fx.lib.clone(), gw));
    host.set_adopted_registry(Some(registry.clone()));
    let locks = || plinth_engines::mtp::lock_paths(std::slice::from_ref(&fx.model_path)).unwrap();
    let plan = fx.prepare_with(&|_| Ok(Some(fx.python_path.clone()))).unwrap();
    let launch = |locks| InstanceLaunch {
        engine: Arc::new(HelperBasalt(fx.engine())),
        prepared: plan.prepared.clone(),
        preset: fx.preset(),
        hw: fx.hardware(),
        locks,
        content: Some(plan.content.clone()),
        ready_timeout: Some(Duration::from_secs(15)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let select = || plinth_engines::active::write(
        &fx.lib, EngineId::Basalt, "v0.8.0-cuda13", None, "same build",
    ).unwrap();
    let selected = select();
    let register = |pointer| registry.register_approved_session_checked(
        fx.instance.clone(), &host, Some(pointer),
    );
    let start = |token| store::PublishedLaunch::start_approved_session(
        &registry, token, &fx.instance, launch(locks()), plan.identity().clone(), &fx.approved, &fx.approved,
    );

    let token = register(&selected).await.unwrap();
    let next = select();
    assert_ne!(selected, next);
    assert!(start(token).await.is_err());
    assert!(registry.get(alias).await.is_none());

    let token = register(&next).await.unwrap();
    let receipt = start(token).await.unwrap();
    let live = receipt.token().unwrap();
    receipt.save(plan.identity(), &fx.approved).unwrap();
    let latest = select();
    assert!(store::PublishedLaunch::adopt_live(
        &registry, live, &host, None, alias, &launch(locks()), plan.identity(), &fx.approved, &fx.approved,
    ).is_none());
    assert!(host.running().is_none());
    registry.stop_generation(alias, live).await.unwrap();
    assert_eq!(plinth_engines::active::read(&fx.lib, EngineId::Basalt), Some(latest));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approved_session_binds_library_generation_and_live_owner() {
    use plinth_engines::gateway::{Gateway, GatewayConfig};
    use plinth_engines::host::EngineHost;

    let mut fx = Fixture::new();
    let alias = "basalt-approved-test";
    fx.instance.alias = alias.into();
    fx.plan.options.alias = Some(alias.into());
    fx.adapter.prepared.options.alias = Some(alias.into());
    let registry = InstanceRegistry::new(InstanceStore::new(&fx.lib), Arc::new(PortRegistry::new()));
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    }).await.unwrap();
    let host = Arc::new(EngineHost::new(fx.lib.clone(), gw));
    host.set_adopted_registry(Some(registry.clone()));
    let token = registry.register_approved_session(fx.instance.clone(), &host).await.unwrap();
    let locks = || plinth_engines::mtp::lock_paths(std::slice::from_ref(&fx.model_path)).unwrap();
    let held = locks();
    let plan = fx.prepare_with(&|_| Ok(Some(fx.python_path.clone()))).unwrap();
    let launch = |locks| InstanceLaunch {
        engine: Arc::new(HelperBasalt(fx.engine())),
        prepared: plan.prepared.clone(),
        preset: fx.preset(),
        hw: fx.hardware(),
        locks,
        content: Some(plan.content.clone()),
        ready_timeout: Some(Duration::from_secs(15)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    let receipt = store::PublishedLaunch::start_approved_session(
        &registry, token, &fx.instance, launch(held), plan.identity().clone(), &fx.approved, &fx.approved,
    ).await.unwrap();
    let live = receipt.token().unwrap();
    receipt.save(plan.identity(), &fx.approved).unwrap();
    let adopt = |expected| store::PublishedLaunch::adopt_live(
        &registry, live, &host, expected, alias, &launch(locks()), plan.identity(), &fx.approved, &fx.approved,
    );
    let ad = adopt(None).expect("the freshly verified launch belongs to this attachment");
    let run = host.running().unwrap();
    assert_eq!(run.model_library_id.as_deref(), Some(MODEL_ID));
    assert_eq!(run.options.mmproj, Some(MmprojChoice::Off));
    assert_eq!(ad.runner_token(), live);
    assert!(registry.stop_generation(alias, token).await.unwrap().error.is_some());
    assert_eq!(registry.published_port(alias).await, Some(run.port));
    assert!(!registry.store().exists(alias));
    assert!(host.bench_settings("not-this-generation").await.is_null());
    host.set_adopted_registry(None);
    host.set_adopted_registry(Some(registry.clone()));
    assert!(adopt(Some(ad.generation)).is_none(), "a new attachment cannot adopt the prior session");
    assert_eq!(host.adopted_run(), Some(ad.clone()));
    host.stop_adopted_for_switch(&ad).await.unwrap();
    assert!(registry.get(alias).await.is_none());
}

#[test]
fn approved_projector_requires_its_own_lock_and_current_content() {
    let mut fx = Fixture::new();
    let auto = fx.model_path.with_file_name("mmproj-F16.gguf");
    let chosen = fx.lib.root().join("models/owner/other/main/mmproj-F16.gguf");
    std::fs::create_dir_all(chosen.parent().unwrap()).unwrap();
    for (path, name) in [(&auto, "auto"), (&chosen, "chosen")] {
        let bytes = GgufBuilder::new()
            .kv("general.architecture", V::Str("clip".into()))
            .kv("general.name", V::Str(name.into()))
            .tensor("fixture.projector", &[128, 128], 0)
            .build(64);
        std::fs::write(path, bytes).unwrap();
        model_digest::ensure(&fx.lib, "fixture projector", path, &NoProgress).unwrap();
    }
    let automatic = qwen4::basalt_input_identity_now(&fx.lib, &fx.plan.model, None);
    assert!(automatic.approvable());
    let off = fx.prepare_with(&|_| Ok(None)).unwrap();
    assert!(matches!(off.identity().vision, Vision::Off));
    assert_ne!(automatic.id, fx.approved.id);
    let choice = Some(MmprojChoice::File(chosen.clone()));
    fx.plan.options.mmproj = choice.clone();
    fx.adapter.prepared.options.mmproj = choice.clone();
    fx.approved = qwen4::basalt_input_identity(&fx.lib, &fx.plan.model, choice.as_ref());
    assert_ne!(automatic.id, fx.approved.id);
    fx.plan.input_identity = Some(fx.approved.clone());
    let plan = fx.prepare_with(&|_| Ok(None)).unwrap();
    let Vision::File(stamp) = &plan.identity().vision else { panic!("lost explicit projector") };
    assert_eq!(stamp.path, "owner/other/main/mmproj-F16.gguf");
    let mut launch = InstanceLaunch {
        engine: Arc::new(HelperBasalt(fx.engine())),
        content: Some(plan.content.clone()),
        prepared: plan.prepared.clone(),
        preset: fx.preset(),
        hw: fx.hardware(),
        locks: plinth_engines::mtp::lock_paths(&[fx.model_path.clone(), auto.clone()]).unwrap(),
        ready_timeout: None,
        poll_interval: None,
    };
    let check = |launch: &InstanceLaunch| store::PublishedLaunch::check_workbench(
        &InstanceStore::new(&fx.lib), &fx.instance, launch, plan.identity(),
    );
    assert!(check(&launch).is_err(), "locking Auto must not authorize the explicit projector");
    launch.locks = plinth_engines::mtp::lock_paths(&[fx.model_path.clone(), chosen.clone()]).unwrap();
    check(&launch).unwrap();
    drop(launch);
    std::fs::copy(auto, &chosen).unwrap();
    assert!(plan.content.recheck_stamp(&chosen, stamp).is_err());
    assert!(fx.prepare_with(&|_| panic!("a stale choice reached Python")).is_err());
}

fn check_locked_model(fx: &Fixture, plan: &BasaltLaunchPlan) -> std::result::Result<(), String> {
    let launch = InstanceLaunch {
        engine: Arc::new(HelperBasalt(fx.engine())),
        prepared: plan.prepared.clone(),
        preset: fx.preset(),
        hw: fx.hardware(),
        locks: plinth_engines::mtp::lock_paths(&fx.plan.model.shards).unwrap(),
        content: Some(plan.content.clone()),
        ready_timeout: None,
        poll_interval: None,
    };
    store::PublishedLaunch::check_workbench(
        &InstanceStore::new(&fx.lib), &fx.instance, &launch, plan.identity(),
    )
}

#[test]
fn approved_basalt_accepts_the_library_hardlink_but_not_a_copy() {
    use plinth_core::cas::{BlobEntry, Cas, Index, Storage};
    let fx = Fixture::new();
    let sha = fx.instance.model.sha256.clone().unwrap();
    let cas = Cas::open(fx.lib.root().join("store")).unwrap();
    let blob = cas.blob_path(&sha).unwrap();
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::hard_link(&fx.model_path, &blob).unwrap();
    let mut index = Index::default();
    index.blobs.insert(sha, BlobEntry {
        size: fx.plan.model.total_bytes, storage: Storage::Copy, added_unix: 0, manifests: Default::default(),
    });
    index.save_atomic(&fx.lib.root().join("store/index.json")).unwrap();
    let plan = fx.prepare_with(&|_| Ok(None)).unwrap();
    check_locked_model(&fx, &plan).unwrap();
    std::fs::remove_file(&blob).unwrap();
    std::fs::copy(&fx.model_path, &blob).unwrap();
    assert!(check_locked_model(&fx, &plan).is_err());
}

#[test]
fn approved_native_vision_needs_only_the_pack() {
    let mut fx = Fixture::new();
    let id = "owner/repo/main/native.basalt";
    let pack = fx.lib.root().join("models").join(id);
    std::fs::copy(&fx.pack_path, &pack).unwrap();
    let model = plinth_engines::basalt::native_pack::model_files(&pack).unwrap();
    fx.instance.model.library_id = id.into();
    fx.instance.model.name = "native.basalt".into();
    fx.instance.model.size_bytes = model.total_bytes;
    fx.instance.model.sha256 = Some(model_digest::ensure(&fx.lib, "native", &pack, &NoProgress).unwrap());
    fx.approved = qwen4::input_identity(&fx.lib, &model);
    fx.plan.model = model.clone();
    fx.plan.native_pack = Some(pack.clone());
    fx.plan.input_identity = Some(fx.approved.clone());
    fx.plan.options.mmproj = Some(MmprojChoice::File(pack.with_file_name("unused.gguf")));
    fx.adapter.prepared.model = model;
    fx.adapter.prepared.artifacts.insert("pack".into(), pack);
    fx.adapter.prepared.options = fx.plan.options.clone();
    let plan = fx.prepare_with(&|_| Ok(None)).unwrap();
    assert!(plan.identity().vision_override);
    assert!(matches!(plan.identity().vision, Vision::Auto(None)));
    assert_eq!(plan.prepared.options.mmproj, fx.plan.options.mmproj);
    check_locked_model(&fx, &plan).unwrap();
}

#[test]
fn native_pack_and_foreign_formats_cannot_be_confused() {
    let fx = Fixture::new();
    let python = fx.python_path.clone();
    let plan = fx.prepare_with(&|_| Ok(Some(python.clone()))).unwrap();
    assert_eq!(plan.prepared.model.format, ModelFormat::Gguf);
    let mut foreign = plan.prepared.clone();
    foreign.model.format = ModelFormat::StrataPack;
    let err = fx
        .engine()
        .launch(&foreign, &fx.preset(), &fx.hardware(), 43_121)
        .unwrap_err();
    assert!(err.to_string().contains("Strata pack"), "{err}");

    let mut extra = plan.prepared.clone();
    extra.options.extra_args = vec!["--must-not-disappear".into()];
    let err = fx
        .engine()
        .launch(&extra, &fx.preset(), &fx.hardware(), 43_122)
        .unwrap_err();
    assert!(
        err.to_string().contains("cannot take extra arguments"),
        "{err}"
    );
}
