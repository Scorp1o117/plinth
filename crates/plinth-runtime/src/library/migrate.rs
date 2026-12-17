//! Moving a model library root (issue #125): what a move would take, and the move itself.
//!
//! A library root (ADR 0002, "Data root") is one folder with managed sub-folders: `store/`, `models/`, `engines/`,
//! `derived/`, `runs/`, `downloads/` and `venvs/` (the isolated recovery environments of repaired builds, kept outside
//! the build folders so install manifests stay intact). Switching the active root to another folder only changes which
//! one Plinth uses: no file moves, and the old folder stays a known root. *Moving* the library is this module: everything
//! under those managed folders goes to the new root, and the old root keeps only what the person put there themselves.
//!
//! The bytes: on one volume a move is a rename, which is instant and copies nothing. Across volumes every file is copied,
//! checked against its source (SHA-256 of the bytes written), and only then is the source folder taken away. A hard link
//! is copied once: the second name of the same data becomes a hard link on the target instead of a second copy, so
//! `store/` and the links in `models/` stay one copy on the new disk. A copy that fails, is cancelled or cannot fit is
//! taken back whole: the half-written copy lives in a staging folder next to the target, which is removed, and the source
//! is never touched before the copy it belongs to has been verified.

use std::collections::HashMap;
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

/// Bytes read or written in one go. Also the granularity at which a cancel is noticed on one large file.
const CHUNK: usize = 1 << 20;

/// How much is copied between two progress events without a new file starting.
const EMIT_EVERY: u64 = 8 << 20;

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
    /// Source folders that could not be taken away after the copy was verified. The data is on the target and is whole;
    /// the source keeps a duplicate that the person can delete. Never a reason to fail a move.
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
    let dirs: Vec<String> = LAYOUT_DIRS.iter().filter(|d| source.join(d).is_dir()).map(|d| d.to_string()).collect();
    if dirs.is_empty() {
        return Err(MoveError::SourceMissing { path: source }.into());
    }
    let (files, bytes) = measure(&source, &dirs)?;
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
    emit(sink, MoveState::Done, plan.files, plan.files, 0, 0, "");
    Ok(MoveOutcome { copied: false, files: plan.files, bytes: plan.bytes, elapsed_ms: 0, left_behind: Vec::new() })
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

/// Another volume: copy into a staging folder next to the target, check every file, then rename the staging folder into
/// place and take the source folders away. Anything that goes wrong removes the staging folder and leaves the source.
fn copy_dirs(plan: &MovePlan, sink: &dyn MoveSink, cancel: &CancelToken) -> Result<MoveOutcome> {
    let staging = staging_dir(&plan.target);
    if staging.exists() {
        // A copy a killed Plinth left behind: it was never verified, so it is ours to remove.
        fs::remove_dir_all(&staging).at(&staging)?;
    }
    let mut state = CopyState {
        plan,
        sink,
        cancel,
        seen: HashMap::new(),
        files_done: 0,
        bytes_done: 0,
        last_emit: 0,
        label: String::new(),
    };
    let result = (|| -> Result<()> {
        fs::create_dir_all(&staging).at(&staging)?;
        for d in &plan.dirs {
            state.copy_dir(&plan.source.join(d), &staging.join(d), d)?;
        }
        Ok(())
    })();
    match result {
        Ok(()) => {}
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            let state_kind = if matches!(e, Error::Cancelled) { MoveState::Cancelled } else { MoveState::Failed };
            let coded = e.coded();
            let mut p = state.event(state_kind);
            p.message = Some(coded);
            sink.emit(&p);
            return Err(e);
        }
    }
    if cancel.is_cancelled() {
        let _ = fs::remove_dir_all(&staging);
        emit(sink, MoveState::Cancelled, state.files_done, plan.files, state.bytes_done, plan.bytes, "");
        return Err(Error::Cancelled);
    }
    // Everything is written and checked: the staging folder becomes the new root in one rename.
    if plan.target.exists() {
        // Empty by the plan; removing it lets the rename place the new root in one step.
        let _ = fs::remove_dir(&plan.target);
    }
    if let Err(e) = fs::rename(&staging, &plan.target).at(&staging) {
        let _ = fs::remove_dir_all(&staging);
        let mut p = state.event(MoveState::Failed);
        p.message = Some(e.coded());
        sink.emit(&p);
        return Err(e);
    }
    // Only now, with the new root in place and every file checked, does the source go.
    let mut left_behind = Vec::new();
    for d in &plan.dirs {
        let dir = plan.source.join(d);
        if dir.exists() && fs::remove_dir_all(&dir).is_err() {
            left_behind.push(dir);
        }
    }
    emit(sink, MoveState::Done, plan.files, plan.files, plan.bytes, plan.bytes, "");
    Ok(MoveOutcome { copied: true, files: plan.files, bytes: plan.bytes, elapsed_ms: 0, left_behind })
}

