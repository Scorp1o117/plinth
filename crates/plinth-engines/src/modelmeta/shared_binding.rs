//! Explicit binding of one shared companion GGUF to several selected model rows.
//!
//! This is an opt-in layer over the existing per-model [`ModelStore`] settings.
//! A caller names the companion library id and every target model id itself;
//! nothing is discovered from names, file extension guesses or folder layout.
//! The companion bytes stay where the library lists them. Only the existing
//! per-model `plinth.model.json` settings are written, and only when the
//! requested role has no explicit choice for that model yet.
//!
//! * Vision uses [`ModelStore::set_mmproj`] (`MmprojSetting::File`).
//! * PLE uses [`ModelStore::set_ple_gguf_with_model_path`], so the existing
//!   model-context validation and refusal codes apply per model.
//! * Draft uses a named [`LaunchProfile`]'s existing `draft_model` field. When
//!   a model had no profiles at all, the new profile becomes its default so a
//!   plain launch uses it; an existing default profile or explicit `Off`
//!   drafting choice is never replaced.
//!
//! Existing explicit choices for a different file, vision `Off`, drafting
//! `Off`, or another profile's PLE choice are preserved and reported as
//! `KeptExisting`; re-running a binding is idempotent (`AlreadyBound`).
//! No model or companion file is copied, moved, deleted or rewritten.
//!
//! A batch of roles for one confirmed import is planned together, holds every
//! distinct target folder's lock before the first write, and merges all changes
//! of one folder into one atomic settings write. Folders are deduplicated and
//! ordered by their real filesystem identity, not by a lower-cased path string:
//! case-distinct directories on a case-sensitive filesystem stay separate,
//! while two spellings of one directory on Windows take one lock only.
//!
//! On a failed write, rollback only restores a folder whose current file is
//! provably still the exact bytes and file identity this transaction wrote.
//! Modified, removed, replaced or unverifiable files are preserved and
//! reported as conflicts; the failure carries a fresh re-read of the requested
//! bindings and recovery details for the UI.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::*;
use crate::manage::resolve_model;
use crate::types::Drafting;

/// Which companion role one explicit binding targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedCompanionRole {
    /// The MTP/draft GGUF read by llama.cpp (`LaunchProfile::draft_model`).
    Draft,
    /// The vision projector GGUF (`ModelMeta::mmproj`).
    Vision,
    /// The PLE table GGUF read by Strata's GGUF route (`ModelMeta::ple_gguf`).
    Ple,
}

/// What happened to one selected model in a binding request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindingState {
    /// The existing settings interface saved the explicit binding.
    Bound,
    /// The model already had this exact explicit binding; nothing was written.
    AlreadyBound,
    /// An explicit user choice was left untouched; the sentence says why.
    KeptExisting(String),
    /// This model cannot take the binding; the sentence is the existing validation refusal.
    Refused(String),
}

/// One selected model's result inside a [`BindingReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelBinding {
    pub model: String,
    pub state: BindingState,
}

/// Result of one explicit shared-companion binding request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingReport {
    pub role: SharedCompanionRole,
    pub companion: String,
    pub models: Vec<ModelBinding>,
}

impl BindingReport {
    pub fn bound(&self) -> usize {
        self.models
            .iter()
            .filter(|m| m.state == BindingState::Bound)
            .count()
    }

    pub fn already_bound(&self) -> usize {
        self.models
            .iter()
            .filter(|m| m.state == BindingState::AlreadyBound)
            .count()
    }

    pub fn kept_existing(&self) -> usize {
        self.models
            .iter()
            .filter(|m| matches!(m.state, BindingState::KeptExisting(_)))
            .count()
    }

    pub fn refused(&self) -> usize {
        self.models
            .iter()
            .filter(|m| matches!(m.state, BindingState::Refused(_)))
            .count()
    }

    pub fn model(&self, id: &str) -> Option<&ModelBinding> {
        self.models.iter().find(|m| m.model == id)
    }
}

/// One role request in a merged multi-model, multi-role transaction.
#[derive(Debug, Clone)]
pub struct SharedBindingJob {
    pub role: SharedCompanionRole,
    pub companion: String,
    pub models: Vec<String>,
    pub draft_profile: Option<String>,
    /// Exact selected model paths for PLE validation (verified mixed-split source aliases); keyed by model id.
    pub ple_model_paths: BTreeMap<String, PathBuf>,
}

/// Bind one shared vision projector GGUF to the selected model rows.
pub fn bind_shared_vision(
    store: &ModelStore,
    companion: &str,
    models: &[String],
) -> Result<BindingReport, ManageError> {
    let mut reports = bind_shared_batch(
        store,
        &[SharedBindingJob {
            role: SharedCompanionRole::Vision,
            companion: companion.to_string(),
            models: models.to_vec(),
            draft_profile: None,
            ple_model_paths: BTreeMap::new(),
        }],
    )?;
    Ok(reports.remove(0))
}

/// Bind one shared PLE table GGUF to the selected model rows.
pub fn bind_shared_ple(
    store: &ModelStore,
    companion: &str,
    models: &[String],
) -> Result<BindingReport, ManageError> {
    let mut reports = bind_shared_batch(
        store,
        &[SharedBindingJob {
            role: SharedCompanionRole::Ple,
            companion: companion.to_string(),
            models: models.to_vec(),
            draft_profile: None,
            ple_model_paths: BTreeMap::new(),
        }],
    )?;
    Ok(reports.remove(0))
}

/// Bind one shared PLE table GGUF to explicitly selected model rows, using each exact row id's
/// already-resolved #364 model path when the caller supplies one.
///
/// `model_paths` is keyed by the exact target library id; a value is used only for that id and
/// never matched by basename, folder or companion name. A target without an entry falls back to
/// the row's ordinary library path, matching [`bind_shared_ple`]. The paths are validation context
/// only: the saved settings still store the target id and companion id, not an absolute path.
pub fn bind_shared_ple_with_model_paths(
    store: &ModelStore,
    companion: &str,
    models: &[String],
    model_paths: &BTreeMap<String, PathBuf>,
) -> Result<BindingReport, ManageError> {
    let mut reports = bind_shared_batch(
        store,
        &[SharedBindingJob {
            role: SharedCompanionRole::Ple,
            companion: companion.to_string(),
            models: models.to_vec(),
            draft_profile: None,
            ple_model_paths: model_paths.clone(),
        }],
    )?;
    Ok(reports.remove(0))
}

/// Bind one shared MTP/draft GGUF to the selected model rows through the named
/// existing launch profile. Each model keeps its other profile fields.
pub fn bind_shared_draft(
    store: &ModelStore,
    companion: &str,
    models: &[String],
    profile: &str,
) -> Result<BindingReport, ManageError> {
    let mut reports = bind_shared_batch(
        store,
        &[SharedBindingJob {
            role: SharedCompanionRole::Draft,
            companion: companion.to_string(),
            models: models.to_vec(),
            draft_profile: Some(profile.to_string()),
            ple_model_paths: BTreeMap::new(),
        }],
    )?;
    Ok(reports.remove(0))
}

fn invalid(message: impl Into<String>) -> ManageError {
    ManageError::new(422, Code::InvalidModelSettings, message)
}

struct Target {
    model: String,
    dir: PathBuf,
    rel: String,
    dir_key: String,
}

struct ResolvedJob {
    role: SharedCompanionRole,
    companion: String,
    companion_path: PathBuf,
    profile: Option<String>,
    targets: Vec<Target>,
}

struct LockedFolder {
    dir: PathBuf,
    original: Option<Vec<u8>>,
    folder: FolderFile,
    dirty: bool,
}

struct FolderEdit {
    dir: PathBuf,
    original: Option<Vec<u8>>,
    folder: FolderFile,
    models: Vec<String>,
}

#[derive(Clone)]
struct Planned {
    model: String,
    dir_key: String,
    rel: String,
    state: BindingState,
    changed: bool,
}

