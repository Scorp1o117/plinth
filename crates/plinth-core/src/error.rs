use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid sha256 {0:?}: expected 64 lowercase hex characters")]
    InvalidHash(String),

    #[error("{path} is not a regular file")]
    NotAFile { path: PathBuf },

    #[error("{path} changed while it was being imported (size or modification time differs)")]
    SourceChanged { path: PathBuf },

    #[error("sha256 mismatch for {path}: expected {expected}, got {actual}")]
    HashMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },

    #[error("blob {hash} is not in the store")]
    BlobMissing { hash: String },

    #[error(
        "blob {hash} is corrupt: {problem}"
    )]
    CorruptBlob { hash: String, problem: String },

    /// The hardlink failed and copying was not allowed. `reason` already says "different volume"
    /// when that is the cause.
    #[error(
        "cannot hardlink {src} into {dst}: {reason}; copying is disabled \
         (a copy would use {size} extra bytes)"
    )]
    LinkFailed {
        src: PathBuf,
        dst: PathBuf,
        reason: String,
        cross_volume: bool,
        size: u64,
    },

    #[error(
        "not enough free space to copy {needed} bytes into {dir}: {available} available, \
         {reserve} must stay free"
    )]
    InsufficientSpace {
        dir: PathBuf,
        needed: u64,
        available: u64,
        reserve: u64,
    },

    #[error("{path} already exists and is not the requested blob")]
    DestinationExists { path: PathBuf },

    #[error("refusing to touch {path}: outside the store root {root}")]
    OutsideRoot { path: PathBuf, root: PathBuf },

    #[error("store index {path} is unreadable: {reason}")]
    BadIndex { path: PathBuf, reason: String },

    #[error("invalid manifest: {0}")]
    InvalidManifest(String),

    #[error(
        "manifest says {path} is {manifest_size} bytes but the store holds blob {hash} with \
         {store_size} bytes"
    )]
    SizeConflict {
        path: String,
        hash: String,
        manifest_size: u64,
        store_size: u64,
    },

    #[error("invalid fingerprint inputs: {0}")]
    InvalidInputs(String),

    #[error("json error in {path}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

pub(crate) trait IoContext<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T>;
}

impl<T> IoContext<T> for std::io::Result<T> {
    fn at(self, path: impl Into<PathBuf>) -> Result<T> {
        self.map_err(|source| Error::Io {
            path: path.into(),
            source,
        })
    }
}

impl crate::msg::HasCode for Error {
    fn coded(&self) -> crate::msg::Coded {
        use crate::msg::{Code as C, Coded};
        match self {
            Error::Io { path, source } => crate::msg::io_coded(path, source),
            Error::InvalidHash(v) => Coded::new(C::InvalidHash).with("value", v.clone()),
            Error::NotAFile { path } => Coded::new(C::NotAFile).path("path", path),
            Error::SourceChanged { path } => Coded::new(C::SourceChanged).path("path", path),
            Error::HashMismatch { path, expected, actual } => {
                Coded::new(C::CoreHashMismatch).path("path", path).with("expected", expected.clone()).with("actual", actual.clone())
            }
            Error::BlobMissing { hash } => Coded::new(C::BlobMissing).with("hash", hash.clone()),
            Error::CorruptBlob { hash, problem } => Coded::new(C::CorruptBlob).with("hash", hash.clone()).with("problem", problem.clone()),
            Error::LinkFailed { src, dst, reason, cross_volume, size } => Coded::new(C::LinkFailed)
                .path("src", src)
                .path("dst", dst)
                .with("reason", reason.clone())
                .with("size", *size)
                .with("cross_volume", *cross_volume),
            Error::InsufficientSpace { dir, needed, available, reserve } => {
                Coded::new(C::CopyNoSpace).path("dir", dir).with("needed", *needed).with("available", *available).with("reserve", *reserve)
            }
            Error::DestinationExists { path } => Coded::new(C::DestinationExists).path("path", path),
            Error::OutsideRoot { path, root } => Coded::new(C::OutsideRoot).path("path", path).path("root", root),
            Error::BadIndex { path, reason } => Coded::new(C::BadIndex).path("path", path).with("reason", reason.clone()),
            Error::InvalidManifest(m) => Coded::new(C::InvalidManifest).with("detail", m.clone()),
            Error::SizeConflict { path, hash, manifest_size, store_size } => Coded::new(C::SizeConflict)
                .with("path", path.clone())
                .with("hash", hash.clone())
                .with("manifest_size", *manifest_size)
                .with("store_size", *store_size),
            Error::InvalidInputs(m) => Coded::new(C::InvalidInputs).with("detail", m.clone()),
            Error::Json { path, source } => Coded::new(C::JsonUnreadable).path("path", path).with("detail", source.to_string()),
        }
    }
}

#[cfg(test)]
mod code_tests {
    use super::*;
    use crate::msg::HasCode;
    use std::path::PathBuf;

    #[test]
    fn every_variant_gives_a_complete_message() {
        let p = PathBuf::from("C:\\a");
        let io = || std::io::Error::other("x");
        let js = serde_json::from_str::<u8>("x").unwrap_err();
        let all = vec![
            Error::Io { path: p.clone(), source: io() },
            Error::InvalidHash("z".into()),
            Error::NotAFile { path: p.clone() },
            Error::SourceChanged { path: p.clone() },
            Error::HashMismatch { path: p.clone(), expected: "a".into(), actual: "b".into() },
            Error::BlobMissing { hash: "h".into() },
            Error::CorruptBlob { hash: "h".into(), problem: "p".into() },
            Error::LinkFailed { src: p.clone(), dst: p.clone(), reason: "r".into(), cross_volume: true, size: 1 },
            Error::InsufficientSpace { dir: p.clone(), needed: 1, available: 0, reserve: 2 },
            Error::DestinationExists { path: p.clone() },
            Error::OutsideRoot { path: p.clone(), root: p.clone() },
            Error::BadIndex { path: p.clone(), reason: "r".into() },
            Error::InvalidManifest("m".into()),
            Error::SizeConflict { path: "a".into(), hash: "h".into(), manifest_size: 1, store_size: 2 },
            Error::InvalidInputs("i".into()),
            Error::Json { path: p, source: js },
        ];
        let mut codes = std::collections::HashSet::new();
        for e in &all {
            let c = e.coded();
            assert!(c.missing().is_empty(), "{e}: missing {:?}", c.missing());
            assert_eq!(c.params.len(), c.code.params().len(), "{e}");
            codes.insert(c.code);
        }
        assert_eq!(codes.len(), all.len(), "each variant has its own code");
    }
}
