//! Who may change things through the management API on this PC (Windows users other than the one running Plinth, other
//! programs, web pages from other localhost ports): only a request that proves it knows the local management token, which
//! lives in the user's Credential Manager and is never sent. The caller first makes the gateway prove the same, so a program
//! that took the port while Plinth was not running gets nothing. Reading status stays open on loopback. See
//! `plinth_runtime::local_peer` and `plinth_runtime::local_token`.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use plinth_engines::gateway::{Gateway, GatewayConfig, SecurityConfig};
use plinth_engines::host::EngineHost;
use plinth_engines::manage::HostManager;
use plinth_engines::*;
use plinth_runtime::local_peer::{self, PeerError, PROOF_HEADER};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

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

/// The client the app and the command line use: no redirect, no proxy.
fn strict() -> reqwest::Client {
    local_peer::client_builder().build().unwrap()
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
    // The instance definitions and lifecycle (docs/instances-v1.md section 4.6): the same class and the same proof.
    ("POST", "/plinth/v1/instances"),
    ("DELETE", "/plinth/v1/instances/coder"),
    ("POST", "/plinth/v1/instances/coder/start"),
    ("POST", "/plinth/v1/instances/coder/stop"),
    ("POST", "/plinth/v1/instances/coder/restart"),
];

fn req(c: &reqwest::Client, method: &str, url: String) -> reqwest::RequestBuilder {
    c.request(method.parse().unwrap(), url).json(&json!({}))
}

/// A signed request with an empty JSON object as its body.
async fn write(c: &reqwest::Client, base: &str, method: &str, target: &str) -> reqwest::RequestBuilder {
    signed(c, base, method, target, Some(&json!({}))).await
}

