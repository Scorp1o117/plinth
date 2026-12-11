//! The instance registry (`docs/instances-v1.md` sections 2, 4.1, 8): one runner per alias,
//! created from the store's definition, duplicate refusal, remove-while-running refusal, and
//! stop isolation.
//!
//! The gateway half (routing answers, `/v1/models`, the queue over HTTP) is tested in
//! `tests/gateway_instances.rs`; this file proves the registry itself through the fake engine,
//! with no gateway and no GPU.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use plinth_engines::contract::fake::{FakeConfig, FakeEngine};
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef, Prepared};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::instances::registry::{InstanceStart, RouteKind, RouteOutcome};
use plinth_engines::instances::{
    EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams,
    ModelRef as InstanceModelRef, QueueParams,
};
use plinth_engines::library::Library;
use plinth_engines::port::PortRegistry;
use plinth_engines::runner::{FileLock, RunnerState};
use plinth_engines::types::{Backend, LaunchOptions, Preset, PresetId};

fn helper() -> PathBuf {
    if let Some(path) = std::env::var_os("PLINTH_FAKE_ENGINE") {
        return PathBuf::from(path);
    }
    option_env!("CARGO_BIN_EXE_plinth_fake_engine")
        .map(PathBuf::from)
        .unwrap_or_else(plinth_engines::contract::fake::helper_executable)
}

fn hardware() -> HardwareFacts {
    HardwareFacts {
        gpus: Vec::new(),
        ram_total_bytes: 16 << 30,
        ram_free_bytes: Some(8 << 30),
    }
}

fn preset() -> Preset {
    Preset {
        id: PresetId::Balanced,
        label: "Balanced".into(),
        summary: "the test preset".into(),
    }
}

/// One prepared plan for the fake engine, with the model alias the endpoint will carry.
fn prepared_for(engine: &FakeEngine, dir: &Path, alias: &str) -> Prepared {
    let model_file = dir.join(format!("model-{alias}.gguf"));
    std::fs::write(&model_file, b"GGUF").expect("a tiny model file");
    let build: EngineBuild = engine
        .manifest()
        .resolve(dir)
        .expect("the fake helper resolves");
    Prepared {
        build,
        model: ModelRef {
            name: "contract-model".into(),
            format: ModelFormat::Gguf,
            files: vec![model_file.clone()],
            companions: Vec::new(),
            total_bytes: 4,
        },
        options: LaunchOptions {
            alias: Some(alias.to_string()),
            context: Some(512),
            tuning: plinth_engines::types::Tuning {
                devices: Some(Devices::Cpu),
                ..Default::default()
            },
            ..Default::default()
        },
        artifacts: BTreeMap::new(),
        fingerprint: "0".repeat(64),
    }
}

fn model_locks(dir: &Path, alias: &str) -> Vec<FileLock> {
    plinth_engines::mtp::lock_paths(&[dir.join(format!("model-{alias}.gguf"))])
        .expect("the model's start lock")
}

fn definition(alias: &str, model_alias: Option<&str>) -> Instance {
    Instance::new(
        alias,
        model_alias.map(str::to_string),
        EngineRef::no_build_selected(plinth_engines::types::EngineId::LlamaCpp),
        InstanceModelRef {
            sha256: None,
            library_id: "owner/repo/rev/model.gguf".into(),
            name: "model.gguf".into(),
            size_bytes: 4,
            shards: 1,
        },
        LaunchParams::default(),
    )
}

fn registry(dir: &Path, ports: Arc<PortRegistry>) -> InstanceRegistry {
    let lib = Library::new(dir.join("lib"));
    let store = InstanceStore::new(&lib);
    // Two definitions on disk before the registry opens: it must load both (stopped).
    for def in [
        definition("default", Some("Qwen3-0.6B-Q8_0")),
        definition("coder", Some("coder-1.7B")),
    ] {
        store.put(&def).expect("a valid definition");
    }
    InstanceRegistry::new(store, ports)
}

async fn start_alias(
    reg: &InstanceRegistry,
    engine: &Arc<dyn Engine>,
    prepared: &Prepared,
    dir: &Path,
    alias: &str,
) -> plinth_engines::runner::RunnerOutcome {
    let hw = hardware();
    let preset = preset();
    let args = InstanceStart {
        engine: engine.clone(),
        prepared,
        preset: &preset,
        hw: &hw,
        locks: model_locks(dir, alias),
        ready_timeout: Some(Duration::from_secs(20)),
        poll_interval: Some(Duration::from_millis(25)),
    };
    reg.start(alias, args).await.expect("the start publishes")
}

async fn chat(port: u16, model: &str) -> std::result::Result<serde_json::Value, reqwest::Error> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .no_proxy()
        .build()?
        .post(format!("http://127.0.0.1:{port}/v1/chat/completions"))
        .json(
            &serde_json::json!({"model": model, "messages": [{"role": "user", "content": "ping"}]}),
        )
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
}

