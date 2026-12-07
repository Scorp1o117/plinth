//! Settings: the runtime crate owns `settings.json`; desktop-only preferences (theme, tutorial progress, current
//! model, saved parameter sets) live next to it in `desktop-ui.json`.

use super::{
    errors::{err, from_runtime},
    state::App,
};
use plinth_core::msg::Code;
use serde_json::{json, Map, Value};
use std::{path::PathBuf, sync::Arc};

/// Where settings live. `PLINTH_DATA_DIR` points tests at a throw-away profile; otherwise `%APPDATA%\Plinth`.
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("PLINTH_DATA_DIR") {
        return PathBuf::from(d);
    }
    match std::env::var_os("APPDATA") {
        Some(a) => PathBuf::from(a).join("Plinth"),
        None => PathBuf::from(".").join("Plinth"),
    }
}

pub fn ui_defaults() -> Value {
    json!({
        "theme": "system", "ui_language": "system", "onboarding": { "done": false, "step": 0, "choices": {} },
        // updates and feedback (release plan items 4, 6 and 7)
        // The repository, update address and client id are empty here: empty falls back to the build configuration (crate::release).
        "update_mode": "auto", "update_endpoint": "",
        "feedback_repo": "", "hf_discussion_repo": super::feedback::DEFAULT_HF_REPO,
        "github_client_id": "", "github_api_base": "https://api.github.com", "github_login_base": "https://github.com",
        // everyday behaviour
        "close_to_tray": true, "auto_load_last": false, "notifications": true, "hf_update_check": true, "experimental_basalt": false,
    })
}

pub fn load_ui(path: &std::path::Path) -> Value {
    let mut base = ui_defaults();
    if let Ok(s) = std::fs::read_to_string(path) {
        if let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&s) {
            for (k, v) in saved {
                base[k] = v;
            }
        }
    }
    base
}

