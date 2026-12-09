//! One cross-process lock per file identity - not per path - and the one way Plinth changes a model file's directory entry.
//!
//! A model's shards are held shared while an engine loads and runs them, and exclusively while something rewrites or replaces them.
//! The lock file is named after the file's identity (volume serial number and file index on Windows, device and inode elsewhere) in
//! the user's local app-data folder (`%LOCALAPPDATA%\Plinth\locks` through the shell's known-folder API on Windows, the platform's
//! local data folder elsewhere), so the same file through another library, another path or a hard link has exactly one lock, and the
//! downloader, the upgrader and every start in this machine's Plinth processes see each other.
//!
//! **The invariant.** The directory entry of a model path is only changed while holding the exclusive lock of the identity it
//! currently names. Taking a lock opens the path, reads the identity, locks it, and then checks that the path still names that file: a
//! replace in between is retried on the new identity, never locked as the old file. Every writer then checks that the handle it
//! writes through has the locked identity, and a replacement locks the new file's identity before the entry is changed, so the new
//! entry is never opened under an identity nobody holds.
//!
//! Lock files are tiny and reused, and a release never deletes one: another process may be waiting on that very file, and the name
//! is only ever removed by the sweep below, which proves first that nobody holds it (it takes the exclusive lock itself, non-blocking,
//! and leaves the file alone when it cannot). The sweep runs once per process, on its first lock, over the whole folder: a `.lock`
//! no process holds is removed, a held one is never touched, and it stops at a time and entry budget so a folder with tens of
//! thousands of entries never delays a start by seconds. `PLINTH_LOCK_DIR` moves the folder for tests and the proof scripts only -
//! a throw-away library gives every file a fresh identity, so one proof run would otherwise leave a lock file per file it touched in
//! the owner's real folder (issue #20: 6,837 empty files from one day). It is not a setting, and nothing makes the folder per-library.
//!
//! **Every Plinth entry point that changes a model entry uses it.** The downloader replaces a same-name model file under the
//! protocol (it materializes the new file beside the entry, locks its identity, and only then renames it over the entry), the MTP
//! safe route and recovery use `replace_locked` with the exclusive lock they already hold, and a start takes `start_lock`s. An
//! import that finds an existing entry fails instead of replacing it, conversions write under `derived/`, and engine installs
//! under `engines/`; none of them changes a model entry.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// `PLINTH_LOCK_DIR`: the folder lock files go in, for tests and the proof scripts and nothing else.
///
/// The folder is normally the user's own local app-data `Plinth/locks`, and it is deliberately not a setting: it is one folder for
/// every library and every Plinth process of this user, which is what makes the same file reached through another library, another
/// path or a hard link have one lock. A test or a proof runs with a throw-away library, where every imported or converted file is a
/// new file identity, so it would leave one new lock file per file in the owner's real folder and nothing would ever remove them
/// (issue #20). Setting this variable puts those lock files inside the throw-away folder instead; unset or empty means the real
/// folder. It is read once per process and logged once at debug level when it is set.
pub const LOCK_DIR_ENV: &str = "PLINTH_LOCK_DIR";

/// What a lock on a model file is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockKind {
    /// A start, and the model it runs: shared, held for as long as the file is in use.
    Start,
    /// A rewrite, replace or recovery: exclusive, so no start can begin meanwhile.
    Maintenance,
}

/// A cross-process lock on one file, held by the open lock file inside; dropping it releases the lock.
#[derive(Debug)]
pub struct FileLock {
    _file: File,
    kind: LockKind,
    identity: FileIdentity,
}

impl FileLock {
    pub fn kind(&self) -> LockKind {
        self.kind
    }

    /// The identity of the file this lock protects: the volume and file number the operating system gives it.
    pub fn identity(&self) -> FileIdentity {
        self.identity
    }
}

/// The identity of an open file: the volume and the file (Windows: `dwVolumeSerialNumber`, `nFileIndexHigh`/`nFileIndexLow`;
/// elsewhere `dev` and `ino`). Two paths, two libraries and a hard link to the same bytes all give the same identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    volume: u64,
    index: u64,
}

