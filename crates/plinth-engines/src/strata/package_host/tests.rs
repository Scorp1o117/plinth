use super::*;
use crate::{
    download::{DownloadRequest, Downloader},
    engine_manifest::Trust,
    strata::packages::{catalog, Choice, Feed, Policy, Producer, State, Track},
    Library,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tempfile::tempdir;

// This transport only supplies wrong local bytes. The real updater must reject them.
#[derive(Default)]
struct Substitute(AtomicUsize);

impl Downloader for Substitute {
    fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> crate::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        fs::write(&req.dest, b"not the signed archive").unwrap();
        Ok(())
    }
}

fn fixture(root: &Path) -> (Updater, Arc<Substitute>, Asset, TargetFile) {
    let public = include_str!("../../../tests/fixtures/engine-manifest/keys/test-key-a.pub");
    let manifest = Trust::with_keys(&[public.lines().nth(1).unwrap()])
        .accept_trusted(
            include_bytes!("../../../tests/fixtures/engine-manifest/engine-manifest.json"),
            include_str!("../../../tests/fixtures/engine-manifest/engine-manifest.json.minisig"),
        )
        .unwrap();
    let release = &manifest.doc().versions(EngineId::Strata)[0];
    let entry = &release.assets[0];
    let feed = json!({
        "schema_version": 1, "feed": "strata-updates", "channel": "stable", "sequence": 1,
        "engine": {"packages": []}, "dsv41": {"packages": []}, "drafters": {"packages": []},
        "shape_engines": {"packages": [{
            "shape": "q4_lite", "version": release.version, "platform": "windows-x86_64",
            "backend": "cuda", "variant": "cuda13", "archs": ["sm_89"], "format": "tar.gz",
            "build_id": "fixture", "manifest_sha256": "a".repeat(64), "url": entry.name,
            "size": entry.size, "sha256": entry.sha256()
        }]}
    });
    let asset = catalog(
        Feed::Main,
        release.release.as_deref().unwrap(),
        &serde_json::to_vec(&feed).unwrap(),
    )
    .unwrap()
    .remove(0);
    let target = TargetFile {
        name: entry.name.clone(),
        url: asset.source.url.clone(),
        size: entry.size,
        sha256: Some(entry.sha256()),
        trust: ChecksumTrust::SignedManifest,
    };
    let transport = Arc::new(Substitute::default());
    let updater = Updater::new(Library::new(root), &[], None)
        .unwrap()
        .with_downloader(transport.clone());
    let _ = updater.manifest.get(|| Ok(manifest));
    (updater, transport, asset, target)
}

#[test]
fn verified_install_rejects_substitute_without_publication() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let (updater, transport, asset, target) = fixture(root);
    let host = VerifiedPackageHost::from_updater(root, &updater, 0).unwrap();
    let error = install_verified_package(&updater, &asset, &target, &NoProgress).unwrap_err();
    assert!(error.to_string().contains("sha256 mismatch"), "{error}");
    assert_eq!(transport.0.load(Ordering::SeqCst), 1);
    assert!(!host.verification_record_path(&asset.key).exists());
    assert!(!host.verification_archive_path(&asset.key, &target.name).exists());
    assert!(!root.join("engines/strata").exists());
    assert!(!root.join(".strata-active").exists());
    assert!(fs::read_dir(root).unwrap().all(|item| !item
        .unwrap()
        .file_name()
        .to_string_lossy()
        .starts_with(".strata-package-")));
}

