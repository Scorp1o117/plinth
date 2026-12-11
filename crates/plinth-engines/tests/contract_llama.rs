//! The real-build proof for the llama.cpp reference bridge (Nexus phase 2a).
//!
//! Ignored by default: it needs an installed `llama-server` and a small GGUF, named by
//! `PLINTH_LLAMA_BUILD` (the build folder) and `PLINTH_LLAMA_GGUF`. It starts **two** servers from
//! the **same** `Prepared` value on two caller ports, checks each one's `/health`, sends one chat
//! request to each, stops the first and checks the second still answers, then stops the second and
//! checks both ports and process trees are gone.
//!
//! Run it on a machine that has both:
//!
//! ```text
//! PLINTH_LLAMA_BUILD=C:\...\llama PLINTH_LLAMA_GGUF=F:\...\model.gguf \
//!   CARGO_BUILD_JOBS=4 cargo test -p plinth-engines --test contract_llama -- --ignored --nocapture
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use plinth_engines::contract::{Engine, EngineBuild, ModelRef, Prepared, Readiness};
use plinth_engines::download::RuntimeDownloader;
use plinth_engines::hardware::HardwareFacts;
use plinth_engines::library::Library;
use plinth_engines::llama_cpp::bridge::{cpu_options, manifest_for, model_ref, LlamaCppEngine};
use plinth_engines::llama_cpp::LlamaCppAdapter;
use plinth_engines::supervisor::free_port;
use plinth_engines::types::{
    Backend, BuildRef, EngineId, InstallMode, InstalledBuild, LaunchOptions, ModelFiles, Preset,
    PresetId,
};
use serde_json::json;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.trim().is_empty())
}

