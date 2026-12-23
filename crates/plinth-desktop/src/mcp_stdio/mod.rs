//! Minimal opt-in stdio MCP entry for the built-in `plinth_list_models` tool.
//!
//! The local MCP client launches this desktop binary explicitly with
//! `--mcp-stdio`. The process opens no listener, starts no Tauri shell,
//! gateway or engine, runs no external command and never writes settings or
//! credentials. It reads the existing local gateway `/v1/models` snapshot and
//! asks for publication permission and one-shot execution in a real desktop
//! prompt that names the exact tool, arguments, model IDs and capabilities.

mod host;
mod native;
mod snapshot;

use host::{
    candidate_public_ids, projection, snapshot_usable, validate_call, ConfirmedModelTools,
    ConfirmResult, PrepareResult, TOOL_ARGUMENTS, TOOL_NAME,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;

const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_PROMPT_UNITS: usize = 24_000;
const PROFILE_LABEL: &str = "plinth-desktop";
const SOURCE_LABEL: &str = "local-gateway";
const PROTOCOL_VERSIONS: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];

pub struct Snapshot {
    pub value: Value,
    pub fingerprint: [u8; 32],
}

pub trait SnapshotSource: Send + Sync {
    fn load(&self) -> Result<Snapshot, ()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptAnswer {
    Confirmed,
    Cancelled,
    Unavailable,
}

pub trait Presenter: Send + Sync {
    fn confirm(&self, text: &str, live: Arc<dyn Fn() -> bool + Send + Sync>) -> PromptAnswer;
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum RequestId {
    Text(String),
    Number(i64),
}

fn request_id(value: &Value) -> Option<RequestId> {
    match value {
        Value::String(text) => Some(RequestId::Text(text.clone())),
        Value::Number(_) => host::numeric_id(value).map(RequestId::Number),
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum PromptKind {
    List,
    Call,
}

fn build_prompt(kind: PromptKind, models: &[host::ModelRow]) -> Result<String, ()> {
    let request = match kind {
        PromptKind::List => "tools/list",
        PromptKind::Call => "tools/call",
    };
    let mut lines: Vec<String> = vec![
        "本机 MCP 客户端请求访问 Plinth 本地工具。".into(),
        "Local MCP client request to Plinth local tool.".into(),
        format!("请求 / Request: {request}"),
        format!("工具 / Tool: {TOOL_NAME}"),
        format!("参数 / Arguments: {TOOL_ARGUMENTS}"),
        String::new(),
        "确认后将向此本机客户端披露以下模型名与能力（仅一次）:".into(),
        "Confirming will disclose these model names and capabilities to this local client (once):".into(),
    ];
    if models.is_empty() {
        lines.push("（无模型名 / no model names）".into());
    } else {
        for model in models {
            match model.input_modalities.as_deref() {
                Some(list) if !list.is_empty() => {
                    lines.push(format!("- {} — {}", model.id, list.join(", ")));
                }
                _ => {
                    lines.push(format!("- {} — 能力未知 / capabilities unknown", model.id));
                }
            }
        }
    }
    // No trailing line break: the native multiline EDIT end check expects the
    // last visible line to end at the exact text length (r5019361548).
    let text = lines.join("\r\n");
    if text.contains('\0') || text.encode_utf16().count() > MAX_PROMPT_UNITS {
        return Err(());
    }
    Ok(text)
}

struct NativePrompt;

impl Presenter for NativePrompt {
    fn confirm(&self, text: &str, live: Arc<dyn Fn() -> bool + Send + Sync>) -> PromptAnswer {
        native::confirm(text, live)
    }
}

fn run_stdio() -> i32 {
    let input: Box<dyn BufRead + Send> = Box::new(BufReader::new(std::io::stdin()));
    let output: Arc<Mutex<Box<dyn Write + Send>>> = Arc::new(Mutex::new(Box::new(std::io::stdout())));
    let source: Arc<dyn SnapshotSource> = Arc::new(snapshot::GatewaySnapshot::new());
    let presenter: Arc<dyn Presenter> = Arc::new(NativePrompt);
    serve(input, output, source, presenter)
}

fn is_stdio_mode(args: &[String]) -> bool {
    args.len() == 1 && args[0] == "--mcp-stdio"
}

/// Handles `--mcp-stdio` before any Tauri, app-id or single-instance startup.
pub fn maybe_run() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.iter().any(|arg| arg == "--mcp-stdio") {
        return None;
    }
    if !is_stdio_mode(&args) {
        eprintln!("plinth --mcp-stdio takes no other arguments");
        return Some(2);
    }
    Some(run_stdio())
}

pub fn serve(
    input: Box<dyn BufRead + Send>,
    output: Arc<Mutex<Box<dyn Write + Send>>>,
    source: Arc<dyn SnapshotSource>,
    presenter: Arc<dyn Presenter>,
) -> i32 {
    let control = Arc::new(Control::default());
    let (sender, receiver) = mpsc::channel::<Incoming>();
    let reader_control = control.clone();
    let reader_output = output.clone();
    let reader = thread::spawn(move || read_loop(input, reader_output, reader_control, sender));
    let worker_control = control.clone();
    let worker_output = output.clone();
    let worker = thread::spawn(move || {
        let mut session = Session::new();
        while let Ok(incoming) = receiver.recv() {
            if worker_control.is_shutdown() {
                break;
            }
            let Some(id) = incoming.id else {
                if !worker_control.is_shutdown() {
                    let _ = write_json(&worker_output, &rpc_error(-32600, "Invalid Request", Value::Null));
                }
                continue;
            };
            let live_flag = worker_control.begin(&id);
            let flag_for_live = live_flag.clone();
            let shutdown = worker_control.shutdown_flag();
            let live: Arc<dyn Fn() -> bool + Send + Sync> =
                Arc::new(move || !flag_for_live.load(Ordering::SeqCst) && !shutdown.load(Ordering::SeqCst));
            let response = session.process(&incoming.value, &live, &source, &presenter);
            if let Some(response) = response {
                publish_response(&worker_control, &id, &live_flag, &worker_output, &response);
            } else {
                worker_control.finish(&id, &live_flag);
            }
        }
    });
    let _ = reader.join();
    control.close();
    let _ = worker.join();
    0
}

struct Incoming {
    value: Value,
    id: Option<RequestId>,
}

enum LineRead {
    Eof,
    TooLong,
    Line(Vec<u8>),
}

fn read_bounded_line(reader: &mut dyn BufRead, limit: usize) -> std::io::Result<LineRead> {
    let mut bytes = Vec::new();
    let mut too_long = false;
    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if too_long {
                return Ok(LineRead::TooLong);
            }
            if bytes.is_empty() {
                return Ok(LineRead::Eof);
            }
            return Ok(LineRead::Line(bytes));
        }
        let newline = available.iter().position(|b| *b == b'\n');
        let take = newline.map_or(available.len(), |position| position + 1);
        if !too_long {
            if bytes.len() + take > limit {
                too_long = true;
            } else {
                bytes.extend_from_slice(&available[..take]);
            }
        }
        reader.consume(take);
        if newline.is_some() {
            if too_long {
                return Ok(LineRead::TooLong);
            }
            if bytes.last() == Some(&b'\n') {
                bytes.pop();
            }
            if bytes.last() == Some(&b'\r') {
                bytes.pop();
            }
            return Ok(LineRead::Line(bytes));
        }
    }
}

fn read_loop(
    mut input: Box<dyn BufRead + Send>,
    output: Arc<Mutex<Box<dyn Write + Send>>>,
    control: Arc<Control>,
    sender: mpsc::Sender<Incoming>,
) {
    loop {
        match read_bounded_line(&mut *input, MAX_LINE_BYTES) {
            Ok(LineRead::Eof) => {
                control.close();
                break;
            }
            Err(_) => {
                control.close();
                break;
            }
            Ok(LineRead::TooLong) => {
                if !control.is_shutdown() {
                    let _ = write_json(&output, &rpc_error(-32700, "Parse error", Value::Null));
                }
            }
            Ok(LineRead::Line(line)) => {
                let Ok(text) = String::from_utf8(line) else {
                    if !control.is_shutdown() {
                        let _ = write_json(&output, &rpc_error(-32700, "Parse error", Value::Null));
                    }
                    continue;
                };
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let value: Value = match serde_json::from_str(trimmed) {
                    Ok(value) => value,
                    Err(_) => {
                        if !control.is_shutdown() {
                            let _ = write_json(&output, &rpc_error(-32700, "Parse error", Value::Null));
                        }
                        continue;
                    }
                };
                let object = value.as_object();
                let method = value.get("method").and_then(Value::as_str);
                if method == Some("notifications/cancelled")
                    && !object.is_some_and(|object| object.contains_key("id"))
                {
                    if let Some(id) = value.pointer("/params/requestId").and_then(request_id) {
                        control.cancel(&id);
                    }
                    continue;
                }
                let has_id = object.is_some_and(|object| object.contains_key("id"));
                if !has_id && method.is_some() {
                    // Other JSON-RPC notifications never receive a response.
                    continue;
                }
                let id = value.get("id").and_then(request_id);
                if let Some(id) = id.as_ref() {
                    match control.queue(id) {
                        Admission::Admitted => {}
                        Admission::Duplicate => {
                            let reply_id = value.get("id").cloned().unwrap_or(Value::Null);
                            let _ = write_json(&output, &rpc_error(-32600, "Invalid Request", reply_id));
                            continue;
                        }
                        Admission::Full => {
                            let reply_id = value.get("id").cloned().unwrap_or(Value::Null);
                            let _ = write_json(&output, &rpc_error(-32000, "Request queue full", reply_id));
                            continue;
                        }
                    }
                }
                if sender.send(Incoming { value, id }).is_err() {
                    break;
                }
            }
        }
    }
}

const MAX_PENDING_REQUESTS: usize = 256;

enum Admission {
    Admitted,
    Duplicate,
    Full,
}

#[derive(Default)]
struct ControlState {
    pending: HashMap<RequestId, Arc<AtomicBool>>,
    active: Option<(RequestId, Arc<AtomicBool>)>,
}

#[derive(Default)]
struct Control {
    shutdown: Arc<AtomicBool>,
    state: Mutex<ControlState>,
}

impl Control {
    fn shutdown_flag(&self) -> Arc<AtomicBool> {
        self.shutdown.clone()
    }

    fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    fn queue(&self, id: &RequestId) -> Admission {
        let mut state = self.state.lock().unwrap();
        // An id already active in the confirmation flow is still in flight:
        // reject it under this same lock instead of admitting a second entry.
        if state.pending.contains_key(id)
            || state.active.as_ref().is_some_and(|(active_id, _)| active_id == id)
        {
            return Admission::Duplicate;
        }
        if state.pending.len() >= MAX_PENDING_REQUESTS {
            return Admission::Full;
        }
        state.pending.insert(id.clone(), Arc::new(AtomicBool::new(false)));
        Admission::Admitted
    }

    fn begin(&self, id: &RequestId) -> Arc<AtomicBool> {
        let mut state = self.state.lock().unwrap();
        let flag = state
            .pending
            .remove(id)
            .unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
        state.active = Some((id.clone(), flag.clone()));
        flag
    }

    fn finish(&self, id: &RequestId, token: &Arc<AtomicBool>) {
        let mut state = self.state.lock().unwrap();
        // Only retire this exact request generation; a delayed finish from an
        // older same-id request must never clear a newer active request.
        // queue() rejects an id that is active, so no same-id pending entry can
        // coexist here; clearing only the matching active slot leaves newer
        // (different-id or post-finish reused-id) requests untouched.
        if state.active.as_ref().is_some_and(|(active_id, flag)| {
            active_id == id && Arc::ptr_eq(flag, token)
        }) {
            state.active = None;
        }
    }

