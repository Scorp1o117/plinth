//! The per-model launch file (issue #219): one editable JSON file per model in Plinth's config folder.
//!
//! Path: `<data dir>/params/<owner>/<repo>/<revision>/<file>.launch.json`, where `<owner>/<repo>/<revision>/<file>`
//! is the model's library id (`owner/repo/revision/file.gguf`). So a model id always maps to one file, the same
//! file on every Plinth screen, and the model library itself (which may be read-only or on another volume)
//! is never written to.
//!
//! ```json
//! { "schemaVersion": 1,
//!   "model": "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf",
//!   "engine": "llama_cpp",
//!   "preset": "balanced",
//!   "context": 32768,
//!   "gpu_layers": 28,
//!   "tuning": { "cache_type": "q8_0", "flash_attn": true },
//!   "extra_args": ["--temp", "0.7"] }
//! ```
//!
//! The file holds the same fields a saved launch profile holds ([`LaunchProfile`]), plus `schemaVersion` and the
//! `model` id it belongs to. It is the model's own launch configuration: [`crate::modelmeta::resolve_launch`]
//! reads it when no named profile was chosen. A newer `schemaVersion`, an unknown field or a value outside the
//! rules is refused whole (the file is never partly applied), with the sentence naming the problem.
//!
//! Disk is the source of truth. Opening, reloading and resetting read the file as it is now; saving is refused
//! when the file changed since the editor read it ([`Fingerprint`]): the caller shows both versions and the
//! person decides, rather than Plinth silently replacing an external edit.

use plinth_core::msg::Code;
use plinth_runtime::settings::data_dir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::manage::ManageError;
use crate::modelmeta::LaunchProfile;
use crate::types::{EngineId, PresetId, Tuning};

/// The only format this version reads and writes.
pub const SCHEMA_VERSION: u32 = 1;
/// The folder under the Plinth data folder.
pub const DIR: &str = "params";
/// The suffix every file carries.
pub const SUFFIX: &str = ".launch.json";

/// The content of one model's launch file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchFile {
    #[serde(rename = "schemaVersion")]
    pub schema_version: u32,
    /// The library id this file was written for. A file copied under another model's name is refused.
    pub model: String,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub embedding: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ple_gguf: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mtp: bool,
    #[serde(default, skip_serializing_if = "Tuning::is_empty")]
    pub tuning: Tuning,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
}

fn default_engine() -> EngineId {
    EngineId::LlamaCpp
}
fn default_preset() -> PresetId {
    PresetId::Balanced
}

impl LaunchFile {
    /// A file for `model` with Plinth's defaults for `engine` and the Balanced preset.
    pub fn new(model: impl Into<String>, engine: EngineId) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            model: model.into(),
            engine,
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

    /// The launch profile this file describes, named as the file is. `profile_name` is only used for messages.
    pub fn to_profile(&self) -> LaunchProfile {
        LaunchProfile {
            name: format!("{} launcher", self.model.rsplit('/').next().unwrap_or(&self.model)),
            engine: self.engine,
            preset: self.preset,
            context: self.context,
            gpu_layers: self.gpu_layers,
            n_cpu_moe: self.n_cpu_moe,
            alias: self.alias.clone(),
            embedding: self.embedding,
            draft_model: self.draft_model.clone(),
            ple_gguf: self.ple_gguf.clone(),
            mtp: self.mtp,
            tuning: self.tuning.clone(),
            extra_args: self.extra_args.clone(),
        }
    }

