use super::identity::{
    inspect_package, Variant, DISTRIBUTION, PACKAGE_VERSION, PUBLISHER, RELEASE, SOURCE_REVISION,
    UPSTREAM,
};
use super::KvmemAdapter;
use crate::adapter::{EngineAdapter, NoProgress};
use crate::gguf::GgufFacts;
use crate::hardware::{Devices, GpuFacts, GpuVendor, HardwareFacts};
use crate::library::Library;
use crate::types::*;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn temp_lab(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "plinth-kvmem-{name}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    root
}

struct Lab(PathBuf);
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Lab {
    fn new(name: &str) -> Self {
        Self(temp_lab(name))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}

/// A fixture under the repository's target directory so a relative path can be exercised without changing the
/// process-wide working directory (other tests run in parallel).
fn cwd_lab(name: &str) -> Lab {
    let root = std::env::current_dir()
        .unwrap()
        .join("target")
        .join(format!(
            "kvmem-cwd-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    Lab(root)
}

fn relative_to_cwd(path: &Path) -> PathBuf {
    path.strip_prefix(std::env::current_dir().unwrap())
        .expect("fixture must live under the current directory")
        .to_path_buf()
}

fn sha(bytes: &[u8]) -> String {
    plinth_core::hash::sha256_bytes(bytes)
}

fn inert(contents: &str) -> Vec<u8> {
    format!("INERT SYNTHETIC FIXTURE; NOT EXECUTABLE\n{contents}\n").into_bytes()
}

fn write_package_at(root: &Path, variant: Variant) -> PathBuf {
    fs::create_dir_all(root).unwrap();
    let version = format!("{PACKAGE_VERSION}\n");
    fs::write(root.join("VERSION"), &version).unwrap();
    let build = serde_json::json!({
        "backend": "polystrata",
        "gpu_backend": variant.launcher_backend(),
        "target": variant.target(),
        "offline_python_included": true,
        "source": { "upstream": UPSTREAM },
        "capability_scope": { "gpu_count": 1 },
    });
    fs::write(
        root.join("BUILD-INFO.json"),
        serde_json::to_vec_pretty(&build).unwrap(),
    )
    .unwrap();
    let mut sums = String::new();
    for name in super::identity::REQUIRED_FILES {
        if *name == "SHA256SUMS" {
            continue;
        }
        let path = root.join(name);
        if !path.is_file() {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let bytes = inert(&format!("{}:{}", variant.target(), name));
            fs::write(&path, &bytes).unwrap();
        }
        let bytes = fs::read(&path).unwrap();
        sums.push_str(&format!("{}  {}\n", sha(&bytes), name));
    }
    fs::write(root.join("SHA256SUMS"), sums).unwrap();
    root.to_path_buf()
}

fn package(root: &Path, variant: Variant) -> PathBuf {
    write_package_at(
        &root.join(format!("pkg-{}", variant.target())),
        variant,
    )
}

fn nvidia(uuid: &str, cc: (u32, u32), free_mib: u64) -> GpuFacts {
    GpuFacts {
        name: format!("Synthetic RTX ({uuid})"),
        vendor: GpuVendor::Nvidia,
        vram_total_mib: free_mib + 1024,
        vram_free_mib: Some(free_mib),
        compute_capability: Some(cc),
        driver_version: Some("621.47".into()),
        uuid: Some(uuid.to_string()),
    }
}

fn amd(name: &str, free_mib: u64) -> GpuFacts {
    GpuFacts {
        name: name.into(),
        vendor: GpuVendor::Amd,
        vram_total_mib: free_mib + 1024,
        vram_free_mib: Some(free_mib),
        compute_capability: None,
        driver_version: None,
        uuid: None,
    }
}

fn hardware(gpus: Vec<GpuFacts>) -> HardwareFacts {
    HardwareFacts {
        gpus,
        ram_total_bytes: 32 << 30,
        ram_free_bytes: Some(16 << 30),
    }
}

fn astral_hw() -> HardwareFacts {
    hardware(vec![nvidia(
        "GPU-00000000-0000-0000-0000-000000000001",
        (12, 0),
        16_000,
    )])
}

fn sample_model(root: &Path, architecture: &str) -> ModelFiles {
    let path = root.join("sample model.gguf");
    let bytes = inert("GGUF marker, not a model");
    fs::write(&path, &bytes).unwrap();
    ModelFiles {
        name: "sample model".into(),
        shards: vec![path],
        total_bytes: bytes.len() as u64,
        facts: GgufFacts {
            architecture: Some(architecture.into()),
            ..Default::default()
        },
        companions: Vec::new(),
    }
}

fn adapter_with_package(lab: &Lab, variant: Variant) -> (KvmemAdapter, InstalledBuild, PathBuf) {
    let pkg = package(lab.path(), variant);
    let adapter = KvmemAdapter::new(Library::new(lab.path().join("library")))
        .with_scan_dir(pkg.parent().unwrap().to_path_buf(), "test");
    let found = adapter.discover_existing_readonly();
    assert_eq!(found.len(), 1, "{found:?}");
    let build = adapter.import(&found[0], &NoProgress).unwrap();
    (adapter, build, pkg)
}

fn flag_value<'a>(args: &'a [String], flag: &str) -> &'a str {
    let index = args
        .iter()
        .position(|a| a == flag)
        .unwrap_or_else(|| panic!("missing {flag} in {args:?}"));
    args[index + 1].as_str()
}

fn tree_snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                out.insert(
                    p.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/"),
                    fs::read(&p).unwrap(),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    if root.is_dir() {
        walk(root, root, &mut out);
    }
    out
}

#[test]
fn fixed_release_identity_is_per_variant_and_invalid_packages_fail_closed() {
    for variant in Variant::ALL {
        assert_eq!(
            variant.archive_name(),
            format!(
                "kvmem-{RELEASE}-windows-x64-{}-polystrata.zip",
                variant.target()
            )
        );
        assert_eq!(variant.archive_sha256().len(), 64);
        assert!(variant.archive_sha256().bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(variant.launcher_backend(), if variant.backend().is_hip() { "hip" } else { "cuda" });
    }
    assert_eq!(PUBLISHER, "kvmem/kvmem");
    assert_eq!(DISTRIBUTION, "kvmem-polystrata");
    assert_eq!(RELEASE, "v0.20.poly2");
    assert_eq!(UPSTREAM, "v0.2.20-poly.13");
    assert_eq!(SOURCE_REVISION.len(), 40);

    let lab = Lab::new("identity");
    let pkg = package(lab.path(), Variant::NvidiaCuda12);
    let info = inspect_package(&pkg).unwrap();
    assert_eq!(info.variant, Variant::NvidiaCuda12);
    assert_eq!(info.backend, Backend::Cuda12);
    assert_eq!(info.version, PACKAGE_VERSION);
    assert_eq!(info.upstream, UPSTREAM);

    // Missing, extra, redirected or metadata-mismatched members fail closed.
    let missing = pkg.clone();
    fs::remove_file(missing.join("tools/polystrata/server.py")).unwrap();
    assert!(inspect_package(&missing).unwrap_err().contains("missing"));
    fs::write(missing.join("tools/polystrata/server.py"), inert("restored")).unwrap();
    fs::write(missing.join("unexpected.dll"), b"extra").unwrap();
    assert!(inspect_package(&missing).unwrap_err().contains("file table"));
    fs::remove_file(missing.join("unexpected.dll")).unwrap();

    let bad_version = package(lab.path(), Variant::NvidiaRtx50);
    fs::write(bad_version.join("VERSION"), "0.20.poly1\n").unwrap();
    assert!(inspect_package(&bad_version).unwrap_err().contains("VERSION"));

    let bad_target = package(lab.path(), Variant::NvidiaRtx50);
    let mut build: serde_json::Value =
        serde_json::from_slice(&fs::read(bad_target.join("BUILD-INFO.json")).unwrap()).unwrap();
    build["target"] = serde_json::json!("windows-x64-nvidia-polystrata");
    fs::write(
        bad_target.join("BUILD-INFO.json"),
        serde_json::to_vec(&build).unwrap(),
    )
    .unwrap();
    assert!(inspect_package(&bad_target).unwrap_err().contains("target"));

    let bad_backend = package(lab.path(), Variant::AmdRx6000);
    let mut build: serde_json::Value =
        serde_json::from_slice(&fs::read(bad_backend.join("BUILD-INFO.json")).unwrap()).unwrap();
    build["gpu_backend"] = serde_json::json!("cuda");
    fs::write(
        bad_backend.join("BUILD-INFO.json"),
        serde_json::to_vec(&build).unwrap(),
    )
    .unwrap();
    assert!(inspect_package(&bad_backend).unwrap_err().contains("gpu_backend"));

    let bad_sums = package(lab.path(), Variant::AmdRx9000);
    let text = fs::read_to_string(bad_sums.join("SHA256SUMS")).unwrap();
    fs::write(
        bad_sums.join("SHA256SUMS"),
        text.replace("  VERSION", "  ../escape"),
    )
    .unwrap();
    assert!(inspect_package(&bad_sums).is_err());
}

#[test]
fn discovery_and_import_are_in_place_and_separate_from_polystrata() {
    let lab = Lab::new("import");
    let pkg = package(lab.path(), Variant::NvidiaRtx50);
    let before = tree_snapshot(&pkg);
    let lib = Library::new(lab.path().join("library"));
    let adapter = KvmemAdapter::new(lib.clone())
        .with_scan_dir(pkg.parent().unwrap().to_path_buf(), "test");
    let found = adapter.discover_existing_readonly();
    assert_eq!(found.len(), 1);
    let f = &found[0];
    assert_eq!(f.engine, EngineId::Kvmem);
    assert_eq!(f.version, PACKAGE_VERSION);
    assert_eq!(f.backend, Backend::Cuda13);
    assert_eq!(f.server_exe, pkg.join("runtime/python/python.exe"));
    assert_eq!(f.components["package_root"], pkg);
    assert_eq!(f.commit.as_deref(), Some(SOURCE_REVISION));

    // Ordinary PolyStrata's own state is another engine folder and pointer.
    fs::create_dir_all(lib.engines_dir(EngineId::Polystrata)).unwrap();
    fs::write(lib.engines_dir(EngineId::Polystrata).join("active.json"), b"stock-pointer").unwrap();
    let stock_before = tree_snapshot(&lib.engines_dir(EngineId::Polystrata));

    let built = adapter.import(f, &NoProgress).unwrap();
    assert_eq!(built.build.engine, EngineId::Kvmem);
    assert_eq!(built.build.backend, Backend::Cuda13);
    assert_eq!(built.mode, InstallMode::Referenced);
    assert_eq!(
        built.root,
        lib.engines_dir(EngineId::Kvmem).join("0.20.poly2-cuda13")
    );
    assert_eq!(built.server_exe, pkg.join("runtime/python/python.exe"));
    let dest_files: Vec<String> = tree_snapshot(&built.root).into_keys().collect();
    assert_eq!(dest_files, ["engine.json"], "import records the path; it copies no package bytes");
    assert_eq!(tree_snapshot(&pkg), before, "the unpacked package is never modified");
    assert_eq!(tree_snapshot(&lib.engines_dir(EngineId::Polystrata)), stock_before);
    assert!(!lib.engines_dir(EngineId::Polystrata).join("0.20.poly2-cuda13").exists());

    // The same source is idempotent. A different package of the same variant is refused.
    let again = adapter.import(f, &NoProgress).unwrap();
    assert_eq!(again.root, built.root);
    let other_root = lab.path().join("other-package");
    write_package_at(&other_root, Variant::NvidiaRtx50);
    fs::write(
        other_root.join("tools/polystrata/server.py"),
        inert("different bytes"),
    )
    .unwrap();
    let mut sums = String::new();
    for name in super::identity::REQUIRED_FILES {
        if *name == "SHA256SUMS" {
            continue;
        }
        let bytes = fs::read(other_root.join(name)).unwrap();
        sums.push_str(&format!("{}  {}\n", sha(&bytes), name));
    }
    fs::write(other_root.join("SHA256SUMS"), sums).unwrap();
    let other_adapter = KvmemAdapter::new(lib.clone())
        .with_scan_dir(lab.path().to_path_buf(), "other");
    let other = other_adapter
        .discover_existing_readonly()
        .into_iter()
        .find(|f| f.root == other_root)
        .unwrap();
    let err = adapter.import(&other, &NoProgress).unwrap_err();
    assert!(err.to_string().contains("already references"));
    assert_eq!(tree_snapshot(&built.root).len(), 1);

    // A malformed KVMem-shaped folder is listed as rejected, not silently imported.
    let bad = lab.path().join("bad-package");
    fs::create_dir_all(bad.join("tools/polystrata")).unwrap();
    fs::write(bad.join("tools/polystrata/server.py"), inert("bad")).unwrap();
    let (_, rejected) = KvmemAdapter::new(lib)
        .with_scan_dir(lab.path().to_path_buf(), "test")
        .discover_with_rejected();
    let bad_reject = rejected.iter().find(|r| r.root == bad).expect("rejected package listed");
    assert_eq!(bad_reject.engine, EngineId::Kvmem);
    assert!(!bad_reject.reason.is_empty());
}

#[test]
fn plan_prepare_launch_uses_reviewed_interface_and_private_state() {
    let lab = Lab::new("launch");
    let (adapter, build, pkg) = adapter_with_package(&lab, Variant::NvidiaRtx50);
    let hw = astral_hw();
    let model = sample_model(lab.path(), "qwen4exp");
    let opts = LaunchOptions::default();
    let mut plan = adapter.plan_for_hardware(&model, &opts, &hw).unwrap();
    assert_eq!(plan.engine, EngineId::Kvmem);
    assert_eq!(plan.build.root, build.root);
    assert!(plan.derived.is_none());
    assert!(plan.input_identity.as_ref().is_some_and(|i| !i.hashed), "preview plan before resolve_inputs");
    assert!(plan.warnings.iter().any(|w| w.contains("not been verified by Plinth")));
    assert!(plan.warnings.iter().any(|w| w.contains("Pillow 13.0.0")));
    assert!(plan.warnings.iter().any(|w| w.contains("network isolation")));
    assert!(plan.steps.iter().any(|s| s.contains("tools/polystrata/server.py")));

    plan = adapter.resolve_inputs(plan, &NoProgress).unwrap();
    assert!(plan.input_identity.as_ref().is_some_and(|i| i.hashed));
    let prepared = adapter.prepare(&plan, &NoProgress).unwrap();
    assert_eq!(prepared.engine, EngineId::Kvmem);
    assert!(prepared.artifacts.is_empty());

    let preset = adapter
        .presets()
        .into_iter()
        .find(|p| p.id == PresetId::Balanced)
        .unwrap();
    let spec = adapter.launch_spec(&prepared, &preset, &hw);
    assert_eq!(spec.engine, EngineId::Kvmem);
    assert_eq!(spec.command, pkg.join("runtime/python/python.exe"));
    assert_eq!(spec.args[0], pkg.join("tools/polystrata/server.py").to_string_lossy());
    assert_eq!(flag_value(&spec.args, "--source"), pkg.join("backends/polystrata").to_string_lossy());
    assert_eq!(
        flag_value(&spec.args, "--worker"),
        pkg.join("workers/polystrata/strata-poly.exe").to_string_lossy()
    );
    assert_eq!(flag_value(&spec.args, "--model"), model.first().to_string_lossy());
    assert_eq!(flag_value(&spec.args, "--backend"), "cuda");
    assert_eq!(
        flag_value(&spec.args, "--gpu"),
        "GPU-00000000-0000-0000-0000-000000000001"
    );
    assert_eq!(flag_value(&spec.args, "--model-alias"), "sample model");
    assert_eq!(flag_value(&spec.args, "--host"), "127.0.0.1");
    assert_eq!(flag_value(&spec.args, "--port"), prepared.port.to_string());
    assert_eq!(
        flag_value(&spec.args, "--log"),
        PathBuf::from(RUN_DIR).join("native.log").to_string_lossy()
    );
    assert_eq!(flag_value(&spec.args, "--context"), "65536");
    assert_eq!(flag_value(&spec.args, "--kvmem-block-tokens"), "32");
    assert_eq!(flag_value(&spec.args, "--budget"), "32768");
    assert_eq!(flag_value(&spec.args, "--reserve"), "2048");
    assert_eq!(flag_value(&spec.args, "--prefill"), "1024");
    assert_eq!(flag_value(&spec.args, "--host-mib"), "12288");
    assert_eq!(flag_value(&spec.args, "--kv-type"), "f16");
    assert_eq!(flag_value(&spec.args, "--draft-method"), "none");
    assert_eq!(flag_value(&spec.args, "--mtp-drafts"), "0");
    assert_eq!(flag_value(&spec.args, "--retained-sessions"), "1");
    assert!(spec.args.contains(&"--no-history-reuse".to_string()));
    assert!(!spec.args.contains(&"--offline".to_string()));
    assert!(!spec.args.iter().any(|a| a == "--vision-worker" || a == "--mmproj"));

    // Every state root and the working directory is the per-run placeholder, never the user's profile.
    assert!(spec.env_clear);
    assert_eq!(spec.cwd, PathBuf::from(RUN_DIR));
    for key in [
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
        "XDG_CACHE_HOME",
        "HF_HOME",
        "HF_HUB_CACHE",
        "TRANSFORMERS_CACHE",
        "TORCH_HOME",
    ] {
        assert_eq!(spec.env.get(key).map(String::as_str), Some(RUN_DIR), "{key}");
    }
    assert_eq!(spec.env.get("KVMEM_NO_UPDATE_CHECK").map(String::as_str), Some("1"));
    assert_eq!(spec.env.get("DO_NOT_TRACK").map(String::as_str), Some("1"));
    assert_eq!(spec.env.get("HF_HUB_OFFLINE").map(String::as_str), Some("1"));
    assert_eq!(spec.env.get("TRANSFORMERS_OFFLINE").map(String::as_str), Some("1"));
    assert_eq!(spec.env.get("PYTHONDONTWRITEBYTECODE").map(String::as_str), Some("1"));
    assert!(!spec.env.keys().any(|k| {
        let u = k.to_ascii_uppercase();
        u == "HTTP_PROXY" || u == "HTTPS_PROXY" || u == "ALL_PROXY" || u.contains("TOKEN") || u.contains("API_KEY")
    }));

    let run_a = lab.path().join("runs/a");
    let run_b = lab.path().join("runs/b");
    let a = spec.resolve(&run_a);
    let b = spec.resolve(&run_b);
    assert_eq!(a.cwd, run_a);
    assert_eq!(b.cwd, run_b);
    assert_eq!(a.env.get("LOCALAPPDATA").map(PathBuf::from).as_deref(), Some(run_a.as_path()));
    assert_eq!(b.env.get("LOCALAPPDATA").map(PathBuf::from).as_deref(), Some(run_b.as_path()));
    assert_ne!(a.env.get("TEMP"), b.env.get("TEMP"));
    assert!(PathBuf::from(flag_value(&a.args, "--log")).starts_with(&run_a));
    assert_eq!(a.env_clear, true);
    assert!(a.args.iter().any(|x| x.contains(&run_a.to_string_lossy().into_owned())));

    let preview = adapter.launch_spec_preview(&prepared, &preset, &hw);
    assert_eq!(preview.spec, spec);
    assert_eq!(preview.plan.effective.indices, vec![0]);
    assert!(preview.probes.is_empty());
    let notes = adapter.launch_notes(&prepared, &hw).join("\n");
    assert!(notes.contains("engines/kvmem"));
    assert!(notes.contains("run folders are tagged kvmem"));
    assert!(notes.contains("network isolation"));
}

#[test]
fn token_request_reuse_preserves_explicit_values_and_rejects_bad_formats() {
    let lab = Lab::new("tokens");
    let (adapter, _build, _pkg) = adapter_with_package(&lab, Variant::NvidiaRtx50);
    let hw = astral_hw();
    let model = sample_model(lab.path(), "qwen4exp");
    let mut opts = LaunchOptions {
        context: Some(4096),
        tuning: Tuning {
            prefill: Some(3000),
            cache_type: Some(CacheType::Q8_0),
            vram_reserve_mib: Some(512),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut plan = adapter.plan_for_hardware(&model, &opts, &hw).unwrap();
    assert!(plan
        .warnings
        .iter()
        .any(|w| w.contains("projection for prefill") && w.contains("3000") && w.contains("1024")));
    plan = adapter.resolve_inputs(plan, &NoProgress).unwrap();
    let prepared = adapter.prepare(&plan, &NoProgress).unwrap();
    let preset = adapter
        .presets()
        .into_iter()
        .find(|p| p.id == PresetId::Balanced)
        .unwrap();
    let mut spec = adapter.launch_spec(&prepared, &preset, &hw);
    assert_eq!(flag_value(&spec.args, "--context"), "4096");
    assert_eq!(flag_value(&spec.args, "--kvmem-block-tokens"), "32");
    assert_eq!(flag_value(&spec.args, "--budget"), "3072");
    assert_eq!(flag_value(&spec.args, "--reserve"), "1024");
    assert_eq!(flag_value(&spec.args, "--prefill"), "3000");
    assert_eq!(flag_value(&spec.args, "--kv-type"), "q8_0");
    assert_eq!(flag_value(&spec.args, "--vram-reserve-mib"), "512");

    opts.tuning.cache_type = Some(CacheType::Q4_0);
    let err = adapter.plan_for_hardware(&model, &opts, &hw).unwrap_err();
    assert!(err.to_string().contains("--kv-type") && err.to_string().contains("f16 or q8_0"));
    opts.tuning.cache_type = Some(CacheType::Nvfp4);
    assert!(adapter.plan_for_hardware(&model, &opts, &hw).is_err());
    opts.tuning.cache_type = Some(CacheType::F16);
    opts.tuning.vram_reserve_mib = Some(0);
    assert!(adapter.plan_for_hardware(&model, &opts, &hw).unwrap_err().to_string().contains("vram-reserve-mib"));
    opts.tuning.vram_reserve_mib = Some(512);
    opts.tuning.drafting = Some(Drafting::Off);

    opts.extra_args = vec!["--host".into(), "0.0.0.0".into()];
    assert!(adapter.plan(&model, &opts).unwrap_err().to_string().contains("--host"));
    opts.extra_args = vec!["--temp".into(), "0.7".into()];
    let plan = adapter.plan_for_hardware(&model, &opts, &hw).unwrap();
    assert!(plan.warnings.iter().any(|w| w.contains("drafting")), "{:?}", plan.warnings);
    // Extra worker arguments are appended after the wrapper's `--` separator and passed verbatim.
    let mut extra_spec = spec.clone();
    extra_spec.args = {
        let p = adapter.plan_for_hardware(&model, &opts, &hw).unwrap();
        let p = adapter.resolve_inputs(p, &NoProgress).unwrap();
        let pr = adapter.prepare(&p, &NoProgress).unwrap();
        adapter.launch_spec(&pr, &preset, &hw).args
    };
    let tail = &extra_spec.args[extra_spec.args.len() - 3..];
    assert_eq!(tail, ["--", "--temp", "0.7"]);
    // Keep the original spec comparison above meaningful.
    assert_ne!(spec.args, extra_spec.args);
    spec.args.clear();

    opts.extra_args.clear();
    opts.tuning.prefill = Some(0);
    assert!(adapter.plan(&model, &opts).unwrap_err().to_string().contains("prefill"));
}

#[test]
fn device_selection_is_one_card_and_explicit_choices_are_honoured_or_reported() {
    let lab = Lab::new("devices");
    let (adapter, _build, _pkg) = adapter_with_package(&lab, Variant::NvidiaRtx50);
    let model = sample_model(lab.path(), "qwen4exp");
    let first = "GPU-00000000-0000-0000-0000-000000000001";
    let second = "GPU-11111111-1111-1111-1111-111111111111";
    let hw = hardware(vec![
        nvidia(first, (8, 6), 8_000),
        nvidia(second, (12, 0), 16_000),
    ]);
    let auto = adapter.plan_for_hardware(&model, &LaunchOptions::default(), &hw).unwrap();
    assert!(auto.warnings.iter().any(|w| w.contains("uses one graphics card") || w.contains("one graphics card")));

    let opts = LaunchOptions {
        tuning: Tuning {
            devices: Some(Devices::Cards(vec![0])),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut plan = adapter.plan_for_hardware(&model, &opts, &hw).unwrap();
    plan = adapter.resolve_inputs(plan, &NoProgress).unwrap();
    let prepared = adapter.prepare(&plan, &NoProgress).unwrap();
    let preset = adapter.presets().into_iter().next().unwrap();
    let spec = adapter.launch_spec(&prepared, &preset, &hw);
    assert_eq!(flag_value(&spec.args, "--gpu"), first);
    assert_eq!(flag_value(&spec.args, "--backend"), "cuda");

    let cpu = LaunchOptions {
        tuning: Tuning {
            devices: Some(Devices::Cpu),
            ..Default::default()
        },
        ..Default::default()
    };
    let plan = adapter.plan_for_hardware(&model, &cpu, &hw).unwrap();
    assert!(plan.warnings.iter().any(|w| w.contains("CPU-only choice is not applied")));

    let mixed = hardware(vec![
        nvidia(first, (12, 0), 16_000),
        GpuFacts {
            name: "Synthetic Intel".into(),
            vendor: GpuVendor::Intel,
            vram_total_mib: 8_000,
            vram_free_mib: Some(8_000),
            compute_capability: None,
            driver_version: None,
            uuid: None,
        },
    ]);
    let wrong_card = LaunchOptions {
        tuning: Tuning {
            devices: Some(Devices::Cards(vec![1])),
            ..Default::default()
        },
        ..Default::default()
    };
    let err = adapter.plan_for_hardware(&model, &wrong_card, &mixed).unwrap_err();
    assert!(err.to_string().contains("cannot run this KVMem"));

    let no_uuid = hardware(vec![GpuFacts {
        name: "NVIDIA without UUID".into(),
        vendor: GpuVendor::Nvidia,
        vram_total_mib: 16_000,
        vram_free_mib: Some(16_000),
        compute_capability: Some((12, 0)),
        driver_version: Some("621.47".into()),
        uuid: None,
    }]);
    assert!(adapter
        .plan_for_hardware(&model, &LaunchOptions::default(), &no_uuid)
        .unwrap_err()
        .to_string()
        .contains("UUID"));

    let amd_lab = Lab::new("amd");
    let (amd_adapter, _build, _pkg) = adapter_with_package(&amd_lab, Variant::AmdRx7000);
    let amd_model = sample_model(amd_lab.path(), "qwen4exp");
    let amd_hw = hardware(vec![amd("AMD RX 7000 A", 8_000), amd("AMD RX 7000 B", 16_000)]);
    let opts = LaunchOptions {
        tuning: Tuning {
            devices: Some(Devices::Cards(vec![1])),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut plan = amd_adapter
        .plan_for_hardware(&amd_model, &opts, &amd_hw)
        .unwrap();
    plan = amd_adapter.resolve_inputs(plan, &NoProgress).unwrap();
    let prepared = amd_adapter.prepare(&plan, &NoProgress).unwrap();
    let spec = amd_adapter
        .launch_spec(&prepared, &amd_adapter.presets()[0], &amd_hw);
    assert_eq!(flag_value(&spec.args, "--backend"), "hip");
    assert_eq!(flag_value(&spec.args, "--gpu"), "1");
}

#[test]
fn variants_coexist_without_sharing_library_state_or_touching_stock_poly_strata() {
    let lab = Lab::new("coexist");
    let lib = Library::new(lab.path().join("library"));
    let pkg_a = package(lab.path(), Variant::NvidiaRtx50);
    let pkg_b = package(lab.path(), Variant::AmdRx9000);
    let adapter_a = KvmemAdapter::new(lib.clone())
        .with_scan_dir(pkg_a.parent().unwrap().to_path_buf(), "test");
    let adapter_b = KvmemAdapter::new(lib.clone())
        .with_scan_dir(pkg_b.parent().unwrap().to_path_buf(), "test");
    let found_a = adapter_a
        .discover_existing_readonly()
        .into_iter()
        .find(|f| f.root == pkg_a)
        .unwrap();
    let found_b = adapter_b
        .discover_existing_readonly()
        .into_iter()
        .find(|f| f.root == pkg_b)
        .unwrap();
    let build_a = adapter_a.import(&found_a, &NoProgress).unwrap();
    let build_b = adapter_b.import(&found_b, &NoProgress).unwrap();
    assert_ne!(build_a.root, build_b.root);
    assert!(build_a.root.ends_with("0.20.poly2-cuda13"));
    assert!(build_b.root.ends_with("0.20.poly2-hip_rdna4"));
    assert_eq!(build_b.build.backend, Backend::HipRdna4);

    // The two distributions keep separate active pointers and run/engine folders.
    let poly_active = lib.engines_dir(EngineId::Polystrata).join("active.json");
    fs::create_dir_all(poly_active.parent().unwrap()).unwrap();
    fs::write(&poly_active, b"stock active").unwrap();
    crate::active::write(&lib, EngineId::Kvmem, "0.20.poly2-cuda13", None, "test").unwrap();
    assert_eq!(fs::read(&poly_active).unwrap(), b"stock active");
    assert!(lib.engines_dir(EngineId::Kvmem).join("active.json").is_file());
    assert!(!lib.engines_dir(EngineId::Polystrata).join("0.20.poly2-cuda13").exists());

    // A build whose unpacked package no longer matches the reviewed release is refused at plan.
    let adapter_amd = adapter_b;
    let hw = hardware(vec![amd("AMD RX 9000", 16_000)]);
    let model = sample_model(lab.path(), "qwen4exp");
    let opts = LaunchOptions {
        build: Some(build_b.build.clone()),
        ..Default::default()
    };
    assert!(adapter_amd.plan_for_hardware(&model, &opts, &hw).is_ok());
    fs::write(pkg_b.join("VERSION"), "0.20.poly1\n").unwrap();
    assert!(adapter_amd
        .plan_for_hardware(&model, &opts, &hw)
        .unwrap_err()
        .to_string()
        .contains("no longer matches"));
}

#[test]
fn relative_scan_directories_write_absolute_readable_registrations_and_reimport_idempotently() {
    let lab = cwd_lab("relative-scan");
    let pkg = package(lab.path(), Variant::NvidiaRtx50);
    let scan = pkg.parent().unwrap().to_path_buf();
    let relative_scan = relative_to_cwd(&scan);
    assert!(!relative_scan.is_absolute());
    let lib = Library::new(lab.path().join("library"));
    let adapter = KvmemAdapter::new(lib.clone()).with_scan_dir(relative_scan, "relative scan");
    let found = adapter.discover_existing_readonly();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].root, pkg);
    assert!(found[0].root.is_absolute());
    assert_eq!(found[0].server_exe, pkg.join("runtime/python/python.exe"));

    let built = adapter.import(&found[0], &NoProgress).unwrap();
    assert_eq!(built.server_exe, pkg.join("runtime/python/python.exe"));
    assert!(built.server_exe.is_absolute());
    let record: serde_json::Value =
        serde_json::from_slice(&fs::read(built.root.join("engine.json")).unwrap()).unwrap();
    assert!(Path::new(record["server_exe"].as_str().unwrap()).is_absolute(), "server_exe must be absolute: {record}");
    for (key, value) in record["components"].as_object().unwrap() {
        assert!(
            Path::new(value.as_str().unwrap()).is_absolute(),
            "component {key} must be absolute: {value}"
        );
    }
    let loaded = crate::engine_build::installed_from(&built.root).expect("registration loads after import");
    assert_eq!(loaded.server_exe, built.server_exe);

    // Re-importing with the same relative scan and with an absolute scan reuses the readable registration.
    let again = adapter.import(&found[0], &NoProgress).unwrap();
    assert_eq!(again.root, built.root);
    let absolute_adapter = KvmemAdapter::new(lib).with_scan_dir(scan, "absolute scan");
    let found_abs = absolute_adapter.discover_existing_readonly();
    assert_eq!(found_abs.len(), 1, "{found_abs:?}");
    assert_eq!(found_abs[0].root, pkg);
    let third = absolute_adapter.import(&found_abs[0], &NoProgress).unwrap();
    assert_eq!(third.root, built.root);
    assert_eq!(
        crate::engine_build::installed_from(&built.root).unwrap().server_exe,
        built.server_exe
    );
}

#[test]
fn relative_gguf_path_is_fixed_absolute_before_the_run_folder_becomes_cwd() {
    let lab = cwd_lab("relative-model");
    let (adapter, _build, _pkg) = adapter_with_package(&lab, Variant::NvidiaRtx50);
    let model_path = lab.path().join("relative model.gguf");
    let bytes = inert("GGUF marker, not a model");
    fs::write(&model_path, &bytes).unwrap();
    let relative_model = relative_to_cwd(&model_path);
    assert!(!relative_model.is_absolute());
    let model = ModelFiles {
        name: "relative model".into(),
        shards: vec![relative_model],
        total_bytes: bytes.len() as u64,
        facts: GgufFacts {
            architecture: Some("qwen4exp".into()),
            ..Default::default()
        },
        companions: Vec::new(),
    };
    let hw = astral_hw();
    let plan = adapter
        .plan_for_hardware(&model, &LaunchOptions::default(), &hw)
        .unwrap();
    let plan = adapter.resolve_inputs(plan, &NoProgress).unwrap();
    let prepared = adapter.prepare(&plan, &NoProgress).unwrap();
    let preset = adapter
        .presets()
        .into_iter()
        .find(|p| p.id == PresetId::Balanced)
        .unwrap();
    let spec = adapter.launch_spec(&prepared, &preset, &hw);
    let arg = flag_value(&spec.args, "--model");
    assert!(Path::new(arg).is_absolute(), "launch --model must be absolute: {arg}");
    assert_eq!(Path::new(arg), std::path::absolute(&model_path).unwrap().as_path());
    assert_eq!(spec.cwd, PathBuf::from(RUN_DIR));
    assert!(Path::new(arg).is_file(), "the absolute launch argument still names the opened file");
}

#[test]
fn registration_is_opt_in_and_update_is_manual_import_only() {
    assert_eq!("kvmem".parse::<EngineId>().unwrap(), EngineId::Kvmem);
    assert_eq!("kvmem_polystrata".parse::<EngineId>().unwrap(), EngineId::Kvmem);
    assert_eq!(EngineId::Kvmem.as_str(), "kvmem");
    assert_eq!(EngineId::Kvmem.label(), "KVMem");
    assert_eq!(
        Tuning::supported(EngineId::Kvmem, false),
        &["cache_type", "vram_reserve_mib", "prefill", "devices"]
    );
    let catalog = crate::params::catalog(EngineId::Kvmem, false);
    let of = |key: &str| catalog.iter().find(|p| p.key == key).unwrap();
    assert!(of("context").supported);
    assert!(of("extra_args").supported);
    assert!(of("tuning.cache_type").supported);
    assert_eq!(of("tuning.cache_type").options, ["f16", "q8_0"]);
    assert!(of("tuning.prefill").supported);
    assert_eq!(
        crate::params::supported_fields(EngineId::Kvmem, false),
        ["tuning.cache_type", "tuning.vram_reserve_mib", "tuning.prefill", "tuning.devices"]
    );
    // The default recommendation order is unchanged: KVMem is an explicit opt-in engine for now.
    let hw = hardware(vec![nvidia(
        "GPU-00000000-0000-0000-0000-000000000001",
        (12, 0),
        15_000,
    )]);
    let model = sample_model(&temp_lab("order"), "qwen4exp");
    let shape = crate::recommend::ModelShape::of(&model);
    let support = |_: EngineId| crate::types::Support {
        level: SupportLevel::Works,
        reasons: Vec::new(),
        warnings: Vec::new(),
    };
    let order = crate::recommend::engine_order(&hw, &shape, &support);
    assert!(!order.iter().any(|c| c.engine == EngineId::Kvmem));

    let lab = Lab::new("update");
    let updater = crate::update::Updater::new(Library::new(lab.path()), &[], None).unwrap();
    let info = updater.check(EngineId::Kvmem, true);
    assert_eq!(info.support, crate::update::UpdateSupport::ManualImportOnly);
    assert!(!info.update_available);
    assert!(info.support_note.as_deref().is_some_and(|n| n.contains("KVMem")));
}
