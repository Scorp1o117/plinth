//! `plinth run --dry-run` / `--print-only` starts no program at all, the hardware probe included: the preview reads the memory from the
//! operating system and the graphics card from NVIDIA's driver library inside its own process, and says in the text and in the JSON which
//! hardware facts it left out and which probe a real start would run for them.
//!
//! The proof is a stand-in `nvidia-smi.exe` next to the `plinth.exe` under test (the folder a program is resolved from before the system
//! search path, so the stand-in is what a real probe starts on any PC): this test executable copied to that name, which writes a marker
//! next to itself whenever it is started. A real command (`plinth engine list`) starts it — the control: the marker appears and the card
//! it prints is read — and neither preview spelling, with or without `--json`, may. `harness = false`, so the file has its own `main`; no
//! NVIDIA card and no model are needed, and no build is run.
//!
//! The second half is the review after that finding: the card comes from NVML, a library in the preview's own process, and a library loaded
//! by its bare name is searched for in the application's folder before the system folders (and in the working directory too, on a process
//! whose DLL search is not restricted) — so a file named `nvml.dll` there would run code inside a preview. This test puts a valid DLL that
//! is not NVML in both places (next to `plinth.exe`, and in the working directory the previews run in) and checks that a preview's answer
//! is exactly what it was without them: the same card from a full path outside both folders, or the same "unknown" branch on a PC without
//! the driver.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

const CARD: &str = "NVIDIA GeForce RTX 5070 Ti";

fn main() {
    let me = std::env::current_exe().unwrap();
    match me.file_stem().map(|s| s.to_string_lossy().to_ascii_lowercase()).as_deref() {
        // the stand-in probe: any run leaves a marker next to itself, with its arguments, and prints one card as `nvidia-smi` does
        Some("nvidia-smi") => stand_in_probe(&me),
        Some("llama-server") => stand_in_engine(&me),
        _ => run(),
    }
}

fn stand_in_probe(me: &Path) {
    marker(me, "nvidia-smi");
    println!("{CARD}, 16303, 13737, 621.40, 12.0");
}

fn stand_in_engine(me: &Path) {
    marker(me, "llama-server");
    println!("version: 1 (build 12971, commit abc1234)");
}

fn marker(me: &Path, program: &str) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::fs::write(me.with_file_name(format!("{program}-was-run.marker")), args.join(" ")).unwrap();
}