async fn wait_until(mut check: impl FnMut() -> bool, within: Duration, what: &str) {
    let deadline = Instant::now() + within;
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn create_refuses_duplicates_and_remove_refuses_a_running_instance() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports.clone());

    // Both definitions loaded stopped; the one map routes both names of each.
    let map = reg.snapshot().await;
    assert_eq!(map.len(), 2);
    assert_eq!(
        map.route_model(Some("coder-1.7B")),
        RouteOutcome::Instance {
            alias: "coder".into(),
            kind: RouteKind::Id
        }
    );
    assert!(reg.runner_handle("default").await.is_some());
    assert!(reg.runner_handle("coder").await.is_some());
    assert_ne!(
        Arc::as_ptr(&reg.runner_handle("default").await.unwrap()),
        Arc::as_ptr(&reg.runner_handle("coder").await.unwrap()),
        "one runner per alias, never a shared one"
    );

    // Duplicate alias and duplicate model_alias are both refused, before anything is written.
    let dup_alias = reg
        .create(definition("coder", Some("other")))
        .await
        .unwrap_err();
    assert_eq!(dup_alias.status, 409);
    assert_eq!(dup_alias.code, "instance_alias_conflict");
    let dup_model = reg
        .create(definition("third", Some("coder-1.7B")))
        .await
        .unwrap_err();
    assert_eq!(dup_model.status, 409);
    assert_eq!(dup_model.code, "instance_alias_conflict");
    assert!(
        reg.runner_handle("third").await.is_none(),
        "a refused create left no runner"
    );
    assert_eq!(
        reg.snapshot().await.len(),
        2,
        "a refused create left the map untouched"
    );

    // A fresh create is visible to the very next routing read (read-your-writes, section 4.1).
    reg.create(definition("scribe", Some("scribe-3b")))
        .await
        .expect("a fresh alias");
    let map = reg.snapshot().await;
    assert_eq!(
        map.route_model(Some("scribe-3b")),
        RouteOutcome::Instance {
            alias: "scribe".into(),
            kind: RouteKind::Id
        }
    );
    assert_eq!(map.len(), 3);

    // Remove a stopped instance: gone from the map in the same acknowledgement.
    reg.remove("scribe")
        .await
        .expect("a stopped instance removes");
    let map = reg.snapshot().await;
    assert_eq!(map.len(), 2);
    assert_eq!(
        map.route_model(Some("scribe-3b")),
        RouteOutcome::NotFound {
            id: "scribe-3b".into(),
            known: map.known_ids()
        }
    );
    assert!(reg.runner_handle("scribe").await.is_none());
    let gone = reg.remove("scribe").await.unwrap_err();
    assert_eq!(gone.code, "instance_unknown");

    // Start coder through the registry: remove now refuses without stopping it.
    let concrete = FakeEngine::new(helper());
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::new(helper()));
    let prepared = prepared_for(&concrete, dir.path(), "coder");
    let out = start_alias(&reg, &engine, &prepared, dir.path(), "coder").await;
    assert!(out.published, "coder publishes: {:?}", out.error);
    let running = reg.remove("coder").await.unwrap_err();
    assert_eq!(running.status, 409);
    assert_eq!(running.code, "instance_running");
    assert_eq!(running.params["alias"], serde_json::json!("coder"));
    assert_eq!(running.params["state"], serde_json::json!("running"));
    // The runner is untouched: still running, still serving on its port.
    let handle = reg.runner_handle("coder").await.expect("coder's runner");
    assert_eq!(handle.view().state, RunnerState::Running);
    let port = out.port.expect("a published port");
    let v = chat(port, "coder-1.7B").await.expect("coder still serves");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );

    // Stop it, then remove succeeds.
    let stopped = reg.stop("coder").await.expect("stop");
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    let coder_handle = reg.runner_handle("coder").await.expect("coder's runner");
    wait_until(
        || coder_handle.view().state == RunnerState::Stopped,
        Duration::from_secs(15),
        "coder to be stopped",
    )
    .await;
    reg.remove("coder")
        .await
        .expect("a stopped instance removes");
    assert!(reg.runner_handle("coder").await.is_none());
    assert_eq!(reg.snapshot().await.len(), 1);
    assert!(!reg.store().exists("coder"), "the definition file is gone");
    let _ = Backend::Cpu;
}

