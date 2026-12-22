//! Review regression tests for NInfer registration and caller-relative paths.
//! No real engine is executed and nothing is downloaded.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::Value;

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {}\nstderr: {}",
                self.stdout, self.stderr
            )
        })
    }
}

fn root(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("ninfer-review-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn plinth(cwd: &Path, args: &[&str]) -> Out {
    let output = Command::new(env!("CARGO_BIN_EXE_plinth"))
        .current_dir(cwd)
        .args(args)
        .env("PLINTH_DATA_DIR", cwd.join("no-app-data"))
        .env_remove("PLINTH_ENGINE_SCAN")
        .env_remove("PLINTH_NINFER_DIR")
        .output()
        .unwrap();
    Out {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn import(cwd: &Path, library: &Path, scan: &str) -> Out {
    plinth(
        cwd,
        &[
            "engine",
            "import",
            "--library",
            library.to_str().unwrap(),
            "--engine",
            "ninfer",
            "--scan",
            scan,
            "--json",
        ],
    )
}

fn write_model(path: &Path) {
    let directory = serde_json::json!({
        "components": {"text": {"config": {"model_type": "qwen3_5", "max_position_embeddings": 32768}}},
        "objects": [{"id": "weights", "kind": "resource", "encoding": "raw", "offset": 0, "bytes": 32}],
        "bindings": {}, "uses": [], "files": [{"path": null, "payload_bytes": 32}],
        "metadata": {"name": "Relative path demo"}
    });
    let json = serde_json::to_vec(&directory).unwrap();
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"NINFER\0\x03");
    bytes.extend_from_slice(&(json.len() as u64).to_le_bytes());
    bytes.extend_from_slice(&[3u8; 16]);
    bytes.extend_from_slice(&json);
    bytes.resize(bytes.len().div_ceil(4096) * 4096, 0);
    bytes.resize(bytes.len() + 32, 7);
    std::fs::write(path, bytes).unwrap();
}

#[test]
fn same_name_import_conflicts_sequentially_and_in_a_batch_without_touching_sources() {
    let r = root("slots");
    let lib = r.join("library");
    let a = r.join("a");
    let b = r.join("b");
    for dir in [&a, &b] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("ninfer-serve.exe"),
            dir.file_name().unwrap().to_string_lossy().as_bytes(),
        )
        .unwrap();
    }
    let first = import(&r, &lib, "a");
    assert_eq!(first.code, 0, "{}\n{}", first.stdout, first.stderr);
    let second = import(&r, &lib, "b");
    assert_ne!(second.code, 0);
    assert!(
        second.stderr.contains("ImportConflict") || second.stderr.contains("already references"),
        "{}",
        second.stderr
    );
    let again = import(&r, &lib, "a");
    assert_eq!(
        again.code, 0,
        "reimporting the same file is idempotent: {}",
        again.stderr
    );
    assert_eq!(again.json()["imported"].as_array().unwrap().len(), 1);

    let receipt = lib.join("engines/ninfer/local-cuda13/engine.json");
    let registered: Value = serde_json::from_slice(&std::fs::read(receipt).unwrap()).unwrap();
    assert_eq!(
        Path::new(registered["server_exe"].as_str().unwrap()),
        a.join("ninfer-serve.exe")
    );
    assert_eq!(std::fs::read(a.join("ninfer-serve.exe")).unwrap(), b"a");
    assert_eq!(std::fs::read(b.join("ninfer-serve.exe")).unwrap(), b"b");

    let batch_lib = r.join("batch-library");
    let batch = import(&r, &batch_lib, ".");
    assert_eq!(
        batch.code, 1,
        "a partial batch has exit 1: {}\n{}",
        batch.stdout, batch.stderr
    );
    let json = batch.json();
    assert_eq!(json["imported"].as_array().unwrap().len(), 1);
    assert_eq!(json["conflicts"].as_array().unwrap().len(), 1);
    assert_eq!(
        json["failed"].as_array().unwrap().len(),
        1,
        "batch conflicts are also summarized as failures: {json}"
    );
    assert_eq!(std::fs::read(a.join("ninfer-serve.exe")).unwrap(), b"a");
    assert_eq!(std::fs::read(b.join("ninfer-serve.exe")).unwrap(), b"b");
}

#[test]
fn relative_scan_and_model_paths_keep_the_callers_working_directory() {
    let r = root("relative");
    let lib = r.join("library");
    std::fs::create_dir_all(r.join("engine")).unwrap();
    std::fs::create_dir_all(r.join("models")).unwrap();
    std::fs::write(r.join("engine/ninfer-serve.exe"), b"placeholder").unwrap();
    write_model(&r.join("models/demo.ninfer"));

    let imported = import(&r, &lib, "engine");
    assert_eq!(imported.code, 0, "{}\n{}", imported.stdout, imported.stderr);
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(lib.join("engines/ninfer/local-cuda13/engine.json")).unwrap(),
    )
    .unwrap();
    assert!(Path::new(receipt["server_exe"].as_str().unwrap()).is_absolute());

    // The model and executable live in different folders. Preparing from the caller's cwd
    // must not reinterpret models/demo.ninfer relative to the engine's bin_dir.
    let prepared = plinth(
        &r,
        &[
            "engine",
            "prepare",
            "models/demo.ninfer",
            "--library",
            lib.to_str().unwrap(),
            "--engine",
            "ninfer",
            "--plan-only",
            "--json",
        ],
    );
    assert_eq!(prepared.code, 0, "{}\n{}", prepared.stdout, prepared.stderr);
    assert_eq!(prepared.json()["model"]["name"], "demo");

    // On a machine that can start NInfer, the complete launch preview proves that the final
    // spec also carries the absolute entry path. The prepare assertion above covers all hosts.
    let preview = plinth(
        &r,
        &[
            "run",
            "models/demo.ninfer",
            "--library",
            lib.to_str().unwrap(),
            "--engine",
            "ninfer",
            "--dry-run",
            "--json",
        ],
    );
    if preview.code == 0 {
        let expected = format!("{}/demo.ninfer", r.join("models").display());
        let document = preview.json();
        let command = document["command_line"].as_str().unwrap_or_default();
        assert!(command.contains(&expected), "{document}");
    } else {
        assert!(
            preview.stderr.contains("cannot be started on this PC"),
            "{}\n{}",
            preview.stdout,
            preview.stderr
        );
    }
}
