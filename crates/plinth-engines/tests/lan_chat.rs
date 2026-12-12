//! Browser chat only uses ephemeral loopback listeners and generated test requests.
use plinth_engines::gateway::{
    ActiveBackend, AdminActions, AdminFut, Gateway, GatewayConfig, SecurityConfig,
};
use serde_json::{json, Value};
use std::sync::Arc;

const KEY: &str = "test-access-key-0123456789abcdef";
const ADMIN: &str = "test-manage-key-0123456789abcdef";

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

// A real gateway for the optional browser test. The harness supplies a private fake engine.
#[tokio::test]
#[ignore]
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
