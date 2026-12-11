//! `plinth instance …` (`docs/instances-v1.md` section 7) as a real process against a real gateway
//! over a throw-away library: create → list → start → a request routed to the new instance → stop →
//! remove, the duplicate-alias refusal and "remove a running one" refusal with the documented exit
//! codes, the migration's idempotency and backup folder, and what the lifecycle commands say when no
//! gateway answers at all.
//!
//! Fake engines only (`plinth_fake_engine`, a real child on a loopback port): no GPU, no model bytes.
//! The fake helper is built with the engines crate, so run `cargo build -p plinth-engines --bin
//! plinth_fake_engine` once (or `cargo test --workspace`) before this file; the test says so when it
//! cannot find it. Everything happens under `target/tmp` and a `tempfile` library: no real library is
//! read or written, and `plinth-desktop.exe` is never started.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef as ContractModelRef, Prepared as ContractPrepared};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::instances::{attach, Instance, InstanceLaunch, InstanceLauncher, LaunchFut};
use plinth_engines::library::Library;
use plinth_engines::manage::ManageError;
use plinth_engines::types::{LaunchOptions, Preset, PresetId};
use serde_json::{json, Value};

// ------------------------------------------------------------------------------------------------ the stand-ins

/// The fake engine helper: next to the test binary (the engines crate builds it for its own tests), or
/// from `PLINTH_FAKE_ENGINE`.
fn helper() -> PathBuf {
    if let Some(p) = std::env::var_os("PLINTH_FAKE_ENGINE") {
        return PathBuf::from(p);
    }
    let me = std::env::current_exe().unwrap();
    for a in me.ancestors().skip(1) {
        let p = a.join(format!("plinth_fake_engine{}", std::env::consts::EXE_SUFFIX));
        if p.is_file() {
            return p;
        }
    }
    panic!("plinth_fake_engine was not found above {}: run `cargo build -p plinth-engines --bin plinth_fake_engine` first", me.display());
}

fn hardware() -> HardwareFacts {
    HardwareFacts { gpus: Vec::new(), ram_total_bytes: 16 << 30, ram_free_bytes: Some(8 << 30) }
}

fn preset() -> Preset {
    Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: "the test preset".into() }
}

fn prepared_for(engine: &FakeEngine, dir: &Path, alias: &str) -> ContractPrepared {
    let model_file = dir.join(format!("model-{alias}.gguf"));
    std::fs::write(&model_file, b"GGUF").expect("a tiny model file");
    let build: EngineBuild = engine.manifest().resolve(dir).expect("the fake helper resolves");
    ContractPrepared {
        build,
        model: ContractModelRef { name: "contract-model".into(), format: ModelFormat::Gguf, files: vec![model_file], companions: Vec::new(), total_bytes: 4 },
        options: LaunchOptions {
            alias: Some(alias.to_string()),
            context: Some(512),
            tuning: plinth_engines::types::Tuning { devices: Some(Devices::Cpu), ..Default::default() },
            ..Default::default()
        },
        artifacts: BTreeMap::new(),
        fingerprint: "0".repeat(64),
    }
}

/// How a gateway that got a registry turns one definition into a launch: a fake engine per instance,
/// which answers a chat with `answer from <alias>`.
struct FakeLauncher {
    dir: PathBuf,
}

impl InstanceLauncher for FakeLauncher {
    fn prepare<'a>(&'a self, definition: &'a Instance) -> LaunchFut<'a, Result<InstanceLaunch, ManageError>> {
        let alias = definition.alias.clone();
        let dir = self.dir.clone();
        Box::pin(async move {
            let engine = FakeEngine::with_config(helper(), FakeConfig { chat_text: format!("answer from {alias}"), ..FakeConfig::default() });
            let prepared = prepared_for(&engine, &dir, &alias);
            let locks = plinth_engines::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))])
                .map_err(|e| ManageError::new(500, plinth_core::msg::Code::Internal, e.to_string()))?;
            Ok(InstanceLaunch {
                engine: Arc::new(engine) as Arc<dyn Engine>,
                prepared,
                preset: preset(),
                hw: hardware(),
                locks,
                ready_timeout: Some(Duration::from_secs(20)),
                poll_interval: Some(Duration::from_millis(25)),
            })
        })
    }
}

// ------------------------------------------------------------------------------------------------ the rig

