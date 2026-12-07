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

/// Runs `op` until it succeeds, fails with an error that is not "in use", or `limit` has passed
/// since the first try. `pause` is called between tries. An "in use" error that lasts is returned
/// as an error whose text says what was probably holding the files.
pub(crate) fn retry_in_use<T>(limit: Duration, mut pause: impl FnMut(), mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let t0 = Instant::now();
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if is_in_use(&e) => {
                if t0.elapsed() >= limit {
                    return Err(io::Error::new(
                        e.kind(),
                        format!("{e}. Another program still has files in it open (a model that was just stopped, or security software scanning them); try again in a moment"),
                    ));
                }
                pause();
            }
            Err(e) => return Err(e),
        }
    }
}

pub(crate) fn rename(from: &Path, to: &Path) -> io::Result<()> {
    retry_in_use(SETTLE, || std::thread::sleep(PAUSE), || std::fs::rename(from, to))
}

pub(crate) fn remove_dir_all(dir: &Path) -> io::Result<()> {
    retry_in_use(SETTLE, || std::thread::sleep(PAUSE), || std::fs::remove_dir_all(dir))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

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
}
