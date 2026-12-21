use super::*;
use crate::{
    download::{DownloadRequest, Downloader},
    engine_manifest::Trust,
    strata::packages::{catalog, Choice, Feed, Policy, Producer, State, Track},
    Library,
};
use plinth_runtime::budget::{Budget, Deleted};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    io::Write as _,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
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
        budget: None,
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

struct SyntheticArchivePackage {
    asset: Asset,
    target: TargetFile,
    archive: Vec<u8>,
    unpacked_bytes: u64,
    entry: SyntheticEntry,
}

fn synthetic_archive_package(
    payload: &[u8],
    version: &str,
    build: &str,
    tag: &str,
) -> SyntheticArchivePackage {
    let source = tempdir().unwrap();
    let root = source.path().join("root");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("strata.exe"), payload).unwrap();
    let exe_sha = crate::download::sha256_file(&root.join("strata.exe")).unwrap();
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
        "files": [{"path": "strata.exe", "bytes": payload.len(), "sha256": exe_sha}]
    });
    fs::write(
        root.join("engine-component.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let candidate = crate::strata::packages::inspect(&root, "windows-x86_64").unwrap();
    let unpacked_bytes: u64 = candidate.files().iter().map(|file| file.bytes).sum();
    let name = format!("strata-engine-{version}-windows-x86_64-cuda-cuda13.zip");
    let archive_path = source.path().join(&name);
    {
        let mut writer = zip::ZipWriter::new(File::create(&archive_path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for file in candidate.files() {
            writer.start_file(&file.path, options).unwrap();
            writer
                .write_all(&fs::read(root.join(&file.path)).unwrap())
                .unwrap();
        }
        writer.finish().unwrap();
    }
    let archive = fs::read(&archive_path).unwrap();
    let archive_sha = hex::encode(Sha256::digest(&archive));
    let source = Producer {
        tag: tag.into(),
        name: name.clone(),
        url: format!(
            "https://github.com/Niko1221/Strata/releases/download/{tag}/{name}"
        ),
        size: archive.len() as u64,
        sha256: archive_sha.clone(),
    };
    let asset = Asset {
        key: candidate.key().clone(),
        source,
        min_runtime: None,
        feed: Feed::Main,
        release: tag.into(),
        sequence: 1,
        feed_sha256: hex::encode(Sha256::digest(b"feed")),
        archs: vec!["sm_89".into()],
    };
    let target = TargetFile {
        name: name.clone(),
        url: asset.source.url.clone(),
        size: asset.source.size,
        sha256: Some(archive_sha.clone()),
        trust: ChecksumTrust::SignedManifest,
    };
    let entry = SyntheticEntry {
        version: version.into(),
        tag: tag.into(),
        name,
        size: asset.source.size,
        sha256: archive_sha,
    };
    SyntheticArchivePackage {
        asset,
        target,
        archive,
        unpacked_bytes,
        entry,
    }
}

fn synthetic_control_archive_package(
    payload: &[u8],
    version: &str,
    tag: &str,
) -> SyntheticArchivePackage {
    let source = tempdir().unwrap();
    let root = source.path().join("control");
    let bundle = serde_json::to_vec(&json!({
        "component": "strata-control",
        "version": version,
        "platform": "windows-x86_64"
    }))
    .unwrap();
    let entries: Vec<(&str, Vec<u8>)> = vec![
        ("BUNDLE.json", bundle),
        ("strata.py", b"print('synthetic')".to_vec()),
        ("serve/server.py", b"synthetic".to_vec()),
        ("python/python.exe", payload.to_vec()),
    ];
    let mut files = Vec::new();
    for (path, bytes) in &entries {
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&target, bytes).unwrap();
        files.push(FileEntry {
            path: (*path).into(),
            bytes: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(bytes)),
        });
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let unpacked_bytes: u64 = files.iter().map(|file| file.bytes).sum();
    let digest = hex::encode(Sha256::digest(serde_json::to_vec(&files).unwrap()));
    let key = Key {
        track: Track {
            kind: Kind::Control,
            platform: Some("windows-x86_64".into()),
            backends: vec![],
            variant: String::new(),
        },
        version: version.into(),
        build_id: digest.clone(),
        fingerprint: digest,
    };
    let name = format!("strata-control-{version}.zip");
    let archive_path = source.path().join(&name);
    {
        let mut writer = zip::ZipWriter::new(File::create(&archive_path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for (path, bytes) in &entries {
            writer.start_file(*path, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    let archive = fs::read(&archive_path).unwrap();
    let archive_sha = hex::encode(Sha256::digest(&archive));
    let source = Producer {
        tag: tag.into(),
        name: name.clone(),
        url: format!(
            "https://github.com/Niko1221/Strata/releases/download/{tag}/{name}"
        ),
        size: archive.len() as u64,
        sha256: archive_sha.clone(),
    };
    let asset = Asset {
        key,
        source,
        min_runtime: None,
        feed: Feed::Main,
        release: tag.into(),
        sequence: 1,
        feed_sha256: hex::encode(Sha256::digest(b"feed")),
        archs: vec![],
    };
    let target = TargetFile {
        name: name.clone(),
        url: asset.source.url.clone(),
        size: asset.source.size,
        sha256: Some(archive_sha.clone()),
        trust: ChecksumTrust::SignedManifest,
    };
    let entry = SyntheticEntry {
        version: version.into(),
        tag: tag.into(),
        name,
        size: asset.source.size,
        sha256: archive_sha,
    };
    SyntheticArchivePackage {
        asset,
        target,
        archive,
        unpacked_bytes,
        entry,
    }
}

struct ArchiveDownloader {
    bytes: Vec<u8>,
    budget: Option<Budget>,
    calls: AtomicUsize,
    cancel_after_download: Option<Arc<AtomicBool>>,
}

impl Downloader for ArchiveDownloader {
    fn download(&self, req: &DownloadRequest, _: &dyn Progress) -> crate::Result<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let len = self.bytes.len() as u64;
        if let Some(budget) = &self.budget {
            let tally = budget.begin("download verified Strata archive", len)?;
            fs::write(&req.dest, &self.bytes).map_err(|source| crate::Error::Io {
                path: req.dest.clone(),
                source,
            })?;
            tally.charge_path(&req.dest, len)?;
            tally.wrote(len)?;
            tally.finish()?;
        } else {
            fs::write(&req.dest, &self.bytes).map_err(|source| crate::Error::Io {
                path: req.dest.clone(),
                source,
            })?;
        }
        if let Some(cancel) = &self.cancel_after_download {
            cancel.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

fn install_archive_package(
    library: &Path,
    doc: &Doc,
    package: &SyntheticArchivePackage,
    budget: Option<Budget>,
    sink: &dyn Progress,
    charge_download: bool,
) -> (Result<Installed>, Arc<ArchiveDownloader>) {
    install_archive_package_with_cancel(
        library,
        doc,
        package,
        budget,
        sink,
        charge_download,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn install_archive_package_with_cancel(
    library: &Path,
    doc: &Doc,
    package: &SyntheticArchivePackage,
    budget: Option<Budget>,
    sink: &dyn Progress,
    charge_download: bool,
    cancel_after_download: Option<Arc<AtomicBool>>,
) -> (Result<Installed>, Arc<ArchiveDownloader>) {
    let downloader = Arc::new(ArchiveDownloader {
        bytes: package.archive.clone(),
        budget: if charge_download { budget.clone() } else { None },
        calls: AtomicUsize::new(0),
        cancel_after_download,
    });
    let updater = Updater::new(Library::new(library), &[], None)
        .unwrap()
        .with_downloader(downloader.clone())
        .with_budget(budget.clone());
    let host = synthetic_host(library, doc.clone(), 0).with_budget(budget.clone());
    let policy = SignedPackagePolicy::for_test_doc(doc.clone(), 0, &host).unwrap();
    let store = Store::new(library, &policy).unwrap();
    let result = install_verified_prepared(
        &updater,
        &host,
        &policy,
        &store,
        &package.asset,
        &package.target,
        sink,
        budget,
    );
    (result, downloader)
}

fn no_proof_or_stage_leftovers(library: &Path) {
    for entry in fs::read_dir(library).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().to_string();
        assert!(
            !name.starts_with(".strata-package-")
                && !name.starts_with(".strata-archive-proof-"),
            "unexpected staging leftover: {name}"
        );
    }
}

#[test]
fn budget_peak_counts_retained_archive_and_verification_unpack() {
    for charge_download in [true, false] {
        let synthetic = setup_synthetic_library();
        let (_, pointer) = activate_saved_selection(&synthetic);
        let library = synthetic.lib.path();
        let package = synthetic_archive_package(
            b"budget peak engine payload",
            "0.1.77",
            "build-peak",
            "v0.2.30",
        );
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let archive_bytes = package.asset.source.size;
        let unpacked_bytes = package.unpacked_bytes;
        let peak = archive_bytes + 2 * unpacked_bytes;

        let exact = Budget::new(library, peak);
        let (result, downloader) =
            install_archive_package(library, &doc, &package, Some(exact.clone()), &NoProgress, charge_download);
        let installed = result.unwrap();
        assert_eq!(installed.key, package.asset.key);
        assert_eq!(downloader.calls.load(Ordering::SeqCst), 1);
        assert_eq!(exact.used().unwrap(), archive_bytes + unpacked_bytes);
        assert_eq!(active_pointer_bytes(library), pointer);
        assert!(library
            .join(".strata-verified-archives")
            .join(package.asset.key.directory())
            .join(&package.asset.source.name)
            .is_file());
        assert!(library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()))
            .is_file());
        no_proof_or_stage_leftovers(library);

        let synthetic = setup_synthetic_library();
        let (_, pointer) = activate_saved_selection(&synthetic);
        let library = synthetic.lib.path();
        let package = synthetic_archive_package(
            b"budget peak engine payload",
            "0.1.77",
            "build-peak",
            "v0.2.30",
        );
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let insufficient = Budget::new(library, peak - 1);
        let (result, _) =
            install_archive_package(library, &doc, &package, Some(insufficient.clone()), &NoProgress, charge_download);
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Disk budget"), "{error}");
        assert_eq!(insufficient.used().unwrap(), 0);
        assert_eq!(active_pointer_bytes(library), pointer);
        assert!(!library.join("engines/strata").join(package.asset.key.directory()).exists());
        assert!(!library
            .join(".strata-verified-archives")
            .join(package.asset.key.directory())
            .exists());
        assert!(!library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()))
            .exists());
        no_proof_or_stage_leftovers(library);
    }
}

struct ExternalUseOnProgress {
    budget: Budget,
    fired: AtomicBool,
}

impl Progress for ExternalUseOnProgress {
    fn event(&self, _: crate::adapter::ProgressEvent) {
        if self.fired.swap(true, Ordering::SeqCst) {
            return;
        }
        let path = self.budget.ledger_path();
        let mut ledger: serde_json::Value =
            serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        ledger["used_bytes"] = json!(self.budget.limit() + 1);
        fs::write(path, serde_json::to_vec(&ledger).unwrap()).unwrap();
    }
}

#[test]
fn budget_overflow_fails_install_and_preserves_old_selection() {
    let synthetic = setup_synthetic_library();
    let (_, pointer) = activate_saved_selection(&synthetic);
    let library = synthetic.lib.path();
    let payload = vec![7u8; 2_500_000];
    let package = synthetic_archive_package(&payload, "0.1.77", "build-overflow", "v0.2.30");
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let limit = package.asset.source.size + 2 * package.unpacked_bytes;
    let budget = Budget::new(library, limit);
    let sink = ExternalUseOnProgress {
        budget: budget.clone(),
        fired: AtomicBool::new(false),
    };
    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget),
        &sink,
        true,
    );
    let error = result.unwrap_err();
    assert!(error.to_string().contains("Disk budget"), "{error}");
    assert_eq!(active_pointer_bytes(library), pointer);
    assert!(!library.join("engines/strata").join(package.asset.key.directory()).exists());
    assert!(!library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .exists());
    assert!(!library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()))
        .exists());
    no_proof_or_stage_leftovers(library);
}

#[test]
fn selection_recheck_enforces_verification_unpack_budget_without_changing_old_selection() {
    let library = tempdir().unwrap();
    let lib = library.path();
    let first = synthetic_control_archive_package(b"small payload", "0.1.77", "v0.2.30");
    let second = synthetic_control_archive_package(&vec![3u8; 4096], "0.1.78", "v0.2.30");
    assert!(first.unpacked_bytes < second.unpacked_bytes);
    let entries = vec![first.entry.clone(), second.entry.clone()];
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &entries);
    let (installed_first, _) = install_archive_package(lib, &doc, &first, None, &NoProgress, false);
    let first_installed = installed_first.unwrap();
    let (installed_second, _) = install_archive_package(lib, &doc, &second, None, &NoProgress, false);
    let second_installed = installed_second.unwrap();

    let host = synthetic_host(lib, doc.clone(), 0);
    let policy = SignedPackagePolicy::for_test_doc(doc.clone(), 0, &host).unwrap();
    let store = Store::new(lib, &policy).unwrap();
    let saved = policy
        .select(&store, &first_installed.key, None)
        .unwrap();
    assert_eq!(
        saved.active.as_ref().map(|a| a.package.root.clone()),
        Some(first_installed.root.clone())
    );
    let pointer = active_pointer_bytes(lib);

    let low_budget = Budget::new(lib, second.unpacked_bytes - 1);
    let low_host = synthetic_host(lib, doc.clone(), 0).with_budget(Some(low_budget.clone()));
    let low_policy = SignedPackagePolicy::for_test_doc(doc.clone(), 0, &low_host).unwrap();
    let low_store = Store::new(lib, &low_policy).unwrap();
    let inventory = low_store.inventory().unwrap();
    assert_eq!(inventory.rows.len(), 1);
    assert!(inventory
        .rejected
        .iter()
        .any(|(_, reason)| reason.contains("Disk budget")));
    assert!(low_policy
        .select(&low_store, &second_installed.key, None)
        .is_err());
    assert_eq!(low_budget.used().unwrap(), 0);
    assert_eq!(low_store.state(&first_installed.key.track).unwrap(), saved);
    assert_eq!(active_pointer_bytes(lib), pointer);

    let exact_budget = Budget::new(lib, second.unpacked_bytes);
    let exact_host = synthetic_host(lib, doc.clone(), 0).with_budget(Some(exact_budget.clone()));
    let exact_policy = SignedPackagePolicy::for_test_doc(doc.clone(), 0, &exact_host).unwrap();
    let exact_store = Store::new(lib, &exact_policy).unwrap();
    let selected = exact_policy
        .select(&exact_store, &second_installed.key, None)
        .unwrap();
    assert_eq!(
        selected.active.as_ref().map(|a| a.package.root.clone()),
        Some(second_installed.root.clone())
    );
    assert_eq!(exact_budget.used().unwrap(), 0);
    no_proof_or_stage_leftovers(lib);
}

#[test]
fn verified_release_identity_ignores_feed_metadata_but_keeps_identity_and_applicability() {
    let package = synthetic_archive_package(
        b"identity payload",
        "0.1.77",
        "build-identity",
        "v0.2.30",
    );
    let base = &package.asset;
    let mut refreshed = base.clone();
    refreshed.feed = Feed::LinuxArm64;
    refreshed.release = "v0.2.31".into();
    refreshed.sequence = 9;
    refreshed.feed_sha256 = "b".repeat(64);
    assert!(same_verified_release(base, &refreshed));
    assert!(same_verified_release(base, base));

    let mut changed_key = base.clone();
    changed_key.key.version = "0.1.99".into();
    assert!(!same_verified_release(base, &changed_key));

    let mut changed_tag = base.clone();
    changed_tag.source.tag = "v0.2.31".into();
    assert!(!same_verified_release(base, &changed_tag));

    let mut changed_url = base.clone();
    changed_url.source.url = "https://example.invalid/archive.zip".into();
    assert!(!same_verified_release(base, &changed_url));

    let mut changed_name = base.clone();
    changed_name.source.name = "other.zip".into();
    assert!(!same_verified_release(base, &changed_name));

    let mut changed_size = base.clone();
    changed_size.source.size += 1;
    assert!(!same_verified_release(base, &changed_size));

    let mut changed_sha = base.clone();
    changed_sha.source.sha256 = "c".repeat(64);
    assert!(!same_verified_release(base, &changed_sha));

    let mut changed_runtime = base.clone();
    changed_runtime.min_runtime = Some(serde_json::from_value(json!("1.0.0")).unwrap());
    assert!(!same_verified_release(base, &changed_runtime));

    let mut changed_archs = base.clone();
    changed_archs.archs = vec!["sm_90".into()];
    assert!(!same_verified_release(base, &changed_archs));
}

#[test]
fn feed_refresh_reuses_verified_install_without_transfer_or_receipt_change() {
    let synthetic = setup_synthetic_library();
    let (_, pointer) = activate_saved_selection(&synthetic);
    let library = synthetic.lib.path();
    let package = synthetic_archive_package(
        b"refresh payload",
        "0.1.77",
        "build-refresh",
        "v0.2.30",
    );
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let (result, downloader) =
        install_archive_package(library, &doc, &package, None, &NoProgress, false);
    let installed = result.unwrap();
    assert_eq!(downloader.calls.load(Ordering::SeqCst), 1);
    let receipt_path = installed.root.join(RECEIPT_FILE);
    let receipt_before = fs::read(&receipt_path).unwrap();
    let record_path = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let record_before = fs::read(&record_path).unwrap();
    let archive_path = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let archive_before = fs::read(&archive_path).unwrap();

    let mut refreshed_asset = package.asset.clone();
    refreshed_asset.release = "v0.2.31".into();
    refreshed_asset.sequence = 9;
    refreshed_asset.feed_sha256 = "b".repeat(64);
    let refreshed = SyntheticArchivePackage {
        asset: refreshed_asset,
        target: package.target.clone(),
        archive: package.archive.clone(),
        unpacked_bytes: package.unpacked_bytes,
        entry: package.entry.clone(),
    };
    let (result, downloader) =
        install_archive_package(library, &doc, &refreshed, None, &NoProgress, false);
    let reused = result.unwrap();
    assert_eq!(reused.root, installed.root);
    assert_eq!(reused.key, installed.key);
    assert_eq!(reused.source.as_ref(), Some(&package.asset));
    assert_eq!(downloader.calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_eq!(fs::read(&record_path).unwrap(), record_before);
    assert_eq!(fs::read(&archive_path).unwrap(), archive_before);
    assert_eq!(active_pointer_bytes(library), pointer);
    no_proof_or_stage_leftovers(library);
}

#[test]
fn feed_refresh_still_rejects_substantive_changes_and_stale_manifest() {
    let synthetic = setup_synthetic_library();
    let (_, pointer) = activate_saved_selection(&synthetic);
    let library = synthetic.lib.path();
    let package = synthetic_archive_package(
        b"substantive payload",
        "0.1.77",
        "build-substantive",
        "v0.2.30",
    );
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let (result, _) = install_archive_package(library, &doc, &package, None, &NoProgress, false);
    let installed = result.unwrap();
    let receipt_path = installed.root.join(RECEIPT_FILE);
    let receipt_before = fs::read(&receipt_path).unwrap();

    let mut changed_runtime_asset = package.asset.clone();
    changed_runtime_asset.min_runtime = Some(serde_json::from_value(json!("1.0.0")).unwrap());
    let changed_runtime = SyntheticArchivePackage {
        asset: changed_runtime_asset,
        target: package.target.clone(),
        archive: package.archive.clone(),
        unpacked_bytes: package.unpacked_bytes,
        entry: package.entry.clone(),
    };
    let (result, downloader) =
        install_archive_package(library, &doc, &changed_runtime, None, &NoProgress, false);
    let error = result.unwrap_err();
    assert!(error.to_string().contains("another release already occupies"), "{error}");
    assert_eq!(downloader.calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_eq!(active_pointer_bytes(library), pointer);

    let mut changed_archs_asset = package.asset.clone();
    changed_archs_asset.archs = vec!["sm_90".into()];
    let changed_archs = SyntheticArchivePackage {
        asset: changed_archs_asset,
        target: package.target.clone(),
        archive: package.archive.clone(),
        unpacked_bytes: package.unpacked_bytes,
        entry: package.entry.clone(),
    };
    let (result, downloader) =
        install_archive_package(library, &doc, &changed_archs, None, &NoProgress, false);
    let error = result.unwrap_err();
    assert!(error.to_string().contains("another release already occupies"), "{error}");
    assert_eq!(downloader.calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_eq!(active_pointer_bytes(library), pointer);

    let mut refreshed_asset = package.asset.clone();
    refreshed_asset.release = "v0.2.31".into();
    refreshed_asset.sequence = 9;
    refreshed_asset.feed_sha256 = "b".repeat(64);
    let refreshed = SyntheticArchivePackage {
        asset: refreshed_asset,
        target: package.target.clone(),
        archive: package.archive.clone(),
        unpacked_bytes: package.unpacked_bytes,
        entry: package.entry.clone(),
    };
    let cache = library.join("cache").join("engines");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("manifest-trust.json"), br#"{"sequence":8}"#).unwrap();
    let (result, downloader) =
        install_archive_package(library, &doc, &refreshed, None, &NoProgress, false);
    let error = result.unwrap_err();
    assert!(error.to_string().contains("newer engine manifest"), "{error}");
    assert_eq!(downloader.calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    assert_eq!(active_pointer_bytes(library), pointer);
    no_proof_or_stage_leftovers(library);
}

#[test]
fn feed_refresh_does_not_bypass_manifest_withdrawal_or_archive_integrity() {
    let library = tempdir().unwrap();
    let lib = library.path();
    let package = synthetic_archive_package(
        b"withdrawal payload",
        "0.1.77",
        "build-withdrawal",
        "v0.2.30",
    );
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let (result, _) = install_archive_package(lib, &doc, &package, None, &NoProgress, false);
    let installed = result.unwrap();
    let receipt_path = installed.root.join(RECEIPT_FILE);
    let receipt_before = fs::read(&receipt_path).unwrap();

    let mut refreshed_asset = package.asset.clone();
    refreshed_asset.release = "v0.2.31".into();
    refreshed_asset.sequence = 9;
    refreshed_asset.feed_sha256 = "b".repeat(64);
    let refreshed = SyntheticArchivePackage {
        asset: refreshed_asset,
        target: package.target.clone(),
        archive: package.archive.clone(),
        unpacked_bytes: package.unpacked_bytes,
        entry: package.entry.clone(),
    };

    // A current manifest that no longer lists the release withdraws it: the
    // refreshed feed cannot reuse the installed package or re-download it.
    let withdrawn_doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[]);
    let (result, downloader) =
        install_archive_package(lib, &withdrawn_doc, &refreshed, None, &NoProgress, false);
    let error = result.unwrap_err();
    assert!(error.to_string().contains("verified manifest"), "{error}");
    assert_eq!(downloader.calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);

    // The retained archive proof must still match the signed digest.
    let archive_path = lib
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let mut tampered = fs::read(&archive_path).unwrap();
    tampered[0] ^= 1;
    fs::write(&archive_path, tampered).unwrap();
    let (result, downloader) =
        install_archive_package(lib, &doc, &refreshed, None, &NoProgress, false);
    let error = result.unwrap_err();
    assert!(error.to_string().contains("left untouched"), "{error}");
    assert_eq!(downloader.calls.load(Ordering::SeqCst), 0);
    assert_eq!(fs::read(&receipt_path).unwrap(), receipt_before);
    no_proof_or_stage_leftovers(lib);
}

fn synthetic_drafter_archive_package(
    payload: &[u8],
    version: &str,
    tag: &str,
) -> SyntheticArchivePackage {
    let name = "synthetic.pack";
    let sha = hex::encode(Sha256::digest(payload));
    let key = Key {
        track: Track {
            kind: Kind::Drafter {
                name: name.into(),
                base: "base".into(),
            },
            platform: None,
            backends: vec!["cuda".into()],
            variant: String::new(),
        },
        version: version.into(),
        build_id: format!("build-{version}"),
        fingerprint: sha.clone(),
    };
    let source = Producer {
        tag: tag.into(),
        name: name.into(),
        url: format!(
            "https://github.com/Niko1221/Strata/releases/download/{tag}/{name}"
        ),
        size: payload.len() as u64,
        sha256: sha.clone(),
    };
    let asset = Asset {
        key,
        source,
        min_runtime: None,
        feed: Feed::Main,
        release: tag.into(),
        sequence: 1,
        feed_sha256: hex::encode(Sha256::digest(b"feed")),
        archs: vec![],
    };
    let target = TargetFile {
        name: name.into(),
        url: asset.source.url.clone(),
        size: asset.source.size,
        sha256: Some(sha.clone()),
        trust: ChecksumTrust::SignedManifest,
    };
    let entry = SyntheticEntry {
        version: version.into(),
        tag: tag.into(),
        name: name.into(),
        size: asset.source.size,
        sha256: sha,
    };
    SyntheticArchivePackage {
        asset,
        target,
        archive: payload.to_vec(),
        unpacked_bytes: payload.len() as u64,
        entry,
    }
}

#[derive(Default)]
struct TrackingProgress {
    events: AtomicUsize,
}

impl Progress for TrackingProgress {
    fn event(&self, _: crate::adapter::ProgressEvent) {
        self.events.fetch_add(1, Ordering::SeqCst);
    }
}

fn budget_path_key(library: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(library).ok()?;
    let mut out = String::new();
    for part in rel.components() {
        let part = part.as_os_str().to_string_lossy().to_lowercase();
        if part.is_empty() || part == "." {
            continue;
        }
        if !out.is_empty() {
            out.push('/');
        }
        out.push_str(&part);
    }
    (!out.is_empty()).then_some(out)
}

fn assert_installed_payload_charge_transfer_and_refund(
    package: SyntheticArchivePackage,
    charge_download: bool,
) {
    let synthetic = setup_synthetic_library();
    let (_, pointer) = activate_saved_selection(&synthetic);
    let library = synthetic.lib.path();
    let archive_bytes = package.asset.source.size;
    let unpacked_bytes = package.unpacked_bytes;
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let budget = Budget::new(library, archive_bytes + 2 * unpacked_bytes);
    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        charge_download,
    );
    let installed = result.unwrap();
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked_bytes);
    let dead = budget.dead_records().unwrap();
    assert_eq!(dead.count, 0, "dead records after success: {dead:?}");
    let charged = budget.charged_paths().unwrap();
    let root_key = budget_path_key(library, &installed.root).unwrap();
    assert_eq!(
        charged.iter().find(|(key, _)| key == &root_key).map(|(_, bytes)| *bytes),
        Some(unpacked_bytes),
        "installed payload charge not transferred: {charged:?}"
    );
    let archive_path = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let archive_key = budget_path_key(library, &archive_path).unwrap();
    assert_eq!(
        charged.iter().find(|(key, _)| key == &archive_key).map(|(_, bytes)| *bytes),
        Some(archive_bytes),
        "download archive must be charged exactly once: {charged:?}"
    );
    assert!(!charged.iter().any(|(key, _)| key.contains(".strata-package-")));
    assert_eq!(active_pointer_bytes(library), pointer);

    let installed_freed = tree_file_bytes(&installed.root);
    fs::remove_dir_all(&installed.root).unwrap();
    let refund = budget
        .give_back_deleted(
            &[Deleted {
                path: installed.root.clone(),
                freed: installed_freed,
            }],
            "test delete installed payload",
        )
        .unwrap();
    assert_eq!(refund.bytes, unpacked_bytes);
    assert_eq!(budget.used().unwrap(), archive_bytes);
    assert_eq!(budget.dead_records().unwrap().count, 0);

    let archive_dir = archive_path.parent().unwrap();
    let archive_freed = tree_file_bytes(archive_dir);
    fs::remove_dir_all(archive_dir).unwrap();
    let refund_archive = budget
        .give_back_deleted(
            &[Deleted {
                path: archive_dir.to_path_buf(),
                freed: archive_freed,
            }],
            "test delete retained archive",
        )
        .unwrap();
    assert_eq!(refund_archive.bytes, archive_bytes);
    assert_eq!(budget.used().unwrap(), 0);
    assert_eq!(budget.dead_records().unwrap().count, 0);
    assert!(budget.claims().unwrap().is_empty());
    let ledger_text = fs::read_to_string(library.join(".budget.json")).unwrap();
    assert!(!ledger_text.contains("\"claims\""));
    no_proof_or_stage_leftovers(library);
}

#[test]
fn unmetered_download_archive_is_charged_before_engine_extraction() {
    for charge_download in [true, false] {
        let synthetic = setup_synthetic_library();
        let (_, pointer) = activate_saved_selection(&synthetic);
        let library = synthetic.lib.path();
        let package = synthetic_archive_package(
            b"pre-extraction payload",
            "0.1.77",
            "build-pre-extract",
            "v0.2.30",
        );
        let archive_bytes = package.asset.source.size;
        let unpacked_bytes = package.unpacked_bytes;
        assert!(archive_bytes > 1 && unpacked_bytes > 1);
        let limit = archive_bytes.max(unpacked_bytes) + 1;
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let budget = Budget::new(library, limit);
        let sink = TrackingProgress::default();
        let (result, _) = install_archive_package(
            library,
            &doc,
            &package,
            Some(budget.clone()),
            &sink,
            charge_download,
        );
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Disk budget"), "{error}");
        assert_eq!(
            sink.events.load(Ordering::SeqCst),
            0,
            "extraction must not begin before archive plus unpacked fits (charged={charge_download}, limit={limit}, A={archive_bytes}, U={unpacked_bytes})"
        );
        assert_eq!(budget.used().unwrap(), 0);
        assert_eq!(budget.dead_records().unwrap().count, 0);
        assert_eq!(active_pointer_bytes(library), pointer);
        assert!(!library
            .join("engines/strata")
            .join(package.asset.key.directory())
            .exists());
        assert!(!library
            .join(".strata-verified-archives")
            .join(package.asset.key.directory())
            .exists());
        assert!(!library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()))
            .exists());
        no_proof_or_stage_leftovers(library);
    }
}

