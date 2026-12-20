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
                content: None,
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
    _tmp: Arc<tempfile::TempDir>,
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
        // an installed llama.cpp build, made the way `plinth engine import` makes one: a source folder is hashed and
        // hardlinked into the library and the record is written by the engine's own writer. Never by hand: this fixture
        // used to invent a record no install leaves, which is how `create` came to refuse a real library (the create
        // tests below now fail on such a record, `created["build"]` being the build's own folder name).
        let source = tmp.path().join("found-builds").join("b1000-cpu");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join(plinth_engines::llama_cpp::builds::server_exe_name()), b"not a program").unwrap();
        let found = plinth_engines::llama_cpp::builds::detect_static(&source, "a folder this test made").expect("the source folder holds a build");
        plinth_engines::llama_cpp::builds::import(&library, &found, &plinth_engines::NoProgress).expect("the library takes the build");
        assert!(lib.join("engines").join("llama_cpp").join("b1000-cpu").is_dir(), "the build is in the library");
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let port = free_port();
        std::fs::write(data.join("settings.json"), json!({ "schema": 1, "gateway_port": port }).to_string()).unwrap();
        Rig { lib, data, port, _tmp: Arc::new(tmp) }
    }

    /// **The same library, and a data folder of its own whose `settings.json` names a different port**: exactly
    /// the shape of two Plinth processes told to listen on two ports for one library — the case section 8's
    /// library lock covers and a port check misses.
    fn same_library_other_port(&self) -> Rig {
        let data = self._tmp.path().join(format!("data-{}", free_port()));
        std::fs::create_dir_all(&data).unwrap();
        let port = free_port();
        assert_ne!(port, self.port, "the second process listens on a port of its own");
        std::fs::write(data.join("settings.json"), json!({ "schema": 1, "gateway_port": port }).to_string()).unwrap();
        Rig { lib: self.lib.clone(), data, port, _tmp: Arc::clone(&self._tmp) }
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
                let attached = attach(&gw, &lib, Arc::new(FakeLauncher { dir }), Some(&data), true)
                    .expect("the first gateway takes the library's .gateway.lock");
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

    /// A gateway in the desktop's default shape: **no registry is attached**, so it takes no `.gateway.lock` and
    /// `/plinth/v1/instances` answers 404, and its program settings name `reported` — this library's own root when
    /// nothing is given.
    fn with_single_model_gateway(self, reported: Option<PathBuf>) -> Rig {
        let reported = reported.unwrap_or_else(|| self.lib.clone());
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
                gw.set_admin_actions(Some(Arc::new(FakeProgram { library: reported })));
                tx.send(()).unwrap();
                std::future::pending::<()>().await;
            });
        });
        rx.recv_timeout(Duration::from_secs(30)).expect("the gateway started");
        let t = std::time::Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(t.elapsed() < Duration::from_secs(10), "the gateway never answered on {port}");
            std::thread::sleep(Duration::from_millis(20));
        }
        self
    }
}

/// The desktop's program settings, as the gateway's status answer carries them: the library the app is serving.
struct FakeProgram {
    library: PathBuf,
}

impl plinth_engines::gateway::AdminActions for FakeProgram {
    fn program_settings(&self) -> Value {
        json!({ "version": "0.1.9", "library": self.library.display().to_string(), "engines": [] })
    }

    fn set_lan<'a>(&'a self, enabled: bool, require_key: bool) -> plinth_engines::gateway::AdminFut<'a, std::result::Result<Value, String>> {
        Box::pin(async move { Ok(json!({ "lan": { "enabled": enabled, "require_key": enabled && require_key } })) })
    }
}

fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port()
}

/// One more llama.cpp build in the rig's library, imported the way `plinth engine import` does
/// (a real `engine.json` through the engine's own writer), and its folder name.
fn install_llama_build(rig: &Rig, version: &str) -> String {
    let source = rig._tmp.path().join("found-builds").join(format!("{version}-cpu"));
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(source.join(plinth_engines::llama_cpp::builds::server_exe_name()), b"not a program").unwrap();
    let found = plinth_engines::llama_cpp::builds::detect_static(&source, "a folder this test made").expect("the source folder holds a build");
    let build = plinth_engines::llama_cpp::builds::import(&Library::new(&rig.lib), &found, &plinth_engines::NoProgress).expect("the library takes the build");
    build.build.dir_name()
}

