//! `plinth hub ...`: judge Hugging Face models without downloading them (crate plinth-hub).

use std::path::PathBuf;
use std::process::Command as Proc;
use std::time::Instant;

use clap::{Args, Subcommand, ValueEnum};
use plinth_hub::catalog::{self, Catalog, CatalogOptions};
use plinth_hub::client::{HfClient, HubConfig, Secret, DEFAULT_ENDPOINTS};
use plinth_hub::registry::RepoApi;
use plinth_hub::{MsClient, MsConfig, RepoSource};
use plinth_hub::estimate::{Hardware, KvType};
use plinth_hub::probe::{self, AtOffload, AtRequest, ProbeOptions, ReadDepth};
use plinth_hub::util::{human_bytes, split_repo_rev};
use serde_json::json;

use crate::out::{self, exit};

#[derive(Subcommand)]
pub enum HubCommand {
    /// Judge one repository from its file list and headers (no weights are downloaded).
    /// Prints the report as JSON on stdout (its own `"schema": 2`) and a short summary on stderr; with --json the summary is left out.
    #[command(after_long_help = "Example:\n  plinth hub probe Qwen/Qwen3-0.6B-GGUF --quick --json\n\
Read the report's `recommended_variant`, then `variants[].plan` for the memory it needs and whether it fits (`plan.fits`).")]
    Probe(ProbeArgs),
    /// Probe the top trending and most-downloaded GGUF repositories and write catalog.json.
    Catalog(CatalogArgs),
    /// Starter picks from a catalog.json for a PC.
    Starters(StartersArgs),
    /// Search GGUF repositories on Hugging Face and/or ModelScope. Chinese queries work on both.
    Search(SearchArgs),
}

#[derive(Args)]
pub struct SearchArgs {
    /// Free text, including Chinese.
    pub query: String,
    /// Which registry to search.
    #[arg(long, value_enum, default_value = "auto")]
    pub source: SourceArg,
    #[arg(long, default_value_t = 10)]
    pub limit: usize,
    /// `downloads` (default) or the registry's own default order.
    #[arg(long, default_value = "downloads")]
    pub sort: String,
    #[command(flatten)]
    pub net: NetArgs,
}

#[derive(Clone, Copy, ValueEnum, PartialEq)]
pub enum SourceArg {
    /// Hugging Face first, then ModelScope.
    Auto,
    Hf,
    Modelscope,
}

#[derive(Args, Clone)]
pub struct NetArgs {
    /// Endpoint base URL; repeat for several, tried in order. Default: hf-mirror.com then huggingface.co.
    /// Also read from PLINTH_HF_ENDPOINTS (comma separated).
    #[arg(long = "endpoint")]
    pub endpoints: Vec<String>,
    /// Proxy URL (default: the system proxy settings).
    #[arg(long)]
    pub proxy: Option<String>,
    /// Maximum requests in flight.
    #[arg(long, default_value_t = 4)]
    pub concurrency: usize,
    /// ModelScope base URL; repeat for several, tried in order. Default: modelscope.cn.
    /// Also read from PLINTH_MODELSCOPE_ENDPOINTS (comma separated).
    #[arg(long = "modelscope-endpoint")]
    pub modelscope_endpoints: Vec<String>,
}

