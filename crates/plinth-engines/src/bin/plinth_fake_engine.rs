//! The child process the fake engine's `LaunchSpec` names. See
//! `crates/plinth-engines/src/contract/fake.rs`.
//!
//! It is a real loopback HTTP server with a real process lifetime, fixed bytes only: `/health` (ready,
//! slow-loading or unhealthy), `/v1/models`, streaming and non-streaming `/v1/chat/completions`,
//! `/v1/audio/transcriptions`, and `POST /shutdown` for the graceful stop. It is never used by Plinth
//! itself; the contract suite and the registry's tests start it.
//!
//! Arguments (all optional except `--port`):
//!
//! ```text
//! --port <u16>              the caller's port
//! --health ready|slow|unhealthy
//! --reason <text>           the unhealthy sentence (the engine's own text)
//! --alias <name>            the model id `/v1/models` lists
//! --chunks <n>              SSE chunks before [DONE]
//! --chunk-delay-ms <n>      wait this long between two SSE chunks (a slow stream)
//! --chat-text <text>
//! --audio-text <text>
//! ```

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use tokio::sync::oneshot;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Ready,
    Slow,
    Unhealthy,
}

struct FakeState {
    mode: Mode,
    reason: String,
    alias: String,
    chunks: usize,
    chunk_delay_ms: u64,
    chat_text: String,
    audio_text: String,
    refuse_warmup: Option<String>,
    started: Instant,
    in_flight: AtomicU64,
    chat_bytes: AtomicU64,
}

