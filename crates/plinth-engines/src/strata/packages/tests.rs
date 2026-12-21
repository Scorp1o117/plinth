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
    deny_reopen: AtomicBool,
    replace_receipt: AtomicBool,
    fail: AtomicBool,
}
impl Policy for FakeHost {
    fn authorize_import(&self, _: &Candidate) -> Result<()> {
        require(!self.deny.load(Ordering::Relaxed), "local import refused")
    }
    fn authorize(&self, _: &Asset, _: &Candidate) -> Result<()> {
        require(!self.deny.load(Ordering::Relaxed), "signature refused")
    }
    fn recheck(&self, row: &Installed) -> Result<()> {
        if self.replace_receipt.load(Ordering::Relaxed) {
            let receipt = row.root.join(inspect::RECEIPT);
            let bytes = fs::read(&receipt)?;
            fs::remove_file(&receipt)?;
            fs::write(&receipt, bytes)?;
            return Err(invalid("replaced receipt"));
        }
        require(
            !self.deny.load(Ordering::Relaxed) && !self.deny_reopen.load(Ordering::Relaxed),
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

#[test]
fn review_legacy_manifest_four_part() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let store = Store::new(t.path(), &host).unwrap();
    let dir = t.path().join("engines/strata/0.1.75.1-cuda13");
    let mut m = manifest(&dir, "", "a");
    m["version"] = json!("0.1.75.1");
    m.as_object_mut().unwrap().remove("build_id");
    write(&dir, &m);
    file(&dir, "engine.json", br#"{"engine":"strata","version":"0.1.75.1","backend":"cuda13","server_exe":"strata.exe"}"#);
    let row = store.open(&dir).unwrap();
    assert!(row.legacy && row.key.build_id.starts_with("legacy-"));
    assert_eq!(row.key.version, "0.1.75.1");
}

#[test]
fn review_legacy_bare_four_part() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let store = Store::new(t.path(), &host).unwrap();
    let dir = t.path().join("engines/strata/0.1.75.1-cuda13");
    file(&dir, "engine.json", br#"{"engine":"strata","version":"0.1.75.1","backend":"cuda13","server_exe":"strata.exe"}"#);
    for f in ["strata.exe", "strata-vision.exe", "cudart64_13.dll"] {
        file(&dir, f, b"fixture");
    }
    file(&dir, "BUILD.json", br#"{"backend":"cuda","cuda":"13.0","version":"0.1.75.1"}"#);
    let row = store.open(&dir).unwrap();
    assert!(row.legacy && row.key.build_id.starts_with("bare-"));
    assert_eq!(row.key.version, "0.1.75.1");
}

#[test]
fn review_control_four_part_and_runtime() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let store = Store::new(t.path(), &host).unwrap();
    let ctl = control(&store, &t.path().join("ctl"), "0.1.75.2");
    assert_eq!(store.open(&ctl.root).unwrap(), ctl);
    let dir = t.path().join("engine");
    let mut m = manifest(&dir, "hy4", "a");
    m["version"] = json!("0.1.75.1");
    m["min_runtime"] = json!("0.1.75.2");
    write(&dir, &m);
    let package = store.import(&inspect(&dir, WIN).unwrap()).unwrap();
    let track = &package.key.track;
    let paired = |c| Activation { package: package.clone(), control: Some(c) };
    let old = control(&store, &t.path().join("old"), "0.1.75.1");
    assert!(store.activate(track, 0, paired(old)).is_err());
    let first = store.activate(track, 0, paired(ctl.clone())).unwrap();
    let new = control(&store, &t.path().join("new"), "0.1.75.10");
    let next = store.update(track, 1, paired(new)).unwrap();
    assert!(store.update(track, 2, paired(ctl)).is_err());
    assert_eq!(store.state(track).unwrap(), next);
    assert_eq!(store.rollback(track, 2).unwrap().active, first.active);
}

#[test]
fn review_version_order_and_invalid_input() {
    let t = tempdir().unwrap();
    let mut k = candidate(t.path(), "", "a").key;
    let mut a = asset(&k);
    for (from, to, newer) in [
        ("0.1.75", "0.1.75.1", true),
        ("0.1.75.1", "0.1.75", false),
        ("0.1.75.2", "0.1.75.10", true),
        ("0.1.75.10", "0.1.75.2", false),
        ("0.1.75.10", "0.1.76", true),
        ("0.1.75", "0.1.75-rc.1", false),
    ] {
        k.version = from.into();
        a.key.version = to.into();
        assert_eq!(a.updates(&k), newer, "{from} to {to}");
    }
    for bad in [
        "", "1.2", "0.1.75.", "0.1.75.01", "0.1.75.1.0", "0.1.75.-1",
        "0.1.75.1/evil", "0.1.75.18446744073709551616", "v0.1.75.1", "1..3.4",
    ] {
        a.key.version = bad.into();
        assert!(a.key.check().is_err(), "{bad}");
        assert!(!a.updates(&k), "{bad}");
        let mut m = manifest(t.path(), "", "a");
        m["min_runtime"] = json!(bad);
        write(t.path(), &m);
        assert!(inspect(t.path(), WIN).is_err(), "{bad}");
    }
}

#[test]
fn review_catalog_keeps_four_part_versions_and_strict_tags() {
    let row = json!({
        "platform": WIN, "version": "0.1.75.1", "format": "tar.gz",
        "backend": "cuda", "variant": "cuda13", "archs": ["sm_89"],
        "build_id": "id", "sha256": hash(b"a"), "manifest_sha256": hash(b"b"),
        "min_runtime": "0.1.75.2", "size": 8,
        "url": "strata-engine-0.1.75.1-windows-x86_64-cuda-cuda13.tar.gz"
    });
    let doc = json!({
        "feed": "strata-updates", "schema_version": 1, "channel": "stable",
        "sequence": 5, "engine": {"packages": [row]}, "dsv41": {"packages": []},
        "shape_engines": {"packages": []}, "drafters": {"packages": []},
        "control": {"version": "0.1.75.2", "packages": [{
            "platform": WIN, "format": "zip", "sha256": hash(b"c"), "size": 8,
            "entry": "strata.py", "url": "strata-control-0.1.75.2-windows-x86_64.zip"
        }]}
    });
    let bytes = serde_json::to_vec(&doc).unwrap();
    let rows = catalog(Feed::Main, "v0.2.35", &bytes).unwrap();
    assert_eq!(rows[0].key.version, "0.1.75.1");
    assert_eq!(rows[1].key.version, "0.1.75.2");
    assert_eq!(serde_json::to_value(&rows[0]).unwrap()["min_runtime"], "0.1.75.2");
    assert!(catalog(Feed::Main, "v0.2.35.1", &bytes).is_err());
}

#[test]
fn review_same_version_older_producer_is_not_an_update() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let store = Store::new(t.path(), &host).unwrap();
    let ctl = control(&store, &t.path().join("ctl"), "0.1.86");
    let install = |id, tag: &str| {
        let c = candidate(&t.path().join(id), "hy4", id);
        let mut a = asset(c.key());
        a.source.tag = tag.into();
        Activation {
            package: store.install(&a, &c).unwrap(),
            control: Some(ctl.clone()),
        }
    };
    let new = install("new", "v0.2.10");
    let old = install("old", "v0.2.9");
    let track = &new.package.key.track;
    let before = store.activate(track, 0, new.clone()).unwrap();
    assert!(store.update(track, 1, old.clone()).is_err());
    assert_eq!(store.state(track).unwrap(), before);
    store.activate(track, 1, old).unwrap();
    store.update(track, 2, new.clone()).unwrap();
}

#[test]
fn review_legacy_dual_program_receipt() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let store = Store::new(t.path(), &host).unwrap();
    let dir = t.path().join("engines/strata/0.1.81-cuda12");
    let q4 = file(&dir, "strata-q4-lite.exe", b"q4");
    let gguf = file(&dir, "strata.exe", b"gguf");
    let mut m = json!({"version":"0.1.81","backend":"cuda12","files":[q4,gguf]});
    write(&dir, &m);
    file(&dir, "engine.json", br#"{"engine":"strata","version":"0.1.81","backend":"cuda12","server_exe":"strata-q4-lite.exe"}"#);
    let row = store.open(&dir).unwrap();
    assert!(row.legacy && row.source.is_none());
    assert_eq!(row.key.track.kind, Kind::Q4Lite);
    assert!(inspect(&dir, WIN).is_err());
    m["schema_version"] = json!(2);
    write(&dir, &m);
    assert!(store.open(&dir).is_err());
    m.as_object_mut().unwrap().remove("schema_version");
    write(&dir, &m);
    file(&dir, "strata.exe", b"xxxx");
    assert!(store.open(&dir).is_err());
}

#[test]
fn review_failed_final_recheck_allows_clean_retry() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let store = Store::new(t.path(), &host).unwrap();
    let c = candidate(&t.path().join("source"), "hy4", "x");
    let dst = store.destination(c.key());
    host.deny_reopen.store(true, Ordering::Relaxed);
    assert!(store.install(&asset(c.key()), &c).is_err());
    assert!(!dst.exists());
    assert_eq!(fs::read(c.root().join(c.entry())).unwrap(), b"synthetic");
    host.deny_reopen.store(false, Ordering::Relaxed);
    let hit = store.install(&asset(c.key()), &c).unwrap();
    assert_eq!(store.open(&dst).unwrap(), hit);
}

#[test]
fn review_rejected_reopen_preserves_replaced_receipt() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let store = Store::new(t.path(), &host).unwrap();
    let c = candidate(&t.path().join("source"), "hy4", "x");
    let dst = store.destination(c.key());
    host.replace_receipt.store(true, Ordering::Relaxed);
    let err = store.import(&c).unwrap_err();
    assert!(err.to_string().contains("published receipt changed"));
    assert!(dst.join(inspect::RECEIPT).is_file());
    assert_eq!(fs::read(dst.join(c.entry())).unwrap(), b"synthetic");
}

