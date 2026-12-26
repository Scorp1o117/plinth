//! `plinth engine`, `plinth run` and `plinth gateway`: front end for the plinth-engines crate.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::{Args, Subcommand};
use plinth_core::msg::Coded;
use plinth_engines::adapter::{EngineAdapter, Progress, ProgressEvent};
use plinth_engines::download::RuntimeDownloader;
use plinth_engines::gateway::{self, ActiveBackend, Gateway, GatewayConfig, MessagesMode};
use plinth_engines::host::EngineHost;
use plinth_engines::basalt::{native_pack, BasaltAdapter};
use plinth_engines::llama_cpp::LlamaCppAdapter;
use plinth_engines::modelmeta;
use plinth_engines::ninfer::NinferAdapter;
use plinth_engines::kvmem::KvmemAdapter;
use plinth_engines::polystrata::PolyStrataAdapter;
use plinth_engines::strata::StrataAdapter;
use plinth_engines::supervisor::StartOptions;
use plinth_engines::{
    recommend::{self, EngineChoice, ModelShape},
    Backend, EngineId, HardwareFacts, LaunchOptions, Library, ModelFiles, PresetId, Support, SupportLevel,
};
use serde_json::{json, Value};

use crate::out::{self, exit};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The GitHub mirrors of the person's `settings.json` (`github_mirrors`), in the order they are tried; the official
/// address is always tried last. `PLINTH_NO_MIRROR` turns every mirror off, as it always has.
fn engine_mirrors() -> plinth_engines::mirrors::EngineMirrors {
    let settings = plinth_runtime::settings::SettingsStore::default_location().and_then(|s| s.load()).unwrap_or_default();
    plinth_engines::mirrors::EngineMirrors::of_settings(&settings)
}

#[derive(Args, Clone)]
pub struct LibraryArgs {
    /// Library root (engines, runs, downloads live under it). Also read from PLINTH_LIBRARY; default: the library the Plinth app uses.
    #[arg(long, env = "PLINTH_LIBRARY")]
    library: Option<PathBuf>,
    /// Extra folder to search for an existing engine build (repeatable). Also PLINTH_ENGINE_SCAN.
    #[arg(long = "scan")]
    scan: Vec<PathBuf>,
    /// Python interpreter for Strata, PolyStrata and Basalt (default: a venv found in the scanned folder).
    #[arg(long)]
    python: Option<PathBuf>,
    /// Strata or PolyStrata control folder (the `terminal` folder with serve/server.py).
    #[arg(long)]
    control: Option<PathBuf>,
    /// Basalt converter folder (default: data/basalt-v*/src in the scanned folder).
    #[arg(long)]
    converter: Option<PathBuf>,
    /// Accepted for old scripts and recorded commands; it does nothing now. Basalt needs no switch.
    #[arg(long)]
    #[allow(dead_code)]
    experimental: bool,
}

/// One adapter of any engine, kept with its concrete type where the CLI needs it.
#[derive(Clone)]
pub(crate) enum Adapter {
    Llama(Arc<LlamaCppAdapter>),
    Strata(Arc<StrataAdapter>),
    Poly(Arc<PolyStrataAdapter>),
    Basalt(Arc<BasaltAdapter>),
    Ninfer(Arc<NinferAdapter>),
    Kvmem(Arc<KvmemAdapter>),
}

impl Adapter {
    pub(crate) fn dynamic(&self) -> Arc<dyn EngineAdapter> {
        match self {
            Adapter::Llama(a) => a.clone(),
            Adapter::Strata(a) => a.clone(),
            Adapter::Poly(a) => a.clone(),
            Adapter::Basalt(a) => a.clone(),
            Adapter::Ninfer(a) => a.clone(),
            Adapter::Kvmem(a) => a.clone(),
        }
    }

    fn library(&self) -> Library {
        match self {
            Adapter::Llama(a) => a.library().clone(),
            Adapter::Strata(a) => a.library().clone(),
            Adapter::Poly(a) => a.library().clone(),
            Adapter::Basalt(a) => a.library().clone(),
            Adapter::Ninfer(a) => a.library().clone(),
            Adapter::Kvmem(a) => a.library().clone(),
        }
    }
}

impl LibraryArgs {
    pub(crate) fn library(&self) -> Res<Library> {
        Ok(Library::new(crate::defaults::library(&self.library)?))
    }

    fn scan_dirs(&self) -> Vec<PathBuf> {
        let mut dirs = self.scan.clone();
        if let Some(v) = std::env::var_os("PLINTH_ENGINE_SCAN") {
            dirs.extend(std::env::split_paths(&v));
        }
        let mut seen: Vec<String> = Vec::new();
        dirs.retain(|d| {
            let k = d.to_string_lossy().replace('/', r"\").trim_end_matches(r"\").to_ascii_lowercase();
            if seen.contains(&k) {
                false
            } else {
                seen.push(k);
                true
            }
        });
        dirs
    }

    fn adapter(&self) -> Res<LlamaCppAdapter> {
        let lib = self.library()?;
        let dl = RuntimeDownloader::for_engine_assets(lib.root())?;
        let mut a = LlamaCppAdapter::new(lib, Arc::new(dl)).with_mirrors(engine_mirrors());
        for d in self.scan_dirs() {
            a = a.with_scan_dir(d, "a folder you added");
        }
        Ok(a)
    }

    pub(crate) fn adapter_for(&self, id: EngineId) -> Res<Adapter> {
        let lib = self.library()?;
        let origin = "a folder you added";
        Ok(match id {
            EngineId::LlamaCpp => Adapter::Llama(Arc::new(self.adapter()?)),
            EngineId::Strata => {
                let mut a = StrataAdapter::new(lib).with_mirrors(engine_mirrors());
                for d in self.scan_dirs() {
                    a = a.with_scan_dir(d, origin);
                }
                if let Some(p) = &self.python {
                    a = a.with_python(p);
                }
                if let Some(p) = &self.control {
                    a = a.with_control_dir(p);
                }
                Adapter::Strata(Arc::new(a))
            }
            EngineId::Polystrata => {
                let mut a = PolyStrataAdapter::new(lib).with_mirrors(engine_mirrors());
                for d in self.scan_dirs() {
                    a = a.with_scan_dir(d, origin);
                }
                if let Some(p) = &self.python {
                    a = a.with_python(p);
                }
                if let Some(p) = &self.control {
                    a = a.with_control_dir(p);
                }
                Adapter::Poly(Arc::new(a))
            }
            EngineId::Basalt => {
                let mut a = BasaltAdapter::new(lib).with_mirrors(engine_mirrors());
                for d in self.scan_dirs() {
                    a = a.with_scan_dir(d, origin);
                }
                if let Some(p) = &self.python {
                    a = a.with_python(p);
                }
                if let Some(p) = &self.converter {
                    a = a.with_converter_dir(p);
                }
                Adapter::Basalt(Arc::new(a))
            }
            EngineId::Ninfer => {
                let mut a = NinferAdapter::new(lib);
                for d in self.scan_dirs() {
                    a = a.with_scan_dir(d, origin);
                }
                Adapter::Ninfer(Arc::new(a))
            }
            EngineId::Kvmem => {
                let mut a = KvmemAdapter::new(lib);
                for d in self.scan_dirs() {
                    a = a.with_scan_dir(d, origin);
                }
                Adapter::Kvmem(Arc::new(a))
            }
        })
    }
}

#[derive(Subcommand)]
pub enum EngineCommand {
    /// Show engines, how well each fits this PC, and the builds that exist.
    List {
        #[command(flatten)]
        lib: LibraryArgs,
    },
    /// The folders searched for engines that are already on this PC (the `engine_scan` setting the app uses).
    /// Adding a folder only records it. The desktop app can test and activate a build with "Use this build".
    Scan {
        #[command(subcommand)]
        command: ScanCommand,
    },
    /// Bring an existing build into the library (hardlink, never a copy or a move).
    Import {
        #[command(flatten)]
        lib: LibraryArgs,
        /// llama_cpp (default), strata, polystrata or basalt.
        #[arg(long, default_value = "llama_cpp")]
        engine: String,
        /// Import only the build in this folder (llama_cpp only; the others are found with --scan).
        dir: Option<PathBuf>,
        /// Basalt only: check this folder against the official package of a release before importing it. No engine
        /// package is downloaded until `--yes` is given; without it the command prints the release, where its checksum
        /// comes from and what fetching the package would transfer, and stops. The release and its checksum may be
        /// looked up online for that answer.
        #[arg(long)]
        verify_official: Option<PathBuf>,
        /// The release to check the folder against (`v0.7.3`). Default: the latest release.
        #[arg(long)]
        release: Option<String>,
        /// An official package already on disk to check the folder against. It is used only when its bytes are the ones
        /// the checksum Plinth trusts names; it is never overwritten and never thrown away.
        #[arg(long)]
        package: Option<PathBuf>,
        /// Fetch the official package (only with --verify-official, and only when no package on disk is already the
        /// official one).
        #[arg(long)]
        yes: bool,
    },
    /// Bring files an earlier build derived (Strata trunk, PolyStrata tokenizer, Basalt pack) into the
    /// library by hardlink and stamp them with the identity of their inputs. Nothing is rebuilt;
    /// an identity that cannot be confirmed is reported and nothing is stamped.
    Adopt {
        #[command(flatten)]
        lib: LibraryArgs,
        /// strata-gguf, polystrata or basalt.
        kind: String,
        /// The ready.json the earlier build wrote next to its output.
        ready_json: PathBuf,
        /// Skip only the output files' hash check (their sizes are still compared, and source
        /// shards are still verified). Default: hash the output files.
        #[arg(long)]
        skip_output_hash: bool,
    },
    /// Show what each installed engine build can do and what says so (the engine, its control, or a measurement of that exact build).
    /// Read-only: it writes no record and nothing else; a build without a valid record is asked in memory.
    Caps(crate::engine_caps::CapsArgs),
    /// Preview a custom engine description read from bounded standard input (requires --stdin) against one model format.
    /// Read-only: no library, config, file access, engine discovery, execution or authorization.
    Preview {
        /// Model format to check: gguf, strata_pack, basalt_pack or sherpa_onnx.
        #[arg(value_name = "FORMAT")]
        format: Option<String>,
        /// Model format to check (alternative to the positional FORMAT).
        #[arg(long = "format", value_name = "FORMAT")]
        format_flag: Option<String>,
        /// Read the description from non-interactive standard input (at most 16 KiB).
        #[arg(long)]
        stdin: bool,
    },
    /// Download and install an engine: llama.cpp (the build for this PC, or --backend), or Strata,
    /// PolyStrata and the Basalt parts (Python, converter, CUDA libraries) from their pinned downloads.
    Install {
        #[command(flatten)]
        lib: LibraryArgs,
        /// llama_cpp (default), strata, polystrata or basalt.
        #[arg(long, default_value = "llama_cpp")]
        engine: String,
        /// llama.cpp only: cpu, vulkan, cuda12 or cuda13. Default: chosen from this PC's hardware.
        #[arg(long)]
        backend: Option<String>,
        /// Print what would be downloaded and how big it is, and check the guards (free space, PLINTH_MAX_NEW_BYTES),
        /// without downloading anything. For strata, polystrata and basalt it also checks the size of every file at its
        /// mirror and at the official source. Exit 2 when a guard or a source refuses.
        #[arg(long)]
        dry_run: bool,
        /// Install only one part: strata-control, polystrata-control, polystrata-cuda,
        /// basalt-source or basalt-cuda, or `engine` for the engine files.
        #[arg(long)]
        only: Option<String>,
    },
    /// Ask GitHub whether newer engine builds exist (cached for 24 hours; tiny requests).
    CheckUpdates(crate::engine_update::CheckArgs),
    /// Update an engine to its latest build (or --to <tag>): download beside the old build, verify,
    /// run a start-up test, switch only if it passes. The old build is kept.
    Update(crate::engine_update::UpdateArgs),
    /// Switch an engine back to the build it had before the last update.
    Rollback(crate::engine_update::RollbackArgs),
    /// Make the derived files a model needs for an engine (Strata trunk and pack, PolyStrata tokenizer, Basalt pack)
    /// into the library. This is the only command that converts, and it only converts when you run it. Shows the plan
    /// first; Ctrl+C stops and cleans up. `--dry-run` prints the plan, the space it needs and the guards, and converts nothing.
    Prepare {
        #[command(flatten)]
        lib: LibraryArgs,
        /// The first part of the model's GGUF files.
        gguf: PathBuf,
        /// strata, polystrata or basalt.
        #[arg(long)]
        engine: String,
        /// Print the plan (steps, space, folder, fingerprint) and the guards, then stop. Nothing is converted.
        /// Exit 2 when a guard (free space, PLINTH_MAX_NEW_BYTES) would refuse the conversion.
        #[arg(long, visible_alias = "dry-run")]
        plan_only: bool,
        /// Stop by itself after this many seconds, as if Ctrl+C were pressed (for testing).
        #[arg(long)]
        cancel_after: Option<u64>,
        /// Prepare for this installed build (for example v0.7.0) instead of the one Plinth would pick.
        #[arg(long)]
        build: Option<String>,
        /// Strata only: the PLE table file to pass as `--ple-gguf` when no shard of the model holds
        /// `per_layer_token_embd.weight` (issue #62). The file must really contain that tensor, or the
        /// plan is refused. Usually the last shard of a multi-shard model, kept in another folder.
        /// When only the last split piece is missing, an explicitly named pure PLE table fills it only
        /// when the GGUF headers prove the missing piece holds only that table; otherwise the original
        /// missing-shard refusal stays.
        #[arg(long = "ple-gguf", value_name = "FILE")]
        ple_gguf: Option<PathBuf>,
        /// The most the conversion may have written in its work folder, in bytes (finished steps of an earlier run count). The
        /// default is what the plan prints (its estimate plus a small allowance); a run past it stops cleanly, keeps its
        /// finished steps, and says how much was written. Raise it to continue after such a stop.
        #[arg(long, value_name = "BYTES")]
        max_write_bytes: Option<u64>,
    },
    /// Get the native Basalt pack of Qwen4-35B-A3B into the library: the published 34.4 GB pack, or the 4.17 GB patch applied
    /// to the official base pack the library already has. Both are checked by size and SHA-256; the result is recorded so Plinth
    /// never hashes it again. `--dry-run` prints the plan and the guards and writes nothing. `--json` for scripts.
    GetPack {
        #[command(flatten)]
        lib: LibraryArgs,
        /// basalt (only Basalt has a native pack).
        #[arg(default_value = "basalt")]
        engine: String,
        /// Print the route, the exact bytes, the disk space and the guards, then stop. Nothing is downloaded, written or recorded
        /// (a base pack with no digest record is read to check it, and nothing is recorded for it).
        #[arg(long)]
        dry_run: bool,
        /// Use this local patch file instead of downloading the published one (offline use and the one proof).
        #[arg(long)]
        patch: Option<PathBuf>,
        /// Use this official base pack instead of the one found in the library (it is still checked against the published SHA-256).
        #[arg(long)]
        base: Option<PathBuf>,
    },
}

#[derive(Args)]
pub struct RunArgs {
    /// A .gguf file (the first part of a split model is enough), or a Strata .strata pack.
    gguf: PathBuf,
    /// llama_cpp, strata, polystrata or basalt. Default: the engine Plinth recommends for this model and this PC — Basalt,
    /// PolyStrata, Strata, then llama.cpp on an RTX 50; PolyStrata, Strata, then llama.cpp on any other NVIDIA card; llama.cpp
    /// otherwise. The order is in the output (`engine_order`), and a choice given here always wins.
    #[arg(long)]
    engine: Option<String>,
    /// balanced, long_context or low_vram.
    #[arg(long, default_value = "balanced")]
    preset: String,
    #[command(flatten)]
    lib: LibraryArgs,
    /// Gateway address. Default: the gateway port saved by the Plinth app (17870 unless changed there) on 127.0.0.1; 0.0.0.0 or a LAN address needs an access key (see --access-key).
    #[arg(long)]
    listen: Option<SocketAddr>,
    #[command(flatten)]
    remote: crate::remote::RemoteArgs,
    /// Name clients use in the `model` field.
    #[arg(long)]
    alias: Option<String>,
    #[arg(long)]
    context: Option<u32>,
    /// Layers on the graphics card (default: worked out from free video memory).
    #[arg(long)]
    gpu_layers: Option<u32>,
    /// Keep the experts of the first N layers in RAM (mixture-of-experts models).
    #[arg(long)]
    n_cpu_moe: Option<u32>,
    /// Seconds to wait for the model to load.
    #[arg(long, default_value_t = 1800)]
    ready_timeout: u64,
    /// Conversation-memory type: f16, q8_0, q4_0, or nvfp4 (PolyStrata only: its `--kv nvfp4`, Qwen4 on an NVIDIA CUDA SM80+ GPU,
    /// which the engine checks itself). llama.cpp b12971 also takes f32, bf16, f8_e4m3, q4_1, iq4_nl, q5_0 and q5_1.
    /// llama.cpp takes it as --cache-type-k/-v, the Strata engines as --kv. Omitted is Plinth's own
    /// choice for the engine.
    #[arg(long, value_name = "TYPE")]
    cache_type: Option<String>,
    /// Flash Attention: on or off (llama.cpp -fa). Omitted leaves it to llama.cpp.
    #[arg(long, value_name = "on|off")]
    flash_attn: Option<String>,
    /// Tokens processed together (llama.cpp -b; -ub follows when it is smaller).
    #[arg(long)]
    batch_size: Option<u32>,
    /// CPU threads (llama.cpp -t, PolyStrata --threads). Omitted is every physical core.
    #[arg(long)]
    threads: Option<u32>,
    /// Graphics cards this launch may use: `auto` (the default: every card that suits the engine, so two cards are both used), `cpu`
    /// (llama.cpp only: nothing on a card), or card numbers as the plan lists them, `--devices 0` or `--devices 0,1`.
    #[arg(long, value_name = "auto|cpu|N[,N]")]
    devices: Option<String>,
    /// One extra engine argument, appended after everything Plinth passes (repeatable; quotes group one argument that
    /// contains spaces). No shell: one argv element each. What the engine does not take (the model, --port, Basalt's
    /// config-file start) is refused before anything starts. Saved profiles and the app's Parameters field carry the same list.
    #[arg(long = "extra-arg", value_name = "ARG")]
    extra_arg: Vec<String>,
    /// Use this installed build (for example v0.7.0) instead of the one Plinth would pick.
    #[arg(long)]
    build: Option<String>,
    /// Speculative decoding on PolyStrata: auto (the default), mtp or off. Omitted is auto: the engine's own behaviour, which
    /// uses the model's MTP when the file has it and runs its normal path when it does not, with nothing forced off. mtp asks
    /// for the MTP explicitly and adds PolyStrata's draft vocabulary and 4-bit draft head when its control folder ships them;
    /// off is the only choice that passes `--no-draft` (issue #135).
    #[arg(long, value_name = "off|auto|mtp")]
    drafting: Option<String>,
    /// Conversation cache of the Strata engines (`--conversation-cache-mib`): a number of MiB, `0` to keep it off, or `auto` for
    /// the engine to size it from the RAM free once the model is loaded. Omitted writes no flag, so the engine keeps its own
    /// default — the cache off on the PolyStrata builds checked so far (issue #288). An `--conversation-cache-mib` in
    /// `--extra-arg` is the one that runs, and then this writes nothing.
    #[arg(long, value_name = "auto|0|MiB")]
    conversation_cache_mib: Option<String>,
    /// Strata only: the PLE table file to pass as `--ple-gguf` when no shard of the model holds
    /// `per_layer_token_embd.weight` (issue #62). The file must really contain that tensor, or the
    /// start is refused. Usually the last shard of a multi-shard model, kept in another folder.
    /// When only the last split piece is missing, an explicitly named pure PLE table fills it only
    /// when the GGUF headers prove the missing piece holds only that table; otherwise the original
    /// missing-shard refusal stays.
    #[arg(long = "ple-gguf", value_name = "FILE")]
    ple_gguf: Option<PathBuf>,
    /// Show what would run (command line, .bat, plain-language notes) without starting the engine or the gateway.
    #[arg(long, visible_alias = "dry-run")]
    print_only: bool,
    /// Start, send a few short requests through the gateway, stop, and report. Exit code 0 if all passed, 1 if one failed.
    #[arg(long)]
    smoke: bool,
}

#[derive(Args)]
pub struct GatewayArgs {
    /// Address to serve on. Default: the gateway port saved by the Plinth app (17870 unless changed there) on 127.0.0.1; 0.0.0.0:<port> (all adapters) or one LAN address works
    /// only with an access key (--access-key, PLINTH_ACCESS_KEY, or --generate-key).
    #[arg(long)]
    listen: Option<SocketAddr>,
    #[command(flatten)]
    remote: crate::remote::RemoteArgs,
    /// Library root: the request history goes to <library>/metrics. Also read from PLINTH_LIBRARY.
    #[arg(long, env = "PLINTH_LIBRARY")]
    library: Option<PathBuf>,
    /// Port of an engine that is already running (an OpenAI-compatible server on 127.0.0.1).
    #[arg(long)]
    backend_port: Option<u16>,
    #[arg(long, default_value = "model")]
    alias: String,
    /// Always translate /v1/messages to chat completions, even if the engine has its own.
    #[arg(long)]
    translate_messages: bool,
    /// Append one JSON line per request to this file.
    #[arg(long)]
    access_log: Option<PathBuf>,
}

pub(crate) struct PrintProgress {
    last: Mutex<(String, u64, String)>,
    cancel: Arc<AtomicBool>,
}

impl Progress for PrintProgress {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn event(&self, ev: ProgressEvent) {
        let mut last = self.last.lock().unwrap();
        let pct = ev.total_bytes.filter(|t| *t > 0).map_or(0, |t| ev.done_bytes * 100 / t);
        // a repeated message (the same mirror line, again and again) is not printed twice
        let msg = ev.message.clone().unwrap_or_default();
        if last.0 != ev.task || pct >= last.1 + 10 || (ev.message.is_some() && msg != last.2) {
            if out::json() {
                out::event_err(
                    "progress",
                    json!({
                        "task": ev.task, "done_bytes": ev.done_bytes, "total_bytes": ev.total_bytes,
                        "percent": ev.total_bytes.filter(|t| *t > 0).map(|_| pct), "message": ev.message,
                    }),
                );
            } else {
                eprintln!(
                    "  {}: {}{}",
                    ev.task,
                    ev.total_bytes.map_or(format!("{} bytes", ev.done_bytes), |_| format!("{pct}%")),
                    ev.message.map(|m| format!(" ({m})")).unwrap_or_default()
                );
            }
            *last = (ev.task, pct, msg);
        }
    }
}

pub(crate) fn progress() -> PrintProgress {
    PrintProgress { last: Mutex::new((String::new(), 0, String::new())), cancel: Arc::new(AtomicBool::new(false)) }
}

/// A progress printer whose `cancelled()` turns true on Ctrl+C / Ctrl+Break, or after `after` seconds.
fn cancellable_progress(after: Option<u64>) -> PrintProgress {
    let p = progress();
    let flag = p.cancel.clone();
    let f2 = flag.clone();
    std::thread::spawn(move || {
        if let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() {
            rt.block_on(stop_signal());
            f2.store(true, Ordering::SeqCst);
        }
    });
    if let Some(s) = after {
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(s));
            flag.store(true, Ordering::SeqCst);
        });
    }
    p
}