    /// The profile of a model as a launch file (used by "save as profile" in reverse).
    pub fn from_profile(model: impl Into<String>, p: &LaunchProfile) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            model: model.into(),
            engine: p.engine,
            preset: p.preset,
            context: p.context,
            gpu_layers: p.gpu_layers,
            n_cpu_moe: p.n_cpu_moe,
            alias: p.alias.clone(),
            embedding: p.embedding,
            draft_model: p.draft_model.clone(),
            ple_gguf: p.ple_gguf.clone(),
            mtp: p.mtp,
            tuning: p.tuning.clone(),
            extra_args: p.extra_args.clone(),
        }
    }

    /// Every rule the file must meet; the sentence names the field. The `model` is checked by the store that
    /// knows the library (see [`LaunchFiles::path_for`]).
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "schemaVersion {} is not this version's ({}); update Plinth or move the file away",
                self.schema_version, SCHEMA_VERSION
            ));
        }
        if let Some(c) = self.context {
            if !(256..=4_194_304).contains(&c) {
                return Err("context must be between 256 and 4194304 tokens".into());
            }
        }
        if self.gpu_layers.is_some_and(|n| n > 1000) || self.n_cpu_moe.is_some_and(|n| n > 1000) {
            return Err("the number of layers is not plausible".into());
        }
        if let Some(a) = &self.alias {
            if a.trim().is_empty() || a.chars().count() > 128 || a.chars().any(char::is_control) {
                return Err("alias must be 1 to 128 characters without control characters".into());
            }
        }
        if let Some(id) = &self.draft_model {
            crate::modelmeta::check_draft_id("the draft model", id)?;
        }
        if let Some(id) = &self.ple_gguf {
            check_library_id("the PLE table", id)?;
        }
        self.tuning.validate()?;
        crate::types::validate_extra_args(&self.extra_args)?;
        Ok(())
    }
}

/// A `.gguf` model id inside the library (the same rule the saved profiles use).
fn check_library_id(what: &str, id: &str) -> Result<(), String> {
    let bad = id.is_empty()
        || id.contains("..")
        || id.contains(':')
        || id.contains('\\')
        || id.starts_with('/')
        || id.chars().any(char::is_control)
        || !id.to_ascii_lowercase().ends_with(".gguf");
    if bad {
        Err(format!("{what} {id:?} must be a .gguf file inside the library's models folder, given as owner/repo/revision/file.gguf"))
    } else {
        Ok(())
    }
}

/// What the editor read, so a later save can prove the file did not change underneath it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fingerprint {
    pub identity: String,
    pub mtime_ms: u64,
    pub size: u64,
    pub sha256: String,
}

/// A file read from disk: its content, fingerprint and path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Loaded {
    pub file: LaunchFile,
    pub fingerprint: Fingerprint,
    pub path: String,
}

/// Reading, writing and resetting the per-model launch files of one `params` folder.
#[derive(Debug, Clone)]
pub struct LaunchFiles {
    root: PathBuf,
}

/// What can go wrong; the routes turn each into a coded refusal.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamError {
    /// The file exists but is not valid (the sentence is the reason).
    Invalid(String),
    Damaged { path: String, detail: String, fingerprint: Fingerprint, recoverable: bool, newer_schema: bool, syntax: Option<(usize, usize)> },
    /// The file changed on disk since the editor read it. `disk` is the file now, when it can still be parsed.
    Conflict { path: String, disk: Option<Box<Loaded>> },
    /// A path or read/write failure.
    Io(String),
}

impl ParamError {
    pub fn into_manage(self) -> ManageError {
        match self {
            ParamError::Damaged { path, detail, fingerprint, recoverable, newer_schema, syntax } =>
                ManageError::new(422, Code::ParamsFileInvalid, detail)
                    .with("path", path).with("fingerprint", serde_json::json!(fingerprint)).with("recoverable", recoverable)
                    .with("newerSchema", newer_schema).with("syntax", serde_json::json!(syntax)),
            ParamError::Invalid(detail) => ManageError::new(422, Code::ParamsFileInvalid, detail),
            ParamError::Conflict { path, disk } => {
                let mut e = ManageError::new(409, Code::ParamsFileConflict, format!("{path} changed on disk since it was opened"));
                e = e.with("path", path);
                if let Some(d) = disk {
                    e = e.with("disk", serde_json::to_value(*d).unwrap_or(serde_json::Value::Null));
                }
                e
            }
            ParamError::Io(detail) => ManageError::new(500, Code::ParamsFileUnwritable, detail),
        }
    }
}

struct Snapshot {
    bytes: Vec<u8>,
    fingerprint: Fingerprint,
    path: PathBuf,
}

