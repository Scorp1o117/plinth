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
async fn the_api_thinking_default_turns_off_and_on_again_on_a_live_gateway() {
    let (base, seen, gw) = setup(Some(EngineId::LlamaCpp), true, true).await;
    for off in [true, false, true, false] {
        gw.set_api_thinking_off(off);
        let h: Value = client().get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
        assert_eq!(h["thinking"], json!({"per_request": true, "off_by_default": off}), "the live gateway reports the switch: {h}");
        // an unasked request follows the switch both ways, and the gateway keeps answering (API availability)
        let r = client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({}))).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "off={off}");
        let sent = seen.lock().unwrap().last().cloned().unwrap();
        if off {
            assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "off={off}: {sent}");
        } else {
            assert!(sent.get("chat_template_kwargs").is_none(), "off={off}: nothing asked, nothing written: {sent}");
        }
        // an explicit ask for thinking still wins in either position of the switch
        client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({"reasoning_effort": "high"}))).send().await.unwrap();
        let sent = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "off={off}: {sent}");
    }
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
    assert_eq!(sent, chat_body(user(), json!({})), "nothing asked, nothing written, and the rest is the client's own body: {sent}");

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
async fn a_loose_off_effort_does_not_override_an_explicit_ask_for_thinking_on_llama_cpp() {
    for default_off in [false, true] {
        let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, default_off).await;
        for loose in ["none", "off"] {
            for extra in [
                json!({"chat_template_kwargs": {"enable_thinking": true}, "reasoning_effort": loose}),
                json!({"thinking": {"type": "enabled"}, "reasoning_effort": loose}),
            ] {
                let r = client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), extra.clone())).send().await.unwrap();
                assert_eq!(r.status().as_u16(), 200);
                let sent = seen.lock().unwrap().last().cloned().unwrap();
                assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "default_off={default_off} extra={extra}: {sent}");
                assert!(sent.get("reasoning_effort").is_none(), "llama.cpp would disable reasoning on reasoning_effort {loose}: {sent}");
            }
        }
    }
}

#[tokio::test]
async fn the_gateway_default_never_rewrites_an_explicit_reasoning_effort() {
    // With the default on, an unasked word the gateway does not recognize still leaves the client's effort word in place:
    // the default adds the template switch, not a replacement effort. Explicit levels keep their word and ask for thinking.
    let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, true).await;
    for word in ["auto", "mediumish"] {
        let r = client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({"reasoning_effort": word}))).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let sent = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{word}: {sent}");
        assert_eq!(sent["reasoning_effort"], json!(word), "the client's own effort word must not be overwritten: {sent}");
    }
    for level in ["minimal", "low", "medium", "high", "xhigh", "max"] {
        let r = client().post(format!("{base}/v1/chat/completions")).json(&chat_body(user(), json!({"reasoning_effort": level}))).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        let sent = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "{level}: {sent}");
        assert_eq!(sent["reasoning_effort"], json!(level), "the explicit level keeps its word: {sent}");
    }
    // a client's own conflicting fields are not rewritten either: the specific off field is written, the level stays
    let r = client()
        .post(format!("{base}/v1/chat/completions"))
        .json(&chat_body(user(), json!({"chat_template_kwargs": {"enable_thinking": false}, "reasoning_effort": "high", "temperature": 0.3})))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
    assert_eq!(sent["reasoning_effort"], json!("high"), "the client's explicit level is left untouched: {sent}");
    assert_eq!(sent["temperature"], json!(0.3), "the other client fields stay: {sent}");
    // with the default off an unknown effort word is the client's own body, untouched
    let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, false).await;
    let original = chat_body(user(), json!({"reasoning_effort": "auto"}));
    client().post(format!("{base}/v1/chat/completions")).json(&original).send().await.unwrap();
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent, original, "nothing asked by the gateway and nothing added: {sent}");
}