#[test]
fn review_control_update_rejects_rebound_local_engine() {
    let t = tempdir().unwrap();
    let host = FakeHost::default();
    let store = Store::new(t.path(), &host).unwrap();
    let package = store.import(&candidate(&t.path().join("src"), "", "id")).unwrap();
    let track = &package.key.track;
    let before = store.activate(track, 0, Activation {
        package: package.clone(),
        control: Some(control(&store, &t.path().join("ctl"), "0.1.84")),
    }).unwrap();
    let next = Activation {
        package: package.clone(),
        control: Some(control(&store, &t.path().join("new"), "0.1.85")),
    };
    let mut changed = next.clone();
    changed.package.root = t.path().join("other");
    assert!(store.update(track, 1, changed).is_err());
    assert!(store.update(track, 0, next.clone()).is_err());
    assert_eq!(store.state(track).unwrap(), before);
    let after = store.update(track, 1, next.clone()).unwrap();
    assert_eq!(after.active, Some(next));
}

mod referenced {
    use super::*;
    use std::{cell::Cell, fs::File, path::PathBuf};

    struct Host {
        root: PathBuf,
        exe: PathBuf,
        pins: ReferenceFiles,
        revoked: Cell<bool>,
        revoke_at_recheck: Cell<bool>,
        replace_at_recheck: Cell<bool>,
        rewrite_record: Cell<bool>,
        allow_local_import: bool,
        inspections: Cell<usize>,
    }

