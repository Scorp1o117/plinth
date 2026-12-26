//! Plinth Engine Contract, version 1 (`plinth.engine/v1`).
//!
//! Design: `docs/engine-contract-v1.md`. This module is the **phase 1 skeleton**: the trait, the values
//! a multi-instance registry needs, and the version/manifest rules. No engine is migrated and no
//! existing code path calls it yet; `crate::adapter` keeps serving 0.1.x unchanged.
//!
//! # The shape, in one paragraph
//!
//! An engine is a **pure describer**. It never spawns, signals, kills or waits for a process, and it
//! owns no "current instance". It answers six questions with values: what build is this
//! ([`Engine::describe`]), what can it read and run on ([`Engine::capabilities`]), what would it read
//! besides the model ([`crate::adapter::SideInputs`]), which cards would it use ([`Engine::device_set`]),
//! what exact child would Plinth start ([`Engine::launch`]), how do I know it is ready
//! ([`Engine::health`]) and how may I ask it to stop ([`Engine::stop`]). Plinth's registry owns the
//! process, the job object/process group, the port reservation, the model locks, the retry and the
//! crash policy.
//!
//! That split is deliberate:
//!
//! * **The contract never spawns or kills.** `launch` returns a [`LaunchSpec`]; Plinth starts exactly
//!   that child (one job object / process group per instance) and kills it. An adapter or a manifest
//!   therefore cannot run a second program behind Plinth's back. The one exception is a build probe:
//!   [`Engine::device_set`] may call the [`ProbeRunner`] Plinth passed in, which runs the build under
//!   Plinth's own executable-inside-build and timeout rules; `device_set_readonly` never does.
//! * **The port is an argument.** `launch(prepared, preset, hw, port)`: one [`Prepared`] is launchable
//!   twice, and a port retry never re-prepares. Today the port is chosen at prepare time
//!   (`types::Prepared.port`, filled by every adapter's `prepare`/`prepared_readonly`).
//! * **Values, not globals.** An object implementing [`Engine`] is constructible twice for the same
//!   engine id in one process, and no method reads "the current instance". See the design's
//!   "globals and single-instance assumptions" section for the list this replaces.
//! * **Errors pass through.** A failure is either a [`StructuralBlock`] (a structural impossibility, with
//!   a code) or an [`EngineError`] (the engine's own text, exit code and log location, unchanged). There
//!   is no "probably out of memory" verdict and no resource estimate in the contract.
//! * **No estimates, no telemetry, no queueing.** The estimator, the fit report, the metrics sampler and
//!   the queue are Plinth's; the registry measures per pid. `device_set` is diagnostics only.
//!
//! # What grows out of what
//!
//! This is not a second system beside today's code:
//!
//! * [`EngineBuild`] is a projection of [`crate::types::InstalledBuild`]; [`ModelRef`] is a projection
//!   of [`crate::types::ModelFiles`]; [`Prepared`] is a projection of [`crate::types::Prepared`] with
//!   the port removed; [`LaunchSpec`] keeps today's command/args/env/cwd/files shape with an open
//!   [`EngineKey`] instead of the closed [`crate::types::EngineId`].
//! * [`crate::adapter::SideInputs`], [`crate::hardware::{Devices, HardwareFacts}`],
//!   [`crate::types::{Backend, Endpoint, LaunchOptions, Preset, SpecFile}`] are reused as they are.
//! * the device decision stays [`crate::gpuplan`] / [`crate::devices`]; [`DeviceSet`] is the minimal
//!   requested/effective answer the registry needs, and a migration fills it from `GpuPlan`.
//! * the process mechanics stay [`crate::job`] / [`crate::supervisor`]; the registry uses them, the
//!   contract only describes the child.
//!
//! # Versioning and trust
//!
//! The contract is `plinth.engine/v1`. A manifest carries `schema: 1`, `contract` and
//! `min_core_version`; its [`ManifestTrust`] is set by the **loader** (compiled in, or a verified
//! bundle), never read from the file. 0.2.0 loads built-in, signed descriptions only; a third-party
//! manifest is a [`StructuralBlock`] with [`BlockCode::UntrustedManifest`], never a way to run a
//! program. See [`check_manifest`] and [`EngineManifest::resolve`].

pub mod custom;
pub mod custom_binding;
pub mod custom_binding_host;
pub mod fake;
pub mod runner;

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::pin::Pin;
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::adapter::SideInputs;
use crate::hardware::{Devices, HardwareFacts};
use crate::types::{
    Backend, Endpoint, EngineId, InstalledBuild, LaunchOptions, ModelFiles, Preset, SpecFile,
};

/// The manifest file's own format version (`"schema": 1`), following the repo convention.
pub const SCHEMA: u32 = 1;
/// The contract's wire name without a major: `plinth.engine/v1` is [`CONTRACT_NAME`] plus `/v1`.
pub const CONTRACT_NAME: &str = "plinth.engine";
/// The one contract major this core implements.
pub const SUPPORTED_MAJOR: u16 = 1;
/// The contract revision this core implements. Additions are backwards compatible within a major.
pub const CONTRACT_VERSION: ContractVersion = ContractVersion {
    major: SUPPORTED_MAJOR,
    minor: 0,
};
/// How long a `Loading` answer may last unless an engine says otherwise. The registry's readiness
/// deadline; today's value is [`crate::supervisor::DEFAULT_READY_TIMEOUT`].
pub const DEFAULT_READY_TIMEOUT: Duration = crate::supervisor::DEFAULT_READY_TIMEOUT;

/// The Plinth version this core is (`CARGO_PKG_VERSION`, the workspace version).
///
/// It is compared with [`EngineManifest::min_core_version`]. A manifest that needs a newer core is
/// refused with a sentence naming both versions, so a core upgrade never silently breaks an old
/// manifest and an old core never half-loads a new one.
pub fn core_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("the crate version is a semantic version")
}

/// A boxed future, so [`Engine`] stays usable as a trait object (`Arc<dyn Engine>`). Only
/// [`Engine::health`] is asynchronous; every other answer is a value.
pub type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The answer of a fallible contract call.
pub type ContractResult<T> = std::result::Result<T, ContractError>;

// ---------------------------------------------------------------------------------------------
// version and identity
// ---------------------------------------------------------------------------------------------

/// `plinth.engine/v1` (or `plinth.engine/v1.3`), split into the parts the rules compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct ContractVersion {
    pub major: u16,
    /// Additive revision. A core ignores fields of a newer minor it does not know, provided the
    /// manifest's `min_core_version` says the core is new enough to load it.
    pub minor: u16,
}

impl ContractVersion {
    /// `plinth.engine/v1`: the revision this skeleton is.
    pub const V1: ContractVersion = CONTRACT_VERSION;

    /// The string a manifest and a log use.
    pub fn id(self) -> String {
        if self.minor == 0 {
            format!("{CONTRACT_NAME}/v{}", self.major)
        } else {
            format!("{CONTRACT_NAME}/v{}.{}", self.major, self.minor)
        }
    }
}

impl fmt::Display for ContractVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.id())
    }
}

impl TryFrom<String> for ContractVersion {
    type Error = String;

    fn try_from(s: String) -> std::result::Result<Self, String> {
        let rest = s.trim().strip_prefix(CONTRACT_NAME).ok_or_else(|| {
            format!("{s:?} is not a {CONTRACT_NAME} contract; expected {CONTRACT_NAME}/v1")
        })?;
        let rest = rest
            .strip_prefix("/v")
            .ok_or_else(|| format!("{s:?} names no version; expected {CONTRACT_NAME}/v1"))?;
        let (major, minor) = match rest.split_once('.') {
            Some((major, minor)) => (major, Some(minor)),
            None => (rest, None),
        };
        let major: u16 = major.parse().map_err(|_| {
            format!("{s:?} has no whole major version; expected {CONTRACT_NAME}/v1")
        })?;
        let minor: u16 = match minor {
            Some(minor) => minor
                .parse()
                .map_err(|_| format!("{s:?} has no whole minor version"))?,
            None => 0,
        };
        if major == 0 {
            return Err(format!(
                "{s:?} names contract major 0; version 1 is the first contract"
            ));
        }
        Ok(ContractVersion { major, minor })
    }
}

impl From<ContractVersion> for String {
    fn from(v: ContractVersion) -> String {
        v.id()
    }
}

