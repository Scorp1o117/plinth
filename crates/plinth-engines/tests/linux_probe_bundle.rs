#![cfg(target_os = "linux")]
//! Regression for Linux GPU probes missing a CUDA build's bundled libraries.
//!
//! The stand-in executable is compiled here, linked against a private shared library with no
//! RPATH/RUNPATH, so it can start only when the child's `LD_LIBRARY_PATH` has the build folder
//! ahead of the inherited entries. The cold-cache Workbench request must probe successfully,
//! plan the effective cards the same way the supervisor does, and reuse its per-build files on
//! warm starts without running the build again.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use plinth_engines::adapter::EngineAdapter;
use plinth_engines::contract::runner::ProcessProbeRunner;
use plinth_engines::contract::{Engine, EngineBuild, LaunchSpec, Prepared};
use plinth_engines::download::RuntimeDownloader;
use plinth_engines::hardware::{Devices, GpuFacts, GpuVendor, HardwareFacts};
use plinth_engines::library::Library;
use plinth_engines::llama_cpp::bridge::{model_ref, LlamaCppEngine};
use plinth_engines::llama_cpp::LlamaCppAdapter;
use plinth_engines::types::{
    Backend, BuildRef, EngineId, InstallMode, InstalledBuild, LaunchOptions, ModelFiles,
    Preset, PresetId, Prepared as TypesPrepared,
};

const LIB_NAME: &str = "libplinth_probe_private_318.so";
const LINK_NAME: &str = "plinth_probe_private_318";
const DEFAULT_DEVICE: &str = "RTX 397 Fixture";
const WARM_ENV: &str = "PLINTH_PROBE_WARM_BUILD";

struct Fixture {
    build_dir: PathBuf,
    exe: PathBuf,
    model_path: PathBuf,
    build: InstalledBuild,
    prepared: Prepared,
    preset: Preset,
    hw: HardwareFacts,
    adapter: Arc<LlamaCppAdapter>,
}

fn tiny_gguf() -> Vec<u8> {
    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u64).to_le_bytes());
        out.extend(value.as_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(1u64.to_le_bytes()); // one tensor
    out.extend(2u64.to_le_bytes()); // two key/value pairs
    string(&mut out, "general.architecture");
    out.extend(8u32.to_le_bytes());
    string(&mut out, "qwen3");
    string(&mut out, "qwen3.block_count");
    out.extend(4u32.to_le_bytes());
    out.extend(28u32.to_le_bytes());
    string(&mut out, "t");
    out.extend(2u32.to_le_bytes());
    out.extend(4u64.to_le_bytes());
    out.extend(4u64.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(0u64.to_le_bytes());
    out.resize(out.len().div_ceil(32) * 32, 0);
    out.extend(vec![0u8; 64]);
    out
}

fn cc(args: &[String]) {
    let status = Command::new("cc")
        .args(args)
        .status()
        .expect("cc is available for the Linux probe fixture");
    assert!(status.success(), "cc failed: {args:?}");
}

fn compile_build(build_dir: &Path, device_name: &str) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("linux_probe_bundle");
    let lib = build_dir.join(LIB_NAME);
    let exe = build_dir.join("llama-server");
    let define = format!("-DPROBE_DEVICE_NAME=\"{device_name}\"");
    cc(&[
        "-shared".into(),
        "-fPIC".into(),
        "-O2".into(),
        "-Wl,-soname,libplinth_probe_private_318.so".into(),
        define,
        "-o".into(),
        lib.to_string_lossy().into_owned(),
        fixture.join("private_lib.c").to_string_lossy().into_owned(),
    ]);
    cc(&[
        "-O2".into(),
        "-o".into(),
        exe.to_string_lossy().into_owned(),
        fixture.join("micro_probe.c").to_string_lossy().into_owned(),
        format!("-L{}", build_dir.display()),
        format!("-l{LINK_NAME}"),
    ]);
    let readelf = Command::new("readelf")
        .arg("-d")
        .arg(&exe)
        .output()
        .expect("readelf is available for the Linux probe fixture");
    assert!(readelf.status.success(), "readelf -d failed");
    let dynamic = String::from_utf8_lossy(&readelf.stdout);
    assert!(
        !dynamic.contains("RPATH") && !dynamic.contains("RUNPATH"),
        "fixture executable must not carry RPATH/RUNPATH:\n{dynamic}"
    );
    assert!(
        dynamic.contains("libplinth_probe_private_318.so"),
        "fixture executable must depend on the private library:\n{dynamic}"
    );
}

