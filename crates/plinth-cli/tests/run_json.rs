//! `plinth run --json` and `plinth serve --json`: the event lines on stdout, `plinth status`, and `plinth stop`
//! ending the process (Windows and elsewhere: no console needed, no Ctrl+C).
//!
//! The engine is this test executable copied to `llama-server.exe`: started under that name it is a tiny
//! llama.cpp server (`--version`, `/health`). No model is run. `harness = false`, so the file has its own `main`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::Value;

fn main() {
    let me = std::env::current_exe().unwrap();
    if me.file_name().is_some_and(|n| n.to_string_lossy().to_ascii_lowercase().starts_with("llama-server")) {
        fake_engine();
        return;
    }
    run_prints_a_ready_event_and_stop_ends_it();
    println!("test run_prints_a_ready_event_and_stop_ends_it ... ok");
    serve_prints_a_ready_event_without_a_model();
    println!("test serve_prints_a_ready_event_without_a_model ... ok");
}

fn fake_engine() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("version: 1 (build 12971, commit abc1234)");
        return;
    }
    let port: u16 = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()).expect("--port");
    let exe = std::env::current_exe().unwrap();
    std::fs::write(exe.with_file_name("engine.pid"), std::process::id().to_string()).unwrap();
    let l = TcpListener::bind(("127.0.0.1", port)).expect("bind");
    for s in l.incoming().flatten() {
        let mut s = s;
        let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 2048];
        let n = s.read(&mut buf).unwrap_or(0);
        let head = String::from_utf8_lossy(&buf[..n]);
        let (status, body) = if head.starts_with("GET /health") { ("200 OK", r#"{"status":"ok"}"#) } else { ("404 Not Found", r#"{"error":"not found"}"#) };
        let _ = write!(s, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    }
}

fn write_tiny_gguf(path: &Path) {
    let mut b: Vec<u8> = Vec::new();
    b.extend_from_slice(b"GGUF");
    b.extend_from_slice(&3u32.to_le_bytes());
    b.extend_from_slice(&0u64.to_le_bytes());
    b.extend_from_slice(&1u64.to_le_bytes());
    let key = b"general.architecture";
    b.extend_from_slice(&(key.len() as u64).to_le_bytes());
    b.extend_from_slice(key);
    b.extend_from_slice(&8u32.to_le_bytes());
    b.extend_from_slice(&5u64.to_le_bytes());
    b.extend_from_slice(b"llama");
    std::fs::write(path, b).unwrap();
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

fn port_is_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

fn alive(port: u16) -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok()
}

fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let t = Instant::now();
    while t.elapsed() < timeout {
        if let Some(v) = f() {
            return Some(v);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    None
}

struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn plinth() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN"] {
        c.env_remove(k);
    }
    // the local management token goes to a throw-away Credential Manager entry, never the real one
    c.env("PLINTH_CRED_TARGET", "Plinth-test-cli");
    c
}

fn root(name: &str) -> PathBuf {
    let r = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("run-json-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&r);
    std::fs::create_dir_all(&r).unwrap();
    r
}

fn fake_build(root: &Path) -> PathBuf {
    let build = root.join("build");
    std::fs::create_dir_all(&build).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), build.join("llama-server.exe")).unwrap();
    build
}

/// stdout lines of a streaming `plinth` command, parsed; stderr kept for the failure message.
struct Stream {
    child: KillOnDrop,
    rx: mpsc::Receiver<String>,
    seen: Vec<Value>,
    threads: Vec<std::thread::JoinHandle<()>>,
    errs: mpsc::Receiver<String>,
}

fn start(mut c: Command) -> Stream {
    let mut child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("start plinth");
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let (etx, errs) = mpsc::channel();
    let t1 = std::thread::spawn(move || {
        for l in BufReader::new(out).lines().map_while(|l| l.ok()) {
            let _ = tx.send(l);
        }
    });
    let t2 = std::thread::spawn(move || {
        for l in BufReader::new(err).lines().map_while(|l| l.ok()) {
            let _ = etx.send(l);
        }
    });
    Stream { child: KillOnDrop(child), rx, seen: Vec::new(), threads: vec![t1, t2], errs }
}

impl Stream {
    /// Reads lines until an event named `name` shows up.
    fn until(&mut self, name: &str, limit: Duration) -> Value {
        let deadline = Instant::now() + limit;
        while Instant::now() < deadline {
            match self.rx.recv_timeout(Duration::from_millis(200)) {
                Ok(l) => {
                    let v: Value = serde_json::from_str(&l).unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {l:?}"));
                    assert_eq!(v["schema"], 1, "{l}");
                    assert!(v["event"].is_string(), "{l}");
                    self.seen.push(v.clone());
                    if v["event"] == name {
                        return v;
                    }
                }
                Err(_) => {
                    if let Ok(Some(st)) = self.child.0.try_wait() {
                        panic!("plinth exited early with {st} before `{name}`: {:#?}\nstderr: {:#?}", self.seen, self.errs.try_iter().collect::<Vec<_>>());
                    }
                }
            }
        }
        panic!("no `{name}` event within {limit:?}: {:#?}\nstderr: {:#?}", self.seen, self.errs.try_iter().collect::<Vec<_>>());
    }

