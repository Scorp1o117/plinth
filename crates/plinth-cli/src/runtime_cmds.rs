//! `plinth hw`, `plinth download`, `plinth library import`: front ends for plinth-runtime.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use clap::{Args, Subcommand};
use plinth_runtime::download::{lookup_file_in_sources, DownloadRequest, Downloader, DownloaderConfig};
use plinth_runtime::hardware::HardwareProfile;
use plinth_runtime::progress::{FnSink, TaskProgress, TaskState};
use plinth_runtime::settings::{Settings, SettingsStore};
use plinth_runtime::{DownloadPlacement, ImportPlacement, Library};
use serde_json::json;

use crate::out::{self, exit};

type CliResult = Result<u8, Box<dyn std::error::Error>>;

#[derive(Args)]
pub struct DownloadArgs {
    /// Repo id, e.g. `Qwen/Qwen3-0.6B`.
    pub repo: String,
    /// File path inside the repo, e.g. `tokenizer.json`.
    pub file: String,
    /// Library root (holds store/, models/, downloads/ ...). Also read from PLINTH_LIBRARY; default: the library the Plinth app uses.
    #[arg(long, env = "PLINTH_LIBRARY")]
    pub library: Option<PathBuf>,
    #[arg(long, default_value = "main")]
    pub revision: String,
    /// Endpoint to try, in order (repeatable). Default: settings, i.e. hf-mirror.com then huggingface.co.
    /// Given endpoints replace the Hugging Face list; the source order (settings) still decides where
    /// ModelScope bases sit relative to them.
    #[arg(long = "endpoint")]
    pub endpoints: Vec<String>,
    /// ModelScope base to try, in order (repeatable). Default: settings; with no setting and a
    /// ModelScope source order, the official modelscope.cn. Naming one does not by itself enable
    /// ModelScope — the source order in settings still decides (issue #80).
    #[arg(long = "modelscope-endpoint")]
    pub modelscope_endpoints: Vec<String>,
    /// Read settings from this file instead of the settings.json the desktop app uses.
    #[arg(long)]
    pub settings: Option<PathBuf>,
    /// Expected SHA-256. Without it the CLI asks the endpoints (LFS files carry one).
    #[arg(long)]
    pub sha256: Option<String>,
    /// Chunk size in MiB (default 16).
    #[arg(long)]
    pub chunk_mib: Option<u64>,
    /// Parallel range requests per file (default 4).
    #[arg(long)]
    pub concurrency: Option<usize>,
    /// Ask the endpoints for the size and SHA-256 and check the guards (free space, PLINTH_MAX_NEW_BYTES), then stop.
    /// Nothing is written and no folder is created. Exit 2 when a guard would refuse the download.
    #[arg(long)]
    pub dry_run: bool,
    /// Test aid: exit abruptly (like a crash) once this many bytes are downloaded.
    #[arg(long, hide = true)]
    pub crash_after: Option<u64>,
}

#[derive(Subcommand)]
pub enum LibraryCommand {
    /// Hash and hardlink an existing model folder into the library (the folder is never modified).
    ///
    /// A folder that holds several models (each subfolder with its own weights) is listed first: pass --all to import
    /// every one of them, or --only <name> (repeatable) to pick some. A folder that holds weights itself is imported
    /// as one model, as before.
    Import {
        folder: PathBuf,
        /// Import every model the folder holds.
        #[arg(long)]
        all: bool,
        /// Import only this model (its id, folder name or path below the folder; repeatable).
        #[arg(long = "only", value_name = "NAME")]
        only: Vec<String>,
        /// Replace a model that is already in the library with other files. Without it the import is refused, naming the
        /// model that is there (a folder with exactly the same files is never refused: its record is refreshed).
        #[arg(long)]
        replace: bool,
        /// Library root. Also read from PLINTH_LIBRARY; default: the library the Plinth app uses.
        #[arg(long, env = "PLINTH_LIBRARY")]
        library: Option<PathBuf>,
    },
    /// Remove a model from the library: its manifest and the links Plinth made for it (the user's own files stay).
    ///
    /// A model that is loading or running is refused: stop it first. Without --yes this asks for a confirmation in a
    /// terminal and refuses anywhere else, so a script must pass --yes.
    Remove {
        /// The model: `<owner>/<repo>@<revision>` as the library lists it, `<owner>/<repo>/<revision>` or a file id
        /// from that folder.
        id: String,
        /// Also send the files the model was imported from to the Recycle Bin (an import from another disk keeps its
        /// files there). The folder's other files are never touched, and nothing is deleted for good.
        #[arg(long)]
        delete_source: bool,
        /// Remove without asking. Required when no terminal can answer.
        #[arg(long)]
        yes: bool,
        /// Library root. Also read from PLINTH_LIBRARY; default: the library the Plinth app uses.
        #[arg(long, env = "PLINTH_LIBRARY")]
        library: Option<PathBuf>,
    },
}

