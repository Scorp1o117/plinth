//! Process-level synthetic verification of the `--mcp-stdio` entry.
//!
//! Run: cargo test -p plinth-desktop --test mcp_stdio_process -- --nocapture
//! The parent test binary spawns itself in child mode, where it runs the real
//! production `serve` loop over stdin/stdout with a synthetic snapshot and a
//! scripted presenter. No real profile, credential, network service, UI dialog
//! or external command is touched.

use plinth_desktop_lib::mcp_stdio::{serve, Presenter, PromptAnswer, Snapshot, SnapshotSource};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

const CANARY: &str = "PRIVATE_MCP_STDIO_CANARY";
const MODEL_A: &str = "演示/模型 v2";
const MODEL_B: &str = "cloud/model";
const WAIT: Duration = Duration::from_secs(10);

fn synthetic_snapshot() -> Value {
    json!({
        "object": "list",
        "token": CANARY,
        "data": [
            {
                "id": MODEL_A,
                "loaded": true,
                "instance": CANARY,
                "architecture": {
                    "input_modalities": ["image", "text", "image"],
                    "extra": CANARY
                }
            },
            {
                "id": MODEL_B,
                "architecture": { "input_modalities": ["audio", "video"] }
            },
            {
                "id": "sk-PRIVATE_MCP_STDIO_CANARY",
                "architecture": { "input_modalities": ["text"] }
            }
        ]
    })
}

struct FixedSource {
    snapshot: Value,
    fingerprint: [u8; 32],
}

impl SnapshotSource for FixedSource {
    fn load(&self) -> Result<Snapshot, ()> {
        Ok(Snapshot {
            value: self.snapshot.clone(),
            fingerprint: self.fingerprint,
        })
    }
}

struct FileSource {
    path: PathBuf,
}

impl SnapshotSource for FileSource {
    fn load(&self) -> Result<Snapshot, ()> {
        let bytes = std::fs::read(&self.path).map_err(|_| ())?;
        let value: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let fingerprint: [u8; 32] = hasher.finalize().into();
        Ok(Snapshot { value, fingerprint })
    }
}

enum Mode {
    Confirm,
    Cancel,
    Unavailable,
    WaitCancel {
        ready: PathBuf,
    },
    WaitFlag {
        ready: PathBuf,
        flag: PathBuf,
    },
}

struct ScriptedPresenter {
    log: Option<PathBuf>,
    mode: Mode,
}

impl ScriptedPresenter {
    fn log(&self, text: &str) {
        if let Some(path) = &self.log {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .expect("prompt log");
            file.write_all(b"---PROMPT---\n").unwrap();
            file.write_all(text.as_bytes()).unwrap();
            file.write_all(b"\n---END---\n").unwrap();
        }
    }
}

