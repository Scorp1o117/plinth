// Hide the console window on Windows release builds (debug builds keep it for logs).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Before anything is started: a wrong path in settings.json must fail a start, never stop the app on a Windows message box
    // that no one can click (see plinth_runtime::dialogs). Every program the app starts inherits the mode from here.
    plinth_runtime::dialogs::no_system_error_dialogs();
    // a conversion step of Plinth's own runs as this program started again, inside the conversion's job (see plinth_engines::native_step)
    if let Some(code) = plinth_engines::native_step::maybe_run() {
        std::process::exit(code);
    }
    plinth_desktop_lib::run();
}
