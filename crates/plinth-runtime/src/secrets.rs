//! Where secrets live: Windows Credential Manager, behind a small trait so tests can use memory.
//!
//! The Hugging Face token and the remote-access keys are not kept in `settings.json`. [`SettingsStore`](crate::SettingsStore)
//! reads them from a [`SecretStore`] on load, writes them on save, and moves a plain value found in an older `settings.json`
//! into the store (and removes it from the file) the first time it loads.
//!
//! [`CredentialStore`] is the real one: one generic credential per secret, target `<prefix>/secret/<name>`, readable only by
//! the signed-in Windows user. `PLINTH_CRED_TARGET` replaces the default prefix `Plinth` (tests use it so they never touch
//! the real entries).

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use crate::error::{Error, Result};

/// Names of the secrets, as used in the store.
pub const HF_TOKEN: &str = "hf_token";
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

/// Windows Credential Manager. On other systems every call fails with a plain message.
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

impl SecretStore for CredentialStore {
    fn get(&self, name: &str) -> Result<Option<String>> {
        os_read(&self.target(name)).map_err(|e| Error::Settings(format!("cannot read {name} from Windows Credential Manager: {e}")))
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        os_write(&self.target(name), value).map_err(|e| Error::Settings(format!("cannot save {name} in Windows Credential Manager: {e}")))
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

#[cfg(not(windows))]
pub fn os_write(_: &str, _: &str) -> std::result::Result<(), String> {
    Err("Windows Credential Manager is not available on this system".into())
}

#[cfg(not(windows))]
pub fn os_read(_: &str) -> std::result::Result<Option<String>, String> {
    Err("Windows Credential Manager is not available on this system".into())
}

#[cfg(not(windows))]
pub fn os_delete(_: &str) -> bool {
    false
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
