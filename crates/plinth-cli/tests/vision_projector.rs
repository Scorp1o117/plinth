//! Issue #290: a repository publishes one `mmproj` at its revision root for the quantisation folders below it,
//! and the projector a model's settings save must reach `plinth run` as well. Both are read here through the
//! real command line: `models list`, `models vision` and `run --print-only` on a synthetic library, with a
//! fake llama.cpp build whose `llama-server.exe` is this test's own binary. No engine is started and nothing
//! is downloaded.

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
}

fn root(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("vision-projector-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A minimal GGUF header: the architecture, a block count and one tensor. Header facts are all a preview reads.
fn gguf(path: &Path, arch: &str) {
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend(1u64.to_le_bytes()); // tensors
    b.extend(2u64.to_le_bytes()); // key-values
    s(&mut b, "general.architecture");
    b.extend(8u32.to_le_bytes());
    s(&mut b, arch);
    s(&mut b, &format!("{arch}.block_count"));
    b.extend(4u32.to_le_bytes());
    b.extend(41u32.to_le_bytes());
    s(&mut b, "t");
    b.extend(2u32.to_le_bytes());
    b.extend(4u64.to_le_bytes());
    b.extend(4u64.to_le_bytes());
    b.extend(0u32.to_le_bytes());
    b.extend(0u64.to_le_bytes());
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![7u8; 64]);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b).unwrap();
}

