//! The blob index: `<root>/index.json`.
//!
//! One JSON document, rewritten atomically (write a sibling temp file, fsync, rename over the
//! old one). A crash leaves either the old or the new index, never a torn one. The blobs
//! themselves are the source of truth for existence; the index adds size and references.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};

pub const INDEX_VERSION: u32 = 1;

/// How a blob got into the store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Storage {
    /// A second name for the imported file: no extra disk space.
    Hardlink,
    /// An independent copy: costs disk space.
    Copy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobEntry {
    pub size: u64,
    pub storage: Storage,
    /// Seconds since the Unix epoch when the blob was first stored.
    pub added_unix: u64,
    /// Ids of the manifests that reference this blob. Empty means garbage-collectable.
    #[serde(default)]
    pub manifests: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    pub version: u32,
    pub blobs: BTreeMap<String, BlobEntry>,
}

impl Default for Index {
    fn default() -> Self {
        Index {
            version: INDEX_VERSION,
            blobs: BTreeMap::new(),
        }
    }
}

pub(crate) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Index {
    /// Load the index. A missing file is an empty index; an unreadable one is an error, so a
    /// damaged index is never silently replaced.
    pub fn load(path: &Path) -> Result<Index> {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Index::default()),
            Err(e) => return Err(Error::Io { path: path.into(), source: e }),
        };
        let index: Index = serde_json::from_slice(&bytes).map_err(|e| Error::BadIndex {
            path: path.into(),
            reason: e.to_string(),
        })?;
        if index.version != INDEX_VERSION {
            return Err(Error::BadIndex {
                path: path.into(),
                reason: format!(
                    "version {} is not supported (this build reads version {INDEX_VERSION})",
                    index.version
                ),
            });
        }
        Ok(index)
    }

    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(self).map_err(|source| Error::Json {
            path: path.into(),
            source,
        })?;
        {
            let mut f = fs::File::create(&tmp).at(&tmp)?;
            f.write_all(&data).at(&tmp)?;
            f.sync_all().at(&tmp)?;
        }
        fs::rename(&tmp, path).at(path)
    }
}
