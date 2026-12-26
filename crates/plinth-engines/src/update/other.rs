//! Updates of Strata, PolyStrata and Basalt.
//!
//! The same rules as the llama.cpp update ([`super::apply`]): the new build is downloaded and unpacked next to the old one, tested from
//! its own folder, and only then does `active.json` point at it. A failure at any step leaves the old build active. The old build
//! is kept (these engines are never pruned): it is also what a model keeps using when the new build cannot read the files that
//! were prepared for it.
//!
//! * **Sources.** Strata: the release's signed `strata-feed.json` says which engine package and control bundle the release really
//!   ships (many releases reuse the older engine, and an app-only release is no engine update); the feed is checked against the digest
//!   api.github.com publishes for it, and every package against the feed and the API. PolyStrata and Basalt: the asset of the latest
//!   release, with the digest of the API (Basalt 0.7.0 also against Plinth's pin). A mirror delivers bytes only.
//! * **Prepared files.** A converted model (Strata's GGUF files, Basalt's pack, PolyStrata's tokenizer) can become unusable when the
//!   engine changes. [`DerivedCompat`] says, before and after the update, whether the prepared files still work, from a probe of the
//!   files that produce them (the tool scripts' checksums, the format version in the pack header), never from the version number
//!   alone. When they do not, the update still installs the new build, a model keeps its old build until the person converts, and
//!   nothing is converted by the update.
//! * **Rollback.** [`Updater::rollback`] points `active.json` back, as for llama.cpp.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use super::*;
use crate::active;
use crate::adapter::{Progress, ProgressEvent};
use crate::control::{self, PyEnv};
use crate::download::{sha256_file, DownloadRequest};
use crate::engine_build::{self, BuildMeta};
use crate::error::IoContext;
use crate::extract;

/// The record an update writes into the build folder it made.
pub const UPDATE_RECORD: &str = "plinth-update.json";
/// Written next to `engine.json` when the new Strata control bundle has the same conversion tools as the build before it, so
/// that files converted for that build keep their identity (see `StrataAdapter::control_version`).
pub const IDENTITY_FILE: &str = "derived-identity.json";

/// The small build-record files an in-place Control repair may change, saved before an update so a failed host restart
/// can put the previous activation's records back (the old Control folder itself is never changed).
pub(crate) struct BuildRecordSnapshot {
    engine_json: Vec<u8>,
    manifest: Vec<u8>,
    identity: Option<Vec<u8>>,
    caps: Option<Vec<u8>>,
}

pub(crate) fn snapshot_build_records(root: &Path) -> Option<BuildRecordSnapshot> {
    let engine_json = std::fs::read(root.join("engine.json")).ok()?;
    let manifest = std::fs::read(root.join(crate::build_manifest::MANIFEST_FILE)).ok()?;
    let identity = std::fs::read(root.join(IDENTITY_FILE)).ok();
    let caps = std::fs::read(root.join(crate::caps::record::RECORD_FILE)).ok();
    Some(BuildRecordSnapshot { engine_json, manifest, identity, caps })
}

pub(crate) fn restore_build_records(root: &Path, snapshot: &BuildRecordSnapshot) -> crate::error::Result<()> {
    let changes = vec![
        (IDENTITY_FILE.to_string(), snapshot.identity.clone()),
        ("engine.json".to_string(), Some(snapshot.engine_json.clone())),
        (crate::build_manifest::MANIFEST_FILE.to_string(), Some(snapshot.manifest.clone())),
        (crate::caps::record::RECORD_FILE.to_string(), snapshot.caps.clone()),
    ];
    crate::build_manifest::commit_record_changes(root, &changes)
}

/// Roughly what converting costs, for the sentences that warn about it.
const STRATA_GGUF_BYTES: u64 = 25_000_000_000;
const BASALT_PACK_BYTES: u64 = 36_880_329_671;
const CONVERSION_MINUTES: u32 = 60;
/// The Basalt pack with the Q8_0 down experts and the drafter (38.7 GB), the side file of the requantize step (6.9 GB) and the drafter's BF16 folder (1.7 GB) that exist at the same time (the plan of the real run said 47.3 GB).
const BASALT_REQUANT_BYTES: u64 = 47_300_000_000;
const REQUANT_CONVERSION_MINUTES: u32 = 10;
const TOKENIZER_BYTES: u64 = 14_000_000;

fn strata_stable_tag(tag: &str) -> bool {
    tag.strip_prefix('v').is_some_and(|version| {
        let mut count = 0;
        let valid = version.split('.').all(|part| {
            count += 1;
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) && part.parse::<u32>().is_ok()
        });
        valid && count == 3
    })
}

/// The upstream feed may refer to a fixed older official GitHub asset, not a new download host.
pub(crate) fn strata_producer_tag<'a>(url: &'a str, expected_name: &str) -> Option<&'a str> {
    let path = url.strip_prefix("https://github.com/Niko1221/Strata/releases/download/")?;
    let (tag, file) = path.split_once('/')?;
    (strata_stable_tag(tag) && file == expected_name && file.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
        .then_some(tag)
}

fn verify_strata_producer(
    release: &github::GhRelease, tag: &str, name: &str, url: &str, size: u64, sha: &str,
) -> Result<()> {
    let valid = release.tag_name == tag && !release.prerelease && release.assets.iter().any(|a| {
        a.name == name && a.browser_download_url == url && a.size == size && a.sha256().as_deref() == Some(sha)
    });
    if !valid {
        return Err(Error::Unsupported(format!(
            "The Strata feed and GitHub release {tag} disagree about {name} (asset, URL, checksum or size), so nothing was offered."
        )));
    }
    Ok(())
}

// ---- what a release offers -------------------------------------------------------------------

/// One file of a release, with where its checksum came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetFile {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
    pub trust: ChecksumTrust,
}

/// The build a release offers for this PC.
#[derive(Debug, Clone)]
pub struct EngineTarget {
    pub engine: EngineId,
    /// What the build is called (`0.1.75.1`, `v0.2.20-poly.11`, `v0.7.0`).
    pub version: String,
    pub release_tag: String,
    pub notes_url: String,
    pub published_at: Option<String>,
    pub notes: Option<String>,
    /// The engine archive first, then what has to go with it.
    pub files: Vec<TargetFile>,
    pub backend: Backend,
    /// What other graphics cards get (shown, not installed).
    pub other_gpus: Option<String>,
    pub metadata_via: String,
    pub origin: FetchOrigin,
    pub note: Option<String>,
    /// Strata: the oldest Control version the selected engine package declares (`min_runtime`), if any.
    pub min_runtime: Option<String>,
    /// Strata: the Control version this release pairs with the engine package, when the feed declares one.
    pub control_version: Option<String>,
    repo: &'static str,
}

/// The explicit Engine + Control package selection from the trusted Strata
/// feed, with targets verified through the existing release/feed/manifest
/// trust path. Neither package is installed or activated here.
#[derive(Debug, Clone)]
pub struct StrataPairOffer {
    pub backend: Backend,
    pub engine: crate::strata::packages::Asset,
    pub engine_target: TargetFile,
    pub control: crate::strata::packages::Asset,
    pub control_target: TargetFile,
}

impl EngineTarget {
    pub fn download_bytes(&self) -> u64 {
        self.files.iter().filter(|f| f.trust != ChecksumTrust::Pinned || !f.name.ends_with(".py")).map(|f| f.size).sum()
    }
    pub fn sha256_published(&self) -> bool {
        !self.files.is_empty() && self.files.iter().all(|f| f.sha256.is_some())
    }
    pub fn checksum_trust(&self) -> ChecksumTrust {
        let rank = |t: ChecksumTrust| match t {
            ChecksumTrust::Pinned | ChecksumTrust::SignedManifest => 3,
            ChecksumTrust::GithubOfficial => 2,
            ChecksumTrust::MirrorOnly => 1,
            ChecksumTrust::Missing => 0,
        };
        self.files.iter().map(|f| f.trust).min_by_key(|t| rank(*t)).unwrap_or(ChecksumTrust::Missing)
    }
    fn engine_file(&self) -> &TargetFile {
        &self.files[0]
    }
    /// The files of the release as the install manifest records them.
    fn upstream_assets(&self) -> Vec<crate::build_manifest::UpstreamAsset> {
        self.files.iter().map(|f| crate::build_manifest::UpstreamAsset { name: f.name.clone(), size: f.size, sha256: f.sha256.clone().unwrap_or_default() }).collect()
    }
    /// Where a build made from this target came from.
    fn upstream(&self) -> crate::build_manifest::Upstream {
        crate::build_manifest::Upstream::new(self.repo, self.release_tag.clone(), self.upstream_assets(), self.checksum_trust())
    }
}

/// Whether the files prepared for a model still work with the new build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatStatus {
    /// Nothing was prepared for the installed build, so nothing can become unusable.
    NothingPrepared,
    /// The prepared files are what the new build would make itself: they keep working.
    Compatible,
    /// They have to be made again: PolyStrata can rebuild a tokenizer when the update restarts a running model.
    SmallRebuild,
    /// They do not work with the new build. Converting takes `conversion_bytes` and about `conversion_minutes`; nothing is
    /// converted by the update, and a model keeps using the old build until the person converts.
    NeedsConversion,
    /// Like `NeedsConversion`, and the conversion has a step of Plinth's own first: the new build has no kernel for the model's
    /// Q6_K down experts, so they are re-encoded as Q8_0 into a side file (`conversion_bytes` counts the pack and that file).
    NeedsConversionRequant,
    /// The new build cannot run the model at all (Basalt 0.7.0 takes only whole groups of 4 layers and the file has 41), so no
    /// conversion will help. The update changes nothing for the model, which keeps using the old build.
    CannotRun,
    /// The probe could not be done (offline, an unexpected archive). The update checks again after the download.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DerivedCompat {
    pub status: CompatStatus,
    /// What would be converted: `gguf` (Strata), `pack` (Basalt), `tokenizer` (PolyStrata).
    pub what: String,
    /// One or two plain sentences, for logs and the command line. The window words it from the fields.
    pub detail: String,
    pub conversion_bytes: Option<u64>,
    pub conversion_minutes: Option<u32>,
}

impl DerivedCompat {
    fn new(status: CompatStatus, what: &str, detail: impl Into<String>) -> Self {
        let (bytes, minutes) = match (status, what) {
            (CompatStatus::NeedsConversion, "gguf") => (Some(STRATA_GGUF_BYTES), Some(CONVERSION_MINUTES)),
            (CompatStatus::NeedsConversion, "pack") => (Some(BASALT_PACK_BYTES), Some(CONVERSION_MINUTES)),
            (CompatStatus::NeedsConversionRequant, "pack") => (Some(BASALT_REQUANT_BYTES), Some(REQUANT_CONVERSION_MINUTES)),
            (CompatStatus::SmallRebuild, _) => (Some(TOKENIZER_BYTES), Some(1)),
            _ => (None, None),
        };
        Self { status, what: what.into(), detail: detail.into(), conversion_bytes: bytes, conversion_minutes: minutes }
    }
}

fn polystrata_tokenizer_rebuild() -> DerivedCompat {
    DerivedCompat::new(
        CompatStatus::SmallRebuild,
        "tokenizer",
        format!(
            "The updated PolyStrata build may need a new tokenizer for some models. Check that model's preparation status; if it is already prepared, there is no need to rebuild it. If the update restarts a running model, Plinth can rebuild it then. Otherwise use Prepare (or `plinth engine prepare`) before starting. API requests do not rebuild it. About {} for the verified files; the size may differ for your model.",
            plinth_core::tmpl::fmt_bytes(TOKENIZER_BYTES as f64, false)
        ),
    )
}

/// What an update leaves in the build folder it made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateRecord {
    pub engine: EngineId,
    pub version: String,
    pub release_tag: String,
    pub files: Vec<TargetFile>,
    pub metadata_via: String,
    pub installed_at: String,
    #[serde(default)]
    pub derived: Option<DerivedCompat>,
}

pub fn read_record(build_root: &Path) -> Option<UpdateRecord> {
    serde_json::from_slice(&std::fs::read(build_root.join(UPDATE_RECORD)).ok()?).ok()
}

/// The release a build came from: the update record, or for a build Plinth installed or was given from its pinned files the
/// release of the pin.
fn release_of(b: &InstalledBuild) -> Option<String> {
    if let Some(r) = read_record(&b.root) {
        return Some(r.release_tag);
    }
    match b.build.engine {
        EngineId::Strata => assets::strata_package(b.build.backend).and_then(|p| release_of_url(p.asset.url)),
        EngineId::Polystrata if b.build.version.starts_with('v') => Some(b.build.version.clone()),
        EngineId::Polystrata => assets::poly_package(b.build.backend).and_then(|p| release_of_url(p.asset.url)),
        EngineId::Basalt if b.build.version == assets::BASALT_RELEASE_VERSION => Some(assets::BASALT_RELEASE_VERSION.into()),
        _ => None,
    }
}

/// `note` with `more` added in one sentence, or `more` alone.
fn join_note(note: Option<String>, more: String) -> String {
    match note {
        Some(n) if !n.is_empty() && !more.is_empty() => format!("{n} {more}"),
        Some(n) if !n.is_empty() => n,
        _ => more,
    }
}

fn name_of(url: &str) -> String {
    url.rsplit('/').next().unwrap_or(url).to_string()
}

/// The `gfx` targets a Windows HIP q4_lite package must cover for `backend`.
/// Windows folds Strix Halo (gfx1151) into the RDNA 3 package, as the dedicated archive did.
fn windows_hip_targets(backend: Backend) -> &'static [&'static str] {
    match backend {
        Backend::HipRdna2 => &["gfx1030", "gfx1031", "gfx1032"],
        Backend::HipRdna3 => &["gfx1100", "gfx1101", "gfx1102", "gfx1151"],
        Backend::HipRdna4 => &["gfx1200", "gfx1201"],
        _ => &[],
    }
}

/// Whether a Strata feed row is the unified Windows HIP q4_lite package for `backend`.
/// The row must name HIP, carry no variant suffix and declare at least one explicit gfx
/// target of the backend. The archive name still has to be the unified Windows HIP name;
/// URLs, sizes and checksums stay checked by the existing release/catalog paths.
fn is_windows_unified_hip_row(row: &Value, backend: Backend, name: &str) -> bool {
    let targets = windows_hip_targets(backend);
    if targets.is_empty()
        || row.get("backend").and_then(Value::as_str) != Some("hip")
        || !name.starts_with("strata-q4-lite-")
        || !name.ends_with("-windows-x86_64-hip.tar.gz")
    {
        return false;
    }
    let no_variant = match row.get("variant") {
        None | Some(Value::Null) => true,
        Some(Value::String(v)) => v.is_empty(),
        _ => false,
    };
    let version = row.get("version").and_then(Value::as_str).unwrap_or("");
    if !no_variant || version.is_empty() || name != format!("strata-q4-lite-{version}-windows-x86_64-hip.tar.gz") {
        return false;
    }
    row.get("archs").and_then(Value::as_array).is_some_and(|archs| {
        archs.iter().any(|arch| arch.as_str().is_some_and(|arch| targets.contains(&arch)))
    })
}

/// Whether a feed row is the Qwen4 engine package for `backend` on `platform`. Dedicated
/// packages keep the existing filename rule; a unified Windows HIP package is selected by
/// its explicit row metadata. Ambiguity is rejected by the caller, never resolved by order.
fn strata_engine_row_matches(row: &Value, backend: Backend, platform: crate::platform::HostPlatform) -> bool {
    let plat_word = if platform == crate::platform::HostPlatform::Linux { "linux-x86_64" } else { "windows-x86_64" };
    if row.get("shape").and_then(Value::as_str) != Some("q4_lite") || row.get("platform").and_then(Value::as_str) != Some(plat_word) {
        return false;
    }
    let name = name_of(row.get("url").and_then(Value::as_str).unwrap_or(""));
    crate::update::asset_matches_backend_for(EngineId::Strata, backend, &name, platform)
        || (platform == crate::platform::HostPlatform::Windows && is_windows_unified_hip_row(row, backend, &name))
}

/// Check the fields a matching row needs before versions can be compared, and return its
/// version. A malformed matching row fails the feed choice rather than being skipped, so a
/// newer incomplete row can never silently fall back to an older package.
fn checked_strata_engine_version(row: &Value) -> std::result::Result<&str, &'static str> {
    let version = row.get("version").and_then(Value::as_str).filter(|v| !v.is_empty()).ok_or("missing version")?;
    if crate::update::issues::compare_versions(version, version).is_none() {
        return Err("invalid version");
    }
    let url = row.get("url").and_then(Value::as_str).filter(|u| !u.is_empty()).ok_or("missing url")?;
    if name_of(url).is_empty() {
        return Err("missing archive name");
    }
    let size = row.get("size").and_then(Value::as_u64).ok_or("missing size")?;
    if size == 0 {
        return Err("zero size");
    }
    let sha = row.get("sha256").and_then(Value::as_str).ok_or("missing sha256")?;
    if !plinth_core::hash::is_valid_sha256(&sha.to_ascii_lowercase()) {
        return Err("invalid sha256");
    }
    match row.get("min_runtime") {
        None | Some(Value::Null) => {}
        Some(Value::String(v)) if !v.trim().is_empty() && crate::update::issues::compare_versions(v, v).is_some() => {}
        Some(_) => return Err("invalid min_runtime"),
    }
    Ok(version)
}

/// Select the unique latest compatible Qwen4 engine row for `backend` on `platform`, using
/// Strata's component version order (semantic precedence for prereleases and four-part
/// revisions) instead of feed order. Missing rows, same-version ambiguity, unknown ordering
/// and malformed matching rows are errors; no candidate is invented and no older package is
/// guessed as a fallback.
fn select_strata_engine_package<'a>(feed: &'a Value, backend: Backend, platform: crate::platform::HostPlatform) -> Result<&'a Value> {
    let plat_word = if platform == crate::platform::HostPlatform::Linux { "linux-x86_64" } else { "windows-x86_64" };
    let matches: Vec<&Value> = feed
        .pointer("/shape_engines/packages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|row| strata_engine_row_matches(row, backend, platform))
        .collect();
    if matches.is_empty() {
        return Err(Error::Unsupported(format!("The Strata feed lists no Qwen4 engine package for the {plat_word} {} build.", backend.label())));
    }
    let mut candidates: Vec<(&Value, &str)> = Vec::with_capacity(matches.len());
    for row in matches {
        let version = checked_strata_engine_version(row).map_err(|why| {
            Error::Unsupported(format!("The Strata feed has an invalid or incomplete Qwen4 engine package for the {plat_word} {} build: {why}.", backend.label()))
        })?;
        candidates.push((row, version));
    }
    for i in 1..candidates.len() {
        for j in 0..i {
            match crate::strata::packages::component_order(candidates[i].1, candidates[j].1) {
                Some(std::cmp::Ordering::Equal) => {
                    return Err(Error::Unsupported(format!(
                        "The Strata feed lists more than one Qwen4 engine package for the {plat_word} {} build at version {}; refusing to guess.",
                        backend.label(), candidates[i].1
                    )));
                }
                Some(_) => {}
                None => {
                    return Err(Error::Unsupported(format!(
                        "The Strata feed has Qwen4 engine packages whose versions cannot be ordered for the {plat_word} {} build; refusing to guess.",
                        backend.label()
                    )));
                }
            }
        }
    }
    let (mut best, mut best_version) = candidates[0];
    for &(row, version) in &candidates[1..] {
        if crate::strata::packages::component_order(version, best_version) == Some(std::cmp::Ordering::Greater) {
            best = row;
            best_version = version;
        }
    }
    Ok(best)
}

fn other_gpus_note(engine: EngineId) -> Option<String> {
    match engine {
        EngineId::Strata => Some("An update replaces the package this PC runs: CUDA 13 for Turing and newer, CUDA 12 for Pascal and Volta (and any card on a driver older than 580), HIP for RDNA 2, 3 and 4, and SYCL for Intel Arc. A package for another card family is installed with `plinth engine install`.".into()),
        EngineId::Polystrata => Some("An update replaces the package this PC runs: CUDA 13 for an NVIDIA card, or the HIP package for this Radeon's family (RDNA 1 to 4, or the integrated one).".into()),
        EngineId::Basalt => Some("Basalt needs an NVIDIA Blackwell card (RTX 50 series for Qwen4-35B-A3B); the release has no build for other cards on Windows.".into()),
        EngineId::LlamaCpp => None,
        EngineId::Ninfer => None,
        EngineId::Kvmem => None,
    }
}

impl Updater {
    // ---- sources -----------------------------------------------------------------------------

    /// The build the latest release offers for this PC, in the package the installed build uses.
    ///
    /// `current` is the build being updated: an update replaces the package that build runs (a HIP package with a HIP
    /// package, CUDA 12 with CUDA 12), never another family's, so a PC cannot end up with the wrong one becoming active.
    /// Without an installed build the question is "what could be installed", and the CUDA 13 package is the answer.
    pub fn resolve_target(&self, engine: EngineId, current: Option<&InstalledBuild>, force: bool) -> Result<EngineTarget> {
        let backend = current.map(|b| b.build.backend).unwrap_or(Backend::Cuda13);
        let mut t = match engine {
            EngineId::Strata => self.strata_target(force, backend),
            EngineId::Polystrata => self.poly_target(force, backend),
            EngineId::Basalt => self.basalt_target(force),
            EngineId::LlamaCpp => Err(Error::Unsupported("llama.cpp is resolved by its own lookup.".into())),
            EngineId::Ninfer => Err(Error::Unsupported("NInfer is used in place from your existing folder and is not downloaded or updated by Plinth.".into())),
            EngineId::Kvmem => Err(Error::Unsupported("KVMem v0.20.poly2 is imported in place from the reviewed package and is not downloaded or updated by Plinth.".into())),
        }?;
        // The signed engine list is a source of the checksums too, and the one that works where `api.github.com` does
        // not (see `super::trust`). A file it disagrees about stops the update right here, before anything is
        // downloaded; a file it lists needs no API at all.
        if t.files.iter().any(|f| !f.trust.is_trusted()) {
            let signed = self.signed_manifest();
            if signed.stops_the_walk() {
                return Err(Error::Unsupported(signed.summary()));
            }
            if let Some(doc) = &signed.doc {
                super::trust::apply_to_files(&mut t.files, engine, doc).map_err(Error::Unsupported)?;
            }
        }
        Ok(t)
    }

    fn file_from_asset(&self, rel: &github::GhRelease, a: &github::GhAsset, repo: &str, official: bool) -> TargetFile {
        let url = if a.browser_download_url.starts_with(&format!("{}/", self.gh.web)) {
            a.browser_download_url.clone()
        } else {
            format!("{}/{repo}/releases/download/{}/{}", self.gh.web, rel.tag_name, a.name)
        };
        let sha256 = a.sha256();
        let trust = match (&sha256, official) {
            (Some(_), true) => ChecksumTrust::GithubOfficial,
            (Some(_), false) => ChecksumTrust::MirrorOnly,
            (None, _) => ChecksumTrust::Missing,
        };
        TargetFile { name: a.name.clone(), url, size: a.size, sha256, trust }
    }

