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
//! * the Bearer management key still works for scripts, with no CSRF token (they are not a browser);
//! * a signed-in page sends no key: its session is the credential on the management routes, so the dashboard's own
//!   polling is never counted as a wrong key (ten a minute used to answer 429 from the eleventh read on), and the
//!   session neither uses up nor starts over that count, nor does it open the chat or the inference routes.
//!
//! The gateway's own `Host`/`Origin`/LAN rules are in `tests/lan_admin.rs` and the unit tests of `gateway::security`.

mod common;

use plinth_engines::gateway::{security::SecurityConfig, session, AdminActions, AdminFut, Gateway, GatewayConfig};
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
    assert_eq!(s["read_without_session"], false, "this PC still needs a session for a management read here");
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
    assert_eq!(s["read_without_session"], true, "the reads are free here, so the page may load its panel");
    assert_eq!(s["login_available"], false, "there is no key to sign in with in this mode");
    assert_eq!(c.get(format!("{base}/plinth/v1/status")).send().await.unwrap().status(), 200);
    let r = c.post(format!("{base}/plinth/v1/models/load")).headers(browser(&base, None, None)).json(&json!({ "model": "org/a/main/a-Q4_K_M.gguf" })).send().await.unwrap();
    assert_eq!(r.status(), 202);
    assert_eq!(library.loads.lock().unwrap().len(), 1);
    gw.shutdown().await;
}

/// Key mode with the loopback exemption on: this PC's page may read the dashboard before a sign-in, and none of those
/// reads is counted as a wrong key (the exemption is decided before the key rules). The page used to withhold them, so
/// the local read-only panel never appeared; the answer now says only whether this request may read, without naming the
/// switch or the keys. The write controls stay closed until a sign-in: the page's rule, not the gateway's.
#[tokio::test(flavor = "multi_thread")]
async fn the_loopback_exemption_leaves_the_local_read_only_panel_open_before_a_sign_in() {
    let (gw, _p, _l, base) = gateway_with(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security: SecurityConfig { loopback_exempt: true, ..keyed() },
        ..Default::default()
    })
    .await;
    let c = client();
    let s: Value = c.get(format!("{base}/plinth/v1/admin/session")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["authenticated"], false);
    assert_eq!(s["login_available"], true);
    assert_eq!(s["key_required"], true, "the key mode switch is still on; this is a different question");
    assert_eq!(s["read_without_session"], true, "this request needs neither the key nor a session to read");
    assert_eq!(s["management_from_here"], true);
    // One Boolean, from the access rule: the answer names no switch and carries no key.
    let text = s.to_string();
    assert!(!text.contains("loopback_exempt") && !text.contains(KEY) && !text.contains(MKEY), "{text}");
    // The reads the unsigned page makes in this mode are admitted, for status and net alike: the failure limit (ten a
    // minute) would have made the eleventh one a 429 if these reads were being counted as wrong keys.
    for i in 0..12 {
        assert_eq!(c.get(format!("{base}/plinth/v1/status")).send().await.unwrap().status(), 200, "status read {i}");
        assert_eq!(c.get(format!("{base}/plinth/v1/net")).send().await.unwrap().status(), 200, "net read {i}");
    }
    // And none of them used up the wrong-key budget: with the exemption switched off (the app does that when the
    // setting changes), ten wrong keys are still 401 and the eleventh request is the one that is limited.
    gw.set_security(keyed()).unwrap();
    for i in 0..10 {
        assert_eq!(c.get(format!("{base}/plinth/v1/status")).bearer_auth(format!("wrong-key-number-{i:08}")).send().await.unwrap().status(), 401, "wrong key {i}");
    }
    assert_eq!(c.get(format!("{base}/plinth/v1/status")).bearer_auth("wrong-key-number-final").send().await.unwrap().status(), 429);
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

/* ---------- the failure limit and a live session ---------- */

/// One management read with the session cookie and nothing else, the way the page sends it (`credentials:
/// 'same-origin'`; the page keeps no key). The status is the answer.
async fn page_read(c: &reqwest::Client, base: &str, sid: &str, path: &str) -> u16 {
    c.get(format!("{base}{path}")).headers(browser(base, Some(sid), None)).send().await.unwrap().status().as_u16()
}

