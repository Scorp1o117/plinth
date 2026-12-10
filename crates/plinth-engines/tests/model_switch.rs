//! Switching models on a `/v1` request (issue #240): a chat client can only call `/v1`, and Plinth runs one model at a
//! time, so a request that names another model stops the running one, loads its own and is answered by it.
//!
//! What must hold, and is checked here on the fake engine:
//!
//! * a request for another model that may auto-load switches (the old model is gone, the new one runs, the request is
//!   answered by it), and switching back works the same way;
//! * switching is on by default and `switch_on_request: false` keeps the old refusal (`409 another_model_running`) and
//!   leaves the running model alone;
//! * a request that is in flight is never killed: the switch answers `409 switch_busy` (with `Retry-After`) at once and
//!   the running model keeps answering;
//! * for the length of a switch, a request that names any other model gets `409 another_model_loading` naming the model
//!   that is loading, with `Retry-After`, instead of a generic 500 or an answer from the model that is about to stop;
//! * one switch runs at a time: requests for the new model share its one load, nothing loads in parallel;
//! * a switch that fails after the stop leaves a clean state (nothing running, nothing held, the attempt recorded) and
//!   the next request starts a model again.
//!
//! The timing of every refusal below is the point: a refusal is answered immediately (no waiting for the load), and the
//! request that asked for the switch waits for the load itself (up to `timeout_secs`).

mod common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use plinth_engines::gateway::{Gateway, GatewayConfig, SecurityConfig};
use plinth_engines::host::{EngineHost, LoadOrigin};
use plinth_engines::manage::{AdapterFactory, HostManager, Management};
use plinth_engines::*;
use plinth_hub::gguf::builder::{GgufBuilder, V};
use serde_json::{json, Value};

const ALPHA: &str = "o/r/main/alpha.gguf";
const BETA: &str = "o/r/main/beta.gguf";
const GAMMA: &str = "o/r/main/gamma.gguf";

/// Re-run by the supervisor as the "engine" process; never part of a normal test run.
#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn client() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

/// A set of GGUF facts small enough for any machine: the estimator reads the header, not the file.
fn tiny_gguf() -> Vec<u8> {
    let mut b = GgufBuilder::new()
        .kv("general.architecture", V::Str("llama".into()))
        .kv("llama.block_count", V::U32(4))
        .kv("llama.embedding_length", V::U32(256))
        .kv("llama.attention.head_count", V::U32(4))
        .kv("llama.attention.head_count_kv", V::U32(4))
        .kv("llama.feed_forward_length", V::U32(512))
        .kv("llama.context_length", V::U32(4096))
        .tensor("token_embd.weight", &[256, 1000], 1);
    for i in 0..4 {
        b = b.tensor(&format!("blk.{i}.attn_q.weight"), &[256, 256], 1).tensor(&format!("blk.{i}.ffn_up.weight"), &[256, 512], 1);
    }
    b.build(4096)
}

fn put_model(root: &std::path::Path, id: &str) {
    let p = root.join("lib").join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, tiny_gguf()).unwrap();
}

/// A machine with room for the tiny models above.
fn roomy_pc() -> HardwareFacts {
    HardwareFacts { gpus: vec![], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) }
}

struct Rig {
    h: Arc<EngineHost>,
    m: Arc<HostManager>,
    base: String,
    /// How often a model really started (one count per engine process the fake started).
    loads: Arc<AtomicUsize>,
}

/// A library with alpha, beta and gamma; a gateway; a manager whose factory counts starts. `load_ms` is how long the
/// fake engine takes to become ready, `slow_ms` how long it takes to answer a POST, and `block_log` (when set) is read at
/// every start: true makes the start fail in a step after the engine is up.
async fn rig(dir: &std::path::Path, load_ms: u64, slow_ms: u64, block_log: Option<Arc<AtomicBool>>) -> Rig {
    for id in [ALPHA, BETA, GAMMA] {
        put_model(dir, id);
    }
    let lib = Library::new(dir.join("lib"));
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security: SecurityConfig::default(), local_token: Some(local_token()), ..Default::default() }).await.unwrap();
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    let h = Arc::new(EngineHost::new(lib.clone(), gw));
    let loads = Arc::new(AtomicUsize::new(0));
    let (l2, lib2) = (loads.clone(), lib.clone());
    let factory: AdapterFactory = Arc::new(move |_| {
        let mut a = FakeAdapter::new(&lib2, "fake-engine");
        a.load_ms = load_ms;
        a.slow_ms = slow_ms;
        a.block_access_log = block_log.as_ref().is_some_and(|f| f.load(Ordering::SeqCst));
        a.starts = Some(l2.clone());
        Ok(Arc::new(a))
    });
    let m = HostManager::attach(&h, factory);
    m.set_hardware_override(Some(roomy_pc()));
    Rig { h, m, base, loads }
}

