//! One-click speed test of the running model.
//!
//! A short fixed benchmark against the model that is loaded now: after a small warm-up request, one case with about
//! 512 prompt tokens and one with about 2048, each generating 128 tokens at temperature 0. For every case it
//! measures
//!
//! * **time to first token** (`ttft_ms`): from sending the request to the first generated text, measured here;
//! * **prefill speed** (`prefill_tps`, prompt tokens per second) and **decode speed** (`decode_tps`, generated tokens
//!   per second): the engine's own `timings` when it sends them (`speed_source: "engine"`), else worked out from the
//!   stream (`"measured"`: prefill from the prompt size and the time to first token, decode from the time between the
//!   first and the last token).
//!
//! The prompt is made of ordinary words; its token count is read from the engine's `usage` (and the length of the
//! second case is scaled from the first, so "about 2048" is close). The requests go straight to the engine with
//! `cache_prompt: false` and `ignore_eos: true`, so each case really processes its prompt and generates all 128 tokens.
//! They do not pass through the gateway and do not appear in the request history; the monitor shows the model as
//! generating while the test runs.
//!
//! One test at a time ([`BenchState`]), cancelable. A completed run is appended as one JSON line to
//! `<library>/metrics/benchmarks.jsonl` (never pruned) with the engine, build, model, options, preset, profile and a
//! hardware summary, so runs of different engines or builds on the same model can be compared.
//!
//! Routes (see [`crate::routes`]): `POST /plinth/v1/bench`, `POST /plinth/v1/bench/cancel`, `GET /plinth/v1/bench`,
//! `GET /plinth/v1/bench/results`.

use plinth_core::msg::Code;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::host::{EngineHost, RunInfo};
use crate::library::Library;
use crate::manage::{Inner, ManageError};
use crate::metrics;
use crate::types::EngineId;

