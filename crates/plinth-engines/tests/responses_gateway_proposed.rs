//! Acceptance contract for `POST /v1/responses` (#359), active after the gateway fix.
//!
//! The contract is native gateway pass-through (like `/v1/chat/completions`): authenticate and route
//! the request to the selected instance/alias, preserve the Responses JSON or SSE body, status and
//! query, never forward client credentials, cancel the upstream stream on disconnect, and keep
//! alias/access-control/size semantics consistent with the existing inference routes.

mod responses_fixture;

use std::sync::Arc;
use std::time::Duration;

use plinth_engines::gateway::{ActiveBackend, Gateway, GatewayConfig, SecurityConfig};
use plinth_engines::instances::{
    EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams, ModelRef as InstanceModelRef,
};
use plinth_engines::library::Library;
use plinth_engines::port::PortRegistry;
use plinth_engines::types::EngineId;
use responses_fixture::{wait_until, Fixture, FixtureConfig, StreamMode};
use serde_json::{json, Value};

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

async fn start_gateway(security: SecurityConfig, fixture: &Fixture) -> Gateway {
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security,
        ..Default::default()
    })
    .await
    .expect("gateway binds loopback");
    gw.set_backend(Some(ActiveBackend {
        port: fixture.port,
        alias: fixture.alias.clone(),
        native_messages: false,
        engine: Some(EngineId::LlamaCpp),
    }));
    gw
}

fn base_of(gw: &Gateway) -> String {
    format!("http://{}", gw.addr())
}

