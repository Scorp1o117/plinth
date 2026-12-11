//! The real-build proof for the llama.cpp reference bridge (Nexus phase 2a).
//!
//! Ignored by default: it needs an installed `llama-server` and a small GGUF, named by
//! `PLINTH_LLAMA_BUILD` (the build folder), `PLINTH_LLAMA_GGUF` and `PLINTH_LLAMA_TEST_DIR`.
//! `PLINTH_LLAMA_BACKEND` is `cpu` (default) or `cuda12`/`cuda13`/`vulkan`. The CPU proof starts the
//! **same** `Prepared` value twice; the CUDA proof uses one prepared value per card so instance A and
//! instance B can be bound to GPU 0 and GPU 1. Both check readiness, one chat request each, stop the
//! first and check the second still answers, then stop both and check the ports and process trees.
//!
//! Run it on a machine that has all of it:
//!
//! ```text
//! PLINTH_LLAMA_BUILD=C:\...\llama PLINTH_LLAMA_GGUF=F:\...\model.gguf \
//! PLINTH_LLAMA_TEST_DIR=F:\...\pec-llama-proof \
//!   CARGO_BUILD_JOBS=4 cargo test -p plinth-engines --test contract_llama -- --ignored --nocapture
//! ```

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use plinth_engines::contract::{
    Engine, EngineBuild, ModelRef, Prepared, ProbeRequest, ProbeResult, ProbeRunner, Readiness,
};
use plinth_engines::download::RuntimeDownloader;
use plinth_engines::hardware::{Devices, HardwareFacts};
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

fn backend() -> Backend {
    match env("PLINTH_LLAMA_BACKEND").as_deref() {
        Some("cuda12") => Backend::Cuda12,
        Some("cuda13") => Backend::Cuda13,
        Some("vulkan") => Backend::Vulkan,
        _ => Backend::Cpu,
    }
}

fn model_ref_of(path: &Path) -> (ModelFiles, ModelRef) {
    let model = ModelFiles::from_gguf(path).expect("the GGUF header can be read");
    let reference = model_ref(&model);
    (model, reference)
}

