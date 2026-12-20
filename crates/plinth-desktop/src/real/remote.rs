//! Remote access (release plan item 9): the switch, the keys, this PC's LAN addresses and the Windows Firewall.
//!
//! Off by default. Turning it on needs `confirm: true` (the UI shows who can reach the PC first), generates the access
//! key, and moves the gateway to `0.0.0.0` with `Gateway::rebind`: the listener and the keys change, the engine process
//! and the loaded model stay as they are. Only when `rebind` fails and no model is running or starting is the gateway built
//! again the old way (`restart_gateway`); with a model running the error is returned and nothing is stopped. Keys leave this
//! module only through `remote_keys`, never through logs, `settings_get` or the diagnostics zip.
use super::{
    engine,
    errors::{err, with_cause},
    state::{App, Slot},
};
use plinth_core::msg::{Code, Coded};
use plinth_engines::{
    gateway::{security::SecurityConfig, AdminActions, AdminFut, Gateway, GatewayConfig},
    host::EngineHost,
    net::{self, FirewallCommand},
    types::EngineId,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{net::{IpAddr, SocketAddr}, sync::{Arc, Mutex, Weak}};
use tauri::{AppHandle, State};

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

fn needs_confirm() -> String {
    err(Code::RemoteNeedsConfirm, &[])
}

/// The settings to run with at start. "Remote access is on" is accepted from the file only when it is confirmed: the record that
/// [`SettingsStore::save`] writes and flushes after a save of an enabled state worked, and withdraws before every save (see
/// [`SettingsStore::remote_confirmed`]). A file that says "on" without it (the save that turned it off failed and its withdrawal could
/// not be written either, the app ended in the middle of a change, the record is damaged, or this file comes from a version that
/// kept no record) starts closed, and the user turns remote access on again in that session. The closed settings are saved right
/// away when that works, so the file stops saying "on". Returns the settings and what was done, for the log.
pub(crate) fn settings_for_start(store: &plinth_runtime::SettingsStore, loaded: plinth_runtime::Settings) -> (plinth_runtime::Settings, Option<String>) {
    if !loaded.remote.enabled || store.remote_confirmed() {
        return (loaded, None);
    }
    let c = closed(&loaded);
    let note = match store.save(&c) {
        Ok(()) => "The settings said remote access was on, but nothing confirms it was saved that way. Remote access was closed at start and the file now says so; turn it on again if you want it".to_string(),
        Err(e) => format!("The settings said remote access was on, but nothing confirms it was saved that way, and the file cannot be written ({e}). Remote access stays closed for this run"),
    };
    (c, Some(note))
}

/// What the gateway should listen on, from the settings: the remote address when remote access is on and has a key,
/// otherwise this PC only.
pub fn gateway_config(s: &plinth_runtime::Settings) -> Result<GatewayConfig, String> {
    let api_thinking_off = s.api.thinking_off_by_default;
    if s.remote.enabled {
        GatewayConfig::from_settings(s)
            .map(|c| GatewayConfig { local_token: super::hub::local_token(), api_thinking_off, ..c })
            .map_err(|e| err(Code::SettingsInvalid, &[("detail", json!(e.to_string()))]))
    } else {
        Ok(GatewayConfig { listen: SocketAddr::new(IpAddr::from([127, 0, 0, 1]), s.gateway_port), local_token: super::hub::local_token(), api_thinking_off, ..GatewayConfig::default() })
    }
}

fn addr_json(a: &net::LanAddress) -> Value {
    json!({ "ip": a.ip.to_string(), "adapter": a.adapter, "description": a.description, "recommended": a.recommended(), "default_route": a.default_route, "virtual": a.likely_virtual, "link_local": a.link_local })
}

/// The admin page's URL for each address worth showing, plus this PC. The page is served by the gateway itself.
fn admin_urls(shown: &[&net::LanAddress], port: u16) -> Vec<String> {
    let mut v: Vec<String> = shown.iter().map(|a| format!("http://{}:{port}/admin", a.ip)).collect();
    v.push(format!("http://127.0.0.1:{port}/admin"));
    v
}

/// Who has used the gateway (IP, requests, last request), from the gateway's own registry.
async fn clients_of(app: &Arc<App>) -> Value {
    let g = app.slot.lock().await;
    match &*g {
        Slot::Host(h) => h.gateway.clients(),
        Slot::Pending(gw) => gw.clients(),
        _ => json!([]),
    }
}

/// Whether any build of `engine` is installed in `lib`. One list for every engine: `engine_build::installed_builds`
/// asks llama.cpp for its own builds, because the release record its installer writes is not the multi-part one the
/// other engines use. This used to dispatch here instead, and before that asked the generic list for every engine and
/// reported an installed llama.cpp as missing (issue #179).
fn engine_installed(lib: &plinth_engines::library::Library, engine: EngineId) -> bool {
    !plinth_engines::engine_build::installed_builds(lib, engine).is_empty()
}

/// The program settings the `/admin` page shows read-only: no key, token or password is ever part of it.
struct DesktopAdmin {
    app: Weak<App>,
    /// The app's own handle, for the engine jobs the page may start (they report progress to the window like the ones
    /// the window starts itself).
    handle: AppHandle,
    /// The newest engine update check this gateway has seen (one JSON entry per engine, as the window gets it). The page's
    /// settings view reads it; it is refreshed by an explicit `check` and never by a plain read (no network in a GET).
    checked: Mutex<Option<Value>>,
}

impl DesktopAdmin {
    /// The engines with their installed builds, plus what the last update check found (when there was one).
    fn engine_view(&self, app: &Arc<App>) -> Value {
        let s = app.settings();
        let lib = s.active_library.as_ref().map(|p| plinth_engines::library::Library::new(p));
        let checked = self.checked.lock().unwrap().clone();
        let entries = checked.as_ref().and_then(|v| v.get("engines")).and_then(Value::as_array).cloned().unwrap_or_default();
        let list: Vec<Value> = EngineId::ALL
            .iter()
            .map(|e| {
                let builds: Vec<Value> = lib
                    .as_ref()
                    .map(|l| {
                        plinth_engines::engine_build::installed_builds(l, *e)
                            .into_iter()
                            .enumerate()
                            // the active build is first (`installed_builds` puts the pointer's build there)
                            .map(|(i, b)| json!({ "version": b.build.version, "backend": b.build.backend.as_str(), "dir": b.root.display().to_string(), "current": i == 0 }))
                            .collect()
                    })
                    .unwrap_or_default();
                let found = entries.iter().find(|x| x["id"] == e.as_str());
                let latest = found.and_then(|f| f["latest_version"].as_str()).map(str::to_string);
                let can_update = found.and_then(|f| f["can_update"].as_bool()).unwrap_or(false);
                let why = found.and_then(|f| f["blocked"].as_str().or_else(|| f["problem"].as_str())).map(str::to_string);
                json!({
                    "id": e.as_str(),
                    "label": e.label(),
                    "installed": !builds.is_empty(),
                    "builds": builds,
                    "latest": latest,
                    "update_available": found.and_then(|f| f["update_available"].as_bool()).unwrap_or(false),
                    "can_update": can_update,
                    "why": why,
                })
            })
            .collect();
        Value::Array(list)
    }

    /// Everything the `/admin` page shows and may change, without a secret: the library, the engines with their builds,
    /// the proxy, the download sources, the update mode and (masked) whether a secret is set. The gateway masks again.
    fn settings_view(&self) -> Value {
        let Some(app) = self.app.upgrade() else { return Value::Null };
        let s = app.settings();
        let ui = app.ui.lock().unwrap().clone();
        let order = match s.source_order.as_str() {
            "modelscope_first" => "modelscope_first",
            "modelscope_only" => "modelscope_only",
            _ => "hf_first",
        };
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "library": {
                "active": s.active_library.as_ref().map(|p| p.display().to_string()),
                "known": s.library_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
            },
            "engines": self.engine_view(&app),
            "load_default": ui.get("default_engine").and_then(Value::as_str).unwrap_or("llama_cpp"),
            "proxy": s.proxy,
            "sources": {
                "order": order,
                "hf_endpoints": s.endpoints,
                "modelscope_endpoints": s.modelscope_endpoints,
                "github_mirrors": s.github_mirrors,
            },
            "updates": {
                "mode": if ui.get("update_mode").and_then(Value::as_str) == Some("remind") { "remind" } else { "auto" },
                "endpoint": ui.get("update_endpoint").and_then(Value::as_str).unwrap_or(""),
            },
            // Only whether one is set: the values never leave the settings store through this hook.
            "secrets": {
                "hf_token": { "set": s.hf_token.is_some() },
                "modelscope_token": { "set": s.modelscope_token.is_some() },
                "management_key": { "set": s.remote.management_key.is_some() },
                "access_key": { "set": s.remote.access_key.is_some() },
            },
            "language": s.language,
        })
    }

    /// The LAN switches and the port, which move the listener and the keys: the same rules the window's own switches
    /// follow (refuse first when turning off, rebind, save; a failed save closes the gateway).
    async fn apply_network(&self, app: &Arc<App>, lan: Option<&Value>, port: Option<u16>) -> Result<(), String> {
        let _gate = app.settings_gate.lock().await;
        let mut s = app.settings();
        let mut changed = false;
        if let Some(p) = port {
            if p != s.gateway_port {
                s.gateway_port = p;
                changed = true;
            }
        }
        if let Some(l) = lan {
            let enabled = l.get("enabled").and_then(Value::as_bool);
            let require_key = l.get("require_key").and_then(Value::as_bool);
            let management_remote = l.get("management_remote").and_then(Value::as_bool);
            if let Some(on) = enabled {
                if on != s.lan.enabled || require_key.is_some_and(|k| k != s.lan.require_key) {
                    if !on {
                        // refuse first, so no outcome leaves the gateway open for what was turned off
                        with_slot_gateway(&app.slot, |gw| gw.refuse_remote()).await;
                    }
                    s.enable_lan(on, require_key.unwrap_or(s.lan.require_key)).map_err(|e| super::errors::from_runtime(&e).plain())?;
                    changed = true;
                }
            } else if let Some(k) = require_key {
                if s.lan.enabled && k != s.lan.require_key {
                    s.enable_lan(true, k).map_err(|e| super::errors::from_runtime(&e).plain())?;
                    changed = true;
                }
            }
            if let Some(m) = management_remote {
                if m != s.remote.management_remote {
                    s.remote.management_remote = m;
                    s.remote.ensure_keys().map_err(|e| super::errors::from_runtime(&e).plain())?;
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(());
        }
        // The keys and the address take effect together; a running model is kept. If that cannot be done, nothing is saved
        // and the page shows why (the settings on disk are unchanged, so the app restarts the way it was).
        apply_remote(app, &self.handle, &s).await?;
        if let Err(f) = save_or_close(&app.store, &app.settings, &app.slot, s).await {
            return Err(save_failed(f));
        }
        Ok(())
    }
}

impl AdminActions for DesktopAdmin {
    fn chat_context(&self, alias: &str) -> Option<u32> {
        let app = self.app.upgrade()?;
        let i = app.instance.lock().unwrap();
        (i.state == "running" && i.alias == alias && i.ctx > 0).then_some(i.ctx)
    }

    fn program_settings(&self) -> Value {
        let Some(app) = self.app.upgrade() else { return Value::Null };
        let s = app.settings();
        let lib = s.active_library.as_ref().map(|p| plinth_engines::library::Library::new(p));
        let engines: Vec<Value> = EngineId::ALL
            .iter()
            .map(|e| {
                json!({
                    "id": e.as_str(),
                    "label": e.label(),
                    "installed": lib.as_ref().is_some_and(|l| engine_installed(l, *e)),
                })
            })
            .collect();
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "library": s.active_library.as_ref().map(|p| p.display().to_string()),
            "engines": engines,
            "proxy": s.proxy,
            "port": s.gateway_port,
            "update_mode": app.ui.lock().unwrap().get("update_mode").cloned().unwrap_or(Value::Null),
            // The update check lives in the app's own updater; the page shows the version and does not start one.
            "update_check": "in_app",
        })
    }

    fn settings(&self) -> Value {
        self.settings_view()
    }

    fn set_settings<'a>(&'a self, patch: Value) -> AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async move {
            let app = self.app.upgrade().ok_or_else(|| "the Plinth app is not running".to_string())?;
            // The flat patch the app's own settings screen writes. The gateway has already checked the shapes; the app
            // checks them again with its own rules (`Settings::validate` at save time).
            let mut flat = serde_json::Map::new();
            if let Some(v) = patch.pointer("/library/active").and_then(Value::as_str) {
                flat.insert("library_root".into(), json!(v));
            }
            if let Some(v) = patch.pointer("/engines/load_default").and_then(Value::as_str) {
                if !plinth_engines::types::EngineId::ALL.iter().any(|e| e.as_str() == v) {
                    return Err("that is not an engine Plinth knows".to_string());
                }
                flat.insert("default_engine".into(), json!(v));
            }
            if let Some(v) = patch.pointer("/network/proxy") {
                flat.insert("proxy".into(), v.clone());
            }
            if let Some(v) = patch.pointer("/sources/hf_endpoints") {
                flat.insert("endpoints".into(), v.clone());
            }
            if let Some(v) = patch.pointer("/sources/modelscope_endpoints") {
                flat.insert("modelscope_endpoints".into(), v.clone());
            }
            if let Some(v) = patch.pointer("/sources/github_mirrors") {
                flat.insert("github_mirrors".into(), v.clone());
            }
            if let Some(v) = patch.pointer("/sources/order").and_then(Value::as_str) {
                // the settings crate's own spelling; the page uses the shorter one
                let order = match v {
                    "modelscope_first" | "modelscope_only" => v,
                    _ => "huggingface_first",
                };
                flat.insert("source_order".into(), json!(order));
            }
            if let Some(v) = patch.pointer("/updates/mode") {
                flat.insert("update_mode".into(), v.clone());
            }
            if let Some(v) = patch.pointer("/updates/endpoint") {
                flat.insert("update_endpoint".into(), v.clone());
            }
            if let Some(v) = patch.pointer("/secrets/hf_token") {
                flat.insert("token".into(), v.clone());
            }
            if let Some(v) = patch.pointer("/secrets/modelscope_token") {
                flat.insert("modelscope_token".into(), v.clone());
            }
            if let Some(v) = patch.pointer("/language") {
                flat.insert("language".into(), v.clone());
            }
            if !flat.is_empty() {
                super::settings::set(&app, Value::Object(flat)).await?;
            }
            // Validate both roles against the previous pair before publishing either change.
            let management = patch.pointer("/secrets/management_key").and_then(Value::as_str);
            let access = patch.pointer("/secrets/access_key").and_then(Value::as_str);
            if management.is_some() || access.is_some() {
                let _gate = app.settings_gate.lock().await;
                let mut s = app.settings();
                let old = s.remote.clone();
                if let Some(key) = management {
                    s.remote.set_management_key(key).map_err(|e| super::errors::from_runtime(&e).plain())?;
                    if old.management_key == s.remote.management_key {
                        return Err("choose a different management key".into());
                    }
                }
                if let Some(key) = access {
                    if old.management_key.as_deref() == Some(key.trim()) {
                        return Err("the access key must differ from the previous management key".into());
                    }
                    s.remote.set_access_key(key).map_err(|e| super::errors::from_runtime(&e).plain())?;
                }
                if old.management_key != s.remote.management_key || old.access_key != s.remote.access_key {
                    apply_security(&app, s).await?;
                }
            }
            let port = patch.pointer("/lan/port").and_then(Value::as_u64).map(|p| p as u16);
            self.apply_network(&app, patch.get("lan"), port).await?;
            Ok(self.settings_view())
        })
    }

    fn engines(&self) -> Value {
        match self.app.upgrade() {
            Some(app) => self.engine_view(&app),
            None => Value::Null,
        }
    }

    fn engine_action<'a>(&'a self, id: &'a str, action: &'a str, confirm: bool) -> AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async move {
            let app = self.app.upgrade().ok_or_else(|| "the Plinth app is not running".to_string())?;
            let engine = super::engupd::parse_engine(id).map_err(|e| e.plain())?;
            match action {
                "check" => {
                    let v = super::engupd::check_all(&app, true).await?;
                    *self.checked.lock().unwrap() = Some(v);
                    Ok(json!({ "checked": true, "engines": self.engine_view(&app) }))
                }
                "update" | "rollback" => {
                    // A page that says "yes" confirms whatever runs now; nothing running needs no confirmation. The
                    // host checks the generation under its lock again before it stops anything.
                    let generation = if confirm { super::engupd::current_generation(&app, engine).await } else { None };
                    if action == "update" {
                        let task = super::engupd::start_update(app.clone(), self.handle.clone(), engine, generation).await?;
                        Ok(json!({ "queued": true, "task": task, "engine": id, "action": action }))
                    } else {
                        let result = super::engupd::start_rollback(app.clone(), self.handle.clone(), engine, generation).await?;
                        Ok(json!({ "queued": true, "engine": id, "action": action, "result": result }))
                    }
                }
                _ => Err("the action must be check, update or rollback".to_string()),
            }
        })
    }

    fn set_lan<'a>(&'a self, enabled: bool, require_key: bool) -> AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async move {
            let app = self.app.upgrade().ok_or_else(|| "the Plinth app is not running".to_string())?;
            let _gate = app.settings_gate.lock().await;
            let mut s = app.settings();
            let unchanged = enabled == s.lan.enabled && (!enabled || require_key == s.lan.require_key);
            if unchanged {
                return Ok(lan_json(&s));
            }
            s.enable_lan(enabled, require_key).map_err(|e| super::errors::from_runtime(&e).plain())?;
            if !enabled {
                // refuse first, so no outcome leaves the gateway open for what was turned off
                with_slot_gateway(&app.slot, |gw| gw.refuse_remote()).await;
            }
            rebind_gateway(&app, &s).await?;
            if let Err(f) = save_or_close(&app.store, &app.settings, &app.slot, s.clone()).await {
                return Err(save_failed(f));
            }
            Ok(lan_json(&s))
        })
    }
}

