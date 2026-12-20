//! Instance definitions: one JSON file per instance, `<library>/instances/<alias>.json`
//! (`docs/instances-v1.md` section 1). This module is the store only: it reads, validates,
//! writes, lists and removes definition files. A file it cannot read is kept untouched and
//! reported; nothing here rewrites it. It
//! starts no engine, routes no request and knows nothing about the gateway; the launch and
//! gateway slices build on the [`Instance`] record it hands them.
//!
//! ## The file (schema 1)
//!
//! ```json
//! {
//!   "schema": 1,
//!   "alias": "default",
//!   "model_alias": "Qwen3-0.6B-Q8_0",
//!   "created_at": "2026-12-11T06:12:03.412Z",
//!   "updated_at": "2026-12-11T06:12:03.412Z",
//!   "engine": { "id": "llama_cpp", "version": "b12971", "backend": "cuda12",
//!               "commit": null, "build_dir": "engines/llama_cpp/b12971-cuda12" },
//!   "model": { "sha256": "9f2c…", "library_id": "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf",
//!              "name": "Qwen3-0.6B-Q8_0.gguf", "size_bytes": 639446688, "shards": 1 },
//!   "launch": { "preset": "balanced", "profile": null, "context": 8192, "devices": "auto",
//!               "gpu_layers": null, "n_cpu_moe": null, "cache_type": "q8_0", "flash_attn": null,
//!               "batch_size": null, "threads": null, "embedding": false, "extra_args": [] },
//!   "port": 51423,
//!   "auto_load": "deny",
//!   "keep_warm": { "mode": "manual", "idle_unload_minutes": 0 },
//!   "restart": { "mode": "no", "max_attempts": 3, "backoff_secs": [5, 20, 60] },
//!   "queue": { "waiters": 4, "wait_secs": 30 },
//!   "last_run": null,
//!   "last_exit": null
//! }
//! ```
//!
//! * `model.sha256` is the model's identity (a content hash, never a path, section 1.3);
//!   `model.library_id` only locates a candidate file. `null` means "not hashed yet" (a
//!   `--no-hash` migration): the first start hashes the file it resolves and writes the hash
//!   back, and from then on the hash is enforced.
//! * `engine.build_dir` is library-relative, so a moved library keeps working.
//! * `engine.version`, `engine.backend` and `engine.build_dir` are either all present (an
//!   installed build is pinned) or all `null` (none selected yet: the recorded intent of a
//!   migration that found no build, which the runner blocks structurally, section 9). A
//!   half-null triple is invalid.
//! * `engine.follow_active` (optional, default `false`) makes the instance use the engine's
//!   **active** build (`engines/<engine>/active.json`) instead of a pinned one. It is written
//!   only with the all-null triple; a record that pins a build never carries it. Following the
//!   active build is a choice about future updates: the file is not rewritten when the active
//!   build changes.
//! * `port` is where the instance ran last time: diagnostics only, never reserved.
//! * `keep_warm.mode` is `manual` (default), `keep_warm` or `auto_unload` (section 6.2).
//! * `last_run` / `last_exit` are diagnostics and the last exit's own line, kept verbatim.
//!
//! **Unknown fields are rejected** (`instance_invalid`), at every level of the record: a
//! definition written by a newer Plinth must be reported, not silently reinterpreted, and a
//! typo'd field must not be dropped on the next write. The one tolerated absence is `schema`
//! itself, read as 1 (the only version that exists); a *newer* `schema` is `instance_unreadable`
//! and the file is left exactly as it is, never rewritten.
//!
//! ## Writes, locks, and the file that cannot be read
//!
//! Every write is atomic: the record is serialised to `<alias>.json.tmp` in the same directory,
//! fsynced, and moved over the target with
//! [`plinth_runtime::filelock::replace_file`], so a reader sees either the old file or the new
//! one, and a failed write leaves the old file intact. One writer at a time per library: the
//! whole read-modify-write holds the exclusive lock of `<library>/instances/.lock` (the same
//! platform lock `plinth_runtime::filelock` uses, `File::try_lock`, held on an open handle and
//! never deleted), so two Plinth processes cannot interleave. The lock is held for one write,
//! never across a launch, and it is not the gateway exclusion of section 8.
//!
//! A file that cannot be read or validated is **kept untouched** (section 1.5): it is listed
//! by [`InstanceStore::list`] as unusable with the parse error, `get` answers
//! `instance_unreadable` for it, and every other alias still loads. Plinth never deletes or
//! rewrites a file it could not parse; the only recovery is the person fixing or removing it.
//! That holds for a newer `schema` and for an `alias` that does not match its file name too.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use plinth_core::msg::Code;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::{utc_iso, Library};
use crate::manage::ManageError;
use crate::types::{Backend, EngineId, PresetId};

pub mod adopt;
pub mod gateway_lock;
pub mod identity;
pub mod launch;
pub mod migrate;
pub mod model;
pub mod registry;

pub use gateway_lock::{GatewayHolder, GatewayLock};
pub use launch::{attach, gateway_auto_load, AttachedInstances, InstanceLaunch, InstanceLauncher, LaunchFut};
pub use migrate::{migrate_default, MigrationOutcome};
pub use model::{resolve as resolve_model_identity, IdentitySource, ModelIdentity};
pub use registry::{
    InstanceQueue, InstanceRegistry, InstanceStart, MapEntry, QueuePermit, QueueRefusal,
    QueueSnapshot, RegistryInstance, RouteKind, RouteOutcome, RoutingMap,
};

/// This module's results: a typed, actionable refusal ([`ManageError`]) or the value.
pub type StoreResult<T> = std::result::Result<T, ManageError>;

/// The instance file format version this build reads and writes (`"schema": 1`).
pub const SCHEMA: u32 = 1;

pub const INSTANCES_DIR: &str = "instances";
/// The write lock of section 1.4: held for one read-modify-write, never for the gateway's lifetime.
pub const LOCK_FILE: &str = ".lock";
/// The library's gateway lock of section 8: held by the one process that is this library's gateway.
pub const GATEWAY_LOCK_FILE: &str = ".gateway.lock";
pub const MIGRATION_BACKUP_PREFIX: &str = "backup-";

/// The longest alias this store accepts: the pattern is
/// `^[a-z0-9][a-z0-9_-]{0,31}$` (section 1.1), 32 characters in all.
pub const MAX_ALIAS_CHARS: usize = 32;

/// Upper bound for the wait for the per-library write lock before a write is refused.
pub const WRITE_LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// Names an instance may not take. `default` is a real instance, never reserved; the rest are
/// names that would confuse routing, the file system or the API. Compared case-insensitively
/// (Windows file names are case-insensitive, so `DEFAULT` and `default` are one file).
const RESERVED: &[&str] = &[
    "all",
    "instances",
    "v1",
    "plinth",
    "models",
    "health",
    "favicon.ico",
    "min",
    "max",
];

fn mem_err(status: u16, code: Code, msg: impl Into<String>) -> ManageError {
    ManageError::new(status, code, msg)
}

fn io_err(path: &Path, e: std::io::Error) -> ManageError {
    mem_err(
        500,
        Code::SettingsNotSaved,
        format!("cannot use {}: {e}", path.display()),
    )
}

// ---------------------------------------------------------------------------
// The record
// ---------------------------------------------------------------------------

/// Which engine build an instance runs. `build_dir` is library-relative
/// (`engines/<engine>/<version>-<backend>`), never absolute.
///
/// `version`, `backend` and `build_dir` are either all present (an installed build is
/// pinned) or all `null` (none selected yet, or `follow_active` is set): that all-null triple
/// is the recorded intent of a migration that found no build, and the runner blocks its start
/// structurally (section 9) — there is no fallback build to invent. A half-null triple is
/// invalid ([`Instance::validate`]); see [`EngineRef::no_build_selected`],
/// [`EngineRef::follow_active`] and [`EngineRef::has_build_selected`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineRef {
    pub id: EngineId,
    pub version: Option<String>,
    pub backend: Option<Backend>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// Library-relative path of the build folder, `/` separators; `null` together with
    /// `version` and `backend` when no build is pinned.
    pub build_dir: Option<String>,
    /// Use the engine's active build (`engines/<engine>/active.json`) instead of pinning one,
    /// resolved at every start. Written only with the all-null triple; a pinned record keeps
    /// `false` so an update never changes what it runs without the person choosing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_active: bool,
}

impl EngineRef {
    pub fn new(
        id: EngineId,
        version: impl Into<String>,
        backend: Backend,
        commit: Option<String>,
    ) -> Self {
        let version: String = version.into();
        let build_dir = format!("engines/{}/{}-{}", id.as_str(), version, backend.as_str());
        Self {
            id,
            version: Some(version),
            backend: Some(backend),
            commit,
            build_dir: Some(build_dir),
            follow_active: false,
        }
    }

    /// No installed build selected yet (the migration found none): `version`, `backend` and
    /// `build_dir` are `null`. `id` still names the engine the record intends, so a build
    /// installed later can be selected by editing the file. The runner treats this as the
    /// structural "no installed build" block (section 9) and never invents a fallback.
    pub fn no_build_selected(id: EngineId) -> Self {
        Self {
            id,
            version: None,
            backend: None,
            commit: None,
            build_dir: None,
            follow_active: false,
        }
    }

    /// Follow the engine's active build (`engines/<engine>/active.json`) instead of pinning
    /// one: the all-null triple plus `follow_active: true`. A build may not be installed when
    /// this is written; [`Instance::resolve_engine`] says so at the next start.
    pub fn follow_active(id: EngineId) -> Self {
        Self {
            id,
            version: None,
            backend: None,
            commit: None,
            build_dir: None,
            follow_active: true,
        }
    }

