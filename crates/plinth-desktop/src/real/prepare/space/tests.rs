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
    account(&mut s, &files, 0, 0, &[0; 3], true, |_| false, fresh);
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
    account(&mut s, &[file("a", 100), file("b", 100)], 0, 0, &[0; 2], true, |_| false, fresh);
    assert_eq!(s.volumes[0].peak, 200 + RESERVE);
    assert_eq!(s.volumes[0].minimum, 100 + RESERVE);
    assert!(s.volumes[0].estimated && s.problem().is_none());
    // A matching already allocated alias can finish first, regardless of input order.
    let mut s = fixture(vec![false; 2], Some(0));
    account(&mut s, &[file("a", 100), file("b", 100)], 0, 0, &[0; 2], true, |_| false, |f| {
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
    account(&mut s, &[file("a", 80), file("b", 80)], 1, 2, &[0; 2], true, |_| false, fresh);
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
        |_| false,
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
    account(&mut s, &[file("a", 0), file("b", 100)], 0, 0, &[0; 2], true, |_| false, |_| {
        Part::default()
    });
    assert!(s.unknown_size && s.volumes[0].estimated && s.problem().is_none());
    let mut s = fixture(vec![false], Some(0));
    account(&mut s, &[file("a", 100)], 0, 0, &[0], false, |_| false, fresh);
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

#[cfg(windows)]
#[test]
fn an_explicit_mapped_library_gets_a_fresh_space_check_without_a_volume_guid() {
    let t = tempdir().unwrap();
    let root = t.path();
    // Synthetic mapping only. No real share or drive letter is opened.
    for native in [None, Some("x.strata")] {
        let check = |free| {
            plan_with(root, "o/r", "main", &[file("x", 100)], native, 0, |path| {
                assert!(path.starts_with(root));
                remote_disk_with(Path::new(r"\\?\X:\Plinth"), |drive| {
                    assert_eq!(String::from_utf16(drive).unwrap(), "X:\\\0");
                    true
                }, |dir| {
                    assert_eq!(String::from_utf16(dir).unwrap(), "\\\\?\\X:\\Plinth\\\0");
                    free
                })
            })
        };
        let initial = check(Some(RESERVE + 100));
        assert_eq!(initial.volumes.len(), 1);
        assert_eq!(initial.volumes[0].free, Some(RESERVE + 100));
        assert!(initial.problem().is_none());
        // The same planner runs again after confirmation. Losing one byte must stop the download.
        let low = check(Some(RESERVE + 99)).problem().expect("a measured shortage");
        assert_eq!(low.code, Code::PlanDiskLow);
        assert_eq!(low.params["drive"], "X:");
        assert_eq!(low.params["free"], RESERVE + 99);
        assert_eq!(low.params["needed"], RESERVE + 100);
        let unknown = check(None);
        assert_eq!(unknown.volumes[0].free, None);
        assert!(unknown.problem().is_none());
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn a_missing_volume_path_can_use_a_canonical_share_but_never_a_guessed_drive() {
    let share = |path: &str| {
        remote_disk_with(Path::new(path), |_| panic!("UNC names need no drive scan"), |dir| {
            assert_eq!(dir.last(), Some(&0));
            assert_eq!(String::from_utf16(&dir[..dir.len() - 1]).unwrap(), format!("{}\\", path.trim_end_matches('\\')));
            Some(13)
        }).unwrap()
    };
    let a = share(r"\\?\UNC\server\one\Plinth");
    assert_eq!(a.label, r"\\server\one");
    assert_eq!(a.free, Some(13));
    assert_eq!(a.id, share(r"\\SERVER\one\").id);
    assert_ne!(a.id, share(r"\\?\UNC\server\two\").id);
    for path in [r"C:\Plinth", r"\\?\C:\Plinth", r"X:relative", r"\\server"] {
        assert!(remote_disk_with(Path::new(path), |_| false, |_| panic!("no verified share")).is_none());
    }
}

#[test]
fn an_unreachable_library_is_a_missing_root_not_a_space_shortage() {
    let t = tempdir().unwrap();
    let gone = t.path().join("gone");
    let unavailable = plan_with(&gone, "o/r", "main", &[file("x", 100)], None, 0, |_| None);
    assert!(unavailable.problem().is_none(), "unreachable is not a low-space measurement");
    let err = super::super::check_plan_root(&gone).unwrap_err();
    assert_eq!(serde_json::from_str::<serde_json::Value>(&err).unwrap()["code"], "plan_root_gone");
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
        |_| false,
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
    account(&mut s, &files, 1, 0, &[0], true, |_| false, |_| panic!());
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

/// The merged rules must read one folder the same way: #268's per-volume `disk()` gives the download
/// plan's figure, #289's `free_bytes_at` gives the prepare page's location-list figure. For a library
/// folder that is not made yet (nearest existing parent), and for a path that cannot hold a folder,
/// the two agree - the list and the plan never show two different answers for one folder.
#[test]
fn the_plans_volume_figure_and_the_location_lists_folder_figure_agree() {
    let t = tempdir().unwrap();
    let shelf = t.path().join("a folder with spaces");
    fs::create_dir_all(&shelf).unwrap();
    let planned = shelf.join("Plinth").join("store"); // not made yet: the nearest existing parent answers
    let plan_free = disk(&planned).and_then(|d| d.free).expect("the folder's volume is readable");
    let list_free = plinth_runtime::library::free_bytes_at(&planned).expect("the folder's volume is readable");
    let (lo, hi) = (plan_free.min(list_free), plan_free.max(list_free));
    assert!(hi - lo <= (hi / 100).max(64 << 20), "one folder, one answer: plan {plan_free} vs list {list_free}");
    // A file where the library would go: unknown to both, never another volume's number.
    fs::write(shelf.join("Plinth"), b"a file, not a library").unwrap();
    let blocked = shelf.join("Plinth").join("store");
    assert!(disk(&blocked).and_then(|d| d.free).is_none(), "the plan says unknown");
    assert_eq!(plinth_runtime::library::free_bytes_at(&blocked), None, "the list says unknown");
}

/// #289 beside #268 on the two real paths: the location list's figure is `profile_json`'s `library_free_gb` for
/// the folder a volume proposes, the plan's is `space::plan` at that same folder. Both are made for one folder
/// that is not made yet, they are one answer, and nothing is created to measure it.
#[test]
fn the_location_list_and_the_plan_are_one_reading_of_the_proposed_folder() {
    use plinth_runtime::hardware::{HardwareSummary, HardwareProfile, MediaType, VolumeInfo};
    let t = tempdir().unwrap();
    // The "volume" is the test folder: a mount point is a folder that exists.
    let profile = HardwareProfile {
        cpu: None,
        memory: None,
        gpus: vec![],
        cuda_driver_version: None,
        volumes: vec![VolumeInfo {
            mount: t.path().to_string_lossy().into_owned(),
            label: None,
            filesystem: None,
            total_bytes: 0,
            free_bytes: 0,
            media_type: MediaType::Unknown,
            disk_model: None,
            fixed: true,
        }],
        os: None,
        summary: HardwareSummary::default(),
        notes: vec![],
        probe_ms: 0,
    };
    let listed = crate::real::hw::profile_json(&profile);
    let proposal = listed["volumes"][0]["library"].as_str().expect("the volume proposes a folder");
    let list_free = (listed["volumes"][0]["library_free_gb"].as_f64().expect("a readable folder has a figure") * 1e9) as u64;
    let planned = plan(Path::new(proposal), "o/r", "main", &[file("x", 64)], None, 0);
    assert_eq!(planned.volumes.len(), 1, "the whole plan sits on the proposal's volume");
    let plan_free = planned.volumes[0].free.expect("the plan reads the same folder");
    let (lo, hi) = (list_free.min(plan_free), list_free.max(plan_free));
    assert!(hi - lo <= (hi / 100).max(64 << 20), "one folder, one answer: list {list_free} vs plan {plan_free}");
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0, "nothing is made to measure it");
}