/// The prompt sizes of the cases (tokens, approximately) and how many tokens each generates.
pub const PROMPT_TOKENS: [u32; 2] = [512, 2048];
pub const GEN_TOKENS: u32 = 128;
/// Where completed runs are kept, below the library.
pub const RESULTS_FILE: &str = "metrics/benchmarks.jsonl";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaseResult {
    /// The prompt size asked for.
    pub target_prompt_tokens: u32,
    /// What the engine counted (or an estimate when it did not say).
    pub prompt_tokens: u64,
    pub generated_tokens: u64,
    pub ttft_ms: Option<f64>,
    pub prefill_tps: Option<f64>,
    pub decode_tps: Option<f64>,
    /// `engine` (its own timings) or `measured` (worked out from the stream).
    pub speed_source: String,
    pub total_ms: f64,
    /// This case could not run (for example the context is too small); the others still did.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// Prefill speed of the longest case that ran (the steadiest figure).
    pub prefill_tps: Option<f64>,
    /// Average decode speed of the cases that ran.
    pub decode_tps: Option<f64>,
    /// Time to first token of the shortest case that ran.
    pub ttft_ms: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchResult {
    pub id: u64,
    pub started_ms: i64,
    pub finished_ms: i64,
    /// `completed`, `cancelled` or `failed`.
    pub status: String,
    pub error: Option<String>,
    pub engine: String,
    pub build: Value,
    pub model: String,
    pub model_file: String,
    pub alias: String,
    /// The launch options the model runs with (context, layers, projector, draft ...).
    pub options: Value,
    pub preset: String,
    pub origin: String,
    pub hardware: Value,
    pub cases: Vec<CaseResult>,
    pub summary: Summary,
    /// Remarks in plain words.
    pub notes: Vec<String>,
}

/// What is running now, for `GET /bench`.
#[derive(Debug, Clone, Serialize)]
pub struct BenchProgress {
    pub id: u64,
    pub started_ms: i64,
    pub model: String,
    /// What it is doing: `warm-up`, `prompt 512`, `prompt 2048` ...
    pub step: String,
    pub steps_done: u32,
    pub steps_total: u32,
}

struct Active {
    progress: BenchProgress,
    cancel: watch::Sender<bool>,
}

#[derive(Default)]
struct Slots {
    active: Option<Active>,
    last: Option<BenchResult>,
}

/// One test at a time.
#[derive(Default)]
pub struct BenchState {
    slots: Mutex<Slots>,
    seq: AtomicU64,
}

impl BenchState {
    pub fn is_running(&self) -> bool {
        self.slots.lock().unwrap().active.is_some()
    }

    /// `{running, progress, last}`
    pub fn status(&self) -> Value {
        let s = self.slots.lock().unwrap();
        json!({"running": s.active.is_some(), "progress": s.active.as_ref().map(|a| &a.progress), "last": s.last})
    }

    /// Asks the running test to stop. False when none runs.
    pub fn cancel(&self) -> bool {
        match &self.slots.lock().unwrap().active {
            Some(a) => {
                let _ = a.cancel.send(true);
                true
            }
            None => false,
        }
    }

    fn step(&self, step: &str, done: u32) {
        if let Some(a) = self.slots.lock().unwrap().active.as_mut() {
            a.progress.step = step.to_string();
            a.progress.steps_done = done;
        }
    }
}

/// Starts the test on the running model and returns at once; progress is in [`BenchState::status`].
pub(crate) async fn start(me: &Arc<Inner>) -> Result<Value, ManageError> {
    let host = me.host.upgrade().ok_or_else(|| ManageError::new(503, Code::Unavailable, "Plinth is shutting down"))?;
    let run = host.running().ok_or_else(|| ManageError::new(409, Code::NoModelRunning, "No model is running. Load one first, then run the speed test."))?;
    let (tx, rx) = watch::channel(false);
    let id = me.bench.seq.fetch_add(1, Ordering::Relaxed) + 1;
    {
        let mut s = me.bench.slots.lock().unwrap();
        if let Some(a) = &s.active {
            return Err(ManageError::new(409, Code::BenchRunning, format!("a speed test is already running ({})", a.progress.step)).with("step", a.progress.step.to_string()));
        }
        s.active = Some(Active {
            progress: BenchProgress { id, started_ms: metrics::now_ms(), model: run.model_name.clone(), step: "starting".into(), steps_done: 0, steps_total: 1 + PROMPT_TOKENS.len() as u32 },
            cancel: tx,
        });
    }
    let me2 = me.clone();
    let lib = me.library.clone();
    tokio::spawn(async move {
        let result = run_all(&me2, &host, &run, id, rx).await;
        if result.status == "completed" {
            if let Err(e) = append_result(&lib, &result) {
                tracing_note(&e);
            }
        }
        let mut s = me2.bench.slots.lock().unwrap();
        s.active = None;
        s.last = Some(result);
    });
    Ok(me.bench.status())
}

fn tracing_note(_e: &str) {
    // The run is still reported by GET /bench; a history file that cannot be written is not worth failing the test.
}

fn api_url(port: u16, path: &str) -> String {
    format!("http://127.0.0.1:{port}{path}")
}

async fn run_all(me: &Arc<Inner>, host: &Arc<EngineHost>, run: &RunInfo, id: u64, mut cancel: watch::Receiver<bool>) -> BenchResult {
    let started_ms = metrics::now_ms();
    // the monitor shows "generating" while the test runs, and the idle timer leaves the model alone
    let _busy = host.metrics.begin_request();
    host.gateway.touch_activity();
    let mut res = BenchResult {
        id,
        started_ms,
        finished_ms: started_ms,
        status: "failed".into(),
        error: None,
        engine: run.engine.as_str().to_string(),
        build: json!({"version": run.build.version, "backend": run.build.backend.as_str(), "commit": run.commit}),
        model: run.model_name.clone(),
        model_file: run.model_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        alias: run.alias.clone(),
        options: serde_json::to_value(&run.options).unwrap_or(Value::Null),
        preset: run.preset.as_str().to_string(),
        origin: serde_json::to_value(run.origin).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default(),
        hardware: hardware_summary(run),
        cases: vec![],
        summary: Summary { prefill_tps: None, decode_tps: None, ttft_ms: None },
        notes: vec![],
    };
    let client = match crate::download::http_client_builder().no_proxy().connect_timeout(Duration::from_secs(5)).build() {
        Ok(c) => c,
        Err(e) => {
            res.error = Some(e.to_string());
            return res;
        }
    };
    let port = run.port;
    let n_ctx = context_of(&client, port).await;
    // Engines may publish the loaded model under a name of their own (NInfer uses the file stem,
    // not the instance alias); resolve it so the warm-up never asks for a name the engine lacks.
    let model_id = resolve_model_id(&client, port, &run.alias).await;

    // warm-up: loads caches, and tells how many tokens a word is worth (two sizes, so the fixed instruction in front
    // of the words does not skew it)
    me.bench.step("warm-up", 0);
    let (small, large) = (32u32, 96u32);
    let mut counted = Vec::new();
    for words in [small, large] {
        match one_request(&client, port, run.engine, &model_id, &prompt_words(words), 8, &mut cancel).await {
            Ok(r) => counted.push(r.prompt_tokens),
            Err(Stop::Cancelled) => return finish(res, "cancelled", None),
            Err(Stop::Failed(e)) => return finish(res, "failed", Some(format!("The warm-up request failed: {e}"))),
        }
    }
    let (mut tokens_per_word, mut fixed_tokens) = (1.3f64, 0.0f64);
    if counted[1] > counted[0] {
        tokens_per_word = ((counted[1] - counted[0]) as f64 / f64::from(large - small)).clamp(0.5, 6.0);
        fixed_tokens = (counted[0] as f64 - f64::from(small) * tokens_per_word).max(0.0);
    } else {
        res.notes.push("The engine did not report token counts, so the prompt sizes are estimated at 1.3 tokens per word.".into());
    }

    for (i, target) in PROMPT_TOKENS.iter().enumerate() {
        me.bench.step(&format!("prompt {target}"), 1 + i as u32);
        host.gateway.touch_activity();
        if let Some(c) = n_ctx {
            if u64::from(*target + GEN_TOKENS + 16) > c {
                res.cases.push(case_error(*target, format!("the model runs with a context of {c} tokens, too small for this case; use a longer-context preset")));
                continue;
            }
        }
        let words = (((f64::from(*target) - fixed_tokens) / tokens_per_word).round() as u32).max(8);
        match one_request(&client, port, run.engine, &model_id, &prompt_words(words), GEN_TOKENS, &mut cancel).await {
            Ok(r) => res.cases.push(r.into_case(*target)),
            Err(Stop::Cancelled) => {
                res.summary = summarize(&res.cases);
                return finish(res, "cancelled", None);
            }
            Err(Stop::Failed(e)) => res.cases.push(case_error(*target, e)),
        }
    }
    res.summary = summarize(&res.cases);
    if res.cases.iter().all(|c| c.error.is_some()) {
        let why = res.cases.first().and_then(|c| c.error.clone());
        return finish(res, "failed", why);
    }
    finish(res, "completed", None)
}

fn finish(mut r: BenchResult, status: &str, error: Option<String>) -> BenchResult {
    r.status = status.to_string();
    r.error = error;
    r.finished_ms = metrics::now_ms();
    r
}

fn case_error(target: u32, e: String) -> CaseResult {
    CaseResult { target_prompt_tokens: target, prompt_tokens: 0, generated_tokens: 0, ttft_ms: None, prefill_tps: None, decode_tps: None, speed_source: "none".into(), total_ms: 0.0, error: Some(e) }
}

fn hardware_summary(run: &RunInfo) -> Value {
    let gpu = run.hardware.primary_gpu();
    json!({
        "gpu": gpu.map(|g| g.name.clone()),
        "vram_total_mib": gpu.map(|g| g.vram_total_mib),
        "driver": gpu.and_then(|g| g.driver_version.clone()),
        "ram_total_bytes": run.hardware.ram_total_bytes,
    })
}

fn avg(v: impl Iterator<Item = f64>) -> Option<f64> {
    let (s, n) = v.fold((0.0, 0u32), |(s, n), x| (s + x, n + 1));
    (n > 0).then(|| s / f64::from(n))
}

pub(crate) fn summarize(cases: &[CaseResult]) -> Summary {
    let ok: Vec<&CaseResult> = cases.iter().filter(|c| c.error.is_none()).collect();
    Summary {
        prefill_tps: ok.last().and_then(|c| c.prefill_tps),
        decode_tps: avg(ok.iter().filter_map(|c| c.decode_tps)),
        ttft_ms: ok.first().and_then(|c| c.ttft_ms),
    }
}

/// The text of a prompt: `words` plain words that do not repeat in a way a cache or a sampler could exploit.
pub(crate) fn prompt_words(words: u32) -> String {
    const W: [&str; 24] = [
        "river", "stone", "window", "paper", "garden", "engine", "silver", "morning", "bridge", "winter", "candle", "harbor", "forest", "mirror", "island", "thunder", "copper", "meadow", "lantern", "valley", "market", "summer",
        "castle", "anchor",
    ];
    let mut s = String::from("Read the following list of words and then write a long story that uses many of them.\n");
    for i in 0..words {
        // a slowly changing pattern, so the words are not one repeated block
        let w = W[((i * 7 + i / 24 * 5) % 24) as usize];
        s.push_str(w);
        s.push(if i % 12 == 11 { '\n' } else { ' ' });
    }
    s
}

enum Stop {
    Cancelled,
    Failed(String),
}

#[derive(Debug, Default)]
struct Measured {
    prompt_tokens: u64,
    generated_tokens: u64,
    ttft_ms: Option<f64>,
    prefill_tps: Option<f64>,
    decode_tps: Option<f64>,
    from_engine: bool,
    total_ms: f64,
}

impl Measured {
    fn into_case(self, target: u32) -> CaseResult {
        CaseResult {
            target_prompt_tokens: target,
            prompt_tokens: self.prompt_tokens,
            generated_tokens: self.generated_tokens,
            ttft_ms: self.ttft_ms,
            prefill_tps: self.prefill_tps,
            decode_tps: self.decode_tps,
            speed_source: if self.from_engine { "engine" } else { "measured" }.into(),
            total_ms: self.total_ms,
            error: None,
        }
    }
}

/// `n_ctx` of llama.cpp's server (`/props`), when it answers.
async fn context_of(c: &reqwest::Client, port: u16) -> Option<u64> {
    let v: Value = c.get(api_url(port, "/props")).timeout(Duration::from_secs(3)).send().await.ok()?.json().await.ok()?;
    v.pointer("/default_generation_settings/n_ctx").and_then(Value::as_u64)
}

/// Which request shape a bench case takes, by engine. PolyStrata's and Strata's control servers have no
/// `/v1/completions` (only chat, messages and responses), so they are asked through chat with
/// `stream: false`; every other engine keeps the streamed completions request and its timing
/// measurement exactly as before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BenchKind {
    Completions,
    Chat,
}

