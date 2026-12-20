use super::*;
use plinth_engines::instances::gateway_lock::try_acquire;
use std::process::Command;

use plinth_engines::instances::identity::store::HostWatch;

fn attempted(reg: &InstanceRegistry, watch: Option<&HostWatch<'_>>, id: &LaunchIdentity) -> bool {
    let expected = reg.store().get("local").unwrap();
    let (launch, _) = prepare(reg, &expected, id.effective.context.unwrap(), false);
    let Some(live) = watch.and_then(HostWatch::observe) else {
        return false;
    };
    live.consume(&launch, id, &approval(), &approval(), |_, _| {})
        .is_some()
}

fn reader(root: &Path) -> InstanceRegistry {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    InstanceRegistry::new(
        InstanceStore::new(&Library::new(root)),
        Arc::new(PortRegistry::new()),
    )
}

fn child(root: &Path, role: &str) -> bool {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "live::cross_process_reader", "--nocapture"])
        .env("PLINTH_TEST_318_ROOT", root)
        .env("PLINTH_TEST_318_ROLE", role)
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn cross_process_reader() {
    let Some(root) = std::env::var_os("PLINTH_TEST_318_ROOT") else {
        return;
    };
    let root = Path::new(&root);
    let reg = reader(root);
    let role = std::env::var("PLINTH_TEST_318_ROLE").unwrap();
    let inst = reg.store().get("local").unwrap();
    let (_, a) = prepare(&reg, &inst, 512, false);
    let owner = try_acquire(reg.library(), 0).ok();
    let watch = owner
        .as_ref()
        .and_then(|lock| HostWatch::begin(&reg, lock, "local"));
    if role == "successor" {
        assert!(owner.is_some());
        let (receipt, b) = start(&reg, 1024).await;
        assert!(reg.published_port("local").await.is_some());
        assert!(receipt.save(&b, &approval()).is_err());
        assert!(!attempted(&reg, watch.as_ref(), &a));
        assert!(!attempted(&reg, watch.as_ref(), &b));
        let cold = child(root, "during");
        reg.stop("local").await.unwrap();
        assert!(cold);
        return;
    }
    assert_eq!(owner.is_some(), role == "restart");
    let history = matches(&reg, &a);
    let consumed = attempted(&reg, watch.as_ref(), &a);
    eprintln!("reader={role} history={history} consumed={consumed}");
    assert!(history && !consumed);
}

fn snapshot(reg: &InstanceRegistry) -> [Option<Vec<u8>>; 3] {
    [
        reg.store().path("local").unwrap(),
        path(reg),
        path(reg).with_extension("revoked"),
    ]
    .map(|p| match fs::read(p) {
        Ok(bytes) => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => panic!("{e}"),
    })
}

#[tokio::test]
async fn double_failure_cannot_promote_unchanged_history() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let reg = fixture(root);
    let owner = try_acquire(reg.library(), 0).unwrap();
    let watch = HostWatch::begin(&reg, &owner, "local").unwrap();
    let (first, a) = start(&reg, 512).await;
    first.save(&a, &approval()).unwrap();
    assert!(attempted(&reg, Some(&watch), &a));
    reg.stop("local").await.unwrap();
    drop(owner);
    let legacy = reg.store().path("local").unwrap();
    let revoked = path(&reg).with_extension("revoked");
    fs::write(&revoked, b"unrelated").unwrap();
    let before = snapshot(&reg);
    #[cfg(windows)]
    let guards = [
        super::publication::deny_delete(&legacy),
        super::publication::deny_delete(&revoked),
    ];
    #[cfg(unix)]
    let dirs = {
        use std::os::unix::fs::PermissionsExt;
        let dirs = [legacy.parent().unwrap(), revoked.parent().unwrap()];
        let saved = dirs.map(|p| fs::metadata(p).unwrap().permissions());
        for p in dirs {
            fs::set_permissions(p, fs::Permissions::from_mode(0o555)).unwrap();
        }
        if tempfile::NamedTempFile::new_in(dirs[0]).is_ok() {
            for (p, m) in dirs.into_iter().zip(saved) {
                fs::set_permissions(p, m).unwrap();
            }
            eprintln!("requires an unprivileged test user for directory denial");
            return;
        }
        (dirs, saved)
    };
    let during = child(root, "successor");
    #[cfg(windows)]
    drop(guards);
    #[cfg(unix)]
    for (p, m) in dirs.0.into_iter().zip(dirs.1) {
        fs::set_permissions(p, m).unwrap();
    }
    assert_eq!(before, snapshot(&reg));
    drop(reg);
    let restart = child(root, "restart");
    let reg = reader(root);
    assert!(before == snapshot(&reg));
    let owner = try_acquire(reg.library(), 0).unwrap();
    let watch = HostWatch::begin(&reg, &owner, "local").unwrap();
    let (next, c) = start(&reg, 2048).await;
    next.save(&c, &approval()).unwrap();
    let recovered = attempted(&reg, Some(&watch), &c);
    reg.stop("local").await.unwrap();
    eprintln!("unchanged=true during={during} restarted={restart} recovered={recovered}");
    assert!(during && restart && recovered);
}