fn hardware(device_name: &str) -> HardwareFacts {
    let card = || GpuFacts {
        name: device_name.into(),
        vendor: GpuVendor::Nvidia,
        vram_total_mib: 16_275,
        vram_free_mib: Some(6000),
        compute_capability: Some((12, 0)),
        driver_version: Some("621.40".into()),
        uuid: None,
    };
    HardwareFacts {
        gpus: vec![card(), card()],
        ram_total_bytes: 32 << 30,
        ram_free_bytes: Some(20 << 30),
    }
}

fn prepare_fixture(
    root: &Path,
    device_name: &str,
    compile: bool,
) -> Fixture {
    fs::create_dir_all(root).unwrap();
    let build_dir = root.join("llama build with space");
    fs::create_dir_all(&build_dir).unwrap();
    if compile {
        compile_build(&build_dir, device_name);
    }
    let exe = build_dir.join("llama-server");
    let model_path = root.join("models/qwen/main-Q4_K_M.gguf");
    fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    if !model_path.exists() {
        fs::write(&model_path, tiny_gguf()).unwrap();
    }
    let library_root = root.join("library");
    fs::create_dir_all(&library_root).unwrap();
    let build = InstalledBuild {
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version: "b12971".into(),
            backend: Backend::Cuda12,
        },
        root: build_dir.clone(),
        bin_dir: build_dir.clone(),
        server_exe: exe.clone(),
        mode: InstallMode::Referenced,
        commit: None,
        components: BTreeMap::new(),
    };
    let mut options = LaunchOptions::default();
    options.alias = Some("linux-probe".into());
    options.tuning.devices = Some(Devices::Auto);
    options.tuning.parallel = Some(1);
    let model = ModelFiles::from_gguf(&model_path).unwrap();
    let prepared = Prepared {
        build: EngineBuild::of(&build),
        model: model_ref(&model),
        options,
        artifacts: BTreeMap::new(),
        fingerprint: format!("linux-probe-{}", std::process::id()),
    };
    let preset = Preset {
        id: PresetId::Balanced,
        label: "Balanced".into(),
        summary: String::new(),
    };
    let library = Library::new(&library_root);
    let downloader = Arc::new(RuntimeDownloader::new(library.root()).unwrap());
    let adapter = Arc::new(LlamaCppAdapter::new(library, downloader));
    Fixture {
        build_dir,
        exe,
        model_path,
        build,
        prepared,
        preset,
        hw: hardware(device_name),
        adapter,
    }
}

fn fixture(root: &Path, device_name: &str) -> Fixture {
    prepare_fixture(root, device_name, true)
}

fn engine_for(f: &Fixture) -> LlamaCppEngine {
    LlamaCppEngine::for_workbench(
        f.adapter.clone(),
        &f.build,
        Arc::new(ProcessProbeRunner::new()),
    )
}

fn device_arg(args: &[String]) -> Option<&str> {
    let i = args.iter().position(|a| a == "--device")?;
    args.get(i + 1).map(String::as_str)
}

fn probe_calls(log: &Path) -> Vec<(String, String)> {
    let text = fs::read_to_string(log).unwrap_or_default();
    let mut calls = Vec::new();
    let mut args = None;
    let mut ld = None;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("ARGS") {
            args = Some(rest.trim_start().to_string());
        } else if let Some(rest) = line.strip_prefix("LD ") {
            ld = Some(rest.to_string());
        } else if line == "END" {
            if let Some(args) = args.take() {
                calls.push((args, ld.take().unwrap_or_else(|| "<missing>".into())));
            }
        }
    }
    calls
}

fn expected_ld(bin_dir: &Path, inherited: Option<&OsString>) -> String {
    let mut parts = vec![bin_dir.to_string_lossy().into_owned()];
    if let Some(value) = inherited {
        parts.extend(
            value
                .to_string_lossy()
                .split(':')
                .filter(|part| !part.is_empty())
                .map(str::to_string),
        );
    }
    parts.join(":")
}

