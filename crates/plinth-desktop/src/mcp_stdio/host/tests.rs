use super::*;
use serde_json::json;

const SECRET: &str = "PRIVATE_MCP_CANARY";
const ALLOWED: &str = "团队/Demo Model v2 (Q4)@dev:latest";

fn snapshot() -> Value {
    json!({
        "object": "list",
        "token": SECRET,
        "data": [
            {
                "id": ALLOWED,
                "loaded": true,
                "instance": SECRET,
                "architecture": { "input_modalities": ["IMAGE", "text", "image"], "extra": SECRET }
            },
            { "id": "private-row", "architecture": { "input_modalities": ["text"] } },
            { "id": "sk-PRIVATE_MCP_CANARY", "architecture": { "input_modalities": ["audio"] } },
        ]
    })
}

fn configure(host: &mut ConfirmedModelTools, snapshot: Value, ids: &[&str]) -> Generation {
    let generation = host.begin_configuration("A", "local").expect("valid configuration");
    let approval = host.accept_snapshot(&generation, snapshot).expect("one snapshot handoff");
    let public_ids = ids.iter().map(|id| id.to_string()).collect();
    assert!(host.approve_snapshot(&approval, &generation, "local", true, public_ids));
    generation
}

fn call(id: Value, extra: Value) -> Value {
    let mut params = json!({ "name": TOOL_NAME });
    if let Value::Object(extra) = extra {
        for (key, value) in extra {
            params[key] = value;
        }
    }
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params })
}

fn pending(result: PrepareResult) -> CallTicket {
    match result {
        PrepareResult::Pending(ticket) => ticket,
        PrepareResult::Response(response) => panic!("expected pending ticket, got {response}"),
    }
}

fn response(result: PrepareResult) -> Value {
    match result {
        PrepareResult::Response(response) => response,
        PrepareResult::Pending(_) => panic!("expected response"),
    }
}

#[test]
fn unauthorized_and_invalid_shapes_never_publish_the_tool() {
    let mut host = ConfirmedModelTools::new();
    let list = json!({ "jsonrpc": "2.0", "id": 0, "method": "tools/list" });
    assert_eq!(host.handle(&list)["result"]["tools"], json!([]));
    let forged = call(json!("f1"), json!({ "arguments": {}, "_meta": { "authorized": true, "publicIds": [SECRET] } }));
    assert_eq!(host.handle(&forged)["error"]["message"], "Model discovery not authorized");
    assert_eq!(response(host.prepare_call(&forged))["error"]["code"], -32001);
    for (request, code) in [
        (json!({ "jsonrpc": "1.0", "id": "b1", "method": "tools/call" }), -32600),
        (json!({ "jsonrpc": "2.0", "id": { "secret": SECRET }, "method": "tools/call" }), -32600),
        (call(json!("b2"), json!({ "arguments": { "extra": SECRET } })), -32602),
        (call(json!("b3"), json!({ "arguments": null })), -32602),
        (call(json!("b4"), json!({ "arguments": [] })), -32602),
        (call(json!("b5"), json!({ "name": "plinth_other" })), -32602),
        (call(json!("b6"), json!({ "snapshot": snapshot() })), -32602),
        (json!({ "jsonrpc": "2.0", "id": "b7", "method": "tools/call", "params": null }), -32602),
        (json!({ "jsonrpc": "2.0", "id": "b8", "method": "tools/call", "params": { "name": TOOL_NAME, "args": {} } }), -32602),
    ] {
        let result = host.handle(&request);
        assert_eq!(result["error"]["code"], code, "{request}");
        assert!(!result.to_string().contains(SECRET));
    }
    let generation = host.begin_configuration("A", "local").unwrap();
    let approval = host.accept_snapshot(&generation, snapshot()).unwrap();
    assert!(!host.approve_snapshot(&approval, &generation, "cloud", true, HashSet::new()));
    assert_eq!(host.handle(&list)["result"]["tools"], json!([]));
}

