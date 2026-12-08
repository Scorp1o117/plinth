//! The data the desktop reads: live samples, the model state, per-request records and the
//! aggregated rows for charts. Everything here is `Serialize` (and `Deserialize` where it is
//! stored), field names are the JSON the UI sees.

use serde::{Deserialize, Serialize};

use crate::types::EngineId;

/// One GPU at one instant. Every number is optional: a source that cannot read a value leaves it out
/// and the UI shows "not available" instead of a zero.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GpuSample {
    pub index: u32,
    pub name: String,
    /// Where the numbers come from: `nvml`, `nvidia-smi` or `pdh` (Windows GPU counters).
    pub source: String,
    pub vram_used_mib: Option<u64>,
    pub vram_total_mib: Option<u64>,
    /// Share of time the GPU was busy, 0 to 100.
    pub gpu_util_percent: Option<f32>,
    /// Share of time the memory controller was busy, 0 to 100 (NVIDIA only).
    pub mem_util_percent: Option<f32>,
    pub temperature_c: Option<f32>,
    pub power_w: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RamSample {
    pub used_bytes: u64,
    pub total_bytes: u64,
}

/// The engine (all processes of its job: for Strata, Python plus the engine program) or Plinth itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcSample {
    /// The first process of the group.
    pub pid: u32,
    pub process_count: u32,
    /// Working set (resident memory) summed over the group.
    pub rss_bytes: u64,
    /// CPU time over the last interval as a share of the whole machine (all logical cores = 100).
    pub cpu_percent: f32,
}

/// What the resident model is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelState {
    /// No model is loaded (nothing started, or it was stopped).
    #[default]
    Idle,
    /// The engine process runs and the model is loading.
    Loading,
    /// Loaded, healthy, no request in flight.
    Ready,
    /// At least one request is in flight.
    Generating,
    /// The engine crashed or the start failed; `error` says why.
    Error,
}

/// Speed of one request or an average of several (tokens per second, from the engine's own timings
/// when it reports them).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct Speed {
    pub prefill_tps: Option<f64>,
    pub decode_tps: Option<f64>,
}

/// The model state stream (`metrics://state`) and the `model` part of every sample.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct ModelStatus {
    pub state: ModelState,
    pub engine: Option<EngineId>,
    /// The name clients use in the `model` field.
    pub alias: Option<String>,
    pub pid: Option<u32>,
    /// When the state last changed, milliseconds since 1970 UTC.
    pub state_since_ms: i64,
    /// 0..1 while loading when the engine prints a percentage; `None` when it prints none (llama.cpp
    /// b12971 prints no loading progress).
    pub loading_progress: Option<f32>,
    /// Where `loading_progress` comes from: `log` (the engine printed a percentage) or `estimate` (llama.cpp prints none:
    /// worked out from the time earlier loads of this model took, kept inside the stage the log shows).
    #[serde(default)]
    pub loading_progress_source: Option<String>,
    /// llama.cpp only: `starting`, `loading_weights`, `warming_up` or `finishing`, read from the engine's log.
    #[serde(default)]
    pub loading_stage: Option<String>,
    /// How long this load is expected to take in all (from earlier loads, or a default speed for the file size).
    #[serde(default)]
    pub loading_expected_ms: Option<u64>,
    pub loading_elapsed_ms: Option<u64>,    /// Requests the gateway has accepted and not yet finished.
    pub requests_in_flight: u32,
    pub requests_total: u64,
    /// The requests running now, with their speed so far (see [`LiveRequest`]).
    #[serde(default)]
    pub live: Vec<LiveRequest>,
    /// Decode speed (tokens per second, last two seconds) of the newest request that is generating, or `None`.
    #[serde(default)]
    pub live_decode_tps: Option<f64>,
    /// Context in use and its size. `ctx_source` says how it was found: `slots` (the engine's
    /// /slots: tokens held by the busy slot, prompt plus what it generated so far) or `last_request`.
    pub ctx_used: Option<u32>,
    pub ctx_max: Option<u32>,
    pub ctx_source: Option<String>,
    pub slots_total: Option<u32>,
    pub slots_busy: Option<u32>,
    /// Speed of the newest finished request, and the average of the last 20.
    pub last_speed: Speed,
    pub avg_speed: Speed,
    /// The engine's own running averages from /metrics, when it was started with `--metrics`.
    pub engine_speed: Option<Speed>,
    pub error: Option<String>,
    /// The supervisor's instance id of the engine process this state is about (the same id `RunInfo::instance` carries).
    /// It names which engine a `Loading`, `Ready`, `Generating`, `Idle` or `Error` event belongs to, so a late event of an
    /// instance that was replaced cannot act on its successor. `None` once the instance was stopped and no new one started.
    #[serde(default)]
    pub instance: Option<String>,
}