    /// The feed text of a release, read once per digest. It is only used when it matches the digest GitHub publishes for it.
    fn strata_feed(&self, a: &github::GhAsset) -> Result<String> {
        let digest = a.sha256().ok_or_else(|| Error::Unsupported("GitHub gives no checksum for the Strata feed of this release, so Plinth cannot rely on what it says.".into()))?;
        let cache = self.lib.root().join("cache").join("updates").join(format!("strata-feed-{}.json", &digest[..20]));
        if let Ok(t) = std::fs::read_to_string(&cache) {
            if sha256_hex(t.as_bytes()) == digest {
                return Ok(t);
            }
        }
        let url = if a.browser_download_url.starts_with(&format!("{}/", self.gh.web)) {
            a.browser_download_url.clone()
        } else {
            format!("{}/{STRATA_REPO}/releases/latest/download/{}", self.gh.web, a.name)
        };
        let text = self.gh.download_urls(&url).into_iter().filter_map(|u| self.gh.get_text_exact(&u).ok())
            .find(|body| sha256_hex(body.as_bytes()) == digest)
            .ok_or_else(|| Error::Unsupported("No available Strata feed matched the release checksum.".into()))?;
        if let Some(dir) = cache.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&cache, &text);
        Ok(text)
    }

    fn strata_target(&self, force: bool, backend: Backend) -> Result<EngineTarget> {
        let (rel, f) = self.gh.release_latest(STRATA_REPO, force)?;
        let feed_asset = rel
            .assets
            .iter()
            .find(|a| a.name == "strata-feed.json")
            .ok_or_else(|| Error::Unsupported(format!("The Strata release {} has no update feed, so Plinth cannot tell which engine it carries.", rel.tag_name)))?;
        let feed_text = self.strata_feed(feed_asset)?;
        self.strata_from(&rel, &f, &feed_text, backend)
    }

    /// Resolve the explicit Engine and Control packages for one host backend
    /// from the trusted Strata feed. The signed feed and the existing signed
    /// manifest trust path verify the targets; missing or ambiguous targets
    /// stop with an error instead of guessing.
    pub fn trusted_strata_pair_offer(
        &self,
        backend: Backend,
        force: bool,
    ) -> Result<StrataPairOffer> {
        self.trusted_strata_pair_offer_for_platform(backend, force, crate::platform::HostPlatform::host())
    }

    fn trusted_strata_pair_offer_for_platform(
        &self,
        backend: Backend,
        force: bool,
        platform: crate::platform::HostPlatform,
    ) -> Result<StrataPairOffer> {
        let (rel, f) = self.gh.release_latest(STRATA_REPO, force)?;
        let feed_asset = rel
            .assets
            .iter()
            .find(|a| a.name == "strata-feed.json")
            .ok_or_else(|| Error::Unsupported(format!("The Strata release {} has no update feed, so Plinth cannot tell which engine it carries.", rel.tag_name)))?;
        let feed_text = self.strata_feed(feed_asset)?;
        let mut target = self.strata_from_with_platform(&rel, &f, &feed_text, backend, platform, |tag| self.strata_previous_release(tag))?;
        if target.files.iter().any(|f| !f.trust.is_trusted()) {
            let signed = self.signed_manifest();
            if signed.stops_the_walk() {
                return Err(Error::Unsupported(signed.summary()));
            }
            if let Some(doc) = &signed.doc {
                super::trust::apply_to_files(&mut target.files, EngineId::Strata, doc)
                    .map_err(Error::Unsupported)?;
            }
        }
        let catalog = crate::strata::packages::catalog(
            crate::strata::packages::Feed::Main,
            &rel.tag_name,
            feed_text.as_bytes(),
        )
        .map_err(|e| Error::Unsupported(format!("The Strata feed was not a valid package catalog: {e}")))?;
        let pick = |file: &TargetFile, kind: crate::strata::packages::Kind|
            -> Result<crate::strata::packages::Asset> {
                if !file.trust.is_trusted() {
                    return Err(Error::Unsupported(format!(
                        "The Strata feed target {} has no trusted checksum; nothing was installed.",
                        file.name
                    )));
                }
                let mut rows = catalog.iter().filter(|asset| {
                    asset.source.name == file.name && asset.key.track.kind == kind
                });
                let asset = rows.next().ok_or_else(|| {
                    Error::Unsupported(format!(
                        "The Strata feed catalog does not list {} ({kind:?}).",
                        file.name
                    ))
                })?;
                if rows.next().is_some() {
                    return Err(Error::Unsupported(format!(
                        "The Strata feed catalog lists more than one {}; refusing to guess the target.",
                        file.name
                    )));
                }
                if asset.source.url != file.url
                    || asset.source.size != file.size
                    || Some(asset.source.sha256.as_str()) != file.sha256.as_deref()
                {
                    return Err(Error::Unsupported(format!(
                        "The Strata feed target {} disagrees with its catalog asset; nothing was installed.",
                        file.name
                    )));
                }
                Ok(asset.clone())
        };
        let engine_target = target
            .files
            .iter()
            .find(|file| file.name.starts_with("strata-q4-lite-"))
            .cloned()
            .ok_or_else(|| Error::Unsupported("The Strata feed returned no engine package.".into()))?;
        let control_target = target
            .files
            .iter()
            .find(|file| file.name.starts_with("strata-control-"))
            .cloned()
            .ok_or_else(|| Error::Unsupported("The Strata feed returned no Control package for this platform.".into()))?;
        let engine = pick(&engine_target, crate::strata::packages::Kind::Q4Lite)?;
        let control = pick(&control_target, crate::strata::packages::Kind::Control)?;
        Ok(StrataPairOffer {
            backend,
            engine,
            engine_target,
            control,
            control_target,
        })
    }

    /// Verify a reused archive using the official metadata for the release that actually published it.
    /// Historical archives and mirrored feeds are checked against official release metadata.
    fn strata_previous_release(&self, tag: &str) -> Option<github::GhRelease> {
        let response = self.gh.official_get(&format!("/repos/{STRATA_REPO}/releases/tags/{tag}"))?;
        github::parse_release(&response, "Strata engine release").ok()
    }

    /// The Strata engine package a release carries, read from its feed. The feed text has already been matched to the digest
    /// GitHub publishes for it. `backend` picks the platform entry the installed build uses (see [`Self::resolve_target`]).
    fn strata_from(&self, rel: &github::GhRelease, f: &github::Fetched, feed_text: &str, backend: Backend) -> Result<EngineTarget> {
        self.strata_from_with(rel, f, feed_text, backend, |tag| self.strata_previous_release(tag))
    }

    fn strata_from_with(
        &self, rel: &github::GhRelease, f: &github::Fetched, feed_text: &str, backend: Backend,
        previous: impl Fn(&str) -> Option<github::GhRelease>,
    ) -> Result<EngineTarget> {
        self.strata_from_with_platform(rel, f, feed_text, backend, crate::platform::HostPlatform::host(), previous)
    }

    fn strata_from_with_platform(
        &self, rel: &github::GhRelease, f: &github::Fetched, feed_text: &str, backend: Backend,
        platform: crate::platform::HostPlatform,
        previous: impl Fn(&str) -> Option<github::GhRelease>,
    ) -> Result<EngineTarget> {
        let official = f.via == self.gh.api;
        let feed: Value = serde_json::from_str(feed_text).map_err(|e| Error::Unsupported(format!("The Strata feed could not be read: {e}")))?;
        let plat_word = if platform == crate::platform::HostPlatform::Linux { "linux-x86_64" } else { "windows-x86_64" };
        let find = |what: &str, pkgs: Option<&Vec<Value>>, want: &dyn Fn(&Value) -> bool| -> Result<Value> {
            pkgs.and_then(|v| v.iter().find(|p| want(p)).cloned())
                .ok_or_else(|| Error::Unsupported(format!("The Strata feed lists no {what} for the {} {} build.", plat_word, backend.label())))
        };
        let s = |p: &Value, k: &str| p.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let engine_pkg = select_strata_engine_package(&feed, backend, platform)?.clone();
        let control_pkg = find("control package", feed.pointer("/control/packages").and_then(Value::as_array), &|p| p["platform"] == plat_word)?;
        let version = s(&engine_pkg, "version");
        if version.is_empty() {
            return Err(Error::Unsupported("The Strata feed gives the engine package no version.".into()));
        }
        let min_runtime = match engine_pkg.get("min_runtime") {
            None | Some(Value::Null) => None,
            Some(Value::String(v)) if !v.trim().is_empty() && crate::update::issues::compare_versions(v, v).is_some() => Some(v.clone()),
            Some(_) => return Err(Error::Unsupported(format!("The Strata feed has an invalid min_runtime for its engine package {version}."))),
        };
        let pkg_ctl_ver = s(&control_pkg, "version");
        let ctl_ver = if !pkg_ctl_ver.is_empty() {
            pkg_ctl_ver
        } else {
            feed.pointer("/control/version").and_then(Value::as_str).unwrap_or("").to_string()
        };
        if let Some(required) = &min_runtime {
            crate::strata::check_control_requirement(
                required,
                (!ctl_ver.is_empty()).then_some(ctl_ver.as_str()),
                &format!("Strata engine {version}"),
            )
            .map_err(|why| Error::Unsupported(format!("The Strata release {} cannot be installed with its paired Control bundle: {why}.", rel.tag_name)))?;
        }
        // The feed is covered by the digest the API gives it, so its checksums are as good as the API's.
        let mut files = Vec::new();
        for (is_engine, pkg) in [(true, &engine_pkg), (false, &control_pkg)] {
            let name = name_of(&s(pkg, "url"));
            let size = pkg.get("size").and_then(Value::as_u64).unwrap_or(0);
            let sha = s(pkg, "sha256").to_ascii_lowercase();
            if !plinth_core::hash::is_valid_sha256(&sha) || size == 0 || name.is_empty() {
                return Err(Error::Unsupported(format!("The Strata feed has an incomplete entry for {name:?}.")));
            }
            let Some(asset) = rel.assets.iter().find(|a| a.name == name) else {
                // The Windows SYCL entry in the new feed is still the previously published, pinned archive.
                let pin = assets::STRATA_ENGINE_SYCL;
                if backend == Backend::Sycl && name == pin.name && size == pin.size && sha == pin.sha256 && s(pkg, "url") == pin.url {
                    files.push(TargetFile { name, url: pin.url.into(), size, sha256: Some(sha), trust: ChecksumTrust::Pinned });
                    continue;
                }
                if is_engine {
                    let url = s(pkg, "url");
                    if let Some(tag) = strata_producer_tag(&url, &name).filter(|tag| {
                        issues::compare_versions(tag, &rel.tag_name) == Some(Ordering::Less)
                    }) {
                        if !official {
                            // A mirror may supply the bytes, but only GitHub's own release digest
                            // can establish that this exact feed selected the older archive.
                            if !strata_stable_tag(&rel.tag_name) {
                                return Err(Error::Unsupported("The Strata feed does not name a stable release.".into()));
                            }
                            let current = previous(&rel.tag_name).ok_or_else(|| Error::Unsupported(
                                "GitHub could not verify the mirrored Strata feed for this release.".into()
                            ))?;
                            let feed_url = format!("https://github.com/{STRATA_REPO}/releases/download/{}/strata-feed.json", rel.tag_name);
                            verify_strata_producer(
                                &current, &rel.tag_name, "strata-feed.json", &feed_url,
                                feed_text.len() as u64, &sha256_hex(feed_text.as_bytes()),
                            )?;
                        }
                        let release = previous(tag).ok_or_else(|| Error::Unsupported(format!(
                            "GitHub could not verify the reused Strata engine archive {name} from {tag}."
                        )))?;
                        verify_strata_producer(&release, tag, &name, &url, size, &sha)?;
                        files.push(TargetFile { name, url, size, sha256: Some(sha), trust: ChecksumTrust::GithubOfficial });
                        continue;
                    }
                }
                return Err(Error::Unsupported(format!("The Strata feed names {name}, but release {} does not carry that file.", rel.tag_name)));
            };
            if asset.sha256().is_some_and(|d| d != sha) || (asset.size != 0 && asset.size != size) {
                return Err(Error::Unsupported(format!("The Strata feed and GitHub disagree about {name} (checksum or size), so nothing was offered.")));
            }
            let mut tf = self.file_from_asset(rel, asset, STRATA_REPO, official);
            tf.sha256 = Some(sha);
            tf.size = size;
            tf.trust = if official { ChecksumTrust::GithubOfficial } else { ChecksumTrust::MirrorOnly };
            files.push(tf);
        }
        let mp = assets::STRATA_MAKE_PROFILE;
        if let Some(tool) = rel.assets.iter().find(|a| a.name == mp.name) {
            files.push(self.file_from_asset(rel, tool, STRATA_REPO, official));
        } else {
            files.push(TargetFile { name: mp.name.into(), url: mp.url.into(), size: mp.size, sha256: Some(mp.sha256.into()), trust: ChecksumTrust::Pinned });
        }
        Ok(EngineTarget {
            engine: EngineId::Strata,
            version,
            release_tag: rel.tag_name.clone(),
            notes_url: rel.html_url.clone(),
            published_at: rel.published_at.clone(),
            notes: rel.body.clone(),
            files,
            backend,
            other_gpus: other_gpus_note(EngineId::Strata),
            metadata_via: f.via.clone(),
            origin: f.origin,
            note: f.note.clone().or_else(|| (!ctl_ver.is_empty()).then(|| format!("With control bundle {ctl_ver}."))),
            min_runtime,
            control_version: (!ctl_ver.is_empty()).then_some(ctl_ver),
            repo: STRATA_REPO,
        })
    }

    fn poly_target(&self, force: bool, backend: Backend) -> Result<EngineTarget> {
        let (rel, f) = self.gh.release_latest(POLYSTRATA_REPO, force)?;
        let official = f.via == self.gh.api;
        let a = rel
            .assets
            .iter()
            .find(|a| crate::update::asset_matches_backend(EngineId::Polystrata, backend, &a.name))
            .ok_or_else(|| Error::Unsupported(format!("The PolyStrata release {} has no {} {} engine package.", rel.tag_name, crate::platform::HostPlatform::host().word(), backend.label())))?;
        Ok(EngineTarget {
            engine: EngineId::Polystrata,
            version: rel.tag_name.clone(),
            release_tag: rel.tag_name.clone(),
            notes_url: rel.html_url.clone(),
            published_at: rel.published_at.clone(),
            notes: rel.body.clone(),
            files: vec![self.file_from_asset(&rel, a, POLYSTRATA_REPO, official)],
            backend,
            other_gpus: other_gpus_note(EngineId::Polystrata),
            metadata_via: f.via.clone(),
            origin: f.origin,
            note: f.note.clone(),
            min_runtime: None,
            control_version: None,
            repo: POLYSTRATA_REPO,
        })
    }

    fn basalt_target(&self, force: bool) -> Result<EngineTarget> {
        let (rel, f) = self.gh.release_latest(BASALT_REPO, force)?;
        let official = f.via == self.gh.api;
        let tag = &rel.tag_name;
        if !super::converter::valid_tag(tag) { return Err(Error::Unsupported("Invalid Basalt release tag".into())); }
        let a = rel
            .assets
            .iter()
            .find(|a| a.name.starts_with(&format!("basalt-{tag}-")) && engine_asset_matches(EngineId::Basalt, &a.name))
            .ok_or_else(|| Error::Unsupported(format!("The Basalt release {} has no {} x64 package.", rel.tag_name, crate::platform::HostPlatform::host().word())))?;
        let mut file = self.file_from_asset(&rel, a, BASALT_REPO, official);
        // Plinth's own pin for the version it has verified: the API has to agree with it.
        let pin = assets::basalt_release_asset();
        if a.name == pin.name {
            if a.sha256().is_some_and(|d| d != pin.sha256) || (a.size != 0 && a.size != pin.size) {
                return Err(Error::Unsupported(format!("GitHub's checksum or size for {} differs from the one pinned in Plinth, so nothing was offered.", a.name)));
            }
            file.sha256 = Some(pin.sha256.into());
            file.size = pin.size;
            file.trust = ChecksumTrust::Pinned;
        }
        let converter = self.converter_for(&rel, official)?;
        Ok(EngineTarget {
            engine: EngineId::Basalt,
            version: rel.tag_name.clone(),
            release_tag: rel.tag_name.clone(),
            notes_url: rel.html_url.clone(),
            published_at: rel.published_at.clone(),
            notes: rel.body.clone(),
            files: vec![file, converter],
            backend: Backend::Cuda13,
            other_gpus: other_gpus_note(EngineId::Basalt),
            metadata_via: f.via.clone(),
            origin: f.origin,
            note: f.note.clone(),
            min_runtime: None,
            control_version: None,
            repo: BASALT_REPO,
        })
    }

    /// The engine archive of one Basalt release, with its checksum settled by the chain an update uses: a pin, the signed
    /// engine list, then api.github.com itself (a mirror's word never counts, and a signature that does not verify ends the
    /// walk). `tag` names the release; without one it is the latest. **Nothing is downloaded here** — this only says what the
    /// official package of that release is and which checksum it must have.
    ///
    /// It is what an explicit verification of a folder Plinth has never installed on this machine asks for: the archive
    /// alone, not the converter an update installs beside it. Every file it names still has to be vouched for by a source
    /// Plinth trusts; nothing about the trust walk is relaxed for it.
    pub fn basalt_release_archive(&self, tag: Option<&str>, force: bool) -> Result<EngineTarget> {
        let asked = tag.map(str::to_string);
        let (rel, f) = match tag {
            Some(t) => self.gh.release_by_tag(BASALT_REPO, t, force),
            None => self.gh.release_latest(BASALT_REPO, force),
        }
        .map_err(|e| {
            let mut params = serde_json::Map::new();
            params.insert("release".into(), asked.clone().unwrap_or_else(|| "the latest release".into()).into());
            params.insert("sources".into(), plain_error(&e).into());
            Error::refused(Code::BasaltOfficialNoSource, format!("Plinth could not read the Basalt release, so no engine package was downloaded and nothing was imported: {}", plain_error(&e)), params)
        })?;
        let official = f.via == self.gh.api;
        let tag = &rel.tag_name;
        if !super::converter::valid_tag(tag) { return Err(Error::Unsupported("Invalid Basalt release tag".into())); }
        let a = rel
            .assets
            .iter()
            .find(|a| a.name.starts_with(&format!("basalt-{tag}-")) && engine_asset_matches(EngineId::Basalt, &a.name))
            .ok_or_else(|| Error::Unsupported(format!("The Basalt release {} has no {} x64 package.", rel.tag_name, crate::platform::HostPlatform::host().word())))?;
        let mut file = self.file_from_asset(&rel, a, BASALT_REPO, official);
        // Plinth's own pin for the version it has verified: the API has to agree with it.
        let pin = assets::basalt_release_asset();
        if a.name == pin.name {
            if a.sha256().is_some_and(|d| d != pin.sha256) || (a.size != 0 && a.size != pin.size) {
                return Err(Error::Unsupported(format!("GitHub's checksum or size for {} differs from the one pinned in Plinth, so nothing was offered.", a.name)));
            }
            file.sha256 = Some(pin.sha256.into());
            file.size = pin.size;
            file.trust = ChecksumTrust::Pinned;
        }
        let mut t = EngineTarget {
            engine: EngineId::Basalt,
            version: rel.tag_name.clone(),
            release_tag: rel.tag_name.clone(),
            notes_url: rel.html_url.clone(),
            published_at: rel.published_at.clone(),
            notes: rel.body.clone(),
            files: vec![file],
            backend: Backend::Cuda13,
            other_gpus: other_gpus_note(EngineId::Basalt),
            metadata_via: f.via.clone(),
            origin: f.origin,
            note: f.note.clone(),
            min_runtime: None,
            control_version: None,
            repo: BASALT_REPO,
        };
        if let Err(fail) = self.establish_other_trust(&mut t) {
            // the walk's own refusals stay what they are (a conflict between two sources is not a missing source); only
            // "nothing could vouch for these files" becomes the sentence of this operation
            if fail.coded.code == Code::UpdateNoSource {
                let mut params = serde_json::Map::new();
                params.insert("release".into(), t.release_tag.clone().into());
                params.insert(
                    "sources".into(),
                    fail.coded.params.get("sources").and_then(|v| v.as_str()).map(str::to_string).unwrap_or_else(|| fail.message.clone()).into(),
                );
                return Err(Error::refused(Code::BasaltOfficialNoSource, fail.message, params));
            }
            return Err(Error::Unsupported(fail.message));
        }
        Ok(t)
    }

    /// Fetches one file of a target into `dest` and checks it here again, whatever the downloader did: the file at `dest`
    /// is there only when its size and SHA-256 are the ones the target's trusted source published. A file that is not
    /// vouched for by a trusted source is never fetched.
    pub(crate) fn fetch_release_file(&self, f: &TargetFile, dest: &Path, sink: &dyn Progress) -> Result<()> {
        let Some(sha) = f.sha256.clone().filter(|_| f.trust.is_trusted()) else {
            return Err(Error::Unsupported(format!("Plinth has no checksum it trusts for {}, so it was not downloaded.", f.name)));
        };
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).at(parent)?;
        }
        self.dl.download(&DownloadRequest { urls: self.gh.download_urls(&f.url), dest: dest.to_path_buf(), expected_sha256: sha.clone(), expected_size: f.size }, sink)?;
        let size = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        let actual = sha256_file(dest).unwrap_or_default();
        if size != f.size || actual != sha {
            let _ = std::fs::remove_file(dest);
            return Err(Error::HashMismatch { path: dest.to_path_buf(), expected: sha, actual });
        }
        Ok(())
    }

    /// Settles where the checksums come from, strongest first (see `super::trust`): a pin, the signed engine list, and
    /// then api.github.com itself. A mirror's word does not count, and a signature that does not verify ends the walk.
    fn establish_other_trust(&self, t: &mut EngineTarget) -> std::result::Result<(), OFail> {
        if t.files.iter().all(|f| f.trust.is_trusted()) {
            return Ok(());
        }
        let mut notes: Vec<String> = Vec::new();
        let signed = self.signed_manifest();
        if signed.stops_the_walk() {
            let why = signed.summary();
            return Err(OFail::new("verify", Coded::new(Code::UpdateManifestRejected).with("detail", why.clone()), format!("{why} Plinth did not ask any other source, and nothing was downloaded.")));
        }
        match &signed.doc {
            Some(doc) => match super::trust::apply_to_files(&mut t.files, t.engine, doc) {
                Ok(0) => notes.push(format!("{} does not list {}", signed.summary(), t.files.iter().filter(|f| !f.trust.is_trusted()).map(|f| f.name.as_str()).collect::<Vec<_>>().join(", "))),
                Ok(_) => notes.push(format!("{} lists {}", signed.summary(), t.files.iter().filter(|f| f.trust == ChecksumTrust::SignedManifest).map(|f| f.name.as_str()).collect::<Vec<_>>().join(", "))),
                Err(why) => return Err(OFail::new("verify", Coded::new(Code::UpdateChecksumConflict).with("detail", why.clone()), format!("{why} Nothing was downloaded."))),
            },
            None => notes.push(signed.summary()),
        }
        notes.extend(signed.notes.iter().cloned());
        if t.files.iter().all(|f| f.trust.is_trusted()) {
            t.note = Some(join_note(t.note.clone(), notes.join("; ")));
            return Ok(());
        }
        let path = format!("/repos/{}/releases/tags/{}", t.repo, t.release_tag);
        if let Some(body) = self.gh.official_get(&path) {
            if let Some(rel) = github::parse_release(&body, "release").ok().filter(|r| r.tag_name == t.release_tag) {
                for f in t.files.iter_mut().filter(|f| !f.trust.is_trusted()) {
                    let Some(off) = rel.assets.iter().find(|x| x.name == f.name) else { continue };
                    let Some(digest) = off.sha256() else { continue };
                    if f.sha256.as_deref().is_some_and(|m| m != digest) || (f.size != 0 && off.size != 0 && f.size != off.size) {
                        return Err(OFail::new(
                            "verify",
                            Coded::new(Code::UpdateMirrorMismatch).with("name", f.name.clone()),
                            format!("The mirror gave a different checksum or size for {} than github.com does, so nothing was downloaded.", f.name),
                        ));
                    }
                    f.sha256 = Some(digest);
                    if off.size > 0 { f.size = off.size; }
                    f.trust = ChecksumTrust::GithubOfficial;
                }
            }
        }
        if t.files.iter().all(|f| f.trust.is_trusted()) {
            return Ok(());
        }
        let names: Vec<&str> = t.files.iter().filter(|f| !f.trust.is_trusted()).map(|f| f.name.as_str()).collect();
        notes.push(if self.gh.has_token() {
            "api.github.com did not answer, even with your token".to_string()
        } else {
            "api.github.com did not answer (it limits requests without a token; setting GITHUB_TOKEN to your own GitHub token raises the limit)".to_string()
        });
        let sources = notes.join("; ");
        Err(OFail::new(
            "verify",
            Coded::new(Code::UpdateNoSource).with("build", t.version.clone()).with("sources", sources.clone()),
            format!(
                "Plinth could not check the files of {} {} ({}), so nothing was downloaded. Sources asked: {sources}.",
                t.engine.label(),
                t.version,
                names.join(", ")
            ),
        ))
    }

    // ---- checking ----------------------------------------------------------------------------

    /// Is the offered build newer than `current`?
    fn offered_is_newer(&self, current: &InstalledBuild, t: &EngineTarget) -> bool {
        match t.engine {
            EngineId::Strata => crate::strata::packages::component_order(&t.version, &current.build.version) == Some(Ordering::Greater),
            EngineId::Polystrata => match release_of(current) {
                Some(r) => issues::compare_versions(&t.release_tag, &r) == Some(Ordering::Greater),
                None => false,
            },
            _ => issues::compare_versions(&t.release_tag, &current.build.version) == Some(Ordering::Greater),
        }
    }

    /// The oldest Control required by the release and by the installed engine's own manifest (the larger of the two).
    fn strata_required_control(&self, current: &InstalledBuild, t: &EngineTarget) -> std::result::Result<Option<String>, String> {
        let mut required = t.min_runtime.clone();
        if let Some(installed) = crate::strata::manifest_min_runtime_of(&current.root, &current.server_exe)? {
            let replace = match &required {
                None => true,
                Some(have) => issues::compare_versions(&installed, have) == Some(Ordering::Greater),
            };
            if replace {
                required = Some(installed);
            }
        }
        Ok(required)
    }

    /// Validates the two separate provenance questions for a same-engine-version companion repair: the installed engine
    /// archive must still be the same trusted asset recorded by the build's install manifest and offered by this release,
    /// while the newly downloaded Control bundle and helper are verified against this release's own trusted checksums.
    /// The global `check_source` rule is kept intact for the same release (and for reuse); only a strictly newer release
    /// may change the companion, and the rewritten build manifest records that newly verified companion provenance.
    fn verified_strata_repair_upstream(
        &self,
        current: &InstalledBuild,
        manifest: &crate::build_manifest::BuildManifest,
        t: &EngineTarget,
    ) -> std::result::Result<crate::build_manifest::Upstream, String> {
        if t.engine != EngineId::Strata {
            return Err(format!("{} is not a Strata release.", t.engine.label()));
        }
        manifest.check_build(EngineId::Strata, &current.build.version)?;
        if current.build.version != t.version || current.build.backend != t.backend {
            return Err(format!(
                "the installed build is Strata {} {}, not the release's {} {}.",
                current.build.version,
                current.build.backend.as_str(),
                t.version,
                t.backend.as_str()
            ));
        }
        if manifest.upstream.repo != t.repo {
            return Err(format!("its manifest records repository {}, not {}.", manifest.upstream.repo, t.repo));
        }
        if !manifest.upstream.trust.is_trusted() {
            return Err("its recorded source is not a trusted source (its checksums did not come from GitHub itself or Plinth's pins).".into());
        }
        if !t.checksum_trust().is_trusted() {
            return Err("this release's file checksums are not from a trusted source.".into());
        }
        for f in &t.files {
            let valid_sha = f.sha256.as_deref().is_some_and(plinth_core::hash::is_valid_sha256);
            if f.name.is_empty() || f.size == 0 || !f.trust.is_trusted() || !valid_sha {
                return Err(format!(
                    "the release does not give a complete trusted size and SHA-256 for {}.",
                    if f.name.is_empty() { "a file" } else { f.name.as_str() }
                ));
            }
        }
        let engine = t.files.first().ok_or_else(|| "the release lists no engine archive to compare with the installed build.".to_string())?;
        let engine_sha = engine.sha256.as_deref().unwrap_or_default();
        let recorded = manifest
            .upstream
            .assets
            .iter()
            .find(|a| a.name == engine.name)
            .ok_or_else(|| format!("its manifest does not record the engine archive {} from a trusted release.", engine.name))?;
        if recorded.size != engine.size || !recorded.sha256.eq_ignore_ascii_case(engine_sha) {
            return Err(format!(
                "the engine archive {} has changed size or SHA-256 between the installed build's release {} and release {}; the same engine version cannot silently replace the installed engine package.",
                engine.name, manifest.upstream.release_tag, t.release_tag
            ));
        }
        if manifest.upstream.release_tag == t.release_tag {
            manifest.check_source(EngineId::Strata, &t.release_tag, &t.upstream_assets())?;
        } else {
            match issues::compare_versions(&t.release_tag, &manifest.upstream.release_tag) {
                Some(Ordering::Greater) => {}
                Some(Ordering::Less) => {
                    return Err(format!(
                        "release {} is older than the installed build's release {}; Plinth does not downgrade while repairing a companion.",
                        t.release_tag, manifest.upstream.release_tag
                    ));
                }
                _ => {
                    return Err(format!(
                        "cannot establish that release {} is newer than the installed build's release {}.",
                        t.release_tag, manifest.upstream.release_tag
                    ));
                }
            }
        }
        Ok(t.upstream())
    }

    /// Is the installed Control companion (files, make_profile.py digest and the engine manifest's min_runtime) complete?
    fn strata_companion_ok(&self, current: &InstalledBuild, t: &EngineTarget) -> std::result::Result<(), String> {
        if let Err(why) = crate::build_manifest::recover_pending_record_changes(&current.root) {
            return Err(format!("an unfinished Control repair could not be recovered: {why}"));
        }
        let env = PyEnv::from_build(current).map_err(|e| e.to_string())?;
        if !env.python.is_file() {
            return Err(format!("the Python interpreter {} is missing", env.python.display()));
        }
        for need in ["serve/server.py", "tools/qwen4_split_gguf.py", "tools/iq_pack.py", "tools/strata_tokenizer.py", "tools/make_profile.py"] {
            if !env.control_dir.join(need).is_file() {
                return Err(format!("the Control folder has no {need}"));
            }
        }
        if let Some(required) = self.strata_required_control(current, t)? {
            let actual = crate::strata::build_control_version(current);
            crate::strata::check_control_requirement(&required, actual.as_deref(), "the installed Strata engine")?;
        }
        let want = t
            .files
            .iter()
            .find(|f| f.name == "make_profile.py")
            .and_then(|f| f.sha256.as_deref())
            .ok_or_else(|| "the release lists no make_profile checksum".to_string())?;
        let got = sha256_file(&env.control_dir.join("tools/make_profile.py")).map_err(|e| format!("the installed make_profile.py cannot be read: {e}"))?;
        if !got.eq_ignore_ascii_case(want) {
            return Err("the installed make_profile.py differs from the release".into());
        }
        // A Plinth-installed Control component carries a receipt. Its recorded assets must be this release's Control
        // bundle and helper, and its file-digest record must still match the folder: a legacy receipt without that
        // record cannot prove the cached tools were not changed in place, so it is repaired from the verified archive
        // instead of being accepted by name alone. Every refusal here only makes the next check repair the companion;
        // it never weakens the artifact or source checks.
        if let (Some(control), Some(helper)) = (
            t.files.iter().find(|f| f.name.starts_with("strata-control-")),
            t.files.iter().find(|f| f.name == "make_profile.py"),
        ) {
            let expected_inputs = serde_json::json!([
                {"name": control.name, "size": control.size, "sha256": control.sha256},
                {"name": helper.name, "size": helper.size, "sha256": helper.sha256},
            ]);
            let receipt_path = env.control_dir.join("component.json");
            let raw = match std::fs::read(&receipt_path) {
                Ok(raw) => raw,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    return Err("the installed Control component has no component.json receipt to verify its files".into());
                }
                Err(e) => return Err(format!("the installed Control component receipt cannot be read: {e}")),
            };
            let receipt: Value = serde_json::from_slice(&raw).map_err(|e| format!("the installed Control component receipt cannot be read: {e}"))?;
            if receipt.get("assets").is_some() && receipt.get("assets") != Some(&expected_inputs) {
                return Err("the installed Control component does not match this release's verified Control bundle".into());
            }
            let id = env.control_dir.file_name().and_then(|n| n.to_str()).unwrap_or("");
            let linux = crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux;
            if let Some(why) = strata_control_component_problem(&env.control_dir, id, &expected_inputs, want, linux) {
                return Err(format!("the installed Control component is damaged ({why})"));
            }
        }
        Ok(())
    }

    /// Same engine version already installed, but its Control companion is missing or older than the declared minimum.
    /// Only a Plinth-managed downloaded build in the library can be repaired in place; an imported build is never
    /// offered a repair that would always be refused before changing anything.
    fn strata_needs_companion_repair(&self, current: &InstalledBuild, t: &EngineTarget) -> bool {
        t.engine == EngineId::Strata
            && current.mode == InstallMode::Downloaded
            && current.root.starts_with(self.lib.engines_dir(EngineId::Strata))
            && crate::strata::packages::component_order(&t.version, &current.build.version) == Some(Ordering::Equal)
            && self.strata_companion_ok(current, t).is_err()
    }

    pub(crate) fn check_other(&self, engine: EngineId, force: bool) -> EngineUpdateInfo {
        let mut info = self.blank(engine);
        let builds = engine_build::installed_builds(&self.lib, engine);
        let current = builds.first();
        info.installed_version = current.map(|b| b.build.version.clone());
        info.installed_backend = current.map(|b| b.build.backend);
        info.installed_release = current.and_then(release_of);
        info.previous_build = active::read(&self.lib, engine).and_then(|p| p.previous);
        match self.resolve_target(engine, current, force) {
            Ok(mut t) => {
                if !t.checksum_trust().is_trusted() {
                    if let Err(failure) = self.establish_other_trust(&mut t) {
                        if matches!(failure.coded.code, Code::UpdateMirrorMismatch | Code::UpdateChecksumConflict | Code::UpdateManifestRejected) {
                            info.blocked = Some("conflict".into());
                        }
                    }
                }
                info.upstream_version = Some(t.release_tag.clone());
                info.latest_version = Some(t.version.clone());
                info.latest_release = (t.release_tag != t.version).then(|| t.release_tag.clone());
                info.release_notes_url = Some(t.notes_url.clone());
                info.published_at = t.published_at.clone();
                info.download_bytes = Some(t.download_bytes());
                info.sha256_published = t.sha256_published();
                info.checksum_trust = Some(t.checksum_trust());
                info.source = Some(t.origin);
                info.note = t.note.clone();
                info.other_gpus = t.other_gpus.clone();
                info.control_repair = current.is_some_and(|c| self.strata_needs_companion_repair(c, &t));
                info.update_available = info.control_repair || current.is_some_and(|c| self.offered_is_newer(c, &t));
                info.known_issues = issues::evaluate(&issues::all(), engine, current.map(|b| (b.build.version.as_str(), b.commit.as_deref())), Some(&t.version), t.notes.as_deref());
                if info.update_available {
                    info.derived = current.and_then(|c| self.derived_preview(c, &t));
                }
            }
            Err(e) if engine == EngineId::Basalt && plain_error(&e).contains("converter") => {
                if let Ok((r, f)) = self.gh.release_latest(BASALT_REPO, false) {
                    info.upstream_version = Some(r.tag_name.clone());
                    info.release_notes_url = Some(r.html_url);
                    info.source = Some(f.origin);
                    info.blocked = Some("converter".into());
                }
                info.problem = Some(plain_error(&e));
            }
            Err(e) => info.problem = Some(plain_error(&e)),
        }
        info
    }

    // ---- prepared files ----------------------------------------------------------------------

    /// Whether files prepared for `current` still work with the build `t` offers, from a probe of what produces them (a few
    /// hundred KB read from the release archives, nothing downloaded). `None` for an engine that has nothing to check.
    pub fn derived_preview(&self, current: &InstalledBuild, t: &EngineTarget) -> Option<DerivedCompat> {
        match t.engine {
            EngineId::Strata => Some(self.strata_preview(current, t)),
            EngineId::Polystrata => {
                let ad = crate::polystrata::PolyStrataAdapter::new(self.lib.clone());
                let prepared = ad.tokenizer_status(current).is_ok_and(|(_, s)| s.usable()) || ad.has_prepared_tokenizer_for(current);
                Some(if prepared {
                    polystrata_tokenizer_rebuild()
                } else {
                    DerivedCompat::new(CompatStatus::NothingPrepared, "tokenizer", "Nothing was converted for the installed PolyStrata build, so nothing can become unusable.")
                })
            }
            EngineId::Basalt => Some(self.basalt_preview(current, t)),
            EngineId::LlamaCpp => None,
            EngineId::Ninfer => None,
            EngineId::Kvmem => None,
        }
    }

    fn strata_preview(&self, current: &InstalledBuild, t: &EngineTarget) -> DerivedCompat {
        let ad = crate::strata::StrataAdapter::new(self.lib.clone());
        if !ad.gguf_status(current).is_ok_and(|(_, s)| s.usable()) {
            return DerivedCompat::new(CompatStatus::NothingPrepared, "gguf", "No converted Strata files exist for the installed build, so nothing can become unusable.");
        }
        let unknown = |why: String| DerivedCompat::new(CompatStatus::Unknown, "gguf", format!("Could not tell whether your converted Strata files keep working ({why}). Plinth checks again after the download and never converts by itself."));
        let Some(ctl) = t.files.iter().find(|f| f.name.starts_with("strata-control-")) else { return unknown("the release lists no control bundle".into()) };
        let env = match PyEnv::from_build(current) {
            Ok(e) => e,
            Err(e) => return unknown(e.to_string()),
        };
        let entries = match self.gh.remote_zip_entries(&ctl.url, ctl.size) {
            Ok(e) => e,
            Err(e) => return unknown(plain_error(&e)),
        };
        let mut changed = Vec::new();
        let profile = t.files.iter().find(|f| f.name == "make_profile.py").and_then(|f| f.sha256.as_ref());
        if profile.is_none() || sha256_file(&env.tools_dir().join("make_profile.py")).ok().as_ref() != profile {
            changed.push("make_profile.py");
        }
        for name in CONVERSION_TOOLS {
            let local = std::fs::read(env.tools_dir().join(name)).ok();
            let remote = entries.iter().find(|e| e.name == format!("tools/{name}") || e.name.ends_with(&format!("/tools/{name}")));
            match (local, remote) {
                (Some(l), Some(r)) if remote_zip::crc32(&l) == r.crc32 && l.len() as u64 == r.size => {}
                _ => changed.push(*name),
            }
        }
        if changed.is_empty() {
            DerivedCompat::new(CompatStatus::Compatible, "gguf", "The conversion tools in the new control bundle are the same files that made your converted Strata files, so they keep working.")
        } else {
            DerivedCompat::new(
                CompatStatus::NeedsConversion,
                "gguf",
                format!(
                    "The new control bundle changes the conversion tools ({}), so your converted Strata files (about 25 GB) would have to be made again, which takes about an hour. Plinth never does that by itself: a model keeps using the old build until you convert.",
                    changed.join(", ")
                ),
            )
        }
    }

    fn basalt_preview(&self, current: &InstalledBuild, t: &EngineTarget) -> DerivedCompat {
        if let Some(g) = crate::basalt::pinned_layer_groups_problem(&t.version) {
            return cannot_run_compat(&t.version, g);
        }
        let ad = crate::basalt::BasaltAdapter::new(self.lib.clone());
        let Ok((dir, st)) = ad.pack_status(current) else {
            return DerivedCompat::new(CompatStatus::NothingPrepared, "pack", "No converted Basalt pack exists for the installed build, so nothing can become unusable.");
        };
        let Some(pack) = st.usable().then(|| crate::basalt::find_pack(&dir)).flatten() else {
            return DerivedCompat::new(CompatStatus::NothingPrepared, "pack", "No converted Basalt pack exists for the installed build, so nothing can become unusable.");
        };
        // A pack belongs to the Basalt version that made it, whatever its header says (v0.7.0 refuses the pack v0.6.2 made, both are format 2).
        if current.build.version != t.version {
            return pack_made_by_compat(&current.build.version, &t.version);
        }
        let unknown = |why: String| DerivedCompat::new(CompatStatus::Unknown, "pack", format!("Could not tell whether your converted Basalt pack keeps working ({why}). Plinth checks again after the download and never converts by itself."));
        let Some(pack_version) = crate::basalt::pack_format_version(&pack) else { return unknown("its header cannot be read".into()) };
        let file = t.engine_file();
        let entries = match self.gh.remote_zip_entries(&file.url, file.size) {
            Ok(e) => e,
            Err(e) => return unknown(plain_error(&e)),
        };
        let Some(entry) = entries.iter().find(|e| e.name.ends_with("/tools/model_file.py") || e.name == "tools/model_file.py") else { return unknown("the release has no tools/model_file.py".into()) };
        let release_formats = match self.gh.remote_zip_read(&file.url, entry).ok().and_then(|b| crate::basalt::format_versions_in(&String::from_utf8_lossy(&b))) {
            Some(v) => v,
            None => return unknown("the format version in the release's model_file.py cannot be read".into()),
        };
        pack_compat(pack_version, release_formats)
    }

    // ---- the update --------------------------------------------------------------------------

    pub(crate) fn update_other(&self, engine: EngineId, opts: &UpdateOptions, sink: &dyn Progress, switch: &mut Option<active::BasaltSwitch>) -> Result<UpdateReport> {
        let t0 = Instant::now();
        let installed = engine_build::installed_builds(&self.lib, engine);
        let current = installed.first().cloned().ok_or(Error::NoBuild { engine: engine.label().into() })?;
        let from = current.build.version.clone();
        step(sink, "lookup", "asking GitHub for the release");
        let mut target = match self.resolve_target(engine, Some(&current), opts.force_refresh) {
            Ok(t) => t,
            Err(e) => return Ok(self.failed_other(&current, None, OFail::new("lookup", Coded::new(Code::UpdateLookupFailed).with("detail", plain_error(&e)), format!("Could not find the new build: {}", plain_error(&e))), t0, None)),
        };
        if let Some(to) = opts.to.as_deref() {
            if to != target.version && to != target.release_tag {
                return Err(Error::Unsupported(format!("{} is updated to the latest release only ({}).", engine.label(), target.version)));
            }
        }
        let same_version = target.engine == EngineId::Strata
            && crate::strata::packages::component_order(&target.version, &current.build.version) == Some(Ordering::Equal);
        let needs_repair = same_version && self.strata_needs_companion_repair(&current, &target);
        if !self.offered_is_newer(&current, &target) && !needs_repair {
            return Ok(UpdateReport {
                engine,
                outcome: UpdateOutcome::AlreadyLatest,
                from: Some(from.clone()),
                to: Some(target.version.clone()),
                backend: Some(current.build.backend),
                active_version: Some(from.clone()),
                previous_build: active::read(&self.lib, engine).and_then(|p| p.previous),
                message: format!("{} {from} is already the newest build ({}).", engine.label(), target.release_tag),
                result: Coded::new(Code::UpdateAlreadyLatest).with("engine", engine.label()).with("from", from.clone()).with("tag", target.release_tag.clone()),
                failed_step: None,
                smoke: None,
                downloaded_bytes: 0,
                metadata_via: Some(target.metadata_via.clone()),
                checksum_trust: None,
                pruned: vec![],
                reclaimed_bytes: 0,
                derived: None,
                log_dir: None,
                elapsed_ms: t0.elapsed().as_millis() as u64,
            });
        }
        if opts.engine_running || (!opts.allow_running_exe && crate::update::apply::exe_in_use(&current.server_exe)) {
            return Err(Error::AlreadyRunning { id: format!("{} {}", engine.label(), current.build.version) });
        }
        // The checksums first: a build already in the library is reused only against checksums nobody but GitHub or Plinth could give.
        step(sink, "verify", "getting the checksums from GitHub itself");
        if let Err(f) = self.establish_other_trust(&mut target) {
            return Ok(self.failed_other(&current, Some(&target), f, t0, None));
        }
        if needs_repair {
            return self.repair_strata_companion(&current, &target, opts, sink, t0);
        }
        // The wanted build is already in the library (an update that was gone back from). Nothing in it is started, and no
        // script of it is run, before its files have been checked against the manifest the trusted install wrote and the manifest
        // against this release. A build that does not check out is not reused: the release is installed again from the verified
        // download, beside it. A folder that was put there by hand is no update target at all, whatever its version says.
        if let Some(existing) = installed.iter().find(|b| b.root != current.root && is_target_build(b, &target)) {
            step(sink, "verify", format!("checking the files of {} against its install manifest", active::dir_name(existing)));
            match self.reusable(existing, &target) {
                Ok(()) => return Ok(self.switch_to_existing(&current, existing, &target, opts, t0, switch)),
                Err(why) => step(sink, "verify", format!("{} is not reused ({why}); the release is installed again", active::dir_name(existing))),
            }
        }
        if let Some(f) = self.hand_made_at_target(&target) {
            return Ok(self.failed_other(&current, Some(&target), f, t0, None));
        }
        let total = target.download_bytes();
        if total > opts.max_download_bytes {
            return Err(Error::Unsupported(format!("This update is a {} download, above the {} limit, so Plinth did not start it.", gb(total), gb(opts.max_download_bytes))));
        }
        let log_dir = self.lib.root().join("updates").join(format!("{}-{}-{}", crate::library::utc_compact(SystemTime::now()), engine.as_str(), target.version));
        std::fs::create_dir_all(&log_dir).at(&log_dir)?;
        let result = self.run_update_other(&current, &target, opts, sink, &log_dir, switch);
        let mut report = match result {
            Ok(mut r) => {
                r.elapsed_ms = t0.elapsed().as_millis() as u64;
                r.log_dir = Some(log_dir.clone());
                r
            }
            Err(UpdateOtherError::Cancelled) => return Err(Error::Cancelled),
            Err(UpdateOtherError::Fail(f)) => self.failed_other(&current, Some(&target), f, t0, Some(log_dir.clone())),
        };
        report.log_dir = Some(log_dir.clone());
        let _ = std::fs::write(log_dir.join("report.json"), serde_json::to_vec_pretty(&report).unwrap_or_default());
        Ok(report)
    }

    /// Same engine version already in the library, but its Control companion is missing, older than the engine manifest's
    /// `min_runtime` or carries another `make_profile.py`: install the release's Control component and update only the
    /// build's Control references and install manifest. Engine files, the old Control folder and the previous build are kept.
    /// Repeating the update after a successful repair is a no-op (`AlreadyLatest`).
    fn repair_strata_companion(&self, current: &InstalledBuild, t: &EngineTarget, opts: &UpdateOptions, sink: &dyn Progress, t0: Instant) -> Result<UpdateReport> {
        let fail = |f: OFail, log: Option<PathBuf>| self.failed_other(current, Some(t), f, t0, log);
        if current.mode != InstallMode::Downloaded || !current.root.starts_with(self.lib.engines_dir(EngineId::Strata)) {
            return Ok(fail(
                OFail::new(
                    "verify",
                    Coded::new(Code::UpdateVerifyFailed).with("name", "control"),
                    format!(
                        "Strata {} is not a Plinth-managed downloaded build, so Plinth cannot repair its Control companion in place; nothing was changed.",
                        current.build.version
                    ),
                ),
                None,
            ));
        }
        let manifest = match crate::build_manifest::verify(&current.root) {
            Ok(m) => m,
            Err(why) => {
                return Ok(fail(
                    OFail::new(
                        "verify",
                        Coded::new(Code::UpdateVerifyFailed).with("name", "control"),
                        format!("The installed Strata {} build cannot be repaired in place: {why} Nothing was changed.", current.build.version),
                    ),
                    None,
                ))
            }
        };
        if current.build.version != t.version || current.build.backend != t.backend {
            return Ok(fail(
                OFail::new(
                    "verify",
                    Coded::new(Code::UpdateVerifyFailed).with("name", "control"),
                    format!(
                        "Strata {} cannot be repaired from release {} ({} {}); nothing was changed.",
                        current.build.version,
                        t.release_tag,
                        t.version,
                        t.backend.label()
                    ),
                ),
                None,
            ));
        }
        let repair_upstream = match self.verified_strata_repair_upstream(current, &manifest, t) {
            Ok(upstream) => upstream,
            Err(why) => {
                return Ok(fail(
                    OFail::new(
                        "verify",
                        Coded::new(Code::UpdateVerifyFailed).with("name", "control"),
                        format!(
                            "The installed Strata {} build cannot be repaired from release {}: {why} Nothing was changed.",
                            current.build.version, t.release_tag
                        ),
                    ),
                    None,
                ));
            }
        };
        let Some(ci) = t.files.iter().position(|f| f.name.starts_with("strata-control-")) else {
            return Ok(fail(OFail::new("lookup", Coded::new(Code::UpdateLookupFailed).with("detail", "the release lists no control bundle"), "The Strata release lists no Control bundle to repair the installed build with. Nothing was changed."), None));
        };
        let Some(mi) = t.files.iter().position(|f| f.name == "make_profile.py") else {
            return Ok(fail(OFail::new("lookup", Coded::new(Code::UpdateLookupFailed).with("detail", "the release lists no make_profile helper"), "The Strata release lists no make_profile.py to repair the installed build with. Nothing was changed."), None));
        };
        let needed_bytes = t.files[ci].size.saturating_add(t.files[mi].size);
        if needed_bytes > opts.max_download_bytes {
            return Err(Error::Unsupported(format!(
                "Repairing the Strata {} Control companion is a {} download, above the {} limit, so Plinth did not start it.",
                current.build.version,
                gb(needed_bytes),
                gb(opts.max_download_bytes)
            )));
        }
        let log_dir = self.lib.root().join("updates").join(format!(
            "{}-{}-control-repair",
            crate::library::utc_compact(SystemTime::now()),
            EngineId::Strata.as_str()
        ));
        std::fs::create_dir_all(&log_dir).at(&log_dir)?;
        let budget = self.budget()?;
        if let Some(b) = &budget {
            if let Err(e) = b.check(&format!("repair Strata {} Control companion", current.build.version), needed_bytes) {
                return Ok(fail(OFail::new("download", e.coded(), e.to_string()), Some(log_dir)));
            }
        }
        let mut downloaded = 0u64;
        let mut paths: Vec<PathBuf> = Vec::new();
        for idx in [ci, mi] {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let f = &t.files[idx];
            let path = self.lib.downloads_dir().join(&f.name);
            let sha = f.sha256.clone().unwrap_or_default();
            step(sink, "download", format!("{} ({}) [Control repair]", f.name, gb(f.size)));
            match self.dl.download(&DownloadRequest { urls: self.gh.download_urls(&f.url), dest: path.clone(), expected_sha256: sha.clone(), expected_size: f.size }, sink) {
                Ok(()) => {}
                Err(Error::Cancelled) => return Err(Error::Cancelled),
                Err(Error::HashMismatch { .. }) => {
                    let _ = std::fs::remove_file(&path);
                    return Ok(fail(
                        OFail::new("download", Coded::new(Code::UpdateDownloadDamaged).with("name", f.name.clone()), format!("The downloaded file {} did not match the checksum (it was damaged or changed on the way), so it was thrown away.", f.name)),
                        Some(log_dir),
                    ));
                }
                Err(e) => {
                    return Ok(fail(
                        OFail::new("download", Coded::new(Code::UpdateDownloadFailed).with("name", f.name.clone()).with("detail", plain_error(&e)), format!("Downloading {} failed: {}", f.name, plain_error(&e))),
                        Some(log_dir),
                    ))
                }
            }
            step(sink, "verify", format!("checking {}", f.name));
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if size != f.size || sha256_file(&path).unwrap_or_default() != sha {
                let _ = std::fs::remove_file(&path);
                return Ok(fail(
                    OFail::new("verify", Coded::new(Code::UpdateVerifyFailed).with("name", f.name.clone()), format!("The downloaded file {} failed the check against the checksum, so it was thrown away.", f.name)),
                    Some(log_dir),
                ));
            }
            downloaded += size;
            paths.push(path);
        }
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let (ctl_dir, _ctl_id) = match self.ensure_strata_control(t, ci, mi, &paths[0], &paths[1], budget.as_ref(), sink) {
            Ok(x) => x,
            Err(f) => return Ok(fail(f, Some(log_dir))),
        };
        let required = match self.strata_required_control(current, t) {
            Ok(r) => r,
            Err(why) => {
                return Ok(fail(
                    OFail::new("verify", Coded::new(Code::UpdateVerifyFailed).with("name", "control"), format!("Cannot read the installed Strata engine requirement: {why}. Nothing was changed.")),
                    Some(log_dir),
                ))
            }
        };
        if let Err(f) = self.check_strata_control(t, &ctl_dir, required.as_deref(), &format!("Strata {} ({})", current.build.version, crate::strata::package_shape_of(&current.root, &current.server_exe).label())) {
            return Ok(fail(f, Some(log_dir)));
        }
        // Smoke the repaired view before rewriting any record, so a bad Control bundle leaves the existing references intact.
        let mut updated = current.clone();
        updated.components.insert("python".into(), crate::install::control_python(&ctl_dir));
        updated.components.insert("control_dir".into(), ctl_dir.clone());
        updated.components.insert("release_json".into(), ctl_dir.join("BUNDLE.json"));
        step(sink, "smoke_test", format!("starting Strata {} with the repaired Control bundle", current.build.version));
        let mut smoke = self.smoke_other(&updated, t, &log_dir.join("smoke"));
        force_smoke_failure(opts, &mut smoke);
        if !smoke.passed {
            let why = smoke.failure.clone().unwrap_or_else(|| "it did not pass".into());
            return Ok(fail(
                OFail { step: "smoke_test", message: format!("The repaired Strata {} Control bundle did not pass the start-up test. {why}", current.build.version), coded: Coded::new(Code::UpdateSmokeFailed).with("build", current.build.version.clone()).with("detail", why), smoke: Some(smoke) },
                Some(log_dir),
            ));
        }
        let _lock = match engine_build::lock_destination(&self.lib, EngineId::Strata, &active::dir_name(current)) {
            Ok(l) => l,
            Err(e) => {
                return Ok(fail(
                    OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The build record could not be locked for the Control repair: {e}.")),
                    Some(log_dir),
                ))
            }
        };
        let updates = [
            ("python", crate::install::control_python(&ctl_dir)),
            ("control_dir", ctl_dir.clone()),
            ("release_json", ctl_dir.join("BUNDLE.json")),
        ];
        let new_engine_json = match engine_build::rewritten_library_components(&current.root, self.lib.root(), &updates) {
            Ok(bytes) => bytes,
            Err(e) => {
                return Ok(fail(
                    OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The build record could not point at the repaired Control bundle: {e}.")),
                    Some(log_dir),
                ))
            }
        };
        // Preserve the old conversion identity when the new Control's conversion tools are byte-identical to the old
        // build's, as a normal upgrade does; if the tools differ, remove any previous identity so the new control's
        // version is the cache key.
        let identity_bytes = self
            .strata_identity_version(current, &ctl_dir)
            .map(|old_version| serde_json::to_vec_pretty(&serde_json::json!({ "control_version": old_version })).unwrap_or_default());
        let mut record_changes = BTreeMap::new();
        record_changes.insert("engine.json".to_string(), Some(new_engine_json.clone()));
        record_changes.insert(IDENTITY_FILE.to_string(), identity_bytes.clone());
        let manifest_bytes = match crate::build_manifest::render_with_changes(&current.root, EngineId::Strata, &manifest.version, repair_upstream.clone(), &record_changes) {
            Ok(bytes) => bytes,
            Err(e) => {
                return Ok(fail(
                    OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The build manifest could not be rewritten after the Control repair: {e}.")),
                    Some(log_dir),
                ))
            }
        };
        let changes = vec![
            (IDENTITY_FILE.to_string(), identity_bytes),
            ("engine.json".to_string(), Some(new_engine_json)),
            (crate::build_manifest::MANIFEST_FILE.to_string(), Some(manifest_bytes)),
        ];
        let interrupt_before = if opts.test_interrupt_repair_before_engine_json {
            Some("engine.json")
        } else if opts.test_interrupt_repair_before_manifest {
            Some(crate::build_manifest::MANIFEST_FILE)
        } else {
            None
        };
        if let Err(e) = crate::build_manifest::commit_record_changes_until(&current.root, &changes, interrupt_before) {
            return Ok(fail(
                OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The build records could not be rewritten after the Control repair: {e}.")),
                Some(log_dir),
            ));
        }
        let rewritten = engine_build::installed_from(&current.root).unwrap_or_else(|| updated.clone());
        let _ = crate::caps::record_build(&self.lib, &rewritten);
        for p in &paths {
            let _ = std::fs::remove_file(p);
        }
        let new_ctl_version = control::control_version_from_release(&ctl_dir.join("BUNDLE.json")).unwrap_or_else(|| "unknown".into());
        Ok(UpdateReport {
            engine: EngineId::Strata,
            outcome: UpdateOutcome::Updated,
            from: Some(current.build.version.clone()),
            to: Some(t.version.clone()),
            backend: Some(current.build.backend),
            active_version: Some(current.build.version.clone()),
            previous_build: active::read(&self.lib, EngineId::Strata).and_then(|p| p.previous),
            message: format!(
                "Strata {} was already installed, but its Control companion did not meet this release; Plinth installed Control {new_ctl_version} and updated the build's Control references without replacing its engine folder. The build remains active and your previous build is kept.",
                current.build.version
            ),
            result: Coded::new(Code::UpdateUpdated)
                .with("engine", "Strata")
                .with("from", current.build.version.clone())
                .with("to", t.version.clone())
                .with("with_model", false)
                .with("removed", 0)
                .with("reclaimed", 0u64)
                .with("unverified", false),
            failed_step: None,
            smoke: Some(smoke),
            downloaded_bytes: downloaded,
            metadata_via: Some(t.metadata_via.clone()),
            checksum_trust: Some(t.checksum_trust()),
            pruned: vec![],
            reclaimed_bytes: 0,
            derived: None,
            log_dir: Some(log_dir),
            elapsed_ms: t0.elapsed().as_millis() as u64,
        })
    }

    fn select_update_build(&self, engine: EngineId, new: &str, old: &str, note: &str,
        switch: &mut Option<active::BasaltSwitch>) -> crate::error::Result<()> {
        if engine == EngineId::Basalt {
            *switch = Some(active::BasaltSwitch::select(&self.lib, new, old, note)?);
            return Ok(());
        }
        let pointer = active::write(&self.lib, engine, new, Some(old), note)?;
        if engine == EngineId::Polystrata {
            *self.polystrata_switch.lock().unwrap() = Some(pointer);
        }
        Ok(())
    }

    /// Undo this job's switch only while it still owns the selection. The desktop
    /// uses a fresh updater per job and separately checks the live process owner.
    pub fn restore_polystrata_switch(&self, old: &active::ActivePointer, note: &str) -> crate::error::Result<active::ActivePointer> {
        let expected = self.polystrata_switch.lock().unwrap().take()
            .ok_or_else(|| crate::error::Error::Unsupported("no PolyStrata switch to restore".into()))?;
        active::restore_polystrata(&self.lib, &expected, old, note)
    }

    /// The build `target` offers is already in the library: it is tested again and made active, nothing is downloaded.
    fn switch_to_existing(&self, current: &InstalledBuild, existing: &InstalledBuild, target: &EngineTarget, opts: &UpdateOptions, t0: Instant, switch: &mut Option<active::BasaltSwitch>) -> UpdateReport {
        let engine = current.build.engine;
        let from = current.build.version.clone();
        let to = existing.build.version.clone();
        let log_dir = self.lib.root().join("updates").join(format!("{}-{}-{}", crate::library::utc_compact(SystemTime::now()), engine.as_str(), to));
        let _ = std::fs::create_dir_all(&log_dir);
        let mut smoke = self.smoke_other(existing, target, &log_dir.join("smoke"));
        force_smoke_failure(opts, &mut smoke);
        if !smoke.passed {
            let why = smoke.failure.clone().unwrap_or_else(|| "it did not pass".into());
            let f = OFail { step: "smoke_test", message: format!("The build {to} did not pass the start-up test. {why}"), coded: Coded::new(Code::UpdateSmokeFailed).with("build", to.clone()).with("detail", why), smoke: Some(smoke) };
            return self.failed_other(current, Some(target), f, t0, Some(log_dir));
        }
        let _ = crate::caps::record_build(&self.lib, existing);
        let (new_dir, old_dir) = (active::dir_name(existing), active::dir_name(current));
        if let Err(e) = self.select_update_build(engine, &new_dir, &old_dir, &format!("update {from} -> {to} (already in the library)"), switch) {
            let f = OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The active build could not be changed: {e}."));
            return self.failed_other(current, Some(target), f, t0, Some(log_dir));
        }
        let derived = self.derived_after(current, existing, target);
        UpdateReport {
            engine,
            outcome: UpdateOutcome::SwitchedToExisting,
            from: Some(from.clone()),
            to: Some(to.clone()),
            backend: Some(existing.build.backend),
            active_version: Some(to.clone()),
            previous_build: Some(old_dir),
            message: format!("{} {to} was already in the library; it passed the start-up test and is now active. {from} is kept.", engine.label()),
            result: Coded::new(Code::UpdateSwitched).with("engine", engine.label()).with("to", to).with("from", from).with("removed", 0).with("reclaimed", 0u64),
            failed_step: None,
            smoke: Some(smoke),
            downloaded_bytes: 0,
            metadata_via: Some(target.metadata_via.clone()),
            checksum_trust: None,
            pruned: vec![],
            reclaimed_bytes: 0,
            derived,
            log_dir: Some(log_dir),
            elapsed_ms: t0.elapsed().as_millis() as u64,
        }
    }

    fn failed_other(&self, current: &InstalledBuild, target: Option<&EngineTarget>, f: OFail, t0: Instant, log_dir: Option<PathBuf>) -> UpdateReport {
        let engine = current.build.engine;
        let old = current.build.version.clone();
        UpdateReport {
            engine,
            outcome: UpdateOutcome::Failed,
            from: Some(old.clone()),
            to: target.map(|t| t.version.clone()),
            backend: Some(current.build.backend),
            active_version: Some(old.clone()),
            previous_build: active::read(&self.lib, engine).and_then(|p| p.previous),
            message: format!("{} Your current {} {old} is still active and unchanged.", f.message, engine.label()),
            result: f.coded,
            failed_step: Some(f.step.into()),
            smoke: f.smoke,
            downloaded_bytes: 0,
            metadata_via: target.map(|t| t.metadata_via.clone()),
            checksum_trust: target.map(|t| t.checksum_trust()),
            pruned: vec![],
            reclaimed_bytes: 0,
            derived: None,
            log_dir,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        }
    }

    fn run_update_other(&self, current: &InstalledBuild, target: &EngineTarget, opts: &UpdateOptions, sink: &dyn Progress, log_dir: &Path, switch: &mut Option<active::BasaltSwitch>) -> std::result::Result<UpdateReport, UpdateOtherError> {
        let engine = target.engine;
        let cancelled = || sink.cancelled();
        let from = current.build.version.clone();
        let old_dir = active::dir_name(current);
        let total = target.download_bytes();
        std::fs::create_dir_all(self.lib.root()).map_err(|e| OFail::new("download", Coded::new(Code::UpdateLibraryUnusable).with("detail", e.to_string()), format!("The library folder cannot be used: {e}.")))?;
        let free = fs4::available_space(self.lib.root()).unwrap_or(u64::MAX);
        let need = total.saturating_mul(2) + (400 << 20);
        if free < need {
            return Err(OFail::new("download", Coded::new(Code::UpdateNoSpace).with("needed", need).with("free", free), format!("There is not enough free disk space for the update: {} needed, {} free on the library drive.", gb(need), gb(free))).into());
        }
        let budget = self.budget().map_err(|e| OFail::new("download", e.coded(), e.to_string()))?;
        if let Some(b) = &budget {
            if let Err(e) = b.check(&format!("update {} to {}", engine.label(), target.version), total.saturating_mul(2)) {
                return Err(OFail::new("download", e.coded(), e.to_string()).into());
            }
        }
        let parent = self.lib.engines_dir(engine);
        std::fs::create_dir_all(&parent).at(&parent).map_err(|e| OFail::new("unpack", Coded::new(Code::UpdateLibraryUnusable).with("detail", e.to_string()), e.to_string()))?;
        let to_ref = BuildRef { engine, version: String::new(), backend: target.backend };
        // downloads, each checked here again whatever the downloader did
        let mut downloaded = 0u64;
        let mut paths: Vec<PathBuf> = Vec::new();
        for f in &target.files {
            if cancelled() {
                return Err(UpdateOtherError::Cancelled);
            }
            let path = self.lib.downloads_dir().join(&f.name);
            let sha = f.sha256.clone().unwrap_or_default();
            step(sink, "download", format!("{} ({})", f.name, gb(f.size)));
            match self.dl.download(&DownloadRequest { urls: self.gh.download_urls(&f.url), dest: path.clone(), expected_sha256: sha.clone(), expected_size: f.size }, sink) {
                Ok(()) => {}
                Err(Error::Cancelled) => return Err(UpdateOtherError::Cancelled),
                Err(Error::HashMismatch { .. }) => {
                    let _ = std::fs::remove_file(&path);
                    return Err(OFail::new("download", Coded::new(Code::UpdateDownloadDamaged).with("name", f.name.clone()), format!("The downloaded file {} did not match the checksum (it was damaged or changed on the way), so it was thrown away.", f.name)).into());
                }
                Err(e) => return Err(OFail::new("download", Coded::new(Code::UpdateDownloadFailed).with("name", f.name.clone()).with("detail", plain_error(&e)), format!("Downloading {} failed: {}", f.name, plain_error(&e))).into()),
            }
            step(sink, "verify", format!("checking {}", f.name));
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            if size != f.size || sha256_file(&path).unwrap_or_default() != sha {
                let _ = std::fs::remove_file(&path);
                return Err(OFail::new("verify", Coded::new(Code::UpdateVerifyFailed).with("name", f.name.clone()), format!("The downloaded file {} failed the check against the checksum, so it was thrown away.", f.name)).into());
            }
            downloaded += size;
            paths.push(path);
        }
        if cancelled() {
            return Err(UpdateOtherError::Cancelled);
        }
        // unpack beside the old build
        let staging = parent.join(format!(".installing-{}", crate::library::utc_compact(SystemTime::now())));
        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        std::fs::create_dir_all(&staging).map_err(|e| OFail::new("unpack", Coded::new(Code::UpdateStagingFailed).path("path", &staging).with("detail", e.to_string()), format!("Could not create {}: {e}.", staging.display())))?;
        let cleanup = |staging: &Path| {
            let _ = std::fs::remove_dir_all(staging);
        };
        let built = match engine {
            EngineId::Strata => self.assemble_strata(current, target, &paths, &staging, budget.as_ref(), sink),
            EngineId::Polystrata => self.assemble_poly(current, target, &paths, &staging, budget.as_ref(), sink),
            _ => self.assemble_basalt(current, target, &paths, &staging, budget.as_ref(), sink),
        };
        let (meta, mut derived) = match built {
            Ok(x) => x,
            Err(f) => {
                cleanup(&staging);
                return Err(f.into());
            }
        };
        let to_ref = BuildRef { version: meta.build.version.clone(), ..to_ref };
        let dest = self.lib.build_dir(engine, &to_ref.dir_name());
        // A folder of this name that is Plinth's own earlier install of this release, and did not check out above, is set aside
        // when the new build goes in (and removed once it is active). Any other folder of this name is left alone and refused.
        let replaces = if dest.exists() {
            let own = engine_build::installed_from(&dest).is_some_and(|b| is_target_build(&b, target));
            if !own {
                cleanup(&staging);
                return Err(Self::hand_made_fail(&to_ref.dir_name()).into());
            }
            Some(dest.with_file_name(format!(".replaced-{}-{}", crate::library::utc_compact(SystemTime::now()), to_ref.dir_name())))
        } else {
            None
        };
        if let Err(e) = engine_build::write_engine_json(&staging, &meta, InstallMode::Downloaded, true) {
            cleanup(&staging);
            return Err(OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The new build could not be recorded: {e}.")).into());
        }
        let staged = match engine_build::installed_from(&staging) {
            Some(b) => b,
            None => {
                cleanup(&staging);
                return Err(OFail::new("unpack", Coded::new(Code::UpdateNoServer).with("file", meta.server_exe_rel.to_string_lossy().to_string()), format!("The download does not contain {}.", meta.server_exe_rel.display())).into());
            }
        };
        // the prepared files again, now with the new build in hand (it is the answer that counts)
        if let Some(d) = self.derived_after(current, &staged, target) {
            derived = Some(d);
        }
        let record = UpdateRecord {
            engine,
            version: meta.build.version.clone(),
            release_tag: target.release_tag.clone(),
            files: target.files.clone(),
            metadata_via: target.metadata_via.clone(),
            installed_at: crate::library::utc_iso(SystemTime::now()),
            derived: derived.clone(),
        };
        let _ = std::fs::write(staging.join(UPDATE_RECORD), serde_json::to_vec_pretty(&record).unwrap_or_default());
        // the components of the new build have to be the ones of its own release (Basalt: its own converter), checked before anything runs
        if engine == EngineId::Basalt {
            if let Err(why) = self.check_basalt_components(&staged, target) {
                cleanup(&staging);
                return Err(OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", why.clone()), format!("The new build does not match its components, so Plinth did not switch to it: {why}")).into());
            }
        }
        // what was unpacked and where it came from, recorded before anything in the folder is run
        if let Err(e) = crate::build_manifest::write(&staging, engine, &meta.build.version, target.upstream()) {
            cleanup(&staging);
            return Err(OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The new build could not be recorded: {e}.")).into());
        }
        // what the new build can do, found out and recorded beside the start-up test, before the switch (a failure here never fails the update)
        let _ = crate::caps::record_build(&self.lib, &staged);
        if cancelled() {
            cleanup(&staging);
            return Err(UpdateOtherError::Cancelled);
        }
        // start-up test, from the new folder
        step(sink, "smoke_test", format!("starting {} {} to check it", engine.label(), target.version));
        let mut smoke_report = self.smoke_other(&staged, target, &log_dir.join("smoke"));
        force_smoke_failure(opts, &mut smoke_report);
        if !smoke_report.passed {
            let why = smoke_report.failure.clone().unwrap_or_else(|| "it did not pass".into());
            cleanup(&staging);
            return Err(OFail { step: "smoke_test", message: format!("The new build {} did not pass the start-up test. {why}", target.version), coded: Coded::new(Code::UpdateSmokeFailed).with("build", target.version.clone()).with("detail", why), smoke: Some(smoke_report) }.into());
        }
        // switch
        step(sink, "switch", format!("making {} the active build", to_ref.dir_name()));
        if let Some(aside) = &replaces {
            if let Err(e) = rename_with_retry(&dest, aside) {
                cleanup(&staging);
                return Err(OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The earlier folder {} could not be set aside: {e}.", to_ref.dir_name())).into());
            }
        }
        if let Err(e) = rename_with_retry(&staging, &dest) {
            cleanup(&staging);
            if let Some(aside) = &replaces {
                let _ = rename_with_retry(aside, &dest);
            }
            return Err(OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The new build could not be put in place: {e}.")).into());
        }
        let new_dir = to_ref.dir_name();
        let note = format!("update {from} -> {}", target.version);
        if let Err(e) = self.select_update_build(engine, &new_dir, &old_dir, &note, switch) {
            return Err(OFail::new("switch", Coded::new(Code::UpdateSwitchFailed).with("detail", e.to_string()), format!("The active build could not be changed: {e}.")).into());
        }
        if let Some(aside) = &replaces {
            let _ = std::fs::remove_dir_all(aside);
        }
        for p in &paths {
            let _ = std::fs::remove_file(p);
        }
        let kept = match derived.as_ref().map(|d| d.status) {
            Some(CompatStatus::NeedsConversion | CompatStatus::NeedsConversionRequant) => format!(" Your converted files do not work with it, so a model keeps using {from} until you convert."),
            _ => String::new(),
        };
        Ok(UpdateReport {
            engine,
            outcome: UpdateOutcome::Updated,
            from: Some(from.clone()),
            to: Some(meta.build.version.clone()),
            backend: Some(target.backend),
            active_version: Some(meta.build.version.clone()),
            previous_build: Some(old_dir),
            message: format!("{} is now {} (release {}; was {from}). It passed the start-up test (version and files; no model was loaded). {from} is kept; `rollback` switches back.{kept}", engine.label(), meta.build.version, target.release_tag),
            result: Coded::new(Code::UpdateUpdated)
                .with("engine", engine.label())
                .with("from", from)
                .with("to", meta.build.version.clone())
                .with("with_model", false)
                .with("removed", 0)
                .with("reclaimed", 0u64)
                .with("unverified", false),
            failed_step: None,
            smoke: Some(smoke_report),
            downloaded_bytes: downloaded,
            metadata_via: Some(target.metadata_via.clone()),
            checksum_trust: Some(target.checksum_trust()),
            pruned: vec![],
            reclaimed_bytes: 0,
            derived,
            log_dir: None,
            elapsed_ms: 0,
        })
    }

    // ---- assembling the new build -----------------------------------------------------------------

    fn unpack_error(name: &str, e: impl std::fmt::Display) -> OFail {
        OFail::new("unpack", Coded::new(Code::UpdateUnpackFailed).with("name", name.to_string()).with("detail", e.to_string()), format!("The file {name} could not be unpacked: {e}."))
    }

    /// Unpacks a verified Control bundle plus its verified `make_profile.py` into a new, private partial folder, records
    /// every unpacked file's digest in the component receipt, and verifies the whole component before it is published.
    /// Never writes into an existing component folder.
    fn extract_strata_control_into(
        &self,
        t: &EngineTarget,
        ci: usize,
        mi: usize,
        ctl_archive: &Path,
        mp_archive: &Path,
        budget: Option<&plinth_runtime::budget::Budget>,
        sink: &dyn Progress,
        component_id: &str,
        dest: &Path,
        inputs: &Value,
        mp_sha: &str,
        linux: bool,
    ) -> std::result::Result<(), OFail> {
        let ctl_name = &t.files[ci].name;
        let want_ctl = t.files[ci].sha256.as_deref().unwrap_or_default();
        if !plinth_core::hash::is_valid_sha256(mp_sha)
            || !plinth_core::hash::is_valid_sha256(want_ctl)
            || sha256_file(ctl_archive).unwrap_or_default() != want_ctl
            || sha256_file(mp_archive).unwrap_or_default() != mp_sha
        {
            return Err(Self::unpack_error(ctl_name, "the downloaded Control archive or profile helper no longer matches its trusted checksum"));
        }
        step(sink, "unpack", ctl_name.clone());
        if linux {
            extract::extract_tar_gz(ctl_archive, dest, "unpack strata-control", sink, budget).map_err(|e| Self::unpack_error(ctl_name, e))?;
        } else {
            extract::extract_zip(ctl_archive, dest, &|n| Some(PathBuf::from(n)), "unpack strata-control", sink, budget).map_err(|e| Self::unpack_error(ctl_name, e))?;
        }
        let root_canon = std::fs::canonicalize(dest).map_err(|e| Self::unpack_error(ctl_name, e))?;
        let python_need = if linux { "python/bin/python" } else { "python/python.exe" };
        for need in [python_need, "serve/server.py", "tools/qwen4_split_gguf.py", "tools/iq_pack.py", "tools/strata_tokenizer.py", "BUNDLE.json"] {
            if !control_component_path_usable(&root_canon, &dest.join(need)) {
                return Err(Self::unpack_error(ctl_name, format!("the bundle has no usable {need}")));
            }
        }
        let helper_dest = dest.join("tools").join("make_profile.py");
        if let Some(parent) = helper_dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Self::unpack_error(ctl_name, e))?;
        }
        if std::fs::symlink_metadata(&helper_dest).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(Self::unpack_error(&t.files[mi].name, "the bundle has a link where make_profile.py belongs"));
        }
        std::fs::copy(mp_archive, &helper_dest).map_err(|e| Self::unpack_error(&t.files[mi].name, e))?;
        if !sha256_file(&helper_dest).unwrap_or_default().eq_ignore_ascii_case(mp_sha) {
            return Err(Self::unpack_error(&t.files[mi].name, "the unpacked make_profile.py does not match the verified helper checksum"));
        }
        let files = describe_control_component(dest).map_err(|e| Self::unpack_error(ctl_name, e))?;
        let receipt = serde_json::json!({
            "component": component_id,
            "assets": inputs,
            "installed_at": crate::library::utc_iso(SystemTime::now()),
            "files": files,
        });
        std::fs::write(dest.join("component.json"), serde_json::to_vec_pretty(&receipt).unwrap_or_default())
            .map_err(|e| Self::unpack_error(ctl_name, e))?;
        if let Some(why) = strata_control_component_problem(dest, component_id, inputs, mp_sha, linux) {
            return Err(Self::unpack_error(ctl_name, format!("the unpacked control component failed verification: {why}")));
        }
        Ok(())
    }

    /// Installs (or verifies) the release's Control component from its verified archive, keyed by both the Control
    /// archive and the profile helper digest. A healthy component carrying a matching file-digest record is reused;
    /// an existing incomplete, damaged or legacy component is never modified: the verified bundle is unpacked into a
    /// fresh isolated component directory instead. Returns `(component_dir, component_id)`; failure removes only this
    /// call's own partial folder.
    fn ensure_strata_control(
        &self,
        t: &EngineTarget,
        ci: usize,
        mi: usize,
        ctl_archive: &Path,
        mp_archive: &Path,
        budget: Option<&plinth_runtime::budget::Budget>,
        sink: &dyn Progress,
    ) -> std::result::Result<(PathBuf, String), OFail> {
        let ctl_name = &t.files[ci].name;
        let linux = crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux;
        // A control archive can be reissued under the same filename. The profile helper is a separate input, so both
        // digests belong to the component identity.
        let inputs = serde_json::json!([ci, mi].map(|i| serde_json::json!({
            "name": t.files[i].name, "size": t.files[i].size, "sha256": t.files[i].sha256,
        })));
        let mp_sha = t.files[mi].sha256.as_deref().unwrap_or_default();
        let key = sha256_hex(format!("{}:{}", t.files[ci].sha256.as_deref().unwrap_or_default(), mp_sha).as_bytes());
        let ctl_id = format!("strata-control-{}", &key[..32]);
        let components = self.lib.root().join("components");
        std::fs::create_dir_all(&components).map_err(|e| Self::unpack_error(ctl_name, e))?;
        let canonical = components.join(&ctl_id);
        if strata_control_component_problem(&canonical, &ctl_id, &inputs, mp_sha, linux).is_none() {
            return Ok((canonical, ctl_id));
        }

        // First install: fill the content-addressed name, but only when it is absent. If another process publishes it
        // meanwhile, reuse that verified folder instead of overwriting anything.
        if std::fs::symlink_metadata(&canonical).is_err() {
            let token = strata_component_generation();
            let partial = components.join(format!(".{ctl_id}.partial-{token}"));
            match std::fs::create_dir(&partial) {
                Ok(()) => {
                    let extracted = self.extract_strata_control_into(t, ci, mi, ctl_archive, mp_archive, budget, sink, &ctl_id, &partial, &inputs, mp_sha, linux);
                    if let Err(f) = extracted {
                        let _ = std::fs::remove_dir_all(&partial);
                        return Err(f);
                    }
                    if std::fs::symlink_metadata(&canonical).is_err() {
                        if std::fs::rename(&partial, &canonical).is_ok() {
                            return Ok((canonical, ctl_id));
                        }
                    }
                    let _ = std::fs::remove_dir_all(&partial);
                    if strata_control_component_problem(&canonical, &ctl_id, &inputs, mp_sha, linux).is_none() {
                        return Ok((canonical, ctl_id));
                    }
                }
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(Self::unpack_error(ctl_name, e)),
                Err(_) => {}
            }
        }

        // The content-addressed folder exists but is damaged/incomplete/legacy (or could not be published above):
        // publish a fresh isolated component beside it. Existing folders and shared references are never changed.
        for _ in 0..8 {
            let fresh_id = format!("{}-g{}", ctl_id, strata_component_generation());
            let fresh_dir = components.join(&fresh_id);
            if std::fs::symlink_metadata(&fresh_dir).is_ok() {
                continue;
            }
            let partial = components.join(format!(".{fresh_id}.partial"));
            match std::fs::create_dir(&partial) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Self::unpack_error(ctl_name, e)),
            }
            let extracted = self.extract_strata_control_into(t, ci, mi, ctl_archive, mp_archive, budget, sink, &fresh_id, &partial, &inputs, mp_sha, linux);
            if let Err(f) = extracted {
                let _ = std::fs::remove_dir_all(&partial);
                return Err(f);
            }
            if std::fs::symlink_metadata(&fresh_dir).is_err() {
                match std::fs::rename(&partial, &fresh_dir) {
                    Ok(()) => return Ok((fresh_dir, fresh_id)),
                    Err(_) => {
                        let _ = std::fs::remove_dir_all(&partial);
                        continue;
                    }
                }
            }
            let _ = std::fs::remove_dir_all(&partial);
        }
        Err(Self::unpack_error(ctl_name, "could not publish a fresh verified control component"))
    }

    /// The actual paired Control bundle version must satisfy the engine package's `min_runtime` (upstream's contract:
    /// the oldest Control that may start it), never a hard-coded version.
    fn check_strata_control(&self, t: &EngineTarget, ctl_dir: &Path, required: Option<&str>, what: &str) -> std::result::Result<(), OFail> {
        let Some(required) = required else { return Ok(()) };
        let actual = control::control_version_from_release(&ctl_dir.join("BUNDLE.json"));
        crate::strata::check_control_requirement(required, actual.as_deref(), what).map_err(|why| {
            OFail::new(
                "unpack",
                Coded::new(Code::UpdateUnpackFailed).with("name", t.files.iter().find(|f| f.name.starts_with("strata-control-")).map(|f| f.name.clone()).unwrap_or_else(|| "strata-control".into())).with("detail", why.clone()),
                format!("The Strata control bundle does not satisfy the engine package requirement: {why}; it was not installed."),
            )
        })
    }

    /// Strata: the control bundle becomes a library component (its own Python), the engine package the build folder.
    fn assemble_strata(&self, current: &InstalledBuild, t: &EngineTarget, paths: &[PathBuf], staging: &Path, budget: Option<&plinth_runtime::budget::Budget>, sink: &dyn Progress) -> std::result::Result<(BuildMeta, Option<DerivedCompat>), OFail> {
        let pos = |prefix: &str| t.files.iter().position(|f| f.name.starts_with(prefix));
        let (Some(ei), Some(ci), Some(mi)) = (pos("strata-q4-lite-"), pos("strata-control-"), pos("make_profile")) else {
            return Err(OFail::new("lookup", Coded::new(Code::UpdateLookupFailed).with("detail", "the release lacks a file".to_string()), "The Strata release lacks the engine or the control bundle."));
        };
        let (ctl_dir, _ctl_id) = self.ensure_strata_control(t, ci, mi, &paths[ci], &paths[mi], budget, sink)?;
        // Check the release pair as soon as the actual Control bundle is unpacked (before spending work on the engine).
        self.check_strata_control(t, &ctl_dir, t.min_runtime.as_deref(), &format!("Strata {} engine package", t.version))?;
        let ename = &t.files[ei].name;
        step(sink, "unpack", ename.clone());
        extract::extract_tar_gz(&paths[ei], staging, "unpack strata engine", sink, budget).map_err(|e| Self::unpack_error(ename, e))?;
        let info = crate::strata::detect_engine_checked(staging).map_err(|p| {
            let (kind, message) = match p.kind {
                crate::strata::EngineProblemKind::Layout => ("layout", "uses an unsupported package layout"),
                crate::strata::EngineProblemKind::Validation => ("validation", "failed validation"),
            };
            OFail::new(
                "unpack",
                Coded::new(Code::UpdateUnpackFailed).with("name", ename.clone()).with("detail", format!("{kind}: {}", p.reason)),
                format!("The downloaded Strata engine folder {message}: {}; it was not installed.", p.reason),
            )
        })?;
        if info.version != t.version || !info.declares_backend(t.backend) {
            let declared = info.backend_list();
            return Err(OFail::new(
                "unpack",
                Coded::new(Code::UpdateUnpackFailed).with("name", ename.clone()).with("detail", format!("expected {} {}, found {} {}", t.version, t.backend.label(), info.version, declared)),
                format!("The Strata release lists {} {}, but its archive declares {} {}.", t.version, t.backend.label(), info.version, declared),
            ));
        }
        self.check_strata_control(t, &ctl_dir, info.min_runtime.as_deref(), &format!("Strata {} ({})", info.version, info.shape.label()))?;
        let rel = |p: &Path| p.strip_prefix(self.lib.root()).map(Path::to_path_buf).unwrap_or_else(|_| p.to_path_buf());
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Strata, version: info.version, backend: t.backend },
            commit: info.commit,
            server_exe_rel: PathBuf::from(&info.exe),
            linked_components: info.gguf_exe.map(|gguf| vec![("gguf_exe".into(), PathBuf::from(gguf))]).unwrap_or_default(),
            external_components: vec![],
            library_components: vec![("python".into(), rel(&crate::install::control_python(&ctl_dir))), ("control_dir".into(), rel(&ctl_dir)), ("release_json".into(), rel(&ctl_dir.join("BUNDLE.json")))],
            imported_from: PathBuf::new(),
        };
        // Files converted for the old build keep their identity when the new bundle has the very same conversion tools.
        let derived = self.strata_identity(current, &ctl_dir, staging);
        Ok((meta, derived))
    }

    /// The old build's conversion identity when the new Control has byte-identical conversion tools, else `None`.
    fn strata_identity_version(&self, current: &InstalledBuild, new_ctl: &Path) -> Option<String> {
        let old = PyEnv::from_build(current).ok()?;
        let names = crate::strata::GGUF_TOOLS;
        let (a, b) = (control::tool_shas(&old.control_dir, &names).ok()?, control::tool_shas(new_ctl, &names).ok()?);
        if a != b {
            return None;
        }
        crate::strata::StrataAdapter::control_version_of(current).ok()
    }

    /// Compares the conversion tools of the new control bundle with the old build's; when they are the same files, the new
    /// build takes over the old build's `strata-control <version>` identity (written beside `engine.json`).
    fn strata_identity(&self, current: &InstalledBuild, new_ctl: &Path, staging: &Path) -> Option<DerivedCompat> {
        if let Some(old_version) = self.strata_identity_version(current, new_ctl) {
            let _ = std::fs::write(staging.join(IDENTITY_FILE), serde_json::to_vec_pretty(&serde_json::json!({ "control_version": old_version })).unwrap_or_default());
        }
        None
    }

    /// PolyStrata: the zip holds the executables and `BUILD.json`; the CUDA libraries and the control source stay the old build's.
    fn assemble_poly(&self, current: &InstalledBuild, t: &EngineTarget, paths: &[PathBuf], staging: &Path, budget: Option<&plinth_runtime::budget::Budget>, sink: &dyn Progress) -> std::result::Result<(BuildMeta, Option<DerivedCompat>), OFail> {
        let name = &t.files[0].name;
        step(sink, "unpack", name.clone());
        if name.ends_with(".tar.gz") {
            extract::extract_tar_gz(&paths[0], staging, "unpack polystrata engine", sink, budget).map_err(|e| Self::unpack_error(name, e))?;
        } else {
            extract::extract_zip(&paths[0], staging, &|n| Some(PathBuf::from(n)), "unpack polystrata engine", sink, budget).map_err(|e| Self::unpack_error(name, e))?;
        }
        let build: Value = std::fs::read(staging.join("BUILD.json")).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or_else(|| Self::unpack_error(name, "no BUILD.json"))?;
        let exe_name = crate::platform::exe_file("strata-poly");
        if !staging.join(&exe_name).is_file() {
            return Err(OFail::new("unpack", Coded::new(Code::UpdateNoServer).with("file", exe_name.as_str()), format!("The download does not contain {exe_name}.")));
        }
        crate::platform::make_executable(&staging.join(&exe_name));
        crate::platform::make_executable(&staging.join("strata-vision"));
        if t.backend.is_cuda() {
            if !build.get("cuda").and_then(Value::as_str).is_some_and(|c| c.starts_with("13")) {
                return Err(Self::unpack_error(name, "it is not a CUDA 13 build"));
            }
        } else {
            // A HIP package names its backend and the card family its kernels were compiled for; the executable is
            // checked against the pin for that family after unpacking, in `detect_engine`.
            let family = build.get("family").and_then(Value::as_str).unwrap_or("");
            let want = match t.backend {
                Backend::HipRdna1 => "rdna1",
                Backend::HipRdna2 => "rdna2",
                Backend::HipRdna3 => "rdna3",
                Backend::HipRdna4 => "rdna4",
                Backend::HipIgpu => "igpu",
                _ => "",
            };
            if build.get("backend").and_then(Value::as_str) != Some("hip") || family != want {
                return Err(Self::unpack_error(name, "it is not the HIP package for this card's family"));
            }
        }
        let version = build.get("version").and_then(Value::as_str).unwrap_or("").to_string();
        let src = build.get("src").and_then(Value::as_str).map(str::to_string);
        if version.is_empty() {
            return Err(Self::unpack_error(name, "BUILD.json has no version"));
        }
        // A CUDA package carries no CUDA libraries: they are the old build's (checked when it was installed or imported),
        // by hard link. A HIP package carries its own ROCm runtime in `rocm/`, so there is nothing to reuse.
        if t.backend.is_cuda() {
            let cuda_from: PathBuf = if poly_dlls_in(&current.root) { current.root.clone() } else if let Some(c) = ready_poly_cuda(&self.lib) { c } else {
                return Err(OFail::new(
                    "unpack",
                    Coded::new(Code::UpdateUnpackFailed).with("name", name.clone()).with("detail", "the CUDA libraries are missing".to_string()),
                    "The installed PolyStrata build has no CUDA 13 libraries to reuse, and the new package does not carry them. Install PolyStrata again with `plinth engine install` first.",
                ));
            };
            for d in crate::polystrata::cuda_predecessor_files() {
                link_or_copy(&cuda_from.join(d), &staging.join(d)).map_err(|e| Self::unpack_error(d, e))?;
            }
        }
        let label = match &src {
            Some(s) if !s.is_empty() => format!("{version}+{}", &s[..s.len().min(8)]),
            _ => version,
        };
        // The control source and the engine are one release pair. A folder the person imported from outside the library is
        // theirs and is kept; a library part is kept only when its own receipt records the pinned source (a 0.1.9 library
        // named that folder `polystrata-control-df2c3ff3`), else the pinned part that is installed is recorded instead of
        // the old one. The folder recorded is the control tree (`terminal`) inside that part, never the component folder
        // beside it: a start reads `serve/server.py` from `control_dir`. With neither, the update stops before a build that
        // would pair the new engine with another control source is written; nothing is moved, deleted or downloaded here.
        let (library_components, external_components) = {
            let (mut library, mut external) = self.carry_components(current, &["python"]);
            let components = crate::install::components_dir(&self.lib);
            let mut record = |component: &Path| -> bool {
                match crate::install::poly_control_terminal(component) {
                    Some(terminal) => {
                        library.push(("control_dir".into(), terminal.strip_prefix(self.lib.root()).map_or_else(|_| terminal.clone(), Path::to_path_buf)));
                        true
                    }
                    None => false,
                }
            };
            let pinned = || crate::install::installed_component(&self.lib, crate::install::Component::PolyControl);
            let kept = match current.components.get("control_dir") {
                // a folder that is not one of the library's components (an imported build's own control, wherever it is) is the
                // person's and is kept as an external part
                Some(d) if !d.starts_with(&components) => {
                    external.push(("control_dir".into(), d.clone()));
                    true
                }
                // the build's own folder, or the `terminal` tree a real 0.1.9 install recorded: a receipt at the folder itself or
                // at the component folder above the archive root proves the pinned source, and the tree inside it is recorded
                Some(d) => {
                    let proven = if crate::install::receipt_proves(d, crate::install::Component::PolyControl) {
                        Some(d.clone())
                    } else {
                        d.ancestors().skip(1).take(2).find(|a| a.starts_with(&components) && crate::install::receipt_proves(a, crate::install::Component::PolyControl)).map(Path::to_path_buf)
                    };
                    match proven.or_else(pinned) {
                        Some(component) => record(&component),
                        None => false,
                    }
                }
                None => match pinned() {
                    Some(component) => record(&component),
                    None => false,
                },
            };
            if !kept {
                return Err(OFail::new(
                    "unpack",
                    Coded::new(Code::UpdateUnpackFailed).with("detail", "no usable pinned PolyStrata control source is installed".to_string()),
                    format!(
                        "The PolyStrata control source in this library is not the one this release pairs with ({}), and no pinned control with a usable `terminal` tree is installed. Run `plinth engine install --only polystrata-control` first; the old build and its folder are left as they are.",
                        &assets::POLY_CONTROL_COMMIT[..8]
                    ),
                ));
            }
            (library, external)
        };
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Polystrata, version: label, backend: t.backend },
            commit: src,
            server_exe_rel: PathBuf::from(crate::platform::exe_file("strata-poly")),
            linked_components: vec![],
            external_components,
            library_components,
            imported_from: PathBuf::new(),
        };
        Ok((meta, None))
    }

    /// Basalt keeps CUDA and Python. Its converter comes from the new release.
    fn assemble_basalt(&self, current: &InstalledBuild, t: &EngineTarget, paths: &[PathBuf], staging: &Path, budget: Option<&plinth_runtime::budget::Budget>, sink: &dyn Progress) -> std::result::Result<(BuildMeta, Option<DerivedCompat>), OFail> {
        let name = &t.files[0].name;
        step(sink, "unpack", name.clone());
        if name.ends_with(".tar.gz") {
            extract::extract_tar_gz_flat(&paths[0], staging, "unpack basalt", sink, budget).map_err(|e| Self::unpack_error(name, e))?;
        } else {
            let strip = |n: &str| -> Option<PathBuf> { n.split_once('/').map(|(_, rest)| rest).filter(|r| !r.is_empty()).map(PathBuf::from) };
            extract::extract_zip(&paths[0], staging, &strip, "unpack basalt", sink, budget).map_err(|e| Self::unpack_error(name, e))?;
        }
        let exe_name = assets::basalt_exe_name();
        if !staging.join("bin").join(exe_name).is_file() {
            return Err(OFail::new("unpack", Coded::new(Code::UpdateNoServer).with("file", format!("bin/{exe_name}").as_str()), format!("The download does not contain bin/{exe_name}.")));
        }
        crate::platform::make_executable(&staging.join("bin").join(exe_name));
        let missing = |what: &str| OFail::new("unpack", Coded::new(Code::UpdateUnpackFailed).with("name", name.clone()).with("detail", format!("the installed Basalt build has no {what} to reuse")), format!("The installed Basalt build has no {what} to reuse. Install Basalt again with `plinth engine install` first."));
        let runtime = current.components.get("runtime_dir").filter(|p| p.is_dir()).cloned().ok_or_else(|| missing("CUDA runtime folder"))?;
        let exe_dir = Path::new("bin");
        let runtime_rel = link_runtime(current, &runtime, staging, exe_dir).map_err(|e| Self::unpack_error("runtime", e))?;
        // The converter is the new release's own: its pinned source zip was downloaded and checked with the engine, in this same
        // update. The old build's converter is never carried over (it makes packs the new build refuses), and when the zip is
        // missing or does not unpack, there is no new build.
        let (Some(conv_file), Some(conv_zip)) = (t.files.get(1), paths.get(1)) else {
            return Err(OFail::new("unpack", Coded::new(Code::UpdateUnpackFailed).with("name", name.clone()).with("detail", "the update has no converter".to_string()), format!("The update to Basalt {} has no converter for it, so it was not installed.", t.version)));
        };
        step(sink, "unpack", conv_file.name.clone());
        extract::extract_zip(conv_zip, staging, &crate::install::basalt_071_converter_entry, "unpack basalt-converter", sink, budget).map_err(|e| Self::unpack_error(&conv_file.name, e))?;
        crate::install::check_converter_files(staging, conv_zip).map_err(|e| Self::unpack_error(&conv_file.name, e))?;
        let (library_components, external_components) = self.carry_components(current, &["python"]);
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Basalt, version: t.version.clone(), backend: Backend::Cuda13 },
            commit: None,
            server_exe_rel: PathBuf::from("bin").join(assets::basalt_exe_name()),
            linked_components: vec![("runtime_dir".into(), runtime_rel), ("converter_dir".into(), "converter".into())],
            external_components,
            library_components,
            imported_from: PathBuf::new(),
        };
        Ok((meta, None))
    }

    /// The listed components of `current`, as library-relative or absolute entries for `engine.json`.
    fn carry_components(&self, current: &InstalledBuild, keys: &[&str]) -> (Vec<(String, PathBuf)>, Vec<(String, PathBuf)>) {
        let (mut lib, mut ext) = (Vec::new(), Vec::new());
        for k in keys {
            if let Some(p) = current.components.get(*k) {
                match p.strip_prefix(self.lib.root()) {
                    Ok(r) => lib.push((k.to_string(), r.to_path_buf())),
                    Err(_) => ext.push((k.to_string(), p.clone())),
                }
            }
        }
        (lib, ext)
    }

    /// What the new build does to the files prepared for the old one, now that it is unpacked.
    fn derived_after(&self, current: &InstalledBuild, staged: &InstalledBuild, t: &EngineTarget) -> Option<DerivedCompat> {
        match t.engine {
            EngineId::Strata => {
                let ad = crate::strata::StrataAdapter::new(self.lib.clone());
                if !ad.gguf_status(current).is_ok_and(|(_, s)| s.usable()) {
                    return Some(DerivedCompat::new(CompatStatus::NothingPrepared, "gguf", "No converted Strata files existed for the old build, so nothing became unusable."));
                }
                Some(if ad.gguf_status(staged).is_ok_and(|(_, s)| s.usable()) {
                    DerivedCompat::new(CompatStatus::Compatible, "gguf", "Your converted Strata files are made by the same tools in the new control bundle, so they keep working.")
                } else {
                    DerivedCompat::new(
                        CompatStatus::NeedsConversion,
                        "gguf",
                        "The new control bundle has different conversion tools, so your converted Strata files (about 25 GB) do not work with the new build. A model keeps using the old build until you convert, which takes about an hour; Plinth did not start it.",
                    )
                })
            }
            EngineId::Polystrata => {
                let ad = crate::polystrata::PolyStrataAdapter::new(self.lib.clone());
                Some(if ad.tokenizer_status(current).is_ok_and(|(_, s)| s.usable()) || ad.has_prepared_tokenizer_for(current) {
                    polystrata_tokenizer_rebuild()
                } else {
                    DerivedCompat::new(CompatStatus::NothingPrepared, "tokenizer", "Nothing was converted for the old PolyStrata build.")
                })
            }
            EngineId::Basalt => {
                if let Some(g) = crate::basalt::pinned_layer_groups_problem(&staged.build.version) {
                    return Some(cannot_run_compat(&staged.build.version, g));
                }
                let ad = crate::basalt::BasaltAdapter::new(self.lib.clone());
                let Ok((dir, st)) = ad.pack_status(current) else { return Some(DerivedCompat::new(CompatStatus::NothingPrepared, "pack", "No converted Basalt pack existed for the old build.")) };
                let Some(pack) = st.usable().then(|| crate::basalt::find_pack(&dir)).flatten() else { return Some(DerivedCompat::new(CompatStatus::NothingPrepared, "pack", "No converted Basalt pack existed for the old build.")) };
                if current.build.version != staged.build.version {
                    return Some(pack_made_by_compat(&current.build.version, &staged.build.version));
                }
                let fresh = ad.pack_status(staged).is_ok_and(|(_, s)| s.usable());
                let pack_v = crate::basalt::pack_format_version(&pack);
                let build_v = crate::basalt::build_format_versions(staged);
                Some(match (fresh, pack_v, build_v) {
                    (true, Some(p), Some(b)) => pack_compat(p, b),
                    _ => DerivedCompat::new(CompatStatus::Unknown, "pack", "Could not tell from the pack's header and the new build's tools whether your converted Basalt pack keeps working; a model keeps using the old build."),
                })
            }
            EngineId::LlamaCpp => None,
            EngineId::Ninfer => None,
            EngineId::Kvmem => None,
        }
    }

    // ---- reusing a build that is already in the library ---------------------------------------------

    /// Is the build in the library what a trusted install of this release made, byte for byte? Nothing of it is started to find
    /// out. The reason is a sentence for the person.
    fn reusable(&self, existing: &InstalledBuild, t: &EngineTarget) -> std::result::Result<(), String> {
        let m = crate::build_manifest::verify(&existing.root)?;
        m.check_source(t.engine, &t.release_tag, &t.upstream_assets())?;
        if t.engine == EngineId::Strata {
            let helper = existing.components.get("control_dir").map(|d| d.join("tools/make_profile.py"));
            let digest = helper.and_then(|p| sha256_file(&p).ok());
            if digest.is_none() || digest != t.files.iter().find(|f| f.name == "make_profile.py").and_then(|f| f.sha256.clone()) {
                return Err("the installed profile helper differs from the release".into());
            }
        }
        if t.engine == EngineId::Basalt {
            self.check_basalt_components(existing, t)?;
        }
        Ok(())
    }

    /// A folder already holds the build this update would unpack, and it is not Plinth's own install of that release: it was put
    /// there by hand. It is neither used nor replaced. (PolyStrata's folder name is known only after unpacking; `run_update_other`
    /// checks it again then.)
    fn hand_made_at_target(&self, t: &EngineTarget) -> Option<OFail> {
        if t.engine == EngineId::Polystrata {
            return None;
        }
        let name = BuildRef { engine: t.engine, version: t.version.clone(), backend: t.backend }.dir_name();
        let dest = self.lib.build_dir(t.engine, &name);
        if !dest.exists() || engine_build::installed_from(&dest).is_some_and(|b| is_target_build(&b, t)) {
            return None;
        }
        Some(Self::hand_made_fail(&name))
    }

    fn hand_made_fail(name: &str) -> OFail {
        OFail::new(
            "verify",
            Coded::new(Code::UpdateSwitchFailed).with("detail", format!("{name} was put in the library by hand")),
            format!("{name} is already in the library, but it was put there by hand (it has no install manifest from a trusted install of this release), so Plinth neither uses it as the update nor replaces it. Remove that folder, or switch to it by hand."),
        )
    }

    /// The parts of a Basalt build belong together: it is the version the release says, and its converter is its own (inside the
    /// build, made from the converter source pinned for this release, not the older build's). Run before the build is tested or
    /// switched to.
    fn check_basalt_components(&self, b: &InstalledBuild, t: &EngineTarget) -> std::result::Result<(), String> {
        if b.build.version != t.version {
            return Err(format!("the build is {}, not {}.", b.build.version, t.version));
        }
        let pin = t.files.get(1).filter(|f| f.trust.is_trusted() && f.sha256.is_some() && f.size > 0)
            .ok_or_else(|| "Missing verified converter for this release".to_string())?;
        if !b.components.get("python").is_some_and(|p| p.is_file()) {
            return Err("The Python interpreter needed to test the converter is missing.".into());
        }
        if let crate::basalt::ServePythonEnv::Problem { detail } = crate::basalt::serve_python_env(b) {
            let lib = crate::basalt::absolute_path(self.lib.root());
            let lib_q = crate::types::quote_cmd(&lib.to_string_lossy());
            let retry = format!("run `plinth engine update basalt --library {lib_q}` again");
            let detail = basalt_env_fix_sentence(b, &detail, &retry);
            return Err(format!(
                "{detail} Plinth stopped the in-app update before switching and removed its staging folder, so there is no build folder here to repair; your current build stays active and your Python environment was not changed. To use Basalt {} now, import an unpacked official release with `plinth engine import --engine basalt --verify-official <folder> --release {} --library {lib_q}`; then run `uv sync --locked` in the build's real project folder named by the import result (the imported build folder when Plinth linked the files into the library, or the source folder for a cross-volume reference import) to make its .venv. The failed update left its verified package in the library downloads folder; if that package is gone, add `--yes` to the import command to fetch it again.",
                t.release_tag, t.release_tag
            ));
        }
        let own = b.root.join("converter");
        if b.components.get("converter_dir").map(|p| p.as_path()) != Some(own.as_path()) {
            return Err("its converter is not the one inside the build (it would be another build's converter).".into());
        }
        if let crate::build_manifest::ManifestState::Present(m) = crate::build_manifest::read(&b.root) {
            if !m.upstream.assets.iter().any(|a| a.name == pin.name && Some(&a.sha256) == pin.sha256.as_ref() && a.size == pin.size) {
                return Err(format!("its converter was not made from {}.", pin.name));
            }
        }
        // the converter has to be one the new build's packs may be made with (the identity of a pack is made from its files)
        crate::basalt::BasaltAdapter::new(self.lib.clone()).pack_inputs(b).map(|_| ()).map_err(|e| e.to_string())
    }

    // ---- the start-up test ------------------------------------------------------------------------

    fn smoke_other(&self, b: &InstalledBuild, t: &EngineTarget, log_dir: &Path) -> SmokeReport {
        start_up_test_for(b, &t.version, log_dir, None, !t.files.is_empty())
    }

    // ---- rollback ---------------------------------------------------------------------------------

    pub(crate) fn rollback_other(&self, engine: EngineId, engine_running: bool) -> Result<RollbackReport> {
        let list = engine_build::installed_builds(&self.lib, engine);
        let current = list.first().ok_or(Error::NoBuild { engine: engine.label().into() })?;
        let prev_name = active::read(&self.lib, engine)
            .and_then(|p| p.previous)
            .ok_or_else(|| Error::Unsupported(format!("There is no earlier {} build to go back to: it has not been updated by Plinth.", engine.label())))?;
        let prev = list.iter().find(|b| active::dir_name(b) == prev_name).ok_or_else(|| Error::Unsupported(format!("The earlier build {prev_name} is no longer in the library, so there is nothing to go back to.")))?;
        if engine_running || crate::update::apply::exe_in_use(&current.server_exe) {
            return Err(Error::AlreadyRunning { id: format!("{} {}", engine.label(), current.build.version) });
        }
        // The earlier build is checked before it is started again. A manifest that is there but cannot be read, or whose folder no
        // longer matches it, is refused: the folder is not what Plinth installed, whatever its version says. A build with no
        // manifest at all is only accepted through the one legacy path: its install record does not claim a manifest was written,
        // and its recorded install time is a valid RFC 3339 time before the manifest feature (a build installed before Plinth wrote
        // manifests). Every install and update since writes both the record field and the manifest, so a missing one there, or a
        // record without a usable time, is refused too. The refusal carries its own code and the reason.
        match crate::build_manifest::read(&prev.root) {
            crate::build_manifest::ManifestState::Present(_) => match crate::build_manifest::verify(&prev.root) {
                Ok(m) => {
                    if let Err(why) = m.check_build(engine, &prev.build.version) {
                        return Err(rollback_refused(prev, current, &why));
                    }
                }
                Err(why) => return Err(rollback_refused(prev, current, &why)),
            },
            crate::build_manifest::ManifestState::Bad(why) => return Err(rollback_refused(prev, current, &why)),
            crate::build_manifest::ManifestState::Missing => {
                if let Err(why) = crate::build_manifest::installed_before_manifests(&prev.root) {
                    return Err(rollback_refused(prev, current, &why));
                }
            }
        }
        let probe = EngineTarget {
            engine,
            version: prev.build.version.clone(),
            release_tag: String::new(),
            notes_url: String::new(),
            published_at: None,
            notes: None,
            files: vec![],
            backend: prev.build.backend,
            other_gpus: None,
            metadata_via: String::new(),
            origin: FetchOrigin::Cache,
            note: None,
            min_runtime: None,
            control_version: None,
            repo: "",
        };
        // one folder per call: two rollbacks in one process (tests, or two engines) must not clean up under each other
        static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("plinth-rollback-{}-{}", std::process::id(), NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
        let report = self.smoke_other(prev, &probe, &dir);
        let _ = std::fs::remove_dir_all(&dir);
        if !report.passed {
            return Err(Error::Unsupported(format!(
                "The earlier build {} does not start any more ({}), so Plinth stayed on {}.",
                prev.build.version,
                report.failure.unwrap_or_default(),
                current.build.version
            )));
        }
        let cur_dir = active::dir_name(current);
        // The target owns its own capabilities. Revalidate its executable and control
        // identity after the startup test, including a rollback to a legacy build.
        let _ = crate::caps::record_build(&self.lib, prev);
        let note = format!("rollback {} -> {}", current.build.version, prev.build.version);
        active::write(&self.lib, engine, &prev_name, Some(&cur_dir), &note)?;
        Ok(RollbackReport {
            engine,
            from: current.build.version.clone(),
            to: prev.build.version.clone(),
            message: format!("{} is back on {} (was {}). {} stays in the library.", engine.label(), prev.build.version, current.build.version, current.build.version),
            result: Coded::new(Code::UpdateRolledBack).with("engine", engine.label()).with("from", current.build.version.clone()).with("to", prev.build.version.clone()),
        })
    }
}

