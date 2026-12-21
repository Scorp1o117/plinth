//! Renaming and deleting folders that a program was using a moment ago.
//!
//! On Windows a folder cannot be renamed or deleted while any file in it is open or mapped, and a
//! process that has just exited (`wait()` returned) can keep its program file locked for a short
//! time, as can security software that is scanning a file it just saw. The same happens when the
//! user stops a model and presses update at once. These helpers retry for a short, bounded time on
//! the errors that mean "in use" and then return the last error with a plain explanation.

use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

/// How long a rename or delete is retried before giving up.
pub(crate) const SETTLE: Duration = Duration::from_secs(5);
const PAUSE: Duration = Duration::from_millis(100);

/// True for the errors that mean another program holds the file: access denied (5), sharing
/// violation (32) and lock violation (33) on Windows. Other systems have no such errors.
pub(crate) fn is_in_use(e: &io::Error) -> bool {
    cfg!(windows) && matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33))
}

/// An I/O failure from the bounded retry, with the OS error number of the last attempt kept beside it. The number is
/// the one an actual attempt returned (error 5, 32 or 33 for a lock that never cleared, or 183 for an existing target);
/// `error` is that attempt's error, with the in-use explanation added after the wait runs out.
#[derive(Debug)]
pub(crate) struct RetryError {
    pub error: io::Error,
    pub raw_os_error: Option<i32>,
}

/// Why a cancellable bounded move did not complete: the user cancelled it before another attempt, or the last attempt
/// returned an error. A move that actually succeeded is always `Ok`, even if cancellation arrived during that call.
#[derive(Debug)]
pub(crate) enum MoveError {
    Cancelled,
    Io(RetryError),
}

/// The original OS error with the bounded-wait explanation added after a Windows in-use error outlived the retries.
pub(crate) fn with_in_use_explanation(e: io::Error) -> io::Error {
    let kind = e.kind();
    io::Error::new(kind, format!("{e}. Another program still has files in it open (a model that was just stopped, or security software scanning them); try again in a moment"))
}

/// Runs `op` until it succeeds, fails, `limit` has passed, or `cancelled` is true. Cancellation is checked before every
/// attempt, while waiting between attempts, and after a failed attempt; once `op` returns `Ok` the move is finished and
/// is never turned into a cancellation afterwards.
fn retry_in_use_detailed_when<T>(
    limit: Duration,
    mut cancelled: impl FnMut() -> bool,
    mut pause: impl FnMut(),
    mut op: impl FnMut() -> io::Result<T>,
) -> Result<T, MoveError> {
    let t0 = Instant::now();
    loop {
        if cancelled() {
            return Err(MoveError::Cancelled);
        }
        match op() {
            Ok(v) => return Ok(v),
            Err(e) => {
                if cancelled() {
                    return Err(MoveError::Cancelled);
                }
                if !is_in_use(&e) {
                    return Err(MoveError::Io(RetryError { raw_os_error: e.raw_os_error(), error: e }));
                }
                if t0.elapsed() >= limit {
                    let raw_os_error = e.raw_os_error();
                    return Err(MoveError::Io(RetryError { error: with_in_use_explanation(e), raw_os_error }));
                }
                pause();
            }
        }
    }
}

/// Runs `op` until it succeeds, fails with an error that is not "in use", or `limit` has passed
/// since the first try. `pause` is called between tries. An "in use" error that lasts is returned
/// as an error whose text says what was probably holding the files, with its OS number kept beside it.
fn retry_in_use_detailed<T>(limit: Duration, pause: impl FnMut(), op: impl FnMut() -> io::Result<T>) -> Result<T, RetryError> {
    match retry_in_use_detailed_when(limit, || false, pause, op) {
        Ok(v) => Ok(v),
        Err(MoveError::Io(e)) => Err(e),
        Err(MoveError::Cancelled) => unreachable!("the non-cancellable retry never cancels"),
    }
}

/// Runs `op` until it succeeds, fails with an error that is not "in use", or `limit` has passed
/// since the first try. `pause` is called between tries. An "in use" error that lasts is returned
/// as an error whose text says what was probably holding the files.
pub(crate) fn retry_in_use<T>(limit: Duration, pause: impl FnMut(), op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    retry_in_use_detailed(limit, pause, op).map_err(|e| e.error)
}

pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    retry_in_use(SETTLE, || std::thread::sleep(PAUSE), || std::fs::rename(from, to))
}

/// Moves `from` to `to`, waiting the bounded [`SETTLE`] time only for the errors that mean a file in the folder is in
/// use. On Windows this is an atomic no-replace move: one `MoveFileExW` call without `MOVEFILE_REPLACE_EXISTING`
/// refuses any target that exists or appears while the source is held — even an empty folder or a file — with
/// "already exists" (183), and never replaces or deletes it. Both paths become absolute extended-length (`\\?\`)
/// paths lexically, without canonicalizing the destination, which may not exist yet.
///
/// The no-replace guarantee is Windows-only. The other systems (the Linux test build) check `to` first and then use
/// `std::fs::rename`; that check and rename are separate operations, so it does not promise atomic no-replace under
/// a race.
pub(crate) fn rename_no_replace(from: &Path, to: &Path) -> Result<(), RetryError> {
    retry_in_use_detailed(SETTLE, || std::thread::sleep(PAUSE), || rename_no_replace_once(from, to))
}

/// The cancellable form of [`rename_no_replace`]: checks `cancelled` before every attempt, while waiting between
/// attempts, and after a failed attempt. If the move itself succeeds, it is returned as success even when cancellation
/// is requested concurrently; once cancelled, the move is not attempted again and no target is replaced or deleted.
///
/// The no-replace guarantee is the same Windows-only one as [`rename_no_replace`].
pub(crate) fn rename_no_replace_cancellable(
    from: &Path,
    to: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), MoveError> {
    retry_in_use_detailed_when(SETTLE, || cancelled(), || wait_or_cancel(cancelled), || rename_no_replace_once(from, to))
}

fn wait_or_cancel(cancelled: &dyn Fn() -> bool) {
    let mut left = PAUSE;
    while !left.is_zero() {
        if cancelled() {
            return;
        }
        let step = left.min(Duration::from_millis(10));
        std::thread::sleep(step);
        left = left.saturating_sub(step);
    }
}

#[cfg(windows)]
fn wide_extended_path(path: &Path) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    // Resolve `.`, `..` and separators lexically; the destination may not exist yet, so it cannot be canonicalized.
    let absolute = std::path::absolute(path)?;
    let mut wide: Vec<u16> = absolute.as_os_str().encode_wide().collect();
    let slash = '\\' as u16;
    let forward = '/' as u16;
    for unit in &mut wide {
        if *unit == forward {
            *unit = slash;
        }
    }
    let question = '?' as u16;
    let dot = '.' as u16;
    let mut out = Vec::with_capacity(wide.len() + 8);
    if wide.starts_with(&[slash, slash, question, slash]) || wide.starts_with(&[slash, slash, dot, slash]) {
        // Already in a Windows namespace: `\\?\` extended-length or `\\.\` local device. `\\.\` is not a UNC
        // share, so preserve the device prefix instead of turning it into `\\?\UNC\.\...`.
        out.extend_from_slice(&wide);
    } else if wide.starts_with(&[slash, slash]) {
        // A UNC path needs its own verbatim prefix; `\\?\` alone would not name the network share.
        out.extend_from_slice(&[slash, slash, question, slash]);
        out.extend_from_slice(&['U' as u16, 'N' as u16, 'C' as u16, slash]);
        out.extend_from_slice(&wide[2..]);
    } else {
        out.extend_from_slice(&[slash, slash, question, slash]);
        out.extend_from_slice(&wide);
    }
    out.push(0);
    Ok(out)
}

