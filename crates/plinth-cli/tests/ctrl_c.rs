//! Automated test of the Ctrl+C stop path of `plinth run` (Windows).
//!
//! Real Ctrl+C: the test starts `plinth run` in its own console window (`CREATE_NEW_CONSOLE`),
//! waits for "Press Ctrl+C", attaches to that console and sends `CTRL_C_EVENT`, exactly what the
//! keyboard does. It then checks that plinth stopped the engine ("Stopped ..."), exited with code
//! 0, left the engine's port free and no engine process behind.
//!
//! The engine is this very test executable copied to `llama-server.exe`: when started under that
//! name it behaves as a tiny llama.cpp server (`--version`, `/health`). `harness = false`, so the
//! file has its own `main`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn main() {
    let me = std::env::current_exe().unwrap();
    if me.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("llama-server.exe")) {
        fake_engine();
        return;
    }
    #[cfg(windows)]
    {
        windows_test::run();
        println!("test ctrl_c_stops_the_engine_and_exits_cleanly ... ok");
    }
    #[cfg(not(windows))]
    println!("ctrl_c test: Windows only, skipped");
}

/// A minimal llama-server: answers `--version`, otherwise listens and answers `/health`.
fn fake_engine() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version") {
        println!("version: 1 (build 12971, commit abc1234)");
        return;
    }
    let port: u16 = args.iter().position(|a| a == "--port").and_then(|i| args.get(i + 1)).and_then(|p| p.parse().ok()).expect("--port");
    // the test reads this file to know which process to look for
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

/// A GGUF header with one key (`general.architecture = llama`) and no tensors.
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

fn pid_alive(pid: u32) -> bool {
    let out = Command::new("tasklist").args(["/FI", &format!("PID eq {pid}"), "/NH"]).output().unwrap();
    String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
}

#[allow(dead_code)]
fn get(port: u16, path: &str) -> Option<String> {
    let mut s = TcpStream::connect(("127.0.0.1", port)).ok()?;
    write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    Some(out)
}

#[allow(dead_code)]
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

#[cfg(windows)]
mod windows_test {
    use super::*;
    use std::os::windows::process::CommandExt;
    use std::sync::mpsc;

    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

    extern "system" {
        fn FreeConsole() -> i32;
        fn AttachConsole(pid: u32) -> i32;
        fn SetConsoleCtrlHandler(handler: Option<unsafe extern "system" fn(u32) -> i32>, add: i32) -> i32;
        fn GenerateConsoleCtrlEvent(event: u32, group: u32) -> i32;
    }

    /// Sends a real CTRL_C_EVENT to the console that `pid` runs in, without hurting this process.
    fn send_ctrl_c(pid: u32) {
        unsafe {
            FreeConsole();
            assert_ne!(AttachConsole(pid), 0, "AttachConsole failed: {}", std::io::Error::last_os_error());
            // this process ignores the event it is about to send
            SetConsoleCtrlHandler(None, 1);
            assert_ne!(GenerateConsoleCtrlEvent(0, 0), 0, "GenerateConsoleCtrlEvent failed");
            std::thread::sleep(Duration::from_millis(300));
            FreeConsole();
            AttachConsole(u32::MAX); // back to the parent's console, if there was one
            SetConsoleCtrlHandler(None, 0);
        }
    }

    /// Makes sure a failed assertion does not leave `plinth` (and its engine) running.
    struct KillOnDrop(std::process::Child);

    impl std::ops::Deref for KillOnDrop {
        type Target = std::process::Child;
        fn deref(&self) -> &Self::Target {
            &self.0
        }
    }

