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
//! Lock files are tiny and reused; nothing cleans them up.
//!
//! **Every Plinth entry point that changes a model entry uses it.** The downloader replaces a same-name model file under the
//! protocol (it materializes the new file beside the entry, locks its identity, and only then renames it over the entry), the MTP
//! safe route and recovery use `replace_locked` with the exclusive lock they already hold, and a start takes `start_lock`s. An
//! import that finds an existing entry fails instead of replacing it, conversions write under `derived/`, and engine installs
//! under `engines/`; none of them changes a model entry.

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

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
    fn lock_name(self) -> String {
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
/// library decides it, so the same file reached through two libraries still has one lock.
fn lock_dir() -> Option<PathBuf> {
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

/// The lock file of one identity (not of a path or a library): `<volume>-<file index>.lock` in [`lock_dir`].
fn lock_file_for(id: FileIdentity) -> LockResult<File> {
    let Some(dir) = lock_dir() else {
        return Err(LockError::Refused("Plinth cannot find this user's local app-data folder for its lock files.".into()));
    };
    std::fs::create_dir_all(&dir).map_err(|e| LockError::io(&dir, e))?;
    let file = dir.join(id.lock_name());
    OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&file).map_err(|e| LockError::io(&file, e))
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
        let file = lock_file_for(before)?;
        match if kind == LockKind::Start { file.try_lock_shared() } else { file.try_lock() } {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Err(lock_refused(kind, path)),
            Err(std::fs::TryLockError::Error(e)) => return Err(LockError::io(path, e)),
        }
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
    use std::sync::Arc;

    /// Runs `hook` once, in the next [`acquire`](super::acquire) of `path`, between taking the lock and checking that the
    /// path still names the locked file.
    pub fn pause_after_lock(path: &std::path::Path, hook: Arc<dyn Fn() + Send + Sync>) {
        *super::PAUSE_AFTER_LOCK.get_or_init(|| std::sync::Mutex::new(None)).lock().unwrap_or_else(|p| p.into_inner()) =
            Some((path.to_path_buf(), hook));
    }
}
