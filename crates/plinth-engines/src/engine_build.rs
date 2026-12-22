//! Builds of engines that are more than one flat folder: Strata and PolyStrata (engine folder plus a
//! Python control server), Basalt (engine, Python service, CUDA runtime).
//!
//! A build lives in `<library>/engines/<engine>/<version>-<backend>/` with an `engine.json`. The
//! engine files are hardlinked from the existing install (same volume, no extra disk). The Python
//! interpreter and control-server tree are recorded by absolute path and used in place: a
//! virtual environment cannot be moved by linking its files, and the control tree is large.
//! Nothing here writes into the folder the build came from.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::adapter::{Progress, ProgressEvent};
use crate::error::{Error, IoContext, Result};
use crate::library::{utc_iso, Library};
use crate::types::*;

pub mod strata_pair;

const ENGINE_JSON: &str = "engine.json";

pub(crate) fn is_import_metadata_file(name: &str) -> bool {
    [ENGINE_JSON, "plinth-caps.json", "plinth-caps.json.tmp"].iter().any(|owned| name.eq_ignore_ascii_case(owned))
}
const ROOT_PREFIX: &str = "root:";
/// `lib:<relative path>`: a part shared between builds that lives below the library root
/// (`components/<id>/...`), recorded relative so a moved library still works.
const LIB_PREFIX: &str = "lib:";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EngineJson {
    engine: EngineId,
    version: String,
    backend: Backend,
    commit: Option<String>,
    mode: InstallMode,
    /// Path of the main executable relative to the build folder.
    server_exe: String,
    /// Folder holding the executable, relative to the build folder.
    bin_dir: String,
    /// `root:<relative path>` for parts linked into the build folder, otherwise an absolute path.
    components: BTreeMap<String, String>,
    imported_from: Option<PathBuf>,
    created_at: String,
    /// `Some(true)` when the Plinth that wrote this record wrote the install manifest next to it (every trusted install and update
    /// from the manifest feature on); `Some(false)` for a folder put in by hand, which has none; absent in records from before the
    /// field, which is what the legacy path is recognised from. Keeping the field optional keeps those records readable.
    #[serde(default)]
    manifest: Option<bool>,
    /// Locator only. Managed use always requires the verified pair reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    strata_pair: Option<strata_pair::Pair>,
}

/// One file or folder to hardlink into the build folder.
#[derive(Debug, Clone)]
pub struct LinkItem {
    pub from: PathBuf,
    /// Relative to the build folder.
    pub to: PathBuf,
}

pub struct BuildMeta {
    pub build: BuildRef,
    pub commit: Option<String>,
    pub server_exe_rel: PathBuf,
    /// `(name, relative path inside the build folder)`
    pub linked_components: Vec<(String, PathBuf)>,
    /// `(name, absolute path used in place)`
    pub external_components: Vec<(String, PathBuf)>,
    /// `(name, path relative to the library root)`: shared components installed by Plinth.
    pub library_components: Vec<(String, PathBuf)>,
    pub imported_from: PathBuf,
}

fn rel_string(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// The build in `dir` (a folder with an `engine.json`), if it is complete. An unfinished journaled record update is
/// recovered first; a build whose records cannot be recovered is not returned (launch planning uses the checked reader
/// to report the reason).
pub fn installed_from(dir: &Path) -> Option<InstalledBuild> {
    installed_from_checked(dir).ok().flatten()
}

/// [`installed_from`] with the reason an interrupted build-record update could not be recovered.
pub(crate) fn installed_from_checked(dir: &Path) -> std::result::Result<Option<InstalledBuild>, String> {
    crate::build_manifest::recover_pending_record_changes(dir)?;
    Ok(installed_from_recovered(dir))
}

fn installed_from_recovered(dir: &Path) -> Option<InstalledBuild> {
    let j: EngineJson = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).ok()?).ok()?;
    if let Some(pair) = &j.strata_pair {
        if dir.file_name()?.to_str()? != pair.directory() {
            return None;
        }
    }
    installed_record(dir, j)
}

fn installed_record(dir: &Path, j: EngineJson) -> Option<InstalledBuild> {
    let server_exe = dir.join(&j.server_exe);
    if !server_exe.is_file() {
        return None;
    }
    let library_root = dir.ancestors().nth(3);
    let components = j
        .components
        .iter()
        .map(|(k, v)| {
            let path = if let Some(rel) = v.strip_prefix(ROOT_PREFIX) {
                dir.join(rel)
            } else if let (Some(rel), Some(root)) = (v.strip_prefix(LIB_PREFIX), library_root) {
                root.join(rel)
            } else {
                PathBuf::from(v)
            };
            (k.clone(), path)
        })
        .collect();
    Some(InstalledBuild {
        build: BuildRef { engine: j.engine, version: j.version, backend: j.backend },
        root: dir.to_path_buf(),
        bin_dir: if j.bin_dir.is_empty() { dir.to_path_buf() } else { dir.join(&j.bin_dir) },
        server_exe,
        mode: j.mode,
        commit: j.commit,
        components,
    })
}

/// When the install record of the build in `dir` (`engine.json`) was written, and whether it says an install manifest was written
/// next to it. This is what the legacy no-manifest path is decided from (see `build_manifest::installed_before_manifests`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRecord {
    /// As Plinth writes it (`utc_iso`), to be parsed as an RFC 3339 time by whoever compares it.
    pub created_at: String,
    /// `Some(true)` when the record says a manifest was written next to it, `Some(false)` for a folder put in by hand, `None` for a
    /// record from before the field existed.
    pub manifest: Option<bool>,
}

/// The install record of the build in `dir` (`engine.json`), or `None` when it cannot be read as one.
pub fn install_record(dir: &Path) -> Option<InstallRecord> {
    crate::build_manifest::recover_pending_record_changes(dir).ok()?;
    let j: EngineJson = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).ok()?).ok()?;
    Some(InstallRecord { created_at: j.created_at, manifest: j.manifest })
}

/// Whether `dir` holds a complete, readable Plinth engine record for `engine` (even if its executable is gone: an
/// interrupted or damaged install folder whose record still proves it belongs to this engine's install).
pub(crate) fn install_record_is_for(dir: &Path, engine: EngineId) -> bool {
    if crate::build_manifest::recover_pending_record_changes(dir).is_err() {
        return false;
    }
    std::fs::read(dir.join(ENGINE_JSON))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<EngineJson>(&bytes).ok())
        .is_some_and(|j| j.engine == engine)
}

/// The folder an installed build was imported from, when its record says it was imported from one. A build Plinth
/// downloaded has none (`mode: downloaded`), and a record that cannot be read answers nothing.
pub fn imported_from(dir: &Path) -> Option<PathBuf> {
    crate::build_manifest::recover_pending_record_changes(dir).ok()?;
    let j: EngineJson = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).ok()?).ok()?;
    if j.mode == InstallMode::Downloaded {
        return None;
    }
    j.imported_from
}

/// The identity of the directory `path` names (volume and file number), read from the directory itself. `None` when it
/// cannot be opened, cannot be read, or is not a directory: then nothing is claimed about it.
fn dir_identity(path: &Path) -> Option<plinth_runtime::filelock::FileIdentity> {
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    {
        // a directory can only be opened with this flag; without it the open fails and the answer is "not known"
        use std::os::windows::fs::OpenOptionsExt;
        open.custom_flags(0x0200_0000); // FILE_FLAG_BACKUP_SEMANTICS
    }
    let file = open.open(path).ok()?;
    if !file.metadata().ok()?.is_dir() {
        return None;
    }
    plinth_runtime::filelock::file_identity(&file)
}

