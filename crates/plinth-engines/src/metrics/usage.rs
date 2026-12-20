//! Reads token counts and speeds out of an engine's answer while it streams through the gateway.
//!
//! * llama.cpp puts `usage` (prompt, completion, cached tokens) and `timings` (prompt and predicted
//!   tokens, milliseconds, tokens per second) in a non-streaming answer, and `timings` in the last
//!   SSE chunk of a streaming one; both are used as they are.
//! * Anthropic-style answers carry `usage.input_tokens` / `output_tokens` (streaming: in
//!   `message_start` and `message_delta`).
//! * OpenAI Responses streaming carries generated text in `response.output_text.delta` string
//!   deltas and final usage nested under `response.completed.response.usage`.
//! * When an engine reports nothing, the counts are estimated (about four characters per token) and
//!   the record says so.
//!
//! Nothing here keeps prompt or answer text: only counts, lengths and times.

use std::collections::VecDeque;
use std::time::Instant;

use serde_json::Value;

use super::types::{RequestRecord, RequestResult};

/// Largest non-streaming answer that is kept in memory to read its `usage`. A bigger one (an
/// embeddings batch) is passed through and its counts are estimated.
const MAX_JSON_BYTES: usize = 8 << 20;
/// Longest SSE line that is parsed.
const MAX_LINE_BYTES: usize = 1 << 20;
/// The live decode speed is the rate over this many milliseconds.
pub const LIVE_WINDOW_MS: u64 = 2000;
/// Points of the live window are kept this long.
const LIVE_KEEP_MS: u64 = 6000;

/// A look at a request that is still running.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveSnapshot {
    pub text_frames: u64,
    pub first_token_ms: Option<u64>,
    pub decode_tps: Option<f64>,
    /// What the engine has said so far (llama.cpp says nothing before the end).
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Usage {
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub prompt_ms: Option<f64>,
    pub predicted_ms: Option<f64>,
    pub prefill_tps: Option<f64>,
    pub decode_tps: Option<f64>,
    /// `timings` was present.
    pub has_timings: bool,
}

impl Usage {
    fn merge(&mut self, v: &Value) {
        // OpenAI chat / completions / embeddings, llama.cpp
        if let Some(u) = v.get("usage").filter(|u| u.is_object()) {
            self.merge_usage(u);
        }
        // Anthropic streaming: message_start { message: { usage } }
        if let Some(u) = v.pointer("/message/usage").filter(|u| u.is_object()) {
            self.merge_usage(u);
        }
        // OpenAI Responses streaming: response.completed { response: { usage } }
        if let Some(u) = v.pointer("/response/usage").filter(|u| u.is_object()) {
            self.merge_usage(u);
        }
        if let Some(t) = v.get("timings").filter(|t| t.is_object()) {
            self.merge_timings(t);
        }
    }

    fn merge_usage(&mut self, u: &Value) {
        let n = |k: &str| u.get(k).and_then(Value::as_u64);
        if let Some(p) = n("prompt_tokens").or_else(|| n("input_tokens")) {
            // Anthropic reports 0 before the engine has counted; keep a real value if we have one
            if p > 0 || self.prompt_tokens.is_none() {
                self.prompt_tokens = Some(p);
            }
        }
        if let Some(c) = n("completion_tokens").or_else(|| n("output_tokens")) {
            if c > 0 || self.completion_tokens.is_none() {
                self.completion_tokens = Some(c);
            }
        }
        if let Some(c) = u
            .pointer("/prompt_tokens_details/cached_tokens")
            .and_then(Value::as_u64)
            .or_else(|| u.pointer("/input_tokens_details/cached_tokens").and_then(Value::as_u64))
            .or_else(|| n("cache_read_input_tokens"))
        {
            self.cached_tokens = Some(c);
        }
    }

