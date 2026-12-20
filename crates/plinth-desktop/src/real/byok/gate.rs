//! A per-user, per-target Windows share reservation. The file contains no credential data.
//! Closing the handle, including on process termination, releases the reservation. Never
//! unlink the file on release: another process may already be using the same name.
use super::{Result, STORE};
use std::fs::{self, File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(super) struct Gate(PathBuf);

impl Gate {
    pub(super) fn new(dir: &Path, target: &str) -> Result<Self> {
        fs::create_dir_all(dir).map_err(|_| STORE)?;
        // Generic Windows credential targets are case-insensitive. Bind to the stable
        // credential name, never to the mutable endpoint, model, or rotating reference.
        let name = plinth_core::hash::sha256_bytes(target.to_uppercase().as_bytes());
        Ok(Self(dir.join(name)))
    }

    pub(super) fn try_enter(&self) -> Result<Option<File>> {
        const ERROR_SHARING_VIOLATION: i32 = 32;
        match OpenOptions::new().read(true).write(true).create(true).truncate(false).share_mode(0).open(&self.0) {
            Ok(file) => Ok(Some(file)),
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION) => Ok(None),
            Err(_) => Err(STORE),
        }
    }

    pub(super) fn run<T>(&self, op: impl FnOnce() -> Result<T>) -> Result<T> {
        // A stuck holder must not leave a pending change that silently runs much later.
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Some(_guard) = self.try_enter()? {
                return op();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(STORE)
    }
}