pub(crate) fn bench_kind(engine: EngineId) -> BenchKind {
    if matches!(engine, EngineId::Polystrata | EngineId::Strata | EngineId::Ninfer) { BenchKind::Chat } else { BenchKind::Completions }
}

/// The body of one bench request for `kind`: streamed completions as before, or one non-streamed
/// chat completion whose result is timed as a whole.
fn bench_body(kind: BenchKind, alias: &str, prompt: &str, max_tokens: u32) -> Value {
    match kind {
        BenchKind::Completions => json!({
            "model": alias,
            "prompt": prompt,
            "max_tokens": max_tokens,
            "temperature": 0,
            "stream": true,
            "stream_options": {"include_usage": true},
            "cache_prompt": false,
            "ignore_eos": true,
        }),
        BenchKind::Chat => json!({
            "model": alias,
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": max_tokens,
            "temperature": 0,
            "stream": true,
            "stream_options": {"include_usage": true},
            "cache_prompt": false,
            "ignore_eos": true,
            // The engine's own default is to think (PolyStrata/Strata with Qwen4 at `high`), and a
            // warm-up of 8 tokens would come back as `reasoning_content` only, with no answer
            // text at all. Both fields the control server reads are written, so the request
            // itself says no reasoning; the body has no client fields to merge with.
            "chat_template_kwargs": {"enable_thinking": false},
            "reasoning_effort": "none",
        }),
    }
}