pub fn hw() -> CliResult {
    let p = HardwareProfile::probe();
    if out::json() {
        out::print_json(serde_json::to_value(&p)?)?;
        return Ok(exit::OK);
    }
    let s = &p.summary;
    println!("{}", en(&s.headline));
    println!();
    println!("  {}", en(&s.cpu));
    println!("  {}", en(&s.memory));
    println!("  {}", en(&s.gpu));
    if let Some(v) = &p.cuda_driver_version {
        println!("  CUDA driver version: {v}");
    }
    for c in &s.storage {
        println!("  {}", c.english());
    }
    println!();
    println!("Suited models: {}", en(&s.suits));
    for t in &s.tips {
        println!("Tip: {}", t.english());
    }
    println!();
    if let Some(os) = &p.os {
        println!("System: {} {} (build {})", os.name, os.version.as_deref().unwrap_or("?"), os.build.map(|b| b.to_string()).unwrap_or("?".into()));
    }
    // The number each real card has for `plinth run --devices` and for the plan: the position among the cards an engine can run on,
    // which is the order the launch's facts list them (a virtual display adapter has no number).
    let mut card_number = 0usize;
    for g in &p.gpus {
        let id = g.pci_bus_id.as_deref().or(g.uuid.as_deref()).map(|id| format!(" id {id}")).unwrap_or_default();
        let number = if g.virtual_display {
            " - ".to_string()
        } else {
            card_number += 1;
            format!("#{}", card_number - 1)
        };
        println!(
            "GPU {}  {}  vram {} MiB (free {} MiB)  driver {}  cc {}  [{:?}]{}{}",
            number,
            g.name,
            g.vram_total_mib.map(|v| v.to_string()).unwrap_or("?".into()),
            g.vram_free_mib.map(|v| v.to_string()).unwrap_or("?".into()),
            g.driver_version.as_deref().unwrap_or("?"),
            g.compute_capability.as_deref().unwrap_or("?"),
            g.source,
            // A virtual display adapter is listed (a diagnostics reader needs to see it) but never counted as a card.
            if g.virtual_display { " (virtual display adapter)" } else { "" },
            // The identity two sources agree on, so two identical-looking cards still read as two different slots.
            id
        );
    }
    for v in &p.volumes {
        println!(
            "VOL  {}  {:<5} {:>9.1} GB free / {:>9.1} GB  {}  {}",
            v.mount,
            v.media_type.label(),
            v.free_bytes as f64 / 1e9,
            v.total_bytes as f64 / 1e9,
            v.filesystem.as_deref().unwrap_or(""),
            v.disk_model.as_deref().unwrap_or("")
        );
    }
    println!("probe: {} ms", p.probe_ms);
    for n in p.notes.iter().filter(|n| n.level != plinth_runtime::hardware::NoteLevel::Ok) {
        println!("note: {} {:?}: {}", n.field, n.level, n.detail);
    }
    Ok(exit::OK)
}

impl DownloadArgs {
    /// The library folder, once download has resolved it (flag, PLINTH_LIBRARY, or the app's library).
    fn lib_dir(&self) -> &PathBuf {
        self.library.as_ref().expect("download() resolves the library before anything reads it")
    }
}

pub fn download(mut args: DownloadArgs) -> CliResult {
    args.library = Some(crate::defaults::library(&args.library)?);
    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    rt.block_on(download_async(args))
}

