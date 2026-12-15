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
use serde_json::{json, Map, Value};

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

async fn post_chat(base: &str, seen: &Arc<Mutex<Vec<Value>>>, body: &Value) -> Value {
    let r = client().post(format!("{base}/v1/chat/completions")).json(body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "{body}");
    seen.lock().unwrap().last().cloned().unwrap()
}

async fn post_messages(base: &str, seen: &Arc<Mutex<Vec<Value>>>, body: &Value) -> Value {
    let r = client().post(format!("{base}/v1/messages")).json(body).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200, "{body}");
    seen.lock().unwrap().last().cloned().unwrap()
}

fn with_enable_thinking(mut body: Value, value: bool) -> Value {
    let obj = body.as_object_mut().unwrap();
    let kwargs = obj.entry("chat_template_kwargs").or_insert_with(|| json!({}));
    if !kwargs.is_object() {
        *kwargs = json!({});
    }
    kwargs.as_object_mut().unwrap().insert("enable_thinking".into(), json!(value));
    body
}

// ---- Faithful isolated Basalt v0.7.1 thinking-kwargs fixture ---------------------------------------------
// Plinth pins Basalt v0.7.1 in `assets::BASALT_SOURCE_071` (zip SHA-256
// be92ad3ad27c37ac60f55ff30575cd8f00694a1db44682a78d2bdd1d7568a551; `jesdga95/basalt` tag v0.7.1,
// commit 7f065b409ba365db6a44ad12d9b7e2fac203439d). The functions below mirror the exact path an
// OpenAI chat body takes through `serve/frontend.py::openai_to_messages` (v0.7.1 lines 718-744) and
// then `serve/service.py::Service.minimal_off`/`thinking_kwargs` (v0.7.1 lines 1323-1334), for a
// template/dialect without its own `minimal` level. They exist so tests check the final
// `thinking_kwargs` the engine really computes, not only the JSON the gateway hands it.

fn basalt_v071_truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|x| x != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `serve/frontend.py::effort_kwargs` (v0.7.1 lines 109-128): a client's effort word to template kwargs.
fn basalt_v071_effort_kwargs(value: &Value) -> Map<String, Value> {
    let mut out = Map::new();
    match value {
        Value::Null => {}
        Value::Bool(false) => {
            out.insert("enable_thinking".into(), json!(false));
        }
        Value::String(s) if s.is_empty() => {}
        Value::Number(n) if n.as_i64().is_some_and(|i| (1..=100).contains(&i)) => {
            out.insert("reasoning_effort".into(), json!(n.as_i64().unwrap()));
        }
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "disabled" | "false" | "no_think" => {
                out.insert("enable_thinking".into(), json!(false));
            }
            "minimal" => {
                out.insert("reasoning_effort".into(), json!("minimal"));
            }
            "low" => {
                out.insert("reasoning_effort".into(), json!("low"));
            }
            "medium" => {
                out.insert("reasoning_effort".into(), json!("medium"));
            }
            "high" => {
                out.insert("reasoning_effort".into(), json!("high"));
            }
            "xhigh" | "max" | "maximum" => {
                out.insert("reasoning_effort".into(), json!("max"));
            }
            other => panic!("unknown Basalt reasoning_effort {other:?}"),
        },
        other => panic!("unsupported Basalt reasoning_effort {other}"),
    }
    out
}

/// `serve/frontend.py::llama_budget` (v0.7.1 lines 140-152): `reasoning_budget` to template kwargs.
fn basalt_v071_llama_budget(value: Option<&Value>) -> Map<String, Value> {
    let mut out = Map::new();
    let Some(value) = value else { return out };
    if value.is_null() {
        return out;
    }
    let n = match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64)).expect("reasoning_budget must be a whole number"),
        other => panic!("reasoning_budget must be a whole number, not {other}"),
    };
    if n == 0 {
        out.insert("enable_thinking".into(), json!(false));
    } else if n < 0 {
        out.insert("reasoning_effort".into(), json!("max"));
    } else {
        let level = if n <= 2048 { "low" } else if n <= 8192 { "medium" } else { "high" };
        out.insert("reasoning_effort".into(), json!(level));
    }
    out
}

