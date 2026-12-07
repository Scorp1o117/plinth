//! New MTP weights for an SF117 GGUF shard 1 (limits audit item 112): is this file the old shard, and the small `BPDELTA1` patch
//! that upgrades it in place of a full re-download.
//!
//! Official `Qwen/Qwen4-35B-A3B` changed its MTP weights on 2026-12-07 (commit `e45bb952`): only `mtp.*` / `blk.40.*` changed, the
//! L0-L39 weights and the file size are byte-identical. Every tier of `SC117/Qwen4-35B-A3B-abliterated-UD-GGUF` and
//! `SC117/Qwen4-35B-A3B-abliterated-GSQ-RCO-GGUF` therefore gets a new shard 1 plus a 0.4-0.9 GB patch (`mtp_patch/<TIER>-mtp-….bin`)
//! that rebuilds the new shard from the old one. This module holds the pinned table of those coordinates ([`TIERS`]), the cheap
//! detection ([`check`], [`check_hashed`]) and the upgrade ([`plan`], [`upgrade`], [`recover`]).
//!
//! **Detection is cheap first.** A file is a candidate only when its name and size are a pinned tier's shard 1. It is confirmed old
//! only when Plinth's recorded SHA-256 for that very file (path, size, modification time; see [`crate::model_digest`]) is the old
//! shard's; the new hash means up to date; any other hash means it is not ours (a user's own edit is never offered a patch). A
//! candidate without a valid record is [`State::Unknown`] until [`check_hashed`] streams it once (cancellable, with progress, and
//! never while an engine has it open - see [`in_use`]).
//!
//! **The upgrade never touches a file it cannot verify.** The patch is downloaded with the library's own resumable downloader and
//! charged to `PLINTH_MAX_NEW_BYTES` like any other write. The safe route (default) writes the patched file to a temp file next to
//! the original, checks the output hash and replaces the original in one atomic rename, so a failure leaves the original untouched.
//! The in-place route (only when there is no room for a second copy) first saves the original bytes of every patched range to a
//! journal next to the file, fsyncs it, then patches in place and verifies; a failure, a cancel or a crash is undone from the
//! journal by [`recover`], which restores the old bytes and checks them.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::bpdelta as bpd;
use crate::bpdelta::{Limits, PatchHeader, Record};
use crate::download::{DownloadRequest, Downloader};
use crate::error::{Error, IoContext, Result};
use crate::library::Library;
use crate::model_digest;
use plinth_runtime::budget::{Budget, Deleted, Tally};

/// One pinned tier: the shard 1 of a GGUF repository, its old and new MTP digests, and the patch between them.
#[derive(Debug, Clone, Copy)]
pub struct Pinned {
    /// The tier label the repository uses, e.g. `UD-Q4_K_XL` or `Q8_0`.
    pub tier: &'static str,
    /// The repository that publishes the shard and the patch (`owner/name`).
    pub repo: &'static str,
    /// The commit the shard and the patch are pinned to (never a branch: a re-upload would change what a patch applies to).
    pub revision: &'static str,
    /// The shard 1 file name in the repository (the file the user already has).
    pub file: &'static str,
    /// Its size in bytes: the same before and after the MTP update.
    pub size: u64,
    /// SHA-256 of the shard before the MTP update (what [`State::Old`] matches).
    pub old_sha256: &'static str,
    /// SHA-256 of the shard after it (the patch's output, and what [`State::UpToDate`] matches).
    pub new_sha256: &'static str,
    /// The patch's path in the repository (`mtp_patch/<TIER>-mtp-….bin`).
    pub patch_path: &'static str,
    pub patch_size: u64,
    pub patch_sha256: &'static str,
}

/// The pinned tiers.
///
/// coordinates from Gemini酱, filled when the 11 tiers are verified on HF: 9 tiers of
/// `SC117/Qwen4-35B-A3B-abliterated-UD-GGUF` and 2 of `SC117/Qwen4-35B-A3B-abliterated-GSQ-RCO-GGUF`, one entry each with the
/// repository, the shard 1 file name and size, the old and new SHA-256, and the patch path, size and SHA-256. Filling it is a
/// data-only change: nothing else in Plinth names a tier.
pub const TIERS: &[Pinned] = &[];

/// The tier with this shard 1 file name and size, if any (the name's last path part, compared without case; the size exactly).
pub fn matching(file_name: &str, size: u64) -> Option<&'static Pinned> {
    matching_in(TIERS, file_name, size)
}

fn matching_in(tiers: &'static [Pinned], file_name: &str, size: u64) -> Option<&'static Pinned> {
    let base = base_name(file_name);
    tiers.iter().find(|p| p.size == size && base_name(p.file).eq_ignore_ascii_case(base))
}

/// The tier with this label (`UD-Q4_K_XL`), for a caller that names one directly.
pub fn tier(label: &str) -> Option<&'static Pinned> {
    TIERS.iter().find(|p| p.tier.eq_ignore_ascii_case(label))
}

