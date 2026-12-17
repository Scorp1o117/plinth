//! `plinth run --dry-run` / `--print-only` writes nothing: it does not import a build, does not read the model files to record their
//! digests and does not convert. The folders are listed (path, size, modification time of every file) before and after, and the
//! lists must be equal.
//!
//! The engines are fakes: a Strata build whose Python is a real one (`PLINTH_TEST_PYTHON`, else `python` or `py` on the PATH; with
//! none the tests say so and pass), and models that are a few bytes. `run` first asks whether this PC can start the engine at all
//! (an NVIDIA card); on a PC that cannot, the tests say so and pass. No engine is started, nothing is downloaded.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

const FAKE_TOKENIZER_PY: &str = "import os, pathlib\n\ndef extract_hf(s, o, pre=None):\n    n = int((pathlib.Path(s) / 'size.txt').read_text())\n    d = pathlib.Path(o) / 'tokenizer'\n    d.mkdir(parents=True, exist_ok=True)\n    with open(d / 'tokenizer.json', 'wb') as f:\n        f.truncate(n)\n";
const PLE: &str = "Qwen4-35B-A3B-PLE-Q4.gguf";
const COMPANIONS: [&str; 4] = ["chat_template.jinja", "generation_config.json", "tokenizer.json", "tokenizer_config.json"];

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {:?}\nstderr: {}", self.stdout, self.stderr))
    }
}

fn python() -> Option<PathBuf> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(p) = std::env::var("PLINTH_TEST_PYTHON") {
        candidates.push(p);
    }
    candidates.extend(["python".to_string(), "py".to_string()]);
    plinth_runtime::dialogs::no_system_error_dialogs();
    candidates.into_iter().find(|c| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false)).map(PathBuf::from)
}

fn root(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("run-preview-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The settings profile lock (issue #276) is a sidecar a read opens by design. Create it before the
    // snapshot so the preview is still compared for every real write, not for the lock itself.
    let profile = dir.join("no-app-data");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("settings.json.lock"), b"").unwrap();
    dir
}

/// Every file under `dir` with its size and modification time, and every folder: what a command left behind.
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

fn gguf_with_ple(path: &Path) {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(1u64.to_le_bytes()); // tensors
    b.extend(1u64.to_le_bytes()); // key-values
    s(&mut b, "general.architecture");
    b.extend(8u32.to_le_bytes());
    s(&mut b, "qwen4exp");
    s(&mut b, "per_layer_token_embd.weight");
    b.extend(2u32.to_le_bytes());
    b.extend(128u64.to_le_bytes());
    b.extend(2u64.to_le_bytes());
    b.extend(8u32.to_le_bytes()); // Q8_0
    b.extend(0u64.to_le_bytes());
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![7u8; 128 / 32 * 34 * 2]);
    std::fs::write(path, b).unwrap();
}

