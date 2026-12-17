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
}

/// One recorded instance that matches a selected library row exactly.
#[derive(Debug, Clone)]
pub(super) struct AdoptMatch {
    pub alias: String,
    pub library_id: String,
    pub repo: String,
    pub folder: String,
    pub revision: Option<String>,
    pub file: String,
    pub engine: String,
    pub preset: Option<String>,
    pub size_bytes: u64,
    pub sha256: Option<String>,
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
        library_id: library_id.to_string(),
        repo,
        folder,
        revision,
        file,
        engine: String::new(),
        preset: None,
        size_bytes: 0,
        sha256: None,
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
    let path = if let Some(want_id) = library_id.map(str::trim).filter(|id| !id.is_empty()) {
        let (_, path) = super::library::resolve_choice(root, repo, revision, file, Some(want_id));
        let path = path?;
        let live = super::hub::split_model_path(root, &path)
            .map(|(_, _, id)| id)
            .or_else(|| plinth_engines::manage::model_id_of_file(&plinth_engines::Library::new(root), &path))?;
        if !live.eq_ignore_ascii_case(want_id) {
            return None;
        }
        path
    } else if repo.starts_with("local/") {
        super::library::find_model_path(root, repo, file)?
    } else {
        match revision.map(str::trim).filter(|r| !r.is_empty()) {
            Some(rev) if plinth_hub::probe::is_commit(rev) => super::library::find_pinned_model_path(root, repo, rev, file)?,
            Some(rev) => super::library::find_model_path_at(root, repo, Some(rev), file)?,
            None => super::library::find_model_path(root, repo, file)?,
        }
    };
    let library_id = super::hub::split_model_path(root, &path)
        .map(|(_, _, id)| id)
        .or_else(|| plinth_engines::manage::model_id_of_file(&plinth_engines::Library::new(root), &path))?;
    let (parsed_repo, folder, file, _name) = parse_row_id(&library_id)?;
    let size_bytes = std::fs::metadata(&path).ok()?.len();
    let revision = plinth_hub::probe::is_commit(&folder).then(|| folder.clone());
    Some(RowSelection { library_id, repo: parsed_repo, folder, revision, file, size_bytes })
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
            library_id: libid.to_string(),
            repo: repo.clone(),
            folder: folder.clone(),
            revision: revision.clone(),
            file: file.clone(),
            engine: engine.to_string(),
            preset: v["launch"]["preset"].as_str().map(str::to_string),
            size_bytes: size,
            sha256: sha.map(str::to_string),
        });
    }
    out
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
    let Ok(text) = std::fs::read_to_string(root.join("instances").join(format!("{alias}.json"))) else { return None };
    let Ok(v) = serde_json::from_str::<Value>(&text) else { return None };
    if v["alias"].as_str() != Some(alias) {
        return None;
    }
    let libid = v["model"]["library_id"].as_str()?;
    let name = v["model"]["name"].as_str().unwrap_or("");
    let size = v["model"]["size_bytes"].as_u64()?;
    let sha = v["model"]["sha256"].as_str();
    if !plinth_engines::instances::adopt::matches_selected_row(libid, name, size, sha, expected_id, Some(size), sha) {
        return None;
    }
    let (repo, folder, file, _) = parse_row_id(libid)?;
    let engine = v["engine"]["id"].as_str().filter(|e| !e.is_empty())?;
    let revision = plinth_hub::probe::is_commit(&folder).then(|| folder.clone());
    Some(AdoptMatch {
        alias: alias.to_string(),
        library_id: libid.to_string(),
        repo,
        folder,
        revision,
        file,
        engine: engine.to_string(),
        preset: v["launch"]["preset"].as_str().map(str::to_string),
        size_bytes: size,
        sha256: sha.map(str::to_string),
    })
}