    impl Policy for Host {
        fn authorize_reference_inspection(
            &self,
            root: &Path,
            exe: &Path,
        ) -> Result<ReferenceFiles> {
            self.inspections.set(self.inspections.get() + 1);
            require(!self.revoked.get() && root == self.root && exe == self.exe, "not approved")?;
            self.pins.iter().map(|(path, (purpose, file))| {
                Ok((path.clone(), (*purpose, file.try_clone()?)))
            }).collect()
        }
        fn recheck(&self, row: &Installed) -> Result<()> {
            if self.revoke_at_recheck.get() {
                self.revoked.set(true);
            }
            if self.rewrite_record.get() {
                fs::write(self.root.join("engine.json"), b"{}")?;
            }
            if self.replace_at_recheck.get() {
                replace(&self.exe);
            }
            require(row.source.is_none() && (row.legacy || self.allow_local_import), "not an authorized import")
        }
        fn authorize_import(&self, _: &Candidate) -> Result<()> {
            require(self.allow_local_import, "inspection only")
        }
        fn authorize(&self, _: &Asset, _: &Candidate) -> Result<()> {
            Err(invalid("inspection only"))
        }
        fn control_support(&self, _: &Installed, _: &Installed) -> Result<Option<String>> {
            Err(invalid("inspection only"))
        }
        fn smoke(&self, _: &Activation) -> Result<()> {
            panic!("inspection never grants permission to run")
        }
    }