/// A stable engine identity (`llama_cpp`, `strata`, `polystrata`, `basalt`, `plinth_audio`, `fake`).
///
/// The contract does **not** use [`crate::types::EngineId`] as its identity: that enum is closed and
/// every new engine (the audio sidecar first) would have to edit orchestrator code. The four built-in
/// engines map from and to [`EngineId`] losslessly during migration; a key that is not one of the four
/// is an engine the adapter layer does not know yet.
///
/// A key is never a model name, size or family. It is lowercase ASCII letters, digits, `_`, `-` and
/// `.`, 1 to 32 characters, starting with a letter or digit.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct EngineKey(String);

impl EngineKey {
    /// The key of the fake engine ([`fake`]).
    pub const FAKE: &'static str = "fake";
    /// The key the audio sidecar uses.
    pub const AUDIO: &'static str = "plinth_audio";

    pub fn new(key: impl Into<String>) -> std::result::Result<Self, String> {
        let key = key.into();
        let valid = !key.is_empty()
            && key.len() <= 32
            && key
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            && key.chars().all(|c| {
                c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '-' | '.')
            });
        if valid {
            Ok(EngineKey(key))
        } else {
            Err(format!(
                "{key:?} is not an engine key: lowercase ASCII letters, digits, '_', '-' and '.', 1 to 32 characters, starting with a letter or digit"
            ))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The closed enum of 0.1.x, when this key is one of its four engines.
    pub fn as_engine_id(&self) -> Option<EngineId> {
        match self.0.as_str() {
            "llama_cpp" => Some(EngineId::LlamaCpp),
            "strata" => Some(EngineId::Strata),
            "polystrata" => Some(EngineId::Polystrata),
            "basalt" => Some(EngineId::Basalt),
            "kvmem" => Some(EngineId::Kvmem),
            _ => None,
        }
    }
}

impl fmt::Display for EngineKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<EngineId> for EngineKey {
    fn from(id: EngineId) -> Self {
        EngineKey(id.as_str().to_string())
    }
}

impl TryFrom<String> for EngineKey {
    type Error = String;

    fn try_from(s: String) -> std::result::Result<Self, String> {
        EngineKey::new(s)
    }
}

impl From<EngineKey> for String {
    fn from(k: EngineKey) -> String {
        k.0
    }
}

/// A model format an engine can read **as it is**. A format the engine cannot read is a structural
/// block ([`BlockCode::IncompatibleFormat`]); a conversion is a separate, explicitly approved prepare
/// step outside this contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelFormat {
    /// A GGUF file (all shards), read in place.
    Gguf,
    /// A native `.strata` pack plus its companions.
    StrataPack,
    /// A `.basalt` pack.
    BasaltPack,
    /// A sherpa-onnx model folder (the audio sidecar).
    SherpaOnnx,
}

impl ModelFormat {
    pub fn label(self) -> &'static str {
        match self {
            ModelFormat::Gguf => "GGUF",
            ModelFormat::StrataPack => "Strata pack",
            ModelFormat::BasaltPack => "Basalt pack",
            ModelFormat::SherpaOnnx => "sherpa-onnx model folder",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// manifest
// ---------------------------------------------------------------------------------------------

/// Where an engine description came from. 0.2.0 loads the first two only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManifestTrust {
    /// Compiled into the Plinth binary, so it is covered by the application's own signature.
    BuiltIn,
    /// Shipped beside Plinth and signed with the release key; verified before it is read.
    Bundled { key_id: String },
    /// Any other file: a third-party manifest. Never loaded in 0.2.0.
    External,
}

impl ManifestTrust {
    /// May this core load a manifest with this trust?
    pub fn loadable(&self) -> bool {
        matches!(self, ManifestTrust::BuiltIn | ManifestTrust::Bundled { .. })
    }
}

/// The trust of a manifest is **not** a field of the file. A file cannot claim to be built in.
///
/// The loader sets it from where the manifest came from: compiled into Plinth
/// ([`ManifestTrust::BuiltIn`]) or read from a bundle whose signature it verified
/// ([`ManifestTrust::Bundled`]). Anything read from an arbitrary path is
/// [`ManifestTrust::External`] and is refused by [`check_manifest`].
impl Default for ManifestTrust {
    fn default() -> Self {
        ManifestTrust::External
    }
}

/// One installed engine build, as a signed description.
///
/// The fields are exactly the ones the 0.1.9 instance file and a build listing need (§10.1 #7 of
/// `docs/instances-v1.md`): engine id, version, backend, build directory, executable, health path,
/// whether it takes extra arguments, and its toolchain/architecture. `schema` is the file's own
/// version (`"schema": 1`).
///
/// Paths are **library-relative** in a shipped manifest (`build_dir` below `<library>/engines/...`,
/// `executable` below `build_dir`); [`EngineManifest::resolve`] turns them into absolute
/// [`EngineBuild`] paths. An absolute path is accepted only from a [`ManifestTrust::BuiltIn`] test
/// double, so a bundled or third-party file can never point outside the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineManifest {
    /// `1`; a newer schema is refused, never guessed at.
    pub schema: u32,
    /// `plinth.engine/v1` (or a newer minor).
    pub contract: ContractVersion,
    /// The oldest Plinth core that understands every field this description uses.
    pub min_core_version: Version,
    pub engine_id: EngineKey,
    /// The build's own version tag (for example `b12971`). Display only; never a capability gate.
    pub version: String,
    pub backend: Backend,
    /// Library-relative folder the build lives in (for example `engines/llama_cpp/b12971-cuda12`).
    pub build_dir: PathBuf,
    /// The engine program, relative to `build_dir` (for example `bin/llama-server.exe`).
    pub executable: PathBuf,
    /// The readiness path on the instance's loopback port (today `/health` for all four engines).
    pub health_path: String,
    /// Whether this build accepts the person's own extra arguments (`launch.args` last).
    pub accepts_extra_args: bool,
    /// `msvc`, `gnu`, `python`, ...; empty means unknown and never blocks.
    pub toolchain: String,
    /// `x86_64`, `aarch64`, ...; empty means unknown and never blocks.
    pub arch: String,
    /// Set by the **loader** from where the manifest came from, never read from the file (a file
    /// that writes `"trust": {"kind": "built_in"}` is still [`ManifestTrust::External`]).
    #[serde(skip)]
    pub trust: ManifestTrust,
}

impl EngineManifest {
    /// The absolute build this manifest describes, in `library_root`.
    ///
    /// Every structural check the registry needs before it starts anything is here: the manifest must
    /// pass [`check_manifest`], the paths must stay inside the library, the architecture must match,
    /// and the folder and executable must exist. Nothing is run.
    pub fn resolve(
        &self,
        library_root: &Path,
    ) -> std::result::Result<EngineBuild, StructuralBlock> {
        check_manifest(self, &core_version())?;
        if !self.arch.trim().is_empty() && !arch_matches(&self.arch) {
            return Err(StructuralBlock::new(
                BlockCode::NoMatchingBuild,
                format!(
                    "{} was built for {}, and this PC is {}. The engine was not started.",
                    self.engine_id,
                    self.arch,
                    std::env::consts::ARCH
                ),
            ));
        }
        let build_dir = self.resolve_build_dir(library_root)?;
        let executable = self.resolve_executable(&build_dir)?;
        if !build_dir.is_dir() {
            return Err(StructuralBlock::new(
                BlockCode::NoMatchingBuild,
                format!("The build folder of {} is gone ({}). Install the engine again or point the instance at another build; nothing was started.", self.engine_id, build_dir.display()),
            ));
        }
        let build_dir = build_dir.canonicalize().map_err(|e| {
            StructuralBlock::new(
                BlockCode::NoMatchingBuild,
                format!(
                    "The build folder of {} cannot be resolved ({}: {e}). Nothing was started.",
                    self.engine_id,
                    build_dir.display()
                ),
            )
        })?;
        // A junction or symlink inside the library must not point the build outside it. A built-in
        // test double may use an absolute folder (there is no library around it); a shipped manifest
        // is library-relative and must resolve inside the library root.
        if !self.build_dir.is_absolute() {
            let library = library_root.canonicalize().map_err(|e| {
                StructuralBlock::new(
                    BlockCode::NoMatchingBuild,
                    format!(
                        "The library folder cannot be resolved ({}: {e}). Nothing was started.",
                        library_root.display()
                    ),
                )
            })?;
            if !build_dir.starts_with(&library) {
                return Err(StructuralBlock::new(
                    BlockCode::InvalidManifest,
                    format!("The build folder of {} resolves outside the library ({} is not below {}). Nothing was started.", self.engine_id, build_dir.display(), library.display()),
                ));
            }
        }
        let executable = executable.canonicalize().map_err(|e| {
            StructuralBlock::new(
                BlockCode::RequiredFileMissing,
                format!("The engine program of {} is missing ({}: {e}). The build is incomplete; nothing was started.", self.engine_id, executable.display()),
            )
        })?;
        if !executable.starts_with(&build_dir) {
            return Err(StructuralBlock::new(
                BlockCode::ExecutableOutsideBuild,
                format!("The engine program of {} resolves outside its build folder ({} is not below {}). Nothing was started.", self.engine_id, executable.display(), build_dir.display()),
            ));
        }
        if !executable.is_file() {
            return Err(StructuralBlock::new(
                BlockCode::RequiredFileMissing,
                format!("The engine program of {} is missing ({}). The build is incomplete; nothing was started.", self.engine_id, executable.display()),
            ));
        }
        Ok(EngineBuild {
            engine_id: self.engine_id.clone(),
            version: self.version.clone(),
            backend: self.backend,
            commit: None,
            build_dir,
            executable,
            toolchain: self.toolchain.clone(),
            arch: self.arch.clone(),
        })
    }

