// Hide the console window on Windows release builds (debug builds keep it for logs).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // a conversion step of Plinth's own runs as this program started again, inside the conversion's job (see plinth_engines::native_step)
    if let Some(code) = plinth_engines::native_step::maybe_run() {
        std::process::exit(code);
    }
    plinth_desktop_lib::run();
}