#[test]
fn unmetered_downloader_drafter_peak_is_charged_before_copy_and_refunds() {
    for charge_download in [true, false] {
        let synthetic = setup_synthetic_library();
        let (_, pointer) = activate_saved_selection(&synthetic);
        let library = synthetic.lib.path();
        let package = synthetic_drafter_archive_package(&[9u8; 4096], "1", "v0.2.30");
        let archive_bytes = package.asset.source.size;
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let budget = Budget::new(library, archive_bytes + 1);
        let (result, _) = install_archive_package(
            library,
            &doc,
            &package,
            Some(budget.clone()),
            &NoProgress,
            charge_download,
        );
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Disk budget"), "{error}");
        assert_eq!(budget.used().unwrap(), 0);
        assert_eq!(budget.dead_records().unwrap().count, 0);
        assert_eq!(active_pointer_bytes(library), pointer);
        assert!(!library
            .join("engines/strata")
            .join(package.asset.key.directory())
            .exists());
        no_proof_or_stage_leftovers(library);

        let synthetic = setup_synthetic_library();
        let (_, pointer) = activate_saved_selection(&synthetic);
        let library = synthetic.lib.path();
        let package = synthetic_drafter_archive_package(&[9u8; 4096], "1", "v0.2.30");
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let budget = Budget::new(library, archive_bytes * 2);
        let (result, _) = install_archive_package(
            library,
            &doc,
            &package,
            Some(budget.clone()),
            &NoProgress,
            charge_download,
        );
        let installed = result.unwrap();
        assert_eq!(budget.used().unwrap(), archive_bytes);
        let dead = budget.dead_records().unwrap();
        assert_eq!(dead.count, 0, "drafter dead records: {dead:?}");
        let charged = budget.charged_paths().unwrap();
        let root_key = budget_path_key(library, &installed.root).unwrap();
        assert_eq!(
            charged.iter().find(|(key, _)| key == &root_key).map(|(_, bytes)| *bytes),
            Some(archive_bytes),
            "drafter payload charge not transferred: {charged:?}"
        );
        assert!(!charged.iter().any(|(key, _)| key.contains(".strata-package-")));
        assert_eq!(active_pointer_bytes(library), pointer);
        let freed = tree_file_bytes(&installed.root);
        fs::remove_dir_all(&installed.root).unwrap();
        let refund = budget
            .give_back_deleted(
                &[Deleted {
                    path: installed.root.clone(),
                    freed,
                }],
                "test delete installed drafter",
            )
            .unwrap();
        assert_eq!(refund.bytes, archive_bytes);
        assert_eq!(budget.used().unwrap(), 0);
        assert_eq!(budget.dead_records().unwrap().count, 0);
        no_proof_or_stage_leftovers(library);
    }
}

