//! Content-addressed store.
//!
//! Layout under the store root:
//!
//! ```text
//! <root>/sha256/<first 2 hex>/<64 hex>   blobs
//! <root>/index.json                      size, storage kind and referencing manifests
//! <root>/tmp/                            staging area for imports and gc leftovers
//! ```
//!
//! The store only ever creates, renames and deletes paths inside its root. Importing a file
//! makes a hardlink of it; the original is read, never written, renamed or deleted.
//! The store is single-writer: do not run two mutating processes against one root.

mod index;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use sha2::{Digest, Sha256};

use crate::error::{Error, IoContext, Result};
use crate::hash::{check_sha256, sha256_file, BUF_SIZE};

pub use index::{BlobEntry, Index, Storage, INDEX_VERSION};

/// Space that must stay free after a fallback copy. A half GiB is still far more than a write needs to fail safely, and the
/// old 1 GiB refused copies a drive with room for them (see the download reserve in plinth-runtime, same value).
pub const DEFAULT_COPY_RESERVE: u64 = 512 << 20;

/// Creates hardlinks. A trait so tests can force the failure path.
pub trait Linker: Send + Sync {
    fn hard_link(&self, original: &Path, link: &Path) -> std::io::Result<()>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StdLinker;

impl Linker for StdLinker {
    fn hard_link(&self, original: &Path, link: &Path) -> std::io::Result<()> {
        fs::hard_link(original, link)
    }
}

/// Whether a failed hardlink may fall back to a copy.
#[derive(Debug, Clone, Copy)]
pub struct CopyPolicy {
    pub allow: bool,
    /// Free space that must remain on the target volume after the copy.
    pub reserve_bytes: u64,
}

impl CopyPolicy {
    pub const fn forbid() -> Self {
        CopyPolicy { allow: false, reserve_bytes: DEFAULT_COPY_RESERVE }
    }
    pub const fn allow() -> Self {
        CopyPolicy { allow: true, reserve_bytes: DEFAULT_COPY_RESERVE }
    }
}

impl Default for CopyPolicy {
    fn default() -> Self {
        CopyPolicy::forbid()
    }
}

#[derive(Debug, Default, Clone)]
pub struct ImportOptions {
    pub copy: CopyPolicy,
    /// Fail (and store nothing) unless the file hashes to this value.
    pub expect_sha256: Option<String>,
    /// Record a reference from this manifest id to the blob.
    pub manifest: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Placement {
    Hardlinked,
    Copied,
    /// The blob was already in the store; nothing new was stored.
    AlreadyPresent,
}

#[derive(Debug, Clone)]
pub struct ImportOutcome {
    pub hash: String,
    pub size: u64,
    pub blob: PathBuf,
    pub placement: Placement,
    /// Human-readable notes. Non-empty whenever extra disk space was used.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct MaterializeOutcome {
    pub dest: PathBuf,
    pub placement: Placement,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobProblem {
    pub hash: String,
    pub problem: String,
}

#[derive(Debug, Clone, Default)]
pub struct VerifyReport {
    pub checked: usize,
    pub bytes: u64,
    pub problems: Vec<BlobProblem>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GcKind {
    /// In the index with no referencing manifest.
    Unreferenced,
    /// A blob file the index does not know about.
    Untracked,
    /// A leftover of an interrupted import.
    TmpLeftover,
}

#[derive(Debug, Clone)]
pub struct GcItem {
    pub kind: GcKind,
    pub hash: Option<String>,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
pub struct GcReport {
    pub items: Vec<GcItem>,
    /// Sum of `items[..].size`. Disk space is only released for blobs that no other hardlink
    /// (for example the original file) still points at.
    pub bytes: u64,
    /// `true` when files were actually deleted.
    pub deleted: bool,
}

pub struct Cas {
    root: PathBuf,
    linker: Box<dyn Linker>,
    index: Index,
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Removes a staging file on drop unless it was handed over.
struct TmpGuard(Option<PathBuf>);

impl TmpGuard {
    fn path(&self) -> &Path {
        self.0.as_deref().expect("guard already disarmed")
    }
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for TmpGuard {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

impl Cas {
    /// Open the store at `root`, creating the directory skeleton if needed.
    pub fn open(root: impl Into<PathBuf>) -> Result<Cas> {
        Cas::open_with_linker(root, Box::new(StdLinker))
    }

    pub fn open_with_linker(root: impl Into<PathBuf>, linker: Box<dyn Linker>) -> Result<Cas> {
        let root = root.into();
        fs::create_dir_all(root.join("sha256")).at(&root)?;
        fs::create_dir_all(root.join("tmp")).at(&root)?;
        let index = Index::load(&root.join("index.json"))?;
        Ok(Cas { root, linker, index })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn index(&self) -> &Index {
        &self.index
    }

    pub fn entry(&self, hash: &str) -> Option<&BlobEntry> {
        self.index.blobs.get(hash)
    }

    /// Path of a blob. The hash is validated, so this can never leave `<root>/sha256`.
    pub fn blob_path(&self, hash: &str) -> Result<PathBuf> {
        check_sha256(hash)?;
        Ok(self.root.join("sha256").join(&hash[..2]).join(hash))
    }

    /// `true` when the blob file exists with exactly `size` bytes. Metadata only, no hashing.
    pub fn has_blob(&self, hash: &str, size: u64) -> bool {
        matches!(self.stored_size(hash), Some(s) if s == size)
    }

    /// Size of the blob file on disk, if it exists and the index knows it.
    pub fn stored_size(&self, hash: &str) -> Option<u64> {
        let entry = self.index.blobs.get(hash)?;
        let len = fs::metadata(self.blob_path(hash).ok()?).ok()?.len();
        (len == entry.size).then_some(len)
    }

    fn save(&self) -> Result<()> {
        self.index.save_atomic(&self.root.join("index.json"))
    }

    fn new_tmp(&self) -> PathBuf {
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        self.root
            .join("tmp")
            .join(format!("import-{}-{n}", std::process::id()))
    }

    // ---------------------------------------------------------------- import

    /// Hash `src` (streaming), then store it by hardlink.
    ///
    /// The hardlink is made first, into the staging area, and the staged name is what gets
    /// hashed. A cross-volume source therefore fails immediately, before anything is read.
    pub fn import(&mut self, src: &Path, opts: &ImportOptions) -> Result<ImportOutcome> {
        if let Some(h) = &opts.expect_sha256 {
            check_sha256(h)?;
        }
        let before = fs::metadata(src).at(src)?;
        if !before.is_file() {
            return Err(Error::NotAFile { path: src.into() });
        }

        let mut tmp = TmpGuard(Some(self.new_tmp()));
        let mut warnings = Vec::new();

        let (hash, size, mut placement) = match self.linker.hard_link(src, tmp.path()) {
            Ok(()) => {
                let (h, n) = sha256_file(tmp.path())?;
                (h, n, Placement::Hardlinked)
            }
            Err(e) => {
                let reason = describe_link_error(&e);
                if !opts.copy.allow {
                    return Err(Error::LinkFailed {
                        src: src.into(),
                        dst: tmp.path().into(),
                        reason,
                        cross_volume: is_cross_volume(&e),
                        size: before.len(),
                    });
                }
                ensure_space(&self.root, before.len(), opts.copy.reserve_bytes)?;
                let (h, n) = copy_hashing(src, tmp.path()).at(src)?;
                warnings.push(format!(
                    "hardlink failed ({reason}); copied {n} bytes into the store, \
                     this uses extra disk space"
                ));
                (h, n, Placement::Copied)
            }
        };

        // The source must not have been modified while we read it.
        let after = fs::metadata(src).at(src)?;
        if after.len() != before.len() || size != before.len() || after.modified().ok() != before.modified().ok() {
            return Err(Error::SourceChanged { path: src.into() });
        }
        if let Some(expected) = &opts.expect_sha256 {
            if *expected != hash {
                return Err(Error::HashMismatch {
                    path: src.into(),
                    expected: expected.clone(),
                    actual: hash,
                });
            }
        }

        let blob = self.blob_path(&hash)?;
        if blob.exists() {
            let have = fs::metadata(&blob).at(&blob)?.len();
            if have != size {
                return Err(Error::CorruptBlob {
                    hash,
                    problem: format!(
                        "stored blob has {have} bytes but the imported file has {size}; \
                         run verify and gc before importing again"
                    ),
                });
            }
            placement = Placement::AlreadyPresent;
            warnings.clear();
        } else {
            let parent = blob.parent().expect("blob has a parent");
            fs::create_dir_all(parent).at(parent)?;
            fs::rename(tmp.path(), &blob).at(&blob)?;
            tmp.disarm();
        }

        let storage = match placement {
            Placement::Copied => Storage::Copy,
            _ => Storage::Hardlink,
        };
        self.index.blobs.entry(hash.clone()).or_insert_with(|| BlobEntry {
            size,
            storage,
            added_unix: index::now_unix(),
            manifests: Default::default(),
        });
        if let Some(m) = &opts.manifest {
            if let Some(e) = self.index.blobs.get_mut(&hash) {
                e.manifests.insert(m.clone());
            }
        }
        self.save()?;

        Ok(ImportOutcome { hash, size, blob, placement, warnings })
    }

    // ----------------------------------------------------------- materialize

    /// Make blob `hash` appear at `dest`, by hardlink if possible.
    ///
    /// Never overwrites: if `dest` exists it must already be a link to the same blob.
    pub fn materialize(
        &self,
        hash: &str,
        dest: &Path,
        copy: CopyPolicy,
    ) -> Result<MaterializeOutcome> {
        let blob = self.blob_path(hash)?;
        let meta = fs::metadata(&blob).map_err(|_| Error::BlobMissing { hash: hash.into() })?;
        if let Some(entry) = self.index.blobs.get(hash) {
            if entry.size != meta.len() {
                return Err(Error::CorruptBlob {
                    hash: hash.into(),
                    problem: format!("index says {} bytes, file has {}", entry.size, meta.len()),
                });
            }
        }

        if dest.exists() {
            if same_file::is_same_file(&blob, dest).unwrap_or(false) {
                return Ok(MaterializeOutcome {
                    dest: dest.into(),
                    placement: Placement::AlreadyPresent,
                    warnings: vec![],
                });
            }
            return Err(Error::DestinationExists { path: dest.into() });
        }
        let parent = dest.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        fs::create_dir_all(parent).at(parent)?;

        match self.linker.hard_link(&blob, dest) {
            Ok(()) => Ok(MaterializeOutcome {
                dest: dest.into(),
                placement: Placement::Hardlinked,
                warnings: vec![],
            }),
            Err(e) => {
                let reason = describe_link_error(&e);
                if !copy.allow {
                    return Err(Error::LinkFailed {
                        src: blob,
                        dst: dest.into(),
                        reason,
                        cross_volume: is_cross_volume(&e),
                        size: meta.len(),
                    });
                }
                ensure_space(parent, meta.len(), copy.reserve_bytes)?;
                let mut partial_name = dest.file_name().unwrap_or_default().to_os_string();
                partial_name.push(".plinth-partial");
                let mut partial = TmpGuard(Some(dest.with_file_name(partial_name)));
                let (actual, n) = copy_hashing(&blob, partial.path()).at(&blob)?;
                if actual != hash {
                    return Err(Error::CorruptBlob {
                        hash: hash.into(),
                        problem: format!("content hashes to {actual}; the copy was discarded"),
                    });
                }
                fs::rename(partial.path(), dest).at(dest)?;
                partial.disarm();
                Ok(MaterializeOutcome {
                    dest: dest.into(),
                    placement: Placement::Copied,
                    warnings: vec![format!(
                        "hardlink failed ({reason}); copied {n} bytes to {}, \
                         this uses extra disk space",
                        dest.display()
                    )],
                })
            }
        }
    }

    // ------------------------------------------------------------ references

    /// Record that `manifest` references each blob in `hashes`. Every blob must exist.
    pub fn add_refs<'a>(&mut self, manifest: &str, hashes: impl IntoIterator<Item = &'a str>) -> Result<()> {
        let hashes: Vec<&str> = hashes.into_iter().collect();
        for h in &hashes {
            check_sha256(h)?;
            if !self.index.blobs.contains_key(*h) {
                return Err(Error::BlobMissing { hash: (*h).into() });
            }
        }
        for h in hashes {
            self.index.blobs.get_mut(h).unwrap().manifests.insert(manifest.into());
        }
        self.save()
    }

    /// Drop a manifest's reference to only the specified blobs.
    pub fn remove_refs<'a>(&mut self, manifest: &str, hashes: impl IntoIterator<Item = &'a str>) -> Result<()> {
        for hash in hashes {
            if let Some(entry) = self.index.blobs.get_mut(hash) {
                entry.manifests.remove(manifest);
            }
        }
        self.save()
    }

    /// Drop every reference held by `manifest`. Returns how many blobs it referenced.
    pub fn remove_manifest(&mut self, manifest: &str) -> Result<usize> {
        let mut n = 0;
        for e in self.index.blobs.values_mut() {
            if e.manifests.remove(manifest) {
                n += 1;
            }
        }
        self.save()?;
        Ok(n)
    }

    // ---------------------------------------------------------------- verify

    /// Re-hash one blob. `Ok` means the bytes still match their name.
    pub fn verify_blob(&self, hash: &str) -> Result<()> {
        let blob = self.blob_path(hash)?;
        let meta = fs::metadata(&blob).map_err(|_| Error::BlobMissing { hash: hash.into() })?;
        if let Some(entry) = self.index.blobs.get(hash) {
            if entry.size != meta.len() {
                return Err(Error::CorruptBlob {
                    hash: hash.into(),
                    problem: format!("index says {} bytes, file has {}", entry.size, meta.len()),
                });
            }
        }
        let (actual, _) = sha256_file(&blob)?;
        if actual != hash {
            return Err(Error::CorruptBlob {
                hash: hash.into(),
                problem: format!("content hashes to {actual}"),
            });
        }
        Ok(())
    }

    /// Re-hash every indexed blob.
    pub fn verify_all(&self) -> VerifyReport {
        let mut report = VerifyReport::default();
        for (hash, entry) in &self.index.blobs {
            report.checked += 1;
            report.bytes += entry.size;
            if let Err(e) = self.verify_blob(hash) {
                let problem = match e {
                    Error::BlobMissing { .. } => "blob file is missing".to_string(),
                    Error::CorruptBlob { problem, .. } => problem,
                    other => other.to_string(),
                };
                report.problems.push(BlobProblem { hash: hash.clone(), problem });
            }
        }
        report
    }

    // -------------------------------------------------------------------- gc

    /// List blobs no manifest references, blob files the index lost track of, and staging
    /// leftovers. Nothing is deleted unless `delete` is `true`.
    pub fn gc(&mut self, delete: bool) -> Result<GcReport> {
        let mut report = GcReport::default();

        for (hash, entry) in &self.index.blobs {
            if entry.manifests.is_empty() {
                report.items.push(GcItem {
                    kind: GcKind::Unreferenced,
                    hash: Some(hash.clone()),
                    path: self.blob_path(hash)?,
                    size: entry.size,
                });
            }
        }

        let sha_dir = self.root.join("sha256");
        for shard in read_dir_sorted(&sha_dir)? {
            if !shard.is_dir() {
                continue;
            }
            for file in read_dir_sorted(&shard)? {
                let Some(name) = file.file_name().and_then(|n| n.to_str()) else { continue };
                if !crate::hash::is_valid_sha256(name)
                    || shard.file_name().and_then(|n| n.to_str()) != Some(&name[..2])
                    || self.index.blobs.contains_key(name)
                {
                    continue;
                }
                let size = fs::metadata(&file).at(&file)?.len();
                report.items.push(GcItem {
                    kind: GcKind::Untracked,
                    hash: Some(name.to_string()),
                    path: file,
                    size,
                });
            }
        }

        for file in read_dir_sorted(&self.root.join("tmp"))? {
            if file.is_file() {
                let size = fs::metadata(&file).at(&file)?.len();
                report.items.push(GcItem { kind: GcKind::TmpLeftover, hash: None, path: file, size });
            }
        }

        report.bytes = report.items.iter().map(|i| i.size).sum();

        if delete {
            for item in &report.items {
                self.remove_inside_root(&item.path)?;
                if let Some(h) = &item.hash {
                    self.index.blobs.remove(h);
                }
                if let Some(parent) = item.path.parent() {
                    if parent != self.root.join("tmp") {
                        // Only succeeds when the two-hex directory is empty.
                        let _ = fs::remove_dir(parent);
                    }
                }
            }
            self.save()?;
            report.deleted = true;
        }
        Ok(report)
    }

    /// Delete the named blobs when no manifest references them any more, and nothing else: a blob another manifest
    /// still references stays, and a hash that is not in the index is left alone. Returns how many blobs and bytes left
    /// the disk.
    pub fn delete_unreferenced<'a>(&mut self, hashes: impl IntoIterator<Item = &'a str>) -> Result<(usize, u64)> {
        let mut deleted = 0usize;
        let mut bytes = 0u64;
        let mut saved = false;
        for hash in hashes {
            let Some(entry) = self.index.blobs.get(hash) else { continue };
            if !entry.manifests.is_empty() {
                continue;
            }
            let size = entry.size;
            let path = self.blob_path(hash)?;
            self.remove_inside_root(&path)?;
            if let Some(parent) = path.parent() {
                // Only succeeds when the two-hex directory is empty.
                let _ = fs::remove_dir(parent);
            }
            self.index.blobs.remove(hash);
            deleted += 1;
            bytes += size;
            saved = true;
        }
        if saved {
            self.save()?;
        }
        Ok((deleted, bytes))
    }

