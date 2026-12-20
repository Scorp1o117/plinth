//! Opt-in launch identity for the workbench. Nothing in the schema-1 store writes
//! these envelopes or consults them at startup. A record is evidence to compare
//! against a freshly resolved plan, never authority to open a path or convert.
//!
//! Callers resolve choices and validate files with their adapter under the usual
//! locks. Supply the *current* content identity at capture and at every recheck,
//! including before publication and on restart. A mismatch means re-plan.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use plinth_core::hash::{is_valid_sha256, sha256_file};
use plinth_runtime::digests::ChangeStamp;
use serde::{Deserialize, Serialize};

use super::{EngineRef, Instance};
use crate::types::{InputIdentity, LaunchOptions, PresetId, Tuning};

pub mod store;

const RECORD_SCHEMA: u32 = 2;

/// Logical path with extension, relative to the model or artifact namespace.
/// Never used to locate a file. External references keep their library id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileStamp {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

impl FileStamp {
    /// Hash an already resolved source, independently of the recorded path.
    pub fn capture(path: &str, source: &Path) -> Result<Self, String> {
        super::validate_relative(path, "input")?;
        let (sha256, size_bytes) = full_hash(source)?;
        Ok(Self {
            path: path.into(),
            size_bytes,
            sha256,
        })
    }
}

// Launch-scoped content evidence. A full SHA-256 is read once under the launch locks;
// the later checks in the same launch compare the exact file version (OS change stamp,
// file identity and byte witness) and fall back to a full read where the platform cannot
// provide a reliable change stamp. Nothing here is serialized, persisted or reused by a
// later launch; every new launch reads the content again.
static FULL_READS: AtomicU64 = AtomicU64::new(0);
static FULL_BYTES: AtomicU64 = AtomicU64::new(0);
static READ_LOG_ON: AtomicBool = AtomicBool::new(false);
static READ_LOG: Mutex<Vec<(PathBuf, u64)>> = Mutex::new(Vec::new());

/// Test/diagnostic only: start recording each full content hash read.
#[doc(hidden)]
pub fn begin_content_read_log() {
    READ_LOG.lock().unwrap_or_else(|p| p.into_inner()).clear();
    FULL_READS.store(0, Ordering::SeqCst);
    FULL_BYTES.store(0, Ordering::SeqCst);
    READ_LOG_ON.store(true, Ordering::SeqCst);
}

/// Test/diagnostic only: take and clear the recorded full content hash reads.
#[doc(hidden)]
pub fn take_content_read_log() -> Vec<(PathBuf, u64)> {
    let mut log = READ_LOG.lock().unwrap_or_else(|p| p.into_inner());
    log.drain(..).collect()
}

/// Test/diagnostic only: totals since the last [`begin_content_read_log`].
#[doc(hidden)]
pub fn content_read_totals() -> (u64, u64) {
    (FULL_READS.load(Ordering::SeqCst), FULL_BYTES.load(Ordering::SeqCst))
}

/// Test/diagnostic only: stop recording (the log is retained until taken).
#[doc(hidden)]
pub fn end_content_read_log() {
    READ_LOG_ON.store(false, Ordering::SeqCst);
}

fn full_hash(source: &Path) -> Result<(String, u64), String> {
    let (sha256, bytes) = sha256_file(source).map_err(|e| e.to_string())?;
    FULL_READS.fetch_add(1, Ordering::SeqCst);
    FULL_BYTES.fetch_add(bytes, Ordering::SeqCst);
    if READ_LOG_ON.load(Ordering::SeqCst) {
        READ_LOG
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((source.to_path_buf(), bytes));
    }
    Ok((sha256, bytes))
}

fn same_source(a: &Path, b: &Path) -> bool {
    a == b
        || a.canonicalize()
            .ok()
            .zip(b.canonicalize().ok())
            .is_some_and(|(left, right)| left == right)
}

#[derive(Debug, Clone)]
struct ProofFile {
    source: PathBuf,
    size: u64,
    sha256: String,
    stat: (u64, i64),
    identity: Option<String>,
    witness: Option<String>,
    change: Option<ChangeStamp>,
}

