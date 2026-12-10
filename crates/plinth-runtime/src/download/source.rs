//! Where a model file can come from: a [`DownloadSource`] (issue #80, second stage).
//!
//! Hugging Face stays the default and the authority a plan is made from: its file listing gives a file's
//! size and LFS SHA-256, and its `resolve` address is what the downloader has always fetched. ModelScope
//! (modelscope.cn) is an alternative source for the *same* repository ids — the mirrors that carry a GGUF
//! model usually publish it under the same `owner/name` and the same bytes — tried before or after the
//! Hugging Face endpoints in the order the person picked ([`SourceOrder`]). It never becomes the authority:
//! a mismatch against the fingerprint the plan (from Hugging Face) declared is still a mismatch, whoever
//! served the bytes.
//!
//! What ModelScope's real API turned out to be (probed against modelscope.cn, no token):
//!
//! * File listing: `GET {base}/api/v1/models/{owner}/{name}/repo/files?Revision={rev}&Recursive=true`
//!   answers `{"Code":200,"Success":true,"Data":{"Files":[...]}}` where each `blob` entry carries
//!   `Path`, `Size` and `Sha256` — the content SHA-256, for LFS and plain files alike (unlike Hugging
//!   Face, where only LFS files have one). A missing repo is HTTP 404 with `"Success":false`.
//! * Revision: ModelScope's default branch is `master`. Asking the files API for `main` is a 404
//!   ("resolve revision"), while the `resolve` download address answers for both names. So a request
//!   whose revision is `main` (or empty) is listed at `master`, and `master` downloads keep the name
//!   `master` so the mirror serves the exact branch asked for.
//! * Download: `GET {base}/models/{owner}/{name}/resolve/{revision}/{file}` — the same shape as
//!   Hugging Face's. An LFS file answers 302 to a signed CDN address (`cdn-lfs-*.modelscope.cn`,
//!   `auth_key` in the query, short-lived), and the CDN honours `Range` (206 with `Content-Range`), so
//!   the chunked resumable transfer works unchanged. The resolve answer itself carries
//!   `X-Linked-Etag: <sha256>` (and no content length), which is the fallback digest source when the
//!   listing could not be read.
//! * Token: public files need none. A token, when the person saved one, is sent as
//!   `Authorization: Bearer <token>` to the ModelScope origin only (like the Hugging Face token, never
//!   to a redirect target or the CDN), for the listing and the resolve request.
//!
//! This module is the one place that knows those shapes. [`Source`]'s `lookup` lists one file (size and
//! digest) and `url_for` builds its download address; `remote.rs` keeps the Hugging Face `paths-info`
//! lookup, and the downloader walks an ordered list of (source, base) pairs — see
//! [`DownloaderConfig::source_plan`](../struct.DownloaderConfig.html#method.source_plan). Registry ids are
//! Hugging Face ids: ModelScope carries most GGUF repos under the same id, but not all of them, and never
//! native packs or engine builds — those stay Hugging Face (and GitHub) downloads.

use std::time::Duration;

use reqwest::Url;
use serde::{Deserialize, Serialize};

use crate::download::remote::{build_client, no_redirect_client, redact_url_shape, url_with, Authorizer, HttpConfig, RemoteFile};
use crate::error::{Error, Result};

/// The official ModelScope origin: the only one that may receive a ModelScope token, and the base a
/// `modelscope` source uses unless the person configured another.
pub const MODELSCOPE_ORIGIN: &str = "https://modelscope.cn";
/// Where ModelScope sources point by default (`models`/`modelscope` endpoint list in settings).
pub const DEFAULT_MODELSCOPE_ENDPOINTS: [&str; 1] = [MODELSCOPE_ORIGIN];

/// Which registry a download may come from. Hugging Face is the default; ModelScope is the alternative
/// of issue #80. Serialised in `settings.json` as `huggingface` / `modelscope`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum SourceKind {
    #[default]
    HuggingFace,
    ModelScope,
}

impl SourceKind {
    /// The settings word (`huggingface`, `modelscope`).
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceKind::HuggingFace => "huggingface",
            SourceKind::ModelScope => "modelscope",
        }
    }

    /// The name shown to the person for a source (logs, failed-endpoint notes).
    pub fn label(&self) -> &'static str {
        match self {
            SourceKind::HuggingFace => "Hugging Face",
            SourceKind::ModelScope => "ModelScope",
        }
    }
}