/// The management reads the dashboard's timers make while it is open for a minute (`app.js`: status every four
/// seconds, models every eight, the network view and the audit every fifteen): thirty requests, here without the waiting.
async fn a_minute_of_the_dashboard(c: &reqwest::Client, base: &str, sid: &str) -> Vec<u16> {
    let mut out = Vec::new();
    for second in 1..=60u32 {
        if second % 4 == 0 {
            out.push(page_read(c, base, sid, "/plinth/v1/status").await);
        }
        if second % 8 == 0 {
            out.push(page_read(c, base, sid, "/plinth/v1/models").await);
        }
        if second % 15 == 0 {
            out.push(page_read(c, base, sid, "/plinth/v1/net").await);
            out.push(page_read(c, base, sid, "/plinth/v1/admin/audit?limit=50").await);
        }
    }
    out
}

/// A signed-in page sends no key: its session is the credential on the management routes. The dashboard reads thirty
/// times a minute, three times the failure limit of ten, so those reads must not be counted as wrong keys: the eleventh
/// was a 429, and the save and the rotation made after it failed with the same answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_signed_in_page_polls_past_the_failure_limit_and_still_saves_and_rotates_the_key() {
    let (gw, program, _l, base) = open().await;
    let c = client();
    let (sid, csrf) = sign_in(&c, &base, MKEY).await;
    let settings = format!("{base}/plinth/v1/admin/settings");
    let statuses = a_minute_of_the_dashboard(&c, &base, &sid).await;
    // the save the person then makes
    let save = c.post(&settings).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "updates": { "mode": "remind" } })).send().await.unwrap().status().as_u16();
    // and the rotation after that
    const NEW: &str = "rotated-management-key-0123456789";
    let r = c.post(&settings).headers(browser(&base, Some(&sid), Some(&csrf))).json(&json!({ "secrets": { "management_key": NEW } })).send().await.unwrap();
    let rotate = r.status().as_u16();
    let rotated = r.text().await.unwrap();
    assert_eq!(statuses.len(), 30);
    assert!(
        statuses.iter().all(|s| *s == 200) && (save, rotate) == (200, 200),
        "a minute of the signed-in page's reads, then its save and its rotation: reads {statuses:?}, save {save}, rotation {rotate}"
    );
    assert_eq!(program.patches.lock().unwrap().len(), 2, "both reached the program");
    assert_eq!(program.patches.lock().unwrap()[0]["updates"]["mode"], "remind");
    assert_eq!(program.patches.lock().unwrap()[1]["secrets"]["management_key"], NEW);
    assert!(!rotated.contains(NEW), "the answer never carries the new key: {rotated}");
    // the program makes the new key live (as the desktop does): the old key and the session that proved it are gone,
    // and the new key signs in
    let mut live = keyed();
    live.management_key = Some(NEW.into());
    gw.set_security(live).unwrap();
    assert_eq!(page_read(&c, &base, &sid, "/plinth/v1/admin/settings").await, 401, "the session that proved the old key");
    assert_eq!(c.get(&settings).bearer_auth(MKEY).send().await.unwrap().status(), 401, "the old key");
    let (sid2, _csrf2) = sign_in(&c, &base, NEW).await;
    assert_eq!(page_read(&c, &base, &sid2, "/plinth/v1/admin/settings").await, 200);
    gw.shutdown().await;
}

/// The session is not a wrong key, and it is not a correct one either: a signed-in page's reads neither use up the
/// failure count nor start it over, and an address that is already limited stays limited for its session too.
#[tokio::test(flavor = "multi_thread")]
async fn a_sessions_reads_neither_use_up_nor_clear_the_wrong_key_count() {
    let (gw, _p, _l, base) = open().await;
    let c = client();
    let status = format!("{base}/plinth/v1/status");
    let wrong = |i: u32| format!("wrong-key-number-{i:08}");
    // four wrong keys are counted
    for i in 0..4 {
        assert_eq!(c.get(&status).bearer_auth(wrong(i)).send().await.unwrap().status(), 401);
    }
    let (sid, _csrf) = sign_in(&c, &base, MKEY).await;
    // the page reads on: nothing of it is refused
    let statuses = a_minute_of_the_dashboard(&c, &base, &sid).await;
    assert!(statuses.iter().all(|s| *s == 200), "a read of the signed-in page was refused: {statuses:?}");
    // six more wrong keys make ten with the four above: the reads neither used up the count nor started it over
    for i in 4..10 {
        assert_eq!(c.get(&status).bearer_auth(wrong(i)).send().await.unwrap().status(), 401, "wrong key {i}");
    }
    let r = c.get(&status).bearer_auth(wrong(99)).send().await.unwrap();
    assert_eq!(r.status(), 429, "ten wrong keys in the minute limit the address, with the session's reads in between or without");
    assert!(r.headers().contains_key("retry-after"));
    // and that limit is not lifted by a session: a limited address stays limited for the window, whatever it sends
    assert_eq!(page_read(&c, &base, &sid, "/plinth/v1/status").await, 429);
    gw.shutdown().await;
}