    fn merge_timings(&mut self, t: &Value) {
        let f = |k: &str| t.get(k).and_then(Value::as_f64);
        self.has_timings = true;
        let (pn, cn) = (t.get("prompt_n").and_then(Value::as_u64), t.get("cache_n").and_then(Value::as_u64));
        self.prompt_ms = f("prompt_ms").or(self.prompt_ms);
        self.predicted_ms = f("predicted_ms").or(self.predicted_ms);
        self.prefill_tps = f("prompt_per_second").filter(|v| v.is_finite() && *v > 0.0).or(self.prefill_tps);
        self.decode_tps = f("predicted_per_second").filter(|v| v.is_finite() && *v > 0.0).or(self.decode_tps);
        // llama.cpp's final streaming chunk has no `usage`: rebuild the counts from timings
        if self.prompt_tokens.is_none() {
            if let Some(p) = pn {
                self.prompt_tokens = Some(p + cn.unwrap_or(0));
            }
        }
        if self.cached_tokens.is_none() {
            self.cached_tokens = cn;
        }
        if self.completion_tokens.is_none() {
            self.completion_tokens = t.get("predicted_n").and_then(Value::as_u64);
        }
    }
}

/// What the answer's JSON says about generated text, for the first-token time and for estimates.
fn delta_text_len(v: &Value) -> usize {
    let s = |p: &str| v.pointer(p).and_then(Value::as_str).map_or(0, str::len);
    let mut n = s("/choices/0/delta/content")
        + s("/choices/0/delta/reasoning_content")
        + s("/choices/0/text")
        + s("/delta/text")
        + s("/delta/thinking");
    if v.get("type").and_then(Value::as_str) == Some("response.output_text.delta") {
        n += v.get("delta").and_then(Value::as_str).map_or(0, str::len);
    }
    n
}

fn full_text_len(v: &Value) -> usize {
    let s = |p: &str| v.pointer(p).and_then(Value::as_str).map_or(0, str::len);
    let mut n = s("/choices/0/message/content") + s("/choices/0/message/reasoning_content") + s("/choices/0/text");
    if let Some(parts) = v.get("content").and_then(Value::as_array) {
        n += parts.iter().filter_map(|p| p.get("text").and_then(Value::as_str)).map(str::len).sum::<usize>();
    }
    if let Some(items) = v.get("output").and_then(Value::as_array) {
        for item in items {
            if item.get("type").and_then(Value::as_str) != Some("message") {
                continue;
            }
            if let Some(parts) = item.get("content").and_then(Value::as_array) {
                n += parts
                    .iter()
                    .filter(|p| p.get("type").and_then(Value::as_str) == Some("output_text"))
                    .filter_map(|p| p.get("text").and_then(Value::as_str))
                    .map(str::len)
                    .sum::<usize>();
            }
        }
    }
    n
}

/// Collects what flows through the gateway for one request.
pub struct UsageTap {
    stream: bool,
    started: Instant,
    json: Vec<u8>,
    json_overflow: bool,
    line: Vec<u8>,
    pub usage: Usage,
    pub first_token_ms: Option<u64>,
    /// Characters of generated text seen (counted, not kept).
    pub text_chars: u64,
    /// A frame that was parsed, so we know the stream really was SSE.
    pub frames: u32,
    /// Frames that carried generated text. llama.cpp sends one per token (speculative decoding can put several tokens in one).
    pub text_frames: u64,
    /// (ms since the request started, text_frames so far), thinned to one point per 20 ms and kept for the last
    /// [LIVE_KEEP_MS], for the live speed.
    points: VecDeque<(u64, u64)>,
}

impl UsageTap {
    pub fn new(stream: bool, started: Instant) -> Self {
        Self { stream, started, json: Vec::new(), json_overflow: false, line: Vec::new(), usage: Usage::default(), first_token_ms: None, text_chars: 0, frames: 0, text_frames: 0, points: VecDeque::new() }
    }

    pub fn push(&mut self, chunk: &[u8]) {
        if self.stream {
            for &b in chunk {
                if b == b'\n' {
                    let line = std::mem::take(&mut self.line);
                    self.sse_line(&line);
                } else if self.line.len() < MAX_LINE_BYTES {
                    self.line.push(b);
                }
            }
        } else if !self.json_overflow {
            if self.json.len() + chunk.len() > MAX_JSON_BYTES {
                self.json_overflow = true;
                self.json = Vec::new();
            } else {
                self.json.extend_from_slice(chunk);
            }
        }
    }

