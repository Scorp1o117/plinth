//! `.part.json`: what a partial download needs to resume.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, IoContext, Result};

pub const STATE_SCHEMA: u32 = 1;
/// Upper bound for the number of chunks of one file (keeps the state file small).
pub const MAX_CHUNKS: u64 = 4096;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PartState {
    pub schema: u32,
    pub repo: String,
    pub revision: String,
    pub file: String,
    pub size: u64,
    pub chunk_size: u64,
    /// SHA-256 the finished file must have, when the hub told us.
    pub expected_sha256: Option<String>,
    /// Bytes written so far per chunk. A chunk is complete when its value equals its length.
    /// Values only count bytes that were written to the `.part` file.
    pub chunks: Vec<u64>,
    /// Endpoint that served the last bytes.
    pub endpoint: Option<String>,
    pub updated_unix: u64,
}

/// Chunk size for a file: the configured size, raised so the file has at most [`MAX_CHUNKS`] chunks.
pub fn plan_chunk_size(size: u64, base: u64) -> u64 {
    let base = base.max(1);
    base.max(size.div_ceil(MAX_CHUNKS))
}

impl PartState {
    pub fn new(repo: &str, revision: &str, file: &str, size: u64, chunk_size: u64, expected_sha256: Option<String>) -> PartState {
        let n = size.div_ceil(chunk_size) as usize;
        PartState {
            schema: STATE_SCHEMA,
            repo: repo.into(),
            revision: revision.into(),
            file: file.into(),
            size,
            chunk_size,
            expected_sha256,
            chunks: vec![0; n],
            endpoint: None,
            updated_unix: now_unix(),
        }
    }

    pub fn chunk_start(&self, i: usize) -> u64 {
        i as u64 * self.chunk_size
    }

    pub fn chunk_len(&self, i: usize) -> u64 {
        (self.size - self.chunk_start(i)).min(self.chunk_size)
    }

    pub fn done_total(&self) -> u64 {
        self.chunks.iter().sum()
    }

    /// Internally consistent (guards against a hand-edited or truncated file).
    pub fn is_consistent(&self) -> bool {
        self.schema == STATE_SCHEMA
            && self.chunk_size > 0
            && self.chunks.len() as u64 == self.size.div_ceil(self.chunk_size)
            && (0..self.chunks.len()).all(|i| self.chunks[i] <= self.chunk_len(i))
    }

    /// Whether this state belongs to the request (same file, same size, same hash).
    pub fn belongs_to(&self, repo: &str, revision: &str, file: &str, size: Option<u64>, sha: Option<&str>) -> bool {
        self.repo == repo
            && self.revision == revision
            && self.file == file
            && size.is_none_or(|s| s == self.size)
            && match (sha, self.expected_sha256.as_deref()) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }

    pub fn load(path: &Path) -> Option<PartState> {
        let bytes = std::fs::read(path).ok()?;
        let s: PartState = serde_json::from_slice(&bytes).ok()?;
        s.is_consistent().then_some(s)
    }

    /// Atomic write (temp + rename), so a crash never leaves half a state file.
    pub fn save(&mut self, path: &Path) -> Result<()> {
        self.updated_unix = now_unix();
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec(self).map_err(|source| Error::Json { path: path.into(), source })?;
        std::fs::write(&tmp, data).at(&tmp)?;
        std::fs::rename(&tmp, path).at(path)
    }
}

pub fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Stable identifier of one download: 16 hex characters of SHA-256 over repo, revision and file.
pub fn key(repo: &str, revision: &str, file: &str) -> String {
    let h = Sha256::digest(format!("{repo}\n{revision}\n{file}").as_bytes());
    hex::encode(&h[..8])
}

/// `<downloads>/<key>-<file name>.part` and its `.part.json`.
pub fn part_paths(downloads: &Path, repo: &str, revision: &str, file: &str) -> (PathBuf, PathBuf) {
    let base: String = file
        .rsplit('/')
        .next()
        .unwrap_or("file")
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .take(80)
        .collect();
    let stem = format!("{}-{base}", key(repo, revision, file));
    (downloads.join(format!("{stem}.part")), downloads.join(format!("{stem}.part.json")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_geometry() {
        let s = PartState::new("o/r", "main", "f", 25, 10, None);
        assert_eq!(s.chunks.len(), 3);
        assert_eq!((s.chunk_start(2), s.chunk_len(2)), (20, 5));
        assert_eq!(PartState::new("o/r", "main", "f", 0, 10, None).chunks.len(), 0);
        assert_eq!(plan_chunk_size(1 << 40, 16 << 20), (1u64 << 40) / 4096);
        assert_eq!(plan_chunk_size(1 << 20, 16 << 20), 16 << 20);
    }

    #[test]
    fn save_load_and_consistency() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("a.part.json");
        let mut s = PartState::new("o/r", "main", "sub/f.bin", 25, 10, Some("a".repeat(64)));
        s.chunks[0] = 10;
        s.chunks[2] = 3;
        s.save(&p).unwrap();
        let back = PartState::load(&p).unwrap();
        assert_eq!(back.chunks, vec![10, 0, 3]);
        assert_eq!(back.done_total(), 13);
        assert!(back.belongs_to("o/r", "main", "sub/f.bin", Some(25), Some(&"a".repeat(64))));
        assert!(!back.belongs_to("o/r", "main", "sub/f.bin", Some(26), None));
        assert!(!back.belongs_to("o/r", "main", "sub/f.bin", None, Some(&"b".repeat(64))));
        let mut bad = back.clone();
        bad.chunks[2] = 99;
        assert!(!bad.is_consistent());
        std::fs::write(&p, b"{not json").unwrap();
        assert!(PartState::load(&p).is_none());
    }

    #[test]
    fn part_names_are_safe_and_stable() {
        let (a, b) = part_paths(Path::new("D"), "o/r", "main", "sub/we ird:name?.gguf");
        assert!(a.to_string_lossy().ends_with("we_ird_name_.gguf.part"));
        assert!(b.to_string_lossy().ends_with(".part.json"));
        assert_eq!(a, part_paths(Path::new("D"), "o/r", "main", "sub/we ird:name?.gguf").0);
        assert_ne!(a, part_paths(Path::new("D"), "o/r", "dev", "sub/we ird:name?.gguf").0);
    }
}
