//! Cross-process serialization of a model folder's settings writes with

//! destructive folder removal/replacement.
//!
//! The settings sidecar inside the model folder remains the compatibility

//! lock used by ordinary writers. Settings writers use `acquire` (creating the
//! sidecar when it is absent); removal and import planning/refresh use
//! `acquire_existing`, which waits for an existing sidecar holder without
//! adding a file to a folder that may be refused or left unchanged. A stable
//! path-keyed lock in a subfolder of the shared lock directory is acquired
//! first and held for the whole operation, so a waiter cannot hold a stale
//! sidecar handle after the folder is deleted or recreated, and the sidecar
//! itself can safely be removed with the folder. The subfolder is outside the
//! top-level stale-lock sweep, which must never unlink a lock name another
//! process is waiting on.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::error::Error;

const SETTINGS_FILE: &str = "plinth.model.json";
const SIDECAR_LOCK: &str = "plinth.model.json.lock";
const LOCK_SUBDIR: &str = "settings-locks";
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);
const LOCK_RETRY: Duration = Duration::from_millis(10);

thread_local! {
    static HELD_KEYS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Why a settings-folder lock could not be taken.
#[derive(Debug)]
pub enum SettingsLockError {
    /// The same thread already holds this folder through a settings operation.
    Nested(String),
    /// Another Plinth process or thread held the lock past the timeout.
    Busy(String),
    /// The lock file or lock directory could not be opened or locked.
    Io(String),
}

impl SettingsLockError {
    pub fn message(&self) -> &str {
        match self {
            Self::Nested(message) | Self::Busy(message) | Self::Io(message) => message,
        }
    }

    pub fn is_io(&self) -> bool {
        matches!(self, Self::Io(_))
    }

    pub fn into_error(self) -> Error {
        let message = self.message().to_owned();
        Error::SettingsNotSaved(message)
    }
}

fn canonical_with_missing(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    let mut suffix = Vec::new();
    let mut current = path.to_path_buf();
    loop {
        if let Some(name) = current.file_name() {
            suffix.push(name.to_os_string());
        }
        if !current.pop() {
            break;
        }
        if let Ok(mut base) = std::fs::canonicalize(&current) {
            for name in suffix.iter().rev() {
                base.push(name);
            }
            return base;
        }
        if current.as_os_str().is_empty() {
            break;
        }
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn normalized_lock_path(dir: &Path) -> String {
    let text = canonical_with_missing(dir).to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        text.replace('/', "\\").to_lowercase()
    }
    #[cfg(not(windows))]
    {
        text
    }
}

/// A stable key for one model folder path, used both for lock ordering and for
/// the central lock file name. Unlike the directory's inode identity, it stays
/// the same when the folder is deleted and recreated.
pub fn folder_lock_key(dir: &Path) -> String {
    plinth_core::hash::sha256_bytes(normalized_lock_path(dir).as_bytes())
}

fn open_lock_file(path: &Path, display: &Path) -> Result<File, SettingsLockError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            SettingsLockError::Io(format!("cannot lock {}: {e}", display.display()))
        })?;
    }
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(|e| SettingsLockError::Io(format!("cannot lock {}: {e}", display.display())))
}

fn lock_until(file: &File, display: &Path) -> Result<(), SettingsLockError> {
    let deadline = Instant::now() + LOCK_TIMEOUT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) => {
                if Instant::now() >= deadline {
                    return Err(SettingsLockError::Busy(format!(
                        "{} is being saved by another Plinth process (waited {} seconds); nothing was changed. Try again when it finishes.",
                        display.display(),
                        LOCK_TIMEOUT.as_secs()
                    )));
                }
                std::thread::sleep(LOCK_RETRY);
            }
            Err(std::fs::TryLockError::Error(e)) => {
                return Err(SettingsLockError::Io(format!(
                    "cannot lock {}: {e}",
                    display.display()
                )))
            }
        }
    }
}

fn central_lock_path(key: &str, display: &Path) -> Result<PathBuf, SettingsLockError> {
    let base = crate::filelock::lock_directory().ok_or_else(|| {
        SettingsLockError::Io(format!(
            "cannot lock {}: the Plinth lock folder is unavailable",
            display.display()
        ))
    })?;
    Ok(base.join(LOCK_SUBDIR).join(format!("{key}.lock")))
}

