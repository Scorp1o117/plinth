//! The lock folder: the throw-away folder tests and proofs can point it at, and the sweep of stale lock files that keeps the real
//! folder from growing a file per file identity it ever saw (issue #20).
//!
//! Every test here locks files in a temp library and works in a lock folder of its own: the process-wide test hook moves the folder,
//! and the helper processes a test starts get it as `PLINTH_LOCK_DIR`, so no test writes into the owner's real
//! `%LOCALAPPDATA%\Plinth\locks`.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, Once};
use std::time::Duration;

use plinth_runtime::filelock::{
    self, lock_directory, maintenance_lock, start_lock, sweep_stale_locks, SweepReport, LOCK_DIR_ENV, SWEEP_BUDGET,
    SWEEP_MAX_ENTRIES,
};

/// The lock folder is one value per process (the hook), so these tests take turns.
static SERIAL: Mutex<()> = Mutex::new(());

/// One test's temp library and lock folder.
struct Fixture {
    tmp: tempfile::TempDir,
    /// Held for the test's lifetime, released last: the folder is shared state.
    _serial: MutexGuard<'static, ()>,
}

impl Fixture {
    fn new() -> Fixture {
        let serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        let tmp = tempfile::tempdir().expect("a temp folder");
        filelock::test_hooks::use_lock_dir(tmp.path().join("locks"));
        Fixture { tmp, _serial: serial }
    }

    fn dir(&self) -> PathBuf {
        self.tmp.path().join("locks")
    }

    /// A model file of this test's temp library; every call is a new identity.
    fn model(&self, name: &str) -> PathBuf {
        let path = self.tmp.path().join(name);
        std::fs::write(&path, b"GGUF").expect("a model file");
        path
    }

    /// The `.lock` file names in the lock folder.
    fn locks(&self) -> Vec<String> {
        names(&self.dir(), ".lock")
    }

    fn sweep(&self) -> SweepReport {
        sweep_stale_locks()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        filelock::test_hooks::leave_lock_dir();
    }
}

/// The entry names in `dir` that end with `ext`, sorted; empty when the folder is not there.
fn names(dir: &Path, ext: &str) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(ext))
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

/// The folder the lock files go in when nothing overrides it, as the crate documents it: the owner's own folder, which no test may
/// write to.
fn real_lock_dir() -> PathBuf {
    #[cfg(windows)]
    {
        Path::new(&std::env::var_os("LOCALAPPDATA").expect("LOCALAPPDATA")).join("Plinth").join("locks")
    }
    #[cfg(target_os = "macos")]
    {
        Path::new(&std::env::var_os("HOME").expect("HOME")).join("Library").join("Application Support").join("Plinth").join("locks")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| Path::new(&std::env::var_os("HOME").expect("HOME")).join(".local").join("share"))
            .join("Plinth")
            .join("locks")
    }
    #[cfg(not(any(windows, unix)))]
    {
        PathBuf::from("locks")
    }
}

// ---- what a sweep removes, and what it never touches ------------------------------------------------------------------------

#[test]
fn a_released_lock_leaves_no_file_behind_after_a_sweep() {
    let f = Fixture::new();
    let model = f.model("model.gguf");
    let lock = maintenance_lock(&model).expect("the exclusive lock");
    assert_eq!(f.locks().len(), 1, "one lock file per file identity, while it is held");
    // a release only closes the handle: another process may be waiting on that very lock file, so the name stays
    drop(lock);
    assert_eq!(f.locks().len(), 1, "the release does not delete the lock file");
    let report = f.sweep();
    assert_eq!((report.removed, report.kept), (1, 0), "{report:?}");
    assert!(f.locks().is_empty(), "the sweep removed the released lock file");
    // and the file can be locked again, which makes a new lock file of the same name
    let lock = maintenance_lock(&model).expect("the same file locks again");
    assert_eq!(f.locks().len(), 1);
    drop(lock);
}

