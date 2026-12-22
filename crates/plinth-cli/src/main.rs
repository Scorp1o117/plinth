//! `plinth`: the command line of Plinth. Probe this PC, judge and download models, run them behind the local
//! gateway, benchmark and monitor them. Every command can print JSON (`--json`), see `out.rs` and
//! `docs/cli-for-agents.md`.

mod cache_cmds;
mod defaults;
mod engine_caps;
mod engine_preview;
mod engine_update;
mod engines;
mod hub;
mod instance;
mod instances_cmds;
mod metrics_cmds;
mod models_cmds;
mod out;
mod remote;
mod runtime_cmds;
mod services_cmds;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use plinth_core::cas::{Cas, CopyPolicy, GcKind, ImportOptions, Placement};
use plinth_core::fingerprint::{self, Inputs, Status};
use plinth_core::hash::sha256_file;
use plinth_core::manifest::Variant;
use serde_json::json;

use crate::out::exit;

#[derive(Parser)]
#[command(
    name = "plinth",
    version,
    about = "Plinth: run local GGUF models behind an OpenAI-compatible gateway; judge, download, benchmark and monitor them",
    long_about = "Plinth: run local GGUF models behind an OpenAI-compatible gateway on this PC, and judge, download, \
benchmark and monitor them. Built to be driven by people, scripts and AI agents alike.\n\
\n\
Every command takes --json (or set PLINTH_JSON=1): the result is then one JSON object on stdout with \"schema\": 1; \
commands that stay up (run, serve, gateway, quickstart, metrics live) print one JSON object per line, each with an \
\"event\" name. With --json a failure prints {\"schema\":1,\"error\":{\"code\",\"params\",\"message\"}} on stderr. \
No command reads standard input except `library remove`'s terminal confirmation and `engine preview --stdin`, which reads one bounded description on non-interactive input. Commands that write a lot (download, engine install, engine update, engine prepare) \
have --dry-run and keep the disk guards (PLINTH_MAX_NEW_BYTES, free space, no automatic conversion).\n\
\n\
Example:\n  plinth hw --json\n  plinth hub probe Qwen/Qwen3-0.6B-GGUF --json\n  plinth run models/x/y.gguf --library . --json"
)]
struct Cli {
    /// Print the result as one JSON object on stdout (`"schema": 1`), and errors as a JSON object on stderr. Also PLINTH_JSON=1.
    #[arg(long, global = true, env = "PLINTH_JSON", value_parser = clap::builder::FalseyValueParser::new())]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// SHA-256 of files (streaming).
    #[command(after_long_help = "Example:\n  plinth hash models/a.gguf --json")]
    Hash { files: Vec<PathBuf> },
    /// Content-addressed store operations.
    Cas(CasArgs),
    /// Variant manifests.
    Manifest {
        #[command(subcommand)]
        command: ManifestCommand,
    },
    /// Build stamps for derived artifacts.
    Stamp {
        #[command(subcommand)]
        command: StampCommand,
    },
    /// Inference engines: list, import, install, update, preview and prepare builds, and what each build can do.
    #[command(alias = "engines")]
    Engine {
        #[command(subcommand)]
        command: engines::EngineCommand,
    },
    /// Run a model on an engine and serve it on the local gateway.
    #[command(after_long_help = "Example:\n  plinth run models/Qwen3-0.6B-Q8_0.gguf --library . --json\n\
Prints one {\"event\":\"ready\",...} line when the model answers, then runs until Ctrl+C or `plinth stop`.\n\
Use --dry-run (alias --print-only) to see the command line without starting anything.")]
    Run(engines::RunArgs),
    /// Serve the local API gateway in front of an engine that is already running.
    Gateway(engines::GatewayArgs),
    /// Serve the gateway and the management API with no model loaded; a request for a model set to auto-load starts it.
    #[command(after_long_help = "Example:\n  plinth serve --library . --json\n\
