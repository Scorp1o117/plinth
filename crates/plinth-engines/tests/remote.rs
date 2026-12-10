//! The opt-in remote gateway and the request history, end to end on the fake engine: key checks,
//! the inference/management split, the failure limiter, the body limit, and the records the
//! gateway writes (tokens and speeds from the engine's own answer).

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use plinth_engines::adapter::NoProgress;
use plinth_engines::gateway::{Gateway, GatewayConfig, SecurityConfig};
use plinth_engines::host::EngineHost;
use plinth_engines::manage::HostManager;
use plinth_engines::metrics::{self, LivePhase, MetricsConfig, MetricsService, ModelState};
use plinth_engines::supervisor::StartOptions;
use plinth_engines::*;
use serde_json::{json, Value};

const KEY: &str = "test-access-key-0123456789abcdef";
const MKEY: &str = "test-manage-key-0123456789abcdef";

/// Re-run by the supervisor as the "engine" process; never part of a normal test run.
#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn fast() -> StartOptions {
    StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) }
}

/// A plain client. What changes something on the management API goes through [`signed`].
fn client() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

async fn host(dir: &std::path::Path, listen: &str, security: SecurityConfig) -> (Arc<EngineHost>, String) {
    let lib = Library::new(dir.join("lib"));
    let gw = Gateway::start(GatewayConfig { listen: listen.parse().unwrap(), security, local_token: Some(local_token()), ..Default::default() }).await.unwrap();
    let port = gw.addr().port();
    let h = Arc::new(EngineHost::new(lib, gw));
    (h, format!("http://127.0.0.1:{port}"))
}

async fn run(h: &EngineHost, a: FakeAdapter) -> plinth_engines::host::RunReport {
    h.switch_to(Arc::new(a), &dummy_model(), &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress).await.unwrap()
}

fn chat() -> Value {
    json!({"model": "x", "messages": [{"role": "user", "content": "hi"}]})
}

