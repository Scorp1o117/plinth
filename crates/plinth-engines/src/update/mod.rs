//! Engine update detection, one-click update with a start-up test, and rollback.
//!
//! * **Check** (`Updater::check_all` / `check`): per engine the installed version, the latest
//!   version, a release-notes link, the download size for this PC's backend, whether Plinth's pinned
//!   compatibility data is older than the new build, and the known issues the new build clears.
//!   Answers are cached for 24 hours (see [`github`]).
//! * **Update** (`Updater::update`, llama.cpp): download into a new folder next to the old one,
//!   verify size and SHA-256, unpack, run a short start-up test, and only then point
//!   `active.json` at it. Any failure leaves the old build active. The old build is kept.
//! * **Rollback** (`Updater::rollback`): points `active.json` back to the previous build.
//!
//! The other three engines use the same staging and rollback rules in [`other`].
//!
//! Everything here is blocking. From async code call it through `spawn_blocking`
//! (see [`crate::host::EngineHost::update_engine`]).

pub mod apply;
pub mod github;
pub mod issues;
mod converter;
pub mod other;
pub mod prune;
pub mod remote_zip;
pub mod smoke;
pub mod trust;

use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use plinth_core::msg::{Code, Coded, HasCode};
use serde::{Deserialize, Serialize};

use crate::assets;
use crate::download::{Downloader, RuntimeDownloader};
use crate::engine_build;
use crate::error::{Error, Result};
use crate::hardware::HardwareFacts;
use crate::library::{utc_iso, Library};
use crate::llama_cpp::{builds, catalog};
use crate::types::*;

pub use github::{FetchOrigin, GithubClient};
pub use issues::{IssueState, IssueStatus};
pub use smoke::{SmokeKind, SmokeReport, SmokeStep};

pub const LLAMA_REPO: &str = "ggml-org/llama.cpp";
pub const STRATA_REPO: &str = "Niko1221/Strata";
pub const POLYSTRATA_REPO: &str = "simplexai-labs/PolyStrata";
pub const BASALT_REPO: &str = "jesdga95/basalt";

/// How an engine is updated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSupport {
    /// `update` downloads, tests and switches by itself.
    Automatic,
    /// New releases are reported, but Plinth installs only the build it has verified.
    CheckOnly,
    /// No download exists that works; the build is imported by hand.
    ManualImportOnly,
}

/// Whether Plinth's pinned model-compatibility data (the llama.cpp architecture list in
/// plinth-hub) predates the new build.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompatDataStatus {
    /// The build the list was generated from, for example `b12971`.
    pub pinned_tag: String,
    /// The new build is newer than the list, so it may load architectures Plinth still marks as unsupported.
    pub older_than_latest: bool,
    pub message: String,
}

/// Where the SHA-256 a download is checked against came from. A mirror may deliver the bytes, but
/// the checksum has to come from a source it cannot forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChecksumTrust {
    /// Committed in Plinth's own data (`llama_cpp/catalog.rs`).
    Pinned,
    /// The signed engine list ([`crate::engine_manifest`]): a minisign-signed document the project publishes, which
    /// names the version and the size and SHA-256 of every file it has verified. It is fetched through the mirrors, so
    /// it is the source that works where `api.github.com` does not, and it is as trusted as a pin: the same project
    /// signs it.
    SignedManifest,
    /// The digest GitHub's official API (api.github.com, directly or with the user's own token)
    /// publishes for the release file.
    GithubOfficial,
    /// Only a mirror vouches for it, so it proves nothing against a forged mirror. Never installed by an update
    /// (`plinth engine import` installs a build the user got elsewhere).
    MirrorOnly,
    /// No checksum anywhere. Cannot be installed at all.
    Missing,
}

impl ChecksumTrust {
    /// Safe to install without asking.
    pub fn is_trusted(self) -> bool {
        matches!(self, ChecksumTrust::Pinned | ChecksumTrust::SignedManifest | ChecksumTrust::GithubOfficial)
    }

    /// How strong the source is, for the "weakest source of these files" answer: a pin and the signed list are as
    /// strong as each other, `api.github.com` a step below (it is one HTTPS lookup, not a signature Plinth holds).
    fn rank(self) -> u8 {
        match self {
            ChecksumTrust::Pinned | ChecksumTrust::SignedManifest => 3,
            ChecksumTrust::GithubOfficial => 2,
            ChecksumTrust::MirrorOnly => 1,
            ChecksumTrust::Missing => 0,
        }
    }
}

