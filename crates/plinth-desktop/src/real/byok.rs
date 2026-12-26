//! One optional OpenAI-compatible profile for desktop Chat and Agent.
//! The whole binding lives in one credential. Neither settings file can redirect a saved key.
//! Chat can request a native confirmation but cannot choose a URL or read a key.
use super::diag;
use plinth_runtime::secrets::SecretStore;
use serde::{Deserialize, Serialize};

#[cfg(windows)]
mod gate;

#[cfg(all(windows, not(test)))]
pub(super) use turn::{listing_lifecycle, turn_lifecycle};

/// Nothing is sent when the host-owned main WebView turn instance is not available.
pub(crate) const CALLER_UNVERIFIED: &str = "byok_caller_unverified";

#[cfg(all(windows, not(test)))]
pub(super) type TurnHostState = std::sync::Arc<turn::TurnHost<turn::NativePresenter>>;

const SLOT: &str = "byok_openai_v1";
const STORE: &str = "byok_store";
const INVALID: &str = "byok_invalid";
const STALE: &str = "byok_stale";

type Result<T> = std::result::Result<T, &'static str>;

/// Only this projection may cross back to the webview.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    base_url: String,
    model: String,
    key_ref: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Save {
    base_url: String,
    model: String,
    api_key: String,
    previous_ref: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeyRef {
    key_ref: String,
}

// No Debug on the input or the stored credential. Never return serde / platform error text.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    profile: Profile,
    api_key: String,
}

impl Binding {
    fn validate(&self) -> Result<()> {
        let p = &self.profile;
        let key = self.api_key.as_str();
        let base = &p.base_url;
        let url = reqwest::Url::parse(base).map_err(|_| INVALID)?;
        if !matches!(url.scheme(), "https" | "http")
            || url.host().is_none()
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || base.contains(['\\', '@'])
            || has_space_or_control(base)
            || !base.split_once("://").is_some_and(|(_, rest)| !rest.starts_with('/'))
            || p.model.trim().is_empty()
            || p.model.contains(char::is_control)
            || key.is_empty()
            || !key.bytes().all(|b| b.is_ascii_graphic())
            || base.contains(key)
            || p.model.contains(key)
            || p.key_ref == key
            || p.key_ref.len() != 43
            || !p.key_ref.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err(INVALID);
        }
        Ok(())
    }
}

fn read_binding(store: &dyn SecretStore) -> Result<Option<Binding>> {
    let Some(raw) = store.get(SLOT).map_err(|_| STORE)? else {
        return Ok(None);
    };
    let binding: Binding = serde_json::from_str(&raw).map_err(|_| STORE)?;
    diag::track_secret(&binding.api_key);
    binding.validate().map_err(|_| STORE)?;
    Ok(Some(binding))
}

fn read(store: &dyn SecretStore) -> Result<Option<Profile>> {
    Ok(read_binding(store)?.map(|binding| binding.profile))
}

fn has_space_or_control(base: &str) -> bool {
    base.chars().any(|c| c.is_whitespace() || c.is_control())
}

// Match describeService before URL parsing can collapse literal or encoded dot segments.
// Keep this out of read(): older profiles must remain editable and removable.
fn check_raw_url(base: &str) -> Result<()> {
    // ECMAScript whitespace includes BOM. Rust White_Space plus C0/C1 and DEL
    // covers the rest. Keep legacy BOM records readable for repair or removal.
    if base.contains('\u{feff}') || has_space_or_control(base) {
        return Err("byok_url_chars");
    }
    // Require the entire scheme before the first delimiter. A forgiving parser
    // can supply missing slashes, and a proxy path can contain another ://.
    if !base.split_once("://").is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
            && !rest.is_empty() && !rest.starts_with(['/', '?', '#', ':'])
    }) {
        return Err("byok_url_prefix");
    }
    for segment in base.split('/') {
        if matches!(segment.to_ascii_lowercase().as_str(), "." | ".." | "%2e" | ".%2e" | "%2e." | "%2e%2e") {
            return Err("byok_dot_segment");
        }
    }
    Ok(())
}