fn lan_json(s: &plinth_runtime::Settings) -> Value {
    json!({
        "lan": { "enabled": s.lan.enabled, "require_key": s.lan.enabled && s.lan.require_key },
        "saved": true,
    })
}

/// The `/admin` page's hook into this app. Attached to every gateway the app opens.
pub(crate) fn desktop_admin(app: &Arc<App>, handle: &AppHandle) -> Arc<dyn AdminActions> {
    Arc::new(DesktopAdmin { app: Arc::downgrade(app), handle: handle.clone(), checked: Mutex::new(None) })
}

/// Everything the settings page shows, without a key.
pub async fn status(app: &Arc<App>) -> Value {
    let s = app.settings();
    let r = &s.remote;
    let port = s.gateway_port;
    let addrs = tokio::task::spawn_blocking(net::lan_ipv4_addresses).await.unwrap_or_default();
    // (address, the engine host is up, the accept loop runs, other devices are being refused)
    let (bound, host_up, listening, refused) = {
        let g = app.slot.lock().await;
        match &*g {
            Slot::Host(h) => (Some(h.gateway.addr().to_string()), true, h.gateway.is_listening(), h.gateway.remote_refused()),
            Slot::Pending(gw) => (Some(gw.addr().to_string()), false, gw.is_listening(), gw.remote_refused()),
            _ => (None, false, false, false),
        }
    };
    // The addresses the gateway accepts as private LAN sources: a Tailscale/CGNAT or VPN benchmark address is refused
    // there, so it is not offered as a URL either.
    let shown: Vec<&net::LanAddress> = addrs.iter().filter(|a| a.recommended()).filter(|a| plinth_engines::gateway::security::is_private_lan(IpAddr::V4(a.ip))).collect();
    let urls: Vec<String> = net::base_urls(&shown.iter().map(|a| (*a).clone()).collect::<Vec<_>>(), port);
    json!({
        "enabled": r.enabled,
        "management_remote": r.management_remote && r.enabled,
        "listen": r.listen,
        "port": port,
        "bound": bound,
        // What is really reachable: true only when the gateway listens beyond this PC and does not refuse other devices. It can
        // differ from `enabled` when a change could not be saved, or the gateway could not be moved, and it was closed.
        "live_remote": listening && !refused && bound.as_deref().and_then(|b| b.parse::<SocketAddr>().ok()).is_some_and(|a| !a.ip().is_loopback()),
        // The accept loop is running at all (false: the unified API is closed until the next successful switch or restart).
        "listening": listening,
        "remote_refused": refused,
        // Remote access comes back after a restart only when "on" is confirmed in the settings folder. False while it is on means
        // the confirmation could not be written: it works for this session and has to be turned on again after a restart.
        "survives_restart": r.enabled && app.store.remote_confirmed(),
        "host_up": host_up,
        "has_access_key": r.access_key.is_some(),
        "has_management_key": r.management_key.is_some(),
        "addresses": addrs.iter().map(addr_json).collect::<Vec<_>>(),
        "urls": urls,
        "loopback_url": format!("http://127.0.0.1:{port}/v1"),
        // 0.1.7: the LAN mode, its key switch, the admin page and who has connected.
        "lan": { "enabled": r.enabled, "require_key": r.enabled && s.lan.require_key },
        "admin_urls": admin_urls(&shown, port),
        "admin_url": admin_urls(&shown, port).first().cloned().unwrap_or_else(|| format!("http://127.0.0.1:{port}/admin")),
        "clients": clients_of(app).await,
    })
}

