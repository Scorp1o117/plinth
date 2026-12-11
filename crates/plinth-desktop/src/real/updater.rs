//! App self-update (tauri-plugin-updater).
//!
//! * The manifest is fetched and verified by `updchannel` (an ordered source list, a detached minisign signature over the
//!   exact `latest.json` bytes, and the downgrade/stale/replay gate) before this module hands the JSON to the plugin. The
//!   plugin still verifies the installer's own signature and the version it names; a package that fails either is never
//!   installed. A build without a configured source says so.
//! * The public key is in `tauri.conf.json` (`plugins.updater.pubkey`). Every download is verified against it; the
//!   signature also names the version it was made for (`requireSignedVersion`), so a swapped manifest cannot pair a new
//!   version number with an old package.
//! * Mode `auto` (download automatically, install at the next start): a newer version is downloaded, verified and kept in `<data>/updates`; the next
//!   start verifies it again and installs it. Mode `remind` (remind only): the user is told, and decides.
//! * Nothing is installed that failed verification. A pending package is tried once; a failed try drops it.

use super::{
    errors::coded_string,
    notify,
    state::{now_ms, App},
};
use plinth_core::msg::{Code, Coded};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::{Update, UpdaterExt};

pub const PLACEHOLDER_KEY_MARK: &str = "RELEASE-KEY-NOT-GENERATED-YET";

static CURRENT: Mutex<Option<Update>> = Mutex::new(None);
/// The verified manifest behind `CURRENT`, kept so the pending record can be re-verified at the next start.
static CURRENT_MANIFEST: Mutex<Option<super::updchannel::Verified>> = Mutex::new(None);
static STATUS: Mutex<Option<Value>> = Mutex::new(None);
static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn mode(app: &App) -> String {
    match app.ui.lock().unwrap().get("update_mode").and_then(|v| v.as_str()) {
        Some("remind") => "remind".into(),
        _ => "auto".into(),
    }
}

/// The address to ask, if there is one: the setting wins, then the build configuration.
pub fn endpoint(app: &App) -> Option<String> {
    let setting = app.ui.lock().unwrap().get("update_endpoint").and_then(|v| v.as_str()).map(str::to_string);
    used_endpoint(setting.as_deref(), crate::release::update_endpoint())
}

/// An empty setting does not hide the address the build was configured with; only a build without either has no source.
fn used_endpoint(setting: Option<&str>, build: Option<String>) -> Option<String> {
    setting.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).or(build)
}

fn updates_dir(app: &App) -> PathBuf {
    app.ui_path.parent().map(|p| p.to_path_buf()).unwrap_or_default().join("updates")
}

/// The release key is generated once by the maintainer; until then the config holds a marker and updates cannot verify.
fn pubkey_configured(h: &AppHandle) -> bool {
    h.config().plugins.0.get("updater").and_then(|v| v.get("pubkey")).and_then(|v| v.as_str()).is_some_and(|k| !k.trim().is_empty() && !k.contains(PLACEHOLDER_KEY_MARK))
}

/// What went wrong, as a code: a failed signature, no server, an insecure address, or something else.
fn plain_err(e: &tauri_plugin_updater::Error) -> Coded {
    use tauri_plugin_updater::Error as E;
    match e {
        E::Minisign(_) | E::Base64(_) | E::SignatureUtf8(_) => Coded::new(Code::AppUpdateSignature).with("detail", e.to_string()),
        E::ReleaseNotFound | E::Reqwest(_) | E::Network(_) => Coded::new(Code::AppUpdateUnreachable).with("detail", e.to_string()),
        E::InsecureTransportProtocol => Coded::new(Code::AppUpdateInsecure),
        other => {
            let t = other.to_string();
            if t.to_ascii_lowercase().contains("signed") || t.to_ascii_lowercase().contains("signature") {
                Coded::new(Code::AppUpdateSignature).with("detail", t)
            } else {
                Coded::new(Code::AppUpdateOther).with("detail", t)
            }
        }
    }
}