    /// The build this record pins, when it pins one (`follow_active` and the all-null record
    /// answer `None`).
    pub fn configured_build(&self) -> Option<crate::types::BuildRef> {
        match (&self.version, self.backend) {
            (Some(version), Some(backend)) if !self.follow_active => Some(crate::types::BuildRef {
                engine: self.id,
                version: version.clone(),
                backend,
            }),
            _ => None,
        }
    }

    /// Whether an installed build is selected: `version`, `backend` and `build_dir` are all
    /// present. The all-null case is [`EngineRef::no_build_selected`]; a half-null triple
    /// fails validation and never reaches here as a usable record.
    pub fn has_build_selected(&self) -> bool {
        self.version.is_some() && self.backend.is_some() && self.build_dir.is_some()
    }

    /// The note a listing carries for a record with no build selected yet, so
    /// `instance list --json` reports the record as the valid intent it is — with this note,
    /// not as a parse error.
    pub fn no_build_note(&self) -> Option<&'static str> {
        if self.has_build_selected() || self.follow_active {
            None
        } else {
            Some("no build is installed for this instance yet")
        }
    }

    /// The [`EngineRef`] of an installed build, as [`crate::engine_build::installed_builds`] reports it.
    pub fn from_build(build: &crate::types::InstalledBuild, lib: &Library) -> Self {
        let build_dir = build
            .root
            .strip_prefix(lib.root())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| {
                format!(
                    "engines/{}/{}",
                    build.build.engine.as_str(),
                    build.build.dir_name()
                )
            });
        Self {
            id: build.build.engine,
            version: Some(build.build.version.clone()),
            backend: Some(build.build.backend),
            commit: build.commit.clone(),
            build_dir: Some(build_dir),
            follow_active: false,
        }
    }
}

/// The model an instance runs. `sha256` is the identity; `library_id` only locates a candidate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    /// 64 lowercase hex characters, or `null` when no hash was taken yet (a `--no-hash`
    /// migration; the first start fills it in and enforces it from then on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    /// A `LibraryModel::id` below `<library>/models` (`owner/repo/rev/file.gguf`).
    pub library_id: String,
    /// The file name (`Qwen3-0.6B-Q8_0.gguf`), for display and logs.
    pub name: String,
    pub size_bytes: u64,
    pub shards: u32,
}

/// One exact file of a structured drafter an instance was approved with: its path (the resolved file, so all parts
/// of a split llama.cpp drafter are listed), its size and its content SHA-256. A changed or substituted file does not
/// match the instance's approved definition and is refused before launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftFileRef {
    pub path: String,
    pub size_bytes: u64,
    pub sha256: String,
}

/// The launch parameters of an instance, one-for-one with the saved profile fields
/// (`modelmeta::LaunchProfile`, `types::LaunchOptions`/`types::Tuning`). Every field is
/// optional except `preset`, `embedding` and `extra_args`, which are always written out so the
/// file says what it means; `devices` is the plain word form (`auto`, `cpu`, `0,1`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchParams {
    pub preset: PresetId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    #[serde(default = "default_devices_word", deserialize_with = "de_devices")]
    pub devices: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_layers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_cpu_moe: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_type: Option<crate::types::CacheType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flash_attn: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_size: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
    #[serde(default)]
    pub embedding: bool,
    /// Legacy request kept separately from an explicitly selected tuning.drafting mode.
    #[serde(default, skip_serializing_if = "is_false")]
    pub mtp: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    /// The structured drafter reference (a library id below `<library>/models`, for example a Strata DFlash2
    /// `.pack`), kept apart from the tuning/extra-argument text so an approval or reused instance binds the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_model: Option<String>,
    /// The exact files and content SHA-256 values of the structured drafter (all parts when it is split). Change any
    /// file or part and the old approval/definition no longer matches.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub draft_files: Vec<DraftFileRef>,
    /// True only when migration kept an explicit `draft_model` reference but could not read and hash the file(s)
    /// at migration time (missing, unreadable, empty or otherwise unavailable). Such a record carries
    /// `draft_model` with no `draft_files`: the start review reports the missing file or refuses the unbound
    /// reference, and nothing is started until the caller explicitly binds the file(s) again.
    #[serde(default, skip_serializing_if = "is_false")]
    pub draft_unbound: bool,
    /// The tuning fields a saved profile carries that the fixed list above does not name
    /// (`parallel`, `ram_keep_gib`, `vram_reserve_mib`, `pool_workers`, `prefill`,
    /// `conversation_cache_mib`, `projector_on_cpu`, `drafting`). Kept verbatim (object or
    /// `null`) so a profile written by the profile editor round-trips; validated as a `Tuning`
    /// whenever it is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tuning: Option<Value>,
}

fn default_devices_word() -> String {
    "auto".to_string()
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// `launch.devices` on disk is the plain word form (`"auto"`, `"cpu"`, `"0,1"`, section 1.2),
/// but the array form the rest of the repo writes (`[0, 1]`) is accepted when reading and
/// normalised to the word form, so a hand-written file in either spelling loads.
fn de_devices<'de, D>(de: D) -> std::result::Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Value::deserialize(de)?;
    match &v {
        Value::String(s) => Ok(s.clone()),
        Value::Array(items) => {
            let mut nums = Vec::new();
            for it in items {
                match it.as_u64() {
                    Some(n) => nums.push(n.to_string()),
                    None => {
                        return Err(serde::de::Error::custom(format!(
                            "launch.devices: a card number must be a number, not {it}"
                        )))
                    }
                }
            }
            Ok(nums.join(","))
        }
        other => Err(serde::de::Error::custom(format!(
            "launch.devices must be \"auto\", \"cpu\", \"0,1\" or [0, 1], not {other}"
        ))),
    }
}

impl Default for LaunchParams {
    fn default() -> Self {
        Self {
            preset: PresetId::Balanced,
            profile: None,
            context: None,
            devices: default_devices_word(),
            gpu_layers: None,
            n_cpu_moe: None,
            cache_type: None,
            flash_attn: None,
            batch_size: None,
            threads: None,
            embedding: false,
            mtp: false,
            extra_args: Vec::new(),
            draft_model: None,
            draft_files: Vec::new(),
            draft_unbound: false,
            tuning: None,
        }
    }
}

/// Whether an instance may be started by a request that names it. The same two values as
/// `modelmeta::AutoLoadPolicy` (section 1.2); kept as its own type so the file's vocabulary
/// does not change under a rename there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoLoad {
    #[default]
    Deny,
    Allow,
}

impl From<crate::modelmeta::AutoLoadPolicy> for AutoLoad {
    fn from(p: crate::modelmeta::AutoLoadPolicy) -> Self {
        match p {
            crate::modelmeta::AutoLoadPolicy::Allow => AutoLoad::Allow,
            crate::modelmeta::AutoLoadPolicy::Deny => AutoLoad::Deny,
        }
    }
}

impl From<AutoLoad> for crate::modelmeta::AutoLoadPolicy {
    fn from(p: AutoLoad) -> Self {
        match p {
            AutoLoad::Allow => crate::modelmeta::AutoLoadPolicy::Allow,
            AutoLoad::Deny => crate::modelmeta::AutoLoadPolicy::Deny,
        }
    }
}

/// How an instance behaves while it is not being asked for anything (section 1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum KeepWarm {
    /// Whatever a person or a request did stays until somebody stops it. Default.
    Manual { idle_unload_minutes: u32 },
    /// Started at gateway start and restarted after a crash.
    KeepWarm { idle_unload_minutes: u32 },
    /// Additionally may be stopped when idle for `idle_unload_minutes`.
    AutoUnload { idle_unload_minutes: u32 },
}

impl Default for KeepWarm {
    fn default() -> Self {
        KeepWarm::Manual {
            idle_unload_minutes: 0,
        }
    }
}