#[tokio::test]
async fn streaming_and_passthrough_paths_keep_their_bodies_and_follow_the_same_rules() {
    // A streamed request goes through the same rewrite: the unasked default, an explicit level and an unknown effort word
    for (default_off, extra, want) in [
        (true, json!({}), Some(false)),
        (true, json!({"reasoning_effort": "high"}), Some(true)),
        (true, json!({"reasoning_effort": "auto"}), Some(false)),
        (false, json!({}), None),
        (false, json!({"reasoning_effort": "high"}), Some(true)),
        (false, json!({"reasoning_effort": "auto"}), None),
    ] {
        let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, default_off).await;
        let mut body = chat_body(user(), extra.clone());
        body["stream"] = json!(true);
        let r = client().post(format!("{base}/v1/chat/completions")).json(&body).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200, "default_off={default_off} extra={extra}");
        let sent = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent["stream"], json!(true), "{sent}");
        match want {
            Some(v) => assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": v}), "default_off={default_off} extra={extra}: {sent}"),
            None => assert!(sent.get("chat_template_kwargs").is_none(), "default_off={default_off} extra={extra}: {sent}"),
        }
        if let Some(effort) = extra.get("reasoning_effort") {
            assert_eq!(sent["reasoning_effort"], *effort, "the client's effort stays: {sent}");
        }
    }
    // Paths that are not chat/messages are never rewritten, even with the default on and conflicting fields
    let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, true).await;
    let original = json!({"model": "m", "prompt": "hi", "stream": true, "reasoning_effort": "none",
        "thinking": {"type": "enabled"}, "chat_template_kwargs": {"enable_thinking": true}, "custom": {"x": 1}});
    let r = client().post(format!("{base}/v1/completions")).json(&original).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent, original, "a passthrough path keeps the client's body: {sent}");
    // An unasked streaming body with the default off stays the client's own (extra fields included)
    let (base, seen, _gw) = setup(Some(EngineId::LlamaCpp), true, false).await;
    let original = json!({"model": "m", "messages": user(), "stream": true, "temperature": 0.4, "custom": {"x": 1}});
    client().post(format!("{base}/v1/chat/completions")).json(&original).send().await.unwrap();
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent, original, "the client's unasked body stays: {sent}");
}

#[tokio::test]
async fn basalt_explicit_fields_are_not_rewritten_when_the_gateway_carries_an_ask() {
    let (base, seen, _gw) = setup(Some(EngineId::Basalt), true, true).await;
    // A thinking object is carried into the template switch Basalt reads, and the client's own reasoning_effort stays
    let r = client()
        .post(format!("{base}/v1/chat/completions"))
        .json(&chat_body(user(), json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"})))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "{sent}");
    assert_eq!(sent["reasoning_effort"], json!("none"), "the client's explicit effort is not replaced: {sent}");
    // Fields Basalt reads itself pass through byte for byte (same JSON), even a client's own conflict
    for extra in [
        json!({"reasoning_effort": "high"}),
        json!({"chat_template_kwargs": {"enable_thinking": true}, "reasoning_effort": "none"}),
        json!({"chat_template_kwargs": {"enable_thinking": false}, "reasoning_effort": "high"}),
    ] {
        let original = chat_body(user(), extra);
        client().post(format!("{base}/v1/chat/completions")).json(&original).send().await.unwrap();
        let sent = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(sent, original, "the client's fields are not rewritten: {sent}");
    }
    // An unasked body stays untouched with the default on as well
    let original = chat_body(user(), json!({"temperature": 0.2}));
    client().post(format!("{base}/v1/chat/completions")).json(&original).send().await.unwrap();
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent, original, "{sent}");
}

#[tokio::test]
async fn an_anthropic_request_that_asks_for_thinking_reaches_basalt_in_the_field_it_reads() {
    let (base, seen, _gw) = setup(Some(EngineId::Basalt), false, true).await;
    let body = json!({"model": "m", "max_tokens": 16, "thinking": {"type": "enabled"},
        "messages": [{"role": "user", "content": "hello"}]});
    let r = client().post(format!("{base}/v1/messages")).json(&body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "the translated body must carry the ask Basalt reads per request: {sent}");
    assert!(sent.get("thinking").is_none(), "{sent}");
    // disabled still says no thinking
    let off = json!({"model": "m", "max_tokens": 16, "thinking": {"type": "disabled"},
        "messages": [{"role": "user", "content": "hello"}]});
    client().post(format!("{base}/v1/messages")).json(&off).send().await.unwrap();
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
    // a request that says nothing keeps the launch level: no field is invented
    let plain = json!({"model": "m", "max_tokens": 16, "messages": [{"role": "user", "content": "hello"}]});
    client().post(format!("{base}/v1/messages")).json(&plain).send().await.unwrap();
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    assert!(sent.get("chat_template_kwargs").is_none(), "an unasked translated request stays launch-only: {sent}");
}

#[tokio::test]
async fn health_reports_a_per_request_switch_for_llama_cpp() {
    let (base, _seen, _gw) = setup(Some(EngineId::LlamaCpp), true, true).await;
    let health: Value = client().get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["thinking"], json!({"per_request": true, "off_by_default": true}), "{health}");
}
