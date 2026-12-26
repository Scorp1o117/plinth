//! `plinth run --dry-run` (`--print-only`) runs no program of an engine. An external llama.cpp build it would import is listed by its
//! path and the files there (the release name of the folder for its version), and no `llama-server.exe --version` is started; a launch
//! preview on a PC with a card decides the command line without the build's `--list-devices` probe, and says which values a real start
//! probes.
//!
//! The build here is this test executable copied to `llama-server.exe`: started in any way, it writes a marker file next to itself. The
//! folders are compared before and after (path, size, modification time of every file). `harness = false`, so the file has its own
//! `main`; nothing is downloaded, no model is run and no NVIDIA card is needed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use serde_json::Value;

use plinth_engines::adapter::EngineAdapter;

fn main() {
    let me = std::env::current_exe().unwrap();
    if me.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("llama-server.exe")) {
        fake_build();
        return;
    }
    a_preview_of_an_external_build_imports_and_runs_nothing("llama-b12971-bin-win-cpu-x64", Some("b12971"));
    println!("test a_preview_of_an_external_build_imports_and_runs_nothing (release name) ... ok");
    a_preview_of_an_external_build_imports_and_runs_nothing("my-own-build", None);
    println!("test a_preview_of_an_external_build_imports_and_runs_nothing (no version on disk) ... ok");
    a_launch_preview_decides_without_the_builds_device_probe();
}

/// The stand-in build: any run leaves a marker next to the executable, and `--version` prints what a real one prints.
fn fake_build() {
    let me = std::env::current_exe().unwrap();
    std::fs::write(me.with_file_name("build-was-run.marker"), std::env::args().collect::<Vec<_>>().join(" ")).unwrap();
    if std::env::args().any(|a| a == "--version") {
        println!("version: 1 (build 12971, commit abc1234)");
    }
}

fn root(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("preview-no-program-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The settings profile lock (issue #276) is a sidecar a read opens by design. Create it before the
    // snapshot so the preview is still compared for every real write, not for the lock itself.
    let profile = dir.join("no-app-data");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("settings.json.lock"), b"").unwrap();
    dir
}