fn base_name(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

/// What a local shard 1 is, as far as Plinth can tell without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Not the shard 1 of any pinned tier (by name and size): say nothing about it.
    NotOurs,
    /// The pinned shard 1, but Plinth has no valid digest for it yet: [`check_hashed`] reads it once.
    Unknown,
    /// The pinned shard 1 with the new MTP weights already in it.
    UpToDate,
    /// The pinned shard 1 with the old MTP weights: the patch upgrades it.
    Old,
}

/// The result of [`check`] / [`check_hashed`] for one file.
#[derive(Debug, Clone)]
pub struct Check {
    pub state: State,
    pub tier: Option<&'static Pinned>,
    /// Plinth's digest for the file as it is now, when it has one.
    pub digest: Option<String>,
    pub size: u64,
}

impl Check {
    pub fn json(&self) -> serde_json::Value {
        let tier = self.tier;
        serde_json::json!({
            "state": self.state,
            "digest": self.digest,
            "size_bytes": self.size,
            "tier": tier.map(|p| p.tier),
            "repo": tier.map(|p| p.repo),
            "file": tier.map(|p| p.file),
            "patch_bytes": tier.map(|p| p.patch_size),
            "patch_sha256": tier.map(|p| p.patch_sha256),
            "old_sha256": tier.map(|p| p.old_sha256),
            "new_sha256": tier.map(|p| p.new_sha256),
        })
    }
}

/// The cheap check: name and size against the table, then the recorded digest. Reads no file contents.
pub fn check(lib: &Library, path: &Path) -> Result<Check> {
    check_in(TIERS, lib, path)
}

fn check_in(tiers: &'static [Pinned], lib: &Library, path: &Path) -> Result<Check> {
    let size = std::fs::metadata(path).at(path)?.len();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(tier) = matching_in(tiers, &name, size) else {
        return Ok(Check { state: State::NotOurs, tier: None, digest: None, size });
    };
    let digest = model_digest::known(lib, path);
    let state = match digest.as_deref() {
        None => State::Unknown,
        Some(d) if d.eq_ignore_ascii_case(tier.old_sha256) => State::Old,
        Some(d) if d.eq_ignore_ascii_case(tier.new_sha256) => State::UpToDate,
        Some(_) => State::NotOurs,
    };
    Ok(Check { state, tier: Some(tier), digest, size })
}

/// [`check`], and when the file is a candidate Plinth has no valid digest for, read it once (`hash mtp shard`, cancellable, with
/// progress) and remember the result. A digest that is already recorded is never computed again: the record only applies while the
/// file's size and modification time stay the same.
pub fn check_hashed(lib: &Library, path: &Path, sink: &dyn Progress) -> Result<Check> {
    check_hashed_in(TIERS, lib, path, sink)
}

pub(crate) fn check_hashed_in(tiers: &'static [Pinned], lib: &Library, path: &Path, sink: &dyn Progress) -> Result<Check> {
    let first = check_in(tiers, lib, path)?;
    if first.state != State::Unknown {
        return Ok(first);
    }
    let tier = first.tier.expect("a candidate names a tier");
    let digest = model_digest::ensure(lib, "mtp shard", path, sink)?;
    let state = if digest.eq_ignore_ascii_case(tier.old_sha256) {
        State::Old
    } else if digest.eq_ignore_ascii_case(tier.new_sha256) {
        State::UpToDate
    } else {
        State::NotOurs
    };
    Ok(Check { state, tier: Some(tier), digest: Some(digest), size: first.size })
}

/// How the patch is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Write the patched file beside the original, verify it, then replace the original in one atomic rename (the default).
    Safe,
    /// Save the original bytes of every patched range to a journal, then patch the file in place (only when a second copy does not
    /// fit; the journal is what a failure or a crash is restored from).
    InPlace,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Safe => "safe",
            Mode::InPlace => "in-place",
        }
    }
}

/// What an upgrade of one file would download and write, and the mode the space allows.
#[derive(Debug, Clone)]
pub struct Plan {
    pub path: PathBuf,
    pub tier: &'static Pinned,
    /// The mode this plan would run in (safe unless a second copy does not fit).
    pub mode: Mode,
    pub shard_bytes: u64,
    pub patch_bytes: u64,
    /// Free space on the file's volume now.
    pub free_bytes: u64,
    /// What the chosen mode needs free before it starts: the patched copy plus the patch for the safe route, twice the patch for
    /// the in-place route (the patch file and its journal).
    pub needs_bytes: u64,
    /// There is room for the in-place route (it is offered when the safe one does not fit).
    pub in_place_available: bool,
    pub safe_available: bool,
}

