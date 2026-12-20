//! Portable test double for `llama-server --help` / `--list-devices`. Not part of the product.
//!
//! Reads `fake-probe.txt` next to itself (`help=...`, `help_exit=...`, `list=...`, `list_exit=...`)
//! and appends every invocation to `probe-calls.log` in the same folder. The file is read on every
//! run, so a test can restore a "missing library" answer without changing the executable.

use std::io::Write;

const DEVICE_NAME: &str = "RTX 397 Fixture";

fn main() {
    let exe = std::env::current_exe().unwrap();
    let dir = exe.parent().unwrap();
    let log = dir.join("probe-calls.log");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&log) {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let _ = writeln!(f, "ARGS {}", args.join(" "));
    }
    let cfg = std::fs::read_to_string(dir.join("fake-probe.txt")).unwrap_or_default();
    let get = |key: &str| {
        cfg.lines()
            .find_map(|line| line.strip_prefix(&format!("{key}=")))
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let arg = std::env::args().nth(1).unwrap_or_default();
    let (mode, exit) = match arg.as_str() {
        "--help" => (get("help"), get("help_exit")),
        "--list-devices" => (get("list"), get("list_exit")),
        _ => panic!("unexpected argument {arg}"),
    };
    match mode.as_str() {
        "multi" => {
            let help = "  --list-devices          list available devices\n\
                        -dev,  --device <dev1,dev2,..>          comma-separated list of devices to use for offloading";
            if get("help_stderr") == "1" {
                eprintln!("{help}");
            } else {
                println!("{help}");
            }
        }
        "single" => println!("  --device N             the graphics card to use (default: 0)"),
        "unrelated" => println!("  --threads N            number of threads"),
        "two" => {
            println!("Available devices:");
            println!("  CUDA0: {DEVICE_NAME} (16275 MiB, 6000 MiB free)");
            println!("  CUDA1: {DEVICE_NAME} (16275 MiB, 6000 MiB free)");
        }
        "error" => eprintln!("error while loading shared libraries: libplinth_probe_private.so: cannot open shared object file: No such file or directory"),
        "silent" => {}
        _ => panic!("unknown probe mode {mode}"),
    }
    std::process::exit(exit.parse().unwrap());
}