#[test]
fn successful_engine_and_control_installs_transfer_payload_charge_and_refund() {
    for charge_download in [true, false] {
        assert_installed_payload_charge_transfer_and_refund(
            synthetic_archive_package(
                b"payload transfer engine",
                "0.1.77",
                "build-transfer-engine",
                "v0.2.30",
            ),
            charge_download,
        );
        assert_installed_payload_charge_transfer_and_refund(
            synthetic_control_archive_package(b"payload transfer control", "0.1.77", "v0.2.30"),
            charge_download,
        );
    }
}

struct ExistingLibrary {
    synthetic: SyntheticLibrary,
    pointer: Vec<u8>,
    receipts: Vec<Vec<u8>>,
    user_file: PathBuf,
}

fn existing_library_with_user_file() -> ExistingLibrary {
    let synthetic = setup_synthetic_library();
    let (_, pointer) = activate_saved_selection(&synthetic);
    let receipts = synthetic
        .installed
        .iter()
        .map(|installed| fs::read(installed.root.join(RECEIPT_FILE)).unwrap())
        .collect();
    let user_file = synthetic.lib.path().join("user-notes.txt");
    fs::write(&user_file, b"do not delete user file").unwrap();
    ExistingLibrary {
        synthetic,
        pointer,
        receipts,
        user_file,
    }
}

fn assert_existing_and_user_intact(existing: &ExistingLibrary) {
    let library = existing.synthetic.lib.path();
    assert_eq!(active_pointer_bytes(library), existing.pointer);
    assert_eq!(
        fs::read(&existing.user_file).unwrap(),
        b"do not delete user file"
    );
    for (installed, receipt) in existing
        .synthetic
        .installed
        .iter()
        .zip(&existing.receipts)
    {
        assert!(installed.root.is_dir());
        assert_eq!(
            fs::read(installed.root.join(RECEIPT_FILE)).unwrap(),
            *receipt
        );
    }
}

fn assert_no_new_package_artifacts(library: &Path, package: &SyntheticArchivePackage) {
    assert!(!library
        .join("engines/strata")
        .join(package.asset.key.directory())
        .exists());
    assert!(!library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .exists());
    assert!(!library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()))
        .exists());
    no_proof_or_stage_leftovers(library);
}

fn assert_zero_budget_after_failure(budget: Option<&Budget>, library: &Path) {
    match budget {
        Some(budget) => {
            assert_eq!(budget.used().unwrap(), 0);
            assert_eq!(budget.dead_records().unwrap().count, 0);
            assert!(
                budget.charged_paths().unwrap().is_empty(),
                "charged paths left after rollback: {:?}",
                budget.charged_paths().unwrap()
            );
            assert!(
                budget.claims().unwrap().is_empty(),
                "claims left after rollback: {:?}",
                budget.claims().unwrap()
            );
        }
        None => {
            assert!(!library.join(".budget.json").exists());
        }
    }
}

struct CancelFlagSink(Arc<AtomicBool>);

impl Progress for CancelFlagSink {
    fn event(&self, _: crate::adapter::ProgressEvent) {}
    fn cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

struct CancelOnRecord {
    record: PathBuf,
}

impl Progress for CancelOnRecord {
    fn event(&self, _: crate::adapter::ProgressEvent) {}
    fn cancelled(&self) -> bool {
        self.record.exists()
    }
}

struct CancelWhenUnpackedAtLeast {
    library: PathBuf,
    name: String,
    bytes: u64,
}

impl Progress for CancelWhenUnpackedAtLeast {
    fn event(&self, _: crate::adapter::ProgressEvent) {}
    fn cancelled(&self) -> bool {
        let Ok(entries) = fs::read_dir(&self.library) else {
            return false;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with(".strata-package-") {
                continue;
            }
            let file = entry
                .path()
                .join("unpacked")
                .join("synthetic.pack");
            if fs::metadata(&file).is_ok_and(|metadata| metadata.len() >= self.bytes) {
                return true;
            }
        }
        false
    }
}

fn drafter_cancel_cases() -> [(bool, bool); 3] {
    [(false, false), (true, true), (true, false)]
}

#[test]
fn drafter_cancel_after_download_rolls_back_with_and_without_budget() {
    for (budgeted, charge_download) in drafter_cancel_cases() {
        let existing = existing_library_with_user_file();
        let library = existing.synthetic.lib.path();
        let package = synthetic_drafter_archive_package(&[4u8; 16 * 1024], "1", "v0.2.30");
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let budget = budgeted.then(|| Budget::new(library, package.archive.len() as u64 * 2 + 4096));
        let cancel = Arc::new(AtomicBool::new(false));
        let sink = CancelFlagSink(cancel.clone());
        let (result, _) = install_archive_package_with_cancel(
            library,
            &doc,
            &package,
            budget.clone(),
            &sink,
            charge_download,
            Some(cancel),
        );
        let error = result.unwrap_err();
        assert!(error.to_string().to_lowercase().contains("cancel"), "{error}");
        assert_existing_and_user_intact(&existing);
        assert_no_new_package_artifacts(library, &package);
        assert_zero_budget_after_failure(budget.as_ref(), library);
    }
}

#[test]
fn drafter_cancel_during_copy_rolls_back_with_and_without_budget() {
    for (budgeted, charge_download) in drafter_cancel_cases() {
        let existing = existing_library_with_user_file();
        let library = existing.synthetic.lib.path();
        let package = synthetic_drafter_archive_package(&[6u8; 160 * 1024], "1", "v0.2.30");
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let budget = budgeted.then(|| Budget::new(library, package.archive.len() as u64 * 2 + 4096));
        let sink = CancelWhenUnpackedAtLeast {
            library: library.to_path_buf(),
            name: "synthetic.pack".into(),
            bytes: 1,
        };
        let (result, _) = install_archive_package(
            library,
            &doc,
            &package,
            budget.clone(),
            &sink,
            charge_download,
        );
        let error = result.unwrap_err();
        assert!(error.to_string().to_lowercase().contains("cancel"), "{error}");
        assert_existing_and_user_intact(&existing);
        assert_no_new_package_artifacts(library, &package);
        assert_zero_budget_after_failure(budget.as_ref(), library);
    }
}

#[test]
fn drafter_cancel_before_publication_rolls_back_with_and_without_budget() {
    for (budgeted, charge_download) in drafter_cancel_cases() {
        let existing = existing_library_with_user_file();
        let library = existing.synthetic.lib.path();
        let package = synthetic_drafter_archive_package(&[7u8; 64], "1", "v0.2.30");
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let budget = budgeted.then(|| Budget::new(library, package.archive.len() as u64 * 2 + 4096));
        let record = library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()));
        let sink = CancelOnRecord {
            record: record.clone(),
        };
        let (result, _) = install_archive_package(
            library,
            &doc,
            &package,
            budget.clone(),
            &sink,
            charge_download,
        );
        let error = result.unwrap_err();
        assert!(error.to_string().to_lowercase().contains("cancel"), "{error}");
        assert!(!record.exists());
        assert_existing_and_user_intact(&existing);
        assert_no_new_package_artifacts(library, &package);
        assert_zero_budget_after_failure(budget.as_ref(), library);
    }
}

#[test]
fn engine_cancel_before_publication_rolls_back_without_publishing() {
    for charge_download in [true, false] {
        let existing = existing_library_with_user_file();
        let library = existing.synthetic.lib.path();
        let package = synthetic_archive_package(
            b"engine pre-publication cancel",
            "0.1.77",
            "build-pre-publish-cancel",
            "v0.2.30",
        );
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let budget = Some(Budget::new(
            library,
            package.asset.source.size + 2 * package.unpacked_bytes + 4096,
        ));
        let record = library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()));
        let sink = CancelOnRecord { record: record.clone() };
        let (result, _) = install_archive_package(
            library,
            &doc,
            &package,
            budget.clone(),
            &sink,
            charge_download,
        );
        let error = result.unwrap_err();
        assert!(error.to_string().to_lowercase().contains("cancel"), "{error}");
        assert!(!record.exists());
        assert_existing_and_user_intact(&existing);
        assert_no_new_package_artifacts(library, &package);
        assert_zero_budget_after_failure(budget.as_ref(), library);
    }
}

fn synthetic_alias_engine_package(
    library: &Path,
    version: &str,
    build: &str,
    tag: &str,
) -> SyntheticArchivePackage {
    let alias_root = library
        .join("engines")
        .join("strata")
        .join(format!("{version}-cuda13"));
    let candidate = local_candidate(&alias_root, version, build);
    let engine_json = serde_json::to_vec(&json!({
        "engine": "strata",
        "version": version,
        "backend": "cuda13",
        "server_exe": "strata.exe"
    }))
    .unwrap();
    fs::write(alias_root.join("engine.json"), &engine_json).unwrap();
    let name = format!("strata-engine-{version}-windows-x86_64-cuda-cuda13.zip");
    let tmp = tempdir().unwrap();
    let archive_path = tmp.path().join(&name);
    {
        let mut writer = zip::ZipWriter::new(File::create(&archive_path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        for file in candidate.files() {
            writer.start_file(&file.path, options).unwrap();
            writer
                .write_all(&fs::read(alias_root.join(&file.path)).unwrap())
                .unwrap();
        }
        writer.finish().unwrap();
    }
    let archive = fs::read(&archive_path).unwrap();
    let sha = hex::encode(Sha256::digest(&archive));
    let source = Producer {
        tag: tag.into(),
        name: name.clone(),
        url: format!("https://github.com/Niko1221/Strata/releases/download/{tag}/{name}"),
        size: archive.len() as u64,
        sha256: sha.clone(),
    };
    let asset = Asset {
        key: candidate.key().clone(),
        source,
        min_runtime: None,
        feed: Feed::Main,
        release: tag.into(),
        sequence: 1,
        feed_sha256: hex::encode(Sha256::digest(b"feed")),
        archs: vec!["sm_89".into()],
    };
    let target = TargetFile {
        name: name.clone(),
        url: asset.source.url.clone(),
        size: asset.source.size,
        sha256: Some(sha.clone()),
        trust: ChecksumTrust::SignedManifest,
    };
    let entry = SyntheticEntry {
        version: version.into(),
        tag: tag.into(),
        name,
        size: asset.source.size,
        sha256: sha,
    };
    SyntheticArchivePackage {
        asset,
        target,
        archive,
        unpacked_bytes: candidate.files().iter().map(|file| file.bytes).sum(),
        entry,
    }
}

#[test]
fn payload_claim_refuses_preexisting_destination_charge_without_overwrite() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let package = synthetic_archive_package(
        b"preexisting destination charge",
        "0.1.77",
        "build-preexisting-charge",
        "v0.2.30",
    );
    let destination = library
        .join("engines")
        .join("strata")
        .join(package.asset.key.directory());
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let bytes = package.unpacked_bytes;
    let budget = Budget::new(
        library,
        package.asset.source.size + 2 * bytes + 8192,
    );
    let tally = budget.begin("preexisting destination charge", bytes).unwrap();
    tally.wrote(bytes).unwrap();
    tally.charge_path(&destination, bytes).unwrap();
    tally.finish().unwrap();
    let before_used = budget.used().unwrap();
    let before_paths = budget.charged_paths().unwrap();
    assert_eq!(before_paths, vec![("engines/strata/".to_string() + &package.asset.key.directory(), bytes)]);

    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        false,
    );
    let error = result.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("already has a ledger record"), "{text}");
    assert!(text.contains("refusing to overwrite"), "{text}");
    assert_eq!(budget.used().unwrap(), before_used);
    assert_eq!(budget.charged_paths().unwrap(), before_paths);
    assert!(budget.claims().unwrap().is_empty());
    assert_eq!(budget.dead_records().unwrap().count, 1);
    assert_existing_and_user_intact(&existing);
    assert_no_new_package_artifacts(library, &package);
    assert!(!library.join("engines/strata").join(package.asset.key.directory()).exists());
}