/// Whether two paths name one directory on disk: the same volume and file number, read from the directories
/// themselves. A spelling that differs (a `..` step, a short 8.3 path, a junction and its target, another case where
/// the file system does not tell cases apart) is the same directory; two directories that differ only in case on a file
/// system that does tell cases apart are two directories. When either identity cannot be read, nothing is claimed.
fn same_dir(a: &Path, b: &Path) -> bool {
    match (dir_identity(a), dir_identity(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

/// Whether two paths are the same file on disk (volume and file number), not two files of the same name and content.
fn same_file(a: &Path, b: &Path) -> bool {
    match (plinth_runtime::filelock::identity_of(a), plinth_runtime::filelock::identity_of(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

/// Test-only compatibility view of real links for probes that still pass metadata alone. Production callers use the
/// path-aware shared classifier so Cloud Files placeholders are not mistaken for links.
#[cfg(test)]
#[allow(dead_code)]
fn is_link(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true; // FILE_ATTRIBUTE_REPARSE_POINT
        }
    }
    false
}

/// The regular files below `dir`, by their path relative to it (`/`). `None` when anything is in the way of a complete
/// list: a folder that cannot be read, an entry whose kind cannot be read, an entry that is neither a file nor a
/// folder, or a link of any kind below the folder (following one could walk out of the folder or never end). Without a
/// complete list nothing is compared. The folder itself may be reached through a link - its identity is what says which
/// folder this is.
fn files_below(dir: &Path, skip: &dyn Fn(&str) -> bool) -> Option<BTreeMap<String, PathBuf>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        // a folder that cannot be listed is not an empty folder
        for e in std::fs::read_dir(&d).ok()? {
            let e = e.ok()?;
            let p = e.path();
            // the entry's own kind, never the kind of what a link points at; Cloud Files placeholders are
            // regular entries, while links and unconfirmed reparse points end the walk
            let meta = std::fs::symlink_metadata(&p).ok()?;
            if crate::reparse::metadata_is_link(&p, &meta) {
                return None;
            }
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            if !meta.is_file() {
                return None;
            }
            let rel = p.strip_prefix(dir).ok()?.to_string_lossy().replace('\\', "/");
            if skip(&rel) {
                continue;
            }
            out.insert(rel, p);
        }
    }
    Some(out)
}

/// Whether the build folder and the folder it was imported from still hold the same files: the same relative paths,
/// each the same file on disk. A file added, removed or replaced in either folder ends this.
fn files_are_the_same(build_root: &Path, source: &Path) -> bool {
    let library_file = |rel: &str| {
        let name = rel.rsplit('/').next().unwrap_or(rel);
        is_import_metadata_file(name) || crate::caps::record::is_record_name(rel) || rel == crate::build_manifest::MANIFEST_FILE
    };
    let (Some(built), Some(from)) = (files_below(build_root, &library_file), files_below(source, &|_| false)) else {
        return false;
    };
    built.len() == from.len() && built.iter().all(|(rel, p)| from.get(rel).is_some_and(|q| same_file(p, q)))
}

/// Whether the capabilities record of a build was written by the import itself: at the latest a few minutes after the
/// build's install record. A record written later belongs to a build that was started again and probed anew; it says
/// what the build is now, not what was imported.
fn written_by_the_import(created_at: &str, written_at: &str) -> bool {
    match (crate::build_manifest::parse_rfc3339_utc(created_at), crate::build_manifest::parse_rfc3339_utc(written_at)) {
        // the record is written right after the install record (a second apart at most); five minutes is the window
        (Some(created), Some(written)) => written + 5 >= created && written <= created + 300,
        _ => false,
    }
}

/// Whether `source` still is the folder `build` was imported from, and still is what the build was made from.
///
/// The evidence is the build's own record and the files themselves, and all of it has to be there:
///
/// * `engine.json` says the build was imported (never downloaded) from a folder that is `source` - a folder of the same
///   name or version elsewhere is not that folder;
/// * the build is a hardlinked copy, so every file of the build is a file of `source` and the other way round: the same
///   relative path and the same file on disk, which a file added, removed or replaced in either folder ends;
/// * the executable is still the bytes the library recorded for the build when it was imported
///   (`plinth-caps.json`, written by that import), which an edit in place ends.
///
/// Anything that cannot be read, and any evidence that is missing (no record of a source folder, a build used where it
/// stands, no capabilities record, one written long after the import), answers `false`: without evidence nothing is
/// claimed about the folder.
pub fn source_still_is(build: &InstalledBuild, source: &Path, source_exe: &Path) -> bool {
    if crate::build_manifest::recover_pending_record_changes(&build.root).is_err() {
        return false;
    }
    let Ok(bytes) = std::fs::read(build.root.join(ENGINE_JSON)) else { return false };
    let Ok(j) = serde_json::from_slice::<EngineJson>(&bytes) else { return false };
    if j.mode != InstallMode::Hardlinked {
        return false;
    }
    if !j.imported_from.as_deref().is_some_and(|from| same_dir(from, source)) {
        return false;
    }
    if !same_file(&build.server_exe, source_exe) {
        return false;
    }
    let mut notes = Vec::new();
    let Some(now) = crate::caps::record::Now::of(build, &mut notes) else { return false };
    let Some(rec) = crate::caps::record::read_valid(build, &now, &mut notes) else { return false };
    let Ok(digest) = crate::download::sha256_file(source_exe) else { return false };
    if rec.key.exe_sha256 != digest {
        return false;
    }
    if !written_by_the_import(&j.created_at, &rec.written_at) {
        return false;
    }
    files_are_the_same(&build.root, source)
}

/// The old recovery name was `<build-folder>.replaced-<pid>-<counter>`; only that exact suffix shape is treated as a
/// parked copy, so a legitimate build whose version contains `.replaced-` is still listed.
fn is_unprefixed_recovery_name(name: &str) -> bool {
    let Some((base, suffix)) = name.rsplit_once(".replaced-") else { return false };
    let mut parts = suffix.split('-');
    let (Some(pid), Some(counter), None) = (parts.next(), parts.next(), parts.next()) else { return false };
    !base.is_empty()
        && !pid.is_empty()
        && !counter.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && counter.bytes().all(|b| b.is_ascii_digit())
}

/// The candidate build folders of `engine` in the library: directories that are not dot-prefixed unfinished installs,
/// old parked recovery copies, or links and unconfirmed reparse points.
fn candidate_build_dirs(lib: &Library, engine: EngineId) -> Vec<PathBuf> {
    std::fs::read_dir(lib.engines_dir(engine))
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    // Dot-prefixed entries are unfinished installs and parked recovery copies; a `.replaced-<pid>-<n>`
                    // suffix is the old unprefixed recovery name some builds left behind. Neither is an installed version.
                    if name.starts_with('.') || is_unprefixed_recovery_name(&name) {
                        return false;
                    }
                    // A link or unconfirmed reparse point where a build folder belongs is never followed or
                    // listed; a Cloud Files placeholder folder is a regular entry and is checked by its record.
                    let path = e.path();
                    std::fs::symlink_metadata(&path).is_ok_and(|m| !crate::reparse::metadata_is_link(&path, &m) && m.is_dir())
                })
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default()
}

/// Human version order: digit runs compare by value (`120a` is newer than `89`, `0.1.10`
/// newer than `0.1.9`), and the remaining runs compare as text.
pub(crate) fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut ai, mut bi) = (a.as_bytes(), b.as_bytes());
    loop {
        let Some((&ac, &bc)) = ai.first().zip(bi.first()) else {
            return ai.len().cmp(&bi.len()).then_with(|| a.cmp(b));
        };
        let a_digit = ac.is_ascii_digit();
        let b_digit = bc.is_ascii_digit();
        let a_end = ai.iter().position(|&c| c.is_ascii_digit() != a_digit).unwrap_or(ai.len());
        let b_end = bi.iter().position(|&c| c.is_ascii_digit() != b_digit).unwrap_or(bi.len());
        if a_digit && b_digit {
            let a_num = &ai[..a_end];
            let b_num = &bi[..b_end];
            let a_trim = &a_num[a_num.iter().position(|&c| c != b'0').unwrap_or(a_num.len())..];
            let b_trim = &b_num[b_num.iter().position(|&c| c != b'0').unwrap_or(b_num.len())..];
            let ord = a_trim.len().cmp(&b_trim.len()).then_with(|| a_trim.cmp(b_trim));
            if ord != Ordering::Equal {
                return ord;
            }
        } else if a_digit != b_digit {
            return if a_digit { Ordering::Greater } else { Ordering::Less };
        } else {
            let ord = ai[..a_end].iter().map(u8::to_ascii_lowercase).cmp(bi[..b_end].iter().map(u8::to_ascii_lowercase));
            if ord != Ordering::Equal {
                return ord;
            }
        }
        ai = &ai[a_end..];
        bi = &bi[b_end..];
    }
}

fn order_installed_builds(lib: &Library, engine: EngineId, mut v: Vec<InstalledBuild>) -> Vec<InstalledBuild> {
    v.sort_by(|a, b| version_cmp(&b.build.version, &a.build.version).then_with(|| a.root.cmp(&b.root)));
    crate::active::put_active_first(lib, engine, &mut v);
    v
}

/// Builds of `engine` in the library: the active one first (`active.json`, written by an update or a rollback), then
/// the others, newest first. Without a pointer the newest build is first.
///
/// llama.cpp is asked, not read here: its installer and importer write a release record of their own
/// ([`crate::llama_cpp::builds`]) rather than the multi-part `engine.json` this module reads, so this module's
/// reader finds nothing there. Delegating to [`crate::llama_cpp::builds::installed`] is what makes one library
/// answer one list — `plinth engine list`, `plinth run`, `plinth instance create` and the 0.1.x migration name
/// the same builds. A second reader of the same folders is the bug issue #179 fixed in `status`, not the design.
pub fn installed_builds(lib: &Library, engine: EngineId) -> Vec<InstalledBuild> {
    if engine == EngineId::LlamaCpp {
        return crate::llama_cpp::builds::installed(lib);
    }
    let mut paths = candidate_build_dirs(lib, engine);
    if engine == EngineId::Strata {
        paths.extend(strata_pair::registered_dirs(lib));
    }
    let v: Vec<InstalledBuild> = paths
        .into_iter()
        .filter_map(|path| {
            if path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(strata_pair::PREFIX)) {
                strata_pair::installed_registered(&path).ok()
            } else {
                installed_from(&path)
            }
        })
        .collect();
    order_installed_builds(lib, engine, v)
}

