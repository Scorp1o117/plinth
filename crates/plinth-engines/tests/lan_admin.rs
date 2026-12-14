//! The 0.1.7 LAN mode and the gateway's own `/admin` page, end to end on a gateway without an engine:
//!
//! * `/admin`, its CSS and its JS are served by the gateway itself, without a key, and nothing else below `/admin` is;
//! * in no-key LAN mode a private LAN client needs no key (the fake engine's `/health` route is enough);
//! * a foreign `Origin` is refused, also in no-key mode, and a state-changing request from another device must carry
//!   this PC's address as `Host` (DNS rebinding);
//! * the admin page's own same-origin fetches pass those checks, and its JSON carries no key.
//!
//! The public-source refusal (`8.8.8.8` gets 403 even when bound to `0.0.0.0`) is in the unit tests of
//! `plinth_engines::gateway::security`, where a peer address can be passed in directly.

mod common;

use common::wide_bind;
use plinth_engines::gateway::{AdminActions, AdminFut, Gateway, GatewayConfig, SecurityConfig};
use reqwest::header::{HeaderMap, HeaderValue};
use serde_json::Value;
use std::sync::Arc;

/// The desktop app's side of the `/admin` page, as much as a test needs: it answers with what it was asked to switch to.
struct FakeProgram;

impl AdminActions for FakeProgram {
    fn set_lan<'a>(&'a self, enabled: bool, require_key: bool) -> AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async move { Ok(serde_json::json!({"lan": {"enabled": enabled, "require_key": enabled && require_key}})) })
    }
}

fn client() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

fn lan_ip() -> Option<std::net::IpAddr> {
    plinth_engines::net::lan_ipv4_addresses().into_iter().find(|a| a.recommended()).map(|a| std::net::IpAddr::V4(a.ip))
}

fn with_host(host: &str, origin: Option<&str>) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("host", HeaderValue::from_str(host).unwrap());
    if let Some(o) = origin {
        h.insert("origin", HeaderValue::from_str(o).unwrap());
    }
    h
}

