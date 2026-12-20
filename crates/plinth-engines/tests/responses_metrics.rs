//! Response usage and timing metrics through the real gateway (offline loopback fixture).
//!
//! The fixture is a tiny local HTTP server on `127.0.0.1:0`; it records only request bytes and
//! header presence, serves scripted SSE/JSON bodies, and uses semaphores/delays so tests never
//! depend on wall-clock races.

use std::collections::{HashMap, VecDeque};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::Response;
use axum::Router;
use bytes::Bytes;
use futures_util::Stream;
use plinth_engines::gateway::{ActiveBackend, Gateway, GatewayConfig};
use plinth_engines::metrics::{self, GpuMode, MetricsConfig, MetricsService, RequestRecord, RequestResult};
use plinth_engines::types::EngineId;
use serde_json::{json, Value};
use tokio::sync::Semaphore;

#[derive(Clone)]
struct Chunk {
    bytes: Bytes,
    gate: Option<Arc<Semaphore>>,
    delay: Duration,
}

impl Chunk {
    fn now(bytes: impl Into<Bytes>) -> Self {
        Self { bytes: bytes.into(), gate: None, delay: Duration::ZERO }
    }

    fn gated(bytes: impl Into<Bytes>, gate: Arc<Semaphore>) -> Self {
        Self { bytes: bytes.into(), gate: Some(gate), delay: Duration::ZERO }
    }

    fn delayed(bytes: impl Into<Bytes>, ms: u64) -> Self {
        Self { bytes: bytes.into(), gate: None, delay: Duration::from_millis(ms) }
    }
}

struct ResponsePlan {
    status: u16,
    content_type: &'static str,
    chunks: Vec<Chunk>,
    delay: Duration,
    dropped: Arc<AtomicBool>,
}

impl ResponsePlan {
    fn stream(content_type: &'static str, chunks: Vec<Chunk>) -> Self {
        Self { status: 200, content_type, chunks, delay: Duration::ZERO, dropped: Arc::new(AtomicBool::new(false)) }
    }

    fn delay(mut self, ms: u64) -> Self {
        self.delay = Duration::from_millis(ms);
        self
    }
}

#[derive(Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    body: Vec<u8>,
    has_authorization: bool,
}

struct FixtureState {
    plans: Mutex<HashMap<String, VecDeque<ResponsePlan>>>,
    requests: Mutex<Vec<RecordedRequest>>,
}

struct Fixture {
    port: u16,
    alias: String,
    state: Arc<FixtureState>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Fixture {
    async fn start(alias: &str) -> Self {
        let state = Arc::new(FixtureState { plans: Mutex::new(HashMap::new()), requests: Mutex::new(Vec::new()) });
        let app = Router::new().fallback(handle).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("loopback fixture binds");
        let port = listener.local_addr().unwrap().port();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self { port, alias: alias.to_string(), state, task }
    }

    /// Queues one response for `path_and_query`; the returned flag becomes true when its stream is dropped.
    fn plan(&self, path_and_query: &str, plan: ResponsePlan) -> Arc<AtomicBool> {
        let dropped = plan.dropped.clone();
        self.state.plans.lock().unwrap().entry(path_and_query.to_string()).or_default().push_back(plan);
        dropped
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.state.requests.lock().unwrap().clone()
    }
}

fn record_request(st: &FixtureState, method: &str, path: &str, headers: &HeaderMap, body: &[u8]) {
    st.requests.lock().unwrap().push(RecordedRequest {
        method: method.to_string(),
        path: path.to_string(),
        body: body.to_vec(),
        has_authorization: headers.contains_key(header::AUTHORIZATION),
    });
}

async fn handle(State(st): State<Arc<FixtureState>>, req: Request) -> Response {
    let method = req.method().to_string();
    let path_and_query = req.uri().to_string();
    let headers = req.headers().clone();
    let body = axum::body::to_bytes(req.into_body(), 1 << 20).await.unwrap_or_default();
    record_request(&st, &method, &path_and_query, &headers, &body);
    let plan = st.plans.lock().unwrap().get_mut(&path_and_query).and_then(|q| q.pop_front());
    let Some(plan) = plan else {
        return Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"error":{"message":"fixture route not planned"}}"#))
            .unwrap();
    };
    if !plan.delay.is_zero() {
        tokio::time::sleep(plan.delay).await;
    }
    let chunks = futures_util::stream::unfold(plan.chunks.into_iter(), |mut it| async move {
        let chunk = it.next()?;
        if let Some(gate) = chunk.gate {
            let Ok(_permit) = gate.acquire_owned().await else { return None };
        }
        if !chunk.delay.is_zero() {
            tokio::time::sleep(chunk.delay).await;
        }
        Some((Ok::<Bytes, std::io::Error>(chunk.bytes), it))
    });
    let stream: Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>> = Box::pin(DetectingStream {
        inner: Box::pin(chunks),
        dropped: plan.dropped,
    });
    Response::builder()
        .status(StatusCode::from_u16(plan.status).unwrap())
        .header(header::CONTENT_TYPE, plan.content_type)
        .body(Body::from_stream(stream))
        .unwrap()
}