    fn resolve_build_dir(
        &self,
        library_root: &Path,
    ) -> std::result::Result<PathBuf, StructuralBlock> {
        if self.build_dir.is_absolute() {
            if self.trust != ManifestTrust::BuiltIn {
                return Err(StructuralBlock::new(
                    BlockCode::InvalidManifest,
                    format!("{} names the absolute build folder {}; a shipped manifest must use a library-relative path. The engine was not loaded.", self.engine_id, self.build_dir.display()),
                ));
            }
            return Ok(self.build_dir.clone());
        }
        if !is_plain_relative(&self.build_dir) {
            return Err(StructuralBlock::new(
                BlockCode::InvalidManifest,
                format!("{} names the build folder {:?}, which leaves the library. The engine was not loaded.", self.engine_id, self.build_dir),
            ));
        }
        Ok(library_root.join(&self.build_dir))
    }

    fn resolve_executable(
        &self,
        build_dir: &Path,
    ) -> std::result::Result<PathBuf, StructuralBlock> {
        if self.executable.is_absolute() {
            if !self.executable.starts_with(build_dir) {
                return Err(StructuralBlock::new(
                    BlockCode::ExecutableOutsideBuild,
                    format!("{} names the program {} outside its build folder {}. The engine was not loaded.", self.engine_id, self.executable.display(), build_dir.display()),
                ));
            }
            return Ok(self.executable.clone());
        }
        if !is_plain_relative(&self.executable) {
            return Err(StructuralBlock::new(
                BlockCode::ExecutableOutsideBuild,
                format!("{} names the program {:?}, which leaves its build folder. The engine was not loaded.", self.engine_id, self.executable),
            ));
        }
        Ok(build_dir.join(&self.executable))
    }
}

fn is_plain_relative(p: &Path) -> bool {
    !p.as_os_str().is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

/// A run-folder file name: exactly one `Component::Normal`, no separator, and no `:` at all.
///
/// `:` is refused on every platform, not only for a Windows drive (`C:`) or an alternate data
/// stream (`run.json:evil`, `x::$DATA`): a spec must behave the same on Windows and on Unix, and a
/// generated file is never legitimately named with one.
fn is_plain_file_name(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains(':') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn arch_matches(arch: &str) -> bool {
    let a = arch.trim().to_ascii_lowercase().replace('-', "_");
    let host = std::env::consts::ARCH;
    a == host
        || (host == "x86_64" && (a == "x64" || a == "amd64"))
        || (host == "aarch64" && a == "arm64")
}

/// Why a manifest cannot be used. Structural only; none of these is a resource judgement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockCode {
    /// The file's own `schema` is newer than this core knows.
    ManifestSchemaUnsupported,
    /// The contract major is not one this core implements.
    ContractUnsupported,
    /// The manifest needs a newer Plinth core than this one.
    MinCoreVersion,
    /// A third-party manifest. 0.2.0 loads built-in, signed descriptions only.
    UntrustedManifest,
    /// The manifest itself is malformed or incomplete.
    InvalidManifest,
    /// The program is not inside the verified build folder.
    ExecutableOutsideBuild,
    /// A file the engine must read is missing (the build folder, the program, a required model part).
    RequiredFileMissing,
    /// No installed build matches the engine, the architecture or the hardware.
    NoMatchingBuild,
    /// The model's format is not one the engine reads.
    IncompatibleFormat,
    /// A file is not the content it claims (a pinned download, a pack whose digest changed).
    HashMismatch,
    /// The package is damaged (an archive that does not unpack, a truncated pack).
    CorruptPackage,
    /// The launch spec itself is not one Plinth may start (relative program, wrong port, a file name
    /// that would leave the run folder).
    InvalidLaunchSpec,
}

/// A structural refusal: the only kind of thing that stops a start before it is attempted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StructuralBlock {
    pub code: BlockCode,
    /// One sentence a person can check. It names the file/build/format, never a model family.
    pub message: String,
}

impl StructuralBlock {
    pub fn new(code: BlockCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for StructuralBlock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// The engine's own failure, unchanged: its line, its exit code, where its whole log is.
///
/// There is deliberately no field or variant for "probably out of memory", "VRAM too small" or any
/// other Plinth verdict. The engine's line is what a person reads; the log location is where the rest
/// of its words are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineError {
    /// The engine's own last line (or its refusal), verbatim.
    pub message: String,
    pub exit_code: Option<i32>,
    /// The run folder or the engine's log file that holds the whole log.
    pub log: Option<PathBuf>,
}

impl EngineError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: None,
            log: None,
        }
    }

    pub fn exit_code(mut self, code: Option<i32>) -> Self {
        self.exit_code = code;
        self
    }

    pub fn log(mut self, log: impl Into<PathBuf>) -> Self {
        self.log = Some(log.into());
        self
    }
}

/// A contract call's failure: a structural block or the engine's own failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContractError {
    Blocked(StructuralBlock),
    Failed(EngineError),
}

impl ContractError {
    pub fn blocked(code: BlockCode, message: impl Into<String>) -> Self {
        ContractError::Blocked(StructuralBlock::new(code, message))
    }

    pub fn failed(message: impl Into<String>) -> Self {
        ContractError::Failed(EngineError::new(message))
    }

    /// The structural block, when this is one.
    pub fn block(&self) -> Option<&StructuralBlock> {
        match self {
            ContractError::Blocked(b) => Some(b),
            ContractError::Failed(_) => None,
        }
    }
}

impl fmt::Display for ContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ContractError::Blocked(b) => f.write_str(&b.message),
            ContractError::Failed(e) => f.write_str(&e.message),
        }
    }
}

impl std::error::Error for ContractError {}

