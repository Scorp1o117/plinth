//! Plinth desktop shell. The webview talks to Rust only through the commands and events in
//! `docs/adr/0002-release-architecture.md`.
//!
//! Two backends answer them: `real` (plinth-runtime, plinth-hub, plinth-engines; the default and the only one in
//! release builds) and `mock` (fixtures shaped like the real crates' types, behind the cargo feature `mock-backend`,
//! used by the UI walkthrough scripts in `tools/`).

pub mod app_id;
pub mod audio_contract;
mod custom_engine_binding_menu;
mod custom_engine_preview;
pub mod i18n;
pub mod mcp_stdio;
pub mod release;
pub mod single_instance;
pub mod window_fit;

#[cfg(feature = "mock-backend")]
mod catalog;
#[cfg(feature = "mock-backend")]
mod cmds;
#[cfg(feature = "mock-backend")]
mod mock_audio;
#[cfg(feature = "mock-backend")]
mod gateway;
#[cfg(feature = "mock-backend")]
mod mock;
#[cfg(not(feature = "mock-backend"))]
mod real;
#[cfg(feature = "mock-backend")]
mod run;

use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager,
};

#[cfg(feature = "mock-backend")]
pub use mock::Mock;

const TRAY_IDLE: &[u8] = include_bytes!("../icons/tray-idle.png");
const TRAY_RUNNING: &[u8] = include_bytes!("../icons/tray-running.png");

pub fn set_tray(app: &AppHandle, running: bool, tip: &str) {
    if let Some(t) = app.tray_by_id("main") {
        let bytes = if running { TRAY_RUNNING } else { TRAY_IDLE };
        if let Ok(img) = tauri::image::Image::from_bytes(bytes) {
            let _ = t.set_icon(Some(img));
        }
        let _ = t.set_tooltip(Some(tip));
    }
}

/// The tray icon with "open" and "quit". `on_quit` stops what must be stopped, then exits.
pub(crate) fn build_tray<R: tauri::Runtime>(app: &tauri::App<R>, on_quit: impl Fn(&AppHandle<R>) + Send + Sync + 'static) -> tauri::Result<()> {
    let menu = tray_menu(app)?;
    TrayIconBuilder::with_id("main")
        .icon(tauri::image::Image::from_bytes(TRAY_IDLE)?)
        .tooltip(i18n::tr("tray.idle", &[]))
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, ev| match ev.id.as_ref() {
            "show" => show_window_rt(app),
            "quit" => on_quit(app),
            #[cfg(not(test))]
            id if custom_engine_binding_menu::format_from_menu_id(id).is_some() => {
                custom_engine_binding_menu::start_from_menu(app, id)
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, ev| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                show_window_rt(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}

/// The tray menu in the current language.
#[cfg(not(test))]
fn tray_menu<R: tauri::Runtime, M: Manager<R>>(app: &M) -> tauri::Result<Menu<R>> {
    let show = MenuItem::with_id(app, "show", i18n::tr("tray.open", &[]), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", i18n::tr("tray.quit", &[]), true, None::<&str>)?;
    let bind = custom_engine_binding_menu::tray_submenu(app)?;
    let items: [&dyn tauri::menu::IsMenuItem<R>; 3] = [&show, &bind, &quit];
    Menu::with_items(app, &items)
}

/// The tray menu in unit-test builds (no Tauri integration module).
#[cfg(test)]
fn tray_menu<R: tauri::Runtime, M: Manager<R>>(app: &M) -> tauri::Result<Menu<R>> {
    let show = MenuItem::with_id(app, "show", i18n::tr("tray.open", &[]), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", i18n::tr("tray.quit", &[]), true, None::<&str>)?;
    Menu::with_items(app, &[&show, &quit])
}

/// Words the tray menu again after the language changed.
pub fn refresh_tray_menu(app: &AppHandle) {
    if let (Some(t), Ok(menu)) = (app.tray_by_id("main"), tray_menu(app)) {
        let _ = t.set_menu(Some(menu));
    }
}

/// Brings the main window up from wherever it is: the tray, the taskbar's minimised state, or behind another window. Used by
/// the tray (a click, or "open") and by a second start of the app (`single_instance`), which is why it asks the OS as well
/// (`single_instance::raise`) and not only tauri.
pub(crate) fn show_window_rt<R: tauri::Runtime>(app: &AppHandle<R>) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
        single_instance::raise(&w);
    }
}

#[cfg(not(feature = "mock-backend"))]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    real::run()
}

#[cfg(feature = "mock-backend")]
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    use std::sync::Arc;
    let mock = Arc::new(Mock::new());
    let builder = tauri::Builder::default();
    #[cfg(not(test))]
    let builder = builder.plugin(custom_engine_binding_menu::plugin());
    builder
        .plugin(tauri_plugin_dialog::init())
        .manage(mock.clone())
        .invoke_handler(tauri::generate_handler![
            cmds::hardware_profile,
            cmds::hub_search,
            cmds::hub_search_page,
            cmds::hub_probe,
            cmds::hub_compat,
            cmds::catalog_starters,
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
            cmds::engine_list,
            cmds::engine_scan_list,
            cmds::engine_scan_add,
            cmds::engine_scan_remove,
            cmds::engine_use_found,
            cmds::engine_preview_description,
            cmds::engine_install,
            cmds::prepare_plan,
            cmds::prepare_run,
            cmds::basalt_pack_run,
            cmds::instance_start,
            cmds::instance_switch,
            cmds::instance_stop,
            cmds::instance_status,
            cmds::gateway_status,
            cmds::remote_status,
            cmds::metrics_history,
            cmds::settings_get,
            cmds::settings_set,
            cmds::network_diagnose,
            cmds::library_root_add,
            cmds::library_root_forget,
            cmds::library_root_keep,
            cmds::library_root_automatic,
            cmds::library_root_plan,
            cmds::library_root_activate,
            cmds::library_move_cancel,
            cmds::library_move_status,
            cmds::model_settings_set,
            cmds::hub_call,
            cmds::logs_tail,
            cmds::chat_send,
            cmds::chat_capabilities,
            cmds::chat_cancel,
            mock_audio::audio_transcribe,
            mock_audio::audio_speech,
            mock_audio::audio_cancel,
            mock_audio::audio_hosts_status,
            mock_audio::audio_host_start,
            mock_audio::audio_host_stop,
            cmds::mtp_status,
            cmds::mtp_check,
            cmds::mtp_plan,
            cmds::mtp_upgrade,
            cmds::mtp_cancel,
            cmds::mtp_not_now,
            cmds::update_status,
            cmds::update_check,
            cmds::update_download,
        ])
        .setup(move |app| {
            i18n::set_from_setting(mock.inner.lock().unwrap().settings["ui_language"].as_str().unwrap_or("system"));
            build_tray(app, |h| h.exit(0))?;
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
            }
            let handle = app.handle().clone();
            let m = mock.clone();
            tauri::async_runtime::spawn(async move { gateway::serve(m, handle).await });
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running Plinth");
}