#[cfg(windows)]
fn rename_no_replace_once(from: &Path, to: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let from = wide_extended_path(from)?;
    let to = wide_extended_path(to)?;
    // SAFETY: both paths are null-terminated wide strings that outlive the call; flags 0 is a move without replacing
    // an existing target. The source and destination are siblings in the library, so no cross-volume copy is wanted.
    let moved = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) };
    if moved != 0 {
        return Ok(());
    }
    let first = io::Error::last_os_error();
    // A local DOS drive path can hit the Win32 path-length limit when passed as `\\.\C:\...`; the same
    // drive path in the verbatim namespace (`\\?\C:\...`) keeps the no-replace move working for long paths,
    // while short `\\.\` paths stay untouched. Non-drive device paths (pipes, devices) are never rewritten.
    if let (Some(verbatim_from), Some(verbatim_to)) = (verbatim_drive_path(&from), verbatim_drive_path(&to)) {
        let moved = unsafe { MoveFileExW(verbatim_from.as_ptr(), verbatim_to.as_ptr(), 0) };
        if moved != 0 {
            return Ok(());
        }
        return Err(io::Error::last_os_error());
    }
    Err(first)
}

#[cfg(windows)]
fn verbatim_drive_path(wide: &[u16]) -> Option<Vec<u16>> {
    let slash = 92u16;
    let dot = '.' as u16;
    let colon = ':' as u16;
    let letter = matches!(wide.get(4), Some(0x41..=0x5A | 0x61..=0x7A));
    if wide.len() > 7 && wide[0] == slash && wide[1] == slash && wide[2] == dot && wide[3] == slash && letter && wide[5] == colon && wide[6] == slash {
        let mut out = wide.to_vec();
        out[2] = '?' as u16;
        Some(out)
    } else {
        None
    }
}

#[cfg(not(windows))]
fn rename_no_replace_once(from: &Path, to: &Path) -> io::Result<()> {
    // The Linux test build only: this pre-check keeps a sequential call from replacing an existing target, but it is
    // not atomic (see `rename_no_replace`).
    if to.exists() {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{} already exists", to.display())));
    }
    std::fs::rename(from, to)
}

/// Move one file to a path that must not already exist, using an atomic same-volume
/// no-replace primitive. There is no check-then-rename and no cross-volume copy.
///
/// Windows uses `MoveFileExW` without `MOVEFILE_REPLACE_EXISTING` (the existing
/// `rename_no_replace_once`). Linux uses `renameat2(RENAME_NOREPLACE)` and macOS
/// uses `renamex_np(RENAME_EXCL)`. Platforms/filesystems without the primitive
/// return `ErrorKind::Unsupported`; every other OS error (including permission
/// errors) is returned unchanged so callers can report it and keep recovery data.
pub(crate) fn move_file_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        rename_no_replace_once(from, to)
    }
    #[cfg(target_os = "linux")]
    {
        linux_file_rename_noreplace(from, to).map_err(linux_atomic_rename_error)
    }
    #[cfg(target_os = "macos")]
    {
        macos_file_rename_noreplace(from, to).map_err(macos_atomic_rename_error)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = (from, to);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "atomic no-replace rename is not supported on this platform",
        ))
    }
}

#[cfg(target_os = "linux")]
fn linux_file_rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn renameat2(
            olddirfd: c_int,
            oldpath: *const c_char,
            newdirfd: c_int,
            newpath: *const c_char,
            flags: c_uint,
        ) -> c_int;
    }
    const AT_FDCWD: c_int = -100;
    const RENAME_NOREPLACE: c_uint = 1;
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "path contains an interior NUL byte");
    let from = CString::new(from.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(|_| invalid())?;
    // SAFETY: the two CStrings are NUL-terminated and live for the call; AT_FDCWD
    // ignores the directory descriptors.
    let rc = unsafe { renameat2(AT_FDCWD, from.as_ptr(), AT_FDCWD, to.as_ptr(), RENAME_NOREPLACE) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "linux")]
fn linux_atomic_rename_error(error: io::Error) -> io::Error {
    // ENOSYS/ENOTSUP/EOPNOTSUPP/EINVAL/EXDEV: the filesystem/kernel cannot
    // provide an atomic no-replace rename; never fall back to check-then-rename.
    if matches!(error.raw_os_error(), Some(18 | 22 | 38 | 95)) {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!("atomic no-replace rename is unavailable on this filesystem: {error}"),
        )
    } else {
        error
    }
}