    impl std::ops::DerefMut for KillOnDrop {
        fn deref_mut(&mut self) -> &mut Self::Target {
            &mut self.0
        }
    }

    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            if matches!(self.0.try_wait(), Ok(None)) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    pub fn run() {
        let root: PathBuf = std::env::temp_dir().join(format!("plinth-ctrlc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let build = root.join("build");
        std::fs::create_dir_all(&build).unwrap();
        let engine_exe = build.join("llama-server.exe");
        std::fs::copy(std::env::current_exe().unwrap(), &engine_exe).unwrap();
        let gguf = root.join("tiny.gguf");
        write_tiny_gguf(&gguf);
        let gw_port = free_port();

        let child = Command::new(env!("CARGO_BIN_EXE_plinth"))
            .arg("run")
            .arg(&gguf)
            .args(["--engine", "llama_cpp", "--ready-timeout", "60"])
            .arg("--library")
            .arg(root.join("lib"))
            .arg("--scan")
            .arg(&build)
            .arg("--listen")
            .arg(format!("127.0.0.1:{gw_port}"))
            .env("PLINTH_CRED_TARGET", "Plinth-test-cli")
            .creation_flags(CREATE_NEW_CONSOLE)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start plinth");
        let pid = child.id();
        let mut child = KillOnDrop(child);

        // collect output on threads so the pipes never fill up
        let (tx, rx) = mpsc::channel::<String>();
        let out = child.stdout.take().unwrap();
        let tx2 = tx.clone();
        let t1 = std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(|l| l.ok()) {
                let _ = tx2.send(l);
            }
        });
        let err = child.stderr.take().unwrap();
        let t2 = std::thread::spawn(move || {
            for l in BufReader::new(err).lines().map_while(|l| l.ok()) {
                let _ = tx.send(format!("[stderr] {l}"));
            }
        });
        let mut lines: Vec<String> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(90);
        let mut ready = false;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(l) => {
                    ready = l.contains("Press Ctrl+C");
                    lines.push(l);
                    if ready {
                        break;
                    }
                }
                Err(_) => {
                    if let Ok(Some(st)) = child.try_wait() {
                        panic!("plinth exited early with {st}: {lines:#?}");
                    }
                }
            }
        }
        if !ready {
            let _ = child.kill();
            panic!("plinth never said it was ready: {lines:#?}");
        }
        // the engine runs from its hardlinked copy in the library, so the pid file is written there
        let engine_pid: u32 = wait_for(Duration::from_secs(10), || {
            std::fs::read_dir(root.join("lib/engines/llama_cpp")).ok()?.flatten().find_map(|e| std::fs::read_to_string(e.path().join("engine.pid")).ok())
        })
        .expect("engine pid file")
        .trim()
        .parse()
        .unwrap();
        assert!(pid_alive(engine_pid), "the fake engine should be running before Ctrl+C");
        let engine_port: u16 = lines
            .iter()
            .find_map(|l| l.strip_prefix("Command: "))
            .and_then(|c| c.split_whitespace().skip_while(|w| *w != "--port").nth(1).and_then(|p| p.parse().ok()))
            .expect("engine port in the Command line");
        assert!(!port_is_free(engine_port), "the engine's port should be taken while it runs");

        send_ctrl_c(pid);

        let status = wait_for(Duration::from_secs(30), || child.try_wait().ok().flatten());
        let status = match status {
            Some(s) => s,
            None => {
                let _ = child.kill();
                panic!("plinth did not exit within 30 s of Ctrl+C: {lines:#?}");
            }
        };
        let _ = t1.join();
        let _ = t2.join();
        while let Ok(l) = rx.try_recv() {
            lines.push(l);
        }
        assert!(status.success(), "plinth exit status {status}: {lines:#?}");
        assert!(lines.iter().any(|l| l.starts_with("Stopped ") && l.contains("is free")), "no 'Stopped' line: {lines:#?}");
        assert!(wait_for(Duration::from_secs(10), || port_is_free(engine_port).then_some(())).is_some(), "engine port {engine_port} still in use");
        assert!(wait_for(Duration::from_secs(10), || port_is_free(gw_port).then_some(())).is_some(), "gateway port {gw_port} still in use");
        assert!(wait_for(Duration::from_secs(10), || (!pid_alive(engine_pid)).then_some(())).is_some(), "engine process {engine_pid} is still running");
        let _ = std::fs::remove_dir_all(&root);
    }
}
