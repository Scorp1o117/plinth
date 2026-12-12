use super::*;
use plinth_core::cas::ImportOptions;
use tempfile::tempdir;

const RESERVE: u64 = DEFAULT_SPACE_RESERVE_BYTES;
fn file(path: &str, n: u64) -> FileSpec {
    (path.into(), n, Some("a".repeat(64)))
}
fn fixture(hits: Vec<bool>, free: Option<u64>) -> Space {
    Space {
        volumes: (0..3)
            .map(|i| Volume {
                label: format!("V{i}"),
                free,
                ..Volume::default()
            })
            .collect(),
        hits,
        ..Space::default()
    }
}
fn fresh(_: &FileSpec) -> Part {
    Part {
        fresh: true,
        allocated: Some(0),
        resumed: 0,
    }
}

#[test]
fn one_allocation_per_shard_and_one_reserve_on_the_boundary() {
    let files = [file("a", 60), file("a", 60), ("b".into(), 40, None)];
    let mut s = fixture(vec![false; 3], Some(100 + RESERVE));
    account(&mut s, &files, 0, 0, &[0; 3], true, false, fresh);
    assert_eq!(s.fetch, 100);
    assert_eq!(s.volumes[0].peak, 100 + RESERVE);
    assert!(s.problem().is_none());
    s.volumes[0].free = Some(99 + RESERVE);
    assert_eq!(s.problem().unwrap().params["needed"], 100 + RESERVE);
    s.volumes[0].free = None;
    assert!(s.problem().is_none());
}

#[test]
fn simultaneous_aliases_have_a_temporary_peak_but_one_required_blob() {
    let mut s = fixture(vec![false; 2], Some(100 + RESERVE));
    account(&mut s, &[file("a", 100), file("b", 100)], 0, 0, &[0; 2], true, false, fresh);
    assert_eq!(s.volumes[0].peak, 200 + RESERVE);
    assert_eq!(s.volumes[0].minimum, 100 + RESERVE);
    assert!(s.volumes[0].estimated && s.problem().is_none());
    // A matching already allocated alias can finish first, regardless of input order.
    let mut s = fixture(vec![false; 2], Some(0));
    account(&mut s, &[file("a", 100), file("b", 100)], 0, 0, &[0; 2], true, false, |f| {
        if f.0 == "a" {
            fresh(f)
        } else {
            Part {
                allocated: Some(100),
                resumed: 40,
                fresh: false,
            }
        }
    });
    assert!(s.problem().is_none());
    assert_eq!((s.resumed, s.remaining), (40, 160));
}

#[test]
fn three_volumes_charge_temp_once_cache_once_and_each_output_copy() {
    let mut s = fixture(vec![false; 2], Some(0));
    account(&mut s, &[file("a", 80), file("b", 80)], 1, 2, &[0; 2], true, false, fresh);
    assert_eq!(s.volumes[0].model_copy, 160);
    assert_eq!(s.volumes[1].peak, 160 + RESERVE);
    assert_eq!(s.volumes[2].cache_copy, 80);
    assert!(s.cross_volume && s.problem().is_none());
    let mut s = fixture(vec![true; 2], Some(0));
    account(
        &mut s,
        &[file("a", 80), file("b", 80)],
        1,
        2,
        &[0, 2],
        true,
        false,
        |_| panic!(),
    );
    assert_eq!(s.reuse, 80);
    assert_eq!(s.volumes[0].peak, 80);
    assert_eq!(s.volumes[1].peak, 0);
    assert_eq!(s.volumes[2].peak, 0);
}

#[test]
fn unknowns_and_estimates_are_advisory() {
    let mut s = fixture(vec![false; 2], Some(1));
    account(&mut s, &[file("a", 0), file("b", 100)], 0, 0, &[0; 2], true, false, |_| {
        Part::default()
    });
    assert!(s.unknown_size && s.volumes[0].estimated && s.problem().is_none());
    let mut s = fixture(vec![false], Some(0));
    account(&mut s, &[file("a", 100)], 0, 0, &[0], false, false, fresh);
    assert!(s.problem().is_none());
    let t = tempdir().unwrap();
    let s = plan(t.path(), "o/r", "main", &[], None, u64::MAX);
    assert!(s.volumes[0].estimated && s.problem().is_none());
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0);
}

#[test]
fn probe_failure_is_unknown_and_does_not_invent_three_drives() {
    let t = tempdir().unwrap();
    let root = t.path().join("not-a-directory");
    fs::write(&root, []).unwrap();
    let s = plan(&root, "o/r", "main", &[file("x", 64)], None, 0);
    assert_eq!(s.volumes.len(), 1);
    assert_eq!(s.volumes[0].free, None);
    assert!(!s.cross_volume && s.problem().is_none());
}

