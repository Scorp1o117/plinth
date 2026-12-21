use super::*;
use serde_json::{json, Value};
use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::tempdir;

const WIN: &str = "windows-x86_64";
#[derive(Default)]
struct FakeHost {
    deny: AtomicBool,
    fail: AtomicBool,
}
impl Policy for FakeHost {
    fn authorize_import(&self, _: &Candidate) -> Result<()> {
        require(!self.deny.load(Ordering::Relaxed), "local import refused")
    }
    fn authorize(&self, _: &Asset, _: &Candidate) -> Result<()> {
        require(!self.deny.load(Ordering::Relaxed), "signature refused")
    }
    fn recheck(&self, _: &Installed) -> Result<()> {
        require(
            !self.deny.load(Ordering::Relaxed),
            "installed manifest refused",
        )
    }
    fn control_support(&self, pkg: &Installed, ctl: &Installed) -> Result<Option<String>> {
        require(
            pkg.key.track.kind != Kind::Dsv41 || ctl.key.version != "0.1.85",
            "Control dropped dsv41",
        )?;
        Ok(Some("unverified combination".into()))
    }
    fn smoke(&self, _: &Activation) -> Result<()> {
        require(!self.fail.load(Ordering::Relaxed), "smoke failed")
    }
}
fn file(root: &Path, name: &str, bytes: &[u8]) -> FileEntry {
    let p = root.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(&p, bytes).unwrap();
    FileEntry {
        path: name.into(),
        bytes: bytes.len() as u64,
        sha256: hash(bytes),
    }
}
fn manifest(root: &Path, shape: &str, build: &str) -> Value {
    let (id, exe) = match shape {
        "" => ("strata-engine", "strata"),
        "dsv41" => ("strata-engine", "strata-dsv41"),
        "q4_lite" => ("strata-q4-lite", "strata"),
        "inkling2" => ("strata-inkling", "strata-inkling"),
        "hy4" => ("strata-hy4", "strata-hy4"),
        "nemochonk" => ("strata-nemochonk", "strata-nemochonk"),
        "ling32" => ("strata-ling32", "strata-ling32"),
        _ => panic!(),
    };
    let name = format!("{exe}.exe");
    let f = file(root, &name, b"synthetic");
    json!({"schema_version":2,"id":id,"name":id,"shape":if shape=="dsv41"{""}else{shape},
        "build_id":build,"backend":"cuda","variant":"cuda13","archs":["sm_89"],"platform":WIN,
        "version":"0.1.83","entrypoint":name,"features":["strata_on_main"],"files":[f]})
}
fn write(root: &Path, m: &Value) {
    file(
        root,
        "engine-component.json",
        &serde_json::to_vec(m).unwrap(),
    );
}
fn candidate(root: &Path, shape: &str, build: &str) -> Candidate {
    write(root, &manifest(root, shape, build));
    inspect(root, WIN).unwrap()
}
fn asset(key: &Key) -> Asset {
    let name = match &key.track.kind {
        Kind::Drafter { name, .. } => name.clone(),
        _ => "fixture.tar.gz".to_string(),
    };
    Asset {
        key: key.clone(),
        source: Producer {
            tag: "v1.0.0".into(),
            name,
            url: "synthetic".into(),
            size: 4,
            sha256: key.fingerprint.clone(),
        },
        min_runtime: None,
        archs: if key.track.kind.executable() {
            vec!["sm_89".into()]
        } else {
            vec![]
        },
        sequence: 1,
        feed: Feed::Main,
        release: "v1.0.0".into(),
        feed_sha256: hash(b"feed"),
    }
}
fn control(s: &Store, root: &Path, version: &str) -> Installed {
    let f = [
        "BUNDLE.json",
        "strata.py",
        "serve/server.py",
        "python/python.exe",
    ]
    .map(|path| {
        let bytes =
            serde_json::to_vec(&json!({"component":"strata-control","version":version})).unwrap();
        file(root, path, &bytes)
    });
    let sha = hash(&serde_json::to_vec(&f).unwrap());
    let k = Key {
        track: Track {
            kind: Kind::Control,
            platform: Some(WIN.into()),
            backends: vec![],
            variant: String::new(),
        },
        version: version.into(),
        build_id: sha.clone(),
        fingerprint: sha,
    };
    s.install_control(&asset(&k), root, &f).unwrap()
}