impl Plan {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.to_string_lossy(),
            "tier": self.tier.tier,
            "repo": self.tier.repo,
            "patch_path": self.tier.patch_path,
            "patch_bytes": self.patch_bytes,
            "patch_sha256": self.tier.patch_sha256,
            "shard_bytes": self.shard_bytes,
            "mode": self.mode,
            "free_bytes": self.free_bytes,
            "needs_bytes": self.needs_bytes,
            "safe_needs_bytes": safe_needs(self.shard_bytes, self.patch_bytes),
            "in_place_needs_bytes": in_place_needs(self.patch_bytes),
            "safe_available": self.safe_available,
            "in_place_available": self.in_place_available,
        })
    }
}

/// What the safe route needs free: the patched copy and the patch file beside it.
pub fn safe_needs(shard_bytes: u64, patch_bytes: u64) -> u64 {
    shard_bytes.saturating_add(patch_bytes)
}

/// What the in-place route needs free: the patch file and the journal that holds the bytes it replaces.
pub fn in_place_needs(patch_bytes: u64) -> u64 {
    patch_bytes.saturating_mul(2)
}

/// What an upgrade of `path` would do. `prefer_in_place` asks for the in-place route when it fits. Refuses when the file is not the
/// old shard (by [`check`]: it must have a recorded digest, so a dry run hashes nothing).
pub fn plan(lib: &Library, path: &Path, prefer_in_place: bool) -> Result<Plan> {
    plan_in(TIERS, lib, path, prefer_in_place, None)
}

/// [`plan`] with the tier table and a fixed free-space reading (tests).
pub(crate) fn plan_in(tiers: &'static [Pinned], lib: &Library, path: &Path, prefer_in_place: bool, free_override: Option<u64>) -> Result<Plan> {
    let c = check_in(tiers, lib, path)?;
    plan_for(&c, path, prefer_in_place, free_override)
}

/// [`plan`] for a check that was already made (the upgrade reuses the one it hashed for).
pub(crate) fn plan_for(c: &Check, path: &Path, prefer_in_place: bool, free_override: Option<u64>) -> Result<Plan> {
    let Some(tier) = c.tier else {
        return Err(Error::Unsupported(format!(
            "{} is not the shard 1 of a tier Plinth knows the MTP patch for, so there is nothing to upgrade.",
            path.display()
        )));
    };
    match c.state {
        State::Old => {}
        State::UpToDate => {
            return Err(Error::Unsupported(format!("{} already has the new MTP weights; there is nothing to upgrade.", path.display())))
        }
        State::Unknown => {
            return Err(Error::Unsupported(format!(
                "Plinth has no valid SHA-256 for {} yet, so it cannot tell whether the MTP patch applies. Run `plinth models mtp-check --hash` (or open the model in the app) first.",
                path.display()
            )))
        }
        State::NotOurs => {
            return Err(Error::Unsupported(format!(
                "{} has a SHA-256 that is neither the old nor the new shard of {}: it is not the file this patch applies to, and it is left alone.",
                path.display(),
                tier.tier
            )))
        }
    }
    let dir = path.parent().unwrap_or(Path::new("."));
    let free = match free_override {
        Some(f) => f,
        None => fs4::available_space(dir).map_err(|e| Error::Io { path: dir.to_path_buf(), source: e })?,
    };
    let safe = safe_needs(tier.size, tier.patch_size);
    let in_place = in_place_needs(tier.patch_size);
    let safe_available = free >= safe;
    let in_place_available = free >= in_place;
    let mode = if prefer_in_place {
        Mode::InPlace
    } else if safe_available {
        Mode::Safe
    } else {
        Mode::InPlace
    };
    let needs_bytes = match mode {
        Mode::Safe => safe,
        Mode::InPlace => in_place,
    };
    if !in_place_available {
        return Err(Error::Unsupported(format!(
            "The upgrade needs {} free next to {} (the patch and its journal; the safe route needs {} for a second copy), and {:.1} GB is free. Free some space and try again.",
            gb(in_place),
            path.display(),
            gb(safe),
            free as f64 / 1e9
        )));
    }
    Ok(Plan { path: path.to_path_buf(), tier, mode, shard_bytes: tier.size, patch_bytes: tier.patch_size, free_bytes: free, needs_bytes, in_place_available, safe_available })
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// The journal of an in-place upgrade of `path`: `<file>.mtp-journal`, beside it (same volume, so a restore is a seek and a write).
pub fn journal_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "model.gguf".into());
    name.push(".mtp-journal");
    path.with_file_name(name)
}

/// `MTPJRNL1`: 8 magic + 32 source SHA-256 + 32 output SHA-256 + 8 file size + 8 range count.
const JOURNAL_MAGIC: &[u8; 8] = b"MTPJRNL1";
const JOURNAL_HEADER: u64 = 88;

/// What an upgrade did.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub path: PathBuf,
    pub tier: &'static str,
    pub mode: Mode,
    pub shard_bytes: u64,
    pub patch_bytes: u64,
    /// The old bytes restored from a journal before the upgrade started (a crash of an earlier run).
    pub recovered: bool,
    pub seconds: f64,
}