async fn wait_for_records(m: &MetricsService, n: usize) -> Vec<metrics::RequestRecord> {
    let t0 = Instant::now();
    loop {
        let v = m.recent_requests(100);
        if v.len() >= n || t0.elapsed() > Duration::from_secs(10) {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_mode_never_starts_without_a_key() {
    for sec in [SecurityConfig { remote: true, ..Default::default() }, SecurityConfig { remote: true, access_key: Some(String::new()), ..Default::default() }] {
        let r = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security: sec, ..Default::default() }).await;
        assert!(matches!(r, Err(Error::Gateway(_))), "remote mode without a key must not start");
    }
    // and a non-loopback address is refused outright unless remote mode (with a key) is on
    let r = Gateway::start(GatewayConfig { listen: "0.0.0.0:0".parse().unwrap(), ..Default::default() }).await;
    assert!(matches!(r, Err(Error::Gateway(_))));
    // an address that is not one of this PC's is refused even with a key
    let r = Gateway::start(GatewayConfig { listen: "203.0.113.9:0".parse().unwrap(), security: SecurityConfig::remote_with_key(KEY), ..Default::default() }).await;
    assert!(matches!(r, Err(Error::Gateway(_))));
    // with a key, remote mode starts. Loopback shows it without a wide bind; the wide case is in the opt-in tests
    // (the rules are checked before any socket is opened, so the refusals above never bound all adapters).
    let g = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security: SecurityConfig::remote_with_key(KEY), ..Default::default() }).await.unwrap();
    assert!(g.remote_enabled());
    g.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn every_request_needs_the_key_in_remote_mode_and_the_answer_is_plain_json() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::remote_with_key(KEY)).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let c = client();

    let r = c.get(format!("{base}/v1/models")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let v: Value = r.json().await.unwrap();
    assert!(v["error"]["message"].as_str().unwrap().contains("key"), "{v}");
    // the stable code and its parameters travel next to the English message
    assert_eq!((v["error"]["code"].as_str(), v["error"]["type"].as_str()), (Some("key_required"), Some("unauthorized")), "{v}");
    assert!(v["error"]["params"].is_object(), "{v}");
    assert!(!v.to_string().contains(KEY));

    assert_eq!(c.get(format!("{base}/v1/models")).bearer_auth("wrong-key-wrong-key-wrong").send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{base}/v1/models")).bearer_auth(KEY).send().await.unwrap().status(), 200);
    assert_eq!(c.get(format!("{base}/v1/models")).header("x-api-key", KEY).send().await.unwrap().status(), 200);
    // even the health and status endpoints are closed without a key
    assert_eq!(c.get(format!("{base}/health")).send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{base}/plinth/status")).send().await.unwrap().status(), 401);
    // the key must match as a whole, not by prefix
    assert_eq!(c.get(format!("{base}/v1/models")).bearer_auth(&KEY[..KEY.len() - 1]).send().await.unwrap().status(), 401);
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn loopback_is_exempt_only_when_that_setting_is_on() {
    let t = tempfile::tempdir().unwrap();
    let sec = SecurityConfig { loopback_exempt: true, ..SecurityConfig::remote_with_key(KEY) };
    let (h, base) = host(t.path(), "127.0.0.1:0", sec).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    assert_eq!(client().get(format!("{base}/v1/models")).send().await.unwrap().status(), 200);
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn management_is_split_from_inference() {
    let t = tempfile::tempdir().unwrap();
    // a model file in the library for GET /plinth/v1/models
    let models = t.path().join("lib").join("models").join("acme").join("demo");
    std::fs::create_dir_all(&models).unwrap();
    std::fs::write(models.join("tiny-Q4.gguf"), b"GGUF").unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::remote_with_key(KEY)).await;
    let _m = HostManager::attach_llama_cpp(&h);
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let c = client();

    // from this PC the access key opens management (no separate management key set)
    assert_eq!(c.get(format!("{base}/plinth/v1/status")).send().await.unwrap().status(), 401);
    let v: Value = c.get(format!("{base}/plinth/v1/status")).bearer_auth(KEY).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["model"]["state"], "ready", "{v}");
    let v: Value = c.get(format!("{base}/plinth/v1/models")).bearer_auth(KEY).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["data"][0]["id"], "acme/demo/tiny-Q4.gguf", "{v}");
    assert!(!v.to_string().contains(&t.path().display().to_string().replace('\\', "\\\\")), "absolute paths must not be sent: {v}");
    let v: Value = c.get(format!("{base}/plinth/v1/metrics")).bearer_auth(KEY).send().await.unwrap().json().await.unwrap();
    assert!(v.get("status").is_some() && v.get("model").is_some(), "{v}");

    // an unknown or path-escaping model is refused before anything runs
    for id in ["../../etc/passwd", "C:/Windows/x.gguf", "/abs.gguf", "acme/missing.gguf"] {
        let r = signed(&c, &base, "POST", "/plinth/v1/models/load", Some(&json!({"model": id}))).await.bearer_auth(KEY).send().await.unwrap();
        assert!(r.status() == 400 || r.status() == 404, "{id}: {}", r.status());
    }

    // stop works and the state follows
    let r = signed(&c, &base, "POST", "/plinth/v1/stop", None).await.bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let t0 = Instant::now();
    while h.metrics.model_status().state != ModelState::Idle && t0.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(h.metrics.model_status().state, ModelState::Idle);
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_asks_the_host_to_stop_and_answers_501_when_nobody_listens() {
    let t = tempfile::tempdir().unwrap();
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(local_token()), ..Default::default() }).await.unwrap();
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    let h = Arc::new(EngineHost::new(Library::new(t.path().join("lib")), gw));
    let _m = HostManager::attach_llama_cpp(&h);
    let c = client();
    // the status names the process, so `plinth status` can say whose gateway this is
    let v: Value = c.get(format!("{base}/plinth/v1/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["pid"], std::process::id(), "{v}");
    // nothing hooked in: the route does not pretend
    assert_eq!(signed(&c, &base, "POST", "/plinth/v1/shutdown", None).await.send().await.unwrap().status(), 501);
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h2 = hits.clone();
    h.gateway.set_shutdown_hook(Some(Arc::new(move || {
        h2.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    })));
    let r = signed(&c, &base, "POST", "/plinth/v1/shutdown", None).await.send().await.unwrap();
    assert_eq!(r.status(), 200);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["stopping"], true, "{v}");
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
}
#[tokio::test(flavor = "multi_thread")]
async fn a_management_key_closes_management_to_the_access_key() {
    let t = tempfile::tempdir().unwrap();
    let sec = SecurityConfig { management_key: Some(MKEY.into()), ..SecurityConfig::remote_with_key(KEY) };
    let (h, base) = host(t.path(), "127.0.0.1:0", sec).await;
    let _m = HostManager::attach_llama_cpp(&h);
    let c = client();
    // the 401 names the class of key that was used, keeps the stable code and the header, and never echoes a key (issue #121)
    let r = c.get(format!("{base}/plinth/v1/status")).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.headers().contains_key("www-authenticate"));
    let v: Value = r.json().await.unwrap();
    assert_eq!((v["error"]["code"].as_str(), v["error"]["type"].as_str()), (Some("key_required"), Some("unauthorized")), "{v}");
    let m = v["error"]["message"].as_str().unwrap();
    assert!(m.contains("this is the access key") && m.contains("the management API (/plinth/v1) needs the management key"), "{v}");
    assert!(!v.to_string().contains(KEY) && !v.to_string().contains(MKEY), "{v}");
    assert_eq!(c.get(format!("{base}/plinth/v1/status")).bearer_auth(MKEY).send().await.unwrap().status(), 200);
    // the management key does not open inference, and that 401 says which key this is
    let r = c.get(format!("{base}/v1/models")).bearer_auth(MKEY).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.headers().contains_key("www-authenticate"));
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["error"]["code"], "key_required", "{v}");
    let m = v["error"]["message"].as_str().unwrap();
    assert!(m.contains("this is the management key, not the access key") && m.contains("/plinth/v1"), "{v}");
    assert!(!v.to_string().contains(KEY) && !v.to_string().contains(MKEY), "{v}");
    // a plain wrong key still gets the generic message and the same code
    let v: Value = c.get(format!("{base}/v1/models")).bearer_auth("wrong-key-0123456789abcdef").send().await.unwrap().json().await.unwrap();
    assert_eq!(v["error"]["code"], "key_required", "{v}");
    assert!(v["error"]["message"].as_str().unwrap().starts_with("missing or invalid access key"), "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn ten_wrong_keys_a_minute_then_429_even_for_the_right_key() {
    let t = tempfile::tempdir().unwrap();
    let (_h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::remote_with_key(KEY)).await;
    let c = client();
    for i in 0..10 {
        let r = c.get(format!("{base}/v1/models")).bearer_auth(format!("wrong-key-number-{i:08}")).send().await.unwrap();
        assert_eq!(r.status(), 401, "attempt {i}");
    }
    let r = c.get(format!("{base}/v1/models")).bearer_auth("wrong-key-number-final").send().await.unwrap();
    assert_eq!(r.status(), 429);
    assert!(r.headers().contains_key("retry-after"));
    let r = c.get(format!("{base}/v1/models")).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 429, "a blocked address stays blocked for the window, whatever it sends");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_body_limit_answers_413_before_the_engine_sees_anything() {
    let t = tempfile::tempdir().unwrap();
    let sec = SecurityConfig { max_body_bytes: 2048, ..SecurityConfig::remote_with_key(KEY) };
    let (h, base) = host(t.path(), "127.0.0.1:0", sec).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let c = client();
    let big = json!({"model": "x", "messages": [{"role": "user", "content": "a".repeat(8000)}]});
    let r = c.post(format!("{base}/v1/chat/completions")).bearer_auth(KEY).json(&big).send().await.unwrap();
    assert_eq!(r.status(), 413);
    let r = c.post(format!("{base}/v1/chat/completions")).bearer_auth(KEY).json(&chat()).send().await.unwrap();
    assert_eq!(r.status(), 200);
    h.stop().await.unwrap();
}