#[tokio::test]
async fn consume_checks_real_spec_inputs_owner_and_schema_one_edit() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let owner = try_acquire(reg.library(), 0).unwrap();
    let watch = HostWatch::begin(&reg, &owner, "local").unwrap();
    let detached = InstanceRegistry::new(reg.store().clone(), Arc::new(PortRegistry::new()));
    let other_watch = HostWatch::begin(&detached, &owner, "local").unwrap();
    let (receipt, id) = start(&reg, 512).await;
    let outcome = receipt.outcome().clone();
    assert!(!attempted(&reg, Some(&watch), &id));
    receipt.save(&id, &approval()).unwrap();
    let current = reg.store().get("local").unwrap();
    let (mut launch, _) = prepare(&reg, &current, 512, false);
    let observe = || watch.observe().unwrap();
    let refuse = |_, _| panic!("unexpected consumption");
    let mut actual = None;
    observe()
        .consume(&launch, &id, &approval(), &approval(), |pid, port| {
            actual = Some((pid, port));
        })
        .unwrap();
    assert_eq!(actual, Some((outcome.pid.unwrap(), outcome.port.unwrap())));
    assert!(!attempted(&reg, None, &id));
    let other = tempfile::tempdir().unwrap();
    let wrong_owner = try_acquire(&Library::new(other.path()), 0).unwrap();
    assert!(HostWatch::begin(&reg, &wrong_owner, "local").is_none());

    assert!(!attempted(&detached, Some(&other_watch), &id));
    let (wrong_spec, same_id) = prepare(&reg, &current, 512, true);
    assert_eq!(same_id, id);
    assert!(observe()
        .consume(&wrong_spec, &id, &approval(), &approval(), refuse)
        .is_none());
    let mut changed = approval();
    changed.hashed = false;
    assert!(observe()
        .consume(&launch, &id, &approval(), &changed, refuse)
        .is_none());
    launch.prepared.options.context = Some(1024);
    assert!(observe()
        .consume(&launch, &id, &approval(), &approval(), refuse)
        .is_none());
    launch.prepared.options.context = Some(512);
    let locks = std::mem::take(&mut launch.locks);
    assert!(observe()
        .consume(&launch, &id, &approval(), &approval(), refuse)
        .is_none());
    launch.locks = locks;
    let pending = observe();
    let store = InstanceStore::new(reg.library());
    let mut edited = current.clone();
    edited.launch.profile = Some("revised".into());
    store.put(&edited).unwrap();
    assert!(pending
        .consume(&launch, &id, &approval(), &approval(), refuse)
        .is_none());
    reg.stop("local").await.unwrap();
    assert_eq!(
        store.get("local").unwrap().launch.profile,
        edited.launch.profile
    );
}

