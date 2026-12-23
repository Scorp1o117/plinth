//! Per-model settings kept in the library, next to the model files.
//!
//! One small versioned JSON file per model folder, `<library>/models/<owner>/<repo>/<revision>/plinth.model.json`,
//! holds an entry for every model file in that folder:
//!
//! ```json
//! { "schema": 1,
//!   "models": {
//!     "Qwen3-0.6B-Q8_0.gguf": {
//!       "auto_load": "allow",
//!       "mmproj": { "mode": "auto" },
//!       "profiles": [ { "name": "Long chat", "preset": "long_context", "context": 32768 } ],
//!       "default_profile": "Long chat"
//!     } } }
//! ```
//!
//! * **`auto_load`** (`allow` or `deny`, default `deny`): whether the gateway may start this model when a
//!   request names it, see [`crate::autoload`].
//! * **`mmproj`**: `{"mode": "auto"}` (a `mmproj*.gguf` in the folder is used), `{"mode": "none"}` (vision off) or
//!   `{"mode": "file", "file": "<model id>"}`, a projector anywhere below `<library>/models` (see [`crate::vision`]).
//! * **`profiles`**: named sets of launch options on top of the engine's presets (Balanced, Long context, Low
//!   video memory), including the person's own extra engine arguments (`extra_args`, one element per argument,
//!   issue #74). `default_profile` is the one a plain load or an auto-load uses.
//! * **`basalt_down_experts`** (`as_is`, `q5_1` or `q8_0`): how Basalt's requantize step treats this file's Q5_K down experts when it
//!   converts it for Basalt. `as_is` leaves them as they are (the engine's device-planned MoE tail stays off for those layers); the
//!   other two switch it on and add error. Absent: [`crate::basalt::requant::DEFAULT_DOWN_CHOICE`], which the evidence measured.
//! * **`basalt_mtp`** (`auto`, `off` or `on`): what the Basalt conversion does about the MTP drafter when the GGUF carries a next-token
//!   layer. `auto` (absent) is Plinth's choice: the drafter on the build the step was proven for, and a clear note (with the way to
//!   ask) on the builds that share its converter interface but were not measured here. `off` never makes one; `on` asks for it on those
//!   builds too (with a note saying which build was measured), and a build Plinth has not checked is refused rather than converted
//!   without the drafter that was asked for.
//!
//! Entries are keyed by the file's path relative to the folder that holds this file (for example `Q4/Model.strata`),
//! so files with the same basename in different variant subfolders keep separate settings. An old basename entry
//! (`Model.strata`) still applies while only one listed model file has that basename; when several do, reading the
//! entry is refused with a message naming the candidates instead of assigning it silently to one variant.
//!
//! The file is checked whenever it is read and before it is written: a newer `schema` than this version knows,
//! bad profile names, out-of-range numbers and ids that leave the library are refused with a plain message. An
//! entry that does not pass is reported for that model only (`settings_error`); the other models of the folder,
//! and fields this version does not know, are kept as they are when something is saved. Writes hold a stable
//! path-keyed OS lock in the shared lock folder and the legacy `plinth.model.json.lock` sidecar in that folder for
//! the whole read, change, validation and atomic replace (temporary file and rename), so processes sharing the
//! folder never overwrite each other's snapshot and a folder can be deleted/replaced without stranding a waiter on
//! a removed sidecar file.

use plinth_core::msg::{Code, HasCode};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::library::Library;
use crate::manage::{resolve_model, ManageError};
use crate::types::{EngineId, LaunchOptions, MmprojChoice, PresetId, Tuning};

pub mod shared_binding;

pub const SCHEMA: u32 = 1;
pub const FILE_NAME: &str = "plinth.model.json";
pub const MAX_PROFILES: usize = 32;
/// A name like "long context, 32k, q8 cache, 2 cards" is 38 characters and a model name prefix pushes past 48, so the cap is
/// 96: long enough for a descriptive name, short enough for a picker.
pub const MAX_NAME_CHARS: usize = 96;

/// May the gateway start this model when a request asks for it?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutoLoadPolicy {
    #[default]
    Deny,
    Allow,
}

/// The vision projector of a model.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum MmprojSetting {
    /// Use a projector in the model's folder if there is one.
    #[default]
    Auto,
    /// Vision off.
    #[serde(rename = "none")]
    Off,
    /// A projector file anywhere below `<library>/models`; `file` is its model id (`owner/repo/rev/file.gguf`).
    File { file: String },
}

/// A named set of launch options for one model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchProfile {
    pub name: String,
    #[serde(default = "default_engine")]
    pub engine: EngineId,
    #[serde(default = "default_preset")]
    pub preset: PresetId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_layers: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n_cpu_moe: Option<u32>,
    /// The name clients use in the `model` field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub embedding: bool,
    /// A draft model for speculative decoding: a model id below `<library>/models`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_model: Option<String>,
    /// The PLE table file the person chose (issue #62): a model id below `<library>/models`, read by
    /// Strata's GGUF route as `--ple-gguf` when no shard holds the tensor. A reference like the draft
    /// model: a profile saved for another engine carries it without being refused for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ple_gguf: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mtp: bool,
    /// Engine tuning: cache type, Flash Attention, batch, threads, slots and the Strata-family reserves. Optional fields; an
    /// empty one is Plinth's own default for the engine (see [`Tuning`]). Saved with the profile, so a launch profile with
    /// q8_0 cache and six threads runs exactly that.
    #[serde(default, skip_serializing_if = "Tuning::is_empty")]
    pub tuning: Tuning,
    /// Extra engine arguments (issue #74): one element per argument, appended after everything Plinth passes, never
    /// through a shell. Saved with the profile; the shape rules are checked here and the engine's own rules again when
    /// the profile starts (see [`crate::types::extra_args`]), so a profile saved for one engine and started with
    /// another is refused whole rather than silently stripped.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
}

fn default_engine() -> EngineId {
    EngineId::LlamaCpp
}
fn default_preset() -> PresetId {
    PresetId::Balanced
}

impl LaunchProfile {
    /// A profile with only a name: llama.cpp, Balanced, nothing changed.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            engine: EngineId::LlamaCpp,
            preset: PresetId::Balanced,
            context: None,
            gpu_layers: None,
            n_cpu_moe: None,
            alias: None,
            embedding: false,
            draft_model: None,
            ple_gguf: None,
            mtp: false,
            tuning: Tuning::default(),
            extra_args: Vec::new(),
        }
    }
}

/// Everything saved about one model file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ModelMeta {
    #[serde(default)]
    pub auto_load: AutoLoadPolicy,
    #[serde(default)]
    pub mmproj: MmprojSetting,
    /// The PLE table file the person chose for this model (issue #62): a model id below
    /// `<library>/models`, like the chosen projector. `None` (the default) is the model's own shard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ple_gguf: Option<String>,
    #[serde(default)]
    pub profiles: Vec<LaunchProfile>,
    /// The profile a load without an explicit choice uses. Must be one of `profiles`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_profile: Option<String>,
    /// How Basalt's requantize step treats the Q5_K down experts of this file when it converts it (`as_is`, `q5_1`, `q8_0`). `None`
    /// is the default choice; it decides how good and how big the pack is, never whether the model runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basalt_down_experts: Option<crate::basalt::requant::DownChoice>,
    /// What the Basalt conversion does about the MTP drafter (`auto`, `off`, `on`). `None` is Plinth's `auto`: the drafter on the build
    /// the step was proven for, none on the others unless the person asks (with the note saying so). It decides only whether a pack
    /// made from a GGUF gets a drafter, never whether the model runs; a native `.basalt` pack is run as it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basalt_mtp: Option<crate::basalt::MtpChoice>,
}

fn has_control(s: &str) -> bool {
    s.chars().any(char::is_control)
}

/// A model id (`owner/repo/rev/file.gguf`) that stays inside the models folder.
fn check_id(what: &str, id: &str) -> Result<(), String> {
    let bad = id.is_empty()
        || id.contains("..")
        || id.contains(':')
        || id.contains('\\')
        || id.starts_with('/')
        || has_control(id)
        || !id.to_ascii_lowercase().ends_with(".gguf");
    if bad {
        Err(format!("{what} {id:?} must be a .gguf file inside the library's models folder, given as owner/repo/revision/file.gguf"))
    } else {
        Ok(())
    }
}

/// A draft/drafter file id below `<library>/models`: the same path safety as [`check_id`] without a `.gguf`
/// extension gate, because Strata's structured DFlash2 drafter is a `.pack` (or another explicit existing file).
pub(crate) fn check_draft_id(what: &str, id: &str) -> Result<(), String> {
    let bad = id.is_empty()
        || id.contains("..")
        || id.contains(':')
        || id.contains('\\')
        || id.starts_with('/')
        || has_control(id);
    if bad {
        Err(format!("{what} {id:?} must be a file inside the library's models folder, given as owner/repo/revision/file"))
    } else {
        Ok(())
    }
}

impl ModelMeta {
    /// The rules every saved entry must meet. The message says which one failed.
    pub fn validate(&self) -> Result<(), String> {
        if self.profiles.len() > MAX_PROFILES {
            return Err(format!("a model can have at most {MAX_PROFILES} saved launch profiles"));
        }
        let mut seen: Vec<String> = Vec::new();
        for p in &self.profiles {
            let n = p.name.trim();
            if n.is_empty() || n != p.name || p.name.chars().count() > MAX_NAME_CHARS || has_control(&p.name) {
                return Err(format!("profile name {:?} must be 1 to {MAX_NAME_CHARS} characters, without spaces at the ends or control characters", p.name));
            }
            let lower = n.to_lowercase();
            if seen.contains(&lower) {
                return Err(format!("there are two profiles called {:?}; names must be different", p.name));
            }
            seen.push(lower);
            if let Some(c) = p.context {
                if !(256..=4_194_304).contains(&c) {
                    return Err(format!("profile {:?}: the context must be between 256 and 4194304 tokens", p.name));
                }
            }
            if p.gpu_layers.is_some_and(|n| n > 1000) || p.n_cpu_moe.is_some_and(|n| n > 1000) {
                return Err(format!("profile {:?}: the number of layers is not plausible", p.name));
            }
            if let Some(a) = &p.alias {
                if a.trim().is_empty() || a.chars().count() > 128 || has_control(a) {
                    return Err(format!("profile {:?}: the alias must be 1 to 128 characters without control characters", p.name));
                }
            }
            if let Some(d) = &p.draft_model {
                check_draft_id("the draft model", d)?;
            }
            if let Some(d) = &p.ple_gguf {
                check_id("the PLE table", d)?;
            }
            p.tuning.validate().map_err(|e| format!("profile {:?}: {e}", p.name))?;
            crate::types::validate_extra_args(&p.extra_args).map_err(|e| format!("profile {:?}: {e}", p.name))?;
        }
        if let Some(d) = &self.default_profile {
            if !self.profiles.iter().any(|p| &p.name == d) {
                return Err(format!("the default profile {d:?} does not exist"));
            }
        }
        if let MmprojSetting::File { file } = &self.mmproj {
            check_id("the vision projector", file)?;
        }
        if let Some(f) = &self.ple_gguf {
            check_id("the PLE table", f)?;
        }
        Ok(())
    }

    pub fn profile(&self, name: &str) -> Option<&LaunchProfile> {
        self.profiles.iter().find(|p| p.name == name).or_else(|| {
            // Use the same case folding as `validate`'s duplicate check: a name the rules accept as
            // distinct must not be unreachable, and a case variant must resolve to the saved spelling.
            let lower = name.to_lowercase();
            self.profiles.iter().find(|p| p.name.to_lowercase() == lower)
        })
    }

    /// The profile a load uses when none is named.
    pub fn selected_default(&self) -> Option<&LaunchProfile> {
        self.default_profile.as_deref().and_then(|n| self.profile(n))
    }
}

/// The file as stored. Entries stay raw JSON so that one bad entry, or a field a newer version added, does not
/// get lost when another entry is saved.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct FolderFile {
    schema: u32,
    #[serde(default)]
    models: BTreeMap<String, Value>,
}

/// Reads and validates the entry of one model file. `Err` carries the sentence for that model.
fn read_folder(dir: &Path) -> Result<FolderFile, String> {
    let p = dir.join(FILE_NAME);
    match std::fs::metadata(&p) {
        Ok(meta) if !meta.is_file() => {
            return Err(format!("{} is not a regular file", p.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Missing public settings are only plain defaults when there is no pending
            // shared-binding recovery. An interrupted publication leaves the displaced
            // original in a recovery folder; refuse instead of launching with defaults.
            shared_binding::check_pending_bindings(dir)?;
            return Ok(FolderFile { schema: SCHEMA, models: BTreeMap::new() });
        }
        Err(e) => return Err(format!("{} cannot be read: {e}", p.display())),
    }
    let bytes = match std::fs::read(&p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            shared_binding::check_pending_bindings(dir)?;
            return Ok(FolderFile { schema: SCHEMA, models: BTreeMap::new() });
        }
        Err(e) => return Err(format!("{} cannot be read: {e}", p.display())),
    };
    parse_folder_bytes(&p, &bytes)
}

fn parse_folder_bytes(p: &Path, bytes: &[u8]) -> Result<FolderFile, String> {
    let f: FolderFile = serde_json::from_slice(bytes).map_err(|e| format!("{} is not valid: {e}", p.display()))?;
    if f.schema == 0 || f.schema > SCHEMA {
        return Err(format!(
            "{} has format version {}, this version of Plinth reads up to {SCHEMA}; update Plinth or move the file away",
            p.display(),
            f.schema
        ));
    }
    Ok(f)
}

fn meta_from_value(v: &Value, file: &str, dir: &Path) -> Result<ModelMeta, String> {
    let m: ModelMeta = serde_json::from_value(v.clone()).map_err(|e| format!("the saved settings of {file} in {} are not valid: {e}", dir.join(FILE_NAME).display()))?;
    m.validate().map_err(|e| format!("the saved settings of {file} are not valid: {e}"))?;
    Ok(m)
}

fn entry_of(f: &FolderFile, file: &str, dir: &Path) -> Result<ModelMeta, String> {
    match f.models.get(file) {
        None => Ok(ModelMeta::default()),
        Some(v) => meta_from_value(v, file, dir),
    }
}

fn is_metadata_file(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf") || e.eq_ignore_ascii_case("strata") || e.eq_ignore_ascii_case("basalt") || e.eq_ignore_ascii_case("ninfer"))
}

/// Find the stored entry for `rel`, the file's path inside the settings folder. The canonical key is that full path.
/// An old basename entry still applies when exactly one listed model file has that basename; a basename shared by
/// several nested files is refused explicitly, naming the candidates, never assigned to one of them. A root-level
/// file's canonical key equals its basename, so an exact root entry owns that key and a nested file never borrows it.
fn lookup_entry(f: &FolderFile, dir: &Path, rel: &str) -> Result<Option<(String, Value)>, String> {
    if let Some(v) = f.models.get(rel) {
        return Ok(Some((rel.to_string(), v.clone())));
    }
    if !rel.contains('/') {
        return Ok(None);
    }
    let base = rel.rsplit('/').next().unwrap_or(rel);
    let Some(v) = f.models.get(base) else { return Ok(None) };
    let mut owners: Vec<String> = plinth_runtime::library::folder_files(dir)
        .into_iter()
        .map(|f| f.path)
        .filter(|p| p.rsplit('/').next() == Some(base) && is_metadata_file(p))
        .collect();
    owners.sort();
    owners.dedup();
    if owners.len() == 1 && owners[0] == rel {
        return Ok(Some((base.to_string(), v.clone())));
    }
    if owners.iter().any(|p| !p.contains('/')) {
        return Ok(None);
    }
    if !owners.iter().any(|p| p == rel) {
        return Ok(None);
    }
    Err(format!(
        "the saved settings entry {base:?} in {} is shared by {}; rename it to the full relative path inside the model folder (for example {rel:?}) so each variant keeps its own settings",
        dir.join(FILE_NAME).display(),
        owners.join(", ")
    ))
}

/// Prepare an already-read folder file for another lookup in the same folder.
pub(crate) fn read_folder_file(dir: &Path) -> Result<FolderFile, String> {
    read_folder(dir)
}

/// Parse and validate the effective entry for `rel` inside `dir` (canonical path key, else an unambiguous legacy
/// basename). An ambiguous legacy basename is an error, so the model uses defaults and reports it instead of silently
/// borrowing another variant's profiles.
pub(crate) fn entry_for_rel(folder: &FolderFile, dir: &Path, rel: &str) -> Result<ModelMeta, String> {
    match lookup_entry(folder, dir, rel)? {
        Some((key, v)) => meta_from_value(&v, &key, dir),
        None => Ok(ModelMeta::default()),
    }
}

/// Settings of every stored entry in `dir`, keyed exactly as stored. For callers that only have a raw entry name
/// (Basalt conversion choices); model settings use [`entry_for_rel`].
pub(crate) fn read_dir_entries(dir: &Path) -> BTreeMap<String, Result<ModelMeta, String>> {
    if !dir.join(FILE_NAME).is_file() {
        return BTreeMap::new();
    }
    match read_folder(dir) {
        Ok(f) => f.models.keys().map(|k| (k.clone(), entry_of(&f, k, dir))).collect(),
        Err(e) => BTreeMap::from([("*".to_string(), Err(e))]),
    }
}

/// The cross-process write lock of one folder's `plinth.model.json`. The stable path-keyed lock in the shared
/// lock folder is acquired before the legacy sidecar and held for the whole settings operation, so delete/replace
/// and binding writes serialize across threads and processes even when the model folder is removed and recreated.
struct SettingsWriteLock {
    _inner: plinth_runtime::library::settings_lock::FolderSettingsLock,
}

impl SettingsWriteLock {
    fn acquire(dir: &Path) -> Result<Self, ManageError> {
        plinth_runtime::library::settings_lock::FolderSettingsLock::acquire(dir)
            .map(|inner| Self { _inner: inner })
            .map_err(|e| {
                let status = if e.is_io() { 500 } else { 409 };
                ManageError::new(status, Code::SettingsNotSaved, e.message())
            })
    }
}

fn write_atomic(dir: &Path, f: &FolderFile) -> Result<(), String> {
    let target = dir.join(FILE_NAME);
    let tmp = dir.join(format!("{FILE_NAME}.tmp"));
    let bytes = serde_json::to_vec_pretty(f).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, bytes).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", target.display())
    })
}