    // Called with the output lock held. The state lock is taken only for this
    // short retire + final cancel/close check and is never held across writes.
    // Returns true only when this exact request is still active and neither the
    // request token nor shutdown has been set while waiting for the output lock.
    fn retire_for_publish(&self, id: &RequestId, token: &Arc<AtomicBool>) -> bool {
        let mut state = self.state.lock().unwrap();
        let matches = state.active.as_ref().is_some_and(|(active_id, flag)| {
            active_id == id && Arc::ptr_eq(flag, token)
        });
        if !matches {
            return false;
        }
        state.active = None;
        !token.load(Ordering::SeqCst) && !self.shutdown.load(Ordering::SeqCst)
    }

    fn cancel(&self, id: &RequestId) {
        let state = self.state.lock().unwrap();
        if let Some((active_id, flag)) = state.active.as_ref() {
            if active_id == id {
                flag.store(true, Ordering::SeqCst);
            }
        }
        if let Some(flag) = state.pending.get(id) {
            flag.store(true, Ordering::SeqCst);
        }
    }

    fn close(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let state = self.state.lock().unwrap();
        if let Some((_, flag)) = state.active.as_ref() {
            flag.store(true, Ordering::SeqCst);
        }
        for flag in state.pending.values() {
            flag.store(true, Ordering::SeqCst);
        }
    }
}

struct Session {
    host: ConfirmedModelTools,
    fingerprint: Option<[u8; 32]>,
}

impl Session {
    fn new() -> Self {
        Self {
            host: ConfirmedModelTools::new(),
            fingerprint: None,
        }
    }