#[test]
fn install_with_legacy_alias_target_preserves_alias_and_commits_claim() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let package = synthetic_alias_engine_package(
        library,
        "0.1.77",
        "build-legacy-alias",
        "v0.2.30",
    );
    let alias_root = library.join("engines").join("strata").join("0.1.77-cuda13");
    let alias_files = ["engine.json", "engine-component.json", "strata.exe"];
    let alias_before: Vec<_> = alias_files
        .iter()
        .map(|name| fs::read(alias_root.join(name)).unwrap())
        .collect();
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let budget = Budget::new(
        library,
        package.asset.source.size + 2 * package.unpacked_bytes + 4096,
    );
    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        true,
    );
    let installed = result.unwrap();
    assert_ne!(installed.root, alias_root);
    assert_eq!(installed.key, package.asset.key);
    for (name, before) in alias_files.iter().zip(&alias_before) {
        assert_eq!(
            fs::read(alias_root.join(name)).unwrap(),
            *before,
            "alias file {name} must stay untouched"
        );
    }
    assert_eq!(active_pointer_bytes(library), existing.pointer);
    assert_eq!(fs::read(&existing.user_file).unwrap(), b"do not delete user file");
    assert!(budget.claims().unwrap().is_empty());
    let root_key = budget_path_key(library, &installed.root).unwrap();
    let charged = budget.charged_paths().unwrap();
    assert_eq!(
        charged
            .iter()
            .find(|(key, _)| key == &root_key)
            .map(|(_, value)| *value),
        Some(package.unpacked_bytes)
    );
    assert_eq!(
        budget.used().unwrap(),
        package.asset.source.size + package.unpacked_bytes
    );
}

#[test]
fn concurrent_same_amount_replacement_is_not_reversed_and_preserves_evidence() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let package = synthetic_archive_package(
        b"concurrent same amount replacement",
        "0.1.77",
        "build-concurrent-replacement",
        "v0.2.30",
    );
    let destination = library
        .join("engines")
        .join("strata")
        .join(package.asset.key.directory());
    let other = library.join("concurrent-other-charge");
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let budget = Budget::new(library, archive_bytes + 4 * unpacked + 8192);
    let hook_budget = budget.clone();
    let hook_destination = destination.clone();
    let hook_other = other.clone();
    set_after_payload_claim_hook(move || {
        let tally = hook_budget
            .begin("concurrent same amount replacement", unpacked)
            .unwrap();
        tally.wrote(unpacked).unwrap();
        tally.charge_path(&hook_other, unpacked).unwrap();
        tally.finish().unwrap();
        assert_eq!(
            hook_budget
                .rename_charged(&hook_other, &hook_destination)
                .unwrap(),
            unpacked
        );
        fs::create_dir_all(&hook_destination).unwrap();
        fs::write(
            hook_destination.join("user-kept.txt"),
            b"concurrent destination user file",
        )
        .unwrap();
    });
    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        true,
    );
    clear_after_payload_claim_hook();
    let error = result.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("rollback failed"), "{text}");
    assert!(text.contains("could not reverse payload charge claim"), "{text}");
    assert!(text.contains("no longer owns") || text.contains("ClaimLost"), "{text}");
    assert!(text.contains("preserved staging evidence"), "{text}");
    assert!(text.contains("preserved retained archive evidence"), "{text}");
    assert_eq!(
        fs::read(destination.join("user-kept.txt")).unwrap(),
        b"concurrent destination user file"
    );
    assert!(!destination.join(RECEIPT_FILE).exists());
    let retained_path = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let retained_key = budget_path_key(library, &retained_path).unwrap();
    let claims = budget.claims().unwrap();
    assert_eq!(claims.len(), 1, "{claims:?}");
    assert_eq!(claims[0].to_key(), retained_key);
    assert_eq!(claims[0].bytes(), archive_bytes);
    let destination_key = budget_path_key(library, &destination).unwrap();
    let charged = budget.charged_paths().unwrap();
    assert_eq!(
        charged
            .iter()
            .find(|(key, _)| key == &destination_key)
            .map(|(_, value)| *value),
        Some(unpacked),
        "replacement charge must not be moved or refunded: {charged:?}"
    );
    assert_eq!(
        budget.used().unwrap(),
        archive_bytes + 2 * unpacked,
        "rollback failure must not refund the replacement"
    );
    let archive_path = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    assert!(archive_path.is_file());
    let record_path = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    assert!(record_path.is_file());
    let stage_paths: Vec<_> = fs::read_dir(library)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with(".strata-package-").then(|| entry.path())
        })
        .collect();
    assert!(!stage_paths.is_empty(), "staging evidence must be preserved");
    assert_existing_and_user_intact(&existing);
}

#[test]
fn reverse_ledger_failure_reports_both_errors_and_preserves_recovery_state() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let package = synthetic_archive_package(
        b"reverse ledger failure evidence",
        "0.1.77",
        "build-reverse-ledger-failure",
        "v0.2.30",
    );
    let destination = library
        .join("engines")
        .join("strata")
        .join(package.asset.key.directory());
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let unpacked = package.unpacked_bytes;
    let budget = Budget::new(library, package.asset.source.size + 2 * unpacked + 4096);
    let backup = library.join("budget.backup.json");
    let hook_library = library.to_path_buf();
    let hook_destination = destination.clone();
    let hook_backup = backup.clone();
    set_after_payload_claim_hook(move || {
        fs::rename(hook_library.join(".budget.json"), &hook_backup).unwrap();
        fs::create_dir(hook_library.join(".budget.json")).unwrap();
        fs::create_dir_all(&hook_destination).unwrap();
        fs::write(
            hook_destination.join("user-kept.txt"),
            b"reverse ledger failure user file",
        )
        .unwrap();
    });
    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        true,
    );
    clear_after_payload_claim_hook();
    let error = result.unwrap_err();
    let text = error.to_string();
    let rollback_at = text.find("rollback failed:").expect("original error plus rollback marker");
    assert!(rollback_at > 0, "{text}");
    assert!(text.contains("could not reverse payload charge claim"), "{text}");
    assert!(text.contains("preserved staging evidence"), "{text}");
    assert!(text.contains("preserved retained archive evidence"), "{text}");
    assert!(
        text.matches("disk budget file").count() >= 2,
        "expected both original and rollback ledger errors: {text}"
    );
    assert_eq!(
        fs::read(destination.join("user-kept.txt")).unwrap(),
        b"reverse ledger failure user file"
    );
    assert!(!destination.join(RECEIPT_FILE).exists());

    // Restore the backup ledger and verify both persisted claims/occupancies
    // are explicit recoverable evidence that a fresh Budget can reverse.
    fs::remove_dir(library.join(".budget.json")).unwrap();
    fs::rename(&backup, library.join(".budget.json")).unwrap();
    let reopened = Budget::new(library, budget.limit());
    let claims = reopened.claims().unwrap();
    assert_eq!(claims.len(), 2, "{claims:?}");
    let destination_key = budget_path_key(library, &destination).unwrap();
    let archive_path = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let retained_key = budget_path_key(library, &archive_path).unwrap();
    let payload_claim = claims
        .iter()
        .find(|claim| claim.to_key() == destination_key)
        .expect("payload claim")
        .clone();
    let retained_claim = claims
        .iter()
        .find(|claim| claim.to_key() == retained_key)
        .expect("retained archive claim")
        .clone();
    assert_eq!(payload_claim.bytes(), unpacked);
    assert!(payload_claim.from_key().starts_with(".strata-package-"));
    assert_eq!(retained_claim.bytes(), package.asset.source.size);
    assert!(retained_claim.from_key().starts_with(".strata-package-"));
    let charged = reopened.charged_paths().unwrap();
    assert_eq!(
        charged
            .iter()
            .find(|(key, _)| key == &destination_key)
            .map(|(_, value)| *value),
        Some(unpacked)
    );
    assert_eq!(
        charged
            .iter()
            .find(|(key, _)| key == &retained_key)
            .map(|(_, value)| *value),
        Some(package.asset.source.size)
    );
    assert!(archive_path.is_file());
    let record_path = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    assert!(record_path.is_file());
    let stage_paths: Vec<_> = fs::read_dir(library)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with(".strata-package-").then(|| entry.path())
        })
        .collect();
    assert!(!stage_paths.is_empty(), "staging evidence must be preserved");
    assert_existing_and_user_intact(&existing);

    reopened.reverse_charge_claim(&payload_claim).unwrap();
    let charged_after = reopened.charged_paths().unwrap();
    assert_eq!(
        charged_after
            .iter()
            .find(|(key, _)| key == payload_claim.from_key())
            .map(|(_, value)| *value),
        Some(unpacked),
        "recovered staging charge missing: {charged_after:?}"
    );
    assert!(!charged_after.iter().any(|(key, _)| key == &destination_key));
    assert_eq!(
        charged_after
            .iter()
            .find(|(key, _)| key == &retained_key)
            .map(|(_, value)| *value),
        Some(package.asset.source.size)
    );
    assert_eq!(reopened.claims().unwrap(), vec![retained_claim.clone()]);
    reopened.reverse_charge_claim(&retained_claim).unwrap();
    assert!(reopened.claims().unwrap().is_empty());
    let charged_final = reopened.charged_paths().unwrap();
    assert_eq!(
        charged_final
            .iter()
            .find(|(key, _)| key == retained_claim.from_key())
            .map(|(_, value)| *value),
        Some(package.asset.source.size),
        "recovered retained archive charge missing: {charged_final:?}"
    );
    assert!(!charged_final.iter().any(|(key, _)| key == &retained_key));
}

#[test]
fn retained_archive_claim_refuses_precharged_target_and_preserves_record() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let package = synthetic_archive_package(
        b"retained archive occupied target",
        "0.1.77",
        "build-retained-target",
        "v0.2.30",
    );
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let retained_key = budget_path_key(library, &retained).unwrap();
    let seeded = 321u64;
    let budget = Budget::new(
        library,
        seeded + package.asset.source.size + 2 * package.unpacked_bytes + 4096,
    );
    let tally = budget.begin("seed retained target", seeded).unwrap();
    tally.wrote(seeded).unwrap();
    tally.charge_path(&retained, seeded).unwrap();
    tally.finish().unwrap();
    let before_used = budget.used().unwrap();
    let before_charged = budget.charged_paths().unwrap();
    assert_eq!(before_charged, vec![(retained_key.clone(), seeded)]);

    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        true,
    );
    let error = result.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("could not claim retained archive charge"), "{text}");
    assert!(text.contains("already has a ledger record"), "{text}");
    assert!(text.contains("refusing to overwrite"), "{text}");
    assert_eq!(budget.used().unwrap(), before_used);
    assert_eq!(budget.charged_paths().unwrap(), before_charged);
    assert!(budget.claims().unwrap().is_empty());
    assert_eq!(budget.dead_records().unwrap().count, 1);
    assert!(!retained.exists());
    assert_existing_and_user_intact(&existing);
    assert_no_new_package_artifacts(library, &package);
}

#[test]
fn retained_archive_claim_reverses_on_rename_failure_without_refund_leak() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let package = synthetic_archive_package(
        b"retained archive rename failure",
        "0.1.77",
        "build-retained-rename-fail",
        "v0.2.30",
    );
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let hook_path = retained.clone();
    set_after_archive_claim_hook(move || {
        fs::create_dir(&hook_path).unwrap();
    });
    let budget = Budget::new(
        library,
        package.asset.source.size + 2 * package.unpacked_bytes + 4096,
    );
    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        true,
    );
    clear_after_archive_claim_hook();
    let error = result.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("could not move verified archive"), "{text}");
    assert!(!text.contains("could not reverse retained archive charge claim"), "{text}");
    assert_eq!(budget.used().unwrap(), 0);
    assert!(budget.charged_paths().unwrap().is_empty());
    assert!(budget.claims().unwrap().is_empty());
    assert_eq!(budget.dead_records().unwrap().count, 0);
    assert!(retained.is_dir(), "hook directory should remain for cleanup");
    fs::remove_dir(&retained).unwrap();
    let parent = retained.parent().unwrap();
    fs::remove_dir(parent).unwrap();
    assert!(!parent.exists());
    assert!(!library
        .join("engines/strata")
        .join(package.asset.key.directory())
        .exists());
    assert!(!library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()))
        .exists());
    assert_existing_and_user_intact(&existing);
    no_proof_or_stage_leftovers(library);
}

#[test]
fn retained_archive_rollback_preserves_same_amount_replacement_and_evidence() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let package = synthetic_archive_package(
        b"retained archive replacement during rollback",
        "0.1.77",
        "build-retained-replacement",
        "v0.2.30",
    );
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let other = library.join("retained-replacement-charge");
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let budget = Budget::new(library, 2 * archive_bytes + 3 * unpacked + 8192);
    let hook_budget = budget.clone();
    let hook_retained = retained.clone();
    let hook_other = other.clone();
    let hook_destination = destination.clone();
    set_after_payload_claim_hook(move || {
        let tally = hook_budget
            .begin("replace retained archive charge", archive_bytes)
            .unwrap();
        tally.wrote(archive_bytes).unwrap();
        tally.charge_path(&hook_other, archive_bytes).unwrap();
        tally.finish().unwrap();
        assert_eq!(
            hook_budget
                .rename_charged(&hook_other, &hook_retained)
                .unwrap(),
            archive_bytes
        );
        fs::create_dir_all(&hook_destination).unwrap();
        fs::write(
            hook_destination.join("user-kept.txt"),
            b"retained replacement user file",
        )
        .unwrap();
    });
    let (result, _) = install_archive_package(
        library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        true,
    );
    clear_after_payload_claim_hook();
    let error = result.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("rollback failed"), "{text}");
    assert!(text.contains("could not reverse retained archive charge claim"), "{text}");
    assert!(text.contains("no longer owns") || text.contains("ClaimLost"), "{text}");
    assert!(text.contains("preserved staging evidence"), "{text}");
    assert!(text.contains("preserved retained archive evidence"), "{text}");
    let retained_key = budget_path_key(library, &retained).unwrap();
    let charged = budget.charged_paths().unwrap();
    assert_eq!(
        charged
            .iter()
            .find(|(key, _)| key == &retained_key)
            .map(|(_, value)| *value),
        Some(archive_bytes),
        "replacement retained charge must stay: {charged:?}"
    );
    assert_eq!(
        budget.used().unwrap(),
        archive_bytes + unpacked + archive_bytes,
        "failed rollback must not refund either live replacement or restored payload"
    );
    assert!(budget.claims().unwrap().is_empty());
    assert!(retained.is_file());
    assert!(library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()))
        .is_file());
    assert_eq!(
        fs::read(destination.join("user-kept.txt")).unwrap(),
        b"retained replacement user file"
    );
    assert!(!destination.join(RECEIPT_FILE).exists());
    let stage_paths: Vec<_> = fs::read_dir(library)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with(".strata-package-").then(|| entry.path())
        })
        .collect();
    assert!(!stage_paths.is_empty(), "staging evidence must be preserved");
    assert_existing_and_user_intact(&existing);
}

// ---------------------------------------------------------------------------
// Real-process package installation tests (synthetic inert archives only)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct PackageSpec {
    payload: &'static str,
    version: &'static str,
    build: &'static str,
    tag: &'static str,
}

impl PackageSpec {
    fn package(self) -> SyntheticArchivePackage {
        synthetic_archive_package(
            self.payload.as_bytes(),
            self.version,
            self.build,
            self.tag,
        )
    }

    fn envs(self) -> Vec<(&'static str, String)> {
        vec![
            ("PLINTH_PH_PAYLOAD", self.payload.to_string()),
            ("PLINTH_PH_VERSION", self.version.to_string()),
            ("PLINTH_PH_BUILD", self.build.to_string()),
            ("PLINTH_PH_TAG", self.tag.to_string()),
        ]
    }

