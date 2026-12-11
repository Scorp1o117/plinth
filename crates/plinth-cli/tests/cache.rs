//! `plinth cache scan` and `plinth cache clean` (issue #201, item 3b): a scan lists and deletes nothing, a clean without
//! `--confirm` refuses, and a clean deletes exactly what the scan listed — never the newest run folders, never a `.part`
//! file.
//!
//! Every test uses a private library folder under `target/tmp` and never starts an engine, downloads anything or touches
//! the real library of whoever runs the tests.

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

    fn error(&self) -> Value {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in a JSON object ({e}): {:?}", self.stderr));
        assert_eq!(v["schema"], 1, "{v}");
        v
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("cache-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["downloads", "runs", "instances"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    dir
}

fn plinth(args: &[&str]) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args);
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY"] {
        c.env_remove(k);
    }
    // never the real profile of whoever runs the tests
    c.env("PLINTH_DATA_DIR", Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-app-data"));
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

fn write(p: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

/// A library with one leftover archive, one unfinished download, and three runs; `--keep 2` leaves the oldest one to go.
fn bookkeeping_library(name: &str) -> PathBuf {
    let dir = scratch(name);
    let runs = ["20260101-000000-llama_cpp", "20260102-000000-llama_cpp", "20260103-000000-llama_cpp"];
    for r in runs {
        write(&dir.join("runs").join(r).join("stdout.log"), b"ready\n");
    }
    write(&dir.join("downloads").join("llama-b12971-bin-win-cuda-13.1-x64.zip"), b"a CUDA archive an install left behind");
    write(&dir.join("downloads").join("0123456789abcdef-llama-b12971-bin-win-cpu-x64.zip.part"), b"an unfinished download");
    write(&dir.join("downloads").join("quarantine").join("bad.zip.1700000000.bad"), b"a file a checksum refused");
    dir
}

fn listing(v: &Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|i| i["path"].as_str().unwrap().replace('\\', "/")).collect()
}

#[test]
fn a_scan_lists_the_leftovers_and_deletes_nothing() {
    let dir = bookkeeping_library("scan");
    let o = plinth(&["cache", "scan", "--library", dir.to_str().unwrap(), "--keep", "2", "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!((v["scan"].as_bool(), v["writes_nothing"].as_bool()), (Some(true), Some(true)), "{v}");
    assert_eq!(v["keep"], 2, "{v}");
    assert_eq!(v["archives"]["count"], 1, "one complete archive: {v}");
    let archive = dir.join("downloads").join("llama-b12971-bin-win-cuda-13.1-x64.zip");
    assert_eq!(v["archives"]["items"][0]["bytes"], std::fs::metadata(&archive).unwrap().len(), "{v}");
    assert_eq!(v["unfinished_downloads"], serde_json::json!(["llama-b12971-bin-win-cpu-x64.zip"]), "{v}");
    let runs = listing(&v["runs"]["items"]);
    assert_eq!(runs.len(), 1, "one run older than the newest two: {v}");
    assert!(runs[0].ends_with("20260101-000000-llama_cpp"), "{runs:?}");
    assert_eq!(v["runs_in_use"], 0, "nothing says a run is alive: {v}");
    // a scan is read-only
    assert!(archive.is_file());
    assert!(dir.join("downloads").join("0123456789abcdef-llama-b12971-bin-win-cpu-x64.zip.part").is_file());
    assert!(dir.join("downloads").join("quarantine").join("bad.zip.1700000000.bad").is_file());
    assert_eq!(std::fs::read_dir(dir.join("runs")).unwrap().count(), 3);
}

#[test]
fn the_newest_runs_and_part_files_are_never_listed() {
    let dir = bookkeeping_library("newest");
    let o = plinth(&["cache", "scan", "--library", dir.to_str().unwrap(), "--keep", "2", "--json"]);
    let v = o.json();
    let runs = listing(&v["runs"]["items"]);
    assert!(!runs.iter().any(|r| r.ends_with("20260102-000000-llama_cpp") || r.ends_with("20260103-000000-llama_cpp")), "the newest two are not listed: {runs:?}");
    let archives = listing(&v["archives"]["items"]);
    assert!(!archives.iter().any(|a| a.ends_with(".part") || a.contains("quarantine")), "an unfinished download and quarantine/ are not listed: {archives:?}");
    // and a clean does not take them either
    let o = plinth(&["cache", "clean", "--library", dir.to_str().unwrap(), "--keep", "2", "--confirm", "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert!(dir.join("runs").join("20260102-000000-llama_cpp").is_dir() && dir.join("runs").join("20260103-000000-llama_cpp").is_dir());
    assert!(dir.join("downloads").join("0123456789abcdef-llama-b12971-bin-win-cpu-x64.zip.part").is_file());
    assert!(dir.join("downloads").join("quarantine").join("bad.zip.1700000000.bad").is_file());
}

#[test]
fn a_clean_without_confirm_refuses_and_deletes_nothing() {
    let dir = bookkeeping_library("refuses");
    let o = plinth(&["cache", "clean", "--library", dir.to_str().unwrap(), "--keep", "2", "--json"]);
    assert_eq!(o.code, 2, "a check said no: {}{}", o.stdout, o.stderr);
    assert_eq!(o.stdout.trim(), "", "with --json a failure prints nothing on stdout: {:?}", o.stdout);
    assert_eq!(o.error()["error"]["code"], "cache_needs_confirm", "{}", o.stderr);
    assert!(dir.join("downloads").join("llama-b12971-bin-win-cuda-13.1-x64.zip").is_file());
    assert!(dir.join("runs").join("20260101-000000-llama_cpp").is_dir());
}

#[test]
fn a_clean_deletes_exactly_what_the_scan_listed() {
    let dir = bookkeeping_library("clean");
    let scan = plinth(&["cache", "scan", "--library", dir.to_str().unwrap(), "--keep", "2", "--json"]).json();
    let o = plinth(&["cache", "clean", "--library", dir.to_str().unwrap(), "--keep", "2", "--confirm", "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["deleted"]["archives"], scan["archives"]["count"], "{v}");
    assert_eq!(v["deleted"]["runs"], scan["runs"]["count"], "{v}");
    assert_eq!(v["freed_bytes"], scan["deletable_bytes"], "{v}");
    assert_eq!(v["failed"], serde_json::json!([]), "{v}");
    assert!(!dir.join("downloads").join("llama-b12971-bin-win-cuda-13.1-x64.zip").exists(), "the archive the scan listed is gone");
    assert!(!dir.join("runs").join("20260101-000000-llama_cpp").exists(), "the run the scan listed is gone");
    // a second clean has nothing left and still succeeds
    let o = plinth(&["cache", "clean", "--library", dir.to_str().unwrap(), "--keep", "2", "--confirm", "--json"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["freed_bytes"], 0);
}