fn run() {
    let r = root();
    // The `plinth` under test, in a folder of its own with the stand-in probe beside it: a program is resolved from the application's
    // folder before the system search path, so `nvidia-smi` here is the stand-in on every PC, also one with the real program installed.
    let app = r.join("app");
    std::fs::create_dir_all(&app).unwrap();
    let plinth = app.join("plinth.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_plinth"), &plinth).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), app.join("nvidia-smi.exe")).unwrap();
    // an external llama.cpp build a start would import, so the preview has something to report (it is never started either)
    let ext = r.join("external").join("llama-b12971-bin-win-cpu-x64");
    std::fs::create_dir_all(&ext).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), ext.join("llama-server.exe")).unwrap();
    let model = r.join("model").join("m.gguf");
    write_tiny_gguf(&model);
    let lib = r.join("lib"); // does not exist: a preview does not even create it
    // the app-data folder of these runs is outside the folder whose files are compared, as are the two library roots
    let app_data = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("preview-hardware-data-{}", std::process::id()));

    // the control: a real command still reads the hardware with `nvidia-smi`, so the stand-in is started and its card is read
    let list = output(&plinth, &["engine", "list", "--json", "--library", r.join("lib-list").to_str().unwrap()], &app_data);
    assert_eq!(list.status.code(), Some(0), "engine list: {}", String::from_utf8_lossy(&list.stderr));
    let v: Value = serde_json::from_slice(&list.stdout).unwrap_or_else(|e| panic!("engine list is not one JSON object ({e}): {:?}", String::from_utf8_lossy(&list.stdout)));
    assert_eq!(v["hardware"]["gpus"][0]["name"].as_str(), Some(CARD), "the control: a real command starts the stand-in probe and reads its card: {v}");
    let started = std::fs::read_to_string(app.join("nvidia-smi-was-run.marker")).unwrap_or_default();
    assert!(started.contains("--query-gpu="), "the control: `engine list` started `nvidia-smi` with its query: {started:?}");
    clear_markers(&app, &ext);

    // neither spelling of the preview, with or without --json, starts anything
    let before = tree(&r);
    for flag in ["--dry-run", "--print-only"] {
        let json = output(&plinth, &["run", model.to_str().unwrap(), "--engine", "llama_cpp", "--scan", ext.to_str().unwrap(), flag, "--json", "--library", lib.to_str().unwrap()], &app_data);
        assert_eq!(json.status.code(), Some(0), "{flag} --json: {}", String::from_utf8_lossy(&json.stderr));
        let v: Value = serde_json::from_slice(&json.stdout).unwrap_or_else(|e| panic!("{flag} --json is not one JSON object ({e}): {:?}", String::from_utf8_lossy(&json.stdout)));
        assert_no_program_was_run(&app, &ext, flag);
        assert_eq!(v["dry_run"], true, "{flag}: {v}");
        assert_eq!(v["hardware"]["preview"], true, "{flag}: the hardware block says it is a preview: {v}");
        assert_eq!(v["hardware"]["started_a_program"], false, "{flag}: {v}");
        let probes = v["hardware"]["probed_by_a_real_start"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        assert!(probes.contains("nvidia-smi"), "{flag}: the JSON names the probe a real start runs: {v}");
        let unknown = v["hardware"]["unknown"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        if v["hardware"]["gpu_read"] == serde_json::json!(false) {
            assert!(unknown.contains("nvidia-smi") && unknown.contains("starts no program"), "{flag}: a card that was not read is named with the probe that reads it: {v}");
        }

        let text = output(&plinth, &["run", model.to_str().unwrap(), "--engine", "llama_cpp", "--scan", ext.to_str().unwrap(), flag, "--library", lib.to_str().unwrap()], &app_data);
        assert_eq!(text.status.code(), Some(0), "{flag}: {}", String::from_utf8_lossy(&text.stderr));
        assert_no_program_was_run(&app, &ext, flag);
        let out = String::from_utf8_lossy(&text.stdout);
        assert!(out.contains("hardware in a preview") && out.contains("no program was started"), "{flag}: the text says the hardware was read without a program: {out}");
    }
    assert_eq!(tree(&r), before, "the previews changed the files on disk");
    assert!(!lib.exists(), "the library folder was not created");
    println!("test a_preview_reads_the_hardware_without_starting_a_program ... ok");

    nvml_from_the_drivers_own_folders(&r, &plinth, &model, &ext, &app_data);
}

/// A file named `nvml.dll` in the application's folder and in the working directory must change nothing: the library is loaded by full path
/// from the driver's folders, never by a name the loader searches for. The file is a valid DLL that has no NVML in it (a copy of the
/// system's `version.dll`), which is what makes the fixture dangerous: the loader takes a valid DLL next to the program before anything
/// else, and a loader that took this one would read no card from it — which the preview's answer would show. `--dry-run` and
/// `--print-only`, with and without `--json`, must read the same hardware they read before the files were there, and write nothing.
fn nvml_from_the_drivers_own_folders(r: &Path, plinth: &Path, model: &Path, ext: &Path, app_data: &Path) {
    let cwd = r.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let lib = r.join("lib-nvml");
    let app = plinth.parent().unwrap().to_path_buf();
    // the answer without either file, from the same working directory
    let base = preview_json(plinth, model, ext, &lib, "--dry-run", &cwd, app_data);
    let base = &base["hardware"];
    let version = Path::new(&std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into())).join("System32").join("version.dll");
    let not_nvml = || match std::fs::read(&version) {
        Ok(b) => b,
        // no `version.dll` (no Windows install without one, but a test may not depend on it): a file that is not a DLL at all
        Err(_) => b"not a DLL: a preview must not load this\n".to_vec(),
    };
    // the working directory of every preview here
    let fake_cwd = cwd.join("nvml.dll");
    std::fs::write(&fake_cwd, not_nvml()).unwrap();
    let fake_cwd_bytes = std::fs::read(&fake_cwd).unwrap();
    check_previews(r, plinth, model, ext, &lib, &cwd, app_data, base, &app, "in the working directory");
    // and next to the program: the folder the loader searches before all others
    let fake_app = app.join("nvml.dll");
    std::fs::write(&fake_app, not_nvml()).unwrap();
    let fake_app_bytes = std::fs::read(&fake_app).unwrap();
    check_previews(r, plinth, model, ext, &lib, &cwd, app_data, base, &app, "next to the program and in the working directory");
    assert_eq!(std::fs::read(&fake_app).unwrap(), fake_app_bytes, "the file next to plinth was not touched");
    assert_eq!(std::fs::read(&fake_cwd).unwrap(), fake_cwd_bytes, "the file in the working directory was not touched");
    println!("test a_file_named_nvml_dll_beside_the_program_is_never_loaded ... ok");
}