impl ProofFile {
    fn recheck(&self, source: &Path) -> Result<(), String> {
        let current = plinth_runtime::digests::stat(source)
            .ok_or_else(|| format!("the prepared file {} changed or is missing", source.display()))?;
        let changed = || format!("the prepared file {} differs from the approved content", source.display());
        if current != self.stat || current.0 != self.size {
            return Err(changed());
        }
        let identity = plinth_runtime::filelock::identity_of(source)
            .ok()
            .map(|id| id.token());
        if let Some(expected) = &self.identity {
            if identity.as_deref() != Some(expected.as_str()) {
                return Err(changed());
            }
        }
        let witness = plinth_runtime::digests::witness(source)
            .ok_or_else(|| format!("the prepared file {} cannot be read", source.display()))?;
        if let Some(expected) = &self.witness {
            if witness != *expected {
                return Err(changed());
            }
        }
        // The cheap checks only count as content evidence when the platform supplies all
        // three: stable file identity, a byte witness and an OS change indicator. Otherwise
        // stream and hash the whole file again, exactly as the initial capture did.
        if let (Some(expected_identity), Some(expected_witness), Some(expected_change)) =
            (&self.identity, &self.witness, &self.change)
        {
            if identity.as_deref() != Some(expected_identity.as_str()) || witness != *expected_witness {
                return Err(changed());
            }
            if plinth_runtime::digests::change_stamp(source).as_ref() != Some(expected_change) {
                return Err(changed());
            }
            return Ok(());
        }
        let before = plinth_runtime::digests::stat(source);
        let before_id = plinth_runtime::filelock::identity_of(source).ok().map(|id| id.token());
        let before_change = plinth_runtime::digests::change_stamp(source);
        let (sha256, bytes) = full_hash(source)?;
        let after = plinth_runtime::digests::stat(source);
        let after_id = plinth_runtime::filelock::identity_of(source).ok().map(|id| id.token());
        let after_change = plinth_runtime::digests::change_stamp(source);
        if before != Some(self.stat) || after != Some(self.stat) || before != after
            || before_id != after_id || before_change != after_change
            || bytes != self.size || !sha256.eq_ignore_ascii_case(&self.sha256)
        {
            return Err(changed());
        }
        Ok(())
    }
}

/// One launch's full-content verification evidence. Cloneable only in memory for the
/// launch checks themselves; it is never serialized or written to disk.
#[derive(Debug, Clone, Default)]
pub struct ContentProof {
    files: Vec<ProofFile>,
}

impl ContentProof {
    pub fn new() -> Self {
        Self::default()
    }

    fn find(&self, source: &Path) -> Option<&ProofFile> {
        self.files.iter().find(|f| same_source(&f.source, source))
    }

    fn capture_raw(&mut self, logical: &str, source: &Path) -> Result<FileStamp, String> {
        super::validate_relative(logical, "input")?;
        let before = plinth_runtime::digests::stat(source);
        let before_id = plinth_runtime::filelock::identity_of(source).ok().map(|id| id.token());
        let before_change = plinth_runtime::digests::change_stamp(source);
        let (sha256, bytes) = full_hash(source)?;
        let after = plinth_runtime::digests::stat(source);
        let after_id = plinth_runtime::filelock::identity_of(source).ok().map(|id| id.token());
        let witness = plinth_runtime::digests::witness(source);
        let after_change = plinth_runtime::digests::change_stamp(source);
        let Some((size, _)) = after else {
            return Err(format!("{} cannot be read", source.display()));
        };
        if before.is_none() || before != after || before_id != after_id || before_change != after_change
            || bytes != size || witness.is_none()
        {
            return Err(format!(
                "{} changed or could not be read while it was being hashed",
                source.display()
            ));
        }
        let stamp = FileStamp {
            path: logical.into(),
            size_bytes: size,
            sha256: sha256.clone(),
        };
        self.files.push(ProofFile {
            source: source.to_path_buf(),
            size,
            sha256,
            stat: after.expect("checked above"),
            identity: after_id,
            witness,
            change: after_change,
        });
        Ok(stamp)
    }

    /// Capture a stamp with one full content read, remembering its exact version for the
    /// remaining checks of this launch.
    pub fn capture(&mut self, logical: &str, source: &Path) -> Result<FileStamp, String> {
        self.capture_raw(logical, source)
    }

    /// Reuse an earlier proof entry from the same launch after rechecking that exact file
    /// version; any mismatch refuses instead of hashing new bytes. Only a file with no
    /// prior entry (for example a newly discovered tokenizer file) is captured normally.
    pub fn reuse_capture(
        &mut self,
        prior: Option<&ContentProof>,
        logical: &str,
        source: &Path,
    ) -> Result<FileStamp, String> {
        super::validate_relative(logical, "input")?;
        if let Some(prior) = prior {
            if let Some(file) = prior.find(source) {
                file.recheck(source)?;
                self.files.push(file.clone());
                return Ok(FileStamp {
                    path: logical.into(),
                    size_bytes: file.size,
                    sha256: file.sha256.clone(),
                });
            }
        }
        self.capture_raw(logical, source)
    }

