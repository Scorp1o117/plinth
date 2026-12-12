//! A stand-in for an official Basalt release executable, used by the tests of the explicit verification of a release folder.
//! It answers `--version` the way a real release does — the version alone, read from `version.txt` next to it — and nothing
//! else is started.

fn main() {
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
    let version = std::fs::read_to_string(dir.join("version.txt")).unwrap_or_else(|_| "0.0.0".into());
    match std::env::args().nth(1).as_deref() {
        Some("--version") => println!("{}", version.trim()),
        _ => std::process::exit(1),
    }
}
