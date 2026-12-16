//! Supervisor + gateway tests against a fake engine process.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use plinth_engines::adapter::NoProgress;
use plinth_engines::gateway::{Gateway, GatewayConfig, MessagesMode};
use plinth_engines::host::EngineHost;
use plinth_engines::supervisor::{InstanceState, StartOptions};
use plinth_engines::*;
use serde_json::{json, Value};

/// Re-run by the supervisor as the "engine" process; never part of a normal test run.
#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn fast() -> StartOptions {
    StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) }
}

async fn host(dir: &std::path::Path, cfg: GatewayConfig) -> (EngineHost, String) {
    let lib = Library::new(dir.join("lib"));
    let gw = Gateway::start(cfg).await.unwrap();
    let base = format!("http://{}", gw.addr());
    (EngineHost::new(lib, gw), base)
}

fn local_cfg() -> GatewayConfig {
    GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }
}

async fn run(h: &EngineHost, a: FakeAdapter) -> host::RunReport {
    h.switch_to(
        Arc::new(a),
        &dummy_model(),
        &LaunchOptions::default(),
        PresetId::Balanced,
        &HardwareFacts::default(),
        &fast(),
        &NoProgress,
    )
    .await
    .unwrap()
}

/// A model file of this test alone: occupancy locks are per file, so a test that checks them must not share the shared dummy.
fn own_model(dir: &std::path::Path) -> ModelFiles {
    let path = dir.join("model.gguf");
    std::fs::write(&path, b"GGUF").unwrap();
    ModelFiles { name: "own".into(), shards: vec![path], total_bytes: 4, facts: Default::default(), companions: vec![] }
}

