//! One gateway per library (`docs/instances-v1.md` section 8): `<library>/instances/.gateway.lock`.
//!
//! A port is a weak proof. `bind_checked` refuses a second gateway that picked the *same* port, but two
//! processes told to listen on two different ports both bind happily and both start engines for the same
//! instance record: two owners, one model file, two pids, and no way for a client to know which one
//! answers. So "this process is the gateway for this library" is a **library-level lock**:
//!
//! * the file is [`GATEWAY_LOCK_FILE`] in the library's `instances` folder, and the process takes an
//!   exclusive, non-blocking lock on it and keeps the handle for the whole time it is that library's
//!   gateway;
//! * the file's **lock** is the proof, never its text: a process that crashes leaves the text behind and
//!   only the kernel drops the lock, so a `try_lock` that succeeds means the previous holder is gone,
//!   whatever the text says. Nothing here asks the operating system whether a pid is alive — a pid is
//!   reused, and "a pid that looks alive" is not "this process is the gateway" (section 2.6 makes the
//!   same argument for ports);
//! * the holder writes `{"schema":1,"pid":…,"started_at":…,"gateway_port":…}` into the same file, for
//!   diagnostics and so the command line can point a person at the running gateway. The text is written
//!   *after* the lock is taken and cleared before it is let go, so a lock nobody holds is never mistaken
//!   for a live gateway;
//! * a second process that wants to be the gateway for this library fails the lock and refuses with
//!   `gateway_locked` (409), naming the holder's pid and port. It starts no engine and publishes no route.
//!
//! ## Why the lock covers one byte, not the whole file
//!
//! On Windows a byte-range lock is **mandatory**: another process cannot read the locked bytes at all,
//! so a whole-file `File::try_lock` would hide the holder's pid and port from exactly the process that
//! needs them — the one being refused. The lock therefore covers one byte at [`LOCK_AT`], past the text,
//! and everything before it stays readable by the command line, an editor or `Get-Content`. On Unix
//! `flock` is advisory and the whole file is locked; both are the platform lock the crate already uses
//! (`plinth_runtime::filelock`, the write lock of section 1.4), taken without waiting.
//!
//! ## It is not the write lock
//!
//! [`crate::instances::LOCK_FILE`] (`.lock`, section 1.4) is held for one read-modify-write of one record
//! and never across a start. This lock is held for the gateway's lifetime and says who may serve the
//! library at all. One lock, one purpose: a long record write is never mistaken for a live gateway, and a
//! live gateway never blocks a `create` (section 8).

use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, SystemTime};

use serde_json::{json, Value};

use plinth_core::msg::Code;

use crate::instances::GATEWAY_LOCK_FILE;
use crate::library::{utc_iso, Library};
use crate::manage::ManageError;

/// The byte the platform lock covers: past everything the text needs, so the text stays readable while
/// the lock is held (a mandatory byte-range lock on Windows would otherwise hide it).
const LOCK_AT: u64 = 4096;

/// How many times [`try_acquire`] retries a `try_lock` that found the lock held, before it believes there
/// is a holder. A reader's [`probe`] holds the lock for microseconds; a real gateway holds it for its
/// lifetime, so a few tries separate the two without making the refusal slow.
const ACQUIRE_TRIES: u32 = 8;
const ACQUIRE_RETRY: Duration = Duration::from_millis(10);

/// How long [`probe`] waits for a holder's text: it writes it immediately after taking the lock, so this
/// only covers the microseconds in between.
const READ_TRIES: u32 = 20;
const READ_RETRY: Duration = Duration::from_millis(5);

/// Who holds the library's gateway lock, as the holder wrote it there: diagnostics and a way for the
/// command line to find the running gateway. None of this is a proof of anything — the lock is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayHolder {
    /// The pid of the process that held the lock when it wrote this text.
    pub pid: u32,
    /// The port its gateway listened on (`None` when it could not say).
    pub gateway_port: Option<u16>,
    /// When it became the gateway (UTC, ISO 8601), when it wrote one.
    pub started_at: Option<String>,
}

impl GatewayHolder {
    fn to_json(&self) -> Value {
        let mut v = json!({ "schema": 1, "pid": self.pid });
        if let Some(p) = self.gateway_port {
            v["gateway_port"] = json!(p);
        }
        if let Some(t) = &self.started_at {
            v["started_at"] = json!(t);
        }
        v
    }