#[test]
fn verified_install_refuses_untrusted_or_stale_inputs_before_transfer() {
    let dir = tempdir().unwrap();
    let (updater, transport, asset, target) = fixture(dir.path());
    let mut wrong = target.clone();
    wrong.trust = ChecksumTrust::MirrorOnly;
    let refuse = |a: &Asset, t: &TargetFile| {
        install_verified_package(&updater, a, t, &NoProgress).unwrap_err().to_string()
    };
    assert!(refuse(&asset, &wrong).contains("no trusted checksum"));
    let mut redirected = asset.clone();
    redirected.source.url = "https://example.invalid/alternate".into();
    wrong = target.clone();
    wrong.url = redirected.source.url.clone();
    assert!(refuse(&redirected, &wrong).contains("Strata producer"));
    let mut unlisted = asset.clone();
    unlisted.source.size += 1;
    wrong = target.clone();
    wrong.size += 1;
    assert!(refuse(&unlisted, &wrong).contains("verified manifest"));
    let cache = dir.path().join("cache/engines");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("manifest-trust.json"), br#"{"sequence":8}"#).unwrap();
    assert!(refuse(&asset, &target).contains("newer engine manifest"));
    let doc = updater.trusted_manifest().unwrap().doc().clone();
    let display_only = updater.with_signed_manifest(doc);
    let err = install_verified_package(&display_only, &asset, &target, &NoProgress).unwrap_err();
    assert!(err.to_string().contains("override"), "{err}");
    assert_eq!(transport.0.load(Ordering::SeqCst), 0);
}

#[test]
fn verified_install_preserves_unverifiable_destination() {
    let dir = tempdir().unwrap();
    let (updater, transport, asset, target) = fixture(dir.path());
    let dest = dir.path().join("engines/strata").join(asset.key.directory());
    fs::create_dir_all(&dest).unwrap();
    let receipt = dest.join(RECEIPT_FILE);
    fs::write(&receipt, b"unverified").unwrap();
    let err = install_verified_package(&updater, &asset, &target, &NoProgress).unwrap_err();
    assert!(err.to_string().contains("left untouched"), "{err}");
    assert_eq!(fs::read(receipt).unwrap(), b"unverified");
    assert_eq!(transport.0.load(Ordering::SeqCst), 0);
}

#[test]
fn signed_selection_does_not_authorize_external_inspection() {
    let lib = tempdir().unwrap();
    let external = tempdir().unwrap();
    let (updater, transport, asset, _) = fixture(lib.path());
    let manifest = updater.trusted_manifest().unwrap();
    let host = VerifiedPackageHost::new(lib.path(), &manifest, 0).unwrap();
    let policy = SignedPackagePolicy::new(&manifest, 0, &host).unwrap();
    let store = Store::new(lib.path(), &policy).unwrap();
    let root = lib.path().join("engines/strata/0.1.77-cuda13");
    fs::create_dir_all(&root).unwrap();
    let exe = external.path().join("strata-q4-lite.exe");
    let meta = external.path().join("engine-component.json");
    let row = json!({
        "engine": "strata", "version": "0.1.77", "backend": "cuda13",
        "mode": "referenced", "server_exe": exe, "manifest": false,
        "imported_from": external.path(), "bin_dir": external.path()
    });
    let record = serde_json::to_vec(&row).unwrap();
    fs::write(root.join("engine.json"), &record).unwrap();
    for path in [&exe, &meta] {
        fs::write(path, b"synthetic").unwrap();
        #[cfg(target_os = "linux")]
        File::options().write(true).open(path).unwrap()
            .set_times(fs::FileTimes::new().set_accessed(std::time::UNIX_EPOCH)).unwrap();
    }
    assert_eq!(store.open(&root).unwrap_err().kind(), io::ErrorKind::PermissionDenied);
    let inventory = store.inventory().unwrap();
    assert!(inventory.rows.is_empty());
    assert_eq!(inventory.rejected.len(), 1);
    assert_eq!(inventory.blocked.len(), 1);
    let err = policy.select_path(&store, &root, None).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("selection blocked"), "{err}");
    assert!(err.to_string().contains("external Strata registration is preserved"), "{err}");
    assert!(policy.select(&store, &asset.key, None).is_err());
    assert_eq!(fs::read(root.join("engine.json")).unwrap(), record);
    assert_eq!(store.state(&asset.key.track).unwrap(), Default::default());
    assert_eq!(transport.0.load(Ordering::SeqCst), 0);
    #[cfg(target_os = "linux")]
    for path in [&exe, &meta] {
        assert_eq!(fs::metadata(path).unwrap().accessed().unwrap(), std::time::UNIX_EPOCH);
    }
}


