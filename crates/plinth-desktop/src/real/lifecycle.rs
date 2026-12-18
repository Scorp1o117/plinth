//! Start-up and background chores: start with Windows, start hidden in the tray, load the last model, and the periodic
//! checks (app update, newer versions of downloaded models).

use super::{engine, hfupd, library, linuxupd, qeng, state::App, updater};
use plinth_engines::adapter::EngineAdapter;
use plinth_core::msg::Code;
use serde_json::{json, Value};
use std::{path::Path, sync::Arc, time::Duration};
use tauri::AppHandle;

/// The Windows startup list the autostart switch writes. Windows only: off Windows there is no Run key to write.
#[cfg(windows)]
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(windows)]
const VALUE: &str = "Plinth";
const DAY_MS: u64 = 24 * 3600 * 1000;

/// `PLINTH_RUN_KEY` lets tests use another registry key than the real startup list.
#[cfg(windows)]
fn run_key() -> String {
    std::env::var("PLINTH_RUN_KEY").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| RUN_KEY.to_string())
}

#[cfg(windows)]
pub fn autostart_command() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(format!("\"{}\" --autostart", exe.display()))
}

#[cfg(windows)]
pub fn autostart_get() -> bool {
    use winreg::{enums::HKEY_CURRENT_USER, RegKey};
    RegKey::predef(HKEY_CURRENT_USER).open_subkey(run_key()).and_then(|k| k.get_value::<String, _>(VALUE)).is_ok()
}

#[cfg(windows)]
pub fn autostart_set(on: bool) -> Result<(), String> {
    use winreg::{enums::{HKEY_CURRENT_USER, KEY_SET_VALUE}, RegKey};
    let (key, _) = RegKey::predef(HKEY_CURRENT_USER).create_subkey_with_flags(run_key(), KEY_SET_VALUE).map_err(|e| super::errors::err(Code::AutostartWriteFailed, &[("detail", json!(e.to_string()))]))?;
    if on {
        key.set_value(VALUE, &autostart_command()?).map_err(|e| super::errors::err(Code::AutostartWriteFailed, &[("detail", json!(e.to_string()))]))
    } else {
        match key.delete_value(VALUE) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(super::errors::err(Code::AutostartRemoveFailed, &[("detail", json!(e.to_string()))])),
        }
    }
}

#[cfg(not(windows))]
pub fn autostart_get() -> bool {
    false
}
#[cfg(not(windows))]
pub fn autostart_set(_: bool) -> Result<(), String> {
    Err(super::errors::err(Code::AutostartUnsupported, &[]))
}

/// Started by Windows at sign-in: stay in the tray, no window.
pub fn is_autostart_launch() -> bool {
    std::env::args().any(|a| a == "--autostart")
}

fn flag(app: &App, key: &str, default: bool) -> bool {
    app.ui.lock().unwrap().get(key).and_then(|v| v.as_bool()).unwrap_or(default)
}

pub fn close_to_tray(app: &App) -> bool {
    flag(app, "close_to_tray", true)
}

/// Whether auto-load should try the saved selection: the same exact-row resolver the Start of that engine uses,
/// so a ready Strata model whose saved PLE table replaces its missing last piece is not skipped as absent.
pub(super) fn auto_load_choice_present(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: Option<&str>, engine: &str) -> bool {
    let allow_missing_last = qeng::engine_id(engine) == Some(plinth_engines::EngineId::Strata);
    let resolved = if allow_missing_last {
        library::resolve_choice_allowing_missing_last(root, repo, revision, file, library_id)
    } else {
        library::resolve_choice(root, repo, revision, file, library_id)
    };
    resolved.1.is_some()
}

/// Load the last model, only when everything is ready. A conversion or a big download is never started from here.
async fn auto_load(app: &Arc<App>, h: &AppHandle) {
    if !flag(app, "auto_load_last", false) {
        return;
    }
    let cur = app.ui.lock().unwrap().get("current_model").cloned().unwrap_or(Value::Null);
    let (repo, file, eng) = (cur["repo"].as_str().unwrap_or("").to_string(), cur["file"].as_str().unwrap_or("").to_string(), cur["engine"].as_str().unwrap_or("llama_cpp").to_string());
    if repo.is_empty() {
        return;
    }
    let root = app.library_root().await;
    let revision = cur["revision"].as_str();
    // The exact row the last selection named, when it has one. A row that is gone is skipped: no other folder (and no
    // download) is started in its place.
    let library_id = cur["library_id"].as_str();
    let (root2, repo2, file2, rev2, id2, eng2) = (root.clone(), repo.clone(), file.clone(), revision.map(str::to_string), library_id.map(str::to_string), eng.clone());
    let have = tokio::task::spawn_blocking(move || {
        auto_load_choice_present(&root2, &repo2, rev2.as_deref(), &file2, id2.as_deref(), &eng2)
    })
    .await
    .unwrap_or(false);
    if !have {
        app.log(h, "info", "startup", format!("Auto-load of the last model: the files of {repo} are not in the library now. Skipped"));
        return;
    }
    if !qeng::is_q4(&eng) && engine::adapter(app, &root).installed().is_empty() {
        app.log(h, "info", "startup", "Auto-load of the last model: llama.cpp is not installed. Skipped (nothing is downloaded in the background)");
        return;
    }
    app.log(h, "info", "startup", format!("Auto-loading the last model: {repo}"));
    let preset = cur.get("preset").cloned().unwrap_or(Value::Null);
    let _ = engine::start_instance_approved(app, h, &repo, &file, &eng, preset, None, None, revision, library_id).await;
}

/// Everything that runs once the window is up. Returns early (the process exits) when an update starts installing.
pub async fn after_start(app: Arc<App>, h: AppHandle) {
    // Linux packages update through their own flow (an AppImage replaces itself, a deb is only downloaded); the Windows
    // installer path and its pending-package record do not exist there.
    let linux = linuxupd::managed();
    if linux {
        linuxupd::finish_start(&app, &h);
    } else if updater::install_pending(&app, &h).await {
        return;
    }
    super::migrate::import_models(&app, &h).await;
    auto_load(&app, &h).await;
    // Periodic checks. Quiet when offline: a failed check is one log line.
    tokio::time::sleep(Duration::from_secs(std::env::var("PLINTH_CHECK_DELAY_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(8))).await;
    loop {
        let last = |k: &str| app.ui.lock().unwrap().get(k).and_then(|v| v.as_u64()).unwrap_or(0);
        let now = super::state::now_ms();
        if now.saturating_sub(last("update_last_check_ms")) >= DAY_MS || std::env::var_os("PLINTH_CHECK_ALWAYS").is_some() {
            if linux {
                let _ = linuxupd::check(&app, &h, false).await;
            } else {
                let _ = updater::check(&app, &h, false).await;
            }
        }
        if flag(&app, "hf_update_check", true) && now.saturating_sub(last("hf_checked_ms")) >= DAY_MS {
            let _ = hfupd::check(&app, Some(&h)).await;
        }
        tokio::time::sleep(Duration::from_secs(3600)).await;
    }
}