impl KeepWarm {
    pub fn new(mode: KeepWarmMode, idle_unload_minutes: u32) -> Self {
        match mode {
            KeepWarmMode::Manual => KeepWarm::Manual {
                idle_unload_minutes,
            },
            KeepWarmMode::KeepWarm => KeepWarm::KeepWarm {
                idle_unload_minutes,
            },
            KeepWarmMode::AutoUnload => KeepWarm::AutoUnload {
                idle_unload_minutes,
            },
        }
    }
    pub fn mode(&self) -> KeepWarmMode {
        match self {
            KeepWarm::Manual { .. } => KeepWarmMode::Manual,
            KeepWarm::KeepWarm { .. } => KeepWarmMode::KeepWarm,
            KeepWarm::AutoUnload { .. } => KeepWarmMode::AutoUnload,
        }
    }
    pub fn idle_unload_minutes(&self) -> u32 {
        match self {
            KeepWarm::Manual {
                idle_unload_minutes,
            }
            | KeepWarm::KeepWarm {
                idle_unload_minutes,
            }
            | KeepWarm::AutoUnload {
                idle_unload_minutes,
            } => *idle_unload_minutes,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeepWarmMode {
    Manual,
    KeepWarm,
    AutoUnload,
}

/// Crash policy (section 2.4). `mode: "no"` is the default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestartPolicy {
    pub mode: RestartMode,
    /// Starts after a crash when `mode` is `on_failure`. Default 3.
    #[serde(default = "default_max_attempts")]
    pub max_attempts: u32,
    /// Backoff before each attempt; the last value repeats. Default `[5, 20, 60]`.
    #[serde(default = "default_backoff_secs")]
    pub backoff_secs: Vec<u64>,
}

fn default_max_attempts() -> u32 {
    3
}
fn default_backoff_secs() -> Vec<u64> {
    vec![5, 20, 60]
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            mode: RestartMode::No,
            max_attempts: default_max_attempts(),
            backoff_secs: default_backoff_secs(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestartMode {
    #[default]
    No,
    OnFailure,
}

/// Gateway-side queue for the instance (section 5.1): `waiters` (`0..=4`, default 4) and
/// `wait_secs` (`1..=600`, default 30).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueueParams {
    #[serde(default = "default_waiters")]
    pub waiters: u32,
    #[serde(default = "default_wait_secs")]
    pub wait_secs: u64,
}

fn default_waiters() -> u32 {
    4
}
fn default_wait_secs() -> u64 {
    30
}

impl Default for QueueParams {
    fn default() -> Self {
        Self {
            waiters: default_waiters(),
            wait_secs: default_wait_secs(),
        }
    }
}

/// The last start (section 2.5): diagnostics, never a claim about the present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LastRun {
    /// Library-relative run folder (`runs/<stamp>-<engine>-<alias>`).
    pub run_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    /// The state last written (`running`, `starting`, `stopping`, `failed`, …).
    pub state: String,
}

/// How the last run ended. `line` is the engine's own last error line, verbatim (section 11
/// question 11): never re-worded, capped at 4 KiB.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LastExit {
    pub at: String,
    /// `stopped` | `crashed` | `failed` | `orphaned`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

/// One instance definition (section 1.2). A definition plus diagnostics, never a claim about
/// the present: whether an instance runs is asked from the process that hosts it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Instance {
    #[serde(default = "schema_one")]
    pub schema: u32,
    pub alias: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_alias: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub engine: EngineRef,
    pub model: ModelRef,
    pub launch: LaunchParams,
    /// The port this instance ran on last time. Diagnostics only; never reserved (section 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default)]
    pub auto_load: AutoLoad,
    #[serde(default)]
    pub keep_warm: KeepWarm,
    #[serde(default)]
    pub restart: RestartPolicy,
    #[serde(default)]
    pub queue: QueueParams,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run: Option<LastRun>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_exit: Option<LastExit>,
}

fn schema_one() -> u32 {
    SCHEMA
}

impl Instance {
    /// A fresh definition with the section 1.2 defaults, timestamps at now.
    pub fn new(
        alias: impl Into<String>,
        model_alias: Option<String>,
        engine: EngineRef,
        model: ModelRef,
        launch: LaunchParams,
    ) -> Self {
        let now = utc_iso(SystemTime::now());
        Self {
            schema: SCHEMA,
            alias: alias.into(),
            model_alias,
            created_at: now.clone(),
            updated_at: now,
            engine,
            model,
            launch,
            port: None,
            auto_load: AutoLoad::Deny,
            keep_warm: KeepWarm::default(),
            restart: RestartPolicy::default(),
            queue: QueueParams::default(),
            last_run: None,
            last_exit: None,
        }
    }

    /// The rules every instance must meet, checked on read and on write. `Err` is the sentence
    /// for the `instance_invalid` answer; the alias rule's sentence names the alias.
    pub fn validate(&self) -> std::result::Result<(), String> {
        if self.schema == 0 || self.schema > SCHEMA {
            return Err(format!(
                "the instance has format version {}, this version reads {SCHEMA}",
                self.schema
            ));
        }
        validate_alias(&self.alias).map_err(|reason| format!("the alias {reason}"))?;
        if let Some(ma) = &self.model_alias {
            if ma.trim().is_empty() || ma.chars().count() > 128 || ma.chars().any(char::is_control)
            {
                return Err(format!(
                    "the model alias {ma:?} must be 1 to 128 characters without control characters"
                ));
            }
            if ma.eq_ignore_ascii_case(&self.alias) {
                return Err(format!("the model alias {ma:?} is the instance's own alias; two names for one instance would claim one routing id twice"));
            }
        }
        // `engine.version` / `engine.backend` / `engine.build_dir`: all present (a build is
        // selected) or all null (no build selected yet, the recorded intent the migration
        // writes when the library has no build of the engine). Every half-null combination
        // is invalid; the all-null case skips the version and build_dir rules below and is
        // valid, leaving every other invariant of section 1.2 intact.
        let e = &self.engine;
        let any_null = e.version.is_none() || e.backend.is_none() || e.build_dir.is_none();
        let all_null = e.version.is_none() && e.backend.is_none() && e.build_dir.is_none();
        if any_null && !all_null {
            return Err(
                "engine.version, engine.backend and engine.build_dir must be either all present (an installed build is selected) or all null (no build selected yet); a half-null triple is invalid"
                    .into(),
            );
        }
        if !all_null {
            let version = e.version.as_deref().unwrap_or_default();
            if version.trim().is_empty() || has_control(version) {
                return Err("the engine version is empty or has control characters".into());
            }
            validate_build_dir(e.build_dir.as_deref().unwrap_or_default())?;
        }
        if e.follow_active && !all_null {
            return Err(
                "engine.follow_active is true together with engine.version, engine.backend or engine.build_dir; follow the active build (all three null) or pin one build, never both"
                    .into(),
            );
        }
        validate_model_ref(&self.model)?;
        validate_launch(&self.launch)?;
        if self.queue.waiters > 4 {
            return Err(format!(
                "queue.waiters must be at most 4, and {} were given",
                self.queue.waiters
            ));
        }
        if !(1..=600).contains(&self.queue.wait_secs) {
            return Err(format!(
                "queue.wait_secs must be between 1 and 600, and {} was given",
                self.queue.wait_secs
            ));
        }
        if self.keep_warm.idle_unload_minutes() > 7 * 24 * 60 {
            return Err("keep_warm.idle_unload_minutes must be at most 10080 minutes (a week); 0 turns it off".into());
        }
        if self.restart.max_attempts > 10 {
            return Err(format!(
                "restart.max_attempts must be at most 10, and {} was given",
                self.restart.max_attempts
            ));
        }
        if self.restart.backoff_secs.len() > 8
            || self.restart.backoff_secs.iter().any(|&s| s > 3600)
        {
            return Err(
                "restart.backoff_secs must hold at most 8 values, each at most 3600 seconds".into(),
            );
        }
        if let Some(r) = &self.last_run {
            if r.run_dir.is_empty() {
                return Err("last_run.run_dir is empty".into());
            }
            validate_relative(&r.run_dir, "last_run.run_dir")?;
            if !matches!(
                r.state.as_str(),
                "running" | "starting" | "stopping" | "failed" | "stopped" | "crashed" | "orphaned"
            ) {
                return Err(format!("last_run.state {:?} must be running, starting, stopping, failed, stopped, crashed or orphaned", r.state));
            }
        }
        if let Some(x) = &self.last_exit {
            if !matches!(
                x.state.as_str(),
                "stopped" | "crashed" | "failed" | "orphaned"
            ) {
                return Err(format!(
                    "last_exit.state {:?} must be stopped, crashed, failed or orphaned",
                    x.state
                ));
            }
            if let Some(line) = &x.line {
                if line.chars().count() > 4096 {
                    return Err("last_exit.line is longer than 4 KiB; keep only the engine's last error line".into());
                }
            }
        }
        Ok(())
    }

    /// The engine build this instance resolves to **against the builds installed now**, for a
    /// start and for `instance show`/`instance list`. A pinned build is matched by version and
    /// backend and is never substituted: when it is not installed, `installed` and `problem`
    /// say so rather than falling back to another build. A `follow_active` record takes the
    /// first installed build (the active one, `engines/<engine>/active.json`, comes first).
    pub fn engine_selection(&self, lib: &Library) -> EngineSelection {
        let engine = self.engine.id;
        let configured = self.engine.configured_build();
        let active = crate::active::read(lib, engine)
            .map(|p| p.active)
            .filter(|name| !name.trim().is_empty());
        let installed = crate::engine_build::installed_builds(lib, engine);
        let (resolved, problem) = if self.engine.follow_active {
            match installed.into_iter().next() {
                Some(b) => (Some(b), None),
                None => (
                    None,
                    Some(format!(
                        "instance {:?} follows the active {} build, but no {} build is installed in {} yet; install one with `plinth engine install --engine {}`",
                        self.alias,
                        engine.label(),
                        engine.label(),
                        lib.root().display(),
                        engine.as_str()
                    )),
                ),
            }
        } else if let Some(want) = &configured {
            match installed
                .into_iter()
                .find(|b| b.build.version == want.version && b.build.backend == want.backend)
            {
                Some(b) => (Some(b), None),
                None => (
                    None,
                    Some(format!(
                        "instance {:?} selects the {} build {}, which is not installed in {} now; install it, or choose an installed build with `plinth instance engine {} --build <build>` or make it follow the active build with `plinth instance engine {} --follow-active`",
                        self.alias,
                        engine.label(),
                        want.dir_name(),
                        lib.root().display(),
                        self.alias,
                        self.alias
                    )),
                ),
            }
        } else {
            (
                None,
                Some(format!(
                    "no {} build is selected for instance {:?} yet; choose one with `plinth instance engine {} --build <build>` or `--follow-active`",
                    engine.label(),
                    self.alias,
                    self.alias
                )),
            )
        };
        EngineSelection {
            configured,
            follow_active: self.engine.follow_active,
            active,
            installed: resolved,
            problem,
        }
    }

    /// The installed build a start must use now, or the refusal that names what is wrong. The
    /// runner calls this before anything is spawned: a pinned build that is gone is a structural
    /// refusal, never a silent switch to whatever `active.json` points at.
    pub fn resolve_engine(&self, lib: &Library) -> std::result::Result<crate::types::InstalledBuild, ManageError> {
        let selection = self.engine_selection(lib);
        match selection.installed {
            Some(b) => Ok(b),
            None => Err(ManageError::new(
                400,
                Code::InstanceInvalid,
                selection.problem.unwrap_or_else(|| format!("instance {:?} names no usable {} build", self.alias, self.engine.id.label())),
            )
            .with("alias", self.alias.clone())
            .with("engine", self.engine.id.as_str())),
        }
    }
}

/// What an instance's engine reference resolves to against the builds installed now: what the
/// file says, what the engine's active pointer says, and the build a start would use.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineSelection {
    /// The build the record pins (`None` when it follows the active build or names none).
    pub configured: Option<crate::types::BuildRef>,
    /// Whether the record follows `engines/<engine>/active.json`.
    pub follow_active: bool,
    /// The folder name the engine's active pointer names, when one could be read.
    pub active: Option<String>,
    /// The installed build a start would use now (`None` when nothing usable is installed).
    pub installed: Option<crate::types::InstalledBuild>,
    /// Why there is no installed build, in one actionable sentence (`None` when there is one).
    pub problem: Option<String>,
}