fn client() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn openai_paths_are_proxied_including_sse_streaming() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), local_cfg()).await;
    let rep = run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    assert!(matches!(rep.status.state, InstanceState::Ready));
    let c = client();

    let v: Value = c.get(format!("{base}/v1/models")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["data"][0]["id"], "alpha");

    let v: Value = c
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "anything", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["choices"][0]["message"]["content"], "Hello from alpha");

    for p in ["/v1/completions", "/v1/embeddings"] {
        let r = c.post(format!("{base}{p}")).json(&json!({"input": "x", "prompt": "x"})).send().await.unwrap();
        assert_eq!(r.status(), 200, "{p}");
    }

    // streaming: the first chunk must arrive long before the stream ends (no buffering)
    let t0 = Instant::now();
    let mut r = c
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"stream": true, "messages": []}))
        .send()
        .await
        .unwrap();
    assert!(r.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    let first = r.chunk().await.unwrap().unwrap();
    let t_first = t0.elapsed();
    let mut all = first.to_vec();
    while let Some(ch) = r.chunk().await.unwrap() {
        all.extend_from_slice(&ch);
    }
    let t_all = t0.elapsed();
    let text = String::from_utf8(all).unwrap();
    assert!(text.contains("\"Hello\"") && text.trim_end().ends_with("data: [DONE]"), "{text}");
    assert!(t_first < Duration::from_millis(250), "first chunk took {t_first:?}");
    assert!(t_all > Duration::from_millis(400), "stream finished suspiciously fast: {t_all:?}");
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_pass_through_on_native_engines() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), local_cfg()).await;
    let rep = run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    assert!(rep.native_messages);
    let c = client();
    let v: Value = c
        .post(format!("{base}/v1/messages"))
        .json(&json!({"model": "m", "max_tokens": 8, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["fake_native"], true);
    let s = c
        .post(format!("{base}/v1/messages"))
        .json(&json!({"model": "m", "max_tokens": 8, "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(s.contains("\"native\":true") && s.contains("message_stop"));
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn messages_are_translated_when_engine_has_no_endpoint_or_mode_forces_it() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), local_cfg()).await;
    let mut a = FakeAdapter::new(&h.library, "beta");
    a.messages = false;
    let rep = run(&h, a).await;
    assert!(!rep.native_messages);
    let c = client();
    let req = json!({"model": "claude-test", "max_tokens": 8, "system": "s", "messages": [{"role": "user", "content": "hi"}]});

    let v: Value = c.post(format!("{base}/v1/messages")).json(&req).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["type"], "message");
    assert_eq!(v["model"], "claude-test");
    assert_eq!(v["content"][0]["text"], "Hello from beta");
    assert_eq!(v["stop_reason"], "end_turn");
    assert_eq!(v["usage"]["output_tokens"], 3);

    let mut sreq = req.clone();
    sreq["stream"] = json!(true);
    let s = c.post(format!("{base}/v1/messages")).json(&sreq).send().await.unwrap().text().await.unwrap();
    let names: Vec<&str> = s.lines().filter_map(|l| l.strip_prefix("event: ")).collect();
    assert_eq!(
        names,
        ["message_start", "ping", "content_block_start", "content_block_delta", "content_block_delta", "content_block_stop", "message_delta", "message_stop"]
    );
    assert!(s.contains("Hello") && s.contains("from beta"));

    // a bad Anthropic request gets an Anthropic-shaped error
    let r = c.post(format!("{base}/v1/messages")).json(&json!({"model": "m"})).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let e: Value = r.json().await.unwrap();
    assert_eq!(e["type"], "error");
    h.shutdown().await;

    // forcing translation on a native engine
    let (h, base) = host(t.path(), GatewayConfig { messages_mode: MessagesMode::Translate, ..local_cfg() }).await;
    let rep = run(&h, FakeAdapter::new(&h.library, "gamma")).await;
    assert!(rep.native_messages);
    let v: Value = c.post(format!("{base}/v1/messages")).json(&req).send().await.unwrap().json().await.unwrap();
    assert!(v.get("fake_native").is_none());
    assert_eq!(v["content"][0]["text"], "Hello from gamma");
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_engines_keeps_the_client_address() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), local_cfg()).await;
    let c = client();
    // nothing running yet
    let v: Value = c.get(format!("{base}/v1/models")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["data"].as_array().unwrap().len(), 0);
    let r = c.post(format!("{base}/v1/chat/completions")).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 503);

    let first = run(&h, FakeAdapter::new(&h.library, "one")).await;
    let pid1 = first.status.pid;
    let ask = || async {
        let v: Value = c
            .post(format!("{base}/v1/chat/completions"))
            .json(&json!({"messages": []}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["choices"][0]["message"]["content"].as_str().unwrap().to_string()
    };
    assert_eq!(ask().await, "Hello from one");
    let second = run(&h, FakeAdapter::new(&h.library, "two")).await;
    assert_ne!(second.status.pid, pid1);
    assert_eq!(ask().await, "Hello from two");
    // the old engine is gone, the new one is the only resident
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", first.status.port)).await.is_err());
    let health: Value = c.get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["backend"]["alias"], "two");
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn only_one_instance_can_be_resident_and_stop_frees_the_port() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = supervisor::Supervisor::new(lib.clone());
    let a = FakeAdapter::new(&lib, "solo");
    let plan = a.plan(&dummy_model(), &LaunchOptions::default()).unwrap();
    let spec = |p: &Prepared| a.launch_spec(p, &a.presets()[0], &HardwareFacts::default());
    let p1 = a.prepare(&plan, &NoProgress).unwrap();
    let st = sup.start(&spec(&p1), &fast(), vec![]).await.unwrap();
    assert!(st.run_dir.join("launch.bat").is_file() && st.run_dir.join("launch.json").is_file());
    let p2 = a.prepare(&plan, &NoProgress).unwrap();
    assert!(matches!(sup.start(&spec(&p2), &fast(), vec![]).await, Err(Error::AlreadyRunning { .. })));
    let stopped = sup.stop().await.unwrap();
    assert_eq!(stopped.port, st.port);
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", st.port)).await.is_err());
    assert!(sup.status().await.is_none());
    assert!(matches!(sup.stop().await, Err(Error::NotRunning)));
    // logs were captured in the run folder
    let err = std::fs::read_to_string(st.run_dir.join("stderr.log")).unwrap();
    assert!(err.contains("fake engine solo"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_is_reported_with_the_last_log_lines() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = supervisor::Supervisor::new(lib.clone());
    let mut a = FakeAdapter::new(&lib, "crashy");
    a.exit_after_ms = Some(1200);
    let plan = a.plan(&dummy_model(), &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![]).await.unwrap();
    let t0 = Instant::now();
    loop {
        let s = sup.status().await.unwrap();
        if let InstanceState::Crashed { exit_code, log_tail } = s.state {
            assert_eq!(exit_code, Some(3));
            assert!(log_tail.contains("CUDA out of memory"), "{log_tail}");
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "crash not noticed");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // a crashed instance does not block the next start
    let p2 = a.prepare(&plan, &NoProgress).unwrap();
    let mut b = FakeAdapter::new(&lib, "ok");
    b.exit_after_ms = None;
    sup.start(&b.launch_spec(&p2, &b.presets()[0], &HardwareFacts::default()), &fast(), vec![]).await.unwrap();
    sup.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn start_up_failures_carry_the_log_tail() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = supervisor::Supervisor::new(lib.clone());
    let mut a = FakeAdapter::new(&lib, "dies");
    a.exit_after_ms = Some(100);
    a.load_ms = 60_000; // never healthy before it exits
    let plan = a.plan(&dummy_model(), &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    match sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![]).await {
        Err(Error::StartFailed { reason, log_tail, .. }) => {
            assert!(reason.contains("exit code 3"), "{reason}");
            assert!(log_tail.contains("CUDA out of memory"), "{log_tail}");
        }
        other => panic!("{other:?}"),
    }
    // A crashed instance stays visible until its cleanup has finished and the model's locks are gone (a start checks that); with no
    // helper process left the cleanup is done at once, and `stop` lets go of the crashed instance for the second part.
    let st = sup.status().await.expect("the crashed instance stays visible until its cleanup is done");
    assert!(matches!(st.state, InstanceState::Crashed { .. }), "{:?}", st.state);
    sup.stop().await.unwrap();

    // never becomes ready: times out, kills the process, still returns the log
    let mut b = FakeAdapter::new(&lib, "slow");
    b.load_ms = 60_000;
    let p = b.prepare(&plan, &NoProgress).unwrap();
    let opts = StartOptions { ready_timeout: Duration::from_millis(800), poll_interval: Duration::from_millis(50) };
    match sup.start(&b.launch_spec(&p, &b.presets()[0], &HardwareFacts::default()), &opts, vec![]).await {
        Err(Error::StartFailed { reason, log_tail, .. }) => {
            assert!(reason.contains("did not become ready"), "{reason}");
            assert!(log_tail.contains("fake engine slow"), "{log_tail}");
        }
        other => panic!("{other:?}"),
    }
    assert!(sup.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn gateway_security_checks_and_access_log() {
    let t = tempfile::tempdir().unwrap();
    // only loopback may be bound (the rules are checked before any socket is opened, so this refusal never binds all adapters)
    let bad = Gateway::start(GatewayConfig { listen: "0.0.0.0:0".parse().unwrap(), ..Default::default() }).await;
    assert!(matches!(bad, Err(Error::Gateway(_))));

    let (h, base) = host(t.path(), local_cfg()).await;
    let rep = run(&h, FakeAdapter::new(&h.library, "logged")).await;
    let c = client();
    // a foreign Host header (DNS rebinding) is refused
    let r = c.get(format!("{base}/v1/models")).header("host", "evil.example").send().await.unwrap();
    assert_eq!(r.status(), 403);
    // a foreign web page is refused, a local one gets CORS headers
    let r = c.get(format!("{base}/v1/models")).header("origin", "https://evil.example").send().await.unwrap();
    assert_eq!(r.status(), 403);
    let r = c.get(format!("{base}/v1/models")).header("origin", "http://localhost:3000").send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], "http://localhost:3000");
    let r = c
        .request(reqwest::Method::OPTIONS, format!("{base}/v1/chat/completions"))
        .header("origin", "http://127.0.0.1:5173")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    // unknown paths
    assert_eq!(c.get(format!("{base}/etc/passwd")).send().await.unwrap().status(), 404);
    // a streamed request, finished, and one non-streamed
    let secret = "SECRET-PROMPT-TEXT";
    c.post(format!("{base}/v1/chat/completions"))
        .json(&json!({"stream": true, "messages": [{"role": "user", "content": secret}]}))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    c.post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": "x", "messages": [{"role": "user", "content": secret}]}))
        .send()
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let log = std::fs::read_to_string(rep.status.run_dir.join("access.jsonl")).unwrap();
    assert!(!log.contains(secret), "prompt text must not be logged");
    let lines: Vec<Value> = log.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let chat: Vec<&Value> = lines.iter().filter(|l| l["path"] == "/v1/chat/completions" && l["method"] == "POST").collect();
    assert_eq!(chat.len(), 2, "{log}");
    assert_eq!(chat[0]["stream"], true);
    assert_eq!(chat[0]["status"], 200);
    assert_eq!(chat[0]["client_aborted"], false);
    assert!(chat[0]["bytes_out"].as_u64().unwrap() > 100);
    assert_eq!(chat[1]["model"], "x");
    assert_eq!(chat[0]["backend_port"], rep.status.port);
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_abandoned_stream_is_logged_as_aborted() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), local_cfg()).await;
    let rep = run(&h, FakeAdapter::new(&h.library, "abort")).await;
    let c = client();
    let mut r = c.post(format!("{base}/v1/chat/completions")).json(&json!({"stream": true, "messages": []})).send().await.unwrap();
    let _ = r.chunk().await.unwrap();
    drop(r);
    tokio::time::sleep(Duration::from_millis(800)).await;
    let log = std::fs::read_to_string(rep.status.run_dir.join("access.jsonl")).unwrap();
    let last: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    assert_eq!(last["client_aborted"], true, "{log}");
    h.shutdown().await;
}

async fn next_event(rx: &mut tokio::sync::broadcast::Receiver<supervisor::EngineEvent>) -> supervisor::EngineEvent {
    tokio::time::timeout(Duration::from_secs(15), rx.recv()).await.expect("no event within 15 s").unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_and_stop_events_are_pushed_without_polling() {
    use supervisor::EngineEvent::*;
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), local_cfg()).await;
    let mut rx = h.events();

    // an engine that dies 1.5 s after it became ready
    let mut a = FakeAdapter::new(&h.library, "crashy");
    a.exit_after_ms = Some(1500);
    let rep = run(&h, a).await;
    assert!(matches!(next_event(&mut rx).await, Started { .. }));
    assert!(matches!(next_event(&mut rx).await, Ready { .. }));
    // Nothing below calls status(): the crash has to arrive on its own.
    match next_event(&mut rx).await {
        Crashed { status } => {
            assert_eq!(status.port, rep.status.port);
            match status.state {
                InstanceState::Crashed { exit_code, log_tail } => {
                    assert_eq!(exit_code, Some(3));
                    assert!(log_tail.contains("CUDA out of memory"), "{log_tail}");
                }
                other => panic!("{other:?}"),
            }
        }
        other => panic!("expected a crash event, got {other:?}"),
    }
    // the gateway no longer points at the dead engine: a plain 503 instead of a refused connection
    let t0 = Instant::now();
    while h.gateway.backend().is_some() {
        assert!(t0.elapsed() < Duration::from_secs(5), "gateway still attached to the crashed engine");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let r = client()
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 503);

    // a requested stop is a `stopped` event, not a crash
    run(&h, FakeAdapter::new(&h.library, "fine")).await;
    assert!(matches!(next_event(&mut rx).await, Started { .. }));
    assert!(matches!(next_event(&mut rx).await, Ready { .. }));
    h.stop().await.unwrap();
    assert!(matches!(next_event(&mut rx).await, Stopped { .. }));
    // and nothing else follows (the killed process must not be reported as a crash)
    assert!(tokio::time::timeout(Duration::from_millis(600), rx.recv()).await.is_err());
    h.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_up_crash_is_also_pushed() {
    use supervisor::EngineEvent::*;
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = supervisor::Supervisor::new(lib.clone());
    let mut rx = sup.subscribe();
    let mut a = FakeAdapter::new(&lib, "dies");
    a.exit_after_ms = Some(100);
    a.load_ms = 60_000;
    let plan = a.plan(&dummy_model(), &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    assert!(sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![]).await.is_err());
    assert!(matches!(next_event(&mut rx).await, Started { .. }));
    assert!(matches!(next_event(&mut rx).await, Crashed { .. }));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_model_lock_is_held_until_the_engine_process_has_really_exited() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let a = FakeAdapter::new(&lib, "holding");
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let path = model.shards[0].clone();
    let lock = plinth_engines::mtp::start_lock(&path).unwrap();
    sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![lock]).await.unwrap();
    let gate = sup.gate("engine.exited");
    let stopping = {
        let sup = sup.clone();
        tokio::spawn(async move { sup.stop().await })
    };
    gate.reached().await;
    // the process has exited and been reaped, but the exit watcher has not let go of the model's locks yet: maintenance waits
    let e = plinth_engines::mtp::maintenance_lock(&path).unwrap_err();
    assert!(e.to_string().contains("in use"), "{e}");
    gate.open();
    stopping.await.unwrap().unwrap();
    assert!(plinth_engines::mtp::maintenance_lock(&path).is_ok(), "after the exit the file can be upgraded");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_start_that_cannot_open_its_access_log_stops_the_engine_and_frees_the_model() {
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let mut a = FakeAdapter::new(&h.library, "no-access-log");
    a.block_access_log = true;
    let model = own_model(t.path());
    let e = h
        .switch_to(Arc::new(a), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress)
        .await
        .unwrap_err();
    assert!(matches!(e, Error::Io { .. }), "the access log is what failed: {e}");
    assert!(h.supervisor.status().await.is_none(), "the engine was stopped instead of being left running");
    let path = model.shards[0].clone();
    let mut freed = false;
    for _ in 0..100 {
        if plinth_engines::mtp::maintenance_lock(&path).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(freed, "the model's lock was not released after the engine was stopped");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_exits_during_the_native_probe_is_not_published_and_frees_the_model() {
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let mut a = FakeAdapter::new(&h.library, "dies-during-probe");
    // it answers ready at once and dies exactly when the host probes its native API: the crash is recorded while the start is still
    // publishing, so the start must fail and leave no backend and no running model behind
    a.exit_on_probe = true;
    let model = own_model(t.path());
    let e = h
        .switch_to(Arc::new(a), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress)
        .await
        .unwrap_err();
    assert!(e.to_string().contains("during its first request"), "{e}");
    assert!(h.running().is_none(), "a crashed instance was published as the running model");
    assert!(h.gateway.backend().is_none(), "a crashed instance was published to the gateway");
    let path = model.shards[0].clone();
    let mut freed = false;
    for _ in 0..200 {
        if plinth_engines::mtp::maintenance_lock(&path).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the crashed engine's shared lock was never released");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_job_assignment_returns_only_after_the_engine_is_gone_and_frees_the_model() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let held = t.path().join("held-by-engine.bin");
    std::fs::write(&held, b"x").unwrap();
    let mut a = FakeAdapter::new(&lib, "assign-fails");
    // the engine would hold this file closed to everyone while it runs, if it were ever resumed
    a.hold_file = Some(held.clone());
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let lock = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    // the process is created suspended and its assignment into its job fails: it is never resumed, and the error must come back only
    // after the cleanup task killed and reaped it and let the model's lock go
    sup.fail_next_job_assign_after(Duration::from_millis(2500));
    let e = sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![lock]).await.unwrap_err();
    assert!(e.to_string().contains("assignment"), "{e}");
    assert!(!held.with_extension("ready").is_file(), "a process that never entered its job was resumed and ran");
    let opened = std::fs::OpenOptions::new().read(true).share_mode(0).open(&held);
    assert!(opened.is_ok(), "the suspended process was still alive (holding its file) when the error came back: {opened:?}");
    drop(opened);
    assert!(plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok(), "the model's lock was not released");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_lock_is_held_while_a_helper_of_the_engine_still_runs() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let mut a = FakeAdapter::new(&lib, "root-exits-helper");
    // the root exits on its own while a helper it spawned (and that stays in its job) keeps running
    a.exit_after_ms = Some(600);
    a.helper_ms = Some(10_000);
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let lock = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    let gate = sup.gate("engine.exited");
    sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![lock]).await.unwrap();
    gate.reached().await; // the root has exited; the helper is still in the job and the locks are still held
    let e = plinth_engines::mtp::maintenance_lock(&model.shards[0]).unwrap_err();
    assert!(e.to_string().contains("in use"), "{e}");
    gate.open();
    // the cleanup takes the whole job down and only then lets go of the locks
    let mut freed = false;
    for _ in 0..200 {
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the engine's helper processes kept the model locked");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_stop_never_takes_an_unfinished_cleanup_for_a_finished_one() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let mut a = FakeAdapter::new(&lib, "stuck-stop");
    a.exit_after_ms = Some(1200);
    a.helper_ms = Some(10_000);
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let lock = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    sup.set_cleanup_timeout(Duration::from_millis(300));
    sup.fail_next_job_terminate_for(Duration::from_millis(8000));
    sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![lock]).await.unwrap();
    // the root exits and its helper keeps the job (and the model's locks) while the terminate fails
    let mut crashed = false;
    for _ in 0..200 {
        match sup.status().await.map(|s| s.state) {
            Some(InstanceState::Crashed { .. }) | Some(InstanceState::CleanupStuck { .. }) => {
                crashed = true;
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    assert!(crashed, "the crash was never recorded");
    // the first stop cannot confirm the cleanup (its wait is shorter than the terminate failure) ...
    let e1 = sup.stop().await.unwrap_err();
    assert!(e1.to_string().contains("still running"), "{e1}");
    // ... and a second stop must not take the finished-looking state for a finished cleanup
    let e2 = sup.stop().await.unwrap_err();
    assert!(e2.to_string().contains("still running"), "{e2}");
    let st = sup.status().await.expect("the instance is kept while its cleanup runs");
    assert!(matches!(st.state, InstanceState::Crashed { .. } | InstanceState::CleanupStuck { .. }), "{:?}", st.state);
    // and a new start is refused, not started beside the old engine's helper
    let b = FakeAdapter::new(&lib, "second");
    let plan2 = b.plan(&model, &LaunchOptions::default()).unwrap();
    let p2 = b.prepare(&plan2, &NoProgress).unwrap();
    let lock2 = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    let e3 = sup.start(&b.launch_spec(&p2, &b.presets()[0], &HardwareFacts::default()), &fast(), vec![lock2]).await.unwrap_err();
    assert!(e3.to_string().contains("Nothing was started"), "a start ran beside the old engine's cleanup: {e3}");
    // after the terminate works the helper is killed, the job empties and the locks go; the instance may then be replaced
    let mut freed = false;
    for _ in 0..400 {
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the stuck cleanup never let the model go");
    for _ in 0..200 {
        if sup.status().await.is_none() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let lock3 = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    sup.start(&b.launch_spec(&p2, &b.presets()[0], &HardwareFacts::default()), &fast(), vec![lock3]).await.unwrap();
    sup.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_switch_after_a_timed_out_stop_is_refused_instead_of_starting_beside_the_old_engine() {
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let h = Arc::new(h);
    let mut a = FakeAdapter::new(&h.library, "host-stuck");
    // the first switch succeeds; the engine then crashes and leaves its helper while the terminate keeps failing
    a.exit_after_ms = Some(1200);
    a.helper_ms = Some(10_000);
    h.supervisor.set_cleanup_timeout(Duration::from_millis(300));
    h.supervisor.fail_next_job_terminate_for(Duration::from_millis(8000));
    let model = own_model(t.path());
    h.switch_to(Arc::new(a), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress).await.unwrap();
    let mut crashed = false;
    for _ in 0..200 {
        match h.supervisor.status().await.map(|s| s.state) {
            Some(InstanceState::Crashed { .. }) | Some(InstanceState::CleanupStuck { .. }) => {
                crashed = true;
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    assert!(crashed, "the crash was never recorded");
    // a second switch stops first: the stop does not confirm the cleanup, so the switch must refuse and keep the old instance
    let b = FakeAdapter::new(&h.library, "host-second");
    let e = h.switch_to(Arc::new(b), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress).await.unwrap_err();
    assert!(e.to_string().contains("still running"), "{e}");
    assert!(h.supervisor.status().await.is_some(), "the switch cleared an instance whose cleanup had not finished");
    // after the terminate works the old instance goes and the switch starts the new one
    let mut freed = false;
    for _ in 0..400 {
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the host never let the old engine go");
    let b = FakeAdapter::new(&h.library, "host-second");
    h.switch_to(Arc::new(b), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress).await.unwrap();
    h.supervisor.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crashed_instance_whose_cleanup_is_unfinished_refuses_the_next_start() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let mut a = FakeAdapter::new(&lib, "crash-with-helper");
    // the root exits on its own while a helper it started stays in its job, and the terminate keeps failing for a while: the crashed
    // instance's cleanup (and its model locks) outlives the crash state
    a.exit_after_ms = Some(1200);
    a.helper_ms = Some(10_000);
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let lock = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    sup.set_cleanup_timeout(Duration::from_millis(300));
    sup.fail_next_job_terminate_for(Duration::from_millis(3000));
    sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![lock]).await.unwrap();
    let mut crashed = false;
    for _ in 0..200 {
        match sup.status().await.map(|s| s.state) {
            Some(InstanceState::Crashed { .. }) | Some(InstanceState::CleanupStuck { .. }) => {
                crashed = true;
                break;
            }
            _ => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
    assert!(crashed, "the crash was never recorded");
    // a second start must refuse: the crashed instance's helper is still in its job and the model is still locked
    let b = FakeAdapter::new(&lib, "second");
    let plan2 = b.plan(&model, &LaunchOptions::default()).unwrap();
    let p2 = b.prepare(&plan2, &NoProgress).unwrap();
    let lock2 = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    let e = sup.start(&b.launch_spec(&p2, &b.presets()[0], &HardwareFacts::default()), &fast(), vec![lock2]).await.unwrap_err();
    assert!(e.to_string().contains("still being cleaned up"), "a start ran beside the previous engine's cleanup: {e}");
    assert!(sup.status().await.is_some(), "the crashed instance was dropped although its cleanup is unfinished");
    // once the terminate works, the helper is killed, the job empties and the locks go; the crashed instance may then be replaced
    let mut freed = false;
    for _ in 0..400 {
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the crashed instance's cleanup never let the model go");
    let lock3 = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    sup.start(&b.launch_spec(&p2, &b.presets()[0], &HardwareFacts::default()), &fast(), vec![lock3]).await.unwrap();
    sup.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_start_future_still_cleans_up_and_releases_the_model() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let mut a = FakeAdapter::new(&lib, "slow-start");
    // it takes seconds before it is ready: the start call is dropped in the middle of waiting for it
    a.load_ms = 5000;
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let spec = a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default());
    let lock = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    let s2 = sup.clone();
    let task = tokio::spawn(async move { s2.start(&spec, &fast(), vec![lock]).await });
    tokio::time::sleep(Duration::from_millis(400)).await;
    task.abort();
    let _ = task.await;
    // the drop guard of the start told the cleanup task to stop the instance: nobody calls `stop` here, and the instance must leave
    // `Starting` and let the model go on its own
    let mut freed = false;
    let mut left_starting = false;
    for _ in 0..400 {
        if !matches!(sup.status().await.map(|s| s.state), Some(InstanceState::Starting)) {
            left_starting = true;
        }
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the locks of a cancelled start were never released");
    assert!(left_starting, "the instance stayed in Starting after the start call was dropped");
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_the_host_start_during_the_native_probe_stops_the_engine_without_a_stop_call() {
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let h = Arc::new(h);
    let model = own_model(t.path());
    let gate = h.gate("switch.probing");
    let h2 = h.clone();
    let model2 = model.clone();
    let task = tokio::spawn(async move {
        h2.switch_to(
            Arc::new(FakeAdapter::new(&h2.library, "probe-drop")),
            &model2,
            &LaunchOptions::default(),
            PresetId::Balanced,
            &HardwareFacts::default(),
            &fast(),
            &NoProgress,
        )
        .await
    });
    gate.reached().await;
    // the engine is ready and the model is locked, but nothing is published yet
    assert!(h.gateway.backend().is_none());
    task.abort();
    let _ = task.await;
    // nobody calls `stop`: the host's own guard asks the cleanup task to stop the instance it made
    let (mut gone, mut freed) = (false, false);
    for _ in 0..400 {
        if h.supervisor.status().await.is_none() {
            gone = true;
        }
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
        }
        if gone && freed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(gone, "the dropped start left its instance in the supervisor");
    assert!(freed, "the dropped start kept the model locked");
    assert!(h.gateway.backend().is_none(), "the unpublished engine was published");
    assert!(h.running().is_none());
}

/// The window that lost the auto-load origin in the app: the metrics service reports `Ready` while the Host is still at
/// its native-API probe, so `running()` (and with it the origin) is only known when the Host publishes. The host must say
/// so on `running_watch`, with the origin it was started with.
#[tokio::test(flavor = "multi_thread")]
async fn the_host_announces_the_published_model_with_its_origin_after_the_native_probe() {
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let h = Arc::new(h);
    let model = own_model(t.path());
    let mut watch = h.running_watch();
    assert!(watch.borrow().run.is_none(), "a fresh host announced a model");
    let gate = h.gate("switch.probing");
    let h2 = h.clone();
    let model2 = model.clone();
    let task = tokio::spawn(async move {
        h2.switch_to_with(
            Arc::new(FakeAdapter::new(&h2.library, "announce")),
            &model2,
            &LaunchOptions::default(),
            PresetId::Balanced,
            &HardwareFacts::default(),
            &fast(),
            &NoProgress,
            plinth_engines::host::LoadOrigin::Auto,
            None,
        )
        .await
    });
    gate.reached().await;
    // the engine is up and the metrics service has reported it ready; this is exactly where the app's monitor used to read
    // the origin once and find nothing
    let mut ready = false;
    for _ in 0..300 {
        if h.metrics.model_status().state == plinth_engines::metrics::ModelState::Ready {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(ready, "the metrics service never reported the engine ready");
    assert!(h.running().is_none(), "the model was published before the native-API probe");
    assert!(watch.borrow().run.is_none(), "the watch announced a model that was not published");
    gate.open();
    let announced = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            watch.changed().await.expect("the running watch closed");
            if watch.borrow().run.is_some() {
                break watch.borrow_and_update().clone();
            }
        }
    })
    .await
    .expect("the host never announced the published model");
    let run = announced.run.expect("a watch change without a model");
    assert!(announced.last_end.is_none(), "a first publish has no end");
    assert_eq!(run.origin, plinth_engines::host::LoadOrigin::Auto);
    assert_eq!(run.alias, h.running().expect("the host published no model").alias);
    assert!(h.running().is_some_and(|r| r.origin == plinth_engines::host::LoadOrigin::Auto));
    task.await.unwrap().unwrap();
}

/// A crash is not a stop: the value that clears the publish says `Crashed`, for the generation served, with the exit code
/// the supervisor saw — before the metrics service is told anything, so the app can end a takeover from the watch alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_travels_with_the_cleared_publish_and_its_exit_code() {
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let h = Arc::new(h);
    let model = own_model(t.path());
    let mut watch = h.running_watch();
    let mut a = FakeAdapter::new(&h.library, "crash-after-publish");
    // the engine is ready at once and exits (code 3) well after the Host published it
    a.exit_after_ms = Some(1500);
    let h2 = h.clone();
    let model2 = model.clone();
    let task = tokio::spawn(async move {
        h2.switch_to(Arc::new(a), &model2, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress).await
    });
    let run = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            watch.changed().await.expect("the running watch closed");
            if let Some(run) = watch.borrow_and_update().clone().run {
                break run;
            }
        }
    })
    .await
    .expect("the model was never published");
    let generation = run.generation;
    task.await.unwrap().unwrap();
    let cleared = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            watch.changed().await.expect("the running watch closed");
            let v = watch.borrow_and_update().clone();
            if v.run.is_none() && v.last_end.is_some() {
                break v;
            }
        }
    })
    .await
    .expect("the crash never reached the watch");
    assert_eq!(cleared.generation, generation);
    assert!(cleared.run.is_none());
    match &cleared.last_end {
        Some((gen, plinth_engines::host::Ended::Crashed { exit_code: Some(3), .. })) if *gen == generation => {}
        other => panic!("the cleared publish does not carry the crash: {other:?}"),
    }
    assert!(h.running().is_none());
}

/// I3: the end reason is not lost to a newer value. Crash generation N, then start N+1 right away: the newest value is
/// `run: Some(N+1)` and still carries `last_end = Some((N, Crashed { exit_code: Some(3) }))`.
#[tokio::test(flavor = "multi_thread")]
async fn a_crash_reason_stays_in_the_last_end_of_the_next_publish() {
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let h = Arc::new(h);
    let model = own_model(t.path());
    let mut watch = h.running_watch();
    let mut a = FakeAdapter::new(&h.library, "crash-then-next");
    a.exit_after_ms = Some(1200);
    let h2 = h.clone();
    let model2 = model.clone();
    let task = tokio::spawn(async move {
        h2.switch_to(Arc::new(a), &model2, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress).await
    });
    let mut first = 0;
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            watch.changed().await.expect("the running watch closed");
            let v = watch.borrow_and_update().clone();
            match (&v.run, &v.last_end) {
                (Some(run), _) => first = run.generation,
                (None, Some((gen, plinth_engines::host::Ended::Crashed { .. }))) if *gen == first => break,
                _ => {}
            }
        }
    })
    .await
    .expect("the crash never reached the watch");
    task.await.unwrap().unwrap();
    assert!(h.running().is_none(), "the crashed model is still published");
    // start the next model immediately; the crashed instance's cleanup may still be finishing, which is refused
    let mut next = None;
    for _ in 0..200 {
        let h3 = h.clone();
        let model3 = model.clone();
        match h3.switch_to(Arc::new(FakeAdapter::new(&h3.library, "after-the-crash")), &model3, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress).await {
            Ok(r) => {
                next = Some(r);
                break;
            }
            Err(e) if format!("{e:?}").contains("cleaned up") => tokio::time::sleep(Duration::from_millis(25)).await,
            Err(e) => panic!("the next start failed: {e:?}"),
        }
    }
    let report = next.expect("the next model never started");
    let v = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let v = watch.borrow_and_update().clone();
            if v.run.as_ref().is_some_and(|r| r.instance == report.status.id) {
                break v;
            }
            watch.changed().await.expect("the running watch closed");
        }
    })
    .await
    .expect("the next publish never reached the watch");
    match &v.last_end {
        Some((gen, plinth_engines::host::Ended::Crashed { exit_code: Some(3), .. })) if *gen == first => {}
        other => panic!("the crash reason was lost to the newer publish: {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_that_cannot_be_queried_keeps_the_locks_and_says_so_until_it_answers_again() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let mut a = FakeAdapter::new(&lib, "query-fails");
    // the engine exits on its own; the job's process count fails for a while, which must read as "not empty"
    a.exit_after_ms = Some(1200);
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let lock = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    sup.fail_next_job_query_for(Duration::from_millis(3000));
    sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![lock]).await.unwrap();
    // the root exits; the query fails, so the cleanup reports the instance as stuck and does not let the model go
    let mut state = None;
    for _ in 0..200 {
        state = sup.status().await.map(|s| s.state);
        if matches!(state, Some(InstanceState::CleanupStuck { .. })) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    match &state {
        Some(InstanceState::CleanupStuck { active, since }) => {
            assert_eq!(*active, None, "a failing query must be reported as unknown, not as a count");
            assert!(!since.is_empty());
        }
        other => panic!("the stuck cleanup was not reported: {other:?}"),
    }
    let e = plinth_engines::mtp::maintenance_lock(&model.shards[0]).unwrap_err();
    assert!(e.to_string().contains("in use"), "{e}");
    // once the query answers again, the job is empty and the locks are let go
    let mut freed = false;
    for _ in 0..200 {
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the locks were not released after the query answered again");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_whose_terminate_fails_is_retried_past_the_timeout_and_only_then_release_the_locks() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let mut a = FakeAdapter::new(&lib, "stuck-helper");
    // the root exits, its helper stays in the job, and the first terminates fail: the cleanup must keep the locks and keep trying
    a.exit_after_ms = Some(1200);
    a.helper_ms = Some(10_000);
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let lock = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    sup.set_cleanup_timeout(Duration::from_millis(300));
    sup.fail_next_job_terminate_for(Duration::from_millis(2500));
    sup.start(&a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default()), &fast(), vec![lock]).await.unwrap();
    let mut state = None;
    for _ in 0..200 {
        state = sup.status().await.map(|s| s.state);
        if matches!(state, Some(InstanceState::CleanupStuck { .. })) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(matches!(state, Some(InstanceState::CleanupStuck { .. })), "the stuck cleanup was not reported: {state:?}");
    // past the timeout, with the helper still alive and the terminate still failing, the model stays locked
    let e = plinth_engines::mtp::maintenance_lock(&model.shards[0]).unwrap_err();
    assert!(e.to_string().contains("in use"), "{e}");
    // when the terminate starts working the helper is killed and the job empties; only then are the locks let go
    let mut freed = false;
    for _ in 0..400 {
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the locks were not released after the job finally emptied");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_start_dropped_during_the_assign_failure_cleanup_releases_the_locks_only_after_the_child_exited() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sup = Arc::new(supervisor::Supervisor::new(lib.clone()));
    let a = FakeAdapter::new(&lib, "assign-fails-cancel");
    let model = own_model(t.path());
    let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
    let p = a.prepare(&plan, &NoProgress).unwrap();
    let spec = a.launch_spec(&p, &a.presets()[0], &HardwareFacts::default());
    let lock = plinth_engines::mtp::start_lock(&model.shards[0]).unwrap();
    // the child is created suspended and the assignment into its job is made to fail after 1.5 s
    sup.fail_next_job_assign_after(Duration::from_millis(1500));
    let s2 = sup.clone();
    let task = tokio::spawn(async move { s2.start(&spec, &fast(), vec![lock]).await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    task.abort();
    let _ = task.await;
    // the start is gone but its cleanup task owns the child and the model's locks: the suspended process is not resumed, and the
    // locks are still held while the assignment is still being attempted
    tokio::time::sleep(Duration::from_millis(200)).await;
    let e = plinth_engines::mtp::maintenance_lock(&model.shards[0]).unwrap_err();
    assert!(e.to_string().contains("in use"), "the locks were dropped before the child was reaped: {e}");
    // after the fail hook returns, the task kills and waits for the suspended process and only then lets the locks go
    let mut freed = false;
    for _ in 0..400 {
        if plinth_engines::mtp::maintenance_lock(&model.shards[0]).is_ok() {
            freed = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(freed, "the locks of a start dropped during the assign failure were never released");
    assert!(sup.engine_pids().is_empty(), "a process of the failed start is still in the job");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_journal_that_appeared_between_attempts_refuses_the_retry() {
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let mut a = FakeAdapter::new(&h.library, "retry-journal");
    // the first attempt fails after a successful start and leaves a journal on the model, as a cross-process maintenance job that
    // wrote one after the first attempt's own journal check would; a retry would be possible, but it must refuse before planning
    a.fail_first_warm_up = true;
    a.journal_on_first_failure = true;
    a.retry_input_change = Some(Arc::new(std::sync::atomic::AtomicU64::new(0)));
    let model = own_model(t.path());
    let e = h
        .switch_to(
            Arc::new(a),
            &model,
            &LaunchOptions::default(),
            PresetId::Balanced,
            &HardwareFacts::default(),
            &fast(),
            &NoProgress,
        )
        .await
        .unwrap_err();
    assert!(e.to_string().contains("journal"), "the retry started although a journal waited for a replay: {e}");
    assert!(h.supervisor.status().await.is_none(), "nothing may be left running after the refusal");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_retry_after_the_model_changed_is_refused_with_plan_input_changed() {
    use plinth_core::msg::{Code, HasCode};
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let change = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let mut a = FakeAdapter::new(&h.library, "retry");
    // the first attempt fails after a successful start; `retry_launch` bumps the content identity, as a maintenance job that
    // replaced the model between the first attempt and the retry would
    a.fail_first_warm_up = true;
    a.retry_input_change = Some(change);
    let approved = InputIdentity { id: "fake-content-0".into(), hashed: true };
    let model = own_model(t.path());
    let e = h
        .switch_to_approved(
            Arc::new(a),
            &model,
            &LaunchOptions::default(),
            PresetId::Balanced,
            &HardwareFacts::default(),
            &fast(),
            Some(&approved),
            &NoProgress,
        )
        .await
        .unwrap_err();
    assert_eq!(e.coded().code, Code::PlanInputChanged, "the retry must not start on changed files: {e}");
    assert!(h.supervisor.status().await.is_none(), "nothing may be left running after the refusal");
}

/// The owner's RTX 5070 Ti (16 GB) Basalt run, end to end through the host: the engine answers
/// `/health`, is declared ready, then refuses the warm-up's first completion and exits after
/// writing `error: --resident-budget-gib 3.1 too high: ...; max 1.3` to its log. The start error
/// must carry that line and the run folder it came from -- not only "the engine refused its
/// first request (HTTP ...)". The fake engine dies on every completion, so no retry can succeed
/// either: the first attempt's enriched failure is the one reported.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_that_exits_refusing_its_first_request_surfaces_its_own_error_line_and_run_folder() {
    use plinth_core::msg::{Code, HasCode};
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let mut a = FakeAdapter::new(&h.library, "refuses-first-request");
    a.exit_on_first_chat = true;
    let model = own_model(t.path());
    let e = h
        .switch_to(Arc::new(a), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress)
        .await
        .unwrap_err();
    let text = e.to_string();
    assert!(text.contains(common::REFUSED_BUDGET_LINE), "the engine's own error line is in the start error:\n{text}");
    assert!(text.contains("refused its first request"), "the generic reason is kept below the engine's line:\n{text}");
    let c = e.coded();
    assert_eq!(c.code, Code::StartFailed, "{c:?}");
    assert_eq!(c.params["engine_error"].as_str(), Some(common::REFUSED_BUDGET_LINE));
    let run_dir = c.params["run_dir"].as_str().expect("the run folder is named");
    assert!(run_dir.contains("runs"), "run_dir should name the run folder: {run_dir}");
    assert!(std::path::Path::new(run_dir).join("stderr.log").is_file(), "the named folder holds the engine log: {run_dir}");
    assert!(c.english().contains("--resident-budget-gib 3.1 too high"), "the sentence a person reads names the cause: {}", c.english());
    assert!(h.running().is_none(), "nothing was published for a refused start");
    assert!(h.gateway.backend().is_none(), "no backend was published for a refused start");
}

/// Issue #179: a start nobody watched (the management load, auto-load) must never convert. With derived files still
/// missing it is refused with `needs_preparation` before anything is stopped or started, and `prepare` is never called;
/// the same adapter through a person's own start (`switch_to`) still goes through `prepare` and starts.
#[tokio::test(flavor = "multi_thread")]
async fn a_request_driven_start_refuses_unprepared_files_without_converting() {
    use plinth_core::msg::{Code, HasCode};
    use plinth_engines::host::LoadOrigin;
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let prepares = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut a = FakeAdapter::new(&h.library, "unprepared");
    a.engine = Some(EngineId::Polystrata);
    a.derived_state = Some("missing".into());
    a.prepares = Some(prepares.clone());
    let model = own_model(t.path());
    let e = h
        .switch_to_ready(
            Arc::new(a),
            &model,
            &LaunchOptions::default(),
            PresetId::Balanced,
            &HardwareFacts::default(),
            &fast(),
            &NoProgress,
            LoadOrigin::Manual,
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(e.coded().code, Code::NeedsPreparation, "an unwatched start must not convert: {e}");
    assert_eq!(prepares.load(std::sync::atomic::Ordering::SeqCst), 0, "prepare must not run for a request-driven start");
    assert!(h.running().is_none(), "nothing may be published for a refused start");
    assert!(h.supervisor.status().await.is_none(), "nothing may be left running after the refusal");

    // The person's own start is unchanged: it prepares (the fake's prepare is a lookup) and starts.
    let mut b = FakeAdapter::new(&h.library, "prepared-by-hand");
    b.engine = Some(EngineId::Polystrata);
    b.derived_state = Some("missing".into());
    b.prepares = Some(prepares.clone());
    run(&h, b).await;
    assert_eq!(prepares.load(std::sync::atomic::Ordering::SeqCst), 1, "a person's own start still prepares");
    assert!(h.running().is_some());
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_driven_start_reports_the_small_preparation_in_mb_351() {
    use plinth_core::msg::{Code, HasCode};
    use plinth_engines::host::LoadOrigin;
    let t = tempfile::tempdir().unwrap();
    let (h, _base) = host(t.path(), local_cfg()).await;
    let prepares = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let mut a = FakeAdapter::new(&h.library, "tokenizer-missing");
    a.engine = Some(EngineId::Polystrata);
    a.derived_state = Some("missing".into());
    a.derived_needs_bytes = 14_000_000;
    a.prepares = Some(prepares.clone());
    let model = own_model(t.path());
    let e = h.switch_to_ready(
        Arc::new(a), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(),
        &fast(), &NoProgress, LoadOrigin::Manual, None,
    ).await.unwrap_err();
    assert_eq!(e.coded().code, Code::NeedsPreparation);
    let report = e.to_string();
    assert!(report.contains("about 14 MB"), "{report}");
    assert!(report.contains("nothing was converted or started"), "{report}");
    assert_eq!(prepares.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(h.running().is_none());
}
