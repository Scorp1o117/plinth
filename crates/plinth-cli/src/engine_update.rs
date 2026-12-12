//! `plinth engine check-updates | update | rollback`.
//!
//! Exit codes (the table of `plinth --help`): 0 done (or nothing to do), 1 error, 2 `--dry-run` found a guard or a problem that
//! would stop the update, 4 refused because the engine is running, 6 the update failed and the old build is still
//! active. A new build whose checksum only a download mirror vouches for is never installed by `update` (exit 6,
//! nothing downloaded); a build you got elsewhere goes in with `plinth engine import`.

use std::path::PathBuf;
use std::sync::Arc;

use clap::Args;
use plinth_engines::download::{DownloadRequest, Downloader, RuntimeDownloader};
use plinth_engines::update::{ChecksumTrust, EngineUpdateInfo, IssueState, UpdateOptions, UpdateOutcome, UpdateSupport, Updater};
use plinth_engines::{Backend, EngineId, Error, Progress};
use plinth_hub::compat::LlamaCppBuild;
use plinth_runtime::settings::{Settings, SettingsStore};

use crate::engines::{parse_word, progress, LibraryArgs};
use crate::out::{self, exit};
use serde_json::json;

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[derive(Args)]
pub struct CheckArgs {
    #[command(flatten)]
    lib: LibraryArgs,
    /// One engine only: llama_cpp, strata, polystrata or basalt. Default: all four.
    #[arg(long)]
    engine: Option<String>,
    /// Ask GitHub again even if the saved answer is younger than 24 hours.
    #[arg(long)]
    refresh: bool,
    /// Read settings (GitHub mirror order, proxy) from this file instead of the settings.json the desktop app uses.
    #[arg(long)]
    settings: Option<PathBuf>,
}

#[derive(Args)]
pub struct UpdateArgs {
    #[command(flatten)]
    lib: LibraryArgs,
    /// llama_cpp, strata, polystrata or basalt.
    engine: String,
    /// A build tag (b12971 or 12971) or a release (v1.1.1). Default: the latest release.
    #[arg(long)]
    to: Option<String>,
    /// cpu, vulkan, cuda12 or cuda13. Default: the backend of the build in use.
    #[arg(long)]
    backend: Option<String>,
    /// A small .gguf for the start-up test. Default: the smallest one the library lists, including a model imported
    /// from another volume (its weights stay in the folder the user keeps them in).
    #[arg(long)]
    smoke_model: Option<PathBuf>,
    /// Seconds to wait for the new build to start during the test.
    #[arg(long, default_value_t = 180)]
    smoke_timeout: u64,
    /// Ask GitHub again even if the saved answer is younger than 24 hours.
    #[arg(long)]
    refresh: bool,
    /// Ask GitHub what the update would be, check the guards (free space, PLINTH_MAX_NEW_BYTES) and print the size,
    /// without downloading or changing anything. Exit 2 when a guard or a problem would stop the update.
    #[arg(long)]
    dry_run: bool,
    #[arg(long)]
    settings: Option<PathBuf>,
    /// Keep every old build instead of deleting the ones older than the active and the previous one.
    #[arg(long)]
    no_prune: bool,
    /// For the proof only: damage the downloaded file before it is checked, to show that the old build stays.
    #[arg(long, hide = true)]
    test_corrupt_download: bool,
    /// For the proof only: make the start-up test of the new build fail, to show that the old build stays active.
    #[arg(long, hide = true)]
    test_fail_smoke: bool,
}

#[derive(Args)]
pub struct RollbackArgs {
    #[command(flatten)]
    lib: LibraryArgs,
    /// llama_cpp, strata, polystrata or basalt.
    engine: String,
}

fn settings(path: &Option<PathBuf>) -> Res<Settings> {
    Ok(match path {
        Some(p) => SettingsStore::at(p).load()?,
        None => SettingsStore::default_location().and_then(|s| s.load()).unwrap_or_default(),
    })
}

pub(crate) fn updater(lib: &LibraryArgs, settings_file: &Option<PathBuf>) -> Res<Updater> {
    let s = settings(settings_file)?;
    let mirrors = if std::env::var_os("PLINTH_NO_MIRROR").is_some() { vec![] } else { s.github_mirrors.clone() };
    Ok(Updater::new(lib.library()?, &mirrors, s.proxy.as_deref())?.with_compat_tag(LlamaCppBuild::pinned().tag.clone()))
}

fn mb(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2} GB", n as f64 / 1e9)
    } else {
        format!("{:.1} MB", n as f64 / 1e6)
    }
}