/// The installed build `word` names, for `plinth instance engine --build` and the management
/// route: the build folder (`b12971-cuda12`), the library-relative folder
/// (`engines/llama_cpp/b12971-cuda12`), or a version (`b12971`, or `0.1.66` for an engine whose
/// folders carry a backend). Nothing is invented or imported: only builds already in the library
/// answer, and an ambiguous version names the whole folder to type instead.
pub fn choose_installed_build(
    lib: &Library,
    engine: EngineId,
    word: &str,
) -> std::result::Result<crate::types::InstalledBuild, String> {
    let word = word.trim().replace('\\', "/");
    let word = word.trim_end_matches('/');
    if word.is_empty() {
        return Err(format!("--build needs a {} build: its folder (for example b12971-cuda12) or its version", engine.label()));
    }
    let installed = crate::engine_build::installed_builds(lib, engine);
    if installed.is_empty() {
        return Err(format!(
            "no {} build is installed in {} yet; install one with `plinth engine install --engine {}`",
            engine.label(),
            lib.root().display(),
            engine.as_str()
        ));
    }
    let folder = |b: &crate::types::InstalledBuild| b.build.dir_name();
    let relative = |b: &crate::types::InstalledBuild| format!("engines/{}/{}", engine.as_str(), folder(b));
    if let Some(b) = installed.iter().find(|b| folder(b) == word || relative(b) == word) {
        return Ok(b.clone());
    }
    let version = |v: &str| v.trim().trim_start_matches(['v', 'V']).to_string();
    let want = version(&word);
    let matches: Vec<&crate::types::InstalledBuild> = installed.iter().filter(|b| version(&b.build.version) == want).collect();
    match matches.as_slice() {
        [one] => Ok((*one).clone()),
        [] => Err(format!(
            "no {} build {word:?} is installed in {}; the installed builds are {}",
            engine.label(),
            lib.root().display(),
            installed.iter().map(|b| folder(b)).collect::<Vec<_>>().join(", ")
        )),
        many => Err(format!(
            "more than one installed {} build is called {word:?} ({}); name the whole folder",
            engine.label(),
            many.iter().map(|b| folder(b)).collect::<Vec<_>>().join(", ")
        )),
    }
}

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

/// A library-relative path that stays inside the library: `/` separators, no drive, no `..`.
fn validate_relative(path: &str, what: &str) -> std::result::Result<(), String> {
    let bad = path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains(':')
        || path.contains('\\')
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
        || has_control(path);
    if bad {
        Err(format!("{what} {path:?} must be a path inside the library, as engines/<engine>/<version>-<backend>"))
    } else {
        Ok(())
    }
}

fn validate_build_dir(path: &str) -> std::result::Result<(), String> {
    validate_relative(path, "engine.build_dir")?;
    let parts: Vec<&str> = path.split('/').collect();
    if parts.len() != 3 || parts[0] != "engines" {
        return Err(format!(
            "engine.build_dir {path:?} must be engines/<engine>/<version>-<backend>"
        ));
    }
    Ok(())
}

fn validate_model_ref(m: &ModelRef) -> std::result::Result<(), String> {
    if let Some(sha) = &m.sha256 {
        let ok = sha.len() == 64
            && sha.bytes().all(|b| b.is_ascii_hexdigit())
            && sha.bytes().all(|b| !b.is_ascii_uppercase());
        if !ok {
            return Err(format!("model.sha256 {sha:?} must be 64 lowercase hex characters (a content hash), or null when no hash was taken yet"));
        }
    }
    if m.library_id.is_empty()
        || m.library_id.contains("..")
        || m.library_id.starts_with('/')
        || has_control(&m.library_id)
    {
        return Err(format!("model.library_id {:?} must be a path inside the library's models folder, as owner/repo/revision/file.gguf", m.library_id));
    }
    if m.name.is_empty() || m.name.contains('/') || has_control(&m.name) {
        return Err(format!("model.name {:?} must be a file name", m.name));
    }
    if m.shards == 0 {
        return Err("model.shards must be at least 1".into());
    }
    Ok(())
}

fn validate_launch(l: &LaunchParams) -> std::result::Result<(), String> {
    if let Some(c) = l.context {
        if !(256..=4_194_304).contains(&c) {
            return Err(format!(
                "launch.context must be between 256 and 4194304 tokens, and {c} was given"
            ));
        }
    }
    if l.gpu_layers.is_some_and(|n| n > 1000) || l.n_cpu_moe.is_some_and(|n| n > 1000) {
        return Err("launch.gpu_layers and launch.n_cpu_moe must be at most 1000".into());
    }
    l.devices
        .parse::<crate::hardware::Devices>()
        .map_err(|e| format!("launch.devices {e}"))?;
    if let Some(t) = &l.tuning {
        if !t.is_null() {
            const TUNING_KEYS: &[&str] = &[
                "cache_type",
                "flash_attn",
                "batch",
                "threads",
                "parallel",
                "ram_keep_gib",
                "vram_reserve_mib",
                "pool_workers",
                "prefill",
                "conversation_cache_mib",
                "mmap_experts",
                "projector_on_cpu",
                "vision_gpu",
                "vision_max_tokens",
                "drafting",
                "devices",
                "yarn_target",
            ];
            match t.as_object() {
                Some(obj) => {
                    if let Some(bad) = obj.keys().find(|k| !TUNING_KEYS.contains(&k.as_str())) {
                        return Err(format!("launch.tuning has the unknown field {bad:?}; the instance file does not carry fields this version does not know"));
                    }
                }
                None => return Err("launch.tuning must be an object or null".into()),
            }
            let parsed: crate::types::Tuning = serde_json::from_value(t.clone())
                .map_err(|e| format!("launch.tuning is not valid: {e}"))?;
            parsed
                .validate()
                .map_err(|e| format!("launch.tuning: {e}"))?;
        }
    }
    crate::types::validate_extra_args(&l.extra_args)
        .map_err(|e| format!("launch.extra_args: {e}"))?;
    if let Some(id) = &l.draft_model {
        crate::modelmeta::check_draft_id("launch.draft_model", id)?;
    }
    if l.draft_unbound && (l.draft_model.is_none() || !l.draft_files.is_empty()) {
        return Err("launch.draft_unbound is only valid when launch.draft_model is retained without launch.draft_files".into());
    }
    if l.draft_model.is_some() && l.draft_files.is_empty() && !l.draft_unbound {
        return Err("launch.draft_files must list the exact drafter file(s) and content SHA-256 when launch.draft_model is set".into());
    }
    for f in &l.draft_files {
        if f.path.trim().is_empty() || f.path.chars().any(char::is_control) {
            return Err("launch.draft_files[].path must be a non-empty file path without control characters".into());
        }
        if f.sha256.len() != 64
            || !f.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("launch.draft_files[].sha256 must be 64 lowercase hex characters".into());
        }
    }
    if let Some(p) = &l.profile {
        if p.trim().is_empty() || p.chars().count() > 96 || has_control(p) {
            return Err(format!(
                "launch.profile {p:?} must be 1 to 96 characters without control characters"
            ));
        }
    }
    Ok(())
}