/// Whether a required Control file is a real file, or an in-tree symlink resolving to a real file inside the component.
/// Unix Control bundles commonly link their bundled Python interpreter within the tree; links that escape are refused.
fn control_component_path_usable(root_canon: &Path, path: &Path) -> bool {
    let Ok(md) = std::fs::symlink_metadata(path) else { return false };
    if md.file_type().is_symlink() {
        std::fs::canonicalize(path).ok().is_some_and(|resolved| resolved.starts_with(root_canon) && resolved.is_file())
    } else {
        md.is_file()
    }
}

/// One generation token for a fresh control component or its private partial folder.
fn strata_component_generation() -> String {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    format!("{:x}-{:x}-{:x}", std::process::id(), nanos, NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// Every file below a Control component except its receipt: regular files record size and SHA-256, in-tree symlinks
/// record their target. Anything else (a link leaving the folder, a special file) is refused.
fn describe_control_component(root: &Path) -> std::result::Result<Vec<Value>, String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<Value>) -> std::result::Result<(), String> {
        let rd = std::fs::read_dir(dir).map_err(|e| format!("{} cannot be read: {e}", dir.display()))?;
        for e in rd {
            let e = e.map_err(|e| format!("{} cannot be read: {e}", dir.display()))?;
            let path = e.path();
            let rel = path.strip_prefix(root).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
            if rel == "component.json" {
                continue;
            }
            let md = std::fs::symlink_metadata(&path).map_err(|e| format!("{rel}: {e}"))?;
            let ft = md.file_type();
            if ft.is_dir() {
                walk(root, &path, out)?;
            } else if ft.is_symlink() {
                let target = std::fs::read_link(&path).map_err(|e| format!("{rel}: {e}"))?;
                if !crate::extract::symlink_stays_inside(root, Path::new(&rel), &target) {
                    return Err(format!("{rel} is a link outside the component"));
                }
                out.push(serde_json::json!({"path": rel, "symlink": target.to_string_lossy().replace('\\', "/")}));
            } else if ft.is_file() {
                let sha = sha256_file(&path).map_err(|e| format!("{rel}: {e}"))?;
                out.push(serde_json::json!({"path": rel, "size": md.len(), "sha256": sha}));
            } else {
                return Err(format!("{rel} is not a regular file, directory or in-tree link"));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, root, &mut out)?;
    out.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(out)
}

/// Why a cached Control component cannot be reused, or `None` when it is a real directory with the right receipt,
/// every required interpreter/tool/bundle file, the verified helper digest and an exact match to its file-digest
/// record. Legacy receipts without that record are re-extracted into a fresh folder rather than trusted by name alone.
fn strata_control_component_problem(dir: &Path, expected_id: &str, inputs: &Value, mp_sha: &str, linux: bool) -> Option<String> {
    let md = match std::fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(_) => return Some("it does not exist".into()),
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return Some("it is not a real directory".into());
    }
    let raw = match std::fs::read(dir.join("component.json")) {
        Ok(b) => b,
        Err(_) => return Some("it has no component.json receipt".into()),
    };
    let receipt: Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => return Some("its component.json receipt cannot be read".into()),
    };
    if receipt.get("component").and_then(Value::as_str) != Some(expected_id) {
        return Some("its receipt names a different component".into());
    }
    if receipt.get("assets") != Some(inputs) {
        return Some("its receipt records different release assets".into());
    }
    let python_need = if linux { "python/bin/python" } else { "python/python.exe" };
    let required = [
        python_need,
        "serve/server.py",
        "tools/qwen4_split_gguf.py",
        "tools/iq_pack.py",
        "tools/strata_tokenizer.py",
        "tools/make_profile.py",
        "BUNDLE.json",
    ];
    let root = match std::fs::canonicalize(dir) {
        Ok(p) => p,
        Err(_) => return Some("its folder cannot be resolved".into()),
    };
    for need in required {
        if !control_component_path_usable(&root, &dir.join(need)) {
            return Some(format!("it has no usable {need}"));
        }
    }
    match sha256_file(&dir.join("tools").join("make_profile.py")) {
        Ok(got) if got.eq_ignore_ascii_case(mp_sha) => {}
        _ => return Some("its make_profile.py differs from the verified helper".into()),
    }
    let recorded = match receipt.get("files").and_then(Value::as_array) {
        Some(files) if !files.is_empty() => files,
        _ => return Some("it has no file-digest record to verify".into()),
    };
    let current = match describe_control_component(dir) {
        Ok(files) => files,
        Err(why) => return Some(format!("it cannot be verified ({why})")),
    };
    if current.as_slice() != recorded.as_slice() {
        return Some("its files differ from the verified file-digest record".into());
    }
    None
}