/// A proof header for one request, made the way the clients make it.
async fn proof_for(base: &str, method: &str, target: &str, body: &[u8]) -> String {
    local_peer::prove(&strict(), base, &local_token(), method, target, body).await.unwrap_or_else(|e| panic!("{e}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn another_program_on_this_pc_gets_401_on_every_state_changing_route() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = bare();
    let junk = base64url_of(&[7u8; 32]);
    for (m, p) in WRITES {
        let resp = req(&c, m, format!("{}{p}", r.base)).send().await.unwrap();
        assert_eq!(resp.status(), 401, "{m} {p} without a proof");
        let v: Value = resp.json().await.unwrap();
        assert_eq!(v["error"]["code"], "local_token_required", "{m} {p}: {v}");
        // a made-up proof, a proof for a challenge that was never issued, the token itself in a header, in a bearer and the access key
        // are no better
        for (name, value) in [
            (PROOF_HEADER, "not-a-proof".to_string()),
            (PROOF_HEADER, format!("{junk}.{junk}")),
            (PROOF_HEADER, LOCAL_TOKEN.to_string()),
            ("x-plinth-local-token", LOCAL_TOKEN.to_string()),
            ("authorization", format!("Bearer {LOCAL_TOKEN}")),
            ("x-api-key", LOCAL_TOKEN.to_string()),
        ] {
            let resp = req(&c, m, format!("{}{p}", r.base)).header(name, value.as_str()).send().await.unwrap();
            assert_eq!(resp.status(), 401, "{m} {p} with {name}");
        }
    }
    // the shutdown hook was never reached
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 0);
}

fn base64url_of(b: &[u8]) -> String {
    plinth_runtime::settings::base64url(b)
}

#[tokio::test(flavor = "multi_thread")]
async fn with_a_proof_the_same_routes_work() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = strict();
    // stop with nothing loaded is 409 (it got through), autoload settings is 200, a bench cancel with none running is 409
    for (m, p, want) in [("POST", "/plinth/v1/stop", 409u16), ("POST", "/plinth/v1/autoload", 200), ("POST", "/plinth/v1/bench/cancel", 409)] {
        let resp = write(&c, &r.base, m, p).await.send().await.unwrap();
        assert_eq!(resp.status(), want, "{m} {p}: {}", resp.text().await.unwrap());
    }
    for (m, p) in WRITES {
        let resp = write(&c, &r.base, m, p).await.send().await.unwrap();
        assert_ne!(resp.status(), 401, "{m} {p} with a proof");
        assert_ne!(resp.status(), 503, "{m} {p} with a proof");
    }
    // shutdown: 200 and the hook ran (WRITES above also hit it once)
    let before = r.shutdowns.load(Ordering::SeqCst);
    let resp = write(&c, &r.base, "POST", "/plinth/v1/shutdown").await.send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), before + 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_send_helper_does_the_whole_exchange() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let resp = local_peer::send_signed(&strict(), &r.base, &local_token(), reqwest::Method::POST, "/plinth/v1/autoload", Some(&json!({"idle_unload_minutes": 5})), |rb| rb).await.unwrap();
    assert_eq!(resp.status(), 200);
    let v: Value = bare().get(format!("{}/plinth/v1/autoload", r.base)).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["idle_unload_minutes"], 5, "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_captured_proof_cannot_be_used_again() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = bare();
    let body = b"{}".to_vec();
    let proof = proof_for(&r.base, "POST", "/plinth/v1/autoload", &body).await;
    let send = |proof: String| {
        let rb = c.post(format!("{}/plinth/v1/autoload", r.base)).header(PROOF_HEADER, proof).header("content-type", "application/json").body(body.clone());
        async move { rb.send().await.unwrap() }
    };
    assert_eq!(send(proof.clone()).await.status(), 200, "the first use");
    let again = send(proof.clone()).await;
    assert_eq!(again.status(), 401, "a replay of the same request");
    let v: Value = again.json().await.unwrap();
    assert_eq!(v["error"]["code"], "local_token_required");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_works_for_the_one_request_it_was_made_for_and_for_nothing_else() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = bare();
    let url = |p: &str| format!("{}{p}", r.base);
    // another path
    let proof = proof_for(&r.base, "POST", "/plinth/v1/autoload", b"{}").await;
    let resp = c.post(url("/plinth/v1/stop")).header(PROOF_HEADER, proof.as_str()).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401, "a proof for /autoload used on /stop");
    // the wrong guess used the nonce up: the request it was made for is refused now as well
    let resp = c.post(url("/plinth/v1/autoload")).header(PROOF_HEADER, proof.as_str()).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401, "the nonce is gone after one use");
    // another body
    let proof = proof_for(&r.base, "POST", "/plinth/v1/autoload", b"{}").await;
    let resp = c.post(url("/plinth/v1/autoload")).header(PROOF_HEADER, proof.as_str()).header("content-type", "application/json").body(r#"{"allow_remote":true}"#).send().await.unwrap();
    assert_eq!(resp.status(), 401, "another body");
    // another method
    let proof = proof_for(&r.base, "POST", "/plinth/v1/autoload", b"{}").await;
    let resp = c.put(url("/plinth/v1/autoload")).header(PROOF_HEADER, proof.as_str()).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401, "another method");
    // another query
    let proof = proof_for(&r.base, "POST", "/plinth/v1/autoload", b"{}").await;
    let resp = c.post(url("/plinth/v1/autoload?x=1")).header(PROOF_HEADER, proof.as_str()).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401, "another query");
    // a proof for a GET is no use for anything that changes something
    let proof = proof_for(&r.base, "GET", "/plinth/v1/status", b"").await;
    let resp = c.post(url("/plinth/v1/shutdown")).header(PROOF_HEADER, proof.as_str()).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401);
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_made_after_the_nonce_expired_is_refused() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    r.h.gateway.set_challenge_ttl(Duration::from_millis(200));
    let c = bare();
    let proof = proof_for(&r.base, "POST", "/plinth/v1/autoload", b"{}").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let resp = c.post(format!("{}/plinth/v1/autoload", r.base)).header(PROOF_HEADER, proof.as_str()).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401, "expired");
    // inside its time the same thing works
    r.h.gateway.set_challenge_ttl(Duration::from_secs(30));
    let proof = proof_for(&r.base, "POST", "/plinth/v1/autoload", b"{}").await;
    let resp = c.post(format!("{}/plinth/v1/autoload", r.base)).header(PROOF_HEADER, proof.as_str()).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_challenge_is_answered_without_credentials_and_shows_no_token() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = bare();
    let nonce = base64url_of(&[3u8; 32]);
    let resp = c.get(format!("{}/plinth/v1/auth/challenge?c={nonce}", r.base)).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    let text = resp.text().await.unwrap();
    assert!(!text.contains(LOCAL_TOKEN), "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert!(v["server_nonce"].as_str().is_some_and(|s| s.len() == 43) && v["server_proof"].as_str().is_some_and(|s| s.len() == 43), "{v}");
    // the nonce must be 32 bytes of base64url
    for bad in ["", "c=", "c=abc", "c=!!!", "x=1"] {
        let u = if bad.is_empty() { format!("{}/plinth/v1/auth/challenge", r.base) } else { format!("{}/plinth/v1/auth/challenge?{bad}", r.base) };
        assert_eq!(c.get(u).send().await.unwrap().status(), 400, "{bad}");
    }
    // POST on that route is a state-changing request like any other
    assert_eq!(c.post(format!("{}/plinth/v1/auth/challenge?c={nonce}", r.base)).send().await.unwrap().status(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_proof_from_this_pc_stands_in_for_every_key_so_no_key_is_ever_sent() {
    let sec = SecurityConfig { management_remote: true, management_key: Some(MKEY.into()), ..SecurityConfig::remote_with_key(KEY) };
    assert!(!sec.loopback_exempt);
    let r = rig(sec, Some(local_token())).await;
    let (tok, c) = (local_token(), strict());
    let get = |target: &'static str| local_peer::send_signed(&c, &r.base, &tok, reqwest::Method::GET, target, None, |rb| rb);
    // reads: management and inference, with no key at all
    for target in ["/plinth/v1/status", "/plinth/v1/models", "/plinth/v1/bench", "/v1/models", "/health"] {
        assert_eq!(get(target).await.unwrap().status(), 200, "{target}");
    }
    // the same requests without a proof still need the key
    for target in ["/plinth/v1/status", "/v1/models"] {
        assert_eq!(bare().get(format!("{}{target}", r.base)).send().await.unwrap().status(), 401, "{target} without a proof or a key");
    }
    // a write, a management one and an inference one
    let resp = local_peer::send_signed(&c, &r.base, &tok, reqwest::Method::POST, "/plinth/v1/autoload", Some(&json!({})), |rb| rb).await.unwrap();
    assert_eq!(resp.status(), 200);
    let chat = json!({"model": "x", "messages": [{"role": "user", "content": "hi"}]});
    let resp = local_peer::send_signed(&c, &r.base, &tok, reqwest::Method::POST, "/v1/chat/completions", Some(&chat), |rb| rb).await.unwrap();
    assert!(![401, 403].contains(&resp.status().as_u16()), "an inference request with a proof is admitted: {}", resp.status());
    // a proof for one request admits only that request
    let proof = proof_for(&r.base, "GET", "/plinth/v1/status", b"").await;
    let resp = bare().get(format!("{}/plinth/v1/models", r.base)).header(PROOF_HEADER, proof).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    // a proof that does not hold is refused, even with a good key beside it
    let resp = bare().get(format!("{}/plinth/v1/status", r.base)).bearer_auth(MKEY).header(PROOF_HEADER, "not-a-proof").send().await.unwrap();
    assert_eq!(resp.status(), 401);
    // the keys keep their meaning for a request without a proof (other devices use them; so does a script)
    assert_eq!(bare().get(format!("{}/plinth/v1/status", r.base)).bearer_auth(MKEY).send().await.unwrap().status(), 200);
    assert_eq!(bare().get(format!("{}/v1/models", r.base)).bearer_auth(KEY).send().await.unwrap().status(), 200);
    // and a write from this PC with only a key is still refused: it needs the proof
    let resp = bare().post(format!("{}/plinth/v1/autoload", r.base)).bearer_auth(MKEY).json(&json!({})).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "local_token_required", "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_relay_in_front_of_a_gateway_with_remote_management_on_reads_no_key_and_no_token() {
    let sec = SecurityConfig { management_remote: true, management_key: Some(MKEY.into()), ..SecurityConfig::remote_with_key(KEY) };
    assert!(!sec.loopback_exempt);
    let r = rig(sec, Some(local_token())).await;
    let (via, recorded) = relay(&r.base).await;
    let (tok, c) = (local_token(), strict());
    let chat = json!({"model": "x", "stream": true, "messages": [{"role": "user", "content": "hi"}]});
    // what the command line and the app do: status, a speed test (start and polls), a chat, stop, shutdown
    let calls: [(reqwest::Method, &str, Option<&Value>); 7] = [
        (reqwest::Method::GET, "/plinth/v1/status", None),
        (reqwest::Method::POST, "/plinth/v1/bench", Some(&json!({}))),
        (reqwest::Method::GET, "/plinth/v1/bench", None),
        (reqwest::Method::POST, "/v1/chat/completions", Some(&chat)),
        (reqwest::Method::POST, "/plinth/v1/stop", Some(&json!({}))),
        (reqwest::Method::POST, "/plinth/v1/autoload", Some(&json!({"idle_unload_minutes": 3}))),
        (reqwest::Method::POST, "/plinth/v1/shutdown", Some(&json!({}))),
    ];
    for (m, target, body) in calls {
        let resp = local_peer::send_signed(&c, &via, &tok, m.clone(), target, body, |rb| rb).await.unwrap();
        assert!(![401, 403].contains(&resp.status().as_u16()), "{m} {target} through the relay: {}", resp.status());
    }
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 1);
    let bytes = recorded.lock().unwrap().clone();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let lower = text.to_ascii_lowercase();
    assert!(text.contains("POST /plinth/v1/shutdown") && text.contains(PROOF_HEADER), "the relay saw the requests");
    for secret in [LOCAL_TOKEN, MKEY, KEY] {
        assert!(!text.contains(secret), "{secret} went over the wire");
    }
    assert!(!lower.contains("authorization") && !lower.contains("x-api-key") && !lower.contains("bearer"), "a key header went over the wire");
    // what the relay recorded cannot be replayed
    let mut start = text.len();
    for line in ["POST /plinth/v1/shutdown", "POST /plinth/v1/stop", "GET /plinth/v1/status"] {
        let i = text.find(line).expect(line);
        start = start.min(i);
        let end = text[i..].find("\r\n\r\n").map(|e| i + e + 4).unwrap();
        let body_len = text[i..end].to_ascii_lowercase().split("content-length:").nth(1).and_then(|s| s.split("\r\n").next()).and_then(|s| s.trim().parse::<usize>().ok()).unwrap_or(0);
        let mut s = TcpStream::connect(r.base.trim_start_matches("http://")).await.unwrap();
        s.write_all(text[i..end + body_len].as_bytes()).await.unwrap();
        let mut got = vec![0u8; 2048];
        let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut got)).await.unwrap().unwrap();
        let head = String::from_utf8_lossy(&got[..n]).into_owned();
        assert!(head.starts_with("HTTP/1.1 401"), "{line} replayed: {head}");
    }
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 1, "the replay did not shut anything down");
    let _ = start;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_proof_covers_the_query_as_it_goes_on_the_wire() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    // a space and a non-ASCII character: the URL parser encodes them, and the proof is made over the encoded text
    for target in ["/plinth/v1/autoload?note=a b&x=\u{e9}", "/plinth/v1/autoload?name=\u{4e2d}\u{6587}%20x", "/plinth/v1/x/../autoload?a=1"] {
        let resp = local_peer::send_signed(&strict(), &r.base, &local_token(), reqwest::Method::POST, target, Some(&json!({})), |rb| rb).await.unwrap();
        assert_eq!(resp.status(), 200, "{target}: {}", resp.text().await.unwrap());
    }
    // the text as typed is not what is sent: a proof over it is refused
    let typed = "/plinth/v1/autoload?note=a b";
    let proof = proof_for(&r.base, "POST", typed, b"{}").await;
    let (url, wire) = local_peer::wire_target(&r.base, typed).unwrap();
    assert_ne!(wire, typed);
    let resp = bare().post(url).header(PROOF_HEADER, proof).header("content-type", "application/json").body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_that_does_not_know_the_token_is_not_trusted_and_gets_nothing() {
    // another token: the gateway of someone else, or a program that took the port
    let other = plinth_runtime::local_token::LocalToken::parse("another-local-token-0123456789-abcdefghijklmnopq").unwrap();
    let r = rig(SecurityConfig::default(), Some(other)).await;
    let e = local_peer::prove(&strict(), &r.base, &local_token(), "POST", "/plinth/v1/stop", b"{}").await.unwrap_err();
    assert!(matches!(e, PeerError::Unverified(_)), "{e}");
    assert!(local_peer::send_signed(&strict(), &r.base, &local_token(), reqwest::Method::POST, "/plinth/v1/shutdown", None, |rb| rb).await.is_err());
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 0);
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
        assert!(!text.to_ascii_lowercase().contains("local-token"), "{p}");
    }
    // the status of the running gateway lists no secret
    let v: Value = c.get(format!("{}/plinth/v1/status", r.base)).send().await.unwrap().json().await.unwrap();
    let text = v.to_string();
    assert!(!text.contains("token") && !text.contains(KEY), "{text}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_gateway_without_a_token_changes_nothing_through_the_api() {
    let r = rig(SecurityConfig::default(), None).await;
    let c = bare();
    for (m, p) in WRITES {
        let resp = req(&c, m, format!("{}{p}", r.base)).send().await.unwrap();
        assert_eq!(resp.status(), 503, "{m} {p}");
    }
    // a client cannot even start: the challenge is refused, and it says so
    let e = local_peer::prove(&strict(), &r.base, &local_token(), "POST", "/plinth/v1/stop", b"{}").await.unwrap_err();
    assert!(matches!(e, PeerError::Refused { status: 503, .. }), "{e}");
    assert_eq!(r.shutdowns.load(Ordering::SeqCst), 0);
    // reads and inference are not affected
    assert_eq!(bare().get(format!("{}/plinth/v1/status", r.base)).send().await.unwrap().status(), 200);
    // the token can be handed over later
    r.h.gateway.set_local_token(Some(local_token()));
    assert_eq!(write(&strict(), &r.base, "POST", "/plinth/v1/autoload").await.send().await.unwrap().status(), 200);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_web_page_on_another_localhost_port_is_refused_on_management_but_not_on_inference() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let c = strict();
    let page = "http://localhost:5173";
    // management: refused for reads and writes, even with a proof
    for (m, p) in [("GET", "/plinth/v1/status"), ("GET", "/plinth/v1/models"), ("POST", "/plinth/v1/stop"), ("POST", "/plinth/v1/shutdown"), ("OPTIONS", "/plinth/v1/stop")] {
        let rb = if m == "POST" { write(&c, &r.base, m, p).await } else { req(&c, m, format!("{}{p}", r.base)) };
        let resp = rb.header("origin", page).send().await.unwrap();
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
    // the app's own page may read status, and still needs a proof to change anything
    for o in ["http://tauri.localhost", "https://tauri.localhost", "tauri://localhost"] {
        let resp = bare().get(format!("{}/plinth/v1/status", r.base)).header("origin", o).send().await.unwrap();
        assert_eq!(resp.status(), 200, "origin {o}");
        let resp = bare().post(format!("{}/plinth/v1/autoload", r.base)).header("origin", o).json(&json!({})).send().await.unwrap();
        assert_eq!(resp.status(), 401, "origin {o} without a proof");
        let resp = write(&c, &r.base, "POST", "/plinth/v1/autoload").await.header("origin", o).send().await.unwrap();
        assert_eq!(resp.status(), 200, "origin {o} with a proof");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn remote_mode_keeps_its_keys_for_other_devices_and_needs_no_key_with_a_proof_on_this_pc() {
    let sec = SecurityConfig { management_remote: true, management_key: Some(MKEY.into()), ..SecurityConfig::remote_with_key(KEY) };
    let r = rig(sec, Some(local_token())).await;
    let c = strict();
    // from this PC: the proof alone passes, no key
    assert_eq!(write(&c, &r.base, "POST", "/plinth/v1/autoload").await.send().await.unwrap().status(), 200, "a proof without a key");
    // a key alone is not enough for a change from this PC
    let resp = bare().post(format!("{}/plinth/v1/autoload", r.base)).bearer_auth(MKEY).json(&json!({})).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "local_token_required", "the key alone is not enough from this PC: {v}");
    // no proof and no key: 401 for key_required as before; the access key does not open management when a management key is set
    assert_eq!(bare().post(format!("{}/plinth/v1/autoload", r.base)).json(&json!({})).send().await.unwrap().status(), 401);
    // reads keep the key rule when there is no proof
    assert_eq!(bare().get(format!("{}/plinth/v1/status", r.base)).bearer_auth(MKEY).send().await.unwrap().status(), 200);
    assert_eq!(bare().get(format!("{}/plinth/v1/status", r.base)).bearer_auth(KEY).send().await.unwrap().status(), 401, "the access key does not open management when a management key is set");
    assert_eq!(bare().get(format!("{}/plinth/v1/status", r.base)).send().await.unwrap().status(), 401);
}

#[test]
fn the_config_and_the_token_hide_their_value_in_debug_output() {
    let cfg = GatewayConfig { local_token: Some(local_token()), ..Default::default() };
    let shown = format!("{cfg:?} {cfg:#?}");
    assert!(!shown.contains(LOCAL_TOKEN), "{shown}");
}

// ------------------------------------------------------------------------------------------------ listeners that are not Plinth

/// What a listener got: one entry per request head, as text.
type Seen = Arc<Mutex<Vec<String>>>;

/// A listener that answers everything with `answer` (a complete HTTP response) and keeps what it received.
async fn fake_listener(answer: impl Fn(&str) -> String + Send + Sync + 'static) -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", l.local_addr().unwrap());
    let seen: Seen = Arc::default();
    let (s2, answer) = (seen.clone(), Arc::new(answer));
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = l.accept().await else { return };
            let (s3, answer) = (s2.clone(), answer.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                // read request heads one after the other (a client may reuse the connection)
                while let Ok(n) = sock.read(&mut chunk).await {
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&buf[..end]).into_owned();
                        let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())).unwrap_or(0);
                        if buf.len() < end + 4 + len {
                            break;
                        }
                        let body = String::from_utf8_lossy(&buf[end + 4..end + 4 + len]).into_owned();
                        buf.drain(..end + 4 + len);
                        s3.lock().unwrap().push(format!("{head}\r\n\r\n{body}"));
                        if sock.write_all(answer(&head).as_bytes()).await.is_err() {
                            return;
                        }
                    }
                }
            });
        }
    });
    (origin, seen)
}

