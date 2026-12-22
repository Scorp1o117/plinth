use super::*;
use crate::engine_manifest::Trust;
use crate::engine_build::{imported_from, installed_builds, installed_from};
use crate::strata::packages::tests::{installed_hip_pair, installed_pair, FakeHost};
use std::sync::Barrier;
use tempfile::tempdir;

const CUDA: Backend = Backend::Cuda13;
const HIP_RDNA2: Backend = Backend::HipRdna2;
const HIP_RDNA3: Backend = Backend::HipRdna3;

// The fixture signer is not a production key. The store fixture only exercises
// the transaction; a separate test checks rejection by the real public APIs.
fn manifest() -> TrustedManifest {
    let public = include_str!("../../../tests/fixtures/engine-manifest/keys/test-key-a.pub");
    Trust::with_keys(&[public.lines().nth(1).unwrap()])
        .accept_trusted(
            include_bytes!("../../../tests/fixtures/engine-manifest/engine-manifest.json"),
            include_str!("../../../tests/fixtures/engine-manifest/engine-manifest.json.minisig"),
        )
        .unwrap()
}

fn setup(run: impl FnOnce(&Store<'_>, &Activation, &TrustedManifest, &Path)) {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let host = FakeHost::default();
    let store = Store::new(root, &host).unwrap();
    let a = installed_pair(&store, &root.join("first"), "one", "0.1.85");
    run(&store, &a, &manifest(), root);
}

fn setup_hip(run: impl FnOnce(&Store<'_>, &Activation, &TrustedManifest, &Path)) {
    let temp = tempdir().unwrap();
    let root = temp.path();
    let host = FakeHost::default();
    let store = Store::new(root, &host).unwrap();
    let a = installed_hip_pair(&store, &root.join("first"), "hip-one", "0.1.85");
    run(&store, &a, &manifest(), root);
}

fn location(a: &Activation) -> PathBuf {
    let name = directory(&a.package.key, &control(a).unwrap().key);
    a.package.root.parent().unwrap().join(name)
}

#[test]
fn explicit_pair_reopens_both_paths_and_is_discoverable_without_activation() {
    setup(|s, a, m, root| {
        assert!(reopen_in(s, a, CUDA, m).is_err());
        assert!(register_in(s, a, CUDA, m).unwrap().is_some());
        let guard = reopen_in(s, a, CUDA, m).unwrap();
        let b = guard.build();
        let ctl = control(a).unwrap();
        assert_eq!(b.server_exe, a.package.root.join("strata.exe"));
        assert_eq!(b.components["control_dir"], ctl.root);
        assert_eq!(b.components["python"], ctl.root.join("python/python.exe"));
        assert_eq!(b.components["release_json"], ctl.root.join("BUNDLE.json"));
        assert_eq!(imported_from(&b.root).as_ref(), Some(&a.package.root));
        assert_eq!(installed_from(&b.root).as_ref(), Some(b));
        assert!(guard.warning().is_some());
        guard.recheck_in(s).unwrap();
        for package in [&a.package, ctl] {
            assert!(!package.root.join(ENGINE_JSON).exists());
        }
        let listed = installed_builds(&Library::new(root), EngineId::Strata);
        assert_eq!(listed.len(), 1);
        assert_eq!(&listed[0], b);
        assert_eq!(crate::engine_build::installed_builds_checked(&Library::new(root), EngineId::Strata, Some(&b.build)).unwrap(), listed);
        use crate::adapter::EngineAdapter;
        assert_eq!(crate::strata::StrataAdapter::new(Library::new(root)).installed(), listed);
        let inventory = s.inventory().unwrap();
        assert_eq!(inventory.rows.len(), 2);
        assert!(inventory.rejected.is_empty());
        assert!(s.state(&a.package.key.track).unwrap().active.is_none());
    });
}

#[test]
fn same_legacy_name_distinct_builds_and_controls_do_not_overwrite() {
    setup(|s, a, m, root| {
        let b = installed_pair(s, &root.join("second"), "two", "0.1.85");
        let c = installed_pair(s, &root.join("third"), "one", "0.1.86");
        assert_ne!(location(a), location(&b));
        assert_ne!(location(a), location(&c));
        register_in(s, a, CUDA, m).unwrap();
        let file = location(a).join(ENGINE_JSON);
        let original = fs::read(&file).unwrap();
        for selection in [&b, &c, a] {
            register_in(s, selection, CUDA, m).unwrap();
            let row = reopen_in(s, selection, CUDA, m).unwrap();
            assert_eq!(row.build().root, location(selection));
        }
        assert_eq!(fs::read(&file).unwrap(), original);
        fs::copy(location(&c).join(ENGINE_JSON), &file).unwrap();
        let wrong = fs::read(&file).unwrap();
        assert!(installed_from(&location(a)).is_none());
        assert!(register_in(s, a, CUDA, m).is_err());
        assert!(reopen_in(s, a, CUDA, m).is_err());
        assert_eq!(fs::read(file).unwrap(), wrong);
    });
}

#[test]
fn old_rows_are_readable_and_never_promoted_or_replaced() {
    setup(|s, a, m, root| {
        let legacy = root.join("engines/strata/0.1.83-cuda13");
        let legacy_row = br#"{"engine":"strata","version":"0.1.83","backend":"cuda13","mode":"referenced","server_exe":"strata.exe","bin_dir":"","components":{},"created_at":"old"}"#;
        for dir in [legacy.clone(), location(a)] {
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("strata.exe"), b"old").unwrap();
            fs::write(dir.join(ENGINE_JSON), legacy_row).unwrap();
        }
        let rows = installed_builds(&Library::new(root), EngineId::Strata);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].root, legacy);
        assert!(register_in(s, a, CUDA, m).is_err());
        assert!(reopen_in(s, a, CUDA, m).is_err());
        for dir in [legacy, location(a)] {
            assert_eq!(fs::read(dir.join(ENGINE_JSON)).unwrap().as_slice(), legacy_row);
        }
    });
}