/// The generated text of one streamed completions event: `choices[0].text`.
fn completions_text(v: &Value) -> &str {
    v.pointer("/choices/0/text").and_then(Value::as_str).unwrap_or("")
}

/// What a bench response actually produced, whichever shape it came in. Only the answer text
/// counts as output: `reasoning_content` is the fallback signal, never the output, so a reply
/// that carries only reasoning is reported as reasoning-only and fails the case.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ReplyText {
    /// The answer text itself (`choices[0].text`, or `choices[0].message.content`).
    Content(String),
    /// No answer text, but the engine sent reasoning: reported, never counted as output.
    ReasoningOnly,
    /// Neither answer text nor reasoning was seen.
    Empty,
}

/// The text of a (non-streamed) chat reply: `choices[0].message.content`, with
/// `reasoning_content` beside it only as the reasoning-only signal.
fn chat_reply_text(v: &Value) -> ReplyText {
    if let Some(c) = v.pointer("/choices/0/message/content").and_then(Value::as_str) {
        if !c.is_empty() {
            return ReplyText::Content(c.to_string());
        }
    }
    if v.pointer("/choices/0/message/reasoning_content").and_then(Value::as_str).is_some_and(|r| !r.is_empty()) {
        return ReplyText::ReasoningOnly;
    }
    // A reply with neither field at all (or empty ones) produced no answer.
    ReplyText::Empty
}

/// One request against the running engine, measured the way its shape allows: streamed for
/// completions (time to first token from the stream), non-streamed for chat (the whole reply is
/// the measurement, so prefill is worked out from the total time and decode from the engine's
/// `timings` when it sends them).
/// The id the running engine answers to: the configured alias when the engine lists it, else the
/// first id it reports, else the alias unchanged (a benchmark then fails with the engine's own words).
async fn resolve_model_id(c: &reqwest::Client, port: u16, alias: &str) -> String {
    if let Ok(resp) = c.get(api_url(port, "/v1/models")).timeout(Duration::from_secs(3)).send().await {
        if let Ok(v) = resp.json::<serde_json::Value>().await {
            let ids: Vec<String> = v
                .get("data")
                .and_then(serde_json::Value::as_array)
                .map(|a| a.iter().filter_map(|m| m.get("id").and_then(serde_json::Value::as_str).map(str::to_string)).collect())
                .unwrap_or_default();
            if ids.iter().any(|i| i == alias) {
                return alias.to_string();
            }
            if let Some(first) = ids.first() {
                return first.clone();
            }
        }
    }
    alias.to_string()
}