/// The rules that decide whether this core may load a manifest.
///
/// * `schema` must be [`SCHEMA`]; a newer file is refused, never guessed at.
/// * The contract major must be [`SUPPORTED_MAJOR`]. A newer minor is accepted: unknown fields are
///   ignored (serde does that), and `min_core_version` is what protects the writer.
/// * `min_core_version` must not be newer than the core.
/// * Only built-in or bundled-signed descriptions are loadable.
/// * The version is not empty, the health path is a path, and no path component leaves the library.
/// * The engine's own `version` is **not** compared: verified is not the same as only allowed.
pub fn check_manifest(
    manifest: &EngineManifest,
    core: &Version,
) -> std::result::Result<(), StructuralBlock> {
    if manifest.schema != SCHEMA {
        return Err(StructuralBlock::new(
            BlockCode::ManifestSchemaUnsupported,
            format!(
                "{} uses engine-manifest schema {}, and this Plinth reads schema {SCHEMA}. The engine was not loaded; update Plinth to use it.",
                manifest.engine_id, manifest.schema
            ),
        ));
    }
    if manifest.contract.major != SUPPORTED_MAJOR {
        return Err(StructuralBlock::new(
            BlockCode::ContractUnsupported,
            format!(
                "{} describes the engine contract {}, and this Plinth implements {CONTRACT_NAME}/v{SUPPORTED_MAJOR}. The engine was not loaded.",
                manifest.engine_id, manifest.contract
            ),
        ));
    }
    if manifest.min_core_version > *core {
        return Err(StructuralBlock::new(
            BlockCode::MinCoreVersion,
            format!(
                "{} needs Plinth {} or newer, and this Plinth is {core}. The engine was not loaded; update Plinth to use it.",
                manifest.engine_id, manifest.min_core_version
            ),
        ));
    }
    if !manifest.trust.loadable() {
        return Err(StructuralBlock::new(
            BlockCode::UntrustedManifest,
            format!(
                "{} comes from a folder outside Plinth, and this version loads only the engine descriptions that ship with Plinth. The engine was not loaded.",
                manifest.engine_id
            ),
        ));
    }
    if manifest.version.trim().is_empty() {
        return Err(StructuralBlock::new(
            BlockCode::InvalidManifest,
            format!("{} names no engine version, so a build listing could not name it. The engine was not loaded.", manifest.engine_id),
        ));
    }
    if !manifest.health_path.starts_with('/') {
        return Err(StructuralBlock::new(
            BlockCode::InvalidManifest,
            format!("{} declares the readiness path {:?}, which is not a path on the instance's loopback port. The engine was not loaded.", manifest.engine_id, manifest.health_path),
        ));
    }
    if !manifest.build_dir.is_absolute() && !is_plain_relative(&manifest.build_dir) {
        return Err(StructuralBlock::new(
            BlockCode::InvalidManifest,
            format!("{} names the build folder {:?}, which leaves the library. The engine was not loaded.", manifest.engine_id, manifest.build_dir),
        ));
    }
    if !manifest.executable.is_absolute() && !is_plain_relative(&manifest.executable) {
        return Err(StructuralBlock::new(
            BlockCode::InvalidManifest,
            format!("{} names the program {:?}, which leaves its build folder. The engine was not loaded.", manifest.engine_id, manifest.executable),
        ));
    }
    if manifest.executable.is_absolute()
        && manifest.build_dir.is_absolute()
        && !manifest.executable.starts_with(&manifest.build_dir)
    {
        return Err(StructuralBlock::new(
            BlockCode::ExecutableOutsideBuild,
            format!(
                "{} names the program {} outside its build folder {}. The engine was not loaded.",
                manifest.engine_id,
                manifest.executable.display(),
                manifest.build_dir.display()
            ),
        ));
    }
    Ok(())
}

/// [`check_manifest`] against this core's own version.
pub fn check_manifest_here(manifest: &EngineManifest) -> std::result::Result<(), StructuralBlock> {
    check_manifest(manifest, &core_version())
}

// ---------------------------------------------------------------------------------------------
// describe, capabilities, device set
// ---------------------------------------------------------------------------------------------

/// The installed build an instance runs: a projection of [`InstalledBuild`] with an open
/// [`EngineKey`] instead of the closed [`EngineId`], plus the manifest's toolchain/architecture.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineBuild {
    pub engine_id: EngineKey,
    pub version: String,
    pub backend: Backend,
    pub commit: Option<String>,
    /// Absolute folder of the verified build.
    pub build_dir: PathBuf,
    /// Absolute engine program, inside `build_dir`.
    pub executable: PathBuf,
    /// Empty when unknown.
    pub toolchain: String,
    /// Empty when unknown.
    pub arch: String,
}

impl EngineBuild {
    /// The migration bridge from today's [`InstalledBuild`]. The toolchain is unknown for a build that
    /// was discovered rather than described; the architecture is this PC's (the build runs here).
    pub fn of(build: &InstalledBuild) -> Self {
        Self {
            engine_id: EngineKey::from(build.build.engine),
            version: build.build.version.clone(),
            backend: build.build.backend,
            commit: build.commit.clone(),
            build_dir: build.root.clone(),
            executable: build.server_exe.clone(),
            toolchain: String::new(),
            arch: std::env::consts::ARCH.to_string(),
        }
    }
}

/// The build facts the registry records before it starts anything. No program is run and nothing is
/// written; these are the values of the build record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineDescription {
    pub engine_id: EngineKey,
    pub version: String,
    pub backend: Backend,
    pub commit: Option<String>,
    pub build_dir: PathBuf,
}

impl EngineDescription {
    pub fn of(build: &EngineBuild) -> Self {
        Self {
            engine_id: build.engine_id.clone(),
            version: build.version.clone(),
            backend: build.backend,
            commit: build.commit.clone(),
            build_dir: build.build_dir.clone(),
        }
    }
}

/// Whether the engine takes the person's own extra arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ExtraArgs {
    /// `launch.args` may end with them; they win over generated flags.
    Accepted,
    /// This build has no safe way to pass them; an instance that asks for some is refused, not
    /// silently ignored.
    Refused { why: String },
}

impl ExtraArgs {
    pub fn accepted(&self) -> bool {
        matches!(self, ExtraArgs::Accepted)
    }
}

/// Can this build run on this hardware? Tri-state, and only `No` is structural.
///
/// `Unknown` is a warning: the engine decides at start, and nothing is refused for a question Plinth
/// could not answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum RunOn {
    Yes,
    /// The build cannot run here, for a structural reason (wrong architecture, no matching package).
    No {
        reason: String,
    },
    /// Plinth could not tell (no probe, no card facts); never a refusal.
    Unknown {
        why: String,
    },
}

impl RunOn {
    /// Only `No` blocks a start.
    pub fn blocks(&self) -> bool {
        matches!(self, RunOn::No { .. })
    }
}

/// Whether the build reads a model format, with `Unknown` kept apart from a proven `No`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Support {
    Yes,
    /// The build said it does not read this format (or answered its list without it). Structural.
    No {
        reason: String,
    },
    /// Plinth could not ask; the engine decides and the start is tried. Never a refusal.
    Unknown {
        why: String,
    },
}

impl Support {
    /// Only a proven `No` blocks.
    pub fn blocks(&self) -> bool {
        matches!(self, Support::No { .. })
    }
}

/// The formats a build reads **as it is** (no conversion), or an honest unknown.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FormatSupport {
    Known { formats: Vec<ModelFormat> },
    Unknown { why: String },
}

/// What a build can read and what it reads besides the model.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    /// The vision projector, a draft model, a PLE table. Reused from
    /// [`crate::adapter::SideInputs`]; an engine that reads none is not blocked by them.
    pub side_inputs: SideInputs,
    pub extra_args: ExtraArgs,
    /// The formats the build reads as it is, or `Unknown` when it could not be asked.
    pub model_formats: FormatSupport,
    /// The structural hardware answer; `Unknown` never refuses.
    pub can_run_on: RunOn,
}

impl Capabilities {
    /// A build that reads the model in place, takes no extra arguments and cannot say which hardware
    /// it runs on: every question is an honest unknown, none of them a refusal.
    pub fn unknown() -> Self {
        Self {
            side_inputs: SideInputs::NONE,
            extra_args: ExtraArgs::Accepted,
            model_formats: FormatSupport::Unknown {
                why: "this adapter does not answer the format question".into(),
            },
            can_run_on: RunOn::Unknown {
                why: "this adapter does not answer the hardware question".into(),
            },
        }
    }

    /// Does the engine read this model format as it is? `Unknown` never blocks.
    pub fn reads(&self, format: ModelFormat) -> Support {
        match &self.model_formats {
            FormatSupport::Known { formats } if formats.contains(&format) => Support::Yes,
            FormatSupport::Known { .. } => Support::No {
                reason: format!(
                    "{} is not a format this build reads as it is",
                    format.label()
                ),
            },
            FormatSupport::Unknown { why } => Support::Unknown { why: why.clone() },
        }
    }
}

/// What the launch would really use, in probe indices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum EffectiveDevices {
    /// The cards that will really run (empty for a processor-only launch).
    Cards(Vec<usize>),
    /// The engine picks its own cards or the build cannot say. Never a sum of the requested cards.
    Unknown,
}

/// The requested/effective device answer. **Diagnostics and warnings only**: nothing here may refuse
/// a start, and no figure is computed from it as if it were fact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceSet {
    /// What the person asked for; never replaced.
    pub requested: Devices,
    pub effective: EffectiveDevices,
    /// Why the effective set is what it is, when there is something to say.
    pub why: Option<String>,
}

