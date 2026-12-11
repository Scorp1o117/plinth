//! Anthropic Messages API <-> OpenAI chat completions, for engines without a native
//! `/v1/messages`. Upstream `reasoning_content` becomes an Anthropic `thinking` block, before the
//! answer text, in both the non-streaming message and the streamed events.

use bytes::Bytes;
use serde_json::{json, Map, Value};

/// The error body of the Messages API, with the stable `code` and its `params` next to `type` and `message`.
pub fn error_body(status: u16, message: &str, c: &plinth_core::msg::Coded) -> Value {
    let kind = match status {
        400 | 422 => "invalid_request_error",
        401 => "authentication_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        503 | 529 => "overloaded_error",
        _ => "api_error",
    };
    json!({"type": "error", "error": {"type": kind, "message": message, "code": c.code.as_str(), "params": c.params}})
}

/// Pulls the message out of an OpenAI-style `{"error": {"message": ...}}` body.
pub fn upstream_error_message(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .and_then(Value::as_str)
                .or_else(|| v.get("error").and_then(Value::as_str))
                .map(String::from)
        })
        .unwrap_or_else(|| String::from_utf8_lossy(body).chars().take(500).collect())
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| {
                if b.get("type")?.as_str()? != "text" {
                    return None;
                }
                b.get("text")?.as_str().map(String::from)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn image_part(b: &Value) -> Option<Value> {
    let src = b.get("source")?;
    let url = match src.get("type")?.as_str()? {
        "base64" => format!("data:{};base64,{}", src.get("media_type")?.as_str()?, src.get("data")?.as_str()?),
        "url" => src.get("url")?.as_str()?.to_string(),
        _ => return None,
    };
    Some(json!({"type": "image_url", "image_url": {"url": url}}))
}

/// Converts an Anthropic Messages request into a chat-completions request.
pub fn to_chat_request(req: &Value, backend_model: &str) -> Result<Value, String> {
    let obj = req.as_object().ok_or("the request body must be a JSON object")?;
    let msgs = obj.get("messages").and_then(Value::as_array).ok_or("`messages` is required")?;
    let mut out: Vec<Value> = Vec::new();
    if let Some(sys) = obj.get("system") {
        let s = text_of(sys);
        if !s.is_empty() {
            out.push(json!({"role": "system", "content": s}));
        }
    }
    for m in msgs {
        let role = m.get("role").and_then(Value::as_str).ok_or("each message needs a `role`")?;
        let content = m.get("content").ok_or("each message needs `content`")?;
        let blocks: Vec<Value> = match content {
            Value::String(s) => vec![json!({"type": "text", "text": s})],
            Value::Array(a) => a.clone(),
            _ => return Err("`content` must be a string or a list of blocks".into()),
        };
        match role {
            "user" => {
                let mut parts: Vec<Value> = Vec::new();
                for b in &blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => parts.push(json!({"type": "text", "text": b.get("text").and_then(Value::as_str).unwrap_or("")})),
                        Some("image") => parts.extend(image_part(b)),
                        Some("tool_result") => {
                            let mut c = text_of(b.get("content").unwrap_or(&Value::Null));
                            if b.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
                                c = format!("Error: {c}");
                            }
                            out.push(json!({
                                "role": "tool",
                                "tool_call_id": b.get("tool_use_id").and_then(Value::as_str).unwrap_or(""),
                                "content": c,
                            }));
                        }
                        _ => {}
                    }
                }
                if parts.is_empty() {
                    continue;
                }
                if parts.iter().all(|p| p["type"] == "text") {
                    let t: Vec<&str> = parts.iter().filter_map(|p| p["text"].as_str()).collect();
                    out.push(json!({"role": "user", "content": t.join("\n")}));
                } else {
                    out.push(json!({"role": "user", "content": parts}));
                }
            }
            "assistant" => {
                let mut text: Vec<String> = Vec::new();
                let mut calls: Vec<Value> = Vec::new();
                for b in &blocks {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => text.push(b.get("text").and_then(Value::as_str).unwrap_or("").to_string()),
                        Some("tool_use") => calls.push(json!({
                            "id": b.get("id").and_then(Value::as_str).unwrap_or(""),
                            "type": "function",
                            "function": {
                                "name": b.get("name").and_then(Value::as_str).unwrap_or(""),
                                "arguments": serde_json::to_string(b.get("input").unwrap_or(&json!({}))).unwrap_or_else(|_| "{}".into()),
                            }
                        })),
                        _ => {} // thinking blocks are not sent back
                    }
                }
                let mut m = json!({"role": "assistant", "content": text.join("\n")});
                if !calls.is_empty() {
                    m["tool_calls"] = Value::Array(calls);
                }
                out.push(m);
            }
            other => return Err(format!("unsupported message role {other:?}")),
        }
    }
    let mut chat = Map::new();
    chat.insert("model".into(), json!(backend_model));
    chat.insert("messages".into(), Value::Array(out));
    if let Some(v) = obj.get("max_tokens") {
        chat.insert("max_tokens".into(), v.clone());
    }
    for k in ["temperature", "top_p", "top_k"] {
        if let Some(v) = obj.get(k) {
            chat.insert(k.into(), v.clone());
        }
    }
    if let Some(v) = obj.get("stop_sequences") {
        chat.insert("stop".into(), v.clone());
    }
    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        let t: Vec<Value> = tools
            .iter()
            .map(|t| {
                json!({"type": "function", "function": {
                    "name": t.get("name"),
                    "description": t.get("description").cloned().unwrap_or(Value::Null),
                    "parameters": t.get("input_schema").cloned().unwrap_or_else(|| json!({"type": "object", "properties": {}})),
                }})
            })
            .collect();
        if !t.is_empty() {
            chat.insert("tools".into(), Value::Array(t));
        }
    }
    if let Some(tc) = obj.get("tool_choice") {
        let v = match tc.get("type").and_then(Value::as_str) {
            Some("auto") => Some(json!("auto")),
            Some("any") => Some(json!("required")),
            Some("none") => Some(json!("none")),
            Some("tool") => Some(json!({"type": "function", "function": {"name": tc.get("name")}})),
            _ => None,
        };
        if let Some(v) = v {
            chat.insert("tool_choice".into(), v);
        }
    }
    if obj.get("stream").and_then(Value::as_bool).unwrap_or(false) {
        chat.insert("stream".into(), json!(true));
        chat.insert("stream_options".into(), json!({"include_usage": true}));
    }
    Ok(Value::Object(chat))
}