    /// Waits for the process to end and returns its exit code; reads the rest of stdout into `seen`.
    fn finish(&mut self, limit: Duration) -> i32 {
        let st = wait_for(limit, || self.child.0.try_wait().ok().flatten()).unwrap_or_else(|| panic!("plinth did not exit within {limit:?}: {:#?}", self.seen));
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
        for l in self.rx.try_iter() {
            let v: Value = serde_json::from_str(&l).unwrap_or_else(|e| panic!("stdout line is not JSON ({e}): {l:?}"));
            assert_eq!(v["schema"], 1, "{l}");
            self.seen.push(v);
        }
        st.code().unwrap_or(-1)
    }

    fn names(&self) -> Vec<String> {
        self.seen.iter().map(|v| v["event"].as_str().unwrap().to_string()).collect()
    }
}

fn status_and_stop(url: &str, port: u16, gw_ready: &Value, s: &mut Stream) {
    // status: running, with the same pid as the ready event
    let o = plinth().args(["status", "--url", url, "--json"]).stdin(Stdio::null()).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["schema"], 1, "{v}");
    assert_eq!(v["running"], true, "{v}");
    assert_eq!(v["pid"], gw_ready["pid"], "{v}");

    // stop: the process ends by itself, exit 0, and the port is free again
    let o = plinth().args(["stop", "--url", url, "--json"]).stdin(Stdio::null()).output().unwrap();
    assert_eq!(o.status.code(), Some(0), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["schema"], 1);
    assert_eq!(v["stopped"], true, "{v}");
    let code = s.finish(Duration::from_secs(30));
    assert_eq!(code, 0, "{:#?}", s.seen);
    assert!(wait_for(Duration::from_secs(10), || (!alive(port)).then_some(())).is_some(), "gateway still answers");
    assert!(wait_for(Duration::from_secs(10), || port_is_free(port).then_some(())).is_some(), "gateway port {port} still in use");
    let names = s.names();
    assert!(names.contains(&"stopping".to_string()) && names.contains(&"stopped".to_string()), "{names:?}");
}

fn run_prints_a_ready_event_and_stop_ends_it() {
    let root = root("run");
    let build = fake_build(&root);
    let gguf = root.join("tiny.gguf");
    write_tiny_gguf(&gguf);
    let port = free_port();
    let mut c = plinth();
    c.arg("run").arg(&gguf).args(["--engine", "llama_cpp", "--ready-timeout", "60", "--json"]);
    c.arg("--library").arg(root.join("lib")).arg("--scan").arg(&build).arg("--listen").arg(format!("127.0.0.1:{port}"));
    let mut s = start(c);
    let ready = s.until("ready", Duration::from_secs(90));
    for k in ["url", "api_base", "management_url", "model", "model_path", "engine", "pid", "port", "engine_pid", "engine_port", "run_dir"] {
        assert!(ready.get(k).is_some(), "ready has no {k:?}: {ready}");
    }
    assert_eq!(ready["engine"], "llama_cpp");
    assert_eq!(ready["port"], port);
    assert_eq!(ready["url"], format!("http://127.0.0.1:{port}"));
    assert!(ready["pid"].as_u64().unwrap() > 0 && ready["engine_pid"].as_u64().unwrap() > 0);
    assert!(s.names().first().is_some_and(|n| n == "starting"), "{:?}", s.names());
    assert!(alive(port), "the gateway answers when `ready` is printed");
    let url = format!("http://127.0.0.1:{port}");
    status_and_stop(&url, port, &ready, &mut s);
    let engine_port = ready["engine_port"].as_u64().unwrap() as u16;
    assert!(wait_for(Duration::from_secs(10), || port_is_free(engine_port).then_some(())).is_some(), "engine port {engine_port} still in use");
    let _ = std::fs::remove_dir_all(&root);
}

fn serve_prints_a_ready_event_without_a_model() {
    let root = root("serve");
    let build = fake_build(&root);
    let port = free_port();
    let mut c = plinth();
    c.arg("serve").args(["--json"]);
    c.arg("--library").arg(root.join("lib")).arg("--scan").arg(&build).arg("--listen").arg(format!("127.0.0.1:{port}"));
    let mut s = start(c);
    let ready = s.until("ready", Duration::from_secs(60));
    for k in ["url", "api_base", "management_url", "model", "engine", "pid", "port"] {
        assert!(ready.get(k).is_some(), "ready has no {k:?}: {ready}");
    }
    assert!(ready["model"].is_null(), "{ready}");
    assert_eq!(ready["port"], port);
    let url = format!("http://127.0.0.1:{port}");
    status_and_stop(&url, port, &ready, &mut s);
    let _ = std::fs::remove_dir_all(&root);
}