// ---- helpers --------------------------------------------------------------------------------

/// Renames a folder that was just filled and run from. Windows refuses (access denied) while a virus scanner or the indexer still
/// has a handle on one of its files, which passes within a few seconds.
fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut last = None;
    for i in 0..20 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(5) || e.raw_os_error() == Some(32) => {
                last = Some(e);
                std::thread::sleep(Duration::from_millis(250 + 250 * i.min(6)));
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.expect("at least one attempt"))
}

/// Is `b` a build Plinth itself made from the release `t` offers? The install manifest (written by a trusted install) or the
/// update record names the release. A manifest that is there but cannot be used names nothing, so it is treated like a missing one
/// here: the update record decides (and the release is installed again over that folder, never reused as it is). A build that was
/// installed by Plinth before manifests existed (`Downloaded`, no record) counts when its version is the offered one; it has no
/// manifest, so it is not reused, but the release can be installed again over it. A folder put into the library by hand
/// (`plinth engine import`: hardlinked or referenced) is never an update target, whatever its version says.
fn is_target_build(b: &InstalledBuild, t: &EngineTarget) -> bool {
    if b.build.engine != t.engine {
        return false;
    }
    if let crate::build_manifest::ManifestState::Present(m) = crate::build_manifest::read(&b.root) {
        return m.upstream.release_tag == t.release_tag;
    }
    match read_record(&b.root) {
        Some(r) => r.release_tag == t.release_tag,
        None => b.mode == InstallMode::Downloaded && t.engine != EngineId::Polystrata && b.build.version == t.version,
    }
}