impl Presenter for ScriptedPresenter {
    fn confirm(&self, text: &str, live: Arc<dyn Fn() -> bool + Send + Sync>) -> PromptAnswer {
        self.log(text);
        match &self.mode {
            Mode::Confirm => PromptAnswer::Confirmed,
            Mode::Cancel => PromptAnswer::Cancelled,
            Mode::Unavailable => PromptAnswer::Unavailable,
            Mode::WaitCancel { ready } => {
                let _ = std::fs::write(ready, b"ready");
                while live() {
                    thread::sleep(Duration::from_millis(5));
                }
                PromptAnswer::Cancelled
            }
            Mode::WaitFlag { ready, flag } => {
                let _ = std::fs::write(ready, b"ready");
                loop {
                    if !live() {
                        return PromptAnswer::Cancelled;
                    }
                    if flag.exists() {
                        return PromptAnswer::Confirmed;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
}

fn child_main() {
    let scenario = std::env::var("PLINTH_MCP_SCENARIO").expect("scenario");
    let log = std::env::var_os("PLINTH_MCP_PROMPT_LOG").map(PathBuf::from);
    let ready = std::env::var_os("PLINTH_MCP_READY")
        .map(PathBuf::from)
        .unwrap_or_default();
    let flag = std::env::var_os("PLINTH_MCP_FLAG")
        .map(PathBuf::from)
        .unwrap_or_default();
    let mode = match scenario.as_str() {
        "confirm" => Mode::Confirm,
        "cancel" => Mode::Cancel,
        "unavailable" => Mode::Unavailable,
        "block" => Mode::WaitCancel { ready },
        "config_switch" => Mode::WaitFlag { ready, flag },
        other => panic!("unknown scenario {other}"),
    };
    let source: Arc<dyn SnapshotSource> = if scenario == "config_switch" {
        Arc::new(FileSource {
            path: PathBuf::from(std::env::var_os("PLINTH_MCP_SNAPSHOT").expect("snapshot path")),
        })
    } else {
        Arc::new(FixedSource {
            snapshot: synthetic_snapshot(),
            fingerprint: [7; 32],
        })
    };
    let presenter: Arc<dyn Presenter> = Arc::new(ScriptedPresenter { log, mode });
    let input: Box<dyn BufRead + Send> = Box::new(BufReader::new(std::io::stdin()));
    let output: Arc<Mutex<Box<dyn Write + Send>>> =
        Arc::new(Mutex::new(Box::new(std::io::stdout())));
    let code = serve(input, output, source, presenter);
    std::process::exit(code);
}

enum Line {
    Json(Value),
    Bad(String),
}

struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    rx: mpsc::Receiver<Line>,
}

fn clean_plinth_env(command: &mut Command) {
    for key in [
        "PLINTH_DATA_DIR",
        "PLINTH_CRED_TARGET",
        "PLINTH_LIBRARY",
        "PLINTH_SETTINGS",
        "PLINTH_JSON",
        "PLINTH_MCP_CHILD",
        "PLINTH_MCP_SCENARIO",
        "PLINTH_MCP_PROMPT_LOG",
        "PLINTH_MCP_READY",
        "PLINTH_MCP_FLAG",
        "PLINTH_MCP_SNAPSHOT",
    ] {
        command.env_remove(key);
    }
}

impl Client {
    fn spawn(scenario: &str, env: &[(&str, PathBuf)]) -> Self {
        let mut command = Command::new(std::env::current_exe().expect("current test binary"));
        clean_plinth_env(&mut command);
        command
            .env("PLINTH_MCP_CHILD", "1")
            .env("PLINTH_MCP_SCENARIO", scenario);
        for (key, value) in env {
            command.env(key, value);
        }
        Self::from_command(command)
    }

    fn from_command(mut command: Command) -> Self {
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command.spawn().expect("spawn child");
        let stdin = child.stdin.take().expect("child stdin");
        let stdout = child.stdout.take().expect("child stdout");
        let (sender, receiver) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let item = match serde_json::from_str::<Value>(trimmed) {
                    Ok(value) => Line::Json(value),
                    Err(_) => Line::Bad(trimmed.to_string()),
                };
                if sender.send(item).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin: Some(stdin),
            rx: receiver,
        }
    }

    fn send(&mut self, value: Value) {
        let stdin = self.stdin.as_mut().expect("stdin open");
        serde_json::to_writer(&mut *stdin, &value).expect("write request");
        stdin.write_all(b"\n").expect("newline");
        stdin.flush().expect("flush");
    }

    fn recv_id(&self, id: Value, timeout: Duration) -> Value {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .unwrap_or(Duration::ZERO);
            let line = self
                .rx
                .recv_timeout(remaining)
                .unwrap_or_else(|_| panic!("timeout waiting for id {id}"));
            match line {
                Line::Json(value) if value.get("id") == Some(&id) => return value,
                Line::Json(value) => panic!("unexpected response before id {id}: {value}"),
                Line::Bad(line) => panic!("non-JSON on MCP stdout: {line}"),
            }
        }
    }

    fn next_message(&self, timeout: Duration) -> Value {
        match self
            .rx
            .recv_timeout(timeout)
            .unwrap_or_else(|_| panic!("timeout waiting for next response"))
        {
            Line::Json(value) => value,
            Line::Bad(line) => panic!("non-JSON on MCP stdout: {line}"),
        }
    }

    fn expect_silence(&self, timeout: Duration) {
        match self.rx.recv_timeout(timeout) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Ok(Line::Json(value)) => panic!("unexpected response: {value}"),
            Ok(Line::Bad(line)) => panic!("non-JSON on MCP stdout: {line}"),
            Err(mpsc::RecvTimeoutError::Disconnected) => panic!("child stdout closed"),
        }
    }

    fn close_stdin(&mut self) {
        self.stdin.take();
    }

    fn wait_exit(&mut self) -> std::process::ExitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                panic!("child did not exit");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn drain(&self) -> Vec<Value> {
        let mut out = Vec::new();
        loop {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(Line::Json(value)) => out.push(value),
                Ok(Line::Bad(line)) => panic!("non-JSON on MCP stdout: {line}"),
                Err(mpsc::RecvTimeoutError::Timeout)
                | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        out
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn initialize(client: &mut Client) {
    client.send(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "synthetic-fixture", "version": "1" }
        }
    }));
    let response = client.recv_id(json!(1), WAIT);
    assert_eq!(response["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(response["result"]["capabilities"]["tools"]["listChanged"], false);
    assert_eq!(response["result"]["serverInfo"]["name"], "plinth-desktop");
    assert!(!response.to_string().contains(CANARY));
    client.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
}

fn wait_for_file(path: &std::path::Path) {
    let deadline = Instant::now() + WAIT;
    while !path.exists() {
        if Instant::now() >= deadline {
            panic!("timed out waiting for {}", path.display());
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn tool_call(id: Value, arguments: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "tools/call",
        "params": { "name": "plinth_list_models", "arguments": arguments }
    })
}

fn test_confirm_prompts_and_one_shot() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("prompts.log");
    let mut client = Client::spawn("confirm", &[("PLINTH_MCP_PROMPT_LOG", log.clone())]);
    initialize(&mut client);

    client.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let list = client.recv_id(json!(2), WAIT);
    assert_eq!(list["result"]["tools"][0]["name"], "plinth_list_models");
    assert!(!list.to_string().contains(CANARY));
    let first_prompt = std::fs::read_to_string(&log).expect("prompt log");
    assert_eq!(first_prompt.matches("---PROMPT---").count(), 1);
    assert!(first_prompt.contains("请求 / Request: tools/list"));
    assert!(first_prompt.contains("工具 / Tool: plinth_list_models"));
    assert!(first_prompt.contains("参数 / Arguments: {}"));
    assert!(first_prompt.contains(MODEL_A));
    assert!(first_prompt.contains("text, image"));
    assert!(first_prompt.contains(MODEL_B));
    assert!(first_prompt.contains("audio, video"));
    assert!(!first_prompt.contains(CANARY));
    assert!(!first_prompt.contains("sk-PRIVATE_MCP_STDIO_CANARY"));

    client.send(tool_call(json!(3), json!({})));
    let call = client.recv_id(json!(3), WAIT);
    let expected = json!({ "models": [
        { "id": MODEL_A, "input_modalities": ["text", "image"] },
        { "id": MODEL_B, "input_modalities": ["audio", "video"] }
    ]});
    assert_eq!(call["result"]["structuredContent"], expected);
    assert_eq!(
        serde_json::from_str::<Value>(call["result"]["content"][0]["text"].as_str().unwrap()).unwrap(),
        expected
    );
    assert!(!call.to_string().contains(CANARY));
    assert!(!call.to_string().contains("sk-PRIVATE_MCP_STDIO_CANARY"));
    let prompts = std::fs::read_to_string(&log).expect("prompt log");
    assert_eq!(prompts.matches("---PROMPT---").count(), 2);
    let call_prompt = prompts.rsplit("---PROMPT---").next().unwrap();
    assert!(call_prompt.contains("请求 / Request: tools/call"));
    assert!(call_prompt.contains("工具 / Tool: plinth_list_models"));
    assert!(call_prompt.contains("参数 / Arguments: {}"));
    assert!(call_prompt.contains(MODEL_A));
    assert!(call_prompt.contains("text, image"));
    assert!(call_prompt.contains(MODEL_B));
    assert!(call_prompt.contains("audio, video"));
    assert!(!call_prompt.contains(CANARY));

    client.send(tool_call(json!(4), json!({ "extra": CANARY })));
    let invalid = client.recv_id(json!(4), WAIT);
    assert_eq!(invalid["error"]["code"], -32602);
    assert!(!invalid.to_string().contains(MODEL_A));
    assert_eq!(
        std::fs::read_to_string(&log).unwrap().matches("---PROMPT---").count(),
        2,
        "an invalid call must not open a prompt"
    );

    // Every new call asks again and executes exactly once for that confirmation.
    client.send(tool_call(json!(5), json!({})));
    let second = client.recv_id(json!(5), WAIT);
    assert_eq!(second["result"]["structuredContent"], expected);
    assert_eq!(std::fs::read_to_string(&log).unwrap().matches("---PROMPT---").count(), 3);

    client.close_stdin();
    assert!(client.wait_exit().success());
    assert!(client.drain().is_empty());
}

fn test_user_cancel_and_unavailable_never_disclose() {
    for scenario in ["cancel", "unavailable"] {
        let mut client = Client::spawn(scenario, &[]);
        initialize(&mut client);
        client.send(tool_call(json!("c1"), json!({})));
        let response = client.recv_id(json!("c1"), WAIT);
        assert_eq!(response["error"]["code"], -32003, "{scenario}");
        assert_eq!(response["error"]["message"], "Confirmation was not granted");
        assert!(!response.to_string().contains(MODEL_A));
        assert!(!response.to_string().contains(CANARY));
        client.send(json!({ "jsonrpc": "2.0", "id": "l1", "method": "tools/list" }));
        let list = client.recv_id(json!("l1"), WAIT);
        assert_eq!(list["result"]["tools"], json!([]));
        assert!(!list.to_string().contains(MODEL_A));
        client.close_stdin();
        assert!(client.wait_exit().success());
        assert!(client.drain().iter().all(|v| !v.to_string().contains(MODEL_A) && !v.to_string().contains(CANARY)));
    }
}

fn test_cancellation_notification_stops_prompt_without_disclosure() {
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let mut client = Client::spawn("block", &[("PLINTH_MCP_READY", ready.clone())]);
    initialize(&mut client);
    client.send(tool_call(json!("c1"), json!({})));
    wait_for_file(&ready);
    client.expect_silence(Duration::from_millis(150));
    client.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": "c1", "reason": "synthetic cancel" }
    }));
    client.send(json!({ "jsonrpc": "2.0", "id": 9, "method": "ping" }));
    let ping = client.recv_id(json!(9), WAIT);
    assert_eq!(ping["result"], json!({}));
    assert!(!ping.to_string().contains(MODEL_A));
    client.close_stdin();
    assert!(client.wait_exit().success());
    let rest = client.drain();
    assert!(rest.iter().all(|v| v.get("id") != Some(&json!("c1"))));
    assert!(rest.iter().all(|v| !v.to_string().contains(MODEL_A) && !v.to_string().contains(CANARY)));
}