Prints one {\"event\":\"ready\",...} line when the gateway answers, then runs until Ctrl+C or `plinth stop`.")]
    Serve(models_cmds::ServeArgs),
    /// The gateway that is running now: address, model, engine, pid, uptime (asks its management API on this PC).
    Status(instance::StatusArgs),
    /// Stop the gateway that is running now (and its engine), or only its model with --model-only (asks its management API on this PC).
    Stop(instance::StopArgs),
    /// Per-model settings: auto-load, vision projector, launch profiles, and the resource check.
    Models {
        #[command(subcommand)]
        command: models_cmds::ModelsCommand,
    },
    /// Instance definitions (0.1.9): list, show, create, remove, start, stop, restart, logs, migrate (docs/instances-v1.md).
    #[command(after_long_help = "Example:\n  plinth instance list --json\n  plinth instance create coder --model Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf --json\n\
The definitions live in <library>/instances/<alias>.json. While a gateway answers, create, remove and migrate are commands to it\n\
and only return once it has rebuilt its routing map; with no gateway they write the files, and start/stop/restart say nothing is running.")]
    Instance {
        #[command(subcommand)]
        command: instances_cmds::InstanceCommand,
    },
    /// External inference services: list, add or remove explicit addresses in settings.json (metadata only: no
    /// networking, probing, forwarding, key collection or local instance changes).
    #[command(alias = "services")]
    Service {
        #[command(subcommand)]
        command: services_cmds::ServiceCommand,
    },
    /// Global auto-load settings (wait time, idle unload, other devices, switching models on request).
    Autoload {
        #[command(subcommand)]
        command: models_cmds::AutoloadCommand,
    },
    /// Speed test of the running model, and its stored results.
    Bench {
        #[command(subcommand)]
        command: models_cmds::BenchCommand,
    },
    /// Live resource samples and the request history of the gateway.
    Metrics {
        #[command(subcommand)]
        command: metrics_cmds::MetricsCommand,
    },
    /// This PC's LAN addresses and the firewall state of the gateway port (read-only): Windows Firewall on
    /// Windows; on Linux, DNS and a real TCP/HTTP check of the port, with the firewall reported as unsupported.
    Net(remote::NetArgs),
    /// Probe this PC: CPU, RAM, GPUs, volumes.
    #[command(after_long_help = "Example:\n  plinth hw --json")]
    Hw,
    /// Download one file from Hugging Face into a library, resumable, verified.
    #[command(after_long_help = "Example:\n  plinth download Qwen/Qwen3-0.6B-GGUF Qwen3-0.6B-Q8_0.gguf --library . --dry-run --json\n\
--dry-run asks the endpoints for the size and SHA-256, checks free space and PLINTH_MAX_NEW_BYTES, and writes nothing.")]
    Download(runtime_cmds::DownloadArgs),
    /// Library operations.
    Library {
        #[command(subcommand)]
        command: runtime_cmds::LibraryCommand,
    },
    /// Probe a GGUF repository, download its recommended file, run it on llama.cpp, chat once and stop.
    #[command(after_long_help = "Example:\n  plinth quickstart Qwen/Qwen3-0.6B-GGUF --library . --dry-run --json")]
    Quickstart(hub::QuickstartArgs),
    /// Leftovers in the library that can be deleted: installer archives in downloads/ and old run folders (scan; clean only with --confirm).
    Cache {
        #[command(subcommand)]
        command: cache_cmds::CacheCommand,
    },
    /// Judge Hugging Face models without downloading them.
    Hub {
        #[command(subcommand)]
        command: hub::HubCommand,
    },
}

#[derive(Args)]
struct CasArgs {
    /// Store root directory.
    #[arg(long)]
    root: PathBuf,
    #[command(subcommand)]
    command: CasCommand,
}