fn invalid(msg: String) -> ManageError {
    ManageError::new(422, Code::InvalidModelSettings, msg)
}

/// Reads and changes the saved settings of the models in a library.
#[derive(Clone)]
pub struct ModelStore {
    lib: Library,
}

impl ModelStore {
    pub fn new(lib: &Library) -> Self {
        Self { lib: lib.clone() }
    }

    fn locate(&self, id: &str) -> Result<(PathBuf, String), ManageError> {
        // The file must be there (a source the user moved away is refused), but the settings are saved in the model's own
        // folder: a model imported from another volume keeps its bytes on that volume, not here.
        resolve_model(&self.lib, id)?;
        let (dir, rel) = crate::manage::model_folder(&self.lib, id);
        Ok((dir, rel))
    }

    /// The settings of a model; the defaults (`deny`, automatic projector, no profiles) when nothing was saved.
    /// Missing public settings with a pending shared-binding recovery marker are refused with the recovery path
    /// instead of returning defaults; nothing is restored, moved or deleted.
    pub fn get(&self, id: &str) -> Result<ModelMeta, ManageError> {
        self.get_with_entry_check(id, |_| Ok(()))
    }

    /// Inspect only the effective entry, from the same snapshot that will be validated. Migration
    /// needs to distinguish an unsafe saved reference from settings it can safely default.
    pub(crate) fn get_with_entry_check(
        &self,
        id: &str,
        check: impl FnOnce(&Value) -> Result<(), ManageError>,
    ) -> Result<ModelMeta, ManageError> {
        let (dir, rel) = self.locate(id)?;
        let folder = read_folder(&dir).map_err(invalid)?;
        let Some((key, value)) = lookup_entry(&folder, &dir, &rel).map_err(invalid)? else {
            return Ok(ModelMeta::default());
        };
        check(&value)?;
        meta_from_value(&value, &key, &dir).map_err(invalid)
    }

    /// Changes one model's settings: `f` edits a copy, the result is validated, then saved. Nothing is written
    /// when `f` or the validation fails. The canonical key is the file's full path inside the settings folder; an
    /// unambiguous old basename entry is moved to that key on the first save.
    pub fn update<R>(&self, id: &str, f: impl FnOnce(&mut ModelMeta) -> Result<R, ManageError>) -> Result<R, ManageError> {
        let (dir, rel) = self.locate(id)?;
        let _lock = SettingsWriteLock::acquire(&dir)?;
        if let Err(detail) = shared_binding::check_pending_bindings(&dir) {
            return Err(invalid(detail));
        }
        let mut folder = read_folder(&dir).map_err(invalid)?;
        let loaded = lookup_entry(&folder, &dir, &rel).map_err(invalid)?;
        let mut meta = match loaded.as_ref() {
            Some((key, v)) => meta_from_value(v, key, &dir).map_err(invalid)?,
            None => ModelMeta::default(),
        };
        let out = f(&mut meta)?;
        meta.validate().map_err(invalid)?;
        let v = serde_json::to_value(&meta).map_err(|e| invalid(e.to_string()))?;
        let old_key = loaded.map(|(key, _)| key);
        if let Some(key) = old_key.as_deref().filter(|key| *key != rel) {
            folder.models.remove(key);
        }
        if meta == ModelMeta::default() {
            folder.models.remove(&rel);
        } else {
            folder.models.insert(rel, v);
        }
        folder.schema = SCHEMA;
        if folder.models.is_empty() && !dir.join(FILE_NAME).is_file() {
            return Ok(out);
        }
        write_atomic(&dir, &folder).map_err(|e| ManageError::new(500, Code::SettingsNotSaved, e))?;
        Ok(out)
    }

    pub fn set_auto_load(&self, id: &str, policy: AutoLoadPolicy) -> Result<ModelMeta, ManageError> {
        self.update(id, |m| {
            m.auto_load = policy;
            Ok(m.clone())
        })
    }

    pub fn set_mmproj(&self, id: &str, setting: MmprojSetting) -> Result<ModelMeta, ManageError> {
        if let MmprojSetting::File { file } = &setting {
            // the file must exist now (a later deletion only makes the launch run without vision, with a warning)
            resolve_model_file(&self.lib, file).map_err(|m| ManageError::new(404, Code::MmprojNotFound, m))?;
        }
        self.update(id, |m| {
            m.mmproj = setting;
            Ok(m.clone())
        })
    }

    /// Sets (or clears, with `None`) the PLE table file the person chose for this model (issue #62):
    /// a model id below `<library>/models`. The file must exist now and really hold the PLE tensor;
    /// `None` restores the model's own shard.
    pub fn set_ple_gguf(&self, id: &str, file: Option<&str>) -> Result<ModelMeta, ManageError> {
        self.set_ple_gguf_with_model_path(id, file, None)
    }

    /// [`set_ple_gguf`](Self::set_ple_gguf) with the exact model path the row resolves to when it is a verified
    /// mixed-split source alias (the desktop library resolver supplies it; ordinary callers keep `None`).
    pub fn set_ple_gguf_with_model_path(&self, id: &str, file: Option<&str>, model_path: Option<&Path>) -> Result<ModelMeta, ManageError> {
        if let Some(f) = file {
            let path = resolve_model_file(&self.lib, f).map_err(|m| ManageError::new(404, Code::MmprojNotFound, m))?;
            validate_ple_choice(&self.lib, id, &path, model_path).map_err(|e| manage_ple_choice_error(e))?;
        }
        self.update(id, |m| {
            m.ple_gguf = file.map(str::to_string);
            Ok(m.clone())
        })
    }

    /// Adds a profile, or replaces the one with the same name.
    pub fn save_profile(&self, id: &str, profile: LaunchProfile) -> Result<ModelMeta, ManageError> {
        self.update(id, |m| {
            match m.profiles.iter_mut().find(|p| p.name == profile.name) {
                Some(slot) => *slot = profile,
                None => m.profiles.push(profile),
            }
            Ok(m.clone())
        })
    }

    pub fn delete_profile(&self, id: &str, name: &str) -> Result<ModelMeta, ManageError> {
        self.update(id, |m| {
            let before = m.profiles.len();
            m.profiles.retain(|p| p.name != name);
            if m.profiles.len() == before {
                return Err(ManageError::new(404, Code::ProfileNotFound, format!("this model has no profile {name:?}")).with("name", name.to_string()));
            }
            if m.default_profile.as_deref() == Some(name) {
                m.default_profile = None;
            }
            Ok(m.clone())
        })
    }

    /// `None` goes back to the plain defaults.
    pub fn set_default_profile(&self, id: &str, name: Option<&str>) -> Result<ModelMeta, ManageError> {
        self.update(id, |m| {
            if let Some(n) = name {
                if m.profile(n).is_none() {
                    return Err(ManageError::new(404, Code::ProfileNotFound, format!("this model has no profile {n:?}")).with("name", n.to_string()));
                }
                m.default_profile = m.profile(n).map(|p| p.name.clone());
            } else {
                m.default_profile = None;
            }
            Ok(m.clone())
        })
    }
}

/// A `.gguf` file below `<library>/models` by id (projectors and llama.cpp draft models).
pub fn resolve_model_file(lib: &Library, id: &str) -> Result<PathBuf, String> {
    check_id("the file", id)?;
    resolve_model(lib, id).map_err(|e| e.message)
}

/// An explicit drafter file below `<library>/models` by id: the same safe resolution without a `.gguf` extension gate,
/// so a Strata DFlash2 `.pack` (or another explicit existing drafter) resolves for a regular profile or launch file.
pub fn resolve_draft_file(lib: &Library, id: &str) -> Result<PathBuf, String> {
    check_draft_id("the draft model", id)?;
    crate::manage::resolve_library_file(lib, id).map_err(|e| e.message)
}

/// The vision choice a model's own settings save, as the launch options carry it (`None` = automatic). The
/// file a saved choice names is resolved like [`resolve_model_file`]; a file that is gone is still passed on
/// as the choice it was, so the plan warns and the model runs text-only instead of silently switching files.
/// This is the one translation every launch path reads: the CLI's `run`, the app's start and an instance start.
pub fn vision_choice(lib: &Library, id: &str) -> Result<Option<MmprojChoice>, ManageError> {
    Ok(vision_choice_from(lib, &ModelStore::new(lib).get(id)?.mmproj))
}

/// [`vision_choice`] for settings already read.
fn vision_choice_from(lib: &Library, setting: &MmprojSetting) -> Option<MmprojChoice> {
    match setting {
        MmprojSetting::Auto => None,
        MmprojSetting::Off => Some(MmprojChoice::Off),
        MmprojSetting::File { file } => Some(MmprojChoice::File(resolve_model_file(lib, file).unwrap_or_else(|_| lib.root().join("models").join(file)))),
    }
}

/// What a load will run: engine, preset and options, from a profile or the defaults.
#[derive(Debug, Clone)]
pub struct ResolvedLaunch {
    pub model_path: PathBuf,
    pub engine: EngineId,
    pub preset: PresetId,
    pub options: LaunchOptions,
    /// The profile used, when one was.
    pub profile: Option<String>,
    /// The draft model the saved profile names, as the model id below `<library>/models` it was saved as. It is deliberately not
    /// looked up here: whether it is read at all depends on the engine that starts, so a config may name a draft for llama.cpp and be
    /// started with an engine that takes none (and a draft file that is gone must not refuse that engine). [`resolve_draft`] turns the
    /// reference into a file for the engine that reads one.
    pub draft: Option<String>,
    /// The PLE table the chosen profile names, as a model id below `<library>/models` (issue #62),
    /// resolved like [`ResolvedLaunch::draft`]: looked up only for an engine that reads one.
    pub ple: Option<String>,
}

/// Works out the launch for `id`: the named profile, else the model's per-model launch file, else the
/// model's default profile, else llama.cpp with the Balanced preset. The vision setting of the model is applied
/// either way. `embedding` forces an embeddings launch.
pub fn resolve_launch(lib: &Library, id: &str, profile: Option<&str>, embedding: bool) -> Result<ResolvedLaunch, ManageError> {
    resolve_launch_with_params(lib, id, profile, embedding, None)
}

/// [`resolve_launch`] with the per-model launch file's folder given. `None` is the Plinth data folder's
/// `params` (production); tests and the CLI pass their own folder so a test never reads the person's files.
pub fn resolve_launch_with_params(lib: &Library, id: &str, profile: Option<&str>, embedding: bool, params_root: Option<&Path>) -> Result<ResolvedLaunch, ManageError> {
    let store = ModelStore::new(lib);
    let model_path = resolve_model(lib, id)?;
    let meta = store.get(id)?;
    // A named profile is an explicit choice and wins. Without one, the model's own launch file drives the
    // launch when it is there (issue #219); a file that cannot be used refuses the start instead of silently
    // falling back to different options.
    let from_file = match profile {
        Some(_) => None,
        None => {
            let files = match params_root {
                Some(root) => crate::launchfile::LaunchFiles::new(root),
                None => crate::launchfile::LaunchFiles::default_root().map_err(|e| ManageError::new(500, Code::ParamsFileUnwritable, e))?,
            };
            match files.read(id) {
                Ok(loaded) => loaded.map(|l| l.file.to_profile()),
                Err(e) => {
                    let (code, detail) = crate::launchfile::coded(e);
                    return Err(ManageError::new(if code == Code::ParamsFileConflict { 409 } else { 422 }, code, detail).with("path", files.path_for(id).map(|p| p.display().to_string()).unwrap_or_default()));
                }
            }
        }
    };
    let used_file = from_file.is_some();
    let chosen: Option<LaunchProfile> = match (profile, from_file) {
        (Some(n), _) => Some(
            meta.profile(n)
                .cloned()
                .ok_or_else(|| ManageError::new(404, Code::ProfileNotFound, format!("this model has no profile {n:?}")).with("name", n.to_string()))?,
        ),
        (None, Some(p)) => Some(p),
        (None, None) => meta.selected_default().cloned(),
    };
    Ok(launch_from_selection(lib, model_path, &meta, chosen.as_ref(), used_file, embedding))
}

