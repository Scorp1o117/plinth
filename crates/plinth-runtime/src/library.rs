//! Library root layout (ADR 0002, "Data root") and import of model folders the user already has.
//!
//! ```text
//! <library>/store/            plinth-core CAS
//! <library>/models/<owner>/<repo>/<revision>/plinth.manifest.json  + materialised file links
//! <library>/engines/<engine>/<version>/
//! <library>/derived/<fingerprint>/
//! <library>/runs/<yyyymmdd-hhmmss>-<engine>/
//! <library>/downloads/        .part + .part.json, and quarantine/
//! ```

mod remove;

pub use remove::{RemovalFile, RemovalOutcome, RemovalPlan};

use std::{collections::{HashMap, HashSet}, fs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Instant;

use plinth_core::cas::{Cas, CopyPolicy, ImportOptions, Placement};
use plinth_core::hash::sha256_file;
use plinth_core::msg::{Code, Coded};
use plinth_core::manifest::{ManifestFile, Role, Variant, VariantTag, MANIFEST_SCHEMA};
use plinth_core::Error as CoreError;
use serde::{Deserialize, Serialize};

use crate::digests;
use crate::error::{Error, IoContext, Result};
use crate::hardware::HardwareProfile;
use crate::progress::{ProgressSink, TaskKind, TaskProgress, TaskState};
use crate::util::link_count;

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

impl Library {
    /// Open (and create the directory skeleton of) a library root.
    pub fn open(root: impl Into<PathBuf>) -> Result<Library> {
        let root = root.into();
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

    pub(crate) fn active_downloads(&self) -> MutexGuard<'_, HashSet<String>> {
        self.activity.downloads.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn open_cas(&self) -> Result<Cas> {
        Ok(Cas::open(self.store_dir())?)
    }

    /// `models/<owner>/<repo>/<revision>`, with every segment checked.
    pub fn model_dir(&self, owner: &str, repo: &str, revision: &str) -> Result<PathBuf> {
        check_segment("owner", owner)?;
        check_segment("repo", repo)?;
        check_segment("revision", revision)?;
        Ok(self.models_dir().join(owner).join(repo).join(revision))
    }

    /// The fixed disk with the most free space gets `X:\Plinth` (onboarding default).
    pub fn default_root(profile: &HardwareProfile) -> Option<PathBuf> {
        let best = profile.volumes.iter().filter(|v| v.fixed).max_by_key(|v| v.free_bytes)?;
        Some(PathBuf::from(format!("{}Plinth", best.mount)))
    }

    // ---------------------------------------------------------------- import

    /// Import a model folder the user already has.
    ///
    /// Each file is hashed once and hardlinked into the store (same volume). A file on another
    /// volume is hashed in place and only referenced. The source folder is never moved, renamed
    /// or written; its only change is a higher hardlink count on the files that were linked.
    /// Afterwards `models/local/<folder>/imported/` holds `plinth.manifest.json` (plinth-core
    /// [`Variant`]) and hardlinks of the store blobs under their original relative paths.
    pub fn import_folder(&self, src: &Path, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let _guard = self.lock_store();
        let cas = self.open_cas()?;
        self.import_inner(cas, src, sink)
    }

    /// Like [`Library::import_folder`] with a caller-supplied store handle (tests use it to force
    /// the cross-volume path).
    pub fn import_folder_with(&self, cas: Cas, src: &Path, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let _guard = self.lock_store();
        self.import_inner(cas, src, sink)
    }

    fn import_inner(&self, mut cas: Cas, src: &Path, sink: &dyn ProgressSink) -> Result<ImportReport> {
        let started = Instant::now();
        let src = strip_verbatim(fs::canonicalize(src).at(src)?);
        if !src.is_dir() {
            return Err(Error::InvalidRequest(format!("{} is not a folder", src.display())));
        }
        let lib_root = strip_verbatim(fs::canonicalize(&self.root).at(&self.root)?);
        if src.starts_with(&lib_root) {
            return Err(Error::InvalidRequest("the folder to import is inside the library itself".into()));
        }
        let folder_name = src
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| Error::InvalidRequest("folder has no usable name".into()))?
            .to_string();

        let mut rels = Vec::new();
        collect_files(&src, &src, &mut rels)?;
        rels.sort();
        if rels.is_empty() {
            return Err(Error::InvalidRequest(format!("{} contains no files", src.display())));
        }

        let manifest_id = format!("local/{folder_name}");
        let model_dir = self.model_dir("local", &folder_name, "imported")?;
        fs::create_dir_all(&model_dir).at(&model_dir)?;
        let total_bytes: u64 = rels
            .iter()
            .map(|r| fs::metadata(src.join(r)).map(|m| m.len()).unwrap_or(0))
            .sum();
        let task_id = format!("import:{manifest_id}");
        let mut done_bytes = 0u64;
        let mut files = Vec::new();

        for (i, rel) in rels.iter().enumerate() {
            let abs = src.join(rel);
            let rel_str = rel_to_string(rel);
            let size = fs::metadata(&abs).at(&abs)?.len();
            let emit = |state: TaskState, done: u64, msg: Option<Coded>| {
                sink.emit(&TaskProgress {
                    task_id: task_id.clone(),
                    kind: TaskKind::Import,
                    state,
                    label: format!("{rel_str} ({}/{})", i + 1, rels.len()),
                    bytes_done: done,
                    bytes_total: total_bytes,
                    rate_bps: 0,
                    eta_secs: None,
                    endpoint: None,
                    message: msg,
                });
            };
            emit(TaskState::Verifying, done_bytes, Some(Coded::new(Code::ImportHashing).with("file", rel_str.clone())));

            let opts = ImportOptions {
                copy: CopyPolicy::forbid(),
                expect_sha256: None,
                manifest: Some(manifest_id.clone()),
            };
            // the version of the file that is hashed: its size and modification time before the bytes are read
            let hashed_version = digests::stat(&abs);
            let file = match cas.import(&abs, &opts) {
                Ok(o) => {
                    let dest = model_dir.join(rel);
                    let mat = cas.materialize(&o.hash, &dest, CopyPolicy::forbid())?;
                    // Plinth has just hashed this file: the digest is recorded for that version of it (and for the link under
                    // `models/`, which is the same file when it was hardlinked). A file that changed meanwhile records nothing.
                    if let Some(at) = hashed_version {
                        let _ = digests::record_at(&self.root, &abs, &o.hash, digests::Origin::Import, at);
                        if o.placement == Placement::Hardlinked {
                            let _ = digests::record_at(&self.root, &dest, &o.hash, digests::Origin::Import, at);
                        }
                    }
                    ImportedFile {
                        path: rel_str.clone(),
                        size: o.size,
                        sha256: o.hash,
                        role: guess_role(&rel_str),
                        placement: match o.placement {
                            Placement::AlreadyPresent => ImportPlacement::AlreadyInStore,
                            _ => ImportPlacement::Hardlinked,
                        },
                        source_link_count: link_count(&abs),
                        store_blob: Some(o.blob),
                        materialized: Some(mat.dest),
                        note: None,
                    }
                }
                Err(CoreError::LinkFailed { reason, .. }) => {
                    let (hash, n) = sha256_file(&abs)?;
                    if let Some(at) = hashed_version {
                        let _ = digests::record_at(&self.root, &abs, &hash, digests::Origin::Import, at);
                    }
                    ImportedFile {
                        path: rel_str.clone(),
                        size: n,
                        sha256: hash,
                        role: guess_role(&rel_str),
                        placement: ImportPlacement::ReferencedInPlace,
                        source_link_count: link_count(&abs),
                        store_blob: None,
                        materialized: None,
                        note: Some(Coded::new(Code::ImportNoHardlink).with("reason", reason)),
                    }
                }
                Err(e) => return Err(e.into()),
            };
            done_bytes += size;
            // The screen says what happened to this file: a file of another volume is not linked, and saying so is the
            // difference between "still importing" and "nothing happens any more".
            emit(TaskState::Verifying, done_bytes, file.note.clone());
            files.push(file);
        }

        let variant = Variant {
            schema: MANIFEST_SCHEMA,
            id: manifest_id.clone(),
            family: folder_name.to_lowercase(),
            variant: VariantTag::Custom,
            name: guess_quant(&folder_name, &rels).unwrap_or_else(|| folder_name.clone()),
            engines: vec![],
            files: files
                .iter()
                .map(|f| ManifestFile {
                    path: f.path.clone(),
                    role: f.role,
                    size: f.size,
                    sha256: f.sha256.clone(),
                    shared: false,
                })
                .collect(),
        };
        let manifest_path = model_dir.join(MANIFEST_FILE);
        variant.save(&manifest_path)?;

        let referenced: Vec<&ImportedFile> =
            files.iter().filter(|f| f.placement == ImportPlacement::ReferencedInPlace).collect();
        let sidecar_path = model_dir.join(IMPORT_SIDECAR);
        let sidecar = ImportSidecar {
            schema: 1,
            source_folder: src.clone(),
            imported_unix: now_unix(),
            referenced: referenced
                .iter()
                .map(|f| ReferencedFile { path: f.path.clone(), absolute: src.join(&f.path), size: f.size, sha256: f.sha256.clone() })
                .collect(),
        };
        let data = serde_json::to_vec_pretty(&sidecar).map_err(|source| Error::Json { path: sidecar_path.clone(), source })?;
        fs::write(&sidecar_path, data).at(&sidecar_path)?;

        sink.emit(&TaskProgress {
            task_id,
            kind: TaskKind::Import,
            state: TaskState::Done,
            label: manifest_id.clone(),
            bytes_done: total_bytes,
            bytes_total: total_bytes,
            rate_bps: 0,
            eta_secs: None,
            endpoint: None,
            message: Some(Coded::new(Code::ImportDone).with("count", files.len())),
        });

        let bytes_linked = files.iter().filter(|f| f.placement != ImportPlacement::ReferencedInPlace).map(|f| f.size).sum();
        let bytes_referenced = files.iter().filter(|f| f.placement == ImportPlacement::ReferencedInPlace).map(|f| f.size).sum();
        Ok(ImportReport {
            source: src,
            model_dir,
            manifest_path,
            manifest_id,
            bytes_total: total_bytes,
            bytes_linked,
            bytes_referenced,
            elapsed_ms: started.elapsed().as_millis() as u64,
            files,
        })
    }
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

/// The files of a model folder, however the import stored them: the links in the folder itself (hardlinked into the
/// store, or downloaded), and the files the import recorded as referenced in place. Those stayed on the volume the
/// user keeps them on, so only [`IMPORT_SIDECAR`] names them: the folder holds the manifest and the sidecar, no link.
///
/// A referenced file that is gone from its source folder is left out, so a caller is only ever given files it can
/// read now. `path` is relative to `model_dir`, forward slashes; the result is sorted by it.
pub fn folder_files(model_dir: &Path) -> Vec<FolderFile> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<FolderFile>, depth: u32) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if depth < 6 {
                    walk(base, &p, out, depth + 1);
                }
            } else if ft.is_file() {
                let Ok(rel) = p.strip_prefix(base) else { continue };
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                out.push(FolderFile { path: rel_to_string(rel), absolute: p, size });
            }
        }
    }

    let mut out = Vec::new();
    walk(model_dir, model_dir, &mut out, 0);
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
    out
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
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

/// All regular files below `dir`, relative to `base`. Symlinks and `.git`/`.cache` are skipped.
fn collect_files(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir).at(dir)? {
        let entry = entry.at(dir)?;
        let ft = entry.file_type().at(entry.path())?;
        let name = entry.file_name();
        if ft.is_dir() {
            if name == ".git" || name == ".cache" {
                continue;
            }
            collect_files(base, &entry.path(), out)?;
        } else if ft.is_file() {
            let p = entry.path();
            out.push(p.strip_prefix(base).expect("entry is below base").to_path_buf());
        }
    }
    Ok(())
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
    } else if name.ends_with(".gguf") || name.ends_with(".safetensors") {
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

    #[test]
    fn import_refuses_the_library_itself_and_empty_folders() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::open(d.path().join("lib")).unwrap();
        assert!(lib.import_folder(&lib.models_dir(), &crate::progress::NullSink).is_err());
        let empty = d.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(lib.import_folder(&empty, &crate::progress::NullSink).is_err());
    }
}