    fn from_env() -> Self {
        Self {
            payload: Box::leak(env_string("PLINTH_PH_PAYLOAD").into_boxed_str()),
            version: Box::leak(env_string("PLINTH_PH_VERSION").into_boxed_str()),
            build: Box::leak(env_string("PLINTH_PH_BUILD").into_boxed_str()),
            tag: Box::leak(env_string("PLINTH_PH_TAG").into_boxed_str()),
        }
    }
}

fn env_string(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("missing environment variable {name}"))
}

fn wait_for_path(path: &Path, what: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !path.exists() {
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for {what} at {}", path.display());
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

fn spawn_package_host_worker(envs: &[(&str, String)], log_path: &Path) -> std::process::Child {
    let exe = std::env::current_exe().unwrap();
    let log = File::create(log_path).unwrap();
    let mut command = std::process::Command::new(exe);
    command
        .args(["--ignored", "--nocapture", "package_host_process_worker"])
        .stdout(std::process::Stdio::from(log.try_clone().unwrap()))
        .stderr(std::process::Stdio::from(log))
        .env("PLINTH_PH_LOG", log_path);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.spawn().unwrap()
}

fn wait_worker_result(
    child: &mut std::process::Child,
    result_path: &Path,
    log_path: &Path,
) -> (std::process::ExitStatus, String) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
    while !result_path.exists() {
        if let Some(status) = child.try_wait().unwrap() {
            let log = fs::read_to_string(log_path).unwrap_or_default();
            panic!(
                "worker exited with {status:?} before writing {}; log:\n{}",
                result_path.display(),
                log
            );
        }
        if std::time::Instant::now() >= deadline {
            let log = fs::read_to_string(log_path).unwrap_or_default();
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "timed out waiting for worker result {}; log:\n{}",
                result_path.display(),
                log
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let text = fs::read_to_string(result_path).unwrap();
    let status = child.wait().unwrap();
    (status, text)
}

fn worker_install_envs(
    library: &Path,
    spec: PackageSpec,
    result: &Path,
    charge_download: bool,
    limit: u64,
) -> Vec<(&'static str, String)> {
    let mut envs = vec![
        ("PLINTH_PH_MODE", "install".to_string()),
        ("PLINTH_PH_LIB", library.display().to_string()),
        ("PLINTH_PH_RESULT", result.display().to_string()),
        ("PLINTH_PH_LIMIT", limit.to_string()),
        (
            "PLINTH_PH_CHARGE_DOWNLOAD",
            if charge_download { "1" } else { "0" }.to_string(),
        ),
    ];
    envs.extend(spec.envs());
    envs
}

fn worker_package_and_library() -> (PathBuf, SyntheticArchivePackage) {
    let library = PathBuf::from(env_string("PLINTH_PH_LIB"));
    let spec = PackageSpec::from_env();
    (library, spec.package())
}

fn worker_hook_paths(_library: &Path, destination: &Path) -> (PathBuf, PathBuf, PathBuf) {
    (
        PathBuf::from(env_string("PLINTH_PH_MARKER")),
        PathBuf::from(env_string("PLINTH_PH_RELEASE")),
        destination.to_path_buf(),
    )
}

fn pause_forever_at(marker: PathBuf) -> impl FnOnce() + 'static {
    move || {
        fs::write(&marker, b"paused").unwrap();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

fn worker_run_install() -> std::result::Result<String, String> {
    let (library, package) = worker_package_and_library();
    let limit: u64 = env_string("PLINTH_PH_LIMIT").parse().map_err(|e| format!("limit: {e}"))?;
    let charge_download = env_string("PLINTH_PH_CHARGE_DOWNLOAD") == "1";
    let result = PathBuf::from(env_string("PLINTH_PH_RESULT"));
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let budget = Budget::new(&library, limit);
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    if let Ok(barrier) = std::env::var("PLINTH_PH_BARRIER") {
        wait_for_path(Path::new(&barrier), "start barrier");
    }
    if let Ok(hook) = std::env::var("PLINTH_PH_HOOK") {
        let (marker, release, destination) = worker_hook_paths(&library, &destination);
        match hook.as_str() {
            "pause_forever" => set_after_payload_claim_hook(pause_forever_at(marker)),
            "pause_after_retained_claim" => {
                set_after_retained_claim_hook(pause_forever_at(marker))
            }
            "pause_after_retained_move" => set_after_retained_move_hook(pause_forever_at(marker)),
            "pause_after_record" => set_after_record_hook(pause_forever_at(marker)),
            "pause_after_store_hardlinks" => {
                crate::strata::packages::set_after_store_hardlinks_hook(pause_forever_at(marker))
            }
            "pause_after_recovery_cleanup" => {
                set_after_recovery_cleanup_hook(pause_forever_at(marker))
            }
            "pause_then_sabotage_dest" => {
                set_after_payload_claim_hook(move || {
                    fs::write(&marker, b"claimed").unwrap();
                    wait_for_path(&release, "hook release");
                    fs::create_dir_all(&destination).unwrap();
                    fs::write(destination.join("user-kept.txt"), b"replacement kept").unwrap();
                });
            }
            other => panic!("unknown hook mode {other}"),
        }
    }
    let _ = result;
    let (install, downloader) = install_archive_package(
        &library,
        &doc,
        &package,
        Some(budget),
        &NoProgress,
        charge_download,
    );
    match install {
        Ok(installed) => Ok(format!(
            "ok {} calls={}",
            installed.root.display(),
            downloader.calls.load(Ordering::SeqCst)
        )),
        Err(error) => Err(format!("{error}")),
    }
}

fn parse_install_root(text: &str) -> PathBuf {
    let rest = text
        .trim()
        .strip_prefix("ok ")
        .unwrap_or_else(|| panic!("worker install did not succeed: {text}"));
    PathBuf::from(rest.split(" calls=").next().unwrap())
}

fn parse_install_calls(text: &str) -> u64 {
    text.trim()
        .rsplit_once(" calls=")
        .unwrap_or_else(|| panic!("missing calls in worker result: {text}"))
        .1
        .parse()
        .unwrap()
}

fn worker_run_replace_same_amount() -> std::result::Result<String, String> {
    let library = PathBuf::from(env_string("PLINTH_PH_LIB"));
    let limit: u64 = env_string("PLINTH_PH_LIMIT").parse().map_err(|e| format!("limit: {e}"))?;
    let target = PathBuf::from(env_string("PLINTH_PH_TARGET"));
    let bytes: u64 = env_string("PLINTH_PH_BYTES").parse().map_err(|e| format!("bytes: {e}"))?;
    let other = library.join("real-process-replacement-charge");
    let budget = Budget::new(&library, limit);
    let tally = budget
        .begin("real process same-amount replacement", bytes)
        .map_err(|e| format!("begin: {e}"))?;
    tally.wrote(bytes).map_err(|e| format!("wrote: {e}"))?;
    tally
        .charge_path(&other, bytes)
        .map_err(|e| format!("charge_path: {e}"))?;
    tally.finish().map_err(|e| format!("finish: {e}"))?;
    let moved = budget
        .rename_charged(&other, &target)
        .map_err(|e| format!("rename_charged: {e}"))?;
    Ok(format!("ok {moved}"))
}

fn worker_run_recover_kill() -> std::result::Result<String, String> {
    let (library, package) = worker_package_and_library();
    let limit: u64 = env_string("PLINTH_PH_LIMIT").parse().map_err(|e| format!("limit: {e}"))?;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained_path = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let record_path = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let destination_key = budget_path_key(&library, &destination).ok_or("destination key")?;
    let retained_key = budget_path_key(&library, &retained_path).ok_or("retained key")?;
    let budget = Budget::new(&library, limit);
    let claims = budget.claims().map_err(|e| format!("claims: {e}"))?;
    if claims.len() != 2 {
        return Err(format!("expected 2 claims after kill, got {claims:?}"));
    }
    let payload_claim = claims
        .iter()
        .find(|claim| claim.to_key() == destination_key)
        .cloned()
        .ok_or("missing payload claim")?;
    let retained_claim = claims
        .iter()
        .find(|claim| claim.to_key() == retained_key)
        .cloned()
        .ok_or("missing retained archive claim")?;
    if payload_claim.bytes() != package.unpacked_bytes
        || retained_claim.bytes() != package.asset.source.size
    {
        return Err(format!(
            "claim bytes differ: payload={} expected={} retained={} expected={}",
            payload_claim.bytes(),
            package.unpacked_bytes,
            retained_claim.bytes(),
            package.asset.source.size
        ));
    }
    budget
        .reverse_charge_claim(&payload_claim)
        .map_err(|e| format!("reverse payload: {e}"))?;
    budget
        .reverse_charge_claim(&retained_claim)
        .map_err(|e| format!("reverse retained: {e}"))?;
    let stage_dirs: Vec<PathBuf> = fs::read_dir(&library)
        .map_err(|e| format!("read_dir: {e}"))?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with(".strata-package-").then(|| entry.path())
        })
        .collect();
    if stage_dirs.len() != 1 {
        return Err(format!("expected one staging dir, got {stage_dirs:?}"));
    }
    let stage = stage_dirs[0].clone();
    let staged_archive = stage.join(&package.asset.source.name);
    let removed_retained = match fs::remove_file(&retained_path) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(format!("remove retained: {error}")),
    };
    if removed_retained {
        let freed = package.asset.source.size;
        budget
            .give_back_deleted(
                &[Deleted {
                    path: staged_archive.clone(),
                    freed,
                }],
                "real process recovery removed retained archive",
            )
            .map_err(|e| format!("refund retained: {e}"))?;
    }
    if record_path.exists() {
        fs::remove_file(&record_path).map_err(|e| format!("remove record: {e}"))?;
    }
    let freed = tree_file_bytes(&stage);
    fs::remove_dir_all(&stage).map_err(|e| format!("remove staging: {e}"))?;
    if freed > 0 {
        budget
            .give_back_deleted(
                &[Deleted {
                    path: stage.clone(),
                    freed,
                }],
                "real process recovery removed staging",
            )
            .map_err(|e| format!("refund staging: {e}"))?;
    }
    if let Some(parent) = retained_path.parent() {
        if let Err(error) = fs::remove_dir(parent) {
            if error.kind() != io::ErrorKind::NotFound
                && error.kind() != io::ErrorKind::DirectoryNotEmpty
            {
                return Err(format!("remove retained parent: {error}"));
            }
        }
    }
    if destination.exists() {
        return Err("destination was published before the kill".into());
    }
    let remaining_claims = budget.claims().map_err(|e| format!("claims after: {e}"))?;
    let charged = budget.charged_paths().map_err(|e| format!("charged: {e}"))?;
    let used = budget.used().map_err(|e| format!("used: {e}"))?;
    let dead = budget.dead_records().map_err(|e| format!("dead: {e}"))?;
    if !remaining_claims.is_empty() || !charged.is_empty() || used != 0 || dead.count != 0 {
        return Err(format!(
            "recovery not clean: claims={remaining_claims:?} charged={charged:?} used={used} dead={}",
            dead.count
        ));
    }
    Ok("ok recovered=2 cleaned=true".into())
}

#[test]
#[ignore]
fn package_host_process_worker() {
    let result_path = PathBuf::from(env_string("PLINTH_PH_RESULT"));
    let mode = env_string("PLINTH_PH_MODE");
    let outcome = match mode.as_str() {
        "install" => worker_run_install(),
        "replace_same_amount" => worker_run_replace_same_amount(),
        "recover_kill" => worker_run_recover_kill(),
        other => Err(format!("unknown worker mode {other}")),
    };
    let text = match outcome {
        Ok(text) => text,
        Err(error) => format!("err {error}"),
    };
    fs::write(&result_path, text).unwrap();
}

#[test]
fn real_install_processes_contend_for_same_package() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let spec = PackageSpec {
        payload: "real process contention inert payload",
        version: "0.1.77",
        build: "build-real-race",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let limit = archive_bytes + 2 * unpacked + 8192;
    let barrier = library.join("real-race-barrier");
    let result_a = library.join("real-race-a.txt");
    let result_b = library.join("real-race-b.txt");
    let log_a = library.join("real-race-a.log");
    let log_b = library.join("real-race-b.log");
    let mut envs_a = worker_install_envs(library, spec, &result_a, true, limit);
    envs_a.push(("PLINTH_PH_BARRIER", barrier.display().to_string()));
    let mut envs_b = worker_install_envs(library, spec, &result_b, true, limit);
    envs_b.push(("PLINTH_PH_BARRIER", barrier.display().to_string()));
    let mut child_a = spawn_package_host_worker(&envs_a, &log_a);
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    fs::write(&barrier, b"go").unwrap();
    let (status_a, text_a) = wait_worker_result(&mut child_a, &result_a, &log_a);
    let (status_b, text_b) = wait_worker_result(&mut child_b, &result_b, &log_b);
    assert!(status_a.success());
    assert!(status_b.success());
    let outcomes = [text_a.trim(), text_b.trim()];
    let roots: Vec<_> = outcomes.iter().map(|text| parse_install_root(text)).collect();
    assert_eq!(roots[0], roots[1], "both processes must converge on one root: {outcomes:?}");
    let calls = outcomes.iter().map(|text| parse_install_calls(text)).sum::<u64>();
    assert_eq!(calls, 1, "install lock must let exactly one process fetch/download: {outcomes:?}");
    let installed_root = roots[0].clone();
    assert!(installed_root.join(RECEIPT_FILE).is_file());
    assert_existing_and_user_intact(&existing);
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    assert!(retained.is_file());
    assert!(library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()))
        .is_file());
    let budget = Budget::new(library, 1_000_000);
    assert!(budget.claims().unwrap().is_empty(), "claims: {:?}", budget.claims().unwrap());
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(budget.dead_records().unwrap().count, 0);
    let charged = budget.charged_paths().unwrap();
    assert_eq!(charged.len(), 2, "charged paths: {charged:?}");
    let root_key = budget_path_key(library, &installed_root).unwrap();
    let retained_key = budget_path_key(library, &retained).unwrap();
    assert_eq!(
        charged.iter().find(|(key, _)| key == &root_key).map(|(_, v)| *v),
        Some(unpacked)
    );
    assert_eq!(
        charged.iter().find(|(key, _)| key == &retained_key).map(|(_, v)| *v),
        Some(archive_bytes)
    );
    no_proof_or_stage_leftovers(library);
}