/// An https endpoint for the plugin builder. `restore_update` never fetches it; the value only has to pass the plugin's
/// own endpoint validation, which refuses plain http in a release build (a loopback test source must not fail here).
fn plugin_endpoint() -> String {
    crate::release::default_update_sources().into_iter().find(|s| s.manifest_url.starts_with("https://")).map(|s| s.manifest_url).unwrap_or_else(|| {
        plinth_core::appupdate::trust::PAGES_MANIFEST_URL.to_string()
    })
}

fn build(app: &App, h: &AppHandle, manifest_url: &str) -> Result<tauri_plugin_updater::Updater, Coded> {
    let ep = manifest_url.to_string();
    if !pubkey_configured(h) {
        return Err(Coded::new(Code::AppUpdateNoKey));
    }
    let url: reqwest::Url = ep.parse().map_err(|_| Coded::new(Code::AppUpdateBadUrl).with("url", ep.clone()))?;
    // Whatever the source (setting, edited file, build configuration), the same rule applies when the address is used.
    if !super::urlcheck::https_or_loopback_http(&ep) {
        return Err(Coded::new(Code::AppUpdateEndpointHttps));
    }
    let mut b = h.updater_builder().endpoints(vec![url]).map_err(|e| plain_err(&e))?.timeout(Duration::from_secs(20));
    // No proxy in settings: leave the builder alone so the system proxy applies (issue #83 — `no_proxy()` cut off
    // machines that reach the update server only through their system proxy). A bad proxy string is a visible
    // error, not a silent fall-through to a direct connection.
    match super::errors::parse_proxy(&app.settings().proxy, Code::AppUpdateProxyBad) {
        Ok(Some(p)) => b = b.proxy(p),
        Ok(None) => {}
        Err(e) => return Err(e),
    }
    b.build().map_err(|e| plain_err(&e))
}

fn set_status(h: &AppHandle, v: Value) {
    *STATUS.lock().unwrap() = Some(v.clone());
    let _ = h.emit("update://state", v);
}

pub fn status(app: &App, h: &AppHandle) -> Value {
    let mut s = STATUS.lock().unwrap().clone().unwrap_or_else(|| json!({ "state": "idle" }));
    s["current"] = json!(h.package_info().version.to_string());
    s["mode"] = json!(mode(app));
    s["endpoint"] = json!(endpoint(app).unwrap_or_default());
    let channel = super::updchannel::channel_view(app);
    s["source_configured"] = json!(endpoint(app).is_some() || channel["sources"].as_array().is_some_and(|a| !a.is_empty()));
    s["sources"] = channel["sources"].clone();
    s["manifest_signed"] = channel["manifest_signed"].clone();
    s["manifest_keys"] = channel["manifest_keys"].clone();
    s["key_configured"] = json!(pubkey_configured(h));
    let pending = pending_info(app);
    s["pending"] = pending.clone().unwrap_or(Value::Null);
    // The notes belong to the version the card shows, also while it downloads or waits for the next start: those states
    // are set without the manifest body, so the kept record fills in.
    if s.get("notes").and_then(Value::as_str).is_none_or(|n| n.trim().is_empty()) {
        if let Some(notes) = pending.as_ref().and_then(|p| p["notes"].as_str()).filter(|n| !n.trim().is_empty()) {
            s["notes"] = json!(notes);
        }
    }
    // Where the full release notes of this version are: the card links to it even when the manifest notes say nothing.
    let shown = s.get("version").and_then(Value::as_str).map(str::to_string);
    if let Some(url) = shown.as_deref().and_then(crate::release::tag_url) {
        s["release_url"] = json!(url);
    }
    s
}

fn pending_info(app: &App) -> Option<Value> {
    let j: Value = serde_json::from_str(&std::fs::read_to_string(updates_dir(app).join("pending.json")).ok()?).ok()?;
    let version = j["version"].as_str().unwrap_or("");
    let release_url = crate::release::tag_url(version);
    Some(json!({ "version": j["version"], "notes": j["notes"], "release_url": release_url }))
}