struct Rig {
    lib: PathBuf,
    data: PathBuf,
    /// The port the CLI finds in `<data>/settings.json`; a gateway listens there in `with_gateway`.
    port: u16,
    _tmp: tempfile::TempDir,
}

impl Rig {
    /// A throw-away library with one model the library holds and one installed llama.cpp build (because
    /// `create` refuses a record that names no build, section 7), and a data folder whose `settings.json`
    /// names `port`.
    fn new() -> Rig {
        // The model's lock files stay in a throw-away folder: never the owner's real one (CONTRIBUTING).
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let tmp = tempfile::tempdir().unwrap();
        let library = Library::new(tmp.path().join("lib"));
        let lib = library.root().to_path_buf();
        let model = lib.join("models").join("owner").join("repo").join("rev").join("model.gguf");
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        std::fs::write(&model, b"GGUF").unwrap();
        // an installed build, as `plinth engine import` leaves one: engine.json + the program
        let build = lib.join("engines").join("llama_cpp").join("b1-cpu");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("llama-server.exe"), b"not a program").unwrap();
        std::fs::write(
            build.join("engine.json"),
            json!({
                "engine": "llama_cpp", "version": "b1", "backend": "cpu", "commit": null, "mode": "downloaded",
                "server_exe": "llama-server.exe", "bin_dir": "", "components": {},
                "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let port = free_port();
        std::fs::write(data.join("settings.json"), json!({ "schema": 1, "gateway_port": port }).to_string()).unwrap();
        Rig { lib, data, port, _tmp: tmp }
    }

    /// The same library, with a real gateway on `port` serving its instances through the registry and a
    /// fake engine behind every definition.
    fn with_gateway(self) -> Rig {
        let lib = Library::new(&self.lib);
        let data = self.data.clone();
        let dir = self.lib.parent().unwrap().to_path_buf();
        let port = self.port;
        let token = fixture_token();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
            rt.block_on(async move {
                let gw = Gateway::start(GatewayConfig {
                    listen: format!("127.0.0.1:{port}").parse().unwrap(),
                    local_token: Some(token),
                    ..Default::default()
                })
                .await
                .expect("the gateway listens on the test's port");
                let attached = attach(&gw, &lib, Arc::new(FakeLauncher { dir }), Some(&data), true);
                assert!(!attached.migration.as_ref().unwrap().created(), "the test library has no 0.1.x selection to migrate");
                tx.send(()).unwrap();
                // the gateway's own accept loop keeps running on this runtime for the rest of the test
                std::future::pending::<()>().await;
            });
        });
        rx.recv_timeout(Duration::from_secs(30)).expect("the gateway started");
        // nothing accepts yet? `Gateway::start` returns once it listens; wait for the port to answer.
        let t = std::time::Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "the gateway never answered on {port}");
            std::thread::sleep(Duration::from_millis(20));
        }
        self
    }
}

fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

/// The token of the throw-away profile these tests run in: the CLI child reads the same entry
/// (`PLINTH_DATA_DIR` set, so the Credential Manager prefix is `Plinth-fixture`).
fn fixture_token() -> plinth_runtime::local_token::LocalToken {
    plinth_runtime::local_token::load_or_create(&plinth_runtime::secrets::CredentialStore::new("Plinth-fixture")).unwrap()
}

// ------------------------------------------------------------------------------------------------ running the CLI

struct Out {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Out {
    fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim()).unwrap_or_else(|e| panic!("stdout is not one JSON object ({e}): {:?}\nstderr: {}", self.stdout, self.stderr))
    }

    /// The last stderr line: the `{"schema":1,"error":…}` object of a failed command.
    fn error(&self) -> Value {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
        let v: Value = serde_json::from_str(last).unwrap_or_else(|e| panic!("stderr does not end in a JSON object ({e}): {:?}", self.stderr));
        assert_eq!(v["schema"], 1, "{v}");
        assert!(v["error"]["code"].is_string(), "{v}");
        v
    }
}

/// `plinth instance <args> --library <rig> --json`, with a data folder of its own and never the real
/// profile of whoever runs the tests.
fn run(rig: &Rig, args: &[&str]) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(args);
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN", "PLINTH_CRED_TARGET"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", &rig.data);
    c.args(["--library", rig.lib.to_str().unwrap(), "--json"]);
    let o = c.output().expect("start plinth");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// `plinth instance <cmd> <args>` with the words in front, so a test reads like the command line.
