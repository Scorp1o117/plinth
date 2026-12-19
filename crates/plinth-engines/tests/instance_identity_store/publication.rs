use super::*;

#[tokio::test]
async fn running_process_must_not_certify_an_unrun_plan() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (first, a) = start(&reg, 512).await;
    let old = first.outcome();
    let (pid, port, dir) = (old.pid, old.port, old.run_dir.clone());
    first.save(&a, &approval()).unwrap();
    let bytes = fs::read(path(&reg)).unwrap();
    let inst = reg.get("local").await.unwrap().definition;
    let (next, b) = prepare(&reg, &inst, 2048, true);
    let result =
        PublishedLaunch::start_for(&reg, &inst, next, b.clone(), &approval(), &approval()).await;
    let mut same = false;
    let mut saved = false;
    if let Ok(second) = result {
        let out = second.outcome();
        same = out.pid == pid && out.port == port && out.run_dir == dir;
        saved = second.save(&b, &approval()).is_ok();
    }
    let replaced = fs::read(path(&reg)).unwrap() != bytes;
    let hit = matches(&reg, &b);
    let original = matches(&reg, &a);
    reg.stop("local").await.unwrap();
    eprintln!("A=512 B=2048 B_refuses_warmup=true same_pid_port_run_dir={same} B_saved={saved} replaced={replaced} hit_A={original} hit_B={hit}");
    assert!(!saved && !hit && !replaced);
}

#[tokio::test]
async fn older_receipt_must_not_overwrite_a_later_save_for_same_process() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (late, a) = start(&reg, 512).await;
    let inst = reg.get("local").await.unwrap().definition;
    let (next, b) = prepare(&reg, &inst, 1024, false);
    let result =
        PublishedLaunch::start_for(&reg, &inst, next, b.clone(), &approval(), &approval()).await;
    let mut lost = false;
    if let Ok(second) = result {
        let same = late.outcome().run_dir == second.outcome().run_dir
            && late.outcome().pid == second.outcome().pid;
        let accepted = second.save(&b, &approval()).is_ok();
        let hit_b = matches(&reg, &b);
        let late_ok = late.save(&a, &approval()).is_ok();
        let now_a = matches(&reg, &a);
        eprintln!("same_pid_dir={same} second_saved={accepted} hit_B_before={hit_b} late_saved={late_ok} hit_A_after={now_a}");
        lost = accepted && hit_b && late_ok && now_a;
    }
    reg.stop("local").await.unwrap();
    assert!(!lost);
}

#[tokio::test]
async fn schema_one_edit_during_run_must_survive_stop() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (receipt, id) = start(&reg, 512).await;
    receipt.save(&id, &approval()).unwrap();
    let independent = InstanceStore::new(reg.library());
    let mut edited = independent.get("local").unwrap();
    edited.launch.profile = Some("revised".into());
    independent.put(&edited).unwrap();
    let during = matches(&reg, &id);
    reg.stop("local").await.unwrap();
    let after = independent.get("local").unwrap();
    let stale = matches(&reg, &id);
    eprintln!(
        "legacy_edit=revised old_hit_during={during} profile_after_stop={:?} old_hit_after={stale}",
        after.launch.profile
    );
    assert!(!during && after.launch.profile == edited.launch.profile && !stale);
}

#[tokio::test]
async fn explicit_model_alias_cannot_degrade_to_engine_default() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let mut inst = reg.store().get("local").unwrap();
    inst.model_alias = Some("wanted-route".into());
    reg.store().put(&inst).unwrap();
    let reg = InstanceRegistry::new(reg.store().clone(), Arc::new(PortRegistry::new()));
    let inst = reg.get("local").await.unwrap().definition;
    let (mut launch, mut id) = prepare(&reg, &inst, 512, false);
    launch.prepared.options.alias = None;
    id.effective.alias = None;
    let result =
        PublishedLaunch::start_for(&reg, &inst, launch, id.clone(), &approval(), &approval()).await;
    let accepted = result.is_ok();
    let saved = result.is_ok_and(|r| r.save(&id, &approval()).is_ok());
    let hit = matches(&reg, &id);
    if accepted {
        reg.stop("local").await.unwrap();
    }
    eprintln!("explicit_model_alias=wanted-route prepared_alias=None accepted={accepted} saved={saved} hit={hit}");
    assert!(!accepted);
}

