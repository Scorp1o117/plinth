//! Declarative model variants (`plinth.manifest.json`) and the fetch plan against a store.
//!
//! A [`Variant`] lists every file an engine needs for one model variant, each pinned by size
//! and SHA-256. Files shared between variants (the PLE shard, tokenizer, `mmproj`) simply carry
//! the same hash, so [`Variant::plan`] finds them in the store without any special casing.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};

use crate::cas::Cas;
use crate::error::{Error, IoContext, Result};
use crate::hash::is_valid_sha256;

pub const MANIFEST_SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VariantTag {
    Official,
    Abliterated,
    Custom,
}

/// What a file is for. The derive order is the canonical sort order of roles.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Weights,
    /// Per-layer embedding table (the large Strata/GGUF companion).
    Ple,
    Mmproj,
    Mtp,
    Loop,
    Tokenizer,
    Lora,
    Other,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Weights => "weights",
            Role::Ple => "ple",
            Role::Mmproj => "mmproj",
            Role::Mtp => "mtp",
            Role::Loop => "loop",
            Role::Tokenizer => "tokenizer",
            Role::Lora => "lora",
            Role::Other => "other",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Path relative to the engine's model directory, forward slashes.
    pub path: String,
    pub role: Role,
    pub size: u64,
    pub sha256: String,
    /// `true` for companions expected to be byte-identical across variants and engines.
    #[serde(default)]
    pub shared: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Variant {
    pub schema: u32,
    /// Unique id, also used as the reference key in the store index.
    pub id: String,
    /// Model family, for example `qwen4-35b-a3b`.
    pub family: String,
    pub variant: VariantTag,
    /// Quantization or packaging name, for example `UD-Q4_K_XL`.
    pub name: String,
    /// Engine ids that can run this variant.
    pub engines: Vec<String>,
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Plan {
    /// Files whose blob is already in the store.
    pub present: Vec<ManifestFile>,
    /// Files that must be fetched.
    pub to_fetch: Vec<ManifestFile>,
    /// Bytes to download. A hash that appears in several files counts once.
    pub bytes_to_fetch: u64,
    /// Bytes that do not need to be downloaded because the store already has them.
    pub bytes_saved: u64,
    /// Total size of the unique content of the variant.
    pub bytes_total: u64,
}

impl Variant {
    pub fn load(path: &Path) -> Result<Variant> {
        let bytes = std::fs::read(path).at(path)?;
        let v: Variant = serde_json::from_slice(&bytes).map_err(|source| Error::Json {
            path: path.into(),
            source,
        })?;
        v.validate()?;
        Ok(v)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let data = serde_json::to_vec_pretty(self).map_err(|source| Error::Json {
            path: path.into(),
            source,
        })?;
        std::fs::write(path, data).at(path)
    }

    pub fn validate(&self) -> Result<()> {
        let bad = |m: String| Err(Error::InvalidManifest(m));
        if self.schema != MANIFEST_SCHEMA {
            return bad(format!("schema {} is not supported (expected {MANIFEST_SCHEMA})", self.schema));
        }
        if self.id.trim().is_empty() || self.family.trim().is_empty() {
            return bad("id and family must not be empty".into());
        }
        if self.files.is_empty() {
            return bad("a variant needs at least one file".into());
        }
        let mut seen = BTreeSet::new();
        // path -> (size, hash) per hash, to catch one hash claiming two sizes.
        let mut sizes: BTreeMap<&str, u64> = BTreeMap::new();
        for f in &self.files {
            if !is_valid_sha256(&f.sha256) {
                return bad(format!("{}: sha256 {:?} is not 64 lowercase hex characters", f.path, f.sha256));
            }
            if !relative_and_safe(&f.path) {
                return bad(format!("{}: path must be relative, without '..' or drive prefix", f.path));
            }
            if !seen.insert(f.path.as_str()) {
                return bad(format!("{}: listed twice", f.path));
            }
            if let Some(prev) = sizes.insert(f.sha256.as_str(), f.size) {
                if prev != f.size {
                    return bad(format!("{}: sha256 {} is listed with sizes {prev} and {}", f.path, f.sha256, f.size));
                }
            }
        }
        Ok(())
    }

    /// Record this variant's references in the store so gc keeps its blobs.
    /// Every file must already be imported.
    pub fn register(&self, cas: &mut Cas) -> Result<()> {
        cas.add_refs(&self.id, self.files.iter().map(|f| f.sha256.as_str()))
    }

    /// Which files are already in `cas`, which must be fetched, and what that saves.
    /// Reads metadata only; blobs are not re-hashed (use [`Cas::verify_blob`] for that).
    pub fn plan(&self, cas: &Cas) -> Result<Plan> {
        self.validate()?;
        let mut plan = Plan::default();
        let mut counted: BTreeSet<&str> = BTreeSet::new();
        for f in &self.files {
            let present = match cas.stored_size(&f.sha256) {
                Some(size) if size == f.size => true,
                Some(size) => {
                    return Err(Error::SizeConflict {
                        path: f.path.clone(),
                        hash: f.sha256.clone(),
                        manifest_size: f.size,
                        store_size: size,
                    })
                }
                None => false,
            };
            let first = counted.insert(f.sha256.as_str());
            if present {
                plan.present.push(f.clone());
                if first {
                    plan.bytes_saved += f.size;
                }
            } else {
                plan.to_fetch.push(f.clone());
                if first {
                    plan.bytes_to_fetch += f.size;
                }
            }
            if first {
                plan.bytes_total += f.size;
            }
        }
        Ok(plan)
    }
}

fn relative_and_safe(p: &str) -> bool {
    if p.is_empty() || p.contains('\\') || p.contains(':') {
        return false;
    }
    Path::new(p).components().all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, role: Role, size: u64, h: char) -> ManifestFile {
        ManifestFile {
            path: path.into(),
            role,
            size,
            sha256: h.to_string().repeat(64),
            shared: false,
        }
    }

    fn variant(files: Vec<ManifestFile>) -> Variant {
        Variant {
            schema: 1,
            id: "t/v".into(),
            family: "t".into(),
            variant: VariantTag::Custom,
            name: "q".into(),
            engines: vec!["llama".into()],
            files,
        }
    }

    #[test]
    fn rejects_bad_manifests() {
        assert!(variant(vec![]).validate().is_err());
        assert!(variant(vec![file("../x", Role::Weights, 1, 'a')]).validate().is_err());
        assert!(variant(vec![file("C:/x", Role::Weights, 1, 'a')]).validate().is_err());
        assert!(variant(vec![file("/x", Role::Weights, 1, 'a')]).validate().is_err());
        assert!(variant(vec![file("a\\b", Role::Weights, 1, 'a')]).validate().is_err());
        let dup = variant(vec![file("a", Role::Weights, 1, 'a'), file("a", Role::Ple, 1, 'b')]);
        assert!(dup.validate().is_err());
        let sizes = variant(vec![file("a", Role::Weights, 1, 'a'), file("b", Role::Ple, 2, 'a')]);
        assert!(sizes.validate().is_err());
        let mut v = variant(vec![file("a", Role::Weights, 1, 'a')]);
        v.files[0].sha256 = "xyz".into();
        assert!(v.validate().is_err());
        assert!(variant(vec![file("sub/a", Role::Weights, 1, 'a')]).validate().is_ok());
    }

    #[test]
    fn json_shape_is_stable() {
        let v = variant(vec![file("a.gguf", Role::Weights, 3, 'a')]);
        let json = serde_json::to_string(&v).unwrap();
        assert!(json.contains("\"variant\":\"custom\""));
        assert!(json.contains("\"role\":\"weights\""));
        let back: Variant = serde_json::from_str(&json).unwrap();
        assert_eq!(back, v);
    }
}

