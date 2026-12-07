//! The content identity (SHA-256) of the model files a conversion reads.
//!
//! Path, size and modification time find candidates and draw previews, nothing more: two different models can have the
//! same sizes, and a file can be replaced under the same name, size and time. What a derived folder is named by, what a
//! stamp records and what a conversion resumes from is the SHA-256 of the file's bytes.
//!
//! Where a digest comes from, in this order:
//! 1. the cache `<library>/derived/.model-digests.json`, keyed by path and valid only while the file's size and modification
//!    time are the ones recorded with it;
//! 2. the digest recorded when the model was downloaded or imported (`plinth.manifest.json` next to the file), accepted
//!    only when the size equals the recorded one and the file is not newer than the manifest;
//! 3. the old `derived/.source-verified.json` of earlier versions (files checked against the published hash);
//! 4. otherwise [`ensure`] streams the file once, tells the user what it is doing and how big the file is, and records the
//!    result in the cache.
//!
//! A digest proves content, nothing else. Whether a file is "the verified model" is decided by comparing the digest with
//! the published hash ([`crate::qwen4::set_state`]), and the warnings about a model outside that set stay as they are.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::error::{Error, IoContext, Result};
use crate::library::Library;

/// Where a digest was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Streamed by Plinth from the file itself.
    Local,
    /// Verified when the model was downloaded.
    Download,
    /// Verified when the model was imported.
    Import,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    size: u64,
    mtime_ms: i64,
    sha256: String,
    how: Origin,
}

#[derive(Serialize, Deserialize, Default)]
struct Cache {
    files: BTreeMap<String, Entry>,
}

/// `<library>/derived/.model-digests.json`
pub fn cache_path(lib: &Library) -> PathBuf {
    lib.root().join("derived").join(".model-digests.json")
}

fn legacy_cache_path(lib: &Library) -> PathBuf {
    lib.root().join("derived").join(".source-verified.json")
}

fn key(p: &Path) -> String {
    p.to_string_lossy().to_lowercase()
}

/// Size and modification time (ms since the epoch) of a file, as one value to compare.
pub fn stat(p: &Path) -> Option<(u64, i64)> {
    let m = std::fs::metadata(p).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
    Some((m.len(), t))
}

fn load(lib: &Library) -> Cache {
    std::fs::read(cache_path(lib)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) && s == s.to_ascii_lowercase()
}

/// The digest recorded for this file when it was downloaded or imported: the `plinth.manifest.json` in its folder or one of
/// the three above it, when the file is listed there with this size and has not been modified since the manifest was written.
fn from_manifest(path: &Path, size: u64, mtime_ms: i64) -> Option<String> {
    let mut dir = path.parent()?;
    for _ in 0..4 {
        let m = dir.join(plinth_runtime::library::MANIFEST_FILE);
        if m.is_file() {
            if mtime_ms > stat(&m)?.1 {
                return None;
            }
            let v = plinth_core::manifest::Variant::load(&m).ok()?;
            let rel = path.strip_prefix(dir).ok()?.to_string_lossy().replace('\\', "/").to_lowercase();
            return v.files.iter().find(|f| f.path.to_lowercase() == rel && f.size == size && is_sha256(&f.sha256)).map(|f| f.sha256.clone());
        }
        dir = dir.parent()?;
    }
    None
}

/// The digest of this file when Plinth already has one that is valid for the file as it is now. Reads no file contents.
pub fn known(lib: &Library, path: &Path) -> Option<String> {
    let (size, mtime) = stat(path)?;
    if let Some(e) = load(lib).files.get(&key(path)) {
        if e.size == size && e.mtime_ms == mtime && is_sha256(&e.sha256) {
            return Some(e.sha256.clone());
        }
    }
    if let Some(sha) = from_manifest(path, size, mtime) {
        return Some(sha);
    }
    // the cache of earlier versions: path -> (size, modified ms, sha256) of files that were checked against the published hash
    #[derive(Deserialize, Default)]
    struct Legacy {
        files: BTreeMap<String, (u64, i64, String)>,
    }
    let legacy: Legacy = std::fs::read(legacy_cache_path(lib)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    legacy.files.get(&key(path)).filter(|(s, m, h)| *s == size && *m == mtime && is_sha256(h)).map(|(_, _, h)| h.clone())
}

/// Remembers a digest for this file as it is now (size and modification time read here). `how` says where it was verified.
pub fn record(lib: &Library, path: &Path, sha256: &str, how: Origin) -> Result<()> {
    record_at(lib, path, sha256, how, stat(path).ok_or_else(|| Error::Unsupported(format!("{} cannot be read.", path.display())))?)
}

fn record_at(lib: &Library, path: &Path, sha256: &str, how: Origin, (size, mtime_ms): (u64, i64)) -> Result<()> {
    let mut cache = load(lib);
    cache.files.insert(key(path), Entry { size, mtime_ms, sha256: sha256.to_string(), how });
    let cp = cache_path(lib);
    if let Some(p) = cp.parent() {
        std::fs::create_dir_all(p).at(p)?;
    }
    let tmp = cp.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&cache).expect("json")).at(&tmp)?;
    std::fs::rename(&tmp, &cp).at(&cp)?;
    Ok(())
}

