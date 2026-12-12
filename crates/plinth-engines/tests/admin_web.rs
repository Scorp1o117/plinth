//! The 0.1.8 managed Web UI (`/admin`), end to end on a gateway with a fake program and a fake model library:
//!
//! * the management key is exchanged for a server-side session cookie (`HttpOnly`, `SameSite=Strict`, `Secure` only over
//!   HTTPS) and a CSRF token; the key itself is never stored in the browser and never part of an answer;
//! * login attempts are rate limited per address, and a login must come from the page's own origin;
//! * anything that changes something needs the session's CSRF token, and a foreign origin cannot drive a session;
//! * sessions expire (idle and absolute) and logout forgets them;
//! * settings are validated here before the program sees them, and a secret is masked on the way out whatever the
//!   program returned;
//! * loading, switching and stopping a model work through the session, and the audit log records who did what from where;
//! * the Bearer management key still works for scripts, with no CSRF token (they are not a browser).
//!
//! The gateway's own `Host`/`Origin`/LAN rules are in `tests/lan_admin.rs` and the unit tests of `gateway::security`.

mod common;

use plinth_engines::gateway::{security::SecurityConfig, AdminActions, AdminFut, Gateway, GatewayConfig};
use plinth_engines::manage::{LibraryModel, LoadOutcome, LoadRequest, ManageError, Management};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const KEY: &str = "test-access-key-0123456789abcdefghij";
const MKEY: &str = "test-management-key-0123456789abcdefghij";

fn client() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

fn keyed() -> SecurityConfig {
    SecurityConfig { remote: true, lan_require_key: true, access_key: Some(KEY.into()), management_key: Some(MKEY.into()), ..Default::default() }
}

/* ---------- the program behind the gateway ---------- */

#[derive(Default)]
struct Program {
    /// Every patch the gateway accepted and passed on, in order.
    patches: Mutex<Vec<Value>>,
    fail_save: std::sync::atomic::AtomicBool,
    /// Every engine action, as `(id, action, confirm)`.
    engine_actions: Mutex<Vec<(String, String, bool)>>,
    lan: Mutex<Option<(bool, bool)>>,
}

impl Program {
    fn settings_json(&self) -> Value {
        // A program that forgets to mask: the gateway must mask it again. The two CANARY values must never appear in an
        // answer.
        json!({
            "version": "0.1.8",
            "library": { "active": "D:\\Plinth\\library", "known": ["D:\\Plinth\\library"] },
            "engines": [
                { "id": "llama_cpp", "label": "llama.cpp", "installed": true, "builds": [{ "version": "b12971", "current": true }], "latest": "b12971", "update_available": false, "can_update": true },
                { "id": "strata", "label": "Strata", "installed": false, "builds": [], "latest": "0.1.3", "update_available": true, "can_update": false, "why": "no checksum" }
            ],
            "load_default": "llama_cpp",
            "proxy": "http://127.0.0.1:7890",
            "sources": { "order": "hf_first", "hf_endpoints": ["https://huggingface.co"], "modelscope_endpoints": [], "github_mirrors": [] },
            "updates": { "mode": "auto", "endpoint": "" },
            "secrets": { "hf_token": "hf_CANARY0123456789abcdefghijklmn", "modelscope_token": null, "management_key": "m_CANARY0123456789abcdefghijklmn" },
            "language": "zh-CN",
        })
    }
}

impl AdminActions for Program {
    fn program_settings(&self) -> Value {
        json!({ "version": "0.1.8", "library": "D:\\Plinth\\library", "proxy": Value::Null })
    }

    fn set_lan<'a>(&'a self, enabled: bool, require_key: bool) -> AdminFut<'a, std::result::Result<Value, String>> {
        *self.lan.lock().unwrap() = Some((enabled, require_key));
        Box::pin(async move { Ok(json!({ "lan": { "enabled": enabled, "require_key": enabled && require_key } })) })
    }

    fn settings(&self) -> Value {
        self.settings_json()
    }

    fn set_settings<'a>(&'a self, patch: Value) -> AdminFut<'a, std::result::Result<Value, String>> {
        if self.fail_save.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(async { Err("fixture save failed".into()) });
        }
        self.patches.lock().unwrap().push(patch);
        let out = self.settings_json();
        Box::pin(async move { Ok(out) })
    }

    fn engines(&self) -> Value {
        json!([{ "id": "llama_cpp", "label": "llama.cpp", "installed": true, "builds": [{ "version": "b12971", "current": true }] }])
    }

    fn engine_action<'a>(&'a self, id: &'a str, action: &'a str, confirm: bool) -> AdminFut<'a, std::result::Result<Value, String>> {
        self.engine_actions.lock().unwrap().push((id.to_string(), action.to_string(), confirm));
        Box::pin(async move { if id == "magic" { Err("no such engine".to_string()) } else { Ok(json!({ "queued": true, "id": id, "action": action })) } })
    }
}

