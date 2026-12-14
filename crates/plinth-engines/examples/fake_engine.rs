//! A stand-in for `strata-poly.exe`, `strata-vision.exe`, `basalt.exe` and the control Python, used by the engine update tests.
//! It answers what the update's start-up test asks: `--version`, `--help`, `--list-flags` and `-c`. The version it reports is the
//! text of `version.txt` next to it.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.to_path_buf())).unwrap_or_default();
    let version = std::fs::read_to_string(dir.join("version.txt")).unwrap_or_else(|_| "0.0.0".into());
    match args.first().map(String::as_str) {
        Some("--version") => println!("fake-engine {}", version.trim()),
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