fn clear_pending(app: &App) {
    clear_pending_dir(&updates_dir(app));
}

fn clear_pending_dir(d: &Path) {
    let _ = std::fs::remove_file(d.join("pending.json"));
    let _ = std::fs::remove_file(d.join("pending.bin"));
}

/// What the start after an attempted install finds: the running version says whether the installer replaced this build.
#[derive(Debug, PartialEq)]
enum AttemptedInstall {
    /// The running build is the version the earlier start was installing, so the update went through.
    Updated { from: String, to: String },
    /// The version did not change, so the install failed or did not run.
    Failed,
}

const FAILED_ATTEMPT_LOG: &str = "An earlier start already tried to install this update without success. It was dropped and will be checked again later";

impl AttemptedInstall {
    fn outcome(meta: &Value, running: &str) -> Self {
        let to = meta["version"].as_str().unwrap_or("").trim();
        if !to.is_empty() && running == to {
            let from = meta["from"].as_str().unwrap_or("").trim();
            Self::Updated { from: if from.is_empty() { "an earlier version".into() } else { from.into() }, to: to.into() }
        } else {
            Self::Failed
        }
    }

    /// The log line for this outcome: a plain success line, or the warning a real failed install keeps.
    fn line(&self) -> (&'static str, String) {
        match self {
            Self::Updated { from, to } => ("info", format!("Updated from {from} to {to}")),
            Self::Failed => ("warn", FAILED_ATTEMPT_LOG.into()),
        }
    }
}

/// The record of an attempted install is cleared either way; its outcome is returned for the log.
fn finish_attempted(dir: &Path, meta: &Value, running: &str) -> AttemptedInstall {
    let outcome = AttemptedInstall::outcome(meta, running);
    clear_pending_dir(dir);
    outcome
}

/// Ask the server. In `auto` mode a newer version is downloaded to disk at once (not installed).
pub async fn check(app: &Arc<App>, h: &AppHandle, manual: bool) -> Result<Value, String> {
    // No update source in this build or settings: not an error, just nothing to ask.
    if let Err(e) = super::updchannel::channel(app) {
        if e.code == Code::AppUpdateNoSource {
            set_status(h, json!({ "state": "no_source", "message": Coded::new(Code::AppUpdateNoSource).to_json(), "checked_ms": now_ms() }));
            return Ok(status(app, h));
        }
    }
    if BUSY.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return Ok(status(app, h));
    }
    let r = check_inner(app, h, manual).await;
    BUSY.store(false, std::sync::atomic::Ordering::SeqCst);
    match r {
        Ok(()) => Ok(status(app, h)),
        Err(e) => {
            app.log(h, "warn", "update", format!("The update check did not succeed: {e}"));
            let rejected = matches!(
                e.code,
                Code::AppUpdateSignature | Code::AppUpdateSignatureMissing | Code::AppUpdateStale | Code::AppUpdateDowngrade
            );
            set_status(h, json!({ "state": "error", "rejected": rejected, "message": e.to_json(), "checked_ms": now_ms() }));
            if manual {
                Err(coded_string(&e))
            } else {
                Ok(status(app, h))
            }
        }
    }
}