/// The request-side thinking kwargs of `serve/frontend.py::openai_to_messages` (v0.7.1 lines 718-744),
/// which also receives translated Anthropic requests because the gateway sends them to `/v1/chat/completions`.
fn basalt_v071_request_kwargs(body: &Value) -> Map<String, Value> {
    let template_kw = match body.get("chat_template_kwargs") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(other) => panic!("chat_template_kwargs must be an object, not {other}"),
    };
    let empty = Map::new();
    let reasoning = body.get("reasoning").and_then(Value::as_object).unwrap_or(&empty);
    let mut kwargs = basalt_v071_llama_budget(body.get("reasoning_budget"));
    let effort = body.get("reasoning_effort").filter(|v| basalt_v071_truthy(v)).or_else(|| reasoning.get("effort"));
    if let Some(v) = effort {
        kwargs.extend(basalt_v071_effort_kwargs(v));
    }
    if reasoning.get("enabled") == Some(&json!(false)) {
        kwargs.insert("enable_thinking".into(), json!(false));
    }
    if body.get("enable_thinking") == Some(&json!(false)) {
        kwargs.insert("enable_thinking".into(), json!(false));
    }
    if let Some(v) = template_kw.get("reasoning_effort") {
        kwargs.extend(basalt_v071_effort_kwargs(v));
    }
    if template_kw.contains_key("enable_thinking") && !template_kw.contains_key("thinking") && !basalt_v071_truthy(&template_kw["enable_thinking"]) {
        kwargs.insert("enable_thinking".into(), json!(false));
    } else if template_kw.contains_key("thinking") && !basalt_v071_truthy(&template_kw["thinking"]) {
        kwargs.insert("enable_thinking".into(), json!(false));
    }
    if kwargs.get("enable_thinking") == Some(&json!(false)) {
        kwargs = Map::new();
        kwargs.insert("enable_thinking".into(), json!(false));
    }
    if let Some(v) = template_kw.get("preserve_reasoning") {
        match v {
            Value::Null => {}
            Value::Bool(b) => {
                kwargs.insert("preserve_reasoning".into(), json!(b));
            }
            other => panic!("preserve_reasoning must be a boolean, not {other}"),
        }
    }
    kwargs
}

