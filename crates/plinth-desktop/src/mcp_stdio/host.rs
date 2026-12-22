//! Transport-free host state and JSON-RPC semantics for the built-in
//! `plinth_list_models` tool. The stdio entry drives this state machine; the
//! publication grant, one-shot confirmation and fixed errors mirror the
//! reviewed contract in `crates/plinth-desktop/lib/mcp-confirmed-tool.mjs`.

use regex::Regex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

pub(crate) const TOOL_NAME: &str = "plinth_list_models";
pub(crate) const TOOL_ARGUMENTS: &str = "{}";
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

static NEXT_HOST_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ModelRow {
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_modalities: Option<Vec<String>>,
}

pub(crate) fn list_models_tool() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "List public model IDs and reported input modalities, when known.",
        "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false },
        "annotations": {
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": true,
            "openWorldHint": false
        }
    })
}

struct Patterns {
    path: Regex,
    file: Regex,
    credential: Regex,
    address: Regex,
    endpoint: Regex,
    forbidden: Regex,
}

fn patterns() -> Option<&'static Patterns> {
    static PATTERNS: OnceLock<Option<Patterns>> = OnceLock::new();
    PATTERNS
        .get_or_init(|| {
            let compile = |source: &str| Regex::new(source).ok();
            Some(Patterns {
                path: compile(r"(?i)^(?:file|unix|https?):|\\|(?:^|\s)(?:[a-z]:|[~/])|(?:^|\/)\.{1,2}(?:\/|$)")?,
                file: compile(r"(?i)\.(?:gguf|safetensors|bin|onnx|pt|json|toml|pem|key|env|ya?ml)(?:$|:)")?,
                credential: compile(r"(?i)(?:^|[\s/:])(?:sk-|hf_|gh[pousr]_|github_pat_|bearer\s|basic\s)|:[^\s:]+@")?,
                address: compile(r"(?i)(?:^|[^A-Za-z0-9_])\d{1,3}(?:\.\d{1,3}){3}(?:$|[^A-Za-z0-9_])|\[[\da-f:]+\]|::|(?:[\da-f]{1,4}:){7}[\da-f]{1,4}")?,
                endpoint: compile(r"(?i)//|localhost|\.(?:local|internal|lan|localdomain)(?:$|[^A-Za-z0-9_])|:\d{1,5}(?:/|$)")?,
                forbidden: compile(r"[\p{Cc}\p{Cf}%?#=]")?,
            })
        })
        .as_ref()
}

fn public_id_safe(id: &str) -> bool {
    if id.trim().is_empty() {
        return false;
    }
    let Some(p) = patterns() else { return false };
    let value = id.trim();
    !p.forbidden.is_match(id)
        && ![&p.path, &p.file, &p.credential, &p.address, &p.endpoint]
            .iter()
            .any(|pattern| pattern.is_match(value))
}

