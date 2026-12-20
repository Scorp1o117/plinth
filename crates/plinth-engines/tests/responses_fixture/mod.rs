//! Self-contained loopback fixture for the offline `POST /v1/responses` probe (issue #359).
//!
//! Binds `127.0.0.1:0` only, starts no child process, reads no config/secrets and never contacts
//! a non-loopback address. The fixture records only the request body and whether credential
//! headers were present (never their values), so reports stay sanitized.

#![allow(dead_code)]

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::Router;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde_json::{json, Value};
use tokio::sync::Semaphore;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamMode {
    /// Answer with every SSE frame promptly.
    Immediate,
    /// Send the first event, then wait until the test releases the shared `Semaphore`.
    Gated,
    /// Send the first event and keep the response open until the stream is dropped.
    Hold,
}

#[derive(Clone, Debug)]
pub struct FixtureConfig {
    pub alias: String,
    pub responses_stream: StreamMode,
    pub chat_stream: StreamMode,
}

impl FixtureConfig {
    pub fn immediate(alias: &str) -> Self {
        Self {
            alias: alias.to_string(),
            responses_stream: StreamMode::Immediate,
            chat_stream: StreamMode::Immediate,
        }
    }
}

#[derive(Clone, Debug)]
pub struct RecordedRequest {
    pub method: String,
    /// Path plus query, as the upstream engine saw it.
    pub path: String,
    pub has_content_type: bool,
    pub has_authorization: bool,
    pub has_x_api_key: bool,
    pub body: Value,
}

struct FixtureInner {
    cfg: FixtureConfig,
    gate: Arc<Semaphore>,
    requests: Mutex<Vec<RecordedRequest>>,
    responses_stream_dropped: Arc<AtomicBool>,
    chat_stream_dropped: Arc<AtomicBool>,
    /// Optional deterministic upstream error for `/v1/responses`: `(status, exact JSON body)`.
    responses_error: Mutex<Option<(u16, String)>>,
}

pub struct Fixture {
    pub port: u16,
    pub alias: String,
    inner: Arc<FixtureInner>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    pub async fn start(cfg: FixtureConfig) -> Self {
        let alias = cfg.alias.clone();
        let inner = Arc::new(FixtureInner {
            cfg,
            gate: Arc::new(Semaphore::new(0)),
            requests: Mutex::new(Vec::new()),
            responses_stream_dropped: Arc::new(AtomicBool::new(false)),
            chat_stream_dropped: Arc::new(AtomicBool::new(false)),
            responses_error: Mutex::new(None),
        });
        let app = Router::new()
            .fallback(handle)
            .with_state(inner.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("loopback fixture binds an ephemeral port");
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            port,
            alias,
            inner,
            task,
        }
    }

    pub fn hits(&self) -> usize {
        self.inner.requests.lock().unwrap().len()
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.inner.requests.lock().unwrap().clone()
    }

    pub fn release_gate(&self) {
        self.inner.gate.add_permits(1);
    }

    pub fn responses_stream_dropped(&self) -> bool {
        self.inner.responses_stream_dropped.load(Ordering::SeqCst)
    }

    pub fn chat_stream_dropped(&self) -> bool {
        self.inner.chat_stream_dropped.load(Ordering::SeqCst)
    }

    /// Makes the next `/v1/responses` requests answer with this exact upstream error.
    pub fn set_responses_error(&self, status: u16, body: &str) {
        *self.inner.responses_error.lock().unwrap() = Some((status, body.to_string()));
    }
}

fn record_with_headers(st: &FixtureInner, method: &str, path: &str, headers: &HeaderMap, body: &Value) {
    st.requests.lock().unwrap().push(RecordedRequest {
        method: method.to_string(),
        path: path.to_string(),
        has_content_type: headers.contains_key(header::CONTENT_TYPE),
        has_authorization: headers.contains_key(header::AUTHORIZATION),
        has_x_api_key: headers.contains_key("x-api-key"),
        body: body.clone(),
    });
}

