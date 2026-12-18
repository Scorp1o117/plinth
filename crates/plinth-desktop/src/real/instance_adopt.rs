//! Strict instance adoption helpers for the desktop prepare wizard and workbench.
//!
//! An existing instance is adopted only for the exact library row file the person selected: the
//! same repository, the same revision/row folder, and the same file name including its extension,
//! with the recorded size (and content hash when both sides have one) checked. Repository prefixes,
//! file stems and sizes alone are never enough.

use std::path::{Path, PathBuf};

use serde_json::Value;

/// One live library row file a selection names.
#[derive(Debug, Clone)]
pub(super) struct RowSelection {
    pub library_id: String,
    pub repo: String,
    pub folder: String,
    pub revision: Option<String>,
    pub file: String,
    pub size_bytes: u64,
    pub path: PathBuf,
}

/// One recorded instance that matches a selected library row exactly.
#[derive(Debug, Clone)]
pub(super) struct AdoptMatch {
    pub alias: String,
    pub library_root: PathBuf,
    pub library_id: String,
    pub repo: String,
    pub folder: String,
    pub revision: Option<String>,
    pub file: String,
    pub engine: String,
    pub preset: Option<String>,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    /// The approved definition's launch/row/engine configuration (without diagnostics).
    pub config: Value,
}

/// The configuration parts of an instance definition that an approval binds: the alias, the
/// model row/shards identity, the engine build selection and the launch parameters/docs.
fn definition_config(v: &Value) -> Value {
    serde_json::json!({
        "alias": v.get("alias").cloned().unwrap_or(Value::Null),
        "model_alias": v.get("model_alias").cloned().unwrap_or(Value::Null),
        "engine": v.get("engine").cloned().unwrap_or(Value::Null),
        "model": v.get("model").cloned().unwrap_or(Value::Null),
        "launch": v.get("launch").cloned().unwrap_or(Value::Null),
    })
}

/// The exact parts of a valid library row file id: repo (`owner/name`), row folder, file path and
/// file basename. `None` when the id is not of the listing's shape.
pub(super) fn parse_row_id(id: &str) -> Option<(String, String, String, String)> {
    if !plinth_engines::instances::adopt::valid_row_id(id) {
        return None;
    }
    let mut parts = id.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    let folder = parts.next()?;
    let file = parts.collect::<Vec<_>>().join("/");
    let name = file.rsplit('/').next()?.to_string();
    Some((format!("{owner}/{repo}"), folder.to_string(), file, name))
}

pub(super) fn identity_of_library_id(library_id: &str) -> Option<AdoptMatch> {
    let (repo, folder, file, _name) = parse_row_id(library_id)?;
    let revision = plinth_hub::probe::is_commit(&folder).then(|| folder.clone());
    Some(AdoptMatch {
        alias: String::new(),
        library_root: PathBuf::new(),
        library_id: library_id.to_string(),
        repo,
        folder,
        revision,
        file,
        engine: String::new(),
        preset: None,
        size_bytes: 0,
        sha256: None,
        config: Value::Null,
    })
}

/// The exact library row file id and local path for a selection. Unpinned selections use the same
/// row lookup a start uses; a file that is not in the library now has no row to adopt.
pub(super) fn resolve_selection_row(root: &Path, repo: &str, revision: Option<&str>, file: &str) -> Option<RowSelection> {
    resolve_selection_row_with_id(root, repo, revision, file, None)
}