impl Snapshot {
    fn loaded(&self, id: &str) -> Result<Loaded, ParamError> {
        let path = self.path.display().to_string();
        let fingerprint = self.fingerprint.clone();
        match parse(&self.bytes, &self.path, id) {
            Ok(file) => Ok(Loaded { file, path, fingerprint }),
            Err(ParamError::Invalid(detail)) => {
                // A readable declaration of another model is never a recovery target.
                let parsed = serde_json::from_slice::<serde_json::Value>(&self.bytes);
                let syntax = parsed.as_ref().err().map(|e| (e.line(), e.column()));
                let newer_schema = parsed.as_ref().ok().and_then(|v| v["schemaVersion"].as_u64())
                    .is_some_and(|version| version > u64::from(SCHEMA_VERSION));
                let recoverable = !newer_schema && parsed.ok().and_then(|v| v["model"].as_str().map(|m| m == id)).unwrap_or(true);
                Err(ParamError::Damaged { path, detail, fingerprint, recoverable, newer_schema, syntax })
            }
            Err(e) => Err(e),
        }
    }
}

static WRITE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn io(path: &Path, e: impl std::fmt::Display) -> ParamError {
    ParamError::Io(format!("{}: {e}", path.display()))
}

impl LaunchFiles {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The folder under the Plinth data folder (`%APPDATA%\Plinth\params` on Windows).
    pub fn default_root() -> Result<Self, String> {
        data_dir().map(|d| Self::new(d.join(DIR))).map_err(|e| e.to_string())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Where `id`'s file lives. Every segment of the library id becomes a folder name, never `.` or `..`, so a
    /// file cannot escape the `params` folder.
    pub fn path_for(&self, id: &str) -> Result<PathBuf, String> {
        let mut parts = id.split('/');
        let mut segs: Vec<&str> = Vec::new();
        for s in parts.by_ref() {
            if s.is_empty() || s.ends_with(['.', ' ']) || s.contains('\\') || s.contains(':') {
                return Err(format!("the model id {id:?} is not a library id"));
            }
            segs.push(s);
        }
        let Some(last) = segs.last().copied() else { return Err("the model id is empty".into()) };
        // The last segment keeps the model file's own name and gets the launch suffix appended, so
        // `.../file.gguf` and `.../file.gguf.launch.json` sit in one folder and are recognisable.
        let _ = last;
        let mut p = self.root.clone();
        for (i, s) in segs.iter().enumerate() {
            if i + 1 == segs.len() {
                p.push(format!("{s}{SUFFIX}"));
            } else {
                p.push(s);
            }
        }
        Ok(p)
    }

    // Read the identity, metadata and bytes through the same open handle. Only absence is a default.
    fn snapshot(&self, id: &str) -> Result<Option<Snapshot>, ParamError> {
        let path = self.path_for(id).map_err(ParamError::Invalid)?;
        let ancestors: Vec<_> = path.ancestors().take_while(|p| p.starts_with(&self.root)).collect();
        for part in ancestors.into_iter().rev() {
            match std::fs::symlink_metadata(part) {
                #[cfg(windows)]
                Ok(m) if std::os::windows::fs::MetadataExt::file_attributes(&m) & 0x400 != 0 =>
                    return Err(io(part, "reparse points are not allowed in launch paths")),
                Ok(m) if m.is_symlink() => return Err(io(part, "linked launch paths are not allowed")),
                Ok(_) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(io(part, e)),
            }
        }
        let mut handle = match std::fs::File::open(&path) {
            Ok(h) => h,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(&path, e)),
        };
        let identity = plinth_runtime::filelock::file_identity(&handle).ok_or_else(|| io(&path, "unknown file identity"))?;
        let mut bytes = Vec::new();
        handle.read_to_end(&mut bytes).map_err(|e| io(&path, e))?;
        let meta = handle.metadata().map_err(|e| io(&path, e))?;
        let identity = hex::encode(Sha256::digest(format!("{id}:{identity:?}")));
        let fingerprint = fingerprint_of(&bytes, &meta, identity).map_err(|e| io(&path, e))?;
        Ok(Some(Snapshot { bytes, fingerprint, path }))
    }

    pub fn read(&self, id: &str) -> Result<Option<Loaded>, ParamError> {
        self.snapshot(id)?.map(|s| s.loaded(id)).transpose()
    }

    /// Inspect a damaged, current-schema entry for migration-specific errors on
    /// the very same bytes. Other models, syntax errors and future schemas keep
    /// the normal structured launch-file error and recovery information.
    pub(crate) fn read_for_migration(
        &self,
        id: &str,
        check: impl FnOnce(&serde_json::Value) -> Result<(), ManageError>,
    ) -> Result<Option<Loaded>, ManageError> {
        let Some(snapshot) = self.snapshot(id).map_err(ParamError::into_manage)? else {
            return Ok(None);
        };
        match snapshot.loaded(id) {
            Ok(loaded) => Ok(Some(loaded)),
            Err(error) => {
                if let Ok(entry) = serde_json::from_slice::<serde_json::Value>(&snapshot.bytes) {
                    if entry["schemaVersion"].as_u64() == Some(u64::from(SCHEMA_VERSION))
                        && entry["model"].as_str() == Some(id)
                    {
                        check(&entry)?;
                    }
                }
                Err(error.into_manage())
            }
        }
    }