/// A library with a fake Strata build whose Python is `python`.
fn library_with_build(root: &Path, python: &Path, tokenizer_bytes: u64) -> PathBuf {
    let lib = root.join("lib");
    let build = lib.join("engines").join("strata").join("0.1.74-cuda13");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::write(build.join("strata-q4-lite.exe"), b"exe").unwrap();
    let ctl = root.join("ctl-strata");
    std::fs::create_dir_all(ctl.join("tools")).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    std::fs::write(ctl.join("tools").join("strata_tokenizer.py"), FAKE_TOKENIZER_PY).unwrap();
    std::fs::write(ctl.join("serve").join("server.py"), "# strata-poly").unwrap();
    for t in ["qwen4_split_gguf.py", "iq_pack.py", "make_profile.py"] {
        std::fs::write(ctl.join("tools").join(t), format!("# {t}")).unwrap();
    }
    std::fs::write(
        build.join("engine.json"),
        serde_json::json!({
            "engine": "strata", "version": "0.1.74", "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "",
            "components": { "python": python.to_string_lossy(), "control_dir": ctl.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(build.join("derived-identity.json"), serde_json::json!({ "control_version": "strata-control 0.1.74" }).to_string()).unwrap();
    let _ = tokenizer_bytes;
    lib
}

/// A native pack with its PLE table (a GGUF header) and the four tokenizer files, none converted.
fn native_pack(dir: &Path, tokenizer_bytes: u64) -> PathBuf {
    std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
    let pack = dir.join("m.strata");
    std::fs::write(&pack, b"pack").unwrap();
    let mut header = b"GGUF".to_vec();
    header.extend(3u32.to_le_bytes());
    header.extend(0u64.to_le_bytes());
    header.extend(0u64.to_le_bytes());
    std::fs::write(dir.join(PLE), header).unwrap();
    for f in COMPANIONS {
        std::fs::write(dir.join("tokenizer").join(f), format!("tokenizer file {f}")).unwrap();
    }
    std::fs::write(dir.join("tokenizer").join("size.txt"), tokenizer_bytes.to_string()).unwrap();
    pack
}

fn run(args: &[&str], lib: &Path, scratch: &Path) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.arg("run").args(args).args(["--library", lib.to_str().unwrap(), "--json"]);
    for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", scratch.join("no-app-data")).env("PLINTH_MAX_NEW_BYTES", "5000000000");
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// `true` when this PC cannot start the engine at all (no NVIDIA card): `run` says so before it plans anything.
fn not_startable_here(o: &Out) -> bool {
    let gate = o.code != 0 && o.stderr.contains("cannot be started on this PC");
    if gate {
        eprintln!("this PC cannot start the engine (no supported graphics card): skipped");
    }
    gate
}

/// A preview of `args` with each of the two spellings of the flag; nothing under `watched` may change.
fn preview_writes_nothing(args: &[&str], lib: &Path, scratch: &Path, watched: &[&Path]) -> Option<Value> {
    let before: Vec<_> = watched.iter().map(|d| tree(d)).collect();
    let mut last = None;
    for flag in ["--dry-run", "--print-only"] {
        let mut a = args.to_vec();
        a.push(flag);
        let o = run(&a, lib, scratch);
        if not_startable_here(&o) {
            return None;
        }
        assert_eq!(o.code, 0, "{flag}: {}\n{}", o.stdout, o.stderr);
        let after: Vec<_> = watched.iter().map(|d| tree(d)).collect();
        assert_eq!(before, after, "{flag} changed the files on disk");
        let v = o.json();
        assert_eq!(v["dry_run"], true);
        assert_eq!(v["writes_nothing"], true);
        last = Some(v);
    }
    last
}

#[test]
fn a_preview_of_a_native_pack_whose_tokenizer_is_not_converted_reports_the_conversion_and_converts_nothing() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let r = root("native");
    let lib = library_with_build(&r, &py, 3_000_000);
    let pack = native_pack(&r.join("model"), 3_000_000);
    let Some(v) = preview_writes_nothing(&[pack.to_str().unwrap(), "--engine", "strata"], &lib, &r, &[&r]) else { return };
    assert_eq!(v["ready"], false, "{v}");
    assert_eq!(v["derived"]["state"], "missing", "{v}");
    assert!(v["derived"]["needs_bytes"].as_u64().unwrap() > 0 && v["derived"]["needs_exact"] == false, "the plan names what would be converted and its estimate: {v}");
    assert!(v["command_line"].is_null() && v["not_ready"].is_string(), "{v}");
    assert!(!lib.join("derived").exists(), "no derived folder, not even a partial one");
}

#[test]
fn a_preview_of_a_gguf_with_no_digest_record_and_no_converted_files_reads_nothing_and_records_nothing() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let r = root("gguf");
    let lib = library_with_build(&r, &py, 0);
    let model = r.join("model");
    std::fs::create_dir_all(&model).unwrap();
    let gguf = model.join("m.gguf");
    gguf_with_ple(&gguf);
    let Some(v) = preview_writes_nothing(&[gguf.to_str().unwrap(), "--engine", "strata"], &lib, &r, &[&r]) else { return };
    assert_eq!(v["ready"], false, "{v}");
    assert_eq!(v["inputs"]["hashed"], false, "the files were not read, so no digest is known: {v}");
    assert_eq!(v["derived"]["state"], "missing", "{v}");
    assert!(v["estimate"]["bytes"].as_u64().unwrap() > 0, "{v}");
    assert!(!lib.join("derived").exists(), "no digest record and no conversion folder was made");
    assert!(std::fs::read_dir(&lib).unwrap().flatten().all(|e| e.file_name() == "engines"), "the library holds only the build that was there");
}

#[test]
fn a_preview_with_only_an_external_build_imports_nothing() {
    let r = root("external");
    // a build folder Strata's scan recognizes (engine-component.json with the size and SHA-256 of both programs)
    let ext = r.join("external").join("strata-build");
    std::fs::create_dir_all(&ext).unwrap();
    let mut files = Vec::new();
    for (name, body) in [("strata-q4-lite.exe", &b"lite"[..]), ("strata.exe", &b"gguf"[..])] {
        std::fs::write(ext.join(name), body).unwrap();
        let (sha, _) = plinth_core::hash::sha256_file(&ext.join(name)).unwrap();
        files.push(serde_json::json!({ "path": name, "bytes": body.len(), "sha256": sha }));
    }
    std::fs::write(ext.join("engine-component.json"), serde_json::json!({ "version": "0.1.74", "files": files }).to_string()).unwrap();
    let model = r.join("model");
    let pack = native_pack(&model, 1_000_000);
    let lib = r.join("lib"); // does not exist: a preview does not even create it
    let Some(v) = preview_writes_nothing(&[pack.to_str().unwrap(), "--engine", "strata", "--scan", r.join("external").to_str().unwrap()], &lib, &r, &[&r]) else { return };
    assert_eq!(v["ready"], false, "{v}");
    assert_eq!(v["import"]["version"], "0.1.74", "the preview names the build a start would import: {v}");
    assert!(v["estimate"]["bytes"].as_u64().unwrap() > 0, "{v}");
    assert!(!lib.exists(), "nothing was imported and the library folder was not created");
}

/// Without `--engine` the start uses the first engine of the order, and the order is in the JSON. The order is the owner's rule (RTX 50:
/// Basalt, PolyStrata, Strata, llama.cpp; another NVIDIA card: PolyStrata, Strata, llama.cpp; otherwise llama.cpp), filtered by what each
/// engine says about this model on this PC. `--engine` always wins. On a PC where the recommended engine has no build yet the preview names
/// it instead of quietly using another one — a start would import it (or the person passes `--engine`).
#[test]
fn without_an_engine_the_preview_uses_the_first_of_the_order_and_reports_it() {
    let r = root("order");
    let model = r.join("model");
    std::fs::create_dir_all(&model).unwrap();
    let gguf = model.join("m.gguf");
    gguf_with_ple(&gguf);
    // a llama.cpp build a start could import, so the fallback is a real choice on any PC (nothing is started: `--version` is not run)
    let ext = r.join("external").join("llama-b12971-bin-win-cpu-x64");
    std::fs::create_dir_all(&ext).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), ext.join("llama-server.exe")).unwrap();
    let lib = r.join("lib");
    let scans = r.join("external");
    // the explicit choice wins, and the preview still reports the whole order
    let Some(v) = preview_writes_nothing(&[gguf.to_str().unwrap(), "--engine", "llama_cpp", "--scan", scans.to_str().unwrap()], &lib, &r, &[&r]) else { return };
    assert_eq!(v["engine"].as_str(), Some("llama_cpp"), "an explicit --engine is the engine: {v}");
    assert_eq!(v["engine_explicit"], true, "{v}");
    let order = v["engine_order"].as_array().expect("the order is in the JSON");
    assert!(!order.is_empty(), "{v}");
    assert_eq!(order[0]["recommended"], true, "the first entry is the recommended one: {v}");
    assert_eq!(order[0]["engine"].as_str(), v["engine_default"].as_str(), "the default is the first entry: {v}");
    assert_eq!(order.last().unwrap()["engine"].as_str(), Some("llama_cpp"), "llama.cpp is always last: {v}");
    assert_eq!(order.last().unwrap()["fallback"], true, "and it is the fallback: {v}");
    for e in order {
        let code = e["reason"]["code"].as_str().unwrap_or_default();
        assert!(code.starts_with("engine_choice_"), "every entry says why it is there: {e}");
    }

    // without --engine: the first entry of that same order decides
    let a = vec![gguf.to_str().unwrap(), "--scan", scans.to_str().unwrap(), "--dry-run"];
    let o = run(&a, &lib, &r);
    let want = v["engine_default"].as_str().expect("a default engine");
    let want_name = order[0]["name"].as_str().unwrap_or(want).to_string();
    if o.code == 0 {
        let v = o.json();
        assert_eq!(v["engine"].as_str(), Some(want), "the recommended engine is the default: {v}");
        assert_eq!(v["engine_explicit"], false, "{v}");
    } else {
        // no build of the recommended engine yet: the preview names which one it would install, and never falls back by itself (the
        // person passes `--engine`, which the first half of this test proves wins)
        assert!(o.stderr.contains(&format!("no {want_name} build available")), "the refusal names the recommended engine ({want_name}): {}\n{}", o.stdout, o.stderr);
        assert!(o.stderr.contains(&format!("--engine {want}")), "and points at installing it: {}", o.stderr);
    }
}