/// The same row lookup, held to the exact `library_id` when the caller carries one (a clicked row
/// can name one folder even when another folder of the same repository holds the same file name).
pub(super) fn resolve_selection_row_with_id(
    root: &Path,
    repo: &str,
    revision: Option<&str>,
    file: &str,
    library_id: Option<&str>,
) -> Option<RowSelection> {
    if repo.trim().is_empty() || file.trim().is_empty() {
        return None;
    }
    let requested_file = file.trim().to_string();
    let (path, library_id) = if let Some(want_id) = library_id.map(str::trim).filter(|id| !id.is_empty()) {
        let (_, resolved) = super::library::resolve_choice(root, repo, revision, file, Some(want_id));
        let resolved = resolved?;
        let live = super::hub::split_model_path(root, &resolved)
            .map(|(_, _, id)| id)
            .or_else(|| plinth_engines::manage::model_id_of_file(&plinth_engines::Library::new(root), &resolved));
        if live.as_deref() == Some(want_id) {
            (resolved, want_id.to_string())
        } else {
            // A verified split alias (a downloader-renamed first shard beside an identical plain
            // copy) resolves to the engine's canonical part. Keep the exact selected row id only
            // when the same strict listed-row resolver maps it back to the same path.
            let verified = super::library::resolve_listed_model_file(root, repo, revision, &requested_file, want_id, super::library::ShardCheck::Fresh)?;
            let target_id = verified.launch_target(repo)?.1;
            let same_path = verified.path == resolved
                || verified.path.canonicalize().ok().zip(resolved.canonicalize().ok()).is_some_and(|(a, b)| a == b);
            if !same_path || !target_id.eq_ignore_ascii_case(want_id) {
                return None;
            }
            (verified.path, want_id.to_string())
        }
    } else {
        let path = if repo.starts_with("local/") {
            super::library::find_model_path(root, repo, file)?
        } else {
            match revision.map(str::trim).filter(|r| !r.is_empty()) {
                Some(rev) if plinth_hub::probe::is_commit(rev) => super::library::find_pinned_model_path(root, repo, rev, file)?,
                Some(rev) => super::library::find_model_path_at(root, repo, Some(rev), file)?,
                None => super::library::find_model_path(root, repo, file)?,
            }
        };
        let id = super::hub::split_model_path(root, &path)
            .map(|(_, _, id)| id)
            .or_else(|| plinth_engines::manage::model_id_of_file(&plinth_engines::Library::new(root), &path))?;
        (path, id)
    };
    let (parsed_repo, folder, file, _name) = parse_row_id(&library_id)?;
    // The resolution must answer the exact requested file spelling: a case-folded lookup on a
    // case-sensitive volume could otherwise land on a sibling row and adopt its instance.
    if !(file == requested_file || (!requested_file.contains('/') && file.rsplit('/').next() == Some(requested_file.as_str()))) {
        return None;
    }
    let size_bytes = std::fs::metadata(&path).ok()?.len();
    let revision = plinth_hub::probe::is_commit(&folder).then(|| folder.clone());
    Some(RowSelection { library_id, repo: parsed_repo, folder, revision, file, size_bytes, path })
}

/// The exact shard files of the selected row, in launch order, with their names relative to
/// the shard folder: the same plain-name-first / unique-downloader-rename resolution the launch
/// resolver (`ModelFiles::from_gguf`) uses. `None` when any part is missing or ambiguous.
pub(super) fn row_shard_paths(sel: &RowSelection) -> Option<Vec<(String, PathBuf)>> {
    let name = Path::new(&sel.file).file_name()?.to_str()?;
    let Some(parsed) = plinth_core::shard::parse_shard_name(name) else {
        return Some(vec![(name.to_string(), sel.path.clone())]);
    };
    let dir = sel.path.parent()?;
    let total = parsed.total;
    let mut out = Vec::with_capacity(total as usize);
    for index in 1..=total {
        let plain_name = format!("{}-{index:05}-of-{total:05}.gguf", parsed.base);
        let plain = dir.join(&plain_name);
        let (file, path) = if plain.is_file() {
            (plain_name, plain)
        } else {
            let mut found: Option<(String, PathBuf)> = None;
            let rd = std::fs::read_dir(dir).ok()?;
            for e in rd.flatten() {
                let p = e.path();
                if !p.is_file() {
                    continue;
                }
                let Some(n) = p.file_name().and_then(|n| n.to_str()).map(str::to_string) else { continue };
                if plinth_core::shard::looks_like_renamed_shard(&n, &parsed.base, index, total) {
                    if found.is_some() {
                        return None; // two renamed copies and no plain name: which file is the part is unknown
                    }
                    found = Some((n, p));
                }
            }
            found?
        };
        out.push((file, path));
    }
    Some(out)
}