impl Outcome {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.to_string_lossy(), "tier": self.tier, "mode": self.mode, "shard_bytes": self.shard_bytes,
            "patch_bytes": self.patch_bytes, "recovered": self.recovered, "seconds": self.seconds,
        })
    }
}

/// Upgrades the shard 1 at `path` with the pinned patch: download it (charged to the library's ledger), verify it and the header,
/// apply it in `mode`, verify the result and record the new digest. Refuses when another program has the file open ([`in_use`]),
/// when the file is not the old shard, and when the chosen mode does not fit the free space (see [`plan`]). A failure leaves the
/// original as it was: the safe route writes and verifies a second copy first, and the in-place route is restored from its journal.
pub fn upgrade(lib: &Library, path: &Path, mode: Mode, downloader: &dyn Downloader, sink: &dyn Progress) -> Result<Outcome> {
    upgrade_in(TIERS, lib, path, mode, lib.budget()?, downloader, sink)
}

/// [`upgrade`] with the tier table and the disk budget given instead of read from the environment (tests, and a caller that
/// already holds the ledger).
pub(crate) fn upgrade_in(
    tiers: &'static [Pinned],
    lib: &Library,
    path: &Path,
    mode: Mode,
    budget: Option<Budget>,
    downloader: &dyn Downloader,
    sink: &dyn Progress,
) -> Result<Outcome> {
    let started = Instant::now();
    // A journal left by a crash of an earlier run: restore it first, so the file is the old shard again.
    let recovered = recover(lib, path, sink)?.is_some();
    if let Some(why) = in_use(path) {
        return Err(Error::Unsupported(why));
    }
    let c = check_hashed_in(tiers, lib, path, sink)?;
    let Some(tier) = c.tier else {
        return Err(Error::Unsupported(format!("{} is not a shard 1 Plinth knows an MTP patch for.", path.display())));
    };
    match c.state {
        State::Old => {}
        State::UpToDate => return Err(Error::Unsupported(format!("{} already has the new MTP weights.", path.display()))),
        State::Unknown => return Err(Error::Unsupported(format!("Plinth could not establish the SHA-256 of {}.", path.display()))),
        State::NotOurs => {
            return Err(Error::Unsupported(format!(
                "{} is neither the old nor the new shard of {}: it is left alone.",
                path.display(),
                tier.tier
            )))
        }
    }
    let p = plan_for(&c, path, mode == Mode::InPlace, None)?;
    if p.mode != mode {
        return Err(Error::Unsupported(format!(
            "The {} route needs {} free next to the model and only {:.1} GB is free. {}",
            mode.as_str(),
            gb(p.needs_bytes),
            p.free_bytes as f64 / 1e9,
            if p.in_place_available { "The in-place route fits." } else { "Free some space and try again." }
        )));
    }

    // The patch, through the library's own resumable downloader: it is charged to PLINTH_MAX_NEW_BYTES as it is written, verified
    // against the pinned SHA-256, and kept when the upgrade fails so a retry does not download it again.
    let patch = patch_file(lib, tier);
    if let Some(dir) = patch.parent() {
        std::fs::create_dir_all(dir).at(dir)?;
    }
    let urls = crate::basalt::native_pack::public_urls(tier.patch_path, tier.revision, tier.repo);
    downloader.download(
        &DownloadRequest { urls, dest: patch.clone(), expected_sha256: tier.patch_sha256.to_string(), expected_size: tier.patch_size },
        sink,
    )?;

    let applied = match mode {
        Mode::Safe => apply_safe(path, &patch, tier, budget.clone(), sink),
        Mode::InPlace => patch_in_place(path, &patch, tier, budget.clone(), sink),
    };
    applied?;

    // The patch is no longer needed. Its bytes leave the disk, so the ledger gives back what it charged for it (and only that).
    if std::fs::remove_file(&patch).is_ok() {
        if let Some(b) = &budget {
            let deleted = Deleted { path: patch.clone(), freed: tier.patch_size };
            let _ = b.give_back_deleted(&[deleted], "the MTP patch was deleted once it was applied");
        }
    }
    model_digest::record(lib, path, tier.new_sha256, model_digest::Origin::Patch)?;
    Ok(Outcome {
        path: path.to_path_buf(),
        tier: tier.tier,
        mode,
        shard_bytes: tier.size,
        patch_bytes: tier.patch_size,
        recovered,
        seconds: started.elapsed().as_secs_f64(),
    })
}

/// Where the pinned patch is downloaded: `<library>/downloads/mtp-<first 16 of its SHA-256>.bin` (one name per patch, so a retry
/// resumes the same part file).
pub fn patch_file(lib: &Library, tier: &Pinned) -> PathBuf {
    lib.downloads_dir().join(format!("mtp-{}.bin", &tier.patch_sha256[..16.min(tier.patch_sha256.len())]))
}