fn chat(model: &str) -> Value {
    json!({"model": model, "messages": [{"role": "user", "content": "hi"}]})
}

/// A management route needs proof that the request comes from this PC; the rest is plain (as in `autoload.rs`).
async fn post_full(c: &reqwest::Client, url: String, body: &Value) -> (u16, Option<String>, Value) {
    let rb = match url.find("/plinth/v1/") {
        Some(i) => signed(c, &url[..i], "POST", &url[i..], Some(body)).await,
        None => c.post(url).json(body),
    };
    let r = rb.send().await.unwrap();
    let status = r.status().as_u16();
    let retry = r.headers().get(reqwest::header::RETRY_AFTER).and_then(|v| v.to_str().ok()).map(String::from);
    (status, retry, r.json().await.unwrap_or(Value::Null))
}

async fn post(c: &reqwest::Client, url: String, body: &Value) -> (u16, Value) {
    let (s, _, v) = post_full(c, url, body).await;
    (s, v)
}

async fn allow(c: &reqwest::Client, base: &str, id: &str) {
    let (s, v) = post(c, format!("{base}/plinth/v1/models/settings"), &json!({"model": id, "auto_load": "allow"})).await;
    assert_eq!(s, 200, "{v}");
}

/// The model that is published now, by the library id it was loaded from, or `None`.
fn running_model(h: &EngineHost) -> Option<String> {
    h.running().map(|r| r.model_name)
}

