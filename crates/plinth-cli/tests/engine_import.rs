//! Strata engine folder import regressions (real CLI, synthetic text fixtures only; no engine is started).
//!
//! Covers two mainline problems:
//! * a same version/backend folder of the other package shape (q4-lite vs upstream strata-engine) was silently
//!   reported as imported while the library returned the existing build;
//! * one incomplete folder in a scan stopped the whole batch without a JSON summary, skipping later valid builds.
//!
//! Every fixture is a tiny text package; nothing here downloads, executes or changes a real profile.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use serde_json::{json, Value};

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {:?}\nstderr: {}", self.stdout, self.stderr))
    }

    fn last_error(&self) -> Value {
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
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("engine-import-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

fn sha(bytes: &[u8]) -> String {
    plinth_core::hash::sha256_bytes(bytes)
}

/// The control bundle beside a fixture package: serve/server.py, tools/strata_tokenizer.py, its bundled Python and BUNDLE.json.
fn make_control(scan: &Path) {
    let ctl = scan.join("terminal");
    write(&ctl.join("serve/server.py"), b"# synthetic control fixture, never executed\n");
    write(&ctl.join("tools/strata_tokenizer.py"), b"# synthetic tokenizer fixture, never executed\n");
    write(&ctl.join("python/python.exe"), b"SYNTHETIC-python-not-executed\n");
    write(&ctl.join("python/bin/python"), b"SYNTHETIC-python-not-executed\n");
    write(&ctl.join("BUNDLE.json"), json!({"schema_version": 1, "component": "strata-control", "version": "0.1.77"}).to_string());
}

/// The upstream `strata-engine` package shape (0.1.56-style): strata.exe with its own signed-shape manifest.
fn make_generic(scan: &Path, version: &str) -> PathBuf {
    let d = scan.join(format!("strata-{version}-cuda12-generic"));
    make_generic_at(&d, version);
    make_control(scan);
    d
}

/// The upstream package files at `d`, without a control bundle.
fn make_generic_at(d: &Path, version: &str) -> PathBuf {
    let exe = format!("SYNTHETIC strata.exe {version} cuda12 generic\n").into_bytes();
    write(&d.join("strata.exe"), &exe);
    write(&d.join("shape-marker.txt"), format!("shape=generic version={version} backend=cuda12\n"));
    let build = serde_json::to_vec_pretty(&json!({"version": version, "backend": "cuda12", "commit": format!("fixture-generic-{version}")})).unwrap();
    write(&d.join("BUILD.json"), &build);
    let manifest = json!({
        "schema_version": 2, "id": "strata-engine", "name": "strata-engine",
        "version": version, "platform": "windows-x86_64", "backend": "cuda", "variant": "cuda12",
        "entrypoint": "strata.exe",
        "files": [
            {"path": "strata.exe", "bytes": exe.len(), "sha256": sha(&exe)},
            {"path": "BUILD.json", "bytes": build.len(), "sha256": sha(&build)},
        ],
        "signature": {"alg": "ed25519", "key_id": "fixture", "value": "AAAA"},
    });
    write(&d.join("engine-component.json"), serde_json::to_vec_pretty(&manifest).unwrap());
    d.to_path_buf()
}

/// The q4-lite package shape: both executables and the receipt hashes of both.
fn make_q4(scan: &Path, version: &str) -> PathBuf {
    let d = scan.join(format!("strata-{version}-cuda12-q4lite"));
    make_q4_at(&d, version);
    make_control(scan);
    d
}

/// The q4-lite package files at `d`, without a control bundle.
fn make_q4_at(d: &Path, version: &str) -> PathBuf {
    let q4 = format!("SYNTHETIC strata-q4-lite.exe {version} cuda12 q4lite\n").into_bytes();
    let gguf = format!("SYNTHETIC strata.exe {version} cuda12 q4lite\n").into_bytes();
    write(&d.join("strata-q4-lite.exe"), &q4);
    write(&d.join("strata.exe"), &gguf);
    write(&d.join("shape-marker.txt"), format!("shape=q4lite version={version} backend=cuda12\n"));
    let build = serde_json::to_vec_pretty(&json!({"version": version, "backend": "cuda12", "commit": format!("fixture-q4lite-{version}")})).unwrap();
    write(&d.join("BUILD.json"), &build);
    let manifest = json!({
        "version": version, "backend": "cuda12",
        "files": [
            {"path": "strata-q4-lite.exe", "bytes": q4.len(), "sha256": sha(&q4)},
            {"path": "strata.exe", "bytes": gguf.len(), "sha256": sha(&gguf)},
        ],
    });
    write(&d.join("engine-component.json"), serde_json::to_vec_pretty(&manifest).unwrap());
    d.to_path_buf()
}

/// A recognised upstream package with no control server, Python or release file beside it.
fn make_incomplete(scan: &Path, version: &str) -> PathBuf {
    let d = scan.join(format!("strata-{version}-cuda12-incomplete"));
    make_incomplete_at(&d, version);
    d
}

/// The incomplete upstream package files at `d`.
fn make_incomplete_at(d: &Path, version: &str) -> PathBuf {
    let exe = format!("SYNTHETIC strata.exe {version} cuda12 incomplete\n").into_bytes();
    write(&d.join("strata.exe"), &exe);
    write(&d.join("shape-marker.txt"), format!("shape=incomplete version={version} backend=cuda12\n"));
    let build = serde_json::to_vec_pretty(&json!({"version": version, "backend": "cuda12", "commit": format!("fixture-incomplete-{version}")})).unwrap();
    write(&d.join("BUILD.json"), &build);
    let manifest = json!({
        "schema_version": 2, "id": "strata-engine", "name": "strata-engine",
        "version": version, "platform": "windows-x86_64", "backend": "cuda", "variant": "cuda12",
        "entrypoint": "strata.exe",
        "files": [
            {"path": "strata.exe", "bytes": exe.len(), "sha256": sha(&exe)},
            {"path": "BUILD.json", "bytes": build.len(), "sha256": sha(&build)},
        ],
        "signature": {"alg": "ed25519", "key_id": "fixture", "value": "AAAA"},
    });
    write(&d.join("engine-component.json"), serde_json::to_vec_pretty(&manifest).unwrap());
    d.to_path_buf()
}

/// Every file and folder below `root` with its bytes and modification time.
fn tree(root: &Path) -> BTreeMap<String, (Vec<u8>, Option<SystemTime>)> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, (Vec<u8>, Option<SystemTime>)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            let md = std::fs::symlink_metadata(&p).unwrap();
            let modified = md.modified().ok();
            if md.is_dir() {
                out.insert(format!("{rel}/"), (Vec::new(), modified));
                walk(base, &p, out);
            } else {
                out.insert(rel, (std::fs::read(&p).unwrap(), modified));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn command(scratch: &Path, args: &[String]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args);
    for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_ENGINE_SCAN", "PLINTH_MAX_NEW_BYTES", "PLINTH_MANAGEMENT_KEY"] {
        c.env_remove(k);
    }
    c.env("PLINTH_NO_MIRROR", "1")
        .env("PLINTH_DATA_DIR", scratch.join("appdata"))
        .env("PLINTH_LOCK_DIR", scratch.join("locks"));
    c
}

fn out_of(o: std::process::Output) -> Out {
    Out {
        code: o.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&o.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

fn finish(mut c: Command) -> Out {
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    out_of(o)
}

fn import_args(scans: &[&Path], lib: &Path, json_mode: bool) -> Vec<String> {
    let mut a: Vec<String> = vec!["engine".into(), "import".into(), "--engine".into(), "strata".into()];
    for s in scans {
        a.push("--scan".into());
        a.push(s.to_string_lossy().into_owned());
    }
    a.push("--library".into());
    a.push(lib.to_string_lossy().into_owned());
    if json_mode {
        a.push("--json".into());
    }
    a
}

/// One isolated CLI process of its own for a concurrent import; a non-empty `role` gets its own profile folders.
fn import_for(scratch: &Path, role: &str, scans: &[&Path], lib: &Path, json_mode: bool) -> Command {
    let a = import_args(scans, lib, json_mode);
    let mut c = command(scratch, &a);
    if !role.is_empty() {
        let data = scratch.join(format!("appdata-{role}"));
        let locks = scratch.join(format!("locks-{role}"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&locks).unwrap();
        c.env("PLINTH_DATA_DIR", &data).env("PLINTH_LOCK_DIR", &locks);
    }
    c
}

fn import(scratch: &Path, scans: &[&Path], lib: &Path, json_mode: bool) -> Out {
    finish(import_for(scratch, "", scans, lib, json_mode))
}

fn spawn_import(scratch: &Path, role: &str, scans: &[&Path], lib: &Path) -> std::process::Child {
    let mut c = import_for(scratch, role, scans, lib, true);
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("start plinth ({role}): {e}"))
}

fn wait_out(child: std::process::Child) -> Out {
    out_of(child.wait_with_output().expect("wait plinth"))
}

/// Unlisted files beside a fixture package: they make the import take long enough to overlap another process.
fn add_unlisted(dir: &Path, n: usize, tag: &str) {
    for i in 0..n {
        write(
            &dir.join("extra").join(format!("u-{i:04}.dat")),
            format!("SYNTHETIC unlisted {tag} {i:04}\n"),
        );
    }
}

fn versions(list: &Value) -> Vec<String> {
    list.as_array().unwrap().iter().map(|v| v["version"].as_str().unwrap().to_string()).collect()
}

#[test]
fn shape_conflicts_are_refused_both_ways_and_same_package_stays_idempotent() {
    for existing_q4 in [true, false] {
        let d = scratch(&format!("shape-{}", if existing_q4 { "q4" } else { "generic" }));
        let pre_scan = d.join("pre");
        let pre_dir = if existing_q4 { make_q4(&pre_scan, "0.1.81") } else { make_generic(&pre_scan, "0.1.81") };
        let lib = d.join("lib");
        let pre = import(&d, &[&pre_scan], &lib, true);
        assert_eq!(pre.code, 0, "{}", pre.stderr);
        let existing = lib.join("engines/strata/0.1.81-cuda12");
        let existing_before = tree(&existing);
        let pre_source_before = tree(&pre_dir);
        let lib_before = tree(&lib);

        // the same package again is idempotent: same root, no write to the build or its source
        let again = import(&d, &[&pre_scan], &lib, true);
        assert_eq!(again.code, 0, "{}", again.stderr);
        assert_eq!(again.json()["imported"][0]["root"], pre.json()["imported"][0]["root"]);
        assert_eq!(tree(&existing), existing_before);
        assert_eq!(tree(&lib), lib_before, "a repeated import of the same package changes nothing");
        assert_eq!(tree(&pre_dir), pre_source_before);

        // a valid item before, the other shape for the same version/backend, a valid item after
        let sa = d.join("sa");
        let sb = d.join("sb");
        let sc = d.join("sc");
        make_generic(&sa, "0.1.80");
        if existing_q4 { make_generic(&sb, "0.1.81"); } else { make_q4(&sb, "0.1.81"); }
        let other_dir = sb.join(if existing_q4 { "strata-0.1.81-cuda12-generic" } else { "strata-0.1.81-cuda12-q4lite" });
        make_generic(&sc, "0.1.56");
        let sources = [tree(&sa), tree(&other_dir), tree(&sc)];
        let r = import(&d, &[&sa, &sb, &sc], &lib, true);
        assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
        let v = r.json();
        assert_eq!(versions(&v["imported"]), ["0.1.80", "0.1.56"], "{v}");
        assert_eq!(versions(&v["failed"]), ["0.1.81"], "{v}");
        assert_eq!(v["conflicts"].as_array().map(Vec::len), Some(1), "{v}");
        let message = v["failed"][0]["error"]["message"].as_str().unwrap();
        assert!(message.contains("already in the library") && message.contains("0.1.81") && message.contains("cuda12"), "{v}");
        assert!(message.contains("q4-lite") && message.contains("strata-engine"), "{v}");
        assert_eq!(v["failed"][0]["error"]["code"], "unsupported", "{v}");
        assert_eq!(tree(&existing), existing_before, "the existing build and its references are untouched");
        assert_eq!(tree(&other_dir), sources[1], "the refused candidate source is untouched");
        assert_eq!(tree(&sa), sources[0]);
        assert_eq!(tree(&sc), sources[2]);
        let existing_json: Value = serde_json::from_slice(&std::fs::read(existing.join("engine.json")).unwrap()).unwrap();
        assert_eq!(existing_json["server_exe"], if existing_q4 { "strata-q4-lite.exe" } else { "strata.exe" });
        assert_eq!(existing_json["components"].get("gguf_exe").is_some(), existing_q4);
    }

    // a conflict inside one fresh batch: the first shape is imported, the second is refused, a later valid item imports
    let d = scratch("shape-fresh-batch");
    let sa = d.join("sa");
    let sb = d.join("sb");
    let sc = d.join("sc");
    make_q4(&sa, "0.1.82");
    make_generic(&sb, "0.1.82");
    let other = sb.join("strata-0.1.82-cuda12-generic");
    make_generic(&sc, "0.1.83");
    let other_before = tree(&other);
    let lib = d.join("lib");
    let r = import(&d, &[&sa, &sb, &sc], &lib, true);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let v = r.json();
    assert_eq!(versions(&v["imported"]), ["0.1.82", "0.1.83"], "{v}");
    assert_eq!(versions(&v["failed"]), ["0.1.82"], "{v}");
    assert_eq!(v["conflicts"].as_array().map(Vec::len), Some(1), "{v}");
    let installed: Value = serde_json::from_slice(&std::fs::read(lib.join("engines/strata/0.1.82-cuda12/engine.json")).unwrap()).unwrap();
    assert_eq!(installed["server_exe"], "strata-q4-lite.exe", "the first shape stays installed: {installed}");
    assert_eq!(tree(&other), other_before, "the refused candidate source is untouched");

    // a single conflicting item still fails as a single-item import: error object on stderr, empty stdout
    let d = scratch("shape-single");
    let pre_scan = d.join("pre");
    make_q4(&pre_scan, "0.1.81");
    let lib = d.join("lib");
    assert_eq!(import(&d, &[&pre_scan], &lib, true).code, 0);
    let existing = lib.join("engines/strata/0.1.81-cuda12");
    let existing_before = tree(&existing);
    let scan = d.join("scan");
    let source = make_generic(&scan, "0.1.81");
    let source_before = tree(&source);
    let r = import(&d, &[&scan], &lib, true);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stdout.trim().is_empty(), "single-item failure stays on stderr: {}", r.stdout);
    let err = r.last_error();
    assert_eq!(err["error"]["code"], "unsupported", "{err}");
    assert!(err["error"]["message"].as_str().unwrap().contains("already in the library"), "{err}");
    assert_eq!(tree(&existing), existing_before);
    assert_eq!(tree(&source), source_before);
}

fn missing_case(name: &str, packages: &[(&str, &str)], expect_imported: &[&str], expect_failed: &[&str]) {
    let d = scratch(name);
    let mut dirs = Vec::new();
    for (i, (kind, version)) in packages.iter().enumerate() {
        let scan = d.join(format!("s{i}"));
        match *kind {
            "generic" => make_generic(&scan, version),
            "incomplete" => make_incomplete(&scan, version),
            other => panic!("unknown fixture kind {other}"),
        };
        dirs.push(scan);
    }
    let lib = d.join("lib");
    let before: Vec<_> = dirs.iter().map(|s| tree(s)).collect();
    let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
    let r = import(&d, &refs, &lib, true);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let v = r.json();
    assert_eq!(versions(&v["imported"]), expect_imported, "{v}");
    assert_eq!(versions(&v["failed"]), expect_failed, "{v}");
    for failed in v["failed"].as_array().unwrap() {
        let message = failed["error"]["message"].as_str().unwrap();
        assert!(message.contains("was found, but not its"), "{v}");
        assert_eq!(failed["error"]["code"], "unsupported", "{v}");
    }
    assert!(!r.stderr.contains("\"error\""), "a partial batch reports its summary, not a top-level error object: {}", r.stderr);
    for (s, b) in dirs.iter().zip(&before) {
        assert_eq!(&tree(s), b, "source {} changed", s.display());
    }
}

#[test]
fn missing_components_continue_at_first_middle_and_last_with_a_parseable_summary() {
    missing_case(
        "missing-first",
        &[("incomplete", "0.1.82"), ("generic", "0.1.80"), ("generic", "0.1.83")],
        &["0.1.80", "0.1.83"],
        &["0.1.82"],
    );
    missing_case(
        "missing-middle",
        &[("generic", "0.1.80"), ("incomplete", "0.1.81"), ("generic", "0.1.56")],
        &["0.1.80", "0.1.56"],
        &["0.1.81"],
    );
    missing_case(
        "missing-last",
        &[("generic", "0.1.80"), ("generic", "0.1.84"), ("incomplete", "0.1.81")],
        &["0.1.80", "0.1.84"],
        &["0.1.81"],
    );

    // text mode names the refused item and imports the valid item after it
    let d = scratch("missing-text");
    let scans = [d.join("s0"), d.join("s1"), d.join("s2")];
    make_generic(&scans[0], "0.1.80");
    make_incomplete(&scans[1], "0.1.81");
    make_generic(&scans[2], "0.1.56");
    let refs: Vec<&Path> = scans.iter().map(PathBuf::as_path).collect();
    let r = import(&d, &refs, &d.join("lib"), false);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let lines: Vec<&str> = r.stdout.lines().map(str::trim).collect();
    assert!(lines.iter().any(|l| l.starts_with("imported strata 0.1.80")), "{}", r.stdout);
    assert!(lines.iter().any(|l| l.starts_with("imported strata 0.1.56")), "{}", r.stdout);
    assert!(!lines.iter().any(|l| l.starts_with("imported strata 0.1.81")), "{}", r.stdout);
    assert!(lines.iter().any(|l| l.contains("not imported") && l.contains("0.1.81")), "{}", r.stdout);
}

#[test]
fn all_failed_mixed_and_rerun_batches_report_truthfully() {
    // all failed: every incomplete item is diagnosed, none is reported imported, no build is written
    let d = scratch("all-failed");
    let s0 = d.join("s0");
    let s1 = d.join("s1");
    make_incomplete(&s0, "0.1.84");
    make_incomplete(&s1, "0.1.85");
    let lib = d.join("lib");
    let r = import(&d, &[&s0, &s1], &lib, true);
    assert_eq!(r.code, 1, "{}", r.stderr);
    let v = r.json();
    assert_eq!(versions(&v["imported"]), Vec::<String>::new(), "{v}");
    assert_eq!(versions(&v["failed"]), ["0.1.84", "0.1.85"], "{v}");
    let strata = lib.join("engines/strata");
    assert!(!strata.exists() || !strata.read_dir().unwrap().any(|e| e.is_ok()), "nothing was imported");

    // mixed: an existing q4 build, a shape conflict, an incomplete folder and two valid items in one batch
    let d = scratch("mixed");
    let pre = d.join("pre");
    make_q4(&pre, "0.1.81");
    let lib = d.join("lib");
    assert_eq!(import(&d, &[&pre], &lib, true).code, 0);
    let existing = lib.join("engines/strata/0.1.81-cuda12");
    let existing_before = tree(&existing);
    let dirs = [d.join("s0"), d.join("s1"), d.join("s2"), d.join("s3")];
    make_generic(&dirs[0], "0.1.80");
    make_generic(&dirs[1], "0.1.81");
    make_incomplete(&dirs[2], "0.1.82");
    make_generic(&dirs[3], "0.1.56");
    let source = dirs[1].join("strata-0.1.81-cuda12-generic");
    let source_before = tree(&source);
    let refs: Vec<&Path> = dirs.iter().map(PathBuf::as_path).collect();
    let r = import(&d, &refs, &lib, true);
    assert_eq!(r.code, 1, "{}\n{}", r.stdout, r.stderr);
    let v = r.json();
    assert_eq!(versions(&v["imported"]), ["0.1.80", "0.1.56"], "{v}");
    assert_eq!(versions(&v["failed"]), ["0.1.81", "0.1.82"], "{v}");
    assert_eq!(v["conflicts"].as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(tree(&existing), existing_before);
    assert_eq!(tree(&source), source_before);

    // rerun of a partial batch: valid builds stay in place untouched, the same failure is reported again
    let d = scratch("rerun");
    let sa = d.join("sa");
    let sb = d.join("sb");
    let sc = d.join("sc");
    make_generic(&sa, "0.1.80");
    make_incomplete(&sb, "0.1.81");
    make_generic(&sc, "0.1.56");
    let lib = d.join("lib");
    let first = import(&d, &[&sa, &sb, &sc], &lib, true);
    assert_eq!(first.code, 1, "{}\n{}", first.stdout, first.stderr);
    let lib_before = tree(&lib);
    let second = import(&d, &[&sa, &sb, &sc], &lib, true);
    assert_eq!(second.code, 1, "{}\n{}", second.stdout, second.stderr);
    let v = second.json();
    assert_eq!(versions(&v["imported"]), ["0.1.80", "0.1.56"], "{v}");
    assert_eq!(versions(&v["failed"]), ["0.1.81"], "{v}");
    assert_eq!(tree(&lib), lib_before, "a rerun changes neither imported builds nor existing library files");
}

#[test]
fn single_item_behavior_and_global_error_boundaries_are_preserved() {
    // single incomplete build: the original single-item error object on stderr, no summary on stdout
    let d = scratch("single-missing");
    let scan = d.join("scan");
    let dir = make_incomplete(&scan, "0.1.81");
    let lib = d.join("lib");
    let source_before = tree(&dir);
    let r = import(&d, &[&scan], &lib, true);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stdout.trim().is_empty(), "{}", r.stdout);
    let err = r.last_error();
    assert_eq!(err["error"]["code"], "unsupported", "{err}");
    assert!(err["error"]["message"].as_str().unwrap().contains("was found, but not its"), "{err}");
    assert_eq!(tree(&dir), source_before);
    assert!(!lib.join("engines/strata/0.1.81-cuda12").exists());

    // single successful import keeps the exact existing JSON shape
    let d = scratch("single-success");
    let scan = d.join("scan");
    make_generic(&scan, "0.1.80");
    let lib = d.join("lib");
    let r = import(&d, &[&scan], &lib, true);
    assert_eq!(r.code, 0, "{}", r.stderr);
    let v = r.json();
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, ["imported", "library_used", "schema"], "{v}");
    let row_keys: Vec<&str> = v["imported"][0].as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(row_keys, ["backend", "components", "engine", "mode", "root", "version"], "{v}");

    // global error boundary: a library path that is a regular file is an I/O error, not a per-item skip
    let d = scratch("library-file");
    let scan = d.join("scan");
    make_generic(&scan, "0.1.80");
    let lib = d.join("lib-file");
    write(&lib, b"regular file, not a library directory\n");
    let lib_before = tree(&lib);
    let source_before = tree(&scan);
    let r = import(&d, &[&scan], &lib, true);
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stdout.trim().is_empty(), "{}", r.stdout);
    let err = r.last_error();
    assert!(err.get("error").is_some(), "{err}");
    assert_eq!(tree(&lib), lib_before);
    assert_eq!(tree(&scan), source_before);

    // usage errors stay exit 64 with invalid_request
    let d = scratch("bad-flag");
    let scan = d.join("scan");
    make_generic(&scan, "0.1.80");
    let args = vec![
        "engine".to_string(), "import".to_string(), "--engine".to_string(), "strata".to_string(),
        "--scan".to_string(), scan.to_string_lossy().into_owned(),
        "--library".to_string(), d.join("lib").to_string_lossy().into_owned(),
        "--no-such-flag".to_string(), "--json".to_string(),
    ];
    let r = finish(command(&d, &args));
    assert_eq!(r.code, 64, "{}", r.stderr);
    assert_eq!(r.last_error()["error"]["code"], "invalid_request");
}