/// Parse an explicit build selection (`<version>-<backend>`, `<version>:<backend>`, `<version>/<backend>`).
/// This only names the identity; whether that build is installed is decided by [`selected_build`].
pub fn parse_build_ref(engine: EngineId, text: &str) -> Option<BuildRef> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let parse_backend = |b: &str| serde_json::from_value::<Backend>(serde_json::Value::String(b.to_string())).ok();
    let (version, backend) = if let Some(pair) = text.split_once(':').or_else(|| text.split_once('/')) {
        pair
    } else {
        text.rsplit_once('-')?
    };
    let backend = parse_backend(backend)?;
    if version.trim().is_empty() {
        return None;
    }
    Some(BuildRef { engine, version: version.to_string(), backend })
}

enum ActivePointerState {
    Absent,
    Present(String),
    Broken,
}

/// Reads `active.json` once. A file that exists but cannot be read or parsed is `Broken`, never `Absent`.
fn active_pointer_state(lib: &Library, engine: EngineId) -> ActivePointerState {
    let path = lib.engines_dir(engine).join("active.json");
    match std::fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<crate::active::ActivePointer>(&bytes) {
            Ok(pointer) => ActivePointerState::Present(pointer.active),
            Err(_) => ActivePointerState::Broken,
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ActivePointerState::Absent,
        Err(_) => ActivePointerState::Broken,
    }
}

/// A build selection together with the pointer state from one read of `active.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildSelection {
    pub build: Option<InstalledBuild>,
    /// True only when `active.json` does not exist; a present but unreadable or unresolved pointer is false.
    pub active_absent: bool,
}

/// Resolve an explicit choice or the active/first-installed default, reading `active.json` once so a
/// caller can distinguish an absent pointer from a broken one consistently with the selected build.
pub fn selected_build_state(lib: &Library, engine: EngineId, explicit: Option<&BuildRef>) -> BuildSelection {
    let installed = installed_builds(lib, engine);
    if let Some(wanted) = explicit {
        return BuildSelection { build: installed.into_iter().find(|b| &b.build == wanted), active_absent: false };
    }
    match active_pointer_state(lib, engine) {
        ActivePointerState::Present(active) => BuildSelection {
            build: installed.into_iter().find(|b| crate::active::dir_name(b) == active),
            active_absent: false,
        },
        ActivePointerState::Broken => BuildSelection { build: None, active_absent: false },
        ActivePointerState::Absent => BuildSelection { build: installed.into_iter().next(), active_absent: true },
    }
}

/// The build selected for `engine`. An explicit choice is matched exactly and a miss stays `None`
/// (never another build). Without one, `active.json` is followed exactly: a pointer naming a missing
/// build, or an unreadable pointer file, stays `None`; only a library with no active pointer keeps
/// the old first-installed default. Catalog, fit, prepare and load all use this one rule.
pub fn selected_build(lib: &Library, engine: EngineId, explicit: Option<&BuildRef>) -> Option<InstalledBuild> {
    selected_build_state(lib, engine, explicit).build
}

/// What a load or fit without an explicit build should use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultBuildChoice {
    /// Pin this installed build: the active pointer, or a non-llama engine's first-installed default.
    Pinned(BuildRef),
    /// Leave the build to the adapter (llama.cpp's hardware-aware compatible-build choice), or no build is installed.
    Unpinned,
    /// `active.json` exists but does not resolve to an installed build.
    MissingActive,
}

/// The default build choice shared by management `load` and `/models/fit` when the request names no build.
/// For llama.cpp a library without an `active.json` must keep the adapter's hardware-aware selection rather
/// than pin the first build in backend-rank order; for Strata it must keep the model-aware fallback to the
/// build whose converted files are ready rather than pin the newest installation. An active pointer and
/// explicit choices still pin exactly in both cases, and a broken pointer is never treated as absent.
pub fn default_build_choice(lib: &Library, engine: EngineId) -> DefaultBuildChoice {
    let selection = selected_build_state(lib, engine, None);
    if selection.active_absent {
        if matches!(engine, EngineId::LlamaCpp | EngineId::Strata) {
            return DefaultBuildChoice::Unpinned;
        }
        return match selection.build {
            Some(build) => DefaultBuildChoice::Pinned(build.build),
            None => DefaultBuildChoice::Unpinned,
        };
    }
    match selection.build {
        Some(build) => DefaultBuildChoice::Pinned(build.build),
        None => DefaultBuildChoice::MissingActive,
    }
}

/// [`installed_builds`] for a launch or build selection. Damage to an unselected build does not block a healthy explicit
/// choice or the healthy active default. Selecting the damaged build itself (explicitly or as the active default) reports
/// its recovery error; if every candidate is damaged, the first such error is reported instead of a misleading `NoBuild`.
pub(crate) fn installed_builds_checked(lib: &Library, engine: EngineId, selected: Option<&BuildRef>) -> Result<Vec<InstalledBuild>> {
    if engine == EngineId::LlamaCpp {
        return Ok(crate::llama_cpp::builds::installed(lib));
    }
    let selected_name = selected.map(BuildRef::dir_name);
    let active_name = selected.is_none().then(|| crate::active::read(lib, engine)).flatten().map(|p| p.active);
    let mut paths = candidate_build_dirs(lib, engine);
    if engine == EngineId::Strata {
        paths.extend(strata_pair::registered_dirs(lib));
    }
    let mut v = Vec::new();
    let mut first_damage = None;
    for path in paths {
        let pair = path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(strata_pair::PREFIX));
        let outcome = if pair {
            strata_pair::installed_registered(&path)
                .map(Some)
                .map_err(|e| e.to_string())
        } else {
            installed_from_checked(&path)
        };
        match outcome {
            Ok(Some(b)) => v.push(b),
            Ok(None) => {}
            Err(why) => {
                let err = Error::Unsupported(format!(
                    "The build records in {} could not be recovered: {why}. Nothing was started or changed; the record journal is kept there.",
                    path.display()
                ));
                let name = path.file_name().map(|n| n.to_string_lossy());
                if name.as_deref() == selected_name.as_deref() || name.as_deref() == active_name.as_deref() {
                    return Err(err);
                }
                first_damage.get_or_insert(err);
            }
        }
    }
    if selected.is_none() && v.is_empty() {
        if let Some(err) = first_damage {
            return Err(err);
        }
    }
    Ok(order_installed_builds(lib, engine, v))
}

/// Cross-process lock for one destination build folder, held while its existing shape is compared and
/// the folder is imported or published. The lock file lives under `<library>/.locks/imports`, keyed by
/// engine and destination name; it is reused and never deleted, and the OS releases it if the holder exits.
/// It is deliberately outside `engines/<engine>/` so a failed or refused import leaves no engine entries.
#[derive(Debug)]
pub struct DestinationLock {
    _file: File,
}

/// Serializes every compare-and-import decision for one destination build folder across processes.
pub fn lock_destination(lib: &Library, engine: EngineId, name: &str) -> Result<DestinationLock> {
    let dir = lib.root().join(".locks").join("imports");
    std::fs::create_dir_all(&dir).at(&dir)?;
    let key = plinth_core::hash::sha256_bytes(format!("{}\0{name}", engine.as_str()).as_bytes());
    let path = dir.join(format!("{}-{key}.lock", engine.as_str()));
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .at(&path)?;
    file.lock().map_err(|source| Error::Io { path, source })?;
    Ok(DestinationLock { _file: file })
}

/// Hardlinks every item into the build folder and writes `engine.json`. Idempotent: a build that
/// is already there is returned as it is. Fails (and removes the links it made) when a link cannot
/// be made, for example across volumes; nothing is ever copied.
pub fn import_build(lib: &Library, meta: &BuildMeta, items: &[LinkItem], sink: &dyn Progress) -> Result<InstalledBuild> {
    let _destination = lock_destination(lib, meta.build.engine, &meta.build.dir_name())?;
    import_build_in_locked_destination(lib, meta, items, sink)
}

