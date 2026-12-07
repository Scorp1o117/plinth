//! `plinth engine get-pack basalt --dry-run`: the plan of the native Basalt pack, its guards, and that it writes and records
//! nothing. The base pack is optional (a local one is checked read-only); no real download is made here.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use plinth_engines::basalt::native_pack;
use serde_json::{json, Value};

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
    let r = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("get-pack-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&r);
    std::fs::create_dir_all(&r).unwrap();
    r
}

fn run(root: &Path, args: &[&str], budget: Option<&str>) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(["engine", "get-pack", "basalt", "--library"]).arg(root.join("lib")).args(args).arg("--json");
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", root.join("no-app-data"));
    if let Some(b) = budget {
        c.env("PLINTH_MAX_NEW_BYTES", b);
    }
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// Nothing under the library was written by a dry run: no pack, no official folder, no digest record, no download state.
fn wrote_nothing(lib: &Path) -> bool {
    let official = lib.join("official");
    let digests = lib.join("derived").join(".model-digests.json");
    let downloads = lib.join("downloads");
    !official.exists() && !digests.exists() && !downloads.exists()
}

#[test]
fn the_plan_of_the_native_pack_is_the_full_download_and_the_dry_run_writes_nothing() {
    let r = root("full");
    let lib = r.join("lib");
    let o = run(&r, &["--dry-run"], None);
    assert_eq!(o.code, 0, "{} {}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["dry_run"], json!(true));
    assert_eq!(v["writes_nothing"], json!(true));
    assert_eq!(v["ok"], json!(true));
    assert_eq!(v["plan"]["route"], json!("full"));
    assert_eq!(v["plan"]["download_bytes"], json!(native_pack::SIZE_BYTES));
    assert_eq!(v["plan"]["write_bytes"], json!(0));
    assert_eq!(v["plan"]["sha256"], json!(native_pack::SHA256));
    assert_eq!(v["plan"]["file"], json!(native_pack::FILE));
    assert_eq!(v["plan"]["repo"], json!(native_pack::REPO));
    assert_eq!(v["plan"]["patch"]["chunks"], json!(native_pack::PATCH_CHUNKS));
    assert!(v["guards"]["disk"]["free_bytes"].as_u64().is_some());
    assert!(wrote_nothing(&lib), "a dry run writes nothing under {}", lib.display());
}

#[test]
fn a_budget_below_the_pack_refuses_the_plan_and_still_writes_nothing() {
    let r = root("budget");
    let lib = r.join("lib");
    let o = run(&r, &["--dry-run"], Some("1000000"));
    assert_eq!(o.code, 2, "a guard refuses: {} {}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["ok"], json!(false));
    assert_eq!(v["guards"]["budget"]["enough"], json!(false));
    assert!(wrote_nothing(&lib));
}

#[test]
fn a_local_base_pack_that_is_not_the_official_one_is_refused_and_writes_nothing() {
    let r = root("base");
    let lib = r.join("lib");
    let base = r.join("not-the-base.basalt");
    std::fs::write(&base, b"a small file that is not the official base pack").unwrap();
    let o = run(&r, &["--dry-run", "--base", base.to_str().unwrap()], None);
    assert_eq!(o.code, 2, "{} {}", o.stdout, o.stderr);
    assert_eq!(o.error_code(), "core_hash_mismatch");
    assert!(o.stdout.trim().is_empty(), "no result object for a refused dry run: {}", o.stdout);
    assert!(wrote_nothing(&lib));
    assert!(base.exists(), "the base is only read");
}

