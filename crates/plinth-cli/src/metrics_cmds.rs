//! `plinth metrics live` and `plinth metrics history`.

use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Subcommand};
use plinth_engines::library::utc_iso;
use plinth_engines::metrics::{self, store, Bucket, GpuMode, MetricsConfig, MetricsEvent, MetricsService, Sample, Store};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Subcommand)]
pub enum MetricsCommand {
    /// Live samples: GPU memory, load, temperature and power, RAM, and the engine process. Runs its
    /// own sampler (one NVML session or one nvidia-smi child, never one process per sample).
    Live(LiveArgs),
    /// Requests and resource use from the history on disk (`<library>/metrics`).
    History(HistoryArgs),
}

#[derive(Args)]
pub struct LiveArgs {
    /// Sampling interval in milliseconds (500 to 5000).
    #[arg(long, default_value_t = 1000)]
    interval_ms: u64,
    /// Stop after this many samples (default: until Ctrl+C).
    #[arg(long)]
    count: Option<u64>,
    /// Also report the engine process with this process id (a llama-server you started yourself).
    #[arg(long)]
    pid: Option<u32>,
    /// Where the GPU numbers come from: auto (NVML, then one nvidia-smi child, then Windows counters),
    /// nvml, nvidia-smi or pdh (for testing one of them), off.
    #[arg(long, default_value = "auto")]
    gpu: String,
}

#[derive(Args)]
pub struct HistoryArgs {
    /// Library root (the history is in `<library>/metrics`). Also read from PLINTH_LIBRARY.
    #[arg(long, env = "PLINTH_LIBRARY")]
    library: Option<PathBuf>,
    /// How far back: `30m`, `1h`, `7d`, `2w`, `1h30m`.
    #[arg(long, default_value = "1h")]
    since: String,
    /// Group into minute, hour or day rows. Without it: one row per request.
    #[arg(long)]
    bucket: Option<String>,
    /// Show resource use (GPU, RAM, engine) instead of requests. Needs --bucket (default minute).
    #[arg(long)]
    resources: bool,
    /// Print CSV instead of a table.
    #[arg(long)]
    csv: bool,
    /// Write the output to this file instead of the screen.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Local time zone offset from UTC in minutes for day buckets (default: this PC's).
    #[arg(long, allow_hyphen_values = true)]
    tz_offset_minutes: Option<i32>,
}

pub fn run(cmd: MetricsCommand) -> Res<u8> {
    match cmd {
        MetricsCommand::Live(a) => live(a),
        MetricsCommand::History(a) => history(a),
    }
}

fn live(args: LiveArgs) -> Res<u8> {
    let interval = Duration::from_millis(args.interval_ms.clamp(500, 5000));
    let gpu = match args.gpu.as_str() {
        "auto" => GpuMode::Auto,
        "nvml" => GpuMode::Nvml,
        "nvidia-smi" | "smi" => GpuMode::NvidiaSmi,
        "pdh" => GpuMode::Pdh,
        "off" => GpuMode::Off,
        other => return Err(crate::out::usage(format!("--gpu {other}: use auto, nvml, nvidia-smi, pdh or off"))),
    };
    let svc = MetricsService::start(MetricsConfig { interval, gpu, probe_engine: false, ..Default::default() })?;
    if let Some(pid) = args.pid {
        svc.set_pid_source(std::sync::Arc::new(move || vec![pid]));
    }
    let mut rx = svc.subscribe();
    let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
    let _ = ctrlc_flag(stop_tx);
    let mut seen = 0u64;
    loop {
        if stop_rx.try_recv().is_ok() {
            break;
        }
        match rx.try_recv() {
            Ok(MetricsEvent::Sample(s)) => {
                seen += 1;
                if crate::out::json() {
                    // one object per line; each line carries "schema": 1 like every other JSON the CLI prints
                    println!("{}", crate::out::with_schema(serde_json::to_value(&s)?));
                } else {
                    println!("{}", sample_line(&s));
                }
                if args.count.is_some_and(|c| seen >= c) {
                    break;
                }
            }
            Ok(_) => {}
            Err(tokio::sync::broadcast::error::TryRecvError::Empty) => std::thread::sleep(Duration::from_millis(50)),
            Err(tokio::sync::broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(tokio::sync::broadcast::error::TryRecvError::Closed) => break,
        }
    }
    let st = svc.status();
    crate::out::note(format!(
        "{} samples from {}; sampling work took {:.1} ms in {:.1} s = {:.3}% of one core at most (Windows' own thread-time counter: {:.1} ms).",
        st.samples_taken,
        st.gpu_source,
        st.overhead_busy_ms,
        st.uptime_ms as f64 / 1000.0,
        st.overhead_busy_percent_of_one_core,
        st.overhead_cpu_ms
    ));
    svc.shutdown();
    Ok(0)
}

/// Ctrl+C sets the channel; a thread is enough, the process ends anyway when the loop stops.
fn ctrlc_flag(tx: std::sync::mpsc::Sender<()>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let _ = tokio::signal::ctrl_c().await;
        });
        let _ = tx.send(());
    })
}

