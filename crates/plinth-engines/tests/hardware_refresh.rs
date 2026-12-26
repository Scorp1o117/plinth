//! A replacement start refreshes the hardware facts after the old resident has been stopped,
//! so the successor's automatic GPU placement is not chosen from the VRAM the outgoing model
//! still held. Explicit settings, the effective card set and other occupancy keep their meaning.

mod common;

use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::host::{EngineHost, RunReport};
use plinth_engines::supervisor::StartOptions;
use plinth_engines::*;

/// Re-run by the supervisor as the fake "engine" process; never part of a normal test run.
#[test]
#[ignore]
fn fake_engine_process() {
    common::run_fake_engine();
}

fn gpu(name: &str, free: u64, total: u64) -> GpuFacts {
    GpuFacts {
        name: name.into(),
        vendor: GpuVendor::Nvidia,
        vram_total_mib: total,
        vram_free_mib: Some(free),
        compute_capability: Some((8, 9)),
        driver_version: Some("621.40".into()),
        uuid: None,
    }
}

fn facts(gpus: Vec<GpuFacts>) -> HardwareFacts {
    HardwareFacts { gpus, ram_total_bytes: 32 << 30, ram_free_bytes: Some(16 << 30) }
}

fn fast() -> StartOptions {
    StartOptions { ready_timeout: Duration::from_secs(20), poll_interval: Duration::from_millis(25) }
}

fn model(name: &str) -> ModelFiles {
    let mut m = dummy_model();
    m.name = name.into();
    m
}

fn ngl(report: &RunReport) -> Option<u32> {
    report.spec.args.windows(2).find(|w| w[0] == "-ngl").and_then(|w| w[1].parse().ok())
}

async fn host_for(dir: &std::path::Path) -> Arc<EngineHost> {
    let lib = Library::new(dir.join("lib"));
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    Arc::new(EngineHost::new(lib, gw))
}

#[tokio::test(flavor = "multi_thread")]
async fn replacement_refreshes_hardware_for_auto_layers_notes_and_explicit_or_effective_budget() {
    let t = tempfile::tempdir().unwrap();
    let host = host_for(t.path()).await;
    let adapter: Arc<dyn EngineAdapter> = Arc::new(FakeAdapter {
        report_hw_budget: true,
        note_hw_budget: true,
        use_helper: true,
        ..FakeAdapter::new(&host.library, "fake")
    });
    let opts = LaunchOptions::default();
    let low = facts(vec![gpu("Test GPU", 2048, 12288)]);
    let high = facts(vec![gpu("Test GPU", 12288, 12288)]);
    let occupied_by_other = facts(vec![gpu("Test GPU", 4096, 12288)]);
    let two_low = facts(vec![gpu("GPU 0", 2048, 12288), gpu("GPU 1", 2048, 12288)]);
    let two_asymmetric = facts(vec![gpu("GPU 0", 12288, 12288), gpu("GPU 1", 2048, 12288)]);

    // First start has no old resident: the facts passed in are used as they are.
    host.set_hardware_refresh_override(Some(high.clone()));
    let first = host
        .switch_to(adapter.clone(), &model("alpha"), &opts, PresetId::Balanced, &low, &fast(), &NoProgress)
        .await
        .expect("alpha starts");
    assert_eq!(ngl(&first), Some(1), "initial start uses the given facts: {:?}", first.spec.args);

    // Replacement: the old resident occupied most of the card; the fresh reading after its stop
    // lets the successor use 12288 MiB (6 layers at 2048 MiB each), and its notes match.
    let second = host
        .switch_to(adapter.clone(), &model("beta"), &opts, PresetId::Balanced, &low, &fast(), &NoProgress)
        .await
        .expect("beta replaces alpha");
    assert_eq!(ngl(&second), Some(6), "successor uses post-stop free VRAM: {:?}", second.spec.args);
    assert!(second.notes.iter().any(|n| n.contains("hw-budget-free=12288")), "notes use post-stop facts: {:?}", second.notes);
    assert!(!second.notes.iter().any(|n| n.contains("hw-budget-free=2048")), "notes do not use the stale reading: {:?}", second.notes);

    // Fresh facts still include memory another instance occupies: 4096 MiB -> 2 layers.
    host.set_hardware_refresh_override(Some(occupied_by_other.clone()));
    let third = host
        .switch_to(adapter.clone(), &model("gamma"), &opts, PresetId::Balanced, &low, &fast(), &NoProgress)
        .await
        .expect("gamma replaces beta");
    assert_eq!(ngl(&third), Some(2), "other instance occupancy stays in the fresh budget: {:?}", third.spec.args);

    // An explicit layer count remains the user's decision, whatever the fresh budget says.
    let explicit = LaunchOptions { gpu_layers: Some(7), ..LaunchOptions::default() };
    let fourth = host
        .switch_to(adapter.clone(), &model("delta"), &explicit, PresetId::Balanced, &low, &fast(), &NoProgress)
        .await
        .expect("delta replaces gamma");
    assert_eq!(ngl(&fourth), Some(7), "explicit gpu_layers is preserved: {:?}", fourth.spec.args);

    // Effective one-card route: a launch pinned to card 1 must use only card 1's fresh free VRAM,
    // not card 0's larger free figure or both cards summed.
    host.set_hardware_refresh_override(Some(two_asymmetric.clone()));
    let one_card = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![1])), ..Tuning::default() }, ..LaunchOptions::default() };
    let fifth = host
        .switch_to(adapter, &model("epsilon"), &one_card, PresetId::Balanced, &two_low, &fast(), &NoProgress)
        .await
        .expect("epsilon replaces delta");
    assert_eq!(ngl(&fifth), Some(1), "effective single card decides the automatic layers: {:?}", fifth.spec.args);
    let _ = host.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_launch_uses_the_post_stop_hardware_facts() {
    let t = tempfile::tempdir().unwrap();
    let host = host_for(t.path()).await;
    let first_adapter: Arc<dyn EngineAdapter> = Arc::new(FakeAdapter::new(&host.library, "fake"));
    let opts = LaunchOptions::default();
    let low = facts(vec![gpu("Test GPU", 2048, 12288)]);
    let high = facts(vec![gpu("Test GPU", 12288, 12288)]);
    host.set_hardware_refresh_override(Some(high));
    host.switch_to(first_adapter, &model("alpha"), &opts, PresetId::Balanced, &low, &fast(), &NoProgress).await.expect("alpha starts");

    let retry_adapter: Arc<dyn EngineAdapter> = Arc::new(FakeAdapter {
        report_hw_budget: true,
        use_helper: true,
        fail_first_warm_up: true,
        retry_input_change: Some(Arc::new(AtomicU64::new(0))),
        ..FakeAdapter::new(&host.library, "fake")
    });
    let switched = host
        .switch_to(retry_adapter, &model("beta"), &opts, PresetId::Balanced, &low, &fast(), &NoProgress)
        .await
        .expect("beta starts on the retry");
    assert_eq!(ngl(&switched), Some(6), "the retry spec also uses the fresh facts: {:?}", switched.spec.args);
    assert!(switched.notes.iter().any(|n| n.contains("retrying")), "the retry happened: {:?}", switched.notes);
    let _ = host.stop().await;
}