/* ---------- the model library ---------- */

#[derive(Default)]
struct Library {
    loaded: Mutex<Option<String>>,
    /// `(model, engine)` of every load.
    loads: Mutex<Vec<(String, Option<String>)>>,
    stops: Mutex<u32>,
}

fn row(id: &str, name: &str, loaded: bool) -> LibraryModel {
    LibraryModel {
        id: id.into(),
        name: name.into(),
        size_bytes: 5_000_000_000,
        shards: 1,
        api_name: name.into(),
        vision: false,
        mmproj: None,
        mmproj_source: plinth_engines::vision::VisionSource::None,
        multimodal: None,
        auto_load: Default::default(),
        profiles: vec![],
        default_profile: None,
        settings_error: None,
        loaded,
    }
}

impl Management for Library {
    fn list_models(&self) -> plinth_engines::manage::BoxFut<'_, std::result::Result<Vec<LibraryModel>, ManageError>> {
        let loaded = self.loaded.lock().unwrap().clone();
        Box::pin(async move {
            Ok(vec![
                row("org/a/main/a-Q4_K_M.gguf", "a-Q4_K_M", loaded.as_deref() == Some("org/a/main/a-Q4_K_M.gguf")),
                row("org/b/main/b-Q4_K_M.gguf", "b-Q4_K_M", false),
            ])
        })
    }

    fn load(&self, req: LoadRequest) -> plinth_engines::manage::BoxFut<'_, std::result::Result<LoadOutcome, ManageError>> {
        self.loads.lock().unwrap().push((req.model.clone(), req.engine.clone()));
        if req.model.contains("missing") {
            return Box::pin(async { Err(ManageError::new(404, plinth_core::msg::Code::ModelNotFound, "no such model")) });
        }
        *self.loaded.lock().unwrap() = Some(req.model.clone());
        let model = req.model.clone();
        let engine = req.engine;
        let wait = req.wait;
        Box::pin(async move {
            Ok(LoadOutcome {
                model,
                accepted: true,
                ready: wait,
                state: if wait { "ready" } else { "loading" },
                alias: Some("a-Q4_K_M".into()),
                notes: vec![format!("engine={engine:?}")],
            })
        })
    }

    fn stop(&self) -> plinth_engines::manage::BoxFut<'_, std::result::Result<(), ManageError>> {
        *self.stops.lock().unwrap() += 1;
        *self.loaded.lock().unwrap() = None;
        Box::pin(async { Ok(()) })
    }

    fn load_state(&self) -> Value {
        match self.loaded.lock().unwrap().clone() {
            Some(m) => json!({ "state": "ready", "model": m }),
            None => json!({ "state": "idle" }),
        }
    }
}

/* ---------- the harness ---------- */

async fn gateway_with(cfg: GatewayConfig) -> (Gateway, Arc<Program>, Arc<Library>, String) {
    let program = Arc::new(Program::default());
    let library = Arc::new(Library::default());
    let gw = Gateway::start(cfg).await.unwrap();
    gw.set_admin_actions(Some(program.clone()));
    gw.set_management(Some(library.clone()));
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    (gw, program, library, base)
}

async fn open() -> (Gateway, Arc<Program>, Arc<Library>, String) {
    gateway_with(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security: keyed(), ..Default::default() }).await
}

/// Headers a browser sends from the gateway's own page on `base`.
fn browser(base: &str, cookie: Option<&str>, csrf: Option<&str>) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("origin", HeaderValue::from_str(base).unwrap());
    if let Some(c) = cookie {
        h.insert("cookie", HeaderValue::from_str(&format!("plinth_admin={c}")).unwrap());
    }
    if let Some(c) = csrf {
        h.insert("x-plinth-csrf", HeaderValue::from_str(c).unwrap());
    }
    h
}

fn set_cookie(r: &reqwest::Response) -> Option<String> {
    let raw = r.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok()).find(|v| v.starts_with("plinth_admin="))?;
    Some(raw.strip_prefix("plinth_admin=")?.split(';').next()?.to_string())
}

/// Signs in and returns `(session id, CSRF token)`.
async fn sign_in(c: &reqwest::Client, base: &str, key: &str) -> (String, String) {
    let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(browser(base, None, None)).json(&json!({ "key": key })).send().await.unwrap();
    assert_eq!(r.status(), 200, "sign-in must work");
    let id = set_cookie(&r).expect("a session cookie");
    let body: Value = r.json().await.unwrap();
    (id, body["csrf_token"].as_str().expect("a CSRF token").to_string())
}