#[cfg(windows)]
fn invalid_path_component(prefix: &str) -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt;
    let mut wide: Vec<u16> = prefix.encode_utf16().collect();
    wide.push(0xD800); // an unpaired UTF-16 surrogate: a legal Windows path that is not valid Unicode
    wide.extend("bad".encode_utf16());
    std::ffi::OsString::from_wide(&wide)
}

#[cfg(unix)]
fn invalid_path_component(prefix: &str) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    let mut bytes = prefix.as_bytes().to_vec();
    bytes.push(0xFF); // a legal Unix path byte that is not valid UTF-8
    bytes.extend_from_slice(b"bad");
    std::ffi::OsString::from_vec(bytes)
}

#[cfg(any(windows, unix))]
#[test]
fn non_unicode_paths_in_a_batch_json_summary_do_not_panic() {
    let d = scratch("nonunicode-batch");
    let bad_scan = d.join("badscan");
    std::fs::create_dir_all(&bad_scan).unwrap();
    let bad_dir = bad_scan.join(invalid_path_component("strata-0.1.81-cuda12-"));
    make_incomplete_at(&bad_dir, "0.1.81");
    let good_scan = d.join("goodscan");
    make_generic(&good_scan, "0.1.83");
    let lib = d.join("lib");
    let r = import(&d, &[&bad_scan, &good_scan], &lib, true);
    assert_eq!(r.code, 1, "stdout: {}\nstderr: {}", r.stdout, r.stderr);
    assert!(!r.stderr.contains("panicked"), "stdout: {}\nstderr: {}", r.stdout, r.stderr);
    assert!(!r.stderr.contains("\"error\""), "a partial batch reports its summary, not a top-level error: {}", r.stderr);
    let v = r.json();
    assert_eq!(versions(&v["imported"]), ["0.1.83"], "{v}");
    assert_eq!(versions(&v["failed"]), ["0.1.81"], "{v}");
    let root = v["failed"][0]["root"].as_str().expect("the failed root is a JSON string");
    assert!(!root.is_empty(), "{v}");
    assert_eq!(v["failed"][0]["error"]["code"], "unsupported", "{v}");
    assert!(lib.join("engines/strata/0.1.83-cuda12/engine.json").is_file());
}