async fn download_async(args: DownloadArgs) -> CliResult {
    let settings: Settings = match &args.settings {
        Some(p) => SettingsStore::at(p).load()?,
        None => SettingsStore::default_location().and_then(|s| s.load()).unwrap_or_default(),
    };
    let mut cfg = DownloaderConfig::from_settings(&settings);
    if !args.endpoints.is_empty() {
        cfg.endpoints = args.endpoints.iter().map(|e| e.trim_end_matches('/').to_string()).collect();
    }
    if !args.modelscope_endpoints.is_empty() {
        cfg.modelscope_endpoints = args.modelscope_endpoints.iter().map(|e| e.trim_end_matches('/').to_string()).collect();
        cfg.http.modelscope_token_origins = cfg.modelscope_endpoints.clone();
    }
    if let Some(m) = args.chunk_mib {
        cfg.chunk_size = m << 20;
    }
    if let Some(c) = args.concurrency {
        cfg.chunk_concurrency = c;
    }

    if args.dry_run {
        return download_dry_run(&args, &cfg).await;
    }

    let mut req = DownloadRequest::new(&args.repo, &args.file);
    req.revision = args.revision.clone();
    req.expected_sha256 = args.sha256.clone();
    if req.expected_sha256.is_none() {
        out::note("looking up size and sha256 ...");
        match lookup_file_in_sources(&cfg.http, &cfg.source_plan(), &args.repo, &args.revision, &args.file).await {
            Ok((r, kind)) => {
                out::note(format!("  {} bytes, sha256 {}  (via {} {})", r.size, r.sha256.as_deref().unwrap_or("none: not an LFS file, size check only"), kind.label(), r.endpoint));
                req.expected_size = Some(r.size);
                req.expected_sha256 = r.sha256;
            }
            Err(e) => out::note(format!("  lookup failed ({e}); continuing without a known size or hash")),
        }
    }

    let library = Library::open(args.lib_dir())?;
    let crash_after = args.crash_after;
    let exiting = Arc::new(AtomicBool::new(false));
    let last = std::sync::Mutex::new(std::time::Instant::now() - std::time::Duration::from_secs(5));
    let sink = Arc::new(FnSink(move |p: &TaskProgress| {
        let mut last = last.lock().unwrap();
        let interesting = p.state != TaskState::Downloading || last.elapsed().as_millis() >= 1000;
        if interesting {
            *last = std::time::Instant::now();
            let pct = if p.bytes_total > 0 { p.bytes_done as f64 * 100.0 / p.bytes_total as f64 } else { 0.0 };
            if out::json() {
                out::event_err(
                    "progress",
                    json!({
                        "state": format!("{:?}", p.state), "label": p.label, "percent": (pct * 10.0).round() / 10.0,
                        "bytes_done": p.bytes_done, "bytes_total": p.bytes_total, "rate_bps": p.rate_bps, "eta_secs": p.eta_secs,
                        "endpoint": p.endpoint, "message": p.message.as_ref().map(|m| m.english()),
                    }),
                );
            } else {
                eprintln!(
                    "[{:?}] {}  {:.1}%  {}/{} B  {:.2} MB/s  eta {}  via {}{}",
                    p.state,
                    p.label,
                    pct,
                    p.bytes_done,
                    p.bytes_total,
                    p.rate_bps as f64 / 1e6,
                    p.eta_secs.map(|s| format!("{s}s")).unwrap_or("-".into()),
                    p.endpoint.as_deref().unwrap_or("-"),
                    p.message.as_ref().map(|m| format!("  ({m})")).unwrap_or_default()
                );
            }
        }
        if let Some(limit) = crash_after {
            if p.state == TaskState::Downloading && p.bytes_done >= limit && !exiting.swap(true, Ordering::SeqCst) {
                eprintln!("--crash-after {limit}: exiting now without cleanup");
                std::process::exit(42);
            }
        }
    }));

    let dl = Downloader::new(library, cfg, sink)?;
    let o = dl.download(req).await?;
    let link_count = plinth_runtime::link_count(&o.blob);
    if out::json() {
        let mut v = serde_json::to_value(&o)?;
        v["repo"] = json!(args.repo);
        v["revision"] = json!(args.revision);
        v["file"] = json!(args.file);
        v["link_count"] = json!(link_count);
        out::print_json(v)?;
        return Ok(exit::OK);
    }
    println!(
        "{}  {}  {} bytes  sha256 {}  {}",
        match o.placement {
            DownloadPlacement::Stored => "stored",
            DownloadPlacement::AlreadyInStore => "already-in-store",
        },
        args.file,
        o.size,
        o.sha256,
        if o.verified { "(verified against the expected hash)" } else { "(hash computed, no expected hash known)" }
    );
    println!("  blob          {}", o.blob.display());
    println!("  model link    {}", o.materialized.display());
    println!("  resumed bytes {}", o.resumed_bytes);
    println!("  endpoint      {} ({})", o.endpoint.as_deref().unwrap_or("-"), o.source.as_deref().unwrap_or("asset"));
    for f in &o.failed_endpoints {
        println!("  failed        {f}");
    }
    if let Some(n) = link_count {
        println!("  link count    {n}");
    }
    println!("  elapsed       {} ms", o.elapsed_ms);
    Ok(exit::OK)
}