fn http_json(status: &str, body: &str) -> String {
    format!("HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_with_a_wrong_proof_gets_the_challenge_and_nothing_else() {
    let wrong = http_json("200 OK", &json!({"server_nonce": base64url_of(&[1u8; 32]), "server_proof": base64url_of(&[2u8; 32]), "expires_in": 30}).to_string());
    let (origin, seen) = fake_listener(move |_| wrong.clone()).await;
    let e = local_peer::send_signed(&strict(), &origin, &local_token(), reqwest::Method::POST, "/plinth/v1/shutdown", Some(&json!({})), |rb| rb.bearer_auth(MKEY)).await.unwrap_err();
    assert!(matches!(e, PeerError::Unverified(_)), "{e}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "only the challenge: {seen:?}");
    assert!(seen[0].starts_with("GET /plinth/v1/auth/challenge?c="), "{}", seen[0]);
    let all = seen.join("\n").to_ascii_lowercase();
    for secret in [LOCAL_TOKEN.to_ascii_lowercase(), MKEY.to_string(), "authorization".into(), PROOF_HEADER.to_string()] {
        assert!(!all.contains(&secret), "{secret} reached the listener: {all}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listener_that_is_not_plinth_at_all_is_not_trusted_either() {
    for answer in [http_json("200 OK", "<html>hello</html>"), http_json("200 OK", "{}"), http_json("404 Not Found", "{}"), http_json("500 Internal Server Error", "{}")] {
        let (origin, seen) = fake_listener(move |_| answer.clone()).await;
        let e = local_peer::prove(&strict(), &origin, &local_token(), "POST", "/plinth/v1/stop", b"{}").await.unwrap_err();
        assert!(matches!(e, PeerError::Unverified(_)), "{e}");
        assert_eq!(seen.lock().unwrap().len(), 1);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_redirect_from_the_management_address_is_not_followed() {
    let (target, target_seen) = fake_listener(|_| http_json("200 OK", "{}")).await;
    let to = format!("{target}/plinth/v1/auth/challenge");
    for status in ["301 Moved Permanently", "302 Found", "307 Temporary Redirect", "308 Permanent Redirect"] {
        let to = to.clone();
        let (origin, seen) = fake_listener(move |_| format!("HTTP/1.1 {status}\r\nlocation: {to}\r\ncontent-length: 0\r\n\r\n")).await;
        // the challenge
        let e = local_peer::prove(&strict(), &origin, &local_token(), "POST", "/plinth/v1/stop", b"{}").await.unwrap_err();
        assert!(matches!(e, PeerError::Unverified(_)), "{status}: {e}");
        assert_eq!(seen.lock().unwrap().len(), 1, "{status}");
        // a plain request of the same client, as `plinth status --key` makes it
        let resp = strict().get(format!("{origin}/plinth/v1/status")).bearer_auth(MKEY).send().await.unwrap();
        assert_eq!(resp.status().as_u16(), status[..3].parse::<u16>().unwrap(), "the redirect itself is the answer");
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(target_seen.lock().unwrap().is_empty(), "the redirect target got a request: {:?}", target_seen.lock().unwrap());
}

/// A relay in front of a gateway that records what the client sent.
async fn relay(to: &str) -> (String, Arc<Mutex<Vec<u8>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", l.local_addr().unwrap());
    let seen: Arc<Mutex<Vec<u8>>> = Arc::default();
    let (s2, to) = (seen.clone(), to.trim_start_matches("http://").to_string());
    tokio::spawn(async move {
        loop {
            let Ok((client, _)) = l.accept().await else { return };
            let (s3, to) = (s2.clone(), to.clone());
            tokio::spawn(async move {
                let Ok(server) = TcpStream::connect(&to).await else { return };
                let (mut cr, mut cw) = client.into_split();
                let (mut sr, mut sw) = server.into_split();
                let up = async {
                    let mut b = [0u8; 4096];
                    while let Ok(n) = cr.read(&mut b).await {
                        if n == 0 || sw.write_all(&b[..n]).await.is_err() {
                            break;
                        }
                        s3.lock().unwrap().extend_from_slice(&b[..n]);
                    }
                };
                let down = async {
                    let mut b = [0u8; 4096];
                    while let Ok(n) = sr.read(&mut b).await {
                        if n == 0 || cw.write_all(&b[..n]).await.is_err() {
                            break;
                        }
                    }
                };
                tokio::select! { _ = up => {}, _ = down => {} }
            });
        }
    });
    (origin, seen)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_program_in_between_never_sees_the_token_and_cannot_replay_what_it_saw() {
    let r = rig(SecurityConfig::default(), Some(local_token())).await;
    let (via, recorded) = relay(&r.base).await;
    // the user's own request goes through the relay and works
    let resp = local_peer::send_signed(&strict(), &via, &local_token(), reqwest::Method::POST, "/plinth/v1/autoload", Some(&json!({"idle_unload_minutes": 7})), |rb| rb).await.unwrap();
    assert_eq!(resp.status(), 200);
    let bytes = recorded.lock().unwrap().clone();
    let text = String::from_utf8_lossy(&bytes).into_owned();
    assert!(!text.contains(LOCAL_TOKEN), "the token went over the wire");
    assert!(text.contains(PROOF_HEADER), "{text}");
    // replay what it recorded: the POST, exactly as sent
    let start = text.find("POST /plinth/v1/autoload").expect("the recorded request");
    let mut s = TcpStream::connect(r.base.trim_start_matches("http://")).await.unwrap();
    s.write_all(text[start..].as_bytes()).await.unwrap();
    let mut got = vec![0u8; 2048];
    let n = tokio::time::timeout(Duration::from_secs(5), s.read(&mut got)).await.unwrap().unwrap();
    let head = String::from_utf8_lossy(&got[..n]).into_owned();
    assert!(head.starts_with("HTTP/1.1 401"), "{head}");
}