/// Total bytes of the live model row the selection names. A saved split GGUF instance records
/// the sum of all its shards; the selected row id names the first shard, whose own size alone
/// would never equal the record and would make Studio skip the recorded instance.
pub(super) fn row_total_bytes(sel: &RowSelection) -> Option<u64> {
    let name = Path::new(&sel.file).file_name()?.to_str()?;
    let Some((_, total, base)) = plinth_runtime::library::shard_of(name) else {
        return std::fs::metadata(&sel.path).ok().map(|m| m.len());
    };
    let parent = sel.path.parent()?;
    let mut sum = 0u64;
    let mut seen = vec![false; total as usize];
    for f in plinth_runtime::library::folder_files(parent) {
        if f.path.contains('/') {
            continue;
        }
        let Some((index, count, shard_base)) = plinth_runtime::library::shard_of(&f.path) else { continue };
        if count == total && shard_base == base && index >= 1 && index <= total && !seen[(index - 1) as usize] {
            seen[(index - 1) as usize] = true;
            sum = sum.saturating_add(f.size);
        }
    }
    Some(sum)
}

/// The content digest of a selected library file: the recorded digest when valid for this file,
/// otherwise one SHA-256 read. Used whenever adoption compares a record's hash with the bytes the
/// person selected, so a same-size replacement cannot silently start an older content-store blob.
pub(super) fn digest_for_path(root: &Path, path: &Path) -> Option<String> {
    if let Some(sha) = plinth_engines::model_digest::known(&plinth_engines::Library::new(root), path) {
        return Some(sha);
    }
    plinth_core::hash::sha256_file(path).ok().map(|(sha, _)| sha)
}

fn read_matches(root: &Path, expected_id: &str, selected_size: Option<u64>, selected_sha: Option<&str>) -> Vec<AdoptMatch> {
    let (repo, folder, file, _name) = match parse_row_id(expected_id) {
        Some(p) => p,
        None => return Vec::new(),
    };
    let Ok(rd) = std::fs::read_dir(root.join("instances")) else { return Vec::new() };
    let mut paths: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json")).collect();
    paths.sort();
    let revision = plinth_hub::probe::is_commit(&folder).then(|| folder.clone());
    let mut out = Vec::new();
    for path in paths {
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
        let Some(alias) = v["alias"].as_str().filter(|a| !a.is_empty()) else { continue };
        let Some(libid) = v["model"]["library_id"].as_str() else { continue };
        let name = v["model"]["name"].as_str().unwrap_or("");
        let Some(size) = v["model"]["size_bytes"].as_u64() else { continue };
        let sha = v["model"]["sha256"].as_str();
        if !plinth_engines::instances::adopt::matches_selected_row(libid, name, size, sha, expected_id, selected_size, selected_sha) {
            continue;
        }
        let Some(engine) = v["engine"]["id"].as_str().filter(|e| !e.is_empty()) else { continue };
        out.push(AdoptMatch {
            alias: alias.to_string(),
            library_root: root.to_path_buf(),
            library_id: libid.to_string(),
            repo: repo.clone(),
            folder: folder.clone(),
            revision: revision.clone(),
            file: file.clone(),
            engine: engine.to_string(),
            preset: v["launch"]["preset"].as_str().map(str::to_string),
            size_bytes: size,
            sha256: sha.map(str::to_string),
            config: definition_config(&v),
        });
    }
    out
}

/// Whether an explicit engine choice from the person allows adopting an instance of `adopted_engine`.
/// The person's choice wins: an empty or absent choice allows the instance's engine, a different
/// engine never replaces the one that was asked for.
pub(super) fn engine_choice_allows(asked: Option<&str>, adopted_engine: &str) -> bool {
    asked.map(str::trim).filter(|e| !e.is_empty()).is_none_or(|e| e.eq_ignore_ascii_case(adopted_engine))
}

/// The one recorded instance whose model is exactly the selected library row file. A named instance
/// (`alias != "default"`) wins over the default; several named matches of the same row are
/// ambiguous and adopt nothing rather than guessing which launch parameters were meant.
pub(super) fn find_for_row(root: &Path, expected_id: &str, selected_size: Option<u64>, selected_sha: Option<&str>) -> Option<AdoptMatch> {
    let matches = read_matches(root, expected_id, selected_size, selected_sha);
    let mut named: Vec<AdoptMatch> = matches.iter().filter(|m| m.alias != "default").cloned().collect();
    if named.len() == 1 {
        return named.pop();
    }
    if named.len() > 1 {
        return None;
    }
    let mut defaults: Vec<AdoptMatch> = matches.into_iter().filter(|m| m.alias == "default").collect();
    (defaults.len() == 1).then(|| defaults.pop()).flatten()
}