#[test]
fn real_install_processes_install_distinct_same_size_packages_concurrently() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let spec_a = PackageSpec {
        payload: "real process distinct payload alpha",
        version: "0.1.77",
        build: "build-real-aa",
        tag: "v0.2.30",
    };
    let spec_b = PackageSpec {
        payload: "real process distinct payload bravo",
        version: "0.1.77",
        build: "build-real-bb",
        tag: "v0.2.30",
    };
    let package_a = spec_a.package();
    let package_b = spec_b.package();
    let archive_a = package_a.asset.source.size;
    let archive_b = package_b.asset.source.size;
    let unpacked_a = package_a.unpacked_bytes;
    let unpacked_b = package_b.unpacked_bytes;
    assert_eq!(unpacked_a, unpacked_b, "same-size synthetic payloads must match");
    let limit = archive_a + archive_b + 2 * unpacked_a + 2 * unpacked_b + 16_384;
    let barrier = library.join("real-distinct-barrier");
    let result_a = library.join("real-distinct-a.txt");
    let result_b = library.join("real-distinct-b.txt");
    let log_a = library.join("real-distinct-a.log");
    let log_b = library.join("real-distinct-b.log");
    let mut envs_a = worker_install_envs(library, spec_a, &result_a, true, limit);
    envs_a.push(("PLINTH_PH_BARRIER", barrier.display().to_string()));
    let mut envs_b = worker_install_envs(library, spec_b, &result_b, true, limit);
    envs_b.push(("PLINTH_PH_BARRIER", barrier.display().to_string()));
    let mut child_a = spawn_package_host_worker(&envs_a, &log_a);
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    fs::write(&barrier, b"go").unwrap();
    let (status_a, text_a) = wait_worker_result(&mut child_a, &result_a, &log_a);
    let (status_b, text_b) = wait_worker_result(&mut child_b, &result_b, &log_b);
    assert!(status_a.success() && status_b.success());
    let root_a = parse_install_root(&text_a);
    let root_b = parse_install_root(&text_b);
    assert_eq!(parse_install_calls(&text_a), 1, "worker A: {text_a}");
    assert_eq!(parse_install_calls(&text_b), 1, "worker B: {text_b}");
    assert_ne!(root_a, root_b);
    assert!(root_a.join(RECEIPT_FILE).is_file());
    assert!(root_b.join(RECEIPT_FILE).is_file());
    assert_existing_and_user_intact(&existing);
    let budget = Budget::new(library, 2_000_000);
    assert!(budget.claims().unwrap().is_empty(), "claims: {:?}", budget.claims().unwrap());
    assert_eq!(
        budget.used().unwrap(),
        archive_a + unpacked_a + archive_b + unpacked_b
    );
    assert_eq!(budget.dead_records().unwrap().count, 0);
    let charged = budget.charged_paths().unwrap();
    assert_eq!(charged.len(), 4, "charged paths: {charged:?}");
    for package in [&package_a, &package_b] {
        let retained = library
            .join(".strata-verified-archives")
            .join(package.asset.key.directory())
            .join(&package.asset.source.name);
        assert!(retained.is_file());
        assert!(library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()))
            .is_file());
    }
    no_proof_or_stage_leftovers(library);
}

#[test]
fn real_install_same_amount_replacement_preserves_new_owner_and_evidence() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let spec = PackageSpec {
        payload: "real process same-amount replacement payload",
        version: "0.1.77",
        build: "build-real-replace",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let record = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let marker = library.join("real-replace-marker");
    let release = library.join("real-replace-release");
    let result_a = library.join("real-replace-a.txt");
    let result_b = library.join("real-replace-b.txt");
    let log_a = library.join("real-replace-a.log");
    let log_b = library.join("real-replace-b.log");
    let limit = archive_bytes + 5 * unpacked + 16_384;
    let mut envs_a = worker_install_envs(library, spec, &result_a, true, limit);
    envs_a.extend([
        ("PLINTH_PH_HOOK", "pause_then_sabotage_dest".to_string()),
        ("PLINTH_PH_MARKER", marker.display().to_string()),
        ("PLINTH_PH_RELEASE", release.display().to_string()),
    ]);
    let mut child_a = spawn_package_host_worker(&envs_a, &log_a);
    wait_for_path(&marker, "paused install marker");
    let envs_b = vec![
        ("PLINTH_PH_MODE", "replace_same_amount".to_string()),
        ("PLINTH_PH_LIB", library.display().to_string()),
        ("PLINTH_PH_LIMIT", limit.to_string()),
        ("PLINTH_PH_TARGET", destination.display().to_string()),
        ("PLINTH_PH_BYTES", unpacked.to_string()),
        ("PLINTH_PH_RESULT", result_b.display().to_string()),
    ];
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    let (status_b, text_b) = wait_worker_result(&mut child_b, &result_b, &log_b);
    assert!(status_b.success());
    assert_eq!(text_b.trim(), format!("ok {unpacked}"), "replacement: {text_b}");
    fs::write(&release, b"go").unwrap();
    let (status_a, text_a) = wait_worker_result(&mut child_a, &result_a, &log_a);
    assert!(status_a.success());
    let text_a = text_a.trim();
    assert!(text_a.starts_with("err "), "install should fail on rollback: {text_a}");
    assert!(text_a.contains("rollback failed"), "{text_a}");
    assert!(text_a.contains("could not reverse payload charge claim"), "{text_a}");
    assert!(text_a.contains("no longer owns") || text_a.contains("ClaimLost"), "{text_a}");
    assert!(text_a.contains("preserved staging evidence"), "{text_a}");
    assert!(text_a.contains("preserved retained archive evidence"), "{text_a}");
    assert_eq!(
        fs::read(destination.join("user-kept.txt")).unwrap(),
        b"replacement kept"
    );
    assert!(!destination.join(RECEIPT_FILE).exists());
    assert!(retained.is_file());
    assert!(record.is_file());
    let stage_paths: Vec<_> = fs::read_dir(library)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with(".strata-package-").then(|| entry.path())
        })
        .collect();
    assert!(!stage_paths.is_empty(), "staging evidence must be preserved");
    assert_existing_and_user_intact(&existing);
    let budget = Budget::new(library, 2_000_000);
    let retained_key = budget_path_key(library, &retained).unwrap();
    let destination_key = budget_path_key(library, &destination).unwrap();
    let claims = budget.claims().unwrap();
    assert_eq!(claims.len(), 1, "claims after rollback failure: {claims:?}");
    assert_eq!(claims[0].to_key(), retained_key);
    assert_eq!(claims[0].bytes(), archive_bytes);
    let charged = budget.charged_paths().unwrap();
    assert_eq!(charged.len(), 2, "charged paths: {charged:?}");
    assert_eq!(
        charged.iter().find(|(key, _)| key == &destination_key).map(|(_, v)| *v),
        Some(unpacked),
        "same-amount replacement must not be moved/refunded: {charged:?}"
    );
    assert_eq!(
        charged.iter().find(|(key, _)| key == &retained_key).map(|(_, v)| *v),
        Some(archive_bytes)
    );
    assert_eq!(budget.used().unwrap(), archive_bytes + 2 * unpacked);
}

#[test]
fn real_install_process_killed_after_claim_reopens_recovers_and_retries() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let spec = PackageSpec {
        payload: "real process kill reopen payload",
        version: "0.1.77",
        build: "build-real-kill",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let record = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let limit = archive_bytes + 3 * unpacked + 16_384;
    let marker = library.join("real-kill-marker");
    let result_a = library.join("real-kill-a.txt");
    let log_a = library.join("real-kill-a.log");
    let mut envs_a = worker_install_envs(library, spec, &result_a, true, limit);
    envs_a.extend([
        ("PLINTH_PH_HOOK", "pause_forever".to_string()),
        ("PLINTH_PH_MARKER", marker.display().to_string()),
        ("PLINTH_PH_RELEASE", library.join("unused-release").display().to_string()),
    ]);
    let mut child_a = spawn_package_host_worker(&envs_a, &log_a);
    wait_for_path(&marker, "paused install marker before kill");
    child_a.kill().unwrap();
    let killed_status = child_a.wait().unwrap();
    assert!(!killed_status.success());
    assert!(!result_a.exists(), "killed worker must not report a completed result");
    assert!(!destination.exists());
    assert!(retained.is_file());
    assert!(record.is_file());
    let budget = Budget::new(library, 2_000_000);
    let claims = budget.claims().unwrap();
    assert_eq!(claims.len(), 2, "persisted claims after kill: {claims:?}");
    let destination_key = budget_path_key(library, &destination).unwrap();
    let retained_key = budget_path_key(library, &retained).unwrap();
    let payload_claim = claims.iter().find(|c| c.to_key() == destination_key).unwrap();
    let retained_claim = claims.iter().find(|c| c.to_key() == retained_key).unwrap();
    assert_eq!(payload_claim.bytes(), unpacked);
    assert!(payload_claim.from_key().starts_with(".strata-package-"));
    assert_eq!(retained_claim.bytes(), archive_bytes);
    assert!(retained_claim.from_key().starts_with(".strata-package-"));
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
    let stage_paths: Vec<_> = fs::read_dir(library)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with(".strata-package-").then(|| entry.path())
        })
        .collect();
    assert_eq!(stage_paths.len(), 1, "staging after kill: {stage_paths:?}");
    let dead = budget.dead_records().unwrap();
    assert_eq!(dead.count, 1, "unpublished destination charge is a visible dead record");
    assert_eq!(dead.bytes, unpacked);
    drop(budget);

    let result_b = library.join("real-kill-recover.txt");
    let log_b = library.join("real-kill-recover.log");
    let mut envs_b = vec![
        ("PLINTH_PH_MODE", "recover_kill".to_string()),
        ("PLINTH_PH_LIB", library.display().to_string()),
        ("PLINTH_PH_LIMIT", limit.to_string()),
        ("PLINTH_PH_RESULT", result_b.display().to_string()),
    ];
    envs_b.extend(spec.envs());
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    let (status_b, text_b) = wait_worker_result(&mut child_b, &result_b, &log_b);
    assert!(status_b.success());
    assert_eq!(text_b.trim(), "ok recovered=2 cleaned=true", "recovery: {text_b}");
    let recovered = Budget::new(library, 2_000_000);
    assert!(recovered.claims().unwrap().is_empty());
    assert!(recovered.charged_paths().unwrap().is_empty());
    assert_eq!(recovered.used().unwrap(), 0);
    assert_eq!(recovered.dead_records().unwrap().count, 0);
    assert!(!retained.exists());
    assert!(!record.exists());
    assert!(!destination.exists());
    no_proof_or_stage_leftovers(library);
    assert_existing_and_user_intact(&existing);

    let result_c = library.join("real-kill-retry.txt");
    let log_c = library.join("real-kill-retry.log");
    let envs_c = worker_install_envs(library, spec, &result_c, true, limit);
    let mut child_c = spawn_package_host_worker(&envs_c, &log_c);
    let (status_c, text_c) = wait_worker_result(&mut child_c, &result_c, &log_c);
    assert!(status_c.success());
    let installed_root = parse_install_root(&text_c);
    assert_eq!(parse_install_calls(&text_c), 1, "retry: {text_c}");
    assert_eq!(installed_root, destination);
    assert!(installed_root.join(RECEIPT_FILE).is_file());
    let final_budget = Budget::new(library, 2_000_000);
    assert!(final_budget.claims().unwrap().is_empty());
    assert_eq!(final_budget.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(final_budget.dead_records().unwrap().count, 0);
    assert_eq!(final_budget.charged_paths().unwrap().len(), 2);
    assert_existing_and_user_intact(&existing);
    no_proof_or_stage_leftovers(library);
}

struct CancelWhenProofStarts {
    library: PathBuf,
}

impl Progress for CancelWhenProofStarts {
    fn event(&self, _: crate::adapter::ProgressEvent) {}

    fn cancelled(&self) -> bool {
        fs::read_dir(&self.library)
            .map(|entries| {
                entries.filter_map(|entry| entry.ok()).any(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with(".strata-archive-proof-")
                })
            })
            .unwrap_or(false)
    }
}

#[test]
fn cancel_during_archive_proof_aborts_executable_and_control_staging() {
    for control in [false, true] {
        let existing = existing_library_with_user_file();
        let library = existing.synthetic.lib.path().to_path_buf();
        let package = if control {
            synthetic_control_archive_package(
                b"proof cancellation control payload",
                "0.1.77",
                "v0.2.30",
            )
        } else {
            synthetic_archive_package(
                b"proof cancellation engine payload",
                "0.1.77",
                "build-proof-cancel",
                "v0.2.30",
            )
        };
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let destination = library
            .join("engines/strata")
            .join(package.asset.key.directory());
        let retained = library
            .join(".strata-verified-archives")
            .join(package.asset.key.directory())
            .join(&package.asset.source.name);
        let record = library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()));
        let budget = Budget::new(
            &library,
            package.asset.source.size + 2 * package.unpacked_bytes + 8192,
        );
        let sink = CancelWhenProofStarts {
            library: library.clone(),
        };
        let (result, _) = install_archive_package(
            &library,
            &doc,
            &package,
            Some(budget.clone()),
            &sink,
            true,
        );
        let error = result.unwrap_err();
        assert!(
            error.to_string().to_lowercase().contains("cancel"),
            "control={control}: expected cancellation, got {error}"
        );
        assert!(
            !destination.exists(),
            "control={control}: cancelled install published the destination"
        );
        assert!(!retained.exists(), "control={control}: retained archive left");
        assert!(!record.exists(), "control={control}: verification record left");
        assert_existing_and_user_intact(&existing);
        assert_eq!(budget.used().unwrap(), 0, "control={control}");
        assert!(budget.claims().unwrap().is_empty(), "control={control}");
        assert!(
            budget.charged_paths().unwrap().is_empty(),
            "control={control}: {:?}",
            budget.charged_paths().unwrap()
        );
        assert_eq!(budget.dead_records().unwrap().count, 0, "control={control}");
        no_proof_or_stage_leftovers(&library);
    }
}

#[test]
fn publication_not_retracted_preserves_payload_accounting_and_recovery_evidence() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path().to_path_buf();
    let package = synthetic_archive_package(
        b"publication not retracted payload",
        "0.1.77",
        "build-not-retracted",
        "v0.2.30",
    );
    let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let record = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let hook_destination = destination.clone();
    crate::strata::packages::set_after_publish_rename_hook(move || {
        fs::write(
            hook_destination.join("concurrent-extra.txt"),
            b"concurrent extra content",
        )
        .unwrap();
    });
    let budget = Budget::new(&library, archive_bytes + 3 * unpacked + 8192);
    let (result, _) = install_archive_package(
        &library,
        &doc,
        &package,
        Some(budget.clone()),
        &NoProgress,
        true,
    );
    crate::strata::packages::clear_after_publish_rename_hook();
    let error = result.unwrap_err();
    let text = error.to_string();
    assert!(text.contains("cannot retract package"), "{text}");
    assert!(text.contains("left in place"), "{text}");
    assert!(text.contains("preserved payload charge claim"), "{text}");
    assert!(text.contains("preserved retained archive charge claim"), "{text}");
    assert!(text.contains("preserved staging evidence"), "{text}");
    assert!(text.contains("preserved verification record"), "{text}");
    assert!(destination.is_dir());
    assert!(destination.join(RECEIPT_FILE).is_file());
    assert_eq!(
        fs::read(destination.join("strata.exe")).unwrap(),
        b"publication not retracted payload"
    );
    assert_eq!(
        fs::read(destination.join("concurrent-extra.txt")).unwrap(),
        b"concurrent extra content"
    );
    assert!(retained.is_file());
    assert!(record.is_file());
    let stage_paths: Vec<_> = fs::read_dir(&library)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with(".strata-package-").then(|| entry.path())
        })
        .collect();
    assert_eq!(stage_paths.len(), 1, "preserved staging: {stage_paths:?}");
    assert!(stage_paths[0].is_dir());
    assert_existing_and_user_intact(&existing);
    let budget_inspect = Budget::new(&library, 2_000_000);
    let destination_key = budget_path_key(&library, &destination).unwrap();
    let retained_key = budget_path_key(&library, &retained).unwrap();
    let claims = budget_inspect.claims().unwrap();
    assert_eq!(claims.len(), 2, "claims: {claims:?}");
    let payload_claim = claims
        .iter()
        .find(|claim| claim.to_key() == destination_key)
        .expect("payload claim");
    let retained_claim = claims
        .iter()
        .find(|claim| claim.to_key() == retained_key)
        .expect("retained archive claim");
    assert_eq!(payload_claim.bytes(), unpacked);
    assert!(payload_claim.from_key().starts_with(".strata-package-"));
    assert_eq!(retained_claim.bytes(), archive_bytes);
    assert!(retained_claim.from_key().starts_with(".strata-package-"));
    let charged = budget_inspect.charged_paths().unwrap();
    assert_eq!(charged.len(), 2, "charged: {charged:?}");
    assert_eq!(
        charged
            .iter()
            .find(|(key, _)| key == &destination_key)
            .map(|(_, value)| *value),
        Some(unpacked)
    );
    assert_eq!(
        charged
            .iter()
            .find(|(key, _)| key == &retained_key)
            .map(|(_, value)| *value),
        Some(archive_bytes)
    );
    assert_eq!(budget_inspect.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(budget_inspect.dead_records().unwrap().count, 0);
}

