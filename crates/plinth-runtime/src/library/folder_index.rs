//! The file listing of a model folder, kept between starts (issue #137).
//!
//! Every start asked every `models/<owner>/<repo>/<revision>` folder what it holds: a recursive walk with one `metadata()`
//! per file (see [`folder_files`]). With a large library that is seconds of disk work before the window can say anything,
//! and nothing changes between two starts. This keeps the walk's answer in one file, next to the rest of Plinth's own
//! records:
//!
//! ```text
//! <library>/derived/.library-index.json
//! ```
//!
//! The key is the folder's path; the entry is valid while the folder's own stamp — its modification time and its size — is
//! the one recorded with the listing (plus [`WALK_VERSION`], the version of the walk rules). A folder that changed is walked
//! again, so the second start of an unchanged library reads one file instead of the tree. An import and a removal forget the
//! folder they touched by name ([`forget_folder`]), so a new model is listed at once rather than on the next start.
//!
//! The index is never written under `models/`: the content store's hashing, the removal plans and the engine binding all walk
//! those folders and would see a file that is not part of the model. `derived/` holds Plinth's own records already
//! (`.model-digests.json`), is moved with the library, and is never read as model content.
//!
//! The listed files are the folder's own files only; the import sidecar is read again on every use (see
//! [`crate::library::folder_files`]), because the files it references live on the volume the user keeps them on and may be
//! gone since the listing was kept.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::{Deserialize, Serialize};

use super::{referenced_files, walk_folder_files, FolderCap, FolderFile};
use crate::error::{Error, IoContext, Result};

/// The index file, in the library's `derived` folder (never in `models/`).
pub const INDEX_FILE: &str = ".library-index.json";

/// The version of the walk rules (depth, the dot-directory skip, the per-folder cap) and of this file's shape. A file
/// written under other rules is ignored whole, so a rule change never serves a listing this code would not produce.
pub const WALK_VERSION: u32 = 1;

/// One file of a kept listing. It is spelled out here rather than reusing [`FolderFile`], so the kept file's shape is this
/// module's to change without touching the type the rest of the library reads. Only the path below the folder and the size
/// are kept: the absolute path is the folder joined with that path, so the file stays small (a path prefix per file would
/// double it) and a listing read back is the same listing the walk made.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedFile {
    path: String,
    size: u64,
}

impl CachedFile {
    fn to_folder_file(&self, model_dir: &Path) -> FolderFile {
        let mut absolute = model_dir.to_path_buf();
        for part in self.path.split('/') {
            absolute.push(part);
        }
        FolderFile { path: self.path.clone(), absolute, size: self.size }
    }
}

impl From<&FolderFile> for CachedFile {
    fn from(f: &FolderFile) -> CachedFile {
        CachedFile { path: f.path.clone(), size: f.size }
    }
}

/// What the folder was when it was listed: its modification time (nanoseconds since the epoch) and its size. Together
/// with [`WALK_VERSION`] this is the whole cache key, so a folder that changed is walked again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    mtime_ns: u64,
    size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    mtime_ns: u64,
    size: u64,
    files: Vec<CachedFile>,
}

impl Entry {
    fn stamp(&self) -> Stamp {
        Stamp { mtime_ns: self.mtime_ns, size: self.size }
    }
}

#[derive(Debug, Deserialize)]
struct IndexFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    revisions: BTreeMap<String, Entry>,
}

#[derive(Serialize)]
struct IndexOut<'a> {
    version: u32,
    revisions: &'a BTreeMap<String, Entry>,
}

fn key_of(model_dir: &Path) -> String {
    model_dir.to_string_lossy().into_owned()
}

/// The folder's own stamp, or `None` when it cannot be read (a folder that is gone is not listed at all).
fn stamp_of(model_dir: &Path) -> Option<Stamp> {
    let m = fs::metadata(model_dir).ok()?;
    let mtime_ns = m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos() as u64;
    Some(Stamp { mtime_ns, size: m.len() })
}

/// The kept listings of one library root, for the caller's own run over the model folders.
///
/// One index file is loaded once, every folder asked for is compared with its stamp, and [`FolderIndex::save`] writes the
/// file back when anything changed. A caller that walked every model folder (a full library listing) uses
/// [`FolderIndex::save_full`] to drop entries the listing did not visit, so a removed model does not stay in the file.
pub struct FolderIndex {
    path: PathBuf,
    entries: BTreeMap<String, Entry>,
    /// The folders this run asked about. `save_full` keeps only their entries.
    seen: BTreeSet<String>,
    dirty: bool,
}

