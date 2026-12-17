//! Moving a model library root (issue #125): what a move would take, and the move itself.
//!
//! A library root (ADR 0002, "Data root") is one folder with managed sub-folders: `store/`, `models/`, `engines/`,
//! `derived/`, `runs/`, `downloads/` and `venvs/` (the isolated recovery environments of repaired builds, kept outside
//! the build folders so install manifests stay intact). Switching the active root to another folder only changes which
//! one Plinth uses: no file moves, and the old folder stays a known root. *Moving* the library is this module: on one
//! volume its managed folders are renamed into the new root; across volumes they are copied to the new root and the old
//! managed folders stay intact there as a locatable source copy, beside anything the person put in the root themselves.
//!
//! The bytes: on one volume a move is a rename, which is instant and copies nothing. Across volumes every file is copied
//! and checked against its source (SHA-256 of the bytes written), reconciled against the still-live source for writes
//! that happened during the copy, and then the staging folder is renamed into place. The source folders stay where they
//! are: writers outside Plinth cannot be excluded, so a final digest is not treated as mutual exclusion and the old copy
//! is kept at its original, locatable path and reported in `left_behind`. A hard link is copied once: the second name of
//! the same data becomes a hard link on the target instead of a second copy, so `store/` and the links in `models/` stay
//! one copy on the new disk. A copy that fails, is cancelled or cannot fit is taken back whole: the half-written copy
//! lives in a staging folder next to the target, which is removed, and neither the source nor anything already in the
//! target is changed or deleted.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use plinth_core::msg::{Code, Coded, HasCode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, IoContext, Result};
use crate::filelock::{self, FileIdentity};

/// The folders a library root holds. A move takes these and nothing else: a file the person keeps in the root itself
/// stays where it is, so a bookkeeping file next to the library is never swept away with it. `venvs` holds the isolated
/// recovery environments of repaired builds; moving the library must take them so the selected interpreter does not stay
/// behind in the old location.
pub const LAYOUT_DIRS: [&str; 7] = ["store", "models", "engines", "derived", "runs", "downloads", "venvs"];

/// The staging folder of a copy: `<target>.plinth-migrating`, next to the target so the final step is one rename.
pub const STAGING_SUFFIX: &str = ".plinth-migrating";

/// Short prefix of the unique sibling name that holds an existing empty target directory while staging is published.
/// It is deliberately independent of the target's own leaf name so a long (but legal) target name cannot push the
/// backup name past the filesystem's component limit.
const TARGET_BACKUP_PREFIX: &str = ".plinth-target-";

/// Bound on how many fresh short backup names are tried when another process claims the candidate first.
const TARGET_BACKUP_ATTEMPTS: usize = 16;

/// Bytes read or written in one go. Also the granularity at which a cancel is noticed on one large file.
const CHUNK: usize = 1 << 20;

/// How much is copied between two progress events without a new file starting.
const EMIT_EVERY: u64 = 8 << 20;

/// How many times a cross-volume copy re-enumerates all managed roots and reconciles late source changes before it
/// gives up safely without publishing. Each pass reconciles the live source into staging and confirms the result.
const MAX_CONVERGENCE_PASSES: usize = 4;

#[cfg(test)]
thread_local! {
    static AFTER_RECONCILE_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
    static MEASURE_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
    static BEFORE_PUBLISH_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
    static BEFORE_PUBLISH_RENAME_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
    static BEFORE_PUBLISH_COMMIT_TEST_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn run_after_reconcile_hook() {
    AFTER_RECONCILE_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(not(test))]
fn run_after_reconcile_hook() {}

#[cfg(test)]
fn run_measure_hook() {
    MEASURE_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(not(test))]
fn run_measure_hook() {}

#[cfg(test)]
fn run_before_publish_hook() {
    BEFORE_PUBLISH_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(not(test))]
fn run_before_publish_hook() {}

#[cfg(test)]
fn run_before_publish_rename_hook() {
    BEFORE_PUBLISH_RENAME_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(not(test))]
fn run_before_publish_rename_hook() {}

#[cfg(test)]
fn run_before_publish_commit_hook() {
    BEFORE_PUBLISH_COMMIT_TEST_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook();
        }
    });
}

#[cfg(not(test))]
fn run_before_publish_commit_hook() {}

/// Why a move was refused. Each one is a code the screen words; nothing here builds a sentence for a person.
#[derive(Debug, thiserror::Error)]
pub enum MoveError {
    /// The source folder is not a library root: it does not exist, or holds none of the managed folders.
    #[error("there is no model library in {path}")]
    SourceMissing { path: PathBuf },
    /// The target already holds files. Only an empty folder (or a new one) is taken, so a move can never mix two libraries.
    #[error("{path} already holds files: choose an empty folder for the move")]
    TargetNotEmpty { path: PathBuf },
    /// The target is the source, or one of them is inside the other: the copy could never be taken back cleanly.
    #[error("{to} is inside {from} (or the other way round): choose a folder outside the library")]
    Inside { from: PathBuf, to: PathBuf },
    /// The copy does not match its source after being written: it was taken back, the source is unchanged.
    #[error("{path} does not match the file it was copied from: the copy was removed and nothing was changed")]
    VerifyFailed { path: PathBuf },
    /// A target the operating system cannot place (a volume root, for example) is not a library folder.
    #[error("{path} is not a folder Plinth can move the library into")]
    BadTarget { path: PathBuf },
    /// Something in the library is neither a file nor a folder (a symlink or a junction): copying it would silently
    /// change what it points at, so a move refuses and names it.
    #[error("{path} is a link, not a file or a folder: Plinth does not move links")]
    Link { path: PathBuf },
    /// A download or a conversion is unfinished under the root: moving it now would strand the partial file.
    #[error("these downloads are not finished: {files:?}; resume or cancel them first")]
    Unfinished { files: Vec<String> },
    /// A model imports files that live outside the root (an import from another volume references them in place):
    /// a move would leave the model depending on the old folder, so it is refused instead.
    #[error("these models use files that stay outside the library: {models:?}")]
    ExternalModels { models: Vec<String> },
}

impl HasCode for MoveError {
    fn coded(&self) -> Coded {
        match self {
            MoveError::SourceMissing { path } => Coded::new(Code::LibMoveSourceMissing).path("path", path),
            MoveError::TargetNotEmpty { path } => Coded::new(Code::LibMoveTargetNotEmpty).path("path", path),
            MoveError::Inside { from, to } => Coded::new(Code::LibMoveInside).path("source", from).path("target", to),
            MoveError::VerifyFailed { path } => Coded::new(Code::LibMoveVerifyFailed).path("path", path),
            MoveError::BadTarget { path } => Coded::new(Code::LibMoveBadTarget).path("path", path),
            MoveError::Link { path } => Coded::new(Code::LibMoveLink).path("path", path),
            MoveError::Unfinished { files } => Coded::new(Code::LibMoveUnfinished).with("files", serde_json::json!(files)),
            MoveError::ExternalModels { models } => Coded::new(Code::LibMoveExternal).with("models", serde_json::json!(models)),
        }
    }
}

/// What a move would do, before anything is written. The screen shows it in the "move the models" choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MovePlan {
    pub source: PathBuf,
    pub target: PathBuf,
    /// The managed folders the source holds (`store`, `models`, …).
    pub dirs: Vec<String>,
    pub files: u64,
    /// The bytes to write, with a hard link counted once (its second name links to the first copy).
    pub bytes: u64,
    /// Free space where the target would be made.
    pub free_bytes: u64,
    /// One volume: a rename, nothing is copied and no space is needed.
    pub same_volume: bool,
    /// `false` when a copy cannot fit; the screen then offers only "change the path".
    pub fits: bool,
    /// Unfinished downloads under the root (`downloads/**/*.part`). A move is refused while one is there: the partial
    /// file belongs to a download that would not be where it resumes from any more.
    #[serde(default)]
    pub parts: Vec<String>,
    /// Models whose import references files outside the root. Those files are not moved (they stay where the person
    /// keeps them), so a move is refused while one exists: the library would keep depending on the old folder.
    #[serde(default)]
    pub external: Vec<ExternalImport>,
}

/// How a plan is made. Tests set the free space and force the copying path, since one machine has one volume.
#[derive(Debug, Clone, Copy, Default)]
pub struct MoveOptions {
    /// Free space to plan with, `None` reads it from the target's volume.
    pub available_bytes: Option<u64>,
    /// Copy even when both folders are on one volume (a copy is what a real second disk does).
    pub force_copy: bool,
}

impl MovePlan {
    /// Refuse the move when the copy cannot fit. A rename on one volume needs no space.
    pub fn check_space(&self) -> Result<()> {
        if self.same_volume || self.fits {
            return Ok(());
        }
        Err(Error::InsufficientSpace { dir: self.target.clone(), needed: self.bytes, available: self.free_bytes })
    }
}

/// Where a move is: the copy and its check, and how it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MoveState {
    Running,
    Done,
    Failed,
    Cancelled,
}

/// One progress event. `label` is the file being written, relative to the library root with forward slashes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoveProgress {
    pub state: MoveState,
    pub files_done: u64,
    pub files_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub label: String,
    /// What went wrong, for the screen: a code and its parameters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<Coded>,
    /// Paths whose contents were left untouched (kept source folders, or a displaced target directory whose late
    /// writes could not be cleaned). Also present on a failed event when restoration had to leave the displaced
    /// directory in place; the error code and message stay the original failure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_behind: Vec<PathBuf>,
}

impl MoveProgress {
    pub fn pct(&self) -> f64 {
        if self.state == MoveState::Done {
            return 1.0;
        }
        if self.bytes_total == 0 {
            return 0.0;
        }
        (self.bytes_done as f64 / self.bytes_total as f64).clamp(0.0, 1.0)
    }
}

/// Receives the events of a move. Must be cheap: it is called from the thread that copies the files.
pub trait MoveSink: Send + Sync {
    fn emit(&self, progress: &MoveProgress);
}

#[derive(Debug, Default, Clone, Copy)]
pub struct NullMoveSink;

impl MoveSink for NullMoveSink {
    fn emit(&self, _progress: &MoveProgress) {}
}

/// Forwards to a closure, e.g. `|p| app.emit("library://move", p)`.
pub struct FnMoveSink<F: Fn(&MoveProgress) + Send + Sync>(pub F);

impl<F: Fn(&MoveProgress) + Send + Sync> MoveSink for FnMoveSink<F> {
    fn emit(&self, progress: &MoveProgress) {
        (self.0)(progress)
    }
}

/// Keeps every event, for tests.
#[derive(Default)]
pub struct CollectMoveSink(pub Mutex<Vec<MoveProgress>>);

impl MoveSink for CollectMoveSink {
    fn emit(&self, progress: &MoveProgress) {
        self.0.lock().unwrap().push(progress.clone());
    }
}

impl CollectMoveSink {
    pub fn events(&self) -> Vec<MoveProgress> {
        self.0.lock().unwrap().clone()
    }
}

/// The one switch a person can throw while a copy runs. Shared with the thread that copies.
#[derive(Debug, Default, Clone)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// What a finished move did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveOutcome {
    /// `false` for a rename on one volume: nothing was copied.
    pub copied: bool,
    pub files: u64,
    pub bytes: u64,
    pub elapsed_ms: u64,
    /// Paths whose contents were left untouched. Managed source folders stay at the old library on a cross-volume
    /// move (and a same-volume move lists a managed path a late writer recreated after the rename). A displaced
    /// original empty target directory is added when its non-recursive cleanup fails, for example because a late
    /// writer added a file to it; that path is the actual folder holding those bytes. Nothing there was deleted, and a
    /// path may hold a duplicate of the new root or files written late. Never a reason to fail a move.
    pub left_behind: Vec<PathBuf>,
}

/// A move that would do nothing, or that the operating system cannot plan.
pub fn plan_move(source: &Path, target: &Path) -> Result<MovePlan> {
    plan_move_with(source, target, MoveOptions::default())
}

/// [`plan_move`] with the free space and the copy path a test decides.
pub fn plan_move_with(source: &Path, target: &Path, opts: MoveOptions) -> Result<MovePlan> {
    let source = source.to_path_buf();
    let target = target.to_path_buf();
    if target.file_name().is_none() {
        return Err(MoveError::BadTarget { path: target }.into());
    }
    let (cs, ct) = (canonical(&source), canonical(&target));
    if ct == cs || ct.starts_with(&cs) || cs.starts_with(&ct) {
        return Err(MoveError::Inside { from: source, to: target }.into());
    }
    if !source.is_dir() {
        return Err(MoveError::SourceMissing { path: source }.into());
    }
    if target.exists() && !is_empty(&target) {
        return Err(MoveError::TargetNotEmpty { path: target }.into());
    }
    let dirs = managed_dirs(&source);
    if dirs.is_empty() {
        return Err(MoveError::SourceMissing { path: source }.into());
    }
    let (files, bytes) = measure(&source, &dirs, None)?;
    let same_volume = !opts.force_copy && on_one_volume(&source, &target);
    let free_bytes = if same_volume { 0 } else { opts.available_bytes.unwrap_or_else(|| available_at(&target)) };
    let parts = partial_names(&source.join("downloads"));
    let external = external_imports(&source);
    Ok(MovePlan { source, target, dirs, files, bytes, free_bytes, same_volume, fits: same_volume || free_bytes >= bytes, parts, external })
}

/// Move the library the plan describes. The plan is checked again first, so a target that filled up in the meantime, or
/// a folder that appeared inside it, is refused before anything is written.
pub fn move_library(plan: &MovePlan, sink: &dyn MoveSink, cancel: &CancelToken) -> Result<MoveOutcome> {
    let started = Instant::now();
    if !plan.source.is_dir() {
        return Err(MoveError::SourceMissing { path: plan.source.clone() }.into());
    }
    if plan.target.exists() && !is_empty(&plan.target) {
        return Err(MoveError::TargetNotEmpty { path: plan.target.clone() }.into());
    }
    // Both refusals are checked again here, not only when the plan was made: a download may have started, and a model
    // may have been imported from another volume, between the screen showing the plan and the person approving it.
    let files = partial_names(&plan.source.join("downloads"));
    if !files.is_empty() {
        return Err(MoveError::Unfinished { files }.into());
    }
    let external = external_imports(&plan.source);
    if !external.is_empty() {
        return Err(MoveError::ExternalModels { models: external.into_iter().map(|e| e.model).collect() }.into());
    }
    plan.check_space()?;
    let mut out = if plan.same_volume {
        rename_dirs(plan, sink, cancel)?
    } else {
        copy_dirs(plan, sink, cancel)?
    };
    out.elapsed_ms = started.elapsed().as_millis() as u64;
    Ok(out)
}

/// One volume, so every managed folder is renamed into the new root. Instant, and a failure puts back what was moved.
fn rename_dirs(plan: &MovePlan, sink: &dyn MoveSink, cancel: &CancelToken) -> Result<MoveOutcome> {
    let existed = plan.target.exists();
    fs::create_dir_all(&plan.target).at(&plan.target)?;
    let mut moved: Vec<&String> = Vec::new();
    let mut done = 0u64;
    for d in &plan.dirs {
        if cancel.is_cancelled() {
            rollback_rename(&plan.target, &plan.source, &moved, existed);
            emit(sink, MoveState::Cancelled, done, plan.files, 0, 0, "");
            return Err(Error::Cancelled);
        }
        let (from, to) = (plan.source.join(d), plan.target.join(d));
        if let Err(e) = fs::rename(&from, &to).at(&from) {
            rollback_rename(&plan.target, &plan.source, &moved, existed);
            emit(sink, MoveState::Failed, done, plan.files, 0, 0, "");
            return Err(e);
        }
        moved.push(d);
        done += 1;
        emit(sink, MoveState::Running, done, plan.files, 0, 0, d);
    }
    let left_behind = source_layout_paths(plan);
    emit_left(sink, MoveState::Done, plan.files, plan.files, 0, 0, "", left_behind.clone());
    Ok(MoveOutcome { copied: false, files: plan.files, bytes: plan.bytes, elapsed_ms: 0, left_behind })
}

