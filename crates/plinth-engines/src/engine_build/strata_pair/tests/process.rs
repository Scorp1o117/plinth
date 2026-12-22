//! Re-enter only this test binary. No engine, shell, network or signing operation.
use super::*;
use std::{
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const ROLE: &str = "PLINTH_TEST_STRATA_PAIR_CHILD";
const CASE: &str = "engine_build::strata_pair::tests::process::contended_pair_rechecks_then_releases_to_successor";

// Bound waits and reap our child even when the parent assertion fails.
struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Worker {
    fn spawn(role: &str, root: &Path, a: &Activation, next: &Activation) -> Self {
        let mut child = Self(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", CASE, "--test-threads=1"])
                .env(ROLE, role)
                .current_dir(root)
                .stdin(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        serde_json::to_writer(child.0.stdin.take().unwrap(), &(root, a, next)).unwrap();
        child
    }

    fn wait_for(&mut self, signal: Option<&Path>) {
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                assert!(signal.is_none() && status.success(), "unexpected child exit {status}");
                return;
            }
            if signal.is_some_and(Path::is_file) {
                return;
            }
            assert!(Instant::now() < until, "pair worker timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn assert_contended(root: &Path, a: &Activation) {
    let mut names = vec![location(a).file_name().unwrap().to_str().unwrap().to_owned()];
    for key in [&a.package.key, &control(a).unwrap().key] {
        let dir = key.directory();
        assert_locked(root.join(".locks/package-host").join(format!("{dir}.lock")));
        names.push(dir);
    }
    for name in names {
        let hash = plinth_core::hash::sha256_bytes(format!("strata\0{name}").as_bytes());
        assert_locked(root.join(".locks/imports").join(format!("strata-{hash}.lock")));
    }
}

fn assert_locked(path: PathBuf) {
    let file = File::options().read(true).write(true).open(&path).unwrap();
    assert!(matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)), "{path:?}");
}

fn child(role: &str) {
    let (root, a, next): (PathBuf, Activation, Activation) =
        serde_json::from_reader(std::io::stdin().lock()).unwrap();
    assert_eq!(fs::canonicalize(&root).unwrap(), fs::canonicalize(".").unwrap());
    let host = FakeHost::default();
    let store = Store::new(&root, &host).unwrap();
    let m = manifest();
    match role {
        "contender" => {
            assert_contended(&root, &a);
            File::create_new(root.join("contended")).unwrap();
            // The parent replaces Python while holding the guard. Only a
            // post-lock physical identity check can see this same-byte swap.
            let err = reopen_in(&store, &a, CUDA, &m).err().expect("stale row accepted");
            assert!(err.to_string().contains("registration changed"), "{err}");
            assert!(register_in(&store, &a, CUDA, &m).is_err());
            File::create_new(root.join("rejected")).unwrap();
        }
        "successor" => {
            let guard = reopen_in(&store, &a, CUDA, &m).unwrap();
            guard.recheck_in(&store).unwrap();
            drop(guard);
            register_in(&store, &next, CUDA, &m).unwrap();
            let guard = reopen_in(&store, &next, CUDA, &m).unwrap();
            guard.recheck_in(&store).unwrap();
            drop(guard);
            let state = store.activate(&a.package.key.track, 1, next).unwrap();
            assert_eq!(state.generation, 2);
        }
        _ => panic!("unexpected worker role"),
    }
}

#[test]
fn contended_pair_rechecks_then_releases_to_successor() {
    if let Ok(role) = std::env::var(ROLE) {
        return child(&role);
    }
    setup(|s, a, m, root| {
        let next = installed_pair(s, &root.join("next"), "one", "0.1.86");
        assert_eq!(a.package, next.package);
        assert_ne!(a.control, next.control);
        register_in(s, a, CUDA, m).unwrap();
        let track = &a.package.key.track;
        let initial = s.activate(track, 0, a.clone()).unwrap();
        let old = location(a).join(ENGINE_JSON);
        let original = fs::read(&old).unwrap();
        let guard = reopen_in(s, a, CUDA, m).unwrap();
        let mut waiting = Worker::spawn("contender", root, a, &next);
        waiting.wait_for(Some(&root.join("contended")));
        let python = &guard.build().components["python"];
        let backup = root.join("original-python");
        fs::rename(python, &backup).unwrap();
        fs::copy(&backup, python).unwrap();
        s.assess(a).unwrap();
        assert!(guard.recheck_in(s).is_err());
        assert!(waiting.0.try_wait().unwrap().is_none());
        drop(guard);
        waiting.wait_for(None);
        assert!(root.join("rejected").is_file());
        assert_eq!(s.state(track).unwrap(), initial);
        assert_eq!(fs::read(&old).unwrap(), original);

        let python = control(a).unwrap().root.join("python/python.exe");
        fs::remove_file(&python).unwrap();
        fs::rename(backup, &python).unwrap();
        Worker::spawn("successor", root, a, &next).wait_for(None);
        let successor = s.state(track).unwrap();
        assert_eq!(successor.generation, 2);
        assert_eq!(successor.active.as_ref(), Some(&next));
        assert_eq!(successor.previous.as_ref(), Some(a));
        let path = location(&next).join(ENGINE_JSON);
        let after = (identity(&path).unwrap(), fs::read(&path).unwrap());
        assert!(s.rollback(track, initial.generation).is_err());
        let stale = tempfile::tempdir_in(root).unwrap();
        fs::write(stale.path().join(ENGINE_JSON), &original).unwrap();
        let (_locks, dir) = acquire(s, &next, CUDA).unwrap();
        assert!(commit(stale.path(), &dir).is_err());
        drop(_locks);
        assert_eq!((identity(&path).unwrap(), fs::read(&path).unwrap()), after);
        assert_eq!(s.state(track).unwrap(), successor);
        assert_eq!(fs::read(&old).unwrap(), original);
        reopen_in(s, &next, CUDA, m).unwrap().recheck_in(s).unwrap();
    });
}

const HIP_ROLE: &str = "PLINTH_TEST_STRATA_PAIR_HIP_CHILD";
const HIP_CASE: &str = "engine_build::strata_pair::tests::process::dual_hip_alias_pair_reopens_across_processes";

fn spawn_hip(root: &Path, a: &Activation, first: Backend, second: Backend) -> Child {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", HIP_CASE, "--test-threads=1"])
        .env(HIP_ROLE, "1")
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), &(root, a, first, second)).unwrap();
    child
}