/// The files among `paths` that have no digest yet, with their sizes: what [`ensure`] would have to read.
pub fn unhashed<'a>(lib: &Library, paths: impl IntoIterator<Item = &'a PathBuf>) -> Vec<(PathBuf, u64)> {
    paths.into_iter().filter(|p| known(lib, p).is_none()).map(|p| (p.clone(), std::fs::metadata(p).map(|m| m.len()).unwrap_or(0))).collect()
}

/// "36.2 GB" for the sentences that tell the user how much is read.
pub fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// The sentence a plan shows for a file that has to be read once.
pub fn hashing_sentence(path: &Path, size: u64) -> String {
    format!(
        "Read {} ({}) once to compute its SHA-256, so Plinth knows exactly which file this is before it converts anything. The result is remembered while the file's size and time stay the same.",
        path.display(),
        gb(size)
    )
}

/// The digest of the file, streamed on demand when Plinth has none: one read, with progress events (`task` is `hash <role>`,
/// the message names the file and its size) and cancel checks, remembered by path, size and modification time. A file that
/// changes while it is read is an error, not a digest.
pub fn ensure(lib: &Library, role: &str, path: &Path, sink: &dyn Progress) -> Result<String> {
    if let Some(sha) = known(lib, path) {
        return Ok(sha);
    }
    let before = stat(path).ok_or_else(|| Error::Unsupported(format!("{role}: {} cannot be read.", path.display())))?;
    let total = before.0;
    let task = format!("hash {role}");
    let what = format!("Computing the SHA-256 of {} ({}) to know exactly which file this is", path.display(), gb(total));
    sink.event(ProgressEvent { task: task.clone(), done_bytes: 0, total_bytes: Some(total), message: Some(what.clone()) });
    let mut f = File::open(path).at(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 4 << 20];
    let mut done = 0u64;
    let mut last = Instant::now() - Duration::from_secs(1);
    loop {
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let n = f.read(&mut buf).at(path)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        done += n as u64;
        if last.elapsed() >= Duration::from_millis(250) {
            last = Instant::now();
            sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(what.clone()) });
        }
    }
    let sha = hex::encode(h.finalize());
    if stat(path) != Some(before) || done != total {
        return Err(Error::Unsupported(format!("{role}: {} changed while it was being read, so its SHA-256 is not recorded. Nothing is converted.", path.display())));
    }
    record_at(lib, path, &sha, Origin::Local, before)?;
    Ok(sha)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;

    fn lib_in(t: &tempfile::TempDir) -> Library {
        Library::new(t.path().join("lib"))
    }

    #[test]
    fn a_file_is_streamed_once_and_remembered_by_size_and_time() {
        let t = tempfile::tempdir().unwrap();
        let lib = lib_in(&t);
        let f = t.path().join("a.gguf");
        std::fs::write(&f, b"abc").unwrap();
        assert!(known(&lib, &f).is_none());
        let sha = ensure(&lib, "weights", &f, &NoProgress).unwrap();
        assert_eq!(sha, hex::encode(Sha256::digest(b"abc")));
        assert_eq!(known(&lib, &f), Some(sha.clone()));
        // the same size and a later time: the cached digest no longer answers for the file
        std::fs::write(&f, b"abd").unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(5);
        File::options().write(true).open(&f).unwrap().set_modified(later).unwrap();
        assert!(known(&lib, &f).is_none());
        assert_ne!(ensure(&lib, "weights", &f, &NoProgress).unwrap(), sha);
    }

    #[test]
    fn the_digest_recorded_at_download_is_used_only_while_the_file_is_not_newer_than_its_manifest() {
        use plinth_core::manifest::{ManifestFile, Role, Variant, VariantTag};
        let t = tempfile::tempdir().unwrap();
        let lib = lib_in(&t);
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let sha = hex::encode(Sha256::digest(b"abc"));
        let v = Variant {
            schema: plinth_core::manifest::MANIFEST_SCHEMA,
            id: "m".into(),
            family: "m".into(),
            variant: VariantTag::Custom,
            name: "m".into(),
            engines: vec![],
            files: vec![ManifestFile { path: "m.gguf".into(), role: Role::Weights, size: 3, sha256: sha.clone(), shared: false }],
        };
        v.save(&t.path().join(plinth_runtime::library::MANIFEST_FILE)).unwrap();
        assert_eq!(known(&lib, &f), Some(sha), "listed with this size and not modified since");
        // modified after the manifest was written: not trusted
        std::fs::write(&f, b"abd").unwrap();
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        File::options().write(true).open(&f).unwrap().set_modified(later).unwrap();
        assert!(known(&lib, &f).is_none());
    }

    #[test]
    fn a_file_that_cannot_be_read_or_is_cancelled_records_nothing() {
        struct Stop;
        impl Progress for Stop {
            fn event(&self, _: ProgressEvent) {}
            fn cancelled(&self) -> bool {
                true
            }
        }
        let t = tempfile::tempdir().unwrap();
        let lib = lib_in(&t);
        let f = t.path().join("a.gguf");
        std::fs::write(&f, b"abc").unwrap();
        assert!(matches!(ensure(&lib, "weights", &f, &Stop), Err(Error::Cancelled)));
        assert!(known(&lib, &f).is_none() && !cache_path(&lib).exists());
        assert!(ensure(&lib, "weights", &t.path().join("gone.gguf"), &NoProgress).is_err());
    }
}
