//! What an agent or a script relies on: every command prints one JSON object with `"schema": 1` under
//! `--json`, a failure is one JSON object on stderr, the exit codes follow one table, and the only commands that read
//! stdin are `library remove`, which asks one yes/no question and refuses without a terminal, and `engine preview --stdin`,
//! which reads one bounded custom engine description on non-interactive input.
//!
//! Every test uses a private library folder under `target/tmp` (on the same drive as the repository) and
//! never starts a model, downloads or converts anything.

use std::io::Read;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    /// stdout as the one JSON object the command prints.
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {:?}\nstderr: {}", self.stdout, self.stderr))
    }

    /// stderr as the one JSON error object.
    fn error(&self) -> Value {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in a JSON object ({e}): {:?}", self.stderr));
        assert_eq!(v["schema"], 1, "{v}");
        assert!(v["error"]["code"].is_string(), "{v}");
        assert!(v["error"]["params"].is_object(), "{v}");
        assert!(v["error"]["message"].is_string(), "{v}");
        v
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("agent-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn command(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args);
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
        c.env_remove(k);
    }
    // never the real profile of whoever runs the tests: no settings file here, so no app library and the default port
    c.env("PLINTH_DATA_DIR", Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-app-data"));
    c
}

fn finish(c: &mut Command) -> Out {
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

fn plinth(args: &[&str]) -> Out {
    finish(&mut command(args))
}

/// `plinth <args> --json` with a library folder.
fn with_lib(lib: &Path, args: &[&str]) -> Out {
    let mut a: Vec<&str> = args.to_vec();
    a.push("--json");
    finish(command(&a).env("PLINTH_LIBRARY", lib))
}

fn jplinth(args: &[&str]) -> Out {
    let mut a: Vec<&str> = args.to_vec();
    a.push("--json");
    plinth(&a)
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn artifacts() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/validation/artifacts")
}

fn has_keys(v: &Value, keys: &[&str]) {
    for k in keys {
        assert!(v.get(*k).is_some(), "missing field {k:?} in {v}");
    }
}

// ------------------------------------------------------------------------------------------------ shapes

/// A sparse profile update keeps the fields it does not name when `--merge` is given, while plain
/// `save` keeps its documented replace semantics.
#[test]
fn profile_save_merge_keeps_unnamed_fields() {
    let d = scratch("profile-merge");
    let lib = d.join("lib");
    let dir = lib.join("models").join("o").join("m").join("main");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("m.gguf"), b"fixture").unwrap();
    let id = "o/m/main/m.gguf";

    let first = with_lib(&lib, &["models", "profile", "save", id, "Mixed", "--context", "2048", "--gpu-layers", "3", "--threads", "7", "--batch-size", "128", "--preset", "long_context"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let merged = with_lib(&lib, &["models", "profile", "save", id, "mixed", "--merge", "--context", "4096"]);
    assert_eq!(merged.code, 0, "{}", merged.stderr);
    let p = &merged.json()["profile"];
    assert_eq!(p["name"], "Mixed", "{p}");
    assert_eq!(p["context"], 4096, "{p}");
    assert_eq!(p["gpu_layers"], 3, "{p}");
    assert_eq!(p["tuning"]["threads"], 7, "{p}");
    assert_eq!(p["tuning"]["batch"], 128, "{p}");
    assert_eq!(p["preset"], "long_context", "{p}");

    let replaced = with_lib(&lib, &["models", "profile", "save", id, "Mixed", "--context", "8192"]);
    assert_eq!(replaced.code, 0, "{}", replaced.stderr);
    let p = &replaced.json()["profile"];
    assert_eq!(p["context"], 8192, "{p}");
    assert!(p.get("gpu_layers").is_none(), "{p}");
    assert!(p.get("tuning").is_none(), "{p}");
}

#[test]
fn hash_prints_files_with_size_and_sha256() {
    let d = scratch("hash");
    std::fs::write(d.join("a.txt"), "hello").unwrap();
    let o = jplinth(&["hash", s(&d.join("a.txt"))]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["schema"], 1);
    let f = &v["files"][0];
    has_keys(f, &["path", "bytes", "sha256", "seconds"]);
    assert_eq!(f["bytes"], 5);
    assert_eq!(f["sha256"], "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824");
}

/// `library remove`: without `--yes` and no terminal it shows the plan and refuses (exit 2); with `--yes` it removes
/// Plinth's record and leaves the user's folder alone. A model that is not there is exit 3.
#[test]
fn library_remove_needs_yes_and_then_removes_only_plinths_record() {
    let d = scratch("remove");
    let src = d.join("models").join("Remove-Q4_K_M");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("Remove-Q4_K_M.gguf"), vec![0u8; 128]).unwrap();
    let lib = d.join("lib");
    let o = with_lib(&lib, &["library", "import", s(&src)]);
    assert_eq!(o.code, 0, "{}", o.stderr);

    // no --yes and nothing can answer: the plan is the one object on stdout, the refusal is exit 2, nothing is removed
    let o = with_lib(&lib, &["library", "remove", "local/Remove-Q4_K_M@imported"]);
    assert_eq!(o.code, 2, "{}{}", o.stdout, o.stderr);
    let v = o.json();
    has_keys(&v, &["schema", "id", "manifest_id", "library_files", "sources", "frees_now_bytes", "frees_after_empty_bytes", "blocked"]);
    assert_eq!(v["id"], "local/Remove-Q4_K_M@imported", "{v}");
    assert!(v["blocked"].is_null(), "{v}");
    assert_eq!(v["sources"].as_array().map(Vec::len), Some(1), "{v}");
    assert!(lib.join("models/local/Remove-Q4_K_M/imported/plinth.manifest.json").is_file(), "nothing was removed");

    let o = with_lib(&lib, &["library", "remove", "local/nope@imported", "--yes"]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    assert_eq!(o.error()["error"]["code"], "model_not_found");

    // with --yes: Plinth's record goes, the user's file stays, and the app's saved current model is cleared
    let profile = d.join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(
        profile.join("desktop-ui.json"),
        serde_json::json!({ "theme": "dark", "current_model": { "repo": "local/Remove-Q4_K_M", "file": "Remove-Q4_K_M.gguf" } }).to_string(),
    )
    .unwrap();
    let o = finish(command(&["library", "remove", "local/Remove-Q4_K_M@imported", "--yes", "--json"]).env("PLINTH_LIBRARY", &lib).env("PLINTH_DATA_DIR", &profile));
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["removed"], true, "{v}");
    assert_eq!(v["recycled"].as_array().map(Vec::len), Some(0), "no source deletion was asked for: {v}");
    assert_eq!(v["cleared"], serde_json::json!(["current_model"]), "{v}");
    assert!(!lib.join("models/local/Remove-Q4_K_M").exists(), "the model folder is gone");
    assert!(src.join("Remove-Q4_K_M.gguf").is_file(), "the user's file is untouched");
    let ui: Value = serde_json::from_slice(&std::fs::read(profile.join("desktop-ui.json")).unwrap()).unwrap();
    assert!(ui.get("current_model").is_none(), "{ui}");
    assert_eq!(ui["theme"], "dark", "{ui}");
}

#[test]
fn cas_import_list_verify_gc_materialize() {
    let d = scratch("cas");
    let root = d.join("cas");
    std::fs::write(d.join("a.txt"), "hello").unwrap();
    let r = s(&root);
    let o = jplinth(&["cas", "--root", r, "import", s(&d.join("a.txt"))]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["failed"], 0);
    has_keys(&v["files"][0], &["path", "sha256", "bytes", "status"]);
    let hash = v["files"][0]["sha256"].as_str().unwrap().to_string();

    let v = jplinth(&["cas", "--root", r, "list"]).json();
    has_keys(&v, &["schema", "count", "apparent_bytes", "blobs"]);
    assert_eq!(v["count"], 1);
    has_keys(&v["blobs"][0], &["hash", "size", "storage", "manifests"]);

    let v = jplinth(&["cas", "--root", r, "verify"]).json();
    has_keys(&v, &["schema", "ok", "checked", "problems", "bytes"]);
    assert_eq!(v["ok"], true);

    let v = jplinth(&["cas", "--root", r, "gc"]).json();
    has_keys(&v, &["schema", "dry_run", "deleted", "count", "bytes", "items"]);
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["deleted"], false);

    let dest = d.join("out.txt");
    let o = jplinth(&["cas", "--root", r, "materialize", &hash, s(&dest)]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["schema"], 1);
    assert_eq!(std::fs::read_to_string(&dest).unwrap(), "hello");

    // a blob that is not there: exit 3, error object with the core code
    let o = jplinth(&["cas", "--root", r, "materialize", &"0".repeat(64), s(&d.join("nope.txt"))]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    assert_eq!(o.error()["error"]["code"], "blob_missing");
}

#[test]
fn a_corrupt_blob_is_exit_2() {
    let d = scratch("corrupt");
    let root = d.join("cas");
    std::fs::write(d.join("a.txt"), "hello").unwrap();
    let o = jplinth(&["cas", "--root", s(&root), "import", s(&d.join("a.txt"))]);
    let hash = o.json()["files"][0]["sha256"].as_str().unwrap().to_string();
    let blob = root.join("sha256").join(&hash[..2]).join(&hash);
    // the blob is a hardlink of the source: change the source and the blob changes with it
    std::fs::write(d.join("a.txt"), "hi").unwrap();
    assert!(blob.exists());
    let o = jplinth(&["cas", "--root", s(&root), "materialize", &hash, s(&d.join("b.txt"))]);
    assert_eq!(o.code, 2, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.error()["error"]["code"], "corrupt_blob");
}

#[test]
fn manifest_check_plan_register() {
    let d = scratch("manifest");
    let m = artifacts().join("qwen4-35b-a3b__abliterated__strata-compact.manifest.json");
    let v = jplinth(&["manifest", "check", s(&m)]).json();
    has_keys(&v, &["schema", "ok", "id", "family", "files"]);
    assert_eq!(v["ok"], true);
    let v = jplinth(&["manifest", "plan", s(&m), "--root", s(&d.join("cas"))]).json();
    has_keys(&v, &["schema", "id", "name", "bytes_total", "bytes_to_fetch", "bytes_saved", "present", "to_fetch"]);
    assert!(v["to_fetch"].as_array().unwrap().len() > 1);
    // registering needs the blobs in the store: nothing is downloaded, so this is "missing"
    let o = jplinth(&["manifest", "register", s(&m), "--root", s(&d.join("cas"))]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    assert_eq!(o.error()["error"]["code"], "blob_missing");
}

#[test]
fn stamp_write_and_check_use_exit_0_2_3() {
    let d = scratch("stamp");
    let inputs = artifacts().join("basalt.inputs.json");
    let changed = artifacts().join("basalt.shard1-changed.inputs.json");
    let dir = d.join("pack");
    let o = jplinth(&["stamp", "check", "--inputs", s(&inputs), "--dir", s(&dir)]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    let v = o.json();
    has_keys(&v, &["schema", "status", "usable", "fingerprint", "changes", "dir"]);
    assert_eq!(v["status"], "missing");

    let o = jplinth(&["stamp", "write", "--inputs", s(&inputs), "--dir", s(&dir)]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["schema"], 1);

    let o = jplinth(&["stamp", "check", "--inputs", s(&inputs), "--dir", s(&dir)]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["status"], "fresh");
    assert_eq!(v["usable"], true);

    let o = jplinth(&["stamp", "check", "--inputs", s(&changed), "--dir", s(&dir)]);
    assert_eq!(o.code, 2, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["status"], "stale");
    assert!(!v["changes"].as_array().unwrap().is_empty());
}

#[test]
fn hw_and_net_print_one_object_with_a_schema() {
    let v = jplinth(&["hw"]).json();
    has_keys(&v, &["schema", "os", "cpu", "memory", "gpus", "volumes", "notes", "summary", "probe_ms", "cuda_driver_version"]);
    assert_eq!(v["schema"], 1);
    let v = jplinth(&["net"]).json();
    has_keys(&v, &["schema", "addresses", "urls", "firewall"]);
}

#[test]
fn engine_list_models_list_bench_results_autoload() {
    let d = scratch("lib");
    let v = with_lib(&d, &["engine", "list"]).json();
    has_keys(&v, &["schema", "engines", "hardware"]);
    assert!(v["engines"].as_array().unwrap().iter().any(|e| e["id"] == "llama_cpp"));
    has_keys(&v["engines"][0], &["id", "installed", "found", "presets"]);

    let v = with_lib(&d, &["models", "list"]).json();
    assert_eq!(v["schema"], 1);
    assert!(v["models"].is_array());

    let v = with_lib(&d, &["bench", "results"]).json();
    assert_eq!(v["schema"], 1);
    assert!(v["results"].is_array());

    let v = with_lib(&d, &["autoload", "show"]).json();
    has_keys(&v, &["schema", "timeout_secs", "idle_unload_minutes", "allow_remote", "switch_on_request"]);
    let o = with_lib(&d, &["autoload", "set", "--timeout-secs", "90"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["timeout_secs"], 90);
    assert_eq!(with_lib(&d, &["autoload", "show"]).json()["timeout_secs"], 90);
}

#[test]
fn a_model_imported_from_another_volume_is_listed() {
    // The weight file never moved into the library: `plinth.import.json` in the model folder names where it is. `plinth models
    // list` reads that folder like the app does, so the model is listed here as well.
    let d = scratch("in-place");
    let lib = d.join("lib");
    let source = d.join("elsewhere").join("keep-Q4_K_M.gguf");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, vec![0u8; 700]).unwrap();
    let folder = lib.join("models").join("local").join("keep").join("imported");
    std::fs::create_dir_all(&folder).unwrap();
    let sidecar = serde_json::json!({
        "schema": 1, "source_folder": source.parent().unwrap(), "imported_unix": 0,
        "referenced": [{ "path": "keep-Q4_K_M.gguf", "absolute": source, "size": 700, "sha256": "0".repeat(64) }],
    });
    std::fs::write(folder.join("plinth.import.json"), serde_json::to_vec_pretty(&sidecar).unwrap()).unwrap();

    let v = with_lib(&lib, &["models", "list"]).json();
    let rows: Vec<(String, u64)> = v["models"].as_array().unwrap().iter().map(|m| (m["id"].as_str().unwrap().to_string(), m["size_bytes"].as_u64().unwrap())).collect();
    assert_eq!(rows, [("local/keep/imported/keep-Q4_K_M.gguf".to_string(), 700)], "{v}");
    assert_eq!(v["models"][0]["name"], "keep-Q4_K_M");

    // a source the user moved away is not a model any more
    std::fs::remove_file(&source).unwrap();
    assert!(with_lib(&lib, &["models", "list"]).json()["models"].as_array().unwrap().is_empty());
}

#[test]
fn models_commands_on_an_unknown_model_are_exit_3() {
    let d = scratch("nomodel");
    for args in [
        vec!["models", "fit", "no/such/rev/x.gguf"],
        vec!["models", "profile", "list", "no/such/rev/x.gguf"],
        vec!["models", "auto-load", "no/such/rev/x.gguf", "allow"],
    ] {
        let o = with_lib(&d, &args);
        assert_eq!(o.code, 3, "{args:?}: {}", o.stderr);
        assert_eq!(o.error()["error"]["code"], "model_not_found");
    }
}

#[test]
fn metrics_history_without_history_is_exit_3_and_live_prints_samples() {
    let d = scratch("metrics");
    let o = with_lib(&d, &["metrics", "history"]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    o.error();
    let o = with_lib(&d, &["metrics", "live", "--count", "1", "--gpu", "off"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let line = o.stdout.lines().next().expect("one sample");
    let v: Value = serde_json::from_str(line).unwrap();
    has_keys(&v, &["schema", "ram", "model", "plinth_process"]);
    assert_eq!(v["schema"], 1);
    let o = with_lib(&d, &["metrics", "live", "--count", "1", "--gpu", "bogus"]);
    assert_eq!(o.code, 64, "{}", o.stderr);
}

#[test]
fn library_import_of_a_missing_folder_is_exit_3() {
    let d = scratch("import");
    let o = with_lib(&d.join("lib"), &["library", "import", s(&d.join("nothing-here"))]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    assert_eq!(o.error()["error"]["code"], "io_error");
}

/// A parent folder is listed as the models it holds (issue #39), and only the chosen ones are imported, each as its
/// own manifest `local/<folder name>`. Nothing is imported before a choice is made.
#[test]
fn library_import_lists_the_models_of_a_parent_folder_and_imports_only_the_chosen_ones() {
    let d = scratch("import-many");
    let root = d.join("models");
    for (p, n) in [("A/a-Q4_K_M.gguf", 100usize), ("A/tokenizer.json", 2), ("B/b-Q4_K_M.gguf", 200)] {
        let f = root.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![0u8; n]).unwrap();
    }
    let lib = d.join("lib");

    // No flag and more than one model: the list, nothing imported, exit 0.
    let o = with_lib(&lib, &["library", "import", s(&root)]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    has_keys(&v, &["schema", "folder", "candidates", "imported"]);
    let ids: Vec<&str> = v["candidates"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["local/A", "local/B"], "{v}");
    has_keys(&v["candidates"][0], &["id", "rel", "folder", "format", "family", "file_count", "bytes"]);
    assert_eq!(v["candidates"][0]["file_count"], 2, "the tokenizer stays with its weights: {v}");
    assert_eq!(v["candidates"][0]["family"], "Q4_K_M", "{v}");
    assert_eq!(v["imported"].as_array().map(Vec::len), Some(0), "nothing is imported without a choice: {v}");
    assert!(!lib.join("models").read_dir().is_ok_and(|mut d| d.next().is_some()), "the library holds no model yet");

    // One model picked by name.
    let o = with_lib(&lib, &["library", "import", s(&root), "--only", "B"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    let imported: Vec<&str> = v["imported"].as_array().unwrap().iter().map(|r| r["manifest_id"].as_str().unwrap()).collect();
    assert_eq!(imported, ["local/B"], "{v}");
    assert!(lib.join("models/local/B/imported/plinth.manifest.json").is_file(), "the manifest is there");
    assert!(!lib.join("models/local/A").exists(), "the model that was not picked is not imported");

    // The rest with --all (already imported files are found again, not copied).
    let o = with_lib(&lib, &["library", "import", s(&root), "--all"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert!(lib.join("models/local/A/imported/plinth.manifest.json").is_file());
    assert!(lib.join("models/local/B/imported/plinth.manifest.json").is_file());

    // --all with --only, and a name that matches nothing, are usage errors.
    let o = with_lib(&lib, &["library", "import", s(&root), "--all", "--only", "A"]);
    assert_eq!(o.code, 64, "{}", o.stderr);
    let o = with_lib(&lib, &["library", "import", s(&root), "--only", "nope"]);
    assert_eq!(o.code, 64, "{}", o.stderr);
}

/// The reported layout of issue #71: a `models` collection whose children are model folders, one holding a native
/// `.basalt` pack one level down. The folder is listed as its models (never one entry called `Models`), the
/// one-shot import without a choice imports nothing, and importing every one gives each model its own manifest
/// with only its own files.
#[test]
fn library_import_of_a_models_collection_lists_each_model_and_imports_them_separately() {
    let d = scratch("import-collection");
    let root = d.join("models");
    for (p, n) in [
        ("Qwen4-35B-A3B-abliterated-Basalt/Qwen4-35B-A3B-Q4_K_M.gguf", 100usize),
        ("Qwen4-35B-A3B-abliterated-Basalt/tokenizer.json", 2),
        ("Qwen4-35B-A3B-abliterated-Basalt/NVFP4/Qwen4-35B-A3B-abliterated-NVFP4.basalt", 500),
        ("Llama-3.2-3B-Q8_0/llama-3.2-3b-q8_0.gguf", 200),
    ] {
        let f = root.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, vec![0u8; n]).unwrap();
    }
    let lib = d.join("lib");

    let o = with_lib(&lib, &["library", "import", s(&root)]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    let ids: Vec<&str> = v["candidates"].as_array().unwrap().iter().map(|c| c["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["local/Llama-3.2-3B-Q8_0", "local/Qwen4-35B-A3B-abliterated-Basalt", "local/NVFP4"], "{v}");
    assert_eq!(v["imported"].as_array().map(Vec::len), Some(0), "nothing is imported without a choice: {v}");

    let o = with_lib(&lib, &["library", "import", s(&root), "--all"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    let mut imported: Vec<&str> = v["imported"].as_array().unwrap().iter().map(|r| r["manifest_id"].as_str().unwrap()).collect();
    imported.sort();
    assert_eq!(imported, ["local/Llama-3.2-3B-Q8_0", "local/NVFP4", "local/Qwen4-35B-A3B-abliterated-Basalt"], "{v}");
    for id in ["Llama-3.2-3B-Q8_0", "NVFP4", "Qwen4-35B-A3B-abliterated-Basalt"] {
        assert!(lib.join(format!("models/local/{id}/imported/plinth.manifest.json")).is_file(), "{id} has its own manifest");
    }
    assert!(!lib.join("models/local/Models").exists(), "the collection did not collapse into one entry");
    // The GGUF model's manifest holds only its own files: the pack one level down is the next model, not its file.
    let manifest: Value = serde_json::from_slice(&std::fs::read(lib.join("models/local/Qwen4-35B-A3B-abliterated-Basalt/imported/plinth.manifest.json")).unwrap()).unwrap();
    let paths: Vec<&str> = manifest["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Qwen4-35B-A3B-Q4_K_M.gguf", "tokenizer.json"], "{manifest}");
    let pack: Value = serde_json::from_slice(&std::fs::read(lib.join("models/local/NVFP4/imported/plinth.manifest.json")).unwrap()).unwrap();
    let paths: Vec<&str> = pack["files"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["Qwen4-35B-A3B-abliterated-NVFP4.basalt"], "{pack}");
}

/// A folder that holds weights itself is one model and keeps its manifest id, as it always was.
#[test]
fn library_import_of_one_model_folder_keeps_its_id() {
    let d = scratch("import-one");
    let root = d.join("Qwen3-8B-Q4_K_M");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("Qwen3-8B-Q4_K_M.gguf"), vec![0u8; 64]).unwrap();
    let lib = d.join("lib");
    let o = with_lib(&lib, &["library", "import", s(&root)]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["manifest_id"], "local/Qwen3-8B-Q4_K_M", "{v}");
    assert!(lib.join("models/local/Qwen3-8B-Q4_K_M/imported/plinth.manifest.json").is_file());
}

#[test]
fn download_to_an_endpoint_that_does_not_answer_is_an_error_object() {
    let d = scratch("download");
    let o = jplinth(&["download", "owner/repo", "a.gguf", "--library", s(&d.join("lib")), "--endpoint", "http://127.0.0.1:1", "--dry-run"]);
    assert_eq!(o.code, 1, "{}{}", o.stdout, o.stderr);
    o.error();
    assert!(o.stdout.trim().is_empty(), "nothing on stdout on failure: {:?}", o.stdout);
    // a dry run creates nothing
    assert!(!d.join("lib").exists());
}

#[test]
fn status_and_stop_with_nothing_running_are_exit_3() {
    let url = format!("http://127.0.0.1:{}", free_port());
    let o = jplinth(&["status", "--url", &url]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    let v = o.json();
    has_keys(&v, &["schema", "running", "url"]);
    assert_eq!(v["running"], false);
    let o = jplinth(&["stop", "--url", &url]);
    assert_eq!(o.code, 3, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["stopped"], false);
    assert_eq!(v["running"], false);
}

#[test]
fn status_and_stop_stay_on_this_pc() {
    let o = jplinth(&["status", "--url", "http://192.0.2.1:17870"]);
    assert_eq!(o.code, 64, "{}", o.stderr);
    assert_eq!(o.error()["error"]["code"], "invalid_request");
    let o = jplinth(&["stop", "--url", "http://example.com"]);
    assert_eq!(o.code, 64, "{}", o.stderr);
}

/// An address that carries a password, a path or a query is refused, and the refusal never repeats it.
#[test]
fn a_local_url_with_user_info_path_or_query_is_refused_without_echoing_it() {
    for bad in [
        "http://user:hunter2@127.0.0.1:17870",
        "http://127.0.0.1:17870/secretpath-hunter2",
        "http://127.0.0.1:17870/?token=hunter2",
        "http://127.0.0.1:17870/#hunter2",
        "https://127.0.0.1:17870",
        "http://hunter2.test:17870",
        "hunter2",
    ] {
        for cmd in [vec!["status", "--url", bad], vec!["stop", "--url", bad], vec!["bench", "run", "--url", bad]] {
            let o = jplinth(&cmd);
            assert_eq!(o.code, 64, "{cmd:?}: {}{}", o.stdout, o.stderr);
            assert_eq!(o.error()["error"]["code"], "invalid_request");
            let all = format!("{}{}", o.stdout, o.stderr);
            assert!(!all.contains("hunter2") && !all.contains("secretpath"), "{cmd:?} repeats the input: {all}");
        }
    }
}

/// A gateway stand-in on `port`: answers GET /plinth/v1/status like the desktop app's gateway (a running model) and
/// POST /plinth/v1/shutdown with 501, which is what a gateway without an "end the program" hook says.
fn fake_desktop_gateway(port: u16) -> std::thread::JoinHandle<()> {
    use std::io::Write;
    let l = TcpListener::bind(("127.0.0.1", port)).unwrap();
    // the app's gateway knows the user's token, so it can answer the challenge `plinth stop` starts with
    let token = fixture_token();
    let challenges = plinth_runtime::local_peer::Challenges::default();
    std::thread::spawn(move || {
        for _ in 0..4 {
            let Ok((mut c, _)) = l.accept() else { return };
            let mut buf = [0u8; 2048];
            let n = c.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let (code, body) = if req.starts_with("GET /plinth/v1/status") {
                ("200 OK", r#"{"uptime_secs":5,"pid":4242,"listen":"127.0.0.1:0","model":{"state":"running","alias":"fake","engine":"llama_cpp","pid":1,"requests_in_flight":0,"requests_total":0}}"#.to_string())
            } else if let Some(rest) = req.strip_prefix("GET /plinth/v1/auth/challenge?c=") {
                let nonce = rest.split_whitespace().next().unwrap_or("");
                let i = challenges.issue(&fixture_token(), nonce, Instant::now()).expect("a valid client nonce");
                ("200 OK", serde_json::json!({"server_nonce": i.server_nonce, "server_proof": i.server_proof, "expires_in": 30}).to_string())
            } else if req.starts_with("POST /plinth/v1/shutdown") {
                assert!(req.to_ascii_lowercase().contains("x-plinth-local-proof:"), "the request carries a proof: {req}");
                assert!(!req.contains(token.expose()), "the token itself is never sent");
                ("501 Not Implemented", r#"{"error":{"code":"unavailable","message":"stopping the program is not available here"}}"#.to_string())
            } else {
                ("404 Not Found", "{}".to_string())
            };
            let _ = write!(c, "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        }
    })
}

/// The token of the throw-away profile the tests run in (`PLINTH_DATA_DIR` set: Credential Manager prefix `Plinth-fixture`),
/// created when there is none, like the app or `plinth serve` would on their first start.
fn fixture_token() -> plinth_runtime::local_token::LocalToken {
    plinth_runtime::local_token::load_or_create(&plinth_runtime::secrets::CredentialStore::new("Plinth-fixture")).unwrap()
}

/// A listener on a free port that records every request head and body it gets and answers each with `answer(head)`, a complete
/// HTTP response. It stands for whatever else may listen on the gateway's port.
fn capture_listener(answer: impl Fn(&str) -> String + Send + 'static) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::Write;
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
    let s2 = seen.clone();
    std::thread::spawn(move || {
        while let Ok((mut c, _)) = l.accept() {
            c.set_read_timeout(Some(Duration::from_secs(2))).ok();
            let mut buf = [0u8; 8192];
            let n = c.read(&mut buf).unwrap_or(0);
            if n == 0 {
                continue;
            }
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            s2.lock().unwrap().push(req.clone());
            let _ = c.write_all(answer(&req).as_bytes());
        }
    });
    (port, seen)
}

fn json_reply(status: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
}

/// Something else listens on the gateway's port. It answers the challenge with a proof it cannot have (it does not know the
/// token). The command line must send it nothing but the challenge, no token, no key, and say what is wrong.
#[test]
fn a_listener_that_cannot_prove_it_knows_the_token_gets_the_challenge_and_nothing_else() {
    let token = fixture_token();
    let nonce = |b: u8| plinth_runtime::settings::base64url(&[b; 32]);
    let wrong = json_reply("200 OK", &serde_json::json!({"server_nonce": nonce(1), "server_proof": nonce(2), "expires_in": 30}).to_string());
    for cmd in [vec!["status"], vec!["stop"], vec!["stop", "--model-only"], vec!["bench", "run"]] {
        let wrong = wrong.clone();
        let (port, seen) = capture_listener(move |_| wrong.clone());
        let url = format!("http://127.0.0.1:{port}");
        let mut args = cmd.clone();
        args.extend(["--url", &url, "--key", "hunter2-management-key", "--json"]);
        let o = finish(command(&args).env("PLINTH_DATA_DIR", scratch("peer-data")));
        assert_ne!(o.code, 0, "{cmd:?}: {}{}", o.stdout, o.stderr);
        let e = o.error();
        assert_eq!(e["error"]["code"], "local_peer_unverified", "{cmd:?}: {e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("Something else is listening"), "{e}");
        std::thread::sleep(Duration::from_millis(300));
        let seen = seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1, "{cmd:?}: only the challenge reaches it: {seen:?}");
        assert!(seen[0].starts_with("GET /plinth/v1/auth/challenge?c="), "{}", seen[0]);
        let all = seen.join("\n").to_ascii_lowercase();
        for secret in [token.expose().to_ascii_lowercase(), "hunter2".into(), "authorization".into(), "x-plinth-local".into()] {
            assert!(!all.contains(&secret), "{cmd:?}: {secret} reached the listener: {all}");
        }
        let shown = format!("{}{}", o.stdout, o.stderr);
        assert!(!shown.contains(token.expose()) && !shown.contains("hunter2"), "{shown}");
    }
}

/// A listener that redirects to another port: nothing follows, so the other port hears nothing, and nothing secret is sent.
#[test]
fn a_redirect_from_the_management_address_is_not_followed() {
    let token = fixture_token();
    let (target, target_seen) = capture_listener(|_| json_reply("200 OK", "{}"));
    for status in ["301 Moved Permanently", "302 Found", "307 Temporary Redirect", "308 Permanent Redirect"] {
        let to = format!("http://127.0.0.1:{target}/plinth/v1/status");
        let (port, seen) = capture_listener(move |_| format!("HTTP/1.1 {status}\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"));
        let url = format!("http://127.0.0.1:{port}");
        for cmd in [vec!["status"], vec!["stop"], vec!["bench", "run"]] {
            let mut args = cmd.clone();
            args.extend(["--url", &url, "--key", "hunter2-management-key", "--json"]);
            let o = finish(command(&args).env("PLINTH_DATA_DIR", scratch("redirect-data")));
            assert_ne!(o.code, 0, "{status} {cmd:?}: {}{}", o.stdout, o.stderr);
            let shown = format!("{}{}", o.stdout, o.stderr);
            assert!(!shown.contains(token.expose()) && !shown.contains("hunter2"), "{shown}");
        }
        std::thread::sleep(Duration::from_millis(300));
        // `status --key` is a plain read: it carries the management key to the address it was told to use, and only there
        let all = seen.lock().unwrap().join("\n").to_ascii_lowercase();
        assert!(!all.contains(&token.expose().to_ascii_lowercase()) && !all.contains("x-plinth-local"), "{all}");
    }
    assert!(target_seen.lock().unwrap().is_empty(), "the redirect target got a request: {:?}", target_seen.lock().unwrap());
}

#[test]
fn status_and_stop_follow_the_port_in_the_shared_settings_and_see_the_desktop_gateway() {
    let data = scratch("shared-data");
    let port = free_port();
    // the file the desktop app writes (the same data folder, PLINTH_DATA_DIR standing in for %APPDATA%\Plinth)
    std::fs::write(data.join("settings.json"), format!(r#"{{"schema":1,"gateway_port":{port}}}"#)).unwrap();
    let server = fake_desktop_gateway(port);
    let o = finish(command(&["status", "--json"]).env("PLINTH_DATA_DIR", &data));
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["running"], true, "{v}");
    assert_eq!(v["url"], format!("http://127.0.0.1:{port}"));
    assert_eq!(v["model"]["state"], "running");
    // `plinth stop` does not close the desktop app: it says so and points at --model-only
    let o = finish(command(&["stop", "--json"]).env("PLINTH_DATA_DIR", &data));
    assert_ne!(o.code, 0, "{}", o.stdout);
    let e = o.error();
    assert!(e["error"]["message"].as_str().unwrap().contains("desktop app") && e["error"]["message"].as_str().unwrap().contains("--model-only"), "{e}");
    // without a settings file the default port is the one asked, so a closed port answers "nothing running"
    let empty = scratch("empty-data");
    let o = finish(command(&["status", "--json"]).env("PLINTH_DATA_DIR", &empty));
    assert!(o.code == 3 || o.code == 0, "{}", o.stderr); // 3 unless something listens on 17870 on this PC
    assert!(o.json()["url"].as_str().unwrap().ends_with(":17870"), "{}", o.stdout);
    drop(server);
}

fn app_settings(data: &Path, lib: Option<&Path>, port: Option<u16>) {
    let mut o = serde_json::json!({ "schema": 1 });
    if let Some(l) = lib {
        o["active_library"] = serde_json::json!(l.to_str().unwrap());
    }
    if let Some(p) = port {
        o["gateway_port"] = serde_json::json!(p);
    }
    std::fs::write(data.join("settings.json"), o.to_string()).unwrap();
}

#[test]
fn with_no_flags_the_cli_uses_the_apps_library_and_says_which() {
    let data = scratch("lib-data");
    let app_lib = scratch("app-lib");
    let other = scratch("other-lib");
    let show = |env_lib: Option<&Path>, flag: Option<&Path>| {
        let mut args = vec!["autoload", "show", "--json"];
        if let Some(f) = flag {
            args.push("--library");
            args.push(s(f));
        }
        let mut c = command(&args);
        c.env("PLINTH_DATA_DIR", &data);
        if let Some(e) = env_lib {
            c.env("PLINTH_LIBRARY", e);
        }
        finish(&mut c)
    };
    // the app has not picked a library: a usage error that names where it looks
    let o = show(None, None);
    assert_eq!(o.code, 64, "{}", o.stdout);
    let e = o.error();
    let m = e["error"]["message"].as_str().unwrap();
    assert!(m.contains("no library folder") && m.contains("active_library") && m.contains("PLINTH_LIBRARY"), "{e}");
    // the app picked one: no flag needed, and the result says it
    app_settings(&data, Some(&app_lib), None);
    let o = show(None, None);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["library_used"]["source"], "settings", "{v}");
    assert_eq!(v["library_used"]["path"], app_lib.to_str().unwrap(), "{v}");
    // PLINTH_LIBRARY and --library both win over the app's library
    let v = show(Some(&other), None).json();
    assert_eq!((v["library_used"]["source"].as_str(), v["library_used"]["path"].as_str()), (Some("env"), other.to_str()), "{v}");
    let v = show(Some(&app_lib), Some(&other)).json();
    assert_eq!((v["library_used"]["source"].as_str(), v["library_used"]["path"].as_str()), (Some("flag"), other.to_str()), "{v}");
    // the library commands that took a required --library work the same way
    let o = finish(command(&["library", "import", s(&scratch("nothing-to-import")), "--json"]).env("PLINTH_DATA_DIR", &data));
    assert_ne!(o.code, 64, "the library must not be reported missing: {}{}", o.stdout, o.stderr);
}

/// One plain HTTP request to `127.0.0.1:<port>`, the way any other program on this PC could send it. The status code and the
/// body. `header` is one extra header line (name, value).
fn raw_request(port: u16, method: &str, target: &str, header: Option<(&str, &str)>, body: &str) -> (u16, String) {
    use std::io::Write;
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let extra = header.map(|(n, v)| format!("{n}: {v}\r\n")).unwrap_or_default();
    write!(s, "{method} {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{extra}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    let status = buf.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    (status, buf.split_once("\r\n\r\n").map(|(_, b)| b.to_string()).unwrap_or_default())
}

fn raw_post(port: u16, path: &str, header: Option<(&str, &str)>) -> u16 {
    raw_request(port, "POST", path, header, "{}").0
}

/// What the user's own program does: ask for a challenge, check the gateway's proof, send the request with its proof.
fn proven_post(port: u16, path: &str, token: &plinth_runtime::local_token::LocalToken) -> u16 {
    use plinth_runtime::local_peer::{base64url_decode, client_proof, server_proof};
    let cn = [9u8; 32];
    let (st, body) = raw_request(port, "GET", &format!("/plinth/v1/auth/challenge?c={}", plinth_runtime::settings::base64url(&cn)), None, "");
    assert_eq!(st, 200, "{body}");
    assert!(!body.contains(token.expose()), "the challenge shows the token");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    let sn: [u8; 32] = base64url_decode(v["server_nonce"].as_str().unwrap()).unwrap().try_into().unwrap();
    assert_eq!(base64url_decode(v["server_proof"].as_str().unwrap()).unwrap(), server_proof(token, &cn, &sn), "the gateway proves it knows the token");
    let proof = format!("{}.{}", plinth_runtime::settings::base64url(&sn), plinth_runtime::settings::base64url(&client_proof(token, &sn, &cn, "POST", path, b"{}")));
    raw_post(port, path, Some(("x-plinth-local-proof", &proof)))
}

/// Reads stdout lines until the `ready` event.
fn ready_event(child: &mut std::process::Child) -> serde_json::Value {
    use std::io::{BufRead, BufReader};
    let out = child.stdout.take().unwrap();
    let t = Instant::now();
    for line in BufReader::new(out).lines() {
        let line = line.unwrap();
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) {
            if v["event"] == "ready" {
                return v;
            }
        }
        assert!(t.elapsed() < Duration::from_secs(60), "no ready event");
    }
    panic!("the command ended without a ready event");
}

#[test]
fn serve_with_no_flags_listens_on_the_apps_port_and_uses_its_library() {
    let data = scratch("serve-data");
    let app_lib = scratch("serve-app-lib");
    let port = free_port();
    app_settings(&data, Some(&app_lib), Some(port));
    let mut c = command(&["serve", "--json"]);
    c.env("PLINTH_DATA_DIR", &data).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().expect("start plinth serve");
    let ready = ready_event(&mut child);
    assert_eq!(ready["port"], port, "{ready}");
    assert_eq!(ready["url"], format!("http://127.0.0.1:{port}"), "{ready}");
    assert_eq!(ready["library_used"]["source"], "settings", "{ready}");
    assert_eq!(ready["library_used"]["path"], app_lib.to_str().unwrap(), "{ready}");
    // another program on this PC (no token) cannot change anything through the management API; the user's own CLI can
    let token = plinth_runtime::local_token::read(&plinth_runtime::secrets::CredentialStore::new("Plinth-fixture")).unwrap().expect("serve created the local management token").expose().to_string();
    assert!(!ready.to_string().contains(&token), "the ready event must not print the token");
    assert_eq!(raw_post(port, "/plinth/v1/autoload", None), 401);
    assert_eq!(raw_post(port, "/plinth/v1/shutdown", None), 401);
    assert_eq!(raw_post(port, "/plinth/v1/stop", Some(("x-plinth-local-proof", "not-a-proof"))), 401);
    assert_eq!(raw_post(port, "/plinth/v1/stop", Some(("x-plinth-local-token", &token))), 401, "the token itself is no longer accepted");
    assert_eq!(proven_post(port, "/plinth/v1/autoload", &plinth_runtime::local_token::LocalToken::parse(&token).unwrap()), 200);
    // `plinth status` with no flags finds it on that port, then `plinth stop` ends it
    let o = finish(command(&["status", "--json"]).env("PLINTH_DATA_DIR", &data));
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["running"], true);
    assert!(!o.stdout.contains(&token) && !o.stderr.contains(&token), "status must not print the token");
    let o = finish(command(&["stop", "--json"]).env("PLINTH_DATA_DIR", &data));
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert!(!o.stdout.contains(&token) && !o.stderr.contains(&token), "stop must not print the token");
    let t = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(t.elapsed() < Duration::from_secs(30), "serve did not end after `plinth stop`");
        std::thread::sleep(Duration::from_millis(100));
    }
    // --listen still wins over the app's port
    let other = free_port();
    let mut c = command(&["serve", "--json", "--listen", &format!("127.0.0.1:{other}")]);
    c.env("PLINTH_DATA_DIR", &data).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().expect("start plinth serve");
    let ready = ready_event(&mut child);
    assert_eq!(ready["port"], other, "{ready}");
    let o = finish(command(&["stop", "--json", "--url", &format!("http://127.0.0.1:{other}")]).env("PLINTH_DATA_DIR", &data));
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let _ = child.wait();
}

/// A relay between the command line and a gateway that records what the command line sent: the stand-in for a program that
/// passes the challenge through and reads the rest.
fn recording_relay(to: u16) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
    use std::io::Write;
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let seen: std::sync::Arc<std::sync::Mutex<Vec<u8>>> = Default::default();
    let s2 = seen.clone();
    std::thread::spawn(move || {
        while let Ok((mut client, _)) = l.accept() {
            let Ok(mut server) = std::net::TcpStream::connect(("127.0.0.1", to)) else { continue };
            let (mut c2, mut s_down) = (client.try_clone().unwrap(), server.try_clone().unwrap());
            let s3 = s2.clone();
            std::thread::spawn(move || {
                let mut b = [0u8; 4096];
                while let Ok(n) = client.read(&mut b) {
                    if n == 0 || server.write_all(&b[..n]).is_err() {
                        break;
                    }
                    s3.lock().unwrap().extend_from_slice(&b[..n]);
                }
                let _ = server.shutdown(std::net::Shutdown::Both);
            });
            std::thread::spawn(move || {
                let mut b = [0u8; 4096];
                while let Ok(n) = s_down.read(&mut b) {
                    if n == 0 || c2.write_all(&b[..n]).is_err() {
                        break;
                    }
                }
                let _ = c2.shutdown(std::net::Shutdown::Both);
            });
        }
    });
    (port, seen)
}

/// `--key` is accepted and never sent: through a relay, `status`, `bench run` and `stop` work against a real gateway and the
/// relay sees neither the key nor the token, only proofs.
#[test]
fn no_key_and_no_token_goes_to_a_local_gateway_through_a_relay() {
    let data = scratch("relay-data");
    let port = free_port();
    app_settings(&data, Some(&scratch("relay-lib")), Some(port));
    let mut c = command(&["serve", "--json"]);
    c.env("PLINTH_DATA_DIR", &data).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().expect("start plinth serve");
    ready_event(&mut child);
    let token = fixture_token();
    let (via, recorded) = recording_relay(port);
    let url = format!("http://127.0.0.1:{via}");
    let o = finish(command(&["status", "--json", "--url", &url, "--key", "hunter2-management-key"]).env("PLINTH_DATA_DIR", &data));
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["running"], true);
    let o = finish(command(&["stop", "--json", "--url", &url, "--key", "hunter2-management-key"]).env("PLINTH_DATA_DIR", &data));
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let text = String::from_utf8_lossy(&recorded.lock().unwrap()).into_owned();
    let lower = text.to_ascii_lowercase();
    assert!(lower.contains("x-plinth-local-proof:") && text.contains("POST /plinth/v1/shutdown"), "the relay saw the requests: {text}");
    assert!(!text.contains(token.expose()) && !lower.contains("hunter2") && !lower.contains("authorization") && !lower.contains("bearer"), "a secret went over the wire: {text}");
    let t = Instant::now();
    while child.try_wait().unwrap().is_none() {
        assert!(t.elapsed() < Duration::from_secs(30), "serve did not end after `plinth stop`");
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[test]
fn hub_starters_wraps_the_picks_in_an_object() {    let catalog = Path::new(env!("CARGO_MANIFEST_DIR")).join("../plinth-hub/data/catalog.json");
    let o = jplinth(&["hub", "starters", s(&catalog), "--vram-gib", "16", "--ram-gib", "32", "--cc", "8.9"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    has_keys(&v, &["schema", "picks", "notes"]);
    assert!(v["picks"].is_array());
    // a catalog that is not there: exit 3
    let o = jplinth(&["hub", "starters", s(&Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-catalog.json"))]);
    assert_eq!(o.code, 3, "{}", o.stderr);
}

/// Needs the network (reads a few KB of headers from Hugging Face; downloads no weights).
#[test]
#[ignore = "asks Hugging Face"]
fn hub_probe_keeps_its_schema_2_and_quickstart_dry_run_is_one_object() {
    let o = jplinth(&["hub", "probe", "Qwen/Qwen3-0.6B-GGUF", "--quick"]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    assert_eq!(v["schema"], 2);
    has_keys(&v, &["recommended_variant", "variants"]);
    // with --json the summary text stays off stderr
    for l in o.stderr.lines().filter(|l| !l.trim().is_empty()) {
        let e: Value = serde_json::from_str(l).unwrap_or_else(|_| panic!("stderr line is not JSON: {l:?}"));
        assert_eq!(e["event"], "note");
    }
    let d = scratch("quickstart");
    let o = jplinth(&["quickstart", "Qwen/Qwen3-0.6B-GGUF", "--dry-run", "--library", s(&d.join("lib"))]);
    assert_eq!(o.code, 0, "{}", o.stderr);
    let v = o.json();
    has_keys(&v, &["schema", "dry_run", "variant", "files", "would_write_bytes", "guards", "ok"]);
    assert!(!d.join("lib").exists());
}
// ------------------------------------------------------------------------------------------------ dry runs

/// Needs the network (asks GitHub for the release): run with `cargo test -p plinth-cli -- --ignored`.
#[test]
#[ignore = "asks GitHub for the llama.cpp release"]
fn engine_install_dry_run_reports_size_and_guards_and_writes_nothing() {
    let d = scratch("install");
    let lib = d.join("lib");
    let o = finish(command(&["engine", "install", "--dry-run", "--backend", "cpu", "--json"]).env("PLINTH_LIBRARY", &lib));
    assert!(o.code == 0 || o.code == 2, "{}", o.stderr);
    let v = o.json();
    has_keys(&v, &["schema", "dry_run", "would_write_bytes", "assets", "guards", "ok"]);
    has_keys(&v["guards"], &["needed_bytes", "reserve_bytes", "disk", "budget", "ok"]);
    assert!(!lib.join("engines").exists());
    // a 1-byte budget refuses
    let o = finish(command(&["engine", "install", "--dry-run", "--backend", "cpu", "--json"]).env("PLINTH_LIBRARY", &lib).env("PLINTH_MAX_NEW_BYTES", "1"));
    assert_eq!(o.code, 2, "{}", o.stderr);
    assert_eq!(o.json()["guards"]["budget"]["enough"], false);
    assert!(!lib.join("engines").exists());
}

// ------------------------------------------------------------------------------------------------ errors and help

#[test]
fn usage_errors_are_exit_64_with_a_json_error_under_json() {
    let o = jplinth(&["stamp", "check"]);
    assert_eq!(o.code, 64);
    assert_eq!(o.error()["error"]["code"], "invalid_request");
    assert!(o.error()["error"]["message"].as_str().unwrap().contains("--inputs"));
    let o = jplinth(&["no-such-command"]);
    assert_eq!(o.code, 64);
    o.error();
    // the same without --json: clap's text, same code
    let o = plinth(&["stamp", "check"]);
    assert_eq!(o.code, 64);
    assert!(o.stderr.starts_with("error:"), "{}", o.stderr);
    assert!(serde_json::from_str::<Value>(o.stderr.lines().next().unwrap()).is_err());
}

#[test]
fn text_mode_errors_stay_text() {
    let o = plinth(&["hash", "D:/definitely/not/here.bin"]);
    assert_eq!(o.code, 3);
    assert!(o.stderr.starts_with("error: "), "{}", o.stderr);
    assert!(o.stdout.is_empty());
}

#[test]
fn plinth_json_env_turns_json_on() {
    let d = scratch("env");
    std::fs::write(d.join("a.txt"), "x").unwrap();
    let o = finish(command(&["hash", s(&d.join("a.txt"))]).env("PLINTH_JSON", "1"));
    assert_eq!(o.code, 0, "{}", o.stderr);
    assert_eq!(o.json()["schema"], 1);
}

#[test]
fn help_has_the_exit_table_and_a_real_description() {
    let o = plinth(&["--help"]);
    assert_eq!(o.code, 0);
    for needle in ["Exit codes", "  0  done", "  1  error", "  2  ", "  3  missing", "  4  ", "  5  cancelled", "  6  ", " 64  usage", "--json", "PLINTH_MAX_NEW_BYTES"] {
        assert!(o.stdout.contains(needle), "{needle:?} missing from --help:\n{}", o.stdout);
    }
    assert!(!o.stdout.contains("core validation CLI"));
    // the main commands carry an example
    for c in ["run", "serve", "hw", "download", "quickstart", "hash"] {
        let h = plinth(&[c, "--help"]).stdout;
        assert!(h.contains("Example"), "`plinth {c} --help` has no example:\n{h}");
    }
}

/// The flag that changes the local management boundary says so where a person reads it (issue #374): the help of every
/// command that takes it names what a local program may then do, the trust it needs, and what does not change.
#[test]
fn the_loopback_exemption_help_names_the_local_risk() {
    for c in ["run", "serve", "gateway"] {
        let h = plinth(&[c, "--help"]).stdout;
        assert!(h.contains("--loopback-exempt"), "`plinth {c} --help` does not offer it:\n{h}");
        let flat = h.split_whitespace().collect::<Vec<_>>().join(" ");
        for needle in ["local program", "switch or stop the running model", "without a key", "does not change model files", "Other devices still need the key", "require a sign-in", "trust the local users and programs", "no-key LAN mode"] {
            assert!(flat.contains(needle), "{needle:?} missing from the flattened `plinth {c} --help`:\n{flat}");
        }
    }
}

/// Every command, at any depth, takes `--json` and has a description.
#[test]
fn every_command_takes_json() {
    fn walk(path: &mut Vec<String>, seen: &mut usize) {
        let mut args: Vec<&str> = path.iter().map(String::as_str).collect();
        args.push("--help");
        let o = plinth(&args);
        assert_eq!(o.code, 0, "{path:?}: {}", o.stderr);
        assert!(o.stdout.contains("--json"), "`plinth {}` has no --json:\n{}", path.join(" "), o.stdout);
        *seen += 1;
        let mut in_commands = false;
        let mut subs = Vec::new();
        for l in o.stdout.lines() {
            if l.starts_with("Commands:") {
                in_commands = true;
            } else if in_commands {
                if l.trim().is_empty() {
                    break;
                }
                let name = l.split_whitespace().next().unwrap();
                if name != "help" {
                    subs.push(name.to_string());
                }
            }
        }
        for n in subs {
            path.push(n);
            walk(path, seen);
            path.pop();
        }
    }
    let mut seen = 0;
    walk(&mut Vec::new(), &mut seen);
    assert!(seen > 40, "only {seen} commands found");
}

// ------------------------------------------------------------------------------------------------ stdin

/// Runs `plinth <args>` with a stdin pipe that stays open and is never written: a command that waits for
/// input would hang, and is killed after `limit`.
fn finishes_with_stdin_open(args: &[&str], lib: &Path, limit: Duration) -> Out {
    let mut c = command(args);
    c.env("PLINTH_LIBRARY", lib).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().expect("start plinth");
    let _stdin = child.stdin.take(); // held open until the command is done
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || {
        let mut b = String::new();
        let _ = out.read_to_string(&mut b);
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = String::new();
        let _ = err.read_to_string(&mut b);
        b
    });
    let t = Instant::now();
    let code = loop {
        if let Some(st) = child.try_wait().unwrap() {
            break st.code().unwrap_or(-1);
        }
        if t.elapsed() > limit {
            let _ = child.kill();
            panic!("`plinth {}` is still running after {limit:?} with stdin open: it waits for input", args.join(" "));
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    Out { code, stdout: t1.join().unwrap(), stderr: t2.join().unwrap() }
}

#[test]
fn no_command_waits_for_stdin() {
    let d = scratch("stdin");
    std::fs::write(d.join("a.txt"), "x").unwrap();
    let url = format!("http://127.0.0.1:{}", free_port());
    let a = s(&d.join("a.txt")).to_string();
    let cas = s(&d.join("cas")).to_string();
    let cases: Vec<Vec<&str>> = vec![
        vec!["hash", &a, "--json"],
        vec!["cas", "--root", &cas, "list", "--json"],
        vec!["hw", "--json"],
        vec!["net", "--json"],
        vec!["engine", "list", "--json"],
        vec!["models", "list", "--json"],
        vec!["models", "auto-load", "no/such/rev/x.gguf", "allow"],
        vec!["autoload", "show"],
        vec!["bench", "results", "--json"],
        vec!["metrics", "history"],
        vec!["status", "--url", &url],
        vec!["stop", "--url", &url],
        vec!["run", "D:/nowhere/x.gguf"],
        vec!["stamp", "check"],
    ];
    for args in cases {
        let o = finishes_with_stdin_open(&args, &d.join("lib"), Duration::from_secs(60));
        assert_ne!(o.code, -1, "{args:?}");
    }
}

#[test]
fn only_the_removal_confirmation_and_bounded_preview_read_stdin() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut confirmations = 0;
    let mut previews = 0;
    let mut preview_terminal_guard = false;
    for e in std::fs::read_dir(&src).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(e.path()).unwrap();
        for (n, l) in text.lines().enumerate() {
            let code = l.split("//").next().unwrap();
            // asking whether there is a terminal does not read anything
            if code.contains("stdin().is_terminal()") {
                if name == "engine_preview.rs" {
                    preview_terminal_guard = true;
                }
                continue;
            }
            // the one question: `library remove` without --yes, which refuses when there is no terminal
            if name == "runtime_cmds.rs" && code.contains("stdin().read_line") {
                confirmations += 1;
                continue;
            }
            // the one bounded description: `engine preview --stdin`, without a library, config or engine discovery
            if name == "engine_preview.rs" && code.contains("stdin()") {
                previews += 1;
                continue;
            }
            assert!(!code.contains("stdin()") && !code.contains("read_line"), "{}:{} reads stdin: {l}", e.path().display(), n + 1);
        }
    }
    assert_eq!(confirmations, 1, "only the removal confirmation reads a line, and only once");
    assert_eq!(previews, 1, "only engine preview reads bounded stdin, and only once");
    assert!(preview_terminal_guard, "engine preview must refuse a terminal standard input before reading");
}

/// The engine folders are the desktop app's own setting: adding one records it there, adding it again (spelled another way)
/// changes nothing, removing one touches no file, and listing shows it read-only.
#[test]
fn engine_scan_add_remove_and_list_use_the_apps_own_setting() {
    let data = scratch("engine-scan-data");
    let a = scratch("engine-scan-a");
    let b = scratch("engine-scan-b");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("desktop-ui.json"), r#"{"theme":"dark"}"#).unwrap();
    let run = |args: &[&str]| finish(command(args).env("PLINTH_DATA_DIR", &data));

    let o = run(&["engine", "scan", "add", s(&a), "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["added"], true, "{v}");
    let canonical = |p: &str| std::fs::canonicalize(p).unwrap();
    assert_eq!(canonical(v["engine_scan"][0].as_str().unwrap()), canonical(s(&a)), "{v}");

    let spelled = format!("{}\\", a.display());
    let o = run(&["engine", "scan", "add", &spelled, "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["added"], false, "the same folder is not listed twice: {v}");
    assert_eq!(v["engine_scan"].as_array().unwrap().len(), 1, "{v}");

    let o = run(&["engine", "scan", "add", s(&b), "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let o = run(&["engine", "scan", "list", "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let v = o.json();
    let folders: Vec<&str> = v["folders"].as_array().unwrap().iter().map(|f| f["path"].as_str().unwrap()).collect();
    assert_eq!(folders.iter().map(|f| canonical(f)).collect::<Vec<_>>(), [canonical(s(&a)), canonical(s(&b))], "{v}");
    assert_eq!(v["builds"], serde_json::json!([]), "an empty folder holds no build: {v}");

    let o = run(&["engine", "scan", "remove", s(&a), "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["removed"], true);
    let o = run(&["engine", "scan", "remove", s(&a), "--json"]);
    assert_eq!(o.code, 64, "removing a folder that is not listed is a usage error: {}{}", o.stdout, o.stderr);
    let v: Value = serde_json::from_str(&std::fs::read_to_string(data.join("desktop-ui.json")).unwrap()).unwrap();
    assert_eq!(v["theme"], "dark", "every other app setting survives: {v}");
    assert_eq!(v["engine_scan"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(canonical(v["engine_scan"][0].as_str().unwrap()), canonical(s(&b)), "{v}");
    assert!(a.is_dir() && b.is_dir(), "no folder was touched");
}

/// The page an agent is told to read has to place the command on both platforms. It did not before issue #87: the title
/// and every instruction were `plinth.exe`, and a Linux reader had no install path or data folder at all.
#[test]
fn the_agent_doc_places_the_command_on_linux_too() {
    let doc = include_str!("../../../docs/cli-for-agents.md");
    assert!(!doc.starts_with("# plinth.exe"), "the page is not titled after the Windows file name alone");
    let linux = doc.split("**Linux.**").nth(1).expect("the page has a Linux section");
    let linux = linux.split("The desktop app shows the same path").next().expect("the Linux section ends before the shared paragraph");
    assert!(linux.contains("/usr/bin/plinth"), "the .deb install path is named");
    assert!(linux.contains("squashfs-root/usr/bin/plinth"), "the AppImage copy is named where the package puts it");
    assert!(!linux.contains("plinth.exe"), "the Linux section hands a Linux reader no Windows file name: {linux}");
    assert!(doc.contains("$XDG_CONFIG_HOME/Plinth"), "the Linux data folder is named");
    assert!(doc.contains("~/.config/Plinth"), "the fallback data folder is named");
    assert!(doc.contains("libnvidia-ml.so"), "the Linux NVML library is named next to nvml.dll");
    // and the Windows instructions stay where they belong
    assert!(doc.contains(r"%LOCALAPPDATA%\Plinth\plinth.exe"), "the Windows install folder is still documented");
}

/// `--merge` resolves an accented case variant to the saved spelling and replaces it in place,
/// including `--default`, without adding a second profile.
#[test]
fn profile_save_merge_folds_non_ascii_case_and_keeps_saved_name() {
    let d = scratch("profile-merge-nonascii");
    let lib = d.join("lib");
    let dir = lib.join("models").join("o").join("m").join("main");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("m.gguf"), b"fixture").unwrap();
    let id = "o/m/main/m.gguf";

    let first = with_lib(&lib, &["models", "profile", "save", id, "Équipe", "--context", "2048", "--gpu-layers", "3"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let merged = with_lib(&lib, &["models", "profile", "save", id, "équipe", "--merge", "--context", "4096", "--default"]);
    assert_eq!(merged.code, 0, "{}", merged.stderr);
    let p = &merged.json()["profile"];
    assert_eq!(p["name"], "Équipe", "{p}");
    assert_eq!(p["context"], 4096, "{p}");
    assert_eq!(p["gpu_layers"], 3, "{p}");

    let listed = with_lib(&lib, &["models", "profile", "list", id]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    let l = listed.json();
    assert_eq!(l["profiles"].as_array().map(Vec::len), Some(1), "{l}");
    assert_eq!(l["profiles"][0]["name"], "Équipe", "{l}");
    assert_eq!(l["profiles"][0]["context"], 4096, "{l}");
    assert_eq!(l["default_profile"], "Équipe", "{l}");

    let first = with_lib(&lib, &["models", "profile", "save", id, "Ä", "--context", "2048", "--gpu-layers", "4"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let merged = with_lib(&lib, &["models", "profile", "save", id, "ä", "--merge", "--context", "3072"]);
    assert_eq!(merged.code, 0, "{}", merged.stderr);
    let p = &merged.json()["profile"];
    assert_eq!(p["name"], "Ä", "{p}");
    assert_eq!(p["context"], 3072, "{p}");
    assert_eq!(p["gpu_layers"], 4, "{p}");

    let listed = with_lib(&lib, &["models", "profile", "list", id]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    let l = listed.json();
    assert_eq!(l["profiles"].as_array().map(Vec::len), Some(2), "{l}");
    assert_eq!(l["profiles"][1]["name"], "Ä", "{l}");
    assert_eq!(l["profiles"][1]["context"], 3072, "{l}");
}

/// A merge rejected by validation does not write a partial profile or leave the atomic-write temporary file.
#[test]
fn rejected_profile_merge_leaves_original_bytes_and_no_temp_file() {
    let d = scratch("profile-merge-rejected");
    let lib = d.join("lib");
    let dir = lib.join("models").join("o").join("m").join("main");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("m.gguf"), b"fixture").unwrap();
    let id = "o/m/main/m.gguf";

    let first = with_lib(&lib, &["models", "profile", "save", id, "Équipe", "--context", "2048", "--gpu-layers", "3"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    let file = dir.join("plinth.model.json");
    let before = std::fs::read(&file).unwrap();

    let rejected = with_lib(&lib, &["models", "profile", "save", id, "équipe", "--merge", "--context", "128"]);
    assert_ne!(rejected.code, 0, "the invalid merge unexpectedly succeeded");
    assert_eq!(rejected.error()["error"]["code"], "invalid_model_settings", "{}", rejected.stderr);
    assert_eq!(std::fs::read(&file).unwrap(), before, "the rejected merge rewrote the settings file");
    assert!(!dir.join("plinth.model.json.tmp").exists(), "the rejected merge left a temporary file");

    let listed = with_lib(&lib, &["models", "profile", "list", id]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    let l = listed.json();
    assert_eq!(l["profiles"].as_array().map(Vec::len), Some(1), "{l}");
    assert_eq!(l["profiles"][0]["name"], "Équipe", "{l}");
    assert_eq!(l["profiles"][0]["context"], 2048, "{l}");
}