#[derive(Args, Clone)]
pub struct HwArgs {
    /// Video memory in GiB (default: detected with nvidia-smi, else 16).
    #[arg(long)]
    pub vram_gib: Option<f64>,
    /// System RAM in GiB (default: detected, else 32).
    #[arg(long)]
    pub ram_gib: Option<f64>,
    /// CUDA compute capability like 8.9 (default: detected).
    #[arg(long)]
    pub cc: Option<String>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum KvArg {
    F16,
    Q8_0,
    Q4_0,
}

#[derive(Args)]
pub struct ProbeArgs {
    /// `owner/name` or `owner/name@revision`.
    pub repo: String,
    /// Choose this variant (quantisation or part of the file name) as the one whose header is read.
    #[arg(long)]
    pub variant: Option<String>,
    /// KV cache type assumed in the estimate.
    #[arg(long, value_enum, default_value = "f16")]
    pub kv: KvArg,
    /// Read only the first shard of a split GGUF (skip the other shards' tensor tables).
    #[arg(long)]
    pub first_shard_only: bool,
    /// Write the JSON report to this file instead of stdout.
    #[arg(long)]
    pub out: Option<PathBuf>,
    /// Print only the human summary (on stdout).
    #[arg(long)]
    pub summary_only: bool,
    /// Early stop: read only the metadata before the tokenizer (tens of KB instead of 6 to 16 MB per repository).
    /// Parameter counts and the split of the weights between GPU and RAM are then approximate.
    #[arg(long)]
    pub quick: bool,
    /// Also estimate this exact setting: context size in tokens (see --cpu-moe, --gpu-layers, --cpu-only).
    #[arg(long)]
    pub context: Option<u64>,
    /// With --context: keep the experts of the first N layers in RAM (llama.cpp --n-cpu-moe N).
    #[arg(long)]
    pub cpu_moe: Option<u32>,
    /// With --context: put only the last N layers on the GPU (llama.cpp -ngl N).
    #[arg(long)]
    pub gpu_layers: Option<u32>,
    /// With --context: no GPU at all.
    #[arg(long)]
    pub cpu_only: bool,
    /// Which registry holds this repository. `auto` follows the address (a modelscope: prefix or
    /// modelscope.cn page), else Hugging Face.
    #[arg(long, value_enum, default_value = "auto")]
    pub source: SourceArg,
    #[command(flatten)]
    pub net: NetArgs,
    #[command(flatten)]
    pub hw: HwArgs,
}

#[derive(Args)]
pub struct CatalogArgs {
    /// How many repositories to take from each of the two lists (trending, most downloaded). The lists overlap; every repository
    /// in either one gets an entry or a failure record with its reason.
    #[arg(long, default_value_t = 50)]
    pub top: usize,
    /// Stop reading after this many megabytes of response data (a repository costs about 68 KB). Default 200.
    #[arg(long, default_value_t = catalog::DEFAULT_MAX_BYTES / 1_000_000)]
    pub max_mb: u64,
    /// Output file.
    #[arg(long, default_value = "catalog.json")]
    pub out: PathBuf,
    /// Read every tokenizer table and tensor info instead of stopping early (6 to 16 MB per repository; exact parameter counts).
    #[arg(long)]
    pub full_headers: bool,
    #[command(flatten)]
    pub net: NetArgs,
}

#[derive(Args)]
pub struct StartersArgs {
    pub catalog: PathBuf,
    #[command(flatten)]
    pub hw: HwArgs,
    #[arg(long, default_value_t = 3)]
    pub n: usize,
}

pub fn run(cmd: HubCommand) -> Result<u8, Box<dyn std::error::Error>> {
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(async move {
        match cmd {
            HubCommand::Probe(a) => probe_cmd(a).await,
            HubCommand::Catalog(a) => catalog_cmd(a).await,
            HubCommand::Starters(a) => starters_cmd(a),
            HubCommand::Search(a) => search_cmd(a).await,
        }
    })
}

fn make_ms_client(n: &NetArgs) -> Result<MsClient, Box<dyn std::error::Error>> {
    let mut eps = n.modelscope_endpoints.clone();
    if eps.is_empty() {
        if let Ok(v) = std::env::var("PLINTH_MODELSCOPE_ENDPOINTS") {
            eps = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
    }
    if eps.is_empty() {
        eps = vec![plinth_hub::modelscope::MODELSCOPE_ORIGIN.to_string()];
    }
    let mut token_origins = vec![plinth_hub::modelscope::MODELSCOPE_ORIGIN.to_string()];
    token_origins.extend(eps.iter().cloned());
    token_origins.sort();
    token_origins.dedup();
    let cfg = MsConfig {
        endpoints: eps,
        token: std::env::var("MODELSCOPE_API_TOKEN").ok().filter(|t| !t.is_empty()).map(Secret::new),
        token_origins,
        proxy: n.proxy.clone(),
        ..MsConfig::default()
    };
    Ok(MsClient::new(cfg)?)
}

fn make_client(n: &NetArgs) -> Result<HfClient, Box<dyn std::error::Error>> {
    let mut cfg = HubConfig::default();
    let mut eps = n.endpoints.clone();
    if eps.is_empty() {
        if let Ok(v) = std::env::var("PLINTH_HF_ENDPOINTS") {
            eps = v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
    }
    cfg.endpoints = if eps.is_empty() { DEFAULT_ENDPOINTS.iter().map(|s| s.to_string()).collect() } else { eps };
    cfg.proxy = n.proxy.clone();
    cfg.max_concurrency = n.concurrency;
    // The token is optional and only ever read from the environment here; it is never printed.
    cfg.token = std::env::var("HF_TOKEN").or_else(|_| std::env::var("HUGGING_FACE_HUB_TOKEN")).ok().filter(|t| !t.is_empty()).map(Secret::new);
    Ok(HfClient::new(cfg)?)
}

/// nvidia-smi for the GPU, PowerShell for RAM. Anything that fails falls back to the flag or a default.
fn detect_hardware(a: &HwArgs) -> (Hardware, Vec<String>) {
    let mut notes = Vec::new();
    let mut hw = Hardware::new(16.0, 32.0);
    let mut detected_gpu = false;
    if let Ok(out) = Proc::new("nvidia-smi").args(["--query-gpu=name,memory.total,compute_cap", "--format=csv,noheader,nounits"]).output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            if let Some(line) = text.lines().next() {
                let f: Vec<&str> = line.split(',').map(str::trim).collect();
                if f.len() >= 3 {
                    hw.gpu_name = Some(f[0].to_string());
                    if let Ok(mib) = f[1].parse::<f64>() {
                        hw.vram_bytes = (mib * 1024.0 * 1024.0) as u64;
                        detected_gpu = true;
                    }
                    hw.compute_capability = parse_cc(f[2]);
                }
            }
        }
    }
    if !detected_gpu {
        notes.push("No NVIDIA GPU detected (nvidia-smi); assuming 16 GiB VRAM. Use --vram-gib.".to_string());
    }
    let mut detected_ram = false;
    #[cfg(windows)]
    if let Ok(out) = Proc::new("powershell").args(["-NoProfile", "-Command", "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory"]).output() {
        if let Ok(b) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
            hw.ram_bytes = b;
            detected_ram = true;
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("MemTotal:") {
                if let Ok(kib) = rest.split_whitespace().next().unwrap_or("0").parse::<u64>() {
                    if kib > 0 {
                        hw.ram_bytes = kib * 1024;
                        detected_ram = true;
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Ok(out) = Proc::new("sysctl").args(["-n", "hw.memsize"]).output() {
        if let Ok(b) = String::from_utf8_lossy(&out.stdout).trim().parse::<u64>() {
            hw.ram_bytes = b;
            detected_ram = true;
        }
    }
    #[cfg(not(any(windows, unix)))]
    let _ = &detected_ram;
    if !detected_ram {
        notes.push("Could not read installed RAM; assuming 32 GiB. Use --ram-gib.".to_string());
    }
    if let Some(v) = a.vram_gib {
        hw.vram_bytes = (v * (1u64 << 30) as f64) as u64;
        hw.gpu_name = hw.gpu_name.take().or(Some("the GPU you specified".into()));
        if v == 0.0 {
            hw.gpu_name = None;
            hw.compute_capability = None;
        }
    }
    if let Some(v) = a.ram_gib {
        hw.ram_bytes = (v * (1u64 << 30) as f64) as u64;
    }
    if let Some(cc) = &a.cc {
        hw.compute_capability = parse_cc(cc);
    }
    (hw, notes)
}

fn parse_cc(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.trim().split_once('.')?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

async fn probe_cmd(a: ProbeArgs) -> Result<u8, Box<dyn std::error::Error>> {
    let address = plinth_hub::parse_repo_address(&a.repo)?;
    let repo = address.repo;
    let rev = address.revision;
    let source = match a.source {
        SourceArg::Auto => address.source.unwrap_or(RepoSource::HuggingFace),
        SourceArg::Hf => RepoSource::HuggingFace,
        SourceArg::Modelscope => RepoSource::ModelScope,
    };
    let client: std::sync::Arc<dyn RepoApi> = match source {
        RepoSource::HuggingFace => std::sync::Arc::new(make_client(&a.net)?),
        RepoSource::ModelScope => std::sync::Arc::new(make_ms_client(&a.net)?),
    };
    let (hw, hw_notes) = detect_hardware(&a.hw);
    let mut opts = ProbeOptions::new(hw);
    opts.ple_files = plinth_engines::qwen4::native_ple_files();
    opts.variant = a.variant.clone();
    opts.read_all_shards = !a.first_shard_only;
    if a.quick {
        opts.depth = ReadDepth::Quick;
    }
    if let Some(context) = a.context {
        let offload = match (a.cpu_moe, a.gpu_layers, a.cpu_only) {
            (Some(m), _, _) => AtOffload::CpuMoe(m),
            (None, Some(g), _) => AtOffload::GpuLayers(g),
            (None, None, true) => AtOffload::CpuOnly,
            _ => AtOffload::Auto,
        };
        opts.at = Some(AtRequest { context, offload });
    }
    opts.kv = match a.kv {
        KvArg::F16 => KvType::F16,
        KvArg::Q8_0 => KvType::Q8_0,
        KvArg::Q4_0 => KvType::Q4_0,
    };
    let t = Instant::now();
    let mut report = probe::probe_with(&client, &repo, &rev, &opts).await?;
    report.notes.extend(hw_notes);
    let json = serde_json::to_string_pretty(&report)?;
    let summary = probe::human_summary(&report);
    if out::json() {
        // the report is the result, as it is; it carries its own `"schema": 2`
        if let Some(p) = &a.out {
            std::fs::write(p, &json)?;
            out::print_json(json!({ "wrote": p.display().to_string(), "bytes": json.len(), "recommended_variant": report.recommended_variant }))?;
        } else {
            println!("{json}");
        }
        out::note(format!("  ({:.1}s)", t.elapsed().as_secs_f64()));
        return Ok(0);
    }
    if a.summary_only {
        print!("{summary}");
    } else if let Some(p) = &a.out {
        std::fs::write(p, &json)?;
        eprintln!("wrote {}", p.display());
        eprint!("{summary}");
    } else {
        println!("{json}");
        eprint!("{summary}");
    }
    eprintln!("  ({:.1}s)", t.elapsed().as_secs_f64());
    Ok(0)
}

async fn search_cmd(a: SearchArgs) -> Result<u8, Box<dyn std::error::Error>> {
    let limit = a.limit.clamp(1, 50);
    let mut out_hits: Vec<serde_json::Value> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let kinds: Vec<RepoSource> = match a.source {
        SourceArg::Hf => vec![RepoSource::HuggingFace],
        SourceArg::Modelscope => vec![RepoSource::ModelScope],
        SourceArg::Auto => vec![RepoSource::HuggingFace, RepoSource::ModelScope],
    };
    let mut first_err: Option<String> = None;
    for kind in kinds {
        let hits = match kind {
            RepoSource::HuggingFace => {
                let c = make_client(&a.net)?;
                c.search(&a.query, limit).await.map_err(|e| e.to_string())
            }
            RepoSource::ModelScope => {
                let c = make_ms_client(&a.net)?;
                c.search(&a.query, limit).await.map_err(|e| e.to_string())
            }
        };
        match hits {
            Ok(hs) => {
                for h in hs {
                    if seen.insert(h.id.clone()) {
                        let mut v = serde_json::to_value(&h)?;
                        v["source"] = json!(kind.as_str());
                        out_hits.push(v);
                    }
                }
            }
            Err(e) => {
                if kind == RepoSource::HuggingFace {
                    first_err = Some(e);
                }
            }
        }
    }
    if out_hits.is_empty() {
        return Err(first_err.unwrap_or_else(|| format!("no GGUF repository matches {:?}", a.query)).into());
    }
    out_hits.truncate(limit);
    if out::json() {
        out::print_json(serde_json::Value::Array(out_hits))?;
    } else {
        for h in &out_hits {
            println!(
                "{}  {} downloads  [{}]",
                h["id"].as_str().unwrap_or(""),
                h["downloads"].as_u64().unwrap_or(0),
                h["source"].as_str().unwrap_or("")
            );
        }
    }
    Ok(0)
}

async fn catalog_cmd(a: CatalogArgs) -> Result<u8, Box<dyn std::error::Error>> {
    let client = make_client(&a.net)?;
    let t = Instant::now();
    let cat = catalog::generate(&client, &CatalogOptions { top: a.top, max_bytes: a.max_mb * 1_000_000, concurrency: a.net.concurrency.min(4), kv: KvType::F16, depth: if a.full_headers { ReadDepth::Full } else { ReadDepth::Quick }, ple_files: plinth_engines::qwen4::native_ple_files() }).await?;
    let json = serde_json::to_string_pretty(&cat)?;
    std::fs::write(&a.out, &json)?;
    let cov = cat.coverage();
    if out::json() {
        out::print_json(json!({
            "out": a.out.display().to_string(),
            "bytes": json.len(),
            "entries": cat.entries.len(),
            "listed": cat.stats.repos_listed,
            "failed": cat.failures.len(),
            "bytes_read": cat.stats.bytes_read,
            "requests": cat.stats.requests,
            "failed_attempts": cat.stats.failed_attempts,
            "stopped_by_budget": cat.stats.stopped_by_budget,
            "secs": t.elapsed().as_secs_f64(),
            "coverage": { "listed": cov.listed, "with_entry": cov.with_entry, "failed": cov.failed, "missing": cov.missing },
            "failures": cat.failures.iter().map(|f| json!({ "repo": f.repo, "error": f.error.to_string() })).collect::<Vec<_>>(),
        }))?;
        if !cov.missing.is_empty() {
            return Err(format!("{} listed repositories have no result: {}", cov.missing.len(), cov.missing.join(", ")).into());
        }
        return Ok(0);
    }
    eprintln!(
        "wrote {} ({}): {} entries from {} listed, {} failed; read {} in {} requests ({} failed attempts) in {:.0}s",
        a.out.display(),
        human_bytes(json.len() as u64),
        cat.entries.len(),
        cat.stats.repos_listed,
        cat.failures.len(),
        human_bytes(cat.stats.bytes_read),
        cat.stats.requests,
        cat.stats.failed_attempts,
        t.elapsed().as_secs_f64()
    );
    eprintln!(
        "  {} distinct repositories in the top {} of both lists: {} with an entry, {} without (reason recorded), {} with no result{}",
        cov.listed,
        a.top,
        cov.with_entry,
        cov.failed,
        cov.missing.len(),
        if cat.stats.stopped_by_budget { "; the read limit was reached" } else { "" }
    );
    for f in &cat.failures {
        eprintln!("  skipped {}: {}", f.repo, f.error);
    }
    if !cov.missing.is_empty() {
        return Err(format!("{} listed repositories have no result: {}", cov.missing.len(), cov.missing.join(", ")).into());
    }
    for t in &cat.starters {
        eprintln!("  {:>2} GB VRAM / {} GB RAM:", t.vram_gib, t.ram_gib);
        for p in &t.picks {
            eprintln!(
                "      {}  [{}]  {}  ctx {}  VRAM {}  RAM {}",
                p.repo,
                p.quant.as_deref().unwrap_or("?"),
                human_bytes(p.bytes),
                p.plan.context,
                human_bytes(p.plan.vram_bytes),
                human_bytes(p.plan.ram_bytes)
            );
        }
    }
    Ok(0)
}

fn starters_cmd(a: StartersArgs) -> Result<u8, Box<dyn std::error::Error>> {
    let cat = Catalog::from_json(&std::fs::read(&a.catalog)?)?;
    let (hw, notes) = detect_hardware(&a.hw);
    for n in &notes {
        out::note(format!("note: {n}"));
    }
    let picks = cat.starters(&hw, a.n);
    if out::json() {
        out::print_json(json!({ "picks": serde_json::to_value(&picks)?, "notes": notes }))?;
    } else {
        println!("{}", serde_json::to_string_pretty(&picks)?);
    }
    Ok(0)
}

// ---------------------------------------------------------------------------------------------------------------
// plinth quickstart
// ---------------------------------------------------------------------------------------------------------------

#[derive(Args)]
pub struct QuickstartArgs {
    /// `owner/name` of a GGUF repository, e.g. `Qwen/Qwen3-0.6B-GGUF`.
    pub repo: String,
    /// Quantisation or part of a file name to use (default: the variant the probe recommends).
    #[arg(long)]
    pub variant: Option<String>,
    /// Library root (store, models, engines). Also read from PLINTH_LIBRARY; default: the library the Plinth app uses.
    #[arg(long, env = "PLINTH_LIBRARY")]
    pub library: Option<PathBuf>,
    /// Context size in tokens (default: the recommendation capped by --max-context, or that cap without an estimate).
    #[arg(long)]
    pub context: Option<u32>,
    /// Cap for the recommended context, so a first run stays small.
    #[arg(long, default_value_t = 8192)]
    pub max_context: u32,
    /// Refuse to download more than this many GB (a quickstart is meant for small models).
    #[arg(long, default_value_t = 2.0)]
    pub max_gb: f64,
    /// Extra folder to search for an existing llama.cpp build (repeatable). Also PLINTH_ENGINE_SCAN.
    #[arg(long = "scan")]
    pub scan: Vec<PathBuf>,
    /// Gateway address (default: the app's saved gateway port on 127.0.0.1, 17870 unless changed). Use another port when something else already listens there.
    #[arg(long)]
    pub listen: Option<std::net::SocketAddr>,
    /// Probe and print the plan, then stop before downloading.
    #[arg(long)]
    pub dry_run: bool,
    #[command(flatten)]
    pub net: NetArgs,
    #[command(flatten)]
    pub hw: HwArgs,
}

#[derive(clap::Parser)]
struct RunWrap {
    #[command(flatten)]
    run: crate::engines::RunArgs,
}

// Do not substitute an uninspected (possibly companion-only) group.
fn quickstart_variant<'a>(variants: &'a [probe::Variant], recommended: Option<&str>, want: Option<&str>) -> Option<&'a probe::Variant> {
    variants.iter()
        .filter(|v| v.header_read && v.complete && !v.files.is_empty())
        .filter(|v| want.is_none_or(|w| probe::matches_variant(&v.id, v.quant.as_deref(), &v.files, w)))
        .min_by_key(|v| (Some(v.id.as_str()) != recommended, v.total_bytes))
}

#[test]
fn a_complete_file_needs_no_estimate_or_recommendation_for_quickstart() {
    let mut variants = [probe::Variant {
        id: "m".into(), quant: None, files: vec![plinth_hub::repo::RepoFile { path: "m.gguf".into(), size: 100, sha256: None }],
        total_bytes: 100, shards: 1, complete: true, bits_per_weight: None,
        plan: None, llama_cpp: None, verified_engines: vec![], header_read: true,
    }];
    assert!(quickstart_variant(&variants, None, Some("m.gguf")).is_some());
    assert!(quickstart_variant(&variants, Some("m"), Some("missing.gguf")).is_none());
    variants[0].header_read = false;
    assert!(quickstart_variant(&variants, Some("m"), Some("m.gguf")).is_none());
}

fn quickstart_context(plan: Option<&probe::PlanSummary>, requested: Option<u32>, cap: u32) -> u32 {
    requested.unwrap_or_else(|| plan.map_or(cap, |p| p.context.min(u64::from(cap)) as u32))
}

#[test]
fn quickstart_keeps_explicit_context_even_when_memory_is_uncertain() {
    let plan = probe::PlanSummary {
        fits: false, offload: plinth_hub::estimate::Offload::CpuOnly, context: 16_384,
        vram_bytes: 0, ram_bytes: 1 << 30, disk_bytes: 0, kv_bytes: 0,
    };
    for estimate in [None, Some(&plan)] {
        assert_eq!(quickstart_context(estimate, Some(262_144), 8192), 262_144);
        assert_eq!(quickstart_context(estimate, None, 8192), 8192);
    }
    assert_eq!(quickstart_context(Some(&plan), None, 32_768), 16_384);
}

/// probe (early stop) -> pick the file -> download into the library (verified) -> `plinth run --smoke`:
/// start on the engine Plinth recommends for this model and this PC (see [`plinth_engines::recommend`]), one non-streaming and one
/// streaming chat on each API path, stop.
///
/// With `--json` stdout is one JSON object per line (`step`, `probe`, `downloaded`, the `run` events, `done`);
/// with `--json --dry-run` it is a single object.
pub fn quickstart(a: QuickstartArgs) -> Result<u8, Box<dyn std::error::Error>> {
    use plinth_runtime::download::{DownloadRequest, Downloader, DownloaderConfig};
    use plinth_runtime::progress::{FnSink, TaskProgress, TaskState};
    use plinth_runtime::settings::{Settings, SettingsStore};
    use plinth_runtime::Library;
    use std::sync::Arc;

    let library = crate::defaults::library(&a.library)?;
    let stream = out::json() && !a.dry_run;
    let step = |n: u32, text: String| {
        if stream {
            out::event("step", json!({ "step": n, "of": 4, "message": text.trim() }));
        } else if !out::json() {
            println!("{n}/4  {text}");
        }
    };
    let (repo, rev) = split_repo_rev(&a.repo)?;
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    step(1, format!("Probing {repo} (no weights are downloaded) ..."));
    let client = make_client(&a.net)?;
    let (hw, notes) = detect_hardware(&a.hw);
    for n in notes {
        out::note(format!("note: {n}"));
    }
    let mut opts = ProbeOptions::new(hw);
    opts.ple_files = plinth_engines::qwen4::native_ple_files();
    opts.variant = a.variant.clone();
    opts.depth = ReadDepth::Quick;
    let mut report = rt.block_on(probe::probe(&client, &repo, &rev, &opts))?;
    // The default recommendation may have been estimated from a different file.
    // Inspect its own header before downloading. Missing shape keys require a tensor table.
    let unchecked = report.variants.iter()
        .find(|v| Some(&v.id) == report.recommended_variant.as_ref() && !v.header_read)
        .and_then(|v| v.files.first()).map(|f| f.path.clone());
    if unchecked.is_some() || (report.header.is_some() && !report.variants.iter().any(|v| v.complete)) {
        if let Some(path) = unchecked {
            opts.variant = Some(path);
        }
        opts.depth = ReadDepth::Full;
        report = rt.block_on(probe::probe(&client, &repo, &rev, &opts))?;
    }
    if !out::json() {
        eprint!("{}", probe::human_summary(&report));
    }
    let v = quickstart_variant(&report.variants, report.recommended_variant.as_deref(), a.variant.as_deref())
        .ok_or_else(|| out::check_failed(match &a.variant {
            Some(want) => format!("No complete variant matches {want:?}. Nothing was downloaded."),
            None => "the repository has no complete standalone GGUF variant".to_string(),
        }))?;
    // A named file may be incomplete or a companion. A fallback chosen for the
    // repository report must never replace that exact path for a download.
    if let Some(want) = &a.variant {
        if report.repo_files.iter().any(|f| f.path == *want) && !v.files.iter().any(|f| f.path == *want) {
            return Err(out::check_failed(format!("No complete standalone model matches {want:?}. Nothing was downloaded.")));
        }
    }
    let plan = v.plan.as_ref();
    let gb = v.total_bytes as f64 / 1e9;
    if stream {
        out::event("probe", json!({
            "repo": repo, "variant": v.id, "files": v.files.iter().map(|f| json!({ "path": f.path, "size": f.size })).collect::<Vec<_>>(),
            "bytes": v.total_bytes, "vram_bytes": plan.map(|p| p.vram_bytes), "ram_bytes": plan.map(|p| p.ram_bytes),
            "context": plan.map(|p| p.context), "fits": plan.map(|p| p.fits),
        }));
    } else if let Some(plan) = plan.filter(|_| !out::json()) {
        println!("     variant {} ({} file(s), {:.2} GB), estimated {} VRAM / {} RAM at context {}", v.id, v.files.len(), gb, human_bytes(plan.vram_bytes), human_bytes(plan.ram_bytes), plan.context);
    }
    if !plan.is_some_and(|p| p.fits) {
        out::note("Memory fit is uncertain. The engine may run slowly or fail to load. You can select a smaller --variant.");
    }
    if gb > a.max_gb {
        return Err(out::check_failed(format!("{:.2} GB is more than --max-gb {}; raise it if you really want this model", gb, a.max_gb)));
    }
    let ctx = quickstart_context(plan, a.context, a.max_context);
    let settings: Settings = SettingsStore::default_location().and_then(|s| s.load()).unwrap_or_default();
    let mut cfg = DownloaderConfig::from_settings(&settings);
    if !a.net.endpoints.is_empty() {
        cfg.endpoints = a.net.endpoints.iter().map(|e| e.trim_end_matches('/').to_string()).collect();
    }
    if a.dry_run {
        let guards = out::guards(&library, v.total_bytes, cfg.space_reserve_bytes)?;
        let ok = guards["ok"].as_bool().unwrap_or(true);
        if out::json() {
            out::print_json(json!({
                "dry_run": true, "repo": repo, "variant": v.id, "context": ctx,
                "estimated": plan.is_some(), "fits": plan.map(|p| p.fits),
                "files": v.files.iter().map(|f| json!({ "path": f.path, "size": f.size })).collect::<Vec<_>>(),
                "would_write_bytes": v.total_bytes, "guards": guards, "ok": ok,
            }))?;
        } else {
            println!("dry run: would download {} and run it with context {ctx}", v.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>().join(", "));
            println!("{}", out::guards_text(&guards));
        }
        return Ok(if ok { 0 } else { exit::CHECK_FAILED });
    }

    step(2, format!("Downloading into {} (resumable, SHA-256 checked) ...", library.display()));
    let last_pct = std::sync::Mutex::new((String::new(), 101u64));
    let sink = Arc::new(FnSink(move |p: &TaskProgress| {
        let pct = if p.bytes_total > 0 { p.bytes_done * 100 / p.bytes_total } else { 0 };
        let mut l = last_pct.lock().unwrap();
        if l.0 != p.label || pct >= l.1.saturating_add(10) || pct == 100 && l.1 != 100 || p.state != TaskState::Downloading && l.1 != 200 {
            *l = (p.label.clone(), if p.state == TaskState::Downloading { pct } else { 200 });
            if out::json() {
                out::event_err("progress", json!({ "label": p.label, "state": format!("{:?}", p.state), "percent": pct, "bytes_done": p.bytes_done, "bytes_total": p.bytes_total, "rate_bps": p.rate_bps }));
            } else {
                eprintln!("     {} {:?} {}%  {:.1} MB/s", p.label, p.state, pct, p.rate_bps as f64 / 1e6);
            }
        }
    }));
    let dl = Downloader::new(Library::open(&library)?, cfg, sink)?;
    let mut first_model: Option<PathBuf> = None;
    for f in &v.files {
        let mut req = DownloadRequest::new(&repo, &f.path);
        req.revision = rev.clone();
        req.expected_size = Some(f.size);
        req.expected_sha256 = f.sha256.clone();
        let res = rt.block_on(dl.download(req))?;
        if out::json() {
            out::event("downloaded", json!({ "file": f.path, "size": res.size, "sha256": res.sha256, "verified": res.verified, "path": res.materialized.display().to_string() }));
        } else {
            println!("     {} {} bytes, sha256 {} {}", f.path, res.size, &res.sha256[..16], if res.verified { "verified" } else { "(no expected hash known)" });
        }
        first_model.get_or_insert(res.materialized);
    }
    let model = first_model.ok_or("the variant has no files")?;
    drop(rt);

    step(3, format!("Starting the recommended engine on {} (context {ctx}) and chatting through the gateway ...", model.display()));
    let mut argv: Vec<std::ffi::OsString> = vec!["plinth-run".into(), model.into_os_string(), "--library".into(), library.clone().into_os_string(), "--context".into(), ctx.to_string().into(), "--smoke".into()];
    if let Some(l) = a.listen {
        argv.push("--listen".into());
        argv.push(l.to_string().into());
    }
    for s in &a.scan {
        argv.push("--scan".into());
        argv.push(s.clone().into_os_string());
    }
    use clap::Parser;
    let w = RunWrap::try_parse_from(argv)?;
    let code = crate::engines::run_model(w.run)?;
    if out::json() {
        out::event("done", json!({ "ok": code == 0, "exit_code": code }));
    } else {
        println!("4/4  {}", if code == 0 { "Done: downloaded, started, answered on both API paths, stopped. Keep it running with `plinth run <model file>`." } else { "The chat checks failed; see the lines above and the run folder." });
    }
    Ok(code)
}
