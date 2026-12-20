//! Loopback-only contract for POST /v1/embeddings through both gateway proxy paths.
//! Uses the published-instance setup from responses_gateway_instances with Cargo's fake helper.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use plinth_engines::contract::fake::FakeEngine;
use plinth_engines::contract::{Engine, EngineBuild, ModelFormat, ModelRef, Prepared};
use plinth_engines::gateway::{ActiveBackend, Gateway, GatewayConfig, SecurityConfig};
use plinth_engines::hardware::{Devices, HardwareFacts};
use plinth_engines::instances::registry::InstanceStart;
use plinth_engines::instances::{
    EngineRef, Instance, InstanceRegistry, InstanceStore, LaunchParams,
    ModelRef as InstanceModelRef,
};
use plinth_engines::library::Library;
use plinth_engines::port::PortRegistry;
use plinth_engines::types::{EngineId, LaunchOptions, Preset, PresetId};
use serde_json::{json, Value};

const ACCESS: &str = "offline-embeddings-access-0001";
const ADMIN: &str = "offline-embeddings-management-0002";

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

fn library_model(lib: &Library) {
    let f = lib.root().join("models/owner/repo/rev/model.gguf");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(&f, b"GGUF").unwrap();
}

async fn registry(dir: &Path, aliases: &[&str]) -> InstanceRegistry {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let lib = Library::new(dir.join("lib"));
    library_model(&lib);
    let store = InstanceStore::new(&lib);
    for &alias in aliases {
        let definition = Instance::new(
            alias,
            Some(format!("{alias}-model")),
            EngineRef::no_build_selected(EngineId::LlamaCpp),
            InstanceModelRef {
                sha256: None,
                library_id: "owner/repo/rev/model.gguf".into(),
                name: "model.gguf".into(),
                size_bytes: 4,
                shards: 1,
            },
            LaunchParams::default(),
        );
        store.put(&definition).unwrap();
    }
    let reg = InstanceRegistry::new(store, Arc::new(PortRegistry::new()));
    let engine = Arc::new(FakeEngine::new(env!("CARGO_BIN_EXE_plinth_fake_engine")));
    for &alias in aliases {
        let prepared = prepared_for(&engine, dir, alias);
        let outcome = reg
            .start(
                alias,
                InstanceStart {
                    engine: engine.clone(),
                    prepared: &prepared,
                    preset: &preset(),
                    hw: &hardware(),
                    locks: plinth_engines::mtp::lock_paths(&prepared.model.files).unwrap(),
                    ready_timeout: Some(Duration::from_secs(20)),
                    poll_interval: Some(Duration::from_millis(25)),
                },
            )
            .await
            .unwrap();
        assert!(outcome.published, "{alias}: {:?}", outcome.error);
    }
    reg
}

async fn gateway() -> Gateway {
    let mut security = SecurityConfig::remote_with_key(ACCESS);
    security.management_key = Some(ADMIN.into());
    Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        security,
        ..Default::default()
    })
    .await
    .unwrap()
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap()
}

async fn response(req: reqwest::RequestBuilder, status: u16) -> Value {
    let r = req.send().await.unwrap();
    assert_eq!(r.status().as_u16(), status);
    assert!(r.headers()["content-type"]
        .to_str()
        .unwrap()
        .starts_with("application/json"));
    r.json().await.unwrap()
}

