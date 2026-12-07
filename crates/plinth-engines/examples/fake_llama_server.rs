//! Test double for `llama-server.exe`, used by `tests/update.rs`. Not part of the product.
//!
//! It reads `fake.txt` next to itself (`build=<number>`, `mode=ok|crash|noversion|bad_chat|model_crash`) and
//! behaves like the parts of llama-server the update test needs:
//!
//! * `--version` prints `version: 1.1.0-dev (build N, commit fakeN)` on stderr;
//! * with `-m <file>`: `GET /health` answers 200 `{"status":"ok","build":N}` and
//!   `POST /v1/chat/completions` answers a one-choice JSON;
//! * without `-m` (router mode) every path answers 404, as the real server does.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
    let cfg = std::fs::read_to_string(dir.join("fake.txt")).unwrap_or_default();
    let get = |k: &str| cfg.lines().find_map(|l| l.strip_prefix(&format!("{k}="))).unwrap_or("").trim().to_string();
    let (build, mode) = (get("build"), get("mode"));

    if args.iter().any(|a| a == "--version") {
        if mode == "noversion" {
            std::process::exit(1);
        }
        eprintln!("version: 1.1.0-dev (build {build}, commit fake{build})\nbuilt with a test double");
        return;
    }
    if mode == "crash" {
        eprintln!("boom: the backend could not be initialised (simulated)");
        std::process::exit(3);
    }
    if mode == "model_crash" && args.iter().any(|a| a == "-m") {
        // starts fine as a router and passes `--version`, but dies when it is asked to load a model
        eprintln!("boom: could not load the model (simulated)");
        std::process::exit(4);
    }
    let port: u16 = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()).expect("--port");
    let has_model = args.iter().any(|a| a == "-m");
    let l = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    eprintln!("fake llama-server {build} listening on {port} (model: {has_model})");
    for s in l.incoming() {
        let Ok(mut s) = s else { continue };
        let (build, mode) = (build.clone(), mode.clone());
        std::thread::spawn(move || {
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            if r.read_line(&mut first).unwrap_or(0) == 0 {
                return;
            }
            let mut len = 0usize;
            loop {
                let mut h = String::new();
                if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; len];
            let _ = r.read_exact(&mut body);
            let (status, out) = match (first.split_whitespace().nth(1).unwrap_or(""), has_model) {
                ("/health", true) => ("200 OK", format!("{{\"status\":\"ok\",\"build\":{build}}}")),
                ("/v1/chat/completions", true) if mode == "bad_chat" => ("500 Internal Server Error", "{\"error\":\"simulated\"}".into()),
                ("/v1/chat/completions", true) => ("200 OK", "{\"choices\":[{\"message\":{\"role\":\"assistant\",\"content\":\"hello\"}}]}".into()),
                _ => ("404 Not Found", String::new()),
            };
            let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
        });
    }
}