async fn one_request(c: &reqwest::Client, port: u16, engine: EngineId, alias: &str, prompt: &str, max_tokens: u32, cancel: &mut watch::Receiver<bool>) -> Result<Measured, Stop> {
    let kind = bench_kind(engine);
    let (path, body) = match kind {
        BenchKind::Completions => ("/v1/completions", bench_body(kind, alias, prompt, max_tokens)),
        BenchKind::Chat => ("/v1/chat/completions", bench_body(kind, alias, prompt, max_tokens)),
    };
    let t0 = Instant::now();
    let send = c.post(api_url(port, path)).json(&body).send();
    let resp = tokio::select! {
        r = send => r.map_err(|e| Stop::Failed(format!("the engine did not answer: {e}")))?,
        _ = cancel.wait_for(|v| *v) => return Err(Stop::Cancelled),
    };
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let msg = serde_json::from_str::<Value>(&text).ok().and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(String::from)).unwrap_or(text);
        return Err(Stop::Failed(format!("the engine answered {status}: {}", msg.chars().take(300).collect::<String>())));
    }
    if kind == BenchKind::Chat {
        return chat_request(resp, t0, prompt, cancel).await;
    }
    let mut stream = resp.bytes_stream();
    let mut parser = SseParser::default();
    let mut m = Measured::default();
    let (mut first, mut last): (Option<Instant>, Option<Instant>) = (None, None);
    let mut chunks = 0u64;
    let mut timings: Option<Value> = None;
    loop {
        let next = tokio::select! {
            n = stream.next() => n,
            _ = cancel.wait_for(|v| *v) => return Err(Stop::Cancelled),
        };
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| Stop::Failed(format!("the stream broke: {e}")))?;
        for ev in parser.push(&chunk) {
            let Some(v) = ev else { continue };
            if v.get("error").is_some() {
                return Err(Stop::Failed(format!("the engine reported an error: {}", v["error"])));
            }
            let text = completions_text(&v);
            if !text.is_empty() {
                let now = Instant::now();
                first.get_or_insert(now);
                last = Some(now);
                chunks += 1;
            }
            if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
                m.prompt_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(m.prompt_tokens);
                m.generated_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(m.generated_tokens);
            }
            if let Some(t) = v.get("timings").filter(|t| t.is_object()) {
                timings = Some(t.clone());
            }
        }
    }
    let end = Instant::now();
    m.total_ms = end.duration_since(t0).as_secs_f64() * 1000.0;
    if m.generated_tokens == 0 {
        m.generated_tokens = chunks;
    }
    if m.prompt_tokens == 0 {
        // no usage: about 1.3 tokens a word (the prompt has a one-line instruction in front)
        m.prompt_tokens = (prompt.split_whitespace().count() as f64 * 1.3).round() as u64;
    }
    m.ttft_ms = first.map(|f| f.duration_since(t0).as_secs_f64() * 1000.0);
    // The engine's own figures when it sent them; llama.cpp's `prompt_per_second` and `predicted_per_second`.
    if let Some(t) = &timings {
        let p = t.get("prompt_per_second").and_then(Value::as_f64).filter(|x| *x > 0.0);
        let d = t.get("predicted_per_second").and_then(Value::as_f64).filter(|x| *x > 0.0);
        if p.is_some() || d.is_some() {
            m.prefill_tps = p;
            m.decode_tps = d;
            m.from_engine = true;
        }
    }
    if m.prefill_tps.is_none() {
        if let Some(t) = m.ttft_ms.filter(|t| *t > 0.0) {
            m.prefill_tps = Some(m.prompt_tokens as f64 / (t / 1000.0));
        }
    }
    if m.decode_tps.is_none() {
        if let (Some(f), Some(l)) = (first, last) {
            let secs = l.duration_since(f).as_secs_f64();
            if secs > 0.0 && m.generated_tokens > 1 {
                m.decode_tps = Some((m.generated_tokens - 1) as f64 / secs);
            }
        }
    }
    if m.generated_tokens == 0 {
        return Err(Stop::Failed("the engine generated no text".into()));
    }
    Ok(m)
}

