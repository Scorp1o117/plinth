//! The host's start holds the plan it makes under its operation lock to the identity the user approved: another content, or a plan
//! whose files were never read, is `plan_input_changed` and the model that runs is left alone. A start nobody approved a plan for
//! (the model list, the lifecycle) passes `None` and is not compared.
//!
//! The fake engine is this test binary re-run: nothing is read from the model, the identity comes from the adapter's plan.

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use plinth_core::msg::{Code, HasCode};
use plinth_engines::adapter::NoProgress;
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::host::EngineHost;
use plinth_engines::supervisor::StartOptions;
use plinth_engines::*;

/// Re-run by the supervisor as the "engine" process; never part of a normal test run.
#[test]
#[ignore]
fn fake_engine_process() {
    run_fake_engine();
}

fn fast() -> StartOptions {
    StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) }
}

fn approved(id: &str) -> InputIdentity {
    InputIdentity { id: id.into(), hashed: true }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_host_holds_its_own_plan_to_the_approved_files_and_compares_nothing_when_nobody_approved() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let h = EngineHost::new(lib.clone(), gw);
    let model = dummy_model();
    let ok = approved("the files the user approved");

    // the plan the host makes names the approved files: the start goes ahead and the model runs
    let mut a = FakeAdapter::new(&lib, "alpha");
    a.identity = Some(ok.clone());
    h.switch_to_approved(Arc::new(a), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), Some(&ok), &NoProgress)
        .await
        .unwrap_or_else(|e| panic!("the approved files must start: {e}"));
    assert_eq!(h.running().map(|r| r.alias), Some("alpha".into()));

    // the plan names another content: refused under the lock, and the model that runs is not stopped for it
    let mut b = FakeAdapter::new(&lib, "beta");
    b.identity = Some(approved("another content"));
    let e = h
        .switch_to_approved(Arc::new(b), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), Some(&ok), &NoProgress)
        .await
        .unwrap_err();
    assert_eq!(e.coded().code, Code::PlanInputChanged, "{e}");
    assert_eq!(e.coded().params["model"], "dummy");
    assert_eq!(h.running().map(|r| r.alias), Some("alpha".into()), "the refused start left the running model alone");

    // a plan whose files were never read is a preview: not the approved content either
    let mut c = FakeAdapter::new(&lib, "gamma");
    c.identity = Some(InputIdentity { id: "a preview of the files".into(), hashed: false });
    let e = h
        .switch_to_approved(Arc::new(c), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), Some(&ok), &NoProgress)
        .await
        .unwrap_err();
    assert_eq!(e.coded().code, Code::PlanInputChanged, "{e}");
    assert_eq!(h.running().map(|r| r.alias), Some("alpha".into()));

    // an approval that is not of content is refused before any file is compared
    let mut d = FakeAdapter::new(&lib, "delta");
    d.identity = Some(ok.clone());
    let e = h
        .switch_to_approved(Arc::new(d), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), Some(&InputIdentity { id: "ab".into(), hashed: false }), &NoProgress)
        .await
        .unwrap_err();
    assert_eq!(e.coded().code, Code::PlanInputsUnresolved, "{e}");

    // a start nobody approved a plan for (the model list, the lifecycle) passes None: nothing is compared, and it starts
    let mut e = FakeAdapter::new(&lib, "epsilon");
    e.identity = Some(approved("whatever the files are"));
    h.switch_to(Arc::new(e), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &fast(), &NoProgress)
        .await
        .unwrap_or_else(|err| panic!("an unapproved start is not held to an identity: {err}"));
    assert_eq!(h.running().map(|r| r.alias), Some("epsilon".into()));
}