pub(crate) fn gb(n: u64) -> String {
    format!("{:.1} GB", n as f64 / 1e9)
}

/// A word from a fixed list (engine, preset ...) that the command line got wrong is a usage error.
pub(crate) fn parse_word<T: std::str::FromStr>(s: &str) -> Res<T>
where
    T::Err: std::fmt::Display,
{
    s.parse::<T>().map_err(|e| out::usage(e.to_string()))
}

fn missing_error(code: plinth_core::msg::Coded, message: String) -> Box<dyn std::error::Error> {
    Box::new(out::CliError::new(code, message).with_exit(exit::MISSING))
}

/// A write of this many bytes is checked against the free space of the library's drive with this much kept free. The same
/// reserve as the runtime's downloads and the content store's copy: a half GiB, not a whole one.
pub(crate) const DOWNLOAD_RESERVE: u64 = 512 << 20;

#[derive(Subcommand)]
pub enum ScanCommand {
    /// Add a folder to search for engines already on this PC. It is recorded in the same `engine_scan` setting the
    /// desktop app uses; nothing is moved, copied or run.
    Add { folder: PathBuf },
    /// Remove a folder from that list.
    Remove { folder: PathBuf },
    /// The folders that are searched, and the builds found in them (read-only).
    List {
        #[command(flatten)]
        lib: LibraryArgs,
    },
}

/// `plinth engine scan add|remove|list`: the folders the desktop app and this command both search for engines that are
/// already on this PC. Adding one records it in `<data dir>/desktop-ui.json` (`engine_scan`) for discovery.
pub fn engine_scan(cmd: ScanCommand) -> Res<u8> {
    match cmd {
        ScanCommand::Add { folder } => {
            if !folder.is_dir() {
                let msg = format!("{} is not a folder", folder.display());
                return Err(crate::out::usage(msg));
            }
            let full = clean_dir(&folder);
            let data = plinth_runtime::settings::data_dir()?;
            let (dirs, added) = plinth_runtime::settings::add_engine_scan_dir(&data, &full)?;
            if out::json() {
                out::print_json(json!({
                    "engine_scan": dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>(),
                    "added": added, "path": full.display().to_string(),
                }))?;
                return Ok(exit::OK);
            }
            if added {
                println!("added {} to the engine folders (nothing was moved or copied)", full.display());
            } else {
                println!("{} is already in the engine folders", full.display());
            }
            for d in &dirs {
                println!("  {}", d.display());
            }
            Ok(exit::OK)
        }
        ScanCommand::Remove { folder } => {
            let data = plinth_runtime::settings::data_dir()?;
            let (dirs, removed) = plinth_runtime::settings::remove_engine_scan_dir(&data, &folder)?;
            if !removed {
                let msg = format!("{} is not in the engine folders", folder.display());
                return Err(crate::out::usage(msg));
            }
            if out::json() {
                out::print_json(json!({
                    "engine_scan": dirs.iter().map(|d| d.display().to_string()).collect::<Vec<_>>(),
                    "removed": true, "path": folder.display().to_string(),
                }))?;
                return Ok(exit::OK);
            }
            println!("removed {} from the engine folders (no file was touched)", folder.display());
            Ok(exit::OK)
        }
        ScanCommand::List { lib } => scan_list(lib),
    }
}

fn clean_dir(p: &Path) -> PathBuf {
    let full = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let s = full.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => full,
    }
}

