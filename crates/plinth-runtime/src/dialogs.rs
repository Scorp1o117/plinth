//! Windows hard-error dialogs: Plinth never stops on a message box nobody can click.
//!
//! `CreateProcessW` asks the **calling** process' error mode before it answers "that is not a program" (a text file named
//! `.exe`, an old 16-bit image) with a modal dialog instead of an error. The dialog belongs to no window Plinth could
//! close, and `CreateProcessW` does not return while it is up. That is bad enough on a desktop; on a run without a visible
//! window station (a service, a scheduled task, the test runner started with `Start-Process`) nobody can click it, and the
//! start waits for ever. Rust also serialises process starts behind one process-wide lock, so the stuck start then blocks
//! every other program of the same process: one wrong path in `settings.json` — a converter or interpreter that is not a
//! program — froze a whole test run with 0 CPU, 10 threads waiting inside `Command::spawn` and no child process at all.
//!
//! So every place that starts a program calls [`no_system_error_dialogs`] first. It is cheap — two kernel calls, and the
//! second only when the mode is not right yet — and it repairs the mode rather than trusting it: an error mode is inherited
//! from the parent, `Start-Process` in PowerShell 7 hands a child the default (0), and another library in the same process
//! may have changed it since. With the two bits set, the same start fails like any other: `CreateProcessW` returns `false`
//! with `ERROR_BAD_EXE_FORMAT` (193), `ERROR_EXE_MACHINE_TYPE_MISMATCH` (216), or the error the image itself reports.
//!
//! The bits are the two `cmd.exe` sets (`SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX`), so Plinth behaves the same
//! whether a person started it from a console or from Explorer. `plinth.exe` and the desktop app set them once at startup
//! as well, and every child process then inherits them. The `CREATE_DEFAULT_ERROR_MODE` creation flag does not help here: it
//! chooses the *child's* mode, while this box is raised in the caller, before the child exists.

/// Keeps Windows from stopping Plinth with a hard-error message box. Call it before starting any program.
///
/// Idempotent, thread-safe and cheap: it reads the process' error mode, and sets the two bits only when they are missing.
/// `SEM_FAILCRITICALERRORS` is read by `CreateProcessW` in the process that calls it, not in the child, which is why this
/// runs in the caller (usually `job::JobObject::spawn` or the engine supervisor) and not only at startup.
pub fn no_system_error_dialogs() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX};
        let want = SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX;
        // SAFETY: two plain FFI calls without pointers or state of ours; the mode is process-wide by definition.
        unsafe {
            let now = GetErrorMode();
            if now & want != want {
                SetErrorMode(now | want);
            }
        }
    }
    // Every other system opens its programs differently and has no such box to begin with.
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Diagnostics::Debug::{GetErrorMode, SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX};

    /// The bits are set, and setting them again changes nothing else (a bit the parent or another library set stays).
    /// That a mode cleared by a parent is repaired is tested on its own in `tests/no_error_dialog.rs`, where setting the
    /// mode to 0 cannot race a spawn of another test of this binary.
    #[test]
    fn the_two_bits_are_set_and_nothing_else_changes() {
        // SAFETY: plain FFI calls without pointers.
        unsafe {
            no_system_error_dialogs();
            let after = GetErrorMode();
            assert_eq!(after & SEM_FAILCRITICALERRORS, SEM_FAILCRITICALERRORS);
            assert_eq!(after & SEM_NOOPENFILEERRORBOX, SEM_NOOPENFILEERRORBOX);
            // a bit of the caller's own (SEM_NOGPFAULTERRORBOX) is left alone
            SetErrorMode(after | 0x0002);
            no_system_error_dialogs();
            assert_eq!(GetErrorMode() & 0x0002, 0x0002, "an unrelated bit was cleared");
            assert_eq!(GetErrorMode() & (SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX), SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX);
        }
    }
}