#[derive(Debug, Clone)]
struct WrittenStamp {
    bytes: Vec<u8>,
    identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum WrittenCheck {
    StillOurs,
    Conflict { kind: &'static str, detail: String },
}

#[derive(Debug, Clone)]
struct RollbackConflict {
    dir: PathBuf,
    kind: &'static str,
    detail: String,
}

#[derive(Debug, Clone)]
enum FolderOutcome {
    RolledBack,
    Conflict { kind: String, detail: String },
    RollbackFailed(String),
    WriteFailed(String),
    NotAttempted,
}

#[derive(Clone, Copy)]
enum FailureStage {
    Lock,
    Write,
}

fn folder_key(dir: &Path) -> Result<String, ManageError> {
    directory_identity_token(dir).map_err(|e| {
        ManageError::new(
            500,
            Code::SettingsNotSaved,
            format!(
                "cannot identify the settings folder {}: {e}; no shared companion binding was written",
                dir.display()
            ),
        )
    })
}

fn file_identity_token(path: &Path) -> Result<String, String> {
    #[cfg(windows)]
    {
        plinth_runtime::filelock::identity_of(path)
            .map(|id| id.token())
            .map_err(|e| e.to_string())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
        Ok(format!("{:x}-{:016x}", meta.dev(), meta.ino()))
    }
    #[cfg(not(any(windows, unix)))]
    {
        let meta = std::fs::symlink_metadata(path)
            .map_err(|e| format!("cannot inspect {}: {e}", path.display()))?;
        Ok(format!("fallback:{}", meta.len()))
    }
}

fn role_effective(
    role: SharedCompanionRole,
    companion: &str,
    profile: Option<&str>,
    meta: &ModelMeta,
) -> bool {
    match role {
        SharedCompanionRole::Vision => {
            meta.mmproj
                == MmprojSetting::File {
                    file: companion.to_string(),
                }
        }
        SharedCompanionRole::Ple => meta.ple_gguf.as_deref() == Some(companion),
        SharedCompanionRole::Draft => profile
            .and_then(|name| meta.profile(name))
            .is_some_and(|p| {
                p.tuning.drafting != Some(Drafting::Off)
                    && p.draft_model.as_deref() == Some(companion)
            }),
    }
}

fn role_name(role: SharedCompanionRole) -> &'static str {
    match role {
        SharedCompanionRole::Draft => "draft",
        SharedCompanionRole::Vision => "vision",
        SharedCompanionRole::Ple => "ple",
    }
}

fn report(role: SharedCompanionRole, companion: &str, plans: &[Planned]) -> BindingReport {
    BindingReport {
        role,
        companion: companion.to_string(),
        models: plans
            .iter()
            .map(|p| ModelBinding {
                model: p.model.clone(),
                state: p.state.clone(),
            })
            .collect(),
    }
}

fn plan_one(
    lib: &Library,
    role: SharedCompanionRole,
    companion: &str,
    companion_path: &Path,
    draft_profile: Option<&str>,
    model: &str,
    meta: &ModelMeta,
    model_path: &Path,
) -> (BindingState, Option<ModelMeta>) {
    match role {
        SharedCompanionRole::Vision => match &meta.mmproj {
            MmprojSetting::File { file } if file == companion => (BindingState::AlreadyBound, None),
            MmprojSetting::File { file } => (
                BindingState::KeptExisting(format!("vision is already bound to {file:?}")),
                None,
            ),
            MmprojSetting::Off => (
                BindingState::KeptExisting("vision is explicitly off".into()),
                None,
            ),
            MmprojSetting::Auto => {
                let mut candidate = meta.clone();
                candidate.mmproj = MmprojSetting::File {
                    file: companion.to_string(),
                };
                match candidate.validate() {
                    Ok(()) => (BindingState::Bound, Some(candidate)),
                    Err(e) => (BindingState::Refused(e), None),
                }
            }
        },
        SharedCompanionRole::Ple => match meta.ple_gguf.as_deref() {
            Some(file) if file == companion => (BindingState::AlreadyBound, None),
            Some(file) => (
                BindingState::KeptExisting(format!(
                    "this model already chooses PLE file {file:?}"
                )),
                None,
            ),
            None => {
                if let Some(profile) = meta
                    .profiles
                    .iter()
                    .find(|p| p.ple_gguf.as_deref().is_some_and(|file| file != companion))
                {
                    let file = profile.ple_gguf.as_deref().unwrap_or_default();
                    (
                        BindingState::KeptExisting(format!(
                            "profile {:?} already chooses PLE file {file:?}",
                            profile.name
                        )),
                        None,
                    )
                } else {
                    match validate_ple_choice(lib, model, companion_path, Some(model_path)) {
                        Ok(_) => {
                            let mut candidate = meta.clone();
                            candidate.ple_gguf = Some(companion.to_string());
                            match candidate.validate() {
                                Ok(()) => (BindingState::Bound, Some(candidate)),
                                Err(e) => (BindingState::Refused(e), None),
                            }
                        }
                        Err(e) => (BindingState::Refused(e.to_string()), None),
                    }
                }
            }
        },
        SharedCompanionRole::Draft => {
            let profile_name = draft_profile.expect("validated above");
            match meta.profile(profile_name).cloned() {
                Some(mut existing) => {
                    if existing.tuning.drafting == Some(Drafting::Off) {
                        (
                            BindingState::KeptExisting(format!(
                                "profile {:?} explicitly disables drafting",
                                existing.name
                            )),
                            None,
                        )
                    } else {
                        match existing.draft_model.as_deref() {
                            Some(file) if file == companion => (BindingState::AlreadyBound, None),
                            Some(file) => (
                                BindingState::KeptExisting(format!(
                                    "profile {:?} already binds draft model {file:?}",
                                    existing.name
                                )),
                                None,
                            ),
                            None => {
                                existing.draft_model = Some(companion.to_string());
                                let mut candidate = meta.clone();
                                if let Some(slot) = candidate
                                    .profiles
                                    .iter_mut()
                                    .find(|p| p.name == existing.name)
                                {
                                    *slot = existing.clone();
                                } else {
                                    candidate.profiles.push(existing.clone());
                                }
                                match candidate.validate() {
                                    Ok(()) => (BindingState::Bound, Some(candidate)),
                                    Err(e) => (BindingState::Refused(e), None),
                                }
                            }
                        }
                    }
                }
                None => {
                    if meta.profiles.len() >= MAX_PROFILES {
                        (
                            BindingState::Refused(format!(
                                "a model can have at most {MAX_PROFILES} saved launch profiles"
                            )),
                            None,
                        )
                    } else {
                        let mut profile = LaunchProfile::new(profile_name);
                        profile.draft_model = Some(companion.to_string());
                        let mut candidate = meta.clone();
                        candidate.profiles.push(profile.clone());
                        let make_default =
                            meta.profiles.is_empty() && meta.default_profile.is_none();
                        if make_default {
                            candidate.default_profile = Some(profile.name.clone());
                        }
                        match candidate.validate() {
                            Ok(()) => (BindingState::Bound, Some(candidate)),
                            Err(e) => (BindingState::Refused(e), None),
                        }
                    }
                }
            }
        }
    }
}

/// Restore the exact original snapshot bytes, or remove a settings file that did not exist before
/// the transaction. Callers verify first that the target still holds this transaction's write.
fn restore_snapshot(dir: &Path, original: Option<&[u8]>) -> Result<(), String> {
    let target = dir.join(FILE_NAME);
    match original {
        Some(bytes) => {
            let tmp = dir.join(format!("{FILE_NAME}.tmp"));
            std::fs::write(&tmp, bytes)
                .map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
            std::fs::rename(&tmp, &target).map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("cannot replace {}: {e}", target.display())
            })
        }
        None => match std::fs::remove_file(&target) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("cannot remove {}: {e}", target.display())),
        },
    }
}

fn write_atomic_capture(dir: &Path, f: &FolderFile) -> Result<WrittenStamp, String> {
    let target = dir.join(FILE_NAME);
    let tmp = dir.join(format!("{FILE_NAME}.tmp"));
    let bytes = serde_json::to_vec_pretty(f).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, &bytes).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    let identity = file_identity_token(&tmp).map_err(|e| {
        format!(
            "cannot read the file identity of {} after writing it: {e}; the target was not replaced",
            tmp.display()
        )
    })?;
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("cannot replace {}: {e}", target.display())
    })?;
    Ok(WrittenStamp { bytes, identity })
}

fn check_written_file(dir: &Path, stamp: &WrittenStamp) -> WrittenCheck {
    let target = dir.join(FILE_NAME);
    let meta = match std::fs::symlink_metadata(&target) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return WrittenCheck::Conflict {
                kind: "external_removed",
                detail: format!(
                    "{} was removed after this transaction wrote it; it was left absent",
                    target.display()
                ),
            }
        }
        Err(e) => {
            return WrittenCheck::Conflict {
                kind: "uncertain",
                detail: format!("cannot inspect {}: {e}; it was left unchanged", target.display()),
            }
        }
    };
    if !meta.file_type().is_file() {
        return WrittenCheck::Conflict {
            kind: "uncertain",
            detail: format!(
                "{} is no longer a regular file; it was left as found",
                target.display()
            ),
        };
    }
    let identity = match file_identity_token(&target) {
        Ok(id) => id,
        Err(e) => {
            return WrittenCheck::Conflict {
                kind: "uncertain",
                detail: format!(
                    "cannot read the file identity of {}: {e}; it was left unchanged",
                    target.display()
                ),
            }
        }
    };
    let bytes = match std::fs::read(&target) {
        Ok(b) => b,
        Err(e) => {
            return WrittenCheck::Conflict {
                kind: "uncertain",
                detail: format!("cannot read {}: {e}; it was left unchanged", target.display()),
            }
        }
    };
    if identity != stamp.identity {
        return WrittenCheck::Conflict {
            kind: "external_replaced",
            detail: format!(
                "{} was replaced after this transaction wrote it; the replacement was kept",
                target.display()
            ),
        };
    }
    if bytes != stamp.bytes {
        return WrittenCheck::Conflict {
            kind: "external_modified",
            detail: format!(
                "{} was changed after this transaction wrote it; the newer value was kept",
                target.display()
            ),
        };
    }
    WrittenCheck::StillOurs
}

fn commit_failure(
    models: &[String],
    failed_dir: &Path,
    write_error: String,
    rollback_errors: &[(PathBuf, String)],
    rollback_conflicts: &[RollbackConflict],
    restored_folders: &[PathBuf],
) -> ManageError {
    let mut message = write_error.clone();
    if !restored_folders.is_empty() {
        message.push_str(&format!(
            "; restored {} earlier settings file(s) from their original bytes",
            restored_folders.len()
        ));
    }
    if !rollback_conflicts.is_empty() {
        let details = rollback_conflicts
            .iter()
            .map(|c| format!("{}: {}", c.dir.display(), c.detail))
            .collect::<Vec<_>>()
            .join("; ");
        message.push_str(&format!(
            "; kept {} changed or uncertain earlier settings file(s) without overwriting them: {details}; review the listed files before retrying",
            rollback_conflicts.len()
        ));
    }
    if !rollback_errors.is_empty() {
        let details = rollback_errors
            .iter()
            .map(|(dir, err)| format!("{}: {err}", dir.display()))
            .collect::<Vec<_>>()
            .join("; ");
        message.push_str(&format!(
            "; rollback failed for {} earlier settings file(s): {details}; those files may need manual repair",
            rollback_errors.len()
        ));
    }
    if restored_folders.is_empty() && rollback_conflicts.is_empty() && rollback_errors.is_empty() {
        message.push_str("; no earlier settings file had been written");
    }
    let mut e = ManageError::new(500, Code::SettingsNotSaved, message);
    if let Some(model) = models.first() {
        e = e.with("model", model.clone());
    }
    let rollback_state = if rollback_conflicts.is_empty() && rollback_errors.is_empty() {
        "restored"
    } else if rollback_conflicts.is_empty() {
        "failed"
    } else {
        "conflict"
    };
    e.params.insert(
        "rollback".into(),
        serde_json::Value::String(rollback_state.into()),
    );
    e.params.insert(
        "write_failed".into(),
        serde_json::json!({
            "folder": failed_dir.display().to_string(),
            "error": write_error,
        }),
    );
    if !restored_folders.is_empty() {
        e.params.insert(
            "restored_folders".into(),
            serde_json::Value::Array(
                restored_folders
                    .iter()
                    .map(|d| serde_json::Value::String(d.display().to_string()))
                    .collect(),
            ),
        );
    }
    if !rollback_conflicts.is_empty() {
        let conflicts: Vec<serde_json::Value> = rollback_conflicts
            .iter()
            .map(|c| {
                serde_json::json!({
                    "folder": c.dir.display().to_string(),
                    "kind": c.kind,
                    "detail": c.detail,
                })
            })
            .collect();
        e.params.insert(
            "rollback_conflicts".into(),
            serde_json::Value::Array(conflicts),
        );
    }
    if !rollback_errors.is_empty() {
        let failed: Vec<serde_json::Value> = rollback_errors
            .iter()
            .map(|(dir, err)| {
                serde_json::json!({
                    "folder": dir.display().to_string(),
                    "error": err,
                })
            })
            .collect();
        e.params.insert(
            "rollback_failed".into(),
            serde_json::Value::Array(failed),
        );
    }
    e
}