/// The refusal of a rollback: the earlier build is not what Plinth installed, and nothing was switched. Coded, with the build and
/// the reason, so the window words it (`rollback_build_untrusted`).
fn rollback_refused(prev: &InstalledBuild, current: &InstalledBuild, why: &str) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("build".into(), prev.build.version.clone().into());
    params.insert("why".into(), why.into());
    let mut text = format!("Plinth stayed on {}: the earlier build {} is not what Plinth installed ({}).", current.build.version, prev.build.version, why);
    if prev.mode == InstallMode::Referenced {
        let root = plinth_runtime::library::resolved_display(&crate::basalt::serve_root(prev));
        let quoted = crate::types::quote_cmd(&root.to_string_lossy());
        text.push_str(&format!(
            " That earlier build is used where it is, in {quoted} (the real source folder where its `uv.lock` and `pyproject.toml` are; the library folder holds only its record). Its Python environment, when needed, is prepared in that folder with `uv sync --locked`; Plinth did not write to that folder. Preparing the environment does not change this refusal."
        ));
    }
    Error::refused(Code::RollbackBuildUntrusted, text, params)
}

/// For the proof: makes the start-up test of an update fail, to show that the old build stays active.
fn force_smoke_failure(opts: &UpdateOptions, report: &mut SmokeReport) {
    if opts.test_fail_smoke {
        report.passed = false;
        report.failure = Some("start-up test: failed on purpose (--test-fail-smoke)".into());
    }
}

/// The tool scripts whose content makes the converted Strata files (the conversion of `strata_tokenizer.py` is part of both routes).
const CONVERSION_TOOLS: &[&str] = &["qwen4_split_gguf.py", "iq_pack.py", "strata_tokenizer.py"];
const POLY_CUDA_DLLS: [&str; 3] = ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"];

pub(crate) fn pack_compat(pack: u32, formats: crate::basalt::FormatVersions) -> DerivedCompat {
    let declared = match formats.legacy {
        Some(legacy) => format!("VERSION = {}, LEGACY_VERSION = {legacy}", formats.writes),
        None => format!("VERSION = {}", formats.writes),
    };
    let supported = crate::basalt::pack_meta::VERSION;
    if formats.reads_single_file(pack) {
        DerivedCompat::new(CompatStatus::Compatible, "pack", format!("Your converted Basalt pack is format version {pack} (single file), and the new Basalt's tools/model_file.py declares it reads that format ({declared}), so it keeps working."))
    } else if pack > supported {
        // v0.10's VERSION = 3 container is written in parts. Plinth's converted-pack path only verifies and uses the
        // single-file container version 2; do not claim a newer multi-part pack is supported even when the engine reads it.
        let read = if formats.reads(pack) {
            format!("the new Basalt's tools/model_file.py declares it reads that format ({declared}), but format version {pack} packs are written in parts")
        } else {
            format!("format version {pack} packs are written in parts, and the new Basalt's tools/model_file.py declares {declared}, which does not include format version {pack}")
        };
        DerivedCompat::new(
            CompatStatus::NeedsConversion,
            "pack",
            format!("Your converted Basalt pack is format version {pack}: {read}. Plinth only supports single-file format version {supported} packs and cannot verify or use format version {pack} packs in parts. A single-file format version {supported} pack would have to be converted (about 37 GB, which takes about an hour). Plinth never does that by itself: a model keeps using the old build until you convert."),
        )
    } else if formats.reads(pack) {
        DerivedCompat::new(
            CompatStatus::NeedsConversion,
            "pack",
            format!("Your converted Basalt pack is format version {pack}, which the new Basalt's tools/model_file.py declares it reads ({declared}), but Plinth only verifies and uses single-file format version {supported} converted packs and cannot verify or use format version {pack} here. A single-file format version {supported} pack would have to be converted (about 37 GB, which takes about an hour). Plinth never does that by itself: a model keeps using the old build until you convert."),
        )
    } else {
        DerivedCompat::new(
            CompatStatus::NeedsConversion,
            "pack",
            format!("Your converted Basalt pack is format version {pack}, and the new Basalt's tools/model_file.py declares {declared}; it does not declare that it reads format version {pack}. The pack (about 37 GB) would have to be converted again, which takes about an hour. Plinth never does that by itself: a model keeps using the old build until you convert."),
        )
    }
}

/// The converted pack was made by `made_by`, and `release` is another Basalt version. The pack's stamp names the version that made it
/// (with the converter files and the settings), and a build uses only its own version's pack: the file format version is the same
/// in v0.6.2 and v0.7.0, and v0.7.0 still refuses the pack v0.6.2 made. So the pack has to be converted again for the new build.
/// The card for a build that cannot take the model file at all: said before the download, and no conversion is offered.
pub(crate) fn cannot_run_compat(release: &str, g: crate::basalt::LayerGroups) -> DerivedCompat {
    DerivedCompat::new(CompatStatus::CannotRun, "pack", format!("{} Your model keeps using the old build.", crate::basalt::layer_groups_sentence(release, g)))
}

pub(crate) fn pack_made_by_compat(made_by: &str, release: &str) -> DerivedCompat {
    if crate::basalt::requant_for_pinned(release) {
        return DerivedCompat::new(
            CompatStatus::NeedsConversionRequant,
            "pack",
            format!("Your converted Basalt pack was made by Basalt {made_by}, and Basalt {release} cannot be shown to read it. It also has no fast kernel for the Q6_K down experts of layers 16 to 39 of your model file, so converting for {release} first re-encodes those 24 tensors as Q8_0 into a side file of about 7 GB (the pack grows by about 1.5 GB to about 38 GB; the side file is deleted when the pack has passed its checks). That takes about 10 minutes (4 minutes on the test PC) and about 45 GB of disk space at the peak. Plinth never does that by itself: a model keeps using the old build until you convert."),
        );
    }
    DerivedCompat::new(
        CompatStatus::NeedsConversion,
        "pack",
        format!("Your converted Basalt pack was made by Basalt {made_by} (its stamp records that version, the converter files and the settings). Basalt {release} cannot be shown to read it: the file format version can be the same and a newer Basalt can still refuse a pack an older one made. The pack (about 37 GB) would have to be converted again for {release}, which takes about an hour. Plinth never does that by itself: a model keeps using the old build until you convert."),
    )
}

fn poly_dlls_in(dir: &Path) -> bool {
    POLY_CUDA_DLLS.iter().all(|d| dir.join(d).is_file())
}

fn ready_poly_cuda(lib: &Library) -> Option<PathBuf> {
    let d = crate::install::component_dir(lib, crate::install::Component::PolyCuda);
    (crate::install::component_ready(lib, crate::install::Component::PolyCuda) && poly_dlls_in(&d)).then_some(d)
}

/// Hard-links `from` to `to`; copies when the files are on different drives.
fn link_or_copy(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        std::fs::remove_file(to)?;
    }
    if std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to)?;
    }
    Ok(())
}

pub(crate) fn link_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for e in std::fs::read_dir(from)?.flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if e.file_type()?.is_dir() {
            link_tree(&src, &dst)?;
        } else {
            link_or_copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// The old build's CUDA runtime, linked into a new build under `staging`, and the folder (relative to it) that now holds it.
///
/// The DLLs the old build records by name go beside the new build's executable (`exe_dir_rel`), which is the first folder
/// Windows' loader searches, so the new build starts without anything on `PATH` (issue #124). The whole runtime folder is linked
/// into `<new>/runtime` when it is more than those files — a `runtime\` folder of its own, or Plinth's runtime component. A build
/// that keeps its DLLs beside its executable records that folder as `runtime_dir`, and only its DLLs belong in the new build:
/// linking the folder itself would carry the old executable along.
fn link_runtime(current: &InstalledBuild, runtime: &Path, staging: &Path, exe_dir_rel: &Path) -> std::io::Result<PathBuf> {
    let named: Vec<PathBuf> = current
        .components
        .iter()
        .filter(|(k, _)| k.starts_with(crate::engine_build::RUNTIME_DLL_KEY))
        .map(|(_, v)| v.clone())
        .filter(|p| p.is_file())
        .collect();
    if !named.is_empty() {
        let exe_dir = staging.join(exe_dir_rel);
        std::fs::create_dir_all(&exe_dir)?;
        for f in &named {
            if let Some(n) = f.file_name() {
                link_or_copy(f, &exe_dir.join(n))?;
            }
        }
    }
    if runtime != current.bin_dir || named.is_empty() {
        link_tree(runtime, &staging.join("runtime"))?;
        return Ok(PathBuf::from("runtime"));
    }
    Ok(exe_dir_rel.to_path_buf())
}

fn sha256_hex(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(b))
}

fn one_line(s: &str) -> String {
    let l = s.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    l.chars().take(200).collect()
}

/// The failure line of one start-up probe: the probe's own answer, plus — when Windows refused to load the program, so it printed
/// nothing — which of the build's known runtime files Windows could not find. A note only: the probe's result is unchanged, and
/// nothing is refused here (the engine's own failure is what the start-up test reports; issue #124).
fn probe_failure(engine: EngineId, build: &InstalledBuild, code: i32, out: &str, why: String) -> String {
    #[cfg(not(windows))]
    {
        let _ = (engine, build, code, out);
        why
    }
    #[cfg(windows)]
    {
        if out.trim().is_empty() {
            if let Some(note) = loader_note(engine, build, code) {
                return format!("{why}: {note}");
            }
        }
        why
    }
}

/// What Windows' loader said, in words. A program it refused reports only an exit code (`0xC0000135` a missing library,
/// `0xC0000139` a missing entry point) and no name, so Plinth says which of the engine's known runtime files are not on the search
/// path the spawned process is given (the executable's folder, the folders of the `runtime_dll:…` records, the `runtime_dir` and
/// the interpreter's folder — see [`crate::engine_build::dll_search_dirs`]). Those names are read from disk now, so a folder that
/// holds three of the four CUDA libraries is told about the fourth and never about all four (issue #124).
#[cfg(windows)]
fn loader_note(engine: EngineId, build: &InstalledBuild, code: i32) -> Option<String> {
    let (what, status) = match code as u32 {
        0xC000_0135 => ("a library it loads", "0xC0000135"),
        0xC000_0139 => ("a library it loads, or one of its entry points", "0xC0000139"),
        _ => return None,
    };
    let known: &[&str] = match engine {
        EngineId::Basalt => &["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll", "nvblas64_13.dll"],
        EngineId::Strata | EngineId::Polystrata => &["cudart64_13.dll", "cudart64_12.dll", "cublas64_13.dll", "cublasLt64_13.dll"],
        EngineId::LlamaCpp => &[],
        EngineId::Ninfer => &["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"],
        EngineId::Kvmem => &[],
    };
    let missing = crate::engine_build::missing_runtime_dlls(build, known);
    let dirs: Vec<String> = crate::engine_build::dll_search_dirs(build).iter().map(|d| d.display().to_string()).collect();
    let hint = match engine {
        EngineId::Basalt => "Install the pinned CUDA 13 runtime with `plinth engine install --engine basalt --only basalt-cuda`, which provides all four, or put the named file beside basalt.exe.",
        EngineId::Strata | EngineId::Polystrata => "These are the CUDA libraries of the engine package: install the engine again so its package is whole, or put the DLLs beside the executable.",
        EngineId::LlamaCpp => "Install the build again, or put the libraries it needs beside the executable.",
        EngineId::Ninfer => "Check that the NInfer engine folder still holds the CUDA DLLs that came with it; Plinth uses that folder in place.",
        EngineId::Kvmem => "Check that the KVMem package folder still holds the DLLs/ROCm runtime that came with it; Plinth uses that folder in place.",
    };
    Some(if missing.is_empty() {
        format!(
            "Windows could not start it because {what} is missing (the loader's {status}), and the loader does not say which one: every runtime file Plinth knows of for this engine is in {}. {hint}",
            dirs.join(", ")
        )
    } else {
        format!(
            "Windows could not start it because {what} is missing (the loader's {status}): {} not found in the folders the engine is started with ({}). Put {} there, beside {}. {hint}",
            missing.join(", "),
            dirs.join(", "),
            if missing.len() == 1 { "it" } else { "them" },
            build.server_exe.display()
        )
    })
}

fn step(sink: &dyn Progress, stage: &str, message: impl Into<String>) {
    sink.event(ProgressEvent { task: format!("update: {stage}"), done_bytes: 0, total_bytes: None, message: Some(message.into()) });
}

fn gb(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1} GB", n as f64 / 1e9)
    } else {
        format!("{:.1} MB", n as f64 / 1e6)
    }
}

/// Runs `exe args` with `extra` in front of PATH, a time limit and the output kept in `log_dir`. `(exit code, stdout then stderr)`.
fn run_probe(exe: &Path, args: &[&str], extra: &[PathBuf], log_dir: &Path, name: &str) -> std::result::Result<(i32, String), String> {
    if !exe.is_file() {
        return Err(format!("{} is missing", exe.display()));
    }
    // The folders the probe loads its libraries from, ahead of this process's own value of the loader's variable: `PATH` on
    // Windows, `LD_LIBRARY_PATH` on Linux (issue #124: the build's runtime was put on `PATH` only, which is no library path there).
    let lib_dirs = extra.to_vec();
    let lib_path = crate::platform::join_lib_path(&lib_dirs);
    let (so, se) = (log_dir.join(format!("{name}.stdout.log")), log_dir.join(format!("{name}.stderr.log")));
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .env(crate::platform::lib_path_var(), lib_path)
        .current_dir(exe.parent().unwrap_or(Path::new(".")))
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(&so).map_err(|e| e.to_string())?)
        .stderr(std::fs::File::create(&se).map_err(|e| e.to_string())?);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("{} could not be started: {e}", exe.display()))?;
    let deadline = Instant::now() + Duration::from_secs(60);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{} did not finish within a minute", exe.display()));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let mut out = std::fs::read_to_string(&so).unwrap_or_default();
    out.push_str(&std::fs::read_to_string(&se).unwrap_or_default());
    Ok((status.code().unwrap_or(-1), out))
}

/// A step of the update that went wrong: where, what to tell the window, what to tell a log.
pub(crate) struct OFail {
    step: &'static str,
    message: String,
    coded: Coded,
    smoke: Option<SmokeReport>,
}

impl OFail {
    fn new(step: &'static str, coded: Coded, message: impl Into<String>) -> Self {
        Self { step, message: message.into(), coded, smoke: None }
    }
}

enum UpdateOtherError {
    Fail(OFail),
    Cancelled,
}