#[tauri::command]
pub async fn remote_status(app: A<'_>) -> R<Value> {
    Ok(status(app.inner()).await)
}

/// The keys, on request. Only while remote access is on.
#[tauri::command]
pub fn remote_keys(app: A<'_>) -> R<Value> {
    let s = app.settings();
    if !s.remote.enabled {
        return Ok(json!({ "access_key": null, "management_key": null }));
    }
    Ok(json!({ "access_key": s.remote.access_key, "management_key": if s.remote.management_remote { s.remote.management_key.clone() } else { None } }))
}

fn with_gateway<T>(slot: &Slot, f: impl FnOnce(&Gateway) -> T) -> Option<T> {
    match slot {
        Slot::Host(h) => Some(f(&h.gateway)),
        Slot::Pending(g) => Some(f(g)),
        _ => None,
    }
}

/// The settings of a gateway that is closed: this PC only, no remote management. Keys stay (they are not exposed).
pub(crate) fn closed(s: &plinth_runtime::Settings) -> plinth_runtime::Settings {
    let mut c = s.clone();
    c.lan.enabled = false;
    c.lan.require_key = false;
    c.remote.enabled = false;
    c.remote.management_remote = false;
    c.remote.listen = plinth_runtime::settings::DEFAULT_REMOTE_LISTEN.into();
    c
}

/// Runs `f` on the gateway if there is one (the engine host's or the one waiting for it).
pub(crate) async fn with_slot_gateway(slot: &tokio::sync::Mutex<Slot>, f: impl FnOnce(&Gateway)) {
    let g = slot.lock().await;
    let _ = with_gateway(&g, f);
}

/// Saves `s` and publishes it as the current settings. If the save fails, in this order: every request from another device
/// is refused at once, the gateway is moved back to this PC only, and when that move fails too the gateway is closed (it
/// never returns to the remote address it had). The published settings say "closed" in every case, so the page shows what is
/// really reachable. The save withdraws the record that confirms "remote access is on" before it writes and gives it back only
/// after a good write of an enabled state, so a failed save also decides the next start: the file may still say "on", and the start
/// then finds no confirmation and starts closed (see [`settings_for_start`]). The caller holds `App::settings_gate` from reading the settings until this returns. `Err`
/// carries the save error and whether closing worked.
pub(crate) async fn save_or_close(
    store: &plinth_runtime::SettingsStore,
    published: &std::sync::Mutex<plinth_runtime::Settings>,
    slot: &tokio::sync::Mutex<Slot>,
    s: plinth_runtime::Settings,
) -> Result<(), (plinth_runtime::Error, Result<(), String>)> {
    super::diag::track_secrets(&s);
    // If the withdrawal of the confirmation cannot be written down, the save counts as failed (it does not go ahead).
    match store.save(&s) {
        Ok(()) => {
            *published.lock().unwrap() = s;
            Ok(())
        }
        Err(e) => {
            let closing = close_after_save_failure(published, slot, &s).await;
            Err((e, closing))
        }
    }
}

async fn close_after_save_failure(
    published: &std::sync::Mutex<plinth_runtime::Settings>,
    slot: &tokio::sync::Mutex<Slot>,
    s: &plinth_runtime::Settings,
) -> Result<(), String> {
    with_slot_gateway(slot, |gw| gw.refuse_remote()).await;
    let mut c = closed(s);
    // A rejected key must not become active on a later re-enable.
    {
        let old = published.lock().unwrap();
        c.remote.management_key.clone_from(&old.remote.management_key);
        c.remote.access_key.clone_from(&old.remote.access_key);
    }
    let closing = rebind_slot(slot, &c).await.map(|_| ());
    if closing.is_err() {
        with_slot_gateway(slot, |gw| gw.close_listener()).await;
    }
    *published.lock().unwrap() = c;
    closing
}