/// The limits on wrong credentials are what they were, next to a live session or without one: a wrong key presented
/// beside the session cookie is counted like any other, ten wrong keys a minute give a 429, five wrong management keys
/// at the login lock the address for five minutes, and so do five wrong access keys at the chat session.
#[tokio::test(flavor = "multi_thread")]
async fn wrong_credentials_keep_their_limits_next_to_a_live_session() {
    let (gw, _p, _l, base) = open().await;
    let c = client();
    let (sid, _csrf) = sign_in(&c, &base, MKEY).await;
    let status = format!("{base}/plinth/v1/status");
    let limit = keyed().auth_failures_per_minute;
    assert_eq!(limit, 10, "the default this file is written against");
    // a session does not make a wrong key right: the read is admitted by the session, and the wrong key beside it is counted
    for i in 0..limit {
        let r = c.get(&status).headers(browser(&base, Some(&sid), None)).bearer_auth(format!("wrong-key-number-{i:08}")).send().await.unwrap();
        assert_eq!(r.status(), 200, "wrong key {i} beside the session");
    }
    let r = c.get(&status).headers(browser(&base, Some(&sid), None)).bearer_auth("wrong-key-number-final").send().await.unwrap();
    assert_eq!(r.status(), 429, "ten wrong keys in the minute limit the address");
    // the login has its own count: five wrong management keys lock the address, even for the right key then
    let logins = session::MAX_FAILURES;
    for _ in 0..logins {
        let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(browser(&base, None, None)).json(&json!({ "key": "not-the-key" })).send().await.unwrap();
        assert_eq!(r.status(), 401);
    }
    let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(browser(&base, None, None)).json(&json!({ "key": MKEY })).send().await.unwrap();
    assert_eq!(r.status(), 429, "the login is locked for the lockout");
    let wait: u64 = r.headers().get("retry-after").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok()).expect("Retry-After");
    assert!((1..=session::LOCKOUT.as_secs()).contains(&wait), "{wait}");
    // and the chat session has its own: five wrong access keys lock the chat login too
    for i in 0..session::MAX_FAILURES {
        let r = c.post(format!("{base}/chat/session")).headers(browser(&base, None, None)).header("x-plinth-chat", "-").json(&json!({ "key": format!("wrong-chat-key-{i}") })).send().await.unwrap();
        assert_eq!(r.status(), 401, "wrong chat key {i}");
    }
    let r = c.post(format!("{base}/chat/session")).headers(browser(&base, None, None)).header("x-plinth-chat", "-").json(&json!({ "key": KEY })).send().await.unwrap();
    assert_eq!(r.status(), 429, "the chat login is locked for the lockout");
    gw.shutdown().await;
}

