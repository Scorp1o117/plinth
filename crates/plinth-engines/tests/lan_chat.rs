//! Browser chat only uses ephemeral loopback listeners and generated test requests.
use plinth_engines::gateway::{
    ActiveBackend, AdminActions, AdminFut, Gateway, GatewayConfig, SecurityConfig,
};
use plinth_engines::manage::{BoxFut, LoadOutcome, LoadRequest, ManageError, Management};
use plinth_runtime::settings::{Settings, SettingsStore};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{Arc, Mutex};

const KEY: &str = "test-access-key-0123456789abcdef";
const ADMIN: &str = "test-manage-key-0123456789abcdef";
const KEY_2: &str = "test-access-key-fedcba9876543210";
const ADMIN_2: &str = "test-manage-key-fedcba9876543210";

struct Fixture;
impl AdminActions for Fixture {
    fn chat_context(&self, alias: &str) -> Option<u32> {
        (alias == "Qwen4 (fixture)").then_some(1536)
    }
    fn set_lan<'a>(&'a self, _: bool, _: bool) -> AdminFut<'a, Result<Value, String>> {
        Box::pin(async { Err("fixture".into()) })
    }
}

async fn gateway() -> Gateway {
    let mut security = SecurityConfig::remote_with_key(KEY);
    security.management_key = Some(ADMIN.into());
    Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security,
        admin: Some(Arc::new(Fixture)),
        ..Default::default()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn scoped_session_rotation_origin_and_no_key() {
    let gw = gateway().await;
    let base = format!("http://{}", gw.addr());
    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let page = c.get(format!("{base}/chat")).send().await.unwrap();
    assert!(page.status().is_success());
    assert!(page.headers().contains_key("content-security-policy"));
    let html = page.text().await.unwrap();
    assert!(!html.contains(KEY) && !html.contains(ADMIN));
    let post = |path: &str, token: &str| {
        c.post(format!("{base}{path}"))
            .header("Origin", &base)
            .header("x-plinth-chat", token)
    };
    let url = "/chat/session";
    // Withhold the entire advertised body. Authorization must already answer.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut socket = tokio::net::TcpStream::connect(gw.addr()).await.unwrap();
    let headers = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: {}\r\nOrigin: {base}\r\nx-plinth-chat: invalid\r\nContent-Length: 100000\r\n\r\n",
        gw.addr()
    );
    socket.write_all(headers.as_bytes()).await.unwrap();
    let mut status = [0u8; 12];
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        socket.read_exact(&mut status),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(&status, b"HTTP/1.1 401");
    // Invalid inference bodies must not reach the JSON parser before session validation.
    assert_eq!(
        post("/v1/chat/completions", "-")
            .body("{")
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    assert_eq!(
        post(url, "-")
            .body(" ".repeat(4097))
            .send()
            .await
            .unwrap()
            .status(),
        413
    );
    let wrong = post(url, "-")
        .json(&json!({"key": ADMIN}))
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    let foreign = c
        .post(format!("{base}{url}"))
        .header("Origin", "http://localhost:5555")
        .json(&json!({"key":KEY}))
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
    let login = post(url, "-")
        .json(&json!({"key":KEY}))
        .send()
        .await
        .unwrap();
    assert!(!login.headers().contains_key("set-cookie"));
    let answer: Value = login.json().await.unwrap();
    assert!(answer["model"].is_null());
    let id = answer["session"].as_str().unwrap();
    assert_ne!(id, KEY);
    assert_ne!(id, ADMIN);
    assert_eq!(
        post(url, id)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    for path in [
        "/plinth/v1/admin/settings",
        "/plinth/v1/stop",
        "/v1/embeddings",
        "/v1/chat/completions?x",
    ] {
        assert_eq!(
            post(path, id)
                .json(&json!({}))
                .send()
                .await
                .unwrap()
                .status(),
            403
        );
    }
    assert_eq!(
        post("/v1/chat/completions", id)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        503
    );
    // Only the access key authorizes chat. Rotating management alone cannot revoke it.
    let mut next = SecurityConfig::remote_with_key(KEY);
    next.management_key = Some("new-manage-key-0123456789abcdef".into());
    gw.set_security(next.clone()).unwrap();
    assert_eq!(
        post(url, id)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    next.access_key = Some("new-access-key-0123456789abcdef".into());
    gw.set_security(next.clone()).unwrap();
    assert_eq!(
        post(url, id)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        401
    );
    next.lan_require_key = false;
    gw.set_security(next).unwrap();
    assert_eq!(
        post(url, "-")
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    gw.shutdown().await;
}

/* ---------- a program behind the gateway that changes keys the way the desktop app does ---------- */

/// One key patch this program received, and what became of it.
#[derive(Clone, Debug, PartialEq)]
struct Save {
    /// The keys the patch replaced.
    keys: Vec<&'static str>,
    /// `Ok(whether a second store over the same file loads what is published)`, or `Err` when the file or the gateway
    /// refused the change and nothing became live.
    outcome: Result<bool, ()>,
}

/// The part of the desktop app's `DesktopAdmin` that changes a key, over the product's own settings: a store on a
/// throw-away folder, the published copy, a gate every change passes through and the gateway in a slot. A key patch
/// goes the way the app's `set_settings` → `apply_security` → `persist_security` sends it: the typed key through
/// `RemoteSettings`, then `SecurityConfig::from_settings`, the file, and only then the gateway. Nothing here moves the
/// listener (it stays the loopback one it was started on), so a patch that names anything but the two keys is refused.
struct Program {
    store: SettingsStore,
    published: Mutex<Settings>,
    /// The app's `settings_gate`: one settings change at a time.
    gate: tokio::sync::Mutex<()>,
    /// The app's `slot`: the gateway, once it is started.
    slot: tokio::sync::Mutex<Option<Gateway>>,
    saves: Mutex<Vec<Save>>,
    /// The throw-away library the settings name. It is empty and nothing reads it.
    library: std::path::PathBuf,
}

/// The two keys a patch names, and nothing else. A patch that names any other setting is refused before the settings are
/// read: this program has no way to move a listener or a library.
fn key_patch(patch: &Value) -> std::result::Result<(Option<&str>, Option<&str>), String> {
    let only = |v: &Value, names: &[&str]| v.as_object().is_none_or(|m| m.keys().all(|k| names.contains(&k.as_str())));
    let other = || Err("this program changes the access key and the management key only; the listener, the LAN mode and the library stay as they are".to_string());
    if !only(patch, &["secrets"]) {
        return other();
    }
    let Some(secrets) = patch.get("secrets") else {
        return Ok((None, None));
    };
    if !only(secrets, &["management_key", "access_key"]) {
        return other();
    }
    let key = |field: &str| secrets.get(field).and_then(Value::as_str);
    Ok((key("management_key"), key("access_key")))
}

impl Program {
    /// The settings view of the `/admin` page, in the shape of the desktop app's: no key in it, only whether one is set.
    fn settings_view(&self) -> Value {
        let s = self.published.lock().unwrap();
        let order = match s.source_order.as_str() {
            "modelscope_first" => "modelscope_first",
            "modelscope_only" => "modelscope_only",
            _ => "hf_first",
        };
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "library": {
                "active": self.library.display().to_string(),
                "known": s.library_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            },
            "engines": [],
            "load_default": "",
            "proxy": s.proxy,
            "sources": {
                "order": order,
                "hf_endpoints": s.endpoints,
                "modelscope_endpoints": s.modelscope_endpoints,
                "github_mirrors": s.github_mirrors,
            },
            "updates": {"mode": "auto", "endpoint": ""},
            "secrets": {
                "hf_token": {"set": s.hf_token.is_some()},
                "modelscope_token": {"set": s.modelscope_token.is_some()},
                "management_key": {"set": s.remote.management_key.is_some()},
                "access_key": {"set": s.remote.access_key.is_some()},
            },
            "language": s.language,
        })
    }

    /// Whether a second store over the same file loads the keys and the library that are published now.
    fn file_agrees(&self, s: &Settings) -> bool {
        SettingsStore::at(self.store.path())
            .load()
            .map(|disk| disk.remote == s.remote && disk.active_library == s.active_library)
            .unwrap_or(false)
    }

    /// `persist_security` of the desktop app, in its order: the settings as the gateway's rules, the file, the gateway,
    /// the published copy. A gateway that refuses the settings gets the previous file back and nothing changes.
    async fn persist(&self, s: Settings) -> std::result::Result<(), ()> {
        let sec = SecurityConfig::from_settings(&s).map_err(|_| ())?;
        let guard = self.slot.lock().await;
        let gw = guard.as_ref().ok_or(())?;
        self.store.save(&s).map_err(|_| ())?;
        if gw.set_security(sec).is_err() {
            // the previous file goes back, as the app does when the gateway refuses the settings
            let _ = self.store.save(&self.published.lock().unwrap());
            return Err(());
        }
        *self.published.lock().unwrap() = s;
        Ok(())
    }

    /// What became of every key patch, for the harness: counts and one yes-or-no, never a key.
    fn summary(&self) -> String {
        let saves = self.saves.lock().unwrap();
        let count = |key: &str| saves.iter().filter(|s| s.keys.contains(&key)).count();
        format!(
            "patches={} management_key={} access_key={} refused={} file_agrees_with_published={}",
            saves.len(),
            count("management_key"),
            count("access_key"),
            saves.iter().filter(|s| s.outcome.is_err()).count(),
            self.file_agrees(&self.published.lock().unwrap())
        )
    }

    /// The gateway, once it is started, is kept here the way the app keeps it.
    async fn close(&self) {
        if let Some(gw) = self.slot.lock().await.take() {
            gw.shutdown().await;
        }
    }

}

impl AdminActions for Program {
    fn chat_context(&self, alias: &str) -> Option<u32> {
        (alias == "Qwen4 (fixture)").then_some(1536)
    }

    /// This program has no listener to move; the switch is the desktop app's.
    fn set_lan<'a>(&'a self, _: bool, _: bool) -> AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async { Err("this program changes keys only; the LAN switch is the Plinth app's".into()) })
    }

    fn settings(&self) -> Value {
        self.settings_view()
    }

    fn set_settings<'a>(&'a self, patch: Value) -> AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async move {
            let (management, access) = key_patch(&patch)?;
            let _gate = self.gate.lock().await;
            let mut s = self.published.lock().unwrap().clone();
            let old = s.remote.clone();
            // Validate both roles against the previous pair before publishing either change.
            if let Some(key) = management {
                s.remote.set_management_key(key).map_err(|e| e.to_string())?;
                if old.management_key == s.remote.management_key {
                    return Err("choose a different management key".into());
                }
            }
            if let Some(key) = access {
                if old.management_key.as_deref() == Some(key.trim()) {
                    return Err("the access key must differ from the previous management key".into());
                }
                s.remote.set_access_key(key).map_err(|e| e.to_string())?;
            }
            let keys: Vec<&'static str> = [(management.is_some(), "management_key"), (access.is_some(), "access_key")]
                .into_iter()
                .filter(|(named, _)| *named)
                .map(|(_, key)| key)
                .collect();
            if keys.is_empty() {
                return Ok(self.settings_view());
            }
            let outcome = self.persist(s.clone()).await.map(|()| self.file_agrees(&s));
            let saved = outcome.is_ok();
            self.saves.lock().unwrap().push(Save { keys, outcome });
            if !saved {
                return Err("the settings could not be saved; nothing changed".into());
            }
            Ok(self.settings_view())
        })
    }
}