async fn check_inner(app: &Arc<App>, h: &AppHandle, manual: bool) -> Result<(), Coded> {
    set_status(h, json!({ "state": "checking" }));
    let channel = super::updchannel::channel(app)?;
    let verified = super::updchannel::fetch(app, h, &channel).await?;
    super::updchannel::stamp_check(app);
    app.save_ui();
    if verified.verdict() == plinth_core::appupdate::trust::Verdict::UpToDate {
        *CURRENT.lock().unwrap() = None;
        *CURRENT_MANIFEST.lock().unwrap() = None;
        app.log(h, "info", "update", "Already the latest version");
        set_status(h, json!({ "state": "none", "message": Coded::new(Code::AppUpdateLatest).to_json(), "checked_ms": now_ms(), "manifest_signed": verified.signed() }));
        return Ok(());
    }
    let repo = crate::release::repo().ok_or_else(|| Coded::new(Code::AppUpdateOther).with("detail", "this build names no repository"))?;
    let raw = verified.windows_json(repo)?;
    let updater = build(app, h, &plugin_endpoint())?;
    let found = updater.restore_update(raw).map_err(|e| plain_err(&e))?;
    match found {
        None => {
            *CURRENT.lock().unwrap() = None;
            *CURRENT_MANIFEST.lock().unwrap() = None;
            app.log(h, "info", "update", "Already the latest version");
            set_status(h, json!({ "state": "none", "message": Coded::new(Code::AppUpdateLatest).to_json(), "checked_ms": now_ms(), "manifest_signed": verified.signed() }));
        }
        Some(u) => {
            let (ver, notes) = (u.version.clone(), u.body.clone().unwrap_or_default());
            app.log(h, "info", "update", format!("Found version {ver} (current {}) from {} (manifest signed: {})", u.current_version, verified.source.label, verified.signed()));
            *CURRENT_MANIFEST.lock().unwrap() = Some(verified.clone());
            *CURRENT.lock().unwrap() = Some(u);
            set_status(h, json!({ "state": "available", "version": ver, "notes": notes, "checked_ms": now_ms(), "manifest_signed": verified.signed(), "source": verified.source.label }));
            if mode(app) == "auto" {
                download(app, h, false).await.map_err(|e| serde_json::from_str::<Coded>(&e).unwrap_or_else(|_| Coded::new(Code::AppUpdateOther).with("detail", e)))?;
            } else if !manual {
                notify::send(app, h, "update", "update_available", &[("version", json!(ver))]);
            }
        }
    }
    Ok(())
}

/// Download the announced update and verify it. `install_now`: stop the engine and run the installer (the app exits);
/// otherwise keep it for the next start.
pub async fn download(app: &Arc<App>, h: &AppHandle, install_now: bool) -> Result<Value, String> {
    let u = CURRENT.lock().unwrap().clone();
    let Some(u) = u else { return Err(coded_string(&Coded::new(Code::AppUpdateNone))) };
    let ver = u.version.clone();
    set_status(h, json!({ "state": "downloading", "version": ver, "pct": 0.0 }));
    app.log(h, "info", "update", format!("Downloading {ver}: {}", u.download_url));
    let (h2, v2) = (h.clone(), ver.clone());
    let mut done = 0u64;
    let bytes = u
        .download(
            move |n, total| {
                done += n as u64;
                let pct = total.filter(|t| *t > 0).map(|t| done as f64 / t as f64).unwrap_or(0.0);
                let _ = h2.emit("update://progress", json!({ "version": v2, "bytes_done": done, "bytes_total": total, "pct": pct }));
            },
            || {},
        )
        .await
        .map_err(|e| {
            let m = plain_err(&e);
            app.log(h, "error", "update", format!("The update package {ver} was rejected: {m}"));
            set_status(h, json!({ "state": "error", "version": ver, "message": m.to_json(), "rejected": m.code == Code::AppUpdateSignature }));
            coded_string(&m)
        })?;
    app.log(h, "info", "update", format!("The update package {ver} was downloaded ({} bytes) and its signature checks out", bytes.len()));
    if install_now {
        install(app, h, &u, &bytes).await?;
        return Ok(json!({ "installing": true }));
    }
    let d = updates_dir(app);
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    std::fs::write(d.join("pending.bin"), &bytes).map_err(|e| coded_string(&Coded::new(Code::AppUpdateSaveFailed).with("detail", e.to_string())))?;
    let verified = CURRENT_MANIFEST.lock().unwrap().clone();
    let meta = pending_record(&u.version, &u.current_version.to_string(), u.body.clone(), u.raw_json.clone(), verified.as_ref());
    std::fs::write(d.join("pending.json"), serde_json::to_vec_pretty(&meta).unwrap_or_default()).map_err(|e| e.to_string())?;
    set_status(h, json!({ "state": "ready", "version": ver, "message": Coded::new(Code::AppUpdateReady).to_json() }));
    notify::send(app, h, "update", "update_downloaded", &[("version", json!(ver))]);
    Ok(json!({ "pending": true, "version": ver }))
}

