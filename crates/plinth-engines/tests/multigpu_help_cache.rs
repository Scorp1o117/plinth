//! Portable, deterministic checks for the supervisor's `multigpu::read_help_in` cache.
//!
//! Cargo builds `examples/fake_llama_probe.rs` with the package tests. For a targeted run, first use
//! `cargo build -p plinth-engines --example fake_llama_probe`.
//! It reads `fake-probe.txt` on every run, so a "missing library" answer can be changed to a real help
//! answer without touching the executable (whose path/size/mtime key the cache). No GPU, model library,
//! network or external binary is involved.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use plinth_engines::adapter::EngineAdapter;
use plinth_engines::contract::runner::ProcessProbeRunner;
use plinth_engines::contract::{Engine, EngineBuild, Prepared};
use plinth_engines::download::RuntimeDownloader;
use plinth_engines::hardware::{Devices, GpuFacts, GpuVendor, HardwareFacts};
use plinth_engines::library::Library;
use plinth_engines::llama_cpp::bridge::{model_ref, LlamaCppEngine};
use plinth_engines::llama_cpp::LlamaCppAdapter;
use plinth_engines::multigpu::{self, HelpFlags, ValueForm};
use plinth_engines::types::{
    Backend, BuildRef, EngineId, InstallMode, InstalledBuild, LaunchOptions, ModelFiles, Prepared as TypesPrepared,
    Preset, PresetId,
};

#[cfg(windows)]
const EXE_NAME: &str = "llama-server.exe";
#[cfg(not(windows))]
const EXE_NAME: &str = "llama-server";
const DEVICE_NAME: &str = "RTX 397 Fixture";

struct Fixture {
    build_dir: PathBuf,
    exe: PathBuf,
    build: InstalledBuild,
    prepared: Prepared,
    types_prepared: TypesPrepared,
    preset: Preset,
    hw: HardwareFacts,
    adapter: Arc<LlamaCppAdapter>,
    log: PathBuf,
}

fn tiny_gguf() -> Vec<u8> {
    fn string(out: &mut Vec<u8>, value: &str) {
        out.extend((value.len() as u64).to_le_bytes());
        out.extend(value.as_bytes());
    }
    let mut out = b"GGUF".to_vec();
    out.extend(3u32.to_le_bytes());
    out.extend(1u64.to_le_bytes());
    out.extend(2u64.to_le_bytes());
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

fn fake_probe_binary() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    // Cargo places tests either in deps/ or in build/<crate>/<hash>/out/ under the profile.
    let name = format!("fake_llama_probe{}", std::env::consts::EXE_SUFFIX);
    me.ancestors()
        .skip(1)
        .take(5)
        .map(|dir| dir.join("examples").join(&name))
        .find(|path| path.is_file())
        .expect("build the fixture with cargo build -p plinth-engines --example fake_llama_probe")
}

fn hardware() -> HardwareFacts {
    let card = || GpuFacts {
        name: DEVICE_NAME.into(),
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

fn write_probe_config(build_dir: &Path, help: &str, help_exit: i32, list: &str, list_exit: i32) {
    fs::write(
        build_dir.join("fake-probe.txt"),
        format!("help={help}\nhelp_exit={help_exit}\nlist={list}\nlist_exit={list_exit}\n"),
    )
    .unwrap();
}

fn prepare_fixture(root: &Path, devices: Devices) -> Fixture {
    fs::create_dir_all(root).unwrap();
    let build_dir = root.join("llama build with space");
    fs::create_dir_all(&build_dir).unwrap();
    let exe = build_dir.join(EXE_NAME);
    fs::copy(fake_probe_binary(), &exe).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&exe).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&exe, perms).unwrap();
    }
    write_probe_config(&build_dir, "multi", 0, "two", 0);
    let log = build_dir.join("probe-calls.log");
    let model_path = root.join("models/qwen/main-Q4_K_M.gguf");
    fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    fs::write(&model_path, tiny_gguf()).unwrap();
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
    options.alias = Some("help-cache-test".into());
    options.tuning.devices = Some(devices);
    options.tuning.parallel = Some(1);
    let model = ModelFiles::from_gguf(&model_path).unwrap();
    let prepared = Prepared {
        build: EngineBuild::of(&build),
        model: model_ref(&model),
        options: options.clone(),
        artifacts: BTreeMap::new(),
        fingerprint: format!("help-cache-{}", std::process::id()),
    };
    let types_prepared = TypesPrepared {
        engine: EngineId::LlamaCpp,
        model,
        options,
        build: build.clone(),
        port: 18080,
        fingerprint: "help-cache-types".into(),
        artifacts: BTreeMap::new(),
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
        build,
        prepared,
        types_prepared,
        preset,
        hw: hardware(),
        adapter,
        log,
    }
}

