//! A stand-in for `strata-q4-lite.exe`, used by the capability tests (`tests/caps.rs`) and the preview test of the CLI. Not part of the
//! product, and it reads no model: the "model file" is a few bytes that say what the stand-in should answer.
//!
//! * `--info <file> --kv`: the way the real engine answers is decided by the first line of `<file>`:
//!   - a line that starts with `arch=`: the stand-in prints it as it is and exits 0 (an engine that can be asked: `images=1`, `images=0`,
//!     `mtp=1 serve=1 batch_slots=4`, whatever the test wants it to say);
//!   - the word `old`: it fails the way the released 0.1.74 does, `strata-q4-lite: unknown option <file>` on stderr and exit 2 (`--info`
//!     is a plain switch there and `--kv` is read as the cache type);
//!   - the word `silent`: exit 0 and print nothing recognisable;
//!   - the word `hang`: never answers (a test with a short timeout);
//!   - anything else: exit 3.
//! * `--features`: the answer is decided by the file `fake_strata.features` beside the program. Its first line is printed as it is when it
//!   starts with `features ` (`features vision=1 mtp=1 loop=1 parallel=1 serve=1 version=0.1.77`); the word `old` fails the way the released
//!   0.1.74 does (`strata-q4-lite: unknown option --features` on stderr, exit 2); `silent` exits 0 with nothing recognisable; `hang` never
//!   answers. With no such file the program exits 1, as it does for any question it does not know.
//! * `--startup-line <text>`: prints `<text>` the way an engine prints its facts line when it starts, and exits 0.
//!
//! Every run appends one line to `<file>.calls` (or, with no file, `fake_strata.calls` beside the program; `--features` counts only when
//! `fake_strata.features` exists), so a test can count how many
//! times the program was started. Anything else exits 1.

use std::io::Write;
use std::path::PathBuf;

fn note_call(path: PathBuf, what: &str) {
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{what}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(at) = args.iter().position(|a| a == "--startup-line") {
        let beside = std::env::current_exe().map(|p| p.with_file_name("fake_strata.calls")).unwrap_or_else(|_| PathBuf::from("fake_strata.calls"));
        note_call(beside, "startup-line");
        println!("{}", args.get(at + 1).cloned().unwrap_or_default());
        return;
    }
    if args.iter().any(|a| a == "--features") {
        let beside = std::env::current_exe().map(|p| p.with_file_name("fake_strata.features")).unwrap_or_else(|_| PathBuf::from("fake_strata.features"));
        let Ok(text) = std::fs::read_to_string(&beside) else { std::process::exit(1) };
        // only a test that set an answer is counting, so a build folder that did not opt in gets no extra file
        note_call(beside.with_file_name("fake_strata.calls"), "features");
        let first = text.lines().next().unwrap_or("").trim();
        if first.starts_with("features ") {
            println!("{first}");
        } else if first == "old" {
            eprintln!("strata-q4-lite: unknown option --features");
            std::process::exit(2);
        } else if first == "silent" {
            println!("nothing you can read");
        } else if first == "hang" {
            std::thread::sleep(std::time::Duration::from_secs(600));
        } else {
            std::process::exit(3);
        }
        return;
    }
    if let Some(at) = args.iter().position(|a| a == "--info") {
        let Some(file) = args.get(at + 1) else {
            eprintln!("strata-q4-lite: --info needs a file");
            std::process::exit(2);
        };
        let mut calls = file.clone();
        calls.push_str(".calls");
        note_call(PathBuf::from(calls), "info");
        let text = std::fs::read_to_string(file).unwrap_or_default();
        let first = text.lines().next().unwrap_or("").trim();
        if first.starts_with("arch=") {
            println!("{first}");
        } else if first == "old" {
            eprintln!("strata-q4-lite: unknown option {file}");
            std::process::exit(2);
        } else if first == "silent" {
            println!("loaded nothing, said nothing");
        } else if first == "hang" {
            std::thread::sleep(std::time::Duration::from_secs(600));
        } else {
            std::process::exit(3);
        }
        return;
    }
    eprintln!("fake-strata: not a question this stand-in knows");
    std::process::exit(1);
}
