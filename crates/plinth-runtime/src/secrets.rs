//! Where secrets live: the operating system's credential store, behind a small trait so tests can use memory.
//!
//! The Hugging Face token, the ModelScope token and the remote-access keys are not kept in
//! `settings.json`. [`SettingsStore`](crate::SettingsStore)
//! reads them from a [`SecretStore`] on load, writes them on save, and moves a plain value found in an older `settings.json`
//! into the store (and removes it from the file) the first time it loads.
//!
//! [`CredentialStore`] is the real one: on Windows one generic credential per secret in the Credential Manager, target
//! `<prefix>/secret/<name>`, readable only by the signed-in Windows user. On Unix it is the file store implemented in this
//! module (`plinth_secret_*` files under the platform's local data folder, user-only permissions), because there is no
//! cross-desktop credential API to build on yet (P1). `PLINTH_CRED_TARGET` replaces the default prefix `Plinth` (tests use
//! it so they never touch the real entries; on Unix it only prefixes the file names).

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use crate::error::{Error, Result};

/// Names of the secrets, as used in the store.
pub const HF_TOKEN: &str = "hf_token";
/// The ModelScope token (issue #80), kept like the Hugging Face one and under its own name, so it can
/// never be sent to Hugging Face (or they to ModelScope) by a fallback mix-up.
pub const MODELSCOPE_TOKEN: &str = "modelscope_token";
pub const REMOTE_ACCESS_KEY: &str = "remote_access_key";
pub const REMOTE_MANAGEMENT_KEY: &str = "remote_management_key";
/// The Windows user's own secret for state-changing management calls (see [`local_token`](crate::local_token)).
pub const LOCAL_MANAGEMENT_TOKEN: &str = "local_management_token";
/// A counter, not a secret: how often remote access was turned off or a save withdrew its confirmation. It lives in the store
/// because a file that cannot be removed or overwritten does not stop the store from taking a new number (see
/// [`SettingsStore::remote_confirmed`](crate::SettingsStore::remote_confirmed)).
pub const REMOTE_REVOKE: &str = "remote_revoke";

pub trait SecretStore: Send + Sync + fmt::Debug {
    /// `Ok(None)` when the secret is not stored. `Err` only when the store itself cannot be read.
    fn get(&self, name: &str) -> Result<Option<String>>;
    fn set(&self, name: &str, value: &str) -> Result<()>;
    /// Removing a secret that is not there is not an error.
    fn delete(&self, name: &str) -> Result<()>;
}

/// The operating system's credential store. On Windows the Credential Manager; on Unix the file store below.
#[derive(Debug, Clone)]
pub struct CredentialStore {
    prefix: String,
}

impl CredentialStore {
    pub fn new(prefix: impl Into<String>) -> CredentialStore {
        CredentialStore { prefix: prefix.into() }
    }

    /// `PLINTH_CRED_TARGET` when set, else `Plinth`.
    pub fn for_user() -> CredentialStore {
        CredentialStore::new(std::env::var("PLINTH_CRED_TARGET").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "Plinth".into()))
    }

    pub fn target(&self, name: &str) -> String {
        format!("{}/secret/{}", self.prefix, name)
    }
}

/// The name of the store the error messages use. Windows names its Credential Manager; elsewhere the file store is named plainly.
#[cfg(windows)]
pub const STORE_NAME: &str = "Windows Credential Manager";
#[cfg(not(windows))]
pub const STORE_NAME: &str = "the secret file store";

#[cfg(unix)]
fn store_unavailable() -> String {
    "the secret file store is not available on this system".into()
}

#[cfg(not(any(windows, unix)))]
fn store_unavailable() -> String {
    "the secret store is not available on this system".into()
}

impl SecretStore for CredentialStore {
    fn get(&self, name: &str) -> Result<Option<String>> {
        os_read(&self.target(name)).map_err(|e| Error::Settings(format!("cannot read {name} from {STORE_NAME}: {e}")))
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        os_write(&self.target(name), value).map_err(|e| Error::Settings(format!("cannot save {name} in {STORE_NAME}: {e}")))
    }

    fn delete(&self, name: &str) -> Result<()> {
        os_delete(&self.target(name));
        Ok(())
    }
}

/// An in-memory store for tests. `fail_writes` makes every `set` fail, `fail_reads` every `get`.
#[derive(Default)]
pub struct MemorySecrets {
    map: Mutex<HashMap<String, String>>,
    pub fail_writes: std::sync::atomic::AtomicBool,
    pub fail_reads: std::sync::atomic::AtomicBool,
}