fn device_arg(args: &[String]) -> Option<&str> {
    let i = args.iter().position(|a| a == "--device")?;
    args.get(i + 1).map(String::as_str)
}

fn calls(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.strip_prefix("ARGS "))
        .map(str::trim_start)
        .map(str::to_string)
        .collect()
}

fn cache_paths(f: &Fixture) -> (PathBuf, PathBuf) {
    (
        f.build_dir.join(format!("plinth-gpu-help-{EXE_NAME}.json")),
        f.build_dir.join(format!("plinth-devices-{EXE_NAME}.json")),
    )
}

fn with_devices(f: &Fixture, devices: Devices) -> TypesPrepared {
    let mut p = f.types_prepared.clone();
    p.options.tuning.devices = Some(devices);
    p
}

#[test]
fn supervisor_loader_error_is_not_cached_and_recovers_in_same_process() {
    let dir = tempfile::tempdir().unwrap();
    let f = prepare_fixture(dir.path(), Devices::Auto);
    write_probe_config(&f.build_dir, "error", 127, "error", 127);
    let (help_path, devices_path) = cache_paths(&f);

    assert_eq!(
        multigpu::read_help_in(&f.build_dir, &f.exe),
        None,
        "loader stderr is not a help answer"
    );
    assert!(!help_path.exists(), "failed --help must not write an answer");
    assert_eq!(calls(&f.log).len(), 1);

    let first = f.adapter.launch_spec(&f.types_prepared, &f.preset, &f.hw);
    assert_eq!(
        device_arg(&first.args),
        None,
        "unknown cards must not be guessed: {:?}",
        first.args
    );
    assert!(!help_path.exists(), "failed launch must not cache --help");
    assert!(!devices_path.exists(), "failed launch must not cache --list-devices");
    let before_restore = calls(&f.log).len();
    assert_eq!(before_restore, 3);
    assert_eq!(multigpu::known_help_in(&f.build_dir, &f.exe), None);

    write_probe_config(&f.build_dir, "multi", 0, "two", 0);
    let second = f.adapter.launch_spec(&f.types_prepared, &f.preset, &f.hw);
    let preview = f.adapter.launch_spec_preview(&f.types_prepared, &f.preset, &f.hw);
    assert_eq!(device_arg(&second.args), Some("CUDA0,CUDA1"), "{:?}", second.args);
    assert_eq!(
        second.args, preview.spec.args,
        "supervisor actual and preview must agree"
    );
    assert_eq!(
        second.env, preview.spec.env,
        "supervisor actual and preview env must agree"
    );
    assert_eq!(preview.plan.effective.indices, vec![0, 1]);
    assert!(
        help_path.exists() && devices_path.exists(),
        "successful answers are cached"
    );
    let after_restore = calls(&f.log).len();
    assert_eq!(
        after_restore - before_restore,
        2,
        "restored library is probed again: {:?}",
        calls(&f.log)
    );
    assert!(calls(&f.log)[before_restore].contains("--help"));
    assert!(calls(&f.log)[before_restore + 1].contains("--list-devices"));

    let fresh = Arc::new(LlamaCppAdapter::new(
        Library::new(dir.path().join("library")),
        Arc::new(RuntimeDownloader::new(&dir.path().join("library")).unwrap()),
    ));
    let warm = fresh.launch_spec(&f.types_prepared, &f.preset, &f.hw);
    assert_eq!(warm.args, second.args, "warm start reuses the cached answers");
    assert_eq!(calls(&f.log).len(), after_restore, "warm start runs nothing");
}

