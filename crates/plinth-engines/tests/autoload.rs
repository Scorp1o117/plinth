//! Auto-load, model settings and the speed test, end to end on the fake engine: a request names a model that is not
//! running, the gateway checks the resources, starts it and answers. See `plinth_engines::autoload`.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use plinth_engines::adapter::NoProgress;
use plinth_engines::gateway::{Gateway, GatewayConfig, SecurityConfig};
use plinth_engines::host::{EngineHost, LoadOrigin};
use plinth_engines::manage::{AdapterFactory, HostManager};
use plinth_engines::supervisor::StartOptions;
use plinth_engines::*;
use plinth_hub::gguf::builder::{GgufBuilder, V};
use serde_json::{json, Value};

const KEY: &str = "test-access-key-0123456789abcdef";
const ALPHA: &str = "o/r/main/alpha.gguf";
const BETA: &str = "o/r/main/beta.gguf";

/// Re-run by the supervisor as the "engine" process; never part of a normal test run.
#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn fast() -> StartOptions {
    StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) }
}

fn client() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

/// A small llama-shaped GGUF header: enough for the estimator.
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

/// A GGUF header declaring a model far too large for the rig's PC: the same file name, a larger model.
fn big_gguf() -> Vec<u8> {
    let mut b = GgufBuilder::new()
        .kv("general.architecture", V::Str("llama".into()))
        .kv("llama.block_count", V::U32(64))
        .kv("llama.embedding_length", V::U32(8192))
        .kv("llama.attention.head_count", V::U32(64))
        .kv("llama.attention.head_count_kv", V::U32(8))
        .kv("llama.feed_forward_length", V::U32(28672))
        .kv("llama.context_length", V::U32(32768))
        .tensor("token_embd.weight", &[8192, 128256], 1);
    for i in 0..64 {
        b = b
            .tensor(&format!("blk.{i}.attn_q.weight"), &[8192, 8192], 1)
            .tensor(&format!("blk.{i}.ffn_up.weight"), &[8192, 28672], 1);
    }
    b.build(1 << 20)
}

fn put_file(root: &std::path::Path, id: &str, bytes: &[u8]) {
    let p = root.join("lib").join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, bytes).unwrap();
}

fn put_model(root: &std::path::Path, id: &str) {
    put_file(root, id, &tiny_gguf());
}

/// A GGUF file with a real header and `len` bytes of (unwritten, sparse) tail: the estimate reads the header and the length only,
/// which is how a draft model of several gigabytes is made in a test without writing one.
fn put_sparse_model(root: &std::path::Path, id: &str, len: u64) {
    use std::io::Write;
    let p = root.join("lib").join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut f = std::fs::File::create(&p).unwrap();
    f.write_all(&tiny_gguf()).unwrap();
    f.set_len(len).unwrap();
}