fn test_stdin_close_while_prompt_open_never_discloses() {
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let mut client = Client::spawn("block", &[("PLINTH_MCP_READY", ready.clone())]);
    initialize(&mut client);
    client.send(tool_call(json!("c1"), json!({})));
    wait_for_file(&ready);
    client.close_stdin();
    assert!(client.wait_exit().success());
    let rest = client.drain();
    assert!(rest.iter().all(|v| !v.to_string().contains(MODEL_A) && !v.to_string().contains(CANARY)));
}

fn test_config_switch_during_prompt_never_discloses() {
    let dir = tempfile::tempdir().unwrap();
    let snapshot = dir.path().join("snapshot.json");
    let ready = dir.path().join("ready");
    let flag = dir.path().join("confirm");
    std::fs::write(&snapshot, serde_json::to_vec(&synthetic_snapshot()).unwrap()).unwrap();
    let mut client = Client::spawn(
        "config_switch",
        &[
            ("PLINTH_MCP_SNAPSHOT", snapshot.clone()),
            ("PLINTH_MCP_READY", ready.clone()),
            ("PLINTH_MCP_FLAG", flag.clone()),
        ],
    );
    initialize(&mut client);
    client.send(tool_call(json!("s1"), json!({})));
    wait_for_file(&ready);
    let changed = json!({
        "object": "list",
        "data": [{ "id": "changed/model", "architecture": { "input_modalities": ["text"] } }]
    });
    std::fs::write(&snapshot, serde_json::to_vec(&changed).unwrap()).unwrap();
    std::fs::write(&flag, b"confirm").unwrap();
    let response = client.recv_id(json!("s1"), WAIT);
    assert_eq!(response["error"]["code"], -32003);
    assert_eq!(response["error"]["message"], "Configuration changed");
    let text = response.to_string();
    assert!(!text.contains(MODEL_A));
    assert!(!text.contains("changed/model"));
    assert!(!text.contains(CANARY));
    client.close_stdin();
    assert!(client.wait_exit().success());
    assert!(client.drain().iter().all(|v| !v.to_string().contains(MODEL_A) && !v.to_string().contains("changed/model")));
}

