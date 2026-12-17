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

/// Runs `op` until it succeeds, fails with an error that is not "in use", or `limit` has passed
/// since the first try. `pause` is called between tries. An "in use" error that lasts is returned
/// as an error whose text says what was probably holding the files, with its OS number kept beside it.
fn retry_in_use_detailed<T>(limit: Duration, mut pause: impl FnMut(), mut op: impl FnMut() -> io::Result<T>) -> Result<T, RetryError> {
    let t0 = Instant::now();
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if is_in_use(&e) => {
                if t0.elapsed() >= limit {
                    let raw_os_error = e.raw_os_error();
                    return Err(RetryError {
                        error: io::Error::new(
                            e.kind(),
                            format!("{e}. Another program still has files in it open (a model that was just stopped, or security software scanning them); try again in a moment"),
                        ),
                        raw_os_error,
                    });
                }
                pause();
            }
            Err(e) => return Err(RetryError { raw_os_error: e.raw_os_error(), error: e }),
        }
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
    let mut out = Vec::with_capacity(wide.len() + 8);
    if wide.starts_with(&[slash, slash, question, slash]) {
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
    if moved == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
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

pub(crate) fn remove_dir_all(dir: &Path) -> io::Result<()> {
    retry_in_use(SETTLE, || std::thread::sleep(PAUSE), || std::fs::remove_dir_all(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::path::Path;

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
}