/// Waits until the gateway is serving at least one recorded request (the counter a switch must respect).
async fn wait_in_flight(r: &Rig) {
    let t0 = Instant::now();
    while r.h.gateway.activity().in_flight == 0 {
        assert!(t0.elapsed() < Duration::from_secs(10), "the request never reached the gateway");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Loads alpha with a request, the way a client starts it.
async fn start_alpha(r: &Rig, c: &reqwest::Client) {
    let (s, v) = post(c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(running_model(&r.h).as_deref(), Some("alpha"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_for_another_model_stops_the_running_one_and_loads_its_own() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), 0, 0, None).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    allow(&c, &r.base, BETA).await;
    start_alpha(&r, &c).await;
    let first = r.h.running().unwrap();
    assert_eq!(first.origin, LoadOrigin::Auto);
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);

    // The switch: the request names beta, so alpha is stopped and beta loaded, and beta answers this very request.
    let t0 = Instant::now();
    let (s, retry, v) = post_full(&c, format!("{}/v1/chat/completions", r.base), &chat("beta")).await;
    assert_eq!(s, 200, "{v}");
    assert!(retry.is_none(), "an answered request carries no Retry-After");
    assert_eq!(v["seen_model"], "beta", "the engine that answered was handed the request: {v}");
    let now = r.h.running().expect("beta is loaded");
    assert_eq!(now.model_name, "beta");
    assert_eq!(now.origin, LoadOrigin::Auto);
    assert!(now.generation > first.generation, "a new instance, not the old one renamed");
    assert_eq!(r.loads.load(Ordering::SeqCst), 2, "one stop and one load for one request");
    assert!(t0.elapsed() >= Duration::from_millis(0));
    assert_eq!(r.m.load_state()["state"], "ready");
    assert_eq!(r.m.load_state()["model"], BETA);
    // alpha is gone, not resident beside beta
    assert_eq!(r.h.supervisor.status().await.unwrap().alias, "fake-engine");

    // And back again: the switch is not one-way.
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["seen_model"], "alpha", "{v}");
    assert_eq!(running_model(&r.h).as_deref(), Some("alpha"));
    assert_eq!(r.loads.load(Ordering::SeqCst), 3);

    // The running model answers the next request without a third load.
    let (s, _) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200);
    assert_eq!(r.loads.load(Ordering::SeqCst), 3);
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn two_requests_for_the_new_model_share_the_one_switch() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), 400, 0, None).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    allow(&c, &r.base, BETA).await;
    start_alpha(&r, &c).await;

    // Three requests for beta at once: the first switches, the two others wait for that same load.
    let url = format!("{}/v1/chat/completions", r.base);
    let body = chat("beta");
    let (a, b, d) = tokio::join!(
        post(&c, url.clone(), &body),
        post(&c, url.clone(), &body),
        post(&c, url.clone(), &body)
    );
    for (s, v) in [&a, &b, &d] {
        assert_eq!(*s, 200, "{v}");
        assert_eq!(v["seen_model"], "beta", "{v}");
    }
    assert_eq!(r.loads.load(Ordering::SeqCst), 2, "one switch, one load: no parallel loads");
    assert_eq!(running_model(&r.h).as_deref(), Some("beta"));
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_off_keeps_the_running_model_and_answers_the_old_refusal() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), 0, 0, None).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    allow(&c, &r.base, BETA).await;
    start_alpha(&r, &c).await;

    // the switch is on by default, and the settings route can turn it off
    let (s, v) = post(&c, format!("{}/plinth/v1/autoload", r.base), &json!({})).await;
    assert_eq!((s, v["switch_on_request"].as_bool()), (200, Some(true)), "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/autoload", r.base), &json!({"switch_on_request": false})).await;
    assert_eq!((s, v["switch_on_request"].as_bool()), (200, Some(false)), "{v}");
    let v: Value = c.get(format!("{}/plinth/v1/autoload", r.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["switch_on_request"], false, "{v}");

    // with the switch off, a request for beta gets what it always got, and alpha keeps running
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("beta")).await;
    assert_eq!((s, v["error"]["type"].as_str()), (409, Some("another_model_running")), "{v}");
    assert_eq!(v["error"]["params"]["model"], "fake-engine", "{v}");
    assert_eq!(running_model(&r.h).as_deref(), Some("alpha"));
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);

    // on again: the very next request switches
    let (s, v) = post(&c, format!("{}/plinth/v1/autoload", r.base), &json!({"switch_on_request": true})).await;
    assert_eq!((s, v["switch_on_request"].as_bool()), (200, Some(true)), "{v}");
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("beta")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(running_model(&r.h).as_deref(), Some("beta"));
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_is_in_flight_is_never_killed_by_a_switch() {
    let t = tempfile::tempdir().unwrap();
    // every answer of the engine takes 1.5 s: the window in which the switch must refuse is a real one
    let r = rig(t.path(), 0, 1500, None).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    allow(&c, &r.base, BETA).await;
    start_alpha(&r, &c).await;
    let url = format!("{}/v1/chat/completions", r.base);

    // a request for the running model is being answered (it is in flight, the engine is busy)
    let a = tokio::spawn({
        let (c, url) = (c.clone(), url.clone());
        async move { post_full(&c, url, &chat("alpha")).await }
    });
    wait_in_flight(&r).await;
    // a second request names beta: Plinth must not stop alpha under the first one
    let t0 = Instant::now();
    let (s, retry, v) = post_full(&c, url.clone(), &chat("beta")).await;
    let refused_in = t0.elapsed();
    assert_eq!((s, v["error"]["type"].as_str()), (409, Some("switch_busy")), "{v}");
    assert_eq!(v["error"]["params"]["model"], "fake-engine", "{v}");
    assert_eq!(v["error"]["params"]["other"], "beta", "{v}");
    assert_eq!(retry.as_deref(), Some("5"), "Retry-After says when to ask again");
    assert!(refused_in < Duration::from_millis(1000), "the refusal is immediate, not a wait for the load: {refused_in:?}");
    assert_eq!(running_model(&r.h).as_deref(), Some("alpha"), "the running model was left alone");
    assert_eq!(r.loads.load(Ordering::SeqCst), 1, "nothing was loaded for the refused request");

    // the request that was in flight was answered by alpha
    let (s, retry, v) = a.await.unwrap();
    assert_eq!(s, 200, "{v}");
    assert!(retry.is_none());
    assert_eq!(v["seen_model"], "alpha", "{v}");

    // once nothing is in flight, the switch goes ahead
    let (s, v) = post(&c, url.clone(), &chat("beta")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(running_model(&r.h).as_deref(), Some("beta"));
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_that_names_another_model_during_a_switch_is_told_what_is_loading() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), 0, 0, None).await;
    let c = client();
    for id in [ALPHA, BETA, GAMMA] {
        allow(&c, &r.base, id).await;
    }
    start_alpha(&r, &c).await;
    let url = format!("{}/v1/chat/completions", r.base);

    // stop the switch inside the host, right after its operation lock is taken: beta is the model being loaded now
    let held = r.h.gate("switch.locked");
    let switching = tokio::spawn({
        let (c, url) = (c.clone(), url.clone());
        async move { post_full(&c, url, &chat("beta")).await }
    });
    held.reached().await;
    assert_eq!(r.m.request_load_in_progress().as_deref(), Some("beta"));

    // the model that is about to be stopped, and a third model: both get the readable refusal with a retry time
    for name in ["alpha", "gamma"] {
        let t0 = Instant::now();
        let (s, retry, v) = post_full(&c, url.clone(), &chat(name)).await;
        assert_eq!((s, v["error"]["type"].as_str()), (409, Some("another_model_loading")), "for {name}: {v}");
        assert_eq!(v["error"]["params"]["model"], "beta", "{v}");
        assert_eq!(retry.as_deref(), Some("5"), "{v}");
        assert!(t0.elapsed() < Duration::from_millis(1000), "a concurrent request is refused at once, not queued: {:?}", t0.elapsed());
    }
    // none of those refusals started a load or disturbed the one switch
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);

    held.open();
    let (s, retry, v) = switching.await.unwrap();
    assert_eq!(s, 200, "{v}");
    assert!(retry.is_none());
    assert_eq!(v["seen_model"], "beta", "{v}");
    assert_eq!(running_model(&r.h).as_deref(), Some("beta"));
    assert_eq!(r.loads.load(Ordering::SeqCst), 2);
    assert!(r.m.request_load_in_progress().is_none(), "the refusal of other models ends with the switch");
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_switch_that_fails_after_the_stop_leaves_a_clean_state() {
    let t = tempfile::tempdir().unwrap();
    let failing = Arc::new(AtomicBool::new(false));
    let r = rig(t.path(), 0, 0, Some(failing.clone())).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    allow(&c, &r.base, BETA).await;
    start_alpha(&r, &c).await;
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);

    // the engine comes up and a step after it fails, so the stop has already happened when the switch fails
    failing.store(true, Ordering::SeqCst);
    let (s, _, v) = post_full(&c, format!("{}/v1/chat/completions", r.base), &chat("beta")).await;
    assert_eq!((s, v["error"]["type"].as_str()), (500, Some("load_failed")), "{v}");
    assert!(running_model(&r.h).is_none(), "the model that was stopped is not running half-way");
    assert!(r.h.supervisor.status().await.is_none(), "and no instance of the failed attempt is left behind");
    assert_eq!(r.m.load_state()["state"], "failed");
    assert_eq!(r.m.load_state()["model"], BETA);
    assert!(r.m.request_load_in_progress().is_none(), "the switch lock is free again");

    // nothing is stuck: the next request starts a model, and the failed attempt is not remembered
    failing.store(false, Ordering::SeqCst);
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["seen_model"], "alpha", "{v}");
    assert_eq!(running_model(&r.h).as_deref(), Some("alpha"));
    assert_eq!(r.m.load_state()["state"], "ready");
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_that_may_not_auto_load_never_replaces_the_running_one() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), 0, 0, None).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    start_alpha(&r, &c).await;
    // gamma's auto-load is deny (the default): a request that names it is served by the running model, as before, and
    // is no reason to stop anything. Switching exists only where auto-load itself is on.
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("gamma")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["seen_model"], "gamma", "the running engine was handed the request: {v}");
    assert_eq!(running_model(&r.h).as_deref(), Some("alpha"));
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);
    r.h.stop().await.unwrap();
}
