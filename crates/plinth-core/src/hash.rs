//! SHA-256 helpers. Files are always hashed as a stream, never read whole.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::{Error, IoContext, Result};

/// Read buffer for hashing and copying. Large enough to keep an NVMe drive busy.
pub(crate) const BUF_SIZE: usize = 4 * 1024 * 1024;

/// `true` when `s` is 64 lowercase hex characters.
pub fn is_valid_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn check_sha256(s: &str) -> Result<()> {
    if is_valid_sha256(s) {
        Ok(())
    } else {
        Err(Error::InvalidHash(s.to_string()))
    }
}

/// SHA-256 of a byte slice, lowercase hex.
pub fn sha256_bytes(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Streaming SHA-256 of a file. Returns `(hex digest, byte length)`.
pub fn sha256_file(path: &Path) -> Result<(String, u64)> {
    test_hooks::note_file_hash(path);
    let mut file = File::open(path).at(path)?;
    sha256_reader(&mut file).at(path)
}

/// Test hooks for counting full-file SHA-256 reads (ordering, read-count and no-hash-after-stop
/// assertions). Counters are opt-in per path: a path must be registered with `reset_file_hashes`
/// before `sha256_file` counts it, so an ordinary hash (including temporary import staging files)
/// never grows the process-wide map. A normal build has an empty map and pays one uncontended
/// lock per full file hash.
pub mod test_hooks {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, OnceLock};

    fn reads() -> &'static Mutex<HashMap<PathBuf, usize>> {
        static READS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
        READS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(crate) fn note_file_hash(path: &Path) {
        let mut map = reads().lock().unwrap_or_else(|p| p.into_inner());
        if let Some(count) = map.get_mut(path) {
            *count += 1;
        }
    }

    /// How many times `sha256_file(path)` was called in this process for this exact path.
    pub fn file_hashes(path: &Path) -> usize {
        reads().lock().unwrap_or_else(|p| p.into_inner()).get(path).copied().unwrap_or(0)
    }

    /// Register and reset the full-file hash counter for this exact path. Only registered paths
    /// are counted; hashing any other path leaves the map untouched.
    pub fn reset_file_hashes(path: &Path) {
        reads().lock().unwrap_or_else(|p| p.into_inner()).insert(path.to_path_buf(), 0);
    }

    #[test]
    fn hashing_an_untracked_file_does_not_retain_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("import-staging.gguf");
        std::fs::write(&p, b"abc").unwrap();
        let _ = super::sha256_file(&p).unwrap();
        assert!(!reads().lock().unwrap().contains_key(&p), "hashing an untracked temporary path must not keep it in memory");
        assert_eq!(file_hashes(&p), 0, "an untracked path is not counted");
        reset_file_hashes(&p);
        let _ = super::sha256_file(&p).unwrap();
        assert_eq!(file_hashes(&p), 1, "an explicitly tracked path is counted");
    }
}

pub(crate) fn sha256_reader<R: Read>(reader: &mut R) -> std::io::Result<(String, u64)> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; BUF_SIZE];
    let mut total = 0u64;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_vectors() {
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn hash_validation() {
        assert!(is_valid_sha256(&"a".repeat(64)));
        assert!(!is_valid_sha256(&"A".repeat(64)));
        assert!(!is_valid_sha256(&"a".repeat(63)));
        assert!(!is_valid_sha256("../../etc/passwd"));
    }

    #[test]
    fn file_hash_matches_bytes_hash() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        // Larger than one buffer would be slow; one odd size is enough to cover the loop tail.
        let data = vec![7u8; 10_000];
        std::fs::write(&p, &data).unwrap();
        let (h, n) = sha256_file(&p).unwrap();
        assert_eq!(h, sha256_bytes(&data));
        assert_eq!(n, 10_000);
    }
}