/// Whether `alias` is a routing-safe instance name (section 1.1): `^[a-z0-9][a-z0-9_-]{0,31}$`,
/// compared case-insensitively, and not a reserved name. Returns the reason when it is not,
/// naming the rule that failed; callers refuse rather than sanitise.
pub fn validate_alias(alias: &str) -> std::result::Result<(), String> {
    if alias.is_empty() {
        return Err("is empty; an alias is 1 to 32 characters: a lowercase letter or digit, then lowercase letters, digits, '-' or '_'".into());
    }
    if !alias.is_ascii() {
        return Err(format!("{alias:?} has a non-ASCII character; an alias is a lowercase letter or digit, then lowercase letters, digits, '-' or '_' (up to {MAX_ALIAS_CHARS} characters)"));
    }
    if alias.chars().count() > MAX_ALIAS_CHARS {
        return Err(format!(
            "{alias:?} is {} characters; an alias is at most {MAX_ALIAS_CHARS}",
            alias.chars().count()
        ));
    }
    let mut chars = alias.chars();
    let first = chars.next().expect("non-empty");
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return Err(format!("{alias:?} must start with a lowercase letter or digit; then lowercase letters, digits, '-' or '_' may follow"));
    }
    if let Some(bad) =
        chars.find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-' || *c == '_'))
    {
        return Err(format!("{alias:?} contains {bad:?}, which cannot be in an alias; use lowercase letters, digits, '-' or '_' (up to {MAX_ALIAS_CHARS} characters)"));
    }
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(alias)) {
        return Err(format!("{alias:?} is reserved; choose another name (such as a word for what the instance runs)"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Listing
// ---------------------------------------------------------------------------

/// One entry of [`InstanceStore::list`]: a usable definition, or a file that could not be used,
/// with the sentence that says why. A broken entry never hides the usable ones.
#[derive(Debug, Clone, PartialEq)]
pub enum ListedInstance {
    /// A definition that read and validated.
    Instance(Instance),
    /// A `<alias>.json` file that cannot be used. `detail` is the sentence (the same one the
    /// `instance_unreadable` answer carries). The file is kept untouched where it is
    /// (section 1.5) — never moved aside, never rewritten.
    Unusable {
        alias: String,
        path: PathBuf,
        detail: String,
    },
}

impl ListedInstance {
    pub fn alias(&self) -> &str {
        match self {
            ListedInstance::Instance(i) => &i.alias,
            ListedInstance::Unusable { alias, .. } => alias,
        }
    }
    pub fn error(&self) -> Option<&str> {
        match self {
            ListedInstance::Instance(_) => None,
            ListedInstance::Unusable { detail, .. } => Some(detail),
        }
    }
    /// The note a listing carries when the record is valid but selects no installed build
    /// yet ([`EngineRef::no_build_note`]): `instance list --json` reports the record with
    /// this note, not as a parse error. `None` when a build is selected, or the entry is
    /// unusable.
    pub fn note(&self) -> Option<&str> {
        match self {
            ListedInstance::Instance(inst) => inst.engine.no_build_note(),
            ListedInstance::Unusable { .. } => None,
        }
    }
}

/// [`InstanceStore::list`]'s answer: every valid instance, and every file that could not be
/// read, reported instead of hidden.
#[derive(Debug, Clone, Default)]
pub struct InstanceList {
    pub instances: Vec<Instance>,
    pub unusable: Vec<ListedInstance>,
}

impl InstanceList {
    /// The valid definition of `alias` (case-insensitive, as file names are on Windows).
    pub fn find(&self, alias: &str) -> Option<&Instance> {
        self.instances
            .iter()
            .find(|i| i.alias.eq_ignore_ascii_case(alias))
    }
}

/// Why one file could not be read. Every case is the same to the caller (section 1.5):
/// the file stays exactly where it is, untouched, and only this alias is unusable — a
/// newer `schema`, an alias/file-name mismatch, not JSON, wrong types, or out-of-range
/// values alike.
enum Unreadable {
    Detail(String),
}

// ---------------------------------------------------------------------------
// The store
// ---------------------------------------------------------------------------

/// Reads and writes the instance definitions of one library
/// (`<library>/instances/<alias>.json`).
#[derive(Debug, Clone)]
pub struct InstanceStore {
    lib: Library,
    // Clones of the hosting store can check live evidence. An independent
    // reader can only compare a cleanly stopped historical launch.
    publications: identity::store::Publications,
}

impl InstanceStore {
    pub fn new(lib: &Library) -> Self {
        Self {
            lib: lib.clone(),
            publications: Default::default(),
        }
    }

    pub fn library(&self) -> &Library {
        &self.lib
    }

    pub fn dir(&self) -> PathBuf {
        self.lib.instances_dir()
    }

    /// The file of `alias`: `<library>/instances/<alias>.json`. The alias is validated before
    /// any path is built, so a bad name can never escape the folder.
    pub fn path(&self, alias: &str) -> std::result::Result<PathBuf, ManageError> {
        validate_alias(alias)
            .map_err(|reason| mem_err(400, Code::InstanceInvalid, format!("the alias {reason}")))?;
        Ok(self.dir().join(format!("{alias}.json")))
    }

    /// The definition of `alias`, or `instance_unknown` when there is none. A file that cannot
    /// be read is kept untouched (section 1.5) and answered with `instance_unreadable`
    /// before anything starts (a `start`/`restart` resolves through here first).
    pub fn get(&self, alias: &str) -> StoreResult<Instance> {
        let path = self.path(alias)?;
        if !path.is_file() {
            return Err(mem_err(
                404,
                Code::InstanceUnknown,
                format!(
                    "there is no instance called {alias:?} in {}",
                    self.dir().display()
                ),
            )
            .with("alias", alias.to_string()));
        }
        match self.read_file(&path) {
            Ok(inst) => Ok(inst),
            Err(Unreadable::Detail(detail)) => Err(mem_err(409, Code::InstanceUnreadable, detail)),
        }
    }

    /// Every valid instance in the library, and every file that could not be read.
    ///
    /// A file that cannot be read or validated (not JSON, wrong types, out-of-range values,
    /// a newer `schema`, an `alias` that does not match its file name) is **kept untouched**
    /// and reported in [`InstanceList::unusable`] with the parse error; every other alias
    /// still loads (section 1.5). A record with no build selected yet is a valid instance
    /// here, carrying [`ListedInstance::note`], not a parse error. Two instances claiming
    /// one routing id stay readable here; refusing the duplicated id is the routing map's
    /// job (section 4.1), not the store's.
    pub fn list(&self) -> InstanceList {
        let mut out = InstanceList::default();
        let Ok(rd) = std::fs::read_dir(self.dir()) else {
            return out;
        };
        let mut names: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.to_ascii_lowercase().ends_with(".json")
                    && !name.starts_with('.')
                    && e.file_type().is_ok_and(|t| t.is_file())
            })
            .map(|e| e.path())
            .collect();
        names.sort();
        for path in names {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default()
                .to_string();
            match self.read_file(&path) {
                Ok(inst) => out.instances.push(inst),
                // Section 1.5: the file is kept untouched and listed as unusable with the
                // parse error, on every read; nothing is moved aside or rewritten.
                Err(Unreadable::Detail(detail)) => {
                    out.unusable.push(ListedInstance::Unusable {
                        alias: stem,
                        path,
                        detail,
                    });
                }
            }
        }
        out.instances.sort_by(|a, b| a.alias.cmp(&b.alias));
        out
    }

    /// Writes `inst` (creating or replacing `<alias>.json`), under the per-library write lock.
    /// `updated_at` is set to now; `created_at` is kept unless the record is new. The write is
    /// atomic (`.tmp` + fsync + rename): a failure leaves the previous file intact.
    ///
    /// The alias and the model alias must not already be claimed by another instance
    /// (`instance_alias_conflict`, section 1.1): the conflict check and the write happen under
    /// one lock, so two processes cannot both pass it.
    pub fn put(&self, inst: &Instance) -> StoreResult<()> {
        inst.validate().map_err(|reason| {
            mem_err(
                400,
                Code::InstanceInvalid,
                format!("instance {:?} is not valid: {reason}", inst.alias),
            )
        })?;
        let _lock = self.lock_write()?;
        self.ensure_dir()?;
        self.check_conflicts(inst)?;
        self.write_locked(inst)
    }

    /// Compare and update in the same cross-process critical section. Never
    /// recreate a removed alias or overwrite a concurrent schema-one edit.
    fn update_current(
        &self,
        expected: &Instance,
        update: impl FnOnce(&mut Instance),
    ) -> StoreResult<Instance> {
        let _lock = self.lock_write()?;
        let mut disk = self.get(&expected.alias)?;
        if &disk != expected {
            return Err(mem_err(
                409,
                Code::InstanceInvalid,
                "instance changed on disk",
            ));
        }
        update(&mut disk);
        disk.validate()
            .map_err(|reason| mem_err(400, Code::InstanceInvalid, reason))?;
        self.check_conflicts(&disk)?;
        self.write_locked(&disk)?;
        self.get(&disk.alias)
    }

    /// Removes `<alias>.json`. `Ok(true)` when a file was removed, `Ok(false)` when there was
    /// none. The write lock is held, so a concurrent write cannot recreate it meanwhile.
    pub fn remove(&self, alias: &str) -> StoreResult<bool> {
        let path = self.path(alias)?;
        let _lock = self.lock_write()?;
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_err(&path, e)),
        }
    }

    /// Whether a definition file for `alias` exists (a broken one counts: it is there, it just
    /// cannot be used).
    pub fn exists(&self, alias: &str) -> bool {
        self.path(alias).is_ok_and(|p| p.is_file())
    }

    /// The alias of every definition file in the folder, valid or not, sorted. Hidden files
    /// (`.lock`, `.gateway.lock`) are not instances. A corrupt definition is still a
    /// definition file: it is listed here, and `list` reports it unusable in place.
    pub fn aliases(&self) -> Vec<String> {
        let Ok(rd) = std::fs::read_dir(self.dir()) else {
            return Vec::new();
        };
        let mut v: Vec<String> = rd
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.to_ascii_lowercase().ends_with(".json") && !name.starts_with('.')
            })
            .filter_map(|e| {
                e.path()
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .map(str::to_string)
            })
            .collect();
        v.sort();
        v
    }

    fn ensure_dir(&self) -> StoreResult<()> {
        std::fs::create_dir_all(self.dir()).map_err(|e| io_err(&self.dir(), e))
    }

    /// The per-library write lock: `<library>/instances/.lock`, opened once per write and held
    /// across the read-modify-write (section 1.4). Non-blocking `try_lock` with a bounded wait:
    /// a writer that cannot get it in [`WRITE_LOCK_TIMEOUT`] is refused rather than queued
    /// forever, and the lock file is never deleted (another process may be waiting on it).
    fn lock_write(&self) -> StoreResult<std::fs::File> {
        self.ensure_dir()?;
        let lock_path = self.dir().join(LOCK_FILE);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| io_err(&lock_path, e))?;
        let deadline = Instant::now() + WRITE_LOCK_TIMEOUT;
        loop {
            // The same platform lock `plinth_runtime::filelock` uses (`File::try_lock`):
            // LockFileEx on Windows, flock elsewhere. Non-blocking, with a bounded wait.
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(mem_err(
                            409,
                            Code::InstanceInvalid,
                            format!(
                                "{} is being written by another Plinth process ({} seconds). Nothing was changed; try again when it finishes.",
                                self.dir().display(),
                                WRITE_LOCK_TIMEOUT.as_secs()
                            ),
                        ));
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(io_err(&lock_path, e)),
            }
        }
    }

    /// Refuses an alias or model alias another instance already claims. Compares against the
    /// usable definitions and against the file names on disk (a broken file's alias is its
    /// file name, and claiming it would collide with the file the person still has to fix).
    /// Writers must check under the lock even after a read-only preflight. A broken
    /// file stays exactly where it is (section 1.5), whatever the write decides.
    fn check_conflicts(&self, inst: &Instance) -> StoreResult<()> {
        let claimed = |id: &str, owner: &str| -> StoreResult<()> {
            Err(mem_err(
                409,
                Code::InstanceAliasConflict,
                format!("the name {id:?} is already used by instance {owner:?}; choose a different name"),
            )
            .with("alias", id.to_string())
            .with("other", owner.to_string()))
        };
        // A read-only scan must not touch a broken file even when the write is refused.
        let (others, unusable_stems) = self.scan_readonly();
        for other in &others {
            if other.alias.eq_ignore_ascii_case(&inst.alias) {
                continue; // the same instance being updated
            }
            if other.alias.eq_ignore_ascii_case(&inst.alias)
                || other
                    .model_alias
                    .as_deref()
                    .is_some_and(|m| m.eq_ignore_ascii_case(&inst.alias))
            {
                return claimed(&inst.alias, &other.alias);
            }
            if let Some(ma) = &inst.model_alias {
                if other.alias.eq_ignore_ascii_case(ma)
                    || other
                        .model_alias
                        .as_deref()
                        .is_some_and(|m| m.eq_ignore_ascii_case(ma))
                {
                    return claimed(ma, &other.alias);
                }
            }
        }
        // A file on disk that cannot be read still owns its file name: claiming it would
        // collide with the file the person still has to fix.
        for stem in &unusable_stems {
            if stem.eq_ignore_ascii_case(&inst.alias) {
                return claimed(&inst.alias, stem);
            }
        }
        Ok(())
    }

    /// Every usable definition and every unusable file's stem, read in place: nothing is
    /// moved aside or rewritten here (section 1.5).
    fn scan_readonly(&self) -> (Vec<Instance>, Vec<String>) {
        let mut ok = Vec::new();
        let mut bad = Vec::new();
        let Ok(rd) = std::fs::read_dir(self.dir()) else {
            return (ok, bad);
        };
        let mut paths: Vec<PathBuf> = rd
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                name.to_ascii_lowercase().ends_with(".json")
                    && !name.starts_with('.')
                    && e.file_type().is_ok_and(|t| t.is_file())
            })
            .map(|e| e.path())
            .collect();
        paths.sort();
        for path in paths {
            match self.read_file(&path) {
                Ok(inst) => ok.push(inst),
                Err(_) => bad.push(
                    path.file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_string(),
                ),
            }
        }
        (ok, bad)
    }

    /// The atomic write itself. Caller holds the write lock.
    fn write_locked(&self, inst: &Instance) -> StoreResult<()> {
        let mut rec = inst.clone();
        rec.schema = SCHEMA;
        rec.updated_at = utc_iso(SystemTime::now());
        if rec.created_at.trim().is_empty() {
            rec.created_at = rec.updated_at.clone();
        }
        let target = self.path(&rec.alias)?;
        let tmp = self.dir().join(format!("{}.json.tmp", rec.alias));
        let bytes = serde_json::to_vec_pretty(&rec).map_err(|e| {
            mem_err(
                500,
                Code::InstanceInvalid,
                format!("cannot serialise instance {:?}: {e}", rec.alias),
            )
        })?;
        let written = (|| -> std::io::Result<()> {
            let mut f = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp)?;
            f.write_all(&bytes)?;
            f.sync_all()?;
            Ok(())
        })();
        if let Err(e) = written {
            let _ = std::fs::remove_file(&tmp);
            return Err(io_err(&tmp, e));
        }
        plinth_runtime::filelock::replace_file(&tmp, &target).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            match e {
                plinth_runtime::filelock::LockError::Io { path, source } => io_err(&path, source),
                plinth_runtime::filelock::LockError::Refused(m) => {
                    mem_err(500, Code::InstanceInvalid, m)
                }
            }
        })?;
        Ok(())
    }

    /// Reads and validates one file, in place (section 1.5): a `schema` newer than this
    /// build, an `alias` that does not match the file name, not JSON, wrong types, or
    /// out-of-range values are all reported as unusable with the file left untouched — the
    /// caller never moves it aside or rewrites it.
    fn read_file(&self, path: &Path) -> std::result::Result<Instance, Unreadable> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(Unreadable::Detail(format!(
                    "{} cannot be read: {e}",
                    path.display()
                )));
            }
            Err(e) => {
                return Err(Unreadable::Detail(format!(
                    "{} cannot be read: {e}",
                    path.display()
                )))
            }
        };
        let value: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(e) => {
                return Err(Unreadable::Detail(format!(
                    "{} is not valid JSON: {e}",
                    path.display()
                )))
            }
        };
        let schema = value.get("schema").and_then(Value::as_u64).unwrap_or(1);
        if schema > SCHEMA as u64 {
            return Err(Unreadable::Detail(format!(
                "{} has format version {schema}, this version of Plinth reads up to {SCHEMA}; update Plinth or move the file away. It was left unchanged.",
                path.display()
            )));
        }
        let inst: Instance = match serde_json::from_value(value) {
            Ok(i) => i,
            Err(e) => {
                return Err(Unreadable::Detail(format!(
                    "{} is not a valid instance definition: {e}",
                    path.display()
                )))
            }
        };
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if !inst.alias.eq_ignore_ascii_case(stem) {
            return Err(Unreadable::Detail(format!(
                "{} declares the alias {:?}, which does not match its file name {:?}; rename one of them. The file was left unchanged.",
                path.display(),
                inst.alias,
                stem
            )));
        }
        if let Err(reason) = inst.validate() {
            return Err(Unreadable::Detail(format!(
                "{} is not a valid instance definition: {reason}",
                path.display()
            )));
        }
        Ok(inst)
    }
}

