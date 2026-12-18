//! Persistent regression for Codex r4955934003: exercise the real `plinth` CLI in two
//! processes updating different fields of the same profile, with controlled contention
//! on the shared settings lock. The test holds `plinth.model.json.lock` while both CLI
//! processes start. A CLI that reads the profile before entering the locked
//! `ModelStore::update` captures the same stale snapshot in both processes and loses one
//! update; a CLI whose read-modify-write stays inside the lock reads the first writer's
//! change after acquiring the lock and keeps both fields.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const MODEL: &str = "o/r/main/m-Q4_K_M.gguf";
const PROFILE: &str = "Équipe";

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "profile-merge-concurrency-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn command(data_dir: &Path, lib: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args);
    for k in [
        "PLINTH_JSON",
        "PLINTH_MAX_NEW_BYTES",
        "PLINTH_LIBRARY",
        "PLINTH_MANAGEMENT_KEY",
        "PLINTH_ENGINE_SCAN",
    ] {
        c.env_remove(k);
    }
    // Never the real profile of whoever runs the tests: a private data folder and library.
    c.env("PLINTH_DATA_DIR", data_dir);
    c.env("PLINTH_LIBRARY", lib);
    c.stdin(Stdio::null());
    c
}

fn run(data_dir: &Path, lib: &Path, args: &[&str]) -> std::process::Output {
    command(data_dir, lib, args).output().expect("start plinth")
}

fn spawn_logged(data_dir: &Path, lib: &Path, args: &[&str], log: &Path) -> Child {
    let out = File::create(log).unwrap();
    let err = out.try_clone().unwrap();
    command(data_dir, lib, args)
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err))
        .spawn()
        .expect("start plinth")
}

fn wait_child(mut child: Child, log: &Path, role: &str) -> ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        match child.try_wait().expect("wait for plinth") {
            Some(status) => return status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!(
                    "{role} CLI timed out; log:\n{}",
                    std::fs::read_to_string(log).unwrap_or_default()
                );
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[test]
fn real_cli_two_process_sparse_merges_keep_both_fields() {
    let root = scratch("cli");
    let lib = root.join("lib");
    let data = root.join("data");
    let dir = lib.join("models").join("o").join("r").join("main");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("m-Q4_K_M.gguf"), b"fixture").unwrap();

    let seeded = run(
        &data,
        &lib,
        &[
            "models",
            "profile",
            "save",
            MODEL,
            PROFILE,
            "--context",
            "2048",
            "--gpu-layers",
            "3",
            "--json",
        ],
    );
    assert!(
        seeded.status.success(),
        "seed failed: {}",
        String::from_utf8_lossy(&seeded.stderr)
    );

    // Hold the same stable sidecar lock `ModelStore::update` uses, then start both real
    // CLI processes while the lock is held. Even a CLI that reads before taking the lock
    // finishes its read here, before either writer can replace `plinth.model.json`.
    let lock_path = dir.join("plinth.model.json.lock");
    let lock = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(&lock_path)
        .unwrap();
    lock.try_lock().expect("hold the settings lock");

    let context_log = root.join("context.log");
    let gpu_log = root.join("gpu.log");
    let context = spawn_logged(
        &data,
        &lib,
        &[
            "models",
            "profile",
            "save",
            MODEL,
            "équipe",
            "--merge",
            "--context",
            "4096",
            "--json",
        ],
        &context_log,
    );
    let gpu = spawn_logged(
        &data,
        &lib,
        &[
            "models",
            "profile",
            "save",
            MODEL,
            PROFILE,
            "--merge",
            "--gpu-layers",
            "7",
            "--json",
        ],
        &gpu_log,
    );

    // Both CLI processes start in well under this delay and wait on the held lock,
    // inside its 5 second retry window. Releasing the lock lets them serialize.
    std::thread::sleep(Duration::from_millis(1200));
    drop(lock);

    let context_status = wait_child(context, &context_log, "context");
    let gpu_status = wait_child(gpu, &gpu_log, "gpu-layers");
    assert!(
        context_status.success(),
        "context merge failed: {}",
        std::fs::read_to_string(&context_log).unwrap_or_default()
    );
    assert!(
        gpu_status.success(),
        "gpu-layers merge failed: {}",
        std::fs::read_to_string(&gpu_log).unwrap_or_default()
    );

    let listed = run(&data, &lib, &["models", "profile", "list", MODEL, "--json"]);
    assert!(
        listed.status.success(),
        "list failed: {}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    let profiles = v["profiles"]
        .as_array()
        .unwrap_or_else(|| panic!("no profiles in {v}"));
    assert_eq!(
        profiles.len(),
        1,
        "the same profile must stay one profile: {v}"
    );
    assert_eq!(
        profiles[0]["name"], PROFILE,
        "the saved spelling changed: {v}"
    );
    assert_eq!(
        profiles[0]["context"], 4096,
        "the context merge was lost: {v}"
    );
    assert_eq!(
        profiles[0]["gpu_layers"], 7,
        "the gpu-layers merge was lost: {v}"
    );
    assert!(
        !dir.join("plinth.model.json.tmp").exists(),
        "a successful merge left a temporary file"
    );
    let _ = std::fs::remove_dir_all(&root);
}
