//! The content identity (SHA-256) of the model files a conversion reads.
//!
//! Path, size and modification time find candidates and draw previews, nothing more: two different models can have the
//! same sizes, and a file can be replaced under the same name, size and time. What a derived folder is named by, what a
//! stamp records and what a conversion resumes from is the SHA-256 of the file's bytes.
//!
//! Where a digest comes from, in this order:
//! 1. the record `<library>/derived/.model-digests.json` ([`plinth_runtime::digests`]): written by Plinth itself when it
//!    downloaded or imported the file and hashed it, or when it streamed the file on demand. An entry applies only to the
//!    version of the file that was hashed: the same path, size and modification time (to the nanosecond) as were read then. A
//!    copy at another path, a restored backup with an older time and a file edited in place do not match it. What that can and
//!    cannot detect is in the notes of [`plinth_runtime::digests`]. An entry of an earlier version, which kept milliseconds,
//!    and the old `derived/.source-verified.json`, which did too, do not answer: such a file is read again;
//! 2. otherwise [`ensure`] streams the file once, tells the user what it is doing and how big the file is, and records the
//!    result.
//!
//! A `plinth.manifest.json` next to a file is not a source of digests. It is a sidecar that lives beside a file anyone can
//! replace or copy, and its listing says nothing about which version of the file was hashed. It may name a candidate, never
//! stand in for hashing.
//!
//! A digest proves content, nothing else. Whether a file is "the verified model" is decided by comparing the digest with
//! the published hash ([`crate::qwen4::set_state`]), and the warnings about a model outside that set stay as they are.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::error::{Error, IoContext, Result};
use crate::library::Library;

pub use plinth_runtime::digests::{stat, Origin};

/// `<library>/derived/.model-digests.json`
pub fn cache_path(lib: &Library) -> PathBuf {
    plinth_runtime::digests::cache_path(lib.root())
}

/// The digest of this file when Plinth already has one that is valid for the file as it is now (the version that was hashed).
/// Reads no full file: it checks the recorded size, time, file identity and small byte sample; a mismatch means the file
/// is hashed again by [`ensure`].
pub fn known(lib: &Library, path: &Path) -> Option<String> {
    plinth_runtime::digests::recorded(lib.root(), path)
}

/// How the digest of this file was established, when there is one for the file as it is now.
pub fn origin(lib: &Library, path: &Path) -> Option<Origin> {
    plinth_runtime::digests::origin(lib.root(), path)
}

/// Remembers a digest for this file as it is now (size and modification time read here). `how` says where it was verified.
/// Only for a digest Plinth computed from this very file a moment ago, see [`record_at`].
pub fn record(lib: &Library, path: &Path, sha256: &str, how: Origin) -> Result<()> {
    let at = stat(path).ok_or_else(|| Error::Unsupported(format!("{} cannot be read.", path.display())))?;
    record_at(lib, path, sha256, how, at)
}