/// The safe route: patch into a temp file next to the original, verify it, then replace the original in one atomic rename. A failure
/// leaves the original as it was and removes the temp file.
fn apply_safe(path: &Path, patch: &Path, tier: &Pinned, budget: Option<Budget>, sink: &dyn Progress) -> Result<()> {
    let tmp = temp_path(path);
    let limits = Limits::capped(tier.size).with_budget(budget.clone());
    let r = bpd::apply(path, patch, &tmp, tier.new_sha256, Some(tier.old_sha256), &limits, sink);
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(bpd::partial_path(&tmp));
        return Err(e);
    }
    if let Err(e) = replace_file(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    // The bytes the applier charged on the temp file are now the model file, so the record follows it (the old copy is gone).
    if let Some(b) = &budget {
        let _ = b.rename_charged(&tmp, path);
    }
    Ok(())
}

/// The temp file the safe route writes: `<file>.mtp-new` beside the original (same volume, so the replace is one rename).
pub fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "model.gguf".into());
    name.push(".mtp-new");
    path.with_file_name(name)
}

/// Replaces `to` with `from` in one operation: `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING` on Windows, `rename` elsewhere.
fn replace_file(from: &Path, to: &Path) -> Result<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
        let wide = |p: &Path| -> Vec<u16> { p.as_os_str().to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect() };
        let (a, b) = (wide(from), wide(to));
        let ok = unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
        if ok == 0 {
            return Err(Error::Io { path: to.to_path_buf(), source: std::io::Error::last_os_error() });
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        crate::fsretry::rename(from, to).map_err(|source| Error::Io { path: to.to_path_buf(), source })
    }
}

/// `Some(sentence)` when another program has `path` open in a way that would make patching it unsafe: the model is loaded by an
/// engine (llama.cpp keeps the file open for its whole life) or another program holds it. On Windows this is a read handle that
/// shares nothing; a handle that allows reading is enough to prove it is open.
pub fn in_use(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        match OpenOptions::new().read(true).share_mode(0).open(path) {
            Ok(_) => None,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(format!(
                "{} is open by another program (an engine that runs it, or a download). Stop it first: the MTP upgrade never patches a file that is in use.",
                path.display()
            )),
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

/// One restored file: the journal of an in-place upgrade that did not finish was replayed, and the file is the old shard again.
#[derive(Debug, Clone)]
pub struct Recovery {
    pub path: PathBuf,
    pub journal: PathBuf,
    pub bytes: u64,
    /// The digest the restored file was verified to have (the journal's source hash).
    pub sha256: String,
}

/// Undoes an unfinished in-place upgrade of `path`: when `<file>.mtp-journal` exists, its original bytes are written back, the file
/// is hashed, and only a file that is the old shard again (the journal's source hash) gets its journal removed. `Ok(None)` when
/// there is no journal. A file that does not hash to the journal's source is left as it is and the journal is kept: nothing is
/// deleted that could not be verified.
pub fn recover(lib: &Library, path: &Path, sink: &dyn Progress) -> Result<Option<Recovery>> {
    let journal = journal_path(path);
    if !journal.is_file() {
        return Ok(None);
    }
    let (header, ranges) = read_journal(&journal, path)?;
    restore_from_journal(path, &journal, &ranges, sink)?;
    let sha = hash_file(path, sink)?;
    if !sha.eq_ignore_ascii_case(&header.src_sha256) {
        return Err(Error::Unsupported(format!(
            "The journal of {} was replayed, but the file hashes to {sha} instead of the old shard {}; the journal is kept at {}. Check the file before using it.",
            path.display(),
            header.src_sha256,
            journal.display()
        )));
    }
    let freed = std::fs::metadata(&journal).map(|m| m.len()).unwrap_or(0);
    std::fs::remove_file(&journal).at(&journal)?;
    if let Some(b) = lib.budget()? {
        let _ = b.give_back_deleted(&[Deleted { path: journal.clone(), freed }], "the MTP journal was replayed and deleted");
    }
    model_digest::record(lib, path, &sha, model_digest::Origin::Local)?;
    Ok(Some(Recovery { path: path.to_path_buf(), journal, bytes: ranges.iter().map(|r| r.length).sum(), sha256: sha }))
}

/// The model files of this library with an unfinished in-place upgrade (a `*.mtp-journal` beside them), for a start-up recovery.
/// Only `<library>/models` is walked: a journal can only sit beside a model file, because only a model file is ever patched, and the
/// library's other folders (the store, downloads, derived packs) are never scanned.
pub fn pending_journals(lib: &Library) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    if depth < 8 && !e.file_name().to_string_lossy().starts_with('.') {
                        walk(&p, depth + 1, out);
                    }
                }
                Ok(t) if t.is_file() => {
                    if p.to_string_lossy().to_ascii_lowercase().ends_with(".mtp-journal") {
                        out.push(p);
                    }
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&lib.root().join("models"), 0, &mut out);
    out.sort();
    out
}

