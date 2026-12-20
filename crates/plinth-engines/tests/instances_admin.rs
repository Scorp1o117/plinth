//! The instance definition and lifecycle routes (`docs/instances-v1.md` sections 4.6 and 6.3)
//! through the real gateway: create → list → start → a request routed to the new instance → stop,
//! the duplicate and "remove while running" refusals, the log tail of the run folder, a library with
//! no instances answering exactly as 0.1.7, and a host that never attached a registry still serving
//! the 0.1.7 single backend.
//!
//! Fake engines only (`plinth_fake_engine`, a real child on a loopback port): no GPU, no model.

mod common;

#[cfg(target_os = "linux")]
#[path = "instances_admin/first_launch.rs"]
mod first_launch;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use common::{local_token, signed};
use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef as ContractModelRef, Prepared as ContractPrepared};
use plinth_engines::gateway::{ActiveBackend, Gateway, GatewayConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::instances::{
    attach, EngineRef, Instance, InstanceLaunch, InstanceLauncher, InstanceRegistry, InstanceStore, LaunchFut, LaunchParams, MigrationOutcome, ModelRef,
    QueueParams,
};
use plinth_engines::library::Library;
use plinth_engines::manage::ManageError;
use plinth_engines::types::{EngineId, LaunchOptions, Preset, PresetId};
use serde_json::{json, Value};

fn helper() -> PathBuf {
    if let Some(path) = std::env::var_os("PLINTH_FAKE_ENGINE") {
        return PathBuf::from(path);
    }
    option_env!("CARGO_BIN_EXE_plinth_fake_engine")
        .map(PathBuf::from)
        .unwrap_or_else(plinth_engines::contract::fake::helper_executable)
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

fn definition(alias: &str, model_alias: Option<&str>) -> Instance {
    let mut d = Instance::new(
        alias,
        model_alias.map(str::to_string),
        EngineRef::no_build_selected(EngineId::LlamaCpp),
        ModelRef { sha256: None, library_id: "owner/repo/rev/model.gguf".into(), name: "model.gguf".into(), size_bytes: 4, shards: 1 },
        LaunchParams::default(),
    );
    d.queue = QueueParams::default();
    d
}

/// The launcher a host hands the gateway: a fake engine per definition, the values a real host
/// would compute from the record (here: a prepared plan, the model's lock, this PC's "hardware").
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

struct Rig {
    base: String,
    reg: InstanceRegistry,
    /// The library's gateway lock, held for as long as this rig's gateway serves it (section 8).
    _lock: plinth_engines::instances::GatewayLock,
    _dir: tempfile::TempDir,
}

/// A gateway wired the way a host wires it: the store from the library, the migration run eagerly,
/// the registry, the launcher (`instances::attach`). The library holds nothing to migrate.
async fn rig(defs: &[Instance]) -> Rig {
    // The model's lock files stay in a throw-away folder: never the owner's real one (CONTRIBUTING).
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    // The model every definition here names (`owner/repo/rev/model.gguf`): section 1.3 resolves a
    // start's identity from it, so a library without it would start nothing.
    let model = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF").unwrap();
    let store = InstanceStore::new(&lib);
    for d in defs {
        store.put(d).expect("a valid definition");
    }
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(local_token()), ..Default::default() })
        .await
        .unwrap();
    // A data folder of its own: the test never reads or writes the real %APPDATA%\Plinth.
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let attached = attach(&gw, &lib, Arc::new(FakeLauncher { dir: dir.path().to_path_buf() }), Some(&data), true)
        .expect("the library is not served by another gateway");
    assert!(
        matches!(&attached.migration, Ok(m) if !m.created()),
        "a library with no models and no desktop selection migrates nothing"
    );
    let base = format!("http://{}", gw.addr());
    // The gateway's accept loop holds its state; the test's lifetime owns it.
    std::mem::forget(gw);
    Rig { base, reg: attached.registry, _lock: attached.lock, _dir: dir }
}

fn client() -> reqwest::Client {
    plinth_runtime::local_peer::client_builder().build().unwrap()
}

