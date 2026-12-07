//! The record of the SHA-256 of model files that Plinth itself computed, bound to the exact file version it hashed.
//!
//! `<library>/derived/.model-digests.json` maps a path to the digest, the size and the modification time the file had when
//! Plinth hashed it. A digest answers for a file only while the file's size and modification time are the recorded ones: a
//! copy at another path, a restored backup with an older time or a file changed in place has no entry that fits, and is
//! hashed again.
//!
//! What size and modification time can and cannot tell. The time is kept at the full precision the file system reports
//! (nanoseconds since the epoch; NTFS keeps 100 ns), so a change made within the same millisecond as the hashed version is a
//! different version too. They detect: a file replaced by one of another size, a file written in place (the system moves its
//! time), a copy at another path, a backup restored with its own time. They do not detect: a file of the same size whose time
//! was set back to the recorded value on purpose (`touch -r`, `rsync -t`, a copy tool that keeps times, `set_modified`); a
//! change made inside the granularity of the file system's clock (a file system that keeps 1 or 2 seconds cannot tell two
//! writes in that time apart); a clock that was moved. So the record is a cache key for "this is the file I read", not a
//! defence against someone who is replacing the file and is also setting its time: only reading the bytes again settles that.
//!
//! An entry written by an earlier version of Plinth has only a time in milliseconds. A millisecond cannot tell the version
//! that was hashed from a later one, so such an entry is not trusted: the file counts as not hashed yet and its content is read
//! again (once, and then recorded with the full time). The same goes for the older `derived/.source-verified.json`, which kept
//! milliseconds too and is no longer read.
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
    /// Verified after a binary patch rebuilt the file (the MTP upgrade of a GGUF shard, `plinth_engines::mtp`).
    Patch,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    size: u64,
    /// Modification time in nanoseconds since the epoch. Absent in an entry of an earlier version, which had `mtime_ms` only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mtime_ns: Option<i64>,
    /// An earlier version's millisecond time. Never trusted and never written again: it only says that the entry is old.
    #[serde(default, skip_serializing)]
    #[allow(dead_code)]
    mtime_ms: Option<i64>,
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


/// The key of a path: case-folded, and on Windows with one kind of separator.
pub fn key(p: &Path) -> String {
    let s = p.to_string_lossy().to_lowercase();
    if cfg!(windows) {
        s.replace('/', "\\")
    } else {
        s
    }
}

/// Size and modification time (nanoseconds since the epoch, as precise as the file system keeps it) of a file, as one value to
/// compare. Milliseconds are not enough: two versions written within one millisecond would have the same value.
pub fn stat(p: &Path) -> Option<(u64, i64)> {
    let m = std::fs::metadata(p).ok()?;
    let t = i64::try_from(m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos()).ok()?;
    Some((m.len(), t))
}

fn load(root: &Path) -> Cache {
    std::fs::read(cache_path(root)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// A SHA-256 as 64 lowercase hex digits.
pub fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) && s == s.to_ascii_lowercase()
}

/// The entry that is valid for the file as it is now: the same size and the same modification time to the nanosecond. An entry
/// with a millisecond time only (an earlier version's) is never valid, see the module notes.
fn valid_entry(cache: &Cache, path: &Path) -> Option<Entry> {
    let (size, mtime) = stat(path)?;
    let e = cache.files.get(&key(path))?;
    (e.size == size && e.mtime_ns == Some(mtime) && is_sha256(&e.sha256)).then(|| e.clone())
}

/// The digest Plinth recorded for this file, when the file is still the version that was hashed (same size and modification
/// time, to the nanosecond). Reads no file contents.
pub fn recorded(root: &Path, path: &Path) -> Option<String> {
    valid_entry(&load(root), path).map(|e| e.sha256)
}

/// How the recorded digest of this file was established, when it applies to the file as it is now.
pub fn origin(root: &Path, path: &Path) -> Option<Origin> {
    valid_entry(&load(root), path).map(|e| e.how)
}

/// Remembers the digest of the file as it was when it was hashed: `at` is its size and modification time read before the
/// bytes were. Nothing is recorded when the file is not that version any more.
pub fn record_at(root: &Path, path: &Path, sha256: &str, how: Origin, at: (u64, i64)) -> Result<()> {
    if !is_sha256(sha256) || stat(path) != Some(at) {
        return Err(Error::InvalidRequest(format!("{} changed while it was being hashed, so its digest is not recorded", path.display())));
    }
    let mut cache = load(root);
    // entries of an earlier version (a time in milliseconds only) are not trusted and are not carried over
    cache.files.retain(|_, e| e.mtime_ns.is_some());
    cache.files.insert(key(path), Entry { size: at.0, mtime_ns: Some(at.1), mtime_ms: None, sha256: sha256.to_string(), how });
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
    fn a_change_within_the_same_millisecond_is_a_different_version() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let ms = |n: u64| SystemTime::UNIX_EPOCH + Duration::from_millis(1_700_000_000_000 + n);
        let set = |at: SystemTime| std::fs::File::options().write(true).open(&f).unwrap().set_modified(at).unwrap();
        set(ms(0));
        let at = stat(&f).unwrap();
        record_at(t.path(), &f, SHA_A, Origin::Local, at).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        // 300 microseconds later: the same millisecond, the same size
        set(ms(0) + Duration::from_micros(300));
        let later = stat(&f).unwrap();
        assert_eq!(later.1 / 1_000_000, at.1 / 1_000_000, "the two times differ below the millisecond only");
        assert_ne!(later, at, "the stored time has more than milliseconds");
        assert_eq!(recorded(t.path(), &f), None);
        assert_eq!(origin(t.path(), &f), None);
        // and a record made for the later version answers for it, and not for the earlier one
        record_at(t.path(), &f, SHA_A, Origin::Local, later).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        set(ms(0));
        assert_eq!(recorded(t.path(), &f), None);
    }

    #[test]
    fn an_entry_of_an_earlier_version_with_a_time_in_milliseconds_only_is_not_trusted() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let (size, ns) = stat(&f).unwrap();
        // the file as the earlier version wrote it: the right size, the right time to the millisecond
        let old = serde_json::json!({ "files": { key(&f): { "size": size, "mtime_ms": ns / 1_000_000, "sha256": SHA_A, "how": "import" } } });
        std::fs::create_dir_all(cache_path(t.path()).parent().unwrap()).unwrap();
        std::fs::write(cache_path(t.path()), serde_json::to_vec(&old).unwrap()).unwrap();
        assert_eq!(recorded(t.path(), &f), None, "the file is treated as not hashed, so its content is read again");
        assert_eq!(origin(t.path(), &f), None);
        // hashing it again records it with the full time, and the old entries of other files are not carried along
        let other = t.path().join("other.gguf");
        std::fs::write(&other, b"xyz").unwrap();
        let olds = serde_json::json!({ "files": { key(&f): { "size": size, "mtime_ms": ns / 1_000_000, "sha256": SHA_A, "how": "import" }, key(&other): { "size": 3, "mtime_ms": 1, "sha256": SHA_A, "how": "local" } } });
        std::fs::write(cache_path(t.path()), serde_json::to_vec(&olds).unwrap()).unwrap();
        record_at(t.path(), &f, SHA_A, Origin::Local, stat(&f).unwrap()).unwrap();
        assert_eq!(recorded(t.path(), &f).as_deref(), Some(SHA_A));
        assert_eq!(recorded(t.path(), &other), None);
        let text = std::fs::read_to_string(cache_path(t.path())).unwrap();
        assert!(text.contains("mtime_ns") && !text.contains("mtime_ms"), "{text}");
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