/// Saves a launch profile that names `draft` as its draft model and makes it the model's default, so an auto-load uses it.
async fn draft_profile(c: &reqwest::Client, base: &str, name: &str, draft: &str) {
    let (s, v) = post(c, format!("{base}/plinth/v1/models/profiles"), &json!({"model": ALPHA, "profile": {"name": name, "draft_model": draft}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(c, format!("{base}/plinth/v1/models/settings"), &json!({"model": ALPHA, "auto_load": "allow", "default_profile": name})).await;
    assert_eq!(s, 200, "{v}");
}

fn roomy_pc() -> HardwareFacts {
    HardwareFacts { gpus: vec![], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) }
}

struct Rig {
    h: Arc<EngineHost>,
    m: Arc<HostManager>,
    base: String,
    loads: Arc<AtomicUsize>,
}

/// A library with the models alpha and beta, a gateway and a manager whose factory counts how often a model is
/// loaded and gives every load a fake engine that takes `load_ms` to become ready.
async fn rig(dir: &std::path::Path, listen: &str, security: SecurityConfig, load_ms: u64) -> Rig {
    rig_as(dir, listen, security, load_ms, None).await
}

/// [`rig`] whose fake engine presents itself as `engine` (to meet that engine's own rules).
async fn rig_as(dir: &std::path::Path, listen: &str, security: SecurityConfig, load_ms: u64, engine: Option<EngineId>) -> Rig {
    rig_with(dir, listen, security, load_ms, engine, plinth_engines::Backend::Cpu).await
}

/// [`rig_as`] whose fake engine reports `backend` as the build it plans to run.
async fn rig_with(dir: &std::path::Path, listen: &str, security: SecurityConfig, load_ms: u64, engine: Option<EngineId>, backend: plinth_engines::Backend) -> Rig {
    rig_full(dir, listen, security, load_ms, engine, backend, None).await
}

/// [`rig_with`] whose fake build lists `devices` the way `llama-server --list-devices` does.
async fn rig_full(dir: &std::path::Path, listen: &str, security: SecurityConfig, load_ms: u64, engine: Option<EngineId>, backend: plinth_engines::Backend, devices: Option<Vec<plinth_engines::devices::BackendDevice>>) -> Rig {
    put_model(dir, ALPHA);
    put_model(dir, BETA);
    let lib = Library::new(dir.join("lib"));
    let gw = Gateway::start(GatewayConfig { listen: listen.parse().unwrap(), security, local_token: Some(local_token()), ..Default::default() }).await.unwrap();
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    let h = Arc::new(EngineHost::new(lib.clone(), gw));
    let loads = Arc::new(AtomicUsize::new(0));
    let (l2, lib2) = (loads.clone(), lib.clone());
    let factory: AdapterFactory = Arc::new(move |_| {
        let mut a = FakeAdapter::new(&lib2, "fake-engine");
        a.load_ms = load_ms;
        a.engine = engine;
        a.backend = backend;
        a.devices = devices.clone();
        // the counter is how often a model really starts: the recommendation asks the factory for adapters without starting anything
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

async fn post(c: &reqwest::Client, url: String, body: &Value) -> (u16, Value) {
    // what changes something on the management API carries a proof; the rest is plain
    let rb = match url.find("/plinth/v1/") {
        Some(i) => signed(c, &url[..i], "POST", &url[i..], Some(body)).await,
        None => c.post(url).json(body),
    };
    let r = rb.send().await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
}

async fn allow(c: &reqwest::Client, base: &str, id: &str) {
    let (s, v) = post(c, format!("{base}/plinth/v1/models/settings"), &json!({"model": id, "auto_load": "allow"})).await;
    assert_eq!(s, 200, "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_for_an_allowed_model_starts_it_and_is_answered() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    assert!(r.h.running().is_none());
    allow(&c, &r.base, ALPHA).await;

    // GET /v1/models lists the model that may load, not loaded yet
    let v: Value = c.get(format!("{}/v1/models", r.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["data"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!((v["data"][0]["id"].as_str(), v["data"][0]["loaded"].as_bool()), (Some("alpha"), Some(false)), "{v}");
    assert!(r.h.running().is_none(), "listing must not load anything");

    // the model is named by its file name
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["choices"][0]["message"]["content"], "Hello from fake-engine");
    let run = r.h.running().expect("loaded");
    assert_eq!(run.origin, LoadOrigin::Auto);
    assert_eq!(run.model_name, "alpha");
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);

    // a second request finds it running; the listing now says loaded
    let (s, _) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200);
    assert_eq!(r.loads.load(Ordering::SeqCst), 1, "no second load");
    let v: Value = c.get(format!("{}/v1/models", r.base)).send().await.unwrap().json().await.unwrap();
    let flags: Vec<(String, bool)> = v["data"].as_array().unwrap().iter().map(|m| (m["id"].as_str().unwrap().to_string(), m["loaded"].as_bool().unwrap())).collect();
    assert!(flags.iter().any(|(_, l)| *l), "{v}");
    // the record has the model that answered
    let recs = r.h.metrics.recent_requests(10);
    assert_eq!(recs.last().unwrap().model.as_deref(), Some("fake-engine"));
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn autoload_refuses_a_model_replaced_between_its_estimate_and_the_host_lock() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let model_path = t.path().join("lib").join("models").join(ALPHA.replace('/', std::path::MAIN_SEPARATOR_STR));
    let gate = r.h.gate("autoload.estimated");
    let url = format!("{}/v1/chat/completions", r.base);
    let body = chat("alpha");
    let request = tokio::spawn(async move { c.post(url).json(&body).send().await.unwrap().json::<Value>().await.unwrap() });
    gate.reached().await;
    // a same-name download replaced the model after the estimate and before the Host's locks: a bigger file with a new identity
    let replacement = model_path.with_extension("gguf.new");
    std::fs::write(&replacement, big_gguf()).unwrap();
    std::fs::rename(&replacement, &model_path).unwrap();
    gate.open();
    let v = request.await.unwrap();
    assert_eq!(v["error"]["type"], "plan_input_changed", "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0, "the replaced file was started on the estimate of the old one");
    assert!(r.h.running().is_none());
    assert!(r.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn autoload_refuses_a_projector_that_appeared_after_its_estimate() {
    let t = tempfile::tempdir().unwrap();
    // llama.cpp is the engine that reads a projector, so the fake presents itself as it: the estimate pairs and counts the file
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp)).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let model_path = t.path().join("lib").join("models").join(ALPHA.replace('/', std::path::MAIN_SEPARATOR_STR));
    let gate = r.h.gate("autoload.estimated");
    let url = format!("{}/v1/chat/completions", r.base);
    let body = chat("alpha");
    let request = tokio::spawn(async move { c.post(url).json(&body).send().await.unwrap().json::<Value>().await.unwrap() });
    gate.reached().await;
    // a projector arrived next to the model after the estimate: the launch decided there was none, and starting now would either
    // ignore a file the user put there or use one nobody estimated - it is refused, and loading again resolves it
    std::fs::write(model_path.with_file_name("mmproj-alpha.gguf"), tiny_gguf()).unwrap();
    gate.open();
    let v = request.await.unwrap();
    assert_eq!(v["error"]["type"], "plan_input_changed", "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0, "the model was started on a configuration nobody estimated");
    assert!(r.h.running().is_none());
    assert!(r.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn autoload_refuses_a_projector_replaced_after_its_estimate() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp)).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let model_path = t.path().join("lib").join("models").join(ALPHA.replace('/', std::path::MAIN_SEPARATOR_STR));
    let mmproj = model_path.with_file_name("mmproj-alpha.gguf");
    std::fs::write(&mmproj, tiny_gguf()).unwrap();
    let gate = r.h.gate("autoload.estimated");
    let url = format!("{}/v1/chat/completions", r.base);
    let body = chat("alpha");
    let request = tokio::spawn(async move { c.post(url).json(&body).send().await.unwrap().json::<Value>().await.unwrap() });
    gate.reached().await;
    // a same-name download replaced the projector with a larger one: the estimate counted the old file, the launch would read the new
    let replacement = model_path.with_file_name("mmproj-alpha.new.gguf");
    std::fs::write(&replacement, big_gguf()).unwrap();
    std::fs::rename(&replacement, &mmproj).unwrap();
    gate.open();
    let v = request.await.unwrap();
    assert_eq!(v["error"]["type"], "plan_input_changed", "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0, "the new projector was started on the estimate of the old one");
    assert!(r.h.running().is_none());
    assert!(r.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn autoload_refuses_a_draft_model_replaced_after_its_estimate() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp)).await;
    let c = client();
    // the saved profile names a draft model (speculative decoding): a file of the launch like any other
    put_model(t.path(), "o/shared/main/draft.gguf");
    let draft = t.path().join("lib").join("models").join("o").join("shared").join("main").join("draft.gguf");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": ALPHA, "profile": {"name": "Draft", "draft_model": "o/shared/main/draft.gguf"}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "auto_load": "allow", "default_profile": "Draft"})).await;
    assert_eq!(s, 200, "{v}");
    let gate = r.h.gate("autoload.estimated");
    let url = format!("{}/v1/chat/completions", r.base);
    let body = chat("alpha");
    let request = tokio::spawn(async move { c.post(url).json(&body).send().await.unwrap().json::<Value>().await.unwrap() });
    gate.reached().await;
    // the draft model was replaced under the same name: the estimate sized the old one, the launch would decode with the new
    let replacement = draft.with_extension("gguf.new");
    std::fs::write(&replacement, big_gguf()).unwrap();
    std::fs::rename(&replacement, &draft).unwrap();
    gate.open();
    let v = request.await.unwrap();
    assert_eq!(v["error"]["type"], "plan_input_changed", "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0, "the new draft model was started on the estimate of the old one");
    assert!(r.h.running().is_none());
    assert!(r.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_split_draft_model_is_estimated_as_all_of_its_parts_and_the_estimate_never_stops_the_start() {
    let t = tempfile::tempdir().unwrap();
    // a CUDA build and one probed card, so the draft's weights have to fit the card's free memory
    let r = rig_full(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp), plinth_engines::Backend::Cuda12, Some(vec![device("CUDA0", "Test GPU")])).await;
    let c = client();
    // a two-part draft model, 2 GiB per part: the first part alone would fit the 3000 MiB of free video memory, all the parts the
    // engine's loader opens do not - the estimate must count the second one too
    put_sparse_model(t.path(), "o/shared/main/draft-00001-of-00002.gguf", 2 << 30);
    put_sparse_model(t.path(), "o/shared/main/draft-00002-of-00002.gguf", 2 << 30);
    // the same size as a single file, for the control
    put_sparse_model(t.path(), "o/shared/main/draft-single.gguf", 2 << 30);
    r.m.set_hardware_override(Some(gpu_pc(Some(3000))));
    draft_profile(&c, &r.base, "Split", "o/shared/main/draft-00001-of-00002.gguf").await;
    // the estimate counts every part the engine's loader opens: it says the start does not fit the 3000 MiB that are free
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": ALPHA, "profile": "Split", "engine": "llama_cpp"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((v["report"]["fits"].as_bool(), v["report"]["code"].as_str()), (Some(false), Some("not_enough_vram")), "{v}");
    // and it is a diagnostic: the request still reaches the engine, which answers (owner's rule: an estimate is shown, it is
    // not a gate)
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "the estimate does not stop a start: {v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 1, "the split draft was started on the estimate of its first part");
    r.h.stop().await.unwrap();

    // one part of that size alone: the estimate says it fits, and it starts
    draft_profile(&c, &r.base, "Single", "o/shared/main/draft-single.gguf").await;
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": ALPHA, "profile": "Single", "engine": "llama_cpp"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["report"]["fits"], true, "{v}");
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 2);
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn autoload_refuses_a_split_draft_whose_second_part_was_replaced() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp)).await;
    let c = client();
    put_model(t.path(), "o/shared/main/draft-00001-of-00002.gguf");
    put_model(t.path(), "o/shared/main/draft-00002-of-00002.gguf");
    let second = t.path().join("lib").join("models").join("o").join("shared").join("main").join("draft-00002-of-00002.gguf");
    draft_profile(&c, &r.base, "Split", "o/shared/main/draft-00001-of-00002.gguf").await;
    let gate = r.h.gate("autoload.estimated");
    let url = format!("{}/v1/chat/completions", r.base);
    let body = chat("alpha");
    let request = tokio::spawn(async move { c.post(url).json(&body).send().await.unwrap().json::<Value>().await.unwrap() });
    gate.reached().await;
    // the second part was replaced under the same name: the estimate sized the old one, the launch would load the new
    let replacement = second.with_extension("gguf.new");
    std::fs::write(&replacement, big_gguf()).unwrap();
    std::fs::rename(&replacement, &second).unwrap();
    gate.open();
    let v = request.await.unwrap();
    assert_eq!(v["error"]["type"], "plan_input_changed", "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0, "the replaced part was loaded on the estimate of the old one");
    assert!(r.h.running().is_none());
    assert!(r.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_model_keeps_every_part_of_its_draft_model_locked() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp)).await;
    let c = client();
    put_model(t.path(), "o/shared/main/draft-00001-of-00002.gguf");
    put_model(t.path(), "o/shared/main/draft-00002-of-00002.gguf");
    let second = t.path().join("lib").join("models").join("o").join("shared").join("main").join("draft-00002-of-00002.gguf");
    draft_profile(&c, &r.base, "Split", "o/shared/main/draft-00001-of-00002.gguf").await;
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert!(r.h.running().is_some());
    // every part is held with the start's shared locks, not only the one the launch names with -md
    assert!(
        plinth_engines::mtp::maintenance_lock(&second).is_err(),
        "a maintenance lock was taken on a draft part a running engine holds"
    );
    r.h.stop().await.unwrap();
    assert!(plinth_engines::mtp::maintenance_lock(&second).is_ok(), "the draft part stayed locked after the engine exited");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_split_draft_with_a_missing_part_is_refused_before_it_is_estimated() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp)).await;
    let c = client();
    // only the first part: its name says there are two, and the engine's loader would fail after the estimate had passed
    put_model(t.path(), "o/shared/main/draft-00001-of-00002.gguf");
    draft_profile(&c, &r.base, "Split", "o/shared/main/draft-00001-of-00002.gguf").await;
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!((s, v["error"]["type"].as_str()), (422, Some("model_unreadable")), "{v}");
    let message = v["error"]["message"].as_str().unwrap_or_default();
    assert!(message.contains("draft model"), "the message names the draft model: {v}");
    assert!(message.contains("cannot be found"), "the message names the missing part: {v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0);
    assert!(r.h.running().is_none() && r.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_draft_that_is_gone_blocks_only_the_engine_that_reads_drafts() {
    // A saved profile may name a draft model for llama.cpp. When that file is removed the config stays valid, and an engine that
    // never reads a draft starts from it; on llama.cpp the same profile keeps the 404 the draft always had.
    let native = tempfile::tempdir().unwrap();
    let r = rig_as(native.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::Strata)).await;
    let c = client();
    // a profile saved the way a draft usually is - for llama.cpp - and then asked for with an explicit native engine: the request's
    // engine wins and the draft that is gone is never looked up
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": ALPHA, "profile": {"name": "Llama draft", "engine": "llama_cpp", "draft_model": "o/shared/main/gone.gguf"}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": ALPHA, "profile": "Llama draft", "engine": "strata"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((v["report"]["engine"].as_str(), v["report"]["fits"].as_bool()), (Some("strata"), Some(true)), "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/load", r.base), &json!({"model": ALPHA, "profile": "Llama draft", "engine": "strata", "wait": true})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(r.h.running().map(|x| x.engine), Some(EngineId::Strata), "{v}");
    r.h.stop().await.unwrap();
    // a profile whose own engine is the native one: its fit, its load and its auto-load all work without the draft
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": ALPHA, "profile": {"name": "Draft", "engine": "strata", "draft_model": "o/shared/main/gone.gguf"}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "auto_load": "allow", "default_profile": "Draft"})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": ALPHA, "profile": "Draft"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["report"]["engine"], "strata", "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/load", r.base), &json!({"model": ALPHA, "profile": "Draft", "wait": true})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(r.h.running().map(|x| x.engine), Some(EngineId::Strata), "{v}");
    r.h.stop().await.unwrap();
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(r.h.running().map(|x| x.engine), Some(EngineId::Strata));
    assert_eq!(r.loads.load(Ordering::SeqCst), 3, "two manual loads and one auto-load");
    r.h.stop().await.unwrap();

    // the same profile on the engine that reads drafts: fit, load and auto-load keep the draft's own 404
    let cuda = tempfile::tempdir().unwrap();
    let l = rig_as(cuda.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp)).await;
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", l.base), &json!({"model": ALPHA, "profile": {"name": "Draft", "engine": "llama_cpp", "draft_model": "o/shared/main/gone.gguf"}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", l.base), &json!({"model": ALPHA, "profile": "Draft", "engine": "llama_cpp"})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (404, Some("draft_not_found")), "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/load", l.base), &json!({"model": ALPHA, "profile": "Draft", "engine": "llama_cpp", "wait": true})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (404, Some("draft_not_found")), "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", l.base), &json!({"model": ALPHA, "auto_load": "allow", "default_profile": "Draft"})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/v1/chat/completions", l.base), &chat("alpha")).await;
    assert_eq!((s, v["error"]["type"].as_str()), (404, Some("draft_not_found")), "{v}");
    assert_eq!(l.loads.load(Ordering::SeqCst), 0);
    assert!(l.h.running().is_none() && l.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_projector_beside_a_strata_model_is_part_of_the_start_and_a_replaced_one_is_refused() {
    let t = tempfile::tempdir().unwrap();
    // Strata's GGUF route reads the projector through its control server (`strata-vision.exe`, the run config's "vision" section)
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::Strata)).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let model_path = t.path().join("lib").join("models").join(ALPHA.replace('/', std::path::MAIN_SEPARATOR_STR));
    let mmproj = model_path.with_file_name("mmproj-alpha.gguf");
    std::fs::write(&mmproj, tiny_gguf()).unwrap();
    let gate = r.h.gate("autoload.estimated");
    let url = format!("{}/v1/chat/completions", r.base);
    let body = chat("alpha");
    let request = tokio::spawn(async move { c.post(url).json(&body).send().await.unwrap().json::<Value>().await.unwrap() });
    gate.reached().await;
    // a projector next to the model is replaced between the estimate and the Host's locks: it is part of the resolved set for this
    // engine too (the reader is handed the file), so the start is refused instead of reading a file nobody estimated
    let replacement = model_path.with_file_name("mmproj-alpha.new.gguf");
    std::fs::write(&replacement, big_gguf()).unwrap();
    std::fs::rename(&replacement, &mmproj).unwrap();
    gate.open();
    let v = request.await.unwrap();
    assert_eq!(v["error"]["type"], "plan_input_changed", "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0, "the model was started on a projector nobody estimated");
    assert!(r.h.running().is_none());
    assert!(r.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_model_keeps_its_projector_locked() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp)).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let model_path = t.path().join("lib").join("models").join(ALPHA.replace('/', std::path::MAIN_SEPARATOR_STR));
    let mmproj = model_path.with_file_name("mmproj-alpha.gguf");
    std::fs::write(&mmproj, tiny_gguf()).unwrap();
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert!(r.h.running().is_some());
    // the engine holds the projector with the start's shared locks: no upgrade or restore may rewrite it under the running model
    assert!(
        plinth_engines::mtp::maintenance_lock(&mmproj).is_err(),
        "a maintenance lock was taken on a projector a running engine holds"
    );
    r.h.stop().await.unwrap();
    // the model's files are released once its processes are gone
    assert!(plinth_engines::mtp::maintenance_lock(&mmproj).is_ok(), "the projector stayed locked after the engine exited");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_that_does_not_allow_it_is_never_started() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["type"], "no_model_running");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0);
    assert!(r.h.running().is_none());
    // an explicit deny after an allow turns it off again
    allow(&c, &r.base, ALPHA).await;
    let (s, _) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "auto_load": "deny"})).await;
    assert_eq!(s, 200);
    let (s, _) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 503);
    // and an unknown name is not a model to start either
    allow(&c, &r.base, ALPHA).await;
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("gpt-4o")).await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn requests_that_arrive_during_a_load_share_it() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 800).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let url = format!("{}/v1/chat/completions", r.base);
    let t0 = Instant::now();
    let body = chat("alpha");
    let (a, b, d) = tokio::join!(post(&c, url.clone(), &body), post(&c, url.clone(), &body), post(&c, url.clone(), &body));
    for (s, v) in [&a, &b, &d] {
        assert_eq!(*s, 200, "{v}");
    }
    assert!(t0.elapsed() >= Duration::from_millis(700), "they waited for the load");
    assert_eq!(r.loads.load(Ordering::SeqCst), 1, "one load for three requests");
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_load_that_outlasts_the_wait_goes_on_in_the_background() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 2500).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let (s, v) = post(&c, format!("{}/plinth/v1/autoload", r.base), &json!({"timeout_secs": 1})).await;
    assert_eq!((s, v["timeout_secs"].as_u64()), (200, Some(1)), "{v}");
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 504, "{v}");
    assert_eq!(v["error"]["type"], "load_timeout");
    // the load was not dropped: the model comes up, and the next request is answered without a second load
    let t0 = Instant::now();
    while r.h.running().is_none() {
        assert!(t0.elapsed() < Duration::from_secs(10), "the load never finished");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn with_switching_off_another_running_model_is_never_unloaded() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    // switching models on request is on by default; turned off, a request for another model is refused as it always was
    let (s, v) = post(&c, format!("{}/plinth/v1/autoload", r.base), &json!({"switch_on_request": false})).await;
    assert_eq!((s, v["switch_on_request"].as_bool()), (200, Some(false)), "{v}");
    r.h.switch_to(Arc::new(FakeAdapter::new(&r.h.library, "beta-running")), &dummy_model(), &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress)
        .await
        .unwrap();
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["error"]["type"], "another_model_running");
    assert_eq!(r.h.running().unwrap().alias, "beta-running", "the running model is untouched");
    assert_eq!(r.loads.load(Ordering::SeqCst), 0);
    // a request that names the running model, or another name, is served by it as before
    let (s, _) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("beta-running")).await;
    assert_eq!(s, 200);
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_that_does_not_fit_is_still_started_for_a_request_and_the_estimate_says_so() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    r.m.set_hardware_override(Some(HardwareFacts { gpus: vec![], ram_total_bytes: 32 << 30, ram_free_bytes: Some(200 << 20) }));
    // the estimate says the private memory does not fit — and it is a diagnostic, so the request reaches the engine and is
    // answered (owner's rule: an estimate is shown, it is not a gate)
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "the estimate does not stop a start: {v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);
    r.h.stop().await.unwrap();
    // the same model through the estimate route: a person's question is answered with a warning, never a refusal (the
    // engine decides whether it runs; audit row 25)
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": ALPHA})).await;
    assert_eq!(s, 200);
    assert_eq!((v["report"]["fits"].as_bool(), v["report"]["code"].as_str()), (Some(true), None), "{v}");
    assert!(v["report"]["notes"].as_array().is_some_and(|n| n.iter().any(|x| x.as_str().is_some_and(|s| s.contains("has to be free")))), "{v}");
    // more room: it loads (the failed attempt is not remembered)
    r.m.set_hardware_override(Some(roomy_pc()));
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fit_route_estimates_the_tuning_that_will_start_and_refuses_a_bad_one() {
    // The Studio's verdict card asks this route with the parameters it will start with. A q8_0 conversation cache and a longer
    // context have to move the estimate, or the card describes a launch that will not happen (f16 KV at another context).
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    r.m.set_hardware_override(Some(roomy_pc()));
    let url = format!("{}/plinth/v1/models/fit", r.base);
    let need = |v: &Value| v["report"]["need_vram_bytes"].as_u64().unwrap_or(0) + v["report"]["need_ram_bytes"].as_u64().unwrap_or(0);

    let (s, f16) = post(&c, url.clone(), &json!({"model": ALPHA, "context": 2048})).await;
    assert_eq!(s, 200, "{f16}");
    assert_eq!(f16["report"]["context"], 2048, "{f16}");
    let (s, q8) = post(&c, url.clone(), &json!({"model": ALPHA, "context": 2048, "tuning": {"cache_type": "q8_0"}})).await;
    assert_eq!(s, 200, "{q8}");
    assert_eq!(q8["report"]["context"], 2048, "{q8}");
    assert!(need(&q8) < need(&f16), "a q8_0 cache is smaller than f16: {} vs {}", need(&q8), need(&f16));

    // the context in the request is the one estimated (the model was trained for 4096, so 4096 is not capped away)
    let (s, long) = post(&c, url.clone(), &json!({"model": ALPHA, "context": 4096, "tuning": {"cache_type": "q8_0"}})).await;
    assert_eq!(s, 200, "{long}");
    assert_eq!(long["report"]["context"], 4096, "{long}");
    assert!(need(&long) > need(&q8), "a longer context needs more cache: {} vs {}", need(&long), need(&q8));

    // a partial tuning leaves the rest of the profile's alone, and an empty object changes nothing at all
    let (s, same) = post(&c, url.clone(), &json!({"model": ALPHA, "context": 2048, "tuning": {"cache_type": "q8_0", "threads": null}})).await;
    assert_eq!(s, 200, "{same}");
    assert_eq!(need(&same), need(&q8), "{same}");

    // a cache type no engine has is refused with its own code, never silently estimated as f16
    let (s, bad) = post(&c, url, &json!({"model": ALPHA, "tuning": {"cache_type": "q3_k"}})).await;
    assert_eq!(s, 422, "{bad}");
    assert_eq!(bad["error"]["type"], "invalid_model_settings", "{bad}");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_fit_route_reads_the_persons_extra_arguments_like_the_start() {
    // A hand-typed `-ctk q3_k` is what the start runs; the estimate must not be made for f16 KV at the control's context
    // while the launch uses the person's. A word Plinth cannot size is `estimated: false` with no invented figure, and
    // the report still fits: an estimate is never a gate.
    let t = tempfile::tempdir().unwrap();
    let r = rig_full(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp), plinth_engines::Backend::Cpu, None).await;
    let c = client();
    let url = format!("{}/plinth/v1/models/fit", r.base);

    let (s, plain) = post(&c, url.clone(), &json!({"model": ALPHA, "engine": "llama_cpp", "context": 2048})).await;
    assert_eq!(s, 200, "{plain}");
    assert_eq!(plain["report"]["estimated"].as_bool(), Some(true), "{plain}");

    let (s, unknown) = post(&c, url.clone(), &json!({"model": ALPHA, "engine": "llama_cpp", "context": 2048, "extra_args": ["-ctk", "q3_k"]})).await;
    assert_eq!(s, 200, "{unknown}");
    assert_eq!(unknown["report"]["fits"].as_bool(), Some(true), "an estimate never stops a start: {unknown}");
    assert_eq!(unknown["report"]["estimated"].as_bool(), Some(false), "an unsizable cache word has no figure: {unknown}");
    assert_eq!(unknown["report"]["need_vram_bytes"].as_u64(), Some(0), "no figure is invented: {unknown}");
    assert!(unknown["report"]["notes"].as_array().is_some_and(|n| n.iter().any(|x| x.as_str().is_some_and(|s| s.contains("cannot size q3_k")))), "{unknown}");

    // the person's own `-c` is the context the estimate is made for, not the control's 2048
    let (s, long) = post(&c, url.clone(), &json!({"model": ALPHA, "engine": "llama_cpp", "context": 2048, "extra_args": ["-c", "4096"]})).await;
    assert_eq!(s, 200, "{long}");
    assert_eq!(long["report"]["context"].as_u64(), Some(4096), "{long}");

    // a word the pinned engine lists is sized, and an extra argument that is not a list is refused with the route's own code
    let (s, sized) = post(&c, url.clone(), &json!({"model": ALPHA, "engine": "llama_cpp", "context": 2048, "extra_args": ["-ctk", "q5_0"]})).await;
    assert_eq!(s, 200, "{sized}");
    assert_eq!(sized["report"]["estimated"].as_bool(), Some(true), "{sized}");
    assert!(sized["report"]["need_ram_bytes"].as_u64().unwrap_or(0) > 0, "a sized word has a memory figure: {sized}");
    let (s, bad) = post(&c, url, &json!({"model": ALPHA, "engine": "llama_cpp", "extra_args": "-ctk q3_k"})).await;
    assert_eq!(s, 422, "{bad}");
    assert_eq!(bad["error"]["type"], "invalid_model_settings", "{bad}");
}