/// [`recover`] for every model with a journal (the app calls this at start, the CLI before an upgrade). Returns what was restored;
/// the first failure is returned after the others were tried, so one damaged file does not hide the rest.
pub fn recover_all(lib: &Library, sink: &dyn Progress) -> Result<Vec<Recovery>> {
    let mut done = Vec::new();
    let mut first: Option<Error> = None;
    for journal in pending_journals(lib) {
        let path = model_of_journal(&journal);
        match recover(lib, &path, sink) {
            Ok(Some(r)) => done.push(r),
            Ok(None) => {}
            Err(e) => {
                if first.is_none() {
                    first = Some(e);
                }
            }
        }
    }
    match first {
        Some(e) => Err(e),
        None => Ok(done),
    }
}

/// `model.gguf.mtp-journal` -> `model.gguf`.
fn model_of_journal(journal: &Path) -> PathBuf {
    let name = journal.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name.strip_suffix(".mtp-journal").unwrap_or(&name).to_string();
    journal.with_file_name(stem)
}

/// The journal of an in-place upgrade: what it names and the ranges it holds.
struct Journal {
    src_sha256: String,
}

/// Writes the journal and checks the source: reads the whole file once, hashing it, and copies the original bytes of every patched
/// range into the journal. Nothing is written to the model; the journal is fsynced before the caller touches it. A source that does
/// not hash to the patch's source leaves no journal.
fn write_journal(path: &Path, journal: &Path, header: &PatchHeader, records: &[Record], sink: &dyn Progress, tally: Option<&Tally>) -> Result<()> {
    let file = File::create(journal).at(journal)?;
    let mut out = BufWriter::with_capacity(bpd::BUF, &file);
    out.write_all(JOURNAL_MAGIC).at(journal)?;
    out.write_all(&header.src_sha256).at(journal)?;
    out.write_all(&header.dst_sha256).at(journal)?;
    out.write_all(&header.file_size.to_le_bytes()).at(journal)?;
    out.write_all(&(records.len() as u64).to_le_bytes()).at(journal)?;
    let task = "apply MTP patch".to_string();
    let total = header.file_size;
    let mut rd = BufReader::with_capacity(bpd::BUF, File::open(path).at(path)?);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; bpd::BUF];
    let mut pos = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    let mut emit = |done: u64, last: &mut Instant, sink: &dyn Progress, what: &str| {
        if last.elapsed() >= std::time::Duration::from_millis(250) {
            *last = Instant::now();
            sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(what.to_string()) });
        }
    };
    for r in records {
        // the unchanged bytes before this range: hashed, not kept
        let gap = r.offset - pos;
        copy_hash(&mut rd, &mut h, gap, &mut buf, path, &mut emit, &mut last, sink)?;
        // the range the patch replaces: its original bytes go to the journal and into the source hash
        out.write_all(&r.offset.to_le_bytes()).at(journal)?;
        out.write_all(&r.length.to_le_bytes()).at(journal)?;
        let mut left = r.length;
        while left > 0 {
            if sink.cancelled() {
                let _ = std::fs::remove_file(journal);
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            rd.read_exact(&mut buf[..take]).at(path)?;
            h.update(&buf[..take]);
            out.write_all(&buf[..take]).at(journal)?;
            if let Some(t) = tally {
                let _ = t.wrote(take as u64).and_then(|()| t.charge_path(journal, take as u64));
            }
            left -= take as u64;
            pos += take as u64;
            emit(pos, &mut last, sink, "Saving the bytes the patch replaces");
        }
        pos = r.offset + r.length;
    }
    copy_hash(&mut rd, &mut h, header.file_size - pos, &mut buf, path, &mut emit, &mut last, sink)?;
    out.flush().at(journal)?;
    drop(out);
    file.sync_all().at(journal)?;
    let sha = hex::encode(h.finalize());
    if sha != header.src_hex() {
        let _ = std::fs::remove_file(journal);
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: header.src_hex(), actual: sha });
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn copy_hash(
    rd: &mut BufReader<File>,
    h: &mut Sha256,
    mut left: u64,
    buf: &mut [u8],
    path: &Path,
    emit: &mut impl FnMut(u64, &mut Instant, &dyn Progress, &str),
    last: &mut Instant,
    sink: &dyn Progress,
) -> Result<()> {
    let mut done = 0u64;
    while left > 0 {
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let take = left.min(buf.len() as u64) as usize;
        rd.read_exact(&mut buf[..take]).at(path)?;
        h.update(&buf[..take]);
        left -= take as u64;
        done += take as u64;
        emit(done, last, sink, "Checking the model and saving the bytes the patch replaces");
    }
    Ok(())
}