    /// Reads a holder out of the file's text: a record with a pid, no holder at all (an empty file, the
    /// marker a clean exit leaves, or a record in a shape this build does not read), or a text that is not a
    /// record yet (a holder between taking the lock and finishing its write).
    fn parse(bytes: &[u8]) -> Text {
        if bytes.iter().all(u8::is_ascii_whitespace) {
            return Text::NoHolder;
        }
        let Ok(v) = serde_json::from_slice::<Value>(bytes) else {
            return Text::Unwritten;
        };
        if v.get("released").and_then(Value::as_bool).unwrap_or(false) {
            return Text::NoHolder;
        }
        let Some(pid) = v.get("pid").and_then(Value::as_u64).filter(|p| *p > 0 && *p <= u32::MAX as u64) else {
            return Text::NoHolder;
        };
        Text::Holder(Self {
            pid: pid as u32,
            gateway_port: v
                .get("gateway_port")
                .and_then(Value::as_u64)
                .filter(|p| *p > 0 && *p <= u16::MAX as u64)
                .map(|p| p as u16),
            started_at: v.get("started_at").and_then(Value::as_str).map(str::to_string),
        })
    }
}

/// What the file's text holds: the holder, no holder at all, or a text that is not a record yet (a holder
/// writes it right after taking the lock, so a reader may catch the middle of that one write).
enum Text {
    Holder(GatewayHolder),
    NoHolder,
    Unwritten,
}

/// What the lock says about this library, without becoming its gateway.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// No process is this library's gateway: the file does not exist, or its lock is free. A text file
    /// left behind by a crash is *free* — only the kernel drops the lock.
    Free,
    /// A process holds the lock now. `holder` is the text it wrote, when it can be read.
    Held(Option<GatewayHolder>),
}

/// The library's gateway lock, held by this process: dropping it releases the lock (a clean exit leaves
/// nothing for the next start to reclaim).
#[derive(Debug)]
pub struct GatewayLock {
    /// Process-local ownership epoch. Never serialized or recovered from the lock file.
    pub(super) epoch: std::sync::Arc<()>,
    file: File,
    path: PathBuf,
    holder: GatewayHolder,
    reclaimed: Option<GatewayHolder>,
}

impl GatewayLock {
    /// The file this process locked.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// What this process wrote there: its pid, the port its gateway listens on, when it started.
    pub fn holder(&self) -> &GatewayHolder {
        &self.holder
    }

    /// The text that was still in the file although no process held the lock: a gateway that ended
    /// without releasing it. `None` for a first start and for a clean handover.
    pub fn reclaimed(&self) -> Option<&GatewayHolder> {
        self.reclaimed.as_ref()
    }

    /// One sentence for a person, when this start took over a crashed gateway's lock.
    pub fn reclaimed_note(&self) -> Option<String> {
        let old = self.reclaimed.as_ref()?;
        let mut was = format!("pid {}", old.pid);
        if let Some(p) = old.gateway_port {
            was.push_str(&format!(" on port {p}"));
        }
        if let Some(t) = &old.started_at {
            was.push_str(&format!(" (started {t})"));
        }
        Some(format!(
            "{} still named the gateway of {was}, yet no process holds its lock any more: that gateway ended without releasing it, so this one reclaimed it. The lock, not the pid written in the file, is the proof — a pid can be reused.",
            self.path.display()
        ))
    }
}

impl Drop for GatewayLock {
    fn drop(&mut self) {
        // A clean exit leaves nothing for the next start to reclaim, and the text goes *before* the lock
        // does. The file itself stays, like the write lock of section 1.4: another process may be waiting
        // on that very file, and a name nobody holds is the next holder's to write.
        let _ = write_text(&self.file, &json!({ "schema": 1, "released": true }).to_string());
        // Dropping the handle releases the lock (closing a handle drops every lock it holds).
    }
}

/// `<library>/instances/.gateway.lock` (section 1.1).
pub fn path(lib: &Library) -> PathBuf {
    lib.instances_dir().join(GATEWAY_LOCK_FILE)
}