struct LocalImportHost;
impl PackageHost for LocalImportHost {
    fn authorize_release(&self, _: &Asset, _: &Candidate) -> Result<()> {
        Ok(())
    }
    fn authorize_import(&self, _: &Candidate) -> Result<()> {
        Ok(())
    }
    fn recheck(&self, _: &Installed) -> Result<()> {
        Ok(())
    }
    fn control_support(&self, _: &Installed, _: &Installed) -> Result<Option<String>> {
        Ok(None)
    }
    fn smoke(&self, _: &Activation) -> Result<()> {
        Ok(())
    }
}

struct TestStorePolicy<'p, 'h> {
    policy: &'p SignedPackagePolicy<'h>,
}
impl Policy for TestStorePolicy<'_, '_> {
    fn authorize_import(&self, candidate: &Candidate) -> Result<()> {
        self.policy.authorize_import(candidate)
    }
    fn authorize(&self, _: &Asset, _: &Candidate) -> Result<()> {
        Ok(())
    }
    fn recheck(&self, package: &Installed) -> Result<()> {
        self.policy.recheck(package)
    }
    fn control_support(&self, package: &Installed, control: &Installed) -> Result<Option<String>> {
        self.policy.control_support(package, control)
    }
    fn smoke(&self, selection: &Activation) -> Result<()> {
        self.policy.smoke(selection)
    }
}

fn local_control(store: &Store<'_>, root: &Path, version: &str) -> Installed {
    let files = ["BUNDLE.json", "strata.py", "serve/server.py", "python/python.exe"]
        .map(|path| {
            let bytes = serde_json::to_vec(
                &json!({"component": "strata-control", "version": version}),
            )
            .unwrap();
            let target = root.join(path);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::write(&target, &bytes).unwrap();
            FileEntry {
                path: path.into(),
                bytes: bytes.len() as u64,
                sha256: hex::encode(Sha256::digest(&bytes)),
            }
        });
    let sha = hex::encode(Sha256::digest(serde_json::to_vec(&files).unwrap()));
    let key = Key {
        track: Track {
            kind: Kind::Control,
            platform: Some("windows-x86_64".into()),
            backends: vec![],
            variant: String::new(),
        },
        version: version.into(),
        build_id: sha.clone(),
        fingerprint: sha,
    };
    let asset = Asset {
        key: key.clone(),
        source: Producer {
            tag: "v1.0.0".into(),
            name: "fixture.tar.gz".into(),
            url: "synthetic".into(),
            size: 4,
            sha256: key.fingerprint.clone(),
        },
        min_runtime: None,
        feed: Feed::Main,
        release: "v1.0.0".into(),
        sequence: 1,
        feed_sha256: hex::encode(Sha256::digest(b"feed")),
        archs: vec![],
    };
    store.install_control(&asset, root, &files).unwrap()
}