fn hip_child() {
    let (root, a, first, second): (PathBuf, Activation, Backend, Backend) =
        serde_json::from_reader(std::io::stdin().lock()).unwrap();
    assert_eq!(fs::canonicalize(&root).unwrap(), fs::canonicalize(".").unwrap());
    let host = FakeHost::default();
    let store = Store::new(&root, &host).unwrap();
    let m = manifest();
    assert!(reopen_in(&store, &a, first, &m).is_err());
    assert!(register_in(&store, &a, first, &m).unwrap().is_some());
    let dir = location(&a);
    let file = dir.join(ENGINE_JSON);
    let original = fs::read(&file).unwrap();
    let original_id = identity(&file).unwrap();
    assert!(register_in(&store, &a, second, &m).unwrap().is_some());
    assert_eq!(fs::read(&file).unwrap(), original);
    assert_eq!(identity(&file).unwrap(), original_id);
    for backend in [first, second] {
        let guard = reopen_in(&store, &a, backend, &m).unwrap();
        assert_eq!(guard.build().build.backend, backend);
        guard.recheck_in(&store).unwrap();
        assert_eq!(fs::read(&file).unwrap(), original);
    }
    assert!(register_in(&store, &a, Backend::HipRdna4, &m).is_err());
    assert!(reopen_in(&store, &a, Backend::HipRdna4, &m).is_err());
    assert_eq!(fs::read(&file).unwrap(), original);
    File::create_new(root.join("hip-child-done")).unwrap();
}

#[test]
fn dual_hip_alias_pair_reopens_across_processes() {
    if std::env::var(HIP_ROLE).is_ok() {
        return hip_child();
    }
    for (first, second) in [(HIP_RDNA2, HIP_RDNA3), (HIP_RDNA3, HIP_RDNA2)] {
        setup_hip(|s, a, m, root| {
            let child = spawn_hip(root, a, first, second);
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "hip child failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(root.join("hip-child-done").is_file());
            let file = location(a).join(ENGINE_JSON);
            let original = identity(&file).unwrap();
            for backend in [first, second] {
                let guard = reopen_in(s, a, backend, m).unwrap();
                assert_eq!(guard.build().build.backend, backend);
                guard.recheck_in(s).unwrap();
            }
            assert_eq!(identity(&file).unwrap(), original);
            assert!(s.state(&a.package.key.track).unwrap().active.is_none());
        });
    }
}