impl From<OFail> for UpdateOtherError {
    fn from(f: OFail) -> Self {
        UpdateOtherError::Fail(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basalt_switch_owns_only_its_exact_write() {
        let engine = EngineId::Basalt;
        for case in ["unchanged", "another", "same", "away and back", "write failed"] {
            let temp = tempfile::tempdir().unwrap();
            let lib = crate::library::Library::new(temp.path());
            let updater = Updater::new(lib.clone(), &[], None).unwrap();
            active::write(&lib, engine, "old", Some("earlier"), "initial").unwrap();
            // The selection seen at the switch, not a snapshot from before installation.
            active::write(&lib, engine, "old", Some("latest"), "explicit").unwrap();
            let mut switch = None;
            updater.select_update_build(engine, "new", "old", "update", &mut switch).unwrap();
            let switch = switch.unwrap();
            switch.check().unwrap();
            if matches!(case, "another" | "away and back") {
                active::write(&lib, engine, "other", Some("new"), "explicit").unwrap();
            }
            if matches!(case, "same" | "away and back") {
                // Match every other field, including note and previous.
                active::write(&lib, engine, "new", Some("old"), "update").unwrap();
            }
            if case == "write failed" {
                std::fs::create_dir(lib.engines_dir(engine).join("active.json.tmp")).unwrap();
            }
            let before = active::read(&lib, engine).unwrap();
            let restored = switch.restore("recovery");
            if case == "unchanged" {
                let pointer = restored.unwrap();
                assert_eq!(pointer.active, "old");
                assert_eq!(pointer.previous.as_deref(), Some("latest"));
                assert_eq!(active::read(&lib, engine), Some(pointer));
                assert!(switch.restore("again").is_err());
            } else {
                assert!(restored.is_err(), "{case}");
                assert_eq!(active::read(&lib, engine), Some(before), "{case}");
            }
        }
    }

    #[test]
    fn v010_single_file_v2_pack_keeps_working_and_conflicts_are_reported() {
        let only_two = crate::basalt::format_versions_in("MAGIC = b\"BASALTMF\"\nVERSION = 2\n").unwrap();
        let v010 = crate::basalt::format_versions_in("MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n").unwrap();
        let only_three = crate::basalt::format_versions_in("VERSION = 3\n").unwrap();
        assert_eq!((v010.writes, v010.legacy), (3, Some(2)));
        assert!(v010.reads(2) && v010.reads(3));
        assert!(v010.reads_single_file(2) && !v010.reads_single_file(3), "v3 multi-part packs are not claimed as supported");
        assert_eq!(pack_compat(2, only_two).status, CompatStatus::Compatible);
        // v0.10's single-file v2 pack is read through its declared LEGACY_VERSION = 2, not because of its version string.
        let ok = pack_compat(2, v010);
        assert_eq!(ok.status, CompatStatus::Compatible);
        assert!(ok.detail.contains("format version 2") && ok.detail.contains("LEGACY_VERSION = 2") && !ok.detail.contains("converted again"), "{}", ok.detail);
        // v3-only (no legacy declaration) must not be blanket-relaxed to read v2.
        let c = pack_compat(2, only_three);
        assert_eq!(c.status, CompatStatus::NeedsConversion);
        assert_eq!(c.conversion_bytes, Some(36_880_329_671));
        assert_eq!(c.conversion_minutes, Some(60));
        assert!(c.detail.contains("does not declare") && c.detail.contains("never does that by itself"), "{}", c.detail);
        // Declared-readable v3 packs are written in parts; Plinth's single-file path must not claim them as compatible.
        let parts = pack_compat(3, v010);
        assert_eq!(parts.status, CompatStatus::NeedsConversion);
        assert!(parts.detail.contains("parts") && parts.detail.contains("single-file"), "{}", parts.detail);
        let parts_old = pack_compat(3, only_two);
        assert_eq!(parts_old.status, CompatStatus::NeedsConversion);
        assert!(parts_old.detail.contains("parts") && parts_old.detail.contains("single-file"), "{}", parts_old.detail);
        // Conflicting/unusable declarations are unknown rather than guessed from a version or filename.
        assert!(crate::basalt::format_versions_in("VERSION = 3\nLEGACY_VERSION = 3\n").is_none());
        assert!(crate::basalt::format_versions_in("VERSION = 3\nVERSION = 2\nLEGACY_VERSION = 2\n").is_none());
        assert!(crate::basalt::format_versions_in("VERSION = 3\nLEGACY_VERSION = 2\nLEGACY_VERSION = 1\n").is_none());
        assert!(crate::basalt::format_versions_in("VERSION = 3\nLEGACY_VERSION = oops\n").is_none());
        assert!(crate::basalt::format_versions_in("VERSION = 2\nLEGACY_VERSION = 3\n").is_none());
        assert!(crate::basalt::format_versions_in("MAGIC = b\"BASALTMF\"\n").is_none());
        // The real v0.10 file has trailing comments on both declarations; they are comments, not extra values.
        let commented = crate::basalt::format_versions_in(
            "VERSION = 3                                    # what a writer writes for a pack in parts\nLEGACY_VERSION = 2                             # what a writer writes for a pack of one file\n",
        );
        assert_eq!(commented, Some(v010));
        // A declared older format that is not the single-file container Plinth verifies is not called undeclared.
        let legacy_one = crate::basalt::format_versions_in("VERSION = 2\nLEGACY_VERSION = 1\n").unwrap();
        let older = pack_compat(1, legacy_one);
        assert_eq!(older.status, CompatStatus::NeedsConversion);
        assert!(older.detail.contains("declares it reads") && older.detail.contains("cannot verify") && !older.detail.contains("does not declare"), "{}", older.detail);
    }

    #[test]
    fn a_pack_of_the_same_format_version_keeps_working_and_another_does_not() {
        let two = crate::basalt::format_versions_in("VERSION = 2\n").unwrap();
        let three = crate::basalt::format_versions_in("VERSION = 3\n").unwrap();
        assert_eq!(pack_compat(2, two).status, CompatStatus::Compatible);
        let c = pack_compat(2, three);
        assert_eq!(c.status, CompatStatus::NeedsConversion);
        assert_eq!(c.conversion_bytes, Some(36_880_329_671));
        assert_eq!(c.conversion_minutes, Some(60));
        assert!(c.detail.contains("never does that by itself"));
    }

    #[test]
    fn a_pack_made_by_another_basalt_version_needs_conversion_whatever_its_format_version_is() {
        // for v0.7.x the conversion has Plinth's requantize step first, and the card says so with the bigger disk figure
        for release in ["v0.7.0", "v0.7.1"] {
            let c = pack_made_by_compat("v0.6.2", release);
            assert_eq!(c.status, CompatStatus::NeedsConversionRequant, "{release}");
            assert_eq!((c.conversion_bytes, c.conversion_minutes), (Some(BASALT_REQUANT_BYTES), Some(REQUANT_CONVERSION_MINUTES)));
            assert!(c.detail.contains("made by Basalt v0.6.2") && c.detail.contains("Q6_K") && c.detail.contains("Q8_0") && c.detail.contains("side file") && c.detail.contains("45 GB") && c.detail.contains("10 minutes") && c.detail.contains("never does that by itself"), "{}", c.detail);
        }
        assert_eq!(serde_json::to_value(CompatStatus::NeedsConversionRequant).unwrap(), "needs_conversion_requant");
        // a build that has no such check gets the plain card
        let c = pack_made_by_compat("v0.6.2", "v0.6.3");
        assert_eq!(c.status, CompatStatus::NeedsConversion);
        assert_eq!((c.conversion_bytes, c.conversion_minutes), (Some(36_880_329_671), Some(60)));
        assert!(c.detail.contains("made by Basalt v0.6.2") && c.detail.contains("37 GB") && c.detail.contains("never does that by itself"), "{}", c.detail);
    }

    #[test]
    fn the_card_for_a_file_no_conversion_can_fix_has_its_own_status_and_no_conversion_size() {
        let c = cannot_run_compat("v0.7.0", crate::basalt::LayerGroups { layers: 42, group: 4 });
        assert_eq!(c.status, CompatStatus::CannotRun);
        assert_eq!((c.conversion_bytes, c.conversion_minutes), (None, None));
        assert!(c.detail.contains("42 layers") && c.detail.contains("multiple of 4") && c.detail.contains("keeps using the old build"), "{}", c.detail);
        // the pinned file is not such a file: the trunk adapter makes it 40 layers, so its card is the conversion card
        assert!(crate::basalt::pinned_layer_groups_problem("v0.7.0").is_none());
    }

    #[test]
    fn small_rebuilds_and_unknowns_carry_their_numbers() {
        let s = polystrata_tokenizer_rebuild();
        assert_eq!((s.status, s.what.as_str()), (CompatStatus::SmallRebuild, "tokenizer"));
        assert_eq!((s.conversion_bytes, s.conversion_minutes), (Some(14_000_000), Some(1)));
        // `plinth engine check-updates` and `plinth engine update` print this detail verbatim
        // (crates/plinth-cli/src/engine_update.rs:161,282).
        assert!(s.detail.contains("may need a new tokenizer for some models"));
        assert!(s.detail.contains("Check that model's preparation status"));
        assert!(s.detail.contains("if it is already prepared, there is no need to rebuild it"));
        assert!(!s.detail.contains("The updated PolyStrata build needs a new tokenizer"));
        assert!(s.detail.contains("If the update restarts a running model"));
        assert!(s.detail.contains("Otherwise use Prepare"));
        assert!(s.detail.contains("plinth engine prepare"));
        assert!(s.detail.contains("API requests do not rebuild"));
        assert!(s.detail.contains("14 MB for the verified files"));
        assert!(s.detail.contains("the size may differ for your model"));
        assert!(!s.detail.contains("at the next start"));
        let u = DerivedCompat::new(CompatStatus::Unknown, "gguf", "x");
        assert_eq!((u.conversion_bytes, u.conversion_minutes), (None, None));
    }

    fn strata_updater() -> (tempfile::TempDir, Updater) {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let gh = GithubClient::new(&lib, &[], None).unwrap();
        let u = Updater::new(lib, &[], None).unwrap().with_github(gh);
        (t, u)
    }

    const ENGINE_SHA: &str = "09c07620d847c1baa2b82956fbd83fad15fd3d1831e06f42c0945c7934c5ab10";
    const CONTROL_SHA: &str = "dbdf09a219a4bd9268a260120a38e49bd502fc1d3633a83bb60361e9c67c46f1";

    /// The feed fixture, shaped for this platform (on Windows the windows-x86_64 entries, on
    /// Linux the linux-x86_64 ones — `strata_from` reads this platform's entries).
    fn strata_feed_text() -> String {
        let plat = if crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux { "linux-x86_64" } else { "windows-x86_64" };
        let ctl_ext = if plat == "linux-x86_64" { "tar.gz" } else { "zip" };
        let pkg = |shape: &str, variant: &str, name: &str, size: u64, sha: &str| serde_json::json!({ "shape": shape, "platform": plat, "variant": variant, "version": "0.1.75.1", "url": format!("releases/download/x/{name}"), "size": size, "sha256": sha });
        serde_json::json!({
            "shape_engines": { "packages": [
                pkg("q8_full", "cuda13", &format!("strata-q8-0.1.75.1-{plat}-cuda-cuda13.tar.gz"), 5, &"aa".repeat(32)),
                pkg("q4_lite", "cuda12", &format!("strata-q4-lite-0.1.75.1-{plat}-cuda-cuda12.tar.gz"), 1_029_183_555, &"ee".repeat(32)),
                pkg("q4_lite", "cuda13", &format!("strata-q4-lite-0.1.75.1-{plat}-cuda-cuda13.tar.gz"), 613_451_733, ENGINE_SHA),
            ] },
            "control": { "packages": [ { "platform": plat, "version": "0.1.75.2", "url": format!("releases/download/x/strata-control-0.1.75.2-{plat}.{ctl_ext}"), "size": 63_516_583, "sha256": CONTROL_SHA } ] },
        })
        .to_string()
    }

    #[test]
    fn two_new_strata_feeds_advance_the_package_without_client_changes() {
        let (_tmp, u) = strata_updater();
        let mut old = "0.1.77";
        for version in ["0.3.90", "0.3.91"] {
            let mut rel = strata_release_for(&format!("v{version}"), ENGINE_SHA);
            for a in &mut rel.assets { a.name = a.name.replace("0.1.75.1", version); }
            let feed = strata_feed_text().replace("0.1.75.1",version);
            let target = u.strata_from(&rel, &fetched(&u.gh.api), &feed, Backend::Cuda13).unwrap();
            assert!(target.checksum_trust().is_trusted());
            assert!(u.offered_is_newer(&installed(EngineId::Strata,old), &target));
            assert!(!u.offered_is_newer(&installed(EngineId::Strata,"0.5.0"), &target));
            old = version;
        }
    }

    fn strata_release_for(tag: &str, engine_sha: &str) -> github::GhRelease {
        let plat = if crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux { "linux-x86_64" } else { "windows-x86_64" };
        let ctl_ext = if plat == "linux-x86_64" { "tar.gz" } else { "zip" };
        let a = |name: &str, size: u64, sha: &str| github::GhAsset { name: name.into(), size, digest: Some(format!("sha256:{sha}")), browser_download_url: format!("https://github.com/Niko1221/Strata/releases/download/{tag}/{name}") };
        github::GhRelease {
            tag_name: tag.into(),
            name: None,
            html_url: format!("https://github.com/Niko1221/Strata/releases/tag/{tag}"),
            published_at: None,
            body: Some("The notes still say engine 0.1.74.".into()),
            prerelease: false,
            assets: vec![
                a(&format!("strata-q4-lite-0.1.75.1-{plat}-cuda-cuda13.tar.gz"), 613_451_733, engine_sha),
                a(&format!("strata-q4-lite-0.1.75.1-{plat}-cuda-cuda12.tar.gz"), 1_029_183_555, &"ee".repeat(32)),
                a(&format!("strata-control-0.1.75.2-{plat}.{ctl_ext}"), 63_516_583, CONTROL_SHA),
            ],
        }
    }

    #[test]
    fn strata_reuses_an_engine_archive_from_the_verified_producer_release() {
        let (_tmp, u) = strata_updater();
        let mut app = strata_release_for("v0.2.31", ENGINE_SHA);
        let previous = strata_release_for("v0.2.30", ENGINE_SHA);
        let engine = &previous.assets[0];
        let feed = strata_feed_text().replace(&format!("releases/download/x/{}", engine.name), &engine.browser_download_url);
        app.assets.retain(|a| a.name != engine.name);

        let official = fetched(&u.gh.api);
        let current = u.strata_from_with(&app, &official, &feed, Backend::Cuda13, |tag| {
            assert_eq!(tag, "v0.2.30");
            Some(strata_release_for(tag, ENGINE_SHA))
        }).unwrap();
        assert_eq!(current.release_tag, "v0.2.31");
        assert_eq!(current.files[0].url, engine.browser_download_url);
        assert_eq!(current.files[0].trust, ChecksumTrust::GithubOfficial);
        assert!(current.files[1].url.contains("/v0.2.31/"));
        assert!(u.offered_is_newer(&installed(EngineId::Strata, "0.1.74"), &current));
        assert!(!u.offered_is_newer(&installed(EngineId::Strata, "0.1.75.1"), &current));

        let wrong = u.strata_from_with(&app, &official, &feed, Backend::Cuda13, |tag| {
            Some(strata_release_for(tag, &"bb".repeat(32)))
        }).unwrap_err();
        assert!(wrong.to_string().contains("disagree"), "{wrong}");
        assert!(u.strata_from_with(&app, &official, &feed, Backend::Cuda13, |_| None).is_err());
        let mirror = fetched("https://mirror.example/https://api.github.com");
        let feed_asset = github::GhAsset {
            name: "strata-feed.json".into(),
            size: feed.len() as u64,
            digest: Some(format!("sha256:{}", sha256_hex(feed.as_bytes()))),
            browser_download_url: format!("https://github.com/{STRATA_REPO}/releases/download/v0.2.31/strata-feed.json"),
        };
        let mut corroborated = app.clone();
        corroborated.assets.push(feed_asset);
        let matched = u.strata_from_with(&app, &mirror, &feed, Backend::Cuda13, |tag| match tag {
            "v0.2.31" => Some(corroborated.clone()),
            "v0.2.30" => Some(previous.clone()),
            _ => panic!("unexpected release lookup"),
        }).unwrap();
        assert_eq!(matched.files[0].trust, ChecksumTrust::GithubOfficial);
        assert_eq!(matched.files[1].trust, ChecksumTrust::MirrorOnly);

        for answer in [None, Some(app.clone())] {
            assert!(u.strata_from_with(&app, &mirror, &feed, Backend::Cuda13, |tag| {
                assert_eq!(tag, "v0.2.31", "a feed without official corroboration cannot select a producer");
                answer.clone()
            }).is_err());
        }
        assert!(u.strata_from_with(&app, &mirror, &format!("{feed} "), Backend::Cuda13, |tag| {
            assert_eq!(tag, "v0.2.31", "a different feed cannot select a producer");
            Some(corroborated.clone())
        }).is_err());
    }

    fn fetched(via: &str) -> github::Fetched {
        github::Fetched { body: String::new(), origin: FetchOrigin::Network, via: via.into(), age_secs: 0, note: None }
    }

    fn installed(engine: EngineId, version: &str) -> InstalledBuild {
        let root = PathBuf::from("X:/lib/engines").join(version);
        InstalledBuild {
            build: BuildRef { engine, version: version.into(), backend: Backend::Cuda13 },
            root: root.clone(),
            bin_dir: root.clone(),
            server_exe: root.join("e.exe"),
            commit: None,
            components: Default::default(),
            mode: InstallMode::Downloaded,
        }
    }

    const UNIFIED_HIP_NAME: &str = "strata-q4-lite-0.1.89-windows-x86_64-hip.tar.gz";
    const UNIFIED_HIP_URL: &str = "https://github.com/Niko1221/Strata/releases/download/v0.2.37/strata-q4-lite-0.1.89-windows-x86_64-hip.tar.gz";
    const UNIFIED_HIP_SHA: &str = "ed787a50c714c7f2b7a191548d62dcd8ad63e4f8665c5a7df0aaeed24374efde";
    const UNIFIED_HIP_SIZE: u64 = 855_035_499;
    const UNIFIED_HIP_MANIFEST_SHA: &str = "a9c480e4f46bfa395ac360beef1840570fed1671b60d686a62a281c14734d457";
    const UNIFIED_ARCHS: &[&str] = &[
        "gfx1030", "gfx1031", "gfx1032", "gfx1100", "gfx1101", "gfx1102",
        "gfx1103", "gfx1150", "gfx1151", "gfx1200", "gfx1201",
    ];
    const CONTROL_190_NAME: &str = "strata-control-0.1.90-windows-x86_64.zip";
    const CONTROL_190_SHA: &str = "c0f413bd9fbdcb667bf7b19e3c4a9fdba8c4b8e616a0cee4444f024c6a8958cc";
    const CONTROL_190_SIZE: u64 = 64_075_830;

    fn unified_hip_row_with(archs: &[&str]) -> Value {
        serde_json::json!({
            "shape": "q4_lite", "platform": "windows-x86_64", "backend": "hip", "variant": "",
            "archs": archs, "version": "0.1.89",
            "build_id": "564dec055441+rocm10.2.0-win-x86_64",
            "manifest_sha256": UNIFIED_HIP_MANIFEST_SHA, "format": "tar.gz",
            "min_runtime": "0.1.84", "url": UNIFIED_HIP_URL,
            "size": UNIFIED_HIP_SIZE, "sha256": UNIFIED_HIP_SHA,
        })
    }

    fn unified_hip_row() -> Value {
        unified_hip_row_with(UNIFIED_ARCHS)
    }

    fn dedicated_windows_hip_rows() -> Vec<Value> {
        vec![
            serde_json::json!({
                "shape": "q4_lite", "platform": "windows-x86_64", "backend": "hip", "variant": "rdna2",
                "archs": ["gfx1030", "gfx1031", "gfx1032"], "version": "0.1.85",
                "url": "strata-q4-lite-0.1.85-windows-x86_64-hip-rdna2.tar.gz",
                "size": 192_599_920u64, "sha256": "a4a502932bd29fea0ec8d6639f3121e90f9c5bb0f3c6bce0c14ba28d8961a279",
                "min_runtime": "0.1.84",
            }),
            serde_json::json!({
                "shape": "q4_lite", "platform": "windows-x86_64", "backend": "hip", "variant": "rdna3",
                "archs": ["gfx1100", "gfx1101", "gfx1102", "gfx1151"], "version": "0.1.85",
                "url": "strata-q4-lite-0.1.85-windows-x86_64-hip-rdna3.tar.gz",
                "size": 257_580_325u64, "sha256": "852ce22de71fdc0da7d34c94afc6819bcc6cdfe53e39933711d8520eb7c91d33",
                "min_runtime": "0.1.84",
            }),
            serde_json::json!({
                "shape": "q4_lite", "platform": "windows-x86_64", "backend": "hip", "variant": "rx9070",
                "archs": ["gfx1200", "gfx1201"], "version": "0.1.85",
                "url": "strata-q4-lite-0.1.85-windows-x86_64-hip-rx9070.tar.gz",
                "size": 560_089_152u64, "sha256": "e648c2e38128c0dc74b083bfc394cfdb7f2e1afe076d057727a8014953bfd142",
                "min_runtime": "0.1.84",
            }),
            serde_json::json!({
                "shape": "q4_lite", "platform": "windows-x86_64", "backend": "hip", "variant": "strixpoint",
                "archs": ["gfx1150"], "version": "0.1.85",
                "url": "strata-q4-lite-0.1.85-windows-x86_64-hip-strixpoint.tar.gz",
                "size": 147_423_468u64, "sha256": "f5492a31869175b1a2edb08f885a23f2f6663699fb378ea52e590c0cea10ea4b",
                "min_runtime": "0.1.84",
            }),
        ]
    }

    fn strata_feed_document(engine_rows: Vec<Value>) -> String {
        serde_json::to_string(&serde_json::json!({
            "schema_version": 1, "feed": "strata-updates", "channel": "stable", "sequence": 164,
            "engine": {"packages": []}, "dsv41": {"packages": []}, "drafters": {"packages": []},
            "shape_engines": {"packages": engine_rows},
            "control": {"version": "0.1.90", "packages": [{
                "entry": "strata.py", "format": "zip", "platform": "windows-x86_64",
                "url": CONTROL_190_NAME, "size": CONTROL_190_SIZE, "sha256": CONTROL_190_SHA,
            }]},
        }))
        .unwrap()
    }

    fn strata_release_with(tag: &str, assets: &[(&str, u64, &str)]) -> github::GhRelease {
        github::GhRelease {
            tag_name: tag.into(),
            name: None,
            html_url: format!("https://github.com/{STRATA_REPO}/releases/tag/{tag}"),
            published_at: None,
            body: None,
            prerelease: false,
            assets: assets
                .iter()
                .map(|(name, size, sha)| github::GhAsset {
                    name: (*name).into(),
                    size: *size,
                    digest: Some(format!("sha256:{sha}")),
                    browser_download_url: format!("https://github.com/{STRATA_REPO}/releases/download/{tag}/{name}"),
                })
                .collect(),
        }
    }

    fn strata_release_json(tag: &str, assets: Vec<Value>) -> Value {
        serde_json::json!({
            "tag_name": tag, "name": tag,
            "html_url": format!("https://github.com/{STRATA_REPO}/releases/tag/{tag}"),
            "published_at": null, "body": "", "prerelease": false, "assets": assets,
        })
    }

    fn gh_asset_json(tag: &str, name: &str, size: u64, sha: &str) -> Value {
        serde_json::json!({
            "name": name, "size": size, "digest": format!("sha256:{sha}"),
            "browser_download_url": format!("https://github.com/{STRATA_REPO}/releases/download/{tag}/{name}"),
        })
    }

    fn serve_strata_release_fixture(feed: &str, previous_sha: Option<&str>) -> std::net::SocketAddr {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let feed_sha = sha256_hex(feed.as_bytes());
        let latest = strata_release_json(
            "v0.2.38",
            vec![
                gh_asset_json("v0.2.38", "strata-feed.json", feed.len() as u64, &feed_sha),
                gh_asset_json("v0.2.38", CONTROL_190_NAME, CONTROL_190_SIZE, CONTROL_190_SHA),
            ],
        )
        .to_string();
        let previous = previous_sha.map(|sha| {
            strata_release_json(
                "v0.2.37",
                vec![gh_asset_json("v0.2.37", UNIFIED_HIP_NAME, UNIFIED_HIP_SIZE, sha)],
            )
            .to_string()
        });
        let feed = feed.to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 { break; }
                    request.push_str(&line);
                    if line == "\r\n" || line == "\n" { break; }
                }
                let path = request.split_whitespace().nth(1).unwrap_or("");
                let (status, body) = if path.contains("/releases/tags/v0.2.37") {
                    match &previous {
                        Some(b) => ("200 OK", b.clone()),
                        None => ("404 Not Found", String::new()),
                    }
                } else if path.contains("/releases/latest") {
                    if path.starts_with("/http") {
                        ("404 Not Found", String::new())
                    } else {
                        ("200 OK", latest.clone())
                    }
                } else if path.contains("strata-feed.json") {
                    ("200 OK", feed.clone())
                } else {
                    ("404 Not Found", String::new())
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        addr
    }

    fn strata_updater_for_server(addr: std::net::SocketAddr) -> (tempfile::TempDir, Updater) {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let mirror = format!("http://{addr}");
        let gh = GithubClient::new(&lib, std::slice::from_ref(&mirror), None)
            .unwrap()
            .for_manifest_test(addr)
            .with_bases(&mirror, "https://github.com");
        let u = Updater::new(lib, &[mirror], None).unwrap().with_github(gh);
        (t, u)
    }

    #[test]
    fn windows_unified_hip_selection_is_metadata_driven_and_unambiguous() {
        use crate::platform::HostPlatform;
        let win = HostPlatform::Windows;
        let linux = HostPlatform::Linux;
        let feed = serde_json::json!({"shape_engines": {"packages": [unified_hip_row()]}});
        for (backend, arch) in [
            (Backend::HipRdna2, "gfx1030"),
            (Backend::HipRdna3, "gfx1100"),
            (Backend::HipRdna3, "gfx1151"),
            (Backend::HipRdna4, "gfx1200"),
            (Backend::HipRdna4, "gfx1201"),
        ] {
            let row = select_strata_engine_package(&feed, backend, win).unwrap();
            assert_eq!(row["version"], "0.1.89");
            assert_eq!(row["url"], UNIFIED_HIP_URL);
            assert!(UNIFIED_ARCHS.contains(&arch));
        }
        let only_1201 = serde_json::json!({"shape_engines": {"packages": [unified_hip_row_with(&["gfx1201"])]}});
        assert_eq!(select_strata_engine_package(&only_1201, Backend::HipRdna4, win).unwrap()["url"], UNIFIED_HIP_URL);
        let wrong_gfx = serde_json::json!({"shape_engines": {"packages": [unified_hip_row_with(&["gfx1100"])]}});
        for backend in [Backend::HipRdna2, Backend::HipRdna4] {
            let err = select_strata_engine_package(&wrong_gfx, backend, win).unwrap_err().to_string();
            assert!(err.contains("no Qwen4 engine package"), "{err}");
        }
        for (field, value) in [
            ("platform", serde_json::json!("linux-x86_64")),
            ("shape", serde_json::json!("hy4")),
            ("backend", serde_json::json!("cuda")),
            ("variant", serde_json::json!("rx9070")),
            ("archs", serde_json::json!([])),
        ] {
            let mut row = unified_hip_row();
            row[field] = value;
            let bad = serde_json::json!({"shape_engines": {"packages": [row]}});
            assert!(select_strata_engine_package(&bad, Backend::HipRdna4, win).is_err(), "wrong {field} must not match");
        }
        let duplicate = serde_json::json!({"shape_engines": {"packages": [unified_hip_row(), unified_hip_row()]}});
        let err = select_strata_engine_package(&duplicate, Backend::HipRdna4, win).unwrap_err().to_string();
        assert!(err.contains("more than one Qwen4 engine package") && err.contains("refusing to guess"), "{err}");
        let dedicated = dedicated_windows_hip_rows();
        let mixed = serde_json::json!({"shape_engines": {"packages": [dedicated[2].clone(), unified_hip_row()]}});
        let chosen = select_strata_engine_package(&mixed, Backend::HipRdna4, win).unwrap();
        assert_eq!(chosen["version"], "0.1.89", "the newer unified package wins over the older dedicated one");
        assert_eq!(chosen["url"], UNIFIED_HIP_URL);
        let mut old_same = dedicated[2].clone();
        old_same["version"] = serde_json::json!("0.1.89");
        old_same["url"] = serde_json::json!("strata-q4-lite-0.1.89-windows-x86_64-hip-rx9070.tar.gz");
        let same_version = serde_json::json!({"shape_engines": {"packages": [old_same, unified_hip_row()]}});
        let err = select_strata_engine_package(&same_version, Backend::HipRdna4, win).unwrap_err().to_string();
        assert!(err.contains("more than one Qwen4 engine package") && err.contains("0.1.89") && err.contains("refusing to guess"), "{err}");
        // The old Linux dedicated names keep working on Linux and never match Windows.
        let linux_row = serde_json::json!({"shape": "q4_lite", "platform": "linux-x86_64", "backend": "hip", "variant": "rx9070", "archs": ["gfx1200", "gfx1201"], "version": "0.1.89", "url": "strata-q4-lite-0.1.89-linux-x86_64-hip-rx9070.tar.gz", "size": 8, "sha256": "a".repeat(64)});
        let linux_feed = serde_json::json!({"shape_engines": {"packages": [linux_row]}});
        assert!(select_strata_engine_package(&linux_feed, Backend::HipRdna4, linux).is_ok());
        assert!(select_strata_engine_package(&linux_feed, Backend::HipRdna4, win).is_err());
    }

    #[test]
    fn strata_multiple_versions_choose_unique_latest_and_reject_bad_rows() {
        use crate::platform::HostPlatform;
        let win = HostPlatform::Windows;
        let linux = HostPlatform::Linux;
        let sha = "aa".repeat(32);
        let row = |platform: &str, suffix: &str, version: &str| {
            serde_json::json!({
                "shape": "q4_lite", "platform": platform, "backend": "cuda", "variant": "",
                "archs": ["gfx1201"], "version": version,
                "url": format!("strata-q4-lite-{version}-{platform}-{suffix}.tar.gz"),
                "size": 8, "sha256": sha, "min_runtime": null,
            })
        };
        let mut rows = vec![
            // CUDA 12 Windows newest first; Linux oldest first.
            row("windows-x86_64", "cuda-cuda12", "0.1.89"),
            row("windows-x86_64", "cuda-cuda12", "0.1.79"),
            row("linux-x86_64", "cuda-cuda12", "0.1.79"),
            row("linux-x86_64", "cuda-cuda12", "0.1.89"),
            // CUDA 13 Windows newest first; Linux oldest first.
            row("windows-x86_64", "cuda-cuda13", "0.1.89"),
            row("windows-x86_64", "cuda-cuda13", "0.1.79"),
            row("linux-x86_64", "cuda-cuda13", "0.1.79"),
            row("linux-x86_64", "cuda-cuda13", "0.1.89"),
            // SYCL keeps the non-port packages; the higher port variant must not match.
            row("windows-x86_64", "sycl", "0.1.74"),
            row("windows-x86_64", "sycl", "0.1.89"),
            row("windows-x86_64", "sycl-port", "0.1.99"),
            row("linux-x86_64", "sycl-port", "0.1.99"),
            row("linux-x86_64", "sycl", "0.1.84"),
            row("linux-x86_64", "sycl", "0.1.74"),
        ];
        rows.extend(dedicated_windows_hip_rows());
        rows.push(unified_hip_row());
        let feed = serde_json::json!({"shape_engines": {"packages": rows}});
        for (platform, backend, version, url_suffix) in [
            (win, Backend::Cuda12, "0.1.89", "windows-x86_64-cuda-cuda12.tar.gz"),
            (linux, Backend::Cuda12, "0.1.89", "linux-x86_64-cuda-cuda12.tar.gz"),
            (win, Backend::Cuda13, "0.1.89", "windows-x86_64-cuda-cuda13.tar.gz"),
            (linux, Backend::Cuda13, "0.1.89", "linux-x86_64-cuda-cuda13.tar.gz"),
            (win, Backend::Sycl, "0.1.89", "windows-x86_64-sycl.tar.gz"),
            (linux, Backend::Sycl, "0.1.84", "linux-x86_64-sycl.tar.gz"),
            (win, Backend::HipRdna2, "0.1.89", UNIFIED_HIP_NAME),
            (win, Backend::HipRdna3, "0.1.89", UNIFIED_HIP_NAME),
            (win, Backend::HipRdna4, "0.1.89", UNIFIED_HIP_NAME),
        ] {
            let selected = select_strata_engine_package(&feed, backend, platform).unwrap();
            assert_eq!(selected["version"], version, "{platform:?} {backend:?}");
            assert!(selected["url"].as_str().unwrap().ends_with(url_suffix), "{platform:?} {backend:?}: {selected}");
        }
        // Same version across old and new rows is still an identity ambiguity.
        let mut same_old = dedicated_windows_hip_rows().remove(2);
        same_old["version"] = serde_json::json!("0.1.89");
        same_old["url"] = serde_json::json!("strata-q4-lite-0.1.89-windows-x86_64-hip-rx9070.tar.gz");
        let same = serde_json::json!({"shape_engines": {"packages": [unified_hip_row(), same_old]}});
        let err = select_strata_engine_package(&same, Backend::HipRdna4, win).unwrap_err().to_string();
        assert!(err.contains("more than one Qwen4 engine package") && err.contains("refusing to guess"), "{err}");
        // Different version kinds have no defined order.
        let unordered = serde_json::json!({"shape_engines": {"packages": [
            row("windows-x86_64", "cuda-cuda13", "0.1.89"),
            row("windows-x86_64", "cuda-cuda13", "b12971"),
        ]}});
        let err = select_strata_engine_package(&unordered, Backend::Cuda13, win).unwrap_err().to_string();
        assert!(err.contains("versions cannot be ordered") && err.contains("refusing to guess"), "{err}");
        // Every malformed matching candidate fails the choice; the valid newer row is not a fallback excuse.
        for (field, value, why) in [
            ("sha256", serde_json::Value::Null, "missing sha256"),
            ("size", serde_json::json!(0), "zero size"),
            ("version", serde_json::json!("latest"), "invalid version"),
            ("min_runtime", serde_json::json!("bad"), "invalid min_runtime"),
        ] {
            let mut bad = row("windows-x86_64", "cuda-cuda13", "0.1.89");
            let mut older = row("windows-x86_64", "cuda-cuda13", "0.1.84");
            if field == "version" {
                // Keep the archive name matching the CUDA 13 filename rule while corrupting the version field.
                older = row("windows-x86_64", "cuda-cuda13", "0.1.89");
                older["version"] = serde_json::json!("latest");
                bad = row("windows-x86_64", "cuda-cuda13", "0.1.89");
                bad["version"] = serde_json::json!("0.1.84");
            } else {
                older[field] = value;
            }
            let bad_feed = serde_json::json!({"shape_engines": {"packages": [bad, older]}});
            let err = select_strata_engine_package(&bad_feed, Backend::Cuda13, win).unwrap_err().to_string();
            assert!(err.contains("invalid or incomplete Qwen4 engine package") && err.contains(why), "{field}: {err}");
        }
    }

    #[test]
    fn strata_final_versions_outrank_same_version_prereleases_in_both_feed_orders() {
        use crate::platform::HostPlatform;
        let win = HostPlatform::Windows;
        let row = |version: &str, name_version: Option<&str>| {
            let mut r = unified_hip_row();
            r["version"] = serde_json::json!(version);
            r["url"] = serde_json::json!(format!(
                "https://github.com/Niko1221/Strata/releases/download/v0.2.37/strata-q4-lite-{}-windows-x86_64-hip.tar.gz",
                name_version.unwrap_or(version)
            ));
            r
        };
        // Same base version: 0.1.89-rc.1 must not outrank the final 0.1.89 in either feed order.
        let rc = row("0.1.89-rc.1", None);
        let final_release = row("0.1.89", None);
        for packages in [vec![rc.clone(), final_release.clone()], vec![final_release.clone(), rc.clone()]] {
            let feed = serde_json::json!({"shape_engines": {"packages": packages}});
            let chosen = select_strata_engine_package(&feed, Backend::HipRdna4, win).unwrap();
            assert_eq!(chosen["version"], "0.1.89", "the unique comparable final release wins over its RC: {chosen}");
            assert_eq!(chosen["url"], UNIFIED_HIP_URL);
        }
        // The four-part numeric revision is compared by the Strata component order, not as an
        // RC suffix: 0.1.75.1 is a final revision above 0.1.75-rc.1.
        let four_part = row("0.1.75.1", None);
        let rc_short = row("0.1.75-rc.1", None);
        for packages in [vec![rc_short.clone(), four_part.clone()], vec![four_part.clone(), rc_short.clone()]] {
            let feed = serde_json::json!({"shape_engines": {"packages": packages}});
            let chosen = select_strata_engine_package(&feed, Backend::HipRdna4, win).unwrap();
            assert_eq!(chosen["version"], "0.1.75.1", "component_order keeps four-part final revisions above RC: {chosen}");
        }
        // Same-version different identity is still an ambiguity, including duplicate RC rows.
        let duplicate_rc = serde_json::json!({"shape_engines": {"packages": [rc.clone(), rc.clone()]}});
        let err = select_strata_engine_package(&duplicate_rc, Backend::HipRdna4, win).unwrap_err().to_string();
        assert!(err.contains("more than one Qwen4 engine package") && err.contains("refusing to guess"), "{err}");
        // Unorderable versions are still refused (kept from the selector's existing constraints).
        let unordered = serde_json::json!({"shape_engines": {"packages": [
            row("0.1.89", None),
            row("b12971", None),
        ]}});
        let err = select_strata_engine_package(&unordered, Backend::HipRdna4, win).unwrap_err().to_string();
        assert!(err.contains("cannot be ordered") && err.contains("refusing to guess"), "{err}");
    }

    #[test]
    fn strata_windows_hip_update_keeps_dedicated_and_resolves_unified_cross_release_feed() {
        use crate::platform::HostPlatform;
        let (_tmp, u) = strata_updater();
        let win = HostPlatform::Windows;
        let old_feed = strata_feed_document(dedicated_windows_hip_rows());
        let mut old_assets: Vec<(&str, u64, &str)> = vec![
            ("strata-q4-lite-0.1.85-windows-x86_64-hip-rdna2.tar.gz", 192_599_920, "a4a502932bd29fea0ec8d6639f3121e90f9c5bb0f3c6bce0c14ba28d8961a279"),
            ("strata-q4-lite-0.1.85-windows-x86_64-hip-rdna3.tar.gz", 257_580_325, "852ce22de71fdc0da7d34c94afc6819bcc6cdfe53e39933711d8520eb7c91d33"),
            ("strata-q4-lite-0.1.85-windows-x86_64-hip-rx9070.tar.gz", 560_089_152, "e648c2e38128c0dc74b083bfc394cfdb7f2e1afe076d057727a8014953bfd142"),
            ("strata-q4-lite-0.1.85-windows-x86_64-hip-strixpoint.tar.gz", 147_423_468, "f5492a31869175b1a2edb08f885a23f2f6663699fb378ea52e590c0cea10ea4b"),
        ];
        old_assets.push((CONTROL_190_NAME, CONTROL_190_SIZE, CONTROL_190_SHA));
        let old_rel = strata_release_with("v0.2.35", &old_assets);
        for (backend, name) in [
            (Backend::HipRdna2, "strata-q4-lite-0.1.85-windows-x86_64-hip-rdna2.tar.gz"),
            (Backend::HipRdna3, "strata-q4-lite-0.1.85-windows-x86_64-hip-rdna3.tar.gz"),
            (Backend::HipRdna4, "strata-q4-lite-0.1.85-windows-x86_64-hip-rx9070.tar.gz"),
        ] {
            let t = u
                .strata_from_with_platform(&old_rel, &fetched(github::DEFAULT_API), &old_feed, backend, win, |_| panic!("same release must not ask a producer"))
                .unwrap();
            assert_eq!((t.version.as_str(), t.backend, t.files[0].name.as_str()), ("0.1.85", backend, name));
        }
        let latest_feed = strata_feed_document(vec![unified_hip_row()]);
        let latest_rel = strata_release_with("v0.2.38", &[(CONTROL_190_NAME, CONTROL_190_SIZE, CONTROL_190_SHA)]);
        let previous_rel = strata_release_with("v0.2.37", &[(UNIFIED_HIP_NAME, UNIFIED_HIP_SIZE, UNIFIED_HIP_SHA)]);
        let target = u
            .strata_from_with_platform(&latest_rel, &fetched(github::DEFAULT_API), &latest_feed, Backend::HipRdna4, win, |tag| {
                assert_eq!(tag, "v0.2.37");
                Some(previous_rel.clone())
            })
            .unwrap();
        assert_eq!((target.version.as_str(), target.release_tag.as_str(), target.backend), ("0.1.89", "v0.2.38", Backend::HipRdna4));
        assert_eq!(target.control_version.as_deref(), Some("0.1.90"));
        let engine = &target.files[0];
        assert_eq!((engine.name.as_str(), engine.size, engine.sha256.as_deref()), (UNIFIED_HIP_NAME, UNIFIED_HIP_SIZE, Some(UNIFIED_HIP_SHA)));
        assert_eq!(engine.url, UNIFIED_HIP_URL, "the feed's v0.2.37 URL is kept, never rebuilt from the latest tag");
        assert_eq!(engine.trust, ChecksumTrust::GithubOfficial);
        assert!(target.files.iter().all(|f| f.trust.is_trusted()));
        let mut old = installed(EngineId::Strata, "0.1.85");
        old.build.backend = Backend::HipRdna4;
        assert!(u.offered_is_newer(&old, &target));
        let mut current = old.clone();
        current.build.version = "0.1.89".into();
        assert!(!u.offered_is_newer(&current, &target));
        let wrong = strata_release_with("v0.2.37", &[(UNIFIED_HIP_NAME, UNIFIED_HIP_SIZE, &"bb".repeat(32))]);
        let err = u
            .strata_from_with_platform(&latest_rel, &fetched(github::DEFAULT_API), &latest_feed, Backend::HipRdna4, win, |_| Some(wrong.clone()))
            .unwrap_err();
        assert!(err.to_string().contains("disagree"), "{err}");
        let err = u
            .strata_from_with_platform(&latest_rel, &fetched(github::DEFAULT_API), &latest_feed, Backend::HipRdna4, win, |_| None)
            .unwrap_err();
        assert!(err.to_string().contains("could not verify the reused Strata engine archive"), "{err}");
    }

    #[test]
    fn strata_windows_unified_hip_pair_offer_resolves_install_from_trusted_feed() {
        use crate::platform::HostPlatform;
        let feed = strata_feed_document(vec![unified_hip_row()]);
        let addr = serve_strata_release_fixture(&feed, Some(UNIFIED_HIP_SHA));
        let (_tmp, u) = strata_updater_for_server(addr);
        let offer = u.trusted_strata_pair_offer_for_platform(Backend::HipRdna4, false, HostPlatform::Windows).unwrap();
        assert_eq!(offer.backend, Backend::HipRdna4);
        assert_eq!(offer.engine.key.version, "0.1.89");
        assert_eq!(offer.engine.source.name, UNIFIED_HIP_NAME);
        assert_eq!(offer.engine.source.tag, "v0.2.37");
        assert_eq!(offer.engine.source.url, UNIFIED_HIP_URL);
        assert_eq!((offer.engine.source.size, offer.engine.source.sha256.as_str()), (UNIFIED_HIP_SIZE, UNIFIED_HIP_SHA));
        assert_eq!(offer.engine.release, "v0.2.38");
        assert!(offer.engine.archs.iter().any(|a| a == "gfx1201"));
        assert_eq!(offer.control.source.name, CONTROL_190_NAME);
        assert_eq!(offer.control.source.tag, "v0.2.38");
        assert_eq!(offer.control.key.version, "0.1.90");
        assert_eq!(offer.control.source.sha256, CONTROL_190_SHA);
        for (asset, target) in [(&offer.engine, &offer.engine_target), (&offer.control, &offer.control_target)] {
            assert_eq!((target.name.as_str(), target.url.as_str(), target.size), (asset.source.name.as_str(), asset.source.url.as_str(), asset.source.size));
            assert_eq!(target.sha256.as_deref(), Some(asset.source.sha256.as_str()));
            assert!(target.trust.is_trusted());
        }
    }

    #[test]
    fn strata_windows_unified_hip_pair_offer_refuses_missing_mismatched_or_ambiguous_feed() {
        use crate::platform::HostPlatform;
        let feed = strata_feed_document(vec![unified_hip_row()]);
        let wrong = "bb".repeat(32);
        let addr = serve_strata_release_fixture(&feed, Some(&wrong));
        let (_tmp, u) = strata_updater_for_server(addr);
        let err = u.trusted_strata_pair_offer_for_platform(Backend::HipRdna4, false, HostPlatform::Windows).unwrap_err();
        assert!(err.to_string().contains("disagree"), "{err}");
        let addr = serve_strata_release_fixture(&feed, None);
        let (_tmp, u) = strata_updater_for_server(addr);
        let err = u.trusted_strata_pair_offer_for_platform(Backend::HipRdna4, false, HostPlatform::Windows).unwrap_err();
        assert!(err.to_string().contains("could not verify the reused Strata engine archive"), "{err}");
        let duplicate_feed = strata_feed_document(vec![unified_hip_row(), unified_hip_row()]);
        let addr = serve_strata_release_fixture(&duplicate_feed, Some(UNIFIED_HIP_SHA));
        let (_tmp, u) = strata_updater_for_server(addr);
        let err = u.trusted_strata_pair_offer_for_platform(Backend::HipRdna4, false, HostPlatform::Windows).unwrap_err();
        assert!(err.to_string().contains("more than one Qwen4 engine package") && err.to_string().contains("refusing to guess"), "{err}");
        let wrong_gfx_feed = strata_feed_document(vec![unified_hip_row_with(&["gfx1100"])]);
        let addr = serve_strata_release_fixture(&wrong_gfx_feed, Some(UNIFIED_HIP_SHA));
        let (_tmp, u) = strata_updater_for_server(addr);
        let err = u.trusted_strata_pair_offer_for_platform(Backend::HipRdna4, false, HostPlatform::Windows).unwrap_err();
        assert!(err.to_string().contains("no Qwen4 engine package"), "{err}");
    }

    /// Issue #124: a program Windows refused to load reports only an exit code, so the start-up test says which of the build's
    /// known runtime files are not where Windows looks, and which pinned part provides them. The probe's own answer stays first.
    #[cfg(windows)]
    #[test]
    fn a_loader_failure_is_named_with_the_runtime_files_that_are_missing() {
        let t = tempfile::tempdir().unwrap();
        let mut b = installed(EngineId::Basalt, "v0.7.1");
        b.root = t.path().to_path_buf();
        b.bin_dir = t.path().to_path_buf();
        b.server_exe = t.path().join("basalt.exe");
        let code = 0xC000_0135u32 as i32;
        let note = loader_note(EngineId::Basalt, &b, code).expect("a loader failure");
        assert!(note.contains("0xC0000135") && note.contains("basalt-cuda"), "{note}");
        // an ordinary exit code is not a loader failure
        assert!(loader_note(EngineId::Basalt, &b, 1).is_none());
        // the probe's own words come first, and a probe that printed something keeps them as they are
        let why = probe_failure(EngineId::Basalt, &b, code, "", "basalt did not list its flags (exit -1073741515)".into());
        assert!(why.starts_with("basalt did not list its flags") && why.contains("0xC0000135"), "{why}");
        assert_eq!(probe_failure(EngineId::Basalt, &b, code, "some output", "it said some output".into()), "it said some output");
        // a runtime folder beside the build is where Windows looks, so nothing is called missing when the DLLs are there
        for dll in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll", "nvblas64_13.dll"] {
            std::fs::write(t.path().join(dll), b"dll").unwrap();
        }
        let note = loader_note(EngineId::Basalt, &b, code).expect("a loader failure");
        assert!(note.contains("does not say which one") && !note.contains("not found in"), "{note}");
        // three of the four is what the reporter's folder holds: only the one that is really absent is named, and where it belongs
        std::fs::remove_file(t.path().join("nvblas64_13.dll")).unwrap();
        let note = loader_note(EngineId::Basalt, &b, code).expect("a loader failure");
        assert!(note.contains("nvblas64_13.dll"), "{note}");
        assert!(!note.contains("cudart64_13.dll") && !note.contains("cublas64_13.dll"), "a fixed list of four is never printed: {note}");
        assert!(note.contains(&t.path().display().to_string()) && note.contains("basalt.exe"), "it names the folder the missing DLL belongs in: {note}");
    }

    #[test]
    fn the_strata_engine_is_the_q4_lite_cuda13_package_of_the_feed_with_the_checksums_of_the_api() {
        let (_t, u) = strata_updater();
        let t = u.strata_from(&strata_release_for("v0.2.28", ENGINE_SHA), &fetched(github::DEFAULT_API), &strata_feed_text(), Backend::Cuda13).unwrap();
        assert_eq!((t.version.as_str(), t.release_tag.as_str()), ("0.1.75.1", "v0.2.28"));
        let names: Vec<&str> = t.files.iter().map(|f| f.name.as_str()).collect();
        let plat = if crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux { "linux" } else { "windows" };
        assert_eq!(names[0], format!("strata-q4-lite-0.1.75.1-{plat}-x86_64-cuda-cuda13.tar.gz").as_str());
        assert!(names[1].starts_with(&format!("strata-control-0.1.75.2-{plat}")) && names[2] == assets::STRATA_MAKE_PROFILE.name, "{names:?}");
        assert_eq!(t.files[0].sha256.as_deref(), Some(ENGINE_SHA));
        assert_eq!((t.files[0].trust, t.files[1].trust, t.files[2].trust), (ChecksumTrust::GithubOfficial, ChecksumTrust::GithubOfficial, ChecksumTrust::Pinned));
        assert_eq!(t.checksum_trust(), ChecksumTrust::GithubOfficial);
        assert_eq!(t.download_bytes(), 613_451_733 + 63_516_583, "the pinned tool script is too small to count");
        // a feed read through a mirror is only as good as the mirror
        let m = u.strata_from(&strata_release_for("v0.2.28", ENGINE_SHA), &fetched("https://mirror.example/https://api.github.com"), &strata_feed_text(), Backend::Cuda13).unwrap();
        assert_eq!(m.checksum_trust(), ChecksumTrust::MirrorOnly);
    }

    #[test]
    fn strata_updates_keep_the_installed_backend() {
        let (_t, u) = strata_updater();
        let release = strata_release_for("v0.2.28", ENGINE_SHA);
        let meta = fetched(github::DEFAULT_API);
        let t = u.strata_from(&release, &meta, &strata_feed_text(), Backend::Cuda12).unwrap();
        assert_eq!(t.backend, Backend::Cuda12);
        assert!(t.files[0].name.ends_with("-cuda-cuda12.tar.gz"));

        if crate::platform::HostPlatform::host() != crate::platform::HostPlatform::Linux {
            let mut feed: Value = serde_json::from_str(&strata_feed_text()).unwrap();
            let p = assets::STRATA_ENGINE_SYCL;
            feed["shape_engines"]["packages"].as_array_mut().unwrap().push(serde_json::json!({
                "shape": "q4_lite", "platform": "windows-x86_64", "version": "0.1.74", "url": p.url, "size": p.size, "sha256": p.sha256
            }));
            let t = u.strata_from(&release, &meta, &feed.to_string(), Backend::Sycl).unwrap();
            assert_eq!(t.backend, Backend::Sycl);
            assert_eq!(t.files[0].trust, ChecksumTrust::Pinned);
            assert_eq!(t.files[0].url, p.url);
        }
    }

    #[test]
    fn update_archive_names_match_each_engines_own_backend_list() {
        use crate::platform::HostPlatform;
        use crate::update::asset_matches_backend_for;
        for p in assets::POLY_PACKAGES {
            assert!(asset_matches_backend_for(EngineId::Polystrata, p.backend, p.asset.name, HostPlatform::Windows), "{:?}", p.backend);
            assert!(!asset_matches_backend_for(EngineId::Strata, p.backend, p.asset.name, HostPlatform::Windows));
        }
        for p in assets::STRATA_PACKAGES {
            assert!(asset_matches_backend_for(EngineId::Strata, p.backend, p.asset.name, HostPlatform::Windows), "{:?}", p.backend);
            assert!(!asset_matches_backend_for(EngineId::Polystrata, p.backend, p.asset.name, HostPlatform::Windows));
        }
        // The Linux names answer on Linux and never on Windows, each for its own backend only.
        for p in assets::STRATA_LINUX_PACKAGES {
            assert!(asset_matches_backend_for(EngineId::Strata, p.backend, p.asset.name, HostPlatform::Linux), "{:?}", p.backend);
            assert!(!asset_matches_backend_for(EngineId::Strata, p.backend, p.asset.name, HostPlatform::Windows), "{:?}", p.backend);
            for other in assets::STRATA_LINUX_PACKAGES.iter().filter(|o| o.backend != p.backend) {
                assert!(!asset_matches_backend_for(EngineId::Strata, other.backend, p.asset.name, HostPlatform::Linux), "{} is not {:?}", p.asset.name, other.backend);
            }
        }
        assert!(asset_matches_backend_for(EngineId::Polystrata, Backend::Cuda13, assets::POLY_ENGINE_LINUX.name, HostPlatform::Linux));
        assert!(!asset_matches_backend_for(EngineId::Polystrata, Backend::Cuda13, assets::POLY_ENGINE_LINUX.name, HostPlatform::Windows));
    }

    #[test]
    fn a_release_that_only_changes_the_app_is_no_engine_update_and_a_newer_package_is() {
        let (_t, u) = strata_updater();
        let t = u.strata_from(&strata_release_for("v0.2.28", ENGINE_SHA), &fetched(github::DEFAULT_API), &strata_feed_text(), Backend::Cuda13).unwrap();
        // the engine package inside the release is 0.1.75.1: the installed 0.1.75.1 has nothing to update, whatever the tag
        assert!(!u.offered_is_newer(&installed(EngineId::Strata, "0.1.75.1"), &t));
        assert!(!u.offered_is_newer(&installed(EngineId::Strata, "0.1.76"), &t));
        assert!(u.offered_is_newer(&installed(EngineId::Strata, "0.1.74"), &t));
    }

    #[test]
    fn a_feed_that_disagrees_with_github_about_a_file_offers_nothing() {
        let (_t, u) = strata_updater();
        let e = u.strata_from(&strata_release_for("v0.2.28", &"bb".repeat(32)), &fetched(github::DEFAULT_API), &strata_feed_text(), Backend::Cuda13).unwrap_err();
        assert!(e.to_string().contains("disagree"), "{e}");
        // a feed without the Qwen4 package for this PC
        let no_q4 = strata_feed_text().replace("q4_lite", "q4_other");
        let e = u.strata_from(&strata_release_for("v0.2.28", ENGINE_SHA), &fetched(github::DEFAULT_API), &no_q4, Backend::Cuda13).unwrap_err();
        assert!(e.to_string().contains("no Qwen4 engine package"), "{e}");
    }

    #[test]
    fn polystrata_updates_by_release_and_basalt_by_version() {
        let (_t, u) = strata_updater();
        let poly = |tag: &str| EngineTarget {
            engine: EngineId::Polystrata,
            version: tag.into(),
            release_tag: tag.into(),
            notes_url: String::new(),
            published_at: None,
            notes: None,
            files: vec![],
            backend: Backend::Cuda13,
            other_gpus: None,
            metadata_via: String::new(),
            origin: FetchOrigin::Network,
            note: None,
            min_runtime: None,
            control_version: None,
            repo: POLYSTRATA_REPO,
        };
        // the build installed from the pinned asset has no update record: its release is that of the pin (poly.12), so
        // only a newer release is an update
        assert!(u.offered_is_newer(&installed(EngineId::Polystrata, "0.1.66"), &poly("v0.2.20-poly.13")));
        assert!(!u.offered_is_newer(&installed(EngineId::Polystrata, "0.1.66"), &poly("v0.2.20-poly.12")));
        let basalt = |tag: &str| EngineTarget { engine: EngineId::Basalt, ..poly(tag) };
        assert!(u.offered_is_newer(&installed(EngineId::Basalt, "v0.6.2"), &basalt("v0.7.0")));
        assert!(!u.offered_is_newer(&installed(EngineId::Basalt, "v0.7.0"), &basalt("v0.7.0")));
        assert!(!u.offered_is_newer(&installed(EngineId::Basalt, "v0.7.1"), &basalt("v0.7.0")));
    }

    #[test]
    fn a_crashed_staging_folder_is_not_a_build_and_the_active_build_comes_first() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        for (name, v) in [("0.1.74-cuda13", "0.1.74"), ("0.1.75.1-cuda13", "0.1.75.1"), (".installing-1", "9.9.9")] {
            let d = lib.build_dir(EngineId::Strata, name);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("strata-q4-lite.exe"), b"x").unwrap();
            std::fs::write(
                d.join("engine.json"),
                serde_json::json!({"engine": "strata", "version": v, "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "", "components": {}, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"}).to_string(),
            )
            .unwrap();
        }
        let names = |lib: &Library| engine_build::installed_builds(lib, EngineId::Strata).iter().map(|b| b.build.version.clone()).collect::<Vec<_>>();
        assert_eq!(names(&lib), ["0.1.75.1", "0.1.74"]);
        active::write(&lib, EngineId::Strata, "0.1.74-cuda13", Some("0.1.75.1-cuda13"), "rollback").unwrap();
        assert_eq!(names(&lib), ["0.1.74", "0.1.75.1"]);
    }

    // ---- PolyStrata: the control source an update records ------------------------------------------

    fn poly_control_folder(root: &Path) -> PathBuf {
        let terminal = root.join("PolyStrata-461eeedf").join("terminal");
        std::fs::create_dir_all(terminal.join("tools")).unwrap();
        std::fs::write(terminal.join("tools").join("strata_tokenizer.py"), b"# tokenizer\n").unwrap();
        std::fs::create_dir_all(terminal.join("serve")).unwrap();
        std::fs::write(terminal.join("serve").join("server.py"), b"# serves strata-poly\n").unwrap();
        root.to_path_buf()
    }

    fn receipt(dir: &Path, assets: &[crate::assets::Asset]) {
        let receipt = serde_json::json!({
            "component": "polystrata-control-df2c3ff3",
            "assets": assets.iter().map(|a| serde_json::json!({"name": a.name, "size": a.size, "sha256": a.sha256})).collect::<Vec<_>>(),
            "installed_at": "2026-01-01T00:00:00Z",
        });
        std::fs::write(dir.join("component.json"), serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
    }

    /// The 0.1.8 and older archive that was really pinned under the old folder name.
    fn the_old_poly_control() -> crate::assets::Asset {
        crate::assets::Asset {
            name: "polystrata-control-df2c3ff3002cd8af4c914c7fe4ee21379a5210d3.zip".into(),
            url: "https://codeload.github.com/simplexai-labs/PolyStrata/zip/df2c3ff3002cd8af4c914c7fe4ee21379a5210d3".into(),
            size: 56_898_792,
            sha256: "7fb0e6456423e7871c3d1b37f581f9f66f1d7898579db35cc043151408ebf750".into(),
        }
    }

    fn poly_engine_zip() -> Vec<u8> {
        use std::io::Write;
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file(crate::platform::exe_file("strata-poly"), opts).unwrap();
        w.write_all(b"exe").unwrap();
        w.start_file("BUILD.json", opts).unwrap();
        let build = serde_json::json!({"version": "0.1.66", "src": crate::assets::POLY_CONTROL_COMMIT, "backend": "hip", "family": "rdna3"});
        w.write_all(serde_json::to_vec(&build).unwrap().as_slice()).unwrap();
        w.finish().unwrap().into_inner()
    }

    fn poly_target() -> EngineTarget {
        EngineTarget {
            engine: EngineId::Polystrata,
            version: "v0.2.20-poly.12".into(),
            release_tag: "v0.2.20-poly.12".into(),
            notes_url: String::new(),
            published_at: None,
            notes: None,
            files: vec![TargetFile { name: "polystrata-engine-hip-rdna3.zip".into(), url: "https://example.invalid/poly.zip".into(), size: 3, sha256: Some("00".repeat(32)), trust: ChecksumTrust::Pinned }],
            backend: Backend::HipRdna3,
            other_gpus: None,
            metadata_via: "test".into(),
            origin: FetchOrigin::Network,
            note: None,
            min_runtime: None,
            control_version: None,
            repo: POLYSTRATA_REPO,
        }
    }

    /// A build as a library records it, with the control folder it uses.
    fn poly_current(lib: &Library, control: &Path, python: &Path) -> InstalledBuild {
        let root = lib.engines_dir(EngineId::Polystrata).join("0.1.65-hip-rdna3");
        let mut components = std::collections::BTreeMap::new();
        components.insert("control_dir".to_string(), control.to_path_buf());
        components.insert("python".to_string(), python.to_path_buf());
        InstalledBuild { build: BuildRef { engine: EngineId::Polystrata, version: "0.1.65".into(), backend: Backend::HipRdna3 }, root: root.clone(), bin_dir: root.clone(), server_exe: root.join(crate::platform::exe_file("strata-poly")), mode: InstallMode::Downloaded, commit: None, components }
    }

    use crate::adapter::{EngineAdapter as _, NoProgress};

    struct PolyHintFixture {
        _t: tempfile::TempDir,
        u: Updater,
        current: InstalledBuild,
        other: InstalledBuild,
        model: ModelFiles,
        adapter: crate::polystrata::PolyStrataAdapter,
        inputs: plinth_core::fingerprint::Inputs,
        out: PathBuf,
    }

    fn poly_hint_fixture() -> PolyHintFixture {
        let (t, u) = strata_updater();
        let lib = &u.lib;
        let control = poly_control_folder(&lib.root().join("components").join("polystrata-control-461eeedf"))
            .join("PolyStrata-461eeedf").join("terminal");
        let python = lib.root().join("components").join("strata-control-0.1.77").join("python").join("python.exe");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"py").unwrap();
        let current = poly_current(lib, &control, &python);
        std::fs::create_dir_all(&current.root).unwrap();
        std::fs::write(&current.server_exe, b"old fixture exe, never executed").unwrap();
        // A second build with the same control folder and model, but another version and binary hash.
        let other_root = lib.build_dir(EngineId::Polystrata, "0.1.66-hip-rdna3");
        std::fs::create_dir_all(&other_root).unwrap();
        let exe = crate::platform::exe_file("strata-poly");
        std::fs::write(other_root.join(&exe), b"new fixture exe, never executed").unwrap();
        std::fs::write(
            other_root.join("engine.json"),
            serde_json::json!({
                "engine": "polystrata", "version": "0.1.66", "backend": "hip_rdna3", "commit": null,
                "mode": "downloaded", "server_exe": exe, "bin_dir": "", "imported_from": null,
                "created_at": "2026-01-01T00:00:00.000Z",
                "components": {"python": python, "control_dir": control}
            }).to_string(),
        ).unwrap();
        let other = crate::engine_build::installed_from(&other_root).expect("the second fixture build");
        let model_path = lib.root().join("models").join("local").join("poly").join("imported").join("Model.gguf");
        std::fs::create_dir_all(model_path.parent().unwrap()).unwrap();
        std::fs::write(&model_path, crate::gguf::testutil::Builder::new().str("general.architecture", "qwen4exp").build()).unwrap();
        let model = ModelFiles::from_gguf(&model_path).unwrap();
        crate::qwen4::resolve_content(lib, &model, &crate::adapter::NoProgress).unwrap();
        let adapter = crate::polystrata::PolyStrataAdapter::new(lib.clone());
        let inputs = adapter.tokenizer_inputs_for(&current, Some(&model)).unwrap();
        let out = crate::derived::derived_dir(lib, EngineId::Polystrata, "tokenizer", &inputs).unwrap();
        PolyHintFixture { _t: t, u, current, other, model, adapter, inputs, out }
    }

    fn stamp_tokenizer_at(dir: &Path, inputs: &plinth_core::fingerprint::Inputs, nested: bool) {
        let rel = if nested {
            PathBuf::from("tokenizer/tokenizer/tokenizer.json")
        } else {
            PathBuf::from("tokenizer/tokenizer.json")
        };
        std::fs::create_dir_all(dir.join(rel.parent().unwrap())).unwrap();
        std::fs::write(dir.join(&rel), b"{}").unwrap();
        plinth_core::fingerprint::write_stamp(dir, inputs, &[rel]).unwrap();
    }

    fn snapshot_tree(root: &Path) -> Vec<(String, u64, String)> {
        fn walk(root: &Path, path: &Path, out: &mut Vec<(String, u64, String)>) {
            let Ok(rd) = std::fs::read_dir(path) else { return };
            let mut entries: Vec<_> = rd.flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let p = e.path();
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().replace(char::from(92), "/");
                let Ok(meta) = std::fs::symlink_metadata(&p) else { continue };
                if meta.file_type().is_dir() {
                    out.push((format!("{rel}/"), 0, String::new()));
                    walk(root, &p, out);
                } else if meta.file_type().is_file() {
                    let sha = plinth_core::hash::sha256_file(&p).map(|(s, _)| s).unwrap_or_default();
                    out.push((rel, meta.len(), sha));
                } else {
                    out.push((format!("{rel}@link"), 0, String::new()));
                }
            }
        }
        let mut out = Vec::new();
        walk(root, root, &mut out);
        out
    }

    #[cfg(windows)]
    fn make_dir_link(link: &Path, target: &Path) -> bool {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("cmd")
            .arg("/C").arg("mklink").arg("/J").arg(link).arg(target)
            .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null())
            .creation_flags(0x0800_0000)
            .status().map(|s| s.success()).unwrap_or(false)
    }
    #[cfg(unix)]
    fn make_dir_link(link: &Path, target: &Path) -> bool {
        std::os::unix::fs::symlink(target, link).is_ok()
    }
    #[cfg(not(any(windows, unix)))]
    fn make_dir_link(_link: &Path, _target: &Path) -> bool { false }

    #[cfg(windows)]
    fn remove_dir_link(link: &Path) -> std::io::Result<()> {
        std::fs::remove_dir(link)
    }
    #[cfg(not(windows))]
    fn remove_dir_link(link: &Path) -> std::io::Result<()> {
        std::fs::remove_file(link)
    }

    fn remove_fixture_link(link: &Path, library_root: &Path, target: &Path) {
        assert!(link.starts_with(library_root), "only a fixture link inside the test library is removed: {}", link.display());
        let meta = std::fs::symlink_metadata(link).expect("the fixture link exists");
        assert!(crate::reparse::metadata_is_link(link, &meta), "{} is the fixture link itself", link.display());
        let before = snapshot_tree(target);
        remove_dir_link(link).unwrap_or_else(|e| panic!("remove fixture link {}: {e}", link.display()));
        assert!(std::fs::symlink_metadata(link).is_err(), "the fixture link {} is gone", link.display());
        assert_eq!(snapshot_tree(target), before, "removing the fixture link left its target untouched");
    }

    /// Issue #523 update hint: detect a prepared tokenizer made for any user model, for the old build only;
    /// preview and after reports say SmallRebuild without writing, preparing or authorizing anything.
    #[test]
    fn polystrata_update_hint_detects_only_a_prepared_old_build_and_stays_read_only() {
        let fx = poly_hint_fixture();
        let lib = fx.u.lib.clone();
        let adapter = &fx.adapter;
        let target = poly_target();
        let preflight = |label: &str| {
            let p = fx.u.derived_preview(&fx.current, &target).expect(label);
            let a = fx.u.derived_after(&fx.current, &fx.other, &target).expect(label);
            assert_eq!((a.status, a.what.as_str(), a.conversion_bytes, a.conversion_minutes), (p.status, p.what.as_str(), p.conversion_bytes, p.conversion_minutes), "{label}: after and preview agree");
            p
        };

        // 1. Nothing prepared for any model: honest NothingPrepared, no files created.
        let before = snapshot_tree(lib.root());
        assert!(!adapter.has_prepared_tokenizer_for(&fx.current));
        let none = preflight("nothing prepared");
        assert_eq!(none.status, CompatStatus::NothingPrepared);
        assert_eq!((none.what.as_str(), none.conversion_bytes), ("tokenizer", None));
        assert!(none.detail.contains("Nothing was converted"), "{}", none.detail);
        assert_eq!(snapshot_tree(lib.root()), before, "a hint with nothing prepared writes nothing");

        // 2. A tokenizer for another build (different version and exe hash) is not this build's prepared tokenizer.
        let other_inputs = adapter.tokenizer_inputs_for(&fx.other, Some(&fx.model)).unwrap();
        let other_out = crate::derived::derived_dir(&lib, EngineId::Polystrata, "tokenizer", &other_inputs).unwrap();
        stamp_tokenizer_at(&other_out, &other_inputs, false);
        assert!(adapter.has_prepared_tokenizer_for(&fx.other));
        assert!(!adapter.has_prepared_tokenizer_for(&fx.current), "another build's tokenizer must not count");
        assert_eq!(preflight("only another build prepared").status, CompatStatus::NothingPrepared);
        std::fs::remove_dir_all(&other_out).unwrap();

        // 3. The old build's tokenizer for the unverified user model: the old build-only status misses it,
        //    the scanning hint finds it, and both update reports warn SmallRebuild.
        assert!(!adapter.tokenizer_status(&fx.current).is_ok_and(|(_, s)| s.usable()));
        stamp_tokenizer_at(&fx.out, &fx.inputs, true);
        assert!(adapter.has_prepared_tokenizer_for(&fx.current));
        let before = snapshot_tree(lib.root());
        let some = preflight("old build prepared");
        assert_eq!(some.status, CompatStatus::SmallRebuild);
        assert_eq!(some.what, "tokenizer");
        assert_eq!(some.conversion_bytes, Some(TOKENIZER_BYTES));
        assert_eq!(some.conversion_minutes, Some(1));
        assert!(some.detail.contains("Prepare") && some.detail.contains("running model"), "{}", some.detail);
        assert_eq!(snapshot_tree(lib.root()), before, "preview/after hint scans are read-only");

        // 4. The hint is not authorization and never prepares the new build: the new build's own tokenizer
        //    stays Missing, prepared_readonly refuses, and nothing is written by any hint or readonly check.
        assert!(!adapter.has_prepared_tokenizer_for(&fx.other), "the new build has no tokenizer of its own");
        let opts = LaunchOptions { build: Some(fx.other.build.clone()), ..Default::default() };
        let mut plan = adapter.plan_for_hardware(&fx.model, &opts, &HardwareFacts::default()).unwrap();
        assert_eq!(plan.build.build.version, "0.1.66");
        plan = adapter.resolve_inputs(plan, &NoProgress).unwrap();
        assert_eq!(plan.derived.as_ref().map(|d| d.state.as_str()), Some("missing"));
        let err = adapter.prepared_readonly(&plan).unwrap_err().to_string();
        assert!(err.contains("has to be made once"), "{err}");
        let (_, st) = adapter.tokenizer_status_for(&fx.other, &fx.model).unwrap();
        assert!(!st.usable(), "the hint did not prepare the new build: {st:?}");
        assert_eq!(snapshot_tree(lib.root()), before, "hints and readonly check change nothing");
        assert!(fx.out.join("tokenizer/tokenizer/tokenizer.json").is_file(), "old prepared artifact is left as it was");
    }

    fn write_tokenizer_with_recorded_extra(dir: &Path, inputs: &plinth_core::fingerprint::Inputs) -> (PathBuf, PathBuf) {
        let tok = PathBuf::from("tokenizer/tokenizer/tokenizer.json");
        let extra = PathBuf::from("tokenizer/tokenizer/merges.txt");
        std::fs::create_dir_all(dir.join(tok.parent().unwrap())).unwrap();
        std::fs::write(dir.join(&tok), b"{}").unwrap();
        std::fs::write(dir.join(&extra), b"extra recorded output").unwrap();
        plinth_core::fingerprint::write_stamp(dir, inputs, &[tok.clone(), extra.clone()]).unwrap();
        (tok, extra)
    }

    /// Issue #523 / review r5011733344: a truncated recorded tokenizer must not be counted as a valid
    /// prepared tokenizer by the update hint (tokenizer_status_for already reports it Stale).
    #[test]
    fn polystrata_update_hint_rejects_a_truncated_recorded_tokenizer() {
        let fx = poly_hint_fixture();
        let (tok, _extra) = write_tokenizer_with_recorded_extra(&fx.out, &fx.inputs);
        assert!(fx.adapter.tokenizer_status_for(&fx.current, &fx.model).unwrap().1.usable());
        assert!(fx.adapter.has_prepared_tokenizer_for(&fx.current));
        std::fs::write(fx.out.join(&tok), b"x").unwrap();
        let status = fx.adapter.tokenizer_status_for(&fx.current, &fx.model).unwrap().1;
        assert!(matches!(status, plinth_core::fingerprint::Status::Stale { .. }), "{status:?}");
        let target = poly_target();
        let preview = fx.u.derived_preview(&fx.current, &target).expect("preview");
        let after = fx.u.derived_after(&fx.current, &fx.other, &target).expect("after");
        assert_eq!(
            (fx.adapter.has_prepared_tokenizer_for(&fx.current), preview.status, after.status),
            (false, CompatStatus::NothingPrepared, CompatStatus::NothingPrepared),
            "a truncated recorded tokenizer must be ignored by the update hint: preview={preview:?} after={after:?}"
        );
    }

    /// Issue #523 / review r5011733344: another output listed by the stamp being deleted must reject the
    /// cache just as tokenizer_status_for does, not report SmallRebuild.
    #[test]
    fn polystrata_update_hint_rejects_a_deleted_recorded_extra_output() {
        let fx = poly_hint_fixture();
        let (_tok, extra) = write_tokenizer_with_recorded_extra(&fx.out, &fx.inputs);
        assert!(fx.adapter.tokenizer_status_for(&fx.current, &fx.model).unwrap().1.usable());
        std::fs::remove_file(fx.out.join(&extra)).unwrap();
        let status = fx.adapter.tokenizer_status_for(&fx.current, &fx.model).unwrap().1;
        assert!(matches!(status, plinth_core::fingerprint::Status::Stale { .. }), "{status:?}");
        let target = poly_target();
        let preview = fx.u.derived_preview(&fx.current, &target).expect("preview");
        let after = fx.u.derived_after(&fx.current, &fx.other, &target).expect("after");
        assert_eq!(
            (fx.adapter.has_prepared_tokenizer_for(&fx.current), preview.status, after.status),
            (false, CompatStatus::NothingPrepared, CompatStatus::NothingPrepared),
            "a tokenizer missing a recorded output must be ignored by the update hint: preview={preview:?} after={after:?}"
        );
    }

    /// Issue #523 update hint scan: only real library-local tokenizer-<16hex> folders with a valid
    /// stamp for this build and every recorded artifact present with its recorded size count.
    /// `.partial`, unrelated names, damaged/oversized records, missing/truncated outputs, escaping or
    /// linked artifacts, links/reparse points and another build's stamp are ignored; one bad record
    /// never hides a valid one.
    #[test]
    fn polystrata_update_hint_scan_ignores_partial_links_and_bad_records_without_hiding_valid() {
        let fx = poly_hint_fixture();
        let lib = fx.u.lib.clone();
        let adapter = &fx.adapter;
        let target = poly_target();
        let derived = lib.root().join("derived").join("polystrata");
        let out_name = fx.out.file_name().unwrap().to_string_lossy().into_owned();

        // All bad entries share the exact valid stamp inputs for this build/model; only the checks under test differ.
        let partial = fx.out.with_file_name(format!("{out_name}.partial"));
        stamp_tokenizer_at(&partial, &fx.inputs, true);
        for name in ["tokenizer-nothex", "tokenizer-0123456789ABCDEF", "other-0123456789abcdef", "tokenizer-0123456789abcde"] {
            stamp_tokenizer_at(&derived.join(name), &fx.inputs, false);
        }
        // A valid name with malformed JSON, one with a directory where the stamp file belongs, one with only a stamp
        // and no tokenizer output, and one with a >1 MiB stamp.
        let malformed = derived.join("tokenizer-0000000000000001");
        stamp_tokenizer_at(&malformed, &fx.inputs, true);
        std::fs::write(malformed.join("build_stamp.json"), b"{ not a stamp").unwrap();
        let stamp_is_dir = derived.join("tokenizer-0000000000000002");
        stamp_tokenizer_at(&stamp_is_dir, &fx.inputs, true);
        std::fs::remove_file(stamp_is_dir.join("build_stamp.json")).unwrap();
        std::fs::create_dir(stamp_is_dir.join("build_stamp.json")).unwrap();
        let no_output = derived.join("tokenizer-0000000000000003");
        stamp_tokenizer_at(&no_output, &fx.inputs, true);
        std::fs::remove_dir_all(no_output.join("tokenizer")).unwrap();
        let huge = derived.join("tokenizer-0000000000000004");
        stamp_tokenizer_at(&huge, &fx.inputs, true);
        std::fs::write(huge.join("build_stamp.json"), vec![b' '; (1 << 20) + 1]).unwrap();
        // A valid stamp for another build with a valid name is unrelated to this build's identity.
        let other_inputs = adapter.tokenizer_inputs_for(&fx.other, Some(&fx.model)).unwrap();
        let other_build_dir = derived.join("tokenizer-0000000000000005");
        stamp_tokenizer_at(&other_build_dir, &other_inputs, true);
        // A truncated tokenizer, a deleted recorded extra output, and an artifact path escaping the tokenizer folder.
        let truncated = derived.join("tokenizer-0000000000000009");
        let (truncated_tok, _) = write_tokenizer_with_recorded_extra(&truncated, &fx.inputs);
        std::fs::write(truncated.join(&truncated_tok), b"x").unwrap();
        let missing_extra = derived.join("tokenizer-000000000000000a");
        let (_, missing_extra_file) = write_tokenizer_with_recorded_extra(&missing_extra, &fx.inputs);
        std::fs::remove_file(missing_extra.join(missing_extra_file)).unwrap();
        let escaping = derived.join("tokenizer-000000000000000b");
        let tok_rel = PathBuf::from("tokenizer/tokenizer/tokenizer.json");
        std::fs::create_dir_all(escaping.join(tok_rel.parent().unwrap())).unwrap();
        std::fs::write(escaping.join(&tok_rel), b"{}").unwrap();
        std::fs::write(derived.join("outside.bin"), b"outside").unwrap();
        plinth_core::fingerprint::write_stamp(&escaping, &fx.inputs, &[tok_rel.clone(), PathBuf::from("../outside.bin")]).unwrap();

        assert!(!adapter.has_prepared_tokenizer_for(&fx.current), "no bad/unrelated entry may count as prepared");
        assert_eq!(fx.u.derived_preview(&fx.current, &target).expect("preview").status, CompatStatus::NothingPrepared);

        // Links/reparse points are not followed, whether the entry itself or its tokenizer folder is a link.
        // Only the fixture's own link is removed, after proving the target tree is unchanged.
        let target_dir = lib.root().join("linked-tokenizer-target");
        stamp_tokenizer_at(&target_dir, &fx.inputs, true);
        let entry_link = derived.join("tokenizer-0000000000000006");
        let entry_linked = make_dir_link(&entry_link, &target_dir);
        if entry_linked {
            assert!(!adapter.has_prepared_tokenizer_for(&fx.current), "a linked tokenizer folder must be ignored");
            remove_fixture_link(&entry_link, lib.root(), &target_dir);
        } else {
            eprintln!("skipped entry junction assertion: this system could not make a directory link");
        }
        let tokenizer_link_dir = derived.join("tokenizer-0000000000000007");
        std::fs::create_dir_all(&tokenizer_link_dir).unwrap();
        std::fs::copy(target_dir.join("build_stamp.json"), tokenizer_link_dir.join("build_stamp.json")).unwrap();
        let inner_linked = make_dir_link(&tokenizer_link_dir.join("tokenizer"), &target_dir.join("tokenizer"));
        if inner_linked {
            assert!(!adapter.has_prepared_tokenizer_for(&fx.current), "a linked tokenizer/ directory must be ignored");
            remove_fixture_link(&tokenizer_link_dir.join("tokenizer"), lib.root(), &target_dir.join("tokenizer"));
        } else {
            eprintln!("skipped inner junction assertion: this system could not make a directory link");
        }
        // An artifact path with a linked directory inside the tokenizer folder is ignored too.
        let artifact_link_dir = derived.join("tokenizer-000000000000000c");
        std::fs::create_dir_all(artifact_link_dir.join(tok_rel.parent().unwrap())).unwrap();
        std::fs::write(artifact_link_dir.join(&tok_rel), b"{}").unwrap();
        let artifact_target = lib.root().join("linked-artifact-target");
        std::fs::create_dir_all(&artifact_target).unwrap();
        std::fs::write(artifact_target.join("out.bin"), b"linked artifact").unwrap();
        let artifact_link = artifact_link_dir.join("tokenizer").join("tokenizer").join("linked");
        let artifact_linked = make_dir_link(&artifact_link, &artifact_target);
        if artifact_linked {
            plinth_core::fingerprint::write_stamp(
                &artifact_link_dir,
                &fx.inputs,
                &[tok_rel.clone(), PathBuf::from("tokenizer/tokenizer/linked/out.bin")],
            ).unwrap();
            assert!(!adapter.has_prepared_tokenizer_for(&fx.current), "a linked recorded artifact path must be ignored");
            remove_fixture_link(&artifact_link, lib.root(), &artifact_target);
        } else {
            eprintln!("skipped artifact junction assertion: this system could not make a directory link");
        }
        // A symlinked build_stamp.json is not a regular stamp either (Unix symlink; Windows may refuse without privilege).
        #[cfg(unix)]
        {
            let stamp_link = derived.join("tokenizer-0000000000000008");
            stamp_tokenizer_at(&stamp_link, &fx.inputs, true);
            std::fs::remove_file(stamp_link.join("build_stamp.json")).unwrap();
            std::os::unix::fs::symlink(target_dir.join("build_stamp.json"), stamp_link.join("build_stamp.json")).unwrap();
            assert!(!adapter.has_prepared_tokenizer_for(&fx.current), "a linked stamp file must be ignored");
        }

        assert!(!adapter.has_prepared_tokenizer_for(&fx.current));
        assert_eq!(fx.u.derived_preview(&fx.current, &target).expect("preview").status, CompatStatus::NothingPrepared);

        // The one valid, real, complete folder is still found after all the bad records, and neither report changes the tree.
        stamp_tokenizer_at(&fx.out, &fx.inputs, true);
        let before = snapshot_tree(lib.root());
        assert!(adapter.has_prepared_tokenizer_for(&fx.current), "the valid folder is found after the bad ones");
        let preview = fx.u.derived_preview(&fx.current, &target).expect("preview");
        let after = fx.u.derived_after(&fx.current, &fx.other, &target).expect("after");
        assert_eq!((preview.status, after.status), (CompatStatus::SmallRebuild, CompatStatus::SmallRebuild));
        assert_eq!((preview.what.as_str(), preview.conversion_bytes), ("tokenizer", Some(TOKENIZER_BYTES)));
        assert_eq!(snapshot_tree(lib.root()), before, "scanning and reports leave the library byte-for-byte unchanged");
    }

    /// A control folder the person pointed an import at is theirs, even when it sits under the library root: it is not one of
    /// the library's components, so the update keeps it instead of demanding the pinned one.
    #[test]
    fn an_update_keeps_a_control_folder_the_person_imported_from_outside_the_components() {
        let (t, u) = strata_updater();
        let own = u.lib.root().join("person").join("polystrata-control");
        poly_control_folder(&own);
        receipt(&own, &[the_old_poly_control()]);
        let python = u.lib.root().join("components").join("strata-control-0.1.77");
        let current = poly_current(&u.lib, &own, &python);
        let staging = t.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let Ok((meta, _)) = u.assemble_poly(&current, &poly_target(), &[write_zip(t.path(), "poly.zip")], &staging, None, &crate::adapter::NoProgress) else { panic!("the person's own control is recorded as it is") };
        let ext = meta.external_components.iter().find(|(k, _)| k == "control_dir").expect("an external control folder").1.clone();
        assert_eq!(ext, own, "the folder the build already used");
        assert!(!meta.library_components.iter().any(|(k, _)| k == "control_dir"), "nothing is rewritten into the library");
        assert!(own.join("component.json").is_file());
    }

    fn write_zip(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, poly_engine_zip()).unwrap();
        p
    }

    /// A real 0.1.9 install records the `terminal` tree inside `components/polystrata-control-df2c3ff3` as its
    /// `control_dir`, with the component folder's own receipt naming the pinned source. The update hands the new build
    /// that same usable tree; the component folder beside it is not what a start reads.
    #[test]
    fn a_real_019_install_records_the_terminal_tree_of_its_legacy_control_folder() {
        let (t, u) = strata_updater();
        let lib = &u.lib;
        let comp = lib.root().join("components").join("polystrata-control-df2c3ff3");
        let terminal = poly_control_folder(&comp).join("PolyStrata-461eeedf").join("terminal");
        receipt(&comp, &[crate::assets::POLY_CONTROL]);
        let python = lib.root().join("components").join("strata-control-0.1.77").join("python").join("python.exe");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"py").unwrap();
        let d = lib.build_dir(EngineId::Polystrata, "0.1.66-cuda13");
        std::fs::create_dir_all(&d).unwrap();
        for n in ["strata-poly.exe", "strata-vision.exe"] {
            std::fs::write(d.join(n), b"exe").unwrap();
        }
        for n in ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"] {
            std::fs::write(d.join(n), b"dll").unwrap();
        }
        let rel = |p: &Path| p.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/");
        std::fs::write(
            d.join("engine.json"),
            serde_json::json!({
                "engine": "polystrata", "version": "0.1.66", "backend": "cuda13", "commit": null, "mode": "downloaded",
                "server_exe": "strata-poly.exe", "bin_dir": "", "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z",
                "components": { "control_dir": format!("lib:{}", rel(&terminal)), "python": format!("lib:{}", rel(&python)) }
            })
            .to_string(),
        )
        .unwrap();
        let current = crate::engine_build::installed_from(&d).expect("a build as 0.1.9 wrote it");
        assert!(crate::polystrata::is_poly_control(current.components.get("control_dir").unwrap()), "the fixture is what 0.1.9 wrote");
        let staging = t.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let Ok((meta, _)) = u.assemble_poly(&current, &poly_target(), &[write_zip(t.path(), "poly.zip")], &staging, None, &crate::adapter::NoProgress) else { panic!("a real 0.1.9 install must update") };
        let ctl = meta.library_components.iter().find(|(k, _)| k == "control_dir").expect("the control tree is recorded").1.clone();
        assert_eq!(ctl, PathBuf::from("components").join("polystrata-control-df2c3ff3").join("PolyStrata-461eeedf").join("terminal"), "the tree the start reads, inside the folder the library really has");
        assert!(crate::polystrata::is_poly_control(&lib.root().join(&ctl)), "the recorded folder holds serve/server.py and the tools");
        assert!(comp.join("component.json").is_file(), "nothing is moved or deleted");
        assert!(!lib.root().join("components").join("polystrata-control-461eeedf").exists(), "and nothing is copied to the new name");
    }

    /// A build that names its pinned legacy component folder itself (rather than the `terminal` tree 0.1.9 wrote) still
    /// gets the usable tree inside it recorded: the update never hands a start the component folder, and never moves,
    /// deletes or copies the folder the library really has.
    #[test]
    fn an_update_records_a_pinned_legacy_poly_control_folder_as_it_is() {
        let (t, u) = strata_updater();
        let legacy = poly_control_folder(&u.lib.root().join("components").join("polystrata-control-df2c3ff3"));
        receipt(&legacy, &[crate::assets::POLY_CONTROL]);
        let python = u.lib.root().join("components").join("strata-control-0.1.77");
        let current = poly_current(&u.lib, &legacy, &python);
        let staging = t.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let Ok((meta, _)) = u.assemble_poly(&current, &poly_target(), &[write_zip(t.path(), "poly.zip")], &staging, None, &crate::adapter::NoProgress) else { panic!("the pinned legacy control is the one to record") };
        let ctl = meta.library_components.iter().find(|(k, _)| k == "control_dir").expect("the control folder is recorded").1.clone();
        assert_eq!(ctl, PathBuf::from("components").join("polystrata-control-df2c3ff3").join("PolyStrata-461eeedf").join("terminal"), "the usable tree inside the folder the library really has");
        assert!(crate::polystrata::is_poly_control(&u.lib.root().join(&ctl)), "a start can read serve/server.py and the tools from it");
        assert!(legacy.join("component.json").is_file(), "nothing is moved or deleted");
        assert!(!u.lib.root().join("components").join("polystrata-control-461eeedf").exists(), "and nothing is copied to the new name");
    }

    /// A library from 0.1.8 and older holds the older `df2c3ff3` source under that name. The update must not pair the new
    /// engine with it: it stops before anything is written, leaves the old build's folder alone, and after the pinned control
    /// is installed the same update succeeds and records the pinned part.
    #[test]
    fn an_update_never_pairs_the_new_engine_with_an_older_control_source_and_a_retry_after_the_pinned_install_succeeds() {
        let (t, u) = strata_updater();
        let legacy = poly_control_folder(&u.lib.root().join("components").join("polystrata-control-df2c3ff3"));
        receipt(&legacy, &[the_old_poly_control()]);
        let python = u.lib.root().join("components").join("strata-control-0.1.77");
        let current = poly_current(&u.lib, &legacy, &python);
        let staging = t.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let e = match u.assemble_poly(&current, &poly_target(), &[write_zip(t.path(), "poly.zip")], &staging, None, &crate::adapter::NoProgress) { Err(e) => e, Ok(_) => panic!("the new engine must not be paired with the old control source") };
        assert!(e.message.contains("--only polystrata-control") && e.message.contains("left as they are"), "{}", e.message);
        // the caller removes its staging folder when the step fails, and the old build and its folder stay as they were
        let _ = std::fs::remove_dir_all(&staging);
        assert!(!staging.exists());
        assert!(legacy.join("component.json").is_file());
        // the pinned control installed (what `plinth engine install --only polystrata-control` writes), and the same update again
        let pinned = crate::install::component_dir(&u.lib, crate::install::Component::PolyControl);
        poly_control_folder(&pinned);
        receipt(&pinned, &[crate::assets::POLY_CONTROL]);
        let staging = t.path().join("staging2");
        std::fs::create_dir_all(&staging).unwrap();
        let Ok((meta, _)) = u.assemble_poly(&current, &poly_target(), &[write_zip(t.path(), "poly.zip")], &staging, None, &crate::adapter::NoProgress) else { panic!("the retry has the pinned control") };
        let ctl = meta.library_components.iter().find(|(k, _)| k == "control_dir").expect("the control folder is recorded").1.clone();
        assert_eq!(ctl, PathBuf::from("components").join("polystrata-control-461eeedf").join("PolyStrata-461eeedf").join("terminal"), "the usable tree of the pinned part, not the old source");
        assert!(crate::polystrata::is_poly_control(&u.lib.root().join(&ctl)), "a start can read serve/server.py and the tools from it");
        assert!(legacy.join("component.json").is_file(), "the old folder is still there");
    }

    /// A component folder whose receipt proves the pinned source but whose `terminal` tree is gone (a damaged or
    /// half-removed folder) is not recorded as if it could serve: the update stops before a build is written, and the
    /// folder is left where it is for the person to repair or reinstall.
    #[test]
    fn an_update_refuses_a_proven_component_whose_terminal_tree_is_missing() {
        let (t, u) = strata_updater();
        let legacy = u.lib.root().join("components").join("polystrata-control-df2c3ff3");
        std::fs::create_dir_all(&legacy).unwrap();
        receipt(&legacy, &[crate::assets::POLY_CONTROL]);
        let python = u.lib.root().join("components").join("strata-control-0.1.77");
        let current = poly_current(&u.lib, &legacy, &python);
        let staging = t.path().join("staging");
        std::fs::create_dir_all(&staging).unwrap();
        let e = match u.assemble_poly(&current, &poly_target(), &[write_zip(t.path(), "poly.zip")], &staging, None, &crate::adapter::NoProgress) { Err(e) => e, Ok(_) => panic!("a component without its terminal tree cannot serve") };
        assert!(e.message.contains("--only polystrata-control") && e.message.contains("left as they are"), "{}", e.message);
        assert!(legacy.join("component.json").is_file(), "the damaged folder is left as it is");
        assert!(!u.lib.root().join("components").join("polystrata-control-461eeedf").exists(), "nothing is installed or copied here");
    }

    /// A receipt that does not prove the pinned assets (damaged JSON, another source) is not a library part: the update
    /// refuses instead of pairing the new engine with a control source it cannot verify.
    #[test]
    fn an_update_refuses_a_component_whose_receipt_does_not_prove_the_pinned_source() {
        for bad in [b"{ not json".as_slice(), b"{}".as_slice()] {
            let (t, u) = strata_updater();
            let legacy = poly_control_folder(&u.lib.root().join("components").join("polystrata-control-df2c3ff3"));
            std::fs::write(legacy.join("component.json"), bad).unwrap();
            let python = u.lib.root().join("components").join("strata-control-0.1.77");
            let current = poly_current(&u.lib, &legacy, &python);
            let staging = t.path().join("staging");
            std::fs::create_dir_all(&staging).unwrap();
            let e = match u.assemble_poly(&current, &poly_target(), &[write_zip(t.path(), "poly.zip")], &staging, None, &crate::adapter::NoProgress) { Err(e) => e, Ok(_) => panic!("an unproven control source cannot be paired") };
            assert!(e.message.contains("--only polystrata-control") && e.message.contains("left as they are"), "{}", e.message);
            assert!(legacy.join("component.json").is_file(), "the folder is left as it is");
        }
    }

    #[test]
    fn cloud_marked_build_is_seen_by_update_listing_while_unknown_tags_stay_hidden() {
        use crate::reparse::testing;
        fn write_build(lib: &Library, folder: &str, version: &str) {
            let d = lib.build_dir(EngineId::Strata, folder);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::write(d.join("strata-q4-lite.exe"), b"exe").unwrap();
            std::fs::write(
                d.join("engine.json"),
                serde_json::json!({"engine": "strata", "version": version, "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "", "components": {}, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"}).to_string(),
            )
            .unwrap();
        }
        let (_t, u) = strata_updater();
        let older = u.lib.build_dir(EngineId::Strata, "0.1.74-cuda13");
        write_build(&u.lib, "0.1.74-cuda13", "0.1.74");
        write_build(&u.lib, "0.1.75-cuda13", "0.1.75");
        active::write(&u.lib, EngineId::Strata, "0.1.74-cuda13", Some("0.1.75-cuda13"), "test").unwrap();
        testing::with_tag(&older, 0x9000_001A, || {
            let entries = u.builds(EngineId::Strata);
            let folders: Vec<&str> = entries.iter().map(|e| e.folder.as_str()).collect();
            assert_eq!(folders, ["0.1.74-cuda13", "0.1.75-cuda13"], "the active cloud build is listed first for update/rollback");
            assert!(entries[0].active && entries[1].previous);
        });
        testing::with_tag(&older, 0x8000_0017, || {
            let folders: Vec<String> = u.builds(EngineId::Strata).into_iter().map(|e| e.folder).collect();
            assert_eq!(folders, ["0.1.75-cuda13"], "an unknown tag is not the current build");
        });
        testing::with_unreadable(&older, || {
            let folders: Vec<String> = u.builds(EngineId::Strata).into_iter().map(|e| e.folder).collect();
            assert_eq!(folders, ["0.1.75-cuda13"], "an unreadable tag is not the current build");
        });
    }

    #[test]
    fn names_come_from_the_end_of_a_url() {
        assert_eq!(name_of("https://github.com/o/r/releases/download/v1/a-b.zip"), "a-b.zip");
        assert_eq!(name_of("plain.zip"), "plain.zip");
    }

    /// A v0.8.0 Basalt release checks its chosen Python against the release's `uv.lock` before starting. An update must
    /// not switch to it when the carried Python (the Strata control interpreter, or the build's `.venv`) does not match;
    /// once that environment is repaired, the same check passes. The old release (no `uv.lock`) is not affected.
    #[test]
    fn a_basalt_update_checks_the_servers_locked_python_environment() {
        use std::collections::BTreeMap;
        use std::process::Command;
        let candidates = std::env::var("PLINTH_TEST_PYTHON").ok().into_iter().chain(["python".to_string(), "python3".to_string(), "py".to_string()]);
        plinth_runtime::dialogs::no_system_error_dialogs();
        let Some(py) = candidates.into_iter().find(|c| Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success())) else {
            eprintln!("no Python here: the Basalt lock-file update check is skipped");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("v0.8.0-cuda13");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin").join("basalt.exe"), b"exe").unwrap();
        let conv = root.join("converter");
        for f in crate::basalt::CONVERTER_FILES {
            let p = conv.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("# {f}\n")).unwrap();
        }
        let venv = t.path().join("venv");
        let made = Command::new(&py).args(["-m", "venv", "--without-pip"]).arg(&venv).output().is_ok_and(|o| o.status.success());
        if !made {
            eprintln!("python -m venv is not available: the Basalt lock-file update check is skipped");
            return;
        }
        let (python, site) = if cfg!(windows) {
            (venv.join("Scripts").join("python.exe"), venv.join("Lib").join("site-packages"))
        } else {
            let site = std::fs::read_dir(venv.join("lib")).unwrap().flatten().map(|e| e.path().join("site-packages")).find(|p| p.is_dir()).unwrap();
            (venv.join("bin").join("python"), site)
        };
        std::fs::create_dir_all(&site).unwrap();
        let deps = [("jinja2", "3.1.6"), ("markupsafe", "3.0.3"), ("numpy", "2.5.3"), ("pillow", "12.3.0"), ("pypdf", "7.0.1"), ("psutil", "7.2.2"), ("pyyaml", "6.0.3"), ("regex", "2026.9.10"), ("tqdm", "4.70.1")];
        let lock = deps.iter().map(|(n, _)| format!("{{ name = \"{n}\" }}")).collect::<Vec<_>>().join(", ");
        let mut lock_text = format!("version = 1\n\n[[package]]\nname = \"basalt\"\nversion = \"0\"\nsource = {{ virtual = \".\" }}\ndependencies = [{lock}]\n");
        for (n, v) in deps {
            lock_text.push_str(&format!("\n[[package]]\nname = \"{n}\"\nversion = \"{v}\"\n"));
        }
        std::fs::write(root.join("uv.lock"), &lock_text).unwrap();
        let b = InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: "v0.8.0".into(), backend: Backend::Cuda13 },
            root: root.clone(),
            bin_dir: root.join("bin"),
            server_exe: root.join("bin").join("basalt.exe"),
            commit: None,
            components: BTreeMap::from([("python".to_string(), python.clone()), ("converter_dir".to_string(), conv)]),
            mode: InstallMode::Downloaded,
        };
        let target = EngineTarget {
            engine: EngineId::Basalt,
            version: "v0.8.0".into(),
            release_tag: "v0.8.0".into(),
            notes_url: String::new(),
            published_at: None,
            notes: None,
            files: vec![
                TargetFile { name: "basalt-v0.8.0-windows-x64.zip".into(), url: String::new(), size: 1, sha256: Some("aa".repeat(32)), trust: ChecksumTrust::GithubOfficial },
                TargetFile { name: "basalt-v0.8.0-source.zip".into(), url: String::new(), size: 1, sha256: Some("bb".repeat(32)), trust: ChecksumTrust::Pinned },
            ],
            backend: Backend::Cuda13,
            other_gpus: None,
            metadata_via: String::new(),
            origin: FetchOrigin::Network,
            note: None,
            min_runtime: None,
            control_version: None,
            repo: BASALT_REPO,
        };
        let (_tmp_u, u) = strata_updater();
        let err = u.check_basalt_components(&b, &target).expect_err("an environment missing the nine locked packages must not pass");
        assert!(err.contains("lacks jinja2") && err.contains("pypdf") && err.contains("pillow") && err.contains("tqdm"), "{err}");
        assert!(
            err.contains("uv.lock") && err.contains("in-app update") && err.contains("staging folder") && err.contains("verify-official") && err.contains("uv sync --locked") && err.contains("downloads folder") && err.contains("--yes") && err.contains("your Python environment was not changed"),
            "{err}"
        );
        // The same build passes once its environment has all pinned versions (the repair path, done by the user).
        for (n, v) in deps {
            let dir = site.join(format!("{n}-{v}.dist-info"));
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("METADATA"), format!("Metadata-Version: 2.1\nName: {n}\nVersion: {v}\n")).unwrap();
        }
        u.check_basalt_components(&b, &target).expect("a repaired environment satisfies uv.lock");
        // An older build without uv.lock keeps its old compatibility: no lock file, no refusal.
        std::fs::remove_file(root.join("uv.lock")).unwrap();
        u.check_basalt_components(&b, &target).expect("a release without uv.lock is not subject to the v0.8 check");
    }
}

