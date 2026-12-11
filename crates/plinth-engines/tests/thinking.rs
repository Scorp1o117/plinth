//! Issue #104 item 3, end to end: an outside client asks for no thinking and the engine is handed the field it reads.
//!
//! The gateway is started in front of a stand-in engine (an axum server in this test) that answers with the body it
//! received, so these tests check what really reaches the engine, not only the mapping in `plinth_engines::thinking`.
//!
//! Run: cargo test -p plinth-engines --test thinking

use std::sync::{Arc, Mutex};

use axum::body::Body;
use axum::extract::Request;
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Router;
use plinth_engines::gateway::{ActiveBackend, Gateway, GatewayConfig, MessagesMode};
use plinth_engines::types::EngineId;
use serde_json::{json, Value};

fn client() -> reqwest::Client {
    plinth_engines::download::http_client_builder().no_proxy().build().unwrap()
}

/// Starts a stand-in engine that reports the body of every POST it received, and the gateway in front of it.
async fn setup(engine: Option<EngineId>, native_messages: bool, api_thinking_off: bool) -> (String, Arc<Mutex<Vec<Value>>>, Gateway) {
    let seen: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().fallback(move |req: Request| {
        let log = log.clone();
        async move {
            let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default();
            let v: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
            log.lock().unwrap().push(v);
            // a chat completion, so the translated Anthropic route has something to translate back
            let answer = json!({
                "id": "chatcmpl-1", "object": "chat.completion", "model": "m",
                "choices": [{"index": 0, "message": {"role": "assistant", "content": "pong"}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 2, "completion_tokens": 1},
            });
            let mut r = Response::new(Body::from(answer.to_string()));
            *r.status_mut() = StatusCode::OK;
            r.headers_mut().insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
            r
        }
    });
    let engine_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let engine_port = engine_listener.local_addr().unwrap().port();
    tokio::spawn(async move { axum::serve(engine_listener, app).await.unwrap() });

    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        messages_mode: MessagesMode::Auto,
        api_thinking_off,
        ..Default::default()
    })
    .await
    .unwrap();
    gw.set_backend(Some(ActiveBackend { port: engine_port, alias: "m".into(), native_messages, engine }));
    let base = format!("http://127.0.0.1:{}", gw.addr().port());
    (base, seen, gw)
}

fn chat_body(messages: Value, extra: Value) -> Value {
    let mut body = json!({"model": "m", "messages": messages});
    for (k, v) in extra.as_object().cloned().unwrap_or_default() {
        body[k] = v;
    }
    body
}

fn user() -> Value {
    json!([{ "role": "user", "content": "hello" }])
}

#[tokio::test]
async fn an_openai_request_that_asks_for_no_thinking_reaches_the_engine_in_its_own_field() {
    let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, false).await;
    let r = client()
        .post(format!("{base}/v1/chat/completions"))
        .json(&chat_body(user(), json!({"reasoning_effort": "none"})))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "the engine was handed the switch: {sent}");
}

#[tokio::test]
async fn a_request_that_says_nothing_is_forwarded_untouched_unless_the_person_turned_the_default_on() {
    let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, false).await;
    let r = client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({}))).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert!(sent.get("chat_template_kwargs").is_none(), "nothing asked, nothing written: {sent}");

    // the Settings switch: every unasked request now asks the engine for no thinking, and a running gateway reads it at once
    let (base, seen, gw) = setup(Some(EngineId::LlamaCpp), true, false).await;
    gw.set_api_thinking_off(true);
    client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({}))).send().await.unwrap();
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
    // a request that asks for thinking keeps it, whatever the default says
    client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({"reasoning_effort": "high"}))).send().await.unwrap();
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "{sent}");
}

#[tokio::test]
async fn an_anthropic_request_that_disables_thinking_is_translated_with_the_switch() {
    // an engine with no `/v1/messages` of its own: the gateway translates, and the chat body it builds carries the ask
    let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), false, false).await;
    let body = json!({
        "model": "m", "max_tokens": 16,
        "thinking": {"type": "disabled"},
        "messages": [{"role": "user", "content": "hello"}],
    });
    let r = client().post(format!("{base}/v1/messages")).json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
    // the engine never sees Anthropic's own field: it reads chat completions
    assert!(sent.get("thinking").is_none(), "{sent}");
    // and the answer came back in the Messages API shape
    let answer: Value = r.json().await.unwrap();
    assert_eq!(answer["type"], "message");
    assert_eq!(answer["content"][0]["text"], "pong");
}

#[tokio::test]
async fn an_anthropic_request_the_engine_serves_itself_still_carries_the_switch() {
    // llama.cpp answers /v1/messages itself: the body is passed through, with the template switch added next to the
    // client's own `thinking` object (which the engine may or may not read)
    let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, false).await;
    let body = json!({
        "model": "m", "max_tokens": 16,
        "thinking": {"type": "disabled"},
        "messages": [{"role": "user", "content": "hello"}],
    });
    let r = client().post(format!("{base}/v1/messages")).json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
    assert_eq!(sent["thinking"], json!({"type": "disabled"}), "the client's own field is left as it wrote it: {sent}");
}

#[tokio::test]
async fn an_engine_that_decides_at_launch_gets_no_field_it_does_not_know() {
    // Basalt fixes reasoning in its pack, not per request
    let (base, seen, _gw) = setup(Some(EngineId::Basalt), true, false).await;
    client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({"reasoning_effort": "none"}))).send().await.unwrap();
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert!(sent.get("chat_template_kwargs").is_none(), "the body is the client's own: {sent}");
    assert_eq!(sent["reasoning_effort"], json!("none"), "the client's field is not taken away from it either: {sent}");
    // /health says what this gateway does with reasoning, so an agent can read it before asking
    let health: Value = client().get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["thinking"], json!({"per_request": false, "off_by_default": false}), "{health}");
}

#[tokio::test]
async fn the_strata_family_is_told_per_request_and_health_says_so() {
    // PolyStrata's and Strata's control servers read both fields per request (terminal/serve/frontend.py), so the
    // gateway writes them and /health reports a per-request switch, exactly as for llama.cpp.
    for engine in [EngineId::Polystrata, EngineId::Strata] {
        let (base, seen, _gw) = setup(Some(engine), true, false).await;
        client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({"reasoning_effort": "none"}))).send().await.unwrap();
        let sent = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{engine:?}: {sent}");
        assert_eq!(sent["reasoning_effort"], json!("none"), "{engine:?}: the second field agrees: {sent}");
        let health: Value = client().get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
        assert_eq!(health["thinking"], json!({"per_request": true, "off_by_default": false}), "{engine:?}: {health}");
    }
}

#[tokio::test]
async fn health_reports_a_per_request_switch_for_llama_cpp() {
    let (base, _seen, _gw) = setup(Some(EngineId::LlamaCpp), true, true).await;
    let health: Value = client().get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["thinking"], json!({"per_request": true, "off_by_default": true}), "{health}");
}
