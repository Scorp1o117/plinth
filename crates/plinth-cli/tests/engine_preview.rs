//! `plinth engine preview --stdin` reads one bounded custom engine description from stdin and
//! reports whether one model format is declared, without touching a library, configuration,
//! engine build, referenced file, engine discovery, network, probe or process. Its unknown
//! result is not a failure and its summary never echoes description fields or input errors.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const SAMPLE: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"private-id","executable":"bin/private-engine","args":["--model","{model}","--port","{port}","--host","{loopback}"],"formats":["basalt_pack"]}"#;
const SENSITIVE: [&str; 5] = ["private-id", "private-engine", "{model}", "{port}", "{loopback}"];

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {:?}\nstderr: {}", self.stdout, self.stderr))
    }

    fn last_error(&self) -> Value {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in a JSON object ({e}): {:?}", self.stderr));
        assert_eq!(v["schema"], 1, "{v}");
        assert_eq!(v["error"]["code"], "invalid_request", "{v}");
        assert!(v["error"]["params"].is_object() && v["error"]["message"].is_string(), "{v}");
        v
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("engine-preview-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn tree(root: &Path) -> BTreeMap<String, Option<Vec<u8>>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Option<Vec<u8>>>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for entry in rd.flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                out.insert(format!("{rel}/"), None);
                walk(base, &path, out);
            } else {
                out.insert(rel, Some(std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn fixture(name: &str) -> PathBuf {
    let root = scratch(name);
    std::fs::create_dir_all(root.join("bin")).unwrap();
    std::fs::write(root.join("bin/private-engine"), b"sentinel: this file must not be read or executed\n").unwrap();
    std::fs::create_dir_all(root.join("scan")).unwrap();
    std::fs::write(root.join("scan/private-engine"), b"scan sentinel\n").unwrap();
    std::fs::create_dir_all(root.join("app-data")).unwrap();
    std::fs::write(root.join("app-data/desktop-ui.json"), br#"{"theme":"dark","keep":true}"#).unwrap();
    root
}

fn base_command(args: &[&str], root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args).current_dir(root);
    for key in [
        "PLINTH_JSON",
        "PLINTH_LIBRARY",
        "PLINTH_DATA_DIR",
        "PLINTH_MAX_NEW_BYTES",
        "PLINTH_MANAGEMENT_KEY",
        "PLINTH_ENGINE_SCAN",
        "PLINTH_NATIVE_STEP",
    ] {
        c.env_remove(key);
    }
    c.env("PLINTH_LIBRARY", root.join("lib"))
        .env("PLINTH_DATA_DIR", root.join("app-data"))
        .env("PLINTH_ENGINE_SCAN", root.join("scan"))
        .env("PLINTH_NO_MIRROR", "1");
    c
}

fn plinth(args: &[&str], stdin: &[u8], root: &Path) -> Out {
    let mut c = base_command(args, root);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().expect("start plinth");
    if let Some(mut input) = child.stdin.take() {
        let _ = input.write_all(stdin);
    }
    let output = child.wait_with_output().expect("wait for plinth");
    Out {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Run with a stdin pipe that stays open and is never written: the command must exit without
/// attempting to read the description if it was not explicitly selected or if it only needs help.
fn plinth_with_open_stdin(args: &[&str], root: &Path, limit: Duration) -> Out {
    let mut c = base_command(args, root);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().expect("start plinth");
    let _stdin = child.stdin.take();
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
    let started = Instant::now();
    let code = loop {
        if let Some(status) = child.try_wait().expect("wait for plinth") {
            break status.code().unwrap_or(-1);
        }
        if started.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            panic!("`plinth {}` waited for stdin while it stayed open", args.join(" "));
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    Out { code, stdout: t1.join().unwrap(), stderr: t2.join().unwrap() }
}

fn assert_no_sensitive(out: &Out) {
    let all = format!("{}\n{}", out.stdout, out.stderr);
    for secret in SENSITIVE {
        assert!(!all.contains(secret), "preview echoed {secret:?}: {all}");
    }
}

#[test]
fn preview_reports_declared_and_unlisted_formats_without_failure_or_side_effects() {
    let root = fixture("formats");
    let before = tree(&root);
    for (format, declared) in [
        ("basalt_pack", true),
        ("gguf", false),
        ("strata_pack", false),
        ("sherpa_onnx", false),
    ] {
        let out = plinth(&["engine", "preview", format, "--stdin", "--json"], SAMPLE.as_bytes(), &root);
        assert_eq!(out.code, 0, "{format}: {}\n{}", out.stdout, out.stderr);
        assert!(out.stderr.is_empty(), "{format}: {}", out.stderr);
        let value = out.json();
        assert_eq!(value["schema"], 1, "{value}");
        assert_eq!(value["format"], format, "{value}");
        assert_eq!(value["declared"], declared, "{value}");
        assert_eq!(value["slots"], json!(["model", "port", "loopback"]), "{value}");
        assert_eq!(value["fixed_args"], 3, "{value}");
        assert_eq!(value["support"], "unknown", "{value}");
        assert_eq!(value["unknown"], true, "{value}");
        assert_eq!(value["evidence"], "no independent build evidence", "{value}");
        assert_eq!(value["trust"], "external", "{value}");
        assert_eq!(value["loadable"], false, "{value}");
        assert_eq!(value["authorized"], false, "{value}");
        assert_eq!(value["executed"], false, "{value}");
        assert_no_sensitive(&out);
        assert_eq!(before, tree(&root), "`engine preview {format}` changed files on disk");
    }

    // `--format` and the inherited `engines` alias are accepted too.
    let out = plinth(&["engines", "preview", "--format", "gguf", "--stdin", "--json"], SAMPLE.as_bytes(), &root);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    assert_eq!(out.json()["declared"], false, "{}", out.stdout);
    assert_no_sensitive(&out);
    assert_eq!(before, tree(&root));

    // Human-readable output says the same, and an undeclared format is still a successful preview.
    let out = plinth(&["engine", "preview", "gguf", "--stdin"], SAMPLE.as_bytes(), &root);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stderr.is_empty(), "{}", out.stderr);
    for needle in [
        "custom engine preview (read-only)",
        "declared: no",
        "independent evidence: unknown",
        "slots: model, port, loopback",
        "fixed args: 3",
        "authorized: no; executed: no",
    ] {
        assert!(out.stdout.contains(needle), "{needle:?} missing from {}\n{}", out.stdout, out.stderr);
    }
    assert_no_sensitive(&out);
    assert_eq!(before, tree(&root));

    // A description naming an absent executable succeeds: its referenced file is not checked or opened.
    let missing = SAMPLE.replace("bin/private-engine", "bin/absent-engine");
    let out = plinth(&["engine", "preview", "basalt_pack", "--stdin", "--json"], missing.as_bytes(), &root);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    assert_eq!(out.json()["declared"], true, "{}", out.stdout);
    assert!(!out.stdout.contains("bin/absent-engine"), "{}", out.stdout);
    assert_eq!(before, tree(&root));

    // Exactly 16 KiB is accepted; the reader's +1 byte is rejected below.
    let mut exact = SAMPLE.as_bytes().to_vec();
    exact.resize(16 * 1024, b' ');
    let out = plinth(&["engine", "preview", "basalt_pack", "--stdin", "--json"], &exact, &root);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    assert_eq!(out.json()["declared"], true, "{}", out.stdout);
    assert_eq!(before, tree(&root));
    assert!(!root.join("lib").exists(), "preview created the library");
}

#[test]
fn preview_rejects_empty_invalid_oversized_and_bad_format_input_without_echo_or_side_effects() {
    let root = fixture("errors");
    let before = tree(&root);
    let secret = "super-secret-value-532";

    let unknown_field = serde_json::json!({
        "schema": 1, "contract": "plinth.engine/v1", "engine_id": "private-id",
        "executable": "bin/private-engine",
        "args": ["--model", "{model}", "--port", "{port}"],
        "formats": ["gguf"], "env": { "TOKEN": secret }
    })
    .to_string();
    let bad_path = serde_json::json!({
        "schema": 1, "contract": "plinth.engine/v1", "engine_id": "private-id",
        "executable": "../path-secret-532",
        "args": ["--model", "{model}", "--port", "{port}"],
        "formats": ["gguf"]
    })
    .to_string();
    let mut oversized = SAMPLE.as_bytes().to_vec();
    oversized.resize(16 * 1024 + 1, b' ');

    let invalid_cases: Vec<(&str, Vec<u8>)> = vec![
        ("empty", Vec::new()),
        ("not-json", format!("{{\"private\":\"{secret}\"").into_bytes()),
        ("unknown-field", unknown_field.into_bytes()),
        ("bad-path", bad_path.into_bytes()),
        ("invalid-utf8", vec![0xff, 0xfe, 0x00]),
        ("oversized", oversized),
    ];
    for (name, input) in invalid_cases {
        let out = plinth(&["engine", "preview", "gguf", "--stdin", "--json"], &input, &root);
        assert_eq!(out.code, 64, "{name}: {}\n{}", out.stdout, out.stderr);
        assert!(out.stdout.is_empty(), "{name}: {}", out.stdout);
        let error = out.last_error();
        let message = error["error"]["message"].as_str().unwrap();
        assert!(message.len() < 100, "{name}: {error}");
        assert!(!out.stderr.contains(secret) && !out.stderr.contains("path-secret-532"), "{name}: {}", out.stderr);
        assert_no_sensitive(&out);
        assert_eq!(before, tree(&root), "`{name}` changed files on disk");
    }

    // Text mode uses the same static error and does not echo input either.
    let out = plinth(&["engine", "preview", "gguf", "--stdin"], &[0xff], &root);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
    assert!(out.stderr.starts_with("error: "), "{}", out.stderr);
    assert_no_sensitive(&out);
    assert_eq!(before, tree(&root));

    // A bad format argument is rejected before stdin is read and is never echoed.
    let bad_format = "secret-format-token";
    let out = plinth(&["engine", "preview", bad_format, "--stdin", "--json"], SAMPLE.as_bytes(), &root);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
    assert!(!out.stderr.contains(bad_format), "{}", out.stderr);
    out.last_error();
    assert_eq!(before, tree(&root));

    // Missing --stdin, missing format or duplicated format is a usage error, not a request to read or guess.
    let out = plinth(&["engine", "preview", "gguf", "--json"], SAMPLE.as_bytes(), &root);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
    let error = out.last_error();
    assert!(error["error"]["message"].as_str().unwrap().contains("--stdin"), "{error}");
    assert_no_sensitive(&out);
    let out = plinth(&["engine", "preview", "--stdin", "--json"], SAMPLE.as_bytes(), &root);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    out.last_error();
    let out = plinth(&["engine", "preview", "gguf", "--format", "basalt_pack", "--stdin", "--json"], SAMPLE.as_bytes(), &root);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    out.last_error();
    assert_eq!(before, tree(&root));
    assert!(!root.join("lib").exists(), "preview created the library");
}

#[test]
fn preview_exits_immediately_for_help_and_when_stdin_is_not_selected_or_invalid() {
    let root = fixture("waiting");
    let before = tree(&root);
    let limit = Duration::from_secs(10);

    // No --stdin with stdin held open: the usage error appears without reading or waiting.
    let out = plinth_with_open_stdin(&["engine", "preview", "gguf", "--json"], &root, limit);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
    let error = out.last_error();
    assert!(error["error"]["message"].as_str().unwrap().contains("--stdin"), "{error}");
    assert_no_sensitive(&out);
    assert_eq!(before, tree(&root));

    // Missing format with --stdin held open: checked before any terminal/read call.
    let out = plinth_with_open_stdin(&["engine", "preview", "--stdin", "--json"], &root, limit);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
    out.last_error();
    assert_eq!(before, tree(&root));

    // A bad format with --stdin held open: validated before reading.
    let bad_format = "secret-format-token";
    let out = plinth_with_open_stdin(&["engine", "preview", bad_format, "--stdin", "--json"], &root, limit);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    assert!(!out.stderr.contains(bad_format), "{}", out.stderr);
    out.last_error();
    assert_eq!(before, tree(&root));

    // --help with stdin held open exits immediately, mentions the explicit input/format flags, and writes nothing.
    let out = plinth_with_open_stdin(&["engine", "preview", "--help"], &root, limit);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    for needle in ["--stdin", "--format", "--json", "gguf"] {
        assert!(out.stdout.contains(needle), "{needle:?} missing from --help:\n{}", out.stdout);
    }
    assert_eq!(before, tree(&root));
    assert!(!root.join("lib").exists(), "preview created the library");
}

const FIREFLY: &str = r#"{"schema":1,"contract":"plinth.engine/v1","engine_id":"firefly-demo","executable":"bin/firefly","args":["--model-path","{model}","--server-port","{port}","--bind","{loopback}","-c","{context}","-ngl","{gpu_layers}"],"formats":["gguf","strata_pack"]}"#;

fn assert_no_raw_firefly(out: &Out) {
    let all = format!("{}\n{}", out.stdout, out.stderr);
    for raw in [
        "firefly-demo",
        "bin/firefly",
        "--model-path",
        "--server-port",
        "--bind",
        "-ngl",
        "{model}",
        "{port}",
        "{loopback}",
        "{context}",
        "{gpu_layers}",
    ] {
        assert!(!all.contains(raw), "preview leaked {raw:?}: {all}");
    }
}

#[test]
fn preview_reports_builtin_slots_and_fixed_args_for_firefly_minimal_and_unlisted() {
    let root = fixture("slots");
    let before = tree(&root);
    let out = plinth(&["engine", "preview", "gguf", "--stdin", "--json"], FIREFLY.as_bytes(), &root);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stderr.is_empty(), "{}", out.stderr);
    let value = out.json();
    assert_eq!(value["schema"], 1, "{value}");
    assert_eq!(value["format"], "gguf", "{value}");
    assert_eq!(value["declared"], true, "{value}");
    assert_eq!(value["support"], "unknown", "{value}");
    assert_eq!(value["unknown"], true, "{value}");
    assert_eq!(value["trust"], "external", "{value}");
    assert_eq!(value["loadable"], false, "{value}");
    assert_eq!(value["authorized"], false, "{value}");
    assert_eq!(value["executed"], false, "{value}");
    assert_eq!(value["slots"], json!(["model", "port", "loopback", "context", "gpu_layers"]), "{value}");
    assert_eq!(value["fixed_args"], 5, "{value}");
    assert_no_raw_firefly(&out);
    assert_eq!(before, tree(&root));

    let out = plinth(&["engine", "preview", "gguf", "--stdin"], FIREFLY.as_bytes(), &root);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stderr.is_empty(), "{}", out.stderr);
    for needle in [
        "custom engine preview (read-only)",
        "declared: yes",
        "slots: model, port, loopback, context, gpu_layers",
        "fixed args: 5",
        "authorized: no; executed: no",
    ] {
        assert!(out.stdout.contains(needle), "{needle:?} missing from {}\n{}", out.stdout, out.stderr);
    }
    assert_no_raw_firefly(&out);
    assert_eq!(before, tree(&root));

    // An unlisted format remains a successful unknown preview while keeping the safe slot summary.
    let out = plinth(&["engine", "preview", "basalt_pack", "--stdin", "--json"], FIREFLY.as_bytes(), &root);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    let value = out.json();
    assert_eq!(value["format"], "basalt_pack", "{value}");
    assert_eq!(value["declared"], false, "{value}");
    assert_eq!(value["support"], "unknown", "{value}");
    assert_eq!(value["unknown"], true, "{value}");
    assert_eq!(value["slots"], json!(["model", "port", "loopback", "context", "gpu_layers"]), "{value}");
    assert_eq!(value["fixed_args"], 5, "{value}");
    assert_no_raw_firefly(&out);
    assert_eq!(before, tree(&root));

    // Required-only valid description: no optional slots, only the fixed model/port pair count.
    let mut minimal: Value = serde_json::from_str(FIREFLY).unwrap();
    minimal["args"] = json!(["--model", "{model}", "--port", "{port}"]);
    minimal["formats"] = json!(["gguf"]);
    let out = plinth(&["engine", "preview", "gguf", "--stdin", "--json"], minimal.to_string().as_bytes(), &root);
    assert_eq!(out.code, 0, "{}\n{}", out.stdout, out.stderr);
    let value = out.json();
    assert_eq!(value["declared"], true, "{value}");
    assert_eq!(value["slots"], json!(["model", "port"]), "{value}");
    assert_eq!(value["fixed_args"], 2, "{value}");
    assert_no_raw_firefly(&out);
    assert_eq!(before, tree(&root));
    assert!(!root.join("lib").exists(), "preview created the library");
}

#[test]
fn preview_rejects_no_slot_duplicate_and_sensitive_literal_templates_without_echo() {
    let root = fixture("slot-errors");
    let before = tree(&root);
    let secret = "SENSITIVE-LITERAL-532";
    let base = json!({
        "schema": 1, "contract": "plinth.engine/v1", "engine_id": "private-id",
        "executable": "bin/private-engine", "formats": ["gguf"]
    });
    let cases = [
        ("no-slots", json!([])),
        ("duplicate-slot", json!(["--model", "{model}", "--model-path", "{model}", "--port", "{port}"])),
        ("sensitive-literal", json!(["--model", "{model}", "--port", "{port}", "--host", secret])),
        ("unknown-slot", json!(["--model", "{model}", "--port", "{port}", "--host", "{unknown-slot}"])),
    ];
    for (name, args) in cases {
        let mut description = base.clone();
        description["args"] = args;
        let input = description.to_string();
        let out = plinth(&["engine", "preview", "gguf", "--stdin", "--json"], input.as_bytes(), &root);
        assert_eq!(out.code, 64, "{name}: {}\n{}", out.stdout, out.stderr);
        assert!(out.stdout.is_empty(), "{name}: {}", out.stdout);
        out.last_error();
        let all = format!("{}\n{}", out.stdout, out.stderr);
        assert!(!all.contains(secret), "{name} leaked secret: {all}");
        assert!(!all.contains("private-id") && !all.contains("private-engine"), "{name} leaked description fields: {all}");
        assert!(!all.contains("--host") && !all.contains("--model-path"), "{name} leaked raw arguments: {all}");
        assert!(!all.contains("{unknown-slot}"), "{name} leaked placeholder: {all}");
        assert_eq!(before, tree(&root), "`{name}` changed files on disk");
    }

    let mut text_case = base;
    text_case["args"] = json!(["--model", "{model}", "--port", "{port}", "--host", secret]);
    let out = plinth(&["engine", "preview", "gguf", "--stdin"], text_case.to_string().as_bytes(), &root);
    assert_eq!(out.code, 64, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stdout.is_empty(), "{}", out.stdout);
    assert!(out.stderr.starts_with("error: "), "{}", out.stderr);
    let all = format!("{}\n{}", out.stdout, out.stderr);
    assert!(!all.contains(secret) && !all.contains("private-id") && !all.contains("private-engine"), "{all}");
    assert_eq!(before, tree(&root));
    assert!(!root.join("lib").exists(), "preview created the library");
}

/// Regression for #389/#625 at the command boundary (`plinth engine prepare`): a synthetic native Strata
/// companion-only package is refused by `native_model` (StrataSidecarOnly) before any installed build or
/// hardware probe is reached. The human run must print the neutral preparation-check note before the unchanged
/// original error; the JSON run must print only the unchanged error object (no note on stderr); both exit 1.
/// No real engine, model, library, settings or network is used; the test spawns only the built plinth binary
/// against the temporary fixture folder.
#[test]
fn engine_prepare_native_strata_sidecar_only_human_note_json_clean_and_exit_code() {
    let root = fixture("prepare-sidecar");
    // adapter_for reads settings through this fixture profile; its lock sidecar exists before the snapshot.
    std::fs::write(root.join("app-data").join("settings.json.lock"), b"").unwrap();
    for dir in ["model", "app-data"] { std::fs::create_dir_all(root.join(dir)).unwrap(); }
    let selected = root.join("model").join("Qwen4-35B-A3B-MTP-ptq-Q4.strata");
    std::fs::write(&selected, b"synthetic companion-only Strata fixture\n").unwrap();
    let before = tree(&root);
    let selected_s = selected.to_string_lossy().into_owned();
    let lib_s = root.join("lib").to_string_lossy().into_owned();
    let model_dir_s = root.join("model").to_string_lossy().into_owned();
    let raw = format!(
        "{} is the MTP companion of a Strata pack, not a model: it cannot be prepared on its own, and nothing is converted. Choose the main .strata pack of the package in {} (that is the model's file; this companion is then used beside it), or import the whole folder that holds it.",
        selected_s, model_dir_s
    );
    let args = ["engine", "prepare", selected_s.as_str(), "--engine", "strata", "--plan-only", "--library", lib_s.as_str()];

    // Human output: the exact unchanged original error is on stderr after the neutral note; no stdout, exit 1.
    let human = plinth(&args, b"", &root);
    assert_eq!(human.code, 1, "{}\n{}", human.stdout, human.stderr);
    assert!(human.stdout.is_empty(), "{}", human.stdout);
    assert!(human.stderr.starts_with("Plinth's preparation check did not pass."), "{}", human.stderr);
    let note = "Plinth's preparation check did not pass. This check did not verify the model family or companion relationship; check the model publisher's companion requirements first. The original error is kept below unchanged.";
    let expected_human = format!("{note}\nerror: {raw}\n");
    assert_eq!(human.stderr, expected_human, "human stderr keeps the neutral note and unchanged original error");

    // JSON output: the untouched error object on stderr, no note, no stdout, same exit 1.
    let json = plinth(&["engine", "prepare", selected_s.as_str(), "--engine", "strata", "--plan-only", "--library", lib_s.as_str(), "--json"], b"", &root);
    assert_eq!(json.code, 1, "{}\n{}", json.stdout, json.stderr);
    assert!(json.stdout.is_empty(), "{}", json.stdout);
    assert!(!json.stderr.contains("preparation check"), "JSON output must not contain the human note: {}", json.stderr);
    let line = json.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap();
    let value: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("stderr is not JSON ({e}): {:?}", json.stderr));
    assert_eq!(value["schema"], 1, "{value}");
    assert_eq!(value["error"]["code"], "strata_sidecar_only", "{value}");
    assert_eq!(value["error"]["params"]["file"], "Qwen4-35B-A3B-MTP-ptq-Q4.strata", "{value}");
    assert_eq!(value["error"]["params"]["kind"], "MTP", "{value}");
    assert_eq!(value["error"]["params"]["dir"].as_str(), Some(model_dir_s.as_str()), "{value}");
    assert_eq!(value["error"]["message"].as_str(), Some(raw.as_str()), "JSON keeps the exact original message");
    assert_eq!(json.stderr.trim_end().lines().count(), 1, "only the single JSON error line on stderr: {:?}", json.stderr);
    // Fixture-only side effects: no library or derived files were created or changed, and the input is intact.
    assert!(!root.join("lib").exists(), "the command must not create the library or derived files before the refusal");
    assert!(!root.join("lib").join("derived").exists());
    assert_eq!(before.get("model/Qwen4-35B-A3B-MTP-ptq-Q4.strata"), Some(&Some(b"synthetic companion-only Strata fixture\n".to_vec())));
    assert_eq!(tree(&root), before, "the refusal must not change the synthetic fixture tree");
}
