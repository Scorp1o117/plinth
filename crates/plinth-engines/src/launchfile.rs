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
        for (what, id) in [("the draft model", &self.draft_model), ("the PLE table", &self.ple_gguf)] {
            if let Some(id) = id {
                check_library_id(what, id)?;
            }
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
    /// The file changed on disk since the editor read it. `disk` is the file now, when it can still be parsed.
    Conflict { path: String, disk: Option<Box<Loaded>> },
    /// A path or read/write failure.
    Io(String),
}

impl ParamError {
    pub fn into_manage(self) -> ManageError {
        match self {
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
            if s.is_empty() || s == "." || s == ".." || s.contains('\\') || s.contains(':') {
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

    /// Reads `id`'s file. `Ok(None)` when there is none; `Err` when it is there but not valid.
    pub fn read(&self, id: &str) -> Result<Option<Loaded>, ParamError> {
        let path = self.path_for(id).map_err(ParamError::Invalid)?;
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(ParamError::Io(format!("{} cannot be read: {e}", path.display()))),
        };
        let file = parse(&bytes, &path, id)?;
        let meta = std::fs::metadata(&path).map_err(|e| ParamError::Io(format!("{} cannot be read: {e}", path.display())))?;
        Ok(Some(Loaded { file, fingerprint: fingerprint_of(&bytes, &meta), path: path.display().to_string() }))
    }

    /// Writes `file` for `id`. `expected` is the fingerprint the editor read; when it no longer matches, nothing
    /// is written and the current disk content is returned in the refusal, unless `force` says the person chose
    /// their version deliberately.
    pub fn write(&self, id: &str, file: &LaunchFile, expected: Option<&Fingerprint>, force: bool) -> Result<Loaded, ParamError> {
        if file.model != id {
            return Err(ParamError::Invalid(format!("this file belongs to {:?}, not {id:?}", file.model)));
        }
        file.validate().map_err(ParamError::Invalid)?;
        let path = self.path_for(id).map_err(ParamError::Invalid)?;
        let current = self.read(id)?;
        if !force {
            if let Some(cur) = &current {
                if expected.is_none_or(|e| &cur.fingerprint != e) {
                    return Err(ParamError::Conflict { path: path.display().to_string(), disk: Some(Box::new(cur.clone())) });
                }
            } else if expected.is_some() {
                // the editor read a file that is no longer there: say so instead of silently recreating it
                return Err(ParamError::Conflict { path: path.display().to_string(), disk: None });
            }
        }
        let mut bytes = serde_json::to_vec_pretty(file).map_err(|e| ParamError::Invalid(format!("the launch file cannot be written as JSON: {e}")))?;
        // a trailing newline, so the file ends the way an editor saves it
        bytes.push(10_u8);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| ParamError::Io(format!("{} cannot be created: {e}", dir.display())))?;
        }
        // one writer at a time, through a temporary file and a rename, the same rule the model settings use
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, &bytes).map_err(|e| ParamError::Io(format!("{} cannot be written: {e}", tmp.display())))?;
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            ParamError::Io(format!("{} cannot be replaced: {e}", path.display()))
        })?;
        let meta = std::fs::metadata(&path).map_err(|e| ParamError::Io(format!("{} cannot be read: {e}", path.display())))?;
        Ok(Loaded { file: file.clone(), fingerprint: fingerprint_of(&bytes, &meta), path: path.display().to_string() })
    }

    /// Removes `id`'s file (reset to Plinth's defaults). A file changed outside Plinth is refused like a save.
    pub fn remove(&self, id: &str, expected: Option<&Fingerprint>, force: bool) -> Result<bool, ParamError> {
        let path = self.path_for(id).map_err(ParamError::Invalid)?;
        let current = self.read(id)?;
        let Some(cur) = current else { return Ok(false) };
        if !force && expected.is_none_or(|e| &cur.fingerprint != e) {
            return Err(ParamError::Conflict { path: path.display().to_string(), disk: Some(Box::new(cur)) });
        }
        std::fs::remove_file(&path).map_err(|e| ParamError::Io(format!("{} cannot be removed: {e}", path.display())))?;
        Ok(true)
    }

    /// The file as it is now, for "reload" (same as `read`, named for the route).
    pub fn reload(&self, id: &str) -> Result<Option<Loaded>, ParamError> {
        self.read(id)
    }
}

fn parse(bytes: &[u8], path: &Path, id: &str) -> Result<LaunchFile, ParamError> {
    let v: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| ParamError::Invalid(format!("{} is not valid JSON: {e}", path.display())))?;
    let declared = v.get("schemaVersion").and_then(serde_json::Value::as_u64).unwrap_or(0);
    if declared != u64::from(SCHEMA_VERSION) {
        return Err(ParamError::Invalid(format!(
            "{} has schemaVersion {declared}; this version of Plinth reads {SCHEMA_VERSION}. Update Plinth or move the file away",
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

fn fingerprint_of(bytes: &[u8], meta: &std::fs::Metadata) -> Fingerprint {
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Fingerprint { mtime_ms, size: meta.len(), sha256: hex::encode(Sha256::digest(bytes)) }
}

/// The code a refusal is worded with, so the screen can offer a next step.
pub fn is_conflict(e: &ParamError) -> bool {
    matches!(e, ParamError::Conflict { .. })
}

/// A message with the code of the launch-file store, for tests of the route layer.
pub fn coded(e: ParamError) -> (Code, String) {
    match e {
        ParamError::Invalid(d) => (Code::ParamsFileInvalid, d),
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
        s.write(ID, &f, Some(&first.fingerprint), true).unwrap();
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
        assert!(matches!(s.read(ID).unwrap_err(), ParamError::Invalid(_)));
        std::fs::write(&p, format!(r#"{{"schemaVersion": 1, "model": "{ID}", "context": 12}}"#)).unwrap();
        assert!(coded(s.read(ID).unwrap_err()).1.contains("context"));
        std::fs::write(&p, format!(r#"{{"schemaVersion": 1, "model": "other/model/main/x.gguf"}}"#)).unwrap();
        assert!(coded(s.read(ID).unwrap_err()).1.contains("belongs to"));
    }

    #[test]
    fn reset_refuses_a_file_that_changed_and_force_removes_it() {
        let d = dir();
        let s = LaunchFiles::new(d.path());
        let f = LaunchFile::new(ID, EngineId::LlamaCpp);
        let first = s.write(ID, &f, None, false).unwrap();
        let mut changed = f.clone();
        changed.context = Some(2048);
        std::fs::write(s.path_for(ID).unwrap(), serde_json::to_vec_pretty(&changed).unwrap()).unwrap();
        assert!(s.remove(ID, Some(&first.fingerprint), false).is_err());
        assert!(s.remove(ID, Some(&first.fingerprint), true).unwrap());
        assert!(s.read(ID).unwrap().is_none());
    }

    #[test]
    fn the_hermetic_root_is_what_tests_use_and_the_default_is_the_data_folder() {
        let d = dir();
        assert_eq!(LaunchFiles::new(d.path()).root(), d.path());
        let def = LaunchFiles::default_root().unwrap();
        assert!(def.root().ends_with(DIR));
    }
}