#[tokio::test(flavor = "multi_thread")]
async fn stop_a_leaves_b_serving_through_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports.clone());

    let concrete = FakeEngine::with_config(
        helper(),
        FakeConfig {
            chat_text: "Hello from the fake engine.".into(),
            ..FakeConfig::default()
        },
    );
    let engine: Arc<dyn Engine> = Arc::new(FakeEngine::with_config(
        helper(),
        FakeConfig {
            chat_text: "Hello from the fake engine.".into(),
            ..FakeConfig::default()
        },
    ));
    let pa = prepared_for(&concrete, dir.path(), "default");
    let pc = prepared_for(&concrete, dir.path(), "coder");

    let out_a = start_alias(&reg, &engine, &pa, dir.path(), "default").await;
    let out_c = start_alias(&reg, &engine, &pc, dir.path(), "coder").await;
    assert!(out_a.published && out_c.published, "{out_a:?} {out_c:?}");
    let (port_a, port_c) = (out_a.port.unwrap(), out_c.port.unwrap());
    assert_ne!(port_a, port_c);

    let v = chat(port_a, "default").await.expect("default serves");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );
    let v = chat(port_c, "coder").await.expect("coder serves");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );

    // Stop default while coder runs: coder's next request still succeeds, default's port is
    // released and its queue is walled, coder's queue and map entry are untouched.
    let stopped = reg.stop("default").await.expect("stop default");
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    let default_handle = reg
        .runner_handle("default")
        .await
        .expect("default's runner");
    wait_until(
        || default_handle.view().state == RunnerState::Stopped,
        Duration::from_secs(15),
        "default to stop",
    )
    .await;
    let v = chat(port_c, "coder")
        .await
        .expect("coder still serves after default stopped");
    assert_eq!(
        v["choices"][0]["message"]["content"],
        "Hello from the fake engine."
    );
    assert_eq!(
        reg.runner_handle("coder").await.unwrap().view().state,
        RunnerState::Running
    );
    assert_eq!(
        reg.snapshot().await.len(),
        2,
        "stopping never removes a map entry"
    );

    let stopped_c = reg.stop("coder").await.expect("stop coder");
    assert!(stopped_c.error.is_none(), "{:?}", stopped_c.error);
}

#[tokio::test(flavor = "multi_thread")]
async fn external_edit_and_unparsable_file_follow_the_visibility_guard() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports);
    assert_eq!(reg.snapshot().await.len(), 2);

    // A hand edit of coder's model_alias is picked up by the next refresh: the new id routes,
    // the old one does not, and both agree with the listing (the same map object).
    let mut edited = reg.store().get("coder").expect("coder's definition");
    edited.model_alias = Some("coder-2".into());
    reg.store().put(&edited).expect("the hand edit writes");
    assert!(reg.refresh().await, "a changed stat rebuilds the map");
    let map = reg.snapshot().await;
    assert_eq!(
        map.route_model(Some("coder-2")),
        RouteOutcome::Instance {
            alias: "coder".into(),
            kind: RouteKind::Id
        }
    );
    assert_eq!(
        map.route_model(Some("coder-1.7B")),
        RouteOutcome::NotFound {
            id: "coder-1.7B".into(),
            known: map.known_ids()
        }
    );
    assert!(!reg.refresh().await, "no stat change, no rebuild");

    // A file truncated mid-write keeps the previous map serving for that alias (section 1.5):
    // coder keeps routing on coder-2, default is untouched, nothing is rewritten.
    let path = reg.store().path("coder").unwrap();
    let good = std::fs::read(&path).unwrap();
    std::fs::write(&path, &good[..good.len() / 2]).expect("truncate");
    let _ = reg.refresh().await;
    let map = reg.snapshot().await;
    assert_eq!(
        map.route_model(Some("coder-2")),
        RouteOutcome::Instance {
            alias: "coder".into(),
            kind: RouteKind::Id
        },
        "the half-written record never became a map"
    );
    assert_eq!(map.len(), 2);
    // Completing the write swaps the new map in one step.
    std::fs::write(&path, &good).expect("complete the write");
    // mtime may not move within one filesystem tick; force a size change back and forth.
    let bigger = format!("{}\n", String::from_utf8_lossy(&good));
    std::fs::write(&path, bigger.as_bytes()).expect("a different size");
    assert!(reg.refresh().await, "the completed write rebuilds");
    let map = reg.snapshot().await;
    assert_eq!(
        map.route_model(Some("coder-2")),
        RouteOutcome::Instance {
            alias: "coder".into(),
            kind: RouteKind::Id
        }
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_definition_for_a_new_alias_appears_on_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let ports = Arc::new(PortRegistry::new());
    let reg = registry(dir.path(), ports);
    // Written behind the registry's back (the CLI-with-no-gateway case, section 4.1).
    reg.store()
        .put(&definition("scribe", Some("scribe-3b")))
        .expect("put");
    assert!(reg.refresh().await);
    let map = reg.snapshot().await;
    assert_eq!(map.len(), 3);
    assert_eq!(
        map.route_model(Some("scribe")),
        RouteOutcome::Instance {
            alias: "scribe".into(),
            kind: RouteKind::Id
        }
    );
    assert!(reg.runner_handle("scribe").await.is_some());
    let _ = QueueParams::default();
}