/// Another command of the same binary, with this library and no app data (like [`run`], but not `plinth run`).
fn cli(args: &[&str], lib: &Path, scratch: &Path) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args).args(["--library", lib.to_str().unwrap(), "--json"]);
    for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", scratch.join("no-app-data")).env("PLINTH_MAX_NEW_BYTES", "5000000000");
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// An engine a person chose for a model and saved as its default profile wins over the order: `models fit` answers for that engine
/// (and would start it), while the order stays visible next to it.
#[test]
fn a_saved_profile_keeps_its_engine_over_the_recommended_one() {
    let r = root("fit-profile");
    let lib = r.join("lib");
    let dir = lib.join("models").join("o").join("m").join("main");
    std::fs::create_dir_all(&dir).unwrap();
    // a GGUF of the verified family: on an RTX 50 the order would put Basalt first
    gguf_with_ple(&dir.join("m.gguf"));
    let id = "o/m/main/m.gguf";
    let saved = cli(&["models", "profile", "save", id, "mine", "--engine", "llama_cpp", "--default"], &lib, &r);
    assert_eq!(saved.code, 0, "{}", saved.stderr);
    let fit = cli(&["models", "fit", id], &lib, &r);
    // the report itself may refuse (no llama.cpp build here); the engine it answers for is the point
    assert!(fit.code == 0 || fit.code == 2, "{}", fit.stderr);
    let v = fit.json();
    assert_eq!(v["engine"].as_str(), Some("llama_cpp"), "the saved profile's engine wins over the order: {v}");
    assert_eq!(v["profile"].as_str(), Some("mine"), "{v}");
    let order = v["engine_order"].as_array().expect("the order is still reported");
    assert_eq!(order[0]["recommended"], true, "{v}");
    if order.len() > 1 {
        assert_ne!(order[0]["engine"].as_str(), Some("llama_cpp"), "llama.cpp is not the first entry on a PC with an NVIDIA card: {v}");
    }
}