/// One signed management call (the proof every state-changing route on this PC needs).
async fn call(c: &reqwest::Client, base: &str, method: &str, target: &str, body: Option<&Value>) -> (u16, Value) {
    let r = signed(c, base, method, target, body).await.send().await.unwrap();
    let status = r.status().as_u16();
    let v: Value = r.json().await.unwrap_or(Value::Null);
    (status, v)
}

async fn read(c: &reqwest::Client, base: &str, target: &str) -> (u16, Value) {
    let r = c.get(format!("{base}{target}")).send().await.unwrap();
    let status = r.status().as_u16();
    (status, r.json().await.unwrap_or(Value::Null))
}

async fn chat(c: &reqwest::Client, base: &str, model: &str) -> (u16, Value) {
    let r = c
        .post(format!("{base}/v1/chat/completions"))
        .json(&json!({"model": model, "messages": [{"role": "user", "content": "ping"}]}))
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
}

fn content(v: &Value) -> &str {
    v["choices"][0]["message"]["content"].as_str().unwrap_or("")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_build_edit_invalidates_an_already_prepared_launch() {
    let rig = rig(&[definition("coder", None)]).await;
    let before = rig.reg.get("coder").await.unwrap().definition;
    let launcher = FakeLauncher { dir: rig._dir.path().to_path_buf() };
    let launch = launcher.prepare(&before).await.unwrap();
    rig.reg.set_engine("coder", EngineRef::follow_active(EngineId::LlamaCpp)).await.unwrap();
    let err = launch.start_for(&rig.reg, &before).await.err().expect("stale launch");
    assert_eq!(err.status, 409);
    assert!(err.message.contains("changed during preparation"));
    assert!(!rig.reg.get("coder").await.unwrap().view.is_published());
}

#[tokio::test(flavor = "multi_thread")]
async fn create_start_route_and_stop_one_instance_through_the_routes() {
    let rig = rig(&[]).await;
    let c = client();
    let def = definition("coder", Some("coder-1.7B"));

    // Create: 201 with the record, and the record is in the listing at once (the map was rebuilt).
    let (s, created) = call(&c, &rig.base, "POST", "/plinth/v1/instances", Some(&json!(def))).await;
    assert_eq!(s, 201, "{created}");
    assert_eq!(created["alias"], "coder");
    let (s, listed) = read(&c, &rig.base, "/plinth/v1/instances").await;
    assert_eq!(s, 200);
    assert_eq!(listed["instances"].as_array().map(Vec::len), Some(1), "{listed}");
    assert_eq!(listed["instances"][0]["state"], "stopped");
    assert_eq!(listed["instances"][0]["definition"]["model_alias"], "coder-1.7B");

    // Start: 200 with the state after the publish gate.
    let (s, started) = call(&c, &rig.base, "POST", "/plinth/v1/instances/coder/start", None).await;
    assert_eq!(s, 200, "{started}");
    assert_eq!(started["state"], "running");
    assert!(started["port"].as_u64().is_some(), "{started}");

    // A request routed to it by the id it declares (section 4.1 row 2).
    let (s, answer) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 200, "{answer}");
    assert_eq!(content(&answer), "answer from coder");

    // Starting it again is idempotent: 200 with the state, nothing started twice.
    let (s, again) = call(&c, &rig.base, "POST", "/plinth/v1/instances/coder/start", None).await;
    assert_eq!(s, 200, "{again}");
    assert_eq!(again["port"], started["port"]);

    // Stop: the answer is the state after the runner's cleanup.
    let (s, stopped) = call(&c, &rig.base, "POST", "/plinth/v1/instances/coder/stop", None).await;
    assert_eq!(s, 200, "{stopped}");
    assert_eq!(stopped["state"], "stopped");
    // A request for it now answers from its state, not from a stale port (section 4.6).
    let (s, answer) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 503, "{answer}");
    assert_eq!(answer["error"]["code"], "instance_not_running", "{answer}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_definition_claiming_an_id_is_refused_by_the_route() {
    let rig = rig(&[definition("default", Some("Qwen3-0.6B-Q8_0"))]).await;
    let c = client();
    // The alias itself.
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/instances", Some(&json!(definition("default", Some("other"))))).await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["error"]["code"], "instance_alias_conflict", "{v}");
    // Another instance's model_alias (section 4.1: two records may not claim one id).
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/instances", Some(&json!(definition("coder", Some("Qwen3-0.6B-Q8_0"))))).await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["error"]["code"], "instance_alias_conflict", "{v}");
    // An unknown field is a 400, not a silently dropped one.
    let mut bad = json!(definition("writer", None));
    bad["unknown_field"] = json!(1);
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/instances", Some(&bad)).await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["error"]["code"], "instance_invalid", "{v}");
    // A bad alias syntax is the same 400.
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/instances", Some(&json!(definition("Bad Alias", None)))).await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(v["error"]["code"], "instance_invalid", "{v}");
    // None of the refusals created anything.
    let (_, listed) = read(&c, &rig.base, "/plinth/v1/instances").await;
    assert_eq!(listed["instances"].as_array().map(Vec::len), Some(1), "{listed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_instance_is_never_removed_to_delete_it() {
    let rig = rig(&[definition("coder", Some("coder-1.7B"))]).await;
    let c = client();
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/instances/coder/start", None).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = call(&c, &rig.base, "DELETE", "/plinth/v1/instances/coder", None).await;
    assert_eq!(s, 409, "{v}");
    assert_eq!(v["error"]["code"], "instance_running", "{v}");
    assert_eq!(v["error"]["params"]["state"], "running");
    // The person stops it first, then removes it.
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/instances/coder/stop", None).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = call(&c, &rig.base, "DELETE", "/plinth/v1/instances/coder", None).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["removed"], true);
    let (_, listed) = read(&c, &rig.base, "/plinth/v1/instances").await;
    assert_eq!(listed["instances"].as_array().map(Vec::len), Some(0), "{listed}");
    // A second remove has nothing to remove.
    let (s, v) = call(&c, &rig.base, "DELETE", "/plinth/v1/instances/coder", None).await;
    assert_eq!(s, 404, "{v}");
    assert_eq!(v["error"]["code"], "instance_unknown", "{v}");
    // And a request naming it now finds no instance at all (503, exactly as an empty library).
    let (s, v) = chat(&c, &rig.base, "coder-1.7B").await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "no_model_running", "{v}");
}

