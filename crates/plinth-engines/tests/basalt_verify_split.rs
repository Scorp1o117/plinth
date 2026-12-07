//! The split-tensor check (`src/basalt/verify_split.py`) proves, for every part of the source model, that the pack holds the halves
//! of each split tensor byte for byte, lists what it checked, and reconciles that list with the pack verifier's report. It refuses a
//! pack that does not hold what its GGUF holds, and only that: a layer group that is not whole and a Q6_K expert layer outside the
//! covered pairs are facts the engine may refuse at start, so they are warnings and the exit code stays 0.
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
    plinth_runtime::dialogs::no_system_error_dialogs();
    candidates.into_iter().find(|c| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false))
}

const NAMES: [&str; 3] = ["blk.0.ssm_beta_alpha.weight", "blk.1.ssm_beta_alpha.weight", "blk.2.ssm_beta_alpha.weight"];

struct Fixture {
    pack: PathBuf,
    parts: Vec<PathBuf>,
    dir: PathBuf,
}

/// A model of two parts. The first holds one ordinary tensor and no split one. The second holds the three split tensors
/// `blk.{0,1,2}.ssm_beta_alpha.weight` (4 rows of 8 bytes each). The pack stores each as two halves of 2 rows.
/// With `bad`, the pack lacks the second half of blk.1 and holds a damaged second half of blk.2; blk.0 is good either way.
fn fixture(dir: &Path, bad: bool) -> Fixture {
    let part1 = dir.join("m-00001.gguf");
    std::fs::write(&part1, [7u8; 8]).unwrap();
    std::fs::write(
        dir.join("m-00001.gguf.json"),
        serde_json::json!({ "data_start": 0, "tensors": [{ "name": "token_embd.weight", "shape": [8, 1], "offset": 0, "bytes": 8 }] }).to_string(),
    )
    .unwrap();
    let src: Vec<u8> = (0u8..96).collect();
    let part2 = dir.join("m-00002.gguf");
    std::fs::write(&part2, &src).unwrap();
    let tensors: Vec<_> = (0..3).map(|l| serde_json::json!({ "name": NAMES[l], "shape": [8, 4], "offset": 32 * l, "bytes": 32 })).collect();
    std::fs::write(dir.join("m-00002.gguf.json"), serde_json::json!({ "data_start": 0, "tensors": tensors }).to_string()).unwrap();

    let mut pack_bytes: Vec<u8> = Vec::new();
    let mut meta_tensors = serde_json::Map::new();
    for l in 0..3usize {
        for (half, name) in [(0usize, "ssm_beta"), (1, "ssm_alpha")] {
            if bad && l == 1 && half == 1 {
                continue; // the pack lacks this half
            }
            let mut bytes = src[32 * l + 16 * half..32 * l + 16 * half + 16].to_vec();
            if bad && l == 2 && half == 1 {
                bytes[3] ^= 0xff; // the pack holds a damaged half
            }
            meta_tensors.insert(
                format!("blk.{l}.{name}.weight"),
                serde_json::json!({ "offset": pack_bytes.len(), "bytes": 16, "shape": [8, 2], "type": 0 }),
            );
            pack_bytes.extend(bytes);
        }
    }
    let pack = dir.join("pack.model");
    std::fs::write(&pack, &pack_bytes).unwrap();
    std::fs::write(
        dir.join("pack.model.json"),
        serde_json::json!({
            "meta": { "gguf_kv": { "qwen4exp.block_count": 3, "qwen4exp.full_attention_interval": 4 }, "tensors": meta_tensors },
            "dense.index": "# name type offset bytes\n",
            "experts.layout": "2 14 12 0 0 14\n",
            "sections": { "dense": [0, 0], "gguf": [0, pack_bytes.len()] },
        })
        .to_string(),
    )
    .unwrap();
    Fixture { pack, parts: vec![part1, part2], dir: dir.to_path_buf() }
}

/// The verifier's printed report of the same pack, as `convert.py --verify` prints it.
fn report(dir: &Path, text: &str) -> PathBuf {
    let p = dir.join("verify.out");
    std::fs::write(&p, text).unwrap();
    p
}