impl FolderIndex {
    /// Load the index of `root`. A missing, unreadable or other-version file is an empty index: the walk then fills it.
    pub fn open(root: &Path) -> FolderIndex {
        let path = root.join("derived").join(INDEX_FILE);
        let entries = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<IndexFile>(&bytes).ok())
            .filter(|f| f.version == WALK_VERSION)
            .map(|f| f.revisions)
            .unwrap_or_default();
        FolderIndex { path, entries, seen: BTreeSet::new(), dirty: false }
    }

    /// The files of `model_dir`: the kept listing when the folder has not changed since it was made, else a walk now.
    pub fn files(&mut self, model_dir: &Path) -> Vec<FolderFile> {
        self.listing(model_dir).0
    }

    /// [`FolderIndex::files`] with the folders the walk had to cut at [`crate::library::FOLDER_MAX_FILES`]. The list of cuts
    /// is from this call's walk, so an unchanged folder (served from the index) reports none: the warning is said once per
    /// walk, on the start that paid for it.
    pub fn listing(&mut self, model_dir: &Path) -> (Vec<FolderFile>, Vec<FolderCap>) {
        let key = key_of(model_dir);
        self.seen.insert(key.clone());
        let stamp = stamp_of(model_dir);
        // The stamp is read before the walk: a folder that changes while it is walked keeps the old stamp, so the next
        // listing walks it again instead of keeping a listing that missed a file.
        let fresh = match (stamp, self.entries.get(&key)) {
            (Some(stamp), Some(entry)) if entry.stamp() == stamp => None,
            _ => Some((stamp, walk_folder_files(model_dir))),
        };
        let (mut files, caps) = match fresh {
            Some((Some(stamp), (files, caps))) => {
                let entry = Entry { mtime_ns: stamp.mtime_ns, size: stamp.size, files: files.iter().map(CachedFile::from).collect() };
                self.entries.insert(key, entry);
                // Either there was no entry or it was stamped differently: the file has to be written back.
                self.dirty = true;
                (files, caps)
            }
            Some((None, (files, caps))) => (files, caps),
            None => {
                let files = self
                    .entries
                    .get(&key)
                    .map(|e| e.files.iter().map(|f| f.to_folder_file(model_dir)).collect())
                    .unwrap_or_default();
                (files, Vec::new())
            }
        };
        // The files an import referenced in place are not part of the folder: their source may be gone, so they are
        // looked for on every use, on a kept listing too.
        referenced_files(model_dir, &mut files);
        (files, caps)
    }

    /// Forget one folder: the next listing walks it again. An import and a removal call this
    /// ([`forget_folder`]) so what they changed is listed at once, rather than on the next start.
    pub fn invalidate(&mut self, model_dir: &Path) {
        self.seen.insert(key_of(model_dir));
        if self.entries.remove(&key_of(model_dir)).is_some() {
            self.dirty = true;
        }
    }

    /// How many folders have a kept listing (for the command and its tests).
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Write the index when anything changed. A run that found every folder unchanged writes nothing, so the second
    /// start of a library reads the file and stops there.
    pub fn save(&mut self) -> Result<()> {
        self.write(false)
    }

    /// Write the index, and drop the entries of folders this run did not ask about: a full library listing only visits the
    /// folders that are there, so a removed model is not left in the file.
    pub fn save_full(&mut self) -> Result<()> {
        self.write(true)
    }

    fn write(&mut self, prune: bool) -> Result<()> {
        if prune {
            let before = self.entries.len();
            let seen = &self.seen;
            self.entries.retain(|key, _| seen.contains(key));
            if self.entries.len() != before {
                self.dirty = true;
            }
        }
        if !self.dirty {
            return Ok(());
        }
        let Some(dir) = self.path.parent() else { return Err(Error::InvalidRequest(format!("{} has no folder", self.path.display()))); };
        fs::create_dir_all(dir).at(dir)?;
        let out = IndexOut { version: WALK_VERSION, revisions: &self.entries };
        let bytes = serde_json::to_vec(&out).map_err(|source| Error::Json { path: self.path.clone(), source })?;
        // Written beside and renamed over: a crash leaves the old index whole, never half a JSON document.
        let mut tmp = tempfile::NamedTempFile::new_in(dir).at(dir)?;
        std::io::Write::write_all(tmp.as_file_mut(), &bytes).at(tmp.path())?;
        tmp.persist(&self.path).map_err(|e| Error::Io { path: self.path.clone(), source: e.error })?;
        self.dirty = false;
        Ok(())
    }
}