/// Remembers a digest for the version of the file whose size and modification time were `at` when it was hashed. A file that
/// is no longer that version records nothing.
pub fn record_at(lib: &Library, path: &Path, sha256: &str, how: Origin, at: (u64, i64)) -> Result<()> {
    plinth_runtime::digests::record_at(lib.root(), path, sha256, how, at).map_err(|e| Error::Unsupported(e.to_string()))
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
    fn a_record_with_a_time_in_milliseconds_is_not_trusted_and_the_file_is_read_again() {
        let t = tempfile::tempdir().unwrap();
        let lib = lib_in(&t);
        let f = t.path().join("a.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let (size, ns) = stat(&f).unwrap();
        // an earlier version's record that fits the file to the millisecond, with a digest that is not the file's
        let wrong = "0".repeat(64);
        let old = serde_json::json!({ "files": { plinth_runtime::digests::key(&f): { "size": size, "mtime_ms": ns / 1_000_000, "sha256": wrong, "how": "import" } } });
        std::fs::create_dir_all(cache_path(&lib).parent().unwrap()).unwrap();
        std::fs::write(cache_path(&lib), serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(known(&lib, &f).is_none() && unhashed(&lib, [&f]).len() == 1, "the file counts as not hashed");
        // the content decides, not the old record
        assert_eq!(ensure(&lib, "weights", &f, &NoProgress).unwrap(), hex::encode(Sha256::digest(b"abc")));
        assert_eq!(origin(&lib, &f), Some(Origin::Local));
    }

    #[test]
    fn a_file_changed_within_the_same_millisecond_is_read_again() {
        let t = tempfile::tempdir().unwrap();
        let lib = lib_in(&t);
        let f = t.path().join("a.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let set = |at: std::time::SystemTime| File::options().write(true).open(&f).unwrap().set_modified(at).unwrap();
        let base = std::time::UNIX_EPOCH + Duration::from_millis(1_700_000_000_000);
        set(base);
        let first = ensure(&lib, "weights", &f, &NoProgress).unwrap();
        // other bytes of the same size, 300 microseconds later: the same millisecond
        std::fs::write(&f, b"abd").unwrap();
        set(base + Duration::from_micros(300));
        assert!(known(&lib, &f).is_none());
        let second = ensure(&lib, "weights", &f, &NoProgress).unwrap();
        assert_ne!(first, second);
        assert_eq!(second, hex::encode(Sha256::digest(b"abd")));
    }

    /// A `plinth.manifest.json` listing `rel` with `sha` and `size`, as an import writes it.
    fn write_manifest(dir: &Path, rel: &str, sha: &str, size: u64) {
        use plinth_core::manifest::{ManifestFile, Role, Variant, VariantTag};
        let v = Variant {
            schema: plinth_core::manifest::MANIFEST_SCHEMA,
            id: "m".into(),
            family: "m".into(),
            variant: VariantTag::Custom,
            name: "m".into(),
            engines: vec![],
            files: vec![ManifestFile { path: rel.into(), role: Role::Weights, size, sha256: sha.into(), shared: false }],
        };
        v.save(&dir.join(plinth_runtime::library::MANIFEST_FILE)).unwrap();
    }

    #[test]
    fn a_manifest_next_to_a_file_is_never_taken_for_its_digest() {
        let t = tempfile::tempdir().unwrap();
        let lib = lib_in(&t);
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let sha = hex::encode(Sha256::digest(b"abc"));
        write_manifest(t.path(), "m.gguf", &sha, 3);
        // it lists this file with this size and the file is not newer than it: still only a candidate, the file is hashed
        assert_eq!(known(&lib, &f), None);
        assert_eq!(unhashed(&lib, [&f]).len(), 1);
        assert_eq!(ensure(&lib, "weights", &f, &NoProgress).unwrap(), sha);
        assert_eq!(origin(&lib, &f), Some(Origin::Local));
    }

    #[test]
    fn a_copy_with_an_older_time_and_an_old_manifest_digest_is_not_trusted() {
        let t = tempfile::tempdir().unwrap();
        let lib = lib_in(&t);
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let old_sha = hex::encode(Sha256::digest(b"abc"));
        write_manifest(t.path(), "m.gguf", &old_sha, 3);
        // another file of the same size takes its place, with a time older than the manifest (a restored backup, a copy that
        // keeps the time)
        std::fs::write(&f, b"xyz").unwrap();
        File::options().write(true).open(&f).unwrap().set_modified(std::time::SystemTime::now() - Duration::from_secs(86_400)).unwrap();
        assert_eq!(known(&lib, &f), None);
        let sha = ensure(&lib, "weights", &f, &NoProgress).unwrap();
        assert_eq!(sha, hex::encode(Sha256::digest(b"xyz")));
        assert_ne!(sha, old_sha);
    }

    #[test]
    fn what_the_importer_hashed_is_the_digest_of_that_version_of_the_file_only() {
        let t = tempfile::tempdir().unwrap();
        let rt = plinth_runtime::Library::open(t.path().join("lib")).unwrap();
        let lib = Library::new(t.path().join("lib"));
        let src = t.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        let f = src.join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let rep = rt.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        let sha = hex::encode(Sha256::digest(b"abc"));
        assert_eq!(rep.files[0].sha256, sha);
        // the file imported, and the link the library holds, answer with the digest without a read
        let src_file = rep.source.join("m.gguf");
        assert_eq!(known(&lib, &src_file), Some(sha.clone()));
        assert_eq!(origin(&lib, &src_file), Some(Origin::Import));
        // the same bytes at another path were not hashed by anyone
        let copy = t.path().join("copy.gguf");
        std::fs::copy(&f, &copy).unwrap();
        assert_eq!(known(&lib, &copy), None);
        // the file edited in place and given back its old time is a version nobody hashed only if its time differs; with a new
        // time the record does not apply
        std::fs::write(&f, b"abd").unwrap();
        File::options().write(true).open(&f).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(5)).unwrap();
        assert_eq!(known(&lib, &src_file), None);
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