fn sample_line(s: &Sample) -> String {
    let t = utc_iso(metrics::store::ms_to_time(s.ts_ms));
    let mut out = format!("{}", &t[11..19.min(t.len())]);
    for g in &s.gpus {
        let f = |v: Option<f32>, unit: &str| v.map_or("-".to_string(), |v| format!("{v:.0}{unit}"));
        out.push_str(&format!(
            "  GPU{} {} [{}] vram {}/{} MiB util {} memctl {} {} {}",
            g.index,
            g.name,
            g.source,
            g.vram_used_mib.map_or("-".into(), |v| v.to_string()),
            g.vram_total_mib.map_or("-".into(), |v| v.to_string()),
            f(g.gpu_util_percent, "%"),
            f(g.mem_util_percent, "%"),
            f(g.temperature_c, "C"),
            g.power_w.map_or("-".to_string(), |v| format!("{v:.1}W")),
        ));
    }
    if s.gpus.is_empty() {
        out.push_str("  GPU unavailable");
    }
    if let Some(r) = s.ram {
        out.push_str(&format!("  RAM {:.1}/{:.1} GB", r.used_bytes as f64 / 1e9, r.total_bytes as f64 / 1e9));
    }
    if let Some(p) = &s.engine_process {
        out.push_str(&format!("  engine pid {} rss {:.0} MiB cpu {:.1}%", p.pid, p.rss_bytes as f64 / 1048576.0, p.cpu_percent));
    }
    if let Some(p) = &s.plinth_process {
        out.push_str(&format!("  | this process cpu {:.2}%", p.cpu_percent));
    }
    out
}

fn history(args: HistoryArgs) -> Res<u8> {
    let lib = args.library.ok_or_else(|| crate::out::usage("no library folder: pass --library <dir> or set PLINTH_LIBRARY"))?;
    let dir = lib.join("metrics");
    if !dir.is_dir() {
        return Err(Box::new(crate::out::CliError::new(plinth_core::msg::Coded::new(plinth_core::msg::Code::InvalidRequest).with("detail", format!("no history yet: {} does not exist", dir.display())), format!("no history yet: {} does not exist", dir.display())).with_exit(crate::out::exit::MISSING)));
    }
    let span = metrics::parse_duration(&args.since).ok_or_else(|| crate::out::usage("--since must look like 30m, 1h, 7d or 1h30m"))?;
    let store = Store::reader(&dir);
    let now = metrics::now_ms();
    let from = now - span.as_millis() as i64;
    let to = now + 1;
    let tz = args.tz_offset_minutes.unwrap_or_else(metrics::sys::local_utc_offset_minutes);
    let bucket: Option<Bucket> = match &args.bucket {
        Some(b) => Some(b.parse().map_err(|e: String| crate::out::usage(e))?),
        None => None,
    };
    let text = if args.resources {
        let b = bucket.unwrap_or(Bucket::Minute);
        let rows = store::aggregate_samples(&store.read_sample_rows(from, to), b, tz as i64 * 60_000);
        if args.csv {
            store::samples_to_csv(&rows)
        } else if crate::out::json() {
            json_text("resources", &rows)?
        } else {
            resource_table(&rows, tz)
        }
    } else {
        let reqs = store.read_requests(from, to);
        match bucket {
            None => {
                if args.csv {
                    store::requests_to_csv(&reqs)
                } else if crate::out::json() {
                    json_text("requests", &reqs)?
                } else {
                    request_table(&reqs)
                }
            }
            Some(b) => {
                let rows = store::aggregate_requests(&reqs, b, tz as i64 * 60_000);
                if args.csv {
                    store::request_buckets_to_csv(&rows, b)
                } else if crate::out::json() {
                    json_text("request_buckets", &rows)?
                } else {
                    bucket_table(&rows, tz)
                }
            }
        }
    };
    match &args.out {
        Some(p) => {
            std::fs::write(p, &text)?;
            crate::out::note(format!("Wrote {} ({} bytes).", p.display(), text.len()));
        }
        None => print!("{text}{}", if text.ends_with('\n') { "" } else { "\n" }),
    }
    Ok(0)
}