/// Build options from one validated snapshot. Migration must not reopen a launch file in
/// the process-wide data directory or fill its omitted fields from a different profile.
pub(crate) fn launch_from_selection(
    lib: &Library,
    model_path: PathBuf,
    meta: &ModelMeta,
    chosen: Option<&LaunchProfile>,
    used_file: bool,
    embedding: bool,
) -> ResolvedLaunch {
    let mut o = LaunchOptions::default();
    let mut draft = None;
    let mut ple = None;
    let (engine, preset) = match chosen {
        Some(p) => {
            o.alias = p.alias.clone();
            o.context = p.context;
            o.gpu_layers = p.gpu_layers;
            o.n_cpu_moe = p.n_cpu_moe;
            o.embedding = p.embedding;
            o.mtp = p.mtp;
            o.tuning = p.tuning.clone();
            o.extra_args = p.extra_args.clone();
            // a reference, not a file: resolved only for an engine that reads a draft model (see `resolve_draft`)
            draft = p.draft_model.clone();
            ple = p.ple_gguf.clone();
            (p.engine, p.preset)
        }
        None => (EngineId::for_native_pack(&model_path).unwrap_or(EngineId::LlamaCpp), PresetId::Balanced),
    };
    if embedding {
        o.embedding = true;
    }
    // the model's vision choice, resolved exactly as the CLI's `run` and an instance start resolve it
    o.mmproj = vision_choice_from(lib, &meta.mmproj);
    // The profile a launch used, for the screens: the saved profile's name, or the per-model file's own marker,
    // so a launch from the file is never shown as "no profile" and never has its engine re-chosen.
    let used = if used_file { Some(PARAMS_FILE_PROFILE.to_string()) } else { chosen.map(|p| p.name.clone()) };
    ResolvedLaunch { model_path, engine, preset, options: o, profile: used, draft, ple }
}

/// The name a launch that read the model's own launch file reports (`ResolvedLaunch::profile`). It is not a
/// saved profile name, so no `POST /models/profiles` call can collide with it.
pub const PARAMS_FILE_PROFILE: &str = "params-file";

/// The draft model to start with, from its saved reference: a file below the library's models, looked up only for an engine whose side
/// inputs include a draft model ([`crate::adapter::SideInputs::draft`]). For every other engine the reference is dropped without a
/// lookup: the saved config stays valid when the draft file is gone, and an engine that never reads it starts anyway. A draft the
/// engine would read and that is missing is the 404 `draft_not_found` it always was.
pub fn resolve_draft(lib: &Library, draft: Option<&str>, side: crate::adapter::SideInputs) -> Result<Option<PathBuf>, ManageError> {
    if !side.draft {
        return Ok(None);
    }
    let Some(id) = draft else { return Ok(None) };
    resolve_model_file(lib, id).map(Some).map_err(|m| ManageError::new(404, Code::DraftNotFound, m))
}

/// The draft model a launch reads (issue #163): the file a saved profile names (as [`resolve_draft`]), or, when it names
/// none and drafting is not explicitly off, the MTP draft layer beside the model file
/// ([`crate::draft::sibling`]). `Auto` (unset) is Plinth's default: a family that carries a draft file drafts with it,
/// and a family that does not simply starts without one — never an error, and never silently forced off.
///
/// Only an engine whose side inputs include a draft model ([`crate::adapter::SideInputs::draft`]) resolves one: a
/// file saved for llama.cpp does not refuse a Strata start, and a Strata model never pairs a GGUF draft.
pub fn resolve_draft_with(
    lib: &Library,
    draft: Option<&str>,
    side: crate::adapter::SideInputs,
    model_path: &Path,
    drafting: Option<crate::types::Drafting>,
) -> Result<Option<PathBuf>, ManageError> {
    if !side.draft {
        return Ok(None);
    }
    if drafting == Some(crate::types::Drafting::Off) {
        return Ok(None);
    }
    if draft.is_some() {
        return resolve_draft(lib, draft, side);
    }
    Ok(crate::draft::sibling(model_path))
}

fn validate_ple_choice(lib: &Library, model_id: &str, path: &Path, model_path: Option<&Path>) -> crate::Result<PathBuf> {
    let owner = model_path.map(Path::to_path_buf).or_else(|| resolve_model(lib, model_id).ok());
    match owner {
        Some(owner) if owner.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")) => {
            match crate::qwen4::open_gguf_with_ple(&owner, Some(path)) {
                Ok(model) => crate::qwen4::validate_ple_choice_for_model(&model, path),
                // Keep the old test fixtures whose owner is not even a GGUF header: only the chosen table's own
                // structure can be checked there. A real GGUF that is missing a proven last piece or has a broken
                // selected table is refused with its own code and reason above, never silently falls back.
                Err(crate::Error::NotGguf { .. }) => crate::qwen4::validate_ple_file(path),
                Err(e) => Err(e),
            }
        }
        _ => crate::qwen4::validate_ple_file(path),
    }
}

fn manage_ple_choice_error(e: crate::Error) -> ManageError {
    let coded = e.coded();
    let mut m = ManageError::new(400, coded.code, coded.english());
    if !coded.params.is_empty() {
        m.params = coded.params;
    }
    m
}

/// Resolves a value sent by the desktop's PLE picker to the library file id the settings store keeps: a library id
/// is kept as it is, while an absolute path is looked up among the library's model files and referenced imports.
/// A file outside the library is refused (never copied, renamed or moved) with the path and library root named.
pub fn ple_setting_file_id(lib: &Library, value: &str) -> Result<String, ManageError> {
    let path = Path::new(value);
    if path.is_absolute() {
        if let Some(id) = crate::manage::model_id_of_file(lib, path) {
            return Ok(id);
        }
        let mut m = ManageError::new(
            400,
            Code::StrataPleOutsideLibrary,
            format!("{} is not a file in the model library; Plinth did not copy or move it. Add it to the library (or use the CLI with --ple-gguf for a one-off run) and choose it again.", path.display()),
        );
        m.params.insert("file".into(), value.into());
        m.params.insert("root".into(), lib.root().display().to_string().into());
        return Err(m);
    }
    Ok(value.to_string())
}

/// The PLE table file a launch uses (issue #62) for `model_id`: the model's own chosen file
/// (`meta.ple_gguf`), else the profile's, looked up only for an engine whose side inputs include a
/// PLE table ([`crate::adapter::SideInputs::ple`]). For every other engine the reference is dropped
/// without a lookup, exactly like the draft model. The file is validated in the context of the owning
/// model (its own weight-carrying shards are allowed, external files stay table-only); a chosen file
/// that is gone, conflicts with the model's own PLE part or no longer holds a usable table is refused
/// with the PLE message instead of being passed to the engine unchecked.
pub fn resolve_ple(lib: &Library, model_id: &str, meta: &ModelMeta, ple: Option<&str>, side: crate::adapter::SideInputs) -> Result<Option<PathBuf>, ManageError> {
    resolve_ple_with_model_path(lib, model_id, meta, ple, side, None)
}