/// Points the engine's `active.json` at `folder` (an update does the same after its start-up test).
fn set_active_build(rig: &Rig, folder: &str, previous: &str) {
    plinth_engines::active::write(&Library::new(&rig.lib), plinth_engines::EngineId::LlamaCpp, folder, Some(previous), "test").expect("the pointer is written");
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
    assert_eq!(created["build"], "b1000-cpu", "{created}");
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

/// Issue #313: an instance saves the build it was created with, an engine update moves
/// `active.json` without rewriting that pin, and `plinth instance engine` shows both and switches
/// safely — through the gateway while one runs, and refused while the instance runs.
#[test]
fn an_instance_engine_choice_shows_configured_vs_actual_and_switches_safely() {
    let rig = Rig::new().with_gateway();
    let created = instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]);
    assert_eq!(created.code, 0, "{}{}", created.stdout, created.stderr);
    assert_eq!(created.json()["build"], "b1000-cpu", "create pins the build that is installed");
    let before_update = std::fs::read(rig.lib.join("instances").join("coder.json")).unwrap();

    // The engine update: a newer build is installed and active.json points at it. The record is
    // not touched: the pin is the person's, not the updater's.
    let newer = install_llama_build(&rig, "b2000");
    assert_eq!(newer, "b2000-cpu");
    set_active_build(&rig, &newer, "b1000-cpu");
    let on_disk: Value = serde_json::from_slice(&std::fs::read(rig.lib.join("instances").join("coder.json")).unwrap()).unwrap();
    assert_eq!(on_disk["engine"]["version"], "b1000", "an engine update never rewrites an existing pin: {on_disk}");
    assert_eq!(std::fs::read(rig.lib.join("instances").join("coder.json")).unwrap(), before_update, "the file is byte-identical after an engine update");

    // The report, read-only: configured b1000, actual b1000 (the pin wins over active), active b2000.
    let o = instance(&rig, &["engine", "coder"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let report = o.json();
    assert_eq!(report["changed"], false, "{report}");
    assert_eq!(report["configured"], "b1000-cpu", "{report}");
    assert_eq!(report["build_actual"], "b1000-cpu", "the pin is what a start uses: {report}");
    assert_eq!(report["build_active"], "b2000-cpu", "{report}");
    assert_eq!(report["follow_active"], false, "{report}");
    let installed: Vec<&str> = report["installed"].as_array().unwrap().iter().filter_map(|b| b["build"].as_str()).collect();
    assert_eq!(installed, ["b2000-cpu", "b1000-cpu"], "the active build is listed first: {report}");
    assert_eq!(report["installed"][0]["active"], true, "{report}");

    // show carries the same three answers beside the row it always carried.
    let shown = instance(&rig, &["show", "coder"]).json();
    assert_eq!((shown["build"].as_str(), shown["build_actual"].as_str(), shown["build_active"].as_str()), (Some("b1000-cpu"), Some("b1000-cpu"), Some("b2000-cpu")), "{shown}");

    // Follow active, through the gateway: the file now says so, with the triple null, and the actual
    // build is the one active.json names.
    let o = instance(&rig, &["engine", "coder", "--follow-active"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let switched = o.json();
    assert_eq!((switched["changed"].as_bool(), switched["written_by"].as_str()), (Some(true), Some("gateway")), "{switched}");
    assert_eq!(switched["follow_active"], true, "{switched}");
    assert_eq!(switched["configured"], Value::Null, "nothing is pinned while following: {switched}");
    assert_eq!(switched["build_actual"], "b2000-cpu", "{switched}");
    let following: Value = serde_json::from_slice(&std::fs::read(rig.lib.join("instances").join("coder.json")).unwrap()).unwrap();
    assert_eq!(following["engine"]["follow_active"], true, "{following}");
    assert_eq!(following["engine"]["version"], Value::Null, "{following}");
    assert_eq!(following["engine"]["backend"], Value::Null, "{following}");
    assert_eq!(following["engine"]["build_dir"], Value::Null, "{following}");

    // Pin the older build again: an installed build, named by folder, is accepted and written.
    let o = instance(&rig, &["engine", "coder", "--build", "b1000-cpu"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let pinned = o.json();
    assert_eq!((pinned["configured"].as_str(), pinned["build_actual"].as_str()), (Some("b1000-cpu"), Some("b1000-cpu")), "{pinned}");
    assert_eq!(pinned["follow_active"], false, "{pinned}");

    // A build that is not installed is a check that said no, and the record is unchanged.
    let before = std::fs::read(rig.lib.join("instances").join("coder.json")).unwrap();
    let o = instance(&rig, &["engine", "coder", "--build", "b9999-cpu"]);
    assert_eq!(o.code, 2, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.error()["error"]["code"], "instance_invalid", "{}", o.stderr);
    assert!(o.stderr.contains("b9999-cpu"), "the refusal names the build that was asked for: {}", o.stderr);
    assert_eq!(std::fs::read(rig.lib.join("instances").join("coder.json")).unwrap(), before, "a refused switch writes nothing");

    // A running instance keeps the build it started with; the person stops it first.
    assert_eq!(instance(&rig, &["start", "coder"]).code, 0);
    let o = instance(&rig, &["engine", "coder", "--follow-active"]);
    assert_eq!(o.code, 4, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.error()["error"]["code"], "instance_running", "{}", o.stderr);
    assert!(o.error()["error"]["message"].as_str().unwrap().contains("stop it before choosing another build"), "{}", o.stderr);
    assert_eq!(instance(&rig, &["stop", "coder"]).code, 0);
}

/// Without a gateway the same command writes the file (the command line is the writer) and says
/// that nothing routes yet; the configured answer is still what a start would use, not the active one.
#[test]
fn a_build_choice_without_a_gateway_writes_the_file_and_keeps_the_pin() {
    let rig = Rig::new();
    assert_eq!(instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]).code, 0);
    let newer = install_llama_build(&rig, "b2000");
    set_active_build(&rig, &newer, "b1000-cpu");

    let shown = instance(&rig, &["show", "coder"]).json();
    assert_eq!((shown["build"].as_str(), shown["build_actual"].as_str(), shown["build_active"].as_str()), (Some("b1000-cpu"), Some("b1000-cpu"), Some("b2000-cpu")), "{shown}");
    assert_eq!(shown["follow_active"], false, "{shown}");

    let o = instance(&rig, &["engine", "coder", "--follow-active"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["written_by"], "cli", "nothing serves the library, so the command line writes: {}", o.stdout);
    assert!(o.stderr.contains("nothing routes yet"), "{}", o.stderr);
    let following: Value = serde_json::from_slice(&std::fs::read(rig.lib.join("instances").join("coder.json")).unwrap()).unwrap();
    assert_eq!(following["engine"]["follow_active"], true, "{following}");
    assert_eq!(instance(&rig, &["engine", "coder"]).json()["build_actual"], "b2000-cpu");

    // And back to a pin, by version: the follow flag is gone from the file, not left beside a pin.
    let o = instance(&rig, &["engine", "coder", "--build", "b1000"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let pinned: Value = serde_json::from_slice(&std::fs::read(rig.lib.join("instances").join("coder.json")).unwrap()).unwrap();
    assert_eq!(pinned["engine"]["version"], "b1000", "{pinned}");
    assert!(pinned["engine"].get("follow_active").is_none(), "a pin does not carry the follow flag: {pinned}");
}

/// A new instance with no explicit choice pins the **active** build, not the newest folder; and
/// `--build` / `--follow-active` are the two explicit choices create takes.
#[test]
fn a_new_instance_prefers_the_active_build_and_can_pin_or_follow() {
    let rig = Rig::new();
    let newer = install_llama_build(&rig, "b2000");
    set_active_build(&rig, "b1000-cpu", &newer);

    let o = instance(&rig, &["create", "default", "--model", "owner/repo/rev/model.gguf"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["build"], "b1000-cpu", "the active build wins over the newest: {}", o.stdout);

    let o = instance(&rig, &["create", "writer", "--model", "owner/repo/rev/model.gguf", "--build", "b2000-cpu"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["build"], "b2000-cpu", "{}", o.stdout);

    let o = instance(&rig, &["create", "follower", "--model", "owner/repo/rev/model.gguf", "--follow-active"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    let follower = o.json();
    assert_eq!(follower["follow_active"], true, "{follower}");
    assert_eq!(follower["build"], Value::Null, "{follower}");
    assert_eq!(follower["build_actual"], "b1000-cpu", "{follower}");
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
    assert_eq!(shown.json()["build"], "b1000-cpu", "{}", shown.stdout);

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

/// `plinth serve --instances` as a real child process on the rig's port and library. Its stdout is read on a
/// thread for as long as it lives, so a note it prints *after* the ready event (a reclaimed lock, the stop
/// events) stays readable and the child never writes into a closed pipe. Killed when the value is dropped, so
/// a failed assertion never leaves a gateway behind.
struct Serve {
    child: std::process::Child,
    lines: Arc<std::sync::Mutex<Vec<String>>>,
}

impl Serve {
    /// The child's pid: what the library's lock file must name while it serves.
    fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Everything the child has printed so far: its events (stdout) and its notes (stderr, where a note goes in
    /// `--json` mode).
    fn out(&self) -> String {
        self.lines.lock().unwrap().join("\n")
    }

    /// Ends the process the way a crash does: no clean-stop path, no release of the lock's text.
    fn kill_now(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Waits for the child to end by itself (a clean `plinth stop`), with a bound so a stuck gateway fails
    /// the test instead of hanging it.
    fn wait_exit(&mut self) -> i32 {
        let deadline = std::time::Instant::now() + Duration::from_secs(60);
        loop {
            match self.child.try_wait().expect("ask after the child") {
                Some(status) => return status.code().unwrap_or(-1),
                None if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                None => panic!("`plinth serve` did not end within 60 s"),
            }
        }
    }
}

impl Drop for Serve {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The `serve --instances` command line of one rig, with its own data folder.
fn serve_command(rig: &Rig) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(["serve", "--instances", "--library", rig.lib.to_str().unwrap(), "--listen", &format!("127.0.0.1:{}", rig.port), "--json"]);
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN", "PLINTH_CRED_TARGET"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", &rig.data);
    c
}

/// Starts `plinth serve --instances` and waits for its `ready` event; panics when it ends first, with
/// everything it printed.
fn serve_in_background(rig: &Rig) -> Serve {
    use std::io::{BufRead, BufReader};
    use std::process::Stdio;
    use std::sync::mpsc;
    let mut c = serve_command(rig);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().expect("start plinth serve");
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let lines = Arc::new(std::sync::Mutex::new(Vec::new()));
    // both streams are read for as long as the child lives: a note printed after the ready event (a reclaimed
    // lock, the stop events) stays readable, and the child never writes into a closed pipe
    let seen = Arc::clone(&lines);
    std::thread::spawn(move || {
        for line in BufReader::new(err).lines() {
            seen.lock().unwrap().push(line.unwrap_or_default());
        }
    });
    let seen = Arc::clone(&lines);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let line = line.unwrap_or_default();
            let ready = serde_json::from_str::<Value>(&line).is_ok_and(|v| v["event"] == "ready");
            seen.lock().unwrap().push(line);
            if ready {
                let _ = tx.send(());
            }
        }
    });
    match rx.recv_timeout(Duration::from_secs(60)) {
        Ok(()) => Serve { child, lines },
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            panic!("plinth serve ended without a ready event: {}", lines.lock().unwrap().join("\n"));
        }
    }
}

/// One `plinth serve --instances` run that is expected to *end* by itself (a refusal, which leaves nothing
/// up), with a bound so a refusal that hangs fails the test instead of hanging it.
fn serve_once(rig: &Rig) -> Out {
    use std::process::Stdio;
    let mut c = serve_command(rig);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().expect("start plinth serve");
    // both pipes are read on threads, so a full one can never block the child it is judged by
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let a = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = out.read_to_string(&mut buf);
        buf
    });
    let b = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = err.read_to_string(&mut buf);
        buf
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    let code = loop {
        match child.try_wait().expect("ask after plinth serve") {
            Some(status) => break status.code().unwrap_or(-1),
            None if std::time::Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("a refused `plinth serve` did not end within 60 s");
            }
        }
    };
    Out { code, stdout: a.join().unwrap_or_default(), stderr: b.join().unwrap_or_default() }
}

/// `plinth stop --json` on the rig's port: the whole gateway, not `--model-only`.
fn stop_gateway(rig: &Rig) -> Out {
    let mut c = Command::new(env!("CARGO_BIN_EXE_plinth"));
    c.args(["stop", "--json"]);
    for k in ["PLINTH_JSON", "PLINTH_MAX_NEW_BYTES", "PLINTH_LIBRARY", "PLINTH_MANAGEMENT_KEY", "PLINTH_ENGINE_SCAN", "PLINTH_CRED_TARGET"] {
        c.env_remove(k);
    }
    c.env("PLINTH_DATA_DIR", &rig.data);
    let o = c.output().expect("start plinth stop");
    Out { code: o.status.code().unwrap_or(-1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
}

/// Every file of `<library>/instances` and its bytes, except the two lock files (the gateway lock's text is
/// not a definition and is *meant* to change while gateways come and go).
fn definition_files(lib: &Path) -> BTreeMap<String, Vec<u8>> {
    let dir = lib.join("instances");
    let mut v = BTreeMap::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !e.file_type().is_ok_and(|t| t.is_file()) {
                continue;
            }
            if let Ok(bytes) = std::fs::read(e.path()) {
                v.insert(name, bytes);
            }
        }
    }
    v
}


// ------------------------------------------------------------------------------------------------ one gateway per library (section 8)

/// The library's gateway lock, as the test process reads it: the same file the CLI reads.
fn gateway_lock_file(lib: &Path) -> PathBuf {
    lib.join("instances").join(".gateway.lock")
}

/// Who holds the library's lock right now, from the test's own point of view (`plinth_engines`' reader: it
/// never becomes the gateway).
fn gateway_holder(lib: &Path) -> Option<plinth_engines::instances::gateway_lock::GatewayHolder> {
    plinth_engines::instances::gateway_lock::holder(&Library::new(lib))
}

fn gateway_runs(lib: &Path) -> bool {
    matches!(
        plinth_engines::instances::gateway_lock::probe(&Library::new(lib)),
        Ok(plinth_engines::instances::gateway_lock::Probe::Held(_))
    )
}

fn wait_until_lock_free(lib: &Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while gateway_runs(lib) {
        assert!(std::time::Instant::now() < deadline, "the killed gateway still holds {}", gateway_lock_file(lib).display());
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Section 8's hard case: a second `plinth serve --instances` for the **same library** told to listen on a
/// **different port** must refuse with `gateway_locked` and point at the running gateway — and the first one
/// must keep serving, with the definitions exactly where they were.
#[test]
fn a_second_gateway_on_another_port_refuses_and_the_first_keeps_serving() {
    let rig = Rig::new().with_gateway();
    // a real gateway serves this library: its lock names its pid and its port
    let holder = gateway_holder(&rig.lib).expect("the running gateway wrote its pid and port into the lock file");
    assert_eq!(holder.gateway_port, Some(rig.port), "the lock names the port the gateway listens on");
    assert_eq!(instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]).code, 0);

    // the second process: the same library, its own data folder, and a port of its own
    let second = rig.same_library_other_port();
    let o = serve_once(&second);
    assert_ne!(o.code, 0, "a second gateway for one library is refused: {}{}", o.stdout, o.stderr);
    let refused = format!("{}{}", o.stdout, o.stderr);
    assert!(refused.contains("gateway_locked"), "the documented code, as the CLI reports it: {refused}");
    // it points at the running one, with *its* port — not with the port this second process was told to use
    assert!(
        refused.contains(&format!("http://127.0.0.1:{}", rig.port)),
        "the refusal names the running gateway at port {}: {refused}",
        rig.port
    );
    assert!(
        !refused.contains(&format!("http://127.0.0.1:{}", second.port)),
        "it does not point at the port the second process wanted: {refused}"
    );
    assert!(refused.contains("already the gateway for the library"), "{refused}");
    // nothing of the second one listens, and it never became the library's gateway
    assert!(TcpStream::connect(("127.0.0.1", second.port)).is_err(), "the refused gateway left nothing listening");
    assert_eq!(gateway_holder(&rig.lib).and_then(|h| h.gateway_port), Some(rig.port), "the first gateway kept the lock");

    // the first one keeps serving: a request is answered, and `list` says the lock found it
    let ids = model_ids(rig.port);
    assert!(ids.iter().any(|i| i == "coder"), "the first gateway still lists and routes: {ids:?}");
    let listed = instance(&rig, &["list"]).json();
    assert_eq!(listed["gateway"]["running"], true, "{listed}");
    assert_eq!(listed["gateway"]["told_by"], "lock", "the lock is what says a gateway runs: {listed}");
    assert_eq!(listed["gateway"]["port"], rig.port, "{listed}");
    let row = listed["instances"].as_array().unwrap().iter().find(|r| r["alias"] == "coder").cloned().expect("coder is listed");
    assert_eq!(row["state"], "stopped", "and its live state comes from this library's own gateway: {row}");
}

/// A gateway that **crashed** leaves its text behind and its lock free. The next start reclaims it at once, says
/// which gateway it took over, and serves — and never waits for a pid that is not there.
#[test]
fn a_crashed_gateway_is_reclaimed_with_a_message_and_the_next_start_serves() {
    let rig = Rig::new();
    assert_eq!(instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]).code, 0);
    let mut crashed = serve_in_background(&rig);
    let dead_pid = crashed.pid();
    assert_eq!(gateway_holder(&rig.lib).map(|h| h.pid), Some(dead_pid), "the lock names the gateway that serves");
    // a real crash: the process is terminated, so nothing runs its clean-stop path
    crashed.kill_now();
    drop(crashed);
    wait_until_lock_free(&rig.lib);
    let leftover = gateway_holder(&rig.lib).expect("a crashed gateway's text stays in the file");
    assert_eq!(leftover.pid, dead_pid, "the file still names the gateway that is gone: {leftover:?}");
    assert_eq!(leftover.gateway_port, Some(rig.port));

    // the next start: no hang, a message, and it serves
    let next = serve_in_background(&rig);
    let out = next.out();
    assert!(out.contains("no process holds its lock any more"), "the reclaim is said out loud: {out}");
    assert!(out.contains(&format!("pid {dead_pid}")), "it names the crashed gateway: {out}");
    assert_eq!(gateway_holder(&rig.lib).map(|h| h.pid), Some(next.pid()), "the new gateway took the lock over");
    // and the library it took over still works
    let ids = model_ids(rig.port);
    assert!(ids.iter().any(|i| i == "coder"), "the definition written before the crash is listed: {ids:?}");
}

/// A **clean** stop releases the lock, so the next start is no reclaim and no refusal — the same library, the same
/// port, one gateway after the other.
#[test]
fn a_clean_stop_releases_the_lock_so_the_next_start_succeeds() {
    let rig = Rig::new();
    assert_eq!(instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]).code, 0);
    let mut first = serve_in_background(&rig);
    let o = stop_gateway(&rig);
    assert_eq!(o.code, 0, "`plinth stop` ends the gateway: {}{}", o.stdout, o.stderr);
    assert_eq!(first.wait_exit(), 0, "the gateway ends cleanly");
    assert!(!gateway_runs(&rig.lib), "a clean stop releases the lock");
    assert_eq!(gateway_holder(&rig.lib), None, "and leaves no holder for the next start to reclaim");

    // the next start: no reclaim note, and the definition is served
    let second = serve_in_background(&rig);
    let out = second.out();
    assert!(!out.contains("no process holds its lock any more"), "a clean handover is not a crash: {out}");
    let ids = model_ids(rig.port);
    assert!(ids.iter().any(|i| i == "coder"), "the next gateway serves the same library: {ids:?}");
    assert_eq!(gateway_holder(&rig.lib).map(|h| h.pid), Some(second.pid()));
}

/// Lock contention is about *who serves*, not about the files: a refused second gateway changes no definition,
/// leaves no half-written file, and the records the running gateway serves are exactly the ones on disk.
#[test]
fn lock_contention_leaves_the_instance_files_alone() {
    let rig = Rig::new().with_gateway();
    assert_eq!(instance(&rig, &["create", "default", "--model", "owner/repo/rev/model.gguf"]).code, 0);
    assert_eq!(instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf", "--model-alias", "coder-1.7B"]).code, 0);
    let before = definition_files(&rig.lib);
    assert_eq!(before.len(), 2, "two definitions on disk: {before:?}");

    // three refused starts in a row: a second process, its own port, the same library
    let second = rig.same_library_other_port();
    for _ in 0..3 {
        let o = serve_once(&second);
        assert_ne!(o.code, 0, "every attempt is refused: {}{}", o.stdout, o.stderr);
    }
    let after = definition_files(&rig.lib);
    assert_eq!(before, after, "no definition was written, rewritten or removed by the contention");
    assert!(
        !std::fs::read_dir(rig.lib.join("instances")).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".tmp")),
        "no half-written .tmp file is left behind"
    );
    // and the library still serves what it served
    let listed = instance(&rig, &["list"]).json();
    let rows = listed["instances"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{listed}");
    assert_eq!(listed["gateway"]["told_by"], "lock", "{listed}");
    let ids = model_ids(rig.port);
    for id in ["default", "coder", "coder-1.7B"] {
        assert!(ids.iter().any(|i| i == id), "{id} is still routed: {ids:?}");
    }
}

/// The tuning a script needs is on the command line (issue #288, item 4): `--help` lists the flags, `create` writes them into
/// the record as the schema's own fields, and a value the engine does not take is a usage error that writes nothing.
#[test]
fn create_takes_the_tuning_flags_and_writes_them_into_the_record() {
    let rig = Rig::new(); // no gateway: the command line writes the file itself
    let help = run(&rig, &["instance", "create", "--help"]);
    assert_eq!(help.code, 0, "{}{}", help.stdout, help.stderr);
    for flag in ["--threads", "--cache-type", "--drafting", "--vram-reserve-mib", "--conversation-cache-mib"] {
        assert!(help.stdout.contains(flag), "{flag} is on the command line: {}", help.stdout);
    }

    let o = instance(
        &rig,
        &[
            "create",
            "coder",
            "--model",
            "owner/repo/rev/model.gguf",
            "--threads",
            "8",
            "--cache-type",
            "q8_0",
            "--drafting",
            "mtp",
            "--vram-reserve-mib",
            "512",
            "--conversation-cache-mib",
            "auto",
        ],
    );
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    // the record on disk: the two fixed fields, and the rest in the verbatim tuning object
    let record: Value = serde_json::from_str(&std::fs::read_to_string(rig.lib.join("instances").join("coder.json")).unwrap()).unwrap();
    assert_eq!(record["launch"]["threads"], 8, "{record}");
    assert_eq!(record["launch"]["cache_type"], "q8_0", "{record}");
    assert_eq!(record["launch"]["tuning"]["drafting"], "mtp", "{record}");
    assert_eq!(record["launch"]["tuning"]["vram_reserve_mib"], 512, "{record}");
    assert_eq!(record["launch"]["tuning"]["conversation_cache_mib"], "auto", "{record}");
    // and the store reads the same record back
    let shown = instance(&rig, &["show", "coder"]);
    assert_eq!(shown.code, 0, "{}{}", shown.stdout, shown.stderr);
    assert_eq!(shown.json()["alias"], "coder", "{}", shown.stdout);

    // a value the engine does not take is refused before anything is written
    for (flag, value) in [("--conversation-cache-mib", "12x"), ("--cache-type", "not-a-type"), ("--drafting", "maybe"), ("--threads", "0")] {
        let bad = instance(&rig, &["create", "other", "--model", "owner/repo/rev/model.gguf", flag, value]);
        assert_eq!(bad.code, 64, "{flag} {value}: {}{}", bad.stdout, bad.stderr);
        assert!(!rig.lib.join("instances").join("other.json").exists(), "{flag} {value} wrote a record");
    }

    // nothing is invented for a record that names none of them
    let plain = instance(&rig, &["create", "plain", "--model", "owner/repo/rev/model.gguf"]);
    assert_eq!(plain.code, 0, "{}{}", plain.stdout, plain.stderr);
    let record: Value = serde_json::from_str(&std::fs::read_to_string(rig.lib.join("instances").join("plain.json")).unwrap()).unwrap();
    assert!(record["launch"].get("threads").is_none(), "{record}");
    assert!(record["launch"].get("cache_type").is_none(), "{record}");
    assert!(record["launch"].get("tuning").is_none(), "{record}");
}

/// The two proofs are kept apart (section 8): a gateway that answers on the configured port while this library's
/// own lock is free is serving **another** library, so it is not this library's gateway. `list` says which proof
/// said what, `create` writes the definition itself and says why, and `start` does not ask a stranger to start it.
#[test]
fn a_gateway_answering_for_another_library_does_not_serve_this_one() {
    // library A, served by a real gateway that holds *its* lock
    let served = Rig::new().with_gateway();
    let ids = model_ids(served.port);

    // library B: a library of its own, and a settings.json that names the *same* port — the desktop app's port is
    // one per PC, so two libraries share it, but only one of them can be the gateway's library
    let mut other = Rig::new();
    other.port = served.port;
    std::fs::write(other.data.join("settings.json"), json!({ "schema": 1, "gateway_port": served.port }).to_string()).unwrap();

    // nothing holds library B's lock, so `list` reports the port's answer and the lock's absence as two proofs
    let listed = instance(&other, &["list"]).json();
    assert_eq!(listed["gateway"]["told_by"], "port", "only the port answered: {listed}");
    assert_eq!(listed["gateway"]["running"], false, "the answering gateway is not this library's: {listed}");
    assert_eq!(listed["gateway"]["port_answers"], true, "{listed}");
    assert_eq!(listed["instances"].as_array().unwrap().len(), 0, "library B has no definitions yet: {listed}");

    // create writes the file itself, and says that a gateway answered for another library
    let o = instance(&other, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]);
    assert_eq!(o.code, 0, "{}{}", o.stdout, o.stderr);
    assert_eq!(o.json()["written_by"], "cli", "{}", o.stdout);
    assert!(o.stderr.contains("is not this library's own"), "the note says which proof said what: {}", o.stderr);
    assert!(o.stderr.contains("nothing routes yet"), "{}", o.stderr);

    // start asks the gateway that owns the processes; a stranger for another library is not asked
    let o = instance(&other, &["start", "coder"]);
    assert_eq!(o.code, 3, "nothing serves this library: {}{}", o.stdout, o.stderr);
    assert_eq!(o.error()["error"]["code"], "gateway_unreachable", "{}", o.stderr);
    // and library A is exactly as it was
    assert_eq!(model_ids(served.port), ids, "the other library's gateway was not disturbed");
}