/// The final template kwargs Basalt v0.7.1 computes: the request fields above, `Service.minimal_off`,
/// and `Service.thinking_kwargs` applying the model entry's launch `reasoning-effort` only when the
/// request named neither `reasoning_effort` nor `enable_thinking`.
fn basalt_v071_final_thinking_kwargs(body: &Value, launch_effort: Option<&str>) -> Value {
    let mut kwargs = basalt_v071_request_kwargs(body);
    if kwargs.get("reasoning_effort").and_then(Value::as_str) == Some("minimal") {
        kwargs.remove("reasoning_effort");
        kwargs.insert("enable_thinking".into(), json!(false));
    }
    let named = kwargs.contains_key("reasoning_effort") || kwargs.contains_key("enable_thinking");
    if let Some(level) = launch_effort {
        if !named {
            kwargs.extend(basalt_v071_effort_kwargs(&json!(level)));
        }
    }
    Value::Object(kwargs)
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
async fn an_attached_basalt_on_an_unknown_port_keeps_the_clients_off_switch() {
    // `--backend-port` attaches with engine=None: the gateway does not know the server is Basalt, but it must not
    // assume llama.cpp precedence and remove the client's own off field. Basalt's own frontend lets the off field win.
    let request = chat_body(
        user(),
        json!({"chat_template_kwargs": {"enable_thinking": true}, "reasoning_effort": "none"}),
    );
    let (base, seen, _gw) = setup(None, true, false).await;
    let sent = post_chat(&base, &seen, &request).await;
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "{sent}");
    assert_eq!(sent["reasoning_effort"], json!("none"), "the client's off switch stays on an unknown attached backend: {sent}");
    let final_kwargs = basalt_v071_final_thinking_kwargs(&sent, Some("high"));
    assert_eq!(final_kwargs, json!({"enable_thinking": false}), "Basalt's own precedence turns thinking off: {final_kwargs}");

    // Known Basalt attached with its engine id keeps the same request byte for byte (LaunchOnly).
    let (base, seen, _gw) = setup(Some(EngineId::Basalt), true, false).await;
    let sent = post_chat(&base, &seen, &request).await;
    assert_eq!(sent, request, "known Basalt leaves the conflict to the engine: {sent}");
    let final_kwargs = basalt_v071_final_thinking_kwargs(&sent, Some("high"));
    assert_eq!(final_kwargs, json!({"enable_thinking": false}), "Basalt's own precedence turns thinking off: {final_kwargs}");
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
async fn basalt_v071_fixture_reproduces_launch_none_overriding_explicit_enable() {
    // Settings switch on => Basalt's launch config carries reasoning-effort: "none".
    let (base, seen, _gw) = setup(Some(EngineId::Basalt), true, true).await;
    let original = chat_body(user(), json!({"thinking": {"type": "enabled"}}));
    let r = client().post(format!("{base}/v1/chat/completions")).json(&original).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let sent = seen.lock().unwrap().last().cloned().unwrap();
    let final_kwargs = basalt_v071_final_thinking_kwargs(&sent, Some("none"));
    assert_eq!(final_kwargs, json!({"enable_thinking": false}), "Basalt v0.7.1's official parse still turns reasoning off under launch none: sent={sent}");
    // Writing chat_template_kwargs.enable_thinking=true cannot change that: v0.7.1's openai_to_messages only
    // reads that key when it is false. The gateway must not write an on-field the pinned engine cannot read.
    assert_eq!(sent, original, "the gateway must not claim to carry an on-ask Basalt v0.7.1 cannot read: {sent}");
}

#[tokio::test]
async fn basalt_v071_only_an_explicit_off_ask_is_carried_and_client_fields_stay() {
    let (base, seen, _gw) = setup(Some(EngineId::Basalt), true, true).await;
    // An explicit off ask spelled as a thinking object is carried into the switch Basalt reads; the client's own
    // effort level stays as written and still wins the off precedence inside the engine.
    let sent = post_chat(&base, &seen, &chat_body(user(), json!({"thinking": {"type": "disabled"}, "reasoning_effort": "high"}))).await;
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
    assert_eq!(sent["reasoning_effort"], json!("high"), "the client's explicit effort is not replaced: {sent}");
    assert_eq!(basalt_v071_final_thinking_kwargs(&sent, Some("none")), json!({"enable_thinking": false}), "the engine's off field wins: {sent}");
    // An on ask next to an explicit off effort is left as written: no enable_thinking true the engine ignores and
    // no reasoning strength the client never named.
    let original = chat_body(user(), json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"}));
    let sent = post_chat(&base, &seen, &original).await;
    assert_eq!(sent, original, "the client's explicit conflict is not rewritten and no strength is invented: {sent}");
    let final_kwargs = basalt_v071_final_thinking_kwargs(&sent, Some("none"));
    assert_eq!(final_kwargs, json!({"enable_thinking": false}), "Basalt keeps the off effort's precedence: {sent}");
    // Fields Basalt reads itself pass through byte for byte (same JSON), even a client's own conflict.
    for extra in [
        json!({"reasoning_effort": "high"}),
        json!({"chat_template_kwargs": {"enable_thinking": true}, "reasoning_effort": "none"}),
        json!({"chat_template_kwargs": {"enable_thinking": false}, "reasoning_effort": "high"}),
    ] {
        let original = chat_body(user(), extra);
        let sent = post_chat(&base, &seen, &original).await;
        assert_eq!(sent, original, "the client's fields are not rewritten: {sent}");
    }
    // An unasked body stays untouched with the default on as well.
    let original = chat_body(user(), json!({"temperature": 0.2}));
    let sent = post_chat(&base, &seen, &original).await;
    assert_eq!(sent, original, "{sent}");
}

#[tokio::test]
async fn basalt_v071_final_thinking_kwargs_follow_the_engine_fields() {
    // (extra fields, whether the gateway writes the off template switch, expected final thinking_kwargs)
    let cases = [
        (json!({}), false, json!({})),
        (json!({"reasoning_effort": "high"}), false, json!({"reasoning_effort": "high"})),
        (json!({"reasoning_effort": "none"}), false, json!({"enable_thinking": false})),
        (json!({"thinking": {"type": "enabled"}}), false, json!({})),
        (json!({"thinking": {"type": "disabled"}}), true, json!({"enable_thinking": false})),
        (json!({"enable_thinking": true}), false, json!({})),
        (json!({"enable_thinking": false}), true, json!({"enable_thinking": false})),
        (json!({"chat_template_kwargs": {"enable_thinking": true}}), false, json!({})),
        (json!({"chat_template_kwargs": {"enable_thinking": false}}), false, json!({"enable_thinking": false})),
        (json!({"thinking": {"type": "disabled"}, "reasoning_effort": "high"}), true, json!({"enable_thinking": false})),
        (json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"}), false, json!({"enable_thinking": false})),
    ];
    // Settings switch off: the launch config writes no reasoning-effort, so the pack's template decides unless the
    // request names a field Basalt reads. The gateway adds nothing for an on ask and carries only the explicit off ask.
    let (base, seen, _gw) = setup(Some(EngineId::Basalt), true, false).await;
    for (extra, writes_off, final_kwargs) in &cases {
        let original = chat_body(user(), extra.clone());
        let sent = post_chat(&base, &seen, &original).await;
        let expected_sent = if *writes_off { with_enable_thinking(original.clone(), false) } else { original.clone() };
        assert_eq!(sent, expected_sent, "default off extra={extra}: the gateway's body is exact");
        assert!(sent.get("reasoning_budget").is_none(), "default off extra={extra}: no strength is invented: {sent}");
        assert_eq!(basalt_v071_final_thinking_kwargs(&sent, None), *final_kwargs, "default off extra={extra}: sent={sent}");
    }
    // Settings switch on: the start's model entry has reasoning-effort: "none". A client's own reasoning_effort
    // still takes precedence (native effort wins); an on ask without an effort cannot override that launch level on
    // Basalt v0.7.1 because its serve ignores enable_thinking: true and has no neutral on switch.
    let (base, seen, _gw) = setup(Some(EngineId::Basalt), true, true).await;
    let on_cases = [
        (json!({}), false, json!({"enable_thinking": false})),
        (json!({"reasoning_effort": "high"}), false, json!({"reasoning_effort": "high"})),
        (json!({"reasoning_effort": "none"}), false, json!({"enable_thinking": false})),
        (json!({"thinking": {"type": "enabled"}}), false, json!({"enable_thinking": false})),
        (json!({"thinking": {"type": "disabled"}}), true, json!({"enable_thinking": false})),
        (json!({"enable_thinking": true}), false, json!({"enable_thinking": false})),
        (json!({"enable_thinking": false}), true, json!({"enable_thinking": false})),
        (json!({"chat_template_kwargs": {"enable_thinking": true}}), false, json!({"enable_thinking": false})),
        (json!({"chat_template_kwargs": {"enable_thinking": false}}), false, json!({"enable_thinking": false})),
        (json!({"thinking": {"type": "disabled"}, "reasoning_effort": "high"}), true, json!({"enable_thinking": false})),
        (json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"}), false, json!({"enable_thinking": false})),
    ];
    for (extra, writes_off, final_kwargs) in &on_cases {
        let original = chat_body(user(), extra.clone());
        let sent = post_chat(&base, &seen, &original).await;
        let expected_sent = if *writes_off { with_enable_thinking(original.clone(), false) } else { original.clone() };
        assert_eq!(sent, expected_sent, "default on extra={extra}: the gateway's body is exact");
        assert!(sent.get("reasoning_budget").is_none(), "default on extra={extra}: no strength is invented: {sent}");
        assert_eq!(basalt_v071_final_thinking_kwargs(&sent, Some("none")), *final_kwargs, "default on extra={extra}: sent={sent}");
    }
}

#[tokio::test]
async fn anthropic_translation_to_basalt_v071_only_carries_off_without_inventing_strength() {
    for (default_off, launch_effort, enabled_final) in [
        (false, None, json!({})),
        (true, Some("none"), json!({"enable_thinking": false})),
    ] {
        let (base, seen, _gw) = setup(Some(EngineId::Basalt), false, default_off).await;
        // disabled: the translation drops the thinking object, so the gateway carries the off switch Basalt reads
        let off = json!({"model": "m", "max_tokens": 16, "thinking": {"type": "disabled"},
            "messages": [{"role": "user", "content": "hello"}]});
        let sent = post_messages(&base, &seen, &off).await;
        assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
        assert!(sent.get("thinking").is_none(), "{sent}");
        assert_eq!(basalt_v071_final_thinking_kwargs(&sent, launch_effort), json!({"enable_thinking": false}), "{sent}");
        // enabled: Basalt v0.7.1 has no neutral on switch and the translation drops the Anthropic thinking object (and
        // any budget_tokens), so the gateway invents neither a template true Basalt ignores nor a reasoning strength.
        let on = json!({"model": "m", "max_tokens": 16, "thinking": {"type": "enabled"},
            "messages": [{"role": "user", "content": "hello"}]});
        let sent = post_messages(&base, &seen, &on).await;
        assert!(sent.get("chat_template_kwargs").is_none(), "no ineffective true is written: {sent}");
        assert!(sent.get("reasoning_effort").is_none() && sent.get("reasoning_budget").is_none(), "no strength is invented: {sent}");
        assert!(sent.get("thinking").is_none(), "{sent}");
        assert_eq!(basalt_v071_final_thinking_kwargs(&sent, launch_effort), enabled_final, "default_off={default_off}: {sent}");
        // an unasked translated request keeps the launch level and invents nothing either
        let plain = json!({"model": "m", "max_tokens": 16, "messages": [{"role": "user", "content": "hello"}]});
        let sent = post_messages(&base, &seen, &plain).await;
        assert!(sent.get("chat_template_kwargs").is_none() && sent.get("reasoning_effort").is_none() && sent.get("reasoning_budget").is_none(), "{sent}");
        let plain_final = if default_off { json!({"enable_thinking": false}) } else { json!({}) };
        assert_eq!(basalt_v071_final_thinking_kwargs(&sent, launch_effort), plain_final, "default_off={default_off}: {sent}");
    }
}

#[tokio::test]
async fn an_unknown_openai_compatible_backend_uses_the_template_switch() {
    // No EngineId (`plinth gateway --backend-port`): the typed field is the common denominator. The server may be
    // Basalt, so the client's own reasoning_effort is kept rather than rewritten with llama.cpp's precedence.
    let (base, seen, _gw) = setup(None, true, true).await;
    let sent = post_chat(&base, &seen, &chat_body(user(), json!({}))).await;
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": false}), "{sent}");
    let sent = post_chat(&base, &seen, &chat_body(user(), json!({"reasoning_effort": "high"}))).await;
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "{sent}");
    assert_eq!(sent["reasoning_effort"], json!("high"), "{sent}");
    let sent = post_chat(&base, &seen, &chat_body(user(), json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"}))).await;
    assert_eq!(sent["chat_template_kwargs"], json!({"enable_thinking": true}), "{sent}");
    assert_eq!(sent["reasoning_effort"], json!("none"), "the client's own off word is kept for a server that may give it precedence: {sent}");
    // with the default off an unasked body stays the client's own
    let (base, seen, _gw) = setup(None, true, false).await;
    let original = chat_body(user(), json!({"temperature": 0.4}));
    let sent = post_chat(&base, &seen, &original).await;
    assert_eq!(sent, original, "{sent}");
}

#[tokio::test]
async fn health_reports_a_per_request_switch_for_llama_cpp() {
    let (base, _seen, _gw) = setup(Some(EngineId::LlamaCpp), true, true).await;
    let health: Value = client().get(format!("{base}/health")).send().await.unwrap().json().await.unwrap();
    assert_eq!(health["thinking"], json!({"per_request": true, "off_by_default": true}), "{health}");
}
