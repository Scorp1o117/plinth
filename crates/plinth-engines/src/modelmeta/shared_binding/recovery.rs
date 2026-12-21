//! Local recovery copies for one shared-binding confirmation. There is no
//! startup repair: a pending directory is evidence for a person to inspect.
use super::*;
use std::fs;
use std::io::{self, Write};

const PREFIX: &str = ".plinth-binding-";
const PENDING: &str = "pending";
const ABSENT: &str = "original-absent";

/// Inspect only direct children of the selected settings folder. Never follow
/// a recovery link, import a candidate, or infer a version from a timestamp.
pub fn check_pending_bindings(dir: &Path) -> Result<(), String> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot inspect {}: {e}", dir.display())),
    };
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot inspect {}: {e}", dir.display()))?;
        if !entry.file_name().to_string_lossy().starts_with(PREFIX) {
            continue;
        }
        let root = entry.path();
        let kind = entry
            .file_type()
            .map_err(|e| format!("cannot inspect {}: {e}", root.display()))?;
        if !kind.is_dir() {
            continue;
        }
        match fs::symlink_metadata(root.join(PENDING)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("cannot inspect recovery folder {}: {e}", root.display())),
            Ok(_) => return Err(format!(
                "Unfinished shared binding at {}. Keep the current settings. Inspect original/{} (or original-absent), candidate/{}, forward-entry and rollback-entry separately. A missing snapshot may mean preparation or cleanup was interrupted; inspect the current public settings directly. Displaced entries may contain external edits. Match the same batch folder in the other selected directories. No automatic recovery was attempted.",
                root.display(), FILE_NAME, FILE_NAME,
            )),
        }
    }
    Ok(())
}