/// Puts the folders that were already renamed back where they came from, and takes the new root away when this move made it.
fn rollback_rename(target: &Path, source: &Path, moved: &[&String], existed: bool) {
    for d in moved.iter().rev() {
        let _ = fs::rename(target.join(d), source.join(d));
    }
    if !existed {
        let _ = fs::remove_dir(target);
    }
}

/// Managed layout folders currently present at a library root, in the stable [`LAYOUT_DIRS`] order.
fn managed_dirs(source: &Path) -> Vec<String> {
    LAYOUT_DIRS.iter().filter(|d| source.join(d).is_dir()).map(|d| d.to_string()).collect()
}

/// Another volume: copy into a staging folder next to the target, then converge every managed root that exists at the
/// still-live source (including roots first created during the copy), confirm the staged copy is stable, and only then
/// rename the staging folder into place. The source folders are never hidden, renamed or deleted: writers outside Plinth
/// cannot be excluded, so the source stays at its original path and is reported in `left_behind`. Any failure, cancel
/// or failure to stabilize within the bounded passes before publication removes only the staging folder; the source and
/// anything already at the target stay untouched. Publication itself is the commit point and is never rolled back.
fn copy_dirs(plan: &MovePlan, sink: &dyn MoveSink, cancel: &CancelToken) -> Result<MoveOutcome> {
    let staging = staging_dir(&plan.target);
    if staging.exists() {
        // A copy a killed Plinth left behind: the source is still at its own path, so this unverified copy is ours to
        // remove before starting over.
        fs::remove_dir_all(&staging).at(&staging)?;
    }
    let mut state = CopyState {
        sink,
        cancel,
        seen: HashMap::new(),
        files_done: 0,
        files_total: plan.files,
        bytes_done: 0,
        bytes_total: plan.bytes,
        last_emit: 0,
        label: String::new(),
    };
    let result = (|| -> Result<()> {
        fs::create_dir_all(&staging).at(&staging)?;
        let initial_dirs = managed_dirs(&plan.source);
        if initial_dirs.is_empty() {
            return Err(MoveError::SourceMissing { path: plan.source.clone() }.into());
        }
        for d in &initial_dirs {
            state.copy_dir(&plan.source.join(d), &staging.join(d), d)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {}
        Err(e) => {
            let kind = if matches!(e, Error::Cancelled) { MoveState::Cancelled } else { MoveState::Failed };
            return Err(fail_and_clean(&staging, &state, sink, e, kind));
        }
    }
    if cancel.is_cancelled() {
        return Err(fail_and_clean(&staging, &state, sink, Error::Cancelled, MoveState::Cancelled));
    }
    // A verification-phase event: the copy is complete and the source is still at its own path, so cancellation, test
    // hooks and a killed process see the point after the copy and before publication.
    state.emit(MoveState::Running);

    // Converge the live source into staging. Re-enumerate every managed root on each pass (a repaired environment's
    // `venvs` may first appear mid-copy), reconcile files added/replaced/removed during the copy, and verify twice so a
    // source change during the first comparison is seen and retried. When the source keeps changing past the bound,
    // fail safely before publication: only staging is removed and the source stays intact at its old path.
    let mut dirs: Vec<String> = Vec::new();
    let mut last_error: Option<Error> = None;
    let mut converged = false;
    for _attempt in 0..MAX_CONVERGENCE_PASSES {
        if cancel.is_cancelled() {
            return Err(fail_and_clean(&staging, &state, sink, Error::Cancelled, MoveState::Cancelled));
        }
        let current_dirs = managed_dirs(&plan.source);
        if current_dirs.is_empty() {
            let err: Error = MoveError::SourceMissing { path: plan.source.clone() }.into();
            return Err(fail_and_clean(&staging, &state, sink, err, MoveState::Failed));
        }
        if let Err(e) = sync_staging_dirs(&staging, &current_dirs, cancel) {
            let kind = if matches!(e, Error::Cancelled) { MoveState::Cancelled } else { MoveState::Failed };
            return Err(fail_and_clean(&staging, &state, sink, e, kind));
        }
        for d in &current_dirs {
            if let Err(e) = reconcile_dir(&plan.source.join(d), &staging.join(d), cancel) {
                let kind = if matches!(e, Error::Cancelled) { MoveState::Cancelled } else { MoveState::Failed };
                return Err(fail_and_clean(&staging, &state, sink, e, kind));
            }
        }
        run_after_reconcile_hook();
        let mut mismatch: Option<Error> = None;
        for d in &current_dirs {
            match verify_tree_equal(&plan.source.join(d), &staging.join(d), cancel) {
                Ok(()) => {}
                Err(e) if matches!(e, Error::Cancelled) => {
                    return Err(fail_and_clean(&staging, &state, sink, e, MoveState::Cancelled));
                }
                Err(e) if matches!(e, Error::Move(MoveError::VerifyFailed { .. })) => {
                    mismatch = Some(e);
                    break;
                }
                Err(e) => return Err(fail_and_clean(&staging, &state, sink, e, MoveState::Failed)),
            }
        }
        if mismatch.is_none() && managed_dirs(&plan.source) != current_dirs {
            mismatch = Some(MoveError::VerifyFailed { path: plan.source.clone() }.into());
        }
        if mismatch.is_none() {
            for d in &current_dirs {
                match verify_tree_equal(&plan.source.join(d), &staging.join(d), cancel) {
                    Ok(()) => {}
                    Err(e) if matches!(e, Error::Cancelled) => {
                        return Err(fail_and_clean(&staging, &state, sink, e, MoveState::Cancelled));
                    }
                    Err(e) if matches!(e, Error::Move(MoveError::VerifyFailed { .. })) => {
                        mismatch = Some(e);
                        break;
                    }
                    Err(e) => return Err(fail_and_clean(&staging, &state, sink, e, MoveState::Failed)),
                }
            }
            if mismatch.is_none() && managed_dirs(&plan.source) != current_dirs {
                mismatch = Some(MoveError::VerifyFailed { path: plan.source.clone() }.into());
            }
        }
        if let Some(e) = mismatch {
            last_error = Some(e);
            continue;
        }
        dirs = current_dirs;
        converged = true;
        break;
    }
    if !converged {
        let err = last_error.unwrap_or_else(|| MoveError::VerifyFailed { path: plan.source.clone() }.into());
        return Err(fail_and_clean(&staging, &state, sink, err, MoveState::Failed));
    }
    if cancel.is_cancelled() {
        return Err(fail_and_clean(&staging, &state, sink, Error::Cancelled, MoveState::Cancelled));
    }
    let (actual_files, actual_bytes) = match measure(&staging, &dirs, Some(cancel)) {
        Ok(v) => v,
        Err(e) => {
            let kind = if matches!(e, Error::Cancelled) { MoveState::Cancelled } else { MoveState::Failed };
            return Err(fail_and_clean(&staging, &state, sink, e, kind));
        }
    };
    // Check cancellation both during the final measurement traversal and immediately before changing the target.
    if cancel.is_cancelled() {
        return Err(fail_and_clean(&staging, &state, sink, Error::Cancelled, MoveState::Cancelled));
    }
    if managed_dirs(&plan.source) != dirs {
        let err: Error = MoveError::VerifyFailed { path: plan.source.clone() }.into();
        return Err(fail_and_clean(&staging, &state, sink, err, MoveState::Failed));
    }
    // The plan checked the target was empty, but another writer may have put files there during the copy. Never remove
    // or overwrite content that appeared there.
    if plan.target.exists() && !is_empty(&plan.target) {
        let err: Error = MoveError::TargetNotEmpty { path: plan.target.clone() }.into();
        return Err(fail_and_clean(&staging, &state, sink, err, MoveState::Failed));
    }
    // The final cancellation check comes before the first irreversible target change. Setting an existing empty target
    // aside and renaming staging into place are the publication commit section: a cancellation arriving after this
    // check is not reported as Cancelled, and it never deletes the original target directory.
    if cancel.is_cancelled() {
        return Err(fail_and_clean(&staging, &state, sink, Error::Cancelled, MoveState::Cancelled));
    }
    run_before_publish_hook();
    let mut displaced: Option<PathBuf> = None;
    if plan.target.exists() {
        if !is_empty(&plan.target) {
            let err: Error = MoveError::TargetNotEmpty { path: plan.target.clone() }.into();
            return Err(fail_and_clean(&staging, &state, sink, err, MoveState::Failed));
        }
        // Keep the original directory itself (identity, attributes, timestamps, ACLs) by renaming it aside until
        // staging is published; on failure it is put back intact. It is only ever removed with non-recursive
        // remove_dir once empty.
        let backup = match displace_target(&plan.target) {
            Ok(p) => p,
            Err(err) => return Err(fail_and_clean(&staging, &state, sink, err, MoveState::Failed)),
        };
        if !is_empty(&backup) {
            // Content arrived in the target before it could be set aside: put the whole directory back untouched.
            let kept = restore_displaced_target(Some(&backup), &plan.target);
            let err: Error = MoveError::TargetNotEmpty { path: plan.target.clone() }.into();
            return Err(fail_and_clean_with_left(&staging, &state, sink, err, MoveState::Failed, kept.as_slice()));
        }
        displaced = Some(backup);
    }
    run_before_publish_rename_hook();
    if plan.target.exists() {
        // Another writer created the target during publication: never overwrite or delete it.
        let err: Error = MoveError::TargetNotEmpty { path: plan.target.clone() }.into();
        let kept = restore_displaced_target(displaced.as_deref(), &plan.target);
        return Err(fail_and_clean_with_left(&staging, &state, sink, err, MoveState::Failed, kept.as_slice()));
    }
    run_before_publish_commit_hook();
    if let Err(e) = rename_dir_no_replace(&staging, &plan.target) {
        let err: Error = if plan.target.exists() && !is_empty(&plan.target) {
            MoveError::TargetNotEmpty { path: plan.target.clone() }.into()
        } else {
            Error::io(&staging, e)
        };
        let kept = restore_displaced_target(displaced.as_deref(), &plan.target);
        return Err(fail_and_clean_with_left(&staging, &state, sink, err, MoveState::Failed, kept.as_slice()));
    }
    let mut kept_destination = Vec::new();
    if let Some(backup) = displaced {
        // Publication succeeded: remove only the displaced original empty directory, never recursively. If a late
        // writer left content inside (or cleanup is refused), keep the bytes and report the real surviving path.
        match fs::remove_dir(&backup) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) if fs::symlink_metadata(&backup).is_ok() => kept_destination.push(backup),
            Err(_) => {}
        }
    }
    // Publication is the commit point: the placed target is never removed or rolled back, and a cancellation arriving
    // after this rename is not reported as Cancelled, so files another writer adds to the new root stay there. The
    // verified source copy stays at the old root too: writers outside Plinth cannot be excluded, so a final digest is
    // not treated as mutual exclusion.
    let mut left_behind = source_layout_paths(plan);
    left_behind.extend(kept_destination);
    state.files_done = actual_files;
    state.files_total = actual_files;
    state.bytes_done = actual_bytes;
    state.bytes_total = actual_bytes;
    emit_left(sink, MoveState::Done, state.files_done, state.files_total, state.bytes_done, state.bytes_total, "", left_behind.clone());
    Ok(MoveOutcome { copied: true, files: actual_files, bytes: actual_bytes, elapsed_ms: 0, left_behind })
}

fn fail_and_clean(staging: &Path, state: &CopyState, sink: &dyn MoveSink, cause: Error, kind: MoveState) -> Error {
    fail_and_clean_with_left(staging, state, sink, cause, kind, &[])
}

fn fail_and_clean_with_left(
    staging: &Path,
    state: &CopyState,
    sink: &dyn MoveSink,
    cause: Error,
    kind: MoveState,
    left_behind: &[PathBuf],
) -> Error {
    let _ = fs::remove_dir_all(staging);
    let mut p = state.event(kind);
    p.left_behind = left_behind.to_vec();
    if kind == MoveState::Failed || !matches!(cause, Error::Cancelled) {
        p.message = Some(cause.coded());
    }
    sink.emit(&p);
    cause
}

/// Managed folders present at the old root: kept source folders of a cross-volume move, or paths a late writer
/// recreated after a same-volume rename. They are never deleted by this module.
fn source_layout_paths(plan: &MovePlan) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = LAYOUT_DIRS
        .iter()
        .map(|d| plan.source.join(d))
        .filter(|p| fs::symlink_metadata(p).is_ok())
        .collect();
    out.sort();
    out
}

/// Keep only the currently existing managed roots in the private staging copy; roots that disappeared from the live
/// source are removed from staging (never from the source).
fn sync_staging_dirs(staging: &Path, dirs: &[String], cancel: &CancelToken) -> Result<()> {
    for d in LAYOUT_DIRS {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        if !dirs.iter().any(|keep| keep == d) {
            remove_any(&staging.join(d))?;
        }
    }
    Ok(())
}

/// Make the staging copy match the live source folder: copy files that appeared or changed while the first copy ran,
/// remove files that disappeared from the source, and keep directories in sync. Every copied file is hashed against
/// the source bytes. The live source itself is never changed, hidden or deleted.
fn reconcile_dir(src: &Path, dst: &Path, cancel: &CancelToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    match fs::symlink_metadata(dst) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => {
            remove_any(dst)?;
            fs::create_dir_all(dst).at(dst)?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir_all(dst).at(dst)?,
        Err(e) => return Err(Error::io(dst, e)),
    }
    let mut entries = fs::read_dir(src).at(src)?.collect::<std::io::Result<Vec<_>>>().at(src)?;
    entries.sort_by_key(|e| e.file_name());
    let mut names = HashSet::new();
    for e in entries {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let name = e.file_name();
        names.insert(name.clone());
        let from = src.join(&name);
        let to = dst.join(&name);
        let kind = e.file_type().at(&from)?;
        if kind.is_dir() {
            reconcile_dir(&from, &to, cancel)?;
        } else if kind.is_file() {
            let (src_sha, src_size) = plinth_core::hash::sha256_file(&from).map_err(Error::from)?;
            let same = match fs::symlink_metadata(&to) {
                Ok(m) if m.is_file() => {
                    let (dst_sha, dst_size) = plinth_core::hash::sha256_file(&to).map_err(Error::from)?;
                    dst_sha == src_sha && dst_size == src_size
                }
                _ => false,
            };
            if !same {
                remove_any(&to)?;
                copy_file_verified(&from, &to, cancel)?;
            }
        } else {
            return Err(MoveError::Link { path: from }.into());
        }
    }
    let dst_entries = fs::read_dir(dst).at(dst)?.collect::<std::io::Result<Vec<_>>>().at(dst)?;
    for e in dst_entries {
        if !names.contains(&e.file_name()) {
            remove_any(&e.path())?;
        }
    }
    Ok(())
}

fn remove_any(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path).at(path),
        Ok(_) => fs::remove_file(path).at(path),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Error::io(path, e)),
    }
}

/// Copy one file from the sealed source and verify its written bytes against the bytes read, without touching the
/// progress counters of the initial copy.
fn copy_file_verified(from: &Path, to: &Path, cancel: &CancelToken) -> Result<()> {
    let size = fs::metadata(from).at(from)?.len();
    let mut src = File::open(from).at(from)?;
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent).at(parent)?;
    }
    let mut dst = File::create(to).at(to)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut written = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(Error::io(from, e)),
        };
        hasher.update(&buf[..n]);
        dst.write_all(&buf[..n]).at(to)?;
        written += n as u64;
    }
    dst.sync_all().at(to)?;
    if written != size {
        return Err(MoveError::VerifyFailed { path: to.to_path_buf() }.into());
    }
    let want = hex::encode(hasher.finalize());
    let (got, got_size) = plinth_core::hash::sha256_file(to).map_err(Error::from)?;
    if got_size != size || got != want {
        return Err(MoveError::VerifyFailed { path: to.to_path_buf() }.into());
    }
    Ok(())
}

/// SHA-256 of one file in `CHUNK` steps so a cancel during a large comparison is noticed promptly.
fn sha256_file_cancellable(path: &Path, cancel: &CancelToken) -> Result<(String, u64)> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut file = File::open(path).at(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    let mut size = 0u64;
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => return Err(Error::io(path, e)),
        };
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((hex::encode(hasher.finalize()), size))
}