#[derive(Subcommand)]
enum CasCommand {
    /// Hash each file and store it by hardlink. Originals are never modified.
    Import {
        files: Vec<PathBuf>,
        /// Allow a copy when the hardlink fails (cross-volume). Off by default.
        #[arg(long)]
        allow_copy: bool,
        /// Free space that must remain after a fallback copy, in bytes.
        #[arg(long, default_value_t = plinth_core::cas::DEFAULT_COPY_RESERVE)]
        copy_reserve: u64,
        /// Fail unless the (single) file has this SHA-256.
        #[arg(long)]
        expect_sha256: Option<String>,
        /// Record a reference from this manifest id.
        #[arg(long)]
        manifest: Option<String>,
    },
    /// List blobs.
    List,
    /// Re-hash blobs (one, or all).
    Verify { hash: Option<String> },
    /// List unreferenced blobs; delete them only with --delete.
    Gc {
        #[arg(long)]
        delete: bool,
    },
    /// Hardlink a blob into an engine directory.
    Materialize {
        hash: String,
        dest: PathBuf,
        #[arg(long)]
        allow_copy: bool,
    },
}

#[derive(Subcommand)]
enum ManifestCommand {
    /// Validate a manifest file.
    Check { manifest: PathBuf },
    /// Show which files are in the store and which must be fetched.
    Plan {
        manifest: PathBuf,
        #[arg(long)]
        root: PathBuf,
    },
    /// Record the manifest's references in the store index.
    Register {
        manifest: PathBuf,
        #[arg(long)]
        root: PathBuf,
    },
}

#[derive(Subcommand)]
enum StampCommand {
    /// Write build_stamp.json into DIR for the inputs in a JSON file.
    Write {
        #[arg(long)]
        inputs: PathBuf,
        #[arg(long)]
        dir: PathBuf,
        /// Artifact file the stamp covers (repeatable). Relative to DIR, or absolute.
        #[arg(long = "artifact")]
        artifacts: Vec<PathBuf>,
    },
    /// Compare the stamp in DIR with the inputs. Exit 0 Fresh, 2 Stale, 3 Missing.
    Check {
        #[arg(long)]
        inputs: PathBuf,
        #[arg(long)]
        dir: PathBuf,
    },
}

/// The command line, with the exit code table in the long help.
fn parse() -> Result<Cli, clap::Error> {
    let mut matches = Cli::command().after_long_help(out::EXIT_TABLE).try_get_matches()?;
    Cli::from_arg_matches_mut(&mut matches)
}

/// `--json` or `PLINTH_JSON=1` on a command line clap could not parse, so the usage error can still be JSON.
fn json_asked_for() -> bool {
    std::env::args_os().any(|a| a == "--json") || std::env::var("PLINTH_JSON").is_ok_and(|v| !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "false" | "no" | "off"))
}

fn main() -> ExitCode {
    // Before anything is started: a wrong path in settings.json must fail a start, never stop the CLI on a Windows message box
    // that no one can click (see plinth_runtime::dialogs). Children inherit the mode from here.
    plinth_runtime::dialogs::no_system_error_dialogs();
    // a conversion step of Plinth's own runs as this program started again, inside the conversion's job (see plinth_engines::native_step)
    if let Some(code) = plinth_engines::native_step::maybe_run() {
        return ExitCode::from(code as u8);
    }
    let cli = match parse() {
        Ok(c) => c,
        Err(e) => return ExitCode::from(out::report_usage(&e, json_asked_for())),
    };
    out::set_json(cli.json);
    match run(cli) {
        Ok(code) => ExitCode::from(code),
        Err(e) => ExitCode::from(out::report_error(&*e)),
    }
}

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn run(cli: Cli) -> Res<u8> {
    match cli.command {
        Command::Hash { files } => hash(files),
        Command::Cas(args) => cas(args),
        Command::Manifest { command } => manifest(command),
        Command::Stamp { command } => stamp(command),
        Command::Engine { command } => engines::engine(command),
        Command::Run(args) => engines::run_model(args),
        Command::Gateway(args) => engines::run_gateway(args),
        Command::Serve(args) => models_cmds::serve(args),
        Command::Status(args) => instance::status(args),
        Command::Stop(args) => instance::stop(args),
        Command::Models { command } => models_cmds::models(command),
        Command::Instance { command } => instances_cmds::run(command),
        Command::Service { command } => services_cmds::run(command),
        Command::Autoload { command } => models_cmds::autoload(command),
        Command::Bench { command } => models_cmds::bench_cmd(command),
        Command::Metrics { command } => metrics_cmds::run(command),
        Command::Net(args) => remote::net_cmd(args),
        Command::Hw => runtime_cmds::hw(),
        Command::Download(a) => runtime_cmds::download(a),
        Command::Library { command } => runtime_cmds::library(command),
        Command::Quickstart(a) => hub::quickstart(a),
        Command::Cache { command } => cache_cmds::run(command),
        Command::Hub { command } => hub::run(command),
    }
}

