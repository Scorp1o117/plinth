//! Test support: a fake engine process (this very test binary re-run on a hidden test), and an
//! adapter that launches it. Lets the supervisor and gateway be tested end to end without a model.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Router;
use plinth_engines::adapter::{EngineAdapter, Progress};
use plinth_engines::*;

/// Name of the hidden test that turns the test binary into the fake engine.
pub const FAKE_TEST: &str = "fake_engine_process";

pub fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

/// Real process liveness for lifecycle assertions. `job::process_alive` intentionally answers
/// true on non-Windows hosts, so it must not be used as a test's cleanup completion condition.
#[cfg(windows)]
pub fn process_gone(pid: u32) -> bool {
    !plinth_engines::job::process_alive(pid)
}

#[cfg(target_os = "linux")]
pub fn process_gone(pid: u32) -> bool {
    !std::path::Path::new(&format!("/proc/{pid}")).exists()
}

#[cfg(all(unix, not(target_os = "linux")))]
pub fn process_gone(pid: u32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // Only ESRCH proves that the child is gone. EPERM and every spawn/access error mean
    // "not observed gone", never permission to declare the process exited.
    let result = unsafe { kill(pid as i32, 0) };
    result != 0 && std::io::Error::last_os_error().raw_os_error() == Some(3)
}

/// Tests that listen on all adapters are opt-in (`PLINTH_TEST_WIDE_BIND=1`): Windows Firewall asks once per test
/// executable path, and the test binaries carry Plinth's icon and publisher. Everything else stays on loopback.
pub fn wide_bind() -> Option<()> {
    if std::env::var("PLINTH_TEST_WIDE_BIND").ok().as_deref() == Some("1") {
        return Some(());
    }
    eprintln!("skipped: set PLINTH_TEST_WIDE_BIND=1 (binds all adapters, Windows Firewall will ask)");
    None
}

/// Body of the hidden test: serves a tiny OpenAI-style (and optionally Anthropic-style) API.
pub fn run_fake_engine() {
    let port: u16 = env_or("PLINTH_FAKE_PORT", "0").parse().unwrap();
    let name = env_or("PLINTH_FAKE_NAME", "fake");
    let messages = env_or("PLINTH_FAKE_MESSAGES", "1") == "1";
    let load_ms: u64 = env_or("PLINTH_FAKE_LOAD_MS", "0").parse().unwrap();
    if env_or("PLINTH_FAKE_BLOCK_ACCESS_LOG", "0") == "1" {
        // A directory where the gateway will want its access log: the start succeeds and opening the log then fails.
        if let Ok(rd) = std::fs::read_dir("runs") {
            let newest = rd
                .flatten()
                .filter(|e| e.path().is_dir())
                .max_by_key(|e| e.metadata().and_then(|m| m.modified()).ok());
            if let Some(e) = newest {
                let _ = std::fs::create_dir_all(e.path().join("access.jsonl"));
            }
        }
    }
    let exit_after: Option<u64> = std::env::var("PLINTH_FAKE_EXIT_AFTER_MS").ok().and_then(|v| v.parse().ok());
    if let Some(p) = std::env::var_os("PLINTH_FAKE_HOLD_FILE") {
        // Hold a file closed to every other program until this process exits, and say when it is held: a test proves the process is
        // really gone by opening it.
        let p = std::path::PathBuf::from(p);
        #[cfg(windows)]
        let hold = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new().read(true).share_mode(0).open(&p).ok()
        };
        #[cfg(not(windows))]
        let hold = std::fs::OpenOptions::new().read(true).open(&p).ok();
        if let Some(f) = hold {
            let _ = std::fs::write(p.with_extension("ready"), b"1");
            std::mem::forget(f); // open until the process ends
        }
    }
    if let Some(ms) = std::env::var("PLINTH_FAKE_HELPER_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        // A helper process that outlives the root but stays in the engine's job: the supervisor must take the whole job down before
        // it lets go of the model's locks. It is spawned a moment after the engine started, so it is created by a process that is
        // already in the job (a child created before the assignment would not join it on Windows).
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            #[cfg(windows)]
            let _ = std::process::Command::new("cmd")
                .args(["/C", "ping", "-n", &(ms / 1000 + 3).to_string(), "127.0.0.1"])
                .stdout(std::process::Stdio::null())
                .spawn();
            #[cfg(not(windows))]
            let _ = std::process::Command::new("sleep").arg((ms / 1000 + 3).to_string()).spawn();
        });
    }
    eprintln!("fake engine {name}: loading model ({load_ms} ms)");
    let llama_log = env_or("PLINTH_FAKE_LLAMA_LOG", "0") == "1";
    if llama_log {
        eprintln!("0.00.133.827 I srv    load_model: loading model 'fake.gguf'");
    }
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async move {
        let started = std::time::Instant::now();
        if llama_log {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(load_ms * 7 / 10)).await;
                eprintln!("0.00.470.972 I cmn          init: llama threadpool init, n_threads = 8");
                tokio::time::sleep(Duration::from_millis(load_ms * 2 / 10)).await;
                eprintln!("0.00.606.998 I srv    load_model: initializing, n_slots = 1, n_ctx_slot = 4096");
            });
        }
        if let Some(ms) = exit_after {
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                eprintln!("boom: CUDA out of memory (simulated)");
                std::process::exit(3);
            });
        }
        let app = Router::new().fallback(move |req: Request| {
            let name = name.clone();
            async move { fake_handler(req, &name, messages, started, load_ms).await }
        });
        let l = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        axum::serve(l, app).await.unwrap();
    });
}