/// The text of a failed [`save_or_close`].
fn save_failed((e, closing): (plinth_runtime::Error, Result<(), String>)) -> String {
    let base = super::errors::from_runtime(&e).plain();
    match closing {
        Ok(()) => base,
        Err(why) => format!("{base} ({why})"),
    }
}

/// Validate before saving. Hold the slot until publication so a rejected key never
/// has a window of authority and a replacement gateway cannot miss the rotation.
async fn apply_security(app: &Arc<App>, s: plinth_runtime::Settings) -> R<()> {
    persist_security(&app.store, &app.settings, &app.slot, s).await
}

async fn persist_security(
    store: &plinth_runtime::SettingsStore,
    published: &std::sync::Mutex<plinth_runtime::Settings>,
    slot: &tokio::sync::Mutex<Slot>,
    s: plinth_runtime::Settings,
) -> R<()> {
    let sec = SecurityConfig::from_settings(&s).map_err(|e| err(Code::SettingsInvalid, &[("detail", json!(e.to_string()))]))?;
    super::diag::track_secrets(&s);
    let guard = slot.lock().await;
    let gw = match &*guard {
        Slot::Host(h) => &h.gateway,
        Slot::Pending(g) => g,
        _ => return Err(err(Code::RemoteGatewayDown, &[])),
    };
    if !sec.remote && !gw.addr().ip().is_loopback() {
        return Err(err(Code::RemoteGatewayDown, &[]));
    }
    if let Err(e) = store.save(&s) {
        drop(guard);
        let closing = close_after_save_failure(published, slot, &s).await;
        return Err(save_failed((e, closing)));
    }
    if gw.set_security(sec).is_err() {
        let previous = published.lock().unwrap().clone();
        let rollback = store.save(&previous);
        drop(guard);
        let closing = close_after_save_failure(published, slot, &previous).await;
        if let Err(e) = rollback {
            return Err(save_failed((e, closing)));
        }
        return Err(err(Code::RemoteGatewayDown, &[]));
    }
    *published.lock().unwrap() = s;
    Ok(())
}

/// Builds the engine host (and with it the metrics sampler) again around a gateway that was just started.
async fn host_again(app: &Arc<App>, handle: &AppHandle) {
    if app.settings().active_library.is_some() {
        let root = app.library_root().await;
        let _ = engine::ensure_host(app, handle, &root).await;
    }
}

/// Stops the gateway, starts another one with `s`'s address and keys, and puts the engine host back around it. A
/// running model is stopped first (the engine host that owns it goes away with the old gateway). If the new gateway
/// cannot be bound, the old settings' gateway is started again and the reason is returned.
async fn restart_gateway(app: &Arc<App>, handle: &AppHandle, s: &plinth_runtime::Settings) -> R<()> {
    let st = app.instance.lock().unwrap().state;
    if st == "starting" || st == "stopping" {
        return Err(err(Code::RemoteModelBusy, &[]));
    }
    if st == "running" || st == "error" {
        let _ = engine::stop_instance(app, handle).await;
    }
    let want = gateway_config(s)?;
    {
        let mut g = app.slot.lock().await;
        match std::mem::replace(&mut *g, Slot::Empty) {
            Slot::Host(h) => match Arc::try_unwrap(h) {
                Ok(host) => {
                    let _ = host.stop().await;
                    host.metrics.shutdown();
                    let EngineHost { gateway, .. } = host;
                    gateway.shutdown().await;
                }
                Err(h) => {
                    *g = Slot::Host(h);
                    return Err(err(Code::RemoteEngineBusy, &[]));
                }
            },
            Slot::Pending(gw) => gw.shutdown().await,
            other => *g = other,
        }
        // Windows frees the port a moment after the listener is dropped.
        let mut last = None;
        for _ in 0..10 {
            match Gateway::start(want.clone()).await {
                Ok(gw) => {
                    gw.set_admin_actions(Some(desktop_admin(app, handle)));
                    app.gateway_is_live(gw.addr());
                    *g = Slot::Pending(gw);
                    last = None;
                    break;
                }
                Err(e) => {
                    last = Some(e.to_string());
                    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                }
            }
        }
        if let Some(why) = last {
            // Back to this PC only, never to a remote address the old settings had: the change that failed may be a
            // switch off, and a gateway that cannot be moved must not come back open to the network.
            let back = gateway_config(&closed(&app.settings())).unwrap_or_default();
            *g = match Gateway::start(back).await {
                Ok(gw) => {
                    gw.set_admin_actions(Some(desktop_admin(app, handle)));
                    app.gateway_is_live(gw.addr());
                    Slot::Pending(gw)
                }
                Err(_) => {
                    app.gateway_is_down();
                    *app.gateway_error.lock().unwrap() = Some(Coded::new(Code::GatewayOpenFailed).with("detail", json!(why.clone())));
                    Slot::Failed
                }
            };
            drop(g);
            host_again(app, handle).await;
            let port = s.gateway_port;
            return Err(bind_error(&why, port));
        }
    }
    host_again(app, handle).await;
    Ok(())
}

/// A bind failure as a code: the port is taken, or something else.
fn bind_error(why: &str, port: u16) -> String {
    if why.contains("10048") || why.to_ascii_lowercase().contains("in use") || why.contains("another program") || why.contains("Only one usage") {
        err(Code::RemotePortTaken, &[("port", json!(port))])
    } else {
        err(Code::RemoteOpenFailed, &[("detail", json!(why))])
    }
}

/// Moves the running gateway to the address and keys of `s`. The engine process is not touched. The published
/// address follows the listener, so the page and the app's own requests use the port the gateway really bound.
async fn rebind_gateway(app: &Arc<App>, s: &plinth_runtime::Settings) -> R<()> {
    let addr = rebind_slot(&app.slot, s).await?;
    app.gateway_is_live(addr);
    Ok(())
}

async fn rebind_slot(slot: &tokio::sync::Mutex<Slot>, s: &plinth_runtime::Settings) -> R<SocketAddr> {
    let want = gateway_config(s)?;
    let g = slot.lock().await;
    let res = match &*g {
        Slot::Host(h) => h.gateway.rebind(want.listen, want.security.clone()).await,
        Slot::Pending(gw) => gw.rebind(want.listen, want.security.clone()).await,
        _ => return Err(err(Code::RemoteGatewayNotOpen, &[])),
    };
    res.map_err(|e| bind_error(&e.to_string(), s.gateway_port))
}

/// Switches remote access on or off for the running app. A loaded model keeps running. If the rebind fails and nothing is
/// running, the gateway is built again the old way; if a model is running, the error is returned and nothing is stopped.
async fn apply_remote(app: &Arc<App>, handle: &AppHandle, s: &plinth_runtime::Settings) -> R<()> {
    let why = match rebind_gateway(app, s).await {
        Ok(()) => return Ok(()),
        Err(why) => why,
    };
    let st = app.instance.lock().unwrap().state;
    if matches!(st, "running" | "starting" | "stopping") {
        app.log(handle, "warn", "gateway", format!("Could not switch remote access: {why}. The model was not stopped"));
        return Err(with_cause(Code::RemoteModelKept, &why));
    }
    app.log(handle, "warn", "gateway", format!("Switching in place did not work ({why}). Opening the unified API again"));
    restart_gateway(app, handle, s).await
}
#[derive(Deserialize)]
pub struct ConfirmReq {
    #[serde(default)]
    confirm: bool,
}

/// Turn remote access on: generate the key the first time, open the gateway to the local network.
#[tauri::command]
pub async fn remote_enable(handle: AppHandle, app: A<'_>, req: ConfirmReq) -> R<Value> {
    if !req.confirm {
        return Err(needs_confirm());
    }
    let app = app.inner();
    let gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    if s.remote.enabled {
        drop(gate);
        return Ok(status(app).await);
    }
    // 0.1.7 owner decision: the LAN switch opens the gateway to private LAN addresses with no key. "Require a key" is
    // the separate switch (remote_lan_key); the access key is still there so turning it on needs no extra step.
    s.enable_lan(true, false).map_err(|e| super::errors::from_runtime(&e).plain())?;
    if s.remote.access_key.is_none() {
        if let Ok(k) = plinth_runtime::settings::generate_access_key() {
            s.remote.access_key = Some(k);
        }
    }
    let generated = false;
    apply_remote(app, &handle, &s).await?;
    if let Err(f) = save_or_close(&app.store, &app.settings, &app.slot, s).await {
        app.log(&handle, "error", "gateway", "The remote-access setting could not be saved, so the unified API was closed to this computer only");
        return Err(save_failed(f));
    }
    drop(gate);
    app.log(&handle, "warn", "gateway", "LAN access is on without a key: devices on the local network can use the unified API and the admin page");
    if !app.store.remote_confirmed() {
        app.log(&handle, "warn", "gateway", "Remote access is on for this session, but the confirmation could not be written to the settings folder, so it will be off after a restart");
    }
    let mut out = status(app).await;
    out["key_generated"] = json!(generated);
    Ok(out)
}