#[tokio::test(flavor = "multi_thread")]
async fn logs_answer_the_run_folders_tail() {
    let rig = rig(&[definition("coder", Some("coder-1.7B"))]).await;
    let c = client();
    let (s, v) = call(&c, &rig.base, "POST", "/plinth/v1/instances/coder/start", None).await;
    assert_eq!(s, 200, "{v}");
    let run_dir = v["run_dir"].as_str().expect("the start records its run folder").to_string();
    assert!(run_dir.ends_with("-coder"), "the run folder names the alias (section 2.5): {run_dir}");
    // A line only this run folder can carry: the tail must come from there, not from anywhere else.
    let dir = PathBuf::from(&run_dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("stderr.log"), "first line\nthe marker line the tail must show\n").unwrap();
    let (s, v) = read(&c, &rig.base, "/plinth/v1/instances/coder/logs?lines=5").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["run_dir"], run_dir);
    let tail = v["tail"].as_str().unwrap_or("");
    assert!(tail.contains("the marker line the tail must show"), "{v}");
    assert!(tail.contains("stderr.log"), "log_tail's own reader names the file it read: {v}");
    let _ = rig.reg.stop("coder").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_library_with_no_instances_still_answers_no_model_running() {
    // Wired, but nothing defined: the request gets 0.1.7's own answer (section 6.3).
    let rig = rig(&[]).await;
    let c = client();
    let (s, v) = chat(&c, &rig.base, "anything").await;
    assert_eq!(s, 503, "{v}");
    assert_eq!(v["error"]["code"], "no_model_running", "{v}");
    let (_, listed) = read(&c, &rig.base, "/plinth/v1/instances").await;
    assert_eq!(listed["instances"].as_array().map(Vec::len), Some(0), "{listed}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_host_without_a_registry_serves_the_single_backend_as_before() {
    // A stand-in engine on a loopback port, the way 0.1.7 published one.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let mut child = std::process::Command::new(helper())
        .args(["--port", &port.to_string(), "--health", "ready", "--alias", "m", "--chat-text", "answer from the single backend"])
        .spawn()
        .expect("the fake engine starts");
    let c = client();
    let up = {
        let deadline = std::time::Instant::now() + Duration::from_secs(20);
        loop {
            if c.get(format!("http://127.0.0.1:{port}/health")).send().await.is_ok() {
                break true;
            }
            if std::time::Instant::now() > deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    assert!(up, "the fake engine answers its health route");

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), local_token: Some(local_token()), ..Default::default() })
        .await
        .unwrap();
    gw.set_backend(Some(ActiveBackend { port, alias: "m".into(), native_messages: false, engine: Some(EngineId::LlamaCpp) }));
    let base = format!("http://{}", gw.addr());
    // Exactly 0.1.7: the request reaches the published backend.
    let (s, v) = chat(&c, &base, "m").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(content(&v), "answer from the single backend");
    // And the instance routes do not exist on such a host: no registry, no new surface.
    let (s, v) = read(&c, &base, "/plinth/v1/instances").await;
    assert_eq!(s, 404, "{v}");
    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test(flavor = "multi_thread")]