/* ---------- the tests ---------- */

#[tokio::test(flavor = "multi_thread")]
async fn the_management_key_becomes_a_session_cookie_and_the_page_needs_the_csrf_token_to_change_anything() {
    let (gw, _program, _lib, base) = open().await;
    let c = client();

    // Before signing in: the page asks whether it has a session, and is told how to get one, never a key.
    let s: Value = c.get(format!("{base}/plinth/v1/admin/session")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["authenticated"], false);
    assert_eq!(s["login_available"], true);
    assert_eq!(s["key_required"], true);
    assert!(s.get("csrf_token").is_some_and(Value::is_null));
    let text = s.to_string();
    for secret in [KEY, MKEY] {
        assert!(!text.contains(secret), "the session answer carries a key: {text}");
    }

    // The management routes are closed without a session.
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).send().await.unwrap().status(), 401);

    // A wrong key is refused, and the answer never repeats what was typed.
    let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(browser(&base, None, None)).json(&json!({ "key": "not-the-key" })).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(!r.text().await.unwrap().contains("not-the-key"));

    // The right key: a session cookie the script cannot read and a CSRF token in the body.
    let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(browser(&base, None, None)).json(&json!({ "key": MKEY })).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let raw = r.headers().get("set-cookie").unwrap().to_str().unwrap().to_string();
    for flag in ["HttpOnly", "SameSite=Strict", "Path=/", "Max-Age="] {
        assert!(raw.contains(flag), "the cookie must carry {flag}: {raw}");
    }
    assert!(!raw.contains("Secure"), "a Secure cookie over plain http is dropped by the browser");
    assert_eq!(r.headers().get("cache-control").unwrap(), "no-store");
    let body: Value = r.json().await.unwrap();
    let csrf = body["csrf_token"].as_str().unwrap().to_string();
    assert_eq!(csrf.len(), 43);
    assert_eq!(body["authenticated"], true);
    assert_eq!(body["method"], "session");
    let sid = set_cookie_from(&raw);

    // The cookie alone drives nothing that changes: no CSRF token, a wrong one, then the right one.
    let r = c.post(format!("{base}/plinth/v1/stop")).headers(browser(&base, Some(&sid), None)).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 403, "a state-changing request without the CSRF token is refused");
    let r = c.post(format!("{base}/plinth/v1/stop")).headers(browser(&base, Some(&sid), Some("wrong-token"))).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 403);
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 200, "reading needs no CSRF token");
    let r = c.post(format!("{base}/plinth/v1/stop")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 200, "with the token the action goes through");

    // The session answer now says signed in, with a time left.
    let s: Value = c.get(format!("{base}/plinth/v1/admin/session")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["authenticated"], true);
    assert!(s["expires_in"].as_u64().unwrap() > 0);

    // Logging out forgets the session at once, and clears the cookie.
    let r = c.post(format!("{base}/plinth/v1/admin/logout")).headers(browser(&base, Some(&sid), None)).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert!(r.headers().get("set-cookie").unwrap().to_str().unwrap().contains("Max-Age=0"));
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 401, "the old cookie is dead");

    // And the audit says what happened, from where, without a key. Reading it is a management read, so the page signs
    // in again after its sign-out.
    let (sid2, _csrf2) = sign_in(&c, &base, MKEY).await;
    let audit: Value = c.get(format!("{base}/plinth/v1/admin/audit")).headers(browser(&base, Some(&sid2), None)).send().await.unwrap().json().await.unwrap();
    let entries = audit["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["action"] == "login" && e["ok"] == true), "{audit}");
    assert!(entries.iter().any(|e| e["action"] == "logout"), "{audit}");
    assert!(entries.iter().any(|e| e["action"] == "model_stop" && e["actor"] == "admin_session"), "{audit}");
    let text = audit.to_string();
    assert!(!text.contains(MKEY) && !text.contains(KEY), "the audit carries no key");
    assert_eq!(entries[0]["remote"], "127.0.0.1");
    assert!(entries[0]["ts"].as_str().is_some_and(|s| s.ends_with('Z')));
    gw.shutdown().await;
}

