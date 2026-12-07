//! App self-update (tauri-plugin-updater).
//!
//! * The release manifest address is the setting `update_endpoint`; when it is empty, the address the build was configured with
//!   (`crate::release`, from `release-config.env`). A build without either has no update source and says so.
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
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tauri::{AppHandle, Emitter};
use tauri_plugin_updater::{Update, UpdaterExt};

pub const PLACEHOLDER_KEY_MARK: &str = "RELEASE-KEY-NOT-GENERATED-YET";

static CURRENT: Mutex<Option<Update>> = Mutex::new(None);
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
    app.ui.lock().unwrap().get("update_endpoint").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).or_else(crate::release::update_endpoint)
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

fn build(app: &App, h: &AppHandle) -> Result<tauri_plugin_updater::Updater, Coded> {
    let Some(ep) = endpoint(app) else { return Err(Coded::new(Code::AppUpdateNoSource)) };
    if !pubkey_configured(h) {
        return Err(Coded::new(Code::AppUpdateNoKey));
    }
    let url: reqwest::Url = ep.parse().map_err(|_| Coded::new(Code::AppUpdateBadUrl).with("url", ep.clone()))?;
    // Whatever the source (setting, edited file, build configuration), the same rule applies when the address is used.
    if !super::urlcheck::https_or_loopback_http(&ep) {
        return Err(Coded::new(Code::AppUpdateEndpointHttps));
    }
    let mut b = h.updater_builder().endpoints(vec![url]).map_err(|e| plain_err(&e))?.timeout(Duration::from_secs(20));
    match app.settings().proxy {
        Some(p) => {
            if let Ok(u) = p.parse() {
                b = b.proxy(u);
            }
        }
        None => b = b.no_proxy(),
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
    s["source_configured"] = json!(endpoint(app).is_some());
    s["key_configured"] = json!(pubkey_configured(h));
    s["pending"] = pending_info(app).unwrap_or(Value::Null);
    s
}

fn pending_info(app: &App) -> Option<Value> {
    let j: Value = serde_json::from_str(&std::fs::read_to_string(updates_dir(app).join("pending.json")).ok()?).ok()?;
    Some(json!({ "version": j["version"], "notes": j["notes"] }))
}

fn clear_pending(app: &App) {
    let d = updates_dir(app);
    let _ = std::fs::remove_file(d.join("pending.json"));
    let _ = std::fs::remove_file(d.join("pending.bin"));
}

/// Ask the server. In `auto` mode a newer version is downloaded to disk at once (not installed).
pub async fn check(app: &Arc<App>, h: &AppHandle, manual: bool) -> Result<Value, String> {
    // No update source in this build or settings: not an error, just nothing to ask.
    if endpoint(app).is_none() {
        set_status(h, json!({ "state": "no_source", "message": Coded::new(Code::AppUpdateNoSource).to_json(), "checked_ms": now_ms() }));
        return Ok(status(app, h));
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
            set_status(h, json!({ "state": "error", "rejected": e.code == Code::AppUpdateSignature, "message": e.to_json(), "checked_ms": now_ms() }));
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
    let updater = build(app, h)?;
    let found = updater.check().await.map_err(|e| plain_err(&e))?;
    {
        let mut ui = app.ui.lock().unwrap();
        ui["update_last_check_ms"] = json!(now_ms());
    }
    app.save_ui();
    match found {
        None => {
            *CURRENT.lock().unwrap() = None;
            app.log(h, "info", "update", "Already the latest version");
            set_status(h, json!({ "state": "none", "message": Coded::new(Code::AppUpdateLatest).to_json(), "checked_ms": now_ms() }));
        }
        Some(u) => {
            let (ver, notes) = (u.version.clone(), u.body.clone().unwrap_or_default());
            app.log(h, "info", "update", format!("Found version {ver} (current {})", u.current_version));
            *CURRENT.lock().unwrap() = Some(u);
            set_status(h, json!({ "state": "available", "version": ver, "notes": notes, "checked_ms": now_ms() }));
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
    let meta = json!({ "version": u.version, "notes": u.body, "raw": u.raw_json, "saved_ms": now_ms(), "attempted": false });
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
        app.log(h, "warn", "update", "An earlier start already tried to install this update without success. It was dropped and will be checked again later");
        clear_pending(app);
        return false;
    }
    let updater = match build(app, h) {
        Ok(u) => u,
        Err(e) => {
            app.log(h, "warn", "update", format!("The pending update cannot be verified: {e}"));
            return false;
        }
    };
    let restored = updater.restore_update(meta["raw"].clone());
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
}
