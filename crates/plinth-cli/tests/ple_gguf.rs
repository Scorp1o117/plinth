//! `--ple-gguf` (issue #62): Strata's PLE table file chosen by the person, on `run` (preview) and
//! `engine prepare --plan-only`.
//!
//! A single-file GGUF with no `per_layer_token_embd.weight` of its own: without the flag the plan
//! is refused naming the expected shard; with a chosen file that really holds the tensor the plan
//! names it as the `--ple-gguf` input; with a file that does not hold it (or does not exist) the
//! plan is refused before anything is converted. The engines are fakes (Python tools, no engine
//! started); a PC that cannot start Strata at all skips the run preview, as the other previews do.
//!
//! Downloader-renamed shards (issue #81) pair the same way: a model whose second shard is
//! `...-00002-of-00002-2.gguf` opens whole, renames and all.
//!
//! A model that has no per-layer table at all (issue #165: a `qwen35` header) is planned and
//! previewed without a `--ple-gguf` input instead of being refused; only a `qwen4exp` file, whose
//! first layer really has the table, is still refused when no part of it holds one.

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
    fn error_message(&self) -> String {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in a JSON object ({e}): {:?}", self.stderr));
        v["error"]["message"].as_str().unwrap_or_default().to_string()
    }
}

/// A minimal GGUF header: architecture, a block count, the given tensors, and padding.
fn gguf(path: &Path, tensors: &[&str]) {
    gguf_arch(path, "qwen4exp", tensors)
}