    // A conflict choice acknowledges only the exact version shown in the dialog.
    fn check(&self, id: &str, expected: Option<&Fingerprint>, recover: bool) -> Result<Option<Snapshot>, ParamError> {
        let current = self.snapshot(id)?;
        let disk = match &current {
            Some(s) => match s.loaded(id) {
                Err(ParamError::Damaged { .. }) if recover && expected != Some(&s.fingerprint) => {
                    return Err(ParamError::Conflict { path: s.path.display().to_string(), disk: None });
                }
                Err(ParamError::Damaged { recoverable: true, .. }) if recover => return Ok(current),
                other => Some(Box::new(other?)),
            },
            None => None,
        };
        if recover || current.as_ref().map(|s| &s.fingerprint) != expected {
            return Err(ParamError::Conflict { path: self.path_for(id).map_err(ParamError::Invalid)?.display().to_string(), disk });
        }
        Ok(current)
    }

    pub fn write(&self, id: &str, file: &LaunchFile, expected: Option<&Fingerprint>, _force: bool) -> Result<Loaded, ParamError> {
        self.change(id, Some(file), expected, false).map(|r| r.0.expect("write returns the saved file"))
    }

    pub fn remove(&self, id: &str, expected: Option<&Fingerprint>, _force: bool) -> Result<bool, ParamError> {
        self.change(id, None, expected, false).map(|_| expected.is_some())
    }

    /// Recovery requires both a separate opt-in and the fingerprint of the damaged original.
    pub fn change(&self, id: &str, file: Option<&LaunchFile>, expected: Option<&Fingerprint>, recover: bool)
        -> Result<(Option<Loaded>, Option<PathBuf>), ParamError>
    {
        self.change_with_backup(id, file, expected, recover, backup_bytes)
    }

    fn change_with_backup(&self, id: &str, file: Option<&LaunchFile>, expected: Option<&Fingerprint>, recover: bool,
        backup_fn: impl FnOnce(&Path, &[u8]) -> Result<PathBuf, ParamError>) -> Result<(Option<Loaded>, Option<PathBuf>), ParamError>
    {
        let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let path = self.path_for(id).map_err(ParamError::Invalid)?;
        if let Some(f) = file {
            if f.model != id {
                return Err(ParamError::Invalid(format!("this file belongs to {:?}, not {id:?}", f.model)));
            }
            f.validate().map_err(ParamError::Invalid)?;
            crate::types::check_extra_args_for(f.engine, crate::qwen4::is_strata_native(Path::new(id)), &f.extra_args)
                .map_err(ParamError::Invalid)?;
        }
        let original = self.check(id, expected, recover)?;
        let dir = path.parent().ok_or_else(|| io(&path, "missing parent"))?;
        let staged = if let Some(f) = file {
            std::fs::create_dir_all(dir).map_err(|e| io(dir, e))?;
            let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| io(dir, e))?;
            serde_json::to_writer_pretty(&mut tmp, f).map_err(|e| io(&path, e))?;
            tmp.write_all(b"\n").and_then(|_| tmp.as_file().sync_all()).map_err(|e| io(&path, e))?;
            Some(tmp)
        } else { None };
        let backup = if recover {
            let raw = original.as_ref().expect("recovery checked the original");
            Some(backup_fn(dir, &raw.bytes)?)
        } else { None };
        self.check(id, expected, recover)?;
        if let Some(tmp) = staged {
            if original.is_some() {
                tmp.persist(&path).map_err(|e| io(&path, e))?;
            } else {
                tmp.persist_noclobber(&path).map_err(|e| io(&path, e))?;
            }
            let saved = self.read(id)?.ok_or_else(|| io(&path, "saved file disappeared"))?;
            Ok((Some(saved), backup))
        } else {
            if original.is_some() {
                std::fs::remove_file(&path).map_err(|e| io(&path, e))?;
            }
            Ok((None, backup))
        }
    }

    /// The file as it is now, for "reload" (same as `read`, named for the route).
    pub fn reload(&self, id: &str) -> Result<Option<Loaded>, ParamError> {
        self.read(id)
    }
}

