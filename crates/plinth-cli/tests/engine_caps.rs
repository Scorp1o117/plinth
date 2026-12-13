//! `plinth engine caps` (and its alias `plinth engines caps`) reads what each installed build can do and writes nothing: not a
//! `plinth-caps.json`, not a file under the library, not a file under the app-data folder. The engine is the stand-in
//! `examples/fake_strata.rs` of plinth-engines (run `cargo build --examples -p plinth-engines` first); no real engine is started.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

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

fn example(name: &str) -> PathBuf {
    let me = std::env::current_exe().unwrap();
    for a in me.ancestors().skip(1) {
        let p = a.join("examples").join(name);
        if p.is_file() {
            return p;
        }
    }
    panic!("{name} was not found above {}: run `cargo build --examples -p plinth-engines`", me.display());
}

fn root(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("engine-caps-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The settings profile lock (issue #276) is a sidecar a read opens by design. Create it before the
    // snapshot so `engine caps` is still compared for every real write, not for the lock itself.
    let profile = dir.join("app-data");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join("settings.json.lock"), b"").unwrap();
    dir
}

/// Every file and folder under `dir` with its size and modification time: what a command left behind.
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
    // `<model>.calls` is the stand-in engine's own count of how often it was asked; it is the test's instrument, not a write of plinth
    out.retain(|k, _| !k.ends_with(".calls"));
    out
}

