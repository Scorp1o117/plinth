//! The registry-neutral surface the probe uses.
//!
//! Hugging Face and ModelScope answer with different envelopes, different branch names and
//! different notions of a digest, but the probe only needs five things from either: the file list
//! with sizes and SHA-256, the repository's metadata and resolved commit, a small file, a byte
//! range, and quantised variants. [`RepoApi`] is that surface; [`HfClient`](crate::client::HfClient)
//! and [`MsClient`](crate::modelscope::MsClient) implement it. The probe therefore makes the same
//! judgement (variants, quantisation, shards, mmproj/MTP/PLE companions, memory plan) for either
//! registry, and [`ProbeReport::source`](crate::probe::ProbeReport::source) says which one answered.

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{RangeRead, Usage};
use crate::discovery::{ModelHit, QuantizedVariants};
use crate::error::{HubError, Result};
use crate::repo::RepoFile;
use crate::source::RepoSource;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// What a registry says about one repository. The two registries publish different fields; this is
/// the common subset the card and the probe read.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RepoMeta {
    /// The commit the revision resolved to, when the registry names one.
    pub resolved_sha: Option<String>,
    pub info: RepoInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RepoInfo {
    pub downloads: Option<u64>,
    pub likes: Option<u64>,
    pub pipeline_tag: Option<String>,
    pub library_name: Option<String>,
    /// `false`, or the gating mode (`auto` / `manual`).
    pub gated: Option<String>,
    pub private: Option<bool>,
    pub last_modified: Option<String>,
    pub base_models: Vec<String>,
    pub tags: Vec<String>,
}

/// Parse the Hugging Face `GET /api/models/{repo}` answer.
pub fn repo_info_from_hf(v: &Value) -> RepoMeta {
    let tags: Vec<String> = v.get("tags").and_then(Value::as_array).map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect()).unwrap_or_default();
    let base_models = tags.iter().filter_map(|t| t.strip_prefix("base_model:").map(|r| r.rsplit(':').next().unwrap_or(r).to_string())).collect();
    let gated = match v.get("gated") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Bool(false)) | None => None,
        Some(other) => Some(other.to_string()),
    };
    RepoMeta {
        resolved_sha: v.get("sha").and_then(Value::as_str).map(str::to_string),
        info: RepoInfo {
            downloads: v.get("downloads").and_then(Value::as_u64),
            likes: v.get("likes").and_then(Value::as_u64),
            pipeline_tag: v.get("pipeline_tag").and_then(Value::as_str).map(str::to_string),
            library_name: v.get("library_name").and_then(Value::as_str).map(str::to_string),
            gated,
            private: v.get("private").and_then(Value::as_bool),
            last_modified: v.get("lastModified").and_then(Value::as_str).map(str::to_string),
            base_models,
            tags: tags.into_iter().filter(|t| !t.starts_with("base_model:") && !t.starts_with("region:")).take(24).collect(),
        },
    }
}

/// The registry-neutral repository surface. Every method is a boxed future so the trait is
/// object-safe (`Arc<dyn RepoApi>`), which is what the probe's parallel header reads need.
pub trait RepoApi: Send + Sync + Debug {
    /// Which registry this client talks to.
    fn source(&self) -> RepoSource;
    /// Bytes and requests this client has spent so far.
    fn usage(&self) -> Usage;
    /// All files at `rev`, with sizes and a SHA-256 where the registry publishes one, and the base
    /// URL that answered.
    fn list_files<'a>(&'a self, repo: &'a str, rev: &'a str) -> BoxFuture<'a, Result<(Vec<RepoFile>, String)>>;
    /// Repository metadata and the commit `rev` resolved to.
    fn model_info<'a>(&'a self, repo: &'a str, rev: &'a str) -> BoxFuture<'a, Result<RepoMeta>>;
    /// A whole small file (a config), at most `max` bytes.
    fn get_file<'a>(&'a self, repo: &'a str, rev: &'a str, path: &'a str, max: u64) -> BoxFuture<'a, Result<Vec<u8>>>;
    /// `len` bytes starting at `start`, with the total file size when the registry says it.
    fn read_range<'a>(&'a self, repo: &'a str, rev: &'a str, path: &'a str, start: u64, len: u64) -> BoxFuture<'a, Result<RangeRead>>;
    /// GGUF repositories that quantise `repo`. Empty when the registry has no such relation.
    fn quantized_variants<'a>(&'a self, repo: &'a str, limit: usize) -> BoxFuture<'a, Result<QuantizedVariants>>;
    /// Search GGUF repositories by free text, most downloaded first.
    fn search<'a>(&'a self, query: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<ModelHit>>>;
    /// Resolve a branch or tag to a commit. `None` when the registry does not name commits.
    fn resolve_revision<'a>(&'a self, repo: &'a str, rev: &'a str) -> BoxFuture<'a, Result<Option<String>>> {
        let _ = (repo, rev);
        Box::pin(async { Ok(None) })
    }
}

/// Turn a repository's file list into the identity map the plan uses: path -> (size, sha256).
pub fn identities(files: &[RepoFile]) -> std::collections::BTreeMap<&str, (u64, Option<&str>)> {
    files.iter().map(|f| (f.path.as_str(), (f.size, f.sha256.as_deref()))).collect()
}

/// Fail the same way for a registry that does not implement an optional relation.
pub fn not_supported(source: RepoSource, what: &str) -> HubError {
    HubError::Input(format!("{} does not support {what}", source.label()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::RepoSource;

    #[test]
    fn the_hugging_face_model_info_keeps_its_meaning() {
        let v: Value = serde_json::from_str(
            r#"{"sha":"0123456789abcdef0123456789abcdef01234567","downloads":7,"likes":2,
                "pipeline_tag":"image-text-to-text","library_name":"gguf","gated":"manual","private":false,
                "lastModified":"2026-01-01T00:00:00Z",
                "tags":["gguf","base_model:quantized:Qwen/Qwen4-35B-A3B","region:us"]}"#,
        )
        .unwrap();
        let m = repo_info_from_hf(&v);
        assert_eq!(m.info.downloads, Some(7));
        assert_eq!(m.info.library_name.as_deref(), Some("gguf"));
        assert_eq!(m.info.gated.as_deref(), Some("manual"));
        assert_eq!(m.info.base_models, vec!["Qwen/Qwen4-35B-A3B"]);
        assert_eq!(m.info.tags, vec!["gguf"], "base_model and region tags are split out");
        assert_eq!(m.resolved_sha.as_deref(), Some("0123456789abcdef0123456789abcdef01234567"));
    }

    #[test]
    fn identity_lookup_is_by_path() {
        let files = vec![RepoFile { path: "a.gguf".into(), size: 2, sha256: Some("ab".into()) }, RepoFile { path: "b.json".into(), size: 1, sha256: None }];
        let m = identities(&files);
        assert_eq!(m["a.gguf"], (2, Some("ab")));
        assert_eq!(m["b.json"], (1, None));
    }

    #[test]
    fn missing_relations_are_named() {
        assert!(not_supported(RepoSource::ModelScope, "base-model search").to_string().contains("ModelScope"));
    }
}