/// `http://127.0.0.1:<port>`: where a gateway with that port answers on this PC.
pub fn url_of(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// Is a process this library's gateway right now? Takes the lock for an instant and lets it go again, so
/// it answers without becoming one. The file is not created when it does not exist: a library nothing
/// serves gains no lock file from a read.
pub fn probe(lib: &Library) -> std::io::Result<Probe> {
    let path = path(lib);
    if !path.is_file() {
        return Ok(Probe::Free);
    }
    let file = OpenOptions::new().read(true).write(true).truncate(false).open(&path)?;
    match lock_region(&file)? {
        // nobody holds it, so no process is this library's gateway (whatever the text says)
        true => Ok(Probe::Free),
        false => Ok(Probe::Held(read_holder(&path))),
    }
}

/// The text the holder wrote, without touching the lock: `None` when nobody wrote one, when the file is
/// absent, or when the text says the holder released it. Never a proof that a gateway runs.
pub fn holder(lib: &Library) -> Option<GatewayHolder> {
    read_holder(&path(lib))
}

/// Becomes this library's gateway, or refuses with `gateway_locked` (409) naming the process that already
/// is one. `gateway_port` is recorded for diagnostics and for the command line; nothing reads it as a
/// proof.
pub fn try_acquire(lib: &Library, gateway_port: u16) -> Result<GatewayLock, ManageError> {
    let path = path(lib);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err(&path, e))?;
    }
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)
        .map_err(|e| io_err(&path, e))?;
    let mut taken = false;
    for _ in 0..ACQUIRE_TRIES {
        match lock_region(&file) {
            Ok(true) => {
                taken = true;
                break;
            }
            Ok(false) => sleep(ACQUIRE_RETRY),
            Err(e) => return Err(io_err(&path, e)),
        }
    }
    if !taken {
        // The text may be unreadable (a holder between locking and writing it): say so instead of
        // refusing silently, and never guess that the holder is gone.
        return Err(refusal(&path, lib, read_holder(&path).as_ref()));
    }
    // The lock is ours. Any text still in the file was left by a process that ended without releasing
    // it: the kernel dropped that lock, and no pid was asked whether it is alive.
    let reclaimed = read_holder(&path);
    let holder = GatewayHolder {
        pid: std::process::id(),
        gateway_port: (gateway_port != 0).then_some(gateway_port),
        started_at: Some(utc_iso(SystemTime::now())),
    };
    write_text(&file, &holder.to_json().to_string()).map_err(|e| io_err(&path, e))?;
    Ok(GatewayLock { file, path, holder, reclaimed, epoch: Default::default() })
}

/// The refusal of a process that wanted to be this library's gateway. It names the holder (pid, port,
/// and the file that proves it) when the text could be read, and says plainly what was not done.
fn refusal(path: &Path, lib: &Library, holder: Option<&GatewayHolder>) -> ManageError {
    let library = lib.root().display().to_string();
    let (message, pid, port) = match holder {
        Some(h) => {
            let port = h.gateway_port.unwrap_or(0);
            let listening = match h.gateway_port {
                Some(p) => format!(", and its gateway listens on {}", url_of(p)),
                None => String::new(),
            };
            let message = format!(
                "another Plinth process (pid {}) is already the gateway for the library {library}{listening}: it holds {}. Two gateways for one library would run the same instances twice and write the same records, even on two different ports, so this process did not become one and started nothing. Ask that gateway instead (the `plinth instance …` commands do), or stop it first with `plinth stop`.",
                h.pid,
                path.display()
            );
            (message, h.pid, port)
        }
        None => {
            let message = format!(
                "another Plinth process is already the gateway for the library {library}: it holds {}, but its pid and port cannot be read from the file yet. Two gateways for one library would run the same instances twice, so this process did not become one and started nothing. Wait for it to finish starting (or stop it), then try again.",
                path.display()
            );
            (message, 0, 0)
        }
    };
    ManageError::new(409, Code::GatewayLocked, message)
        .with("pid", pid)
        .with("gateway_port", port)
}

/// The holder's text, or `None`. Never asks the lock: the text is written into the readable part of the
/// file, so this works while the holder holds it. A text that is not a record yet is waited for (bounded),
/// because the holder writes it immediately; a file that says "no holder" is answered at once.
fn read_holder(path: &Path) -> Option<GatewayHolder> {
    for _ in 0..READ_TRIES {
        let Ok(bytes) = std::fs::read(path) else {
            return None;
        };
        match GatewayHolder::parse(&bytes) {
            Text::Holder(h) => return Some(h),
            Text::NoHolder => return None,
            Text::Unwritten => sleep(READ_RETRY),
        }
    }
    None
}