/// Connecting to this PC's own LAN address makes the peer a non-loopback address, which is how a
/// phone on the network looks to the gateway.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_on_the_lan_address_is_remote_and_management_stays_local() {
    let Some(()) = wide_bind() else { return };
    let Some(lan) = plinth_engines::net::lan_ipv4_addresses().into_iter().find(|a| a.recommended()) else {
        eprintln!("no LAN address on this machine; skipped");
        return;
    };
    let t = tempfile::tempdir().unwrap();
    let gw = Gateway::start(GatewayConfig { listen: "0.0.0.0:0".parse().unwrap(), security: SecurityConfig::remote_with_key(KEY), ..Default::default() }).await.unwrap();
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    let h = Arc::new(EngineHost::new(Library::new(t.path().join("lib")), gw));
    let _m = HostManager::attach_llama_cpp(&h);
    let rep = run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let port = base.rsplit(':').next().unwrap();
    let lan_base = format!("http://{}:{port}", lan.ip);
    let c = client();
    assert_eq!(c.get(format!("{lan_base}/v1/models")).send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{lan_base}/v1/models")).bearer_auth(KEY).send().await.unwrap().status(), 200);
    // management: 403 from another device even with the right key, 200 from this PC
    let r = c.get(format!("{lan_base}/plinth/v1/status")).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(r.status(), 403);
    let v: Value = r.json().await.unwrap();
    assert!(v["error"]["message"].as_str().unwrap().to_lowercase().contains("management"), "{v}");
    assert_eq!(c.get(format!("{base}/plinth/v1/status")).bearer_auth(KEY).send().await.unwrap().status(), 200);

    // the request from the LAN address is logged as remote
    c.post(format!("{lan_base}/v1/chat/completions")).bearer_auth(KEY).json(&chat()).send().await.unwrap();
    let rec = wait_for_records(&h.metrics, 1).await;
    let r = rec.iter().find(|r| r.path == "/v1/chat/completions").unwrap();
    assert!(r.remote, "{r:?}");
    assert_eq!(r.client, lan.ip.to_string());
    // the access log marks remote clients and how they got in, and never holds a key
    tokio::time::sleep(Duration::from_millis(200)).await;
    let text = std::fs::read_to_string(rep.status.run_dir.join("access.jsonl")).unwrap();
    assert!(!text.contains(KEY), "the access key must never be logged");
    let lines: Vec<Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let chat_line = lines.iter().find(|l| l["path"] == "/v1/chat/completions").unwrap_or_else(|| panic!("no chat line in the access log:\n{text}"));
    assert_eq!(chat_line["remote"], true, "{chat_line}");
    assert_eq!(chat_line["client"], lan.ip.to_string());
    assert_eq!(chat_line["auth"], "key");
    assert!(lines.iter().any(|l| l["auth"] == "failed" && l["status"] == 401));
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_are_recorded_with_the_engines_token_counts() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let c = client();

    let v: Value = c.post(format!("{base}/v1/chat/completions")).json(&chat()).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["usage"]["prompt_tokens"], 4);
    let mut r = c.post(format!("{base}/v1/chat/completions")).json(&json!({"stream": true, "messages": []})).send().await.unwrap();
    while r.chunk().await.unwrap().is_some() {}

    let recs = wait_for_records(&h.metrics, 2).await;
    assert_eq!(recs.len(), 2, "{recs:?}");
    let (plain, streamed) = (&recs[0], &recs[1]);
    assert!(!plain.stream && streamed.stream);
    for r in &recs {
        assert_eq!((r.prompt_tokens, r.completion_tokens), (Some(4), Some(3)), "{r:?}");
        assert!(!r.tokens_estimated, "counts came from the engine's usage: {r:?}");
        assert_eq!(r.status, 200);
        assert!(!r.remote && r.client == "127.0.0.1");
        assert_eq!(r.model.as_deref(), Some("alpha"));
        assert_eq!(r.path, "/v1/chat/completions");
    }
    assert!(streamed.total_ms >= 400, "the fake stream takes 450 ms: {streamed:?}");
    // streaming measures the time to the first token at the gateway: the fake waits 150 ms for it
    assert!(streamed.ttft_ms.is_some_and(|v| (100..2000).contains(&v)), "{streamed:?}");
    assert_eq!(streamed.ttft_source.as_deref(), Some("measured"));

    // queries and CSV
    let now = metrics::now_ms();
    let series = h.metrics.query_request_series(now - 60_000, now + 1, metrics::Bucket::Minute, 0);
    assert_eq!(series.iter().map(|b| b.requests).sum::<u64>(), 2);
    assert_eq!(series.iter().map(|b| b.completion_tokens).sum::<u64>(), 6);
    let csv = h.metrics.export_requests_csv(now - 60_000, now + 1, None, 0);
    assert_eq!(csv.lines().count(), 3, "{csv}");
    assert!(csv.lines().next().unwrap().starts_with("time_utc,client,remote,model"));
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_leaves_mid_stream_is_recorded_as_cancelled_with_the_tokens_so_far() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let c = client();
    let mut r = c.post(format!("{base}/v1/chat/completions")).json(&json!({"stream": true, "messages": [{"role": "user", "content": "say hello to me"}]})).send().await.unwrap();
    // read until the first words ("Hello") arrived, then leave before the stream ends (the fake needs 450 ms)
    let mut seen = String::new();
    while !seen.contains("Hello") {
        seen.push_str(&String::from_utf8_lossy(&r.chunk().await.unwrap().expect("stream ended early")));
    }
    drop(r);
    let recs = wait_for_records(&h.metrics, 1).await;
    let rec = &recs[0];
    assert_eq!(rec.result, metrics::RequestResult::Cancelled, "{rec:?}");
    assert!(rec.client_aborted);
    assert_eq!(rec.status, 200, "the client had been given its headers");
    assert!(rec.tokens_estimated, "the engine had not sent usage yet: {rec:?}");
    assert!(rec.completion_tokens.is_some_and(|n| n >= 1), "{rec:?}");
    assert!(rec.prompt_tokens.is_some_and(|n| n >= 1), "{rec:?}");
    assert!(rec.total_ms < 440, "{rec:?}");
    // it counts as cancelled, not as an error
    let now = metrics::now_ms();
    let series = h.metrics.query_request_series(now - 60_000, now + 1, metrics::Bucket::Minute, 0);
    assert_eq!((series.iter().map(|b| b.requests).sum::<u64>(), series.iter().map(|b| b.errors).sum::<u64>(), series.iter().map(|b| b.cancelled).sum::<u64>()), (1, 0, 1));
    let csv = h.metrics.export_requests_csv(now - 60_000, now + 1, None, 0);
    assert!(csv.lines().next().unwrap().ends_with(",client_aborted,result"));
    assert!(csv.lines().nth(1).unwrap().ends_with(",true,cancelled"), "{csv}");
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_leaves_before_the_engine_answers_is_recorded_as_cancelled_499() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    let mut a = FakeAdapter::new(&h.library, "alpha");
    a.slow_ms = 3000;
    run(&h, a).await;
    let c = client();
    let r = tokio::time::timeout(Duration::from_millis(400), c.post(format!("{base}/v1/chat/completions")).json(&chat()).send()).await;
    assert!(r.is_err(), "the engine is slow, the client gives up");
    let recs = wait_for_records(&h.metrics, 1).await;
    let rec = &recs[0];
    assert_eq!(rec.result, metrics::RequestResult::Cancelled, "{rec:?}");
    assert_eq!(rec.status, 499);
    assert!(rec.client_aborted);
    // the prompt had been sent, so its size is known (estimated); nothing was generated
    assert!(rec.tokens_estimated && rec.prompt_tokens.is_some(), "{rec:?}");
    assert_eq!(rec.completion_tokens, None);
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stream_that_breaks_after_it_started_is_recorded_as_an_error_with_the_tokens_so_far() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    let mut a = FakeAdapter::new(&h.library, "alpha");
    a.break_stream = true;
    run(&h, a).await;
    let c = client();
    let mut r = c.post(format!("{base}/v1/chat/completions")).json(&json!({"stream": true, "messages": [{"role": "user", "content": "hi"}]})).send().await.unwrap();
    while let Ok(Some(_)) = r.chunk().await {}
    let recs = wait_for_records(&h.metrics, 1).await;
    let rec = &recs[0];
    assert_eq!(rec.result, metrics::RequestResult::Error, "{rec:?}");
    assert!(rec.error.as_deref().is_some_and(|e| e.contains("stream error")), "{rec:?}");
    assert!(!rec.client_aborted, "the engine broke, not the client: {rec:?}");
    assert!(rec.tokens_estimated && rec.completion_tokens.is_some_and(|n| n >= 1), "{rec:?}");
    assert!(rec.decode_tps.is_none(), "no speed is worked out for a broken answer: {rec:?}");
    let now = metrics::now_ms();
    let series = h.metrics.query_request_series(now - 60_000, now + 1, metrics::Bucket::Minute, 0);
    assert_eq!((series.iter().map(|b| b.errors).sum::<u64>(), series.iter().map(|b| b.cancelled).sum::<u64>()), (1, 0));
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn finished_requests_are_ok_and_refused_ones_are_errors() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let c = client();
    c.post(format!("{base}/v1/chat/completions")).json(&chat()).send().await.unwrap();
    // the engine answers 400 for an empty /v1/messages
    let r = c.post(format!("{base}/v1/messages")).json(&json!({"model": "x", "max_tokens": 5, "messages": []})).send().await.unwrap();
    assert!(r.status().as_u16() >= 400);
    let recs = wait_for_records(&h.metrics, 2).await;
    assert_eq!(recs[0].result, metrics::RequestResult::Ok);
    assert_eq!(recs[1].result, metrics::RequestResult::Error, "{:?}", recs[1]);
    assert!(recs[1].is_error() && !recs[0].is_error());
    h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_history_is_written_to_disk_and_survives_a_restart() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let m = MetricsService::start(MetricsConfig::for_library(&lib)).unwrap();
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let base = format!("http://{}", gw.addr());
    let h = EngineHost::with_metrics(lib.clone(), gw, m);
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    client().post(format!("{base}/v1/chat/completions")).json(&chat()).send().await.unwrap();
    wait_for_records(&h.metrics, 1).await;
    h.shutdown().await;

    let dir = lib.root().join("metrics");
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert!(files.iter().any(|f| f.starts_with("requests-") && f.ends_with(".jsonl")), "{files:?}");
    let now = metrics::now_ms();
    let again = metrics::Store::reader(&dir).read_requests(now - 3_600_000, now + 1);
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].completion_tokens, Some(3));
}