#[tokio::test]
async fn lifecycle_and_writer_stay_locked_through_consumption() {
    use std::{
        future::Future,
        task::{Context, Waker},
    };
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let owner = try_acquire(reg.library(), 0).unwrap();
    let watch = HostWatch::begin(&reg, &owner, "local").unwrap();
    let (receipt, id) = start(&reg, 512).await;
    receipt.save(&id, &approval()).unwrap();
    let current = reg.store().get("local").unwrap();
    let (launch, _) = prepare(&reg, &current, 512, false);
    let observe = || watch.observe().unwrap();
    let stale = observe();
    let mut stop = Box::pin(reg.stop("local"));
    let writer = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(reg.store().dir().join(plinth_engines::instances::LOCK_FILE))
        .unwrap();
    observe()
        .consume(&launch, &id, &approval(), &approval(), |_, _| {
            assert!(matches!(
                writer.try_lock(),
                Err(fs::TryLockError::WouldBlock)
            ));
            // Force a competing stop to attempt the lifecycle lock before we return.
            assert!(stop
                .as_mut()
                .poll(&mut Context::from_waker(Waker::noop()))
                .is_pending());
        })
        .unwrap();
    writer.try_lock().unwrap();
    drop(writer);
    stop.await.unwrap();
    let (successor, same) = start(&reg, 512).await;
    assert_eq!(same, id);
    successor.save(&same, &approval()).unwrap();
    assert!(stale
        .consume(&launch, &id, &approval(), &approval(), |_, _| panic!(
            "stale"
        ))
        .is_none());
    assert!(attempted(&reg, Some(&watch), &same));
    reg.stop("local").await.unwrap();
}

#[tokio::test]
async fn runner_relaunch_without_registry_writeback_cannot_inherit_a_plan() {
    use plinth_engines::runner::LaunchRequest;
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let owner = try_acquire(reg.library(), 0).unwrap();
    let watch = HostWatch::begin(&reg, &owner, "local").unwrap();
    let (receipt, id) = start(&reg, 512).await;
    let old = receipt.outcome().clone();
    receipt.save(&id, &approval()).unwrap();
    let before = snapshot(&reg);
    let stale = watch.observe().unwrap();
    let runner = reg.runner_handle("local").await.unwrap();
    let current = reg.store().get("local").unwrap();
    let (launch, _) = prepare(&reg, &current, 512, false);
    let spec = launch
        .engine
        .launch(
            &launch.prepared,
            &launch.preset,
            &launch.hw,
            old.port.unwrap(),
        )
        .unwrap();
    assert!(runner.stop(&*launch.engine, &spec).await.error.is_none());
    let next = runner
        .start(LaunchRequest::new(
            launch.engine.clone(),
            &launch.prepared,
            &launch.preset,
            &launch.hw,
            plinth_engines::mtp::lock_paths(&launch.prepared.model.files).unwrap(),
            "llama",
        ))
        .await;
    assert!(next.published && next.run_dir != old.run_dir);
    assert_eq!(snapshot(&reg), before);
    assert!(stale
        .consume(&launch, &id, &approval(), &approval(), |_, _| panic!(
            "relaunch"
        ))
        .is_none());
    assert!(!attempted(&reg, Some(&watch), &id));
    reg.stop("local").await.unwrap();
}

#[tokio::test]
async fn no_evidence_leaves_normal_launch_available() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let owner = try_acquire(reg.library(), 0).unwrap();
    let watch = HostWatch::begin(&reg, &owner, "local").unwrap();
    let current = reg.store().get("local").unwrap();
    let (launch, id) = prepare(&reg, &current, 512, false);
    assert!(!attempted(&reg, Some(&watch), &id));
    let ordinary = launch.start_for(&reg, &current).await.unwrap();
    assert!(ordinary.published && !path(&reg).exists());
    assert!(!attempted(&reg, Some(&watch), &id));
    reg.stop("local").await.unwrap();
}

#[tokio::test]
async fn reacquiring_ownership_does_not_revive_a_retained_registry() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let id = {
        let owner = try_acquire(reg.library(), 0).unwrap();
        let watch = HostWatch::begin(&reg, &owner, "local").unwrap();
        let (receipt, id) = start(&reg, 512).await;
        receipt.save(&id, &approval()).unwrap();
        assert!(attempted(&reg, Some(&watch), &id));
        id
    };
    let before = snapshot(&reg);
    let owner = try_acquire(reg.library(), 0).unwrap();
    let watch = HostWatch::begin(&reg, &owner, "local").unwrap();
    assert!(matches(&reg, &id));
    assert!(!attempted(&reg, Some(&watch), &id));
    assert_eq!(before, snapshot(&reg));
    reg.stop("local").await.unwrap();
}
