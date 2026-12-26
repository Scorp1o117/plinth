//! The real backend: plinth-runtime (settings, library, downloads, hardware), plinth-hub (search, probe, compatibility,
//! catalog) and plinth-engines (llama.cpp, supervisor, gateway). The command contract is the one the mock follows.

mod appdata;
mod audio;
mod audio_hosts;
mod basalt_pack;
mod byok;
mod cache;
mod chat;
mod cli;
mod cmds;
mod diag;
mod engine;
mod engupd;
mod errors;
mod feedback;
mod guard;
mod hfupd;
mod hub;
mod hubmap;
mod instance_adopt;
mod instances;
mod launch_check;
mod native_hub;
mod hw;
mod migrate;
mod library;
mod lifecycle;
mod linuxupd;
mod monitor;
mod mtp;
mod netdiag;
mod notify;
mod official;
mod prepare;
mod qeng;
mod remote;
mod runtime_warning;
mod settings;
mod shared_bindings;
mod state;
mod download_history;
mod storage;
mod updater;
mod updchannel;
mod urlcheck;
mod window;

use state::{App, Slot};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{atomic::{AtomicBool, AtomicU64, AtomicUsize}, Arc, Mutex},
};
use tauri::{Emitter, Manager, RunEvent, WindowEvent};

fn build_app() -> Arc<App> {
    // plinth-hub uses reqwest 0.13 with rustls; it needs a crypto provider chosen once per process.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let dir = settings::data_dir();
    let _ = std::fs::create_dir_all(&dir);
    // The earlier Plinth (0.3.x) used this folder too. If its files are here and this is the first start: copy the small ones
    // to backup-0.3 first, then bring over what maps. Before anything of ours is read or written.
    let migration = migrate::first_start(&dir, appdata::legacy_dir().as_deref());
    // The Hugging Face token and the remote keys live in the operating system's credential store. A throw-away profile
    // (PLINTH_DATA_DIR set, PLINTH_CRED_TARGET not) keeps them in its own files, so tests never touch the real entries.
    let store = plinth_runtime::SettingsStore::at(dir.join("settings.json"));
    let fixture_profile = std::env::var_os("PLINTH_DATA_DIR").is_some() && std::env::var_os("PLINTH_CRED_TARGET").is_none();
    let store = if !fixture_profile { store.with_secrets(Arc::new(plinth_runtime::secrets::CredentialStore::for_user())) } else { store };
    let (loaded, secrets_report) = store.load_report().unwrap_or_else(|e| {
        eprintln!("settings could not be read, starting with the defaults: {e}");
        (Default::default(), Default::default())
    });
    // A remote-access change whose save failed must not come back as "on" from the old file (see remote::settings_for_start).
    let (loaded, remote_note) = remote::settings_for_start(&store, loaded);
    diag::track_secrets(&loaded);
    // the Windows user's own token for state-changing management calls: created now if this is the first start, and known to the
    // diagnostics redaction before anything can be logged
    let _ = hub::local_token();
    let ui_path = dir.join("desktop-ui.json");
    let mut ui = settings::load_ui(&ui_path);
    if let Some(rec) = &migration {
        ui["migration"] = rec.clone();
    }
    let catalog = Arc::new(hubmap::load_catalog(&dir));
    let app = Arc::new(App {
        store,
        ui_path,
        settings: Mutex::new(loaded),
        settings_gate: tokio::sync::Mutex::new(()),
        library_switch: tokio::sync::Mutex::new(()),
        ui: Mutex::new(ui),
        hw: Mutex::new(None),
        slot: tokio::sync::Mutex::new(Slot::Empty),
        audio_library: Default::default(),
        audio_ports: Arc::new(plinth_engines::port::PortRegistry::new()),
        gateway_error: Mutex::new(None),
        gateway_addr: Mutex::new(String::new()),
        instance: Mutex::new(state::Instance::stopped()),
        page_publication: Mutex::new(()),
        switch_gate: tokio::sync::Mutex::new(()),
        launch_spec: Mutex::new(None),
        pending_restore: Mutex::new(HashMap::new()),
        run_dir: Mutex::new(None),
        logs: Mutex::new(VecDeque::new()),
        plans: Mutex::new(HashMap::new()),
        tasks: Mutex::new(HashMap::new()),
        history_errors: Mutex::default(),
        runs: Mutex::new(HashMap::new()),
        chat_cancel: Mutex::new(HashSet::new()),
        seq: AtomicU64::new(0),
        probes: Mutex::new(HashMap::new()),
        searches: Mutex::new(VecDeque::new()),
        hub: Mutex::new(None),
        ms_hub: Mutex::new(None),
        catalog: Mutex::new(catalog),
        // only the app's own gateway on this PC is called with it: no proxy, and no redirect is followed
        http: reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().expect("http client"),
        quitting: AtomicBool::new(false),
        library_moving: AtomicBool::new(false),
        library_writers: AtomicUsize::new(0),
        library_writer_gate: Mutex::new(()),
        eng_update: Mutex::new(engupd::Status::default()),
        instances: Mutex::new(None),
        #[cfg(test)]
        test_gates: Mutex::new(HashMap::new()),
        #[cfg(test)]
        sync_gates: Mutex::new(HashMap::new()),
    });
    if let Some(text) = remote_note {
        eprintln!("{text}");
        app.logs.lock().unwrap().push_back(state::LogLine { ts_ms: state::now_ms(), level: "warn", source: "gateway", text });
    }
    for line in secrets_log_lines(&secrets_report) {
        app.logs.lock().unwrap().push_back(state::LogLine { ts_ms: state::now_ms(), level: line.0, source: "settings", text: line.1 });
    }
    if let Some(rec) = &migration {
        app.save_ui(); // the record for the first tutorial page; migration-progress.json is what stops a second run
        eprintln!("{}", migrate::log_line(rec));
        if rec["error"].is_object() {
            app.logs.lock().unwrap().push_back(state::LogLine { ts_ms: state::now_ms(), level: "warn", source: "migrate", text: migrate::log_line(rec) });
        }
    }
    app
}