fn test_full_queue_admitted_cancellation_never_discloses() {
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let mut client = Client::spawn("block", &[("PLINTH_MCP_READY", ready.clone())]);
    initialize(&mut client);
    client.send(tool_call(json!("hold"), json!({})));
    wait_for_file(&ready);

    for id in 1..=256_i64 {
        client.send(json!({ "jsonrpc": "2.0", "id": id, "method": "ping" }));
    }
    client.send(json!({ "jsonrpc": "2.0", "id": 257, "method": "ping" }));
    let full = client.recv_id(json!(257), WAIT);
    assert_eq!(full["error"]["code"], -32000);
    assert_eq!(full["error"]["message"], "Request queue full");
    assert!(!full.to_string().contains(MODEL_A));

    // Both an admitted queued request (id 128) and the active prompt are
    // cancelled while the pending queue is at its 256-entry capacity.
    client.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": 128 }
    }));
    client.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": "hold" }
    }));

    let mut seen = std::collections::HashSet::new();
    for _ in 0..255 {
        let response = client.next_message(WAIT);
        assert!(
            response.get("id") != Some(&json!("hold")),
            "cancelled active request responded: {response}"
        );
        let id = response
            .get("id")
            .and_then(Value::as_i64)
            .expect("numeric queued ping id");
        assert_ne!(id, 128, "cancelled admitted request received a response");
        assert!((1..=256).contains(&id));
        assert_eq!(response["result"], json!({}));
        assert!(seen.insert(id));
        assert!(!response.to_string().contains(MODEL_A));
        assert!(!response.to_string().contains(CANARY));
    }
    assert_eq!(seen.len(), 255);
    assert!(!seen.contains(&128));

    client.send(json!({ "jsonrpc": "2.0", "id": 300, "method": "ping" }));
    let done = client.recv_id(json!(300), WAIT);
    assert_eq!(done["result"], json!({}));
    client.close_stdin();
    assert!(client.wait_exit().success());
    let rest = client.drain();
    assert!(rest.iter().all(|v| v.get("id") != Some(&json!("hold")) && v.get("id") != Some(&json!(128))));
    assert!(rest.iter().all(|v| !v.to_string().contains(MODEL_A) && !v.to_string().contains(CANARY)));
}

