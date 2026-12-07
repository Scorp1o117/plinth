//! What the engine itself says about its state: llama.cpp's `/slots` (context size, busy slots, the
//! prompt and decoded token counts of the newest task) and, when the server was started with
//! `--metrics`, `/metrics` (running average speeds). Plus a percentage from the loading log, if the
//! engine prints one.
//!
//! Plain blocking HTTP/1.0 on loopback with short timeouts, on a thread of its own, so a slow
//! engine can delay only this probe, never the samples.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::Path;
use std::time::Duration;

use serde_json::Value;

use super::types::Speed;

/// `(status, body)`; `None` when nothing answers.
pub fn http_get(port: u16, path: &str, timeout: Duration) -> Option<(u16, String)> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut s = TcpStream::connect_timeout(&addr, timeout).ok()?;
    s.set_read_timeout(Some(timeout)).ok()?;
    s.set_write_timeout(Some(timeout)).ok()?;
    // one write call: format pieces written separately would reach the server as several tiny packets
    s.write_all(format!("GET {path} HTTP/1.0\r\nHost: 127.0.0.1\r\nAccept: */*\r\nConnection: close\r\n\r\n").as_bytes()).ok()?;
    let mut buf = Vec::new();
    // at most 2 MiB: /slots of a server with many slots and long prompts stays far below that
    let _ = s.take(2 << 20).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status = head.lines().next()?.split_whitespace().nth(1)?.parse().ok()?;
    Some((status, body.to_string()))
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SlotsInfo {
    pub total: u32,
    pub busy: u32,
    pub ctx_max: Option<u32>,
    /// Tokens held by a busy slot (the prompt plus what it generated so far), largest over the busy slots.
    pub ctx_used_busy: Option<u32>,
    /// The same for the slot that ran the newest task, busy or not.
    pub ctx_used_last: Option<u32>,
}

/// Parses the `/slots` array.
pub fn parse_slots(body: &str) -> Option<SlotsInfo> {
    let v: Value = serde_json::from_str(body).ok()?;
    let slots = v.as_array()?;
    let mut info = SlotsInfo { total: slots.len() as u32, ..Default::default() };
    for s in slots {
        let n_ctx = s.get("n_ctx").and_then(Value::as_u64).map(|n| n as u32);
        info.ctx_max = info.ctx_max.max(n_ctx);
        // llama.cpp b12971: "n_prompt_tokens" is the number of tokens the slot holds right now. It starts
        // at the prompt length and grows by one per generated token (seen: 45, then 512, 1015, ... 2544
        // after a 2500-token answer), so it already is the context in use. Adding "n_decoded" would
        // count the answer twice.
        let used = s.get("n_prompt_tokens").and_then(Value::as_u64).unwrap_or(0) as u32;
        let busy = s.get("is_processing").and_then(Value::as_bool).unwrap_or(false);
        if busy {
            info.busy += 1;
            info.ctx_used_busy = info.ctx_used_busy.max(Some(used));
        }
        if s.get("id_task").is_some() {
            info.ctx_used_last = info.ctx_used_last.max(Some(used));
        }
    }
    Some(info)
}

/// The two running averages from llama.cpp's Prometheus text (`0` means "nothing measured yet").
pub fn parse_prometheus_speed(text: &str) -> Speed {
    let get = |name: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(name).and_then(|r| r.trim().parse::<f64>().ok()))
            .filter(|v| *v > 0.0)
    };
    Speed { prefill_tps: get("llamacpp:prompt_tokens_seconds "), decode_tps: get("llamacpp:predicted_tokens_seconds ") }
}

/// The last percentage in a piece of log text: `12%`, `87.5 %`, or `progress = 0.42` / `progress: 0.42`.
pub fn parse_progress(text: &str) -> Option<f32> {
    let mut best = None;
    for line in text.lines() {
        let l = line.trim_end();
        if let Some(i) = l.rfind('%') {
            let head = l[..i].trim_end();
            let start = head.rfind(|c: char| !(c.is_ascii_digit() || c == '.')).map_or(0, |p| p + 1);
            if let Ok(p) = head[start..].parse::<f32>() {
                if (0.0..=100.0).contains(&p) {
                    best = Some(p / 100.0);
                }
            }
        }
        if let Some(i) = l.to_ascii_lowercase().find("progress") {
            let rest = l[i + "progress".len()..].trim_start_matches([' ', '=', ':', '\t']);
            let num: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
            if let Ok(p) = num.parse::<f32>() {
                if (0.0..=1.0).contains(&p) {
                    best = Some(p);
                }
            }
        }
    }
    best
}