fn local_candidate(root: &Path, version: &str, build: &str) -> Candidate {
    fs::create_dir_all(root).unwrap();
    let bytes = b"synthetic";
    let file = root.join("strata.exe");
    fs::write(&file, bytes).unwrap();
    let sha = crate::download::sha256_file(&file).unwrap();
    let manifest = json!({
        "schema_version": 2,
        "id": "strata-engine",
        "name": "strata-engine",
        "shape": "",
        "build_id": build,
        "backend": "cuda",
        "variant": "cuda13",
        "archs": ["sm_89"],
        "platform": "windows-x86_64",
        "version": version,
        "entrypoint": "strata.exe",
        "features": ["strata_on_main"],
        "files": [{"path": "strata.exe", "bytes": bytes.len(), "sha256": sha}]
    });
    fs::write(
        root.join("engine-component.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    crate::strata::packages::inspect(root, "windows-x86_64").unwrap()
}

fn blocked_record(
    root: &Path,
    external: &Path,
    version: &str,
    backend: &str,
) -> (Vec<u8>, PathBuf, PathBuf) {
    fs::create_dir_all(root).unwrap();
    fs::create_dir_all(external).unwrap();
    let exe = external.join("strata.exe");
    let meta = external.join("engine-component.json");
    fs::write(&exe, b"external executable sentinel").unwrap();
    fs::write(&meta, b"external manifest sentinel").unwrap();
    #[cfg(target_os = "linux")]
    for path in [&exe, &meta] {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_accessed(std::time::UNIX_EPOCH))
            .unwrap();
    }
    let record = serde_json::to_vec_pretty(&json!({
        "engine": "strata",
        "version": version,
        "backend": backend,
        "mode": "referenced",
        "server_exe": exe.to_string_lossy().replace('\\', "/"),
        "manifest": false,
        "imported_from": external.to_string_lossy().replace('\\', "/"),
        "bin_dir": external.to_string_lossy().replace('\\', "/")
    }))
    .unwrap();
    fs::write(root.join("engine.json"), &record).unwrap();
    (record, exe, meta)
}

fn assert_external_unread(exe: &Path, meta: &Path) {
    #[cfg(target_os = "linux")]
    for path in [exe, meta] {
        assert_eq!(
            fs::metadata(path).unwrap().accessed().unwrap(),
            std::time::UNIX_EPOCH
        );
    }
    assert_eq!(fs::metadata(exe).unwrap().len(), 28);
    assert_eq!(fs::metadata(meta).unwrap().len(), 26);
}

#[test]
fn mixed_same_identity_blocked_reference_never_downgrades_to_in_library_package() {
    let lib = tempdir().unwrap();
    let external = tempdir().unwrap();
    let source = tempdir().unwrap();
    let (updater, transport, _, _) = fixture(lib.path());
    let manifest = updater.trusted_manifest().unwrap();
    let host = LocalImportHost;
    let policy = SignedPackagePolicy::new(&manifest, 0, &host).unwrap();
    let wrapped = TestStorePolicy { policy: &policy };
    let store = Store::new(lib.path(), &wrapped).unwrap();
    let candidate = local_candidate(source.path(), "0.1.77", "local-build");
    let installed = policy.import_third_party(&store, &candidate).unwrap();
    let control_source = tempdir().unwrap();
    let control = local_control(&store, control_source.path(), "0.1.77");
    let blocked_root = lib
        .path()
        .join("engines")
        .join("strata")
        .join("0.1.77-cuda13");
    let expected_root: std::path::PathBuf = blocked_root.components().collect();
    let (record, exe, meta) = blocked_record(&blocked_root, external.path(), "0.1.77", "cuda13");

    let inventory = store.inventory().unwrap();
    assert_eq!(inventory.rows.len(), 2);
    assert!(inventory.rows.iter().any(|r| r.root == installed.root));
    assert!(inventory.rows.iter().any(|r| r.key == control.key));
    assert_eq!(inventory.blocked.len(), 1);
    assert_eq!(inventory.blocked[0].root, blocked_root);
    assert_eq!(inventory.blocked[0].root, expected_root);
    assert_eq!(inventory.blocked[0].version.as_deref(), Some("0.1.77"));
    assert_eq!(inventory.blocked[0].backend.as_deref(), Some("cuda13"));
    assert_eq!(inventory.rejected.len(), 1);

    // Same version/backend blocked path must report permission, not "not installed",
    // and must not fall back to the installed in-library row.
    let err = policy.select_path(&store, &blocked_root, None).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("selection blocked"), "{err}");
    assert!(err
        .to_string()
        .contains("external Strata registration is preserved"), "{err}");
    assert!(err.to_string().contains(&expected_root.display().to_string()), "{err}");
    assert_eq!(store.state(&installed.key.track).unwrap(), Default::default());

    // A different root with the same leaf name is not treated as the blocked registration.
    let wrong_root = lib
        .path()
        .join("engines")
        .join("strata")
        .join("other")
        .join("0.1.77-cuda13");
    assert_eq!(
        inventory.choose(None, Some(&wrong_root), None).unwrap(),
        Choice::Missing
    );

    // A mixed legacy selector matching both candidates must also refuse rather than downgrade.
    let err = inventory
        .choose(None, None, Some(("0.1.77", "cuda13")))
        .unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("selection blocked"), "{err}");

    // Explicit exact in-library key and explicit in-library path remain selectable.
    let state = policy
        .select(&store, &installed.key, Some(&control))
        .unwrap();
    assert_eq!(
        state.active.as_ref().map(|a| a.package.root.clone()),
        Some(installed.root.clone())
    );
    let state = policy
        .select_path(&store, &installed.root, Some(&control))
        .unwrap();
    assert_eq!(
        state.active.as_ref().map(|a| a.package.root.clone()),
        Some(installed.root.clone())
    );

    assert_eq!(fs::read(blocked_root.join("engine.json")).unwrap(), record);
    assert_external_unread(&exe, &meta);
    assert_eq!(transport.0.load(Ordering::SeqCst), 0);
}