#[test]
fn supervisor_legit_nonzero_help_multi_and_single_stay_consistent() {
    let dir = tempfile::tempdir().unwrap();
    let multi = prepare_fixture(&dir.path().join("multi"), Devices::Auto);
    write_probe_config(&multi.build_dir, "multi", 3, "two", 0);
    {
        let mut f = fs::OpenOptions::new()
            .append(true)
            .open(multi.build_dir.join("fake-probe.txt"))
            .unwrap();
        use std::io::Write as _;
        writeln!(f, "help_stderr=1").unwrap();
    }
    let flags = multigpu::read_help_in(&multi.build_dir, &multi.exe).expect("legitimate non-zero help is an answer");
    assert_eq!(flags.device, Some(ValueForm::Comma));
    let spec = multi
        .adapter
        .launch_spec(&multi.types_prepared, &multi.preset, &multi.hw);
    let preview = multi
        .adapter
        .launch_spec_preview(&multi.types_prepared, &multi.preset, &multi.hw);
    assert_eq!(device_arg(&spec.args), Some("CUDA0,CUDA1"), "{:?}", spec.args);
    assert_eq!(spec.args, preview.spec.args);
    assert_eq!(spec.env, preview.spec.env);
    assert_eq!(preview.plan.effective.indices, vec![0, 1]);
    assert!(cache_paths(&multi).0.exists(), "legit non-zero multi help is cached");
    let calls_cached = calls(&multi.log).len();
    assert_eq!(calls_cached, 2);
    let again = multi
        .adapter
        .launch_spec(&multi.types_prepared, &multi.preset, &multi.hw);
    assert_eq!(again.args, spec.args);
    assert_eq!(
        calls(&multi.log).len(),
        calls_cached,
        "cached help is asked once (log had {calls_cached})"
    );

    let single = prepare_fixture(&dir.path().join("single"), Devices::Auto);
    write_probe_config(&single.build_dir, "single", 3, "two", 0);
    let flags: HelpFlags = multigpu::read_help_in(&single.build_dir, &single.exe).expect("legit non-zero single help");
    assert_eq!(flags.device, Some(ValueForm::Single));
    let spec = single
        .adapter
        .launch_spec(&single.types_prepared, &single.preset, &single.hw);
    let preview = single
        .adapter
        .launch_spec_preview(&single.types_prepared, &single.preset, &single.hw);
    assert_eq!(device_arg(&spec.args), Some("CUDA0"), "{:?}", spec.args);
    assert_eq!(spec.args, preview.spec.args);
    assert_eq!(
        preview.plan.effective.indices,
        vec![0],
        "single-device help must not plan two cards"
    );
    assert!(cache_paths(&single).0.exists());
    assert_eq!(calls(&single.log).len(), 2);
    assert_eq!(spec.env, preview.spec.env);
}

#[test]
fn supervisor_silent_nonzero_failure_is_not_cached_and_retries() {
    let dir = tempfile::tempdir().unwrap();
    let f = prepare_fixture(dir.path(), Devices::Auto);
    write_probe_config(&f.build_dir, "silent", 7, "silent", 9);
    let (help_path, devices_path) = cache_paths(&f);
    let first = f.adapter.launch_spec(&f.types_prepared, &f.preset, &f.hw);
    assert_eq!(device_arg(&first.args), None, "{:?}", first.args);
    assert!(
        !help_path.exists() && !devices_path.exists(),
        "silent non-zero exit must not write caches"
    );
    let before = calls(&f.log).len();
    assert_eq!(before, 2, "one --help and one --list-devices attempt");

    write_probe_config(&f.build_dir, "multi", 0, "two", 0);
    let second = f.adapter.launch_spec(&f.types_prepared, &f.preset, &f.hw);
    let preview = f.adapter.launch_spec_preview(&f.types_prepared, &f.preset, &f.hw);
    assert_eq!(device_arg(&second.args), Some("CUDA0,CUDA1"), "{:?}", second.args);
    assert_eq!(second.args, preview.spec.args);
    assert_eq!(calls(&f.log).len(), before + 2, "retry probes both questions again");
}

