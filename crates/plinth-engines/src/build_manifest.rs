//! What a trusted install put into a build folder, and the check that it is still all there.
//!
//! The first install of a Strata, PolyStrata or Basalt build (by `plinth engine install` or by an update) happens only from a
//! checksum Plinth trusts: the digest api.github.com publishes for the asset, or a checksum pinned in Plinth. Right then the
//! install writes `plinth-build-manifest.json` into the build folder: the upstream source (repo, release tag, every asset with its
//! size and SHA-256) and every file of the folder (path, size, SHA-256).
//!
//! An update that finds the wanted build already in the library does not take its word for it. [`verify`] reads the files again
//! and compares them with the manifest, and [`BuildManifest::check_source`] compares the recorded source with the release the
//! update is about to install. Only when both agree is the build reused; before that nothing in it is started. A build with any
//! difference (a file changed, added or removed), with a manifest that is there but cannot be read or does not verify, or with no
//! manifest at all is never reused: the update installs the release again from the verified download instead.
//!
//! No manifest does not mean "old install": [`read`] tells a missing manifest from one that is present but unusable, and only a
//! build whose install record predates the manifest feature ([`MANIFEST_SINCE`]) may have none. The record is what decides: a
//! record that says a manifest was written (`manifest: true`, written by every trusted install and update since) with no manifest
//! next to it is a fault, and a record time that is not a valid RFC 3339 time proves nothing. That is the one legacy path, for
//! builds installed before Plinth wrote manifests; a folder without a manifest on a newer install record was not installed the way
//! this Plinth installs builds and is refused (a rollback does not start it).
//!
//! The manifest does not defend against someone who can rewrite the whole library (they can rewrite the manifest as well). It
//! answers the question the update has to ask: is this folder still what Plinth installed from that release?

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::assets::Asset;
use crate::download::sha256_file;
use crate::error::{Error, IoContext, Result};
use crate::library::utc_iso;
use crate::types::EngineId;
use crate::update::ChecksumTrust;

pub const MANIFEST_FILE: &str = "plinth-build-manifest.json";
const SCHEMA: u32 = 1;

/// The moment the manifest feature landed: the commit that added this file (`d03b496`). Read from git with
/// `git log -1 --format=%cI d03b496 -- crates/plinth-engines/src/build_manifest.rs`, which says `2026-12-07T13:15:49+08:00`,
/// converted to UTC. It is the real landing time, not that day's midnight: a build installed earlier that day by the previous
/// Plinth is an old install, a build installed after it is not. Compared as a time, never as text.
pub const MANIFEST_SINCE: &str = "2026-12-07T05:15:49Z";

/// One file of the release the build came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamAsset {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// Where the build came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upstream {
    /// `owner/name` of the GitHub repository.
    pub repo: String,
    pub release_tag: String,
    pub assets: Vec<UpstreamAsset>,
    /// The weakest source of the checksums of `assets`.
    pub trust: ChecksumTrust,
}

impl Upstream {
    pub fn new(repo: impl Into<String>, release_tag: impl Into<String>, assets: Vec<UpstreamAsset>, trust: ChecksumTrust) -> Self {
        Self { repo: repo.into(), release_tag: release_tag.into(), assets, trust }
    }

    /// The source of a build installed from files whose checksums are pinned in Plinth.
    pub fn pinned(repo: impl Into<String>, release_tag: impl Into<String>, files: &[Asset]) -> Self {
        let assets = files.iter().map(|a| UpstreamAsset { name: a.name.into(), size: a.size, sha256: a.sha256.into() }).collect();
        Self::new(repo, release_tag, assets, ChecksumTrust::Pinned)
    }
}

/// One file of the build folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Relative to the build folder, with `/`.
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildManifest {
    pub schema: u32,
    pub engine: EngineId,
    pub version: String,
    pub upstream: Upstream,
    pub files: Vec<ManifestFile>,
    pub created_at: String,
}

