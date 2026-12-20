//! Local-only cross-language acceptance. The binding tool can only say when
//! to start. All process and port decisions stay with the registry test rig.

use super::*;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires isolated loopback, Python 3 and the repository binding fixture"]
async fn explicit_start() {
    let rig = rig(&[definition("custom", None)]).await;
    let dir = rig._dir.path();
    let fake = dir.join("plinth_fake_engine");
    std::fs::copy(env!("CARGO_BIN_EXE_plinth_fake_engine"), &fake).unwrap();
    let starts = dir.join("plinth-test-starts");
    std::fs::write(&starts, b"").unwrap();

    let before = rig.reg.get("custom").await.unwrap().definition;
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/engine-package/test_first_launch.py");
    let mut gate = Command::new("/usr/bin/python3")
        .arg("-IBS")
        .arg(script)
        .arg("--registry-fixture")
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = gate.stdin.take().unwrap();
    let mut replies = BufReader::new(gate.stdout.take().unwrap()).lines();
    writeln!(input, "{}", serde_json::to_string(&before).unwrap()).unwrap();
    let confirmation = replies.next().unwrap().unwrap();
    assert_eq!(confirmation.len(), 64);
    assert_eq!(std::fs::metadata(&starts).unwrap().len(), 0);
    assert!(rig.reg.get("custom").await.unwrap().view.pid.is_none());

    // Simulate the user's explicit action. No package field supplies a program,
    // flag, environment variable, network address or launch argument.
    let current = rig.reg.get("custom").await.unwrap().definition;
    let engine = FakeEngine::new(&fake);
    let prepared = prepared_for(&engine, dir, &current.alias);
    assert_eq!(prepared.build.executable, fake);
    let launch = InstanceLaunch {
        locks: plinth_engines::mtp::lock_paths(&prepared.model.files).unwrap(),
        prepared,
        engine: Arc::new(engine),
        preset: preset(),
        hw: hardware(),
        ready_timeout: Some(Duration::from_secs(15)),
        poll_interval: Some(Duration::from_millis(25)),
        content: None,
    };
    writeln!(input, "{confirmation}").unwrap();
    writeln!(input, "{}", serde_json::to_string(&current).unwrap()).unwrap();
    assert_eq!(replies.next().unwrap().unwrap(), "start");
    let outcome = launch.start_for(&rig.reg, &current).await.unwrap();
    assert!(outcome.spawned && outcome.published, "{:?}", outcome.error);
    writeln!(input, "published").unwrap();
    drop(input);
    assert!(gate.wait().unwrap().success());

    let base = format!("http://127.0.0.1:{}", outcome.port.unwrap());
    let health = read(&client(), &base, "/health").await;
    let stopped = rig.reg.stop("custom").await.unwrap();
    assert!(stopped.error.is_none(), "{:?}", stopped.error);
    assert_eq!(health.0, 200);
    assert_eq!(health.1["status"], "ok");
    assert_eq!(health.1["engine"], "fake");
    let view = rig.reg.get("custom").await.unwrap().view;
    assert!(!view.is_published() && view.pid.is_none() && view.port.is_none());
    assert_eq!(
        std::fs::read_to_string(starts).unwrap().trim(),
        outcome.pid.unwrap().to_string()
    );
}