/// Re-check that the named instance still exists and still names exactly the planned row before a
/// persisted adopt plan starts it.
pub(super) fn verify_alias(root: &Path, alias: &str, expected_id: &str) -> Option<AdoptMatch> {
    verify_alias_checked(root, alias, expected_id, None, None)
}

/// The same re-check with the comparison identity persisted by the plan (selected row size and
/// content digest): both the recorded instance and the bytes that were selected must agree.
pub(super) fn verify_alias_checked(
    root: &Path,
    alias: &str,
    expected_id: &str,
    selected_size: Option<u64>,
    selected_sha256: Option<&str>,
) -> Option<AdoptMatch> {
    let Ok(text) = std::fs::read_to_string(root.join("instances").join(format!("{alias}.json"))) else { return None };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return None };
    if v["alias"].as_str() != Some(alias) {
        return None;
    }
    let libid = v["model"]["library_id"].as_str()?;
    let name = v["model"]["name"].as_str().unwrap_or("");
    let size = v["model"]["size_bytes"].as_u64()?;
    let sha = v["model"]["sha256"].as_str();
    if !plinth_engines::instances::adopt::matches_selected_row(libid, name, size, sha, expected_id, selected_size.or(Some(size)), selected_sha256) {
        return None;
    }
    let (repo, folder, file, _) = parse_row_id(libid)?;
    let engine = v["engine"]["id"].as_str().filter(|e| !e.is_empty())?;
    let revision = plinth_hub::probe::is_commit(&folder).then(|| folder.clone());
    Some(AdoptMatch {
        alias: alias.to_string(),
        library_root: root.to_path_buf(),
        library_id: libid.to_string(),
        repo,
        folder,
        revision,
        file,
        engine: engine.to_string(),
        preset: v["launch"]["preset"].as_str().map(str::to_string),
        size_bytes: size,
        sha256: sha.map(str::to_string),
        config: definition_config(&v),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_engines::instances::{EngineRef, Instance, InstanceStore, LaunchParams, ModelRef};
    use plinth_engines::types::{Backend, EngineId, PresetId};
    use plinth_engines::Library;

    const REPO: &str = "Qwen/Qwen3-0.6B-GGUF";
    const FILE: &str = "Qwen3-0.6B-Q8_0.gguf";
    const BYTES: &[u8] = b"GGUF-tiny-fixture";

    fn sha_hex(bytes: &[u8]) -> String {
        use sha2::Digest;
        sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn write_model(root: &Path, repo: &str, folder: &str, file: &str) -> u64 {
        let path = root.join("models").join(repo).join(folder).join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, BYTES).unwrap();
        BYTES.len() as u64
    }

    fn put_instance(root: &Path, alias: &str, library_id: &str, name: &str, size: u64, sha: Option<&str>, engine: EngineId) {
        let lib = Library::new(root);
        let def = Instance::new(
            alias,
            None,
            EngineRef::new(engine, "0.1.66", Backend::Cuda13, None),
            ModelRef {
                sha256: sha.map(str::to_string),
                library_id: library_id.to_string(),
                name: name.to_string(),
                size_bytes: size,
                shards: 1,
            },
            LaunchParams { preset: PresetId::Balanced, ..Default::default() },
        );
        InstanceStore::new(&lib).put(&def).unwrap();
    }

    #[test]
    fn the_actual_registered_instance_of_an_exact_live_row_is_reused() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let size = write_model(&root, REPO, "main", FILE);
        let id = format!("{REPO}/main/{FILE}");
        let sha = sha_hex(BYTES);
        put_instance(&root, "coder", &id, FILE, size, Some(&sha), EngineId::Polystrata);

        // The selection resolves through the real library layout and the record is read from instances/*.json.
        let sel = resolve_selection_row(&root, REPO, None, FILE).expect("the live row is found");
        assert_eq!((sel.library_id.as_str(), sel.folder.as_str(), sel.file.as_str(), sel.size_bytes), (id.as_str(), "main", FILE, size));
        let m = find_for_row(&root, &sel.library_id, Some(sel.size_bytes), Some(&sha)).expect("the exact instance is reused");
        assert_eq!(m.alias, "coder");
        assert_eq!(m.library_id, id);
        assert_eq!(m.engine, "polystrata");
        assert_eq!(m.preset.as_deref(), Some("balanced"));
        assert!(verify_alias(&root, "coder", &id).is_some(), "the persisted alias still names the exact row");

        // The same selection from another library root cannot reuse this library's record.
        let other_root = t.path().join("other-lib");
        write_model(&other_root, REPO, "main", FILE);
        assert!(find_for_row(&other_root, &id, Some(size), Some(&sha)).is_none());

        // A named instance wins over `default`; two named matches are ambiguous and adopt nothing.
        put_instance(&root, "default", &id, FILE, size, Some(&sha), EngineId::Polystrata);
        assert_eq!(find_for_row(&root, &id, Some(size), Some(&sha)).unwrap().alias, "coder");
        put_instance(&root, "second", &id, FILE, size, Some(&sha), EngineId::Polystrata);
        assert!(find_for_row(&root, &id, Some(size), Some(&sha)).is_none(), "ambiguous named instances are not guessed");
    }

    #[test]
    fn a_legal_pinned_commit_row_and_its_registered_instance_are_reused() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let size = write_model(&root, REPO, commit, FILE);
        let id = format!("{REPO}/{commit}/{FILE}");
        let sha = sha_hex(BYTES);
        put_instance(&root, "pinned", &id, FILE, size, Some(&sha), EngineId::Polystrata);

        let sel = resolve_selection_row(&root, REPO, Some(commit), FILE).expect("the pinned row is found");
        assert_eq!((sel.library_id.as_str(), sel.revision.as_deref()), (id.as_str(), Some(commit)));
        assert_eq!(find_for_row(&root, &sel.library_id, Some(sel.size_bytes), Some(&sha)).unwrap().alias, "pinned");
        assert!(verify_alias(&root, "pinned", &id).is_some());
        // The same basename under main is a different row and never adopts the pinned instance.
        write_model(&root, REPO, "main", FILE);
        let main_sel = resolve_selection_row(&root, REPO, None, FILE).expect("the main row is found");
        assert_ne!(main_sel.library_id, id);
        assert!(find_for_row(&root, &main_sel.library_id, Some(size), Some(&sha)).is_none());
    }

    #[test]
    fn same_name_records_from_another_library_revision_or_format_are_never_reused() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let size = write_model(&root, REPO, "main", FILE);
        let id = format!("{REPO}/main/{FILE}");
        let sha = sha_hex(BYTES);

        // Same basename, size and hash in another repository: not this row.
        put_instance(&root, "other-repo", &format!("Other/Qwen3-0.6B-GGUF/main/{FILE}"), FILE, size, Some(&sha), EngineId::Polystrata);
        // Same repository and basename in another revision folder: not this row.
        put_instance(&root, "other-rev", &format!("{REPO}/v2/{FILE}"), FILE, size, Some(&sha), EngineId::Polystrata);
        // Same repository and basename with another format / recorded extension: not this row.
        put_instance(&root, "other-format", &format!("{REPO}/main/Qwen3-0.6B-Q8_0.ninfer"), "Qwen3-0.6B-Q8_0.ninfer", size, Some(&sha), EngineId::Polystrata);
        put_instance(&root, "renamed-ext", &id, "Qwen3-0.6B-Q8_0.ninfer", size, Some(&sha), EngineId::Polystrata);
        // Same row id but another size or hash: not this file.
        put_instance(&root, "other-size", &id, FILE, size + 1, Some(&sha), EngineId::Polystrata);
        put_instance(&root, "other-hash", &id, FILE, size, Some(&"0".repeat(64)), EngineId::Polystrata);

        assert!(find_for_row(&root, &id, Some(size), Some(&sha)).is_none(), "no lookalike record may be adopted");
        // find_for_row filters a stale size even without a selected hash.
        assert!(find_for_row(&root, &id, Some(size), None).is_none_or(|m| m.alias != "other-size"));
        // verify_alias re-checks the row identity; content mismatch is enforced by instances::model::resolve at start.
        for alias in ["other-repo", "other-rev", "other-format", "renamed-ext"] {
            assert!(verify_alias(&root, alias, &id).is_none(), "{alias} must not verify for {id}");
        }

        // A caller carrying the exact id of the other folder resolves that folder's own live row, never main's.
        write_model(&root, REPO, "v2", FILE);
        let v2_id = format!("{REPO}/v2/{FILE}");
        let v2 = resolve_selection_row_with_id(&root, REPO, None, FILE, Some(&v2_id)).expect("the pinned id resolves its own row");
        assert_eq!((v2.library_id.as_str(), v2.folder.as_str()), (v2_id.as_str(), "v2"));
        assert!(resolve_selection_row_with_id(&root, REPO, None, FILE, Some(&format!("{REPO}/v3/{FILE}"))).is_none(), "an unknown id is refused, never redirected to main");
        assert!(resolve_selection_row_with_id(&root, REPO, None, "other.gguf", Some(&v2_id)).is_none(), "another file name is not answered by this id");
    }

    #[test]
    fn identity_of_library_id_preserves_the_exact_row() {
        let id = format!("{REPO}/main/{FILE}");
        let identity = identity_of_library_id(&id).expect("a valid row id");
        assert_eq!((identity.repo.as_str(), identity.folder.as_str(), identity.file.as_str(), identity.library_id.as_str()), (REPO, "main", FILE, id.as_str()));
        assert_eq!(identity.revision, None, "a branch folder is not a commit pin");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let pinned = identity_of_library_id(&format!("{REPO}/{commit}/{FILE}")).unwrap();
        assert_eq!(pinned.revision.as_deref(), Some(commit));
        assert_eq!(pinned.file, FILE);
    }

    #[test]
    fn a_known_selected_hash_mismatch_is_not_adopted_but_the_matching_hash_is() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let size = write_model(&root, REPO, "main", FILE);
        let id = format!("{REPO}/main/{FILE}");
        let sha_a = sha_hex(BYTES);
        let sha_b = sha_hex(b"GGUF-tiny-fixturX");
        assert_eq!(sha_a.len(), sha_b.len());
        put_instance(&root, "pinned", &id, FILE, size, Some(&sha_a), EngineId::Polystrata);
        // Same row, same size, different selected content digest: fall through to the ordinary plan.
        assert!(find_for_row(&root, &id, Some(size), Some(&sha_b)).is_none());
        // The same digest (case-insensitive hex only) still adopts the exact record.
        assert_eq!(find_for_row(&root, &id, Some(size), Some(&sha_a.to_ascii_uppercase())).unwrap().alias, "pinned");
        // The run-time recheck compares the persisted selected identity with the record too.
        assert!(verify_alias_checked(&root, "pinned", &id, Some(size), Some(&sha_b)).is_none());
        assert!(verify_alias_checked(&root, "pinned", &id, Some(size), Some(&sha_a)).is_some());
    }

    #[test]
    fn distinct_case_row_ids_are_not_merged() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let size = write_model(&root, REPO, "main", FILE);
        let upper_id = format!("{REPO}/main/{}", FILE.replace("Qwen3", "QWEN3"));
        let lower_id = format!("{REPO}/main/{FILE}");
        let sha = sha_hex(BYTES);
        put_instance(&root, "upper", &upper_id, &FILE.replace("Qwen3", "QWEN3"), size, Some(&sha), EngineId::Polystrata);
        assert!(find_for_row(&root, &lower_id, Some(size), Some(&sha)).is_none(), "case aliases are distinct listing ids");
        assert!(verify_alias_checked(&root, "upper", &lower_id, Some(size), Some(&sha)).is_none());
    }

    #[test]
    fn an_explicit_engine_choice_wins_over_adoption() {
        assert!(engine_choice_allows(None, "polystrata"));
        assert!(engine_choice_allows(Some("  "), "polystrata"));
        assert!(engine_choice_allows(Some("Polystrata"), "polystrata"));
        assert!(!engine_choice_allows(Some("llama_cpp"), "polystrata"));
        assert!(!engine_choice_allows(Some("polystrata"), "llama_cpp"));
    }
}