/// The desktop's default shape (issue #288, item 1): a gateway that serves **this** library in single-model mode holds no
/// `.gateway.lock` and serves no instance registry, so `plinth instance` used to call it another library's. The two proofs do
/// not move — the lock is free, the port answers — but the note now says what that gateway is and what can drive it, and a
/// gateway that names another library is still a stranger.
#[test]
fn a_single_model_gateway_for_this_library_is_named_for_what_it_is_and_another_librarys_is_not() {
    let rig = Rig::new().with_single_model_gateway(None);
    assert!(!rig.lib.join("instances").join(".gateway.lock").exists(), "a single-model gateway takes no lock");

    let listed = instance(&rig, &["list"]);
    assert_eq!(listed.code, 0, "{}{}", listed.stdout, listed.stderr);
    let v = listed.json();
    // the proofs are exactly what they were
    assert_eq!(v["gateway"]["told_by"], "port", "{v}");
    assert_eq!(v["gateway"]["running"], false, "{v}");
    assert_eq!(v["gateway"]["port_answers"], true, "{v}");
    // and the note says which gateway this is, and what can drive it
    assert!(listed.stderr.contains("single-model mode"), "{}", listed.stderr);
    assert!(listed.stderr.contains("plinth serve --instances"), "{}", listed.stderr);
    assert!(!listed.stderr.contains("is not this library's own"), "a gateway that names this library is not a stranger: {}", listed.stderr);

    // nothing can drive it from here, and nothing was started
    let created = instance(&rig, &["create", "coder", "--model", "owner/repo/rev/model.gguf"]);
    assert_eq!(created.code, 0, "{}{}", created.stdout, created.stderr);
    assert_eq!(created.json()["written_by"], "cli", "{}", created.stdout);
    let followed = instance(&rig, &["engine", "coder", "--follow-active"]);
    assert_eq!(followed.code, 0, "{}{}", followed.stdout, followed.stderr);
    assert_eq!(followed.json()["follow_active"], true, "{}", followed.stdout);
    assert_eq!(followed.json()["written_by"], "cli", "{}", followed.stdout);
    assert!(followed.stderr.contains("single-model mode"), "{}", followed.stderr);
    assert!(!followed.stderr.contains("nothing answers"), "{}", followed.stderr);
    assert!(followed.stderr.contains("The next multi-instance gateway start"), "{}", followed.stderr);
    let started = instance(&rig, &["start", "coder"]);
    assert_eq!(started.code, 3, "{}{}", started.stdout, started.stderr);
    assert_eq!(started.error()["error"]["code"], "gateway_unreachable", "{}", started.stderr);

    // a gateway whose program settings name another library is still not this library's own
    let other = Rig::new().with_single_model_gateway(Some(Rig::new().lib));
    let listed = instance(&other, &["list"]);
    assert_eq!(listed.code, 0, "{}{}", listed.stdout, listed.stderr);
    assert_eq!(listed.json()["gateway"]["told_by"], "port", "{}", listed.stdout);
    assert!(listed.stderr.contains("is not this library's own"), "{}", listed.stderr);
    assert!(!listed.stderr.contains("single-model mode"), "{}", listed.stderr);
}