/// Full recursive check that two trees have the same names, kinds, sizes and SHA-256 content digests.
fn verify_tree_equal(a: &Path, b: &Path, cancel: &CancelToken) -> Result<()> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let ma = fs::symlink_metadata(a).at(a)?;
    let mb = match fs::symlink_metadata(b) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(MoveError::VerifyFailed { path: b.to_path_buf() }.into());
        }
        Err(e) => return Err(Error::io(b, e)),
    };
    if ma.is_dir() {
        if !mb.is_dir() {
            return Err(MoveError::VerifyFailed { path: b.to_path_buf() }.into());
        }
        let mut ea = fs::read_dir(a).at(a)?.collect::<std::io::Result<Vec<_>>>().at(a)?;
        let mut eb = fs::read_dir(b).at(b)?.collect::<std::io::Result<Vec<_>>>().at(b)?;
        ea.sort_by_key(|e| e.file_name());
        eb.sort_by_key(|e| e.file_name());
        if ea.len() != eb.len() {
            return Err(MoveError::VerifyFailed { path: b.to_path_buf() }.into());
        }
        for (x, y) in ea.iter().zip(eb.iter()) {
            if x.file_name() != y.file_name() {
                return Err(MoveError::VerifyFailed { path: b.to_path_buf() }.into());
            }
            verify_tree_equal(&x.path(), &y.path(), cancel)?;
        }
        Ok(())
    } else if ma.is_file() {
        if !mb.is_file() {
            return Err(MoveError::VerifyFailed { path: b.to_path_buf() }.into());
        }
        let (ha, sa) = sha256_file_cancellable(a, cancel)?;
        let (hb, sb) = sha256_file_cancellable(b, cancel)?;
        if ha != hb || sa != sb {
            return Err(MoveError::VerifyFailed { path: b.to_path_buf() }.into());
        }
        Ok(())
    } else {
        Err(MoveError::Link { path: a.to_path_buf() }.into())
    }
}

struct CopyState<'a> {
    sink: &'a dyn MoveSink,
    cancel: &'a CancelToken,
    /// The file already written for each identity: the second name of one data becomes a hard link, not a copy.
    seen: HashMap<FileIdentity, PathBuf>,
    files_done: u64,
    files_total: u64,
    bytes_done: u64,
    bytes_total: u64,
    last_emit: u64,
    label: String,
}

impl CopyState<'_> {
    fn event(&self, state: MoveState) -> MoveProgress {
        MoveProgress {
            state,
            files_done: self.files_done,
            files_total: self.files_total,
            bytes_done: self.bytes_done,
            bytes_total: self.bytes_total,
            label: self.label.clone(),
            message: None,
            left_behind: Vec::new(),
        }
    }

    fn emit(&self, state: MoveState) {
        self.sink.emit(&self.event(state));
    }

    fn copy_dir(&mut self, src: &Path, dst: &Path, label: &str) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        fs::create_dir_all(dst).at(dst)?;
        let mut entries = fs::read_dir(src).at(src)?.collect::<std::io::Result<Vec<_>>>().at(src)?;
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let name = e.file_name();
            let from = src.join(&name);
            let to = dst.join(&name);
            let kind = e.file_type().at(&from)?;
            let rel = format!("{label}/{}", name.to_string_lossy());
            if kind.is_dir() {
                self.copy_dir(&from, &to, &rel)?;
            } else if kind.is_file() {
                self.copy_file(&from, &to, &rel)?;
            } else {
                return Err(MoveError::Link { path: from }.into());
            }
        }
        Ok(())
    }

    fn copy_file(&mut self, from: &Path, to: &Path, rel: &str) -> Result<()> {
        let size = fs::metadata(from).at(from)?.len();
        let identity = filelock::identity_of(from).ok();
        self.label = rel.to_string();
        // A second name of data already written: linking it costs no space and keeps the library's own hard links.
        // Its bytes are already in `bytes_done` from the copy of the first name, so only the file count moves.
        if let Some(prev) = identity.and_then(|id| self.seen.get(&id)) {
            if fs::hard_link(prev, to).is_ok() {
                self.files_done += 1;
                self.emit(MoveState::Running);
                return Ok(());
            }
        }
        self.copy_verified(from, to, size)?;
        if let Some(id) = identity {
            self.seen.insert(id, to.to_path_buf());
        }
        self.files_done += 1;
        Ok(())
    }

    /// Copies one file and checks the copy against the bytes it read: same size and same SHA-256. A mismatch is an error,
    /// and the whole staging folder is removed by the caller.
    fn copy_verified(&mut self, from: &Path, to: &Path, size: u64) -> Result<()> {
        let mut src = File::open(from).at(from)?;
        let mut dst = File::create(to).at(to)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; CHUNK];
        let mut written = 0u64;
        loop {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let n = match src.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => return Err(Error::io(from, e)),
            };
            hasher.update(&buf[..n]);
            dst.write_all(&buf[..n]).at(to)?;
            written += n as u64;
            self.bytes_done += n as u64;
            if self.bytes_done - self.last_emit >= EMIT_EVERY {
                self.last_emit = self.bytes_done;
                self.emit(MoveState::Running);
            }
        }
        dst.sync_all().at(to)?;
        if written != size {
            return Err(MoveError::VerifyFailed { path: to.to_path_buf() }.into());
        }
        let want = hex::encode(hasher.finalize());
        let (got, got_size) = plinth_core::hash::sha256_file(to).map_err(Error::from)?;
        if got_size != size || got != want {
            return Err(MoveError::VerifyFailed { path: to.to_path_buf() }.into());
        }
        Ok(())
    }
}

fn emit(sink: &dyn MoveSink, state: MoveState, files_done: u64, files_total: u64, bytes_done: u64, bytes_total: u64, label: &str) {
    emit_left(sink, state, files_done, files_total, bytes_done, bytes_total, label, Vec::new());
}

fn emit_left(sink: &dyn MoveSink, state: MoveState, files_done: u64, files_total: u64, bytes_done: u64, bytes_total: u64, label: &str, left_behind: Vec<PathBuf>) {
    sink.emit(&MoveProgress { state, files_done, files_total, bytes_done, bytes_total, label: label.to_string(), message: None, left_behind });
}

/// How many files and how many bytes (hard links counted once) the move takes. When `cancel` is supplied the
/// traversal checks it for every directory entry so cancellation during the final measurement is honored.
fn measure(source: &Path, dirs: &[String], cancel: Option<&CancelToken>) -> Result<(u64, u64)> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut seen: HashMap<FileIdentity, ()> = HashMap::new();
    for d in dirs {
        walk(
            &source.join(d),
            &mut |p: &Path, size: u64| {
                if cancel.is_some_and(|c| c.is_cancelled()) {
                    return Err(Error::Cancelled);
                }
                files += 1;
                match filelock::identity_of(p) {
                    Ok(id) => {
                        if seen.insert(id, ()).is_none() {
                            bytes += size;
                        }
                    }
                    // The identity cannot be read (another program holds the file): count it as its own copy, which is
                    // the worst case the free-space check has to cover.
                    Err(_) => bytes += size,
                }
                Ok(())
            },
            cancel,
        )?;
    }
    Ok((files, bytes))
}

fn walk(dir: &Path, f: &mut impl FnMut(&Path, u64) -> Result<()>, cancel: Option<&CancelToken>) -> Result<()> {
    if cancel.is_some() {
        run_measure_hook();
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Cancelled);
        }
    }
    let mut entries = fs::read_dir(dir).at(dir)?.collect::<std::io::Result<Vec<_>>>().at(dir)?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        if cancel.is_some_and(|c| c.is_cancelled()) {
            return Err(Error::Cancelled);
        }
        let p = e.path();
        let kind = e.file_type().at(&p)?;
        if kind.is_dir() {
            walk(&p, f, cancel)?;
        } else if kind.is_file() {
            f(&p, e.metadata().at(&p)?.len())?;
        } else {
            return Err(MoveError::Link { path: p }.into());
        }
    }
    Ok(())
}

/// A short, unique sibling path for holding an existing empty target directory while staging is published in its
/// place. Its leaf is independent of the target's leaf name and short enough for a legal 255-character target.
fn target_backup_path(target: &Path) -> Result<PathBuf> {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let mut nonce = [0u8; 8];
    getrandom::fill(&mut nonce).map_err(|e| Error::Internal(format!("the system random number generator failed: {e}")))?;
    Ok(parent.join(format!("{TARGET_BACKUP_PREFIX}{}", hex::encode(nonce))))
}

/// Move the target aside with an atomic no-replace rename. A name another writer already claimed is retried with a
/// fresh short name, up to the fixed bound; any other failure is returned as-is.
fn displace_target(target: &Path) -> Result<PathBuf> {
    displace_target_with(target, || target_backup_path(target))
}

fn displace_target_with(target: &Path, mut next: impl FnMut() -> Result<PathBuf>) -> Result<PathBuf> {
    for _ in 0..TARGET_BACKUP_ATTEMPTS {
        let backup = next()?;
        match rename_dir_no_replace(target, &backup) {
            Ok(()) => return Ok(backup),
            Err(e) if backup_name_collision(&e) => continue,
            Err(e) => return Err(Error::io(target, e)),
        }
    }
    Err(Error::Internal(format!("could not choose a free temporary name beside {}", target.display())))
}

fn backup_name_collision(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::AlreadyExists {
        return true;
    }
    #[cfg(windows)]
    {
        return matches!(e.raw_os_error(), Some(80 | 183));
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Rename one directory to a path that must not exist, without replacing an existing file or directory. Windows uses
/// MoveFileExW without MOVEFILE_REPLACE_EXISTING; Linux uses renameat2(RENAME_NOREPLACE); macOS uses renamex_np.
#[cfg(windows)]
fn rename_dir_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    fn wide(p: &Path) -> Vec<u16> {
        let abs = std::path::absolute(p).unwrap_or_else(|_| {
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                std::env::current_dir().map(|c| c.join(p)).unwrap_or_else(|_| p.to_path_buf())
            }
        });
        let mut units: Vec<u16> = abs.as_os_str().encode_wide().map(|u| if u == b'/' as u16 { b'\\' as u16 } else { u }).collect();
        let extended: Vec<u16> = "\\\\?\\".encode_utf16().collect();
        if !units.starts_with(&extended) {
            if units.starts_with(&[b'\\' as u16, b'\\' as u16]) {
                let mut out: Vec<u16> = "\\\\?\\UNC\\".encode_utf16().collect();
                out.extend_from_slice(&units[2..]);
                units = out;
            } else {
                let mut out = extended;
                out.extend_from_slice(&units);
                units = out;
            }
        }
        units.push(0);
        units
    }
    let (from, to) = (wide(from), wide(to));
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
    if ok != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn rename_dir_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::ffi::{c_char, CString};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn renameat2(olddirfd: i32, oldpath: *const c_char, newdirfd: i32, newpath: *const c_char, flags: u32) -> i32;
    }
    const AT_FDCWD: i32 = -100;
    const RENAME_NOREPLACE: u32 = 1;
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains a NUL byte");
    let from_c = CString::new(from.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let to_c = CString::new(to.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let rc = unsafe { renameat2(AT_FDCWD, from_c.as_ptr(), AT_FDCWD, to_c.as_ptr(), RENAME_NOREPLACE) };
    if rc == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    // Some filesystems (for example network mounts or WSL's 9p drive mount) do not implement RENAME_NOREPLACE.
    // Keep the ordinary move working there with an existence check first; filesystems that support the flag
    // (the normal ext4 CI and desktop case) keep the atomic no-replace guarantee.
    if matches!(err.raw_os_error(), Some(22 | 38 | 95)) {
        if fs::symlink_metadata(to).is_ok() {
            return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "destination exists"));
        }
        return fs::rename(from, to);
    }
    Err(err)
}

#[cfg(target_os = "macos")]
fn rename_dir_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::ffi::{c_char, CString};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> i32;
    }
    const RENAME_EXCL: u32 = 0x0000_0004;
    let invalid = || std::io::Error::new(std::io::ErrorKind::InvalidInput, "path contains a NUL byte");
    let from_c = CString::new(from.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let to_c = CString::new(to.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let rc = unsafe { renamex_np(from_c.as_ptr(), to_c.as_ptr(), RENAME_EXCL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn rename_dir_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(to).is_ok() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "destination exists"));
    }
    fs::rename(from, to)
}

/// Restore a displaced original empty target directory when the target path is free. If another writer owns the
/// target path, never replace or delete it; only discard our displaced empty directory with non-recursive remove_dir.
/// Returns the surviving backup path when content or a refused cleanup keeps that directory in place.
fn restore_displaced_target(backup: Option<&Path>, target: &Path) -> Option<PathBuf> {
    let backup = backup?;
    let keep = || fs::symlink_metadata(backup).is_ok().then(|| backup.to_path_buf());
    if target.exists() {
        match fs::remove_dir(backup) {
            Ok(()) => None,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => keep(),
        }
    } else {
        match rename_dir_no_replace(backup, target) {
            Ok(()) => None,
            Err(_) => {
                if target.exists() {
                    match fs::remove_dir(backup) {
                        Ok(()) => None,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                        Err(_) => keep(),
                    }
                } else {
                    keep()
                }
            }
        }
    }
}

/// `<target>.plinth-migrating`, in the target's own folder so the last step is one rename on one volume.
fn staging_dir(target: &Path) -> PathBuf {
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!("{name}{STAGING_SUFFIX}"))
}

fn is_empty(dir: &Path) -> bool {
    fs::read_dir(dir).map(|mut d| d.next().is_none()).unwrap_or(false)
}

/// `canonicalize` with the pieces that are known even when the folder is new: the deepest existing ancestor is resolved,
/// the missing tail is appended unchanged.
fn canonical(p: &Path) -> PathBuf {
    let mut existing = p.to_path_buf();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        if let Ok(c) = fs::canonicalize(&existing) {
            let mut out = c;
            for name in tail.iter().rev() {
                out.push(name);
            }
            return out;
        }
        match (existing.file_name().map(|n| n.to_os_string()), existing.parent().map(|x| x.to_path_buf())) {
            (Some(name), Some(parent)) => {
                tail.push(name);
                existing = parent;
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// Whether both folders are on one volume (a rename is possible). Windows: the drive letter; elsewhere the device.
fn on_one_volume(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        volume(a) == volume(b)
    }
    #[cfg(not(windows))]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| {
            let mut p = p.to_path_buf();
            loop {
                if let Ok(m) = fs::metadata(&p) {
                    return Some(m.dev());
                }
                match p.parent() {
                    Some(parent) => p = parent.to_path_buf(),
                    None => return None,
                }
            }
        };
        match (dev(a), dev(b)) {
            (Some(x), Some(y)) => x == y,
            // A volume that cannot be read as one does not promise a rename: copy, which always works.
            _ => false,
        }
    }
}

#[cfg(windows)]
fn volume(p: &Path) -> Option<String> {
    let mut probe = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().ok()?.join(p) };
    while !probe.exists() {
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => break,
        }
    }
    let s = probe.to_string_lossy();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    // `D:\` or `\\server\share\`: the piece a rename cannot cross.
    if let Some(rest) = s.strip_prefix(r"\\") {
        let mut parts = rest.splitn(3, '\\');
        let server = parts.next().unwrap_or("");
        let share = parts.next().unwrap_or("");
        return Some(format!("\\\\{server}\\{share}").to_ascii_lowercase());
    }
    Some(s.chars().next().map(|c| c.to_ascii_uppercase().to_string()).unwrap_or_default())
}

/// Free space where the target would be made: on the deepest folder of its path that exists now.
fn available_at(target: &Path) -> u64 {
    let mut probe = target.to_path_buf();
    loop {
        if probe.exists() {
            return fs4::available_space(&probe).unwrap_or(0);
        }
        match probe.parent() {
            Some(parent) => probe = parent.to_path_buf(),
            None => return 0,
        }
    }
}

/// Removes a staging folder a killed move left behind. Called by the screen's storage card when it finds one.
pub fn leftover_staging(target: &Path) -> Option<PathBuf> {
    let s = staging_dir(target);
    s.is_dir().then_some(s)
}