/// Turn remote access off: this PC only again. Remote management goes off with it.
#[tauri::command]
pub async fn remote_disable(handle: AppHandle, app: A<'_>) -> R<Value> {
    let app = app.inner();
    let gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    if !s.remote.enabled {
        drop(gate);
        return Ok(status(app).await);
    }
    s.enable_lan(false, false).map_err(|e| super::errors::from_runtime(&e).plain())?;
    // The revoke comes first and does not depend on anything else working: other devices are refused from now on, then the off
    // state is written down (on failure `save_or_close` also moves the gateway or closes it), and only then is the gateway moved.
    // A failed move keeps the refusal, so no outcome leaves the gateway open for what the user turned off.
    with_slot_gateway(&app.slot, |gw| gw.refuse_remote()).await;
    if let Err(f) = save_or_close(&app.store, &app.settings, &app.slot, s.clone()).await {
        app.log(&handle, "error", "gateway", "The remote-access setting could not be saved. Other devices are refused and the unified API is closed to this computer only; the next start also starts closed");
        return Err(save_failed(f));
    }
    if let Err(why) = apply_remote(app, &handle, &s).await {
        app.log(&handle, "warn", "gateway", "Remote access is off in the settings, but the gateway could not be moved to this computer only. Other devices stay refused");
        return Err(why);
    }
    drop(gate);
    app.log(&handle, "info", "gateway", "Remote access is off: the unified API is open to this computer only");
    Ok(status(app).await)
}

#[derive(Deserialize)]
pub struct LanKeyReq {
    enabled: bool,
    #[serde(default)]
    confirm: bool,
}

/// The "require a key" switch of the LAN mode. Turning it off (admitting the LAN with no key) is the risky direction and
/// needs a confirmation, like the LAN switch itself.
#[tauri::command]
pub async fn remote_lan_key(handle: AppHandle, app: A<'_>, req: LanKeyReq) -> R<Value> {
    let app = app.inner();
    if !req.enabled && !req.confirm {
        return Err(needs_confirm());
    }
    let gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    if !s.remote.enabled {
        drop(gate);
        return Err(err(Code::RemoteTurnOnFirst, &[]));
    }
    if s.lan.require_key == req.enabled {
        drop(gate);
        return Ok(status(app).await);
    }
    s.enable_lan(true, req.enabled).map_err(|e| super::errors::from_runtime(&e).plain())?;
    apply_security(app, s.clone()).await?;
    if let Err(f) = save_or_close(&app.store, &app.settings, &app.slot, s.clone()).await {
        app.log(&handle, "error", "gateway", "The key switch could not be saved, so the unified API was closed to this computer only");
        return Err(save_failed(f));
    }
    drop(gate);
    if req.enabled {
        app.log(&handle, "info", "gateway", "The LAN mode now requires a key: chat clients use the access key, the management API the management key");
    } else {
        app.log(&handle, "warn", "gateway", "The LAN mode no longer requires a key: anyone on the local network can use the gateway");
    }
    Ok(status(app).await)
}

#[derive(Deserialize)]
pub struct MgmtReq {
    enabled: bool,
    #[serde(default)]
    confirm: bool,
}

/// Remote management (load, switch and stop models from another device) has its own switch and its own key.
#[tauri::command]
pub async fn remote_management(handle: AppHandle, app: A<'_>, req: MgmtReq) -> R<Value> {
    let app = app.inner();
    let gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    if !s.remote.enabled {
        return Err(err(Code::RemoteTurnOnFirst, &[]));
    }
    if req.enabled && !req.confirm {
        return Err(needs_confirm());
    }
    s.remote.management_remote = req.enabled;
    s.remote.ensure_keys().map_err(|e| super::errors::from_runtime(&e).plain())?;
    apply_security(app, s).await?;
    drop(gate);
    app.log(&handle, "info", "gateway", if req.enabled { "Other devices may now load, switch and stop models" } else { "Model management from other devices is off" });
    Ok(status(app).await)
}

#[derive(Deserialize)]
pub struct AccessKeyReq {
    /// The key the person typed. Never logged, never echoed in an error.
    key: String,
    #[serde(default)]
    confirm: bool,
}

/// Replaces the LAN access key with one the person typed (0.1.9). Saving takes effect at once and the old key stops
/// working before this returns: settings are persisted before publishing the key and revoking admin sessions.
/// A device that used the old key gets 401 on its next request and
/// has to be given the new one; there is no overlap window. `confirm: true` is required, like every other key change.
#[tauri::command]
pub async fn remote_set_access_key(handle: AppHandle, app: A<'_>, req: AccessKeyReq) -> R<Value> {
    if !req.confirm {
        return Err(needs_confirm());
    }
    let app = app.inner();
    let gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    s.remote.set_access_key(&req.key).map_err(|e| super::errors::from_runtime(&e).plain())?;
    apply_security(app, s).await?;
    drop(gate);
    app.log(&handle, "info", "gateway", "The access key was replaced with a custom key: the old key stopped working and devices must enter the new one");
    Ok(status(app).await)
}

#[tauri::command]
pub async fn remote_set_management_key(app: A<'_>, req: AccessKeyReq) -> R<Value> {
    if !req.confirm {
        return Err(needs_confirm());
    }
    let app = app.inner();
    let gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    if !s.remote.enabled || !s.remote.management_remote {
        return Err(err(Code::RemoteMgmtTurnOnFirst, &[]));
    }
    let old = s.remote.management_key.clone();
    s.remote.set_management_key(&req.key).map_err(|e| super::errors::from_runtime(&e).plain())?;
    if old == s.remote.management_key {
        return Err(err(Code::SettingsInvalid, &[("detail", json!("choose a different management key"))]));
    }
    apply_security(app, s).await?;
    drop(gate);
    Ok(status(app).await)
}

#[derive(Deserialize)]
pub struct RotateReq {
    /// `access` or `management`
    which: String,
    #[serde(default)]
    confirm: bool,
}

#[tauri::command]
pub async fn remote_regenerate(handle: AppHandle, app: A<'_>, req: RotateReq) -> R<Value> {
    if !req.confirm {
        return Err(needs_confirm());
    }
    let app = app.inner();
    let gate = app.settings_gate.lock().await;
    let mut s = app.settings();
    if !s.remote.enabled {
        return Err(err(Code::RemoteTurnOnFirst, &[]));
    }
    match req.which.as_str() {
        "access" => {
            s.remote.rotate_access_key().map_err(|e| super::errors::from_runtime(&e).plain())?;
        }
        "management" => {
            if !s.remote.management_remote {
                return Err(err(Code::RemoteMgmtTurnOnFirst, &[]));
            }
            s.remote.rotate_management_key().map_err(|e| super::errors::from_runtime(&e).plain())?;
        }
        _ => return Err(err(Code::RemoteUnknownKey, &[])),
    }
    apply_security(app, s).await?;
    drop(gate);
    app.log(&handle, "info", "gateway", if req.which == "access" { "The access key was regenerated and the old one stopped working" } else { "The management key was regenerated and the old one stopped working" });
    Ok(status(app).await)
}

// ---------------------------------------------------------------------------------------------
// Windows Firewall

fn exe() -> Option<std::path::PathBuf> {
    std::env::current_exe().ok()
}

fn firewall_json(f: &net::FirewallStatus) -> Value {
    json!({
        "checked": f.checked,
        "rule_exists": f.rule_exists,
        "port": f.port,
        "rules": f.matching_rules.iter().map(|r| json!({ "name": r.name, "profile": r.profile })).collect::<Vec<_>>(),
        "command": f.add_rule.command_line,
        "rule_name": f.add_rule.rule_name,
    })
}

/// Reads the firewall (read only, a second or two).
#[tauri::command]
pub async fn firewall_check(app: A<'_>) -> R<Value> {
    let port = app.settings().gateway_port;
    let f = tokio::task::spawn_blocking(move || net::check_firewall(port, exe().as_deref())).await.map_err(|e| e.to_string())?;
    Ok(firewall_json(&f))
}