/// The order downloads try their sources, as chosen in settings. `HuggingFaceOnly` is the default and
/// the historical behaviour (the configured Hugging Face endpoints only, untouched). `HuggingFaceFirst`
/// tries every Hugging Face endpoint, then every ModelScope base; `ModelScopeFirst` is the reverse;
/// `ModelScopeOnly` never falls back. The fallback order is explicit in the UI — nothing switches source
/// silently when the setting says Hugging Face only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SourceOrder {
    /// `huggingface_only` — the default and the historical behaviour.
    #[default]
    #[serde(rename = "huggingface_only")]
    HuggingFaceOnly,
    #[serde(rename = "huggingface_first")]
    HuggingFaceFirst,
    #[serde(rename = "modelscope_first")]
    ModelScopeFirst,
    #[serde(rename = "modelscope_only")]
    ModelScopeOnly,
}

impl SourceOrder {
    /// The settings word (`huggingface_only`, `huggingface_first`, `modelscope_first`, `modelscope_only`).
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceOrder::HuggingFaceOnly => "huggingface_only",
            SourceOrder::HuggingFaceFirst => "huggingface_first",
            SourceOrder::ModelScopeFirst => "modelscope_first",
            SourceOrder::ModelScopeOnly => "modelscope_only",
        }
    }

    /// The word back into a value; `huggingface_only` for anything unrecognised (the safe default).
    pub fn parse(s: &str) -> SourceOrder {
        match s.trim() {
            "huggingface_first" => SourceOrder::HuggingFaceFirst,
            "modelscope_first" => SourceOrder::ModelScopeFirst,
            "modelscope_only" => SourceOrder::ModelScopeOnly,
            _ => SourceOrder::HuggingFaceOnly,
        }
    }

    /// The kinds, in the order a download tries them.
    pub fn kinds(&self) -> &'static [SourceKind] {
        match self {
            SourceOrder::HuggingFaceOnly => &[SourceKind::HuggingFace],
            SourceOrder::HuggingFaceFirst => &[SourceKind::HuggingFace, SourceKind::ModelScope],
            SourceOrder::ModelScopeFirst => &[SourceKind::ModelScope, SourceKind::HuggingFace],
            SourceOrder::ModelScopeOnly => &[SourceKind::ModelScope],
        }
    }

    /// Whether Hugging Face may be tried at all (false only for `ModelScopeOnly`, and only when a
    /// ModelScope base is configured).
    pub fn allows_huggingface(&self) -> bool {
        !matches!(self, SourceOrder::ModelScopeOnly)
    }

    /// Whether this order needs at least one ModelScope base to mean what it says.
    pub fn needs_modelscope(&self) -> bool {
        self.kinds().contains(&SourceKind::ModelScope)
    }
}

/// One (source, base) a download tries, in order. `endpoint` is the full origin string as it appears in
/// progress and failure notes (`https://modelscope.cn`, or a loopback fake server in tests) — the
/// downloader's `endpoint` field has always meant exactly this for Hugging Face, so existing screens and
/// logs keep reading the same way, with the source named alongside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceEndpoint {
    pub kind: SourceKind,
    pub endpoint: String,
}

impl SourceEndpoint {
    /// `modelscope (https://modelscope.cn)` — both words, so a failure note names the source.
    pub fn named(&self) -> String {
        format!("{} ({})", self.kind.label(), self.endpoint)
    }

    /// How this source appears in a failed-endpoint note. Hugging Face keeps its bare base — the
    /// historical `endpoint: reason` shape every log and screen already reads — while ModelScope is
    /// named, since its base alone does not say which registry refused.
    pub fn failure_name(&self) -> String {
        match self.kind {
            SourceKind::HuggingFace => self.endpoint.clone(),
            SourceKind::ModelScope => self.named(),
        }
    }
}

/// Carries the token of one source to its own origin only. Two authorizers, one per registry, so the
/// Hugging Face token can never reach ModelScope (or its CDN) and the ModelScope token can never reach
/// Hugging Face. Same rule as the hub client: `TokenOrigins` on the parsed URL, redirects re-decided.
#[derive(Clone)]
pub struct SourceAuthorizer {
    hf: Authorizer,
    ms: Authorizer,
}

impl SourceAuthorizer {
    pub fn new(cfg: &HttpConfig) -> Result<SourceAuthorizer> {
        Ok(SourceAuthorizer { hf: Authorizer::new(cfg)?, ms: Authorizer::new_ms(cfg)? })
    }

    pub fn for_kind(&self, kind: SourceKind) -> &Authorizer {
        match kind {
            SourceKind::HuggingFace => &self.hf,
            SourceKind::ModelScope => &self.ms,
        }
    }
}

impl std::fmt::Debug for SourceAuthorizer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SourceAuthorizer").field("hf", &self.hf).field("modelscope", &self.ms).finish()
    }
}