    fn sse_line(&mut self, line: &[u8]) {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let Some(data) = line.strip_prefix(b"data:") else { return };
        let data = data.trim_ascii_start();
        if data.is_empty() || data == b"[DONE]" {
            return;
        }
        let Ok(v) = serde_json::from_slice::<Value>(data) else { return };
        self.frames += 1;
        let n = delta_text_len(&v);
        if n > 0 {
            self.text_chars += n as u64;
            self.text_frames += 1;
            let now = self.started.elapsed().as_millis() as u64;
            if self.first_token_ms.is_none() {
                self.first_token_ms = Some(now);
            }
            let thin = self.points.len() > 1 && self.points.back().is_some_and(|l| now.saturating_sub(l.0) < 20);
            if thin {
                *self.points.back_mut().unwrap() = (now, self.text_frames);
            } else {
                self.points.push_back((now, self.text_frames));
            }
            while self.points.front().is_some_and(|p| now.saturating_sub(p.0) > LIVE_KEEP_MS) && self.points.len() > 2 {
                self.points.pop_front();
            }
        }
        self.usage.merge(&v);
    }

    /// What this request is doing now, for the live view.
    pub fn live(&self) -> LiveSnapshot {
        let now = self.started.elapsed().as_millis() as u64;
        LiveSnapshot { text_frames: self.text_frames, first_token_ms: self.first_token_ms, decode_tps: self.live_decode_tps(now), prompt_tokens: self.usage.prompt_tokens, completion_tokens: self.usage.completion_tokens }
    }

    /// Tokens per second over the last [`LIVE_WINDOW_MS`] (or since the first token when that is shorter). `None`
    /// until at least 100 ms and two chunks of text are behind us. A stalled stream makes it fall, because `now` keeps moving.
    fn live_decode_tps(&self, now: u64) -> Option<f64> {
        let first = self.first_token_ms?;
        if self.text_frames < 2 {
            return None;
        }
        let from = first.max(now.saturating_sub(LIVE_WINDOW_MS));
        // the newest point at or before the start of the window; the first token itself counts as the starting point
        let (t0, n0) = self.points.iter().rev().find(|p| p.0 <= from).copied().unwrap_or_else(|| self.points.front().copied().unwrap_or((first, 1)));
        let dt = now.saturating_sub(t0);
        let dn = self.text_frames.saturating_sub(n0);
        (dt >= 100 && dn >= 1).then(|| dn as f64 * 1000.0 / dt as f64)
    }

    /// Call once when the answer is complete.
    pub fn finish(&mut self) {
        if self.stream {
            if !self.line.is_empty() {
                let line = std::mem::take(&mut self.line);
                self.sse_line(&line);
            }
        } else if !self.json.is_empty() {
            if let Ok(v) = serde_json::from_slice::<Value>(&self.json) {
                self.usage.merge(&v);
                self.text_chars = full_text_len(&v) as u64;
            }
            self.json = Vec::new();
        }
    }
}

/// Characters of prompt text in a request body: every string under `content`, `text`, `prompt`,
/// `system` and `input`, without images and other data. Used only when the engine reports no count.
pub fn prompt_chars(v: &Value) -> usize {
    fn walk(v: &Value, key: Option<&str>, n: &mut usize) {
        match v {
            Value::String(s) if matches!(key, Some("content" | "text" | "prompt" | "system" | "input")) => *n += s.len(),
            Value::Array(a) => a.iter().for_each(|x| walk(x, key, n)),
            Value::Object(o) => {
                for (k, x) in o {
                    if matches!(k.as_str(), "image_url" | "source" | "data" | "url" | "image") {
                        continue;
                    }
                    walk(x, Some(k), n);
                }
            }
            _ => {}
        }
    }
    let mut n = 0;
    walk(v, None, &mut n);
    n
}

pub fn estimate_tokens(chars: u64) -> u64 {
    chars.div_ceil(4)
}

