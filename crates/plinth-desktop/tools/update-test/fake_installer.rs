// A stand-in installer for the update test: it only records that it was started and with which arguments.
// Build:  rustc -O -C target-feature=+crt-static fake_installer.rs -o fake-setup.exe
use std::io::Write;
fn main() {
    let log = std::env::var("PLINTH_FAKE_INSTALL_LOG").unwrap_or_else(|_| std::env::temp_dir().join("plinth-fake-installer.log").to_string_lossy().into_owned());
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
        let _ = writeln!(f, "installer started, args: {}", args.join(" "));
    }
}