#[test]
fn a_held_lock_is_never_swept() {
    let f = Fixture::new();
    let model = f.model("model.gguf");
    // 1. a start held by this process through another handle: a shared lock the sweep's exclusive try must not break
    let held = start_lock(&model).expect("the shared lock");
    let report = f.sweep();
    assert_eq!((report.removed, report.kept), (0, 1), "{report:?}");
    assert_eq!(f.locks().len(), 1, "a held lock file stays");
    drop(held);
    // 2. and one held by another process (the whole reason the sweep takes the lock itself before it deletes anything)
    let (mut child, lines) = spawn_holder(&model, &f.dir());
    assert!(lines.iter().any(|l| l.ends_with("held")), "the other process took the lock: {lines:?}");
    let report = f.sweep();
    assert_eq!((report.removed, report.kept), (0, 1), "{report:?}");
    assert_eq!(f.locks().len(), 1, "the lock file another process holds is still there");
    // the two processes still exclude each other while it is held: the sweep changed nothing about that
    let e = start_lock(&model).expect_err("a start is refused while the other process replaces the file");
    assert!(e.to_string().contains("being replaced"), "{e}");
    // 3. once the holder is gone the same sweep removes it
    let _ = child.kill();
    let _ = child.wait();
    let report = f.sweep();
    assert_eq!(report.removed, 1, "{report:?}");
    assert!(f.locks().is_empty(), "a lock file nobody holds is removed");
}

#[test]
fn a_sweep_with_nothing_to_remove_is_silent_and_fast() {
    let f = Fixture::new();
    let _model = f.model("model.gguf");
    capture_debug();
    let report = f.sweep();
    assert_eq!((report.removed, report.kept, report.scanned, report.bounded), (0, 0, 0, false), "{report:?}");
    assert!(report.elapsed < Duration::from_millis(50), "an empty folder: {:?}", report.elapsed);
    assert!(sweep_log_lines().is_empty(), "nothing is logged when nothing was removed: {:?}", sweep_log_lines());
    // a folder of other files is looked at to the end, removes nothing and says nothing either
    std::fs::create_dir_all(f.dir()).unwrap();
    for i in 0..64 {
        std::fs::write(f.dir().join(format!("keep-{i}.txt")), b"x").unwrap();
    }
    let report = f.sweep();
    assert_eq!((report.removed, report.kept, report.scanned, report.bounded), (0, 0, 64, false), "{report:?}");
    assert!(report.elapsed < Duration::from_millis(50), "64 entries: {:?}", report.elapsed);
    assert!(sweep_log_lines().is_empty(), "{:?}", sweep_log_lines());
}

#[test]
fn a_lock_sweep_is_bounded_and_a_later_one_finishes_the_folder() {
    let f = Fixture::new();
    let _model = f.model("model.gguf");
    std::fs::create_dir_all(f.dir()).unwrap();
    let total = SWEEP_MAX_ENTRIES + 50;
    for i in 0..total {
        std::fs::File::create(f.dir().join(format!("1-{:016x}.lock", i))).unwrap();
    }
    capture_debug();
    let report = f.sweep();
    assert!(report.bounded, "a folder past the cap stops the sweep: {report:?}");
    assert!(report.removed > 0 && report.removed <= SWEEP_MAX_ENTRIES, "{report:?}");
    assert!(report.elapsed < Duration::from_secs(1), "a sweep never delays a start by seconds: {:?}", report.elapsed);
    assert!(report.elapsed <= SWEEP_BUDGET + Duration::from_millis(300), "past its time budget: {report:?}");
    assert_eq!(sweep_log_lines().len(), 1, "one line for the sweep, not one per file: {:?}", sweep_log_lines());
    assert_eq!(names(&f.dir(), ".lock").len(), total - report.removed, "the sweep stopped where it said it did");
    // the next sweeps continue where this one stopped until the folder is clean
    let mut removed = report.removed;
    for _ in 0..8 {
        if f.locks().is_empty() {
            break;
        }
        removed += f.sweep().removed;
    }
    assert_eq!(removed, total, "every stale lock file is removed, over a few sweeps");
    assert!(f.locks().is_empty());
}

// ---- the override ------------------------------------------------------------------------------------------------------------