/// The patch pass of the in-place route: reads the file in order (hashing the result), writes each range's payload at its offset,
/// and verifies the output hash. On any error the caller restores from the journal.
fn patch_bytes_in_place(path: &Path, patch: &Path, tier: &Pinned, sink: &dyn Progress) -> Result<()> {
    let mut pf = File::open(patch).at(patch)?;
    let mut hb = [0u8; bpd::HEADER_BYTES as usize];
    pf.read_exact(&mut hb).at(patch)?;
    let header = bpd::header_from(&hb, patch)?;
    if header.file_size != tier.size {
        return Err(Error::Unsupported(format!("{} is a patch for a {} byte file, not the {} byte shard.", patch.display(), header.file_size, tier.size)));
    }
    if header.dst_hex() != tier.new_sha256.to_ascii_lowercase() || header.src_hex() != tier.old_sha256.to_ascii_lowercase() {
        return Err(Error::Unsupported(format!("{} does not rebuild the pinned new shard of {}.", patch.display(), tier.tier)));
    }
    let records = bpd::read_records(patch, &header)?;
    pf.seek(SeekFrom::Start(bpd::HEADER_BYTES)).at(patch)?;
    let task = "apply MTP patch".to_string();
    let total = tier.size;
    let mut rd = BufReader::with_capacity(bpd::BUF, File::open(path).at(path)?);
    let mut wr = OpenOptions::new().write(true).open(path).at(path)?;
    let mut dst = Sha256::new();
    let mut buf = vec![0u8; bpd::BUF];
    let mut pos = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    for r in records {
        // the unchanged bytes before this range are the result's bytes too
        let gap = r.offset - pos;
        hash_file_range(&mut rd, &mut dst, gap, &mut buf, path)?;
        // the payload replaces the range; its record header (offset and length) comes first in the patch
        let mut rec = [0u8; bpd::RECORD_BYTES as usize];
        pf.read_exact(&mut rec).at(patch)?;
        wr.seek(SeekFrom::Start(r.offset)).at(path)?;
        let mut left = r.length;
        while left > 0 {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            pf.read_exact(&mut buf[..take]).at(patch)?;
            dst.update(&buf[..take]);
            wr.write_all(&buf[..take]).at(path)?;
            left -= take as u64;
            if last.elapsed() >= std::time::Duration::from_millis(250) {
                last = Instant::now();
                let done = r.offset + (r.length - left);
                sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(format!("Writing the new MTP weights into {}", path.display())) });
            }
        }
        pos = r.offset + r.length;
        rd.seek(SeekFrom::Start(pos)).at(path)?;
    }
    hash_file_range(&mut rd, &mut dst, tier.size - pos, &mut buf, path)?;
    wr.sync_all().at(path)?;
    let sha = hex::encode(dst.finalize());
    if sha != header.dst_hex() {
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: header.dst_hex(), actual: sha });
    }
    sink.event(ProgressEvent { task, done_bytes: total, total_bytes: Some(total), message: Some(format!("{} has the new MTP weights and was verified", path.display())) });
    Ok(())
}

fn hash_file_range(rd: &mut BufReader<File>, h: &mut Sha256, mut left: u64, buf: &mut [u8], path: &Path) -> Result<()> {
    while left > 0 {
        let take = left.min(buf.len() as u64) as usize;
        rd.read_exact(&mut buf[..take]).at(path)?;
        h.update(&buf[..take]);
        left -= take as u64;
    }
    Ok(())
}

/// The in-place route: journal first (fsynced), then the patch, then the result hash. A failure after the journal exists restores
/// the original bytes from it before returning, so a half-patched file is never left behind; a crash is [`recover`]'s job.
fn patch_in_place(path: &Path, patch: &Path, tier: &Pinned, budget: Option<Budget>, sink: &dyn Progress) -> Result<()> {
    let journal = journal_path(path);
    let mut hf = File::open(patch).at(patch)?;
    let mut hb = [0u8; bpd::HEADER_BYTES as usize];
    hf.read_exact(&mut hb).at(patch)?;
    let header = bpd::header_from(&hb, patch)?;
    let records = bpd::read_records(patch, &header)?;
    // The journal is new bytes on the disk while it exists: charged like any other write, and given back when it is deleted.
    let tally = match &budget {
        Some(b) => Some(b.begin("mtp journal", tier.patch_size)?),
        None => None,
    };
    if let Err(e) = write_journal(path, &journal, &header, &records, sink, tally.as_ref()) {
        if let Some(t) = &tally {
            t.refund();
        }
        return Err(e);
    }
    let result = patch_bytes_in_place(path, patch, tier, sink);
    match result {
        Ok(()) => {
            std::fs::remove_file(&journal).at(&journal)?;
            if let Some(t) = &tally {
                t.refund();
            }
            Ok(())
        }
        Err(e) => {
            // put the original bytes back before reporting, so the file is usable again even when nobody runs `recover`
            let (jh, ranges) = read_journal(&journal, path)?;
            if let Err(restore) = restore_from_journal(path, &journal, &ranges, sink) {
                return Err(Error::Unsupported(format!(
                    "{} failed after the patch started, and restoring it from {} also failed: {}. The journal is kept at {}.",
                    path.display(),
                    jh.src_sha256,
                    restore,
                    journal.display()
                )));
            }
            if let Ok(sha) = hash_file(path, sink) {
                if sha.eq_ignore_ascii_case(&jh.src_sha256) {
                    if std::fs::remove_file(&journal).is_ok() {
                        if let Some(t) = &tally {
                            t.refund();
                        }
                    }
                }
            }
            Err(e)
        }
    }
}

