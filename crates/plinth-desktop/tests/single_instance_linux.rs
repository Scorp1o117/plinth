//! Two real Linux processes on one profile (issue #179, Linux half of `src/single_instance.rs`).
//!
//! The rules that can be checked inside one process are unit tests next to the code (`cargo test -p plinth-desktop --lib
//! single_instance`). What this file adds is what only two processes can show:
//!
//! * a second launch of one profile finds the live owner, asks it for its window (the owner's registered wake runs in the
//!   *other* process), and exits 0 without ever reaching the gateway step — port 17870 stays bound once, by the owner;
//! * an owner that was `kill -9`ed leaves its lock file and its socket file behind, and the next launch takes the profile over
//!   (the kernel dropped the `flock`), rewrites the pid, rebinds the socket, and answers the launch after it.
//!
//! `ss -ltnp` is asked directly when it is installed: the point is what the OS sees, not what the module believes. The owner
//! here binds 17870 as a stand-in for the unified gateway (a test does not start an engine, a webview or a model); the second
//! launch would bind it only if the module had wrongly called it the first one, which is the bug this guards against.
//!
//! Run: `cargo test -p plinth-desktop --test single_instance_linux -- --nocapture`, and do not run the two `#[ignore]`d
//! helpers directly: they are the child roles, started by the tests below with `PLINTH_SI_*` set.

#![cfg(target_os = "linux")]

use plinth_desktop_lib::single_instance;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// One owner at a time: two cases in one test process would fight for 17870, so they take turns like two Plinths would.
static GATEWAY_PORT: Mutex<()> = Mutex::new(());

/// The port the unified gateway takes. Plinth cannot start twice on it, which is what a second window launch used to do.
const GATEWAY: u16 = 17870;
/// How long a start-up may take before the test calls it hung (debug build, cold page cache, a loaded WSL).
const WAIT: Duration = Duration::from_secs(20);
/// How long a second launch may take: it must not wait for anything but the owner's answer.
const SECOND_WAIT: Duration = Duration::from_secs(10);

/// The folders of one case, all inside a throw-away temp folder so the person's own profile and runtime folder are untouched.
struct Case {
    _dir: tempfile::TempDir,
    root: PathBuf,
    profile: PathBuf,
    runtime: PathBuf,
}

impl Case {
    fn new(name: &str) -> Case {
        let dir = tempfile::Builder::new().prefix(&format!("plinth-si-{name}-")).tempdir().expect("a temp folder");
        let root = dir.path().to_path_buf();
        let profile = root.join("profile");
        let runtime = root.join("runtime");
        std::fs::create_dir_all(&profile).expect("a temp profile");
        std::fs::create_dir_all(&runtime).expect("a temp runtime folder");
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).expect("0700");
        Case { _dir: dir, root, profile, runtime }
    }

    /// The one lock file and the one socket file of this profile, as the OS sees them in the runtime folder.
    fn lock_files(&self) -> (usize, usize) {
        let mut locks = 0;
        let mut sockets = 0;
        for entry in std::fs::read_dir(&self.runtime).expect("the runtime folder").flatten() {
            match entry.path().extension().and_then(|e| e.to_str()) {
                Some("lock") => locks += 1,
                Some("sock") => sockets += 1,
                _ => {}
            }
        }
        (locks, sockets)
    }
}

fn marker(case: &Case, name: &str) -> PathBuf {
    case.root.join(name)
}

fn wait_for(path: &Path, what: &str) {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if path.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("{what} did not appear at {}", path.display());
}

/// Starts the other role: this very test binary, with one `#[ignore]`d test by name and the case's folders in the environment.
fn spawn(case: &Case, role: &str) -> Child {
    let exe = std::env::current_exe().expect("the test binary");
    Command::new(exe)
        .args(["--exact", role, "--ignored", "--nocapture"])
        .env("PLINTH_SI_ROLE", role)
        .env("PLINTH_SI_PROFILE", &case.profile)
        .env("PLINTH_SI_ROOT", &case.root)
        // The lock and the socket belong in this case's own runtime folder, never in the person's `/run/user/<uid>`.
        .env("XDG_RUNTIME_DIR", &case.runtime)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn the process")
}

