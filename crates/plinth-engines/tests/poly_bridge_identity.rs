//! Independent regression tests for the PolyStrata launch bridge and the instance registration
//! path: tiny self-made fixtures only, no real engine, no model loading, no GPU and no network.
//!
//! The fake build is a folder with `engine.json`, a few placeholder files and a control tree. The
//! launch preview reads the build and model headers and builds the child command line; it never
//! executes the Python interpreter or the engine. The registration test uses the real
//! `InstanceStore` and `run_info_for_instance` with a content hash, then publishes and clears the
//! run on a real `EngineHost` without starting a process.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use plinth_engines::contract::{
    BlockCode, ContractError, Engine, EngineBuild, ModelFormat, ModelRef as ContractModelRef,
    Prepared as ContractPrepared,
};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::host::{Ended, EngineHost};
use plinth_engines::instances::{
    EngineRef, Instance, InstanceStore, LaunchParams, ModelRef as InstanceModelRef,
};
use plinth_engines::library::Library;
use plinth_engines::manage::run_info_for_instance;
use plinth_engines::polystrata::bridge::PolystrataEngine;
use plinth_engines::polystrata::PolyStrataAdapter;
use plinth_engines::types::{
    Backend, EngineId, LaunchOptions, Preset, PresetId, Tuning,
};
use plinth_hub::gguf::builder::{GgufBuilder, V};
use sha2::{Digest, Sha256};

const REPO: &str = "owner/repo";
const FILE: &str = "model.gguf";
const LIBRARY_ID: &str = "owner/repo/main/model.gguf";
const PORT: u16 = 43210;

struct Fixture {
    _tmp: tempfile::TempDir,
    lib: Library,
    build_dir: PathBuf,
    exe: PathBuf,
    python: PathBuf,
    control_dir: PathBuf,
    model_path: PathBuf,
    model_size: u64,
    model_sha: String,
    build: plinth_engines::types::InstalledBuild,
}

fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn tiny_gguf() -> Vec<u8> {
    GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.block_count", V::U32(41))
        .kv("qwen4exp.context_length", V::U32(4096))
        .tensor("blk.0.attn_q.weight", &[128, 128], 0)
        .build(64)
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().expect("isolated temporary folder");
    let lib = Library::new(tmp.path().join("lib"));
    let build_dir = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
    std::fs::create_dir_all(&build_dir).unwrap();
    let exe = build_dir.join("strata-poly.exe");
    std::fs::write(&exe, b"self-made fake strata-poly fixture; never executed").unwrap();

    let control_dir = tmp.path().join("strata-control");
    std::fs::create_dir_all(control_dir.join("tools")).unwrap();
    std::fs::create_dir_all(control_dir.join("serve")).unwrap();
    std::fs::write(control_dir.join("tools").join("strata_tokenizer.py"), b"# fake tokenizer tool").unwrap();
    std::fs::write(control_dir.join("serve").join("server.py"), b"# fake control server").unwrap();
    let python = tmp.path().join("python.exe");
    std::fs::write(&python, b"self-made fake python fixture; never executed").unwrap();

    std::fs::write(
        build_dir.join("engine.json"),
        serde_json::json!({
            "engine": "polystrata",
            "version": "0.1.66",
            "backend": "cuda13",
            "commit": null,
            "mode": "downloaded",
            "server_exe": "strata-poly.exe",
            "bin_dir": "",
            "components": {
                "python": python.to_string_lossy(),
                "control_dir": control_dir.to_string_lossy()
            },
            "imported_from": null,
            "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    let build = plinth_engines::engine_build::installed_from(&build_dir).expect("fixture engine.json is readable");
    assert_eq!(build.build.engine, EngineId::Polystrata);
    assert_eq!(build.build.version, "0.1.66");

    let model_path = lib.root().join("models").join(REPO).join("main").join(FILE);
    std::fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    let model_bytes = tiny_gguf();
    std::fs::write(&model_path, &model_bytes).unwrap();
    let model_size = model_bytes.len() as u64;
    let model_sha = sha_hex(&model_bytes);

    Fixture {
        _tmp: tmp,
        lib,
        build_dir,
        exe,
        python,
        control_dir,
        model_path,
        model_size,
        model_sha,
        build,
    }
}

fn preset() -> Preset {
    Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "test preset".into() }
}

fn test_hardware() -> HardwareFacts {
    HardwareFacts { gpus: Vec::new(), ram_total_bytes: 32 << 30, ram_free_bytes: Some(16 << 30) }
}

fn contract_prepared(fx: &Fixture, format: ModelFormat) -> ContractPrepared {
    let tokenizer = fx.control_dir.join("fake-tokenizer.json");
    ContractPrepared {
        build: EngineBuild::of(&fx.build),
        model: ContractModelRef {
            name: "model".into(),
            format,
            files: vec![fx.model_path.clone()],
            companions: Vec::new(),
            total_bytes: fx.model_size,
        },
        options: LaunchOptions {
            alias: Some("poly-alias".into()),
            context: Some(2048),
            tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() },
            ..Default::default()
        },
        artifacts: BTreeMap::from([("tokenizer".to_string(), tokenizer)]),
        fingerprint: "f".repeat(64),
    }
}

fn bridge(fx: &Fixture) -> PolystrataEngine {
    let adapter: Arc<dyn plinth_engines::adapter::EngineAdapter> = Arc::new(PolyStrataAdapter::new(fx.lib.clone()));
    PolystrataEngine::for_build_shared(adapter, &fx.build)
}

#[test]
fn launch_preview_uses_the_recorded_python_and_isolated_windows_arguments() {
    let fx = fixture();
    let prepared = contract_prepared(&fx, ModelFormat::Gguf);
    let spec = bridge(&fx)
        .launch(&prepared, &preset(), &test_hardware(), PORT)
        .expect("the bridge builds a launch preview");

    // The interpreter and control server are the exact recorded files; nothing is resolved from PATH.
    assert_eq!(spec.engine_id.as_str(), "polystrata");
    assert_eq!(spec.executable, fx.python);
    let server_py = fx.control_dir.join("serve").join("server.py");
    let sep = if cfg!(windows) { "\\" } else { "/" };
    let config_path = format!("{{run_dir}}{sep}strata-run.json");
    let expected_args = vec![
        server_py.to_string_lossy().into_owned(),
        "--engine".into(),
        "strata".into(),
        "--config".into(),
        config_path.clone(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        PORT.to_string(),
        "--offline".into(),
        "--no-api-key".into(),
    ];
    assert_eq!(spec.args, expected_args);
    assert_eq!(spec.cwd, PathBuf::from("{run_dir}"));
    assert_eq!(spec.endpoint.port, PORT);
    assert_eq!(spec.endpoint.health_path, "/health");
    assert_eq!(spec.endpoint.alias, "poly-alias");

    // Isolation is explicit on the child: no user site, no bytecode writes, UTF-8, loopback, offline.
    assert_eq!(
        spec.env,
        BTreeMap::from([
            ("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string()),
            ("PYTHONNOUSERSITE".to_string(), "1".to_string()),
            ("PYTHONUTF8".to_string(), "1".to_string()),
        ])
    );
    assert_eq!(spec.files.len(), 1);
    assert_eq!(spec.files[0].name, "strata-run.json");
    let cfg: serde_json::Value = serde_json::from_str(&spec.files[0].contents).expect("run config is JSON");
    assert_eq!(cfg["exe"].as_str(), Some(fx.exe.to_string_lossy().as_ref()));
    assert_eq!(cfg["cwd"].as_str(), Some("{run_dir}"));
    assert_eq!(cfg["log"].as_str(), Some(format!("{{run_dir}}{sep}strata-poly.log").as_str()));
    assert_eq!(cfg["host"].as_str(), Some("127.0.0.1"));
    assert_eq!(cfg["port"].as_u64(), Some(PORT as u64));
    assert_eq!(cfg["arch"].as_str(), Some("qwen4exp"));
    assert_eq!(cfg["backend"].as_str(), Some("cuda"));
    assert_eq!(cfg["drafting"].as_str(), Some("auto"));
    assert_eq!(cfg["qwen4_mtp_mode"].as_str(), Some("auto"));
    assert_eq!(cfg["model_name"].as_str(), Some("poly-alias"));
    let engine_args = cfg["args"].as_array().expect("engine args array");
    let as_strings: Vec<&str> = engine_args.iter().filter_map(|v| v.as_str()).collect();
    assert!(as_strings.windows(2).any(|w| w == ["--model", fx.model_path.to_string_lossy().as_ref()]));
    assert!(as_strings.windows(2).any(|w| w == ["--max-context", "2048"]));
    let threads = as_strings.windows(2).find(|w| w[0] == "--threads").expect("threads flag");
    assert!(threads[1].parse::<u32>().is_ok_and(|n| n > 0), "threads: {threads:?}");
    assert!(as_strings.windows(2).any(|w| w == ["--vram-reserve-mib", "512"]));
    assert!(as_strings.windows(2).any(|w| w == ["--kv", "fp16"]));

    // The structural check accepts the recorded interpreter outside the build folder and returns its
    // canonical path; that is the file the registry may spawn. No program was run by this test.
    let canonical_python = fx.python.canonicalize().unwrap();
    assert_eq!(spec.validate(&fx.build_dir, PORT).unwrap(), canonical_python);
    assert!(fx.control_dir.join("serve").join("server.py").is_file());
}

#[test]
fn launch_cannot_name_an_unrecorded_program_or_another_port() {
    let fx = fixture();
    let prepared = contract_prepared(&fx, ModelFormat::Gguf);
    let spec = bridge(&fx).launch(&prepared, &preset(), &test_hardware(), PORT).unwrap();

    // A different file outside the build folder is refused even if it exists and even for PolyStrata.
    let foreign = fx._tmp.path().join("other-python.exe");
    std::fs::write(&foreign, b"not recorded").unwrap();
    let mut tampered = spec.clone();
    tampered.executable = foreign;
    let err = tampered.validate(&fx.build_dir, PORT).unwrap_err();
    assert_eq!(err.code, BlockCode::ExecutableOutsideBuild, "{err}");

    // The exception is only for the three bundled-python engines: llama.cpp may not use it.
    let mut wrong_engine = spec.clone();
    wrong_engine.engine_id = plinth_engines::types::EngineId::LlamaCpp.into();
    let err = wrong_engine.validate(&fx.build_dir, PORT).unwrap_err();
    assert_eq!(err.code, BlockCode::ExecutableOutsideBuild, "{err}");

    // The port belongs to the caller.
    let err = spec.validate(&fx.build_dir, PORT + 1).unwrap_err();
    assert_eq!(err.code, BlockCode::InvalidLaunchSpec, "{err}");
}

#[test]
fn the_bridge_refuses_a_non_gguf_model_before_launching() {
    let fx = fixture();
    for format in [ModelFormat::StrataPack, ModelFormat::BasaltPack, ModelFormat::SherpaOnnx] {
        let prepared = contract_prepared(&fx, format);
        let err = bridge(&fx).launch(&prepared, &preset(), &test_hardware(), PORT).unwrap_err();
        match err {
            ContractError::Blocked(block) => assert_eq!(block.code, BlockCode::IncompatibleFormat, "{}: {}", format.label(), block),
            ContractError::Failed(e) => panic!("{} must be a structural block, got engine failure: {:?}", format.label(), e),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_polystrata_instance_resolves_its_pinned_build_hash_and_publishes_then_clears() {
    let fx = fixture();
    let def = Instance::new(
        "poly-test",
        None,
        EngineRef::from_build(&fx.build, &fx.lib),
        InstanceModelRef {
            sha256: Some(fx.model_sha.clone()),
            library_id: LIBRARY_ID.into(),
            name: FILE.into(),
            size_bytes: fx.model_size,
            shards: 1,
        },
        LaunchParams { preset: PresetId::Balanced, ..Default::default() },
    );
    def.validate().expect("the instance fixture is valid");
    InstanceStore::new(&fx.lib).put(&def).expect("the registration is written");
    let stored = InstanceStore::new(&fx.lib).get("poly-test").expect("the registration is read back");
    assert_eq!(stored.model.library_id, LIBRARY_ID);
    assert_eq!(stored.engine.version.as_deref(), Some("0.1.66"));

    // Actual registration path: pinned build selected, model content hash checked, RunInfo built.
    let info = run_info_for_instance(&fx.lib, &stored, PORT).expect("the registered instance resolves");
    assert_eq!(info.engine, EngineId::Polystrata);
    assert_eq!(info.build.version, "0.1.66");
    assert_eq!(info.build.backend, Backend::Cuda13);
    assert_eq!(info.build.dir_name(), "0.1.66-cuda13");
    assert_eq!(info.model_path.canonicalize().unwrap(), fx.model_path.canonicalize().unwrap());
    assert_eq!(info.alias, "poly-test");
    assert_eq!(info.instance, "poly-test");
    assert_eq!(info.port, PORT);
    assert_eq!(info.options.build.as_ref().map(|b| b.dir_name()).as_deref(), Some("0.1.66-cuda13"));
    assert_eq!(info.options.alias.as_deref(), Some("poly-test"));

    // Publishing and clearing on a real host is what the desktop's publish/stop path uses for
    // /v1, the monitor and the speed test.
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(fx.lib.clone(), gw);
    let watch = host.running_watch();
    host.adopt_run(info.clone());
    let running = host.running().expect("the adopted run is visible to the host");
    assert_eq!((running.alias.as_str(), running.port, running.engine), ("poly-test", PORT, EngineId::Polystrata));
    assert_eq!(watch.borrow().run.as_ref().map(|r| r.alias.as_str()), Some("poly-test"));
    let published_seq = watch.borrow().seq;
    host.clear_run();
    assert!(host.running().is_none(), "a stopped instance stops being reported");
    let after = watch.borrow();
    assert!(after.seq > published_seq);
    assert!(after.run.is_none());
    assert!(matches!(after.last_end, Some((_, Ended::Stopped))), "{:?}", after.last_end);

    // Strict content identity: a different file at the same row is refused with 422, never started.
    std::fs::write(&fx.model_path, b"GGUF-but-not-the-recorded-bytes").unwrap();
    let err = run_info_for_instance(&fx.lib, &stored, PORT).expect_err("changed content must not resolve");
    assert_eq!(err.status, 422, "{}", err.message);
    assert_eq!(err.code, "instance_model_mismatch");
}

#[test]
fn a_missing_pinned_build_is_refused_and_never_falls_back_to_the_installed_one() {
    let fx = fixture();
    let def = Instance::new(
        "stale-pin",
        None,
        EngineRef::new(EngineId::Polystrata, "0.0.0", Backend::Cuda13, None),
        InstanceModelRef {
            sha256: Some(fx.model_sha.clone()),
            library_id: LIBRARY_ID.into(),
            name: FILE.into(),
            size_bytes: fx.model_size,
            shards: 1,
        },
        LaunchParams::default(),
    );
    // A pinned record with a build that is not installed is structurally refused; 0.1.66 is present but not used.
    def.validate().unwrap();
    let err = run_info_for_instance(&fx.lib, &def, PORT).expect_err("a missing pinned build must be refused");
    assert_eq!(err.status, 400, "{}", err.message);
    assert_eq!(err.code, "instance_invalid");
    assert!(err.message.contains("0.0.0-cuda13"), "{}", err.message);
}

#[test]
fn workbench_replays_an_unanswered_probe_and_refuses_a_replaced_control_record() {
    use plinth_engines::{GpuFacts, GpuVendor};
    let fx = fixture();
    let engine = PolystrataEngine::for_workbench(Arc::new(PolyStrataAdapter::new(fx.lib.clone())), &fx.build);
    let mut prepared = contract_prepared(&fx, ModelFormat::Gguf);
    let dir = fx.control_dir.join("tokenizer");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("tokenizer.json"), "{}").unwrap();
    prepared.artifacts.insert("tokenizer".into(), dir);
    let mut hw = test_hardware();
    hw.gpus = [10000, 1000].into_iter().map(|free| GpuFacts {
        name: "fixture".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 12000,
        vram_free_mib: Some(free), compute_capability: Some((8, 9)), driver_version: None,
        uuid: None,
    }).collect();
    prepared.options.tuning.devices = Some(Devices::Cards(vec![1]));
    prepared.options.extra_args = vec!["--max-ctx=3072".into()];
    let devices = engine.device_set_readonly(&prepared, &hw);
    assert_eq!(devices.effective_cards(), Some(&[1][..]));
    let spec = engine.launch(&prepared, &preset(), &hw, PORT).unwrap();
    assert_eq!(spec.env["CUDA_VISIBLE_DEVICES"], "1");
    assert_eq!(plinth_engines::polystrata::bridge::workbench_context(&spec.files), Some(3072));
    assert_eq!(spec.validate(&fx.build_dir, PORT).unwrap(), fx.python.canonicalize().unwrap());

    // Even a new interpreter containing identical bytes is a different launch.
    let other = fx.control_dir.join("another-python.exe");
    std::fs::copy(&fx.python, &other).unwrap();
    let record = fx.build_dir.join("engine.json");
    let mut json: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    json["components"]["python"] = serde_json::json!(other);
    std::fs::write(record, json.to_string()).unwrap();
    let err = engine.launch(&prepared, &preset(), &hw, PORT).unwrap_err();
    assert_eq!(err.block().unwrap().code, BlockCode::NoMatchingBuild);
}