    /// Verify every approved shard against its full SHA-256 once, retaining the checked
    /// file versions for the later start and adoption checks of this same launch.
    pub fn verify_approved(
        &mut self,
        prior: Option<&ContentProof>,
        paths: &[PathBuf],
        approved: &[crate::types::ApprovedShard],
        logicals: &[String],
    ) -> Result<(), String> {
        if paths.is_empty() || paths.len() != approved.len() || paths.len() != logicals.len() {
            return Err("the approved shard set does not name the shards the engine opens".into());
        }
        for (index, (path, want)) in paths.iter().zip(approved).enumerate() {
            if want.sha256.len() != 64 || !want.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err("the approved shard record has no valid SHA-256 digest".into());
            }
            let same_path = path == &want.path
                || path
                    .canonicalize()
                    .ok()
                    .zip(want.path.canonicalize().ok())
                    .is_some_and(|(left, right)| left == right);
            if !same_path {
                return Err(format!(
                    "the engine now opens a different shard path than the approved one ({} instead of {})",
                    path.display(),
                    want.path.display()
                ));
            }
            let stat = plinth_runtime::digests::stat(path)
                .ok_or_else(|| format!("the approved shard {} is missing", path.display()))?;
            if stat.0 != want.size {
                return Err(format!("the approved shard {} has a different size", path.display()));
            }
            if let Some(prior) = prior {
                let file = prior.find(path).ok_or_else(|| {
                    format!("the approved shard {} has no content proof in this launch", path.display())
                })?;
                if file.size != want.size || !file.sha256.eq_ignore_ascii_case(&want.sha256) {
                    return Err(format!(
                        "the approved shard {} changed or no longer matches its approved SHA-256",
                        path.display()
                    ));
                }
                file.recheck(path)?;
                self.files.push(file.clone());
            } else {
                let stamp = self.capture_raw(&logicals[index], path)?;
                if stamp.size_bytes != want.size || !stamp.sha256.eq_ignore_ascii_case(&want.sha256) {
                    return Err(format!(
                        "the approved shard {} changed or no longer matches its approved SHA-256",
                        path.display()
                    ));
                }
            }
        }
        Ok(())
    }

    /// Recheck a prepared stamp against this launch's captured content proof; a file without
    /// an entry falls back to a full content read, never to size or time alone.
    pub fn recheck_stamp(&self, source: &Path, stamp: &FileStamp) -> Result<(), String> {
        if let Some(file) = self.find(source) {
            if file.size != stamp.size_bytes || !file.sha256.eq_ignore_ascii_case(&stamp.sha256) {
                return Err("the prepared file differs from the approved content".into());
            }
            return file.recheck(source);
        }
        let current = FileStamp::capture(&stamp.path, source)?;
        if current != *stamp {
            return Err("the prepared file differs from the approved content".into());
        }
        Ok(())
    }
}

/// Auto(None) records a completed lookup. A later hit invalidates that decision.
/// File keeps the explicit choice even when Auto would find identical bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Vision {
    Auto(Option<FileStamp>),
    Off,
    File(FileStamp),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ple {
    Auto(Option<FileStamp>),
    File(FileStamp),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Artifacts {
    Direct,
    Derived {
        fingerprint: String,
        files: BTreeMap<String, FileStamp>,
    },
}

/// Effective profile after explicit overrides. The sparse requested values
/// remain on Instance.launch. Build and file choices are recorded separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectiveLaunch {
    pub profile: Option<String>,
    pub preset: PresetId,
    pub alias: Option<String>,
    pub context: Option<u32>,
    pub gpu_layers: Option<u32>,
    pub n_cpu_moe: Option<u32>,
    #[serde(default)]
    pub cpu_moe_all: bool,
    #[serde(default)]
    pub embedding: bool,
    #[serde(default)]
    pub force_cpu: bool,
    #[serde(default)]
    pub mtp: bool,
    #[serde(default)]
    pub extra_args: Vec<String>,
    #[serde(deserialize_with = "strict_tuning")]
    pub tuning: Tuning,
}

// Tuning is permissive in model metadata. A new parameter must never disappear
// while decoding an identity, or two different profiles could compare equal.
fn strict_tuning<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Tuning, D::Error> {
    use serde::de::Error;
    let value = serde_json::Value::deserialize(d)?;
    let tuning: Tuning = serde_json::from_value(value.clone()).map_err(D::Error::custom)?;
    if serde_json::to_value(&tuning).map_err(D::Error::custom)? != value {
        return Err(D::Error::custom(
            "unknown or non-canonical effective tuning",
        ));
    }
    Ok(tuning)
}