fn synthetic_tar_gz_archive_package(
    payload: &[u8],
    version: &str,
    build: &str,
    tag: &str,
) -> SyntheticArchivePackage {
    let source = tempdir().unwrap();
    let root = source.path().join("root");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("strata.exe"), payload).unwrap();
    let exe_sha = crate::download::sha256_file(&root.join("strata.exe")).unwrap();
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
        "files": [{"path": "strata.exe", "bytes": payload.len(), "sha256": exe_sha}]
    });
    fs::write(
        root.join("engine-component.json"),
        serde_json::to_vec(&manifest).unwrap(),
    )
    .unwrap();
    let candidate = crate::strata::packages::inspect(&root, "windows-x86_64").unwrap();
    let unpacked_bytes: u64 = candidate.files().iter().map(|file| file.bytes).sum();
    let name = format!("strata-engine-{version}-windows-x86_64-cuda-cuda13.tar.gz");
    let archive_path = source.path().join(&name);
    {
        let gz = flate2::write::GzEncoder::new(
            File::create(&archive_path).unwrap(),
            flate2::Compression::fast(),
        );
        let mut builder = tar::Builder::new(gz);
        for file in candidate.files() {
            let bytes = fs::read(root.join(&file.path)).unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, &file.path, bytes.as_slice())
                .unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap();
    }
    let archive = fs::read(&archive_path).unwrap();
    let archive_sha = hex::encode(Sha256::digest(&archive));
    let source = Producer {
        tag: tag.into(),
        name: name.clone(),
        url: format!("https://github.com/Niko1221/Strata/releases/download/{tag}/{name}"),
        size: archive.len() as u64,
        sha256: archive_sha.clone(),
    };
    let asset = Asset {
        key: candidate.key().clone(),
        source,
        min_runtime: None,
        feed: Feed::Main,
        release: tag.into(),
        sequence: 1,
        feed_sha256: hex::encode(Sha256::digest(b"feed")),
        archs: vec!["sm_89".into()],
    };
    let target = TargetFile {
        name: name.clone(),
        url: asset.source.url.clone(),
        size: asset.source.size,
        sha256: Some(archive_sha.clone()),
        trust: ChecksumTrust::SignedManifest,
    };
    let entry = SyntheticEntry {
        version: version.into(),
        tag: tag.into(),
        name,
        size: asset.source.size,
        sha256: archive_sha,
    };
    SyntheticArchivePackage {
        asset,
        target,
        archive,
        unpacked_bytes,
        entry,
    }
}

fn package_staging_dirs(library: &Path) -> Vec<PathBuf> {
    fs::read_dir(library)
        .unwrap()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            name.starts_with(".strata-package-").then(|| entry.path())
        })
        .collect()
}

#[test]
fn budget_peak_tar_gz_counts_only_verified_file_bytes() {
    for charge_download in [true, false] {
        let existing = existing_library_with_user_file();
        let library = existing.synthetic.lib.path().to_path_buf();
        let package = synthetic_tar_gz_archive_package(
            b"tar headroom inert payload that exceeds tar header overhead",
            "0.1.77",
            "build-tar-peak",
            "v0.2.30",
        );
        let doc = synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let archive_bytes = package.asset.source.size;
        let unpacked_bytes = package.unpacked_bytes;
        let peak = archive_bytes + 2 * unpacked_bytes;

        let exact = Budget::new(&library, peak);
        let (result, downloader) = install_archive_package(
            &library,
            &doc,
            &package,
            Some(exact.clone()),
            &NoProgress,
            charge_download,
        );
        let installed = result.unwrap_or_else(|error| {
            panic!("tar.gz install at exact peak failed (charge_download={charge_download}): {error}")
        });
        assert_eq!(installed.key, package.asset.key);
        assert_eq!(downloader.calls.load(Ordering::SeqCst), 1);
        assert_eq!(exact.used().unwrap(), archive_bytes + unpacked_bytes);
        assert!(installed.root.join(RECEIPT_FILE).is_file());
        assert!(library
            .join(".strata-verified-archives")
            .join(package.asset.key.directory())
            .join(&package.asset.source.name)
            .is_file());
        assert!(library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()))
            .is_file());
        assert!(exact.claims().unwrap().is_empty());
        assert_eq!(exact.dead_records().unwrap().count, 0);
        assert_existing_and_user_intact(&existing);
        no_proof_or_stage_leftovers(&library);

        let insufficient_existing = existing_library_with_user_file();
        let insufficient_library = insufficient_existing.synthetic.lib.path().to_path_buf();
        let insufficient_doc =
            synthetic_doc(Some("2099-01-01T00:00:00Z"), &[package.entry.clone()]);
        let insufficient = Budget::new(&insufficient_library, peak - 1);
        let (result, _) = install_archive_package(
            &insufficient_library,
            &insufficient_doc,
            &package,
            Some(insufficient.clone()),
            &NoProgress,
            charge_download,
        );
        let error = result.unwrap_err();
        assert!(error.to_string().contains("Disk budget"), "{error}");
        assert_eq!(insufficient.used().unwrap(), 0);
        assert!(insufficient.claims().unwrap().is_empty());
        assert_eq!(insufficient.dead_records().unwrap().count, 0);
        assert_existing_and_user_intact(&insufficient_existing);
        assert!(!insufficient_library
            .join("engines/strata")
            .join(package.asset.key.directory())
            .exists());
        assert!(!insufficient_library
            .join(".strata-verified-archives")
            .join(package.asset.key.directory())
            .exists());
        assert!(!insufficient_library
            .join(".strata-verifications")
            .join(format!("{}.json", package.asset.key.directory()))
            .exists());
        no_proof_or_stage_leftovers(&insufficient_library);
    }
}

#[test]
fn real_install_process_killed_after_claim_retries_directly() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let spec = PackageSpec {
        payload: "real process kill direct retry payload",
        version: "0.1.77",
        build: "build-real-direct",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let marker = library.join("real-direct-kill-marker");
    let result_a = library.join("real-direct-kill-a.txt");
    let log_a = library.join("real-direct-kill-a.log");
    let result_b = library.join("real-direct-kill-b.txt");
    let log_b = library.join("real-direct-kill-b.log");
    let limit = archive_bytes + 3 * unpacked + 16_384;
    let mut envs_a = worker_install_envs(library, spec, &result_a, true, limit);
    envs_a.extend([
        ("PLINTH_PH_HOOK", "pause_forever".to_string()),
        ("PLINTH_PH_MARKER", marker.display().to_string()),
        ("PLINTH_PH_RELEASE", library.join("unused-direct-release").display().to_string()),
    ]);
    let mut child_a = spawn_package_host_worker(&envs_a, &log_a);
    wait_for_path(&marker, "paused install marker before direct retry");
    child_a.kill().unwrap();
    assert!(!child_a.wait().unwrap().success());
    assert!(!result_a.exists());
    assert!(!destination.exists());
    let budget = Budget::new(library, 2_000_000);
    assert_eq!(budget.claims().unwrap().len(), 2);
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
    drop(budget);

    let envs_b = worker_install_envs(library, spec, &result_b, true, limit);
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    let (status_b, text_b) = wait_worker_result(&mut child_b, &result_b, &log_b);
    assert!(status_b.success());
    let root_b = parse_install_root(&text_b);
    assert_eq!(root_b, destination, "direct retry failed: {text_b}");
    assert_eq!(parse_install_calls(&text_b), 1, "direct retry: {text_b}");
    assert!(destination.join(RECEIPT_FILE).is_file());
    assert_existing_and_user_intact(&existing);
    let final_budget = Budget::new(library, 2_000_000);
    assert!(final_budget.claims().unwrap().is_empty(), "claims: {:?}", final_budget.claims().unwrap());
    assert_eq!(final_budget.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(final_budget.dead_records().unwrap().count, 0);
    let charged = final_budget.charged_paths().unwrap();
    assert_eq!(charged.len(), 2, "charged: {charged:?}");
    let destination_key = budget_path_key(library, &destination).unwrap();
    let retained_key = budget_path_key(library, &retained).unwrap();
    assert_eq!(
        charged.iter().find(|(key, _)| key == &destination_key).map(|(_, v)| *v),
        Some(unpacked)
    );
    assert_eq!(
        charged.iter().find(|(key, _)| key == &retained_key).map(|(_, v)| *v),
        Some(archive_bytes)
    );
    no_proof_or_stage_leftovers(library);
}

#[test]
fn interrupted_install_reconciliation_preserves_unexpected_staging_file_and_claims() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path().to_path_buf();
    let spec = PackageSpec {
        payload: "interrupted ambiguous staging payload",
        version: "0.1.77",
        build: "build-interrupt-extra",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let marker = library.join("interrupt-extra-marker");
    let result_a = library.join("interrupt-extra-a.txt");
    let log_a = library.join("interrupt-extra-a.log");
    let result_b = library.join("interrupt-extra-b.txt");
    let log_b = library.join("interrupt-extra-b.log");
    let limit = archive_bytes + 3 * unpacked + 16_384;
    let mut envs_a = worker_install_envs(&library, spec, &result_a, true, limit);
    envs_a.extend([
        ("PLINTH_PH_HOOK", "pause_forever".to_string()),
        ("PLINTH_PH_MARKER", marker.display().to_string()),
        ("PLINTH_PH_RELEASE", library.join("unused-extra-release").display().to_string()),
    ]);
    let mut child_a = spawn_package_host_worker(&envs_a, &log_a);
    wait_for_path(&marker, "paused install marker before staging mutation");
    child_a.kill().unwrap();
    assert!(!child_a.wait().unwrap().success());
    let stages = package_staging_dirs(&library);
    assert_eq!(stages.len(), 1, "stages: {stages:?}");
    let stage = stages[0].clone();
    let extra = stage.join("unpacked").join("concurrent-extra.txt");
    fs::write(&extra, b"concurrent staging content").unwrap();

    let envs_b = worker_install_envs(&library, spec, &result_b, true, limit);
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    let (status_b, text_b) = wait_worker_result(&mut child_b, &result_b, &log_b);
    assert!(status_b.success());
    let error = text_b.trim().strip_prefix("err ").unwrap_or_else(|| panic!("retry should refuse ambiguous staging: {text_b}"));
    assert!(error.contains("preserved") || error.contains("preserving"), "{error}");
    assert!(
        error.contains("occupancy") || error.contains("evidence") || error.contains("staging"),
        "{error}"
    );
    assert!(!destination.exists());
    assert_eq!(fs::read(&extra).unwrap(), b"concurrent staging content");
    assert!(retained.is_file());
    assert!(library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()))
        .is_file());
    assert_existing_and_user_intact(&existing);
    let budget = Budget::new(&library, 2_000_000);
    let claims = budget.claims().unwrap();
    assert_eq!(claims.len(), 2, "claims must remain preserved: {claims:?}");
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(budget.dead_records().unwrap().count, 1);
    let destination_key = budget_path_key(&library, &destination).unwrap();
    let charged = budget.charged_paths().unwrap();
    assert_eq!(
        charged.iter().find(|(key, _)| key == &destination_key).map(|(_, v)| *v),
        Some(unpacked)
    );
}

#[test]
fn interrupted_retry_preserves_concurrent_destination_file_without_deleting_it() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path().to_path_buf();
    let spec = PackageSpec {
        payload: "interrupted concurrent destination payload",
        version: "0.1.77",
        build: "build-interrupt-dest",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let marker = library.join("interrupt-dest-marker");
    let result_a = library.join("interrupt-dest-a.txt");
    let log_a = library.join("interrupt-dest-a.log");
    let result_b = library.join("interrupt-dest-b.txt");
    let log_b = library.join("interrupt-dest-b.log");
    let limit = archive_bytes + 3 * unpacked + 16_384;
    let mut envs_a = worker_install_envs(&library, spec, &result_a, true, limit);
    envs_a.extend([
        ("PLINTH_PH_HOOK", "pause_forever".to_string()),
        ("PLINTH_PH_MARKER", marker.display().to_string()),
        ("PLINTH_PH_RELEASE", library.join("unused-dest-release").display().to_string()),
    ]);
    let mut child_a = spawn_package_host_worker(&envs_a, &log_a);
    wait_for_path(&marker, "paused install marker before destination mutation");
    child_a.kill().unwrap();
    assert!(!child_a.wait().unwrap().success());
    fs::create_dir_all(&destination).unwrap();
    fs::write(destination.join("concurrent-owner.txt"), b"keep concurrent destination").unwrap();

    let envs_b = worker_install_envs(&library, spec, &result_b, true, limit);
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    let (status_b, text_b) = wait_worker_result(&mut child_b, &result_b, &log_b);
    assert!(status_b.success());
    let error = text_b.trim().strip_prefix("err ").unwrap_or_else(|| panic!("retry must refuse concurrent destination: {text_b}"));
    assert!(error.contains("left untouched") || error.contains("cannot be verified"), "{error}");
    assert_eq!(
        fs::read(destination.join("concurrent-owner.txt")).unwrap(),
        b"keep concurrent destination"
    );
    assert_eq!(package_staging_dirs(&library).len(), 1);
    assert!(retained.is_file());
    assert_existing_and_user_intact(&existing);
    let budget = Budget::new(&library, 2_000_000);
    assert_eq!(budget.claims().unwrap().len(), 2);
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
}

