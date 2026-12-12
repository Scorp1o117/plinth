//! Settings: the runtime crate owns `settings.json`; desktop-only preferences (theme, tutorial progress, current
//! model, saved parameter sets) live next to it in `desktop-ui.json`.

use super::{
    errors::{err, from_runtime},
    state::App,
    storage,
};
use plinth_core::msg::Code;
use serde_json::{json, Map, Value};
use std::{path::PathBuf, sync::Arc};

/// Where settings live: the folder the command line uses too (`plinth_runtime::settings::data_dir`): `PLINTH_DATA_DIR` for a
/// throw-away profile, otherwise `%APPDATA%\Plinth`.
pub fn data_dir() -> PathBuf {
    plinth_runtime::settings::data_dir().unwrap_or_else(|_| PathBuf::from(".").join("Plinth"))
}

pub fn ui_defaults() -> Value {
    json!({
        "theme": "system", "ui_language": "system", "onboarding": { "done": false, "step": 0, "choices": {} },
        // updates and feedback (release plan items 4, 6 and 7)
        // The repository, update address and client id are empty here: empty falls back to the build configuration (crate::release).
        "update_mode": "auto", "update_endpoint": "", "update_package_base": "",
        // Ordered user mirrors, before the GitHub release asset and the signed Pages copy. An entry is a manifest URL or
        // `{ "label", "manifest", "package_base" }`; the package base is the explicit `<base>/<official url>` mirror shape.
        "update_sources": [],
        "feedback_repo": "", "hf_discussion_repo": super::feedback::DEFAULT_HF_REPO,
        "github_client_id": "", "github_api_base": "https://api.github.com", "github_login_base": "https://github.com",
        // everyday behaviour
        "close_to_tray": true, "auto_load_last": false, "notifications": true, "hf_update_check": true,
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
    // Basalt has no switch any more. A file written by an older build still loads; the old key is dropped and ignored.
    if let Value::Object(m) = &mut base {
        m.remove("experimental_basalt");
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
    // The effective root, as an absolute resolved folder: the storage card shows the path the person will find in
    // Explorer, not the spelling it happens to be stored under (#126). The stored spelling stays in settings.json and in
    // `library_roots`.
    out.insert("library_root".into(), json!(plinth_runtime::library::resolved_display(&root).to_string_lossy()));
    out.insert("library_root_chosen".into(), json!(explicit));
    out.insert("library_roots".into(), json!(s.library_roots.iter().map(|p| p.to_string_lossy().to_string()).collect::<Vec<_>>()));
    // The storage card (issue #125): every known root with its free space, the move running now, and whether
    // PLINTH_DATA_DIR is what decides the settings folder.
    out.insert("library_roots_info".into(), storage::roots_view(&s, &root));
    out.insert("library_move".into(), storage::move_status());
    out.insert("data_dir_env".into(), json!(std::env::var_os("PLINTH_DATA_DIR").is_some()));
    out.insert("endpoints".into(), json!(s.endpoints));
    // The engine mirrors (0.1.8 network UX): the list the installer and the update check really use, so the settings
    // screen can show and reorder it instead of leaving it to a hand-edited settings.json (audit U2).
    out.insert("github_mirrors".into(), json!(s.github_mirrors));
    // Where the order above came from: the build's defaults, a suggestion the person applied, or a hand edit.
    out.insert("network_source".into(), json!(s.network_source.as_str()));
    // The download source order and the ModelScope bases (issue #80): the plan the downloader will
    // walk, named base by base, so the settings screen and the prepare page show the same order the
    // download will try. `modelscope_token_set` is a flag only — the value never leaves the store.
    out.insert("modelscope_endpoints".into(), json!(s.modelscope_endpoints));
    out.insert("smart_source".into(), json!(s.smart_source));
    out.insert("source_order".into(), json!(s.source_order.as_str()));
    out.insert("source_plan".into(), json!(s.source_plan().iter().map(|e| json!({ "kind": e.kind.as_str(), "endpoint": e.endpoint })).collect::<Vec<_>>()));
    out.insert("modelscope_token_set".into(), json!(s.modelscope_token.is_some()));
    out.insert("chat".into(), json!(s.chat));
    // The unified API's own settings: reading them back is what keeps the "no thinking by default" switch checked after
    // a save (issue #211). No secret lives here, so the whole object is safe to return.
    out.insert("api".into(), json!(s.api));
    out.insert("downloads".into(), json!(s.downloads));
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
    // Windows' application control policy (issue #172): whether this PC's Smart App Control would refuse the unsigned engine
    // binaries, so the prepare page and the engine card can say so before a start is attempted. Read once per process; a
    // probe that cannot tell reports `unknown` and the UI then says nothing.
    let app_control = plinth_engines::appcontrol::smart_app_control();
    out.insert("app_control".into(), json!({ "state": app_control.as_str(), "blocks_unsigned": app_control.blocks_unsigned() }));
    // The engine and conversion numbers a person can raise: 0 is Plinth's own default.
    out.insert("conversion_working_set_mib".into(), json!(s.conversion_working_set_mib));
    out.insert("conversion_private_mib".into(), json!(s.conversion_private_mib));
    out.insert("engine_ready_timeout_secs".into(), json!(s.engine_ready_timeout_secs));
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

/// A MiB setting from the UI: a number (or a number in a string), 0 or more; the range rules are in `Settings::validate`.
fn mib(v: &Value) -> Result<u32, String> {
    let n = match v {
        Value::Number(n) => n.as_u64(),
        Value::String(t) if t.trim().is_empty() => Some(0),
        Value::String(t) => t.trim().parse::<u64>().ok(),
        _ => None,
    }
    .ok_or_else(|| err(Code::SettingsBadFormat, &[]))?;
    u32::try_from(n).map_err(|_| err(Code::SettingsBadFormat, &[]))
}

/// Apply a patch. Runtime keys go to `settings.json`, the rest to the desktop file.
pub async fn set(app: &Arc<App>, patch: Value) -> Result<Value, String> {
    let Value::Object(map) = patch else { return Err(err(Code::SettingsBadFormat, &[])) };
    // From reading to publishing, so a change here cannot overwrite a remote-access change made at the same time.
    let _gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    let mut ui_patch = Map::new();
    let mut net_changed = false;
    // A change to the order itself marks it as the person's own, unless this same patch also says where it came
    // from (the network check's "use the suggested order" sends `network_source: detected` in one patch).
    let mut source_changed = false;
    let mut source_given = false;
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
                source_changed = true;
            }
            // The engine mirrors, in the order they are tried (0.1.8, audit U2). Same shapes as the model endpoints;
            // an empty list is "no mirror", which `PLINTH_NO_MIRROR` also means. `Settings::validate` checks the
            // addresses, so a typo is refused here rather than at the first install.
            "github_mirrors" => {
                s.github_mirrors = match &v {
                    Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|t| t.trim().to_string())).filter(|t| !t.is_empty()).collect(),
                    Value::String(t) => t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
                    _ => return Err(err(Code::SettingsBadSources, &[])),
                };
                net_changed = true;
                source_changed = true;
            }
            // Where the order came from. Only the three words are accepted, so a typo cannot turn into "manual"
            // silently; an explicit word here is what keeps a recommended order from being relabelled as hand-typed.
            "network_source" => {
                let word = v.as_str().unwrap_or("").trim();
                let source = plinth_runtime::netdiag::NetworkSource::parse(word);
                if source.as_str() != word {
                    return Err(err(Code::SettingsBadFormat, &[]));
                }
                s.network_source = source;
                source_given = true;
            }
            // ModelScope bases (issue #80): same shapes as `endpoints`. An empty list is "no base
            // configured" — `validate`/`source_plan` stand the official base in when the chosen order
            // names ModelScope, so clearing the field does not silently change the order's meaning.
            "modelscope_endpoints" => {
                s.modelscope_endpoints = match &v {
                    Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(|t| t.trim().to_string())).filter(|t| !t.is_empty()).collect(),
                    Value::String(t) => t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect(),
                    _ => return Err(err(Code::SettingsBadSources, &[])),
                };
                net_changed = true;
                source_changed = true;
            }
            "smart_source" => s.smart_source = v.as_bool().ok_or_else(|| err(Code::SettingsBadFormat, &[]))?,
            // Which sources a download may use, in which order (issue #80). Anything unrecognised is
            // refused here rather than stored: a typo must not quietly become "Hugging Face only" when
            // the person asked for ModelScope first.
            "source_order" => {
                let word = v.as_str().unwrap_or("").trim();
                let order = plinth_runtime::download::source::SourceOrder::parse(word);
                if order.as_str() != word {
                    return Err(err(Code::SettingsBadFormat, &[]));
                }
                s.source_order = order;
                net_changed = true;
                source_changed = true;
            }
            "proxy" => {
                s.proxy = v.as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                net_changed = true;
            }
            // The chat's own settings: a reply length (empty = no limit from Plinth) and the thinking switch (empty = on).
            "chat" => {
                s.chat = serde_json::from_value(v).map_err(|_| err(Code::SettingsBadFormat, &[]))?;
            }
            // The unified API for outside clients: "an unasked request gets no thinking" (off by default).
            "api" => {
                s.api = serde_json::from_value(v).map_err(|_| err(Code::SettingsBadFormat, &[]))?;
            }
            // How much of the line the downloader uses. Empty fields keep the defaults (2 files, 4 range requests).
            "downloads" => {
                s.downloads = serde_json::from_value(v).map_err(|_| err(Code::SettingsBadFormat, &[]))?;
                net_changed = true;
            }
            "token" | "hf_token" => {
                s.hf_token = v.as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                net_changed = true;
            }
            "modelscope_token" => {
                s.modelscope_token = v.as_str().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
                net_changed = true;
            }
            "gateway_port" => {
                let n = v.as_u64().filter(|n| (1024..=65535).contains(n)).ok_or_else(|| err(Code::SettingsBadPort, &[]))?;
                s.gateway_port = n as u16;
            }
            // 0 is "Plinth's default"; a real value is checked where every settings file is checked (Settings::validate).
            "conversion_working_set_mib" => s.conversion_working_set_mib = mib(&v)?,
            "conversion_private_mib" => s.conversion_private_mib = mib(&v)?,
            "engine_ready_timeout_secs" => {
                let n = v.as_u64().unwrap_or(u64::MAX);
                if n != 0 && !(30..=86_400).contains(&n) {
                    return Err(err(Code::SettingsBadFormat, &[]));
                }
                s.engine_ready_timeout_secs = n as u32;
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
            // The engine a load starts with when the request or the model names none (the `/admin` page's engine picker
            // offers it). It is a preference, not a per-model binding: a model's own profile still decides.
            "default_engine" => {
                let id = v.as_str().unwrap_or("");
                if !plinth_engines::types::EngineId::ALL.iter().any(|e| e.as_str() == id) {
                    return Err(err(Code::SettingsBadFormat, &[]));
                }
                ui_patch.insert(k, v);
            }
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
            // The ordered mirrors (a URL or `{ manifest, package_base, label }`). Parsed and validated here, then stored
            // canonically so a hand-edited settings file and the UI agree on the shape.
            "update_sources" => {
                let sources = plinth_core::appupdate::trust::sources_from_json(&v).map_err(|_| err(Code::SettingsBadSources, &[]))?;
                for s in &sources {
                    if !super::urlcheck::https_or_loopback_http(&s.manifest_url) {
                        return Err(err(Code::SettingsBadSources, &[]));
                    }
                }
                let stored: Vec<Value> = sources
                    .iter()
                    .map(|s| json!({ "label": s.label, "manifest": s.manifest_url, "package_base": s.package_base }))
                    .collect();
                ui_patch.insert(k, Value::Array(stored));
            }
            // One package mirror applied to whichever source served the manifest. The explicit `<base>/<official url>`
            // shape; empty means "download from the GitHub release asset".
            "update_package_base" => {
                let b = v.as_str().unwrap_or("").trim();
                if b.is_empty() {
                    ui_patch.insert(k, json!(""));
                } else {
                    let normalized = plinth_core::appupdate::trust::parse_package_base(b).map_err(|_| err(Code::SettingsBadSources, &[]))?;
                    ui_patch.insert(k, json!(normalized));
                }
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
            "token_set" | "modelscope_token_set" | "source_plan" | "library_root_chosen" | "library_roots" | "library_roots_info"
            | "library_move" | "telemetry" | "data_dir" | "data_dir_env" | "app_control" => {}
            _ => {
                ui_patch.insert(k, v);
            }
        }
    }
    if source_changed && !source_given {
        s.smart_source = false;
        // A reordered or retyped list is the person's own choice from here on; a later check may suggest something
        // else, but it is never applied over this.
        s.network_source = plinth_runtime::netdiag::NetworkSource::Manual;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_settings_file_with_the_basalt_switch_still_loads_and_the_key_is_ignored() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("desktop-ui.json");
        std::fs::write(&p, r#"{"theme":"dark","experimental_basalt":true,"hf_update_check":false}"#).unwrap();
        let ui = load_ui(&p);
        assert_eq!(ui["theme"], "dark");
        assert_eq!(ui["hf_update_check"], false);
        assert!(ui.get("experimental_basalt").is_none(), "the switch key is dropped, not read: {ui}");
        // a file that does not hold a key still gets the default
        assert_eq!(ui["close_to_tray"], true);
        // and a settings file of the runtime crate (settings.json) ignores the key on its own: `Settings` has no such field
        // and serde's default is to ignore unknown keys, so an old file keeps loading. The desktop file is where it lived.
    }

    #[tokio::test]
    async fn smart_source_opt_in_preserves_order_and_manual_edits_turn_it_off() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));
        let before = get(&app).await;
        assert_eq!(before["smart_source"], false);
        assert!(set(&app, json!({ "smart_source": "true" })).await.is_err());
        let saved = set(&app, json!({ "smart_source": true })).await.unwrap();
        assert_eq!(saved["smart_source"], true);
        for key in ["source_plan", "source_order", "network_source", "proxy"] {
            assert_eq!(saved[key], before[key]);
        }
        let edited = set(&app, json!({ "endpoints": ["https://example.org"] })).await.unwrap();
        assert_eq!(edited["smart_source"], false);
        assert_eq!(edited["network_source"], "manual");
    }

    /// Issue #211: `set` stores `api` and answers with `get`, so `get` must return it. Without it the "no thinking by default"
    /// checkbox re-rendered unchecked after every save even though settings.json held `true`.
    #[tokio::test]
    async fn saving_the_api_thinking_switch_returns_it_and_a_later_read_keeps_it() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        // Answer the library question from the setting, so `get` does not probe this machine's hardware.
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));

        let saved = set(&app, json!({ "api": { "thinking_off_by_default": true } })).await.expect("the switch saves");
        assert_eq!(saved["api"]["thinking_off_by_default"], true, "the save's own answer carries the switch: {saved}");

        let read = get(&app).await;
        assert_eq!(read["api"]["thinking_off_by_default"], true, "a following read carries it too: {read}");

        // And the answer comes from what was written, not from a patched reply: the stored settings agree.
        let stored = app.store.load().expect("the saved file loads");
        assert!(stored.api.thinking_off_by_default);
    }

    /// The tutorial's record is additive (0.1.9): a later patch adds the flags it owns and never drops the model
    /// choice an earlier step saved. The UI sends only the patch, so this is the merge `settings::set` has to do.
    #[tokio::test]
    async fn tutorial_progress_is_additive_and_keeps_the_chosen_model() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(d.path().join("lib"));

        // A first run picked a model and stopped on the second screen.
        set(&app, json!({ "onboarding": { "choices": { "model": { "repo": "local/A", "file": "a.gguf" } }, "step": 1 } }))
            .await
            .expect("the first patch saves");
        let first = get(&app).await;
        assert_eq!(first["onboarding"]["choices"]["model"]["repo"], "local/A");

        // The new guide writes only its cursor and leaves legacy choices and progress intact.
        set(&app, json!({ "onboarding": { "skipped": true, "guide": "library" } }))
            .await
            .expect("the later patch saves");
        let later = get(&app).await;
        assert_eq!(later["onboarding"]["skipped"], true);
        assert_eq!(later["onboarding"]["step"], 1);
        assert_eq!(later["onboarding"]["guide"], "library");
        assert_eq!(later["onboarding"]["choices"]["model"]["file"], "a.gguf", "the choice survives the later patch: {later}");
    }
}