#[tokio::test(flavor = "multi_thread")]
async fn the_admin_page_is_served_without_a_key_and_nothing_else_below_it_is() {
    // Even with keys required: the page has to load first to ask for one.
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security: SecurityConfig::remote_with_key("test-access-key-0123456789abcdef"),
        ..Default::default()
    })
    .await
    .unwrap();
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    let c = client();
    for (path, kind, marker) in [
        ("/admin", "text/html", "<!doctype html>"),
        ("/admin/", "text/html", "Plinth"),
        ("/admin/style.css", "text/css", "--color-paper"),
        ("/admin/app.js", "text/javascript", "x-plinth-csrf"),
        ("/admin/state.mjs", "text/javascript", "export function mapStatus"),
    ] {
        let r = c.get(format!("{base}{path}")).send().await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        assert!(r.headers()["content-type"].to_str().unwrap().starts_with(kind), "{path}: {:?}", r.headers()["content-type"]);
        assert!(r.text().await.unwrap().contains(marker), "{path} is the expected file");
    }
    let r = c.get(format!("{base}/admin/settings.json")).send().await.unwrap();
    assert_eq!(r.status(), 404, "a file that does not exist is a 404, never a listing");
    assert!(r.headers()["content-type"].to_str().unwrap().starts_with("application/json"));
    // and the page is not a way into the API: the key is still needed there
    assert_eq!(c.get(format!("{base}/v1/models")).send().await.unwrap().status(), 401);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn no_key_lan_mode_admits_a_private_client_and_a_foreign_origin_is_still_refused() {
    let Some(()) = wide_bind() else { return };
    let Some(lan) = lan_ip() else {
        eprintln!("no LAN address on this machine; skipped");
        return;
    };
    let gw = Gateway::start(GatewayConfig {
        listen: "0.0.0.0:0".parse().unwrap(),
        security: SecurityConfig { remote: true, lan_require_key: false, ..Default::default() },
        ..Default::default()
    })
    .await
    .unwrap();
    gw.set_admin_actions(Some(Arc::new(FakeProgram)));
    let port = gw.addr().port();
    let base = format!("http://127.0.0.1:{port}");
    let lan_base = format!("http://{lan}:{port}");
    let c = client();

    // loopback and the LAN address, no key anywhere
    assert_eq!(c.get(format!("{base}/health")).send().await.unwrap().status(), 200);
    assert_eq!(c.get(format!("{lan_base}/health")).send().await.unwrap().status(), 200);
    assert_eq!(c.get(format!("{lan_base}/plinth/v1/status")).send().await.unwrap().status(), 200);
    let v: Value = c.get(format!("{lan_base}/plinth/v1/status")).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["lan"]["enabled"], true);
    assert_eq!(v["lan"]["require_key"], false);
    assert!(v["clients"].as_array().is_some_and(|a| !a.is_empty()), "the client registry saw the requests: {v}");
    assert_eq!(v["recent_log"].as_array().is_some_and(|a| !a.is_empty()), true, "the last log lines are there");
    assert!(v.get("program").is_some());
    // what the page may offer: from a private LAN address in no-key mode the LAN switches are live ...
    let net: Value = c.get(format!("{lan_base}/plinth/v1/net")).send().await.unwrap().json().await.unwrap();
    assert_eq!(net["can_switch"], true, "a no-key LAN client may switch the LAN mode: {net}");
    assert!(net["urls"].as_array().is_some_and(|a| !a.is_empty()), "{net}");
    assert!(net["admin_urls"].as_array().is_some_and(|a| !a.is_empty()), "{net}");
    // ... and posting the switches from that page reaches the program behind the gateway
    let r = c.post(format!("{lan_base}/plinth/v1/net")).headers(with_host(&format!("{lan}:{port}"), Some(&format!("http://{lan}:{port}")))).json(&serde_json::json!({"enabled": true, "require_key": false})).send().await.unwrap();
    assert_eq!(r.status(), 200, "the page's own same-origin POST is admitted: {r:?}");
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["lan"]["enabled"], true);

    // a browser page from anywhere else may not drive it, key or no key
    let r = c.post(format!("{lan_base}/plinth/v1/stop")).headers(with_host(&format!("{lan}:{port}"), Some("http://evil.example"))).send().await.unwrap();
    assert_eq!(r.status(), 403, "a foreign Origin is refused in no-key mode too");
    // and a state-changing request whose Host is not this PC is a DNS rebinding attempt
    let r = c.post(format!("{lan_base}/plinth/v1/stop")).headers(with_host("evil.example", None)).send().await.unwrap();
    assert_eq!(r.status(), 403);
    // the page's own same-origin fetch passes (501 here: no manager is attached, so the route is unavailable)
    let r = c.post(format!("{lan_base}/plinth/v1/stop")).headers(with_host(&format!("{lan}:{port}"), Some(&format!("http://{lan}:{port}")))).send().await.unwrap();
    assert_eq!(r.status(), 501, "admitted, and the gateway has no manager: {r:?}");

    // the page and the LAN status carry no key
    let page = c.get(format!("{lan_base}/admin")).send().await.unwrap().text().await.unwrap();
    assert!(!page.contains("test-access-key"));
    assert!(!v.to_string().to_lowercase().contains("key\":\""), "{v}");
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn key_mode_keeps_the_page_open_but_asks_every_api_request_for_the_key() {
    let Some(()) = wide_bind() else { return };
    let Some(lan) = lan_ip() else {
        eprintln!("no LAN address on this machine; skipped");
        return;
    };
    const KEY: &str = "test-access-key-0123456789abcdef";
    let gw = Gateway::start(GatewayConfig {
        listen: "0.0.0.0:0".parse().unwrap(),
        security: SecurityConfig::remote_with_key(KEY),
        ..Default::default()
    })
    .await
    .unwrap();
    let port = gw.addr().port();
    let lan_base = format!("http://{lan}:{port}");
    let c = client();
    assert_eq!(c.get(format!("{lan_base}/admin")).send().await.unwrap().status(), 200, "the page loads to ask for the key");
    assert_eq!(c.get(format!("{lan_base}/v1/models")).send().await.unwrap().status(), 401);
    // in key mode the management API stays closed to other devices (0.1.6 rule) ...
    assert_eq!(c.get(format!("{lan_base}/plinth/v1/status")).bearer_auth(KEY).send().await.unwrap().status(), 403);
    // ... and this PC's status says a key is required, without offering one
    let v: Value = c.get(format!("http://127.0.0.1:{port}/plinth/v1/status")).bearer_auth(KEY).send().await.unwrap().json().await.unwrap();
    assert_eq!(v["lan"]["require_key"], true);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_foreign_host_on_loopback_is_refused_beside_the_admin_page() {
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    gw.set_admin_actions(Some(Arc::new(FakeProgram)));
    let port = gw.addr().port();
    let c = client();
    // the ordinary local gateway refuses a foreign Host (DNS rebinding) ...
    let r = c.get(format!("http://127.0.0.1:{port}/admin")).headers(with_host("evil.example", None)).send().await.unwrap();
    assert_eq!(r.status(), 403);
    // ... and the page's own origin, on another host name than this one, is not a same-origin page
    let r = c.post(format!("http://127.0.0.1:{port}/plinth/v1/stop")).headers(with_host("127.0.0.1", Some("http://evil.example"))).send().await.unwrap();
    assert_eq!(r.status(), 403);
    // With the LAN mode off, this PC's /admin page can read but not change: a request from a program on this PC still
    // needs the local management token, which a browser page does not have. The page shows its switches disabled.
    let net: Value = c.get(format!("http://127.0.0.1:{port}/plinth/v1/net")).send().await.unwrap().json().await.unwrap();
    assert_eq!(net["lan"]["enabled"], false);
    assert_eq!(net["can_switch"], false, "a program is attached, but this caller may not switch: {net}");
    // The session answer says this PC may read without a sign-in even though there is no key to sign in with: the
    // local-only gateway is the read-only panel (the loopback exemption is a key-mode switch and not involved here).
    let s: Value = c.get(format!("http://127.0.0.1:{port}/plinth/v1/admin/session")).send().await.unwrap().json().await.unwrap();
    assert_eq!(s["read_without_session"], true, "{s}");
    assert_eq!(s["key_required"], false);
    // and the switch itself is refused with the local-proof message, not silently ignored
    let r = c.post(format!("http://127.0.0.1:{port}/plinth/v1/net")).headers(with_host(&format!("127.0.0.1:{port}"), Some(&format!("http://127.0.0.1:{port}")))).json(&serde_json::json!({"enabled": true})).send().await.unwrap();
    // 503: this gateway has no local management token at all, so the proof can never be given here (in the app it is 401
    // without the token). Either way the page is not a way around the local proof while the LAN mode is off.
    assert_eq!(r.status(), 503, "the local management token is still required when the LAN mode is off: {r:?}");
    gw.shutdown().await;
}
