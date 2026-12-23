//! Library root layout (ADR 0002, "Data root") and import of model folders the user already has.
//!
//! ```text
//! <library>/store/            plinth-core CAS
//! <library>/models/<owner>/<repo>/<revision>/plinth.manifest.json  + materialised file links
//! <library>/engines/<engine>/<version>/
//! <library>/derived/<fingerprint>/       and .model-digests.json, .library-index.json (Plinth's own records)
//! <library>/runs/<yyyymmdd-hhmmss>-<engine>/
//! <library>/downloads/        .part + .part.json, and quarantine/
//! ```

pub mod binding_recovery;
mod import;
pub mod settings_lock;
pub use import::{canonical_import_source, is_projector_file, is_weight_file, replacement_ids_at, scan_import, scan_import_with_projectors, shard_of, ImportCandidate, ImportScan, ModelFormat, StandardSplitNotListed, UnavailableProjector, SCAN_MAX_DEPTH, SCAN_MAX_FILES};

use std::{collections::{HashMap, HashSet}, fs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};

use plinth_core::cas::{Cas, CopyPolicy};
use plinth_core::msg::Coded;
use plinth_core::manifest::{Role, Variant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::hardware::HardwareProfile;

pub const MANIFEST_FILE: &str = "plinth.manifest.json";

/// A Hub native set is committed as one directory, keyed by source commit and weights path.
pub fn native_hub_commit(dir: &Path) -> Option<&str> {
    let (revision, key) = dir.file_name()?.to_str()?.split_once('-')?;
    (revision.len() == 40 && key.len() == 16 && revision.bytes().chain(key.bytes()).all(|b| b.is_ascii_hexdigit())).then_some(revision)
}

pub fn native_hub_manifest(dir: &Path) -> Option<Variant> {
    let revision = native_hub_commit(dir)?;
    let variant = Variant::load(&dir.join(MANIFEST_FILE)).ok()?;
    let owner = dir.parent()?.parent()?.file_name()?.to_str()?;
    let repo = dir.parent()?.file_name()?.to_str()?;
    let mut weights = variant.files.iter().filter(|f| f.role == Role::Weights);
    let file = weights.next()?;
    let digest = plinth_core::hash::sha256_bytes(file.path.as_bytes());
    let (source_repo, source_file) = variant.id.split_once('@')?;
    if weights.next().is_some() || !source_repo.eq_ignore_ascii_case(&format!("{owner}/{repo}")) || source_file != format!("{revision}:{}", file.path) || !dir.file_name()?.to_str()?.ends_with(&digest[..16]) {
        return None;
    }
    variant.files.iter().all(|f| fs::metadata(dir.join(&f.path)).is_ok_and(|m| m.is_file() && m.len() == f.size)).then_some(variant)
}
/// Sidecar next to the manifest for files that were referenced in place (not hardlinked).
pub const IMPORT_SIDECAR: &str = "plinth.import.json";

#[derive(Debug, Clone)]
pub struct Library {
    root: PathBuf,
    activity: Arc<Activity>,
}

#[derive(Debug, Default)]
struct Activity {
    /// The store is single-writer (ADR 0001): every mutation in this process takes this lock.
    store: Mutex<()>,
    downloads: Mutex<HashSet<String>>,
    stages: Mutex<Vec<Weak<Stage>>>,
}

/// A private staging directory for the verified CAS links of one Hub model set.
#[derive(Debug, Clone)]
pub struct DownloadStage(Arc<Stage>);

#[derive(Debug)]
struct Stage {
    dir: tempfile::TempDir,
    links: Mutex<HashMap<PathBuf, (PathBuf, u64)>>,
}

impl DownloadStage {
    pub fn path(&self) -> &Path {
        self.0.dir.path()
    }

    pub(crate) fn materialize(&self, cas: &Cas, hash: &str, dest: &Path) -> Result<PathBuf> {
        let blob = cas.blob_path(hash)?;
        let size = fs::metadata(&blob).at(&blob)?.len();
        // Register the pair before the hardlink becomes visible to the disk watchdog.
        self.0.links.lock().unwrap().insert(dest.to_owned(), (blob, size));
        Ok(cas.materialize(hash, dest, CopyPolicy::forbid())?.dest)
    }
}

fn activity_for(root: &Path) -> Arc<Activity> {
    type Locks = Mutex<HashMap<PathBuf, Weak<Activity>>>;
    static LOCKS: OnceLock<Locks> = OnceLock::new();
    let canonical = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut locks = LOCKS.get_or_init(Locks::default).lock().unwrap_or_else(|p| p.into_inner());
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&canonical).and_then(Weak::upgrade) { return lock; }
    let lock = Arc::new(Activity::default());
    locks.insert(canonical, Arc::downgrade(&lock));
    lock
}

/// One path segment of `<owner>/<repo>/<revision>`: no separators, no `..`, no drive prefix.
fn check_segment(what: &str, s: &str) -> Result<()> {
    let bad = s.is_empty()
        || s == "."
        || s == ".."
        || s.contains(['/', '\\', ':', '\0', '*', '?', '"', '<', '>', '|']);
    if bad {
        return Err(Error::InvalidRequest(format!("{what} {s:?} is not a safe path segment")));
    }
    Ok(())
}

pub mod folder_index;
pub use folder_index::{forget_folder, FolderIndex, INDEX_FILE};

mod remove;
pub use remove::{RemovalFile, RemovalOutcome, RemovalPlan};

pub mod migrate;
pub use migrate::{
    move_library, plan_move, plan_move_with, leftover_staging, partial_downloads, partial_names, external_imports, CancelToken,
    CollectMoveSink, ExternalImport, FnMoveSink, MoveError, MoveOptions, MoveOutcome, MovePlan, MoveProgress, MoveSink, MoveState,
    NullMoveSink, LAYOUT_DIRS, STAGING_SUFFIX,
};