impl FileIdentity {
    /// The lock file's name: `<volume>-<file index>.lock`, hex, so it is one short flat name per file.
    pub(crate) fn lock_name(self) -> String {
        format!("{:x}-{:016x}.lock", self.volume, self.index)
    }
}

/// The Windows file information of an open handle (volume, file index, link count).
#[cfg(windows)]
fn file_info(file: &File) -> Option<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` owns a live file handle for the call, and `info` is a valid out parameter.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    (ok != 0).then_some(info)
}

/// The identity of an open file, when the platform can tell.
pub fn file_identity(file: &File) -> Option<FileIdentity> {
    #[cfg(windows)]
    {
        let i = file_info(file)?;
        Some(FileIdentity {
            volume: i.dwVolumeSerialNumber as u64,
            index: ((i.nFileIndexHigh as u64) << 32) | i.nFileIndexLow as u64,
        })
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata().ok()?;
        Some(FileIdentity { volume: m.dev(), index: m.ino() })
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = file;
        None
    }
}

/// The identity of the file `path` names now.
pub fn identity_of(path: &Path) -> LockResult<FileIdentity> {
    let file = File::open(path).map_err(|e| {
        // a program that keeps the file closed to everyone (an engine mapping it, another check reading it) also hides its identity;
        // the sentence says what to do about it instead of showing the raw sharing violation
        #[cfg(windows)]
        if e.raw_os_error() == Some(32) {
            return LockError::Refused(format!(
                "{} is open by another program (an engine that runs it, a download, or a check still reading it). Stop it first.",
                path.display()
            ));
        }
        LockError::io(path, e)
    })?;
    file_identity(&file).ok_or_else(|| {
        LockError::Refused(format!("Plinth cannot read the volume and file number of {}, so it cannot lock it safely.", path.display()))
    })
}

/// The errors of the lock protocol: an I/O failure, or a refusal that explains in one sentence what to do.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("i/o error on {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Refused(String),
}

impl LockError {
    pub(crate) fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        LockError::Io { path: path.into(), source }
    }
}

pub type LockResult<T> = std::result::Result<T, LockError>;

/// The one folder this user's lock files live in: `%LOCALAPPDATA%\Plinth\locks` through the shell's known-folder API on Windows
/// (never an environment variable, the same way the driver folders are found), the platform's local data folder elsewhere. No model or
/// library decides it, so the same file reached through two libraries still has one lock. The two exceptions are neither a model's
/// nor a library's: [`LOCK_DIR_ENV`], set by a test or a proof script, and the test hook that gives one test its own folder.
fn lock_dir() -> Option<PathBuf> {
    if let Some(dir) = test_hooks::lock_dir() {
        return Some(dir);
    }
    match lock_dir_override() {
        Some(dir) => Some(dir.clone()),
        None => default_lock_dir(),
    }
}

/// The folder [`LOCK_DIR_ENV`] names, read once for the lifetime of the process: a variable changed while the process runs cannot
/// move locks that are already held, and one debug line says which folder is in use instead of one per lock.
fn lock_dir_override() -> Option<&'static PathBuf> {
    static OVERRIDE: OnceLock<Option<PathBuf>> = OnceLock::new();
    OVERRIDE
        .get_or_init(|| {
            let dir = std::env::var_os(LOCK_DIR_ENV).filter(|v| !v.is_empty()).map(PathBuf::from);
            if let Some(dir) = &dir {
                log::debug!(
                    "lock files go to {} ({} is set; tests and the proof scripts use it so a throw-away profile's locks stay inside \
                     its own folder)",
                    dir.display(),
                    LOCK_DIR_ENV
                );
            }
            dir
        })
        .as_ref()
}

/// The folder this process' lock files go in, for diagnostics and tests: [`LOCK_DIR_ENV`] when it is set, else the user's own
/// `Plinth/locks`.
pub fn lock_directory() -> Option<PathBuf> {
    lock_dir()
}

/// The folder the user's lock files live in when nothing overrides it: the platform's local app-data `Plinth/locks`.
fn default_lock_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        local_app_data().map(|local| local.join("Plinth").join("locks"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| Path::new(&h).join("Library").join("Application Support").join("Plinth").join("locks"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".local").join("share")))
            .map(|d| d.join("Plinth").join("locks"))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// [`FOLDERID_LocalAppData`](windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData) as `SHGetKnownFolderPath` gives it: the calling
/// user's folder, never a value from an environment variable.
#[cfg(windows)]
fn local_app_data() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_LocalAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    let mut raw: *mut u16 = std::ptr::null_mut();
    // SAFETY: `raw` is written by the call and nothing else is passed to it; on success it points at a null-terminated string this
    // process owns (allocated with `CoTaskMemAlloc`), which is copied below and then freed exactly once with the allocator the shell
    // used.
    let hr = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut raw) };
    if hr < 0 || raw.is_null() {
        return None;
    }
    // SAFETY: the call succeeded, so `raw` points at a null-terminated string this process owns and nothing else refers to; the length
    // is read up to that null, the string is copied into an `OsString`, and only then is the buffer released.
    let dir = unsafe {
        let mut len = 0;
        while *raw.add(len) != 0 {
            len += 1;
        }
        let dir = OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw.cast());
        dir
    };
    Some(PathBuf::from(dir))
}

/// Serialises the sweep with the opening and locking of a lock file in this process, so a sweep never removes the entry of a lock
/// this process holds or is about to take. (Another process is handled by the sweep's own lock: it only deletes a lock file it has
/// locked exclusively, and it never gets that lock on one another process holds.)
static LOCK_FILES: Mutex<()> = Mutex::new(());

/// The lock file of one identity (not of a path or a library): `<volume>-<file index>.lock` in [`lock_dir`], opened and locked with
/// `kind`'s lock. The first lock of a process sweeps the folder first (see [`sweep_stale_locks`]).
fn lock_file_for(id: FileIdentity, kind: LockKind, path: &Path) -> LockResult<File> {
    let _gate = LOCK_FILES.lock().unwrap_or_else(|p| p.into_inner());
    sweep_once();
    let Some(dir) = lock_dir() else {
        return Err(LockError::Refused("Plinth cannot find this user's local app-data folder for its lock files.".into()));
    };
    std::fs::create_dir_all(&dir).map_err(|e| LockError::io(&dir, e))?;
    let file = dir.join(id.lock_name());
    let opened = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&file)
        .map_err(|e| LockError::io(&file, e))?;
    match if kind == LockKind::Start { opened.try_lock_shared() } else { opened.try_lock() } {
        Ok(()) => Ok(opened),
        Err(std::fs::TryLockError::WouldBlock) => Err(lock_refused(kind, path)),
        Err(std::fs::TryLockError::Error(e)) => Err(LockError::io(path, e)),
    }
}

/// How long one sweep may run before it stops and leaves the rest of the folder to a later start. A start (or any first lock of a
/// process) pays at most this once for the whole folder, never a delay in seconds for tens of thousands of entries.
///
/// Measured by hand on the maintainers' machine (Windows 11, NVMe, debug build; 10,000 stale lock files and 40,000 entries that
/// were not lock files, with the bounds lifted for the measurement): one stale lock file costs 84 microseconds to open, lock, check
/// and delete, and an entry that is not a lock file costs 0.5 microseconds to look at. So this budget covers about 3,500 lock files
/// per sweep: the 6,837 files of issue #20 drain in two starts, and a folder of 40,000 entries that are not locks is 19 milliseconds
/// of work in all.
pub const SWEEP_BUDGET: Duration = Duration::from_millis(300);
/// How many directory entries one sweep may look at, whatever the clock says (see [`SWEEP_BUDGET`]): 5,000 entries are about 2
/// milliseconds to list and at most 0.42 seconds to delete, so the time budget normally stops the sweep first and this is the bound
/// that holds even when the time reading does not.
pub const SWEEP_MAX_ENTRIES: usize = 5_000;

/// True once the first lock of this process has run the sweep, so it happens once and not on every lock.
static SWEPT: AtomicBool = AtomicBool::new(false);

/// What one sweep of the lock folder did: what it removed, what it left because a process holds it, and whether it stopped at its
/// budget with entries left for a later start.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Lock files removed: no process held them.
    pub removed: usize,
    /// Lock files left alone: a process holds the lock, or the file could not be opened, locked or proven to be the one named.
    pub kept: usize,
    /// Directory entries looked at, lock files or not.
    pub scanned: usize,
    /// True when the time or entry budget ran out with entries left; a later start continues where this one stopped.
    pub bounded: bool,
    /// How long the sweep took.
    pub elapsed: Duration,
}

/// Removes the lock files in the lock folder that no process holds, now: the same sweep the first lock of a process runs by itself.
/// It returns what it did (tests and the debug log use it) and writes one debug line when it removed something or stopped at its
/// budget, never one per lock file.
pub fn sweep_stale_locks() -> SweepReport {
    let _gate = LOCK_FILES.lock().unwrap_or_else(|p| p.into_inner());
    SWEPT.store(true, Ordering::SeqCst);
    let report = sweep_locked();
    log_sweep(&report);
    report
}

/// The sweep of the first lock of this process: once, never again.
fn sweep_once() {
    if SWEPT.swap(true, Ordering::SeqCst) {
        return;
    }
    let report = sweep_locked();
    log_sweep(&report);
}

fn log_sweep(report: &SweepReport) {
    if report.removed == 0 && !report.bounded {
        return;
    }
    log::debug!(
        "lock sweep: removed {} stale lock file(s) of {} entries looked at in {} ms, left {} held{}",
        report.removed,
        report.scanned,
        report.elapsed.as_millis(),
        report.kept,
        if report.bounded { " (stopped at the sweep budget; the rest waits for a later start)" } else { "" }
    );
}

/// The sweep itself. Every step is proven before the name of a lock file is deleted: the file is opened, locked exclusively without
/// waiting, and its identity checked against the name, so a file another process holds (or holds shared) is never touched. A plain
/// `remove_file` would be no proof at all - std opens files with `FILE_SHARE_DELETE` on Windows, so deleting the name of a held lock
/// would let the next process lock a new file of the same name while the holder's lock is still in force, and two processes would
/// write the same model. On Windows the deleted name stays unusable until the handle below is closed, so the one process that happens
/// to open that lock file in that moment fails with a sharing error instead of locking anything: rare (a stale file, at a start), and
/// it fails rather than locking the wrong file.
fn sweep_locked() -> SweepReport {
    let started = Instant::now();
    let mut report = SweepReport::default();
    let Some(dir) = lock_dir() else {
        return report;
    };
    // a folder that does not exist has nothing to sweep; the lock that follows creates it
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return report;
    };
    for entry in entries {
        if report.scanned >= SWEEP_MAX_ENTRIES || started.elapsed() >= SWEEP_BUDGET {
            report.bounded = true;
            break;
        }
        let Ok(entry) = entry else { continue };
        report.scanned += 1;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("lock") {
            continue;
        }
        if !entry.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        match take_if_unheld(&path) {
            Some(file) => {
                // this process holds the lock now, so no other process can take it while the name goes; on Windows the name goes
                // when the handle is closed, so nothing can open a lock file of that name before then either
                if std::fs::remove_file(&path).is_ok() {
                    report.removed += 1;
                } else {
                    report.kept += 1;
                }
                drop(file);
            }
            None => report.kept += 1,
        }
    }
    report.elapsed = started.elapsed();
    report
}

/// Takes the exclusive, non-blocking lock on the lock file at `path` and returns the open handle that holds it. `Some` only when this
/// process holds that lock file now and the name still names the file it locked; anything else - another process holds it, it
/// cannot be opened, or a racing removal put another file of that name there - leaves the file alone.
fn take_if_unheld(path: &Path) -> Option<File> {
    let file = OpenOptions::new().read(true).write(true).open(path).ok()?;
    // the platform lock the whole crate uses: LockFileEx (Windows), flock (elsewhere), non-blocking
    file.try_lock().ok()?;
    let id = file_identity(&file)?;
    if identity_of(path).ok() != Some(id) {
        return None;
    }
    Some(file)
}

/// How many times [`acquire`] tries when the path keeps being replaced.
const ACQUIRE_TRIES: usize = 5;

/// The refusal of a lock held by the other kind of job.
fn lock_refused(kind: LockKind, path: &Path) -> LockError {
    match kind {
        LockKind::Start => LockError::Refused(format!(
            "{} is being replaced, upgraded or restored by another Plinth job; wait for it to finish before starting the model.",
            path.display()
        )),
        LockKind::Maintenance => LockError::Refused(format!(
            "{} is in use: a start is loading or running it. Stop the model before replacing or rewriting it.",
            path.display()
        )),
    }
}

/// Takes a lock on the file `path` names **now**, and checks after locking that the path still names that file: a directory entry
/// replaced in between is noticed, the lock is let go, and the next try locks whatever the path names then (bounded, so a path that
/// keeps changing is refused instead of a lock of the wrong file being returned). After this, while the lock is held, Plinth cannot
/// replace the entry: every replacement only changes it under the exclusive lock of the identity it names.
pub fn acquire(path: &Path, kind: LockKind) -> LockResult<FileLock> {
    for _ in 0..ACQUIRE_TRIES {
        let before = identity_of(path)?;
        let file = lock_file_for(before, kind, path)?;
        let lock = FileLock { _file: file, kind, identity: before };
        // a test can replace the directory entry exactly here, between reading the identity and trusting the lock
        run_pause_hook(path);
        if File::open(path).ok().and_then(|f| file_identity(&f)) == Some(before) {
            return Ok(lock);
        }
        drop(lock);
    }
    Err(LockError::Refused(format!(
        "{} kept being replaced while Plinth tried to lock it; nothing was started, replaced or restored. Try again when nothing else is changing it.",
        path.display()
    )))
}

/// The shared lock a start holds from before its plan until the engine has stopped using the model.
pub fn start_lock(path: &Path) -> LockResult<FileLock> {
    acquire(path, LockKind::Start)
}

/// The exclusive lock a rewrite, replace or recovery holds while it changes the entry.
pub fn maintenance_lock(path: &Path) -> LockResult<FileLock> {
    acquire(path, LockKind::Maintenance)
}

/// Replaces `to` with `from` in one operation: `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING` on Windows, `rename` elsewhere.
pub fn replace_file(from: &Path, to: &Path) -> LockResult<()> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
        let wide = |p: &Path| -> Vec<u16> { p.as_os_str().to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect() };
        let (a, b) = (wide(from), wide(to));
        // SAFETY: both pointers are NUL-terminated wide strings that outlive the call.
        let ok = unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
        if ok == 0 {
            return Err(LockError::io(to, std::io::Error::last_os_error()));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to).map_err(|e| LockError::io(to, e))
    }
}

/// The second half of a replacement, with the caller's exclusive lock on the entry `to` names: takes the exclusive lock of `from`'s
/// identity, checks that `to` still names the locked file, and only then makes `from` the entry. The new file's lock is returned, held
/// by the caller until the new entry's digest, charge record or stamp is written; the old entry's lock is the caller's to drop.
pub fn replace_locked(to: &Path, from: &Path, old: &FileLock) -> LockResult<FileLock> {
    if old.kind() != LockKind::Maintenance {
        return Err(LockError::Refused(format!(
            "{} can only be replaced while holding its exclusive lock; Plinth took the shared one.",
            to.display()
        )));
    }
    // The new file is a new identity, and the replace makes it the entry: it is locked before that happens, so the new identity is
    // protected from the moment it is created as the replacement.
    let new = acquire(from, LockKind::Maintenance)?;
    // The entry must still be the old file: a replace by something else would be overwritten by ours.
    if identity_of(to).ok() != Some(old.identity()) {
        return Err(LockError::Refused(format!("{} changed while its replacement was being prepared; nothing was replaced.", to.display())));
    }
    replace_file(from, to)?;
    Ok(new)
}

/// Replaces the entry `to` with the file `from`, taking the entry's exclusive lock first: the whole protocol in one call, for a
/// replacement that holds no lock of its own yet. Refused while a start holds the model.
pub fn replace_entry(to: &Path, from: &Path) -> LockResult<FileLock> {
    let old = acquire(to, LockKind::Maintenance)?;
    replace_locked(to, from, &old)
}

/// Test-only pause point: called by [`acquire`] right after the lock file is locked and before the path is looked at again.
/// The hook names the path it is for, so a test that pauses one lock does not catch another test's acquisition of another file.
static PAUSE_AFTER_LOCK: std::sync::OnceLock<std::sync::Mutex<Option<(std::path::PathBuf, std::sync::Arc<dyn Fn() + Send + Sync>)>>> =
    std::sync::OnceLock::new();

fn run_pause_hook(path: &Path) {
    let hook = {
        let mut slot = PAUSE_AFTER_LOCK.get_or_init(|| std::sync::Mutex::new(None)).lock().unwrap_or_else(|p| p.into_inner());
        match slot.as_ref() {
            Some((paused, _)) if paused == path => slot.take().map(|(_, hook)| hook),
            _ => None,
        }
    };
    if let Some(hook) = hook {
        hook();
    }
}

/// Test hooks of the lock protocol. Only tests call [`pause_after_lock`]; a normal build has nothing registered and the hook costs
/// one empty mutex lock per acquisition.
pub mod test_hooks {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, OnceLock};

    /// The lock folder a test asked for, in place of `PLINTH_LOCK_DIR` and the user's own folder. `None` (the normal case) means
    /// the variable decides.
    static DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

    /// Runs `hook` once, in the next [`acquire`](super::acquire) of `path`, between taking the lock and checking that the
    /// path still names the locked file.
    pub fn pause_after_lock(path: &std::path::Path, hook: Arc<dyn Fn() + Send + Sync>) {
        *super::PAUSE_AFTER_LOCK.get_or_init(|| std::sync::Mutex::new(None)).lock().unwrap_or_else(|p| p.into_inner()) =
            Some((path.to_path_buf(), hook));
    }

    /// Sends this process' lock files to `dir`: a test that locks files in a temp library keeps them there instead of in the
    /// owner's real folder, and can move the folder between tests (the variable alone is read once per process). Processes a test
    /// starts itself get it as `PLINTH_LOCK_DIR`, the same way.
    pub fn use_lock_dir(dir: impl Into<PathBuf>) {
        *DIR.lock().unwrap_or_else(|p| p.into_inner()) = Some(dir.into());
    }

    /// Back to the variable and the user's folder: a test that set [`use_lock_dir`] drops back to the default.
    pub fn leave_lock_dir() {
        *DIR.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// A folder of this test binary's own, made once per process and returned every time - one throw-away lock folder for the whole
    /// test run, so tests that lock files in temp libraries (and the helper processes they start on it) never touch the owner's
    /// real folder. Nothing deletes it: it is empty lock files in the system temp folder.
    pub fn use_throwaway_lock_dir() -> PathBuf {
        static DIR: OnceLock<PathBuf> = OnceLock::new();
        DIR.get_or_init(|| {
            let dir = std::env::temp_dir().join(format!("plinth-locks-test-{}", std::process::id()));
            use_lock_dir(&dir);
            dir
        })
        .clone()
    }

    /// The folder the test hook names, if any.
    pub(super) fn lock_dir() -> Option<PathBuf> {
        DIR.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

}
