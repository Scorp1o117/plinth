//! `plinth cache`: what a library keeps that can be deleted (issue #201, item 3b).
//!
//! `scan` lists, read-only, the installer archives an engine install or update left in `downloads/` and the run folders
//! under `runs/` older than the newest N (`--keep`, 20 by default). `clean` deletes exactly what `scan` lists, and only
//! with `--confirm`. The rules of what is never listed live in [`plinth_engines::cache`], next to the rest of the library
//! layout: no `.part` or `.part.json` file, nothing in `quarantine/`, nothing another program has open, no run an
//! instance record says is running and never the newest `--keep` runs.
//!
//! This does not repeat the app's cache page: that one deletes unreferenced store blobs and unfinished derived folders,
//! and neither is touched here.

use std::path::PathBuf;

use clap::{Args, Subcommand};
use plinth_core::msg::{Code, Coded};
use plinth_engines::cache::{self, Item, Plan, Refusal};
use serde_json::json;

use crate::out::{self, exit};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The commands of `plinth cache`.
#[derive(Subcommand)]
pub enum CacheCommand {
    /// List what a cleanup would delete: installer archives left in downloads/ and run folders older than the newest N. Deletes nothing.
    #[command(after_long_help = "Example:\n  plinth cache scan --json\n  plinth cache scan --keep 5 --library D:\\Plinth --json\n\
Nothing is written or deleted: `plinth cache clean --confirm` deletes exactly what this lists.")]
    Scan(PlanArgs),
    /// Delete exactly what `cache scan` lists. Without --confirm nothing is deleted (exit 2).
    #[command(after_long_help = "Example:\n  plinth cache clean --confirm --json\n\
The newest --keep run folders, a run an instance record says is running, `.part` files and quarantine/ are never\n\
deleted. On Windows a file another program has open is never deleted either (an install unpacking its archive, a live\n\
run's log); on Linux and elsewhere that check cannot answer, so a run is protected by its instance record and by the\n\
newest --keep rule alone. Run `plinth cache scan` first to see the list.")]
    Clean(CleanArgs),
}

/// The flags `scan` and `clean` share.
#[derive(Args)]
pub struct PlanArgs {
    /// How many of the newest run folders to keep. The newest run is never listed, so the smallest value is 1.
    #[arg(long, default_value_t = 20, value_parser = clap::value_parser!(u32).range(1..))]
    keep: u32,
    /// Library root. Also read from PLINTH_LIBRARY; default: the library the Plinth app uses.
    #[arg(long, env = "PLINTH_LIBRARY")]
    library: Option<PathBuf>,
}

#[derive(Args)]
pub struct CleanArgs {
    /// Delete what the scan lists. Without it nothing is deleted and the exit code is 2.
    #[arg(long)]
    confirm: bool,
    #[command(flatten)]
    plan: PlanArgs,
}

pub fn run(cmd: CacheCommand) -> Res<u8> {
    match cmd {
        CacheCommand::Scan(args) => scan(args),
        CacheCommand::Clean(args) => clean(args),
    }
}

fn scan(args: PlanArgs) -> Res<u8> {
    let library = crate::defaults::library(&args.library)?;
    let plan = cache::scan(&library, args.keep as usize);
    if out::json() {
        out::print_json(plan_json(&plan))?;
        return Ok(exit::OK);
    }
    print_plan(&plan);
    Ok(exit::OK)
}

fn clean(args: CleanArgs) -> Res<u8> {
    let library = crate::defaults::library(&args.plan.library)?;
    let outcome = match cache::clean(&library, args.plan.keep as usize, args.confirm) {
        Ok(o) => o,
        Err(Refusal::NeedsConfirm) => {
            return Err(Box::new(out::CliError::new(
                Coded::new(Code::CacheNeedsConfirm),
                "nothing was deleted: a cleanup deletes only what you confirm with --confirm (run `plinth cache scan` to see the list)",
            )
            .with_exit(exit::CHECK_FAILED)))
        }
    };
    let failed = !outcome.failed.is_empty();
    if out::json() {
        out::print_json(json!({
            "library": library.display().to_string(),
            "keep": args.plan.keep,
            "deleted": {
                "archives": outcome.archives_removed,
                "archive_bytes": outcome.archive_bytes,
                "runs": outcome.runs_removed,
                "run_bytes": outcome.run_bytes,
            },
            "freed_bytes": outcome.bytes(),
            "failed": outcome.failed.iter().map(|f| json!({ "path": f.path.display().to_string(), "reason": f.reason })).collect::<Vec<_>>(),
        }))?;
        return Ok(if failed { exit::ERROR } else { exit::OK });
    }
    println!(
        "deleted {} and {}: {} freed",
        count(outcome.archives_removed, "archive"),
        count(outcome.runs_removed, "run folder"),
        size(outcome.bytes())
    );
    if outcome.bytes() == 0 && outcome.failed.is_empty() {
        println!("nothing was left to delete");
    }
    for f in &outcome.failed {
        println!("  could not delete {}: {}", f.path.display(), f.reason);
    }
    Ok(if failed { exit::ERROR } else { exit::OK })
}

fn plan_json(plan: &Plan) -> serde_json::Value {
    json!({
        "library": plan.root.display().to_string(),
        "keep": plan.keep,
        "scan": true,
        "writes_nothing": true,
        "deletable_bytes": plan.bytes(),
        "archives": { "count": plan.archives.len(), "bytes": plan.archive_bytes(), "items": items(&plan.archives) },
        "runs": { "count": plan.runs.len(), "bytes": plan.run_bytes(), "items": items(&plan.runs) },
        "runs_in_use": plan.runs_in_use,
        "unfinished_downloads": plan.unfinished_downloads,
    })
}

fn items(list: &[Item]) -> Vec<serde_json::Value> {
    list.iter().map(|i| json!({ "path": i.path.display().to_string(), "bytes": i.bytes })).collect()
}

fn print_plan(plan: &Plan) {
    println!("library   {}", plan.root.display());
    println!("archives  {} in downloads/, {}", count(plan.archives.len(), "leftover"), size(plan.archive_bytes()));
    for a in &plan.archives {
        println!("  {:>10}  {}", size(a.bytes), a.path.display());
    }
    println!("runs      {} older than the newest {}, {}", count(plan.runs.len(), "folder"), plan.keep, size(plan.run_bytes()));
    for r in &plan.runs {
        println!("  {:>10}  {}", size(r.bytes), r.path.display());
    }
    if plan.runs_in_use > 0 {
        println!("kept      {}: an instance record or an open log says the run is alive", count(plan.runs_in_use, "run folder"),);
    }
    if !plan.unfinished_downloads.is_empty() {
        println!("unfinished downloads (never deleted): {}", plan.unfinished_downloads.join(", "));
    }
    if plan.is_empty() {
        println!("\nnothing to clean up");
    } else {
        println!("\n{} would be freed. Nothing was deleted: `plinth cache clean --confirm` deletes exactly this.", size(plan.bytes()));
    }
}

/// `1 archive` / `2 archives`.
fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// A size for a person: `512 B`, `630.5 MB`, `1.2 GB`.
fn size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{bytes} B")
    }
}