fn hash(files: Vec<PathBuf>) -> Res<u8> {
    let mut rows = Vec::new();
    for f in files {
        let t = Instant::now();
        let (h, n) = sha256_file(&f)?;
        let secs = t.elapsed().as_secs_f64();
        if out::json() {
            rows.push(json!({ "path": f.display().to_string(), "sha256": h, "bytes": n, "seconds": secs }));
        } else {
            println!("{h}  {n}  {}  ({:.1}s)", f.display(), secs);
        }
    }
    if out::json() {
        out::print_json(json!({ "files": rows }))?;
    }
    Ok(exit::OK)
}

fn placement_word(p: Placement) -> &'static str {
    match p {
        Placement::Hardlinked => "hardlinked",
        Placement::Copied => "copied",
        Placement::AlreadyPresent => "already_present",
    }
}

fn cas(args: CasArgs) -> Res<u8> {
    let mut cas = Cas::open(&args.root)?;
    match args.command {
        CasCommand::Import { files, allow_copy, copy_reserve, expect_sha256, manifest } => {
            if expect_sha256.is_some() && files.len() != 1 {
                return Err(out::usage("--expect-sha256 needs exactly one file"));
            }
            let copy = CopyPolicy { allow: allow_copy, reserve_bytes: copy_reserve };
            let mut failed = 0usize;
            let mut rows = Vec::new();
            for f in files {
                let t = Instant::now();
                let opts = ImportOptions { copy, expect_sha256: expect_sha256.clone(), manifest: manifest.clone() };
                match cas.import(&f, &opts) {
                    Ok(o) => {
                        if out::json() {
                            rows.push(json!({
                                "path": f.display().to_string(), "status": placement_word(o.placement), "sha256": o.hash, "bytes": o.size,
                                "seconds": t.elapsed().as_secs_f64(), "warnings": o.warnings,
                            }));
                        } else {
                            let how = match o.placement {
                                Placement::Hardlinked => "hardlinked",
                                Placement::Copied => "COPIED",
                                Placement::AlreadyPresent => "already-present",
                            };
                            println!("{how}  {}  {}  {}  ({:.1}s)", o.hash, o.size, f.display(), t.elapsed().as_secs_f64());
                            for w in &o.warnings {
                                println!("  warning: {w}");
                            }
                        }
                    }
                    Err(e) => {
                        if out::json() {
                            let (coded, _, message) = out::classify(&e);
                            rows.push(json!({ "path": f.display().to_string(), "status": "failed", "error": { "code": coded.code.as_str(), "params": coded.params, "message": message } }));
                        } else {
                            println!("FAILED  {}  {e}", f.display());
                        }
                        failed += 1;
                    }
                }
            }
            if out::json() {
                out::print_json(json!({ "files": rows, "failed": failed }))?;
            }
            Ok(u8::from(failed > 0))
        }
        CasCommand::List => {
            let mut total = 0u64;
            let mut rows = Vec::new();
            for (h, e) in &cas.index().blobs {
                total += e.size;
                if out::json() {
                    rows.push(json!({ "hash": h, "size": e.size, "storage": e.storage, "added_unix": e.added_unix, "manifests": e.manifests }));
                } else {
                    println!("{h}  {:>14}  {:?}  refs={:?}", e.size, e.storage, e.manifests);
                }
            }
            if out::json() {
                out::print_json(json!({ "blobs": rows, "count": cas.index().blobs.len(), "apparent_bytes": total }))?;
            } else {
                println!("{} blobs, {} bytes (apparent)", cas.index().blobs.len(), total);
            }
            Ok(exit::OK)
        }
        CasCommand::Verify { hash } => {
            let t = Instant::now();
            match hash {
                Some(h) => match cas.verify_blob(&h) {
                    Ok(()) => {
                        if out::json() {
                            out::print_json(json!({ "ok": true, "checked": 1, "problems": [] }))?;
                        } else {
                            println!("ok  {h}");
                        }
                        Ok(exit::OK)
                    }
                    Err(e) => {
                        if out::json() {
                            out::print_json(json!({ "ok": false, "checked": 1, "problems": [{ "hash": h, "problem": e.to_string() }] }))?;
                        } else {
                            println!("BAD  {e}");
                        }
                        Ok(exit::CHECK_FAILED)
                    }
                },
                None => {
                    let r = cas.verify_all();
                    if out::json() {
                        let problems: Vec<_> = r.problems.iter().map(|p| json!({ "hash": p.hash, "problem": p.problem })).collect();
                        out::print_json(json!({ "ok": r.problems.is_empty(), "checked": r.checked, "bytes": r.bytes, "problems": problems, "seconds": t.elapsed().as_secs_f64() }))?;
                    } else {
                        for p in &r.problems {
                            println!("BAD  {}  {}", p.hash, p.problem);
                        }
                        println!("checked {} blobs, {} bytes, {} problems ({:.1}s)", r.checked, r.bytes, r.problems.len(), t.elapsed().as_secs_f64());
                    }
                    Ok(if r.problems.is_empty() { exit::OK } else { exit::CHECK_FAILED })
                }
            }
        }
        CasCommand::Gc { delete } => {
            let r = cas.gc(delete)?;
            if out::json() {
                let items: Vec<_> = r
                    .items
                    .iter()
                    .map(|i| {
                        let kind = match i.kind {
                            GcKind::Unreferenced => "unreferenced",
                            GcKind::Untracked => "untracked",
                            GcKind::TmpLeftover => "tmp_leftover",
                        };
                        json!({ "kind": kind, "hash": i.hash, "size": i.size, "path": i.path.display().to_string() })
                    })
                    .collect();
                out::print_json(json!({ "items": items, "count": r.items.len(), "bytes": r.bytes, "deleted": r.deleted, "dry_run": !delete }))?;
                return Ok(exit::OK);
            }
            for i in &r.items {
                let k = match i.kind {
                    GcKind::Unreferenced => "unreferenced",
                    GcKind::Untracked => "untracked",
                    GcKind::TmpLeftover => "tmp-leftover",
                };
                println!("{k}  {}  {}", i.size, i.path.display());
            }
            println!(
                "{} items, {} bytes, {}",
                r.items.len(),
                r.bytes,
                if r.deleted { "deleted" } else { "nothing deleted (dry run; pass --delete)" }
            );
            Ok(exit::OK)
        }
        CasCommand::Materialize { hash, dest, allow_copy } => {
            let policy = if allow_copy { CopyPolicy::allow() } else { CopyPolicy::forbid() };
            let o = cas.materialize(&hash, &dest, policy)?;
            if out::json() {
                out::print_json(json!({ "placement": placement_word(o.placement), "dest": o.dest.display().to_string(), "warnings": o.warnings }))?;
                return Ok(exit::OK);
            }
            println!("{:?}  {}", o.placement, o.dest.display());
            for w in &o.warnings {
                println!("  warning: {w}");
            }
            Ok(exit::OK)
        }
    }
}