/// Where a Basalt build's Python environment may be repaired without touching the files a downloaded build's
/// install manifest covers: a downloaded build uses an isolated folder outside the build (the build folder stays
/// exactly as recorded, so manifest verification and rollback keep working); a referenced build's real files are
/// in its source folder, which Plinth only names and never writes to; an imported hardlinked build has no
/// manifest and can use its own build folder.
fn basalt_env_fix_sentence(b: &InstalledBuild, detail: &str, retry: &str) -> String {
    let fix = match b.mode {
        InstallMode::Downloaded => match crate::basalt::prepare_isolated_env(b) {
            Ok(dir) => {
                let dir = crate::basalt::absolute_path(&dir);
                let quoted = crate::types::quote_cmd(&dir.to_string_lossy());
                format!(
                    "For this downloaded build, Plinth keeps its build folder exactly as the install manifest records it (a `.venv` there would make rollback refuse it). Run `uv sync --locked` in the isolated environment folder {quoted} (it holds `uv.lock` and `pyproject.toml`; Plinth copied them there where missing and did not overwrite or delete any existing file or environment), then {retry}. Plinth did not change the Python environment."
                )
            }
            Err(e) => format!(
                "Plinth could not prepare the isolated environment folder for this downloaded build: {e}. Plinth did not change the build folder or the Python environment, and no `uv sync --locked` repair is offered in that unprepared path; fix or move the blocking entry yourself, then {retry}."
            ),
        },
        InstallMode::Referenced => {
            let root = plinth_runtime::library::resolved_display(&crate::basalt::serve_root(b));
            let quoted = crate::types::quote_cmd(&root.to_string_lossy());
            format!(
                "This build is used where it is, in {quoted} (the real build folder where its `uv.lock` and `pyproject.toml` are; the library folder holds only its record). Run `uv sync --locked` in that folder to make its `.venv`, then {retry}. Plinth did not write to that folder or change the Python environment."
            )
        }
        InstallMode::Hardlinked => {
            let root = crate::basalt::absolute_path(&crate::basalt::serve_root(b));
            let quoted = crate::types::quote_cmd(&root.to_string_lossy());
            format!(
                "Run `uv sync --locked` in its build folder {quoted} to make its `.venv`, then {retry}. Plinth did not change the Python environment."
            )
        }
    };
    format!("{detail}. {fix}")
}