#[test]
fn projection_keeps_only_safe_exact_ids_and_reported_modalities() {
    let snapshot = snapshot();
    let ids = candidate_public_ids(&snapshot);
    assert_eq!(ids, vec![ALLOWED.to_string(), "private-row".to_string()]);
    let public_ids: HashSet<String> = ids.into_iter().collect();
    let projected = projection(&snapshot, &public_ids);
    assert_eq!(projected.models, vec![
        ModelRow { id: ALLOWED.to_string(), input_modalities: Some(vec!["text".into(), "image".into()]) },
        ModelRow { id: "private-row".to_string(), input_modalities: Some(vec!["text".into()]) },
    ]);
    let text = projected.value["content"][0]["text"].as_str().unwrap();
    assert_eq!(serde_json::from_str::<Value>(text).unwrap(), projected.value["structuredContent"]);
    assert!(!projected.value.to_string().contains(SECRET));

    let duplicate = json!({ "object": "list", "data": [
        { "id": "dup", "architecture": { "input_modalities": ["text", "image"] } },
        { "id": "dup", "architecture": { "input_modalities": ["audio"] } },
        { "id": "cloud/model", "architecture": { "input_modalities": ["audio", "video", "audio"] } },
    ]});
    let ids = candidate_public_ids(&duplicate);
    let set: HashSet<String> = ids.into_iter().collect();
    let rows = projection(&duplicate, &set).models;
    assert_eq!(rows, vec![
        ModelRow { id: "dup".into(), input_modalities: None },
        ModelRow { id: "cloud/model".into(), input_modalities: Some(vec!["audio".into(), "video".into()]) },
    ]);

    let unsafe_ids = ["/home/x", "C:\\x", "../x", "file:///x", "https://host", "org/x.gguf", "sk-x", "hf_x", "id%2F", "localhost:8080", "192.168.1.2", "backend.internal/v1"];
    for id in unsafe_ids {
        let one = json!({ "data": [{ "id": id }] });
        assert!(candidate_public_ids(&one).is_empty(), "{id} was not filtered");
    }
    let invalid = projection(&json!({ "data": SECRET }), &HashSet::new());
    assert_eq!(invalid.value["isError"], true);
    assert_eq!(invalid.value["content"][0]["text"], "Model list unavailable");
    assert!(!invalid.value.to_string().contains(SECRET));
}

#[test]
fn approval_is_generation_scoped_and_one_shot() {
    let mut host = ConfirmedModelTools::new();
    let first = host.begin_configuration("A", "local").unwrap();
    let approval = host.accept_snapshot(&first, snapshot()).unwrap();
    assert!(host.accept_snapshot(&first, snapshot()).is_none());
    assert!(!host.approve_snapshot(&approval, &first, "cloud", true, HashSet::from([ALLOWED.to_string()])));
    let second = host.begin_configuration("A", "local").unwrap();
    assert!(host.accept_snapshot(&first, snapshot()).is_none());
    assert!(host.accept_snapshot(&second, snapshot()).is_some());
    let third = host.begin_configuration("A", "local").unwrap();
    let approval = host.accept_snapshot(&third, snapshot()).unwrap();
    assert!(!host.approve_snapshot(&approval, &third, "local", false, HashSet::from([ALLOWED.to_string()])));
    let next = host.begin_configuration("B", "remote").unwrap();
    let approval = host.accept_snapshot(&next, snapshot()).unwrap();
    assert!(!host.approve_snapshot(&approval, &first, "local", true, HashSet::new()));
    let again = host.begin_configuration("B", "remote").unwrap();
    let approval = host.accept_snapshot(&again, snapshot()).unwrap();
    assert!(host.approve_snapshot(&approval, &again, "remote", true, HashSet::new()));
    assert!(host.begin_configuration(" ", "local").is_err());
    assert!(!host.is_authorized());
}