#[test]
fn unrelated_blocked_reference_does_not_block_in_library_selection() {
    let lib = tempdir().unwrap();
    let external = tempdir().unwrap();
    let source = tempdir().unwrap();
    let (updater, transport, _, _) = fixture(lib.path());
    let manifest = updater.trusted_manifest().unwrap();
    let host = LocalImportHost;
    let policy = SignedPackagePolicy::new(&manifest, 0, &host).unwrap();
    let wrapped = TestStorePolicy { policy: &policy };
    let store = Store::new(lib.path(), &wrapped).unwrap();
    let candidate = local_candidate(source.path(), "0.1.77", "local-build");
    let installed = policy.import_third_party(&store, &candidate).unwrap();
    let control_source = tempdir().unwrap();
    let control = local_control(&store, control_source.path(), "0.1.77");
    let blocked_root = lib.path().join("engines/strata/0.1.83-cuda13");
    let (record, exe, meta) = blocked_record(&blocked_root, external.path(), "0.1.83", "cuda13");

    let inventory = store.inventory().unwrap();
    assert_eq!(inventory.rows.len(), 2);
    assert!(inventory.rows.iter().any(|r| r.root == installed.root));
    assert!(inventory.rows.iter().any(|r| r.key == control.key));
    assert_eq!(inventory.blocked.len(), 1);
    assert_eq!(inventory.rejected.len(), 1);

    // The unrelated blocked version must not block a legacy selector for the installed row.
    match inventory
        .choose(None, None, Some(("0.1.77", "cuda13")))
        .unwrap()
    {
        Choice::Selected(row) => assert_eq!(row.root, installed.root),
        other => panic!("unexpected choice: {other:?}"),
    }

    // Exact key and explicit path for the in-library package stay selectable.
    let state = policy
        .select(&store, &installed.key, Some(&control))
        .unwrap();
    assert_eq!(
        state.active.as_ref().map(|a| a.package.root.clone()),
        Some(installed.root.clone())
    );
    let state = policy
        .select_path(&store, &installed.root, Some(&control))
        .unwrap();
    assert_eq!(
        state.active.as_ref().map(|a| a.package.root.clone()),
        Some(installed.root.clone())
    );

    // Selecting the blocked root itself still reports the explicit permission limitation.
    let err = policy.select_path(&store, &blocked_root, None).unwrap_err();
    assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    assert!(err.to_string().contains("selection blocked"), "{err}");
    assert_eq!(fs::read(blocked_root.join("engine.json")).unwrap(), record);
    assert_external_unread(&exe, &meta);
    assert_eq!(transport.0.load(Ordering::SeqCst), 0);
}


#[derive(Clone)]
struct SyntheticEntry {
    version: String,
    tag: String,
    name: String,
    size: u64,
    sha256: String,
}

struct SyntheticLibrary {
    lib: tempfile::TempDir,
    _sources: [tempfile::TempDir; 2],
    entries: Vec<SyntheticEntry>,
    installed: [Installed; 2],
    track: Track,
}

fn fixture_trusted_manifest() -> crate::engine_manifest::TrustedManifest {
    let public = include_str!("../../../tests/fixtures/engine-manifest/keys/test-key-a.pub");
    Trust::with_keys(&[public.lines().nth(1).unwrap()])
        .accept_trusted(
            include_bytes!("../../../tests/fixtures/engine-manifest/engine-manifest.json"),
            include_str!("../../../tests/fixtures/engine-manifest/engine-manifest.json.minisig"),
        )
        .unwrap()
}