/// Replaces the file's text without ever shrinking it: the rest keeps its length, padded with spaces, so
/// the byte the lock covers is past the text at every moment (JSON tolerates trailing spaces).
fn write_text(file: &File, text: &str) -> std::io::Result<()> {
    let mut bytes = text.as_bytes().to_vec();
    let was = file.metadata()?.len();
    if was > (LOCK_AT - 1) {
        // nothing this module writes comes near that: a file longer than the readable part is not one a
        // previous holder of this build wrote, so it is not kept (and a reader then says it cannot read a
        // holder, which is the truth rather than a guess)
        let _ = file.set_len(0);
    } else if (bytes.len() as u64) < was {
        bytes.resize(was as usize, b' ');
    }
    let mut f = file;
    f.seek(SeekFrom::Start(0))?;
    f.write_all(&bytes)?;
    f.flush()?;
    Ok(())
}

fn io_err(path: &Path, e: std::io::Error) -> ManageError {
    ManageError::new(
        500,
        Code::SettingsNotSaved,
        format!("cannot use {}: {e}", path.display()),
    )
}

/// Takes the exclusive, non-blocking lock this crate uses on [`LOCK_AT`]. `Ok(true)` means this process
/// holds it now, `Ok(false)` that another one does.
#[cfg(windows)]
fn lock_region(file: &File) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY};
    use windows_sys::Win32::System::IO::OVERLAPPED;

    // `OVERLAPPED::default()` is the zeroed struct this call fills in; the offset fields are the byte
    // the lock covers, and the value lives for the whole call.
    let mut overlapped = OVERLAPPED::default();
    overlapped.Anonymous.Anonymous.Offset = LOCK_AT as u32;
    overlapped.Anonymous.Anonymous.OffsetHigh = (LOCK_AT >> 32) as u32;
    // SAFETY: `file` owns a live handle for the call, and `overlapped` is a valid, outliving pointer.
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle(),
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let e = std::io::Error::last_os_error();
    if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        // another handle holds that byte: a gateway, or a process in the middle of probing
        Ok(false)
    } else {
        Err(e)
    }
}

/// `flock`, the same non-blocking lock the crate uses elsewhere. Advisory on Unix: the text stays
/// readable while the lock is held.
#[cfg(not(windows))]
fn lock_region(file: &File) -> std::io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::GatewayHolder;

    #[test]
    fn the_holder_text_is_read_leniently_and_a_clean_exit_is_not_a_holder() {
        use super::Text;
        let Text::Holder(h) = GatewayHolder::parse(
            br#"{"schema":1,"pid":42,"started_at":"2026-12-11T06:12:03.412Z","gateway_port":17870}"#,
        ) else {
            panic!("a holder");
        };
        assert_eq!((h.pid, h.gateway_port), (42, Some(17870)));
        // a newer build's extra fields do not make the text unreadable
        assert!(matches!(
            GatewayHolder::parse(br#"{"schema":2,"pid":7,"gateway_port":9,"something_new":true}"#),
            Text::Holder(_)
        ));
        // what a clean exit leaves, an empty file, and a record with no usable pid are all "no holder"
        assert!(matches!(GatewayHolder::parse(br#"{"schema":1,"released":true}   "#), Text::NoHolder));
        assert!(matches!(GatewayHolder::parse(b""), Text::NoHolder));
        assert!(matches!(GatewayHolder::parse(br#"{"pid":0}"#), Text::NoHolder), "a pid of 0 is no holder");
        // ... but half a record is a holder still writing it, waited for rather than read as "no holder"
        assert!(matches!(GatewayHolder::parse(b"{\"schema\":1,\"pi"), Text::Unwritten));
        // and another build's text is read as far as this one can
        let Text::Holder(odd) = GatewayHolder::parse(br#"{"pid":5,"gateway_port":70000}"#) else {
            panic!("a holder with an out-of-range port");
        };
        assert_eq!(odd.gateway_port, None, "a port outside u16 is not a port");
    }
}