/// The start-up test a build of Strata, PolyStrata or Basalt must pass before Plinth uses it: its own version or help
/// probe, with the build's runtime and Python on the path. This is the same test the updater runs before it switches to a
/// new build; `None` expects the build's own version (a found build). llama.cpp has its own test in
/// [`crate::update::smoke`].
pub fn start_up_test(b: &InstalledBuild, log_dir: &Path) -> SmokeReport {
    start_up_test_for(b, &b.build.version, log_dir, None, false)
}

/// The same test, telling `on_step` about every finished step while it runs (`None` for the update path, which only needs the
/// report at the end). A found build uses this to show the test moving.
pub fn start_up_test_with(b: &InstalledBuild, log_dir: &Path, on_step: &dyn Fn(&SmokeStep)) -> SmokeReport {
    start_up_test_for(b, &b.build.version, log_dir, Some(on_step), false)
}

fn record_step(steps: &mut Vec<SmokeStep>, on_step: Option<&dyn Fn(&SmokeStep)>, step: SmokeStep) {
    if let Some(f) = on_step {
        f(&step);
    }
    steps.push(step);
}

fn start_up_test_for(b: &InstalledBuild, version: &str, log_dir: &Path, on_step: Option<&dyn Fn(&SmokeStep)>, check_converter: bool) -> SmokeReport {
    let t0 = Instant::now();
    let _ = std::fs::create_dir_all(log_dir);
    let mut steps: Vec<SmokeStep> = Vec::new();
    let mut version_line = None;
    let mut failure: Option<String> = None;
    // The folders the probe is given: the executable's own folder, the build's recorded runtime folders (the CUDA DLLs it named),
    // the runtime folder itself and the interpreter's — the same list the launch gives the engine, so a start-up test that fails
    // cannot be a folder the real launch would have had (issue #124).
    let path_extra: Vec<PathBuf> = crate::engine_build::dll_search_dirs(b);
    if b.build.engine == EngineId::Strata && crate::strata::build_has_manifest(b) {
        match crate::strata::verify_build_requirement(b) {
            Ok(()) => record_step(
                &mut steps,
                on_step,
                SmokeStep {
                    name: "runtime".into(),
                    ok: true,
                    detail: "the manifest entrypoint and the paired Control version satisfy this build".into(),
                },
            ),
            Err(e) => {
                let detail = e.to_string();
                record_step(&mut steps, on_step, SmokeStep { name: "runtime".into(), ok: false, detail: detail.clone() });
                if failure.is_none() {
                    failure = Some(format!("runtime: {detail}"));
                }
            }
        }
    }
    let mut run = |name: &str, exe: &Path, args: &[&str], expect: &dyn Fn(i32, &str) -> std::result::Result<(), String>| {
        let r = run_probe(exe, args, &path_extra, log_dir, name);
        let (ok, detail) = match r {
            Ok((code, out)) => match expect(code, &out) {
                Ok(()) => (true, one_line(&out)),
                Err(why) => (false, probe_failure(b.build.engine, b, code, &out, why)),
            },
            Err(e) => (false, e),
        };
        if !ok && failure.is_none() {
            failure = Some(format!("{name}: {detail}"));
        }
        if ok && version_line.is_none() {
            version_line = Some(detail.clone());
        }
        record_step(&mut steps, on_step, SmokeStep { name: name.to_string(), ok, detail });
    };
    match b.build.engine {
        // llama.cpp has its own update smoke test (a tiny model, version and health); this one is only for the other engines.
        EngineId::LlamaCpp => {}
        EngineId::Strata => {
            run("version", &b.server_exe, &["--version"], &|code, out| if code == 0 && out.contains(version) { Ok(()) } else { Err(format!("it said {:?} (exit {code}), not version {version}", one_line(out))) });
            if let Some(py) = b.components.get("python") {
                run("python", py, &["-c", "import sys; print(sys.version_info[0])"], &|code, out| if code == 0 && out.trim() == "3" { Ok(()) } else { Err(format!("the control server's Python did not start (exit {code})")) });
            }
            let server = b.components.get("control_dir").map(|d| d.join("serve").join("server.py"));
            let ok = server.as_ref().is_some_and(|p| p.is_file());
            record_step(&mut steps, on_step, SmokeStep { name: "control".into(), ok, detail: server.map(|p| p.display().to_string()).unwrap_or_default() });
            if !ok && failure.is_none() {
                failure = Some("control server: serve/server.py is missing".into());
            }
        }
        EngineId::Polystrata => {
            let vision = crate::vision::reader_exe(&b.bin_dir).unwrap_or_else(|| b.bin_dir.join("strata-vision"));
            run("vision", &vision, &["--version"], &|code, _| if code == 0 { Ok(()) } else { Err(format!("strata-vision did not start (exit {code})")) });
            run("engine", &b.server_exe, &["--help"], &|_, out| if out.contains("usage: strata-poly") { Ok(()) } else { Err(format!("strata-poly did not print its usage: {:?}", one_line(out))) });
        }
        EngineId::Ninfer => {
            run("flags", &b.server_exe, &["--help"], &|code, out| {
                if code == 0 && !out.trim().is_empty() { Ok(()) }
                else { Err(format!("NInfer could not print its usage (exit {code}): {}", one_line(out))) }
            });
        }
        EngineId::Kvmem => {
            let root = b.components.get("package_root").map(PathBuf::as_path).unwrap_or(b.root.as_path());
            match crate::kvmem::identity::inspect_package(root) {
                Ok(info) if info.version == version.trim_start_matches('v') => record_step(
                    &mut steps,
                    on_step,
                    SmokeStep { name: "metadata".into(), ok: true, detail: format!("KVMem {} ({}) package metadata and required files match the reviewed shape; no engine program was run", info.release, info.variant.target()) },
                ),
                Ok(info) => {
                    let detail = format!("the KVMem package identifies itself as {}, not {version}; no engine program was run", info.version);
                    record_step(&mut steps, on_step, SmokeStep { name: "metadata".into(), ok: false, detail: detail.clone() });
                    if failure.is_none() { failure = Some(format!("metadata: {detail}")); }
                }
                Err(why) => {
                    let detail = format!("the KVMem package no longer matches the reviewed release: {why}; no engine program was run");
                    record_step(&mut steps, on_step, SmokeStep { name: "metadata".into(), ok: false, detail: detail.clone() });
                    if failure.is_none() { failure = Some(format!("metadata: {detail}")); }
                }
            }
        }
        EngineId::Basalt => {
            run("flags", &b.server_exe, &["--list-flags"], &|code, out| {
                // Unknown flags on an otherwise running build are not a refusal.
                if code == 0 && !out.trim().is_empty() { Ok(()) }
                else { Err(format!("Basalt could not list its flags (exit {code}): {out}")) }
            });
            // Only an incoming update must supply a working converter. Rollback and
            // imported native-pack builds need to start without running converter code.
            if let (true, Some(py), Some(dir)) = (check_converter, b.components.get("python"), b.components.get("converter_dir")) {
                let script = dir.join("convert.py");
                run("converter", py, &["-B", &script.to_string_lossy(), "--help"], &|code, out| {
                    let flags = ["--gguf", "--out", "--no-vision", "--compat-bf16", "--mmproj", "--verify"];
                    if code == 0 && flags.iter().all(|flag| out.split(|c: char| c.is_whitespace() || c == '[' || c == ']').any(|s| s == *flag)) { Ok(()) }
                    else { Err(format!("Basalt converter did not expose the GGUF interface (exit {code}): {out}")) }
                });
            }
            // The converter check only proves `convert.py --help`; v0.8.0's `basalt serve` also checks the interpreter
            // it picks against the release's `uv.lock` before loading the model. Run the same lock-file check here so
            // an update is never switched to a build whose server cannot start.
            match crate::basalt::serve_python_env(b) {
                crate::basalt::ServePythonEnv::NotApplicable => {}
                crate::basalt::ServePythonEnv::Ready { python, packages } => {
                    record_step(&mut steps, on_step, SmokeStep { name: "serve_python".into(), ok: true, detail: format!("{} satisfies uv.lock ({} packages)", python.display(), packages) });
                }
                crate::basalt::ServePythonEnv::Problem { detail } => {
                    let retry = match crate::engine_build::library_root_of(b).map(|p| crate::basalt::absolute_path(&p)) {
                        Some(lib) => format!("run the same command again with `--library {}`", crate::types::quote_cmd(&lib.to_string_lossy())),
                        None => "run the same command again".to_string(),
                    };
                    let detail = basalt_env_fix_sentence(b, &detail, &retry);
                    if failure.is_none() {
                        failure = Some(format!("serve_python: {detail}"));
                    }
                    record_step(&mut steps, on_step, SmokeStep { name: "serve_python".into(), ok: false, detail });
                }
            }
        }
    }
    SmokeReport {
        passed: failure.is_none(),
        kind: SmokeKind::VersionAndHealth,
        version_line,
        model: None,
        steps,
        failure_code: failure.as_ref().map(|f| Coded::new(Code::UpdateSmokeFailed).with("build", version.to_string()).with("detail", f.clone())),
        failure,
        elapsed_ms: t0.elapsed().as_millis() as u64,
        log_dir: log_dir.to_path_buf(),
    }
}