async fn install(app: &Arc<App>, h: &AppHandle, u: &Update, bytes: &[u8]) -> Result<(), String> {
    app.log(h, "info", "update", format!("Installing {}: stopping the running model first, then starting the installer", u.version));
    set_status(h, json!({ "state": "installing", "version": u.version }));
    super::engine::shutdown(app, h).await;
    let u = u.clone();
    let b = bytes.to_vec();
    // On Windows a successful call starts the installer and exits this process.
    let r = tokio::task::spawn_blocking(move || u.install(b)).await.map_err(|e| e.to_string())?;
    r.map_err(|e| {
        let m = plain_err(&e);
        app.log(h, "error", "update", format!("The installation did not start: {m}"));
        set_status(h, json!({ "state": "error", "message": m.to_json() }));
        coded_string(&m)
    })
}

/// The record written when a package is kept for the next start. `from` is the build it will replace, so the start after a
/// successful install can log the pair instead of warning about an attempted update.
fn pending_record(version: &str, from: &str, notes: Option<String>, raw: Value, verified: Option<&super::updchannel::Verified>) -> Value {
    json!({
        "version": version,
        "from": from,
        "notes": notes,
        "raw": raw,
        "saved_ms": now_ms(),
        "attempted": false,
        // The exact signed bytes and signature, so the next start can verify the manifest again before it restores the
        // update. A record written by 0.1.7 and earlier has no such fields; that is handled as a migration case below.
        "manifest": verified.map(|v| v.body.clone()),
        "manifest_signature": verified.and_then(|v| v.signature.clone()),
        "package_base": verified.and_then(|v| v.package_base.clone()),
    })
}

/// At start: a package kept from an earlier run is verified again and installed (once). Returns true if the installer was
/// started (the process is about to exit).
pub async fn install_pending(app: &Arc<App>, h: &AppHandle) -> bool {
    let d = updates_dir(app);
    let Ok(meta_text) = std::fs::read_to_string(d.join("pending.json")) else { return false };
    let Ok(mut meta) = serde_json::from_str::<Value>(&meta_text) else {
        clear_pending(app);
        return false;
    };
    if meta["attempted"] == json!(true) {
        let (level, text) = finish_attempted(&d, &meta, &h.package_info().version.to_string()).line();
        app.log(h, level, "update", text);
        return false;
    }
    let installed = h.package_info().version.to_string();
    let raw = match pending_manifest(&meta, &installed) {
        Ok(raw) => raw,
        Err(reason) => {
            app.log(h, if reason.level == "info" { "info" } else { "error" }, "update", reason.text);
            clear_pending(app);
            return false;
        }
    };
    let updater = match build(app, h, &plugin_endpoint()) {
        Ok(u) => u,
        Err(e) => {
            app.log(h, "warn", "update", format!("The pending update cannot be verified: {e}"));
            return false;
        }
    };
    let restored = updater.restore_update(raw);
    let u = match restored {
        Ok(Some(u)) => u,
        Ok(None) => {
            app.log(h, "info", "update", "The pending update is no longer newer than this version. It was dropped");
            clear_pending(app);
            return false;
        }
        Err(e) => {
            app.log(h, "warn", "update", format!("The information about the pending update cannot be used: {}", plain_err(&e)));
            clear_pending(app);
            return false;
        }
    };
    let Ok(bytes) = std::fs::read(d.join("pending.bin")) else {
        clear_pending(app);
        return false;
    };
    if let Err(e) = u.verify(&bytes) {
        app.log(h, "error", "update", format!("The pending update failed its signature check and was dropped: {}", plain_err(&e)));
        clear_pending(app);
        return false;
    }
    meta["attempted"] = json!(true);
    let _ = std::fs::write(d.join("pending.json"), serde_json::to_vec_pretty(&meta).unwrap_or_default());
    app.log(h, "info", "update", format!("Installing the update {} downloaded last time", u.version));
    install(app, h, &u, &bytes).await.is_ok()
}