fn json(status: u16, v: serde_json::Value) -> Response {
    let mut r = Response::new(Body::from(v.to_string()));
    *r.status_mut() = StatusCode::from_u16(status).unwrap();
    r.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
    r
}

fn sse(parts: Vec<(u64, String)>) -> Response {
    let s = futures_util::stream::unfold(parts.into_iter(), |mut it| async move {
        let (delay, text) = it.next()?;
        tokio::time::sleep(Duration::from_millis(delay)).await;
        Some((Ok::<_, std::io::Error>(bytes::Bytes::from(text)), it))
    });
    let mut r = Response::new(Body::from_stream(s));
    r.headers_mut().insert(header::CONTENT_TYPE, "text/event-stream".parse().unwrap());
    r
}

/// The line the owner's RTX 5070 Ti Basalt run wrote to its log before exiting (run
/// `20261209-224040-basalt`). The fake engine prints it to stderr and exits when asked for its
/// first chat completion, like the real one did on the warm-up request.
pub const REFUSED_BUDGET_LINE: &str = "error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3";

async fn fake_handler(req: Request, name: &str, messages: bool, started: std::time::Instant, load_ms: u64) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default();
    let v: serde_json::Value = serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
    let stream = v.get("stream").and_then(|s| s.as_bool()).unwrap_or(false);
    if path == "/v1/chat/completions" && method.as_str() == "POST" && env_or("PLINTH_FAKE_EXIT_ON_FIRST_CHAT", "0") == "1" {
        // the engine behind /health has not loaded the model: on the first completion it writes
        // its own refusal to stderr and the process exits, so the warm-up request is its last one
        eprintln!("{REFUSED_BUDGET_LINE}");
        std::process::exit(3);
    }
    if path == "/v1/messages" && env_or("PLINTH_FAKE_EXIT_ON_PROBE", "0") == "1" {
        // the host's native API probe: the engine dies exactly while it is being asked (the crash the host must notice before it
        // publishes the instance)
        eprintln!("fake engine {name}: exiting while its native API is probed");
        std::process::exit(3);
    }
    if method.as_str() == "POST" {
        // a slow engine: it does not even send headers for this long
        if let Some(ms) = std::env::var("PLINTH_FAKE_SLOW_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
        // an engine that dies after the first words of a stream
        if stream && path == "/v1/chat/completions" && env_or("PLINTH_FAKE_BREAK_STREAM", "0") == "1" {
            let c = |d: serde_json::Value| format!("data: {}\n\n", serde_json::json!({"id": "chatcmpl-f1", "choices": [d]}));
            let s = futures_util::stream::unfold(0u8, move |i| {
                let role = c(serde_json::json!({"delta": {"role": "assistant", "content": ""}}));
                let hello = c(serde_json::json!({"delta": {"content": "Hello there my friend"}}));
                async move {
                    match i {
                        0 => Some((Ok::<_, std::io::Error>(bytes::Bytes::from(role)), 1)),
                        1 => {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            Some((Ok(bytes::Bytes::from(hello)), 2))
                        }
                        2 => {
                            tokio::time::sleep(Duration::from_millis(100)).await;
                            Some((Err(std::io::Error::other("engine died")), 3))
                        }
                        _ => None,
                    }
                }
            });
            let mut r = Response::new(Body::from_stream(s));
            r.headers_mut().insert(header::CONTENT_TYPE, "text/event-stream".parse().unwrap());
            return r;
        }
    }
    match (method.as_str(), path.as_str()) {
        ("GET", "/health") => {
            if started.elapsed() < Duration::from_millis(load_ms) {
                json(503, serde_json::json!({"error": {"message": "Loading model", "code": 503}}))
            } else {
                json(200, serde_json::json!({"status": "ok"}))
            }
        }
        ("GET", "/v1/models") => json(200, serde_json::json!({"object": "list", "data": [{"id": name, "object": "model"}]})),
        ("POST", "/v1/chat/completions") if stream && env_or("PLINTH_FAKE_TOKEN_MS", "0") != "0" => {
            // a paced stream: `max_tokens` chunks of one word, one every PLINTH_FAKE_TOKEN_MS, then usage and timings
            let ms: u64 = env_or("PLINTH_FAKE_TOKEN_MS", "0").parse().unwrap_or(0);
            let n = v.get("max_tokens").and_then(|m| m.as_u64()).unwrap_or(30);
            let c = |d: serde_json::Value| format!("data: {}\n\n", serde_json::json!({"id": "chatcmpl-f1", "choices": [d]}));
            let mut parts: Vec<(u64, String)> = vec![(0, c(serde_json::json!({"delta": {"role": "assistant", "content": ""}})))];
            parts.extend((0..n).map(|i| (if i == 0 { 300 } else { ms }, c(serde_json::json!({"delta": {"content": "w "}})))));
            parts.push((0, c(serde_json::json!({"delta": {}, "finish_reason": "stop"}))));
            parts.push((0, format!("data: {}\n\n", serde_json::json!({"id": "chatcmpl-f1", "choices": [], "usage": {"prompt_tokens": 4, "completion_tokens": n}, "timings": {"prompt_per_second": 1000.0, "predicted_per_second": 1000.0 / ms as f64}}))));
            parts.push((0, "data: [DONE]\n\n".to_string()));
            sse(parts)
        }
        ("POST", "/v1/chat/completions") if stream => {
            let c = |d: serde_json::Value| format!("data: {}\n\n", serde_json::json!({"id": "chatcmpl-f1", "choices": [d]}));
            sse(vec![
                (0, c(serde_json::json!({"delta": {"role": "assistant", "content": ""}}))),
                (150, c(serde_json::json!({"delta": {"content": "Hello"}}))),
                (150, c(serde_json::json!({"delta": {"content": format!(" from {name}")}}))),
                (150, c(serde_json::json!({"delta": {}, "finish_reason": "stop"}))),
                (0, format!("data: {}\n\n", serde_json::json!({"id": "chatcmpl-f1", "choices": [], "usage": {"prompt_tokens": 4, "completion_tokens": 3}}))),
                (0, "data: [DONE]\n\n".to_string()),
            ])
        }
        ("POST", "/v1/chat/completions") if v.get("ignore_eos").and_then(|b| b.as_bool()).unwrap_or(false) => {
            // A bench request (the one marker it writes): the engine ignores EOS and generates
            // `max_tokens`. Answer as a cooperative engine does — that many words, usage counted from
            // the prompt — and take a moment, so a test can cancel a run that is still going. No
            // `timings`: the Strata family's chat replies do not carry them, which is why the bench
            // measures the whole reply and leaves decode unset without them.
            let n = v.get("max_tokens").and_then(|m| m.as_u64()).unwrap_or(3);
            let prompt_tokens = v.pointer("/messages/0/content").and_then(|p| p.as_str()).map_or(4, |p| p.split_whitespace().count() as u64);
            tokio::time::sleep(Duration::from_millis(40 + n)).await;
            json(
                200,
                serde_json::json!({
                    "id": "chatcmpl-f1", "object": "chat.completion", "model": name,
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "w ".repeat(n as usize)}, "finish_reason": "length"}],
                    "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": n},
                    "seen_model": v.get("model"),
                }),
            )
        }
        ("POST", "/v1/chat/completions") => json(
            200,
            serde_json::json!({
                "id": "chatcmpl-f1", "object": "chat.completion", "model": name,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": format!("Hello from {name}")}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 4, "completion_tokens": 3},
                "seen_model": v.get("model"),
            }),
        ),
        ("POST", "/v1/completions") if stream => {
            // a streamed text completion: `max_tokens` words, then usage and llama.cpp-style timings
            let n = v.get("max_tokens").and_then(|m| m.as_u64()).unwrap_or(16);
            let prompt_tokens = v.get("prompt").and_then(|p| p.as_str()).map_or(0, |p| p.split_whitespace().count()) as u64;
            let mut parts: Vec<(u64, String)> = (0..n).map(|i| (if i == 0 { 40 } else { 3 }, format!("data: {}\n\n", serde_json::json!({"choices": [{"text": "w "}]})))).collect();
            let fin = serde_json::json!({"choices": [], "usage": {"prompt_tokens": prompt_tokens, "completion_tokens": n}, "timings": {"prompt_per_second": 1000.0, "predicted_per_second": 100.0}});
            parts.push((0, format!("data: {fin}\n\n")));
            parts.push((0, "data: [DONE]\n\n".to_string()));
            sse(parts)
        }
        ("POST", "/v1/completions") => json(200, serde_json::json!({"object": "text_completion", "choices": [{"text": format!("done by {name}")}]})),
        ("POST", "/v1/embeddings") => json(200, serde_json::json!({"object": "list", "data": [{"embedding": [0.1, 0.2]}]})),
        ("POST", "/v1/messages") if messages => {
            if v["messages"].as_array().map_or(true, |m| m.is_empty()) {
                return json(400, serde_json::json!({"type": "error", "error": {"type": "invalid_request_error", "message": "messages required"}}));
            }
            if stream {
                sse(vec![
                    (0, "event: message_start\ndata: {\"type\":\"message_start\",\"native\":true}\n\n".into()),
                    (100, "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n".into()),
                ])
            } else {
                json(200, serde_json::json!({"type": "message", "fake_native": true, "content": [{"type": "text", "text": format!("native {name}")}]}))
            }
        }
        _ => json(404, serde_json::json!({"error": {"code": 404, "message": "File Not Found"}})),
    }
}