/// [`import_build`] for a caller that already holds the destination lock, so its shape comparison
/// and the import are one serialized decision.
pub(crate) fn import_build_in_locked_destination(lib: &Library, meta: &BuildMeta, items: &[LinkItem], sink: &dyn Progress) -> Result<InstalledBuild> {
    let dest = lib.build_dir(meta.build.engine, &meta.build.dir_name());
    match installed_from_checked(&dest) {
        Ok(Some(done)) => return Ok(done),
        Ok(None) => {}
        Err(why) => {
            return Err(Error::Unsupported(format!(
                "The existing build records in {} could not be recovered: {why}. Nothing was imported or changed; the record journal is kept there.",
                dest.display()
            )))
        }
    }
    let task = format!("import {} {}", meta.build.engine, meta.build.dir_name());
    let mut files = Vec::new();
    for it in items {
        collect_files(&it.from, &it.to, &mut files)?;
    }
    files.retain(|(_, rel)| {
        let mut parts = rel.components().filter(|p| !matches!(p, std::path::Component::CurDir));
        let Some(name) = parts.next().and_then(|p| p.as_os_str().to_str()) else { return true };
        parts.next().is_some() || !is_import_metadata_file(name)
    });
    let total = files.len() as u64;
    let mut made: Vec<PathBuf> = Vec::new();
    for (i, (from, to)) in files.iter().enumerate() {
        let target = dest.join(to);
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).at(p)?;
        }
        match std::fs::hard_link(from, &target) {
            Ok(()) => {
                made.push(target);
                sink.event(ProgressEvent { task: task.clone(), done_bytes: i as u64 + 1, total_bytes: Some(total), message: None });
            }
            Err(_) => {
                // Another volume: the build stays where the person keeps it and the library only records where it is
                // (issue #39, part 5). Nothing is copied and the folder is never written to; only the links made so far go.
                for m in &made {
                    let _ = std::fs::remove_file(m);
                }
                return write_referenced(&dest, meta, items);
            }
        }
    }
    write_engine_json(&dest, meta, InstallMode::Hardlinked, false)?;
    let built = installed_from(&dest).ok_or_else(|| Error::NoBuild { engine: meta.build.engine.label().into() })?;
    // what the imported build can do, found out and recorded in the library's copy of the folder (a failure here never fails the import)
    let _ = crate::caps::record_build(lib, &built);
    Ok(built)
}

/// The record of a build used where it is: the executable, its folder and every linked part are absolute paths into the
/// folder the person keeps, so nothing is copied and nothing in that folder changes. The library folder holds the record
/// (and, for a shared component, a link Plinth made itself).
pub(crate) fn write_referenced(dest: &Path, meta: &BuildMeta, items: &[LinkItem]) -> Result<InstalledBuild> {
    let source_path = |rel: &Path| items.iter().find_map(|it| {
        if it.to == Path::new(".") {
            Some(it.from.join(rel))
        } else {
            let remainder = rel.strip_prefix(&it.to).ok()?;
            Some(if remainder.as_os_str().is_empty() { it.from.clone() } else { it.from.join(remainder) })
        }
    });
    let server = source_path(&meta.server_exe_rel).filter(|p| p.is_file())
        .ok_or_else(|| Error::Unsupported(format!("the build in {} has no {} to record", meta.imported_from.display(), meta.server_exe_rel.display())))?;
    let mut components: BTreeMap<String, String> = BTreeMap::new();
    for (name, rel) in &meta.linked_components {
        let from = source_path(rel).unwrap_or_else(|| meta.imported_from.join(rel));
        components.insert(name.clone(), from.to_string_lossy().into_owned());
    }
    for (name, rel) in &meta.library_components {
        components.insert(name.clone(), format!("{LIB_PREFIX}{}", rel_string(rel)));
    }
    for (name, path) in &meta.external_components {
        components.insert(name.clone(), path.to_string_lossy().into_owned());
    }
    let json = EngineJson {
        engine: meta.build.engine,
        version: meta.build.version.clone(),
        backend: meta.build.backend,
        commit: meta.commit.clone(),
        mode: InstallMode::Referenced,
        server_exe: server.to_string_lossy().into_owned(),
        bin_dir: server.parent().map(rel_string).unwrap_or_default(),
        components,
        imported_from: Some(meta.imported_from.clone()),
        created_at: utc_iso(std::time::SystemTime::now()),
        manifest: Some(false),
        strata_pair: None,
    };
    std::fs::create_dir_all(dest).at(dest)?;
    let path = dest.join(ENGINE_JSON);
    std::fs::write(&path, serde_json::to_vec_pretty(&json).map_err(|source| Error::Json { path: path.clone(), source })?).at(&path)?;
    installed_from(dest).ok_or_else(|| Error::NoBuild { engine: meta.build.engine.label().into() })
}
/// Writes `engine.json` into `dir` (which must already hold the build files). Used by the
/// importer, and by the installers on their staging folder before it is renamed into place.
/// For an installed build `meta.imported_from` is ignored when `mode` is `Downloaded`.
/// `manifest` says whether the caller writes the install manifest next to it right away: `true` for a trusted install or update
/// (from the manifest feature on), `false` for a folder imported by hand, which has none.
pub fn write_engine_json(dir: &Path, meta: &BuildMeta, mode: InstallMode, manifest: bool) -> Result<()> {
    let mut components = BTreeMap::new();
    for (name, rel) in &meta.linked_components {
        components.insert(name.clone(), format!("{ROOT_PREFIX}{}", rel_string(rel)));
    }
    for (name, rel) in &meta.library_components {
        components.insert(name.clone(), format!("{LIB_PREFIX}{}", rel_string(rel)));
    }
    for (name, path) in &meta.external_components {
        components.insert(name.clone(), path.to_string_lossy().into_owned());
    }
    let bin_dir = meta.server_exe_rel.parent().map(rel_string).unwrap_or_default();
    let json = EngineJson {
        engine: meta.build.engine,
        version: meta.build.version.clone(),
        backend: meta.build.backend,
        commit: meta.commit.clone(),
        mode,
        server_exe: rel_string(&meta.server_exe_rel),
        bin_dir,
        components,
        imported_from: (mode != InstallMode::Downloaded).then(|| meta.imported_from.clone()),
        created_at: utc_iso(std::time::SystemTime::now()),
        manifest: Some(manifest),
        strata_pair: None,
    };
    let path = dir.join(ENGINE_JSON);
    std::fs::create_dir_all(dir).at(dir)?;
    std::fs::write(&path, serde_json::to_vec_pretty(&json).map_err(|source| Error::Json { path: path.clone(), source })?).at(&path)
}

/// The bytes of an existing library build's `engine.json` with only the recorded `components` paths rewritten.
/// The component values are relative to `library_root` and recorded with the `lib:` prefix, exactly as an update writes
/// them. Used when the same engine version keeps its engine folder and only its Control companion is repaired.
pub fn rewritten_library_components(dir: &Path, library_root: &Path, updates: &[(&str, PathBuf)]) -> Result<Vec<u8>> {
    let path = dir.join(ENGINE_JSON);
    let bytes = std::fs::read(&path).at(&path)?;
    let mut j: serde_json::Value = serde_json::from_slice(&bytes).map_err(|source| Error::Json { path: path.clone(), source })?;
    let components = j
        .get_mut("components")
        .and_then(|v| v.as_object_mut())
        .ok_or_else(|| Error::Unsupported(format!("{} has no component record to share with a repaired Control", path.display())))?;
    for (name, target) in updates {
        let rel = target
            .strip_prefix(library_root)
            .map_err(|_| Error::Unsupported(format!("{} is outside the library", target.display())))?;
        components.insert((*name).to_string(), serde_json::Value::String(format!("{LIB_PREFIX}{}", rel_string(rel))));
    }
    serde_json::to_vec_pretty(&j).map_err(|source| Error::Json { path, source })
}

/// Rewrites only the recorded `components` paths of an existing library build's `engine.json`, atomically.
pub fn rewrite_library_components(dir: &Path, library_root: &Path, updates: &[(&str, PathBuf)]) -> Result<()> {
    let path = dir.join(ENGINE_JSON);
    let text = rewritten_library_components(dir, library_root, updates)?;
    let tmp = dir.join(".engine.json.tmp");
    std::fs::write(&tmp, text).at(&tmp)?;
    if let Err(source) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Io { path, source });
    }
    Ok(())
}

/// All regular files below `from` (or `from` itself), paired with their place below `to`.
fn collect_files(from: &Path, to: &Path, out: &mut Vec<(PathBuf, PathBuf)>) -> Result<()> {
    let meta = std::fs::metadata(from).at(from)?;
    if meta.is_file() {
        out.push((from.to_path_buf(), to.to_path_buf()));
        return Ok(());
    }
    for e in std::fs::read_dir(from).at(from)?.flatten() {
        collect_files(&e.path(), &to.join(e.file_name()), out)?;
    }
    Ok(())
}

/// The component key one runtime library of a build is recorded under: `runtime_dll:cudart64_13.dll` is the file itself
/// (issue #124). A scan writes one entry per library it found, so a folder that holds three of the four CUDA 13 DLLs keeps
/// the three instead of recording nothing, and whoever names what is missing can name it from disk.
pub const RUNTIME_DLL_KEY: &str = "runtime_dll:";

/// The library root of a build that sits in the usual `<library>/engines/<engine>/<name>` layout (a build
/// being staged directly in `<library>/engines/<engine>/.installing-…` is one too). `None` for a build kept
/// somewhere else (tests, or a folder outside a library).
pub(crate) fn library_root_of(build: &InstalledBuild) -> Option<PathBuf> {
    let engine_dir = build.root.parent()?;
    if engine_dir.file_name()? != build.build.engine.as_str() {
        return None;
    }
    let engines = engine_dir.parent()?;
    if engines.file_name()? != "engines" {
        return None;
    }
    engines.parent().map(Path::to_path_buf)
}