#[test]
fn same_slot_all_shapes_and_distinct_builds() {
    let t = tempdir().unwrap();
    let root = t.path();
    let host = FakeHost::default();
    let s = Store::new(root, &host).unwrap();
    let mut rows = vec![];
    for (i, shape) in [
        "",
        "hy4",
        "inkling2",
        "ling32",
        "nemochonk",
        "q4_lite",
        "dsv41",
        "inkling2",
    ]
    .into_iter()
    .enumerate()
    {
        let c = candidate(&root.join(i.to_string()), shape, &i.to_string());
        let pkg = s.import(&c).unwrap();
        assert_eq!(pkg, s.import(&c).unwrap());
        assert!(rows.iter().all(|r: &Installed| r.root != pkg.root));
        rows.push(pkg);
    }
    let inventory = s.inventory().unwrap();
    assert_eq!(inventory.rows.len(), 8);
    assert!(inventory.rejected.is_empty());
    let old = Some(("0.1.83", "cuda13"));
    assert!(matches!(choose(&rows,None,None,old),Choice::Ambiguous(v) if v.len()==8));
    assert_eq!(
        choose(&rows, None, Some(&rows[1].root), old),
        Choice::Selected(&rows[1])
    );
    assert_eq!(
        choose(&rows, Some(&rows[2].key), None, Some(("other", "sycl"))),
        Choice::Selected(&rows[2])
    );
    assert_eq!(
        choose(&rows, Some(&rows[2].key), Some(&rows[3].root), old),
        Choice::Missing
    );
}

#[test]
fn legacy_unique_reuses_unmodified_folder_and_preserves_other_shapes() {
    let t = tempdir().unwrap();
    let root = t.path();
    let host = FakeHost::default();
    let s = Store::new(root, &host).unwrap();
    let old = root.join("engines/strata/0.1.83-cuda13");
    let c = candidate(&old, "q4_lite", "x");
    let record =
        br#"{"engine":"strata","version":"0.1.83","backend":"cuda13","server_exe":"strata.exe"}"#;
    file(&old, "engine.json", record);
    let row = s.import(&c).unwrap();
    assert!(row.legacy && row.root == old && !s.destination(c.key()).exists());
    let b = s.import(&candidate(&root.join("source"), "", "y")).unwrap();
    assert_ne!(row.root, b.root);
    assert_eq!(fs::read(old.join("engine.json")).unwrap(), record);
    assert_eq!(s.open(&old).unwrap(), row);
    assert!(s.install(&asset(c.key()), &c).is_err());
}

#[test]
fn malformed_manifest_is_not_a_generic_fallback_or_a_batch_abort() {
    let t = tempdir().unwrap();
    let bad = t.path().join("bad");
    let good = t.path().join("good");
    candidate(&good, "hy4", "a");
    for (key, v) in [
        ("shape", json!("unknown")),
        ("name", json!("strata-engine")),
        ("schema_version", json!(3)),
        ("entrypoint", json!("../strata.exe")),
        ("platform", json!("linux-x86_64")),
        ("archs", json!([])),
        ("min_runtime", json!("invalid")),
    ] {
        let mut m = manifest(&bad, "inkling2", "b");
        m[key] = v;
        write(&bad, &m);
        let out = scan([bad.clone(), good.clone()], WIN);
        assert_eq!((out.rejected.len(), out.found.len()), (1, 1), "{key}");
    }
    let mut m = manifest(&bad, "q4_lite", "c");
    m["features"] = json!([]);
    write(&bad, &m);
    assert!(inspect(&bad, WIN).is_err());
    let dual = file(&bad, "strata-q4-lite.exe", b"dual");
    m["files"].as_array_mut().unwrap().push(json!(dual));
    write(&bad, &m);
    assert_eq!(inspect(&bad, WIN).unwrap().entry(), "strata-q4-lite.exe");
    for path in [
        "../evil",
        "file:stream",
        "NUL",
        "a\\b",
        "strata.EXE",
        "engine.json",
        "/outside",
        "x.",
    ] {
        m["files"][1]["path"] = json!(path);
        write(&bad, &m);
        assert!(inspect(&bad, WIN).is_err());
    }
}