/// Two NVIDIA cards on the PC, both reporting their free memory.
fn two_gpu_pc() -> HardwareFacts {
    use plinth_engines::{GpuFacts, GpuVendor};
    let card = |name: &str, free: u64| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: 16384, vram_free_mib: Some(free), compute_capability: Some((8, 9)), driver_version: None, uuid: None };
    HardwareFacts { gpus: vec![card("Test GPU", 12000), card("Other GPU", 10000)], ..roomy_pc() }
}

/// The fit answer names the three sets (requested, supported, effective) and computes the figures from the effective one; an engine
/// that picks its own cards has an **unknown** figure, warned about, and the report still fits (a refusal is for a confirmed no).
#[tokio::test(flavor = "multi_thread")]
async fn the_fit_route_reports_the_three_card_sets_and_marks_a_figure_it_cannot_confirm_unknown() {
    let t = tempfile::tempdir().unwrap();
    // the build lists both cards, in the probe's order: the requested set is the effective set, and the figure is their total
    let r = rig_full(
        t.path(),
        "127.0.0.1:0",
        SecurityConfig::default(),
        0,
        Some(EngineId::LlamaCpp),
        plinth_engines::Backend::Cuda12,
        Some(vec![device("CUDA0", "Test GPU"), device("CUDA1", "Other GPU")]),
    )
    .await;
    let c = client();
    r.m.set_hardware_override(Some(two_gpu_pc()));
    let url = format!("{}/plinth/v1/models/fit", r.base);
    let (s, v) = post(&c, url.clone(), &json!({"model": ALPHA, "engine": "llama_cpp"})).await;
    assert_eq!(s, 200, "{v}");
    let g = &v["report"]["gpus"];
    assert_eq!((g["requested"].as_str(), g["supported"].as_str()), (Some("auto"), Some("device_list")), "{v}");
    assert_eq!((g["cards"].as_u64(), g["single"].as_bool()), (Some(2), Some(false)), "{v}");
    assert_eq!(g["effective"], json!([0, 1]), "{v}");
    assert_eq!(g["effective_names"], json!(["Test GPU", "Other GPU"]), "{v}");
    assert_eq!((g["memory_known"].as_bool(), g["total_mib"].as_u64(), g["free_mib"].as_u64()), (Some(true), Some(32768), Some(22000)), "{v}");
    assert_eq!(v["report"]["free_vram_bytes"].as_u64(), Some(22000 << 20), "the free figure is the effective set's: {v}");
    // one card chosen by hand: the effective set is that card, and the figure is its own
    let (s, v) = post(&c, url, &json!({"model": ALPHA, "engine": "llama_cpp", "tuning": {"devices": [1]}})).await;
    assert_eq!(s, 200, "{v}");
    let g = &v["report"]["gpus"];
    assert_eq!((g["requested"].as_str(), g["cards"].as_u64(), g["single"].as_bool()), (Some("1"), Some(1), Some(true)), "{v}");
    assert_eq!(g["effective"], json!([1]), "{v}");
    assert_eq!(g["free_mib"].as_u64(), Some(10000), "{v}");

    // a build whose device list Plinth cannot match: it passes no device, the engine picks its own cards, and the figure is unknown
    // with a warning — and the report still fits, because Plinth cannot confirm it either way
    let t2 = tempfile::tempdir().unwrap();
    let blind = rig_full(
        t2.path(),
        "127.0.0.1:0",
        SecurityConfig::default(),
        0,
        Some(EngineId::LlamaCpp),
        plinth_engines::Backend::Cuda12,
        Some(vec![device("CUDA0", "Test GPU")]),
    )
    .await;
    blind.m.set_hardware_override(Some(two_gpu_pc()));
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", blind.base), &json!({"model": ALPHA, "engine": "llama_cpp"})).await;
    assert_eq!(s, 200, "{v}");
    let g = &v["report"]["gpus"];
    assert_eq!(g["memory_known"].as_bool(), Some(false), "{v}");
    assert!(g["unknown"].as_str().unwrap_or_default().contains("sees 1"), "{v}");
    assert_eq!(g["effective"], json!([]), "no card is claimed: {v}");
    assert_eq!(v["report"]["fits"].as_bool(), Some(true), "{v}");
    assert!(v["report"]["unconfirmed"].as_array().is_some_and(|a| !a.is_empty()), "{v}");
    assert_eq!(v["report"]["free_vram_bytes"].as_u64(), None, "no sum of the request is presented as the reading: {v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_registered_basalt_pack_is_answered_for_basalt_and_never_read_as_a_gguf() {
    let t = tempfile::tempdir().unwrap();
    // the fake engine presents itself as Basalt, so the fit answer names the engine the real one would use
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::Basalt)).await;
    let c = client();
    let id = "SC117/Qwen4-35B-A3B-abliterated-Basalt/main/Qwen4-35B-A3B-abliterated-NVFP4.basalt";
    let p = t.path().join("lib").join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, b"BASALTMF, not a GGUF header").unwrap();
    let url = format!("{}/plinth/v1/models/fit", r.base);
    // no engine was named and no profile was saved: the order (which now knows a .basalt is Basalt's own pack) picks Basalt
    let (s, v) = post(&c, url.clone(), &json!({"model": id})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["report"]["engine"], "basalt", "{v}");
    assert_ne!(v["report"]["code"], "estimate_unavailable", "a .basalt is not a GGUF read failure: {v}");
    // the pack has no GGUF tensor table, so the estimator says so and leaves it unestimated; the card check still ran
    assert_eq!(v["report"]["estimated"], false, "{v}");
    assert!(v["report"]["notes"].as_array().is_some_and(|n| n.iter().any(|x| x.as_str().is_some_and(|s| s.contains("native Basalt pack")))), "{v}");
    assert!(!v["report"]["notes"].as_array().unwrap().iter().any(|x| x.as_str().is_some_and(|s| s.contains("invalid GGUF header"))), "a .basalt is not a GGUF read failure: {v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn embeddings_requests_load_the_model_as_an_embeddings_model() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let (s, v) = post(&c, format!("{}/v1/embeddings", r.base), &json!({"model": "alpha", "input": "hi"})).await;
    assert_eq!(s, 200, "{v}");
    assert!(r.h.running().unwrap().options.embedding);
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_saved_default_profile_is_what_auto_load_starts() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": ALPHA, "profile": {"name": "Long chat", "preset": "balanced", "context": 8192, "alias": "chatty"}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "auto_load": "allow", "default_profile": "Long chat"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["model"]["default_profile"], "Long chat");
    assert_eq!(v["model"]["api_name"], "chatty", "clients name the model by its profile alias: {v}");
    // the profile's alias, not the file name, is what a request uses
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("chatty")).await;
    assert_eq!(s, 200, "{v}");
    let run = r.h.running().unwrap();
    assert_eq!((run.options.context, run.options.alias.as_deref(), run.preset), (Some(8192), Some("chatty"), PresetId::Balanced), "{run:?}");
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_unload_stops_only_what_auto_load_started() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    r.m.set_idle_timing(Duration::from_millis(50), Duration::from_millis(300));
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    // off by default: an auto-loaded model stays
    let (s, _) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(r.h.running().is_some(), "idle unload is off by default");
    // on: one "minute" is 300 ms here
    let observed = r.h.gate("idle.observed");
    let done = r.h.gate("idle.done");
    let (s, v) = post(&c, format!("{}/plinth/v1/autoload", r.base), &json!({"idle_unload_minutes": 1})).await;
    assert_eq!(s, 200, "{v}");
    // Wait for the timer's own points instead of racing a fixed deadline: the timer reads its tick when it starts a sleep, so
    // when it was scheduled before this test shortened the tick (a loaded PC makes that more likely) the first look comes a
    // whole production tick (15 s) later; and the stop behind `idle.done` waits for the engine's cleanup, slower under load
    // too. The two timeouts only bound a bug, they are not a guess at how fast this PC is.
    tokio::time::timeout(Duration::from_secs(30), observed.reached()).await.expect("the idle model was not stopped");
    observed.open();
    tokio::time::timeout(Duration::from_secs(30), done.reached()).await.expect("the idle model was not stopped: the stop did not finish");
    done.open();
    assert!(r.h.running().is_none(), "the idle model was not stopped");
    assert!(r.h.gateway.backend().is_none());
    // a model somebody loaded by hand stays however long it is idle
    r.h.switch_to(Arc::new(FakeAdapter::new(&r.h.library, "by-hand")), &dummy_model(), &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress)
        .await
        .unwrap();
    assert_eq!(r.h.running().unwrap().origin, LoadOrigin::Manual);
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(r.h.running().map(|x| x.alias), Some("by-hand".to_string()));
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_request_from_another_device_needs_the_permission_to_start_a_model() {
    let Some(()) = wide_bind() else { return };
    let Some(lan) = plinth_engines::net::lan_ipv4_addresses().into_iter().find(|a| a.recommended()) else {
        eprintln!("no LAN address on this machine; skipped");
        return;
    };
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "0.0.0.0:0", SecurityConfig::remote_with_key(KEY), 0).await;
    let c = client();
    let port = r.base.rsplit(':').next().unwrap().to_string();
    let lan_base = format!("http://{}:{port}", lan.ip);
    // this PC allows it with its key; a remote request needs the remote switch as well
    let auth = |b: reqwest::RequestBuilder| b.bearer_auth(KEY);
    let r1 = auth(signed(&c, &r.base, "POST", "/plinth/v1/models/settings", Some(&json!({"model": ALPHA, "auto_load": "allow"}))).await).send().await.unwrap();
    assert_eq!(r1.status(), 200);
    // not listed for the remote client, and refused
    let v: Value = auth(c.get(format!("{lan_base}/v1/models"))).send().await.unwrap().json().await.unwrap();
    assert!(v["data"].as_array().unwrap().is_empty(), "{v}");
    let resp = auth(c.post(format!("{lan_base}/v1/chat/completions"))).json(&chat("alpha")).send().await.unwrap();
    assert_eq!(resp.status(), 403);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["type"], "remote_auto_load_disabled", "{v}");
    assert!(r.h.running().is_none());
    // the key is still required
    assert_eq!(c.post(format!("{lan_base}/v1/chat/completions")).json(&chat("alpha")).send().await.unwrap().status(), 401);
    // with the separate switch on, the remote request starts it
    let r2 = auth(signed(&c, &r.base, "POST", "/plinth/v1/autoload", Some(&json!({"allow_remote": true}))).await).send().await.unwrap();
    assert_eq!(r2.status(), 200);
    let resp = auth(c.post(format!("{lan_base}/v1/chat/completions"))).json(&chat("alpha")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(r.h.running().unwrap().origin, LoadOrigin::Auto);
    r.h.stop().await.unwrap();
}