#[test]
fn a_leftover_q4_binary_in_an_upstream_folder_does_not_false_conflict() {
    let d = scratch("leftover-q4");
    let pre_scan = d.join("pre");
    make_generic(&pre_scan, "0.1.81");
    let lib = d.join("lib");
    let pre = import(&d, &[&pre_scan], &lib, true);
    assert_eq!(pre.code, 0, "{}", pre.stderr);
    let existing = lib.join("engines/strata/0.1.81-cuda12");
    let existing_before = tree(&existing);

    // an upstream manifest naming strata.exe, with an unlisted leftover q4-lite executable beside it
    let scan = d.join("scan");
    let dir = make_generic(&scan, "0.1.81");
    write(&dir.join("strata-q4-lite.exe"), b"SYNTHETIC leftover q4 binary, not in the manifest\n");
    let source_before = tree(&dir);
    let again = import(&d, &[&scan], &lib, true);
    assert_eq!(again.code, 0, "stdout: {}\nstderr: {}", again.stdout, again.stderr);
    let v = again.json();
    assert_eq!(versions(&v["imported"]), ["0.1.81"], "{v}");
    assert_eq!(v["imported"][0]["root"], pre.json()["imported"][0]["root"], "{v}");
    assert_eq!(tree(&existing), existing_before, "the existing upstream build stays untouched");
    assert_eq!(tree(&dir), source_before, "the source folder stays untouched");
    let installed: Value = serde_json::from_slice(&std::fs::read(existing.join("engine.json")).unwrap()).unwrap();
    assert_eq!(installed["server_exe"], "strata.exe", "{installed}");
    assert!(installed["components"].get("gguf_exe").is_none(), "{installed}");

    // real shape conflict protection still holds: a q4-lite package of the same version/backend is refused
    let qscan = d.join("qscan");
    let qdir = make_q4(&qscan, "0.1.81");
    let qbefore = tree(&qdir);
    let conflict = import(&d, &[&qscan], &lib, true);
    assert_eq!(conflict.code, 1, "{}", conflict.stderr);
    assert!(conflict.stdout.trim().is_empty(), "{}", conflict.stdout);
    let err = conflict.last_error();
    assert_eq!(err["error"]["code"], "unsupported", "{err}");
    let message = err["error"]["message"].as_str().unwrap();
    assert!(message.contains("already in the library") && message.contains("q4-lite") && message.contains("strata-engine"), "{message}");
    assert_eq!(tree(&existing), existing_before);
    assert_eq!(tree(&qdir), qbefore);
}