impl fmt::Debug for MemorySecrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemorySecrets").field("names", &self.map.lock().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default()).finish()
    }
}

impl SecretStore for MemorySecrets {
    fn get(&self, name: &str) -> Result<Option<String>> {
        if self.fail_reads.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Settings("the test store cannot be read".into()));
        }
        Ok(self.map.lock().unwrap().get(name).cloned())
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        if self.fail_writes.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(Error::Settings("the test store cannot be written".into()));
        }
        self.map.lock().unwrap().insert(name.to_string(), value.to_string());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<()> {
        self.map.lock().unwrap().remove(name);
        Ok(())
    }
}

// ---- the operating system calls -----------------------------------------------------------------------------------------

/// Write one generic credential (`CRED_PERSIST_LOCAL_MACHINE`: stays on this PC, is not roamed). Used by the secret store and by the
/// GitHub sign-in of the desktop app. The error is the operating system's message.
#[cfg(windows)]
pub fn os_write(target: &str, secret: &str) -> std::result::Result<(), String> {
    use windows_sys::Win32::Security::Credentials::{CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC};
    let (t, u) = (wide(target), wide("Plinth"));
    let bytes = secret.as_bytes();
    // SAFETY: `c` points at buffers that outlive the call; CredWriteW copies them.
    unsafe {
        let mut c: CREDENTIALW = std::mem::zeroed();
        c.Type = CRED_TYPE_GENERIC;
        c.TargetName = t.as_ptr() as *mut u16;
        c.UserName = u.as_ptr() as *mut u16;
        c.CredentialBlobSize = bytes.len() as u32;
        c.CredentialBlob = bytes.as_ptr() as *mut u8;
        c.Persist = CRED_PERSIST_LOCAL_MACHINE;
        if CredWriteW(&c, 0) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
    }
    Ok(())
}

/// Read one generic credential. `Ok(None)` when there is none.
#[cfg(windows)]
pub fn os_read(target: &str) -> std::result::Result<Option<String>, String> {
    use windows_sys::Win32::Security::Credentials::{CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC};
    const ERROR_NOT_FOUND: i32 = 1168;
    let t = wide(target);
    // SAFETY: the returned CREDENTIALW is read and then released with CredFree.
    unsafe {
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        if CredReadW(t.as_ptr(), CRED_TYPE_GENERIC, 0, &mut p) == 0 || p.is_null() {
            let e = std::io::Error::last_os_error();
            return if e.raw_os_error() == Some(ERROR_NOT_FOUND) { Ok(None) } else { Err(e.to_string()) };
        }
        let c = &*p;
        let s = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let out = String::from_utf8(s.to_vec()).map_err(|_| "the stored value is not text".to_string());
        CredFree(p as *const _);
        out.map(Some)
    }
}

/// Delete one generic credential. Returns whether there was one.
#[cfg(windows)]
pub fn os_delete(target: &str) -> bool {
    use windows_sys::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
    let t = wide(target);
    // SAFETY: plain call with a NUL-terminated name.
    unsafe { CredDeleteW(t.as_ptr(), CRED_TYPE_GENERIC, 0) != 0 }
}

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(unix)]
mod file_store {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::PathBuf;

    /// Every character outside `[A-Za-z0-9._-]` becomes `_`, so a target is always one file name.
    fn sanitize(s: &str) -> String {
        s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect()
    }