/// `{"schema":1,"kind":...,"rows":[...]}`: the rows of the history as one JSON object.
fn json_text<T: serde::Serialize>(kind: &str, rows: &T) -> Res<String> {
    Ok(serde_json::to_string_pretty(&crate::out::with_schema(serde_json::json!({ "kind": kind, "rows": rows })))?)
}

fn local(ms: i64, tz: i32) -> String {
    let t = utc_iso(store::ms_to_time(ms + tz as i64 * 60_000));
    t[..19.min(t.len())].replace('T', " ")
}

fn opt(v: Option<f64>, digits: usize) -> String {
    v.map_or("-".into(), |v| format!("{v:.digits$}"))
}

fn request_table(reqs: &[metrics::RequestRecord]) -> String {
    let mut s = format!(
        "{:<20} {:<15} {:<24} {:<6} {:>6} {:>6} {:>8} {:>9} {:>9} {:>8} {:>6}\n",
        "time (UTC)", "client", "path", "stream", "prompt", "output", "ttft ms", "prefill/s", "decode/s", "total ms", "status"
    );
    for r in reqs {
        s.push_str(&format!(
            "{:<20} {:<15} {:<24} {:<6} {:>6} {:>6} {:>8} {:>9} {:>9} {:>8} {:>6}{}\n",
            &r.time[..19.min(r.time.len())].replace('T', " "),
            if r.remote { format!("{}*", r.client) } else { r.client.clone() },
            r.path,
            if r.stream { "yes" } else { "no" },
            r.prompt_tokens.map_or("-".into(), |v| v.to_string()),
            r.completion_tokens.map_or("-".into(), |v| v.to_string()),
            r.ttft_ms.map_or("-".into(), |v| v.to_string()),
            opt(r.prefill_tps, 1),
            opt(r.decode_tps, 1),
            r.total_ms,
            r.status,
            if r.tokens_estimated { "  (tokens estimated)" } else { "" },
        ));
    }
    s.push_str(&format!("{} request(s); * = from another device\n", reqs.len()));
    s
}

fn bucket_table(rows: &[metrics::RequestBucket], tz: i32) -> String {
    let mut s = format!("{:<20} {:>8} {:>6} {:>9} {:>7} {:>8} {:>8} {:>9} {:>9} {:>9}\n", "time (local)", "requests", "errors", "cancelled", "remote", "prompt", "output", "ttft ms", "decode/s", "total ms");
    for r in rows {
        s.push_str(&format!(
            "{:<20} {:>8} {:>6} {:>9} {:>7} {:>8} {:>8} {:>9} {:>9} {:>9}\n",
            local(r.ts_ms, tz),
            r.requests,
            r.errors,
            r.cancelled,
            r.remote_requests,
            r.prompt_tokens,
            r.completion_tokens,
            opt(r.avg_ttft_ms, 0),
            opt(r.avg_decode_tps, 1),
            opt(r.avg_total_ms, 0),
        ));
    }
    s
}

fn resource_table(rows: &[metrics::SampleRow], tz: i32) -> String {
    let mut s = format!("{:<20} {:>5} {:>12} {:>9} {:>8} {:>10} {:>9} {:>10}\n", "time (local)", "n", "vram MiB avg", "gpu % avg", "gpu max", "RAM MiB", "eng rss", "eng cpu %");
    for r in rows {
        let g = r.gpus.first();
        s.push_str(&format!(
            "{:<20} {:>5} {:>12} {:>9} {:>8} {:>10} {:>9} {:>10}\n",
            local(r.ts_ms, tz),
            r.n,
            opt(g.and_then(|g| g.vram_used_mib_avg), 0),
            opt(g.and_then(|g| g.gpu_util_percent_avg), 0),
            opt(g.and_then(|g| g.gpu_util_percent_max), 0),
            opt(r.ram_used_mib_avg, 0),
            opt(r.engine_rss_mib_avg, 0),
            opt(r.engine_cpu_percent_avg, 1),
        ));
    }
    s
}
