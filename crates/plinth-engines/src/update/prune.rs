//! Deleting old llama.cpp builds after a successful update.
//!
//! Rule: for each backend keep the two newest builds, and always keep the active build and the one
//! `rollback` returns to. Everything older goes, but only when all of this holds:
//!
//! * it was downloaded by Plinth (`mode == Downloaded`). Builds that were hardlinked or referenced
//!   from another folder are the user's own files and are never touched, and nothing outside the
//!   library is ever deleted;
//! * its folder sits directly inside `<library>/engines/llama_cpp` once links and junctions are
//!   resolved (a folder that leads somewhere else is skipped);
//! * its server program is not running.
//!
//! Pruning runs only after an update has passed its start-up test and `active.json` was written,
//! and a problem while pruning never turns a good update into a failure.

use std::cmp::Ordering;
use std::path::Path;

use super::*;
use crate::active;
use crate::llama_cpp::builds;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrunedBuild {
    pub folder: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PruneReport {
    pub removed: Vec<PrunedBuild>,
    pub reclaimed_bytes: u64,
    /// Folder names that stay.
    pub kept: Vec<String>,
    /// Old builds that were not deleted, each with the reason in plain words.
    pub skipped: Vec<String>,
}

/// One build as the selection sees it.
#[derive(Debug, Clone)]
pub struct Row {
    pub folder: String,
    pub version: String,
    pub backend: Backend,
}

/// The folders to delete: not among the two newest of their backend, not active, not previous.
pub fn select(rows: &[Row], active: Option<&str>, previous: Option<&str>) -> Vec<String> {
    let mut keep: Vec<&str> = active.into_iter().chain(previous).collect();
    for backend in [Backend::Cpu, Backend::Vulkan, Backend::Cuda12, Backend::Cuda13] {
        let mut group: Vec<&Row> = rows.iter().filter(|r| r.backend == backend).collect();
        group.sort_by(|a, b| issues::compare_versions(&b.version, &a.version).unwrap_or(Ordering::Equal));
        keep.extend(group.iter().take(2).map(|r| r.folder.as_str()));
    }
    rows.iter().filter(|r| !keep.contains(&r.folder.as_str())).map(|r| r.folder.clone()).collect()
}

/// `dir` is a real folder directly below `<engines>/<engine>` (links and junctions resolved).
fn is_own_folder(parent: &Path, dir: &Path) -> bool {
    let (Ok(p), Ok(d)) = (std::fs::canonicalize(parent), std::fs::canonicalize(dir)) else { return false };
    d.parent() == Some(p.as_path()) && d.file_name().is_some_and(|n| !n.to_string_lossy().contains('.'))
}

impl Updater {
    /// Deletes the llama.cpp builds the rule above gives up. Never fails because of one folder.
    pub fn prune_old_builds(&self, engine: EngineId) -> Result<PruneReport> {
        if engine != EngineId::LlamaCpp {
            return Err(Error::Unsupported(format!("{} has no older builds that Plinth keeps.", engine.label())));
        }
        let list = builds::installed(&self.lib);
        let ptr = active::read(&self.lib, engine);
        let active_name = list.first().map(active::dir_name);
        let previous = ptr.and_then(|p| p.previous);
        let rows: Vec<Row> = list
            .iter()
            .map(|b| Row { folder: active::dir_name(b), version: b.build.version.clone(), backend: b.build.backend })
            .collect();
        let doomed = select(&rows, active_name.as_deref(), previous.as_deref());
        let parent = self.lib.engines_dir(engine);
        let mut rep = PruneReport { kept: rows.iter().filter(|r| !doomed.contains(&r.folder)).map(|r| r.folder.clone()).collect(), ..Default::default() };
        for name in doomed {
            let Some(b) = list.iter().find(|b| active::dir_name(b) == name) else { continue };
            if b.mode != InstallMode::Downloaded {
                rep.skipped.push(format!("{name}: it was imported from another folder, so Plinth leaves it alone."));
                continue;
            }
            let dir = parent.join(&name);
            if !is_own_folder(&parent, &dir) {
                rep.skipped.push(format!("{name}: it is not an ordinary folder inside the library's engines folder, so it was not deleted."));
                continue;
            }
            if super::apply::exe_in_use(&b.server_exe) {
                rep.skipped.push(format!("{name}: it is running right now."));
                continue;
            }
            let bytes = builds::dir_size(&dir);
            match crate::fsretry::remove_dir_all(&dir) {
                Ok(()) => {
                    rep.reclaimed_bytes += bytes;
                    rep.removed.push(PrunedBuild { folder: name, bytes });
                }
                Err(e) => rep.skipped.push(format!("{name}: it could not be deleted ({e}).")),
            }
        }
        Ok(rep)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(folder: &str, version: &str, backend: Backend) -> Row {
        Row { folder: folder.into(), version: version.into(), backend }
    }

    #[test]
    fn two_newest_per_backend_plus_active_and_previous_are_kept() {
        let rows = vec![
            row("b300-cuda12", "b300", Backend::Cuda12),
            row("b200-cuda12", "b200", Backend::Cuda12),
            row("b100-cuda12", "b100", Backend::Cuda12),
            row("b90-cuda12", "b90", Backend::Cuda12),
            row("b250-cpu", "b250", Backend::Cpu),
            row("b50-cpu", "b50", Backend::Cpu),
        ];
        let del = select(&rows, Some("b300-cuda12"), Some("b200-cuda12"));
        assert_eq!(del, vec!["b100-cuda12", "b90-cuda12"], "numbers compare as numbers, b90 is older than b100");
        // a previous build that is not among the two newest is still kept
        let del = select(&rows, Some("b300-cuda12"), Some("b90-cuda12"));
        assert_eq!(del, vec!["b100-cuda12"]);
    }
}