    fn replace(path: &Path) {
        fs::rename(path, path.with_extension("displaced")).unwrap();
        fs::write(path, b"synthetic").unwrap();
    }

    fn fixture(lib: &Path, external: &Path) -> Host {
        registered(lib, external, manifest(external, "", "fixture"))
    }

    fn registered(lib: &Path, external: &Path, component: Value) -> Host {
        let version = component["version"].as_str().unwrap();
        let root = lib.join(format!("engines/strata/{version}-cuda13"));
        let exe = external.join(component["entrypoint"].as_str().unwrap());
        write(external, &component);
        file(&root, "engine.json", &serde_json::to_vec(&json!({
            "engine":"strata", "version":version, "backend":"cuda13",
            "mode":"referenced", "server_exe":exe, "imported_from":external,
            "bin_dir":external.to_string_lossy().replace('\\', "/"), "manifest":false
        })).unwrap());
        let pins = [
            (exe.clone(), ReferenceUse::Executable),
            (external.join(inspect::MANIFEST), ReferenceUse::Metadata),
        ].into_iter().map(|(p, role)| {
            let handle = File::open(&p).unwrap();
            (p, (role, handle))
        }).collect();
        Host {
            root, exe, pins, revoked: Cell::new(false), revoke_at_recheck: Cell::new(false),
            replace_at_recheck: Cell::new(false), inspections: Cell::new(0),
            rewrite_record: Cell::new(false),
            allow_local_import: false,
        }
    }

    fn linux_fixture(lib: &Path, external: &Path, platform: &str) -> Host {
        let entry = file(external, "strata", b"synthetic");
        registered(lib, external, json!({
            "schema_version": 2, "id": "strata-engine", "build_id": "fixture",
            "backend": "cuda", "variant": "cuda13", "archs": ["sm_89"],
            "platform": platform, "version": "0.1.75.1", "entrypoint": "strata",
            "files": [entry]
        }))
    }