    fn revoke(&mut self) {
        self.host.revoke();
        self.fingerprint = None;
    }

    fn process(
        &mut self,
        value: &Value,
        live: &Arc<dyn Fn() -> bool + Send + Sync>,
        source: &Arc<dyn SnapshotSource>,
        presenter: &Arc<dyn Presenter>,
    ) -> Option<Value> {
        if !live() {
            self.revoke();
            return None;
        }
        let Some(object) = value.as_object() else {
            return Some(rpc_error(-32600, "Invalid Request", Value::Null));
        };
        if object.get("jsonrpc").and_then(Value::as_str) != Some("2.0")
            || object.get("method").and_then(Value::as_str).is_none()
            || !object.get("id").is_some_and(host::valid_id)
        {
            return Some(rpc_error(-32600, "Invalid Request", Value::Null));
        }
        let reply_id = object.get("id").cloned().unwrap_or(Value::Null);
        let method = object.get("method").and_then(Value::as_str).unwrap_or_default();
        match method {
            "initialize" => {
                let params = match object.get("params") {
                    None => None,
                    Some(value) if value.is_object() => Some(value),
                    Some(_) => {
                        return Some(rpc_error(-32602, "Invalid params", reply_id));
                    }
                };
                self.revoke();
                let requested = params
                    .and_then(|params| params.get("protocolVersion"))
                    .and_then(Value::as_str);
                let version = requested
                    .filter(|version| PROTOCOL_VERSIONS.contains(version))
                    .unwrap_or("2025-06-18");
                Some(json!({
                    "jsonrpc": "2.0",
                    "id": reply_id,
                    "result": {
                        "protocolVersion": version,
                        "capabilities": { "tools": { "listChanged": false } },
                        "serverInfo": { "name": "plinth-desktop", "version": env!("CARGO_PKG_VERSION") },
                        "instructions": "Use plinth_list_models to read locally configured model names and reported input capabilities after explicit desktop confirmation."
                    }
                }))
            }
            "ping" => Some(json!({ "jsonrpc": "2.0", "id": reply_id, "result": {} })),
            "tools/list" => {
                if !matches!(object.get("params"), None | Some(Value::Object(_))) {
                    return Some(rpc_error(-32602, "Invalid params", reply_id));
                }
                if !live() {
                    self.revoke();
                    return None;
                }
                self.list_flow(value, live, source, presenter)
            }
            "tools/call" => {
                if let Err(response) = validate_call(value) {
                    return Some(response);
                }
                if !live() {
                    self.revoke();
                    return None;
                }
                self.call_flow(value, &reply_id, live, source, presenter)
            }
            _ => Some(rpc_error(-32601, "Method not found", reply_id)),
        }
    }