/// [`gguf`] with the architecture the header declares (issue #165 uses `qwen35`).
fn gguf_arch(path: &Path, arch: &str, tensors: &[&str]) {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend((tensors.len() as u64).to_le_bytes());
    b.extend(2u64.to_le_bytes());
    s(&mut b, "general.architecture");
    b.extend(8u32.to_le_bytes());
    s(&mut b, arch);
    s(&mut b, &format!("{arch}.block_count"));
    b.extend(4u32.to_le_bytes());
    b.extend(41u32.to_le_bytes());
    for t in tensors {
        s(&mut b, t);
        b.extend(2u32.to_le_bytes());
        b.extend(4u64.to_le_bytes());
        b.extend(4u64.to_le_bytes());
        b.extend(0u32.to_le_bytes());
        b.extend(0u64.to_le_bytes());
    }
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![7u8; 64]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

fn root(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ple-gguf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn plinth(args: &[&str], scratch: &Path) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args).arg("--json");
    for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN", "PLINTH_MAX_NEW_BYTES"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", scratch.join("no-app-data"));
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// A library with a fake Strata build (Python may be a stub path; `prepare --plan-only` reads the
/// control's tool hashes, so `python` in the build record is never run).
fn library_with_build(root: &Path) -> PathBuf {
    let lib = root.join("lib");
    let build = lib.join("engines").join("strata").join("0.1.74-cuda13");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::write(build.join("strata-q4-lite.exe"), b"exe").unwrap();
    let ctl = root.join("ctl-strata");
    std::fs::create_dir_all(ctl.join("tools")).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    for t in ["strata_tokenizer.py", "qwen4_split_gguf.py", "iq_pack.py", "make_profile.py"] {
        std::fs::write(ctl.join("tools").join(t), format!("# {t}")).unwrap();
    }
    std::fs::write(ctl.join("serve").join("server.py"), "# strata").unwrap();
    // the build's Python is only checked for existence at plan time (`prepare --plan-only` runs nothing)
    std::fs::write(root.join("python.exe"), b"stub").unwrap();
    std::fs::write(
        build.join("engine.json"),
        serde_json::json!({
            "engine": "strata", "version": "0.1.74", "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "",
            "components": { "python": root.join("python.exe").to_string_lossy(), "control_dir": ctl.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(build.join("derived-identity.json"), serde_json::json!({ "control_version": "strata-control 0.1.74" }).to_string()).unwrap();
    lib
}

/// A standalone PLE table: one Q8_0 [128, 2] tensor filling its data section exactly (272 bytes).
fn ple_table(path: &Path) {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(1u64.to_le_bytes());
    b.extend(0u64.to_le_bytes());
    s(&mut b, "per_layer_token_embd.weight");
    b.extend(2u32.to_le_bytes());
    b.extend(128u64.to_le_bytes());
    b.extend(2u64.to_le_bytes());
    b.extend(8u32.to_le_bytes());
    b.extend(0u64.to_le_bytes());
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![7u8; 128 / 32 * 34 * 2]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

/// A valid chosen PLE table (holds the tensor) kept in its own folder.
fn chosen_ple(root: &Path) -> PathBuf {
    let p = root.join("elsewhere").join("Qwen4-35B-A3B-PLE-Q4.gguf");
    ple_table(&p);
    p
}

#[test]
fn engine_prepare_plan_only_accepts_a_chosen_ple_file_and_refuses_one_without_the_tensor() {
    let r = root("prepare");
    let lib = library_with_build(&r);
    // a single-file model with no table of its own
    let model = r.join("model");
    std::fs::create_dir_all(&model).unwrap();
    gguf(&model.join("single.gguf"), &["blk.0.attn_q.weight"]);
    let ple = chosen_ple(&r);

    let single = model.join("single.gguf");
    let prepare = |extra: &[&str]| {
        let mut a: Vec<&str> = vec!["engine", "prepare", single.to_str().unwrap(), "--engine", "strata", "--plan-only", "--library", lib.to_str().unwrap()];
        a.extend(extra.iter().copied());
        plinth(&a, &r)
    };

    // without the flag: refused, naming the expected shard and where the table usually is
    let o = prepare(&[]);
    assert_ne!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    assert_eq!(o.error_code(), "strata_no_ple_source", "{}", o.stderr);
    assert!(o.error_message().contains("single-00002-of-00002.gguf") && o.error_message().contains("last shard"), "{}", o.stderr);
    assert!(!lib.join("derived").exists(), "nothing was converted or stamped");

    // with the chosen file: the plan names it as the --ple-gguf input
    let o = prepare(&["--ple-gguf", ple.to_str().unwrap()]);
    assert_eq!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    let steps = o.json()["steps"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n");
    assert!(steps.contains("Qwen4-35B-A3B-PLE-Q4.gguf") && steps.contains("--ple-gguf"), "the plan names the chosen table: {steps}");

    // a chosen file without the tensor: refused the same way, before any conversion
    let bad = model.join("not-a-ple.gguf");
    gguf(&bad, &["blk.0.attn_q.weight"]);
    let o = prepare(&["--ple-gguf", bad.to_str().unwrap()]);
    assert_ne!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    assert_eq!(o.error_code(), "strata_no_ple_source", "{}", o.stderr);
    assert!(o.error_message().contains("not-a-ple.gguf"), "{}", o.stderr);
    assert!(!lib.join("derived").exists(), "nothing was converted");

    // a missing chosen file: refused, not passed on
    let gone = r.join("gone.gguf");
    let o = prepare(&["--ple-gguf", gone.to_str().unwrap()]);
    assert_ne!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    assert_eq!(o.error_code(), "strata_no_ple_source", "{}", o.stderr);
}

#[test]
fn run_preview_with_a_chosen_ple_file_names_it_on_the_command_line() {
    let r = root("run");
    let lib = library_with_build(&r);
    let model = r.join("model");
    std::fs::create_dir_all(&model).unwrap();
    gguf(&model.join("single.gguf"), &["blk.0.attn_q.weight"]);
    let ple = chosen_ple(&r);

    let single = model.join("single.gguf");
    let run = |extra: &[&str]| {
        let mut a: Vec<&str> = vec!["run", single.to_str().unwrap(), "--engine", "strata", "--dry-run", "--library", lib.to_str().unwrap()];
        a.extend(extra.iter().copied());
        plinth(&a, &r)
    };

    // without the flag the preview is refused (or the PC cannot start Strata at all: then every
    // Strata preview is refused the same way and the flag's effect is covered by prepare above)
    let o = run(&[]);
    if o.code != 0 && o.stderr.contains("cannot be started on this PC") {
        eprintln!("this PC cannot start Strata: the run preview is covered by the engine-level tests instead");
        return;
    }
    assert_ne!(o.code, 0, "no PLE source: {:?}\n{}", o.stdout, o.stderr);
    assert_eq!(o.error_code(), "strata_no_ple_source", "{}", o.stderr);

    // with the flag: the preview's plan steps name the chosen file; nothing is converted
    let o = run(&["--ple-gguf", ple.to_str().unwrap()]);
    assert_eq!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    let v = o.json();
    let text = serde_json::to_string(&v).unwrap();
    assert!(text.contains("Qwen4-35B-A3B-PLE-Q4.gguf") && text.contains("--ple-gguf"), "the preview names the chosen table: {text}");
    assert!(!lib.join("derived").exists(), "a preview converts nothing");
}

#[test]
fn a_qwen35_model_is_planned_and_previewed_without_a_ple_table() {
    // issue #165: the reporter's file declares qwen35 and holds no per_layer_token_embd.weight, so there is nothing to pass
    let r = root("qwen35");
    let lib = library_with_build(&r);
    let model = r.join("model");
    std::fs::create_dir_all(&model).unwrap();
    let single = model.join("Qwen3.8-27B-Heretic-Q4_K_M.gguf");
    gguf_arch(&single, "qwen35", &["blk.0.attn_q.weight"]);
    let single = single.to_str().unwrap();

    // the plan: not refused, and it says the model is given to Strata without a table
    let o = plinth(&["engine", "prepare", single, "--engine", "strata", "--plan-only", "--library", lib.to_str().unwrap()], &r);
    assert_eq!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    let steps = o.json()["steps"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n");
    assert!(!steps.contains("--ple-gguf"), "the plan names no PLE table: {steps}");
    assert!(steps.contains("qwen35"), "the plan says the header declares no table: {steps}");
    assert!(!lib.join("derived").exists(), "a plan-only converts nothing");

    // the preview: the same plan, and the engine's own arguments carry no --ple-gguf either
    let o = plinth(&["run", single, "--engine", "strata", "--dry-run", "--library", lib.to_str().unwrap()], &r);
    if o.code != 0 && o.stderr.contains("cannot be started on this PC") {
        eprintln!("this PC cannot start Strata: the preview is covered by the engine-level tests instead");
        return;
    }
    assert_eq!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    let text = serde_json::to_string(&o.json()).unwrap();
    assert!(!text.contains("--ple-gguf"), "the preview passes no table: {text}");
    assert!(!lib.join("derived").exists(), "a preview converts nothing");

    // the contrast: the same shape with a qwen4exp header and no table is still refused, naming the shard expected
    let q4 = model.join("q4exp.gguf");
    gguf(&q4, &["blk.0.attn_q.weight"]);
    let o = plinth(&["engine", "prepare", q4.to_str().unwrap(), "--engine", "strata", "--plan-only", "--library", lib.to_str().unwrap()], &r);
    assert_ne!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    assert_eq!(o.error_code(), "strata_no_ple_source", "{}", o.stderr);
}

#[test]
fn a_downloader_renamed_second_shard_opens_as_one_model() {
    let r = root("renamed");
    let lib = library_with_build(&r);
    // issue #81: shard 1 in place, shard 2 saved by IDM as ...-00002-of-00002-2.gguf
    let model = r.join("model");
    std::fs::create_dir_all(&model).unwrap();
    gguf(&model.join("set-00001-of-00002.gguf"), &["blk.0.attn_q.weight"]);
    ple_table(&model.join("set-00002-of-00002-2.gguf"));
    let o = plinth(
        &["engine", "prepare", model.join("set-00001-of-00002.gguf").to_str().unwrap(), "--engine", "strata", "--plan-only", "--library", lib.to_str().unwrap()],
        &r,
    );
    assert_eq!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["model"]["parts"], 2, "the renamed shard pairs: {v}");
    let steps = v["steps"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n");
    assert!(steps.contains("set-00002-of-00002-2.gguf") && steps.contains("--ple-gguf"), "the renamed shard is the PLE input: {steps}");
}

// ---- item 429 step B: a differently named pure PLE table may fill only the missing last split piece, when the headers prove it ----

fn gguf_str(out: &mut Vec<u8>, v: &str) {
    out.extend((v.len() as u64).to_le_bytes());
    out.extend(v.as_bytes());
}

fn gguf_kv_str(out: &mut Vec<u8>, k: &str, v: &str) {
    gguf_str(out, k);
    out.extend(8u32.to_le_bytes());
    gguf_str(out, v);
}

fn gguf_kv_u32(out: &mut Vec<u8>, k: &str, v: u32) {
    gguf_str(out, k);
    out.extend(4u32.to_le_bytes());
    out.extend(v.to_le_bytes());
}

fn gguf_kv_u32_array(out: &mut Vec<u8>, k: &str, vs: &[u32]) {
    gguf_str(out, k);
    out.extend(9u32.to_le_bytes());
    out.extend(4u32.to_le_bytes());
    out.extend((vs.len() as u64).to_le_bytes());
    for v in vs {
        out.extend(v.to_le_bytes());
    }
}

fn gguf_tensor(out: &mut Vec<u8>, name: &str, dims: &[u64], ty: u32, offset: u64) {
    gguf_str(out, name);
    out.extend((dims.len() as u32).to_le_bytes());
    for d in dims {
        out.extend(d.to_le_bytes());
    }
    out.extend(ty.to_le_bytes());
    out.extend(offset.to_le_bytes());
}

fn split_main(path: &Path, tensors_total: Option<u32>, ple_meta: bool, split_no: u32, split_count: u32) {
    let mut kvs = Vec::new();
    gguf_kv_str(&mut kvs, "general.architecture", "qwen4exp");
    gguf_kv_u32(&mut kvs, "qwen4exp.block_count", 41);
    let mut kv_count = 2u64;
    if ple_meta {
        gguf_kv_u32(&mut kvs, "qwen4exp.embedding_length", 2048);
        gguf_kv_u32(&mut kvs, "qwen4exp.embedding_length_per_layer_input", 128);
        gguf_kv_u32_array(&mut kvs, "qwen4exp.ple.head_offsets", &[0, 10, 20]);
        gguf_kv_u32_array(&mut kvs, "qwen4exp.ple.head_vocab_sizes", &[10, 10, 10]);
        kv_count += 4;
    }
    gguf_kv_u32(&mut kvs, "split.no", split_no);
    gguf_kv_u32(&mut kvs, "split.count", split_count);
    kv_count += 2;
    if let Some(t) = tensors_total {
        gguf_kv_u32(&mut kvs, "split.tensors.count", t);
        kv_count += 1;
    }
    let mut tensors = Vec::new();
    gguf_tensor(&mut tensors, "blk.0.attn_q.weight", &[4, 4], 0, 0);
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(1u64.to_le_bytes());
    b.extend(kv_count.to_le_bytes());
    b.extend(kvs);
    b.extend(tensors);
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![9u8; 64]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

/// A pure PLE table (Q8_0 [128, rows]) whose data fills the data section exactly, with optional split keys.
fn split_ple(path: &Path, ne0: u64, rows: u64, split: Option<(u32, u32, u32)>, fill: u8) {
    let mut kvs = Vec::new();
    if let Some((no, count, tensors)) = split {
        gguf_kv_u32(&mut kvs, "split.no", no);
        gguf_kv_u32(&mut kvs, "split.count", count);
        gguf_kv_u32(&mut kvs, "split.tensors.count", tensors);
    }
    let mut tensors = Vec::new();
    gguf_tensor(&mut tensors, "per_layer_token_embd.weight", &[ne0, rows], 8, 0);
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(1u64.to_le_bytes());
    b.extend(if split.is_some() { 3u64 } else { 0u64 }.to_le_bytes());
    b.extend(kvs);
    b.extend(tensors);
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![fill; (ne0 / 32 * 34 * rows) as usize]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

fn last_error(o: &Out) -> Value {
    let last = o.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in JSON ({e}): {:?}", o.stderr));
    v["error"].clone()
}

/// First shard of a two-part Qwen4 split whose header has no per-layer input width and a zero geometry denominator
/// (`ngram_size = 1`), so proving the width would divide by zero if the check were done eagerly.
fn split_main_zero_denominator(path: &Path) {
    let mut kvs = Vec::new();
    gguf_kv_str(&mut kvs, "general.architecture", "qwen4exp");
    gguf_kv_u32(&mut kvs, "qwen4exp.block_count", 41);
    gguf_kv_u32(&mut kvs, "qwen4exp.embedding_length", 2048);
    gguf_kv_u32(&mut kvs, "qwen4exp.ple.ngram_size", 1);
    gguf_kv_u32(&mut kvs, "qwen4exp.ple.heads_per_ngram", 1);
    gguf_kv_u32_array(&mut kvs, "qwen4exp.ple.head_offsets", &[0, 10, 20]);
    gguf_kv_u32_array(&mut kvs, "qwen4exp.ple.head_vocab_sizes", &[10, 10, 10]);
    gguf_kv_u32(&mut kvs, "split.no", 0);
    gguf_kv_u32(&mut kvs, "split.count", 2);
    gguf_kv_u32(&mut kvs, "split.tensors.count", 2);
    let mut tensors = Vec::new();
    gguf_tensor(&mut tensors, "blk.0.attn_q.weight", &[4, 4], 0, 0);
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(1u64.to_le_bytes());
    b.extend(10u64.to_le_bytes());
    b.extend(kvs);
    b.extend(tensors);
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![3u8; 64]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

/// First shard of a two-part Qwen4 split that already holds its PLE tensor plus an ordinary weight; the missing
/// second part holds one ordinary weight (`total_tensors` is 3).
fn split_main_with_present_ple(path: &Path, total_tensors: u32) {
    let mut kvs = Vec::new();
    gguf_kv_str(&mut kvs, "general.architecture", "qwen4exp");
    gguf_kv_u32(&mut kvs, "qwen4exp.block_count", 41);
    gguf_kv_u32(&mut kvs, "qwen4exp.embedding_length", 2048);
    gguf_kv_u32(&mut kvs, "qwen4exp.embedding_length_per_layer_input", 128);
    gguf_kv_u32_array(&mut kvs, "qwen4exp.ple.head_offsets", &[0, 10, 20]);
    gguf_kv_u32_array(&mut kvs, "qwen4exp.ple.head_vocab_sizes", &[10, 10, 10]);
    gguf_kv_u32(&mut kvs, "split.no", 0);
    gguf_kv_u32(&mut kvs, "split.count", 2);
    gguf_kv_u32(&mut kvs, "split.tensors.count", total_tensors);
    let mut tensors = Vec::new();
    gguf_tensor(&mut tensors, "blk.0.attn_q.weight", &[4, 4], 0, 0);
    gguf_tensor(&mut tensors, "per_layer_token_embd.weight", &[128, 32], 8, 64);
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(2u64.to_le_bytes());
    b.extend(9u64.to_le_bytes());
    b.extend(kvs);
    b.extend(tensors);
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![1u8; 64]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

#[test]
fn engine_prepare_plan_only_pairs_a_missing_last_shard_only_with_a_proven_compatible_ple() {
    let r = root("step-b-prepare");
    let lib = library_with_build(&r);
    let model = r.join("model");
    let main = model.join("set-00001-of-00002.gguf");
    split_main(&main, Some(2), true, 0, 2);
    let ple = r.join("elsewhere").join("Qwen4-35B-A3B-UD-Q6_K_XL-00002-of-00002.gguf");
    split_ple(&ple, 128, 32, Some((1, 2, 2)), 7);
    let prepare = |extra: &[&str], engine: &str| {
        let mut a: Vec<&str> = vec!["engine", "prepare", main.to_str().unwrap(), "--engine", engine, "--plan-only", "--library", lib.to_str().unwrap()];
        a.extend(extra.iter().copied());
        plinth(&a, &r)
    };

    // without an explicit PLE file the ordinary missing-shard refusal is unchanged
    let o = prepare(&[], "strata");
    assert_ne!(o.code, 0);
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert!(!lib.join("derived").exists(), "nothing was converted");

    // a different engine is never allowed to accept the incomplete split just because a PLE file was named
    let o = prepare(&["--ple-gguf", ple.to_str().unwrap()], "polystrata");
    assert_ne!(o.code, 0);
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert!(!lib.join("derived").exists(), "nothing was converted");

    // Strata with the explicit, structurally proven table succeeds and names that file; nothing is copied or renamed
    let before: Vec<String> = std::fs::read_dir(&model).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    let o = prepare(&["--ple-gguf", ple.to_str().unwrap()], "strata");
    assert_eq!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    let v = o.json();
    let steps = v["steps"].as_array().unwrap().iter().map(|s| s.as_str().unwrap_or_default()).collect::<Vec<_>>().join("\n");
    assert!(steps.contains("Qwen4-35B-A3B-UD-Q6_K_XL-00002-of-00002.gguf") && steps.contains("--ple-gguf"), "the plan names the chosen PLE table: {steps}");
    let after: Vec<String> = std::fs::read_dir(&model).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(before, after, "no file was copied, renamed or created next to the model");
    assert!(!lib.join("derived").exists(), "a plan-only converts nothing");

    // a table-only file with the wrong row width is refused by the existing PLE validation, never paired by name
    let wrong = r.join("elsewhere").join("wrong-shape.gguf");
    split_ple(&wrong, 64, 32, Some((1, 2, 2)), 7);
    let o = prepare(&["--ple-gguf", wrong.to_str().unwrap()], "strata");
    assert_ne!(o.code, 0);
    assert_eq!(o.error_code(), "strata_no_ple_source", "{}", o.stderr);

    // a mixed-weight file (PLE plus another tensor) is not a pure PLE table
    let mixed = r.join("elsewhere").join("mixed.gguf");
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(2u64.to_le_bytes());
    b.extend(0u64.to_le_bytes());
    let mut t = Vec::new();
    gguf_tensor(&mut t, "per_layer_token_embd.weight", &[128, 32], 8, 0);
    gguf_tensor(&mut t, "blk.0.attn_q.weight", &[4, 4], 0, 128 / 32 * 34 * 32);
    b.extend(t);
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![1u8; 128 / 32 * 34 * 32 + 64]);
    std::fs::write(&mixed, b).unwrap();
    let o = prepare(&["--ple-gguf", mixed.to_str().unwrap()], "strata");
    assert_ne!(o.code, 0);
    assert_eq!(o.error_code(), "strata_no_ple_source", "{}", o.stderr);
}

#[test]
fn engine_prepare_keeps_the_shard_refusal_and_explains_when_the_headers_do_not_prove_the_missing_piece_is_only_ple() {
    let r = root("step-b-unproven");
    let lib = library_with_build(&r);
    let ple = r.join("elsewhere").join("PLE-Q8.gguf");
    split_ple(&ple, 128, 32, Some((1, 2, 2)), 3);
    let prepare = |main: &Path| {
        plinth(
            &["engine", "prepare", main.to_str().unwrap(), "--engine", "strata", "--plan-only", "--library", lib.to_str().unwrap(), "--ple-gguf", ple.to_str().unwrap()],
            &r,
        )
    };

    // no split.tensors.count at all: insufficient evidence
    let m = r.join("nocount").join("set-00001-of-00002.gguf");
    split_main(&m, None, true, 0, 2);
    let o = prepare(&m);
    assert_ne!(o.code, 0);
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert_eq!(last_error(&o)["params"]["ple_reason"], "split_proof", "{}", o.stderr);

    // split.tensors.count says two tensors are missing, not one
    let m = r.join("two-missing").join("set-00001-of-00002.gguf");
    split_main(&m, Some(3), true, 0, 2);
    let o = prepare(&m);
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert_eq!(last_error(&o)["params"]["ple_reason"], "split_proof", "{}", o.stderr);

    // the model header cannot state the PLE layout
    let m = r.join("nometa").join("set-00001-of-00002.gguf");
    split_main(&m, Some(2), false, 0, 2);
    let o = prepare(&m);
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert_eq!(last_error(&o)["params"]["ple_reason"], "model_metadata", "{}", o.stderr);

    // the chosen table carries another split's counters (standalone 0/1/882): not evidence for this missing last piece
    let m = r.join("conflict").join("set-00001-of-00002.gguf");
    split_main(&m, Some(2), true, 0, 2);
    let other = r.join("elsewhere").join("engram-Q8.gguf");
    split_ple(&other, 128, 32, Some((0, 1, 882)), 3);
    let o = plinth(
        &["engine", "prepare", m.to_str().unwrap(), "--engine", "strata", "--plan-only", "--library", lib.to_str().unwrap(), "--ple-gguf", other.to_str().unwrap()],
        &r,
    );
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert_eq!(last_error(&o)["params"]["ple_reason"], "table_split", "{}", o.stderr);

    // the missing piece is not the last one (a 3-part split with part 2 missing): not proven to be the last PLE piece
    let dir = r.join("middle-missing");
    split_main(&dir.join("set-00001-of-00003.gguf"), Some(2), true, 0, 3);
    split_main(&dir.join("set-00003-of-00003.gguf"), Some(2), true, 2, 3);
    let o = prepare(&dir.join("set-00001-of-00003.gguf"));
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert_eq!(last_error(&o)["params"]["ple_reason"], "split_proof", "{}", o.stderr);

    // the present shard already holds PLE, so the one missing piece holds an ordinary weight: a matching pure table
    // must not fill it in as if it were the PLE piece.
    let present_ple = r.join("present-ple").join("set-00001-of-00002.gguf");
    split_main_with_present_ple(&present_ple, 3);
    let chosen3 = r.join("elsewhere").join("ple-3-Q8.gguf");
    split_ple(&chosen3, 128, 32, Some((1, 2, 3)), 4);
    let o = plinth(
        &["engine", "prepare", present_ple.to_str().unwrap(), "--engine", "strata", "--plan-only", "--library", lib.to_str().unwrap(), "--ple-gguf", chosen3.to_str().unwrap()],
        &r,
    );
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert_eq!(last_error(&o)["params"]["ple_reason"], "present_ple", "{}", o.stderr);

    // A zero geometry denominator in the header is not a crash: it is insufficient proof and keeps shard_missing.
    let zero = r.join("zero-denominator").join("set-00001-of-00002.gguf");
    split_main_zero_denominator(&zero);
    let o = plinth(
        &["engine", "prepare", zero.to_str().unwrap(), "--engine", "strata", "--plan-only", "--library", lib.to_str().unwrap(), "--ple-gguf", ple.to_str().unwrap()],
        &r,
    );
    assert_ne!(o.code, 101, "the CLI must not panic: {}", o.stderr);
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    assert_eq!(last_error(&o)["params"]["ple_reason"], "model_metadata", "{}", o.stderr);
}

#[test]
fn run_preview_pairs_a_missing_last_shard_with_the_explicit_ple_before_strict_open() {
    let r = root("step-b-run");
    let lib = library_with_build(&r);
    let model = r.join("model");
    let main = model.join("set-00001-of-00002.gguf");
    split_main(&main, Some(2), true, 0, 2);
    let ple = r.join("elsewhere").join("Qwen4-Alt-PLE-00002.gguf");
    split_ple(&ple, 128, 32, Some((1, 2, 2)), 5);
    let run = |extra: &[&str]| {
        let mut a: Vec<&str> = vec!["run", main.to_str().unwrap(), "--engine", "strata", "--dry-run", "--library", lib.to_str().unwrap()];
        a.extend(extra.iter().copied());
        plinth(&a, &r)
    };
    let o = run(&[]);
    if o.code != 0 && o.stderr.contains("cannot be started on this PC") {
        eprintln!("this PC cannot start Strata: the CLI run path is covered by the engine-level tests instead");
        return;
    }
    assert_eq!(o.error_code(), "shard_missing", "{}", o.stderr);
    let before: Vec<String> = std::fs::read_dir(&model).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    let o = run(&["--ple-gguf", ple.to_str().unwrap()]);
    assert_eq!(o.code, 0, "{:?}\n{}", o.stdout, o.stderr);
    let text = serde_json::to_string(&o.json()).unwrap();
    assert!(text.contains("Qwen4-Alt-PLE-00002.gguf") && text.contains("--ple-gguf"), "the preview/launch options name the chosen table: {text}");
    let after: Vec<String> = std::fs::read_dir(&model).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(before, after, "nothing was copied or renamed next to the model");
    assert!(!lib.join("derived").exists(), "a preview converts nothing");
}