fn stopped_registry() -> (tempfile::TempDir, InstanceRegistry) {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    let model_file = lib
        .root()
        .join("models")
        .join("owner")
        .join("repo")
        .join("rev")
        .join("model.gguf");
    std::fs::create_dir_all(model_file.parent().unwrap()).unwrap();
    std::fs::write(&model_file, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    for (alias, model_alias) in [("alpha", Some("alpha-model")), ("beta", None)] {
        let definition = Instance::new(
            alias,
            model_alias.map(str::to_string),
            EngineRef::no_build_selected(EngineId::LlamaCpp),
            InstanceModelRef {
                sha256: None,
                library_id: "owner/repo/rev/model.gguf".into(),
                name: "model.gguf".into(),
                size_bytes: 4,
                shards: 1,
            },
            LaunchParams::default(),
        );
        store.put(&definition).expect("offline definition is valid");
    }
    let reg = InstanceRegistry::new(store, Arc::new(PortRegistry::new()));
    (dir, reg)
}

#[tokio::test(flavor = "multi_thread")]
async fn proposed_non_streaming_response_alias_and_passthrough() {
    let fixture = Fixture::start(FixtureConfig::immediate("plinth-alias")).await;
    let gw = start_gateway(SecurityConfig::default(), &fixture).await;
    let base = base_of(&gw);
    let c = client();
    let body = json!({
        "model": "plinth-alias",
        "input": [{"role": "user", "content": [{"type": "input_text", "text": "ping"}]}],
        "stream": false,
        "max_output_tokens": 32
    });

    let resp = c
        .post(format!("{base}/v1/responses?trace=1"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(content_type.starts_with("application/json"), "{content_type}");
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["object"], "response", "{v}");
    assert_eq!(v["model"], "plinth-alias", "{v}");
    assert_eq!(v["output"][0]["type"], "message", "{v}");
    assert_eq!(v["output"][0]["content"][0]["text"], "fixture:pong", "{v}");

    assert_eq!(fixture.hits(), 1);
    let recorded = fixture.requests();
    assert_eq!(recorded[0].method, "POST");
    assert_eq!(recorded[0].path, "/v1/responses?trace=1");
    assert_eq!(recorded[0].body, body, "request body must pass through unchanged");
    assert!(!recorded[0].has_authorization);
    assert!(!recorded[0].has_x_api_key);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proposed_streaming_passthrough_without_buffering() {
    let fixture = Fixture::start(FixtureConfig {
        alias: "stream-alias".into(),
        responses_stream: StreamMode::Gated,
        chat_stream: StreamMode::Immediate,
    })
    .await;
    let gw = start_gateway(SecurityConfig::default(), &fixture).await;
    let base = base_of(&gw);
    let c = client();

    let mut resp = c
        .post(format!("{base}/v1/responses"))
        .json(&json!({"model": "stream-alias", "input": "hello", "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(content_type.starts_with("text/event-stream"), "{content_type}");

    let first = tokio::time::timeout(Duration::from_secs(3), async {
        let mut acc = Vec::new();
        while !String::from_utf8_lossy(&acc).contains("response.created") {
            let chunk = resp
                .chunk()
                .await
                .unwrap()
                .expect("stream ended before response.created");
            acc.extend_from_slice(&chunk);
        }
        acc
    })
    .await
    .expect("first SSE event must arrive before the fixture is released");
    let first_text = String::from_utf8_lossy(&first).to_string();
    assert!(first_text.contains("event: response.created"), "{first_text}");
    assert!(!first_text.contains("response.completed"), "stream was buffered: {first_text}");

    fixture.release_gate();
    let rest = tokio::time::timeout(Duration::from_secs(3), async {
        let mut acc = Vec::new();
        while let Some(chunk) = resp.chunk().await.unwrap() {
            acc.extend_from_slice(&chunk);
        }
        acc
    })
    .await
    .expect("remaining SSE events arrive after the gate opens");
    let rest_text = String::from_utf8_lossy(&rest).to_string();
    let full = format!("{first_text}{rest_text}");
    for needle in [
        "event: response.output_text.delta",
        "event: response.output_text.done",
        "event: response.completed",
        "fixture:streamed",
    ] {
        assert!(full.contains(needle), "missing {needle} in {full}");
    }
    let created = full.find("response.created").unwrap();
    let delta = full.find("response.output_text.delta").unwrap();
    let done = full.find("response.output_text.done").unwrap();
    let completed = full.find("response.completed").unwrap();
    assert!(created < delta && delta < done && done < completed, "{full}");
    assert!(!full.contains("[DONE]"), "Responses SSE must not add chat [DONE]: {full}");
    assert_eq!(fixture.hits(), 1);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proposed_tool_call_round_trip_preserves_responses_grammar() {
    let fixture = Fixture::start(FixtureConfig::immediate("tool-alias")).await;
    let gw = start_gateway(SecurityConfig::default(), &fixture).await;
    let base = base_of(&gw);
    let c = client();
    let tools = json!([{
        "type": "function",
        "name": "lookup",
        "description": "offline lookup",
        "parameters": {"type": "object", "properties": {"q": {"type": "string"}}, "required": ["q"]}
    }]);

    let first_body = json!({
        "model": "tool-alias",
        "input": [{"role": "user", "content": [{"type": "input_text", "text": "lookup"}]}],
        "tools": tools,
        "stream": false
    });
    let first = c
        .post(format!("{base}/v1/responses"))
        .json(&first_body)
        .send()
        .await
        .unwrap();
    assert_eq!(first.status().as_u16(), 200);
    let first_json: Value = first.json().await.unwrap();
    assert_eq!(first_json["output"][0]["type"], "function_call", "{first_json}");
    assert_eq!(first_json["output"][0]["call_id"], "call_fixture_1", "{first_json}");
    assert_eq!(first_json["output"][0]["name"], "lookup", "{first_json}");
    let args: Value = serde_json::from_str(
        first_json["output"][0]["arguments"].as_str().unwrap_or(""),
    )
    .unwrap();
    assert_eq!(args, json!({"q": "roundtrip"}), "{first_json}");

    let second_body = json!({
        "model": "tool-alias",
        "previous_response_id": "resp_fixture_tool",
        "input": [{"type": "function_call_output", "call_id": "call_fixture_1", "output": "42"}],
        "tools": tools,
        "stream": false
    });
    let second = c
        .post(format!("{base}/v1/responses"))
        .json(&second_body)
        .send()
        .await
        .unwrap();
    assert_eq!(second.status().as_u16(), 200);
    let second_json: Value = second.json().await.unwrap();
    assert_eq!(
        second_json["output"][0]["content"][0]["text"],
        "fixture:tool-result:42",
        "{second_json}"
    );

    assert_eq!(fixture.hits(), 2);
    let recorded = fixture.requests();
    assert_eq!(recorded[0].body, first_body);
    assert_eq!(recorded[1].body, second_body);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proposed_disconnect_cancels_upstream_responses_stream() {
    let fixture = Fixture::start(FixtureConfig {
        alias: "cancel-alias".into(),
        responses_stream: StreamMode::Hold,
        chat_stream: StreamMode::Immediate,
    })
    .await;
    let gw = start_gateway(SecurityConfig::default(), &fixture).await;
    let base = base_of(&gw);
    let c = client();

    let mut resp = c
        .post(format!("{base}/v1/responses"))
        .json(&json!({"model": "cancel-alias", "input": "hold", "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let first = tokio::time::timeout(Duration::from_secs(3), async {
        let mut acc = Vec::new();
        while acc.is_empty() {
            match resp.chunk().await {
                Ok(Some(chunk)) => acc.extend_from_slice(&chunk),
                Ok(None) => break,
                Err(e) => panic!("chunk error: {e}"),
            }
        }
        acc
    })
    .await
    .expect("first Responses SSE event arrives");
    assert!(String::from_utf8_lossy(&first).contains("response.created"));
    drop(resp);

    wait_until(
        || fixture.responses_stream_dropped(),
        Duration::from_secs(5),
        "fixture observes upstream Responses stream cancellation",
    )
    .await;
    wait_until(
        || gw.activity().in_flight == 0,
        Duration::from_secs(5),
        "gateway in-flight count returns to zero after disconnect",
    )
    .await;
    assert_eq!(fixture.hits(), 1);
    let health = c.get(format!("{base}/health")).send().await.unwrap();
    assert_eq!(health.status().as_u16(), 200);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proposed_access_control_matrix_and_credential_boundary() {
    const KEY: &str = "offline-proposed-access-key-0001";
    const MANAGEMENT_KEY: &str = "offline-proposed-management-key-0002";
    let c = client();

    // Default loopback mode: Host and Origin rules still run before routing and credentials never leave.
    let loopback_fixture = Fixture::start(FixtureConfig::immediate("acl-loop")).await;
    let loopback_gw = start_gateway(SecurityConfig::default(), &loopback_fixture).await;
    let loopback_base = base_of(&loopback_gw);
    let loop_body = json!({"model": "acl-loop", "input": "ping"});
    let foreign_host = c
        .post(format!("{loopback_base}/v1/responses"))
        .header("Host", "evil.invalid")
        .json(&loop_body)
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_host.status().as_u16(), 403);
    let v: Value = foreign_host.json().await.unwrap();
    assert_eq!(v["error"]["code"], "local_only", "{v}");
    let foreign_origin = c
        .post(format!("{loopback_base}/v1/responses"))
        .header("Origin", "http://evil.invalid")
        .json(&loop_body)
        .send()
        .await
        .unwrap();
    assert_eq!(foreign_origin.status().as_u16(), 403);
    let v: Value = foreign_origin.json().await.unwrap();
    assert_eq!(v["error"]["code"], "origin_not_allowed", "{v}");
    assert_eq!(loopback_fixture.hits(), 0);
    let local_origin = c
        .post(format!("{loopback_base}/v1/responses"))
        .header("Origin", "http://localhost:3000")
        .json(&loop_body)
        .send()
        .await
        .unwrap();
    assert_eq!(local_origin.status().as_u16(), 200);
    assert_eq!(loopback_fixture.hits(), 1);
    loopback_gw.shutdown().await;

    let mut security = SecurityConfig::remote_with_key(KEY);
    security.management_key = Some(MANAGEMENT_KEY.into());
    security.auth_failures_per_minute = 100;
    let fixture = Fixture::start(FixtureConfig::immediate("acl-alias")).await;
    let gw = start_gateway(security, &fixture).await;
    let base = base_of(&gw);
    let body = json!({"model": "acl-alias", "input": "ping", "stream": false});

    for (label, req) in [
        (
            "missing key",
            c.post(format!("{base}/v1/responses")).json(&body),
        ),
        (
            "wrong key",
            c.post(format!("{base}/v1/responses"))
                .bearer_auth("wrong-offline-key")
                .json(&body),
        ),
        (
            "management key on inference route",
            c.post(format!("{base}/v1/responses"))
                .bearer_auth(MANAGEMENT_KEY)
                .json(&body),
        ),
    ] {
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 401, "{label}");
        assert!(resp.headers().contains_key("www-authenticate"), "{label}");
        let v: Value = resp.json().await.unwrap();
        assert_eq!(v["error"]["code"], "key_required", "{label}: {v}");
    }
    assert_eq!(fixture.hits(), 0);

    let bad_origin = c
        .post(format!("{base}/v1/responses"))
        .bearer_auth(KEY)
        .header("Origin", "http://evil.invalid")
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status().as_u16(), 403);
    let v: Value = bad_origin.json().await.unwrap();
    assert_eq!(v["error"]["code"], "origin_not_allowed", "{v}");
    assert_eq!(fixture.hits(), 0);

    let bearer = c
        .post(format!("{base}/v1/responses"))
        .bearer_auth(KEY)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(bearer.status().as_u16(), 200);
    let v: Value = bearer.json().await.unwrap();
    assert_eq!(v["output"][0]["content"][0]["text"], "fixture:pong", "{v}");

    let x_api_key = c
        .post(format!("{base}/v1/responses"))
        .header("x-api-key", KEY)
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(x_api_key.status().as_u16(), 200);

    assert_eq!(fixture.hits(), 2);
    let recorded = fixture.requests();
    assert!(!recorded[0].has_authorization, "gateway must not forward Authorization");
    assert!(!recorded[0].has_x_api_key, "gateway must not forward x-api-key");
    assert!(!recorded[1].has_authorization);
    assert!(!recorded[1].has_x_api_key);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proposed_registry_aliases_and_path_routing_recognize_responses() {
    let (_dir, reg) = stopped_registry();
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    gw.set_registry(Some(reg));
    let base = base_of(&gw);
    let c = client();

    // A known stopped alias (by alias, model_alias, or /i/<alias>/) is recognized and resolves to
    // the instance state answer; unknown ids retain the existing distinct 404 codes.
    for (path, body) in [
        ("/v1/responses", json!({"model": "alpha", "input": "ping"})),
        (
            "/v1/responses",
            json!({"model": "alpha-model", "input": "ping"}),
        ),
        (
            "/i/alpha/v1/responses",
            json!({"model": "ignored", "input": "ping"}),
        ),
    ] {
        let resp = c
            .post(format!("{base}{path}"))
            .json(&body)
            .send()
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let v: Value = resp.json().await.unwrap();
        assert_eq!(status, 503, "{path}: {v}");
        assert_eq!(v["error"]["code"], "instance_not_running", "{path}: {v}");
        assert_eq!(v["error"]["params"]["alias"], "alpha", "{path}: {v}");
    }

    let unknown_model = c
        .post(format!("{base}/v1/responses"))
        .json(&json!({"model": "missing", "input": "ping"}))
        .send()
        .await
        .unwrap();
    let status = unknown_model.status().as_u16();
    let v: Value = unknown_model.json().await.unwrap();
    assert_eq!(status, 404, "{v}");
    assert_eq!(v["error"]["code"], "model_not_found", "{v}");

    let unknown_alias = c
        .post(format!("{base}/i/missing/v1/responses"))
        .json(&json!({"model": "alpha", "input": "ping"}))
        .send()
        .await
        .unwrap();
    let status = unknown_alias.status().as_u16();
    let v: Value = unknown_alias.json().await.unwrap();
    assert_eq!(status, 404, "{v}");
    assert_eq!(v["error"]["code"], "instance_unknown", "{v}");
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proposed_unsupported_upstream_error_is_passed_through_without_fallback() {
    let fixture = Fixture::start(FixtureConfig::immediate("err-alias")).await;
    let gw = start_gateway(SecurityConfig::default(), &fixture).await;
    let base = base_of(&gw);
    let c = client();
    let error_body = r#"{"error":{"message":"upstream does not implement /v1/responses","type":"invalid_request_error","code":"responses_not_supported","params":{"endpoint":"/v1/responses"}}}"#;
    fixture.set_responses_error(501, error_body);
    let body = json!({"model": "err-alias", "input": "hello", "stream": false});

    let resp = c
        .post(format!("{base}/v1/responses?trace=err"))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 501);
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    assert!(content_type.starts_with("application/json"), "{content_type}");
    let text = resp.text().await.unwrap();
    assert_eq!(text, error_body, "upstream error must pass through unchanged");
    assert!(!text.contains("route_not_found"), "{text}");

    let recorded = fixture.requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].method, "POST");
    assert_eq!(recorded[0].path, "/v1/responses?trace=err");
    assert_eq!(recorded[0].body, body);
    assert!(!recorded[0].has_authorization);
    assert!(!recorded[0].has_x_api_key);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn proposed_body_limit_and_unknown_routes_are_rejected_before_upstream() {
    let fixture = Fixture::start(FixtureConfig::immediate("limit-alias")).await;
    let security = SecurityConfig {
        max_body_bytes: 256,
        ..Default::default()
    };
    let gw = start_gateway(security, &fixture).await;
    let base = base_of(&gw);
    let c = client();

    let big = json!({
        "model": "limit-alias",
        "input": "a".repeat(1024),
        "stream": false
    });
    let resp = c
        .post(format!("{base}/v1/responses"))
        .json(&big)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 413);
    let v: Value = resp.json().await.unwrap();
    assert_eq!(v["error"]["code"], "request_too_large", "{v}");
    assert_eq!(fixture.hits(), 0);

    // Unknown methods/paths stay route_not_found; the implemented POST route does not widen to them.
    for (method, path) in [
        ("GET", "/v1/responses"),
        ("POST", "/v1/responses/extra"),
        ("POST", "/v1/responsesx"),
    ] {
        let req = if method == "GET" {
            c.get(format!("{base}{path}"))
        } else {
            c.post(format!("{base}{path}")).json(&json!({"model": "limit-alias", "input": "ping"}))
        };
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status().as_u16(), 404, "{method} {path}");
        let v: Value = resp.json().await.unwrap();
        assert_eq!(v["error"]["code"], "route_not_found", "{method} {path}: {v}");
        assert_eq!(v["error"]["params"]["method"], method, "{v}");
        assert_eq!(v["error"]["params"]["path"], path, "{v}");
    }
    assert_eq!(fixture.hits(), 0);

    // The same gateway still serves a small Responses request; the limit is the existing body gate.
    let ok = c
        .post(format!("{base}/v1/responses"))
        .json(&json!({"model": "limit-alias", "input": "ok"}))
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status().as_u16(), 200);
    assert_eq!(fixture.hits(), 1);
    gw.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_chat_and_messages_routes_still_serve_with_responses_enabled() {
    let fixture = Fixture::start(FixtureConfig::immediate("regression-alias")).await;
    let gw = start_gateway(SecurityConfig::default(), &fixture).await;
    let base = base_of(&gw);
    let c = client();

    let chat = c
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({
            "model": "regression-alias",
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status().as_u16(), 200);
    let v: Value = chat.json().await.unwrap();
    assert_eq!(v["choices"][0]["message"]["content"], "fixture:chat-pong", "{v}");

    let messages = c
        .post(format!("{base}/v1/messages"))
        .json(&json!({
            "model": "regression-alias",
            "max_tokens": 8,
            "messages": [{"role": "user", "content": "hello"}]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(messages.status().as_u16(), 200);
    let v: Value = messages.json().await.unwrap();
    assert_eq!(v["type"], "message", "{v}");
    assert_eq!(v["content"][0]["type"], "text", "{v}");
    assert!(v["content"][0]["text"].as_str().unwrap_or("").contains("fixture:chat-pong"), "{v}");

    let responses = c
        .post(format!("{base}/v1/responses"))
        .json(&json!({"model": "regression-alias", "input": "hello"}))
        .send()
        .await
        .unwrap();
    assert_eq!(responses.status().as_u16(), 200);
    let v: Value = responses.json().await.unwrap();
    assert_eq!(v["object"], "response", "{v}");
    assert_eq!(v["output"][0]["content"][0]["text"], "fixture:pong", "{v}");

    let recorded = fixture.requests();
    assert_eq!(recorded.len(), 3, "{recorded:?}");
    assert_eq!(recorded[0].path, "/v1/chat/completions");
    assert_eq!(recorded[1].path, "/v1/chat/completions");
    assert_eq!(recorded[2].path, "/v1/responses");
    gw.shutdown().await;
}