/// An `/admin` session and a chat session are two different things, each good for its own routes only.
#[tokio::test(flavor = "multi_thread")]
async fn an_admin_session_and_a_chat_session_open_only_their_own_routes() {
    let (gw, _p, _l, base) = open().await;
    let c = client();
    let (sid, _csrf) = sign_in(&c, &base, MKEY).await;
    let chat: Value = c.post(format!("{base}/chat/session")).headers(browser(&base, None, None)).json(&json!({ "key": KEY })).send().await.unwrap().json().await.unwrap();
    let chat_id = chat["session"].as_str().expect("a chat session").to_string();
    assert_ne!(chat_id, sid);
    let settings = format!("{base}/plinth/v1/admin/settings");
    // The admin cookie is not an access key: the inference routes stay closed to it ...
    assert_eq!(c.get(format!("{base}/health")).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 401);
    // ... and it is not a chat session: the chat session route is asked for the access key and gets none
    assert_eq!(c.post(format!("{base}/chat/session")).headers(browser(&base, Some(&sid), None)).json(&json!({})).send().await.unwrap().status(), 401);
    // A chat session is not an admin session: in the cookie it opens no management route ...
    assert_eq!(c.get(&settings).headers(browser(&base, Some(&chat_id), None)).send().await.unwrap().status(), 401);
    // ... and in its own header the request goes to the chat handler, which answers 403 for any other route
    assert_eq!(c.get(&settings).header("x-plinth-chat", &chat_id).send().await.unwrap().status(), 403);
    // and the admin session's id is no chat session either
    let r = c.post(format!("{base}/v1/chat/completions")).headers(browser(&base, None, None)).header("x-plinth-chat", &sid).json(&json!({ "model": "none", "generation": "none", "messages": [] })).send().await.unwrap();
    assert_eq!(r.status(), 401);
    // each one still opens its own routes
    assert_eq!(c.get(&settings).headers(browser(&base, Some(&sid), None)).send().await.unwrap().status(), 200);
    assert_eq!(c.post(format!("{base}/chat/session")).headers(browser(&base, None, None)).header("x-plinth-chat", &chat_id).json(&json!({})).send().await.unwrap().status(), 200);
    gw.shutdown().await;
}

/// A real gateway with the page's program behind it, for the optional browser proof (`proof-admin-session.py` in
/// `crates/plinth-desktop/tools`). Only the address is printed: the fixture's keys are the synthetic constants of this
/// file. A management key the page saves is made live the way the desktop makes one live.
#[tokio::test]
#[ignore]
async fn browser_fixture() {
    let (gw, program, _l, base) = open().await;
    println!("ADMIN_FIXTURE={base}");
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    let mut applied = 0;
    while std::time::Instant::now() < deadline {
        let patches = program.patches.lock().unwrap().clone();
        for patch in &patches[applied..] {
            if let Some(k) = patch.pointer("/secrets/management_key").and_then(Value::as_str) {
                let mut live = keyed();
                live.management_key = Some(k.to_string());
                gw.set_security(live).unwrap();
            }
        }
        applied = patches.len();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    gw.shutdown().await;
}

/// A real gateway for the read-panel proof (`proof-admin-read-345.py`). `PLINTH_ADMIN_FIXTURE_MODE` picks the mode
/// (`key`, `exempt`, `local`, `no_key`), and `PLINTH_ADMIN_FIXTURE_KEY` replaces the synthetic management key with one
/// the script generated (it is never printed). Only the address and the mode are printed.
#[tokio::test]
#[ignore]
async fn browser_fixture_read() {
    let mode = std::env::var("PLINTH_ADMIN_FIXTURE_MODE").unwrap_or_else(|_| "exempt".into());
    let generated = std::env::var("PLINTH_ADMIN_FIXTURE_KEY").ok().filter(|k| !k.is_empty());
    let mut sec = match mode.as_str() {
        "key" => keyed(),
        "no_key" => SecurityConfig { remote: true, lan_require_key: false, access_key: None, management_key: None, ..Default::default() },
        "local" => SecurityConfig::default(),
        _ => SecurityConfig { loopback_exempt: true, ..keyed() },
    };
    if matches!(mode.as_str(), "key" | "exempt") {
        if let Some(k) = generated {
            sec.management_key = Some(k);
        }
    }
    let (gw, program, _l, base) = gateway_with(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), security: sec.clone(), ..Default::default() }).await;
    println!("ADMIN_FIXTURE={base}");
    println!("ADMIN_FIXTURE_MODE={mode}");
    let deadline = std::time::Instant::now() + Duration::from_secs(300);
    let mut applied = 0;
    while std::time::Instant::now() < deadline {
        let patches = program.patches.lock().unwrap().clone();
        for patch in &patches[applied..] {
            if let Some(k) = patch.pointer("/secrets/management_key").and_then(Value::as_str) {
                let mut live = sec.clone();
                live.management_key = Some(k.to_string());
                gw.set_security(live).unwrap();
            }
        }
        applied = patches.len();
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    gw.shutdown().await;
}