impl DeviceSet {
    pub fn cards(requested: Devices, effective: Vec<usize>) -> Self {
        Self {
            requested,
            effective: EffectiveDevices::Cards(effective),
            why: None,
        }
    }

    pub fn unknown(requested: Devices, why: impl Into<String>) -> Self {
        Self {
            requested,
            effective: EffectiveDevices::Unknown,
            why: Some(why.into()),
        }
    }

    pub fn effective_cards(&self) -> Option<&[usize]> {
        match &self.effective {
            EffectiveDevices::Cards(v) => Some(v),
            EffectiveDevices::Unknown => None,
        }
    }
}

// ---------------------------------------------------------------------------------------------
// prepared and launch
// ---------------------------------------------------------------------------------------------

/// The model an instance reads: the files the engine opens, the format, and the companions that
/// belong to the model but are not weights (a tokenizer, a PLE table, a projector, a draft layer, an
/// audio model folder).
///
/// `files[0]` is the one an engine is given (GGUF shard 1, or the pack); a folder-shaped model (the
/// audio sidecar's sherpa-onnx model) is one entry that is a directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRef {
    pub name: String,
    pub format: ModelFormat,
    pub files: Vec<PathBuf>,
    pub companions: Vec<PathBuf>,
    pub total_bytes: u64,
}

impl ModelRef {
    /// The migration bridge from today's [`ModelFiles`]: the same paths, no conversion.
    pub fn of_model_files(model: &ModelFiles, format: ModelFormat) -> Self {
        Self {
            name: model.name.clone(),
            format,
            files: model.shards.clone(),
            companions: model.companions.clone(),
            total_bytes: model.total_bytes,
        }
    }

    pub fn first(&self) -> Option<&PathBuf> {
        self.files.first()
    }
}

/// A prepared launch: the build, the model and every input that affects the command line, **without a
/// port**. One value is launchable any number of times, at any port; `launch` does not mutate it.
///
/// The port being absent here is the shape requirement: today [`crate::types::Prepared`] carries a
/// `port` chosen by `prepare`/`prepared_readonly`, so a port collision forces a re-prepare. This type
/// is the migration target; the bridge builds it from today's `Prepared` minus its port.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prepared {
    pub build: EngineBuild,
    pub model: ModelRef,
    /// The launch parameters (context, devices, alias, the person's extra arguments). Reused as-is;
    /// only the fields the command line reads are consulted.
    pub options: LaunchOptions,
    /// Prepared files the launch uses (`pack`, `tokenizer`, `trunk`, a projector, a draft model), by name.
    pub artifacts: BTreeMap<String, PathBuf>,
    /// Changes when any input that affects the launch changes.
    pub fingerprint: String,
}

/// The exact child Plinth starts for one instance.
///
/// This is the **only child** an engine can ask Plinth to start. It carries an absolute program, an argv list
/// (no shell, no command string), per-child environment, a working directory, a loopback endpoint and
/// small files written into the run folder. [`LaunchSpec::validate`] is the registry's last check
/// before the spawn: the program must resolve inside the verified build folder, the port must be the
/// one the caller passed, and no file name may leave the run folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchSpec {
    pub engine_id: EngineKey,
    /// Absolute path to a file inside the build folder.
    pub executable: PathBuf,
    /// One argv element each; no shell, no command string.
    pub args: Vec<String>,
    /// This child's environment. Device binding that needs a variable (`CUDA_VISIBLE_DEVICES`,
    /// `HIP_VISIBLE_DEVICES`, ...) goes here, for this one child. Nothing may change Plinth's own
    /// environment.
    pub env: BTreeMap<String, String>,
    /// When true the child starts with an empty environment and receives only `env`. Existing
    /// engines leave this false; KVMem uses it to keep parent proxies, tokens and shared state out.
    #[serde(default)]
    pub env_clear: bool,
    pub cwd: PathBuf,
    /// `port` is the caller's port; `health_path` the manifest's readiness path; `alias` the name
    /// clients use in the `model` field.
    pub endpoint: Endpoint,
    /// Small files the engine needs next to its command line (a JSON run config). The registry writes
    /// them into the run folder before the start; `args`, `env`, `cwd` and the contents may contain
    /// [`crate::types::RUN_DIR`], which becomes the run folder's path.
    pub files: Vec<SpecFile>,
}

impl LaunchSpec {
    /// The last check before the spawn. `build_dir` is the verified build folder of the `Prepared`
    /// this spec was built from.
    ///
    /// * the program is absolute and, after resolving links, inside `build_dir`;
    /// * the endpoint's port is exactly `port` (the caller's, never an engine's own choice);
    /// * the health path is a path;
    /// * every file name is one plain name inside the run folder: no separator, no `:` (a Windows
    ///   drive or alternate data stream), not `.`/`..`, not a root or prefix.
    ///
    /// Returns the **canonical program path**; the registry must spawn that path, not the
    /// non-canonical `self.executable`, so the file that was checked is the file that is started.
    pub fn validate(
        &self,
        build_dir: &Path,
        port: u16,
    ) -> std::result::Result<PathBuf, StructuralBlock> {
        if !self.executable.is_absolute() {
            return Err(StructuralBlock::new(
                BlockCode::InvalidLaunchSpec,
                format!("The launch of {} names the program {} without an absolute path. Plinth looks nothing up on PATH; nothing was started.", self.engine_id, self.executable.display()),
            ));
        }
        if !build_dir.is_absolute() {
            return Err(StructuralBlock::new(
                BlockCode::InvalidLaunchSpec,
                format!(
                    "The launch of {} has no absolute build folder. Nothing was started.",
                    self.engine_id
                ),
            ));
        }
        let build = build_dir.canonicalize().map_err(|e| {
            StructuralBlock::new(
                BlockCode::NoMatchingBuild,
                format!(
                    "The build folder of {} cannot be read ({}: {e}). Nothing was started.",
                    self.engine_id,
                    build_dir.display()
                ),
            )
        })?;
        let exe = self.executable.canonicalize().map_err(|e| {
            StructuralBlock::new(
                BlockCode::RequiredFileMissing,
                format!(
                    "The engine program of {} is missing ({}: {e}). Nothing was started.",
                    self.engine_id,
                    self.executable.display()
                ),
            )
        })?;
        if !exe.starts_with(&build) {
            // Strata, PolyStrata and Basalt start through a bundled Python control server whose
            // interpreter lives in the library's shared components or another recorded component,
            // not inside the engine build folder. Accept only the interpreter `engine.json` itself
            // records for that build (`components.python`), after canonicalizing both paths; every
            // other program outside the verified build folder stays refused.
            let bundled_python = matches!(self.engine_id.as_str(), "polystrata" | "strata" | "basalt")
                && crate::engine_build::installed_from(build_dir)
                    .and_then(|b| b.components.get("python").cloned())
                    .and_then(|p| p.canonicalize().ok())
                    .is_some_and(|py| py == exe);
            if !bundled_python {
                return Err(StructuralBlock::new(
                    BlockCode::ExecutableOutsideBuild,
                    format!(
                        "The launch of {} names the program {} outside its verified build folder {}. Nothing was started.",
                        self.engine_id,
                        exe.display(),
                        build.display()
                    ),
                ));
            }
        }
        if !exe.is_file() {
            return Err(StructuralBlock::new(
                BlockCode::RequiredFileMissing,
                format!(
                    "The engine program of {} is not a file ({}). Nothing was started.",
                    self.engine_id,
                    exe.display()
                ),
            ));
        }
        if self.endpoint.port != port {
            return Err(StructuralBlock::new(
                BlockCode::InvalidLaunchSpec,
                format!(
                    "The launch of {} names port {} but the caller reserved port {port}; the port is the caller's. Nothing was started.",
                    self.engine_id, self.endpoint.port
                ),
            ));
        }
        if !self.endpoint.health_path.starts_with('/') {
            return Err(StructuralBlock::new(
                BlockCode::InvalidLaunchSpec,
                format!("The launch of {} names the readiness path {:?}, which is not a path. Nothing was started.", self.engine_id, self.endpoint.health_path),
            ));
        }
        for f in &self.files {
            if !is_plain_file_name(&f.name) {
                return Err(StructuralBlock::new(
                    BlockCode::InvalidLaunchSpec,
                    format!("The launch of {} writes the file {:?}, which is not a plain file name in the run folder. Nothing was started.", self.engine_id, f.name),
                ));
            }
        }
        Ok(exe)
    }
}