/// On Windows a second program could otherwise bind `127.0.0.1:<port>` next to our `0.0.0.0:<port>`
/// and receive this PC's traffic (with its access keys). The remote gateway holds the port exclusively.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread")]
async fn a_remote_gateway_holds_its_port_exclusively_and_can_restart_on_it() {
    let Some(()) = wide_bind() else { return };
    let cfg = || GatewayConfig { listen: "0.0.0.0:0".parse().unwrap(), security: SecurityConfig::remote_with_key(KEY), ..Default::default() };
    let g = Gateway::start(cfg()).await.unwrap();
    let port = g.addr().port();
    assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_err(), "another program could take over 127.0.0.1:{port}");
    assert!(std::net::TcpListener::bind(("0.0.0.0", port)).is_err());
    // a connection that went through leaves TIME_WAIT behind; restarting on the same port must still work
    let r = client().get(format!("http://127.0.0.1:{port}/health")).bearer_auth(KEY).send().await.unwrap();
    assert!(r.status().as_u16() == 200 || r.status().as_u16() == 503);
    g.shutdown().await;
    let mut again = None;
    for _ in 0..50 {
        match Gateway::start(GatewayConfig { listen: format!("0.0.0.0:{port}").parse().unwrap(), ..cfg() }).await {
            Ok(g) => {
                again = Some(g);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    let g = again.expect("the port stayed blocked 5 s after shutdown");
    g.shutdown().await;
}

// ---------------------------------------------------------------------------------------------
// live decode speed, loading progress, rebind

#[tokio::test(flavor = "multi_thread")]
async fn a_streaming_request_shows_its_decode_speed_while_it_runs() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    let mut a = FakeAdapter::new(&h.library, "alpha");
    a.token_ms = 50; // 20 tokens per second after a 300 ms wait for the first one
    run(&h, a).await;
    let c = client();
    let url = format!("{base}/v1/chat/completions");
    let req = tokio::spawn(async move {
        let body = json!({"model": "x", "stream": true, "max_tokens": 50, "messages": [{"role": "user", "content": "hello there general kenobi"}]});
        c.post(url).json(&body).send().await.unwrap().bytes().await.unwrap().len()
    });
    let t0 = Instant::now();
    let (mut waiting, mut generating) = (None, None);
    while t0.elapsed() < Duration::from_secs(8) && generating.is_none() {
        if let Some(r) = h.metrics.live_requests().into_iter().next() {
            if r.phase == LivePhase::Waiting && waiting.is_none() {
                waiting = Some(r.clone());
            }
            if r.phase == LivePhase::Generating && r.decode_tps.is_some() && r.output_tokens >= 4 {
                generating = Some(r);
            }
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
    // before the first token: the request is there, with an estimated prompt size and no speed
    let w = waiting.expect("the request is listed before its first token");
    assert!(w.stream && w.path == "/v1/chat/completions" && !w.remote, "{w:?}");
    assert_eq!((w.output_tokens, w.decode_tps, w.ttft_ms), (0, None, None));
    assert_eq!((w.prompt_tokens, w.prompt_tokens_estimated), (Some(7), true));
    // while it generates: tokens so far, time to first token and the speed of the last two seconds
    let g = generating.expect("a live decode speed shows up while the answer streams");
    let tps = g.decode_tps.unwrap();
    assert!((8.0..32.0).contains(&tps), "20 tokens per second were sent, the live speed says {tps}");
    assert!(g.ttft_ms.unwrap() >= 250 && g.output_tokens >= 4 && g.speed_source.as_deref() == Some("chunks"), "{g:?}");
    // the same through the model status and the management API
    let st = h.metrics.model_status();
    assert_eq!((st.state, st.live.len()), (ModelState::Generating, 1));
    assert!(st.live_decode_tps.is_some());
    let v: Value = client().get(format!("{base}/plinth/v1/metrics/live")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["requests"][0]["phase"], "generating", "{v}");
    assert!(v["decode_tps"].is_number());
    // when it is over nothing is live any more and the record carries the engine's own figures
    assert!(req.await.unwrap() > 0);
    let recs = wait_for_records(&h.metrics, 1).await;
    assert!(h.metrics.live_requests().is_empty());
    assert_eq!(recs[0].speed_source.as_deref(), Some("engine"));
    assert!((recs[0].decode_tps.unwrap() - 20.0).abs() < 0.01);
    assert!(h.metrics.model_status().live_decode_tps.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_loading_estimate_follows_the_log_stages_and_the_load_is_remembered() {
    let t = tempfile::tempdir().unwrap();
    let (h, _) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    let mut a = FakeAdapter::new(&h.library, "alpha");
    a.llama = true; // reports as llama.cpp and prints llama-server's milestone lines: weights at 0, warm-up at 70%, last step at 90%
    a.load_ms = 6000;
    let h2 = h.clone();
    let load = tokio::spawn(async move { run(&h2, a).await });
    let mut seen: Vec<(String, f32)> = Vec::new();
    let t0 = Instant::now();
    loop {
        let s = h.metrics.model_status();
        match s.state {
            ModelState::Loading => {
                if let (Some(p), Some(stage)) = (s.loading_progress, s.loading_stage.clone()) {
                    assert_eq!(s.loading_progress_source.as_deref(), Some("estimate"));
                    assert!((0.0..1.0).contains(&p), "{p}");
                    seen.push((stage, p));
                }
            }
            ModelState::Ready => break,
            _ => {}
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "the model never got ready");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    load.await.unwrap();
    assert!(!seen.is_empty());
    // the bar never goes back
    assert!(seen.windows(2).all(|w| w[0].1 <= w[1].1 + 1e-6), "{seen:?}");
    let stage = |name: &str| seen.iter().filter(|(s, _)| s == name).map(|(_, p)| *p).collect::<Vec<_>>();
    assert!(stage("loading_weights").iter().all(|p| (0.05..=0.85).contains(p)) && !stage("loading_weights").is_empty(), "{seen:?}");
    let later: Vec<f32> = stage("warming_up").into_iter().chain(stage("finishing")).collect();
    assert!(!later.is_empty() && later.iter().all(|p| *p >= 0.85), "the log's milestones lift the bar: {seen:?}");
    // the finished load was written down: file, size and how long it took
    let lines = std::fs::read_to_string(t.path().join("lib/metrics/loads.jsonl")).unwrap();
    let rec: Value = serde_json::from_str(lines.lines().next().unwrap()).unwrap();
    assert_eq!((rec["engine"].as_str(), rec["file"].as_str(), rec["bytes"].as_u64()), (Some("llama_cpp"), Some("dummy.gguf"), Some(1)));
    let ms = rec["ms"].as_u64().unwrap();
    assert!((5500..15000).contains(&ms), "{ms}");
    // the next load of that file is expected to take as long
    let mut b = FakeAdapter::new(&h.library, "alpha");
    b.llama = true;
    b.load_ms = 1500;
    let h3 = h.clone();
    let second = tokio::spawn(async move { run(&h3, b).await });
    let mut expected = None;
    while expected.is_none() && t0.elapsed() < Duration::from_secs(40) {
        expected = h.metrics.model_status().loading_expected_ms;
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    second.await.unwrap();
    assert_eq!(expected, Some(ms));
}

/// GET /v1/models: answered without an engine, so it tells who gets in.
async fn models_status(c: &reqwest::Client, base: &str, key: Option<&str>) -> std::result::Result<u16, reqwest::Error> {
    let mut rq = c.get(format!("{base}/v1/models"));
    if let Some(k) = key {
        rq = rq.bearer_auth(k);
    }
    rq.send().await.map(|r| r.status().as_u16())
}

fn rebind_probe(listen: &str) -> std::net::SocketAddr {
    listen.parse().unwrap()
}

async fn status_of(c: &reqwest::Client, base: &str, key: Option<&str>) -> std::result::Result<u16, reqwest::Error> {
    let mut rq = c.post(format!("{base}/v1/chat/completions")).json(&chat());
    if let Some(k) = key {
        rq = rq.bearer_auth(k);
    }
    rq.send().await.map(|r| r.status().as_u16())
}

#[tokio::test(flavor = "multi_thread")]
async fn rebind_turns_remote_access_on_and_off_and_the_model_keeps_running() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let pid = h.supervisor.status().await.unwrap().pid;
    let c = client();
    assert_eq!(status_of(&c, &base, None).await.unwrap(), 200);
    let first = h.gateway.addr();

    // on: another port, a key is now needed, the old port is closed (the move to a wide address is opt-in, elsewhere)
    let keyed = h.gateway.rebind(rebind_probe("127.0.0.1:0"), SecurityConfig::remote_with_key(KEY)).await.unwrap();
    assert!(keyed.ip().is_loopback() && keyed.port() != first.port());
    assert_eq!(h.gateway.addr(), keyed);
    assert!(h.gateway.remote_enabled());
    let keyed_base = format!("http://127.0.0.1:{}", keyed.port());
    assert_eq!(status_of(&c, &keyed_base, None).await.unwrap(), 401);
    assert_eq!(status_of(&c, &keyed_base, Some(KEY)).await.unwrap(), 200);
    assert!(status_of(&c, &base, None).await.is_err(), "the old port no longer answers");
    // the engine process was not touched
    assert_eq!(h.supervisor.status().await.unwrap().pid, pid);
    assert_eq!(h.metrics.model_status().state, ModelState::Ready);

    // off: back to loopback with no key
    let narrow = h.gateway.rebind(rebind_probe("127.0.0.1:0"), SecurityConfig::default()).await.unwrap();
    assert!(narrow.ip().is_loopback());
    assert!(!h.gateway.remote_enabled());
    let narrow_base = format!("http://127.0.0.1:{}", narrow.port());
    assert_eq!(status_of(&c, &narrow_base, None).await.unwrap(), 200);
    assert!(status_of(&c, &keyed_base, None).await.is_err());
    assert_eq!(h.supervisor.status().await.unwrap().pid, pid);
    // the status route reports the new address
    let v: Value = c.get(format!("{narrow_base}/plinth/v1/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["listen"], narrow.to_string(), "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_rebind_changes_nothing_and_the_same_address_only_swaps_the_settings() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let c = client();
    let narrow = h.gateway.addr();

    // refused: a port someone else holds. The gateway stays where it was, with its old settings.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let r = h.gateway.rebind(taken.local_addr().unwrap(), SecurityConfig::default()).await;
    assert!(matches!(r, Err(Error::Gateway(_))), "{r:?}");
    assert_eq!(h.gateway.addr(), narrow);
    assert_eq!(status_of(&c, &base, None).await.unwrap(), 200);
    // refused: a wide address without a key, a key-less remote mode, an address that is not this PC's
    for (addr, sec) in [("0.0.0.0:0", SecurityConfig::default()), ("127.0.0.1:0", SecurityConfig { remote: true, ..Default::default() }), ("203.0.113.9:0", SecurityConfig::remote_with_key(KEY))] {
        assert!(matches!(h.gateway.rebind(rebind_probe(addr), sec).await, Err(Error::Gateway(_))), "{addr}");
    }
    assert!(!h.gateway.remote_enabled());
    assert_eq!(h.gateway.addr(), narrow);
    assert_eq!(status_of(&c, &base, None).await.unwrap(), 200);
    // the same address again only swaps the settings
    let same = h.gateway.rebind(narrow, SecurityConfig::remote_with_key(KEY)).await.unwrap();
    assert_eq!(same, narrow);
    assert_eq!(status_of(&c, &base, None).await.unwrap(), 401);
    assert_eq!(status_of(&c, &base, Some(KEY)).await.unwrap(), 200);
}

/// On Windows two listeners cannot share one port, so a move from `127.0.0.1:P` to `0.0.0.0:P` closes the old listener
/// first and still keeps the port. Opt-in: it binds all adapters (see `wide_bind`).
#[tokio::test(flavor = "multi_thread")]
async fn a_rebind_that_only_widens_the_address_keeps_the_port() {
    let Some(()) = wide_bind() else { return };
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    run(&h, FakeAdapter::new(&h.library, "alpha")).await;
    let c = client();
    let port = h.gateway.addr().port();
    let wide = h.gateway.rebind(rebind_probe(&format!("0.0.0.0:{port}")), SecurityConfig::remote_with_key(KEY)).await.unwrap();
    assert_eq!((wide.port(), wide.ip().is_unspecified()), (port, true));
    assert_eq!(status_of(&c, &base, None).await.unwrap(), 401);
    assert_eq!(status_of(&c, &base, Some(KEY)).await.unwrap(), 200);
    let narrow = h.gateway.rebind(rebind_probe(&format!("127.0.0.1:{port}")), SecurityConfig::default()).await.unwrap();
    assert_eq!((narrow.port(), narrow.ip().is_loopback()), (port, true));
    assert_eq!(status_of(&c, &base, None).await.unwrap(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn refusing_remote_turns_other_devices_away_before_the_key_is_looked_at_and_a_rebind_lifts_it() {
    let Some(()) = wide_bind() else { return };
    let gw = Gateway::start(GatewayConfig { listen: "0.0.0.0:0".parse().unwrap(), security: SecurityConfig::remote_with_key(KEY), ..Default::default() }).await.unwrap();
    let addr = gw.addr();
    let local = format!("http://127.0.0.1:{}", addr.port());
    let c = client();
    assert_eq!(models_status(&c, &local, Some(KEY)).await.unwrap(), 200);
    let lan = plinth_engines::net::lan_ipv4_addresses().into_iter().find(|a| a.recommended()).map(|a| format!("http://{}:{}", a.ip, addr.port()));
    if let Some(lan) = &lan {
        assert_eq!(models_status(&c, lan, Some(KEY)).await.unwrap(), 200, "another device with the key is let in");
    }
    gw.refuse_remote();
    assert!(gw.remote_refused() && gw.is_listening());
    if let Some(lan) = &lan {
        assert_eq!(models_status(&c, lan, Some(KEY)).await.unwrap(), 403, "the right key does not help");
        assert_eq!(models_status(&c, lan, None).await.unwrap(), 403, "and a missing key is not asked for");
    }
    assert_eq!(models_status(&c, &local, Some(KEY)).await.unwrap(), 200, "this PC is not affected");
    // a rebind to an address and keys is the new rule
    gw.rebind(addr, SecurityConfig::remote_with_key(KEY)).await.unwrap();
    assert!(!gw.remote_refused());
    if let Some(lan) = &lan {
        assert_eq!(models_status(&c, lan, Some(KEY)).await.unwrap(), 200);
    }
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_move_to_this_pc_that_cannot_bind_leaves_the_gateway_closed_and_never_returns_to_the_remote_address() {
    let Some(()) = wide_bind() else { return };
    let gw = Gateway::start(GatewayConfig { listen: "0.0.0.0:0".parse().unwrap(), security: SecurityConfig::remote_with_key(KEY), ..Default::default() }).await.unwrap();
    let port = gw.addr().port();
    let local = format!("http://127.0.0.1:{port}");
    let c = client();
    assert_eq!(models_status(&c, &local, Some(KEY)).await.unwrap(), 200);

    // the narrow address cannot be bound (simulated); the wide one could be bound again, and must not be
    gw.fail_binding_for_tests(Some(rebind_probe(&format!("127.0.0.1:{port}"))));
    let r = gw.rebind(rebind_probe(&format!("127.0.0.1:{port}")), SecurityConfig::default()).await;
    assert!(matches!(r, Err(Error::Gateway(_))), "{r:?}");
    assert!(!gw.is_listening() && gw.remote_refused(), "the gateway is closed");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(models_status(&c, &local, Some(KEY)).await.is_err(), "nothing listens on this PC's address");
    if let Some(a) = plinth_engines::net::lan_ipv4_addresses().into_iter().find(|a| a.recommended()) {
        assert!(models_status(&c, &format!("http://{}:{port}", a.ip), Some(KEY)).await.is_err(), "nothing listens on the old remote address");
    }

    // once the narrow address can be bound, the same call opens it again
    gw.fail_binding_for_tests(None);
    gw.rebind(rebind_probe(&format!("127.0.0.1:{port}")), SecurityConfig::default()).await.unwrap();
    assert!(gw.is_listening() && !gw.remote_refused());
    assert_eq!(models_status(&c, &local, None).await.unwrap(), 200);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_in_flight_finishes_after_the_gateway_moved() {
    let t = tempfile::tempdir().unwrap();
    let (h, base) = host(t.path(), "127.0.0.1:0", SecurityConfig::default()).await;
    let mut a = FakeAdapter::new(&h.library, "alpha");
    a.slow_ms = 1500;
    run(&h, a).await;
    let c = client();
    let slow = {
        let (c, base) = (c.clone(), base.clone());
        tokio::spawn(async move { status_of(&c, &base, None).await })
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    let new = h.gateway.rebind(rebind_probe("127.0.0.1:0"), SecurityConfig::default()).await.unwrap();
    assert_ne!(new.port(), base.rsplit(':').next().unwrap().parse::<u16>().unwrap());
    // the answer that was on its way still arrives
    assert_eq!(slow.await.unwrap().unwrap(), 200);
    assert_eq!(status_of(&c, &format!("http://127.0.0.1:{}", new.port()), None).await.unwrap(), 200);
}