async fn handle(State(st): State<Arc<FixtureInner>>, req: Request) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let path_and_query = req.uri().to_string();
    let headers = req.headers().clone();
    let body_bytes = axum::body::to_bytes(req.into_body(), 1 << 20)
        .await
        .unwrap_or_default();
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(&st.cfg.alias)
        .to_string();

    match (method.as_str(), path.as_str()) {
        ("GET", "/health") => json_response(200, json!({"status": "ok"})),
        ("GET", "/v1/models") => json_response(
            200,
            json!({
                "object": "list",
                "data": [{"id": st.cfg.alias, "object": "model", "owned_by": "offline-fixture"}]
            }),
        ),
        ("POST", "/v1/responses") => {
            record_with_headers(&st, method.as_str(), &path_and_query, &headers, &body);
            if let Some((status, text)) = st.responses_error.lock().unwrap().clone() {
                return Response::builder()
                    .status(StatusCode::from_u16(status).unwrap())
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(text))
                    .unwrap();
            }
            let stream = body
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if stream {
                let parts = responses_sse_parts(&model);
                match st.cfg.responses_stream {
                    StreamMode::Immediate => sse_response(immediate_stream(parts)),
                    StreamMode::Gated => {
                        let mut it = parts.into_iter();
                        let first = it.next().expect("first SSE part");
                        sse_response(gated_after_first(first, it.collect(), st.gate.clone()))
                    }
                    StreamMode::Hold => {
                        let first = parts.into_iter().next().expect("first SSE part");
                        sse_response(hold_after_first(first, st.responses_stream_dropped.clone()))
                    }
                }
            } else {
                json_response(200, responses_json(&model, &body))
            }
        }
        ("POST", "/v1/chat/completions") => {
            record_with_headers(&st, method.as_str(), &path_and_query, &headers, &body);
            let stream = body
                .get("stream")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if stream {
                let parts = chat_sse_parts(&model);
                match st.cfg.chat_stream {
                    StreamMode::Immediate => sse_response(immediate_stream(parts)),
                    StreamMode::Gated => {
                        let mut it = parts.into_iter();
                        let first = it.next().expect("first SSE part");
                        sse_response(gated_after_first(first, it.collect(), st.gate.clone()))
                    }
                    StreamMode::Hold => {
                        let first = parts.into_iter().next().expect("first SSE part");
                        sse_response(hold_after_first(first, st.chat_stream_dropped.clone()))
                    }
                }
            } else {
                json_response(
                    200,
                    json!({
                        "id": "chatcmpl-fixture",
                        "object": "chat.completion",
                        "model": model,
                        "choices": [{
                            "index": 0,
                            "message": {"role": "assistant", "content": "fixture:chat-pong"},
                            "finish_reason": "stop"
                        }],
                        "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2},
                        "seen_model": body.get("model")
                    }),
                )
            }
        }
        _ => json_response(
            404,
            json!({"error": {"message": "offline fixture route not found", "type": "not_found", "code": "route_not_found"}}),
        ),
    }
}

fn json_response(status: u16, body: Value) -> Response {
    Response::builder()
        .status(StatusCode::from_u16(status).unwrap())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

fn sse_response<S>(stream: S) -> Response
where
    S: Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static,
{
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(stream))
        .unwrap()
}

fn immediate_stream(parts: Vec<Bytes>) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    futures_util::stream::iter(parts.into_iter().map(Ok::<Bytes, std::io::Error>))
}

fn gated_after_first(
    first: Bytes,
    rest: Vec<Bytes>,
    gate: Arc<Semaphore>,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    let first_stream = futures_util::stream::once(async move { Ok::<Bytes, std::io::Error>(first) });
    let rest_stream = futures_util::stream::once(async move {
        let _permit = gate.acquire_owned().await;
        futures_util::stream::iter(rest.into_iter().map(Ok::<Bytes, std::io::Error>))
    })
    .flatten();
    first_stream.chain(rest_stream)
}

struct DropFlag(Arc<AtomicBool>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct HoldStream {
    first: Option<Bytes>,
    _guard: DropFlag,
}

impl Stream for HoldStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if let Some(bytes) = self.first.take() {
            return Poll::Ready(Some(Ok(bytes)));
        }
        let _ = &self._guard;
        Poll::Pending
    }
}

fn hold_after_first(
    first: Bytes,
    dropped: Arc<AtomicBool>,
) -> impl Stream<Item = Result<Bytes, std::io::Error>> + Send + 'static {
    HoldStream {
        first: Some(first),
        _guard: DropFlag(dropped),
    }
}