/// The revision name a ModelScope listing is asked for: ModelScope's default branch is `master`, and its
/// files API cannot resolve `main` (a 404). Everything else — a commit, a tag, `master` itself — is
/// asked for as written.
pub fn modelscope_list_revision(revision: &str) -> &str {
    match revision.trim() {
        "" | "main" => "master",
        other => other,
    }
}

/// `{endpoint}/models/{repo}/resolve/{revision}/{file}` on a ModelScope base. `main` stays `main` in the
/// download address (ModelScope answers for both names there — verified), so a copied link works in a
/// browser exactly as written; the listing is where the `master` mapping matters.
pub fn modelscope_resolve_url(endpoint: &str, repo: &str, revision: &str, file: &str) -> Result<Url> {
    let mut url = url_with(endpoint, &["models", repo, "resolve"], "")?;
    let rev = if revision.trim().is_empty() { "master" } else { revision };
    url.path_segments_mut().expect("checked above").push(rev).extend(file.split('/').filter(|p| !p.is_empty()));
    Ok(url)
}

/// The download address of `file` on one source base.
pub fn source_resolve_url(kind: SourceKind, endpoint: &str, repo: &str, revision: &str, file: &str) -> Result<Url> {
    match kind {
        SourceKind::HuggingFace => crate::download::remote::resolve_url(endpoint, repo, revision, file),
        SourceKind::ModelScope => modelscope_resolve_url(endpoint, repo, revision, file),
    }
}

// ------------------------------------------------------------------------------------------
// Listing

#[derive(Deserialize)]
struct MsEnvelope {
    #[serde(default, rename = "Code")]
    code: i64,
    #[serde(default, rename = "Success")]
    success: bool,
    #[serde(default, rename = "Message")]
    message: String,
    #[serde(default, rename = "Data")]
    data: Option<MsData>,
}

#[derive(Deserialize)]
struct MsData {
    #[serde(default, rename = "Files")]
    files: Vec<MsFile>,
}

#[derive(Deserialize)]
struct MsFile {
    #[serde(default, rename = "Path")]
    path: String,
    #[serde(default, rename = "Type")]
    kind: String,
    #[serde(default, rename = "Size")]
    size: Option<u64>,
    #[serde(default, rename = "Sha256")]
    sha256: Option<String>,
}

/// One file of a ModelScope listing, as the API names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceFile {
    pub path: String,
    pub size: u64,
    pub sha256: Option<String>,
}

/// An `HttpConfig` whose ModelScope-token origins include `endpoint` itself. The downloader derives
/// this from its configured bases; a standalone listing/lookup caller (the CLI, a test) gets it here,
/// so a token set beside a custom base — a loopback fake server — is allowed there and nowhere else.
/// The official origin stays allowed too: the default base is allowed either way.
fn cfg_for_ms_endpoint(cfg: &HttpConfig, endpoint: &str) -> HttpConfig {
    let mut out = cfg.clone();
    let base = endpoint.trim_end_matches('/').to_string();
    if !out.modelscope_token_origins.iter().any(|o| o == &base) {
        out.modelscope_token_origins.push(base);
    }
    out
}

/// The files of one ModelScope repository at one revision: size and SHA-256 per file. This is the real
/// listing endpoint (`repo/files`); the digest it carries is the content SHA-256 for every blob.
pub async fn modelscope_list_files(
    cfg: &HttpConfig,
    endpoint: &str,
    repo: &str,
    revision: &str,
) -> std::result::Result<Vec<SourceFile>, String> {
    let cfg = &cfg_for_ms_endpoint(cfg, endpoint);
    let client = build_client(cfg).map_err(|e| e.to_string())?;
    let auth = Authorizer::new_ms(cfg).map_err(|e| e.to_string())?;
    let rev = modelscope_list_revision(revision);
    let mut url = url_with(endpoint, &["api", "v1", "models", repo, "repo", "files"], "").map_err(|e| e.to_string())?;
    url.query_pairs_mut().append_pair("Revision", rev).append_pair("Recursive", "true");
    let resp = auth
        .apply(client.get(url.clone()), &url)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let text = resp.text().await.map_err(|e| e.to_string())?;
    let env: MsEnvelope = serde_json::from_str(&text).map_err(|_| format!("HTTP {status} from {}", redact_url_shape(endpoint)))?;
    if status != 200 || !env.success || env.code != 200 {
        let detail = env.message.trim();
        let shown = if detail.is_empty() { String::new() } else { format!(": {detail}") };
        return Err(format!("HTTP {status} listing {repo} at {endpoint}{shown}"));
    }
    let data = env.data.ok_or_else(|| format!("listing {repo} at {endpoint} has no files"))?;
    Ok(data
        .files
        .into_iter()
        .filter(|f| f.kind.eq_ignore_ascii_case("blob") || f.kind.is_empty())
        .filter(|f| !f.path.is_empty())
        .map(|f| SourceFile {
            path: f.path,
            size: f.size.unwrap_or(0),
            sha256: f.sha256.map(|s| s.to_ascii_lowercase()).filter(|s| plinth_core::hash::is_valid_sha256(s)),
        })
        .collect())
}