impl FakeState {
    fn healthy_now(&self) -> bool {
        match self.mode {
            Mode::Ready => true,
            Mode::Slow => self.started.elapsed() >= Duration::from_secs(3),
            Mode::Unhealthy => false,
        }
    }
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut port: Option<u16> = None;
    let mut mode = Mode::Ready;
    let mut reason = "the fake engine is unhealthy".to_string();
    let mut alias = "fake".to_string();
    let mut chunks = 3usize;
    let mut chunk_delay_ms = 0u64;
    let mut chat_text = "Hello from the fake engine.".to_string();
    let mut audio_text = "fake transcript".to_string();
    let mut refuse_warmup: Option<String> = None;
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Test doubles also stand in for PolyStrata's control Python and engine executable:
    // the trusted tokenizer preparation step writes its tiny artifact here, and the update
    // start-up test asks `--version` / `--help` without starting a server.
    if let Some(out) = args.iter().position(|a| a == "--out").and_then(|i| args.get(i + 1)) {
        let dir = std::path::PathBuf::from(out).join("tokenizer");
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("tokenizer.json"), b"{}")?;
        return Ok(());
    }
    if args.iter().any(|a| a == "--help") {
        // A copy named ninfer-serve*.exe answers NInfer's discovery probe in import tests.
        let ninfer_name = std::env::current_exe().ok()
            .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_string()))
            .is_some_and(|s| s.starts_with("ninfer-serve"));
        if ninfer_name {
            println!("usage: ninfer-serve <model.ninfer> [options]");
            println!("  --host ADDR                  bind address");
            println!("  --max-context N              context length");
            println!("  --device N                   CUDA device ordinal");
            println!("  --devices LIST               CUDA device ordinals");
            println!("  --vision                     accept images");
            return Ok(());
        }
        println!("usage: strata-poly --model FILE.gguf (--serve | --tokens ID,ID,...)");
        std::process::exit(2);
    }
    if args.iter().any(|a| a == "--version") {
        let version = std::env::current_exe().ok()
            .and_then(|p| p.parent().map(|d| d.join("version.txt")))
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_else(|| "0.0.0".into());
        println!("plinth_fake_engine {}", version.trim());
        return Ok(());
    }
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--" {
            break;
        }
        let value = |i: usize| args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--port" => {
                port = Some(value(i).parse()?);
                i += 2;
            }
            "--health" => {
                mode = match value(i).as_str() {
                    "slow" => Mode::Slow,
                    "unhealthy" => Mode::Unhealthy,
                    _ => Mode::Ready,
                };
                i += 2;
            }
            "--reason" => {
                reason = value(i);
                i += 2;
            }
            "--alias" => {
                alias = value(i);
                i += 2;
            }
            "--chunks" => {
                chunks = value(i).parse().unwrap_or(3).max(1);
                i += 2;
            }
            "--chunk-delay-ms" => {
                chunk_delay_ms = value(i).parse().unwrap_or(0);
                i += 2;
            }
            "--chat-text" => {
                chat_text = value(i);
                i += 2;
            }
            "--audio-text" => {
                audio_text = value(i);
                i += 2;
            }
            // The warm-up declaration is the fake engine's, not the helper's: `/health` answers
            // ready either way. `--refuse-warmup` makes the first real request return the text.
            "--warmup" => i += 1,
            "--refuse-warmup" => {
                refuse_warmup = Some(value(i));
                i += 2;
            }
            other => {
                // Stand in for a real engine executable in a test: tolerate every engine flag
                // and its value while recognizing the fake's own options above.
                let _ = other;
                i += 1;
            }
        }
    }
    let port = match port {
        Some(p) => p,
        None => {
            eprintln!("plinth_fake_engine: --port is required");
            std::process::exit(2);
        }
    };
    // A private control-Python fixture can count real child starts and hold a
    // specific launch before /health. Help, version and tokenizer probes don't count.
    let exe = std::env::current_exe()?;
    let starts = exe.with_file_name("plinth-test-starts");
    if starts.is_file() {
        use std::io::{Read, Write};
        writeln!(std::fs::OpenOptions::new().append(true).open(&starts)?, "{}", std::process::id())?;
        let gate = starts.with_extension("gate");
        if gate.is_file() {
            let control: u16 = std::fs::read_to_string(gate)?.parse()?;
            let mut socket = std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, control))?;
            socket.set_read_timeout(Some(Duration::from_secs(20)))?;
            let mut action = [0];
            socket.read_exact(&mut action)?;
            if action[0] == b'F' {
                eprintln!("fixture replacement launch failed");
                std::process::exit(73);
            }
        }
    }
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("plinth_fake_engine: cannot listen on 127.0.0.1:{port}: {e}");
            std::process::exit(2);
        }
    };
    let state = Arc::new(FakeState {
        mode,
        reason,
        alias,
        chunks,
        chunk_delay_ms,
        chat_text,
        audio_text,
        refuse_warmup,
        started: Instant::now(),
        in_flight: AtomicU64::new(0),
        chat_bytes: AtomicU64::new(0),
    });
    let app = Router::new()
        .route("/health", get(health))
        .route("/v1/models", get(models))
        .route("/v1/chat/completions", post(chat))
        .route("/v1/rerank", post(rerank))
        .route("/v1/embeddings", post(embeddings))
        .route("/v1/responses", post(responses))
        .route("/v1/audio/transcriptions", post(audio))
        .route("/shutdown", post(shutdown))
        .with_state(state);
    let (tx, rx) = oneshot::channel::<()>();
    let app = app.layer(axum::Extension(Arc::new(Shutdown(
        tokio::sync::Mutex::new(Some(tx)),
    ))));
    if let Err(e) = axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = rx.await;
        })
        .await
    {
        eprintln!("plinth_fake_engine: server error: {e}");
        std::process::exit(2);
    }
    Ok(())
}

struct Shutdown(tokio::sync::Mutex<Option<oneshot::Sender<()>>>);

fn json_response(status: StatusCode, body: &Value) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .expect("a response with a fixed body")
}

async fn health(State(st): State<Arc<FakeState>>) -> Response {
    if st.healthy_now() {
        json_response(StatusCode::OK, &json!({"status": "ok", "engine": "fake", "chat_bytes": st.chat_bytes.load(Ordering::SeqCst)}))
    } else if st.mode == Mode::Unhealthy {
        json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({"status": "unhealthy", "reason": st.reason}),
        )
    } else {
        json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({"status": "starting"}),
        )
    }
}

async fn models(State(st): State<Arc<FakeState>>) -> Response {
    json_response(
        StatusCode::OK,
        &json!({"object": "list", "data": [{"id": st.alias, "object": "model", "owned_by": "plinth-fake"}]}),
    )
}