fn save(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::create_new(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn prepare(root: &Path, edit: &FolderEdit) -> io::Result<()> {
    // Mark the recovery directory before any snapshot exists: an interruption
    // during preparation must still be visible to the pending check.
    save(&root.join(PENDING), &[])?;
    // Independent copies: a writer through a live hard link cannot change
    // the version that was observed or the version that was planned.
    if let Some(before) = &edit.original {
        fs::create_dir(root.join("original"))?;
        save(&root.join("original").join(FILE_NAME), &before.bytes)?;
    } else {
        save(&root.join(ABSENT), &[])?;
    }
    fs::create_dir(root.join("candidate"))?;
    let candidate = serde_json::to_vec_pretty(&edit.folder).map_err(io::Error::other)?;
    save(&root.join("candidate").join(FILE_NAME), &candidate)
}

fn remove_file_if_present(path: &Path) -> bool {
    match fs::remove_file(path) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn remove_snapshot_dir(root: &Path, name: &str) -> bool {
    let dir = root.join(name);
    match fs::symlink_metadata(&dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => true,
        Ok(meta) if meta.is_dir() => {
            if !remove_file_if_present(&dir.join(FILE_NAME)) {
                return false;
            }
            match fs::remove_dir(&dir) {
                Ok(()) => true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => true,
                Err(_) => false,
            }
        }
        Ok(_) => false,
        Err(_) => false,
    }
}

/// Only called in the creating process, after all writes or a complete
/// rollback. Never recursively delete a directory or touch displaced data.
/// Snapshot cleanup runs before the pending marker is retired; any failure
/// keeps the marker and reports the root for manual inspection, leaving the
/// pre-batch original untouched when the candidate cleanup fails first.
fn finish(root: &Path, retained: &mut Vec<PathBuf>) {
    let snapshots_removed =
        remove_snapshot_dir(root, "candidate")
        && remove_snapshot_dir(root, "original")
        && remove_file_if_present(&root.join(ABSENT));
    if !snapshots_removed || !remove_file_if_present(&root.join(PENDING)) {
        if !retained.iter().any(|p| p == root) {
            retained.push(root.to_owned());
        }
        return;
    }
    if fs::remove_dir(root).is_err() && !retained.iter().any(|p| p.starts_with(root)) {
        retained.push(root.to_owned());
    }
}

pub(super) fn run(
    edits: &[FolderEdit],
    retained: &mut Vec<PathBuf>,
    after_claim: impl Fn(&Path, bool),
) -> Result<(), ManageError> {
    // All target locks are already held. Reserve a common basename without
    // reusing any directory from a previous run, even if names collide.
    let Some(first) = edits.first() else {
        return Ok(());
    };
    for edit in edits {
        check_pending_bindings(&edit.dir).map_err(invalid)?;
    }
    let initial = tempfile::Builder::new()
        .prefix(PREFIX)
        .tempdir_in(&first.dir)
        .map_err(|e| {
            invalid(format!(
                "cannot prepare recovery in {}: {e}",
                first.dir.display()
            ))
        })?;
    let name = initial.path().file_name().unwrap().to_owned();
    let mut roots = vec![initial.keep()];
    for (index, edit) in edits.iter().enumerate() {
        let root = edit.dir.join(&name);
        let init = if index == 0 {
            Ok(())
        } else {
            fs::create_dir(&root).map(|()| roots.push(root.clone()))
        };
        if let Err(e) = init.and_then(|()| prepare(&root, edit)) {
            for created in &roots {
                finish(created, retained);
            }
            return Err(invalid(format!(
                "cannot prepare {}: {e}; no settings written",
                root.display()
            )));
        }
    }

    let mut rollback_files = Vec::new();
    let mut writer = |edit: &FolderEdit| {
        write_at(
            &edit.dir,
            &edit.folder,
            edit.original.as_ref(),
            retained,
            edit.dir.join(&name).join("forward-entry"),
            || after_claim(&edit.dir, false),
        )
    };
    let mut restorer = |dir: &Path, original: Option<&[u8]>, stamp: &WrittenStamp| {
        restore_at(
            dir,
            original,
            stamp,
            &mut rollback_files,
            dir.join(&name).join("rollback-entry"),
            || after_claim(dir, true),
        )
    };
    let result = apply_dirty(edits, &mut writer, &mut check_written_file, &mut restorer);
    retained.extend(rollback_files);
    // A failed publish can leave a displaced entry even if all preceding
    // writes rolled back. Never discard that folder's labeled copies.
    let incomplete = result.as_ref().is_err_and(|e| {
        e.params.get("rollback").and_then(serde_json::Value::as_str) != Some("restored")
            || roots.iter().any(|root| {
                retained.contains(root)
                    || ["forward-entry", "rollback-entry"].iter().any(|name| {
                        let entry = root.join(name).join(FILE_NAME);
                        !retained.contains(&entry)
                            && !matches!(fs::symlink_metadata(entry),
                        Err(err) if err.kind() == io::ErrorKind::NotFound)
                    })
            })
    });
    if incomplete {
        for root in roots {
            if !retained.contains(&root) {
                retained.push(root);
            }
        }
    } else {
        for root in roots {
            finish(&root, retained);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn edit_for(dir: &Path) -> FolderEdit {
        FolderEdit {
            dir: dir.to_owned(),
            original: snapshot(dir).unwrap(),
            folder: FolderFile {
                schema: SCHEMA,
                models: BTreeMap::new(),
            },
            models: vec!["m.gguf".into()],
        }
    }

    #[test]
    fn prepare_writes_pending_before_snapshots() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        write(&dir.join(FILE_NAME), b"old public");
        let edit = edit_for(dir);
        let root = dir.join(".plinth-binding-prepare");
        fs::create_dir(&root).unwrap();
        // Stop prepare after the original snapshot exists but before candidate creation.
        write(&root.join("candidate"), b"occupied");
        let error = prepare(&root, &edit).unwrap_err();
        assert!(root.join(PENDING).is_file(), "pending must exist after interrupted prepare: {error}");
        assert_eq!(fs::read(root.join("original").join(FILE_NAME)).unwrap(), b"old public");
        let warning = check_pending_bindings(dir).unwrap_err();
        assert!(warning.contains(".plinth-binding-prepare"), "{warning}");
    }

    #[test]
    fn cleanup_failure_keeps_pending_original_and_retained_entries() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let root = dir.join(".plinth-binding-fail");
        write(&root.join("original").join(FILE_NAME), b"original bytes");
        // A directory where the candidate file is expected makes remove_file fail on every platform.
        fs::create_dir_all(root.join("candidate").join(FILE_NAME).join("held")).unwrap();
        write(&root.join(PENDING), b"");
        write(&root.join("forward-entry").join(FILE_NAME), b"late external write");
        write(&root.join("rollback-entry").join(FILE_NAME), b"rollback competitor");
        write(&dir.join(FILE_NAME), b"current public competitor");

        let mut retained = vec![
            root.join("forward-entry").join(FILE_NAME),
            root.join("rollback-entry").join(FILE_NAME),
        ];
        finish(&root, &mut retained);
        assert!(root.join(PENDING).is_file(), "a failed cleanup must keep the pending marker");
        assert_eq!(fs::read(root.join("original").join(FILE_NAME)).unwrap(), b"original bytes");
        assert_eq!(fs::read(root.join("forward-entry").join(FILE_NAME)).unwrap(), b"late external write");
        assert_eq!(fs::read(root.join("rollback-entry").join(FILE_NAME)).unwrap(), b"rollback competitor");
        assert!(retained.iter().any(|p| p == &root), "failed cleanup root must be reported: {retained:?}");
        let warning = check_pending_bindings(dir).unwrap_err();
        assert!(warning.contains(".plinth-binding-fail"), "{warning}");
        assert_eq!(fs::read(dir.join(FILE_NAME)).unwrap(), b"current public competitor");

        // After the obstructing file is cleared, cleanup finishes: marker transition,
        // snapshots retired, retained entries stay and normal operations are not blocked.
        fs::remove_dir_all(root.join("candidate")).unwrap();
        finish(&root, &mut retained);
        assert!(!root.join(PENDING).exists(), "completed cleanup must retire the pending marker");
        assert!(!root.join("original").exists());
        assert!(!root.join("candidate").exists());
        assert_eq!(fs::read(root.join("forward-entry").join(FILE_NAME)).unwrap(), b"late external write");
        assert_eq!(fs::read(root.join("rollback-entry").join(FILE_NAME)).unwrap(), b"rollback competitor");
        assert!(check_pending_bindings(dir).is_ok(), "normal completion must not leave a pending warning");
        assert_eq!(fs::read(dir.join(FILE_NAME)).unwrap(), b"current public competitor");
    }

    #[test]
    fn multi_directory_cleanup_failure_preserves_peer_completion_and_originals() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::create_dir_all(&first).unwrap();
        fs::create_dir_all(&second).unwrap();
        let first_root = first.join(".plinth-binding-batch");
        let second_root = second.join(".plinth-binding-batch");
        write(&first_root.join("original").join(FILE_NAME), b"first original");
        write(&first_root.join("candidate").join(FILE_NAME), b"first candidate");
        write(&first_root.join(PENDING), b"");
        write(&first_root.join("forward-entry").join(FILE_NAME), b"first late write");
        write(&first.join(FILE_NAME), b"first public competitor");
        write(&second_root.join("original").join(FILE_NAME), b"second original");
        fs::create_dir_all(second_root.join("candidate").join(FILE_NAME).join("held")).unwrap();
        write(&second_root.join(PENDING), b"");
        write(&second_root.join("rollback-entry").join(FILE_NAME), b"second late rollback");
        write(&second.join(FILE_NAME), b"second public competitor");

        let mut retained = vec![
            first_root.join("forward-entry").join(FILE_NAME),
            second_root.join("rollback-entry").join(FILE_NAME),
        ];
        finish(&first_root, &mut retained);
        finish(&second_root, &mut retained);
        assert!(!first_root.join(PENDING).exists(), "the completed peer folder must retire its marker");
        assert!(!first_root.join("original").exists());
        assert_eq!(fs::read(first_root.join("forward-entry").join(FILE_NAME)).unwrap(), b"first late write");
        assert!(check_pending_bindings(&first).is_ok(), "the completed peer must not be falsely blocked");

        assert!(second_root.join(PENDING).is_file(), "the failed peer folder must keep its marker");
        assert_eq!(fs::read(second_root.join("original").join(FILE_NAME)).unwrap(), b"second original");
        assert_eq!(fs::read(second_root.join("rollback-entry").join(FILE_NAME)).unwrap(), b"second late rollback");
        assert!(retained.iter().any(|p| p == &second_root), "failed root must be reported: {retained:?}");
        let warning = check_pending_bindings(&second).unwrap_err();
        assert!(warning.contains(".plinth-binding-batch"), "{warning}");
        assert_eq!(fs::read(first.join(FILE_NAME)).unwrap(), b"first public competitor");
        assert_eq!(fs::read(second.join(FILE_NAME)).unwrap(), b"second public competitor");
    }
}