fn print_info(i: &EngineUpdateInfo) {
    let inst = match (&i.installed_version, i.installed_backend) {
        (Some(v), Some(b)) => format!("{v} ({})", b.as_str()),
        _ => "not installed".into(),
    };
    let latest = match (&i.latest_version, &i.latest_release) {
        (Some(v), Some(r)) => format!("{v} (release {r})"),
        (Some(v), None) => v.clone(),
        _ => "unknown".into(),
    };
    println!("{}", i.label);
    println!("  installed: {inst}{}", i.installed_release.as_ref().map(|r| format!("   pinned release {r}")).unwrap_or_default());
    println!("  latest:    {latest}{}", i.published_at.as_ref().map(|p| format!("   published {p}")).unwrap_or_default());
    if let Some(p) = &i.problem {
        println!("  problem:   {p}");
    }
    if let Some(u) = &i.release_notes_url {
        println!("  notes:     {u}");
    }
    if let Some(b) = i.download_bytes {
        let src = match i.checksum_trust {
            Some(ChecksumTrust::Pinned) => "; SHA-256 pinned in Plinth",
            Some(ChecksumTrust::SignedManifest) => "; SHA-256 from Plinth's signed engine list",
            Some(ChecksumTrust::GithubOfficial) => "; SHA-256 from github.com",
            Some(ChecksumTrust::MirrorOnly) => "; SHA-256 seen via a mirror only, the update asks the signed list and github.com itself and refuses without an answer",
            _ => "",
        };
        let published = if i.sha256_published { "GitHub publishes a SHA-256" } else { "no published SHA-256" };
        println!("  download:  {}   ({published}{src})", mb(b));
    }
    let state = match (i.support, i.update_available) {
        (_, _) if i.installed_version.is_none() && i.support != UpdateSupport::ManualImportOnly => "not installed",
        (UpdateSupport::ManualImportOnly, _) => "manual import only",
        (UpdateSupport::CheckOnly, true) => "newer release exists (check only, not installed automatically)",
        (UpdateSupport::CheckOnly, false) => "up to date with the pinned release",
        (UpdateSupport::Automatic, true) => "UPDATE AVAILABLE",
        (UpdateSupport::Automatic, false) => "up to date",
    };
    println!("  status:    {state}");
    if let Some(n) = &i.support_note {
        println!("  note:      {n}");
    }
    if let Some(c) = &i.compat_data {
        println!("  model list: {}{}", if c.older_than_latest { "OLDER than the new build. " } else { "" }, c.message);
    }
    for k in &i.known_issues {
        let tag = if k.state == IssueState::FixedUpstream { format!("[{} / {}]", k.badge_zh.clone().unwrap_or_default(), k.badge_en.clone().unwrap_or_default()) } else { "[open]".into() };
        println!("  issue {tag} {}", k.title);
        println!("      {}", k.plain);
        if let Some(c) = &k.cleared_by {
            println!("      cleared because {c}");
        }
    }
    if let Some(d) = &i.derived {
        println!("  prepared files ({}): {:?}. {}", d.what, d.status, d.detail);
    }
    if let Some(g) = &i.other_gpus {
        println!("  other cards: {g}");
    }
    if let Some(n) = &i.note {
        println!("  info:      {n}");
    }
    if let Some(p) = &i.previous_build {
        println!("  rollback:  build {p} is kept");
    }
}

pub fn check_updates(a: CheckArgs) -> Res<u8> {
    let u = updater(&a.lib, &a.settings)?;
    let list = match &a.engine {
        Some(e) => vec![u.check(parse_word::<EngineId>(e)?, a.refresh)],
        None => u.check_all(a.refresh),
    };
    let signed = u.signed_manifest();
    if out::json() {
        out::print_json(json!({
            "engines": list,
            // where a checksum may come from without api.github.com, and what the signed list said
            "signed_manifest": { "via": signed.via, "sequence": signed.doc.as_ref().map(|d| d.sequence), "problem": signed.problem.as_ref().map(|p| p.sentence()) },
        }))?;
    } else {
        for i in &list {
            print_info(i);
        }
        // One line about the signed list: on a blocked network it is the source that decides whether an update is
        // possible at all, so its state must not be a secret.
        println!("signed engine list: {}", match (&signed.via, &signed.problem) {
            (Some(via), _) => format!("accepted, from {via}"),
            (None, Some(p)) => p.sentence(),
            (None, None) => "not asked".into(),
        });
    }
    Ok(exit::OK)
}

/// For the proof: flips one byte of every downloaded file after the downloader has checked it.
struct CorruptingDownloader(RuntimeDownloader);

impl Downloader for CorruptingDownloader {
    fn download(&self, req: &DownloadRequest, sink: &dyn Progress) -> plinth_engines::Result<()> {
        self.0.download(req, sink)?;
        let mut bytes = std::fs::read(&req.dest).map_err(|source| Error::Io { path: req.dest.clone(), source })?;
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
        std::fs::write(&req.dest, bytes).map_err(|source| Error::Io { path: req.dest.clone(), source })?;
        eprintln!("  (test) damaged one byte of {}", req.dest.display());
        Ok(())
    }
}

fn parse_backend(b: &str) -> Res<Backend> {
    Ok(match b {
        "cpu" => Backend::Cpu,
        "vulkan" => Backend::Vulkan,
        "cuda12" => Backend::Cuda12,
        "cuda13" => Backend::Cuda13,
        o => return Err(out::usage(format!("unknown backend {o:?}; expected cpu, vulkan, cuda12 or cuda13"))),
    })
}

