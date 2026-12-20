//! PEC v1 contract test suite.
//!
//! The contract never spawns a process: `launch` returns a `LaunchSpec` and Plinth starts it. This file
//! therefore does what Plinth does, in the smallest possible way: it starts the fake helper's spec,
//! polls the engine's readiness answer, sends one streaming chat request and one audio request, asks
//! the engine for its graceful `StopPlan`, performs it, and checks that the process and the port are
//! gone.
//!
//! Every real adapter must pass the same body once it is migrated. The fake helper is a real process
//! on a real loopback port and needs no GPU, no model and no engine build, so the suite runs on a CI
//! runner.
//!
//! The process/kill half belongs to Plinth's registry (one job object / process group per instance).
//! This file only emulates it with `std::process::Command`; the `#[ignore]` cases are the outline for
//! the real runner, the llama.cpp reference adapter and the audio sidecar.

use std::collections::BTreeMap;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use plinth_engines::contract::fake::{FakeConfig, FakeEngine, FakeHealth, HELPER_NAME};
use plinth_engines::contract::{
    check_manifest_here, BlockCode, Capabilities, ContractError, DeviceSet, EffectiveDevices,
    Engine, EngineBuild, EngineKey, FormatSupport, Health, LaunchSpec, ModelFormat, ModelRef,
    Prepared, Readiness, RunOn, StopPlan, StopRequest, Support,
};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::supervisor::free_port;
use plinth_engines::types::{Backend, LaunchOptions, Preset, PresetId};
use serde_json::json;

fn helper() -> PathBuf {
    if let Some(path) = std::env::var_os("PLINTH_FAKE_ENGINE") {
        return PathBuf::from(path);
    }
    // Cargo defines this for an integration test of the package that owns the bin. The fallback is
    // for a registry test in another crate of the workspace (see `fake::helper_executable`).
    option_env!("CARGO_BIN_EXE_plinth_fake_engine")
        .map(PathBuf::from)
        .unwrap_or_else(plinth_engines::contract::fake::helper_executable)
}

fn hardware() -> HardwareFacts {
    HardwareFacts {
        gpus: Vec::new(),
        ram_total_bytes: 16 << 30,
        ram_free_bytes: Some(8 << 30),
    }
}

fn preset() -> Preset {
    Preset {
        id: PresetId::Balanced,
        label: "Balanced".into(),
        summary: "the test preset".into(),
    }
}

fn prepared_for(engine: &FakeEngine, dir: &Path, format: ModelFormat) -> Prepared {
    let build: EngineBuild = engine
        .manifest()
        .resolve(dir)
        .expect("the fake helper resolves");
    Prepared {
        build,
        model: ModelRef {
            name: "contract-model".into(),
            format,
            files: vec![dir.join("model.gguf")],
            companions: Vec::new(),
            total_bytes: 0,
        },
        options: LaunchOptions {
            alias: Some("contract-alias".into()),
            context: Some(512),
            extra_args: vec!["--temperature".into(), "0.7".into()],
            tuning: plinth_engines::types::Tuning {
                devices: Some(Devices::Cpu),
                ..Default::default()
            },
            ..Default::default()
        },
        artifacts: BTreeMap::new(),
        fingerprint: "0000000000000000000000000000000000000000000000000000000000000000".into(),
    }
}

fn spawn(spec: &LaunchSpec, run_dir: &Path, executable: &Path) -> Child {
    std::fs::create_dir_all(run_dir).expect("a run folder");
    let stdout = std::fs::File::create(run_dir.join("stdout.log")).expect("stdout log");
    let stderr = std::fs::File::create(run_dir.join("stderr.log")).expect("stderr log");
    let mut command = Command::new(executable);
    command
        .args(&spec.args)
        .envs(&spec.env)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.spawn().expect("the fake helper starts")
}

async fn wait_for_ready(
    engine: &dyn Engine,
    spec: &LaunchSpec,
    child: &mut Child,
    run_dir: &Path,
) -> Health {
    try_ready(engine, spec, child, run_dir).await.unwrap()
}