async fn chat(State(st): State<Arc<FakeState>>, body: Bytes) -> Response {
    st.chat_bytes.fetch_add(body.len() as u64, Ordering::SeqCst);
    if let Some(reason) = &st.refuse_warmup {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({"error": {"message": reason, "type": "server_error"}}),
        );
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let stream = request
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(st.alias.as_str())
        .to_string();
    st.in_flight.fetch_add(1, Ordering::SeqCst);
    let response = if stream {
        let mut parts: Vec<std::result::Result<Bytes, std::io::Error>> =
            Vec::with_capacity(st.chunks + 1);
        for i in 0..st.chunks {
            let piece = if i == 0 { st.chat_text.as_str() } else { "" };
            let finish = if i + 1 == st.chunks {
                json!("stop")
            } else {
                Value::Null
            };
            let chunk = json!({
                "id": "chatcmpl-fake",
                "object": "chat.completion.chunk",
                "created": 0,
                "model": model,
                "choices": [{"index": 0, "delta": {"content": piece}, "finish_reason": finish}]
            });
            parts.push(Ok(Bytes::from(format!("data: {chunk}\n\n"))));
        }
        parts.push(Ok(Bytes::from_static(b"data: [DONE]\n\n")));
        // `--chunk-delay-ms` makes the stream outlive a gateway check: the body is still open
        // while a test looks at the instance's queue.
        let body = if st.chunk_delay_ms == 0 {
            Body::from_stream(futures_util::stream::iter(parts))
        } else {
            let delay = Duration::from_millis(st.chunk_delay_ms);
            let slow = futures_util::StreamExt::then(futures_util::stream::iter(parts), move |part| async move {
                tokio::time::sleep(delay).await;
                part
            });
            Body::from_stream(slow)
        };
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(body)
            .expect("an SSE response with a fixed body")
    } else {
        json_response(
            StatusCode::OK,
            &json!({
                "id": "chatcmpl-fake",
                "object": "chat.completion",
                "created": 0,
                "model": model,
                "choices": [{"index": 0, "message": {"role": "assistant", "content": st.chat_text}, "finish_reason": "stop"}],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
            }),
        )
    };
    st.in_flight.fetch_sub(1, Ordering::SeqCst);
    response
}

// Fixed protocol probes, not a tokenizer. Echo only synthetic input and credential presence.
async fn embeddings(
    State(st): State<Arc<FakeState>>,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let input = &request["input"];
    if input.is_null() {
        return json_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            &json!({"error":{"message":"fake engine requires input","type":"invalid_request_error",
                "param":"input","code":"missing_input"}}),
        );
    }
    let credential = ["authorization", "x-api-key", "cookie", "proxy-authorization"]
        .iter()
        .any(|name| headers.contains_key(*name));
    let batch = input
        .as_array()
        .filter(|xs| !xs.first().is_some_and(Value::is_number));
    let count = batch.map_or(1, Vec::len);
    let data: Vec<_> = (0..count)
        .map(|index| {
            let embedding = if request["encoding_format"] == "base64" {
                json!("AACAPwAAAL8=") // [1.0, -0.5] as little-endian f32
            } else {
                json!([index + 1, -0.5])
            };
            json!({"object":"embedding","index":index,"embedding":embedding})
        })
        .collect();
    json_response(
        StatusCode::OK,
        &json!({
            "object":"list","model":st.alias,"data":data,
            "usage":{"prompt_tokens":7,"total_tokens":7},
            "probe":{
                "body":request,"query":uri.query(),
                "credential":credential,
            }
        }),
    )
}

// A ranked pair in reverse input order. Only expose credential presence in the test probe.
async fn rerank(
    State(st): State<Arc<FakeState>>,
    uri: axum::http::Uri,
    headers: axum::http::HeaderMap,
    body: Bytes,
) -> Response {
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    // Leave a JSON body incomplete until the test disconnects.
    if uri.query() == Some("hold=1") {
        use futures_util::{stream, StreamExt};
        let first = stream::once(async { Ok::<_, std::io::Error>(Bytes::from_static(b"{")) });
        return Response::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from_stream(first.chain(stream::pending())))
            .unwrap();
    }
    if request["documents"] == json!([]) {
        return json_response(
            StatusCode::BAD_REQUEST,
            &json!({"error":{"message":"empty documents","type":"invalid_request_error","code":400}}),
        );
    }
    let credential = ["authorization", "x-api-key", "cookie"]
        .iter()
        .any(|name| headers.contains_key(*name));
    json_response(
        StatusCode::OK,
        &json!({
            "model":request["model"],
            "results":[{"index":2,"relevance_score":0.875},{"index":0,"relevance_score":0.25}],
            "probe":{"alias":st.alias,"body":request,"query":uri.query(),"credential":credential}
        }),
    )
}