/// Where this test may write: a folder on the same volume as the worktree, never the system temp
/// folder (the proof must not add files to C:). The caller sets `PLINTH_LLAMA_TEST_DIR`.
fn test_dir() -> PathBuf {
    let dir = env("PLINTH_LLAMA_TEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::temp_dir().join(format!("pec-v1-llama-{}", std::process::id()))
        });
    std::fs::create_dir_all(&dir).expect("the test folder can be made");
    dir
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        output.is_ok_and(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            text.split_whitespace().any(|word| word == pid.to_string())
        })
    }
    #[cfg(not(windows))]
    {
        Command::new("ps")
            .args(["-p", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

fn find_server(root: &Path) -> Option<PathBuf> {
    let name = format!("llama-server{}", std::env::consts::EXE_SUFFIX);
    for candidate in [
        root.join(&name),
        root.join("bin").join(&name),
        root.join("build").join("bin").join(&name),
    ] {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn model_ref_of(path: &Path) -> (ModelFiles, ModelRef) {
    let model = ModelFiles::from_gguf(path).expect("the GGUF header can be read");
    let reference = model_ref(&model);
    (model, reference)
}

fn installed(build_dir: PathBuf, server: PathBuf, version: String) -> InstalledBuild {
    InstalledBuild {
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version,
            // The proof runs on the processor with `-ngl 0`; the build's own binary is the one on
            // disk, and the contract's device answer is not consulted by this start.
            backend: Backend::Cpu,
        },
        root: build_dir.clone(),
        bin_dir: build_dir,
        server_exe: server,
        mode: InstallMode::Referenced,
        commit: None,
        components: BTreeMap::new(),
    }
}

fn prepared(build: &InstalledBuild, model: ModelRef, options: LaunchOptions) -> Prepared {
    Prepared {
        build: EngineBuild::of(build),
        model,
        options,
        artifacts: BTreeMap::<String, PathBuf>::new(),
        fingerprint: format!("pec-v1-llama-proof-{}", std::process::id()),
    }
}

fn preset() -> Preset {
    Preset {
        id: PresetId::Balanced,
        label: "Balanced".into(),
        summary: "The proof preset: a small explicit context, CPU only.".into(),
    }
}

fn cpu_hardware() -> HardwareFacts {
    HardwareFacts {
        gpus: Vec::new(),
        ram_total_bytes: 0,
        ram_free_bytes: None,
    }
}

struct Running {
    child: Child,
    log: PathBuf,
    port: u16,
}

impl Running {
    fn start(spec: &plinth_engines::contract::LaunchSpec, canonical: &Path, dir: &Path) -> Running {
        let port = spec.endpoint.port;
        let log = dir.join(format!("llama-{port}.log"));
        let out = std::fs::File::create(&log).expect("the engine log can be created");
        let err = out.try_clone().expect("the engine log can be shared");
        let mut command = Command::new(canonical);
        command
            .args(&spec.args)
            .envs(&spec.env)
            .env("TMP", dir)
            .env("TEMP", dir)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let child = command
            .spawn()
            .unwrap_or_else(|e| panic!("llama-server could not be started: {e}"));
        Running { child, log, port }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn log_tail(&self) -> String {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .rev()
            .take(20)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn terminate(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/PID", &self.pid().to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        #[cfg(not(windows))]
        {
            let _ = self.child.kill();
        }
        let status = self
            .child
            .wait()
            .expect("the engine process can be waited for");
        if !status.success() {
            eprintln!(
                "port {} (pid {}) exited with {status}; last log lines:\n{}",
                self.port,
                self.pid(),
                self.log_tail()
            );
        }
    }

    fn stop(&mut self) {
        self.terminate();
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // A panic before the explicit stop must not leave a server behind. `terminate` is a no-op
        // when the process already exited; `taskkill /T` takes the whole tree on Windows.
        self.terminate();
    }
}

fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}")
            .parse()
            .expect("a loopback address"),
        Duration::from_millis(300),
    )
    .is_ok()
}

fn binding(spec: &plinth_engines::contract::LaunchSpec) -> String {
    if spec.args.iter().any(|a| a == "--device") {
        let i = spec.args.iter().position(|a| a == "--device").unwrap();
        format!("--device {:?}", spec.args.get(i + 1))
    } else if spec.args.windows(2).any(|w| w[0] == "-ngl" && w[1] == "0") {
        "CPU only (-ngl 0; no --device)".into()
    } else {
        "engine-chosen (no --device)".into()
    }
}

async fn wait_ready(
    engine: &LlamaCppEngine,
    spec: &plinth_engines::contract::LaunchSpec,
    running: &Running,
    timeout: Duration,
) -> Duration {
    let started = Instant::now();
    loop {
        match engine.health(spec).await.state {
            Readiness::Ready => return started.elapsed(),
            Readiness::Refused(error) => panic!(
                "port {} (pid {}) refused readiness: {}; last log lines:\n{}",
                running.port,
                running.pid(),
                error.message,
                running.log_tail()
            ),
            Readiness::Loading => {}
        }
        if started.elapsed() > timeout {
            panic!(
                "port {} (pid {}) was not ready after {timeout:?}; last log lines:\n{}",
                running.port,
                running.pid(),
                running.log_tail()
            );
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn chat(port: u16, alias: &str) -> String {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .no_proxy()
        .build()
        .expect("the chat client can be built");
    let response = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .json(&json!({
            "model": alias,
            "messages": [{"role": "user", "content": "Answer with one word: hello?"}],
            "max_tokens": 8,
            "temperature": 0,
            "stream": false
        }))
        .send()
        .await
        .unwrap_or_else(|e| panic!("chat on port {port} failed: {e}"));
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    assert!(
        status.is_success(),
        "chat on port {port} answered {status}: {body}"
    );
    let value: serde_json::Value = serde_json::from_str(&body)
        .unwrap_or_else(|e| panic!("chat on port {port} was not JSON: {e}: {body}"));
    value["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .to_string()
}

async fn wait_closed(port: u16) {
    let started = Instant::now();
    while port_open(port) {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "port {port} is still open after the stop"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

#[tokio::test]
#[ignore = "needs PLINTH_LLAMA_BUILD and PLINTH_LLAMA_GGUF"]
async fn pec_v1_llama_cpp_reference_adapter() {
    let Some(build_dir) = env("PLINTH_LLAMA_BUILD").map(PathBuf::from) else {
        eprintln!("not run: PLINTH_LLAMA_BUILD is not set");
        return;
    };
    let Some(gguf) = env("PLINTH_LLAMA_GGUF").map(PathBuf::from) else {
        eprintln!("not run: PLINTH_LLAMA_GGUF is not set");
        return;
    };
    let server = find_server(&build_dir)
        .unwrap_or_else(|| panic!("no llama-server in {}", build_dir.display()));
    assert!(gguf.is_file(), "the GGUF {} is missing", gguf.display());

    let work = test_dir();
    eprintln!("test folder: {}", work.display());
    let library_root = work.join(format!("library-{}", std::process::id()));
    std::fs::create_dir_all(&library_root).expect("the temporary library can be made");
    let library = Library::new(&library_root);
    let downloader =
        Arc::new(RuntimeDownloader::new(library.root()).expect("the downloader can be built"));
    let adapter = LlamaCppAdapter::new(library, downloader);

    let version = env("PLINTH_LLAMA_VERSION").unwrap_or_else(|| "external".into());
    let build = installed(build_dir.clone(), server, version);
    let manifest = manifest_for(&build);
    let engine = LlamaCppEngine::new(adapter, manifest, None);

    let (files, model) = model_ref_of(&gguf);
    eprintln!(
        "model: {} ({} bytes, {} shard(s)); build: {}",
        gguf.display(),
        files.total_bytes,
        files.shards.len(),
        build.root.display()
    );
    let mut options = cpu_options();
    options.context = Some(2048);
    let prepared = prepared(&build, model, options);
    let preset = preset();
    let hw = cpu_hardware();

    let port_a = free_port().expect("a free port for instance A");
    let port_b = free_port().expect("a free port for instance B");
    assert_ne!(port_a, port_b);

    // The same prepared value, twice, at two caller ports.
    let spec_a = engine
        .launch(&prepared, &preset, &hw, port_a)
        .expect("instance A's launch spec");
    let spec_b = engine
        .launch(&prepared, &preset, &hw, port_b)
        .expect("instance B's launch spec");
    assert_eq!(spec_a.endpoint.port, port_a);
    assert_eq!(spec_b.endpoint.port, port_b);
    let args_without_port = |spec: &plinth_engines::contract::LaunchSpec, port: u16| {
        spec.args
            .iter()
            .map(|a| {
                if a == &port.to_string() {
                    "<port>".to_string()
                } else {
                    a.clone()
                }
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        args_without_port(&spec_a, port_a),
        args_without_port(&spec_b, port_b),
        "the same prepared value has the same argv apart from the caller's port"
    );

    let canonical_a = spec_a
        .validate(&build_dir, port_a)
        .expect("instance A's spec validates");
    let canonical_b = spec_b
        .validate(&build_dir, port_b)
        .expect("instance B's spec validates");

    let mut running_a = Running::start(&spec_a, &canonical_a, &work);
    let ready_a = wait_ready(&engine, &spec_a, &running_a, Duration::from_secs(180)).await;
    let mut running_b = Running::start(&spec_b, &canonical_b, &work);
    let ready_b = wait_ready(&engine, &spec_b, &running_b, Duration::from_secs(180)).await;

    let reply_a = chat(port_a, &spec_a.endpoint.alias).await;
    let reply_b = chat(port_b, &spec_b.endpoint.alias).await;
    eprintln!(
        "instance A: port {port_a}, pid {}, binding {}, ready in {ready_a:?}, reply {:?}",
        running_a.pid(),
        binding(&spec_a),
        reply_a
    );
    eprintln!(
        "instance B: port {port_b}, pid {}, binding {}, ready in {ready_b:?}, reply {:?}",
        running_b.pid(),
        binding(&spec_b),
        reply_b
    );

    assert_eq!(
        engine.stop(&spec_a),
        None,
        "llama.cpp has no graceful stop request"
    );
    running_a.stop();
    wait_closed(port_a).await;
    let reply_b_after_a_stopped = chat(port_b, &spec_b.endpoint.alias).await;
    eprintln!("instance B after A stopped: reply {reply_b_after_a_stopped:?}");

    let pid_a = running_a.pid();
    let pid_b = running_b.pid();
    running_b.stop();
    wait_closed(port_b).await;
    assert!(
        !pid_alive(pid_a),
        "instance A's process tree survived the stop"
    );
    assert!(
        !pid_alive(pid_b),
        "instance B's process tree survived the stop"
    );

    eprintln!("both stopped: ports {port_a} and {port_b} closed, pids {pid_a} and {pid_b} exited");
}