/// Fills the token, speed and time-to-first-token fields of `rec` from what the tap saw.
/// `prompt_chars` is the size of the request's text (0 when unknown).
pub fn fill_record(rec: &mut RequestRecord, tap: &UsageTap, prompt_chars: u64) {
    let u = &tap.usage;
    // A request the client cancelled still has the tokens it produced until then; one the engine refused has none.
    let counted = rec.status < 400 || rec.result == RequestResult::Cancelled;
    // Speeds are only worked out for answers that were delivered whole.
    let ok = rec.status < 400 && rec.result == RequestResult::Ok;
    rec.prompt_tokens = u.prompt_tokens;
    rec.completion_tokens = u.completion_tokens;
    rec.cached_tokens = u.cached_tokens;
    if counted && rec.prompt_tokens.is_none() && prompt_chars > 0 {
        rec.prompt_tokens = Some(estimate_tokens(prompt_chars));
        rec.tokens_estimated = true;
    }
    if counted && rec.completion_tokens.is_none() && tap.text_chars > 0 && !rec.path.ends_with("/embeddings") {
        rec.completion_tokens = Some(estimate_tokens(tap.text_chars));
        rec.tokens_estimated = true;
    }
    // time to first token
    if rec.stream {
        if let Some(ms) = tap.first_token_ms {
            rec.ttft_ms = Some(ms);
            rec.ttft_source = Some("measured".into());
        }
    } else if let Some(ms) = u.prompt_ms {
        // the engine's prompt time is the closest it reports to "first token" for a plain answer
        rec.ttft_ms = Some(ms.round() as u64);
        rec.ttft_source = Some("engine".into());
    }
    // speeds
    if u.has_timings && (u.prefill_tps.is_some() || u.decode_tps.is_some()) {
        rec.prefill_tps = u.prefill_tps;
        rec.decode_tps = u.decode_tps;
        rec.speed_source = Some("engine".into());
    } else if ok {
        let secs = |ms: u64| ms as f64 / 1000.0;
        if let Some(c) = rec.completion_tokens.filter(|c| *c > 0) {
            let gen_ms = match rec.ttft_ms {
                Some(t) if rec.stream && rec.total_ms > t => rec.total_ms - t,
                _ => rec.total_ms,
            };
            if gen_ms > 0 {
                rec.decode_tps = Some(c as f64 / secs(gen_ms));
            }
        }
        if let (Some(p), Some(t)) = (rec.prompt_tokens, rec.ttft_ms) {
            if t > 0 && rec.stream {
                rec.prefill_tps = Some(p as f64 / secs(t));
            }
        }
        if rec.decode_tps.is_some() || rec.prefill_tps.is_some() {
            rec.speed_source = Some("estimated".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tap(stream: bool) -> UsageTap {
        UsageTap::new(stream, Instant::now())
    }

    fn feed_chunks(t: &mut UsageTap, bytes: &[u8], chunk: usize) {
        for part in bytes.chunks(chunk) {
            t.push(part);
        }
        t.finish();
    }

    fn sse_json(data: serde_json::Value) -> String {
        let kind = data.get("type").and_then(serde_json::Value::as_str).unwrap_or("message").to_string();
        format!("event: {kind}\ndata: {data}\n\n")
    }

    #[test]
    fn llama_cpp_plain_answer_gives_usage_and_timings() {
        let body = r#"{"choices":[{"message":{"role":"assistant","content":"Hello."}}],"usage":{"completion_tokens":3,"prompt_tokens":36,"total_tokens":39,"prompt_tokens_details":{"cached_tokens":4}},
            "timings":{"cache_n":4,"prompt_n":32,"prompt_ms":270.0,"prompt_per_second":133.2,"predicted_n":3,"predicted_ms":34.5,"predicted_per_second":57.8}}"#;
        let mut t = tap(false);
        let (a, b) = body.as_bytes().split_at(40);
        t.push(a);
        t.push(b);
        t.finish();
        let mut r = RequestRecord { status: 200, total_ms: 400, path: "/v1/chat/completions".into(), ..Default::default() };
        fill_record(&mut r, &t, 100);
        assert_eq!((r.prompt_tokens, r.completion_tokens, r.cached_tokens), (Some(36), Some(3), Some(4)));
        assert!(!r.tokens_estimated);
        assert_eq!((r.prefill_tps, r.decode_tps), (Some(133.2), Some(57.8)));
        assert_eq!((r.ttft_ms, r.ttft_source.as_deref(), r.speed_source.as_deref()), (Some(270), Some("engine"), Some("engine")));
    }

    #[test]
    fn llama_cpp_stream_takes_counts_from_the_last_chunks_timings() {
        let sse = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\",\"content\":null}}]}\n\n\
                   data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n\
                   data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n\
                   data: {\"choices\":[{\"finish_reason\":\"stop\",\"delta\":{}}],\"timings\":{\"cache_n\":32,\"prompt_n\":4,\"prompt_ms\":16.5,\"prompt_per_second\":241.8,\"predicted_n\":2,\"predicted_ms\":9.4,\"predicted_per_second\":106.3}}\n\n\
                   data: [DONE]\n\n";
        let mut t = tap(true);
        for c in sse.as_bytes().chunks(17) {
            t.push(c);
        }
        t.finish();
        assert_eq!(t.frames, 4);
        assert!(t.first_token_ms.is_some());
        let mut r = RequestRecord { status: 200, stream: true, total_ms: 50, path: "/v1/chat/completions".into(), ..Default::default() };
        fill_record(&mut r, &t, 0);
        assert_eq!((r.prompt_tokens, r.completion_tokens, r.cached_tokens), (Some(36), Some(2), Some(32)));
        assert!(!r.tokens_estimated);
        assert_eq!(r.decode_tps, Some(106.3));
        assert_eq!(r.ttft_source.as_deref(), Some("measured"));
    }

    #[test]
    fn anthropic_native_usage_is_read_from_both_events() {
        let sse = "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":12,\"output_tokens\":0}}}\n\n\
                   event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n\
                   event: message_delta\ndata: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":7}}\n\n";
        let mut t = tap(true);
        t.push(sse.as_bytes());
        t.finish();
        assert_eq!((t.usage.prompt_tokens, t.usage.completion_tokens), (Some(12), Some(7)));
        assert!(t.first_token_ms.is_some());
        let mut r = RequestRecord { status: 200, stream: true, total_ms: 1000, path: "/v1/messages".into(), ..Default::default() };
        fill_record(&mut r, &t, 0);
        assert_eq!(r.speed_source.as_deref(), Some("estimated"), "no timings: the speed is derived from counts and wall time");
        assert!(r.decode_tps.unwrap() > 0.0);
    }

    #[test]
    fn missing_counts_are_estimated_and_flagged() {
        let mut t = tap(false);
        t.push(br#"{"choices":[{"message":{"content":"twelve chars"}}]}"#);
        t.finish();
        let req = json!({"model":"m","messages":[{"role":"user","content":"a".repeat(40)},{"role":"user","content":[{"type":"text","text":"b".repeat(20)},{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}}]}]});
        let chars = prompt_chars(&req);
        assert_eq!(chars, 60, "images are not counted");
        let mut r = RequestRecord { status: 200, total_ms: 500, path: "/v1/chat/completions".into(), ..Default::default() };
        fill_record(&mut r, &t, chars as u64);
        assert!(r.tokens_estimated);
        assert_eq!((r.prompt_tokens, r.completion_tokens), (Some(15), Some(3)));
        assert_eq!(r.speed_source.as_deref(), Some("estimated"));
    }

    #[test]
    fn responses_non_streaming_estimates_only_visible_output_text() {
        let body = json!({
            "object": "response",
            "status": "completed",
            "output": [
                {
                    "type": "reasoning",
                    "id": "rs_1",
                    "summary": [{"type": "summary_text", "text": "summary-must-not-count"}],
                    "content": [{"type": "reasoning_text", "text": "reasoning-text-must-not-count"}]
                },
                {
                    "type": "function_call",
                    "id": "fc_1",
                    "name": "lookup",
                    "arguments": "{\"query\":\"must-not-count\"}"
                },
                {
                    "type": "message",
                    "id": "msg_1",
                    "role": "assistant",
                    "content": [{"type": "output_text", "text": "answer", "annotations": []}]
                }
            ]
        })
        .to_string();
        let mut t = tap(false);
        feed_chunks(&mut t, body.as_bytes(), 7);
        let mut r = RequestRecord { status: 200, total_ms: 100, path: "/v1/responses".into(), ..Default::default() };
        fill_record(&mut r, &t, 0);
        assert_eq!(t.text_chars, 6, "only the message output_text bytes count");
        assert_eq!(r.completion_tokens, Some(2), "6 visible bytes estimate to 2 tokens: {r:?}");
        assert!(r.tokens_estimated);
        assert_eq!(r.decode_tps, Some(20.0), "speed uses only visible output tokens");
    }

    #[test]
    fn responses_non_streaming_without_visible_text_does_not_estimate() {
        for body in [
            json!({"output": [{"type": "reasoning", "content": [{"type": "reasoning_text", "text": "only reasoning"}]}]}),
            json!({"output": [{"type": "function_call", "arguments": "{\"x\":1}"}]}),
            json!({"output": [{"type": "message", "content": [{"type": "reasoning_text", "text": "hidden part"}]}]}),
            json!({"output": [{"type": "message", "content": [{"type": "refusal", "refusal": "no thanks"}]}]}),
            json!({"output": []}),
        ] {
            let mut t = tap(false);
            feed_chunks(&mut t, body.to_string().as_bytes(), 5);
            let mut r = RequestRecord { status: 200, total_ms: 100, path: "/v1/responses".into(), ..Default::default() };
            fill_record(&mut r, &t, 0);
            assert_eq!(t.text_chars, 0, "non-visible output must not count: {body}");
            assert_eq!(r.completion_tokens, None, "no visible text, no estimate: {r:?}");
            assert!(r.decode_tps.is_none());
            assert!(!r.tokens_estimated);
        }
    }

    #[test]
    fn responses_non_streaming_authoritative_usage_is_preserved() {
        let body = json!({
            "output": [
                {"type": "reasoning", "content": [{"type": "reasoning_text", "text": "reasoning-text-must-not-count"}]},
                {"type": "message", "content": [{"type": "output_text", "text": "answer"}]}
            ],
            "usage": {
                "input_tokens": 20,
                "output_tokens": 7,
                "input_tokens_details": {"cached_tokens": 3}
            }
        })
        .to_string();
        let mut t = tap(false);
        feed_chunks(&mut t, body.as_bytes(), 5);
        let mut r = RequestRecord { status: 200, total_ms: 100, path: "/v1/responses".into(), ..Default::default() };
        fill_record(&mut r, &t, 0);
        assert_eq!((r.prompt_tokens, r.completion_tokens, r.cached_tokens), (Some(20), Some(7), Some(3)));
        assert!(!r.tokens_estimated);
        assert_eq!(r.decode_tps, Some(70.0), "speed comes from authoritative output_tokens");
        assert_eq!(t.text_chars, 6, "visible text length reflects only output_text");
    }

    #[test]
    fn responses_streaming_done_and_duplicate_completed_do_not_recount_or_move_first_text() {
        let completed = json!({
            "type": "response.completed",
            "response": {
                "output": [{"type": "message", "content": [{"type": "output_text", "text": "abcdefgh"}]}],
                "usage": {
                    "input_tokens": 11,
                    "output_tokens": 7,
                    "input_tokens_details": {"cached_tokens": 2}
                }
            }
        });
        let pre = format!(
            "{}{}",
            sse_json(json!({"type": "response.reasoning_text.delta", "delta": "thinking-must-not-count"})),
            sse_json(json!({"type": "response.function_call_arguments.delta", "delta": "{\"x\":1}"}))
        );
        let mut t = tap(true);
        for part in pre.as_bytes().chunks(11) {
            t.push(part);
        }
        assert_eq!(t.text_chars, 0);
        assert_eq!(t.text_frames, 0);
        assert!(t.first_token_ms.is_none(), "reasoning and tool deltas must not claim first text");
        let delta = sse_json(json!({"type": "response.output_text.delta", "delta": "abcd"}));
        for part in delta.as_bytes().chunks(5) {
            t.push(part);
        }
        let first = t.first_token_ms.expect("real output_text.delta sets first token");
        assert_eq!((t.text_chars, t.text_frames), (4, 1));
        let done = sse_json(json!({"type": "response.output_text.done", "text": "abcdefgh"}));
        for part in done.as_bytes().chunks(3) {
            t.push(part);
        }
        assert_eq!((t.text_chars, t.text_frames, t.first_token_ms), (4, 1, Some(first)));
        let completions = format!("{}{}", sse_json(completed.clone()), sse_json(completed));
        for part in completions.as_bytes().chunks(7) {
            t.push(part);
        }
        t.finish();
        assert_eq!((t.text_chars, t.text_frames, t.first_token_ms), (4, 1, Some(first)), "done and completed must not recount text or move first token");
        assert_eq!(t.frames, 6);
        let mut r = RequestRecord { status: 200, stream: true, total_ms: 100, path: "/v1/responses".into(), ..Default::default() };
        fill_record(&mut r, &t, 0);
        assert_eq!((r.prompt_tokens, r.completion_tokens, r.cached_tokens), (Some(11), Some(7), Some(2)), "duplicate completions overwrite, never accumulate");
        assert!(!r.tokens_estimated);
        assert_eq!(r.ttft_ms, Some(first));
        assert!(r.decode_tps.is_some());
    }

    #[test]
    fn responses_streaming_without_usage_estimates_visible_text_once() {
        let body = format!(
            "{}{}{}{}",
            sse_json(json!({"type": "response.reasoning_text.delta", "delta": "thinking-must-not-count"})),
            sse_json(json!({"type": "response.output_text.delta", "delta": "abcd"})),
            sse_json(json!({"type": "response.output_text.done", "text": "abcdefgh"})),
            sse_json(json!({"type": "response.completed", "response": {"output": [{"type": "message", "content": [{"type": "output_text", "text": "abcdefgh"}]}]}}))
        );
        let mut t = tap(true);
        feed_chunks(&mut t, body.as_bytes(), 9);
        assert_eq!((t.text_chars, t.text_frames), (4, 1));
        assert!(t.first_token_ms.is_some());
        let mut r = RequestRecord { status: 200, stream: true, total_ms: 100, path: "/v1/responses".into(), ..Default::default() };
        fill_record(&mut r, &t, 0);
        assert_eq!(r.completion_tokens, Some(1), "4 visible bytes estimate to 1 token: {r:?}");
        assert!(r.tokens_estimated);
        assert_eq!(r.ttft_ms, t.first_token_ms);
        assert!(r.decode_tps.is_some());
    }

    #[test]
    fn chat_and_anthropic_non_streaming_estimates_are_unchanged() {
        let mut chat = tap(false);
        feed_chunks(&mut chat, br#"{"choices":[{"message":{"content":"chat text"}}]}"#, 6);
        let mut chat_rec = RequestRecord { status: 200, total_ms: 100, path: "/v1/chat/completions".into(), ..Default::default() };
        fill_record(&mut chat_rec, &chat, 0);
        assert_eq!(chat_rec.completion_tokens, Some(3));
        assert!(chat_rec.tokens_estimated);

        let mut anthropic = tap(false);
        feed_chunks(&mut anthropic, br#"{"content":[{"type":"text","text":"visible"}]}"#, 6);
        let mut anthropic_rec = RequestRecord { status: 200, total_ms: 100, path: "/v1/messages".into(), ..Default::default() };
        fill_record(&mut anthropic_rec, &anthropic, 0);
        assert_eq!(anthropic_rec.completion_tokens, Some(2));
        assert!(anthropic_rec.tokens_estimated);
    }

    #[test]
    fn errors_get_no_speed_and_no_estimates() {
        let mut t = tap(false);
        t.push(br#"{"error":{"message":"boom"}}"#);
        t.finish();
        let mut r = RequestRecord { status: 500, total_ms: 20, ..Default::default() };
        fill_record(&mut r, &t, 400);
        assert!(r.prompt_tokens.is_none() && r.decode_tps.is_none() && !r.tokens_estimated);
    }

    #[test]
    fn oversized_json_is_passed_over_without_growing_memory() {
        let mut t = tap(false);
        let chunk = vec![b' '; 1 << 20];
        for _ in 0..10 {
            t.push(&chunk);
        }
        assert!(t.json_overflow && t.json.is_empty());
        t.finish();
        assert!(t.usage.prompt_tokens.is_none());
    }
}
