//! Removing a model from the library (issue #39, part 3).
//!
//! The default removal takes away Plinth's own record: the model folder's manifest, its sidecar and the hard links
//! Plinth made under `models/`, plus the store blobs no other manifest references any more. A model imported from
//! another volume has no links at all: its folder holds the manifest and `plinth.import.json`, and the user's files
//! stay where they are.
//!
//! The optional source deletion (off by default) moves the files **the manifest records as its sources** to the
//! Windows Recycle Bin, one at a time, so a refusal names the file it could not take and stops. It never touches the
//! rest of the folder and never a file another manifest still uses, and it never deletes anything for good.
//!
//! The space figures follow the hard links, not the paths: a file that is only one of several names of the same data
//! frees nothing when that name goes, and the same byte is counted once however many of its names are removed.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use plinth_core::manifest::Variant;
use plinth_core::msg::{Code, Coded};
use serde::{Deserialize, Serialize};

use super::{binding_recovery, forget_folder, import_sidecar, settings_lock, strip_verbatim, Library, MANIFEST_FILE};
use crate::error::{Error, IoContext, Result};
use crate::filelock::{self, FileIdentity, LockError, LockKind};
use crate::recycle::Recycler;
use crate::util::link_count;

/// One file a removal takes away, and how many names its data has on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemovalFile {
    pub path: PathBuf,
    pub size: u64,
    /// Hard links to the same data (`None` when the platform cannot tell).
    pub link_count: Option<u32>,
    /// Stable across path aliases, so confirmation cannot authorize a same-size replacement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<String>,
}

/// What removing a model would do, before anything is touched.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemovalPlan {
    /// The id of the model folder: `<owner>/<repo>@<revision>`, as the library lists it.
    pub id: String,
    /// The manifest's own id, when the folder has one (an import records its files under it).
    pub manifest_id: Option<String>,
    pub model_dir: PathBuf,
    /// Plinth's own files in the model folder (the manifest, the sidecar and the links it made).
    pub library_files: Vec<RemovalFile>,
    pub library_bytes: u64,
    /// The store blobs this model leaves behind that no other manifest references.
    pub blobs: Vec<RemovalFile>,
    pub blob_bytes: u64,
    /// The files outside the library that the import recorded as this model's sources.
    pub source_folder: Option<PathBuf>,
    pub sources: Vec<RemovalFile>,
    pub source_bytes: u64,
    /// Sources another manifest imports too: they are never deleted, whatever the person ticks.
    pub shared_sources: Vec<PathBuf>,
    /// What leaves the disk when the model is removed with no source deletion.
    pub frees_now_bytes: u64,
    /// What leaves the disk once the Recycle Bin is emptied, with the sources deleted
    /// (`delete_source`) or kept (`false`).
    pub frees_after_empty_bytes: u64,
    /// Set when the model is running or loading, so it cannot be removed now.
    pub blocked: Option<Coded>,
}

/// What a removal did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemovalOutcome {
    pub plan: RemovalPlan,
    /// The source files that went to the Recycle Bin (empty unless `delete_source` was asked for).
    pub recycled: Vec<PathBuf>,
    /// What left the disk now (the same number the plan showed).
    pub frees_now_bytes: u64,
}

impl Library {
    /// The plan of removing a model folder, without changing anything.
    ///
    /// `id` is `<owner>/<repo>@<revision>` (as the library lists a model), `<owner>/<repo>/<revision>` or a file id
    /// from that folder. A folder that has several revisions is refused by name when the revision is left out.
    pub fn model_removal(&self, id: &str, delete_sources: bool) -> Result<RemovalPlan> {
        let folder = self.resolve_model_folder(id)?;
        self.removal_plan_for(&folder, delete_sources)
    }

    /// Remove a model. Without `delete_sources` the user's files are never touched; with it, the files the manifest
    /// records as sources are moved to the Recycle Bin before anything else happens, and a refusal stops the removal.
    pub fn remove_model(&self, id: &str, delete_sources: bool) -> Result<RemovalOutcome> {
        self.remove_model_checked(id, delete_sources, None, &crate::recycle::RecycleBin)
    }

    /// Apply a plan with the same source files the caller reviewed and confirmed.
    pub fn remove_model_confirmed(&self, id: &str, delete_sources: bool, sources: &[RemovalFile]) -> Result<RemovalOutcome> {
        self.remove_model_checked(id, delete_sources, Some(sources), &crate::recycle::RecycleBin)
    }

    #[cfg(test)]
    fn remove_model_with(&self, id: &str, delete_sources: bool, recycler: &dyn Recycler) -> Result<RemovalOutcome> {
        self.remove_model_checked(id, delete_sources, None, recycler)
    }

    fn remove_model_checked(
        &self, id: &str, delete_sources: bool, expected: Option<&[RemovalFile]>, recycler: &dyn Recycler,
    ) -> Result<RemovalOutcome> {
        let _guard = self.lock_store();
        self.remove_model_locked(id, delete_sources, expected, recycler)
    }