/// `metrics://sample`, once per interval.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Milliseconds since 1970-01-01 UTC.
    pub ts_ms: i64,
    pub gpus: Vec<GpuSample>,
    pub ram: Option<RamSample>,
    /// `None` while no engine runs.
    pub engine_process: Option<ProcSample>,
    /// Plinth itself (what the sampling costs shows up here).
    pub plinth_process: Option<ProcSample>,
    pub model: ModelStatus,
}

/// One gateway request, as stored in the history and sent as `metrics://request`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RequestRecord {
    /// When the request arrived, milliseconds since 1970 UTC.
    pub ts_ms: i64,
    /// The same instant as `2026-12-06T17:30:45.123Z`.
    pub time: String,
    /// Client IP address (never prompt text).
    pub client: String,
    /// The request came from another device (not loopback).
    pub remote: bool,
    /// The model that was loaded (the engine alias).
    pub model: Option<String>,
    /// What the request's `model` field said.
    pub requested_model: Option<String>,
    pub engine: Option<String>,
    pub method: String,
    pub path: String,
    pub stream: bool,
    /// The gateway translated `/v1/messages` to chat completions.
    pub translated: bool,
    pub prompt_tokens: Option<u64>,
    pub completion_tokens: Option<u64>,
    /// Prompt tokens that came from the engine's prompt cache (not processed again).
    pub cached_tokens: Option<u64>,
    /// True when the token counts were not reported by the engine and are character-based guesses.
    pub tokens_estimated: bool,
    /// Time to the first generated token. Streaming: measured at the gateway. Not streaming: the
    /// engine's prompt time. `ttft_source` is `measured`, `engine` or absent.
    pub ttft_ms: Option<u64>,
    pub ttft_source: Option<String>,
    pub prefill_tps: Option<f64>,
    pub decode_tps: Option<f64>,
    /// `engine` (timings fields) or `estimated` (computed from token counts and wall time).
    pub speed_source: Option<String>,
    pub total_ms: u64,
    pub status: u16,
    pub error: Option<String>,
    /// The client went away before the answer was complete.
    pub client_aborted: bool,
    /// How the request ended: `ok`, `cancelled` (client left) or `error`. Interrupted requests keep the tokens
    /// produced so far (estimated when the engine gave no usage).
    #[serde(default)]
    pub result: RequestResult,
}

/// How a request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RequestResult {
    /// The answer was delivered (an error status from the engine is `error`, not `ok`).
    #[default]
    Ok,
    /// The client closed the connection before the answer was complete. The tokens are what was produced until then.
    Cancelled,
    /// The engine refused or failed the request, or the stream broke after it had started.
    Error,
}

impl RequestRecord {
    /// An error for the error counts: failed, or an old record with an error status.
    pub fn is_error(&self) -> bool {
        self.result == RequestResult::Error || (self.result == RequestResult::Ok && self.status >= 400)
    }
}

/// One minute of live samples as stored on disk (`samples-YYYY-MM-DD.jsonl`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SampleRow {
    /// Start of the minute (or bucket), milliseconds since 1970 UTC.
    pub ts_ms: i64,
    /// Samples folded into this row.
    pub n: u32,
    pub gpus: Vec<GpuRow>,
    pub ram_used_mib_avg: Option<f64>,
    pub ram_used_mib_max: Option<f64>,
    pub ram_total_mib: Option<f64>,
    pub engine_rss_mib_avg: Option<f64>,
    pub engine_rss_mib_max: Option<f64>,
    pub engine_cpu_percent_avg: Option<f64>,
    pub plinth_cpu_percent_avg: Option<f64>,
    /// The most active state seen in the minute (generating > error > loading > ready > idle by
    /// activity), and how many samples were `generating`.
    pub model_state: ModelState,
    pub generating_samples: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct GpuRow {
    pub index: u32,
    pub name: String,
    pub vram_used_mib_avg: Option<f64>,
    pub vram_used_mib_max: Option<f64>,
    pub vram_total_mib: Option<f64>,
    pub gpu_util_percent_avg: Option<f64>,
    pub gpu_util_percent_max: Option<f64>,
    pub mem_util_percent_avg: Option<f64>,
    pub temperature_c_max: Option<f64>,
    pub power_w_avg: Option<f64>,
    pub power_w_max: Option<f64>,
}