fn synthetic_doc(expires_at: Option<&str>, entries: &[SyntheticEntry]) -> Doc {
    let versions: Vec<_> = entries
        .iter()
        .map(|entry| {
            json!({
                "version": entry.version,
                "release": entry.tag,
                "assets": [{
                    "name": entry.name,
                    "size": entry.size,
                    "sha256": entry.sha256,
                }]
            })
        })
        .collect();
    serde_json::from_value(json!({
        "schema": 1,
        "sequence": 7,
        "generated_at": "2026-02-01T00:00:00Z",
        "expires_at": expires_at,
        "next_keys": [],
        "engines": {"strata": {"versions": versions}}
    }))
    .unwrap()
}

fn synthetic_drafter(source: &Path, version: &str, tag: &str, bytes: &[u8]) -> (Asset, Candidate) {
    fs::create_dir_all(source).unwrap();
    let name = "synthetic.pack";
    fs::write(source.join(name), bytes).unwrap();
    let sha = hex::encode(Sha256::digest(bytes));
    let key = Key {
        track: Track {
            kind: Kind::Drafter {
                name: name.into(),
                base: "synthetic".into(),
            },
            platform: None,
            backends: vec!["cuda".into()],
            variant: String::new(),
        },
        version: version.into(),
        build_id: format!("build-{version}"),
        fingerprint: sha.clone(),
    };
    let asset = Asset {
        key,
        source: Producer {
            tag: tag.into(),
            name: name.into(),
            url: "synthetic".into(),
            size: bytes.len() as u64,
            sha256: sha,
        },
        min_runtime: None,
        feed: Feed::Main,
        release: tag.into(),
        sequence: 1,
        feed_sha256: hex::encode(Sha256::digest(b"feed")),
        archs: vec![],
    };
    let candidate = crate::strata::packages::inspect_drafter(source, &asset).unwrap();
    (asset, candidate)
}

fn synthetic_host(library: &Path, doc: Doc, accepted_sequence: u64) -> VerifiedPackageHost {
    let sequence = doc.sequence;
    VerifiedPackageHost {
        library: library.to_path_buf(),
        manifest: Some(ManifestState {
            doc,
            sequence,
            accepted_sequence,
        }),
    }
}

struct SyntheticPolicy<'a>(&'a VerifiedPackageHost);

impl Policy for SyntheticPolicy<'_> {
    fn authorize_import(&self, _: &Candidate) -> Result<()> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "synthetic policy refuses local imports",
        ))
    }
    fn authorize(&self, asset: &Asset, candidate: &Candidate) -> Result<()> {
        self.0.authorize_release(asset, candidate)
    }
    fn recheck(&self, package: &Installed) -> Result<()> {
        self.0.recheck(package)
    }
    fn control_support(&self, package: &Installed, control: &Installed) -> Result<Option<String>> {
        self.0.control_support(package, control)
    }
    fn smoke(&self, selection: &Activation) -> Result<()> {
        self.0.smoke(selection)
    }
}

fn install_synthetic(host: &VerifiedPackageHost, asset: Asset, candidate: Candidate) -> Installed {
    let policy = SyntheticPolicy(host);
    let store = Store::new(host.library(), &policy).unwrap();
    let files = super::canonical_files(candidate.files()).unwrap();
    let record = VerificationRecord {
        schema: RECORD_SCHEMA,
        key: asset.key.clone(),
        asset: asset.clone(),
        archive_name: asset.source.name.clone(),
        archive_size: asset.source.size,
        archive_sha256: asset.source.sha256.clone(),
        manifest_sequence: host.current_manifest().unwrap().sequence,
        files,
    };
    persist_record(host, &record).unwrap();
    store.install(&asset, &candidate).unwrap()
}