pub struct FakeAdapter {
    pub library: Library,
    pub name: String,
    pub messages: bool,
    pub load_ms: u64,
    pub exit_after_ms: Option<u64>,
    /// The engine waits this long before answering any POST.
    pub slow_ms: u64,
    /// Stream chat completions one word every this many milliseconds.
    pub token_ms: u64,
    /// Present itself as llama.cpp and print its milestone log lines (for the loading progress).
    pub llama: bool,
    /// A chat stream dies with an error after the first words.
    pub break_stream: bool,
    /// Report this engine id instead of Strata (or llama.cpp when `llama` is set), to meet an engine's own rules.
    pub engine: Option<EngineId>,
    /// The build the plan reports (the resource check treats anything but `Cpu` as a start that needs the graphics card).
    pub backend: Backend,
    /// The devices the build's own backend lists (`--list-devices`); the binding to the probed card is decided from them.
    /// `None`: the adapter binds nothing (as most engines do).
    pub devices: Option<Vec<plinth_engines::devices::BackendDevice>>,
    /// The identity of the model files the plan reports (what a user approved). `None`: the plan names none.
    pub identity: Option<InputIdentity>,
    /// Counts real starts of this engine (`launch_spec` is asked once per start, and never by a plan, a probe or the recommendation).
    pub starts: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    /// Make the fake engine put a directory where the gateway opens `access.jsonl`, so that post-start step fails.
    pub block_access_log: bool,
    /// The fake engine holds this file closed to everyone until it exits (a test proves the process really ended).
    pub hold_file: Option<PathBuf>,
    /// The fake engine spawns a helper that keeps running in its job after the root exits.
    pub helper_ms: Option<u64>,
    /// Fails the first `warm_up` with a `StartFailed`, so the host's retry path runs.
    pub fail_first_warm_up: bool,
    /// With `fail_first_warm_up`: leaves an MTP journal on every model shard as the first attempt fails, as a maintenance job that
    /// wrote one between the attempts would.
    pub journal_on_first_failure: bool,
    /// The shards of the last plan this adapter prepared (the fake's `warm_up` has no other way to find them).
    pub last_shards: std::sync::Mutex<Vec<PathBuf>>,
    /// Exits (code 3) when the host probes the native API, so the instance crashes during that probe.
    pub exit_on_probe: bool,
    /// Print [`REFUSED_BUDGET_LINE`] to stderr and exit (code 3) on the first chat completion:
    /// a Basalt-shaped engine that answers /health, then refuses its first request over a
    /// resident budget and exits, like the owner's 16 GB run.
    pub exit_on_first_chat: bool,
    /// When set, the plan's input identity is content `fake-content-<n>`; `retry_launch` bumps it once, as a maintenance job that
    /// replaced the model between the first attempt and the retry would.
    pub retry_input_change: Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,
    /// Counts `warm_up` calls (for `fail_first_warm_up`).
    pub warm_ups: std::sync::atomic::AtomicUsize,
    /// The derived-files state the plan reports (`missing`/`stale` = not prepared, `ready` = prepared).
    /// `None`: the plan has no derived files at all, like the engines that read the model in place.
    pub derived_state: Option<String>,
    /// Dynamic variant of `derived_state` for tests whose plan depends on the library's current build records.
    pub derived_state_fn: Option<std::sync::Arc<dyn Fn() -> Option<String> + Send + Sync>>,
    /// Output size the plan reports when it has derived files.
    pub derived_needs_bytes: u64,
    /// Counts `prepare` calls, so a test can prove a request-driven start converted nothing.
    pub prepares: Option<std::sync::Arc<std::sync::atomic::AtomicUsize>>,
    /// When set, the launch spec carries `-ngl N` computed from the effective devices' free
    /// video memory in the `hw` given to `launch_spec` (an explicit `gpu_layers` wins).
    pub report_hw_budget: bool,
    /// When set, `launch_notes` reports the free video memory of all probed cards.
    pub note_hw_budget: bool,
    /// Launch the real `plinth_fake_engine` helper with `--port`/`--alias` instead of this test
    /// binary's hidden fake-engine test, so arbitrary engine arguments (such as `-ngl`) can be
    /// passed to the child exactly as a real adapter would.
    pub use_helper: bool,
}

