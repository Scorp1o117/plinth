//! Library root layout (ADR 0002, "Data root"). Only the parts engines touch.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{IoContext, Result};
use crate::types::EngineId;

#[derive(Debug, Clone)]
pub struct Library {
    root: PathBuf,
}

impl Library {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<library>/engines/<engine>`
    pub fn engines_dir(&self, engine: EngineId) -> PathBuf {
        self.root.join("engines").join(engine.as_str())
    }

    /// `<library>/engines/<engine>/<name>`, for example `.../llama_cpp/b12971-cuda12`.
    pub fn build_dir(&self, engine: EngineId, name: &str) -> PathBuf {
        self.engines_dir(engine).join(name)
    }

    /// The disk budget of this library from `PLINTH_MAX_NEW_BYTES`; `None` when it is not set.
    /// A value that is not a number is an error (a typo must not switch the guard off).
    pub fn budget(&self) -> crate::error::Result<Option<plinth_runtime::budget::Budget>> {
        Ok(plinth_runtime::budget::Budget::from_env(&self.root)?)
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.root.join("runs")
    }

    /// `<library>/instances`: one definition file per engine instance
    /// (`<alias>.json`, see [`crate::instances`]).
    pub fn instances_dir(&self) -> PathBuf {
        self.root.join("instances")
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.root.join("downloads")
    }

    /// Creates `<library>/runs/<yyyymmdd-hhmmss>-<engine>/` (UTC). A numeric suffix is added if
    /// two runs start in the same second.
    pub fn new_run_dir(&self, engine: EngineId) -> Result<PathBuf> {
        self.new_run_dir_named(engine.as_str(), None)
    }

    /// Creates `<library>/runs/<yyyymmdd-hhmmss>-<engine>[-<alias>]/` (UTC): with `alias`, the run
    /// folder names its instance, so two runs of the same engine are told apart in a listing
    /// (`docs/instances-v1.md` section 2.5). A numeric suffix is still added when two runs start in
    /// the same second. The caller's alias is already validated by the instance store.
    pub fn new_run_dir_named(&self, engine: &str, alias: Option<&str>) -> Result<PathBuf> {
        let stamp = utc_compact(SystemTime::now());
        let runs = self.runs_dir();
        std::fs::create_dir_all(&runs).at(&runs)?;
        let base = match alias {
            Some(alias) => format!("{stamp}-{engine}-{alias}"),
            None => format!("{stamp}-{engine}"),
        };
        for n in 0u32.. {
            let name = if n == 0 { base.clone() } else { format!("{base}-{n}") };
            let dir = runs.join(name);
            match std::fs::create_dir(&dir) {
                Ok(()) => return Ok(dir),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(crate::error::Error::Io { path: dir, source: e }),
            }
        }
        unreachable!()
    }
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (Howard Hinnant's algorithm).
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub(crate) fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (if m > 2 { m - 3 } else { m + 9 }) as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn parts(t: SystemTime) -> (i64, u32, u32, u64, u64, u64, u32) {
    let d = t.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = d.as_secs();
    let (y, m, day) = civil_from_days((secs / 86_400) as i64);
    let s = secs % 86_400;
    (y, m, day, s / 3600, (s % 3600) / 60, s % 60, d.subsec_millis())
}

/// `20261206-173045`
pub fn utc_compact(t: SystemTime) -> String {
    let (y, mo, d, h, mi, s, _) = parts(t);
    format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
}

/// `2026-12-06T17:30:45.123Z`
pub fn utc_iso(t: SystemTime) -> String {
    let (y, mo, d, h, mi, s, ms) = parts(t);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{mi:02}:{s:02}.{ms:03}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn formats_known_instants() {
        // 2026-12-06 17:30:45 UTC
        let t = UNIX_EPOCH + Duration::from_secs(1_796_578_245);
        assert_eq!(utc_compact(t), "20261206-173045");
        assert_eq!(utc_iso(t + Duration::from_millis(7)), "2026-12-06T17:30:45.007Z");
        assert_eq!(utc_compact(UNIX_EPOCH), "19700101-000000");
        // leap day
        assert_eq!(utc_compact(UNIX_EPOCH + Duration::from_secs(1_709_164_800)), "20240229-000000");
    }

    #[test]
    fn run_dirs_do_not_collide() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path());
        let a = lib.new_run_dir(EngineId::LlamaCpp).unwrap();
        let b = lib.new_run_dir(EngineId::LlamaCpp).unwrap();
        assert_ne!(a, b);
        assert!(a.file_name().unwrap().to_string_lossy().ends_with("-llama_cpp"));
    }
}