/// The one-line argument string netsh gets: the command line without the program name.
fn netsh_arguments(c: &FirewallCommand) -> String {
    c.command_line.strip_prefix("netsh ").unwrap_or(&c.command_line).to_string()
}

/// PowerShell that runs `netsh` elevated (Windows asks for permission) and ends with netsh's exit code.
fn elevated_script(c: &FirewallCommand) -> String {
    let args = netsh_arguments(c).replace('\'', "''");
    format!("$ErrorActionPreference='Stop'; try {{ $p = Start-Process -FilePath 'netsh' -ArgumentList '{args}' -Verb RunAs -WindowStyle Hidden -Wait -PassThru; exit $p.ExitCode }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1223 }}")
}

/// Adds the firewall rule for the gateway port. Asks Windows for administrator permission (the UAC prompt); the UI shows
/// the exact command and asks once more before this runs.
#[tauri::command]
pub async fn firewall_open(handle: AppHandle, app: A<'_>, req: ConfirmReq) -> R<Value> {
    if !req.confirm {
        return Err(needs_confirm());
    }
    let app = app.inner();
    let port = app.settings().gateway_port;
    let cmd = net::firewall_add_rule_command(port, net::FirewallProfile::Private, exe().as_deref());
    let script = elevated_script(&cmd);
    app.log(&handle, "info", "gateway", format!("Asking for administrator rights to add a firewall rule: {}", cmd.command_line));
    let out = tokio::task::spawn_blocking(move || {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            plinth_runtime::dialogs::no_system_error_dialogs();
            std::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script]).creation_flags(0x0800_0000).output()
        }
        #[cfg(not(windows))]
        {
            let _ = script;
            Err::<std::process::Output, _>(std::io::Error::other("only on Windows"))
        }
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| err(Code::FirewallRunFailed, &[("detail", json!(e.to_string()))]))?;
    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        app.log(&handle, "warn", "gateway", format!("The firewall rule was not added (exit code {code})"));
        return Err(if code == 1223 { err(Code::FirewallNoAdmin, &[]) } else { err(Code::FirewallNetshFailed, &[("code", json!(code))]) });
    }
    app.log(&handle, "info", "gateway", "The firewall rule was added (open only to the local subnet on private networks)");
    let p = port;
    let f = tokio::task::spawn_blocking(move || net::check_firewall(p, exe().as_deref())).await.map_err(|e| e.to_string())?;
    Ok(firewall_json(&f))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Wide-bind tests listen on all adapters; Windows Firewall asks once per test executable path, so they are opt-in.
    fn wide_bind() -> Option<()> {
        if std::env::var("PLINTH_TEST_WIDE_BIND").ok().as_deref() == Some("1") {
            return Some(());
        }
        eprintln!("skipped: set PLINTH_TEST_WIDE_BIND=1 (binds all adapters, Windows Firewall will ask)");
        None
    }

    #[test]
    fn the_elevated_command_is_exactly_the_built_netsh_command() {
        let c = net::firewall_add_rule_command(17870, net::FirewallProfile::Private, Some(std::path::Path::new(r"D:\a b\it's\plinth.exe")));
        let args = netsh_arguments(&c);
        assert!(args.starts_with("advfirewall firewall add rule name=\"Plinth gateway TCP 17870\""), "{args}");
        assert!(args.contains("localport=17870 profile=private remoteip=localsubnet program=\"D:\\a b\\it's\\plinth.exe\""), "{args}");
        let s = elevated_script(&c);
        assert!(s.contains("-Verb RunAs") && s.contains("it''s"), "{s}");
    }

    #[tokio::test]
    async fn rebind_turns_remote_on_and_off_on_the_same_gateway() {
        let gw = Gateway::start(GatewayConfig { listen: SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 0), ..GatewayConfig::default() }).await.unwrap();
        let mut s = plinth_runtime::Settings::default();
        s.enable_remote(Some(IpAddr::from([0, 0, 0, 0]))).unwrap();
        let mut want = gateway_config(&s).unwrap();
        // The settings choose the wide address; the rebind itself stays on this PC (the wide move is opt-in in the engines tests).
        assert!(want.listen.ip().is_unspecified() && want.security.remote);
        want.listen = SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 0);
        let on = gw.rebind(want.listen, want.security.clone()).await.unwrap();
        assert!(on.ip().is_loopback() && gw.addr() == on && gw.remote_enabled());
        let off = gw.rebind(SocketAddr::new(IpAddr::from([127, 0, 0, 1]), 0), SecurityConfig::default()).await.unwrap();
        assert!(off.ip().is_loopback() && gw.addr() == off && !gw.remote_enabled());
        gw.shutdown().await;
    }

    fn free_port() -> u16 {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
    }

    /// A gateway that the settings call open to the network (remote mode with its key) but that listens on this PC only, and
    /// those settings. No test here needs a wide bind: that is opt-in.
    async fn open_gateway_and_settings() -> (tokio::sync::Mutex<Slot>, plinth_runtime::Settings) {
        let mut s = plinth_runtime::Settings::default();
        s.gateway_port = free_port();
        s.enable_remote(Some(IpAddr::from([0, 0, 0, 0]))).unwrap();
        let open = gateway_config(&s).unwrap();
        assert!(open.listen.ip().is_unspecified(), "the settings choose the wide address");
        let listen = SocketAddr::new(IpAddr::from([127, 0, 0, 1]), s.gateway_port);
        let gw = Gateway::start(GatewayConfig { listen, security: open.security, ..GatewayConfig::default() }).await.unwrap();
        assert!(gw.addr().ip().is_loopback() && gw.remote_enabled());
        (tokio::sync::Mutex::new(Slot::Pending(gw)), s)
    }

    /// [`open_gateway_and_settings`] with the gateway really open to the network. Opt-in: it binds all adapters.
    async fn wide_gateway_and_settings() -> (tokio::sync::Mutex<Slot>, plinth_runtime::Settings) {
        let mut s = plinth_runtime::Settings::default();
        s.gateway_port = free_port();
        s.enable_remote(Some(IpAddr::from([0, 0, 0, 0]))).unwrap();
        let open = gateway_config(&s).unwrap();
        let gw = Gateway::start(open).await.unwrap();
        assert!(gw.addr().ip().is_unspecified());
        (tokio::sync::Mutex::new(Slot::Pending(gw)), s)
    }

    async fn shutdown_slot(slot: tokio::sync::Mutex<Slot>) {
        if let Slot::Pending(g) = slot.into_inner() {
            g.shutdown().await;
        }
    }

    async fn bound(slot: &tokio::sync::Mutex<Slot>) -> SocketAddr {
        match &*slot.lock().await {
            Slot::Pending(g) => g.addr(),
            _ => panic!("no gateway"),
        }
    }

    #[tokio::test]
    async fn custom_management_rotation_survives_restart_and_keeps_chat_separate() {
        let (slot, mut open) = open_gateway_and_settings().await;
        open.remote.management_remote = true;
        let old = open.remote.rotate_management_key().unwrap();
        let access = open.remote.access_key.clone().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let secrets = Arc::new(plinth_runtime::secrets::MemorySecrets::default());
        let store = plinth_runtime::SettingsStore::at(path.clone()).with_secrets(secrets.clone());
        let published = std::sync::Mutex::new(open.clone());
        persist_security(&store, &published, &slot, open.clone()).await.unwrap();
        let base = format!("http://{}", bound(&slot).await);
        let url = format!("{base}/plinth/v1/admin/session");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let login = |key: &str| client.post(format!("{base}/plinth/v1/admin/login"))
            .header("origin", &base).json(&json!({"key":key})).send();
        let response = login(&old).await.unwrap();
        assert_eq!(response.status(), 200);
        let cookie = response.headers()["set-cookie"].to_str().unwrap().split(';').next().unwrap();
        let new = "custom-test-management-abcdefgh";
        open.remote.set_management_key(new).unwrap();
        persist_security(&store, &published, &slot, open).await.unwrap();
        let session: Value = client.get(&url).header("cookie", cookie).send().await.unwrap().json().await.unwrap();
        assert_eq!(session["authenticated"], false);
        assert_eq!(login(&old).await.unwrap().status(), 401);
        assert_eq!(login(&access).await.unwrap().status(), 401);
        assert_eq!(login(new).await.unwrap().status(), 200);
        assert_eq!(client.get(format!("{base}/health")).bearer_auth(&access).send().await.unwrap().status(), 200);
        assert!(store.remote_confirmed());
        shutdown_slot(slot).await;
        let reloaded = plinth_runtime::SettingsStore::at(path).with_secrets(secrets).load().unwrap();
        assert!(reloaded.remote.management_key.as_deref() == Some(new));
        let gw = Gateway::start(GatewayConfig {
            listen: base.trim_start_matches("http://").parse().unwrap(),
            security: SecurityConfig::from_settings(&reloaded).unwrap(),
            ..GatewayConfig::default()
        }).await.unwrap();
        assert_eq!(login(&old).await.unwrap().status(), 401);
        assert_eq!(login(new).await.unwrap().status(), 200);
        gw.shutdown().await;
    }

    #[tokio::test]
    async fn custom_management_failed_save_keeps_previous_keys_and_closes_remote() {
        let (slot, mut open) = open_gateway_and_settings().await;
        let old = open.remote.rotate_management_key().unwrap();
        open.remote.management_remote = true;
        let published = std::sync::Mutex::new(open.clone());
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("file");
        std::fs::write(&blocker, b"x").unwrap();
        let store = plinth_runtime::SettingsStore::at(blocker.join("settings.json"));
        open.remote.set_management_key("rejected-admin-key-012345").unwrap();
        assert!(persist_security(&store, &published, &slot, open).await.is_err());
        let after = published.lock().unwrap().clone();
        assert!(!after.remote.enabled && !after.remote.management_remote);
        assert!(after.remote.management_key == Some(old));
        shutdown_slot(slot).await;
    }

    #[tokio::test]
    async fn a_failed_save_closes_the_gateway_and_publishes_the_closed_state() {
        let (slot, open) = open_gateway_and_settings().await;
        let dir = tempfile::tempdir().unwrap();
        // The parent of the settings file is a regular file, so the save cannot succeed.
        let blocker = dir.path().join("not-a-folder");
        std::fs::write(&blocker, b"x").unwrap();
        let store = plinth_runtime::SettingsStore::at(blocker.join("settings.json"));
        let published = std::sync::Mutex::new(plinth_runtime::Settings::default());

        let r = save_or_close(&store, &published, &slot, open.clone()).await;
        let (err, closing) = r.expect_err("the save must fail");
        assert!(!err.to_string().is_empty());
        assert_eq!(closing, Ok(()), "closing the gateway worked");
        // The gateway listens on this PC only and the published settings say the same.
        let a = bound(&slot).await;
        assert!(a.ip().is_loopback() && a.port() == open.gateway_port, "{a}");
        let p = published.lock().unwrap().clone();
        assert!(!p.remote.enabled && !p.remote.management_remote && p.remote.listen == "127.0.0.1");
        // A closed gateway does not serve a request without the key from outside: the security is the closed default.
        shutdown_slot(slot).await;
    }

    #[tokio::test]
    async fn save_fails_and_the_move_to_this_pc_fails_too_the_gateway_is_closed_and_never_the_old_remote_address() {
        let Some(()) = wide_bind() else { return };
        let (slot, open) = wide_gateway_and_settings().await;
        let port = open.gateway_port;
        // the settings cannot be written ...
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-folder");
        std::fs::write(&blocker, b"x").unwrap();
        let store = plinth_runtime::SettingsStore::at(blocker.join("settings.json"));
        // ... and this PC's address cannot be bound for the move (simulated), while the wide one could be bound again
        with_slot_gateway(&slot, |gw| gw.fail_binding_for_tests(Some(SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port)))).await;
        let published = std::sync::Mutex::new(plinth_runtime::Settings::default());

        let (_, closing) = save_or_close(&store, &published, &slot, open.clone()).await.expect_err("the save must fail");
        assert!(closing.is_err(), "the move failed");
        {
            let g = slot.lock().await;
            let Slot::Pending(gw) = &*g else { panic!("no gateway") };
            assert!(gw.remote_refused(), "other devices are refused");
            assert!(!gw.is_listening(), "the gateway is closed");
        }
        // nothing answers on this PC or on the old remote address
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err());
        let p = published.lock().unwrap().clone();
        assert!(!p.remote.enabled && !p.remote.management_remote, "the published settings say closed");
        shutdown_slot(slot).await;
    }

    #[tokio::test]
    async fn the_status_shows_what_is_live_not_only_what_is_switched_on() {
        let Some(()) = wide_bind() else { return };
        let (slot, open) = wide_gateway_and_settings().await;
        let live = |slot: &tokio::sync::Mutex<Slot>| {
            let g = slot.try_lock().unwrap();
            match &*g {
                Slot::Pending(gw) => gw.is_listening() && !gw.remote_refused() && !gw.addr().ip().is_loopback(),
                _ => false,
            }
        };
        assert!(open.remote.enabled && live(&slot), "switched on and reachable");
        with_slot_gateway(&slot, |gw| gw.refuse_remote()).await;
        assert!(open.remote.enabled && !live(&slot), "switched on in the settings, but refused right now");
        shutdown_slot(slot).await;
    }

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap()
    }

    fn on_settings() -> plinth_runtime::Settings {
        let mut on = plinth_runtime::Settings::default();
        on.gateway_port = free_port();
        on.enable_remote(Some(IpAddr::from([0, 0, 0, 0]))).unwrap();
        on
    }

    #[test]
    fn a_failed_save_of_the_off_switch_does_not_reopen_remote_access_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = plinth_runtime::SettingsStore::at(&path);
        // the file says "on" and the save of that state is confirmed
        let on = on_settings();
        store.save(&on).unwrap();
        assert!(store.remote_confirmed());
        // a restart trusts it
        let (same, note) = settings_for_start(&store, store.load().unwrap());
        assert!(same.remote.enabled && note.is_none());

        // the user turns it off; the file cannot be replaced (its temporary file name is taken by a folder)
        let tmp = path.with_extension("json.tmp");
        std::fs::create_dir(&tmp).unwrap();
        let (slot, published) = (tokio::sync::Mutex::new(Slot::Empty), std::sync::Mutex::new(on.clone()));
        let (e, _) = rt().block_on(save_or_close(&store, &published, &slot, closed(&on))).expect_err("the save must fail");
        assert!(!e.to_string().is_empty());
        assert!(store.load().unwrap().remote.enabled, "the file still says on");
        assert!(!store.remote_confirmed(), "the confirmation was withdrawn first");

        // restart 1: the file cannot be written yet. Remote access starts closed anyway.
        let (s1, note1) = settings_for_start(&store, store.load().unwrap());
        assert!(!s1.remote.enabled && !s1.remote.management_remote);
        assert!(gateway_config(&s1).unwrap().listen.ip().is_loopback());
        assert!(note1.unwrap().contains("stays closed"));

        // restart 2: the file can be written. The closed state is saved.
        std::fs::remove_dir(&tmp).unwrap();
        let (s2, note2) = settings_for_start(&store, store.load().unwrap());
        assert!(!s2.remote.enabled && note2.is_some());
        assert!(!store.load().unwrap().remote.enabled, "the file now says off");
        let (s3, note3) = settings_for_start(&store, store.load().unwrap());
        assert!(!s3.remote.enabled && note3.is_none(), "and later starts are normal");
    }

    #[test]
    fn when_the_off_state_and_the_withdrawal_cannot_be_written_the_next_start_is_closed_and_remote_has_to_be_turned_on_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = plinth_runtime::SettingsStore::at(&path);
        let on = on_settings();
        store.save(&on).unwrap();
        assert!(store.remote_confirmed());
        // Nothing can be written or removed any more: the settings file cannot be replaced (a folder holds its temporary
        // name), and the confirmation record cannot be removed or overwritten (a folder stands where it is, so no marker of
        // any kind can be created there either).
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        let record = path.with_extension("json.remote-confirmed");
        std::fs::remove_file(&record).unwrap();
        std::fs::create_dir(&record).unwrap();
        std::fs::write(record.join("keep"), b"x").unwrap();

        let (slot, published) = (tokio::sync::Mutex::new(Slot::Empty), std::sync::Mutex::new(on.clone()));
        let (e, _) = rt().block_on(save_or_close(&store, &published, &slot, closed(&on))).expect_err("neither the off state nor the withdrawal can be written");
        assert!(!e.to_string().is_empty());
        assert!(!published.lock().unwrap().remote.enabled, "this run is closed");
        assert!(store.load().unwrap().remote.enabled, "the old file still says on");

        // restart: it starts closed, and only a new, successful turn-on brings remote access back
        let (s, note) = settings_for_start(&store, store.load().unwrap());
        assert!(!s.remote.enabled && gateway_config(&s).unwrap().listen.ip().is_loopback());
        assert!(note.unwrap().contains("stays closed"));
        // the turn-on in this session: the obstacles are gone and the save is confirmed
        std::fs::remove_dir_all(&record).unwrap();
        std::fs::remove_dir(path.with_extension("json.tmp")).unwrap();
        store.save(&on).unwrap();
        let (again, note) = settings_for_start(&store, store.load().unwrap());
        assert!(again.remote.enabled && note.is_none());
    }

    /// Holds the file open for reading only: on Windows it can then be neither removed nor overwritten while it stays readable.
    #[cfg(windows)]
    fn pin(p: &std::path::Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(1).open(p).unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn a_valid_old_confirmation_that_can_be_neither_removed_nor_overwritten_is_outdated_by_the_revoke_entry_and_the_restart_is_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let secrets = Arc::new(plinth_runtime::secrets::MemorySecrets::default());
        let store = plinth_runtime::SettingsStore::at(&path).with_secrets(secrets.clone());
        let on = on_settings();
        store.save(&on).unwrap();
        assert!(store.remote_confirmed());
        // the confirmation is stuck (held by another program), and the settings file cannot be replaced either
        let record = path.with_extension("json.remote-confirmed");
        let held = pin(&record);
        assert!(std::fs::remove_file(&record).is_err() && std::fs::write(&record, b"x").is_err());
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();

        let (slot, published) = (tokio::sync::Mutex::new(Slot::Empty), std::sync::Mutex::new(on.clone()));
        let (e, _) = rt().block_on(save_or_close(&store, &published, &slot, closed(&on))).expect_err("the off state cannot be written");
        assert!(!matches!(e, plinth_runtime::Error::RemoteRevokeUnwritten(_)), "the revoke entry could be written: {e:?}");
        assert!(!published.lock().unwrap().remote.enabled, "this run is closed");
        assert!(store.load().unwrap().remote.enabled, "the file still says on");
        // restart: the old record is still valid text, but the revoke entry is newer
        let (s, note) = settings_for_start(&store, store.load().unwrap());
        assert!(!s.remote.enabled && gateway_config(&s).unwrap().listen.ip().is_loopback());
        assert!(note.unwrap().contains("stays closed"));
        drop(held);
    }

    #[cfg(windows)]
    #[test]
    fn with_no_way_to_write_the_off_state_withdraw_the_record_or_write_the_revoke_entry_this_run_is_closed_and_the_page_says_the_next_start_may_not_be() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let secrets = Arc::new(plinth_runtime::secrets::MemorySecrets::default());
        let store = plinth_runtime::SettingsStore::at(&path).with_secrets(secrets.clone());
        let on = on_settings();
        store.save(&on).unwrap();
        let record = path.with_extension("json.remote-confirmed");
        let held = pin(&record);
        std::fs::create_dir(path.with_extension("json.tmp")).unwrap();
        secrets.fail_writes.store(true, std::sync::atomic::Ordering::SeqCst);

        let rt = rt();
        let (slot, published) = rt.block_on(async {
            let (slot, open) = open_gateway_and_settings().await;
            (slot, std::sync::Mutex::new(open))
        });
        let (e, closing) = rt.block_on(save_or_close(&store, &published, &slot, closed(&on))).expect_err("nothing can be written");
        assert!(matches!(e, plinth_runtime::Error::RemoteRevokeUnwritten(_)), "{e:?}");
        assert_eq!(closing, Ok(()), "this PC only for this run");
        assert!(!published.lock().unwrap().remote.enabled, "the published settings say closed");
        let a = rt.block_on(bound(&slot));
        assert!(a.ip().is_loopback(), "{a}");
        // the page says plainly that the next start may not be closed
        let said = save_failed((e, closing));
        let said_en = super::super::errors::from_runtime(&plinth_runtime::Error::RemoteRevokeUnwritten("x".into())).english();
        assert!(said_en.contains("next start") && !said.is_empty(), "{said} / {said_en}");
        rt.block_on(shutdown_slot(slot));
        drop(held);
    }
    #[test]
    fn a_file_that_says_on_without_a_confirmation_starts_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let store = plinth_runtime::SettingsStore::at(&path);
        let on = on_settings();
        store.save(&on).unwrap();
        // the record is gone (a file from a version that kept none, or deleted), or damaged
        let record = path.with_extension("json.remote-confirmed");
        std::fs::write(&record, b"revoked\n").unwrap();
        assert!(!store.remote_confirmed());
        let (s, note) = settings_for_start(&store, store.load().unwrap());
        assert!(!s.remote.enabled && note.is_some());
        assert!(!store.load().unwrap().remote.enabled);
        // a file that says off needs nothing
        let (s, note) = settings_for_start(&store, store.load().unwrap());
        assert!(!s.remote.enabled && note.is_none());
    }
    #[tokio::test]
    async fn a_good_save_keeps_the_gateway_open_and_publishes_the_new_settings() {
        let (slot, open) = open_gateway_and_settings().await;
        let before = bound(&slot).await;
        let dir = tempfile::tempdir().unwrap();
        let store = plinth_runtime::SettingsStore::at(dir.path().join("settings.json"));
        let published = std::sync::Mutex::new(plinth_runtime::Settings::default());
        save_or_close(&store, &published, &slot, open.clone()).await.map_err(|e| e.0.to_string()).unwrap();
        assert_eq!(bound(&slot).await, before, "the gateway keeps listening where it was");
        assert!(published.lock().unwrap().remote.enabled);
        assert!(store.load().unwrap().remote.enabled);
        assert!(store.remote_confirmed(), "a save of the on state that worked is confirmed");
        shutdown_slot(slot).await;
    }

    #[test]
    fn closed_settings_are_this_pc_only() {
        let mut s = plinth_runtime::Settings::default();
        s.enable_remote(Some(IpAddr::from([0, 0, 0, 0]))).unwrap();
        s.remote.management_remote = true;
        let c = closed(&s);
        assert!(!c.remote.enabled && !c.remote.management_remote && c.remote.listen == "127.0.0.1");
        let g = gateway_config(&c).unwrap();
        assert!(g.listen.ip().is_loopback() && !g.security.remote);
    }

    #[test]
    fn a_busy_port_is_said_plainly() {
        assert!(bind_error("cannot listen on 0.0.0.0:17870: os error 10048 (is another program using this port?)", 17870).contains("remote_port_taken"));
        assert!(bind_error("something else", 1).contains("remote_open_failed"));
    }
    #[test]
    fn remote_off_listens_on_this_pc_only() {
        let s = plinth_runtime::Settings::default();
        let c = gateway_config(&s).unwrap();
        assert!(c.listen.ip().is_loopback() && !c.security.remote);
        let mut on = s.clone();
        on.enable_remote(Some(IpAddr::from([0, 0, 0, 0]))).unwrap();
        let c = gateway_config(&on).unwrap();
        assert!(c.listen.ip().is_unspecified() && c.security.remote);
    }

    /// A fake installed llama.cpp build in a throwaway library: the folder and `engine.json`
    /// `llama_cpp::builds::installed` reads, with a server executable beside it.
    fn fake_llama_build(lib: &plinth_engines::library::Library) {
        let dir = lib.build_dir(EngineId::LlamaCpp, "b12971-cuda13");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(plinth_engines::llama_cpp::builds::server_exe_name()), b"exe").unwrap();
        std::fs::write(dir.join("engine.json"), serde_json::json!({
            "engine": "llama_cpp", "version": "b12971", "backend": "cuda13", "commit": null,
            "mode": "hardlinked", "external_dir": null, "imported_from": null,
            "created_at": "2026-01-01T00:00:00.000Z"
        }).to_string()).unwrap();
    }

    #[test]
    fn an_installed_llama_cpp_is_reported_installed_and_the_other_engines_are_unchanged() {
        let d = tempfile::tempdir().unwrap();
        let lib = plinth_engines::library::Library::new(d.path());
        assert!(!engine_installed(&lib, EngineId::LlamaCpp), "nothing installed yet");
        fake_llama_build(&lib);
        // regression (issue #179): the list that says whether an engine is installed has to name a llama.cpp build too;
        // asking the generic reader alone said installed:false for a build that is there, and `instance create` said no_build
        assert_eq!(
            plinth_engines::engine_build::installed_builds(&lib, EngineId::LlamaCpp).len(),
            1,
            "one list for every engine, llama.cpp included"
        );
        assert!(engine_installed(&lib, EngineId::LlamaCpp));
        for e in [EngineId::Strata, EngineId::Polystrata, EngineId::Basalt] {
            assert!(!engine_installed(&lib, e), "{e} has no build in this library");
        }
    }
}