#[test]
fn the_override_directory_is_honoured_and_the_real_folder_is_untouched() {
    // the variable is read once per process, so this half runs in a process of its own, started with it set
    let _serial = SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    filelock::test_hooks::leave_lock_dir();
    assert_eq!(
        lock_directory(),
        Some(real_lock_dir()),
        "this test needs a process where {LOCK_DIR_ENV} is not set"
    );
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("locks");
    let model = tmp.path().join("model.gguf");
    std::fs::write(&model, b"GGUF").unwrap();
    let (mut child, lines) = spawn_holder(&model, &dir);
    let resolved = lines
        .iter()
        .find_map(|l| l.split_once("dir ").map(|(_, rest)| rest.trim().to_string()))
        .expect("the helper says where it locked");
    assert_eq!(PathBuf::from(&resolved), dir, "the lock folder is the one {LOCK_DIR_ENV} names: {lines:?}");
    assert_eq!(names(&dir, ".lock").len(), 1, "the lock file landed in the override folder");
    let count = |what: &str| -> usize {
        let line = lines
            .iter()
            .find_map(|l| l.split_once(what).map(|(_, rest)| rest.trim().to_string()))
            .unwrap_or_else(|| panic!("no {what} line in {lines:?}"));
        line.split_whitespace().next().unwrap_or_default().parse().expect("a count")
    };
    assert_eq!(
        count("default-before"),
        count("default-after"),
        "the helper's lock wrote nothing into the owner's real lock folder: {lines:?}"
    );
    for name in names(&dir, ".lock") {
        assert!(!real_lock_dir().join(&name).exists(), "the real folder never got {name}");
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn two_libraries_hardlinking_one_file_still_exclude_each_other() {
    // the lock folder is the profile's, not the library's: two data folders under one lock folder are one lock (the
    // `PLINTH_LOCK_DIR` override must not change that)
    let f = Fixture::new();
    let a = f.tmp.path().join("library-a").join("models").join("m.gguf");
    std::fs::create_dir_all(a.parent().unwrap()).unwrap();
    std::fs::write(&a, b"GGUF").unwrap();
    let b = f.tmp.path().join("library-b").join("store").join("ab").join("blob");
    std::fs::create_dir_all(b.parent().unwrap()).unwrap();
    std::fs::hard_link(&a, &b).expect("two names, one file");
    let start = start_lock(&a).unwrap();
    let e = maintenance_lock(&b).expect_err("the other library's name of the same file is the same lock");
    assert!(e.to_string().contains("in use"), "{e}");
    drop(start);
    let maint = maintenance_lock(&b).unwrap();
    let e = start_lock(&a).expect_err("and the other way round");
    assert!(e.to_string().contains("being replaced"), "{e}");
    // the sweep sees one lock file, held, and leaves it
    let report = f.sweep();
    assert_eq!((report.removed, report.kept), (0, 1), "{report:?}");
    drop(maint);
    let report = f.sweep();
    assert_eq!(report.removed, 1, "{report:?}");
}

// ---- the other process -------------------------------------------------------------------------------------------------------

/// The other process of the tests above: this binary started again with `PLINTH_LOCK_HELPER_PATH` set takes the exclusive lock on
/// that file in the folder `PLINTH_LOCK_DIR` names, says where it locked and holds it for 30 s; as a normal test it does nothing.
#[test]
fn lock_holder_child() {
    let Ok(path) = std::env::var("PLINTH_LOCK_HELPER_PATH") else { return };
    let real = real_lock_dir();
    println!("default-before {}", names(&real, ".lock").len());
    let lock = maintenance_lock(Path::new(&path)).expect("the helper takes the exclusive lock");
    println!("dir {}", lock_directory().expect("a lock folder").display());
    println!("held");
    println!("default-after {}", names(&real, ".lock").len());
    std::io::stdout().flush().unwrap();
    std::thread::sleep(Duration::from_secs(30));
    drop(lock);
}

/// Starts [`lock_holder_child`] on `model` with the lock folder `dir`, and returns it once it holds the lock, with the lines it
/// printed.
fn spawn_holder(model: &Path, dir: &Path) -> (Child, Vec<String>) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["lock_holder_child", "--nocapture", "--test-threads=1"])
        .env("PLINTH_LOCK_HELPER_PATH", model)
        .env(LOCK_DIR_ENV, dir)
        .stdout(Stdio::piped())
        .spawn()
        .expect("start the lock helper");
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut lines = Vec::new();
    for line in out.lines() {
        let line = line.unwrap_or_default();
        assert!(!line.contains("panicked"), "the lock helper panicked: {line}");
        lines.push(line.clone());
        if line.contains("default-after") {
            return (child, lines);
        }
    }
    panic!("the lock helper exited before it held the lock: {lines:?}");
}

// ---- the debug log -----------------------------------------------------------------------------------------------------------

/// A debug log capture: what the sweep says (once), so a test can see that it says nothing when there is nothing to say.
static LOG_LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Capture;

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Debug
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            LOG_LINES.lock().unwrap_or_else(|p| p.into_inner()).push(format!("{}: {}", record.level(), record.args()));
        }
    }

    fn flush(&self) {}
}

static CAPTURE: Capture = Capture;

/// Installs the capture (once) and empties it.
fn capture_debug() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        log::set_logger(&CAPTURE).ok();
        log::set_max_level(log::LevelFilter::Debug);
    });
    LOG_LINES.lock().unwrap_or_else(|p| p.into_inner()).clear();
}

fn sweep_log_lines() -> Vec<String> {
    LOG_LINES
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .iter()
        .filter(|l| l.contains("lock sweep"))
        .cloned()
        .collect()
}