fn scan_list(mut lib: LibraryArgs) -> Res<u8> {
    let data = plinth_runtime::settings::data_dir()?;
    let saved = plinth_runtime::settings::engine_scan_dirs(&data)?;
    let mut folders: Vec<(PathBuf, &'static str)> = saved.iter().map(|d| (d.clone(), "settings")).collect();
    if let Some(v) = std::env::var_os("PLINTH_ENGINE_SCAN") {
        for d in std::env::split_paths(&v) {
            if !folders.iter().any(|(f, _)| f == &d) {
                folders.push((d, "env"));
            }
        }
    }
    for d in &lib.scan {
        if !folders.iter().any(|(f, _)| f == d) {
            folders.push((d.clone(), "flag"));
        }
    }
    // the folders are a setting of their own: the list works before a library is chosen, and then only lists the folders
    lib.scan.extend(saved);
    let library = lib.library().ok();
    let mut builds = Vec::new();
    let mut rejected = Vec::new();
    let engines: &[EngineId] = if library.is_some() { &[EngineId::LlamaCpp, EngineId::Ninfer, EngineId::Strata, EngineId::Polystrata, EngineId::Basalt, EngineId::Kvmem] } else { &[] };
    for &id in engines {
        let a = lib.adapter_for(id)?;
        // one read-only pass: the builds, and the folders that hold something engine-shaped but are not (yet) usable,
        // each with the reason (issue #124). Nothing in a rejected folder is started, downloaded or imported.
        let (found, not_usable) = a.dynamic().discover_with_rejected();
        for f in found {
            // the library's own builds are listed as installed, not as found
            if library.as_ref().is_some_and(|l| f.root.starts_with(l.root())) {
                continue;
            }
            builds.push(json!({
                "engine": f.engine.as_str(), "name": f.engine.label(), "version": f.version,
                "backend": f.backend.label(), "root": f.root.display().to_string(),
                "exe": f.server_exe.display().to_string(), "origin": f.origin, "size_bytes": f.size_bytes,
                "commit": f.commit, "recognition": f.recognition, "missing": f.missing, "usable": true,
            }));
        }
        for r in not_usable {
            if library.as_ref().is_some_and(|l| r.root.starts_with(l.root())) {
                continue;
            }
            rejected.push(json!({
                "engine": r.engine.as_str(), "name": r.engine.label(), "version": "", "backend": "",
                "root": r.root.display().to_string(), "exe": r.exe.as_ref().map(|p| p.display().to_string()),
                "origin": r.origin, "reason": r.reason, "usable": false,
            }));
        }
    }
    if out::json() {
        out::print_json(json!({
            "folders": folders.iter().map(|(p, source)| json!({ "path": p.display().to_string(), "source": source })).collect::<Vec<_>>(),
            "builds": builds, "count": builds.len(), "rejected": rejected,
        }))?;
        return Ok(exit::OK);
    }
    if folders.is_empty() {
        println!("no engine folders are added (plinth engine scan add <folder>)");
    } else {
        println!("engine folders searched (read-only):");
        for (p, source) in &folders {
            println!("  {:<48}  {}", p.display(), source);
        }
    }
    if library.is_none() {
        println!("no library is chosen yet, so only the folders are listed (plinth autoload show)");
    } else if builds.is_empty() {
        println!("no {} build was found in them", "llama.cpp, NInfer, Strata, PolyStrata or Basalt");
    } else {
        println!("builds found in them:");
        for b in &builds {
            println!(
                "  {:<10} {:<28} {:<10} {}",
                b["name"].as_str().unwrap_or(""),
                b["version"].as_str().unwrap_or(""),
                b["backend"].as_str().unwrap_or(""),
                b["root"].as_str().unwrap_or("")
            );
            if let Some(r) = b["recognition"].as_str() {
                println!("    recognised: {r}");
            }
            if let Some(m) = b["missing"].as_array().filter(|a| !a.is_empty()) {
                println!("    not yet usable: {}", m.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>().join("; "));
            }
        }
    }
    if !rejected.is_empty() {
        println!("found, not yet usable (nothing in them was started, downloaded or imported):");
        for r in &rejected {
            println!("  {:<10} {}", r["name"].as_str().unwrap_or(""), r["root"].as_str().unwrap_or(""));
            if let Some(why) = r["reason"].as_str() {
                println!("    {why}");
            }
        }
    }
    Ok(exit::OK)
}

/// `plinth engine import --verify-official <folder>`: the explicit way to bring in an official Basalt release folder Plinth
/// has never installed on this machine.
///
/// It shows the release, where the checksum of its package comes from and what fetching that package would transfer, and
/// downloads **no engine package** until `--yes` is given (the release and its checksum may be looked up online for that
/// answer). A package already on disk that is the official one is used as it is, and then no package is downloaded at
/// all; one that is not is refused and left alone.
fn import_official(lib: &LibraryArgs, engine: &str, folder: &Path, release: Option<&str>, package: Option<&Path>, yes: bool) -> Res<u8> {
    let id: EngineId = parse_word(engine)?;
    if id != EngineId::Basalt {
        return Err(out::usage("only basalt has official release packages to check a folder against"));
    }
    let library = lib.library()?;
    let adapter = BasaltAdapter::new(library.clone());
    let updater = crate::engine_update::updater(lib, &None)?;
    let offer = adapter.official_offer(&updater, folder, release, package)?;
    let source = plinth_engines::basalt::official::source_words(offer.trust());
    if out::json() {
        out::print_json(json!({
            "offer": offer,
            "sentence": offer.coded().english(),
            "release": offer.release(),
            "source": source,
            "package": offer.package_name(),
            "package_size": offer.package_size(),
            "package_sha256": offer.package_sha256(),
            "download_bytes": offer.download_bytes(),
            "package_ready": offer.package_ready(),
            "confirmed": yes,
        }))?;
    } else {
        println!("{}", offer.coded().english());
        println!("  release:   {}", offer.release());
        println!("  checksum:  {source} (SHA-256 {})", offer.package_sha256());
        println!("  package:   {} ({})", offer.package_name(), gb(offer.package_size()));
        println!("  answered:  {}", offer.metadata_via());
        println!(
            "  transfer:  {}{}",
            gb(offer.download_bytes()),
            if offer.package_ready() { " (the package on disk is already the official one)" } else { "" }
        );
    }
    if offer.download_bytes() > 0 && !yes {
        if !out::json() {
            println!("No engine package was downloaded and nothing was imported. Run the same command with --yes to fetch the official package.");
        }
        return Ok(exit::CHECK_FAILED);
    }
    let verified = adapter.verify_official_folder(&updater, &offer, &progress())?;
    let r = adapter.import_official_folder(&verified, &progress())?;
    plinth_engines::caps::record_build(&library, &r.build);
    if out::json() {
        out::print_json(json!({
            "verified": verified.coded().english(),
            "imported": { "engine": id.as_str(), "version": r.build.build.version, "backend": r.build.build.backend, "root": json_path(&r.build.root), "mode": r.build.mode, "components": json_components(&r.build.components) },
            "files": r.files, "missing": r.missing, "notes": r.notes,
        }))?;
    } else {
        println!("{}", verified.coded().english());
        println!("imported {} {} -> {} ({:?})", id.as_str(), r.build.build.version, r.build.root.display(), r.build.mode);
        for (k, v) in &r.build.components {
            println!("    {k}: {}", v.display());
        }
        for m in &r.missing {
            println!("    not yet usable: {m}");
        }
        for n in &r.notes {
            println!("    note: {n}");
        }
    }
    Ok(exit::OK)
}

/// Single-item import refusals that leave a batch valid: an incomplete folder (missing Python, control
/// server or release file) or a same version/backend package-shape conflict. I/O, permission, budget,
/// security and cancellation errors are not in this set and still stop the command.
fn recoverable_import_error(e: &plinth_engines::Error) -> bool {
    matches!(e, plinth_engines::Error::ImportIncomplete(_) | plinth_engines::Error::ImportConflict(_))
}

/// A path for JSON output. JSON text is Unicode, while a Windows path can carry an unpaired UTF-16
/// surrogate and a Unix path arbitrary bytes; `PathBuf`'s own serializer refuses those and panics
/// inside `json!`. The same lossy spelling the human-readable lines use keeps the summary parseable.
fn json_path(p: &Path) -> String {
    p.display().to_string()
}

fn json_components(components: &BTreeMap<String, PathBuf>) -> BTreeMap<String, String> {
    components.iter().map(|(k, v)| (k.clone(), json_path(v))).collect()
}

pub fn engine(cmd: EngineCommand) -> Res<u8> {
    match cmd {
        EngineCommand::List { lib } => list(lib),
        EngineCommand::Scan { command } => engine_scan(command),
        EngineCommand::Caps(args) => crate::engine_caps::run(args),
        EngineCommand::Preview { format, format_flag, stdin } => {
            let word = match (format, format_flag) {
                (Some(word), None) | (None, Some(word)) => word,
                (Some(_), Some(_)) => return Err(out::usage("specify the model format once")),
                (None, None) => return Err(out::usage(crate::engine_preview::FORMAT_EXPECTED)),
            };
            if !stdin {
                return Err(out::usage(crate::engine_preview::STDIN_REQUIRED));
            }
            crate::engine_preview::run(&word)
        }
        EngineCommand::Import { lib, engine, dir, verify_official, release, package, yes } => {
            if let Some(folder) = verify_official {
                return import_official(&lib, &engine, &folder, release.as_deref(), package.as_deref(), yes);
            }
            let id: EngineId = parse_word(&engine)?;
            let ad = lib.adapter_for(id)?;
            let a = ad.dynamic();
            let found = match (&dir, id) {
                (Some(d), EngineId::LlamaCpp) => plinth_engines::llama_cpp::builds::detect(d, "a folder you chose").into_iter().collect::<Vec<_>>(),
                _ => a.discover_existing(),
            };
            if found.is_empty() {
                let msg = format!("No {} build found. Pass --scan <folder> (for llama.cpp you can also use `plinth engine install`).", id.label());
                if out::json() {
                    return Err(missing_error(plinth_core::msg::Coded::new(plinth_core::msg::Code::NoBuild).with("engine", id.as_str()), msg));
                }
                println!("{msg}");
                return Ok(exit::MISSING);
            }
            let pending: Vec<_> = found.into_iter().filter(|f| !f.root.starts_with(ad.library().root())).collect();
            let batch = pending.len() > 1;
            let mut rows = Vec::new();
            let mut failed = Vec::new();
            let mut conflicts = Vec::new();
            let mut had_failure = false;
            for f in pending {
                let b = match a.import(&f, &progress()) {
                    Ok(b) => b,
                    Err(e) if batch && recoverable_import_error(&e) => {
                        had_failure = true;
                        if out::json() {
                            let (coded, _, message) = out::classify(&e);
                            let row = json!({
                                "engine": id.as_str(), "version": f.version, "backend": f.backend, "root": json_path(&f.root),
                                "error": { "code": coded.code.as_str(), "params": coded.params, "message": message },
                            });
                            if matches!(e, plinth_engines::Error::ImportConflict(_)) {
                                conflicts.push(row.clone());
                            }
                            failed.push(row);
                        } else {
                            println!("not imported  {} {} {} -> {}: {e}", id.as_str(), f.version, f.backend.label(), f.root.display());
                        }
                        continue;
                    }
                    Err(e) => return Err(e.into()),
                };
                // Strata, PolyStrata and Basalt records are written inside the import; llama.cpp's is written here.
                plinth_engines::caps::record_build(&ad.library(), &b);
                if out::json() {
                    rows.push(json!({
                        "engine": id.as_str(), "version": f.version, "backend": f.backend, "root": json_path(&b.root), "mode": b.mode, "components": json_components(&b.components),
                    }));
                } else {
                    println!("imported {} {} {} -> {} ({:?})", id.as_str(), f.version, f.backend.label(), b.root.display(), b.mode);
                    for (k, v) in &b.components {
                        println!("    {k}: {}", v.display());
                    }
                }
            }
            if out::json() {
                if had_failure {
                    let mut summary = json!({ "imported": rows, "failed": failed });
                    if !conflicts.is_empty() {
                        summary["conflicts"] = json!(conflicts);
                    }
                    out::print_json(summary)?;
                } else {
                    out::print_json(json!({ "imported": rows }))?;
                }
            }
            Ok(if had_failure { exit::ERROR } else { exit::OK })
        }
        EngineCommand::Adopt { lib, kind, ready_json, skip_output_hash } => {
            let verify_output_hash = !skip_output_hash;
            let (id, label) = match kind.as_str() {
                "strata-gguf" => (EngineId::Strata, "Strata GGUF-derived files"),
                "polystrata" => (EngineId::Polystrata, "PolyStrata tokenizer"),
                "basalt" => (EngineId::Basalt, "Basalt pack"),
                o => return Err(out::usage(format!("unknown kind {o:?}; expected strata-gguf, polystrata or basalt"))),
            };
            let t = Instant::now();
            let ad = lib.adapter_for(id)?;
            let r = match ad.clone() {
Adapter::Strata(a) => a.adopt_gguf(&ready_json, verify_output_hash, &progress()),
                Adapter::Poly(a) => a.adopt_tokenizer(&ready_json, verify_output_hash, &progress()),
                Adapter::Basalt(a) => a.adopt_pack(&ready_json, verify_output_hash, &progress()),
                Adapter::Llama(_) | Adapter::Ninfer(_) | Adapter::Kvmem(_) => unreachable!(),
            };
            match r {
                Ok(rep) => {
                    // An adopted build is a trusted one: its record is written now (a valid record is left as it is).
                    for b in ad.dynamic().installed() {
                        plinth_engines::caps::record_build(&ad.library(), &b);
                    }
                    if out::json() {
                        out::print_json(json!({
                            "kind": kind, "adopted": true, "already_present": rep.already_present, "files": rep.files, "bytes": rep.bytes,
                            "hashed_bytes": rep.hashed_bytes, "dir": rep.dir, "fingerprint": rep.fingerprint, "notes": rep.notes,
                            "seconds": t.elapsed().as_secs_f64(),
                        }))?;
                        return Ok(exit::OK);
                    }
                    println!(
                        "{label}: {} ({} file(s), {}, {} hashed) in {:.1}s\n  folder:      {}\n  fingerprint: {}",
                        if rep.already_present { "already adopted, stamp is fresh" } else { "adopted and stamped" },
                        rep.files,
                        gb(rep.bytes),
                        gb(rep.hashed_bytes),
                        t.elapsed().as_secs_f64(),
                        rep.dir.display(),
                        rep.fingerprint
                    );
                    for n in &rep.notes {
                        println!("  - {n}");
                    }
                    Ok(exit::OK)
                }
                Err(e) => {
                    if out::json() {
                        let (coded, _, message) = out::classify(&e);
                        out::print_json(json!({
                            "kind": kind, "adopted": false, "reason": message,
                            "error": { "code": coded.code.as_str(), "params": coded.params, "message": message },
                        }))?;
                    } else {
                        println!("{label}: NOT adopted, nothing stamped.\n  {e}");
                    }
                    Ok(exit::CHECK_FAILED)
                }
            }
        }
        EngineCommand::Install { lib, engine, backend, dry_run, only } => {
            let id: EngineId = parse_word(&engine)?;
            if id != EngineId::LlamaCpp {
                return install_qwen4(lib, id, dry_run, only);
            }
            if only.is_some() {
                return Err(out::usage("--only is for strata, polystrata and basalt"));
            }
            let a = lib.adapter()?;
            let hw = HardwareFacts::probe_basic();
            let mut want = a.recommend_build(&hw).ok_or("no build to install")?;
            if let Some(b) = backend {
                want.backend = match b.as_str() {
                    "cpu" => Backend::Cpu,
                    "vulkan" => Backend::Vulkan,
                    "cuda12" => Backend::Cuda12,
                    "cuda13" => Backend::Cuda13,
                    o => return Err(out::usage(format!("unknown backend {o:?}; expected cpu, vulkan, cuda12 or cuda13"))),
                };
            }
            let assets = plinth_engines::llama_cpp::catalog::assets(want.backend);
            let total: u64 = assets.iter().map(|x| x.size).sum();
            if dry_run {
                let library = lib.library()?;
                let guards = out::guards(library.root(), total, DOWNLOAD_RESERVE)?;
                let ok = guards["ok"].as_bool().unwrap_or(true);
                if out::json() {
                    out::print_json(json!({
                        "dry_run": true, "engine": "llama_cpp", "version": want.version, "backend": want.backend, "folder": want.dir_name(),
                        "library": library.root().display().to_string(),
                        "assets": assets.iter().map(|x| json!({ "file": x.file, "bytes": x.size, "sha256": x.sha256, "url": x.url() })).collect::<Vec<_>>(),
                        "download_bytes": total, "would_write_bytes": total, "guards": guards, "ok": ok,
                    }))?;
                } else {
                    println!("dry run: llama.cpp {} ({}) would be installed into {} (nothing is downloaded):", want.version, want.backend.label(), library.root().display());
                    for x in assets {
                        println!("  {}  {} ({} bytes)", x.file, mb(x.size), x.size);
                    }
                    println!("  download total: {} (the unpacked files count against the disk budget too)", gb(total));
                    println!("{}", out::guards_text(&guards));
                    if !ok {
                        println!("  the install would be refused");
                    }
                }
                return Ok(if ok { exit::OK } else { exit::CHECK_FAILED });
            }
            out::note(format!("Installing llama.cpp {} ({}), download size {}", want.version, want.backend.label(), gb(total)));
            let t = Instant::now();
            let b = a.install(&want, &progress())?;
            if out::json() {
                out::print_json(json!({
                    "engine": "llama_cpp", "installed": true, "folder": want.dir_name(), "version": want.version, "backend": want.backend,
                    "server_exe": b.server_exe, "download_bytes": total, "seconds": t.elapsed().as_secs_f64(),
                }))?;
            } else {
                println!("installed {} in {:.1}s: {}", want.dir_name(), t.elapsed().as_secs_f64(), b.server_exe.display());
            }
            Ok(exit::OK)
        }
        EngineCommand::CheckUpdates(a) => crate::engine_update::check_updates(a),
        EngineCommand::Update(a) => crate::engine_update::update(a),
        EngineCommand::Rollback(a) => crate::engine_update::rollback(a),
        EngineCommand::Prepare { lib, gguf, engine, plan_only, cancel_after, build, max_write_bytes, ple_gguf } => prepare_cmd(lib, gguf, engine, plan_only, cancel_after, build, max_write_bytes, ple_gguf),
        EngineCommand::GetPack { lib, engine, dry_run, patch, base } => get_pack_cmd(lib, engine, dry_run, patch, base),
    }
}

fn mb(n: u64) -> String {
    if n >= 1_000_000_000 {
        gb(n)
    } else {
        format!("{:.1} MB", n as f64 / 1e6)
    }
}

/// `plinth engine install --engine strata|polystrata|basalt`
fn install_qwen4(lib: LibraryArgs, id: EngineId, dry_run: bool, only: Option<String>) -> Res<u8> {
    use plinth_engines::install::{self, Component};
    if id == EngineId::Kvmem {
        return Err(out::usage("KVMem v0.20.poly2 is not downloaded by Plinth. Unpack the reviewed kvmem/kvmem Windows x64 package and run `plinth engine import --engine kvmem --scan <folder>`."));
    }
    let library = lib.library()?;
    let mirrors = engine_mirrors();
    let hw = HardwareFacts::probe_basic();
    let needs_engine = only.as_deref().is_none_or(|n| n == "engine");
    let plan = if needs_engine { install::plan_install_for(&library, id, &hw)? } else { install::plan_install(&library, id)? };
    if needs_engine && !plan.items.iter().any(|i| i.name == "engine") {
        let support = lib.adapter_for(id)?.dynamic().probe_support(&hw);
        return Err(format!("No compatible {} package for {}. {}", plinth_engines::platform::HostPlatform::host().word(), id.label(), support.reasons.join(" ")).into());
    }
    let items: Vec<_> = match only.as_deref() {
        None | Some("engine") => plan.items.iter().collect(),
        Some(n) => {
            let hit: Vec<_> = plan.items.iter().filter(|i| i.name == n).collect();
            if hit.is_empty() {
                let names: Vec<&str> = plan.items.iter().map(|i| i.name.as_str()).collect();
                return Err(out::usage(format!("{} has no part named {n:?}; the parts are: {}", id.label(), names.join(", "))));
            }
            hit
        }
    };
    if dry_run {
        let as_json = out::json();
        if !as_json {
            println!("{} install plan for the library {} (nothing is downloaded):", id.label(), library.root().display());
        }
        let mut bad = 0;
        let mut total = 0u64;
        let mut rows = Vec::new();
        for item in &items {
            if !as_json {
                println!("  {}: {}  [{}]", item.name, item.label, if item.present { "already installed" } else { "to download" });
            }
            let mut asset_rows = Vec::new();
            for a in &item.assets {
                if !item.present {
                    total += a.size;
                }
                if !as_json {
                    println!("    {}  pinned {} ({} bytes)", a.name, mb(a.size), a.size);
                }
                let c = plinth_engines::assets::check_assets(std::slice::from_ref(a), &mirrors)?;
                let mut sources = Vec::new();
                for u in &c[0].urls {
                    let official = u.url == a.url;
                    let (status, size, ranges) = match &u.head {
                        Some(h) => (h.status, h.size, h.ranges),
                        None => (0, None, false),
                    };
                    let verdict = if u.size_ok {
                        "OK, equals the pin".to_string()
                    } else if u.size_unknown {
                        "reachable; the server states no size (generated archive), the pin is checked after the download".to_string()
                    } else {
                        format!("NOT OK ({})", u.error.clone().unwrap_or_else(|| "size differs from the pin".into()))
                    };
                    if as_json {
                        sources.push(json!({
                            "kind": if official { "official" } else { "mirror" }, "source": u.source, "url": u.url, "http_status": status, "size": size,
                            "ranges": ranges, "size_ok": u.size_ok, "size_unknown": u.size_unknown, "error": u.error, "verdict": verdict,
                        }));
                    } else {
                        println!(
                            "      {} {}  HTTP {}  size {}  ranges {}  {}",
                            if official { "official" } else { "mirror  " },
                            u.source,
                            status,
                            size.map_or("?".into(), |s| s.to_string()),
                            if ranges { "yes" } else { "no" },
                            verdict
                        );
                    }
                }
                let reachable = c[0].reachable();
                if !reachable {
                    bad += 1;
                    if !as_json {
                        if let Some(p) = c[0].problem() {
                            println!("      -> {p}");
                        }
                    }
                }
                asset_rows.push(json!({ "name": a.name, "bytes": a.size, "reachable": reachable, "sources": sources }));
            }
            rows.push(json!({ "name": item.name, "label": item.label, "present": item.present, "assets": asset_rows }));
        }
        let guards = out::guards(library.root(), total, DOWNLOAD_RESERVE)?;
        let guards_ok = guards["ok"].as_bool().unwrap_or(true);
        let ok = bad == 0 && guards_ok;
        if as_json {
            out::print_json(json!({
                "dry_run": true, "engine": id.as_str(), "library": library.root().display().to_string(), "items": rows,
                "download_bytes": total, "would_write_bytes": total, "note": plan.note, "guards": guards, "ok": ok,
            }))?;
        } else {
            println!("  download total: {}", gb(total));
            println!("{}", out::guards_text(&guards));
            if let Some(n) = &plan.note {
                println!("  note: {n}");
            }
            if !guards_ok {
                println!("  the install would be refused");
            }
        }
        return Ok(if ok { exit::OK } else { exit::CHECK_FAILED });
    }

    if id == plinth_engines::EngineId::Strata && only.is_none() {
        let a = lib.adapter_for(id)?.dynamic();
        let build = plinth_engines::install::download_build(a.as_ref(), &hw)?;
        let updater = crate::engine_update::updater(&lib, &None)?;
        let offer = updater.trusted_strata_pair_offer(build.backend, false)?;
        let p = progress();
        let t = Instant::now();
        let installed = plinth_engines::strata::package_host::install_verified_strata_pair(&updater, &offer, &p)
            .map_err(|e| -> Box<dyn std::error::Error> { Box::new(e) })?;
        if out::json() {
            out::print_json(json!({
                "engine": id.as_str(),
                "installed": ["strata-control", "engine"],
                "folder": installed.build.root,
                "version": installed.build.build.version,
                "backend": installed.build.build.backend,
                "reopened": installed.reopened,
                "warning": installed.warning,
                "seconds": t.elapsed().as_secs_f64(),
            }))?;
        } else {
            println!("installed Strata verified packages in {:.1}s: {}", t.elapsed().as_secs_f64(), installed.build.root.display());
            println!("    control: {} ({})", installed.control.root.display(), offer.control.source.name);
            println!("    engine: {} ({})", installed.engine.root.display(), offer.engine.source.name);
            if let Some(warning) = &installed.warning {
                println!("    pair warning: {warning}");
            }
        }
        return Ok(exit::OK);
    }

    let p = progress();
    let t = Instant::now();
    match (only.as_deref(), id) {
        (Some(n), _) if n != "engine" => {
            let c = Component::parse(n).ok_or_else(|| out::usage(format!("unknown part {n:?}")))?;
            let dir = install::with_ctx(&library, &None, &p, |ctx| install::install_component(ctx, c))?;
            if out::json() {
                out::print_json(json!({ "engine": id.as_str(), "installed": [c.id()], "dir": dir, "seconds": t.elapsed().as_secs_f64() }))?;
            } else {
                println!("installed {} in {:.1}s: {}", c.id(), t.elapsed().as_secs_f64(), dir.display());
            }
        }
        _ if needs_engine => {
            let a = lib.adapter_for(id)?.dynamic();
            let want = a.recommend_build(&hw).ok_or_else(|| format!("No compatible {} package for {}", plinth_engines::platform::HostPlatform::host().word(), id.label()))?;
            let b = match a.installed().into_iter().find(|b| b.build == want) {
                Some(b) => b,
                None => a.install(&want, &p)?,
            };
            if out::json() {
                out::print_json(json!({
                    "engine": id.as_str(), "installed": ["engine"], "folder": b.build.dir_name(), "server_exe": b.server_exe,
                    "backend": b.build.backend, "components": b.components, "seconds": t.elapsed().as_secs_f64(),
                }))?;
            } else {
                println!("installed {} {} in {:.1}s: {}", id.label(), b.build.dir_name(), t.elapsed().as_secs_f64(), b.server_exe.display());
                for (k, v) in &b.components {
                    println!("    {k}: {}", v.display());
                }
            }
        }
        _ => unreachable!(),
    }
    Ok(exit::OK)
}

/// The installed build called `version` (with or without a leading v), or an error naming what is installed.
fn named_build(installed: &[plinth_engines::InstalledBuild], id: EngineId, version: Option<&str>) -> Res<Option<plinth_engines::BuildRef>> {
    let Some(v) = version else { return Ok(None) };
    let want = v.trim().trim_start_matches(['v', 'V']);
    match installed.iter().find(|b| b.build.version.trim_start_matches('v') == want) {
        Some(b) => Ok(Some(b.build.clone())),
        None => Err(format!(
            "no {} build {v} in the library (installed: {})",
            id.label(),
            installed.iter().map(|b| b.build.version.clone()).collect::<Vec<_>>().join(", ")
        )
        .into()),
    }
}

/// Human-only `engine prepare` note when the existing native model open or plan call already returned one of the four
/// structured native cause codes. Reads only the returned error's structured code; adds no probe, manifest read,
/// file-name/message parsing, JSON change or error replacement. The original error is returned unchanged. The preview-only
/// manifest sentence from the dry-run note is deliberately omitted here: the real prepare chain opens the native package
/// and may inspect library records/files before this error, so this note does not promise that the whole chain reads no manifest.
const NATIVE_STRATA_PREPARE_NOTE: &str = "Plinth's preparation check did not pass. This check did not verify the model family or companion relationship; check the model publisher's companion requirements first. The original error is kept below unchanged.";

fn native_strata_prepare_note(json_output: bool, error: &plinth_engines::Error) -> Option<&'static str> {
    if json_output {
        return None;
    }
    use plinth_core::msg::{Code, HasCode};
    let code = error.coded().code;
    matches!(code, Code::StrataPleMissing | Code::StrataTokenizerMissing | Code::StrataShapeUnsupported | Code::StrataSidecarOnly)
        .then_some(NATIVE_STRATA_PREPARE_NOTE)
}