async fn matrix(gw: &Gateway) {
    let c = client();
    let url = format!("http://{}/v1/embeddings?trace=one%2Btwo", gw.addr());
    for key in [None, Some("wrong"), Some(ADMIN)] {
        let req = c.post(&url).json(&json!({"model":"alpha","input":"ping"}));
        let req = if let Some(k) = key {
            req.bearer_auth(k)
        } else {
            req
        };
        assert_eq!(response(req, 401).await["error"]["code"], "key_required");
    }
    for (input, format, vectors) in [
        (json!("你好"), "float", json!([[1, -0.5]])),
        (
            json!(["one", "two"]),
            "float",
            json!([[1, -0.5], [2, -0.5]]),
        ),
        (json!([10, 20]), "base64", json!(["AACAPwAAAL8="])),
        (json!([[1, 2], [3]]), "float", json!([[1, -0.5], [2, -0.5]])),
    ] {
        let body = json!({"model":"alpha","input":input,"encoding_format":format,
            "dimensions":2,"user":"fixture","vendor_extension":{"normalize":false}});
        let v = response(
            c.post(&url)
                .bearer_auth(ACCESS)
                .header("cookie", "fake=1")
                .header("proxy-authorization", "Basic ZmFrZQ==")
                .json(&body),
            200,
        )
        .await;
        assert_eq!(
            v["probe"],
            json!({"body":body,"query":"trace=one%2Btwo","credential":false})
        );
        assert_eq!(v["object"], "list");
        assert_eq!(v["model"], "alpha");
        assert_eq!(v["usage"], json!({"prompt_tokens":7,"total_tokens":7}));
        let data = v["data"].as_array().unwrap();
        assert_eq!(data.len(), vectors.as_array().unwrap().len());
        for (index, row) in data.iter().enumerate() {
            assert_eq!(
                row,
                &json!({"index":index,"object":"embedding","embedding":vectors[index]})
            );
        }
    }
    let v = response(
        c.post(&url)
            .header("x-api-key", ACCESS)
            .json(&json!({"model":"alpha","input":"ping"})),
        200,
    )
    .await;
    assert_eq!(v["probe"]["credential"], false);
    let v = response(
        c.post(&url)
            .bearer_auth(ACCESS)
            .json(&json!({"model":"alpha"})),
        422,
    )
    .await;
    assert_eq!(
        v,
        json!({"error":{"message":"fake engine requires input",
        "type":"invalid_request_error","param":"input","code":"missing_input"}})
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn single_backend_embeddings() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path(), &["alpha"]).await;
    let gw = gateway().await;
    gw.set_backend(Some(ActiveBackend {
        port: reg.published_port("alpha").await.unwrap(),
        alias: "alpha".into(),
        native_messages: false,
        engine: Some(EngineId::LlamaCpp),
    }));
    matrix(&gw).await;
    gw.shutdown().await;
    reg.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn published_embeddings() {
    let dir = tempfile::tempdir().unwrap();
    let reg = registry(dir.path(), &["alpha", "beta"]).await;
    let gw = gateway().await;
    gw.set_registry(Some(reg.clone()));
    matrix(&gw).await;
    let c = client();
    let post = |prefix: &str, model: &str| {
        c.post(format!("http://{}{prefix}/v1/embeddings", gw.addr()))
            .bearer_auth(ACCESS)
            .json(&json!({"model":model,"input":"test"}))
    };
    for (prefix, model, alias) in [
        ("", "alpha-model", "alpha"),
        ("", "beta", "beta"),
        ("", "beta-model", "beta"),
        ("/i/alpha", "beta", "alpha"),
    ] {
        let v = response(post(prefix, model), 200).await;
        assert_eq!(v["model"], alias);
        assert_eq!(v["probe"]["body"]["model"], model);
        assert_eq!(v["probe"]["credential"], false);
    }
    assert_eq!(
        response(post("", "missing"), 404).await["error"]["code"],
        "model_not_found"
    );
    assert_eq!(
        response(post("/i/missing", "alpha"), 404).await["error"]["code"],
        "instance_unknown"
    );
    reg.stop("alpha").await.unwrap();
    assert_eq!(
        response(post("", "alpha-model"), 503).await["error"]["code"],
        "instance_not_running"
    );
    assert_eq!(response(post("", "beta"), 200).await["model"], "beta");
    gw.shutdown().await;
    reg.shutdown().await;
}

#[path = "embeddings_gateway/rerank.rs"]
mod rerank;