/// One non-streamed chat reply, measured as a whole: the total time is the measurement, and the
/// engine's `timings` (when it sends them) still give its own prefill and decode speeds. Without
/// them, prefill is worked out from the prompt size over the total time and decode is left unset
/// rather than guessed from a request that arrived in one piece.
async fn chat_request(resp: reqwest::Response, t0: Instant, prompt: &str, cancel: &mut watch::Receiver<bool>) -> Result<Measured, Stop> {
    let sse = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.contains("text/event-stream"))
        .unwrap_or(false);
    if !sse {
        return chat_request_json(resp, t0, prompt, cancel).await;
    }
    let mut stream = resp.bytes_stream();
    let mut parser = SseParser::default();
    let mut m = Measured::default();
    let (mut first, mut last): (Option<Instant>, Option<Instant>) = (None, None);
    let mut chunks = 0u64;
    let mut timings: Option<Value> = None;
    loop {
        let next = tokio::select! {
            n = stream.next() => n,
            _ = cancel.wait_for(|v| *v) => return Err(Stop::Cancelled),
        };
        let Some(chunk) = next else { break };
        let chunk = chunk.map_err(|e| Stop::Failed(format!("the stream broke: {e}")))?;
        for ev in parser.push(&chunk) {
            let Some(v) = ev else { continue };
            if v.get("error").is_some() {
                return Err(Stop::Failed(format!("the engine reported an error: {}", v["error"])));
            }
            let text = v.pointer("/choices/0/delta/content").and_then(Value::as_str).unwrap_or("");
            if !text.is_empty() {
                let now = Instant::now();
                first.get_or_insert(now);
                last = Some(now);
                chunks += 1;
            }
            if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
                m.prompt_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(m.prompt_tokens);
                m.generated_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(m.generated_tokens);
            }
            if let Some(t) = v.get("timings").filter(|t| t.is_object()) {
                timings = Some(t.clone());
            }
        }
    }
    let end = Instant::now();
    m.total_ms = end.duration_since(t0).as_secs_f64() * 1000.0;
    if m.generated_tokens == 0 {
        m.generated_tokens = chunks;
    }
    if m.prompt_tokens == 0 {
        m.prompt_tokens = (prompt.split_whitespace().count() as f64 * 1.3).round() as u64;
    }
    m.ttft_ms = first.map(|f| f.duration_since(t0).as_secs_f64() * 1000.0);
    if let Some(t) = &timings {
        let p = t.get("prompt_per_second").and_then(Value::as_f64).filter(|x| *x > 0.0);
        let d = t.get("predicted_per_second").and_then(Value::as_f64).filter(|x| *x > 0.0);
        if p.is_some() || d.is_some() {
            m.prefill_tps = p;
            m.decode_tps = d;
            m.from_engine = true;
        }
    }
    if m.prefill_tps.is_none() {
        if let Some(t) = m.ttft_ms.filter(|t| *t > 0.0) {
            m.prefill_tps = Some(m.prompt_tokens as f64 / (t / 1000.0));
        }
    }
    if m.decode_tps.is_none() {
        if let (Some(f), Some(l)) = (first, last) {
            let secs = l.duration_since(f).as_secs_f64();
            if secs > 0.0 && m.generated_tokens > 1 {
                m.decode_tps = Some((m.generated_tokens - 1) as f64 / secs);
            }
        }
    }
    if m.generated_tokens == 0 {
        return Err(Stop::Failed("the engine generated no text".into()));
    }
    Ok(m)
}

async fn chat_request_json(resp: reqwest::Response, t0: Instant, prompt: &str, cancel: &mut watch::Receiver<bool>) -> Result<Measured, Stop> {
    let reading = resp.json::<Value>();
    let v = tokio::select! {
        r = reading => r.map_err(|e| Stop::Failed(format!("the engine's reply could not be read: {e}")))?,
        _ = cancel.wait_for(|v| *v) => return Err(Stop::Cancelled),
    };
    if v.get("error").is_some() {
        return Err(Stop::Failed(format!("the engine reported an error: {}", v["error"])));
    }
    // Only the answer text counts as generated output. A reply carrying only reasoning is a
    // failed case with a plain reason, never a measured output token.
    match chat_reply_text(&v) {
        ReplyText::Content(_) => {}
        ReplyText::ReasoningOnly => return Err(Stop::Failed("the engine answered with reasoning only and no answer text".into())),
        ReplyText::Empty => return Err(Stop::Failed("the engine generated no text".into())),
    }
    let end = Instant::now();
    let mut m = Measured::default();
    m.total_ms = end.duration_since(t0).as_secs_f64() * 1000.0;
    if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
        m.prompt_tokens = u.get("prompt_tokens").and_then(Value::as_u64).unwrap_or(m.prompt_tokens);
        m.generated_tokens = u.get("completion_tokens").and_then(Value::as_u64).unwrap_or(m.generated_tokens);
    }
    // The engine's own timings when it sends them, as on the completions route.
    if let Some(t) = v.get("timings").filter(|t| t.is_object()) {
        let p = t.get("prompt_per_second").and_then(Value::as_f64).filter(|x| *x > 0.0);
        let d = t.get("predicted_per_second").and_then(Value::as_f64).filter(|x| *x > 0.0);
        if p.is_some() || d.is_some() {
            m.prefill_tps = p;
            m.decode_tps = d;
            m.from_engine = true;
        }
    }
    if m.prompt_tokens == 0 {
        // no usage: about 1.3 tokens a word (the prompt has a one-line instruction in front)
        m.prompt_tokens = (prompt.split_whitespace().count() as f64 * 1.3).round() as u64;
    }
    if m.generated_tokens == 0 {
        // The reply carried answer text but no count: count its words' characters as a rough
        // token estimate is worse than saying so, so the case fails plainly below.
        return Err(Stop::Failed("the engine generated no text".into()));
    }
    // A chat reply arrives whole, so there is no first-token time to measure; the total covers
    // prefill and decode together. Without engine timings, prefill over the total is the only
    // honest derived figure, and decode stays unset.
    m.ttft_ms = None;
    if m.prefill_tps.is_none() && m.total_ms > 0.0 {
        m.prefill_tps = Some(m.prompt_tokens as f64 / (m.total_ms / 1000.0));
    }
    Ok(m)
}