#[cfg(windows)]
pub(super) fn deny_delete(p: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(p)
        .unwrap()
}

#[cfg(windows)]
#[tokio::test]
async fn actual_windows_replace_failure_does_not_damage_or_promote() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (first, a) = start(&reg, 512).await;
    first.save(&a, &approval()).unwrap();
    reg.stop("local").await.unwrap();
    let cache = path(&reg);
    let original = fs::read(&cache).unwrap();
    let guard = deny_delete(&cache);
    let (winner, b) = start(&reg, 1024).await;
    let fail = winner.save(&b, &approval()).is_err();
    let intact = fs::read(&cache).unwrap() == original;
    let sole = fs::read_dir(cache.parent().unwrap()).unwrap().count() == 1;
    let live = reg.published_port("local").await.is_some();
    let miss = !matches(&reg, &a) && !matches(&reg, &b);
    drop(guard);
    reg.stop("local").await.unwrap();
    let (next, c) = start(&reg, 2048).await;
    let recovered = next.save(&c, &approval()).is_ok() && matches(&reg, &c);
    reg.stop("local").await.unwrap();
    eprintln!("deny_share_delete save_err={fail} intact={intact} tmp_clean={sole} live={live} both_miss={miss} recovered={recovered}");
    assert!(fail && intact && sole && live && miss && recovered);
}

#[tokio::test]
async fn changed_running_port_must_invalidate_receipt() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (first, id) = start(&reg, 512).await;
    first.save(&id, &approval()).unwrap();
    let mut disk = reg.store().get("local").unwrap();
    disk.port = Some(if disk.port == Some(31001) {
        31002
    } else {
        31001
    });
    reg.store().put(&disk).unwrap();
    let hit = matches(&reg, &id);
    reg.stop("local").await.unwrap();
    eprintln!("state=running different_disk_port=true hit={hit}");
    assert!(!hit);
}

#[cfg(windows)]
#[tokio::test]
async fn missing_successor_diagnostics_can_leave_a_stale_hit() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (first, a) = start(&reg, 512).await;
    let dir = first.outcome().run_dir.clone();
    first.save(&a, &approval()).unwrap();
    reg.stop("local").await.unwrap();
    let guard = deny_delete(&reg.store().path("local").unwrap());
    let (second, b) = start(&reg, 1024).await;
    let new_dir = second.outcome().run_dir != dir;
    let rejected = second.save(&b, &approval()).is_err();
    let older = matches(&reg, &a);
    let newer = matches(&reg, &b);
    let live = reg.published_port("local").await.is_some();
    drop(guard);
    reg.stop("local").await.unwrap();
    eprintln!("legacy_deny_share_delete different_run={new_dir} live={live} save_err={rejected} old_hit={older} new_hit={newer}");
    assert!(new_dir && live && rejected && !older && !newer);
    let fresh = InstanceRegistry::new(
        InstanceStore::new(reg.library()),
        Arc::new(PortRegistry::new()),
    );
    assert!(!matches(&fresh, &a));
    let (next, c) = start(&fresh, 2048).await;
    next.save(&c, &approval()).unwrap();
    fresh.stop("local").await.unwrap();
    assert!(matches(&fresh, &c));
}

#[tokio::test]
async fn running_different_instance_generation_blocks_older_save() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (late, a) = start(&reg, 512).await;
    let first_dir = late.outcome().run_dir.clone();
    reg.stop("local").await.unwrap();
    let (winner, b) = start(&reg, 512).await;
    let new_dir = winner.outcome().run_dir != first_dir;
    winner.save(&b, &approval()).unwrap();
    let bytes = fs::read(path(&reg)).unwrap();
    let refused = late.save(&a, &approval()).is_err();
    let intact = fs::read(path(&reg)).unwrap() == bytes;
    let hit = matches(&reg, &b);
    reg.stop("local").await.unwrap();
    eprintln!("same_plan different_dir={new_dir} late_rejected={refused} winner_intact={intact} hit={hit}");
    assert!(new_dir && refused && intact && hit);
}