// Only a confirmed collision can be retried. Keep all other startup failures fatal.
fn bind_conflict(log: &str, port: u16) -> bool {
    let Some(code) = log
        .trim_end()
        .strip_suffix(')')
        .and_then(|line| line.rsplit_once(" (os error "))
        .and_then(|(_, code)| code.parse().ok())
    else {
        return false;
    };
    let err = std::io::Error::from_raw_os_error(code);
    err.kind() == std::io::ErrorKind::AddrInUse
        && log.trim_end() == format!("plinth_fake_engine: cannot listen on 127.0.0.1:{port}: {err}")
}

async fn try_ready(
    engine: &dyn Engine,
    spec: &LaunchSpec,
    child: &mut Child,
    run_dir: &Path,
) -> Result<Health, String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait().expect("the child can be polled") {
            let log = std::fs::read_to_string(run_dir.join("stderr.log")).unwrap_or_default();
            if status.code() == Some(2) && bind_conflict(&log, spec.endpoint.port) {
                return Err(log);
            }
            panic!("the fake helper exited before it was ready ({status}); log tail: {log}");
        }
        let health = engine.health(spec).await;
        // A different listener can answer while our helper exits.
        if child.try_wait().expect("the child can be polled").is_some() {
            continue;
        }
        match health.state {
            Readiness::Ready => return Ok(health),
            Readiness::Refused(error) => {
                panic!("the fake helper refused: {} ({error:?})", error.message)
            }
            Readiness::Loading => {}
        }
        if Instant::now() >= deadline {
            panic!("the fake helper did not become ready within 10 s");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

async fn send_stop(spec: &LaunchSpec, plan: &StopPlan) {
    match &plan.request {
        StopRequest::Http { method, path, body } => {
            let url = format!("http://127.0.0.1:{}{}", spec.endpoint.port, path);
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(2))
                .no_proxy()
                .build()
                .unwrap();
            let method =
                reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::POST);
            let _ = client
                .request(method, url)
                .body(body.clone().unwrap_or_default())
                .send()
                .await;
        }
        StopRequest::Stdin { line } => {
            // The fake helper takes its stop over HTTP. A real engine that stops on stdin is the
            // registry's job to feed; this fixture's stdin is null, so a line here is a test bug.
            panic!("the fake helper has no stdin stop; got {line:?}");
        }
    }
}