/// The throw-away library of the settings: empty, and nothing in it is ever read.
struct EmptyLibrary;

impl Management for EmptyLibrary {
    fn list_models(&self) -> BoxFut<'_, std::result::Result<Vec<plinth_engines::manage::LibraryModel>, ManageError>> {
        Box::pin(async { Ok(vec![]) })
    }

    fn load(&self, _: LoadRequest) -> BoxFut<'_, std::result::Result<LoadOutcome, ManageError>> {
        Box::pin(async { Err(ManageError::new(404, plinth_core::msg::Code::ModelNotFound, "the fixture library is empty")) })
    }

    fn stop(&self) -> BoxFut<'_, std::result::Result<(), ManageError>> {
        Box::pin(async { Ok(()) })
    }

    fn load_state(&self) -> Value {
        json!({"state": "idle"})
    }
}

/// The throw-away folders of a keyed gateway: the settings and the empty library they name. They go when this does.
struct Folders {
    config: tempfile::TempDir,
    library: tempfile::TempDir,
}

impl Folders {
    /// Removes both now, and says whether they are gone.
    fn remove(self) -> bool {
        let library = self.library.path().to_path_buf();
        self.config.close().is_ok() && self.library.close().is_ok() && !library.exists()
    }
}

/// A real gateway on an ephemeral loopback port in key mode (the LAN mode with keys required, management allowed),
/// behind it a program whose settings and library live in throw-away folders. The keys are the ones typed through the
/// product's own setters, so the settings file holds them the way the app's would.
async fn keyed_gateway(access: &str, management: &str) -> (Arc<Program>, Folders, String) {
    let config = tempfile::tempdir().unwrap();
    let library = tempfile::tempdir().unwrap();
    let store = SettingsStore::at(config.path().join("settings.json"));
    let mut s = store.load().unwrap();
    s.activate_library(library.path());
    s.enable_lan(true, true).unwrap();
    s.remote.management_remote = true;
    s.remote.ensure_keys().unwrap();
    s.remote.set_access_key(access).unwrap();
    s.remote.set_management_key(management).unwrap();
    store.save(&s).unwrap();
    let sec = SecurityConfig::from_settings(&s).unwrap();
    assert_eq!((sec.remote, sec.lan_require_key, sec.management_remote), (true, true, true));
    let program = Arc::new(Program {
        store,
        published: Mutex::new(s),
        gate: tokio::sync::Mutex::new(()),
        slot: tokio::sync::Mutex::new(None),
        saves: Mutex::new(Vec::new()),
        library: library.path().to_path_buf(),
    });
    // The listener is this PC only whatever the settings say about the LAN mode: nothing here is reachable from another device.
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security: sec,
        admin: Some(program.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let base = format!("http://{}", gw.addr());
    assert!(gw.addr().ip().is_loopback());
    gw.set_management(Some(Arc::new(EmptyLibrary)));
    *program.slot.lock().await = Some(gw);
    (program, Folders { config, library }, base)
}

/// Headers a browser sends from the gateway's own `/admin` page, and a sign-in with the management key.
fn page(base: &str, cookie: Option<&str>, csrf: Option<&str>) -> reqwest::header::HeaderMap {
    let mut h = reqwest::header::HeaderMap::new();
    h.insert("origin", reqwest::header::HeaderValue::from_str(base).unwrap());
    if let Some(c) = cookie {
        h.insert("cookie", reqwest::header::HeaderValue::from_str(&format!("plinth_admin={c}")).unwrap());
    }
    if let Some(c) = csrf {
        h.insert("x-plinth-csrf", reqwest::header::HeaderValue::from_str(c).unwrap());
    }
    h
}

async fn sign_in(c: &reqwest::Client, base: &str, key: &str) -> (String, String) {
    let r = c.post(format!("{base}/plinth/v1/admin/login")).headers(page(base, None, None)).json(&json!({"key": key})).send().await.unwrap();
    assert_eq!(r.status(), 200, "the management key signs in");
    let cookie = r.headers().get_all("set-cookie").iter().find_map(|v| v.to_str().ok()?.strip_prefix("plinth_admin=").map(|rest| rest.split(';').next().unwrap().to_string())).expect("a session cookie");
    let body: Value = r.json().await.unwrap();
    (cookie, body["csrf_token"].as_str().unwrap().to_string())
}

async fn chat(c: &reqwest::Client, base: &str, path: &str, token: &str, body: Value) -> reqwest::StatusCode {
    c.post(format!("{base}{path}")).header("Origin", base).header("x-plinth-chat", token).json(&body).send().await.unwrap().status()
}

async fn settings_post(c: &reqwest::Client, url: &str, base: &str, cookie: &str, csrf: &str, patch: Value) -> reqwest::Response {
    c.post(url).headers(page(base, Some(cookie), Some(csrf))).json(&patch).send().await.unwrap()
}

/// No answer, no error and no audit line may carry one of the keys.
fn no_key(text: &str) {
    for key in [KEY, ADMIN, KEY_2, ADMIN_2] {
        assert!(!text.contains(key), "an answer carries a key: {text}");
    }
}

async fn admin_login(c: &reqwest::Client, base: &str, key: &str) -> reqwest::StatusCode {
    c.post(format!("{base}/plinth/v1/admin/login")).headers(page(base, None, None)).json(&json!({"key": key})).send().await.unwrap().status()
}

/// A signed-in page sends nine patches that break a rule. The gateway refuses eight of them before the program sees
/// anything (the field named, the value never repeated) and the program refuses the ninth; nothing is written, and a
/// chat session lives through all of them.
///
/// Nine, where a gateway at this head lets ten through: every request of a signed-in page counts as a wrong key for
/// the gateway's limiter (see `a_signed_in_page_is_not_locked_out_by_the_wrong_key_limiter`), so the eleventh inside a
/// minute would be answered 429 where 400 is expected.
#[tokio::test]
async fn a_key_patch_that_breaks_a_rule_changes_nothing() {
    let (program, _folders, base) = keyed_gateway(KEY, ADMIN).await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{base}/plinth/v1/admin/settings");
    let chat_id = chat_login(&c, &base, KEY).await;
    let (sid, csrf) = sign_in(&c, &base, ADMIN).await;
    let file = std::fs::read_to_string(program.store.path()).unwrap();
    for (patch, by) in [
        (json!({"secrets": {"access_key": ADMIN}}), "secrets.management_key"),
        (json!({"secrets": {"management_key": KEY}}), "secrets.management_key"),
        (json!({"secrets": {"access_key": "short"}}), "secrets.access_key"),
        (json!({"secrets": {"access_key": "abcdefghijklmnop\u{4e2d}"}}), "secrets.access_key"),
        (json!({"secrets": {"management_key": ADMIN_2, "access_key": KEY_2}, "lan": {"port": 17871}}), "secrets.management_key"),
        (json!({"secrets": {"management_key": ADMIN_2, "access_key": ADMIN_2}}), "secrets.management_key"),
        (json!({"secrets": {"management_key": ADMIN}}), "secrets.management_key"),
        (json!({"typo": 1}), "unknown"),
    ] {
        let r = settings_post(&c, &url, &base, &sid, &csrf, patch.clone()).await;
        assert_eq!(r.status(), 400, "{patch}");
        let e: Value = r.json().await.unwrap();
        assert_eq!((e["error"]["code"].as_str(), e["error"]["params"]["field"].as_str()), (Some("settings_invalid"), Some(by)), "{patch}");
        no_key(&e.to_string());
    }
    // The ninth: the gateway finds nothing wrong with it, and the program, which cannot move a listener, refuses it.
    let r = settings_post(&c, &url, &base, &sid, &csrf, json!({"lan": {"enabled": false}})).await;
    assert_eq!(r.status(), 400);
    let e: Value = r.json().await.unwrap();
    assert_eq!(e["error"]["code"], "settings_invalid");
    assert!(e["error"]["message"].as_str().unwrap().contains("changes the access key and the management key only"), "{e}");
    assert!(program.saves.lock().unwrap().is_empty(), "nothing reached the settings");
    assert_eq!(std::fs::read_to_string(program.store.path()).unwrap(), file, "the file was not written");
    assert_eq!(program.summary(), "patches=0 management_key=0 access_key=0 refused=0 file_agrees_with_published=true");
    // The chat session lives through all of it.
    assert_eq!(chat(&c, &base, "/chat/session", &chat_id, json!({})).await, 200);
    program.close().await;
}

/// A rotation goes through the page's settings route and the program's own settings, not through a hand-made
/// `SecurityConfig`: what the file says afterwards is what the gateway enforces. Only the access key ends a chat
/// session (a management-only change leaves it alone), every key change ends the admin sessions, and no answer and no
/// audit line carries a key.
///
/// Eight requests of the signed-in page is what this spends, inside the ten of the limiter (see the test above).
#[tokio::test]
async fn a_rotation_through_the_settings_path_ends_only_what_the_key_changed() {
    let (program, folders, base) = keyed_gateway(KEY, ADMIN).await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{base}/plinth/v1/admin/settings");
    let session = "/chat/session";

    // A chat session opened with the access key, and an admin session opened with the management key.
    let chat_id = chat_login(&c, &base, KEY).await;
    assert_ne!(chat_id, KEY);
    let (sid, csrf) = sign_in(&c, &base, ADMIN).await;
    // A change needs the session's own CSRF token: without it, with a wrong one, and with no session at all.
    let patch = json!({"secrets": {"management_key": ADMIN_2}});
    assert_eq!(settings_post(&c, &url, &base, &sid, "", patch.clone()).await.status(), 403);
    assert_eq!(settings_post(&c, &url, &base, &sid, "not-the-token", patch.clone()).await.status(), 403);
    assert_eq!(c.post(&url).headers(page(&base, None, None)).json(&patch).send().await.unwrap().status(), 401);

    // Only the management key changes. The file is written first and the gateway second, and the answer says only that
    // a key is set.
    let r = settings_post(&c, &url, &base, &sid, &csrf, patch).await;
    assert_eq!(r.status(), 200);
    let view = r.text().await.unwrap();
    no_key(&view);
    let view: Value = serde_json::from_str(&view).unwrap();
    assert_eq!(view["program"]["secrets"]["management_key"], json!({"set": true}));
    assert_eq!(program.saves.lock().unwrap().as_slice(), [Save { keys: vec!["management_key"], outcome: Ok(true) }].as_slice());
    // The admin sessions proved the old key and are gone; the old management key opens nothing any more.
    assert_eq!(c.get(&url).headers(page(&base, Some(&sid), None)).send().await.unwrap().status(), 401);
    assert_eq!(admin_login(&c, &base, ADMIN).await, 401);
    // The chat session was issued against the access key, which did not change: it is still the same session.
    assert_eq!(chat(&c, &base, session, &chat_id, json!({})).await, 200, "a management-only rotation keeps the chat session");

    // Only the access key changes.
    let (sid2, csrf2) = sign_in(&c, &base, ADMIN_2).await;
    let r = settings_post(&c, &url, &base, &sid2, &csrf2, json!({"secrets": {"access_key": KEY_2}})).await;
    assert_eq!(r.status(), 200);
    no_key(&r.text().await.unwrap().as_str());
    assert_eq!(program.saves.lock().unwrap().len(), 2);
    // The admin session is gone with it. The management key still signs in; an access key never does.
    assert_eq!(c.get(&url).headers(page(&base, Some(&sid2), None)).send().await.unwrap().status(), 401);
    assert_eq!(admin_login(&c, &base, KEY_2).await, 401);
    let (sid3, _) = sign_in(&c, &base, ADMIN_2).await;

    // Every chat session ended at once, before anything is read from the request.
    assert_eq!(chat(&c, &base, session, &chat_id, json!({})).await, 401, "the access-key rotation ended the chat session");
    assert_eq!(chat(&c, &base, "/v1/chat/completions", &chat_id, json!({"messages": []})).await, 401);
    // The old access key, the management key of before and the one of now never open a chat; the new access key does,
    // and it is a session of its own.
    for key in [KEY, ADMIN, ADMIN_2, "incorrect"] {
        assert_eq!(chat(&c, &base, session, "-", json!({"key": key})).await, 401, "a key that is not the access key");
    }
    let again = chat_login(&c, &base, KEY_2).await;
    assert_ne!(again, chat_id);
    assert_eq!(chat(&c, &base, session, &again, json!({})).await, 200);

    // What is written down is what is enforced, and nothing else moved: a second store over the same file loads the
    // live pair with the library and the switches as they were, and the file names no key that is not live.
    let disk = SettingsStore::at(program.store.path()).load().unwrap();
    assert_eq!((disk.remote.access_key.as_deref(), disk.remote.management_key.as_deref()), (Some(KEY_2), Some(ADMIN_2)));
    assert_eq!(disk.active_library.as_deref(), Some(program.library.as_path()));
    assert_eq!((disk.lan.enabled, disk.lan.require_key, disk.remote.management_remote), (true, true, true));
    let text = std::fs::read_to_string(program.store.path()).unwrap();
    assert!(text.contains(KEY_2) && text.contains(ADMIN_2), "the file holds the live pair");
    assert!(!text.contains(KEY) && !text.contains(ADMIN), "and no key that stopped working");
    assert_eq!(Path::new(program.store.path()).parent().unwrap(), folders.config.path(), "the settings never left the throw-away folder");
    // The audit says two saves happened, and never a key.
    let audit = c.get(format!("{base}/plinth/v1/admin/audit")).headers(page(&base, Some(&sid3), None)).send().await.unwrap();
    assert_eq!(audit.status(), 200);
    let audit: Value = audit.json().await.unwrap();
    no_key(&audit.to_string());
    assert_eq!(audit["entries"].as_array().unwrap().iter().filter(|e| e["action"] == "settings" && e["ok"] == true).count(), 2);
    assert_eq!(program.summary(), "patches=2 management_key=1 access_key=1 refused=0 file_agrees_with_published=true");
    program.close().await;
}

/// On the inference API the old access key stops working the moment the new one is saved, and neither management key
/// was ever an access key.
#[tokio::test]
async fn the_old_access_key_stops_on_the_inference_api_when_the_new_one_is_saved() {
    let (program, _folders, base) = keyed_gateway(KEY, ADMIN).await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let health = format!("{base}/health");
    assert_eq!(c.get(&health).bearer_auth(KEY).send().await.unwrap().status(), 200);
    assert_eq!(c.get(&health).bearer_auth(ADMIN).send().await.unwrap().status(), 401);
    let (sid, csrf) = sign_in(&c, &base, ADMIN).await;
    let r = settings_post(&c, &format!("{base}/plinth/v1/admin/settings"), &base, &sid, &csrf, json!({"secrets": {"access_key": KEY_2}})).await;
    assert_eq!(r.status(), 200);
    assert_eq!(c.get(&health).bearer_auth(KEY).send().await.unwrap().status(), 401, "the old key stopped at once");
    assert_eq!(c.get(&health).bearer_auth(KEY_2).send().await.unwrap().status(), 200, "the new one works at once");
    assert_eq!(c.get(&health).bearer_auth(ADMIN).send().await.unwrap().status(), 401, "a management key is not an access key");
    program.close().await;
}

async fn chat_login(c: &reqwest::Client, base: &str, key: &str) -> String {
    let r = c.post(format!("{base}/chat/session")).header("Origin", base).json(&json!({"key": key})).send().await.unwrap();
    assert_eq!(r.status(), 200);
    r.json::<Value>().await.unwrap()["session"].as_str().unwrap().to_string()
}

/// The page's own polls must not lock the page out. `/admin` polls about thirty management reads a minute while it is
/// signed in, each with the session cookie and no key, and a page is expected to stay open and signed in for longer
/// than a minute before it saves a rotation.
///
/// A normal regression since 47e53de: `security::decide` no longer counts a request without a presented key as a wrong
/// key when it carries a live `/admin` session on a management route, so the page's own reads do not fill
/// `FailureLimiter`. Before the fix the eleventh read inside a minute was 429, and so was a save that carried the right
/// cookie and CSRF token (reproduced then by proof-admin-session-limit.py). The thresholds are unchanged: an address
/// that is already limited, a wrong key presented beside the cookie, and every other route still count as before.
#[tokio::test]
async fn a_signed_in_page_is_not_locked_out_by_the_wrong_key_limiter() {
    let (program, folders, base) = keyed_gateway(KEY, ADMIN).await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let url = format!("{base}/plinth/v1/admin/settings");
    let (sid, csrf) = sign_in(&c, &base, ADMIN).await;
    // Thirty reads in a minute is what the page's own polls send, sent here as fast as they go.
    let reads = futures_util::future::join_all((0..30).map(|_| {
        let (c, url, base, sid) = (c.clone(), url.clone(), base.to_string(), sid.clone());
        async move { c.get(&url).headers(page(&base, Some(&sid), None)).send().await.unwrap().status() }
    }))
    .await;
    let locked = reads.iter().filter(|s| **s == reqwest::StatusCode::TOO_MANY_REQUESTS).count();
    // and a rotation saved afterwards
    let saved = settings_post(&c, &url, &base, &sid, &csrf, json!({"secrets": {"management_key": ADMIN_2}})).await.status();
    // The gateway is closed and the throw-away folders removed before anything is asserted: this test is meant to fail
    // at this head, and a failure must not leave a settings file behind.
    program.close().await;
    let removed = folders.remove();
    assert_eq!(locked, 0, "{locked} of thirty reads of a signed-in page were answered 429");
    assert_eq!(saved, 200);
    assert_eq!(program.saves.lock().unwrap().len(), 1);
    assert!(removed, "the throw-away folders are still there");
}

// The short-viewport shell: the composer must not be inside the part of the footer that scrolls when a phone turns
// into landscape or a keyboard opens. The browser proof drives the geometry; this pins the served contract.
#[tokio::test]
async fn chat_shell_keeps_the_composer_outside_the_scrolling_status() {
    let gw = gateway().await;
    let base = format!("http://{}", gw.addr());
    let c = reqwest::Client::builder().no_proxy().build().unwrap();
    let get = |path: &str| {
        let c = c.clone();
        let url = format!("{base}{path}");
        async move { c.get(url).send().await.unwrap().text().await.unwrap() }
    };
    let (html, css, js) = tokio::join!(get("/chat"), get("/chat/chat.css"), get("/chat/chat.js"));
    let brief = html
        .find("id=\"brief\"")
        .expect("the status block has its own scroll area");
    let composer = html
        .find("id=\"composer\"")
        .expect("the composer is still there");
    let footer_end = brief
        + html[brief..]
            .find("</footer>")
            .expect("the composer stays in the footer card");
    assert!(composer > brief && composer < footer_end);
    assert!(html.contains("interactive-widget=resizes-content"));
    assert!(css.contains("--app-height, 100svh") && css.contains("@media(max-height: 480px)"));
    assert!(css.contains("@media(max-height: 150px)") && css.contains("header { display: none }"));
    assert!(css.contains("#brief { min-height: 0; overflow-y: auto"));
    assert!(css.contains("#composer { flex: none }"));
    assert!(js.contains("visualViewport") && js.contains("--app-height"));
    gw.shutdown().await;
}

// A real gateway in key mode, with the program above, for the optional browser proof of a key rotation
// (`tools/proof-key-rotation.py`). The harness supplies a private fake engine and the two first keys; the throw-away
// folders go when the harness closes this process's input. Nothing here prints a key.
#[tokio::test]
#[ignore = "fixture for the Python browser proofs: waits on stdin until the harness closes it"]
async fn rotation_fixture() {
    let access = std::env::var("PLINTH_ROTATION_ACCESS_KEY").expect("PLINTH_ROTATION_ACCESS_KEY");
    let management = std::env::var("PLINTH_ROTATION_MANAGEMENT_KEY").expect("PLINTH_ROTATION_MANAGEMENT_KEY");
    let port: u16 = std::env::var("PLINTH_CHAT_FIXTURE_PORT").expect("PLINTH_CHAT_FIXTURE_PORT").parse().unwrap();
    let (program, folders, _) = keyed_gateway(&access, &management).await;
    let held = program.slot.lock().await;
    let gw = held.as_ref().expect("the gateway is open");
    gw.set_backend(Some(ActiveBackend {
        port,
        alias: "Qwen4 (fixture)".into(),
        engine: None,
        native_messages: false,
    }));
    println!("CHAT_FIXTURE=http://{}", gw.addr());
    drop(held);
    // Until the harness closes the input, or ten minutes pass.
    let stopped = tokio::task::spawn_blocking(|| std::io::stdin().read_line(&mut String::new()).unwrap_or(0));
    let _ = tokio::time::timeout(std::time::Duration::from_secs(600), async { stopped.await.ok() }).await;
    println!("ROTATION_SUMMARY {}", program.summary());
    program.close().await;
    println!("ROTATION_FOLDERS removed={}", folders.remove());
}

// A real gateway for the optional browser test. The harness supplies a private fake engine.
#[tokio::test]
#[ignore = "fixture for the Python browser proofs: holds a real gateway for the run"]
async fn browser_fixture() {
    let gw = gateway().await;
    let port = std::env::var("PLINTH_CHAT_FIXTURE_PORT")
        .unwrap()
        .parse()
        .unwrap();
    gw.set_backend(Some(ActiveBackend {
        port,
        alias: "Qwen4 (fixture)".into(),
        engine: None,
        native_messages: false,
    }));
    println!("CHAT_FIXTURE=http://{}", gw.addr());
    tokio::time::sleep(std::time::Duration::from_secs(180)).await;
    gw.shutdown().await;
}
