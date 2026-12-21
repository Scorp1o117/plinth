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
//! of one folder into one staged settings file. Folders are deduplicated and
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

mod recovery;
pub use recovery::check_pending_bindings;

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
    /// Displaced settings still reachable by a writer with an open handle.
    pub recovery_files: Vec<PathBuf>,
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
    original: Option<WrittenStamp>,
    folder: FolderFile,
    dirty: bool,
}

struct FolderEdit {
    dir: PathBuf,
    original: Option<WrittenStamp>,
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
    Ok(plinth_runtime::library::settings_lock::folder_lock_key(dir))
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
                crate::adapter::SideInputs::for_engine(p.engine).draft
                    && p.tuning.drafting != Some(Drafting::Off)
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
        recovery_files: Vec::new(),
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
                    if !crate::adapter::SideInputs::for_engine(existing.engine).draft {
                        return (
                            BindingState::KeptExisting(format!(
                                "profile {:?} uses {:?}, which does not read a GGUF draft",
                                existing.name, existing.engine
                            )),
                            None,
                        );
                    }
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

/// Read the exact file being planned. Never parse a second path lookup as the
/// contents of this snapshot.
fn snapshot(dir: &Path) -> Result<Option<WrittenStamp>, String> {
    use std::io::Read;
    let path = dir.join(FILE_NAME);
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err(format!("{} is not a regular settings file", path.display())),
        Err(e) => return Err(format!("cannot inspect {}: {e}", path.display())),
    }
    let mut file = std::fs::File::open(&path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let identity = plinth_runtime::filelock::file_identity(&file)
        .ok_or_else(|| format!("cannot identify {}", path.display()))?.token();
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    Ok(Some(WrittenStamp { bytes, identity }))
}

fn conflict(detail: String) -> WrittenCheck {
    WrittenCheck::Conflict { kind: "uncertain", detail }
}

fn is_already_exists(error: &std::io::Error) -> bool {
    if error.kind() == std::io::ErrorKind::AlreadyExists {
        return true;
    }
    #[cfg(windows)]
    {
        // ERROR_FILE_EXISTS (80), ERROR_ALREADY_EXISTS (183); raw 17 on Windows
        // is ERROR_NOT_SAME_DEVICE and must stay an explicit publication error.
        matches!(error.raw_os_error(), Some(80 | 183))
    }
    #[cfg(not(windows))]
    {
        // EEXIST on Unix/Linux/macOS.
        matches!(error.raw_os_error(), Some(17))
    }
}

fn retain_recovery_root(retained: &mut Vec<PathBuf>, recovery: &Path) {
    if recovery
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == "forward-entry" || n == "rollback-entry")
    {
        if let Some(root) = recovery.parent() {
            if !retained.iter().any(|p| p == root) {
                retained.push(root.to_path_buf());
            }
        }
    }
}

#[cfg(test)]
mod publish_test_fault {
    use std::cell::RefCell;
    use std::io;

    thread_local! {
        static NEXT: RefCell<Option<(usize, io::Error)>> = const { RefCell::new(None) };
    }

    pub(crate) fn with_fault<R>(
        error: io::Error,
        skip_moves: usize,
        f: impl FnOnce() -> R,
    ) -> R {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                NEXT.with(|slot| *slot.borrow_mut() = None);
            }
        }
        NEXT.with(|slot| *slot.borrow_mut() = Some((skip_moves, error)));
        let reset = Reset;
        let result = f();
        drop(reset);
        result
    }

    pub(super) fn take() -> Option<io::Error> {
        NEXT.with(|slot| {
            let mut slot = slot.borrow_mut();
            if let Some((skip, _)) = slot.as_mut() {
                if *skip == 0 {
                    return Some(slot.take().expect("checked above").1);
                }
                *skip -= 1;
            }
            None
        })
    }
}

fn move_no_replace_for_publish(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(error) = publish_test_fault::take() {
        return Err(error);
    }
    crate::fsretry::move_file_no_replace(from, to)
}

/// Publish a staged settings file without ever overwriting an existing target.
///
/// Every move uses the same-volume atomic no-replace primitive: the first
/// creation moves the staged file to the free public name; replacement first
/// claims the known original into the fresh recovery directory, then moves the
/// staged file to the free public name; a competing version is restored via a
/// fresh same-directory staged copy and the same no-replace move. No hard links
/// are needed, there is no check-then-rename, and an unavailable primitive is
/// an explicit error that keeps the recovery entry for manual inspection.
fn publish_at(
    dir: &Path,
    expected: Option<&WrittenStamp>,
    replacement: Option<&Path>,
    retained: &mut Vec<PathBuf>,
    recovery: PathBuf,
    after_claim: impl FnOnce(),
) -> Result<WrittenCheck, String> {
    let target = dir.join(FILE_NAME);
    let Some(expected) = expected else {
        let source = replacement.ok_or("missing staged settings")?;
        return match move_no_replace_for_publish(source, &target) {
            Ok(()) => Ok(WrittenCheck::StillOurs),
            Err(e) if is_already_exists(&e) => {
                retain_recovery_root(retained, &recovery);
                Err(format!(
                    "cannot create {} without replacement: {e}; any existing entry was kept",
                    target.display()
                ))
            }
            Err(e) => {
                retain_recovery_root(retained, &recovery);
                Err(format!(
                    "cannot create {} without replacing an existing entry: {e}; nothing was overwritten and recovery is kept at {}",
                    target.display(),
                    recovery.display()
                ))
            }
        };
    };

    // Windows share checks also cover handles opened through other hard links.
    // Keep this handle until cleanup. Allow renames so a competing replacement
    // can be claimed and returned without ever deleting the replacement.
    #[cfg(windows)]
    let _guard = {
        use std::os::windows::fs::OpenOptionsExt;
        const SHARE_READ_DELETE: u32 = 1 | 4;
        let file = match std::fs::OpenOptions::new().read(true).share_mode(SHARE_READ_DELETE).open(&target) {
            Ok(file) => file,
            Err(e) => {
                retain_recovery_root(retained, &recovery);
                return Ok(conflict(format!(
                    "cannot exclude writers at {}: {e}; the entry was left in place", target.display()
                )));
            }
        };
        if plinth_runtime::filelock::file_identity(&file).map(|id| id.token()).as_ref() != Some(&expected.identity) {
            retain_recovery_root(retained, &recovery);
            return Ok(WrittenCheck::Conflict {
                kind: "external_replaced",
                detail: format!("a different file was kept at {}", target.display()),
            });
        }
        file
    };

    if let Err(e) = std::fs::create_dir(&recovery) {
        retain_recovery_root(retained, &recovery);
        return Err(format!(
            "cannot prepare recovery in {}: {e}; recovery is kept at {}",
            dir.display(),
            recovery.display()
        ));
    }
    let claimed = recovery.join(FILE_NAME);
    if let Err(e) = move_no_replace_for_publish(&target, &claimed) {
        if is_already_exists(&e) {
            retain_recovery_root(retained, &recovery);
            return Ok(conflict(format!(
                "cannot claim {}: {} already exists; no replacement attempted",
                target.display(),
                claimed.display()
            )));
        }
        if e.kind() == std::io::ErrorKind::NotFound {
            let _ = std::fs::remove_dir(&recovery);
            retain_recovery_root(retained, &recovery);
            return Ok(conflict(format!("cannot claim {}: {e}; no replacement attempted", target.display())));
        }
        retain_recovery_root(retained, &recovery);
        return Err(format!(
            "cannot claim {}: {e}; no replacement attempted; recovery is kept at {}",
            target.display(),
            recovery.display()
        ));
    }
    after_claim();
    let decision = check_written_file(&recovery, expected);
    if let WrittenCheck::Conflict { kind: "uncertain", detail } = &decision {
        return Ok(conflict(format!(
            "cannot verify the displaced entry from {}: {detail}; kept at {}",
            target.display(),
            claimed.display()
        )));
    }
    let ours = decision == WrittenCheck::StillOurs;
    if !ours {
        let kind = match decision {
            WrittenCheck::Conflict { kind, .. } => kind,
            _ => unreachable!(),
        };
        let bytes = match std::fs::read(&claimed) {
            Ok(bytes) => bytes,
            Err(e) => {
                retain_recovery_root(retained, &recovery);
                return Err(format!(
                    "cannot read displaced settings at {}: {e}; kept there for recovery and nothing was overwritten",
                    claimed.display()
                ));
            }
        };
        let staged = match stage(dir, &bytes) {
            Ok(staged) => staged,
            Err(e) => {
                retain_recovery_root(retained, &recovery);
                return Err(format!(
                    "cannot stage preserved settings for {}: {e}; displaced file kept at {}",
                    target.display(),
                    claimed.display()
                ));
            }
        };
        return match move_no_replace_for_publish(staged.path(), &target) {
            Ok(()) => Ok(WrittenCheck::Conflict {
                kind,
                detail: format!(
                    "settings changed; preserved at {} and {}",
                    target.display(),
                    claimed.display()
                ),
            }),
            Err(e) if is_already_exists(&e) => Ok(WrittenCheck::Conflict {
                kind,
                detail: format!(
                    "settings changed; preserved at {} and {}; a concurrent entry at {} was kept",
                    target.display(),
                    claimed.display(),
                    target.display()
                ),
            }),
            Err(e) => {
                retain_recovery_root(retained, &recovery);
                Err(format!(
                    "cannot restore changed settings to {}: {e}; displaced file kept at {}",
                    target.display(),
                    claimed.display()
                ))
            }
        };
    }
    if let Some(source) = replacement {
        match move_no_replace_for_publish(source, &target) {
            Ok(()) => {}
            Err(e) if is_already_exists(&e) => {
                return Ok(conflict(format!(
                    "cannot publish {} without replacing another entry: {e}; displaced file kept at {}",
                    target.display(),
                    claimed.display()
                )));
            }
            Err(e) => {
                retain_recovery_root(retained, &recovery);
                return Err(format!(
                    "cannot publish {}: {e}; displaced file kept at {}",
                    target.display(),
                    claimed.display()
                ));
            }
        }
    } else if !matches!(
        std::fs::symlink_metadata(&target),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound
    ) {
        return Ok(conflict(format!(
            "a new entry at {} was kept; displaced file kept at {}",
            target.display(),
            claimed.display()
        )));
    }
    // POSIX rename/unlink does not exclude a writer holding an open fd. The
    // displaced inode itself must stay named, not a snapshot of its old bytes.
    #[cfg(not(windows))]
    retained.push(claimed.clone());
    #[cfg(windows)]
    if std::fs::remove_file(&claimed).is_err() {
        retained.push(claimed.clone());
    } else {
        let _ = std::fs::remove_dir(&recovery);
    }
    if replacement.is_none()
        && !matches!(
            std::fs::symlink_metadata(&target),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        )
    {
        return Ok(conflict(format!(
            "a new entry at {} was kept; displaced file kept at {}",
            target.display(),
            claimed.display()
        )));
    }
    Ok(WrittenCheck::StillOurs)
}