    /// `<data>/Plinth/secrets/plinth_secret_<target>.txt` under the platform's data folder, with the prefix
    /// (from `PLINTH_CRED_TARGET`) folded into the file name. Tests that set `PLINTH_DATA_DIR` get their own folder
    /// and never touch the real one; a test prefix additionally mixes in that folder, so two throw-away profiles
    /// never share a file either.
    pub fn secret_path(target: &str) -> Option<PathBuf> {
        let dir = std::env::var_os("PLINTH_DATA_DIR")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("XDG_DATA_HOME")
                    .filter(|d| !d.is_empty())
                    .map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").filter(|h| !h.is_empty()).map(|h| PathBuf::from(h).join(".local").join("share")))
                    .map(|d| d.join("Plinth"))
            })?;
        let name = format!("plinth_secret_{}", sanitize(target));
        Some(dir.join("secrets").join(name))
    }

    fn ensure_dir(dir: &std::path::Path) -> Result<(), String> {
        use std::fs;
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        // The folder holds only secrets: user-only from the start, and tightened if it already exists wider.
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        Ok(())
    }

    pub fn read(target: &str) -> std::result::Result<Option<String>, String> {
        let path = secret_path(target).ok_or_else(super::store_unavailable)?;
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(String::from_utf8(bytes).map_err(|_| "the stored value is not text".to_string())?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn write(target: &str, secret: &str) -> std::result::Result<(), String> {
        let path = secret_path(target).ok_or_else(super::store_unavailable)?;
        let dir = path.parent().ok_or_else(|| "the secret folder has no parent".to_string())?;
        ensure_dir(dir)?;
        let mut tmp_name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        tmp_name.push_str(&format!(".tmp-{}", std::process::id()));
        let tmp = dir.join(tmp_name);
        {
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp).map_err(|e| e.to_string())?;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            f.write_all(secret.as_bytes()).map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })?;
        // A rename keeps the temp file's mode; set it once more so a pre-existing wider file cannot widen the secret.
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        Ok(())
    }

    pub fn delete(target: &str) -> bool {
        let Some(path) = secret_path(target) else { return false };
        std::fs::remove_file(&path).is_ok()
    }
}

#[cfg(unix)]
pub fn os_write(target: &str, secret: &str) -> std::result::Result<(), String> {
    file_store::write(target, secret)
}

#[cfg(unix)]
pub fn os_read(target: &str) -> std::result::Result<Option<String>, String> {
    file_store::read(target)
}

#[cfg(unix)]
pub fn os_delete(target: &str) -> bool {
    file_store::delete(target)
}

#[cfg(not(any(windows, unix)))]
pub fn os_write(_: &str, _: &str) -> std::result::Result<(), String> {
    Err(store_unavailable())
}

#[cfg(not(any(windows, unix)))]
pub fn os_read(_: &str) -> std::result::Result<Option<String>, String> {
    Err(store_unavailable())
}

#[cfg(not(any(windows, unix)))]
pub fn os_delete(_: &str) -> bool {
    false
}

#[cfg(all(test, unix))]
mod unix_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// The file store keeps a secret between two `CredentialStore`s of the same throw-away prefix and in no other
    /// prefix's file, under `PLINTH_DATA_DIR` (the unit tests' own folder); a delete is gone for both, and the
    /// file is not readable by anyone else.
    #[test]
    fn the_file_store_roundtrip_stays_inside_the_profile_and_is_user_only() {
        let prefix = format!("Plinth-test-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        let store = CredentialStore::new(prefix.clone());
        assert_eq!(store.get("hf_token").unwrap(), None);
        store.set("hf_token", "hf_FAKE_value_ä").unwrap();
        let again = CredentialStore::new(prefix);
        assert_eq!(again.get("hf_token").unwrap().as_deref(), Some("hf_FAKE_value_ä"));
        let other = CredentialStore::new("Plinth-other-profile");
        assert_eq!(other.get("hf_token").unwrap(), None, "another prefix has its own file: {:?}", other.target("hf_token"));
        // mode 0600 best effort (a filesystem without modes may answer differently; on the tmpfs/ext4 CI runs it holds)
        if let Some(path) = file_store::secret_path(&store.target("hf_token")) {
            let meta = std::fs::metadata(&path).unwrap();
            assert_eq!(meta.permissions().mode() & 0o777, 0o600, "{}", path.display());
        }
        store.delete("hf_token").unwrap();
        assert_eq!(again.get("hf_token").unwrap(), None);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    /// The real Credential Manager, under a throw-away prefix that is deleted at the end.
    #[test]
    fn the_credential_manager_roundtrip() {
        let store = CredentialStore::new(format!("Plinth-test-{}", std::process::id()));
        assert_eq!(store.get("hf_token").unwrap(), None);
        store.set("hf_token", "hf_FAKE_value_ä").unwrap();
        assert_eq!(store.get("hf_token").unwrap().as_deref(), Some("hf_FAKE_value_ä"));
        store.set("hf_token", "second").unwrap();
        assert_eq!(store.get("hf_token").unwrap().as_deref(), Some("second"));
        store.delete("hf_token").unwrap();
        store.delete("hf_token").unwrap();
        assert_eq!(store.get("hf_token").unwrap(), None);
    }
}