/// A held cross-process settings lock for one model folder. The central lock
/// stays outside the model folder so it survives deletion/recreation; the
/// legacy sidecar is also held while the folder exists.
pub struct FolderSettingsLock {
    _central: File,
    _sidecar: Option<File>,
    key: String,
}

fn acquire_with_key(dir: &Path, key: String, create_sidecar: bool) -> Result<FolderSettingsLock, SettingsLockError> {
    let display = dir.join(SETTINGS_FILE);
    let nested = HELD_KEYS.with(|held| held.borrow().iter().any(|held| held == &key));
    if nested {
        return Err(SettingsLockError::Nested(format!(
            "{} is already being changed by this Plinth process; finish that change and try again.",
            display.display()
        )));
    }
    let central_path = central_lock_path(&key, &display)?;
    let central = open_lock_file(&central_path, &display)?;
    lock_until(&central, &display)?;
    let sidecar = if dir.is_dir() {
        let path = dir.join(SIDECAR_LOCK);
        let file = if create_sidecar {
            open_lock_file(&path, &display)?
        } else {
            match OpenOptions::new().read(true).write(true).open(&path) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    HELD_KEYS.with(|held| held.borrow_mut().push(key.clone()));
                    return Ok(FolderSettingsLock {
                        _central: central,
                        _sidecar: None,
                        key,
                    });
                }
                Err(e) => {
                    return Err(SettingsLockError::Io(format!(
                        "cannot lock {}: {e}",
                        display.display()
                    )))
                }
            }
        };
        lock_until(&file, &display)?;
        Some(file)
    } else {
        None
    };
    HELD_KEYS.with(|held| held.borrow_mut().push(key.clone()));
    Ok(FolderSettingsLock {
        _central: central,
        _sidecar: sidecar,
        key,
    })
}

fn acquire_many_impl(dirs: &[PathBuf], create_sidecar: bool) -> Result<Vec<FolderSettingsLock>, SettingsLockError> {
    let mut unique: BTreeMap<String, PathBuf> = BTreeMap::new();
    for dir in dirs {
        let key = folder_lock_key(dir);
        let entry = unique.entry(key).or_insert_with(|| dir.clone());
        if !entry.is_dir() && dir.is_dir() {
            *entry = dir.clone();
        }
    }
    for (key, dir) in &unique {
        let held = HELD_KEYS.with(|held| held.borrow().iter().any(|held| held == key));
        if held {
            return Err(SettingsLockError::Nested(format!(
                "{} is already being changed by this Plinth process; finish that change and try again.",
                dir.join(SETTINGS_FILE).display()
            )));
        }
    }
    let mut guards = Vec::with_capacity(unique.len());
    for (key, dir) in unique {
        guards.push(acquire_with_key(&dir, key, create_sidecar)?);
    }
    Ok(guards)
}

impl FolderSettingsLock {
    /// Acquire the central lock and create/reuse and hold the legacy sidecar.
    /// Used by writers that change the folder's settings file.
    pub fn acquire(dir: &Path) -> Result<Self, SettingsLockError> {
        acquire_with_key(dir, folder_lock_key(dir), true)
    }

    /// Acquire the central lock and hold the legacy sidecar only if it already
    /// exists, without creating a file in the folder. Used by removal and
    /// import planning/replacement so a refused or read-only attempt does not
    /// add a lock file to the model folder, while any existing sidecar holder
    /// is still waited for.
    pub fn acquire_existing(dir: &Path) -> Result<Self, SettingsLockError> {
        acquire_with_key(dir, folder_lock_key(dir), false)
    }

    /// Acquire locks for several target folders in one consistent order, keyed
    /// by their stable path identity, deduplicating aliases and missing paths.
    pub fn acquire_many(dirs: &[PathBuf]) -> Result<Vec<Self>, SettingsLockError> {
        acquire_many_impl(dirs, true)
    }

    /// [`Self::acquire_many`] without creating a new sidecar in any folder.
    pub fn acquire_many_existing(dirs: &[PathBuf]) -> Result<Vec<Self>, SettingsLockError> {
        acquire_many_impl(dirs, false)
    }
}

impl Drop for FolderSettingsLock {
    fn drop(&mut self) {
        HELD_KEYS.with(|held| {
            let mut held = held.borrow_mut();
            if let Some(index) = held.iter().rposition(|key| key == &self.key) {
                held.remove(index);
            }
        });
    }
}