#[test]
fn mismatch_or_replaced_component_cannot_reuse_a_row() {
    setup(|s, a, m, root| {
        register_in(s, a, CUDA, m).unwrap();
        assert!(reopen_in(s, a, Backend::Cuda12, m).is_err());
        let mut wrong = a.clone();
        wrong.package.root = root.join("first/engine");
        assert!(reopen_in(s, &wrong, CUDA, m).is_err());
        let mut changed = a.clone();
        changed.control.as_mut().unwrap().entry = "other.py".into();
        assert!(reopen_in(s, &changed, CUDA, m).is_err());
        let guard = reopen_in(s, a, CUDA, m).unwrap();
        let py = guard.build().components["python"].clone();
        let bytes = fs::read(&py).unwrap();
        fs::rename(&py, root.join("previous-python")).unwrap();
        fs::write(&py, bytes).unwrap();
        s.assess(a).unwrap(); // Same bytes pass the inventory check.
        assert!(guard.recheck_in(s).is_err());
        drop(guard);
        assert!(reopen_in(s, a, CUDA, m).is_err());
        assert!(register_in(s, a, CUDA, m).is_err());
    });
}

#[test]
fn changed_registration_or_watermark_breaks_handoff() {
    setup(|s, a, m, root| {
        register_in(s, a, CUDA, m).unwrap();
        let guard = reopen_in(s, a, CUDA, m).unwrap();
        let file = location(a).join(ENGINE_JSON);
        let old = root.join("old-record");
        fs::rename(&file, &old).unwrap();
        fs::copy(&old, &file).unwrap();
        assert!(guard.recheck_in(s).is_err());
        fs::remove_file(&file).unwrap();
        fs::rename(old, file).unwrap();
        guard.recheck_in(s).unwrap();
        let cache = root.join("cache/engines");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("manifest-trust.json"), br#"{"sequence":8}"#).unwrap();
        assert!(guard.recheck_in(s).is_err());
    });
}

#[test]
fn concurrent_publication_is_idempotent_and_guard_holds_all_five_locks() {
    setup(|_, a, m, root| {
        let barrier = Barrier::new(2);
        std::thread::scope(|scope| {
            let run = || {
                let host = FakeHost::default();
                let s = Store::new(root, &host).unwrap();
                barrier.wait();
                register_in(&s, a, CUDA, m).unwrap();
                identity(&location(a).join(ENGINE_JSON)).unwrap()
            };
            let first = scope.spawn(run);
            let second = scope.spawn(run);
            assert_eq!(first.join().unwrap(), second.join().unwrap());
        });
        let host = FakeHost::default();
        let store = Store::new(root, &host).unwrap();
        let guard = reopen_in(&store, a, CUDA, m).unwrap();
        let mut handles = vec![];
        for dir in ["package-host", "imports"] {
            for entry in fs::read_dir(root.join(".locks").join(dir)).unwrap() {
                let file = File::options().read(true).write(true).open(entry.unwrap().path()).unwrap();
                if file.try_lock().is_err() {
                    handles.push(file);
                }
            }
        }
        assert_eq!(handles.len(), 5);
        drop(guard);
        for f in handles {
            f.try_lock().unwrap();
        }
    });
}