    /// The only delete in this crate. Refuses anything that is not lexically inside the root.
    fn remove_inside_root(&self, path: &Path) -> Result<()> {
        let escapes = path.components().any(|c| matches!(c, Component::ParentDir));
        if escapes || !path.starts_with(&self.root) || path == self.root {
            return Err(Error::OutsideRoot { path: path.into(), root: self.root.clone() });
        }
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(Error::Io { path: path.into(), source: e }),
        }
    }
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut v = Vec::new();
    for entry in fs::read_dir(dir).at(dir)? {
        v.push(entry.at(dir)?.path());
    }
    v.sort();
    Ok(v)
}

fn is_cross_volume(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    // ERROR_NOT_SAME_DEVICE on Windows, EXDEV elsewhere.
    #[cfg(windows)]
    const NOT_SAME_DEVICE: i32 = 17;
    #[cfg(not(windows))]
    const NOT_SAME_DEVICE: i32 = 18;
    e.raw_os_error() == Some(NOT_SAME_DEVICE)
}

fn describe_link_error(e: &std::io::Error) -> String {
    if is_cross_volume(e) {
        format!("different volume: {e}")
    } else {
        e.to_string()
    }
}

/// Fail unless `needed + reserve` bytes are free on the volume holding `dir`.
fn ensure_space(dir: &Path, needed: u64, reserve: u64) -> Result<()> {
    let available = fs4::available_space(dir).at(dir)?;
    if available < needed.saturating_add(reserve) {
        return Err(Error::InsufficientSpace {
            dir: dir.into(),
            needed,
            available,
            reserve,
        });
    }
    Ok(())
}

/// Copy `src` to a new file `dst`, hashing the bytes as they pass. Returns `(sha256, length)`.
/// On error the partial `dst` is removed.
fn copy_hashing(src: &Path, dst: &Path) -> std::io::Result<(String, u64)> {
    let result = (|| {
        let mut input = File::open(src)?;
        let mut output = fs::OpenOptions::new().write(true).create_new(true).open(dst)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; BUF_SIZE];
        let mut total = 0u64;
        loop {
            let n = input.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            output.write_all(&buf[..n])?;
            total += n as u64;
        }
        output.sync_all()?;
        Ok((hex::encode(hasher.finalize()), total))
    })();
    if result.is_err() {
        let _ = fs::remove_file(dst);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delete_guard_refuses_paths_outside_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("store");
        let outside = dir.path().join("precious.bin");
        fs::write(&outside, b"keep").unwrap();
        let cas = Cas::open(&root).unwrap();

        assert!(matches!(cas.remove_inside_root(&outside), Err(Error::OutsideRoot { .. })));
        let sneaky = root.join("sha256").join("..").join("..").join("precious.bin");
        assert!(matches!(cas.remove_inside_root(&sneaky), Err(Error::OutsideRoot { .. })));
        assert!(matches!(cas.remove_inside_root(&root), Err(Error::OutsideRoot { .. })));
        assert_eq!(fs::read(&outside).unwrap(), b"keep");

        let inside = root.join("tmp").join("x");
        fs::write(&inside, b"x").unwrap();
        cas.remove_inside_root(&inside).unwrap();
        assert!(!inside.exists());
    }
}