/// Every regular file below `dir` except the manifest itself and the capability record (`plinth-caps.json`, which Plinth writes after the
/// manifest and which is no part of what was installed). A link or another kind of entry is an error: a build folder holds
/// plain files.
fn list_files(dir: &Path) -> std::result::Result<Vec<(String, std::path::PathBuf)>, String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, std::path::PathBuf)>) -> std::result::Result<(), String> {
        let rd = std::fs::read_dir(dir).map_err(|e| format!("{} cannot be read: {e}", dir.display()))?;
        for e in rd {
            let e = e.map_err(|e| format!("{} cannot be read: {e}", dir.display()))?;
            let path = e.path();
            let ty = e.file_type().map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
            if ty.is_dir() {
                walk(base, &path, out)?;
            } else if ty.is_file() {
                let rel = path.strip_prefix(base).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                if rel != MANIFEST_FILE && rel != format!("{MANIFEST_FILE}.tmp") && !crate::caps::record::is_record_name(&rel) {
                    out.push((rel, path));
                }
            } else {
                return Err(format!("{} is a link or another kind of entry, not a file", path.display()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn describe_with(dir: &Path, changes: &BTreeMap<String, Option<Vec<u8>>>) -> std::result::Result<Vec<ManifestFile>, String> {
    let mut by_path: BTreeMap<String, ManifestFile> = BTreeMap::new();
    for (rel, path) in list_files(dir)? {
        match changes.get(&rel) {
            Some(Some(bytes)) => {
                by_path.insert(rel.clone(), ManifestFile { path: rel, size: bytes.len() as u64, sha256: plinth_core::hash::sha256_bytes(bytes) });
            }
            Some(None) => {}
            None => {
                let size = std::fs::metadata(&path).map_err(|e| format!("{rel} cannot be read: {e}"))?.len();
                let sha256 = sha256_file(&path).map_err(|e| format!("{rel} cannot be read: {e}"))?;
                by_path.insert(rel.clone(), ManifestFile { path: rel, size, sha256 });
            }
        }
    }
    for (rel, change) in changes {
        if let Some(bytes) = change {
            if !by_path.contains_key(rel) {
                by_path.insert(rel.clone(), ManifestFile { path: rel.clone(), size: bytes.len() as u64, sha256: plinth_core::hash::sha256_bytes(bytes) });
            }
        }
    }
    Ok(by_path.into_values().collect())
}

fn describe(dir: &Path) -> std::result::Result<Vec<ManifestFile>, String> {
    describe_with(dir, &BTreeMap::new())
}

/// Records the files now in `dir` and where they came from. Call it when the folder is complete and before anything in it is run.
pub fn write(dir: &Path, engine: EngineId, version: &str, upstream: Upstream) -> Result<()> {
    let files = describe(dir).map_err(Error::Unsupported)?;
    let m = BuildManifest { schema: SCHEMA, engine, version: version.to_string(), upstream, files, created_at: utc_iso(std::time::SystemTime::now()) };
    let path = dir.join(MANIFEST_FILE);
    let tmp = dir.join(format!("{MANIFEST_FILE}.tmp"));
    let payload = serde_json::to_vec_pretty(&m).map_err(|source| Error::Json { path: path.clone(), source })?;
    if let Err(source) = std::fs::write(&tmp, payload).at(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(source);
    }
    if let Err(source) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Io { path, source });
    }
    Ok(())
}

/// Renders the manifest `dir` would have after the named record files are replaced (or removed when `None`), without
/// writing anything. Used by the companion-repair transaction so both records are prepared before either is applied.
pub(crate) fn render_with_changes(
    dir: &Path,
    engine: EngineId,
    version: &str,
    upstream: Upstream,
    changes: &BTreeMap<String, Option<Vec<u8>>>,
) -> Result<Vec<u8>> {
    let files = describe_with(dir, changes).map_err(Error::Unsupported)?;
    let m = BuildManifest { schema: SCHEMA, engine, version: version.to_string(), upstream, files, created_at: utc_iso(std::time::SystemTime::now()) };
    serde_json::to_vec_pretty(&m).map_err(|source| Error::Json { path: dir.join(MANIFEST_FILE), source })
}

const RECORD_JOURNAL_SCHEMA: u32 = 1;

#[derive(Serialize, Deserialize)]
struct RecordJournalEntry {
    path: String,
    old: Option<String>,
    new: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct RecordJournal {
    schema: u32,
    dir_name: String,
    entries: Vec<RecordJournalEntry>,
}

fn record_change_allowed(path: &str) -> bool {
    matches!(path, "engine.json" | "derived-identity.json" | "plinth-caps.json") || path == MANIFEST_FILE
}

fn record_journal_path(dir: &Path) -> Option<PathBuf> {
    let name = dir.file_name()?;
    let mut file = OsString::from(".plinth-build-record-journal-");
    file.push(name);
    file.push(".json");
    Some(dir.parent()?.join(file))
}

fn record_lock_path(dir: &Path) -> Option<PathBuf> {
    // Keep the #378 path as a compatibility lock: a process running that version knows only this spelling. Record
    // transaction locks have a different lifetime from model-file locks, so this folder is never part of their sweep.
    let engines = dir.parent()?.parent()?;
    if engines.file_name().is_some_and(|name| name == "engines") {
        if let Some(library_root) = engines.parent() {
            let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
            let key = plinth_core::hash::sha256_bytes(canonical.to_string_lossy().as_bytes());
            return Some(library_root.join(".locks").join("build-records").join(format!("{key}.lock")));
        }
    }
    record_journal_path(dir).map(|p| p.with_extension("lock"))
}

/// The lock shared by every spelling of an in-library build. Its folder, not only its file name, comes from the
/// canonical build: two library roots can otherwise contain different lock files for the same physical journal.
/// Non-library (used-where-imported) builds keep their legacy sibling lock and gain no new write location.
fn shared_record_lock_path(dir: &Path) -> std::result::Result<Option<PathBuf>, String> {
    let is_library_build = dir
        .parent()
        .and_then(Path::parent)
        .is_some_and(|engines| engines.file_name().is_some_and(|name| name == "engines"));
    if !is_library_build {
        return Ok(None);
    }
    let canonical = std::fs::canonicalize(dir).map_err(|e| format!("the build folder {} cannot be resolved for its shared record lock ({e})", dir.display()))?;
    let key = plinth_core::hash::sha256_bytes(canonical.to_string_lossy().as_bytes());
    let actual_parent = canonical.parent().ok_or_else(|| format!("{} has no parent folder for its shared record lock", canonical.display()))?;
    // Every spelling, including the direct one, uses the real build's sibling lock folder. It is the journal's
    // writable parent and survives replacing the build, while requiring no write to a protected engines parent.
    // The #378 lock remains separate for same-path compatibility; this is never a permission-based fallback.
    Ok(Some(actual_parent.join(".locks").join("build-records").join(format!("{key}.lock"))))
}

/// All locks needed for one transaction, canonicalized, deduplicated and sorted. Layouts where the legacy and shared
/// paths coincide must not take one file twice and self-deadlock. Sorting gives transactions crossing several aliases
/// one acquisition order. Creating their reusable parent folders does not touch a used-where-imported build.
fn record_lock_paths(dir: &Path) -> std::result::Result<Vec<PathBuf>, String> {
    let legacy = record_lock_path(dir).ok_or_else(|| format!("{} has no usable build-record lock path", dir.display()))?;
    let mut candidates = vec![legacy];
    if let Some(shared) = shared_record_lock_path(dir)? {
        candidates.push(shared);
    }
    let mut paths = std::collections::BTreeSet::new();
    for path in candidates {
        let parent = path.parent().ok_or_else(|| format!("{} has no build-record lock folder", path.display()))?;
        std::fs::create_dir_all(parent).map_err(|e| format!("the build-record lock folder {} cannot be created ({e})", parent.display()))?;
        let actual_parent = std::fs::canonicalize(parent).map_err(|e| format!("the build-record lock folder {} cannot be resolved ({e})", parent.display()))?;
        let name = path.file_name().ok_or_else(|| format!("{} has no build-record lock file name", path.display()))?;
        paths.insert(actual_parent.join(name));
    }
    Ok(paths.into_iter().collect())
}

/// Held while a build-record journal is read, recovered, written or removed, so concurrent readers and writers of the
/// same build folder see one transaction at a time.
struct RecordLock {
    _files: Vec<std::fs::File>,
}

fn lock_record_changes(dir: &Path) -> std::result::Result<RecordLock, String> {
    let mut files = Vec::new();
    for path in record_lock_paths(dir)? {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("the build-record lock {} cannot be opened ({e})", path.display()))?;
        file.lock().map_err(|e| format!("the build-record lock {} cannot be taken ({e})", path.display()))?;
        files.push(file);
    }
    Ok(RecordLock { _files: files })
}

fn record_temp_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}-{:x}-{:x}", std::process::id(), nanos, NEXT.fetch_add(1, Ordering::Relaxed))
}

fn atomic_replace_in_build(dir: &Path, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
    let path = dir.join(rel);
    let name = dir.file_name().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "the build folder has no name"))?;
    let mut tmp_name = OsString::from(".plinth-build-record-tmp-");
    tmp_name.push(name);
    tmp_name.push("-");
    tmp_name.push(record_temp_token());
    let tmp = dir.parent().unwrap_or(dir).join(tmp_name);
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

fn apply_record_changes(dir: &Path, entries: &[(String, Option<Vec<u8>>)]) -> std::io::Result<()> {
    for (rel, change) in entries {
        match change {
            Some(bytes) => atomic_replace_in_build(dir, rel, bytes)?,
            None => match std::fs::remove_file(dir.join(rel)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            },
        }
    }
    Ok(())
}

/// Replaces several build records (engine.json, derived-identity.json, the install manifest, plinth-caps.json) as one
/// journaled change: the pending old and new bytes are written to a sibling journal first, then the new files are applied
/// atomically in the given order. A process exit between any two writes leaves the journal behind, and the next
/// [`read`]/[`verify`] finishes the prepared new state (or restores the old one if applying the new state fails), so the
/// build never remains half changed without a way back. A failure while applying restores the old records in-process.
pub(crate) fn commit_record_changes(dir: &Path, changes: &[(String, Option<Vec<u8>>)]) -> Result<()> {
    commit_record_changes_until(dir, changes, None)
}

/// [`commit_record_changes`] with the test-only fault injection point: with `interrupt_before = Some(rel)`, the prepared
/// journal stays behind with the earlier records written and `rel` not yet written, exactly like a process exit before
/// that record is replaced.
pub(crate) fn commit_record_changes_until(dir: &Path, changes: &[(String, Option<Vec<u8>>)], interrupt_before: Option<&str>) -> Result<()> {
    let journal_path = record_journal_path(dir).ok_or_else(|| Error::Unsupported(format!("{} has no parent folder for its record journal", dir.display())))?;
    let _lock = lock_record_changes(dir).map_err(|why| Error::Unsupported(format!("the build-record lock for {} could not be taken: {why}", dir.display())))?;
    if let Err(why) = recover_pending_record_changes_locked(dir, &journal_path) {
        return Err(Error::Unsupported(format!("an earlier build record change could not be recovered before writing new records: {why}")));
    }
    let mut seen = std::collections::BTreeSet::new();
    for (rel, _) in changes {
        if !record_change_allowed(rel) || !seen.insert(rel.as_str()) {
            return Err(Error::Unsupported(format!("{} is not a build record file this operation may write", rel)));
        }
    }
    let dir_name = dir.file_name().and_then(|n| n.to_str()).ok_or_else(|| Error::Unsupported(format!("{} has no usable folder name", dir.display())))?;
    let mut entries = Vec::with_capacity(changes.len());
    let mut old_changes: Vec<(String, Option<Vec<u8>>)> = Vec::with_capacity(changes.len());
    for (rel, new) in changes {
        let old = match std::fs::read(dir.join(rel)) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Error::Io { path: dir.join(rel), source: e }),
        };
        old_changes.push((rel.clone(), old.clone()));
        entries.push(RecordJournalEntry { path: rel.clone(), old: old.map(hex::encode), new: new.as_ref().map(hex::encode) });
    }
    let journal = RecordJournal { schema: RECORD_JOURNAL_SCHEMA, dir_name: dir_name.to_string(), entries };
    let payload = serde_json::to_vec_pretty(&journal).map_err(|source| Error::Json { path: journal_path.clone(), source })?;
    let mut tmp_name = OsString::from(".plinth-build-record-journal-tmp-");
    tmp_name.push(record_temp_token());
    let tmp = journal_path.with_file_name(tmp_name);
    if let Err(source) = std::fs::write(&tmp, &payload).map_err(|source| Error::Io { path: tmp.clone(), source }) {
        let _ = std::fs::remove_file(&tmp);
        return Err(source);
    }
    if let Err(source) = std::fs::rename(&tmp, &journal_path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Io { path: journal_path, source });
    }
    for (rel, change) in changes {
        if interrupt_before == Some(rel.as_str()) {
            return Err(Error::Unsupported(format!("simulated interruption before {rel} was written")));
        }
        if let Err(e) = apply_record_changes(dir, &std::slice::from_ref(&(rel.clone(), change.clone()))) {
            let restored = apply_record_changes(dir, &old_changes).is_ok();
            if restored {
                let _ = std::fs::remove_file(&journal_path);
            }
            return Err(Error::Io { path: dir.join(rel), source: e });
        }
    }
    let _ = std::fs::remove_file(&journal_path);
    Ok(())
}

