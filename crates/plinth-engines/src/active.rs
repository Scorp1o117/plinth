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

/// The pointer, or `None` when there is none or it cannot be read.
pub fn read(lib: &Library, engine: EngineId) -> Option<ActivePointer> {
    serde_json::from_slice(&std::fs::read(path(lib, engine)).ok()?).ok()
}

/// Writes the pointer atomically (temp file, then rename).
pub fn write(lib: &Library, engine: EngineId, active: &str, previous: Option<&str>, note: &str) -> Result<ActivePointer> {
    // A desktop recovery races with explicit selections (including other processes).
    // Use a reserved key that cannot name a build. Never hold it during a launch.
    let _lock = if engine == EngineId::Polystrata {
        Some(crate::engine_build::lock_destination(lib, engine, "\0active.json")?)
    } else { None };
    write_pointer(lib, engine, active, previous, note)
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
    write_pointer(lib, engine, &old.active, old.previous.as_deref(), note)
}

fn write_pointer(lib: &Library, engine: EngineId, active: &str, previous: Option<&str>, note: &str) -> Result<ActivePointer> {
    let p = ActivePointer {
        active: active.to_string(),
        previous: previous.map(str::to_string),
        switched_at: utc_iso(std::time::SystemTime::now()),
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
}
