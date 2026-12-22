//! Which installed build of an engine is the active one.
//!
//! `<library>/engines/<engine>/active.json` names the active build folder and the one before it.
//! Switching is one small atomic file write; the build folders themselves are never touched, so an
//! update can be undone by pointing back (`rollback`). Without the file the adapters keep their
//! old rule (best backend, then newest version).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::library::{utc_iso, Library};
use crate::types::{EngineId, InstalledBuild};

const FILE: &str = "active.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivePointer {
    /// Folder name of the active build, for example `b12977-cpu`.
    pub active: String,
    /// The build that was active before the last switch (what `rollback` returns to).
    pub previous: Option<String>,
    pub switched_at: String,
    /// Why it was switched, in words ("update b12971 -> b12977").
    pub note: String,
}

fn path(lib: &Library, engine: EngineId) -> PathBuf {
    lib.engines_dir(engine).join(FILE)
}

/// What reading `active.json` found: no file, an unreadable/malformed file, or a parsed pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PointerRead {
    Absent,
    Broken,
    Present(ActivePointer),
}

/// The pointer, or `None` when there is none or it cannot be read.
pub fn read(lib: &Library, engine: EngineId) -> Option<ActivePointer> {
    match read_state(lib, engine) {
        PointerRead::Present(pointer) => Some(pointer),
        PointerRead::Absent | PointerRead::Broken => None,
    }
}

/// Reads `active.json` once and distinguishes absent, broken, and present pointers.
pub fn read_state(lib: &Library, engine: EngineId) -> PointerRead {
    let file = path(lib, engine);
    let bytes = match std::fs::read(&file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return PointerRead::Absent,
        Err(_) => return PointerRead::Broken,
    };
    match serde_json::from_slice(&bytes) {
        Ok(pointer) => PointerRead::Present(pointer),
        Err(_) => PointerRead::Broken,
    }
}

/// Writes the pointer atomically (temp file, then rename).
pub fn write(lib: &Library, engine: EngineId, active: &str, previous: Option<&str>, note: &str) -> Result<ActivePointer> {
    // A desktop recovery races with explicit selections (including other processes).
    // Use a reserved key that cannot name a build. Never hold it during a launch.
    if engine == EngineId::Basalt {
        let _lock = crate::engine_build::lock_destination(lib, engine, "\0active.json")?;
        let current = read_basalt(lib)?;
        return write_pointer(lib, engine, active, previous, note, current.as_ref());
    }
    let _lock = if engine == EngineId::Polystrata {
        Some(crate::engine_build::lock_destination(lib, engine, "\0active.json")?)
    } else { None };
    write_pointer(lib, engine, active, previous, note, None)
}

/// Only undo this update's write, including its timestamp, note and previous build.
pub(crate) fn restore_polystrata(
    lib: &Library, expected: &ActivePointer, old: &ActivePointer, note: &str,
) -> Result<ActivePointer> {
    let engine = EngineId::Polystrata;
    let _lock = crate::engine_build::lock_destination(lib, engine, "\0active.json")?;
    if read(lib, engine).as_ref() != Some(expected) {
        return Err(Error::Unsupported("the active selection changed before recovery; it was left untouched".into()));
    }
    write_pointer(lib, engine, &old.active, old.previous.as_deref(), note, None)
}

// A missing pointer means the adapter's default. An unreadable one cannot prove ownership.
fn read_basalt(lib: &Library) -> Result<Option<ActivePointer>> {
    let file = path(lib, EngineId::Basalt);
    let bytes = match std::fs::read(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other.at(&file)?,
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|source| Error::Json { path: file, source })
}

/// Only temporary Basalt update runners carry this fence. Acquire it after
/// warmup and again at host adoption, never across an await or process cleanup.
#[derive(Clone)]
pub(crate) struct BasaltPublication {
    pub library: Library,
    pub expected: ActivePointer,
}

impl BasaltPublication {
    pub fn lock(&self) -> Result<crate::engine_build::DestinationLock> {
        let lock = crate::engine_build::lock_destination(&self.library, EngineId::Basalt, "\0active.json")?;
        if read_basalt(&self.library)?.as_ref() != Some(&self.expected) {
            return Err(Error::Unsupported("the active Basalt selection changed before publication".into()));
        }
        Ok(lock)
    }
}

/// In-memory evidence for one update, even when callers share an Updater.
#[derive(Debug, Clone)]
pub struct BasaltSwitch {
    library: Library,
    pub(crate) before: ActivePointer,
    selected: ActivePointer,
}

impl BasaltSwitch {
    pub fn required(value: Option<&Self>) -> Result<&Self> {
        value.ok_or_else(|| Error::Unsupported("no Basalt switch belongs to this update".into()))
    }

    pub fn selected(&self) -> &ActivePointer {
        &self.selected
    }

    pub(crate) fn select(lib: &Library, new: &str, old: &str, note: &str) -> Result<Self> {
        let engine = EngineId::Basalt;
        let _lock = crate::engine_build::lock_destination(lib, engine, "\0active.json")?;
        let before = read_basalt(lib)?.unwrap_or_else(|| ActivePointer {
            active: old.to_owned(), previous: None, switched_at: String::new(), note: String::new(),
        });
        if before.active != old {
            return Err(Error::Unsupported("the active Basalt build changed before the update".into()));
        }
        let selected = write_pointer(lib, engine, new, Some(old), note, Some(&before))?;
        Ok(Self { library: lib.clone(), before, selected })
    }