/// `plinth engine prepare <gguf> --engine ...`
fn prepare_cmd(lib: LibraryArgs, gguf: PathBuf, engine: String, plan_only: bool, cancel_after: Option<u64>, build: Option<String>, max_write_bytes: Option<u64>, ple_gguf: Option<PathBuf>) -> Res<u8> {
    let id: EngineId = parse_word(&engine)?;
    if id == EngineId::LlamaCpp {
        return Err(out::usage("llama.cpp reads the GGUF file as it is; there is nothing to prepare"));
    }
    if id == EngineId::Ninfer && !gguf.extension().is_some_and(|e| e.eq_ignore_ascii_case("ninfer")) {
        return Err(out::usage(format!("NInfer runs native .ninfer packs; {} is not one.", gguf.display())));
    }
    let ad = lib.adapter_for(id)?;
    let a = ad.dynamic();
    // a Strata native pack (`.strata`) is prepared like a GGUF: its tokenizer is a conversion that needs approval
    let model = if gguf.extension().is_some_and(|e| e.eq_ignore_ascii_case("strata")) {
        match plinth_engines::strata::native_model(&gguf) {
            Ok(model) => model,
            Err(e) => {
                if let Some(note) = native_strata_prepare_note(out::json(), &e) {
                    out::note(note);
                }
                return Err(e.into());
            }
        }
    } else if gguf.extension().is_some_and(|e| e.eq_ignore_ascii_case("basalt")) {
        if id != EngineId::Basalt {
            return Err(out::usage(format!("{} reads GGUF files; {} is a Basalt pack. Use --engine basalt for it.", id.label(), gguf.display())));
        }
        plinth_engines::basalt::native_pack::model_files(&gguf)?
    } else if gguf.extension().is_some_and(|e| e.eq_ignore_ascii_case("ninfer")) {
        if id != EngineId::Ninfer {
            return Err(out::usage(format!("{} reads GGUF files; {} is a NInfer pack. Use --engine ninfer for it.", id.label(), gguf.display())));
        }
        plinth_engines::ninfer::model_files(&gguf)?
    } else if id == EngineId::Strata {
        // Only Strata's GGUF route may pair a differently named pure PLE table with a missing last split piece; the
        // opener itself verifies the split and PLE headers and otherwise keeps the original shard_missing refusal.
        plinth_engines::qwen4::open_gguf_with_ple(&gguf, ple_gguf.as_deref())?
    } else {
        ModelFiles::from_gguf(&gguf)?
    };
    if a.installed().is_empty() {
        let hint = if id == EngineId::Ninfer {
            format!("no {} build in the library. Run `plinth engine import --engine {} --scan <folder>` first; NInfer is not downloaded.", id.label(), id.as_str())
        } else if id == EngineId::Kvmem {
            format!("no {} build in the library. Run `plinth engine import --engine {} --scan <folder>` first; KVMem is not downloaded.", id.label(), id.as_str())
        } else {
            format!(
                "no {} build in the library. Run `plinth engine install --engine {}` (or `plinth engine import --engine {} --scan <folder>`) first.",
                id.label(),
                id.as_str(),
                id.as_str()
            )
        };
        return Err(missing_error(plinth_core::msg::Coded::new(plinth_core::msg::Code::NoBuild).with("engine", id.as_str()), hint));
    }
    let opts = LaunchOptions { build: named_build(&a.installed(), id, build.as_deref())?, ple_gguf, ..Default::default() };
    let mut plan = match a.plan_for_hardware(&model, &opts, &HardwareFacts::probe_basic()) {
        Ok(plan) => plan,
        Err(e) => {
            if let Some(note) = native_strata_prepare_note(out::json(), &e) {
                out::note(note);
            }
            return Err(e.into());
        }
    };
    // A GGUF on Basalt is converted first and runs slower than a native pack: said here, in the plan card of the UI too, as a
    // coded warning (also when the converted pack is already there and reused). It never blocks anything.
    let notices: Vec<Coded> = if id == EngineId::Basalt { plinth_engines::basalt::notice::gguf_notices(&model) } else { Vec::new() };
    for n in &notices {
        out::note(format!("warning: {n}"));
    }
    let p = cancellable_progress(cancel_after);
    if !plan_only {
        // Model files whose content nobody has hashed yet are read once now (with progress that names the file and its size), and
        // the plan below is the one made for them. `prepare` holds the files to this identity and refuses a plan that is only a preview.
        plan = match a.resolve_inputs(plan, &p) {
            Ok(r) => r,
            Err(plinth_engines::Error::Cancelled) => {
                if out::json() {
                    out::print_json(json!({ "dry_run": false, "prepared": false, "cancelled": true, "reading_model_files": true }))?;
                } else {
                    println!("Cancelled while reading the model files. Nothing was converted.");
                }
                return Ok(exit::CANCELLED);
            }
            Err(e) => return Err(e.into()),
        };
    }
    // the write cap of the run: what the plan prints (an estimate unless the files are the verified set, and what an earlier,
    // interrupted run left counts) plus the small allowance for the folder's own files, or the amount given
    let write_cap = plan.derived.as_ref().filter(|d| d.state == "missing").map(|d| max_write_bytes.unwrap_or(d.needs_bytes.saturating_add(d.written_bytes).saturating_add(plinth_engines::convert::CAP_SLACK)));
    plan.write_cap = write_cap;
    let as_json = out::json();
    // the guards of the conversion: the free space (plus the margin it keeps) and the disk budget
    let guards = match &plan.derived {
        Some(d) if d.needs_bytes > 0 => Some(out::guards(lib.library()?.root(), d.needs_bytes, plinth_engines::convert::SPACE_MARGIN)?),
        _ => None,
    };
    let guards_ok = guards.as_ref().is_none_or(|g| g["ok"].as_bool().unwrap_or(true));
    // The native Basalt pack is a model of its own, offered next to this GGUF plan, never used in its place. Its digests are on record
    // after resolve_inputs; a --plan-only preview may not have read them, so the offer says it is not proven, not that it is the same.
    let native_offer = if id == EngineId::Basalt && model.shards.first().and_then(|p| p.extension()).is_some_and(|e| e.eq_ignore_ascii_case("gguf")) {
        let same = plinth_engines::basalt::native_pack::selected_is_sc117(&lib.library()?, &model);
        Some(json!({
            "model_name": plinth_engines::basalt::native_pack::MODEL_NAME,
            "same_model": same,
            "different": !same,
            "get": "plinth engine get-pack basalt",
        }))
    } else {
        None
    };
    let plan_json = json!({
        "model": { "name": model.name, "parts": model.shards.len(), "bytes": model.total_bytes },
        "steps": plan.steps,
        "inputs": plan.input_identity,
        "derived": plan.derived.as_ref().map(|d| json!({
            "dir": d.dir, "fingerprint": d.fingerprint, "state": d.state.to_string(), "needs_bytes": d.needs_bytes,
            "needs_exact": d.write_exact, "already_written_bytes": d.written_bytes, "write_cap_bytes": write_cap,
            "margin_bytes": plinth_engines::convert::SPACE_MARGIN, "free_bytes": d.free_bytes,
        })),
        "warnings": plan.warnings,
        "notices": notices,
        "native_pack_offer": &native_offer,
        "guards": guards,
    });
    if !as_json {
        println!("Model {}: {} part(s), {}", model.name, model.shards.len(), gb(model.total_bytes));
        for s in &plan.steps {
            println!("  - {s}");
        }
        match &plan.derived {
            Some(d) => {
                println!("Derived files: {}", d.dir.display());
                println!("  fingerprint:   {}", d.fingerprint);
                println!("  state:         {}", d.state);
                println!("  space needed:  {}{}  (plus {} left free); free on the library drive: {}", gb(d.needs_bytes), if d.write_exact { "" } else { " (estimate, an upper bound from the model's own tensors)" }, gb(plinth_engines::convert::SPACE_MARGIN), d.free_bytes.map_or("?".into(), gb));
                if let Some(cap) = write_cap {
                    println!("  write cap:     {} (the run stops cleanly past it; --max-write-bytes changes it)", gb(cap));
                }
            }
            None => println!("Derived files: nothing to convert (already in the library, or the engine reads the model as it is)."),
        }
        for w in &plan.warnings {
            println!("  ! {w}");
        }
        for n in &notices {
            println!("  ! {n}");
        }
        if let Some(n) = &native_offer {
            if n["same_model"] == json!(true) {
                println!("  The same weights are also offered as their own model, {} (Basalt native format); get it with {}", n["model_name"].as_str().unwrap_or(""), n["get"].as_str().unwrap_or("plinth engine get-pack basalt"));
            } else {
                println!("  {} is also offered, as a different model (SC117 abliterated weights), not a faster copy of this file; get it with {}", n["model_name"].as_str().unwrap_or(""), n["get"].as_str().unwrap_or("plinth engine get-pack basalt"));
            }
        }
    }
    if plan_only {
        if as_json {
            let mut v = plan_json;
            v["dry_run"] = json!(true);
            v["ok"] = json!(guards_ok);
            out::print_json(v)?;
        } else if let Some(g) = &guards {
            println!("{}", out::guards_text(g));
            if !guards_ok {
                println!("  the conversion would be refused");
            }
        }
        return Ok(if guards_ok { exit::OK } else { exit::CHECK_FAILED });
    }
    let t = Instant::now();
    match a.prepare(&plan, &p) {
        Ok(prep) => {
            if as_json {
                out::print_json(json!({
                    "dry_run": false, "prepared": true, "fingerprint": prep.fingerprint, "artifacts": prep.artifacts,
                    "seconds": t.elapsed().as_secs_f64(), "plan": plan_json,
                }))?;
            } else {
                println!("Prepared in {:.1}s. fingerprint {}", t.elapsed().as_secs_f64(), prep.fingerprint);
                for (k, v) in &prep.artifacts {
                    println!("    {k}: {}", v.display());
                }
            }
            Ok(exit::OK)
        }
        Err(plinth_engines::Error::Cancelled) => {
            let partial = plan.derived.as_ref().map(|d| PathBuf::from(format!("{}.partial", d.dir.display()))).filter(|p| p.exists());
            let kept: Vec<String> = partial
                .as_ref()
                .and_then(|p| std::fs::read_dir(p).ok())
                .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
                .unwrap_or_default();
            if as_json {
                out::print_json(json!({
                    "dry_run": false, "prepared": false, "cancelled": true, "seconds": t.elapsed().as_secs_f64(),
                    "kept_folder": partial, "kept_files": kept,
                }))?;
            } else {
                println!("Cancelled after {:.1}s.", t.elapsed().as_secs_f64());
                if plan.derived.is_some() {
                    match &partial {
                        Some(p) => {
                            println!("  kept for a later run (finished steps only): {}", p.display());
                            for f in &kept {
                                println!("    {f}");
                            }
                        }
                        None => println!("  nothing was left behind in the library."),
                    }
                }
            }
            Ok(exit::CANCELLED)
        }
        Err(e) => Err(e.into()),
    }
}

/// `plinth engine get-pack basalt`: the native NVFP4 pack of Qwen4-35B-A3B into `<library>/official/basalt`, from the full
/// download or from the patch applied to the official base pack.
fn get_pack_cmd(lib: LibraryArgs, engine: String, dry_run: bool, patch: Option<PathBuf>, base: Option<PathBuf>) -> Res<u8> {
    let id: EngineId = parse_word(&engine)?;
    if id != EngineId::Basalt {
        return Err(out::usage(format!("{} has no native pack; only basalt does", id.label())));
    }
    let library = lib.library()?;
    let p = cancellable_progress(None);
    // `--dry-run` writes nothing: the plan may still read a base pack Plinth has no digest for, but it records nothing
    let mut plan = native_pack::plan(&library, None, !dry_run, &p)?;
    // a base given on the command line has to be the published one, checked the same way
    if let Some(b) = &base {
        if !b.is_file() {
            return Err(missing_error(
                plinth_core::msg::Coded::new(plinth_core::msg::Code::ModelFilesMissing).with("path", json!(b.display().to_string())).with("repo", json!(native_pack::BASE_REPO)),
                format!("the official base pack {} does not exist", b.display()),
            ));
        }
        let sha = native_pack::digest(&library, b, !dry_run, &p)?;
        if sha != native_pack::BASE_SHA256 {
            let c = plinth_core::msg::Coded::new(plinth_core::msg::Code::CoreHashMismatch)
                .with("path", json!(b.display().to_string()))
                .with("expected", json!(native_pack::BASE_SHA256))
                .with("actual", json!(sha.clone()));
            return Err(Box::new(out::CliError::new(c, format!("{} is not the official base pack: its SHA-256 is {sha}, not {}", b.display(), native_pack::BASE_SHA256)).with_exit(exit::CHECK_FAILED)));
        }
        if !plan.ready {
            plan.route = native_pack::Route::Patch { base: b.clone() };
            plan.base = Some(b.clone());
            plan.download_bytes = native_pack::PATCH_SIZE_BYTES;
            plan.write_bytes = native_pack::SIZE_BYTES;
            plan.peak_bytes = plan.download_bytes.saturating_add(plan.write_bytes);
        }
    }
    if patch.is_some() && !plan.ready && !matches!(plan.route, native_pack::Route::Patch { .. }) {
        return Err(out::usage(format!(
            "a local patch needs the official base pack: pass --base <file>, or put {} into {}",
            native_pack::BASE_FILE,
            native_pack::official_dir(&library).display()
        )));
    }
    if patch.is_some() {
        // a local patch is not downloaded: the output is the only new file, so that is what the budget and the peak are
        plan.download_bytes = 0;
        plan.peak_bytes = plan.write_bytes;
    }
    // what the drive must hold while it runs: the download plus the output (the full route is only the download)
    let guards = out::guards(library.root(), plan.peak_bytes, plinth_engines::convert::SPACE_MARGIN)?;
    let guards_ok = guards["ok"].as_bool().unwrap_or(true);
    let as_json = out::json();
    if dry_run {
        if as_json {
            out::print_json(json!({ "dry_run": true, "writes_nothing": true, "engine": id.as_str(), "plan": plan.json(), "guards": guards, "ok": guards_ok }))?;
        } else {
            pack_plan_text(&plan);
            println!("{}", out::guards_text(&guards));
            if !guards_ok {
                println!("  the pack would be refused");
            }
        }
        return Ok(if guards_ok { exit::OK } else { exit::CHECK_FAILED });
    }
    if !guards_ok {
        if as_json {
            out::print_json(json!({ "dry_run": false, "engine": id.as_str(), "plan": plan.json(), "guards": guards, "ok": false }))?;
        } else {
            pack_plan_text(&plan);
            println!("{}", out::guards_text(&guards));
            println!("  refused: there is not enough room for it");
        }
        return Ok(exit::CHECK_FAILED);
    }
    if plan.ready {
        if as_json {
            out::print_json(json!({ "engine": id.as_str(), "ready": true, "path": plan.target.display().to_string(), "plan": plan.json(), "guards": guards }))?;
        } else {
            println!("The native Basalt pack is already in the library: {}", plan.target.display());
        }
        return Ok(exit::OK);
    }
    if !as_json {
        pack_plan_text(&plan);
    }
    let budget = plinth_runtime::budget::Budget::from_env(library.root())?;
    // the pack's download is charged through the same ledger as the patch the applier may write
    let dl = RuntimeDownloader::new(library.root())?.with_budget(budget.clone());
    let limits = native_pack::Limits::capped(plan.write_bytes).with_budget(budget);
    let started = Instant::now();
    match native_pack::get(&library, &plan, &dl, patch.as_deref(), &limits, &p) {
        Ok(r) => {
            if as_json {
                out::print_json(json!({
                    "engine": id.as_str(), "ready": true, "pack": r.json(), "plan": plan.json(),
                    "seconds": started.elapsed().as_secs_f64(), "guards": guards,
                }))?;
            } else {
                println!();
                println!("The native Basalt pack is in place: {}", r.path.display());
                println!("  {} · {} · {:.1}s", r.route, gb(r.written_bytes.max(r.downloaded_bytes)), r.seconds);
                println!("  SHA-256 {} (checked)", native_pack::SHA256);
            }
            Ok(exit::OK)
        }
        Err(plinth_engines::Error::Cancelled) => {
            if as_json {
                out::print_json(json!({ "engine": id.as_str(), "cancelled": true, "writes_nothing": false, "path": plan.target.display().to_string() }))?;
            } else {
                println!("Cancelled. The unfinished output was removed; the library is as it was.");
            }
            Ok(exit::CANCELLED)
        }
        Err(e) => Err(e.into()),
    }
}

fn pack_plan_text(plan: &native_pack::PackPlan) {
    println!("Native Basalt pack of Qwen4-35B-A3B");
    println!("  {}", native_pack::SPEED);
    println!("  {}", native_pack::REQUIRES);
    println!("  repository: {}@{} / {}", plan.spec.repo, plan.spec.revision, plan.spec.file);
    println!("  size: {}  SHA-256: {}", gb(plan.spec.size), plan.spec.sha256);
    println!("  target: {}", plan.target.display());
    match &plan.route {
        native_pack::Route::Patch { base } => {
            if plan.download_bytes == 0 {
                println!("  route: patch from the local file (not downloaded), applied to {}", base.display());
            } else {
                println!("  route: patch, {} downloaded and applied to {}", gb(plan.patch.size_bytes), base.display());
            }
            println!("  the result is bit-identical to the full pack");
        }
        native_pack::Route::Full => println!("  route: full download, {}", gb(plan.spec.size)),
    }
    println!("  writes: {} (output); patch: {} chunks, SHA-256 {}", gb(plan.write_bytes), plan.patch.chunks, plan.patch.sha256);
    if plan.ready {
        println!("  already in the library");
    }
}