fn responses_tool_output(request: &Value) -> Option<String> {
    request
        .get("input")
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

fn responses_first_tool_name(request: &Value) -> Option<String> {
    request
        .get("tools")
        .and_then(Value::as_array)
        .and_then(|tools| {
            tools.iter().find_map(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
        })
}

fn responses_message(model: &str, text: &str) -> Value {
    json!({
        "id": "resp_fake",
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
            "id": "msg_fake_1",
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

fn responses_json(st: &FakeState, request: &Value, model: &str) -> Value {
    if let Some(output) = responses_tool_output(request) {
        return responses_message(model, &format!("fake:tool-result:{output}"));
    }
    if request
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty())
    {
        let name = responses_first_tool_name(request).unwrap_or_else(|| "lookup".to_string());
        return json!({
            "id": "resp_fake_tool",
            "object": "response",
            "created_at": 0,
            "status": "completed",
            "model": model,
            "output": [{
                "type": "function_call",
                "id": "fc_fake_1",
                "call_id": "call_fake_1",
                "name": name,
                "arguments": "{\"q\":\"roundtrip\"}",
                "status": "completed"
            }],
            "usage": {"input_tokens": 1, "output_tokens": 1, "total_tokens": 2}
        });
    }
    responses_message(model, &st.chat_text)
}

fn sse_event(event: &str, data: Value) -> Bytes {
    Bytes::from(format!("event: {event}\ndata: {data}\n\n"))
}

async fn responses(State(st): State<Arc<FakeState>>, body: Bytes) -> Response {
    if let Some(reason) = &st.refuse_warmup {
        return json_response(
            StatusCode::SERVICE_UNAVAILABLE,
            &json!({"error": {"message": reason, "type": "server_error"}}),
        );
    }
    let request: Value = serde_json::from_slice(&body).unwrap_or_else(|_| json!({}));
    let stream = request
        .get("stream")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let model = request
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or(st.alias.as_str())
        .to_string();
    if stream {
        let text = responses_tool_output(&request)
            .map(|output| format!("fake:tool-result:{output}"))
            .unwrap_or_else(|| st.chat_text.clone());
        let mut parts: Vec<std::result::Result<Bytes, std::io::Error>> = Vec::new();
        parts.push(Ok(sse_event(
            "response.created",
            json!({
                "type": "response.created",
                "response": {
                    "id": "resp_fake_stream",
                    "object": "response",
                    "status": "in_progress",
                    "model": model
                }
            }),
        )));
        let chunks = st.chunks.max(1);
        for i in 0..chunks {
            let delta = if i == 0 { text.clone() } else { String::new() };
            parts.push(Ok(sse_event(
                "response.output_text.delta",
                json!({
                    "type": "response.output_text.delta",
                    "item_id": "msg_fake_1",
                    "output_index": 0,
                    "content_index": 0,
                    "delta": delta
                }),
            )));
        }
        parts.push(Ok(sse_event(
            "response.output_text.done",
            json!({
                "type": "response.output_text.done",
                "item_id": "msg_fake_1",
                "output_index": 0,
                "content_index": 0,
                "text": text
            }),
        )));
        parts.push(Ok(sse_event(
            "response.completed",
            json!({
                "type": "response.completed",
                "response": responses_message(&model, &text)
            }),
        )));
        let body = if st.chunk_delay_ms == 0 {
            Body::from_stream(futures_util::stream::iter(parts))
        } else {
            let delay = Duration::from_millis(st.chunk_delay_ms);
            let slow = futures_util::StreamExt::then(futures_util::stream::iter(parts), move |part| async move {
                tokio::time::sleep(delay).await;
                part
            });
            Body::from_stream(slow)
        };
        Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(body)
            .expect("an SSE response with a fixed body")
    } else {
        json_response(StatusCode::OK, &responses_json(&st, &request, &model))
    }
}

async fn audio(State(st): State<Arc<FakeState>>, _body: Bytes) -> Response {
    json_response(
        StatusCode::OK,
        &json!({"text": st.audio_text, "language": "en"}),
    )
}

async fn shutdown(axum::Extension(handle): axum::Extension<Arc<Shutdown>>) -> Response {
    let mut slot = handle.0.lock().await;
    if let Some(tx) = slot.take() {
        let _ = tx.send(());
    }
    json_response(StatusCode::OK, &json!({"status": "stopping"}))
}