fn instance(rig: &Rig, words: &[&str]) -> Out {
    let mut args = vec!["instance"];
    args.extend_from_slice(words);
    run(rig, &args)
}

/// One chat request to the gateway on `port`, the way any client sends it.
fn chat(port: u16, model: &str) -> Value {
    let body = json!({ "model": model, "messages": [{ "role": "user", "content": "ping" }] }).to_string();
    let (status, answer) = post_json(port, "/v1/chat/completions", &body);
    let mut v: Value = serde_json::from_str(&answer).unwrap_or(Value::Null);
    v["__status"] = json!(status);
    v
}

/// Every id the gateway's `/v1/models` lists (section 4.2: alias and model alias, nothing else).
fn model_ids(port: u16) -> Vec<String> {
    let head = format!("GET /v1/models HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let (status, body) = send(port, &head, "");
    assert_eq!(status, 200, "/v1/models answers: {body}");
    let v: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    let rows = v["data"].as_array().unwrap_or_else(|| panic!("no /v1/models listing: {body}"));
    rows.iter().filter_map(|r| r["id"].as_str().map(str::to_string)).collect()
}

fn post_json(port: u16, path: &str, body: &str) -> (u16, String) {
    let head = format!("POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    send(port, &head, body)
}

/// One request on a fresh connection: the whole head, then the body. Answers (status, body), with a
/// `Transfer-Encoding: chunked` body put back together (the gateway streams its answers).
fn send(port: u16, head: &str, body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("the gateway answers");
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    write!(s, "{head}{body}").unwrap();
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    let status = buf.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let (head, body) = buf.split_once("\r\n\r\n").map(|(h, b)| (h.to_ascii_lowercase(), b.to_string())).unwrap_or_default();
    let body = if head.contains("transfer-encoding: chunked") { dechunk(&body) } else { body };
    (status, body)
}

/// A chunked body as the bytes it stands for.
fn dechunk(mut rest: &str) -> String {
    let mut out = String::new();
    loop {
        let Some((size, after)) = rest.split_once("\r\n") else { return out };
        let n = usize::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        if n == 0 || after.len() < n {
            return out;
        }
        out.push_str(&after[..n]);
        rest = after[n..].strip_prefix("\r\n").unwrap_or(&after[n..]);
    }
}

// ------------------------------------------------------------------------------------------------ the tests

/// One test through the whole surface: create (through the gateway), list, start, a request routed to
/// it, stop, remove — with `default` answering throughout, and a request naming a removed id answered
/// from the map the gateway now serves (section 4.1's read-your-writes).
#[test]
fn create_list_start_route_stop_remove_through_the_gateway() {
    let rig = Rig::new().with_gateway();

    // `default` first, so the library is not empty: it keeps answering throughout (section 8).
    let o = instance(&rig, &["create", "default", "--model", "owner/repo/rev/model.gguf", "--model-alias", "Qwen3-0.6B-Q8_0"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["written_by"], "gateway", "the definition goes through the gateway while one runs");

    // create: 201 through the gateway, and the record is routable the moment the command returns.
    let o = instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf", "--model-alias", "coder-1.7B"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let created = o.json();
    assert_eq!(created["schema"], 1);
    assert_eq!((created["alias"].as_str(), created["state"].as_str()), (Some("coder"), Some("stopped")), "{created}");
    assert_eq!(created["engine"], "llama_cpp", "{created}");
    assert_eq!(created["build"], "b1-cpu", "{created}");
    assert_eq!(created["model"], "owner/repo/rev/model.gguf", "{created}");
    assert_eq!(created["model_alias"], "coder-1.7B", "{created}");
    assert_eq!(created["created"], true, "{created}");
    // nothing started by `create`, and the new ids are in the map `/v1/models` serves
    let ids = model_ids(rig.port);
    for id in ["default", "Qwen3-0.6B-Q8_0", "coder", "coder-1.7B"] {
        assert!(ids.iter().any(|i| i == id), "{id} is listed by /v1/models: {ids:?}");
    }
    let hinted = chat(rig.port, "coder-1.7B");
    assert_eq!(hinted["error"]["code"], "instance_not_running", "create never starts anything: {hinted}");
    assert_eq!(hinted["error"]["params"]["alias"], "coder", "{hinted}");

    // list --json: both rows, the same stable field names, live state included.
    let o = instance(&rig, &["list"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let listed = o.json();
    let rows = listed["instances"].as_array().expect("an array of instances");
    assert_eq!(rows.len(), 2, "{listed}");
    for want in ["alias", "model_alias", "state", "port", "pid", "engine", "build", "model", "model_sha256", "since", "queue", "last_exit", "error"] {
        assert!(rows[0].get(want).is_some(), "every row carries {want}: {listed}");
    }
    let row = rows.iter().find(|r| r["alias"] == "coder").expect("coder is listed");
    assert_eq!(row["state"], "stopped", "{row}");

    // start: the answer is the state after the publish gate, so a request may follow at once.
    let o = instance(&rig, &["start", "coder"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let started = o.json();
    assert_eq!(started["state"], "running", "{started}");
    let port = started["port"].as_u64().expect("a published instance carries its port");
    assert!(started["ready_ms"].as_u64().is_some(), "{started}");
    assert!(started["run_dir"].as_str().is_some_and(|d| d.contains("coder")), "{started}");

    // a request routed to it by the id it declares
    let answer = chat(rig.port, "coder-1.7B");
    assert_eq!(answer["__status"], 200, "{answer}");
    assert_eq!(answer["choices"][0]["message"]["content"], "answer from coder", "{answer}");
    // and `default` still answers (one instance never takes the other's route — section 8)
    assert_eq!(chat(rig.port, "Qwen3-0.6B-Q8_0")["error"]["code"], "instance_not_running", "default is listed, not started");
    assert_eq!(chat(rig.port, "default")["error"]["code"], "instance_not_running", "the alias routes too");

    // list now reports the live port and pid
    let listed = instance(&rig, &["list"]).json();
    let row = listed["instances"].as_array().unwrap().iter().find(|r| r["alias"] == "coder").cloned().unwrap();
    assert_eq!((row["state"].as_str(), row["port"].as_u64()), (Some("running"), Some(port)), "{row}");

    // stop: the run folder and the log tail are on disk, and the gateway is the one that reads them.
    let o = instance(&rig, &["stop", "coder"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["state"], "stopped", "{}", o.stdout);
    let stopped = chat(rig.port, "coder-1.7B");
    assert_eq!(stopped["error"]["code"], "instance_not_running", "a stopped instance answers from its state, not a stale port: {stopped}");
    let o = instance(&rig, &["logs", "coder", "--lines", "20"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let logs = o.json();
    assert_eq!(logs["source"], "gateway", "{logs}");
    assert!(logs["run_dir"].as_str().is_some_and(|d| d.ends_with('/') || d.contains("runs")), "{logs}");

    // remove: gone from the map before the command returns, so the id it claimed is not routed.
    let o = instance(&rig, &["remove", "coder"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["removed"], true, "{}", o.stdout);
    let ids = model_ids(rig.port);
    assert!(!ids.iter().any(|i| i == "coder" || i == "coder-1.7B"), "the removed ids are gone from /v1/models: {ids:?}");
    // The map no longer holds the id: with one instance left, section 4.1's compatibility row answers
    // the name from `default` and the access log says `compat` — never from the removed instance.
    let gone = chat(rig.port, "coder-1.7B");
    assert_eq!(gone["error"]["code"], "instance_not_running", "{gone}");
    assert_eq!(gone["error"]["params"]["alias"], "default", "the removed id is not routed to coder any more: {gone}");
    let listed = instance(&rig, &["list"]).json();
    assert_eq!(listed["instances"].as_array().unwrap().len(), 1, "{listed}");
}

/// `remove` never stops an instance to delete it (section 4.6): a running or starting one is refused
/// with exit 4 and `instance_running`, and the record stays where it is.
#[test]
fn a_running_instance_is_never_removed_to_delete_it() {
    let rig = Rig::new().with_gateway();
    assert_eq!(instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf", "--model-alias", "coder-1.7B"]).code, 0);
    let o = instance(&rig, &["start", "coder"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);

    let o = instance(&rig, &["remove", "coder"]);
    assert_eq!(o.code, 4, "a running instance is BUSY, not removed: {}{}", o.stdout, o.stderr);
    let e = o.error();
    assert_eq!(e["error"]["code"], "instance_running", "{e}");
    assert_eq!(e["error"]["params"]["state"], "running", "{e}");
    assert!(e["error"]["message"].as_str().unwrap().contains("stop it before removing it"), "{e}");
    // the record is still there and still running
    let listed = instance(&rig, &["list"]).json();
    let row = listed["instances"].as_array().unwrap().iter().find(|r| r["alias"] == "coder").cloned().expect("coder is still listed");
    assert_eq!(row["state"], "running", "{row}");

    // the person stops it first, then removes it
    assert_eq!(instance(&rig, &["stop", "coder"]).code, 0);
    let o = instance(&rig, &["remove", "coder"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["removed"], true);
    // a second remove has nothing to remove: exit 3 (`instance_unknown`)
    let o = instance(&rig, &["remove", "coder"]);
    assert_eq!(o.code, 3, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.error()["error"]["code"], "instance_unknown", "{}", o.stderr);
}

/// A duplicate alias is refused with the store's own `instance_alias_conflict` words and exit 2, and
/// nothing is overwritten — with a gateway and without one.
#[test]
fn create_refuses_a_taken_alias_and_never_edits_a_definition() {
    for serve in [false, true] {
        let rig = if serve { Rig::new().with_gateway() } else { Rig::new() };
        let first = instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]);
        assert_eq!(first.code, 0, "{}{}", first.stdout, first.stderr);
        let o = instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf", "--context", "4096"]);
        assert_eq!(o.code, 2, "a taken alias is a check that said no: {}{}", o.stdout, o.stderr);
        let e = o.error();
        assert_eq!(e["error"]["code"], "instance_alias_conflict", "{e}");
        assert!(e["error"]["message"].as_str().unwrap().contains("is already used by instance"), "{e}");
        // the same id claimed as a `model_alias` is the same refusal (section 4.1: one id, one owner)
        let o = instance(&rig, &["create", "writer", "--model", "owner/repo/rev/model.gguf", "--model-alias", "coder"]);
        assert_eq!(o.code, 2, "{}{}", o.stdout, o.stderr);
        assert_eq!(o.error()["error"]["code"], "instance_alias_conflict", "{}", o.stderr);
        // the first definition was not edited by either refusal
        let shown = instance(&rig, &["show", "coder"]);
        assert_eq!(shown.code, 0, "{}{}", shown.stdout, shown.stderr);
        assert_eq!(shown.json()["state"], "stopped");
        let log = std::fs::read_to_string(rig.lib.join("instances").join("coder.json")).unwrap();
        assert!(!log.contains("\"context\": 4096"), "the refused create did not write: {log}");
    }
}

/// With no gateway, the definition commands work on the store and say so, and the lifecycle commands
/// say plainly that nothing is running (exit 3) instead of starting an engine themselves.
#[test]
fn with_no_gateway_the_commands_work_on_the_store_and_say_nothing_is_running() {
    let rig = Rig::new(); // a port nothing listens on
    let o = instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let created = o.json();
    assert_eq!(created["written_by"], "cli", "{created}");
    assert_eq!(created["state"], "stopped", "{created}");
    // and it says that nothing routes until a gateway starts
    assert!(o.stderr.contains("nothing routes yet"), "{}", o.stderr);
    assert!(rig.lib.join("instances").join("coder.json").is_file(), "the record is on disk");

    // list merges: the file, with `state: "stopped"` because nothing answers
    let listed = instance(&rig, &["list"]).json();
    let row = listed["instances"].as_array().unwrap().iter().find(|r| r["alias"] == "coder").cloned().expect("coder is listed");
    assert_eq!((row["state"].as_str(), row["port"].is_null(), row["pid"].is_null()), (Some("stopped"), true, true), "{row}");

    // show reads the file
    let shown = instance(&rig, &["show", "coder"]);
    assert_eq!(shown.code, 0, "{}{}", shown.stdout, shown.stderr);
    assert_eq!(shown.json()["build"], "b1-cpu", "{}", shown.stdout);

    // start/stop/restart: nothing is running, and they say so
    for verb in ["start", "stop", "restart"] {
        let o = instance(&rig, &[verb, "coder"]);
        assert_eq!(o.code, 3, "{verb}: {}{}", o.stdout, o.stderr);
        let e = o.error();
        assert_eq!(e["error"]["code"], "gateway_unreachable", "{verb}: {e}");
        let m = e["error"]["message"].as_str().unwrap();
        assert!(m.contains("nothing is running") && m.contains("plinth serve --instances"), "{verb}: {e}");
    }
    // logs: no run folder yet, and it says that plainly too
    let o = instance(&rig, &["logs", "coder"]);
    assert_eq!(o.code, 3, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.error()["error"]["code"], "instance_not_running", "{}", o.stderr);

    // show of an alias nothing declares is `instance_unknown`, exit 3
    let o = instance(&rig, &["show", "nobody"]);
    assert_eq!(o.code, 3, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.error()["error"]["code"], "instance_unknown", "{}", o.stderr);

    // remove works on the store, and says that nothing was routing it
    let o = instance(&rig, &["remove", "coder"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["removed"], true);
    assert!(o.stderr.contains("nothing was routing it"), "{}", o.stderr);
    assert!(!rig.lib.join("instances").join("coder.json").exists());

    // a bad alias is a usage error, not a missing instance
    let o = instance(&rig, &["show", "Bad Alias"]);
    assert_eq!(o.code, 64, "{}{}", o.stdout, o.stderr);
}

/// `migrate` is the manual form of the eager migration: idempotent, backs the 0.1.x files up first, and
/// says where the backup went (section 6.3). Without a gateway it writes the file itself.
#[test]
fn migrate_writes_once_and_says_where_the_backup_went() {
    let rig = Rig::new();
    // the 0.1.x selection the desktop app kept: the model the person had chosen
    std::fs::write(
        rig.data.join("desktop-ui.json"),
        json!({ "current_model": { "repo": "owner/repo", "revision": "rev", "file": "model.gguf" } }).to_string(),
    )
    .unwrap();
    let mut settings: Value = serde_json::from_slice(&std::fs::read(rig.data.join("settings.json")).unwrap()).unwrap();
    settings["active_library"] = json!(rig.lib.to_str().unwrap());
    std::fs::write(rig.data.join("settings.json"), settings.to_string()).unwrap();

    let o = instance(&rig, &["migrate"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let first = o.json();
    assert_eq!(first["created"], true, "{first}");
    assert_eq!(first["alias"], "default", "{first}");
    let backup = PathBuf::from(first["backup_dir"].as_str().expect("the backup folder is named"));
    assert!(backup.is_dir(), "the backup folder exists: {first}");
    for name in ["settings.json", "desktop-ui.json"] {
        assert!(backup.join(name).is_file(), "{name} was copied before anything was written: {first}");
    }
    let record: Value = serde_json::from_slice(&std::fs::read(rig.lib.join("instances").join("default.json")).unwrap()).unwrap();
    assert_eq!(record["alias"], "default", "{record}");
    assert_eq!(record["model"]["library_id"], "owner/repo/rev/model.gguf", "{record}");
    assert_eq!(record["queue"]["waiters"], 4, "section 6.2 spells the defaults out: {record}");

    // a second run writes nothing at all (the presence of default.json is the whole test)
    let o = instance(&rig, &["migrate"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let again = o.json();
    assert_eq!(again["created"], false, "{again}");
    assert!(again["reason"].as_str().unwrap().contains("idempotent"), "{again}");
    let backups: Vec<_> = std::fs::read_dir(rig.lib.join("instances")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("backup-")).collect();
    assert_eq!(backups.len(), 1, "the second run made no second backup");
}

/// `--no-hash` writes the record without a SHA-256 and says the first start fills it in (section 6.2).
#[test]
fn migrate_no_hash_defers_the_digest() {
    let rig = Rig::new();
    std::fs::write(
        rig.data.join("desktop-ui.json"),
        json!({ "current_model": { "repo": "owner/repo", "revision": "rev", "file": "model.gguf" } }).to_string(),
    )
    .unwrap();
    let mut settings: Value = serde_json::from_slice(&std::fs::read(rig.data.join("settings.json")).unwrap()).unwrap();
    settings["active_library"] = json!(rig.lib.to_str().unwrap());
    std::fs::write(rig.data.join("settings.json"), settings.to_string()).unwrap();

    let o = instance(&rig, &["migrate", "--no-hash"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let notes = o.json()["notes"].clone();
    assert!(notes.to_string().contains("no hash was taken"), "{notes}");
    let record: Value = serde_json::from_slice(&std::fs::read(rig.lib.join("instances").join("default.json")).unwrap()).unwrap();
    assert!(record["model"].get("sha256").is_none(), "the record carries no hash: {record}");
}

/// `--definition` is the explicit form: a whole schema 1 record, sent as it is, and refused when the
/// alias in the file is not the alias this command names.
#[test]
fn create_takes_an_explicit_definition() {
    let rig = Rig::new();
    let definition = struct_json("writer");
    let path = rig.lib.parent().unwrap().join("writer.json");
    std::fs::write(&path, definition.to_string()).unwrap();
    let o = instance(&rig, &["create", "writer", "--definition", path.to_str().unwrap()]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let created = o.json();
    assert_eq!(created["alias"], "writer", "{created}");
    assert_eq!(created["model_alias"], "writer-1.7B", "{created}");
    let on_disk: Value = serde_json::from_slice(&std::fs::read(rig.lib.join("instances").join("writer.json")).unwrap()).unwrap();
    assert_eq!(on_disk["launch"]["context"], 4096, "{on_disk}");
    assert!(on_disk.get("port").is_none() && on_disk.get("last_run").is_none(), "a create claims no diagnostics: {on_disk}");

    // the file names `writer`, so a different alias on the command line is a usage error
    let o = instance(&rig, &["create", "other", "--definition", path.to_str().unwrap()]);
    assert_eq!(o.code, 64, "{}{}", o.stdout, o.stderr);
}

/// A schema 1 record for `--definition`, as `POST /plinth/v1/instances` takes it.
fn struct_json(alias: &str) -> Value {
    json!({
        "schema": 1,
        "alias": alias,
        "model_alias": format!("{alias}-1.7B"),
        "engine": { "id": "llama_cpp", "version": "b1", "backend": "cpu", "commit": null, "build_dir": "engines/llama_cpp/b1-cpu" },
        "model": { "sha256": null, "library_id": "owner/repo/rev/model.gguf", "name": "model.gguf", "size_bytes": 4, "shards": 1 },
        "launch": {
            "preset": "balanced", "context": 4096, "devices": "auto", "embedding": false, "extra_args": []
        },
        "auto_load": "deny",
        "keep_warm": { "mode": "manual", "idle_unload_minutes": 0 },
        "restart": { "mode": "no", "max_attempts": 3, "backoff_secs": [5, 20, 60] },
        "queue": { "waiters": 4, "wait_secs": 30 },
    })
}

/// The other half of section 8: a definition the command line wrote while nothing served the library
/// is listed and routed by the next gateway start, before its first request — and `migrate` sent to
/// that gateway answers from the gateway itself.
#[test]
fn a_definition_written_without_a_gateway_is_loaded_by_the_next_gateway_start() {
    let rig = Rig::new();
    let o = instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf", "--model-alias", "coder-1.7B"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["written_by"], "cli", "nothing answers, so the command line wrote the record");

    // `plinth serve --instances` on the same library and port, as a real process: it loads the file.
    let serve = serve_in_background(&rig);
    let ids = model_ids(rig.port);
    assert!(ids.iter().any(|i| i == "coder-1.7B"), "the record written without a gateway is listed: {ids:?}");
    // routed, not `model_not_found`: the instance exists, it is simply not started.
    let answer = chat(rig.port, "coder-1.7B");
    assert_eq!(answer["error"]["code"], "instance_not_running", "{answer}");
    assert_eq!(answer["error"]["params"]["alias"], "coder", "{answer}");

    // the manual migration, sent to the gateway: it answers for the gateway's own library and data
    // folder, and writes nothing because this one has no 0.1.x selection to migrate.
    let o = instance(&rig, &["migrate"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let migration = o.json();
    assert_eq!(migration["written_by"], "gateway", "{migration}");
    assert_eq!(migration["created"], false, "{migration}");

    // and the lifecycle command now reaches the gateway instead of saying nothing is running
    let o = instance(&rig, &["stop", "coder"]);
    assert_eq!(o.code, 0, "a stopped instance stops again through the gateway: {}{}", o.stdout, o.stderr);
    drop(serve);
}

/// `plinth serve --instances` as a real child process on the rig's port and library; killed when the
/// value is dropped, so a failed assertion never leaves a gateway behind.
struct Serve(std::process::Child);

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn serve_in_background(rig: &Rig) -> Serve {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(["serve", "--instances", "--library", rig.lib.to_str().unwrap(), "--listen", &format!("127.0.0.1:{}", rig.port), "--json"]);
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN", "PLINTH_CRED_TARGET"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", &rig.data).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().expect("start plinth serve");
    let out = child.stdout.take().unwrap();
    for line in BufReader::new(out).lines() {
        let line = line.unwrap_or_default();
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            if v["event"] == "ready" {
                return Serve(child);
            }
        }
    }
    panic!("plinth serve ended without a ready event");
}