    #[test]
    fn linux_target_arm64_reference() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let host = linux_fixture(lib.path(), ext.path(), "linux-aarch64");
        let store = Store::new(lib.path(), &host).unwrap();
        let row = store.open_for_target(&host.root, ("linux", "aarch64")).unwrap();
        assert_eq!(row.key.track.platform.as_deref(), Some("linux-aarch64"));
        assert_eq!(row.key.version, "0.1.75.1");
        assert_eq!(Path::new(&row.entry), host.exe);
        assert!(row.legacy && row.source.is_none());
        assert_eq!(host.inspections.get(), 2);
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        assert_eq!(store.inventory().unwrap().rows, [row]);
    }

    #[test]
    fn linux_target_rejects_other_architecture() {
        for (target, declared) in [("aarch64", "linux-x86_64"), ("x86_64", "linux-aarch64")] {
            let lib = tempdir().unwrap();
            let ext = tempdir().unwrap();
            let host = linux_fixture(lib.path(), ext.path(), declared);
            let store = Store::new(lib.path(), &host).unwrap();
            let err = store.open_for_target(&host.root, ("linux", target)).unwrap_err();
            assert_eq!(err.to_string(), "schema, platform or archs mismatch");
            assert_eq!(host.inspections.get(), 1);
        }
    }

    #[test]
    fn linux_target_x86_control_and_native_inventory() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let host = linux_fixture(lib.path(), ext.path(), "linux-x86_64");
        let store = Store::new(lib.path(), &host).unwrap();
        let row = store.open_for_target(&host.root, ("linux", "x86_64")).unwrap();
        assert_eq!(row.key.track.platform.as_deref(), Some("linux-x86_64"));
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        assert_eq!(store.inventory().unwrap().rows, [row]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_target_arm64_denied_before_read() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let host = linux_fixture(lib.path(), ext.path(), "linux-aarch64");
        let witnesses = [ext.path().join(inspect::MANIFEST), host.exe.clone()].map(|path| {
            let file = File::options().write(true).open(path).unwrap();
            file.set_times(fs::FileTimes::new().set_accessed(std::time::UNIX_EPOCH)).unwrap();
            file
        });
        let default = FakeHost::default();
        let store = Store::new(lib.path(), &default).unwrap();
        let target = ("linux", "aarch64");
        assert_eq!(store.open_for_target(&host.root, target).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied);
        let touched = || witnesses.each_ref().map(|w| {
            w.metadata().unwrap().accessed().unwrap() != std::time::UNIX_EPOCH
        });
        assert_eq!(touched(), [false, false]);
        Store::new(lib.path(), &host).unwrap().open_for_target(&host.root, target).unwrap();
        // A noatime mount may not record even successful reads.
        println!("ARM64 access denied=[false,false] approved={:?}", touched());
    }

    #[test]
    fn approved_original_and_revocation() {
        let lib = tempdir().unwrap();
        #[cfg(target_os = "linux")]
        let external = tempfile::tempdir_in("/dev/shm").or_else(|_| tempdir()).unwrap();
        #[cfg(not(target_os = "linux"))]
        let external = tempdir().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            println!("devices library={} reference={}",
                fs::metadata(lib.path()).unwrap().dev(), fs::metadata(external.path()).unwrap().dev());
        }
        let host = fixture(lib.path(), external.path());
        let store = Store::new(lib.path(), &host).unwrap();
        let row = store.open(&host.root).unwrap();
        assert_eq!(row.entry, host.exe.to_str().unwrap());
        assert_eq!(row.root, host.root);
        assert!(row.legacy && row.source.is_none());
        assert_eq!(store.inventory().unwrap().rows, [row]);
        assert!(!store.destination(&store.open(&host.root).unwrap().key).exists());
        host.revoke_at_recheck.set(true);
        assert!(store.open(&host.root).is_err());
        assert!(host.revoked.get());
        assert!(store.inventory().unwrap().rows.is_empty());
    }

    #[test]
    fn refused_before_content_and_role_bound() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let mut host = fixture(lib.path(), ext.path());
        let meta = ext.path().join(inspect::MANIFEST);
        #[cfg(target_os = "linux")]
        let witnesses = [&meta, &host.exe].map(|p| {
            let f = File::options().write(true).open(p).unwrap();
            f.set_times(fs::FileTimes::new().set_accessed(std::time::UNIX_EPOCH)).unwrap();
            f
        });
        let default = FakeHost::default();
        assert_eq!(Store::new(lib.path(), &default).unwrap().open(&host.root).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied);
        host.revoked.set(true);
        assert!(Store::new(lib.path(), &host).unwrap().open(&host.root).is_err());
        host.revoked.set(false);
        host.pins.get_mut(&meta).unwrap().0 = ReferenceUse::Payload;
        assert!(Store::new(lib.path(), &host).unwrap().open(&host.root).is_err());
        host.pins.get_mut(&meta).unwrap().0 = ReferenceUse::Metadata;
        let pin = host.pins.remove(&host.exe).unwrap();
        assert!(Store::new(lib.path(), &host).unwrap().open(&host.root).is_err());
        #[cfg(target_os = "linux")]
        for witness in &witnesses {
            assert_eq!(witness.metadata().unwrap().accessed().unwrap(), std::time::UNIX_EPOCH);
        }
        host.pins.insert(host.exe.clone(), pin);
        Store::new(lib.path(), &host).unwrap().open(&host.root).unwrap();
        #[cfg(target_os = "linux")]
        println!("metadata and entry access after denial=[false,false], after approval={:?}",
            witnesses.map(|w| w.metadata().unwrap().accessed().unwrap() != std::time::UNIX_EPOCH));
    }

    #[test]
    fn replacement_before_and_during_inspection() {
        for during in [false, true] {
            let lib = tempdir().unwrap();
            let ext = tempdir().unwrap();
            let host = fixture(lib.path(), ext.path());
            host.replace_at_recheck.set(during);
            if !during {
                replace(&host.exe);
            }
            let store = Store::new(lib.path(), &host).unwrap();
            assert!(store.open(&host.root).is_err());
            assert!(host.inspections.get() > 0);
            assert!(host.exe.with_extension("displaced").is_file());
        }
    }

    #[test]
    fn same_path_wrong_object_wrong_registration_and_unlisted_payload() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let mut host = fixture(lib.path(), ext.path());
        let foreign = tempdir().unwrap();
        let other = fixture(foreign.path(), ext.path());
        let other_store = Store::new(foreign.path(), &host).unwrap();
        assert!(other_store.open(&other.root).is_err());
        let meta = ext.path().join(inspect::MANIFEST);
        let original = host.pins.remove(&meta).unwrap();
        let copy = ext.path().join("copy");
        fs::copy(&meta, &copy).unwrap();
        host.pins.insert(meta.clone(), (ReferenceUse::Metadata, File::open(copy).unwrap()));
        assert!(Store::new(lib.path(), &host).unwrap().open(&host.root).is_err());
        host.pins.insert(meta.clone(), original);
        let mut m: Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap();
        let extra = file(ext.path(), "extra.dll", b"unapproved");
        m["files"].as_array_mut().unwrap().push(json!(extra));
        write(ext.path(), &m);
        let store = Store::new(lib.path(), &host).unwrap();
        let error = store.open(&host.root).unwrap_err();
        assert!(error.to_string().contains("reference file not approved"));
        let path = ext.path().join("extra.dll");
        host.pins.insert(path.clone(), (ReferenceUse::Payload, File::open(path).unwrap()));
        let store = Store::new(lib.path(), &host).unwrap();
        assert!(store.open(&host.root).is_ok());
        host.rewrite_record.set(true);
        assert!(store.open(&host.root).unwrap_err().to_string().contains("registration changed"));
    }

    #[test]
    fn bare_reference_requires_each_approved_object() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let mut host = fixture(lib.path(), ext.path());
        let meta = ext.path().join(inspect::MANIFEST);
        host.pins.remove(&meta);
        fs::remove_file(meta).unwrap();
        for (name, role, bytes) in [
            ("BUILD.json", ReferenceUse::Metadata, &br#"{"backend":"cuda","cuda":"13.0","version":"0.1.83"}"#[..]),
            ("strata-vision.exe", ReferenceUse::Payload, &b"reader"[..]),
            ("cudart64_13.dll", ReferenceUse::Payload, &b"runtime"[..]),
        ] {
            file(ext.path(), name, bytes);
            let p = ext.path().join(name);
            host.pins.insert(p.clone(), (role, File::open(p).unwrap()));
        }
        let store = Store::new(lib.path(), &host).unwrap();
        assert!(store.open(&host.root).unwrap().key.build_id.starts_with("bare-"));
        host.pins.remove(&ext.path().join("strata-vision.exe"));
        assert!(Store::new(lib.path(), &host).unwrap().open(&host.root).is_err());
    }

    #[test]
    fn ordinary_registration_never_requests_external_access() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let host = fixture(lib.path(), ext.path());
        let root = &host.root;
        write(root, &manifest(root, "", "local"));
        file(root, "engine.json", br#"{"engine":"strata","version":"0.1.83","backend":"cuda13","server_exe":"strata.exe"}"#);
        host.revoked.set(true);
        let store = Store::new(lib.path(), &host).unwrap();
        assert_eq!(store.open(root).unwrap().entry, "strata.exe");
        assert_eq!(host.inspections.get(), 0);
    }

    #[test]
    fn linux_bare_runtime_comes_only_from_the_grant() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let mut host = fixture(lib.path(), ext.path());
        fs::remove_file(ext.path().join(inspect::MANIFEST)).unwrap();
        host.exe = ext.path().join("strata");
        host.pins.clear();
        file(&host.root, "engine.json", &serde_json::to_vec(&json!({
            "engine":"strata", "version":"0.1.83", "backend":"cuda13",
            "mode":"referenced", "server_exe":host.exe, "imported_from":ext.path(),
            "bin_dir":ext.path().to_string_lossy().replace('\\', "/"), "manifest":false
        })).unwrap());
        // An unapproved runtime sorts first on disk. It is not an alternative.
        file(ext.path(), "libcudart.so.13", b"not authorized");
        for (name, role, bytes) in [
            ("BUILD.json", ReferenceUse::Metadata, &br#"{"backend":"cuda","cuda":"13.0","version":"0.1.83"}"#[..]),
            ("strata", ReferenceUse::Executable, &b"engine"[..]),
            ("strata-vision", ReferenceUse::Payload, &b"reader"[..]),
            ("libcudart.so.13.1", ReferenceUse::Payload, &b"approved"[..]),
        ] {
            file(ext.path(), name, bytes);
            let p = ext.path().join(name);
            host.pins.insert(p.clone(), (role, File::open(p).unwrap()));
        }
        let row = Store::new(lib.path(), &host).unwrap().open(&host.root).unwrap();
        let native = if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
            "linux-aarch64"
        } else {
            "linux-x86_64"
        };
        assert_eq!(row.key.track.platform.as_deref(), Some(native));
        assert_eq!(Path::new(&row.entry), host.exe);
        let arm = Store::new(lib.path(), &host).unwrap()
            .open_for_target(&host.root, ("linux", "aarch64")).unwrap();
        assert_eq!(arm.key.track.platform.as_deref(), Some("linux-aarch64"));
        host.pins.remove(&ext.path().join("libcudart.so.13.1"));
        assert!(Store::new(lib.path(), &host).unwrap().open(&host.root).is_err());
    }

    #[test]
    fn reference_does_not_redirect_an_explicit_same_key_import() {
        let lib = tempdir().unwrap();
        let ext = tempdir().unwrap();
        let mut host = fixture(lib.path(), ext.path());
        let dir = lib.path().join("selected");
        let selected = candidate(&dir, "", "fixture");
        host.allow_local_import = true;
        let store = Store::new(lib.path(), &host).unwrap();
        let referenced = store.open(&host.root).unwrap();
        assert_eq!(selected.key(), &referenced.key);
        let imported = store.import(&selected).unwrap();
        assert_eq!(imported.root, store.destination(selected.key()));
        assert_ne!(imported.root, referenced.root);
        assert_eq!(store.open(&host.root).unwrap(), referenced);
        assert!(matches!(
            choose(&store.inventory().unwrap().rows, Some(selected.key()), None, None),
            Choice::Ambiguous(_)
        ));
    }
}

