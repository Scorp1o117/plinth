//! `plinth engine prepare` on a Strata native pack (`.strata`): the tokenizer it converts is a conversion that asks for approval
//! like every other, so the printed plan says so, `--max-write-bytes` stops it, and `PLINTH_MAX_NEW_BYTES` applies on top.
//!
//! The fake Strata build here has a stand-in `strata_tokenizer.py` that writes a sparse `tokenizer.json` of a chosen size, run by a
//! real Python (`PLINTH_TEST_PYTHON`, else `python` or `py` on the PATH; with none the tests say so and pass). No model is read, no
//! engine started, nothing downloaded.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

const FAKE_TOKENIZER_PY: &str = "import os, pathlib\n\ndef extract_hf(s, o, pre=None):\n    n = int((pathlib.Path(s) / 'size.txt').read_text())\n    d = pathlib.Path(o) / 'tokenizer'\n    d.mkdir(parents=True, exist_ok=True)\n    with open(d / 'tokenizer.json', 'wb') as f:\n        f.truncate(n)\n";

/// The four tokenizer files and the PLE table a native pack is read with.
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

    fn error_code(&self) -> String {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in a JSON object ({e}): {:?}", self.stderr));
        v["error"]["code"].as_str().unwrap_or_default().to_string()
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

struct Fx {
    root: PathBuf,
    lib: PathBuf,
    pack: PathBuf,
}

impl Fx {
    /// Whether a finished, stamped tokenizer folder is in the library (a stopped run leaves only a `.partial` folder).
    fn stamped(&self) -> bool {
        let derived = self.lib.join("derived").join("strata");
        std::fs::read_dir(&derived).map(|d| d.flatten().any(|e| e.file_name().to_string_lossy().starts_with("native-tokenizer-") && !e.file_name().to_string_lossy().ends_with(".partial") && e.path().join("build_stamp.json").is_file())).unwrap_or(false)
    }

    fn run(&self, args: &[&str], budget: Option<&str>) -> Out {
        let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
        c.args(["engine", "prepare", self.pack.to_str().unwrap(), "--engine", "strata", "--library", self.lib.to_str().unwrap()]).args(args).arg("--json");
        for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
            c.env_remove(k);
        }
        c.env("PLINTH_DATA_DIR", self.root.join("no-app-data"));
        if let Some(b) = budget {
            c.env("PLINTH_MAX_NEW_BYTES", b);
        }
        let o = c.stdin(Stdio::null()).output().expect("start plinth");
        Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
    }
}

/// A library with a fake Strata build (its Python is `python`) and a native pack whose tokenizer converts to `tokenizer_bytes`.
fn fixture(name: &str, python: &Path, tokenizer_bytes: u64) -> Fx {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("native-tokenizer-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let lib = root.join("lib");
    let build = lib.join("engines").join("strata").join("0.1.74-cuda13");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::write(build.join("strata-q4-lite.exe"), b"exe").unwrap();
    let ctl = root.join("ctl-strata");
    std::fs::create_dir_all(ctl.join("tools")).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    std::fs::write(ctl.join("tools").join("strata_tokenizer.py"), FAKE_TOKENIZER_PY).unwrap();
    std::fs::write(ctl.join("serve").join("server.py"), "# strata-poly").unwrap();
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
    // the pack, its PLE table (a GGUF header with no tensors and no keys) and the four tokenizer files
    let dir = root.join("model");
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
    Fx { root, lib, pack }
}

#[test]
fn the_plan_of_a_native_pack_says_its_tokenizer_is_a_conversion_with_a_cap_and_converts_nothing() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let fx = fixture("plan", &py, 3_000_000);
    let o = fx.run(&["--plan-only"], None);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    let d = &o.json()["derived"];
    assert_eq!(d["state"], "missing", "{d}");
    assert_eq!(d["needs_exact"], false, "the size of the tokenizer is an estimate: {d}");
    let needs = d["needs_bytes"].as_u64().unwrap();
    assert!(needs >= 16 << 20, "{d}");
    // with no amount given the cap is the plan's own number plus the small allowance
    assert!(d["write_cap_bytes"].as_u64().unwrap() >= needs, "{d}");
    assert!(!fx.stamped(), "a plan converts nothing");
}

#[test]
fn a_small_max_write_bytes_stops_the_native_tokenizer_and_nothing_is_stamped() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let fx = fixture("cap", &py, 5_000_000);
    let o = fx.run(&["--max-write-bytes", "1000000"], None);
    assert_eq!(o.code, 1, "{}\n{}", o.stdout, o.stderr);
    assert_eq!(o.error_code(), "convert_write_cap_reached", "{}", o.stderr);
    assert!(!fx.stamped(), "a stopped conversion is not stamped, so not used");
    // the same command with a cap that holds the tokenizer converts it, and the folder is stamped
    let o = fx.run(&["--max-write-bytes", "6000000"], None);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    assert_eq!(o.json()["prepared"], true);
    assert!(fx.stamped());
}

#[test]
fn the_global_disk_budget_applies_to_the_native_tokenizer() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let fx = fixture("budget", &py, 50_000_000);
    // the cap would allow it (the plan's own number), the budget does not
    let o = fx.run(&[], Some("1000000"));
    assert_ne!(o.code, 0, "{}", o.stdout);
    assert!(o.error_code().starts_with("budget_"), "{}", o.stderr);
    assert!(!fx.stamped());
    // a budget that holds the estimate (about 17 MB) but not what the program writes (50 MB) stops the program while it writes
    let o = fx.run(&[], Some("20000000"));
    assert_ne!(o.code, 0, "{}", o.stdout);
    assert!(o.error_code().starts_with("budget_"), "{}", o.stderr);
    assert!(!fx.stamped());
}