/// What the first load did with the token and the keys, as log lines (level, text). Values never appear.
fn secrets_log_lines(r: &plinth_runtime::settings::SecretsReport) -> Vec<(&'static str, String)> {
    fn label(n: &str) -> &str {
        match n {
        plinth_runtime::secrets::HF_TOKEN => "The Hugging Face token",
        plinth_runtime::secrets::REMOTE_ACCESS_KEY => "The remote access key",
        plinth_runtime::secrets::REMOTE_MANAGEMENT_KEY => "The remote management key",
            other => other,
        }
    }
    let mut out = Vec::new();
    for n in &r.migrated {
        out.push(("info", format!("{} was moved from settings.json to Windows Credential Manager", label(n))));
    }
    for (n, why) in &r.failed {
        out.push(("warn", format!("{} could not be moved to or read from Windows Credential Manager ({why}); it stays where it was", label(n))));
    }
    out
}

/// Quit: stop the engine and close the gateway, then exit. Used by the tray menu and by the quit_app command.
pub fn quit(st: &Arc<App>, h: &tauri::AppHandle) {
    st.quitting.store(true, std::sync::atomic::Ordering::SeqCst);
    // A quit from the tray or from the quit_app command never closes the window, so remember its size here too.
    if let Some(w) = h.get_webview_window("main") {
        window::remember_webview(&w, st);
    }
    let (st, h) = (st.clone(), h.clone());
    tauri::async_runtime::spawn(async move {
        engine::shutdown(&st, &h).await;
        h.exit(0);
    });
}

