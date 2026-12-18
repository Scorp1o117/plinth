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

// The desktop's pre-teardown check and the shared host's start both use a real BasaltAdapter.
// No engine installation, GPU, model download or Python installation is required.
#[tokio::test(flavor = "multi_thread")]
async fn unready_basalt_cannot_replace_a_healthy_resident_375() {
    use plinth_engines::basalt::{BasaltAdapter, checked_switch_options};
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let build = lib.build_dir(EngineId::Basalt, "v0.8.0-cuda13");
    std::fs::create_dir_all(build.join("bin")).unwrap();
    std::fs::write(build.join("bin/basalt"), b"test stand-in, not an engine").unwrap();
    let python = t.path().join("strata-control").join("python.exe");
    std::fs::create_dir_all(python.parent().unwrap()).unwrap();
    std::fs::write(&python, b"not a runnable interpreter").unwrap();
    std::fs::write(build.join("uv.lock"), "[[package]]\nname='basalt'\n").unwrap();
    let record = serde_json::json!({
        "engine": "basalt", "version": "v0.8.0", "backend": "cuda13", "mode": "downloaded",
        "server_exe": "bin/basalt", "bin_dir": "bin", "components": {"python": python},
        "created_at": "2026-12-18T00:00:00Z"
    });
    std::fs::write(build.join("engine.json"), record.to_string()).unwrap();
    let native = t.path().join("fixture.basalt");
    std::fs::write(&native, b"tiny native-pack stand-in").unwrap();
    let candidate = ModelFiles::open(&native).unwrap();
    let basalt = Arc::new(BasaltAdapter::new(lib.clone()));
    let opts = LaunchOptions::default();

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let resident = host.switch_to_approved(Arc::new(FakeAdapter::new(&lib, "keep-me")), &dummy_model(), &opts, PresetId::Balanced,
        &HardwareFacts::default(), &fast(), None, &NoProgress).await.unwrap();
    for error in [
        checked_switch_options(basalt.as_ref(), &candidate, opts.clone()).unwrap_err(),
        host.switch_to_approved(basalt.clone(), &candidate, &opts, PresetId::Balanced, &HardwareFacts::default(),
            &fast(), None, &NoProgress).await.unwrap_err(),
    ] {
        assert_eq!(error.coded().code, Code::BasaltServePythonUnready, "{error}");
        assert!(error.to_string().contains(&python.display().to_string()), "{error}");
        assert_eq!(error.coded().params["mode"], "downloaded");
    }
    let still = host.supervisor.status().await.unwrap();
    assert_eq!((still.id, still.pid), (resident.status.id, resident.status.pid));
    assert_eq!(host.running().unwrap().alias, "keep-me");
    let response = reqwest::Client::new().get(format!("http://127.0.0.1:{}/health", still.port)).send().await.unwrap();
    assert!(response.status().is_success());
    assert!(!lib.root().join("venvs").exists(), "checking never prepares a repair environment");
    assert_eq!(std::fs::read(&python).unwrap(), b"not a runnable interpreter");
    std::fs::remove_file(build.join("uv.lock")).unwrap();
    let checked = checked_switch_options(basalt.as_ref(), &candidate, opts.clone()).unwrap();
    assert_eq!(checked.build.unwrap().version, "v0.8.0");
    assert!(opts.build.is_none(), "the switch pin was not saved");
    host.shutdown().await;
}

// The GGUF conversion route with multiple installed builds: with no reusable pack anywhere the active, locked
// build is still the one checked, and its unready Python refuses the switch before the old resident is stopped.
#[tokio::test(flavor = "multi_thread")]
async fn unready_basalt_gguf_cannot_replace_a_healthy_resident_375() {
    use plinth_engines::basalt::{BasaltAdapter, checked_switch_options};
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    for version in ["v0.7.1", "v0.8.0"] {
        let build = lib.build_dir(EngineId::Basalt, &format!("{version}-cuda13"));
        std::fs::create_dir_all(build.join("bin")).unwrap();
        std::fs::write(build.join("bin/basalt"), b"test stand-in, not an engine").unwrap();
        std::fs::create_dir_all(build.join("tools")).unwrap();
        std::fs::write(build.join("tools/model_file.py"), "VERSION = 2\n").unwrap();
        for f in plinth_engines::basalt::CONVERTER_FILES {
            let p = build.join("converter").join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("# {f}")).unwrap();
        }
        let python = t.path().join(format!("strata-control-{version}")).join("python.exe");
        std::fs::create_dir_all(python.parent().unwrap()).unwrap();
        std::fs::write(&python, b"not a runnable interpreter").unwrap();
        if version == "v0.8.0" {
            std::fs::write(build.join("uv.lock"), "[[package]]\nname = \"basalt\"\nversion = \"0\"\nsource = { virtual = \".\" }\n").unwrap();
        }
        let record = serde_json::json!({
            "engine": "basalt", "version": version, "backend": "cuda13", "mode": "downloaded",
            "server_exe": "bin/basalt", "bin_dir": "bin",
            "components": {"converter_dir": "root:converter", "python": python},
            "created_at": "2026-12-18T00:00:00Z"
        });
        std::fs::write(build.join("engine.json"), record.to_string()).unwrap();
    }
    let model_dir = t.path().join("models");
    std::fs::create_dir_all(&model_dir).unwrap();
    let model_path = model_dir.join("small.gguf");
    let mut bytes = b"GGUF".to_vec();
    bytes.extend_from_slice(&3u32.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    bytes.extend_from_slice(&0u64.to_le_bytes());
    std::fs::write(&model_path, bytes).unwrap();
    let candidate = ModelFiles::open(&model_path).unwrap();
    let basalt = Arc::new(BasaltAdapter::new(lib.clone()));
    let opts = LaunchOptions::default();

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let resident = host
        .switch_to_approved(Arc::new(FakeAdapter::new(&lib, "keep-me")), &dummy_model(), &opts, PresetId::Balanced, &HardwareFacts::default(), &fast(), None, &NoProgress)
        .await
        .unwrap();
    let checked_err = checked_switch_options(basalt.as_ref(), &candidate, opts.clone()).unwrap_err();
    let host_err = host
        .switch_to_approved(basalt.clone(), &candidate, &opts, PresetId::Balanced, &HardwareFacts::default(), &fast(), None, &NoProgress)
        .await
        .unwrap_err();
    for error in [&checked_err, &host_err] {
        assert_eq!(error.coded().code, Code::BasaltServePythonUnready, "{error}");
        assert_eq!(error.coded().params["version"], "v0.8.0");
        assert_eq!(error.coded().params["mode"], "downloaded");
        assert!(error.to_string().contains("python.exe"), "{error}");
    }
    let still = host.supervisor.status().await.unwrap();
    assert_eq!((still.id, still.pid), (resident.status.id, resident.status.pid));
    assert_eq!(host.running().unwrap().alias, "keep-me");
    let response = reqwest::Client::new().get(format!("http://127.0.0.1:{}/health", still.port)).send().await.unwrap();
    assert!(response.status().is_success());
    assert!(!lib.root().join("venvs").exists(), "checking never prepares a repair environment");
    assert!(opts.build.is_none(), "the check did not pin the caller's options");
    host.shutdown().await;
}