/// Forget the listing of one model folder of `root` (an import or a removal), so the next listing walks it again.
/// Nothing is raised when the index cannot be written: it is an optimisation, and a missing entry only costs one walk.
pub fn forget_folder(root: &Path, model_dir: &Path) {
    let mut index = FolderIndex::open(root);
    index.invalidate(model_dir);
    let _ = index.save();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn write(p: &Path, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    /// A library root with one model folder and a real manifest beside its file.
    fn model(d: &Path) -> PathBuf {
        let root = d.join("Plinth");
        let dir = root.join("models").join("local").join("One-Q4_K_M").join("imported");
        write(&dir.join("plinth.manifest.json"), b"{}");
        write(&dir.join("One-Q4_K_M.gguf"), &[7u8; 64]);
        root
    }

    fn rewrite_index(root: &Path, entries: BTreeMap<String, Entry>) {
        let path = root.join("derived").join(INDEX_FILE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, serde_json::to_vec(&IndexOut { version: WALK_VERSION, revisions: &entries }).unwrap()).unwrap();
    }

    fn read_index(root: &Path) -> BTreeMap<String, Entry> {
        serde_json::from_slice::<IndexFile>(&fs::read(root.join("derived").join(INDEX_FILE)).unwrap()).unwrap().revisions
    }

    /// The second start of an unchanged library does not walk: a listing filed under the folder's own stamp is served as it
    /// is, with a file that is not on disk at all (so it can only have come from the index).
    #[test]
    fn an_unchanged_folder_is_served_from_the_index_without_a_walk() {
        let d = tempfile::tempdir().unwrap();
        let root = model(d.path());
        let dir = root.join("models").join("local").join("One-Q4_K_M").join("imported");
        let stamp = stamp_of(&dir).unwrap();
        let fake = CachedFile { path: "from-the-index.gguf".into(), size: 5 };
        let mut entries = BTreeMap::new();
        entries.insert(key_of(&dir), Entry { mtime_ns: stamp.mtime_ns, size: stamp.size, files: vec![fake] });
        rewrite_index(&root, entries);

        let mut index = FolderIndex::open(&root);
        let files = index.files(&dir);
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["from-the-index.gguf"], "the kept listing, not the folder");
        assert_eq!(files[0].absolute, dir.join("from-the-index.gguf"), "the folder joined with the kept path");
        assert_eq!(files[0].size, 5);
        assert!(!index.dirty, "an unchanged folder writes nothing back");
        index.save().unwrap();
        assert_eq!(read_index(&root).len(), 1, "and the index is still the one that was read");
    }

    /// A folder that changed is walked again, and the new listing replaces the old one.
    #[test]
    fn a_changed_folder_is_walked_again() {
        let d = tempfile::tempdir().unwrap();
        let root = model(d.path());
        let dir = root.join("models").join("local").join("One-Q4_K_M").join("imported");
        let mut index = FolderIndex::open(&root);
        assert_eq!(index.files(&dir).len(), 2);
        index.save().unwrap();
        assert_eq!(read_index(&root).len(), 1, "the walk was kept");

        std::thread::sleep(Duration::from_millis(25)); // a folder's mtime has a real resolution on both CI filesystems
        write(&dir.join("tokenizer.json"), b"{}");
        let mut index = FolderIndex::open(&root);
        let files = index.files(&dir);
        assert_eq!(files.len(), 3, "{files:?}");
        assert!(files.iter().any(|f| f.path == "tokenizer.json"), "the new file is listed");
    }

    /// The index lives outside the model folders (the content store, removal and the engine binding walk those and must not
    /// see a file of Plinth's own), and the file is not listed as part of the model either.
    #[test]
    fn the_index_lives_outside_the_model_folders() {
        let d = tempfile::tempdir().unwrap();
        let root = model(d.path());
        let dir = root.join("models").join("local").join("One-Q4_K_M").join("imported");
        let mut index = FolderIndex::open(&root);
        index.files(&dir);
        index.save().unwrap();
        let index_path = root.join("derived").join(INDEX_FILE);
        assert!(index_path.is_file(), "{}", index_path.display());
        assert!(!index_path.starts_with(root.join("models")));
        assert!(!walk_folder_files(&dir).0.iter().any(|f| f.path.contains("library-index")), "the folder holds no index file");
    }

    /// An import forgets its folder: a listing kept for it before the import is not served afterwards.
    #[test]
    fn an_import_forgets_the_folder_it_wrote() {
        use crate::progress::NullSink;
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("One-Q4_K_M");
        write(&src.join("One-Q4_K_M.gguf"), &[3u8; 32]);
        let lib = crate::library::Library::open(d.path().join("Plinth")).unwrap();
        let dir = lib.model_dir("local", "One-Q4_K_M", "imported").unwrap();
        // A listing kept before the import (the folder does not exist yet), filed under a stamp of its own.
        rewrite_index(lib.root(), BTreeMap::from([(key_of(&dir), Entry { mtime_ns: 1, size: 2, files: vec![] })]));

        lib.import_folder(&src, &NullSink).unwrap();
        assert!(dir.join("plinth.manifest.json").is_file());
        let mut index = FolderIndex::open(lib.root());
        let files = index.files(&dir);
        assert!(files.iter().any(|f| f.path == "plinth.manifest.json"), "the kept entry was forgotten: {files:?}");
        assert!(files.iter().any(|f| f.path == "One-Q4_K_M.gguf"));
    }

    /// A removal forgets the folder too, and a full listing drops entries of folders that are no longer there.
    #[test]
    fn a_removal_forgets_the_folder_it_removed() {
        use crate::progress::NullSink;
        crate::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("One-Q4_K_M");
        write(&src.join("One-Q4_K_M.gguf"), &[3u8; 32]);
        let lib = crate::library::Library::open(d.path().join("Plinth")).unwrap();
        lib.import_folder(&src, &NullSink).unwrap();
        let dir = lib.model_dir("local", "One-Q4_K_M", "imported").unwrap();
        let mut index = FolderIndex::open(lib.root());
        index.files(&dir);
        index.save().unwrap();
        assert_eq!(read_index(lib.root()).len(), 1);

        lib.remove_model("local/One-Q4_K_M@imported", false).unwrap();
        assert_eq!(read_index(lib.root()).len(), 0, "removal forgot the folder");
    }

    /// A full listing saves and drops the entries it did not visit; a partial run keeps the rest.
    #[test]
    fn a_full_listing_drops_entries_it_did_not_visit() {
        let d = tempfile::tempdir().unwrap();
        let root = model(d.path());
        let dir = root.join("models").join("local").join("One-Q4_K_M").join("imported");
        rewrite_index(&root, BTreeMap::from([("gone".to_string(), Entry { mtime_ns: 1, size: 2, files: vec![] })]));
        let mut index = FolderIndex::open(&root);
        index.files(&dir);
        index.save().unwrap();
        assert_eq!(read_index(&root).len(), 2, "a partial run keeps what it did not visit");

        let mut index = FolderIndex::open(&root);
        index.files(&dir);
        index.save_full().unwrap();
        assert_eq!(read_index(&root).len(), 1, "a full run drops what it did not visit");
        assert!(read_index(&root).contains_key(&key_of(&dir)));
    }

    /// An index written under other walk rules is ignored whole: the listing is walked again rather than served.
    #[test]
    fn an_index_of_another_version_is_ignored() {
        let d = tempfile::tempdir().unwrap();
        let root = model(d.path());
        let dir = root.join("models").join("local").join("One-Q4_K_M").join("imported");
        let path = root.join("derived").join(INDEX_FILE);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let stamp = stamp_of(&dir).unwrap();
        let mut entries = BTreeMap::new();
        entries.insert(key_of(&dir), Entry { mtime_ns: stamp.mtime_ns, size: stamp.size, files: vec![] });
        fs::write(&path, serde_json::to_vec(&IndexOut { version: WALK_VERSION + 1, revisions: &entries }).unwrap()).unwrap();
        let mut index = FolderIndex::open(&root);
        assert_eq!(index.len(), 0, "another version's file is not read");
        assert_eq!(index.files(&dir).len(), 2, "the folder is walked");
    }
}