fn nowhere_line(n: usize) -> String {
    format!("  FAIL {n} source tensors are nowhere in the pack: ['blk.0.ssm_beta_alpha.weight', 'blk.1.ssm_beta_alpha.weight', 'blk.2.ssm_beta_alpha.weight']\nverify: 1 problems in 3 s\n")
}

struct Run<'a> {
    parts: Option<&'a [PathBuf]>,
    report: Option<&'a Path>,
    expected: Option<&'a str>,
}

fn run(py: &str, fx: &Fixture, r: Run) -> (i32, serde_json::Value) {
    let converter = fx.dir.join("converter");
    std::fs::create_dir_all(&converter).unwrap();
    std::fs::write(converter.join("gguf_reader.py"), GGUF_READER).unwrap();
    std::fs::write(converter.join("model_file.py"), MODEL_FILE).unwrap();
    let script = fx.dir.join("verify_split.py");
    std::fs::write(&script, SCRIPT).unwrap();
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = Command::new(py);
    cmd.arg(&script).arg(&fx.pack);
    for p in r.parts.unwrap_or(&fx.parts) {
        cmd.arg(p);
    }
    cmd.env("PLINTH_BASALT_CONVERTER", &converter)
        .env("PLINTH_REQUIRE_WHOLE_GROUPS", "1")
        .env("PLINTH_COVERED_Q6K_PAIRS", "13/12")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env_remove("PLINTH_VERIFY_REPORT")
        .env_remove("PLINTH_SPLIT_EXPECTED");
    if let Some(rp) = r.report {
        cmd.env("PLINTH_VERIFY_REPORT", rp);
    }
    if let Some(e) = r.expected {
        cmd.env("PLINTH_SPLIT_EXPECTED", e);
    }
    let out = cmd.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    let json = serde_json::from_str(&text).unwrap_or_else(|e| panic!("no JSON ({e}): {text}\n{}", String::from_utf8_lossy(&out.stderr)));
    (out.status.code().unwrap_or(-1), json)
}

fn outcomes(json: &serde_json::Value) -> Vec<(String, u64, String)> {
    json["checked"].as_array().unwrap().iter().map(|e| (e["tensor"].as_str().unwrap().to_string(), e["part"].as_u64().unwrap(), e["outcome"].as_str().unwrap().to_string())).collect()
}

fn all_expected() -> String {
    NAMES.join(",")
}