/// Progress from the end of `stderr.log` / `stdout.log` in a run folder.
pub fn progress_from_logs(run_dir: &Path) -> Option<f32> {
    ["stderr.log", "stdout.log"].iter().find_map(|n| parse_progress(&crate::supervisor::log_tail_text(&run_dir.join(n), 8 * 1024)))
}

// ---------------------------------------------------------------------------------------------
// loading progress of llama.cpp
//
// llama-server b12971 prints no percentage while it reads the weights (not even at `-lv 4`; the dots of older
// builds are gone). What it does print are a few milestone lines, and Plinth knows how long earlier loads of the same
// file took. The progress shown is therefore an estimate: time since the launch measured against the expected load
// time, kept inside the range of the stage the log has reached. It always says so (`loading_progress_source`).

/// How far the engine's log says the start has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum LoadStage {
    /// The process runs; nothing about the model has been logged yet.
    #[default]
    Starting,
    /// `load_model: loading model '...'` (at higher verbosity also `load_tensors`): the weights are being read.
    LoadingWeights,
    /// `llama threadpool init`: weights and context are done, the warm-up run is next.
    WarmingUp,
    /// `initializing, n_slots` or `model loaded`: only the listener is left.
    Finishing,
}

impl LoadStage {
    pub fn as_str(self) -> &'static str {
        match self {
            LoadStage::Starting => "starting",
            LoadStage::LoadingWeights => "loading_weights",
            LoadStage::WarmingUp => "warming_up",
            LoadStage::Finishing => "finishing",
        }
    }

    /// The share of the whole load this stage covers.
    fn range(self) -> (f32, f32) {
        match self {
            LoadStage::Starting => (0.0, 0.05),
            LoadStage::LoadingWeights => (0.05, 0.85),
            LoadStage::WarmingUp => (0.85, 0.95),
            LoadStage::Finishing => (0.95, 0.99),
        }
    }
}

/// The furthest stage the log text shows.
pub fn llama_stage(text: &str) -> LoadStage {
    let mut s = LoadStage::Starting;
    for l in text.lines() {
        let st = if l.contains("model loaded") || l.contains("initializing, n_slots") {
            LoadStage::Finishing
        } else if l.contains("llama threadpool init") || l.contains("warming up the model") {
            LoadStage::WarmingUp
        } else if l.contains("load_model: loading model") || l.contains("load_tensors:") {
            LoadStage::LoadingWeights
        } else {
            continue;
        };
        s = s.max(st);
    }
    s
}

/// How long a load of `bytes` is expected to take: the median of the last three loads of the same file; else the
/// median speed of earlier loads of this engine applied to the size; else a default of 800 MB/s. Never below 1.5 s.
pub fn expected_load_ms(history: &[super::types::LoadRecord], engine: &str, file: &str, bytes: u64) -> u64 {
    const FLOOR_MS: u64 = 1500;
    fn median(mut v: Vec<u64>) -> Option<u64> {
        v.sort_unstable();
        v.get(v.len() / 2).copied()
    }
    let same: Vec<u64> = history.iter().rev().filter(|r| r.engine == engine && r.file == file && r.bytes == bytes && r.ms > 0).take(3).map(|r| r.ms).collect();
    if let Some(m) = median(same) {
        return m.max(FLOOR_MS);
    }
    // bytes per millisecond of earlier loads of real size (small files are all start-up time)
    let rates: Vec<u64> = history.iter().filter(|r| r.engine == engine && r.bytes >= (100 << 20) && r.ms > 0).map(|r| r.bytes / r.ms).filter(|r| *r > 0).collect();
    let per_ms = median(rates).unwrap_or(800_000);
    (bytes / per_ms.max(1)).max(FLOOR_MS)
}