    /// The removal itself, for a caller that already holds the store lock: an import that replaces a model with other
    /// files (issue #145) removes the old entry through this very path, so no link or blob of it is left behind.
    /// Nothing in the user's own folders is touched (`delete_sources` is false there).
    pub(crate) fn remove_model_locked(
        &self, id: &str, delete_sources: bool, expected: Option<&[RemovalFile]>, recycler: &dyn Recycler,
    ) -> Result<RemovalOutcome> {
        let folder = self.resolve_model_folder(id)?;
        // Removal must not create a new lock sidecar in a folder it may refuse
        // to touch (for example while a model is running): it holds the stable
        // central lock for the whole operation and additionally waits for the
        // legacy sidecar only when that file already exists.
        let _settings_lock = settings_lock::FolderSettingsLock::acquire_existing(&folder)
            .map_err(settings_lock::SettingsLockError::into_error)?;
        self.remove_folder_locked(&folder, delete_sources, expected, recycler)
    }

    /// Remove a folder whose settings lock is already held for the whole operation.
    pub(crate) fn remove_folder_locked(
        &self, folder: &Path, delete_sources: bool, expected: Option<&[RemovalFile]>, recycler: &dyn Recycler,
    ) -> Result<RemovalOutcome> {
        // Both explicit removal and replacing imports arrive here with the settings
        // lock already held. Validate the exact destination under that lock before
        // any planning, lock acquisition or deletion: an ancestor reparse point or a
        // destination outside the models root must keep every original file intact.
        let _validated = self.validate_model_folder_path(folder)?;
        binding_recovery::refuse_delete(folder)?;
        binding_recovery::test_hooks::run_after_recovery_check(folder);
        let plan = self.removal_plan_for(folder, delete_sources)?;
        if plan.blocked.is_some() {
            return Err(Error::ModelInUse(plan.model_dir.to_string_lossy().into_owned()));
        }
        if delete_sources && expected.is_some_and(|expected| expected != plan.sources) {
            return Err(Error::InvalidRequest("the source files changed since the preview; review the removal plan again".into()));
        }
        let references = referenced_paths(folder);
        let paths = plan.library_files.iter().chain(&plan.blobs).map(|f| &f.path)
            .chain(references.iter()).chain(plan.sources.iter().filter(|_| delete_sources).map(|f| &f.path));
        // Keep the locks through removal of the revision and its CAS references.
        let mut locks = Vec::new();
        let mut locked = HashSet::new();
        for path in paths {
            let id = match filelock::identity_of(path) {
                Ok(id) => id,
                Err(LockError::Refused(_)) => return Err(Error::ModelInUse(path.display().to_string())),
                Err(LockError::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => continue,
                Err(LockError::Io { path, source }) => return Err(Error::Io { path, source }),
            };
            if locked.contains(&id) {
                continue;
            }
            match filelock::acquire(path, LockKind::Maintenance) {
                Ok(lock) => {
                    locked.insert(lock.identity());
                    locks.push(lock);
                }
                Err(LockError::Refused(_)) => return Err(Error::ModelInUse(path.display().to_string())),
                Err(LockError::Io { path, source }) => return Err(Error::Io { path, source }),
            }
        }
        // The user's files first: if the Recycle Bin cannot take one, nothing of Plinth's record has gone yet and the
        // person can restore what did move. Nothing is ever deleted for good.
        let mut recycled = Vec::new();
        if delete_sources {
            for s in &plan.sources {
                recycler.check(&s.path).map_err(|reason| Error::RecycleFailed { path: s.path.clone(), reason })?;
            }
            for s in &plan.sources {
                if filelock::identity_of(&s.path).ok().map(FileIdentity::lock_name) != s.identity {
                    return Err(Error::RecycleFailed { path: s.path.clone(), reason: "the source file changed during removal".into() });
                }
                recycler.recycle(&s.path).map_err(|reason| Error::RecycleFailed { path: s.path.clone(), reason })?;
                if fs::symlink_metadata(&s.path).is_ok() {
                    return Err(Error::RecycleFailed {
                        path: s.path.clone(),
                        reason: "it is still there after the Recycle Bin said it moved it".into(),
                    });
                }
                recycled.push(s.path.clone());
            }
        }
        // Plinth's record: the model folder (manifest, sidecar and the links), then the blobs no manifest references.
        remove_tree(&plan.model_dir)?;
        // A listing kept for this folder (see folder_index) must not be served after it is gone.
        forget_folder(self.root(), &plan.model_dir);
        // the repository folder of an import is Plinth's own too: it goes when it holds no other revision
        if let Some(repo_dir) = plan.model_dir.parent() {
            if repo_dir.starts_with(self.models_dir()) {
                let _ = fs::remove_dir(repo_dir);
            }
        }
        let mut cas = self.open_cas()?;
        for manifest in self.removal_ref_ids(folder, plan.manifest_id.as_deref()) {
            cas.remove_manifest(&manifest)?;
        }
        let hashes: Vec<String> = plan.blobs.iter().filter_map(|b| b.path.file_name().and_then(|n| n.to_str()).map(str::to_string)).collect();
        cas.delete_unreferenced(hashes.iter().map(String::as_str))?;
        drop(locks);
        Ok(RemovalOutcome { recycled, frees_now_bytes: plan.frees_now_bytes, plan })
    }

    /// The model folder an id names, with its segments as the library spells them.
    fn resolve_model_folder(&self, id: &str) -> Result<PathBuf> {
        let id = id.trim().trim_end_matches(['/', '\\']);
        if id.is_empty() {
            return Err(Error::ModelNotFound(String::new()));
        }
        let (head, revision) = match id.split_once('@') {
            Some((h, r)) => (h, Some(r.trim().to_string())),
            None => (id, None),
        };
        let parts: Vec<&str> = head.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
        if parts.len() < 2 {
            return Err(Error::ModelNotFound(id.to_string()));
        }
        let (owner, repo) = (parts[0], parts[1]);
        let mut found: Vec<PathBuf> = Vec::new();
        match revision {
            Some(r) => {
                let d = self.model_dir(owner, repo, &r)?;
                if has_any_file(&d) {
                    found.push(d);
                }
            }
            None if parts.len() >= 3 => {
                let d = self.model_dir(owner, repo, parts[2])?;
                if has_any_file(&d) {
                    found.push(d);
                }
            }
            None => {
                let sample = self.model_dir(owner, repo, "imported")?;
                let dir = sample.parent().expect("model directory has a repository");
                if let Ok(rd) = fs::read_dir(&dir) {
                    for e in rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
                        if has_any_file(&e.path()) {
                            found.push(e.path());
                        }
                    }
                }
            }
        }
        found.sort();
        match found.len() {
            0 => Err(Error::ModelNotFound(id.to_string())),
            1 => self.validate_model_folder_path(&found.remove(0)),
            _ => {
                let list: Vec<String> = found.iter().map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).collect();
                Err(Error::InvalidRequest(format!(
                    "{id:?} names a repository with {} revisions ({}); add @<revision>",
                    list.len(),
                    list.join(", ")
                )))
            }
        }
    }

    /// Validate one exact folder below `models/` before removal or replacement.
    /// Every component must be a plain directory (no symlink/junction/reparse point),
    /// empty, `.`, `..`, absolute/prefix and out-of-library paths are refused, and
    /// the canonical destination must stay below the canonical models root. Only on
    /// Windows are trailing dot/space names refused because only Windows aliases or
    /// trims them; other platforms preserve the folder name verbatim. Any uncertain
    /// I/O result is returned as an error so callers preserve the original files.
    pub(crate) fn validate_model_folder_path(&self, folder: &Path) -> Result<PathBuf> {
        let models = self.models_dir();
        let rel = folder.strip_prefix(&models).map_err(|_| {
            Error::InvalidRequest(format!("the selected model folder is outside the library: {}", folder.display()))
        })?;
        if rel.as_os_str().is_empty() {
            return Err(Error::InvalidRequest(format!("{} is not a model folder below models", folder.display())));
        }
        let mut path = models.clone();
        for part in std::iter::once(None).chain(rel.components().map(Some)) {
            if let Some(part) = part {
                if !matches!(part, std::path::Component::Normal(_)) {
                    return Err(Error::InvalidRequest(format!("unsafe model folder path: {}", folder.display())));
                }
                #[cfg(windows)]
                {
                    let name = part.as_os_str().to_string_lossy();
                    if name.ends_with(['.', ' ']) {
                        return Err(Error::InvalidRequest(format!("unsafe model folder name: {name:?}")));
                    }
                }
                path.push(part);
            }
            if !plain_directory(&path)? {
                return Err(Error::InvalidRequest(format!(
                    "refusing to remove or replace a redirected model folder: {}",
                    path.display()
                )));
            }
        }
        let actual_models = fs::canonicalize(&models).at(&models)?;
        let actual_folder = fs::canonicalize(folder).at(folder)?;
        let relative = actual_folder.strip_prefix(&actual_models)
            .map_err(|_| Error::InvalidRequest("the selected model folder is outside the library".into()))?;
        Ok(models.join(relative))
    }

    /// The manifest ids a folder's files can be referenced under: the manifest's own id, and the downloader's
    /// `owner/repo@revision`.
    fn removal_ref_ids(&self, folder: &Path, manifest_id: Option<&str>) -> Vec<String> {
        let mut ids: Vec<String> = Vec::new();
        if let Some(m) = manifest_id {
            ids.push(m.to_string());
        }
        if let Ok(rel) = folder.strip_prefix(self.models_dir()) {
            let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
            if parts.len() >= 3 {
                ids.push(format!("{}/{}@{}", parts[0], parts[1], parts[2]));
                ids.push(format!("{}/{}", parts[0], parts[1]));
            }
        }
        ids.sort();
        ids.dedup();
        ids
    }

    fn removal_plan_for(&self, folder: &Path, delete_sources: bool) -> Result<RemovalPlan> {
        let manifest_path = folder.join(MANIFEST_FILE);
        let manifest = Variant::load(&manifest_path).ok();
        let reference_ids = self.removal_ref_ids(folder, manifest.as_ref().map(|v| v.id.as_str()));
        let rel = folder.strip_prefix(self.models_dir()).unwrap_or(folder);
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
        let id = if parts.len() >= 3 { format!("{}/{}@{}", parts[0], parts[1], parts[2]) } else { rel.to_string_lossy().replace('\\', "/") };

        let mut library_files = Vec::new();
        walk_files(folder, &mut library_files)?;
        let library_bytes = library_files.iter().map(|f| f.size).sum();

        // The store blobs this model references that no other manifest references: they go with it.
        let cas = self.open_cas()?;
        let blob_paths: Vec<(PathBuf, u64)> = cas
            .index()
            .blobs
            .iter()
            .filter(|(_, e)| e.manifests.iter().any(|m| reference_ids.iter().any(|r| r == m)))
            .filter(|(_, e)| e.manifests.iter().all(|m| reference_ids.iter().any(|r| r == m)))
            .filter_map(|(h, e)| cas.blob_path(h).ok().map(|p| (p, e.size)))
            .collect();
        let blobs: Vec<RemovalFile> = blob_paths.iter().map(|(p, size)| RemovalFile { path: p.clone(), size: *size, link_count: link_count(p), identity: None }).collect();
        let blob_bytes = blobs.iter().map(|b| b.size).sum();

        // The files the import recorded outside the library: the manifest's own paths under the sidecar's folder.
        let sidecar = import_sidecar(folder);
        let (source_folder, mut sources) = match &sidecar {
            Some(side) => {
                let mut v: Vec<RemovalFile> = Vec::new();
                let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
                let root = fs::canonicalize(self.root()).map(strip_verbatim).at(self.root())?;
                for f in manifest.iter().flat_map(|m| m.files.iter()) {
                    // Import records source paths relative to this canonical folder. Ignore paths
                    // redirected through a symlink/junction, outside that folder or into the library.
                    let expected = s_join(&side.source_folder, &f.path);
                    let Ok(p) = fs::canonicalize(&expected).map(strip_verbatim) else { continue };
                    if !p.is_file() || !same_spelling(&p, &expected) || !seen.insert(p.clone()) {
                        continue;
                    }
                    if p.ancestors().any(|a| same_spelling(a, &root)) {
                        continue;
                    }
                    let identity = filelock::identity_of(&p).ok().map(FileIdentity::lock_name);
                    if delete_sources && identity.is_none() {
                        return Err(Error::RecycleFailed { path: p, reason: "cannot verify the identity of the source file".into() });
                    }
                    v.push(RemovalFile { size: fs::metadata(&p).at(&p)?.len(), link_count: link_count(&p), path: p, identity });
                }
                (Some(side.source_folder.clone()), v)
            }
            None => (None, Vec::new()),
        };
        // A source another model imports too is kept, whatever the person ticks: it is not only this model's file.
        let taken = self.source_identities_of_other_models(folder);
        let mut shared_sources = Vec::new();
        if !taken.is_empty() {
            sources.retain(|s| match filelock::identity_of(&s.path) {
                Ok(id) if taken.contains(&id) => {
                    shared_sources.push(s.path.clone());
                    false
                }
                _ => true,
            });
        }
        let source_bytes = sources.iter().map(|s| s.size).sum();

        // Space, counted by data rather than by name: a name that goes while another name of the same data stays frees
        // nothing, and the same byte is counted once when every name goes.
        let mut groups: HashMap<FileIdentity, Group> = HashMap::new();
        let add = |p: &Path, size: u64, recycled: bool, groups: &mut HashMap<FileIdentity, Group>| {
            let Ok(id) = filelock::identity_of(p) else { return };
            let g = groups.entry(id).or_insert_with(|| Group { names: link_count(p).unwrap_or(0), size, removed: 0, has_recycled: false });
            g.removed += 1;
            g.has_recycled |= recycled;
            g.size = g.size.max(size);
        };
        for f in &library_files {
            add(&f.path, f.size, false, &mut groups);
        }
        for b in &blobs {
            add(&b.path, b.size, false, &mut groups);
        }
        for s in &sources {
            add(&s.path, s.size, true, &mut groups);
        }
        let mut frees_now = 0u64;
        let mut frees_after_empty = 0u64;
        for g in groups.values() {
            if g.names == 0 || g.removed < g.names as u64 {
                continue; // another name of the same data stays on disk
            }
            frees_after_empty += g.size;
            if !g.has_recycled {
                frees_now += g.size;
            }
        }

        // A model that is loading or running holds a shared start lock on its files, and the exclusive lock is refused.
        let mut blocked = None;
        let references = referenced_paths(folder);
        let paths = library_files.iter().map(|f| &f.path).chain(references.iter());
        for path in paths {
            match filelock::acquire(path, LockKind::Maintenance) {
                Ok(l) => drop(l),
                Err(LockError::Refused(_)) => {
                    blocked = Some(Coded::new(Code::LibRemoveRunning).path("path", path));
                    break;
                }
                Err(LockError::Io { .. }) => {}
            }
        }

        Ok(RemovalPlan {
            id,
            manifest_id: manifest.map(|v| v.id),
            model_dir: folder.to_path_buf(),
            library_files,
            library_bytes,
            blobs,
            blob_bytes,
            source_folder,
            sources,
            source_bytes,
            shared_sources,
            frees_now_bytes: frees_now,
            frees_after_empty_bytes: if delete_sources { frees_after_empty } else { frees_now },
            blocked,
        })
    }

    /// The data identities of the sources of every other model in the library: a file in there is not only this
    /// model's, and a removal leaves it alone.
    fn source_identities_of_other_models(&self, skip: &Path) -> HashSet<FileIdentity> {
        let mut out = HashSet::new();
        let models = self.models_dir();
        let Ok(owners) = fs::read_dir(&models) else { return out };
        for owner in owners.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            let Ok(repos) = fs::read_dir(owner.path()) else { continue };
            for repo in repos.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
                let Ok(revs) = fs::read_dir(repo.path()) else { continue };
                for rev in revs.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
                    let dir = rev.path();
                    if dir == skip {
                        continue;
                    }
                    let Some(side) = import_sidecar(&dir) else { continue };
                    let mut paths: Vec<PathBuf> = side.referenced.iter().map(|r| r.absolute.clone()).collect();
                    if let Ok(m) = Variant::load(&dir.join(MANIFEST_FILE)) {
                        for f in &m.files {
                            if !side.referenced.iter().any(|r| r.path == f.path) {
                                paths.push(s_join(&side.source_folder, &f.path));
                            }
                        }
                    }
                    for p in paths {
                        if let Ok(id) = filelock::identity_of(&p) {
                            out.insert(id);
                        }
                    }
                }
            }
        }
        out
    }
}

