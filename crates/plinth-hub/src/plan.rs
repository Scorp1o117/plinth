//! Which source supplies each file of a plan, and why a fallback happened.
//!
//! A plan has one **identity authority**: the registry whose file list supplied the sizes and
//! SHA-256 the download is verified against. Hugging Face is the authority by default while it
//! answers; a person who chooses `modelscope_only`, or asks for a ModelScope address explicitly,
//! makes ModelScope the authority. The other registry may still serve the bytes, but only when its
//! own listing agrees with the authority for that exact path, size and digest. A disagreement is
//! never silently used: the file falls back to the authority's source and the plan carries the
//! reason. This is what keeps "ModelScope is faster" from turning into "a different revision of
//! the same name was installed".

use serde::Serialize;

use crate::repo::RepoFile;
use crate::source::RepoSource;

/// One registry's listing of a repository, and the base that answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceListing {
    pub source: RepoSource,
    pub endpoint: String,
    pub files: Vec<RepoFile>,
}

impl SourceListing {
    pub fn new(source: RepoSource, endpoint: impl Into<String>, files: Vec<RepoFile>) -> SourceListing {
        SourceListing { source, endpoint: endpoint.into(), files }
    }
}

/// Why a file is not taken from the source the order preferred.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SourceFallback {
    /// The source that was tried and refused.
    pub from: RepoSource,
    /// The source that supplies the file.
    pub to: RepoSource,
    /// `file_not_listed`, `size_mismatch`, `sha256_mismatch`, `no_digest_to_compare`, or
    /// `authority_has_no_digest`.
    pub reason: String,
}

/// One file's chosen source. `identity` names the registry whose size and digest the file must
/// satisfy; `source` names the registry the bytes will be asked from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileOrigin {
    pub path: String,
    pub size: u64,
    pub sha256: Option<String>,
    pub source: RepoSource,
    pub endpoint: String,
    pub identity: RepoSource,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fallbacks: Vec<SourceFallback>,
}

impl FileOrigin {
    pub fn fallback_reason(&self) -> Option<&str> {
        self.fallbacks.first().map(|f| f.reason.as_str())
    }
}

/// Choose a source for every file of `authority` by walking `order` (a `(source, base)` list from
/// the settings). Listings for the other registries are matched by source; the first one wins.
/// `authority` itself is always an acceptable supplier, whatever the order says, so a plan is never
/// left without a source.
pub fn assign_file_sources(authority: &SourceListing, listings: &[SourceListing], order: &[(RepoSource, String)]) -> Vec<FileOrigin> {
    let mut out = Vec::with_capacity(authority.files.len());
    for file in &authority.files {
        let mut chosen: Option<(SourceListing, bool)> = None;
        let mut fallbacks: Vec<SourceFallback> = Vec::new();
        for (kind, _base) in order {
            if *kind == authority.source {
                chosen = Some((authority.clone(), true));
                break;
            }
            let listing = listings.iter().find(|l| l.source == *kind).cloned();
            let Some(listing) = listing else { continue };
            if chosen.as_ref().is_some_and(|(l, _)| l.source == listing.source) {
                continue;
            }
            match compare(file, &listing) {
                Ok(()) => {
                    chosen = Some((listing, *kind == authority.source));
                    break;
                }
                Err(reason) => fallbacks.push(SourceFallback { from: *kind, to: authority.source, reason: reason.to_string() }),
            }
        }
        let (listing, is_authority) = chosen.unwrap_or_else(|| (authority.clone(), true));
        if !is_authority && fallbacks.is_empty() {
            // The order did not name a secondary source that has this file at all.
            if let Some(secondary) = listings.iter().find(|l| l.source != authority.source) {
                fallbacks.push(SourceFallback { from: secondary.source, to: authority.source, reason: "file_not_listed".into() });
            }
        }
        out.push(FileOrigin {
            path: file.path.clone(),
            size: file.size,
            sha256: file.sha256.clone(),
            source: listing.source,
            endpoint: listing.endpoint.clone(),
            identity: authority.source,
            fallbacks,
        });
    }
    out
}

/// Does `listing` carry the very file `file` declares? A missing digest on the secondary side is a
/// refusal, not a match: this is what "never silently substitute a different hash" means.
fn compare(file: &RepoFile, listing: &SourceListing) -> std::result::Result<(), &'static str> {
    let Some(other) = listing.files.iter().find(|f| f.path == file.path) else {
        return Err("file_not_listed");
    };
    if other.size != file.size {
        return Err("size_mismatch");
    }
    match (&file.sha256, &other.sha256) {
        (Some(a), Some(b)) if a.eq_ignore_ascii_case(b) => Ok(()),
        (Some(_), Some(_)) => Err("sha256_mismatch"),
        (Some(_), None) => Err("no_digest_to_compare"),
        // The authority carries no digest for this small file. Its own bytes are what the plan
        // names; another registry cannot be proven to serve the same content.
        (None, _) => Err("authority_has_no_digest"),
    }
}

