//! `plinth run --dry-run` / `--print-only` starts no program at all, the hardware probe included: the preview reads the memory from the
//! operating system and the graphics card from NVIDIA's driver library inside its own process, and says in the text and in the JSON which
//! hardware facts it left out and which probe a real start would run for them.
//!
//! The proof is a stand-in `nvidia-smi.exe` next to the `plinth.exe` under test (the folder a program is resolved from before the system
//! search path, so the stand-in is what a real probe starts on any PC): this test executable copied to that name, which writes a marker
//! next to itself whenever it is started. A real command (`plinth engine list`) starts it — the control: the marker appears and the card
//! it prints is read — and neither preview spelling, with or without `--json`, may. `harness = false`, so the file has its own `main`; no
//! NVIDIA card and no model are needed, and no build is run.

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
    let mut c = Command::new(plinth);
    c.args(args);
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