fn installed(
    build_dir: PathBuf,
    server: PathBuf,
    version: String,
    backend: Backend,
) -> InstalledBuild {
    InstalledBuild {
        build: BuildRef {
            engine: EngineId::LlamaCpp,
            version,
            backend,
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
        summary: "The proof preset: a small explicit context.".into(),
    }
}

fn hardware(backend: Backend) -> HardwareFacts {
    if backend == Backend::Cpu {
        HardwareFacts {
            gpus: Vec::new(),
            ram_total_bytes: 0,
            ram_free_bytes: None,
        }
    } else {
        let hw = HardwareFacts::probe_basic();
        assert!(
            !hw.gpus.is_empty(),
            "the CUDA proof found no graphics card in HardwareFacts"
        );
        hw
    }
}

fn options(backend: Backend, card: usize) -> LaunchOptions {
    let mut options = cpu_options();
    options.context = Some(2048);
    options.tuning.threads = Some(8);
    if backend == Backend::Cpu {
        options.force_cpu = true;
        options.tuning.devices = Some(Devices::Cpu);
    } else {
        options.force_cpu = false;
        options.tuning.devices = Some(Devices::Cards(vec![card]));
    }
    options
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
    let device = spec
        .args
        .iter()
        .position(|a| a == "--device")
        .and_then(|i| spec.args.get(i + 1));
    let visible = spec
        .env
        .get("CUDA_VISIBLE_DEVICES")
        .map(String::as_str)
        .unwrap_or("unset");
    let env = spec
        .env
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(", ");
    match device {
        Some(device) => format!("--device {device}; CUDA_VISIBLE_DEVICES={visible}; env [{env}]"),
        None if spec.args.windows(2).any(|w| w[0] == "-ngl" && w[1] == "0") => {
            "CPU only (-ngl 0; no --device)".into()
        }
        None => format!("engine-chosen (no --device); CUDA_VISIBLE_DEVICES={visible}; env [{env}]"),
    }
}

fn gpu_memory() -> String {
    match Command::new("nvidia-smi")
        .args([
            "--query-gpu=index,memory.used,memory.free",
            "--format=csv,noheader",
        ])
        .output()
    {
        Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_string(),
        Err(e) => format!("nvidia-smi could not be read: {e}"),
    }
}

fn gpu_compute_apps() -> String {
    match Command::new("nvidia-smi")
        .args([
            "--query-compute-apps=pid,process_name,used_memory",
            "--format=csv,noheader",
        ])
        .output()
    {
        Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_string(),
        Err(e) => format!("nvidia-smi compute apps could not be read: {e}"),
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

struct ChatReply {
    text: String,
    field: &'static str,
}

async fn chat(port: u16, alias: &str) -> ChatReply {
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
            "max_tokens": 64,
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
    let message = &value["choices"][0]["message"];
    let content = message["content"].as_str().unwrap_or("");
    let reasoning = message["reasoning_content"]
        .as_str()
        .or_else(|| message["reasoning"].as_str())
        .unwrap_or("");
    let (text, field) = if !content.trim().is_empty() {
        (content, "content")
    } else if !reasoning.trim().is_empty() {
        (reasoning, "reasoning_content")
    } else {
        panic!("chat on port {port} had neither content nor reasoning_content: {body}");
    };
    ChatReply {
        text: text.to_string(),
        field,
    }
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

/// The smallest stand-in for the registry's runner: it starts the build's own program, gives it only
/// the environment and working folder the request names, and returns its output or a timeout. It is
/// the only way this proof lets `device_set` run `--help`/`--list-devices`.
struct ProcessProbeRunner;

impl ProbeRunner for ProcessProbeRunner {
    fn run(&self, request: &ProbeRequest) -> ProbeResult {
        let mut command = Command::new(&request.executable);
        command
            .args(&request.args)
            .envs(&request.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(cwd) = &request.cwd {
            command.current_dir(cwd);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => {
                return ProbeResult::Failed {
                    message: format!("the build could not be started: {e}"),
                }
            }
        };
        let out = child.stdout.take();
        let err = child.stderr.take();
        let out_thread = std::thread::spawn(move || read_stream(out));
        let err_thread = std::thread::spawn(move || read_stream(err));
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    let stdout = out_thread.join().unwrap_or_default();
                    let stderr = err_thread.join().unwrap_or_default();
                    return ProbeResult::Output {
                        stdout,
                        stderr,
                        exit_code: status.code(),
                    };
                }
                Ok(None) if started.elapsed() < request.timeout => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let stderr = err_thread.join().unwrap_or_default();
                    return ProbeResult::TimedOut { stderr };
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = out_thread.join();
                    let _ = err_thread.join();
                    return ProbeResult::Failed {
                        message: e.to_string(),
                    };
                }
            }
        }
    }
}

fn read_stream<R: Read>(stream: Option<R>) -> String {
    let mut text = String::new();
    if let Some(mut stream) = stream {
        let _ = stream.read_to_string(&mut text);
    }
    text
}

#[tokio::test]
#[ignore = "needs PLINTH_LLAMA_BUILD, PLINTH_LLAMA_GGUF and PLINTH_LLAMA_TEST_DIR"]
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

    let backend = backend();
    let work = test_dir();
    eprintln!("test folder: {}", work.display());
    let library_root = work.join(format!("library-{}", std::process::id()));
    std::fs::create_dir_all(&library_root).expect("the temporary library can be made");
    let library = Library::new(&library_root);
    let downloader =
        Arc::new(RuntimeDownloader::new(library.root()).expect("the downloader can be built"));
    let adapter = LlamaCppAdapter::new(library, downloader);

    let version = env("PLINTH_LLAMA_VERSION").unwrap_or_else(|| "external".into());
    let build = installed(build_dir.clone(), server, version, backend);
    let manifest = manifest_for(&build);
    let runner: Option<Arc<dyn ProbeRunner>> = if backend == Backend::Cpu {
        None
    } else {
        Some(Arc::new(ProcessProbeRunner))
    };
    let engine = LlamaCppEngine::new(adapter, manifest, runner);

    let (files, model) = model_ref_of(&gguf);
    eprintln!(
        "model: {} ({} bytes, {} shard(s)); build: {}; backend: {:?}",
        gguf.display(),
        files.total_bytes,
        files.shards.len(),
        build.root.display(),
        backend
    );
    let hw = hardware(backend);
    let prepared_a = prepared(&build, model.clone(), options(backend, 0));
    let prepared_b = if backend == Backend::Cpu {
        prepared(&build, model, options(backend, 0))
    } else {
        prepared(&build, model, options(backend, 1))
    };
    let preset = preset();

    if backend != Backend::Cpu {
        eprintln!(
            "cards: {:?}",
            hw.gpus.iter().map(|g| &g.name).collect::<Vec<_>>()
        );
        eprintln!("device set A: {:?}", engine.device_set(&prepared_a, &hw));
        eprintln!("device set B: {:?}", engine.device_set(&prepared_b, &hw));
        eprintln!("nvidia-smi before launch: {}", gpu_memory());
    }

    let port_a = free_port().expect("a free port for instance A");
    let port_b = free_port().expect("a free port for instance B");
    assert_ne!(port_a, port_b);

    let spec_a = engine
        .launch(&prepared_a, &preset, &hw, port_a)
        .expect("instance A's launch spec");
    let spec_b = engine
        .launch(&prepared_b, &preset, &hw, port_b)
        .expect("instance B's launch spec");
    assert_eq!(spec_a.endpoint.port, port_a);
    assert_eq!(spec_b.endpoint.port, port_b);
    assert_eq!(
        binding(&spec_a).contains("CPU only"),
        backend == Backend::Cpu
    );
    if backend == Backend::Cpu {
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
    } else {
        assert_ne!(
            binding(&spec_a),
            binding(&spec_b),
            "the two cards must be bound differently"
        );
        assert!(
            binding(&spec_a).contains("CUDA0"),
            "A: {}",
            binding(&spec_a)
        );
        assert!(
            binding(&spec_b).contains("CUDA1"),
            "B: {}",
            binding(&spec_b)
        );
    }

    let canonical_a = spec_a
        .validate(&build_dir, port_a)
        .expect("instance A's spec validates");
    let canonical_b = spec_b
        .validate(&build_dir, port_b)
        .expect("instance B's spec validates");

    let mut running_a = Running::start(&spec_a, &canonical_a, &work);
    let ready_a = wait_ready(&engine, &spec_a, &running_a, Duration::from_secs(300)).await;
    let mut running_b = Running::start(&spec_b, &canonical_b, &work);
    let ready_b = wait_ready(&engine, &spec_b, &running_b, Duration::from_secs(300)).await;

    if backend != Backend::Cpu {
        eprintln!(
            "nvidia-smi while both run:
{}
compute apps:
{}",
            gpu_memory(),
            gpu_compute_apps()
        );
    }

    let reply_a = chat(port_a, &spec_a.endpoint.alias).await;
    let reply_b = chat(port_b, &spec_b.endpoint.alias).await;
    eprintln!(
        "instance A: port {port_a}, pid {}, binding {}, ready in {ready_a:?}, reply {:?} from {}",
        running_a.pid(),
        binding(&spec_a),
        reply_a.text,
        reply_a.field
    );
    eprintln!(
        "instance B: port {port_b}, pid {}, binding {}, ready in {ready_b:?}, reply {:?} from {}",
        running_b.pid(),
        binding(&spec_b),
        reply_b.text,
        reply_b.field
    );

    assert_eq!(
        engine.stop(&spec_a),
        None,
        "llama.cpp has no graceful stop request"
    );
    running_a.stop();
    wait_closed(port_a).await;
    let reply_b_after_a_stopped = chat(port_b, &spec_b.endpoint.alias).await;
    eprintln!(
        "instance B after A stopped: reply {:?} from {}",
        reply_b_after_a_stopped.text, reply_b_after_a_stopped.field
    );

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