/// A small result used only to log the pending-manifest decision.
struct PendingReason {
    level: &'static str,
    text: String,
}

/// The JSON the Windows updater restores from. A record written by this build carries the exact signed bytes, so the
/// manifest signature is verified again before any URL is used; a record from 0.1.7 and earlier does not, and is used as
/// it is (the installer's own signature still binds the version, which is the 0.1.5–0.1.7 migration rule).
fn pending_manifest(meta: &Value, installed: &str) -> Result<Value, PendingReason> {
    let Some(body) = meta.get("manifest").and_then(Value::as_str) else {
        return Ok(meta["raw"].clone());
    };
    let signature = meta.get("manifest_signature").and_then(Value::as_str);
    let trust = crate::release::update_trust();
    let accepted = plinth_core::appupdate::trust::gate(body, signature, &trust, installed, None, plinth_core::appupdate::trust::now_unix()).map_err(|e| PendingReason {
        level: "error",
        text: format!("The pending update's manifest was refused and the package was dropped: {e}"),
    })?;
    if accepted.verdict != plinth_core::appupdate::trust::Verdict::Newer {
        return Err(PendingReason { level: "info", text: "The pending update is no longer newer than this version. It was dropped".into() });
    }
    let mut raw: Value = serde_json::from_str(body).map_err(|e| PendingReason { level: "error", text: format!("The pending manifest cannot be read: {e}") })?;
    if let (Some(base), Some(repo)) = (meta.get("package_base").and_then(Value::as_str), crate::release::repo()) {
        if let Some(url) = raw.pointer("/platforms/windows-x86_64/url").and_then(Value::as_str).map(str::to_string) {
            let rewritten = plinth_core::appupdate::trust::mirror_package_url(&url, base, repo).map_err(|e| PendingReason {
                level: "error",
                text: format!("The pending package address cannot be mirrored: {e}"),
            })?;
            raw["platforms"]["windows-x86_64"]["url"] = json!(rewritten);
        }
    }
    Ok(raw)
}