fn level_word(l: SupportLevel) -> &'static str {
    match l {
        SupportLevel::Recommended => "recommended",
        SupportLevel::Works => "works",
        SupportLevel::Limited => "limited",
        SupportLevel::Unsupported => "unsupported",
    }
}

/// The recommendation order as JSON: one entry per engine that can run this model here, best first, llama.cpp last. `needs_preparation`
/// says, for callers that planned each entry, whether that engine would have to convert files before it could start.
pub(crate) fn order_json(order: &[EngineChoice], needs_preparation: Option<&dyn Fn(EngineId) -> bool>) -> Value {
    Value::Array(
        order
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let mut v = json!({
                    "engine": c.engine.as_str(), "name": c.engine.label(), "tier": c.tier, "reason": c.reason,
                    "level": level_word(c.level), "fallback": c.fallback(), "recommended": i == 0,
                    "warnings": c.support.warnings,
                });
                if let Some(f) = needs_preparation {
                    v["needs_preparation"] = json!(f(c.engine));
                }
                v
            })
            .collect(),
    )
}

/// The order in one line for a person: `Basalt (RTX 50: ...), PolyStrata (...), llama.cpp (fallback)`.
/// The reason of an entry without the full stop the catalog sentence ends with, for the places that put it inside parentheses.
pub(crate) fn reason_inline(c: &EngineChoice) -> String {
    let text = c.reason.english();
    text.strip_suffix('.').unwrap_or(&text).to_string()
}