fn gb(n: u64) -> String {
    format!("{} bytes ({:.2} GB)", n, n as f64 / 1e9)
}

fn manifest(cmd: ManifestCommand) -> Res<u8> {
    match cmd {
        ManifestCommand::Check { manifest } => {
            let v = Variant::load(&manifest)?;
            if out::json() {
                out::print_json(json!({ "ok": true, "id": v.id, "family": v.family, "files": v.files.len() }))?;
            } else {
                println!("ok  {}  {} files", v.id, v.files.len());
            }
            Ok(exit::OK)
        }
        ManifestCommand::Plan { manifest, root } => {
            let v = Variant::load(&manifest)?;
            let cas = Cas::open(&root)?;
            let p = v.plan(&cas)?;
            if out::json() {
                out::print_json(json!({
                    "id": v.id, "variant": v.variant, "name": v.name,
                    "present": p.present, "to_fetch": p.to_fetch,
                    "bytes_total": p.bytes_total, "bytes_to_fetch": p.bytes_to_fetch, "bytes_saved": p.bytes_saved,
                }))?;
                return Ok(exit::OK);
            }
            println!("variant {}  ({:?}, {})", v.id, v.variant, v.name);
            for f in &p.present {
                println!("  have   {:>14}  {}", f.size, f.path);
            }
            for f in &p.to_fetch {
                println!("  FETCH  {:>14}  {}", f.size, f.path);
            }
            println!("total      {}", gb(p.bytes_total));
            println!("to fetch   {}", gb(p.bytes_to_fetch));
            println!("saved      {}", gb(p.bytes_saved));
            Ok(exit::OK)
        }
        ManifestCommand::Register { manifest, root } => {
            let v = Variant::load(&manifest)?;
            let mut cas = Cas::open(&root)?;
            v.register(&mut cas)?;
            if out::json() {
                out::print_json(json!({ "registered": v.id, "files": v.files.len() }))?;
            } else {
                println!("registered {} ({} files)", v.id, v.files.len());
            }
            Ok(exit::OK)
        }
    }
}

