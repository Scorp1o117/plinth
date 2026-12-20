//! Bind the exact files the PolyStrata control process will open. The conversion
//! stamp describes inputs and output sizes. A live launch must also bind bytes.
use super::*;
use plinth_engines::{control::PyEnv, runner::FileLock, types::Prepared};
use std::collections::BTreeMap;

pub(super) fn bind(
    root: &Path,
    prepared: &mut Prepared,
    identity: &mut LaunchIdentity,
    locks: &mut Vec<FileLock>,
    prior: Option<&ContentProof>,
    proof: &mut ContentProof,
) -> Result<(), UiErr> {
    let env = PyEnv::from_build(&prepared.build).map_err(|e| errors::from_engines(&e))?;
    let dir = prepared
        .artifacts
        .get("tokenizer")
        .ok_or_else(|| changed("no prepared tokenizer"))?;
    let mut paths = BTreeMap::from([
        ("control/python".to_owned(), env.python.clone()),
        ("control/serve/server.py".to_owned(), env.server_py()),
        (
            "build/strata-poly.exe".to_owned(),
            prepared.build.server_exe.clone(),
        ),
    ]);
    if prepared.options.tuning.drafting == Some(plinth_engines::Drafting::Mtp) {
        if let Some(vocab) = plinth_engines::control::draft_vocab_file(&env.control_dir) {
            paths.insert("control/draft_vocab".into(), vocab);
        }
    }
    // Only visit the selected tokenizer folder. Never follow a directory link
    // into another tree or open a filename supplied by a receipt.
    let canonical_root = root.canonicalize().map_err(changed)?;
    let mut pending = vec![dir.clone()];
    while let Some(folder) = pending.pop() {
        let relative = folder.strip_prefix(root).map_err(changed)?;
        if folder.canonicalize().map_err(changed)? != canonical_root.join(relative) {
            return Err(changed("the tokenizer directory was redirected"));
        }
        for entry in std::fs::read_dir(folder).map_err(changed)? {
            let entry = entry.map_err(changed)?;
            let kind = entry.file_type().map_err(changed)?;
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let rel = path
                    .strip_prefix(dir)
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or_else(|| changed("invalid tokenizer filename"))?;
                paths.insert(format!("tokenizer/{}", rel.replace('\\', "/")), path);
            } else {
                return Err(changed("unexpected linked or special tokenizer entry"));
            }
        }
    }
    if !paths.contains_key("tokenizer/tokenizer.json") {
        return Err(changed("missing tokenizer.json"));
    }
    for path in paths.values() {
        if !path.is_absolute() || !path.is_file() {
            return Err(changed(format!(
                "missing PolyStrata file: {}",
                path.display()
            )));
        }
    }
    let files: Vec<_> = paths.values().cloned().collect();
    locks.extend(plinth_engines::mtp::lock_paths(&files).map_err(|e| errors::from_engines(&e))?);
    let mut stamps = BTreeMap::new();
    for (role, path) in paths {
        let stamp = proof.reuse_capture(prior, &role, &path).map_err(changed)?;
        if role.starts_with("tokenizer/") {
            identity.tokenizer.push(stamp.clone());
        }
        // check_prepared checks these files against their stamps before launch
        // and again before adoption. The adapter still receives its directory.
        prepared.artifacts.insert(role.clone(), path);
        stamps.insert(role, stamp);
    }
    identity.artifacts = Artifacts::Derived {
        fingerprint: prepared.fingerprint.clone(),
        files: stamps,
    };
    Ok(())
}