pub(crate) fn order_line(order: &[EngineChoice], needs: Option<&dyn Fn(EngineId) -> bool>) -> String {
    order
        .iter()
        .map(|c| {
            let mut s = format!("{} ({}", c.engine.label(), reason_inline(c));
            if c.fallback() {
                s.push_str("; the fallback");
            }
            if needs.is_some_and(|f| f(c.engine)) {
                s.push_str("; needs preparation first");
            }
            s.push(')');
            s
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What a failed start says next: the following engine of the order, named with its reason - offered, never started (the switch is the
/// person's, in the desktop's one button or with `--engine` here). llama.cpp is the last offer.
fn next_engine_note(order: &[EngineChoice], failed: EngineId) -> String {
    match recommend::next_after(order, failed) {
        Some(n) => format!(
            "The start with {} failed. {} Try {} instead: plinth run <model> --engine {}",
            failed.label(),
            n.reason.english(),
            n.engine.label(),
            n.engine.as_str()
        ),
        None => format!("The start with {} failed, and it is the last engine in the order for this model.", failed.label()),
    }
}

/// What the stamp of the derived files of a Qwen4 engine says, one line, for `engine list`.
fn derived_line(ad: &Adapter) -> Option<String> {
    use plinth_engines::derived::status_text as txt;
    match ad {
        Adapter::Strata(a) => a.installed().first().map(|b| match a.gguf_status(b) {
            Ok((dir, st)) => format!("GGUF-derived files: {} ({})", txt(&st), dir.display()),
            Err(e) => format!("GGUF-derived files: cannot be checked ({e})"),
        }),
        Adapter::Poly(a) => a.installed().first().map(|b| match a.tokenizer_status(b) {
            Ok((dir, st)) => format!("tokenizer folder: {} ({})", txt(&st), dir.display()),
            Err(e) => format!("tokenizer folder: cannot be checked ({e})"),
        }),
        Adapter::Basalt(a) => a.installed().first().map(|b| match a.pack_status(b) {
            Ok((dir, st)) => format!(".basalt pack: {} ({})", txt(&st), dir.display()),
            Err(e) => format!(".basalt pack: cannot be checked ({e})"),
        }),
        Adapter::Llama(_) | Adapter::Ninfer(_) | Adapter::Kvmem(_) => None,
    }
}

fn list(mut lib: LibraryArgs) -> Res<u8> {
    if let Ok(data) = plinth_runtime::settings::data_dir() {
        lib.scan.extend(plinth_runtime::settings::engine_scan_dirs(&data).unwrap_or_default());
    }
    let hw = HardwareFacts::probe_basic();
    let library = lib.library()?;
    let mut engines = Vec::new();
    for id in EngineId::ALL {
        let ad = lib.adapter_for(id)?;
        let a = ad.dynamic();
        // A listing runs nothing: a build is shown by the path it is in and what the receipt or the folder name says about its version. Only a
        // real start or an import runs `llama-server.exe --version` (a build whose version is not on disk says "unknown" until then).
        let installed = a.installed();
        let active = plinth_engines::active::read(&library, id).and_then(|pointer| {
            installed.iter().find(|b| plinth_engines::active::dir_name(b) == pointer.active).map(|b| b.build.clone())
        });
        engines.push((id, a.probe_support(&hw), a.recommend_build(&hw), installed, a.discover_existing_readonly(), a.presets(), derived_line(&ad), active));
    }
    if out::json() {
        let v = json!({
            "hardware": hw,
            "engines": engines.iter().map(|(id, s, r, i, f, p, d, active)| json!({
                "id": id, "support": s, "recommended_build": active.as_ref().or(r.as_ref()), "active_build": active, "install_candidate": r, "installed": i, "found": f, "presets": p, "derived": d,
            })).collect::<Vec<_>>(),
        });
        out::print_json(v)?;
        return Ok(exit::OK);
    }
    println!("This PC");
    for g in &hw.gpus {
        println!(
            "  GPU  {} - {} MiB video memory ({} free), compute capability {}, driver {}",
            g.name,
            g.vram_total_mib,
            g.vram_free_mib.map_or("?".into(), |v| v.to_string()),
            g.compute_capability.map_or("?".into(), |c| format!("{}.{}", c.0, c.1)),
            g.driver_version.as_deref().unwrap_or("?")
        );
    }
    if hw.gpus.is_empty() {
        println!("  GPU  none found");
    }
    println!("  RAM  {} total, {} free\n", gb(hw.ram_total_bytes), hw.ram_free_bytes.map_or("?".into(), gb));
    println!("Engines");
    for (id, support, rec, installed, found, presets, derived, active) in &engines {
        println!("  {}  {}", id.as_str(), level_word(support.level));
        for r in &support.reasons {
            println!("    - {r}");
        }
        if let Some(b) = active {
            println!("    active: {}", b.dir_name());
        }
        if let Some(r) = rec {
            println!("    would install: {} {} ({})", id.label(), r.version, r.backend.label());
        }
        println!("    installed in the library:");
        if installed.is_empty() {
            println!("      none");
        }
        for b in installed {
            println!("      {}  {:?}  {}", b.build.dir_name(), b.mode, b.server_exe.display());
        }
        if let Some(d) = derived {
            println!("    {d}");
        }
        println!("    existing builds found (read-only scan):");
        if found.is_empty() {
            println!("      none");
        }
        for f in found {
            let version = if f.version == plinth_engines::llama_cpp::builds::UNKNOWN_VERSION {
                format!("{} (a start reads its version from the program itself)", f.version)
            } else {
                f.version.clone()
            };
            println!("      {} {}  {}  [{}]  {}", version, f.backend.label(), gb(f.size_bytes), f.origin, f.root.display());
            if let Some(r) = &f.recognition {
                println!("        recognised: {r}");
            }
            if !f.missing.is_empty() {
                println!("        not yet usable: {}", f.missing.join("; "));
            }
        }
        println!("    presets:");
        for p in presets {
            println!("      {:<12} {}", p.id.as_str(), p.summary);
        }
    }
    Ok(0)
}

/// The sync half of `plinth run`: everything that blocks (probing, discovery, header reads).
struct Prepared {
    adapter: Adapter,
    model: ModelFiles,
    opts: LaunchOptions,
    preset: PresetId,
    hw: HardwareFacts,
    /// A preview (`--dry-run`) reads the hardware without starting a program; this says what it could not read and what a real start
    /// would probe instead. `None` for a real start, which reads everything with [`HardwareFacts::probe_basic`].
    hw_preview: Option<plinth_engines::PreviewProbe>,
    /// Model-scope warnings shown before the start; the engine decides whether it can run the model.
    warnings: Vec<String>,
    /// Coded warnings with their codes, for the JSON output (`warnings` keeps the plain sentences): a GGUF on Basalt is a
    /// compatibility route.
    notices: Vec<Coded>,
    /// A preview (`--dry-run`) of an engine with no build in the library: the build a real start would import. Nothing is imported.
    would_import: Option<plinth_engines::types::FoundBuild>,
    /// Every engine that can run this model on this PC, best first, llama.cpp last ([`plinth_engines::recommend`]).
    order: Vec<EngineChoice>,
    /// `--engine` named the engine, so the order only lists the alternatives: the choice still wins.
    explicit: bool,
    /// The launch's resolved files (the model, its vision projector or the decision that there is none, the draft model) and their
    /// identities; the Host locks and checks them, and refuses a start if they are not the ones this preparation was made from.
    estimates: plinth_engines::host::ResolvedInputs,
}

fn prepare_run(args: &RunArgs) -> Res<Prepared> {
    let explicit: Option<EngineId> = args.engine.as_deref().map(parse_word).transpose()?;
    let preset: PresetId = parse_word(&args.preset)?;
    // A preview starts no program at all, the hardware probe included: it reads the memory from the operating system and the card from
    // the NVIDIA driver's own library (NVML, in this process), and reports in its output which facts were left out and which probe a real
    // start would run for them. A real start keeps the full probe (`nvidia-smi`), which is the same answer. See `preview_run`.
    let hw_preview = if args.print_only { Some(HardwareFacts::probe_without_processes()) } else { None };
    let hw = hw_preview.as_ref().map_or_else(HardwareFacts::probe_basic, |p| p.facts.clone());
    let is_basalt_pack = args.gguf.extension().is_some_and(|e| e.eq_ignore_ascii_case("basalt"));
    if is_basalt_pack && explicit.is_some_and(|id| id != EngineId::Basalt) {
        let id = explicit.expect("checked above");
        return Err(out::usage(format!("{} reads GGUF files; {} is a Basalt pack. Use --engine basalt for it.", id.label(), args.gguf.display())).into());
    }
    // Two openings: the model's identities are read first and the headers the choice uses after them, so a file replaced in between
    // is refused by the Host instead of being started on the facts of the file it replaced. The launch's other files (the projector,
    // the draft model) are part of the record resolved below, once the options exist.
    let is_native_pack = args.gguf.extension().is_some_and(|e| e.eq_ignore_ascii_case("strata") || e.eq_ignore_ascii_case("basalt"));
    let open_model = |ple: Option<&std::path::Path>| -> plinth_engines::Result<ModelFiles> {
        // An incomplete Strata GGUF split may be paired only when the person explicitly named a PLE file and the
        // engine is Strata; every other engine and path stays on the strict opener.
        if explicit == Some(EngineId::Strata) && !is_native_pack {
            plinth_engines::qwen4::open_gguf_with_ple(&args.gguf, ple)
        } else {
            ModelFiles::open(&args.gguf)
        }
    };
    let first = open_model(args.ple_gguf.as_deref())?;
    let model_files = plinth_engines::host::ResolvedInputs::model_identities(&first)?;
    let model = open_model(args.ple_gguf.as_deref())?;
    // Use the common hardware and model-family ranking unless the user picked an engine. Only Basalt reads a Basalt pack.
    let human_dry_run = is_human_dry_run(args.print_only, out::json());
    let (order, support, strata_cause) = engine_order(&args.lib, &model, &hw, human_dry_run)?;
    let engine = match explicit {
        Some(id) => id,
        None if is_basalt_pack => EngineId::Basalt,
        None => match order.first() {
            Some(first) => first.engine,
            None => {
                if let Some(note) = native_strata_dry_run_note(args.print_only, out::json(), strata_cause) {
                    out::note(note);
                }
                return Err(nothing_can_run(&model, &support).into());
            }
        },
    };
    let ad = args.lib.adapter_for(engine)?;
    // The model's own vision setting (a projector chosen by hand, or images turned off) is part of what `plinth run`
    // starts. It is read here, before the one resolved input set is made, so the preview and the start use the same
    // projector the model list shows; `None` stays automatic (a projector beside the model, else the revision's shared one).
    let lib = ad.library();
    let model_id = library_model_id(&lib, &args.gguf);
    let saved_mmproj = match &model_id {
        Some(id) => Some(modelmeta::vision_choice(&lib, id).map_err(|e| Box::new(out::CliError::new(e.coded(), format!("{} ({})", e.message, e.code))) as Box<dyn std::error::Error>)?),
        None => None,
    };
    // The extra arguments are split and checked for the chosen engine now, before any build is imported or plan made:
    // a preview (`--dry-run`) and a real start refuse the same list in the same words, and neither silently drops one.
    let mut extra_args: Vec<String> = Vec::new();
    for raw in &args.extra_arg {
        extra_args.extend(plinth_engines::split_extra_args(raw).map_err(|e| out::usage(format!("--extra-arg {raw:?}: {e}")))?);
    }
    plinth_engines::check_extra_args_for(engine, plinth_engines::qwen4::is_strata_native(model.first()), &extra_args).map_err(|e| out::usage(e))?;
    let adapter = ad.dynamic();    // Say plainly, before anything is imported or started, what this engine was verified with. A model outside that
    // set is a warning, not a refusal: the engine decides. Only a file the engine cannot be given at all stops here.
    let mut warnings: Vec<String> = Vec::new();
    if engine != EngineId::LlamaCpp {
        let (s, explicit_cause) = explicit_engine_support(
            order.iter().find(|c| c.engine == engine).map(|c| c.support.clone()),
            collect_explicit_strata_cause(engine, args.print_only, out::json()),
            || adapter.probe_model(&model, &hw),
            || adapter.probe_model_with_cause(&model, &hw),
        );
        warnings = s.warnings.clone();
        for w in &warnings {
            out::note(format!("warning: {w}"));
        }
        if s.level == SupportLevel::Unsupported {
            if let Some(note) = native_strata_dry_run_note(args.print_only, out::json(), explicit_cause) {
                out::note(note);
            }
            return Err(cannot_start_message(engine, &s.reasons).into());
        }
    }
    let mut would_import = None;
    // A GGUF on Basalt is converted first and runs slower than a native pack. The user sees it before anything starts, also when the
    // converted pack is already there and reused; it blocks nothing. A Basalt pack Plinth did not publish gets the unverified notice
    // instead: the pack is run as it is, and Basalt decides at load.
    let mut notices: Vec<Coded> = if engine == EngineId::Basalt { plinth_engines::basalt::notice::gguf_notices(&model) } else { Vec::new() };
    if engine == EngineId::Basalt && plinth_engines::basalt::native_pack::is_basalt_pack(&model) {
        let lib = args.lib.library()?;
        if !plinth_engines::basalt::native_pack::is_verified(&lib, &model) {
            let pack = model.first();
            let size = std::fs::metadata(pack).map(|m| m.len()).unwrap_or(model.total_bytes);
            notices.push(plinth_engines::basalt::native_pack::unverified_coded(pack, size, plinth_engines::model_digest::known(&lib, pack).as_deref()));
        }
    }
    for n in &notices {
        out::note(format!("warning: {n}"));
    }
    let installed = adapter.installed();
    let wanted = adapter.recommend_build(&hw);
    let compatible = |backend| {
        plinth_engines::install::compatible_package(engine, &hw, backend)
            || (engine == EngineId::LlamaCpp && hw.primary_gpu().is_none() && backend.is_cuda())
    };
    // A build the person already has is used even when it is not the one the catalog would install: the CUDA 12.4 build on an RTX 50
    // runs through the driver's JIT of its PTX, and the start warns (see `ptx_jit_warning`) instead of refusing. Installing stays strict.
    let usable = |backend| {
        plinth_engines::install::usable_build(engine, &hw, backend)
            || (engine == EngineId::LlamaCpp && hw.primary_gpu().is_none() && backend.is_cuda())
    };
    let needs_build = installed.is_empty()
        || (args.build.is_none() && wanted.is_some() && !installed.iter().any(|b| usable(b.build.backend)));
    // The build this start will use, from the library alone: the named one, else the best one that runs here (the recommended
    // backend first). A warning about a build that only runs through the JIT comes from it, before anything is imported.
    let will_use = match args.build.as_deref() {
        Some(v) => {
            let want = v.trim().trim_start_matches(['v', 'V']);
            installed.iter().find(|b| b.build.version.trim_start_matches('v') == want).cloned()
        }
        None => installed.iter().filter(|b| usable(b.build.backend))
            .max_by_key(|b| (compatible(b.build.backend), wanted.as_ref().is_some_and(|w| w.backend == b.build.backend), b.build.backend.rank()))
            .cloned(),
    };
    let mut jit_warning = |version: &str, backend: Backend| {
        let Some(w) = plinth_engines::llama_cpp::catalog::ptx_jit_warning(version, backend, &hw) else { return };
        out::note(format!("warning: {w}"));
        warnings.push(w.english());
        notices.push(w);
    };
    if let Some(b) = &will_use {
        jit_warning(&b.build.version, b.build.backend);
    }
    if needs_build {
        // A preview runs nothing: the build a start would import is listed by its path and what is on disk (no `--version` probe of an
        // external build). A real start and an import may run it.
        let found = if args.print_only { adapter.discover_existing_readonly() } else { adapter.discover_existing() };
        let best = found.into_iter().filter(|f| wanted.is_none() || usable(f.backend))
            .max_by_key(|f| (compatible(f.backend), wanted.as_ref().is_some_and(|b| b.backend == f.backend), f.backend.rank()));
        match best {
            // a preview writes nothing: it names the build a start would import and imports none
            Some(f) if args.print_only => {
                jit_warning(&f.version, f.backend);
                would_import = Some(f);
            }
            Some(f) => {
                jit_warning(&f.version, f.backend);
                out::note(format!("No build in the library yet; importing {} {} from {} (hardlink, nothing is copied).", f.version, f.backend.label(), f.root.display()));
                adapter.import(&f, &progress())?;
            }
            None if engine == EngineId::Ninfer => return Err(format!("no {} build available: run `plinth engine import --engine ninfer --scan <folder>` first; NInfer is not downloaded", engine.label()).into()),
            None if engine == EngineId::Kvmem => return Err(format!("no {} build available: run `plinth engine import --engine kvmem --scan <folder>` first; KVMem is not downloaded", engine.label()).into()),
            None => return Err(format!("no {0} build available: run `plinth engine install --engine {1}` or `plinth engine import --engine {1} --scan <folder>` first", engine.label(), engine.as_str()).into()),
        }
    }
    // The engine tuning: an empty value is Plinth's default, exactly as in the settings screen and the model profile.
    let flash_attn = match args.flash_attn.as_deref() {
        None => None,
        Some("on") => Some(true),
        Some("off") => Some(false),
        Some(other) => return Err(out::usage(format!("--flash-attn must be on or off; it is {other:?}")).into()),
    };
    let tuning = plinth_engines::Tuning {
        cache_type: args.cache_type.as_deref().map(parse_word).transpose()?,
        flash_attn,
        batch: args.batch_size,
        threads: args.threads,
        drafting: args.drafting.as_deref().map(parse_word).transpose()?,
        conversation_cache_mib: args.conversation_cache_mib.as_deref().map(parse_word).transpose()?,
        // `--devices auto` is the default, so it is written as no choice at all (the same field a saved profile keeps empty)
        devices: args.devices.as_deref().map(str::parse).transpose().map_err(|e: String| out::usage(format!("--devices: {e}")))?,
        ..Default::default()
    };
    let opts = LaunchOptions {
        alias: args.alias.clone(),
        context: args.context,
        gpu_layers: args.gpu_layers,
        n_cpu_moe: args.n_cpu_moe,
        ple_gguf: args.ple_gguf.clone(),
        tuning,
        extra_args,
        // a preview of an engine that is not installed names the build a start would import; nothing is imported, so no build is named
        build: if would_import.is_some() { None } else { named_build(&adapter.installed(), engine, args.build.as_deref())? },
        // the model's saved choice; `Some(None)` is automatic, exactly as the list resolved it
        mmproj: saved_mmproj.unwrap_or(None),
        ..Default::default()
    };
    // One resolved set for the estimate, the plan and the launch: the Host locks these files and checks their identities, and the plan
    // uses the projector and draft model it names - nothing pairs a projector again after this point.
    let estimates = plinth_engines::host::ResolvedInputs::resolve_with(&model, &opts, adapter.side_inputs(), model_files)?;
    Ok(Prepared { adapter: ad, model, opts, preset, hw, hw_preview, warnings, would_import, notices, order, explicit: explicit.is_some(), estimates })
}

/// The engines that can run this model on this PC, best first (see [`plinth_engines::recommend`]), and each engine's own
/// answer about it — the second list names the refusals when nothing fits.
fn is_human_dry_run(print_only: bool, json_output: bool) -> bool {
    print_only && !json_output
}

fn collect_explicit_strata_cause(engine: EngineId, print_only: bool, json_output: bool) -> bool {
    engine == EngineId::Strata && is_human_dry_run(print_only, json_output)
}

/// The original order probe uses `probe_model` for every non-display path. Only the human dry-run display path asks
/// for the optional native cause, through the same single-probe implementation; probe order, adapter object and
/// hardware/user inputs are unchanged.
fn probe_for_order(
    collect_cause: bool,
    probe: impl FnOnce() -> Support,
    probe_with_cause: impl FnOnce() -> (Support, Option<plinth_core::msg::Code>),
) -> (Support, Option<plinth_core::msg::Code>) {
    if collect_cause {
        probe_with_cause()
    } else {
        (probe(), None)
    }
}

/// Explicit engines keep the original lookup: when the engine is in the order its cloned Support is used without a
/// second probe; otherwise the later fresh-adapter `probe_model` fallback is kept for every real/JSON/non-Strata path.
/// Only the human dry-run Strata display path uses the equivalent single-probe `probe_model_with_cause` on that same
/// fresh adapter, so the decision always uses the same Support the original code used and machine/real behavior is
/// byte-for-byte unchanged.
fn explicit_engine_support(
    in_order: Option<Support>,
    collect_display_cause: bool,
    probe: impl FnOnce() -> Support,
    probe_with_cause: impl FnOnce() -> (Support, Option<plinth_core::msg::Code>),
) -> (Support, Option<plinth_core::msg::Code>) {
    match in_order {
        Some(support) => (support, None),
        None if collect_display_cause => probe_with_cause(),
        None => (probe(), None),
    }
}

fn engine_order(lib: &LibraryArgs, model: &ModelFiles, hw: &HardwareFacts, collect_cause: bool) -> Res<(Vec<EngineChoice>, Vec<(EngineId, Support)>, Option<plinth_core::msg::Code>)> {
    let mut support = Vec::new();
    let mut strata_cause = None;
    for id in EngineId::ALL {
        let adapter = lib.adapter_for(id)?.dynamic();
        let (s, cause) = probe_for_order(
            collect_cause,
            || adapter.probe_model(model, hw),
            || adapter.probe_model_with_cause(model, hw),
        );
        if id == EngineId::Strata {
            strata_cause = cause;
        }
        support.push((id, s));
    }
    let shape = ModelShape::of(model);
    let of = |id: EngineId| support.iter().find(|(i, _)| *i == id).map(|(_, s)| s.clone()).expect("every engine was asked");
    Ok((recommend::engine_order(hw, &shape, &of), support, strata_cause))
}

/// Exact original wording for an explicit engine that cannot start this model, preserving every reason in order.
fn cannot_start_message(engine: EngineId, reasons: &[String]) -> String {
    format!("{} cannot be started on this PC with this file:\n  - {}", engine.label(), reasons.join("\n  - "))
}

/// Human-only `run --dry-run` note for a Strata native pack whose Plinth preparation check produced a structured
/// native cause code. Uses only the structured cause code from the single probe; never reads text, file names, model
/// families or a manifest. The note states that Plinth's preparation check did not pass rather than attributing a
/// refusal to a running engine, and it does not confirm a model family or Qwen4. The caller prints it only for human
/// dry runs before the unchanged original error; JSON output, the raw error and exit codes stay untouched.
fn native_strata_dry_run_note(print_only: bool, json_output: bool, cause: Option<plinth_core::msg::Code>) -> Option<String> {
    if !print_only || json_output {
        return None;
    }
    let code = cause?;
    if !matches!(code, plinth_core::msg::Code::StrataPleMissing | plinth_core::msg::Code::StrataTokenizerMissing | plinth_core::msg::Code::StrataShapeUnsupported | plinth_core::msg::Code::StrataSidecarOnly) {
        return None;
    }
    Some(
        "Plinth's preparation check did not pass. This check did not verify the model family or companion relationship; check the model publisher's companion requirements first. The original error is kept below unchanged. This preview does not read a pack manifest, so neither the file name nor that error confirms the model family or that any particular companion files are required."
            .to_string(),
    )
}

/// Why the order is empty: what each engine that reads this kind of file answered.
fn nothing_can_run(model: &ModelFiles, support: &[(EngineId, Support)]) -> String {
    let mut s = format!("Nothing on this PC can run {}: no engine accepts this file here.", model.name);
    for (id, sup) in support.iter().filter(|(_, s)| s.level == SupportLevel::Unsupported) {
        for r in &sup.reasons {
            s.push_str(&format!("\n  - {}: {r}", id.label()));
        }
    }
    s
}

/// The id `plinth models list` prints for a model file in the library (`owner/repo/revision/file.gguf`), when it is one.
/// A file an import from another volume left where the user keeps it is not below `models/`: the folder that lists it
/// names its id, the same id the listing gives it.
fn library_model_id(lib: &Library, gguf: &std::path::Path) -> Option<String> {
    let models = std::fs::canonicalize(lib.root().join("models")).ok()?;
    let file = std::fs::canonicalize(gguf).ok()?;
    if let Ok(rel) = file.strip_prefix(&models) {
        return Some(rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
    }
    plinth_engines::manage::model_id_of_file(lib, gguf)
}

fn model_json(m: &ModelFiles, path: &std::path::Path, id: &Option<String>) -> Value {
    json!({
        "name": m.name, "parts": m.shards.len(), "bytes": m.total_bytes, "architecture": m.facts.architecture,
        "moe": m.facts.is_moe(), "path": path.display().to_string(), "id": id,
    })
}

pub fn run_model(args: RunArgs) -> Res<u8> {
    let p = prepare_run(&args)?;
    if !out::json() {
        println!(
            "Model {}: {} part(s), {}, architecture {}{}",
            p.model.name,
            p.model.shards.len(),
            gb(p.model.total_bytes),
            p.model.facts.architecture.as_deref().unwrap_or("unknown"),
            if p.model.facts.is_moe() { " (mixture of experts)" } else { "" }
        );
        // which engine a start uses, and why it is this one (the same order decides the default as the desktop)
        let engine = p.adapter.dynamic().id();
        let reason = p.order.iter().find(|c| c.engine == engine).map(reason_inline).unwrap_or_default();
        let order = if p.order.is_empty() { String::new() } else { format!("\nEngines, best first: {}", order_line(&p.order, None)) };
        println!("Engine {} ({reason}; {}){order}", engine.label(), if p.explicit { "chosen with --engine" } else { "recommended" });
    }
    if args.print_only {
        return preview_run(&args, &p);
    }
    let listen = crate::defaults::listen(args.listen);
    let security = crate::remote::resolve(&args.remote, listen)?;
    crate::remote::print_exemption_warning(security.remote, security.lan_require_key, security.loopback_exempt);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(run_async(args, p, security))
}

/// `plinth run --dry-run` (`--print-only`): what a start would do, and nothing written, converted or run — no program of an engine and
/// no hardware probe either: the memory is read from the operating system and the graphics card from the NVIDIA driver's own library, and
/// the output says which hardware facts were left out and which probe a real start would run for them (`hardware`). It never imports a
/// build and never reads model files to hash them. For a plan with nothing left to make it looks the files up read-only
/// (`prepared_readonly`, which runs no program and creates no folder); a plan with a conversion left, or with files that are not there, is
/// reported as not ready. The command line is decided without the engine's own device probe, and the output says which values a real start
/// probes.
fn preview_run(args: &RunArgs, p: &Prepared) -> Res<u8> {
    let a = p.adapter.dynamic();
    let lib = p.adapter.library();
    let model_id = library_model_id(&lib, &args.gguf);
    let model = model_json(&p.model, &args.gguf, &model_id);
    let engine = a.id();
    let estimate = plinth_engines::write_estimate::preview(&lib, engine, &p.model).map(|e| json!({ "bytes": e.bytes, "exact": e.exact }));
    let mut steps: Vec<String> = Vec::new();
    // the hardware this preview read without starting a program, and what it could not read
    let unknown = p.hw_preview.as_ref().map(|h| h.unknown.clone()).unwrap_or_default();
    // what a real start finds out by running the engine's own program (a device probe), which a preview does not run
    let mut would_probe: Vec<String> = Vec::new();
    let mut body = json!({
        "dry_run": true, "writes_nothing": true, "model": model, "engine": engine.as_str(), "preset": p.preset.as_str(), "warnings": p.warnings, "notices": p.notices,
        "engine_order": order_json(&p.order, None), "engine_explicit": p.explicit,
        "engine_default": p.order.first().map(|c| c.engine.as_str()),
        "hardware": p.hw_preview.as_ref().map(|h| json!({
            "preview": true, "started_a_program": false, "gpu_read": h.gpu_read,
            "nvml_path": h.nvml_path.as_ref().map(|p| p.display().to_string()),
            "gpus": h.facts.gpus, "ram_total_bytes": h.facts.ram_total_bytes, "ram_free_bytes": h.facts.ram_free_bytes,
            "unknown": h.unknown, "probed_by_a_real_start": [plinth_engines::NVIDIA_SMI_QUERY],
        })),
        "ready": false, "import": null, "derived": null, "inputs": null, "estimate": estimate,
        "explain": [], "notes": [], "would_probe": [], "command_line": null, "bat": null, "files": [],
    });
    let mut not_ready: Option<String> = None;
    let mut launch: Option<(String, String, Vec<(String, String)>, Vec<String>, Vec<String>)> = None;
    if let Some(f) = &p.would_import {
        steps.push(format!("No build in the library yet: a start would import {} {} from {} (hardlink, nothing is copied). A preview imports nothing.", f.version, f.backend.label(), f.root.display()));
        body["import"] = json!({ "version": f.version, "backend": f.backend.label(), "root": f.root.display().to_string(), "origin": f.origin, "bytes": f.size_bytes });
        if f.version == plinth_engines::llama_cpp::builds::UNKNOWN_VERSION {
            would_probe.push(format!(
                "a start runs `{} --version` to read the build's version and commit before it imports it; this preview runs nothing and lists the build by its path and the files there",
                f.server_exe.display()
            ));
        }
        not_ready = Some("no build is in the library yet, so nothing can be planned or launched; the sizes above are an estimate from the model file".into());
    } else {
        let plan = a.plan_for_hardware(&p.model, &p.opts, &p.hw)?;
        steps.extend(plan.steps.iter().cloned());
        body["inputs"] = json!(plan.input_identity);
        if let Some(d) = &plan.derived {
            body["derived"] = json!({
                "dir": d.dir, "fingerprint": d.fingerprint, "state": d.state.to_string(), "needs_bytes": d.needs_bytes, "needs_exact": d.write_exact,
                "already_written_bytes": d.written_bytes, "free_bytes": d.free_bytes, "steps": d.conversion_steps,
            });
            // a pack checked under an older rule keeps its body and needs no new bytes, and its checks still have to run: the state and
            // the steps say there is work, never the size
            not_ready = Some(if d.state == "stale" {
                format!("{} no longer matches its inputs, so it will not be used. A preview removes nothing; move it away and run `plinth engine prepare`", d.dir.display())
            } else if d.needs_bytes == 0 {
                format!("{} holds its files, but {} step(s) are still to do (no new bytes); a preview converts and checks nothing. Run `plinth engine prepare`, then start", d.dir.display(), d.conversion_steps.len())
            } else {
                format!("{} files still have to be made (about {}{}); a preview converts nothing. Run `plinth engine prepare` (it asks for a write cap), then start", d.dir.display(), gb(d.needs_bytes), if d.write_exact { "" } else { ", an estimate" })
            });
        } else if plan.input_identity.as_ref().is_some_and(|i| !i.hashed) {
            not_ready = Some("the model files have not been read yet to find out exactly which files they are (done once, by the start or by `plinth engine prepare`); a preview reads and records nothing".into());
        }
        if not_ready.is_none() {
            // nothing is left to make: the files are looked up read-only. `prepared_readonly` runs no program and creates no folder; when
            // a file that the plan counted on is gone, it says so and the preview reports not ready instead of making anything.
            match a.prepared_readonly(&plan) {
                Ok(prepared) => {
                    let preset = a.presets().into_iter().find(|x| x.id == p.preset).ok_or("this engine has no such preset")?;
                    // the command line a start would use, decided from the hardware facts and what a start already wrote down (no
                    // device probe); the explanation is the one of that very plan, so the printed line and its text never disagree
                    let preview = a.launch_spec_preview(&prepared, &preset, &p.hw);
                    would_probe.extend(preview.probes.clone());
                    let explain: Vec<String> = match &p.adapter {
                        Adapter::Llama(l) => l.explain_launch_on(&prepared, &preset, &p.hw, Some(&preview.plan)),
                        _ => Vec::new(),
                    };
                    let spec = preview.spec;
                    let notes = a.launch_notes(&prepared, &p.hw);
                    launch = Some((spec.command_line(), spec.to_bat(), spec.files.iter().map(|f| (f.name.clone(), f.contents.clone())).collect(), explain, notes));
                }
                Err(e) => not_ready = Some(format!("{e}. Nothing was converted, checked or written")),
            }
        }
    }
    body["ready"] = json!(launch.is_some());
    body["steps"] = json!(steps);
    body["not_ready"] = json!(not_ready);
    body["would_probe"] = json!(would_probe);
    if let Some((cmd, bat, files, explain, notes)) = &launch {
        body["command_line"] = json!(cmd);
        body["bat"] = json!(bat);
        body["files"] = json!(files.iter().map(|(n, c)| json!({ "name": n, "contents": c })).collect::<Vec<_>>());
        body["explain"] = json!(explain);
        body["notes"] = json!(notes);
    }
    if out::json() {
        out::print_json(body)?;
        return Ok(exit::OK);
    }
    // The order this engine came from is printed once, by `run_model`, for a preview and a real start alike; the steps follow.
    for s in &steps {
        println!("  - {s}");
    }
    // Say plainly that no program was started for the hardware either, and which facts that left out (and what a real start runs for them).
    if let Some(h) = &p.hw_preview {
        let read = match (h.gpu_read, h.facts.gpus.is_empty()) {
            (true, true) => format!(
                "the memory, and the graphics card (NVIDIA's driver library {} reports none on this PC)",
                h.nvml_path.as_ref().map_or("?".into(), |p| p.display().to_string())
            ),
            (true, false) => format!(
                "the memory and the graphics card, through NVIDIA's driver library in this process ({})",
                h.nvml_path.as_ref().map_or("?".into(), |p| p.display().to_string())
            ),
            (false, _) => "the memory".to_string(),
        };
        println!("  hardware in a preview: read {read}; no program was started");
        for u in &unknown {
            println!("  ! not read here: {u}");
        }
    }
    match &launch {
        Some((cmd, bat, files, explain, notes)) => {
            for s in explain {
                println!("  - {s}");
            }
            for n in notes {
                println!("  ! {n}");
            }
            for w in &would_probe {
                println!("  ? a real start would also find out: {w}");
            }
            println!("\n{cmd}\n\n{bat}");
            for (name, contents) in files {
                println!("--- {name} (written to the run folder) ---\n{contents}");
            }
        }
        None => {
            if let Some(e) = &estimate_text(&body) {
                println!("  write estimate: {e}");
            }
            for w in &would_probe {
                println!("  ? a real start would also find out: {w}");
            }
            println!("Not ready to start: {}.", not_ready.unwrap_or_default());
            println!("Nothing was imported, read, converted or written.");
        }
    }
    Ok(exit::OK)
}

fn estimate_text(body: &Value) -> Option<String> {
    let e = body.get("estimate").filter(|e| e.is_object())?;
    Some(format!("{}{}", gb(e["bytes"].as_u64()?), if e["exact"].as_bool() == Some(true) { "" } else { " (an estimate, an upper bound from the model's own tensors)" }))
}


/// Resolves when the user asks to stop: Ctrl+C, Ctrl+Break, or the console window being closed.
pub(crate) async fn stop_signal() {
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        let (mut brk, mut close) = match (windows::ctrl_break(), windows::ctrl_close()) {
            (Ok(b), Ok(c)) => (b, c),
            _ => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = brk.recv() => {}
            _ = close.recv() => {}
        }
    }
    #[cfg(not(windows))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn run_async(args: RunArgs, p: Prepared, security: gateway::SecurityConfig) -> Res<u8> {
    let lib = p.adapter.library();
    let remote = security.remote;
    let as_json = out::json();
    let listen = crate::defaults::listen(args.listen);
    let cfg = GatewayConfig {
        listen,
        security,
        local_token: crate::instance::hosted_local_token(),
        api_thinking_off: crate::defaults::api_thinking_off(),
        ..Default::default()
    };
    let gw = Gateway::start(cfg).await?;
    // `plinth stop` (POST /plinth/v1/shutdown, this PC only) ends this process like Ctrl+C does
    let shutdown = crate::instance::install_shutdown(&gw);
    let host = Arc::new(EngineHost::new(lib.clone(), gw));
    // the management API (`/plinth/v1/...`) loads and switches models of every engine from the library
    let _manager = plinth_engines::manage::HostManager::attach_library(&host);
    let model_id = library_model_id(&lib, &args.gguf);
    if as_json {
        out::event(
            "starting",
            json!({
                "model": model_json(&p.model, &args.gguf, &model_id), "engine": p.adapter.dynamic().id().as_str(), "preset": p.preset.as_str(),
                "warnings": p.warnings, "notices": p.notices, "ready_timeout_secs": args.ready_timeout, "url": crate::instance::base_url(host.gateway.addr()),
                "engine_order": order_json(&p.order, None), "engine_explicit": p.explicit, "engine_default": p.order.first().map(|c| c.engine.as_str()),
            }),
        );
    } else {
        println!("Starting {} on {} with the \"{}\" preset ... (large models can take a minute)", p.model.name, p.adapter.dynamic().id().label(), p.preset.as_str());
    }
    let t = Instant::now();
    let start = StartOptions { ready_timeout: Duration::from_secs(args.ready_timeout), ..Default::default() };
    let engine = p.adapter.dynamic().id();
    let rep = match host.switch_to_checked(p.adapter.dynamic(), &p.model, &p.opts, p.preset, &p.hw, &start, &progress(), Some(&p.estimates)).await {
        Ok(r) => r,
        Err(e) => {
            shutdown_host(host).await;
            // The next engine of the order is offered, never started: the choice stays the person's. llama.cpp is the last offer.
            if as_json {
                if let Some(next) = recommend::next_after(&p.order, engine) {
                    out::event("start_failed", json!({ "engine": engine.as_str(), "error": e.to_string(), "next": { "engine": next.engine.as_str(), "name": next.engine.label(), "reason": next.reason } }));
                } else {
                    out::event("start_failed", json!({ "engine": engine.as_str(), "error": e.to_string(), "next": Value::Null }));
                }
            }
            out::note(next_engine_note(&p.order, engine));
            return Err(e.into());
        }
    };
    let base = format!("http://{}", host.gateway.addr());
    if as_json {
        crate::instance::wait_listening(host.gateway.addr()).await;
        let url = crate::instance::base_url(host.gateway.addr());
        out::event(
            "ready",
            json!({
                "url": url, "api_base": format!("{url}/v1"), "messages_url": format!("{url}/v1/messages"), "management_url": format!("{url}/plinth/v1"),
                "model": rep.spec.endpoint.alias, "model_id": model_id, "model_path": args.gguf.display().to_string(),
                "engine": p.adapter.dynamic().id().as_str(), "pid": std::process::id(), "engine_pid": rep.status.pid,
                "port": host.gateway.addr().port(), "engine_port": rep.status.port, "run_dir": rep.status.run_dir.display().to_string(),
                "native_messages": rep.native_messages, "command": rep.spec.command_line(), "notes": rep.notes,
                "ready_secs": t.elapsed().as_secs_f64(),
                "remote": if remote { crate::remote::remote_info(host.gateway.addr()) } else { Value::Null },
            }),
        );
    } else {
        println!("Ready in {:.1}s. Run folder: {}", t.elapsed().as_secs_f64(), rep.status.run_dir.display());
        for n in &rep.notes {
            println!("Note: {n}");
        }
        println!("Command: {}", rep.spec.command_line());
        println!("Native /v1/messages: {}", if rep.native_messages { "yes (passed through)" } else { "no (translated by the gateway)" });
        println!("\nOpenAI-compatible API: {base}/v1   Anthropic Messages API: {base}/v1/messages   model name: {}", rep.spec.endpoint.alias);
        if remote {
            println!("Remote access is ON: every request needs the access key (Authorization: Bearer <key> or x-api-key).");
            crate::remote::print_remote_info(host.gateway.addr());
        }
    }

    let (code, reason) = if args.smoke {
        (smoke(&host, &base, &rep.spec.endpoint.alias, &rep.status.run_dir).await, "smoke")
    } else {
        if !as_json {
            println!("Press Ctrl+C to stop.");
        }
        (0, crate::instance::wait_for_stop(&shutdown).await)
    };
    if as_json {
        out::event("stopping", json!({ "reason": reason }));
    }
    let t = Instant::now();
    match host.stop().await {
        Ok(s) if as_json => out::event("stopped", json!({ "id": s.id, "engine_pid": s.pid, "engine_port": s.port, "seconds": t.elapsed().as_secs_f64() })),
        Ok(s) => println!("Stopped {} (pid {}) in {:.1}s; port {} is free.", s.id, s.pid.map_or("?".into(), |p| p.to_string()), t.elapsed().as_secs_f64(), s.port),
        Err(e) if as_json => out::event("stop_error", json!({ "message": e.to_string() })),
        Err(e) => println!("stop: {e}"),
    }
    shutdown_host(host).await;
    Ok(code)
}

/// EngineHost::shutdown consumes the host; the management API only holds a weak reference, so the
/// unwrap works unless a management request is still running (then the Drop of the last Arc ends it).
pub(crate) async fn shutdown_host(host: Arc<EngineHost>) {
    match Arc::try_unwrap(host) {
        Ok(h) => h.shutdown().await,
        Err(h) => {
            let _ = h.stop().await;
        }
    }
}

/// Sends short requests through the gateway on the OpenAI and Anthropic paths.
async fn smoke(host: &EngineHost, base: &str, alias: &str, run_dir: &std::path::Path) -> u8 {
    let c = plinth_engines::download::http_client_builder().no_proxy().timeout(Duration::from_secs(300)).build().unwrap();
    let prompt = "Reply with a short friendly greeting.";
    let mut results: Vec<Value> = Vec::new();
    let mut failed = false;

    struct Case {
        name: &'static str,
        path: &'static str,
        stream: bool,
        mode: MessagesMode,
    }
    let cases = [
        Case { name: "openai non-streaming", path: "/v1/chat/completions", stream: false, mode: MessagesMode::Auto },
        Case { name: "openai streaming", path: "/v1/chat/completions", stream: true, mode: MessagesMode::Auto },
        Case { name: "anthropic non-streaming (engine's own endpoint if present)", path: "/v1/messages", stream: false, mode: MessagesMode::Auto },
        Case { name: "anthropic streaming (engine's own endpoint if present)", path: "/v1/messages", stream: true, mode: MessagesMode::Auto },
        Case { name: "anthropic non-streaming (translated by the gateway)", path: "/v1/messages", stream: false, mode: MessagesMode::Translate },
        Case { name: "anthropic streaming (translated by the gateway)", path: "/v1/messages", stream: true, mode: MessagesMode::Translate },
    ];
    for case in cases {
        host.gateway.set_messages_mode(case.mode);
        let mut body = json!({"model": alias, "max_tokens": 128, "temperature": 0, "messages": [{"role": "user", "content": prompt}]});
        if case.stream {
            body["stream"] = json!(true);
        }
        let t = Instant::now();
        let r = c.post(format!("{base}{}", case.path)).json(&body).send().await;
        let mut entry = json!({"case": case.name, "path": case.path, "stream": case.stream});
        match r {
            Err(e) => {
                entry["error"] = json!(e.to_string());
                failed = true;
            }
            Ok(mut resp) => {
                let status = resp.status().as_u16();
                entry["status"] = json!(status);
                let mut raw = Vec::new();
                let mut first = None;
                loop {
                    match resp.chunk().await {
                        Ok(Some(ch)) => {
                            first.get_or_insert(t.elapsed());
                            raw.extend_from_slice(&ch);
                        }
                        Ok(None) => break,
                        Err(e) => {
                            entry["error"] = json!(e.to_string());
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&raw).into_owned();
                let (answer, events) = extract_text(&text, case.path, case.stream);
                entry["answer"] = json!(answer);
                entry["events"] = json!(events);
                entry["first_byte_ms"] = json!(first.map(|d| d.as_millis() as u64));
                entry["total_ms"] = json!(t.elapsed().as_millis() as u64);
                if status != 200 || answer.trim().is_empty() {
                    entry["raw_head"] = json!(text.chars().take(600).collect::<String>());
                    failed = true;
                }
            }
        }
        let case_ok = entry.get("error").is_none() && entry["status"] == 200 && !entry["answer"].as_str().unwrap_or("").trim().is_empty();
        if out::json() {
            let mut e = entry.clone();
            e["ok"] = json!(case_ok);
            out::event("smoke_case", e);
        } else {
            println!(
                "[{}] {:<60} status {} first byte {} ms, total {} ms, {} event(s): {:?}",
                if case_ok { "ok" } else { "FAIL" },
                case.name,
                entry["status"],
                entry["first_byte_ms"],
                entry["total_ms"],
                entry["events"],
                entry["answer"].as_str().unwrap_or("").chars().take(120).collect::<String>(),
            );
        }
        results.push(entry);
    }
    host.gateway.set_messages_mode(MessagesMode::Auto);
    let report: BTreeMap<&str, Value> = [("alias", json!(alias)), ("prompt", json!(prompt)), ("results", json!(results)), ("passed", json!(!failed))].into();
    let _ = std::fs::write(run_dir.join("smoke.json"), serde_json::to_vec_pretty(&report).unwrap());
    if out::json() {
        out::event("smoke_done", json!({ "passed": !failed, "cases": results.len(), "report": run_dir.join("smoke.json").display().to_string() }));
    }
    u8::from(failed)
}

/// Pulls the generated text out of a response body: JSON, OpenAI SSE or Anthropic SSE.
fn extract_text(body: &str, path: &str, stream: bool) -> (String, usize) {
    if !stream {
        let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let t = if path == "/v1/messages" {
            v["content"].as_array().map(|a| a.iter().filter_map(|b| b["text"].as_str()).collect::<String>())
        } else {
            v["choices"][0]["message"]["content"].as_str().map(String::from)
        };
        // A thinking model (Qwen3 and others) may spend the whole token budget on its reasoning: that is still a reply.
        let t = t.filter(|s| !s.trim().is_empty()).or_else(|| {
            if path == "/v1/messages" {
                v["content"].as_array().map(|a| a.iter().filter_map(|b| b["thinking"].as_str()).collect::<String>())
            } else {
                v["choices"][0]["message"]["reasoning_content"].as_str().map(String::from)
            }
        });
        return (t.unwrap_or_default(), 1);
    }
    let mut text = String::new();
    let mut thinking = String::new();
    let mut n = 0;
    for line in body.lines() {
        let Some(d) = line.strip_prefix("data:") else { continue };
        let d = d.trim();
        if d == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(d) else { continue };
        n += 1;
        if let Some(t) = v["choices"][0]["delta"]["content"].as_str() {
            text.push_str(t);
        }
        if let Some(t) = v["delta"]["text"].as_str() {
            text.push_str(t);
        }
        if let Some(t) = v["choices"][0]["delta"]["reasoning_content"].as_str().or_else(|| v["delta"]["thinking"].as_str()) {
            thinking.push_str(t);
        }
    }
    if text.trim().is_empty() {
        text = thinking;
    }
    (text, n)
}

pub fn run_gateway(args: GatewayArgs) -> Res<u8> {
    let listen = crate::defaults::listen(args.listen);
    let security = crate::remote::resolve(&args.remote, listen)?;
    crate::remote::print_exemption_warning(security.remote, security.lan_require_key, security.loopback_exempt);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(async move {
        let cfg = GatewayConfig {
            listen,
            access_log: args.access_log.clone(),
            messages_mode: if args.translate_messages { MessagesMode::Translate } else { MessagesMode::Auto },
            security,
            local_token: crate::instance::hosted_local_token(),
            api_thinking_off: crate::defaults::api_thinking_off(),
            ..GatewayConfig::default()
        };
        let remote = cfg.security.remote;
        let gw = Gateway::start(cfg).await?;
        // `plinth stop` (POST /plinth/v1/shutdown, this PC only) ends this process like Ctrl+C does
        let shutdown = crate::instance::install_shutdown(&gw);
        // live samples and the request history (<library>/metrics); without a library, in memory only
        let mcfg = match &args.library {
            Some(l) => plinth_engines::metrics::MetricsConfig::for_library(&Library::new(l)),
            None => plinth_engines::metrics::MetricsConfig::default(),
        };
        let metrics = plinth_engines::metrics::MetricsService::start(mcfg)?;
        gw.set_metrics(Some(metrics.clone()));
        let mut native_messages = None;
        if let Some(port) = args.backend_port {
            let native = gateway::probe_native_messages(port).await;
            gw.set_backend(Some(ActiveBackend { port, alias: args.alias.clone(), native_messages: native, engine: None }));
            native_messages = Some(native);
            if !out::json() {
                println!("Forwarding to the engine on 127.0.0.1:{port} (native /v1/messages: {native}).");
            }
        } else if !out::json() {
            println!("No engine attached: requests get a plain \"no model is running\" answer. Use `plinth run` to start one.");
        }
        if out::json() {
            crate::instance::wait_listening(gw.addr()).await;
            let url = crate::instance::base_url(gw.addr());
            out::event(
                "ready",
                json!({
                    "url": url, "api_base": format!("{url}/v1"), "messages_url": format!("{url}/v1/messages"), "management_url": format!("{url}/plinth/v1"),
                    "model": args.backend_port.map(|_| args.alias.clone()), "engine": Value::Null, "pid": std::process::id(), "engine_pid": Value::Null,
                    "port": gw.addr().port(), "engine_port": args.backend_port, "native_messages": native_messages,
                    "remote": if remote { crate::remote::remote_info(gw.addr()) } else { Value::Null },
                }),
            );
        } else {
            println!("Gateway listening on http://{}  (Ctrl+C to stop)", gw.addr());
            if remote {
                println!("Remote access is ON: every request needs the access key (Authorization: Bearer <key> or x-api-key). The management API is reachable from this PC only unless --management-remote is given.");
                crate::remote::print_remote_info(gw.addr());
            }
        }
        let reason = crate::instance::wait_for_stop(&shutdown).await;
        if out::json() {
            out::event("stopping", json!({ "reason": reason }));
        }
        gw.shutdown().await;
        metrics.shutdown();
        if out::json() {
            out::event("stopped", json!({}));
        }
        Ok(exit::OK)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_core::msg::Code;
    use plinth_engines::recommend::Tier;
    use plinth_engines::Support;

    fn choice(engine: EngineId, tier: Tier, code: Code) -> EngineChoice {
        let support = Support { level: SupportLevel::Works, reasons: Vec::new(), warnings: Vec::new() };
        EngineChoice { engine, tier, reason: Coded::new(code), level: SupportLevel::Works, support }
    }

    fn rtx50_order() -> Vec<EngineChoice> {
        vec![
            choice(EngineId::Polystrata, Tier::Blackwell, Code::EngineChoicePolystrata),
            choice(EngineId::Strata, Tier::Blackwell, Code::EngineChoiceStrata),
            choice(EngineId::Basalt, Tier::Blackwell, Code::EngineChoiceBasaltConverted),
            choice(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
        ]
    }

    #[test]
    fn only_typed_per_item_import_refusals_are_recoverable_in_a_batch() {
        assert!(recoverable_import_error(&plinth_engines::Error::ImportIncomplete("incomplete".into())));
        assert!(recoverable_import_error(&plinth_engines::Error::ImportConflict("conflict".into())));
        let path = PathBuf::from("x");
        let refused = [
            plinth_engines::Error::Unsupported("other refusal".into()),
            plinth_engines::Error::Io { path: path.clone(), source: std::io::Error::new(std::io::ErrorKind::PermissionDenied, "denied") },
            plinth_engines::Error::Cancelled,
            plinth_engines::Error::AppControlBlocked { path, detail: "blocked".into() },
        ];
        for e in &refused {
            assert!(!recoverable_import_error(e), "a global boundary error must not be swallowed: {e:?}");
        }
    }

    #[test]
    fn a_failed_start_names_the_next_engine_and_offers_it_never_starts_it() {
        // the note only names the next engine and the command: nothing here starts anything
        let note = next_engine_note(&rtx50_order(), EngineId::Polystrata);
        assert!(note.contains("The start with PolyStrata failed."), "{note}");
        assert!(note.contains("Strata") && note.contains("--engine strata"), "{note}");
        // llama.cpp is the last offer: after it there is nothing to offer
        let last = next_engine_note(&rtx50_order(), EngineId::LlamaCpp);
        assert!(last.contains("last engine in the order") && !last.contains("--engine"), "{last}");
        // an engine that is not in the order at all gets the same answer as the last one
        assert!(next_engine_note(&rtx50_order()[..1], EngineId::Basalt).contains("last engine"));
    }

    #[test]
    fn the_order_json_marks_the_first_recommended_and_the_last_fallback() {
        let j = order_json(&rtx50_order(), None);
        let a = j.as_array().expect("an array");
        assert_eq!(a.len(), 4);
        assert_eq!((a[0]["engine"].as_str(), a[0]["recommended"].as_bool(), a[0]["fallback"].as_bool()), (Some("polystrata"), Some(true), Some(false)));
        assert_eq!((a[3]["engine"].as_str(), a[3]["fallback"].as_bool(), a[3]["recommended"].as_bool()), (Some("llama_cpp"), Some(true), Some(false)));
        assert_eq!(a[0]["reason"]["code"].as_str(), Some("engine_choice_polystrata"));
        assert_eq!(a[2]["reason"]["code"].as_str(), Some("engine_choice_basalt_converted"), "the row says a converted pack is the slower path");
        assert!(a.iter().all(|e| e["needs_preparation"].is_null()), "without a plan nothing claims it would convert");
        let j = order_json(&rtx50_order(), Some(&|id: EngineId| id != EngineId::LlamaCpp));
        assert_eq!((j[0]["needs_preparation"].as_bool(), j[3]["needs_preparation"].as_bool()), (Some(true), Some(false)));
        // the line a person reads names each engine in order, and llama.cpp as the fallback
        let line = order_line(&rtx50_order(), None);
        assert!(line.starts_with("PolyStrata (") && line.contains("Strata (") && line.contains("Basalt (") && line.contains("llama.cpp (") && line.contains("the fallback"), "{line}");
    }

    #[test]
    fn a_nothing_can_run_message_names_every_refusal() {
        let unsupported = Support { level: SupportLevel::Unsupported, reasons: vec!["needs an NVIDIA graphics card; none was found.".into()], warnings: Vec::new() };
        let model = ModelFiles { name: "m".into(), shards: Vec::new(), total_bytes: 0, facts: Default::default(), companions: Vec::new() };
        let text = nothing_can_run(&model, &[(EngineId::Strata, unsupported.clone()), (EngineId::LlamaCpp, Support { level: SupportLevel::Works, ..unsupported })]);
        assert!(text.contains("Nothing on this PC can run m") && text.contains("Strata: needs an NVIDIA graphics card"), "{text}");
        assert!(!text.contains("llama.cpp"), "an engine that is not refused is not in the list: {text}");
    }

    #[test]
    fn engine_prepare_strata_note_is_human_only_and_keeps_original_error() {
        use plinth_core::msg::HasCode;
        let raw = "The PLE table (raw marker) is missing. Nothing is converted.";
        for code in [Code::StrataPleMissing, Code::StrataTokenizerMissing, Code::StrataShapeUnsupported, Code::StrataSidecarOnly] {
            let err = plinth_engines::Error::refused(code, raw, Default::default());
            let before = (err.to_string(), err.coded());
            let note = native_strata_prepare_note(false, &err).expect("human prepare note");
            assert!(note.contains("Plinth's preparation check did not pass"), "{note}");
            assert!(note.contains("did not verify the model family or companion relationship"), "{note}");
            assert!(note.contains("check the model publisher's companion requirements first"), "{note}");
            assert!(note.contains("The original error is kept below unchanged"), "{note}");
            assert!(!note.contains("pack manifest") && !note.contains("preview") && !note.contains("file name"), "the preview-only manifest/file-name sentence is absent from the prepare note: {note}");
            assert!(!note.contains("Strata does not accept") && !note.contains("Qwen4"), "{note}");
            assert_eq!(err.to_string(), before.0, "the original error stays unchanged");
            assert_eq!(err.coded(), before.1, "structured error code and params stay unchanged");
            assert_eq!(native_strata_prepare_note(true, &err), None, "JSON output gets no extra note");
        }
        let unsupported = plinth_engines::Error::Unsupported("Strata native route raw refusal".into());
        assert_eq!(native_strata_prepare_note(false, &unsupported), None, "non-native/plain errors never trigger");
        let text_trap = plinth_engines::Error::Unsupported("StrataPleMissing Qwen4 in English text".into());
        assert_eq!(native_strata_prepare_note(false, &text_trap), None, "the code gate does not parse error text");
    }

    #[test]
    fn cli_dry_run_native_note_is_structured_and_keeps_raw_error_and_machine_output() {
        let model = ModelFiles { name: "renamed".into(), shards: vec![PathBuf::from("C:/synthetic/renamed/model.strata")], total_bytes: 1, facts: Default::default(), companions: Vec::new() };
        for code in [Code::StrataPleMissing, Code::StrataTokenizerMissing, Code::StrataShapeUnsupported, Code::StrataSidecarOnly] {
            let note = native_strata_dry_run_note(true, false, Some(code)).expect("native dry-run note");
            assert!(note.contains("Plinth's preparation check did not pass") && note.contains("did not verify the model family or companion relationship"), "{note}");
            assert!(note.contains("check the model publisher's companion requirements first"), "{note}");
            assert!(!note.contains("Strata does not accept") && !note.contains("Qwen4"), "the note does not attribute the static check to an engine run/refusal or confirm Qwen4: {note}");
            assert!(note.contains("The original error is kept below unchanged"), "{note}");
            assert!(note.contains("does not read a pack manifest"), "{note}");
            assert!(note.contains("neither the file name nor that error confirms the model family or that any particular companion files are required"), "{note}");
            assert!(!note.contains("Qwen4-35B-A3B-PLE-Q4.gguf") && !note.contains("Put the table in"), "no guessed Qwen4 companion requirement in the note: {note}");
            assert_eq!(native_strata_dry_run_note(true, true, Some(code)), None, "JSON/machine output gets no extra note");
            assert_eq!(native_strata_dry_run_note(false, false, Some(code)), None, "a real run gets no preview-only note");
        }
        assert_eq!(native_strata_dry_run_note(true, false, None), None, "hardware-only refusal has no native companion code");
        assert_eq!(native_strata_dry_run_note(true, false, Some(Code::StrataNoPleSource)), None, "GGUF-route code never triggers the native note");

        let raw_reason = "The PLE table (Qwen4-35B-A3B-PLE-Q4.gguf or Qwen4-35B-A3B-PLE-Q8_0.gguf) is missing.";
        let sup = Support { level: SupportLevel::Unsupported, reasons: vec![raw_reason.into()], warnings: Vec::new() };
        let raw = nothing_can_run(&model, &[(EngineId::Strata, sup)]);
        assert!(raw.contains("Nothing on this PC can run renamed: no engine accepts this file here."), "{raw}");
        assert!(raw.contains(raw_reason), "the original engine wording stays intact: {raw}");
    }

    #[test]
    fn cli_dry_run_explicit_engine_probe_lookup_keeps_original_paths_and_only_human_display_collects_cause() {
        use std::cell::Cell;
        assert!(is_human_dry_run(true, false));
        assert!(!is_human_dry_run(false, false), "a real run is not the display path");
        assert!(!is_human_dry_run(true, true), "JSON output is not the human display path");
        assert!(collect_explicit_strata_cause(EngineId::Strata, true, false));
        assert!(!collect_explicit_strata_cause(EngineId::Strata, false, false));
        assert!(!collect_explicit_strata_cause(EngineId::Strata, true, true));
        assert!(!collect_explicit_strata_cause(EngineId::Polystrata, true, false));

        let order_sup = Support { level: SupportLevel::Works, reasons: vec!["order".into()], warnings: vec!["order warning".into()] };
        let fresh_sup = Support { level: SupportLevel::Unsupported, reasons: vec!["fresh".into()], warnings: vec![] };
        let plain = Cell::new(0);
        let coded = Cell::new(0);
        let (s, c) = explicit_engine_support(
            Some(order_sup.clone()),
            true,
            || { plain.set(plain.get() + 1); fresh_sup.clone() },
            || { coded.set(coded.get() + 1); (fresh_sup.clone(), Some(Code::StrataPleMissing)) },
        );
        assert_eq!(s, order_sup, "an in-order engine keeps the exact order Support");
        assert_eq!(c, None);
        assert_eq!((plain.get(), coded.get()), (0, 0), "no extra probe when the order already supplied the engine");

        let plain = Cell::new(0);
        let coded = Cell::new(0);
        let (s, c) = explicit_engine_support(
            None,
            false,
            || { plain.set(plain.get() + 1); fresh_sup.clone() },
            || -> (Support, Option<Code>) { panic!("display probe must not run on a real/JSON/non-display path") },
        );
        assert_eq!(s, fresh_sup, "the original later adapter.probe_model fallback is kept");
        assert_eq!(c, None);
        assert_eq!((plain.get(), coded.get()), (1, 0), "original single fallback probe is used once");

        let plain = Cell::new(0);
        let coded = Cell::new(0);
        let (s, c) = explicit_engine_support(
            None,
            true,
            || -> Support { panic!("plain probe must not run on the human dry-run Strata display path") },
            || { coded.set(coded.get() + 1); (fresh_sup.clone(), Some(Code::StrataPleMissing)) },
        );
        assert_eq!(s, fresh_sup, "the display path returns the same Support as probe_model");
        assert_eq!(c, Some(Code::StrataPleMissing));
        assert_eq!((plain.get(), coded.get()), (0, 1), "only the same fresh-adapter equivalent probe_with_cause runs");

        let plain = Cell::new(0);
        let coded = Cell::new(0);
        let (s, c) = probe_for_order(
            false,
            || { plain.set(plain.get() + 1); fresh_sup.clone() },
            || -> (Support, Option<Code>) { panic!("coded probe must not run on the non-display engine_order path") },
        );
        assert_eq!(s, fresh_sup);
        assert_eq!(c, None);
        assert_eq!((plain.get(), coded.get()), (1, 0), "real/JSON engine_order uses the original probe_model once");

        let plain = Cell::new(0);
        let coded = Cell::new(0);
        let (s, c) = probe_for_order(
            true,
            || -> Support { panic!("plain probe must not run on the human dry-run engine_order path") },
            || { coded.set(coded.get() + 1); (fresh_sup.clone(), Some(Code::StrataPleMissing)) },
        );
        assert_eq!(s, fresh_sup);
        assert_eq!(c, Some(Code::StrataPleMissing));
        assert_eq!((plain.get(), coded.get()), (0, 1), "display engine_order uses the equivalent single-probe entry once");
    }

    #[test]
    fn cli_dry_run_automatic_selection_of_another_engine_never_uses_the_strata_cause_note() {
        let other = Support { level: SupportLevel::Works, reasons: vec!["PolyStrata selected".into()], warnings: vec![] };
        let strata_cause = Some(Code::StrataPleMissing);
        assert_eq!(collect_explicit_strata_cause(EngineId::Polystrata, true, false), false);
        let (selected, explicit_cause) = explicit_engine_support(
            Some(other.clone()),
            collect_explicit_strata_cause(EngineId::Polystrata, true, false),
            || -> Support { panic!("an automatic engine chosen from the order must not run a fallback probe") },
            || -> (Support, Option<Code>) { panic!("an automatic engine chosen from the order must not collect a Strata cause") },
        );
        assert_eq!(selected, other, "the selected engine's original order Support is kept");
        assert_eq!(explicit_cause, None);
        assert!(strata_cause.is_some(), "engine_order can still carry a Strata native cause independently");
        assert_eq!(native_strata_dry_run_note(true, false, explicit_cause), None, "another selected engine must not show a Strata rejection note");
        assert!(!collect_explicit_strata_cause(EngineId::Basalt, true, false), "the auto-Basalt branch also never collects a Strata note");
    }

    #[test]
    fn cli_dry_run_all_failure_messages_keep_original_errors_and_order_for_auto_and_explicit() {
        let model = ModelFiles { name: "renamed".into(), shards: vec![PathBuf::from("C:/synthetic/renamed/model.strata")], total_bytes: 1, facts: Default::default(), companions: Vec::new() };
        let strata = Support { level: SupportLevel::Unsupported, reasons: vec!["Strata raw one".into(), "Strata raw two".into()], warnings: vec![] };
        let poly = Support { level: SupportLevel::Unsupported, reasons: vec!["PolyStrata raw".into()], warnings: vec![] };
        let llama = Support { level: SupportLevel::Works, reasons: vec!["not refused".into()], warnings: vec![] };
        let auto = nothing_can_run(&model, &[(EngineId::Strata, strata.clone()), (EngineId::Polystrata, poly), (EngineId::LlamaCpp, llama)]);
        assert_eq!(
            auto,
            "Nothing on this PC can run renamed: no engine accepts this file here.\n  - Strata: Strata raw one\n  - Strata: Strata raw two\n  - PolyStrata: PolyStrata raw",
            "automatic all-failure message keeps the original raw reasons in their original order"
        );
        assert_eq!(
            cannot_start_message(EngineId::Strata, &strata.reasons),
            "Strata cannot be started on this PC with this file:\n  - Strata raw one\n  - Strata raw two",
            "explicit failure message keeps the original raw reasons in their original order"
        );
        assert_eq!(cannot_start_message(EngineId::Basalt, &["Basalt raw".to_string()]), "Basalt cannot be started on this PC with this file:\n  - Basalt raw");
        let note = native_strata_dry_run_note(true, false, Some(Code::StrataPleMissing)).expect("human dry-run note");
        assert!(note.contains("original error is kept below unchanged"), "{note}");
        assert!(!note.contains("Nothing on this PC can run") && !note.contains("cannot be started"), "the display note never replaces the original failure text");
    }

    fn run_args(gguf: PathBuf, engine: Option<&str>, library: &std::path::Path) -> RunArgs {
        RunArgs {
            gguf,
            engine: engine.map(String::from),
            preset: "balanced".into(),
            lib: LibraryArgs { library: Some(library.into()), scan: Vec::new(), python: None, control: None, converter: None, experimental: false },
            listen: None,
            remote: crate::remote::RemoteArgs {
                access_key: None,
                settings: None,
                generate_key: false,
                show_key: false,
                require_key: false,
                loopback_exempt: false,
                management_remote: false,
                management_key: None,
                max_body_mib: None,
            },
            alias: None,
            context: None,
            gpu_layers: None,
            n_cpu_moe: None,
            ready_timeout: 1,
            cache_type: None,
            flash_attn: None,
            batch_size: None,
            threads: None,
            devices: None,
            extra_arg: Vec::new(),
            build: None,
            drafting: None,
            conversation_cache_mib: None,
            ple_gguf: None,
            print_only: true,
            smoke: false,
        }
    }

    #[test]
    fn a_basalt_pack_is_not_given_to_llama_cpp_and_is_chosen_by_itself() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("p.basalt");
        std::fs::write(&p, b"BASALTMF, not a GGUF").unwrap();
        // a chosen GGUF engine is a usage error before any pack is read or converted
        let args = run_args(p.clone(), Some("llama_cpp"), d.path());
        let err = match prepare_run(&args) {
            Ok(_) => panic!("a .basalt with --engine llama_cpp has to be refused"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("Basalt pack") && err.contains("--engine basalt"), "{err}");
        // with no engine, the pack is offered to Basalt: no llama.cpp conversion is planned, and the refusal is Basalt's own
        let args = run_args(p, None, d.path());
        let err = match prepare_run(&args) {
            Ok(_) => panic!("a .basalt has to be answered for Basalt"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("Basalt"), "{err}");
        // the pack's identity is not what stops it: this PC's card is outside Basalt's kernels, or no build is installed, and the
        // engine's own reasons say which. An unverified pack is a warning (printed above), never a refusal for its bytes.
        assert!(err.contains("Blackwell") || err.to_ascii_lowercase().contains("basalt build"), "{err}");
        assert!(!err.contains("another .basalt file") && !err.contains("another `.basalt`"), "identity does not refuse a pack: {err}");
        assert!(!err.contains("llama.cpp"), "a .basalt is not planned as a llama.cpp model: {err}");
    }

    /// A minimal GGUF the model reader accepts (the header `ModelFiles::open` reads, nothing more).
    fn tiny_gguf() -> Vec<u8> {
        fn kv_str(out: &mut Vec<u8>, k: &str, v: &str) { out.extend((k.len() as u64).to_le_bytes()); out.extend(k.as_bytes()); out.extend(8u32.to_le_bytes()); out.extend((v.len() as u64).to_le_bytes()); out.extend(v.as_bytes()); }
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(0u64.to_le_bytes()); // tensor count
        out.extend(1u64.to_le_bytes()); // kv count
        kv_str(&mut out, "general.architecture", "llama");
        out.resize(out.len().div_ceil(32) * 32, 0);
        out.extend(vec![0u8; 64]);
        out
    }

    #[test]
    fn extra_arguments_are_checked_for_the_chosen_engine_before_any_build_is_imported() {
        // an argument the engine does not take is a usage error naming it, in a preview and a real start alike
        for print_only in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let p = d.path().join("m.gguf");
            std::fs::write(&p, tiny_gguf()).unwrap();
            let mut args = run_args(p, Some("llama_cpp"), d.path());
            args.print_only = print_only;
            args.extra_arg = vec!["--port 9999".into()];
            let err = match prepare_run(&args) {
                Ok(_) => panic!("--port as an extra argument has to be refused"),
                Err(e) => e.to_string(),
            };
            assert!(err.contains("--port") && err.contains("refused"), "preview={print_only}: {err}");
        }
        // Basalt takes none at all (it is started with a generated config file)
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("m.gguf");
        std::fs::write(&p, tiny_gguf()).unwrap();
        let mut args = run_args(p, Some("basalt"), d.path());
        args.extra_arg = vec!["--temp 0.7".into()];
        let err = match prepare_run(&args) {
            Ok(_) => panic!("an extra argument for Basalt has to be refused"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("Basalt") && err.contains("config file"), "{err}");
        // a broken quote is a usage error that names the value, not a silently different split
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("m.gguf");
        std::fs::write(&p, tiny_gguf()).unwrap();
        let mut args = run_args(p, Some("llama_cpp"), d.path());
        args.extra_arg = vec!["--prompt \"abc".into()];
        let err = match prepare_run(&args) {
            Ok(_) => panic!("an unterminated quote has to be refused"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("never closed"), "{err}");
    }
}