/// How rows are grouped in a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Bucket {
    Minute,
    Hour,
    Day,
}

impl Bucket {
    pub fn millis(self) -> i64 {
        match self {
            Bucket::Minute => 60_000,
            Bucket::Hour => 3_600_000,
            Bucket::Day => 86_400_000,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Bucket::Minute => "minute",
            Bucket::Hour => "hour",
            Bucket::Day => "day",
        }
    }
}

impl std::str::FromStr for Bucket {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "minute" | "min" | "m" => Ok(Bucket::Minute),
            "hour" | "h" => Ok(Bucket::Hour),
            "day" | "d" => Ok(Bucket::Day),
            o => Err(format!("unknown bucket {o:?}; use minute, hour or day")),
        }
    }
}

/// Requests of one bucket, for charts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RequestBucket {
    pub ts_ms: i64,
    pub requests: u64,
    /// Status 400 and above that the client did not cause by leaving, plus streams that broke after they started.
    pub errors: u64,
    /// Requests the client cancelled before the answer was complete.
    #[serde(default)]
    pub cancelled: u64,
    pub remote_requests: u64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub estimated_requests: u64,
    pub avg_total_ms: Option<f64>,
    pub avg_ttft_ms: Option<f64>,
    pub avg_prefill_tps: Option<f64>,
    pub avg_decode_tps: Option<f64>,
    pub p95_total_ms: Option<u64>,
}

/// An event the desktop forwards to the webview. `name()` is the Tauri event name.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum MetricsEvent {
    Sample(Sample),
    Request(RequestRecord),
    State(ModelStatus),
}

impl MetricsEvent {
    pub const SAMPLE: &'static str = "metrics://sample";
    pub const REQUEST: &'static str = "metrics://request";
    pub const STATE: &'static str = "metrics://state";

    pub fn name(&self) -> &'static str {
        match self {
            MetricsEvent::Sample(_) => Self::SAMPLE,
            MetricsEvent::Request(_) => Self::REQUEST,
            MetricsEvent::State(_) => Self::STATE,
        }
    }

    /// The payload alone, as the webview receives it.
    pub fn payload(&self) -> serde_json::Value {
        match self {
            MetricsEvent::Sample(s) => serde_json::to_value(s),
            MetricsEvent::Request(r) => serde_json::to_value(r),
            MetricsEvent::State(m) => serde_json::to_value(m),
        }
        .unwrap_or(serde_json::Value::Null)
    }
}

/// Where a running request is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LivePhase {
    /// Sent to the engine, no text back yet (the prompt is being processed, or the answer is not streamed).
    Waiting,
    /// Text is coming back.
    Generating,
}

/// A request that has not finished, as seen from the gateway. Counts and speeds are taken from the stream
/// while it passes: one chunk of text is about one token, so the speed is an approximation that is replaced by
/// the engine's own figures in the [`RequestRecord`] when the request ends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveRequest {
    pub id: u64,
    /// When the request arrived, milliseconds since 1970 UTC.
    pub ts_ms: i64,
    pub remote: bool,
    pub path: String,
    pub stream: bool,
    pub elapsed_ms: u64,
    pub phase: LivePhase,
    /// What the engine said, else an estimate from the size of the request (`prompt_tokens_estimated`).
    pub prompt_tokens: Option<u64>,
    pub prompt_tokens_estimated: bool,
    /// Chunks of text so far (about one per token).
    pub output_tokens: u64,
    /// Time to first token, once there is one.
    pub ttft_ms: Option<u64>,
    /// Tokens per second over the last two seconds; `None` until about a tenth of a second of text has arrived.
    pub decode_tps: Option<f64>,
    /// `chunks` when `decode_tps` is set.
    pub speed_source: Option<String>,
}
/// How long one model load took, from the engine's launch to its first healthy answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadRecord {
    pub ts_ms: i64,
    pub engine: String,
    /// The model file's name (the first part of a split model).
    pub file: String,
    pub bytes: u64,
    pub ms: u64,
}