fn warm_child() {
    let build_dir = PathBuf::from(std::env::var_os(WARM_ENV).expect("warm build dir"));
    let root = build_dir.parent().expect("fixture root");
    let f = prepare_fixture(root, DEFAULT_DEVICE, false);
    // Reuse the exact paths from the parent; prepare_fixture's temporary directory is harmless.
    let mut f = f;
    f.build_dir = build_dir.clone();
    let call_log = build_dir.join("probe-calls.log");
    let before = probe_calls(&call_log).len();
    assert_eq!(before, 2, "cold parent should have run --help and --list-devices once");
    let engine = engine_for(&f);
    let set = engine.device_set(&f.prepared, &f.hw);
    assert_eq!(set.effective_cards(), Some(&[0usize, 1][..]), "why={:?}", set.why);
    assert!(set.why.is_none());
    let spec = engine.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap();
    assert_eq!(device_arg(&spec.args), Some("CUDA0,CUDA1"), "{:?}", spec.args);
    assert_eq!(
        probe_calls(&call_log).len(),
        before,
        "a fresh process with the build's answer files must not run another probe"
    );
    eprintln!("warm_child_calls={before} effective=CUDA0,CUDA1 device=CUDA0,CUDA1");
}

#[test]
fn linux_gpu_probe_uses_build_bin_dir_and_reuses_cache() {
    if std::env::var_os(WARM_ENV).is_some() {
        warm_child();
        return;
    }
    let inherited = std::env::var_os("LD_LIBRARY_PATH");
    let dir = tempfile::tempdir().unwrap();
    let f = fixture(&dir.path().join("cold fixture"), DEFAULT_DEVICE);
    let log = f.build_dir.join("probe-calls.log");

    // The supervisor path keeps its existing loader rule and runs from a fresh build copy.
    let oracle_dir = dir.path().join("oracle build with space");
    fs::create_dir_all(&oracle_dir).unwrap();
    fs::copy(&f.exe, oracle_dir.join("llama-server")).unwrap();
    fs::copy(f.build_dir.join(LIB_NAME), oracle_dir.join(LIB_NAME)).unwrap();
    let oracle = InstalledBuild {
        root: oracle_dir.clone(),
        bin_dir: oracle_dir.clone(),
        server_exe: oracle_dir.join("llama-server"),
        ..f.build.clone()
    };
    let oracle_model = ModelFiles::from_gguf(&f.model_path).unwrap();
    let oracle_prepared = TypesPrepared {
        engine: EngineId::LlamaCpp,
        model: oracle_model,
        options: f.prepared.options.clone(),
        build: oracle,
        port: 18080,
        fingerprint: "oracle".into(),
        artifacts: BTreeMap::new(),
    };
    let reference = f
        .adapter
        .launch_spec(&oracle_prepared, &f.preset, &f.hw);

    let engine = engine_for(&f);
    let set = engine.device_set(&f.prepared, &f.hw);
    assert_eq!(set.effective_cards(), Some(&[0usize, 1][..]), "why={:?}", set.why);
    assert!(set.why.is_none(), "{:?}", set.why);
    let spec: LaunchSpec = engine.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap();
    assert_eq!(device_arg(&spec.args), Some("CUDA0,CUDA1"), "{:?}", spec.args);
    assert_eq!(spec.args, reference.args, "workbench plan must match the supervisor");
    assert_eq!(
        spec.env.get("CUDA_DEVICE_ORDER"),
        reference.env.get("CUDA_DEVICE_ORDER")
    );

    let calls = probe_calls(&log);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].0.contains("--help"), "{calls:?}");
    assert!(calls[1].0.contains("--list-devices"), "{calls:?}");
    let expected = expected_ld(&f.build_dir, inherited.as_ref());
    for (args, ld) in &calls {
        assert_eq!(ld, &expected, "{args}");
        assert!(ld.split(':').all(|part| !part.is_empty()), "empty loader segment: {ld:?}");
        assert_eq!(ld.split(':').next(), Some(f.build_dir.to_string_lossy().as_ref()));
        eprintln!(
            "cold_probe arg={args} loader_segments={} bin_dir_first=true inherited_preserved={} no_empty={}",
            ld.split(':').count(),
            ld == &expected,
            ld.split(':').all(|part| !part.is_empty())
        );
    }

    // Warm in the same process: a fresh engine reuses the build's answer caches.
    let engine2 = engine_for(&f);
    assert_eq!(
        engine2.device_set(&f.prepared, &f.hw).effective_cards(),
        Some(&[0usize, 1][..])
    );
    let spec2 = engine2.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap();
    assert_eq!(spec2.args, spec.args);
    assert_eq!(probe_calls(&log).len(), 2, "warm launch must not run another probe");
    eprintln!("warm_in_process_calls=2 effective=CUDA0,CUDA1 device=CUDA0,CUDA1");

    // Warm in a fresh process: only the files written by the cold probe are available.
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "linux_gpu_probe_uses_build_bin_dir_and_reuses_cache",
            "--nocapture",
        ])
        .env(WARM_ENV, &f.build_dir)
        .env_remove("LD_LIBRARY_PATH")
        .status()
        .unwrap();
    assert!(child.success(), "warm child failed: {child}");
    assert_eq!(
        probe_calls(&log).len(),
        2,
        "fresh-process warm launch must not run another probe"
    );
    assert_eq!(std::env::var_os("LD_LIBRARY_PATH"), inherited, "parent loader environment changed");
    eprintln!("cold_and_warm_done parent_loader_unchanged=true");
}