struct DetectingStream {
    inner: Pin<Box<dyn Stream<Item = Result<Bytes, std::io::Error>> + Send>>,
    dropped: Arc<AtomicBool>,
}

impl Stream for DetectingStream {
    type Item = Result<Bytes, std::io::Error>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.inner.as_mut().poll_next(cx)
    }
}

impl Drop for DetectingStream {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

fn sse(event: &str, data: Value) -> Vec<u8> {
    format!("event: {event}\ndata: {data}\n\n").into_bytes()
}

fn sse_data(data: Value) -> Vec<u8> {
    format!("data: {data}\n\n").into_bytes()
}

fn responses_message(model: &str, text: &str, usage: Option<Value>) -> Value {
    let mut v = json!({
        "id": "resp_metrics",
        "object": "response",
        "status": "completed",
        "model": model,
        "output": [{
            "type": "message",
            "id": "msg_metrics_1",
            "status": "completed",
            "role": "assistant",
            "content": [{"type": "output_text", "text": text, "annotations": []}]
        }]
    });
    if let Some(u) = usage {
        v["usage"] = u;
    }
    v
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(10)).build().unwrap()
}

struct MetricsRig {
    gw: Gateway,
    metrics: MetricsService,
    dir: tempfile::TempDir,
}

impl MetricsRig {
    async fn start(fixture: &Fixture, native_messages: bool) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let metrics = MetricsService::start(MetricsConfig {
            history_dir: Some(dir.path().join("metrics")),
            gpu: GpuMode::Off,
            probe_engine: false,
            ..Default::default()
        })
        .unwrap();
        let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
        gw.set_metrics(Some(metrics.clone()));
        gw.set_backend(Some(ActiveBackend {
            port: fixture.port,
            alias: fixture.alias.clone(),
            native_messages,
            engine: Some(EngineId::LlamaCpp),
        }));
        Self { gw, metrics, dir }
    }

    fn base(&self) -> String {
        format!("http://{}", self.gw.addr())
    }

    fn history_dir(&self) -> std::path::PathBuf {
        self.dir.path().join("metrics")
    }

    async fn stop(self) {
        self.gw.shutdown().await;
        self.metrics.shutdown();
    }
}

async fn wait_records(m: &MetricsService, n: usize) -> Vec<RequestRecord> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let v = m.recent_requests(100);
        if v.len() >= n {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {n} records; have {}", v.len());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn read_until(resp: &mut reqwest::Response, acc: &mut Vec<u8>, marker: &[u8]) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !acc.windows(marker.len()).any(|w| w == marker) {
            let chunk = resp.chunk().await.unwrap().expect("stream ended before expected marker");
            acc.extend_from_slice(&chunk);
        }
    })
    .await
    .expect("timed out waiting for streamed bytes");
}