/// `--dry-run`: size and hash from the sources, then the guards. Nothing is created.
async fn download_dry_run(args: &DownloadArgs, cfg: &DownloaderConfig) -> CliResult {
    let (r, kind) = lookup_file_in_sources(&cfg.http, &cfg.source_plan(), &args.repo, &args.revision, &args.file).await?;
    let sha = args.sha256.clone().or(r.sha256.clone());
    // already in the store? read the index without opening (and so creating) the library
    let in_store = sha.as_deref().is_some_and(|h| {
        plinth_core::cas::Index::load(&args.lib_dir().join("store").join("index.json")).is_ok_and(|i| i.blobs.contains_key(h))
    });
    let would_write = if in_store { 0 } else { r.size };
    let guards = out::guards(args.lib_dir(), would_write, if in_store { 0 } else { cfg.space_reserve_bytes })?;
    let ok = guards["ok"].as_bool().unwrap_or(true);
    if out::json() {
        out::print_json(json!({
            "dry_run": true, "repo": args.repo, "revision": args.revision, "file": args.file, "library": args.lib_dir().display().to_string(),
            "bytes": r.size, "sha256": sha, "endpoint": r.endpoint, "source": kind.as_str(), "already_in_store": in_store,
            "would_write_bytes": would_write, "guards": guards,
        }))?;
    } else {
        println!("dry run: {} {} at {} (nothing is written)", args.repo, args.file, args.revision);
        println!("  size {} bytes ({:.2} GB), sha256 {}, via {} {}", r.size, r.size as f64 / 1e9, sha.as_deref().unwrap_or("none: not an LFS file"), kind.label(), r.endpoint);
        if in_store {
            println!("  already in the store: nothing would be downloaded");
        } else {
            println!("  would write {} bytes into {}", would_write, args.lib_dir().display());
        }
        println!("{}", out::guards_text(&guards));
        if !ok {
            println!("  the download would be refused");
        }
    }
    Ok(if ok { exit::OK } else { exit::CHECK_FAILED })
}