// ---------------------------------------------------------------------------------------------
// health and stop
// ---------------------------------------------------------------------------------------------

/// What a start does after the readiness path answers and before the instance is usable. Basalt
/// answers `/health` before the model is loaded and refuses its first real request with its own
/// message; **the supervisor** sends this tiny request before it publishes the route, and a refusal
/// becomes [`Readiness::Refused`] with the engine's text. `health` only declares it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warmup {
    /// The path to request (for example `/v1/chat/completions`).
    pub path: String,
    pub max_tokens: u32,
}

/// One readiness answer. It is exactly what the probe saw; it promises nothing about the warm-up or
/// about the route being published — those are the supervisor's steps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Readiness {
    /// The engine says it is ready (the readiness path answered successfully). This promises nothing
    /// about the warm-up: the supervisor sends that separately before it publishes the route.
    Ready,
    /// The process runs and the model is still loading. Keep waiting until `ready_timeout`.
    Loading,
    /// The engine answered with its own refusal (a 503 with its message) or its process is gone.
    /// `EngineError` keeps the engine's words, never a Plinth verdict.
    Refused(EngineError),
}

/// The readiness plan and this check's answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Health {
    pub state: Readiness,
    /// The readiness path this engine declares (the manifest's `health_path`), on the instance's port.
    pub path: String,
    /// How long `Loading` may last before the registry calls the start a failure.
    pub ready_timeout: Duration,
    /// The tiny request the **supervisor** sends after the path answers, before it publishes the
    /// route. `Health` declares it; `health` does not send it.
    pub warmup: Option<Warmup>,
}

impl Health {
    pub fn loading(path: impl Into<String>) -> Self {
        Self {
            state: Readiness::Loading,
            path: path.into(),
            ready_timeout: DEFAULT_READY_TIMEOUT,
            warmup: None,
        }
    }

    pub fn ready(path: impl Into<String>) -> Self {
        Self {
            state: Readiness::Ready,
            path: path.into(),
            ready_timeout: DEFAULT_READY_TIMEOUT,
            warmup: None,
        }
    }

    pub fn refused(path: impl Into<String>, error: EngineError) -> Self {
        Self {
            state: Readiness::Refused(error),
            path: path.into(),
            ready_timeout: DEFAULT_READY_TIMEOUT,
            warmup: None,
        }
    }

    pub fn with_warmup(mut self, warmup: Warmup) -> Self {
        self.warmup = Some(warmup);
        self
    }
}

/// How a graceful stop may be requested. The contract returns this; **Plinth performs it**. No engine
/// code sends the request or writes the line itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StopRequest {
    /// An HTTP request to the instance's own port.
    Http {
        method: String,
        path: String,
        body: Option<String>,
    },
    /// One line written to the child's stdin (the engine's own control protocol).
    Stdin { line: String },
}

/// The graceful half of a stop: what to ask and how long to wait before the kill.
///
/// `Engine::stop` returns `None` when the engine has no graceful request and Plinth should kill the
/// process tree directly, which is what every adapter does today.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopPlan {
    pub request: StopRequest,
    /// How long Plinth waits for the process tree to exit after the request, before it kills it.
    pub deadline: Duration,
}

/// The one way an engine may ask its build a question (its `--help`, its device list, a probe).
///
/// The runner is **Plinth's code**, passed to the adapter when it is constructed; the engine never
/// spawns anything itself. The runner enforces, for every request:
///
/// * `executable` is absolute and resolves inside `build_dir` (the same check
///   [`LaunchSpec::validate`] makes for a start);
/// * the arguments are an argv list (no shell, no command string);
/// * the process ends within `timeout` (a timeout is [`ProbeResult::TimedOut`], never a panic);
/// * `env` is the child's own environment; Plinth's environment is never changed.
///
/// A runner failure is an unknown answer, never a `No`. An adapter that cannot ask returns
/// `FormatSupport::Unknown` / `RunOn::Unknown` / a `DeviceSet` with `effective: Unknown`.
pub trait ProbeRunner: Send + Sync {
    fn run(&self, request: &ProbeRequest) -> ProbeResult;
}

/// One question to the build, in the only form an adapter may ask.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRequest {
    /// The verified build folder; the executable must resolve inside it.
    pub build_dir: PathBuf,
    /// Absolute program inside `build_dir`.
    pub executable: PathBuf,
    /// One argv element each.
    pub args: Vec<String>,
    /// This child's environment only.
    pub env: BTreeMap<String, String>,
    pub cwd: Option<PathBuf>,
    pub timeout: Duration,
}

/// What a build answered. `Failed` and `TimedOut` are unknown answers, never a `No`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ProbeResult {
    Output {
        stdout: String,
        stderr: String,
        exit_code: Option<i32>,
    },
    TimedOut {
        stderr: String,
    },
    Failed {
        message: String,
    },
}

// ---------------------------------------------------------------------------------------------
// the trait
// ---------------------------------------------------------------------------------------------

/// One engine, as the registry sees it. Implemented once per engine (or once by a built-in launcher).
///
/// The trait is object safe: a registry holds `Arc<dyn Engine>` and may hold two for the same
/// `engine_id` in one process. **Nothing here starts, signals, kills or waits for a process**, except
/// through the [`ProbeRunner`] it was constructed with (see [`device_set`](Self::device_set)).
pub trait Engine: Send + Sync {
    /// The signed description of the build (see [`check_manifest`]).
    fn manifest(&self) -> &EngineManifest;

    /// The build facts the instance file records. No program is run, nothing is written. The default
    /// is the build value itself.
    fn describe(&self, build: &EngineBuild) -> EngineDescription {
        EngineDescription::of(build)
    }

    /// What this build reads, whether it takes extra arguments, and whether it can run on this
    /// hardware. `RunOn::Unknown` never refuses; only `RunOn::No` is structural.
    fn capabilities(&self, build: &EngineBuild, hw: &HardwareFacts) -> Capabilities;

    /// Which cards this launch would use. Diagnostics and warnings only; never a gate.
    ///
    /// An adapter that has to ask its build (`--help`, `--list-devices`) does it through the
    /// [`ProbeRunner`] it was constructed with; the runner starts the build, enforces the timeout and
    /// the executable-inside-build rule, and returns an unknown on failure. This is the only place the
    /// contract allows a build's own program to run, and Plinth runs it, not the adapter.
    fn device_set(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet;

    /// The same answer **without running any of the build's programs** (a preview, a listing, a start
    /// the person has not confirmed yet): what a start already wrote down, or `Unknown` with the reason.
    /// The default returns `Unknown`; it never delegates to [`device_set`](Self::device_set).
    fn device_set_readonly(&self, prepared: &Prepared, _hw: &HardwareFacts) -> DeviceSet {
        let requested = prepared
            .options
            .tuning
            .devices
            .clone()
            .unwrap_or(Devices::Auto);
        DeviceSet::unknown(
            requested,
            "this adapter has no read-only device answer; no program was run",
        )
    }

    /// Build the exact child for this instance on **the caller's port**.
    ///
    /// * `prepared` carries no port; one prepared value is launchable twice, at two ports, without
    ///   changing it.
    /// * `port` is the only port the returned [`LaunchSpec`] may use; [`LaunchSpec::validate`] checks it.
    /// * `preset` is today's preset value; `hw` is what the device decision reads.
    /// * The person's extra arguments go **last**, verbatim, when
    ///   [`Capabilities::extra_args`] accepts them.
    ///
    /// A structural problem found while building the spec (a missing prepared artifact, an unusable
    /// prepared value) is [`ContractError::Blocked`]; an engine-side failure is
    /// [`ContractError::Failed`] with its own text. When this returns an error **no child is started**:
    /// the supervisor releases the port reservation and keeps the error verbatim. This method must not
    /// refuse on an estimate, a fit figure, a card or a model family.
    fn launch(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec>;

    /// **One probe per call.** Each call asks the assigned loopback endpoint exactly once and returns
    /// what it saw; it does not loop, wait or retry. `Loading` means the supervisor may call again;
    /// `Ready` means the engine's own readiness path answered and nothing more; `Refused` carries the
    /// engine's own text.
    ///
    /// The supervisor repeats the calls and owns the overall timeout, the port ownership check, the
    /// `warmup` request, the refusal handling and publishing. `health` itself starts nothing, waits for
    /// nothing and publishes nothing.
    fn health<'a>(&'a self, spec: &'a LaunchSpec) -> Fut<'a, Health>;

    /// The optional graceful stop. `None` means Plinth kills the process tree directly; the contract
    /// never sends the request itself.
    fn stop(&self, spec: &LaunchSpec) -> Option<StopPlan>;
}

// ---------------------------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> EngineManifest {
        EngineManifest {
            schema: SCHEMA,
            contract: ContractVersion::V1,
            min_core_version: Version::parse("0.1.7").unwrap(),
            engine_id: EngineKey::new("fake").unwrap(),
            version: "0.0.0-fake".into(),
            backend: Backend::Cpu,
            build_dir: PathBuf::from("engines/fake/0.0.0-cpu"),
            executable: PathBuf::from("fake-engine"),
            health_path: "/health".into(),
            accepts_extra_args: true,
            toolchain: "test".into(),
            arch: std::env::consts::ARCH.into(),
            trust: ManifestTrust::BuiltIn,
        }
    }

