//! The Windows user's own secret for the management API.
//!
//! Other programs on this PC can open `127.0.0.1:<port>`, and so can a browser page or another Windows user's process.
//! The loopback address alone therefore does not prove that a request to **change** something (stop, shut down, load,
//! unload, settings, profiles, auto-load, engine actions) comes from this user's own Plinth app or CLI. Those routes need
//! this token, sent in the [`HEADER`] header. It is 32 random bytes (base64url, 43 characters), created on first start and
//! kept in Windows Credential Manager (target `<prefix>/secret/local_management_token`), which only the signed-in Windows
//! user can read. No file holds it.
//!
//! The token is never printed: not by the CLI (also not with `--json`), not in logs, not in diagnostics. [`LocalToken`] hides
//! its value from `Debug`, and the desktop app adds it to the diagnostics redaction list.
//!
//! The remote access key and the remote management key keep their own meaning: they are for other devices (and for this PC
//! while remote mode is on). This token is not a replacement for them.

use std::fmt;

use crate::error::{Error, Result};
use crate::secrets::{CredentialStore, SecretStore, LOCAL_MANAGEMENT_TOKEN};

/// The request header that carries the token. Not `Authorization`, so it cannot be mistaken for an access key.
pub const HEADER: &str = "x-plinth-local-token";

/// Shortest value accepted from the store. The generated token is 43 characters.
const MIN_LEN: usize = 32;

/// A token value. `Debug` never shows it.
#[derive(Clone, PartialEq, Eq)]
pub struct LocalToken(String);

impl LocalToken {
    /// 32 fresh random bytes.
    pub fn generate() -> Result<LocalToken> {
        crate::settings::generate_access_key().map(LocalToken)
    }

    /// `None` when `s` is not a plausible token (too short, or has spaces or control characters).
    pub fn parse(s: &str) -> Option<LocalToken> {
        let s = s.trim();
        (s.len() >= MIN_LEN && s.chars().all(|c| c.is_ascii_graphic())).then(|| LocalToken(s.to_string()))
    }

    /// The value, for the header. Do not log or print it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for LocalToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LocalToken(<hidden>)")
    }
}

/// The stored token, `Ok(None)` when none was created yet (or the stored value is not a token).
pub fn read(store: &dyn SecretStore) -> Result<Option<LocalToken>> {
    Ok(store.get(LOCAL_MANAGEMENT_TOKEN)?.as_deref().and_then(LocalToken::parse))
}

/// The stored token; created and stored when there is none. Two programs starting for the very first time at the same moment
/// may both write; each re-reads afterwards and uses what is stored, so at most one of them holds a stale value for a few
/// milliseconds and a later start fixes it.
pub fn load_or_create(store: &dyn SecretStore) -> Result<LocalToken> {
    if let Some(t) = read(store)? {
        return Ok(t);
    }
    let fresh = LocalToken::generate()?;
    store.set(LOCAL_MANAGEMENT_TOKEN, fresh.expose())?;
    match read(store)? {
        Some(stored) => Ok(stored),
        None => Err(Error::Settings("the local management token was written but cannot be read back from the credential store".into())),
    }
}

/// The signed-in user's own store: Windows Credential Manager (prefix `Plinth`, or `PLINTH_CRED_TARGET`). A throw-away profile
/// (`PLINTH_DATA_DIR` set and `PLINTH_CRED_TARGET` not, as the tests and proofs do) uses the prefix `Plinth-fixture`, so it never
/// touches the real entry; the app and the command line of that profile still find the same token.
pub fn user_store() -> CredentialStore {
    if std::env::var_os("PLINTH_CRED_TARGET").is_none_or(|v| v.is_empty()) && std::env::var_os("PLINTH_DATA_DIR").is_some() {
        return CredentialStore::new("Plinth-fixture");
    }
    CredentialStore::for_user()
}

/// [`read`] from the user's Credential Manager. For programs that only call the gateway (they never create the token).
pub fn read_for_user() -> Result<Option<LocalToken>> {
    read(&user_store())
}

/// [`load_or_create`] in the user's Credential Manager. For programs that host a gateway.
pub fn load_or_create_for_user() -> Result<LocalToken> {
    load_or_create(&user_store())
}

/// Whether `presented` is `expected`, compared without an early exit (the digests of both are compared).
pub fn matches(expected: &str, presented: &str) -> bool {
    use sha2::{Digest, Sha256};
    let (x, y) = (Sha256::digest(expected.as_bytes()), Sha256::digest(presented.as_bytes()));
    x.iter().zip(y.iter()).fold(0u8, |acc, (p, q)| acc | (p ^ q)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecrets;

    #[test]
    fn created_once_then_reused() {
        let s = MemorySecrets::default();
        assert_eq!(read(&s).unwrap(), None);
        let a = load_or_create(&s).unwrap();
        assert_eq!(a.expose().len(), 43, "32 bytes, base64url without padding");
        let b = load_or_create(&s).unwrap();
        assert_eq!(a, b);
        assert_eq!(read(&s).unwrap(), Some(a));
    }

    #[test]
    fn a_stored_value_that_is_not_a_token_is_replaced() {
        let s = MemorySecrets::default();
        s.set(LOCAL_MANAGEMENT_TOKEN, "short").unwrap();
        assert_eq!(read(&s).unwrap(), None);
        let t = load_or_create(&s).unwrap();
        assert_ne!(t.expose(), "short");
    }

    #[test]
    fn two_tokens_differ_and_debug_hides_the_value() {
        let (a, b) = (LocalToken::generate().unwrap(), LocalToken::generate().unwrap());
        assert_ne!(a, b);
        let shown = format!("{a:?} {a:#?}");
        assert!(!shown.contains(a.expose()), "{shown}");
    }

    #[test]
    fn a_store_that_cannot_be_written_is_an_error_not_a_weak_token() {
        let s = MemorySecrets::default();
        s.fail_writes.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(load_or_create(&s).is_err());
        assert_eq!(read(&s).unwrap(), None);
    }

    #[test]
    fn comparison() {
        let t = LocalToken::generate().unwrap();
        assert!(matches(t.expose(), t.expose()));
        assert!(!matches(t.expose(), ""));
        assert!(!matches(t.expose(), &format!("{}x", t.expose())));
    }

    /// The real Credential Manager under a throw-away prefix: the token is stored there (a generic credential of the signed-in
    /// user), not in any file.
    #[cfg(windows)]
    #[test]
    fn the_real_credential_manager_keeps_it() {
        let store = CredentialStore::new(format!("Plinth-test-lt-{}", std::process::id()));
        let t = load_or_create(&store).unwrap();
        assert_eq!(read(&store).unwrap(), Some(t.clone()));
        assert_eq!(crate::secrets::os_read(&store.target(LOCAL_MANAGEMENT_TOKEN)).unwrap().as_deref(), Some(t.expose()));
        store.delete(LOCAL_MANAGEMENT_TOKEN).unwrap();
        assert_eq!(read(&store).unwrap(), None);
    }
}