    fn list_flow(
        &mut self,
        request: &Value,
        live: &Arc<dyn Fn() -> bool + Send + Sync>,
        source: &Arc<dyn SnapshotSource>,
        presenter: &Arc<dyn Presenter>,
    ) -> Option<Value> {
        if !live() {
            self.revoke();
            return None;
        }
        let loaded = source.load();
        if !live() {
            self.revoke();
            return None;
        }
        let Ok(snapshot) = loaded else {
            self.revoke();
            return Some(self.host.handle(request));
        };
        if !snapshot_usable(&snapshot.value) {
            self.revoke();
            return Some(self.host.handle(request));
        }
        if self.host.is_authorized() && self.fingerprint == Some(snapshot.fingerprint) {
            return Some(self.host.handle(request));
        }
        self.revoke();
        let Ok(generation) = self.host.begin_configuration(PROFILE_LABEL, SOURCE_LABEL) else {
            return Some(self.host.handle(request));
        };
        let ids = candidate_public_ids(&snapshot.value);
        let public_ids: HashSet<String> = ids.iter().cloned().collect();
        let models = projection(&snapshot.value, &public_ids).models;
        let Ok(text) = build_prompt(PromptKind::List, &models) else {
            self.revoke();
            return Some(self.host.handle(request));
        };
        let Some(approval) = self.host.accept_snapshot(&generation, snapshot.value) else {
            self.revoke();
            return Some(self.host.handle(request));
        };
        let answer = presenter.confirm(&text, live.clone());
        if !live() {
            self.revoke();
            return None;
        }
        if answer != PromptAnswer::Confirmed {
            self.revoke();
            return Some(self.host.handle(request));
        }
        let Ok(after) = source.load() else {
            self.revoke();
            return Some(self.host.handle(request));
        };
        if !live() {
            self.revoke();
            return None;
        }
        if after.fingerprint != snapshot.fingerprint {
            self.revoke();
            return Some(self.host.handle(request));
        }
        if !self.host.approve_snapshot(&approval, &generation, SOURCE_LABEL, true, public_ids) {
            self.revoke();
            return Some(self.host.handle(request));
        }
        self.fingerprint = Some(snapshot.fingerprint);
        Some(self.host.handle(request))
    }