/// The authority rule: Hugging Face while it answers, unless the person chose ModelScope only or
/// named a ModelScope repository. `hf_available` is whether its listing could be read.
pub fn authority_source(explicit: Option<RepoSource>, modelscope_only: bool, hf_available: bool) -> RepoSource {
    if explicit == Some(RepoSource::ModelScope) || modelscope_only {
        return RepoSource::ModelScope;
    }
    if hf_available {
        RepoSource::HuggingFace
    } else {
        RepoSource::ModelScope
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, size: u64, sha: Option<&str>) -> RepoFile {
        RepoFile { path: path.into(), size, sha256: sha.map(str::to_string) }
    }

    fn hf() -> SourceListing {
        SourceListing::new(
            RepoSource::HuggingFace,
            "https://huggingface.co",
            vec![f("m-Q4_K_M.gguf", 1000, Some("aaaa")), f("config.json", 10, None), f("mmproj-F16.gguf", 50, Some("cccc"))],
        )
    }

    fn ms(files: Vec<RepoFile>) -> SourceListing {
        SourceListing::new(RepoSource::ModelScope, "https://modelscope.cn", files)
    }

    fn ms_all_matching() -> SourceListing {
        ms(vec![
            f("m-Q4_K_M.gguf", 1000, Some("AAAA")),
            f("config.json", 10, Some("bbbb")),
            f("mmproj-F16.gguf", 50, Some("cccc")),
        ])
    }

    #[test]
    fn modelscope_only_takes_every_file_from_modelscope_with_its_own_identity() {
        let authority = ms_all_matching();
        let origins = assign_file_sources(&authority, &[], &[(RepoSource::ModelScope, "https://modelscope.cn".into())]);
        assert_eq!(origins.len(), 3);
        for o in &origins {
            assert_eq!(o.source, RepoSource::ModelScope);
            assert_eq!(o.identity, RepoSource::ModelScope);
            assert!(o.fallbacks.is_empty());
        }
    }

    #[test]
    fn hugging_face_identity_is_kept_when_modelscope_serves_the_bytes() {
        let authority = hf();
        let secondary = ms_all_matching();
        let order = [(RepoSource::ModelScope, "https://modelscope.cn".into()), (RepoSource::HuggingFace, "https://huggingface.co".into())];
        let origins = assign_file_sources(&authority, &[secondary], &order);
        // Weights have an HF digest and ModelScope agrees: ModelScope serves them, HF is still the identity.
        assert_eq!(origins[0].source, RepoSource::ModelScope);
        assert_eq!(origins[0].identity, RepoSource::HuggingFace);
        assert_eq!(origins[0].sha256.as_deref(), Some("aaaa"));
        // The small file has no HF digest: it cannot be proven, so Hugging Face keeps it.
        assert_eq!(origins[1].source, RepoSource::HuggingFace);
        assert_eq!(origins[1].fallback_reason(), Some("authority_has_no_digest"));
    }

    #[test]
    fn a_different_hash_or_size_is_refused_and_named() {
        let authority = hf();
        let secondary = ms(vec![f("m-Q4_K_M.gguf", 1000, Some("dddd")), f("mmproj-F16.gguf", 49, Some("cccc"))]);
        let order = [(RepoSource::ModelScope, "https://modelscope.cn".into()), (RepoSource::HuggingFace, "https://huggingface.co".into())];
        let origins = assign_file_sources(&authority, &[secondary], &order);
        assert_eq!(origins[0].source, RepoSource::HuggingFace);
        assert_eq!(origins[0].fallback_reason(), Some("sha256_mismatch"));
        assert_eq!(origins[0].identity, RepoSource::HuggingFace);
        assert_eq!(origins[2].fallback_reason(), Some("size_mismatch"));
        assert!(origins.iter().all(|o| o.source == RepoSource::HuggingFace));
    }

    #[test]
    fn a_missing_file_and_a_missing_digest_fall_back_not_substitute() {
        let authority = hf();
        let secondary = ms(vec![f("m-Q4_K_M.gguf", 1000, None)]);
        let order = [(RepoSource::ModelScope, "https://modelscope.cn".into())];
        let origins = assign_file_sources(&authority, &[secondary], &order);
        assert_eq!(origins[0].fallback_reason(), Some("no_digest_to_compare"));
        assert_eq!(origins[0].source, RepoSource::HuggingFace);
        assert_eq!(origins[2].fallback_reason(), Some("file_not_listed"));
        assert_eq!(origins[2].source, RepoSource::HuggingFace);
    }

    #[test]
    fn the_authority_supplies_a_file_when_no_secondary_source_names_it() {
        let authority = hf();
        let order = [(RepoSource::HuggingFace, "https://huggingface.co".into())];
        let origins = assign_file_sources(&authority, &[], &order);
        assert!(origins.iter().all(|o| o.source == RepoSource::HuggingFace && o.fallbacks.is_empty()));
    }

    #[test]
    fn the_authority_rule_is_hugging_face_first_unless_the_person_chose_otherwise() {
        assert_eq!(authority_source(None, false, true), RepoSource::HuggingFace);
        assert_eq!(authority_source(None, false, false), RepoSource::ModelScope, "HF unavailable: ModelScope can carry the plan");
        assert_eq!(authority_source(None, true, true), RepoSource::ModelScope);
        assert_eq!(authority_source(Some(RepoSource::ModelScope), false, true), RepoSource::ModelScope, "an explicit address is never redirected");
        assert_eq!(authority_source(Some(RepoSource::HuggingFace), false, true), RepoSource::HuggingFace);
    }
}