pub fn library(cmd: LibraryCommand) -> CliResult {
    match cmd {
        LibraryCommand::Import { folder, all, only, replace, library } => {
            if all && !only.is_empty() {
                return Err(out::usage("--all imports every model of the folder, --only picks some: pass one or the other"));
            }
            let library = crate::defaults::library(&library)?;
            let lib = Library::open(&library)?;
            let scan = lib.import_scan(&folder)?;
            if scan.candidates.is_empty() {
                if !only.is_empty() {
                    return Err(out::usage("no named model was found in this folder"));
                }
                // No weights anywhere in the folder: the one-model call says what it always said about it.
                return import_whole_folder(&lib, &folder, replace);
            }
            let keys: Vec<String> = if all {
                scan.ids()
            } else if !only.is_empty() {
                // A name that matches nothing is a usage error, before anything is imported.
                if let Err(e) = scan.pick(&only) {
                    return Err(out::usage(e.to_string()));
                }
                only
            } else if scan.candidates.len() == 1 {
                scan.ids()
            } else {
                // Several models and no choice: list them, import nothing.
                print_candidates(&folder, &scan);
                return Ok(exit::OK);
            };
            import_candidates(&lib, &folder, &scan, &keys, replace)
        }
        LibraryCommand::Remove { id, delete_source, yes, library } => {
            let library = crate::defaults::library(&library)?;
            let lib = Library::open(&library)?;
            let plan = lib.model_removal(&id, delete_source)?;
            // A removal that stops here still prints its plan: the only object on stdout.
            if plan.blocked.is_some() {
                if out::json() {
                    out::print_json(serde_json::to_value(&plan)?)?;
                } else {
                    print_removal_plan(&plan, delete_source);
                }
                let c = plan.blocked.clone().expect("blocked");
                return Err(Box::new(out::CliError::new(c, format!("{} is in use: stop the model first, then remove it", plan.model_dir.display()))));
            }
            if !yes {
                use std::io::IsTerminal;
                if !std::io::stdin().is_terminal() {
                    if out::json() {
                        out::print_json(serde_json::to_value(&plan)?)?;
                    } else {
                        print_removal_plan(&plan, delete_source);
                    }
                    return Err(out::check_failed("nothing can answer a confirmation here: pass --yes to remove the model (the plan above is what it would remove)"));
                }
                if out::json() {
                    // the plan goes to stderr as one line, so stdout stays the single result object
                    out::event_err("plan", serde_json::to_value(&plan)?);
                } else {
                    print_removal_plan(&plan, delete_source);
                    eprint!("Remove this model{}? [y/N] ", if delete_source { " and send its source files to the Recycle Bin" } else { "" });
                }
                let confirm = || -> std::io::Result<bool> {
                    let mut line = String::new();
                    std::io::stdin().read_line(&mut line)?;
                    Ok(matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"))
                };
                let confirmed = confirm()? && (!delete_source || plan.sources.is_empty() || {
                    eprint!("Send the listed source files to the Recycle Bin? [y/N] ");
                    confirm()?
                });
                if !confirmed {
                    if out::json() {
                        out::print_json(json!({ "removed": false, "cancelled": true, "plan": serde_json::to_value(&plan)? }))?;
                    } else {
                        println!("nothing was removed");
                    }
                    return Ok(exit::CANCELLED);
                }
            }
            let outcome = lib.remove_model_confirmed(&plan.id, delete_source, &plan.sources)?;
            let cleared = match plinth_runtime::settings::data_dir()
                .and_then(|d| plinth_runtime::settings::clear_model_references(&d, &outcome.plan.id))
            {
                Ok(cleared) => cleared,
                Err(e) => {
                    let warning = format!("the model was removed, but its saved choices could not be updated: {e}");
                    if out::json() {
                        out::event_err("warning", json!({ "message": warning }));
                    } else {
                        eprintln!("{warning}");
                    }
                    Vec::new()
                }
            };
            if out::json() {
                let mut v = serde_json::to_value(&outcome)?;
                if let Some(o) = v.as_object_mut() {
                    o.insert("removed".into(), json!(true));
                    o.insert("cleared".into(), json!(cleared));
                }
                out::print_json(v)?;
                return Ok(exit::OK);
            }
            println!("removed {}  ->  {}", plan.id, plan.model_dir.display());
            println!("recycled      {} files", outcome.recycled.len());
            println!("space freed   {} bytes", outcome.frees_now_bytes);
            if !cleared.is_empty() {
                println!("cleared       {} (it named this model)", cleared.join(", "));
            }
            Ok(exit::OK)
        }
    }
}

fn print_candidates(folder: &PathBuf, scan: &plinth_runtime::ImportScan) {
    if out::json() {
        let mut v = serde_json::to_value(scan).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.insert("folder".into(), json!(folder.display().to_string()));
            o.insert("imported".into(), json!([]));
        }
        let _ = out::print_json(v);
        return;
    }
    println!("{} holds {} models (nothing was imported yet):", folder.display(), scan.candidates.len());
    for c in &scan.candidates {
        let family = if c.family.is_empty() { String::new() } else { format!(" · {}", c.family) };
        println!("  {:<40} {:>4} files  {:>9.2} GB  {}{family}", c.id, c.file_count, c.bytes as f64 / 1e9, c.format.as_str());
    }
    println!("Import every one:  plinth library import {} --all", quoted(folder));
    println!("Import some:        plinth library import {} --only <name> [--only <name> ...]", quoted(folder));
}

fn quoted(p: &PathBuf) -> String {
    let s = p.display().to_string();
    if s.contains(' ') {
        format!("\"{s}\"")
    } else {
        s
    }
}

fn import_progress() -> impl plinth_runtime::ProgressSink {
    FnSink(|p: &TaskProgress| {
        if out::json() {
            if p.state == TaskState::Done {
                out::event_err("note", json!({ "message": p.message.as_ref().map(|m| m.english()).unwrap_or_default() }));
            } else if let Some(m) = &p.message {
                out::event_err("progress", json!({ "bytes_done": p.bytes_done, "bytes_total": p.bytes_total, "message": m.english() }));
            }
        } else if p.state == TaskState::Done {
            eprintln!("[done] {}", p.message.as_ref().map(|m| m.english()).unwrap_or_default());
        } else if let Some(m) = &p.message {
            eprintln!("[{}/{} B] {m}", p.bytes_done, p.bytes_total);
        }
    })
}