/// Every file under `dir` with its size and modification time, and every folder.
fn tree(dir: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            let m = e.metadata().unwrap();
            if m.is_dir() {
                out.insert(format!("{rel}/"), String::new());
                walk(base, &p, out);
            } else {
                out.insert(rel, format!("{} bytes, modified {:?}", m.len(), m.modified().ok()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// A llama.cpp build folder: this test executable as `llama-server.exe`, which leaves a marker when it is started.
fn external_build(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), dir.join("llama-server.exe")).unwrap();
}

fn write_tiny_gguf(path: &Path) {
    let mut b: Vec<u8> = Vec::new();
    b.extend_from_slice(b"GGUF");
    b.extend_from_slice(&3u32.to_le_bytes());
    b.extend_from_slice(&0u64.to_le_bytes());
    b.extend_from_slice(&1u64.to_le_bytes());
    let key = b"general.architecture";
    b.extend_from_slice(&(key.len() as u64).to_le_bytes());
    b.extend_from_slice(key);
    b.extend_from_slice(&8u32.to_le_bytes());
    b.extend_from_slice(&5u64.to_le_bytes());
    b.extend_from_slice(b"llama");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

/// `plinth run <gguf> --engine llama_cpp --scan <ext> --dry-run --json` with the build also on `PATH`: nothing under `root` may change,
/// and the build's marker must not appear.
fn a_preview_of_an_external_build_imports_and_runs_nothing(folder: &str, version: Option<&str>) {
    let r = root(folder);
    let ext = r.join("external").join(folder);
    external_build(&ext);
    let model = r.join("model").join("m.gguf");
    write_tiny_gguf(&model);
    let lib = r.join("lib"); // does not exist: a preview does not even create it
    let marker = ext.join("build-was-run.marker");
    let before = tree(&r);
    // the build is also on PATH: the scan there must list it without starting it too
    let path = std::env::join_paths(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).chain([ext.clone()])).unwrap();
    for flag in ["--dry-run", "--print-only"] {
        let o = {
            let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
            c.arg("run")
                .arg(&model)
                .args(["--engine", "llama_cpp", "--scan", ext.to_str().unwrap(), flag, "--json"])
                .arg("--library")
                .arg(&lib);
            for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN", "PLINTH_MAX_NEW_BYTES"] {
                c.env_remove(k);
            }
            c.env("PATH", &path).env("PLINTH_DATA_DIR", r.join("no-app-data")).env("PLINTH_MAX_NEW_BYTES", "5000000000");
            c.stdin(Stdio::null()).output().expect("start plinth")
        };
        assert_eq!(o.status.code(), Some(0), "{flag}: {}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        assert!(!marker.is_file(), "{flag}: the preview ran the external build: {}", std::fs::read_to_string(&marker).unwrap_or_default());
        assert_eq!(tree(&r), before, "{flag} changed the files on disk");
        let v: Value = serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{flag}: stdout is not one JSON object ({e}): {:?}", String::from_utf8_lossy(&o.stdout)));
        assert_eq!((v["dry_run"].as_bool(), v["writes_nothing"].as_bool()), (Some(true), Some(true)), "{flag}: {v}");
        assert_eq!(v["ready"], false, "{flag}: {v}");
        assert_eq!(v["import"]["root"].as_str(), Some(ext.to_string_lossy().as_ref()), "{flag}: the preview names the build it would import: {v}");
        // a release-style folder name is the version, on disk: a folder that names none is listed as unknown, and the output says
        // that a real start reads it by running the build
        match version {
            Some(v0) => assert_eq!(v["import"]["version"].as_str(), Some(v0), "{flag}: {v}"),
            None => {
                assert_eq!(v["import"]["version"].as_str(), Some("unknown"), "{flag}: {v}");
                let probes = v["would_probe"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
                assert!(probes.contains("--version"), "{flag}: a start would read the version by running the build: {v}");
            }
        }
        assert!(!lib.exists(), "{flag}: nothing was imported and the library folder was not created");
    }
}

/// The launch preview of an installed CUDA build on a PC with a card: the command line is decided without `--list-devices`, and a real
/// start's spec is what runs it (the same fixture, so the test shows both).
fn a_launch_preview_decides_without_the_builds_device_probe() {
    use plinth_engines::llama_cpp::LlamaCppAdapter;
    let r = root("launch");
    let lib = plinth_engines::Library::new(r.join("lib"));
    let build = lib.build_dir(plinth_engines::EngineId::LlamaCpp, "b12971-cuda13");
    external_build(&build);
    std::fs::write(build.join("ggml-cuda.dll"), b"dll").unwrap();
    std::fs::write(
        build.join("engine.json"),
        serde_json::json!({
            "engine": "llama_cpp", "version": "b12971", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    let marker = build.join("build-was-run.marker");
    let model_path = r.join("model").join("m.gguf");
    write_tiny_gguf(&model_path);
    let adapter = LlamaCppAdapter::new(lib, Arc::new(plinth_engines::download::RuntimeDownloader::new(&r.join("lib")).unwrap()));
    let model = plinth_engines::ModelFiles::from_gguf(&model_path).unwrap();
    let plan = adapter.plan(&model, &plinth_engines::LaunchOptions::default()).unwrap();
    let prepared = adapter.prepared_readonly(&plan).unwrap_or_else(|e| panic!("the files are there: {e}"));
    let preset = adapter.presets().into_iter().next().unwrap();
    // a PC with one NVIDIA card: a real start would list the build's devices, a preview does not
    let gpu = plinth_engines::GpuFacts { name: "NVIDIA GeForce RTX 5070 Ti".into(), vendor: plinth_engines::GpuVendor::Nvidia, vram_total_mib: 16_303, vram_free_mib: Some(15_000), compute_capability: Some((12, 0)), driver_version: Some("621.40".into()), uuid: None };
    let hw = plinth_engines::HardwareFacts { gpus: vec![gpu], ram_total_bytes: 32 << 30, ram_free_bytes: Some(16 << 30) };
    let preview = adapter.launch_spec_preview(&prepared, &preset, &hw);
    assert!(!marker.is_file(), "the launch preview ran the build: {}", std::fs::read_to_string(&marker).unwrap_or_default());
    assert!(preview.spec.args.iter().all(|a| a != "--device"), "no device is chosen without the probe: {:?}", preview.spec.args);
    let probes = preview.probes.join(" ");
    assert!(probes.contains("--list-devices") && probes.contains("this preview runs nothing"), "the preview says what a real start probes: {probes}");
    // a real start's spec is what runs the probe (the same fixture proves the marker would be there)
    let _ = adapter.launch_spec(&prepared, &preset, &hw);
    assert!(marker.is_file(), "a real start lists the build's devices, which runs it");
    println!("test a_launch_preview_decides_without_the_builds_device_probe ... ok");
}
