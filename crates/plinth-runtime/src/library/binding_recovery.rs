//! File-preservation guard for shared-binding recovery directories.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// Must match the recovery directory prefix used by the shared-binding writer.
const PREFIX: &str = ".plinth-binding-";
const SETTINGS_FILE: &str = "plinth.model.json";

fn recovery_roots(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => {
            return Err(Error::InvalidRequest(format!(
                "cannot inspect {} for shared-binding recovery data: {e}",
                dir.display()
            )))
        }
    };
    let mut roots = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| {
            Error::InvalidRequest(format!(
                "cannot inspect {} for shared-binding recovery data: {e}",
                dir.display()
            ))
        })?;
        if !entry.file_name().to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let root = entry.path();
        let kind = entry.file_type().map_err(|e| {
            Error::InvalidRequest(format!(
                "cannot inspect {} for shared-binding recovery data: {e}",
                root.display()
            ))
        })?;
        if !kind.is_dir() {
            continue;
        }
        // An empty leftover directory holds no recovery data. Any content under
        // the reserved recovery prefix is kept until a person moves it out.
        let mut contents = fs::read_dir(&root).map_err(|e| {
            Error::InvalidRequest(format!(
                "cannot inspect recovery folder {}: {e}",
                root.display()
            ))
        })?;
        if contents.next().is_some() {
            roots.push(root);
        }
    }
    roots.sort();
    Ok(roots)
}

/// Refuse to recursively remove or replace a model folder while a shared-binding
/// recovery directory under it still holds data (pending or retained originals).
/// Nothing is moved or deleted; the person is told where to inspect manually.
pub fn refuse_delete(dir: &Path) -> Result<()> {
    let roots = recovery_roots(dir)?;
    if roots.is_empty() {
        return Ok(());
    }
    let locations = roots
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let directories = if roots.len() == 1 { "directory" } else { "directories" };
    Err(Error::InvalidRequest(format!(
        "cannot remove or replace {} because shared-binding recovery data remains at {locations}. Keep the current files and inspect original/{SETTINGS_FILE} (or original-absent), candidate/{SETTINGS_FILE}, forward-entry and rollback-entry separately; copy any versions you need outside the library, then move the recovery {directories} out manually. Nothing was deleted or moved.",
        dir.display()
    )))
}

/// Test-only pause points keyed by the model folder identity, so tests do
/// not share one global slot across parallel test cases. Unregistered in
/// normal runs.
pub mod test_hooks {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, OnceLock};

    type Hook = Arc<dyn Fn() + Send + Sync>;

    static HOOKS: OnceLock<Mutex<HashMap<PathBuf, Hook>>> = OnceLock::new();

    fn key(dir: &Path) -> PathBuf {
        std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
    }

    pub fn pause_after_recovery_check(dir: &Path, hook: Hook) {
        HOOKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(key(dir), hook);
    }

    pub(crate) fn run_after_recovery_check(dir: &Path) {
        let hook = HOOKS
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key(dir));
        if let Some(hook) = hook {
            hook();
        }
    }
}