/// The isolated recovery environment folder of a build: outside the build folder so the files of a
/// downloaded build (and its install manifest) are never changed when a person prepares their `.venv`
/// with `uv sync --locked`. For a library build it is `<library>/venvs/<engine>/<build-folder-name>`;
/// for a build kept elsewhere it is a sibling `.plinth-env-<build-folder-name>` folder.
pub(crate) fn isolated_env_dir(build: &InstalledBuild) -> PathBuf {
    if let Some(lib) = library_root_of(build) {
        lib.join("venvs").join(build.build.engine.as_str()).join(build.build.dir_name())
    } else {
        let parent = build.root.parent().unwrap_or_else(|| Path::new("."));
        parent.join(format!(".plinth-env-{}", build.build.dir_name()))
    }
}

/// The interpreter in the isolated recovery environment of a downloaded build, when it exists. Imported
/// builds (hardlinked or referenced) keep their own `.venv` where the official launcher looks for it, so
/// only a downloaded build uses this isolated path.
pub(crate) fn isolated_env_python(build: &InstalledBuild) -> Option<PathBuf> {
    if build.mode != InstallMode::Downloaded {
        return None;
    }
    let venv = isolated_env_dir(build).join(".venv");
    let py = if cfg!(windows) { venv.join("Scripts").join("python.exe") } else { venv.join("bin").join("python") };
    py.is_file().then_some(py)
}

/// The folders a spawned engine process loads its own libraries from, in the order the loader tries them: the executable's
/// own folder first (Windows searches it before anything else, and it is the one place the person's `PATH` cannot outvote),
/// then the folders the build records for its runtime libraries (one per `runtime_dll:…` record, then `runtime_dir` itself),
/// then the interpreter's folder. The person's own `PATH` is kept by the caller, after these entries — never instead of them.
///
/// This is the whole of a child process's loader search path that Plinth can set: `SetDefaultDllDirectories` and
/// `AddDllDirectory` are per-process and are not inherited through `CreateProcess`, so a parent cannot add a directory to a
/// program it starts. The folders here are what the child is given, and the build's own executable folder (the loader's first
/// rule) is why an import puts the runtime DLLs beside the executable.
pub fn dll_search_dirs(build: &InstalledBuild) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![build.bin_dir.clone()];
    let mut add = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for (k, v) in &build.components {
        if k.starts_with(RUNTIME_DLL_KEY) {
            if let Some(d) = v.parent() {
                add(d.to_path_buf());
            }
        }
    }
    if let Some(rt) = build.components.get("runtime_dir") {
        add(rt.clone());
    }
    // A downloaded build's isolated recovery environment is put ahead of the carried/shared interpreter,
    // so `basalt serve`'s own `python` lookup on PATH finds the environment the person repaired for it.
    if let Some(py) = isolated_env_python(build).and_then(|p| p.parent().map(Path::to_path_buf)) {
        add(py);
    }
    if let Some(py) = build.components.get("python").and_then(|p| p.parent()) {
        add(py.to_path_buf());
    }
    out
}

/// The runtime files of `names` that are not reachable from `build`, by name, computed from disk at the folders
/// [`dll_search_dirs`] gives the spawned process (issue #124). A message that names what is missing is built from this, so a
/// build whose folder holds three of the four CUDA 13 DLLs is never told all four are absent.
pub fn missing_runtime_dlls(build: &InstalledBuild, names: &[&str]) -> Vec<String> {
    let dirs = dll_search_dirs(build);
    names.iter().filter(|n| !dirs.iter().any(|d| d.join(n).is_file())).map(|n| n.to_string()).collect()
}

/// Size of all files below `dir`.
pub fn tree_size(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return std::fs::metadata(dir).map(|m| m.len()).unwrap_or(0) };
    rd.flatten().map(|e| tree_size(&e.path())).sum()
}

/// Folders never searched when looking for a build: they hold models, derived files, runs or
/// large source trees, never an engine install.
const SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "__pycache__", "downloads", "build", "msvc", "sdk", "vsenv", "tmp", "packs", "derived", "runs",
    "models", "venv", "python", "tests", "test", "docs", "web",
];

/// Files called `name` (case-insensitive) below `root`, at most `depth` folders deep. Read-only.
pub fn find_files(root: &Path, name: &str, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, name, depth, &mut out);
    out
}

fn walk(dir: &Path, name: &str, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut subdirs = Vec::new();
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_file() && e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
            out.push(e.path());
        } else if t.is_dir() && depth > 0 {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if !n.starts_with('.') && !SKIP_DIRS.contains(&n.as_str()) {
                subdirs.push(e.path());
            }
        }
    }
    for d in subdirs {
        walk(&d, name, depth - 1, out);
    }
}

