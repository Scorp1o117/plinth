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
    let (eng, build) = match saved_start_build(&cur, &file) {
        Ok(Some((engine, build))) => (engine.as_str().to_string(), Some(build)),
        Ok(None) => (eng, None),
        Err(error) => {
            app.log(h, "error", "startup", format!("Auto-load of the last model: the saved build is invalid ({error}). Skipped"));
            return;
        }
    };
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
    let _ = match &build {
        Some(build) => engine::start_instance_approved_with_build(app, h, &repo, &file, &eng, preset, None, None, revision, library_id, Some(build)).await,
        None => engine::start_instance_approved(app, h, &repo, &file, &eng, preset, None, None, revision, library_id).await,
    };
}

/// The effective engine of a saved last-model selection: an explicit engine must parse; with none
/// (or a blank one) the native pack file supplies it, as manual Start does, then llama.cpp.
fn saved_selection_engine(cur: &Value, file: &str) -> Result<plinth_engines::EngineId, String> {
    match cur.get("engine") {
        None | Some(Value::Null) => {}
        Some(Value::String(text)) => {
            let text = text.trim();
            if !text.is_empty() {
                return text.parse::<plinth_engines::EngineId>()
                    .map_err(|_| super::errors::err(Code::EngineUnknown, &[("engine", json!(text))]));
            }
        }
        Some(other) => return Err(super::errors::err(Code::EngineUnknown, &[("engine", json!(other))])),
    }
    Ok(super::native_hub::engine(file).unwrap_or(plinth_engines::EngineId::LlamaCpp))
}

fn invalid_saved_build(engine: plinth_engines::EngineId) -> String {
    super::errors::err(Code::NoBuild, &[("engine", json!(engine.label()))])
}