fn merge(a: &mut Value, b: &Value) {
    match (a, b) {
        (Value::Object(x), Value::Object(y)) => {
            for (k, v) in y {
                merge(x.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
        (a, b) => *a = b.clone(),
    }
}

/// Everything the UI reads, in one object.
pub async fn get(app: &Arc<App>) -> Value {
    let s = app.settings();
    let explicit = s.active_library.is_some();
    let root = app.library_root().await;
    let mut out = match app.ui.lock().unwrap().clone() {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    out.insert("library_root".into(), json!(root.to_string_lossy()));
    out.insert("library_root_chosen".into(), json!(explicit));
    out.insert("library_roots".into(), json!(s.library_roots.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>()));
    out.insert("endpoints".into(), json!(s.endpoints));
    out.insert("proxy".into(), json!(s.proxy.clone().unwrap_or_default()));
    out.insert("token_set".into(), json!(s.hf_token.is_some()));
    out.insert("gateway_port".into(), json!(s.gateway_port));
    out.insert("language".into(), json!(s.language));
    out.insert("ui_language_effective".into(), json!(crate::i18n::lang()));
    out.insert("telemetry".into(), json!(false));
    out.insert("autostart".into(), json!(super::lifecycle::autostart_get()));
    out.insert("version".into(), json!(env!("CARGO_PKG_VERSION")));
    out.insert("speed_limit_supported".into(), json!(false));
    out.insert("max_new_bytes".into(), json!(super::guard::max_new_bytes()));
    out.insert("data_dir".into(), json!(app.store.path().parent().map(|p| p.to_string_lossy().to_string()).unwrap_or_default()));
    Value::Object(out)
}

/// Takes the language from the setting and words the tray again.
pub fn apply_language(app: &App, h: &tauri::AppHandle) {
    let setting = app.ui.lock().unwrap().get("ui_language").and_then(|v| v.as_str()).unwrap_or("system").to_string();
    crate::i18n::set_from_setting(&setting);
    crate::refresh_tray_menu(h);
    app.emit_instance(h);
}

/// Apply a patch. Runtime keys go to `settings.json`, the rest to the desktop file.
pub async fn set(app: &Arc<App>, patch: Value) -> Result<Value, String> {
    let Value::Object(map) = patch else { return Err(err(Code::SettingsBadFormat, &[])) };
    // From reading to publishing, so a change here cannot overwrite a remote-access change made at the same time.
    let _gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    let mut ui_patch = Map::new();
    let mut net_changed = false;
    for (k, v) in map {
        match k.as_str() {
            "library_root" => {
                let p = PathBuf::from(v.as_str().unwrap_or("").trim());
                if p.as_os_str().is_empty() {
                    return Err(err(Code::SettingsNoLocation, &[]));
                }
                // Creates the folder layout now so a bad location is reported here, not in the middle of a download.
                plinth_runtime::Library::open(&p).map_err(|e| from_runtime(&e).plain())?;
                s.active_library = Some(p);
            }
            "endpoints" => {
                s.endpoints = match &v {
                    Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|t| t.trim().to_string())).filter(|t| !t.is_empty()).collect(),
                    Value::String(t) => t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
                    _ => return Err(err(Code::SettingsBadSources, &[])),
                };
                net_changed = true;
            }
            "proxy" => {
                s.proxy = v.as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                net_changed = true;
            }
            "token" | "hf_token" => {
                s.hf_token = v.as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                net_changed = true;
            }
            "gateway_port" => {
                let n = v.as_u64().filter(|n| (1024..=65535).contains(n)).ok_or_else(|| err(Code::SettingsBadPort, &[]))?;
                s.gateway_port = n as u16;
            }
            "language" => s.language = v.as_str().unwrap_or("zh-CN").to_string(),
            // The language of the interface: `system`, `zh-CN` or `en`. It applies at once, also to the tray menu.
            "ui_language" => {
                let l = v.as_str().unwrap_or("");
                if !matches!(l, "system" | "zh-CN" | "en") {
                    return Err(err(Code::SettingsBadLanguage, &[]));
                }
                ui_patch.insert(k, v);
            }
            "autostart" => super::lifecycle::autostart_set(v.as_bool().unwrap_or(false))?,
            "update_mode" => {
                if !matches!(v.as_str(), Some("auto" | "remind")) {
                    return Err(err(Code::SettingsBadUpdateMode, &[]));
                }
                ui_patch.insert(k, v);
            }
            "update_endpoint" => {
                super::updater::validate_endpoint(v.as_str().unwrap_or(""))?;
                ui_patch.insert(k, json!(v.as_str().unwrap_or("").trim()));
            }
            // The sign-in token is sent to these addresses: https anywhere, plain http only to this machine (tests).
            "github_api_base" | "github_login_base" => {
                let u = v.as_str().unwrap_or("").trim().trim_end_matches('/').to_string();
                if !u.is_empty() && !super::feedback::url_allowed(&u) {
                    return Err(err(Code::SettingsBadGithubUrl, &[]));
                }
                ui_patch.insert(k, json!(u));
            }            "feedback_repo" | "hf_discussion_repo" => {
                let r = v.as_str().unwrap_or("").trim().to_string();
                if !r.is_empty() && !super::feedback::valid_repo(&r) {
                    return Err(err(Code::SettingsBadRepo, &[]));
                }
                ui_patch.insert(k, json!(r));
            }
            "version" | "speed_limit_supported" | "max_new_bytes" => {}
            // Read-only or derived: ignore silently so the UI can send back what it got.
            "token_set" | "library_root_chosen" | "library_roots" | "telemetry" | "data_dir" => {}
            _ => {
                ui_patch.insert(k, v);
            }
        }
    }
    s.validate().map_err(|e| from_runtime(&e).plain())?;
    super::diag::track_secrets(&s);
    app.store.save(&s).map_err(|e| from_runtime(&e).plain())?;
    *app.settings.lock().unwrap() = s;
    if net_changed {
        app.drop_hub_client();
    }
    if !ui_patch.is_empty() {
        {
            let mut g = app.ui.lock().unwrap();
            merge(&mut g, &Value::Object(ui_patch));
        }
        app.save_ui();
    }
    Ok(get(app).await)
}

/// The language is set before the tray and the first notification are worded.
pub fn apply_language_at_start(app: &App) {
    let setting = app.ui.lock().unwrap().get("ui_language").and_then(|v| v.as_str()).unwrap_or("system").to_string();
    crate::i18n::set_from_setting(&setting);
}