async fn the_migration_runs_once_at_attach_and_copies_the_old_files_first() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    // A 0.1.x install: a model in the library, the desktop's current selection in its own data folder.
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    let model = lib.root().join("models").join("Qwen/Qwen3-0.6B-GGUF/main/Qwen3-0.6B-Q8_0.gguf");
    std::fs::create_dir_all(model.parent().unwrap()).unwrap();
    std::fs::write(&model, b"GGUF-fake").unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(
        data.join("desktop-ui.json"),
        json!({"current_model": {"repo": "Qwen/Qwen3-0.6B-GGUF", "revision": "main", "file": "Qwen3-0.6B-Q8_0.gguf"}}).to_string(),
    )
    .unwrap();
    std::fs::write(data.join("settings.json"), r#"{"schema":1,"gateway_port":17870}"#).unwrap();

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    // `no_hash`: a 30 GB model is not hashed at a gateway start (section 6.2); the first start fills it in.
    let first = attach(&gw, &lib, Arc::new(FakeLauncher { dir: dir.path().to_path_buf() }), Some(&data), true)
        .expect("the first gateway takes the library's lock");
    let MigrationOutcome::Created { instance, backup_dir, .. } = first.migration.expect("the migration ran eagerly") else {
        panic!("a 0.1.x selection must migrate to `default`");
    };
    assert_eq!(instance.alias, "default");
    // Section 6.2: the id 0.1.7 put in the endpoint's alias (no saved profile here, so the model's own name).
    assert_eq!(instance.model_alias.as_deref(), Some("Qwen3-0.6B-Q8_0"));
    assert!(backup_dir.is_dir(), "the 0.1.x files are copied first (section 6.3)");
    let settings_copy = backup_dir.join("settings.json");
    assert!(settings_copy.is_file(), "settings.json is in the backup: {}", backup_dir.display());
    assert!(data.join("settings.json").is_file(), "the originals are not moved");
    assert!(first.store.exists("default"));
    // The routing map already knows it, so the first request after the start routes by id.
    assert!(first.registry.snapshot().await.by_alias("default").is_some(), "the map was built from the definitions");
    let written = std::fs::read(first.store.dir().join("default.json")).unwrap();

    // A second start of the gateway writes nothing at all: `default.json`'s presence is the whole test.
    // Section 8 first: while the first gateway holds the library's lock, a second one is refused, so the
    // first one lets it go here — the clean stop that ends a gateway.
    drop(first.lock);
    let gw2 = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let second = attach(&gw2, &lib, Arc::new(FakeLauncher { dir: dir.path().to_path_buf() }), Some(&data), true)
        .expect("the library's lock was released by the clean stop");
    assert!(
        matches!(second.migration, Ok(MigrationOutcome::AlreadyExists { .. })),
        "a second migration must write nothing"
    );
    assert_eq!(std::fs::read(first.store.dir().join("default.json")).unwrap(), written, "default.json was rewritten");
    std::mem::forget(gw);
    std::mem::forget(gw2);
}