    pub fn check(&self) -> Result<()> {
        if read_basalt(&self.library)?.as_ref() != Some(&self.selected) {
            return Err(Error::Unsupported("the active Basalt selection changed during the update. It was left untouched".into()));
        }
        Ok(())
    }

    pub fn restore(&self, note: &str) -> Result<ActivePointer> {
        let engine = EngineId::Basalt;
        let _lock = crate::engine_build::lock_destination(&self.library, engine, "\0active.json")?;
        self.check()?;
        write_pointer(&self.library, engine, &self.before.active, self.before.previous.as_deref(), note, Some(&self.selected))
    }
}

// Millisecond UTC is already the on-disk format. Advance it under the writer lock
// even for identical writes, a clock step back or a selection that went A -> B -> A.
fn next_stamp(current: Option<&ActivePointer>, now: std::time::SystemTime) -> Result<String> {
    let stamp = utc_iso(now);
    let Some(old) = current.map(|p| p.switched_at.as_str()) else { return Ok(stamp) };
    if old < stamp.as_str() || old.len() != 24 || crate::build_manifest::parse_rfc3339_utc(old).is_none() {
        return Ok(stamp);
    }
    let ms = crate::derived::parse_iso_ms(old).ok_or_else(|| Error::Unsupported("invalid Basalt switch timestamp".into()))?;
    if ms >= 253_402_300_799_999 {
        return Err(Error::Unsupported("Basalt switch timestamp exhausted".into()));
    }
    Ok(utc_iso(std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms as u64 + 1)))
}

fn write_pointer(lib: &Library, engine: EngineId, active: &str, previous: Option<&str>, note: &str,
    current: Option<&ActivePointer>) -> Result<ActivePointer> {
    let p = ActivePointer {
        active: active.to_string(),
        previous: previous.map(str::to_string),
        switched_at: next_stamp(current, std::time::SystemTime::now())?,
        note: note.to_string(),
    };
    let file = path(lib, engine);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).at(dir)?;
    }
    let tmp = file.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(&p).map_err(|source| Error::Json { path: file.clone(), source })?;
    std::fs::write(&tmp, bytes).at(&tmp)?;
    std::fs::rename(&tmp, &file).at(&file)?;
    Ok(p)
}

/// Puts back a pointer read earlier by [`read`]: the same active and previous builds, stamped as switched now with
/// `note`.
pub fn restore(lib: &Library, engine: EngineId, old: &ActivePointer, note: &str) -> Result<()> {
    write(lib, engine, &old.active, old.previous.as_deref(), note).map(|_| ())
}

/// Folder name of an installed build (`<library>/engines/<engine>/<name>`).
pub fn dir_name(b: &InstalledBuild) -> String {
    b.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Moves the active build to the front. Everything else keeps its order.
pub fn put_active_first(lib: &Library, engine: EngineId, builds: &mut Vec<InstalledBuild>) {
    if let Some(p) = read(lib, engine) {
        if let Some(i) = builds.iter().position(|b| dir_name(b) == p.active) {
            let b = builds.remove(i);
            builds.insert(0, b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basalt_switch_stamp_advances_even_when_the_clock_does_not() {
        let now = std::time::UNIX_EPOCH;
        let old = ActivePointer {
            active: "a".into(), previous: None, note: "same".into(),
            switched_at: "2026-12-31T23:59:59.999Z".into(),
        };
        assert_eq!(next_stamp(Some(&old), now).unwrap(), "2027-01-01T00:00:00.000Z");
        let same = ActivePointer { switched_at: utc_iso(now), ..old };
        assert_eq!(next_stamp(Some(&same), now).unwrap(), "1970-01-01T00:00:00.001Z");
    }

    #[test]
    fn pointer_round_trip_and_missing() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        assert!(read(&lib, EngineId::LlamaCpp).is_none());
        let p = write(&lib, EngineId::LlamaCpp, "b2-cpu", Some("b1-cpu"), "test").unwrap();
        assert_eq!(read(&lib, EngineId::LlamaCpp), Some(p));
        write(&lib, EngineId::LlamaCpp, "b1-cpu", Some("b2-cpu"), "back").unwrap();
        assert_eq!(read(&lib, EngineId::LlamaCpp).unwrap().active, "b1-cpu");
        assert!(!lib.engines_dir(EngineId::LlamaCpp).join("active.json.tmp").exists());
        std::fs::write(lib.engines_dir(EngineId::LlamaCpp).join("active.json"), b"{broken").unwrap();
        assert!(read(&lib, EngineId::LlamaCpp).is_none());
    }

    #[test]
    fn read_state_distinguishes_absent_broken_and_present() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        assert_eq!(read_state(&lib, EngineId::Basalt), PointerRead::Absent);
        std::fs::create_dir_all(lib.engines_dir(EngineId::Basalt)).unwrap();
        std::fs::write(lib.engines_dir(EngineId::Basalt).join("active.json"), b"{broken").unwrap();
        assert_eq!(read_state(&lib, EngineId::Basalt), PointerRead::Broken);
        assert!(write(&lib, EngineId::Basalt, "b3-cuda13", None, "refuse broken pointer").is_err(), "Basalt write keeps refusing an unreadable pointer");

        // A separate library proves normal write/read without touching the broken-pointer protection.
        let fresh = tempfile::tempdir().unwrap();
        let fresh_lib = Library::new(fresh.path());
        let pointer = write(&fresh_lib, EngineId::Basalt, "b2-cuda13", Some("b1-cuda12"), "test").unwrap();
        assert_eq!(read_state(&fresh_lib, EngineId::Basalt), PointerRead::Present(pointer));
    }
}