impl Library {
    /// Open (and create the directory skeleton of) a library root.
    pub fn open(root: impl Into<PathBuf>) -> Result<Library> {
        let root = root.into();
        // An unset folder is not "here": an empty path once meant the current working directory, so the
        // store landed in whatever folder Plinth was started from. Nothing is made for it (#289).
        if root.as_os_str().is_empty() {
            return Err(Error::Settings("the model library folder is not set; choose one in Settings > Storage".into()));
        }
        fs::create_dir_all(&root).at(&root)?;
        let lib = Library { activity: activity_for(&root), root };
        // Creates store/sha256 and store/tmp.
        Cas::open(lib.store_dir())?;
        for d in [
            lib.store_dir(),
            lib.models_dir(),
            lib.engines_dir(),
            lib.derived_dir(),
            lib.runs_dir(),
            lib.downloads_dir(),
        ] {
            fs::create_dir_all(&d).at(&d)?;
        }
        Ok(lib)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn store_dir(&self) -> PathBuf {
        self.root.join("store")
    }
    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }
    pub fn engines_dir(&self) -> PathBuf {
        self.root.join("engines")
    }
    pub fn derived_dir(&self) -> PathBuf {
        self.root.join("derived")
    }
    pub fn runs_dir(&self) -> PathBuf {
        self.root.join("runs")
    }
    pub fn downloads_dir(&self) -> PathBuf {
        self.root.join("downloads")
    }

    pub fn download_stage(&self) -> Result<DownloadStage> {
        let downloads = self.downloads_dir();
        let dir = tempfile::Builder::new().prefix("native-model-").tempdir_in(&downloads).at(&downloads)?;
        let stage = Arc::new(Stage { dir, links: Mutex::default() });
        let mut stages = self.activity.stages.lock().unwrap();
        stages.retain(|s| s.strong_count() > 0);
        stages.push(Arc::downgrade(&stage));
        Ok(DownloadStage(stage))
    }

    /// Recognize a live stage's actual link to its CAS blob. Fresh transfers are
    /// charged at their partial file and then at the blob, and reuse writes no body.
    /// Count a replacement or an unrelated hardlink like any other file.
    pub fn staged_cas_link_filter(root: &Path) -> impl Fn(&Path) -> bool + Clone + 'static {
        let downloads = root.join("downloads");
        let activity = activity_for(root);
        move |path| {
            if !path.starts_with(&downloads) { return false; }
            let blob = activity.stages.lock().unwrap().iter().filter_map(Weak::upgrade)
                .find_map(|stage| stage.links.lock().unwrap().get(path).cloned());
            blob.is_some_and(|(blob, size)| {
                if !fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == size) { return false; }
                let identity = crate::filelock::identity_of(&blob).ok();
                identity.is_some() && crate::filelock::identity_of(path).ok() == identity
            })
        }
    }
    pub fn quarantine_dir(&self) -> PathBuf {
        self.downloads_dir().join("quarantine")
    }

    /// Hold this while mutating the store (import, gc). The library's handles share it within the process.
    pub fn lock_store(&self) -> MutexGuard<'_, ()> {
        self.activity.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Hold this for the length of a library move: the store cannot be written while the files move, and no download can
    /// register (its start waits on this set). A check made inside the guard therefore sees every download that is running
    /// now and holds out every one that would start later, which is what makes the move's own check race-safe.
    pub fn lock_move(&self) -> MoveLock<'_> {
        // The same order every other path uses: the store first, then the download set. Nothing takes them the other way
        // round; a download takes the set only to register and releases it before it writes.
        let store = self.activity.store.lock().unwrap_or_else(|p| p.into_inner());
        let downloads = self.activity.downloads.lock().unwrap_or_else(|p| p.into_inner());
        MoveLock { _store: store, downloads }
    }

    pub(crate) fn active_downloads(&self) -> MutexGuard<'_, HashSet<String>> {
        self.activity.downloads.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn open_cas(&self) -> Result<Cas> {
        Ok(Cas::open(self.store_dir())?)
    }

    /// `models/<owner>/<repo>/<revision>`, with every segment checked.
    pub fn model_dir(&self, owner: &str, repo: &str, revision: &str) -> Result<PathBuf> {
        Self::model_dir_at(&self.root, owner, repo, revision)
    }

    /// The same path check without opening or creating the library root.
    pub fn model_dir_at(root: &Path, owner: &str, repo: &str, revision: &str) -> Result<PathBuf> {
        check_segment("owner", owner)?;
        check_segment("repo", repo)?;
        check_segment("revision", revision)?;
        Ok(root.join("models").join(owner).join(repo).join(revision))
    }

    /// The folder new files go to when the person has not chosen one (the onboarding default).
    ///
    /// Windows: the fixed disk with the most free space, named the way that system names it
    /// (`D:\Plinth`). Unix: the person's own `~/Plinth`. The volume list is still read there for free
    /// space, but the root volume is mounted at `/`, and the old rule glued `Plinth` onto every mount:
    /// `"/" + "Plinth"` was `/Plinth`, the filesystem root, which belongs to root and not to the
    /// person. Every import into that default failed with "no permission" (#289).
    pub fn default_root(profile: &HardwareProfile) -> Option<PathBuf> {
        #[cfg(windows)]
        {
            // A probe that listed no disk at all keeps the letter the old builds named.
            let mount = profile
                .volumes
                .iter()
                .filter(|v| v.fixed)
                .max_by_key(|v| v.free_bytes)
                .map(|v| v.mount.clone())
                .unwrap_or_else(|| "D:\\".into());
            Self::library_dir_on(&mount)
        }
        #[cfg(unix)]
        {
            // Only the root volume is listed on Unix so far (`hardware::native_volumes`), and a
            // future external mount may be read-only: the folder Plinth can write is the person's
            // own, and Settings > Storage is where another folder is chosen.
            let _ = profile;
            Self::library_dir_on("/")
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = profile;
            None
        }
    }

    /// The library folder a mount point proposes: the person's `~/Plinth` under the filesystem root
    /// (which has no folder of its own to write), and `Plinth` joined to any real mount point. Joining,
    /// not gluing strings: `D:\` and `/media/someone/NTFS` both end in one folder, with or without a
    /// trailing separator (#289).
    pub fn library_dir_on(mount: &str) -> Option<PathBuf> {
        library_dir_on_with(mount, home_dir())
    }
}

/// The person's own folder: `HOME`, else the XDG data folder (the next folder the environment
/// names as the person's, and only when it is an absolute path). `None` when neither is named:
/// there is then no folder to propose, and Settings > Storage asks for one instead of Plinth
/// inventing one (#289).
fn home_dir() -> Option<PathBuf> {
    home_from(std::env::var_os("HOME"), std::env::var_os("XDG_DATA_HOME"))
}