/// A llama.cpp build in the library: a receipt and a program. The preview never runs it.
fn install_llama(lib: &Path) {
    let build = lib.join("engines").join("llama_cpp").join("b12971-cpu");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), build.join("llama-server.exe")).unwrap();
    std::fs::write(
        build.join("engine.json"),
        serde_json::json!({
            "engine": "llama_cpp", "version": "b12971", "backend": "cpu", "commit": "b9fcf77a4",
            "mode": "downloaded", "external_dir": null, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
}

/// A PolyStrata build and its control folder: a plan reads them, and a preview never runs either.
fn install_polystrata(lib: &Path, root: &Path) {
    let build = lib.join("engines").join("polystrata").join("0.1.66-cuda13");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::write(build.join("strata-poly.exe"), b"not started by this test").unwrap();
    std::fs::write(build.join("strata-vision.exe"), b"not started by this test").unwrap();
    let ctl = root.join("ctl-poly");
    std::fs::create_dir_all(ctl.join("tools")).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    for t in ["strata_tokenizer.py", "qwen4_split_gguf.py", "iq_pack.py", "make_profile.py"] {
        std::fs::write(ctl.join("tools").join(t), format!("# {t}")).unwrap();
    }
    std::fs::write(ctl.join("serve").join("server.py"), "# engine strata-poly control").unwrap();
    let python = root.join("python.exe");
    std::fs::write(&python, b"stub").unwrap();
    std::fs::write(
        build.join("engine.json"),
        serde_json::json!({
            "engine": "polystrata", "version": "0.1.66", "backend": "cuda13", "commit": null,
            "mode": "downloaded", "server_exe": "strata-poly.exe", "bin_dir": "",
            "components": { "python": python.to_string_lossy(), "control_dir": ctl.to_string_lossy() },
            "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
}

fn plinth(args: &[&str], lib: &Path, scratch: &Path) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args).args(["--library", lib.to_str().unwrap(), "--json"]);
    for k in ["PLINTH_JSON", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", scratch.join("no-app-data")).env("PLINTH_MAX_NEW_BYTES", "5000000000");
    let o = c.stdin(Stdio::null()).output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// The projection a preview would start, or the refusal in the words it printed.
fn preview(model: &str, lib: &Path, scratch: &Path) -> Value {
    let o = plinth(&["run", model, "--engine", "llama_cpp", "--print-only"], lib, scratch);
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["dry_run"], true, "{v}");
    v
}

#[test]
fn a_revision_root_projector_is_found_and_a_saved_choice_reaches_both_engine_plans() {
    let r = root("run");
    let lib = r.join("lib");
    install_llama(&lib);
    let models = lib.join("models").join("o").join("vis").join("main");
    let quant = models.join("UD-Q4_K_XL");
    let model = quant.join("vis-00001-of-00002.gguf");
    gguf(&model, "qwen3vl");
    gguf(&quant.join("vis-00002-of-00002.gguf"), "qwen3vl");
    // the one projector the repository publishes, at the revision root and not in the quantisation folder
    gguf(&models.join("mmproj-BF16.gguf"), "clip");
    let id = "o/vis/main/UD-Q4_K_XL/vis-00001-of-00002.gguf";
    let projector = "o/vis/main/mmproj-BF16.gguf";

    // Automatic: the list names the shared file, not `null`, and the start would use it.
    let list = plinth(&["models", "list"], &lib, &r);
    assert_eq!(list.code, 0, "{}", list.stderr);
    let rows = list.json()["models"].as_array().cloned().unwrap_or_default();
    let row = rows.iter().find(|m| m["id"] == id).unwrap_or_else(|| panic!("the model is listed: {}", list.stdout));
    assert_eq!(row["mmproj"], projector, "the revision's shared projector: {row}");
    assert_eq!(row["mmproj_source"], "folder", "{row}");
    assert_eq!(row["vision"], true, "{row}");
    assert_eq!(row["multimodal"]["projector_present"], true, "{row}");
    let v = preview(model.to_str().unwrap(), &lib, &r);
    assert_eq!(v["ready"], true, "{v}");
    let cmd = v["command_line"].as_str().unwrap_or_default();
    assert!(cmd.contains("--mmproj") && cmd.contains("mmproj-BF16.gguf"), "automatic start: {cmd}");
    let step_text = v["steps"].as_array().cloned().unwrap_or_default();
    let says_projector = step_text.iter().any(|x| {
        let s = x.as_str().unwrap_or_default();
        s.contains("vision projector") && s.contains("mmproj-BF16.gguf")
    });
    assert!(says_projector, "{v}");

    // An explicit binding, as issue #290 did it: `models vision` says vision: true and the very same file reaches
    // the command line (before the fix only the list knew it while `run` kept looking beside the shard).
    let bind = plinth(&["models", "vision", id, projector], &lib, &r);
    assert_eq!(bind.code, 0, "{}", bind.stderr);
    let bound = bind.json();
    assert_eq!((bound["vision"].as_bool(), bound["mmproj"].as_str()), (Some(true), Some(projector)), "{bound}");
    let v = preview(model.to_str().unwrap(), &lib, &r);
    assert_eq!(v["ready"], true, "{v}");
    let cmd = v["command_line"].as_str().unwrap_or_default();
    assert!(cmd.contains("--mmproj") && cmd.contains("mmproj-BF16.gguf"), "bound start: {cmd}");
    let step_text = v["steps"].as_array().cloned().unwrap_or_default();
    let says_choice = step_text.iter().any(|x| {
        let s = x.as_str().unwrap_or_default();
        s.contains("your choice") && s.contains("mmproj-BF16.gguf")
    });
    assert!(says_choice, "{v}");

    // The explicit off is a choice, not a missing file: no flag and no fallback to the shared file.
    let off = plinth(&["models", "vision", id, "none"], &lib, &r);
    assert_eq!(off.code, 0, "{}", off.stderr);
    let v = preview(model.to_str().unwrap(), &lib, &r);
    let cmd = v["command_line"].as_str().unwrap_or_default();
    assert!(!cmd.contains("--mmproj"), "vision turned off: {cmd}");
    let step_text = v["steps"].as_array().cloned().unwrap_or_default();
    let says_off = step_text.iter().any(|x| x.as_str().unwrap_or_default().contains("you turned image input off"));
    assert!(says_off, "{v}");

    // Back to automatic: the shared file is used again, with no new setting that names it.
    let auto = plinth(&["models", "vision", id, "auto"], &lib, &r);
    assert_eq!(auto.code, 0, "{}", auto.stderr);
    let v = preview(model.to_str().unwrap(), &lib, &r);
    let cmd = v["command_line"].as_str().unwrap_or_default();
    assert!(cmd.contains("--mmproj") && cmd.contains("mmproj-BF16.gguf"), "automatic again: {cmd}");
    assert!(!lib.join("derived").exists(), "a preview converts nothing");

    // The same saved choice reaches the PolyStrata plan: its vision section and the CPU reader, not
    // "Images are off: no vision projector" (the second half of issue #290). A PC without the card this
    // engine needs cannot reach the plan; the engine-level tests cover its pairing then.
    install_polystrata(&lib, &r);
    let poly = plinth(
        &["run", model.to_str().unwrap(), "--engine", "polystrata", "--context", "196608", "--cache-type", "nvfp4", "--drafting", "mtp", "--threads", "8", "--conversation-cache-mib", "auto", "--print-only"],
        &lib,
        &r,
    );
    if poly.code != 0 && poly.stderr.contains("cannot be started on this PC") {
        eprintln!("this PC cannot start PolyStrata (no supported graphics card): the plan half is skipped");
    } else {
        assert_eq!(poly.code, 0, "{}
{}", poly.stdout, poly.stderr);
        let v = poly.json();
        let step_text = v["steps"].as_array().cloned().unwrap_or_default();
        let reads = step_text.iter().any(|x| {
            let s = x.as_str().unwrap_or_default();
            s.starts_with("Images are on:") && s.contains("strata-vision.exe") && s.contains("mmproj-BF16.gguf")
        });
        assert!(reads, "the shared projector reaches PolyStrata's plan: {v}");
    }
}

/// A saved projector is not traded for the rest of a script's tuning (issue #288): the same llama.cpp preview carries
/// the projector and the cache type and the threads together, and turning images off removes only the projector.
#[test]
fn a_saved_projector_and_the_other_tuning_are_on_one_command_line() {
    let r = root("tuning");
    let lib = r.join("lib");
    install_llama(&lib);
    let rev = lib.join("models").join("o").join("vis").join("main");
    let quant = rev.join("UD-Q4_K_XL");
    let model = quant.join("vis-00001-of-00002.gguf");
    gguf(&model, "qwen3vl");
    gguf(&quant.join("vis-00002-of-00002.gguf"), "qwen3vl");
    gguf(&rev.join("mmproj-BF16.gguf"), "clip");
    let id = "o/vis/main/UD-Q4_K_XL/vis-00001-of-00002.gguf";
    let projector = "o/vis/main/mmproj-BF16.gguf";
    let bind = plinth(&["models", "vision", id, projector], &lib, &r);
    assert_eq!(bind.code, 0, "{}", bind.stderr);

    // the model's own choice and the script's tuning are one launch, not two competing sets
    let o = plinth(
        &["run", model.to_str().unwrap(), "--engine", "llama_cpp", "--cache-type", "q8_0", "--threads", "8", "--print-only"],
        &lib,
        &r,
    );
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["ready"], true, "{v}");
    let cmd = v["command_line"].as_str().unwrap_or_default();
    assert!(cmd.contains("--mmproj") && cmd.contains("mmproj-BF16.gguf"), "the saved projector is there: {cmd}");
    assert!(cmd.contains("-t 8") && cmd.contains("--cache-type-k q8_0") && cmd.contains("--cache-type-v q8_0"), "the cache type and the threads are there too: {cmd}");

    // turning images off for this model removes the projector and leaves the rest of the launch untouched
    let off = plinth(&["models", "vision", id, "none"], &lib, &r);
    assert_eq!(off.code, 0, "{}", off.stderr);
    let o = plinth(
        &["run", model.to_str().unwrap(), "--engine", "llama_cpp", "--cache-type", "q8_0", "--threads", "8", "--print-only"],
        &lib,
        &r,
    );
    assert_eq!(o.code, 0, "{}\n{}", o.stdout, o.stderr);
    let v = o.json();
    assert_eq!(v["ready"], true, "{v}");
    let cmd = v["command_line"].as_str().unwrap_or_default();
    assert!(!cmd.contains("--mmproj"), "images are off: {cmd}");
    assert!(cmd.contains("-t 8") && cmd.contains("--cache-type-k q8_0") && cmd.contains("--cache-type-v q8_0"), "the rest of the launch survives the off: {cmd}");
}
