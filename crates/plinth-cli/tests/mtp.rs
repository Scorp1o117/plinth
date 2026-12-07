//! `plinth models mtp-check` / `mtp-upgrade`: with the pinned table empty (the coordinates are not published yet), any file is
//! "not ours", the upgrade's dry run refuses it and writes nothing. The flow with a pinned tier is covered by the engines tests
//! (`plinth_engines::mtp::tests`), which build a fixture shard and patch.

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

    fn error_code(&self) -> String {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in a JSON object ({e}): {:?}", self.stderr));
        v["error"]["code"].as_str().unwrap_or_default().to_string()
    }
}

fn root(name: &str) -> PathBuf {
    let r = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("mtp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&r);
    std::fs::create_dir_all(&r).unwrap();
    r
}

/// A small file where a library keeps a model, with a name a tier would use.
fn shard(root: &Path) -> (PathBuf, PathBuf) {
    let lib = root.join("lib");
    let path = lib.join("models").join("SC117").join("demo").join("main").join("demo-00001-of-00001.gguf");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, vec![7u8; 4096]).unwrap();
    (lib, path)
}

fn run(root: &Path, args: &[&str]) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(["models"]).args(args).arg("--json");
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", root.join("no-app-data"));
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// Nothing the MTP commands could write was created: no download, no journal, no temp copy.
fn wrote_nothing(lib: &Path) -> bool {
    !lib.join("downloads").exists() && !lib.join("derived").join(".model-digests.json").exists()
}

#[test]
fn mtp_check_reports_a_file_that_is_not_a_pinned_shard_and_reads_nothing() {
    let r = root("check");
    let (lib, path) = shard(&r);
    let o = run(&r, &["mtp-check", path.to_str().unwrap(), "--library", lib.to_str().unwrap()]);
    assert_eq!(o.code, 0, "stderr: {}", o.stderr);
    let v = o.json();
    let row = &v["models"][0];
    assert_eq!(row["state"], "not_ours");
    assert_eq!(row["path"], path.display().to_string());
    assert!(row["tier"].is_null(), "no tier is pinned yet: {row}");
    assert!(wrote_nothing(&lib), "a read-only check wrote under the library");
}

#[test]
fn the_upgrade_dry_run_refuses_a_file_without_a_pinned_tier_and_writes_nothing() {
    let r = root("upgrade");
    let (lib, path) = shard(&r);
    let o = run(&r, &["mtp-upgrade", path.to_str().unwrap(), "--library", lib.to_str().unwrap()]);
    assert_ne!(o.code, 0, "a file no tier names cannot be upgraded");
    assert_eq!(o.error_code(), "unsupported", "stderr: {}", o.stderr);
    assert!(o.stderr.contains("nothing to upgrade"), "stderr: {}", o.stderr);
    assert!(wrote_nothing(&lib), "the dry run wrote under the library");
}

#[test]
fn mtp_check_without_a_model_lists_the_library_and_says_nothing_about_other_files() {
    let r = root("list");
    let (lib, _path) = shard(&r);
    let o = run(&r, &["mtp-check", "--library", lib.to_str().unwrap()]);
    assert_eq!(o.code, 0, "stderr: {}", o.stderr);
    let v = o.json();
    assert_eq!(v["models"].as_array().map(|a| a.len()), Some(0), "no pinned tier, so no row: {v}");
    assert!(wrote_nothing(&lib));
}