/// Both spellings of the preview, with and without `--json`, read exactly the hardware they read before the files named `nvml.dll` were
/// placed (in the place the caller names): the card and the full path it was read from, or the unknown branch — and nothing is started or
/// written.
fn check_previews(
    r: &Path,
    plinth: &Path,
    model: &Path,
    ext: &Path,
    lib: &Path,
    cwd: &Path,
    app_data: &Path,
    base: &Value,
    app: &Path,
    where_: &str,
) {
    let before = tree(r);
    for flag in ["--dry-run", "--print-only"] {
        let v = preview_json(plinth, model, ext, lib, flag, cwd, app_data);
        let hw = &v["hardware"];
        assert_eq!(hw["gpu_read"], base["gpu_read"], "{flag} ({where_}): whether a card was read changed: {v}");
        assert_eq!(stable(hw), stable(base), "{flag} ({where_}): the hardware a preview reports changed: {v}");
        let unknown = hw["unknown"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" ")).unwrap_or_default();
        match hw["nvml_path"].as_str() {
            Some(p) => {
                let p = Path::new(p);
                assert!(p.is_absolute(), "{flag} ({where_}): the library is named by its full path: {}", p.display());
                assert_eq!(p.file_name().unwrap().to_string_lossy().to_ascii_lowercase(), "nvml.dll", "{flag} ({where_}): {}", p.display());
                assert!(!p.starts_with(app), "{flag} ({where_}): the library was taken from the application's folder: {}", p.display());
                assert!(!p.starts_with(cwd) && !p.starts_with(r), "{flag} ({where_}): the library was taken from a fixture folder: {}", p.display());
                assert_eq!(hw["gpu_read"], true, "{flag} ({where_}): a library is named exactly when it answered: {v}");
            }
            None => {
                assert_eq!(hw["gpu_read"], false, "{flag} ({where_}): no library answered, so none is named: {v}");
                assert!(unknown.contains("nvidia-smi") && unknown.contains("starts no program"), "{flag} ({where_}): the unknown branch names the probe that reads the card: {hw}");
            }
        }
        let text = preview_text(plinth, model, ext, lib, flag, cwd, app_data);
        assert!(text.contains("hardware in a preview") && text.contains("no program was started"), "{flag} ({where_}): {text}");
        if let Some(p) = hw["nvml_path"].as_str() {
            assert!(text.contains(p), "{flag} ({where_}): the text names the library it read the card from ({p}): {text}");
        }
        assert_no_program_was_run(app, ext, flag);
    }
    assert_eq!(tree(r), before, "{where_}: the previews changed the files on disk");
    assert!(!lib.exists(), "{where_}: the library folder was not created");
}

/// The parts of the hardware block that do not change from run to run: which library answered, the card, and whether one was read.
fn stable(hw: &Value) -> Value {
    serde_json::json!({
        "gpu_read": hw["gpu_read"],
        "nvml_path": hw["nvml_path"],
        "gpus": hw["gpus"].as_array().map(|a| a.iter().map(|g| g["name"].clone()).collect::<Vec<_>>()),
        "unknown": hw["unknown"],
        "probed_by_a_real_start": hw["probed_by_a_real_start"],
    })
}

fn preview_json(plinth: &Path, model: &Path, ext: &Path, lib: &Path, flag: &str, cwd: &Path, app_data: &Path) -> Value {
    let out = output_in(plinth, &["run", model.to_str().unwrap(), "--engine", "llama_cpp", "--scan", ext.to_str().unwrap(), flag, "--json", "--library", lib.to_str().unwrap()], app_data, Some(cwd));
    assert_eq!(out.status.code(), Some(0), "{flag} --json: {}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{flag} --json is not one JSON object ({e}): {:?}", String::from_utf8_lossy(&out.stdout)))
}

fn preview_text(plinth: &Path, model: &Path, ext: &Path, lib: &Path, flag: &str, cwd: &Path, app_data: &Path) -> String {
    let out = output_in(plinth, &["run", model.to_str().unwrap(), "--engine", "llama_cpp", "--scan", ext.to_str().unwrap(), flag, "--library", lib.to_str().unwrap()], app_data, Some(cwd));
    assert_eq!(out.status.code(), Some(0), "{flag}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn assert_no_program_was_run(app: &Path, ext: &Path, flag: &str) {
    for p in [app.join("nvidia-smi-was-run.marker"), ext.join("llama-server-was-run.marker")] {
        assert!(!p.is_file(), "{flag}: a preview started {}: {}", p.file_name().unwrap().to_string_lossy(), std::fs::read_to_string(&p).unwrap_or_default());
    }
}

fn clear_markers(app: &Path, ext: &Path) {
    for p in [app.join("nvidia-smi-was-run.marker"), ext.join("llama-server-was-run.marker")] {
        let _ = std::fs::remove_file(p);
    }
}

fn output(plinth: &Path, args: &[&str], app_data: &Path) -> std::process::Output {
    output_in(plinth, args, app_data, None)
}

fn output_in(plinth: &Path, args: &[&str], app_data: &Path, cwd: Option<&Path>) -> std::process::Output {
    let mut c = Command::new(plinth);
    c.args(args);
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN", "PLINTH_MAX_NEW_BYTES", "PLINTH_TEST_WIDE_BIND"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", app_data).env("PLINTH_MAX_NEW_BYTES", "5000000000");
    c.stdin(Stdio::null()).output().expect("start plinth")
}

fn root() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("preview-hardware-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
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
