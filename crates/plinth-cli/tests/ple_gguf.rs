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