#[tokio::test]
async fn edit_at_health_check_must_survive_publication() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    fs::write(temp.path().join("edit"), b"").unwrap();
    let (receipt, id) = start(&reg, 512).await;
    let edit_seen = temp.path().join("seen").exists();
    let after = reg.store().get("local").unwrap().launch.profile;
    let saved = receipt.save(&id, &approval()).is_ok();
    let hit = matches(&reg, &id);
    reg.stop("local").await.unwrap();
    eprintln!("during_health revised_readback={edit_seen} profile_at_publish={after:?} old_plan_saved={saved} hit={hit}");
    assert!(edit_seen && after.as_deref() == Some("revised") && !saved && !hit);
}

#[tokio::test]
async fn only_identical_published_plans_can_reuse_and_save_in_order() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let (late, id) = start(&reg, 512).await;
    let inst = reg.get("local").await.unwrap().definition;
    let legacy = reg.store().path("local").unwrap();
    let before = fs::read(&legacy).unwrap();
    let (other, changed) = prepare(&reg, &inst, 2048, true);
    let denied = PublishedLaunch::start_for(&reg, &inst, other, changed, &approval(), &approval())
        .await
        .is_err();
    let (winner, same) = start(&reg, 512).await;
    let reused = winner.outcome().run_dir == late.outcome().run_dir;
    let saved = winner.save(&same, &approval()).is_ok();
    let stale = late.save(&id, &approval()).is_ok();
    let untouched = fs::read(&legacy).unwrap() == before;
    let live = matches(&reg, &id);
    let independent = InstanceStore::new(reg.library());
    let current = independent.get("local").unwrap();
    let unproven = recheck(&independent, &current, &id, &approval(), &approval()).is_ok();
    reg.stop("local").await.unwrap();
    let stopped = independent.get("local").unwrap();
    assert!(denied && reused && saved && !stale && untouched && live && !unproven);
    assert!(recheck(&independent, &stopped, &id, &approval(), &approval()).is_ok());
}

#[tokio::test]
async fn an_untracked_start_cannot_be_relabelled_by_a_later_request() {
    let temp = tempfile::tempdir().unwrap();
    let reg = fixture(temp.path());
    let inst = reg.get("local").await.unwrap().definition;
    let (launch, _) = prepare(&reg, &inst, 512, false);
    let actual = launch.start_for(&reg, &inst).await.unwrap();
    let inst = reg.get("local").await.unwrap().definition;
    let (next, id) = prepare(&reg, &inst, 512, false);
    let result = PublishedLaunch::start_for(&reg, &inst, next, id, &approval(), &approval()).await;
    let port = reg.published_port("local").await;
    reg.stop("local").await.unwrap();
    assert!(actual.published && actual.port == port && result.is_err());
    assert!(!path(&reg).exists());
}

#[tokio::test]
async fn stop_does_not_restore_removed_or_recreated_records() {
    for recreate in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let reg = fixture(temp.path());
        let (receipt, id) = start(&reg, 512).await;
        receipt.save(&id, &approval()).unwrap();
        let store = InstanceStore::new(reg.library());
        let mut replacement = store.get("local").unwrap();
        store.remove("local").unwrap();
        if recreate {
            replacement.created_at = "2024-01-01T00:00:00Z".into();
            store.put(&replacement).unwrap();
        }
        let file = store.path("local").unwrap();
        let expected = fs::read(&file).ok();
        reg.stop("local").await.unwrap();
        assert_eq!(fs::read(&file).ok(), expected);
        assert!(recheck(&store, &replacement, &id, &approval(), &approval()).is_err());
    }
}
