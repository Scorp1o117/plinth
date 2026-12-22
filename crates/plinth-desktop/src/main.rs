// Hide the console window on Windows release builds (debug builds keep it for logs).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Before anything is started: a wrong path in settings.json must fail a start, never stop the app on a Windows message box
    // that no one can click (see plinth_runtime::dialogs). Every program the app starts inherits the mode from here.
    plinth_runtime::dialogs::no_system_error_dialogs();
    // Opt-in local MCP stdio entry: no Tauri shell, window, gateway, engine or settings write.
    if let Some(code) = plinth_desktop_lib::mcp_stdio::maybe_run() {
        std::process::exit(code);
    }
    // a conversion step of Plinth's own runs as this program started again, inside the conversion's job (see plinth_engines::native_step)
    if let Some(code) = plinth_engines::native_step::maybe_run() {
        std::process::exit(code);
    }
    // Windows names a notification, and groups its taskbar button, by the app id: claim the one the installer writes on
    // the shortcuts, before any window exists (src/app_id.rs). Nothing to do on the other platforms.
    let app_id = plinth_desktop_lib::app_id::claim_process_identity();
    if app_id < 0 {
        // Release builds have no console; in a debug build this line is the only place the failure can be seen.
        eprintln!("plinth: Windows did not take the app id {app_id:#010x}; a notification may be named after another app");
    }
    plinth_desktop_lib::run();
}
