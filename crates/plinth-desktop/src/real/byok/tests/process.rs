//! Independent processes, one synthetic store. The child stops inside the store call,
//! so the parent can observe contention at a known point without timing a race.
use super::super::gate::Gate;
use super::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const TARGET: &str = "Synthetic-Only/secret/byok_openai_v1";

fn barrier(dir: &Path, marker: &str) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !dir.join(marker).exists() {
        assert!(Instant::now() < deadline, "child barrier missed");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[derive(Debug)]
struct Fake(PathBuf, bool);

impl Fake {
    fn pause(&self) {
        fs::write(self.0.join("ready"), []).unwrap();
        barrier(&self.0, "resume");
    }
}

impl SecretStore for Fake {
    fn get(&self, _: &str) -> plinth_runtime::Result<Option<String>> {
        match fs::read_to_string(self.0.join("fake")) {
            Ok(raw) => Ok(Some(raw)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(_) => panic!("cannot read synthetic store"),
        }
    }

    fn set(&self, _: &str, value: &str) -> plinth_runtime::Result<()> {
        fs::write(self.0.join("fake"), value).unwrap();
        if self.1 { self.pause(); } // replacement has been written, readback still pending
        Ok(())
    }

    fn delete(&self, _: &str) -> plinth_runtime::Result<()> {
        if self.1 { self.pause(); } // reference validated, delete still pending
        fs::remove_file(self.0.join("fake")).unwrap();
        Ok(())
    }
}

fn child(dir: &Path, role: &str) -> Child {
    let module = module_path!().split_once("::").unwrap().1;
    let process = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("{module}::participant"), "--ignored"])
        .current_dir(dir)
        .env("PLINTH_BYOK_TEST_ROLE", role)
        .spawn().unwrap();
    barrier(dir, "ready");
    process
}

#[test]
#[ignore = "subprocess entry point"]
fn participant() {
    let Ok(role) = std::env::var("PLINTH_BYOK_TEST_ROLE") else { return };
    let root = std::env::current_dir().unwrap();
    let gate = Gate::new(&root.join("locks"), TARGET).unwrap();
    if role == "wait" {
        assert!(gate.try_enter().unwrap().is_none());
        fs::write(root.join("ready"), []).unwrap();
        let store = Fake(root, false);
        gate.run(|| remove(&store, KeyRef { key_ref: first() })).unwrap();
        return;
    }
    let store = Fake(root.clone(), true);
    gate.run(|| {
        if role == "replace" {
            let mut req = input();
            req.previous_ref = Some(first());
            req.api_key = "synthetic-replacement".into();
            save(&store, req, second())?;
        } else if role == "delete" {
            remove(&store, KeyRef { key_ref: first() })?;
        } else {
            store.pause();
        }
        Ok(())
    }).unwrap();
}

#[test]
fn old_delete_and_replace_recheck_after_another_process_rotates_the_key() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let store = Fake(dir.to_owned(), false);
    save(&store, input(), first()).unwrap();
    let stale = KeyRef { key_ref: first() };
    let mut replacement = input();
    replacement.previous_ref = Some(first());
    let mut other = child(dir, "replace");
    let gate = Gate::new(&dir.join("locks"), &TARGET.to_lowercase()).unwrap();
    assert!(gate.try_enter().unwrap().is_none());
    fs::write(dir.join("resume"), []).unwrap();
    assert_eq!(gate.run(|| remove(&store, stale)), Err(STALE));
    assert!(other.wait().unwrap().success());
    assert_eq!(gate.run(|| save(&store, replacement, "c".repeat(43))).err(), Some(STALE));
    assert_eq!(read(&store).unwrap().unwrap().key_ref, second());
    let lock = fs::read_dir(dir.join("locks")).unwrap().next().unwrap().unwrap();
    assert_eq!(lock.metadata().unwrap().len(), 0);
    assert!(!lock.file_name().to_string_lossy().contains("Synthetic"));
    assert!(!diag::redact("synthetic-replacement").contains("synthetic-replacement"));
}

#[test]
fn a_validated_delete_excludes_replacement_until_readback() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let store = Fake(dir.to_owned(), false);
    save(&store, input(), first()).unwrap();
    let mut other = child(dir, "delete");
    let gate = Gate::new(&dir.join("locks"), TARGET).unwrap();
    assert!(gate.try_enter().unwrap().is_none());
    let mut req = input();
    req.previous_ref = Some(first());
    fs::write(dir.join("resume"), []).unwrap();
    assert_eq!(gate.run(|| save(&store, req, second())).err(), Some(STALE));
    assert!(other.wait().unwrap().success());
    assert!(read(&store).unwrap().is_none());
}

#[test]
fn an_aborted_holder_releases_the_gate_and_other_targets_can_proceed() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut other = child(dir, "hold");
    let gate = Gate::new(&dir.join("locks"), TARGET).unwrap();
    assert!(gate.try_enter().unwrap().is_none());
    Gate::new(&dir.join("locks"), "Second/secret/byok_openai_v1").unwrap().run(|| Ok(())).unwrap();
    Gate::new(&dir.join("another-user"), TARGET).unwrap().run(|| Ok(())).unwrap();
    // A bounded-out request must never run later when the lock becomes free.
    assert_eq!(gate.run::<()>(|| panic!("unexpected write")), Err(STORE));
    other.kill().unwrap();
    assert!(!other.wait().unwrap().success());
    gate.run(|| Ok(())).unwrap();
}


#[test]
fn cancelling_a_blocked_delete_does_not_leave_a_deferred_write() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let store = Fake(dir.to_owned(), false);
    save(&store, input(), first()).unwrap();
    let gate = Gate::new(&dir.join("locks"), TARGET).unwrap();
    gate.run(|| {
        let mut waiter = child(dir, "wait");
        waiter.kill().unwrap();
        assert!(!waiter.wait().unwrap().success());
        Ok(())
    }).unwrap();
    assert_eq!(gate.run(|| read(&store)).unwrap().unwrap().key_ref, first());
}
