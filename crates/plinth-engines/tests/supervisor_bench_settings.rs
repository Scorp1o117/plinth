//! Supervisor switch/restart regression: the #368 Restart record keeps the standard-benchmark
//! settings of the run that was actually published, and a later switch replaces them instead of
//! serving the old instance's settings.

mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::FakeAdapter;
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::hardware::HardwareFacts;
use plinth_engines::host::EngineHost;
use plinth_engines::library::Library;
use plinth_engines::metrics::{GpuMode, MetricsConfig, MetricsService};
use plinth_engines::supervisor::StartOptions;
use plinth_engines::types::{LaunchOptions, ModelFiles, PresetId};

#[test]
#[ignore]
fn fake_engine_process() {
    common::run_fake_engine();
}

fn own_model(dir: &Path, name: &str, file: &str) -> ModelFiles {
    let path = dir.join(file);
    std::fs::write(&path, b"GGUF").unwrap();
    ModelFiles {
        name: name.into(),
        shards: vec![path],
        total_bytes: 4,
        facts: Default::default(),
        companions: vec![],
    }
}

fn fast() -> StartOptions {
    StartOptions {
        ready_timeout: Duration::from_secs(30),
        poll_interval: Duration::from_millis(25),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn supervisor_switch_binds_bench_settings_to_the_published_instance() {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let lib = Library::new(dir.join("lib"));
    let gw = Gateway::start(GatewayConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        ..Default::default()
    })
    .await
    .unwrap();
    let metrics = MetricsService::start(MetricsConfig {
        gpu: GpuMode::Off,
        probe_engine: false,
        ..Default::default()
    })
    .unwrap();
    let host = EngineHost::with_metrics(lib, gw, metrics);

    let alpha_model = own_model(&dir, "alpha", "model-alpha.gguf");
    let mut alpha = FakeAdapter::new(&host.library, "alpha");
    alpha.llama = true;
    host.switch_to(
        Arc::new(alpha),
        &alpha_model,
        &LaunchOptions::default(),
        PresetId::Balanced,
        &HardwareFacts::default(),
        &fast(),
        &plinth_engines::adapter::NoProgress,
    )
    .await
    .expect("first supervisor switch publishes");
    let first = host.running().expect("first run published");
    let first_settings = host.bench_settings(&first.instance).await;
    assert!(
        first_settings.is_object(),
        "the #368 Restart record must keep the published launch's settings: {first_settings}"
    );
    assert!(first_settings.get("n_threads").is_some(), "{first_settings}");

    let beta_model = own_model(&dir, "beta", "model-beta.gguf");
    let mut beta = FakeAdapter::new(&host.library, "beta");
    beta.llama = true;
    host.switch_to(
        Arc::new(beta),
        &beta_model,
        &LaunchOptions::default(),
        PresetId::Balanced,
        &HardwareFacts::default(),
        &fast(),
        &plinth_engines::adapter::NoProgress,
    )
    .await
    .expect("second supervisor switch publishes");
    let second = host.running().expect("second run published");
    assert_ne!(second.instance, first.instance);
    assert_eq!(
        host.bench_settings(&first.instance).await,
        serde_json::Value::Null,
        "the replaced instance must not keep serving the old RunInfo's settings"
    );
    let second_settings = host.bench_settings(&second.instance).await;
    assert!(second_settings.is_object(), "{second_settings}");
    host.stop().await.expect("supervisor run stops");
}