/// Finishes (or rolls back) a journaled build-record change left behind by an interrupted repair. Called by [`read`] and
/// before companion checks so every verifier sees a consistent build and the next update heals instead of answering
/// `AlreadyLatest` on a half-written record.
pub(crate) fn recover_pending_record_changes(dir: &Path) -> std::result::Result<(), String> {
    let Some(journal_path) = record_journal_path(dir) else { return Ok(()) };
    match std::fs::symlink_metadata(&journal_path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(format!("the record journal {} is not a regular file", journal_path.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("the record journal {} cannot be read ({e})", journal_path.display())),
    }
    let _lock = lock_record_changes(dir)?;
    recover_pending_record_changes_locked(dir, &journal_path)
}

/// Finishes (or rolls back) a journaled change with the record lock already held, after checking the journal path.
fn recover_pending_record_changes_locked(dir: &Path, journal_path: &Path) -> std::result::Result<(), String> {
    let meta = match std::fs::symlink_metadata(journal_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("the record journal {} cannot be read ({e})", journal_path.display())),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!("the record journal {} is not a regular file", journal_path.display()));
    }
    let raw = std::fs::read(journal_path).map_err(|e| format!("the record journal {} cannot be read ({e})", journal_path.display()))?;
    let journal: RecordJournal = serde_json::from_slice(&raw).map_err(|e| format!("the record journal {} is not valid JSON ({e})", journal_path.display()))?;
    if journal.schema != RECORD_JOURNAL_SCHEMA {
        return Err(format!("the record journal {} says schema {}, and this Plinth writes {RECORD_JOURNAL_SCHEMA}", journal_path.display(), journal.schema));
    }
    let dir_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if journal.dir_name != dir_name {
        return Err(format!("the record journal {} is for another folder ({})", journal_path.display(), journal.dir_name));
    }
    let mut entries = Vec::with_capacity(journal.entries.len());
    let mut seen = std::collections::BTreeSet::new();
    for e in journal.entries {
        if !record_change_allowed(&e.path) || !seen.insert(e.path.clone()) {
            return Err(format!("the record journal names an unsupported or repeated path {:?}", e.path));
        }
        let decode = |what: &str, s: Option<String>| -> std::result::Result<Option<Vec<u8>>, String> {
            s.map(|v| hex::decode(v).map_err(|err| format!("{what} for {} is not valid hex ({err})", e.path))).transpose()
        };
        let old = decode("the old record", e.old)?;
        let new = decode("the new record", e.new)?;
        entries.push((e.path, old, new));
    }
    let new_state: Vec<(String, Option<Vec<u8>>)> = entries.iter().map(|(p, _, n)| (p.clone(), n.clone())).collect();
    match apply_record_changes(dir, &new_state) {
        Ok(()) => {
            let _ = std::fs::remove_file(journal_path);
            Ok(())
        }
        Err(new_err) => {
            let old_state: Vec<(String, Option<Vec<u8>>)> = entries.iter().map(|(p, o, _)| (p.clone(), o.clone())).collect();
            match apply_record_changes(dir, &old_state) {
                Ok(()) => {
                    let _ = std::fs::remove_file(journal_path);
                    Ok(())
                }
                Err(old_err) => Err(format!("the pending record change could not be applied ({new_err}) or rolled back ({old_err}); the journal is kept at {}", journal_path.display())),
            }
        }
    }
}

/// What a build folder's manifest file is. The three cases are told apart because they mean different things: no manifest is an
/// install from before Plinth wrote them (or a folder put there by hand), a manifest that is there but unusable is a folder that
/// claims to be an install of a release and cannot back it up, and only the third is a manifest Plinth can check.
#[derive(Debug, Clone, PartialEq)]
pub enum ManifestState {
    /// The folder has a manifest that parses and has the schema this Plinth writes.
    Present(BuildManifest),
    /// The folder has no manifest file at all.
    Missing,
    /// The manifest file is there but cannot be read, is not valid JSON, or has another schema. The sentence says which.
    Bad(String),
}

/// The manifest of a build folder: missing, present, or present but unusable.
pub fn read(dir: &Path) -> ManifestState {
    if let Err(why) = recover_pending_record_changes(dir) {
        return ManifestState::Bad(format!("an unfinished build-record update cannot be recovered ({why})"));
    }
    let path = dir.join(MANIFEST_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ManifestState::Missing,
        Err(e) => return ManifestState::Bad(format!("the manifest file cannot be read ({e})")),
    };
    let m: BuildManifest = match serde_json::from_slice(&bytes) {
        Ok(m) => m,
        Err(e) => return ManifestState::Bad(format!("the manifest file is not valid JSON ({e})")),
    };
    if m.schema != SCHEMA {
        return ManifestState::Bad(format!("the manifest file says schema {}, and this Plinth writes {SCHEMA}", m.schema));
    }
    ManifestState::Present(m)
}

