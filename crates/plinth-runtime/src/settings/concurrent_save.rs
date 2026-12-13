use super::*;
use std::{
    fs,
    process::Command,
    time::{Duration, Instant},
};

const ORIGINAL: &str = "fixture-original-management-key";
const FAILED: &str = "fixture-rejected-management-key";
const WINNER: &str = "fixture-winning-management-key";

fn wait_for(path: &Path) {
    let start = Instant::now();
    while !path.exists() {
        assert!(
            start.elapsed() < Duration::from_secs(15),
            "missing {}",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[derive(Debug)]
struct Fixture(PathBuf);

impl SecretStore for Fixture {
    fn get(&self, name: &str) -> Result<Option<String>> {
        let path = self.0.join(name);
        match fs::read_to_string(&path) {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::io(&path, e)),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        fs::write(self.0.join(name), value).unwrap();
        if value == FAILED {
            // The child probes the lock after the credential changed, before file I/O fails.
            wait_for(&self.0.join("probed"));
        }
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<()> {
        fs::remove_file(self.0.join(name)).unwrap();
        Ok(())
    }
}

fn editor(dir: &Path) -> SettingsStore {
    SettingsStore::at(dir.join("settings.json")).with_secrets(Arc::new(Fixture(dir.into())))
}

#[test]
fn concurrent_rotation_and_rollback() {
    const CHILD: &str = "PLINTH_TEST_ROTATION_CHILD";
    if let Some(root) = std::env::var_os(CHILD) {
        let dir = PathBuf::from(root);
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .open(dir.join("settings.json.lock"))
            .unwrap();
        assert!(fs4::FileExt::try_lock(&lock).is_err());
        fs::write(dir.join("probed"), []).unwrap();
        let writer = editor(&dir);
        let mut settings = writer.load().unwrap();
        assert_eq!(settings.remote.management_key.as_deref(), Some(ORIGINAL));
        fs::remove_dir(dir.join("settings.json.tmp")).unwrap();
        settings.remote.set_management_key(WINNER).unwrap();
        writer.save(&settings).unwrap();
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let writer = editor(dir.path());
    let mut initial = remote_on_fixture();
    initial.remote.set_management_key(ORIGINAL).unwrap();
    writer.save(&initial).unwrap();
    let stale = editor(dir.path());
    let mut snapshot = stale.load().unwrap();
    let mut failed = initial.clone();
    failed.remote.set_management_key(FAILED).unwrap();
    fs::create_dir(dir.path().join("settings.json.tmp")).unwrap();
    // Start the child only once the parent has written the tentative credential.
    let root = dir.path().to_owned();
    let child = std::thread::spawn(move || {
        let start = Instant::now();
        while fs::read_to_string(root.join(REMOTE_MANAGEMENT_KEY))
            .ok()
            .as_deref()
            != Some(FAILED)
        {
            assert!(start.elapsed() < Duration::from_secs(15));
            std::thread::sleep(Duration::from_millis(10));
        }
        Command::new(std::env::current_exe().unwrap())
            .arg("settings::concurrent_save::concurrent_rotation_and_rollback")
            .arg("--exact")
            .env(CHILD, root)
            .status()
            .unwrap()
    });
    assert!(writer.save(&failed).is_err());
    assert!(child.join().unwrap().success());
    snapshot.language = "en".into();
    assert!(stale.save(&snapshot).is_err());
    assert!(writer.save(&initial).is_err(), "stale compensating write");
    let restarted = editor(dir.path());
    initial.remote.set_management_key(WINNER).unwrap();
    assert_eq!(restarted.load().unwrap(), initial);
    assert!(restarted.remote_confirmed());
}

fn remote_on_fixture() -> Settings {
    let mut settings = Settings::default();
    settings
        .enable_remote(Some("0.0.0.0".parse().unwrap()))
        .unwrap();
    settings
}