fn backup_bytes(dir: &Path, bytes: &[u8]) -> Result<PathBuf, ParamError> {
    let mut backup = tempfile::Builder::new().prefix("launch-").suffix(".json.bak")
        .tempfile_in(dir).map_err(|e| io(dir, e))?;
    backup.write_all(bytes).and_then(|_| backup.as_file().sync_all()).map_err(|e| io(dir, e))?;
    backup.keep().map(|(_, path)| path).map_err(|e| io(dir, e))
}

fn parse(bytes: &[u8], path: &Path, id: &str) -> Result<LaunchFile, ParamError> {
    let v: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| ParamError::Invalid(format!("{} is not valid JSON: {e}", path.display())))?;
    let declared = v.get("schemaVersion").and_then(serde_json::Value::as_u64).unwrap_or(0);
    if declared != u64::from(SCHEMA_VERSION) {
        return Err(ParamError::Invalid(format!(
            "{} has schemaVersion {declared}; this version of Plinth reads {SCHEMA_VERSION}. Update Plinth to read this file",
            path.display()
        )));
    }
    let f: LaunchFile = serde_json::from_value(v)
        .map_err(|e| ParamError::Invalid(format!("{} is not a launch file this version reads: {e}", path.display())))?;
    if f.model != id {
        return Err(ParamError::Invalid(format!(
            "{} belongs to {:?}, not {id:?}; model files are not interchangeable",
            path.display(),
            f.model
        )));
    }
    f.validate().map_err(|e| ParamError::Invalid(format!("{} is not valid: {e}", path.display())))?;
    Ok(f)
}

fn fingerprint_of(bytes: &[u8], meta: &std::fs::Metadata, identity: String) -> std::io::Result<Fingerprint> {
    let mtime_ms = meta.modified()?.duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
    Ok(Fingerprint { identity, mtime_ms, size: meta.len(), sha256: hex::encode(Sha256::digest(bytes)) })
}

/// The code a refusal is worded with, so the screen can offer a next step.
pub fn is_conflict(e: &ParamError) -> bool {
    matches!(e, ParamError::Conflict { .. })
}