/// A library with one Strata build whose `strata-q4-lite.exe` is the stand-in, and a model file the stand-in answers for.
fn library(root: &Path, model_says: &str) -> (PathBuf, PathBuf) {
    let lib = root.join("lib");
    let build = lib.join("engines").join("strata").join("0.1.77-cuda13");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::copy(example("fake_strata.exe"), build.join("strata-q4-lite.exe")).unwrap();
    std::fs::write(
        build.join("engine.json"),
        serde_json::json!({
            "engine": "strata", "version": "0.1.77", "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe",
            "bin_dir": "", "components": {}, "imported_from": null, "created_at": "2026-12-08T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    let model = root.join("models").join("Qwen4-Test.strata");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, format!("{model_says}\nthe rest of a model file is never read\n")).unwrap();
    (lib, model)
}

fn plinth(args: &[&str], lib: &Path, root: &Path) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args).args(["--library", lib.to_str().unwrap()]);
    for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", root.join("app-data")).env("PLINTH_NO_MIRROR", "1").env("PLINTH_MAX_NEW_BYTES", "5000000000");
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

#[test]
fn caps_asks_the_build_in_memory_and_writes_no_record_and_nothing_else() {
    let r = root("preview");
    let (lib, model) = library(&r, "arch=qwen4exp_q4_lite images=1 mtp=1 serve=1 batch_slots=4");
    std::fs::create_dir_all(r.join("app-data")).unwrap();
    let before = tree(&r);
    for word in ["engine", "engines"] {
        let o = plinth(&[word, "caps", "--engine", "strata", "--model", model.to_str().unwrap(), "--json"], &lib, &r);
        assert_eq!(o.code, 0, "{word}: {}\n{}", o.stdout, o.stderr);
        let v = o.json();
        let b = &v["builds"][0];
        assert_eq!(b["engine"], "strata", "{v}");
        assert_eq!(b["version"], "0.1.77", "{v}");
        assert_eq!(b["from_record"], false, "no record exists, so it was asked now: {v}");
        assert_eq!(b["recorded"], false, "{v}");
        let vision = &b["facts"]["native_vision"];
        assert_eq!(vision["state"], "yes", "{v}");
        assert_eq!(vision["enabled"], true);
        assert_eq!(vision["evidence"]["kind"], "engine_said", "{vision}");
        assert!(vision["sentence"].as_str().unwrap().contains("the engine said it"), "{vision}");
        assert_eq!(b["models"].as_object().unwrap().values().next().unwrap()["level"]["raw"]["mtp"], "1", "other keys are kept as the engine said them: {v}");
        // the control is not available in this build, so its quirks are unknown and Plinth's policy for each applies
        assert_eq!(b["facts"]["bare_vision_last"]["state"], "unknown", "{v}");
        assert_eq!(b["facts"]["bare_vision_last"]["enabled"], true, "unknown follows the policy of the capability: {v}");
        assert_eq!(b["models"].as_object().unwrap().len(), 1, "{v}");
        assert!(b["facts"]["vision_section_fatal"]["label"].as_str().unwrap().starts_with("GGUF route"), "{v}");
        assert!(b["facts"]["native_vision_missing_file_degrades"]["label"].as_str().unwrap().starts_with("native route"), "{v}");
        assert_eq!(b["facts"]["native_vision_missing_file_degrades"]["state"], "unknown", "{v}");
        assert_eq!(b["facts"]["native_vision_missing_file_degrades"]["enabled"], false, "{v}");
        assert_eq!(before, tree(&r), "`{word} caps` changed files on disk");
    }
    assert!(!lib.join("engines").join("strata").join("0.1.77-cuda13").join("plinth-caps.json").exists());
    assert!(!r.join("app-data").join("Plinth").exists(), "nothing under the app-data folder either");
}

#[test]
fn caps_says_what_it_does_in_words_and_the_text_form_writes_nothing() {
    let r = root("text");
    let (lib, model) = library(&r, "arch=qwen4exp_q4_lite images=0 mtp=0");
    let before = tree(&r);
    let o = plinth(&["engine", "caps", "--model", model.to_str().unwrap()], &lib, &r);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    assert!(o.stdout.contains("strata 0.1.77") && o.stdout.contains("native_vision"), "{}", o.stdout);
    assert!(o.stdout.contains("asked now, nothing written"), "{}", o.stdout);
    assert_eq!(before, tree(&r));
}

#[test]
fn a_build_that_does_not_answer_is_unknown_and_never_no() {
    let r = root("old");
    let (lib, model) = library(&r, "old");
    let o = plinth(&["engine", "caps", "--engine", "strata", "--model", model.to_str().unwrap(), "--json"], &lib, &r);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    let v = o.json();
    let f = &v["builds"][0]["facts"]["native_vision"];
    assert_eq!(f["state"], "unknown", "{v}");
    assert_eq!(f["enabled"], false, "pictures stay off while it is unknown: {v}");
    let m = v["builds"][0]["models"].as_object().unwrap().values().next().unwrap().clone();
    assert_eq!(m["asked"], false, "{m}");
    assert!(m["why"].is_string(), "{m}");
}

#[test]
fn a_named_engine_with_no_build_exits_3_and_all_engines_with_none_exits_0() {
    let r = root("none");
    let lib = r.join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    let o = plinth(&["engine", "caps", "--engine", "basalt", "--json"], &lib, &r);
    assert_eq!(o.code, 3, "{}\n{}", o.stdout, o.stderr);
    let o = plinth(&["engine", "caps", "--json"], &lib, &r);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    assert_eq!(o.json()["builds"].as_array().unwrap().len(), 0);
    let o = plinth(&["engine", "caps", "--no-such-flag"], &lib, &r);
    assert_eq!(o.code, 64, "{}\n{}", o.stdout, o.stderr);
}

#[test]
fn an_engine_that_says_its_features_gives_pictures_with_no_model_file_and_nothing_is_written() {
    let r = root("features");
    let (lib, _model) = library(&r, "old");
    let build = lib.join("engines").join("strata").join("0.1.77-cuda13");
    std::fs::write(build.join("fake_strata.features"), "features vision=1 mtp=1 loop=1 parallel=1 serve=1 dflash2=1 version=0.1.77\n").unwrap();
    let before = tree(&r);
    let o = plinth(&["engine", "caps", "--engine", "strata", "--json"], &lib, &r);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    let v = o.json();
    let b = &v["builds"][0];
    assert_eq!(b["facts"]["native_vision"]["state"], "yes", "{v}");
    assert_eq!(b["facts"]["native_vision"]["evidence"]["kind"], "engine_said", "{v}");
    assert_eq!(b["facts"]["native_vision"]["enabled"], true, "{v}");
    assert_eq!(b["facts"]["serve"]["state"], "yes", "{v}");
    assert_eq!(b["raw"]["dflash2"], "1", "the other words are kept as the engine said them: {v}");
    assert_eq!(b["models"].as_object().unwrap().len(), 0, "it is a fact of the build, not of a model: {v}");
    assert_eq!(before, tree(&r), "`engine caps` changed files on disk");
    assert!(!build.join("plinth-caps.json").exists());
}