#[test]
fn prepare_confirm_cancel_and_duplicate_execution() {
    let mut host = ConfirmedModelTools::new();
    configure(&mut host, snapshot(), &[ALLOWED]);
    let list = json!({ "jsonrpc": "2.0", "id": 0, "method": "tools/list" });
    assert_eq!(host.handle(&list)["result"]["tools"][0]["name"], TOOL_NAME);
    let request = call(json!("m1"), json!({ "arguments": {}, "_meta": { "authorized": true } }));
    assert_eq!(host.handle(&request)["error"], json!({ "code": -32002, "message": "Confirmation required" }));
    let ticket = pending(host.prepare_call(&request));
    assert_eq!(ticket.tool, TOOL_NAME);
    assert_eq!(ticket.arguments, "{}");
    let ConfirmResult::Response(result) = host.confirm_call(&ticket) else { panic!("confirm failed") };
    assert_eq!(result["id"], "m1");
    assert_eq!(result["result"]["structuredContent"], json!({ "models": [
        { "id": ALLOWED, "input_modalities": ["text", "image"] }
    ]}));
    let expected = result.clone();
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Rejected));
    assert!(!host.cancel_call(&ticket));
    assert_eq!(expected, result);

    let mut other = ConfirmedModelTools::new();
    let ticket = pending(host.prepare_call(&call(json!("k1"), json!({}))));
    assert!(matches!(other.confirm_call(&ticket), ConfirmResult::Rejected));
    assert!(host.cancel_call(&ticket));
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Rejected));
    assert!(!host.cancel_call(&ticket));

    let first = pending(host.prepare_call(&call(json!("r1"), json!({}))));
    let second = pending(host.prepare_call(&call(json!("r2"), json!({}))));
    assert!(matches!(host.confirm_call(&first), ConfirmResult::Rejected));
    assert!(!host.cancel_call(&first));
    let ConfirmResult::Response(result) = host.confirm_call(&second) else { panic!("confirm failed") };
    assert_eq!(result["id"], "r2");
    let omitted = json!({ "jsonrpc": "2.0", "id": "o1", "method": "tools/call", "params": { "name": TOOL_NAME } });
    let ticket = pending(host.prepare_call(&omitted));
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Response(_)));
}

#[test]
fn revoke_config_switch_and_stale_callbacks_never_disclose() {
    let mut host = ConfirmedModelTools::new();
    let generation = configure(&mut host, snapshot(), &[ALLOWED]);
    let list = json!({ "jsonrpc": "2.0", "id": 0, "method": "tools/list" });
    let request = call(json!("q1"), json!({}));
    let ticket = pending(host.prepare_call(&request));
    host.revoke();
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Rejected));
    assert_eq!(host.handle(&list)["result"]["tools"], json!([]));
    assert_eq!(response(host.prepare_call(&request))["error"]["code"], -32001);
    configure(&mut host, snapshot(), &[ALLOWED]);
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Rejected));
    let ticket = pending(host.prepare_call(&request));
    let next = host.begin_configuration("A", "local").unwrap();
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Rejected));
    assert!(host.accept_snapshot(&generation, snapshot()).is_none());
    let approval = host.accept_snapshot(&next, snapshot()).unwrap();
    assert!(host.approve_snapshot(&approval, &next, "local", true, HashSet::from([ALLOWED.to_string()])));
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Rejected));
    let ticket = pending(host.prepare_call(&request));
    assert!(host.begin_configuration(" ", "local").is_err());
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Rejected));
    assert_eq!(host.handle(&list)["result"]["tools"], json!([]));
}

#[test]
fn invalid_snapshot_result_is_fixed_and_redacted() {
    let mut host = ConfirmedModelTools::new();
    configure(&mut host, json!({ "data": SECRET }), &[]);
    let request = call(json!("e1"), json!({}));
    let ticket = pending(host.prepare_call(&request));
    let ConfirmResult::Response(result) = host.confirm_call(&ticket) else { panic!("confirm") };
    assert_eq!(result["result"], json!({ "isError": true, "content": [{ "type": "text", "text": "Model list unavailable" }] }));
    assert!(!result.to_string().contains(SECRET));
    assert!(matches!(host.confirm_call(&ticket), ConfirmResult::Rejected));
}