/// A message with the code of the launch-file store, for tests of the route layer.
pub fn coded(e: ParamError) -> (Code, String) {
    match e {
        ParamError::Damaged { detail: d, .. } | ParamError::Invalid(d) => (Code::ParamsFileInvalid, d),
        ParamError::Conflict { path, .. } => (Code::ParamsFileConflict, path),
        ParamError::Io(d) => (Code::ParamsFileUnwritable, d),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::Devices;
    use crate::types::{CacheType, Drafting};

    const ID: &str = "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf";

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn every_segment_of_the_model_id_is_a_folder_and_the_file_never_escapes() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let p = s.path_for(ID).unwrap();
        assert_eq!(p, d.path().join("Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf.launch.json"));
        assert!(s.path_for("../../etc/passwd").is_err());
        assert!(s.path_for("owner/repo/main/C:\\evil.gguf").is_err());
        assert!(s.path_for("owner//main/a.gguf").is_err());
    }

    #[test]
    fn the_reader_options_round_trip_and_an_older_file_keeps_the_defaults() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        // A file written before the reader options (its tuning names only the cache precision) is still a valid file: the
        // missing keys mean Plinth's defaults (mapped experts; the CPU reader with 300 image tokens), never an invented value.
        let p = s.path_for(ID).unwrap();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, br#"{"schemaVersion": 1, "model": "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf", "engine": "strata", "tuning": {"cache_type": "q8_0"}}"#).unwrap();
        let back = s.read(ID).unwrap().unwrap().file;
        let old = s.read(ID).unwrap().unwrap().fingerprint;
        assert_eq!(back.engine, EngineId::Strata);
        assert_eq!(back.tuning.cache_type, Some(CacheType::Q8_0), "the field the old file had is kept");
        assert_eq!((back.tuning.mmap_experts, back.tuning.vision_gpu, back.tuning.vision_max_tokens), (None, None, None), "the reader options are unset, which is Plinth's default");

        // The same model's file with the person's choices: every value is written and read back as itself, and a launch file
        // of another model never gains them.
        let mut f = LaunchFile::new(ID, EngineId::Strata);
        f.tuning = Tuning { cache_type: Some(CacheType::Q8_0), mmap_experts: Some(false), vision_gpu: Some(true), vision_max_tokens: Some(512), ..Tuning::default() };
        s.write(ID, &f, Some(&old), false).unwrap();
        assert_eq!(s.read(ID).unwrap().unwrap().file, f);
        let other = "SC117/Qwen4-35B-A3B-GGUF/main/Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf";
        let other_file = LaunchFile::new(other, EngineId::Strata);
        s.write(other, &other_file, None, false).unwrap();
        let read_other = s.read(other).unwrap().unwrap().file;
        assert_eq!(read_other.tuning, Tuning::default(), "another model's file has no reader choice of this one");
    }

    #[test]
    fn two_revisions_of_one_repository_keep_their_own_files() {
        // Issue #279: a library file's id is `owner/repo/<revision>/<file>`, so the same repository and file name on
        // `main` and on a pinned commit are two models with two launch files. Saving one (an alias, say) leaves the
        // other's own values exactly as they were.
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let main_id = "SC117/repo/main/Qwen4-35B-A3B-abliterated-NVFP4.basalt";
        let pinned_id = "SC117/repo/0123456789abcdef0123456789abcdef01234567/Qwen4-35B-A3B-abliterated-NVFP4.basalt";
        assert_ne!(s.path_for(main_id).unwrap(), s.path_for(pinned_id).unwrap());
        let mut on_main = LaunchFile::new(main_id, EngineId::Basalt);
        on_main.context = Some(262_144);
        s.write(main_id, &on_main, None, false).unwrap();
        let mut pinned = LaunchFile::new(pinned_id, EngineId::Basalt);
        pinned.context = Some(1_048_576);
        let written = s.write(pinned_id, &pinned, None, false).unwrap();
        // only the alias of the pinned one changes, saved over the file as it was read
        let mut edited = pinned.clone();
        edited.alias = Some("long".into());
        s.write(pinned_id, &edited, Some(&written.fingerprint), false).unwrap();
        let back_main = s.read(main_id).unwrap().unwrap().file;
        let back_pinned = s.read(pinned_id).unwrap().unwrap().file;
        assert_eq!(back_main.context, Some(262_144), "the other revision's length is untouched");
        assert_eq!(back_main.alias, None);
        assert_eq!(back_pinned.context, Some(1_048_576), "the edited revision keeps the length the person set");
        assert_eq!(back_pinned.alias.as_deref(), Some("long"));
        // a file written for one revision is never read as another's
        assert!(s.read("SC117/repo/deadbeef/Qwen4-35B-A3B-abliterated-NVFP4.basalt").unwrap().is_none());
    }

    #[test]
    fn a_file_round_trips_and_keeps_the_fields_a_profile_holds() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let mut f = LaunchFile::new(ID, EngineId::LlamaCpp);
        f.context = Some(32768);
        f.gpu_layers = Some(28);
        f.alias = Some("qwen".into());
        f.tuning = Tuning { cache_type: Some(CacheType::Q8_0), flash_attn: Some(true), batch: Some(256), drafting: Some(Drafting::Off), devices: Some(Devices::Cpu), ..Tuning::default() };
        f.extra_args = vec!["--temp".into(), "0.7".into()];
        let saved = s.write(ID, &f, None, false).unwrap();
        let back = s.read(ID).unwrap().unwrap();
        assert_eq!(back.file, f);
        assert_eq!(back.fingerprint, saved.fingerprint);
        // the profile it becomes carries exactly the same launch options
        let p = back.file.to_profile();
        assert_eq!(p.context, Some(32768));
        assert_eq!(p.tuning.cache_type, Some(CacheType::Q8_0));
        assert_eq!(p.extra_args, ["--temp", "0.7"]);
        assert_eq!(p.engine, EngineId::LlamaCpp);
    }

    #[test]
    fn the_file_is_pretty_json_with_schema_version_and_nothing_else() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let f = LaunchFile::new(ID, EngineId::Strata);
        s.write(ID, &f, None, false).unwrap();
        let text = std::fs::read_to_string(s.path_for(ID).unwrap()).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["schemaVersion"], 1);
        assert_eq!(v["model"], ID);
        assert_eq!(v["engine"], "strata");
        assert_eq!(v["preset"], "balanced");
        assert!(text.ends_with('\n'), "pretty JSON ends with a line break");
    }

    #[test]
    fn an_external_edit_is_a_conflict_not_a_silent_overwrite() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let mut f = LaunchFile::new(ID, EngineId::LlamaCpp);
        f.context = Some(4096);
        let first = s.write(ID, &f, None, false).unwrap();
        // someone edits the file outside Plinth
        let mut changed = f.clone();
        changed.context = Some(8192);
        std::fs::write(s.path_for(ID).unwrap(), serde_json::to_vec_pretty(&changed).unwrap()).unwrap();
        // the editor still holds the old fingerprint
        let err = s.write(ID, &f, Some(&first.fingerprint), false).unwrap_err();
        match err {
            ParamError::Conflict { disk, .. } => assert_eq!(disk.unwrap().file.context, Some(8192)),
            other => panic!("expected a conflict, got {other:?}"),
        }
        // the person's explicit choice writes their version
        assert!(s.write(ID, &f, Some(&first.fingerprint), true).is_err());
        s.write(ID, &f, Some(&s.read(ID).unwrap().unwrap().fingerprint), true).unwrap();
        assert_eq!(s.read(ID).unwrap().unwrap().file.context, Some(4096));
    }

    #[test]
    fn a_deleted_file_is_a_conflict_too_and_nothing_is_recreated() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let f = LaunchFile::new(ID, EngineId::LlamaCpp);
        let first = s.write(ID, &f, None, false).unwrap();
        std::fs::remove_file(s.path_for(ID).unwrap()).unwrap();
        let err = s.write(ID, &f, Some(&first.fingerprint), false).unwrap_err();
        assert!(matches!(err, ParamError::Conflict { disk: None, .. }));
        assert!(s.read(ID).unwrap().is_none(), "nothing was written");
    }

    #[test]
    fn a_newer_schema_an_unknown_field_and_a_bad_value_are_refused_with_the_reason() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let p = s.path_for(ID).unwrap();
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, br#"{"schemaVersion": 2, "model": "Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf"}"#).unwrap();
        let e = s.read(ID).unwrap_err();
        let detail = coded(e).1;
        assert!(detail.contains("schemaVersion 2"), "{detail}");
        std::fs::write(&p, format!(r#"{{"schemaVersion": 1, "model": "{ID}", "invented": true}}"#)).unwrap();
        assert!(matches!(s.read(ID).unwrap_err(), ParamError::Damaged { .. }));
        std::fs::write(&p, format!(r#"{{"schemaVersion": 1, "model": "{ID}", "context": 12}}"#)).unwrap();
        assert!(coded(s.read(ID).unwrap_err()).1.contains("context"));
        std::fs::write(&p, format!(r#"{{"schemaVersion": 1, "model": "other/model/main/x.gguf"}}"#)).unwrap();
        assert!(coded(s.read(ID).unwrap_err()).1.contains("belongs to"));
    }

    #[test]
    fn reset_requires_the_new_fingerprint_even_with_force() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let f = LaunchFile::new(ID, EngineId::LlamaCpp);
        let first = s.write(ID, &f, None, false).unwrap();
        let mut changed = f.clone();
        changed.context = Some(2048);
        std::fs::write(s.path_for(ID).unwrap(), serde_json::to_vec_pretty(&changed).unwrap()).unwrap();
        assert!(s.remove(ID, Some(&first.fingerprint), false).is_err());
        assert!(s.remove(ID, Some(&first.fingerprint), true).is_err());
        assert!(s.remove(ID, Some(&s.read(ID).unwrap().unwrap().fingerprint), true).unwrap());
        assert!(s.read(ID).unwrap().is_none());
    }

    #[test]
    fn the_hermetic_root_is_what_tests_use_and_the_default_is_the_data_folder() {
        let d = dir();
        assert_eq!(LaunchFiles::new(d.path()).root(), d.path());
        let def = LaunchFiles::default_root().unwrap();
        assert!(def.root().ends_with(DIR));
    }

    #[test]
    fn newer_schema_is_read_only_even_for_confirmed_recovery() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let f = LaunchFile::new(ID, EngineId::LlamaCpp);
        let path = s.path_for(ID).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let raw = serde_json::json!({"model": ID, "schemaVersion": SCHEMA_VERSION + 1}).to_string();
        std::fs::write(&path, &raw).unwrap();
        let err = s.read(ID).unwrap_err().into_manage();
        assert_eq!(err.params["recoverable"], false);
        assert_eq!(err.params["newerSchema"], true);
        let fp = serde_json::from_value(err.params["fingerprint"].clone()).unwrap();
        for file in [None, Some(&f)] {
            assert_eq!(s.change(ID, file, Some(&fp), true).unwrap_err().into_manage().status, 422);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
        }
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn invalid_bytes_need_explicit_recovery_and_a_matching_snapshot() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let f = LaunchFile::new(ID, EngineId::LlamaCpp);
        let first = s.write(ID, &f, None, false).unwrap();
        let path = s.path_for(ID).unwrap();
        for raw in ["{".to_string(), "[]".into(), format!(r#"{{"schemaVersion":1,"model":"{ID}","context":1}}"#)] {
            std::fs::write(&path, &raw).unwrap();
            let ParamError::Damaged { fingerprint, path: shown, .. } = s.read(ID).unwrap_err() else { panic!() };
            assert_eq!(shown, path.display().to_string());
            assert_eq!(fingerprint.sha256, hex::encode(Sha256::digest(raw.as_bytes())));
            for force in [false, true] {
                assert!(matches!(s.write(ID, &f, Some(&first.fingerprint), force), Err(ParamError::Damaged { .. })));
                assert!(matches!(s.remove(ID, Some(&first.fingerprint), force), Err(ParamError::Damaged { .. })));
                assert_eq!(std::fs::read_to_string(&path).unwrap(), raw);
            }
            assert!(s.change(ID, None, Some(&first.fingerprint), true).is_err());
            let (_, backup) = s.change(ID, Some(&f), Some(&fingerprint), true).unwrap();
            assert_eq!(std::fs::read_to_string(backup.unwrap()).unwrap(), raw);
            assert_eq!(s.read(ID).unwrap().unwrap().file, f);
        }
    }

    #[test]
    fn damaged_recovery_refuses_changes_wrong_models_io_and_valid_files() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let path = s.path_for(ID).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let damaged = || match s.read(ID).unwrap_err() {
            ParamError::Damaged { fingerprint, .. } => fingerprint,
            e => panic!("{e:?}"),
        };
        std::fs::write(&path, b"{").unwrap();
        let old = damaged();
        let failed = s.change_with_backup(ID, None, Some(&old), true, |dir, _| Err(io(dir, "backup refused")));
        assert!(matches!(failed, Err(ParamError::Io(_))));
        assert_eq!(std::fs::read(&path).unwrap(), b"{");
        let race = s.change_with_backup(ID, None, Some(&old), true, |dir, raw| {
            let backup = backup_bytes(dir, raw)?;
            std::fs::write(&path, b"new edit").unwrap();
            Ok(backup)
        });
        assert_eq!(race.unwrap_err().into_manage().status, 409);
        assert_eq!(std::fs::read(&path).unwrap(), b"new edit");
        std::fs::write(&path, [0xff, 0xfe]).unwrap();
        assert_eq!(s.change(ID, None, Some(&old), true).unwrap_err().into_manage().status, 409);
        let (_, backup) = s.change(ID, None, Some(&damaged()), true).unwrap();
        assert_eq!(std::fs::read(backup.unwrap()).unwrap(), [0xff, 0xfe]);
        assert!(!path.exists());
        assert!(s.change(ID, None, Some(&old), true).is_err());
        std::fs::write(&path, br#"{"model":"other"}"#).unwrap();
        assert!(s.change(ID, None, Some(&damaged()), true).is_err());
        let mut f = LaunchFile::new(ID, EngineId::LlamaCpp);
        std::fs::write(&path, serde_json::to_vec(&f).unwrap()).unwrap();
        let valid = s.read(ID).unwrap().unwrap();
        assert!(s.change(ID, None, Some(&valid.fingerprint), true).is_err());
        f.extra_args = vec!["--host".into(), "0.0.0.0".into()];
        assert!(s.write(ID, &f, Some(&valid.fingerprint), true).is_err());
        assert_eq!(s.read(ID).unwrap().unwrap(), valid);
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(matches!(s.read(ID), Err(ParamError::Io(_))));
    }
}