fn sse_frame(event: &str, data: Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

fn responses_message(model: &str, text: &str) -> Value {
    json!({
        "id": "resp_fixture_text",
        "object": "response",
        "created_at": 0,
        "status": "completed",
        "error": null,
        "incomplete_details": null,
        "instructions": null,
        "max_output_tokens": null,
        "model": model,
        "output": [{
            "type": "message",
            "id": "msg_fixture_1",
            "status": "completed",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text, "annotations": []}]
        }],
        "parallel_tool_calls": true,
        "previous_response_id": null,
        "usage": {
            "input_tokens": 1,
            "input_tokens_details": {"cached_tokens": 0},
            "output_tokens": 1,
            "output_tokens_details": {"reasoning_tokens": 0},
            "total_tokens": 2
        }
    })
}

fn function_call_output(body: &Value) -> Option<String> {
    body.get("input")
        .and_then(Value::as_array)
        .and_then(|items| {
            items.iter().find_map(|item| {
                if item.get("type").and_then(Value::as_str) == Some("function_call_output") {
                    item.get("output").and_then(Value::as_str).map(str::to_string)
                } else {
                    None
                }
            })
        })
}

fn first_tool_name(body: &Value) -> Option<String> {
    body.get("tools")
        .and_then(Value::as_array)
        .and_then(|tools| {
            tools.iter().find_map(|t| {
                t.get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        })
}

fn responses_json(model: &str, body: &Value) -> Value {
    if let Some(output) = function_call_output(body) {
        return responses_message(model, &format!("fixture:tool-result:{output}"));
    }
    if body.get("tools").and_then(Value::as_array).is_some_and(|t| !t.is_empty()) {
        let name = first_tool_name(body).unwrap_or_else(|| "lookup".to_string());
        return json!({
            "id": "resp_fixture_tool",
            "object": "response",
            "created_at": 0,
            "status": "completed",
            "model": model,
            "output": [{
                "type": "function_call",
                "id": "fc_fixture_1",
                "call_id": "call_fixture_1",
                "name": name,
                "arguments": "{\"q\":\"roundtrip\"}",
                "status": "completed"
            }],
            "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        });
    }
    responses_message(model, "fixture:pong")
}

fn responses_sse_parts(model: &str) -> Vec<Bytes> {
    vec![
        sse_frame(
            "response.created",
            json!({
                "type": "response.created",
                "response": {
                    "id": "resp_fixture_stream",
                    "object": "response",
                    "status": "in_progress",
                    "model": model
                }
            }),
        ),
        sse_frame(
            "response.output_text.delta",
            json!({
                "type": "response.output_text.delta",
                "item_id": "msg_fixture_1",
                "output_index": 0,
                "content_index": 0,
                "delta": "fixture:"
            }),
        ),
        sse_frame(
            "response.output_text.delta",
            json!({
                "type": "response.output_text.delta",
                "item_id": "msg_fixture_1",
                "output_index": 0,
                "content_index": 0,
                "delta": "streamed"
            }),
        ),
        sse_frame(
            "response.output_text.done",
            json!({
                "type": "response.output_text.done",
                "item_id": "msg_fixture_1",
                "output_index": 0,
                "content_index": 0,
                "text": "fixture:streamed"
            }),
        ),
        sse_frame(
            "response.completed",
            json!({
                "type": "response.completed",
                "response": responses_message(model, "fixture:streamed")
            }),
        ),
    ]
}

fn chat_sse_parts(model: &str) -> Vec<Bytes> {
    let chunk = |delta: Value, finish: Value| {
        Bytes::from(format!(
            "data: {}\n\n",
            json!({
                "id": "chatcmpl-fixture",
                "object": "chat.completion.chunk",
                "model": model,
                "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
            })
        ))
    };
    vec![
        chunk(json!({"role": "assistant", "content": ""}), Value::Null),
        chunk(json!({"content": "fixture:chat"}), Value::Null),
        chunk(json!({}), json!("stop")),
        Bytes::from_static(b"data: [DONE]\n\n"),
    ]
}

/// Wait until `check` becomes true or panic with `what` after the timeout.
pub async fn wait_until(mut check: impl FnMut() -> bool, timeout: Duration, what: &str) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if check() {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