#[test]
fn unknown_destination_claim_without_staging_preserves_occupancy_and_diagnostic() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path();
    let spec = PackageSpec {
        payload: "foreign destination claim payload",
        version: "0.1.77",
        build: "build-foreign-claim",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let foreign = library.join(".strata-package-foreign/unpacked");
    fs::create_dir_all(&foreign).unwrap();
    fs::write(foreign.join("foreign.bin"), vec![7u8; unpacked as usize]).unwrap();
    let budget = Budget::new(library, 2_000_000);
    let tally = budget.begin("foreign owner", unpacked).unwrap();
    tally.wrote(unpacked).unwrap();
    tally.charge_path(&foreign.join("foreign.bin"), unpacked).unwrap();
    tally.finish().unwrap();
    let foreign_claim = budget.claim_charge_transfer(&foreign.join("foreign.bin"), &destination, unpacked).unwrap();
    assert_eq!(budget.claims().unwrap(), vec![foreign_claim.clone()]);
    let used_before = budget.used().unwrap();
    let charged_before = budget.charged_paths().unwrap();
    drop(budget);

    let result_b = library.join("foreign-retry.txt");
    let log_b = library.join("foreign-retry.log");
    let envs_b = worker_install_envs(library, spec, &result_b, true, 2_000_000);
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    let (status_b, text_b) = wait_worker_result(&mut child_b, &result_b, &log_b);
    assert!(status_b.success());
    let error = text_b.trim().strip_prefix("err ").unwrap_or_else(|| panic!("foreign claim retry should refuse: {text_b}"));
    assert!(
        error.contains("preserving") || error.contains("preserved") || error.contains("evidence"),
        "{error}"
    );
    assert!(!destination.exists());
    assert_existing_and_user_intact(&existing);
    let after = Budget::new(library, 2_000_000);
    assert_eq!(after.claims().unwrap(), vec![foreign_claim]);
    assert_eq!(after.used().unwrap(), used_before);
    assert_eq!(after.charged_paths().unwrap(), charged_before);
}

fn launch_hook_install(
    library: &Path,
    spec: PackageSpec,
    label: &str,
    hook: &str,
    limit: u64,
) -> std::process::Child {
    let marker = library.join(format!("{label}-marker"));
    let result = library.join(format!("{label}-result.txt"));
    let log = library.join(format!("{label}.log"));
    let release = library.join(format!("{label}-release"));
    let mut envs = worker_install_envs(library, spec, &result, true, limit);
    envs.extend([
        ("PLINTH_PH_HOOK", hook.to_string()),
        ("PLINTH_PH_MARKER", marker.display().to_string()),
        ("PLINTH_PH_RELEASE", release.display().to_string()),
    ]);
    let child = spawn_package_host_worker(&envs, &log);
    wait_for_path(&marker, label);
    child
}

fn kill_hook_child(mut child: std::process::Child) {
    child.kill().unwrap();
    assert!(!child.wait().unwrap().success());
}

fn retry_install_direct(
    library: &Path,
    spec: PackageSpec,
    label: &str,
    limit: u64,
) -> (std::process::ExitStatus, String) {
    let result = library.join(format!("{label}-result.txt"));
    let log = library.join(format!("{label}.log"));
    let envs = worker_install_envs(library, spec, &result, true, limit);
    let mut child = spawn_package_host_worker(&envs, &log);
    wait_worker_result(&mut child, &result, &log)
}

fn store_staging_dirs(library: &Path) -> Vec<PathBuf> {
    let locks = library.join(".locks");
    let Ok(entries) = fs::read_dir(&locks) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().to_string();
            (name.starts_with(".strata-") && entry.path().is_dir()).then(|| entry.path())
        })
        .collect()
}

#[test]
fn real_install_process_killed_after_retained_claim_retries_directly() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path().to_path_buf();
    let spec = PackageSpec {
        payload: "retained claim phase inert payload",
        version: "0.1.77",
        build: "build-retain-claim-phase",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let record = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let limit = archive_bytes + 3 * unpacked + 32_768;
    let child = launch_hook_install(
        &library,
        spec,
        "retain-claim",
        "pause_after_retained_claim",
        limit,
    );
    kill_hook_child(child);
    assert!(!destination.exists());
    assert!(!retained.exists());
    assert!(!record.exists());
    let stages = package_staging_dirs(&library);
    assert_eq!(stages.len(), 1, "stages: {stages:?}");
    assert!(stages[0].join("unpacked").is_dir());
    assert!(stages[0].join(&package.asset.source.name).is_file());
    let budget = Budget::new(&library, 2_000_000);
    let retained_key = budget_path_key(&library, &retained).unwrap();
    let claims = budget.claims().unwrap();
    assert_eq!(claims.len(), 1, "claims: {claims:?}");
    assert_eq!(claims[0].to_key(), retained_key);
    assert_eq!(claims[0].bytes(), archive_bytes);
    assert!(claims[0].from_key().starts_with(".strata-package-"));
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
    let dead = budget.dead_records().unwrap();
    assert!(dead.count >= 1, "missing retained target must be reported: {dead:?}");
    drop(budget);

    let (status, text) = retry_install_direct(&library, spec, "retain-claim-retry", limit);
    assert!(status.success());
    let root = parse_install_root(&text);
    assert_eq!(root, destination);
    assert_eq!(parse_install_calls(&text), 1, "{text}");
    assert!(destination.join(RECEIPT_FILE).is_file());
    assert!(retained.is_file());
    assert!(record.is_file());
    assert_existing_and_user_intact(&existing);
    let final_budget = Budget::new(&library, 2_000_000);
    assert!(final_budget.claims().unwrap().is_empty());
    assert_eq!(final_budget.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(final_budget.dead_records().unwrap().count, 0);
    assert_eq!(final_budget.charged_paths().unwrap().len(), 2);
    no_proof_or_stage_leftovers(&library);
}

#[test]
fn real_install_process_killed_after_retained_move_before_record_retries_directly() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path().to_path_buf();
    let spec = PackageSpec {
        payload: "retained move before record inert payload",
        version: "0.1.77",
        build: "build-retained-move-phase",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let record = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let limit = archive_bytes + 3 * unpacked + 32_768;
    let child = launch_hook_install(
        &library,
        spec,
        "retained-move",
        "pause_after_retained_move",
        limit,
    );
    kill_hook_child(child);
    assert!(!destination.exists());
    assert!(!record.exists());
    assert!(retained.is_file());
    let stages = package_staging_dirs(&library);
    assert_eq!(stages.len(), 1, "stages: {stages:?}");
    assert!(stages[0].join("unpacked").is_dir());
    assert!(!stages[0].join(&package.asset.source.name).exists());
    let budget = Budget::new(&library, 2_000_000);
    let retained_key = budget_path_key(&library, &retained).unwrap();
    let claims = budget.claims().unwrap();
    assert_eq!(claims.len(), 1, "claims: {claims:?}");
    assert_eq!(claims[0].to_key(), retained_key);
    assert_eq!(claims[0].bytes(), archive_bytes);
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
    drop(budget);

    let (status, text) = retry_install_direct(&library, spec, "retained-move-retry", limit);
    assert!(status.success());
    let root = parse_install_root(&text);
    assert_eq!(root, destination);
    assert_eq!(parse_install_calls(&text), 1, "{text}");
    assert_existing_and_user_intact(&existing);
    let final_budget = Budget::new(&library, 2_000_000);
    assert!(final_budget.claims().unwrap().is_empty());
    assert_eq!(final_budget.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(final_budget.dead_records().unwrap().count, 0);
    assert_eq!(final_budget.charged_paths().unwrap().len(), 2);
    assert!(retained.is_file());
    assert!(record.is_file());
    no_proof_or_stage_leftovers(&library);
}

#[test]
fn real_install_process_killed_after_record_before_payload_claim_retries_directly() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path().to_path_buf();
    let spec = PackageSpec {
        payload: "record phase before payload claim inert payload",
        version: "0.1.77",
        build: "build-record-phase",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let record = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let limit = archive_bytes + 3 * unpacked + 32_768;
    let child = launch_hook_install(
        &library,
        spec,
        "record-phase",
        "pause_after_record",
        limit,
    );
    kill_hook_child(child);
    assert!(!destination.exists());
    assert!(retained.is_file());
    assert!(record.is_file());
    let stages = package_staging_dirs(&library);
    assert_eq!(stages.len(), 1, "stages: {stages:?}");
    let budget = Budget::new(&library, 2_000_000);
    let retained_key = budget_path_key(&library, &retained).unwrap();
    let claims = budget.claims().unwrap();
    assert_eq!(claims.len(), 1, "claims: {claims:?}");
    assert_eq!(claims[0].to_key(), retained_key);
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
    drop(budget);

    let (status, text) = retry_install_direct(&library, spec, "record-phase-retry", limit);
    assert!(status.success());
    let root = parse_install_root(&text);
    assert_eq!(root, destination);
    assert_eq!(parse_install_calls(&text), 1, "{text}");
    assert_existing_and_user_intact(&existing);
    let final_budget = Budget::new(&library, 2_000_000);
    assert!(final_budget.claims().unwrap().is_empty());
    assert_eq!(final_budget.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(final_budget.dead_records().unwrap().count, 0);
    assert_eq!(final_budget.charged_paths().unwrap().len(), 2);
    no_proof_or_stage_leftovers(&library);
}

#[test]
fn real_install_process_killed_with_store_hardlinks_retains_surviving_charge() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path().to_path_buf();
    let spec = PackageSpec {
        payload: "store hardlink survival inert payload",
        version: "0.1.77",
        build: "build-store-links-phase",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let limit = archive_bytes + 4 * unpacked + 65_536;
    let child = launch_hook_install(
        &library,
        spec,
        "store-links",
        "pause_after_store_hardlinks",
        limit,
    );
    kill_hook_child(child);
    assert!(!destination.exists());
    assert!(retained.is_file());
    let stages = package_staging_dirs(&library);
    assert_eq!(stages.len(), 1, "stages: {stages:?}");
    let old_stage = stages[0].clone();
    let old_exe = old_stage.join("unpacked").join("strata.exe");
    assert!(old_exe.is_file());
    let store_stages = store_staging_dirs(&library);
    assert!(!store_stages.is_empty(), "expected store staging hardlink dir");
    let linked_store = store_stages
        .iter()
        .find(|dir| dir.join("package").join("strata.exe").is_file())
        .expect("store staging package hardlink");
    assert!(
        plinth_runtime::link_count(&old_exe).unwrap_or(0) >= 2,
        "payload file should have a surviving hard link"
    );
    let budget = Budget::new(&library, 2_000_000);
    let destination_key = budget_path_key(&library, &destination).unwrap();
    let claims = budget.claims().unwrap();
    assert_eq!(claims.len(), 2, "claims: {claims:?}");
    assert_eq!(budget.used().unwrap(), archive_bytes + unpacked);
    let dead = budget.dead_records().unwrap();
    assert_eq!(dead.count, 1, "unpublished destination charge should be visible");
    assert_eq!(dead.bytes, unpacked);
    assert!(budget
        .charged_paths()
        .unwrap()
        .iter()
        .any(|(key, bytes)| key == &destination_key && *bytes == unpacked));
    drop(budget);

    let (status, text) = retry_install_direct(&library, spec, "store-links-retry", limit);
    assert!(status.success(), "retry failed: {text}");
    let root = parse_install_root(&text);
    assert_eq!(root, destination);
    assert_eq!(parse_install_calls(&text), 1, "{text}");
    assert_existing_and_user_intact(&existing);
    let final_budget = Budget::new(&library, 2_000_000);
    assert!(final_budget.claims().unwrap().is_empty());
    assert_eq!(
        final_budget.used().unwrap(),
        archive_bytes + 2 * unpacked,
        "surviving old hardlinked payload must remain charged"
    );
    assert_eq!(final_budget.charged_paths().unwrap().len(), 3);
    assert!(old_exe.is_file(), "old hardlinked payload must be preserved");
    assert!(linked_store.is_dir(), "store staging must not be deleted");
    assert!(destination.join(RECEIPT_FILE).is_file());
    assert_eq!(package_staging_dirs(&library), vec![old_stage]);
}

#[test]
fn real_install_recovery_killed_twice_then_retries_directly() {
    let existing = existing_library_with_user_file();
    let library = existing.synthetic.lib.path().to_path_buf();
    let spec = PackageSpec {
        payload: "double interruption recovery inert payload",
        version: "0.1.77",
        build: "build-double-kill",
        tag: "v0.2.30",
    };
    let package = spec.package();
    let archive_bytes = package.asset.source.size;
    let unpacked = package.unpacked_bytes;
    let destination = library
        .join("engines/strata")
        .join(package.asset.key.directory());
    let retained = library
        .join(".strata-verified-archives")
        .join(package.asset.key.directory())
        .join(&package.asset.source.name);
    let record = library
        .join(".strata-verifications")
        .join(format!("{}.json", package.asset.key.directory()));
    let limit = archive_bytes + 4 * unpacked + 65_536;
    let child_a = launch_hook_install(&library, spec, "double-a", "pause_forever", limit);
    kill_hook_child(child_a);
    assert!(!destination.exists());
    let stages = package_staging_dirs(&library);
    assert_eq!(stages.len(), 1, "stages after first kill: {stages:?}");

    let marker_b = library.join("double-b-marker");
    let result_b = library.join("double-b-result.txt");
    let log_b = library.join("double-b.log");
    let release_b = library.join("double-b-release");
    let mut envs_b = worker_install_envs(&library, spec, &result_b, true, limit);
    envs_b.extend([
        ("PLINTH_PH_HOOK", "pause_after_recovery_cleanup".to_string()),
        ("PLINTH_PH_MARKER", marker_b.display().to_string()),
        ("PLINTH_PH_RELEASE", release_b.display().to_string()),
    ]);
    let mut child_b = spawn_package_host_worker(&envs_b, &log_b);
    wait_for_path(&marker_b, "recovery second interruption marker");
    child_b.kill().unwrap();
    assert!(!child_b.wait().unwrap().success());
    assert!(!result_b.exists());
    assert!(!destination.exists());
    assert!(retained.is_file());
    assert!(record.is_file());
    assert!(package_staging_dirs(&library).is_empty());
    let after_b = Budget::new(&library, 2_000_000);
    let retained_key = budget_path_key(&library, &retained).unwrap();
    let claims = after_b.claims().unwrap();
    assert_eq!(claims.len(), 1, "claims after second kill: {claims:?}");
    assert_eq!(claims[0].to_key(), retained_key);
    assert_eq!(claims[0].bytes(), archive_bytes);
    assert_eq!(after_b.used().unwrap(), archive_bytes);
    assert_eq!(after_b.dead_records().unwrap().count, 0);
    drop(after_b);

    let (status, text) = retry_install_direct(&library, spec, "double-c", limit);
    assert!(status.success(), "third retry failed: {text}");
    let root = parse_install_root(&text);
    assert_eq!(root, destination);
    assert_eq!(parse_install_calls(&text), 1, "{text}");
    assert!(destination.join(RECEIPT_FILE).is_file());
    assert_existing_and_user_intact(&existing);
    let final_budget = Budget::new(&library, 2_000_000);
    assert!(final_budget.claims().unwrap().is_empty());
    assert_eq!(final_budget.used().unwrap(), archive_bytes + unpacked);
    assert_eq!(final_budget.dead_records().unwrap().count, 0);
    assert_eq!(final_budget.charged_paths().unwrap().len(), 2);
    no_proof_or_stage_leftovers(&library);
}