fn set_cookie_from(raw: &str) -> String {
    raw.strip_prefix("plinth_admin=").unwrap().split(';').next().unwrap().to_string()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_login_must_come_from_the_pages_own_origin() {
    let (gw, _p, _l, base) = open().await;
    let c = client();
    // no Origin at all
    let r = c.post(format!("{base}/plinth/v1/admin/login")).json(&json!({ "key": MKEY })).send().await.unwrap();
    assert_eq!(r.status(), 403);
    // another site's Origin
    let mut h = HeaderMap::new();
    h.insert("origin", HeaderValue::from_static("http://evil.example"));
    let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(h).json(&json!({ "key": MKEY })).send().await.unwrap();
    assert_eq!(r.status(), 403);
    // this PC's page may
    let (sid, _csrf) = sign_in(&c, &base, MKEY).await;
    assert!(!sid.is_empty());
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_page_cannot_drive_a_session_and_a_foreign_host_is_refused() {
    let (gw, _p, _l, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;
    // the right cookie and token, but the request says it came from another site: refused before anything runs
    let mut h = browser(&base, Some(&sid), Some(&csrf));
    h.insert("origin", HeaderValue::from_static("http://evil.example"));
    let r = c.post(format!("{base}/plinth/v1/stop")).headers(h).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 403);
    // and a Host that is not this PC is a DNS rebinding attempt
    let mut h = browser(&base, Some(&sid), Some(&csrf));
    h.insert("host", HeaderValue::from_static("evil.example"));
    let r = c.post(format!("{base}/plinth/v1/stop")).headers(h).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 403);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn wrong_login_attempts_are_rate_limited_and_a_good_one_clears_the_count() {
    let (gw, _p, _l, base) = open().await;
    // a short, test-sized policy: two wrong keys lock the address for a second
    gw.set_login_policy(2, Duration::from_secs(30), Duration::from_secs(1));
    let c = client();
    for _ in 0..2 {
        let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(browser(&base, None, None)).json(&json!({ "key": "wrong" })).send().await.unwrap();
        assert_eq!(r.status(), 401);
    }
    // the address is locked now: even the right key is refused, with Retry-After
    let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(browser(&base, None, None)).json(&json!({ "key": MKEY })).send().await.unwrap();
    assert_eq!(r.status(), 429);
    assert!(r.headers().contains_key("retry-after"));
    // after the lockout it works again, and the count starts over
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let (_sid, _csrf) = sign_in(&c, &base, MKEY).await;
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_expires_when_it_is_idle() {
    let (gw, _p, _l, base) = gateway_with(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security: keyed(),
        session_timings: Some((Duration::from_millis(300), Duration::from_secs(60))),
        ..Default::default()
    })
    .await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 200);
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 401, "the expired session is gone");
    let r = c.post(format!("{base}/plinth/v1/stop")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 401, "and it cannot change anything either");
    let s: Value = c.get(format!("{base}/plinth/v1/admin/session")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["authenticated"], false);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_are_validated_here_and_secrets_never_come_back() {
    let (gw, program, _l, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;
    // A folder that is really on this PC: the gateway checks that a library path exists before anything is saved.
    let library = tempfile::tempdir().unwrap();
    let library_path = library.path().to_string_lossy().to_string();

    // The program returns its secrets in full (a mistake); the gateway masks them again.
    let s: Value = c.get(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["editable"], true);
    assert_eq!(s["program"]["secrets"]["hf_token"], json!({ "set": true }));
    assert_eq!(s["program"]["secrets"]["modelscope_token"], json!({ "set": false }));
    assert_eq!(s["program"]["secrets"]["management_key"], json!({ "set": true }));
    let text = s.to_string();
    assert!(!text.contains("CANARY"), "a secret reached the page: {text}");
    assert!(s["lan"]["port"].as_u64().unwrap() > 0);
    assert_eq!(s["program"]["sources"]["order"], "hf_first");

    // A bad port is refused here, with the field named and the value never repeated.
    let r = c.post(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "lan": { "port": 80 } })).send().await.unwrap();
    assert_eq!(r.status(), 400);
    let e: Value = r.json().await.unwrap();
    assert_eq!(e["error"]["code"], "settings_invalid");
    assert_eq!(e["error"]["params"]["field"], "lan.port");
    assert!(program.patches.lock().unwrap().is_empty(), "an invalid patch is not passed on");

    // A proxy that is not http(s), an update address that is not https, an engine that does not exist, an unknown field.
    for (body, field) in [
        (json!({ "network": { "proxy": "socks5://127.0.0.1:1080" } }), "network.proxy"),
        (json!({ "updates": { "endpoint": "http://example.com/u.json" } }), "updates.endpoint"),
        (json!({ "engines": { "load_default": "magic" } }), "engines.load_default"),
        (json!({ "not_a_setting": true }), "unknown"),
    ] {
        let r = c.post(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&body).send().await.unwrap();
        assert_eq!(r.status(), 400, "{body}");
        let e: Value = r.json().await.unwrap();
        assert_eq!(e["error"]["params"]["field"], field, "{body}");
    }

    // A good patch reaches the program exactly as validated, and the answer is masked again.
    let patch = json!({
        "library": { "active": library_path.clone() },
        "network": { "proxy": "http://127.0.0.1:7890" },
        "sources": { "order": "modelscope_first", "hf_endpoints": ["https://huggingface.co"], "modelscope_endpoints": ["https://modelscope.cn"] },
        "updates": { "mode": "remind" },
        "secrets": { "hf_token": "hf_newtoken0123456789abcdefghijkl" },
    });
    let r = c.post(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&patch).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let view: Value = r.json().await.unwrap();
    assert!(!view.to_string().contains("hf_newtoken"), "the new secret is not echoed back");
    assert_eq!(view["program"]["secrets"]["hf_token"], json!({ "set": true }));
    let passed = program.patches.lock().unwrap().clone();
    assert_eq!(passed.len(), 1);
    assert_eq!(passed[0]["sources"]["order"], "modelscope_first");
    assert_eq!(passed[0]["library"]["active"], json!(library_path));
    assert_eq!(passed[0]["sources"]["modelscope_endpoints"], json!(["https://modelscope.cn"]));
    assert_eq!(passed[0]["secrets"]["hf_token"], "hf_newtoken0123456789abcdefghijkl", "the program gets the new value");

    // Changing the management key ends every live session: whoever held the old key has to sign in again.
    let r = c.post(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "secrets": { "management_key": "a-brand-new-management-key-0123456789" } })).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 401, "the old session is gone");
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_management_invalid_values_never_reach_the_program() {
    let (gw, program, _l, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;
    let url = format!("{base}/plinth/v1/admin/settings");
    for bad in ["", " ", "short", "management key with spaces", "management-key-你好123456", &"x".repeat(129)] {
        let r = c.post(&url).headers(browser(&base, Some(&sid), Some(&csrf)))
            .json(&json!({"secrets":{"management_key":bad}})).send().await.unwrap();
        assert_eq!(r.status(), 400);
        assert!(bad.trim().is_empty() || !r.text().await.unwrap().contains(bad));
    }
    for patch in [
        json!({"secrets":{"management_key":KEY}}),
        json!({"secrets":{"management_key":"sample-management-key-012345","access_key":"sample-management-key-012345"}}),
        json!({"secrets":{"management_key":"sample-management-key-012345"},"lan":{"port":17871}}),
    ] {
        let r = c.post(&url).headers(browser(&base, Some(&sid), Some(&csrf))).json(&patch).send().await.unwrap();
        assert_eq!(r.status(), 400);
        let text = r.text().await.unwrap();
        assert!(!text.contains(KEY) && !text.contains("sample-management-key"));
    }
    assert!(program.patches.lock().unwrap().is_empty());
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn unchanged_or_failed_management_key_keeps_the_session() {
    let (gw, program, _l, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;
    let url = format!("{base}/plinth/v1/admin/settings");
    for key in [MKEY, &format!(" {MKEY} ")] {
        let r = c.post(&url).headers(browser(&base, Some(&sid), Some(&csrf)))
            .json(&json!({"secrets":{"management_key":key}})).send().await.unwrap();
        assert_eq!(r.status(), 400);
        let body = r.text().await.unwrap();
        assert!(body.contains("choose a different management key") && !body.contains(MKEY));
    }
    assert!(program.patches.lock().unwrap().is_empty());
    program.fail_save.store(true, std::sync::atomic::Ordering::SeqCst);
    let candidate = "fixture-management-key-123456789";
    let response = c.post(&url).headers(browser(&base, Some(&sid), Some(&csrf)))
        .json(&json!({"secrets":{"management_key":candidate}})).send().await.unwrap();
    assert_eq!(response.status(), 400);
    assert!(!response.text().await.unwrap().contains(candidate));
    assert_eq!(c.get(&url).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 200);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn custom_management_rotation_revokes_sessions_and_keeps_inference_separate() {
    let (gw, _program, _l, base) = open().await;
    let c = client();
    let (sid, _) = sign_in(&c, &base, MKEY).await;
    let (other, _) = sign_in(&c, &base, MKEY).await;
    let url = format!("{base}/plinth/v1/admin/settings");
    let new = "replacement-management-01234567";
    let mut live = keyed();
    live.management_key = Some(new.into());
    gw.set_security(live).unwrap();
    for session in [sid, other] {
        assert_eq!(c.get(&url).headers(browser(&base, Some(&session), None)).send().await.unwrap().status(), 401);
    }
    for key in [MKEY, KEY] {
        assert_eq!(c.get(&url).bearer_auth(key).send().await.unwrap().status(), 401);
    }
    assert_eq!(c.get(&url).bearer_auth(new).send().await.unwrap().status(), 200);
    assert_eq!(c.get(format!("{base}/health")).bearer_auth(new).send().await.unwrap().status(), 401);
    assert_eq!(c.get(format!("{base}/health")).bearer_auth(KEY).send().await.unwrap().status(), 200);
    sign_in(&c, &base, new).await;
    gw.shutdown().await;
}

/// A custom management key is saved through the page's settings form and the audit records the action, never the key
/// (0.1.9). The same holds when the save fails: the refused value is not repeated in the answer and not written to the
/// audit, while the audit still has the refusal line to show the attempt happened. Synthetic keys only; no real key.
#[tokio::test(flavor = "multi_thread")]
async fn custom_management_key_saves_are_audited_without_the_key_on_success_and_failure() {
    const NEW_KEY: &str = "SYNTH-AUDIT-MGMT-276-4c8d2b1a6e9f";
    const FAILED_KEY: &str = "SYNTH-AUDIT-FAIL-276-9f8e7d6c5b4a";
    let (gw, program, _l, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;
    let url = format!("{base}/plinth/v1/admin/settings");
    let audit_url = format!("{base}/plinth/v1/admin/audit");

    // The normal path: the page saves a custom management key, the program gets it, and the answer never echoes it.
    let r = c.post(&url).headers(browser(&base, Some(&sid), Some(&csrf)))
        .json(&json!({ "secrets": { "management_key": NEW_KEY } })).send().await.unwrap();
    assert_eq!(r.status(), 200, "a valid custom management key is accepted");
    let body = r.text().await.unwrap();
    assert!(!body.contains(NEW_KEY), "the answer never echoes the new key: {body}");
    assert_eq!(program.patches.lock().unwrap()[0]["secrets"]["management_key"], json!(NEW_KEY), "the program got the key it was given");

    // The rotation ended the old session; the new key signs in, and the audit has the save, without the key.
    let mut live = keyed();
    live.management_key = Some(NEW_KEY.into());
    gw.set_security(live).unwrap();
    let (sid2, csrf2) = sign_in(&c, &base, NEW_KEY).await;
    let audit: Value = c.get(&audit_url).headers(browser(&base, Some(&sid2), None)).send().await.unwrap().json().await.unwrap();
    let entries = audit["entries"].as_array().unwrap();
    assert!(!entries.is_empty(), "the audit has entries: {audit}");
    assert!(entries.iter().any(|e| e["action"] == "settings" && e["ok"] == true), "the save is audited: {audit}");
    let text = audit.to_string();
    for leak in [NEW_KEY, MKEY, KEY] {
        assert!(!text.contains(leak), "the audit carries no key: {leak} in {text}");
    }

    // The failure path: another distinct synthetic key, a program that cannot save it; the refusal is audited, the
    // candidate is in neither the answer nor the audit, and the session stays because the key did not change.
    program.fail_save.store(true, std::sync::atomic::Ordering::SeqCst);
    let r = c.post(&url).headers(browser(&base, Some(&sid2), Some(&csrf2)))
        .json(&json!({ "secrets": { "management_key": FAILED_KEY } })).send().await.unwrap();
    assert_eq!(r.status(), 400, "a failed save is refused");
    let body = r.text().await.unwrap();
    assert!(!body.contains(FAILED_KEY), "the refused key is not echoed: {body}");
    assert_eq!(c.get(&url).headers(browser(&base, Some(&sid2), None)).send().await.unwrap().status(), 200, "the failed save keeps the session");
    let audit: Value = c.get(&audit_url).headers(browser(&base, Some(&sid2), None)).send().await.unwrap().json().await.unwrap();
    let entries = audit["entries"].as_array().unwrap();
    assert!(entries.iter().any(|e| e["action"] == "settings" && e["ok"] == false), "the refusal is audited: {audit}");
    let text = audit.to_string();
    for leak in [FAILED_KEY, NEW_KEY, MKEY, KEY] {
        assert!(!text.contains(leak), "the audit carries no key: {leak} in {text}");
    }
    gw.shutdown().await;
}

/// 0.1.9: a custom LAN access key can be set from the managed `/admin` settings, and it takes effect at once. The test
/// program applies the key to the gateway the way the desktop app does, so the old bearer key becomes a 401 and the new
/// one works; every live `/admin` session ends too, because each proved a key that no longer exists.
#[tokio::test(flavor = "multi_thread")]
async fn a_custom_access_key_can_be_set_from_the_page_and_the_old_key_stops_at_once() {
    let (gw, program, _l, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;

    // Weak or invalid values are refused here, the field is named, and the value is never repeated in the answer.
    for bad in ["".to_string(), "short".to_string(), "abcdefgh ijklmnop".to_string(), "abcdefghijklmnop\u{4e2d}".to_string(), "k".repeat(129)] {
        let r = c.post(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "secrets": { "access_key": bad } })).send().await.unwrap();
        assert_eq!(r.status(), 400, "{bad}");
        let e: Value = r.json().await.unwrap();
        assert_eq!(e["error"]["code"], "settings_invalid");
        assert_eq!(e["error"]["params"]["field"], "secrets.access_key");
        if !bad.trim().is_empty() {
            assert!(!e.to_string().contains(bad.trim()), "the refused value was repeated: {e}");
        }
        assert!(e["error"]["message"].as_str().unwrap().contains("16 to 128 printable characters"));
    }
    assert!(program.patches.lock().unwrap().is_empty(), "an invalid key is not passed on");

    // The good one reaches the program, is not echoed back to the page, and every live session ends at once.
    let new_key = "custom-lan-key-0123456789";
    let r = c.post(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "secrets": { "access_key": new_key } })).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let body: Value = r.json().await.unwrap();
    assert!(!body.to_string().contains(new_key), "the new key is never echoed: {body}");
    assert_eq!(body["lan"]["access_key_set"], true, "the page learns only that one is set, never the value");
    assert_eq!(program.patches.lock().unwrap().len(), 1);
    assert_eq!(program.patches.lock().unwrap()[0]["secrets"]["access_key"], new_key, "the program gets the new value");
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 401, "the session that proved the old key is gone");

    // The program makes it live (as `DesktopAdmin::set_settings` does): the old key is refused and the new one accepted,
    // with no overlap. The management key still opens the admin page.
    let live = SecurityConfig { remote: true, lan_require_key: true, access_key: Some(new_key.into()), management_key: Some(MKEY.into()), ..Default::default() };
    gw.set_security(live).unwrap();
    assert_eq!(c.get(format!("{base}/health")).bearer_auth(KEY).send().await.unwrap().status(), 401, "the old key stopped working");
    assert_eq!(c.get(format!("{base}/health")).bearer_auth(new_key).send().await.unwrap().status(), 200, "the new key works at once");
    assert_eq!(c.get(format!("{base}/health")).send().await.unwrap().status(), 401, "and no request is admitted without it");
    let (sid2, _) = sign_in(&c, &base, MKEY).await;
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).headers(browser(&base, Some(&sid2), None)).send().await.unwrap().status(), 200);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn models_load_switch_and_stop_with_the_engine_the_page_chose() {
    let (gw, _p, library, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;

    let list: Value = c.get(format!("{base}/plinth/v1/models")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["data"].as_array().unwrap().len(), 2);

    // Load with an engine and wait for the answer (the page's own request shape).
    let r = c.post(format!("{base}/plinth/v1/models/load")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "model": "org/a/main/a-Q4_K_M.gguf", "engine": "strata", "wait": true })).send().await.unwrap();
    assert_eq!(r.status(), 200);
    let out: Value = r.json().await.unwrap();
    assert_eq!(out["ready"], true);
    assert_eq!(library.loads.lock().unwrap()[0], ("org/a/main/a-Q4_K_M.gguf".to_string(), Some("strata".to_string())));

    // Switch to the other one: same route, same rules as `/v1`, accepted now and loading in the background.
    let r = c.post(format!("{base}/plinth/v1/models/load")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "model": "org/b/main/b-Q4_K_M.gguf" })).send().await.unwrap();
    assert_eq!(r.status(), 202);
    // A model that is not there is a readable 404, and the audit says it failed.
    let r = c.post(format!("{base}/plinth/v1/models/load")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "model": "missing/missing.gguf" })).send().await.unwrap();
    assert_eq!(r.status(), 404);
    // Stop.
    let r = c.post(format!("{base}/plinth/v1/stop")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(*library.stops.lock().unwrap(), 1);

    // The audit: who, what, from where, and the engine as the detail.
    let audit: Value = c.get(format!("{base}/plinth/v1/admin/audit")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().json().await.unwrap();
    let loads: Vec<&Value> = audit["entries"].as_array().unwrap().iter().filter(|e| e["action"] == "model_load").collect();
    assert_eq!(loads.len(), 3, "{audit}");
    assert!(loads.iter().any(|e| e["ok"] == true && e["model"] == "org/a/main/a-Q4_K_M.gguf" && e["detail"] == "strata"));
    assert!(loads.iter().any(|e| e["ok"] == false));
    assert!(audit["entries"].as_array().unwrap().iter().any(|e| e["action"] == "model_stop" && e["ok"] == true));
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_bearer_management_key_still_works_for_scripts_with_no_csrf_token() {
    let (gw, _p, _l, base) = open().await;
    let c = client();
    // A script with the management key reads the management API as before: no cookie, no CSRF token, no Origin.
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).bearer_auth(MKEY).send().await.unwrap().status(), 200);
    // The access key does not open the management API.
    assert_eq!(c.get(format!("{base}/plinth/v1/admin/settings")).bearer_auth(KEY).send().await.unwrap().status(), 401);
    // And no key at all is 401 with the usual invitation.
    let r = c.get(format!("{base}/plinth/v1/status")).send().await.unwrap();
    assert_eq!(r.status(), 401);
    assert!(r.headers().contains_key("www-authenticate"));
    // A state-changing request from this PC still needs the local management proof (the 0.1.7 rule): a key is not a
    // substitute, so the built-in clients never send one to a local address. This test gateway has no local token, so
    // the answer is 503, exactly as before 0.1.8.
    assert_eq!(c.post(format!("{base}/plinth/v1/stop")).bearer_auth(MKEY).send().await.unwrap().status(), 503);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn engine_actions_are_validated_and_forwarded() {
    let (gw, program, _l, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;
    let r = c.post(format!("{base}/plinth/v1/admin/engines")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "id": "llama_cpp", "action": "update", "confirm": true })).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(program.engine_actions.lock().unwrap().clone(), vec![("llama_cpp".to_string(), "update".to_string(), true)]);
    // an engine this program does not know, and an action that is not one of the three
    assert_eq!(c.post(format!("{base}/plinth/v1/admin/engines")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "id": "magic", "action": "update" })).send().await.unwrap().status(), 400);
    assert_eq!(c.post(format!("{base}/plinth/v1/admin/engines")).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "id": "llama_cpp", "action": "destroy" })).send().await.unwrap().status(), 400);
    // the engine list is a management read
    let list: Value = c.get(format!("{base}/plinth/v1/admin/engines")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().json().await.unwrap();
    assert_eq!(list["editable"], true);
    assert_eq!(list["engines"][0]["label"], "llama.cpp");
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_key_lan_mode_keeps_working_without_a_sign_in() {
    // The 0.1.7 convenience mode: the LAN switch is on and no key is required. The page is open, and the sign-in is not
    // what makes it work. Nothing about sessions may close the mode the owner chose.
    let (gw, _p, library, base) = gateway_with(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security: SecurityConfig { remote: true, lan_require_key: false, ..Default::default() },
        ..Default::default()
    })
    .await;
    let c = client();
    let s: Value = c.get(format!("{base}/plinth/v1/admin/session")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["no_key_lan"], true);
    assert_eq!(s["login_available"], false, "there is no key to sign in with in this mode");
    assert_eq!(c.get(format!("{base}/plinth/v1/status")).send().await.unwrap().status(), 200);
    let r = c.post(format!("{base}/plinth/v1/models/load")).headers(browser(&base, None, None)).json(&json!({ "model": "org/a/main/a-Q4_K_M.gguf" })).send().await.unwrap();
    assert_eq!(r.status(), 202);
    assert_eq!(library.loads.lock().unwrap().len(), 1);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_page_itself_is_served_without_a_key_and_the_login_route_never_carries_one() {
    let (gw, _p, _l, base) = open().await;
    let c = client();
    let html = c.get(format!("{base}/admin")).send().await.unwrap().text().await.unwrap();
    assert!(html.contains("plinth-management-key"), "the sign-in form is on the page");
    assert!(!html.contains(MKEY) && !html.contains(KEY));
    let r = c.get(format!("{base}/admin")).send().await.unwrap();
    let csp = r.headers().get("content-security-policy").unwrap().to_str().unwrap().to_string();
    assert!(csp.contains("default-src 'self'") && csp.contains("frame-ancestors 'none'"), "{csp}");
    // a session answer never carries a key, whatever the program says
    let (sid, _csrf) = sign_in(&c, &base, MKEY).await;
    let s = c.get(format!("{base}/plinth/v1/admin/session")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().text().await.unwrap();
    assert!(!s.contains(MKEY) && !s.contains(KEY), "{s}");
    gw.shutdown().await;
}