fn apply_dirty(
    edits: &[FolderEdit],
    write: &mut dyn FnMut(&Path, &FolderFile) -> Result<WrittenStamp, String>,
    check: &mut dyn FnMut(&Path, &WrittenStamp) -> WrittenCheck,
    restore: &mut dyn FnMut(&Path, Option<&[u8]>) -> Result<(), String>,
) -> Result<(), ManageError> {
    let mut written: Vec<(&FolderEdit, WrittenStamp)> = Vec::new();
    for edit in edits {
        match write(&edit.dir, &edit.folder) {
            Ok(stamp) => written.push((edit, stamp)),
            Err(write_error) => {
                let mut rollback_errors = Vec::new();
                let mut rollback_conflicts = Vec::new();
                let mut restored_folders = Vec::new();
                for (done, stamp) in written.iter().rev() {
                    match check(&done.dir, stamp) {
                        WrittenCheck::StillOurs => {
                            match restore(&done.dir, done.original.as_deref()) {
                                Ok(()) => restored_folders.push(done.dir.clone()),
                                Err(rollback_err) => {
                                    rollback_errors.push((done.dir.clone(), rollback_err))
                                }
                            }
                        }
                        WrittenCheck::Conflict { kind, detail } => {
                            rollback_conflicts.push(RollbackConflict {
                                dir: done.dir.clone(),
                                kind,
                                detail,
                            })
                        }
                    }
                }
                return Err(commit_failure(
                    &edit.models,
                    &edit.dir,
                    write_error,
                    &rollback_errors,
                    &rollback_conflicts,
                    &restored_folders,
                ));
            }
        }
    }
    Ok(())
}

fn outcomes_from_apply_error(e: &ManageError, edits: &[FolderEdit]) -> BTreeMap<PathBuf, FolderOutcome> {
    let mut out: BTreeMap<PathBuf, FolderOutcome> = edits
        .iter()
        .map(|edit| (edit.dir.clone(), FolderOutcome::NotAttempted))
        .collect();
    if let Some(w) = e.params.get("write_failed") {
        if let Some(folder) = w["folder"].as_str() {
            out.insert(
                PathBuf::from(folder),
                FolderOutcome::WriteFailed(w["error"].as_str().unwrap_or("").to_string()),
            );
        }
    }
    if let Some(arr) = e.params.get("restored_folders").and_then(Value::as_array) {
        for v in arr {
            if let Some(folder) = v.as_str() {
                out.insert(PathBuf::from(folder), FolderOutcome::RolledBack);
            }
        }
    }
    if let Some(arr) = e.params.get("rollback_conflicts").and_then(Value::as_array) {
        for v in arr {
            if let Some(folder) = v["folder"].as_str() {
                out.insert(
                    PathBuf::from(folder),
                    FolderOutcome::Conflict {
                        kind: v["kind"].as_str().unwrap_or("uncertain").to_string(),
                        detail: v["detail"].as_str().unwrap_or("").to_string(),
                    },
                );
            }
        }
    }
    if let Some(arr) = e.params.get("rollback_failed").and_then(Value::as_array) {
        for v in arr {
            if let Some(folder) = v["folder"].as_str() {
                out.insert(
                    PathBuf::from(folder),
                    FolderOutcome::RollbackFailed(
                        v["error"].as_str().unwrap_or("").to_string(),
                    ),
                );
            }
        }
    }
    out
}

fn build_failure_info(
    store: &ModelStore,
    jobs: &[ResolvedJob],
    plans_by_job: &[Vec<Planned>],
    dir_paths: &BTreeMap<String, PathBuf>,
    outcomes: &BTreeMap<PathBuf, FolderOutcome>,
    stage: FailureStage,
) -> Value {
    let mut applied: Vec<Value> = Vec::new();
    let mut unapplied: Vec<Value> = Vec::new();
    let mut conflicts: Vec<Value> = Vec::new();
    let mut applied_count = 0usize;
    let mut rollback_failed_count = 0usize;

    for (folder, outcome) in outcomes {
        match outcome {
            FolderOutcome::Conflict { kind, detail } => conflicts.push(serde_json::json!({
                "folder": folder.display().to_string(),
                "kind": kind,
                "detail": detail,
            })),
            FolderOutcome::RollbackFailed(error) => {
                rollback_failed_count += 1;
                conflicts.push(serde_json::json!({
                    "folder": folder.display().to_string(),
                    "kind": "restore_failed",
                    "detail": error,
                }));
            }
            _ => {}
        }
    }

    for (ji, job) in jobs.iter().enumerate() {
        let plans = plans_by_job.get(ji).map(Vec::as_slice).unwrap_or(&[]);
        for plan in plans {
            let profile = job.profile.as_deref();
            let folder_path = dir_paths.get(&plan.dir_key).cloned();
            let outcome = folder_path
                .as_ref()
                .and_then(|p| outcomes.get(p))
                .cloned();
            let actual = store.get(&plan.model).ok();
            let effective = actual
                .as_ref()
                .is_some_and(|meta| role_effective(job.role, &job.companion, profile, meta));
            let base = |state: &str, reason: Option<&str>, detail: Option<String>| {
                serde_json::json!({
                    "role": role_name(job.role),
                    "companion": job.companion,
                    "profile": job.profile,
                    "model": plan.model,
                    "state": state,
                    "reason": reason,
                    "detail": detail,
                })
            };
            match &plan.state {
                BindingState::Bound => {
                    if effective {
                        applied_count += 1;
                        applied.push(base("applied", None, None));
                    } else {
                        let (reason, detail) = match stage {
                            FailureStage::Lock => ("lock_failed", None),
                            FailureStage::Write => match outcome {
                                Some(FolderOutcome::RolledBack) => ("rolled_back", None),
                                Some(FolderOutcome::Conflict { kind, detail }) => {
                                    ("conflict_preserved", Some(format!("{kind}: {detail}")))
                                }
                                Some(FolderOutcome::RollbackFailed(err)) => {
                                    ("rollback_failed", Some(err))
                                }
                                Some(FolderOutcome::WriteFailed(err)) => {
                                    ("write_failed", Some(err))
                                }
                                Some(FolderOutcome::NotAttempted) | None => {
                                    ("not_attempted", None)
                                }
                            },
                        };
                        unapplied.push(base("not_applied", Some(reason), detail));
                    }
                }
                BindingState::AlreadyBound => {
                    if effective {
                        applied_count += 1;
                        applied.push(base("already_bound", None, None));
                    } else {
                        let reason = match stage {
                            FailureStage::Lock => "lock_failed",
                            FailureStage::Write => match outcome {
                                Some(FolderOutcome::Conflict { .. }) => "conflict_preserved",
                                Some(FolderOutcome::RollbackFailed(_)) => "rollback_failed",
                                Some(FolderOutcome::RolledBack) => "rolled_back",
                                Some(FolderOutcome::WriteFailed(_)) => "write_failed",
                                _ => "uncertain",
                            },
                        };
                        unapplied.push(base("not_applied", Some(reason), None));
                    }
                }
                BindingState::KeptExisting(detail) => {
                    unapplied.push(base(
                        "kept_existing",
                        Some("kept_existing"),
                        Some(detail.clone()),
                    ));
                }
                BindingState::Refused(detail) => {
                    unapplied.push(base(
                        "refused",
                        Some("refused"),
                        Some(detail.clone()),
                    ));
                }
            }
        }
    }

    let unapplied_bound = unapplied
        .iter()
        .any(|item| item["state"].as_str() == Some("not_applied"));
    let state = if applied_count == 0 && conflicts.is_empty() && rollback_failed_count == 0 {
        match stage {
            FailureStage::Lock => "nothing_applied",
            FailureStage::Write => "rolled_back",
        }
    } else if applied_count > 0 && unapplied_bound {
        "partial"
    } else if !conflicts.is_empty() && applied_count == 0 {
        "rollback_conflict"
    } else if rollback_failed_count > 0 && applied_count == 0 {
        "rollback_failed"
    } else if applied_count == 0 {
        "nothing_applied"
    } else if unapplied.is_empty() {
        "applied"
    } else {
        "partial"
    };

    serde_json::json!({
        "state": state,
        "stage": match stage { FailureStage::Lock => "lock", FailureStage::Write => "write" },
        "applied": applied,
        "unapplied": unapplied,
        "conflicts": conflicts,
        "reread": true,
    })
}