#[test]
fn hip_variants_are_distinct_even_with_one_backend_alias() {
    let t = tempdir().unwrap();
    let mut keys = vec![];
    for v in ["rdna3", "strix"] {
        let dir = t.path().join(v);
        let mut m = manifest(&dir, "inkling2", "same");
        m["backend"] = json!("hip");
        m["archs"] = json!(["gfx1151"]);
        m["variant"] = json!(v);
        write(&dir, &m);
        let c = inspect(&dir, WIN).unwrap();
        assert_eq!(c.aliases, ["hip_rdna3"]);
        keys.push(c.key);
    }
    assert_ne!(keys[0].directory(), keys[1].directory());
    assert!(!asset(&keys[0]).updates(&keys[1]));
}

#[test]
fn trust_failure_collision_and_post_scan_change_do_not_publish() {
    let t = tempdir().unwrap();
    let root = t.path();
    let host = FakeHost::default();
    let s = Store::new(root, &host).unwrap();
    let c = candidate(&root.join("source"), "ling32", "a");
    let p = s.destination(c.key());
    host.deny.store(true, Ordering::Relaxed);
    assert!(s.install(&asset(c.key()), &c).is_err());
    assert!(s.import(&c).is_err());
    assert!(!p.exists());
    host.deny.store(false, Ordering::Relaxed);
    fs::write(c.root().join(c.entry()), b"tampering").unwrap();
    assert!(s.import(&c).is_err());
    assert!(!p.exists());
    fs::write(c.root().join(c.entry()), b"synthetic").unwrap();
    file(&p, "sentinel", b"keep");
    assert!(s.import(&c).is_err());
    assert_eq!(fs::read(p.join("sentinel")).unwrap(), b"keep");
}

#[test]
fn paired_control_switch_is_atomic_scoped_and_revalidated() {
    let t = tempdir().unwrap();
    let root = t.path();
    let host = FakeHost::default();
    let s = Store::new(root, &host).unwrap();
    let ctl = control(&s, &root.join("ctl"), "0.1.85");
    let ctl2 = control(&s, &root.join("ctl2"), "0.1.86");
    let act = |id: &str, shape: &str, control: &Installed| {
        let c = candidate(&root.join(id), shape, id);
        Activation {
            package: s.install(&asset(&c.key), &c).unwrap(),
            control: Some(control.clone()),
        }
    };
    let a = act("a", "hy4", &ctl);
    let b = act("b", "hy4", &ctl2);
    let other = act("c", "q4_lite", &ctl);
    let frozen = act("d", "dsv41", &ctl);
    let track = &a.package.key.track;
    assert!(s.assess(&a).unwrap().is_some());
    let before = s.activate(track, 0, a.clone()).unwrap();
    assert_eq!(s.active(track).unwrap(), Some(a.clone()));
    assert!(s.activate(track, 1, other.clone()).is_err());
    assert!(s
        .activate(&frozen.package.key.track, 0, frozen.clone())
        .is_err());
    assert!(s.activate(track, 0, b.clone()).is_err());
    host.fail.store(true, Ordering::Relaxed);
    assert!(s.activate(track, 1, b.clone()).is_err());
    assert_eq!(s.state(track).unwrap(), before);
    host.fail.store(false, Ordering::Relaxed);
    let updated = s.update(track, 1, b.clone()).unwrap();
    assert_eq!(updated.previous, Some(a.clone()));
    host.deny.store(true, Ordering::Relaxed);
    assert!(s.rollback(track, 2).is_err());
    assert_eq!(s.state(track).unwrap(), updated);
    host.deny.store(false, Ordering::Relaxed);
    assert_eq!(s.rollback(track, 2).unwrap().active, Some(a.clone()));
    assert_eq!(s.state(&other.package.key.track).unwrap(), State::default());
    fs::write(b.package.root.join(&b.package.entry), b"tampering").unwrap();
    assert!(s.rollback(track, 3).is_err());
    assert_eq!(s.state(track).unwrap().generation, 3);
    assert!(!root.join("engines/strata/active.json").exists());
}