fn test_real_binary_entry_with_no_gateway_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("settings.json"),
        br#"{"gateway_port":65533}"#,
    )
    .unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_plinth-desktop"));
    clean_plinth_env(&mut command);
    command
        .arg("--mcp-stdio")
        .env("PLINTH_DATA_DIR", dir.path())
        .env(
            "PLINTH_CRED_TARGET",
            format!("Plinth-mcp-process-synthetic-{}", std::process::id()),
        );
    let mut client = Client::from_command(command);
    initialize(&mut client);
    client.send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list" }));
    let list = client.recv_id(json!(2), WAIT);
    assert_eq!(list["result"]["tools"], json!([]));
    client.send(tool_call(json!(3), json!({})));
    let call = client.recv_id(json!(3), WAIT);
    assert_eq!(call["error"]["code"], -32001);
    assert_eq!(call["error"]["message"], "Model discovery not authorized");
    assert!(!call.to_string().contains(MODEL_A));
    assert!(!call.to_string().contains(CANARY));
    client.close_stdin();
    assert!(client.wait_exit().success());
    assert!(client.drain().is_empty());
}

fn test_active_duplicate_id_rejected_without_cancellation_leak() {
    let dir = tempfile::tempdir().unwrap();
    let ready = dir.path().join("ready");
    let mut client = Client::spawn("block", &[("PLINTH_MCP_READY", ready.clone())]);
    initialize(&mut client);
    client.send(tool_call(json!("hold-dup"), json!({})));
    wait_for_file(&ready);

    // Duplicate of the active id is rejected while the original prompt is open.
    client.send(tool_call(json!("hold-dup"), json!({})));
    let duplicate = client.recv_id(json!("hold-dup"), WAIT);
    assert_eq!(duplicate["error"]["code"], -32600);
    assert_eq!(duplicate["error"]["message"], "Invalid Request");
    assert!(!duplicate.to_string().contains(MODEL_A));
    assert!(!duplicate.to_string().contains(CANARY));

    // The original active request can still be cancelled; no result may follow.
    client.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": "hold-dup" }
    }));
    client.send(json!({ "jsonrpc": "2.0", "id": 300, "method": "ping" }));
    let ping = client.recv_id(json!(300), WAIT);
    assert_eq!(ping["result"], json!({}));
    assert!(!ping.to_string().contains(MODEL_A));
    client.close_stdin();
    assert!(client.wait_exit().success());
    let rest = client.drain();
    assert!(rest.iter().all(|v| v.get("id") != Some(&json!("hold-dup"))));
    assert!(rest.iter().all(|v| !v.to_string().contains(MODEL_A) && !v.to_string().contains(CANARY)));
}