#[test]
fn signed_fixture_rejects_substitute_archive_and_unproven_pair() {
    use crate::strata::{package_policy::PackageHost, packages::inspect};
    use crate::update::{other::TargetFile, ChecksumTrust};
    use flate2::{write::GzEncoder, Compression};
    use serde_json::json;

    setup(|store, a, m, root| {
        // Use real signed metadata, without changing its length, digest or release.
        let versions = m.doc().versions(EngineId::Strata);
        let version = versions.iter().find(|v| v.version == "0.1.77").unwrap();
        let entry = version.assets.iter().find(|asset| {
            asset.name == "strata-q4-lite-0.1.77-windows-x86_64-cuda-cuda13.tar.gz"
        }).unwrap();
        let folder = root.join("synthetic");
        fs::create_dir(&folder).unwrap();
        let exe = b"synthetic, not executable";
        let metadata = serde_json::to_vec(&json!({
            "schema_version": 2, "id": "strata-q4-lite", "shape": "q4_lite",
            "version": version.version, "build_id": "fixture", "platform": "windows-x86_64",
            "backend": "cuda", "variant": "cuda13", "archs": ["sm_89"],
            "entrypoint": "strata.exe", "features": ["strata_on_main"],
            "files": [{"path": "strata.exe", "bytes": exe.len(),
                       "sha256": plinth_core::hash::sha256_bytes(exe)}]
        })).unwrap();
        let archive = root.join(&entry.name);
        let mut tar = tar::Builder::new(GzEncoder::new(File::create_new(&archive).unwrap(), Compression::fast()));
        for (name, data) in [("engine-component.json", metadata.as_slice()), ("strata.exe", exe.as_slice())] {
            fs::write(folder.join(name), data).unwrap();
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append_data(&mut header, name, data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
        let candidate = inspect(&folder, "windows-x86_64").unwrap();
        let mut asset = a.package.source.clone().unwrap();
        asset.key = candidate.key().clone();
        asset.sequence = m.sequence();
        asset.release = version.release.clone().unwrap();
        asset.source.tag = asset.release.clone();
        asset.source.name = entry.name.clone();
        asset.source.size = entry.size;
        asset.source.sha256 = entry.sha256();
        let target = TargetFile {
            name: entry.name.clone(),
            url: asset.source.url.clone(),
            size: entry.size,
            sha256: Some(entry.sha256()),
            trust: ChecksumTrust::SignedManifest,
        };
        let host = VerifiedPackageHost::new(root, m, m.sequence()).unwrap();
        let policy = SignedPackagePolicy::new(m, m.sequence(), &host).unwrap();
        let err = policy.stage(asset.clone(), &target, &archive, candidate.clone())
            .err().expect("accepted same-name substitute archive");
        assert!(err.to_string().contains("archive size or SHA-256 differs"), "{err}");

        // A writable inventory receipt and retained wrong bytes cannot confer trust.
        let package = store.install(&asset, &candidate).unwrap();
        let pair = Activation { package, control: a.control.clone() };
        let retained = host.verification_archive_path(&asset.key, &entry.name);
        fs::create_dir_all(retained.parent().unwrap()).unwrap();
        fs::copy(&archive, &retained).unwrap();
        let updater = Updater::new(Library::new(root), &[], None).unwrap();
        let _ = updater.manifest.get(|| Ok(m.clone()));
        let err = register(&updater, &pair, CUDA).unwrap_err();
        assert!(err.to_string().contains("verification record is missing"), "{err}");
        assert!(!location(&pair).exists());
        let err = host.recheck(control(&pair).unwrap()).unwrap_err();
        assert!(err.to_string().contains("current verified manifest"), "{err}");
        // Also exercise the real reader with an existing fixture-only registration.
        register_in(store, &pair, CUDA, m).unwrap();
        let file = location(&pair).join(ENGINE_JSON);
        let before = fs::read(&file).unwrap();
        let err = reopen(&updater, &pair, CUDA).err().expect("unverified row reopened");
        assert!(err.to_string().contains("verification record is missing"), "{err}");
        assert_eq!(fs::read(file).unwrap(), before);
    });
}