#[test]
fn supervisor_explicit_devices_are_kept_and_previews_match() {
    let dir = tempfile::tempdir().unwrap();
    let f = prepare_fixture(dir.path(), Devices::Auto);
    let before = calls(&f.log).len();
    for (devices, expected, effective) in [
        (Devices::Cards(vec![0]), "CUDA0", vec![0usize]),
        (Devices::Cards(vec![1]), "CUDA1", vec![1usize]),
        (Devices::Cards(vec![0, 1]), "CUDA0,CUDA1", vec![0usize, 1usize]),
    ] {
        let prepared = with_devices(&f, devices.clone());
        let spec = f.adapter.launch_spec(&prepared, &f.preset, &f.hw);
        let preview = f.adapter.launch_spec_preview(&prepared, &f.preset, &f.hw);
        assert_eq!(
            device_arg(&spec.args),
            Some(expected),
            "explicit {devices}: {:?}",
            spec.args
        );
        assert_eq!(spec.args, preview.spec.args, "explicit {devices} preview/actual");
        assert_eq!(spec.env, preview.spec.env);
        assert_eq!(preview.plan.requested, devices, "requested choice is never replaced");
        assert_eq!(
            preview.plan.effective.indices, effective,
            "effective cards follow the explicit choice"
        );
    }
    assert_eq!(
        calls(&f.log).len(),
        before + 2,
        "later explicit previews reuse the same build caches"
    );

    let single = prepare_fixture(&dir.path().join("single explicit"), Devices::Auto);
    write_probe_config(&single.build_dir, "single", 0, "two", 0);
    let prepared = with_devices(&single, Devices::Cards(vec![1]));
    let spec = single.adapter.launch_spec(&prepared, &single.preset, &single.hw);
    let preview = single
        .adapter
        .launch_spec_preview(&prepared, &single.preset, &single.hw);
    assert_eq!(
        device_arg(&spec.args),
        Some("CUDA1"),
        "single help still honours explicit card 1: {:?}",
        spec.args
    );
    assert_eq!(spec.args, preview.spec.args);
    assert_eq!(preview.plan.effective.indices, vec![1]);
}

#[test]
fn bridge_and_supervisor_agree_and_recover_from_error_output() {
    let dir = tempfile::tempdir().unwrap();
    let f = prepare_fixture(dir.path(), Devices::Auto);
    write_probe_config(&f.build_dir, "error", 127, "error", 127);
    let (help_path, devices_path) = cache_paths(&f);
    let engine = LlamaCppEngine::for_workbench(f.adapter.clone(), &f.build, Arc::new(ProcessProbeRunner::new()));
    let first = engine.device_set(&f.prepared, &f.hw);
    assert_eq!(first.effective_cards(), None, "bridge stays unknown on loader stderr");
    assert!(
        !help_path.exists() && !devices_path.exists(),
        "bridge must not cache loader stderr"
    );
    let failed_calls = calls(&f.log).len();
    assert_eq!(failed_calls, 2, "ProcessProbeRunner asked --help and --list-devices");

    write_probe_config(&f.build_dir, "multi", 0, "two", 0);
    let retry = engine.device_set(&f.prepared, &f.hw);
    assert_eq!(retry.effective_cards(), Some(&[0usize, 1][..]), "why={:?}", retry.why);
    let bridge_spec = engine.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap();
    let supervisor = f.adapter.launch_spec(&f.types_prepared, &f.preset, &f.hw);
    let preview = f.adapter.launch_spec_preview(&f.types_prepared, &f.preset, &f.hw);
    assert_eq!(bridge_spec.args, supervisor.args, "bridge actual vs supervisor");
    assert_eq!(bridge_spec.env, supervisor.env);
    assert_eq!(
        bridge_spec.args, preview.spec.args,
        "bridge actual vs supervisor preview"
    );
    assert_eq!(bridge_spec.env, preview.spec.env);
    assert_eq!(device_arg(&bridge_spec.args), Some("CUDA0,CUDA1"));
    assert_eq!(calls(&f.log).len(), failed_calls + 2, "same-process retry probes again");

    let silent_dir = tempfile::tempdir().unwrap();
    let s = prepare_fixture(silent_dir.path(), Devices::Auto);
    write_probe_config(&s.build_dir, "silent", 7, "silent", 9);
    let engine = LlamaCppEngine::for_workbench(s.adapter.clone(), &s.build, Arc::new(ProcessProbeRunner::new()));
    assert_eq!(engine.device_set(&s.prepared, &s.hw).effective_cards(), None);
    assert!(
        !cache_paths(&s).0.exists() && !cache_paths(&s).1.exists(),
        "silent non-zero must not cache"
    );
    write_probe_config(&s.build_dir, "multi", 0, "two", 0);
    let retry = engine.device_set(&s.prepared, &s.hw);
    assert_eq!(retry.effective_cards(), Some(&[0usize, 1][..]), "why={:?}", retry.why);
    let bridge_spec = engine.launch(&s.prepared, &s.preset, &s.hw, 18080).unwrap();
    let supervisor = s.adapter.launch_spec(&s.types_prepared, &s.preset, &s.hw);
    let preview = s.adapter.launch_spec_preview(&s.types_prepared, &s.preset, &s.hw);
    assert_eq!(bridge_spec.args, supervisor.args);
    assert_eq!(bridge_spec.args, preview.spec.args);
    assert_eq!(device_arg(&bridge_spec.args), Some("CUDA0,CUDA1"));
}