impl FakeAdapter {
    pub fn new(library: &Library, name: &str) -> Self {
        Self {
            library: library.clone(),
            name: name.into(),
            messages: true,
            load_ms: 0,
            exit_after_ms: None,
            slow_ms: 0,
            token_ms: 0,
            llama: false,
            break_stream: false,
            engine: None,
            backend: Backend::Cpu,
            devices: None,
            identity: None,
            starts: None,
            block_access_log: false,
            hold_file: None,
            helper_ms: None,
            fail_first_warm_up: false,
            journal_on_first_failure: false,
            last_shards: std::sync::Mutex::new(Vec::new()),
            exit_on_probe: false,
            exit_on_first_chat: false,
            retry_input_change: None,
            warm_ups: std::sync::atomic::AtomicUsize::new(0),
            derived_state: None,
            derived_state_fn: None,
            derived_needs_bytes: 0,
            prepares: None,
            report_hw_budget: false,
            note_hw_budget: false,
            use_helper: false,
        }
    }
}

pub fn dummy_model() -> ModelFiles {
    // A real (tiny) file, created once per test process: a start locks the model file by its identity, so the file has to exist. All
    // the starts in one test process share it, which is fine (their locks are shared ones).
    static DUMMY: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let path = DUMMY.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("plinth-dummy-model-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("dummy.gguf");
        std::fs::write(&p, b"GGUF").unwrap();
        p
    });
    ModelFiles { name: "dummy".into(), shards: vec![path.clone()], total_bytes: 1, facts: Default::default(), companions: vec![] }
}