/// Splits a server-sent-events body into the JSON of its `data:` lines (`None` for `[DONE]`).
#[derive(Default)]
pub(crate) struct SseParser {
    buf: Vec<u8>,
}

impl SseParser {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> Vec<Option<Value>> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.buf.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line);
            let line = line.trim();
            if let Some(d) = line.strip_prefix("data:") {
                let d = d.trim();
                if d == "[DONE]" {
                    out.push(None);
                } else if let Ok(v) = serde_json::from_str::<Value>(d) {
                    out.push(Some(v));
                }
            }
        }
        out
    }
}

fn append_result(lib: &Library, r: &BenchResult) -> Result<(), String> {
    let path = lib.root().join(RESULTS_FILE);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let line = serde_json::to_string(r).map_err(|e| e.to_string())?;
    writeln!(f, "{line}").map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Completed runs, newest first. `model` matches the model name or file, `engine` the engine id.
pub fn read_results(lib: &Library, model: Option<&str>, engine: Option<&str>, limit: usize) -> Vec<BenchResult> {
    let Ok(text) = std::fs::read_to_string(lib.root().join(RESULTS_FILE)) else { return vec![] };
    let mut out: Vec<BenchResult> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<BenchResult>(l).ok())
        .filter(|r| model.is_none_or(|m| r.model == m || r.model_file == m || r.alias == m))
        .filter(|r| engine.is_none_or(|e| r.engine == e))
        .collect();
    out.reverse();
    out.truncate(limit);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompts_have_the_asked_number_of_words_and_do_not_repeat_as_one_block() {
        let p = prompt_words(300);
        let body: Vec<&str> = p.lines().skip(1).flat_map(|l| l.split_whitespace()).collect();
        assert_eq!(body.len(), 300);
        assert!(body[..24] != body[24..48], "the pattern shifts");
        assert_eq!(prompt_words(300), p, "deterministic");
    }

    #[test]
    fn sse_lines_are_parsed_across_chunk_boundaries() {
        let mut p = SseParser::default();
        let a = p.push(b"data: {\"choices\":[{\"text\":\"Hel");
        assert!(a.is_empty());
        let b = p.push(b"lo\"}]}\n\ndata: [DONE]\n\n: comment\n");
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].as_ref().unwrap()["choices"][0]["text"], "Hello");
        assert!(b[1].is_none());
    }

    #[test]
    fn the_summary_takes_the_longest_prefill_the_average_decode_and_the_shortest_ttft() {
        let case = |t: u32, ttft: f64, pre: f64, dec: f64| CaseResult {
            target_prompt_tokens: t,
            prompt_tokens: u64::from(t),
            generated_tokens: 128,
            ttft_ms: Some(ttft),
            prefill_tps: Some(pre),
            decode_tps: Some(dec),
            speed_source: "engine".into(),
            total_ms: 1.0,
            error: None,
        };
        let s = summarize(&[case(512, 100.0, 5000.0, 80.0), case(2048, 450.0, 4500.0, 60.0)]);
        assert_eq!((s.ttft_ms, s.prefill_tps, s.decode_tps), (Some(100.0), Some(4500.0), Some(70.0)));
        // a case that could not run is left out
        let s = summarize(&[case(512, 100.0, 5000.0, 80.0), case_error(2048, "too small".into())]);
        assert_eq!((s.prefill_tps, s.decode_tps), (Some(5000.0), Some(80.0)));
    }

    #[test]
    fn results_are_read_newest_first_and_filtered() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let mk = |id: u64, model: &str, engine: &str| BenchResult {
            id,
            started_ms: id as i64,
            finished_ms: id as i64,
            status: "completed".into(),
            error: None,
            engine: engine.into(),
            build: json!({}),
            model: model.into(),
            model_file: format!("{model}.gguf"),
            alias: model.into(),
            options: json!({}),
            preset: "balanced".into(),
            origin: "manual".into(),
            hardware: json!({}),
            cases: vec![],
            summary: Summary { prefill_tps: None, decode_tps: None, ttft_ms: None },
            notes: vec![],
        };
        for r in [mk(1, "a", "llama_cpp"), mk(2, "b", "llama_cpp"), mk(3, "a", "strata")] {
            append_result(&lib, &r).unwrap();
        }
        assert_eq!(read_results(&lib, None, None, 10).iter().map(|r| r.id).collect::<Vec<_>>(), [3, 2, 1]);
        assert_eq!(read_results(&lib, Some("a"), None, 10).iter().map(|r| r.id).collect::<Vec<_>>(), [3, 1]);
        assert_eq!(read_results(&lib, Some("a"), Some("llama_cpp"), 10).len(), 1);
        assert_eq!(read_results(&lib, None, None, 2).len(), 2);
    }

    #[test]
    fn the_chat_engines_use_chat_and_it_turns_thinking_off_the_other_engines_keep_streamed_completions() {
        assert_eq!(bench_kind(EngineId::Polystrata), BenchKind::Chat);
        assert_eq!(bench_kind(EngineId::Strata), BenchKind::Chat, "Strata has no /v1/completions either");
        for e in [EngineId::LlamaCpp, EngineId::Basalt] {
            assert_eq!(bench_kind(e), BenchKind::Completions, "{e}");
        }
        // the requests themselves: completions keep the streamed shape, chat is one
        // non-streamed message request (PolyStrata/Strata have no /v1/completions at all)
        let c = bench_body(BenchKind::Completions, "alias", "hello world", 8);
        assert_eq!(c["prompt"], "hello world");
        assert_eq!(c["stream"], true);
        assert_eq!(c["stream_options"]["include_usage"], true);
        assert!(c.get("messages").is_none());
        // the completions body does not carry the chat-only switches
        assert!(c.get("chat_template_kwargs").is_none(), "{c}");
        assert!(c.get("reasoning_effort").is_none(), "{c}");
        let h = bench_body(BenchKind::Chat, "alias", "hello world", 8);
        assert_eq!(h["messages"][0]["role"], "user");
        assert_eq!(h["messages"][0]["content"], "hello world");
        assert_eq!(h["stream"], false);
        assert!(h.get("prompt").is_none());
        assert!(h.get("stream_options").is_none());
        // reasoning is turned off explicitly, in both fields the control server reads
        assert_eq!(h["chat_template_kwargs"]["enable_thinking"], false, "{h}");
        assert_eq!(h["reasoning_effort"], "none", "{h}");
        for b in [&c, &h] {
            assert_eq!(b["model"], "alias");
            assert_eq!(b["max_tokens"], 8);
            assert_eq!(b["temperature"], 0);
            assert_eq!(b["cache_prompt"], false);
            assert_eq!(b["ignore_eos"], true);
        }
    }

    #[test]
    fn reply_text_reads_each_shape_and_reasoning_is_never_the_answer() {
        // completions text (the streamed events of every other engine)
        assert_eq!(completions_text(&json!({"choices": [{"text": "Hel"}]})), "Hel");
        assert_eq!(completions_text(&json!({"choices": [{"delta": {"content": "lo"}}]})), "", "chat deltas are not completions text");
        assert_eq!(completions_text(&json!({})), "");
        // a chat answer: content is the output, whatever reasoning sits beside it
        assert_eq!(chat_reply_text(&json!({"choices": [{"message": {"content": "Hello.", "reasoning_content": "thinking"}}]})), ReplyText::Content("Hello.".into()));
        assert_eq!(chat_reply_text(&json!({"choices": [{"message": {"content": "Hello."}}]})), ReplyText::Content("Hello.".into()));
        // reasoning alone (empty or missing content) is a failed case, not output
        assert_eq!(chat_reply_text(&json!({"choices": [{"message": {"content": "", "reasoning_content": "thinking"}}]})), ReplyText::ReasoningOnly);
        assert_eq!(chat_reply_text(&json!({"choices": [{"message": {"reasoning_content": "thinking"}}]})), ReplyText::ReasoningOnly);
        assert_eq!(chat_reply_text(&json!({"choices": [{"message": {"content": null, "reasoning_content": "thinking"}}]})), ReplyText::ReasoningOnly);
        // nothing at all: no output either way
        assert_eq!(chat_reply_text(&json!({"choices": [{"message": {"content": ""}}]})), ReplyText::Empty);
        assert_eq!(chat_reply_text(&json!({"choices": [{"message": {}}]})), ReplyText::Empty);
        assert_eq!(chat_reply_text(&json!({})), ReplyText::Empty);
    }
}