/// The unfinished downloads under a library root: every `.part` file below `downloads/`, including the staging folders
/// of a Hub model set. `quarantine/` is left out: a mismatched download was parked there and nothing writes to it, so it
/// is not something a move can strand mid-write.
pub fn partial_downloads(downloads: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: u32) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                let quarantine = depth == 0 && p.file_name().is_some_and(|n| n == "quarantine");
                if depth < 4 && !quarantine {
                    walk(&p, out, depth + 1);
                }
            } else if ft.is_file() && p.to_string_lossy().ends_with(".part") {
                out.push(p);
            }
        }
    }
    walk(downloads, &mut out, 0);
    out.sort();
    out
}

/// The names of the unfinished downloads, as a person reads them: the 16-hex key and `.part` dropped
/// (`Qwen3-8B-Q4_K_M-00001-of-00002.gguf`), which is the sentence a refusal shows.
pub fn partial_names(downloads: &Path) -> Vec<String> {
    partial_downloads(downloads)
        .iter()
        .map(|p| {
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let name = name.strip_suffix(".part").unwrap_or(&name);
            match name.split_once('-') {
                Some((key, rest)) if key.len() == 16 && key.bytes().all(|b| b.is_ascii_hexdigit()) => rest.to_string(),
                _ => name.to_string(),
            }
        })
        .collect()
}

/// A model whose imported files are not in the library: the import sidecar names them by absolute path, on the volume the
/// person keeps them on. A move copies the library root, so those files stay where they are; the model keeps working while
/// that volume is there, and a move would leave it depending on the old folder. The move refuses while one exists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalImport {
    /// The model folder relative to the root, forward slashes (`models/local/M/imported`).
    pub model: String,
    /// The referenced files that exist now and are outside the root.
    pub files: Vec<PathBuf>,
}

/// Every model under `<root>/models` whose import sidecar references at least one existing file outside the root.
pub fn external_imports(root: &Path) -> Vec<ExternalImport> {
    let root_key = canonical(root);
    let mut out = Vec::new();
    walk_sidecars(&root.join("models"), root, &root_key, &mut out, 0);
    out.sort_by(|a, b| a.model.cmp(&b.model));
    out
}