impl EffectiveLaunch {
    pub fn from_options(profile: Option<String>, preset: PresetId, opts: &LaunchOptions) -> Self {
        Self {
            profile,
            preset,
            alias: opts.alias.clone(),
            context: opts.context,
            gpu_layers: opts.gpu_layers,
            n_cpu_moe: opts.n_cpu_moe,
            cpu_moe_all: opts.cpu_moe_all,
            embedding: opts.embedding,
            force_cpu: opts.force_cpu,
            mtp: opts.mtp,
            extra_args: opts.extra_args.clone(),
            tuning: opts.tuning.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchIdentity {
    /// The actual selected build, including for a follow-active instance.
    pub build: EngineRef,
    pub effective: EffectiveLaunch,
    /// False means inherited. An explicit Auto must survive a later change
    /// to model metadata, even if auto pairing currently gives the same file.
    #[serde(default)]
    pub vision_override: bool,
    pub vision: Vision,
    #[serde(default)]
    pub ple_override: bool,
    pub ple: Ple,
    /// The selected library row is first. Order and roles are significant.
    pub shards: Vec<FileStamp>,
    pub companions: Vec<FileStamp>,
    pub tokenizer: Vec<FileStamp>,
    pub draft: Vec<FileStamp>,
    pub artifacts: Artifacts,
}

impl LaunchIdentity {
    fn validate(&self, instance: &Instance) -> Result<(), String> {
        let selected = &instance.engine;
        if !self.build.has_build_selected()
            || self.build.follow_active
            || self.build.id != selected.id
        {
            return Err("expected a resolved build of the selected engine".into());
        }
        let mut actual = instance.clone();
        actual.engine = self.build.clone();
        actual.launch.profile = self.effective.profile.clone();
        actual.launch.context = self.effective.context;
        actual.launch.gpu_layers = self.effective.gpu_layers;
        actual.launch.n_cpu_moe = self.effective.n_cpu_moe;
        actual.validate()?;
        if self
            .build
            .build_dir
            .as_deref()
            .and_then(|p| p.split('/').nth(1))
            != Some(self.build.id.as_str())
        {
            return Err("build folder belongs to another engine".into());
        }
        if !selected.follow_active
            && (selected.configured_build() != self.build.configured_build()
                || selected.build_dir != self.build.build_dir
                || selected.commit.is_some() && selected.commit != self.build.commit)
        {
            return Err("the resolved build differs from the pin".into());
        }
        if instance.launch.profile.is_some() && instance.launch.profile != self.effective.profile {
            return Err("the selected profile was replaced".into());
        }
        // Use the same fixed-field precedence as the instance launcher.
        // Compare the requested devices here, before any engine fallback.
        let requested = crate::manage::instance_options(instance).map_err(|e| e.message)?;
        let effective = &self.effective;
        let mut merged = effective.tuning.clone();
        merged.merge_from(&requested.tuning);
        if effective.tuning.devices.is_none()
            && merged.devices == Some(crate::hardware::Devices::Auto)
        {
            merged.devices = None;
        }
        if merged != effective.tuning
            || instance.launch.preset != effective.preset
            || requested.context.is_some() && requested.context != effective.context
            || requested.gpu_layers.is_some() && requested.gpu_layers != effective.gpu_layers
            || requested.n_cpu_moe.is_some() && requested.n_cpu_moe != effective.n_cpu_moe
            || requested.embedding != effective.embedding
            || requested.extra_args != effective.extra_args
            || (instance.model_alias.is_some() || effective.alias.is_some())
                && requested.alias != effective.alias
        {
            return Err("effective options replaced explicit instance parameters".into());
        }
        self.effective
            .tuning
            .validate()
            .map_err(|e| e.to_string())?;
        crate::types::validate_extra_args(&self.effective.extra_args).map_err(|e| e.to_string())?;

        let model = &instance.model;
        let first = self.shards.first().ok_or("missing model shards")?;
        let total = self
            .shards
            .iter()
            .try_fold(0u64, |n, f| n.checked_add(f.size_bytes));
        if self.shards.len() != model.shards as usize
            || total != Some(model.size_bytes)
            || first.path != model.library_id
            || first.path.rsplit('/').next() != Some(&model.name)
            || model
                .sha256
                .as_ref()
                .is_some_and(|sha| sha != &first.sha256)
        {
            return Err("shards disagree with the selected model".into());
        }

        // A PLE table may be a shard. Repeated references must agree, and
        // the same shard cannot fill two positions in the split.
        let mut seen = BTreeMap::new();
        let mut check = |file: &FileStamp, unique: bool| -> Result<(), String> {
            super::validate_relative(&file.path, "input")?;
            if !is_valid_sha256(&file.sha256) {
                return Err("invalid file digest".into());
            }
            if let Some(previous) = seen.insert(file.path.clone(), file.clone()) {
                if unique || previous != *file {
                    return Err("duplicate or inconsistent file identity".into());
                }
            }
            Ok(())
        };
        for file in &self.shards {
            check(file, true)?;
        }
        let vision = match &self.vision {
            Vision::Auto(file) => file.as_ref(),
            Vision::Off => None,
            Vision::File(file) => Some(file),
        };
        let ple = match &self.ple {
            Ple::Auto(file) => file.as_ref(),
            Ple::File(file) => Some(file),
        };
        for file in self
            .companions
            .iter()
            .chain(&self.tokenizer)
            .chain(&self.draft)
            .chain(vision)
            .chain(ple)
        {
            check(file, false)?;
        }
        if let Artifacts::Derived { fingerprint, files } = &self.artifacts {
            if !is_valid_sha256(fingerprint) || files.is_empty() {
                return Err("missing conversion fingerprint or output files".into());
            }
            for (role, file) in files {
                if role.trim().is_empty() || super::has_control(role) {
                    return Err("invalid artifact role".into());
                }
                super::validate_relative(&file.path, "artifact")?;
                if !is_valid_sha256(&file.sha256) {
                    return Err("invalid artifact digest".into());
                }
            }
        }
        Ok(())
    }
}

/// Only content approvals are representable. The engine's input id is opaque
/// here. It can include e.g. the PLE file token as well as content digests.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u32,
    instance: Instance,
    approved_inputs: String,
    identity: LaunchIdentity,
}

impl Record {
    fn checked(self) -> Result<Definition, String> {
        self.instance.validate()?;
        if !is_valid_sha256(&self.approved_inputs) {
            return Err("invalid approved input digest".into());
        }
        self.identity.validate(&self.instance)?;
        Ok(Definition(Wire::Recorded(Box::new(self))))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
enum Wire {
    Legacy(Box<Instance>),
    Recorded(Box<Record>),
}

/// A validated schema-1 instance or a separate versioned workbench envelope.
/// Decoding never upgrades, hashes, migrates or writes anything.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Definition(Wire);

impl Definition {
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        #[derive(Deserialize)]
        struct Version {
            #[serde(default = "super::schema_one")]
            schema: u32,
        }
        let version: Version = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        match version.schema {
            super::SCHEMA => {
                let instance: Instance =
                    serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
                instance.validate()?;
                Ok(Self(Wire::Legacy(Box::new(instance))))
            }
            RECORD_SCHEMA => {
                let record: Record = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
                record.checked()
            }
            other => Err(format!("unsupported definition schema {other}")),
        }
    }

    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec_pretty(self)
    }

    /// Only after explicit approval. Never synthesize approval from a preview.
    pub fn record(
        instance: Instance,
        identity: LaunchIdentity,
        approved: &InputIdentity,
        now: &InputIdentity,
    ) -> Result<Self, String> {
        if !approved.same_inputs(now) {
            return Err("inputs changed or are not hashed".into());
        }
        Record {
            schema: RECORD_SCHEMA,
            instance,
            identity,
            approved_inputs: approved.id.clone(),
        }
        .checked()
    }

    pub fn instance(&self) -> &Instance {
        match &self.0 {
            Wire::Legacy(instance) => instance,
            Wire::Recorded(record) => &record.instance,
        }
    }

    pub fn identity(&self) -> Option<&LaunchIdentity> {
        match &self.0 {
            Wire::Legacy(_) => None,
            Wire::Recorded(record) => Some(&record.identity),
        }
    }

    /// Match a fresh resolution for this alias. Ignore diagnostics, timestamps
    /// and lifecycle policy. The caller still checks permissions and trust.
    pub fn recheck(
        &self,
        current: &Instance,
        fresh: &LaunchIdentity,
        now: &InputIdentity,
    ) -> Result<(), String> {
        let Wire::Recorded(record) = &self.0 else {
            return Err("legacy instance has no launch approval".into());
        };
        current.validate()?;
        let saved = &record.instance;
        if saved.alias != current.alias
            || saved.model_alias != current.model_alias
            || saved.engine != current.engine
            || saved.model != current.model
            || saved.launch != current.launch
        {
            return Err("instance selection changed".into());
        }
        if !now.approvable() || now.id != record.approved_inputs {
            return Err("approved inputs changed or are not hashed".into());
        }
        if &record.identity != fresh {
            return Err("resolved build, profile, files or artifacts changed".into());
        }
        Ok(())
    }
}