/// Size and SHA-256 of one file on a ModelScope base: the listing first (it carries both), then the
/// resolve answer's `X-Linked-Etag` header — ModelScope sends the same header Hugging Face does, and
/// that is the documented fallback when a listing cannot be read. `endpoint` in the result is the base.
pub async fn modelscope_lookup_file(
    cfg: &HttpConfig,
    endpoint: &str,
    repo: &str,
    revision: &str,
    file: &str,
) -> std::result::Result<RemoteFile, String> {
    if let Ok(files) = modelscope_list_files(cfg, endpoint, repo, revision).await {
        if let Some(f) = files.iter().find(|f| f.path == file) {
            return Ok(RemoteFile { size: f.size, sha256: f.sha256.clone(), endpoint: endpoint.to_string() });
        }
        return Err(format!("{file} is not listed in {repo} at {endpoint}"));
    }
    // Fallback: HEAD on the resolve address, without following the redirect. The 302 itself carries
    // X-Linked-Etag (the SHA-256) but no length; a 200 answer (a small, non-LFS-linked file) carries
    // Content-Length. Either way nothing is downloaded.
    let cfg = &cfg_for_ms_endpoint(cfg, endpoint);
    let no_redirect = no_redirect_client(cfg).map_err(|e| e.to_string())?;
    let auth = Authorizer::new_ms(cfg).map_err(|e| e.to_string())?;
    let url = modelscope_resolve_url(endpoint, repo, revision, file).map_err(|e| e.to_string())?;
    let resp = auth.apply(no_redirect.head(url.clone()), &url).timeout(Duration::from_secs(15)).send().await.map_err(|e| e.to_string())?;
    let h = resp.headers().clone();
    let sha = h
        .get("x-linked-etag")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().trim_matches('"').to_ascii_lowercase())
        .filter(|s| plinth_core::hash::is_valid_sha256(s));
    // Only a direct 200 carries the file's own length. A redirect's Content-Length is the length
    // of the redirect body, and the 302 itself carries no length at all — trusting it would hand
    // back a size of a few hundred bytes for a multi-gigabyte file.
    let size = if resp.status().as_u16() == 200 {
        h.get(reqwest::header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|s| s.trim().parse::<u64>().ok())
    } else {
        None
    };
    // No trustworthy size in this answer (a redirect, or a 200 without a length): fail this source
    // rather than invent one. The digest the redirect carried is named, since it is real evidence;
    // the downloader does not need this fallback for size — its Range probe reads the total from
    // the CDN's Content-Range — and a caller that does can fall through to the next source.
    match (resp.status().as_u16(), size) {
        (_, Some(size)) if size > 0 => Ok(RemoteFile { size, sha256: sha, endpoint: endpoint.to_string() }),
        (200..=399, _) => Err(match &sha {
            Some(d) => format!("{file} at {endpoint} answered HTTP {} with sha256 {d} but no file size", resp.status().as_u16()),
            None => format!("HTTP {} for {file} at {endpoint}", resp.status().as_u16()),
        }),
        (code, _) => Err(format!("HTTP {code} for {file} at {endpoint}")),
    }
}