fn modalities(row: &Value) -> Vec<String> {
    let Some(values) = row
        .get("architecture")
        .and_then(|a| a.get("input_modalities"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut reported = HashSet::new();
    for value in values {
        let Some(text) = value.as_str() else { return Vec::new() };
        reported.insert(text.to_lowercase());
    }
    ["text", "image", "audio", "video"]
        .into_iter()
        .filter(|known| reported.contains(*known))
        .map(String::from)
        .collect()
}

pub(crate) fn snapshot_usable(snapshot: &Value) -> bool {
    let Some(object) = snapshot.as_object() else { return false };
    if object.get("error").is_some_and(|error| !error.is_null()) {
        return false;
    }
    match object.get("object") {
        None => {}
        Some(value) if value.as_str() == Some("list") => {}
        Some(_) => return false,
    }
    object.get("data").is_some_and(Value::is_array)
}

pub(crate) struct Projection {
    pub value: Value,
    pub models: Vec<ModelRow>,
}

pub(crate) fn projection(snapshot: &Value, public_ids: &HashSet<String>) -> Projection {
    if !snapshot_usable(snapshot) {
        return Projection {
            value: json!({
                "isError": true,
                "content": [{ "type": "text", "text": "Model list unavailable" }]
            }),
            models: Vec::new(),
        };
    }
    let rows = snapshot.get("data").and_then(Value::as_array).expect("checked array");
    let mut models: Vec<ModelRow> = Vec::new();
    let mut indexes: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
        if !public_ids.contains(id) || !public_id_safe(id) {
            continue;
        }
        // Duplicate rows are ambiguous, as in plinth-engines/src/modality.rs.
        let inputs = if indexes.contains_key(id) { Vec::new() } else { modalities(row) };
        let model = ModelRow {
            id: id.to_string(),
            input_modalities: if inputs.is_empty() { None } else { Some(inputs) },
        };
        if let Some(&index) = indexes.get(id) {
            models[index] = model;
        } else {
            indexes.insert(id.to_string(), models.len());
            models.push(model);
        }
    }
    let structured = json!({ "models": models });
    let text = serde_json::to_string(&structured).unwrap_or_else(|_| "{\"models\":[]}".to_string());
    Projection {
        value: json!({
            "structuredContent": structured,
            "content": [{ "type": "text", "text": text }]
        }),
        models,
    }
}

pub(crate) fn candidate_public_ids(snapshot: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let Some(rows) = snapshot.get("data").and_then(Value::as_array) else { return out };
    for row in rows {
        let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
        if !public_id_safe(id) {
            continue;
        }
        if seen.insert(id.to_string()) {
            out.push(id.to_string());
        }
    }
    out
}

fn rpc_error(code: i32, message: &str, id: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

pub(crate) fn numeric_id(value: &Value) -> Option<i64> {
    let number = value.as_number()?;
    if let Some(i) = number.as_i64() {
        return (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&i).then_some(i);
    }
    if let Some(u) = number.as_u64() {
        return (u <= MAX_SAFE_INTEGER as u64).then_some(u as i64);
    }
    let f = number.as_f64()?;
    (f.is_finite() && f.fract() == 0.0 && f.abs() <= MAX_SAFE_INTEGER as f64).then_some(f as i64)
}

pub(crate) fn valid_id(value: &Value) -> bool {
    value.is_string() || numeric_id(value).is_some()
}

#[derive(Debug)]
pub(crate) struct ValidatedCall {
    pub id: Value,
}

fn validate_call_method(request: &Value, expected: &str) -> Result<ValidatedCall, Value> {
    let Some(object) = request.as_object() else {
        return Err(rpc_error(-32600, "Invalid Request", Value::Null));
    };
    if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
        || object.get("method").and_then(Value::as_str).is_none()
        || !object.get("id").is_some_and(valid_id)
    {
        return Err(rpc_error(-32600, "Invalid Request", Value::Null));
    }
    let id = object.get("id").cloned().expect("checked id");
    let method = object.get("method").and_then(Value::as_str).expect("checked method");
    if method != expected {
        return Err(rpc_error(-32601, "Method not found", id));
    }
    let Some(params) = object.get("params").and_then(Value::as_object) else {
        return Err(rpc_error(-32602, "Invalid params", id));
    };
    if params.keys().any(|key| !matches!(key.as_str(), "name" | "arguments" | "_meta"))
        || params.get("name").and_then(Value::as_str) != Some(TOOL_NAME)
    {
        return Err(rpc_error(-32602, "Invalid params", id));
    }
    if let Some(arguments) = params.get("arguments") {
        let Some(arguments) = arguments.as_object() else {
            return Err(rpc_error(-32602, "Invalid params", id));
        };
        if !arguments.is_empty() {
            return Err(rpc_error(-32602, "Invalid params", id));
        }
    }
    Ok(ValidatedCall { id })
}

pub(crate) fn validate_call(request: &Value) -> Result<ValidatedCall, Value> {
    validate_call_method(request, "tools/call")
}

#[derive(Debug)]
pub(crate) struct Generation {
    id: u64,
    profile: String,
    source: String,
}

pub(crate) struct Approval {
    host_id: u64,
    token: u64,
}

pub(crate) struct CallTicket {
    host_id: u64,
    token: u64,
    tool: &'static str,
    arguments: &'static str,
}

pub(crate) enum PrepareResult {
    Pending(CallTicket),
    Response(Value),
}

pub(crate) enum ConfirmResult {
    Response(Value),
    Rejected,
}

struct PendingApproval {
    token: u64,
    generation_id: u64,
    source: String,
    snapshot: Value,
}

struct PendingCall {
    ticket: CallTicket,
    id: Value,
}

struct SessionResult {
    value: Value,
    models: Vec<ModelRow>,
}

pub(crate) struct ConfirmedModelTools {
    host_id: u64,
    next_token: u64,
    generation_id: Option<u64>,
    generation_profile: String,
    generation_source: String,
    awaiting_snapshot: bool,
    pending_approval: Option<PendingApproval>,
    result: Option<SessionResult>,
    pending_call: Option<PendingCall>,
    epoch: u64,
}

impl ConfirmedModelTools {
    pub(crate) fn new() -> Self {
        Self {
            host_id: NEXT_HOST_ID.fetch_add(1, Ordering::Relaxed),
            next_token: 1,
            generation_id: None,
            generation_profile: String::new(),
            generation_source: String::new(),
            awaiting_snapshot: false,
            pending_approval: None,
            result: None,
            pending_call: None,
            epoch: 0,
        }
    }

    fn token(&mut self) -> u64 {
        let token = self.next_token;
        self.next_token = self.next_token.wrapping_add(1).max(1);
        token
    }

    pub(crate) fn is_authorized(&self) -> bool {
        self.result.is_some()
    }

    pub(crate) fn current_models(&self) -> Option<Vec<ModelRow>> {
        self.result.as_ref().map(|result| result.models.clone())
    }

    pub(crate) fn begin_configuration(&mut self, profile: &str, source: &str) -> Result<Generation, ()> {
        self.revoke();
        if profile.trim().is_empty() || source.trim().is_empty() {
            return Err(());
        }
        let id = self.token();
        self.generation_id = Some(id);
        self.generation_profile = profile.to_string();
        self.generation_source = source.to_string();
        self.awaiting_snapshot = true;
        Ok(Generation {
            id,
            profile: profile.to_string(),
            source: source.to_string(),
        })
    }

    pub(crate) fn accept_snapshot(&mut self, ticket: &Generation, snapshot: Value) -> Option<Approval> {
        if !self.awaiting_snapshot {
            return None;
        }
        let current = self.generation_id?;
        if ticket.id != current
            || ticket.profile != self.generation_profile
            || ticket.source != self.generation_source
        {
            return None;
        }
        self.awaiting_snapshot = false;
        let token = self.token();
        let source = self.generation_source.clone();
        self.pending_approval = Some(PendingApproval {
            token,
            generation_id: ticket.id,
            source,
            snapshot,
        });
        Some(Approval {
            host_id: self.host_id,
            token,
        })
    }

    pub(crate) fn approve_snapshot(
        &mut self,
        approval: &Approval,
        generation: &Generation,
        source: &str,
        authorized: bool,
        public_ids: HashSet<String>,
    ) -> bool {
        if approval.host_id != self.host_id {
            return false;
        }
        let Some(pending) = self.pending_approval.as_ref() else { return false };
        if pending.token != approval.token {
            return false;
        }
        let pending = self.pending_approval.take().expect("checked pending approval");
        if !authorized
            || pending.generation_id != generation.id
            || self.generation_id != Some(generation.id)
            || pending.source != source
            || generation.source != source
        {
            return false;
        }
        let listed = projection(&pending.snapshot, &public_ids);
        self.result = Some(SessionResult {
            value: listed.value,
            models: listed.models,
        });
        true
    }

    pub(crate) fn revoke(&mut self) {
        self.pending_call = None;
        self.epoch = self.epoch.wrapping_add(1);
        self.result = None;
        self.generation_id = None;
        self.generation_profile.clear();
        self.generation_source.clear();
        self.awaiting_snapshot = false;
        self.pending_approval = None;
    }

    fn discovery_handle(&mut self, request: &Value) -> Value {
        let Some(object) = request.as_object() else {
            return rpc_error(-32600, "Invalid Request", Value::Null);
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || object.get("method").and_then(Value::as_str).is_none()
            || !object.get("id").is_some_and(valid_id)
        {
            return rpc_error(-32600, "Invalid Request", Value::Null);
        }
        let id = object.get("id").cloned().expect("checked id");
        let method = object.get("method").and_then(Value::as_str).expect("checked method");
        if method != "tools/list" && method != "tools/call" {
            return rpc_error(-32601, "Method not found", id);
        }
        match object.get("params") {
            None => {}
            Some(value) if value.is_object() => {}
            Some(_) => return rpc_error(-32602, "Invalid params", id),
        }
        if method == "tools/list" {
            let tools = if self.result.is_some() {
                vec![list_models_tool()]
            } else {
                Vec::new()
            };
            return json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools } });
        }
        let Some(result) = self.result.as_ref() else {
            return rpc_error(-32001, "Model discovery not authorized", id);
        };
        // The raw discovery path validates the same exact tool shape as the wrapper.
        let Some(params) = object.get("params").and_then(Value::as_object) else {
            return rpc_error(-32602, "Invalid params", id);
        };
        if params.keys().any(|key| !matches!(key.as_str(), "name" | "arguments" | "_meta"))
            || params.get("name").and_then(Value::as_str) != Some(TOOL_NAME)
            || params
                .get("arguments")
                .is_some_and(|arguments| !arguments.as_object().is_some_and(Map::is_empty))
        {
            return rpc_error(-32602, "Invalid params", id);
        }
        let value = result.value.clone();
        json!({ "jsonrpc": "2.0", "id": id, "result": value })
    }

    pub(crate) fn prepare_call(&mut self, request: &Value) -> PrepareResult {
        // A new call attempt retires any older pending confirmation first.
        self.pending_call = None;
        let validated = match validate_call(request) {
            Ok(validated) => validated,
            Err(response) => return PrepareResult::Response(response),
        };
        if self.result.is_none() {
            return PrepareResult::Response(rpc_error(
                -32001,
                "Model discovery not authorized",
                validated.id,
            ));
        }
        let token = self.token();
        let ticket = CallTicket {
            host_id: self.host_id,
            token,
            tool: TOOL_NAME,
            arguments: TOOL_ARGUMENTS,
        };
        self.pending_call = Some(PendingCall {
            ticket: CallTicket {
                host_id: self.host_id,
                token,
                tool: TOOL_NAME,
                arguments: TOOL_ARGUMENTS,
            },
            id: validated.id,
        });
        PrepareResult::Pending(ticket)
    }

    pub(crate) fn confirm_call(&mut self, ticket: &CallTicket) -> ConfirmResult {
        let Some(pending) = self.pending_call.as_ref() else {
            return ConfirmResult::Rejected;
        };
        if ticket.host_id != self.host_id
            || ticket.token != pending.ticket.token
            || ticket.tool != TOOL_NAME
            || ticket.arguments != TOOL_ARGUMENTS
            || pending.ticket.host_id != self.host_id
            || pending.ticket.tool != TOOL_NAME
            || pending.ticket.arguments != TOOL_ARGUMENTS
        {
            return ConfirmResult::Rejected;
        }
        // Consume before any authorization check or execution.
        let call = self.pending_call.take().expect("checked pending call");
        if self.result.is_none() {
            return ConfirmResult::Rejected;
        }
        let request = json!({
            "jsonrpc": "2.0",
            "id": call.id,
            "method": "tools/call",
            "params": { "name": call.ticket.tool, "arguments": {} }
        });
        let response = self.discovery_handle(&request);
        ConfirmResult::Response(response)
    }

    pub(crate) fn cancel_call(&mut self, ticket: &CallTicket) -> bool {
        let matches = self.pending_call.as_ref().is_some_and(|pending| {
            ticket.host_id == self.host_id
                && ticket.token == pending.ticket.token
                && ticket.tool == TOOL_NAME
                && ticket.arguments == TOOL_ARGUMENTS
        });
        if !matches {
            return false;
        }
        self.pending_call = None;
        true
    }

    pub(crate) fn handle(&mut self, request: &Value) -> Value {
        if request.get("method").and_then(Value::as_str) != Some("tools/call") {
            return self.discovery_handle(request);
        }
        match validate_call(request) {
            Err(response) => response,
            Ok(validated) => {
                if self.result.is_none() {
                    rpc_error(-32001, "Model discovery not authorized", validated.id)
                } else {
                    rpc_error(-32002, "Confirmation required", validated.id)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