#[test]
fn supervisor_cold_hot_and_cross_build_caches_are_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let alpha = prepare_fixture(&dir.path().join("alpha"), Devices::Auto);
    let beta = prepare_fixture(&dir.path().join("beta"), Devices::Auto);
    let alpha_spec = alpha
        .adapter
        .launch_spec(&alpha.types_prepared, &alpha.preset, &alpha.hw);
    let beta_spec = beta.adapter.launch_spec(&beta.types_prepared, &beta.preset, &beta.hw);
    assert_eq!(device_arg(&alpha_spec.args), Some("CUDA0,CUDA1"));
    assert_eq!(device_arg(&beta_spec.args), Some("CUDA0,CUDA1"));
    assert_eq!(calls(&alpha.log).len(), 2);
    assert_eq!(calls(&beta.log).len(), 2);
    let (a_help, a_dev) = cache_paths(&alpha);
    let (b_help, b_dev) = cache_paths(&beta);
    let a_text = format!(
        "{}{}",
        fs::read_to_string(&a_help).unwrap(),
        fs::read_to_string(&a_dev).unwrap()
    );
    let b_text = format!(
        "{}{}",
        fs::read_to_string(&b_help).unwrap(),
        fs::read_to_string(&b_dev).unwrap()
    );
    let norm = |s: &str| s.replace("\\\\", "/").replace('\\', "/");
    let alpha_dir = norm(&alpha.build_dir.to_string_lossy());
    let beta_dir = norm(&beta.build_dir.to_string_lossy());
    assert!(norm(&a_text).contains(&alpha_dir) && !norm(&a_text).contains(&beta_dir));
    assert!(norm(&b_text).contains(&beta_dir) && !norm(&b_text).contains(&alpha_dir));

    for f in [&alpha, &beta] {
        let preview_prepared = f.types_prepared.clone();
        let spec = f.adapter.launch_spec(&preview_prepared, &f.preset, &f.hw);
        let preview = f.adapter.launch_spec_preview(&preview_prepared, &f.preset, &f.hw);
        assert_eq!(spec.args, preview.spec.args);
    }
    assert_eq!(calls(&alpha.log).len(), 2, "warm alpha reused its files");
    assert_eq!(calls(&beta.log).len(), 2, "warm beta reused its files");

    {
        use std::io::Write as _;
        let mut exe = fs::OpenOptions::new().append(true).open(&alpha.exe).unwrap();
        exe.write_all(&[0u8]).unwrap();
    }
    let alpha_reset = alpha
        .adapter
        .launch_spec(&alpha.types_prepared, &alpha.preset, &alpha.hw);
    let alpha_preview = alpha
        .adapter
        .launch_spec_preview(&alpha.types_prepared, &alpha.preset, &alpha.hw);
    assert_eq!(alpha_reset.args, alpha_preview.spec.args);
    assert_eq!(calls(&alpha.log).len(), 4, "changed alpha executable is probed again");
    assert_eq!(calls(&beta.log).len(), 2, "beta cache stays untouched");
    let beta_again = beta.adapter.launch_spec(&beta.types_prepared, &beta.preset, &beta.hw);
    assert_eq!(beta_again.args, beta_spec.args);
    assert_eq!(calls(&beta.log).len(), 2);
}

#[test]
fn successful_help_without_device_flags_is_a_real_answer_but_empty_output_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let f = prepare_fixture(dir.path(), Devices::Auto);
    write_probe_config(&f.build_dir, "silent", 0, "two", 0);
    assert_eq!(multigpu::read_help_in(&f.build_dir, &f.exe), None);
    assert!(!cache_paths(&f).0.exists());
    write_probe_config(&f.build_dir, "unrelated", 0, "two", 0);
    assert_eq!(multigpu::read_help_in(&f.build_dir, &f.exe), Some(HelpFlags::default()));
    assert_eq!(
        multigpu::known_help_in(&f.build_dir, &f.exe),
        Some(HelpFlags::default())
    );
    assert!(cache_paths(&f).0.exists());
    assert_eq!(calls(&f.log), ["--help", "--help"]);
}