fn referenced_paths(folder: &Path) -> Vec<PathBuf> {
    import_sidecar(folder).map(|side| side.referenced.into_iter().map(|r| r.absolute).collect()).unwrap_or_default()
}

fn same_spelling(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    return a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    #[cfg(not(windows))]
    return a == b;
}

fn plain_directory(path: &Path) -> Result<bool> {
    let meta = fs::symlink_metadata(path).at(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(false);
        }
    }
    Ok(meta.is_dir())
}

/// One group of names of the same data.
struct Group {
    names: u32,
    size: u64,
    removed: u64,
    has_recycled: bool,
}

fn s_join(base: &Path, rel: &str) -> PathBuf {
    base.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
}

fn has_any_file(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut rd| rd.next().is_some())
}

/// Every regular file below `dir`, with its size and link count. Symlinks are skipped.
fn walk_files(dir: &Path, out: &mut Vec<RemovalFile>) -> Result<()> {
    for e in fs::read_dir(dir).at(dir)? {
        let e = e.at(dir)?;
        let ft = e.file_type().at(e.path())?;
        if ft.is_dir() && plain_directory(&e.path())? {
            walk_files(&e.path(), out)?;
        } else if ft.is_file() {
            let p = e.path();
            let size = e.metadata().map(|m| m.len()).unwrap_or(0);
            out.push(RemovalFile { path: p.clone(), size, link_count: link_count(&p), identity: None });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(())
}

/// Deletes a model folder below `models/`, and nothing outside it.
fn remove_tree(dir: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(dir).at(dir)?;
    if meta.is_dir() {
        fs::remove_dir_all(dir).at(dir)?;
    } else {
        fs::remove_file(dir).at(dir)?;
    }
    Ok(())
}


#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use crate::progress::NullSink;

    /// The user's Recycle Bin, faked: the file leaves the folder (it is "in the bin") and the test can see the list.
    struct FakeBin {
        moved: Mutex<Vec<PathBuf>>,
        /// The file name the bin refuses. A name, not a path: the temporary folder can be an 8.3 short name on one
        /// machine and its long name on another, and the planner records the canonical long path. The test cares which
        /// file is refused, not how this machine spells the folder around it.
        fail_name: Option<String>,
    }

    impl FakeBin {
        fn new() -> Self {
            FakeBin { moved: Mutex::new(Vec::new()), fail_name: None }
        }
        fn failing(name: &str) -> Self {
            FakeBin { moved: Mutex::new(Vec::new()), fail_name: Some(name.to_string()) }
        }
        fn moved(&self) -> Vec<PathBuf> {
            self.moved.lock().unwrap().clone()
        }
    }

    impl Recycler for FakeBin {
        fn recycle(&self, path: &Path) -> std::result::Result<(), String> {
            if self.fail_name.as_deref().is_some_and(|n| path.file_name().is_some_and(|f| f.to_string_lossy().eq_ignore_ascii_case(n))) {
                return Err("this drive has no Recycle Bin".into());
            }
            fs::remove_file(path).map_err(|e| e.to_string())?;
            self.moved.lock().unwrap().push(path.to_path_buf());
            Ok(())
        }
    }

    fn write(p: &Path, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    /// The bytes of Plinth's own files that go with the model folder (the manifest and the sidecar): they do leave
    /// the disk when the model is removed, even when the user keeps their model files.
    fn meta_bytes(plan: &RemovalPlan) -> u64 {
        plan.library_files.iter().filter(|f| f.link_count == Some(1)).map(|f| f.size).sum()
    }

    fn lib_in(d: &tempfile::TempDir) -> Library {
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        Library::open(d.path().join("lib")).unwrap()
    }

    struct NoLinks;
    impl plinth_core::cas::Linker for NoLinks {
        fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))
        }
    }

    #[test]
    fn an_imported_model_is_removed_and_the_users_folder_is_untouched() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models").join("Qwen3-8B-Q4_K_M");
        write(&src.join("Qwen3-8B-Q4_K_M.gguf"), &vec![1u8; 4096]);
        write(&src.join("tokenizer.json"), b"{}");
        let lib = lib_in(&d);
        lib.import_folder(&src, &NullSink).unwrap();
        // a file the user adds to their folder afterwards is not part of the model and never touched
        write(&src.join("notes-of-the-user.txt"), b"not part of the model");

        let plan = lib.model_removal("local/Qwen3-8B-Q4_K_M@imported", false).unwrap();
        assert_eq!(plan.library_files.len(), 4, "the manifest, the sidecar and the two links: {plan:?}");
        assert_eq!(plan.sources.len(), 2, "only the files the manifest records: {plan:?}");
        assert!(plan.sources.iter().all(|s| !s.path.ends_with("notes-of-the-user.txt")));
        // the source is still there beside the library links, so removing the links frees nothing now
        assert_eq!(plan.frees_now_bytes, meta_bytes(&plan), "only the manifest and the sidecar leave the disk: {plan:?}");

        let out = lib.remove_model("local/Qwen3-8B-Q4_K_M@imported", false).unwrap();
        assert!(out.recycled.is_empty(), "nothing of the user's is touched by default");
        assert!(!plan.model_dir.exists(), "the model folder is gone");
        assert!(src.join("Qwen3-8B-Q4_K_M.gguf").is_file(), "the user's file is untouched");
        assert!(src.join("notes-of-the-user.txt").is_file());
        assert!(lib.model_removal("local/Qwen3-8B-Q4_K_M@imported", false).is_err());
        assert!(lib.open_cas().unwrap().index().blobs.is_empty(), "the blob it alone referenced is gone");
    }

    #[test]
    fn removing_a_model_keeps_the_blob_another_model_references() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("src").join("A");
        let b = d.path().join("src").join("B");
        write(&a.join("same-Q4_K_M.gguf"), &vec![7u8; 2048]);
        write(&b.join("same-Q4_K_M.gguf"), &vec![7u8; 2048]);
        let lib = lib_in(&d);
        lib.import_folder(&a, &NullSink).unwrap();
        lib.import_folder(&b, &NullSink).unwrap();
        let cas = lib.open_cas().unwrap();
        assert_eq!(cas.index().blobs.len(), 1, "the same bytes are stored once");
        let hash = cas.index().blobs.keys().next().unwrap().clone();
        let b_link = lib.model_dir("local", "B", "imported").unwrap().join("same-Q4_K_M.gguf");

        lib.remove_model("local/A@imported", false).unwrap();
        let cas = lib.open_cas().unwrap();
        assert_eq!(cas.index().blobs.len(), 1, "B still references the blob");
        assert!(cas.index().blobs[&hash].manifests.contains("local/B"), "{:?}", cas.index().blobs);
        assert!(b_link.is_file());
        assert!(same_file::is_same_file(&b_link, cas.blob_path(&hash).unwrap()).unwrap());
    }

    #[test]
    fn an_in_place_model_leaves_the_users_files_alone() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("elsewhere").join("Model-F16");
        write(&src.join("m.gguf"), b"weights on another volume");
        let lib = lib_in(&d);
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        lib.import_folder_with(cas, &src, &NullSink).unwrap();
        let running = filelock::start_lock(&src.join("m.gguf")).unwrap();
        assert!(lib.model_removal("local/Model-F16@imported", false).unwrap().blocked.is_some());
        assert!(matches!(lib.remove_model("local/Model-F16@imported", false), Err(Error::ModelInUse(_))));
        drop(running);
        let plan = lib.model_removal("local/Model-F16@imported", false).unwrap();
        assert_eq!(plan.library_files.len(), 2, "only the manifest and the sidecar are in the library: {plan:?}");
        assert_eq!(plan.sources.len(), 1);
        assert_eq!(plan.frees_now_bytes, meta_bytes(&plan), "the user's weights stay where they are: {plan:?}");

        lib.remove_model("local/Model-F16@imported", false).unwrap();
        assert!(!plan.model_dir.exists());
        assert_eq!(fs::read(src.join("m.gguf")).unwrap(), b"weights on another volume", "the user's file is still there");
    }

    #[test]
    fn a_running_model_is_refused_until_it_stops() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models").join("Run-Q4_K_M");
        write(&src.join("Run-Q4_K_M.gguf"), &vec![3u8; 1024]);
        let lib = lib_in(&d);
        lib.import_folder(&src, &NullSink).unwrap();
        let model_file = lib.model_dir("local", "Run-Q4_K_M", "imported").unwrap().join("Run-Q4_K_M.gguf");

        // a start holds the shared lock on the model's files for as long as it runs
        let running = crate::filelock::start_lock(&model_file).unwrap();
        let plan = lib.model_removal("local/Run-Q4_K_M@imported", false).unwrap();
        assert_eq!(plan.blocked.as_ref().map(|c| c.code), Some(Code::LibRemoveRunning), "{plan:?}");
        let e = lib.remove_model("local/Run-Q4_K_M@imported", false).unwrap_err();
        assert!(matches!(e, Error::ModelInUse(_)), "{e}");
        assert!(model_file.is_file(), "nothing was removed");
        drop(running);

        lib.remove_model("local/Run-Q4_K_M@imported", false).unwrap();
        assert!(!plan.model_dir.exists());
    }

    #[test]
    fn only_the_manifests_sources_go_to_the_recycle_bin() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models").join("Recycle-Q4_K_M");
        write(&src.join("Recycle-Q4_K_M.gguf"), &vec![5u8; 3000]);
        write(&src.join("tokenizer.json"), b"{}");
        let lib = lib_in(&d);
        lib.import_folder(&src, &NullSink).unwrap();
        write(&src.join("the-users-own-notes.txt"), b"keep me");
        let dir = lib.model_dir("local", "Recycle-Q4_K_M", "imported").unwrap();

        let bin = FakeBin::new();
        let out = lib.remove_model_with("local/Recycle-Q4_K_M@imported", true, &bin).unwrap();
        assert_eq!(out.recycled.len(), 2, "{out:?}");
        let names: Vec<String> = bin.moved().iter().filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).collect();
        let moved: Vec<&str> = names.iter().map(String::as_str).collect();
        assert!(moved.contains(&"Recycle-Q4_K_M.gguf") && moved.contains(&"tokenizer.json"), "{moved:?}");
        assert!(!moved.contains(&"the-users-own-notes.txt"));
        assert!(!dir.exists());
        assert!(src.join("the-users-own-notes.txt").is_file(), "the rest of the folder is never touched");
        // the source and the library link were the same data: nothing left the disk now, all of it after the bin is emptied
        assert_eq!(out.frees_now_bytes, meta_bytes(&out.plan), "{out:?}");
        assert_eq!(out.plan.frees_after_empty_bytes, 3002 + meta_bytes(&out.plan), "{out:?}");
    }

    #[test]
    fn a_source_shared_with_another_model_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let a = d.path().join("src").join("A");
        let b = d.path().join("src2").join("B");
        write(&a.join("shared-Q4_K_M.gguf"), &vec![9u8; 512]);
        fs::create_dir_all(&b).unwrap();
        // B's source is another name of the same data (two imports of one file, linked by the user)
        fs::hard_link(a.join("shared-Q4_K_M.gguf"), b.join("shared-Q4_K_M.gguf")).unwrap();
        let lib = lib_in(&d);
        lib.import_folder(&a, &NullSink).unwrap();
        lib.import_folder(&b, &NullSink).unwrap();

        let plan = lib.model_removal("local/A@imported", true).unwrap();
        assert_eq!(plan.shared_sources.len(), 1, "{plan:?}");
        assert!(plan.sources.is_empty(), "the shared source is never offered for deletion: {plan:?}");
        let bin = FakeBin::new();
        lib.remove_model_with("local/A@imported", true, &bin).unwrap();
        assert!(bin.moved().is_empty(), "another model still uses that file");
        assert!(a.join("shared-Q4_K_M.gguf").is_file(), "and it is still on the user's disk");
    }

    #[test]
    fn the_space_freed_counts_shared_data_once_and_only_when_every_name_goes() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models").join("Space-Q4_K_M");
        write(&src.join("Space-Q4_K_M.gguf"), &vec![6u8; 1000]);
        let lib = lib_in(&d);
        lib.import_folder(&src, &NullSink).unwrap();
        let dir = lib.model_dir("local", "Space-Q4_K_M", "imported").unwrap();

        // source + store blob + library link: removing the library alone frees nothing
        let plan = lib.model_removal("local/Space-Q4_K_M@imported", false).unwrap();
        assert_eq!(plan.frees_now_bytes, meta_bytes(&plan), "the weights keep a name, so only Plinth's own files leave: {plan:?}");
        // with the source sent to the bin, the data leaves the disk when the bin is emptied, once
        let plan = lib.model_removal("local/Space-Q4_K_M@imported", true).unwrap();
        assert_eq!(plan.frees_now_bytes, meta_bytes(&plan), "{plan:?}");
        assert_eq!(plan.frees_after_empty_bytes, 1000 + meta_bytes(&plan), "{plan:?}");

        // the user deleted their copy already: the blob and the link are all of it, and the byte is counted once
        fs::remove_file(src.join("Space-Q4_K_M.gguf")).unwrap();
        let plan = lib.model_removal("local/Space-Q4_K_M@imported", false).unwrap();
        assert_eq!(plan.frees_now_bytes, 1000 + meta_bytes(&plan), "the blob and the link are one file with two names: {plan:?}");
        assert!(dir.is_dir());
    }

    #[test]
    fn a_recycle_bin_that_refuses_a_file_stops_the_removal_and_says_which() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("models").join("Stuck-Q4_K_M");
        write(&src.join("Stuck-Q4_K_M.gguf"), &vec![4u8; 128]);
        write(&src.join("tokenizer.json"), b"{}");
        let lib = lib_in(&d);
        lib.import_folder(&src, &NullSink).unwrap();
        let dir = lib.model_dir("local", "Stuck-Q4_K_M", "imported").unwrap();

        let bin = FakeBin::failing("tokenizer.json");
        let e = lib.remove_model_with("local/Stuck-Q4_K_M@imported", true, &bin).unwrap_err();
        match &e {
            Error::RecycleFailed { path, reason } => {
                assert!(path.ends_with("tokenizer.json"), "{path:?}");
                assert!(reason.contains("Recycle Bin"), "{reason}");
            }
            other => panic!("{other}"),
        }
        assert!(dir.join(MANIFEST_FILE).is_file(), "the model's record is still there, so it is still usable");
    }

    #[test]
    fn replacing_a_source_with_the_same_size_invalidates_confirmation() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Replace");
        let weights = src.join("m.gguf");
        write(&weights, b"original");
        let lib = lib_in(&d);
        lib.import_folder(&src, &NullSink).unwrap();
        let plan = lib.model_removal("local/Replace@imported", true).unwrap();
        fs::rename(&weights, src.join("old.gguf")).unwrap();
        write(&weights, b"replaced");
        let error = lib.remove_model_confirmed(&plan.id, true, &plan.sources).unwrap_err();
        assert!(matches!(error, Error::InvalidRequest(_)), "{error}");
        assert_eq!(fs::read(weights).unwrap(), b"replaced");
        assert!(plan.model_dir.is_dir());
    }

    #[test]
    fn an_id_that_names_no_model_is_missing() {
        let d = tempfile::tempdir().unwrap();
        let lib = lib_in(&d);
        assert!(matches!(lib.model_removal("local/nope@imported", false), Err(Error::ModelNotFound(_))));
        assert!(matches!(lib.model_removal("local", false), Err(Error::ModelNotFound(_))));
        assert!(matches!(lib.model_removal("../elsewhere", false), Err(Error::InvalidRequest(_))));
    }

    #[test]
    fn normal_in_place_import_and_removal_plan_bytes_and_receipt_agree() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("elsewhere").join("Normal-F16");
        write(&src.join("m.gguf"), b"weights on another volume");
        let lib = lib_in(&d);
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        lib.import_folder_with(cas, &src, &NullSink).unwrap();
        let dir = lib.model_dir("local", "Normal-F16", "imported").unwrap();
        assert!(!dir.join("plinth.model.json.lock").exists(), "in-place import must not create a settings lock sidecar");

        let plan = lib.model_removal("local/Normal-F16@imported", false).unwrap();
        assert_eq!(plan.library_files.len(), 2, "only the manifest and the import sidecar are in the library: {plan:?}");
        assert_eq!(plan.sources.len(), 1);
        assert_eq!(plan.library_bytes, meta_bytes(&plan));
        assert_eq!(plan.frees_now_bytes, plan.library_bytes, "the user's weights stay where they are: {plan:?}");

        let out = lib.remove_model("local/Normal-F16@imported", false).unwrap();
        assert_eq!(out.plan, plan, "removal receipt must match the previewed plan");
        assert_eq!(out.frees_now_bytes, plan.frees_now_bytes);
        assert!(out.recycled.is_empty());
        assert!(!dir.exists());
        assert_eq!(fs::read(src.join("m.gguf")).unwrap(), b"weights on another volume");
    }

    #[test]
    fn a_user_file_named_like_the_settings_lock_is_counted_and_preserved() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("same-volume").join("LockNamed");
        let user_data = b"user lock-named file bytes";
        write(&src.join("m.gguf"), b"weights");
        write(&src.join("plinth.model.json.lock"), user_data);
        let lib = lib_in(&d);
        lib.import_folder(&src, &NullSink).unwrap();
        let dir = lib.model_dir("local", "LockNamed", "imported").unwrap();
        let user_link = dir.join("plinth.model.json.lock");
        assert_eq!(fs::read(&user_link).unwrap(), user_data);

        let running = filelock::start_lock(&dir.join("m.gguf")).unwrap();
        assert!(matches!(lib.remove_model("local/LockNamed@imported", false), Err(Error::ModelInUse(_))));
        assert_eq!(fs::read(&user_link).unwrap(), user_data, "locking an existing user file must not change its bytes");
        drop(running);

        let plan = lib.model_removal("local/LockNamed@imported", false).unwrap();
        let listed = plan
            .library_files
            .iter()
            .find(|f| f.path == user_link)
            .expect("user file named like the lock sidecar must be counted, not ignored by filename");
        assert_eq!(listed.size, user_data.len() as u64);
        let out = lib.remove_model("local/LockNamed@imported", false).unwrap();
        assert_eq!(out.plan, plan);
        assert!(out.plan.library_files.iter().any(|f| f.path == user_link));
        assert!(!dir.exists());
        assert_eq!(fs::read(src.join("plinth.model.json.lock")).unwrap(), user_data, "the user's source file is untouched");
        assert_eq!(fs::read(src.join("m.gguf")).unwrap(), b"weights");
    }
}