/// Size and SHA-256 of one file, trying the sources in their pick order. The Hugging Face sources use
/// the existing `paths-info`/`x-linked-etag` lookup; ModelScope sources use its file listing. The
/// `endpoint` of the answer keeps the bare base (as callers and logs already read it); `kind` says which
/// registry served it.
pub async fn lookup_file_in_sources(
    cfg: &HttpConfig,
    sources: &[SourceEndpoint],
    repo: &str,
    revision: &str,
    file: &str,
) -> Result<(RemoteFile, SourceKind)> {
    let mut attempts = Vec::new();
    for src in sources {
        let one = match src.kind {
            SourceKind::HuggingFace => crate::download::remote::lookup_file_one(cfg, &src.endpoint, repo, revision, file).await,
            SourceKind::ModelScope => modelscope_lookup_file(cfg, &src.endpoint, repo, revision, file).await,
        };
        match one {
            Ok(f) => return Ok((f, src.kind)),
            Err(e) => attempts.push(format!("{}: {e}", src.named())),
        }
    }
    Err(Error::AllEndpointsFailed { attempts })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_order_defaults_to_hugging_face_only_and_names_both_fallbacks() {
        assert_eq!(SourceOrder::default(), SourceOrder::HuggingFaceOnly);
        assert_eq!(SourceOrder::HuggingFaceOnly.kinds(), &[SourceKind::HuggingFace]);
        assert_eq!(SourceOrder::HuggingFaceFirst.kinds(), &[SourceKind::HuggingFace, SourceKind::ModelScope]);
        assert_eq!(SourceOrder::ModelScopeFirst.kinds(), &[SourceKind::ModelScope, SourceKind::HuggingFace]);
        assert_eq!(SourceOrder::ModelScopeOnly.kinds(), &[SourceKind::ModelScope]);
        assert!(SourceOrder::HuggingFaceOnly.allows_huggingface());
        assert!(!SourceOrder::ModelScopeOnly.allows_huggingface());
        assert!(!SourceOrder::HuggingFaceOnly.needs_modelscope());
        assert!(SourceOrder::ModelScopeFirst.needs_modelscope());
        assert_eq!(SourceKind::HuggingFace.as_str(), "huggingface");
        assert_eq!(SourceKind::ModelScope.as_str(), "modelscope");
        for o in [SourceOrder::HuggingFaceOnly, SourceOrder::HuggingFaceFirst, SourceOrder::ModelScopeFirst, SourceOrder::ModelScopeOnly] {
            assert_eq!(SourceOrder::parse(o.as_str()), o);
        }
        assert_eq!(SourceOrder::parse("nonsense"), SourceOrder::HuggingFaceOnly);
        assert_eq!(SourceOrder::parse(""), SourceOrder::HuggingFaceOnly);
    }

    #[test]
    fn the_modelscope_listing_revision_maps_main_to_master_and_keeps_everything_else() {
        assert_eq!(modelscope_list_revision("main"), "master");
        assert_eq!(modelscope_list_revision(""), "master");
        assert_eq!(modelscope_list_revision("  main "), "master");
        assert_eq!(modelscope_list_revision("master"), "master");
        assert_eq!(modelscope_list_revision("v1.2"), "v1.2");
        assert_eq!(modelscope_list_revision("0123abcdef"), "0123abcdef");
    }

    #[test]
    fn modelscope_urls_keep_the_download_revision_and_encode_per_segment() {
        let u = modelscope_resolve_url("https://modelscope.cn/", "Qwen/Qwen3 0.6B", "main", "sub dir/model #1.gguf").unwrap();
        assert_eq!(
            u.as_str(),
            "https://modelscope.cn/models/Qwen/Qwen3%200.6B/resolve/main/sub%20dir/model%20%231.gguf"
        );
        let l = modelscope_resolve_url("http://127.0.0.1:8080", "o/r", "", "f.bin").unwrap();
        assert_eq!(l.as_str(), "http://127.0.0.1:8080/models/o/r/resolve/master/f.bin");
        let hf = source_resolve_url(SourceKind::HuggingFace, "https://huggingface.co", "o/r", "main", "f.bin").unwrap();
        assert_eq!(hf.as_str(), "https://huggingface.co/o/r/resolve/main/f.bin");
    }

    #[test]
    fn a_modelscope_listing_parses_paths_sizes_and_digests() {
        let body = r#"{"Code":200,"Success":true,"Data":{"Files":[
            {"Path":"m.gguf","Type":"blob","Size":123,"Sha256":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"},
            {"Path":"sub","Type":"tree","Size":0},
            {"Path":"sub/n.bin","Type":"blob","Size":7,"Sha256":"not-a-digest"}
        ]}}"#;
        let env: MsEnvelope = serde_json::from_str(body).unwrap();
        assert!(env.success && env.code == 200);
        let files: Vec<SourceFile> = env
            .data
            .unwrap()
            .files
            .into_iter()
            .filter(|f| f.kind.eq_ignore_ascii_case("blob"))
            .map(|f| SourceFile {
                path: f.path,
                size: f.size.unwrap_or(0),
                sha256: f.sha256.map(|s| s.to_ascii_lowercase()).filter(|s| plinth_core::hash::is_valid_sha256(s)),
            })
            .collect();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].size, 123);
        assert_eq!(files[0].sha256.as_deref(), Some("a".repeat(64).as_str()));
        assert_eq!(files[1].sha256, None, "an invalid digest is dropped, never trusted");
    }
}
