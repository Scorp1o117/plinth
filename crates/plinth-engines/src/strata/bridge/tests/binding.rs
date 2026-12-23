use super::*;
use crate::instances::DraftFileRef;
use crate::types::Drafting;

// Capture the same selection as the host before handing options to the
// bridge. Mutations below happen after that read, before the plan locks.
fn reviewed(f: &Fixture, mut r: Request, name: &str) -> Request {
    let id = format!("local/example/r1/{name}");
    let (path, files) =
        crate::manage::instance_draft_files(&f.lib, EngineId::Strata, &id).unwrap();
    assert_eq!(files, [path.clone()]);
    let (sha256, size_bytes) = sha256_file(&path).unwrap();
    r.instance.launch.draft_model = Some(id);
    r.instance.launch.draft_files = vec![DraftFileRef {
        path: path.to_str().unwrap().to_owned(),
        sha256,
        size_bytes,
    }];
    r.options.draft_model = Some(path);
    r
}

fn replace(path: &Path) {
    let modified = path.metadata().unwrap().modified().unwrap();
    let new = path.with_extension("replacement");
    fs::write(&new, b"pack-B").unwrap();
    fs::File::options()
        .write(true)
        .open(&new)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    fs::rename(new, path).unwrap();
    assert_eq!(path.metadata().unwrap().modified().unwrap(), modified);
    assert_eq!(path.metadata().unwrap().len(), 6);
}

fn refused(f: &Fixture, r: Request) {
    let err = r.plan(&f.lib).err().expect("accepted stale draft binding");
    assert!(err.contains("drafter binding"), "{err}");
}

#[test]
fn before_lock_cached_gguf_same_size_and_mtime() {
    // A thread-private folder for this example's locks, kept alive until after the exclusive lock is dropped.
    #[cfg(target_os = "linux")]
    let lock_dir = tempfile::tempdir().unwrap();
    #[cfg(target_os = "linux")]
    plinth_runtime::filelock::test_hooks::use_lock_dir_on_this_thread(
        lock_dir.path().to_path_buf(),
    );
    let f = Fixture::new();
    let m = f.gguf();
    let pack = f.dir.join("draft.pack");
    fs::write(&pack, b"pack-A").unwrap();
    let r = reviewed(&f, f.qwen(&m, None), "draft.pack");
    replace(&pack);
    refused(&f, r);
    let lock = crate::mtp::maintenance_lock(&pack);
    assert!(
        lock.is_ok(),
        "maintenance lock failed: {}",
        match lock.as_ref().err() {
            Some(crate::Error::Io { source, .. }) => match source.raw_os_error() {
                Some(code) => format!("category=io os_error={code}"),
                None => "category=io os_error=none".to_string(),
            },
            Some(crate::Error::Unsupported(_)) => "category=refused os_error=none".to_string(),
            _ => "category=other os_error=none".to_string(),
        }
    );
    drop(lock);
}

#[test]
fn before_lock_rebound_instance_keeps_old_effective_path() {
    let f = Fixture::new();
    for name in ["a.pack", "b.pack"] {
        fs::write(f.dir.join(name), b"pack-A").unwrap();
    }
    let mut r = reviewed(&f, f.direct(), "a.pack");
    let other = reviewed(&f, f.direct(), "b.pack");
    r.instance.launch = other.instance.launch;
    refused(&f, r);
}

#[test]
fn before_lock_wrong_recorded_path_or_logical_id() {
    let f = Fixture::new();
    let other = f.dir.join("other.pack");
    fs::write(&other, b"pack-A").unwrap();
    fs::write(f.dir.join("draft.pack"), b"pack-A").unwrap();
    let mut r = reviewed(&f, f.direct(), "draft.pack");
    r.instance.launch.draft_files[0].path = other.to_string_lossy().into_owned();
    refused(&f, r);
    let mut r = reviewed(&f, f.direct(), "draft.pack");
    r.instance.launch.draft_model = Some("local/example/r1/other.pack".into());
    refused(&f, r);
}

#[test]
fn active_selection_needs_one_exact_bound_file() {
    let f = Fixture::new();
    fs::write(f.dir.join("draft.pack"), b"pack-A").unwrap();
    let request = || reviewed(&f, f.direct(), "draft.pack");
    let mut r = request();
    r.options.draft_model = None;
    refused(&f, r);
    let mut r = request();
    r.instance.launch.draft_files.clear();
    r.instance.launch.draft_unbound = true;
    refused(&f, r);
    let mut r = request();
    let duplicate = r.instance.launch.draft_files[0].clone();
    r.instance.launch.draft_files.push(duplicate);
    refused(&f, r);
    let mut r = request();
    r.instance.launch.draft_files[0].size_bytes += 1;
    refused(&f, r);
}

#[test]
fn off_keeps_the_reference_without_opening_the_missing_pack() {
    let f = Fixture::new();
    let pack = f.dir.join("draft.pack");
    fs::write(&pack, b"pack-A").unwrap();
    let mut r = reviewed(&f, f.direct(), "draft.pack");
    r.instance.launch.tuning = Some(json!({"drafting":"off"}));
    r.options = crate::manage::instance_options(&r.instance).unwrap();
    assert_eq!(r.options.tuning.drafting, Some(Drafting::Off));
    let mut stale = reviewed(&f, f.direct(), "draft.pack");
    stale.instance.launch.tuning = r.instance.launch.tuning.clone();
    fs::remove_file(&pack).unwrap();
    // Even stale active options must be stopped before probing this file.
    refused(&f, stale);
    let p = r.plan(&f.lib).unwrap();
    assert_eq!(p.instance.launch.draft_files.len(), 1);
    assert!(p.identity.draft.is_empty());
    assert!(p.launch.prepared.options.draft_model.is_none());
    let cfg = config(&p, 18174);
    assert_eq!(cfg["drafting"], "off");
    assert!(cfg["draft_model"].is_null());
    assert!(!cfg["args"].to_string().contains("--draft-model"));
    fs::write(&pack, b"pack-B").unwrap();
    let _guard = crate::mtp::maintenance_lock(&pack).unwrap();
    spec(&p, 18175).unwrap();
}

#[test]
fn fresh_cached_native_rebind_needs_new_approval() {
    let f = Fixture::new();
    let m = f.native();
    let pack = f.dir.join("draft.pack");
    fs::write(&pack, b"pack-A").unwrap();
    let request = || reviewed(&f, f.qwen(&m, None), "draft.pack");
    let r = request();
    let original = r.instance.clone();
    let plan = r.plan(&f.lib).unwrap();
    assert_eq!(plan.identity.draft[0].sha256, sha256_bytes(b"pack-A"));
    assert_eq!(config(&plan, 18176)["draft_model"], json!(pack));
    assert!(crate::mtp::maintenance_lock(&pack).is_err());
    let approved = plan.definition().unwrap();
    drop(plan);
    let mut same = request();
    same.instance = original.clone();
    let plan = same.plan(&f.lib).unwrap();
    plan.check_approval(&approved).unwrap();
    replace(&pack);
    assert!(spec(&plan, 18177).is_err());
    drop(plan);
    let mut rebound = request();
    let launch = rebound.instance.launch;
    rebound.instance = original;
    rebound.instance.launch = launch;
    let fresh = rebound.plan(&f.lib).unwrap();
    assert_eq!(fresh.identity.draft[0].sha256, sha256_bytes(b"pack-B"));
    assert!(fresh.check_approval(&approved).is_err());
    fresh.check_approval(&fresh.definition().unwrap()).unwrap();
}