fn walk_sidecars(dir: &Path, root: &Path, root_key: &Path, out: &mut Vec<ExternalImport>, depth: u32) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = rd.flatten().collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let is_sidecar = p.file_name().is_some_and(|n| n == super::IMPORT_SIDECAR);
        if is_sidecar {
            let Some(side) = super::import_sidecar(dir) else { continue };
            let files: Vec<PathBuf> = side
                .referenced
                .into_iter()
                .map(|r| r.absolute)
                .filter(|p| p.exists() && !canonical(p).starts_with(root_key))
                .collect();
            if !files.is_empty() {
                let model = dir.strip_prefix(root).unwrap_or(dir).to_string_lossy().replace('\\', "/");
                out.push(ExternalImport { model, files });
            }
        } else if p.is_dir() {
            walk_sidecars(&p, root, root_key, out, depth + 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, bytes: &[u8]) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, bytes).unwrap();
    }

    /// A source library with a store blob and the two links a model folder holds, one of them a hard link of the blob.
    fn library(dir: &Path) -> PathBuf {
        let root = dir.join("Plinth");
        let blob = root.join("store").join("sha256").join("aa").join("blob");
        write(&blob, &vec![7u8; 4096]);
        let model = root.join("models").join("local").join("M").join("imported");
        fs::create_dir_all(&model).unwrap();
        fs::hard_link(&blob, model.join("m.gguf")).unwrap();
        write(&model.join("plinth.manifest.json"), b"{}");
        write(&root.join("engines").join("llama_cpp").join("b1").join("llama-server.exe"), b"bin");
        write(&root.join("runs").join("20260101-000000-llama").join("stderr.log"), b"log");
        // A file the person keeps in the root itself: never part of a move.
        write(&root.join("notes.txt"), b"mine");
        root
    }

    #[test]
    fn the_plan_counts_a_hard_link_once_and_asks_for_that_much_space() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("D").join("Plinth");
        let plan = plan_move_with(&src, &target, MoveOptions { available_bytes: Some(1_000_000), force_copy: true }).unwrap();
        assert_eq!(plan.files, 5, "the blob, its link, the manifest, the engine file and the run log");
        assert_eq!(plan.bytes, 4096 + 2 + 3 + 3, "the blob and its second name are one copy");
        assert!(!plan.same_volume && plan.fits);
        assert_eq!(plan.free_bytes, 1_000_000);
        assert_eq!(plan.dirs, ["store", "models", "engines", "runs"]);

        // One volume is a rename: nothing is copied, so nothing has to fit.
        let same = plan_move(&src, &d.path().join("Plinth2")).unwrap();
        assert!(same.same_volume && same.fits && same.free_bytes == 0);
        assert!(same.check_space().is_ok());
    }

    #[test]
    fn a_move_on_one_volume_renames_the_folders_and_leaves_the_root_itself_alone() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let plan = plan_move(&src, &target).unwrap();
        assert!(plan.same_volume);
        let sink = CollectMoveSink::default();
        let out = move_library(&plan, &sink, &CancelToken::default()).unwrap();
        assert!(!out.copied);
        assert!(out.left_behind.is_empty(), "a clean same-volume rename leaves no managed path: {:?}", out.left_behind);
        for dir in ["store", "models", "engines", "runs"] {
            assert!(target.join(dir).is_dir(), "{dir} moved");
            assert!(!src.join(dir).exists(), "{dir} is not left behind");
        }
        assert!(target.join("models/local/M/imported/m.gguf").is_file());
        assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert_eq!(fs::read(target.join("models/local/M/imported/plinth.manifest.json")).unwrap(), b"{}");
        assert!(same_file::is_same_file(target.join("store/sha256/aa/blob"), target.join("models/local/M/imported/m.gguf")).unwrap());
        assert_eq!(fs::metadata(target.join("store/sha256/aa/blob")).unwrap().len(), 4096);
        assert_eq!(fs::read(src.join("notes.txt")).unwrap(), b"mine", "the root keeps what the person put there");
        assert_eq!(sink.events().last().unwrap().state, MoveState::Done);
    }

    #[test]
    fn a_copy_checks_every_file_keeps_the_hard_links_and_keeps_the_source_copy() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        assert!(!plan.same_volume);
        let sink = CollectMoveSink::default();
        let out = move_library(&plan, &sink, &CancelToken::default()).unwrap();
        assert!(out.copied);
        for dir in ["store", "models", "engines", "runs"] {
            assert!(out.left_behind.contains(&src.join(dir)), "{dir} is named as kept: {:?}", out.left_behind);
        }
        assert_eq!(out.files, plan.files);
        assert_eq!(out.bytes, plan.bytes);
        // the bytes are the same, and the two names of one data are still one copy on the new volume
        let blob = target.join("store/sha256/aa/blob");
        let link = target.join("models/local/M/imported/m.gguf");
        assert_eq!(fs::read(&blob).unwrap(), vec![7u8; 4096]);
        assert!(same_file::is_same_file(&blob, &link).unwrap(), "the hard link is a link again, not a second copy");
        // the verified source stays at its original path, locatable by the person
        for dir in ["store", "models", "engines", "runs"] {
            assert!(src.join(dir).is_dir(), "{dir} stays at the old root");
        }
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert_eq!(fs::read(src.join("notes.txt")).unwrap(), b"mine");
        assert!(leftover_staging(&target).is_none(), "the staging folder became the target");
        let events = sink.events();
        let last = events.last().unwrap();
        assert_eq!((last.state, last.files_done, last.pct()), (MoveState::Done, plan.files, 1.0));
        assert_eq!((last.bytes_done, last.bytes_total), (plan.bytes, plan.bytes), "one hard link is one copy in the count too");
        assert!(events.iter().all(|e| e.bytes_done <= e.bytes_total), "the bar never runs past its total: {events:?}");
        assert!(events.iter().any(|e| e.label.ends_with("m.gguf")), "{events:?}");
    }

    #[test]
    fn a_copy_that_cannot_fit_is_refused_before_anything_is_written() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: Some(100) }).unwrap();
        assert!(!plan.fits, "{} bytes do not fit in {}", plan.bytes, plan.free_bytes);
        let err = plan.check_space().unwrap_err();
        assert!(matches!(err, Error::InsufficientSpace { .. }), "{err:?}");
        let sink = CollectMoveSink::default();
        assert!(move_library(&plan, &sink, &CancelToken::default()).is_err());
        assert!(!target.exists() && leftover_staging(&target).is_none(), "nothing was written");
        assert!(src.join("models/local/M/imported/m.gguf").is_file(), "the source is untouched");
        // and the person is offered the one number that matters
        assert_eq!(err.coded().params["available"], 100);
        assert_eq!(err.coded().params["needed"], plan.bytes);
    }

    #[test]
    fn a_cancelled_copy_is_taken_back_whole_and_can_be_started_again() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        // one file big enough for a progress event before it is through, so the cancel lands mid-copy
        write(&src.join("models").join("local").join("M").join("imported").join("big.gguf"), &vec![3u8; 12 << 20]);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let cancel = CancelToken::default();
        let stop = cancel.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Running && p.bytes_done > 0 {
                stop.cancel();
            }
        });
        let err = move_library(&plan, &sink, &cancel).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
        assert!(!target.exists(), "the new root was never placed");
        assert!(leftover_staging(&target).is_none(), "the half-written copy was removed");
        for f in ["store/sha256/aa/blob", "models/local/M/imported/m.gguf", "models/local/M/imported/big.gguf"] {
            assert!(src.join(f).is_file(), "{f} is still there");
        }
        // starting again works: no staging folder is in the way
        let out = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap();
        assert!(out.copied);
        assert_eq!(fs::metadata(target.join("models/local/M/imported/big.gguf")).unwrap().len(), 12 << 20);
    }

    #[test]
    fn a_target_with_files_inside_the_source_or_missing_is_named() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let busy = d.path().join("busy");
        write(&busy.join("something.txt"), b"not ours");
        assert!(matches!(plan_move(&src, &busy), Err(Error::Move(MoveError::TargetNotEmpty { .. }))));
        assert!(matches!(plan_move(&src, &src.join("inner")), Err(Error::Move(MoveError::Inside { .. }))));
        assert!(matches!(plan_move(&src, &src), Err(Error::Move(MoveError::Inside { .. }))));
        let empty = d.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert!(plan_move(&src, &empty).is_ok(), "an empty folder is taken over");
        let nothing = d.path().join("nothing");
        fs::create_dir_all(&nothing).unwrap();
        assert!(matches!(plan_move(&nothing, &d.path().join("x")), Err(Error::Move(MoveError::SourceMissing { .. }))));
    }

    /// A download that did not finish leaves a `.part` file under `downloads/`: a move would strand it, so the plan names
    /// it and the move refuses before anything is written. A parked quarantine file and a finished state file are not
    /// unfinished downloads.
    #[test]
    fn an_unfinished_download_stops_the_plan_and_the_move() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let downloads = src.join("downloads");
        write(&downloads.join("0123456789abcdef-Qwen3-8B-Q4_K_M-00001-of-00002.gguf.part"), b"half");
        write(&downloads.join("0123456789abcdef-other.gguf.part.json"), b"{}");
        write(&downloads.join("quarantine").join("fedcba9876543210-bad.gguf.part"), b"parked");
        write(&downloads.join("native-model-1").join("staged.gguf.part"), b"staged");
        let names = partial_names(&downloads);
        assert_eq!(names, ["Qwen3-8B-Q4_K_M-00001-of-00002.gguf", "staged.gguf"], "the key and .part are dropped, quarantine ignored");

        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        assert_eq!(plan.parts, ["Qwen3-8B-Q4_K_M-00001-of-00002.gguf", "staged.gguf"]);
        let err = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap_err();
        match &err {
            Error::Move(MoveError::Unfinished { files }) => assert_eq!(files, &plan.parts),
            other => panic!("{other:?}"),
        }
        assert_eq!(err.coded().params["files"], serde_json::json!(plan.parts));
        assert!(!target.exists() && leftover_staging(&target).is_none(), "nothing was written");

        // Once the download is finished (or cancelled), the same plan goes through.
        fs::remove_file(downloads.join("0123456789abcdef-Qwen3-8B-Q4_K_M-00001-of-00002.gguf.part")).unwrap();
        fs::remove_file(downloads.join("native-model-1").join("staged.gguf.part")).unwrap();
        assert!(move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).is_ok());
    }

    /// A model imported from another volume references its files in place: those bytes are outside the root and a move
    /// does not take them. The plan lists the model, the move refuses it, and the referenced file is untouched.
    #[test]
    fn a_model_that_references_files_outside_the_root_stops_the_move() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let outside = d.path().join("elsewhere").join("Qwen3-8B-Q4_K_M.gguf");
        write(&outside, b"weights that stay where they are");
        let model = src.join("models").join("local").join("M").join("imported");
        let side = super::super::ImportSidecar {
            schema: 1,
            source_folder: d.path().join("elsewhere"),
            imported_unix: 1,
            referenced: vec![super::super::ReferencedFile {
                path: "Qwen3-8B-Q4_K_M.gguf".into(),
                absolute: outside.clone(),
                size: 34,
                sha256: "0".repeat(64),
            }],
        };
        write(&model.join(super::super::IMPORT_SIDECAR), &serde_json::to_vec(&side).unwrap());

        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        assert_eq!(plan.external.len(), 1);
        assert_eq!(plan.external[0].model, "models/local/M/imported");
        assert_eq!(plan.external[0].files, vec![outside.clone()]);

        let err = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap_err();
        match &err {
            Error::Move(MoveError::ExternalModels { models }) => assert_eq!(models, &["models/local/M/imported"]),
            other => panic!("{other:?}"),
        }
        assert_eq!(err.coded().params["models"], serde_json::json!(["models/local/M/imported"]));
        assert!(!target.exists(), "nothing was moved");
        assert_eq!(fs::read(&outside).unwrap(), b"weights that stay where they are", "the referenced file is never touched");
        assert!(model.join(super::super::IMPORT_SIDECAR).is_file());

        // A sidecar whose referenced file is inside the root is not an external import.
        let inside = src.join("models").join("local").join("M").join("imported").join("local.gguf");
        write(&inside, b"here");
        let inside_side = super::super::ImportSidecar {
            schema: 1,
            source_folder: src.join("models"),
            imported_unix: 1,
            referenced: vec![super::super::ReferencedFile { path: "local.gguf".into(), absolute: inside, size: 4, sha256: "0".repeat(64) }],
        };
        write(&model.join(super::super::IMPORT_SIDECAR), &serde_json::to_vec(&inside_side).unwrap());
        assert!(external_imports(&src).is_empty(), "a file inside the root moves with it");
        assert!(plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap().external.is_empty());
    }

    /// The rename path is a list of folders: a cancel after the first one puts that folder back where it came from.
    #[test]
    fn a_cancel_between_two_renamed_folders_puts_back_the_one_already_moved() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let plan = plan_move(&src, &target).unwrap();
        let cancel = CancelToken::default();
        let stop = cancel.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Running && p.files_done >= 1 {
                stop.cancel();
            }
        });
        assert!(matches!(move_library(&plan, &sink, &cancel), Err(Error::Cancelled)));
        for dir in ["store", "models", "engines", "runs"] {
            assert!(src.join(dir).is_dir(), "{dir} is back in the old root");
        }
        assert!(!target.exists(), "the new root this move made was removed");
    }

    /// A repaired Basalt environment lives under `<library>/venvs/<engine>/<build>`. A move must take it with the
    /// library (copying and checking it like every other managed folder), so the new root still holds the interpreter
    /// and project files without depending on the old location.
    #[test]
    fn a_move_takes_the_isolated_environment_of_a_repaired_build() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = src.join("venvs").join("basalt").join("v0.8.0-cuda13");
        write(&env.join("uv.lock"), b"version = 1\n");
        write(&env.join("pyproject.toml"), b"[project]\nname = \"basalt\"\n");
        write(&env.join(".venv").join("pyvenv.cfg"), b"home = C:/Python312\n");
        let metadata = env.join(".venv").join("Lib").join("site-packages").join("demo-1.0.dist-info").join("METADATA");
        write(&metadata, b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n");

        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        assert!(plan.dirs.iter().any(|dir| dir == "venvs"), "the isolated environment folder is part of the move: {:?}", plan.dirs);
        let out = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap();
        assert!(out.left_behind.contains(&src.join("venvs")), "{:?}", out.left_behind);
        assert!(src.join("venvs/basalt/v0.8.0-cuda13/uv.lock").is_file(), "the old location keeps the environment copy");
        assert_eq!(fs::read(target.join("venvs/basalt/v0.8.0-cuda13/uv.lock")).unwrap(), b"version = 1\n");
        assert_eq!(fs::read(target.join("venvs/basalt/v0.8.0-cuda13/pyproject.toml")).unwrap(), b"[project]\nname = \"basalt\"\n");
        assert_eq!(fs::read(target.join("venvs/basalt/v0.8.0-cuda13/.venv/pyvenv.cfg")).unwrap(), b"home = C:/Python312\n");
        assert_eq!(fs::read(target.join("venvs/basalt/v0.8.0-cuda13/.venv/Lib/site-packages/demo-1.0.dist-info/METADATA")).unwrap(), b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n");
        assert_eq!(fs::read(src.join("notes.txt")).unwrap(), b"mine", "the old root keeps only what the person put there");
    }

    /// If a move cannot write its staging copy (here the target's parent is a user's file), the isolated environment
    /// stays whole in the old library, the blocking file is untouched and a non-empty target is never overwritten.
    #[test]
    fn a_failed_move_keeps_the_isolated_environment_and_never_overwrites_the_target() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = src.join("venvs").join("basalt").join("v0.8.0-cuda13");
        write(&env.join("uv.lock"), b"version = 1\n");
        write(&env.join(".venv").join("Scripts").join("python.exe"), b"stand-in interpreter");
        let blocker = d.path().join("blocker");
        write(&blocker, b"a user file where the target's parent would be");
        let target = blocker.join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let err = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap_err();
        assert!(!err.to_string().is_empty());
        assert!(!target.exists() && leftover_staging(&target).is_none(), "nothing was written into the target");
        assert_eq!(fs::read(src.join("venvs/basalt/v0.8.0-cuda13/uv.lock")).unwrap(), b"version = 1\n");
        assert_eq!(fs::read(src.join("venvs/basalt/v0.8.0-cuda13/.venv/Scripts/python.exe")).unwrap(), b"stand-in interpreter");
        assert_eq!(fs::read(&blocker).unwrap(), b"a user file where the target's parent would be", "the blocking file is unchanged");

        let busy = d.path().join("busy");
        write(&busy.join("venvs").join("keep.txt"), b"user file in the target");
        assert!(matches!(plan_move(&src, &busy), Err(Error::Move(MoveError::TargetNotEmpty { .. }))));
        assert_eq!(fs::read(busy.join("venvs/keep.txt")).unwrap(), b"user file in the target");
        assert!(src.join("venvs/basalt/v0.8.0-cuda13/uv.lock").is_file());
    }

    fn repaired_env(src: &Path) -> PathBuf {
        let env = src.join("venvs").join("basalt").join("v0.8.0-cuda13");
        write(&env.join("uv.lock"), b"version = 1\n");
        write(&env.join("pyproject.toml"), b"[project]\nname = \"basalt\"\n");
        fs::create_dir_all(env.join(".venv").join("Lib").join("site-packages")).unwrap();
        env
    }

    fn snapshot_files(dir: &Path) -> Vec<(String, &'static str, u64, String)> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, &'static str, u64, String)>) {
            let mut entries = match fs::read_dir(dir) {
                Ok(rd) => rd.collect::<std::io::Result<Vec<_>>>().unwrap(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(e) => panic!("read {}: {e}", dir.display()),
            };
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let p = e.path();
                let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                let ft = e.file_type().unwrap();
                if ft.is_dir() {
                    out.push((rel, "dir", 0, String::new()));
                    walk(base, &p, out);
                } else if ft.is_file() {
                    let bytes = fs::read(&p).unwrap();
                    out.push((rel, "file", bytes.len() as u64, plinth_core::hash::sha256_bytes(&bytes)));
                } else {
                    out.push((rel, "other", 0, String::new()));
                }
            }
        }
        let mut out = Vec::new();
        if dir.is_dir() {
            walk(dir, dir, &mut out);
        }
        out
    }

    fn sealed_entries(src: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(src)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".plinth-moving-"))
            .map(|e| e.path())
            .collect();
        v.sort();
        v
    }

    struct PairSinks<'a, A: MoveSink, B: MoveSink> {
        one: &'a A,
        two: &'a B,
    }
    impl<A: MoveSink, B: MoveSink> MoveSink for PairSinks<'_, A, B> {
        fn emit(&self, p: &MoveProgress) {
            self.one.emit(p);
            self.two.emit(p);
        }
    }

    /// Devin severe finding at 11c0d58: a managed folder (`venvs`) that first appears at the source while the
    /// cross-volume copy is running must be re-enumerated, reconciled and included before publication.
    #[test]
    fn a_managed_folder_first_created_during_a_cross_volume_copy_is_converged_and_kept() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        assert!(!src.join("venvs").exists());
        write(&src.join("store/aaa-large-first.bin"), &vec![b'Q'; 9 << 20]);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        assert!(!plan.dirs.iter().any(|dir| dir == "venvs"), "{:?}", plan.dirs);
        let repair = src.join("venvs/basalt/v0.8.0-cuda13/repair.txt");
        let created = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let created2 = created.clone();
        let repair2 = repair.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Running
                && p.bytes_done >= 8 << 20
                && !created2.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                write(&repair2, b"repaired environment created during the copy");
                write(&repair2.with_file_name("uv.lock"), b"version = 1\n");
            }
        });
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let out = move_library(&plan, &both, &CancelToken::default()).unwrap();
        assert!(created.load(std::sync::atomic::Ordering::SeqCst), "the venvs tree first appeared during the copy");
        assert!(out.left_behind.contains(&src.join("venvs")), "{:?}", out.left_behind);
        assert_eq!(fs::read(&repair).unwrap(), b"repaired environment created during the copy");
        assert_eq!(fs::read(target.join("venvs/basalt/v0.8.0-cuda13/repair.txt")).unwrap(), b"repaired environment created during the copy");
        assert_eq!(fs::read(target.join("venvs/basalt/v0.8.0-cuda13/uv.lock")).unwrap(), b"version = 1\n");
        assert_eq!(collect.events().last().unwrap().state, MoveState::Done);
        assert!(leftover_staging(&target).is_none());
    }

    enum TestHook {
        AfterReconcile,
        Measure,
        BeforePublish,
        BeforePublishRename,
        BeforePublishCommit,
    }

    struct ThreadHookGuard {
        hook: TestHook,
    }

    impl ThreadHookGuard {
        fn after_reconcile(hook: impl FnMut() + 'static) -> Self {
            super::AFTER_RECONCILE_TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
            Self { hook: TestHook::AfterReconcile }
        }

        fn measure(hook: impl FnMut() + 'static) -> Self {
            super::MEASURE_TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
            Self { hook: TestHook::Measure }
        }

        fn before_publish(hook: impl FnMut() + 'static) -> Self {
            super::BEFORE_PUBLISH_TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
            Self { hook: TestHook::BeforePublish }
        }

        fn before_publish_rename(hook: impl FnMut() + 'static) -> Self {
            super::BEFORE_PUBLISH_RENAME_TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
            Self { hook: TestHook::BeforePublishRename }
        }

        fn before_publish_commit(hook: impl FnMut() + 'static) -> Self {
            super::BEFORE_PUBLISH_COMMIT_TEST_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
            Self { hook: TestHook::BeforePublishCommit }
        }
    }

    impl Drop for ThreadHookGuard {
        fn drop(&mut self) {
            match self.hook {
                TestHook::AfterReconcile => super::AFTER_RECONCILE_TEST_HOOK.with(|slot| *slot.borrow_mut() = None),
                TestHook::Measure => super::MEASURE_TEST_HOOK.with(|slot| *slot.borrow_mut() = None),
                TestHook::BeforePublish => super::BEFORE_PUBLISH_TEST_HOOK.with(|slot| *slot.borrow_mut() = None),
                TestHook::BeforePublishRename => super::BEFORE_PUBLISH_RENAME_TEST_HOOK.with(|slot| *slot.borrow_mut() = None),
                TestHook::BeforePublishCommit => super::BEFORE_PUBLISH_COMMIT_TEST_HOOK.with(|slot| *slot.borrow_mut() = None),
            }
        }
    }

    /// A same-name replacement that happens after reconcile but before verification must be picked up by a bounded
    /// convergence pass instead of publishing the stale bytes or failing while the source is still changing once.
    #[test]
    fn a_same_name_replacement_after_reconcile_is_converged_before_publication() {
        let old_bytes = b"old-content-1234";
        let new_bytes = b"new-content-5678";
        assert_eq!(old_bytes.len(), new_bytes.len());
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let file = src.join("store/late-replacement.txt");
        write(&file, old_bytes);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls2 = calls.clone();
        let file2 = file.clone();
        let _guard = ThreadHookGuard::after_reconcile(move || {
            if calls2.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                let tmp = file2.with_extension("plinth-replacement-tmp");
                fs::write(&tmp, new_bytes).unwrap();
                fs::rename(&tmp, &file2).unwrap();
            }
        });
        let out = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap();
        assert!(calls.load(std::sync::atomic::Ordering::SeqCst) >= 2, "the move converged again after the replacement");
        assert_eq!(fs::read(&file).unwrap(), new_bytes, "the live source keeps the replacement");
        assert_eq!(fs::read(target.join("store/late-replacement.txt")).unwrap(), new_bytes, "the target gets the replacement");
        assert!(out.left_behind.contains(&src.join("store")), "{:?}", out.left_behind);
        assert!(leftover_staging(&target).is_none());
    }

    /// A source that keeps replacing a file on every convergence pass must fail safely after the bounded number of
    /// passes: the target is never published, staging is gone, and the source remains whole at its old path.
    #[test]
    fn a_source_that_never_stabilizes_fails_safely_within_the_bound() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let file = src.join("store/unstable.txt");
        write(&file, b"version-000000");
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls2 = calls.clone();
        let file2 = file.clone();
        let _guard = ThreadHookGuard::after_reconcile(move || {
            let n = calls2.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            fs::write(&file2, format!("version-{n:06}")).unwrap();
        });
        let collect = CollectMoveSink::default();
        let err = move_library(&plan, &collect, &CancelToken::default()).unwrap_err();
        let attempts = calls.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(attempts, super::MAX_CONVERGENCE_PASSES, "the convergence loop is bounded");
        assert!(matches!(err, Error::Move(MoveError::VerifyFailed { .. })), "{err:?}");
        assert!(!target.exists(), "an unstable copy is never published");
        assert!(leftover_staging(&target).is_none(), "only the private staging folder was removed");
        assert!(sealed_entries(&src).is_empty());
        assert_eq!(fs::read(&file).unwrap(), format!("version-{attempts:06}").as_bytes(), "the last source write stays at the old root");
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert_eq!(collect.events().last().unwrap().state, MoveState::Failed);
    }

    /// Cancellation that arrives during the final `measure()` traversal must clean staging and return Cancelled
    /// without changing the target or the source.
    #[test]
    fn cancelling_during_the_final_measure_stops_before_publication() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let cancel = CancelToken::default();
        let cancel2 = cancel.clone();
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired2 = fired.clone();
        let _guard = ThreadHookGuard::measure(move || {
            if !fired2.swap(true, std::sync::atomic::Ordering::SeqCst) {
                cancel2.cancel();
            }
        });
        let collect = CollectMoveSink::default();
        let err = move_library(&plan, &collect, &cancel).unwrap_err();
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst), "the cancellation landed inside the final measure");
        assert!(matches!(err, Error::Cancelled), "{err:?}");
        assert!(!target.exists(), "cancellation during measure does not publish");
        assert!(leftover_staging(&target).is_none(), "staging was cleaned");
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert_eq!(collect.events().last().unwrap().state, MoveState::Cancelled);
    }

    /// A cancellation that arrives after publication is the commit point: it must not roll back/delete either copy or
    /// be reported as Cancelled; the move finishes Done with the target's new content preserved.
    #[test]
    fn a_cancel_after_publication_is_done_and_preserves_both_copies() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let cancel = CancelToken::default();
        let cancel2 = cancel.clone();
        let target2 = target.clone();
        let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fired2 = fired.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Done && !fired2.swap(true, std::sync::atomic::Ordering::SeqCst) {
                write(&target2.join("store/published-target-only.txt"), b"written at publication");
                cancel2.cancel();
            }
        });
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let out = move_library(&plan, &both, &cancel).unwrap();
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
        assert!(out.copied);
        assert_eq!(fs::read(target.join("store/published-target-only.txt")).unwrap(), b"written at publication");
        assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert_eq!(collect.events().last().unwrap().state, MoveState::Done, "publication is never reported as Cancelled");
        assert!(leftover_staging(&target).is_none());
    }

    /// A package installed into the source environment after the directory was listed during the copy must reach the
    /// target; the source stays at the old root with the package too.
    #[test]
    fn a_package_added_after_directory_enumeration_is_moved_and_verified() {
        struct LatePackageSink {
            site: PathBuf,
            injected: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }
        impl MoveSink for LatePackageSink {
            fn emit(&self, p: &MoveProgress) {
                if p.state == MoveState::Running
                    && p.bytes_done >= 8 << 20
                    && !self.injected.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    let d = self.site.join("pypdf-7.0.1.dist-info");
                    fs::create_dir_all(&d).unwrap();
                    fs::write(d.join("METADATA"), b"Metadata-Version: 2.1\nName: pypdf\nVersion: 7.0.1\n").unwrap();
                }
            }
        }

        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = repaired_env(&src);
        let site = env.join(".venv").join("Lib").join("site-packages");
        let big = site.join("aaa-large-pre-existing.bin");
        let big_bytes = vec![b'x'; 9 << 20];
        write(&big, &big_bytes);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let injected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sink = LatePackageSink { site: site.clone(), injected: injected.clone() };
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let out = move_library(&plan, &both, &CancelToken::default()).unwrap();
        assert!(injected.load(std::sync::atomic::Ordering::SeqCst), "the external install wrote after enumeration");
        assert!(out.left_behind.contains(&src.join("venvs")), "the kept source is reported: {:?}", out.left_behind);
        let moved_env = target.join("venvs").join("basalt").join("v0.8.0-cuda13");
        let moved_meta = moved_env.join(".venv/Lib/site-packages/pypdf-7.0.1.dist-info/METADATA");
        let meta = fs::read(&moved_meta).unwrap();
        assert_eq!(meta, b"Metadata-Version: 2.1\nName: pypdf\nVersion: 7.0.1\n");
        assert_eq!(plinth_core::hash::sha256_bytes(&meta), plinth_core::hash::sha256_bytes(b"Metadata-Version: 2.1\nName: pypdf\nVersion: 7.0.1\n"));
        assert_eq!(fs::read(moved_env.join(".venv/Lib/site-packages/aaa-large-pre-existing.bin")).unwrap(), big_bytes);
        assert_eq!(fs::read(env.join(".venv/Lib/site-packages/pypdf-7.0.1.dist-info/METADATA")).unwrap(), b"Metadata-Version: 2.1\nName: pypdf\nVersion: 7.0.1\n");
        assert_eq!(fs::read(env.join(".venv/Lib/site-packages/aaa-large-pre-existing.bin")).unwrap(), big_bytes);
        assert!(sealed_entries(&src).is_empty(), "no sealed folder stays in the old root");
        assert!(leftover_staging(&target).is_none());
        assert_eq!(out.files, plan.files + 1, "the late file is counted in the finished move");
        let last = collect.events().last().unwrap().clone();
        assert_eq!((last.state, last.files_done, last.bytes_done), (MoveState::Done, plan.files + 1, out.bytes));
    }

    /// Replacing a file with new bytes of the same size while its directory is being copied must not keep the old bytes
    /// at the target; the file at the target must have the replacement's content and digest.
    #[test]
    fn a_same_name_replacement_after_copy_is_reconciled_by_content() {
        let old_bytes = b"old-content-1234";
        let new_bytes = b"new-content-5678";
        assert_eq!(old_bytes.len(), new_bytes.len());

        struct ReplaceSink {
            path: PathBuf,
            replaced: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }
        impl MoveSink for ReplaceSink {
            fn emit(&self, p: &MoveProgress) {
                if p.state == MoveState::Running
                    && p.bytes_done >= 8 << 20
                    && !self.replaced.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    let tmp = self.path.with_extension("plinth-replacement-tmp");
                    fs::write(&tmp, b"new-content-5678").unwrap();
                    fs::rename(&tmp, &self.path).unwrap();
                }
            }
        }

        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = repaired_env(&src);
        let site = env.join(".venv").join("Lib").join("site-packages");
        let replaced = site.join("aaa-shared.txt");
        write(&replaced, old_bytes);
        write(&site.join("zzz-large.bin"), &vec![b'y'; 9 << 20]);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sink = ReplaceSink { path: replaced.clone(), replaced: done.clone() };
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let out = move_library(&plan, &both, &CancelToken::default()).unwrap();
        assert!(done.load(std::sync::atomic::Ordering::SeqCst));
        assert!(out.left_behind.contains(&src.join("venvs")), "{:?}", out.left_behind);
        let moved = target.join("venvs/basalt/v0.8.0-cuda13/.venv/Lib/site-packages/aaa-shared.txt");
        let moved_bytes = fs::read(&moved).unwrap();
        assert_eq!(moved_bytes, new_bytes, "the same-name replacement won at the target");
        assert_ne!(moved_bytes, old_bytes);
        assert_eq!(plinth_core::hash::sha256_bytes(&moved_bytes), plinth_core::hash::sha256_bytes(new_bytes));
        assert_eq!(out.files, plan.files);
        assert_eq!(out.bytes, plan.bytes);
        assert_eq!(fs::read(&replaced).unwrap(), new_bytes, "the live source keeps its replacement too");
        assert!(sealed_entries(&src).is_empty());
        assert!(leftover_staging(&target).is_none());
        let last = collect.events().last().unwrap().clone();
        assert_eq!((last.state, last.files_done, last.files_total), (MoveState::Done, plan.files, plan.files));
    }

    /// A file written while the last chunk of a large file is still copying is a write right before cleanup; it must be
    /// in the target with its exact digest, and must not be deleted with the source.
    #[test]
    fn a_write_at_the_last_copy_progress_is_preserved_before_cleanup() {
        struct LateWriteSink {
            site: PathBuf,
            wrote: std::sync::Arc<std::sync::atomic::AtomicBool>,
        }
        impl MoveSink for LateWriteSink {
            fn emit(&self, p: &MoveProgress) {
                if p.state == MoveState::Running
                    && p.bytes_done >= 16 << 20
                    && !self.wrote.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    let d = self.site.join("late-7.0.1.dist-info");
                    fs::create_dir_all(&d).unwrap();
                    fs::write(d.join("METADATA"), b"Metadata-Version: 2.1\nName: late\nVersion: 7.0.1\n").unwrap();
                }
            }
        }

        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = repaired_env(&src);
        let site = env.join(".venv").join("Lib").join("site-packages");
        // 17 MiB emits progress at 8 MiB and 16 MiB; the second write is just before the copy finishes.
        write(&site.join("zzz-large.bin"), &vec![b'z'; 17 << 20]);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let wrote = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sink = LateWriteSink { site: site.clone(), wrote: wrote.clone() };
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let out = move_library(&plan, &both, &CancelToken::default()).unwrap();
        assert!(wrote.load(std::sync::atomic::Ordering::SeqCst), "the late write happened before cleanup");
        let moved = target.join("venvs/basalt/v0.8.0-cuda13/.venv/Lib/site-packages/late-7.0.1.dist-info/METADATA");
        let bytes = fs::read(&moved).unwrap();
        assert_eq!(bytes, b"Metadata-Version: 2.1\nName: late\nVersion: 7.0.1\n");
        assert_eq!(plinth_core::hash::sha256_bytes(&bytes), plinth_core::hash::sha256_bytes(b"Metadata-Version: 2.1\nName: late\nVersion: 7.0.1\n"));
        assert_eq!(fs::read(site.join("late-7.0.1.dist-info/METADATA")).unwrap(), b"Metadata-Version: 2.1\nName: late\nVersion: 7.0.1\n");
        assert!(out.left_behind.contains(&src.join("venvs")), "{:?}", out.left_behind);
        assert!(sealed_entries(&src).is_empty());
        assert!(leftover_staging(&target).is_none());
        assert_eq!(out.files, plan.files + 1);
        assert_eq!(out.bytes, plan.bytes + bytes.len() as u64);
        let last = collect.events().last().unwrap().clone();
        assert_eq!((last.state, last.files_done, last.bytes_done), (MoveState::Done, out.files, out.bytes));
    }

    /// A stable cross-volume move copies every managed byte, keeps both sides identical in content and digest, leaves
    /// no sealed or staging folder, and reports the source copy at the old root.
    #[test]
    fn a_stable_move_preserves_digests_and_keeps_the_verified_source_at_the_old_root() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = repaired_env(&src);
        write(&env.join(".venv/Lib/site-packages/demo-1.0.dist-info/METADATA"), b"Name: demo\nVersion: 1.0\n");
        let before = snapshot_files(&env);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let sink = CollectMoveSink::default();
        let out = move_library(&plan, &sink, &CancelToken::default()).unwrap();
        assert!(out.copied);
        assert_eq!(out.files, plan.files);
        assert_eq!(out.bytes, plan.bytes);
        assert!(out.left_behind.contains(&src.join("venvs")), "{:?}", out.left_behind);
        let moved_env = target.join("venvs/basalt/v0.8.0-cuda13");
        assert_eq!(snapshot_files(&moved_env), before, "every path, size and digest matches the old environment");
        assert_eq!(snapshot_files(&env), before, "the source environment stays byte for byte at the old root");
        assert!(sealed_entries(&src).is_empty(), "nothing is hidden in a sealed folder");
        assert!(leftover_staging(&target).is_none());
        let last = sink.events().last().unwrap().clone();
        assert_eq!((last.state, last.files_done, last.bytes_done), (MoveState::Done, plan.files, plan.bytes));
        assert_eq!((last.files_total, last.bytes_total), (plan.files, plan.bytes));
    }

    /// Cancelling after the copy keeps the source at its original path; nothing is placed at the target, no staging
    /// folder remains and the sink reports Cancelled.
    #[test]
    fn a_cancel_after_the_copy_keeps_the_environment_at_the_old_root() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = repaired_env(&src);
        write(&env.join(".venv/Lib/site-packages/demo.txt"), b"demo");
        let before = snapshot_files(&env);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let total = plan.files;
        let cancel = CancelToken::default();
        let stop = cancel.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Running && p.files_done >= total {
                stop.cancel();
            }
        });
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let err = move_library(&plan, &both, &cancel).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
        assert_eq!(snapshot_files(&env), before, "the source environment is whole at its old path");
        assert!(!target.exists() && leftover_staging(&target).is_none());
        assert!(sealed_entries(&src).is_empty(), "nothing was hidden or left behind");
        let events = collect.events();
        let last = events.last().unwrap();
        assert_eq!(last.state, MoveState::Cancelled);
    }

    /// A cancel that races a late write to the source keeps the original environment and the new file at the old
    /// location; nothing is deleted or hidden.
    #[test]
    fn a_cancel_with_a_late_source_write_keeps_the_original_and_the_new_file() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = repaired_env(&src);
        write(&env.join(".venv/Lib/site-packages/demo.txt"), b"demo");
        let before = snapshot_files(&env);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let total = plan.files;
        let cancel = CancelToken::default();
        let stop = cancel.clone();
        let late = src.join("venvs").join("late-writer").join("METADATA");
        let late2 = late.clone();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ran2 = ran.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Running
                && p.files_done >= total
                && !ran2.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                fs::create_dir_all(late2.parent().unwrap()).unwrap();
                fs::write(&late2, b"late write preserved").unwrap();
                stop.cancel();
            }
        });
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let err = move_library(&plan, &both, &cancel).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
        assert!(ran.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(snapshot_files(&env), before, "the original environment stays at the old path");
        assert_eq!(fs::read(&late).unwrap(), b"late write preserved");
        assert!(sealed_entries(&src).is_empty(), "nothing was hidden in a sealed folder");
        assert!(!target.exists() && leftover_staging(&target).is_none());
        let last = collect.events().last().unwrap().clone();
        assert_eq!(last.state, MoveState::Cancelled);
    }

    /// A late writer that adds a file to the source after the copy runs reaches the target through the live reconcile
    /// and stays in the source copy as well.
    #[test]
    fn a_write_after_the_copy_stays_in_the_source_and_reaches_the_target() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = repaired_env(&src);
        write(&env.join(".venv/Lib/site-packages/demo.txt"), b"demo");
        let before = snapshot_files(&env);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let total = plan.files;
        let late = src.join("venvs").join("late-writer").join("METADATA");
        let late2 = late.clone();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ran2 = ran.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Running
                && p.files_done >= total
                && !ran2.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                fs::create_dir_all(late2.parent().unwrap()).unwrap();
                fs::write(&late2, b"late write after copy").unwrap();
            }
        });
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let out = move_library(&plan, &both, &CancelToken::default()).unwrap();
        assert!(ran.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(snapshot_files(&env), before, "the source environment stays whole");
        assert_eq!(fs::read(&late).unwrap(), b"late write after copy");
        assert_eq!(fs::read(target.join("venvs/late-writer/METADATA")).unwrap(), b"late write after copy");
        assert!(out.left_behind.contains(&src.join("venvs")), "{:?}", out.left_behind);
        assert!(sealed_entries(&src).is_empty());
        assert!(leftover_staging(&target).is_none());
        let last = collect.events().last().unwrap().clone();
        assert_eq!(last.state, MoveState::Done);
    }

    /// If the final target placement fails because a user file appeared there, the source stays whole at its old path
    /// and the target's user file is untouched.
    #[test]
    fn a_failed_target_placement_keeps_the_source_and_the_targets_new_file() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let env = repaired_env(&src);
        write(&env.join(".venv/Lib/site-packages/demo.txt"), b"demo");
        let before = snapshot_files(&env);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let total = plan.files;
        let target2 = target.clone();
        let blocker = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let blocker2 = blocker.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Running
                && p.files_done >= total
                && !blocker2.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                fs::create_dir_all(&target2).unwrap();
                fs::write(target2.join("user-target-file.txt"), b"target filled during move").unwrap();
            }
        });
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let err = move_library(&plan, &both, &CancelToken::default()).unwrap_err();
        assert!(blocker.load(std::sync::atomic::Ordering::SeqCst));
        assert!(matches!(err, Error::Move(MoveError::TargetNotEmpty { .. })), "{err:?}");
        assert_eq!(snapshot_files(&env), before, "the source stays whole at the old path after the failed placement");
        assert_eq!(fs::read(target.join("user-target-file.txt")).unwrap(), b"target filled during move", "the target's user file is not overwritten or deleted");
        assert!(sealed_entries(&src).is_empty());
        assert!(leftover_staging(&target).is_none());
        assert!(!target.join("venvs").exists(), "no partly placed library remains in the target");
        assert_eq!(collect.events().last().unwrap().state, MoveState::Failed);
    }

    fn contains_bytes(dir: &Path, needle: &[u8]) -> bool {
        let Ok(rd) = fs::read_dir(dir) else { return false };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if contains_bytes(&p, needle) {
                    return true;
                }
            } else if ft.is_file() {
                if let Ok(bytes) = fs::read(&p) {
                    if bytes.windows(needle.len()).any(|w| w == needle) {
                        return true;
                    }
                }
            }
        }
        false
    }

    /// The cross-volume move keeps the old library at its original, locatable path because writers outside Plinth
    /// cannot be excluded, and reports the kept paths in `left_behind` instead of relying on a final digest to delete it.
    #[test]
    fn a_cross_volume_move_keeps_the_source_copy_locatable_and_reports_it() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let out = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap();
        assert!(out.copied);
        assert!(out.left_behind.contains(&src.join("store")), "the kept source is named: {:?}", out.left_behind);
        assert!(out.left_behind.contains(&src.join("models")), "the kept source is named: {:?}", out.left_behind);
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert!(src.join("models/local/M/imported/m.gguf").is_file());
        assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert!(sealed_entries(&src).is_empty(), "the source is never hidden in a temporary folder");
        assert!(leftover_staging(&target).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn an_open_source_file_does_not_block_the_copy_and_its_late_write_stays_in_the_source() {
        use std::io::{Seek, SeekFrom, Write};
        use std::os::windows::fs::OpenOptionsExt;
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let open_path = src.join("store/sha256/aa/blob");
        let mut held = fs::OpenOptions::new().read(true).write(true).share_mode(0x7).open(&open_path).unwrap();
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let out = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap();
        assert!(out.copied);
        assert!(out.left_behind.contains(&src.join("store")), "{:?}", out.left_behind);
        held.seek(SeekFrom::End(0)).unwrap();
        held.write_all(b"-late-through-open-handle").unwrap();
        held.sync_all().unwrap();
        drop(held);
        let after = fs::read(&open_path).unwrap();
        assert!(after.starts_with(&vec![7u8; 4096]));
        assert!(after.ends_with(b"-late-through-open-handle"), "the late bytes are still in the locatable source");
        assert!(sealed_entries(&src).is_empty());
    }

    /// The old final-digest-to-cleanup window (r4961436687): a writer appends to a source file after its digest was read
    /// but before the move returns. The source is kept, so the late bytes remain findable at the old library.
    #[test]
    fn a_late_write_during_final_verification_stays_in_the_locatable_source() {
        use std::io::Write;
        let marker = b"LATE-FINAL-WINDOW-MARKER-6687";
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        write(&src.join("store/a_open.bin"), b"ORIGINAL-A-OPEN-CONTENT");
        write(&src.join("store/b-large.bin"), &vec![b'L'; 32 << 20]);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let wrote = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wrote2 = wrote.clone();
        let stop2 = stop.clone();
        let target2 = target.clone();
        let src2 = src.clone();
        let t = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !target2.exists() && !stop2.load(std::sync::atomic::Ordering::SeqCst) && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
            let wrappers = sealed_entries(&src2);
            let path = wrappers.first().map(|w| w.join("store/a_open.bin")).unwrap_or_else(|| src2.join("store/a_open.bin"));
            if let Ok(mut f) = fs::OpenOptions::new().append(true).open(&path) {
                let _ = f.write_all(marker);
                let _ = f.sync_all();
                wrote2.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        });
        let outcome = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default());
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        t.join().unwrap();
        assert!(wrote.load(std::sync::atomic::Ordering::SeqCst), "the late writer ran");
        assert!(contains_bytes(&src, marker), "the late bytes are still in the locatable source; outcome={outcome:?}");
        assert_eq!(fs::read(src.join("store/a_open.bin")).unwrap().starts_with(b"ORIGINAL-A-OPEN-CONTENT"), true);
        assert!(src.join("store/b-large.bin").is_file(), "the source stays visible after verification");
        assert!(sealed_entries(&src).is_empty());
        match outcome {
            Ok(out) => {
                assert!(out.left_behind.contains(&src.join("store")), "{:?}", out.left_behind);
                assert!(target.join("store/b-large.bin").is_file());
            }
            Err(Error::Move(MoveError::VerifyFailed { .. })) => {
                assert!(!target.exists(), "a failed verification does not publish the target");
                assert!(leftover_staging(&target).is_none());
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    /// A write into the target after publication (r4961436719) must survive; the published target is never removed or
    /// rolled back when somebody adds a file there.
    #[test]
    fn a_write_to_the_published_target_is_preserved_and_never_deleted() {
        let marker = b"TARGET-ONLY-AFTER-PUBLICATION-6719";
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        write(&src.join("store/a-large.bin"), &vec![b'B'; 32 << 20]);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let wrote = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wrote2 = wrote.clone();
        let target2 = target.clone();
        let t = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !target2.exists() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            let late = target2.join("venvs/target-only.bin");
            fs::create_dir_all(late.parent().unwrap()).unwrap();
            fs::write(&late, marker).unwrap();
            wrote2.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let outcome = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default());
        t.join().unwrap();
        assert!(wrote.load(std::sync::atomic::Ordering::SeqCst));
        assert!(target.join("venvs/target-only.bin").is_file(), "new target content was deleted; outcome={outcome:?}");
        assert_eq!(fs::read(target.join("venvs/target-only.bin")).unwrap(), marker);
        assert!(target.join("store/a-large.bin").is_file(), "the published target stays whole");
        assert!(src.join("store/a-large.bin").is_file(), "the source copy is kept too");
        assert!(matches!(outcome, Ok(_)), "publication is the commit point: {outcome:?}");
    }

    /// An interrupted move (a process killed right after the copy, before publication) leaves the source at its normal
    /// path with all bytes, no hidden sealed directory, and a retry recovers cleanly (r4961436700).
    #[test]
    fn a_killed_move_leaves_the_source_usable_and_a_retry_recovers() {
        if std::env::var_os("PLINTH_MOVE_KILL_CHILD").is_some() {
            let src = PathBuf::from(std::env::var_os("PLINTH_MOVE_KILL_SOURCE").unwrap());
            let target = PathBuf::from(std::env::var_os("PLINTH_MOVE_KILL_TARGET").unwrap());
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
            let sink = FnMoveSink(|p: &MoveProgress| {
                if p.state == MoveState::Running && p.files_done == p.files_total && p.bytes_done >= p.bytes_total {
                    std::process::exit(86);
                }
            });
            let _ = move_library(&plan, &sink, &CancelToken::default());
            std::process::exit(87);
        }
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let exe = std::env::current_exe().unwrap();
        let status = std::process::Command::new(exe)
            .args(["--nocapture", "a_killed_move_leaves_the_source_usable_and_a_retry_recovers"])
            .env("PLINTH_MOVE_KILL_CHILD", "1")
            .env("PLINTH_MOVE_KILL_SOURCE", &src)
            .env("PLINTH_MOVE_KILL_TARGET", &target)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(86), "the child was killed after copying");
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096], "the source is still visible");
        assert!(src.join("models/local/M/imported/m.gguf").is_file());
        assert!(sealed_entries(&src).is_empty(), "nothing hid the source");
        assert!(crate::Library::open(&src).is_ok());
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        let retry = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let out = move_library(&retry, &CollectMoveSink::default(), &CancelToken::default()).unwrap();
        assert!(out.copied);
        assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert!(src.join("store/sha256/aa/blob").is_file(), "the source copy is kept and reported");
        assert!(out.left_behind.contains(&src.join("store")), "{:?}", out.left_behind);
        assert!(leftover_staging(&target).is_none());
    }

    /// A process killed after publication (before the desktop could switch its settings) leaves both the complete new
    /// root and the still-usable old root; restarting still opens the old library with every file, and another move works.
    #[test]
    fn a_killed_move_after_publication_keeps_both_copies_and_reopens_the_old_root() {
        if std::env::var_os("PLINTH_MOVE_KILL_DONE_CHILD").is_some() {
            let src = PathBuf::from(std::env::var_os("PLINTH_MOVE_KILL_DONE_SOURCE").unwrap());
            let target = PathBuf::from(std::env::var_os("PLINTH_MOVE_KILL_DONE_TARGET").unwrap());
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
            let sink = FnMoveSink(|p: &MoveProgress| {
                if p.state == MoveState::Done {
                    std::process::exit(88);
                }
            });
            let _ = move_library(&plan, &sink, &CancelToken::default());
            std::process::exit(87);
        }
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let exe = std::env::current_exe().unwrap();
        let status = std::process::Command::new(exe)
            .args(["--nocapture", "a_killed_move_after_publication_keeps_both_copies_and_reopens_the_old_root"])
            .env("PLINTH_MOVE_KILL_DONE_CHILD", "1")
            .env("PLINTH_MOVE_KILL_DONE_SOURCE", &src)
            .env("PLINTH_MOVE_KILL_DONE_TARGET", &target)
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(88), "the child was killed after publication");
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096], "the old root still has its library");
        assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096], "the published copy is complete");
        assert!(src.join("models/local/M/imported/m.gguf").is_file());
        assert!(sealed_entries(&src).is_empty());
        assert!(leftover_staging(&target).is_none());
        let reopened = crate::Library::open(&src).unwrap();
        assert_eq!(fs::read(reopened.root().join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        let another = d.path().join("Plinth3");
        let plan = plan_move_with(&src, &another, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let out = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap();
        assert_eq!(fs::read(another.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert!(out.left_behind.contains(&src.join("store")), "{:?}", out.left_behind);
        assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
    }

    /// A layout folder that Library::open creates between the plan and the move (here `downloads`) is not mistaken for a
    /// late writer and does not strand the source.
    #[test]
    fn a_layout_folder_created_by_library_open_after_the_plan_does_not_strand_the_source() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        assert!(!src.join("downloads").exists());
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        assert!(!plan.dirs.iter().any(|d| d == "downloads"));
        let _lib = crate::Library::open(&src).unwrap();
        assert!(src.join("downloads").is_dir());
        let out = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap();
        assert!(out.copied);
        assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert!(src.join("store/sha256/aa/blob").is_file(), "the original library stays visible at its root");
        assert!(src.join("downloads").is_dir());
        assert!(sealed_entries(&src).is_empty());
        assert!(leftover_staging(&target).is_none());
    }

    /// Cancelling during the final comparison stops before publication: the target is never placed, the source stays
    /// whole, and the job reports Cancelled.
    #[test]
    fn cancelling_during_the_final_comparison_stops_before_publication() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        write(&src.join("store/a-large.bin"), &vec![b'C'; 24 << 20]);
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let cancel = CancelToken::default();
        let stop = cancel.clone();
        let sink = FnMoveSink(move |p: &MoveProgress| {
            if p.state == MoveState::Running && p.files_done == p.files_total && p.bytes_done >= p.bytes_total {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    stop.cancel();
                });
            }
        });
        let collect = CollectMoveSink::default();
        let both = PairSinks { one: &sink, two: &collect };
        let err = move_library(&plan, &both, &cancel).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
        assert!(!target.exists(), "a cancelled move does not publish");
        assert!(leftover_staging(&target).is_none());
        assert_eq!(fs::read(src.join("store/a-large.bin")).unwrap().len(), 24 << 20);
        assert!(sealed_entries(&src).is_empty());
        assert_eq!(collect.events().last().unwrap().state, MoveState::Cancelled);
    }

    #[test]
    fn a_cancel_at_the_publish_boundary_commits_and_keeps_the_library() {
        for target_exists in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            if target_exists {
                fs::create_dir_all(&target).unwrap();
            }
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
            let cancel = CancelToken::default();
            let cancel2 = cancel.clone();
            let fired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let fired2 = fired.clone();
            let _guard = ThreadHookGuard::before_publish(move || {
                fired2.store(true, std::sync::atomic::Ordering::SeqCst);
                cancel2.cancel();
            });
            let collect = CollectMoveSink::default();
            let out = move_library(&plan, &collect, &cancel)
                .unwrap_or_else(|e| panic!("cancel after the final pre-publish check must not undo publication (target_exists={target_exists}): {e:?}"));
            assert!(fired.load(std::sync::atomic::Ordering::SeqCst), "the hook fired for target_exists={target_exists}");
            assert!(out.copied);
            assert_eq!(collect.events().last().unwrap().state, MoveState::Done, "publication is past the cancel boundary");
            assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
            for dir in ["store", "models", "engines", "runs"] {
                assert!(target.join(dir).is_dir(), "{dir} published");
                assert!(src.join(dir).is_dir(), "{dir} source kept");
            }
            assert!(leftover_staging(&target).is_none());
        }
    }

    /// A cancel or a failure keeps new files written on both sides: the original source (including its new file) stays
    /// at the old location and a new file in the target is never deleted.
    #[test]
    fn a_cancel_or_failure_preserves_new_files_on_both_sides() {
        for cancel_it in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
            let total = plan.files;
            let cancel = CancelToken::default();
            let stop = cancel.clone();
            let src2 = src.clone();
            let target2 = target.clone();
            let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let ran2 = ran.clone();
            let sink = FnMoveSink(move |p: &MoveProgress| {
                if p.state == MoveState::Running
                    && p.files_done >= total
                    && p.bytes_done >= p.bytes_total
                    && !ran2.swap(true, std::sync::atomic::Ordering::SeqCst)
                {
                    write(&src2.join("store/late-source.txt"), b"late source content");
                    write(&target2.join("keep-target.txt"), b"new target content");
                    if cancel_it {
                        stop.cancel();
                    }
                }
            });
            let collect = CollectMoveSink::default();
            let both = PairSinks { one: &sink, two: &collect };
            let outcome = move_library(&plan, &both, &cancel);
            assert!(ran.load(std::sync::atomic::Ordering::SeqCst));
            assert!(outcome.is_err(), "the move did not finish: {outcome:?}");
            assert_eq!(fs::read(src.join("store/late-source.txt")).unwrap(), b"late source content");
            assert_eq!(fs::read(src.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
            assert_eq!(fs::read(target.join("keep-target.txt")).unwrap(), b"new target content");
            assert!(leftover_staging(&target).is_none());
            assert!(sealed_entries(&src).is_empty());
            let last = collect.events().last().unwrap().clone();
            assert_eq!(last.state, if cancel_it { MoveState::Cancelled } else { MoveState::Failed }, "{last:?}");
            if cancel_it {
                assert!(matches!(outcome.unwrap_err(), Error::Cancelled));
            } else {
                assert!(matches!(outcome.unwrap_err(), Error::Move(MoveError::TargetNotEmpty { .. })));
            }
        }
    }

    fn displaced_target_entries(dir: &Path) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".plinth-target-"))
            .map(|e| e.path())
            .collect();
        v.sort();
        v
    }

    /// A cancel that lands before the final publication check keeps an existing empty target directory, its identity
    /// and its attributes unchanged, cleans only staging, and keeps the source.
    #[test]
    fn a_cancel_before_publish_keeps_existing_empty_target_and_attributes() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        fs::create_dir_all(&target).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o711)).unwrap();
        }
        let target_handle = same_file::Handle::from_path(&target).unwrap();
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let cancel = CancelToken::default();
        let cancel2 = cancel.clone();
        let _guard = ThreadHookGuard::measure(move || cancel2.cancel());
        let collect = CollectMoveSink::default();
        let err = move_library(&plan, &collect, &cancel).unwrap_err();
        assert!(matches!(err, Error::Cancelled), "{err:?}");
        assert!(target.is_dir(), "the original empty target directory stays");
        assert!(is_empty(&target), "the original target stays empty");
        assert_eq!(same_file::Handle::from_path(&target).unwrap(), target_handle, "the original directory was not replaced");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o711, "target attributes stay");
        }
        assert!(leftover_staging(&target).is_none());
        assert!(displaced_target_entries(d.path()).is_empty());
        assert!(src.join("store/sha256/aa/blob").is_file());
        assert_eq!(collect.events().last().unwrap().state, MoveState::Cancelled);
    }

    /// A publish failure after the final cancel check puts an existing empty target directory back with its identity
    /// and attributes; with no original target the path stays absent. Only staging is cleaned.
    #[test]
    fn a_publish_failure_restores_existing_empty_target_and_attributes() {
        for target_exists in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            let target_handle = if target_exists {
                fs::create_dir_all(&target).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&target, fs::Permissions::from_mode(0o711)).unwrap();
                }
                Some(same_file::Handle::from_path(&target).unwrap())
            } else {
                None
            };
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
            let staging = super::staging_dir(&target);
            let _guard = ThreadHookGuard::before_publish_rename(move || {
                fs::remove_dir_all(&staging).unwrap();
            });
            let collect = CollectMoveSink::default();
            let err = move_library(&plan, &collect, &CancelToken::default()).unwrap_err();
            assert!(matches!(err, Error::Io { .. }), "target_exists={target_exists}: {err:?}");
            assert_eq!(collect.events().last().unwrap().state, MoveState::Failed);
            if let Some(handle) = target_handle {
                assert!(target.is_dir(), "the original empty target directory was restored");
                assert!(is_empty(&target), "the restored target stays empty");
                assert_eq!(same_file::Handle::from_path(&target).unwrap(), handle, "the original directory identity was restored");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o711, "target attributes were restored");
                }
            } else {
                assert!(!target.exists(), "no target is left when none existed before");
            }
            assert!(src.join("store/sha256/aa/blob").is_file());
            assert!(leftover_staging(&target).is_none());
            assert!(displaced_target_entries(d.path()).is_empty(), "no displaced directory is left behind");
        }
    }

    /// A file a competing writer puts at the target during publication is never overwritten or deleted; the move fails
    /// with TargetNotEmpty, only staging is cleaned, and the source stays whole.
    #[test]
    fn a_concurrent_new_file_in_target_is_never_overwritten_or_deleted() {
        for target_exists in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            if target_exists {
                fs::create_dir_all(&target).unwrap();
            }
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
            let target2 = target.clone();
            let injected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let injected2 = injected.clone();
            let _guard = ThreadHookGuard::before_publish_rename(move || {
                fs::create_dir_all(&target2).unwrap();
                fs::write(target2.join("keep.txt"), b"competing target content").unwrap();
                injected2.store(true, std::sync::atomic::Ordering::SeqCst);
            });
            let collect = CollectMoveSink::default();
            let err = move_library(&plan, &collect, &CancelToken::default()).unwrap_err();
            assert!(injected.load(std::sync::atomic::Ordering::SeqCst));
            assert!(matches!(err, Error::Move(MoveError::TargetNotEmpty { .. })), "target_exists={target_exists}: {err:?}");
            assert_eq!(collect.events().last().unwrap().state, MoveState::Failed);
            assert_eq!(fs::read(target.join("keep.txt")).unwrap(), b"competing target content");
            assert!(!target.join("store").exists(), "library bytes are not placed over the competitor");
            assert!(src.join("store/sha256/aa/blob").is_file());
            assert!(leftover_staging(&target).is_none());
            assert!(displaced_target_entries(d.path()).is_empty(), "no displaced directory is left behind");
        }
    }

    /// The ordinary cross-volume success path publishes the full library with and without an existing empty target,
    /// keeps the source copy, and leaves neither staging nor a displaced target directory.
    #[test]
    fn a_cross_volume_move_succeeds_with_and_without_existing_empty_target() {
        for target_exists in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            if target_exists {
                fs::create_dir_all(&target).unwrap();
            }
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
            let collect = CollectMoveSink::default();
            let out = move_library(&plan, &collect, &CancelToken::default()).unwrap();
            assert!(out.copied, "target_exists={target_exists}");
            assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
            for dir in ["store", "models", "engines", "runs"] {
                assert!(target.join(dir).is_dir(), "{dir} published");
                assert!(src.join(dir).is_dir(), "{dir} source kept");
                assert!(out.left_behind.contains(&src.join(dir)), "{dir} reported as kept");
            }
            assert!(leftover_staging(&target).is_none());
            assert!(displaced_target_entries(d.path()).is_empty());
            assert_eq!(collect.events().last().unwrap().state, MoveState::Done);
        }
    }

    /// Same-volume rename path: with and without an existing empty target, success keeps an existing target directory
    /// and its attributes, and moves the managed folders into it.
    #[test]
    fn a_same_volume_move_succeeds_with_and_without_existing_empty_target() {
        for target_exists in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            let target_handle = if target_exists {
                fs::create_dir_all(&target).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&target, fs::Permissions::from_mode(0o711)).unwrap();
                }
                Some(same_file::Handle::from_path(&target).unwrap())
            } else {
                None
            };
            let plan = plan_move(&src, &target).unwrap();
            assert!(plan.same_volume);
            let collect = CollectMoveSink::default();
            let out = move_library(&plan, &collect, &CancelToken::default()).unwrap();
            assert!(!out.copied, "target_exists={target_exists}");
            assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
            for dir in ["store", "models", "engines", "runs"] {
                assert!(target.join(dir).is_dir(), "{dir} moved");
                assert!(!src.join(dir).exists(), "{dir} not left behind");
            }
            assert_eq!(fs::read(src.join("notes.txt")).unwrap(), b"mine");
            if let Some(handle) = target_handle {
                assert_eq!(same_file::Handle::from_path(&target).unwrap(), handle, "the existing empty target directory is kept");
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o711, "target attributes stay");
                }
            }
            assert_eq!(collect.events().last().unwrap().state, MoveState::Done);
        }
    }

    /// Same-volume rename path: a cancel after the first folder rolls back the moved folder and preserves an existing
    /// empty target directory and its attributes; without one, the target created for the move is removed.
    #[test]
    fn a_same_volume_cancel_after_first_rename_rolls_back_and_keeps_the_empty_target() {
        for target_exists in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            let target_handle = if target_exists {
                fs::create_dir_all(&target).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&target, fs::Permissions::from_mode(0o711)).unwrap();
                }
                Some(same_file::Handle::from_path(&target).unwrap())
            } else {
                None
            };
            let plan = plan_move(&src, &target).unwrap();
            let cancel = CancelToken::default();
            let stop = cancel.clone();
            let sink = FnMoveSink(move |p: &MoveProgress| {
                if p.state == MoveState::Running && p.files_done >= 1 {
                    stop.cancel();
                }
            });
            let collect = CollectMoveSink::default();
            let both = PairSinks { one: &sink, two: &collect };
            let err = move_library(&plan, &both, &cancel).unwrap_err();
            assert!(matches!(err, Error::Cancelled), "target_exists={target_exists}: {err:?}");
            for dir in ["store", "models", "engines", "runs"] {
                assert!(src.join(dir).is_dir(), "{dir} is back in the source");
            }
            if let Some(handle) = target_handle {
                assert!(target.is_dir() && is_empty(&target), "the original empty target stays empty");
                assert_eq!(same_file::Handle::from_path(&target).unwrap(), handle);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o711);
                }
            } else {
                assert!(!target.exists(), "the target created only for the move is removed");
            }
            assert_eq!(collect.events().last().unwrap().state, MoveState::Cancelled);
        }
    }

    /// A later writer into the displaced empty target directory leaves bytes behind after publication. The move still
    /// commits Done, keeps the source copy listed, and reports the actual surviving backup path in `left_behind`.
    #[test]
    fn a_late_write_in_displaced_target_is_reported_in_left_behind() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        fs::create_dir_all(&target).unwrap();
        let parent = d.path().to_path_buf();
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let _guard = ThreadHookGuard::before_publish_rename(move || {
            let backups = displaced_target_entries(&parent);
            assert_eq!(backups.len(), 1, "one displaced target directory expected");
            fs::write(backups[0].join("late-writer.txt"), b"LATE-WRITE-KEPT").unwrap();
        });
        let collect = CollectMoveSink::default();
        let out = move_library(&plan, &collect, &CancelToken::default()).unwrap();
        let backups = displaced_target_entries(d.path());
        assert_eq!(backups.len(), 1, "non-recursive cleanup must keep the non-empty backup");
        assert_eq!(out.left_behind.iter().filter(|p| **p == backups[0]).count(), 1, "the surviving backup path is reported once: {:?}", out.left_behind);
        for dir in ["store", "models", "engines", "runs"] {
            assert!(out.left_behind.contains(&src.join(dir)), "source directory {dir} stays listed: {:?}", out.left_behind);
        }
        let backup_leaf = backups[0].file_name().unwrap().to_string_lossy().into_owned();
        assert!(backup_leaf.starts_with(".plinth-target-") && backup_leaf.len() <= 40, "short sibling backup name: {backup_leaf}");
        assert_eq!(fs::read(backups[0].join("late-writer.txt")).unwrap(), b"LATE-WRITE-KEPT");
        assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096]);
        assert!(src.join("store/sha256/aa/blob").is_file());
        assert!(leftover_staging(&target).is_none());
        let events = collect.events();
        let last = events.last().unwrap();
        assert_eq!(last.state, MoveState::Done, "publication stays a successful commit");
        assert!(last.left_behind.contains(&backups[0]), "the Done event also names the kept backup path: {:?}", last.left_behind);
        for dir in ["store", "models", "engines", "runs"] {
            assert!(last.left_behind.contains(&src.join(dir)), "the Done event keeps the source list: {:?}", last.left_behind);
        }
    }

    /// A legal 230-character leaf target must not fail because the sibling backup name used to be derived from the full
    /// target leaf; boundary lengths work and one character beyond the staging component limit fails safely.
    #[test]
    fn a_long_legal_target_name_uses_a_short_sibling_backup() {
        for len in [230usize, 238usize] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("t".repeat(len));
            fs::create_dir_all(&target).unwrap();
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: Some(1_000_000) }).unwrap();
            let out = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap_or_else(|e| panic!("len={len}: {e:?}"));
            assert!(out.copied, "len={len}");
            assert_eq!(fs::read(target.join("store/sha256/aa/blob")).unwrap(), vec![7u8; 4096], "len={len}");
            assert!(src.join("store/sha256/aa/blob").is_file(), "len={len}: source kept");
            assert!(displaced_target_entries(d.path()).is_empty(), "len={len}");
            assert!(leftover_staging(&target).is_none(), "len={len}");
        }
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("t".repeat(239));
        fs::create_dir_all(&target).unwrap();
        let handle = same_file::Handle::from_path(&target).unwrap();
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: Some(1_000_000) }).unwrap();
        let err = move_library(&plan, &CollectMoveSink::default(), &CancelToken::default()).unwrap_err();
        assert!(matches!(err, Error::Io { .. }), "{err:?}");
        assert!(target.is_dir() && is_empty(&target), "the original empty target stays");
        assert_eq!(same_file::Handle::from_path(&target).unwrap(), handle);
        assert!(src.join("store/sha256/aa/blob").is_file(), "the source stays whole");
        assert!(displaced_target_entries(d.path()).is_empty(), "no backup was displaced");
    }

    #[cfg(windows)]
    fn review_set_hidden(path: &Path) {
        let out = std::process::Command::new("attrib").args(["+h", path.to_str().unwrap()]).output().unwrap();
        assert!(out.status.success(), "attrib +h failed for {path:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    #[cfg(windows)]
    fn review_dir_attrs(path: &Path) -> (u32, u64) {
        use std::os::windows::fs::MetadataExt;
        let m = fs::symlink_metadata(path).unwrap();
        (m.file_attributes(), m.creation_time())
    }

    /// Short sibling backup names do not depend on the target leaf, collision retries are bounded, and an existing
    /// candidate directory is never replaced by the atomic rename.
    #[test]
    fn backup_names_are_short_independent_and_no_replace_retry_is_bounded() {
        let d = tempfile::tempdir().unwrap();
        let long = d.path().join("z".repeat(230));
        let candidate = target_backup_path(&long).unwrap();
        assert_eq!(candidate.parent().unwrap(), d.path(), "backup stays in the target's parent");
        let leaf = candidate.file_name().unwrap().to_string_lossy().into_owned();
        assert!(leaf.starts_with(".plinth-target-"), "{leaf}");
        assert!(leaf.len() <= 40, "short name independent of the 230-character target leaf: {leaf}");
        assert!(!leaf.contains("zzzz"), "the target leaf is not embedded in the backup name: {leaf}");

        let blocked = d.path().join(".plinth-target-claimed");
        fs::create_dir_all(&blocked).unwrap();
        let blocked_handle = same_file::Handle::from_path(&blocked).unwrap();
        let target = d.path().join("target-a");
        fs::create_dir_all(&target).unwrap();
        let target_handle = same_file::Handle::from_path(&target).unwrap();
        let calls = std::cell::Cell::new(0usize);
        let err = displace_target_with(&target, || {
            calls.set(calls.get() + 1);
            Ok(blocked.clone())
        })
        .unwrap_err();
        assert!(matches!(err, Error::Internal(_)), "{err:?}");
        assert_eq!(calls.get(), TARGET_BACKUP_ATTEMPTS, "collisions are retried only up to the bound");
        assert_eq!(same_file::Handle::from_path(&target).unwrap(), target_handle, "the target is untouched on exhaustion");
        assert_eq!(same_file::Handle::from_path(&blocked).unwrap(), blocked_handle, "the existing candidate directory is never replaced");

        let free = d.path().join(".plinth-target-free");
        let calls2 = std::cell::Cell::new(0usize);
        let got = displace_target_with(&target, || {
            let n = calls2.get();
            calls2.set(n + 1);
            Ok(if n == 0 { blocked.clone() } else { free.clone() })
        })
        .unwrap();
        assert_eq!(got, free, "a colliding candidate is retried with a fresh name");
        assert_eq!(calls2.get(), 2);
        assert!(!target.exists());
        assert!(got.is_dir());
        assert_eq!(same_file::Handle::from_path(&blocked).unwrap(), blocked_handle);
    }

    /// Publication fails after displacement while a late writer keeps content in the backup and a competitor owns the
    /// target: the original error stays, the competitor and late bytes are untouched, and the backup path is reported.
    #[test]
    fn a_failed_publish_with_blocked_restore_keeps_original_error_and_reports_backup() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        fs::create_dir_all(&target).unwrap();
        #[cfg(windows)]
        review_set_hidden(&target);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, fs::Permissions::from_mode(0o711)).unwrap();
        }
        let target_handle = same_file::Handle::from_path(&target).unwrap();
        #[cfg(windows)]
        let attrs = review_dir_attrs(&target);
        let parent = d.path().to_path_buf();
        let target2 = target.clone();
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        let _guard = ThreadHookGuard::before_publish_rename(move || {
            let backups = displaced_target_entries(&parent);
            assert_eq!(backups.len(), 1);
            fs::write(backups[0].join("late-writer.txt"), b"LATE-BY-HELD-DIR").unwrap();
            fs::create_dir_all(&target2).unwrap();
            fs::write(target2.join("keep.txt"), b"COMPETITOR-TARGET").unwrap();
        });
        let collect = CollectMoveSink::default();
        let err = move_library(&plan, &collect, &CancelToken::default()).unwrap_err();
        assert!(matches!(err, Error::Move(MoveError::TargetNotEmpty { .. })), "original error preserved: {err:?}");
        let backups = displaced_target_entries(d.path());
        assert_eq!(backups.len(), 1, "the non-empty backup stays in place");
        let backup = &backups[0];
        assert_eq!(same_file::Handle::from_path(backup).unwrap(), target_handle, "original target identity survives in the backup");
        #[cfg(windows)]
        assert_eq!(review_dir_attrs(backup), attrs, "hidden attribute and creation time survive");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(backup).unwrap().permissions().mode() & 0o777, 0o711);
        }
        assert_eq!(fs::read(backup.join("late-writer.txt")).unwrap(), b"LATE-BY-HELD-DIR");
        assert_eq!(fs::read(target.join("keep.txt")).unwrap(), b"COMPETITOR-TARGET");
        assert!(!target.join("store").exists(), "no library bytes mixed into the competitor");
        assert!(src.join("store/sha256/aa/blob").is_file());
        assert!(leftover_staging(&target).is_none());
        let events = collect.events();
        let last = events.last().unwrap();
        assert_eq!(last.state, MoveState::Failed);
        assert_eq!(last.message.as_ref().unwrap().code, Code::LibMoveTargetNotEmpty, "the original code is not replaced by a restore error");
        assert_eq!(last.left_behind, vec![backup.clone()], "the failed event reports the surviving recovery path");
    }

    /// A publish rename failure after the target check keeps the original I/O error; an empty competing target is never
    /// replaced. If the backup also holds late bytes, restoration is blocked and that path is reported.
    #[test]
    fn a_publish_rename_failure_keeps_original_io_and_reports_blocked_restore() {
        for late_keep in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            fs::create_dir_all(&target).unwrap();
            #[cfg(windows)]
            review_set_hidden(&target);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&target, fs::Permissions::from_mode(0o711)).unwrap();
            }
            let original_handle = same_file::Handle::from_path(&target).unwrap();
            #[cfg(windows)]
            let original_attrs = review_dir_attrs(&target);
            let parent = d.path().to_path_buf();
            let target2 = target.clone();
            let competitor_handle = std::rc::Rc::new(std::cell::RefCell::new(None));
            let competitor_handle2 = competitor_handle.clone();
            let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
            let _guard = ThreadHookGuard::before_publish_commit(move || {
                let backups = displaced_target_entries(&parent);
                assert_eq!(backups.len(), 1);
                if late_keep {
                    fs::write(backups[0].join("late-writer.txt"), b"LATE-BLOCKED-RESTORE").unwrap();
                }
                fs::create_dir_all(&target2).unwrap();
                *competitor_handle2.borrow_mut() = Some(same_file::Handle::from_path(&target2).unwrap());
            });
            let collect = CollectMoveSink::default();
            let err = move_library(&plan, &collect, &CancelToken::default()).unwrap_err();
            assert!(matches!(err, Error::Io { .. }), "late_keep={late_keep}: original publish error stays: {err:?}");
            assert!(target.is_dir() && is_empty(&target), "the competing empty target stays as-is");
            let actual_competitor = same_file::Handle::from_path(&target).unwrap();
            assert_eq!(&actual_competitor, competitor_handle.borrow().as_ref().unwrap());
            assert!(!target.join("store").exists());
            assert!(src.join("store/sha256/aa/blob").is_file());
            assert!(leftover_staging(&target).is_none());
            let events = collect.events();
            let last = events.last().unwrap();
            assert_eq!(last.state, MoveState::Failed);
            assert_eq!(last.message.as_ref().unwrap().code, Code::IoError, "late_keep={late_keep}: original I/O code is kept");
            let backups = displaced_target_entries(d.path());
            if late_keep {
                assert_eq!(backups.len(), 1, "the non-empty backup is kept, never recursively removed");
                let backup = &backups[0];
                assert_eq!(same_file::Handle::from_path(backup).unwrap(), original_handle);
                #[cfg(windows)]
                assert_eq!(review_dir_attrs(backup), original_attrs);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(fs::metadata(backup).unwrap().permissions().mode() & 0o777, 0o711);
                }
                assert_eq!(fs::read(backup.join("late-writer.txt")).unwrap(), b"LATE-BLOCKED-RESTORE");
                assert_eq!(last.left_behind, vec![backup.clone()], "blocked restore path is reported");
            } else {
                assert!(backups.is_empty(), "the empty backup was cleaned non-recursively");
                assert!(last.left_behind.is_empty());
            }
        }
    }

    /// Same-volume rename path: a rename failure midway rolls back earlier folders and preserves an existing empty
    /// target directory and its attributes; without one, the created target is removed.
    #[test]
    fn a_same_volume_failure_mid_rename_rolls_back_and_keeps_the_empty_target() {
        for target_exists in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let src = library(d.path());
            let target = d.path().join("Plinth2");
            let target_handle = if target_exists {
                fs::create_dir_all(&target).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    fs::set_permissions(&target, fs::Permissions::from_mode(0o711)).unwrap();
                }
                Some(same_file::Handle::from_path(&target).unwrap())
            } else {
                None
            };
            let plan = plan_move(&src, &target).unwrap();
            // The plan listed `models`; removing it before the move makes the second rename fail after `store` moved.
            fs::remove_dir_all(src.join("models")).unwrap();
            let collect = CollectMoveSink::default();
            let err = move_library(&plan, &collect, &CancelToken::default()).unwrap_err();
            assert!(matches!(err, Error::Io { .. }), "target_exists={target_exists}: {err:?}");
            assert!(!src.join("models").exists());
            assert!(src.join("store/sha256/aa/blob").is_file(), "the first moved folder was rolled back");
            assert!(src.join("engines").is_dir() && src.join("runs").is_dir());
            if let Some(handle) = target_handle {
                assert!(target.is_dir() && is_empty(&target), "the original empty target stays empty");
                assert_eq!(same_file::Handle::from_path(&target).unwrap(), handle);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(fs::metadata(&target).unwrap().permissions().mode() & 0o777, 0o711);
                }
            } else {
                assert!(!target.exists(), "the target created only for the move is removed on rollback");
            }
            assert_eq!(collect.events().last().unwrap().state, MoveState::Failed);
        }
    }

}