fn import_whole_folder(lib: &Library, folder: &PathBuf, replace: bool) -> CliResult {
    let sink = import_progress();
    let r = if replace { lib.import_folder_replacing(folder, &sink)? } else { lib.import_folder(folder, &sink)? };
    if out::json() {
        out::print_json(serde_json::to_value(&r)?)?;
        return Ok(exit::OK);
    }
    print_report(&r, true);
    Ok(exit::OK)
}

fn import_candidates(lib: &Library, folder: &PathBuf, scan: &plinth_runtime::ImportScan, keys: &[String], replace: bool) -> CliResult {
    let sink = import_progress();
    let reports = if replace { lib.import_selected_replacing(folder, keys, &sink)? } else { lib.import_selected(folder, keys, &sink)? };
    if out::json() {
        // One model from one folder: the report itself, as this command has always printed it.
        if scan.candidates.len() == 1 && reports.len() == 1 {
            out::print_json(serde_json::to_value(&reports[0])?)?;
            return Ok(exit::OK);
        }
        let mut v = serde_json::to_value(scan).unwrap_or_default();
        if let Some(o) = v.as_object_mut() {
            o.insert("folder".into(), json!(folder.display().to_string()));
            o.insert("imported".into(), serde_json::to_value(&reports)?);
        }
        out::print_json(v)?;
        return Ok(exit::OK);
    }
    let single = reports.len() == 1;
    for r in &reports {
        print_report(r, single);
    }
    if !single {
        println!("imported {} models into {}", reports.len(), lib.root().display());
    }
    Ok(exit::OK)
}

fn print_report(r: &plinth_runtime::ImportReport, verbose: bool) {
    if r.refreshed {
        println!("already in the library, record refreshed {}  ->  {}", r.source.display(), r.model_dir.display());
    } else {
        println!("imported {}  ->  {}", r.source.display(), r.model_dir.display());
    }
    if verbose {
        for f in &r.files {
            let how = match f.placement {
                ImportPlacement::Hardlinked => "hardlinked",
                ImportPlacement::AlreadyInStore => "already-in-store",
                ImportPlacement::ReferencedInPlace => "REFERENCED-IN-PLACE",
            };
            println!(
                "  {how:<18} {:>14} B  {}  sha256 {}  links={}",
                f.size,
                f.path,
                f.sha256,
                f.source_link_count.map(|n| n.to_string()).unwrap_or("?".into())
            );
            if let Some(n) = &f.note {
                println!("    {n}");
            }
        }
    }
    println!("manifest      {}", r.manifest_path.display());
    println!("bytes total   {}", r.bytes_total);
    println!("bytes linked  {}  (no copy)", r.bytes_linked);
    println!("bytes in place {}", r.bytes_referenced);
    println!("elapsed       {:.1} s", r.elapsed_ms as f64 / 1000.0);
}

fn en(c: &Option<plinth_core::msg::Coded>) -> String {
    c.as_ref().map(|c| c.english()).unwrap_or_default()
}

fn print_removal_plan(plan: &plinth_runtime::RemovalPlan, delete_source: bool) {
    println!("model         {}", plan.id);
    println!("in Plinth     {} files, {} bytes ({})", plan.library_files.len(), plan.library_bytes, plan.model_dir.display());
    println!("store blobs   {} blobs, {} bytes (only those no other model uses)", plan.blobs.len(), plan.blob_bytes);
    match &plan.source_folder {
        Some(f) => println!("sources       {} files, {} bytes in {} (the user's own files)", plan.sources.len(), plan.source_bytes, f.display()),
        None => println!("sources       none outside the library"),
    }
    if !plan.shared_sources.is_empty() {
        println!("shared        {} source files another model imports too: never deleted", plan.shared_sources.len());
    }
    println!("frees now     {} bytes", plan.frees_now_bytes);
    if delete_source {
        println!("after the bin {} bytes (once the Recycle Bin is emptied)", plan.frees_after_empty_bytes);
    }
    for s in &plan.sources {
        println!("  recycle     {:>14} B  {}", s.size, s.path.display());
    }
}