/// Settings the UI may change about updates: the mode and the endpoint. The address is parsed; the scheme and the host are
/// compared exactly (`https`, or `http` to this machine only), not as a text prefix.
pub fn validate_endpoint(e: &str) -> Result<(), String> {
    if e.trim().is_empty() || super::urlcheck::https_or_loopback_http(e) {
        Ok(())
    } else {
        Err(coded_string(&Coded::new(Code::AppUpdateEndpointHttps)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_configuration_is_https() {
        // The build configuration (release-config.env) never ships plain http, not even to this machine.
        if let Some(e) = crate::release::update_endpoint() {
            assert!(e.starts_with("https://") && validate_endpoint(&e).is_ok(), "{e}");
        }
    }

    #[test]
    fn the_endpoint_must_be_https_or_this_machine() {
        assert!(validate_endpoint("https://example.org/plinth/latest.json").is_ok());
        assert!(validate_endpoint("http://127.0.0.1:8123/latest.json").is_ok());
        assert!(validate_endpoint("").is_ok());
        assert!(validate_endpoint("http://example.com/latest.json").is_err());
        assert!(validate_endpoint("ftp://x").is_err());
        // text prefixes that are not this machine
        assert!(validate_endpoint("http://127.0.0.1.evil.test/latest.json").is_err());
        assert!(validate_endpoint("http://localhost@evil.test/latest.json").is_err());
        assert!(validate_endpoint("http://localhostevil.test/latest.json").is_err());
        assert!(validate_endpoint("https://").is_err());
    }

    #[test]
    fn a_release_build_keeps_its_source_until_a_setting_overrides_it() {
        let build = Some("https://github.com/Scorp1o117/plinth/releases/latest/download/latest.json".to_string());
        // The default setting is empty: the address the build was made with is the source.
        assert_eq!(used_endpoint(Some(""), build.clone()), build);
        assert_eq!(used_endpoint(Some("   "), build.clone()), build);
        assert_eq!(used_endpoint(None, build.clone()), build);
        // A setting wins over the build address.
        assert_eq!(used_endpoint(Some(" https://example.org/latest.json "), build), Some("https://example.org/latest.json".to_string()));
        // A build without either has no source, and the card must still say so.
        assert_eq!(used_endpoint(None, None), None);
        assert_eq!(used_endpoint(Some(""), None), None);
    }

    #[test]
    fn a_saved_update_records_the_build_it_will_replace() {
        let meta = pending_record("0.2.0", "0.1.0", Some("notes".into()), json!({ "version": "0.2.0" }), None);
        assert_eq!(meta["version"], "0.2.0");
        assert_eq!(meta["from"], "0.1.0");
        assert_eq!(meta["attempted"], false);
        assert_eq!(meta["notes"], "notes");
    }

    fn attempted_dir() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("pending.json"), "{}").unwrap();
        std::fs::write(d.path().join("pending.bin"), b"package").unwrap();
        d
    }

    #[test]
    fn a_successful_install_clears_the_marker_and_logs_the_versions() {
        // The new build starts with the record of the install that replaced the old one: same version as the package.
        let d = attempted_dir();
        let meta = json!({ "version": "0.2.0", "from": "0.1.0", "attempted": true });
        let outcome = finish_attempted(d.path(), &meta, "0.2.0");
        assert_eq!(outcome, AttemptedInstall::Updated { from: "0.1.0".into(), to: "0.2.0".into() });
        let (level, line) = outcome.line();
        assert_eq!(level, "info");
        assert_eq!(line, "Updated from 0.1.0 to 0.2.0");
        assert!(!d.path().join("pending.json").exists());
        assert!(!d.path().join("pending.bin").exists());
    }

    #[test]
    fn the_first_start_after_a_successful_automatic_update_does_not_warn_about_a_failed_attempt() {
        // The record an automatic download leaves, marked as attempted when the installer starts. The next start is the new
        // build itself, so its version is the package's and the line must say the update was applied, never that it failed.
        let mut meta = pending_record("0.2.0", "0.1.0", None, json!({ "version": "0.2.0" }), None);
        meta["attempted"] = json!(true);
        let d = attempted_dir();
        let outcome = finish_attempted(d.path(), &meta, "0.2.0");
        assert_eq!(outcome, AttemptedInstall::Updated { from: "0.1.0".into(), to: "0.2.0".into() });
        let (level, line) = outcome.line();
        assert_eq!(level, "info");
        assert_ne!(line, FAILED_ATTEMPT_LOG, "a successful update must not read as a dropped failed attempt");
        assert_eq!(line, "Updated from 0.1.0 to 0.2.0");
        assert!(!d.path().join("pending.json").exists());
        assert!(!d.path().join("pending.bin").exists());
    }

    #[test]
    fn a_failed_install_keeps_the_warning_and_clears_the_marker() {
        // The version did not change: the installer did not replace this build, so the old warning is still right.
        let d = attempted_dir();
        let meta = json!({ "version": "0.2.0", "from": "0.1.0", "attempted": true });
        let outcome = finish_attempted(d.path(), &meta, "0.1.0");
        assert_eq!(outcome, AttemptedInstall::Failed);
        let (level, line) = outcome.line();
        assert_eq!(level, "warn");
        assert_eq!(line, FAILED_ATTEMPT_LOG);
        assert!(!d.path().join("pending.json").exists());
        assert!(!d.path().join("pending.bin").exists());
    }

    #[test]
    fn an_old_record_without_the_old_version_still_counts_as_a_success() {
        // Records written before `from` existed can still be finished on the new build.
        let meta = json!({ "version": "0.2.0", "attempted": true });
        assert_eq!(
            AttemptedInstall::outcome(&meta, "0.2.0"),
            AttemptedInstall::Updated { from: "an earlier version".into(), to: "0.2.0".into() }
        );
    }
}