fn wait_and_kill(mut child: Child, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        if child.try_wait().expect("the child can be polled").is_some() {
            return;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn port_is_free(port: u16) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[tokio::test]
async fn pec_v1_launch_health_streaming_chat_audio_and_stop() {
    let dir = tempfile::tempdir().unwrap();
    let engine = FakeEngine::new(helper());
    check_manifest_here(engine.manifest()).expect("the fake manifest is loadable");
    let prepared = prepared_for(&engine, dir.path(), ModelFormat::Gguf);
    let hw = hardware();

    // describe: build facts only, no program run.
    let description = engine.describe(&prepared.build);
    assert_eq!(description.engine_id, EngineKey::new("fake").unwrap());
    assert_eq!(description.version, "0.0.0-fake");
    assert_eq!(description.backend, Backend::Cpu);
    assert_eq!(description.build_dir, prepared.build.build_dir);

    // capabilities: two formats, extra arguments accepted, the hardware answer is a yes here.
    let caps = engine.capabilities(&prepared.build, &hw);
    assert!(matches!(caps.reads(ModelFormat::Gguf), Support::Yes));
    assert!(matches!(caps.reads(ModelFormat::SherpaOnnx), Support::Yes));
    assert!(matches!(
        caps.reads(ModelFormat::BasaltPack),
        Support::No { .. }
    ));
    assert!(caps.extra_args.accepted());
    assert!(!caps.can_run_on.blocks());

    // device_set: diagnostics only; a CPU request names no cards and is never a gate.
    let devices = engine.device_set(&prepared, &hw);
    assert_eq!(devices.requested, Devices::Cpu);
    assert_eq!(devices.effective_cards(), Some(&[][..]));
    assert_eq!(engine.device_set_readonly(&prepared, &hw), devices);

    // launch: the port is an argument, and the prepared value is unchanged by it.
    let before = prepared.clone();
    let port = free_port().unwrap();
    let spec = engine
        .launch(&prepared, &preset(), &hw, port)
        .expect("a launch spec");
    assert_eq!(spec.endpoint.port, port);
    assert_eq!(spec.endpoint.health_path, "/health");
    let tail: Vec<&str> = spec.args.iter().rev().take(2).map(String::as_str).collect();
    assert_eq!(tail, vec!["0.7", "--temperature"]);
    let executable = spec
        .validate(&prepared.build.build_dir, port)
        .expect("a startable spec");
    assert_eq!(
        prepared, before,
        "launch must not change the prepared value"
    );

    // one prepared value is launchable twice, at two ports.
    let other_port = free_port().unwrap();
    let other = engine
        .launch(&prepared, &preset(), &hw, other_port)
        .expect("a second launch from the same prepared value");
    assert_ne!(spec.endpoint.port, other.endpoint.port);
    assert_eq!(prepared, before);

    // Plinth's part: start the spec.
    let run_a = dir.path().join("run-a");
    let mut child = spawn(&spec, &run_a, &executable);
    let health = wait_for_ready(&engine, &spec, &mut child, &run_a).await;
    assert!(matches!(health.state, Readiness::Ready));
    assert_eq!(health.path, "/health");
    assert_eq!(
        health.ready_timeout,
        plinth_engines::contract::DEFAULT_READY_TIMEOUT
    );
    assert!(health.warmup.is_none());

    // one streaming chat request.
    let client = reqwest::Client::new();
    let response = client
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .json(&json!({"model": "contract-alias", "stream": true, "messages": [{"role": "user", "content": "ping"}]}))
        .send()
        .await
        .expect("the fake answers");
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["content-type"], "text/event-stream");
    let body = response.text().await.unwrap();
    assert!(body.contains("Hello from the fake engine."), "{body}");
    assert!(body.contains("data: [DONE]"), "{body}");

    // and one audio request.
    let audio: serde_json::Value = client
        .post(format!("http://127.0.0.1:{port}/v1/audio/transcriptions"))
        .body("not really a wav file")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(audio["text"], "fake transcript");

    // stop: the engine names the graceful request; Plinth performs it, then the tree is gone.
    let plan = engine.stop(&spec).expect("the fake has a graceful stop");
    assert_eq!(plan.deadline, Duration::from_secs(5));
    send_stop(&spec, &plan).await;
    wait_and_kill(child, Duration::from_secs(10));
    assert!(port_is_free(port), "the port stayed held after stop");
}

#[tokio::test]
async fn pec_v1_two_instances_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let engine = FakeEngine::new(helper());
    let prepared = prepared_for(&engine, dir.path(), ModelFormat::Gguf);
    let hw = hardware();
    let (a, b) = (free_port().unwrap(), free_port().unwrap());
    let spec_a = engine
        .launch(&prepared, &preset(), &hw, a)
        .expect("a launch spec");
    let spec_b = engine
        .launch(&prepared, &preset(), &hw, b)
        .expect("a launch spec");
    let exe_a = spec_a
        .validate(&prepared.build.build_dir, a)
        .expect("a startable spec");
    let exe_b = spec_b
        .validate(&prepared.build.build_dir, b)
        .expect("a startable spec");
    let (run_a, run_b) = (dir.path().join("run-a"), dir.path().join("run-b"));
    let mut child_a = spawn(&spec_a, &run_a, &exe_a);
    let mut child_b = spawn(&spec_b, &run_b, &exe_b);
    let a_health = wait_for_ready(&engine, &spec_a, &mut child_a, &run_a).await;
    let b_health = wait_for_ready(&engine, &spec_b, &mut child_b, &run_b).await;
    assert!(matches!(a_health.state, Readiness::Ready));
    assert!(matches!(b_health.state, Readiness::Ready));

    // Stopping the first instance must leave the second one serving.
    let plan = engine.stop(&spec_a).unwrap();
    send_stop(&spec_a, &plan).await;
    wait_and_kill(child_a, Duration::from_secs(10));
    let body: serde_json::Value = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{b}/v1/chat/completions"))
        .json(&json!({"model": "contract-alias", "messages": [{"role": "user", "content": "still there?"}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );

    let plan = engine.stop(&spec_b).unwrap();
    send_stop(&spec_b, &plan).await;
    wait_and_kill(child_b, Duration::from_secs(10));
}

#[tokio::test]
async fn pec_v1_loading_then_ready_and_a_refusal_carries_the_engines_text() {
    let dir = tempfile::tempdir().unwrap();
    let hw = hardware();

    // A slow start is `Loading`, then `Ready`; the registry's polling loop sees both.
    let slow = FakeEngine::with_config(
        helper(),
        FakeConfig {
            health: FakeHealth::Slow,
            ..FakeConfig::default()
        },
    );
    let prepared = prepared_for(&slow, dir.path(), ModelFormat::Gguf);
    let port = free_port().unwrap();
    let spec = slow
        .launch(&prepared, &preset(), &hw, port)
        .expect("a launch spec");
    let exe = spec
        .validate(&prepared.build.build_dir, port)
        .expect("a startable spec");
    let run_slow = dir.path().join("run-slow");
    let child = spawn(&spec, &run_slow, &exe);
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saw_loading = false;
    loop {
        match slow.health(&spec).await.state {
            Readiness::Loading => saw_loading = true,
            Readiness::Ready => break,
            Readiness::Refused(e) => panic!("the slow fake refused: {}", e.message),
        }
        assert!(
            Instant::now() < deadline,
            "the slow fake never became ready"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        saw_loading,
        "the fake's /health never answered 503 while loading"
    );
    let plan = slow.stop(&spec).unwrap();
    send_stop(&spec, &plan).await;
    wait_and_kill(child, Duration::from_secs(10));

    // An unhealthy engine is `Refused` with its own sentence; no Plinth verdict is invented.
    let reason = "the model needs 9 GiB and 7.6 GiB is reserved";
    let unhealthy = FakeEngine::with_config(
        helper(),
        FakeConfig {
            health: FakeHealth::Unhealthy(reason.into()),
            ..FakeConfig::default()
        },
    );
    let prepared = prepared_for(&unhealthy, dir.path(), ModelFormat::Gguf);
    let port = free_port().unwrap();
    let spec = unhealthy
        .launch(&prepared, &preset(), &hw, port)
        .expect("a launch spec");
    let exe = spec
        .validate(&prepared.build.build_dir, port)
        .expect("a startable spec");
    let run_unhealthy = dir.path().join("run-unhealthy");
    let child = spawn(&spec, &run_unhealthy, &exe);
    let deadline = Instant::now() + Duration::from_secs(10);
    let refused = loop {
        match unhealthy.health(&spec).await.state {
            Readiness::Refused(e) => break e,
            Readiness::Loading => {}
            Readiness::Ready => panic!("the unhealthy fake answered ready"),
        }
        assert!(
            Instant::now() < deadline,
            "the unhealthy fake never answered"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    assert_eq!(refused.message, reason);
    assert!(refused.log.is_some());
    let plan = unhealthy.stop(&spec).unwrap();
    send_stop(&spec, &plan).await;
    wait_and_kill(child, Duration::from_secs(10));
}

#[test]
fn pec_v1_capabilities_are_tri_state_and_only_a_structural_no_blocks() {
    let engine = FakeEngine::new(helper());
    let hw = hardware();
    let build = engine
        .manifest()
        .resolve(Path::new("."))
        .expect("the fake helper resolves");
    let caps = engine.capabilities(&build, &hw);
    assert!(!RunOn::Unknown {
        why: "no probe".into()
    }
    .blocks());
    assert!(RunOn::No {
        reason: "wrong architecture".into()
    }
    .blocks());
    assert!(!caps.can_run_on.blocks());

    let refused = FakeEngine::with_config(
        helper(),
        FakeConfig {
            accept_extra_args: false,
            ..FakeConfig::default()
        },
    );
    let caps = refused.capabilities(&build, &hw);
    assert!(!caps.extra_args.accepted());
    match caps.extra_args {
        plinth_engines::contract::ExtraArgs::Refused { why } => assert!(!why.is_empty()),
        other => panic!("expected Refused, got {other:?}"),
    }

    let devices = DeviceSet {
        requested: Devices::Auto,
        effective: EffectiveDevices::Unknown,
        why: Some("the engine picks".into()),
    };
    assert_eq!(devices.effective_cards(), None);
    let _ = ContractError::failed("engine text");

    // Formats are tri-state too: a known list gives Yes/No, an unasked build gives Unknown, and
    // only a proven No blocks.
    let known = Capabilities {
        side_inputs: plinth_engines::adapter::SideInputs::NONE,
        extra_args: plinth_engines::contract::ExtraArgs::Accepted,
        model_formats: FormatSupport::Known {
            formats: vec![ModelFormat::Gguf],
        },
        can_run_on: RunOn::Yes,
    };
    assert!(matches!(known.reads(ModelFormat::Gguf), Support::Yes));
    assert!(matches!(
        known.reads(ModelFormat::StrataPack),
        Support::No { .. }
    ));
    let unasked = Capabilities {
        model_formats: FormatSupport::Unknown {
            why: "the build could not be asked".into(),
        },
        ..known
    };
    let answer = unasked.reads(ModelFormat::StrataPack);
    assert!(matches!(answer, Support::Unknown { .. }));
    assert!(!answer.blocks(), "Unknown must never refuse a start");
}

#[tokio::test]
async fn pec_v1_launch_reports_a_missing_program_as_a_structural_block() {
    let dir = tempfile::tempdir().unwrap();
    let engine = FakeEngine::new(helper());
    let mut prepared = prepared_for(&engine, dir.path(), ModelFormat::Gguf);
    prepared.build.executable = dir.path().join("not-there").join("engine");
    let error = engine
        .launch(&prepared, &preset(), &hardware(), free_port().unwrap())
        .expect_err("a missing program must not produce a spec");
    match error {
        ContractError::Blocked(block) => assert_eq!(block.code, BlockCode::RequiredFileMissing),
        other => panic!("expected a structural block, got {other:?}"),
    }
}

#[tokio::test]
async fn pec_v1_readiness_does_not_promise_the_warmup() {
    let dir = tempfile::tempdir().unwrap();
    let reason = "the first request is refused: 9 GiB needed, 7.6 GiB reserved";
    let engine = FakeEngine::with_config(
        helper(),
        FakeConfig {
            warmup: true,
            refuse_warmup: Some(reason.into()),
            ..FakeConfig::default()
        },
    );
    let prepared = prepared_for(&engine, dir.path(), ModelFormat::Gguf);
    // free_port drops its socket before the helper binds. Retry that race once.
    let mut retried = false;
    let (spec, child, health) = loop {
        let port = free_port().unwrap();
        let spec = engine
            .launch(&prepared, &preset(), &hardware(), port)
            .expect("a launch spec");
        let exe = spec
            .validate(&prepared.build.build_dir, port)
            .expect("a startable spec");
        let run = dir.path().join(if retried { "run-retry" } else { "run-warmup" });
        let mut child = spawn(&spec, &run, &exe);

        match try_ready(&engine, &spec, &mut child, &run).await {
            Ok(health) => break (spec, child, health),
            Err(log) if !retried => {
                eprintln!("retrying warm-up fixture after {log}");
                retried = true;
            }
            Err(log) => panic!("second warm-up bind failed: {log}"),
        }
    };
    let port = spec.endpoint.port;

    // `/health` answers ready. The contract says nothing about the warm-up; the supervisor sends it.
    assert!(matches!(health.state, Readiness::Ready));
    let warmup = health.warmup.expect("the fake declares a warm-up");

    let response = reqwest::Client::new()
        .post(format!("http://127.0.0.1:{port}{}", warmup.path))
        .json(&json!({"model": "contract-alias", "max_tokens": warmup.max_tokens, "messages": []}))
        .send()
        .await
        .expect("the warm-up is answered");
    assert_eq!(response.status(), 503);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["error"]["message"], reason);

    // This is the supervisor's publish gate: no route for a started engine whose warm-up refused.
    let mut published = false;
    if body["error"].is_null() {
        published = true;
    }
    assert!(!published);
    let plan = engine.stop(&spec).unwrap();
    send_stop(&spec, &plan).await;
    wait_and_kill(child, Duration::from_secs(10));
}

// ---------------------------------------------------------------------------------------------
// outlines: phase 2, with a real build and the registry's runner
// ---------------------------------------------------------------------------------------------

/// Phase 2: the llama.cpp reference adapter, the first real engine. It has one process, an
/// `--list-devices` list and `/health`, so it is the cleanest proof that the contract's values are
/// enough for a real start.
///
/// Add to this body: `describe` reads `engine.json` without running anything; `capabilities.can_run_on`
/// is `No` for a build of another architecture and `Unknown` when the driver cannot be read (never a
/// refusal); `device_set` names the build's own `CUDA<n>` ids and `device_set_readonly` returns what a
/// start already wrote down; `launch` puts the caller's port in `--port`, the plan's numbers in
/// `--device`, and `options.extra_args` last; `health` is `/health`; `stop` is `None` (Plinth kills the
/// tree).
#[tokio::test]
#[ignore = "phase 2: needs an installed llama.cpp build and a small GGUF model"]
async fn pec_v1_llama_cpp_reference_adapter() {
    todo!(
        "run the fake's body against a real llama-server: describe, capabilities, device_set (with and \
         without the build's own programs), launch on the caller's port, health, one streamed chat, stop"
    );
}

/// Phase 2: the audio sidecar (`plinth-audio-host`, sherpa-onnx behind `/v1/audio/transcriptions` and
/// `/health`). Same lifecycle, a different capability and a folder-shaped model.
///
/// * `capabilities.model_formats` is `[SherpaOnnx]`; a chat route is not declared and the gateway must
///   never send chat to it;
/// * `launch` gets the sherpa-onnx model folder as `ModelRef.files[0]` and the caller's port;
/// * `health` proves the model is loaded, not just the process; `stop` is a graceful request or `None`;
/// * the registry's per-pid metrics read the sidecar's CPU/RSS; the contract has no telemetry.
#[tokio::test]
#[ignore = "phase 2: needs the plinth-audio-host binary and a sherpa-onnx model folder"]
async fn pec_v1_audio_sidecar_follows_the_same_lifecycle() {
    todo!(
        "run the shared body with ModelFormat::SherpaOnnx: capabilities -> launch on the caller's port \
         -> health -> POST /v1/audio/transcriptions -> stop plan -> the port is free"
    );
}

/// Phase 2: the registry's runner. The contract only describes the child; Plinth's job object (Windows)
/// or process group (Linux) starts it and takes the whole tree down. This case is the proof of the
/// isolation rule: two instances of the same model, one stopped or killed, the other untouched.
///
/// It is also the real acceptance case for a refused warm-up: the route is never published, the
/// engine and its resources are released, and the other instance keeps serving. The fake test
/// `pec_v1_readiness_does_not_promise_the_warmup` only checks the 503 and the engine's text, with a
/// local `published` flag; it does not own a route or a runner.
#[tokio::test]
#[ignore = "phase 2: the Instance Registry owns this case"]
async fn pec_v1_registry_dual_instance_isolation() {
    todo!(
        "start two specs from one Prepared at two ports through the registry's runner; kill one engine \
         process behind the contract's back; assert its health/exit is the registry's own Exited and its \
         log tail travels, while the other instance still answers and the gateway keeps its listener"
    );
}

/// A compile-time guard that the values the registry will name stay public and serializable, and that
/// the fake helper's name is the one the test looks for.
#[test]
fn pec_v1_public_values_have_the_documented_shape() {
    fn assert_ser<T: serde::Serialize>() {}
    assert_ser::<plinth_engines::contract::EngineManifest>();
    assert_ser::<plinth_engines::contract::Capabilities>();
    assert_ser::<plinth_engines::contract::DeviceSet>();
    assert_ser::<plinth_engines::contract::LaunchSpec>();
    assert_ser::<plinth_engines::contract::Health>();
    assert_ser::<plinth_engines::contract::StopPlan>();
    assert_ser::<plinth_engines::contract::EngineError>();
    assert_ser::<plinth_engines::contract::StructuralBlock>();
    assert!(HELPER_NAME.contains("fake"));
    let _ = Health::loading("/health");
}
