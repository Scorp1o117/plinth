//! Who may change things through the management API on this PC (Windows users other than the one running Plinth, other
//! programs, web pages from other localhost ports): only a request that carries the local management token, which lives in
//! the user's Credential Manager. Reading status stays open on loopback. See `plinth_runtime::local_token`.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use common::*;
use plinth_engines::gateway::{Gateway, GatewayConfig, SecurityConfig};
use plinth_engines::host::EngineHost;
use plinth_engines::manage::HostManager;
use plinth_engines::*;
use serde_json::{json, Value};

const HEADER: &str = plinth_runtime::local_token::HEADER;
const KEY: &str = "test-access-key-0123456789abcdef";
const MKEY: &str = "test-manage-key-0123456789abcdef";

/// Re-run by the supervisor as the "engine" process; never part of a normal test run.
#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn bare() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

struct Rig {
    h: Arc<EngineHost>,
    base: String,
    shutdowns: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
    _m: Arc<HostManager>,
}

async fn rig(security: SecurityConfig, token: Option<plinth_runtime::local_token::LocalToken>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security, local_token: token, ..Default::default() }).await.unwrap();
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    let h = Arc::new(EngineHost::new(Library::new(dir.path().join("lib")), gw));
    let m = HostManager::attach_llama_cpp(&h);
    let shutdowns = Arc::new(AtomicUsize::new(0));
    let s2 = shutdowns.clone();
    h.gateway.set_shutdown_hook(Some(Arc::new(move || {
        s2.fetch_add(1, Ordering::SeqCst);
    })));
    Rig { h, base, shutdowns, _dir: dir, _m: m }
}

/// Every route that changes something (or could): method and path.
const WRITES: &[(&str, &str)] = &[
    ("POST", "/plinth/v1/stop"),
    ("POST", "/plinth/v1/shutdown"),
    ("POST", "/plinth/v1/models/load"),
    ("POST", "/plinth/v1/models/settings"),
    ("POST", "/plinth/v1/models/profiles"),
    ("POST", "/plinth/v1/models/profiles/delete"),
    ("POST", "/plinth/v1/models/fit"),
    ("POST", "/plinth/v1/autoload"),
    ("POST", "/plinth/v1/bench"),
    ("POST", "/plinth/v1/bench/cancel"),
    ("POST", "/plinth/v1/anything-else"),
    ("PUT", "/plinth/v1/models/settings"),
    ("DELETE", "/plinth/v1/models/profiles"),
    ("PATCH", "/plinth/v1/autoload"),
];

fn req(c: &reqwest::Client, method: &str, url: String) -> reqwest::RequestBuilder {
    c.request(method.parse().unwrap(), url).json(&json!({}))
}