fn stop_reason(finish: Option<&str>) -> &'static str {
    match finish {
        Some("length") => "max_tokens",
        Some("tool_calls") | Some("function_call") => "tool_use",
        _ => "end_turn",
    }
}

fn msg_id(chat_id: Option<&str>) -> String {
    let tail = chat_id.unwrap_or("0").trim_start_matches("chatcmpl-");
    format!("msg_{tail}")
}

/// Converts a non-streaming chat completion into an Anthropic message.
pub fn to_message(resp: &Value, requested_model: &str) -> Value {
    let choice = resp.pointer("/choices/0");
    let msg = choice.and_then(|c| c.get("message"));
    let mut content: Vec<Value> = Vec::new();
    // An engine that thinks before it answers (llama.cpp running a reasoning model, for one) sends that
    // thinking beside the answer. It is an Anthropic `thinking` block, before the text block.
    if let Some(r) = msg.and_then(|m| m.get("reasoning_content")).and_then(Value::as_str) {
        if !r.is_empty() {
            content.push(json!({"type": "thinking", "thinking": r}));
        }
    }
    if let Some(t) = msg.and_then(|m| m.get("content")).and_then(Value::as_str) {
        if !t.is_empty() {
            content.push(json!({"type": "text", "text": t}));
        }
    }
    if let Some(calls) = msg.and_then(|m| m.get("tool_calls")).and_then(Value::as_array) {
        for c in calls {
            let args = c.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}");
            content.push(json!({
                "type": "tool_use",
                "id": c.get("id").and_then(Value::as_str).unwrap_or(""),
                "name": c.pointer("/function/name").and_then(Value::as_str).unwrap_or(""),
                "input": serde_json::from_str::<Value>(args).unwrap_or_else(|_| json!({})),
            }));
        }
    }
    if content.is_empty() {
        content.push(json!({"type": "text", "text": ""}));
    }
    let finish = choice.and_then(|c| c.get("finish_reason")).and_then(Value::as_str);
    json!({
        "id": msg_id(resp.get("id").and_then(Value::as_str)),
        "type": "message",
        "role": "assistant",
        "model": requested_model,
        "content": content,
        "stop_reason": stop_reason(finish),
        "stop_sequence": null,
        "usage": {
            "input_tokens": resp.pointer("/usage/prompt_tokens").and_then(Value::as_u64).unwrap_or(0),
            "output_tokens": resp.pointer("/usage/completion_tokens").and_then(Value::as_u64).unwrap_or(0),
        }
    })
}