#[test]
fn publication_failure_rolls_back_only_the_new_slot() {
    setup(|s, a, m, root| {
        register_in(s, a, CUDA, m).unwrap();
        let original = fs::read(location(a).join(ENGINE_JSON)).unwrap();
        let b = installed_pair(s, &root.join("second"), "two", "0.1.85");
        let (_locks, dir) = acquire(s, &b, CUDA).unwrap();
        let stage = tempfile::tempdir_in(root).unwrap();
        let missing = stage.path().join("missing");
        assert!(commit(&missing, &dir).is_err());
        assert!(!dir.exists());
        assert_eq!(fs::read(location(a).join(ENGINE_JSON)).unwrap(), original);
        assert!(s.state(&a.package.key.track).unwrap().active.is_none());
    });
}

#[test]
fn public_api_refuses_override_and_unlisted_archive_even_with_a_valid_row() {
    setup(|s, a, m, root| {
        register_in(s, a, CUDA, m).unwrap();
        let updater = Updater::new(Library::new(root), &[], None).unwrap();
        let _ = updater.manifest.get(|| Ok(m.clone()));
        let err = register(&updater, a, CUDA).unwrap_err();
        assert!(err.to_string().contains("current verified manifest"), "{err}");
        assert!(reopen(&updater, a, CUDA).is_err());
        let updater = updater.with_signed_manifest(m.doc().clone());
        let err = register(&updater, a, CUDA).unwrap_err();
        assert!(err.to_string().contains("override"), "{err}");
        assert!(reopen(&updater, a, CUDA).is_err());
    });
}

#[test]
fn dual_hip_alias_pair_registers_and_reopens_in_both_orders_preserving_record() {
    for (first, second) in [(HIP_RDNA2, HIP_RDNA3), (HIP_RDNA3, HIP_RDNA2)] {
        setup_hip(|s, a, m, root| {
            assert!(reopen_in(s, a, first, m).is_err());
            assert!(register_in(s, a, first, m).unwrap().is_some());
            let dir = location(a);
            let file = dir.join(ENGINE_JSON);
            let original = fs::read(&file).unwrap();
            let original_id = identity(&file).unwrap();
            assert!(register_in(s, a, second, m).unwrap().is_some());
            assert_eq!(fs::read(&file).unwrap(), original);
            assert_eq!(identity(&file).unwrap(), original_id);
            for backend in [first, second] {
                let guard = reopen_in(s, a, backend, m).unwrap();
                assert_eq!(guard.build().build.backend, backend);
                assert_eq!(guard.build().root, dir);
                assert_eq!(guard.build().server_exe, a.package.root.join(&a.package.entry));
                guard.recheck_in(s).unwrap();
                assert_eq!(fs::read(&file).unwrap(), original);
            }
            for bad in [Backend::HipRdna4, Backend::Cuda13] {
                assert!(register_in(s, a, bad, m).is_err());
                assert!(reopen_in(s, a, bad, m).is_err());
                assert_eq!(fs::read(&file).unwrap(), original);
            }
            assert!(s.state(&a.package.key.track).unwrap().active.is_none());
            let listed = installed_builds(&Library::new(root), EngineId::Strata);
            assert_eq!(listed.len(), 1);
            assert_eq!(listed[0].root, dir);
        });
    }
}