#[tokio::test(flavor = "multi_thread")]
async fn another_program_on_this_pc_gets_401_on_every_state_changing_route() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = bare();
    for (m, p) in WRITES {
        let resp = req(&c, m, format!("{}{p}", r.base)).send().await.unwrap();
        assert_eq!(resp.status(), 401, "{m} {p} without the token");
        let v: Value = resp.json().await.unwrap();
        assert_eq!(v["error"]["code"], "local_token_required", "{m} {p}: {v}");
        // a wrong token, a truncated one, one with the right text in the wrong header and the access key are no better
        for (name, value) in [(HEADER, "wrong-token-0123456789-abcdefghijklmnopqrstuvwxyz"), (HEADER, &LOCAL_TOKEN[..20]), ("authorization", &format!("Bearer {LOCAL_TOKEN}")), ("x-api-key", LOCAL_TOKEN)] {
            let resp = req(&c, m, format!("{}{p}", r.base)).header(name, value).send().await.unwrap();
            assert_eq!(resp.status(), 401, "{m} {p} with {name}: {value}");
        }
    }
    // the shutdown hook was never reached
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_the_token_the_same_routes_work() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = client_with_token();
    // stop with nothing loaded is 409 (it got through), autoload settings is 200, a bench cancel with none running is 409
    for (m, p, want) in [("POST", "/plinth/v1/stop", 409u16), ("POST", "/plinth/v1/autoload", 200), ("POST", "/plinth/v1/bench/cancel", 409)] {
        let resp = req(&c, m, format!("{}{p}", r.base)).send().await.unwrap();
        assert_eq!(resp.status(), want, "{m} {p}: {}", resp.text().await.unwrap());
    }
    for (m, p) in WRITES {
        let resp = req(&c, m, format!("{}{p}", r.base)).send().await.unwrap();
        assert_ne!(resp.status(), 401, "{m} {p} with the token");
        assert_ne!(resp.status(), 503, "{m} {p} with the token");
    }
    // shutdown: 200 and the hook ran (WRITES above also hit it once)
    let before = r.shutdowns.load(Ordering::SeqCst);
    let resp = c.post(format!("{}/plinth/v1/shutdown", r.base)).json(&json!({})).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), before + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn reading_status_stays_open_and_shows_neither_the_token_nor_paths() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = bare();
    for p in ["/plinth/v1/status", "/plinth/v1/models", "/plinth/v1/metrics", "/plinth/v1/running", "/plinth/v1/autoload", "/plinth/v1/bench", "/health", "/plinth/status"] {
        let resp = c.get(format!("{}{p}", r.base)).send().await.unwrap();
        assert_eq!(resp.status(), 200, "{p}");
        let text = resp.text().await.unwrap();
        assert!(!text.contains(LOCAL_TOKEN), "{p} must not show the token");
        assert!(!text.to_ascii_lowercase().contains("x-plinth-local-token"), "{p}");
    }
    // the status of the running gateway lists no secret
    let v: Value = c.get(format!("{}/plinth/v1/status", r.base)).send().await.unwrap().json().await.unwrap();
    let text = v.to_string();
    assert!(!text.contains("token") && !text.contains(KEY), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_without_a_token_changes_nothing_through_the_api() {
    let r = rig(SecurityConfig::default(), None).await;
    for c in [bare(), client_with_token()] {
        for (m, p) in WRITES {
            let resp = req(&c, m, format!("{}{p}", r.base)).send().await.unwrap();
            assert_eq!(resp.status(), 503, "{m} {p}");
        }
    }
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 0);
    // reads and inference are not affected
    assert_eq!(bare().get(format!("{}/plinth/v1/status", r.base)).send().await.unwrap().status(), 200);
    // the token can be handed over later
    r.h.gateway.set_local_token(Some(local_token()));
    assert_eq!(client_with_token().post(format!("{}/plinth/v1/autoload", r.base)).json(&json!({})).send().await.unwrap().status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_web_page_on_another_localhost_port_is_refused_on_management_but_not_on_inference() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = client_with_token();
    let page = "http://localhost:5173";
    // management: refused for reads and writes, even with the token
    for (m, p) in [("GET", "/plinth/v1/status"), ("GET", "/plinth/v1/models"), ("POST", "/plinth/v1/stop"), ("POST", "/plinth/v1/shutdown"), ("OPTIONS", "/plinth/v1/stop")] {
        let resp = req(&c, m, format!("{}{p}", r.base)).header("origin", page).send().await.unwrap();
        assert_eq!(resp.status(), 403, "{m} {p} from {page}");
        let v: Value = resp.json().await.unwrap();
        assert_eq!(v["error"]["code"], "origin_not_allowed", "{v}");
    }
    for o in ["http://127.0.0.1:5173", "http://localhost", "https://localhost:1420", "http://tauri.localhost.evil.test", "http://evil.test", "null", "tauri://localhost.evil.test"] {
        let resp = c.get(format!("{}/plinth/v1/status", r.base)).header("origin", o).send().await.unwrap();
        assert_eq!(resp.status(), 403, "origin {o}");
    }
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 0);
    // inference keeps today's rule: a local page may read the model list
    let resp = c.get(format!("{}/v1/models", r.base)).header("origin", page).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    // the app's own page may read status, and still needs the token to change anything
    for o in ["http://tauri.localhost", "https://tauri.localhost", "tauri://localhost"] {
        let resp = bare().get(format!("{}/plinth/v1/status", r.base)).header("origin", o).send().await.unwrap();
        assert_eq!(resp.status(), 200, "origin {o}");
        let resp = bare().post(format!("{}/plinth/v1/autoload", r.base)).header("origin", o).json(&json!({})).send().await.unwrap();
        assert_eq!(resp.status(), 401, "origin {o} without the token");
        let resp = c.post(format!("{}/plinth/v1/autoload", r.base)).header("origin", o).json(&json!({})).send().await.unwrap();
        assert_eq!(resp.status(), 200, "origin {o} with the token");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_mode_keeps_its_keys_and_adds_the_token_for_this_pc() {
    let sec = SecurityConfig { management_remote: true, management_key: Some(MKEY.into()), ..SecurityConfig::remote_with_key(KEY) };
    let r = rig(sec, Some(local_token())).await;
    let post = |c: &reqwest::Client, key: Option<&str>| {
        let mut b = c.post(format!("{}/plinth/v1/autoload", r.base)).json(&json!({}));
        if let Some(k) = key {
            b = b.bearer_auth(k);
        }
        b
    };
    // no key: 401 as before; the key alone is not enough from this PC; key and token pass
    assert_eq!(post(&client_with_token(), None).send().await.unwrap().status(), 401);
    let resp = post(&bare(), Some(MKEY)).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "local_token_required", "{v}");
    assert_eq!(post(&client_with_token(), Some(KEY)).send().await.unwrap().status(), 401, "the access key does not open management when a management key is set");
    assert_eq!(post(&client_with_token(), Some(MKEY)).send().await.unwrap().status(), 200);
    // reads keep the key rule only
    assert_eq!(bare().get(format!("{}/plinth/v1/status", r.base)).bearer_auth(MKEY).send().await.unwrap().status(), 200);
    assert_eq!(bare().get(format!("{}/plinth/v1/status", r.base)).send().await.unwrap().status(), 401);
}

#[test]
fn the_config_and_the_token_hide_their_value_in_debug_output() {
    let cfg = GatewayConfig { local_token: Some(local_token()), ..Default::default() };
    let shown = format!("{cfg:?} {cfg:#?}");
    assert!(!shown.contains(LOCAL_TOKEN), "{shown}");
}