fn setup_synthetic_library() -> SyntheticLibrary {
    let lib = tempdir().unwrap();
    let source_a = tempdir().unwrap();
    let source_b = tempdir().unwrap();
    let (asset_a, candidate_a) =
        synthetic_drafter(source_a.path(), "1", "v1.0.0", b"drafter one");
    let (asset_b, candidate_b) =
        synthetic_drafter(source_b.path(), "2", "v2.0.0", b"drafter two");
    let entries = vec![
        SyntheticEntry {
            version: asset_a.key.version.clone(),
            tag: asset_a.source.tag.clone(),
            name: asset_a.source.name.clone(),
            size: asset_a.source.size,
            sha256: asset_a.source.sha256.clone(),
        },
        SyntheticEntry {
            version: asset_b.key.version.clone(),
            tag: asset_b.source.tag.clone(),
            name: asset_b.source.name.clone(),
            size: asset_b.source.size,
            sha256: asset_b.source.sha256.clone(),
        },
    ];
    let valid_host = synthetic_host(
        lib.path(),
        synthetic_doc(Some("2099-01-01T00:00:00Z"), &entries),
        0,
    );
    let installed_a = install_synthetic(&valid_host, asset_a, candidate_a);
    let installed_b = install_synthetic(&valid_host, asset_b, candidate_b);
    let track = installed_a.key.track.clone();
    assert_eq!(track, installed_b.key.track);
    SyntheticLibrary {
        lib,
        _sources: [source_a, source_b],
        entries,
        installed: [installed_a, installed_b],
        track,
    }
}

fn active_pointer_bytes(library: &Path) -> Vec<u8> {
    let dir = library.join(".strata-active");
    let mut paths: Vec<PathBuf> = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    assert_eq!(paths.len(), 1);
    fs::read(&paths[0]).unwrap()
}

fn activate_saved_selection(synthetic: &SyntheticLibrary) -> (State, Vec<u8>) {
    let trusted = fixture_trusted_manifest();
    let host = synthetic_host(
        synthetic.lib.path(),
        synthetic_doc(Some("2099-01-01T00:00:00Z"), &synthetic.entries),
        0,
    );
    let policy = SignedPackagePolicy::new(&trusted, 0, &host).unwrap();
    let store = Store::new(synthetic.lib.path(), &policy).unwrap();
    let first = policy
        .select_path(&store, &synthetic.installed[0].root, None)
        .unwrap();
    assert_eq!(first.generation, 1);
    assert_eq!(
        first.active.as_ref().map(|a| a.package.root.clone()),
        Some(synthetic.installed[0].root.clone())
    );
    let second = policy
        .select(&store, &synthetic.installed[1].key, None)
        .unwrap();
    assert_eq!(second.generation, 2);
    assert_eq!(
        second.active.as_ref().map(|a| a.package.root.clone()),
        Some(synthetic.installed[1].root.clone())
    );
    assert_eq!(
        second.previous.as_ref().map(|a| a.package.root.clone()),
        Some(synthetic.installed[0].root.clone())
    );
    assert_eq!(
        store.active(&synthetic.track).unwrap(),
        Some(second.active.clone().unwrap())
    );
    let pointer = active_pointer_bytes(synthetic.lib.path());
    (second, pointer)
}

#[test]
fn synthetic_valid_manifest_reopens_and_selects_saved_library() {
    let synthetic = setup_synthetic_library();
    let (saved, pointer) = activate_saved_selection(&synthetic);
    let trusted = fixture_trusted_manifest();
    let host = synthetic_host(
        synthetic.lib.path(),
        synthetic_doc(Some("2099-01-01T00:00:00Z"), &synthetic.entries),
        0,
    );
    let policy = SignedPackagePolicy::new(&trusted, 0, &host).unwrap();
    let store = Store::new(synthetic.lib.path(), &policy).unwrap();
    assert_eq!(store.open(&synthetic.installed[1].root).unwrap().key, synthetic.installed[1].key);
    let inventory = store.inventory().unwrap();
    assert_eq!(inventory.rows.len(), 2);
    assert!(inventory.rejected.is_empty());
    assert_eq!(store.state(&synthetic.track).unwrap(), saved);
    assert_eq!(store.active(&synthetic.track).unwrap(), saved.active);
    assert_eq!(active_pointer_bytes(synthetic.lib.path()), pointer);
}

