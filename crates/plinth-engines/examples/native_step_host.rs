//! A stand-in for `plinth` and the desktop app as the host of Plinth's own conversion steps: like them, it calls
//! `native_step::maybe_run` first thing in `main`. The native-step test starts it (suspended, inside a job) as the helper.

fn main() {
    if let Some(code) = plinth_engines::native_step::maybe_run() {
        std::process::exit(code);
    }
    println!("not the helper");
}