// ---- start, switch and stop are atomic (EngineHost's operation lock) ----
//
// Every interleaving below is forced with the host's pause points (`EngineHost::gate`), so there is no sleeping
// and no repeating: the test stops the host exactly where the race would be and then lets it go on.

async fn manual(h: &Arc<EngineHost>, name: &str) -> plinth_engines::Result<plinth_engines::host::RunReport> {
    h.switch_to(Arc::new(FakeAdapter::new(&h.library, name)), &dummy_model(), &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress).await
}

#[tokio::test(flavor = "multi_thread")]
async fn an_auto_load_that_loses_the_race_to_a_manual_load_refuses_and_leaves_that_model_running() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    // a person's load takes the lock and has not started anything yet
    let held = r.h.gate("switch.locked");
    let manual_task = tokio::spawn({
        let h = r.h.clone();
        async move { manual(&h, "manual-b").await.map(|_| ()) }
    });
    held.reached().await;
    assert!(r.h.running().is_none(), "nothing runs yet, so the auto-load's own look finds the host idle");
    // the request for alpha gets past every earlier check and is about to start
    let about_to_start = r.h.gate("start.requested");
    let request = tokio::spawn({
        let (c, url) = (c.clone(), format!("{}/v1/chat/completions", r.base));
        async move { post(&c, url, &chat("alpha")).await }
    });
    about_to_start.reached().await;
    // both go on; the manual load holds the lock, so the auto-load starts after it
    about_to_start.open();
    held.open();
    manual_task.await.unwrap().unwrap();
    let (status, v) = request.await.unwrap();
    assert_eq!(status, 409, "{v}");
    assert_eq!(v["error"]["type"], "another_model_running", "{v}");
    assert_eq!(v["error"]["params"]["model"], "manual-b", "{v}");
    let run = r.h.running().expect("the manual model is still there");
    assert_eq!((run.alias.as_str(), run.origin), ("manual-b", LoadOrigin::Manual));
    assert_eq!(r.h.supervisor.status().await.unwrap().alias, "manual-b");
    let (s, _) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("manual-b")).await;
    assert_eq!(s, 200, "and it still answers");
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn idle_unload_stops_the_instance_it_looked_at_and_not_the_one_that_replaced_it() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    r.m.set_idle_timing(Duration::from_millis(20), Duration::from_millis(100));
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let (s, _) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200);
    let observed_gen = r.h.running().unwrap().generation;
    let observed = r.h.gate("idle.observed");
    let done = r.h.gate("idle.done");
    let (s, v) = post(&c, format!("{}/plinth/v1/autoload", r.base), &json!({"idle_unload_minutes": 1})).await;
    assert_eq!(s, 200, "{v}");
    // the timer has decided that the auto-loaded model is idle and is about to stop it
    observed.reached().await;
    // ... and a person loads another model in that moment
    manual(&r.h, "replacement").await.unwrap();
    let replacement = r.h.running().unwrap();
    assert!(replacement.generation > observed_gen);
    assert_eq!(replacement.origin, LoadOrigin::Manual);
    observed.open();
    done.reached().await;
    done.open();
    let still = r.h.running().expect("the replacement was not stopped by the timer");
    assert_eq!((still.alias.as_str(), still.generation), ("replacement", replacement.generation));
    assert!(r.h.gateway.backend().is_some());
    let (s, _) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("replacement")).await;
    assert_eq!(s, 200);
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stop_that_arrives_during_a_start_waits_for_it_and_stops_what_it_made() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let live = r.h.gate("switch.started");
    let start = tokio::spawn({
        let h = r.h.clone();
        async move { manual(&h, "starting").await.map(|_| ()) }
    });
    live.reached().await; // the instance is up and the start still holds the lock
    let asked = r.h.gate("stop.requested");
    let stop = tokio::spawn({
        let h = r.h.clone();
        async move { h.stop().await.map(|_| ()) }
    });
    asked.reached().await;
    asked.open();
    live.open();
    start.await.unwrap().unwrap();
    stop.await.unwrap().unwrap();
    // nothing half-stopped is left: no record, no backend, no process
    assert!(r.h.running().is_none());
    assert!(r.h.gateway.backend().is_none());
    assert!(r.h.supervisor.status().await.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn two_switches_at_once_run_one_after_the_other() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let first_locked = r.h.gate("switch.locked");
    let a = tokio::spawn({
        let h = r.h.clone();
        async move { manual(&h, "first").await.map(|_| ()) }
    });
    first_locked.reached().await;
    let second_asked = r.h.gate("switch.requested");
    let b = tokio::spawn({
        let h = r.h.clone();
        async move { manual(&h, "second").await.map(|_| ()) }
    });
    second_asked.reached().await;
    second_asked.open();
    first_locked.open();
    a.await.unwrap().unwrap();
    b.await.unwrap().unwrap();
    // the second replaced the first; only its instance exists
    assert_eq!(r.h.running().unwrap().alias, "second");
    assert_eq!(r.h.supervisor.status().await.unwrap().alias, "second");
    assert_eq!(r.h.gateway.backend().unwrap().alias, "second");
    r.h.stop().await.unwrap();
}