#[test]
fn expired_manifest_rejects_reopen_and_selection_without_changing_saved_state() {
    let synthetic = setup_synthetic_library();
    let (saved, pointer) = activate_saved_selection(&synthetic);
    let trusted = fixture_trusted_manifest();
    let expired_host = synthetic_host(
        synthetic.lib.path(),
        synthetic_doc(Some("2020-01-01T00:00:00Z"), &synthetic.entries),
        0,
    );
    let expired_policy = SignedPackagePolicy::new(&trusted, 0, &expired_host).unwrap();
    let expired_store = Store::new(synthetic.lib.path(), &expired_policy).unwrap();

    let err = expired_store.open(&synthetic.installed[1].root).unwrap_err();
    assert!(err.to_string().contains("expired"), "{err}");
    let inventory = expired_store.inventory().unwrap();
    assert!(inventory.rows.is_empty());
    assert_eq!(inventory.rejected.len(), 2);
    assert!(inventory
        .rejected
        .iter()
        .all(|(_, reason)| reason.contains("expired")));
    assert!(expired_policy
        .select(&expired_store, &synthetic.installed[0].key, None)
        .is_err());
    assert!(expired_policy
        .select_path(&expired_store, &synthetic.installed[1].root, None)
        .is_err());
    let err = expired_store.active(&synthetic.track).unwrap_err();
    assert!(err.to_string().contains("expired"), "{err}");

    assert_eq!(expired_store.state(&synthetic.track).unwrap(), saved);
    assert_eq!(active_pointer_bytes(synthetic.lib.path()), pointer);
}

#[test]
fn watermark_ahead_rejects_reopen_and_selection_without_changing_saved_state() {
    let synthetic = setup_synthetic_library();
    let (saved, pointer) = activate_saved_selection(&synthetic);
    let cache = synthetic.lib.path().join("cache").join("engines");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("manifest-trust.json"), br#"{"sequence":8}"#).unwrap();

    let trusted = fixture_trusted_manifest();
    let host = synthetic_host(
        synthetic.lib.path(),
        synthetic_doc(Some("2099-01-01T00:00:00Z"), &synthetic.entries),
        0,
    );
    let policy = SignedPackagePolicy::new(&trusted, 0, &host).unwrap();
    let store = Store::new(synthetic.lib.path(), &policy).unwrap();

    let err = store.open(&synthetic.installed[0].root).unwrap_err();
    assert!(err.to_string().contains("newer engine manifest"), "{err}");
    let inventory = store.inventory().unwrap();
    assert!(inventory.rows.is_empty());
    assert_eq!(inventory.rejected.len(), 2);
    assert!(inventory
        .rejected
        .iter()
        .all(|(_, reason)| reason.contains("newer engine manifest")));
    assert!(policy
        .select(&store, &synthetic.installed[0].key, None)
        .is_err());
    assert!(policy
        .select_path(&store, &synthetic.installed[1].root, None)
        .is_err());
    let err = store.active(&synthetic.track).unwrap_err();
    assert!(err.to_string().contains("newer engine manifest"), "{err}");

    assert_eq!(store.state(&synthetic.track).unwrap(), saved);
    assert_eq!(active_pointer_bytes(synthetic.lib.path()), pointer);
}


#[test]
fn manifest_freshness_boundaries_match_install_rules_with_controlled_time() {
    let dir = tempdir().unwrap();
    let library = crate::Library::new(dir.path());
    let doc = synthetic_doc(Some("2030-01-01T00:00:00Z"), &[]);
    let expiry = crate::build_manifest::parse_rfc3339_utc("2030-01-01T00:00:00Z").unwrap();
    assert_eq!(
        manifest_freshness_at(&library, &doc, doc.sequence, expiry).unwrap(),
        0
    );
    let err = manifest_freshness_at(&library, &doc, doc.sequence, expiry + 1).unwrap_err();
    assert!(err.to_string().contains("expired"), "{err}");

    let cache = dir.path().join("cache").join("engines");
    fs::create_dir_all(&cache).unwrap();
    fs::write(
        cache.join("manifest-trust.json"),
        format!(r#"{{"sequence":{}}}"#, doc.sequence + 1),
    )
    .unwrap();
    let err = manifest_freshness_at(&library, &doc, doc.sequence, expiry).unwrap_err();
    assert!(err.to_string().contains("newer engine manifest"), "{err}");
    assert_eq!(
        manifest_freshness_at(&library, &doc, doc.sequence + 1, expiry).unwrap(),
        doc.sequence + 1
    );
}