/// `--dry-run` of `update`: what the check says and what the guards say; nothing is downloaded or changed.
fn update_dry_run(a: &UpdateArgs, id: EngineId, u: &Updater) -> Res<u8> {
    let info = u.check(id, a.refresh);
    let would_write = if info.update_available { info.download_bytes.unwrap_or(0) } else { 0 };
    let guards = out::guards(a.lib.library()?.root(), would_write, crate::engines::DOWNLOAD_RESERVE)?;
    let guards_ok = guards["ok"].as_bool().unwrap_or(true);
    let ok = guards_ok && info.problem.is_none();
    if out::json() {
        out::print_json(json!({ "dry_run": true, "engine": id.as_str(), "to": a.to, "update_available": info.update_available, "info": info, "would_write_bytes": would_write, "guards": guards, "ok": ok }))?;
    } else {
        print_info(&info);
        println!("dry run: {}", if info.update_available { format!("would download {} (nothing is downloaded)", mb(would_write)) } else { "nothing to update".to_string() });
        if a.to.is_some() {
            println!("  --to picks another build: the size above is the latest release's");
        }
        println!("{}", out::guards_text(&guards));
        if !guards_ok {
            println!("  the update would be refused");
        }
    }
    Ok(if ok { exit::OK } else { exit::CHECK_FAILED })
}

pub fn update(a: UpdateArgs) -> Res<u8> {
    let id: EngineId = parse_word(&a.engine)?;
    let mut u = updater(&a.lib, &a.settings)?;
    if a.dry_run {
        return update_dry_run(&a, id, &u);
    }
    if a.test_corrupt_download {
        u = u.with_downloader(Arc::new(CorruptingDownloader(RuntimeDownloader::new(a.lib.library()?.root())?)));
    }
    let opts = UpdateOptions {
        to: a.to.clone(),
        backend: a.backend.as_deref().map(parse_backend).transpose()?,
        smoke_model: a.smoke_model.clone(),
        force_refresh: a.refresh,
        smoke_timeout: std::time::Duration::from_secs(a.smoke_timeout),
        prune_old: !a.no_prune,
        test_fail_smoke: a.test_fail_smoke,
        ..Default::default()
    };
    let rep = match u.update(id, &opts, &progress()) {
        Ok(r) => r,
        Err(e @ Error::AlreadyRunning { .. }) if !out::json() => {
            println!("{e}");
            return Ok(exit::BUSY);
        }
        Err(e) => return Err(e.into()),
    };
    if out::json() {
        out::print_json(serde_json::to_value(&rep)?)?;
    } else {
        println!("{}", rep.message);
        if let Some(d) = &rep.derived {
            println!("  prepared files ({}): {:?}. {}", d.what, d.status, d.detail);
        }
        if let Some(s) = &rep.smoke {
            for st in &s.steps {
                println!("  test {} {}: {}", if st.ok { "ok  " } else { "FAIL" }, st.name, st.detail.lines().next().unwrap_or(""));
            }
            if let Some(v) = &s.version_line {
                println!("  new build reports: {v}");
            }
        }
        if let Some(d) = &rep.log_dir {
            println!("  log: {}", d.display());
        }
        if let Some(t) = rep.checksum_trust {
            println!("  checksum source: {}", match t {
                ChecksumTrust::Pinned => "pinned in Plinth",
                ChecksumTrust::SignedManifest => "Plinth's signed engine list",
                ChecksumTrust::GithubOfficial => "github.com (official API)",
                ChecksumTrust::MirrorOnly => "a download mirror only (NOT verified against GitHub)",
                ChecksumTrust::Missing => "none",
            });
        }
        for p in &rep.pruned {
            println!("  removed old build {} ({})", p.folder, mb(p.bytes));
        }
        if rep.reclaimed_bytes > 0 {
            println!("  reclaimed {}", mb(rep.reclaimed_bytes));
        }
        println!("  took {:.1}s, downloaded {}", rep.elapsed_ms as f64 / 1000.0, mb(rep.downloaded_bytes));
    }
    Ok(match rep.outcome {
        UpdateOutcome::Failed => exit::UPDATE_FAILED,
        _ => exit::OK,
    })
}

pub fn rollback(a: RollbackArgs) -> Res<u8> {
    let id: EngineId = parse_word(&a.engine)?;
    let u = Updater::new(a.lib.library()?, &[], None)?;
    match u.rollback(id, false) {
        Ok(r) => {
            if out::json() {
                out::print_json(serde_json::to_value(&r)?)?;
            } else {
                println!("{}", r.message);
            }
            Ok(exit::OK)
        }
        Err(e @ Error::AlreadyRunning { .. }) if !out::json() => {
            println!("{e}");
            Ok(exit::BUSY)
        }
        Err(e) => Err(e.into()),
    }
}