pub fn run() {
    // The uninstaller calls this before it deletes the files: take back the PATH entry the app added, then leave. No window, no profile.
    if std::env::args().any(|a| a == "--remove-cli-path") {
        std::process::exit(cli::remove_on_uninstall());
    }
    // One Plinth per data folder (src/single_instance.rs, issue #179). A second start on the same folder - the shortcut
    // double-clicked while the first one sits in the tray - is answered here and returns at once: it reads no settings, runs
    // no migration, opens no credential store, starts no webview and no gateway on the port the first one holds. The lock
    // stays taken until this function returns, i.e. until the event loop is over.
    let instance = crate::single_instance::start(&settings::data_dir());
    if instance.is_second() {
        return;
    }
    let app_state = build_app();
    cli::follow_install_folder();
    let setup_state = app_state.clone();
    let window_state = app_state.clone();
    let builder = tauri::Builder::default();
    #[cfg(not(test))]
    let builder = builder.plugin(crate::custom_engine_binding_menu::plugin());
    #[cfg(all(windows, not(test)))]
    let builder = builder
        .plugin(byok::listing_lifecycle())
        .plugin(byok::turn_lifecycle());
    let built = builder
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .manage(app_state.clone())
        .invoke_handler(tauri::generate_handler![
            cmds::hardware_profile,
            cmds::hub_search,
            cmds::hub_search_page,
            cmds::hub_probe,
            cmds::hub_compat,
            cmds::catalog_starters,
            cmds::catalog_refresh,
            cmds::library_list,
            cmds::library_import_folder,
            cmds::library_remove_plan,
            cmds::library_remove,
            cmds::pick_folder,
            cmds::pick_ple_file,
            cmds::download_start,
            cmds::download_pause,
            cmds::download_cancel,
            cmds::task_active,
            cmds::download_history_clear,
            cmds::download_retry_plan,
            cmds::engine_list,
            cmds::engine_scan_list,
            cmds::engine_scan_add,
            cmds::engine_scan_remove,
            cmds::engine_use_found,
            cmds::engine_preview_description,
            cmds::engine_install,
            cmds::engine_install_plan,
            engupd::engine_updates_check,
            engupd::engine_update_status,
            engupd::engine_update_run,
            engupd::engine_update_cancel,
            engupd::engine_rollback,
            engupd::engine_update_prepare,
            // The explicit official-folder check of a Basalt release folder (issue #281 follow-up 2): what it would do
            // (no engine package is downloaded, and nothing is imported), the confirmed run, its cancel, and the local
            // package picker. The release and its checksum may be looked up online for the offer.
            official::engine_official_offer,
            official::engine_official_verify,
            official::engine_official_cancel,
            official::pick_official_package,
            cmds::prepare_plan,
            cmds::prepare_run,
            cmds::basalt_pack_run,
            mtp::mtp_status,
            mtp::mtp_check,
            mtp::mtp_plan,
            mtp::mtp_upgrade,
            mtp::mtp_cancel,
            mtp::mtp_not_now,
            cmds::instance_start,
            engine::last_good::last_good_config,
            cmds::instance_switch,
            cmds::instance_stop,
            cmds::instance_retry_stop,
            cmds::instance_status,
            // The 0.1.9 instance definitions (`docs/instances-v1.md` sections 2.3, 4.6 and 6.3): the commands the
            // instances screen calls. The lifecycle three carry the plural prefix because the 0.1.7 workspace above
            // owns `instance_start` and `instance_stop`, and a Tauri command name is one global string.
            cmds::instances_list,
            cmds::instance_create,
            cmds::instance_remove,
            cmds::instances_start,
            cmds::instances_stop,
            cmds::instances_restart,
            cmds::instance_logs,
            cmds::gateway_status,
            cmds::byok_get,
            cmds::byok_check_target,
            cmds::byok_get_turn_version,
            cmds::byok_prepare_turn,
            cmds::byok_review_turn,
            cmds::byok_review_turn_meta,
            cmds::byok_review_capabilities,
            cmds::byok_cancel_turn,
            cmds::byok_save,
            cmds::byok_delete,
            cmds::settings_get,
            cmds::settings_set,
            storage::library_root_add,
            storage::library_root_forget,
            storage::library_root_keep,
            storage::library_root_automatic,
            storage::library_root_plan,
            storage::library_root_activate,
            storage::library_move_cancel,
            storage::library_move_status,
            cmds::model_settings_set,
            cmds::logs_tail,
            cmds::chat_send,
            cmds::chat_capabilities,
            cmds::chat_cancel,
            audio::audio_transcribe,
            audio::audio_speech,
            audio::audio_cancel,
            audio_hosts::audio_hosts_status,
            audio_hosts::audio_host_start,
            audio_hosts::audio_host_stop,
            cmds::quit_app,
            cmds::update_status,
            cmds::update_check,
            cmds::update_download,
            cmds::linux_update_status,
            cmds::linux_update_check,
            cmds::linux_update_download,
            cmds::linux_update_relaunch,
            cmds::linux_update_open_folder,
            cmds::diagnostics_export,
            netdiag::network_diagnose,
            cmds::reveal_path,
            cmds::cache_scan,
            cmds::cache_clean,
            cmds::hf_updates_check,
            cmds::hf_updates_dismiss,
            cmds::feedback_info,
            cmds::about_info,
            cli::cli_info,
            cli::cli_set_path,
            cmds::open_url,
            cmds::issue_prefill,
            cmds::issue_open,
            cmds::github_star,
            cmds::github_signin_start,
            cmds::github_signin_cancel,
            cmds::github_signout,
            cmds::legacy_notice,
            cmds::legacy_import,
            cmds::legacy_dismiss,
            hub::hub_call,
            monitor::metrics_snapshot,
            monitor::metrics_history,
            monitor::metrics_export_csv,
            remote::remote_status,
            remote::remote_keys,
            remote::remote_enable,
            remote::remote_disable,
            remote::remote_management,
            remote::remote_lan_key,
            remote::remote_set_access_key,
            remote::remote_set_management_key,
            remote::remote_regenerate,
            remote::firewall_check,
            remote::firewall_open,
        ])
        // Closing the window keeps the app (and a running model) alive in the tray, unless "close to tray" is off: then it quits.
        .on_window_event(move |w, ev| {
            if let WindowEvent::CloseRequested { api, .. } = ev {
                api.prevent_close();
                // The size the person leaves is the one the next start comes back at, before the window can be hidden.
                window::remember(w, &window_state);
                if lifecycle::close_to_tray(&window_state) {
                    let _ = w.hide();
                } else {
                    quit(&window_state, w.app_handle());
                }
            }
        })
        .setup(move |app| {
            let quit_state = setup_state.clone();
            // What a second start of Plinth does to this one: bring the window back from the tray (or from behind another
            // window) and say so in the log, so the owner can see the second launch was folded into this one.
            crate::single_instance::watch({
                let h = app.handle().clone();
                let st = setup_state.clone();
                move || {
                    crate::show_window_rt(&h);
                    st.log(&h, "info", "startup", "Another Plinth was started; this window came back to the front");
                }
            });
            settings::apply_language_at_start(&setup_state);
            crate::build_tray(app, move |h| quit(&quit_state, h))?;
            // The first size and the minimum come from this monitor's work area (issue #27), before the window is shown: a
            // 1280x800 window is taller than a 1080p desktop at 150%, and its 1024x700 minimum could not be dragged down.
            if let Some(w) = app.get_webview_window("main") {
                window::apply_at_start(&w, &setup_state);
            }
            // The window starts hidden (tauri.conf.json); a start by Windows at sign-in stays in the tray.
            if !lifecycle::is_autostart_launch() {
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.show();
                }
            }
            let (st, h) = (setup_state.clone(), app.handle().clone());
            tauri::async_runtime::spawn(async move {
                // An AppImage restart hands over the pid of the process it replaced: wait for it, so the gateway port is free.
                linuxupd::wait_for_previous_process().await;
                // A crash during an in-place MTP upgrade left a journal: put the old bytes back, and verify them, before the gateway
                // exists - so its auto-load cannot race a replay (and the host refuses a start while a journal waits, anyway).
                let root = st.library_root().await;
                mtp::recover_at_start(&st, &h, root).await;
                let slot = state::start_gateway(&st, &h).await;
                match &slot {
                    Slot::Failed => {
                        let msg = st.gateway_error.lock().unwrap().clone().map(|c| c.english()).unwrap_or_default();
                        st.log(&h, "error", "gateway", msg);
                    }
                    _ => st.log(&h, "info", "gateway", format!("The unified API is open: http://{}/v1", st.gateway_addr.lock().unwrap())),
                }
                *st.slot.lock().await = slot;
                // The page may have asked for the gateway status while the async start was still running (it then saw
                // "not listening yet"). Publish the settled state — the real port or the coded failure — once, so no
                // screen keeps a made-up address or an "online" pill from before the listener existed.
                let _ = h.emit("gateway://state", st.gateway_status_json().await);
                // With a library chosen, the engine host (and its metrics sampler) starts with the app, so the monitor has data
                // before the first model is loaded.
                if st.settings().active_library.is_some() {
                    let root = st.library_root().await;
                    let _ = engine::ensure_host(&st, &h, &root).await;
                }
                let _ = st.hardware().await; // warm the hardware probe so the first screen is instant
                lifecycle::after_start(st.clone(), h.clone()).await;
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while building Plinth");
    built.run(move |_app, ev| {
        if let RunEvent::ExitRequested { api, code, .. } = ev {
            // `code == None` means "the last window closed"; the tray keeps the app. Quit calls `exit(0)`.
            if code.is_none() && !app_state.quitting.load(std::sync::atomic::Ordering::SeqCst) {
                api.prevent_exit();
            }
        }
    });
}