/// Reads a journal beside `path`: its header and the ranges it holds, without replaying them.
fn read_journal(journal: &Path, path: &Path) -> Result<(Journal, Vec<Record>)> {
    let mut f = File::open(journal).at(journal)?;
    let mut hb = [0u8; JOURNAL_HEADER as usize];
    let mut magic = [0u8; 8];
    if f.read_exact(&mut magic).is_err() || &magic != JOURNAL_MAGIC {
        return Err(Error::Unsupported(format!("{} is not an MTP journal.", journal.display())));
    }
    hb[..8].copy_from_slice(&magic);
    if f.read_exact(&mut hb[8..]).is_err() {
        return Err(Error::Unsupported(format!("{} is shorter than an MTP journal header.", journal.display())));
    }
    let src = hex::encode(&hb[8..40]);
    let file_size = u64::from_le_bytes(hb[72..80].try_into().expect("8 bytes"));
    let count = u64::from_le_bytes(hb[80..88].try_into().expect("8 bytes"));
    let have = std::fs::metadata(path).at(path)?.len();
    if have != file_size {
        return Err(Error::Unsupported(format!(
            "{} is {have} bytes but the journal of {} is for a {file_size} byte file; the journal does not belong to this file.",
            path.display(),
            journal.display()
        )));
    }
    let mut ranges = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let mut b = [0u8; 16];
        f.read_exact(&mut b).at(journal)?;
        let offset = u64::from_le_bytes(b[..8].try_into().expect("8 bytes"));
        let length = u64::from_le_bytes(b[8..].try_into().expect("8 bytes"));
        // skip the original bytes; they are read again when the journal is replayed
        f.seek(SeekFrom::Current(length as i64)).at(journal)?;
        ranges.push(Record { offset, length });
    }
    Ok((Journal { src_sha256: src }, ranges))
}

/// Writes the original bytes of every range of `journal` back into `path`, in one pass, without verifying (the caller hashes).
fn restore_from_journal(path: &Path, journal: &Path, ranges: &[Record], sink: &dyn Progress) -> Result<()> {
    let mut f = File::open(journal).at(journal)?;
    f.seek(SeekFrom::Start(JOURNAL_HEADER)).at(journal)?;
    let mut rd = BufReader::with_capacity(bpd::BUF, f);
    let mut wr = OpenOptions::new().write(true).open(path).at(path)?;
    let mut buf = vec![0u8; bpd::BUF];
    let task = "restore MTP journal".to_string();
    let total = ranges.iter().map(|r| r.length).sum::<u64>();
    let mut done = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    for r in ranges {
        let mut b = [0u8; 16];
        rd.read_exact(&mut b).at(journal)?;
        let offset = u64::from_le_bytes(b[..8].try_into().expect("8 bytes"));
        let length = u64::from_le_bytes(b[8..].try_into().expect("8 bytes"));
        if offset != r.offset || length != r.length {
            return Err(Error::Unsupported(format!("{} is damaged: a range does not match its header.", journal.display())));
        }
        wr.seek(SeekFrom::Start(offset)).at(path)?;
        let mut left = length;
        while left > 0 {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            rd.read_exact(&mut buf[..take]).at(journal)?;
            wr.write_all(&buf[..take]).at(path)?;
            left -= take as u64;
            done += take as u64;
            if last.elapsed() >= std::time::Duration::from_millis(250) {
                last = Instant::now();
                sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(format!("Restoring the original bytes of {}", path.display())) });
            }
        }
    }
    wr.sync_all().at(path)?;
    Ok(())
}

/// The SHA-256 of a file, streamed with progress (the in-place route's verification and recovery).
pub fn hash_file(path: &Path, sink: &dyn Progress) -> Result<String> {
    let total = std::fs::metadata(path).at(path)?.len();
    let task = "hash mtp shard".to_string();
    let what = format!("Computing the SHA-256 of {} ({}) to know exactly which file this is", path.display(), gb(total));
    sink.event(ProgressEvent { task: task.clone(), done_bytes: 0, total_bytes: Some(total), message: Some(what.clone()) });
    let mut rd = BufReader::with_capacity(bpd::BUF, File::open(path).at(path)?);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; bpd::BUF];
    let mut done = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    loop {
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let n = rd.read(&mut buf).at(path)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        done += n as u64;
        if last.elapsed() >= std::time::Duration::from_millis(250) {
            last = Instant::now();
            sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(what.clone()) });
        }
    }
    Ok(hex::encode(h.finalize()))
}


#[cfg(test)]
mod tests;