/// Remote auto-load and the model list follow the authorization the gateway verified for *this* request, not the global
/// `management_remote` switch: both keys against both switches.
#[tokio::test(flavor = "multi_thread")]
async fn remote_auto_load_follows_the_requests_own_key_not_the_global_management_switch() {
    const MKEY: &str = "management-key-0123456789abcdefghij";
    let Some(()) = wide_bind() else { return };
    let Some(lan) = plinth_engines::net::lan_ipv4_addresses().into_iter().find(|a| a.recommended()) else {
        eprintln!("no LAN address on this machine; skipped");
        return;
    };
    let t = tempfile::tempdir().unwrap();
    let sec = |management_remote: bool| SecurityConfig { management_remote, management_key: Some(MKEY.into()), auth_failures_per_minute: 1000, ..SecurityConfig::remote_with_key(KEY) };
    let r = rig(t.path(), "0.0.0.0:0", sec(false), 0).await;
    let c = client();
    let port = r.base.rsplit(':').next().unwrap().to_string();
    let lan_base = format!("http://{}:{port}", lan.ip);
    // with a management key configured only it opens the management routes, also from this PC
    let rs = signed(&c, &r.base, "POST", "/plinth/v1/models/settings", Some(&json!({"model": ALPHA, "auto_load": "allow"}))).await.bearer_auth(MKEY).send().await.unwrap();
    assert_eq!(rs.status(), 200);

    for management_remote in [false, true] {
        for allow_remote in [false, true] {
            r.h.gateway.set_security(sec(management_remote)).unwrap();
            let mut cfg = r.m.auto_load_config();
            cfg.allow_remote = allow_remote;
            r.m.set_auto_load_config(cfg).unwrap();
            let case = format!("management_remote={management_remote} allow_remote={allow_remote}");

            // the management key does not open the inference routes at all
            let resp = c.post(format!("{lan_base}/v1/chat/completions")).bearer_auth(MKEY).json(&chat("alpha")).send().await.unwrap();
            assert_eq!(resp.status(), 401, "{case}: management key on a chat route");
            assert_eq!(c.get(format!("{lan_base}/v1/models")).bearer_auth(MKEY).send().await.unwrap().status(), 401, "{case}");
            assert!(r.h.running().is_none(), "{case}");

            // the access key: the model list and auto-load need `allow_remote`, and only that
            let v: Value = c.get(format!("{lan_base}/v1/models")).bearer_auth(KEY).send().await.unwrap().json().await.unwrap();
            assert_eq!(!v["data"].as_array().unwrap().is_empty(), allow_remote, "{case}: model list {v}");
            let resp = c.post(format!("{lan_base}/v1/chat/completions")).bearer_auth(KEY).json(&chat("alpha")).send().await.unwrap();
            if allow_remote {
                assert_eq!(resp.status(), 200, "{case}");
                assert_eq!(r.h.running().unwrap().origin, LoadOrigin::Auto);
                r.h.stop().await.unwrap();
            } else {
                assert_eq!(resp.status(), 403, "{case}");
                let v: Value = resp.json().await.unwrap();
                assert_eq!(v["error"]["type"], "remote_auto_load_disabled", "{case}: {v}");
                assert!(r.h.running().is_none(), "{case}: nothing was started");
            }

            // the management route is where the management key and `management_remote` matter
            let m = c.get(format!("{lan_base}/plinth/v1/models")).bearer_auth(MKEY).send().await.unwrap();
            assert_eq!(m.status(), if management_remote { 200 } else { 403 }, "{case}");
            assert_eq!(c.get(format!("{lan_base}/plinth/v1/models")).bearer_auth(KEY).send().await.unwrap().status(), if management_remote { 401 } else { 403 }, "{case}: access key on a management route");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn model_settings_routes_validate_and_the_listing_shows_them() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    // a projector next to the model marks it as a vision model
    let dir = t.path().join("lib/models/o/r/main");
    std::fs::write(dir.join("mmproj-F16.gguf"), tiny_gguf()).unwrap();
    std::fs::create_dir_all(t.path().join("lib/models/shared")).unwrap();
    std::fs::write(t.path().join("lib/models/shared/mmproj-other.gguf"), tiny_gguf()).unwrap();
    let v: Value = c.get(format!("{}/plinth/v1/models", r.base)).send().await.unwrap().json().await.unwrap();
    let alpha = v["data"].as_array().unwrap().iter().find(|m| m["id"] == ALPHA).unwrap().clone();
    assert_eq!((alpha["vision"].as_bool(), alpha["mmproj"].as_str(), alpha["mmproj_source"].as_str(), alpha["auto_load"].as_str()), (Some(true), Some("o/r/main/mmproj-F16.gguf"), Some("folder"), Some("deny")), "{alpha}");
    // projector files are not models
    assert!(v["data"].as_array().unwrap().iter().all(|m| !m["id"].as_str().unwrap().contains("mmproj")));
    let p: Value = c.get(format!("{}/plinth/v1/models/projectors", r.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(p["data"].as_array().unwrap().len(), 2, "{p}");
    // override to a projector elsewhere in the library, then vision off
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "mmproj": {"mode": "file", "file": "shared/mmproj-other.gguf"}})).await;
    assert_eq!((s, v["model"]["mmproj"].as_str(), v["model"]["mmproj_source"].as_str()), (200, Some("shared/mmproj-other.gguf"), Some("override")), "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "mmproj": {"mode": "none"}})).await;
    assert_eq!((s, v["model"]["vision"].as_bool(), v["model"]["mmproj_source"].as_str()), (200, Some(false), Some("off")), "{v}");
    // a missing projector or a bad profile is refused and changes nothing
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "mmproj": {"mode": "file", "file": "shared/missing.gguf"}})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (404, Some("mmproj_not_found")), "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": ALPHA, "profile": {"name": " ", "context": 10}})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (422, Some("invalid_model_settings")), "{v}");
    let (s, _) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": "../../etc/passwd", "auto_load": "allow"})).await;
    assert!(s == 400 || s == 404, "{s}");
    // profiles: save two, make one the default, delete it
    for name in ["Fast", "Long"] {
        let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": ALPHA, "profile": {"name": name, "context": 2048}})).await;
        assert_eq!(s, 200, "{v}");
    }
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "default_profile": "Long"})).await;
    assert_eq!((s, v["settings"]["default_profile"].as_str()), (200, Some("Long")));
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles/delete", r.base), &json!({"model": ALPHA, "name": "Long"})).await;
    assert_eq!((s, v["settings"]["default_profile"].is_null(), v["settings"]["profiles"].as_array().unwrap().len()), (200, true, 1), "{v}");
    let g: Value = c.get(format!("{}/plinth/v1/models/settings?model=o%2Fr%2Fmain%2Falpha.gguf", r.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(g["settings"]["profiles"][0]["name"], "Fast");
    assert_eq!(g["settings"]["mmproj"]["mode"], "none");
    // the settings file sits next to the model
    assert!(dir.join("plinth.model.json").is_file());
}

/// A model folder the way an import from another volume leaves it: no weight file in it at all, the manifest and the
/// sidecar, and the bytes where the user keeps them. The file the bytes are in is returned.
fn imported_in_place(root: &std::path::Path, id: &str, bytes: &[u8]) -> std::path::PathBuf {
    let (folder, name) = id.rsplit_once('/').unwrap();
    let model_dir = root.join("lib").join("models").join(folder.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(&model_dir).unwrap();
    let source = root.join("elsewhere").join(name);
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, bytes).unwrap();
    let sidecar = plinth_runtime::library::ImportSidecar {
        schema: 1,
        source_folder: root.join("elsewhere"),
        imported_unix: 0,
        referenced: vec![plinth_runtime::library::ReferencedFile { path: name.into(), absolute: source.clone(), size: bytes.len() as u64, sha256: "0".repeat(64) }],
    };
    std::fs::write(model_dir.join(plinth_runtime::library::IMPORT_SIDECAR), serde_json::to_vec_pretty(&sidecar).unwrap()).unwrap();
    source
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_imported_from_another_volume_is_listed_and_its_settings_stay_in_its_folder() {
    const KEEP: &str = "local/keep/imported/keep-Q4_K_M.gguf";
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    let bytes = tiny_gguf();
    let source = imported_in_place(t.path(), KEEP, &bytes);

    // GET /plinth/v1/models lists it like any other model: the id is the model folder's, the size is the file's
    let v: Value = c.get(format!("{}/plinth/v1/models", r.base)).send().await.unwrap().json().await.unwrap();
    let keep = v["data"].as_array().unwrap().iter().find(|m| m["id"] == KEEP).cloned().unwrap_or_else(|| panic!("not listed: {v}"));
    assert_eq!((keep["name"].as_str(), keep["size_bytes"].as_u64(), keep["shards"].as_u64()), (Some("keep-Q4_K_M"), Some(bytes.len() as u64), Some(1)), "{keep}");

    // its settings are saved in its own folder, never in the folder the user keeps the weights in
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": KEEP, "auto_load": "allow"})).await;
    assert_eq!(s, 200, "{v}");
    let folder = t.path().join("lib/models/local/keep/imported");
    assert!(folder.join("plinth.model.json").is_file(), "the settings went with the model's folder");
    assert!(!source.with_file_name("plinth.model.json").exists(), "nothing was written beside the user's weights");
    let v: Value = c.get(format!("{}/plinth/v1/models", r.base)).send().await.unwrap().json().await.unwrap();
    let keep = v["data"].as_array().unwrap().iter().find(|m| m["id"] == KEEP).cloned().unwrap();
    assert_eq!(keep["auto_load"], "allow", "the listing reads the settings from the model's folder: {keep}");

    // a source the user moved away is not offered any more
    std::fs::remove_file(&source).unwrap();
    let v: Value = c.get(format!("{}/plinth/v1/models", r.base)).send().await.unwrap().json().await.unwrap();
    assert!(v["data"].as_array().unwrap().iter().all(|m| m["id"] != KEEP), "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": KEEP, "auto_load": "deny"})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (404, Some("model_not_found")), "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_manual_load_uses_a_saved_profile_and_the_running_model_is_described() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    let (s, _) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": BETA, "profile": {"name": "Small", "context": 1024, "alias": "small-beta"}})).await;
    assert_eq!(s, 200);
    let (s, v) = post(&c, format!("{}/plinth/v1/models/load", r.base), &json!({"model": BETA, "profile": "Small", "wait": true})).await;
    assert_eq!(s, 200, "{v}");
    let run: Value = c.get(format!("{}/plinth/v1/running", r.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(run["running"]["options"]["context"], 1024, "{run}");
    assert_eq!(run["running"]["origin"], "manual");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/load", r.base), &json!({"model": BETA, "profile": "Nope"})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (404, Some("profile_not_found")));
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_speed_test_measures_stores_and_can_be_cancelled() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    // nothing to test without a running model
    let (s, v) = post(&c, format!("{}/plinth/v1/bench", r.base), &json!({})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (409, Some("no_model_running")), "{v}");
    let (s, _) = post(&c, format!("{}/plinth/v1/bench/cancel", r.base), &json!({})).await;
    assert_eq!(s, 409);

    let (s, v) = post(&c, format!("{}/plinth/v1/models/load", r.base), &json!({"model": ALPHA, "wait": true})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/bench", r.base), &json!({})).await;
    assert_eq!(s, 202, "{v}");
    // only one at a time
    let (s, v) = post(&c, format!("{}/plinth/v1/bench", r.base), &json!({})).await;
    assert_eq!((s, v["error"]["type"].as_str()), (409, Some("bench_running")), "{v}");
    let last = wait_bench(&c, &r.base).await;
    assert_eq!(last["status"], "completed", "{last}");
    assert_eq!(last["engine"], "strata");
    assert_eq!(last["model"], "alpha");
    let cases = last["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 2, "{last}");
    assert_eq!((cases[0]["target_prompt_tokens"].as_u64(), cases[1]["target_prompt_tokens"].as_u64()), (Some(512), Some(2048)));
    for case in cases {
        assert_eq!(case["generated_tokens"], 128, "{case}");
        // Strata is benchmarked through chat (its control server has no /v1/completions): the reply arrives
        // whole, so there is no first-token time, and without per-reply `timings` decode is left unset rather
        // than guessed from a request that arrived in one piece. Prefill is derived from the total.
        assert!(case["ttft_ms"].is_null(), "{case}");
        assert!(case["decode_tps"].is_null(), "{case}");
        assert!(case["prefill_tps"].as_f64().unwrap() > 0.0, "{case}");
        let p = case["prompt_tokens"].as_u64().unwrap();
        let want = case["target_prompt_tokens"].as_u64().unwrap();
        assert!(p * 10 >= want * 8 && p * 10 <= want * 12, "about the asked prompt size: {case}");
    }
    assert!(last["hardware"].get("ram_total_bytes").is_some());
    assert_eq!(last["build"]["version"], "fake");
    // stored with everything needed to compare runs
    let stored = std::fs::read_to_string(t.path().join("lib/metrics/benchmarks.jsonl")).unwrap();
    assert_eq!(stored.lines().count(), 1);
    let res: Value = c.get(format!("{}/plinth/v1/bench/results?model=alpha", r.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(res["data"].as_array().unwrap().len(), 1);
    let none: Value = c.get(format!("{}/plinth/v1/bench/results?engine=llama_cpp", r.base)).send().await.unwrap().json().await.unwrap();
    assert!(none["data"].as_array().unwrap().is_empty());

    // a test that is cancelled is reported as such and is not stored
    let (s, _) = post(&c, format!("{}/plinth/v1/bench", r.base), &json!({})).await;
    assert_eq!(s, 202);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (s, v) = post(&c, format!("{}/plinth/v1/bench/cancel", r.base), &json!({})).await;
    assert_eq!(s, 200, "{v}");
    let last = wait_bench(&c, &r.base).await;
    assert_eq!(last["status"], "cancelled", "{last}");
    assert_eq!(std::fs::read_to_string(t.path().join("lib/metrics/benchmarks.jsonl")).unwrap().lines().count(), 1);
    r.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn standard_speed_test_skips_chat_only_without_disrupting_the_loaded_model() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    let c = client();
    let url = format!("{}/plinth/v1/bench", r.base);
    assert_eq!(post(&c, url.clone(), &json!({"protocol":"wrong"})).await.0, 400);
    assert_eq!(post(&c, format!("{}/plinth/v1/models/load", r.base), &json!({"model": ALPHA, "wait": true})).await.0, 200);
    let generation = r.h.running().unwrap().generation;
    assert_eq!(post(&c, url.clone(), &json!({"protocol":"plinth-bench/v1"})).await.0, 202);
    let status = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let v: Value = c.get(&url).send().await.unwrap().json().await.unwrap();
            if v["running"] == false { break v; }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.unwrap();
    assert_eq!(status["standard"]["warmup"], "skipped");
    assert_eq!(status["standard"]["cases"].as_array().unwrap().len(), 3);
    for row in status["standard"]["cases"].as_array().unwrap() {
        assert_eq!(row["status"], "skipped");
        assert_eq!(row["comparable"], false);
        assert!(row["issues"].as_array().unwrap().contains(&json!("unsupported")));
    }
    assert!(status["last"].is_null());
    assert_eq!(r.h.running().unwrap().generation, generation);
    assert!(!t.path().join("lib/metrics/benchmarks.jsonl").exists());
    r.h.stop().await.unwrap();
}

async fn wait_bench(c: &reqwest::Client, base: &str) -> Value {
    let t0 = Instant::now();
    loop {
        let v: Value = c.get(format!("{base}/plinth/v1/bench")).send().await.unwrap().json().await.unwrap();
        if v["running"] == false {
            return v["last"].clone();
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "the speed test never finished: {v}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

const GAMMA: &str = "o/r/main/gamma.gguf";

/// A GGUF that names an architecture the estimator has no shape for: the file reads, the estimate cannot be made.
fn put_unestimable(root: &std::path::Path, id: &str) {
    let b = GgufBuilder::new().kv("general.architecture", V::Str("mystery".into())).tensor("token_embd.weight", &[256, 1000], 1).build(4096);
    let p = root.join("lib").join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, b).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_load_starts_what_the_estimate_cannot_confirm_and_never_stops_a_start_for_it() {
    let t = tempfile::tempdir().unwrap();
    let r = rig(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0).await;
    put_unestimable(t.path(), GAMMA);
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    allow(&c, &r.base, GAMMA).await;
    let url = format!("{}/v1/chat/completions", r.base);

    // the file reads but no estimate can be made: the report says so, and the start goes on to the engine (owner's rule)
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": GAMMA})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["report"]["estimated"], false, "{v}");
    let (s, v) = post(&c, url.clone(), &chat("gamma")).await;
    assert_eq!(s, 200, "a missing estimate does not stop a start: {v}");
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);
    r.h.stop().await.unwrap();

    // the system will not say how much memory is free: an unknown, warned about in the estimate, and the start goes ahead
    // (a refusal is for a confirmed no, never for a reading the system would not give)
    r.m.set_hardware_override(Some(HardwareFacts { ram_free_bytes: None, ..roomy_pc() }));
    let (s, v) = post(&c, url.clone(), &chat("alpha")).await;
    assert_eq!(s, 200, "an unread free-RAM figure is a warning, never a refusal: {v}");
    r.h.stop().await.unwrap();

    // not enough memory: said in the estimate, and still started
    r.m.set_hardware_override(Some(HardwareFacts { ram_free_bytes: Some(200 << 20), ..roomy_pc() }));
    let (s, v) = post(&c, url.clone(), &chat("alpha")).await;
    assert_eq!(s, 200, "the estimate does not stop a start: {v}");
    r.h.stop().await.unwrap();

    // a real estimate and a readable free-RAM number that is big enough: it starts
    r.m.set_hardware_override(Some(roomy_pc()));
    let (s, v) = post(&c, url, &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    r.h.stop().await.unwrap();
}

fn gpu_pc(free_mib: Option<u64>) -> HardwareFacts {
    use plinth_engines::{GpuFacts, GpuVendor};
    HardwareFacts {
        gpus: vec![GpuFacts {
            name: "Test GPU".into(),
            vendor: GpuVendor::Nvidia,
            vram_total_mib: 16384,
            vram_free_mib: free_mib,
            compute_capability: Some((8, 9)),
            driver_version: None,
            uuid: None,
        }],
        ..roomy_pc()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_load_of_a_gpu_start_needs_a_real_free_video_memory_reading_and_a_cpu_start_does_not() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_with(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, None, plinth_engines::Backend::Cuda12).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let url = format!("{}/v1/chat/completions", r.base);
    let nothing_started = || r.h.running().is_none();

    // the card is there but reports no free video memory: not "90% of the total" and not a refusal either (Plinth cannot confirm
    // the start fits, says so, and the engine decides), so it starts with the warning in its estimate
    r.m.set_hardware_override(Some(gpu_pc(None)));
    let (s, v) = post(&c, url.clone(), &chat("alpha")).await;
    assert_eq!(s, 200, "an unread free figure is a warning, never a refusal: {v}");
    r.h.stop().await.unwrap();

    // the hardware data names no card although the plan chose a GPU build: a CUDA build with no NVIDIA card is a confirmed no
    r.m.set_hardware_override(Some(roomy_pc()));
    let (s, v) = post(&c, url.clone(), &chat("alpha")).await;
    assert_eq!((s, v["error"]["type"].as_str()), (503, Some("vram_unreadable")), "{v}");
    assert!(nothing_started());

    // a real reading that is too low: the estimate says the start does not fit, and the start goes on to the engine anyway
    // (owner's rule: an estimate is shown, it is not a gate)
    r.m.set_hardware_override(Some(gpu_pc(Some(50))));
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": ALPHA})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((v["report"]["fits"].as_bool(), v["report"]["code"].as_str()), (Some(false), Some("not_enough_vram")), "{v}");
    let (s, v) = post(&c, url.clone(), &chat("alpha")).await;
    assert_eq!(s, 200, "the estimate does not stop a start: {v}");
    r.h.stop().await.unwrap();

    // a real reading that is big enough: it starts
    r.m.set_hardware_override(Some(gpu_pc(Some(12000))));
    let (s, v) = post(&c, url.clone(), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    r.h.stop().await.unwrap();

    // a CPU-only launch needs no video memory reading, whatever the card says
    let t2 = tempfile::tempdir().unwrap();
    let cpu = rig_with(t2.path(), "127.0.0.1:0", SecurityConfig::default(), 0, None, plinth_engines::Backend::Cpu).await;
    allow(&c, &cpu.base, ALPHA).await;
    cpu.m.set_hardware_override(Some(gpu_pc(None)));
    let (s, v) = post(&c, format!("{}/v1/chat/completions", cpu.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    cpu.h.stop().await.unwrap();
}

fn device(id: &str, name: &str) -> plinth_engines::devices::BackendDevice {
    plinth_engines::devices::BackendDevice { id: id.into(), name: name.into() }
}

/// The two halves of the same rule: a build whose device list Plinth cannot match is started with a warning (an unknown), and a
/// build whose list is exactly the probe's runs on the card whose memory was read (the effective set).
#[tokio::test(flavor = "multi_thread")]
async fn auto_load_of_a_gpu_start_warns_when_the_probed_card_cannot_be_tied_to_a_device_and_runs_when_it_can() {
    let t = tempfile::tempdir().unwrap();
    // the build sees two CUDA devices, the probe read one card: Plinth cannot tell which device is the card whose free memory it
    // read, so the video memory figure is unknown — and the start goes ahead with that warning instead of being refused for an
    // estimate Plinth could not read (the owner's rule: a refusal is for a confirmed no)
    let r = rig_full(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, None, plinth_engines::Backend::Cuda12, Some(vec![device("CUDA0", "Test GPU"), device("CUDA1", "Other GPU")])).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    r.m.set_hardware_override(Some(gpu_pc(Some(12000))));
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "an unmappable device list is a warning, not a refusal: {v}");
    r.h.stop().await.unwrap();

    // the build sees the one card the probe read: it starts
    let t2 = tempfile::tempdir().unwrap();
    let ok = rig_full(t2.path(), "127.0.0.1:0", SecurityConfig::default(), 0, None, plinth_engines::Backend::Cuda12, Some(vec![device("CUDA0", "Test GPU")])).await;
    allow(&c, &ok.base, ALPHA).await;
    ok.m.set_hardware_override(Some(gpu_pc(Some(12000))));
    let (s, v) = post(&c, format!("{}/v1/chat/completions", ok.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    ok.h.stop().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn auto_load_keeps_the_requested_device_even_when_the_estimate_prefers_cpu() {
    use plinth_engines::{GpuFacts, GpuVendor};
    let t = tempfile::tempdir().unwrap();
    let r = rig_with(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp), plinth_engines::Backend::Cuda12).await;
    let c = client();
    allow(&c, &r.base, ALPHA).await;
    let url = format!("{}/v1/chat/completions", r.base);
    // A tiny card without a reading is a warning. The original request still reaches the adapter.
    let tiny = HardwareFacts { gpus: vec![GpuFacts { name: "Test GPU".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 1, vram_free_mib: None, compute_capability: None, driver_version: None, uuid: None }], ..roomy_pc() };
    r.m.set_hardware_override(Some(tiny));
    let (s, v) = post(&c, url.clone(), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    r.h.stop().await.unwrap();
    // a card that is big enough but reports nothing: a GPU plan with an unread figure, which is a warning and starts
    r.m.set_hardware_override(Some(gpu_pc(None)));
    let (s, v) = post(&c, url, &chat("alpha")).await;
    assert_eq!(s, 200, "an unread free figure is a warning, never a refusal: {v}");
    r.h.stop().await.unwrap();
}

fn polystrata(h: &EngineHost, name: &str) -> Arc<FakeAdapter> {
    let mut a = FakeAdapter::new(&h.library, name);
    a.engine = Some(EngineId::Polystrata);
    Arc::new(a)
}

async fn start_polystrata(h: &Arc<EngineHost>, hw: &HardwareFacts) -> plinth_engines::Result<plinth_engines::host::RunReport> {
    h.switch_to(polystrata(h, "poly"), &dummy_model(), &LaunchOptions::default(), PresetId::Balanced, hw, &fast(), &NoProgress).await
}

#[tokio::test(flavor = "multi_thread")]
async fn the_polystrata_ram_figure_is_a_note_in_every_start_path_and_never_a_refusal() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::Polystrata)).await;
    let floor = plinth_engines::POLYSTRATA_FREE_RAM_BYTES;
    assert_eq!(floor, 12_000_000_000);
    let no_ram_facts = HardwareFacts::default();

    // 5 GB free, below the 12 GB the verified run had: the table is mapped and pageable, so the start goes ahead and the report
    // says what was read (audit row 22)
    r.h.set_free_ram_override(Some(Some(5_000_000_000)));
    let rep = start_polystrata(&r.h, &no_ram_facts).await.expect("the RAM figure is a note, not a gate");
    assert!(rep.notes.iter().any(|n| n.contains("PolyStrata maps")), "{:?}", rep.notes);
    assert_eq!(r.h.running().unwrap().engine, EngineId::Polystrata);
    r.h.stop().await.unwrap();

    // the management API's manual load goes the same way instead of answering 'ram_floor'
    let c = client();
    let (s, v) = post(&c, format!("{}/plinth/v1/models/load", r.base), &json!({"model": BETA, "wait": true})).await;
    assert_eq!(s, 200, "{v}");
    assert!(v["notes"].as_array().is_some_and(|n| n.iter().any(|x| x.as_str().is_some_and(|s| s.contains("PolyStrata maps")))), "{v}");
    assert_eq!(r.h.running().map(|x| x.engine), Some(EngineId::Polystrata), "{v}");
    r.h.stop().await.unwrap();

    // a figure nobody can read says nothing and does not stop a start either
    r.h.set_free_ram_override(Some(None));
    let rep = start_polystrata(&r.h, &no_ram_facts).await.expect("an unreadable figure does not stop a start");
    assert!(!rep.notes.iter().any(|n| n.contains("PolyStrata maps")), "{:?}", rep.notes);
    assert_eq!(r.h.running().unwrap().engine, EngineId::Polystrata);
    r.h.stop().await.unwrap();
}
/// Issue #179: the management load and auto-load take every engine the factory builds, not only llama.cpp. A
/// PolyStrata-shaped fake in the library loads through `POST /models/load` with `engine: "polystrata"`, and a model
/// whose saved profile names PolyStrata auto-loads on a chat request. Derived files that are missing refuse the load
/// with `needs_preparation` and never reach `prepare`.
#[tokio::test(flavor = "multi_thread")]
async fn the_management_load_and_auto_load_take_a_non_llama_engine() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_as(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::Polystrata)).await;
    let c = client();

    // explicit non-llama.cpp load through the management API
    let (s, v) = post(&c, format!("{}/plinth/v1/models/load", r.base), &json!({"model": ALPHA, "engine": "polystrata", "wait": true})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["state"], "ready", "{v}");
    assert_eq!(r.h.running().unwrap().engine, EngineId::Polystrata);
    r.h.stop().await.unwrap();

    // a saved profile that names the engine, loaded by a chat request (auto-load)
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": ALPHA, "profile": {"name": "Poly", "engine": "polystrata"}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "auto_load": "allow", "default_profile": "Poly"})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(r.h.running().unwrap().engine, EngineId::Polystrata);
    r.h.stop().await.unwrap();
}

/// Issue #179: a request-driven load of a model whose derived files are not ready is refused, never converted, and the
/// model that was running keeps running (the plan is made before anything is stopped).
#[tokio::test(flavor = "multi_thread")]
async fn a_request_load_of_an_unprepared_model_is_refused_without_converting_or_stopping() {
    let t = tempfile::tempdir().unwrap();
    put_model(t.path(), ALPHA);
    put_model(t.path(), BETA);
    let lib = Library::new(t.path().join("lib"));
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security: SecurityConfig::default(), local_token: Some(local_token()), ..Default::default() }).await.unwrap();
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    let h = Arc::new(EngineHost::new(lib.clone(), gw));
    let prepares = Arc::new(AtomicUsize::new(0));
    let (lib2, prepares2) = (lib.clone(), prepares.clone());
    let factory: AdapterFactory = Arc::new(move |id| {
        let mut a = FakeAdapter::new(&lib2, "fake-engine");
        a.engine = Some(id);
        if id == EngineId::Polystrata {
            a.derived_state = Some("missing".into());
            a.prepares = Some(prepares2.clone());
        }
        Ok(Arc::new(a))
    });
    let m = HostManager::attach(&h, factory);
    m.set_hardware_override(Some(roomy_pc()));
    let c = client();

    // a running model, started by hand through the host
    let mut first = FakeAdapter::new(&lib, "by-hand");
    first.engine = Some(EngineId::LlamaCpp);
    let alpha = ModelFiles::open(&lib.root().join("models").join(ALPHA.replace('/', std::path::MAIN_SEPARATOR_STR))).unwrap();
    h.switch_to(Arc::new(first), &alpha, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress)
        .await
        .unwrap();
    let running_before = h.running().unwrap();

    let (s, v) = post(&c, format!("{base}/plinth/v1/models/load"), &json!({"model": BETA, "engine": "polystrata", "wait": true})).await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["error"]["code"], "needs_preparation", "{v}");
    assert_eq!(prepares.load(Ordering::SeqCst), 0, "a request must never convert");
    let after = h.running().expect("the running model is untouched");
    assert_eq!(after.model_name, running_before.model_name);
    assert_eq!(after.generation, running_before.generation);
    h.stop().await.unwrap();
}

/// A Qwen4-shaped header (the family of issue #288: 41 blocks, one full-attention layer every 4) with `len` bytes of
/// (unwritten, sparse) tail, so a model of a real size costs nothing on disk: the estimate reads the header and the length.
fn put_sparse_qwen4(root: &std::path::Path, id: &str, len: u64) {
    use std::io::Write;
    let mut b = GgufBuilder::new()
        .kv("general.architecture", V::Str("qwen4exp".into()))
        .kv("qwen4exp.block_count", V::U32(41))
        .kv("qwen4exp.nextn_predict_layers", V::U32(1))
        .kv("qwen4exp.embedding_length", V::U32(2048))
        .kv("qwen4exp.attention.head_count", V::U32(16))
        .kv("qwen4exp.attention.head_count_kv", V::U32(2))
        .kv("qwen4exp.attention.key_length", V::U32(256))
        .kv("qwen4exp.attention.value_length", V::U32(256))
        .kv("qwen4exp.context_length", V::U32(262_144))
        .kv("qwen4exp.full_attention_interval", V::U32(4))
        .tensor("token_embd.weight", &[2048, 32_000], 1)
        .tensor("output_norm.weight", &[2048], 0);
    // tensors of a real size (about 11.7 GiB in all), so the estimator's weights are the model's own and not a guess
    for i in 0..40 {
        b = b.tensor(&format!("blk.{i}.attn_q.weight"), &[2048, 2048], 1).tensor(&format!("blk.{i}.ffn_up.weight"), &[2048, 73_728], 1);
    }
    let p = root.join("lib").join("models").join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut f = std::fs::File::create(&p).unwrap();
    f.write_all(&b.build(1024)).unwrap();
    f.set_len(len).unwrap();
}

/// The saved profile of a PolyStrata start at 192K with the engine's own nvfp4 conversation memory, made the default.
async fn polystrata_nvfp4_profile(c: &reqwest::Client, base: &str) {
    let (s, v) = post(c, format!("{base}/plinth/v1/models/profiles"), &json!({"model": ALPHA, "profile": {"name": "Poly", "engine": "polystrata", "context": 196608, "tuning": {"cache_type": "nvfp4"}}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(c, format!("{base}/plinth/v1/models/settings"), &json!({"model": ALPHA, "auto_load": "allow", "default_profile": "Poly"})).await;
    assert_eq!(s, 200, "{v}");
}

/// Dynamic expert placement is unconfirmed, even if a static projection exceeds free VRAM.
#[tokio::test(flavor = "multi_thread")]
async fn polystrata_reports_dynamic_placement_and_the_request_reaches_the_engine() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_full(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::Polystrata), plinth_engines::Backend::Cuda12, Some(vec![device("CUDA0", "Test GPU")])).await;
    let c = client();
    // Qwen4-shaped fixture with 6000 MiB free.
    put_sparse_qwen4(t.path(), ALPHA, 13 << 30);
    r.m.set_hardware_override(Some(gpu_pc(Some(6000))));
    polystrata_nvfp4_profile(&c, &r.base).await;

    // Keep the projection visible without declaring the launch impossible.
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": ALPHA, "profile": "Poly", "engine": "polystrata"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((v["report"]["fits"].as_bool(), v["report"]["code"].as_str()), (Some(true), None), "{v}");
    assert!(v["report"]["unconfirmed"].as_array().is_some_and(|u| !u.is_empty()), "{v}");
    assert!(v["report"]["offload"].is_null(), "{v}");
    assert!(v["report"]["need_vram_bytes"].as_u64().unwrap() > 6000 * (1 << 20), "the unified placement asks for weights on the card: {v}");

    // and the request still reaches the engine, which answers
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "an estimate is shown, it is not a gate: {v}");
    assert_eq!(r.h.running().unwrap().engine, EngineId::Polystrata);
    assert_eq!(r.loads.load(Ordering::SeqCst), 1);
    r.h.stop().await.unwrap();
}

/// The same start with an engine that answers `/health` and then refuses its first request over a resident budget and exits:
/// what a person gets is the engine's own line, never the estimate's answer in its place.
#[tokio::test(flavor = "multi_thread")]
async fn an_estimate_that_says_no_does_not_replace_the_engines_own_error() {
    let t = tempfile::tempdir().unwrap();
    put_sparse_qwen4(t.path(), ALPHA, 13 << 30);
    let lib = Library::new(t.path().join("lib"));
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security: SecurityConfig::default(), local_token: Some(local_token()), ..Default::default() }).await.unwrap();
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    let h = Arc::new(EngineHost::new(lib.clone(), gw));
    let loads = Arc::new(AtomicUsize::new(0));
    let (l2, lib2) = (loads.clone(), lib.clone());
    let factory: AdapterFactory = Arc::new(move |_| {
        let mut a = FakeAdapter::new(&lib2, "refuses-first-request");
        a.engine = Some(EngineId::Polystrata);
        a.backend = plinth_engines::Backend::Cuda12;
        a.devices = Some(vec![device("CUDA0", "Test GPU")]);
        a.exit_on_first_chat = true;
        a.starts = Some(l2.clone());
        Ok(Arc::new(a))
    });
    let m = HostManager::attach(&h, factory);
    m.set_hardware_override(Some(gpu_pc(Some(6000))));
    let c = client();
    polystrata_nvfp4_profile(&c, &base).await;

    let (s, v) = post(&c, format!("{base}/v1/chat/completions"), &chat("alpha")).await;
    assert_eq!(loads.load(Ordering::SeqCst), 1, "the engine was really started: {v}");
    assert_ne!(v["error"]["type"].as_str(), Some("not_enough_vram"), "the estimate's answer never takes the engine's place: {v}");
    assert!(v.to_string().contains("resident-budget-gib"), "the engine's own line is what a person gets: {s} {v}");
    assert!(h.running().is_none(), "nothing was published for a start the engine refused");
}

/// An explicit choice of layers and context is the person's own: the estimate is shown beside it and does not stop it.
#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_layer_and_context_choice_is_started_even_when_the_estimate_says_no() {
    let t = tempfile::tempdir().unwrap();
    let r = rig_full(t.path(), "127.0.0.1:0", SecurityConfig::default(), 0, Some(EngineId::LlamaCpp), plinth_engines::Backend::Cuda12, Some(vec![device("CUDA0", "Test GPU")])).await;
    let c = client();
    put_sparse_qwen4(t.path(), ALPHA, 13 << 30);
    r.m.set_hardware_override(Some(gpu_pc(Some(6000))));
    let (s, v) = post(&c, format!("{}/plinth/v1/models/profiles", r.base), &json!({"model": ALPHA, "profile": {"name": "Explicit", "engine": "llama_cpp", "context": 32768, "gpu_layers": 99}})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/settings", r.base), &json!({"model": ALPHA, "auto_load": "allow", "default_profile": "Explicit"})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = post(&c, format!("{}/plinth/v1/models/fit", r.base), &json!({"model": ALPHA, "profile": "Explicit", "engine": "llama_cpp"})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!((v["report"]["fits"].as_bool(), v["report"]["code"].as_str()), (Some(false), Some("not_enough_vram")), "{v}");
    let (s, v) = post(&c, format!("{}/v1/chat/completions", r.base), &chat("alpha")).await;
    assert_eq!(s, 200, "an explicit choice is started; the estimate is only shown: {v}");
    r.h.stop().await.unwrap();
}