fn test_invalid_ids_never_prompt_or_disclose() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("prompts.log");
    let mut client = Client::spawn("confirm", &[("PLINTH_MCP_PROMPT_LOG", log.clone())]);
    initialize(&mut client);

    for request in [
        json!({ "jsonrpc": "2.0", "id": null, "method": "tools/list", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": {}, "method": "tools/list", "params": {} }),
        json!({ "jsonrpc": "2.0", "id": 1.5, "method": "tools/list", "params": {} }),
    ] {
        client.send(request);
        let response = client.next_message(WAIT);
        assert_eq!(response["id"], Value::Null);
        assert_eq!(response["error"]["code"], -32600);
        assert_eq!(response["error"]["message"], "Invalid Request");
        assert!(!response.to_string().contains(MODEL_A));
        assert!(!response.to_string().contains(CANARY));
    }

    // A notification without an id is skipped without a response or prompt.
    client.send(json!({ "jsonrpc": "2.0", "method": "tools/list", "params": {} }));
    client.send(json!({ "jsonrpc": "2.0", "id": 77, "method": "ping" }));
    let ping = client.next_message(WAIT);
    assert_eq!(ping["id"], 77);
    assert_eq!(ping["result"], json!({}));
    assert!(!ping.to_string().contains(MODEL_A));
    assert!(!ping.to_string().contains(CANARY));
    assert!(
        !log.exists() || std::fs::read_to_string(&log).unwrap().is_empty(),
        "invalid-id requests must not open a prompt"
    );
    client.close_stdin();
    assert!(client.wait_exit().success());
    assert!(client.drain().iter().all(|v| !v.to_string().contains(MODEL_A) && !v.to_string().contains(CANARY)));
}

fn test_completed_id_is_reusable_without_stale_cancel() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("prompts.log");
    let mut client = Client::spawn("confirm", &[("PLINTH_MCP_PROMPT_LOG", log.clone())]);
    initialize(&mut client);
    let id = json!("reuse-1");
    client.send(json!({ "jsonrpc": "2.0", "id": id, "method": "tools/list" }));
    let list = client.recv_id(id.clone(), WAIT);
    assert_eq!(list["result"]["tools"][0]["name"], "plinth_list_models");

    // Reuse the id immediately after receiving the response, with no
    // intervening ping or sleep; observing the response must retire the id.
    client.send(tool_call(id.clone(), json!({})));
    let call = client.recv_id(id.clone(), WAIT);
    assert_eq!(
        call["result"]["structuredContent"],
        json!({ "models": [
            { "id": MODEL_A, "input_modalities": ["text", "image"] },
            { "id": MODEL_B, "input_modalities": ["audio", "video"] }
        ]})
    );
    assert!(!call.to_string().contains(CANARY));

    // A stale cancel for a completed id must not poison a later reuse.
    client.send(json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": { "requestId": id }
    }));
    client.send(tool_call(id.clone(), json!({})));
    let again = client.recv_id(id.clone(), WAIT);
    assert_eq!(
        again["result"]["structuredContent"],
        json!({ "models": [
            { "id": MODEL_A, "input_modalities": ["text", "image"] },
            { "id": MODEL_B, "input_modalities": ["audio", "video"] }
        ]})
    );
    assert!(!again.to_string().contains(CANARY));
    client.close_stdin();
    assert!(client.wait_exit().success());
    assert!(client.drain().is_empty());
}

fn main() {
    if std::env::var_os("PLINTH_MCP_CHILD").is_some() {
        child_main();
        return;
    }
    test_confirm_prompts_and_one_shot();
    test_user_cancel_and_unavailable_never_disclose();
    test_cancellation_notification_stops_prompt_without_disclosure();
    test_stdin_close_while_prompt_open_never_discloses();
    test_config_switch_during_prompt_never_discloses();
    test_full_queue_admitted_cancellation_never_discloses();
    test_active_duplicate_id_rejected_without_cancellation_leak();
    test_invalid_ids_never_prompt_or_disclose();
    test_completed_id_is_reusable_without_stale_cancel();
    test_real_binary_entry_with_no_gateway_fails_closed();
    println!("mcp_stdio_process: 10 scenarios passed");
}