    #[test]
    fn the_contract_version_round_trips_and_refuses_other_names() {
        assert_eq!(ContractVersion::V1.id(), "plinth.engine/v1");
        assert_eq!(
            ContractVersion::try_from("plinth.engine/v1".to_string()).unwrap(),
            ContractVersion::V1
        );
        assert_eq!(
            ContractVersion::try_from("plinth.engine/v1.4".to_string()).unwrap(),
            ContractVersion { major: 1, minor: 4 }
        );
        assert_eq!(
            ContractVersion::try_from("plinth.engine/v2".to_string())
                .unwrap()
                .major,
            2
        );
        for bad in [
            "plinth.audio/v1",
            "plinth.engine",
            "plinth.engine/v0",
            "plinth.engine/vx",
            "1",
        ] {
            assert!(
                ContractVersion::try_from(bad.to_string()).is_err(),
                "{bad:?} was accepted"
            );
        }
        let json = serde_json::to_string(&ContractVersion::V1).unwrap();
        assert_eq!(json, "\"plinth.engine/v1\"");
        assert_eq!(
            serde_json::from_str::<ContractVersion>(&json).unwrap(),
            ContractVersion::V1
        );
    }

    #[test]
    fn the_engine_key_is_open_but_validated() {
        let key = EngineKey::new("plinth_audio").unwrap();
        assert_eq!(key.as_str(), "plinth_audio");
        assert_eq!(key.as_engine_id(), None);
        assert_eq!(
            EngineKey::from(EngineId::LlamaCpp).as_engine_id(),
            Some(EngineId::LlamaCpp)
        );
        for bad in [
            "",
            "Strata",
            "two words",
            "a/b",
            "1".repeat(33).as_str(),
            "-lead",
        ] {
            assert!(EngineKey::new(bad).is_err(), "{bad:?} was accepted");
        }
        assert_eq!(
            serde_json::from_str::<EngineKey>("\"strata\"")
                .unwrap()
                .as_str(),
            "strata"
        );
        assert!(serde_json::from_str::<EngineKey>("\"Strata\"").is_err());
    }

    #[test]
    fn a_manifest_of_another_schema_contract_or_core_is_blocked_not_guessed() {
        let core = Version::parse("0.2.0").unwrap();
        let good = manifest();
        assert!(check_manifest(&good, &core).is_ok());

        let mut newer_schema = good.clone();
        newer_schema.schema = SCHEMA + 1;
        assert_eq!(
            check_manifest(&newer_schema, &core).unwrap_err().code,
            BlockCode::ManifestSchemaUnsupported
        );

        let mut newer_contract = good.clone();
        newer_contract.contract = ContractVersion { major: 2, minor: 0 };
        assert_eq!(
            check_manifest(&newer_contract, &core).unwrap_err().code,
            BlockCode::ContractUnsupported
        );

        let mut newer_core = good.clone();
        newer_core.min_core_version = Version::parse("0.3.0").unwrap();
        let block = check_manifest(&newer_core, &core).unwrap_err();
        assert_eq!(block.code, BlockCode::MinCoreVersion);
        assert!(
            block.message.contains("0.3.0") && block.message.contains("0.2.0"),
            "both versions are named: {}",
            block.message
        );

        let mut external = good.clone();
        external.trust = ManifestTrust::External;
        assert_eq!(
            check_manifest(&external, &core).unwrap_err().code,
            BlockCode::UntrustedManifest
        );

        let mut no_version = good.clone();
        no_version.version.clear();
        assert_eq!(
            check_manifest(&no_version, &core).unwrap_err().code,
            BlockCode::InvalidManifest
        );

        let mut no_path = good.clone();
        no_path.health_path = "health".into();
        assert_eq!(
            check_manifest(&no_path, &core).unwrap_err().code,
            BlockCode::InvalidManifest
        );

        let mut escapes = good.clone();
        escapes.build_dir = PathBuf::from("../outside");
        assert_eq!(
            check_manifest(&escapes, &core).unwrap_err().code,
            BlockCode::InvalidManifest
        );
    }