struct CopyState<'a> {
    plan: &'a MovePlan,
    sink: &'a dyn MoveSink,
    cancel: &'a CancelToken,
    /// The file already written for each identity: the second name of one data becomes a hard link, not a copy.
    seen: HashMap<FileIdentity, PathBuf>,
    files_done: u64,
    bytes_done: u64,
    last_emit: u64,
    label: String,
}

impl CopyState<'_> {
    fn event(&self, state: MoveState) -> MoveProgress {
        MoveProgress {
            state,
            files_done: self.files_done,
            files_total: self.plan.files,
            bytes_done: self.bytes_done,
            bytes_total: self.plan.bytes,
            label: self.label.clone(),
            message: None,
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
    sink.emit(&MoveProgress { state, files_done, files_total, bytes_done, bytes_total, label: label.to_string(), message: None });
}

/// How many files and how many bytes (hard links counted once) the move takes.
fn measure(source: &Path, dirs: &[String]) -> Result<(u64, u64)> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut seen: HashMap<FileIdentity, ()> = HashMap::new();
    for d in dirs {
        walk(&source.join(d), &mut |p: &Path, size: u64| {
            files += 1;
            match filelock::identity_of(p) {
                Ok(id) => {
                    if seen.insert(id, ()).is_none() {
                        bytes += size;
                    }
                }
                // The identity cannot be read (another program holds the file): count it as its own copy, which is the
                // worst case the free-space check has to cover.
                Err(_) => bytes += size,
            }
            Ok(())
        })?;
    }
    Ok((files, bytes))
}

fn walk(dir: &Path, f: &mut impl FnMut(&Path, u64) -> Result<()>) -> Result<()> {
    let mut entries = fs::read_dir(dir).at(dir)?.collect::<std::io::Result<Vec<_>>>().at(dir)?;
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let p = e.path();
        let kind = e.file_type().at(&p)?;
        if kind.is_dir() {
            walk(&p, f)?;
        } else if kind.is_file() {
            f(&p, e.metadata().at(&p)?.len())?;
        } else {
            return Err(MoveError::Link { path: p }.into());
        }
    }
    Ok(())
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
        for dir in ["store", "models", "engines", "runs"] {
            assert!(target.join(dir).is_dir(), "{dir} moved");
            assert!(!src.join(dir).exists(), "{dir} is not left behind");
        }
        assert!(target.join("models/local/M/imported/m.gguf").is_file());
        assert_eq!(fs::metadata(target.join("store/sha256/aa/blob")).unwrap().len(), 4096);
        assert_eq!(fs::read(src.join("notes.txt")).unwrap(), b"mine", "the root keeps what the person put there");
        assert_eq!(sink.events().last().unwrap().state, MoveState::Done);
    }

    #[test]
    fn a_copy_checks_every_file_keeps_the_hard_links_and_then_takes_the_source_away() {
        let d = tempfile::tempdir().unwrap();
        let src = library(d.path());
        let target = d.path().join("Plinth2");
        let plan = plan_move_with(&src, &target, MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        assert!(!plan.same_volume);
        let sink = CollectMoveSink::default();
        let out = move_library(&plan, &sink, &CancelToken::default()).unwrap();
        assert!(out.copied);
        assert!(out.left_behind.is_empty());
        assert_eq!(out.files, plan.files);
        assert_eq!(out.bytes, plan.bytes);
        // the bytes are the same, and the two names of one data are still one copy on the new volume
        let blob = target.join("store/sha256/aa/blob");
        let link = target.join("models/local/M/imported/m.gguf");
        assert_eq!(fs::read(&blob).unwrap(), vec![7u8; 4096]);
        assert!(same_file::is_same_file(&blob, &link).unwrap(), "the hard link is a link again, not a second copy");
        // only now is the source gone, and only its managed folders
        for dir in ["store", "models", "engines", "runs"] {
            assert!(!src.join(dir).exists(), "{dir} was taken away after the check");
        }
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
        assert!(out.left_behind.is_empty());
        assert!(!src.join("venvs").exists(), "the old location no longer holds the environment");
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
}
