//! The library-level gateway lock (`docs/instances-v1.md` section 8): one gateway per library, proved by
//! `<library>/instances/.gateway.lock` rather than by a port.
//!
//! Everything here is one process over a throw-away library: two `try_acquire` calls inside it are two
//! separate handles of the same file, which the platform lock refuses exactly as it refuses another
//! process (LockFileEx on Windows, flock elsewhere). No engine, no GPU, no model bytes, and the model's
//! lock files stay in a throw-away folder (CONTRIBUTING).

use std::path::{Path, PathBuf};

use plinth_core::msg::Code;
use plinth_engines::instances::gateway_lock::{self, Probe};
use plinth_engines::instances::{
    EngineRef, Instance, InstanceStore, LaunchParams, ModelRef, QueueParams,
};
use plinth_engines::library::Library;
use plinth_engines::manage::ManageError;
use plinth_engines::types::EngineId;

fn library() -> (tempfile::TempDir, Library) {
    plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::new(dir.path().join("lib"));
    (dir, lib)
}

fn definition(alias: &str) -> Instance {
    let mut d = Instance::new(
        alias,
        Some(format!("{alias}-1.7B")),
        EngineRef::no_build_selected(EngineId::LlamaCpp),
        ModelRef { sha256: None, library_id: "owner/repo/rev/model.gguf".into(), name: "model.gguf".into(), size_bytes: 4, shards: 1 },
        LaunchParams::default(),
    );
    d.queue = QueueParams::default();
    d
}

fn code_of(e: &ManageError) -> Code {
    e.coded().code
}

/// The library's lock file, as a person finds it on disk.
fn lock_path(lib: &Library) -> PathBuf {
    gateway_lock::path(lib)
}

/// Section 8's first rule: one gateway per library, **even when two processes would listen on two
/// different ports.** The second is refused with `gateway_locked`, naming the first holder's pid and port;
/// the first keeps the lock.
#[test]
fn a_second_gateway_on_another_port_is_refused_and_the_first_keeps_it() {
    let (_dir, lib) = library();
    let first = gateway_lock::try_acquire(&lib, 17870).expect("the first gateway takes the lock");
    assert_eq!(first.holder().pid, std::process::id());
    assert_eq!(first.holder().gateway_port, Some(17870));
    // the lock is the proof, and the text is readable while it is held (a whole-file lock on Windows
    // would hide it from the very process that needs it)
    assert_eq!(gateway_lock::holder(&lib), Some(first.holder().clone()), "the holder's pid and port are readable while held");
    assert_eq!(gateway_lock::probe(&lib).unwrap(), Probe::Held(Some(first.holder().clone())));

    // the *other* port: the case a port check misses
    let e = gateway_lock::try_acquire(&lib, 18001).expect_err("a second gateway for one library is refused");
    assert_eq!(code_of(&e), Code::GatewayLocked);
    assert_eq!(e.status, 409);
    assert_eq!(e.params["pid"], serde_json::json!(std::process::id()), "the refusal carries the holder's pid: {e:?}");
    assert_eq!(e.params["gateway_port"], serde_json::json!(17870), "and the holder's port, not the one this process wanted: {e:?}");
    let message = &e.message;
    assert!(message.contains("already the gateway for the library"), "{message}");
    assert!(message.contains("http://127.0.0.1:17870"), "it points at the running gateway: {message}");
    assert!(message.contains(&lock_path(&lib).display().to_string()), "it names the file that proves it: {message}");
    // nothing was taken from the first one
    assert_eq!(gateway_lock::holder(&lib), Some(first.holder().clone()));
    assert_eq!(gateway_lock::probe(&lib).unwrap(), Probe::Held(Some(first.holder().clone())));
}

/// A lock file left behind by a gateway that crashed: no process holds the lock, the text still names one.
/// It is **reclaimed with a message**, at once, and the pid in the text is never asked whether it is alive
/// (a pid can be reused, and the kernel dropping the lock is the only fact that matters).
#[test]
fn a_stale_lock_from_a_crash_is_reclaimed_with_a_message_not_a_hang() {
    let (_dir, lib) = library();
    std::fs::create_dir_all(lib.instances_dir()).unwrap();
    std::fs::write(
        lock_path(&lib),
        r#"{"schema":1,"pid":999999,"started_at":"2026-12-11T06:12:03.412Z","gateway_port":17870}"#,
    )
    .unwrap();
    // nobody holds it: the probe says so, whatever the text says
    assert_eq!(gateway_lock::probe(&lib).unwrap(), Probe::Free);
    // ... but a reader of the text alone still sees a holder, which is why the text is never the proof
    assert_eq!(gateway_lock::holder(&lib).map(|h| h.pid), Some(999999));

    let started = std::time::Instant::now();
    let taken = gateway_lock::try_acquire(&lib, 17872).expect("a stale file is not a refusal: its lock is free");
    assert!(started.elapsed() < std::time::Duration::from_secs(5), "it did not wait for a process that is not there");
    let note = taken.reclaimed_note().expect("a reclaimed lock says so");
    assert!(note.contains("pid 999999"), "the message names the crashed gateway: {note}");
    assert!(note.contains("no process holds its lock"), "{note}");
    assert!(note.contains("The lock, not the pid written in the file, is the proof"), "{note}");
    // the file now names this process, and the lock is held
    assert_eq!(gateway_lock::holder(&lib).unwrap().pid, std::process::id());
    assert_eq!(taken.holder().gateway_port, Some(17872));
}