fn load_inputs(path: &PathBuf) -> Res<Inputs> {
    Ok(serde_json::from_slice(&std::fs::read(path)?)?)
}

fn stamp(cmd: StampCommand) -> Res<u8> {
    match cmd {
        StampCommand::Write { inputs, dir, artifacts } => {
            let s = fingerprint::write_stamp(&dir, &load_inputs(&inputs)?, &artifacts)?;
            let file = dir.join(fingerprint::STAMP_FILE);
            if out::json() {
                out::print_json(json!({ "stamp_file": file.display().to_string(), "fingerprint": s.fingerprint }))?;
            } else {
                println!("wrote {}  fingerprint {}", file.display(), s.fingerprint);
            }
            Ok(exit::OK)
        }
        StampCommand::Check { inputs, dir } => {
            let status = fingerprint::check(&dir, &load_inputs(&inputs)?)?;
            if out::json() {
                let (word, fp, changes) = match &status {
                    Status::Fresh { fingerprint } => ("fresh", Some(fingerprint.clone()), vec![]),
                    Status::Stale { changes } => ("stale", None, changes.iter().map(|c| c.to_string()).collect()),
                    Status::Missing => ("missing", None, vec![]),
                };
                out::print_json(json!({ "status": word, "usable": status.usable(), "fingerprint": fp, "changes": changes, "dir": dir.display().to_string() }))?;
            }
            match status {
                Status::Fresh { fingerprint } => {
                    if !out::json() {
                        println!("FRESH  usable  {fingerprint}");
                    }
                    Ok(exit::OK)
                }
                Status::Stale { changes } => {
                    if !out::json() {
                        println!("STALE  not usable");
                        for c in changes {
                            println!("  - {c}");
                        }
                    }
                    Ok(exit::CHECK_FAILED)
                }
                Status::Missing => {
                    if !out::json() {
                        println!("MISSING  not usable  (no build_stamp.json in {})", dir.display());
                    }
                    Ok(exit::MISSING)
                }
            }
        }
    }
}