#[test]
fn min_runtime_uses_control_version_and_never_product_version() {
    let t = tempdir().unwrap();
    let root = t.path();
    let host = FakeHost::default();
    let s = Store::new(root, &host).unwrap();
    let dir = root.join("pkg");
    let mut m = manifest(&dir, "inkling2", "a");
    m["min_runtime"] = json!("0.1.86");
    write(&dir, &m);
    let p = s.import(&inspect(&dir, WIN).unwrap()).unwrap();
    let ctl = control(&s, &root.join("ctl"), "0.1.85");
    assert!(s
        .activate(
            &p.key.track,
            0,
            Activation {
                package: p.clone(),
                control: Some(ctl)
            }
        )
        .is_err());
}

#[test]
fn drafter_is_checked_data_not_an_engine() {
    let t = tempdir().unwrap();
    let root = t.path();
    let host = FakeHost::default();
    let s = Store::new(root, &host).unwrap();
    let f = file(root, "draft.pack", b"data");
    let k = Key {
        track: Track {
            kind: Kind::Drafter {
                name: f.path.clone(),
                base: "owner/name@revision".into(),
            },
            platform: None,
            backends: vec!["cuda".into(), "hip".into()],
            variant: String::new(),
        },
        version: "1".into(),
        build_id: f.sha256.clone(),
        fingerprint: f.sha256,
    };
    let a = asset(&k);
    let c = inspect_drafter(root, &a).unwrap();
    assert!(s.import(&c).is_err());
    let pkg = s.install(&a, &c).unwrap();
    assert!(!pkg.key.track.kind.executable());
    assert_eq!(s.open(&pkg.root).unwrap(), pkg);
    fs::write(root.join(f.path), b"oops").unwrap();
    assert!(s.open(&pkg.root).is_err());
}

#[test]
fn concurrent_import_is_idempotent() {
    let t = tempdir().unwrap();
    let root = t.path();
    let host = FakeHost::default();
    let c = candidate(&root.join("src"), "hy4", "id");
    std::thread::scope(|scope| {
        let run = || Store::new(root, &host).unwrap().import(&c).unwrap();
        let first = scope.spawn(run);
        let second = scope.spawn(run);
        assert_eq!(first.join().unwrap(), second.join().unwrap());
    })
}

#[test]
fn producer_binding_rejects_mirrors_unstable_tags_and_substitutions() {
    let row = json!({"platform":WIN,"version":"0.1.83","format":"tar.gz","backend":"cuda","variant":"cuda13","archs":["sm_89"],"build_id":"id","sha256":hash(b"a"),"manifest_sha256":hash(b"b"),"size":8,"url":"https://github.com/Niko1221/Strata/releases/download/v0.2.33/strata-engine-0.1.83-windows-x86_64-cuda-cuda13.tar.gz"});
    let mut doc = json!({"feed":"strata-updates","schema_version":1,"channel":"stable","sequence":5,"engine":{"packages":[row]},"dsv41":{"packages":[]},"shape_engines":{"packages":[]},"drafters":{"packages":[]}});
    let parse = |doc: &Value| catalog(Feed::Main, "v0.2.35", &serde_json::to_vec(doc).unwrap());
    let a = parse(&doc).unwrap().remove(0);
    assert!(a.check_producer(&a.source, false).is_ok());
    let mut b = a.source.clone();
    b.size += 1;
    assert!(a.check_producer(&b, false).is_err());
    assert!(a.check_producer(&a.source, true).is_err());
    let url = row["url"].as_str().unwrap();
    for bad in [
        url.replace("github.com", "elsewhere.invalid"),
        url.replace("v0.2.33", "latest"),
        url.replace("cuda13", "cuda12"),
        format!("{url}?redirect=1"),
    ] {
        doc["engine"]["packages"][0]["url"] = json!(bad);
        assert!(parse(&doc).is_err());
    }
}

