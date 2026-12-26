//! A file that is not a program must come back as an error, never as a Windows message box.
//!
//! `CreateProcessW` asks the calling process' error mode before it answers "that is not a program" with a modal hard-error
//! dialog instead of an error, and it does not return while the dialog is up. On a run where nobody can click it (a service, a
//! hidden window station, `Start-Process` in PowerShell 7) the start waits for ever, and because Rust serialises process
//! starts behind one process-wide lock, every other start of the same process waits behind it too: that is how the whole
//! `plinth-engines` test binary hung with 0 CPU and no child process (the engine supervisor started a build whose "python"
//! was a two-byte text file). `plinth_runtime::dialogs::no_system_error_dialogs` is what every start calls first.
//!
//! This file is its own test binary, and it has exactly one test, because it clears the process-wide error mode to what such
//! a parent hands down: nothing else may run at the same time. Each start runs on a thread of its own and the test waits for it
//! with a deadline, so a regression fails the test instead of hanging the suite (a start that waits for a click cannot be
//! cancelled; the thread is left behind, and the process still ends).

#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::host::EngineHost;
use plinth_engines::job::{JobObject, MemoryLimits, SpawnError};
use plinth_engines::library::Library;
use plinth_engines::supervisor::StartOptions;
use plinth_engines::{Endpoint, EngineId, Error, LaunchSpec};
use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX};

/// The two bits `cmd.exe` sets: no hard-error box, no "cannot open file" box.
const WANT: u32 = SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX;
/// How long a start may take. A start that waits for a click never returns, so this is the test's only way to fail instead
/// of hang.
const LIMIT: Duration = Duration::from_secs(20);

/// A two-byte file with the name of a program: what a build's `python` was when the test binary hung.
fn not_a_program(dir: &Path) -> PathBuf {
    let p = dir.join("python.exe");
    std::fs::write(&p, b"py").unwrap();
    p
}

/// The code of a start that Windows refused. 193 is `ERROR_BAD_EXE_FORMAT`, 216 `ERROR_EXE_MACHINE_TYPE_MISMATCH` and 11
/// `ERROR_BAD_FORMAT`; which one a file that is not a portable executable gets depends on what it looks like.
fn refused_code(e: &SpawnError) -> Option<i32> {
    match e {
        SpawnError::Start(io) => io.raw_os_error(),
        SpawnError::Limit(_) => None,
    }
}

/// Waits for `f` on its own thread. `None` when it is still not done after [`LIMIT`]: it is stuck on a Windows dialog.
fn with_deadline<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(LIMIT).ok()
}

#[test]
fn a_file_that_is_not_a_program_fails_the_start_instead_of_waiting_for_a_click() {
    let t = tempfile::tempdir().unwrap();
    let bad = not_a_program(t.path());
    // SAFETY: two plain FFI calls. This test binary has one test, so nothing else of this process runs while the mode is 0.
    unsafe {
        SetErrorMode(0);
        assert_eq!(GetErrorMode(), 0, "the test could not clear the error mode");
    }

    // 1. A conversion member: every conversion program is started through a job.
    let exe = bad.clone();
    let start = with_deadline(move || {
        let job = JobObject::with_memory_limits(MemoryLimits::for_conversion(8 << 30)).unwrap();
        let mut cmd = Command::new(&exe);
        job.spawn(&mut cmd, 0x0800_0000).map(|_| ())
    })
    .expect("the job start of a file that is not a program hung: Windows is waiting for a click on a message box");
    let e = start.expect_err("a two-byte text file was started as a program");
    assert!(matches!(refused_code(&e), Some(193) | Some(216) | Some(11)), "the start failed for another reason: {e}");
    // SAFETY: plain FFI call.
    assert_eq!(unsafe { GetErrorMode() } & WANT, WANT, "a job start did not set the error mode it needs");

    // 2. The engine supervisor's own start: the path that hung the full test run, and the one a wrong interpreter path in a
    //    build reaches. It runs a runtime of its own on its thread, so a stuck start cannot hold this thread's runtime open.
    // SAFETY: plain FFI call; the first start is done, so nothing else of this process is spawning now.
    unsafe {
        SetErrorMode(0);
    }
    let lib = Library::new(t.path().join("lib"));
    let spec = LaunchSpec {
        engine: EngineId::Strata,
        command: bad,
        args: vec![],
        env: Default::default(),
        env_clear: false,
        cwd: t.path().to_path_buf(),
        endpoint: Endpoint { port: 1, health_path: "/health".into(), alias: "m".into() },
        files: vec![],
    };
    let started = Instant::now();
    let res = with_deadline(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let gateway = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
            EngineHost::new(lib, gateway).supervisor.start(&spec, &StartOptions::default(), vec![]).await
        })
    })
    .expect("the engine start of a file that is not a program hung: Windows is waiting for a click on a message box");
    let e = res.expect_err("a two-byte text file was started as the engine");
    assert!(matches!(e, Error::StartFailed { .. }), "the engine start failed for another reason: {e}");
    assert!(started.elapsed() < LIMIT + Duration::from_secs(1));
    // SAFETY: plain FFI call.
    assert_eq!(unsafe { GetErrorMode() } & WANT, WANT, "the engine start did not set the error mode it needs");
}