/// The set of routing ids an instance claims: its alias always, its model alias when it has one.
pub fn claimed_ids(inst: &Instance) -> Vec<String> {
    let mut v = vec![inst.alias.clone()];
    if let Some(m) = &inst.model_alias {
        if !m.eq_ignore_ascii_case(&inst.alias) {
            v.push(m.clone());
        }
    }
    v
}

/// The ids two instances claim in common (section 1.1): empty for a clean library. The store
/// refuses a *new* claim at write time; this reports collisions a hand edit may have introduced.
pub fn id_conflicts(instances: &[Instance]) -> BTreeMap<String, Vec<String>> {
    let mut owners: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for inst in instances {
        for id in claimed_ids(inst) {
            owners
                .entry(id.to_ascii_lowercase())
                .or_default()
                .push(inst.alias.clone());
        }
    }
    owners.into_iter().filter(|(_, v)| v.len() > 1).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(alias: &str) -> Instance {
        // Each sample instance carries its own model alias, so a second instance's write is
        // not refused for claiming the first one's routing id.
        let mut inst = Instance::new(
            alias,
            Some(format!("{alias}-model")),
            EngineRef::new(EngineId::LlamaCpp, "b12971", Backend::Cuda12, None),
            ModelRef {
                sha256: Some(
                    "9f2c0a5e6c1f4c0e8a3d5b7f9e1c2a4b6d8e0f1a2b3c4d5e6f708192a3b4c5d6".into(),
                ),
                library_id: "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf".into(),
                name: "Qwen3-0.6B-Q8_0.gguf".into(),
                size_bytes: 639_446_688,
                shards: 1,
            },
            LaunchParams::default(),
        );
        inst.launch.context = Some(8192);
        inst
    }

    fn store() -> (tempfile::TempDir, InstanceStore) {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path().join("lib"));
        let s = InstanceStore::new(&lib);
        (d, s)
    }

    #[test]
    fn a_definition_round_trips_through_the_file() {
        let (_d, s) = store();
        let inst = sample("default");
        s.put(&inst).unwrap();
        let got = s.get("default").unwrap();
        assert_eq!(got.alias, "default");
        assert_eq!(got.model_alias.as_deref(), Some("default-model"));
        assert_eq!(
            got.engine.build_dir.as_deref(),
            Some("engines/llama_cpp/b12971-cuda12")
        );
        assert_eq!(got.engine.version.as_deref(), Some("b12971"));
        assert_eq!(got.engine.backend, Some(Backend::Cuda12));
        assert!(got.engine.has_build_selected());
        assert!(got.engine.no_build_note().is_none());
        assert_eq!(
            got.model.library_id,
            "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf"
        );
        assert_eq!(
            got.model.sha256.as_deref(),
            Some("9f2c0a5e6c1f4c0e8a3d5b7f9e1c2a4b6d8e0f1a2b3c4d5e6f708192a3b4c5d6")
        );
        assert_eq!(got.launch.context, Some(8192));
        assert_eq!(got.keep_warm.mode(), KeepWarmMode::Manual);
        // the file says "schema": 1, and the write lock is there but no .tmp is left behind
        let raw: Value =
            serde_json::from_slice(&std::fs::read(s.path("default").unwrap()).unwrap()).unwrap();
        assert_eq!(raw["schema"], 1);
        assert!(
            raw.get("schema_version").is_none(),
            "the repo's key is `schema`, never `schema_version`"
        );
        assert!(!s.dir().join("default.json.tmp").exists());
        assert!(s.dir().join(LOCK_FILE).is_file());
    }

    #[test]
    fn unknown_fields_are_rejected_and_the_file_is_left_for_the_person() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        let p = s.path("default").unwrap();
        let mut v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        v["future_field_from_a_newer_plinth"] = serde_json::json!(1);
        let text = serde_json::to_string(&v).unwrap();
        std::fs::write(&p, &text).unwrap();
        let e = s.get("default").unwrap_err();
        assert_eq!(e.code, "instance_unreadable", "{e:?}");
        assert!(e.message.contains("unknown field"), "{}", e.message);
        // Section 1.5: the file is kept untouched — same bytes on disk, still at its own
        // path, never moved aside or rewritten — and listing reports it unusable with the
        // parse error; it is not hidden.
        assert!(p.is_file(), "the corrupt file stays where it is");
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            text,
            "the bytes on disk are identical after a failed load"
        );
        let list = s.list();
        assert!(list.instances.is_empty());
        assert_eq!(list.unusable.len(), 1);
        assert_eq!(list.unusable[0].alias(), "default");
        assert!(
            list.unusable[0].error().unwrap().contains("unknown field"),
            "{}",
            list.unusable[0].error().unwrap()
        );
    }

    #[test]
    fn a_failed_write_leaves_the_previous_file_intact() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        let p = s.path("default").unwrap();
        let before = std::fs::read(&p).unwrap();
        // a directory where the .tmp belongs makes the write fail before anything is replaced
        std::fs::create_dir(s.dir().join("default.json.tmp")).unwrap();
        let mut changed = sample("default");
        changed.launch.context = Some(4096);
        assert!(s.put(&changed).is_err(), "the write must fail");
        assert_eq!(
            std::fs::read(&p).unwrap(),
            before,
            "the old file is untouched"
        );
        // and the store still reads it
        assert_eq!(s.get("default").unwrap().launch.context, Some(8192));
    }

    #[test]
    fn a_corrupt_file_is_kept_untouched_and_the_rest_still_load() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        s.put(&sample("coder")).unwrap();
        let coder_path = s.path("coder").unwrap();
        std::fs::write(&coder_path, "{ not json").unwrap();
        let before = std::fs::read(&coder_path).unwrap();
        let list = s.list();
        // (b) every other alias still loads; the corrupt one is listed unusable, in place.
        assert_eq!(list.instances.len(), 1);
        assert_eq!(list.instances[0].alias, "default");
        assert_eq!(s.get("default").unwrap().alias, "default");
        assert_eq!(list.unusable.len(), 1);
        assert_eq!(list.unusable[0].alias(), "coder");
        assert!(
            list.unusable[0].error().unwrap().contains("not valid JSON"),
            "the parse error is reported per alias: {}",
            list.unusable[0].error().unwrap()
        );
        // (a) the bytes on disk are identical after the failed load: the file was kept
        // untouched, at its own path, never moved aside or rewritten.
        assert_eq!(std::fs::read(&coder_path).unwrap(), before);
        assert_eq!(std::fs::read_to_string(&coder_path).unwrap(), "{ not json");
        // (c) `start` on it answers `instance_unreadable` before anything starts: a start
        // resolves the record through `get` first (there is no runner in this slice), so the
        // refusal is the store's answer and nothing is started.
        let e = s.get("coder").unwrap_err();
        assert_eq!(e.code, "instance_unreadable", "{e:?}");
        assert!(e.message.contains("not valid JSON"), "{}", e.message);
        // and the file is still exactly there afterwards, reported again on the next read
        assert_eq!(std::fs::read(&coder_path).unwrap(), before);
        assert_eq!(s.list().unusable.len(), 1);
        assert_eq!(s.aliases(), vec!["coder", "default"]);
    }

    #[test]
    fn a_no_build_selected_record_round_trips_as_all_null() {
        let (_d, s) = store();
        let mut inst = sample("default");
        inst.engine = EngineRef::no_build_selected(EngineId::LlamaCpp);
        s.put(&inst).unwrap();
        let got = s.get("default").unwrap();
        assert!(got.engine.version.is_none());
        assert!(got.engine.backend.is_none());
        assert!(got.engine.build_dir.is_none());
        assert!(!got.engine.has_build_selected());
        // the file serialises the triple as null, not as a sentinel folder
        let raw: Value =
            serde_json::from_slice(&std::fs::read(s.path("default").unwrap()).unwrap()).unwrap();
        assert_eq!(raw["engine"]["version"], Value::Null);
        assert_eq!(raw["engine"]["backend"], Value::Null);
        assert_eq!(raw["engine"]["build_dir"], Value::Null);
        assert_eq!(raw["engine"]["id"], "llama_cpp");
        // listing reports the record with the no-build note, not as a parse error: the
        // instance is valid recorded intent, so it appears among the instances.
        let list = s.list();
        assert_eq!(list.instances.len(), 1);
        assert!(list.unusable.is_empty(), "{:?}", list.unusable);
        assert_eq!(
            ListedInstance::Instance(list.instances[0].clone()).note(),
            Some("no build is installed for this instance yet")
        );
    }

    #[test]
    fn a_follow_active_record_round_trips_and_never_mixes_with_a_pin() {
        let (_d, s) = store();
        let mut inst = sample("default");
        inst.engine = EngineRef::follow_active(EngineId::LlamaCpp);
        s.put(&inst).unwrap();
        let got = s.get("default").unwrap();
        assert!(got.engine.follow_active);
        assert!(!got.engine.has_build_selected());
        assert!(got.engine.no_build_note().is_none(), "following is not the same as naming no build");
        // the file says it follows, with the triple all null: nothing is rewritten when active.json moves
        let raw: Value =
            serde_json::from_slice(&std::fs::read(s.path("default").unwrap()).unwrap()).unwrap();
        assert_eq!(raw["engine"]["follow_active"], true);
        assert_eq!(raw["engine"]["version"], Value::Null);
        assert_eq!(raw["engine"]["backend"], Value::Null);
        assert_eq!(raw["engine"]["build_dir"], Value::Null);
        // the truthful shape is one or the other: follow-active with a pin is invalid
        let mut both = sample("coder");
        both.engine.follow_active = true;
        let e = s.put(&both).unwrap_err();
        assert_eq!(e.code, "instance_invalid", "{e:?}");
        assert!(e.message.contains("follow_active"), "{}", e.message);
        // and a record written before this field reads exactly as it did: follow_active defaults false
        let mut old = sample("writer");
        old.engine = EngineRef::no_build_selected(EngineId::LlamaCpp);
        let text = serde_json::to_string(&old).unwrap();
        assert!(!text.contains("follow_active"), "a record with no choice is left without the field: {text}");
        let back: Instance = serde_json::from_str(&text).unwrap();
        assert!(!back.engine.follow_active);
    }

    /// The selection resolves against what is installed now: following takes the active build,
    /// a pin is used exactly, and a pin that is gone is a refusal with both the name and the fix.
    #[test]
    fn an_engine_selection_prefers_active_and_never_substitutes_a_missing_pin() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path().join("lib"));
        installed(&lib, "0.1.66", Backend::Cuda13);
        installed(&lib, "0.1.67", Backend::Cuda13);
        crate::active::write(&lib, EngineId::Polystrata, "0.1.66-cuda13", Some("0.1.67-cuda13"), "test").unwrap();

        let mut following = sample("default");
        following.engine = EngineRef::follow_active(EngineId::Polystrata);
        let sel = following.engine_selection(&lib);
        assert!(sel.follow_active);
        assert_eq!(sel.active.as_deref(), Some("0.1.66-cuda13"));
        assert_eq!(sel.installed.as_ref().map(|b| b.build.version.as_str()), Some("0.1.66"), "the active build, not the newest");
        assert!(sel.problem.is_none());
        assert_eq!(following.resolve_engine(&lib).unwrap().build.version, "0.1.66");

        let mut pinned = sample("coder");
        pinned.engine = EngineRef::new(EngineId::Polystrata, "0.1.67", Backend::Cuda13, None);
        let sel = pinned.engine_selection(&lib);
        assert_eq!(sel.configured.as_ref().map(|b| b.dir_name()), Some("0.1.67-cuda13".to_string()));
        assert_eq!(sel.installed.as_ref().map(|b| b.build.version.as_str()), Some("0.1.67"), "the pin wins over active");
        assert!(sel.problem.is_none());

        // A pin whose folder was pruned is not replaced by the active build: the start refuses and
        // names the build, the folder and the command that chooses another one.
        let mut gone = sample("writer");
        gone.engine = EngineRef::new(EngineId::Polystrata, "0.1.65", Backend::Cuda13, None);
        let sel = gone.engine_selection(&lib);
        assert!(sel.installed.is_none());
        assert!(sel.configured.is_some(), "the file still says what was pinned");
        let problem = sel.problem.unwrap();
        assert!(problem.contains("0.1.65-cuda13"), "{problem}");
        assert!(problem.contains("not installed"), "{problem}");
        assert!(problem.contains("instance engine writer --build"), "{problem}");
        let e = gone.resolve_engine(&lib).unwrap_err();
        assert_eq!(e.code, "instance_invalid", "{e:?}");
        assert!(e.message.contains("0.1.65-cuda13"), "{}", e.message);

        // No build at all: the no-build record is still the recorded intent it was, with its note.
        let mut none = sample("plain");
        none.engine = EngineRef::no_build_selected(EngineId::Polystrata);
        let sel = none.engine_selection(&lib);
        assert!(sel.installed.is_none());
        assert!(sel.problem.unwrap().contains("no PolyStrata build is selected"), "no build selected is its own sentence");
    }

    #[test]
    fn choosing_an_installed_build_takes_a_folder_a_version_or_a_refusal() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path().join("lib"));
        installed(&lib, "0.1.66", Backend::Cuda13);
        installed(&lib, "0.1.66", Backend::Cuda12);
        // an exact folder, and its library-relative spelling
        assert_eq!(choose_installed_build(&lib, EngineId::Polystrata, "0.1.66-cuda13").unwrap().build.dir_name(), "0.1.66-cuda13");
        assert_eq!(choose_installed_build(&lib, EngineId::Polystrata, "engines/polystrata/0.1.66-cuda12").unwrap().build.dir_name(), "0.1.66-cuda12");
        // a version that names two installed backends is ambiguous, and the sentence says which folders to type
        let e = choose_installed_build(&lib, EngineId::Polystrata, "0.1.66").unwrap_err();
        assert!(e.contains("more than one"), "{e}");
        assert!(e.contains("0.1.66-cuda12") && e.contains("0.1.66-cuda13"), "{e}");
        // nothing is invented: a build not in the library lists what is
        let e = choose_installed_build(&lib, EngineId::Polystrata, "0.1.70").unwrap_err();
        assert!(e.contains("is installed"), "{e}");
        assert!(e.contains("0.1.66-cuda13"), "{e}");
        // and an engine with nothing installed says how to install one
        let e = choose_installed_build(&lib, EngineId::Basalt, "v0.7.1").unwrap_err();
        assert!(e.contains("no Basalt build is installed"), "{e}");
        assert!(e.contains("plinth engine install"), "{e}");
    }

    /// One installed PolyStrata build, made the way the engine's own importer writes it: an
    /// `engine.json` the library's reader accepts and the executable it names.
    fn installed(lib: &Library, version: &str, backend: Backend) {
        let dir = lib.build_dir(EngineId::Polystrata, &format!("{version}-{}", backend.as_str()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("strata-poly.exe"), b"not a program").unwrap();
        let record = serde_json::json!({
            "engine": "polystrata",
            "version": version,
            "backend": backend,
            "commit": null,
            "mode": "downloaded",
            "server_exe": "strata-poly.exe",
            "bin_dir": "",
            "components": {},
            "imported_from": null,
            "created_at": "2026-12-14T00:00:00.000Z",
            "manifest": null,
        });
        std::fs::write(dir.join("engine.json"), serde_json::to_vec(&record).unwrap()).unwrap();
    }

    #[test]
    fn a_half_null_engine_triple_is_invalid() {
        let (_d, s) = store();
        // each single null, and each pair, is `instance_invalid` and named as such
        let mutations: Vec<(&str, Box<dyn Fn(&mut EngineRef)>)> = vec![
            ("version null only", Box::new(|e| e.version = None)),
            ("backend null only", Box::new(|e| e.backend = None)),
            ("build_dir null only", Box::new(|e| e.build_dir = None)),
            (
                "version and backend null",
                Box::new(|e| {
                    e.version = None;
                    e.backend = None;
                }),
            ),
            (
                "backend and build_dir null",
                Box::new(|e| {
                    e.backend = None;
                    e.build_dir = None;
                }),
            ),
            (
                "version and build_dir null",
                Box::new(|e| {
                    e.version = None;
                    e.build_dir = None;
                }),
            ),
        ];
        for (why, mutate) in mutations {
            let mut inst = sample("default");
            mutate(&mut inst.engine);
            assert!(
                inst.validate().is_err(),
                "a half-null triple must be invalid: {why}"
            );
            let e = s.put(&inst).unwrap_err();
            assert_eq!(e.code, "instance_invalid", "{why}: {e:?}");
            assert!(
                e.message.contains("all null"),
                "{why} must be named as the half-null case: {}",
                e.message
            );
        }
        // a hand-edited half-null file is likewise unusable, kept untouched (section 1.5)
        let mut inst = sample("default");
        inst.engine.backend = None;
        s.put(&sample("coder")).unwrap();
        std::fs::create_dir_all(s.dir()).unwrap();
        std::fs::write(
            s.path("default").unwrap(),
            serde_json::to_vec_pretty(&inst).unwrap(),
        )
        .unwrap();
        let before = std::fs::read(s.path("default").unwrap()).unwrap();
        let list = s.list();
        assert_eq!(list.instances.len(), 1);
        assert_eq!(list.instances[0].alias, "coder");
        assert_eq!(list.unusable.len(), 1);
        assert_eq!(list.unusable[0].alias(), "default");
        assert!(
            list.unusable[0].error().unwrap().contains("all null"),
            "{}",
            list.unusable[0].error().unwrap()
        );
        assert_eq!(std::fs::read(s.path("default").unwrap()).unwrap(), before);
    }

    #[test]
    fn alias_rules_accept_the_routing_safe_names_and_refuse_the_rest() {
        for good in ["default", "a", "0", "coder-2", "coder_2", &"a".repeat(32)] {
            assert!(validate_alias(good).is_ok(), "{good:?} must be accepted");
        }
        let bad: &[(&str, &str)] = &[
            ("", "empty"),
            ("Default", "uppercase"),
            ("-coder", "dash first"),
            ("_coder", "underscore first"),
            ("my coder", "space"),
            ("coder!", "bang"),
            ("coder.gguf", "dot"),
            ("../escape", "traversal"),
            ("a\\b", "backslash"),
            ("éclair", "non-ascii"),
            ("all", "reserved"),
            ("ALL", "reserved, case-insensitive"),
            ("v1", "reserved"),
            ("plinth", "reserved"),
        ];
        for (alias, why) in bad {
            assert!(
                validate_alias(alias).is_err(),
                "{alias:?} ({why}) must be refused"
            );
        }
        assert!(
            validate_alias(&"a".repeat(33)).is_err(),
            "33 characters is too long"
        );
        // a refused alias never reaches the file system
        let (_d, s) = store();
        assert_eq!(s.path("../escape").unwrap_err().code, "instance_invalid");
        assert_eq!(s.path("My Coder").unwrap_err().code, "instance_invalid");
    }

    #[test]
    fn an_out_of_range_value_is_reported_and_the_file_is_kept() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        let p = s.path("default").unwrap();
        let mut v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        v["queue"]["waiters"] = serde_json::json!(9);
        std::fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
        let list = s.list();
        assert!(list.instances.is_empty());
        assert_eq!(list.unusable.len(), 1);
        assert!(
            list.unusable[0].error().unwrap().contains("waiters"),
            "{}",
            list.unusable[0].error().unwrap()
        );
    }

    #[test]
    fn a_newer_schema_is_reported_and_the_file_is_not_rewritten() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        let p = s.path("default").unwrap();
        let mut v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        v["schema"] = serde_json::json!(2);
        std::fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
        let before = std::fs::read(&p).unwrap();
        let list = s.list();
        assert!(list.instances.is_empty());
        assert_eq!(list.unusable.len(), 1);
        assert!(
            list.unusable[0]
                .error()
                .unwrap()
                .contains("format version 2"),
            "{}",
            list.unusable[0].error().unwrap()
        );
        assert_eq!(
            std::fs::read(&p).unwrap(),
            before,
            "a newer schema is kept in place, byte for byte (section 1.5)"
        );
        assert_eq!(
            std::fs::read(&p).unwrap(),
            before,
            "never rewritten, never downgraded"
        );
    }

    #[test]
    fn a_missing_schema_reads_as_one_and_a_missing_alias_field_is_unusable() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        let p = s.path("default").unwrap();
        let mut v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("schema");
        std::fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(s.get("default").unwrap().schema, 1);
        let mut v: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        v.as_object_mut().unwrap().remove("alias");
        std::fs::write(&p, serde_json::to_string(&v).unwrap()).unwrap();
        assert!(s.get("default").unwrap_err().code == "instance_unreadable");
    }

    #[test]
    fn two_libraries_do_not_see_each_other() {
        let (d1, s1) = store();
        let d2 = tempfile::tempdir().unwrap();
        let s2 = InstanceStore::new(&Library::new(d2.path().join("lib")));
        s1.put(&sample("default")).unwrap();
        assert!(
            s2.list().instances.is_empty(),
            "the other library has no instances"
        );
        assert!(s2.get("default").is_err());
        s2.put(&sample("coder")).unwrap();
        assert_eq!(s1.list().instances.len(), 1);
        assert_eq!(s1.list().instances[0].alias, "default");
        let _ = d1;
    }

    #[test]
    fn a_second_instance_may_not_claim_an_existing_id() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        // the alias `default` is default's own alias: another instance's model_alias may not claim it
        let mut other = sample("coder");
        other.model_alias = Some("default".into());
        let e = s.put(&other).unwrap_err();
        assert_eq!(e.code, "instance_alias_conflict", "{e:?}");
        // a second instance may not take the first's model_alias either
        let mut third = sample("third");
        third.model_alias = Some("default-model".into());
        assert_eq!(s.put(&third).unwrap_err().code, "instance_alias_conflict");
        // an uppercase alias is refused by the alias rule first
        let e = s.put(&sample("DEFAULT")).unwrap_err();
        assert_eq!(e.code, "instance_invalid", "{e:?}");
        // updating the same instance keeps its own ids
        let mut again = sample("default");
        again.launch.context = Some(2048);
        s.put(&again).unwrap();
        assert_eq!(s.get("default").unwrap().launch.context, Some(2048));
    }

    #[test]
    fn removing_an_instance_deletes_only_its_file() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        s.put(&sample("coder")).unwrap();
        assert!(s.remove("coder").unwrap());
        assert!(!s.path("coder").unwrap().exists());
        assert!(s.path("default").unwrap().is_file());
        assert!(!s.remove("coder").unwrap(), "a second remove finds nothing");
    }

    #[test]
    fn a_get_for_a_missing_alias_is_instance_unknown() {
        let (_d, s) = store();
        let e = s.get("ghost").unwrap_err();
        assert_eq!(e.code, "instance_unknown");
    }

    #[test]
    fn id_conflicts_reports_a_hand_edited_collision() {
        let (_d, s) = store();
        s.put(&sample("default")).unwrap();
        // hand-edit a second file in, bypassing the store's write refusal
        std::fs::create_dir_all(s.dir()).unwrap();
        let mut dup = sample("coder");
        dup.model_alias = Some("default-model".into());
        let bytes = serde_json::to_vec_pretty(&dup).unwrap();
        std::fs::write(s.dir().join("coder.json"), bytes).unwrap();
        let list = s.list();
        assert_eq!(
            list.instances.len(),
            2,
            "both stay readable; the routing map refuses the duplicated id"
        );
        let conflicts = id_conflicts(&list.instances);
        assert_eq!(conflicts.get("default-model").map(|v| v.len()), Some(2));
    }
}
