//! The split-tensor check (`src/basalt/verify_split.py`) refuses a pack that does not hold what its GGUF holds, and only that.
//! A layer group that is not whole and a Q6_K expert layer outside the covered pairs are facts the engine may refuse at start;
//! Plinth offers every model with a warning, so the script prints them as warnings and exits 0.
//!
//! The converter's own `gguf_reader.py` / `model_file.py` are replaced by two small stand-ins that read a JSON side file, so the
//! fixtures are a few bytes. The script itself is the real one. The test needs a Python: `PLINTH_TEST_PYTHON`, else `python`
//! or `py` on the PATH; with none it says so and passes.

use std::path::{Path, PathBuf};
use std::process::Command;

const SCRIPT: &str = include_str!("../src/basalt/verify_split.py");

const GGUF_READER: &str = r#"
import json


class _T:
    def __init__(self, d):
        self.name = d["name"]
        self.shape = d["shape"]
        self.offset = d["offset"]
        self._bytes = d["bytes"]

    def expected_bytes(self):
        return self._bytes


class GGUFFile:
    def __init__(self, path):
        self.path = str(path)
        side = json.load(open(self.path + ".json"))
        self.data_start = side["data_start"]
        self.tensors = [_T(t) for t in side["tensors"]]
"#;

const MODEL_FILE: &str = r#"
import json


class ModelFile:
    def __init__(self, path):
        self.side = json.load(open(str(path) + ".json"))

    def read(self, name):
        v = self.side[name]
        return (json.dumps(v) if isinstance(v, dict) else v).encode("utf-8")

    def section(self, name):
        return tuple(self.side["sections"][name])
"#;

fn python() -> Option<String> {
    let mut candidates = Vec::new();
    if let Ok(p) = std::env::var("PLINTH_TEST_PYTHON") {
        candidates.push(p);
    }
    candidates.push("python".to_string());
    candidates.push("py".to_string());
    candidates.into_iter().find(|c| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false))
}

/// One merged tensor `blk.0.ssm_beta_alpha.weight` of 4 rows (8 bytes a row) in the source; the pack holds it as the halves
/// `ssm_beta` (rows 0..2) and `ssm_alpha` (rows 2..4). `damage` flips a byte of the second half.
fn fixture(dir: &Path, damage: bool, layers: u64) -> (PathBuf, PathBuf) {
    let source_bytes: Vec<u8> = (0u8..32).collect();
    let source = dir.join("source.gguf");
    std::fs::write(&source, &source_bytes).unwrap();
    std::fs::write(
        dir.join("source.gguf.json"),
        serde_json::json!({
            "data_start": 0,
            "tensors": [{ "name": "blk.0.ssm_beta_alpha.weight", "shape": [8, 4], "offset": 0, "bytes": 32 }],
        })
        .to_string(),
    )
    .unwrap();

    let mut pack_bytes = source_bytes.clone();
    if damage {
        pack_bytes[20] ^= 0xff;
    }
    let pack = dir.join("pack.model");
    std::fs::write(&pack, &pack_bytes).unwrap();
    let meta = serde_json::json!({
        "gguf_kv": { "qwen4exp.block_count": layers, "qwen4exp.full_attention_interval": 4 },
        "tensors": {
            "blk.0.ssm_beta.weight": { "offset": 0, "bytes": 16, "shape": [8, 2], "type": 0 },
            "blk.0.ssm_alpha.weight": { "offset": 16, "bytes": 16, "shape": [8, 2], "type": 0 },
        },
    });
    // the experts of layer 3 are Q6_K (type 14) up and gate, Q4_K (12) down; layer 3 is not among the covered pairs
    std::fs::write(
        dir.join("pack.model.json"),
        serde_json::json!({
            "meta": meta,
            "dense.index": "# name type offset bytes\n",
            "experts.layout": "3 14 12 0 0 14\n",
            "sections": { "dense": [0, 0], "gguf": [0, pack_bytes.len()] },
        })
        .to_string(),
    )
    .unwrap();
    (pack, source)
}

fn run(py: &str, dir: &Path, pack: &Path, source: &Path) -> (i32, serde_json::Value) {
    let converter = dir.join("converter");
    std::fs::create_dir_all(&converter).unwrap();
    std::fs::write(converter.join("gguf_reader.py"), GGUF_READER).unwrap();
    std::fs::write(converter.join("model_file.py"), MODEL_FILE).unwrap();
    let script = dir.join("verify_split.py");
    std::fs::write(&script, SCRIPT).unwrap();
    let out = Command::new(py)
        .arg(&script)
        .arg(pack)
        .arg(source)
        .env("PLINTH_BASALT_CONVERTER", &converter)
        .env("PLINTH_REQUIRE_WHOLE_GROUPS", "1")
        .env("PLINTH_COVERED_Q6K_PAIRS", "13/12")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let json = serde_json::from_str(&text).unwrap_or_else(|e| panic!("no JSON ({e}): {text}\n{}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap_or(-1), json)
}

#[test]
fn a_layer_group_and_a_q6_k_layer_are_warnings_and_the_check_still_passes() {
    let Some(py) = python() else {
        eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (pack, source) = fixture(dir.path(), false, 42);
    let (code, json) = run(&py, dir.path(), &pack, &source);
    assert_eq!(json["matched"], 2, "both halves hold the source rows: {json}");
    assert_eq!(json["problem_count"], 0, "{json}");
    assert_eq!(json["warning_count"], 2, "42 layers is not whole groups of 4, and layer 3 has Q6_K outside the covered pairs: {json}");
    assert_eq!(code, 0, "{json}");
}

#[test]
fn a_pack_whose_half_differs_from_the_source_rows_is_still_refused() {
    let Some(py) = python() else {
        eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let (pack, source) = fixture(dir.path(), true, 42);
    let (code, json) = run(&py, dir.path(), &pack, &source);
    assert_eq!(json["problem_count"], 1, "{json}");
    assert_eq!(json["byte_mismatch"], 1, "{json}");
    assert_eq!(code, 1, "{json}");
}