/// The days in a month of the proleptic Gregorian calendar (`0` for a month that does not exist, which the caller rejects first).
fn days_in_month(year: i64, month: u32) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// An RFC 3339 date-time as seconds since the Unix epoch in UTC, or `None` when `text` is not one. `YYYY-MM-DDTHH:MM:SS`, an optional
/// fraction (1 to 9 digits) and `Z` or `±HH:MM`, and every field has to be a real date and time (leap years included, no leap
/// seconds: Plinth's `utc_iso` never writes one). An empty, partial or otherwise malformed text is `None`, never `0`.
pub(crate) fn parse_rfc3339_utc(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if !b.is_ascii() || b.len() < 20 {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<i64> { text.get(from..from + len)?.parse::<i64>().ok().filter(|_| b[from..from + len].iter().all(u8::is_ascii_digit)) };
    if b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b't') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (year, month, day) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hour, minute, second) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let month_len = days_in_month(year, month as u32);
    if month_len == 0 || day < 1 || day > month_len || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i - start > 9 {
            return None;
        }
    }
    let offset = match b.get(i) {
        Some(b'Z') | Some(b'z') => {
            i += 1;
            0
        }
        Some(b'+') | Some(b'-') => {
            let negative = b[i] == b'-';
            if b.get(i + 3) != Some(&b':') {
                return None;
            }
            let (oh, om) = (num(i + 1, 2)?, num(i + 4, 2)?);
            if oh > 23 || om > 59 {
                return None;
            }
            i += 6;
            let seconds = oh * 3600 + om * 60;
            if negative {
                -seconds
            } else {
                seconds
            }
        }
        _ => return None,
    };
    if i != b.len() {
        return None;
    }
    Some(crate::library::days_from_civil(year, month as u32, day as u32) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// The one legacy path: may the build in `dir` have no install manifest because it was installed before Plinth wrote them? Its install
/// record (`engine.json`, written at install time) decides; the missing manifest alone never does.
///
/// * A record with the field (`manifest`; every record written from now on has it: `true` for a trusted install or update, `false`
///   for a folder put in by hand) and a folder without a manifest is not an old install, whatever its time says.
/// * Otherwise `created_at` is parsed as an RFC 3339 time and compared as a time with [`MANIFEST_SINCE`]. An empty, partial or
///   unparsable time is not an old install: text order proves nothing about dates.
/// * Only a record without the field, with a valid time before the feature, is the legacy path.
///
/// `Ok(())` means that path and allows the build to be started without a manifest; `Err` is the reason it is not.
pub fn installed_before_manifests(dir: &Path) -> std::result::Result<(), String> {
    let Some(record) = crate::engine_build::install_record(dir) else {
        return Err("its install record cannot be read, so Plinth cannot tell when it was installed".into());
    };
    match record.manifest {
        Some(true) => return Err("its install record says an install manifest was written, and the folder has none".into()),
        Some(false) => {
            return Err("its install record says it was installed without an install manifest, so it was not an install from before manifests existed".into())
        }
        None => {}
    }
    let Some(at) = parse_rfc3339_utc(&record.created_at) else {
        return Err(format!("the install record time is not a valid RFC 3339 time ({:?})", record.created_at));
    };
    let since = parse_rfc3339_utc(MANIFEST_SINCE).expect("MANIFEST_SINCE is an RFC 3339 time");
    if at < since {
        Ok(())
    } else {
        Err(format!("its install record time {} is not before the manifest feature ({MANIFEST_SINCE})", record.created_at))
    }
}

/// Reads every file of `dir` again and compares it with its manifest. The reason is a sentence for the person, and it names which of
/// the three cases the folder is in (no manifest, a manifest that cannot be used, a folder that differs from its manifest).
pub fn verify(dir: &Path) -> std::result::Result<BuildManifest, String> {
    let m = match read(dir) {
        ManifestState::Present(m) => m,
        ManifestState::Missing => {
            return Err("it has no install manifest (it was installed before manifests existed, or put there by hand), so Plinth cannot tell what is in it.".to_string())
        }
        ManifestState::Bad(why) => return Err(format!("its install manifest is there but cannot be used: {why}.")),
    };
    let now = describe(dir)?;
    let was: BTreeMap<&str, &ManifestFile> = m.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let is: BTreeMap<&str, &ManifestFile> = now.iter().map(|f| (f.path.as_str(), f)).collect();
    if let Some(p) = was.keys().find(|p| !is.contains_key(*p)) {
        return Err(format!("the file {p} is missing; the install manifest lists it."));
    }
    if let Some(p) = is.keys().find(|p| !was.contains_key(*p)) {
        return Err(format!("the file {p} was added; the install manifest does not list it."));
    }
    for (p, f) in &is {
        let w = was[p];
        if w.size != f.size || w.sha256 != f.sha256 {
            return Err(format!("the file {p} was changed (size or SHA-256 differ from the install manifest)."));
        }
    }
    Ok(m)
}

impl BuildManifest {
    /// Does the manifest name this build: the engine and the version its install record names?
    pub fn check_build(&self, engine: EngineId, version: &str) -> std::result::Result<(), String> {
        if self.engine != engine {
            return Err(format!("its manifest is for another engine ({}).", self.engine.label()));
        }
        if self.version != version {
            return Err(format!("its manifest is for version {}, not {version}.", self.version));
        }
        Ok(())
    }

    /// Does the recorded source say this folder is the build of `release_tag` made from exactly `assets` (name, size, SHA-256)?
    pub fn check_source(&self, engine: EngineId, release_tag: &str, assets: &[UpstreamAsset]) -> std::result::Result<(), String> {
        if self.engine != engine {
            return Err(format!("its manifest is for another engine ({}).", self.engine.label()));
        }
        if self.upstream.release_tag != release_tag {
            return Err(format!("its manifest says it came from release {}, not {release_tag}.", self.upstream.release_tag));
        }
        if !self.upstream.trust.is_trusted() {
            return Err("its checksums did not come from GitHub itself or from Plinth's own pins.".into());
        }
        for a in assets {
            if !self.upstream.assets.iter().any(|u| u == a) {
                return Err(format!("it was not made from {} with the size and SHA-256 of this release.", a.name));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("bin")).unwrap();
        std::fs::write(t.path().join("bin").join("e.exe"), b"exe").unwrap();
        std::fs::write(t.path().join("engine.json"), b"{}").unwrap();
        t
    }

    fn up() -> Upstream {
        Upstream::new("o/r", "v1", vec![UpstreamAsset { name: "a.zip".into(), size: 3, sha256: "ab".repeat(32) }], ChecksumTrust::GithubOfficial)
    }

    fn library_build(t: &tempfile::TempDir) -> PathBuf {
        let dir = t.path().join("lib").join("engines").join("strata").join("0.1.84-hip_rdna4");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[cfg(windows)]
    fn directory_link(link: &Path, target: &Path) {
        use std::os::windows::process::CommandExt;
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        let status = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            .status()
            .unwrap();
        assert!(status.success(), "could not create junction {} -> {}", link.display(), target.display());
    }

    #[cfg(unix)]
    fn directory_link(link: &Path, target: &Path) {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    fn parent_aliased_builds(t: &tempfile::TempDir) -> (PathBuf, PathBuf) {
        let real = t.path().join("real").join("engines");
        let build = real.join("strata").join("0.1.84-hip_rdna4");
        std::fs::create_dir_all(&build).unwrap();
        directory_link(&t.path().join("library-a").join("engines"), &real);
        directory_link(&t.path().join("library-b").join("engines"), &real);
        (
            t.path().join("library-a").join("engines").join("strata").join("0.1.84-hip_rdna4"),
            t.path().join("library-b").join("engines").join("strata").join("0.1.84-hip_rdna4"),
        )
    }

    fn individually_aliased_builds(t: &tempfile::TempDir) -> (PathBuf, PathBuf) {
        let real = t.path().join("real").join("engines").join("strata").join("0.1.84-hip_rdna4");
        std::fs::create_dir_all(&real).unwrap();
        let a = t.path().join("library-a").join("engines").join("strata").join("0.1.84-hip_rdna4");
        let b = t.path().join("library-b").join("engines").join("strata").join("0.1.84-hip_rdna4");
        directory_link(&a, &real);
        directory_link(&b, &real);
        (a, b)
    }

    struct SharedWriteProtection {
        shared: PathBuf,
        #[cfg(windows)]
        account: String,
        #[cfg(unix)]
        original_mode: u32,
    }

    impl Drop for SharedWriteProtection {
        fn drop(&mut self) {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let status = std::process::Command::new("icacls")
                    .arg(&self.shared)
                    .arg("/remove:d")
                    .arg(&self.account)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .creation_flags(0x0800_0000)
                    .status()
                    .unwrap();
                assert!(status.success(), "could not restore writes to {}", self.shared.display());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&self.shared, std::fs::Permissions::from_mode(self.original_mode)).unwrap();
            }
        }
    }

    #[cfg(windows)]
    fn protect_shared_folder(shared: &Path) -> SharedWriteProtection {
        use std::os::windows::process::CommandExt;
        let output = std::process::Command::new("whoami").creation_flags(0x0800_0000).output().unwrap();
        assert!(output.status.success());
        let account = String::from_utf8(output.stdout).unwrap().trim().to_string();
        let status = std::process::Command::new("icacls")
            .arg(shared)
            .arg("/deny")
            .arg(format!("{account}:(WD,AD,WA,WEA)"))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .status()
            .unwrap();
        assert!(status.success(), "could not protect {}", shared.display());
        SharedWriteProtection { shared: shared.to_path_buf(), account }
    }

    #[cfg(unix)]
    fn protect_shared_folder(shared: &Path) -> SharedWriteProtection {
        use std::os::unix::fs::PermissionsExt;
        let original_mode = std::fs::metadata(shared).unwrap().permissions().mode();
        std::fs::set_permissions(shared, std::fs::Permissions::from_mode(0o555)).unwrap();
        SharedWriteProtection { shared: shared.to_path_buf(), original_mode }
    }

    #[cfg(unix)]
    fn rerun_protected_parent_test_as_nobody(test_name: &str) -> bool {
        if std::env::var_os("PLINTH_TEST_PROTECTED_PARENT_CHILD").is_some() {
            return false;
        }
        let output = std::process::Command::new("id").arg("-u").output().unwrap();
        assert!(output.status.success());
        if String::from_utf8(output.stdout).unwrap().trim() != "0" {
            return false;
        }
        let status = std::process::Command::new("setpriv")
            .args(["--reuid=65534", "--regid=65534", "--clear-groups"])
            .arg(std::env::current_exe().unwrap())
            .arg(test_name)
            .args(["--exact", "--test-threads=1"])
            .env("PLINTH_TEST_PROTECTED_PARENT_CHILD", "1")
            .status()
            .unwrap();
        assert!(status.success(), "the unprivileged protected-parent regression failed: {status}");
        true
    }

    fn protected_parent_aliases(t: &tempfile::TempDir) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let library_a = t.path().join("LibraryA");
        let shared = library_a.join("shared");
        let build = shared.join("engines").join("strata").join("0.1.84-hip_rdna4");
        std::fs::create_dir_all(&build).unwrap();
        directory_link(&library_a.join("engines"), &shared.join("engines"));
        directory_link(&t.path().join("LibraryB").join("engines"), &shared.join("engines"));
        let alias_a = library_a.join("engines").join("strata").join("0.1.84-hip_rdna4");
        let alias_b = t.path().join("LibraryB").join("engines").join("strata").join("0.1.84-hip_rdna4");
        (shared, alias_a, alias_b, build)
    }

    #[test]
    fn record_locks_live_outside_the_model_lock_sweep() {
        let t = tempfile::tempdir().unwrap();
        let dir = library_build(&t);
        let path = record_lock_path(&dir).unwrap();
        let model_locks = plinth_runtime::filelock::lock_directory().expect("the isolated test lock directory");
        assert!(!path.starts_with(model_locks), "a model-lock sweep must never manage build-record locks: {}", path.display());
    }

    /// A planner can open its record lock and be descheduled before taking flock. Sweeping model locks in that window
    /// must not unlink the record-lock path and let an updater lock a replacement inode for the same transaction.
    #[cfg(unix)]
    #[test]
    fn record_lock_survives_model_lock_sweep_before_flock() {
        let t = tempfile::tempdir().unwrap();
        let dir = library_build(&t);
        let path = record_lock_path(&dir).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let planner = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&path).unwrap();
        let report = plinth_runtime::filelock::sweep_stale_locks();
        assert!(path.is_file(), "the model-lock sweep removed the record lock before it was taken: {report:?}");
        planner.lock().unwrap();
        let updater = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&path).unwrap();
        assert!(updater.try_lock().is_err(), "two handles must not hold exclusive locks for one record transaction");
    }

    /// Child mode of `record_recovery_is_cross_process_and_survives_concurrent_sweeping`; ordinary test runs skip it.
    #[test]
    fn record_recovery_child() {
        let Ok(dir) = std::env::var("PLINTH_TEST_RECORD_RECOVERY_DIR") else { return };
        std::fs::write(std::env::var_os("PLINTH_TEST_RECORD_RECOVERY_READY").unwrap(), b"ready").unwrap();
        recover_pending_record_changes(Path::new(&dir)).unwrap();
        std::fs::write(std::env::var_os("PLINTH_TEST_RECORD_RECOVERY_DONE").unwrap(), b"done").unwrap();
    }

    /// Child mode of the alias lock tests; ordinary test runs skip it.
    #[test]
    fn record_lock_child() {
        let Ok(dir) = std::env::var("PLINTH_TEST_RECORD_LOCK_DIR") else { return };
        std::fs::write(std::env::var_os("PLINTH_TEST_RECORD_LOCK_READY").unwrap(), b"ready").unwrap();
        let _held = lock_record_changes(Path::new(&dir)).unwrap();
        std::fs::write(std::env::var_os("PLINTH_TEST_RECORD_LOCK_DONE").unwrap(), b"done").unwrap();
    }

    /// A real second process cannot recover a journal while this process holds its record lock, even with a model-lock
    /// sweep in the wait window. Once released, that same process completes the one recovery and removes the journal.
    #[test]
    fn record_recovery_is_cross_process_and_survives_concurrent_sweeping() {
        let t = tempfile::tempdir().unwrap();
        let dir = library_build(&t);
        let old_engine = b"old engine record".to_vec();
        let new_engine = b"new engine record".to_vec();
        std::fs::write(dir.join("engine.json"), &old_engine).unwrap();
        std::fs::write(dir.join(MANIFEST_FILE), b"old manifest").unwrap();
        let changes = vec![
            ("engine.json".to_string(), Some(new_engine.clone())),
            (MANIFEST_FILE.to_string(), Some(b"new manifest".to_vec())),
        ];
        assert!(commit_record_changes_until(&dir, &changes, Some(MANIFEST_FILE)).is_err());
        let journal = record_journal_path(&dir).unwrap();
        assert!(journal.is_file());
        let ready = t.path().join("child-ready");
        let done = t.path().join("child-done");
        let held = lock_record_changes(&dir).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["build_manifest::tests::record_recovery_child", "--exact", "--test-threads=1"])
            .env("PLINTH_TEST_RECORD_RECOVERY_DIR", &dir)
            .env("PLINTH_TEST_RECORD_RECOVERY_READY", &ready)
            .env("PLINTH_TEST_RECORD_RECOVERY_DONE", &done)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready.is_file() {
            assert!(child.try_wait().unwrap().is_none(), "the recovery child exited before becoming ready");
            assert!(std::time::Instant::now() < deadline, "the recovery child did not become ready");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        plinth_runtime::filelock::sweep_stale_locks();
        assert!(!done.is_file(), "the second process recovered while the first held the transaction lock");
        assert!(child.try_wait().unwrap().is_none(), "the second process is waiting for the record lock");
        drop(held);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "the recovery child failed: {status}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the recovery child stayed blocked after lock release");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(done.is_file());
        assert_eq!(std::fs::read(dir.join("engine.json")).unwrap(), new_engine);
        assert_eq!(std::fs::read(dir.join(MANIFEST_FILE)).unwrap(), b"new manifest");
        assert!(!journal.exists(), "the cross-process recovery removed the completed journal");
    }

    /// Two library roots can reach one engines folder through a junction or symlink. Their journal paths name the
    /// same file, so recovery through the second root must wait for the transaction lock held through the first.
    #[test]
    fn record_recovery_serializes_parent_aliases_across_processes() {
        let t = tempfile::tempdir().unwrap();
        let (dir_a, dir_b) = parent_aliased_builds(&t);
        std::fs::write(dir_a.join("engine.json"), b"old engine record").unwrap();
        std::fs::write(dir_a.join(MANIFEST_FILE), b"old manifest").unwrap();
        let changes = vec![
            ("engine.json".to_string(), Some(b"new engine record".to_vec())),
            (MANIFEST_FILE.to_string(), Some(b"new manifest".to_vec())),
        ];
        assert!(commit_record_changes_until(&dir_a, &changes, Some(MANIFEST_FILE)).is_err());
        assert_eq!(std::fs::canonicalize(record_journal_path(&dir_a).unwrap()).unwrap(), std::fs::canonicalize(record_journal_path(&dir_b).unwrap()).unwrap());
        let ready = t.path().join("child-ready");
        let done = t.path().join("child-done");
        let held = lock_record_changes(&dir_a).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["build_manifest::tests::record_recovery_child", "--exact", "--test-threads=1"])
            .env("PLINTH_TEST_RECORD_RECOVERY_DIR", &dir_b)
            .env("PLINTH_TEST_RECORD_RECOVERY_READY", &ready)
            .env("PLINTH_TEST_RECORD_RECOVERY_DONE", &done)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready.is_file() {
            assert!(child.try_wait().unwrap().is_none(), "the recovery child exited before becoming ready");
            assert!(std::time::Instant::now() < deadline, "the recovery child did not become ready");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        plinth_runtime::filelock::sweep_stale_locks();
        // The ready file is the child's deterministic entry barrier. Keep the lock held for a bounded observation
        // window: a broken, independent lock lets the child finish here; a shared lock leaves it waiting for release.
        let observe_until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < observe_until && !done.is_file() {
            assert!(child.try_wait().unwrap().is_none(), "the recovery child exited without completing recovery");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if done.is_file() || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the second library root recovered the shared journal while the first root held its transaction lock");
        }
        drop(held);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "the recovery child failed: {status}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the recovery child stayed blocked after lock release");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(done.is_file());
        assert_eq!(std::fs::read(dir_b.join("engine.json")).unwrap(), b"new engine record");
        assert_eq!(std::fs::read(dir_b.join(MANIFEST_FILE)).unwrap(), b"new manifest");
        assert!(!record_journal_path(&dir_a).unwrap().exists());
    }

    /// Aliasing only the build folder, rather than its parent engines folder, must still produce one cross-process lock.
    #[test]
    fn record_lock_serializes_individual_build_aliases_across_processes() {
        let t = tempfile::tempdir().unwrap();
        let (dir_a, dir_b) = individually_aliased_builds(&t);
        let ready = t.path().join("child-ready");
        let done = t.path().join("child-done");
        let held = lock_record_changes(&dir_a).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["build_manifest::tests::record_lock_child", "--exact", "--test-threads=1"])
            .env("PLINTH_TEST_RECORD_LOCK_DIR", &dir_b)
            .env("PLINTH_TEST_RECORD_LOCK_READY", &ready)
            .env("PLINTH_TEST_RECORD_LOCK_DONE", &done)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready.is_file() {
            assert!(child.try_wait().unwrap().is_none(), "the lock child exited before becoming ready");
            assert!(std::time::Instant::now() < deadline, "the lock child did not become ready");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let observe_until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < observe_until && !done.is_file() {
            assert!(child.try_wait().unwrap().is_none(), "the lock child exited without taking its lock");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if done.is_file() || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("aliases of one build took independent transaction locks");
        }
        drop(held);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "the lock child failed: {status}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the lock child stayed blocked after lock release");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(done.is_file());
    }

    /// The shared folder itself can be read-only while the build and journal parent remain writable. Record locking
    /// must not add a write requirement above either location, and must not leave files inside the package build.
    #[test]
    fn record_commit_does_not_write_to_a_protected_shared_parent() {
        #[cfg(unix)]
        if rerun_protected_parent_test_as_nobody("build_manifest::tests::record_commit_does_not_write_to_a_protected_shared_parent") {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let (shared, alias, _, build) = protected_parent_aliases(&t);
        std::fs::write(build.join("engine.json"), b"old engine record").unwrap();
        let _protection = protect_shared_folder(&shared);
        assert!(std::fs::OpenOptions::new().write(true).create_new(true).open(shared.join(".write-probe")).is_err());
        commit_record_changes(&alias, &[("engine.json".to_string(), Some(b"new engine record".to_vec()))]).unwrap();
        assert_eq!(std::fs::read(build.join("engine.json")).unwrap(), b"new engine record");
        assert!(!record_journal_path(&alias).unwrap().exists());
        assert!(!shared.join(".locks").exists());
        assert_eq!(std::fs::read_dir(&build).unwrap().count(), 1, "the package build gained a lock or temporary file");
    }

    #[test]
    fn protected_parent_recovers_idempotently_and_serializes_aliases() {
        #[cfg(unix)]
        if rerun_protected_parent_test_as_nobody("build_manifest::tests::protected_parent_recovers_idempotently_and_serializes_aliases") {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let (shared, alias_a, alias_b, build) = protected_parent_aliases(&t);
        std::fs::write(build.join("engine.json"), b"old engine record").unwrap();
        std::fs::write(build.join(MANIFEST_FILE), b"old manifest").unwrap();
        let journal = RecordJournal {
            schema: RECORD_JOURNAL_SCHEMA,
            dir_name: build.file_name().unwrap().to_string_lossy().into_owned(),
            entries: vec![
                RecordJournalEntry {
                    path: "engine.json".to_string(),
                    old: Some(hex::encode(b"old engine record")),
                    new: Some(hex::encode(b"new engine record")),
                },
                RecordJournalEntry {
                    path: MANIFEST_FILE.to_string(),
                    old: Some(hex::encode(b"old manifest")),
                    new: Some(hex::encode(b"new manifest")),
                },
            ],
        };
        std::fs::write(record_journal_path(&alias_a).unwrap(), serde_json::to_vec_pretty(&journal).unwrap()).unwrap();
        let _protection = protect_shared_folder(&shared);
        recover_pending_record_changes(&alias_a).unwrap();
        assert_eq!(std::fs::read(build.join("engine.json")).unwrap(), b"new engine record");
        assert_eq!(std::fs::read(build.join(MANIFEST_FILE)).unwrap(), b"new manifest");
        assert!(!record_journal_path(&alias_a).unwrap().exists());
        recover_pending_record_changes(&alias_b).unwrap();
        assert_eq!(std::fs::read(build.join("engine.json")).unwrap(), b"new engine record");
        assert_eq!(std::fs::read(build.join(MANIFEST_FILE)).unwrap(), b"new manifest");
        assert!(!shared.join(".locks").exists());

        let ready = t.path().join("child-ready");
        let done = t.path().join("child-done");
        let held = lock_record_changes(&alias_a).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["build_manifest::tests::record_lock_child", "--exact", "--test-threads=1"])
            .env("PLINTH_TEST_RECORD_LOCK_DIR", &alias_b)
            .env("PLINTH_TEST_RECORD_LOCK_READY", &ready)
            .env("PLINTH_TEST_RECORD_LOCK_DONE", &done)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        while !ready.is_file() {
            assert!(child.try_wait().unwrap().is_none(), "the protected-alias lock child exited before becoming ready");
            assert!(std::time::Instant::now() < deadline, "the protected-alias lock child did not become ready");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let observe_until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < observe_until && !done.is_file() {
            assert!(child.try_wait().unwrap().is_none(), "the protected-alias lock child exited without taking its lock");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if done.is_file() || child.try_wait().unwrap().is_some() {
            let _ = child.kill();
            let _ = child.wait();
            panic!("protected parent aliases took independent record locks");
        }
        drop(held);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "the protected-alias lock child failed: {status}");
                break;
            }
            assert!(std::time::Instant::now() < deadline, "the protected-alias lock child stayed blocked after release");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(done.is_file());
        assert_eq!(std::fs::read_dir(&build).unwrap().count(), 2, "the package build gained a lock or temporary file");
    }

    #[test]
    fn shared_record_lock_paths_follow_the_actual_build_and_keep_legacy_fallbacks() {
        let t = tempfile::tempdir().unwrap();
        let (parent_a, parent_b) = parent_aliased_builds(&t);
        assert_eq!(shared_record_lock_path(&parent_a).unwrap(), shared_record_lock_path(&parent_b).unwrap());
        let direct = t.path().join("real").join("engines").join("strata").join("0.1.84-hip_rdna4");
        assert_eq!(shared_record_lock_path(&parent_a).unwrap(), shared_record_lock_path(&direct).unwrap(), "direct and aliased spellings must not split the shared lock");
        assert_ne!(record_lock_path(&parent_a), record_lock_path(&parent_b), "the compatibility paths stay distinct");
        let individual_t = tempfile::tempdir().unwrap();
        let (build_a, build_b) = individually_aliased_builds(&individual_t);
        assert_eq!(shared_record_lock_path(&build_a).unwrap(), shared_record_lock_path(&build_b).unwrap());

        let other = t.path().join("real").join("engines").join("strata").join("0.1.83-hip_rdna4");
        std::fs::create_dir_all(&other).unwrap();
        assert_ne!(shared_record_lock_path(&parent_a).unwrap(), shared_record_lock_path(&other).unwrap(), "independent builds keep independent locks");
        let separate = library_build(&t);
        assert_ne!(shared_record_lock_path(&parent_a).unwrap(), shared_record_lock_path(&separate).unwrap(), "an unrelated library is not folded into the shared lock");

        let external = t.path().join("external-source").join("build");
        std::fs::create_dir_all(&external).unwrap();
        assert_eq!(shared_record_lock_path(&external).unwrap(), None);
        let legacy = record_lock_path(&external).unwrap();
        recover_pending_record_changes(&external).unwrap();
        assert!(!legacy.exists(), "a read without a journal creates no lock in an external import folder");
        assert!(!external.parent().unwrap().join(".locks").exists(), "external imports gain no new lock directory");
    }

    #[test]
    fn an_ordinary_build_takes_the_legacy_and_shared_locks_that_old_callers_also_use() {
        let t = tempfile::tempdir().unwrap();
        let dir = library_build(&t);
        let paths = record_lock_paths(&dir).unwrap();
        assert_eq!(paths.len(), 2, "the legacy lock and alias-safe shared lock are both held: {paths:?}");
        let held = lock_record_changes(&dir).unwrap();
        for legacy in [record_lock_path(&dir).unwrap(), shared_record_lock_path(&dir).unwrap().unwrap()] {
            let old_caller = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&legacy).unwrap();
            assert!(old_caller.try_lock().is_err(), "the held transaction excludes a caller using {}", legacy.display());
        }
        drop(held);
    }

    #[test]
    fn a_shared_record_lock_survives_deleting_and_recreating_the_build() {
        let t = tempfile::tempdir().unwrap();
        let (dir, _) = parent_aliased_builds(&t);
        let canonical = std::fs::canonicalize(&dir).unwrap();
        let shared = shared_record_lock_path(&dir).unwrap().unwrap();
        assert!(!shared.starts_with(&canonical));
        let held = lock_record_changes(&dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let contender = std::fs::OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&shared).unwrap();
        assert!(contender.try_lock().is_err(), "replacing the build must not replace its locked record file");
        drop(held);
        contender.lock().unwrap();
    }

    #[test]
    fn a_shared_lock_open_failure_preserves_records_and_the_old_journal_state() {
        let t = tempfile::tempdir().unwrap();
        let (dir, _) = parent_aliased_builds(&t);
        std::fs::write(dir.join("engine.json"), b"old engine record").unwrap();
        let shared = shared_record_lock_path(&dir).unwrap().unwrap();
        std::fs::create_dir_all(&shared).unwrap(); // a directory at the lock path makes open fail deterministically
        let journal = record_journal_path(&dir).unwrap();
        let changes = vec![("engine.json".to_string(), Some(b"new engine record".to_vec()))];
        assert!(commit_record_changes(&dir, &changes).is_err());
        assert_eq!(std::fs::read(dir.join("engine.json")).unwrap(), b"old engine record");
        assert!(!journal.exists(), "a lock acquisition failure cannot create a new transaction journal");
        std::fs::remove_dir_all(&shared).unwrap();
        commit_record_changes(&dir, &changes).unwrap();
        assert_eq!(std::fs::read(dir.join("engine.json")).unwrap(), b"new engine record");
        assert!(!journal.exists(), "a successful retry leaves no transaction journal");
    }

    #[test]
    fn a_folder_that_is_as_recorded_verifies_and_every_difference_is_named() {
        let t = folder();
        write(t.path(), EngineId::Basalt, "v1", up()).unwrap();
        let m = verify(t.path()).unwrap();
        assert_eq!(m.files.len(), 2, "{:?}", m.files);
        assert!(m.files.iter().any(|f| f.path == "bin/e.exe" && f.size == 3));
        // changed
        std::fs::write(t.path().join("bin").join("e.exe"), b"EXE").unwrap();
        assert!(verify(t.path()).unwrap_err().contains("bin/e.exe was changed"));
        std::fs::write(t.path().join("bin").join("e.exe"), b"exe").unwrap();
        assert!(verify(t.path()).is_ok());
        // added
        std::fs::write(t.path().join("evil.dll"), b"x").unwrap();
        assert!(verify(t.path()).unwrap_err().contains("evil.dll was added"));
        std::fs::remove_file(t.path().join("evil.dll")).unwrap();
        // removed
        std::fs::remove_file(t.path().join("engine.json")).unwrap();
        assert!(verify(t.path()).unwrap_err().contains("engine.json is missing"));
    }

    #[test]
    fn the_reader_tells_a_missing_manifest_from_one_that_is_there_but_unusable() {
        let t = folder();
        assert_eq!(read(t.path()), ManifestState::Missing, "no file at all");
        // present, but not JSON
        std::fs::write(t.path().join(MANIFEST_FILE), b"not json").unwrap();
        match read(t.path()) {
            ManifestState::Bad(why) => assert!(why.contains("not valid JSON"), "{why}"),
            other => panic!("a manifest that is not JSON is bad, not {other:?}"),
        }
        assert!(verify(t.path()).unwrap_err().contains("there but cannot be used"));
        // present, valid JSON, but another schema than this Plinth writes
        let mut m = BuildManifest { schema: SCHEMA + 1, engine: EngineId::Basalt, version: "v1".into(), upstream: up(), files: vec![], created_at: "2026-12-01T00:00:00.000Z".into() };
        std::fs::write(t.path().join(MANIFEST_FILE), serde_json::to_vec(&m).unwrap()).unwrap();
        match read(t.path()) {
            ManifestState::Bad(why) => assert!(why.contains("schema 2"), "{why}"),
            other => panic!("a manifest of another schema is bad, not {other:?}"),
        }
        // present, but cannot be read (a folder where the file should be)
        std::fs::remove_file(t.path().join(MANIFEST_FILE)).unwrap();
        std::fs::create_dir(t.path().join(MANIFEST_FILE)).unwrap();
        match read(t.path()) {
            ManifestState::Bad(why) => assert!(why.contains("cannot be read"), "{why}"),
            other => panic!("an unreadable manifest is bad, not {other:?}"),
        }
        std::fs::remove_dir(t.path().join(MANIFEST_FILE)).unwrap();
        // and one that is there and whole is present
        m.schema = SCHEMA;
        std::fs::write(t.path().join(MANIFEST_FILE), serde_json::to_vec(&m).unwrap()).unwrap();
        assert!(matches!(read(t.path()), ManifestState::Present(_)));
    }

    /// Writes `engine.json` into `dir`: `manifest` is the field a Plinth from the feature on writes (`None` is a record from before
    /// the field existed).
    fn write_record(dir: &Path, created_at: &str, manifest: Option<bool>) {
        let mut j = serde_json::json!({ "engine": "basalt", "version": "v1", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "server_exe": "bin/e.exe", "bin_dir": "bin", "components": {}, "imported_from": null, "created_at": created_at });
        if let Some(m) = manifest {
            j["manifest"] = serde_json::json!(m);
        }
        std::fs::write(dir.join("engine.json"), j.to_string()).unwrap();
    }

    #[test]
    fn a_build_without_a_manifest_is_legacy_only_through_an_old_record_with_a_valid_time() {
        let t = folder();
        std::fs::remove_file(t.path().join("engine.json")).unwrap();
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("install record cannot be read"), "a folder with no install record is not an install from before manifests");
        // the old record shape has no `manifest` field, and still parses
        write_record(t.path(), "2026-01-01T00:00:00.000Z", None);
        assert_eq!(installed_before_manifests(t.path()), Ok(()), "installed before manifests existed");
        // exactly the moment the feature landed is not before it
        write_record(t.path(), MANIFEST_SINCE, None);
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("is not before the manifest feature"));
        write_record(t.path(), "2026-12-07T05:15:50Z", None);
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("is not before the manifest feature"));
        // offsets and fractions are parsed as times, not compared as text: Plinth writes UTC, but an RFC 3339 time may carry its own
        write_record(t.path(), "2026-12-07T13:15:48+08:00", None);
        assert_eq!(installed_before_manifests(t.path()), Ok(()), "one second before the feature, written with its original offset");
        write_record(t.path(), "2026-12-07T05:15:48.500Z", None);
        assert_eq!(installed_before_manifests(t.path()), Ok(()), "a fraction does not matter");
        // a record with the field is from a Plinth that writes manifests: a missing one there is a fault, whatever the time says
        write_record(t.path(), "2026-01-01T00:00:00.000Z", Some(true));
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("install record says an install manifest was written"));
        write_record(t.path(), MANIFEST_SINCE, Some(true));
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("install record says an install manifest was written"));
        // and `false` is a folder put in by hand, which is not an install from before manifests either
        write_record(t.path(), "2026-01-01T00:00:00.000Z", Some(false));
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("installed without an install manifest"));
    }

    #[test]
    fn an_empty_partial_or_garbled_install_time_is_never_legacy() {
        let t = folder();
        for bad in [
            "",
            " ",
            "not a time",
            "2026-12-07",
            "2026-12-07T05:15",
            "2026-12-07 05:15:49",
            "2026-12-07T05:15:49",
            "2026-12-07T05:15:49.Z",
            "2026-12-07T05:15:49.1234567890Z",
            "2026-02-30T00:00:00Z",
            "2026-12-07T24:00:00Z",
            "2026-12-07T05:15:60Z",
            "2026-12-07T05:15:49+8:00",
            "2026-12-07T05:15:49Zx",
        ] {
            write_record(t.path(), bad, None);
            let why = installed_before_manifests(t.path()).unwrap_err();
            assert!(why.contains("the install record time is not a valid RFC 3339 time"), "{bad:?}: {why}");
        }
    }

    #[test]
    fn the_rfc3339_reader_takes_real_times_and_refuses_everything_else() {
        // the epoch the library's formatter tests use: 2026-12-06T17:30:45Z
        assert_eq!(parse_rfc3339_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_utc("2026-12-06T17:30:45Z"), Some(1_796_578_245));
        // the same moment written with an offset, a fraction, lowercase and `+00:00`
        let since = parse_rfc3339_utc(MANIFEST_SINCE).unwrap();
        assert_eq!(parse_rfc3339_utc("2026-12-07T13:15:49+08:00"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07T06:45:49+01:30"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07T05:15:49.999Z"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07T05:15:49+00:00"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07t05:15:49z"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07T05:15:49-01:00"), Some(since + 3600));
        // leap years come from the calendar, not from a fixed table
        assert!(parse_rfc3339_utc("2024-02-29T00:00:00Z").is_some());
        assert!(parse_rfc3339_utc("2000-02-29T00:00:00Z").is_some());
        assert!(parse_rfc3339_utc("2023-02-29T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2100-02-29T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-13-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-00-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-00T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-32T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:60:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00+24:00").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00+00:60").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00ZZ").is_none());
        assert!(parse_rfc3339_utc("+026-01-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-1-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00 Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00Z ").is_none());
        assert!(parse_rfc3339_utc("الوقت").is_none());
    }

    #[test]
    fn a_manifest_has_to_name_the_build_it_sits_in() {
        let t = folder();
        write(t.path(), EngineId::Basalt, "v1", up()).unwrap();
        let m = verify(t.path()).unwrap();
        assert!(m.check_build(EngineId::Basalt, "v1").is_ok());
        assert!(m.check_build(EngineId::Strata, "v1").unwrap_err().contains("another engine"));
        assert!(m.check_build(EngineId::Basalt, "v2").unwrap_err().contains("version v1"));
    }

    #[test]
    fn no_manifest_means_not_verified() {
        let t = folder();
        assert_eq!(read(t.path()), ManifestState::Missing);
        assert!(verify(t.path()).unwrap_err().contains("no install manifest"));
        std::fs::write(t.path().join(MANIFEST_FILE), b"not json").unwrap();
        assert!(verify(t.path()).is_err());
    }

    #[test]
    fn an_interrupted_record_change_recovers_to_the_prepared_state_and_is_idempotent() {
        let t = folder();
        write(t.path(), EngineId::Basalt, "v1", up()).unwrap();
        let old_manifest = std::fs::read(t.path().join(MANIFEST_FILE)).unwrap();
        let new_engine = br#"{"engine":"basalt","version":"v1","changed":true}"#.to_vec();
        let identity = br#"{"control_version":"strata-control 0.1.83"}"#.to_vec();
        let mut changes = BTreeMap::new();
        changes.insert("engine.json".to_string(), Some(new_engine.clone()));
        changes.insert("derived-identity.json".to_string(), Some(identity.clone()));
        let new_manifest = render_with_changes(t.path(), EngineId::Basalt, "v1", up(), &changes).unwrap();
        let ordered = vec![
            ("derived-identity.json".to_string(), Some(identity.clone())),
            ("engine.json".to_string(), Some(new_engine.clone())),
            (MANIFEST_FILE.to_string(), Some(new_manifest)),
        ];
        assert!(commit_record_changes_until(t.path(), &ordered, Some(MANIFEST_FILE)).is_err(), "the fault injection stops before the manifest");
        assert_eq!(std::fs::read(t.path().join("engine.json")).unwrap(), new_engine, "the earlier record was written");
        assert_eq!(std::fs::read(t.path().join(MANIFEST_FILE)).unwrap(), old_manifest, "the manifest was not yet written");
        assert!(record_journal_path(t.path()).unwrap().is_file(), "the recovery journal is left behind");
        // read()/verify() completes the prepared change from the journal and removes it.
        let state = read(t.path());
        assert!(matches!(state, ManifestState::Present(_)), "{state:?}");
        assert!(!record_journal_path(t.path()).unwrap().exists(), "the journal is removed after recovery");
        let m = verify(t.path()).expect("the recovered build verifies");
        assert_eq!(m.files.iter().find(|f| f.path == "engine.json").unwrap().sha256, plinth_core::hash::sha256_bytes(&new_engine));
        assert_eq!(m.files.iter().find(|f| f.path == "derived-identity.json").unwrap().sha256, plinth_core::hash::sha256_bytes(&identity));
        assert_eq!(std::fs::read(t.path().join("engine.json")).unwrap(), new_engine);
        // Reading or verifying again changes nothing.
        assert!(verify(t.path()).is_ok());
        assert_eq!(std::fs::read(t.path().join("engine.json")).unwrap(), new_engine);
    }

    #[test]
    fn a_normal_record_change_removes_an_absent_identity_and_verifies() {
        let t = folder();
        write(t.path(), EngineId::Basalt, "v1", up()).unwrap();
        let mut changes = BTreeMap::new();
        changes.insert("derived-identity.json".to_string(), None);
        let new_manifest = render_with_changes(t.path(), EngineId::Basalt, "v1", up(), &changes).unwrap();
        let ordered = vec![
            ("derived-identity.json".to_string(), None),
            (MANIFEST_FILE.to_string(), Some(new_manifest)),
        ];
        commit_record_changes(t.path(), &ordered).unwrap();
        assert!(!record_journal_path(t.path()).unwrap().exists());
        assert!(!t.path().join("derived-identity.json").exists());
        assert!(verify(t.path()).is_ok());
    }

    #[test]
    fn the_source_has_to_be_the_release_that_is_being_installed() {
        let t = folder();
        write(t.path(), EngineId::Basalt, "v1", up()).unwrap();
        let m = verify(t.path()).unwrap();
        let a = up().assets;
        assert!(m.check_source(EngineId::Basalt, "v1", &a).is_ok());
        assert!(m.check_source(EngineId::Strata, "v1", &a).unwrap_err().contains("another engine"));
        assert!(m.check_source(EngineId::Basalt, "v2", &a).unwrap_err().contains("release v1"));
        let other = vec![UpstreamAsset { sha256: "cd".repeat(32), ..a[0].clone() }];
        assert!(m.check_source(EngineId::Basalt, "v1", &other).unwrap_err().contains("a.zip"));
        let mut weak = m.clone();
        weak.upstream.trust = ChecksumTrust::MirrorOnly;
        assert!(weak.check_source(EngineId::Basalt, "v1", &a).unwrap_err().contains("did not come from GitHub"));
    }
}