/// The saved build of the last model selection, read with the same parser and effective engine
/// as a manual Start. A present but malformed/foreign saved build is an error rather than a
/// silent fallback to the active build; no saved choice returns `None` so the caller keeps the
/// original active/default start path unchanged.
fn saved_start_build(cur: &Value, file: &str) -> Result<Option<(plinth_engines::EngineId, plinth_engines::types::BuildRef)>, String> {
    let build_value = cur.get("build");
    let present = match build_value {
        None | Some(Value::Null) => false,
        Some(Value::String(text)) => !text.trim().is_empty(),
        Some(_) => true,
    };
    if !present { return Ok(None); }
    let engine = saved_selection_engine(cur, file)?;
    let text = match build_value {
        Some(Value::String(text)) => text.trim().to_string(),
        Some(Value::Object(build)) => {
            let version = build.get("version").and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
            let backend = build.get("backend").and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
            let saved_engine = build.get("engine").and_then(Value::as_str).map(str::trim).filter(|e| !e.is_empty());
            if !saved_engine.is_some_and(|e| e.eq_ignore_ascii_case(engine.as_str())) {
                return Err(invalid_saved_build(engine));
            }
            match (version, backend) {
                (Some(version), Some(backend)) => format!("{version}-{backend}"),
                _ => return Err(invalid_saved_build(engine)),
            }
        }
        _ => return Err(invalid_saved_build(engine)),
    };
    let build = super::cmds::parse_start_build(engine.as_str(), file, Some(text.as_str()))?
        .ok_or_else(|| invalid_saved_build(engine))?;
    Ok(Some((engine, build)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_load_keeps_the_saved_build_choice_like_manual_start_for_ninfer() {
        let base = json!({"repo":"acme/model","file":"m.ninfer","engine":"ninfer"});
        assert!(saved_start_build(&base, "m.ninfer").unwrap().is_none(), "no saved build keeps the original active/default path");
        for value in [Value::Null, json!("  ")] {
            let cur = json!({"repo":"acme/model","file":"m.ninfer","engine":"ninfer","build": value});
            assert!(saved_start_build(&cur, "m.ninfer").unwrap().is_none(), "an empty saved build is no explicit choice: {cur}");
        }
        let saved = json!({"repo":"acme/model","file":"m.ninfer","engine":"ninfer","build":"2025.2-cuda13"});
        let (engine, build) = saved_start_build(&saved, "m.ninfer").unwrap().unwrap();
        assert_eq!(engine, plinth_engines::EngineId::Ninfer);
        assert_eq!((build.engine, build.version.as_str(), build.backend), (plinth_engines::EngineId::Ninfer, "2025.2", plinth_engines::Backend::Cuda13));
        // Missing engine with a native pack file: the effective engine is Ninfer, not the llama_cpp default.
        let from_pack = json!({"repo":"acme/model","file":"m.ninfer","build":"2025.2-cuda13"});
        let (engine, build) = saved_start_build(&from_pack, "m.ninfer").unwrap().unwrap();
        assert_eq!(engine, plinth_engines::EngineId::Ninfer);
        assert_eq!((build.engine, build.version.as_str(), build.backend), (plinth_engines::EngineId::Ninfer, "2025.2", plinth_engines::Backend::Cuda13));
        // A serialized BuildRef must carry the same effective engine; malformed/missing/foreign engine fields are refused.
        let object = json!({"repo":"acme/model","file":"m.ninfer","build":{"engine":"ninfer","version":"2025.2","backend":"cuda13"}});
        let (engine, build) = saved_start_build(&object, "m.ninfer").unwrap().unwrap();
        assert_eq!(engine, plinth_engines::EngineId::Ninfer);
        assert_eq!((build.engine, build.version.as_str(), build.backend), (plinth_engines::EngineId::Ninfer, "2025.2", plinth_engines::Backend::Cuda13));
        for bad in [
            json!({"repo":"acme/model","file":"m.ninfer","build":{"version":"2025.2","backend":"cuda13"}}),
            json!({"repo":"acme/model","file":"m.ninfer","build":{"engine":null,"version":"2025.2","backend":"cuda13"}}),
            json!({"repo":"acme/model","file":"m.ninfer","build":{"engine":7,"version":"2025.2","backend":"cuda13"}}),
            json!({"repo":"acme/model","file":"m.ninfer","build":{"engine":"","version":"2025.2","backend":"cuda13"}}),
            json!({"repo":"acme/model","file":"m.ninfer","build":{"engine":"llama_cpp","version":"2025.2","backend":"cuda13"}}),
            json!({"repo":"acme/model","file":"m.ninfer","build":{"engine":"ninfer","version":"2025.2"}}),
        ] {
            assert!(saved_start_build(&bad, "m.ninfer").is_err(), "a malformed/foreign saved build object is refused: {bad}");
        }
        for value in [json!("not-a-build"), json!(7)] {
            let cur = json!({"repo":"acme/model","file":"m.ninfer","engine":"ninfer","build": value});
            assert!(saved_start_build(&cur, "m.ninfer").is_err(), "an invalid saved build is refused, never silently replaced by the active build: {cur}");
        }
        let invalid_engine = json!({"repo":"acme/model","file":"m.ninfer","engine":"bogus","build":"2025.2-cuda13"});
        assert!(saved_start_build(&invalid_engine, "m.ninfer").is_err(), "an invalid saved engine is refused instead of being reinterpreted");
        // Missing engine on a GGUF selects llama.cpp consistently; llama.cpp without a saved build keeps its original path.
        let llama = json!({"repo":"acme/model","file":"m.gguf","build":"b100-cpu"});
        let (engine, build) = saved_start_build(&llama, "m.gguf").unwrap().unwrap();
        assert_eq!(engine, plinth_engines::EngineId::LlamaCpp);
        assert_eq!((build.engine, build.version.as_str(), build.backend), (plinth_engines::EngineId::LlamaCpp, "b100", plinth_engines::Backend::Cpu));
        let no_llama = json!({"repo":"acme/model","file":"m.gguf","engine":"llama_cpp"});
        assert!(saved_start_build(&no_llama, "m.gguf").unwrap().is_none());
    }
}