fn save(store: &dyn SecretStore, req: Save, key_ref: String) -> Result<Profile> {
    check_raw_url(&req.base_url)?;
    let profile = Profile {
        base_url: req.base_url,
        model: req.model.trim().to_owned(),
        key_ref,
    };
    let binding = Binding { profile, api_key: req.api_key };
    binding.validate()?;
    if read(store)?.map(|p| p.key_ref) != req.previous_ref {
        return Err(STALE);
    }
    let raw = serde_json::to_string(&binding).map_err(|_| STORE)?;
    // CredWriteW receives this entire JSON as UTF-8 bytes, including escaping and the reference.
    #[cfg(windows)]
    if raw.len() > windows_sys::Win32::Security::Credentials::CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
        return Err("byok_too_large");
    }
    // Retain only candidates that reach the vault, including writes with uncertain outcomes.
    diag::track_secret(&binding.api_key);
    store.set(SLOT, &raw).map_err(|_| STORE)?;
    if store.get(SLOT).map_err(|_| STORE)?.as_deref() != Some(raw.as_str()) {
        return Err(STORE);
    }
    Ok(binding.profile)
}

fn checked_profile(store: &dyn SecretStore, key_ref: &str) -> Result<Profile> {
    read(store)?.filter(|p| p.key_ref == key_ref).ok_or(STALE)
}

fn preview_profile(store: &dyn SecretStore, key_ref: &str) -> Result<Profile> {
    let profile = checked_profile(store, key_ref)?;
    check_raw_url(&profile.base_url)?;
    Ok(profile)
}

fn remove(store: &dyn SecretStore, req: KeyRef) -> Result<()> {
    checked_profile(store, &req.key_ref)?;
    store.delete(SLOT).map_err(|_| STORE)?;
    // CredentialStore::delete is best effort, including when Windows refused the deletion.
    if store.get(SLOT).map_err(|_| STORE)?.is_some() {
        return Err(STORE);
    }
    Ok(())
}

// Do not even compile the file-backed fallback into the BYOK path.
#[cfg(not(windows))]
fn with_store<T>(_op: impl FnOnce(&dyn SecretStore) -> Result<T>) -> Result<T> {
    Err("byok_unavailable")
}

#[cfg(windows)]
fn with_store<T>(op: impl FnOnce(&dyn SecretStore) -> Result<T>) -> Result<T> {
    use plinth_runtime::secrets::CredentialStore;

    // A disposable data directory must never silently pick up the signed-in user's prefix.
    if std::env::var_os("PLINTH_DATA_DIR").is_some()
        && std::env::var("PLINTH_CRED_TARGET").map_or(true, |s| s.trim().is_empty())
    {
        return Err("byok_unavailable");
    }
    let store = CredentialStore::for_user();
    let dir = plinth_runtime::filelock::credential_lock_directory().ok_or(STORE)?;
    let gate = gate::Gate::new(&dir, &store.target(SLOT))?;
    // Check the caller's reference only after acquiring the gate. Hold it through readback.
    gate.run(|| op(&store))
}

pub fn current() -> Result<Option<Profile>> {
    with_store(read)
}

pub fn replace(req: Save) -> Result<Profile> {
    with_store(|store| {
        let key_ref = plinth_runtime::settings::generate_access_key().map_err(|_| STORE)?;
        save(store, req, key_ref)
    })
}

// A snapshot for offline selection only. Never authorize a later send with this result.
pub fn check_target(req: KeyRef) -> Result<Profile> {
    with_store(|store| preview_profile(store, &req.key_ref))
}

pub fn delete(req: KeyRef) -> Result<()> {
    with_store(|store| remove(store, req))
}

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Draft {
    key_ref: String,
    text: String,
    // Required by the guarded prepare path; absent old calls deserialize as None
    // and are rejected with byok_stale before any state change (no fallback).
    #[serde(default)]
    expected_version: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    pub id: String,
}

#[cfg(windows)]
pub mod turn;