/// A Python interpreter that can run the control servers: `<venv>/Scripts/python.exe` found in or
/// below `root` (the interpreters of virtual environments carry the installed packages). On Unix the
/// venv layout is `<venv>/bin/python` (no `.exe`), so both spellings are looked for.
pub fn find_venv_python(root: &Path) -> Option<PathBuf> {
    // `venv` is on the skip list for engine searches, so look for it by name here.
    let mut rels = vec!["venv/Scripts/python.exe", "Scripts/python.exe", ".venv/Scripts/python.exe", "data/venv/Scripts/python.exe"];
    rels.extend(["venv/bin/python", "bin/python", ".venv/bin/python", "data/venv/bin/python"]);
    for rel in rels {
        let p = rel.split('/').fold(root.to_path_buf(), |acc, part| acc.join(part));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;

    #[test]
    fn build_text_parser_accepts_supported_separators_and_known_backends() {
        assert_eq!(parse_build_ref(EngineId::Ninfer, "120a-cuda13").unwrap().version, "120a");
        assert_eq!(parse_build_ref(EngineId::Ninfer, "120a-fast:cuda13").unwrap().version, "120a-fast");
        assert_eq!(parse_build_ref(EngineId::Ninfer, "86/cuda13").unwrap().backend, Backend::Cuda13);
        assert!(parse_build_ref(EngineId::Ninfer, "120a").is_none());
        assert!(parse_build_ref(EngineId::Ninfer, "120a-unknown").is_none());
    }

    #[test]
    fn installed_builds_order_versions_by_number_not_plain_string_order() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        written_build(&lib, EngineId::Ninfer, "89", Backend::Cuda13);
        written_build(&lib, EngineId::Ninfer, "120a", Backend::Cuda13);
        written_build(&lib, EngineId::Strata, "0.1.9", Backend::Cuda13);
        written_build(&lib, EngineId::Strata, "0.1.10", Backend::Cuda13);
        let ninfer: Vec<String> = installed_builds(&lib, EngineId::Ninfer).into_iter().map(|b| b.build.version).collect();
        assert_eq!(ninfer, ["120a", "89"]);
        let strata: Vec<String> = installed_builds(&lib, EngineId::Strata).into_iter().map(|b| b.build.version).collect();
        assert_eq!(strata, ["0.1.10", "0.1.9"]);
    }

    fn meta() -> BuildMeta {
        BuildMeta {
            build: BuildRef { engine: EngineId::Basalt, version: "v1".into(), backend: Backend::Cuda13 },
            commit: Some("abc".into()),
            server_exe_rel: PathBuf::from("src/bin/basalt.exe"),
            linked_components: vec![("serve_dir".into(), PathBuf::from("src/serve"))],
            external_components: vec![("python".into(), PathBuf::from(r"D:\venv\Scripts\python.exe"))],
            library_components: vec![],
            imported_from: PathBuf::from("proto"),
        }
    }

    #[test]
    fn import_hardlinks_the_tree_and_records_components() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("proto");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::create_dir_all(src.join("serve/sub")).unwrap();
        std::fs::write(src.join("bin/basalt.exe"), b"exe").unwrap();
        std::fs::write(src.join("serve/__init__.py"), b"x").unwrap();
        std::fs::write(src.join("serve/sub/a.py"), b"y").unwrap();
        let lib = Library::new(t.path().join("lib"));
        let items = [
            LinkItem { from: src.join("bin/basalt.exe"), to: PathBuf::from("src/bin/basalt.exe") },
            LinkItem { from: src.join("serve"), to: PathBuf::from("src/serve") },
        ];
        let b = import_build(&lib, &meta(), &items, &NoProgress).unwrap();
        assert_eq!(b.mode, InstallMode::Hardlinked);
        assert!(b.server_exe.ends_with("src/bin/basalt.exe") && b.server_exe.is_file());
        assert_eq!(b.bin_dir, b.root.join("src/bin"));
        assert!(b.components["serve_dir"].join("sub/a.py").is_file());
        assert_eq!(b.components["python"], PathBuf::from(r"D:\venv\Scripts\python.exe"));
        // the same bytes, not a copy: writing through one name shows through the other
        std::fs::write(&b.server_exe, b"exe2").unwrap();
        assert_eq!(std::fs::read(src.join("bin/basalt.exe")).unwrap(), b"exe2");
        // idempotent
        assert_eq!(import_build(&lib, &meta(), &items, &NoProgress).unwrap().root, b.root);
        assert_eq!(installed_builds(&lib, EngineId::Basalt).len(), 1);
        // a folder put in by hand has no install manifest, and its record says so
        assert_eq!(install_record(&b.root).unwrap().manifest, Some(false));
    }

    #[test]
    fn the_record_says_whether_the_install_manifest_was_written_and_old_records_still_read() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("v1-cuda13");
        std::fs::create_dir_all(dir.join("src/bin")).unwrap();
        std::fs::write(dir.join("src/bin/basalt.exe"), b"exe").unwrap();
        // a trusted install or update: the record says the manifest was written next to it
        write_engine_json(&dir, &meta(), InstallMode::Downloaded, true).unwrap();
        assert_eq!(install_record(&dir).unwrap().manifest, Some(true));
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).unwrap()).unwrap();
        assert_eq!(raw["manifest"], serde_json::json!(true));
        // a hand import writes no manifest, and says so
        write_engine_json(&dir, &meta(), InstallMode::Hardlinked, false).unwrap();
        assert_eq!(install_record(&dir).unwrap().manifest, Some(false));
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).unwrap()).unwrap();
        assert_eq!(raw["manifest"], serde_json::json!(false));
        // a record from before the field existed still reads, and does not claim a manifest
        let old = serde_json::json!({ "engine": "basalt", "version": "v1", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "server_exe": "src/bin/basalt.exe", "bin_dir": "src/bin", "components": {}, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z" });
        std::fs::write(dir.join(ENGINE_JSON), old.to_string()).unwrap();
        let b = installed_from(&dir).expect("an old record still makes a build");
        assert_eq!(b.build.version, "v1");
        assert_eq!(install_record(&dir), Some(InstallRecord { created_at: "2026-01-01T00:00:00.000Z".into(), manifest: None }));
    }

    /// The llama.cpp installer and importer write a release record of their own (`llama_cpp::builds`), not the
    /// multi-part one this module reads, so this list has to ask that engine. It is the list `plinth instance create`
    /// and the 0.1.x migration ask for: when it was empty for a library Plinth had just installed a build into,
    /// create refused with `no_build` while `engine list` and `run` named the build. The folder here is produced by
    /// the product's own write path ([`crate::llama_cpp::builds::test_build`], the last step of `engine install`),
    /// never by hand, so the two records cannot drift apart here again (issue #179: a second reader of the same
    /// folders reported an empty list).
    #[test]
    fn the_list_names_a_llama_cpp_build_the_installer_wrote() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        assert!(installed_builds(&lib, EngineId::LlamaCpp).is_empty(), "nothing installed yet");
        let written = crate::llama_cpp::builds::test_build(&lib, "b12971", Backend::Cuda13, &[("ggml-cuda.dll", b"x"), ("cudart64_13.dll", b"y")]);
        let listed = installed_builds(&lib, EngineId::LlamaCpp);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].build, written.build);
        assert_eq!(listed[0].build.version, "b12971");
        assert_eq!(listed[0].build.backend, Backend::Cuda13);
        assert_eq!(listed[0].server_exe, written.server_exe);
        assert!(listed[0].server_exe.is_file());
        // the engine's own list is the only answer: asking either way gives the same builds
        assert_eq!(listed, crate::llama_cpp::builds::installed(&lib));
        // the other engines keep reading their own records and nothing else
        assert!(installed_builds(&lib, EngineId::Basalt).is_empty());
    }

    #[test]
    fn default_load_keeps_llama_cpp_hardware_choice_and_explicit_or_active_pins() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let cuda = crate::llama_cpp::builds::test_build(&lib, "b200", Backend::Cuda13, &[]);
        let vulkan = crate::llama_cpp::builds::test_build(&lib, "b100", Backend::Vulkan, &[]);
        // The installed list ranks CUDA first even on a non-NVIDIA PC; that order must not become a default pin.
        assert_eq!(installed_builds(&lib, EngineId::LlamaCpp).first().map(|b| &b.build), Some(&cuda.build));
        assert_eq!(default_build_choice(&lib, EngineId::LlamaCpp), DefaultBuildChoice::Unpinned);
        // An explicit request still resolves exactly the requested installed build.
        assert_eq!(selected_build(&lib, EngineId::LlamaCpp, Some(&vulkan.build)).map(|b| b.build), Some(vulkan.build.clone()));
        // An explicit active pointer still pins that build.
        crate::active::write(&lib, EngineId::LlamaCpp, &vulkan.build.dir_name(), None, "default load test").unwrap();
        assert_eq!(default_build_choice(&lib, EngineId::LlamaCpp), DefaultBuildChoice::Pinned(vulkan.build.clone()));
        // A pointer whose build is gone stays an explicit missing selection, never another install.
        std::fs::remove_dir_all(&vulkan.root).unwrap();
        assert_eq!(default_build_choice(&lib, EngineId::LlamaCpp), DefaultBuildChoice::MissingActive);
        // Non-llama engines keep their active-or-first-installed default.
        let mut ninfer = meta();
        ninfer.build = BuildRef { engine: EngineId::Ninfer, version: "120a".into(), backend: Backend::Cuda13 };
        let dir = lib.build_dir(EngineId::Ninfer, &ninfer.build.dir_name());
        std::fs::create_dir_all(dir.join("src/bin")).unwrap();
        std::fs::write(dir.join("src/bin/basalt.exe"), b"exe").unwrap();
        write_engine_json(&dir, &ninfer, InstallMode::Downloaded, true).unwrap();
        assert_eq!(default_build_choice(&lib, EngineId::Ninfer), DefaultBuildChoice::Pinned(ninfer.build.clone()));
    }

    fn written_build(lib: &Library, engine: EngineId, version: &str, backend: Backend) -> BuildRef {
        let build = BuildRef { engine, version: version.into(), backend };
        let dir = lib.build_dir(engine, &build.dir_name());
        std::fs::create_dir_all(dir.join("src/bin")).unwrap();
        std::fs::write(dir.join("src/bin/basalt.exe"), b"exe").unwrap();
        let mut m = meta();
        m.build = build.clone();
        write_engine_json(&dir, &m, InstallMode::Downloaded, true).unwrap();
        build
    }

    #[test]
    fn strata_default_load_leaves_the_ready_conversion_fallback_unpinned_without_changing_pins() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old = written_build(&lib, EngineId::Strata, "0.1.74", Backend::Cuda13);
        let new = written_build(&lib, EngineId::Strata, "0.1.75", Backend::Cuda13);
        assert_eq!(installed_builds(&lib, EngineId::Strata).first().map(|b| &b.build), Some(&new));
        assert_eq!(
            default_build_choice(&lib, EngineId::Strata),
            DefaultBuildChoice::Unpinned,
            "no active pointer: Strata keeps the adapter's model-aware ready-conversion fallback"
        );
        // Explicit selections stay exact, installed or missing.
        assert_eq!(selected_build(&lib, EngineId::Strata, Some(&old)).map(|b| b.build), Some(old.clone()));
        assert_eq!(selected_build(&lib, EngineId::Strata, Some(&new)).map(|b| b.build), Some(new.clone()));
        let missing = BuildRef { engine: EngineId::Strata, version: "0.1.99".into(), backend: Backend::Cuda13 };
        assert!(selected_build(&lib, EngineId::Strata, Some(&missing)).is_none(), "a missing explicit build never falls back to another install");
        // A valid active pointer remains an exact pin.
        crate::active::write(&lib, EngineId::Strata, &old.dir_name(), Some(&new.dir_name()), "strata default test").unwrap();
        assert_eq!(default_build_choice(&lib, EngineId::Strata), DefaultBuildChoice::Pinned(old.clone()));
        // A broken pointer (missing build or unreadable file) stays MissingActive, never the unpinned fallback.
        std::fs::remove_dir_all(lib.build_dir(EngineId::Strata, &old.dir_name())).unwrap();
        assert_eq!(default_build_choice(&lib, EngineId::Strata), DefaultBuildChoice::MissingActive);
        let state = selected_build_state(&lib, EngineId::Strata, None);
        assert!(state.build.is_none() && !state.active_absent, "a pointer naming a missing build is present, not absent");
        std::fs::write(lib.engines_dir(EngineId::Strata).join("active.json"), b"{broken").unwrap();
        assert_eq!(default_build_choice(&lib, EngineId::Strata), DefaultBuildChoice::MissingActive);
        let state = selected_build_state(&lib, EngineId::Strata, None);
        assert!(state.build.is_none() && !state.active_absent, "an unreadable pointer is present, not absent");
        // Other non-llama engines still pin the newest installed build when there is no pointer.
        let poly_old = written_build(&lib, EngineId::Polystrata, "0.1.65", Backend::Cuda13);
        let poly_new = written_build(&lib, EngineId::Polystrata, "0.1.66", Backend::Cuda13);
        assert_eq!(selected_build(&lib, EngineId::Polystrata, Some(&poly_old)).map(|b| b.build), Some(poly_old.clone()));
        assert_eq!(default_build_choice(&lib, EngineId::Polystrata), DefaultBuildChoice::Pinned(poly_new));
    }

    #[test]
    fn find_files_skips_model_and_derived_folders() {
        let t = tempfile::tempdir().unwrap();
        for d in ["a/engine", "derived/x", "models/y"] {
            std::fs::create_dir_all(t.path().join(d)).unwrap();
            std::fs::write(t.path().join(d).join("Tool.EXE"), b"x").unwrap();
        }
        let found = find_files(t.path(), "tool.exe", 4);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].ends_with("a/engine/Tool.EXE") || found[0].ends_with(r"a\engine\Tool.EXE"));
    }
    /// A build on another volume (the hard link fails) is recorded where it is: the library holds the record, the executable
    /// and every part stay in the person's folder, which is not written to (issue #39, part 5).
    #[test]
    fn a_build_that_cannot_be_hardlinked_is_recorded_where_it_is() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("elsewhere");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::create_dir_all(src.join("serve")).unwrap();
        std::fs::write(src.join("bin/basalt.exe"), b"exe").unwrap();
        std::fs::write(src.join("serve/x.py"), b"x").unwrap();
        let lib = Library::new(t.path().join("lib"));
        let items = [
            LinkItem { from: src.join("bin/basalt.exe"), to: PathBuf::from("src/bin/basalt.exe") },
            LinkItem { from: src.join("serve"), to: PathBuf::from("src/serve") },
        ];
        let dest = lib.build_dir(EngineId::Basalt, &meta().build.dir_name());
        let b = write_referenced(&dest, &meta(), &items).unwrap();
        assert_eq!(b.mode, InstallMode::Referenced);
        assert_eq!(b.server_exe, src.join("bin/basalt.exe"), "the executable is used where the person keeps it");
        assert_eq!(b.components.get("serve_dir").map(PathBuf::as_path), Some(src.join("serve").as_path()));
        assert!(!dest.join("src").exists(), "nothing is copied into the library for a referenced build");
        assert!(src.join("bin/basalt.exe").is_file() && std::fs::read(src.join("bin/basalt.exe")).unwrap() == b"exe", "the source folder is untouched");
        // and it reads back from disk with the same absolute paths
        let again = installed_from(&dest).unwrap();
        assert_eq!((again.mode, again.server_exe), (InstallMode::Referenced, b.server_exe));
    }

    // ---- the evidence that a folder still is the source of an installed build ----

    /// A library holding one hardlinked build, and the folder it was imported from.
    struct Imported {
        _t: tempfile::TempDir,
        #[allow(dead_code)]
        lib: Library,
        build: InstalledBuild,
        source: PathBuf,
        exe: PathBuf,
    }

    fn source_files() -> Vec<(&'static str, &'static [u8])> {
        vec![("bin/basalt.exe", b"the executable of the folder"), ("serve/__init__.py", b"serve tree"), ("LICENSE", b"licence")]
    }

    /// The build as the import writes it: every file of the folder hardlinked into the build folder, the install record
    /// naming the folder, and the capabilities record the import writes right after it.
    fn imported(mode: InstallMode, imported_from: Option<PathBuf>, written_at: Option<String>) -> Imported {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let source = t.path().join("scan").join("basalt-v0.7.4-windows-x64");
        for (rel, bytes) in source_files() {
            let p = source.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
        }
        let dest = lib.build_dir(EngineId::Basalt, "v0.7.4-cuda13");
        let mut items = Vec::new();
        for (rel, _) in source_files() {
            items.push(LinkItem { from: source.join(rel), to: PathBuf::from(rel) });
        }
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Basalt, version: "v0.7.4".into(), backend: Backend::Cuda13 },
            commit: None,
            server_exe_rel: PathBuf::from("bin/basalt.exe"),
            linked_components: vec![],
            external_components: vec![],
            library_components: vec![],
            imported_from: imported_from.unwrap_or_else(|| source.clone()),
        };
        let build = match mode {
            InstallMode::Referenced => write_referenced(&dest, &meta, &items).unwrap(),
            _ => {
                std::fs::create_dir_all(&dest).unwrap();
                for it in &items {
                    let target = dest.join(&it.to);
                    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
                    std::fs::hard_link(&it.from, &target).unwrap();
                }
                write_engine_json(&dest, &meta, mode, false).unwrap();
                installed_from(&dest).unwrap()
            }
        };
        // the capabilities record the import writes: the exe's digest, size and modification time as they are now
        let mut notes = Vec::new();
        let now = crate::caps::record::Now::of(&build, &mut notes).expect("the build's executable can be read");
        let key = crate::caps::record::Key {
            exe_sha256: crate::download::sha256_file(&build.server_exe).unwrap(),
            exe_size: now.exe_size,
            exe_mtime_ns: now.exe_mtime_ns,
            control_digest: None,
        };
        let mut rec = crate::caps::record::Record::new(
            key,
            crate::caps::record::ControlRecord { state: "not_available".into(), python: None, error: None, files: vec![] },
        );
        if let Some(at) = written_at {
            rec.written_at = at;
        }
        crate::caps::record::write(&dest, &rec).unwrap();
        let exe = source.join("bin/basalt.exe");
        Imported { _t: t, lib, build, source, exe }
    }

    fn ordinary() -> Imported {
        imported(InstallMode::Hardlinked, None, None)
    }

    #[test]
    fn a_hardlinked_build_still_is_the_folder_it_was_imported_from() {
        let i = ordinary();
        assert_eq!(imported_from(&i.build.root).as_deref(), Some(i.source.as_path()), "the record names the folder it came from");
        assert!(source_still_is(&i.build, &i.source, &i.exe), "the folder is still what the build was made from");
    }

    #[test]
    fn the_same_folder_spelled_differently_is_still_the_source() {
        let i = ordinary();
        // another spelling of the same directory: through a `..` step
        let name = i.source.file_name().unwrap().to_string_lossy().to_string();
        let other = i.source.join("..").join(&name);
        assert!(source_still_is(&i.build, &other, &other.join("bin/basalt.exe")));
        // and, where the file system does not tell cases apart, in another case (a junction or a short 8.3 path is the
        // same folder for the same reason)
        if cfg!(windows) {
            let upper = i.source.parent().unwrap().join(name.to_uppercase());
            assert!(source_still_is(&i.build, &upper, &upper.join("bin/basalt.exe")), "another case is the same folder on Windows");
        }
        // on a file system that does tell cases apart, another case is another folder
        if cfg!(unix) {
            let upper = i.source.parent().unwrap().join(name.to_uppercase());
            assert!(!source_still_is(&i.build, &upper, &upper.join("bin/basalt.exe")), "on a case-sensitive file system another case is another folder");
        }
    }

    #[test]
    fn another_copy_of_the_same_release_is_not_the_source() {
        let i = ordinary();
        // a second folder with the same name, the same version and the same bytes: not the folder the build came from
        let copy = i.source.parent().unwrap().join("another-copy").join(i.source.file_name().unwrap());
        for (rel, bytes) in source_files() {
            let p = copy.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
        }
        assert!(!source_still_is(&i.build, &copy, &copy.join("bin/basalt.exe")), "a copy is not the source, however alike it is");
        assert!(!source_still_is(&i.build, &copy, &i.exe), "nor is a folder whose executable is the build's own");
    }

    #[test]
    fn a_file_added_removed_or_replaced_in_the_folder_ends_the_evidence() {
        // added
        let i = ordinary();
        std::fs::create_dir_all(i.source.join("tools")).unwrap();
        std::fs::write(i.source.join("tools/model_file.py"), b"a file the person added").unwrap();
        assert!(!source_still_is(&i.build, &i.source, &i.exe), "a file the folder did not have when it was imported");
        // removed
        let i = ordinary();
        std::fs::remove_file(i.source.join("LICENSE")).unwrap();
        assert!(!source_still_is(&i.build, &i.source, &i.exe), "a file that is gone from the folder");
        // replaced by another file of the same name and bytes (a new file on disk, not the one the build links)
        let i = ordinary();
        let p = i.source.join("LICENSE");
        let bytes = std::fs::read(&p).unwrap();
        std::fs::remove_file(&p).unwrap();
        std::fs::write(&p, bytes).unwrap();
        assert!(!source_still_is(&i.build, &i.source, &i.exe), "a file replaced in the folder is not the file the build was made from");
    }

    #[test]
    fn an_executable_edited_in_place_ends_the_evidence() {
        let i = ordinary();
        std::fs::write(&i.exe, b"an executable that is no longer the one that was imported").unwrap();
        assert!(!source_still_is(&i.build, &i.source, &i.exe), "the library's record of the executable no longer holds for it");
    }

    #[test]
    fn a_build_downloaded_or_used_where_it_stands_is_not_evidence() {
        let downloaded = imported(InstallMode::Downloaded, None, None);
        assert_eq!(imported_from(&downloaded.build.root), None, "a downloaded build names no folder");
        assert!(!source_still_is(&downloaded.build, &downloaded.source, &downloaded.exe));
        let referenced = imported(InstallMode::Referenced, None, None);
        assert!(!source_still_is(&referenced.build, &referenced.source, &referenced.exe), "a build used where it stands keeps no copy to compare with");
    }

    #[test]
    fn a_record_written_long_after_the_import_is_not_evidence() {
        let i = ordinary();
        let created = install_record(&i.build.root).unwrap().created_at;
        // the same record, written a day after the import: it belongs to a build that was started again
        let later = crate::library::utc_iso(std::time::SystemTime::now() + std::time::Duration::from_secs(86_400));
        assert!(!written_by_the_import(&created, &later));
        let i2 = imported(InstallMode::Hardlinked, None, Some(later));
        assert!(!source_still_is(&i2.build, &i2.source, &i2.exe));
        // and a record that is not a time at all proves nothing
        assert!(!written_by_the_import(&created, "yesterday"));
    }

    #[test]
    fn nothing_is_claimed_when_the_evidence_cannot_be_read() {
        let i = ordinary();
        std::fs::remove_file(i.build.root.join(crate::caps::record::RECORD_FILE)).unwrap();
        assert!(!source_still_is(&i.build, &i.source, &i.exe), "no capabilities record, no claim");
        let i = ordinary();
        assert!(!source_still_is(&i.build, &i.source, &i.source.join("bin/nothing.exe")), "an executable that is not there");
        let i = ordinary();
        std::fs::remove_file(i.build.root.join(ENGINE_JSON)).unwrap();
        assert_eq!(imported_from(&i.build.root), None);
    }

    /// Two real directories whose names differ only in case, holding the very same files (hardlinked from the build's
    /// source): the same file identities, another directory. A comparison of the spellings would call them one folder.
    #[cfg(unix)]
    #[test]
    fn two_directories_that_differ_only_in_case_are_not_one_folder() {
        let i = ordinary();
        let name = i.source.file_name().unwrap().to_string_lossy().to_string();
        let other = i.source.parent().unwrap().join(name.to_uppercase());
        for (rel, _) in source_files() {
            let p = other.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::hard_link(i.source.join(rel), &p).unwrap();
        }
        assert!(other.is_dir() && other != i.source, "two directories exist on this file system");
        assert!(!same_dir(&i.source, &other), "their identities differ, whatever their names have in common");
        assert!(
            !source_still_is(&i.build, &other, &other.join("bin/basalt.exe")),
            "a second directory that holds the build's own files is not the folder the build was imported from"
        );
        // and the folder it was imported from is still the source
        assert!(source_still_is(&i.build, &i.source, &i.exe));
    }

    /// A link below the folder is not followed: the walk must not leave the folder and must not go round for ever, and a
    /// folder that holds one is not evidence.
    #[cfg(unix)]
    #[test]
    fn a_folder_that_holds_a_link_is_not_evidence() {
        let i = ordinary();
        // a link that points back at the folder itself: a walk that followed it would never end
        std::os::unix::fs::symlink(&i.source, i.source.join("serve").join("loop")).unwrap();
        assert!(files_below(&i.source, &|_| false).is_none(), "a folder with a link in it has no complete list of files");
        assert!(!source_still_is(&i.build, &i.source, &i.exe), "so it is not evidence that the folder is unchanged");

        // and a link to a file outside the folder: it must not be read as a file of the folder
        let i = ordinary();
        let outside = i.source.parent().unwrap().join("a-file-outside.txt");
        std::fs::write(&outside, b"outside").unwrap();
        std::fs::remove_file(i.source.join("LICENSE")).unwrap();
        std::os::unix::fs::symlink(&outside, i.source.join("LICENSE")).unwrap();
        assert!(files_below(&i.source, &|_| false).is_none());
        assert!(!source_still_is(&i.build, &i.source, &i.exe));
    }

    /// The folder itself may be reached through a link: its identity is what says which folder it is.
    #[cfg(unix)]
    #[test]
    fn a_folder_reached_through_a_link_is_still_that_folder() {
        let i = ordinary();
        let alias = i.source.parent().unwrap().join("an-alias-of-the-folder");
        std::os::unix::fs::symlink(&i.source, &alias).unwrap();
        assert!(same_dir(&i.source, &alias), "a link to a folder is that folder");
        assert!(source_still_is(&i.build, &alias, &alias.join("bin/basalt.exe")), "the source may be named through a link");
    }

    /// The ordinary case, once more: the folder the build was imported from, unchanged, is the source.
    #[test]
    fn the_folder_the_build_was_imported_from_is_the_source() {
        let i = ordinary();
        assert!(same_dir(&i.source, &i.source));
        assert!(same_file(&i.build.server_exe, &i.exe));
        assert!(files_are_the_same(&i.build.root, &i.source));
        assert!(source_still_is(&i.build, &i.source, &i.exe));
    }

    /// A folder that cannot be opened, or is not a directory, is not the source.
    #[test]
    fn a_folder_that_cannot_be_read_is_not_the_source() {
        let i = ordinary();
        assert!(!same_dir(&i.source, &i.source.join("bin/basalt.exe")), "a file is not a directory");
        assert!(!same_dir(&i.source, &i.source.join("nothing-here")), "a folder that is not there has no identity");
        let gone = i.source.parent().unwrap().join("gone");
        assert!(!source_still_is(&i.build, &gone, &gone.join("bin/basalt.exe")), "a folder that is not there is not the source");
    }

    // ---- Cloud Files reparse points are regular entries, unknown reparse points stay links ----

    const TAG_CLOUD: u32 = 0x9000_001A;
    const TAG_CLOUD_F: u32 = 0x9000_F01A;
    const TAG_ONEDRIVE: u32 = 0x8000_0021;
    const TAG_UNKNOWN: u32 = 0x8000_0017;

    fn write_build(lib: &Library, name: &str, exe: &[u8]) {
        let dest = lib.build_dir(EngineId::Basalt, name);
        std::fs::create_dir_all(dest.join("src/bin")).unwrap();
        std::fs::write(dest.join("src/bin/basalt.exe"), exe).unwrap();
        write_engine_json(&dest, &meta(), InstallMode::Downloaded, true).unwrap();
    }

    #[test]
    fn cloud_marked_builds_are_discovered_while_unknown_and_unreadable_tags_stay_hidden() {
        use crate::reparse::testing;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dest = lib.build_dir(EngineId::Basalt, "v1-cuda13");
        write_build(&lib, "v1-cuda13", b"cloud build exe");
        for tag in [TAG_CLOUD, TAG_CLOUD_F, TAG_ONEDRIVE] {
            testing::with_tag(&dest, tag, || {
                let listed = installed_builds(&lib, EngineId::Basalt);
                assert_eq!(listed.len(), 1, "cloud tag {tag:#010x} must stay discoverable");
                assert_eq!(listed[0].root, dest);
            });
        }
        for tag in [0xA000_0003, 0xA000_000C, TAG_UNKNOWN, 0x8000_0023, 0x8000_9999] {
            testing::with_tag(&dest, tag, || {
                assert!(installed_builds(&lib, EngineId::Basalt).is_empty(), "protected tag {tag:#010x} must not be listed");
            });
        }
        testing::with_unreadable(&dest, || {
            assert!(installed_builds(&lib, EngineId::Basalt).is_empty(), "an unreadable tag is never confirmed as a build");
        });

        // A cloud tag never proves ownership: a folder without engine.json is still not a build.
        let foreign = lib.build_dir(EngineId::Basalt, "v2-cuda13");
        std::fs::create_dir_all(&foreign).unwrap();
        std::fs::write(foreign.join("my-notes.txt"), b"person folder").unwrap();
        testing::with_tag(&foreign, TAG_CLOUD, || {
            let listed = installed_builds(&lib, EngineId::Basalt);
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].root, dest, "only the folder with a complete engine record is listed");
        });
        assert_eq!(std::fs::read(foreign.join("my-notes.txt")).unwrap(), b"person folder");
    }

    #[test]
    fn cloud_marked_entries_in_an_imported_source_stay_evidence_while_unknown_tags_end_it() {
        use crate::reparse::testing;
        let i = ordinary();
        testing::with_tag(&i.source.join("LICENSE"), TAG_CLOUD, || {
            assert!(files_below(&i.source, &|_| false).is_some(), "a cloud placeholder file is still a file");
            assert!(source_still_is(&i.build, &i.source, &i.exe), "a cloud placeholder file is still the same hardlinked file");
        });
        testing::with_tag(&i.source.join("serve"), TAG_ONEDRIVE, || {
            assert!(files_below(&i.source, &|_| false).is_some(), "a cloud placeholder folder is still walked as a folder");
            assert!(source_still_is(&i.build, &i.source, &i.exe));
        });
        testing::with_tag(&i.source.join("LICENSE"), TAG_UNKNOWN, || {
            assert!(files_below(&i.source, &|_| false).is_none(), "an unknown reparse tag ends the walk");
            assert!(!source_still_is(&i.build, &i.source, &i.exe));
        });
        testing::with_unreadable(&i.source.join("serve"), || {
            assert!(files_below(&i.source, &|_| false).is_none(), "an unreadable tag ends the walk");
            assert!(!source_still_is(&i.build, &i.source, &i.exe));
        });
    }

}