#[test]
fn totals_saturate_instead_of_wrapping() {
    let mut s = fixture(vec![false; 2], Some(u64::MAX - 1));
    account(
        &mut s,
        &[file("a", u64::MAX), file("b", 1)],
        0,
        0,
        &[0; 2],
        true,
        false,
        fresh,
    );
    assert_eq!(s.volumes[0].peak, u64::MAX);
    assert_eq!((s.fetch, s.remaining), (u64::MAX, u64::MAX));
    assert!(s.problem().is_some());
}

#[test]
fn resume_requires_matching_pinned_state_and_uses_physical_allocation() {
    let t = tempdir().unwrap();
    let dir = t.path().join("downloads");
    fs::create_dir(&dir).unwrap();
    let f = file("x", 8192);
    let (path, state) = part_paths(&dir, "o/r", "main", "x");
    fs::write(&path, vec![1; 8192]).unwrap();
    let mut saved = PartState::new("o/r", "main", "x", 8192, 4096, f.2.clone());
    saved.chunks = vec![4096, 512];
    saved.save(&state).unwrap();
    let s = plan(t.path(), "o/r", "main", std::slice::from_ref(&f), None, 0);
    assert_eq!((s.resumed, s.remaining), (4608, 3584));
    assert_eq!(
        s.volumes[0].temp,
        8192u64.saturating_sub(fs::File::open(&path).unwrap().allocated_size().unwrap())
    );
    assert_eq!(s.volumes[0].reserve, 0);
    let mut changed = f.clone();
    changed.2 = Some("b".repeat(64));
    assert_eq!(partial(&dir, "o/r", "main", &changed).resumed, 0);
    changed.2 = None;
    assert_eq!(partial(&dir, "o/r", "main", &changed).resumed, 0);
    fs::write(&path, [1; 10]).unwrap();
    assert_eq!(partial(&dir, "o/r", "main", &f).resumed, 0);
    assert!(state.exists());
}

#[test]
fn existing_cas_is_shared_by_read_only_snapshots_and_same_size_alone_is_not_a_hit() {
    let t = tempdir().unwrap();
    let root = t.path();
    let src = root.join("seed");
    fs::write(&src, [1; 64]).unwrap();
    let mut cas = Cas::open(root.join("store")).unwrap();
    let hit = cas.import(&src, &ImportOptions::default()).unwrap();
    let files = [("x".into(), 64, Some(hit.hash.clone())), ("y".into(), 64, Some(hit.hash))];
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let s = plan(root, "o/r", "main", &files, None, 0);
                assert_eq!(s.volumes.len(), 1);
                assert!(s.volumes[0].free.is_some());
                assert_eq!((s.reuse, s.fetch, s.volumes[0].peak), (64, 0, 0));
            });
        }
    });
    assert!(!root.join("downloads").exists());
    let dir = root.join("models/o/r/main");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("x"), [2; 64]).unwrap();
    assert_eq!(plan(root, "o/r", "main", &[file("x", 64)], None, 0).fetch, 64);
}

#[test]
fn split_cas_staging_and_cached_pack_download_stage_are_visible() {
    let files = [file("x", 80)];
    let mut s = fixture(vec![false], Some(1));
    stage_costs(&mut s, &files, 0, 1, 0, false);
    assert!(s.cross_volume && s.problem().is_none());
    assert_eq!(s.volumes[1].peak, 80);
    let mut s = fixture(vec![true], Some(1));
    stage_costs(&mut s, &files, 1, 0, 0, true);
    account(&mut s, &files, 1, 0, &[0], true, false, |_| panic!());
    assert!(s.cross_volume && s.problem().is_none());
    assert_eq!((s.reuse, s.fetch, s.volumes[1].peak), (80, 0, 80));
}

#[test]
fn missing_indexed_blob_is_a_warned_miss() {
    let t = tempdir().unwrap();
    let src = t.path().join("seed");
    fs::write(&src, [1; 64]).unwrap();
    let mut cas = Cas::open(t.path().join("store")).unwrap();
    let hit = cas.import(&src, &ImportOptions::default()).unwrap();
    fs::remove_file(cas.blob_path(&hit.hash).unwrap()).unwrap();
    let s = plan(t.path(), "o/r", "main", &[("x".into(), 64, Some(hit.hash))], None, 0);
    assert!(s.cache_uncertain);
    assert_eq!((s.fetch, s.reuse), (64, 0));
}