#[cfg(target_os = "macos")]
fn macos_file_rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::raw::{c_char, c_int};
    use std::os::unix::ffi::OsStrExt;
    extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: u32) -> c_int;
    }
    const RENAME_EXCL: u32 = 0x0000_0004;
    let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "path contains an interior NUL byte");
    let from = CString::new(from.as_os_str().as_bytes()).map_err(|_| invalid())?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(|_| invalid())?;
    // SAFETY: the two CStrings are NUL-terminated and live for the call.
    let rc = unsafe { renamex_np(from.as_ptr(), to.as_ptr(), RENAME_EXCL) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn macos_atomic_rename_error(error: io::Error) -> io::Error {
    // EXDEV/EINVAL/ENOSYS/ENOTSUP: the filesystem cannot provide atomic
    // no-replace rename; never fall back to check-then-rename.
    if matches!(error.raw_os_error(), Some(18 | 22 | 38 | 45 | 78)) {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!("atomic no-replace rename is unavailable on this filesystem: {error}"),
        )
    } else {
        error
    }
}

pub(crate) fn remove_dir_all(dir: &Path) -> io::Result<()> {
    retry_in_use(SETTLE, || std::thread::sleep(PAUSE), || std::fs::remove_dir_all(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::path::{Path, PathBuf};

    fn in_use() -> io::Error {
        io::Error::from_raw_os_error(32)
    }

    #[cfg(windows)]
    #[test]
    fn a_lock_that_clears_is_waited_for() {
        let tries = Cell::new(0);
        let pauses = Cell::new(0);
        let r = retry_in_use(
            Duration::from_secs(30),
            || pauses.set(pauses.get() + 1),
            || {
                tries.set(tries.get() + 1);
                if tries.get() < 4 { Err(in_use()) } else { Ok(7) }
            },
        );
        assert_eq!(r.unwrap(), 7);
        assert_eq!((tries.get(), pauses.get()), (4, 3));
    }

    #[cfg(windows)]
    #[test]
    fn a_lock_that_stays_gives_up_with_a_clear_error() {
        let tries = Cell::new(0);
        let r: io::Result<()> = retry_in_use(Duration::from_millis(60), || std::thread::sleep(Duration::from_millis(20)), || {
            tries.set(tries.get() + 1);
            Err(in_use())
        });
        let e = r.unwrap_err();
        assert!(tries.get() >= 2 && tries.get() < 20, "{}", tries.get());
        assert!(e.to_string().contains("Another program still has files in it open"), "{e}");
    }

    #[test]
    fn other_errors_are_not_retried() {
        let tries = Cell::new(0);
        let r: io::Result<()> = retry_in_use(Duration::from_secs(30), || panic!("must not wait"), || {
            tries.set(tries.get() + 1);
            Err(io::Error::from(io::ErrorKind::NotFound))
        });
        assert_eq!(r.unwrap_err().kind(), io::ErrorKind::NotFound);
        assert_eq!(tries.get(), 1);
    }

    #[test]
    fn a_plain_rename_works() {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        rename(&a, &b).unwrap();
        assert!(b.is_dir() && !a.exists());
        remove_dir_all(&b).unwrap();
        assert!(!b.exists());
    }

    #[test]
    fn a_move_to_a_free_name_works() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("new.txt"), b"new").unwrap();
        let free = t.path().join("free");
        rename_no_replace(&src, &free).unwrap();
        assert!(free.join("new.txt").is_file() && !src.exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_no_replace_refuses_every_existing_target() {
        let t = tempfile::tempdir().unwrap();
        for (name, prepare) in [
            ("file", (|p: &Path| std::fs::write(p, b"keep").unwrap()) as fn(&Path)),
            ("empty-dir", (|p: &Path| std::fs::create_dir(p).unwrap()) as fn(&Path)),
            ("full-dir", (|p: &Path| {
                std::fs::create_dir(p).unwrap();
                std::fs::write(p.join("old.txt"), b"keep").unwrap();
            }) as fn(&Path)),
        ] {
            let src = t.path().join(format!("src-{name}"));
            let dest = t.path().join(format!("dest-{name}"));
            std::fs::create_dir(&src).unwrap();
            std::fs::write(src.join("new.txt"), b"new").unwrap();
            prepare(&dest);
            let t0 = Instant::now();
            let e = rename_no_replace(&src, &dest).unwrap_err();
            assert!(t0.elapsed() < Duration::from_secs(1), "{name} waited as if the target were a lock");
            assert_eq!(e.error.kind(), io::ErrorKind::AlreadyExists, "{name}: {e:?}");
            assert_eq!(e.raw_os_error, Some(183), "{name}");
            assert!(src.join("new.txt").is_file(), "{name} moved the source");
            if dest.is_dir() {
                assert!(!dest.join("new.txt").exists(), "{name} overwrote the target folder");
            } else {
                assert_eq!(std::fs::read(&dest).unwrap(), b"keep", "{name} overwrote the target file");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_long_path_destination_that_does_not_exist_yet_is_moved_and_existing_target_is_kept() {
        use std::os::windows::ffi::OsStrExt;
        let t = tempfile::tempdir().unwrap();
        let mut base = t.path().join("long");
        for i in 0..8 {
            base.push(format!("segment-{i}-{}", "x".repeat(24)));
        }
        std::fs::create_dir_all(&base).unwrap();

        let src = base.join("src-new");
        let dest = base.join("dest-does-not-exist-yet");
        assert!(dest.as_os_str().encode_wide().count() > 260, "the test path itself must be a long path");
        assert!(!dest.exists());
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("new.txt"), b"new").unwrap();
        rename_no_replace(&src, &dest).unwrap();
        assert!(dest.join("new.txt").is_file() && !src.exists());

        let src = base.join("src-again");
        let existing = base.join("existing-target");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("new.txt"), b"new").unwrap();
        std::fs::create_dir(&existing).unwrap();
        std::fs::write(existing.join("keep.txt"), b"keep").unwrap();
        let e = rename_no_replace(&src, &existing).unwrap_err();
        assert_eq!(e.raw_os_error, Some(183));
        assert!(src.join("new.txt").is_file());
        assert_eq!(std::fs::read(existing.join("keep.txt")).unwrap(), b"keep");
        assert!(!existing.join("new.txt").exists());
    }

    #[test]
    fn a_non_retryable_move_error_is_returned_at_once() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("src");
        std::fs::create_dir(&src).unwrap();
        let dest = t.path().join("missing-parent").join("dest");
        let t0 = Instant::now();
        let e = rename_no_replace(&src, &dest).unwrap_err();
        assert!(t0.elapsed() < Duration::from_secs(1), "a missing parent is not a lock");
        assert_eq!(e.error.kind(), io::ErrorKind::NotFound, "{e:?}");
        assert_eq!(e.raw_os_error, e.error.raw_os_error());
        assert!(e.raw_os_error.is_some());
        assert!(src.is_dir() && !dest.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_short_lived_handle_is_waited_for_by_no_replace() {
        use std::os::windows::fs::OpenOptionsExt;
        let t = tempfile::tempdir().unwrap();
        let (src, dest) = (t.path().join("src"), t.path().join("dest"));
        std::fs::create_dir(&src).unwrap();
        let held = src.join("held.bin");
        std::fs::write(&held, b"held").unwrap();
        let f = std::fs::OpenOptions::new().read(true).share_mode(0).open(&held).unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(f);
        });
        let t0 = Instant::now();
        rename_no_replace(&src, &dest).unwrap();
        let waited = t0.elapsed();
        release.join().unwrap();
        assert!(waited >= Duration::from_millis(200), "the move did not wait for the handle: {waited:?}");
        assert!(dest.join("held.bin").is_file() && !src.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_persistent_lock_keeps_its_os_error_number_beside_the_explanation() {
        let tries = Cell::new(0);
        let r: Result<(), RetryError> = retry_in_use_detailed(
            Duration::from_millis(60),
            || std::thread::sleep(Duration::from_millis(20)),
            || {
                tries.set(tries.get() + 1);
                Err(io::Error::from_raw_os_error(5))
            },
        );
        let e = r.unwrap_err();
        assert_eq!(e.raw_os_error, Some(5));
        assert_eq!(e.error.kind(), io::ErrorKind::PermissionDenied);
        assert!(e.error.to_string().contains("Another program still has files in it open"), "{}", e.error);
        assert!(e.error.to_string().contains("os error 5"), "{}", e.error);
    }

    #[test]
    fn a_cancelled_move_is_not_attempted_and_a_finished_move_is_not_reported_as_cancelled() {
        let called = Cell::new(false);
        let r: Result<(), MoveError> = retry_in_use_detailed_when(
            Duration::from_secs(30),
            || true,
            || panic!("cancelled before the move must not wait"),
            || {
                called.set(true);
                Ok(())
            },
        );
        assert!(matches!(r, Err(MoveError::Cancelled)));
        assert!(!called.get(), "the move was attempted after cancellation");

        // Cancellation arriving while the winning move call is in flight must not turn that finished move into a cancel.
        let cancelled = Cell::new(false);
        let attempts = Cell::new(0);
        let r: Result<u8, MoveError> = retry_in_use_detailed_when(
            Duration::from_secs(30),
            || cancelled.get(),
            || panic!("a successful move must not wait"),
            || {
                attempts.set(attempts.get() + 1);
                cancelled.set(true);
                Ok(9)
            },
        );
        assert_eq!(r.unwrap(), 9);
        assert_eq!(attempts.get(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn a_cancel_during_the_wait_prevents_another_move_attempt() {
        let cancelled = Cell::new(false);
        let attempts = Cell::new(0);
        let pauses = Cell::new(0);
        let r: Result<(), MoveError> = retry_in_use_detailed_when(
            Duration::from_secs(30),
            || cancelled.get(),
            || {
                pauses.set(pauses.get() + 1);
                cancelled.set(true);
            },
            || {
                attempts.set(attempts.get() + 1);
                Err(in_use())
            },
        );
        assert!(matches!(r, Err(MoveError::Cancelled)));
        assert_eq!((attempts.get(), pauses.get()), (1, 1), "cancel during the wait must stop before a second attempt");

        // Cancellation seen right after a failed attempt returns at once without waiting or trying again.
        let cancelled = Cell::new(false);
        let attempts = Cell::new(0);
        let r: Result<(), MoveError> = retry_in_use_detailed_when(
            Duration::from_secs(30),
            || cancelled.get(),
            || panic!("cancelled after a failed attempt must not wait"),
            || {
                attempts.set(attempts.get() + 1);
                cancelled.set(true);
                Err(in_use())
            },
        );
        assert!(matches!(r, Err(MoveError::Cancelled)));
        assert_eq!(attempts.get(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn windows_move_paths_keep_devices_unc_and_extended_prefixes() {
        use std::os::windows::ffi::OsStrExt;
        let b = char::from(92u8);
        let wide = |p: &Path| {
            let mut w = wide_extended_path(p).unwrap();
            assert_eq!(w.pop(), Some(0));
            w
        };

        // A local DOS device path is already a device-namespace path, not a UNC share.
        let dos = PathBuf::from(format!("{b}{b}.{b}I:{b}lib{b}engine"));
        assert_eq!(wide(&dos), dos.as_os_str().encode_wide().collect::<Vec<_>>());

        // Ordinary paths, including a destination that does not exist yet and `..`, become absolute extended-length paths.
        let plain = PathBuf::from(format!("I:{b}lib{b}..{b}lib{b}engine"));
        let expect = format!("{b}{b}?{b}I:{b}lib{b}engine");
        assert_eq!(wide(&plain), expect.encode_utf16().collect::<Vec<_>>());

        // A UNC share needs the verbatim UNC prefix, not a plain extended-length prefix.
        let unc = PathBuf::from(format!("{b}{b}server{b}share{b}engine"));
        let expect = format!("{b}{b}?{b}UNC{b}server{b}share{b}engine");
        assert_eq!(wide(&unc), expect.encode_utf16().collect::<Vec<_>>());

        // Existing extended prefixes are preserved once, whether drive or UNC.
        let extended = PathBuf::from(format!("{b}{b}?{b}I:{b}lib{b}engine"));
        assert_eq!(wide(&extended), extended.as_os_str().encode_wide().collect::<Vec<_>>());
        let extended_unc = PathBuf::from(format!("{b}{b}?{b}UNC{b}server{b}share{b}engine"));
        assert_eq!(wide(&extended_unc), extended_unc.as_os_str().encode_wide().collect::<Vec<_>>());

        // Forward slashes are normalized before the prefix is chosen, and NUL cannot truncate a path.
        let mixed = PathBuf::from("I:/lib/../lib/engine");
        assert_eq!(wide(&mixed), expect_for_drive(&b));
        let nul = std::ffi::OsString::from(format!("I:{b}a{}b", char::from(0u8)));
        assert_eq!(wide_extended_path(Path::new(&nul)).unwrap_err().kind(), io::ErrorKind::InvalidInput);

        fn expect_for_drive(b: &char) -> Vec<u16> {
            format!("{b}{b}?{b}I:{b}lib{b}engine").encode_utf16().collect()
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_dos_device_paths_are_moved_without_becoming_unc() {
        let t = tempfile::tempdir().unwrap();
        let b = char::from(92u8);
        let dos = |p: &Path| PathBuf::from(format!("{b}{b}.{b}{}", p.to_string_lossy()));
        let src = t.path().join("src");
        let dest = t.path().join("dest");
        std::fs::create_dir(&src).unwrap();
        std::fs::write(src.join("new.txt"), b"new").unwrap();
        let abs = std::path::absolute(t.path()).unwrap();
        if !abs.to_string_lossy().starts_with(|c: char| c.is_ascii_alphabetic()) {
            eprintln!("skipping DOS device move because tempdir is not on a drive path: {}", abs.display());
            return;
        }
        rename_no_replace(&dos(&src), &dos(&dest)).unwrap();
        assert!(dest.join("new.txt").is_file() && !src.exists());

        // A long local DOS device path still moves (the verbatim drive form avoids the Win32 path limit)
        // and keeps the no-replace refusal for an existing destination.
        let mut long = abs.clone();
        for i in 0..10 {
            long.push(format!("segment-{i}-{}", "x".repeat(20)));
        }
        std::fs::create_dir_all(&long).unwrap();
        let long_src = long.join("src-long");
        let long_dest = long.join("dest-long");
        std::fs::create_dir(&long_src).unwrap();
        std::fs::write(long_src.join("new.txt"), b"new").unwrap();
        assert!(long_dest.to_string_lossy().len() > 260);
        rename_no_replace(&dos(&long_src), &dos(&long_dest)).unwrap();
        assert!(long_dest.join("new.txt").is_file() && !long_src.exists());
        let existing_src = long.join("src-existing");
        let existing_dest = long.join("dest-existing");
        std::fs::create_dir(&existing_src).unwrap();
        std::fs::write(existing_src.join("new.txt"), b"new").unwrap();
        std::fs::create_dir(&existing_dest).unwrap();
        std::fs::write(existing_dest.join("keep.txt"), b"keep").unwrap();
        let e = rename_no_replace(&dos(&existing_src), &dos(&existing_dest)).unwrap_err();
        assert_eq!(e.raw_os_error, Some(183));
        assert_eq!(std::fs::read(existing_dest.join("keep.txt")).unwrap(), b"keep");
        assert!(!existing_dest.join("new.txt").exists());
    }

    #[test]
    fn move_file_no_replace_moves_to_free_name_and_refuses_existing_target() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        let existing = tmp.path().join("existing");
        std::fs::write(&src, b"new-approved").unwrap();
        move_file_no_replace(&src, &dst).unwrap();
        assert!(!src.exists() && std::fs::read(&dst).unwrap() == b"new-approved");
        std::fs::write(&src, b"replacement-must-not-land").unwrap();
        std::fs::write(&existing, b"concurrent-kept").unwrap();
        let error = move_file_no_replace(&src, &existing).unwrap_err();
        assert!(matches!(error.kind(), io::ErrorKind::AlreadyExists)
            || matches!(error.raw_os_error(), Some(17 | 80 | 183)), "{error:?}");
        assert_eq!(std::fs::read(&existing).unwrap(), b"concurrent-kept");
        assert_eq!(std::fs::read(&src).unwrap(), b"replacement-must-not-land");
    }
}