#[test]
fn catalog_revision_order_keeps_same_version_variants_apart() {
    let row = |version: &str, variant: &str| json!({
        "platform": WIN, "version": version, "format": "tar.gz",
        "backend": "hip", "variant": variant, "archs": ["gfx1151"],
        "build_id": "same", "sha256": hash(b"a"), "manifest_sha256": hash(b"b"),
        "min_runtime": "0.1.75.2", "size": 8,
        "url": format!("strata-engine-{version}-windows-x86_64-hip-{variant}.tar.gz")
    });
    let doc = json!({
        "feed":"strata-updates", "schema_version":1, "channel":"stable", "sequence":5,
        "engine":{"packages":[row("0.1.75.10","rdna3"), row("0.1.75.2","strix"),
            row("0.1.75.2","rdna3"), row("0.1.75.1","rdna3")]},
        "dsv41":{"packages":[]}, "shape_engines":{"packages":[]}, "drafters":{"packages":[]}
    });
    let rows = catalog(Feed::Main, "v0.2.35", &serde_json::to_vec(&doc).unwrap()).unwrap();
    assert_eq!(rows[0].key.version, "0.1.75.10");
    assert_ne!(rows[1].key.directory(), rows[2].key.directory());
    assert!(!rows[1].updates(&rows[2].key) && !rows[2].updates(&rows[1].key));
    assert!(rows[0].updates(&rows[2].key) && !rows[2].updates(&rows[0].key));
    let mut track: Vec<_> = rows.iter().filter(|a| a.key.track == rows[0].key.track).collect();
    track.sort_by(|a, b| a.version_order(&b.key).unwrap());
    assert_eq!(track.iter().map(|a| a.key.version.as_str()).collect::<Vec<_>>(),
        ["0.1.75.1", "0.1.75.2", "0.1.75.10"]);
}