#[test]
fn old_bare_and_missing_build_id_records_are_read_only() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let s = Store::new(t.path(), &host).unwrap();
    let dir = t.path().join("engines/strata/0.1.83-cuda13");
    file(
        &dir,
        "engine.json",
        br#"{"engine":"strata","version":"0.1.83","backend":"cuda13","server_exe":"strata.exe"}"#,
    );
    for name in ["strata.exe", "strata-vision.exe", "cudart64_13.dll"] {
        file(&dir, name, b"fixture");
    }
    file(
        &dir,
        "BUILD.json",
        br#"{"backend":"cuda","cuda":"13.0","version":"0.1.83"}"#,
    );
    let bare = s.open(&dir).unwrap();
    assert!(bare.key.build_id.starts_with("bare-"));
    assert_eq!(
        choose(
            std::slice::from_ref(&bare),
            None,
            None,
            Some(("0.1.83", "cuda13"))
        ),
        Choice::Selected(&bare)
    );
    file(&dir, "engine-component.json", b"broken");
    assert!(s.open(&dir).is_err());
    let mut m = manifest(&dir, "", "x");
    m.as_object_mut().unwrap().remove("build_id");
    write(&dir, &m);
    assert!(inspect(&dir, WIN).is_err());
    assert!(s.open(&dir).unwrap().key.build_id.starts_with("legacy-"));
    assert!(!dir.join("strata-package.json").exists());
}

#[test]
fn added_dll_and_relative_roots_are_refused() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    assert!(Store::new(Path::new(""), &host).is_err());
    assert!(Store::new(Path::new("../library"), &host).is_err());
    let s = Store::new(t.path(), &host).unwrap();
    let row = s
        .import(&candidate(&t.path().join("source"), "hy4", "a"))
        .unwrap();
    file(&row.root, "extra.dll", b"not listed");
    assert!(s.open(&row.root).is_err());
    let inventory = s.inventory().unwrap();
    assert!(inventory.rows.is_empty());
    assert_eq!(inventory.rejected.len(), 1);
}

#[test]
fn bounded_scan_uses_manifests_and_keeps_valid_siblings() {
    let t = tempdir().unwrap();
    let dir = t.path();
    candidate(&dir.join("engine/a"), "", "a");
    candidate(&dir.join("engine-dsv41/b"), "dsv41", "b");
    candidate(&dir.join("shapes/inkling2/engine/x"), "inkling2", "x");
    candidate(&dir.join("other/engine/ignore"), "hy4", "ignored");
    file(
        &dir.join("shapes/hy4/engine/bad"),
        "engine-component.json",
        b"?",
    );
    let out = scan_components(dir, WIN).unwrap();
    assert_eq!((out.found.len(), out.rejected.len()), (3, 1));
}

#[test]
fn control_only_update_and_recovery_from_broken_current() {
    let t = tempdir().unwrap();
    let root = t.path();
    let host = FakeHost::default();
    let s = Store::new(root, &host).unwrap();
    let old = control(&s, &root.join("old"), "0.1.84");
    let new = control(&s, &root.join("new"), "0.1.85");
    let c = candidate(&root.join("src"), "inkling2", "id");
    let pkg = s.install(&asset(c.key()), &c).unwrap();
    let track = &pkg.key.track;
    let a = Activation {
        package: pkg.clone(),
        control: Some(old),
    };
    let b = Activation {
        package: pkg.clone(),
        control: Some(new.clone()),
    };
    s.activate(track, 0, a.clone()).unwrap();
    s.update(track, 1, b).unwrap();
    assert!(s.update(track, 2, a.clone()).is_err());
    fs::write(new.root.join("strata.py"), b"broken").unwrap();
    assert!(s.active(track).is_err());
    assert_eq!(s.rollback(track, 2).unwrap().active, Some(a));
}