#[test]
fn linux_gpu_probe_uses_each_builds_own_bin_dir_and_cache() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = fixture(&dir.path().join("build alpha"), "RTX 397 Alpha");
    let beta = fixture(&dir.path().join("build beta"), "RTX 397 Beta");
    let inherited = std::env::var_os("LD_LIBRARY_PATH");

    let engine_a = engine_for(&alpha);
    assert_eq!(
        engine_a.device_set(&alpha.prepared, &alpha.hw).effective_cards(),
        Some(&[0usize, 1][..])
    );
    assert_eq!(
        device_arg(&engine_a.launch(&alpha.prepared, &alpha.preset, &alpha.hw, 18080).unwrap().args),
        Some("CUDA0,CUDA1")
    );
    let alpha_log = alpha.build_dir.join("probe-calls.log");
    let alpha_calls = probe_calls(&alpha_log);
    assert_eq!(alpha_calls.len(), 2);
    let expected_a = expected_ld(&alpha.build_dir, inherited.as_ref());
    assert!(alpha_calls.iter().all(|(_, ld)| ld == &expected_a));

    let engine_b = engine_for(&beta);
    assert_eq!(
        engine_b.device_set(&beta.prepared, &beta.hw).effective_cards(),
        Some(&[0usize, 1][..])
    );
    assert_eq!(
        device_arg(&engine_b.launch(&beta.prepared, &beta.preset, &beta.hw, 18080).unwrap().args),
        Some("CUDA0,CUDA1")
    );
    let beta_log = beta.build_dir.join("probe-calls.log");
    let beta_calls = probe_calls(&beta_log);
    assert_eq!(beta_calls.len(), 2);
    let expected_b = expected_ld(&beta.build_dir, inherited.as_ref());
    assert!(beta_calls.iter().all(|(_, ld)| ld == &expected_b));
    assert!(
        beta_calls.iter().all(|(_, ld)| !ld.contains(alpha.build_dir.to_string_lossy().as_ref())),
        "another build's bin_dir leaked into beta: {beta_calls:?}"
    );
    assert_eq!(probe_calls(&alpha_log).len(), 2, "beta's probe must not touch alpha's log");
    for (build, label) in [(&alpha.build_dir, "alpha"), (&beta.build_dir, "beta")] {
        let help = fs::read_to_string(build.join("plinth-gpu-help-llama-server.json")).unwrap();
        let devices = fs::read_to_string(build.join("plinth-devices-llama-server.json")).unwrap();
        assert!(help.contains(&*build.to_string_lossy()), "{label} help cache: {help}");
        assert!(devices.contains(&*build.to_string_lossy()), "{label} devices cache: {devices}");
    }
    eprintln!("two_builds alpha_calls=2 beta_calls=2 isolated=true each_cache_own_exe=true");
}

