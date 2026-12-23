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
pub(crate) struct FakeHost {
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
pub(crate) fn installed_pair(s: &Store, root: &Path, build: &str, version: &str) -> Activation {
    let c = candidate(&root.join("engine"), "", build);
    let package = s.install(&asset(c.key()), &c).unwrap();
    let control = Some(control(s, &root.join("control"), version));
    Activation { package, control }
}

pub(crate) fn installed_hip_pair(s: &Store, root: &Path, build: &str, version: &str) -> Activation {
    let engine_root = root.join("engine");
    let mut m = manifest(&engine_root, "", build);
    m["backend"] = json!("hip");
    m["variant"] = json!("rdna");
    m["archs"] = json!(["gfx1030", "gfx1100"]);
    write(&engine_root, &m);
    let c = inspect(&engine_root, WIN).unwrap();
    assert_eq!(c.aliases, ["hip_rdna2", "hip_rdna3"]);
    let mut row = asset(c.key());
    row.archs = c.archs.clone();
    let package = s.install(&row, &c).unwrap();
    let control = Some(control(s, &root.join("control"), version));
    Activation { package, control }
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
fn unknown_shape_rows_in_the_trusted_feed_do_not_hide_known_shapes() {
    let q4 = json!({
        "shape": "q4_lite", "platform": WIN, "version": "0.1.89", "format": "tar.gz",
        "backend": "hip", "variant": "", "archs": ["gfx1200", "gfx1201"],
        "build_id": "id", "sha256": hash(b"a"), "manifest_sha256": hash(b"b"),
        "min_runtime": "0.1.84", "size": 8,
        "url": "strata-q4-lite-0.1.89-windows-x86_64-hip.tar.gz"
    });
    let glimmer = json!({
        "shape": "glimmer", "platform": WIN, "version": "0.1.90", "format": "tar.gz",
        "backend": "cuda", "variant": "cuda12", "archs": ["sm_89"], "build_id": "id2",
        "sha256": hash(b"d"), "manifest_sha256": hash(b"e"), "size": 8,
        "url": "strata-glimmer-0.1.90-windows-x86_64-cuda-cuda12.tar.gz"
    });
    let doc = json!({
        "feed": "strata-updates", "schema_version": 1, "channel": "stable", "sequence": 164,
        "engine": {"packages": []}, "dsv41": {"packages": []}, "drafters": {"packages": []},
        "shape_engines": {"packages": [glimmer, q4]}
    });
    let rows = catalog(Feed::Main, "v0.2.38", &serde_json::to_vec(&doc).unwrap()).unwrap();
    assert_eq!(rows.len(), 1, "the unsupported shape is not returned and the known one is kept");
    assert_eq!(rows[0].key.track.kind, Kind::Q4Lite);
    assert_eq!(rows[0].key.version, "0.1.89");
    assert_eq!(rows[0].source.name, "strata-q4-lite-0.1.89-windows-x86_64-hip.tar.gz");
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


struct PanicHost;
impl Policy for PanicHost {
    fn authorize_import(&self, _: &Candidate) -> Result<()> {
        panic!("in-library split must not ask for import authorization")
    }
    fn authorize(&self, _: &Asset, _: &Candidate) -> Result<()> {
        panic!("in-library split must not ask for release authorization")
    }
    fn recheck(&self, _: &Installed) -> Result<()> {
        panic!("in-library split must not recheck an external registration")
    }
    fn control_support(&self, _: &Installed, _: &Installed) -> Result<Option<String>> {
        panic!("in-library split must not call control_support")
    }
    fn smoke(&self, _: &Activation) -> Result<()> {
        panic!("in-library split must not call smoke")
    }
}

fn referenced_record(root: &Path, external: &Path, version: &str, backend: &str) -> Vec<u8> {
    fs::create_dir_all(root).unwrap();
    let posix = |name: &str| external.join(name).to_string_lossy().replace('\\', "/");
    let record = serde_json::to_vec_pretty(&json!({
        "engine": "strata",
        "version": version,
        "backend": backend,
        "commit": null,
        "mode": "referenced",
        "server_exe": posix("strata.exe"),
        "bin_dir": external.to_string_lossy().replace('\\', "/"),
        "components": {"strata-engine": posix("engine-component.json")},
        "imported_from": external.to_string_lossy().replace('\\', "/"),
        "created_at": "2026-01-01T00:00:00Z",
        "manifest": false
    }))
    .unwrap();
    fs::write(root.join("engine.json"), &record).unwrap();
    record
}

#[test]
fn referenced_registration_is_preserved_but_never_read_or_authorized() {
    let lib = tempdir().unwrap();
    let external = tempdir().unwrap();
    let exe = external.path().join("strata.exe");
    let manifest = external.path().join("engine-component.json");
    fs::write(&exe, b"external executable sentinel").unwrap();
    fs::write(&manifest, b"external manifest sentinel").unwrap();
    #[cfg(target_os = "linux")]
    for path in [&exe, &manifest] {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(
                std::fs::FileTimes::new().set_accessed(std::time::UNIX_EPOCH),
            )
            .unwrap();
    }
    let root = lib.path().join("engines/strata/0.1.83-cuda13");
    let record = referenced_record(&root, external.path(), "0.1.83", "cuda13");

    // PanicHost proves open/inventory never ask for host authorization or invoke recheck.
    let store = Store::new(lib.path(), &PanicHost).unwrap();
    let err = store.open(&root).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("registration is preserved"));
    assert!(err.to_string().contains("existing cross-volume import path is unchanged"));
    assert!(err
        .to_string()
        .contains("host object authorization remains a separate unresolved requirement"));

    let inv = store.inventory().unwrap();
    assert!(inv.rows.is_empty());
    assert_eq!(inv.rejected.len(), 1);
    assert_eq!(inv.rejected[0].0, root);
    assert_eq!(
        inv.blocked,
        vec![BlockedReference {
            root: root.clone(),
            version: Some("0.1.83".into()),
            backend: Some("cuda13".into()),
            server_exe: Some(exe.to_string_lossy().replace('\\', "/")),
            imported_from: Some(external.path().to_string_lossy().replace('\\', "/")),
            reason: BLOCKED_REFERENCE_REASON.into(),
        }]
    );
    let err = inv.choose(None, Some(&root), None).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("selection blocked"));
    assert!(err.to_string().contains("host object authorization remains a separate unresolved requirement"));
    assert_eq!(fs::read(root.join("engine.json")).unwrap(), record);
    #[cfg(target_os = "linux")]
    for path in [&exe, &manifest] {
        assert_eq!(
            fs::metadata(path).unwrap().accessed().unwrap(),
            std::time::UNIX_EPOCH
        );
    }
    assert_eq!(fs::metadata(&exe).unwrap().len(), 28);
    assert_eq!(fs::metadata(&manifest).unwrap().len(), 26);
}

#[test]
fn mixed_selection_reports_blocked_reference_and_never_downgrades() {
    let t = tempdir().unwrap();
    let lib = t.path().join("lib");
    let source = t.path().join("source");
    let external = t.path().join("external");
    fs::create_dir_all(&lib).unwrap();
    fs::create_dir_all(&external).unwrap();
    fs::write(external.join("strata.exe"), b"external").unwrap();
    fs::write(external.join("engine-component.json"), b"{}").unwrap();
    let host = FakeHost::default();
    let store = Store::new(&lib, &host).unwrap();
    let installed = store.import(&candidate(&source, "", "local-build")).unwrap();
    let blocked_root = lib
        .join("engines")
        .join("strata")
        .join("0.1.83-cuda13");
    let expected_root: std::path::PathBuf = blocked_root.components().collect();
    let record = referenced_record(&blocked_root, &external, "0.1.83", "cuda13");

    let inv = store.inventory().unwrap();
    assert_eq!(inv.rows.len(), 1);
    assert_eq!(inv.rows[0].root, installed.root);
    assert_eq!(inv.blocked.len(), 1);
    assert_eq!(inv.blocked[0].root, blocked_root);
    assert_eq!(inv.blocked[0].root, expected_root);
    assert_eq!(inv.rejected.len(), 1);

    // Same legacy version/backend fits both candidates: refuse instead of choosing the managed row.
    let err = inv
        .choose(None, None, Some(("0.1.83", "cuda13")))
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    let message = err.to_string();
    assert!(message.contains("selection blocked"), "{message}");
    assert!(message.contains(&expected_root.display().to_string()), "{message}");

    // A different root with the same leaf name is not treated as the blocked registration.
    let wrong_root = lib
        .join("engines")
        .join("strata")
        .join("other")
        .join("0.1.83-cuda13");
    assert_eq!(
        inv.choose(None, Some(&wrong_root), None).unwrap(),
        Choice::Missing
    );

    let err = inv.choose(None, None, None).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("selection blocked"), "{err}");
    let err = inv.choose(None, Some(&blocked_root), None).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    let message = err.to_string();
    assert!(message.contains("selection blocked"), "{message}");
    assert!(message.contains(&expected_root.display().to_string()), "{message}");
    assert!(inv.choose(None, Some(&installed.root), None).unwrap() == Choice::Selected(&inv.rows[0]));
    assert!(inv.choose(Some(&installed.key), None, None).unwrap() == Choice::Selected(&inv.rows[0]));
    assert_eq!(fs::read(blocked_root.join("engine.json")).unwrap(), record);
}