/// A clean stop (dropping the lock) releases it: the file says nothing a next start would reclaim, and the
/// next start succeeds without a crash note.
#[test]
fn a_clean_release_leaves_nothing_to_reclaim_and_the_next_start_succeeds() {
    let (_dir, lib) = library();
    let first = gateway_lock::try_acquire(&lib, 17870).expect("the first gateway");
    assert!(first.reclaimed_note().is_none(), "a first start reclaimed nothing");
    drop(first);

    assert_eq!(gateway_lock::probe(&lib).unwrap(), Probe::Free, "the lock is free after a clean stop");
    assert_eq!(gateway_lock::holder(&lib), None, "and the file holds no holder to find");
    let second = gateway_lock::try_acquire(&lib, 17870).expect("the next start takes the lock");
    assert!(second.reclaimed_note().is_none(), "a clean handover is not a crash: {:?}", second.reclaimed_note());
    assert_eq!(second.holder().pid, std::process::id());
}

/// The write lock of section 1.4 is a different lock for a different job: it stays for file consistency, it
/// is held for one read-modify-write, and the gateway lock never blocks it (nor it the gateway lock). A
/// library whose records are being written and served is unaffected by the contention.
#[test]
fn the_records_are_written_and_read_normally_while_the_gateway_lock_is_held() {
    let (_dir, lib) = library();
    let store = InstanceStore::new(&lib);
    let held = gateway_lock::try_acquire(&lib, 17870).expect("a gateway serves this library");

    // a whole create/read/list/remove cycle with the gateway lock held, under the store's own lock
    store.put(&definition("coder")).expect("a record is written while a gateway holds the library lock");
    assert_eq!(store.get("coder").expect("it reads back").alias, "coder");
    assert_eq!(store.list().instances.len(), 1, "one record, unaffected by the lock");
    let store_path = lock_path(&lib);
    assert!(store_path.is_file());
    assert!(lib.instances_dir().join(plinth_engines::instances::LOCK_FILE).is_file(), "the write lock is its own file");
    assert_ne!(
        lib.instances_dir().join(plinth_engines::instances::LOCK_FILE),
        store_path,
        "the write lock and the gateway lock are two files, never one"
    );
    // no half-written file is left behind by either lock
    let tmp: Vec<_> = std::fs::read_dir(lib.instances_dir()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
    assert!(tmp.is_empty(), "no .tmp file is left: {tmp:?}");
    assert!(store.remove("coder").expect("removed while a gateway holds the lock"));
    assert!(gateway_lock::probe(&lib).unwrap() == Probe::Held(Some(held.holder().clone())), "the gateway still holds its lock");
}

/// The probe answers "is a gateway running?" without becoming one: it takes the lock for an instant, so a
/// probe run at the same moment as a real start does not make that start refuse (the acquire path retries a
/// lock that is about to be let go).
#[test]
fn probing_does_not_make_a_start_refuse() {
    let (_dir, lib) = library();
    for _ in 0..50 {
        assert_eq!(gateway_lock::probe(&lib).unwrap(), Probe::Free, "an unheld library is not a gateway");
    }
    let held = gateway_lock::try_acquire(&lib, 17870).expect("the start after 50 probes takes the lock");
    assert_eq!(gateway_lock::probe(&lib).unwrap(), Probe::Held(Some(held.holder().clone())));
}

/// The probe never creates the file: reading a library nothing serves adds nothing to its `instances` folder.
#[test]
fn a_probe_of_an_unserved_library_writes_nothing() {
    let (_dir, lib) = library();
    let before = Path::new(&lib.instances_dir()).is_dir();
    assert_eq!(gateway_lock::probe(&lib).unwrap(), Probe::Free);
    assert_eq!(Path::new(&lib.instances_dir()).is_dir(), before, "the probe created the instances folder");
    assert!(!lock_path(&lib).exists(), "the probe created the lock file");
}