/// One engine's answer to "is there something newer?".
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EngineUpdateInfo {
    pub engine: EngineId,
    pub label: String,
    pub support: UpdateSupport,
    /// Why updates are not automatic (set unless `support` is `automatic`).
    pub support_note: Option<String>,
    pub installed_version: Option<String>,
    pub installed_backend: Option<Backend>,
    /// The release the installed build was pinned to (Strata, PolyStrata), for comparison with `latest_version`.
    pub installed_release: Option<String>,
    pub latest_version: Option<String>,
    #[serde(default)]
    pub upstream_version: Option<String>,
    #[serde(default)]
    pub blocked: Option<String>,
    /// The GitHub release that carries it when it has another name (`v1.1.1` for build `b12977`).
    pub latest_release: Option<String>,
    pub release_notes_url: Option<String>,
    pub published_at: Option<String>,
    /// Bytes to download for this PC's backend.
    pub download_bytes: Option<u64>,
    pub update_available: bool,
    /// The offered engine package is already installed, but its verified Strata Control companion needs repair.
    /// This is deliberately separate from `update_available`: the UI must not call it a version upgrade.
    #[serde(default)]
    pub control_repair: bool,
    /// GitHub publishes a SHA-256 for every file of the new build; without it an update is refused.
    pub sha256_published: bool,
    /// Where the checksum would come from (llama.cpp only). `mirror_only` means the update will
    /// ask api.github.com itself and offer "can't verify" when that does not answer.
    pub checksum_trust: Option<ChecksumTrust>,
    pub compat_data: Option<CompatDataStatus>,
    pub known_issues: Vec<IssueStatus>,
    /// Folder name of the build `rollback` would return to.
    pub previous_build: Option<String>,
    pub checked_at: String,
    pub source: Option<FetchOrigin>,
    /// Plain-language remark about the check itself (a mirror was rate limited, saved answer used).
    pub note: Option<String>,
    /// Why no answer could be had.
    pub problem: Option<String>,
    /// Whether the files already prepared for a model (converted weights, tokenizer) still work with the new build, from a
    /// probe made before anything is downloaded. Only set when an update is available (Strata, PolyStrata, Basalt).
    #[serde(default)]
    pub derived: Option<other::DerivedCompat>,
    /// What other graphics cards get from the same release, in one sentence (Strata, PolyStrata, Basalt).
    #[serde(default)]
    pub other_gpus: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateOutcome {
    /// The new build passed its test and is now active.
    Updated,
    /// The newest build is already the active one.
    AlreadyLatest,
    /// The wanted build was already in the library; it passed the test and was made active.
    SwitchedToExisting,
    /// Something went wrong; the old build is still active (`message` says why). That includes a new build whose
    /// checksum only a download mirror vouches for: it is never installed by an update, and nothing was downloaded.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateReport {
    pub engine: EngineId,
    pub outcome: UpdateOutcome,
    pub from: Option<String>,
    pub to: Option<String>,
    pub backend: Option<Backend>,
    /// Version that is active after this call (the old one when it failed).
    pub active_version: Option<String>,
    /// Folder name of the build `rollback` returns to.
    pub previous_build: Option<String>,
    /// One or two plain English sentences, for logs and the CLI.
    pub message: String,
    /// What happened as a message code with parameters (`update_updated`, `update_download_failed`, ...): the UI words it.
    pub result: Coded,
    /// The step that failed: `lookup`, `download`, `verify`, `unpack`, `smoke_test`, `switch`.
    pub failed_step: Option<String>,
    pub smoke: Option<SmokeReport>,
    pub downloaded_bytes: u64,
    /// Which address answered the release lookup.
    pub metadata_via: Option<String>,
    /// The weakest source of the checksums the files were checked against.
    pub checksum_trust: Option<ChecksumTrust>,
    /// Older builds deleted after a successful update (see [`prune`]).
    #[serde(default)]
    pub pruned: Vec<prune::PrunedBuild>,
    /// Disk space the deleted builds gave back.
    #[serde(default)]
    pub reclaimed_bytes: u64,
    /// What the update found out about the prepared files (Strata, PolyStrata, Basalt): do they still work with the new build?
    #[serde(default)]
    pub derived: Option<other::DerivedCompat>,
    pub log_dir: Option<PathBuf>,
    pub elapsed_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RollbackReport {
    pub engine: EngineId,
    pub from: String,
    pub to: String,
    pub message: String,
    pub result: Coded,
}

/// A build in the library, for a "versions" list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildEntry {
    pub folder: String,
    pub version: String,
    pub backend: Backend,
    pub active: bool,
    /// `rollback` would switch to this one.
    pub previous: bool,
    pub size_bytes: u64,
}

#[derive(Debug, Clone)]
pub struct UpdateOptions {
    /// A build tag (`b12971`, `12971`) or a release (`v1.1.1`). Default: the latest release.
    pub to: Option<String>,
    /// Default: the backend of the active build.
    pub backend: Option<Backend>,
    /// Model for the start-up test. Default: the smallest GGUF the library lists up to 1.5 GB (a model imported from
    /// another volume counts, wherever its bytes stay).
    pub smoke_model: Option<PathBuf>,
    /// The caller knows an instance of this engine is running (the desktop does).
    pub engine_running: bool,
    /// A download above this many bytes is refused. Default 2 GB.
    pub max_download_bytes: u64,
    /// Ask GitHub again even if the saved answer is younger than 24 hours.
    pub force_refresh: bool,
    pub smoke_timeout: Duration,
    /// Delete builds older than the active and the previous one after a successful update
    /// (default on). See [`prune`].
    pub prune_old: bool,
    /// For the proof only: the start-up test of an update of Strata, PolyStrata or Basalt is made to fail.
    pub test_fail_smoke: bool,
    /// The host is keeping the old running executable alive while a deferred update is staged and preflighted; the
    /// update targets a different build folder, so the old executable being open must not refuse it. Only set by
    /// [`crate::host::EngineHost::update_engine_with_preflight`].
    #[doc(hidden)]
    pub allow_running_exe: bool,
    /// For the proof only: the Strata companion repair stops after rewriting engine.json and before rewriting the
    /// install manifest, leaving its recovered journal in place exactly as a process exit between the two writes would.
    #[doc(hidden)]
    pub test_interrupt_repair_before_manifest: bool,
    /// For the proof only: the Strata companion repair stops after rewriting derived-identity.json and before replacing
    /// engine.json, leaving its recovered journal in place exactly as a process exit between the two writes would.
    #[doc(hidden)]
    pub test_interrupt_repair_before_engine_json: bool,
}

impl Default for UpdateOptions {
    fn default() -> Self {
        Self {
            to: None,
            backend: None,
            smoke_model: None,
            engine_running: false,
            max_download_bytes: 2_000_000_000,
            force_refresh: false,
            smoke_timeout: Duration::from_secs(180),
            prune_old: true,
            allow_running_exe: false,
            test_fail_smoke: false,
            test_interrupt_repair_before_manifest: false,
            test_interrupt_repair_before_engine_json: false,
        }
    }
}

/// What the latest (or a chosen) llama.cpp release offers for one backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetAsset {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: Option<String>,
    /// Where `sha256` came from.
    pub trust: ChecksumTrust,
    /// Set when two sources disagree about this file (a pin and the API, a mirror and the official
    /// API). Such an update is refused, with no way to confirm it.
    #[serde(default)]
    pub conflict: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LlamaTarget {
    /// The build number tag, `b12977`.
    pub build_tag: String,
    /// Newest numbered tag seen, even if it lacks this backend's complete asset set.
    #[serde(default)]
    pub newest_numbered: Option<String>,
    /// The GitHub release it belongs to (`v1.1.1`; equals `build_tag` for a plain build release).
    pub release_tag: String,
    pub notes_url: String,
    pub published_at: Option<String>,
    pub notes: Option<String>,
    pub assets: Vec<TargetAsset>,
    pub metadata_via: String,
    pub origin: FetchOrigin,
    pub note: Option<String>,
    /// API path of the release that lists the assets (for the cross-check against github.com).
    pub assets_path: Option<String>,
}

impl LlamaTarget {
    pub fn download_bytes(&self) -> u64 {
        self.assets.iter().map(|a| a.size).sum()
    }
    pub fn sha256_published(&self) -> bool {
        !self.assets.is_empty() && self.assets.iter().all(|a| a.sha256.is_some())
    }
    /// The weakest trust among the files.
    pub fn checksum_trust(&self) -> ChecksumTrust {
        self.assets.iter().map(|a| a.trust).min_by_key(|t| t.rank()).unwrap_or(ChecksumTrust::Missing)
    }

    /// The file names the shell needs: what a message names when no source could vouch for the build.
    pub fn untrusted_names(&self) -> Vec<String> {
        self.assets.iter().filter(|a| !a.trust.is_trusted()).map(|a| a.name.clone()).collect()
    }
}

/// The signed engine list of one updater, as its trust steps see it: the document and where it came from, or why
/// there is none. See [`crate::engine_manifest`].
#[derive(Debug, Clone, Default)]
pub struct SignedManifest {
    pub doc: Option<crate::engine_manifest::Doc>,
    /// The source the document came from (the mirror that carried it, or the official address).
    pub via: Option<String>,
    /// What the sources said on the way (a mirror with an expired list, a source that did not answer).
    pub notes: Vec<String>,
    pub problem: Option<crate::engine_manifest::Problem>,
}

impl SignedManifest {
    /// A signature that does not verify stops the walk: no other source is asked and nothing is installed.
    pub fn stops_the_walk(&self) -> bool {
        self.problem.as_ref().is_some_and(crate::engine_manifest::Problem::stops_the_walk)
    }

    /// One clause naming the list and where it came from, or why it could not be used.
    pub fn summary(&self) -> String {
        match (&self.doc, &self.via) {
            (Some(d), Some(via)) => format!("the signed engine list #{0} (from {via})", d.sequence),
            (Some(d), None) => format!("the signed engine list #{0}", d.sequence),
            (None, _) => match &self.problem {
                Some(p) => p.sentence(),
                None => "the signed engine list was not asked for".into(),
            },
        }
    }
}

pub struct Updater {
    pub(crate) lib: Library,
    pub(crate) gh: GithubClient,
    pub(crate) dl: Arc<dyn Downloader>,
    /// The signed engine list, loaded at most once per updater (four engines are checked in a row, and an update then
    /// asks for the same document).
    pub(crate) manifest: crate::engine_manifest::TrustedCache,
    /// The keys and the accepted sequence, kept for the life of this updater (a rotation applies at once).
    pub(crate) manifest_trust: std::sync::Mutex<Option<crate::engine_manifest::Trust>>,
    /// A document a test hands in, instead of loading one.
    pub(crate) manifest_override: Option<crate::engine_manifest::Verified>,
    pub(crate) compat_tag: Option<String>,
    /// Disk budget given by the caller; `None` = read `PLINTH_MAX_NEW_BYTES` when needed.
    pub(crate) budget: Option<Option<plinth_runtime::budget::Budget>>,
    /// The downloader is the one `new` made (so `with_budget` can hand it the budget); `with_downloader` clears this.
    default_dl: bool,
    /// The proxy `new` was given, so `with_budget` rebuilds the downloader with the same one.
    default_proxy: Option<String>,
    /// Converter pins added by a test for a stand-in Basalt release (see [`with_basalt_converter_pin`](Self::with_basalt_converter_pin)).
    basalt_converter_pins: Vec<(String, assets::Asset)>,
    // Reuse a checked tag within the preflight and installation of a single update.
    converter_cache: std::sync::Mutex<Option<other::TargetFile>>,
    // A desktop job owns its updater. Keep the exact write, not a later read of active.json.
    polystrata_switch: std::sync::Mutex<Option<crate::active::ActivePointer>>,
}

impl Updater {
    /// `mirrors` come from `Settings::github_mirrors` (tried in order, the official address last). `proxy` is the
    /// settings proxy: the release metadata **and** the engine packages both go through it, so a preview that a proxy
    /// answered and the download that follows it cannot take different routes.
    pub fn new(lib: Library, mirrors: &[String], proxy: Option<&str>) -> Result<Self> {
        let gh = GithubClient::new(&lib, mirrors, proxy)?;
        // One bounded attempt per source (a dead mirror is left for the next one), the same budget every engine
        // install uses: see `crate::download::engine_asset_config` - with the same proxy the metadata uses.
        let dl = Arc::new(RuntimeDownloader::with_config(lib.root(), crate::download::engine_asset_config_with_proxy(proxy))?);
        Ok(Self {
            lib,
            gh,
            dl,
            compat_tag: None,
            budget: None,
            default_dl: true,
            default_proxy: proxy.map(str::to_string),
            basalt_converter_pins: Vec::new(),
            converter_cache: Default::default(),
            polystrata_switch: Default::default(),
            manifest: crate::engine_manifest::TrustedCache::default(),
            manifest_trust: std::sync::Mutex::new(None),
            manifest_override: None,
        })
    }

    /// The tag Plinth's llama.cpp architecture list was generated from (`LlamaCppBuild::pinned().tag`).
    pub fn with_compat_tag(mut self, tag: impl Into<String>) -> Self {
        self.compat_tag = Some(tag.into());
        self
    }

    /// Uses this disk budget (`None` = no limit) instead of reading `PLINTH_MAX_NEW_BYTES`, for the pre-check, the
    /// download (the default downloader counts its bytes against it before it writes them) and the unpacking.
    /// A downloader given with [`with_downloader`](Self::with_downloader) keeps whatever budget it was built with.
    /// See the crate docs, "Disk budget", for what the budget does and does not promise.
    pub fn with_budget(mut self, budget: Option<plinth_runtime::budget::Budget>) -> Self {
        if self.default_dl {
            // the same proxy the updater was made with: rebuilding the downloader must not drop it
            if let Ok(dl) = RuntimeDownloader::with_config(self.lib.root(), crate::download::engine_asset_config_with_proxy(self.default_proxy.as_deref())) {
                self.dl = Arc::new(dl.with_budget(budget.clone()));
            }
        }
        self.budget = Some(budget);
        self
    }

    pub(crate) fn budget(&self) -> Result<Option<plinth_runtime::budget::Budget>> {
        match &self.budget {
            Some(b) => Ok(b.clone()),
            None => self.lib.budget(),
        }
    }

    pub fn with_downloader(mut self, dl: Arc<dyn Downloader>) -> Self {
        self.dl = dl;
        self.default_dl = false;
        self
    }

    /// Replaces the GitHub client (tests point it at a local server).
    pub fn with_github(mut self, gh: GithubClient) -> Self {
        self.gh = gh;
        self
    }

    /// Uses this document instead of loading one in the legacy [`Self::signed_manifest`] DTO. This is a test-only /
    /// legacy check override: it is deliberately NOT accepted by [`Self::trusted_manifest`] or the type-safe package
    /// installation interfaces, because it has no signature-verified [`crate::engine_manifest::TrustedManifest`].
    #[doc(hidden)]
    pub fn with_signed_manifest(mut self, doc: crate::engine_manifest::Doc) -> Self {
        self.manifest_override = Some(crate::engine_manifest::Verified { doc, via: "the signed engine list".into(), notes: vec![] });
        self
    }

    fn load_trusted_manifest(&self) -> std::result::Result<crate::engine_manifest::TrustedManifest, crate::engine_manifest::Problem> {
        let (value, problem) = self.manifest.get(|| {
            let mut guard = self.manifest_trust.lock().unwrap_or_else(|p| p.into_inner());
            let trust = guard.get_or_insert_with(|| crate::engine_manifest::Trust::in_library(&self.lib));
            crate::engine_manifest::load_trusted(&self.gh, trust)
        });
        match value {
            Some(v) => Ok(v),
            None => Err(problem.unwrap_or_else(|| crate::engine_manifest::Problem::Unreachable(vec![]))),
        }
    }

    /// The signed engine list as the existing Trust path loaded it, in an opaque type that the
    /// type-safe installation APIs consume. A test-only [`Self::with_signed_manifest`] override is
    /// refused here; it can only affect the legacy [`Self::signed_manifest`] display DTO.
    pub fn trusted_manifest(&self) -> std::result::Result<crate::engine_manifest::TrustedManifest, crate::engine_manifest::Problem> {
        if self.manifest_override.is_some() {
            return Err(crate::engine_manifest::Problem::Malformed(
                "the test-only signed manifest override is not a signature-verified Trust result".into(),
            ));
        }
        self.load_trusted_manifest()
    }

    /// The signed engine list of this updater: the document with its signature checked, or the reason there is none.
    /// Loaded at most once, from the official address and then every configured mirror, with each document and its
    /// signature fetched from the same origin.
    pub fn signed_manifest(&self) -> SignedManifest {
        if let Some(v) = &self.manifest_override {
            return SignedManifest { doc: Some(v.doc.clone()), via: Some(v.via.clone()), notes: v.notes.clone(), problem: None };
        }
        match self.load_trusted_manifest() {
            Ok(trusted) => SignedManifest {
                doc: Some(trusted.doc().clone()),
                via: Some(trusted.via().unwrap_or("the signed engine list").to_string()),
                notes: trusted.notes().to_vec(),
                problem: None,
            },
            Err(problem) => SignedManifest { doc: None, via: None, notes: Vec::new(), problem: Some(problem) },
        }
    }

    /// The key ids the signed list is checked against (the compiled-in ones plus a rotation this updater adopted).
    pub fn manifest_keys(&self) -> Vec<String> {
        let mut guard = self.manifest_trust.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_mut() {
            Some(t) => t.key_ids(),
            None => {
                let t = crate::engine_manifest::Trust::in_library(&self.lib);
                let ids = t.key_ids();
                *guard = Some(t);
                ids
            }
        }
    }

    pub fn library(&self) -> &Library {
        &self.lib
    }

    /// Adds a pin for the converter source of a Basalt release, next to the one Plinth ships. For tests that publish a stand-in
    /// release from a local server; the pin is what the converter download is checked against, as the shipped one is.
    #[doc(hidden)]
    pub fn with_basalt_converter_pin(mut self, release_tag: &str, asset: assets::Asset) -> Self {
        self.basalt_converter_pins.push((release_tag.to_string(), asset));
        self
    }

    /// The pinned converter source for a Basalt release, if Plinth has one.
    pub(crate) fn basalt_converter_pin(&self, release_tag: &str) -> Option<assets::Asset> {
        self.basalt_converter_pins.iter().find(|(t, _)| t == release_tag).map(|(_, a)| *a).or_else(|| assets::basalt_converter_pin(release_tag))
    }

    fn clear_check_cache(&self) {
        self.manifest.clear();
        *self.converter_cache.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    // ---- checking ------------------------------------------------------------------------

    /// One answer per engine, in the order llama.cpp, Strata, PolyStrata, Basalt. Never fails: a
    /// problem is written into the entry. NInfer is used in place and is not part of the update list.
    pub fn check_all(&self, force: bool) -> Vec<EngineUpdateInfo> {
        if force { self.clear_check_cache(); }
        EngineId::ALL.iter().filter(|e| **e != EngineId::Ninfer && **e != EngineId::Kvmem).map(|e| self.check_one(*e, force)).collect()
    }

    pub fn check(&self, engine: EngineId, force: bool) -> EngineUpdateInfo {
        if force { self.clear_check_cache(); }
        self.check_one(engine, force)
    }

    fn check_one(&self, engine: EngineId, force: bool) -> EngineUpdateInfo {
        match engine {
            EngineId::LlamaCpp => self.check_llama(force),
            other => self.check_other(other, force),
        }
    }

    fn blank(&self, engine: EngineId) -> EngineUpdateInfo {
        let (support, note) = if engine == EngineId::Ninfer {
            (UpdateSupport::ManualImportOnly, Some("NInfer is used in place from your existing folder and is not downloaded or updated by Plinth.".into()))
        } else if engine == EngineId::Kvmem {
            (UpdateSupport::ManualImportOnly, Some("KVMem v0.20.poly2 is an independent kvmem/kvmem distribution imported in place from your unpacked package and is not downloaded or updated by Plinth.".into()))
        } else {
            (UpdateSupport::Automatic, None::<String>)
        };
        EngineUpdateInfo {
            engine,
            label: engine.label().into(),
            support,
            support_note: note,
            installed_version: None,
            installed_backend: None,
            installed_release: None,
            latest_version: None,
            upstream_version: None,
            blocked: None,
            latest_release: None,
            release_notes_url: None,
            published_at: None,
            download_bytes: None,
            update_available: false,
            control_repair: false,
            sha256_published: false,
            checksum_trust: None,
            compat_data: None,
            known_issues: vec![],
            previous_build: None,
            checked_at: utc_iso(std::time::SystemTime::now()),
            source: None,
            note: None,
            problem: None,
            derived: None,
            other_gpus: None,
        }
    }

    fn check_llama(&self, force: bool) -> EngineUpdateInfo {
        let mut info = self.blank(EngineId::LlamaCpp);
        let installed = builds::installed(&self.lib);
        let current = installed.first();
        info.installed_version = current.map(|b| b.build.version.clone());
        info.installed_backend = current.map(|b| b.build.backend);
        info.previous_build = crate::active::read(&self.lib, EngineId::LlamaCpp).and_then(|p| p.previous);
        let backend = current.map(|b| b.build.backend).unwrap_or_else(|| catalog::choose(&HardwareFacts::probe_basic()).backend);
        match self.resolve_llama(None, backend, force) {
            Ok(mut t) => {
                if t.assets.iter().any(|a| a.conflict.is_some()) {
                    info.blocked = Some("conflict".into());
                } else if t.assets_path.is_some() && !t.checksum_trust().is_trusted() {
                    if let Err(failure) = self.establish_trust(&mut t) {
                        if matches!(failure.coded.code, Code::UpdateMirrorMismatch | Code::UpdateChecksumConflict | Code::UpdateManifestRejected) {
                            info.blocked = Some("conflict".into());
                        }
                    }
                }
                if t.assets_path.is_none() && t.checksum_trust() == ChecksumTrust::SignedManifest {
                    info.blocked = Some("manifest_only".into());
                } else {
                    info.upstream_version = Some(t.newest_numbered.clone()
                        .filter(|n| issues::compare_versions(n, &t.build_tag).is_some_and(|o| o.is_gt()))
                        .unwrap_or_else(|| t.release_tag.clone()));
                }
                info.latest_version = Some(t.build_tag.clone());
                info.latest_release = (t.release_tag != t.build_tag).then(|| t.release_tag.clone());
                info.release_notes_url = Some(t.notes_url.clone());
                info.published_at = t.published_at.clone();
                info.download_bytes = Some(t.download_bytes());
                info.sha256_published = t.sha256_published();
                info.checksum_trust = Some(t.checksum_trust());
                info.source = Some(t.origin);
                info.note = t.note.clone();
                info.update_available = match &info.installed_version {
                    Some(v) => issues::compare_versions(&t.build_tag, v) == Some(Ordering::Greater),
                    None => false,
                };
                if let Some(pinned) = &self.compat_tag {
                    let older = issues::compare_versions(&t.build_tag, pinned) == Some(Ordering::Greater);
                    info.compat_data = Some(CompatDataStatus {
                        pinned_tag: pinned.clone(),
                        older_than_latest: older,
                        message: if older {
                            format!(
                                "Plinth's list of model types llama.cpp can load was made from build {pinned}. Build {} is newer, so it may load model types that Plinth still shows as unsupported until the list is refreshed.",
                                t.build_tag
                            )
                        } else {
                            format!("Plinth's list of model types llama.cpp can load (build {pinned}) is as new as build {}.", t.build_tag)
                        },
                    });
                }
                info.known_issues = issues::evaluate(
                    &issues::all(),
                    EngineId::LlamaCpp,
                    current.map(|b| (b.build.version.as_str(), b.commit.as_deref())),
                    Some(&t.build_tag),
                    t.notes.as_deref(),
                );
            }
            Err(e) => info.problem = Some(plain_error(&e)),
        }
        info
    }

    // ---- what a release offers --------------------------------------------------------------

    /// Finds the build to install: `to` (a build tag or release) or the latest release, with the
    /// files for `backend`.
    ///
    /// The sources, in the order they are tried, are the ones of the checksums too (see [`super::trust`]):
    /// 1. GitHub's API (through the mirrors, checksums included);
    /// 2. the web redirect and the file sizes, when the API cannot be reached (no checksum);
    /// 3. the signed engine list ([`crate::engine_manifest`]) — the only source left when the release
    ///    information itself cannot be fetched, and the one that carries the checksums on a network where
    ///    `api.github.com` does not answer. A build from it is a build Plinth has verified.
    pub fn resolve_llama(&self, to: Option<&str>, backend: Backend, force: bool) -> Result<LlamaTarget> {
        let signed = |why: Option<String>, this: &Self| match this.resolve_llama_signed(to, backend) {
            Ok(mut t) => {
                t.note = Some(match (why, t.note) {
                    (Some(w), Some(n)) => format!("{n} The release information itself came from the signed engine list, because GitHub's could not be read: {w}"),
                    (Some(w), None) => format!("The release information came from the signed engine list, because GitHub's could not be read: {w}"),
                    (None, Some(n)) => n,
                    (None, None) => "The release information came from the signed engine list.".into(),
                });
                Ok(t)
            }
            Err(e) => match why {
                Some(w) => Err(Error::Download { url: this.gh.api.clone(), reason: format!("{w} The signed engine list has no build for this PC either: {e}") }),
                None => Err(e),
            },
        };
        match self.resolve_llama_api(to, backend, force) {
            Ok(t) => Ok(t),
            Err(e @ Error::Download { .. }) if !e.to_string().contains("no such release") => match self.resolve_llama_web(to, backend) {
                Ok(t) => Ok(t),
                Err(web) => signed(Some(format!("{} ({web})", plain_error(&e))), self),
            },
            Err(e @ Error::Unsupported(_)) => signed(Some(plain_error(&e)), self),
            Err(e) => match self.resolve_llama_signed(to, backend) {
                Ok(t) => Ok(t),
                Err(_) => Err(e),
            },
        }
    }

    /// The build the signed engine list names: `to` when the list carries that version, else the newest version it
    /// lists for this engine. Every file gets its size and SHA-256 from the signature-checked document
    /// ([`ChecksumTrust::SignedManifest`]), so this is a complete target — no `api.github.com` is needed for it.
    fn resolve_llama_signed(&self, to: Option<&str>, backend: Backend) -> Result<LlamaTarget> {
        let signed = self.signed_manifest();
        if signed.stops_the_walk() {
            return Err(Error::Unsupported(signed.summary()));
        }
        let doc = signed.doc.as_ref().ok_or_else(|| Error::Unsupported(signed.summary()))?;
        let picked = match to {
            Some(t) => {
                let tag = normalize_tag(t);
                doc.versions(EngineId::LlamaCpp).iter().find(|v| v.version == tag).ok_or_else(|| {
                    Error::Unsupported(format!("The signed engine list does not carry llama.cpp {tag}; it names {}.", doc.versions(EngineId::LlamaCpp).iter().map(|v| v.version.as_str()).collect::<Vec<_>>().join(", ")))
                })?
            }
            None => doc
                .newest(EngineId::LlamaCpp)
                .ok_or_else(|| Error::Unsupported("The signed engine list names no llama.cpp build, so Plinth has nothing it can install from it.".into()))?,
        };
        // The list names files, not a release listing: the same matcher that picks this PC's files from a release picks
        // them here, from the names the list carries (a size and a digest per file, so `pick_assets` can be reused).
        let rel = github::GhRelease {
            tag_name: picked.release.clone().unwrap_or_else(|| picked.version.clone()),
            name: None,
            html_url: format!("{}/{LLAMA_REPO}/releases/tag/{}", self.gh.web, picked.release.clone().unwrap_or_else(|| picked.version.clone())),
            published_at: None,
            body: None,
            prerelease: false,
            assets: picked
                .assets
                .iter()
                .map(|a| github::GhAsset {
                    name: a.name.clone(),
                    size: a.size,
                    digest: Some(format!("sha256:{}", a.sha256())),
                    browser_download_url: format!("{}/{LLAMA_REPO}/releases/download/{}/{}", self.gh.web, picked.version, a.name),
                })
                .collect(),
        };
        let mut assets = pick_assets_host(&rel, &picked.version, backend, &self.gh.web, false)?;
        trust::apply_to_assets(&mut assets, EngineId::LlamaCpp, doc).map_err(Error::Unsupported)?;
        // A file the list does not carry keeps only a mirrored answer, and the trust step refuses it: say so here.
        if let Some(a) = assets.iter().find(|a| !a.trust.is_trusted()) {
            return Err(Error::Unsupported(format!("The signed engine list does not carry {} of build {}.", a.name, picked.version)));
        }
        Ok(LlamaTarget {
            newest_numbered: None,
            build_tag: picked.version.clone(),
            release_tag: picked.release.clone().unwrap_or_else(|| picked.version.clone()),
            notes_url: rel.html_url.clone(),
            published_at: None,
            notes: None,
            assets,
            metadata_via: signed.via.clone().unwrap_or_else(|| "the signed engine list".into()),
            origin: FetchOrigin::Network,
            note: Some(format!("{} names this build.", signed.summary())),
            assets_path: None,
        })
    }

    fn resolve_llama_api(&self, to: Option<&str>, backend: Backend, force: bool) -> Result<LlamaTarget> {
        let mut newest_numbered = None;
        let (rel, f) = match to {
            None => {
                // /latest is a stable release whose notes can point at a weeks-old snapshot.
                // Prefer a newer numbered build only if the complete host package exists.
                let stable = self.gh.release_latest(LLAMA_REPO, force);
                let floor = stable.as_ref().ok().and_then(|(r, _)| nightly_tag_of(r).or_else(|| Some(r.tag_name.clone())));
                let recent = self.gh.get_json(&format!("/repos/{LLAMA_REPO}/releases?per_page=20"), force).ok().and_then(|f| {
                    let rows: Vec<github::GhRelease> = serde_json::from_str(&f.body).ok()?;
                    let official = f.via == self.gh.api;
                    newest_numbered = rows.iter().filter_map(|r| r.tag_name.strip_prefix('b')?.parse::<u64>().ok())
                        .max().map(|n| format!("b{n}"));
                    let r = rows.into_iter().filter(|r| {
                        let tag = &r.tag_name;
                        tag.strip_prefix('b').and_then(|s| s.parse::<u64>().ok()).is_some()
                            && floor.as_ref().is_none_or(|v| issues::compare_versions(tag, v).is_none_or(|o| o.is_gt()))
                            && pick_assets_host(r, tag, backend, &self.gh.web, official).is_ok()
                    }).max_by_key(|r| r.tag_name[1..].parse::<u64>().ok())?;
                    Some((r, f))
                });
                match recent { Some(pair) => pair, None => stable? }
            },
            Some(t) => self.gh.release_by_tag(LLAMA_REPO, &normalize_tag(t), force)?,
        };
        let (build_tag, assets_rel, assets_fetch) = if has_platform_builds(&rel) {
            (rel.tag_name.clone(), rel.clone(), f.clone())
        } else {
            let tag = nightly_tag_of(&rel).ok_or_else(|| {
                Error::Unsupported(format!("The release {} does not say which build belongs to it, so Plinth cannot pick a download.", rel.tag_name))
            })?;
            let (r2, f2) = self.gh.release_by_tag(LLAMA_REPO, &tag, force)?;
            (tag, r2, f2)
        };
        let official = assets_fetch.via == self.gh.api;
        let mut assets = pick_assets_host(&assets_rel, &build_tag, backend, &self.gh.web, official)?;
        // The signed list is a source of the checksums as well (a pin and `api.github.com` stay the stronger ones), so a
        // check on a network where only a mirror answers can still offer the update.
        if assets.iter().any(|a| !a.trust.is_trusted()) {
            if let Some(doc) = &self.signed_manifest().doc {
                let _ = trust::apply_to_assets(&mut assets, EngineId::LlamaCpp, doc);
            }
        }
        let mut note = f.note.clone();
        if let Some(n) = &assets_fetch.note {
            note = Some(match note {
                Some(a) => format!("{a} {n}"),
                None => n.clone(),
            });
        }
        Ok(LlamaTarget {
            newest_numbered,
            build_tag: build_tag.clone(),
            release_tag: rel.tag_name.clone(),
            notes_url: rel.html_url.clone(),
            published_at: rel.published_at.clone(),
            notes: rel.body.clone(),
            assets,
            metadata_via: assets_fetch.via.clone(),
            origin: assets_fetch.origin,
            note,
            assets_path: Some(format!("/repos/{LLAMA_REPO}/releases/tags/{build_tag}")),
        })
    }

    /// No API: the latest tag from the redirect of `/releases/latest`, the asset names from the
    /// pinned naming, the sizes from one-byte requests. No checksums.
    fn resolve_llama_web(&self, to: Option<&str>, backend: Backend) -> Result<LlamaTarget> {
        let release = match to {
            Some(t) => normalize_tag(t),
            None => self.gh.latest_tag_by_redirect(LLAMA_REPO)?,
        };
        let build_tag = if release.starts_with('b') && release[1..].chars().all(|c| c.is_ascii_digit()) {
            release.clone()
        } else {
            let url = format!("{}/{LLAMA_REPO}/releases/download/{release}/nightly-tag.txt", self.gh.web);
            self.gh.get_text(&url)?.trim().to_string()
        };
        let mut assets = Vec::new();
        for pinned in catalog::assets(backend) {
            let name = pinned.file.replace(catalog::RELEASE, &build_tag);
            let url = format!("{}/{LLAMA_REPO}/releases/download/{build_tag}/{name}", self.gh.web);
            let size = self.gh.file_size(&url).ok_or_else(|| Error::Download { url: url.clone(), reason: "the file could not be found".into() })?;
            let mut a = TargetAsset { name, url, size, sha256: None, trust: ChecksumTrust::Missing, conflict: None };
            apply_pin(&mut a);
            assets.push(a);
        }
        Ok(LlamaTarget {
            newest_numbered: None,
            notes_url: format!("{}/{LLAMA_REPO}/releases/tag/{release}", self.gh.web),
            build_tag,
            release_tag: release,
            published_at: None,
            notes: None,
            assets,
            metadata_via: self.gh.web.clone(),
            origin: FetchOrigin::Network,
            note: Some("GitHub's API could not be used (rate limit or no connection), so the release was found through the web page. The download has no published checksum.".into()),
            assets_path: None,
        })
    }

    // ---- builds ----------------------------------------------------------------------------

    /// The llama.cpp builds in the library with their roles.
    pub fn builds(&self, engine: EngineId) -> Vec<BuildEntry> {
        if engine != EngineId::LlamaCpp {
            // `installed_builds` puts the active build first
            let prev = crate::active::read(&self.lib, engine).and_then(|p| p.previous);
            return engine_build::installed_builds(&self.lib, engine)
                .into_iter()
                .enumerate()
                .map(|(i, b)| {
                    let folder = crate::active::dir_name(&b);
                    BuildEntry {
                        active: i == 0,
                        previous: prev.as_ref() == Some(&folder),
                        folder,
                        version: b.build.version.clone(),
                        backend: b.build.backend,
                        size_bytes: engine_build::tree_size(&b.root),
                    }
                })
                .collect();
        }
        let ptr = crate::active::read(&self.lib, engine);
        let list = builds::installed(&self.lib);
        let first = list.first().map(crate::active::dir_name);
        list.iter()
            .map(|b| {
                let folder = crate::active::dir_name(b);
                BuildEntry {
                    active: Some(&folder) == first.as_ref(),
                    previous: ptr.as_ref().and_then(|p| p.previous.as_ref()) == Some(&folder),
                    version: b.build.version.clone(),
                    backend: b.build.backend,
                    size_bytes: builds::dir_size(&b.root),
                    folder,
                }
            })
            .collect()
    }
}

pub(crate) fn release_of_url(url: &str) -> Option<String> {
    url.split("/releases/download/").nth(1)?.split('/').next().map(str::to_string)
}

fn engine_asset_matches(engine: EngineId, name: &str) -> bool {
    use crate::platform::HostPlatform;
    match engine {
        EngineId::Strata => {
            name.starts_with("strata-q4-lite-")
                && match HostPlatform::host() {
                    HostPlatform::Linux => name.ends_with("-linux-x86_64-cuda-cuda13.tar.gz"),
                    _ => name.ends_with("-windows-x86_64-cuda-cuda13.tar.gz"),
                }
        }
        EngineId::Polystrata => match HostPlatform::host() {
            HostPlatform::Linux => name.starts_with("strata-poly-linux-x64-cuda13-") && name.ends_with(".tar.gz"),
            _ => name.starts_with("strata-poly-windows-x64-") && name.ends_with(".zip") && !name.contains("-hip-"),
        },
        EngineId::Basalt => match HostPlatform::host() {
            HostPlatform::Linux => name.starts_with("basalt-") && name.ends_with("-linux-x64.tar.gz"),
            _ => name.starts_with("basalt-") && name.ends_with("-windows-x64.zip"),
        },
        EngineId::LlamaCpp => false,
        EngineId::Ninfer => false,
        EngineId::Kvmem => false,
    }
}

/// Does `name` name this platform's package of `backend` for this engine? The variants a release carries differ only in this
/// suffix (`-cuda-cuda12`, `-cuda-cuda13`, `-hip-rdna2`, `-hip-rdna3`, `-hip-rx9070`, `-sycl` for Strata;
/// `-hip-rdna1` … `-hip-igpu` for PolyStrata), so the name is the whole answer and nothing is guessed from the order.
pub fn asset_matches_backend(engine: EngineId, backend: Backend, name: &str) -> bool {
    use crate::platform::HostPlatform;
    asset_matches_backend_for(engine, backend, name, HostPlatform::host())
}

/// [`asset_matches_backend`] for one platform.
pub fn asset_matches_backend_for(engine: EngineId, backend: Backend, name: &str, platform: crate::platform::HostPlatform) -> bool {
    use crate::platform::HostPlatform;
    let strata = match backend {
        Backend::Cuda13 => "-cuda-cuda13.tar.gz",
        Backend::Cuda12 => "-cuda-cuda12.tar.gz",
        Backend::HipRdna2 => "-hip-rdna2.tar.gz",
        Backend::HipRdna3 => "-hip-rdna3.tar.gz",
        Backend::HipRdna4 => "-hip-rx9070.tar.gz",
        Backend::Sycl => "-sycl.tar.gz",
        _ => "",
    };
    let poly = match backend {
        Backend::Cuda13 => "strata-poly-windows-x64-",
        Backend::HipRdna1 => "-hip-rdna1-",
        Backend::HipRdna2 => "-hip-rdna2-",
        Backend::HipRdna3 => "-hip-rdna3-",
        Backend::HipRdna4 => "-hip-rdna4-",
        Backend::HipIgpu => "-hip-igpu-",
        _ => "",
    };
    match engine {
        EngineId::Strata => {
            // Upstream's Linux archive names use RX-family suffixes for these builds.
            // Keep the generic names valid but never treat an RDNA2 archive as RDNA3, or
            // let the Linux aliases select a Windows package.
            let linux_variant = platform == HostPlatform::Linux && match backend {
                Backend::HipRdna2 => name.ends_with("-hip-rx6000.tar.gz"),
                Backend::HipRdna3 => name.ends_with("-hip-rx7900.tar.gz"),
                Backend::HipIgpu => name.ends_with("-hip-halo.tar.gz"),
                _ => false,
            };
            let generic = !strata.is_empty() && name.ends_with(strata);
            if !name.starts_with("strata-q4-lite-") || !(generic || linux_variant) {
                return false;
            }
            match platform {
                HostPlatform::Linux => name.contains("-linux-x86_64"),
                _ => name.contains("-windows-x86_64"),
            }
        }
        EngineId::Polystrata => {
            if platform == HostPlatform::Linux {
                return backend == Backend::Cuda13 && name.starts_with("strata-poly-linux-x64-cuda13-") && name.ends_with(".tar.gz");
            }
            if !(name.starts_with("strata-poly-windows-x64-") && name.ends_with(".zip")) {
                return false;
            }
            if backend == Backend::Cuda13 {
                !name.contains("-hip-")
            } else {
                !poly.is_empty() && name.contains(poly)
            }
        }
        _ => false,
    }
}

/// `12971` -> `b12971`; anything else is used as given.
pub fn normalize_tag(t: &str) -> String {
    let t = t.trim();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        format!("b{t}")
    } else {
        t.to_string()
    }
}

fn has_windows_builds(rel: &github::GhRelease) -> bool {
    rel.assets.iter().any(|a| a.name.starts_with("llama-") && a.name.contains("-bin-win-"))
}

fn has_linux_builds(rel: &github::GhRelease) -> bool {
    rel.assets.iter().any(|a| a.name.starts_with("llama-") && a.name.contains("-bin-ubuntu-"))
}

/// Whether a release carries this platform's own build files (so its tag is the build tag).
fn has_platform_builds(rel: &github::GhRelease) -> bool {
    if crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux {
        has_linux_builds(rel)
    } else {
        has_windows_builds(rel)
    }
}

/// The `bNNNN` of a stable release whose assets are only a pointer: either the `Nightly build:`
/// line of the notes or the `nightly-tag.txt` convention.
fn nightly_tag_of(rel: &github::GhRelease) -> Option<String> {
    let body = rel.body.as_deref()?;
    let i = body.to_ascii_lowercase().find("nightly build")?;
    let rest = &body[i..];
    let j = rest.find("releases/tag/b")? + "releases/tag/".len();
    let digits: String = rest[j + 1..].chars().take_while(char::is_ascii_digit).collect();
    (!digits.is_empty()).then(|| format!("b{digits}"))
}

/// [`pick_assets`] for this platform.
pub(crate) fn pick_assets_host(rel: &github::GhRelease, tag: &str, backend: Backend, web: &str, official: bool) -> Result<Vec<TargetAsset>> {
    pick_assets_for(rel, tag, backend, web, official, crate::platform::HostPlatform::host())
}

/// The files of build `tag` for `backend` on one platform: the llama.cpp archive, plus the CUDA
/// runtime archive for CUDA. Windows archives are zips (`-bin-win-…-x64.zip`), Linux ones are
/// tarballs (`-bin-ubuntu-…-x64.tar.gz`, CPU is the bare `-bin-ubuntu-x64.tar.gz`), and the
/// runtime names differ (`cudart-llama-bin-win-…` vs `cudart-llama-b12971-bin-ubuntu-…`).
///
/// `web` is the official download address: a mirror's answer cannot send the download somewhere
/// else, any other address in it is replaced by the official one. `official` says whether the
/// release answer came from api.github.com itself (then its digests are trusted).
fn pick_assets(rel: &github::GhRelease, tag: &str, backend: Backend, web: &str, official: bool) -> Result<Vec<TargetAsset>> {
    pick_assets_for(rel, tag, backend, web, official, crate::platform::HostPlatform::Windows)
}

fn pick_assets_for(rel: &github::GhRelease, tag: &str, backend: Backend, web: &str, official: bool, platform: crate::platform::HostPlatform) -> Result<Vec<TargetAsset>> {
    use crate::platform::HostPlatform;
    let linux = platform == HostPlatform::Linux;
    let want = |what: &str| match backend {
        Backend::Cpu => what == "" || what == "cpu",
        Backend::Vulkan => what == "vulkan",
        Backend::Cuda12 => what.starts_with("cuda-12."),
        Backend::Cuda13 => what.starts_with("cuda-13."),
        // A HIP or SYCL package is never a llama.cpp release file.
        Backend::HipRdna1 | Backend::HipRdna2 | Backend::HipRdna3 | Backend::HipRdna4 | Backend::HipIgpu | Backend::Sycl => false,
    };
    let mut main: Option<(&github::GhAsset, String)> = None;
    for a in &rel.assets {
        let (prefix, suffix) = if linux {
            (format!("llama-{tag}-bin-ubuntu"), "-x64.tar.gz")
        } else {
            (format!("llama-{tag}-bin-win"), "-x64.zip")
        };
        // The Linux CPU archive is `llama-<tag>-bin-ubuntu-x64.tar.gz` (no `-cpu` segment).
        let what = a.name.strip_prefix(&prefix).and_then(|r| r.strip_suffix(suffix)).map(|r| r.trim_start_matches('-').to_string());
        if let Some(what) = what {
            if want(&what) && main.as_ref().is_none_or(|(_, w)| what.as_str() > w.as_str()) {
                main = Some((a, what));
            }
        }
    }
    let plat = if linux { "Linux" } else { "Windows" };
    let Some((main_asset, what)) = main else {
        return Err(Error::Unsupported(format!(
            "The release {tag} has no {plat} build for \"{}\", so it cannot be installed on this PC yet.",
            backend.label()
        )));
    };
    let as_target = |a: &github::GhAsset| {
        let url = if a.browser_download_url.starts_with(&format!("{web}/")) {
            a.browser_download_url.clone()
        } else {
            format!("{web}/{LLAMA_REPO}/releases/download/{tag}/{}", a.name)
        };
        let sha256 = a.sha256();
        let trust = match (&sha256, official) {
            (Some(_), true) => ChecksumTrust::GithubOfficial,
            (Some(_), false) => ChecksumTrust::MirrorOnly,
            (None, _) => ChecksumTrust::Missing,
        };
        let mut t = TargetAsset { name: a.name.clone(), url, size: a.size, sha256, trust, conflict: None };
        apply_pin(&mut t);
        t
    };
    let mut v = vec![as_target(main_asset)];
    if what.starts_with("cuda-") {
        let rt = if linux {
            format!("cudart-llama-{tag}-bin-ubuntu-{what}-x64.tar.gz")
        } else {
            format!("cudart-llama-bin-win-{what}-x64.zip")
        };
        let a = rel.assets.iter().find(|a| a.name == rt).ok_or_else(|| {
            Error::Unsupported(format!("The release {tag} lacks the CUDA runtime files ({rt}), so the CUDA build cannot be installed yet."))
        })?;
        v.push(as_target(a));
    }
    Ok(v)
}

/// The checksum and size Plinth has committed for a known llama.cpp file name (the catalog of the
/// pinned release). First in the order of trust.
pub fn pinned_asset(name: &str) -> Option<catalog::Asset> {
    [Backend::Cpu, Backend::Vulkan, Backend::Cuda12, Backend::Cuda13]
        .iter()
        .flat_map(|b| {
            catalog::assets_for(*b, crate::platform::HostPlatform::Windows)
                .iter()
                .chain(catalog::assets_for(*b, crate::platform::HostPlatform::Linux).iter())
        })
        .find(|a| a.file == name)
        .copied()
}

/// Puts the pinned checksum on the file when there is one. A source that says something else
/// about a pinned file makes it a conflict (refused, not confirmable).
fn apply_pin(a: &mut TargetAsset) {
    let Some(pin) = pinned_asset(&a.name) else { return };
    if a.sha256.as_deref().is_some_and(|s| s != pin.sha256) {
        a.conflict = Some(format!(
            "GitHub's information about {} (SHA-256 {}) is not the checksum Plinth has pinned for this file ({}).",
            a.name,
            a.sha256.as_deref().unwrap_or_default(),
            pin.sha256
        ));
        a.trust = ChecksumTrust::Missing;
        return;
    }
    if a.size != 0 && a.size != pin.size {
        a.conflict = Some(format!("{} is {} bytes in GitHub's information but Plinth has pinned {} bytes for it.", a.name, a.size, pin.size));
        a.trust = ChecksumTrust::Missing;
        return;
    }
    a.sha256 = Some(pin.sha256.to_string());
    a.trust = ChecksumTrust::Pinned;
}

/// A sentence for the user instead of a technical error.
pub fn plain_error(e: &Error) -> String {
    match e {
        Error::Download { reason, .. } => format!("GitHub could not be reached: {reason}"),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod manifest_access;

#[cfg(test)]
mod tests {
    use super::*;
    use github::{GhAsset, GhRelease};

    /// The engine package the updater fetches goes through the same proxy the updater was given for the release
    /// metadata. The address below is one nothing on this machine serves, so the bytes can only arrive through the
    /// loopback proxy - and a downloader that ignored the setting would fail here instead of reaching the file.
    #[test]
    fn an_engine_package_goes_through_the_proxy_the_updater_was_given() {
        use crate::adapter::NoProgress;
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let good = vec![5u8; 12_000];
        let digest = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&good));
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = format!("http://{}", l.local_addr().unwrap());
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen2 = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { return };
                let (body, seen) = (good.clone(), seen2.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let (mut first, mut head) = (String::new(), false);
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if first.is_empty() {
                            head = line.starts_with("HEAD");
                            first = line.trim().to_string();
                        }
                    }
                    seen.lock().unwrap().push(first);
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    if !head {
                        let _ = s.write_all(&body);
                    }
                });
            }
        });

        let t = tempfile::tempdir().unwrap();
        let u = Updater::new(Library::new(t.path()), &[], Some(&proxy)).unwrap();
        // an asset URL has to be https unless it is loopback, and nothing listens on this port: the bytes can only
        // arrive through the proxy
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}/a.bin", dead.local_addr().unwrap());
        drop(dead);
        let f = other::TargetFile { name: "a.bin".into(), url: origin.clone(), size: 12_000, sha256: Some(digest), trust: ChecksumTrust::Pinned };
        let dest = t.path().join("downloads").join("a.bin");
        u.fetch_release_file(&f, &dest, &NoProgress).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), vec![5u8; 12_000]);
        let seen = seen.lock().unwrap();
        assert!(!seen.is_empty() && seen.iter().all(|l| l.contains(&origin)), "every request went through the proxy: {seen:?}");
    }

    #[test]
    fn ninfer_update_check_keeps_manual_mode() {
        let t = tempfile::tempdir().unwrap();
        let u = Updater::new(Library::new(t.path()), &[], None).unwrap();
        let info = u.check(EngineId::Ninfer, true);
        assert_eq!(info.support, UpdateSupport::ManualImportOnly);
        assert!(info.update_available == false);
    }

    fn target(name: &str, size: u64, sha: Option<&str>, trust: ChecksumTrust) -> TargetAsset {
        TargetAsset { name: name.into(), url: String::new(), size, sha256: sha.map(str::to_string), trust, conflict: None }
    }

    #[test]
    fn a_pinned_file_takes_the_pinned_checksum_and_a_disagreement_is_a_conflict() {
        let name = "llama-b12971-bin-win-cpu-x64.zip";
        let pin = pinned_asset(name).unwrap();
        // no source of its own: the pin supplies the checksum
        let mut a = target(name, 0, None, ChecksumTrust::Missing);
        apply_pin(&mut a);
        assert_eq!((a.trust, a.sha256.as_deref(), a.conflict.is_none()), (ChecksumTrust::Pinned, Some(pin.sha256), true));
        // a mirror that agrees with the pin changes nothing
        let mut a = target(name, pin.size, Some(pin.sha256), ChecksumTrust::MirrorOnly);
        apply_pin(&mut a);
        assert_eq!(a.trust, ChecksumTrust::Pinned);
        // a different digest or size is refused
        let mut a = target(name, pin.size, Some(&"cd".repeat(32)), ChecksumTrust::MirrorOnly);
        apply_pin(&mut a);
        assert!(a.conflict.as_deref().unwrap().contains("pinned"));
        let mut a = target(name, pin.size + 1, None, ChecksumTrust::MirrorOnly);
        apply_pin(&mut a);
        assert!(a.conflict.is_some());
        // an unknown file has no pin
        let mut a = target("llama-b1-bin-win-cpu-x64.zip", 5, Some("ab"), ChecksumTrust::MirrorOnly);
        apply_pin(&mut a);
        assert_eq!((a.trust, a.conflict.is_none()), (ChecksumTrust::MirrorOnly, true));
    }
    fn asset(name: &str, size: u64) -> GhAsset {
        GhAsset { name: name.into(), size, digest: Some(format!("sha256:{}", "ab".repeat(32))), browser_download_url: format!("https://github.com/x/y/releases/download/b9/{name}") }
    }

    fn rel(names: &[&str]) -> GhRelease {
        GhRelease {
            tag_name: "b9".into(),
            name: None,
            html_url: "u".into(),
            published_at: None,
            body: None,
            prerelease: true,
            assets: names.iter().map(|n| asset(n, 10)).collect(),
        }
    }

    #[test]
    fn picks_cpu_vulkan_and_cuda_assets() {
        let r = rel(&[
            "llama-b9-bin-win-cpu-arm64.zip",
            "llama-b9-bin-win-cpu-x64.zip",
            "llama-b9-bin-win-vulkan-x64.zip",
            "llama-b9-bin-win-cuda-12.4-x64.zip",
            "cudart-llama-bin-win-cuda-12.4-x64.zip",
            "llama-b9-bin-win-cuda-13.5-x64.zip",
            "cudart-llama-bin-win-cuda-13.5-x64.zip",
            "llama-b9-bin-win-cuda-13.5-arm64.zip",
        ]);
        let names = |b| pick_assets(&r, "b9", b, github::DEFAULT_WEB, true).unwrap().into_iter().map(|a| a.name).collect::<Vec<_>>();
        assert_eq!(names(Backend::Cpu), vec!["llama-b9-bin-win-cpu-x64.zip"]);
        assert_eq!(names(Backend::Vulkan), vec!["llama-b9-bin-win-vulkan-x64.zip"]);
        assert_eq!(names(Backend::Cuda12), vec!["llama-b9-bin-win-cuda-12.4-x64.zip", "cudart-llama-bin-win-cuda-12.4-x64.zip"]);
        assert_eq!(names(Backend::Cuda13), vec!["llama-b9-bin-win-cuda-13.5-x64.zip", "cudart-llama-bin-win-cuda-13.5-x64.zip"]);
        let only_main = rel(&["llama-b9-bin-win-cuda-12.4-x64.zip"]);
        assert!(pick_assets(&only_main, "b9", Backend::Cuda12, github::DEFAULT_WEB, true).unwrap_err().to_string().contains("CUDA runtime"));
        assert!(pick_assets(&rel(&["llama-b9-bin-win-cpu-x64.zip"]), "b9", Backend::Vulkan, github::DEFAULT_WEB, true).is_err());
    }

    #[test]
    fn picks_linux_cpu_vulkan_and_cuda_assets() {
        use crate::platform::HostPlatform;
        let r = rel(&[
            "llama-b9-bin-ubuntu-x64.tar.gz",
            "llama-b9-bin-ubuntu-arm64.tar.gz",
            "llama-b9-bin-ubuntu-vulkan-x64.tar.gz",
            "llama-b9-bin-ubuntu-cuda-12.8-x64.tar.gz",
            "cudart-llama-b9-bin-ubuntu-cuda-12.8-x64.tar.gz",
            "llama-b9-bin-ubuntu-cuda-13.5-x64.tar.gz",
            "cudart-llama-b9-bin-ubuntu-cuda-13.5-x64.tar.gz",
            "llama-b9-bin-win-cpu-x64.zip",
        ]);
        let names = |b| pick_assets_for(&r, "b9", b, github::DEFAULT_WEB, true, HostPlatform::Linux).unwrap().into_iter().map(|a| a.name).collect::<Vec<_>>();
        assert_eq!(names(Backend::Cpu), vec!["llama-b9-bin-ubuntu-x64.tar.gz"], "the bare ubuntu tarball is the CPU build");
        assert_eq!(names(Backend::Vulkan), vec!["llama-b9-bin-ubuntu-vulkan-x64.tar.gz"]);
        assert_eq!(names(Backend::Cuda12), vec!["llama-b9-bin-ubuntu-cuda-12.8-x64.tar.gz", "cudart-llama-b9-bin-ubuntu-cuda-12.8-x64.tar.gz"]);
        assert_eq!(names(Backend::Cuda13), vec!["llama-b9-bin-ubuntu-cuda-13.5-x64.tar.gz", "cudart-llama-b9-bin-ubuntu-cuda-13.5-x64.tar.gz"]);
        assert!(has_linux_builds(&r) && !has_windows_builds(&rel(&["llama-b9-bin-ubuntu-x64.tar.gz"])));
        // the Linux matchers name only the Linux packages
        assert!(asset_matches_backend_for(EngineId::Strata, Backend::Cuda12, "strata-q4-lite-0.1.77-linux-x86_64-cuda-cuda12.tar.gz", HostPlatform::Linux));
        assert!(!asset_matches_backend_for(EngineId::Strata, Backend::Cuda12, "strata-q4-lite-0.1.77-windows-x86_64-cuda-cuda12.tar.gz", HostPlatform::Linux));
        assert!(asset_matches_backend_for(EngineId::Polystrata, Backend::Cuda13, "strata-poly-linux-x64-cuda13-7c16e2d38bef8f3b.tar.gz", HostPlatform::Linux));
        assert!(!asset_matches_backend_for(EngineId::Polystrata, Backend::HipRdna3, "strata-poly-linux-x64-hip-rdna3-12b1aa6eb62bc3af.tar.gz", HostPlatform::Linux));
    }

    #[test]
    fn strata_linux_halo_archive_is_the_strix_halo_package_only() {
        use crate::platform::HostPlatform::{Linux, Windows};
        let halo = "strata-q4-lite-0.1.79-linux-x86_64-hip-halo.tar.gz";
        assert!(asset_matches_backend_for(EngineId::Strata, Backend::HipIgpu, halo, Linux));
        assert!(!asset_matches_backend_for(EngineId::Strata, Backend::HipRdna3, halo, Linux));
        assert!(!asset_matches_backend_for(EngineId::Strata, Backend::HipIgpu, halo, Windows));
        assert!(!asset_matches_backend_for(EngineId::Strata, Backend::HipIgpu, "strata-q4-lite-0.1.79-linux-x86_64-hip-rx7900.tar.gz", Linux));
        assert!(!asset_matches_backend_for(EngineId::Strata, Backend::HipIgpu, "strata-engine-0.1.81-linux-x86_64-hip-halo.tar.gz", Linux));
        assert!(asset_matches_backend_for(EngineId::Strata, Backend::HipRdna4, "strata-q4-lite-0.1.79-linux-x86_64-hip-rx9070.tar.gz", Linux));
    }

    #[test]
    fn strata_linux_accepts_only_the_matching_amd_family_archive() {
        use crate::platform::HostPlatform::{Linux, Windows};
        for (backend, wrong, suffix, legacy) in [
            (Backend::HipRdna2, Backend::HipRdna3, "rx6000", "rdna2"),
            (Backend::HipRdna3, Backend::HipRdna2, "rx7900", "rdna3"),
        ] {
            let linux = format!("strata-q4-lite-0.1.79-linux-x86_64-hip-{suffix}.tar.gz");
            let windows = format!("strata-q4-lite-0.1.79-windows-x86_64-hip-{suffix}.tar.gz");
            let old = format!("strata-q4-lite-0.1.79-linux-x86_64-hip-{legacy}.tar.gz");
            assert!(asset_matches_backend_for(EngineId::Strata, backend, &linux, Linux));
            assert!(asset_matches_backend_for(EngineId::Strata, backend, &old, Linux));
            assert!(!asset_matches_backend_for(EngineId::Strata, wrong, &linux, Linux));
            assert!(!asset_matches_backend_for(EngineId::Strata, backend, &linux, Windows));
            assert!(!asset_matches_backend_for(EngineId::Strata, backend, &windows, Windows));
            assert!(!asset_matches_backend_for(EngineId::Polystrata, backend, &linux, Linux));
        }
    }


    #[test]
    fn nightly_tag_is_read_from_the_notes() {
        let mut r = rel(&["nightly-tag.txt"]);
        r.tag_name = "v1.1.1".into();
        r.body = Some("## Assets\n\n**Nightly build:** [b12977](https://github.com/ggml-org/llama.cpp/releases/tag/b12977)\n".into());
        assert!(!has_windows_builds(&r));
        assert_eq!(nightly_tag_of(&r).as_deref(), Some("b12977"));
        r.body = Some("nothing".into());
        assert_eq!(nightly_tag_of(&r), None);
    }

    fn signed_doc(version: &str, names: &[&str]) -> crate::engine_manifest::Doc {
        let assets = names
            .iter()
            .map(|n| crate::engine_manifest::AssetEntry { name: (*n).to_string(), size: 1234, sha256: "cd".repeat(32) })
            .collect();
        let section = crate::engine_manifest::EngineSection {
            versions: vec![crate::engine_manifest::VersionSection { version: version.into(), release: Some("v9.9.9".into()), assets }],
        };
        crate::engine_manifest::Doc {
            schema: crate::engine_manifest::SCHEMA,
            sequence: 4,
            generated_at: "2026-01-01T00:00:00Z".into(),
            expires_at: Some("2099-01-01T00:00:00Z".into()),
            next_keys: vec![],
            engines: [(EngineId::LlamaCpp.as_str().to_string(), section)].into_iter().collect(),
        }
    }

    /// The name of the platform's CPU build of `tag`, as upstream publishes it (the matcher in `pick_assets` is what
    /// the signed list is read through, so the test uses the real naming).
    fn cpu_asset_name(tag: &str) -> String {
        if crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux {
            format!("llama-{tag}-bin-ubuntu-x64.tar.gz")
        } else {
            format!("llama-{tag}-bin-win-cpu-x64.zip")
        }
    }

    /// Without any release information at all, a build the signed engine list names is a complete target: its files,
    /// sizes and SHA-256 come from the signature-checked document, so nothing asks `api.github.com` for a checksum.
    #[test]
    fn a_build_from_the_signed_list_is_a_whole_target_and_asks_no_api() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let name = cpu_asset_name("b200");
        // No network at all: the API and the web page are a dead local address, so only the signed list is left.
        let dead = "http://127.0.0.1:9";
        let gh = github::GithubClient::new(&lib, &[], None).unwrap().with_bases(dead, dead).with_token(None);
        let u = Updater::new(lib, &[], None).unwrap().with_github(gh).with_signed_manifest(signed_doc("b200", &[&name]));
        let target = u.resolve_llama(None, Backend::Cpu, false).unwrap();
        assert_eq!(target.build_tag, "b200");
        assert_eq!(target.release_tag, "v9.9.9");
        assert_eq!(target.assets.len(), 1);
        let a = &target.assets[0];
        assert_eq!(a.name, name);
        assert_eq!(a.size, 1234);
        assert_eq!(a.sha256.as_deref(), Some("cd".repeat(32).as_str()));
        assert_eq!(a.trust, ChecksumTrust::SignedManifest);
        assert!(a.trust.is_trusted());
        assert_eq!(target.checksum_trust(), ChecksumTrust::SignedManifest);
        assert!(target.assets_path.is_none(), "there is no release to cross-check against");
        // the file is fetched from its official address (and from every mirror, in front of it)
        assert!(a.url.ends_with(&format!("/releases/download/b200/{name}")), "{}", a.url);
        assert!(target.metadata_via.contains("signed engine list"));

        // a version the list does not carry is refused by name, and a card the list has no files for is refused too
        assert!(u.resolve_llama(Some("b201"), Backend::Cpu, false).unwrap_err().to_string().contains("does not carry llama.cpp b201"));
        assert!(u.resolve_llama(None, Backend::Cuda13, false).unwrap_err().to_string().contains("no build for this PC"));
    }

    #[test]
    fn tags_and_urls() {
        assert_eq!(normalize_tag("12971"), "b12971");
        assert_eq!(normalize_tag("v1.1.1"), "v1.1.1");
        assert_eq!(release_of_url(assets::STRATA_ENGINE_CUDA13.url).as_deref(), Some("v0.2.29"));
        if crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux {
            assert!(engine_asset_matches(EngineId::Strata, "strata-q4-lite-0.1.77-linux-x86_64-cuda-cuda13.tar.gz"));
            assert!(!engine_asset_matches(EngineId::Strata, "strata-q4-lite-0.1.77-linux-x86_64-cuda-cuda12.tar.gz"));
            assert!(engine_asset_matches(EngineId::Polystrata, "strata-poly-linux-x64-cuda13-7c16e2d38bef8f3b.tar.gz"));
            assert!(!engine_asset_matches(EngineId::Polystrata, "strata-poly-linux-x64-hip-rdna3-12b1aa6eb62bc3af.tar.gz"));
        } else {
            assert!(engine_asset_matches(EngineId::Strata, "strata-q4-lite-0.1.75-windows-x86_64-cuda-cuda13.tar.gz"));
            assert!(!engine_asset_matches(EngineId::Strata, "strata-q4-lite-0.1.75-windows-x86_64-cuda-cuda12.tar.gz"));
            assert!(engine_asset_matches(EngineId::Polystrata, "strata-poly-windows-x64-2b4f42c548a8bd87.zip"));
            assert!(!engine_asset_matches(EngineId::Polystrata, "strata-poly-windows-x64-hip-rdna3-e46c.zip"));
        }
    }
}