/// [`resolve_ple`] with the exact model path the selected library row resolves to (for a
/// verified #364 mixed-split source alias the caller supplies it; ordinary callers keep `None`).
/// The row id remains the saved identity; the explicit path is used only to prove the chosen PLE
/// table against the owning model's present shards, and is never stored or guessed by name.
pub fn resolve_ple_with_model_path(lib: &Library, model_id: &str, meta: &ModelMeta, ple: Option<&str>, side: crate::adapter::SideInputs, model_path: Option<&Path>) -> Result<Option<PathBuf>, ManageError> {
    if !side.ple {
        return Ok(None);
    }
    let Some(id) = meta.ple_gguf.as_deref().or(ple) else { return Ok(None) };
    let path = resolve_model_file(lib, id).map_err(|m| {
        let mut e = ManageError::new(404, Code::StrataNoPleSource, m);
        e.params.insert("model".into(), model_id.into());
        e.params.insert("tensor".into(), crate::qwen4::PLE_TENSOR.into());
        e.params.insert("file".into(), id.into());
        e.params.insert("renamed".into(), "".into());
        e
    })?;
    validate_ple_choice(lib, model_id, &path, model_path).map(Some).map_err(manage_ple_choice_error)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    fn lib_with(files: &[&str]) -> (tempfile::TempDir, Library) {
        let d = tempfile::tempdir().unwrap();
        for p in files {
            let f = d.path().join("models").join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        let lib = Library::new(d.path());
        (d, lib)
    }

    const M: &str = "o/r/main/m-Q4_K_M.gguf";

    #[test]
    fn the_per_model_launch_file_drives_a_launch_and_a_named_profile_still_wins() {
        let (d, lib) = lib_with(&[M]);
        let params = tempfile::tempdir().unwrap();
        let files = crate::launchfile::LaunchFiles::new(params.path());
        let mut f = crate::launchfile::LaunchFile::new(M, EngineId::LlamaCpp);
        f.context = Some(16384);
        f.gpu_layers = Some(7);
        f.tuning = Tuning { threads: Some(3), cache_type: Some(crate::types::CacheType::Q8_0), ..Tuning::default() };
        f.extra_args = vec!["--temp".into(), "0.4".into()];
        files.write(M, &f, None, false).unwrap();

        let l = resolve_launch_with_params(&lib, M, None, false, Some(params.path())).unwrap();
        assert_eq!(l.engine, EngineId::LlamaCpp);
        assert_eq!(l.options.context, Some(16384));
        assert_eq!(l.options.gpu_layers, Some(7));
        assert_eq!(l.options.tuning.threads, Some(3));
        assert_eq!(l.options.tuning.cache_type, Some(crate::types::CacheType::Q8_0));
        assert_eq!(l.options.extra_args, ["--temp", "0.4"]);
        assert_eq!(l.profile.as_deref(), Some(PARAMS_FILE_PROFILE));

        // a saved profile is an explicit choice: it wins over the file
        let s = ModelStore::new(&lib);
        let mut p = LaunchProfile::new("Long chat");
        p.context = Some(4096);
        s.save_profile(M, p).unwrap();
        s.set_default_profile(M, Some("Long chat")).unwrap();
        let named = resolve_launch_with_params(&lib, M, Some("Long chat"), false, Some(params.path())).unwrap();
        assert_eq!(named.options.context, Some(4096));
        assert_eq!(named.profile.as_deref(), Some("Long chat"));

        // without a file the model's default profile is used, as before
        std::fs::remove_file(files.path_for(M).unwrap()).unwrap();
        let plain = resolve_launch_with_params(&lib, M, None, false, Some(params.path())).unwrap();
        assert_eq!(plain.options.context, Some(4096));
        assert_eq!(plain.profile.as_deref(), Some("Long chat"));
    }

    #[test]
    fn a_launch_file_that_cannot_be_used_refuses_the_start_and_names_the_file() {
        let (d, lib) = lib_with(&[M]);
        let _ = d;
        let params = tempfile::tempdir().unwrap();
        let files = crate::launchfile::LaunchFiles::new(params.path());
        let p = files.path_for(M).unwrap();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, format!(r#"{{"schemaVersion": 1, "model": "{M}", "context": 9}}"#)).unwrap();
        let e = resolve_launch_with_params(&lib, M, None, false, Some(params.path())).unwrap_err();
        assert_eq!(e.code, "params_file_invalid", "{e:?}");
        assert!(e.message.contains("context"), "{}", e.message);
    }

    #[test]
    fn a_chosen_ple_table_is_validated_saved_and_resolved_for_strata_only() {
        // a real table-only GGUF holding the PLE tensor (Q8_0 [128, 2]), and one without it
        let ple_bytes = crate::gguf::testutil::Builder::new()
            .tensor_typed("per_layer_token_embd.weight", &[128, 2], 8, 0)
            .data(128 / 32 * 34 * 2)
            .build();
        let plain_bytes = crate::gguf::testutil::Builder::new().str("general.architecture", "llama").tensor("t").build();
        let ple_id = "o/shared/main/PLE-Q4.gguf";
        let bad_id = "o/shared/main/not-ple.gguf";
        let (d, lib) = lib_with(&[M]);
        for (p, bytes) in [(ple_id, &ple_bytes), (bad_id, &plain_bytes)] {
            let f = d.path().join("models").join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, bytes).unwrap();
        }
        let s = ModelStore::new(&lib);
        // a file without the tensor is refused, and nothing is saved (issue #62)
        let e = s.set_ple_gguf(M, Some(bad_id)).unwrap_err();
        assert_eq!(e.code, "strata_no_ple_source", "{e:?}");
        assert!(s.get(M).unwrap().ple_gguf.is_none());
        // a file that holds it saves, and resolves for Strata only
        s.set_ple_gguf(M, Some(ple_id)).unwrap();
        let meta = s.get(M).unwrap();
        assert_eq!(meta.ple_gguf.as_deref(), Some(ple_id));
        let strata = crate::adapter::SideInputs::for_engine(EngineId::Strata);
        let got = resolve_ple(&lib, M, &meta, None, strata).unwrap().unwrap();
        assert!(got.ends_with("PLE-Q4.gguf") && got.is_absolute(), "{got:?}");
        // llama.cpp reads no PLE table: the choice is dropped without a lookup
        assert_eq!(resolve_ple(&lib, M, &meta, None, crate::adapter::SideInputs::NONE).unwrap(), None);
        // clearing restores the model's own shard
        s.set_ple_gguf(M, None).unwrap();
        assert!(s.get(M).unwrap().ple_gguf.is_none());
        // a profile's choice resolves when the model has none of its own
        let mut p = LaunchProfile::new("Strata");
        p.ple_gguf = Some(ple_id.into());
        s.save_profile(M, p).unwrap();
        let l = resolve_launch(&lib, M, Some("Strata"), false).unwrap();
        assert_eq!(l.ple.as_deref(), Some(ple_id));
        let meta = s.get(M).unwrap();
        assert!(resolve_ple(&lib, M, &meta, l.ple.as_deref(), strata).unwrap().is_some());
        // a bad profile value is refused whole
        let mut bad = LaunchProfile::new("bad");
        bad.ple_gguf = Some("../escape.gguf".into());
        assert!(s.save_profile(M, bad).is_err());
    }

    const PLE_NE0: u64 = 128;
    const PLE_ROWS: u64 = 32;

    fn write_model_file(lib: &Library, id: &str, bytes: &[u8]) -> PathBuf {
        let path = lib.root().join("models").join(id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn model_with_ple_bytes(ordinary: &str, fill: u8) -> Vec<u8> {
        let table = (PLE_NE0 / 32 * 34 * PLE_ROWS) as usize;
        let ordinary_bytes = 4 * 4 * 4;
        let mut bytes = crate::gguf::testutil::Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.embedding_length_per_layer_input", PLE_NE0 as u32)
            .u32_array("qwen4exp.ple.head_offsets", &[0, 10, 20])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[10, 10, 10])
            .tensor_typed(ordinary, &[4, 4], 0, 0)
            .tensor_typed(crate::qwen4::PLE_TENSOR, &[PLE_NE0, PLE_ROWS], 8, ordinary_bytes as u64)
            .data(ordinary_bytes + table)
            .build();
        if let Some(last) = bytes.last_mut() {
            *last ^= fill;
        }
        bytes
    }

    fn model_without_ple_bytes() -> Vec<u8> {
        crate::gguf::testutil::Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.embedding_length_per_layer_input", PLE_NE0 as u32)
            .u32_array("qwen4exp.ple.head_offsets", &[0])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[2])
            .tensor("blk.0.attn_q.weight")
            .build()
    }

    fn standalone_ple_bytes(fill: u8) -> Vec<u8> {
        let table = (PLE_NE0 / 32 * 34 * PLE_ROWS) as usize;
        let mut bytes = crate::gguf::testutil::Builder::new()
            .tensor_typed(crate::qwen4::PLE_TENSOR, &[PLE_NE0, PLE_ROWS], 8, 0)
            .data(table)
            .build();
        if let Some(last) = bytes.last_mut() {
            *last ^= fill;
        }
        bytes
    }

    fn write_saved_ple(lib: &Library, folder: &str, file: &str, ple: &str) {
        let dir = lib.root().join("models").join(folder);
        std::fs::write(dir.join(FILE_NAME), serde_json::json!({"schema": 1, "models": {file: {"ple_gguf": ple}}}).to_string()).unwrap();
    }

    #[test]
    fn a_models_own_weight_carrying_ple_shard_saves_and_resolves_but_external_copies_stay_table_only() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let strata = crate::adapter::SideInputs::for_engine(EngineId::Strata);
        let owner_id = "o/r/main/model.gguf";
        let owner_path = write_model_file(&lib, owner_id, &model_with_ple_bytes("blk.0.attn_q.weight", 1));
        let alias_id = "o/alias/main/model-alias.gguf";
        let alias_path = lib.root().join("models").join(alias_id);
        std::fs::create_dir_all(alias_path.parent().unwrap()).unwrap();
        std::fs::hard_link(&owner_path, &alias_path).unwrap();
        let copy_id = "o/copy/main/model.gguf";
        write_model_file(&lib, copy_id, &model_with_ple_bytes("blk.0.attn_q.weight", 1));
        let other_id = "o/other/main/other.gguf";
        write_model_file(&lib, other_id, &model_with_ple_bytes("blk.0.attn_q.weight", 2));
        let plain_id = "o/plain/main/model.gguf";
        write_model_file(&lib, plain_id, &model_without_ple_bytes());
        let ple_id = "o/shared/main/PLE.gguf";
        let ple_path = write_model_file(&lib, ple_id, &standalone_ple_bytes(1));
        let s = ModelStore::new(&lib);

        // the model's own shard holding the PLE table plus ordinary weights is a valid saved choice and readback
        s.set_ple_gguf(owner_id, Some(owner_id)).unwrap();
        let meta = s.get(owner_id).unwrap();
        assert_eq!(meta.ple_gguf.as_deref(), Some(owner_id));
        assert_eq!(resolve_ple(&lib, owner_id, &meta, None, strata).unwrap(), Some(owner_path.clone()));

        // a path alias (hard link) to that same shard is accepted while it is the same file identity
        s.set_ple_gguf(owner_id, Some(alias_id)).unwrap();
        let meta = s.get(owner_id).unwrap();
        assert_eq!(resolve_ple(&lib, owner_id, &meta, None, strata).unwrap(), Some(alias_path.clone()));
        // replacing the alias with an independent copy of the weight-carrying shard makes it external again and refused
        std::fs::remove_file(&alias_path).unwrap();
        std::fs::write(&alias_path, model_with_ple_bytes("blk.0.attn_q.weight", 1)).unwrap();
        let e = resolve_ple(&lib, owner_id, &meta, None, strata).unwrap_err();
        assert_eq!(e.code, "strata_no_ple_source", "{e:?}");

        // an existing saved config naming the model's own shard still reads and resolves
        write_saved_ple(&lib, "o/r/main", "model.gguf", owner_id);
        let meta = s.get(owner_id).unwrap();
        assert_eq!(resolve_ple(&lib, owner_id, &meta, None, strata).unwrap(), Some(owner_path.clone()));

        // other models' shards and independent copies with the same file name are external and must be table-only
        for bad in [copy_id, other_id] {
            assert_eq!(s.set_ple_gguf(owner_id, Some(bad)).unwrap_err().code, "strata_no_ple_source", "{bad}");
            let mut p = LaunchProfile::new("outside");
            p.ple_gguf = Some(bad.into());
            s.save_profile(owner_id, p).unwrap();
            let mut clean = s.get(owner_id).unwrap();
            clean.ple_gguf = None;
            assert_eq!(resolve_ple(&lib, owner_id, &clean, Some(bad), strata).unwrap_err().code, "strata_no_ple_source", "{bad}");
        }
        // a different valid standalone table still conflicts with the model's own PLE-holding shard
        assert_eq!(s.set_ple_gguf(owner_id, Some(ple_id)).unwrap_err().code, "strata_no_ple_source");
        let mut clean = s.get(owner_id).unwrap();
        clean.ple_gguf = None;
        assert_eq!(resolve_ple(&lib, owner_id, &clean, Some(ple_id), strata).unwrap_err().code, "strata_no_ple_source");

        // a model without a PLE shard still accepts a table-only external file, and rejects it after replacement
        s.set_ple_gguf(plain_id, Some(ple_id)).unwrap();
        let meta = s.get(plain_id).unwrap();
        assert_eq!(resolve_ple(&lib, plain_id, &meta, None, strata).unwrap(), Some(ple_path.clone()));
        std::fs::write(&ple_path, model_with_ple_bytes("blk.0.attn_q.weight", 3)).unwrap();
        let e = resolve_ple(&lib, plain_id, &meta, None, strata).unwrap_err();
        assert_eq!(e.code, "strata_no_ple_source", "{e:?}");
    }

    #[test]
    fn multiple_weight_carrying_ple_shards_honour_the_explicit_choice_on_save_and_readback() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let strata = crate::adapter::SideInputs::for_engine(EngineId::Strata);
        let first_id = "o/split/main/set-00001-of-00002.gguf";
        let second_id = "o/split/main/set-00002-of-00002.gguf";
        let first_path = write_model_file(&lib, first_id, &model_with_ple_bytes("blk.0.attn_q.weight", 1));
        let second_path = write_model_file(&lib, second_id, &model_with_ple_bytes("blk.1.attn_q.weight", 2));
        let s = ModelStore::new(&lib);
        for (id, path) in [(first_id, &first_path), (second_id, &second_path)] {
            s.set_ple_gguf(first_id, Some(id)).unwrap();
            let meta = s.get(first_id).unwrap();
            assert_eq!(meta.ple_gguf.as_deref(), Some(id));
            assert_eq!(resolve_ple(&lib, first_id, &meta, None, strata).unwrap().as_ref(), Some(path));
        }
        // a legacy saved choice of the second part resolves as the second part, not the first
        write_saved_ple(&lib, "o/split/main", "set-00001-of-00002.gguf", second_id);
        let meta = s.get(first_id).unwrap();
        assert_eq!(meta.ple_gguf.as_deref(), Some(second_id));
        assert_eq!(resolve_ple(&lib, first_id, &meta, None, strata).unwrap(), Some(second_path.clone()));
        // an external table-only file is not one of the two holding parts: conflict on save and readback
        let ple_id = "o/shared/main/PLE.gguf";
        write_model_file(&lib, ple_id, &standalone_ple_bytes(3));
        assert_eq!(s.set_ple_gguf(first_id, Some(ple_id)).unwrap_err().code, "strata_no_ple_source");
        let mut clean = s.get(first_id).unwrap();
        clean.ple_gguf = None;
        assert_eq!(resolve_ple(&lib, first_id, &clean, Some(ple_id), strata).unwrap_err().code, "strata_no_ple_source");
    }

    #[test]
    fn a_profiles_speculative_decoding_choice_is_saved_and_resolved_as_the_engine_word() {
        let (_d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        let mut p = LaunchProfile::new("MTP");
        p.engine = EngineId::Polystrata;
        p.tuning = Tuning { drafting: Some(crate::types::Drafting::Mtp), ..Default::default() };
        s.save_profile(M, p.clone()).unwrap();
        // the word in the file is the one PolyStrata's control server reads, and reading the profile back keeps the choice
        let text = std::fs::read_to_string(lib.root().join("models/o/r/main").join(FILE_NAME)).unwrap();
        assert!(text.contains(r#""drafting": "mtp""#), "{text}");
        assert_eq!(s.get(M).unwrap().profiles[0], p);
        // a start from the profile carries it into the launch options the adapter reads
        let l = resolve_launch(&lib, M, Some("MTP"), false).unwrap();
        assert_eq!(l.options.tuning.drafting, Some(crate::types::Drafting::Mtp));
        // an explicit off is saved as the engine's own word too, because it is the only choice that tells it not to draft
        let mut off = LaunchProfile::new("off");
        off.engine = EngineId::Polystrata;
        off.tuning = Tuning { drafting: Some(crate::types::Drafting::Off), ..Default::default() };
        s.save_profile(M, off.clone()).unwrap();
        assert!(std::fs::read_to_string(lib.root().join("models/o/r/main").join(FILE_NAME)).unwrap().contains(r#""drafting": "off""#));
        assert_eq!(resolve_launch(&lib, M, Some("off"), false).unwrap().options.tuning.drafting, Some(crate::types::Drafting::Off));
        // and the empty choice stays absent from the file: a profile that says nothing is Plinth's default, which is auto
        let plain = LaunchProfile::new("plain");
        assert!(!serde_json::to_string(&plain).unwrap().contains("drafting"));
        assert_eq!(plain.tuning.drafting.unwrap_or_default(), crate::types::Drafting::Auto);
        s.save_profile(M, plain).unwrap();
    }

    #[test]
    fn a_descriptive_profile_name_is_accepted_up_to_96_characters() {
        let (d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        let name = "long context, 32k, q8 cache, 2 cards, draft model on, keep the whole chat";
        assert!(name.chars().count() > 48 && name.chars().count() <= MAX_NAME_CHARS, "the example must be longer than the old 48");
        s.save_profile(M, LaunchProfile::new(name)).unwrap();
        assert_eq!(s.get(M).unwrap().profiles[0].name, name);
        assert!(s.save_profile(M, LaunchProfile::new("x".repeat(MAX_NAME_CHARS + 1))).is_err());
        let exact = "y".repeat(MAX_NAME_CHARS);
        s.save_profile(M, LaunchProfile::new(&exact)).unwrap();
        assert!(d.path().join("models/o/r/main").join(FILE_NAME).exists());
    }

    #[test]
    fn nothing_saved_means_deny_automatic_projector_and_no_profiles() {
        let (_d, lib) = lib_with(&[M]);
        let m = ModelStore::new(&lib).get(M).unwrap();
        assert_eq!((m.auto_load, m.mmproj.clone(), m.profiles.len(), m.default_profile.clone()), (AutoLoadPolicy::Deny, MmprojSetting::Auto, 0, None));
        // reading wrote nothing
        assert!(!lib.root().join("models/o/r/main").join(FILE_NAME).exists());
    }

    #[test]
    fn settings_are_saved_next_to_the_model_as_versioned_json_and_read_back() {
        let (d, lib) = lib_with(&[M, "o/r/main/other.gguf"]);
        let s = ModelStore::new(&lib);
        s.set_auto_load(M, AutoLoadPolicy::Allow).unwrap();
        let mut p = LaunchProfile::new("Long chat");
        p.preset = PresetId::LongContext;
        p.context = Some(32768);
        s.save_profile(M, p.clone()).unwrap();
        s.set_default_profile(M, Some("long chat")).unwrap(); // case does not matter
        let raw: Value = serde_json::from_slice(&std::fs::read(d.path().join("models/o/r/main").join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(raw["schema"], 1);
        assert_eq!(raw["models"]["m-Q4_K_M.gguf"]["auto_load"], "allow");
        assert_eq!(raw["models"]["m-Q4_K_M.gguf"]["default_profile"], "Long chat");
        assert_eq!(raw["models"]["m-Q4_K_M.gguf"]["profiles"][0]["preset"], "long_context");
        assert!(raw["models"].get("other.gguf").is_none(), "other files of the folder have no entry");
        let m = s.get(M).unwrap();
        assert_eq!((m.auto_load, m.profiles, m.default_profile.as_deref()), (AutoLoadPolicy::Allow, vec![p], Some("Long chat")));
        // the temporary file is gone
        assert!(!d.path().join("models/o/r/main").join(format!("{FILE_NAME}.tmp")).exists());
    }

    #[test]
    fn a_profile_keeps_its_extra_arguments_and_the_launch_carries_them() {
        let (d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        let mut p = LaunchProfile::new("Custom");
        p.extra_args = vec!["--temp".into(), "0.7".into(), "-n".into(), "512".into()];
        s.save_profile(M, p.clone()).unwrap();
        s.set_default_profile(M, Some("Custom")).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(d.path().join("models/o/r/main").join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(raw["models"]["m-Q4_K_M.gguf"]["profiles"][0]["extra_args"], serde_json::json!(["--temp", "0.7", "-n", "512"]));
        // read back, and out through the launch a start would use
        assert_eq!(s.get(M).unwrap().profiles[0].extra_args, p.extra_args);
        let l = resolve_launch(&lib, M, None, false).unwrap();
        assert_eq!(l.options.extra_args, p.extra_args);
        // an empty list adds no key at all: it is the default, not a value
        s.save_profile(M, LaunchProfile::new("Plain")).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(d.path().join("models/o/r/main").join(FILE_NAME)).unwrap()).unwrap();
        assert!(raw["models"]["m-Q4_K_M.gguf"]["profiles"][1].get("extra_args").is_none(), "{raw}");
        // a shell character in a saved argument refuses the save and writes nothing new
        let mut bad = LaunchProfile::new("Bad");
        bad.extra_args = vec!["x".into(), "a&b".into()];
        assert!(s.save_profile(M, bad).is_err());
        assert_eq!(s.get(M).unwrap().profiles.len(), 2);
    }

    #[test]
    fn a_profile_keeps_the_engine_tuning_and_the_launch_uses_it() {
        let (d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        let mut p = LaunchProfile::new("Tuned");
        p.tuning = Tuning { cache_type: Some(crate::types::CacheType::Q8_0), flash_attn: Some(true), batch: Some(1024), threads: Some(6), ..Default::default() };
        s.save_profile(M, p.clone()).unwrap();
        s.set_default_profile(M, Some("Tuned")).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(d.path().join("models/o/r/main").join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(raw["models"]["m-Q4_K_M.gguf"]["profiles"][0]["tuning"]["cache_type"], "q8_0");
        assert_eq!(raw["models"]["m-Q4_K_M.gguf"]["profiles"][0]["tuning"]["threads"], 6);
        let l = resolve_launch(&lib, M, None, false).unwrap();
        assert_eq!(l.options.tuning, p.tuning);
        // a number that cannot hold anything is refused by the profile rules and nothing is written
        let mut bad = LaunchProfile::new("Bad");
        bad.tuning.threads = Some(0);
        assert!(s.save_profile(M, bad).is_err());
        // an empty tuning adds no key at all: it is Plinth's default, not a value
        s.save_profile(M, LaunchProfile::new("Plain")).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(d.path().join("models/o/r/main").join(FILE_NAME)).unwrap()).unwrap();
        assert!(raw["models"]["m-Q4_K_M.gguf"]["profiles"][1].get("tuning").is_none(), "{raw}");
    }

    #[test]
    fn saving_a_profile_replaces_one_with_the_same_name_and_deleting_clears_the_default() {
        let (_d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        s.save_profile(M, LaunchProfile::new("a")).unwrap();
        let mut a2 = LaunchProfile::new("a");
        a2.gpu_layers = Some(10);
        s.save_profile(M, a2).unwrap();
        s.save_profile(M, LaunchProfile::new("b")).unwrap();
        s.set_default_profile(M, Some("a")).unwrap();
        let m = s.get(M).unwrap();
        assert_eq!((m.profiles.len(), m.profiles[0].gpu_layers), (2, Some(10)));
        let m = s.delete_profile(M, "a").unwrap();
        assert_eq!((m.profiles.len(), m.default_profile), (1, None));
        assert_eq!(s.delete_profile(M, "a").unwrap_err().status, 404);
        assert_eq!(s.set_default_profile(M, Some("nope")).unwrap_err().code, "profile_not_found");
    }

    #[test]
    fn profile_lookup_folds_non_ascii_case_like_validation() {
        let (_d, lib) = lib_with(&[M]);
        let params = tempfile::tempdir().unwrap();
        let s = ModelStore::new(&lib);
        let mut p = LaunchProfile::new("Équipe");
        p.context = Some(2048);
        s.save_profile(M, p).unwrap();
        let m = s.get(M).unwrap();
        assert_eq!(m.profile("équipe").map(|p| p.name.as_str()), Some("Équipe"));
        assert_eq!(s.set_default_profile(M, Some("équipe")).unwrap().default_profile.as_deref(), Some("Équipe"));
        let l = resolve_launch_with_params(&lib, M, Some("équipe"), false, Some(params.path())).unwrap();
        assert_eq!((l.profile.as_deref(), l.options.context), (Some("Équipe"), Some(2048)));
        // Plain save stays exact-name replace with the existing duplicate refusal; the saved profile keeps its spelling.
        assert_eq!(s.save_profile(M, LaunchProfile::new("équipe")).unwrap_err().status, 422);
        let m = s.get(M).unwrap();
        assert_eq!(m.profiles.len(), 1);
        assert_eq!(m.profiles[0].name, "Équipe");
        // A differently cased lookup resolves the saved spelling, and a plain launch follows it when that
        // spelling is the non-ASCII default.
        let mut p = LaunchProfile::new("Ä");
        p.context = Some(3072);
        s.save_profile(M, p).unwrap();
        let m = s.get(M).unwrap();
        assert_eq!(m.profile("ä").map(|p| p.name.as_str()), Some("Ä"));
        assert_eq!(s.set_default_profile(M, Some("ä")).unwrap().default_profile.as_deref(), Some("Ä"));
        let l = resolve_launch_with_params(&lib, M, None, false, Some(params.path())).unwrap();
        assert_eq!((l.profile.as_deref(), l.options.context), (Some("Ä"), Some(3072)));
        // ASCII case folding still works.
        s.save_profile(M, LaunchProfile::new("Work")).unwrap();
        assert_eq!(s.get(M).unwrap().profile("work").map(|p| p.name.as_str()), Some("Work"));
    }

    #[test]
    fn bad_values_are_refused_and_nothing_is_written() {
        let (d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        let file = d.path().join("models/o/r/main").join(FILE_NAME);
        let mut cases: Vec<LaunchProfile> = vec![];
        for name in ["", " pad", "x".repeat(97).as_str(), "tab\there"] {
            cases.push(LaunchProfile::new(name));
        }
        let mut p = LaunchProfile::new("ctx");
        p.context = Some(10);
        cases.push(p);
        let mut p = LaunchProfile::new("alias");
        p.alias = Some("a\nb".into());
        cases.push(p);
        let mut p = LaunchProfile::new("draft");
        p.draft_model = Some("../../etc/x.gguf".into());
        cases.push(p);
        for c in cases {
            let e = s.save_profile(M, c.clone()).unwrap_err();
            assert_eq!((e.status, e.code.as_str()), (422, "invalid_model_settings"), "{c:?}");
        }
        assert!(!file.exists(), "a refused change must not create the file");
        s.save_profile(M, LaunchProfile::new("Dup")).unwrap();
        assert!(s.save_profile(M, LaunchProfile::new("dup")).is_err(), "names differ by more than case");
        for i in 0..MAX_PROFILES {
            let _ = s.save_profile(M, LaunchProfile::new(format!("p{i}")));
        }
        assert!(s.get(M).unwrap().profiles.len() <= MAX_PROFILES);
        assert!(s.set_mmproj(M, MmprojSetting::File { file: "o/r/main/missing-mmproj.gguf".into() }).is_err());
        assert!(s.set_mmproj("o/r/main/nope.gguf", MmprojSetting::Off).is_err(), "the model must exist");
    }

    #[test]
    fn a_broken_or_newer_file_is_reported_for_the_model_and_is_not_overwritten() {
        let (d, lib) = lib_with(&[M, "o/r/main/b.gguf", "o/q/main/c.gguf"]);
        let s = ModelStore::new(&lib);
        let file = d.path().join("models/o/r/main").join(FILE_NAME);
        std::fs::write(&file, b"{ not json").unwrap();
        let e = s.get(M).unwrap_err();
        assert_eq!(e.code, "invalid_model_settings");
        assert!(s.set_auto_load(M, AutoLoadPolicy::Allow).is_err());
        assert_eq!(std::fs::read(&file).unwrap(), b"{ not json", "the damaged file is left for the user");
        std::fs::write(&file, br#"{"schema": 2, "models": {}}"#).unwrap();
        assert!(s.get(M).unwrap_err().message.contains("update Plinth"));
        std::fs::write(&file, br#"{"schema": 0}"#).unwrap();
        assert!(s.get(M).is_err());
        // another folder is not affected
        assert!(s.get("o/q/main/c.gguf").is_ok());
        // one bad entry does not hide the good ones, and is kept when a good one is saved
        std::fs::write(
            &file,
            br#"{"schema":1,"models":{"m-Q4_K_M.gguf":{"auto_load":"maybe"},"b.gguf":{"auto_load":"allow","future_field":{"x":1}}}}"#,
        )
        .unwrap();
        assert!(s.get(M).is_err());
        assert_eq!(s.get("o/r/main/b.gguf").unwrap().auto_load, AutoLoadPolicy::Allow);
        s.save_profile("o/r/main/b.gguf", LaunchProfile::new("p")).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["models"]["m-Q4_K_M.gguf"]["auto_load"], "maybe", "the bad entry is kept for the user to fix");
        let all = read_dir_entries(file.parent().unwrap());
        assert!(all["m-Q4_K_M.gguf"].is_err() && all["b.gguf"].is_ok());
    }

    #[test]
    fn the_basalt_down_expert_choice_is_read_and_kept_when_another_setting_is_saved() {
        let (d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        let file = d.path().join("models/o/r/main").join(FILE_NAME);
        let name = M.rsplit('/').next().unwrap();
        std::fs::write(&file, format!(r#"{{"schema":1,"models":{{"{name}":{{"basalt_down_experts":"q5_1"}}}}}}"#)).unwrap();
        assert_eq!(s.get(M).unwrap().basalt_down_experts, Some(crate::basalt::requant::DownChoice::Q5_1));
        // a known field: saving another setting rewrites the entry and keeps this one
        s.set_auto_load(M, AutoLoadPolicy::Allow).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["models"][name]["basalt_down_experts"], "q5_1");
        // and the default file (no entry) has no choice, so the step's default is used
        std::fs::write(&file, br#"{"schema":1,"models":{}}"#).unwrap();
        assert_eq!(s.get(M).unwrap().basalt_down_experts, None);
    }

    #[test]
    fn the_basalt_mtp_choice_is_read_and_kept_when_another_setting_is_saved() {
        let (d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        let file = d.path().join("models/o/r/main").join(FILE_NAME);
        let name = M.rsplit('/').next().unwrap();
        std::fs::write(&file, format!(r#"{{"schema":1,"models":{{"{name}":{{"basalt_mtp":"on"}}}}}}"#)).unwrap();
        assert_eq!(s.get(M).unwrap().basalt_mtp, Some(crate::basalt::MtpChoice::On));
        // a known field: saving another setting rewrites the entry and keeps this one
        s.set_auto_load(M, AutoLoadPolicy::Allow).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["models"][name]["basalt_mtp"], "on");
        // `off` is a choice too, and a file that says nothing keeps Plinth's `auto`
        std::fs::write(&file, format!(r#"{{"schema":1,"models":{{"{name}":{{"basalt_mtp":"off"}}}}}}"#)).unwrap();
        assert_eq!(s.get(M).unwrap().basalt_mtp, Some(crate::basalt::MtpChoice::Off));
        std::fs::write(&file, br#"{"schema":1,"models":{}}"#).unwrap();
        assert_eq!(s.get(M).unwrap().basalt_mtp, None);
        // a word nobody defined is refused with the entry's own error, never read as `auto`
        std::fs::write(&file, format!(r#"{{"schema":1,"models":{{"{name}":{{"basalt_mtp":"maybe"}}}}}}"#)).unwrap();
        assert!(s.get(M).is_err());
    }

    #[test]
    fn the_launch_comes_from_the_named_profile_the_default_or_the_plain_defaults() {
        let (_d, lib) = lib_with(&[M, "o/shared/main/mmproj-F16.gguf", "o/shared/main/draft.gguf"]);
        let s = ModelStore::new(&lib);
        let plain = resolve_launch(&lib, M, None, false).unwrap();
        assert_eq!((plain.engine, plain.preset, plain.profile.clone()), (EngineId::LlamaCpp, PresetId::Balanced, None));
        assert_eq!(plain.options, LaunchOptions::default());
        let mut p = LaunchProfile::new("Small");
        p.preset = PresetId::LowVram;
        p.context = Some(2048);
        p.gpu_layers = Some(12);
        p.alias = Some("small".into());
        p.draft_model = Some("o/shared/main/draft.gguf".into());
        p.mtp = true;
        s.save_profile(M, p).unwrap();
        s.save_profile(M, LaunchProfile::new("Plain")).unwrap();
        // no default yet
        assert_eq!(resolve_launch(&lib, M, None, false).unwrap().profile, None);
        s.set_default_profile(M, Some("Small")).unwrap();
        let r = resolve_launch(&lib, M, None, false).unwrap();
        assert_eq!((r.preset, r.options.context, r.options.gpu_layers, r.options.alias.as_deref(), r.options.mtp), (PresetId::LowVram, Some(2048), Some(12), Some("small"), true));
        assert_eq!(r.draft.as_deref(), Some("o/shared/main/draft.gguf"));
        assert!(r.options.draft_model.is_none(), "the saved reference is looked up for the engine that starts, not when the config is read");
        assert_eq!(r.profile.as_deref(), Some("Small"));
        // an explicit name beats the default
        assert_eq!(resolve_launch(&lib, M, Some("plain"), false).unwrap().options.context, None);
        assert_eq!(resolve_launch(&lib, M, Some("nope"), false).unwrap_err().status, 404);
        // embeddings requests force an embeddings launch
        assert!(resolve_launch(&lib, M, None, true).unwrap().options.embedding);
        // the vision setting is applied whatever profile is used
        assert_eq!(resolve_launch(&lib, M, None, false).unwrap().options.mmproj, None);
        s.set_mmproj(M, MmprojSetting::Off).unwrap();
        assert_eq!(resolve_launch(&lib, M, None, false).unwrap().options.mmproj, Some(MmprojChoice::Off));
        s.set_mmproj(M, MmprojSetting::File { file: "o/shared/main/mmproj-F16.gguf".into() }).unwrap();
        match resolve_launch(&lib, M, None, false).unwrap().options.mmproj {
            Some(MmprojChoice::File(p)) => assert!(p.ends_with("mmproj-F16.gguf") && p.is_absolute(), "{p:?}"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn a_saved_draft_is_resolved_only_for_an_engine_that_reads_one() {
        use crate::adapter::SideInputs;
        let (_d, lib) = lib_with(&[M]);
        let s = ModelStore::new(&lib);
        let mut p = LaunchProfile::new("Draft");
        p.draft_model = Some("o/shared/main/draft.gguf".into());
        s.save_profile(M, p).unwrap();
        s.set_default_profile(M, Some("Draft")).unwrap();
        let l = resolve_launch(&lib, M, None, false).unwrap();
        assert_eq!(l.draft.as_deref(), Some("o/shared/main/draft.gguf"));
        assert!(l.options.draft_model.is_none(), "reading the config does not look the file up");
        // llama.cpp reads a draft: a saved one that is gone is the 404 with the draft's own code
        let e = resolve_draft(&lib, l.draft.as_deref(), SideInputs::for_engine(EngineId::LlamaCpp)).unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (404, "draft_not_found"));
        // an engine that reads none drops the reference without a lookup: the saved config stays valid
        assert_eq!(resolve_draft(&lib, l.draft.as_deref(), SideInputs::NONE).unwrap(), None);
        // a draft that is there resolves to its file below the library's models
        std::fs::create_dir_all(lib.root().join("models").join("o/shared/main")).unwrap();
        std::fs::write(lib.root().join("models").join("o/shared/main/draft.gguf"), b"x").unwrap();
        let file = resolve_draft(&lib, l.draft.as_deref(), SideInputs::for_engine(EngineId::LlamaCpp)).unwrap().unwrap();
        assert!(file.ends_with("draft.gguf") && file.is_absolute(), "{file:?}");
        // no saved draft at all: nothing to look up for either engine
        assert_eq!(resolve_draft(&lib, None, SideInputs::for_engine(EngineId::LlamaCpp)).unwrap(), None);
        assert_eq!(resolve_draft(&lib, None, SideInputs::NONE).unwrap(), None);
    }

    /// Issue #163: with no saved draft and Auto (unset) drafting, llama.cpp pairs the MTP draft layer beside the model.
    /// Off reads none, an engine that reads no draft resolves none, and a family without a draft file simply starts
    /// without one — a missing file is never an error.
    #[test]
    fn auto_pairs_the_mtp_draft_layer_beside_the_model_and_off_never_does() {
        use crate::adapter::SideInputs;
        use crate::types::Drafting;
        let (_d, lib) = lib_with(&[M, "o/r/main/m-MTP-Q8_0.gguf"]);
        let model = lib.root().join("models").join(M);
        let mtp = lib.root().join("models").join("o/r/main/m-MTP-Q8_0.gguf");
        let side = SideInputs::for_engine(EngineId::LlamaCpp);
        assert_eq!(resolve_draft_with(&lib, None, side, &model, None).unwrap(), Some(mtp.clone()), "Auto is the default");
        assert_eq!(resolve_draft_with(&lib, None, side, &model, Some(Drafting::Auto)).unwrap(), Some(mtp.clone()));
        assert_eq!(resolve_draft_with(&lib, None, side, &model, Some(Drafting::Off)).unwrap(), None, "Off never pairs the file");
        assert_eq!(resolve_draft_with(&lib, None, SideInputs::NONE, &model, None).unwrap(), None, "an engine that reads no draft gets none");
        // no draft file in the family: Auto degrades to no drafter, cleanly
        let (_d2, lib2) = lib_with(&[M]);
        let plain = lib2.root().join("models").join(M);
        assert_eq!(resolve_draft_with(&lib2, None, side, &plain, Some(Drafting::Auto)).unwrap(), None);
    }

    fn imported_variants(files: &[&str]) -> (tempfile::TempDir, Library, PathBuf, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let lib_root = d.path().join("lib");
        let rev = lib_root.join("models").join("local").join("Variants").join("imported");
        let src = d.path().join("elsewhere").join("Variants");
        let mut referenced = Vec::new();
        for rel in files {
            let abs = src.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            std::fs::create_dir_all(abs.parent().unwrap()).unwrap();
            std::fs::write(&abs, b"fixture").unwrap();
            referenced.push(serde_json::json!({ "path": rel, "absolute": abs, "size": 7, "sha256": "" }));
        }
        std::fs::create_dir_all(&rev).unwrap();
        std::fs::write(
            rev.join(plinth_runtime::library::IMPORT_SIDECAR),
            serde_json::to_vec(&serde_json::json!({ "schema": 1, "source_folder": src, "imported_unix": 0, "referenced": referenced })).unwrap(),
        )
        .unwrap();
        (d, Library::new(&lib_root), rev, src)
    }

    /// Review: one referenced import holds Q4/Model.strata and Q8/Model.strata. They share the row's settings folder,
    /// so dropping the variant folder from the entry key made a profile saved through the Q8 companion (or main) also
    /// appear on Q4. The full path relative to the settings folder keeps the two files separate.
    #[test]
    fn same_named_variant_mains_in_one_import_keep_separate_profiles() {
        let (_d, lib, rev, _src) = imported_variants(&["Q4/Model.strata", "Q4/MTP/Model-MTP.strata", "Q8/Model.strata", "Q8/MTP/Model-MTP.strata"]);
        let q4 = "local/Variants/imported/Q4/Model.strata";
        let q8 = "local/Variants/imported/Q8/Model.strata";
        let s = ModelStore::new(&lib);
        s.save_profile(q8, LaunchProfile::new("q8-only")).unwrap();
        assert_eq!(s.get(q8).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["q8-only"]);
        assert!(s.get(q4).unwrap().profiles.is_empty(), "the Q4 main must not inherit the Q8 profile");
        let raw: Value = serde_json::from_slice(&std::fs::read(rev.join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(raw["models"]["Q8/Model.strata"]["profiles"][0]["name"], "q8-only", "{raw}");
        assert!(raw["models"].get("Q4/Model.strata").is_none(), "{raw}");
        assert!(raw["models"].get("Model.strata").is_none(), "no shared basename entry is written");
        // Saving the Q4 profile leaves the Q8 entry exactly as it is.
        s.save_profile(q4, LaunchProfile::new("q4-only")).unwrap();
        assert_eq!(s.get(q8).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["q8-only"]);
        assert_eq!(s.get(q4).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["q4-only"]);
    }

    /// Review: an old basename entry stays usable when it belongs to only one file (and moves to the full relative key
    /// when that file is saved), while a basename shared by two variants is refused explicitly instead of being
    /// silently assigned to one of them or overwritten.
    #[test]
    fn legacy_basename_entries_stay_for_one_file_and_ambiguous_ones_are_refused() {
        let legacy = serde_json::json!({
            "schema": 1,
            "models": { "Model.strata": { "profiles": [{ "name": "legacy", "engine": "llama_cpp" }], "default_profile": "legacy" } }
        });
        let (_d, lib, rev, _src) = imported_variants(&["Q8/Model.strata"]);
        let q8 = "local/Variants/imported/Q8/Model.strata";
        std::fs::write(rev.join(FILE_NAME), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let s = ModelStore::new(&lib);
        assert_eq!(s.get(q8).unwrap().default_profile.as_deref(), Some("legacy"), "the only matching file keeps its legacy basename entry");
        s.save_profile(q8, LaunchProfile::new("new")).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(rev.join(FILE_NAME)).unwrap()).unwrap();
        assert!(raw["models"].get("Model.strata").is_none(), "the unambiguous legacy entry moves to the full relative key: {raw}");
        assert_eq!(raw["models"]["Q8/Model.strata"]["profiles"][0]["name"], "legacy", "{raw}");
        assert_eq!(raw["models"]["Q8/Model.strata"]["profiles"][1]["name"], "new", "{raw}");

        let (_d2, lib2, rev2, _src2) = imported_variants(&["Q4/Model.strata", "Q8/Model.strata"]);
        std::fs::write(rev2.join(FILE_NAME), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let before = std::fs::read(rev2.join(FILE_NAME)).unwrap();
        let s2 = ModelStore::new(&lib2);
        for id in ["local/Variants/imported/Q4/Model.strata", "local/Variants/imported/Q8/Model.strata"] {
            let e = s2.get(id).unwrap_err();
            assert_eq!(e.code, "invalid_model_settings", "{e:?}");
            assert!(e.message.contains("shared") && e.message.contains("Q4/Model.strata") && e.message.contains("Q8/Model.strata"), "{}", e.message);
            assert!(s2.save_profile(id, LaunchProfile::new("x")).is_err(), "an ambiguous legacy entry is never assigned to one variant or overwritten");
        }
        assert_eq!(std::fs::read(rev2.join(FILE_NAME)).unwrap(), before, "the ambiguous entry is left untouched");
    }

    // ---- cross-process settings writes (real child processes, temporary libraries only) --------------------------------------

    const CHILD_TEST: &str = "modelmeta::tests::modelmeta_lock_child_fixture";
    const CHILD_ENV: &str = "PLINTH_MODELMETA_TEST_CHILD";
    const ROOT_ENV: &str = "PLINTH_MODELMETA_TEST_ROOT";
    const ROLE_ENV: &str = "PLINTH_MODELMETA_TEST_ROLE";
    const KIND_ENV: &str = "PLINTH_MODELMETA_TEST_KIND";
    const MODEL_ENV: &str = "PLINTH_MODELMETA_TEST_MODEL";
    const NAME_ENV: &str = "PLINTH_MODELMETA_TEST_NAME";
    const BARRIER_WAIT: Duration = Duration::from_millis(1500);

    fn touch(path: &Path) {
        std::fs::write(path, b"1").unwrap();
    }

    fn wait_for_file(path: &Path, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if path.exists() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn spawn_fixture(files: &[&str]) -> (tempfile::TempDir, Library) {
        let d = tempfile::tempdir().unwrap();
        let lib_root = d.path().join("lib");
        for p in files {
            let f = lib_root.join("models").join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"x").unwrap();
        }
        (d, Library::new(&lib_root))
    }

    /// The exact body `save_profile` runs inside `ModelStore::update`.
    fn save_like_normal_profile_save(m: &mut ModelMeta, name: &str) {
        let p = LaunchProfile::new(name);
        match m.profiles.iter_mut().find(|slot| slot.name == p.name) {
            Some(slot) => *slot = p,
            None => m.profiles.push(p),
        }
    }

    /// The same read-change-replace sequence the CLI's `--merge` runs inside `ModelStore::update`.
    fn merge_like_cli_sparse_update(m: &mut ModelMeta, requested_name: &str, change: impl FnOnce(&mut LaunchProfile)) {
        let mut p = m.profile(requested_name).cloned().unwrap_or_else(|| LaunchProfile::new(requested_name));
        change(&mut p);
        match m.profiles.iter_mut().find(|slot| slot.name == p.name) {
            Some(slot) => *slot = p.clone(),
            None => m.profiles.push(p.clone()),
        }
    }

    /// A child process for the concurrency tests below. As a normal test it does nothing; only the parent sets `CHILD_ENV`.
    #[test]
    fn modelmeta_lock_child_fixture() {
        let Ok(mode) = std::env::var(CHILD_ENV) else { return };
        let root = PathBuf::from(std::env::var(ROOT_ENV).expect("child root"));
        let lib = Library::new(root.join("lib"));
        let store = ModelStore::new(&lib);
        let model = std::env::var(MODEL_ENV).unwrap_or_else(|_| M.to_string());
        match mode.as_str() {
            "barrier" => {
                let role = std::env::var(ROLE_ENV).expect("role");
                let kind = std::env::var(KIND_ENV).unwrap_or_else(|_| "profile".to_string());
                let name = std::env::var(NAME_ENV).unwrap_or_else(|_| format!("Profile {role}"));
                let other = if role == "alpha" { "beta" } else { "alpha" };
                assert!(wait_for_file(&root.join("gate"), Duration::from_secs(20)), "gate did not open");
                store
                    .update(&model, |m| {
                        touch(&root.join(format!("{role}_read")));
                        // On the old process-local mutex both processes read the old file and meet here. With the
                        // cross-process lock the second process cannot read until the first writes, so this wait times out.
                        let _ = wait_for_file(&root.join(format!("{other}_read")), BARRIER_WAIT);
                        match kind.as_str() {
                            "profile" => save_like_normal_profile_save(m, &name),
                            "auto_load" => m.auto_load = AutoLoadPolicy::Allow,
                            "merge_context" => merge_like_cli_sparse_update(m, &name, |p| p.context = Some(4096)),
                            "merge_gpu_layers" => merge_like_cli_sparse_update(m, &name, |p| p.gpu_layers = Some(7)),
                            other => panic!("unknown barrier kind {other}"),
                        }
                        Ok(())
                    })
                    .expect("barrier update succeeds");
            }
            "save_once" => {
                let name = std::env::var(NAME_ENV).expect("name");
                assert!(wait_for_file(&root.join("gate"), Duration::from_secs(20)), "gate did not open");
                store.save_profile(&model, LaunchProfile::new(name)).expect("save_profile succeeds");
            }
            "read_loop" => {
                touch(&root.join("reader_ready"));
                let mut reads = 0u64;
                while !root.join("stop_reads").exists() {
                    let meta = store.get(&model).expect("an ordinary read during a write succeeds");
                    meta.validate().expect("a read during a write sees complete valid settings");
                    reads += 1;
                    std::thread::sleep(Duration::from_millis(1));
                }
                std::fs::write(root.join("read_count"), reads.to_string()).unwrap();
            }
            "hold" => {
                store
                    .update(&model, |_m| {
                        touch(&root.join("held"));
                        let release = root.join("release");
                        let deadline = Instant::now() + Duration::from_secs(30);
                        while !release.exists() && Instant::now() < deadline {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Ok(())
                    })
                    .expect("hold update finishes");
            }
            "remove" => {
                touch(&root.join("remove_started"));
                let runtime_lib = plinth_runtime::Library::open(root.join("lib")).expect("open runtime library");
                runtime_lib.remove_model("o/r@main", false).expect("removal succeeds after the update");
                touch(&root.join("removed"));
            }
            other => panic!("unknown child mode {other}"),
        }
    }

    fn spawn_child(root: &Path, mode: &str, envs: &[(&str, &str)], tag: &str) -> Child {
        let log = std::fs::File::create(root.join(format!("{tag}.log"))).unwrap();
        let err = log.try_clone().unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.arg("--exact")
            .arg(CHILD_TEST)
            .arg("--nocapture")
            .env(CHILD_ENV, mode)
            .env(ROOT_ENV, root)
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(err));
        for (k, v) in envs {
            cmd.env(k, v);
        }
        cmd.spawn().unwrap()
    }

    fn child_log(root: &Path, tag: &str) -> String {
        std::fs::read_to_string(root.join(format!("{tag}.log"))).unwrap_or_default()
    }

    fn wait_child(mut child: Child, root: &Path, tag: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait().expect("check child") {
                Some(status) => return status.success(),
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("child {tag} timed out after {timeout:?}; log:\n{}", child_log(root, tag));
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    fn expect_child_ok(child: Child, root: &Path, tag: &str) {
        assert!(wait_child(child, root, tag, Duration::from_secs(30)), "child {tag} failed; log:\n{}", child_log(root, tag));
    }

    fn run_barrier_pair(
        root: &Path,
        alpha_model: &str,
        alpha_kind: &str,
        alpha_name: &str,
        beta_model: &str,
        beta_kind: &str,
        beta_name: &str,
    ) {
        let alpha = spawn_child(
            root,
            "barrier",
            &[(ROLE_ENV, "alpha"), (KIND_ENV, alpha_kind), (MODEL_ENV, alpha_model), (NAME_ENV, alpha_name)],
            "alpha",
        );
        let beta = spawn_child(
            root,
            "barrier",
            &[(ROLE_ENV, "beta"), (KIND_ENV, beta_kind), (MODEL_ENV, beta_model), (NAME_ENV, beta_name)],
            "beta",
        );
        touch(&root.join("gate"));
        expect_child_ok(alpha, root, "alpha");
        expect_child_ok(beta, root, "beta");
    }

    #[test]
    fn concurrent_ordinary_profile_saves_keep_alpha_and_beta() {
        let (d, lib) = spawn_fixture(&[M]);
        run_barrier_pair(d.path(), M, "profile", "Alpha", M, "profile", "Beta");
        let meta = ModelStore::new(&lib).get(M).unwrap();
        let mut names: Vec<&str> = meta.profiles.iter().map(|p| p.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["Alpha", "Beta"], "both ordinary concurrent saves must survive");
    }

    #[test]
    fn concurrent_save_profile_calls_keep_every_profile() {
        let (d, lib) = spawn_fixture(&[M]);
        let root = d.path();
        let names: Vec<String> = (0..6).map(|i| format!("Worker {i}")).collect();
        let children: Vec<Child> = names
            .iter()
            .enumerate()
            .map(|(i, name)| spawn_child(root, "save_once", &[(MODEL_ENV, M), (NAME_ENV, name.as_str())], &format!("saver-{i}")))
            .collect();
        touch(&root.join("gate"));
        for (i, child) in children.into_iter().enumerate() {
            expect_child_ok(child, root, &format!("saver-{i}"));
        }
        let meta = ModelStore::new(&lib).get(M).unwrap();
        let mut got: Vec<&str> = meta.profiles.iter().map(|p| p.name.as_str()).collect();
        got.sort();
        let mut want: Vec<&str> = names.iter().map(String::as_str).collect();
        want.sort();
        assert_eq!(got, want, "every ordinary save_profile process exits 0 and no profile is lost");
    }

    #[test]
    fn concurrent_different_settings_on_one_model_are_kept() {
        let (d, lib) = spawn_fixture(&[M]);
        run_barrier_pair(d.path(), M, "profile", "Alpha", M, "auto_load", "");
        let meta = ModelStore::new(&lib).get(M).unwrap();
        assert_eq!(meta.auto_load, AutoLoadPolicy::Allow);
        assert_eq!(meta.profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Alpha"]);
    }

    #[test]
    fn concurrent_sparse_merges_keep_both_fields_on_the_same_profile() {
        let (d, lib) = spawn_fixture(&[M]);
        let store = ModelStore::new(&lib);
        let mut seed = LaunchProfile::new("Équipe");
        seed.context = Some(2048);
        seed.gpu_layers = Some(3);
        store.save_profile(M, seed).unwrap();

        run_barrier_pair(d.path(), M, "merge_context", "équipe", M, "merge_gpu_layers", "Équipe");

        let meta = store.get(M).unwrap();
        assert_eq!(meta.profiles.len(), 1, "the same profile must stay one profile: {:?}", meta.profiles);
        let p = &meta.profiles[0];
        assert_eq!(p.name, "Équipe", "the saved spelling changed: {p:?}");
        assert_eq!(p.context, Some(4096), "the context merge was lost: {p:?}");
        assert_eq!(p.gpu_layers, Some(7), "the gpu_layers merge was lost: {p:?}");
        assert!(!lib.root().join("models/o/r/main").join(format!("{FILE_NAME}.tmp")).exists(), "a successful merge left a temporary file");
    }

    #[test]
    fn concurrent_different_models_in_the_same_folder_are_kept() {
        const SECOND: &str = "o/r/main/second.gguf";
        let (d, lib) = spawn_fixture(&[M, SECOND]);
        run_barrier_pair(d.path(), M, "profile", "Alpha", SECOND, "profile", "Beta");
        let store = ModelStore::new(&lib);
        assert_eq!(store.get(M).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Alpha"]);
        assert_eq!(store.get(SECOND).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Beta"]);
    }

    #[test]
    fn ordinary_reads_during_writes_see_complete_settings() {
        let (d, lib) = spawn_fixture(&[M]);
        let root = d.path();
        let store = ModelStore::new(&lib);
        store.save_profile(M, LaunchProfile::new("Seed")).unwrap();
        let reader = spawn_child(root, "read_loop", &[(MODEL_ENV, M)], "reader");
        assert!(wait_for_file(&root.join("reader_ready"), Duration::from_secs(10)), "reader did not start");
        for i in 0..12 {
            let mut p = LaunchProfile::new(format!("Write {i}"));
            p.context = Some(1024 + i as u32);
            store.save_profile(M, p).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        touch(&root.join("stop_reads"));
        expect_child_ok(reader, root, "reader");
        let count: u64 = std::fs::read_to_string(root.join("read_count")).unwrap().parse().unwrap();
        assert!(count > 0, "the reader must have observed at least one settings snapshot");
        let meta = store.get(M).unwrap();
        assert_eq!(meta.profiles.len(), 13);
        let raw: Value = serde_json::from_slice(&std::fs::read(lib.root().join("models/o/r/main").join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(raw["schema"], 1);
    }

    #[test]
    fn lock_contention_fails_retryably_and_leaves_the_file_unchanged() {
        let (d, lib) = spawn_fixture(&[M]);
        let root = d.path();
        let store = ModelStore::new(&lib);
        store.save_profile(M, LaunchProfile::new("Original")).unwrap();
        let settings_path = lib.root().join("models/o/r/main").join(FILE_NAME);
        let before = std::fs::read(&settings_path).unwrap();
        let holder = spawn_child(root, "hold", &[(MODEL_ENV, M)], "holder");
        assert!(wait_for_file(&root.join("held"), Duration::from_secs(15)), "holder did not take the lock");
        let started = Instant::now();
        let e = store.save_profile(M, LaunchProfile::new("Blocked")).unwrap_err();
        let waited = started.elapsed();
        assert_eq!((e.status, e.code.as_str()), (409, "settings_not_saved"), "{e:?}");
        assert!(e.message.to_lowercase().contains("try again"), "the refusal says it is retryable: {}", e.message);
        assert!(waited < Duration::from_secs(15), "the wait is bounded: {waited:?}");
        assert_eq!(std::fs::read(&settings_path).unwrap(), before, "a refused write leaves the file byte-for-byte unchanged");
        assert_eq!(store.get(M).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["Original"]);
        assert!(!settings_path.with_file_name(format!("{FILE_NAME}.tmp")).exists());
        touch(&root.join("release"));
        expect_child_ok(holder, root, "holder");
        store.save_profile(M, LaunchProfile::new("After")).unwrap();
        let meta = store.get(M).unwrap();
        let mut names: Vec<&str> = meta.profiles.iter().map(|p| p.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["After", "Original"]);
    }

    #[test]
    fn killed_writer_releases_the_lock_and_the_next_save_recovers() {
        let (d, lib) = spawn_fixture(&[M]);
        let root = d.path();
        let store = ModelStore::new(&lib);
        store.save_profile(M, LaunchProfile::new("Original")).unwrap();
        let settings_path = lib.root().join("models/o/r/main").join(FILE_NAME);
        let before = std::fs::read(&settings_path).unwrap();
        let mut holder = spawn_child(root, "hold", &[(MODEL_ENV, M)], "holder");
        assert!(wait_for_file(&root.join("held"), Duration::from_secs(15)), "holder did not take the lock");
        let _ = holder.kill();
        let _ = holder.wait();
        let started = Instant::now();
        store.save_profile(M, LaunchProfile::new("Recovered")).unwrap();
        assert!(started.elapsed() < Duration::from_secs(3), "the dead process' lock is released by the OS: {:?}", started.elapsed());
        let meta = store.get(M).unwrap();
        let mut names: Vec<&str> = meta.profiles.iter().map(|p| p.name.as_str()).collect();
        names.sort();
        assert_eq!(names, ["Original", "Recovered"]);
        assert_ne!(std::fs::read(&settings_path).unwrap(), before);
    }

    #[test]
    fn unrelated_model_folders_do_not_wait_on_each_others_lock() {
        const OTHER: &str = "o/q/main/other.gguf";
        let (d, lib) = spawn_fixture(&[M, OTHER]);
        let root = d.path();
        let store = ModelStore::new(&lib);
        let holder = spawn_child(root, "hold", &[(MODEL_ENV, M)], "holder");
        assert!(wait_for_file(&root.join("held"), Duration::from_secs(15)), "holder did not take the lock");
        let started = Instant::now();
        store.save_profile(OTHER, LaunchProfile::new("Independent")).unwrap();
        let elapsed = started.elapsed();
        assert!(elapsed < Duration::from_secs(2), "a different model folder has its own lock file and does not wait: {elapsed:?}");
        touch(&root.join("release"));
        expect_child_ok(holder, root, "holder");
        assert_eq!(store.get(OTHER).unwrap().profiles[0].name, "Independent");
    }

    #[test]
    fn nested_update_on_the_same_settings_file_is_refused_without_a_deadlock() {
        let (_d, lib) = spawn_fixture(&[M]);
        let store = ModelStore::new(&lib);
        let started = Instant::now();
        store
            .update(M, |m| {
                m.auto_load = AutoLoadPolicy::Allow;
                let e = store.save_profile(M, LaunchProfile::new("Nested")).unwrap_err();
                assert_eq!((e.status, e.code.as_str()), (409, "settings_not_saved"), "{e:?}");
                assert!(e.message.to_lowercase().contains("try again"), "{}", e.message);
                Ok(())
            })
            .unwrap();
        assert!(started.elapsed() < Duration::from_secs(1), "a nested update is refused at once: {:?}", started.elapsed());
        let meta = store.get(M).unwrap();
        assert_eq!(meta.auto_load, AutoLoadPolicy::Allow);
        assert!(meta.profiles.is_empty());
    }

    #[test]
    fn settings_pending_refuses_write_and_preserves_recovery() {
        for (case, with_snapshots) in [("with-snapshots", true), ("no-snapshots", false)] {
            let (_d, lib) = lib_with(&[M]);
            let store = ModelStore::new(&lib);
            store.save_profile(M, LaunchProfile::new("Seed")).unwrap();
            let dir = lib.root().join("models/o/r/main");
            let target = dir.join(FILE_NAME);
            let before = std::fs::read(&target).unwrap();
            let root = dir.join(format!(".plinth-binding-{case}"));
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join("pending"), b"").unwrap();
            if with_snapshots {
                std::fs::create_dir_all(root.join("original")).unwrap();
                std::fs::write(root.join("original").join(FILE_NAME), b"old").unwrap();
                std::fs::create_dir_all(root.join("candidate")).unwrap();
                std::fs::write(root.join("candidate").join(FILE_NAME), b"planned").unwrap();
            }
            let error = store.set_auto_load(M, AutoLoadPolicy::Allow).unwrap_err();
            assert_eq!((error.status, error.code.as_str()), (422, "invalid_model_settings"), "{case}: {error:?}");
            let normalized = error.message.replace('\\', "/");
            assert!(normalized.contains(&root.display().to_string().replace('\\', "/")), "{case}: {}", error.message);
            assert!(error.message.contains("No automatic recovery was attempted"), "{case}: {}", error.message);
            if !with_snapshots {
                assert!(error.message.contains("missing snapshot"), "{case}: {}", error.message);
            }
            assert_eq!(std::fs::read(&target).unwrap(), before, "{case}: public settings changed");
            assert!(root.join("pending").is_file(), "{case}: pending marker removed");
            if with_snapshots {
                assert_eq!(std::fs::read(root.join("original").join(FILE_NAME)).unwrap(), b"old");
                assert_eq!(std::fs::read(root.join("candidate").join(FILE_NAME)).unwrap(), b"planned");
            }
            assert!(!dir.join(format!("{FILE_NAME}.tmp")).exists(), "{case}: temporary file left");
        }
    }

    #[test]
    fn settings_pending_rechecks_when_appearing_while_waiting_for_lock() {
        use std::fs::OpenOptions;
        let (_d, lib) = lib_with(&[M]);
        let store = ModelStore::new(&lib);
        store.save_profile(M, LaunchProfile::new("Seed")).unwrap();
        let dir = lib.root().join("models/o/r/main");
        let target = dir.join(FILE_NAME);
        let before = std::fs::read(&target).unwrap();
        let held = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(dir.join(format!("{FILE_NAME}.lock")))
            .unwrap();
        held.try_lock().unwrap();
        let worker = store.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            worker.save_profile(M, LaunchProfile::new("WhileWaiting"))
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        assert!(!handle.is_finished(), "save must be waiting on the held settings lock");
        let root = dir.join(".plinth-binding-waiting");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("pending"), b"").unwrap();
        drop(held);
        let error = handle.join().unwrap().unwrap_err();
        assert_eq!((error.status, error.code.as_str()), (422, "invalid_model_settings"), "{error:?}");
        assert!(error.message.contains(".plinth-binding-waiting"), "{}", error.message);
        assert_eq!(std::fs::read(&target).unwrap(), before, "refused write must not change public settings");
        assert!(root.join("pending").is_file());
        assert!(!dir.join(format!("{FILE_NAME}.tmp")).exists());
        std::fs::remove_dir_all(&root).unwrap();
        store.save_profile(M, LaunchProfile::new("After")).unwrap();
    }

    #[test]
    fn settings_pending_does_not_block_unrelated_model_folder() {
        const OTHER: &str = "o/q/main/other.gguf";
        let (_d, lib) = lib_with(&[M, OTHER]);
        let store = ModelStore::new(&lib);
        let dir = lib.root().join("models/o/r/main");
        let root = dir.join(".plinth-binding-blocked");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("pending"), b"").unwrap();
        let error = store.save_profile(M, LaunchProfile::new("Blocked")).unwrap_err();
        assert_eq!((error.status, error.code.as_str()), (422, "invalid_model_settings"), "{error:?}");
        store.save_profile(OTHER, LaunchProfile::new("Independent")).unwrap();
        assert_eq!(store.get(OTHER).unwrap().profiles[0].name, "Independent");
        assert!(root.join("pending").is_file());
        assert!(!dir.join(FILE_NAME).exists(), "blocked model settings must not be created");
    }

    #[test]
    fn settings_pending_controls_allow_normal_and_retained_only() {
        // Normal control: no recovery directory at all.
        let (_d, lib) = lib_with(&[M]);
        let store = ModelStore::new(&lib);
        store.set_auto_load(M, AutoLoadPolicy::Allow).unwrap();
        assert_eq!(store.get(M).unwrap().auto_load, AutoLoadPolicy::Allow);

        // Retained-only control: no pending marker, displaced originals stay untouched.
        let (_d2, lib2) = lib_with(&[M]);
        let store2 = ModelStore::new(&lib2);
        let dir = lib2.root().join("models/o/r/main");
        let root = dir.join(".plinth-binding-retained");
        let forward = root.join("forward-entry").join(FILE_NAME);
        std::fs::create_dir_all(forward.parent().unwrap()).unwrap();
        std::fs::write(&forward, b"retained original").unwrap();
        let rollback = root.join("rollback-entry").join(FILE_NAME);
        std::fs::create_dir_all(rollback.parent().unwrap()).unwrap();
        std::fs::write(&rollback, b"retained rollback").unwrap();
        store2.set_auto_load(M, AutoLoadPolicy::Allow).unwrap();
        assert_eq!(store2.get(M).unwrap().auto_load, AutoLoadPolicy::Allow);
        assert_eq!(std::fs::read(&forward).unwrap(), b"retained original");
        assert_eq!(std::fs::read(&rollback).unwrap(), b"retained rollback");
        assert!(root.is_dir());
        assert!(std::fs::read(dir.join(FILE_NAME)).is_ok());
    }

    #[test]
    fn removal_waits_for_settings_update_holder_across_processes() {
        let (d, _lib) = spawn_fixture(&[M]);
        let root = d.path();
        let holder = spawn_child(root, "hold", &[(MODEL_ENV, M)], "holder");
        assert!(wait_for_file(&root.join("held"), Duration::from_secs(15)), "holder did not take the lock");
        let remover = spawn_child(root, "remove", &[], "remover");
        assert!(wait_for_file(&root.join("remove_started"), Duration::from_secs(15)), "remover did not start");
        std::thread::sleep(Duration::from_millis(400));
        assert!(!root.join("removed").exists(), "removal must wait for the other process's settings lock");
        assert!(root.join("lib/models/o/r/main").is_dir(), "model folder must still exist while the update is held");
        touch(&root.join("release"));
        expect_child_ok(holder, root, "holder");
        expect_child_ok(remover, root, "remover");
        assert!(root.join("removed").is_file());
        assert!(!root.join("lib/models/o/r/main").exists());
    }

    #[test]
    fn settings_lock_sidecar_is_stable_across_replacements_of_the_settings_file() {
        let (_d, lib) = spawn_fixture(&[M]);
        let store = ModelStore::new(&lib);
        store.save_profile(M, LaunchProfile::new("One")).unwrap();
        let lock = lib.root().join("models/o/r/main").join(format!("{FILE_NAME}.lock"));
        let first = plinth_runtime::filelock::identity_of(&lock).unwrap();
        store.save_profile(M, LaunchProfile::new("Two")).unwrap();
        let second = plinth_runtime::filelock::identity_of(&lock).unwrap();
        assert_eq!(first, second, "the lock lives on a stable sidecar, not on the settings file that is replaced");
    }

    #[test]
    fn launch_refuses_silent_defaults_when_public_settings_are_missing_with_pending_recovery() {
        fn tree(root: &Path) -> Vec<(String, Option<Vec<u8>>)> {
            fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, Option<Vec<u8>>)>) {
                let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
                entries.sort_by_key(|e| e.file_name());
                for entry in entries {
                    let path = entry.path();
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    if path.is_dir() {
                        out.push((rel, None));
                        walk(root, &path, out);
                    } else {
                        out.push((rel, Some(std::fs::read(&path).unwrap())));
                    }
                }
            }
            let mut out = Vec::new();
            walk(root, root, &mut out);
            out
        }
        let params = tempfile::tempdir().unwrap();

        // Normal missing public settings: defaults are expected and nothing is created.
        let (_normal, lib) = lib_with(&[M]);
        let store = ModelStore::new(&lib);
        assert_eq!(store.get(M).unwrap(), ModelMeta::default());
        let launch = resolve_launch_with_params(&lib, M, None, false, Some(params.path())).unwrap();
        assert_eq!(launch.profile, None);
        assert_eq!(launch.engine, EngineId::LlamaCpp);
        assert_eq!(launch.options.mmproj, None);
        assert!(!lib.root().join("models/o/r/main").join(FILE_NAME).exists());

        // Retained-only recovery data has no pending marker: it must stay untouched and not block defaults.
        let (_retained, lib) = lib_with(&[M]);
        let dir = lib.root().join("models/o/r/main");
        let kept = dir.join(".plinth-binding-retained").join("forward-entry").join(FILE_NAME);
        std::fs::create_dir_all(kept.parent().unwrap()).unwrap();
        std::fs::write(&kept, b"retained original").unwrap();
        let before = tree(&dir);
        assert_eq!(ModelStore::new(&lib).get(M).unwrap(), ModelMeta::default());
        let launch = resolve_launch_with_params(&lib, M, None, false, Some(params.path())).unwrap();
        assert_eq!(launch.profile, None);
        assert!(!dir.join(FILE_NAME).exists());
        assert_eq!(tree(&dir), before, "retained-only recovery data must not be moved, deleted or restored");

        // Interrupted publication: the public settings file is gone and a pending marker remains.
        let (_pending, lib) = lib_with(&[M]);
        let store = ModelStore::new(&lib);
        let mut profile = LaunchProfile::new("Saved default");
        profile.context = Some(8192);
        store.save_profile(M, profile).unwrap();
        store.set_default_profile(M, Some("Saved default")).unwrap();
        store.set_mmproj(M, MmprojSetting::Off).unwrap();
        let dir = lib.root().join("models/o/r/main");
        let target = dir.join(FILE_NAME);
        let original = std::fs::read(&target).unwrap();
        let root = dir.join(".plinth-binding-interrupted");
        for part in ["original", "candidate", "forward-entry"] {
            std::fs::create_dir_all(root.join(part)).unwrap();
        }
        std::fs::write(root.join("original").join(FILE_NAME), &original).unwrap();
        std::fs::write(root.join("candidate").join(FILE_NAME), br#"{"schema":1,"models":{}}"#).unwrap();
        std::fs::write(root.join("forward-entry").join(FILE_NAME), &original).unwrap();
        std::fs::write(root.join("pending"), b"").unwrap();
        std::fs::remove_file(&target).unwrap();
        let before = tree(&dir);
        let error = resolve_launch_with_params(&lib, M, None, false, Some(params.path())).unwrap_err();
        assert_eq!((error.status, error.code.as_str()), (422, "invalid_model_settings"), "{error:?}");
        let normalized = error.message.replace('\\', "/");
        assert!(normalized.contains(&root.display().to_string().replace('\\', "/")), "{}", error.message);
        assert!(error.message.contains("No automatic recovery was attempted"), "{}", error.message);
        let named = resolve_launch_with_params(&lib, M, Some("Saved default"), false, Some(params.path())).unwrap_err();
        assert_eq!((named.status, named.code.as_str()), (422, "invalid_model_settings"), "{named:?}");
        assert_eq!(tree(&dir), before, "launch guard must not restore, delete, move or create any file");
        assert!(!target.exists(), "public settings must stay absent until a person inspects recovery");
        assert_eq!(std::fs::read(root.join("original").join(FILE_NAME)).unwrap(), original);
        assert_eq!(std::fs::read(root.join("forward-entry").join(FILE_NAME)).unwrap(), original);
        assert!(root.join("pending").is_file());

        // Public settings still present beside a pending marker keep their saved values and stay untouched.
        let (_present, lib) = lib_with(&[M]);
        let store = ModelStore::new(&lib);
        store.set_mmproj(M, MmprojSetting::Off).unwrap();
        let dir = lib.root().join("models/o/r/main");
        let root = dir.join(".plinth-binding-pending");
        std::fs::create_dir_all(root.join("original")).unwrap();
        std::fs::write(root.join("original").join(FILE_NAME), std::fs::read(dir.join(FILE_NAME)).unwrap()).unwrap();
        std::fs::write(root.join("pending"), b"").unwrap();
        let before = tree(&dir);
        let launch = resolve_launch_with_params(&lib, M, None, false, Some(params.path())).unwrap();
        assert_eq!(launch.options.mmproj, Some(MmprojChoice::Off));
        assert_eq!(tree(&dir), before, "reading existing public settings with pending recovery must not change files");
    }

    #[cfg(target_os = "linux")]
    const REMOVAL_ISOLATION_ENV: &str = "PLINTH_MODELMETA_REMOVAL_CHILD";
    #[cfg(target_os = "linux")]
    const REMOVAL_ISOLATION_TEST: &str =
        "modelmeta::tests::in_place_removal_creates_no_lock_sidecar_and_preserves_a_user_file_with_that_name";

    /// Run the original removal test in a fresh single-threaded test binary process. This follows the
    /// existing modelmeta child-test convention: another test's concurrent Command::spawn in this
    /// process cannot inherit this test's shared FileLock fd while the original lock is held/dropped.
    #[cfg(target_os = "linux")]
    fn run_original_removal_test_isolated() {
        let exe = std::env::current_exe().unwrap();
        let logs = tempfile::tempdir().unwrap();
        let log_path = logs.path().join("isolated-removal.log");
        let log = std::fs::File::create(&log_path).unwrap();
        let err = log.try_clone().unwrap();
        let mut child = Command::new(exe)
            .args(["--exact", REMOVAL_ISOLATION_TEST, "--test-threads=1"])
            .env(REMOVAL_ISOLATION_ENV, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::from(log))
            .stderr(Stdio::from(err))
            .spawn()
            .expect("start isolated removal test child");
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            match child.try_wait().unwrap() {
                Some(status) => break status,
                None if Instant::now() >= deadline => {
                    let kill = child.kill();
                    let wait = child.wait();
                    let log = std::fs::read_to_string(&log_path)
                        .unwrap_or_else(|e| format!("<log unreadable: {e}>"));
                    panic!("isolated removal test timed out; kill={kill:?} wait={wait:?}; log: {log}");
                }
                None => std::thread::sleep(Duration::from_millis(10)),
            }
        };
        let log = std::fs::read_to_string(&log_path).unwrap_or_else(|e| format!("<log unreadable: {e}>"));
        assert!(status.success(), "isolated removal test failed ({status:?}); log: {log}");
        assert!(
            log.contains("running 1 test"),
            "isolated removal test did not run exactly one test; log: {log}"
        );
        assert!(
            log.contains("test result: ok. 1 passed; 0 failed;"),
            "isolated removal test did not report exactly one passing test; log: {log}"
        );
    }

    #[test]
    fn in_place_removal_creates_no_lock_sidecar_and_preserves_a_user_file_with_that_name() {
        #[cfg(target_os = "linux")]
        {
            if std::env::var_os(REMOVAL_ISOLATION_ENV).is_none() {
                run_original_removal_test_isolated();
                return;
            }
        }
        let _ = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        use plinth_runtime::progress::NullSink;
        struct NoLinks;
        impl plinth_core::cas::Linker for NoLinks {
            fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
                Err(std::io::Error::from(std::io::ErrorKind::CrossesDevices))
            }
        }

        // Normal in-place import: a refused removal must not create a lock sidecar in the model folder,
        // and the later plan and removal receipt must agree on the two real library files and their bytes.
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("elsewhere").join("Model-F16");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("m.gguf"), b"weights on another volume").unwrap();
        let lib = plinth_runtime::Library::open(d.path().join("lib")).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(NoLinks)).unwrap();
        lib.import_folder_with(cas, &src, &NullSink).unwrap();
        let dir = lib.model_dir("local", "Model-F16", "imported").unwrap();
        assert!(!dir.join("plinth.model.json.lock").exists(), "import itself must not add a lock sidecar");
        let running = plinth_runtime::filelock::start_lock(&src.join("m.gguf")).unwrap();
        assert!(matches!(
            lib.remove_model("local/Model-F16@imported", false),
            Err(plinth_runtime::Error::ModelInUse(_))
        ));
        drop(running);
        assert!(!dir.join("plinth.model.json.lock").exists(), "a refused removal must not create a lock sidecar");
        let plan = lib.model_removal("local/Model-F16@imported", false).unwrap();
        assert_eq!(plan.library_files.len(), 2, "only the manifest and the import sidecar are in the library: {plan:?}");
        assert_eq!(plan.sources.len(), 1);
        assert_eq!(plan.frees_now_bytes, plan.library_files.iter().filter(|f| f.link_count == Some(1)).map(|f| f.size).sum::<u64>());
        let out = lib.remove_model("local/Model-F16@imported", false).unwrap();
        assert_eq!(out.plan, plan, "removal receipt must match the previewed plan");
        assert!(!dir.exists());
        assert_eq!(std::fs::read(src.join("m.gguf")).unwrap(), b"weights on another volume");

        // Existing user file named like the lock sidecar: it must be locked/read, counted in the
        // plan and receipt, and never ignored by filename or truncated/deleted out of turn.
        let d2 = tempfile::tempdir().unwrap();
        let src2 = d2.path().join("same-volume").join("LockNamed");
        let user_data = b"user lock-named file bytes";
        std::fs::create_dir_all(&src2).unwrap();
        std::fs::write(src2.join("m.gguf"), b"weights").unwrap();
        std::fs::write(src2.join("plinth.model.json.lock"), user_data).unwrap();
        let lib2 = plinth_runtime::Library::open(d2.path().join("lib")).unwrap();
        lib2.import_folder(&src2, &NullSink).unwrap();
        let dir2 = lib2.model_dir("local", "LockNamed", "imported").unwrap();
        let user_link = dir2.join("plinth.model.json.lock");
        assert_eq!(std::fs::read(&user_link).unwrap(), user_data);
        let running2 = plinth_runtime::filelock::start_lock(&dir2.join("m.gguf")).unwrap();
        assert!(matches!(
            lib2.remove_model("local/LockNamed@imported", false),
            Err(plinth_runtime::Error::ModelInUse(_))
        ));
        assert_eq!(std::fs::read(&user_link).unwrap(), user_data, "locking an existing user file must not change its bytes");
        drop(running2);
        let plan2 = lib2.model_removal("local/LockNamed@imported", false).unwrap();
        let listed = plan2
            .library_files
            .iter()
            .find(|f| f.path == user_link)
            .expect("user file named like the lock sidecar must be counted, not ignored by filename");
        assert_eq!(listed.size, user_data.len() as u64);
        let out2 = lib2.remove_model("local/LockNamed@imported", false).unwrap();
        assert_eq!(out2.plan, plan2);
        assert!(out2.plan.library_files.iter().any(|f| f.path == user_link));
        assert!(!dir2.exists(), "the library folder and its managed links are removed");
        assert_eq!(std::fs::read(src2.join("plinth.model.json.lock")).unwrap(), user_data, "the user's source file is untouched");
        assert_eq!(std::fs::read(src2.join("m.gguf")).unwrap(), b"weights");
    }

    #[cfg(any(windows, unix))]
    fn fix_make_dir_link_for_test(link: &Path, target: &Path) -> bool {
        #[cfg(windows)]
        {
            let win = |p: &Path| p.to_string_lossy().replace('/', "\\");
            Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(win(link))
                .arg(win(target))
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(not(any(windows, unix)))]
        {
            let _ = (link, target);
            false
        }
    }

    #[cfg(windows)]
    fn fix_remove_dir_link_for_test(link: &Path) {
        let _ = std::fs::remove_dir(link);
    }

    #[cfg(unix)]
    fn fix_remove_dir_link_for_test(link: &Path) {
        let _ = std::fs::remove_file(link);
    }

    #[cfg(any(windows, unix))]
    fn fix_snapshot_tree_for_test(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else if path.is_file() {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    out.insert(rel, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    #[cfg(windows)]
    struct FixUnreadableEngine {
        _file: std::fs::File,
    }

    #[cfg(windows)]
    fn fix_hold_unreadable_engine(path: &Path) -> FixUnreadableEngine {
        use std::os::windows::fs::OpenOptionsExt;
        FixUnreadableEngine {
            _file: std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap(),
        }
    }

    #[cfg(unix)]
    struct FixUnreadableEngine {
        path: PathBuf,
        mode: u32,
    }

    #[cfg(unix)]
    impl Drop for FixUnreadableEngine {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
        }
    }

    #[cfg(unix)]
    fn fix_hold_unreadable_engine(path: &Path) -> FixUnreadableEngine {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        FixUnreadableEngine { path: path.to_path_buf(), mode }
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn fix_replacement_refuses_redirected_repository_and_normal_path_still_replaces() {
        let _ = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let write = |p: &Path, b: &[u8]| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        };
        let d = tempfile::tempdir().unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let lib = plinth_runtime::Library::open(d.path().join("library")).unwrap();
        let old_src = d.path().join("old-source/Model");
        write(&old_src.join("old-Q4_K_M.gguf"), b"old model bytes");
        let old = lib.import_folder(&old_src, &sink).unwrap();
        let repo_dir = old.model_dir.parent().unwrap().to_path_buf();
        let outside = d.path().join("outside-library/Model");
        std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
        std::fs::rename(&repo_dir, &outside).unwrap();
        assert!(fix_make_dir_link_for_test(&repo_dir, &outside), "needs directory link");
        write(&outside.join("imported/sentinel.txt"), b"external sentinel bytes");
        let before = fix_snapshot_tree_for_test(&outside);
        let new_src = d.path().join("new-source/Model");
        write(&new_src.join("new-Q8_0.gguf"), b"new model bytes");
        let error = lib.import_folder_replacing(&new_src, &sink).unwrap_err();
        assert!(matches!(error, plinth_runtime::Error::InvalidRequest(_)), "{error}");
        let msg = error.to_string();
        assert!(msg.contains("redirected") || msg.contains("outside the library"), "{msg}");
        assert_eq!(fix_snapshot_tree_for_test(&outside), before, "external redirected repository and sentinel must be untouched");
        assert!(outside.join("imported/sentinel.txt").is_file());
        let batch_src = d.path().join("batch-source");
        write(&batch_src.join("Model/new-Q8_0.gguf"), b"new model bytes");
        write(&batch_src.join("Other/Q4.gguf"), b"other readable model bytes");
        let batch_error = lib
            .import_selected_replacing(&batch_src, &["local/Other".into(), "local/Model".into()], &sink)
            .unwrap_err();
        assert!(matches!(batch_error, plinth_runtime::Error::InvalidRequest(_)), "{batch_error}");
        assert_eq!(fix_snapshot_tree_for_test(&outside), before, "batch replacement must not touch the redirected repository");
        assert!(!lib.models_dir().join("local/Other").exists(), "no earlier target may be imported before a refused replacement");
        fix_remove_dir_link_for_test(&repo_dir);

        let d2 = tempfile::tempdir().unwrap();
        let lib2 = plinth_runtime::Library::open(d2.path().join("library")).unwrap();
        let old2_src = d2.path().join("old/Model");
        write(&old2_src.join("old.gguf"), b"old normal");
        lib2.import_folder(&old2_src, &sink).unwrap();
        let new2_src = d2.path().join("new/Model");
        write(&new2_src.join("new.gguf"), b"new normal");
        let replaced = lib2.import_folder_replacing(&new2_src, &sink).unwrap();
        assert!(replaced.model_dir.join("new.gguf").is_file());
        assert!(!replaced.model_dir.join("old.gguf").exists());
        assert_eq!(std::fs::read(old2_src.join("old.gguf")).unwrap(), b"old normal");
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn fix_unreadable_parent_projector_is_candidate_scoped_and_rejects_stale_selection() {
        let write = |p: &Path, b: &[u8]| {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        };
        let d = tempfile::tempdir().unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let src = d.path().join("Collection");
        write(&src.join("Model/Q4.gguf"), b"readable model bytes");
        let projector = src.join("mmproj-F16.gguf");
        write(&projector, b"projector bytes");
        let (readable, models) = plinth_runtime::library::scan_import_with_projectors(&src).unwrap();
        assert_eq!(models, 1);
        assert_eq!(readable.candidates.len(), 2);
        let model_id = readable.candidates[0].id.clone();
        let old_projector = readable.candidates[1].id.clone();
        let lib = plinth_runtime::Library::open(d.path().join("library")).unwrap();
        let imported = lib.import_with_projectors(&src, &[model_id.clone(), old_projector.clone()], false, &sink).unwrap();
        assert_eq!(imported.len(), 2);
        let settings = imported[0].model_dir.join("plinth.model.json");
        let binding = format!(
            "{{\"schema\":1,\"models\":{{\"Q4.gguf\":{{\"mmproj\":{{\"mode\":\"file\",\"file\":\"{}/imported/mmproj-F16.gguf\"}}}}}}}}",
            old_projector
        );
        write(&settings, binding.as_bytes());
        let library_before = fix_snapshot_tree_for_test(lib.root());
        let held = fix_hold_unreadable_engine(&projector);
        let (scan, models) = plinth_runtime::library::scan_import_with_projectors(&src).unwrap();
        assert_eq!(models, 1);
        assert_eq!(scan.ids(), [model_id.clone()]);
        assert!(scan.unavailable_projectors.iter().any(|p| p.files == ["mmproj-F16.gguf"] && !p.reason.is_empty()));
        let stale = lib.import_with_projectors(&src, &[model_id.clone(), old_projector.clone()], true, &sink).unwrap_err();
        assert!(matches!(stale, plinth_runtime::Error::InvalidRequest(_)), "{stale}");
        let stale_msg = stale.to_string();
        assert!(stale_msg.contains("optional parent projector") && stale_msg.contains("unavailable"), "{stale_msg}");
        assert_eq!(std::fs::read(&settings).unwrap(), binding.as_bytes());
        let lib2 = plinth_runtime::Library::open(d.path().join("library-readable")).unwrap();
        let reports = lib2.import_with_projectors(&src, &[model_id], false, &sink).unwrap();
        assert_eq!(reports.len(), 1);
        assert!(reports[0].model_dir.join("Q4.gguf").is_file());
        drop(held);
        assert_eq!(fix_snapshot_tree_for_test(lib.root()), library_before);
        assert_eq!(std::fs::read(&projector).unwrap(), b"projector bytes");
    }
}