    fn call_flow(
        &mut self,
        request: &Value,
        reply_id: &Value,
        live: &Arc<dyn Fn() -> bool + Send + Sync>,
        source: &Arc<dyn SnapshotSource>,
        presenter: &Arc<dyn Presenter>,
    ) -> Option<Value> {
        if !live() {
            self.revoke();
            return None;
        }
        let loaded = source.load();
        if !live() {
            self.revoke();
            return None;
        }
        let Ok(snapshot) = loaded else {
            self.revoke();
            return Some(rpc_error(-32001, "Model discovery not authorized", reply_id.clone()));
        };
        if !snapshot_usable(&snapshot.value) {
            self.revoke();
            return Some(rpc_error(-32001, "Model discovery not authorized", reply_id.clone()));
        }
        let same = self.host.is_authorized() && self.fingerprint == Some(snapshot.fingerprint);
        if same {
            let Some(models) = self.host.current_models() else {
                self.revoke();
                return Some(rpc_error(-32001, "Model discovery not authorized", reply_id.clone()));
            };
            let ticket = match self.host.prepare_call(request) {
                PrepareResult::Pending(ticket) => ticket,
                PrepareResult::Response(response) => {
                    if response.get("error").is_some() {
                        self.revoke();
                    }
                    return Some(response);
                }
            };
            let Ok(text) = build_prompt(PromptKind::Call, &models) else {
                self.host.cancel_call(&ticket);
                self.revoke();
                return Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()));
            };
            let answer = presenter.confirm(&text, live.clone());
            if !live() {
                self.host.cancel_call(&ticket);
                self.revoke();
                return None;
            }
            if answer != PromptAnswer::Confirmed {
                self.host.cancel_call(&ticket);
                self.revoke();
                return Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()));
            }
            let Ok(after) = source.load() else {
                self.host.cancel_call(&ticket);
                self.revoke();
                return Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()));
            };
            if !live() {
                self.host.cancel_call(&ticket);
                self.revoke();
                return None;
            }
            if after.fingerprint != snapshot.fingerprint {
                self.host.cancel_call(&ticket);
                self.revoke();
                return Some(rpc_error(-32003, "Configuration changed", reply_id.clone()));
            }
            return match self.host.confirm_call(&ticket) {
                ConfirmResult::Response(response) => Some(response),
                ConfirmResult::Rejected => {
                    self.revoke();
                    Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()))
                }
            };
        }

        self.revoke();
        let Ok(generation) = self.host.begin_configuration(PROFILE_LABEL, SOURCE_LABEL) else {
            return Some(rpc_error(-32001, "Model discovery not authorized", reply_id.clone()));
        };
        let ids = candidate_public_ids(&snapshot.value);
        let public_ids: HashSet<String> = ids.iter().cloned().collect();
        let models = projection(&snapshot.value, &public_ids).models;
        let Some(approval) = self.host.accept_snapshot(&generation, snapshot.value) else {
            self.revoke();
            return Some(rpc_error(-32001, "Model discovery not authorized", reply_id.clone()));
        };
        let Ok(text) = build_prompt(PromptKind::Call, &models) else {
            self.revoke();
            return Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()));
        };
        let answer = presenter.confirm(&text, live.clone());
        if !live() {
            self.revoke();
            return None;
        }
        if answer != PromptAnswer::Confirmed {
            self.revoke();
            return Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()));
        }
        let Ok(after) = source.load() else {
            self.revoke();
            return Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()));
        };
        if !live() {
            self.revoke();
            return None;
        }
        if after.fingerprint != snapshot.fingerprint {
            self.revoke();
            return Some(rpc_error(-32003, "Configuration changed", reply_id.clone()));
        }
        if !self.host.approve_snapshot(&approval, &generation, SOURCE_LABEL, true, public_ids) {
            self.revoke();
            return Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()));
        }
        self.fingerprint = Some(snapshot.fingerprint);
        match self.host.prepare_call(request) {
            PrepareResult::Pending(ticket) => match self.host.confirm_call(&ticket) {
                ConfirmResult::Response(response) => Some(response),
                ConfirmResult::Rejected => {
                    self.revoke();
                    Some(rpc_error(-32003, "Confirmation was not granted", reply_id.clone()))
                }
            },
            PrepareResult::Response(response) => {
                if response.get("error").is_some() {
                    self.revoke();
                }
                Some(response)
            }
        }
    }
}

fn rpc_error(code: i32, message: &str, id: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

fn write_json(output: &Arc<Mutex<Box<dyn Write + Send>>>, value: &Value) -> bool {
    let Ok(mut output) = output.lock() else { return false };
    let ok = serde_json::to_writer(&mut *output, value).is_ok()
        && output.write_all(b"\n").is_ok()
        && output.flush().is_ok();
    ok
}

fn publish_response(
    control: &Control,
    id: &RequestId,
    token: &Arc<AtomicBool>,
    output: &Arc<Mutex<Box<dyn Write + Send>>>,
    response: &Value,
) {
    // Serialize outside any lock: serialization is not output I/O.
    let bytes = match serde_json::to_vec(response) {
        Ok(mut bytes) => {
            bytes.push(b'\n');
            bytes
        }
        Err(_) => {
            control.finish(id, token);
            return;
        }
    };
    // 1. Acquire the output lock first. While waiting for it, active is still
    //    set, so cancel/close can still set the token/shutdown and a same-id
    //    request is still rejected as an active duplicate.
    let Ok(mut out) = output.lock() else {
        control.finish(id, token);
        return;
    };
    // 2. Atomically retire active and take the final cancel/close decision
    //    under the short state lock (never held across the write). If cancel
    //    or close arrived while waiting for the output lock, the response is
    //    suppressed and the request is still retired.
    if control.retire_for_publish(id, token) {
        // 3. First non-revocable write; only the output lock is held here.
        let _ = out.write_all(&bytes).and_then(|_| out.flush());
    }
}

#[cfg(test)]
mod tests;