#[test]
fn every_split_tensor_of_a_later_part_is_checked_and_reported_with_its_outcome() {
    let Some(py) = python() else {
        eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let fx = fixture(dir.path(), true);
    // the verifier (an older one) says all three are nowhere in the pack
    let rep = report(dir.path(), &nowhere_line(3));
    let (code, json) = run(&py, &fx, Run { parts: None, report: Some(&rep), expected: Some(&all_expected()) });
    assert_eq!(json["parts"], 2, "{json}");
    let got = outcomes(&json);
    // all three are in the second part (index 1); the first is good, the second lacks a half, the third has a damaged half
    assert_eq!(
        got,
        vec![
            (NAMES[0].to_string(), 1, "ok".to_string()),
            (NAMES[1].to_string(), 1, "half_missing".to_string()),
            (NAMES[2].to_string(), 1, "bytes_differ".to_string()),
        ],
        "{json}"
    );
    assert_eq!(json["checked_count"], 3);
    assert_eq!(json["problem_count"], 2, "{json}");
    assert_eq!(json["nowhere"]["derived"].as_array().unwrap().len(), 3, "none of the three is in the pack under its own name: {json}");
    assert_eq!(json["reconciled"], false, "two of the tensors the pack check let through are not proved: {json}");
    assert_eq!(code, 1, "{json}");
}

#[test]
fn when_every_half_is_good_the_two_lists_are_reconciled_and_the_check_passes() {
    let Some(py) = python() else {
        eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let fx = fixture(dir.path(), false);
    for (label, text) in [("an older verifier names them all as nowhere", nowhere_line(3).replace("1 problems", "1 problems")), ("a newer verifier finds them", "verify: OK in 3 s\n".to_string())] {
        let rep = report(dir.path(), &text);
        let (code, json) = run(&py, &fx, Run { parts: None, report: Some(&rep), expected: Some(&all_expected()) });
        assert_eq!(outcomes(&json).iter().filter(|(_, p, o)| *p == 1 && o == "ok").count(), 3, "{label}: {json}");
        assert_eq!(json["problem_count"], 0, "{label}: {json}");
        assert_eq!(json["reconciled"], true, "{label}: {json}");
        assert_eq!(json["matched"], 6);
        assert_eq!(code, 0, "{label}: {json}");
    }
}

#[test]
fn a_part_that_was_not_given_is_a_problem_because_the_models_own_list_names_its_tensors() {
    let Some(py) = python() else {
        eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let fx = fixture(dir.path(), false);
    let rep = report(dir.path(), "verify: OK in 3 s\n");
    // only the first part: nothing split is in it, and the model's list says three tensors exist
    let first_only = [fx.parts[0].clone()];
    let (code, json) = run(&py, &fx, Run { parts: Some(&first_only), report: Some(&rep), expected: Some(&all_expected()) });
    assert_eq!(code, 1, "{json}");
    assert!(json["problems"].as_array().unwrap().iter().any(|p| p.as_str().unwrap().contains("did not see it in the parts it read")), "{json}");
    assert_eq!(json["parts"], 1);
}

#[test]
fn a_report_that_does_not_add_up_or_is_missing_is_not_enough_to_pass() {
    let Some(py) = python() else {
        eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let fx = fixture(dir.path(), false);
    // the verifier counts five tensors it did not find; the split check finds three
    let rep = report(dir.path(), &nowhere_line(5));
    let (code, json) = run(&py, &fx, Run { parts: None, report: Some(&rep), expected: Some(&all_expected()) });
    assert_eq!((code, &json["reconciled"]), (1, &serde_json::Value::Bool(false)), "{json}");
    // no report at all, a report without its closing line, no list of the model's tensors
    let (code, json) = run(&py, &fx, Run { parts: None, report: None, expected: Some(&all_expected()) });
    assert_eq!((code, &json["reconciled"]), (1, &serde_json::Value::Bool(false)), "{json}");
    let cut = report(dir.path(), "tensors: 3 checked, 0 differ\n");
    let (code, json) = run(&py, &fx, Run { parts: None, report: Some(&cut), expected: Some(&all_expected()) });
    assert_eq!((code, &json["reconciled"]), (1, &serde_json::Value::Bool(false)), "{json}");
    let ok = report(dir.path(), "verify: OK in 3 s\n");
    let (code, json) = run(&py, &fx, Run { parts: None, report: Some(&ok), expected: None });
    assert_eq!(code, 1, "{json}");
    // a name the verifier lists that the split check does not know
    let odd = report(dir.path(), "  FAIL 3 source tensors are nowhere in the pack: ['blk.9.attn_q.weight']\nverify: 1 problems in 3 s\n");
    let (code, json) = run(&py, &fx, Run { parts: None, report: Some(&odd), expected: Some(&all_expected()) });
    assert_eq!((code, &json["reconciled"]), (1, &serde_json::Value::Bool(false)), "{json}");
}

#[test]
fn a_layer_group_and_a_q6_k_layer_are_warnings_and_the_check_still_passes() {
    let Some(py) = python() else {
        eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let fx = fixture(dir.path(), false);
    let rep = report(dir.path(), "verify: OK in 3 s\n");
    let (code, json) = run(&py, &fx, Run { parts: None, report: Some(&rep), expected: Some(&all_expected()) });
    assert_eq!(json["problem_count"], 0, "{json}");
    assert_eq!(json["warning_count"], 2, "3 layers is not whole groups of 4, and layer 2 has Q6_K outside the covered pairs: {json}");
    assert_eq!(code, 0, "{json}");
}