/// Waits for a process to end, and says what it wrote if it did not end in time or did not exit 0.
fn wait_exit(mut child: Child, what: &str, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        match child.try_wait().expect("try_wait") {
            Some(status) => {
                let mut stdout = String::new();
                if let Some(mut out) = child.stdout.take() {
                    use std::io::Read;
                    let _ = out.read_to_string(&mut stdout);
                }
                if !status.success() {
                    let mut stderr = String::new();
                    if let Some(mut err) = child.stderr.take() {
                        use std::io::Read;
                        let _ = err.read_to_string(&mut stderr);
                    }
                    panic!("{what} failed ({status}):\nstdout:\n{stdout}\nstderr:\n{stderr}");
                }
                return;
            }
            None if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            None => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{what} was still running after {within:?}");
            }
        }
    }
}

/// The pids `ss -ltnp` names as listening on 17870, or `None` when `ss` is not installed.
fn listeners_on_gateway() -> Option<Vec<u32>> {
    let out = Command::new("ss").args(["-ltnp"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut pids = Vec::new();
    for line in text.lines().filter(|l| l.contains(&format!(":{GATEWAY}"))) {
        // `users:((("plinth-desktop",pid=1234,fd=5)))`
        if let Some(rest) = line.split("pid=").nth(1) {
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(pid) = digits.parse() {
                pids.push(pid);
            }
        }
    }
    Some(pids)
}

/// Stops an owner by asking it to leave, the way closing the app does, and waits for it.
fn stop(case: &Case, owner: Child) {
    std::fs::write(marker(case, "stop"), b"1").expect("stop marker");
    wait_exit(owner, "the owner leaving", WAIT);
}

/// The owner: the one Plinth of the profile. It binds the gateway port, registers the wake a second launch triggers, and stays
/// until the test writes `stop`.
#[test]
#[ignore = "helper: started again by the tests below in the owner role"]
fn owner() {
    if std::env::var("PLINTH_SI_ROLE").as_deref() != Ok("owner") {
        return;
    }
    let case_dir = PathBuf::from(std::env::var("PLINTH_SI_ROOT").expect("root"));
    let profile = PathBuf::from(std::env::var("PLINTH_SI_PROFILE").expect("profile"));
    let at = single_instance::start(&profile);
    assert!(!at.is_second(), "the owner is the first Plinth of a free profile");
    // The wake a second launch asks for. It runs in this process (the listener thread), and it leaves the marker the test
    // reads: this is the other process's window coming up, as far as a headless test can see it.
    single_instance::watch({
        let wake = case_dir.join("wake");
        move || {
            std::fs::write(&wake, b"1").expect("wake marker");
        }
    });
    // The gateway step. A second launch must never get here: with this bound, its own bind would fail, and the proof is that
    // it never runs.
    let gateway = std::net::TcpListener::bind(("127.0.0.1", GATEWAY)).expect("17870 is free to this owner");
    std::fs::write(case_dir.join("ready"), format!("{}\n", std::process::id()).as_bytes()).expect("ready marker");
    let deadline = Instant::now() + WAIT * 3;
    while !case_dir.join("stop").exists() {
        assert!(Instant::now() < deadline, "the test never asked this owner to stop");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(gateway);
    drop(at);
}

/// The second launch: a second Plinth of the same profile. It must be `Second`, and so must never reach the gateway.
#[test]
#[ignore = "helper: started again by the tests below in the second role"]
fn second() {
    if std::env::var("PLINTH_SI_ROLE").as_deref() != Ok("second") {
        return;
    }
    let profile = PathBuf::from(std::env::var("PLINTH_SI_PROFILE").expect("profile"));
    let case_dir = PathBuf::from(std::env::var("PLINTH_SI_ROOT").expect("root"));
    let at = single_instance::start(&profile);
    assert!(at.is_second(), "a second launch of a profile a live Plinth holds is a second one");
    // And it cannot take the gateway even if something later asked it to: the owner holds 17870, and this launch must not be the
    // one that tries. (If the module had said `First` above, the assert would already have failed the process.)
    assert!(
        std::net::TcpListener::bind(("127.0.0.1", GATEWAY)).is_err(),
        "the second launch must not be able to start a gateway"
    );
    std::fs::write(case_dir.join("second-ran"), b"1").expect("marker");
}

/// The fix in the two-launch shape: the second launch folds into the owner, the owner's wake runs, the second exits 0, and
/// 17870 is bound once — by the owner — the whole time.
#[test]
fn a_second_launch_folds_into_the_owner_and_the_port_stays_single() {
    let _turn = GATEWAY_PORT.lock().unwrap_or_else(|e| e.into_inner());
    let case = Case::new("fold");
    let mut owner = spawn(&case, "owner");
    wait_for(&marker(&case, "ready"), "the owner's ready marker");
    let owner_pid: u32 = std::fs::read_to_string(marker(&case, "ready")).expect("ready").trim().parse().expect("pid");

    let (locks, sockets) = case.lock_files();
    assert_eq!((locks, sockets), (1, 1), "one lock file and one socket in the runtime folder");
    let lock = std::fs::read_dir(&case.runtime)
        .expect("runtime folder")
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("lock"))
        .expect("the lock file");
    assert_eq!(std::fs::read_to_string(&lock).expect("lock file").trim(), owner_pid.to_string(), "the lock names the owner");
    let mode = std::fs::metadata(&lock).expect("lock file").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600, "the lock file is private");

    let second = spawn(&case, "second");
    wait_exit(second, "the second launch", SECOND_WAIT);
    assert!(marker(&case, "wake").exists(), "the owner ran the wake the second launch asked for");
    assert!(marker(&case, "second-ran").exists(), "the second launch got as far as asking, and then left");
    assert!(owner.try_wait().expect("try_wait").is_none(), "the owner is still the one Plinth");
    assert_eq!(std::fs::read_to_string(&lock).expect("lock file").trim(), owner_pid.to_string(), "the owner's lock is untouched");

    // What the OS sees: one listener on 17870, held by the owner's pid. (`ss` may not be installed; then the bind above is the
    // proof, and the run record carries the `ss` output from the machine this was tested on.)
    match listeners_on_gateway() {
        Some(pids) => {
            assert_eq!(pids.len(), 1, "17870 is bound once, not twice: {pids:?}");
            assert_eq!(pids[0], owner_pid, "and by the owner, not by the second launch");
        }
        None => eprintln!("ss is not installed: the single 17870 bind above is the evidence"),
    }
    // And only one process of this profile: the second is gone, the owner answers.
    assert!(Path::new(&format!("/proc/{owner_pid}")).exists(), "the owner is alive");

    stop(&case, owner);
    // The lock *file* stays (a second start may be opening it, and the kernel releases the lock by itself); the socket does not.
    assert_eq!(case.lock_files(), (1, 0), "a clean exit releases the lock and removes the socket");
}

/// A `kill -9`ed owner: its lock file and socket file stay, the lock does not. The next launch takes the profile over, and the
/// launch after that folds into it.
#[test]
fn a_crashed_owner_is_recovered_by_the_next_launch() {
    let _turn = GATEWAY_PORT.lock().unwrap_or_else(|e| e.into_inner());
    let case = Case::new("crash");
    let mut owner = spawn(&case, "owner");
    wait_for(&marker(&case, "ready"), "the owner's ready marker");
    let first_pid: u32 = std::fs::read_to_string(marker(&case, "ready")).expect("ready").trim().parse().expect("pid");
    // The crash: no chance to drop the guard, no clean-exit path.
    owner.kill().expect("kill -9 the owner");
    let status = owner.wait().expect("wait for the dead owner");
    assert!(!status.success(), "a `kill -9`ed owner does not exit 0");
    // What it left: both files, and no live lock. (The kernel dropped the `flock` with the process.)
    assert_eq!(case.lock_files(), (1, 1), "the dead owner's lock file and socket file are still there");
    assert!(!Path::new(&format!("/proc/{first_pid}")).exists(), "the dead owner is gone");
    // The next owner overwrites the ready marker, so the old one must go first or the wait below would see the dead pid.
    std::fs::remove_file(marker(&case, "ready")).expect("remove the dead owner's ready marker");

    let next = spawn(&case, "owner");
    wait_for(&marker(&case, "ready"), "the next owner's ready marker");
    // The ready marker is the same path: the next owner overwrote it with its own pid, which also proves it did not refuse the
    // profile as taken.
    let next_pid: u32 = std::fs::read_to_string(marker(&case, "ready")).expect("ready").trim().parse().expect("pid");
    assert_ne!(next_pid, first_pid, "the profile was taken over by a new process");
    assert_eq!(case.lock_files(), (1, 1), "still one lock file and one socket, not two of either");
    let second = spawn(&case, "second");
    wait_exit(second, "the launch after the crash", SECOND_WAIT);
    assert!(marker(&case, "wake").exists(), "the new owner answers a launch too");
    if let Some(pids) = listeners_on_gateway() {
        assert_eq!(pids, vec![next_pid], "17870 is the new owner's, once");
    }
    stop(&case, next);
    let _ = std::fs::remove_file(marker(&case, "ready"));
}