#[test]
fn dual_hip_alias_reopen_holds_five_locks_and_other_pair_row_lock_is_free() {
    setup_hip(|s, a, m, root| {
        register_in(s, a, HIP_RDNA2, m).unwrap();
        let guard = reopen_in(s, a, HIP_RDNA2, m).unwrap();
        let mut handles = vec![];
        for dir in ["package-host", "imports"] {
            for entry in fs::read_dir(root.join(".locks").join(dir)).unwrap() {
                let file = File::options()
                    .read(true)
                    .write(true)
                    .open(entry.unwrap().path())
                    .unwrap();
                if file.try_lock().is_err() {
                    handles.push(file);
                }
            }
        }
        assert_eq!(handles.len(), 5);
        let other = installed_pair(s, &root.join("other"), "two", "0.1.86");
        let other_dir = location(&other);
        assert_ne!(other_dir, location(a));
        let (other_locks, acquired_other_dir) = acquire(s, &other, CUDA).unwrap();
        assert_eq!(acquired_other_dir, other_dir);
        let row_path = |selection: &Activation| {
            let name = directory(&selection.package.key, &control(selection).unwrap().key);
            let hash = plinth_core::hash::sha256_bytes(format!("strata\0{name}").as_bytes());
            root.join(".locks/imports").join(format!("strata-{hash}.lock"))
        };
        let other_path = row_path(&other);
        let other_file = File::options().read(true).write(true).open(&other_path).unwrap();
        assert!(other_file.try_lock().is_err());
        drop(other_file);
        let first_path = row_path(a);
        let first_file = File::options().read(true).write(true).open(&first_path).unwrap();
        assert!(first_file.try_lock().is_err());
        drop(first_file);
        drop(other_locks);
        let other_file = File::options().read(true).write(true).open(&other_path).unwrap();
        other_file.try_lock().unwrap();
        drop(other_file);
        drop(guard);
        for f in handles {
            f.try_lock().unwrap();
        }
    });
}

#[test]
fn empty_slot_is_preserved_and_leftover_staging_does_not_block_retry() {
    setup(|s, a, m, root| {
        let dir = location(a);
        fs::create_dir_all(&dir).unwrap();
        assert!(register_in(s, a, CUDA, m).is_err());
        assert!(reopen_in(s, a, CUDA, m).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        fs::remove_dir(&dir).unwrap();
        let locks = root.join(".locks");
        fs::create_dir_all(&locks).unwrap();
        let stale = tempfile::Builder::new()
            .prefix(".strata-pair-stage-")
            .tempdir_in(&locks)
            .unwrap();
        let row = record(a, CUDA, crate::library::utc_iso(std::time::SystemTime::now())).unwrap();
        fs::write(
            stale.path().join(ENGINE_JSON),
            serde_json::to_vec_pretty(&row).unwrap(),
        )
        .unwrap();
        let stale_path = stale.keep();
        assert!(register_in(s, a, CUDA, m).unwrap().is_some());
        let guard = reopen_in(s, a, CUDA, m).unwrap();
        guard.recheck_in(s).unwrap();
        assert!(stale_path.is_dir());
        fs::remove_dir_all(&stale_path).unwrap();
    });
}

#[test]
fn interruption_after_staging_leaves_no_final_slot_and_retry_succeeds() {
    setup(|s, a, m, _root| {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            set_after_pair_stage_hook(|| panic!("simulated interruption before publication"));
            register_in(s, a, CUDA, m)
        }));
        clear_after_pair_stage_hook();
        assert!(result.is_err());
        assert!(!location(a).exists(), "interrupted staging must not create a final slot");
        assert!(reopen_in(s, a, CUDA, m).is_err());
        assert!(register_in(s, a, CUDA, m).unwrap().is_some());
        let guard = reopen_in(s, a, CUDA, m).unwrap();
        guard.recheck_in(s).unwrap();
        assert_eq!(s.state(&a.package.key.track).unwrap().active, None);
    });
}

#[test]
fn ordinary_discovery_rejects_changed_pair_record_or_package_file() {
    setup(|_, a, m, root| {
        let host = FakeHost::default();
        let s = Store::new(root, &host).unwrap();
        register_in(&s, a, CUDA, m).unwrap();
        let dir = location(a);
        assert_eq!(installed_builds(&Library::new(root), EngineId::Strata).len(), 1);
        let entry = a.package.root.join("strata.exe");
        let saved = root.join("saved-strata.exe");
        fs::rename(&entry, &saved).unwrap();
        fs::write(&entry, b"replaced").unwrap();
        assert!(installed_builds(&Library::new(root), EngineId::Strata).is_empty());
        fs::remove_file(&entry).unwrap();
        fs::rename(&saved, &entry).unwrap();
        assert_eq!(installed_builds(&Library::new(root), EngineId::Strata).len(), 1);
        let record = dir.join(ENGINE_JSON);
        let bytes = fs::read(&record).unwrap();
        let mut value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        value["version"] = serde_json::json!("0.1.84");
        fs::write(&record, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
        assert!(installed_builds(&Library::new(root), EngineId::Strata).is_empty());
        fs::write(&record, bytes).unwrap();
        assert_eq!(installed_builds(&Library::new(root), EngineId::Strata).len(), 1);
    });
}

mod process;