fn sse(event: &str, data: Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

/// Turns a chat-completions SSE stream into Anthropic stream events, incrementally.
pub struct StreamTranslator {
    model: String,
    buf: Vec<u8>,
    started: bool,
    finished: bool,
    next_index: u64,
    /// Index of the open text block, if any.
    text_block: Option<u64>,
    /// Index of the open thinking block, if any. Only one of `thinking_block`, `text_block` and `tool_block` is open:
    /// switching closes the one before it, so a block never receives another block's deltas.
    thinking_block: Option<u64>,
    /// (OpenAI tool index, Anthropic block index) of the open tool block, if any.
    tool_block: Option<(u64, u64)>,
    finish_reason: Option<String>,
    input_tokens: u64,
    output_tokens: u64,
    id: Option<String>,
}

impl StreamTranslator {
    pub fn new(requested_model: &str) -> Self {
        Self {
            model: requested_model.to_string(),
            buf: Vec::new(),
            started: false,
            finished: false,
            next_index: 0,
            text_block: None,
            thinking_block: None,
            tool_block: None,
            finish_reason: None,
            input_tokens: 0,
            output_tokens: 0,
            id: None,
        }
    }

    /// Feeds raw upstream bytes; returns the events that are complete so far.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<Bytes> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        loop {
            let Some((end, sep)) = find_event_end(&self.buf) else { break };
            let raw: Vec<u8> = self.buf.drain(..end + sep).take(end).collect();
            let text = String::from_utf8_lossy(&raw).into_owned();
            for line in text.lines() {
                if let Some(d) = line.strip_prefix("data:") {
                    self.on_data(d.trim(), &mut out);
                }
            }
        }
        out
    }

    /// Call when the upstream stream ends. Closes anything still open.
    pub fn finish(&mut self) -> Vec<Bytes> {
        let mut out = Vec::new();
        self.close(&mut out);
        out
    }

    /// An error in the middle of the stream, after the 200 status was already sent.
    pub fn error(&mut self, message: &str) -> Vec<Bytes> {
        self.finished = true;
        vec![sse("error", error_body(500, message, &plinth_core::msg::Coded::new(plinth_core::msg::Code::Internal).with("detail", message)))]
    }

    fn start(&mut self, out: &mut Vec<Bytes>) {
        if self.started {
            return;
        }
        self.started = true;
        out.push(sse(
            "message_start",
            json!({"type": "message_start", "message": {
                "id": msg_id(self.id.as_deref()), "type": "message", "role": "assistant",
                "model": self.model, "content": [], "stop_reason": null, "stop_sequence": null,
                "usage": {"input_tokens": 0, "output_tokens": 0}
            }}),
        ));
        out.push(sse("ping", json!({"type": "ping"})));
    }

    fn close_text(&mut self, out: &mut Vec<Bytes>) {
        if let Some(i) = self.text_block.take() {
            out.push(sse("content_block_stop", json!({"type": "content_block_stop", "index": i})));
        }
    }

    fn close_thinking(&mut self, out: &mut Vec<Bytes>) {
        if let Some(i) = self.thinking_block.take() {
            out.push(sse("content_block_stop", json!({"type": "content_block_stop", "index": i})));
        }
    }

    fn close_tool(&mut self, out: &mut Vec<Bytes>) {
        if let Some((_, i)) = self.tool_block.take() {
            out.push(sse("content_block_stop", json!({"type": "content_block_stop", "index": i})));
        }
    }

    fn on_data(&mut self, data: &str, out: &mut Vec<Bytes>) {
        if self.finished {
            return;
        }
        if data == "[DONE]" {
            self.close(out);
            return;
        }
        let Ok(v) = serde_json::from_str::<Value>(data) else { return };
        if self.id.is_none() {
            self.id = v.get("id").and_then(Value::as_str).map(String::from);
        }
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.input_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(self.input_tokens);
            self.output_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(self.output_tokens);
        }
        let choice = v.pointer("/choices/0");
        if let Some(f) = choice.and_then(|c| c.get("finish_reason")).and_then(Value::as_str) {
            self.finish_reason = Some(f.to_string());
        }
        let Some(delta) = choice.and_then(|c| c.get("delta")) else { return };
        // A reasoning model's thinking: a `thinking` block with `thinking_delta` events, before (or instead of) text.
        if let Some(r) = delta.get("reasoning_content").and_then(Value::as_str).filter(|r| !r.is_empty()) {
            self.start(out);
            self.close_text(out);
            self.close_tool(out);
            let i = match self.thinking_block {
                Some(i) => i,
                None => {
                    let i = self.next_index;
                    self.next_index += 1;
                    self.thinking_block = Some(i);
                    out.push(sse("content_block_start", json!({"type": "content_block_start", "index": i, "content_block": {"type": "thinking", "thinking": ""}})));
                    i
                }
            };
            out.push(sse("content_block_delta", json!({"type": "content_block_delta", "index": i, "delta": {"type": "thinking_delta", "thinking": r}})));
        }
        if let Some(t) = delta.get("content").and_then(Value::as_str).filter(|t| !t.is_empty()) {
            self.start(out);
            self.close_thinking(out);
            self.close_tool(out);
            let i = match self.text_block {
                Some(i) => i,
                None => {
                    let i = self.next_index;
                    self.next_index += 1;
                    self.text_block = Some(i);
                    out.push(sse("content_block_start", json!({"type": "content_block_start", "index": i, "content_block": {"type": "text", "text": ""}})));
                    i
                }
            };
            out.push(sse("content_block_delta", json!({"type": "content_block_delta", "index": i, "delta": {"type": "text_delta", "text": t}})));
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for c in calls {
                let oi = c.get("index").and_then(Value::as_u64).unwrap_or(0);
                self.start(out);
                if self.tool_block.map(|(o, _)| o) != Some(oi) {
                    self.close_thinking(out);
                    self.close_text(out);
                    self.close_tool(out);
                    let i = self.next_index;
                    self.next_index += 1;
                    self.tool_block = Some((oi, i));
                    out.push(sse("content_block_start", json!({
                        "type": "content_block_start", "index": i,
                        "content_block": {
                            "type": "tool_use",
                            "id": c.get("id").and_then(Value::as_str).unwrap_or(""),
                            "name": c.pointer("/function/name").and_then(Value::as_str).unwrap_or(""),
                            "input": {}
                        }
                    })));
                }
                if let (Some((_, i)), Some(args)) = (self.tool_block, c.pointer("/function/arguments").and_then(Value::as_str)) {
                    if !args.is_empty() {
                        out.push(sse("content_block_delta", json!({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": args}})));
                    }
                }
            }
        }
    }

    fn close(&mut self, out: &mut Vec<Bytes>) {
        if self.finished {
            return;
        }
        self.finished = true;
        self.start(out);
        self.close_thinking(out);
        self.close_text(out);
        self.close_tool(out);
        out.push(sse("message_delta", json!({
            "type": "message_delta",
            "delta": {"stop_reason": stop_reason(self.finish_reason.as_deref()), "stop_sequence": null},
            "usage": {"input_tokens": self.input_tokens, "output_tokens": self.output_tokens}
        })));
        out.push(sse("message_stop", json!({"type": "message_stop"})));
    }
}

/// Position of the first blank line ending an SSE event, and the separator length.
fn find_event_end(b: &[u8]) -> Option<(usize, usize)> {
    (0..b.len().saturating_sub(1)).find_map(|i| {
        if b[i] == b'\n' && b[i + 1] == b'\n' {
            Some((i, 2))
        } else if b[i] == b'\r' && b.get(i + 1..i + 4) == Some(b"\n\r\n") {
            Some((i, 4))
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_maps_system_text_images_tools_and_stop() {
        let req = json!({
            "model": "claude-x", "max_tokens": 64, "stream": true, "stop_sequences": ["END"],
            "system": [{"type": "text", "text": "Be brief."}],
            "temperature": 0.2,
            "tools": [{"name": "get_time", "description": "time", "input_schema": {"type": "object", "properties": {}}}],
            "tool_choice": {"type": "any"},
            "messages": [
                {"role": "user", "content": [
                    {"type": "text", "text": "hi"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}
                ]},
                {"role": "assistant", "content": [
                    {"type": "text", "text": "calling"},
                    {"type": "tool_use", "id": "tu_1", "name": "get_time", "input": {"tz": "UTC"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "tu_1", "content": [{"type": "text", "text": "12:00"}]},
                    {"type": "text", "text": "thanks"}
                ]}
            ]
        });
        let c = to_chat_request(&req, "alias").unwrap();
        assert_eq!(c["model"], "alias");
        assert_eq!(c["max_tokens"], 64);
        assert_eq!(c["stop"], json!(["END"]));
        assert_eq!(c["stream_options"]["include_usage"], true);
        assert_eq!(c["tool_choice"], "required");
        assert_eq!(c["tools"][0]["function"]["name"], "get_time");
        let m = c["messages"].as_array().unwrap();
        assert_eq!(m[0], json!({"role": "system", "content": "Be brief."}));
        assert_eq!(m[1]["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
        assert_eq!(m[2]["tool_calls"][0]["function"]["arguments"], "{\"tz\":\"UTC\"}");
        // tool result becomes a tool message that comes before the user's follow-up text
        assert_eq!(m[3], json!({"role": "tool", "tool_call_id": "tu_1", "content": "12:00"}));
        assert_eq!(m[4], json!({"role": "user", "content": "thanks"}));
    }

    #[test]
    fn bad_requests_are_reported() {
        assert!(to_chat_request(&json!([]), "a").is_err());
        assert!(to_chat_request(&json!({"messages": [{"role": "system", "content": "x"}]}), "a").is_err());
    }

    #[test]
    fn response_maps_text_tool_calls_usage_and_stop_reason() {
        let r = json!({"id": "chatcmpl-9", "choices": [{"finish_reason": "tool_calls", "message": {
            "role": "assistant", "content": "ok",
            "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "f", "arguments": "{\"a\":1}"}}]
        }}], "usage": {"prompt_tokens": 5, "completion_tokens": 7}});
        let m = to_message(&r, "claude-x");
        assert_eq!(m["id"], "msg_9");
        assert_eq!(m["model"], "claude-x");
        assert_eq!(m["stop_reason"], "tool_use");
        assert_eq!(m["content"][0]["text"], "ok");
        assert_eq!(m["content"][1]["input"]["a"], 1);
        assert_eq!(m["usage"], json!({"input_tokens": 5, "output_tokens": 7}));
        let len = json!({"choices": [{"finish_reason": "length", "message": {"content": "x"}}]});
        assert_eq!(to_message(&len, "m")["stop_reason"], "max_tokens");
    }

    #[test]
    fn response_maps_reasoning_to_a_thinking_block_before_the_text() {
        let r = json!({"id": "chatcmpl-2", "choices": [{"finish_reason": "stop", "message": {
            "role": "assistant", "content": "The answer.", "reasoning_content": "Let me think."
        }}], "usage": {"prompt_tokens": 4, "completion_tokens": 9}});
        let m = to_message(&r, "claude-x");
        assert_eq!(m["content"], json!([
            {"type": "thinking", "thinking": "Let me think."},
            {"type": "text", "text": "The answer."}
        ]), "{m}");
        // reasoning only: the thinking block is the content; no empty text block is invented
        let r = json!({"choices": [{"message": {"content": "", "reasoning_content": "thinking..."}}]});
        let m = to_message(&r, "m");
        assert_eq!(m["content"], json!([{"type": "thinking", "thinking": "thinking..."}]), "{m}");
        // and tool calls are never dropped because reasoning came with them
        let r = json!({"choices": [{"message": {"content": "ok", "reasoning_content": "hm",
            "tool_calls": [{"id": "c1", "function": {"name": "f", "arguments": "{}"}}]}}]});
        let m = to_message(&r, "m");
        let kinds: Vec<&str> = m["content"].as_array().unwrap().iter().filter_map(|b| b["type"].as_str()).collect();
        assert_eq!(kinds, ["thinking", "text", "tool_use"], "{m}");
        // no reasoning at all: the answer is exactly what it was before
        let r = json!({"choices": [{"message": {"content": "ok"}}]});
        assert_eq!(to_message(&r, "m")["content"], json!([{"type": "text", "text": "ok"}]));
    }

    fn events(chunks: &[&str]) -> Vec<(String, Value)> {
        let mut t = StreamTranslator::new("claude-x");
        let mut all: Vec<Bytes> = Vec::new();
        for c in chunks {
            all.extend(t.push(c.as_bytes()));
        }
        all.extend(t.finish());
        all.iter()
            .map(|b| {
                let s = String::from_utf8_lossy(b).into_owned();
                let (e, d) = s.trim().split_once("\ndata: ").unwrap();
                (e.trim_start_matches("event: ").to_string(), serde_json::from_str(d).unwrap())
            })
            .collect()
    }

    #[test]
    fn stream_text_is_translated_in_order_and_survives_split_chunks() {
        let a = "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":\"\"}}]}\n\n";
        let b = "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"con";
        let c = "tent\":\"lo\"}}]}\n\ndata: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n";
        let d = "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\ndata: [DONE]\n\n";
        let ev = events(&[a, b, c, d]);
        let names: Vec<&str> = ev.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["message_start", "ping", "content_block_start", "content_block_delta", "content_block_delta", "content_block_stop", "message_delta", "message_stop"]
        );
        assert_eq!(ev[3].1["delta"]["text"], "Hel");
        assert_eq!(ev[4].1["delta"]["text"], "lo");
        assert_eq!(ev[6].1["delta"]["stop_reason"], "end_turn");
        assert_eq!(ev[6].1["usage"]["output_tokens"], 2);
        assert_eq!(ev[0].1["message"]["id"], "msg_1");
    }

    #[test]
    fn stream_tool_calls_become_tool_use_blocks() {
        let c1 = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"f\",\"arguments\":\"\"}}]}}]}\n\n";
        let c2 = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"a\\\":1}\"}}]}}]}\n\n";
        let c3 = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\ndata: [DONE]\n\n";
        let ev = events(&[c1, c2, c3]);
        let start = ev.iter().find(|(n, _)| n == "content_block_start").unwrap();
        assert_eq!(start.1["content_block"]["type"], "tool_use");
        assert_eq!(start.1["content_block"]["name"], "f");
        let d = ev.iter().find(|(n, _)| n == "content_block_delta").unwrap();
        assert_eq!(d.1["delta"]["partial_json"], "{\"a\":1}");
        let md = ev.iter().find(|(n, _)| n == "message_delta").unwrap();
        assert_eq!(md.1["delta"]["stop_reason"], "tool_use");
    }

    #[test]
    fn stream_reasoning_becomes_a_thinking_block_that_closes_before_the_text() {
        let r1 = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Let me \"}}]}\n\n";
        let r2 = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"think.\"}}]}\n\n";
        let t1 = "data: {\"choices\":[{\"delta\":{\"content\":\"Hello\"}}]}\n\n";
        let ev = events(&[r1, r2, t1, "data: [DONE]\n\n"]);
        let names: Vec<&str> = ev.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "message_start", "ping",
                "content_block_start", "content_block_delta", "content_block_delta", "content_block_stop",
                "content_block_start", "content_block_delta", "content_block_stop",
                "message_delta", "message_stop",
            ],
            "{names:?}"
        );
        // the thinking block is index 0 and is opened with `thinking`, the text block index 1 with `text`
        assert_eq!(ev[2].1["index"], 0);
        assert_eq!(ev[2].1["content_block"], json!({"type": "thinking", "thinking": ""}));
        assert_eq!(ev[3].1["delta"], json!({"type": "thinking_delta", "thinking": "Let me "}));
        assert_eq!(ev[4].1["delta"], json!({"type": "thinking_delta", "thinking": "think."}));
        assert_eq!(ev[5].1, json!({"type": "content_block_stop", "index": 0}), "the thinking block is closed before the text opens");
        assert_eq!(ev[6].1["index"], 1);
        assert_eq!(ev[6].1["content_block"], json!({"type": "text", "text": ""}));
        assert_eq!(ev[7].1["delta"], json!({"type": "text_delta", "text": "Hello"}));
        assert_eq!(ev[8].1, json!({"type": "content_block_stop", "index": 1}));
    }

    #[test]
    fn a_reasoning_only_stream_closes_cleanly() {
        // no text ever arrives: the stream ends on the open thinking block, which still has to be stopped
        let ev = events(&["data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"thinking\"},\"finish_reason\":\"length\"}]}\n\n"]);
        let names: Vec<&str> = ev.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            ["message_start", "ping", "content_block_start", "content_block_delta", "content_block_stop", "message_delta", "message_stop"],
            "{names:?}"
        );
        assert_eq!(ev[2].1["content_block"], json!({"type": "thinking", "thinking": ""}));
        assert_eq!(ev[3].1["delta"], json!({"type": "thinking_delta", "thinking": "thinking"}));
        assert_eq!(ev[4].1, json!({"type": "content_block_stop", "index": 0}));
        assert_eq!(ev[5].1["delta"]["stop_reason"], "max_tokens");
    }

    #[test]
    fn stream_without_done_is_still_closed_by_finish() {
        let ev = events(&["data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n"]);
        assert_eq!(ev.last().unwrap().0, "message_stop");
    }

    #[test]
    fn crlf_separators_work() {
        let ev = events(&["data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\r\n\r\ndata: [DONE]\r\n\r\n"]);
        assert!(ev.iter().any(|(n, _)| n == "content_block_delta"));
    }
}