async fn read_all(resp: &mut reqwest::Response, acc: &mut Vec<u8>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(chunk) = resp.chunk().await.unwrap() {
            acc.extend_from_slice(&chunk);
        }
    })
    .await
    .expect("timed out reading response");
}

fn assert_close(actual: f64, expected: f64, what: &str) {
    assert!((actual - expected).abs() <= expected.abs().max(1.0) * 1e-6, "{what}: actual {actual}, expected {expected}");
}

fn split_into_chunks(raw: &[u8], parts: usize) -> Vec<Bytes> {
    assert!(raw.len() >= parts && parts >= 2);
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..parts {
        let end = raw.len() * i / parts;
        out.push(Bytes::copy_from_slice(&raw[start..end]));
        start = end;
    }
    out.push(Bytes::copy_from_slice(&raw[start..]));
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn responses_stream_counts_output_text_and_nested_usage_without_buffering() {
    let fixture = Fixture::start("metrics-alias").await;
    let rig = MetricsRig::start(&fixture, false).await;
    let c = client();
    let g_nontext = Arc::new(Semaphore::new(0));
    let g_text1 = Arc::new(Semaphore::new(0));
    let g_text2 = Arc::new(Semaphore::new(0));
    let g_final = Arc::new(Semaphore::new(0));

    let tool_args = sse(
        "response.function_call_arguments.delta",
        json!({
            "type": "response.function_call_arguments.delta",
            "item_id": "fc_1",
            "output_index": 1,
            "delta": "{\"query\":\"not output text\"}"
        }),
    );
    let empty_delta = sse(
        "response.output_text.delta",
        json!({
            "type": "response.output_text.delta",
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": ""
        }),
    );
    let mut nontext = tool_args.clone();
    nontext.extend_from_slice(&empty_delta);

    let first_text_frame = sse(
        "response.output_text.delta",
        json!({
            "type": "response.output_text.delta",
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": "metric-marker"
        }),
    );
    let mut first_parts = split_into_chunks(&first_text_frame, 4);
    let mut first_chunks = vec![Chunk::gated(first_parts.remove(0), g_text1.clone())];
    first_chunks.extend(first_parts.into_iter().map(Chunk::now));

    let second_text_frame = sse(
        "response.output_text.delta",
        json!({
            "type": "response.output_text.delta",
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "delta": " second"
        }),
    );
    let mut second_parts = split_into_chunks(&second_text_frame, 3);
    let mut second_chunks = vec![Chunk::gated(second_parts.remove(0), g_text2.clone())];
    second_chunks.extend(second_parts.into_iter().map(Chunk::now));

    let done = sse(
        "response.output_text.done",
        json!({
            "type": "response.output_text.done",
            "item_id": "msg_1",
            "output_index": 0,
            "content_index": 0,
            "text": "metric-marker second"
        }),
    );
    let completed_event = json!({
        "type": "response.completed",
        "response": responses_message(
            "metrics-alias",
            "metric-marker second",
            Some(json!({
                "input_tokens": 11,
                "input_tokens_details": {"cached_tokens": 2},
                "output_tokens": 7,
                "output_tokens_details": {"reasoning_tokens": 0},
                "total_tokens": 18
            }))
        )
    });
    let completed = sse("response.completed", completed_event);
    let mut final_bytes = done;
    final_bytes.extend_from_slice(&completed);
    // Deliberately no [DONE] and no trailing newline: the final line is parsed by finish().
    let created = sse(
        "response.created",
        json!({"type": "response.created", "response": {"id": "resp_metrics", "status": "in_progress"}}),
    );
    let mut all_raw = created.clone();
    all_raw.extend_from_slice(&nontext);
    all_raw.extend_from_slice(&first_text_frame);
    all_raw.extend_from_slice(&second_text_frame);
    all_raw.extend_from_slice(&final_bytes);

    let mut chunks = vec![Chunk::now(created), Chunk::gated(nontext, g_nontext.clone())];
    chunks.extend(first_chunks);
    chunks.extend(second_chunks);
    chunks.push(Chunk::gated(Bytes::copy_from_slice(&final_bytes), g_final.clone()));
    fixture.plan(
        "/v1/responses",
        ResponsePlan::stream("text/event-stream", chunks),
    );

    let request_body = Bytes::from_static(br#"{"model":"metrics-alias",  "input" : "hello", "stream": true}"#);
    let mut resp = c
        .post(format!("{}/v1/responses", rig.base()))
        .header(header::CONTENT_TYPE, "application/json")
        .body(request_body.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert!(resp.headers().get(header::CONTENT_TYPE).unwrap().to_str().unwrap().starts_with("text/event-stream"));

    let mut received = Vec::new();
    read_until(&mut resp, &mut received, b"response.created").await;
    let live = rig.metrics.live_requests();
    assert_eq!(live.len(), 1, "the request is visible in live metrics");
    assert_eq!(live[0].phase, metrics::LivePhase::Waiting);

    g_nontext.add_permits(1);
    read_until(&mut resp, &mut received, b"response.output_text.delta").await;
    let live = rig.metrics.live_requests();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0].phase, metrics::LivePhase::Waiting, "tool arguments and empty deltas are not first text");
    assert_eq!((live[0].output_tokens, live[0].ttft_ms, live[0].decode_tps), (0, None, None));

    // A controlled interval before the first real output text makes the measured TTFT unambiguous.
    tokio::time::sleep(Duration::from_millis(30)).await;
    g_text1.add_permits(1);
    read_until(&mut resp, &mut received, b"metric-marker").await;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let live = rig.metrics.live_requests();
        if live.first().is_some_and(|r| r.phase == metrics::LivePhase::Generating) {
            assert!(live[0].ttft_ms.is_some());
            assert!(live[0].output_tokens >= 1);
            break;
        }
        assert!(Instant::now() < deadline, "live phase did not become generating after real output text: {live:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    // Control the generation interval too: decode speed is asserted by its formula, not a fixed rate.
    tokio::time::sleep(Duration::from_millis(30)).await;
    g_text2.add_permits(1);
    read_until(&mut resp, &mut received, b" second").await;
    g_final.add_permits(1);
    read_all(&mut resp, &mut received).await;
    assert_eq!(received, all_raw, "the gateway must pass the SSE response byte for byte");

    let recorded = fixture.requests();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].method, "POST");
    assert_eq!(recorded[0].path, "/v1/responses");
    assert_eq!(recorded[0].body, request_body.as_ref(), "the request body must pass byte for byte");
    assert!(!recorded[0].has_authorization);

    let recs = wait_records(&rig.metrics, 1).await;
    let rec = &recs[0];
    assert_eq!((rec.status, rec.result), (200, RequestResult::Ok));
    assert!(rec.stream && rec.path == "/v1/responses");
    assert_eq!(rec.prompt_tokens, Some(11));
    assert_eq!(rec.completion_tokens, Some(7));
    assert_eq!(rec.cached_tokens, Some(2));
    assert!(!rec.tokens_estimated);
    let ttft = rec.ttft_ms.expect("first output text gives a measured TTFT");
    assert_eq!(rec.ttft_source.as_deref(), Some("measured"));
    assert!(ttft >= 10, "the controlled delay before first text is visible: {ttft} ms");
    assert!(rec.total_ms > ttft, "generation had a nonzero measured interval: {rec:?}");
    let decode = rec.decode_tps.expect("generation speed is derived from usage and the measured interval");
    assert_close(decode, 7.0 * 1000.0 / (rec.total_ms - ttft) as f64, "decode tps");
    let prefill = rec.prefill_tps.expect("prefill speed is derived from prompt tokens and TTFT");
    assert_close(prefill, 11.0 * 1000.0 / ttft as f64, "prefill tps");
    assert_eq!(rec.speed_source.as_deref(), Some("estimated"));
    let text = serde_json::to_string(rec).unwrap();
    assert!(!text.contains("metric-marker") && !text.contains("not output text"), "no answer text in the record: {text}");
    assert!(rig.metrics.live_requests().is_empty());

    let after = metrics::Store::reader(rig.history_dir())
        .read_requests(metrics::now_ms() - 3_600_000, metrics::now_ms() + 1_000);
    assert_eq!(after.len(), 1, "the record is persisted to the metrics store");
    assert_eq!(
        (after[0].prompt_tokens, after[0].completion_tokens, after[0].cached_tokens),
        (Some(11), Some(7), Some(2))
    );
    assert!(after[0].ttft_ms.is_some() && after[0].decode_tps.is_some());
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn responses_stream_without_usage_estimates_once_from_deltas() {
    let fixture = Fixture::start("no-usage-alias").await;
    let rig = MetricsRig::start(&fixture, false).await;
    let c = client();
    let created = sse(
        "response.created",
        json!({"type": "response.created", "response": {"id": "resp_no_usage", "status": "in_progress"}}),
    );
    let delta1 = sse(
        "response.output_text.delta",
        json!({"type": "response.output_text.delta", "delta": "abcd"}),
    );
    let delta2 = sse(
        "response.output_text.delta",
        json!({"type": "response.output_text.delta", "delta": "efgh"}),
    );
    let done = sse(
        "response.output_text.done",
        json!({"type": "response.output_text.done", "text": "abcdefgh"}),
    );
    let completed = sse(
        "response.completed",
        json!({"type": "response.completed", "response": responses_message("no-usage-alias", "abcdefgh", None)}),
    );
    let mut raw = created.clone();
    raw.extend_from_slice(&delta1);
    raw.extend_from_slice(&delta2);
    raw.extend_from_slice(&done);
    raw.extend_from_slice(&completed);
    fixture.plan(
        "/v1/responses",
        ResponsePlan::stream(
            "text/event-stream",
            vec![
                Chunk::now(created),
                Chunk::delayed(delta1, 25),
                Chunk::now(delta2),
                Chunk::delayed(done, 5),
                Chunk::delayed(completed, 25),
            ],
        ),
    );

    let mut resp = c
        .post(format!("{}/v1/responses", rig.base()))
        .json(&json!({"model": "no-usage-alias", "input": "12345678", "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let mut received = Vec::new();
    read_all(&mut resp, &mut received).await;
    assert_eq!(received, raw);

    let recs = wait_records(&rig.metrics, 1).await;
    let rec = &recs[0];
    assert_eq!(rec.completion_tokens, Some(2), "only 8 delta bytes are counted; done/completed are not added again");
    assert_eq!(rec.prompt_tokens, Some(2), "prompt text is 8 bytes, estimated at four bytes per token");
    assert!(rec.tokens_estimated, "missing usage must stay flagged as estimated");
    let ttft = rec.ttft_ms.expect("delta text gives a measured TTFT without usage");
    assert_eq!(rec.ttft_source.as_deref(), Some("measured"));
    assert!(rec.total_ms > ttft);
    assert!(rec.decode_tps.is_some());
    assert!(rec.prefill_tps.is_some());
    assert_eq!(rec.speed_source.as_deref(), Some("estimated"));
    let text = serde_json::to_string(rec).unwrap();
    assert!(!text.contains("abcdefgh"), "no plaintext answer in metrics: {text}");
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn responses_stream_with_only_tool_arguments_and_empty_deltas_does_not_fabricate_metrics() {
    let fixture = Fixture::start("empty-alias").await;
    let rig = MetricsRig::start(&fixture, false).await;
    let c = client();
    let mut raw = sse(
        "response.created",
        json!({"type": "response.created", "response": {"id": "resp_empty", "status": "in_progress"}}),
    );
    raw.extend_from_slice(&sse(
        "response.function_call_arguments.delta",
        json!({"type": "response.function_call_arguments.delta", "delta": "{\"x\":1}"}),
    ));
    raw.extend_from_slice(&sse(
        "response.output_text.delta",
        json!({"type": "response.output_text.delta", "delta": ""}),
    ));
    raw.extend_from_slice(&sse(
        "response.output_text.delta",
        json!({"type": "response.output_text.delta", "delta": ""}),
    ));
    raw.extend_from_slice(&sse(
        "response.completed",
        json!({
            "type": "response.completed",
            "response": {
                "id": "resp_empty",
                "object": "response",
                "status": "completed",
                "output": [{
                    "type": "function_call",
                    "id": "fc_1",
                    "call_id": "call_1",
                    "name": "lookup",
                    "arguments": "{\"x\":1}",
                    "status": "completed"
                }]
            }
        }),
    ));
    fixture.plan("/v1/responses", ResponsePlan::stream("text/event-stream", vec![Chunk::now(raw.clone())]));

    let mut resp = c
        .post(format!("{}/v1/responses", rig.base()))
        .json(&json!({"model": "empty-alias", "input": "hello", "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let mut received = Vec::new();
    read_all(&mut resp, &mut received).await;
    assert_eq!(received, raw);

    let recs = wait_records(&rig.metrics, 1).await;
    let rec = &recs[0];
    assert_eq!(rec.completion_tokens, None, "tool arguments are not generated text tokens");
    assert_eq!(rec.ttft_ms, None, "there is no first output text");
    assert_eq!(rec.decode_tps, None, "no generation speed without measured output");
    assert_eq!(rec.prefill_tps, None);
    assert_eq!(rec.speed_source, None);
    assert!(!serde_json::to_string(rec).unwrap().contains("{\"x\":1}"));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn responses_disconnect_keeps_partial_text_estimate_without_fake_speed() {
    let fixture = Fixture::start("drop-alias").await;
    let rig = MetricsRig::start(&fixture, false).await;
    let c = client();
    let first = sse(
        "response.output_text.delta",
        json!({"type": "response.output_text.delta", "delta": "partial text!"}),
    );
    let gate = Arc::new(Semaphore::new(0));
    let dropped = fixture.plan(
        "/v1/responses",
        ResponsePlan::stream(
            "text/event-stream",
            vec![Chunk::delayed(first, 20), Chunk::gated(b"data: never\n\n".to_vec(), gate)],
        ),
    );

    let mut resp = c
        .post(format!("{}/v1/responses", rig.base()))
        .json(&json!({"model": "drop-alias", "input": "hello", "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    let mut received = Vec::new();
    read_until(&mut resp, &mut received, b"partial text!").await;
    drop(resp);

    let deadline = Instant::now() + Duration::from_secs(5);
    while !dropped.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "gateway did not drop the upstream stream after the client disconnected");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let recs = wait_records(&rig.metrics, 1).await;
    let rec = &recs[0];
    assert_eq!(rec.result, RequestResult::Cancelled);
    assert!(rec.client_aborted);
    assert_eq!(rec.completion_tokens, Some(4), "13 received bytes estimate to 4 tokens");
    assert!(rec.tokens_estimated);
    assert!(rec.ttft_ms.is_some());
    assert_eq!(rec.ttft_source.as_deref(), Some("measured"));
    assert_eq!(rec.decode_tps, None, "cancelled requests get no completion speed");
    assert_eq!(rec.prefill_tps, None);
    assert_eq!(rec.speed_source, None);
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn responses_non_streaming_uses_usage_and_estimates_output_text_without_it() {
    let fixture = Fixture::start("json-alias").await;
    let rig = MetricsRig::start(&fixture, false).await;
    let c = client();
    let with_usage = responses_message(
        "json-alias",
        "nonstream-answer",
        Some(json!({
            "input_tokens": 9,
            "input_tokens_details": {"cached_tokens": 3},
            "output_tokens": 5,
            "total_tokens": 14
        })),
    );
    fixture.plan(
        "/v1/responses",
        ResponsePlan::stream("application/json", vec![Chunk::now(with_usage.to_string().into_bytes())]).delay(25),
    );
    let without_usage = responses_message("json-alias", "12345678", None);
    fixture.plan(
        "/v1/responses",
        ResponsePlan::stream("application/json", vec![Chunk::now(without_usage.to_string().into_bytes())]).delay(25),
    );

    for _ in 0..2 {
        let resp = c
            .post(format!("{}/v1/responses", rig.base()))
            .json(&json!({"model": "json-alias", "input": "12345678", "stream": false}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        let _ = resp.bytes().await.unwrap();
    }
    let recs = wait_records(&rig.metrics, 2).await;
    let rec = &recs[0];
    assert_eq!((rec.prompt_tokens, rec.completion_tokens, rec.cached_tokens), (Some(9), Some(5), Some(3)));
    assert!(!rec.tokens_estimated);
    assert!(!rec.stream);
    assert_eq!(rec.ttft_ms, None, "non-streaming has no measured first-token time");
    assert!(rec.total_ms > 0);
    assert_close(rec.decode_tps.unwrap(), 5.0 * 1000.0 / rec.total_ms as f64, "non-stream decode tps");
    assert_eq!(rec.speed_source.as_deref(), Some("estimated"));

    let rec = &recs[1];
    assert_eq!(rec.prompt_tokens, Some(2));
    assert_eq!(rec.completion_tokens, Some(2), "output text is counted when usage is absent");
    assert!(rec.tokens_estimated);
    assert_eq!(rec.ttft_ms, None);
    assert!(rec.decode_tps.is_some());
    assert_eq!(rec.speed_source.as_deref(), Some("estimated"));
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_and_native_messages_metrics_remain_compatible() {
    let fixture = Fixture::start("compat-alias").await;
    let rig = MetricsRig::start(&fixture, true).await;
    let c = client();

    let chat_chunks = vec![
        Chunk::now(sse_data(json!({"choices": [{"index": 0, "delta": {"role": "assistant"}}]}))),
        Chunk::delayed(sse_data(json!({"choices": [{"index": 0, "delta": {"content": "chat text"}}]})), 20),
        Chunk::delayed(
            sse_data(json!({
                "choices": [{"index": 0, "finish_reason": "stop", "delta": {}}],
                "usage": {"prompt_tokens": 4, "completion_tokens": 2, "total_tokens": 6}
            })),
            20,
        ),
        Chunk::now(b"data: [DONE]\n\n".to_vec()),
    ];
    fixture.plan("/v1/chat/completions", ResponsePlan::stream("text/event-stream", chat_chunks));

    let mut chat = c
        .post(format!("{}/v1/chat/completions", rig.base()))
        .json(&json!({"model": "compat-alias", "stream": true, "messages": [{"role": "user", "content": "hello"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status().as_u16(), 200);
    let mut chat_bytes = Vec::new();
    read_all(&mut chat, &mut chat_bytes).await;
    assert!(chat_bytes.windows(6).any(|w| w == b"[DONE]"));

    let messages_chunks = vec![
        Chunk::now(sse(
            "message_start",
            json!({"type": "message_start", "message": {"usage": {"input_tokens": 12, "output_tokens": 0}}}),
        )),
        Chunk::delayed(
            sse(
                "content_block_delta",
                json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "hello"}}),
            ),
            20,
        ),
        Chunk::delayed(sse("message_delta", json!({"type": "message_delta", "usage": {"output_tokens": 7}})), 20),
    ];
    fixture.plan("/v1/messages", ResponsePlan::stream("text/event-stream", messages_chunks));
    let mut messages = c
        .post(format!("{}/v1/messages", rig.base()))
        .json(&json!({"model": "compat-alias", "max_tokens": 8, "stream": true, "messages": [{"role": "user", "content": "hello"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(messages.status().as_u16(), 200);
    let mut message_bytes = Vec::new();
    read_all(&mut messages, &mut message_bytes).await;
    assert!(message_bytes.windows(13).any(|w| w == b"message_delta"));

    let recs = wait_records(&rig.metrics, 2).await;
    let chat_rec = recs.iter().find(|r| r.path == "/v1/chat/completions").expect("chat record");
    assert_eq!((chat_rec.prompt_tokens, chat_rec.completion_tokens), (Some(4), Some(2)));
    assert!(!chat_rec.tokens_estimated);
    assert!(chat_rec.ttft_ms.is_some() && chat_rec.decode_tps.is_some());

    let messages_rec = recs.iter().find(|r| r.path == "/v1/messages").expect("messages record");
    assert_eq!((messages_rec.prompt_tokens, messages_rec.completion_tokens), (Some(12), Some(7)));
    assert!(!messages_rec.tokens_estimated);
    assert!(messages_rec.ttft_ms.is_some() && messages_rec.decode_tps.is_some());
    rig.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_responses_streams_keep_their_metrics_isolated() {
    let fixture = Fixture::start("concurrent-alias").await;
    let rig = MetricsRig::start(&fixture, false).await;
    let c = client();

    for (case, text, input_tokens, output_tokens) in [("a", "AAAA", 13, 7), ("b", "BBBB", 5, 3)] {
        let mut raw = sse(
            "response.output_text.delta",
            json!({"type": "response.output_text.delta", "delta": text}),
        );
        raw.extend_from_slice(&sse(
            "response.completed",
            json!({
                "type": "response.completed",
                "response": responses_message(
                    "concurrent-alias",
                    text,
                    Some(json!({"input_tokens": input_tokens, "output_tokens": output_tokens, "total_tokens": input_tokens + output_tokens}))
                )
            }),
        ));
        let path = format!("/v1/responses?case={case}");
        fixture.plan(
            &path,
            ResponsePlan::stream(
                "text/event-stream",
                vec![Chunk::delayed(raw, if case == "a" { 25 } else { 15 })],
            ),
        );
    }

    let base = rig.base();
    let ca = c.clone();
    let cb = c.clone();
    let base_a = base.clone();
    let base_b = base.clone();
    let a = tokio::spawn(async move {
        let resp = ca
            .post(format!("{base_a}/v1/responses?case=a"))
            .json(&json!({"model": "model-a", "input": "hello", "stream": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        resp.bytes().await.unwrap()
    });
    let b = tokio::spawn(async move {
        let resp = cb
            .post(format!("{base_b}/v1/responses?case=b"))
            .json(&json!({"model": "model-b", "input": "hello", "stream": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200);
        resp.bytes().await.unwrap()
    });
    let (a_bytes, b_bytes) = tokio::join!(a, b);
    assert!(String::from_utf8_lossy(&a_bytes.unwrap()).contains("AAAA"));
    assert!(String::from_utf8_lossy(&b_bytes.unwrap()).contains("BBBB"));

    let recs = wait_records(&rig.metrics, 2).await;
    let ra = recs.iter().find(|r| r.requested_model.as_deref() == Some("model-a")).expect("record a");
    let rb = recs.iter().find(|r| r.requested_model.as_deref() == Some("model-b")).expect("record b");
    assert_eq!((ra.prompt_tokens, ra.completion_tokens), (Some(13), Some(7)));
    assert_eq!((rb.prompt_tokens, rb.completion_tokens), (Some(5), Some(3)));
    assert!(!ra.tokens_estimated && !rb.tokens_estimated);
    assert!(ra.ttft_ms.is_some() && rb.ttft_ms.is_some());
    assert!(ra.decode_tps.is_some() && rb.decode_tps.is_some());
    rig.stop().await;
}