/// Bind one or more shared companion roles for one confirmed import as one merged transaction:
/// plan every role/model first, acquire every distinct target folder lock in actual filesystem
/// identity order before writing, re-read and re-plan inside the locks, merge each folder's
/// entries into one atomic write, and roll back with content/identity checks on failure.
pub fn bind_shared_batch(
    store: &ModelStore,
    jobs: &[SharedBindingJob],
) -> Result<Vec<BindingReport>, ManageError> {
    if jobs.is_empty() {
        return Ok(Vec::new());
    }
    let mut resolved_jobs: Vec<ResolvedJob> = Vec::with_capacity(jobs.len());
    for job in jobs {
        if job.models.is_empty() {
            return Err(invalid(
                "choose at least one model to bind the shared companion to",
            ));
        }
        if matches!(job.role, SharedCompanionRole::Draft)
            && job
                .draft_profile
                .as_deref()
                .is_none_or(|name| name.trim().is_empty() || name.chars().any(char::is_control))
        {
            return Err(invalid(
                "a non-empty profile name is required to bind a shared draft model",
            ));
        }
        // Resolve the exact user-named companion once; never search by filename.
        let companion_path = resolve_model_file(&store.lib, &job.companion).map_err(|m| {
            ManageError::new(
                404,
                Code::ModelNotFound,
                format!(
                    "the shared companion {:?} is not a file in the model library: {m}",
                    job.companion
                ),
            )
        })?;
        let mut seen = BTreeSet::new();
        let mut targets = Vec::new();
        for model in &job.models {
            if !seen.insert(model.clone()) {
                continue;
            }
            resolve_model(&store.lib, model)?;
            let (dir, rel) = crate::manage::model_folder(&store.lib, model);
            let dir_key = folder_key(&dir)?;
            targets.push(Target {
                model: model.clone(),
                dir,
                rel,
                dir_key,
            });
        }
        resolved_jobs.push(ResolvedJob {
            role: job.role,
            companion: job.companion.clone(),
            companion_path,
            profile: job.draft_profile.clone(),
            targets,
        });
    }

    // Preflight every role and model before any lock is created or any file is written.
    let mut working_pre: BTreeMap<(String, String), ModelMeta> = BTreeMap::new();
    let mut pre_plans: Vec<Vec<Planned>> = Vec::with_capacity(resolved_jobs.len());
    for (ji, rjob) in resolved_jobs.iter().enumerate() {
        let job = &jobs[ji];
        let mut plans = Vec::new();
        for target in &rjob.targets {
            let key = (target.dir_key.clone(), target.rel.clone());
            let meta = if let Some(existing) = working_pre.get(&key) {
                existing.clone()
            } else {
                let meta = store.get(&target.model)?;
                working_pre.insert(key.clone(), meta.clone());
                meta
            };
            let model_path = match job.ple_model_paths.get(&target.model) {
                Some(path) if rjob.role == SharedCompanionRole::Ple => path.clone(),
                _ => resolve_model(&store.lib, &target.model)?,
            };
            let (state, new_meta) = plan_one(
                &store.lib,
                rjob.role,
                &rjob.companion,
                &rjob.companion_path,
                rjob.profile.as_deref(),
                &target.model,
                &meta,
                &model_path,
            );
            let changed = new_meta.is_some();
            if let Some(new_meta) = new_meta {
                working_pre.insert(key, new_meta);
            }
            plans.push(Planned {
                model: target.model.clone(),
                dir_key: target.dir_key.clone(),
                rel: target.rel.clone(),
                state,
                changed,
            });
        }
        pre_plans.push(plans);
    }
    let reports_from = |plans_by_job: &[Vec<Planned>]| -> Vec<BindingReport> {
        plans_by_job
            .iter()
            .enumerate()
            .map(|(ji, plans)| {
                report(
                    resolved_jobs[ji].role,
                    &resolved_jobs[ji].companion,
                    plans,
                )
            })
            .collect()
    };
    if !pre_plans.iter().flatten().any(|p| p.changed) {
        return Ok(reports_from(&pre_plans));
    }

    // Acquire every distinct target folder lock once, ordered by actual filesystem identity.
    let mut dirs: BTreeMap<String, (PathBuf, String)> = BTreeMap::new();
    for rjob in &resolved_jobs {
        for target in &rjob.targets {
            dirs.entry(target.dir_key.clone())
                .or_insert_with(|| (target.dir.clone(), target.model.clone()));
        }
    }
    let dir_paths: BTreeMap<String, PathBuf> = dirs
        .iter()
        .map(|(key, (dir, _))| (key.clone(), dir.clone()))
        .collect();
    let mut locks: Vec<SettingsWriteLock> = Vec::new();
    for (key, (dir, first_model)) in &dirs {
        match SettingsWriteLock::acquire(dir) {
            Ok(lock) => locks.push(lock),
            Err(mut e) => {
                let shared = build_failure_info(
                    store,
                    &resolved_jobs,
                    &pre_plans,
                    &dir_paths,
                    &BTreeMap::new(),
                    FailureStage::Lock,
                );
                e.params.insert("shared_binding".into(), shared);
                e.params.insert("model".into(), Value::String(first_model.clone()));
                let _ = key;
                return Err(e);
            }
        }
    }

    let mut locked: BTreeMap<String, LockedFolder> = BTreeMap::new();
    for (key, (dir, _first_model)) in &dirs {
        let path = dir.join(FILE_NAME);
        let original = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => {
                return Err(invalid(format!("{} cannot be read: {e}", path.display())));
            }
        };
        let folder = read_folder(dir).map_err(invalid)?;
        locked.insert(
            key.clone(),
            LockedFolder {
                dir: dir.clone(),
                original,
                folder,
                dirty: false,
            },
        );
    }

    // Re-read and re-plan every target inside the held locks, merging roles per model in request order.
    let mut working_meta: BTreeMap<(String, String), ModelMeta> = BTreeMap::new();
    let mut loaded_keys: BTreeMap<(String, String), Option<String>> = BTreeMap::new();
    let mut plans_by_job: Vec<Vec<Planned>> = vec![Vec::new(); resolved_jobs.len()];
    for (ji, rjob) in resolved_jobs.iter().enumerate() {
        let job = &jobs[ji];
        for target in &rjob.targets {
            let key = (target.dir_key.clone(), target.rel.clone());
            if !working_meta.contains_key(&key) {
                let folder = locked.get(&target.dir_key).expect("locked folder");
                let loaded = lookup_entry(&folder.folder, &folder.dir, &target.rel)
                    .map_err(invalid)?;
                let meta = match &loaded {
                    Some((entry_key, value)) => {
                        meta_from_value(value, entry_key, &folder.dir).map_err(invalid)?
                    }
                    None => ModelMeta::default(),
                };
                working_meta.insert(key.clone(), meta);
                loaded_keys.insert(key.clone(), loaded.map(|(entry_key, _)| entry_key));
            }
            let meta = working_meta.get(&key).expect("working meta").clone();
            let model_path = match job.ple_model_paths.get(&target.model) {
                Some(path) if rjob.role == SharedCompanionRole::Ple => path.clone(),
                _ => resolve_model(&store.lib, &target.model)?,
            };
            let (state, new_meta) = plan_one(
                &store.lib,
                rjob.role,
                &rjob.companion,
                &rjob.companion_path,
                rjob.profile.as_deref(),
                &target.model,
                &meta,
                &model_path,
            );
            let changed = new_meta.is_some();
            if let Some(new_meta) = new_meta {
                working_meta.insert(key, new_meta);
            }
            plans_by_job[ji].push(Planned {
                model: target.model.clone(),
                dir_key: target.dir_key.clone(),
                rel: target.rel.clone(),
                state,
                changed,
            });
        }
    }
    if !plans_by_job.iter().flatten().any(|p| p.changed) {
        drop(locks);
        return Ok(reports_from(&plans_by_job));
    }

    // Merge all target entries of one real folder into that folder's single atomic write.
    let mut edits: Vec<FolderEdit> = Vec::new();
    for (key, mut state) in locked.into_iter() {
        let changed_plans: Vec<&Planned> = plans_by_job
            .iter()
            .flatten()
            .filter(|p| p.dir_key == key && p.changed)
            .collect();
        if changed_plans.is_empty() {
            continue;
        }
        let rels: BTreeSet<String> = changed_plans.iter().map(|p| p.rel.clone()).collect();
        for rel in &rels {
            let new_meta = working_meta
                .get(&(key.clone(), rel.clone()))
                .expect("planned meta");
            if let Some(old_key) = loaded_keys
                .get(&(key.clone(), rel.clone()))
                .and_then(|old| old.as_deref())
                .filter(|old| *old != rel)
            {
                state.folder.models.remove(old_key);
            }
            if new_meta == &ModelMeta::default() {
                state.folder.models.remove(rel);
            } else {
                state.folder.models.insert(
                    rel.clone(),
                    serde_json::to_value(new_meta).map_err(|e| invalid(e.to_string()))?,
                );
            }
        }
        state.folder.schema = SCHEMA;
        let would_skip = state.folder.models.is_empty() && state.original.is_none();
        if !would_skip {
            state.dirty = true;
        }
        if state.dirty {
            let mut models: Vec<String> = changed_plans
                .iter()
                .map(|p| p.model.clone())
                .collect();
            models.sort();
            models.dedup();
            edits.push(FolderEdit {
                dir: state.dir,
                original: state.original,
                folder: state.folder,
                models,
            });
        }
    }
    if edits.is_empty() {
        drop(locks);
        return Ok(reports_from(&plans_by_job));
    }

    let mut writer = |dir: &Path, folder: &FolderFile| write_atomic_capture(dir, folder);
    let mut checker = |dir: &Path, stamp: &WrittenStamp| check_written_file(dir, stamp);
    let mut restorer = |dir: &Path, original: Option<&[u8]>| restore_snapshot(dir, original);
    match apply_dirty(&edits, &mut writer, &mut checker, &mut restorer) {
        Ok(()) => {
            drop(locks);
            Ok(reports_from(&plans_by_job))
        }
        Err(mut e) => {
            let outcomes = outcomes_from_apply_error(&e, &edits);
            let shared = build_failure_info(
                store,
                &resolved_jobs,
                &plans_by_job,
                &dir_paths,
                &outcomes,
                FailureStage::Write,
            );
            e.params.insert("shared_binding".into(), shared);
            drop(locks);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::SideInputs;
    use crate::modelmeta::{
        resolve_draft_with, resolve_launch_with_params, resolve_ple,
        resolve_ple_with_model_path, MmprojChoice, ModelStore,
    };
    use crate::types::EngineId;
    use plinth_core::hash::sha256_file;
    use std::collections::BTreeMap;
    use std::path::Path;

    const Q4: &str = "local/Mixed/main/Model-Q4_K_M.gguf";
    const Q8: &str = "local/Mixed/main/Model-Q8_0.gguf";
    const DRAFT: &str = "local/SharedAssets/main/companion-a.gguf";
    const VISION: &str = "local/SharedAssets/main/companion-b.gguf";
    const PLE: &str = "local/SharedAssets/main/companion-c.gguf";
    const PROFILE: &str = "Shared MTP";

    fn write(path: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn model_bytes(fill: u8) -> Vec<u8> {
        let mut bytes = crate::gguf::testutil::Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.embedding_length_per_layer_input", 128)
            .u32_array("qwen4exp.ple.head_offsets", &[0, 10])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[10, 10])
            .tensor("blk.0.attn_q.weight")
            .build();
        if let Some(last) = bytes.last_mut() {
            *last ^= fill;
        }
        bytes
    }

    fn ple_bytes(fill: u8) -> Vec<u8> {
        let table = (128u64 / 32 * 34 * 32) as usize;
        let mut bytes = crate::gguf::testutil::Builder::new()
            .tensor_typed(crate::qwen4::PLE_TENSOR, &[128, 32], 8, 0)
            .data(table)
            .build();
        if let Some(last) = bytes.last_mut() {
            *last ^= fill;
        }
        bytes
    }

    fn attachment_bytes() -> Vec<u8> {
        crate::gguf::testutil::Builder::new()
            .str("general.architecture", "clip")
            .tensor("mm.0.weight")
            .build()
    }

    fn library_with_shared_companions() -> (tempfile::TempDir, Library) {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        write(&lib.root().join("models").join(Q4), &model_bytes(4));
        write(&lib.root().join("models").join(Q8), &model_bytes(8));
        write(&lib.root().join("models").join(DRAFT), &{
            let mut b = crate::gguf::testutil::Builder::new()
                .str("general.architecture", "qwen4exp")
                .u32("qwen4exp.nextn_predict_layers", 1)
                .tensor("blk.99.nextn.eh_proj.weight")
                .build();
            if let Some(last) = b.last_mut() {
                *last ^= 0x11;
            }
            b
        });
        write(&lib.root().join("models").join(VISION), &attachment_bytes());
        write(&lib.root().join("models").join(PLE), &ple_bytes(0x33));
        (temp, lib)
    }

    fn digest_tree(root: &Path) -> BTreeMap<String, String> {
        fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if path.is_dir() {
                    walk(root, &path, out);
                } else if path.file_name().and_then(|n| n.to_str()) != Some(FILE_NAME)
                    && path.file_name().and_then(|n| n.to_str()) != Some("plinth.model.json.lock")
                {
                    out.insert(rel, sha256_file(&path).unwrap().0);
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    fn ids() -> Vec<String> {
        vec![Q4.to_string(), Q8.to_string()]
    }

    #[test]
    fn q4_and_q8_explicitly_bind_shared_mtp_vision_and_ple_and_survive_reopen() {
        let (_temp, lib) = library_with_shared_companions();
        // Before any explicit binding, the shared files in another folder are not paired by name/auto lookup.
        let params = tempfile::tempdir().unwrap();
        for id in [Q4, Q8] {
            let auto =
                resolve_launch_with_params(&lib, id, None, false, Some(params.path())).unwrap();
            assert_eq!(auto.options.mmproj, None, "{id}");
            assert_eq!(auto.draft, None, "{id}");
            assert_eq!(auto.ple, None, "{id}");
            let model_path = lib.root().join("models").join(id);
            assert_eq!(
                resolve_draft_with(
                    &lib,
                    None,
                    SideInputs::for_engine(EngineId::LlamaCpp),
                    &model_path,
                    None
                )
                .unwrap(),
                None
            );
        }
        let before = digest_tree(&lib.root().join("models"));
        let settings_before = lib
            .root()
            .join("models/local/Mixed/main")
            .join(FILE_NAME)
            .exists();
        assert!(
            !settings_before,
            "no per-model settings exist before the explicit binding"
        );

        let store = ModelStore::new(&lib);
        for report in [
            bind_shared_vision(&store, VISION, &ids()).unwrap(),
            bind_shared_ple(&store, PLE, &ids()).unwrap(),
            bind_shared_draft(&store, DRAFT, &ids(), PROFILE).unwrap(),
        ] {
            assert_eq!(report.bound(), 2, "{report:?}");
            assert_eq!(report.refused(), 0, "{report:?}");
            assert_eq!(report.kept_existing(), 0, "{report:?}");
        }

        // Only settings files in the model folder were added; every data/companion byte stays put and no copy appears.
        let after = digest_tree(&lib.root().join("models"));
        assert_eq!(
            before, after,
            "binding changed model or companion bytes or copied/moved files"
        );
        assert!(!lib
            .root()
            .join("models/local/SharedAssets/main")
            .join(FILE_NAME)
            .exists());
        let raw: serde_json::Value = serde_json::from_slice(
            &std::fs::read(lib.root().join("models/local/Mixed/main").join(FILE_NAME)).unwrap(),
        )
        .unwrap();
        let keys: Vec<&str> = raw["models"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            ["Model-Q4_K_M.gguf", "Model-Q8_0.gguf"],
            "same-folder Q4 and Q8 keep separate settings entries"
        );
        let settings_bytes =
            std::fs::read(lib.root().join("models/local/Mixed/main").join(FILE_NAME)).unwrap();

        // Simulate application restart: drop the store and open a fresh Library/ModelStore view.
        drop(store);
        let reopened = Library::new(lib.root());
        let store = ModelStore::new(&reopened);
        for id in [Q4, Q8] {
            let meta = store.get(id).unwrap();
            assert_eq!(
                meta.mmproj,
                MmprojSetting::File {
                    file: VISION.into()
                }
            );
            assert_eq!(meta.ple_gguf.as_deref(), Some(PLE));
            assert_eq!(meta.default_profile.as_deref(), Some(PROFILE), "{id}");
            let launch = resolve_launch_with_params(
                &reopened,
                id,
                Some(PROFILE),
                false,
                Some(params.path()),
            )
            .unwrap();
            match launch.options.mmproj {
                Some(MmprojChoice::File(path)) => {
                    assert_eq!(path, reopened.root().join("models").join(VISION))
                }
                other => panic!("unexpected vision choice {other:?}"),
            }
            assert_eq!(launch.draft.as_deref(), Some(DRAFT));
            // PLE is a model-level setting, so resolve_ple uses meta.ple_gguf before empty profile fields.
            assert_eq!(launch.ple, None);
            let resolved_draft = resolve_draft_with(
                &reopened,
                launch.draft.as_deref(),
                SideInputs::for_engine(EngineId::LlamaCpp),
                &launch.model_path,
                launch.options.tuning.drafting,
            )
            .unwrap();
            assert_eq!(
                resolved_draft,
                Some(reopened.root().join("models").join(DRAFT))
            );
            let resolved_ple = resolve_ple(
                &reopened,
                id,
                &meta,
                launch.ple.as_deref(),
                SideInputs::for_engine(EngineId::Strata),
            )
            .unwrap();
            assert_eq!(resolved_ple, Some(reopened.root().join("models").join(PLE)));
        }
        // Reopen/resolve is read-only and a repeated binding is idempotent.
        assert_eq!(
            std::fs::read(
                reopened
                    .root()
                    .join("models/local/Mixed/main")
                    .join(FILE_NAME)
            )
            .unwrap(),
            settings_bytes
        );
        let again = bind_shared_draft(&store, DRAFT, &ids(), PROFILE).unwrap();
        assert_eq!((again.bound(), again.already_bound()), (0, 2));
        let again = bind_shared_vision(&store, VISION, &ids()).unwrap();
        assert_eq!((again.bound(), again.already_bound()), (0, 2));
        let again = bind_shared_ple(&store, PLE, &ids()).unwrap();
        assert_eq!((again.bound(), again.already_bound()), (0, 2));
        assert_eq!(
            std::fs::read(
                reopened
                    .root()
                    .join("models/local/Mixed/main")
                    .join(FILE_NAME)
            )
            .unwrap(),
            settings_bytes
        );
    }

    #[test]
    fn existing_explicit_choices_are_preserved_per_model() {
        let (_temp, lib) = library_with_shared_companions();
        let other_vision = "local/SharedAssets/main/other-vision.gguf";
        let other_ple = "local/SharedAssets/main/other-ple.gguf";
        let other_draft = "local/SharedAssets/main/other-draft.gguf";
        for (id, bytes) in [
            (other_vision, attachment_bytes()),
            (other_draft, attachment_bytes()),
            (other_ple, ple_bytes(0x44)),
        ] {
            write(&lib.root().join("models").join(id), &bytes);
        }
        let store = ModelStore::new(&lib);
        store.set_mmproj(Q4, MmprojSetting::Off).unwrap();
        store.set_ple_gguf(Q4, Some(other_ple)).unwrap();
        let mut off = LaunchProfile::new(PROFILE);
        off.tuning.drafting = Some(Drafting::Off);
        store.save_profile(Q4, off).unwrap();
        store
            .set_mmproj(
                Q8,
                MmprojSetting::File {
                    file: other_vision.into(),
                },
            )
            .unwrap();
        let mut bound = LaunchProfile::new(PROFILE);
        bound.draft_model = Some(other_draft.into());
        store.save_profile(Q8, bound).unwrap();

        let vision = bind_shared_vision(&store, VISION, &ids()).unwrap();
        assert_eq!(
            (vision.bound(), vision.kept_existing()),
            (0, 2),
            "{vision:?}"
        );
        let ple = bind_shared_ple(&store, PLE, &ids()).unwrap();
        assert_eq!((ple.bound(), ple.kept_existing()), (1, 1), "{ple:?}");
        assert!(matches!(
            ple.model(Q4).unwrap().state,
            BindingState::KeptExisting(_)
        ));
        assert_eq!(ple.model(Q8).unwrap().state, BindingState::Bound);
        let draft = bind_shared_draft(&store, DRAFT, &ids(), PROFILE).unwrap();
        assert_eq!((draft.bound(), draft.kept_existing()), (0, 2), "{draft:?}");
        let q4 = store.get(Q4).unwrap();
        assert_eq!(q4.mmproj, MmprojSetting::Off);
        assert_eq!(q4.ple_gguf.as_deref(), Some(other_ple));
        assert_eq!(
            q4.profile(PROFILE).unwrap().tuning.drafting,
            Some(Drafting::Off)
        );
        assert_eq!(q4.profile(PROFILE).unwrap().draft_model, None);
        let q8 = store.get(Q8).unwrap();
        assert_eq!(
            q8.mmproj,
            MmprojSetting::File {
                file: other_vision.into()
            }
        );
        assert_eq!(q8.ple_gguf.as_deref(), Some(PLE));
        assert_eq!(
            q8.profile(PROFILE).unwrap().draft_model.as_deref(),
            Some(other_draft)
        );

        // Updating an existing profile changes only draft_model, keeps its fields, and a new
        // profile on a model with a saved default never replaces that default.
        let mut tuned = LaunchProfile::new("Tuned");
        tuned.context = Some(4096);
        tuned.gpu_layers = Some(12);
        store.save_profile(Q8, tuned.clone()).unwrap();
        store.set_default_profile(Q8, Some("Tuned")).unwrap();
        let update = bind_shared_draft(&store, DRAFT, &[Q8.to_string()], "Tuned").unwrap();
        assert_eq!(update.bound(), 1, "{update:?}");
        let after = store.get(Q8).unwrap();
        assert_eq!(after.default_profile.as_deref(), Some("Tuned"));
        let updated = after.profile("Tuned").unwrap();
        assert_eq!(updated.draft_model.as_deref(), Some(DRAFT));
        assert_eq!(
            (updated.context, updated.gpu_layers, updated.preset),
            (Some(4096), Some(12), tuned.preset)
        );
        let extra = bind_shared_vision(&store, VISION, &[Q8.to_string()]).unwrap();
        assert_eq!(extra.kept_existing(), 1);
        let new_profile = bind_shared_draft(&store, DRAFT, &[Q8.to_string()], "Extra MTP").unwrap();
        assert_eq!(new_profile.bound(), 1, "{new_profile:?}");
        let after = store.get(Q8).unwrap();
        assert_eq!(
            after.default_profile.as_deref(),
            Some("Tuned"),
            "creating a new profile keeps the saved default"
        );
        assert_eq!(
            after.profile("Extra MTP").unwrap().draft_model.as_deref(),
            Some(DRAFT)
        );
    }

    #[test]
    fn invalid_ple_and_missing_companion_do_not_write_settings() {
        let (_temp, lib) = library_with_shared_companions();
        let bad_ple = "local/SharedAssets/main/not-ple.gguf";
        let storage = crate::gguf::testutil::Builder::new()
            .str("general.architecture", "llama")
            .tensor("t")
            .build();
        write(&lib.root().join("models").join(bad_ple), &storage);
        let store = ModelStore::new(&lib);
        let before = digest_tree(&lib.root().join("models"));
        let report = bind_shared_ple(&store, bad_ple, &ids()).unwrap();
        assert_eq!(report.refused(), 2, "{report:?}");
        assert_eq!(report.bound(), 0);
        assert!(!lib
            .root()
            .join("models/local/Mixed/main")
            .join(FILE_NAME)
            .exists());
        assert_eq!(digest_tree(&lib.root().join("models")), before);

        let err =
            bind_shared_vision(&store, "local/SharedAssets/main/missing.gguf", &ids()).unwrap_err();
        assert_eq!(err.code, "model_not_found");
        assert!(bind_shared_draft(&store, DRAFT, &ids(), " ").is_err());
        assert!(!lib
            .root()
            .join("models/local/Mixed/main")
            .join(FILE_NAME)
            .exists());
    }

    #[test]
    fn mid_write_failure_rolls_back_exact_bytes_and_retry_succeeds() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        let q4 = "local/Alpha/main/Model-Q4_K_M.gguf";
        let q8 = "local/Zeta/main/Model-Q8_0.gguf";
        write(&lib.root().join("models").join(q4), &model_bytes(4));
        write(&lib.root().join("models").join(q8), &model_bytes(8));
        write(&lib.root().join("models").join(VISION), &attachment_bytes());
        let alpha_dir = lib.root().join("models/local/Alpha/main");
        let zeta_dir = lib.root().join("models/local/Zeta/main");
        // Custom formatting and an unknown top-level field must survive a rollback byte-for-byte.
        let alpha_original = b"{\n  \"schema\": 1,\n  \"future_top\": 7,\n  \"models\": {\n    \"Model-Q4_K_M.gguf\": {\"auto_load\": \"deny\"},\n    \"Other.gguf\": {\"future\": true}\n  }\n}";
        let zeta_original = b"{\n  \"schema\": 1,\n  \"future_top\": 9,\n  \"models\": {\n    \"Model-Q8_0.gguf\": {\"auto_load\": \"deny\"},\n    \"Other.gguf\": {\"future\": true}\n  }\n}";
        std::fs::write(alpha_dir.join(FILE_NAME), alpha_original).unwrap();
        std::fs::write(zeta_dir.join(FILE_NAME), zeta_original).unwrap();
        // The folders are written in actual filesystem identity order; make the later one fail with a real
        // filesystem error (its fixed temp path is a directory) so the earlier one must roll back.
        let mut order = vec![alpha_dir.clone(), zeta_dir.clone()];
        order.sort_by_key(|d| directory_identity_token(d).unwrap());
        let failing = order.pop().unwrap();
        let earlier = order.pop().unwrap();
        std::fs::create_dir_all(failing.join(format!("{FILE_NAME}.tmp"))).unwrap();
        let store = ModelStore::new(&lib);
        let before_sources = digest_tree(&lib.root().join("models"));
        let models = vec![q8.to_string(), q4.to_string()];
        let err = bind_shared_vision(&store, VISION, &models).unwrap_err();
        assert_eq!(err.code, "settings_not_saved", "{err:?}");
        assert_eq!(
            err.params.get("rollback").and_then(|v| v.as_str()),
            Some("restored"),
            "{err:?}"
        );
        assert!(err.message.contains("restored 1 earlier settings file"), "{err:?}");
        assert_eq!(
            std::fs::read(alpha_dir.join(FILE_NAME)).unwrap(),
            alpha_original,
            "rollback must restore the exact original snapshot bytes"
        );
        assert_eq!(
            std::fs::read(zeta_dir.join(FILE_NAME)).unwrap(),
            zeta_original,
            "the failing folder must keep its original snapshot"
        );
        assert!(failing.join(format!("{FILE_NAME}.tmp")).is_dir(), "the external temp-path obstacle was preserved");
        assert!(!earlier.join(format!("{FILE_NAME}.tmp")).exists());
        let shared = err.params.get("shared_binding").expect("fresh failure report");
        assert_eq!(shared["reread"], true);
        assert_eq!(shared["applied"].as_array().unwrap().len(), 0, "{shared}");
        assert_eq!(shared["unapplied"].as_array().unwrap().len(), 2, "{shared}");
        assert!(shared["unapplied"].as_array().unwrap().iter().any(|i| i["reason"] == "rolled_back"), "{shared}");
        assert!(shared["unapplied"].as_array().unwrap().iter().any(|i| i["reason"] == "write_failed"), "{shared}");
        assert_eq!(digest_tree(&lib.root().join("models")), before_sources);
        // Remove the real obstacle and retry the same request; it must succeed cleanly.
        std::fs::remove_dir(failing.join(format!("{FILE_NAME}.tmp"))).unwrap();
        let retry = bind_shared_vision(&store, VISION, &models).unwrap();
        assert_eq!(retry.bound(), 2, "{retry:?}");
        assert_eq!(
            store.get(q4).unwrap().mmproj,
            MmprojSetting::File {
                file: VISION.into()
            }
        );
        assert_eq!(
            store.get(q8).unwrap().mmproj,
            MmprojSetting::File {
                file: VISION.into()
            }
        );
        assert_eq!(digest_tree(&lib.root().join("models")), before_sources);
    }

    #[test]
    fn rollback_errors_are_reported_explicitly() {
        let dir1 = PathBuf::from("rollback-test/alpha");
        let dir2 = PathBuf::from("rollback-test/zeta");
        let edits = vec![
            FolderEdit {
                dir: dir1.clone(),
                original: None,
                folder: FolderFile {
                    schema: SCHEMA,
                    models: BTreeMap::new(),
                },
                models: vec!["m1".into()],
            },
            FolderEdit {
                dir: dir2,
                original: None,
                folder: FolderFile {
                    schema: SCHEMA,
                    models: BTreeMap::new(),
                },
                models: vec!["m2".into()],
            },
        ];
        let mut calls = 0;
        let mut writer = |_dir: &Path, _folder: &FolderFile| -> Result<WrittenStamp, String> {
            calls += 1;
            if calls == 1 {
                Ok(WrittenStamp { bytes: Vec::new(), identity: "stamp".into() })
            } else {
                Err("disk full (simulated write failure)".into())
            }
        };
        let mut checker = |_dir: &Path, _stamp: &WrittenStamp| WrittenCheck::StillOurs;
        let mut restore_calls = 0;
        let mut restorer = |_dir: &Path, _original: Option<&[u8]>| -> Result<(), String> {
            restore_calls += 1;
            Err("restore denied (simulated rollback failure)".into())
        };
        let err = apply_dirty(&edits, &mut writer, &mut checker, &mut restorer).unwrap_err();
        assert_eq!(restore_calls, 1);
        assert_eq!(err.code, "settings_not_saved");
        assert_eq!(
            err.params.get("model").and_then(|v| v.as_str()),
            Some("m2")
        );
        assert_eq!(
            err.params.get("rollback").and_then(|v| v.as_str()),
            Some("failed")
        );
        assert!(err.message.contains("disk full (simulated write failure)"));
        assert!(err
            .message
            .contains("rollback failed for 1 earlier settings file(s)"));
        assert!(err
            .message
            .contains("restore denied (simulated rollback failure)"));
        let failed = err
            .params
            .get("rollback_failed")
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(failed.len(), 1);
        assert!(failed[0]["folder"]
            .as_str()
            .is_some_and(|folder| folder.ends_with("alpha")));
        assert_eq!(
            failed[0]["error"].as_str(),
            Some("restore denied (simulated rollback failure)")
        );
    }

    #[test]
    fn concurrent_update_before_lock_is_revalidated_not_overwritten() {
        use std::fs::OpenOptions;
        use std::time::Duration;
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        let q4 = "local/Alpha/main/Model-Q4_K_M.gguf";
        let q8 = "local/Zeta/main/Model-Q8_0.gguf";
        write(&lib.root().join("models").join(q4), &model_bytes(4));
        write(&lib.root().join("models").join(q8), &model_bytes(8));
        write(&lib.root().join("models").join(VISION), &attachment_bytes());
        let zeta_dir = lib.root().join("models/local/Zeta/main");
        std::fs::create_dir_all(&zeta_dir).unwrap();
        let held = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(zeta_dir.join(format!("{FILE_NAME}.lock")))
            .unwrap();
        held.try_lock().unwrap();
        let store = ModelStore::new(&lib);
        let thread_store = store.clone();
        let models = vec![q8.to_string(), q4.to_string()];
        let handle = std::thread::spawn(move || {
            bind_shared_vision(&thread_store, VISION, &models)
        });
        // A concurrent explicit Off lands before the held lock is released; whichever identity order the
        // transaction uses, it re-reads inside the locks and keeps that value.
        std::thread::sleep(Duration::from_millis(80));
        let concurrent = b"{\"schema\":1,\"models\":{\"Model-Q8_0.gguf\":{\"mmproj\":{\"mode\":\"none\"}}}}";
        std::fs::write(zeta_dir.join(FILE_NAME), concurrent).unwrap();
        drop(held);
        let report = handle.join().unwrap().unwrap();
        assert_eq!(report.bound(), 1, "{report:?}");
        assert_eq!(report.kept_existing(), 1, "{report:?}");
        assert!(matches!(
            report.model(q8).unwrap().state,
            BindingState::KeptExisting(_)
        ));
        assert_eq!(report.model(q4).unwrap().state, BindingState::Bound);
        assert_eq!(
            std::fs::read(zeta_dir.join(FILE_NAME)).unwrap(),
            concurrent,
            "a concurrent explicit Off must be preserved byte-for-byte"
        );
        assert_eq!(
            store.get(q4).unwrap().mmproj,
            MmprojSetting::File {
                file: VISION.into()
            }
        );
        assert_eq!(store.get(q8).unwrap().mmproj, MmprojSetting::Off);
    }

    fn mixed_split_fixture() -> (
        tempfile::TempDir,
        Library,
        &'static str,
        PathBuf,
        Vec<u8>,
        Vec<u8>,
        Vec<u8>,
    ) {
        use crate::gguf::testutil::Builder;
        const ROW: &str = "local/MixedShard/imported/set-00001-of-00003.gguf";
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        let first = Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("qwen4exp.embedding_length", 2048)
            .u32("qwen4exp.embedding_length_per_layer_input", 128)
            .u32_array("qwen4exp.ple.head_offsets", &[0, 10])
            .u32_array("qwen4exp.ple.head_vocab_sizes", &[10, 10])
            .u32("split.no", 0)
            .u32("split.count", 3)
            .u32("split.tensors.count", 3)
            .tensor("blk.0.attn_q.weight")
            .build();
        let middle = Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("split.no", 1)
            .u32("split.count", 3)
            .u32("split.tensors.count", 3)
            .tensor("blk.1.attn_q.weight")
            .build();
        let last = Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("split.no", 2)
            .u32("split.count", 3)
            .u32("split.tensors.count", 3)
            .tensor("blk.2.attn_q.weight")
            .build();
        let lib_dir = lib.root().join("models/local/MixedShard/imported");
        write(&lib_dir.join("set-00001-of-00003.gguf"), &first);
        let source_dir = temp.path().join("elsewhere/Split");
        write(&source_dir.join("set-00001-of-00003.gguf"), &first);
        write(&source_dir.join("set-00002-of-00003.gguf"), &middle);
        write(&source_dir.join("set-00003-of-00003.gguf"), &last);
        write(&lib.root().join("models").join(PLE), &ple_bytes(0x33));
        (
            temp,
            lib,
            ROW,
            source_dir.join("set-00001-of-00003.gguf"),
            first,
            middle,
            last,
        )
    }

    #[test]
    fn mixed_split_shared_ple_uses_explicit_selected_path_and_reopens_with_it() {
        let (_temp, lib, row, selected, first, middle, last) = mixed_split_fixture();
        let store = ModelStore::new(&lib);
        let settings_path = lib
            .root()
            .join("models/local/MixedShard/imported")
            .join(FILE_NAME);
        let before = digest_tree(&lib.root().join("models"));
        // A bare row id resolves to the library first shard whose pieces 2/3 are absent: no name guessing or fallback.
        let raw = bind_shared_ple(&store, PLE, &[row.to_string()]).unwrap();
        assert_eq!((raw.bound(), raw.refused()), (0, 1), "{raw:?}");
        assert!(!settings_path.exists());
        let mut wrong = BTreeMap::new();
        wrong.insert("set-00001-of-00003.gguf".to_string(), selected.clone());
        wrong.insert(
            "local/Other/imported/set-00001-of-00003.gguf".to_string(),
            selected.clone(),
        );
        let refused =
            bind_shared_ple_with_model_paths(&store, PLE, &[row.to_string()], &wrong).unwrap();
        assert_eq!((refused.bound(), refused.refused()), (0, 1), "{refused:?}");
        assert!(!settings_path.exists());
        let mut paths = BTreeMap::new();
        paths.insert(row.to_string(), selected.clone());
        let bound =
            bind_shared_ple_with_model_paths(&store, PLE, &[row.to_string()], &paths).unwrap();
        assert_eq!(bound.bound(), 1, "{bound:?}");
        let settings_bytes = std::fs::read(&settings_path).unwrap();
        // Reopen: the row id is still the saved identity; only the explicit selected path resolves the mixed split.
        let reopened = Library::new(lib.root());
        let meta = ModelStore::new(&reopened).get(row).unwrap();
        assert_eq!(meta.ple_gguf.as_deref(), Some(PLE));
        let side = SideInputs::for_engine(EngineId::Strata);
        assert!(
            resolve_ple(&reopened, row, &meta, None, side).is_err(),
            "the bare library first shard must not be accepted without the explicit selected path"
        );
        let resolved = resolve_ple_with_model_path(
            &reopened,
            row,
            &meta,
            None,
            side,
            Some(&selected),
        )
        .unwrap();
        assert_eq!(resolved, Some(reopened.root().join("models").join(PLE)));
        assert_eq!(
            std::fs::read(&settings_path).unwrap(),
            settings_bytes,
            "reopen resolution wrote settings"
        );
        assert_eq!(
            digest_tree(&lib.root().join("models")),
            before,
            "binding changed or copied model/companion bytes"
        );
        assert_eq!(std::fs::read(&selected).unwrap(), first);
        assert_eq!(
            std::fs::read(selected.with_file_name("set-00002-of-00003.gguf")).unwrap(),
            middle
        );
        assert_eq!(
            std::fs::read(selected.with_file_name("set-00003-of-00003.gguf")).unwrap(),
            last
        );
    }

    #[test]
    fn mixed_split_explicit_ple_choice_is_preserved() {
        let (_temp, lib, row, selected, ..) = mixed_split_fixture();
        let other_ple = "local/SharedAssets/main/other-ple.gguf";
        write(&lib.root().join("models").join(other_ple), &ple_bytes(0x44));
        let store = ModelStore::new(&lib);
        store
            .set_ple_gguf_with_model_path(row, Some(other_ple), Some(&selected))
            .unwrap();
        let settings_path = lib
            .root()
            .join("models/local/MixedShard/imported")
            .join(FILE_NAME);
        let bytes = std::fs::read(&settings_path).unwrap();
        let before = digest_tree(&lib.root().join("models"));
        let mut paths = BTreeMap::new();
        paths.insert(row.to_string(), selected.clone());
        let report =
            bind_shared_ple_with_model_paths(&store, PLE, &[row.to_string()], &paths).unwrap();
        assert_eq!(
            (report.bound(), report.kept_existing()),
            (0, 1),
            "{report:?}"
        );
        assert_eq!(store.get(row).unwrap().ple_gguf.as_deref(), Some(other_ple));
        assert_eq!(
            std::fs::read(&settings_path).unwrap(),
            bytes,
            "explicit PLE choice must not be overwritten"
        );
        assert_eq!(digest_tree(&lib.root().join("models")), before);
        store
            .set_ple_gguf_with_model_path(row, None, Some(&selected))
            .unwrap();
        assert_eq!(store.get(row).unwrap().ple_gguf, None);
        assert_eq!(digest_tree(&lib.root().join("models")), before);
    }

    fn draft_bytes(fill: u8) -> Vec<u8> {
        let mut bytes = crate::gguf::testutil::Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("qwen4exp.nextn_predict_layers", 1)
            .tensor("blk.99.nextn.eh_proj.weight")
            .build();
        if let Some(last) = bytes.last_mut() {
            *last ^= fill;
        }
        bytes
    }

    fn two_folder_fixture() -> (tempfile::TempDir, Library, String, String, String, String) {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        let a = "local/A/main/Model-A.gguf";
        let b = "local/B/main/Model-B.gguf";
        let draft = "local/Shared/main/Model-MTP.gguf";
        let vision = "local/Shared/main/mmproj.gguf";
        write(&lib.root().join("models").join(a), &model_bytes(4));
        write(&lib.root().join("models").join(b), &model_bytes(8));
        write(&lib.root().join("models").join(draft), &draft_bytes(0x11));
        write(&lib.root().join("models").join(vision), &attachment_bytes());
        (
            temp,
            lib,
            a.to_string(),
            b.to_string(),
            draft.to_string(),
            vision.to_string(),
        )
    }

    #[test]
    fn batch_prelocks_all_roles_before_writing_and_reports_reread_items() {
        use std::fs::OpenOptions;
        let (_temp, lib, a, b, draft, vision) = two_folder_fixture();
        let b_dir = lib.root().join("models/local/B/main");
        let held = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(b_dir.join(format!("{FILE_NAME}.lock")))
            .unwrap();
        held.try_lock().unwrap();
        let store = ModelStore::new(&lib);
        let jobs = vec![
            SharedBindingJob {
                role: SharedCompanionRole::Draft,
                companion: draft.clone(),
                models: vec![a.clone()],
                draft_profile: Some("Shared MTP".into()),
                ple_model_paths: BTreeMap::new(),
            },
            SharedBindingJob {
                role: SharedCompanionRole::Vision,
                companion: vision.clone(),
                models: vec![b.clone()],
                draft_profile: None,
                ple_model_paths: BTreeMap::new(),
            },
        ];
        let err = bind_shared_batch(&store, &jobs).unwrap_err();
        assert_eq!(err.code, "settings_not_saved", "{err:?}");
        let shared = err.params.get("shared_binding").expect("failure detail");
        assert_eq!(shared["state"], "nothing_applied", "{shared}");
        assert_eq!(shared["reread"], true);
        assert_eq!(shared["applied"].as_array().unwrap().len(), 0, "{shared}");
        let unapplied = shared["unapplied"].as_array().unwrap();
        assert_eq!(unapplied.len(), 2, "{shared}");
        assert!(unapplied.iter().all(|i| i["reason"] == "lock_failed"), "{shared}");
        assert!(!lib.root().join("models/local/A/main").join(FILE_NAME).exists());
        assert!(!lib.root().join("models/local/B/main").join(FILE_NAME).exists());
        assert_eq!(store.get(&a).unwrap(), ModelMeta::default());
        assert_eq!(store.get(&b).unwrap(), ModelMeta::default());
    }

    #[test]
    fn batch_mid_write_failure_rolls_back_merged_roles_and_reports_items() {
        let (_temp, lib, a, b, draft, vision) = two_folder_fixture();
        let a_dir = lib.root().join("models/local/A/main");
        let b_dir = lib.root().join("models/local/B/main");
        let mut order = vec![a_dir.clone(), b_dir.clone()];
        order.sort_by_key(|d| directory_identity_token(d).unwrap());
        let failing = order.pop().unwrap();
        let earlier = order.pop().unwrap();
        std::fs::create_dir_all(failing.join(format!("{FILE_NAME}.tmp"))).unwrap();
        let before = digest_tree(&lib.root().join("models"));
        let store = ModelStore::new(&lib);
        let jobs = vec![
            SharedBindingJob {
                role: SharedCompanionRole::Draft,
                companion: draft,
                models: vec![a.clone(), b.clone()],
                draft_profile: Some("Shared MTP".into()),
                ple_model_paths: BTreeMap::new(),
            },
            SharedBindingJob {
                role: SharedCompanionRole::Vision,
                companion: vision,
                models: vec![a.clone(), b.clone()],
                draft_profile: None,
                ple_model_paths: BTreeMap::new(),
            },
        ];
        let err = bind_shared_batch(&store, &jobs).unwrap_err();
        assert_eq!(err.params.get("rollback").and_then(Value::as_str), Some("restored"), "{err:?}");
        let shared = err.params.get("shared_binding").expect("failure detail");
        assert_eq!(shared["state"], "rolled_back", "{shared}");
        assert_eq!(shared["applied"].as_array().unwrap().len(), 0, "{shared}");
        let unapplied = shared["unapplied"].as_array().unwrap();
        assert_eq!(unapplied.len(), 4, "{shared}");
        assert_eq!(unapplied.iter().filter(|i| i["reason"] == "rolled_back").count(), 2, "{shared}");
        assert_eq!(unapplied.iter().filter(|i| i["reason"] == "write_failed").count(), 2, "{shared}");
        assert!(!earlier.join(FILE_NAME).exists());
        assert!(!failing.join(FILE_NAME).exists());
        assert!(failing.join(format!("{FILE_NAME}.tmp")).is_dir());
        assert_eq!(digest_tree(&lib.root().join("models")), before);
        assert_eq!(store.get(&a).unwrap(), ModelMeta::default());
        assert_eq!(store.get(&b).unwrap(), ModelMeta::default());
        std::fs::remove_dir(failing.join(format!("{FILE_NAME}.tmp"))).unwrap();
        let reports = bind_shared_batch(&store, &jobs).unwrap();
        assert_eq!(reports.len(), 2);
        assert!(reports.iter().all(|r| r.bound() == 2), "{reports:?}");
        for id in [&a, &b] {
            let meta = store.get(id).unwrap();
            assert_eq!(meta.mmproj, MmprojSetting::File { file: jobs[1].companion.clone() });
            assert_eq!(meta.profile("Shared MTP").unwrap().draft_model.as_deref(), Some(jobs[0].companion.as_str()));
        }
    }

    #[test]
    fn rollback_preserves_changed_file_and_reports_conflict() {
        let temp = tempfile::tempdir().unwrap();
        let dir_a = temp.path().join("a");
        let dir_b = temp.path().join("b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        let empty = || FolderFile { schema: SCHEMA, models: BTreeMap::new() };
        let edits = vec![
            FolderEdit { dir: dir_a.clone(), original: Some(b"original-a".to_vec()), folder: empty(), models: vec!["mA".into()] },
            FolderEdit { dir: dir_b.clone(), original: None, folder: empty(), models: vec!["mB".into()] },
        ];
        let external = b"{\"schema\":1,\"models\":{\"external\":true}}".to_vec();
        let mut calls = 0;
        let mut writer = |dir: &Path, folder: &FolderFile| -> Result<WrittenStamp, String> {
            calls += 1;
            if calls == 1 {
                write_atomic_capture(dir, folder)
            } else {
                std::fs::write(dir_a.join(FILE_NAME), &external).unwrap();
                Err("disk full (simulated write failure)".into())
            }
        };
        let mut checker = |dir: &Path, stamp: &WrittenStamp| check_written_file(dir, stamp);
        let mut restorer = |dir: &Path, original: Option<&[u8]>| restore_snapshot(dir, original);
        let err = apply_dirty(&edits, &mut writer, &mut checker, &mut restorer).unwrap_err();
        assert_eq!(err.params.get("rollback").and_then(Value::as_str), Some("conflict"), "{err:?}");
        assert_eq!(std::fs::read(dir_a.join(FILE_NAME)).unwrap(), external, "the newer external value must survive");
        assert!(!dir_b.join(FILE_NAME).exists());
        assert!(err.message.contains("kept 1 changed or uncertain"), "{err:?}");
        let conflicts = err.params.get("rollback_conflicts").and_then(Value::as_array).unwrap();
        assert_eq!(conflicts.len(), 1, "{err:?}");
        assert_eq!(conflicts[0]["kind"], "external_modified", "{err:?}");
    }

    #[test]
    fn written_stamp_check_distinguishes_external_removal_replacement_and_uncertainty() {
        let temp = tempfile::tempdir().unwrap();
        let empty = FolderFile { schema: SCHEMA, models: BTreeMap::new() };
        let make = |name: &str| {
            let dir = temp.path().join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let stamp = write_atomic_capture(&dir, &empty).unwrap();
            (dir, stamp)
        };
        let (dir, stamp) = make("ours");
        assert_eq!(check_written_file(&dir, &stamp), WrittenCheck::StillOurs);
        let (dir, stamp) = make("modified");
        std::fs::write(dir.join(FILE_NAME), b"changed").unwrap();
        assert!(matches!(check_written_file(&dir, &stamp), WrittenCheck::Conflict { kind: "external_modified", .. }));
        let (dir, stamp) = make("replaced");
        let next = dir.join("replacement.tmp");
        std::fs::write(&next, &stamp.bytes).unwrap();
        std::fs::rename(&next, dir.join(FILE_NAME)).unwrap();
        assert!(matches!(check_written_file(&dir, &stamp), WrittenCheck::Conflict { kind: "external_replaced", .. }));
        let (dir, stamp) = make("removed");
        std::fs::remove_file(dir.join(FILE_NAME)).unwrap();
        assert!(matches!(check_written_file(&dir, &stamp), WrittenCheck::Conflict { kind: "external_removed", .. }));
        let (dir, stamp) = make("uncertain");
        std::fs::remove_file(dir.join(FILE_NAME)).unwrap();
        std::fs::create_dir_all(dir.join(FILE_NAME)).unwrap();
        assert!(matches!(check_written_file(&dir, &stamp), WrittenCheck::Conflict { kind: "uncertain", .. }));
    }

    #[test]
    fn failure_report_lists_only_reread_effective_items_as_applied() {
        let (_temp, lib) = library_with_shared_companions();
        let dir = lib.root().join("models/local/Mixed/main");
        let dir_key = folder_key(&dir).unwrap();
        let jobs = vec![ResolvedJob {
            role: SharedCompanionRole::Vision,
            companion: VISION.into(),
            companion_path: lib.root().join("models").join(VISION),
            profile: None,
            targets: vec![
                Target { model: Q4.into(), dir: dir.clone(), rel: "Model-Q4_K_M.gguf".into(), dir_key: dir_key.clone() },
                Target { model: Q8.into(), dir: dir.clone(), rel: "Model-Q8_0.gguf".into(), dir_key: dir_key.clone() },
            ],
        }];
        let plans = vec![vec![
            Planned { model: Q4.into(), dir_key: dir_key.clone(), rel: "Model-Q4_K_M.gguf".into(), state: BindingState::Bound, changed: true },
            Planned { model: Q8.into(), dir_key: dir_key.clone(), rel: "Model-Q8_0.gguf".into(), state: BindingState::Bound, changed: true },
        ]];
        let dir_paths = BTreeMap::from([(dir_key.clone(), dir.clone())]);
        let mut outcomes = BTreeMap::new();
        outcomes.insert(dir.clone(), FolderOutcome::Conflict { kind: "external_modified".into(), detail: "kept newer value".into() });
        let store = ModelStore::new(&lib);
        let info = build_failure_info(&store, &jobs, &plans, &dir_paths, &outcomes, FailureStage::Write);
        assert_eq!(info["state"], "rollback_conflict", "{info}");
        assert_eq!(info["reread"], true);
        assert_eq!(info["applied"].as_array().unwrap().len(), 0, "{info}");
        assert_eq!(info["unapplied"].as_array().unwrap().len(), 2, "{info}");
        assert!(info["unapplied"].as_array().unwrap().iter().all(|i| i["reason"] == "conflict_preserved"), "{info}");
        assert_eq!(info["conflicts"].as_array().unwrap()[0]["kind"], "external_modified", "{info}");
        assert!(info["conflicts"].as_array().unwrap()[0]["detail"].as_str().is_some_and(|d| d.contains("newer value")));

        // One binding really persisted on disk (for example a newer external value already carries it); the
        // report must classify by the fresh re-read, not assume that every target was rolled back.
        store.set_mmproj(Q4, MmprojSetting::File { file: VISION.into() }).unwrap();
        let info = build_failure_info(&store, &jobs, &plans, &dir_paths, &outcomes, FailureStage::Write);
        assert_eq!(info["state"], "partial", "{info}");
        let applied = info["applied"].as_array().unwrap();
        assert_eq!(applied.len(), 1, "{info}");
        assert_eq!(applied[0]["model"], Q4, "{info}");
        assert_eq!(applied[0]["state"], "applied", "{info}");
        let unapplied = info["unapplied"].as_array().unwrap();
        assert_eq!(unapplied.len(), 1, "{info}");
        assert_eq!(unapplied[0]["model"], Q8, "{info}");
        assert_eq!(unapplied[0]["reason"], "conflict_preserved", "{info}");
    }

    #[cfg(unix)]
    #[test]
    fn case_distinct_directories_are_not_merged() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        let a = "local/Repo/main/Model-A.gguf";
        let b = "local/repo/main/Model-B.gguf";
        let shared = "local/Shared/main/companion.gguf";
        write(&lib.root().join("models").join(a), b"model-a");
        write(&lib.root().join("models").join(b), b"model-b");
        write(&lib.root().join("models").join(shared), &attachment_bytes());
        let store = ModelStore::new(&lib);
        let report = bind_shared_vision(&store, shared, &[a.to_string(), b.to_string()]).unwrap();
        assert_eq!(report.bound(), 2, "{report:?}");
        assert!(lib.root().join("models/local/Repo/main").join(FILE_NAME).is_file());
        assert!(lib.root().join("models/local/repo/main").join(FILE_NAME).is_file());
        let reopened = Library::new(lib.root());
        let store2 = ModelStore::new(&reopened);
        for id in [a, b] {
            assert_eq!(store2.get(id).unwrap().mmproj, MmprojSetting::File { file: shared.into() });
        }
    }

    #[test]
    fn directory_aliases_are_locked_once_and_both_models_bind() {
        #[cfg(windows)]
        use std::process::Command;
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        let real = lib.root().join("models/local/Real/imported");
        write(&real.join("Model-A.gguf"), &model_bytes(4));
        write(&real.join("Model-B.gguf"), &model_bytes(8));
        let shared = "local/Shared/main/companion.gguf";
        write(&lib.root().join("models").join(shared), &attachment_bytes());
        let link_a = lib.root().join("models/local/AliasA/imported");
        let link_b = lib.root().join("models/local/AliasB/imported");
        std::fs::create_dir_all(link_a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(link_b.parent().unwrap()).unwrap();
        #[cfg(windows)]
        {
            let win = |p: &Path| p.to_string_lossy().replace('/', "\\");
            for link in [&link_a, &link_b] {
                let status = Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(win(link))
                    .arg(win(&real))
                    .status()
                    .expect("mklink /J");
                assert!(status.success());
            }
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real, &link_a).unwrap();
            std::os::unix::fs::symlink(&real, &link_b).unwrap();
        }
        let a = "local/AliasA/imported/Model-A.gguf".to_string();
        let b = "local/AliasB/imported/Model-B.gguf".to_string();
        let store = ModelStore::new(&lib);
        let report = bind_shared_vision(&store, shared, &[a.clone(), b.clone()]).unwrap();
        assert_eq!(report.bound(), 2, "{report:?}");
        assert_eq!(store.get(&a).unwrap().mmproj, MmprojSetting::File { file: shared.into() });
        assert_eq!(store.get(&b).unwrap().mmproj, MmprojSetting::File { file: shared.into() });
    }
}