/// The progress to show after `elapsed_ms` of an `expected_ms` load that has reached `stage`, 0 to 0.99.
pub fn estimate_progress(elapsed_ms: u64, expected_ms: u64, stage: LoadStage) -> f32 {
    let x = elapsed_ms as f32 / expected_ms.max(1) as f32;
    // linear up to 90% at the expected time, then slowly towards 99% so a slow load never looks finished
    let by_time = if x <= 1.0 { 0.9 * x } else { 0.9 + 0.09 * (1.0 - (-(x - 1.0)).exp()) };
    let (lo, hi) = stage.range();
    by_time.clamp(lo, hi)
}
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EngineProbe {
    pub slots: Option<SlotsInfo>,
    pub speed: Option<Speed>,
}

/// One probe round against an engine on `port`. `metrics_enabled` remembers whether `/metrics`
/// answered 200, so a server started without `--metrics` is asked once.
pub fn probe(port: u16, metrics_enabled: &mut Option<bool>) -> EngineProbe {
    let t = Duration::from_millis(400);
    let slots = http_get(port, "/slots", t).filter(|(s, _)| *s == 200).and_then(|(_, b)| parse_slots(&b));
    let speed = if *metrics_enabled != Some(false) {
        match http_get(port, "/metrics", t) {
            Some((200, b)) => {
                *metrics_enabled = Some(true);
                Some(parse_prometheus_speed(&b))
            }
            Some(_) => {
                *metrics_enabled = Some(false);
                None
            }
            None => None,
        }
    } else {
        None
    };
    EngineProbe { slots, speed }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slots_of_an_idle_and_a_busy_server() {
        let idle = r#"[{"id":0,"n_ctx":4096,"speculative":false,"is_processing":false}]"#;
        let i = parse_slots(idle).unwrap();
        assert_eq!((i.total, i.busy, i.ctx_max, i.ctx_used_busy, i.ctx_used_last), (1, 0, Some(4096), None, None));
        let busy = r#"[{"id":0,"n_ctx":4096,"is_processing":true,"id_task":8,"n_prompt_tokens":37,"next_token":[{"has_next_token":true,"n_remain":-1,"n_decoded":12}]},
                      {"id":1,"n_ctx":4096,"is_processing":false,"id_task":3,"n_prompt_tokens":900,"next_token":[{"n_decoded":0}]}]"#;
        let b = parse_slots(busy).unwrap();
        assert_eq!((b.total, b.busy, b.ctx_used_busy, b.ctx_used_last), (2, 1, Some(37), Some(900)));
        assert!(parse_slots("not json").is_none());
        assert!(parse_slots(r#"{"error":"nope"}"#).is_none());
    }

    #[test]
    fn prometheus_speed_ignores_zero_averages() {
        let t = "llamacpp:prompt_tokens_seconds 143.563\nllamacpp:predicted_tokens_seconds 0\nllamacpp:requests_processing 0\n";
        assert_eq!(parse_prometheus_speed(t), Speed { prefill_tps: Some(143.563), decode_tps: None });
    }

    #[test]
    fn progress_is_read_only_when_the_log_prints_one() {
        assert_eq!(parse_progress("load_tensors: offloading\nload: 37%\n"), Some(0.37));
        assert_eq!(parse_progress("loading model ... 87.5 %"), Some(0.875));
        assert_eq!(parse_progress("llama_model_load: progress = 0.42"), Some(0.42));
        assert_eq!(parse_progress("srv load_model: initializing, n_slots = 1, n_ctx_slot = 4096"), None);
        assert_eq!(parse_progress("100% of the disk is free"), Some(1.0));
        assert_eq!(parse_progress("150%"), None);
    }

    #[test]
    fn http_get_reads_status_and_body() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let t = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut s, _) = l.accept().unwrap();
                let mut b = [0u8; 512];
                let n = s.read(&mut b).unwrap();
                let req = String::from_utf8_lossy(&b[..n]).to_string();
                let (code, body) = if req.starts_with("GET /slots ") { ("200 OK", "[]") } else { ("501 Not Implemented", "{\"error\":1}") };
                write!(s, "HTTP/1.0 {code}\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
            }
        });
        assert_eq!(http_get(port, "/slots", Duration::from_secs(2)), Some((200, "[]".into())));
        assert_eq!(http_get(port, "/metrics", Duration::from_secs(2)), Some((501, "{\"error\":1}".into())));
        t.join().unwrap();
        assert!(http_get(1, "/x", Duration::from_millis(200)).is_none());
    }

    #[test]
    fn the_stage_is_read_from_the_milestone_lines_and_never_goes_back() {
        assert_eq!(llama_stage(""), LoadStage::Starting);
        let a = "0.00.129 I srv  llama_server: initializing ...\n0.00.133 I srv    load_model: loading model 'x.gguf'\n";
        assert_eq!(llama_stage(a), LoadStage::LoadingWeights);
        let b = format!("{a}0.00.470 I cmn          init: llama threadpool init, n_threads = 8\n");
        assert_eq!(llama_stage(&b), LoadStage::WarmingUp);
        let c = format!("{b}0.00.606 I srv    load_model: initializing, n_slots = 1, n_ctx_slot = 4096\n");
        assert_eq!(llama_stage(&c), LoadStage::Finishing);
        // a louder log: the loader's own line counts as the weights stage
        assert_eq!(llama_stage("load_tensors: loading model tensors, this can take a while... (load_mode = mmap)\n"), LoadStage::LoadingWeights);
    }

    #[test]
    fn expected_time_comes_from_the_same_file_then_from_the_speed_then_from_a_default() {
        use super::super::types::LoadRecord;
        let r = |file: &str, bytes: u64, ms: u64| LoadRecord { ts_ms: 0, engine: "llama_cpp".into(), file: file.into(), bytes, ms };
        let gb = 1u64 << 30;
        // no history: 800 MB/s, so 8 GiB take about 10 s; a tiny file takes the 1.5 s floor
        assert_eq!(expected_load_ms(&[], "llama_cpp", "a.gguf", 8 * gb), 8 * gb / 800_000);
        assert_eq!(expected_load_ms(&[], "llama_cpp", "a.gguf", 10 << 20), 1500);
        // the same file: the median of its last three loads
        let h = [r("a.gguf", gb, 9000), r("a.gguf", gb, 3000), r("a.gguf", gb, 4000), r("a.gguf", gb, 5000)];
        assert_eq!(expected_load_ms(&h, "llama_cpp", "a.gguf", gb), 4000);
        // another engine's history does not count
        assert_eq!(expected_load_ms(&h, "strata", "a.gguf", 8 * gb), 8 * gb / 800_000);
        // another file: the speed of the earlier loads (1 GiB in 4 s -> 8 GiB in about 32 s)
        let other = expected_load_ms(&h, "llama_cpp", "b.gguf", 8 * gb);
        assert!((30_000..36_000).contains(&other), "{other}");
    }

    #[test]
    fn the_estimate_moves_with_time_and_stays_inside_the_stage() {
        // before any milestone it never passes 5%
        assert_eq!(estimate_progress(0, 10_000, LoadStage::Starting), 0.0);
        assert!((estimate_progress(9_000, 10_000, LoadStage::Starting) - 0.05).abs() < 1e-6);
        // reading weights: half the expected time is 45%
        assert!((estimate_progress(5_000, 10_000, LoadStage::LoadingWeights) - 0.45).abs() < 1e-6);
        // a slow load stays below the warm-up stage until the log says so
        assert!((estimate_progress(100_000, 10_000, LoadStage::LoadingWeights) - 0.85).abs() < 1e-6);
        // a milestone lifts a fast load at once
        assert!((estimate_progress(100, 10_000, LoadStage::WarmingUp) - 0.85).abs() < 1e-6);
        assert!(estimate_progress(1, 10_000, LoadStage::Finishing) >= 0.95);
        let mut last = 0.0;
        for ms in (0..60_000).step_by(500) {
            let p = estimate_progress(ms, 10_000, LoadStage::LoadingWeights);
            assert!(p >= last && p < 1.0);
            last = p;
        }
    }
}