fn stage(dir: &Path, bytes: &[u8]) -> Result<tempfile::NamedTempFile, String> {
    use std::io::Write;
    let mut file = tempfile::Builder::new().prefix(".plinth-stage-").tempfile_in(dir)
        .map_err(|e| format!("cannot stage settings in {}: {e}", dir.display()))?;
    file.write_all(bytes).map_err(|e| format!("cannot write {}: {e}", file.path().display()))?;
    Ok(file)
}

fn restore_at(
    dir: &Path,
    original: Option<&[u8]>,
    stamp: &WrittenStamp,
    retained: &mut Vec<PathBuf>,
    recovery: PathBuf,
    after_claim: impl FnOnce(),
) -> Result<WrittenCheck, String> {
    let staged = match original.map(|bytes| stage(dir, bytes)).transpose() {
        Ok(staged) => staged,
        Err(e) => {
            retain_recovery_root(retained, &recovery);
            return Err(format!("{e}; recovery kept at {}", recovery.display()));
        }
    };
    publish_at(dir, Some(stamp), staged.as_ref().map(|s| s.path()), retained, recovery, after_claim)
}

fn write_at(
    dir: &Path,
    folder: &FolderFile,
    expected: Option<&WrittenStamp>,
    retained: &mut Vec<PathBuf>,
    recovery: PathBuf,
    after_claim: impl FnOnce(),
) -> Result<WrittenStamp, String> {
    // Respect the legacy writer's staging name, without ever opening it for writing.
    let tmp = dir.join(format!("{FILE_NAME}.tmp"));
    if !matches!(std::fs::symlink_metadata(&tmp), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
        return Err(format!("cannot write {}: staging path occupied or inaccessible; left untouched", tmp.display()));
    }
    let bytes = serde_json::to_vec_pretty(folder).map_err(|e| e.to_string())?;
    let staged = match stage(dir, &bytes) {
        Ok(staged) => staged,
        Err(e) => {
            retain_recovery_root(retained, &recovery);
            return Err(format!("{e}; recovery kept at {}", recovery.display()));
        }
    };
    let identity = match plinth_runtime::filelock::file_identity(staged.as_file()) {
        Some(identity) => identity.token(),
        None => {
            retain_recovery_root(retained, &recovery);
            return Err(format!(
                "cannot identify {}; recovery kept at {}",
                staged.path().display(),
                recovery.display()
            ));
        }
    };
    match publish_at(dir, expected, Some(staged.path()), retained, recovery, after_claim)? {
        WrittenCheck::StillOurs => Ok(WrittenStamp { bytes, identity }),
        WrittenCheck::Conflict { detail, .. } => Err(detail),
    }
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
    write: &mut dyn FnMut(&FolderEdit) -> Result<WrittenStamp, String>,
    check: &mut dyn FnMut(&Path, &WrittenStamp) -> WrittenCheck,
    restore: &mut dyn FnMut(&Path, Option<&[u8]>, &WrittenStamp) -> Result<WrittenCheck, String>,
) -> Result<(), ManageError> {
    let mut written: Vec<(&FolderEdit, WrittenStamp)> = Vec::new();
    for edit in edits {
        match write(edit) {
            Ok(stamp) => written.push((edit, stamp)),
            Err(write_error) => {
                let mut rollback_errors = Vec::new();
                let mut rollback_conflicts = Vec::new();
                let mut restored_folders = Vec::new();
                for (done, stamp) in written.iter().rev() {
                    match check(&done.dir, stamp) {
                        WrittenCheck::StillOurs => {
                            match restore(&done.dir, done.original.as_ref().map(|s| s.bytes.as_slice()), stamp) {
                                Ok(WrittenCheck::StillOurs) => restored_folders.push(done.dir.clone()),
                                Ok(WrittenCheck::Conflict { kind, detail }) => rollback_conflicts.push(RollbackConflict {
                                    dir: done.dir.clone(), kind, detail,
                                }),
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
/// entries into one staged file, and roll back with content/identity checks on failure.
/// When replacing an existing file the public name may be temporarily absent.
/// The first report lists retained files for the entire batch.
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
            check_pending_bindings(&dir).map_err(invalid)?;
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
    // Re-check every selected folder under its held lock, including folders that
    // need no edit in this call: another writer may have left a pending batch
    // while this call waited for the lock.
    for (dir, _) in dirs.values() {
        check_pending_bindings(dir).map_err(invalid)?;
    }

    let mut locked: BTreeMap<String, LockedFolder> = BTreeMap::new();
    for (key, (dir, _first_model)) in &dirs {
        let path = dir.join(FILE_NAME);
        let original = snapshot(dir).map_err(invalid)?;
        let folder = match &original {
            Some(stamp) => parse_folder_bytes(&path, &stamp.bytes).map_err(invalid)?,
            None => FolderFile { schema: SCHEMA, models: BTreeMap::new() },
        };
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

    // Merge all target entries of one real folder into that folder's staged file.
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

    let mut retained = Vec::new();
    match recovery::run(&edits, &mut retained, |_, _| {}) {
        Ok(()) => {
            drop(locks);
            let mut reports = reports_from(&plans_by_job);
            if let Some(first) = reports.first_mut() {
                first.recovery_files = retained;
            }
            Ok(reports)
        }
        Err(mut e) => {
            if !retained.is_empty() {
                for path in &retained {
                    e.message.push_str(&format!("; recovery data kept at {}", path.display()));
                }
                e.params.insert("detail".into(), e.message.clone().into());
                e.params.insert("recovery_files".into(), serde_json::json!(
                    retained.iter().map(|p| p.display().to_string()).collect::<Vec<_>>()
                ));
            }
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
    fn slot(dir: &Path) -> PathBuf {
        dir.join(".test-displaced")
    }

    fn rollback_slot(dir: &Path) -> PathBuf {
        dir.join(".test-rollback-displaced")
    }

    fn commit_edit(edit: &FolderEdit, retained: &mut Vec<PathBuf>) -> Result<WrittenStamp, String> {
        write_at(&edit.dir, &edit.folder, edit.original.as_ref(), retained, slot(&edit.dir), || {})
    }

    fn restore_with_hook(dir: &Path, original: Option<&[u8]>, stamp: &WrittenStamp,
        retained: &mut Vec<PathBuf>, hook: impl FnOnce()) -> Result<WrittenCheck, String> {
        restore_at(dir, original, stamp, retained, rollback_slot(dir), hook)
    }

    fn publish(dir: &Path, expected: Option<&WrittenStamp>, replacement: Option<&Path>,
        retained: &mut Vec<PathBuf>, hook: impl FnOnce()) -> Result<WrittenCheck, String> {
        publish_at(dir, expected, replacement, retained, slot(dir), hook)
    }

    use super::*;
    use crate::adapter::SideInputs;

    fn write_atomic_capture(dir: &Path, f: &FolderFile) -> Result<WrittenStamp, String> {
        write_at(dir, f, snapshot(dir)?.as_ref(), &mut Vec::new(), slot(dir), || {})
    }

    fn restore_snapshot(dir: &Path, original: Option<&[u8]>, stamp: &WrittenStamp) -> Result<WrittenCheck, String> {
        restore_with_hook(dir, original, stamp, &mut Vec::new(), || {})
    }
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
    fn shared_draft_keeps_a_profile_that_does_not_use_gguf_drafts() {
        let (_temp, lib) = library_with_shared_companions();
        let store = ModelStore::new(&lib);
        let mut profile = LaunchProfile::new(PROFILE);
        profile.engine = EngineId::Strata;
        store.save_profile(Q4, profile).unwrap();
        let report = bind_shared_draft(&store, DRAFT, &ids(), PROFILE).unwrap();
        assert_eq!((report.bound(), report.kept_existing()), (1, 1));
        let meta = store.get(Q4).unwrap();
        let kept = meta.profile(PROFILE).unwrap();
        assert_eq!(kept.engine, EngineId::Strata);
        assert_eq!(kept.draft_model, None);
        let mut meta = meta;
        meta.profiles[0].draft_model = Some(DRAFT.into());
        assert!(!role_effective(SharedCompanionRole::Draft, DRAFT, Some(PROFILE), &meta));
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
        order.sort_by_key(|d| folder_key(d).unwrap());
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
        let mut writer = |_edit: &FolderEdit| -> Result<WrittenStamp, String> {
            calls += 1;
            if calls == 1 {
                Ok(WrittenStamp { bytes: Vec::new(), identity: "stamp".into() })
            } else {
                Err("disk full (simulated write failure)".into())
            }
        };
        let mut checker = |_dir: &Path, _stamp: &WrittenStamp| WrittenCheck::StillOurs;
        let mut restore_calls = 0;
        let mut restorer = |_dir: &Path, _original: Option<&[u8]>, _: &WrittenStamp| -> Result<WrittenCheck, String> {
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

    #[test]
    fn pending_recovery_appearing_while_waiting_for_lock_refuses_changed_binding() {
        use std::fs::OpenOptions;
        use std::time::Duration;
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        let q4 = "local/Alpha/main/Model-Q4_K_M.gguf";
        write(&lib.root().join("models").join(q4), &model_bytes(4));
        write(&lib.root().join("models").join(VISION), &attachment_bytes());
        let store = ModelStore::new(&lib);
        let dir = lib.root().join("models/local/Alpha/main");
        let held = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(dir.join(format!("{FILE_NAME}.lock")))
            .unwrap();
        held.try_lock().unwrap();
        let thread_store = store.clone();
        let models = vec![q4.to_string()];
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            bind_shared_vision(&thread_store, VISION, &models)
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        assert!(!handle.is_finished(), "binding must be waiting for the held lock");
        let root = dir.join(".plinth-binding-waiting");
        write(&root.join("pending"), b"");
        write(&root.join("original").join(FILE_NAME), b"old");
        drop(held);
        let error = handle.join().unwrap().unwrap_err();
        assert!(error.message.contains(".plinth-binding-waiting"), "{}", error.message);
        assert_eq!(std::fs::read(root.join("pending")).unwrap(), b"");
        assert_eq!(std::fs::read(root.join("original").join(FILE_NAME)).unwrap(), b"old");
        let get_error = store.get(q4).unwrap_err();
        assert_eq!((get_error.status, get_error.code.as_str()), (422, "invalid_model_settings"), "{get_error:?}");
        assert!(get_error.message.contains(".plinth-binding-waiting"), "{}", get_error.message);
        assert_eq!(std::fs::read(root.join("pending")).unwrap(), b"");
        assert_eq!(std::fs::read(root.join("original").join(FILE_NAME)).unwrap(), b"old");
        assert!(!dir.join(FILE_NAME).exists(), "a refused binding must not create public settings");
    }

    #[test]
    fn pending_recovery_in_unchanged_selected_folder_blocks_binding_after_waiting_for_lock() {
        use std::fs::OpenOptions;
        use std::time::Duration;
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::new(temp.path());
        let q4 = "local/Alpha/main/Model-Q4_K_M.gguf";
        let q8 = "local/Zeta/main/Model-Q8_0.gguf";
        write(&lib.root().join("models").join(q4), &model_bytes(4));
        write(&lib.root().join("models").join(q8), &model_bytes(8));
        write(&lib.root().join("models").join(VISION), &attachment_bytes());
        let store = ModelStore::new(&lib);
        store.set_mmproj(q8, MmprojSetting::File { file: VISION.into() }).unwrap();
        let zeta_dir = lib.root().join("models/local/Zeta/main");
        let held = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(zeta_dir.join(format!("{FILE_NAME}.lock")))
            .unwrap();
        held.try_lock().unwrap();
        let thread_store = store.clone();
        let models = vec![q4.to_string(), q8.to_string()];
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            bind_shared_vision(&thread_store, VISION, &models)
        });
        started_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        assert!(!handle.is_finished(), "binding must be waiting for the held lock");
        let root = zeta_dir.join(".plinth-binding-waiting");
        write(&root.join("pending"), b"");
        write(&root.join("original").join(FILE_NAME), b"old");
        drop(held);
        let error = handle.join().unwrap().unwrap_err();
        assert!(error.message.contains(".plinth-binding-waiting"), "{}", error.message);
        assert_eq!(std::fs::read(root.join("pending")).unwrap(), b"");
        assert_eq!(std::fs::read(root.join("original").join(FILE_NAME)).unwrap(), b"old");
        assert_eq!(store.get(q4).unwrap().mmproj, MmprojSetting::Auto);
        assert_eq!(store.get(q8).unwrap().mmproj, MmprojSetting::File { file: VISION.into() });
    }

    #[test]
    fn remove_preserves_shared_binding_recovery_data() {
        let _ = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        use plinth_runtime::progress::NullSink;
        for (case, retained) in [("pending", false), ("retained", true)] {
            let temp = tempfile::tempdir().unwrap();
            let lib = plinth_runtime::Library::open(temp.path().join("lib")).unwrap();
            let keep_src = temp.path().join(format!("{case}-keep/Keep"));
            write(&keep_src.join("Keep-Q4_K_M.gguf"), b"weights");
            write(&keep_src.join("tokenizer.json"), b"{}");
            let control_src = temp.path().join(format!("{case}-control/Control"));
            write(&control_src.join("Control-Q4_K_M.gguf"), b"control weights");
            let protected = lib.import_folder(&keep_src, &NullSink).unwrap();
            let control = lib.import_folder(&control_src, &NullSink).unwrap();
            let recovery = protected.model_dir.join(format!(".plinth-binding-{case}"));
            let kept = if retained {
                let kept = recovery.join("forward-entry").join(FILE_NAME);
                write(&kept, b"retained original bytes");
                kept
            } else {
                write(&recovery.join("pending"), b"");
                let kept = recovery.join("original").join(FILE_NAME);
                write(&kept, b"original bytes");
                write(&recovery.join("candidate").join(FILE_NAME), b"candidate bytes");
                kept
            };
            let manifest = protected.model_dir.join("plinth.manifest.json");
            let manifest_before = std::fs::read(&manifest).unwrap();
            let kept_before = std::fs::read(&kept).unwrap();
            let weights = protected.model_dir.join("Keep-Q4_K_M.gguf");
            let error = lib.remove_model_confirmed("local/Keep@imported", false, &[]).unwrap_err();
            assert!(matches!(&error, plinth_runtime::Error::InvalidRequest(_)), "{case}: {error}");
            let message = error.to_string();
            assert!(message.contains(&recovery.display().to_string()), "{case}: {message}");
            assert!(message.contains("Nothing was deleted or moved"), "{case}: {message}");
            assert_eq!(std::fs::read(&manifest).unwrap(), manifest_before, "{case}: manifest changed");
            assert_eq!(std::fs::read(&kept).unwrap(), kept_before, "{case}: recovery bytes changed");
            assert!(weights.is_file(), "{case}: model file removed");
            assert!(recovery.is_dir(), "{case}: recovery directory moved or deleted");
            if !retained {
                assert!(recovery.join("pending").is_file(), "{case}: pending marker changed");
                assert_eq!(std::fs::read(recovery.join("candidate").join(FILE_NAME)).unwrap(), b"candidate bytes");
            }
            lib.remove_model_confirmed("local/Control@imported", false, &[]).unwrap();
            assert!(!control.model_dir.exists(), "{case}: control model was not removed");
        }
    }

    #[test]
    fn replace_import_preserves_shared_binding_recovery_data() {
        let _ = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        use plinth_runtime::progress::NullSink;
        for (case, retained) in [("pending", false), ("retained", true)] {
            let temp = tempfile::tempdir().unwrap();
            let lib = plinth_runtime::Library::open(temp.path().join("lib")).unwrap();
            let first_src = temp.path().join(format!("{case}-first/Model"));
            write(&first_src.join("a-Q4_K_M.gguf"), b"first model");
            let first = lib.import_folder(&first_src, &NullSink).unwrap();
            let recovery = first.model_dir.join(format!(".plinth-binding-{case}"));
            let kept = if retained {
                let kept = recovery.join("forward-entry").join(FILE_NAME);
                write(&kept, b"retained original bytes");
                kept
            } else {
                write(&recovery.join("pending"), b"");
                let kept = recovery.join("original").join(FILE_NAME);
                write(&kept, b"original bytes");
                write(&recovery.join("candidate").join(FILE_NAME), b"candidate bytes");
                kept
            };
            let manifest = first.model_dir.join("plinth.manifest.json");
            let manifest_before = std::fs::read(&manifest).unwrap();
            let old_weight = first.model_dir.join("a-Q4_K_M.gguf");
            let old_bytes = std::fs::read(&old_weight).unwrap();
            let kept_before = std::fs::read(&kept).unwrap();
            let second_src = temp.path().join(format!("{case}-second/Model"));
            write(&second_src.join("b-Q8_0.gguf"), b"second model");
            let keys = vec!["local/Model".to_string()];
            let error = lib.import_selected_replacing(&second_src, &keys, &NullSink).unwrap_err();
            assert!(matches!(&error, plinth_runtime::Error::InvalidRequest(_)), "{case}: {error}");
            let message = error.to_string();
            assert!(message.contains(&recovery.display().to_string()), "{case}: {message}");
            assert!(message.contains("Nothing was deleted or moved"), "{case}: {message}");
            assert_eq!(std::fs::read(&manifest).unwrap(), manifest_before, "{case}: manifest changed");
            assert_eq!(std::fs::read(&old_weight).unwrap(), old_bytes, "{case}: old model changed");
            assert_eq!(std::fs::read(&kept).unwrap(), kept_before, "{case}: recovery bytes changed");
            assert!(!first.model_dir.join("b-Q8_0.gguf").exists(), "{case}: replacement was imported");
            assert!(second_src.join("b-Q8_0.gguf").is_file(), "{case}: source was touched");
            if !retained {
                assert!(recovery.join("pending").is_file());
                assert_eq!(std::fs::read(recovery.join("candidate").join(FILE_NAME)).unwrap(), b"candidate bytes");
            }
            let error = lib.import_folder_replacing(&second_src, &NullSink).unwrap_err();
            assert!(matches!(&error, plinth_runtime::Error::InvalidRequest(_)), "{case}: {error}");
            assert!(error.to_string().contains(&recovery.display().to_string()), "{case}: {error}");
            assert_eq!(std::fs::read(&manifest).unwrap(), manifest_before, "{case}: manifest changed by whole-folder replace");
            assert_eq!(std::fs::read(&kept).unwrap(), kept_before, "{case}: recovery bytes changed by whole-folder replace");
        }
        let temp = tempfile::tempdir().unwrap();
        let lib = plinth_runtime::Library::open(temp.path().join("lib")).unwrap();
        let first_src = temp.path().join("control-first/Model");
        write(&first_src.join("a-Q4_K_M.gguf"), b"first model");
        let first = lib.import_folder(&first_src, &NullSink).unwrap();
        let second_src = temp.path().join("control-second/Model");
        write(&second_src.join("b-Q8_0.gguf"), b"second model");
        let rep = lib.import_folder_replacing(&second_src, &NullSink).unwrap();
        assert_eq!(rep.manifest_id, first.manifest_id);
        assert!(rep.model_dir.join("b-Q8_0.gguf").is_file());
        assert!(!first.model_dir.join("a-Q4_K_M.gguf").exists());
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
        order.sort_by_key(|d| folder_key(d).unwrap());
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
    fn staging_never_truncates_an_imported_hard_link() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("source");
        let staging = tmp.path().join(format!("{FILE_NAME}.tmp"));
        std::fs::write(&src, b"imported data").unwrap();
        std::fs::hard_link(&src, &staging).unwrap();
        let folder = FolderFile { schema: SCHEMA, models: BTreeMap::new() };
        let result = write_atomic_capture(tmp.path(), &folder);
        assert_eq!(std::fs::read(src).unwrap(), b"imported data");
        assert_eq!(std::fs::read(staging).unwrap(), b"imported data");
        assert!(result.is_err());
    }

    #[test]
    fn gate453_unexpected_creation_and_reoccupation_never_replace_a_new_choice() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join(FILE_NAME);
        let staged = stage(dir, b"planned").unwrap();
        std::fs::write(&target, b"external").unwrap();
        let mut kept = Vec::new();
        assert!(publish(dir, None, Some(staged.path()), &mut kept, || {}).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"external");
        let before = snapshot(dir).unwrap();
        let result = publish(dir, before.as_ref(), Some(staged.path()), &mut kept, || {
            std::fs::write(&target, b"intervening").unwrap();
        }).unwrap();
        let WrittenCheck::Conflict { detail, .. } = result else { panic!("missing conflict") };
        assert_eq!(std::fs::read(&target).unwrap(), b"intervening");
        let recovery = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path())
            .find(|p| p.is_dir()).unwrap().join(FILE_NAME);
        assert!(detail.contains(&recovery.display().to_string()));
        assert_eq!(std::fs::read(recovery).unwrap(), b"external");
    }

    #[test]
    fn gate453_forward_writer_through_an_alias_keeps_its_synchronized_data() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join(FILE_NAME);
        let alias = dir.join("external-settings");
        std::fs::write(&target, b"before").unwrap();
        std::fs::hard_link(&target, &alias).unwrap();
        let before = snapshot(dir).unwrap();
        let mut writer = std::fs::OpenOptions::new().write(true).open(&alias).unwrap();
        let staged = stage(dir, b"planned").unwrap();
        let mut kept = Vec::new();
        let result = publish(dir, before.as_ref(), Some(staged.path()), &mut kept, || {}).unwrap();
        writer.write_all(b"after sync").unwrap();
        writer.sync_all().unwrap();
        drop(writer);
        assert_eq!(std::fs::read(&alias).unwrap(), b"after sync");
        #[cfg(windows)]
        {
            assert!(matches!(result, WrittenCheck::Conflict { .. }));
            assert_eq!(std::fs::read(target).unwrap(), b"after sync");
        }
        #[cfg(not(windows))]
        {
            assert_eq!(result, WrittenCheck::StillOurs);
            assert_eq!(std::fs::read(target).unwrap(), b"planned");
            assert_eq!(std::fs::read(&kept[0]).unwrap(), b"after sync");
        }
    }

    #[test]
    fn gate453_interrupt_child() {
        let Ok(root) = std::env::var("PLINTH_453_GATE_TMP") else { return };
        let dir = Path::new(&root);
        let mode = std::env::var("PLINTH_453_GATE_MODE").unwrap();
        let target = dir.join(FILE_NAME);
        let edit = |path: &Path| FolderEdit {
            dir: path.to_owned(),
            original: snapshot(path).unwrap(),
            folder: FolderFile { schema: SCHEMA, models: BTreeMap::new() },
            models: vec!["test".into()],
        };
        let mut edits = Vec::new();
        if mode == "batch" { edits.push(edit(&dir.join("first"))); }
        edits.push(edit(dir));
        if mode == "rollback" {
            let fail = dir.join("fail");
            std::fs::create_dir(&fail).unwrap();
            std::fs::write(fail.join(format!("{FILE_NAME}.tmp")), b"busy").unwrap();
            edits.push(edit(&fail));
        }
        recovery::run(&edits, &mut Vec::new(), |claimed, rollback| {
            if claimed == dir && rollback == (mode == "rollback") {
                assert!(!target.exists());
                std::process::exit(73);
            }
        }).unwrap();
        panic!("never reached the missing-name interval");
    }

    fn interrupted(dir: &Path, mode: &str) {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "modelmeta::shared_binding::tests::gate453_interrupt_child", "--nocapture"])
            .env("PLINTH_453_GATE_TMP", dir)
            .env("PLINTH_453_GATE_MODE", mode)
            .status().unwrap();
        assert_eq!(child.code(), Some(73));
        assert!(!dir.join(FILE_NAME).exists());
    }

    fn inventory453(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        fn walk(root: &Path, dir: &Path, files: &mut Vec<(PathBuf, Vec<u8>)>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() { walk(root, &path, files); }
                else {
                    let bytes = std::fs::read(&path).unwrap();
                    eprintln!("entry {:?} bytes={:?}", path.strip_prefix(root).unwrap(), String::from_utf8_lossy(&bytes));
                    files.push((path, bytes));
                }
            }
        }
        let mut files = Vec::new();
        walk(root, root, &mut files);
        files.sort();
        files
    }

    fn pending453(dir: &Path, before: Option<&[u8]>) -> PathBuf {
        let root = std::fs::read_dir(dir).unwrap().flatten()
            .find(|entry| entry.file_name().to_string_lossy().starts_with(".plinth-binding-"))
            .unwrap().path();
        let inventory = inventory453(dir);
        let warning = check_pending_bindings(dir).unwrap_err();
        assert!(warning.contains(&root.display().to_string()), "{warning}");
        assert_eq!(inventory, inventory453(dir));
        if let Some(bytes) = before {
            assert_eq!(std::fs::read(root.join("original").join(FILE_NAME)).unwrap(), bytes);
        } else {
            assert!(root.join("original-absent").is_file());
        }
        let planned = FolderFile { schema: SCHEMA, models: BTreeMap::new() };
        assert_eq!(std::fs::read(root.join("candidate").join(FILE_NAME)).unwrap(),
                   serde_json::to_vec_pretty(&planned).unwrap());
        root
    }

    #[test]
    fn gate453_interrupt_forward_and_competing_recovery() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join(FILE_NAME);
        std::fs::write(&target, b"original").unwrap();
        interrupted(dir, "forward");
        let root = pending453(dir, Some(b"original"));
        let saved = root.join("original").join(FILE_NAME);
        let entry = root.join("forward-entry").join(FILE_NAME);
        assert_eq!(std::fs::read(&entry).unwrap(), b"original");
        std::fs::write(entry, b"late edit").unwrap();
        std::fs::write(&target, b"new competitor").unwrap();
        assert_eq!(std::fs::hard_link(&saved, &target).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&target).unwrap(), b"new competitor");
        assert_eq!(std::fs::read(&saved).unwrap(), b"original");
        pending453(dir, Some(b"original"));
    }

    #[test]
    fn gate453_interrupt_rollback_location() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join(FILE_NAME);
        let original = br#"{"schema":1,"models":{"a.gguf":{"auto_load":"deny"}}}"#;
        std::fs::write(&target, original).unwrap();
        interrupted(dir, "rollback");
        let root = pending453(dir, Some(original));
        let displaced = root.join("rollback-entry").join(FILE_NAME);
        assert_eq!(std::fs::read(&displaced).unwrap(), std::fs::read(root.join("candidate").join(FILE_NAME)).unwrap());
        std::fs::write(&displaced, b"external").unwrap();
        std::fs::write(&target, b"new choice").unwrap();
        pending453(dir, Some(original));
        pending453(&dir.join("fail"), None);
        let all = inventory453(dir);
        assert!(all.iter().any(|(_,b)| b == original), "no copy of pre-batch settings survived");
        assert!(all.iter().any(|(p,b)| p.ends_with(FILE_NAME) && b == original), "the recovery settings name holds the post-commit file, not the pre-batch settings");
    }

    #[test]
    fn gate453_interrupt_second_folder_preserves_prior_original() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let first = dir.join("first");
        std::fs::create_dir(&first).unwrap();
        let before = br#"{"schema":1,"models":{"earlier.gguf":{"auto_load":"deny"}}}"#;
        std::fs::write(first.join(FILE_NAME), before).unwrap();
        std::fs::write(dir.join(FILE_NAME), b"second original").unwrap();
        interrupted(dir, "batch");
        let earlier = pending453(&first, Some(before));
        let second = pending453(dir, Some(b"second original"));
        assert_eq!(earlier.file_name(), second.file_name());
        assert_eq!(std::fs::read(first.join(FILE_NAME)).unwrap(),
                   std::fs::read(earlier.join("candidate").join(FILE_NAME)).unwrap());
        let all = inventory453(dir);
        assert!(all.iter().any(|(_,b)| b == b"second original"));
        assert!(all.iter().any(|(_,b)| b == before), "earlier original no longer recoverable after interruption in second folder");
    }

    #[test]
    fn gate453_forward_preserves_new_choice_after_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join(FILE_NAME);
        let old = br#"{"schema":1,"models":{}}"#;
        let external = br#"{"schema":1,"models":{"a.gguf":{"mmproj":"off"}}}"#;
        std::fs::write(&target, old).unwrap();
        let edits = [FolderEdit {
            dir: dir.to_owned(),
            original: snapshot(dir).unwrap(),
            folder: FolderFile { schema: SCHEMA, models: BTreeMap::new() },
            models: vec!["a.gguf".into()],
        }];
        // Another application saves after this batch read its snapshot.
        std::fs::write(&target, external).unwrap();
        let result = apply_dirty(&edits, &mut |edit| commit_edit(edit, &mut Vec::new()), &mut check_written_file, &mut restore_snapshot);
        assert!(result.unwrap_err().message.contains(&target.display().to_string()));
        assert_eq!(std::fs::read(target).unwrap(), external);
    }

    #[test]
    fn gate453_open_writer_preserves_late_save() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join(FILE_NAME);
        let stamp = write_atomic_capture(dir, &FolderFile { schema: SCHEMA, models: BTreeMap::new() }).unwrap();
        let mut other = std::fs::OpenOptions::new().write(true).open(&target).unwrap();
        let mut kept = Vec::new();
        let result = restore_with_hook(dir, Some(b"original"), &stamp, &mut kept, || {}).unwrap();
        other.write_all(b"later external choice").unwrap();
        other.sync_all().unwrap();
        drop(other);
        #[cfg(windows)]
        {
            assert!(matches!(result, WrittenCheck::Conflict { ref detail, .. } if detail.contains(&target.display().to_string())));
            assert!(std::fs::read(target).unwrap().starts_with(b"later external choice"));
        }
        #[cfg(not(windows))]
        {
            assert_eq!(result, WrittenCheck::StillOurs);
            assert_eq!(std::fs::read(target).unwrap(), b"original");
            assert!(std::fs::read(&kept[0]).unwrap().starts_with(b"later external choice"));
        }
    }

    #[test]
    fn rollback_keeps_external_changes_after_check() {
        for existed in [false, true] {
            for replaced in [false, true] {
                let tmp = tempfile::tempdir().unwrap();
                let dir = tmp.path();
                let path = dir.join(FILE_NAME);
                let original = existed.then(|| b"old".to_vec());
                if let Some(bytes) = &original {
                    std::fs::write(&path, bytes).unwrap();
                }
                let edit = |original| FolderEdit {
                    dir: dir.to_owned(),
                    original,
                    folder: FolderFile { schema: SCHEMA, models: BTreeMap::new() },
                    models: vec!["m".into()],
                };
                let mut first = true;
                let mut writer = |edit: &FolderEdit| {
                    if std::mem::take(&mut first) {
                        commit_edit(edit, &mut Vec::new())
                    } else {
                        Err("simulated next write failure".into())
                    }
                };
                let mut checker = |dir: &Path, stamp: &WrittenStamp| {
                    let decision = check_written_file(dir, stamp);
                    assert_eq!(decision, WrittenCheck::StillOurs);
                    if replaced {
                        let other = dir.join("external");
                        std::fs::write(&other, b"new choice").unwrap();
                        std::fs::rename(other, &path).unwrap();
                    } else {
                        std::fs::write(&path, b"new choice").unwrap();
                    }
                    decision
                };
                let err = apply_dirty(&[edit(snapshot(dir).unwrap()), edit(None)], &mut writer, &mut checker, &mut restore_snapshot).unwrap_err();
                assert_eq!(std::fs::read(&path).unwrap(), b"new choice");
                assert_eq!(err.params["rollback"], "conflict");
            }
        }
    }

    #[test]
    fn rollback_uses_separate_recovery_slot_when_forward_slot_is_retained() {
        for replaced in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let target = dir.join(FILE_NAME);
            let stamp = write_atomic_capture(dir, &FolderFile { schema: SCHEMA, models: BTreeMap::new() }).unwrap();
            // POSIX publish_at keeps the forward recovery directory (and its displaced inode).
            write(&slot(dir).join(FILE_NAME), b"retained forward original");
            if replaced {
                let other = dir.join("external");
                std::fs::write(&other, b"new choice").unwrap();
                std::fs::rename(other, &target).unwrap();
            } else {
                std::fs::write(&target, b"new choice").unwrap();
            }
            let mut kept = Vec::new();
            let result = restore_with_hook(dir, Some(b"original"), &stamp, &mut kept, || {}).unwrap();
            assert!(matches!(result, WrittenCheck::Conflict { .. }), "{result:?}");
            assert_eq!(std::fs::read(&target).unwrap(), b"new choice");
            assert_eq!(std::fs::read(slot(dir).join(FILE_NAME)).unwrap(), b"retained forward original");
        }
    }

    #[test]
    fn rollback_never_clobbers_a_new_entry_after_claim() {
        for original in [None, Some(b"old".as_slice())] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let stamp = write_atomic_capture(dir, &FolderFile { schema: SCHEMA, models: BTreeMap::new() }).unwrap();
            let target = dir.join(FILE_NAME);
            let result = restore_with_hook(dir, original, &stamp, &mut Vec::new(), || {
                std::fs::write(&target, b"later choice").unwrap();
            }).unwrap();
            assert!(matches!(result, WrittenCheck::Conflict { .. }));
            assert_eq!(std::fs::read(target).unwrap(), b"later choice");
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
        std::fs::write(dir_a.join(FILE_NAME), b"original-a").unwrap();
        let edits = vec![
            FolderEdit { dir: dir_a.clone(), original: snapshot(&dir_a).unwrap(), folder: empty(), models: vec!["mA".into()] },
            FolderEdit { dir: dir_b.clone(), original: None, folder: empty(), models: vec!["mB".into()] },
        ];
        let external = b"{\"schema\":1,\"models\":{\"external\":true}}".to_vec();
        let mut calls = 0;
        let mut writer = |edit: &FolderEdit| -> Result<WrittenStamp, String> {
            calls += 1;
            if calls == 1 {
                commit_edit(edit, &mut Vec::new())
            } else {
                std::fs::write(dir_a.join(FILE_NAME), &external).unwrap();
                Err("disk full (simulated write failure)".into())
            }
        };
        let mut checker = |dir: &Path, stamp: &WrittenStamp| check_written_file(dir, stamp);
        let mut restorer = restore_snapshot;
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

    struct LockFixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
        lock_dir: PathBuf,
        model_dir: PathBuf,
        model_id: String,
        companion_id: String,
    }

    fn lock_fixture() -> LockFixture {
        let lock_dir = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("lib");
        let rt = plinth_runtime::Library::open(&root).unwrap();
        let src = temp.path().join("src/Model");
        write(&src.join("weights.gguf"), &model_bytes(4));
        let rep = rt.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        let model_dir = rep.model_dir;
        let model_id = format!("{}/imported/weights.gguf", rep.manifest_id);
        write(&root.join("models/local/Shared/main/vision.gguf"), &attachment_bytes());
        LockFixture {
            _temp: temp,
            root,
            lock_dir,
            model_dir,
            model_id,
            companion_id: "local/Shared/main/vision.gguf".into(),
        }
    }

    #[test]
    fn lock_removal_blocks_binding_from_recovery_check_through_delete() {
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::Duration;
        let fx = lock_fixture();
        let (reached_tx, reached_rx) = std::sync::mpsc::channel();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let hook_gate = gate.clone();
        plinth_runtime::library::binding_recovery::test_hooks::pause_after_recovery_check(
            &fx.model_dir,
            Arc::new(move || {
                reached_tx.send(()).unwrap();
                let (lock, cv) = &*hook_gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cv.wait(released).unwrap();
                }
            }),
        );
        let (remove_tx, remove_rx) = std::sync::mpsc::channel();
        let remove_root = fx.root.clone();
        let remove_lock = fx.lock_dir.clone();
        let remove = std::thread::spawn(move || {
            plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(remove_lock);
            let lib = plinth_runtime::Library::open(&remove_root).unwrap();
            let result = lib.remove_model_confirmed("local/Model@imported", false, &[]);
            remove_tx.send(result).unwrap();
        });
        reached_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let (bind_tx, bind_rx) = std::sync::mpsc::channel();
        let bind_root = fx.root.clone();
        let bind_lock = fx.lock_dir.clone();
        let bind_model = fx.model_id.clone();
        let bind_companion = fx.companion_id.clone();
        let bind = std::thread::spawn(move || {
            plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(bind_lock);
            let store = ModelStore::new(&Library::new(&bind_root));
            let result = bind_shared_vision(&store, &bind_companion, &[bind_model]);
            bind_tx.send(result).unwrap();
        });
        std::thread::sleep(Duration::from_millis(250));
        let early = bind_rx.try_recv().ok();
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let removal = remove_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        remove.join().unwrap();
        let waited = early.is_none();
        let binding = match early {
            Some(result) => result,
            None => bind_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        };
        bind.join().unwrap();
        assert!(waited, "a binding must wait while removal holds the settings lock: {binding:?}");
        assert!(removal.is_ok(), "{removal:?}");
        assert!(!fx.model_dir.exists());
        assert!(binding.is_err(), "binding after deletion must not report success: {binding:?}");
    }

    #[test]
    fn lock_removal_waits_for_existing_settings_holder_before_deleting() {
        use std::fs::OpenOptions;
        use std::time::Duration;
        let fx = lock_fixture();
        let lock_path = fx.model_dir.join(format!("{FILE_NAME}.lock"));
        let held = OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&lock_path).unwrap();
        held.try_lock().unwrap();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let root = fx.root.clone();
        let lock_dir = fx.lock_dir.clone();
        let removal = std::thread::spawn(move || {
            plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(lock_dir);
            let lib = plinth_runtime::Library::open(&root).unwrap();
            let result = lib.remove_model_confirmed("local/Model@imported", false, &[]);
            done_tx.send(result).unwrap();
        });
        std::thread::sleep(Duration::from_millis(250));
        let early = done_rx.try_recv().ok();
        drop(held);
        let waited = early.is_none();
        let result = match early {
            Some(result) => result,
            None => done_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        };
        removal.join().unwrap();
        assert!(waited, "removal must wait for an existing settings lock: {result:?}");
        assert!(result.is_ok(), "{result:?}");
        assert!(!fx.model_dir.exists());
    }

    #[test]
    fn lock_multi_folder_replace_serializes_with_shared_binding_in_reverse_order() {
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::Duration;
        let lock_dir = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("lib");
        let rt = plinth_runtime::Library::open(&root).unwrap();
        for (name, fill) in [("A", 4u8), ("B", 8u8)] {
            let src = temp.path().join(format!("first/{name}"));
            write(&src.join("weights.gguf"), &model_bytes(fill));
            rt.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        }
        let a_dir = root.join("models/local/A/imported");
        let b_dir = root.join("models/local/B/imported");
        let a_id = "local/A/imported/weights.gguf".to_string();
        let b_id = "local/B/imported/weights.gguf".to_string();
        write(&root.join("models/local/Shared/main/vision.gguf"), &attachment_bytes());
        let replacement = temp.path().join("replacement");
        write(&replacement.join("A/weights.gguf"), &model_bytes(5));
        write(&replacement.join("B/weights.gguf"), &model_bytes(6));
        let (reached_tx, reached_rx) = std::sync::mpsc::channel();
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let hook_gate = gate.clone();
        plinth_runtime::library::binding_recovery::test_hooks::pause_after_recovery_check(
            &b_dir,
            Arc::new(move || {
                reached_tx.send(()).unwrap();
                let (lock, cv) = &*hook_gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cv.wait(released).unwrap();
                }
            }),
        );
        let (import_tx, import_rx) = std::sync::mpsc::channel();
        let import_root = root.clone();
        let import_lock = lock_dir.clone();
        let replacement_for_thread = replacement.clone();
        let import = std::thread::spawn(move || {
            plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(import_lock);
            let lib = plinth_runtime::Library::open(&import_root).unwrap();
            let keys = vec!["local/B".to_string(), "local/A".to_string()];
            let result = lib.import_selected_replacing(&replacement_for_thread, &keys, &plinth_runtime::progress::NullSink);
            import_tx.send(result).unwrap();
        });
        reached_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let (bind_tx, bind_rx) = std::sync::mpsc::channel();
        let bind_root = root.clone();
        let bind_lock = lock_dir.clone();
        let bind = std::thread::spawn(move || {
            plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(bind_lock);
            let store = ModelStore::new(&Library::new(&bind_root));
            let result = bind_shared_vision(
                &store,
                "local/Shared/main/vision.gguf",
                &[a_id, b_id],
            );
            bind_tx.send(result).unwrap();
        });
        std::thread::sleep(Duration::from_millis(250));
        let early = bind_rx.try_recv().ok();
        {
            let (lock, cv) = &*gate;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let imported = import_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        import.join().unwrap();
        let waited = early.is_none();
        let binding = match early {
            Some(result) => result,
            None => bind_rx.recv_timeout(Duration::from_secs(10)).unwrap(),
        };
        bind.join().unwrap();
        assert!(waited, "binding must wait while multi-folder replacement holds both settings locks: {binding:?}");
        assert_eq!(imported.unwrap().len(), 2);
        assert_eq!(std::fs::read(a_dir.join("weights.gguf")).unwrap(), model_bytes(5));
        assert_eq!(std::fs::read(b_dir.join("weights.gguf")).unwrap(), model_bytes(6));
        let report = binding.unwrap();
        assert_eq!(report.bound(), 2, "{report:?}");
    }

    #[test]
    fn lock_refused_delete_preserves_recovery_and_releases_lock() {
        let _ = plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("lib");
        let rt = plinth_runtime::Library::open(&root).unwrap();
        let src = temp.path().join("src/Model");
        write(&src.join("weights.gguf"), &model_bytes(4));
        let rep = rt.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        let model_dir = rep.model_dir;
        let model_id = format!("{}/imported/weights.gguf", rep.manifest_id);
        let recovery = model_dir.join(".plinth-binding-retained");
        let kept = recovery.join("forward-entry").join(FILE_NAME);
        write(&kept, b"retained original");
        let before = digest_tree(&root.join("models"));
        let err = rt.remove_model_confirmed("local/Model@imported", false, &[]).unwrap_err();
        assert!(matches!(err, plinth_runtime::Error::InvalidRequest(_)), "{err}");
        assert_eq!(std::fs::read(&kept).unwrap(), b"retained original");
        assert_eq!(digest_tree(&root.join("models")), before);
        let store = ModelStore::new(&Library::new(&root));
        store.set_auto_load(&model_id, AutoLoadPolicy::Allow).unwrap();
        assert_eq!(store.get(&model_id).unwrap().auto_load, AutoLoadPolicy::Allow);
        assert!(matches!(rt.remove_model_confirmed("local/Model@imported", false, &[]), Err(plinth_runtime::Error::InvalidRequest(_))));
        std::fs::remove_dir_all(&recovery).unwrap();
        rt.remove_model_confirmed("local/Model@imported", false, &[]).unwrap();
        assert!(!model_dir.exists());
    }

    fn copy_tree_for_projector_test(src: &Path, dst: &Path) {
        std::fs::create_dir_all(dst).unwrap();
        for entry in std::fs::read_dir(src).unwrap() {
            let entry = entry.unwrap();
            let from = entry.path();
            let to = dst.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy_tree_for_projector_test(&from, &to);
            } else {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }

    #[test]
    fn projector_collection_ids_refresh_same_object_and_keep_same_name_collections_apart() {
        use plinth_runtime::progress::NullSink;
        let vision_with = |fill: u8| {
            let mut bytes = attachment_bytes();
            *bytes.last_mut().unwrap() ^= fill;
            bytes
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("lib");
        let rt = plinth_runtime::Library::open(&root).unwrap();
        let p1 = vision_with(0x11);
        let p2 = vision_with(0x22);

        let src_a = temp.path().join("one/Collection");
        write(&src_a.join("A/Q4.gguf"), &model_bytes(4));
        write(&src_a.join("mmproj-F16.gguf"), &p1);
        let (scan_a, models_a) = plinth_runtime::library::scan_import_with_projectors(&src_a).unwrap();
        assert_eq!(models_a, 1);
        let proj_a = scan_a.candidates.last().unwrap().clone();
        assert_eq!(proj_a.files, ["mmproj-F16.gguf"]);
        let imported_a = rt.import_with_projectors(&src_a, &scan_a.ids(), false, &NullSink).unwrap();
        assert_eq!(imported_a.len(), 2);
        let model_a = imported_a.iter().find(|r| r.manifest_id == "local/A").unwrap();
        let projector_a = imported_a.iter().find(|r| r.manifest_id == proj_a.id).unwrap();
        let projector_file_a = projector_a.model_dir.join("mmproj-F16.gguf");
        assert!(model_a.model_dir.join("Q4.gguf").is_file());
        assert_eq!(std::fs::read(&projector_file_a).unwrap(), p1);

        let eng_lib = Library::new(&root);
        let store = ModelStore::new(&eng_lib);
        let a_id = "local/A/imported/Q4.gguf";
        let pa_id = format!("{}/imported/mmproj-F16.gguf", proj_a.id);
        let bound = bind_shared_vision(&store, &pa_id, &[a_id.to_string()]).unwrap();
        assert_eq!(bound.bound(), 1, "{bound:?}");
        let a_settings = root.join("models/local/A/imported").join(FILE_NAME);
        let a_settings_before = std::fs::read(&a_settings).unwrap();

        // Same object reimported from the same folder and from a copied parent directory with the same collection name.
        let src_copy = temp.path().join("copy/Collection");
        copy_tree_for_projector_test(&src_a, &src_copy);
        for src in [&src_a, &src_copy] {
            let (scan, models) = plinth_runtime::library::scan_import_with_projectors(src).unwrap();
            assert_eq!(models, 1);
            assert_eq!(scan.ids(), scan_a.ids(), "same content under the same folder name must keep its identity");
            let refreshed = rt.import_with_projectors(src, &scan.ids(), false, &NullSink).unwrap();
            assert_eq!(refreshed.len(), 2);
            assert!(refreshed.iter().all(|r| r.refreshed), "same object reimport must refresh: {refreshed:?}");
            assert_eq!(std::fs::read(&projector_file_a).unwrap(), p1);
            assert_eq!(std::fs::read(&a_settings).unwrap(), a_settings_before);
        }

        // Seed a different existing model B so the next batch is the UI's Replace retry.
        let seed_b = temp.path().join("seed/B");
        write(&seed_b.join("Q8.gguf"), &model_bytes(9));
        rt.import_folder(&seed_b, &NullSink).unwrap();

        // Same collection folder name, different directory and different projector content.
        let src_b = temp.path().join("two/Collection");
        write(&src_b.join("B/Q8.gguf"), &model_bytes(8));
        write(&src_b.join("mmproj-F16.gguf"), &p2);
        let (scan_b, models_b) = plinth_runtime::library::scan_import_with_projectors(&src_b).unwrap();
        assert_eq!(models_b, 1);
        let proj_b = scan_b.candidates.last().unwrap().clone();
        assert_ne!(proj_b.id, proj_a.id, "same-name collections with different projector contents must not share an identity");
        assert_ne!(std::fs::canonicalize(&src_a).unwrap(), std::fs::canonicalize(&src_b).unwrap());
        let imported_b = rt.import_with_projectors(&src_b, &scan_b.ids(), true, &NullSink).unwrap();
        assert_eq!(imported_b.len(), 2);
        let model_b = imported_b.iter().find(|r| r.manifest_id == "local/B").unwrap();
        assert_eq!(std::fs::read(model_b.model_dir.join("Q8.gguf")).unwrap(), model_bytes(8));
        let projector_b = imported_b.iter().find(|r| r.manifest_id == proj_b.id).unwrap();
        assert_ne!(projector_b.manifest_id, proj_a.id);
        let projector_file_b = projector_b.model_dir.join("mmproj-F16.gguf");
        assert_eq!(std::fs::read(&projector_file_b).unwrap(), p2);
        assert_eq!(std::fs::read(&projector_file_a).unwrap(), p1, "earlier projector content must not be overwritten");
        assert_eq!(std::fs::read(&a_settings).unwrap(), a_settings_before, "earlier model binding must not change");
        assert_eq!(store.get(a_id).unwrap().mmproj, MmprojSetting::File { file: pa_id.clone() });

        let pb_id = format!("{}/imported/mmproj-F16.gguf", proj_b.id);
        let b_id = "local/B/imported/Q8.gguf";
        let bound_b = bind_shared_vision(&store, &pb_id, &[b_id.to_string()]).unwrap();
        assert_eq!(bound_b.bound(), 1, "{bound_b:?}");
        assert_eq!(store.get(a_id).unwrap().mmproj, MmprojSetting::File { file: pa_id });
        assert_eq!(store.get(b_id).unwrap().mmproj, MmprojSetting::File { file: pb_id });
        assert_eq!(std::fs::read(&projector_file_a).unwrap(), p1);
        assert_eq!(std::fs::read(&projector_file_b).unwrap(), p2);

        // Even if an existing projector-only row has the same id with different manifest files, a Replace batch
        // must refuse it before touching any model or projector and keep the existing row and bindings intact.
        let manifest_b = projector_b.model_dir.join(plinth_runtime::library::MANIFEST_FILE);
        let mut manifest: serde_json::Value = serde_json::from_slice(&std::fs::read(&manifest_b).unwrap()).unwrap();
        let mut changed = false;
        for file in manifest["files"].as_array_mut().unwrap() {
            if file["path"] == "mmproj-F16.gguf" {
                file["sha256"] = serde_json::Value::String("0".repeat(64));
                changed = true;
            }
        }
        assert!(changed, "{manifest}");
        std::fs::write(&manifest_b, serde_json::to_vec_pretty(&manifest).unwrap()).unwrap();
        let manifest_b_before = std::fs::read(&manifest_b).unwrap();
        let settings_b_before = std::fs::read(root.join("models/local/B/imported").join(FILE_NAME)).unwrap();
        let src_c = temp.path().join("three/Collection");
        write(&src_c.join("C/Q4.gguf"), &model_bytes(7));
        write(&src_c.join("mmproj-F16.gguf"), &p2);
        let (scan_c, models_c) = plinth_runtime::library::scan_import_with_projectors(&src_c).unwrap();
        assert_eq!(models_c, 1);
        assert_eq!(scan_c.candidates.last().unwrap().id, proj_b.id);
        let error = rt.import_with_projectors(&src_c, &scan_c.ids(), true, &NullSink).unwrap_err();
        assert!(matches!(error, plinth_runtime::Error::InvalidRequest(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains(&proj_b.id) && message.contains("never replaced"), "{message}");
        assert!(!root.join("models/local/C").exists(), "refused projector replacement must not import the batch model");
        assert_eq!(std::fs::read(&manifest_b).unwrap(), manifest_b_before);
        assert_eq!(std::fs::read(&projector_file_b).unwrap(), p2);
        assert_eq!(std::fs::read(root.join("models/local/B/imported").join(FILE_NAME)).unwrap(), settings_b_before);
        assert_eq!(std::fs::read(&a_settings).unwrap(), a_settings_before);
        assert_eq!(std::fs::read(&projector_file_a).unwrap(), p1);
    }

    #[test]
    fn publish_initial_replacement_and_rollback_need_no_hard_links() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join(FILE_NAME);
        {
            let staged = stage(dir, b"initial").unwrap();
            let mut kept = Vec::new();
            assert_eq!(
                publish(dir, None, Some(staged.path()), &mut kept, || {}).unwrap(),
                WrittenCheck::StillOurs
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"initial");
            assert!(!staged.path().exists(), "published staged file was moved, not linked");
        }
        assert!(
            plinth_runtime::link_count(&target).is_none_or(|n| n == 1),
            "published settings must not carry a hard link"
        );
        let stamp = snapshot(dir).unwrap().unwrap();
        {
            let staged = stage(dir, b"replacement").unwrap();
            let mut kept = Vec::new();
            assert_eq!(
                publish(dir, Some(&stamp), Some(staged.path()), &mut kept, || {}).unwrap(),
                WrittenCheck::StillOurs
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"replacement");
            assert!(!staged.path().exists());
            #[cfg(not(windows))]
            assert!(
                kept.iter().any(|path| std::fs::read(path).unwrap() == b"initial"),
                "POSIX keeps the displaced inode named: {kept:?}"
            );
            #[cfg(windows)]
            let _ = &kept;
        }
        assert!(plinth_runtime::link_count(&target).is_none_or(|n| n == 1));
        let stamp2 = snapshot(dir).unwrap().unwrap();
        {
            let mut kept = Vec::new();
            assert_eq!(
                restore_with_hook(dir, Some(b"original"), &stamp2, &mut kept, || {}).unwrap(),
                WrittenCheck::StillOurs
            );
            assert_eq!(std::fs::read(&target).unwrap(), b"original");
        }
        assert!(plinth_runtime::link_count(&target).is_none_or(|n| n == 1));
        let leftovers: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with(".plinth-stage-"))
            .map(|entry| entry.path())
            .collect();
        assert!(leftovers.is_empty(), "staging files left behind: {leftovers:?}");
    }

    #[test]
    fn race_after_claim_preserves_concurrent_target_and_displaced_original() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let target = dir.join(FILE_NAME);
        std::fs::write(&target, b"external").unwrap();
        let before = snapshot(dir).unwrap();
        let staged = stage(dir, b"planned").unwrap();
        let mut kept = Vec::new();

        let error = publish(dir, None, Some(staged.path()), &mut kept, || {}).unwrap_err();
        assert!(error.contains("any existing entry was kept"), "{error}");
        assert_eq!(std::fs::read(&target).unwrap(), b"external");

        let result = publish(dir, before.as_ref(), Some(staged.path()), &mut kept, || {
            std::fs::write(&target, b"concurrent-after-claim").unwrap();
        })
        .unwrap();
        let WrittenCheck::Conflict { detail, .. } = result else {
            panic!("a concurrent target created after claim must be a conflict");
        };
        assert_eq!(std::fs::read(&target).unwrap(), b"concurrent-after-claim");
        let claimed = slot(dir).join(FILE_NAME);
        assert_eq!(std::fs::read(&claimed).unwrap(), b"external");
        assert!(detail.contains(&claimed.display().to_string()), "{detail}");
        assert_eq!(std::fs::read(staged.path()).unwrap(), b"planned");
        drop(staged);

        let dir2 = tempfile::tempdir().unwrap();
        let target2 = dir2.path().join(FILE_NAME);
        let stamp = write_atomic_capture(dir2.path(), &FolderFile { schema: SCHEMA, models: BTreeMap::new() }).unwrap();
        let mut kept2 = Vec::new();
        let result = restore_with_hook(dir2.path(), None, &stamp, &mut kept2, || {
            std::fs::write(&target2, b"late-rollback-target").unwrap();
        })
        .unwrap();
        let WrittenCheck::Conflict { detail, .. } = result else {
            panic!("a late target during rollback must be a conflict");
        };
        assert_eq!(std::fs::read(&target2).unwrap(), b"late-rollback-target");
        let claimed2 = rollback_slot(dir2.path()).join(FILE_NAME);
        assert_eq!(std::fs::read(&claimed2).unwrap(), stamp.bytes);
        assert!(detail.contains(&claimed2.display().to_string()), "{detail}");
    }

    #[test]
    fn conflict_restore_never_overwrites_a_concurrent_target_or_hard_links() {
        for concurrent in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let dir = tmp.path();
            let target = dir.join(FILE_NAME);
            std::fs::write(&target, b"original").unwrap();
            let before = snapshot(dir).unwrap();
            let staged = stage(dir, b"planned").unwrap();
            let recovery = slot(dir);
            let claimed = recovery.join(FILE_NAME);
            let mut kept = Vec::new();
            let result = publish(dir, before.as_ref(), Some(staged.path()), &mut kept, || {
                // Replace the claimed path with a different file after the claim, without
                // writing through the old handle.
                let displaced = recovery.join("claimed-before-external");
                std::fs::rename(&claimed, &displaced).unwrap();
                std::fs::write(&claimed, b"external-changed").unwrap();
                if concurrent {
                    std::fs::write(&target, b"concurrent-target").unwrap();
                }
            })
            .unwrap();
            let WrittenCheck::Conflict { kind, detail } = result else {
                panic!("an external change after claim must be reported as conflict");
            };
            assert_eq!(kind, "external_replaced");
            assert_eq!(std::fs::read(&claimed).unwrap(), b"external-changed");
            if concurrent {
                assert_eq!(std::fs::read(&target).unwrap(), b"concurrent-target");
                assert!(
                    detail.contains("concurrent entry") && detail.contains(&claimed.display().to_string()),
                    "{detail}"
                );
            } else {
                assert_eq!(std::fs::read(&target).unwrap(), b"external-changed");
                assert!(
                    detail.contains(&target.display().to_string()) && detail.contains(&claimed.display().to_string()),
                    "{detail}"
                );
                assert!(plinth_runtime::link_count(&target).is_none_or(|n| n == 1));
                assert!(plinth_runtime::link_count(&claimed).is_none_or(|n| n == 1));
            }
            drop(staged);
            let leftovers: Vec<_> = std::fs::read_dir(dir)
                .unwrap()
                .flatten()
                .filter(|entry| entry.file_name().to_string_lossy().starts_with(".plinth-stage-"))
                .map(|entry| entry.path())
                .collect();
            assert!(leftovers.is_empty(), "staging files left behind: {leftovers:?}");
        }
    }

    #[test]
    fn unavailable_or_denied_no_replace_reports_error_and_keeps_recovery_root() {
        for (kind, message) in [
            (std::io::ErrorKind::Unsupported, "simulated unsupported no-replace"),
            (std::io::ErrorKind::PermissionDenied, "simulated permission denied no-replace"),
        ] {
            for skip_moves in [0usize, 1] {
                let tmp = tempfile::tempdir().unwrap();
                let dir = tmp.path().join("model");
                std::fs::create_dir_all(&dir).unwrap();
                write(&dir.join(FILE_NAME), b"original public");
                let edit = FolderEdit {
                    dir: dir.clone(),
                    original: snapshot(&dir).unwrap(),
                    folder: FolderFile { schema: SCHEMA, models: BTreeMap::new() },
                    models: vec!["m.gguf".into()],
                };
                let mut retained = Vec::new();
                let error = super::publish_test_fault::with_fault(
                    std::io::Error::new(kind, message),
                    skip_moves,
                    || recovery::run(&[edit], &mut retained, |_, _| {}),
                )
                .unwrap_err();
                assert!(error.message.contains(message), "{error:?}");
                let root = std::fs::read_dir(&dir)
                    .unwrap()
                    .flatten()
                    .map(|entry| entry.path())
                    .find(|path| path.file_name().map(|n| n.to_string_lossy().starts_with(".plinth-binding-")).unwrap_or(false))
                    .expect("recovery root must remain");
                assert!(root.join("pending").is_file(), "{root:?}");
                assert_eq!(std::fs::read(root.join("original").join(FILE_NAME)).unwrap(), b"original public");
                assert!(root.join("candidate").join(FILE_NAME).is_file());
                assert!(retained.iter().any(|path| path == &root), "retained: {retained:?}");
                if skip_moves == 0 {
                    assert_eq!(std::fs::read(dir.join(FILE_NAME)).unwrap(), b"original public");
                    assert!(error.message.contains("no replacement attempted"), "{error:?}");
                    assert!(!root.join("forward-entry").join(FILE_NAME).exists());
                } else {
                    assert!(!dir.join(FILE_NAME).exists());
                    let claimed = root.join("forward-entry").join(FILE_NAME);
                    assert_eq!(std::fs::read(&claimed).unwrap(), b"original public");
                    assert!(error.message.contains(&claimed.display().to_string()), "{error:?}");
                }
            }
        }

        // Initial publication (no public settings yet) also reports the primitive error and keeps the pending root.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("absent");
        std::fs::create_dir_all(&dir).unwrap();
        let edit = FolderEdit {
            dir: dir.clone(),
            original: None,
            folder: FolderFile { schema: SCHEMA, models: BTreeMap::new() },
            models: vec!["m.gguf".into()],
        };
        let mut retained = Vec::new();
        let error = super::publish_test_fault::with_fault(
            std::io::Error::new(std::io::ErrorKind::Unsupported, "simulated unsupported first publish"),
            0,
            || recovery::run(&[edit], &mut retained, |_, _| {}),
        )
        .unwrap_err();
        assert!(error.message.contains("simulated unsupported first publish"), "{error:?}");
        assert!(!dir.join(FILE_NAME).exists());
        let root = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.file_name().map(|n| n.to_string_lossy().starts_with(".plinth-binding-")).unwrap_or(false))
            .expect("recovery root must remain after failed first publish");
        assert!(root.join("pending").is_file());
        assert!(root.join("original-absent").is_file());
        assert!(root.join("candidate").join(FILE_NAME).is_file());
        assert!(retained.iter().any(|path| path == &root), "retained: {retained:?}");
    }

    #[cfg(windows)]
    #[test]
    fn cross_volume_move_error_is_explicit_and_keeps_target_and_recovery() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("model");
        std::fs::create_dir_all(&dir).unwrap();
        write(&dir.join(FILE_NAME), b"original public");
        let edit = FolderEdit {
            dir: dir.clone(),
            original: snapshot(&dir).unwrap(),
            folder: FolderFile { schema: SCHEMA, models: BTreeMap::new() },
            models: vec!["m.gguf".into()],
        };
        let mut retained = Vec::new();
        let error = super::publish_test_fault::with_fault(
            std::io::Error::from_raw_os_error(17),
            0,
            || recovery::run(&[edit], &mut retained, |_, _| {}),
        )
        .unwrap_err();
        assert!(error.message.contains("cannot claim"), "{error:?}");
        assert!(error.message.contains("no replacement attempted"), "{error:?}");
        assert_eq!(std::fs::read(dir.join(FILE_NAME)).unwrap(), b"original public");
        let root = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .find(|path| path.file_name().map(|n| n.to_string_lossy().starts_with(".plinth-binding-")).unwrap_or(false))
            .expect("recovery root must remain");
        assert!(root.join("pending").is_file());
        assert_eq!(std::fs::read(root.join("original").join(FILE_NAME)).unwrap(), b"original public");
        assert!(retained.iter().any(|path| path == &root), "retained: {retained:?}");
    }
}
