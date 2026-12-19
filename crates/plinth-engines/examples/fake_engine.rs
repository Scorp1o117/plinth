//! A stand-in for `strata-poly.exe`, `strata-vision.exe`, `basalt.exe` and the control Python, used by the engine update tests.
//! It answers what the update's start-up test asks: `--version`, `--help`, `--list-flags`, `-c`, and a launch with
//! `--model ...`. The version it reports is the text of `version.txt` next to it. For tests that must observe the final
//! executable path and arguments, a `fake_capture.txt` beside it names a file this process appends its path and argv to.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().ok();
    let dir = exe.as_ref().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
    // Test-only capture: a package may carry `fake_capture.txt` naming a file outside the build folder. Every real
    // invocation records its own path and argv there, so a test can assert the executable the updater and preview
    // actually name without adding a file to the build folder that its install manifest would not know about.
    if let Some(target) = std::fs::read_to_string(dir.join("fake_capture.txt")).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&target) {
            let path = exe.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
            let _ = writeln!(f, "{path}\t{}", args.join("\u{1f}"));
        }
    }
    let version = std::fs::read_to_string(dir.join("version.txt")).unwrap_or_else(|_| "0.0.0".into());
    match args.first().map(String::as_str) {
        Some("--version") => println!("fake-engine {}", version.trim()),
        Some("--model") => println!("fake strata engine started"),
        _ if args.iter().any(|a| a == "--model" || a == "--pack") => println!("fake strata engine started"),
        Some("--help") => {
            println!("usage: strata-poly --model FILE.gguf (--serve | --tokens ID,ID,...)");
            std::process::exit(2);
        }
        Some("-B") => {
            let script = std::fs::read_to_string(&args[1]).unwrap();
            if !script.contains("incompatible") { println!("--gguf --out --no-vision --compat-bf16 --mmproj --verify"); }
        }
        Some("--list-flags") => println!("--model --serve --adapt-decay\n--adapt-every"),
        Some("-c") => println!("3"),
        _ => std::process::exit(1),
    }
}