fn home_from(home: Option<std::ffi::OsString>, xdg_data: Option<std::ffi::OsString>) -> Option<PathBuf> {
    home.filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .or_else(|| xdg_data.filter(|d| !d.is_empty()).map(PathBuf::from).filter(|d| d.is_absolute()))
}

fn library_dir_on_with(mount: &str, home: Option<PathBuf>) -> Option<PathBuf> {
    let mount = Path::new(mount);
    if mount.as_os_str().is_empty() {
        return None;
    }
    if mount == Path::new("/") || mount == Path::new("\\") {
        // The root of a filesystem belongs to root. The person's own folder is the one Plinth
        // can write; `None` when the environment names no home folder, so nothing is invented.
        return home.map(|h| h.join("Plinth"));
    }
    Some(mount.join("Plinth"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImportPlacement {
    /// Same volume: the store holds a hardlink of the source file.
    Hardlinked,
    /// The store already had these bytes (dedup).
    AlreadyInStore,
    /// Another volume: the file stays where it is and is only listed (hashed, not copied).
    ReferencedInPlace,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedFile {
    /// Path relative to the imported folder, forward slashes.
    pub path: String,
    pub size: u64,
    pub sha256: String,
    pub role: Role,
    pub placement: ImportPlacement,
    /// Hardlink count of the source file after import (store + models + source = 3 when linked).
    pub source_link_count: Option<u32>,
    pub store_blob: Option<PathBuf>,
    /// The link under `models/...` (absent for files referenced in place).
    pub materialized: Option<PathBuf>,
    pub note: Option<Coded>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportReport {
    pub source: PathBuf,
    pub model_dir: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest_id: String,
    pub files: Vec<ImportedFile>,
    pub bytes_total: u64,
    /// Bytes reachable through the store without being copied.
    pub bytes_linked: u64,
    pub bytes_referenced: u64,
    pub elapsed_ms: u64,
    /// `true` when the folder held exactly the files the library already had for this id (issue #145): nothing was read
    /// again, the manifest was kept, and only the record of where the files are (`.plinth-import.json`) was written.
    #[serde(default)]
    pub refreshed: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ImportSidecar {
    pub schema: u32,
    pub source_folder: PathBuf,
    pub imported_unix: u64,
    pub referenced: Vec<ReferencedFile>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReferencedFile {
    pub path: String,
    pub absolute: PathBuf,
    pub size: u64,
    pub sha256: String,
}

/// One file of a model folder (`models/<owner>/<repo>/<revision>`), wherever its bytes are kept.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderFile {
    /// Path relative to the model folder, forward slashes (the name the manifest lists).
    pub path: String,
    /// Where the bytes are now: the link in the folder itself, or the source file an import referenced in place.
    pub absolute: PathBuf,
    pub size: u64,
}

/// The import sidecar of a model folder, if it has one.
pub fn import_sidecar(model_dir: &Path) -> Option<ImportSidecar> {
    let bytes = fs::read(model_dir.join(IMPORT_SIDECAR)).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// The most files one folder may list directly (issue #137). A model folder holds a handful of files; a folder that holds
/// thousands of them beside the model is something else that was imported together with it (a source tree), and walking
/// all of it on every start is what kept the app waiting. A folder over the cap keeps its model files ([`is_model_file`])
/// and lists the rest up to the cap, so a real model folder is never cut down to a broken one.
pub const FOLDER_MAX_FILES: usize = 1024;

/// A folder whose listing was cut at [`FOLDER_MAX_FILES`]: where it is, how many files it holds directly, and how many of
/// them are listed. The desktop names it in its log, so a person can see which folder is not a model folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderCap {
    pub dir: PathBuf,
    pub files: usize,
    pub listed: usize,
}

/// Files a capped folder keeps first: the model itself (weights, a native pack's companion) and the small text files engines
/// read beside it. Everything else fills the cap afterwards, so an imported source tree can never push the weights out.
fn is_model_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).map(str::to_owned).unwrap_or_else(|| path.to_string_lossy().into_owned());
    let base = name.rsplit(['/', '\\']).next().unwrap_or(&name);
    let lower = base.to_ascii_lowercase();
    (ModelFormat::of(base).is_some() && !crate::gguf_peek::is_companion(path))
        || crate::gguf_peek::is_companion(path)
        || guess_role(base) == Role::Tokenizer
        || matches!(
            lower.as_str(),
            "config.json" | "generation_config.json" | "tokenizer_config.json" | "special_tokens_map.json" | "params.json"
        )
}

/// The files of a model folder, however the import stored them: the links in the folder itself (hardlinked into the
/// store, or downloaded), and the files the import recorded as referenced in place. Those stayed on the volume the
/// user keeps them on, so only [`IMPORT_SIDECAR`] names them: the folder holds the manifest and the sidecar, no link.
///
/// A referenced file that is gone from its source folder is left out, so a caller is only ever given files it can
/// read now. `path` is relative to `model_dir`, forward slashes; the result is sorted by it.
///
/// Dot directories are not looked into (`.git`, `.cache` and the like are not a model folder's content), and a folder
/// that lists more than [`FOLDER_MAX_FILES`] files directly is cut there (see [`folder_files_reported`]).
pub fn folder_files(model_dir: &Path) -> Vec<FolderFile> {
    folder_files_reported(model_dir).0
}

/// [`folder_files`] with the folders whose listing was cut at [`FOLDER_MAX_FILES`], so a caller can name them.
pub fn folder_files_reported(model_dir: &Path) -> (Vec<FolderFile>, Vec<FolderCap>) {
    let (mut out, caps) = walk_folder_files(model_dir);
    referenced_files(model_dir, &mut out);
    (out, caps)
}

/// The files directly in (and below) a model folder, dot directories skipped and each folder capped at [`FOLDER_MAX_FILES`].
/// It does not read the import sidecar, so a caller that keeps this listing (see [`folder_index`]) can read the referenced
/// files again on every use: those stayed on another volume and their source may be gone.
pub(crate) fn walk_folder_files(model_dir: &Path) -> (Vec<FolderFile>, Vec<FolderCap>) {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<FolderFile>, caps: &mut Vec<FolderCap>, depth: u32) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut dirs: Vec<PathBuf> = Vec::new();
        let mut files: Vec<std::fs::DirEntry> = Vec::new();
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let is_dot = e.file_name().as_encoded_bytes().starts_with(b"."); // a dot is one ASCII byte in every encoding
            if ft.is_dir() {
                // A dot directory is a version-control store, a cache or a tool's own folder, not a file of the model.
                if !is_dot && depth < 6 {
                    dirs.push(e.path());
                }
            } else if ft.is_file() {
                files.push(e);
            }
        }
        // One accidental source tree cannot dominate the walk: a folder this large is cut, and its model files are listed first.
        let total = files.len();
        if total > FOLDER_MAX_FILES {
            // One key of each entry: a model file first (`false`), then by name, so the kept set is the same on every walk.
            files.sort_by_cached_key(|e| {
                let path = e.path();
                let name = e.file_name();
                (!is_model_file(&path), name)
            });
            files.truncate(FOLDER_MAX_FILES);
            caps.push(FolderCap { dir: dir.to_path_buf(), files: total, listed: FOLDER_MAX_FILES });
        }
        for e in files {
            let p = e.path();
            let Ok(rel) = p.strip_prefix(base) else { continue };
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(FolderFile { path: rel_to_string(rel), absolute: p, size });
        }
        for d in dirs {
            walk(base, &d, out, caps, depth + 1);
        }
    }

    let mut out = Vec::new();
    let mut caps = Vec::new();
    walk(model_dir, model_dir, &mut out, &mut caps, 0);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    (out, caps)
}

/// The files an import recorded as referenced in place, added to `out` (and sorted again). `out` may come from a kept
/// listing: the sidecar is read every time, so a source file that is gone is not listed (`folder_files`).
pub(crate) fn referenced_files(model_dir: &Path, out: &mut Vec<FolderFile>) {
    if let Some(side) = import_sidecar(model_dir) {
        for r in side.referenced {
            if out.iter().any(|f| f.path == r.path) {
                continue;
            }
            if let Ok(m) = fs::metadata(&r.absolute) {
                if m.is_file() {
                    out.push(FolderFile { path: r.path, absolute: r.absolute, size: m.len() });
                }
            }
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
}


/// The pack companion files below `dir`, by relative path with forward slashes: a `Vision.strata` picture file, an
/// `MTP/` draft layer, a GGUF projector and a GGUF `*-MTP.gguf` draft (issue #163). A folder that holds one of these
/// and no model is not an empty folder — it holds the companions of a model that is not there (issues #75 and #94),
/// and the screen says so instead of "no weights in this folder". Read-only, and bounded like [`folder_files`] (six
/// folders down).
pub fn pack_companions(dir: &Path) -> Vec<String> {
    folder_files(dir).into_iter().filter(|f| crate::gguf_peek::is_companion(&f.absolute)).map(|f| f.path).collect()
}

/// A folder as a person reads it: the absolute path when the folder is there (a relative path, a `.` or a link is
/// resolved), and Windows' `\\?\` prefix dropped. A path that does not resolve is returned as it was given.
/// The library handed to a move: what it holds, and the downloads that are running while it is held.
pub struct MoveLock<'a> {
    _store: MutexGuard<'a, ()>,
    downloads: MutexGuard<'a, HashSet<String>>,
}

impl MoveLock<'_> {
    /// The downloads that registered before this guard: the move refuses while there is one.
    pub fn active_downloads(&self) -> Vec<String> {
        let mut v: Vec<String> = self.downloads.iter().cloned().collect();
        v.sort();
        v
    }
}

pub fn resolved_display(p: &Path) -> PathBuf {
    strip_verbatim(fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
}

/// The free space of the volume a folder is on, read where the folder actually is: the folder
/// itself, or the nearest parent that exists (a library folder is made when it is first written, so
/// it may not be there yet). Nothing is created and no mount table is walked; a link is followed to
/// the folder it names. `None` when the answer cannot be read: the caller shows "unknown" instead
/// of the free space of another disk or a zero (the rule #268 reads a planned path with).
pub fn free_bytes_at(path: &Path) -> Option<u64> {
    free_bytes_at_with(path, |real| fs4::available_space(real).ok())
}

fn free_bytes_at_with(path: &Path, measure: impl FnOnce(&Path) -> Option<u64>) -> Option<u64> {
    let mut probe = path.to_path_buf();
    loop {
        match fs::symlink_metadata(&probe) {
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => probe = probe.parent()?.to_path_buf(),
            // A folder that cannot be read is not evidence that its parent volume owns the path.
            Err(_) => return None,
        }
    }
    let real = fs::canonicalize(&probe).ok()?;
    if !real.is_dir() {
        // A file cannot hold a library: the path is not a folder and its volume is not the answer.
        return None;
    }
    measure(&real)
}

/// `canonicalize` returns `\\?\D:\...` on Windows; drop the prefix for display and for stored paths.
fn strip_verbatim(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.len() >= 2 && rest.as_bytes()[1] == b':' => PathBuf::from(rest),
        _ => p,
    }
}

fn rel_to_string(rel: &Path) -> String {
    rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/")
}

pub fn guess_role(rel: &str) -> Role {
    let l = rel.to_lowercase();
    let name = l.rsplit('/').next().unwrap_or(&l);
    if name.contains("mmproj") {
        Role::Mmproj
    } else if name.starts_with("tokenizer") || name == "vocab.json" || name == "merges.txt" || name == "vocab.txt" {
        Role::Tokenizer
    } else if name.contains("lora") && (name.ends_with(".gguf") || name.ends_with(".safetensors")) {
        Role::Lora
    } else if plinth_core::native::is_ninfer_override_table(&l) {
        Role::Other
    } else if name.ends_with(".gguf") || name.ends_with(".safetensors") || name.ends_with(".ninfer") {
        Role::Weights
    } else {
        Role::Other
    }
}

/// `Q4_K_XL` (or `UD-Q4_K_XL`, `IQ3_XXS`, `BF16`) from the first GGUF file name, if there is one.
pub fn guess_quant(_folder: &str, rels: &[PathBuf]) -> Option<String> {
    let name = rels
        .iter()
        .filter_map(|r| r.file_stem().and_then(|s| s.to_str()))
        .find(|s| !s.to_lowercase().contains("mmproj"))?;
    let tokens: Vec<&str> = name.split('-').collect();
    for (i, t) in tokens.iter().enumerate() {
        let u = t.to_uppercase();
        let is_quant = is_quant_token(&u) || matches!(u.as_str(), "F16" | "BF16" | "F32");
        if is_quant {
            return Some(if i > 0 && tokens[i - 1].eq_ignore_ascii_case("ud") { format!("UD-{t}") } else { (*t).to_string() });
        }
    }
    None
}

/// `Q4_K_XL`, `Q8_0`, `IQ3_XXS`: Q or IQ, one digit, then optional `_`-separated letters/digits.
fn is_quant_token(u: &str) -> bool {
    let rest = u.strip_prefix("IQ").or_else(|| u.strip_prefix('Q')).unwrap_or("");
    let mut chars = rest.chars();
    chars.next().is_some_and(|c| c.is_ascii_digit())
        && (chars.as_str().is_empty()
            || chars.as_str().starts_with('_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_'))
}

#[cfg(test)]
mod tests {
    use plinth_core::manifest::Variant;
    use plinth_core::msg::{Code, HasCode};
    use crate::progress::TaskState;
    use super::*;
    use crate::progress::CollectSink;

    fn write(p: &Path, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    #[test]
    fn verbatim_prefix_is_removed_only_for_drive_paths() {
        assert_eq!(strip_verbatim(PathBuf::from(r"\\?\D:\a\b")), PathBuf::from(r"D:\a\b"));
        assert_eq!(strip_verbatim(PathBuf::from(r"\\?\UNC\srv\share")), PathBuf::from(r"\\?\UNC\srv\share"));
        assert_eq!(strip_verbatim(PathBuf::from(r"D:\a")), PathBuf::from(r"D:\a"));
    }

    #[test]
    fn open_creates_the_adr_layout() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("Plinth")).unwrap();
        for sub in ["store", "models", "engines", "derived", "runs", "downloads"] {
            assert!(lib.root().join(sub).is_dir(), "{sub}");
        }
        assert!(lib.store_dir().join("sha256").is_dir());
        assert_eq!(
            lib.model_dir("Qwen", "Qwen3-0.6B", "main").unwrap(),
            lib.root().join("models").join("Qwen").join("Qwen3-0.6B").join("main")
        );
        assert!(lib.model_dir("..", "x", "main").is_err());
        assert!(lib.model_dir("a/b", "x", "main").is_err());
        assert!(lib.model_dir("a", "x", "C:").is_err());
    }

    #[test]
    fn quant_and_role_guessing() {
        let rels = vec![PathBuf::from("Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf")];
        assert_eq!(guess_quant("x", &rels).as_deref(), Some("UD-Q4_K_XL"));
        assert_eq!(guess_quant("x", &[PathBuf::from("model-bf16.gguf")]).as_deref(), Some("bf16"));
        assert_eq!(guess_quant("x", &[PathBuf::from("readme.md")]), None);
        assert_eq!(guess_role("a/mmproj-F16.gguf"), Role::Mmproj);
        assert_eq!(guess_role("tokenizer.json"), Role::Tokenizer);
        assert_eq!(guess_role("m.gguf"), Role::Weights);
        assert_eq!(guess_role("demo.ninfer"), Role::Weights);
        assert_eq!(guess_role("demo.ngram-q8.ninfer"), Role::Other, "an override table is a companion, not weights");
        assert_eq!(guess_role("config.json"), Role::Other);
    }

    #[test]
    fn import_hardlinks_never_touches_the_source_and_writes_a_manifest() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models").join("My-Model-Q4_K_M");
        write(&src.join("model-Q4_K_M.gguf"), &vec![1u8; 100_000]);
        write(&src.join("tokenizer.json"), b"{}");
        write(&src.join("sub/extra.txt"), b"hello");
        write(&src.join(".cache/skip.bin"), b"skip");
        let before: Vec<_> = ["model-Q4_K_M.gguf", "tokenizer.json", "sub/extra.txt"]
            .iter()
            .map(|f| (fs::read(src.join(f)).unwrap(), fs::metadata(src.join(f)).unwrap().modified().unwrap()))
            .collect();

        let lib = Library::open(d.path().join("lib")).unwrap();
        let sink = CollectSink::default();
        let rep = lib.import_folder(&src, &sink).unwrap();

        assert_eq!(rep.files.len(), 3);
        assert!(rep.files.iter().all(|f| f.placement == ImportPlacement::Hardlinked));
        assert_eq!(rep.bytes_referenced, 0);
        let w = rep.files.iter().find(|f| f.path == "model-Q4_K_M.gguf").unwrap();
        assert_eq!(w.role, Role::Weights);
        // source + store blob + models link
        assert_eq!(w.source_link_count, Some(3));
        let blob = lib.open_cas().unwrap().blob_path(&w.sha256).unwrap();
        assert!(same_file::is_same_file(&blob, src.join("model-Q4_K_M.gguf")).unwrap());
        assert!(same_file::is_same_file(w.materialized.as_ref().unwrap(), &blob).unwrap());

        // The manifest is a valid plinth-core Variant that matches the store.
        let v = Variant::load(&rep.manifest_path).unwrap();
        assert_eq!(v.id, "local/My-Model-Q4_K_M");
        assert_eq!(v.name, "Q4_K_M");
        assert_eq!(v.files.len(), 3);
        let plan = v.plan(&lib.open_cas().unwrap()).unwrap();
        assert!(plan.to_fetch.is_empty());
        assert_eq!(rep.model_dir, lib.model_dir("local", "My-Model-Q4_K_M", "imported").unwrap());
        // gc keeps the blobs because the manifest id references them
        let gc = lib.open_cas().unwrap().gc(false).unwrap();
        assert!(gc.items.is_empty(), "{:?}", gc.items);

        // Source untouched.
        for (f, (bytes, mtime)) in ["model-Q4_K_M.gguf", "tokenizer.json", "sub/extra.txt"].iter().zip(before) {
            assert_eq!(fs::read(src.join(f)).unwrap(), bytes);
            assert_eq!(fs::metadata(src.join(f)).unwrap().modified().unwrap(), mtime);
        }
        assert!(src.join(".cache/skip.bin").exists());
        assert!(!rep.files.iter().any(|f| f.path.contains("skip")));
        assert!(sink.events().last().unwrap().state == TaskState::Done);

        // Importing again is idempotent and stores nothing new.
        let again = lib.import_folder(&src, &sink).unwrap();
        assert!(again.files.iter().all(|f| f.placement == ImportPlacement::AlreadyInStore));
        assert_eq!(lib.open_cas().unwrap().index().blobs.len(), 3);
    }

    struct NoLinks;
    impl plinth_core::cas::Linker for NoLinks {
        fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))
        }
    }

    #[test]
    fn other_volume_files_are_hashed_and_referenced_in_place() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("elsewhere").join("Model-F16");
        write(&src.join("m.gguf"), b"weights");
        let lib = Library::open(d.path().join("lib")).unwrap();
        let cas = Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        let sink = crate::progress::CollectSink::default();
        let rep = lib.import_folder_with(cas, &src, &sink).unwrap();
        let f = &rep.files[0];
        assert_eq!(f.placement, ImportPlacement::ReferencedInPlace);
        assert_eq!(f.sha256, plinth_core::hash::sha256_bytes(b"weights"));
        assert!(f.store_blob.is_none() && f.materialized.is_none());
        assert_eq!(rep.bytes_referenced, 7);
        assert!(lib.open_cas().unwrap().index().blobs.is_empty());
        let side: ImportSidecar = serde_json::from_slice(&fs::read(rep.model_dir.join(IMPORT_SIDECAR)).unwrap()).unwrap();
        assert_eq!(side.referenced.len(), 1);
        assert!(side.referenced[0].absolute.ends_with("m.gguf"));
        // The sidecar records the canonical folder plus the file's relative path (the `\\?\` prefix dropped), not the
        // spelling the caller used: a folder reached through its short 8.3 name (RUNNER~1 on a runner) or a junction is
        // stored as the long path every process can open again.
        let recorded = strip_verbatim(fs::canonicalize(&src).unwrap()).join("m.gguf");
        assert_eq!(side.referenced[0].absolute, recorded, "the import records the canonical path, not the short name");
        assert_eq!(fs::read(src.join("m.gguf")).unwrap(), b"weights");
        Variant::load(&rep.manifest_path).unwrap();

        // The screen is told why nothing was linked, instead of going quiet after the hash.
        let said: Vec<Code> = sink.events().iter().filter_map(|e| e.message.as_ref().map(|m| m.code)).collect();
        assert!(said.contains(&Code::ImportNoHardlink), "{said:?}");

        // The folder holds no link, so the sidecar is what says where the bytes are (a model is found and started by this).
        let files = folder_files(&rep.model_dir);
        let weights: Vec<&FolderFile> = files.iter().filter(|f| f.path == "m.gguf").collect();
        assert_eq!(weights.len(), 1, "one file is not in the folder at all: {files:?}");
        // The same recorded path, and it is the file the user picked: a plain equality with the caller's spelling is
        // what CI caught, where the temp folder is reached through its short 8.3 name and the sidecar holds the long one.
        assert_eq!(weights[0].absolute, recorded, "folder_files hands back the recorded path");
        assert!(same_file::is_same_file(&weights[0].absolute, src.join("m.gguf")).unwrap(), "and it is the file the user picked");
        assert_eq!(weights[0].size, 7);

        // A source the user moved or deleted is not listed: nothing is offered that cannot be read.
        fs::remove_file(src.join("m.gguf")).unwrap();
        assert!(folder_files(&rep.model_dir).iter().all(|f| f.path != "m.gguf"));
    }

    /// A move holds the library's download set for its length: a download that registered before it is visible inside
    /// the guard (so the move can refuse), and one that would register afterwards waits until the move lets go. That is
    /// what makes the move's own check race-safe rather than a check of a set that can change a moment later.
    #[test]
    fn a_move_lock_sees_the_downloads_that_started_and_holds_out_the_next_one() {
        let d = tempfile::tempdir().unwrap();
        let lib = Arc::new(Library::open(d.path().join("lib")).unwrap());
        lib.active_downloads().insert("key-before".into());
        let lock = lib.lock_move();
        assert_eq!(lock.active_downloads(), vec!["key-before".to_string()], "a download already running is seen");
        // A download that starts while the move holds the set blocks on it, so the move cannot miss it: it is either in
        // the set the move checked or it waits for the move to finish.
        let (tx, rx) = std::sync::mpsc::channel();
        let second = lib.clone();
        let t = std::thread::spawn(move || {
            second.active_downloads().insert("key-during".into());
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err(), "the guard held the set");
        drop(lock);
        rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the registration goes through once the move lets go");
        t.join().unwrap();
        assert!(lib.active_downloads().contains("key-during"));
    }

    #[test]
    fn import_refuses_the_library_itself_and_empty_folders() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        assert!(lib.import_folder(&lib.models_dir(), &crate::progress::NullSink).is_err());
        let empty = d.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(lib.import_folder(&empty, &crate::progress::NullSink).is_err());
    }

    /// A dot directory is a version-control store, a cache or a tool's own folder, not a file of the model (issue #137): it
    /// is not read, and a real folder beside it is listed as it always was.
    #[test]
    fn folder_files_does_not_look_into_dot_directories() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("One-Q4_K_M");
        write(&dir.join("One-Q4_K_M.gguf"), b"weights");
        write(&dir.join("tokenizer.json"), b"{}");
        write(&dir.join("sub/config.json"), b"{}");
        write(&dir.join(".git/objects/ab/cdef"), b"a whole repository");
        write(&dir.join(".cache/huggingface/blob"), b"a cache");
        write(&dir.join("sub/.cache/left-over.bin"), b"a cache too");
        let paths: Vec<String> = folder_files(&dir).into_iter().map(|f| f.path).collect();
        assert_eq!(paths, ["One-Q4_K_M.gguf", "sub/config.json", "tokenizer.json"], "{paths:?}");
        assert!(!paths.iter().any(|p| p.contains(".git") || p.contains(".cache")), "{paths:?}");
    }

    /// One folder over [`FOLDER_MAX_FILES`] is cut there and named; its model files are listed first, so a source tree that an
    /// import dragged in beside the weights can never push the weights out (issue #137).
    #[test]
    fn a_folder_over_the_cap_keeps_its_model_files_and_is_named() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("One-Q4_K_M");
        // An accidentally imported source tree, right beside the model and in its own subfolder.
        for i in 0..FOLDER_MAX_FILES + 6 {
            write(&dir.join(format!("src/module{i:05}.rs")), b"fn main() {}\n");
        }
        // A name that sorts after every source file: only the model-file rule can keep it under a cut listing.
        write(&dir.join("zzz-UD-Q4_K_XL.gguf"), &[1u8; 64]);
        write(&dir.join("One-Q4_K_M.gguf"), &[2u8; 128]);
        write(&dir.join("tokenizer.json"), b"{}");

        let (files, caps) = folder_files_reported(&dir);
        assert_eq!(caps.len(), 1, "one folder was cut, not the model folder itself: {caps:?}");
        assert_eq!(caps[0].dir, dir.join("src"), "the warning names the source tree's folder");
        // The weights and the tokenizer are at the model folder's own level; the cap cut the source folder only.
        assert!(files.iter().any(|f| f.path == "One-Q4_K_M.gguf") && files.iter().any(|f| f.path == "zzz-UD-Q4_K_XL.gguf"));
        assert!(files.iter().any(|f| f.path == "tokenizer.json"));
        assert_eq!(caps[0].files, FOLDER_MAX_FILES + 6, "the folder holds {} files directly", caps[0].files);
        let in_tree = files.iter().filter(|f| f.path.starts_with("src/")).count();
        assert_eq!(in_tree, FOLDER_MAX_FILES, "the cap keeps {} of them", caps[0].files);
        assert_eq!(folder_files(&dir).len(), files.len(), "plain folder_files applies the same rules");
    }

    /// The same cap at the model folder's own level still lists the weights first: a folder full of files that are not a model
    /// is cut, and the model in it stays whole.
    #[test]
    fn the_model_folder_itself_keeps_its_weights_under_a_cut() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("One-Q4_K_M");
        for i in 0..FOLDER_MAX_FILES + 3 {
            write(&dir.join(format!("a{i:05}.txt")), b"not a model file");
        }
        write(&dir.join("zzz-UD-Q4_K_XL.gguf"), &[1u8; 64]);
        let (files, caps) = folder_files_reported(&dir);
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].dir, dir, "the warning names the folder it cut");
        assert_eq!(caps[0].files, FOLDER_MAX_FILES + 4);
        assert_eq!(caps[0].listed, FOLDER_MAX_FILES);
        assert_eq!(files.len(), FOLDER_MAX_FILES);
        assert!(files.iter().any(|f| f.path == "zzz-UD-Q4_K_XL.gguf"), "the weight is listed, not one of the files cut: {:?}", files.last());
    }

    /// A real model folder — shards, a projector, the tokenizer and the manifest — is listed whole and reports no cut.
    #[test]
    fn a_real_model_folder_is_listed_whole() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("One-Q4_K_M");
        for i in 1..=10 {
            write(&dir.join(format!("One-Q4_K_M-{i:05}-of-00010.gguf")), &[i as u8; 8]);
        }
        write(&dir.join("mmproj-F16.gguf"), &[3u8; 8]);
        write(&dir.join("tokenizer.json"), b"{}");
        write(&dir.join("config.json"), b"{}");
        write(&dir.join("MTP/draft.strata"), b"draft");
        let (files, caps) = folder_files_reported(&dir);
        assert!(caps.is_empty(), "a model folder is not cut: {caps:?}");
        assert_eq!(files.len(), 14, "{files:?}");
    }

    /// Issue #289 pins the rule with both platforms' spellings, so this test runs on Windows too (the
    /// Ubuntu run is the integration test further down). A mount point is a folder, and the library name
    /// is joined to it; the filesystem root is the one mount that cannot hold a library of its own.
    #[test]
    fn a_mount_point_proposes_a_library_folder_and_the_root_proposes_the_persons_home() {
        let home = Some(PathBuf::from("/home/someone"));
        let root = library_dir_on_with("/", home.clone()).expect("a home folder is named");
        assert_eq!(root, PathBuf::from("/home/someone").join("Plinth"));
        assert_eq!(library_dir_on_with("/", None), None, "no home folder: nothing is invented");
        let nested = library_dir_on_with("/media/someone/NTFS/", home.clone()).expect("a mount point");
        assert_eq!(nested.file_name(), Some(std::ffi::OsStr::new("Plinth")), "the name is one folder, not a glued string");
        assert_eq!(nested.parent(), Some(Path::new("/media/someone/NTFS")));
        assert_eq!(library_dir_on_with("", home), None, "an empty mount is not the current folder");
        #[cfg(windows)]
        {
            // The same rule for the spelling a Windows probe reports; the home folder does not take part.
            assert_eq!(library_dir_on_with("D:\\", None), Some(PathBuf::from(r"D:\Plinth")));
            assert_eq!(library_dir_on_with("D:\\", Some(PathBuf::from("/home/someone"))), Some(PathBuf::from(r"D:\Plinth")));
        }
    }

    #[test]
    fn the_persons_folder_is_home_first_and_the_xdg_data_folder_second() {
        use std::ffi::OsString;
        #[cfg(unix)]
        let (home, data) = ("/home/someone", "/data");
        #[cfg(windows)]
        let (home, data) = (r"C:\home\someone", r"C:\data");
        assert_eq!(home_from(Some(OsString::from(home)), Some(OsString::from(data))), Some(PathBuf::from(home)));
        assert_eq!(home_from(Some(OsString::from("")), Some(OsString::from(data))), Some(PathBuf::from(data)));
        assert_eq!(home_from(None, Some(OsString::from("relative/data"))), None, "the XDG spec names an absolute folder");
        assert_eq!(home_from(None, Some(OsString::from(""))), None);
        assert_eq!(home_from(None, None), None);
    }

    /// Issue #289: an unset folder is not "here". An empty path used to mean the current working
    /// directory, so the store could land in whatever folder Plinth was started from.
    #[test]
    fn an_unset_library_folder_is_refused_and_not_created_here() {
        let e = Library::open("").unwrap_err();
        let c = e.coded();
        assert_eq!(c.to_json()["code"], "settings_invalid");
        assert!(!e.to_string().is_empty());
    }

    /// Issue #289: the only volume Unix reports is mounted at `/`, and the old rule glued `Plinth` onto
    /// it: `/Plinth`, the filesystem root, which a person cannot write. Every import there failed with
    /// "no permission" and the person was told to pick a folder of their own. The default is that folder.
    #[cfg(unix)]
    #[test]
    fn the_unix_default_library_is_the_persons_own_folder_not_the_filesystem_root() {
        use crate::hardware::{HardwareSummary, MediaType, VolumeInfo};
        let home = std::env::var_os("HOME").map(PathBuf::from).expect("HOME names the person's folder");
        let profile = HardwareProfile {
            cpu: None,
            memory: None,
            gpus: vec![],
            cuda_driver_version: None,
            volumes: vec![VolumeInfo {
                mount: "/".into(),
                label: None,
                filesystem: None,
                total_bytes: 1 << 40,
                free_bytes: 1 << 39,
                media_type: MediaType::Unknown,
                disk_model: None,
                fixed: true,
            }],
            os: None,
            summary: HardwareSummary::default(),
            notes: vec![],
            probe_ms: 0,
        };
        let root = Library::default_root(&profile).expect("a person with a home has a default");
        assert_eq!(root, home.join("Plinth"), "the default is under the person's home");
        assert_ne!(root, PathBuf::from("/Plinth"), "never the filesystem root (#289)");
    }

    /// Issue #289: the folder the default names is one Plinth can write, not a folder named only on
    /// paper. The home folder is a temporary one here, so no real home is created.
    #[cfg(unix)]
    #[test]
    fn the_default_library_folder_is_writable() {
        let d = tempfile::tempdir().unwrap();
        let home = d.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let root = library_dir_on_with("/", Some(home.clone())).expect("a home folder");
        assert_eq!(root, home.join("Plinth"));
        let lib = Library::open(&root).unwrap();
        let probe = lib.store_dir().join(".write-test");
        fs::write(&probe, b"").unwrap();
        assert!(probe.exists(), "the repaired default takes a file");
        fs::remove_file(&probe).unwrap();
    }

    /// Issue #289 reports model files on an NTFS disk. A source folder Plinth cannot write (a read-only
    /// mount, or read-only files) must still import: Plinth only reads it, and never rewrites it.
    #[cfg(unix)]
    #[test]
    fn a_read_only_source_folder_imports_without_being_written_to() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models").join("Model-Q4_K_M");
        let f = src.join("model-Q4_K_M.gguf");
        write(&f, &vec![3u8; 64 * 1024]);
        let before = fs::metadata(&f).unwrap().modified().unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o444)).unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o555)).unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        let rep = lib.import_folder(&src, &CollectSink::default()).unwrap();
        assert_eq!(rep.files.len(), 1, "the read-only folder was scanned: {rep:?}");
        assert_eq!(fs::read(&f).unwrap(), vec![3u8; 64 * 1024], "the source still reads the same");
        assert_eq!(fs::metadata(&f).unwrap().modified().unwrap(), before, "the source kept its timestamp");
        assert!(rep.files[0].materialized.as_ref().is_some_and(|p| p.exists()), "the model is in the library: {rep:?}");
        fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
    }

    /// Issue #289: the free space is read where the folder is, not from the first character of the
    /// path. A folder that is not made yet is measured at the nearest parent that is; a path under a
    /// file, or an empty path, is unknown - never another volume and never a made-up zero.
    #[test]
    fn the_free_space_of_a_folder_is_read_where_the_folder_is() {
        // Assert the exact destination of the space query, not its live byte count. Other
        // tests and runner processes can both allocate and free space between observations.
        fn measured_at(folder: &Path, path: &Path) {
            let expected = fs::canonicalize(folder).unwrap();
            assert_eq!(free_bytes_at_with(path, |resolved| {
                assert_eq!(resolved, expected.as_path());
                Some(128)
            }), Some(128));
        }
        let d = tempfile::tempdir().unwrap();
        let spaced = d.path().join("a folder with spaces");
        fs::create_dir_all(&spaced).unwrap();
        let nested = spaced.join("Plinth").join("store");
        measured_at(&spaced, &nested);
        let file = d.path().join("a file");
        fs::write(&file, b"").unwrap();
        assert_eq!(free_bytes_at(&file.join("Plinth")), None, "a file cannot hold a library: unknown");
        assert_eq!(free_bytes_at(Path::new("")), None, "an empty path is not the current folder");
        // A link is followed to the folder it names, whatever spelling the person kept in settings.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&spaced, d.path().join("a link")).unwrap();
            measured_at(&spaced, &d.path().join("a link").join("Plinth"));
        }
    }

    /// Issue #289: two real volumes answer with their own free space. Before the fix every absolute
    /// path was answered with the root volume (`/`), which is often separate from `/dev/shm`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_second_real_volume_is_not_answered_with_the_root_volume() {
        use std::os::unix::fs::MetadataExt;

        let shm = Path::new("/dev/shm");
        let root = Path::new("/");
        let (Ok(shm_meta), Ok(root_meta)) = (fs::metadata(shm), fs::metadata(root)) else {
            return;
        };
        if !shm_meta.is_dir() || shm_meta.dev() == root_meta.dev() {
            return; // some sandbox runners expose /dev/shm on the root filesystem
        }
        let target = tempfile::tempdir_in(shm).unwrap();
        let d = tempfile::tempdir().unwrap();
        let link = d.path().join("a link to shm");
        std::os::unix::fs::symlink(target.path(), &link).unwrap();
        let expect = fs::canonicalize(target.path()).unwrap();
        for route in [target.path().join("Plinth"), link.join("Plinth")] {
            let result = free_bytes_at_with(&route, |resolved| {
                assert_eq!(resolved, expect.as_path());
                assert_eq!(fs::metadata(resolved).unwrap().dev(), shm_meta.dev());
                fs4::available_space(resolved).ok()
            });
            assert!(result.is_some(), "the second volume is readable");
        }
    }

}