#[test]
fn concurrent_imports_of_the_same_version_and_backend_keep_one_winner() {
    const ROUNDS: usize = 5;
    for i in 0..ROUNDS {
        let d = scratch(&format!("race-{i}"));
        let sa = d.join("q4_scan");
        let sb = d.join("generic_scan");
        let q4_dir = make_q4(&sa, "0.1.81");
        let generic_dir = make_generic(&sb, "0.1.81");
        add_unlisted(&q4_dir, 1500, &format!("q4-{i}"));
        add_unlisted(&generic_dir, 1500, &format!("generic-{i}"));
        let q4_before = tree(&q4_dir);
        let generic_before = tree(&generic_dir);
        let lib = d.join("lib");

        let (cmd_q4, cmd_generic) = if i % 2 == 0 {
            let q = spawn_import(&d, "q4", &[&sa], &lib);
            let g = spawn_import(&d, "generic", &[&sb], &lib);
            (q, g)
        } else {
            let g = spawn_import(&d, "generic", &[&sb], &lib);
            let q = spawn_import(&d, "q4", &[&sa], &lib);
            (q, g)
        };
        let q4 = wait_out(cmd_q4);
        let generic = wait_out(cmd_generic);
        assert_eq!(
            [q4.code, generic.code].iter().filter(|c| **c == 0).count(),
            1,
            "round {i}: exactly one import must win; q4={:?} generic={:?}",
            (q4.code, &q4.stdout, &q4.stderr),
            (generic.code, &generic.stdout, &generic.stderr)
        );
        let (winner, loser, winner_shape, winner_exe, loser_name) = if q4.code == 0 {
            (&q4, &generic, "shape=q4lite", "strata-q4-lite.exe", "generic")
        } else {
            (&generic, &q4, "shape=generic", "strata.exe", "q4")
        };
        let winner_json = winner.json();
        assert_eq!(versions(&winner_json["imported"]), ["0.1.81"], "round {i}: {winner_json}");
        assert!(loser.stdout.trim().is_empty(), "round {i}: the loser reports a top-level error on stderr only: {:?}", loser.stdout);
        let err = loser.last_error();
        assert_eq!(err["error"]["code"], "unsupported", "round {i} ({loser_name}): {err}");
        let message = err["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("already in the library") && message.contains("q4-lite") && message.contains("strata-engine"),
            "round {i}: {message}"
        );

        let dest = lib.join("engines/strata/0.1.81-cuda12");
        let installed: Value = serde_json::from_slice(&std::fs::read(dest.join("engine.json")).unwrap()).unwrap();
        assert_eq!(installed["server_exe"], winner_exe, "round {i}: winner stays installed");
        let marker = std::fs::read_to_string(dest.join("shape-marker.txt")).unwrap();
        assert!(marker.contains(winner_shape), "round {i}: {marker}");
        let names: Vec<String> = std::fs::read_dir(lib.join("engines/strata"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        assert_eq!(names, ["0.1.81-cuda12"], "round {i}: only one build folder");
        assert_eq!(tree(&q4_dir), q4_before, "round {i}: q4 source unchanged");
        assert_eq!(tree(&generic_dir), generic_before, "round {i}: generic source unchanged");

        // the winning shape imported again is idempotent: same build, no byte or mtime changes in the library
        let lib_before = tree(&lib);
        let winner_scan = if q4.code == 0 { &sa } else { &sb };
        let rerun = import(&d, &[winner_scan], &lib, true);
        assert_eq!(rerun.code, 0, "round {i}: {}", rerun.stderr);
        assert_eq!(tree(&lib), lib_before, "round {i}: a same-shape rerun changes nothing");
    }
}

#[test]
fn concurrent_same_shape_imports_are_idempotent() {
    const ROUNDS: usize = 3;
    for i in 0..ROUNDS {
        let d = scratch(&format!("race-same-{i}"));
        let sa = d.join("sa");
        let sb = d.join("sb");
        let a_dir = make_q4(&sa, "0.1.82");
        let b_dir = make_q4(&sb, "0.1.82");
        add_unlisted(&a_dir, 600, &format!("same-a-{i}"));
        add_unlisted(&b_dir, 600, &format!("same-b-{i}"));
        let a_before = tree(&a_dir);
        let b_before = tree(&b_dir);
        let lib = d.join("lib");

        let cmd_a = spawn_import(&d, "a", &[&sa], &lib);
        let cmd_b = spawn_import(&d, "b", &[&sb], &lib);
        let a = wait_out(cmd_a);
        let b = wait_out(cmd_b);
        assert_eq!(a.code, 0, "round {i} a: {}\n{}", a.stdout, a.stderr);
        assert_eq!(b.code, 0, "round {i} b: {}\n{}", b.stdout, b.stderr);
        assert_eq!(versions(&a.json()["imported"]), ["0.1.82"]);
        assert_eq!(versions(&b.json()["imported"]), ["0.1.82"]);
        let dest = lib.join("engines/strata/0.1.82-cuda12");
        let installed: Value = serde_json::from_slice(&std::fs::read(dest.join("engine.json")).unwrap()).unwrap();
        assert_eq!(installed["server_exe"], "strata-q4-lite.exe", "{installed}");
        let names: Vec<String> = std::fs::read_dir(lib.join("engines/strata"))
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| !n.starts_with('.'))
            .collect();
        assert_eq!(names, ["0.1.82-cuda12"], "round {i}: one build folder only");
        assert_eq!(tree(&a_dir), a_before, "round {i}: source a unchanged");
        assert_eq!(tree(&b_dir), b_before, "round {i}: source b unchanged");
    }
}
