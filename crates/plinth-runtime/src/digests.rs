//! The record of the SHA-256 of model files that Plinth itself computed, bound to the exact file version it hashed.
//!
//! `<library>/derived/.model-digests.json` maps a path to the digest, the size and the modification time the file had when
//! Plinth hashed it. A digest answers for a file only while the file's size and modification time are the recorded ones: a
//! copy at another path, a restored backup with an older time or a file changed in place has no entry that fits, and is
//! hashed again.
//!
//! Who writes it: the importer and the downloader of this crate (they hash every file they bring in), and the engines'
//! `model_digest` when it streams a file itself. A `plinth.manifest.json` that sits next to a file is not a record: it says
//! what a folder was meant to contain, not which version of the file was hashed, so it never stands in for hashing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};

/// Where a digest was established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Streamed by Plinth from the file itself, on demand.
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
pub fn cache_path(root: &Path) -> PathBuf {
    root.join("derived").join(".model-digests.json")
}

/// The older record `<library>/derived/.source-verified.json` (files checked against the published hash), read only.
pub fn legacy_cache_path(root: &Path) -> PathBuf {
    root.join("derived").join(".source-verified.json")
}

/// The key of a path: case-folded, and on Windows with one kind of separator.
pub fn key(p: &Path) -> String {
    let s = p.to_string_lossy().to_lowercase();
    if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    }
}

/// Size and modification time (ms since the epoch) of a file, as one value to compare.
pub fn stat(p: &Path) -> Option<(u64, i64)> {
    let m = std::fs::metadata(p).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
    Some((m.len(), t))
}

fn load(root: &Path) -> Cache {
    std::fs::read(cache_path(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// A SHA-256 as 64 lowercase hex digits.
pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) && s == s.to_ascii_lowercase()
}

/// The digest Plinth recorded for this file, when the file is still the version that was hashed (same size and modification
/// time). Reads no file contents.
pub fn recorded(root: &Path, path: &Path) -> Option<String> {
    let (size, mtime) = stat(path)?;
    let cache = load(root);
    let e = cache.files.get(&key(path))?;
    (e.size == size && e.mtime_ms == mtime && is_sha256(&e.sha256)).then(|| e.sha256.clone())
}

/// How the recorded digest of this file was established, when it applies to the file as it is now.
pub fn origin(root: &Path, path: &Path) -> Option<Origin> {
    let (size, mtime) = stat(path)?;
    load(root).files.get(&key(path)).filter(|e| e.size == size && e.mtime_ms == mtime).map(|e| e.how)
}

/// The record of earlier versions, read only: path -> (size, modified ms, sha256).
pub fn legacy_recorded(root: &Path, path: &Path) -> Option<String> {
    #[derive(Deserialize, Default)]
    struct Legacy {
        files: BTreeMap<String, (u64, i64, String)>,
    }
    let (size, mtime) = stat(path)?;
    let legacy: Legacy = std::fs::read(legacy_cache_path(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    legacy.files.get(&key(path)).filter(|(s, m, h)| *s == size && *m == mtime && is_sha256(h)).map(|(_, _, h)| h.clone())
}

/// Remembers the digest of the file as it was when it was hashed: `at` is its size and modification time read before the
/// bytes were. Nothing is recorded when the file is not that version any more.
pub fn record_at(root: &Path, path: &Path, sha256: &str, how: Origin, at: (u64, i64)) -> Result<()> {
    if !is_sha256(sha256) || stat(path) != Some(at) {
        return Err(Error::InvalidRequest(format!("{} changed while it was being hashed, so its digest is not recorded", path.display())));
    }
    let mut cache = load(root);
    cache.files.insert(key(path), Entry { size: at.0, mtime_ms: at.1, sha256: sha256.to_string(), how });
    let cp = cache_path(root);
    if let Some(p) = cp.parent() {
        std::fs::create_dir_all(p).at(p)?;
    }
    let tmp = cp.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&cache).map_err(|source| Error::Json { path: cp.clone(), source })?).at(&tmp)?;
    std::fs::rename(&tmp, &cp).at(&cp)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    const SHA_A: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn a_digest_answers_for_the_version_that_was_hashed_and_for_no_other() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let at = stat(&f).unwrap();
        record_at(t.path(), &f, SHA_A, Origin::Import, at).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        assert_eq!(origin(t.path(), &f), Some(Origin::Import));
        // a copy at another path has no record, whatever its time
        let copy = t.path().join("copy.gguf");
        std::fs::copy(&f, &copy).unwrap();
        assert_eq!(recorded(t.path(), &copy), None);
        // the same path with another modification time (a backup restored, an edit) has none either
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(SystemTime::now() - Duration::from_secs(3600)).unwrap();
        assert_eq!(recorded(t.path(), &f), None);
    }

    #[test]
    fn nothing_is_recorded_for_a_file_that_changed_while_it_was_hashed_or_for_a_digest_that_is_not_one() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let at = stat(&f).unwrap();
        std::fs::write(&f, b"abcd").unwrap();
        assert!(record_at(t.path(), &f, SHA_A, Origin::Download, at).is_err());
        let at = stat(&f).unwrap();
        assert!(record_at(t.path(), &f, "not a digest", Origin::Download, at).is_err());
        assert!(!cache_path(t.path()).exists());
    }
}