impl EngineAdapter for FakeAdapter {
    fn gpu_plan(&self, _build: &InstalledBuild, _model: &plinth_engines::ModelFiles, hw: &HardwareFacts, opts: &plinth_engines::LaunchOptions) -> plinth_engines::GpuPlan {
        // the cards the launch asks for, with the fake build's `--list-devices` answer when a test gives one
        use plinth_engines::gpuplan::{GpuPlan, Supported};
        use plinth_engines::multigpu::ValueForm;
        let requested = opts.tuning.devices.clone().unwrap_or(plinth_engines::Devices::Auto);
        let set = hw.launch_gpus(&requested, None, false, false).0;
        let supported = Supported::DeviceList { flag: "--device", form: ValueForm::Comma };
        if set.is_empty() {
            return GpuPlan::cpu(requested, supported);
        }
        let assumed = hw.best_card(&set, None, None).map_or(set.clone(), |c| plinth_engines::GpuSet { indices: vec![c] });
        match self.devices.as_ref() {
            Some(listed) => match plinth_engines::devices::bind_cuda(listed, hw, &set) {
                GpuBinding::Devices(ids) => {
                    let mut plan = GpuPlan::cards(requested, supported, set, vec![]);
                    plan.binding = GpuBinding::Devices(ids);
                    plan
                }
                GpuBinding::Unmappable(why) => GpuPlan::engine_chooses(requested, supported, why, assumed, vec![]),
                GpuBinding::Unneeded => GpuPlan::cpu(requested, supported),
            },
            None => GpuPlan::cards(requested, supported, set, vec![]),
        }
    }
    fn id(&self) -> EngineId {
        if let Some(e) = self.engine {
            return e;
        }
        if self.llama {
            EngineId::LlamaCpp
        } else {
            EngineId::Strata
        }
    }
    fn probe_support(&self, _: &HardwareFacts) -> Support {
        Support { level: SupportLevel::Works, reasons: vec![], warnings: vec![] }
    }
    fn discover_existing(&self) -> Vec<FoundBuild> {
        vec![]
    }
    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.discover_existing()
    }
    fn recommend_build(&self, _: &HardwareFacts) -> Option<BuildRef> {
        None
    }
    fn install(&self, _: &BuildRef, _: &dyn Progress) -> Result<InstalledBuild> {
        Err(Error::Unsupported("fake".into()))
    }
    fn import(&self, _: &FoundBuild, _: &dyn Progress) -> Result<InstalledBuild> {
        Err(Error::Unsupported("fake".into()))
    }
    fn installed(&self) -> Vec<InstalledBuild> {
        vec![]
    }
    fn presets(&self) -> Vec<Preset> {
        vec![Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: String::new() }]
    }
    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        let exe = if self.use_helper {
            let path = option_env!("CARGO_BIN_EXE_plinth_fake_engine")
                .map(PathBuf::from)
                .unwrap_or_else(plinth_engines::contract::fake::helper_executable);
            assert!(path.is_file(), "the fake engine helper is not built at {}", path.display());
            path
        } else {
            std::env::current_exe().unwrap()
        };
        Ok(PrepPlan {
            engine: self.id(),
            model: model.clone(),
            options: opts.clone(),
            build: InstalledBuild {
                build: BuildRef { engine: self.id(), version: "fake".into(), backend: self.backend },
                root: exe.parent().unwrap().to_path_buf(),
                bin_dir: exe.parent().unwrap().to_path_buf(),
                server_exe: exe,
                mode: InstallMode::Referenced,
                commit: None,
                components: Default::default(),
            },
            steps: vec!["use the fake engine".into()],
            extra_disk_bytes: 0,
            warnings: vec![],
            derived: self.derived_state_fn.as_ref().and_then(|f| f()).or_else(|| self.derived_state.clone()).as_ref().map(|state| DerivedPlan {
                dir: self.library.root().join("derived"),
                fingerprint: "fake".into(),
                state: state.clone(),
                needs_bytes: self.derived_needs_bytes,
                write_exact: true,
                written_bytes: 0,
                free_bytes: None,
                conversion_steps: vec![],
            }),
            write_cap: None,
            input_identity: match &self.retry_input_change {
                Some(n) => Some(InputIdentity { id: format!("fake-content-{}", n.load(std::sync::atomic::Ordering::SeqCst)), hashed: true }),
                None => self.identity.clone(),
            },
            native_pack: None,
        })
    }
    fn prepare(&self, plan: &PrepPlan, _: &dyn Progress) -> Result<Prepared> {
        if let Some(n) = &self.prepares {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        self.prepared_readonly(plan)
    }

    fn resolve_inputs(&self, mut plan: PrepPlan, _: &dyn Progress) -> Result<PrepPlan> {
        *self.last_shards.lock().unwrap_or_else(|p| p.into_inner()) = plan.model.shards.clone();
        if let Some(n) = &self.retry_input_change {
            // The first read of the inputs returns the approved content; a retry re-reads them after the file was replaced (the
            // maintenance job that also made the first attempt fail did it), so the retry must refuse the changed content.
            let read = n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            plan.input_identity = Some(InputIdentity { id: format!("fake-content-{read}"), hashed: true });
        }
        Ok(plan)
    }

    fn warm_up(&self, spec: &LaunchSpec, timeout: std::time::Duration) -> Result<()> {
        let n = self.warm_ups.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.exit_on_first_chat {
            // Basalt-shaped: /health answered, but the model behind it refuses the first
            // completion. Send the one-token request for real (the process prints its
            // `error:` line and exits mid-answer) and carry the status it gave, exactly as
            // `basalt::warm_up_request` does.
            use std::io::{Read, Write};
            let fail = |reason: String| Error::StartFailed { reason, log_tail: String::new(), run_dir: None };
            let body = serde_json::json!({ "model": spec.endpoint.alias, "messages": [{ "role": "user", "content": "Hi" }], "max_tokens": 1, "stream": false }).to_string();
            let mut sock = std::net::TcpStream::connect(("127.0.0.1", spec.endpoint.port)).map_err(|e| fail(format!("could not reach the engine: {e}")))?;
            let _ = sock.set_read_timeout(Some(timeout));
            let req = format!("POST /v1/chat/completions HTTP/1.1
Host: 127.0.0.1:{}
Content-Type: application/json
Connection: close
Content-Length: {}

{}", spec.endpoint.port, body.len(), body);
            sock.write_all(req.as_bytes()).map_err(|e| fail(format!("could not send the first request: {e}")))?;
            let mut raw = Vec::new();
            let _ = sock.read_to_end(&mut raw);
            let text = String::from_utf8_lossy(&raw);
            let status: u16 = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
            if (200..300).contains(&status) {
                return Ok(());
            }
            let why = text.split("

").nth(1).unwrap_or("").trim();
            return Err(fail(format!("the engine refused its first request (HTTP {status}): {}", why.chars().take(600).collect::<String>())));
        }
        if self.fail_first_warm_up && n == 0 {
            if self.journal_on_first_failure {
                // a cross-process maintenance job that also made the first attempt fail left its journal behind, after the first
                // attempt had taken its locks and checked for one
                for shard in self.last_shards.lock().unwrap_or_else(|p| p.into_inner()).iter() {
                    let _ = std::fs::write(plinth_engines::mtp::journal_path(shard), b"MTPJRNL2");
                }
            }
            return Err(Error::StartFailed { reason: "the fake engine fails its first warm-up for the retry test".into(), log_tail: "fake: first warm-up failed".into(), run_dir: None });
        }
        Ok(())
    }

    fn retry_launch(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, _failure: &str) -> Option<(LaunchSpec, String)> {
        self.retry_input_change.as_ref()?;
        Some((self.launch_spec(prepared, preset, hw), "retrying with the same launch".into()))
    }
    fn launch_notes(&self, _prepared: &Prepared, hw: &HardwareFacts) -> Vec<String> {
        if !self.note_hw_budget {
            return Vec::new();
        }
        let free = hw.gpus.iter().filter_map(|g| g.vram_free_mib).sum::<u64>();
        vec![format!("hw-budget-free={free}")]
    }
    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        Ok(Prepared {
            engine: self.id(),
            model: plan.model.clone(),
            options: plan.options.clone(),
            build: plan.build.clone(),
            port: supervisor::free_port().unwrap(),
            fingerprint: "fake".into(),
            artifacts: Default::default(),
        })
    }
    fn launch_spec(&self, p: &Prepared, _: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        if let Some(n) = &self.starts {
            n.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let mut env: BTreeMap<String, String> = BTreeMap::new();
        env.insert("PLINTH_FAKE_PORT".into(), p.port.to_string());
        env.insert("PLINTH_FAKE_NAME".into(), self.name.clone());
        env.insert("PLINTH_FAKE_MESSAGES".into(), if self.messages { "1" } else { "0" }.into());
        env.insert("PLINTH_FAKE_LOAD_MS".into(), self.load_ms.to_string());
        if self.llama {
            env.insert("PLINTH_FAKE_LLAMA_LOG".into(), "1".into());
        }
        if self.token_ms > 0 {
            env.insert("PLINTH_FAKE_TOKEN_MS".into(), self.token_ms.to_string());
        }
        if self.slow_ms > 0 {
            env.insert("PLINTH_FAKE_SLOW_MS".into(), self.slow_ms.to_string());
        }
        if self.break_stream {
            env.insert("PLINTH_FAKE_BREAK_STREAM".into(), "1".into());
        }
        if let Some(ms) = self.exit_after_ms {
            env.insert("PLINTH_FAKE_EXIT_AFTER_MS".into(), ms.to_string());
        }
        if self.block_access_log {
            env.insert("PLINTH_FAKE_BLOCK_ACCESS_LOG".into(), "1".into());
        }
        if let Some(p) = &self.hold_file {
            env.insert("PLINTH_FAKE_HOLD_FILE".into(), p.to_string_lossy().into_owned());
        }
        if let Some(ms) = self.helper_ms {
            env.insert("PLINTH_FAKE_HELPER_MS".into(), ms.to_string());
        }
        if self.exit_on_probe {
            env.insert("PLINTH_FAKE_EXIT_ON_PROBE".into(), "1".into());
        }
        if self.exit_on_first_chat {
            env.insert("PLINTH_FAKE_EXIT_ON_FIRST_CHAT".into(), "1".into());
        }
        let mut args: Vec<String> = if self.use_helper {
            vec!["--port".into(), p.port.to_string(), "--alias".into(), self.name.clone()]
        } else {
            vec!["--exact".into(), FAKE_TEST.into(), "--ignored".into(), "--nocapture".into(), "--test-threads=1".into()]
        };
        let mut env = env;
        if self.use_helper {
            env.clear();
        }
        if self.report_hw_budget {
            let requested = p.options.tuning.devices.clone().unwrap_or(plinth_engines::Devices::Auto);
            let cards = hw.launch_gpus(&requested, Some(GpuVendor::Nvidia), p.options.force_cpu, false).0;
            let free = cards.free_mib(hw).unwrap_or(0);
            let layers = p.options.gpu_layers.unwrap_or_else(|| (free / 2048).min(99) as u32);
            args.extend(["-ngl".into(), layers.to_string()]);
        }
        LaunchSpec {
            engine: self.id(),
            command: p.build.server_exe.clone(),
            args,
            env,
            env_clear: false,
            cwd: self.library.root().to_path_buf(),
            endpoint: Endpoint { port: p.port, health_path: "/health".into(), alias: self.name.clone() },
            files: vec![],
        }
    }
}

/// The Windows user's token for the management API, as the tests give it to their gateways and clients.
pub const LOCAL_TOKEN: &str = "test-local-token-0123456789-abcdefghijklmnopqrstuv";

pub fn local_token() -> plinth_runtime::local_token::LocalToken {
    plinth_runtime::local_token::LocalToken::parse(LOCAL_TOKEN).unwrap()
}

/// A request that changes something on the management API of the gateway at `base` (`http://127.0.0.1:<port>`), made the way the
/// app and the command line make it: the gateway proves that it knows [`LOCAL_TOKEN`] first, and the request carries a proof
/// bound to this method, target (path and query) and body. The token itself is not sent. The caller adds a key and sends it.
pub async fn signed(c: &reqwest::Client, base: &str, method: &str, target: &str, body: Option<&serde_json::Value>) -> reqwest::RequestBuilder {
    let bytes = body.map(|v| serde_json::to_vec(v).unwrap()).unwrap_or_default();
    let proof = plinth_runtime::local_peer::prove(c, base, &local_token(), method, target, &bytes).await.unwrap_or_else(|e| panic!("{e}"));
    let rb = c.request(method.parse().unwrap(), format!("{base}{target}")).header(plinth_runtime::local_peer::PROOF_HEADER, proof);
    match body {
        Some(_) => rb.header("content-type", "application/json").body(bytes),
        None => rb,
    }
}