    #[test]
    fn resolve_checks_the_build_folder_program_and_architecture() {
        let dir = tempfile::tempdir().unwrap();
        let build_dir = dir.path().join("engines").join("fake").join("0.0.0-cpu");
        std::fs::create_dir_all(&build_dir).unwrap();
        let exe = build_dir.join("fake-engine");
        std::fs::write(&exe, b"not a real program").unwrap();

        let mut m = manifest();
        m.build_dir = PathBuf::from("engines/fake/0.0.0-cpu");
        m.executable = PathBuf::from("fake-engine");
        let build = m.resolve(dir.path()).unwrap();
        assert_eq!(build.engine_id, m.engine_id);
        assert_eq!(build.build_dir, build_dir.canonicalize().unwrap());
        assert_eq!(build.executable, exe.canonicalize().unwrap());
        assert_eq!(build.backend, Backend::Cpu);

        let mut missing = m.clone();
        missing.executable = PathBuf::from("gone");
        assert_eq!(
            missing.resolve(dir.path()).unwrap_err().code,
            BlockCode::RequiredFileMissing
        );

        let mut outside = m.clone();
        outside.executable = PathBuf::from("../fake-engine");
        assert!(matches!(
            outside.resolve(dir.path()).unwrap_err().code,
            BlockCode::InvalidManifest | BlockCode::ExecutableOutsideBuild
        ));

        let mut wrong_arch = m.clone();
        wrong_arch.arch = "something-else".into();
        assert_eq!(
            wrong_arch.resolve(dir.path()).unwrap_err().code,
            BlockCode::NoMatchingBuild
        );

        let mut absolute_external = m;
        absolute_external.trust = ManifestTrust::External;
        absolute_external.build_dir = build_dir.clone();
        absolute_external.executable = exe.clone();
        assert_eq!(
            absolute_external.resolve(dir.path()).unwrap_err().code,
            BlockCode::UntrustedManifest
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_relative_build_folder_that_resolves_outside_the_library_is_refused() {
        let library = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let engines = library.path().join("engines").join("fake");
        std::fs::create_dir_all(&engines).unwrap();
        std::os::unix::fs::symlink(outside.path(), engines.join("0.0.0-cpu")).unwrap();
        let mut m = manifest();
        m.build_dir = PathBuf::from("engines/fake/0.0.0-cpu");
        m.executable = PathBuf::from("fake-engine");
        assert_eq!(
            m.resolve(library.path()).unwrap_err().code,
            BlockCode::InvalidManifest
        );
    }

    #[test]
    fn only_a_structural_no_blocks_a_start() {
        assert!(RunOn::No {
            reason: "no package for this architecture".into()
        }
        .blocks());
        assert!(!RunOn::Unknown {
            why: "the build could not be asked".into()
        }
        .blocks());
        assert!(!RunOn::Yes.blocks());

        let caps = Capabilities {
            side_inputs: SideInputs::NONE,
            extra_args: ExtraArgs::Refused {
                why: "this control server rewrites its arguments".into(),
            },
            model_formats: FormatSupport::Known {
                formats: vec![ModelFormat::Gguf],
            },
            can_run_on: RunOn::Unknown {
                why: "no probe".into(),
            },
        };
        assert!(matches!(caps.reads(ModelFormat::Gguf), Support::Yes));
        assert!(matches!(
            caps.reads(ModelFormat::BasaltPack),
            Support::No { .. }
        ));
        assert!(!caps.extra_args.accepted());

        let devices = DeviceSet::unknown(Devices::Auto, "the engine picks its own cards");
        assert_eq!(devices.effective_cards(), None);
        assert_eq!(devices.requested, Devices::Auto);
    }

    #[test]
    fn a_launch_spec_must_name_an_absolute_program_inside_the_build_on_the_callers_port() {
        let dir = tempfile::tempdir().unwrap();
        let build_dir = dir.path().join("build");
        std::fs::create_dir_all(&build_dir).unwrap();
        let exe = build_dir.join(if cfg!(windows) {
            "engine.exe"
        } else {
            "engine"
        });
        std::fs::write(&exe, b"not a real program").unwrap();
        let spec = LaunchSpec {
            engine_id: EngineKey::new("fake").unwrap(),
            executable: exe.clone(),
            args: vec!["--port".into(), "12345".into()],
            env: BTreeMap::new(),
            env_clear: false,
            cwd: build_dir.clone(),
            endpoint: Endpoint {
                port: 12345,
                health_path: "/health".into(),
                alias: "m".into(),
            },
            files: vec![SpecFile {
                name: "run.json".into(),
                contents: "{}".into(),
            }],
        };
        let canonical = spec.validate(&build_dir, 12345).unwrap();
        assert_eq!(canonical, exe.canonicalize().unwrap());

        let mut wrong_port = spec.clone();
        wrong_port.endpoint.port = 1;
        assert_eq!(
            wrong_port.validate(&build_dir, 12345).unwrap_err().code,
            BlockCode::InvalidLaunchSpec
        );

        let mut relative = spec.clone();
        relative.executable = PathBuf::from("engine");
        assert_eq!(
            relative.validate(&build_dir, 12345).unwrap_err().code,
            BlockCode::InvalidLaunchSpec
        );

        let mut escaping = spec.clone();
        escaping.executable = dir.path().join("elsewhere");
        std::fs::write(&escaping.executable, b"x").unwrap();
        assert_eq!(
            escaping.validate(&build_dir, 12345).unwrap_err().code,
            BlockCode::ExecutableOutsideBuild
        );

        // One normal component only: a root, a prefix, the current/parent dir, a separator and an
        // empty name are all refused, on every platform.
        for bad in [
            "",
            "/",
            "\\",
            "C:",
            ".",
            "..",
            "a/b",
            "../escape.json",
            "a:b",
            "run.json:evil",
            "x::$DATA",
        ] {
            let mut with_bad_file = spec.clone();
            with_bad_file.files[0].name = bad.into();
            let checked = with_bad_file.validate(&build_dir, 12345);
            assert!(checked.is_err(), "the file name {bad:?} was accepted");
            assert_eq!(checked.unwrap_err().code, BlockCode::InvalidLaunchSpec);
        }

        let mut bad_health = spec;
        bad_health.endpoint.health_path = "health".into();
        assert_eq!(
            bad_health.validate(&build_dir, 12345).unwrap_err().code,
            BlockCode::InvalidLaunchSpec
        );
    }

    #[test]
    fn the_build_and_model_bridges_do_not_change_anything() {
        let installed = InstalledBuild {
            build: crate::types::BuildRef {
                engine: EngineId::Strata,
                version: "0.1.77".into(),
                backend: Backend::Cuda13,
            },
            root: PathBuf::from("/library/engines/strata/0.1.77-cuda13"),
            bin_dir: PathBuf::from("/library/engines/strata/0.1.77-cuda13/bin"),
            server_exe: PathBuf::from("/library/engines/strata/0.1.77-cuda13/bin/strata.exe"),
            mode: crate::types::InstallMode::Downloaded,
            commit: None,
            components: BTreeMap::new(),
        };
        let build = EngineBuild::of(&installed);
        assert_eq!(build.engine_id, EngineKey::from(EngineId::Strata));
        assert_eq!(build.version, installed.build.version);
        assert_eq!(build.executable, installed.server_exe);
        assert_eq!(build.build_dir, installed.root);
        assert_eq!(EngineDescription::of(&build).build_dir, installed.root);

        let model = ModelFiles {
            name: "m".into(),
            shards: vec![
                PathBuf::from("/models/m-00001-of-00002.gguf"),
                PathBuf::from("/models/m-00002-of-00002.gguf"),
            ],
            total_bytes: 42,
            facts: Default::default(),
            companions: vec![PathBuf::from("/models/tokenizer.json")],
        };
        let r = ModelRef::of_model_files(&model, ModelFormat::StrataPack);
        assert_eq!(r.files, model.shards);
        assert_eq!(r.companions, model.companions);
        assert_eq!(r.total_bytes, 42);
        assert_eq!(r.first(), model.shards.first());
    }

    #[test]
    fn one_manifest_round_trips_as_the_documented_json() {
        let mut json = serde_json::to_value(manifest()).unwrap();
        assert_eq!(json["schema"], SCHEMA);
        assert_eq!(json["contract"], "plinth.engine/v1");
        assert_eq!(json["engine_id"], "fake");
        assert_eq!(json["health_path"], "/health");
        assert_eq!(json["accepts_extra_args"], true);
        // Trust is loader state, never file data: it is not serialized and a file that claims
        // `built_in` is still External when it is read.
        assert!(json.get("trust").is_none());
        let mut back: EngineManifest = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(back.trust, ManifestTrust::External);
        assert_eq!(
            check_manifest_here(&back).unwrap_err().code,
            BlockCode::UntrustedManifest
        );
        json["trust"] = serde_json::json!({"kind": "built_in"});
        let claimed: EngineManifest = serde_json::from_value(json).unwrap();
        assert_eq!(claimed.trust, ManifestTrust::External);
        back.trust = ManifestTrust::BuiltIn;
        assert_eq!(back, manifest());
    }

    #[test]
    fn the_read_only_device_query_never_calls_the_probing_one() {
        struct Minimal {
            manifest: EngineManifest,
        }
        impl Engine for Minimal {
            fn manifest(&self) -> &EngineManifest {
                &self.manifest
            }
            fn capabilities(&self, _: &EngineBuild, _: &HardwareFacts) -> Capabilities {
                Capabilities::unknown()
            }
            fn device_set(&self, _: &Prepared, _: &HardwareFacts) -> DeviceSet {
                panic!("the read-only default must not call device_set");
            }
            fn launch(
                &self,
                _: &Prepared,
                _: &Preset,
                _: &HardwareFacts,
                _: u16,
            ) -> ContractResult<LaunchSpec> {
                Err(ContractError::failed("not used in this test"))
            }
            fn health<'a>(&'a self, _: &'a LaunchSpec) -> Fut<'a, Health> {
                Box::pin(async { Health::loading("/health") })
            }
            fn stop(&self, _: &LaunchSpec) -> Option<StopPlan> {
                None
            }
        }

        let engine = Minimal {
            manifest: manifest(),
        };
        let prepared = Prepared {
            build: EngineBuild {
                engine_id: EngineKey::new("fake").unwrap(),
                version: "0".into(),
                backend: Backend::Cpu,
                commit: None,
                build_dir: PathBuf::from("/build"),
                executable: PathBuf::from("/build/engine"),
                toolchain: String::new(),
                arch: String::new(),
            },
            model: ModelRef {
                name: "m".into(),
                format: ModelFormat::Gguf,
                files: Vec::new(),
                companions: Vec::new(),
                total_bytes: 0,
            },
            options: LaunchOptions {
                tuning: crate::types::Tuning {
                    devices: Some(Devices::Auto),
                    ..Default::default()
                },
                ..Default::default()
            },
            artifacts: BTreeMap::new(),
            fingerprint: "f".into(),
        };
        let devices = engine.device_set_readonly(&prepared, &HardwareFacts::default());
        assert_eq!(devices.requested, Devices::Auto);
        assert_eq!(devices.effective, EffectiveDevices::Unknown);
        assert!(devices.why.is_some());
    }
}