#[test]
fn linux_gpu_probe_reports_missing_bundled_library_without_false_plan() {
    let dir = tempfile::tempdir().unwrap();
    let f = fixture(dir.path(), DEFAULT_DEVICE);
    fs::remove_file(f.build_dir.join(LIB_NAME)).unwrap();

    let direct = Command::new(&f.exe)
        .arg("--list-devices")
        .env("LD_LIBRARY_PATH", &f.build_dir)
        .output()
        .unwrap();
    assert!(!direct.status.success(), "missing library must fail the loader");
    let stderr = String::from_utf8_lossy(&direct.stderr);
    assert!(
        stderr.contains("libplinth_probe_private_318.so")
            && stderr.contains("cannot open shared object file"),
        "expected loader error naming the private library, got:\n{stderr}"
    );

    let engine = engine_for(&f);
    let set = engine.device_set(&f.prepared, &f.hw);
    assert_eq!(set.effective_cards(), None, "missing library must not fake a device binding");
    assert!(set.why.is_some(), "missing library should explain why the binding is unknown");
    let spec = engine.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap();
    assert_eq!(device_arg(&spec.args), None, "unknown binding stays engine-chosen: {:?}", spec.args);
    let calls = probe_calls(&f.build_dir.join("probe-calls.log"));
    assert!(calls.is_empty(), "loader failed before the probe program could run: {calls:?}");
    eprintln!(
        "missing_library loader_failed=true probe_program_ran=false effective_cards=unknown launch_has_device=false diagnostic={}",
        stderr.lines().next().unwrap_or("")
    );
}

#[test]
fn linux_gpu_probe_does_not_cache_failed_help_and_retry_recovers_both_cards() {
    let inherited = std::env::var_os("LD_LIBRARY_PATH");
    let dir = tempfile::tempdir().unwrap();
    let f = fixture(&dir.path().join("retry fixture"), DEFAULT_DEVICE);
    let lib_path = f.build_dir.join(LIB_NAME);
    let lib_bytes = fs::read(&lib_path).unwrap();
    fs::remove_file(&lib_path).unwrap();
    let log = f.build_dir.join("probe-calls.log");
    let help_path = f.build_dir.join("plinth-gpu-help-llama-server.json");
    let devices_path = f.build_dir.join("plinth-devices-llama-server.json");

    let engine = engine_for(&f);
    let first = engine.device_set(&f.prepared, &f.hw);
    assert_eq!(first.effective_cards(), None, "missing library must stay unknown");
    assert!(first.why.is_some());
    assert!(probe_calls(&log).is_empty(), "loader failed before the fixture program ran");
    assert!(!help_path.exists(), "a non-zero --help exit must not be cached");
    assert!(!devices_path.exists(), "a non-zero --list-devices exit must not be cached");
    eprintln!("failed_probe_cached=false effective_cards=unknown");

    fs::write(&lib_path, &lib_bytes).unwrap();
    let retry = engine.device_set(&f.prepared, &f.hw);
    assert_eq!(retry.effective_cards(), Some(&[0usize, 1][..]), "why={:?}", retry.why);
    assert!(retry.why.is_none(), "{:?}", retry.why);
    let spec = engine.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap();
    assert_eq!(device_arg(&spec.args), Some("CUDA0,CUDA1"), "{:?}", spec.args);
    let calls = probe_calls(&log);
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert!(calls[0].0.contains("--help"), "{calls:?}");
    assert!(calls[1].0.contains("--list-devices"), "{calls:?}");
    assert!(help_path.exists(), "successful --help answer should be cached");
    assert!(devices_path.exists(), "successful --list-devices answer should be cached");
    eprintln!("retry_after_restore effective_cards=Some([0,1]) device=CUDA0,CUDA1 calls=2");

    let fresh = engine_for(&f);
    assert_eq!(
        fresh.device_set(&f.prepared, &f.hw).effective_cards(),
        Some(&[0usize, 1][..])
    );
    assert_eq!(
        device_arg(&fresh.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap().args),
        Some("CUDA0,CUDA1")
    );
    assert_eq!(probe_calls(&log).len(), 2, "fresh engine reuses both caches");
    assert_eq!(
        std::env::var_os("LD_LIBRARY_PATH"),
        inherited,
        "parent loader environment changed"
    );
    eprintln!(
        "warm_after_fix effective_cards=Some([0,1]) device=CUDA0,CUDA1 reused_fresh_process=true parent_loader_unchanged=true"
    );
}