/// `--engine` on `models fit` answers for that engine and nothing else (issue #288, item 4): no profile is written and the
/// saved default is untouched. `models profile save` takes the conversation cache and reads it back.
#[test]
fn fit_answers_for_the_engine_asked_for_and_a_profile_saves_the_conversation_cache() {
    let r = root("fit-engine");
    let lib = r.join("lib");
    let dir = lib.join("models").join("o").join("m").join("main");
    std::fs::create_dir_all(&dir).unwrap();
    gguf_with_ple(&dir.join("m.gguf"));
    let id = "o/m/main/m.gguf";
    assert_eq!(cli(&["models", "profile", "save", id, "mine", "--engine", "llama_cpp", "--default"], &lib, &r).code, 0);
    let before = cli(&["models", "profile", "list", id], &lib, &r).json();

    // the question is answered for the engine asked for
    let fit = cli(&["models", "fit", id, "--engine", "polystrata"], &lib, &r);
    assert!(fit.code == 0 || fit.code == 2, "{}", fit.stderr);
    let v = fit.json();
    assert_eq!(v["engine"].as_str(), Some("polystrata"), "{v}");
    assert_eq!(v["engine_asked"].as_str(), Some("polystrata"), "{v}");
    // and asking changed nothing
    let after = cli(&["models", "profile", "list", id], &lib, &r).json();
    assert_eq!(before, after, "asking about another engine saved nothing: {before} / {after}");
    // an unknown word is a usage error
    assert_eq!(cli(&["models", "fit", id, "--engine", "not-an-engine"], &lib, &r).code, 64);

    // the conversation cache is a profile field like the others, in the engine's own words
    let saved = cli(&["models", "profile", "save", id, "cache", "--engine", "polystrata", "--conversation-cache-mib", "auto"], &lib, &r);
    assert_eq!(saved.code, 0, "{}", saved.stderr);
    assert_eq!(saved.json()["profile"]["tuning"]["conversation_cache_mib"], serde_json::json!("auto"));
    let listed = cli(&["models", "profile", "list", id], &lib, &r).json();
    let p = listed["profiles"].as_array().expect("the profiles are listed").iter().find(|p| p["name"] == "cache").expect("the new profile is listed");
    assert_eq!(p["tuning"]["conversation_cache_mib"], serde_json::json!("auto"), "{listed}");
    let zero = cli(&["models", "profile", "save", id, "off", "--engine", "polystrata", "--conversation-cache-mib", "0"], &lib, &r);
    assert_eq!(zero.code, 0, "{}", zero.stderr);
    assert_eq!(zero.json()["profile"]["tuning"]["conversation_cache_mib"], serde_json::json!(0));
    assert_eq!(cli(&["models", "profile", "save", id, "bad", "--engine", "polystrata", "--conversation-cache-mib", "12x"], &lib, &r).code, 64);
    // a profile that says nothing writes no field at all, so the engine keeps its own default
    let plain = cli(&["models", "profile", "save", id, "plain", "--engine", "polystrata"], &lib, &r);
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    assert!(plain.json()["profile"]["tuning"].get("conversation_cache_mib").is_none(), "{}", plain.stdout);
}

/// `plinth run` takes the conversation cache like its other tuning (issue #288, item 4): the flag is on the command line, and
/// leaving it out says nothing, so the engine keeps its own default.
#[test]
fn run_takes_the_conversation_cache_on_the_command_line() {
    let r = root("run-help");
    let out = cli(&["run", "--help"], &r.join("lib"), &r);
    assert_eq!(out.code, 0, "{}{}", out.stdout, out.stderr);
    assert!(out.stdout.contains("--conversation-cache-mib"), "{}", out.stdout);
    assert!(out.stdout.contains("auto|0|MiB"), "the three shapes the engine takes are named: {}", out.stdout);
}
