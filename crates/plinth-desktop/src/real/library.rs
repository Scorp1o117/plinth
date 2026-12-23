//! The model library on disk: what is stored, "I already have model files" import, and local-only model cards.

use super::{
    errors,
    hw::hub_hardware,
    shared_bindings::{self, SharedBindingRequest},
    state::{gb, gib, App},
};
use plinth_core::msg::{Code, Coded};
use plinth_core::native::is_ninfer_override_table;
use plinth_runtime::{
    library::{folder_files, native_hub_commit, native_hub_manifest, FolderCap, FolderFile, FolderIndex, IMPORT_SIDECAR, MANIFEST_FILE},
    progress::FnSink,
    ImportPlacement, Library, TaskProgress, TaskState,
};
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};
use tauri::{AppHandle, Emitter};

pub(super) fn walk(dir: &Path, base: &Path, out: &mut Vec<(String, u64)>, depth: u32) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < 6 {
                walk(&p, base, out, depth + 1);
            }
        } else if let Ok(md) = e.metadata() {
            if let Ok(rel) = p.strip_prefix(base) {
                out.push((rel.to_string_lossy().replace('\\', "/"), md.len()));
            }
        }
    }
}

/// `mmproj` for a vision projector (a GGUF `mmproj*.gguf`, a `Vision.strata`), `draft` for a draft layer (a GGUF
/// `*-MTP.gguf`, an `MTP/` `.strata` pack), `ple` for a per-layer token table, `model` for everything else. No companion
/// is a model of its own (issues #75, #94 and #163): the screen lists it under the family with its role and size.
fn file_kind(role: plinth_core::native::PackRole) -> &'static str {
    match role {
        plinth_core::native::PackRole::Vision => "mmproj",
        plinth_core::native::PackRole::Draft => "draft",
        plinth_core::native::PackRole::Ple => "ple",
        plinth_core::native::PackRole::Main => "model",
    }
}

pub(super) fn import_file_kind(path: &Path) -> &'static str {
    file_kind(plinth_runtime::gguf_peek::file_role(path))
}

pub(super) fn is_weights(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".gguf")
        || lower.ends_with(".safetensors")
        || lower.ends_with(".strata")
        || lower.ends_with(".basalt")
        || lower.ends_with(".ninfer")
}

/// The engine that reads a native pack, from the pack's own extension: only Strata reads a `.strata` pack, and only Basalt a
/// `.basalt` one. A native pack is the model file the engine reads, not a file it converts first.
pub fn pack_engine(name: &str) -> Option<&'static str> {
    plinth_engines::EngineId::for_native_pack(Path::new(name)).map(|id| id.as_str())
}

/// The model a query names when it is one of this PC's own: `local/<folder>`, the id [`import_folder`] returns for a folder.
/// The folder part is a real folder name, so it may hold a space ("Qwen3 8B"), unicode or any other character a Hub id never
/// does: this is read before any Hub parsing, and such a query is never sent to the Hub.
pub fn local_repo(query: &str) -> Option<String> {
    let folder = query.trim().strip_prefix("local/")?.trim_end_matches('/');
    if folder.is_empty() {
        return None;
    }
    Some(format!("local/{folder}"))
}

/// Compare candidate imports by basename and size, then verify any published digest.
/// An imported folder is always preferred over a download of the same files.
pub fn matching_import(root: &Path, hub_files: &[(String, u64, Option<String>)]) -> Option<String> {
    if hub_files.is_empty() {
        return None;
    }
    for e in list(root).into_iter().filter(|e| e["source"] == "import") {
        let Some(dir) = e["path"].as_str() else { continue };
        let have = folder_files(Path::new(dir));
        let ok = hub_files.iter().all(|(p, size, digest)| {
            let base = p.rsplit('/').next().unwrap_or(p);
            have.iter().any(|f| f.size == *size
                && f.path.rsplit('/').next().unwrap_or(&f.path).eq_ignore_ascii_case(base)
                && digest.as_ref().is_none_or(|expected| {
                    plinth_core::hash::sha256_file(&f.absolute)
                        .is_ok_and(|(actual, n)| n == *size && actual.eq_ignore_ascii_case(expected))
                }))
        });
        if ok {
            return e["repo"].as_str().map(String::from);
        }
    }
    None
}

/// `<root>\models\<owner>\<repo>\<revision>\...` (downloads) and `models\local\<folder>\imported\...` (imports).
pub fn list(root: &Path) -> Vec<Value> {
    list_with_warnings(root).0
}

/// [`list`] with the folders whose listing was cut at the per-folder cap
/// ([`plinth_runtime::library::FOLDER_MAX_FILES`]): a folder that holds a whole source tree beside the model is listed up to
/// the cap and the model files first. The folders are returned so the caller can name them; the rows are what [`list`] returns.
///
/// The listing of each revision folder is kept between starts ([`FolderIndex`], `<library>/derived/.library-index.json`),
/// so a second start reads the index instead of walking the tree (issue #137). An import and a removal forget their folder, so
/// what they changed is listed at once.
pub fn list_with_warnings(root: &Path) -> (Vec<Value>, Vec<FolderCap>) {
    let mut index = FolderIndex::open(root);
    let mut caps: Vec<FolderCap> = vec![];
    let models = root.join("models");
    let mut out = vec![];
    let Ok(owners) = std::fs::read_dir(&models) else { return (out, caps) };
    for o in owners.flatten().filter(|e| e.path().is_dir()) {
        let owner = o.file_name().to_string_lossy().into_owned();
        let Ok(repos) = std::fs::read_dir(o.path()) else { continue };
        for r in repos.flatten().filter(|e| e.path().is_dir()) {
            let repo_name = r.file_name().to_string_lossy().into_owned();
            let Ok(revs) = std::fs::read_dir(r.path()) else { continue };
            for rev in revs.flatten().filter(|e| e.path().is_dir()) {
                let revision = rev.file_name().to_string_lossy().into_owned();
                let rev_dir = rev.path();
                if let Some(commit) = native_hub_commit(&rev_dir) {
                    if let Some(manifest) = native_hub_manifest(&rev_dir) {
                        let size: u64 = manifest.files.iter().map(|f| f.size).sum();
                        let weights = manifest.files.iter().filter(|f| f.role == plinth_core::manifest::Role::Weights);
                        out.push(json!({
                            "id": format!("{owner}/{repo_name}@{revision}"), "repo": format!("{owner}/{repo_name}"),
                            "name": repo_name, "source": "download", "path": rev.path().to_string_lossy(), "size_gb": gb(size),
                            "revision": commit, "engine": manifest.engines.first(),
                            "files": weights.map(|f| json!({ "name": f.path, "size_gb": gb(f.size), "size_bytes": f.size,
                                "hash_state": "ok", "id": format!("{owner}/{repo_name}/{revision}/{}", f.path), "kind": "model" })).collect::<Vec<_>>(),
                            "added_ms": std::fs::metadata(rev.path()).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0),
                        }));
                    }
                    continue;
                }
                // A file imported from another volume is not linked into the folder: the sidecar names where it stays.
                let (files, capped) = index.listing(&rev.path());
                caps.extend(capped);
                // A model family's companions (a Vision picture file or a GGUF `mmproj`, an MTP draft layer or a GGUF
                // `*-MTP.gguf`) are not models of their own (issues #75, #94 and #163): the row lists the model under
                // them, with every file and its role, so the picker can show each one. A folder that holds only
                // companions keeps them listed, so the model is still visible and its plan can say what is missing.
                let (main, companions): (Vec<_>, Vec<_>) = files.iter().filter(|f| is_weights(&f.path)).map(|f| {
                    let (role, arch) = plinth_runtime::gguf_peek::file_role_with_arch(&f.absolute);
                    // Only short architecture identifiers are useful as display hints in the library.
                    (f, file_kind(role), arch.filter(|a| a.len() <= 64))
                }).partition(|(_, kind, _)| *kind == "model");
                if main.is_empty() && companions.is_empty() {
                    continue;
                }
                let size: u64 = (if main.is_empty() { &companions } else { &main }).iter().map(|(f, _, _)| f.size).sum();
                let listed = main.into_iter().chain(companions);
                let import = owner == "local";
                let added = std::fs::metadata(rev.path()).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
                let mut row = json!({
                    "id": format!("{owner}/{repo_name}@{revision}"),
                    "repo": format!("{owner}/{repo_name}"),
                    "name": repo_name,
                    "source": if import { "import" } else { "download" },
                    "path": rev.path().to_string_lossy(),
                    "files": listed.map(|(f, kind, arch)| json!({ "name": f.path, "size_gb": gb(f.size), "size_bytes": f.size, "hash_state": "ok", "id": format!("{owner}/{repo_name}/{revision}/{}", f.path), "kind": kind, "gguf_arch": arch })).collect::<Vec<_>>(),
                    "size_gb": gb(size),
                    "added_ms": added,
                });
                if plinth_hub::probe::is_commit(&revision) { row["revision"] = json!(revision); }
                out.push(row);
            }
        }
    }
    out.sort_by_key(|v| std::cmp::Reverse(v["added_ms"].as_u64().unwrap_or(0)));
    // A full run over every model folder: entries of folders that are no longer there (a removed model) are dropped.
    let _ = index.save_full();
    (out, caps)
}

/// The imported folder of **this** repository that holds the file the selection names (an imported folder is used
/// before a Hub download of the same repository). The repository, the revision the row answers for and the file itself
/// must match: a file with the same basename in another repository's import is never this repository's file (issue #291),
/// so a start never changes its target to that import. A name that is not in this repository's import is `None`.
///
/// The file may be named by its path inside the folder or by its basename, in any case: that is how a selection saved
/// by an older build or resolved from an offline card spells the file it means. An empty name (the models page's ask for
/// the folder's first model) is not a file import: it stays `None`, as it always did.
pub fn import_with_file(root: &Path, repo: &str, revision: Option<&str>, file: &str) -> Option<String> {
    if file.is_empty() {
        return None;
    }
    let asked = repo.trim().trim_end_matches('/');
    if asked.is_empty() {
        return None;
    }
    for e in list(root).into_iter().filter(|e| e["source"] == "import") {
        let Some(row_repo) = e["repo"].as_str() else { continue };
        if !row_repo.eq_ignore_ascii_case(asked) {
            continue;
        }
        // The revision the row answers for is the folder it is listed under (`list` names it in the id); a native pack
        // folder may state a commit of its own. A pinned folder answers only an ask that names it; an unpinned ask is not
        // silently answered by a pinned folder (the same rule find_model_path follows).
        let row_rev = e["revision"].as_str().map(str::to_owned)
            .or_else(|| e["id"].as_str().and_then(|id| id.rsplit_once('@')).map(|(_, r)| r.to_owned()));
        match (revision, row_rev.as_deref()) {
            (Some(want), Some(row)) if row.eq_ignore_ascii_case(want) => {}
            (Some(_), _) => continue,
            (None, Some(row)) if plinth_hub::probe::is_commit(row) => continue,
            (None, _) => {}
        }
        let Some(dir) = e["path"].as_str() else { continue };
        let have = folder_files(Path::new(dir));
        let base_ask = !file.contains('/');
        if have.iter().any(|f| {
            f.path.eq_ignore_ascii_case(file) || (base_ask && f.path.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(file)))
        }) {
            return Some(row_repo.to_owned());
        }
    }
    None
}

/// The file Plinth prepares for a library selection: a model family's companion (the `MTP/` draft layer of issue #75,
/// a `Vision.strata` picture file, a GGUF `*-MTP.gguf` draft of issue #163) is replaced by the main file of the model,
/// so the engine is never handed a 0.38 GB draft layer. A selection that already names the model, or any other file, is
/// returned as it is. A native pack companion with no eligible main pack in the listing is refused (`None`): it stays
/// visible in the library, but it is never a launch identity, because the native loader can search the source folder
/// and load a replacement pack the library never listed.
///
/// The main file comes from `files`, the listing of the model folder the selection belongs to, in the companion's own
/// variant/package folder (then its ancestors) — never from the folder beside a referenced source path, and never from
/// a sibling variant. For an import in place the listing and the source folder differ (the bytes stay on another
/// volume), and reading the source folder paired the companion with a file this library does not list: a start of that
/// file had no model id, so the model's own launch profile could not be read for it (issue #291).
///
/// The role of the selected file and of every listed candidate is read at its path when its name suggests a draft:
/// a full model whose name contains `MTP` is the model, not a companion or another model's draft (issue #340).
fn prepared_file(path: PathBuf, files: &[FolderFile]) -> Option<PathBuf> {
    use plinth_core::native::PackRole;
    if is_ninfer_override_table(&path.to_string_lossy()) {
        // An `.ngram-*.ninfer` table is a support file, never a launchable model. Pair it with its
        // base `.ninfer` pack in the same folder when one exists; a lone table is refused.
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
        let stem = name.strip_suffix(".ninfer").and_then(|n| n.split_once(".ngram-")).map(|(base, _)| base)?;
        let base_name = format!("{stem}.ninfer");
        let dir = files.iter().find(|f| f.absolute == path).map_or("", |f| rel_dir(&f.path));
        return files
            .iter()
            .find(|f| rel_dir(&f.path) == dir && !is_ninfer_override_table(&f.path) && f.path.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(&base_name)))
            .map(|f| f.absolute.clone());
    }
    let role = plinth_runtime::gguf_peek::file_role(&path);
    if role == PackRole::Main {
        return Some(path);
    }
    let dir = files.iter().find(|f| f.absolute == path).map_or("", |f| rel_dir(&f.path));
    let dirs = dir_and_ancestors(dir);
    if plinth_core::native::is_pack(&path.to_string_lossy()) {
        // A native pack's companion (a draft layer, a picture file) belongs to the nearest main pack of its own format
        // and package in the listing. When the listing holds only companions (or only another format), refuse the
        // launch: no file in a source folder is borrowed, and a sibling variant folder is not guessed.
        let lower = path.to_string_lossy().to_ascii_lowercase();
        let want = if lower.ends_with(".basalt") { ".basalt" } else { ".strata" };
        for d in &dirs {
            if let Some(pack) = main_pack_in(d, files, Some(want)) {
                return Some(pack);
            }
        }
        return None;
    }
    // A PLE table belongs to a Strata native package, so a main Strata pack wins for it; every other GGUF companion is
    // paired with the GGUF model (shard 1 of a split), then a main pack. The role of each listed candidate is read from
    // its header when its name says draft, so a full model whose name contains MTP is main (issue #340).
    let ple = role == PackRole::Ple;
    for d in &dirs {
        if ple {
            if let Some(pack) = main_pack_in(d, files, Some(".strata")) {
                return Some(pack);
            }
            if let Some(main) = main_gguf_in(d, files) {
                return Some(main);
            }
        } else {
            if let Some(main) = main_gguf_in(d, files) {
                return Some(main);
            }
            if let Some(pack) = main_pack_in(d, files, None) {
                return Some(pack);
            }
        }
    }
    Some(path)
}

/// The folder part of a listing path (`Q8/MTP/x` -> `Q8/MTP`, `Model.gguf` -> `""`).
fn rel_dir(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// `dir` down to the model folder root, deepest first (`Q8/MTP` -> `Q8/MTP`, `Q8`, `""`).
fn dir_and_ancestors(dir: &str) -> Vec<&str> {
    let mut out = vec![dir];
    let mut cur = dir;
    while let Some((parent, _)) = cur.rsplit_once('/') {
        out.push(parent);
        cur = parent;
    }
    if !cur.is_empty() {
        out.push("");
    }
    out
}

/// The main pack of one listing folder, with the preference `native_package` uses among registered files: the verified
/// package name, then the largest main pack. `want` keeps the companion's own format (`.strata` or `.basalt`).
fn main_pack_in(dir: &str, files: &[FolderFile], want: Option<&str>) -> Option<PathBuf> {
    use plinth_core::native::{is_pack, PackRole, PACK};
    let mut packs: Vec<&FolderFile> = files
        .iter()
        .filter(|f| {
            rel_dir(&f.path) == dir
                && is_pack(&f.path)
                && plinth_runtime::gguf_peek::file_role(&f.absolute) == PackRole::Main
                && want.is_none_or(|ext| f.path.to_ascii_lowercase().ends_with(ext))
        })
        .collect();
    packs.sort_by(|a, b| a.path.cmp(&b.path));
    packs
        .iter()
        .find(|f| f.path.rsplit('/').next().is_some_and(|n| n == PACK))
        .copied()
        .or_else(|| packs.iter().copied().max_by_key(|f| f.size))
        .map(|f| f.absolute.clone())
}

/// The main GGUF of one listing folder (shard 1 of a split).
fn main_gguf_in(dir: &str, files: &[FolderFile]) -> Option<PathBuf> {
    use plinth_core::native::PackRole;
    let mut main: Vec<&FolderFile> = files
        .iter()
        .filter(|f| rel_dir(&f.path) == dir && plinth_runtime::gguf_peek::file_role(&f.absolute) == PackRole::Main && f.path.to_ascii_lowercase().ends_with(".gguf"))
        .collect();
    main.sort_by(|a, b| a.path.cmp(&b.path));
    main.iter()
        .find(|f| f.path.contains("00001-of-") || !f.path.contains("-of-"))
        .copied()
        .or_else(|| main.first().copied())
        .map(|f| f.absolute.clone())
}

/// The first shard (or only file) of a model in the library: by file name, then by variant id or quantisation. A name
/// the library does not hold is `None`, never another file of the same folder (issue #291); an empty name is the models
/// page's ask and picks the folder's first model.
pub fn find_model_path(root: &Path, repo: &str, file: &str) -> Option<PathBuf> {
    find_model_path_at_with(root, repo, None, file, ShardCheck::CachedOnly)
}

/// The selection a start resolves: the repository it names and the path of the file it names in that repository.
/// An imported folder is used before anything else, but only for the repository the selection names: a file with
/// the same basename in another repository's import is never that repository's file (issue #291).
#[allow(dead_code)] // the two-value form: tests and callers that have no library id keep it
pub fn resolve_selection(root: &Path, repo: &str, revision: Option<&str>, file: &str) -> (String, Option<PathBuf>) {
    resolve_choice(root, repo, revision, file, None)
}

/// [`resolve_selection`] with the exact library file id the person picked, when the selection carries one.
///
/// `library_id` is the `id` the library listing writes for one file of one row
/// (`owner/repo/<folder>/<file>`, the same value the parameters editor names). It is an identity of **this library**, not
/// a remote revision: it is looked up in the listing as it is now, and a row that is not there, or a file that row no
/// longer holds, is refused without replacing it with another folder or another file — a start never silently reads
/// `main` (or the folder that happens to be first) for a row the person picked. The pinned contract is untouched: a
/// `revision` still goes through [`find_pinned_model_path`] and only a commit can name a commit folder; a folder name
/// never stands in for one.
pub fn resolve_choice(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: Option<&str>) -> (String, Option<PathBuf>) {
    if let Some(revision) = revision {
        // The caller named a revision: the pinned rule decides, exactly as before. A library id that was sent along is
        // held to the same file (never allowed to redirect the start to another folder).
        let path = find_pinned_model_path(root, repo, revision, file).filter(|path| {
            library_id.map(str::trim).filter(|id| !id.is_empty()).is_none_or(|id| model_id_of(root, path).is_some_and(|actual| actual.eq_ignore_ascii_case(id)))
        });
        return (repo.to_string(), path);
    }
    if let Some(id) = library_id.map(str::trim).filter(|id| !id.is_empty()) {
        return (repo.to_string(), listed_model_path_with_policy(root, repo, None, file, id, SplitPolicy::Strict));
    }
    let asked = repo.trim().trim_end_matches('/');
    let path = find_model_path_at_with(root, repo, None, file, ShardCheck::Fresh).or_else(|| {
        let local = import_with_file(root, repo, revision, file)?;
        local.eq_ignore_ascii_case(asked).then(|| find_model_path_at_with(root, &local, None, file, ShardCheck::Fresh)).flatten()
    });
    (repo.to_string(), path)
}

/// The Start resolver for Strata's explicit-PLE route: a mixed split whose only absent part is the last
/// piece may resolve to its coherent present shards so the PLE-aware opener can prove the replacement.
pub(crate) fn resolve_choice_allowing_missing_last(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: Option<&str>) -> (String, Option<PathBuf>) {
    if let Some(revision) = revision {
        return resolve_choice(root, repo, Some(revision), file, library_id);
    }
    if let Some(id) = library_id.map(str::trim).filter(|id| !id.is_empty()) {
        return (repo.to_string(), listed_model_path_with_policy(root, repo, None, file, id, SplitPolicy::AllowMissingLast));
    }
    resolve_choice(root, repo, revision, file, library_id)
}

/// The id a library file really has now: its path below `models`, or the id of the model folder that lists it (an
/// import may keep its bytes on another volume). `None` when the file is not in this library.
fn model_id_of(root: &Path, path: &Path) -> Option<String> {
    super::hub::split_model_path(root, path).map(|(_, _, id)| id)
        .or_else(|| plinth_engines::manage::model_id_of_file(&plinth_engines::Library::new(root), path))
}

/// The three names before a library file id's file (`owner`, `repo`, folder) and the file's path in that folder, when the
/// id is one plain name per component and the file path stays inside the folder. What is refused is what could lead a
/// lookup out of the folder it belongs to: `.`/`..`, a separator or a drive letter in a name, a backslash, an empty part.
fn id_parts(id: &str) -> Option<(&str, &str, &str, &str)> {
    let (owner, rest) = id.split_once('/')?;
    let (name, rest) = rest.split_once('/')?;
    let (folder, rel) = rest.split_once('/')?;
    let file_ok = !rel.is_empty()
        && !rel.contains(['\\', ':'])
        && Path::new(rel).components().all(|c| matches!(c, std::path::Component::Normal(_)));
    (file_ok && [owner, name, folder].iter().all(|n| one_folder(n))).then_some((owner, name, folder, rel))
}

/// The model file a running page's chat should read for its vision facts: the exact row the page
/// recorded (`library_id`/`revision`), never the unpinned `main` row of the same file name. This is
/// the read-only listing lookup (`Probe`): it validates the row and file identity and answers the
/// row's own first shard without streaming model bytes or re-running launch-time split equivalence.
/// A saved companion selection keeps its name on the page while `launch_model_id` records the main
/// file the start redirected it to; [`listed_vision_model_path`] resolves that redirect inside the
/// same exact row only.
pub(crate) fn vision_model_path(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: Option<&str>) -> Option<PathBuf> {
    if let Some(revision) = revision.map(str::trim).filter(|r| !r.is_empty()) {
        let path = find_pinned_model_path(root, repo, revision, file).filter(|path| {
            library_id.map(str::trim).filter(|id| !id.is_empty()).is_none_or(|id| model_id_of(root, path).is_some_and(|actual| actual.eq_ignore_ascii_case(id)))
        });
        return path;
    }
    if let Some(id) = library_id.map(str::trim).filter(|id| !id.is_empty()) {
        return listed_vision_model_path(root, repo, file, id);
    }
    find_model_path(root, repo, file)
}

/// The vision source for an exact listed row id. The normal case names the row's own file. A saved
/// companion selection (`Model-MTP-Q8_0.gguf`, `mmproj-F16.gguf`, ...) keeps that selection name on
/// the page and the main file it redirects to in `library_id`, so the strict lookup by the selected
/// name refuses it. Accept that redirect only when the name is exactly one listed file of the same
/// row and `prepared_file` redirects it to the main file whose exact id is recorded; repository,
/// row, revision and file identity are still checked again by the strict `Probe` lookup below.
fn listed_vision_model_path(root: &Path, repo: &str, file: &str, library_id: &str) -> Option<PathBuf> {
    if let Some(path) = listed_model_path_for(root, repo, None, file, library_id, LibraryPathUse::Probe) {
        return Some(path);
    }
    let (owner, name, folder, rel) = id_parts(library_id)?;
    let asked_repo = repo.trim().trim_end_matches('/');
    if !format!("{owner}/{name}").eq_ignore_ascii_case(asked_repo) {
        return None;
    }
    if file.is_empty() || file.contains(['\\', ':']) {
        return None;
    }
    let row_id = format!("{owner}/{name}@{folder}");
    let listed = list(root);
    let row = listed.iter().find(|r| r["id"].as_str() == Some(row_id.as_str()))?;
    let row_repo = row["repo"].as_str()?;
    // A pinned commit row is answered only through the pinned branch above; never unlock it here.
    if !row_repo.eq_ignore_ascii_case(asked_repo) || row["revision"].as_str().is_some() {
        return None;
    }
    let listed_file = row["files"].as_array()?.iter().find(|f| f["id"].as_str() == Some(library_id))?;
    if listed_file["name"].as_str() != Some(rel) || library_id != format!("{row_repo}/{folder}/{rel}") {
        return None;
    }
    let have = folder_files(Path::new(row["path"].as_str()?));
    let main = have.iter().find(|f| f.path == rel)?;
    let selected: Vec<&FolderFile> = have.iter().filter(|f| {
        if file.contains('/') {
            f.path.eq_ignore_ascii_case(file)
        } else {
            f.path.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(file))
        }
    }).collect();
    if selected.len() != 1 || selected[0].path == rel {
        return None;
    }
    let prepared = prepared_file(selected[0].absolute.clone(), &have)?;
    if prepared != main.absolute {
        return None;
    }
    // The strict probe validates the whole row and file (folder boundary, sidecar, real file)
    // and answers the main file the companion redirected to.
    listed_model_path_for(root, repo, None, rel, library_id, LibraryPathUse::Probe)
}

/// The path one exact library file id names, checked against the library as it is listed now.
///
/// The id must be exactly the one the listing writes for the row it belongs to — the repository, the folder and the
/// file the selection names are all checked again from that row, and the path is the listed file's **own** path (the
/// folder's file, or the source an import sidecar referenced in place), never one assembled from the id here. A pinned
/// commit row answers only through its commit (`revision`, when given, must be that commit); an ordinary row answers for
/// its own folder name, and a pinned commit is never unlocked by naming its folder without the commit. A file that is
/// gone, a row that is gone and a path that does not stay in its folder (or in the sidecar) are `None`.
pub fn listed_model_path(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str) -> Option<PathBuf> {
    listed_model_path_for(root, repo, revision, file, library_id, LibraryPathUse::Launch)
}

#[derive(Clone, Copy)]
enum LibraryPathUse {
    Launch,
    Probe,
}

/// How a first shard that is not the selected library file itself may be proven to hold the same bytes.
/// A hard link is the same file identity. A separate copy must match the import manifest's SHA-256 on both sides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShardCheck {
    /// Read only a valid cached digest; never stream model bytes (preview/probe).
    CachedOnly,
    /// Use a valid cached digest, otherwise hash once in the caller's background task (Prepare).
    CachedOrFresh,
    /// Read the bytes now and do not trust a cached digest (launch).
    Fresh,
}

fn same_file_identity(a: &Path, b: &Path) -> bool {
    a == b || plinth_runtime::filelock::identity_of(a).ok().zip(plinth_runtime::filelock::identity_of(b).ok()).is_some_and(|(x, y)| x == y)
}

fn digest_is(root: &Path, path: &Path, expected: &str, check: ShardCheck) -> bool {
    if !plinth_runtime::digests::is_sha256(expected) {
        return false;
    }
    let lib = plinth_engines::Library::new(root);
    let actual = match check {
        ShardCheck::CachedOnly => plinth_engines::model_digest::known(&lib, path),
        ShardCheck::CachedOrFresh => plinth_engines::model_digest::ensure(&lib, "weights", path, &plinth_engines::NoProgress).ok(),
        ShardCheck::Fresh => {
            let before = plinth_runtime::digests::stat(path);
            plinth_core::hash::sha256_file(path).ok().and_then(|(sha, n)| {
                (before.is_some() && before == plinth_runtime::digests::stat(path) && before.is_some_and(|(size, _)| size == n)).then_some(sha)
            })
        }
    };
    actual.is_some_and(|sha| sha.eq_ignore_ascii_case(expected))
}

/// Two different paths may stand for one part only when they are the same file or hold equivalent
/// bytes. The comparison follows the caller's digest policy; launch (`Fresh`) hashes both files
/// now, never trusting a cached digest.
fn equivalent_file_content(root: &Path, a: &Path, b: &Path, check: ShardCheck) -> bool {
    let (Ok(ma), Ok(mb)) = (std::fs::metadata(a), std::fs::metadata(b)) else { return false };
    if !ma.is_file() || !mb.is_file() || ma.len() != mb.len() { return false; }
    if same_file_identity(a, b) { return true; }
    let lib = plinth_engines::Library::new(root);
    match check {
        ShardCheck::CachedOnly => {
            let (Some(x), Some(y)) = (plinth_engines::model_digest::known(&lib, a), plinth_engines::model_digest::known(&lib, b)) else { return false };
            x.eq_ignore_ascii_case(&y)
        }
        ShardCheck::CachedOrFresh => {
            let (Ok(x), Ok(y)) = (
                plinth_engines::model_digest::ensure(&lib, "weights", a, &plinth_engines::NoProgress),
                plinth_engines::model_digest::ensure(&lib, "weights", b, &plinth_engines::NoProgress),
            ) else { return false };
            x.eq_ignore_ascii_case(&y)
        }
        ShardCheck::Fresh => {
            let (ba, bb) = (plinth_runtime::digests::stat(a), plinth_runtime::digests::stat(b));
            let (Ok((xa, na)), Ok((xb, nb))) = (plinth_core::hash::sha256_file(a), plinth_core::hash::sha256_file(b)) else { return false };
            ba.is_some() && ba == plinth_runtime::digests::stat(a) && ba.is_some_and(|(size, _)| size == na)
                && bb.is_some() && bb == plinth_runtime::digests::stat(b) && bb.is_some_and(|(size, _)| size == nb)
                && na == nb
                && xa.eq_ignore_ascii_case(&xb)
        }
    }
}

/// A referenced later shard can hand the engine an adjacent complete set in the source directory. The library's
/// first shard may be replaced by that directory's first shard only when it is the same file (hard link) or when
/// two independent copies both match the import manifest's SHA-256 for the first shard.
fn first_shard_alias_is_verified(root: &Path, rev_dir: &Path, rel: &str, selected: &Path, candidate: &Path, check: ShardCheck) -> bool {
    if !candidate.is_file() {
        return false;
    }
    let (Ok(selected_meta), Ok(candidate_meta)) = (std::fs::metadata(selected), std::fs::metadata(candidate)) else { return false };
    if !selected_meta.is_file() || !candidate_meta.is_file() || selected_meta.len() != candidate_meta.len() {
        return false;
    }
    if same_file_identity(selected, candidate) {
        return true;
    }
    let Ok(manifest) = plinth_core::manifest::Variant::load(&rev_dir.join(MANIFEST_FILE)) else { return false };
    let Some(entry) = manifest.files.iter().find(|f| f.path == rel) else { return false };
    if entry.size != selected_meta.len() {
        return false;
    }
    digest_is(root, selected, &entry.sha256, check) && digest_is(root, candidate, &entry.sha256, check)
}

/// A later split shard of a source set is accepted only when the import manifest proves its bytes (size and
/// SHA-256). A legacy folder without a manifest can only prove the same file identity for the selected path.
fn later_shard_alias_is_verified(root: &Path, rev_dir: &Path, rel: &str, selected: &Path, candidate: &Path, check: ShardCheck) -> bool {
    if !candidate.is_file() {
        return false;
    }
    let (Ok(selected_meta), Ok(candidate_meta)) = (std::fs::metadata(selected), std::fs::metadata(candidate)) else { return false };
    if !selected_meta.is_file() || !candidate_meta.is_file() || selected_meta.len() != candidate_meta.len() {
        return false;
    }
    let Ok(manifest) = plinth_core::manifest::Variant::load(&rev_dir.join(MANIFEST_FILE)) else {
        return same_file_identity(selected, candidate);
    };
    let Some(entry) = manifest.files.iter().find(|f| f.path == rel) else { return false };
    if entry.size != candidate_meta.len() {
        return false;
    }
    if !digest_is(root, candidate, &entry.sha256, check) {
        return false;
    }
    if candidate != selected && !same_file_identity(selected, candidate) && !digest_is(root, selected, &entry.sha256, check) {
        return false;
    }
    true
}

struct ListedResolution {
    path: PathBuf,
    launch_file: Option<String>,
}

/// Whether a split row must be complete at resolution time, or whether Strata's explicit-PLE opener may
/// prove a missing last piece later. Ordinary callers keep the strict complete-set rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SplitPolicy {
    Strict,
    AllowMissingLast,
}

fn listed_model_path_for(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str, purpose: LibraryPathUse) -> Option<PathBuf> {
    listed_model_path_for_policy(root, repo, revision, file, library_id, purpose, SplitPolicy::Strict)
}

fn listed_model_path_for_policy(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str, purpose: LibraryPathUse, split_policy: SplitPolicy) -> Option<PathBuf> {
    listed_model_resolution_for(root, repo, revision, file, library_id, purpose, ShardCheck::Fresh, split_policy).map(|r| r.path)
}

fn listed_model_path_with_policy(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str, split_policy: SplitPolicy) -> Option<PathBuf> {
    listed_model_path_for_policy(root, repo, revision, file, library_id, LibraryPathUse::Launch, split_policy)
}

fn listed_model_resolution_for(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str, purpose: LibraryPathUse, check: ShardCheck, split_policy: SplitPolicy) -> Option<ListedResolution> {
    let (owner, name, folder, rel) = id_parts(library_id)?;
    let asked_repo = repo.trim().trim_end_matches('/');
    if !format!("{owner}/{name}").eq_ignore_ascii_case(asked_repo) {
        return None;
    }
    // The file the selection names and the file the id names are the same file (a basename names it inside its folder).
    if file.is_empty()
        || (if file.contains('/') { !rel.eq_ignore_ascii_case(file) } else { !rel.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(file)) })
    {
        return None;
    }
    let row_id = format!("{owner}/{name}@{folder}");
    let listed = list(root);
    let row = listed.iter().find(|r| r["id"].as_str() == Some(row_id.as_str()))?;
    let row_repo = row["repo"].as_str()?;
    if !row_repo.eq_ignore_ascii_case(asked_repo) {
        return None;
    }
    let listed_file = row["files"].as_array()?.iter().find(|f| f["id"].as_str() == Some(library_id))?;
    // The normalised identity: the id is exactly what the listing writes for this row's own folder and file.
    if listed_file["name"].as_str() != Some(rel) || *library_id != format!("{row_repo}/{folder}/{rel}") {
        return None;
    }
    if let Some(commit) = row["revision"].as_str() {
        // A pinned commit's row: only the commit answers, and only when the caller names it. A folder name is never a
        // commit, and the file is the one `find_pinned_model_path` validates in that commit.
        if !revision.is_some_and(|want| want.eq_ignore_ascii_case(commit)) {
            return None;
        }
        let path = find_pinned_model_path(root, row_repo, commit, rel)?;
        return model_id_of(root, &path).filter(|actual| actual.eq_ignore_ascii_case(library_id)).map(|_| ListedResolution { path, launch_file: Some(rel.to_string()) });
    }
    // An ordinary row (a download folder named `main`/`v2`/..., an import's `imported`): a revision given here is the
    // row's own folder name (what the parameters page passes to its probe); it is not a remote revision and cannot name
    // another folder.
    if revision.is_some_and(|want| !want.eq_ignore_ascii_case(folder)) {
        return None;
    }
    let dir_raw = Path::new(row["path"].as_str()?);
    let models = root.join("models").canonicalize().ok()?;
    let dir = dir_raw.canonicalize().ok()?;
    if !dir.starts_with(&models) {
        return None;
    }
    // The listing's own file, read again now: a file deleted beside the cached index is refused rather than answered.
    // The path is the folder's own (`row["path"]` plus the listed file), not a canonicalised spelling, so the answer is
    // the same path a listing and a start name.
    let have = folder_files(dir_raw);
    let listed = have.iter().find(|f| f.path == rel)?;
    let absolute = listed.absolute.clone();
    let real = absolute.canonicalize().ok()?;
    if !real.is_file() {
        return None;
    }
    if !real.starts_with(&dir) {
        // A file an import referenced in place stays on its own volume: only the sidecar names bytes outside the model
        // folder, so a path that did not come from it is refused (the folder's boundary is not widened by an id).
        let side = plinth_runtime::library::import_sidecar(dir_raw)?;
        if !side.referenced.iter().any(|r| r.path == rel && r.absolute == absolute) {
            return None;
        }
    }
    let prepared = prepared_file(absolute, &have)?;
    match purpose {
        // Check the main file a companion redirected to, not only the companion itself.
        LibraryPathUse::Launch => {
            let first = have.iter().find(|f| f.absolute == prepared)?;
            let path = coherent_mixed_split(root, dir_raw, first, &have, check, split_policy)?;
            Some(ListedResolution { path, launch_file: Some(first.path.clone()) })
        }
        // The selected first shard (or redirected main) contains the header even when
        // the complete split cannot be handed to an engine as an adjacent set.
        LibraryPathUse::Probe => Some(ListedResolution { path: prepared, launch_file: None }),
    }
}

/// Resolve the exact listed row id for Prepare, keeping the selected logical file and its launch identity even
/// when the byte-identical source alias is outside the library folder.
pub(super) fn resolve_listed_model_file(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str, check: ShardCheck) -> Option<ResolvedModelFile> {
    resolve_listed_model_file_with_policy(root, repo, revision, file, library_id, check, SplitPolicy::Strict)
}

/// The engine's actionable `ShardMissing` error for an exact listed row whose split cannot resolve.
/// Used after strict resolution fails so an ordinary missing or ambiguous piece names its expected
/// count, missing file and renamed candidates instead of a generic "files needed" refusal.
pub(super) fn listed_split_missing(root: &Path, repo: &str, file: &str, library_id: &str) -> Option<plinth_engines::Error> {
    let path = listed_model_resolution_for(root, repo, None, file, library_id, LibraryPathUse::Probe, ShardCheck::CachedOnly, SplitPolicy::Strict)?.path;
    match plinth_engines::ModelFiles::from_gguf(&path) {
        Err(e @ plinth_engines::Error::ShardMissing { .. }) => Some(e),
        _ => None,
    }
}

/// Prepare's Strata route may resolve a mixed row with only the last split piece absent so the explicit
/// PLE table can be proven against the present shards by the PLE-aware opener.
pub(super) fn resolve_listed_model_file_allowing_missing_last(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str, check: ShardCheck) -> Option<ResolvedModelFile> {
    resolve_listed_model_file_with_policy(root, repo, revision, file, library_id, check, SplitPolicy::AllowMissingLast)
}

/// The model path an exact library row means for the PLE settings validator: the row's own file, or the verified
/// mixed-split source alias where the adjacent present shards actually live. The row id is the source of truth.
pub(super) fn resolved_ple_model_path(root: &Path, library_id: &str) -> Option<PathBuf> {
    let (owner, name, folder, rel) = id_parts(library_id)?;
    let repo = format!("{owner}/{name}");
    resolve_listed_model_file_allowing_missing_last(root, &repo, Some(folder), &rel, library_id, ShardCheck::CachedOrFresh).map(|choice| choice.path)
}

fn resolve_listed_model_file_with_policy(root: &Path, repo: &str, revision: Option<&str>, file: &str, library_id: &str, check: ShardCheck, split_policy: SplitPolicy) -> Option<ResolvedModelFile> {
    let listed = listed_model_resolution_for(root, repo, revision, file, library_id, LibraryPathUse::Launch, check, split_policy)?;
    let (_owner, _name, folder, rel) = id_parts(library_id)?;
    Some(ResolvedModelFile {
        path: listed.path,
        revision: folder.to_string(),
        file: rel.to_string(),
        launch_file: listed.launch_file,
    })
}

/// Resolve a split inside the selected row, never another revision. Physical aliases count only
/// if they name the same file as that row's entry or (for the first shard) both copies match the
/// import manifest's SHA-256; a same-size replacement is never accepted.
fn coherent_mixed_split(root: &Path, rev_dir: &Path, first: &FolderFile, files: &[FolderFile], check: ShardCheck, split_policy: SplitPolicy) -> Option<PathBuf> {
    use plinth_core::shard::parse_shard_name;
    let shard = match parse_shard_name(&first.path) {
        Some(shard) if shard.index == 1 && shard.total > 1 => shard,
        _ => return Some(first.absolute.clone()),
    };
    let parts = split_parts(files, &shard)?;
    let first_entry = parts.get(&1)?;
    if first_entry.path != first.path || first_entry.absolute != first.absolute {
        // The selected row's first shard is a downloader-renamed duplicate beside the plain-named
        // canonical part the engine will open (plain name wins). Accept that unique, explicit
        // same-directory mapping only when the selected copy is renamed with the same split core
        // and the two files hold equivalent bytes. No other path, near name, backup or sibling
        // directory is ever considered.
        let selected = parse_shard_name(&first.path)?;
        let chosen = parse_shard_name(&first_entry.path)?;
        let same_shard = selected.renamed
            && !chosen.renamed
            && selected.base == shard.base
            && chosen.base == shard.base
            && selected.index == 1
            && chosen.index == 1
            && selected.total == shard.total
            && chosen.total == shard.total
            && selected.expected == chosen.expected;
        let same_dir = first.absolute.parent().zip(first_entry.absolute.parent()).is_some_and(|(a, b)| a == b);
        if !same_shard || !same_dir || !equivalent_file_content(root, &first.absolute, &first_entry.absolute, check) {
            return None;
        }
    }
    let first_dir = first.absolute.parent()?;
    // `shard.base` is parsed from the row-relative path (for example `Q4_K_M/model`), which keeps
    // same-named sibling folders apart while grouping the row. The physical lookup inside one
    // directory needs only the file's own shard base (`model`), never the subfolder twice.
    let physical_base = physical_shard_base(&first.absolute)?;
    let allow_missing_last = split_policy == SplitPolicy::AllowMissingLast;
    let mixed = parts.values().any(|f| f.absolute.parent() != Some(first_dir));
    if !mixed {
        // Same-directory sets are already the engine's own files: verify that every part is physically
        // pair-able (with the #335 extension case rule) and refuse incomplete sets instead of returning
        // the first shard as ready. No manifest digest stream is needed when the paired file is the
        // selected file itself.
        let mut first_path = None;
        for index in 1..=shard.total {
            if let Some(p) = parts.get(&index) {
                let actual = split_part_file(first_dir, &physical_base, index, shard.total)?;
                if !same_file_identity(&p.absolute, &actual) {
                    let ok = if index == 1 {
                        first_shard_alias_is_verified(root, rev_dir, &p.path, &p.absolute, &actual, check)
                    } else {
                        later_shard_alias_is_verified(root, rev_dir, &p.path, &p.absolute, &actual, check)
                    };
                    if !ok { return None; }
                }
                if index == 1 { first_path = Some(actual); }
            } else if allow_missing_last && index == shard.total {
                if split_part_exists(first_dir, &physical_base, index, shard.total) { return None; }
            } else {
                return None;
            }
        }
        return first_path;
    }
    if split_policy == SplitPolicy::Strict && parts.len() != shard.total as usize { return None; }
    let mut dirs: Vec<&Path> = Vec::new();
    for dir in std::iter::once(first_dir).chain(parts.values().filter_map(|p| p.absolute.parent())) {
        if !dirs.contains(&dir) { dirs.push(dir); }
    }
    dirs.into_iter().find_map(|dir| split_coherent_in_dir(root, rev_dir, dir, &shard, &physical_base, &parts, check, allow_missing_last))
}

/// Collect the row's matching split entries by part number the way the engine pairs them: the exact
/// lowercase plain expected name wins over everything; otherwise a single unrenamed `.gguf` extension
/// case variant with the exact same full stem wins over renamed copies; otherwise exactly one
/// downloader-renamed copy is accepted. Several extension variants, or several renamed copies with no
/// plain/extension name, remain ambiguous and are refused. This mirrors [`plinth_engines::split_shard_in`].
fn split_parts<'a>(files: &'a [FolderFile], shard: &plinth_core::shard::ShardName) -> Option<std::collections::BTreeMap<u32, &'a FolderFile>> {
    use plinth_core::shard::parse_shard_name;
    struct Group<'a> {
        plain: Option<&'a FolderFile>,
        ext: Vec<&'a FolderFile>,
        renamed: Vec<&'a FolderFile>,
    }
    let mut groups: std::collections::BTreeMap<u32, Group<'a>> = std::collections::BTreeMap::new();
    for f in files {
        let Some(other) = parse_shard_name(&f.path) else { continue };
        if other.base != shard.base || other.total != shard.total { continue; }
        let expected = format!("{}-{:05}-of-{:05}.gguf", shard.base, other.index, shard.total);
        let group = groups.entry(other.index).or_insert_with(|| Group { plain: None, ext: Vec::new(), renamed: Vec::new() });
        if other.renamed {
            group.renamed.push(f);
        } else if f.path == expected {
            group.plain = Some(f);
        } else if plinth_engines::extension_case_variant(&f.path, &expected) {
            group.ext.push(f);
        }
    }
    let mut parts: std::collections::BTreeMap<u32, &'a FolderFile> = std::collections::BTreeMap::new();
    for (index, group) in groups {
        let chosen = if let Some(p) = group.plain {
            p
        } else if group.ext.len() == 1 {
            group.ext[0]
        } else if group.ext.len() > 1 {
            return None;
        } else if group.renamed.len() == 1 {
            group.renamed[0]
        } else {
            return None;
        };
        parts.insert(index, chosen);
    }
    Some(parts)
}

/// The physical file-name shard base used for directory-local pairing (`Q4_K_M/m` -> `m`), while the
/// row-relative path stays the listing identity and preserves same-named sibling directory boundaries.
fn physical_shard_base(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    plinth_core::shard::parse_shard_name(name).map(|s| s.base)
}

/// The file the engine's split opener will actually pair for one part in `dir`: the plain expected name
/// wins; otherwise one unrenamed `.gguf` extension case variant with the exact same stem (#335), then
/// exactly one downloader-renamed copy. None when absent or ambiguous. Uses the same unified resolver
/// as `ModelFiles::from_gguf` so approval, verification and the engine never cross case variants.
fn split_part_file(dir: &Path, base: &str, index: u32, total: u32) -> Option<PathBuf> {
    plinth_engines::split_shard_in(dir, base, index, total).ok().flatten()
}

/// Whether a part exists physically in `dir` under its plain name, any unrenamed extension case
/// variant (#335), or any downloader-renamed name. Used when the caller allows the last piece to be
/// absent: an unlisted physical piece must never reach `ModelFiles::from_gguf`. An ambiguous set of
/// physical candidates also counts as present so it blocks the missing-last path.
pub(super) fn split_part_exists(dir: &Path, base: &str, index: u32, total: u32) -> bool {
    !matches!(plinth_engines::split_shard_in(dir, base, index, total), Ok(None))
}

/// Verify one coherent directory for the present parts, using the exact files the engine will pair.
/// Only the last part may be absent, and only when the caller allows Strata's explicit-PLE proof.
fn split_coherent_in_dir(
    root: &Path,
    rev_dir: &Path,
    dir: &Path,
    shard: &plinth_core::shard::ShardName,
    physical_base: &str,
    parts: &std::collections::BTreeMap<u32, &FolderFile>,
    check: ShardCheck,
    allow_missing_last: bool,
) -> Option<PathBuf> {
    let mut first_path = None;
    let mut present = 0usize;
    for index in 1..=shard.total {
        if let Some(p) = parts.get(&index) {
            let actual = split_part_file(dir, physical_base, index, shard.total)?;
            let ok = if index == 1 {
                first_shard_alias_is_verified(root, rev_dir, &p.path, &p.absolute, &actual, check)
            } else {
                later_shard_alias_is_verified(root, rev_dir, &p.path, &p.absolute, &actual, check)
            };
            if !ok { return None; }
            if index == 1 { first_path = Some(actual); }
            present += 1;
        } else if allow_missing_last && index == shard.total {
            // Strata's explicit-PLE proof only applies when the last piece is really absent. If a physical
            // final shard is present (listed or not), the strict opener would pair it without this row's proof.
            if split_part_exists(dir, physical_base, index, shard.total) { return None; }
        } else {
            return None;
        }
    }
    if present == 0 { return None; }
    first_path
}

/// Keep a split set together when the same first shard has a library link but a later sibling still lives
/// in the import source. A same-size file is not evidence that it is the selected file.
fn mixed_import_first_shard(root: &Path, dir: &Path, files: &[FolderFile], first: &FolderFile, check: ShardCheck) -> Option<PathBuf> {
    use plinth_core::shard::parse_shard_name;
    let part = parse_shard_name(&first.path)?;
    if part.index != 1 || part.total <= 1 || !first.absolute.starts_with(dir) {
        return None;
    }
    let physical_base = physical_shard_base(&first.absolute)?;
    let parts = split_parts(files, &part)?;
    let first_entry = parts.get(&1)?;
    if first_entry.path != first.path || first_entry.absolute != first.absolute {
        return None;
    }
    let external: Vec<&FolderFile> = parts.iter()
        .filter_map(|(index, f)| (*index != 1 && !f.absolute.starts_with(dir)).then_some(*f))
        .collect();
    let sibling = *external.first()?;
    let parent = sibling.absolute.parent()?;
    if external.iter().any(|other| other.absolute.parent() != Some(parent)) {
        return None;
    }
    split_coherent_in_dir(root, dir, parent, &part, &physical_base, &parts, check, true)
}

/// One folder name of the library layout (`models/<owner>/<repo>/<revision>/`): a plain component and nothing else, so a
/// name can never lead a lookup out of the folder it belongs to. What that rules out is what this platform's path rules
/// make a way out: a separator, a drive prefix, `.` or `..`. A character that is an ordinary part of a folder name here
/// (a colon or a backslash on Linux) is still one plain name there.
fn one_folder(name: &str) -> bool {
    !name.is_empty()
        && !name.chars().any(std::path::is_separator)
        && !matches!(name, "." | "..")
        && Path::new(name).components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// The revision a folder under `models/<owner>/<repo>/` answers for — the same identity [`list`] gives its row: a
/// native pack's folder is named `<commit>-<key>` and answers for that commit, every other folder for its own name.
fn revision_of(dir: &Path) -> Option<String> {
    let name = dir.file_name()?.to_str()?;
    Some(native_hub_commit(dir).unwrap_or(name).to_owned())
}

/// The one weights file a native pack's own manifest names, when that path stays inside the pack's folder.
fn native_hub_weights(dir: &Path) -> Option<String> {
    let variant = native_hub_manifest(dir)?;
    let file = variant.files.iter().find(|f| f.role == plinth_core::manifest::Role::Weights)?.path.clone();
    let path = Path::new(&file);
    (!file.is_empty() && !file.contains(['\\', ':']) && path.components().all(|c| matches!(c, std::path::Component::Normal(_)))).then_some(file)
}

/// [`find_model_path`] for one revision folder: `revision` names the revision the answer must come from, as the library
/// row states it (the id of a library file is `owner/repo/<revision>/<file>`). It is matched against the revision each
/// folder really answers for — a native pack's folder is `<commit>-<key>` and answers for that commit, any other folder
/// for its own name — and only exactly: a revision that is not here is `None`, never another revision's folder (an old
/// version still on disk) and never silently `main` (issue #279). A repo, revision or file that is not one name inside
/// this library is refused before anything is read.
pub fn find_model_path_at(root: &Path, repo: &str, revision: Option<&str>, file: &str) -> Option<PathBuf> {
    find_model_path_at_with(root, repo, revision, file, ShardCheck::CachedOnly)
}

pub(super) fn find_model_path_at_with(root: &Path, repo: &str, revision: Option<&str>, file: &str, check: ShardCheck) -> Option<PathBuf> {
    resolve_model_file_with(root, repo, revision, file, false, check).map(|choice| choice.path)
}

pub(super) struct ResolvedModelFile {
    pub(super) path: PathBuf,
    pub(super) revision: String,
    pub(super) file: String,
    launch_file: Option<String>,
}

impl ResolvedModelFile {
    /// Keep the actual model and its library id together. Never infer a different row from a referenced path.
    pub(super) fn launch_target(&self, repo: &str) -> Option<(&str, String)> {
        let file = self.launch_file.as_deref()?;
        Some((file, format!("{repo}/{}/{file}", self.revision)))
    }
}

/// Preserve the selected logical folder and relative file name even when the physical bytes are referenced in place.
pub(super) fn resolve_model_file(root: &Path, repo: &str, revision: Option<&str>, file: &str, exact_file: bool) -> Option<ResolvedModelFile> {
    resolve_model_file_with(root, repo, revision, file, exact_file, ShardCheck::CachedOrFresh)
}

/// Resolve Prepare's local selection when an explicit file name was given without a row id.
/// Only that exact listed file answers (its relative path, or its basename when unique inside the
/// row, case-insensitively as the rest of the locale matching does); a missing or ambiguous name is
/// refused here and never substring-matched to a near quantization, another path or a backup.
pub(super) fn resolve_named_local_file(root: &Path, repo: &str, file: &str) -> Option<ResolvedModelFile> {
    if file.trim().is_empty() {
        return None;
    }
    // Library listing paths use `/`; accept a saved Windows separator spelling for the same listed file.
    let file = file.replace('\\', "/");
    resolve_model_file_inner(root, repo, None, &file, false, true, ShardCheck::CachedOrFresh)
}

pub(super) fn resolve_model_file_with(root: &Path, repo: &str, revision: Option<&str>, file: &str, exact_file: bool, check: ShardCheck) -> Option<ResolvedModelFile> {
    resolve_model_file_inner(root, repo, revision, file, exact_file, false, check)
}

fn resolve_model_file_inner(root: &Path, repo: &str, revision: Option<&str>, file: &str, exact_file: bool, exact_named: bool, check: ShardCheck) -> Option<ResolvedModelFile> {
    let (owner, name) = repo.split_once('/')?;
    if !one_folder(owner) || !one_folder(name) {
        return None;
    }
    let dir = root.join("models").join(owner).join(name);
    let mut best: Option<ResolvedModelFile> = None;
    // The revision the caller named, if any. It is matched again against each folder's own identity below, so the
    // option alone never decides that a commit-tagged folder may answer: an empty or escaped name is refused here
    // and a folder that does not answer for it is not allowed to hand out a file.
    let asked = revision.filter(|want| one_folder(want));
    if (revision.is_some() || exact_file) && asked.is_none() {
        return None;
    }
    let mut revisions: Vec<_> = std::fs::read_dir(&dir).ok()?.flatten().filter(|e| e.path().is_dir()).collect();
    if let Some(want) = asked {
        // Exactly the folders that answer for this revision, by the identity the library listing gives their row. The
        // folder named exactly wins over a native pack that answers for the same commit, so a pinned GGUF download is
        // never shadowed by a pack folder beside it.
        revisions.retain(|e| revision_of(&e.path()).is_some_and(|id| id.eq_ignore_ascii_case(want)));
        if revisions.is_empty() {
            return None;
        }
        revisions.sort_by_key(|e| !e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(want)));
    } else {
        // Keep ordinary Hub selections on main when several unpinned revisions have the same name. Among the rest, use
        // the same order as [`list`]: the most recently modified folder first (the listing sorts by `added_ms`, newest
        // first), with the stable scan order for equal timestamps. The UI's identityless selection follows this too.
        let added_ms = |path: &Path| {
            std::fs::metadata(path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis())
                .unwrap_or(0)
        };
        revisions.sort_by_key(|rev| (rev.file_name().to_str() != Some("main"), std::cmp::Reverse(added_ms(&rev.path()))));
    }
    for rev in revisions {
        let rev_dir = rev.path();
        if exact_file && rev_dir.file_name().and_then(|name| name.to_str()) != asked {
            continue;
        }
        if let Some(commit) = native_hub_commit(&rev_dir) {
            // A native pack answers only through the canonical path its own manifest names: `ready_path` rebuilds the
            // folder from (commit, file) and takes the file from that manifest, so a pack of another commit or another
            // file can never answer for this ask. With no file named, the row's own weights file is the answer.
            if !file.is_empty() {
                if let Some(p) = super::native_hub::ready_path(root, repo, commit, file) { return Some(ResolvedModelFile { path: p, revision: commit.into(), file: file.into(), launch_file: None }); }
            } else if let Some(weights) = native_hub_weights(&rev_dir) {
                return Some(ResolvedModelFile { path: rev_dir.join(&weights), revision: commit.into(), file: weights, launch_file: None });
            }
            continue;
        }
        // A file the import referenced in place (another volume) is not in the folder: its absolute path is the model.
        let mut files = folder_files(&rev_dir);
        let original_paths: Vec<_> = files.iter().map(|first| mixed_import_first_shard(root, &rev_dir, &files, first, check)).collect();
        for (file, original) in files.iter_mut().zip(original_paths) {
            if let Some(original) = original {
                file.absolute = original;
            }
        }
        let pinned = rev_dir.file_name().and_then(|name| name.to_str()).is_some_and(plinth_hub::probe::is_commit);
        // The folder's own identity, not the caller's option: a commit-tagged GGUF is never a revisionless answer
        // (0.1.9's rule), and only an ask that names exactly this folder's revision may read it — the row's own
        // revision is the ask of the models page and the parameters editor (issues #279 and #283).
        let answers_asked = asked.is_some_and(|want| revision_of(&rev_dir).is_some_and(|id| id.eq_ignore_ascii_case(want)));
        let candidates: Vec<&FolderFile> = files.iter().filter(|f| {
            pack_engine(&f.path).is_some() || ((!pinned || answers_asked) && f.path.to_ascii_lowercase().ends_with(".gguf"))
        }).collect();
        let fl = file.to_ascii_lowercase();
        let exact_pack = pack_engine(file).is_some();
        // A name that was given expects the file it names: a folder's first model is never silently substituted for it
        // (issue #291), in a pinned revision and in an unpinned one alike — a moved-away or renamed file must be
        // refused, not turned into the quantisation that happens to be beside it. An empty name is the models page's
        // ask (the file is omitted), and that keeps the ordinary fuzzy pick below.
        let exact_ask = !file.is_empty();
        let Some(identity) = revision_of(&rev_dir) else { continue };
        let selected = |f: &FolderFile| -> Option<ResolvedModelFile> {
            let path = prepared_file(f.absolute.clone(), &files)?;
            let launch_file = if path == f.absolute {
                Some(f.path.clone())
            } else {
                // Match the redirected main weights in this exact folder, including imported references.
                let mut matching = candidates.iter().filter(|entry| entry.absolute == path);
                let selected = matching.next();
                selected.filter(|_| matching.next().is_none()).map(|entry| entry.path.clone())
            };
            Some(ResolvedModelFile { path, revision: identity.clone(), file: f.path.clone(), launch_file })
        };
        if exact_named {
            let exact: Vec<&FolderFile> = candidates
                .iter()
                .copied()
                .filter(|f| {
                    if file.contains('/') {
                        f.path.eq_ignore_ascii_case(file)
                    } else {
                        f.path.eq_ignore_ascii_case(file)
                            || f.path.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(file))
                    }
                })
                .collect();
            if exact.len() > 1 {
                return None;
            }
            if let Some(f) = exact.first() {
                return selected(f);
            }
            continue;
        }
        if exact_file {
            if let Some(f) = candidates.iter().find(|f| f.path == file) { return selected(f); }
            continue;
        }
        let pick = candidates
            .iter()
            // an exact selection may name a companion (an old saved `MTP/...strata`): `prepared_file` hands the main file
            // (or refuses a native companion that has no eligible listed main)
            .find(|f| f.path.eq_ignore_ascii_case(file) || (!file.contains('/') && f.path.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case(file))))
            .or_else(|| {
                // A saved variant id (`UD-Q4_K_XL/Qwen4-...-UD-Q4_K_XL`, from an offline catalog card
                // before the UI resolved it to a real name) names the variant's first shard (issue #76).
                if exact_pack { return None; }
                let base = file.rsplit('/').next().unwrap_or(file);
                let stem = base.strip_suffix(".gguf").or_else(|| base.strip_suffix(".GGUF")).unwrap_or(base);
                let variant_id = stem.rsplit_once('-').map(|(pre, tail)| {
                    if tail.len() == 5 && tail.bytes().all(|b| b.is_ascii_digit()) {
                        pre.rsplit_once('-').map(|(p2, _)| p2.to_string())
                    } else { None }
                }).flatten().unwrap_or_else(|| stem.to_string());
                candidates.iter()
                    .filter(|f| pack_engine(&f.path).is_none() && !plinth_runtime::gguf_peek::is_companion(&f.absolute))
                    .filter(|f| {
                        let pfx = if stem.len() > variant_id.len() { stem } else { &variant_id[..] };
                        f.path.to_ascii_lowercase().contains(&pfx.to_ascii_lowercase())
                    })
                    .min_by_key(|f| f.path.to_ascii_lowercase())
            })
            .or_else(|| if fl.is_empty() || exact_pack { None } else { candidates.iter().find(|f| pack_engine(&f.path).is_none() && f.path.to_ascii_lowercase().contains(&fl) && !plinth_runtime::gguf_peek::is_companion(&f.absolute)) });
        if let Some(p) = pick {
            return selected(p);
        }
        if best.is_none() && !exact_pack && !exact_ask {
            best = candidates.iter().find(|f| (fl.is_empty() || pack_engine(&f.path).is_none()) && !plinth_runtime::gguf_peek::is_companion(&f.absolute) && !is_ninfer_override_table(&f.path) && (f.path.contains("00001-of-") || !f.path.contains("-of-"))).and_then(|f| selected(f));
        }
    }
    best
}

#[cfg(test)]
#[test]
fn preparation_reopens_only_the_approved_unpinned_gguf_row() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = "sc117/demo";
    let rows = root.join("models").join(repo);
    let relative = "a/demo.gguf";
    let commit = "0123456789abcdef0123456789abcdef01234567";
    for (folder, file) in [("main", relative), ("main", "b/demo.gguf"), ("other", relative), ("imported", "flat.gguf"), (commit, relative)] {
        let path = rows.join(folder).join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"ordinary fixture").unwrap();
    }
    let chosen = resolve_model_file(root, repo, None, relative, false).unwrap();
    assert_eq!((&*chosen.revision, &*chosen.file), ("main", relative));
    assert_eq!(chosen.path, rows.join("main").join(relative));
    assert!(find_model_path_at(root, repo, Some("imported"), "demo.gguf").is_none());
    let reopen = || resolve_model_file(root, repo, Some(&chosen.revision), &chosen.file, true).map(|choice| choice.path);
    assert_eq!(reopen(), Some(chosen.path.clone()));
    assert_eq!(find_model_path_at(root, repo, Some(commit), relative), Some(rows.join(commit).join(relative)));
    assert_eq!(resolve_model_file(root, repo, None, "flat.gguf", false).unwrap().revision, "imported");
    std::fs::remove_file(chosen.path.clone()).unwrap();
    assert!(reopen().is_none());
}

#[cfg(test)]
#[test]
fn preparation_launch_uses_the_redirected_main_gguf_identity() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let repo = "local/demo";
    let relative = "nested/demo-Q4.gguf";
    let companion = "nested/mmproj-F16.gguf";
    let model = root.join("models").join(repo).join("imported");
    std::fs::create_dir_all(model.join("nested")).unwrap();
    std::fs::write(model.join(relative), b"ordinary main fixture").unwrap();
    std::fs::write(model.join(companion), b"ordinary vision companion fixture").unwrap();

    let selection = resolve_model_file(root, repo, None, companion, false).unwrap();
    assert_eq!(selection.file, companion);
    let confirmed = resolve_model_file(root, repo, Some(&selection.revision), &selection.file, true).unwrap();
    assert_eq!(confirmed.path, model.join(relative));
    let (file, id) = confirmed.launch_target(repo).unwrap();
    assert_eq!(file, relative);
    assert_eq!(id, format!("{repo}/imported/{relative}"));
    assert_eq!(resolve_choice(root, repo, None, companion, Some(&id)).1, None);
    assert_eq!(resolve_choice(root, repo, None, file, Some(&id)).1, Some(confirmed.path.clone()));
    let ui = serde_json::json!({"presets": {(repo): {(file): {"ctx": 8192}, (companion): {"ctx": 2048}}}});
    assert_eq!(super::settings::preset_for(&ui, repo, file)["ctx"], 8192);
    std::fs::remove_file(&confirmed.path).unwrap();
    assert_eq!(resolve_choice(root, repo, None, file, Some(&id)).1, None);
}

/// Use the same commit identity as the library listing, including native pack directories.
pub(super) fn loaded_revision(root: &Path, path: &Path) -> Option<String> {
    let dir = path.strip_prefix(root.join("models")).ok()?.components().nth(2)?;
    let name = dir.as_os_str().to_str()?;
    let commit = native_hub_commit(Path::new(name)).unwrap_or(name);
    plinth_hub::probe::is_commit(commit).then(|| commit.to_owned())
}

#[test]
fn loaded_revision_tracks_the_actual_file() {
    let root = Path::new("library");
    let base = root.join("models/org/repo");
    let rev = "a".repeat(40);
    for folder in [rev.clone(), format!("{rev}-0123456789abcdef")] {
        assert_eq!(loaded_revision(root, &base.join(folder).join("sub/m.gguf")), Some(rev.clone()));
    }
    assert_eq!(loaded_revision(root, &base.join("imported/m.gguf")), None);
    assert_eq!(loaded_revision(root, Path::new("outside/m.gguf")), None);
}

/// Look up a file from an explicit Hub selection inside its commit, by the exact relative path.
pub(super) fn find_pinned_model_path(root: &Path, repo: &str, revision: &str, file: &str) -> Option<PathBuf> {
    use std::path::Component;

    if pack_engine(file).is_some() {
        return super::native_hub::ready_path(root, repo, revision, file);
    }
    let (owner, name) = repo.split_once('/')?;
    let path = Path::new(file);
    if !plinth_hub::probe::is_commit(revision)
        || [owner, name].iter().any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(['/', '\\', ':']))
        || file.contains(['\\', ':']) || !path.components().all(|c| matches!(c, Component::Normal(_)))
        || !path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
        || path.file_name().and_then(|base| base.to_str()).is_some_and(|n| plinth_engines::vision::is_mmproj_file(n))
    {
        return None;
    }
    let model = root.join("models").join(owner).join(name).join(revision).join(path);
    if plinth_runtime::gguf_peek::is_companion(&model) {
        return None;
    }
    model.is_file().then_some(model)
}

fn same_volume(a: &Path, b: &Path) -> bool {
    let l = |p: &Path| p.to_string_lossy().chars().next().map(|c| c.to_ascii_uppercase());
    l(a).is_some() && l(a) == l(b)
}

/// `owner/name` from the last two folder names, when the folder is laid out like a Hugging Face repo.
fn guess_from_path(p: &Path) -> Option<String> {
    let name = p.file_name()?.to_str()?.to_string();
    let owner = p.parent()?.file_name()?.to_str()?.to_string();
    if owner.is_empty() || owner.contains(' ') || name.contains(' ') {
        return None;
    }
    Some(format!("{owner}/{name}"))
}

/// What a folder holds, before anything is imported: one entry per nearest folder that holds weights (issue #39).
/// Every candidate starts ticked; the screen sends the ones the person kept in `only`.
fn strip_preview_only_fields(preview: &mut [Value]) {
    for entry in preview {
        if let Some(object) = entry.as_object_mut() {
            object.remove("not_listed_shard_parts");
        }
    }
}

fn candidates_json(candidates: &[plinth_runtime::ImportCandidate]) -> Vec<Value> {
    candidates
        .iter()
        .map(|c| {
            let mut v = json!({
                "id": c.id, "rel": c.rel, "folder": c.folder, "format": c.format.as_str(), "family": c.family,
                "file_count": c.file_count, "bytes": c.bytes, "size_gb": gb(c.bytes),
                // What a native Strata package still lacks (issues #75, #94): the import goes ahead, the warning names the
                // files and the folder they belong in.
                "warnings": c.warnings.iter().map(|w| w.to_json()).collect::<Vec<_>>(),
            });
            if let Some(parts) = &c.not_listed_shard_parts {
                v["not_listed_shard_parts"] = json!({
                    "total": parts.total,
                    "not_listed_parts": parts.not_listed_parts,
                });
            }
            v
        })
        .collect()
}

/// Candidate preview rows plus each candidate's own relative files and their listed role
/// (`model`, `mmproj`, `draft`, `ple`), without exposing any absolute filesystem path.
pub(super) fn candidates_json_at(candidates: &[plinth_runtime::ImportCandidate], src: &Path) -> Vec<Value> {
    let mut out = candidates_json(candidates);
    for (i, candidate) in candidates.iter().enumerate() {
        let dir = if candidate.rel.is_empty() {
            src.to_path_buf()
        } else {
            src.join(candidate.rel.replace('/', std::path::MAIN_SEPARATOR_STR))
        };
        let files = candidate
            .files
            .iter()
            .map(|rel| {
                let abs = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
                json!({
                    "name": rel,
                    "kind": import_file_kind(&abs),
                    "bindable": shared_bindings::is_shared_bindable_file(rel),
                    "size_gb": gb(std::fs::metadata(&abs).map(|m| m.len()).unwrap_or(0)),
                })
            })
            .collect::<Vec<_>>();
        out[i]["files"] = json!(files);
    }
    out
}

#[derive(Clone, Copy)]
enum ImportWeight<'a> {
    File(&'a str),
    Split(&'a str, u32),
}

impl ImportWeight<'_> {
    fn same_group(self, other: Self) -> bool {
        match (self, other) {
            (Self::File(a), Self::File(b)) => a == b,
            (Self::Split(a, n), Self::Split(b, m)) => n == m && a.eq_ignore_ascii_case(b),
            _ => false,
        }
    }
}

fn import_weight(path: &str) -> Option<ImportWeight<'_>> {
    use plinth_runtime::library::{guess_role, is_weight_file, shard_of, ModelFormat};
    // Safetensors files may share a single checkpoint. The scan already identifies
    // separate model folders; do not count individual safetensors files.
    if !is_weight_file(path)
        || ModelFormat::of(path) == Some(ModelFormat::Safetensors)
        || guess_role(path) == plinth_core::manifest::Role::Lora
    {
        return None;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    Some(match shard_of(name) {
        Some((_, total, base)) => ImportWeight::Split(base, total),
        None => ImportWeight::File(path),
    })
}

/// A preview hint, not a new definition of an importable model. Inspect only the
/// bounded scan's names; do not read weights or assign companions to a file.
fn import_folder_hint(candidates: &[plinth_runtime::ImportCandidate]) -> Option<&'static str> {
    let mut common_split: Option<ImportWeight<'_>> = None;
    let mut one_split = true;
    for candidate in candidates {
        let mut weights = candidate.files.iter().filter_map(|path| import_weight(path));
        match weights.next() {
            Some(weight) if weights.any(|other| !weight.same_group(other)) => return Some("mixed_weights"),
            Some(weight @ ImportWeight::Split(..)) => {
                one_split &= common_split.is_none_or(|group| group.same_group(weight));
                common_split = Some(weight);
            }
            _ => one_split = false,
        }
    }
    // Be cautious when several folders show the same split shard naming.
    (candidates.len() > 1 && !one_split).then_some("multiple_folders")
}

/// The folders Plinth itself imported from: each import's recorded source folder. They are the one place outside the
/// library that Plinth opens for a person, for the prepare page's "open the model folder" action (issues #75, #94): the
/// tokenizer folder and the PLE table belong in the package there.
pub fn import_source_folders(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let models = root.join("models");
    let Ok(owners) = std::fs::read_dir(&models) else { return out };
    for o in owners.flatten().filter(|e| e.path().is_dir()) {
        let Ok(repos) = std::fs::read_dir(o.path()) else { continue };
        for r in repos.flatten().filter(|e| e.path().is_dir()) {
            let Ok(revs) = std::fs::read_dir(r.path()) else { continue };
            for rev in revs.flatten().filter(|e| e.path().is_dir()) {
                if let Some(side) = plinth_runtime::library::import_sidecar(&rev.path()) {
                    out.push(side.source_folder);
                }
            }
        }
    }
    out
}

/// Cap on direct top-level entries inspected for the optional preview count signal.
const PREVIEW_TOP_LEVEL_ENTRY_LIMIT: usize = 64;
/// Small metadata byte caps for the exact expected local import record next to the selected
/// folder (`imported/plinth.manifest.json` and optional `imported/plinth.import.json`).
/// A file over either cap is rejected from metadata before being opened/read; the observation
/// falls back to unknown/over_limit.
const PREVIEW_REGISTRATION_METADATA_FILE_LIMIT: u64 = 32 * 1024;
const PREVIEW_REGISTRATION_METADATA_TOTAL_LIMIT: u64 = 48 * 1024;
/// Caps on parsed metadata entries (manifest `files` and sidecar `referenced`). Exceeding
/// either cap falls back to unknown/over_limit.
const PREVIEW_REGISTRATION_LIST_LIMIT: usize = 64;

fn preview_entry_is_link_or_reparse(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

fn preview_plain_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| !preview_entry_is_link_or_reparse(&meta) && meta.is_dir())
}

fn preview_exact_local_model_name(relative: &Path) -> Option<&std::ffi::OsStr> {
    let components: Vec<std::path::Component<'_>> = relative.components().collect();
    if components.len() != 3 {
        return None;
    }
    if !matches!(components[0], std::path::Component::Normal(name) if name == std::ffi::OsStr::new("models")) {
        return None;
    }
    if !matches!(components[1], std::path::Component::Normal(name) if name == std::ffi::OsStr::new("local")) {
        return None;
    }
    let std::path::Component::Normal(model_name) = components[2] else {
        return None;
    };
    #[cfg(windows)]
    {
        let name = model_name.to_string_lossy();
        if name.ends_with(['.', ' ']) {
            return None;
        }
    }
    Some(model_name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewTopLevelObservation {
    file_count: usize,
    /// Part count of one continuously numbered standard split GGUF name sequence by file name.
    /// Only the count is retained: no file names or paths are returned, contents and model or
    /// companion roles are not read or verified, and registration is never inferred.
    standard_split_parts: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewStableStamp {
    len: u64,
    modified: std::time::SystemTime,
}

fn preview_stable_stamp(meta: &std::fs::Metadata) -> Option<PreviewStableStamp> {
    Some(PreviewStableStamp { len: meta.len(), modified: meta.modified().ok()? })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewTopLevelReject {
    NotExactTarget,
    Boundary,
    LinkOrReparse,
    EntryLimit,
    UnsafeEntry,
    Changed,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewTopLevelScan {
    observation: PreviewTopLevelObservation,
    stamp: PreviewStableStamp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewMetadataState {
    Absent,
    Present,
    Valid,
    Invalid,
    LinkOrReparse,
    OverLimit,
    Changed,
    Unreadable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewDirectFilenameSet {
    None,
    Complete,
    AmbiguousOrIncomplete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PreviewLocalRegistrationStatus {
    Unknown,
    NoClue,
    Clue,
    /// Reserved for a later explicit revalidation after recording a valid metadata clue AND
    /// proving every listed/referenced file's identity, size and SHA-256 without following
    /// links. The in-library preview never constructs this state.
    VerifiedRegistered,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewLocalRegistrationObservation {
    status: PreviewLocalRegistrationStatus,
    reason: &'static str,
}

impl PreviewLocalRegistrationObservation {
    fn unknown(reason: &'static str) -> Self {
        Self { status: PreviewLocalRegistrationStatus::Unknown, reason }
    }

    fn to_json(&self) -> Value {
        let (status, verification) = match self.status {
            PreviewLocalRegistrationStatus::Unknown => ("unknown", "not_performed"),
            PreviewLocalRegistrationStatus::NoClue => ("no_clue", "not_performed"),
            PreviewLocalRegistrationStatus::Clue => ("clue", "not_performed"),
            PreviewLocalRegistrationStatus::VerifiedRegistered => ("verified", "content_revalidated"),
        };
        json!({ "status": status, "verification": verification, "reason": self.reason })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewLocalInLibraryObservation {
    top_level: Option<PreviewTopLevelObservation>,
    registration: PreviewLocalRegistrationObservation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PreviewLocalRegistrationFacts {
    direct: PreviewDirectFilenameSet,
    imported_present: bool,
    manifest: PreviewMetadataState,
    sidecar: PreviewMetadataState,
    metadata_conflict: bool,
}

/// Whether `name` is a part spelling the actual split resolver can select for this parsed part.
/// Mirrors the opener's plain expected, unique `.gguf`-extension-case, and downloader-renamed
/// rules without an extra directory lookup. The expected stem check enforces the exact
/// five-digit numeric positions (`parse_shard_name` itself accepts a leading `+`).
fn preview_standard_part_name_is_selectable(name: &str, parsed: &plinth_core::shard::ShardName) -> bool {
    let Some(expected_stem) = parsed.expected.strip_suffix(".gguf") else {
        return false;
    };
    if parsed.renamed {
        return name.starts_with(expected_stem);
    }
    name == parsed.expected || plinth_engines::extension_case_variant(name, &parsed.expected)
}

/// Filename-numbering continuity check for one standard multi-part GGUF name sequence. Reuses
/// the existing standard parser and the opener's selectable-name rules; returns only the part
/// count (>= 2), never names or paths. Parsed but unselectable spellings (for example an
/// unrenamed `+0002` decoy) are ignored like the opener ignores them, while unrelated weight,
/// companion/sidecar, multiple-group, missing/duplicate/case/total conflict, one-part or unsafe
/// names fall back to None. This is continuity of file names only: contents and model/companion
/// roles are not verified, and split-style companion names are deliberately not gated by name.
fn preview_single_complete_standard_split(names: &[String]) -> Option<u32> {
    struct Group {
        bases: std::collections::BTreeSet<String>,
        totals: std::collections::BTreeSet<u32>,
        parts: std::collections::BTreeMap<u32, usize>,
    }
    let mut groups: std::collections::BTreeMap<String, Group> = std::collections::BTreeMap::new();
    let mut invalid_parsed_bases: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut saw_standard = false;
    for name in names {
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name.contains(':')
            || name.contains('\0')
        {
            return None;
        }
        let lower = name.to_ascii_lowercase();
        if let Some(parsed) = plinth_core::shard::parse_shard_name(name) {
            if parsed.total < 2 {
                return None;
            }
            if !preview_standard_part_name_is_selectable(name, &parsed) {
                // Parsed only because the parser accepts lenient spellings (for example a
                // leading `+`). Do not count it as a part; keep its base so an unrelated
                // such `.gguf` still makes filename-only grouping ambiguous.
                invalid_parsed_bases.insert(parsed.base.to_ascii_lowercase());
                continue;
            }
            saw_standard = true;
            let group = groups.entry(parsed.base.to_ascii_lowercase()).or_insert_with(|| Group {
                bases: std::collections::BTreeSet::new(),
                totals: std::collections::BTreeSet::new(),
                parts: std::collections::BTreeMap::new(),
            });
            group.bases.insert(parsed.base);
            group.totals.insert(parsed.total);
            *group.parts.entry(parsed.index).or_insert(0usize) += 1;
        } else if lower.ends_with(".gguf")
            || lower.ends_with(".safetensors")
            || lower.ends_with(".strata")
            || lower.ends_with(".basalt")
            || lower.ends_with(".ninfer")
        {
            // Another top-level weight or companion/sidecar name (standalone GGUF, mmproj,
            // draft/MTP, PLE, native sidecar/pack): filename-only grouping is ambiguous.
            return None;
        }
    }
    if !saw_standard || groups.len() != 1 {
        return None;
    }
    if invalid_parsed_bases.iter().any(|base| !groups.contains_key(base)) {
        return None;
    }
    let (_, group) = groups.into_iter().next()?;
    if group.bases.len() != 1 || group.totals.len() != 1 {
        return None;
    }
    let total = *group.totals.iter().next()?;
    if total as usize > names.len() || group.parts.len() != total as usize {
        return None;
    }
    for part in 1..=total {
        match group.parts.get(&part) {
            Some(&count) if count == 1 => {}
            _ => return None,
        }
    }
    Some(total)
}

fn preview_local_target_is_plain(requested: &Path, src: &Path, root: &Path) -> bool {
    let Ok(relative) = requested.strip_prefix(root) else { return false };
    if preview_exact_local_model_name(relative).is_none() {
        return false;
    }
    let raw_models = root.join("models");
    let raw_local = raw_models.join("local");
    for path in [root, raw_models.as_path(), raw_local.as_path(), requested, src] {
        if !preview_plain_directory(path) {
            return false;
        }
    }
    let Ok(canonical_root) = plinth_runtime::library::canonical_import_source(root) else { return false };
    let Ok(src_relative) = src.strip_prefix(&canonical_root) else { return false };
    if preview_exact_local_model_name(src_relative).is_none() {
        return false;
    }
    plinth_runtime::library::canonical_import_source(requested).ok().as_deref() == Some(src)
}

/// Checked read-only observation of direct top-level regular files: exact selected local model
/// location, plain-directory/no-reparse chain, bounded immediate-entry enumeration, no link or
/// reparse entry, stable selected directory during the walk, and at least one regular file for
/// the legacy count wrapper. No file content is opened or hashed and no names or paths leave
/// this function. Over-limit/unsafe/changed entries remain distinguishable as a rejection for
/// the read-only registration observation below; the legacy wrapper still returns None.
fn preview_local_model_top_level_scanned(requested: &Path, src: &Path, root: &Path) -> Result<PreviewTopLevelScan, PreviewTopLevelReject> {
    let Ok(relative) = requested.strip_prefix(root) else { return Err(PreviewTopLevelReject::NotExactTarget) };
    if preview_exact_local_model_name(relative).is_none() {
        return Err(PreviewTopLevelReject::NotExactTarget);
    }
    if !preview_local_target_is_plain(requested, src, root) {
        return Err(PreviewTopLevelReject::Boundary);
    }
    let before = std::fs::symlink_metadata(src).map_err(|_| PreviewTopLevelReject::Unreadable)?;
    if preview_entry_is_link_or_reparse(&before) || !before.is_dir() {
        return Err(PreviewTopLevelReject::LinkOrReparse);
    }
    let Some(stamp) = preview_stable_stamp(&before) else { return Err(PreviewTopLevelReject::Changed) };
    let rd = std::fs::read_dir(src).map_err(|_| PreviewTopLevelReject::Unreadable)?;
    let mut entries_seen = 0usize;
    let mut names: Vec<String> = Vec::new();
    for entry in rd {
        if entries_seen >= PREVIEW_TOP_LEVEL_ENTRY_LIMIT {
            return Err(PreviewTopLevelReject::EntryLimit);
        }
        let entry = entry.map_err(|_| PreviewTopLevelReject::Unreadable)?;
        entries_seen += 1;
        let meta = std::fs::symlink_metadata(entry.path()).map_err(|_| PreviewTopLevelReject::Changed)?;
        if preview_entry_is_link_or_reparse(&meta) {
            return Err(PreviewTopLevelReject::LinkOrReparse);
        }
        if meta.is_dir() {
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else { return Err(PreviewTopLevelReject::UnsafeEntry) };
        if name.contains('/') || name.contains(std::path::MAIN_SEPARATOR) {
            return Err(PreviewTopLevelReject::UnsafeEntry);
        }
        names.push(name.to_owned());
    }
    let after = std::fs::symlink_metadata(src).map_err(|_| PreviewTopLevelReject::Changed)?;
    if preview_entry_is_link_or_reparse(&after) || !after.is_dir() {
        return Err(PreviewTopLevelReject::Boundary);
    }
    if preview_stable_stamp(&after) != Some(stamp) || !preview_local_target_is_plain(requested, src, root) {
        return Err(PreviewTopLevelReject::Changed);
    }
    let standard_split_parts = preview_single_complete_standard_split(&names);
    Ok(PreviewTopLevelScan {
        observation: PreviewTopLevelObservation { file_count: names.len(), standard_split_parts },
        stamp,
    })
}

fn preview_top_level_reject_reason(reject: PreviewTopLevelReject) -> &'static str {
    match reject {
        PreviewTopLevelReject::NotExactTarget => "not_exact_target",
        PreviewTopLevelReject::Boundary | PreviewTopLevelReject::LinkOrReparse => "boundary_link_or_reparse",
        PreviewTopLevelReject::EntryLimit => "entry_limit",
        PreviewTopLevelReject::UnsafeEntry => "unsafe_scan_entry",
        PreviewTopLevelReject::Changed => "changed_during_scan",
        PreviewTopLevelReject::Unreadable => "scan_unreadable",
    }
}

/// Read-only bounded observation of direct top-level regular files for the optional
/// `local_model_top_level` preview signal. `requested` is the original selected path before
/// canonicalization (canonicalization would otherwise hide target/intermediate junctions or
/// symlinks); `src` is the already-canonical preview source; `root` is the configured library
/// root. The signal is emitted only when the original path is lexically and canonically exactly
/// `<root>/models/local/<model>`, every component from the library root through the target is a
/// plain directory (no reparse point/symlink/escape), enumeration is complete within the entry
/// cap, no top-level link/reparse point is present, and at least one top-level regular file exists.
/// Subdirectories (including revision and nested companion folders) are skipped without being
/// entered; top-level companion files are ordinary files and are counted. `standard_split_parts`
/// is filled only from the same traversal's direct names when they are continuously numbered
/// for one standard split sequence using selectable spellings and no other top-level weight/
/// companion/sidecar ambiguity. This is filename-numbering continuity only (no content or model/
/// companion-role verification and no name-based companion gate). No content is opened/hashed,
/// no names or paths are returned, and no model count or registration inference is made.
fn preview_local_model_top_level(requested: &Path, src: &Path, root: &Path) -> Option<PreviewTopLevelObservation> {
    let scan = preview_local_model_top_level_scanned(requested, src, root).ok()?;
    (scan.observation.file_count > 0).then_some(scan.observation)
}

/// Bounded metadata read for one exact registration record file. Uses the existing no-follow,
/// no-recall, identity-checked cache-guard open (`open_local_cache_content`) and reads at most the
/// remaining metadata budget plus one byte, so an oversized or growing file is never read into
/// memory. Pre/post path and handle stamps must agree; any link/reparse, size growth, read error or
/// observed change maps to a conservative state, never a registration claim.
fn preview_read_registration_metadata(path: &Path, budget: &mut u64) -> (PreviewMetadataState, Option<Vec<u8>>) {
    use std::io::Read;
    let before = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (PreviewMetadataState::Absent, None),
        Err(_) => return (PreviewMetadataState::Unreadable, None),
    };
    if preview_entry_is_link_or_reparse(&before) {
        return (PreviewMetadataState::LinkOrReparse, None);
    }
    if !before.is_file() {
        return (PreviewMetadataState::Invalid, None);
    }
    let Some(stamp) = preview_stable_stamp(&before) else { return (PreviewMetadataState::Changed, None) };
    if before.len() > PREVIEW_REGISTRATION_METADATA_FILE_LIMIT {
        return (PreviewMetadataState::OverLimit, None);
    }
    let remaining = PREVIEW_REGISTRATION_METADATA_TOTAL_LIMIT.saturating_sub(*budget);
    if before.len() > remaining {
        return (PreviewMetadataState::OverLimit, None);
    }
    let mut file = match plinth_runtime::cache_guard::open_local_cache_content(path) {
        Some(file) => file,
        None => return (PreviewMetadataState::LinkOrReparse, None),
    };
    let handle_before = match file.metadata() {
        Ok(meta) if meta.is_file() && !preview_entry_is_link_or_reparse(&meta) => {
            match preview_stable_stamp(&meta) {
                Some(stamp) => stamp,
                None => return (PreviewMetadataState::Changed, None),
            }
        }
        _ => return (PreviewMetadataState::LinkOrReparse, None),
    };
    if handle_before != stamp {
        return (PreviewMetadataState::Changed, None);
    }
    let cap = remaining.min(PREVIEW_REGISTRATION_METADATA_FILE_LIMIT);
    let mut bytes = Vec::new();
    {
        let mut limited = file.by_ref().take(cap.saturating_add(1));
        if limited.read_to_end(&mut bytes).is_err() {
            return (PreviewMetadataState::Unreadable, None);
        }
    }
    if bytes.len() as u64 > cap {
        return (PreviewMetadataState::OverLimit, None);
    }
    let handle_after = match file.metadata() {
        Ok(meta) if meta.is_file() && !preview_entry_is_link_or_reparse(&meta) => {
            match preview_stable_stamp(&meta) {
                Some(stamp) => stamp,
                None => return (PreviewMetadataState::Changed, None),
            }
        }
        _ => return (PreviewMetadataState::Changed, None),
    };
    if handle_after != handle_before || bytes.len() as u64 != handle_before.len {
        return (PreviewMetadataState::Changed, None);
    }
    let after = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !preview_entry_is_link_or_reparse(&meta) => {
            match preview_stable_stamp(&meta) {
                Some(stamp) => stamp,
                None => return (PreviewMetadataState::Changed, None),
            }
        }
        _ => return (PreviewMetadataState::Changed, None),
    };
    if after != handle_before {
        return (PreviewMetadataState::Changed, None);
    }
    *budget = budget.saturating_add(bytes.len() as u64);
    (PreviewMetadataState::Present, Some(bytes))
}

fn preview_classify_local_registration(
    facts: PreviewLocalRegistrationFacts,
    content_verified: bool,
) -> PreviewLocalRegistrationObservation {
    use PreviewLocalRegistrationStatus as Status;
    if matches!(facts.manifest, PreviewMetadataState::OverLimit)
        || matches!(facts.sidecar, PreviewMetadataState::OverLimit)
    {
        return PreviewLocalRegistrationObservation::unknown("metadata_over_limit");
    }
    if matches!(facts.manifest, PreviewMetadataState::LinkOrReparse)
        || matches!(facts.sidecar, PreviewMetadataState::LinkOrReparse)
    {
        return PreviewLocalRegistrationObservation::unknown("boundary_link_or_reparse");
    }
    if matches!(facts.manifest, PreviewMetadataState::Changed)
        || matches!(facts.sidecar, PreviewMetadataState::Changed)
    {
        return PreviewLocalRegistrationObservation::unknown("changed_during_scan");
    }
    if matches!(
        facts.manifest,
        PreviewMetadataState::Invalid | PreviewMetadataState::Unreadable | PreviewMetadataState::Present
    ) || matches!(
        facts.sidecar,
        PreviewMetadataState::Invalid | PreviewMetadataState::Unreadable | PreviewMetadataState::Present
    ) || facts.metadata_conflict
    {
        return PreviewLocalRegistrationObservation::unknown("metadata_conflict_or_invalid");
    }
    match facts.manifest {
        PreviewMetadataState::Valid => {
            if !matches!(facts.sidecar, PreviewMetadataState::Absent | PreviewMetadataState::Valid) {
                return PreviewLocalRegistrationObservation::unknown("metadata_conflict_or_invalid");
            }
            if facts.direct != PreviewDirectFilenameSet::None {
                return PreviewLocalRegistrationObservation::unknown("direct_files_beside_registration_metadata");
            }
            if content_verified {
                return PreviewLocalRegistrationObservation {
                    status: Status::VerifiedRegistered,
                    reason: "registration_metadata_and_content_revalidated",
                };
            }
            PreviewLocalRegistrationObservation {
                status: Status::Clue,
                reason: "registration_metadata_clue_unverified",
            }
        }
        PreviewMetadataState::Absent => {
            if facts.sidecar != PreviewMetadataState::Absent {
                return PreviewLocalRegistrationObservation::unknown("metadata_conflict_or_invalid");
            }
            if facts.imported_present {
                return PreviewLocalRegistrationObservation::unknown("imported_directory_without_manifest");
            }
            match facts.direct {
                PreviewDirectFilenameSet::Complete => PreviewLocalRegistrationObservation {
                    status: Status::NoClue,
                    reason: "no_registration_clue_direct_filename_set_only",
                },
                PreviewDirectFilenameSet::None => PreviewLocalRegistrationObservation {
                    status: Status::NoClue,
                    reason: "no_registration_clue_no_direct_files",
                },
                PreviewDirectFilenameSet::AmbiguousOrIncomplete => {
                    PreviewLocalRegistrationObservation::unknown("direct_filename_set_incomplete_or_ambiguous")
                }
            }
        }
        _ => PreviewLocalRegistrationObservation::unknown("metadata_conflict_or_invalid"),
    }
}

/// Read-only identification observation for the existing in-library preview. It reads only the
/// selected exact local-model directory metadata, the exact `imported/` directory metadata, and
/// the two bounded small record files `plinth.manifest.json` / optional `plinth.import.json`
/// under that directory. It never enumerates the whole library, opens model/shard content, stats
/// sidecar referenced paths outside the selected folder, or computes any file hash. A valid
/// metadata record is only an unverified clue (`verification: not_performed`); verified
/// registration is reserved for a later explicit revalidation using content/identity checks.
fn preview_local_registration_observation(
    requested: &Path,
    src: &Path,
    root: &Path,
    scan: PreviewTopLevelObservation,
    scan_stamp: PreviewStableStamp,
) -> PreviewLocalRegistrationObservation {
    use std::collections::{BTreeMap, BTreeSet};
    let direct = if scan.file_count == 0 {
        PreviewDirectFilenameSet::None
    } else if scan.standard_split_parts.is_some() {
        PreviewDirectFilenameSet::Complete
    } else {
        PreviewDirectFilenameSet::AmbiguousOrIncomplete
    };
    if !preview_local_target_is_plain(requested, src, root) {
        return PreviewLocalRegistrationObservation::unknown("changed_during_scan");
    }
    let src_before = match std::fs::symlink_metadata(src) {
        Ok(meta) if meta.is_dir() && !preview_entry_is_link_or_reparse(&meta) => preview_stable_stamp(&meta),
        _ => None,
    };
    if src_before != Some(scan_stamp) {
        return PreviewLocalRegistrationObservation::unknown("changed_during_scan");
    }
    let imported_path = src.join("imported");
    let imported_stamp = match std::fs::symlink_metadata(&imported_path) {
        Ok(meta) => {
            if preview_entry_is_link_or_reparse(&meta) || !meta.is_dir() {
                return PreviewLocalRegistrationObservation::unknown("boundary_link_or_reparse");
            }
            match preview_stable_stamp(&meta) {
                Some(stamp) => Some(stamp),
                None => return PreviewLocalRegistrationObservation::unknown("changed_during_scan"),
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => return PreviewLocalRegistrationObservation::unknown("metadata_unreadable_or_invalid"),
    };
    let imported_present = imported_stamp.is_some();
    let mut metadata_bytes = 0u64;
    let mut manifest_state = PreviewMetadataState::Absent;
    let mut sidecar_state = PreviewMetadataState::Absent;
    let mut metadata_conflict = false;
    if imported_present {
        let manifest_path = imported_path.join(MANIFEST_FILE);
        let (state, bytes) = preview_read_registration_metadata(&manifest_path, &mut metadata_bytes);
        let manifest: Option<plinth_core::manifest::Variant> = match (state, bytes) {
            (PreviewMetadataState::Present, Some(bytes)) => {
                match serde_json::from_slice::<plinth_core::manifest::Variant>(&bytes) {
                    Ok(variant) => {
                        if variant.files.len() > PREVIEW_REGISTRATION_LIST_LIMIT {
                            manifest_state = PreviewMetadataState::OverLimit;
                            None
                        } else if variant.validate().is_ok() {
                            manifest_state = PreviewMetadataState::Valid;
                            Some(variant)
                        } else {
                            manifest_state = PreviewMetadataState::Invalid;
                            None
                        }
                    }
                    Err(_) => {
                        manifest_state = PreviewMetadataState::Invalid;
                        None
                    }
                }
            }
            (PreviewMetadataState::Present, None) => {
                manifest_state = PreviewMetadataState::Invalid;
                None
            }
            (state, _) => {
                manifest_state = state;
                None
            }
        };
        if manifest_state == PreviewMetadataState::Valid {
            if let Some(manifest) = manifest.as_ref() {
                let sidecar_path = imported_path.join(IMPORT_SIDECAR);
                let (state, bytes) = preview_read_registration_metadata(&sidecar_path, &mut metadata_bytes);
                match (state, bytes) {
                    (PreviewMetadataState::Absent, _) => sidecar_state = PreviewMetadataState::Absent,
                    (PreviewMetadataState::Present, Some(bytes)) => {
                        match serde_json::from_slice::<plinth_runtime::library::ImportSidecar>(&bytes) {
                            Ok(sidecar) => {
                                if sidecar.schema != 1
                                    || sidecar.source_folder.as_os_str().is_empty()
                                    || !sidecar.source_folder.is_absolute()
                                {
                                    sidecar_state = PreviewMetadataState::Invalid;
                                } else if sidecar.referenced.len() > PREVIEW_REGISTRATION_LIST_LIMIT {
                                    sidecar_state = PreviewMetadataState::OverLimit;
                                } else {
                                    let files: BTreeMap<&str, (u64, &str)> = manifest
                                        .files
                                        .iter()
                                        .map(|file| (file.path.as_str(), (file.size, file.sha256.as_str())))
                                        .collect();
                                    let mut seen = BTreeSet::new();
                                    let mut sidecar_valid = true;
                                    for reference in &sidecar.referenced {
                                        if !seen.insert(reference.path.as_str())
                                            || reference.absolute.as_os_str().is_empty()
                                            || !reference.absolute.is_absolute()
                                        {
                                            sidecar_valid = false;
                                            break;
                                        }
                                        match files.get(reference.path.as_str()) {
                                            Some(&(size, sha)) if size == reference.size && sha == reference.sha256.as_str() => {}
                                            _ => metadata_conflict = true,
                                        }
                                    }
                                    sidecar_state = if sidecar_valid {
                                        PreviewMetadataState::Valid
                                    } else {
                                        PreviewMetadataState::Invalid
                                    };
                                }
                            }
                            Err(_) => sidecar_state = PreviewMetadataState::Invalid,
                        }
                    }
                    (PreviewMetadataState::Present, None) => sidecar_state = PreviewMetadataState::Invalid,
                    (state, _) => sidecar_state = state,
                }
            }
        }
    }
    let src_after = match std::fs::symlink_metadata(src) {
        Ok(meta) if meta.is_dir() && !preview_entry_is_link_or_reparse(&meta) => preview_stable_stamp(&meta),
        _ => None,
    };
    let imported_after = match std::fs::symlink_metadata(&imported_path) {
        Ok(meta) if meta.is_dir() && !preview_entry_is_link_or_reparse(&meta) => preview_stable_stamp(&meta),
        _ => None,
    };
    if src_after != Some(scan_stamp)
        || imported_after != imported_stamp
        || !preview_local_target_is_plain(requested, src, root)
    {
        return PreviewLocalRegistrationObservation::unknown("changed_during_scan");
    }
    preview_classify_local_registration(
        PreviewLocalRegistrationFacts { direct, imported_present, manifest: manifest_state, sidecar: sidecar_state, metadata_conflict },
        false,
    )
}

fn preview_local_in_library_observation(
    requested: &Path,
    src: &Path,
    root: &Path,
) -> Option<PreviewLocalInLibraryObservation> {
    let relative = requested.strip_prefix(root).ok()?;
    preview_exact_local_model_name(relative)?;
    let scan = match preview_local_model_top_level_scanned(requested, src, root) {
        Ok(scan) => scan,
        Err(PreviewTopLevelReject::NotExactTarget) => return None,
        Err(reject) => {
            return Some(PreviewLocalInLibraryObservation {
                top_level: None,
                registration: PreviewLocalRegistrationObservation::unknown(preview_top_level_reject_reason(reject)),
            });
        }
    };
    let top_level = (scan.observation.file_count > 0).then_some(scan.observation);
    let registration = preview_local_registration_observation(requested, src, root, scan.observation, scan.stamp);
    Some(PreviewLocalInLibraryObservation { top_level, registration })
}

/// Existing read-only count view, kept for the helper's tests; it uses the same single traversal.
#[cfg(test)]
fn preview_local_model_top_level_count(requested: &Path, src: &Path, root: &Path) -> Option<usize> {
    preview_local_model_top_level(requested, src, root).map(|observation| observation.file_count)
}

/// Whether the already-canonical preview source is inside the existing library root. Read-only:
/// uses the runtime's canonical source helper for the root (canonicalize + strip verbatim + is a
/// folder), matching `Library::import_source` without creating a missing root. Missing or
/// unresolvable roots are indeterminate and keep the ordinary preview; confirmation still
/// re-validates through the runtime's own containment check.
fn preview_source_inside_library(src: &Path, root: &Path) -> bool {
    let Ok(root) = plinth_runtime::library::canonical_import_source(root) else { return false };
    src.starts_with(&root)
}

/// Import a folder the user already has. `confirm = false` scans only; `only` names the candidates to import (their
/// ids, as the scan returned them), and an empty `only` imports every candidate — every one starts ticked. `replace` is
/// the person's answer to a conflict: the model already in the library has other files, and they chose to replace it
/// (issue #145). A folder with the same files is never replaced; its record is refreshed instead.
pub async fn import_folder(
    app: &Arc<App>, handle: &AppHandle, path: String, confirm: bool, only: Vec<String>, replace: bool,
) -> Result<Value, String> {
    import_folder_with_shared(app, handle, path, confirm, only, replace, Vec::new()).await
}

/// [`import_folder`] with explicit shared-companion choices from the preview. A preview scan
/// (`confirm = false`) never reads or applies them; a confirmed import revalidates every ref
/// against the scan before importing and against the library listing before writing a binding.
pub async fn import_folder_with_shared(
    app: &Arc<App>, handle: &AppHandle, path: String, confirm: bool, only: Vec<String>, replace: bool,
    shared_bindings: Vec<SharedBindingRequest>,
) -> Result<Value, String> {
    let requested = PathBuf::from(&path);
    if !requested.is_dir() {
        return Err(errors::err(Code::LibFolderMissing, &[("path", json!(path))]));
    }
    // Preview, preflight and the confirmed runtime scan must all use the same canonical source
    // folder (junction/symlink/short-name aliases resolved) so candidate ids, especially
    // content-addressed projector-only ids, match through confirmation.
    let src = plinth_runtime::library::canonical_import_source(&requested)
        .map_err(|e| errors::from_runtime(&e).plain())?;
    let src2 = src.clone();
    let (scan, model_count) = tokio::task::spawn_blocking(move || plinth_runtime::library::scan_import_with_projectors(&src2))
        .await
        .map_err(|e| errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))?
        .map_err(|e| {
            let u = errors::from_runtime(&e);
            app.log(handle, "warn", "library", format!("The folder {path} could not be scanned: {}", u.english()));
            u.plain()
        })?;
    if scan.candidates.is_empty() {
        // A folder of pack companions alone (an `MTP/` draft layer, a `Vision.strata` picture file) holds no model: say what
        // these files are and where the pack is, rather than "no weights in this folder" (issues #75, #94).
        let companions = plinth_runtime::library::pack_companions(&src);
        if !companions.is_empty() {
            let names = companions.iter().map(|p| p.rsplit('/').next().unwrap_or(p).to_string()).collect::<Vec<_>>().join(", ");
            return Err(errors::err(
                Code::ImportStrataSidecarOnly,
                &[("folder", json!(src.to_string_lossy())), ("files", json!(names))],
            ));
        }
        return Err(errors::err(Code::LibNoWeights, &[]));
    }
    let root = app.library_root().await;
    let total: u64 = scan.candidates.iter().map(|c| c.bytes).sum();
    let same = same_volume(&src, &root);
    let source_inside_library = !confirm && preview_source_inside_library(&src, &root);
    let local_in_library = if source_inside_library {
        preview_local_in_library_observation(&requested, &src, &root).map(|mut observation| {
            // The registration observation is folder-level. A preview with more than one entry
            // (including companion-only entries) must not lend a folder-level clue or absence to
            // a candidate; convert only clue/no_clue to unknown and preserve existing unknown causes.
            if (scan.candidates.len() != 1 || model_count != 1)
                && matches!(
                    observation.registration.status,
                    PreviewLocalRegistrationStatus::Clue | PreviewLocalRegistrationStatus::NoClue
                )
            {
                observation.registration = PreviewLocalRegistrationObservation::unknown("multiple_model_candidates");
            }
            observation
        })
    } else {
        None
    };
    // A guess is only worth showing for one model, when the Hub knows it (quick lookup, a few seconds at most).
    let mut guess: Option<String> = None;
    if scan.candidates.len() == 1 {
        if let Some(g) = guess_from_path(&src) {
            if let Ok(c) = app.hub_client() {
                if let Ok(Ok(_)) = tokio::time::timeout(std::time::Duration::from_secs(6), c.model_info(&g, "main")).await {
                    guess = Some(g);
                }
            }
        }
    }
    let first = &scan.candidates[0];
    let mut preview = candidates_json_at(&scan.candidates, &src);
    if confirm {
        strip_preview_only_fields(&mut preview);
    }
    for entry in &mut preview[model_count..] {
        entry["companion_only"] = json!(true);
    }
    let mut result = json!({
        "path": path, "local_repo": first.id, "added": false, "total_gb": gb(total), "same_volume": same, "guess_repo": guess,
        "candidates": preview,
        "unavailable_projectors": &scan.unavailable_projectors,
        "folder_hint": if confirm { None } else { import_folder_hint(&scan.candidates) },
        "files_scanned": scan.files_scanned,
        "depth_limited": scan.depth_limited,
        // the files of the first model, for a screen that only shows one
        "files": first.files.iter().map(|f| { let p = src.join(first.rel.replace('/', std::path::MAIN_SEPARATOR_STR)).join(f.replace('/', std::path::MAIN_SEPARATOR_STR)); json!({ "name": f, "size_gb": gb(std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)) }) }).collect::<Vec<_>>(),
        "note": Coded::new(if same { Code::LibNoteSameDisk } else { Code::LibNoteOtherDisk }).to_json(),
    });
    if source_inside_library {
        result["source_inside_library"] = json!(true);
    }
    if let Some(local) = local_in_library.as_ref() {
        if let Some(observation) = local.top_level {
            let mut signal = json!({"status": "unconfirmed", "file_count": observation.file_count});
            if let Some(parts) = observation.standard_split_parts {
                signal["standard_split_parts"] = json!(parts);
            }
            result["local_model_top_level"] = signal;
        }
        result["local_registration"] = local.registration.to_json();
    }
    if !confirm {
        return Ok(result);
    }
    // The ticked models; every one is imported when the screen did not say (the default is all of them).
    let keys: Vec<String> = if only.is_empty() { scan.ids().into_iter().take(model_count).collect() } else { only };
    let picked = scan.pick(&keys).map_err(|e| errors::from_runtime(&e).plain())?;
    if !shared_bindings.is_empty() {
        let pre_src = src.clone();
        let selected: Vec<_> = picked.iter().copied().cloned().collect();
        let pre_requests = shared_bindings.clone();
        tokio::task::spawn_blocking(move || {
            shared_bindings::precheck_preview(&pre_src, &selected, &pre_requests)
        })
        .await
        .map_err(|e| errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))??;
    }
    // Check recovery before the first side effect (opening/creating the library
    // root or adopting the library selection); the runtime keeps its final check.
    for candidate in &picked {
        shared_bindings::check_import_recovery_at(&root, &candidate.id)?;
    }
    if replace {
        // Match the runtime's read-only replacement classification exactly: only candidates whose
        // existing row has *different* files will be deleted/replaced and need the destructive
        // recovery guard. Unchanged rows (Existing::Same) are refreshed without deleting anything.
        let (root_for_check, src_for_check, keys_for_check) = (root.clone(), src.clone(), keys.clone());
        let replacing = tokio::task::spawn_blocking(move || {
            plinth_runtime::library::replacement_ids_at(&root_for_check, &src_for_check, &keys_for_check, true)
        })
        .await
        .map_err(|e| errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))?
        .map_err(|e| errors::from_runtime(&e).plain())?;
        for candidate in &picked {
            if replacing.iter().any(|id| id.eq_ignore_ascii_case(&candidate.id)) {
                shared_bindings::check_import_replacement_recovery_at(&root, &candidate.id)?;
            }
        }
    }
    #[cfg(test)]
    app.cross_test_gate("library.import.after_recovery_precheck").await;
    let lib = Library::open(&root).map_err(|e| errors::from_runtime(&e).plain())?;
    // Adopt the library as the active one so the imported models are found afterwards.
    {
        if app.settings().active_library.as_deref() != Some(root.as_path()) {
            let r = root.clone();
            let _ = app.change_settings(move |s| s.active_library = Some(r)).await;
        }
    }
    let h = handle.clone();
    app.log(
        handle,
        "info",
        "library",
        format!("Importing {} of the {} models in {path} ({:.1} GB, hard links on the same disk: {same})", keys.len(), scan.candidates.len(), gb(total)),
    );
    let started = std::time::Instant::now();
    let src3 = src.clone();
    let keys2 = keys.clone();
    let reports = tokio::task::spawn_blocking(move || {
        let sink = FnSink(move |p: &TaskProgress| {
            let pct = if p.bytes_total > 0 { p.bytes_done as f64 / p.bytes_total as f64 } else { 0.0 };
            let state = match p.state {
                TaskState::Done => "done",
                TaskState::Failed => "error",
                _ => "running",
            };
            let _ = h.emit(
                "task://progress",
                json!({ "task_id": p.task_id, "kind": "import", "step": "import", "state": state, "pct": pct, "bytes_done": p.bytes_done, "bytes_total": p.bytes_total, "message": p.message.as_ref().map(|m| m.to_json()), "file": p.label }),
            );
        });
        lib.import_with_projectors(&src3, &keys2, replace, &sink)
    })
    .await
    .map_err(|e| errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))?
    .map_err(|e| {
        let u = errors::from_runtime(&e);
        app.log(handle, "error", "library", format!("Import failed: {}", u.english()));
        u.plain()
    })?;
    let linked: u64 = reports.iter().map(|r| r.bytes_linked).sum();
    let referenced: u64 = reports.iter().map(|r| r.bytes_referenced).sum();
    let hard: usize = reports.iter().flat_map(|r| r.files.iter()).filter(|f| f.placement == ImportPlacement::Hardlinked).count();
    let files: usize = reports.iter().map(|r| r.files.len()).sum();
    app.log(
        handle,
        "info",
        "library",
        format!("Import done: {} models, {files} files, {:.1} GB hard-linked, {:.1} GB referenced in place, {:.1} s", reports.len(), gb(linked), gb(referenced), started.elapsed().as_secs_f64()),
    );
    result["added"] = json!(true);
    // Every model this call named was already in the library with exactly these files: nothing was imported again, and
    // only the record of where the files are was written (issue #145).
    let refreshed = !reports.is_empty() && reports.iter().all(|r| r.refreshed);
    result["refreshed"] = json!(refreshed);
    result["repo"] = json!(reports.first().map(|r| r.manifest_id.clone()).unwrap_or_else(|| first.id.clone()));
    result["imported"] = json!(reports
        .iter()
        .map(|r| json!({
            "id": r.manifest_id, "repo": r.manifest_id, "source": r.source, "path": r.model_dir, "files": r.files.len(),
            "bytes_total": r.bytes_total, "bytes_linked": r.bytes_linked, "bytes_referenced": r.bytes_referenced,
            "refreshed": r.refreshed,
            "source_independent": !r.files.is_empty() && r.files.iter().all(|f| f.materialized.is_some()),
        }))
        .collect::<Vec<_>>());
    result["linked_gb"] = json!(gb(linked));
    result["referenced_gb"] = json!(gb(referenced));
    result["note"] = if refreshed {
        Coded::new(Code::LibNoteRefreshed).to_json()
    } else {
        Coded::new(Code::LibNoteImported).with("hard", hard).to_json()
    };
    if !shared_bindings.is_empty() {
        let bind_root = root.clone();
        let bind_requests = shared_bindings;
        let reports = tokio::task::spawn_blocking(move || {
            shared_bindings::apply_shared_bindings(&bind_root, &bind_requests)
        })
        .await
        .map_err(|e| errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))?
        .map_err(|e| {
            app.log(handle, "error", "library", format!("Shared companion binding failed: {e}"));
            e
        })?;
        result["shared_bindings"] = reports;
    }
    Ok(result)
}
/// A card for something that only exists on this PC (`local/<folder>`): a rough verdict from file size and hardware.
pub async fn local_card(app: &Arc<App>, repo: &str) -> Result<Value, String> {
    let root = app.library_root().await;
    let entry = list(&root).into_iter().find(|e| e["repo"] == repo).ok_or_else(|| errors::err(Code::LibNotInLibrary, &[("repo", json!(repo))]))?;
    let hw = hub_hardware(&*app.hardware().await);
    let files = entry["files"].as_array().cloned().unwrap_or_default();
    let lower = |f: &Value| f["name"].as_str().unwrap_or("").to_ascii_lowercase();
    let dir = Path::new(entry["path"].as_str().unwrap_or(""));
    let have = folder_files(dir);
    let companion = |f: &Value| {
        let name = f["name"].as_str().unwrap_or("");
        have.iter().find(|x| x.path == name).map_or_else(|| plinth_core::native::is_companion(name), |x| plinth_runtime::gguf_peek::is_companion(&x.absolute))
    };
    let ggufs: Vec<&Value> = files.iter().filter(|f| { let n = lower(f); n.ends_with(".gguf") && !companion(f) }).collect();
    // A `.strata` or `.basalt` pack is the model itself: nothing else in the folder counts towards its size. A companion
    // of a model family (the Vision picture file or a GGUF projector, an `MTP/` draft layer or a GGUF `*-MTP.gguf`)
    // is not a model, so the card names the model beside it (issues #75, #94 and #163).
    let packs: Vec<&Value> = files.iter().filter(|f| pack_engine(&lower(f)).is_some() && !is_ninfer_override_table(f["name"].as_str().unwrap_or(""))).collect();
    let mains: Vec<&Value> = packs.iter().copied().filter(|f| !companion(f)).collect();
    let packs: Vec<&Value> = if mains.is_empty() { packs } else { mains };
    let native = !packs.is_empty();
    if ggufs.is_empty() && !native {
        return Err(errors::err(Code::LibNoGguf, &[]));
    }
    let size_gb: f64 = if native { packs.iter().map(|f| f["size_gb"].as_f64().unwrap_or(0.0)).sum() } else { ggufs.iter().map(|f| f["size_gb"].as_f64().unwrap_or(0.0)).sum() };
    let (vram, ram) = (gib(hw.vram_bytes), gib(hw.ram_bytes));
    let (level, reason) = if size_gb + 1.5 <= vram * 0.92 {
        ("smooth", Coded::new(Code::LocalVerdictSmooth))
    } else if size_gb + 1.5 <= vram + ram * 0.8 {
        ("slow", Coded::new(Code::LocalVerdictSlow))
    } else {
        ("insufficient", Coded::new(Code::LocalVerdictInsufficient))
    };
    // Which engines can run it, best first, llama.cpp last ([`plinth_engines::recommend`]): the adapters' own answer for the files on
    // disk, so a native pack is its own engine's route and a GGUF of another architecture is llama.cpp's alone.
    let facts = super::hw::engine_facts(&*app.hardware().await);
    let order = match find_model_path(&root, repo, "") {
        Some(path) => {
            let (a, r, f) = (app.clone(), root.clone(), facts.clone());
            tokio::task::spawn_blocking(move || {
                let lib = plinth_engines::Library::new(&r);
                // An incomplete split cannot be opened by PolyStrata/Basalt at all: only Strata's explicit PLE pairing can
                // fill a proven missing last piece, so its card must lead with Strata even on cards that otherwise prefer
                // PolyStrata. Complete models and native packs keep the ordinary recommendation order.
                let missing_split = matches!(plinth_engines::ModelFiles::from_gguf(&path), Err(plinth_engines::Error::ShardMissing { .. }));
                let ple = super::qeng::ple_options(&lib, &r, &path, plinth_engines::adapter::SideInputs::for_engine(plinth_engines::EngineId::Strata))
                    .ok().and_then(|o| o.ple_gguf);
                let model = match super::qeng::model_files_for_launch(&path, plinth_engines::EngineId::Strata, ple.as_deref()) {
                    Ok(m) => m,
                    Err(_) => {
                        // Keep an incomplete split selectable (so the Prepare page can offer the explicit PLE choice
                        // and show the refusal with its reason); recommendation reads the present file's header only.
                        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")) { return None; }
                        let facts = plinth_engines::gguf::read_facts(&path).ok()?;
                        let bytes = std::fs::metadata(&path).ok()?.len();
                        let file = path.file_name()?.to_string_lossy();
                        let name = plinth_core::shard::parse_shard_name(&file).map(|p| p.base).or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned()))?;
                        plinth_engines::ModelFiles { name, shards: vec![path], total_bytes: bytes, facts, companions: vec![] }
                    }
                };
                let of = |id: plinth_engines::EngineId| super::qeng::make(&a, &r, id).ok();
                let mut order = plinth_engines::recommend::engine_order_with(&f, &model, &of);
                if missing_split {
                    if let Some(pos) = order.iter().position(|c| c.engine == plinth_engines::EngineId::Strata) {
                        if pos > 0 {
                            let strata = order.remove(pos);
                            order.insert(0, strata);
                        }
                    }
                }
                Some(order)
            })
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
        }
        None => Vec::new(),
    };
    let mut fields = super::hubmap::engine_fields(&order);
    // The engine the card offers: the order's first entry ([`plinth_engines::recommend`]), or, for a native pack the adapters
    // here could not judge (this PC has no build for its engine, or the pack is not the published one), the one engine that reads
    // that pack: `.basalt` is Basalt's, `.strata` is Strata's.
    let engine = fields["engine_default"].as_str().map(str::to_string).or_else(|| packs.first().and_then(|f| pack_engine(&lower(f)).map(str::to_string)));
    let Some(mut engine) = engine else { return Err(errors::err(Code::LibStrataRefused, &[])) };
    if order.is_empty() {
        fields["engines"] = json!([engine]);
        fields["engine_default"] = json!(engine);
    }
    let first = if native {
        packs.iter().find(|f| pack_engine(&lower(f)) == Some(engine.as_str())).or_else(|| packs.first()).and_then(|f| f["name"].as_str()).unwrap_or("").to_string()
    } else {
        ggufs[0]["name"].as_str().unwrap_or("").to_string()
    };
    // Adopt the recorded instance only when it names exactly this card file's live library row: its
    // exact id (repository, revision folder and file with extension) and size must agree. A repo
    // prefix never decides the engine of another revision, file or format.
    let mut adopt_alias: Option<String> = None;
    if let Some(file_row) = entry["files"].as_array().and_then(|fs| fs.iter().find(|f| f["name"].as_str() == Some(first.as_str()))) {
        if let (Some(id), Some(size)) = (file_row["id"].as_str(), file_row["size_bytes"].as_u64()) {
            let selected_sha = if let Some(sel) = super::instance_adopt::resolve_selection_row_with_id(&root, repo, None, &first, Some(id)) {
                let (r2, p2) = (root.clone(), sel.path);
                tokio::task::spawn_blocking(move || super::instance_adopt::digest_for_path(&r2, &p2))
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            if let Some(adopted) = super::instance_adopt::find_for_row(&root, id, Some(size), selected_sha.as_deref()) {
                engine = adopted.engine;
                fields["engines"] = json!([engine]);
                fields["engine_default"] = json!(engine);
                adopt_alias = Some(adopted.alias);
            }
        }
    }
    let label = engine.parse::<plinth_engines::EngineId>().map(|id| id.label().to_string()).unwrap_or_else(|_| engine.clone());
    let mut verdict = json!({ "level": level, "reason": reason, "vram_gb": size_gb.min(vram), "ram_gb": (size_gb - vram).max(0.0), "disk_gb": size_gb, "ctx": 4096, "engine": engine, "engine_note": Coded::new(Code::LocalEngineNote), "verified": false, "estimate": true, "gpu_layers": Value::Null, "total_layers": 0, "cpu_moe": false });
    // A `.basalt` pack is Basalt's own file, but "verified" is a claim about the bytes: it is made only when the pack's digest is a
    // pack Plinth published ([`plinth_engines::basalt::native_pack::is_verified`]). Any other pack is carded as unverified — the
    // plan carries the `basalt_pack_unverified` warning and Basalt decides at load — never hidden and never refused.
    let unverified_basalt = engine == "basalt" && first.to_ascii_lowercase().ends_with(".basalt") && {
        match find_model_path(&root, repo, &first) {
            Some(path) => {
                let root = root.clone();
                tokio::task::spawn_blocking(move || {
                    let lib = plinth_engines::Library::new(&root);
                    super::qeng::model_files(&path).map(|m| !plinth_engines::basalt::native_pack::is_verified(&lib, &m)).unwrap_or(true)
                })
                .await
                .unwrap_or(true)
            }
            None => true,
        }
    };
    if native {
        // A native pack is the engine's own format, so the engine is the pack's own, not a conversion route. The numbers stay the
        // size's: only the engine's plan measures a run. A Basalt pack whose bytes Plinth did not publish is unverified: it keeps
        // that reason and loses the "verified" label, which is about the digest and not about the format.
        verdict["level_label"] = json!(if unverified_basalt { "unverified" } else { "verified" });
        verdict["reason"] = json!(Coded::new(Code::LocalVerdictNative).with("engine", label));
        verdict["engine_note"] = json!(Coded::new(if unverified_basalt { Code::LocalEngineNote } else { Code::LocalEngineVerified }));
        verdict["verified"] = json!(!unverified_basalt);
    }
    let name = repo.rsplit('/').next().unwrap_or(repo).to_string();
    // The multimodal state (issue #73): a native pack answers from its own files — the `.basalt` section table, the
    // picture companion beside a `.strata` pack — and never from its extension and never warns about a projector; a
    // GGUF model answers from the pairing the launch makes — a projector beside the weights or not — so the card's
    // 图文/仅文本 label and the warning match what a start would do.
    let state = find_model_path(&root, repo, &first).map(|path| plinth_engines::vision::multimodal_state(&path, None));
    let multimodal = state.as_ref().and_then(|s| serde_json::to_value(s).ok()).unwrap_or(Value::Null);
    let task = if multimodal["understands_images"] == json!(true) { "text_vision" } else { "text" };
    // What the engine that is running right now says it can read (issue #282): only when this very model is the one
    // running, and read from that run's own `/v1/models` — never cached, so an instance that has stopped can never
    // answer for the one that replaced it. With nothing running, or with an engine that states nothing, it is unknown.
    let requested = state.as_ref().is_some_and(plinth_engines::attachments::accepts_images);
    let inst = app.instance.lock().unwrap().clone();
    let run = if inst.state == "running" && inst.repo == repo {
        super::chat::run_vision(app, &inst, requested).await
    } else {
        plinth_engines::modality::RunVision { requested, engine: plinth_engines::modality::InputModalities::Unknown }
    };
    Ok(json!({
        "repo": repo, "name": name, "author": "", "params_b": 0.0, "arch": "", "task": task, "multimodal": multimodal,
        "run_vision": run,
        "summary": Coded::new(Code::LocalSummary), "downloads": 0, "likes": 0, "verified": native && !unverified_basalt,
        "engines": fields["engines"].clone(), "engine_default": fields["engine_default"].clone(), "engine_order": fields["engine_order"].clone(),
        "files": [{ "name": first, "quant": plinth_runtime::library::guess_quant(&name, &[PathBuf::from(&first)]).unwrap_or_default(), "size_gb": size_gb, "split": if native { 1 } else { ggufs.len() }, "recommended": true, "verdict": verdict.clone(), "variant_id": "" }],
        "recommended": 0, "verdict": verdict, "moe": false, "offline": false, "local": true, "adopt_alias": adopt_alias,
    }))
}

pub async fn local_probe(app: &Arc<App>, repo: &str) -> Result<Value, String> {
    library_probe(app, repo, None, None).await
}

/// What this PC's own copy of a model says about itself (issue #279): the file's own header, read from the file the
/// start will really open. `revision` names the revision folder the answer must come from (a pinned commit is never
/// answered from `main`), and `file` the exact file when the caller knows it (the parameters editor does, so a row that
/// holds several files answers for the one being edited).
///
/// This is the answer for every row whose model is on disk — an import (`local/<folder>`), a Hub download and a file
/// the Hub route reused by hash — so the context a model states does not change with the entry it was reached from.
pub async fn library_probe(app: &Arc<App>, repo: &str, revision: Option<&str>, file: Option<&str>) -> Result<Value, String> {
    let root = app.library_root().await;
    let path = find_model_path_at(&root, repo, revision, file.unwrap_or("")).ok_or_else(|| errors::err(Code::LibNotInLibrary, &[("repo", json!(repo))]))?;
    probe_file(repo, path).await
}

/// [`library_probe`] for one exact library file id: the answer is that listed file and nothing else. A row that is gone
/// (or a file the row no longer holds) is an error, never another folder's file and never a Hub lookup — the parameters
/// page names the row the person opened, so its probe must read that row too (issues #279/#291/#378 rules).
pub async fn listed_probe(app: &Arc<App>, repo: &str, revision: Option<&str>, file: Option<&str>, library_id: &str) -> Result<Value, String> {
    let root = app.library_root().await;
    let path = listed_model_path_for(&root, repo, revision, file.unwrap_or(""), library_id, LibraryPathUse::Probe)
        .ok_or_else(|| errors::err(Code::LibNotInLibrary, &[("repo", json!(repo))]))?;
    probe_file(repo, path).await
}

/// What the selected model file states about itself. A split's own header can
/// be shown independently of whether all its shards are ready to launch.
async fn probe_file(repo: &str, path: PathBuf) -> Result<Value, String> {
    let p2 = path.clone();
    // A native pack has no GGUF header: its facts come from `ModelFiles::open`. The context comes from the
    // pack's own `meta` section for Basalt, and from the NInfer pack header for `.ninfer`; its `mtp` and
    // `vision` components are reported so the parameters screen previews only what the pack carries. A GGUF
    // keeps its own header reading, and its context and rope keys are read by `gguf_meta` (metadata only: it
    // is not part of the pack identity's digest).
    let (facts, ctx, mtp, vision) = tokio::task::spawn_blocking(move || -> Result<(plinth_engines::gguf::GgufFacts, plinth_engines::context::ContextFacts, Option<bool>, Option<bool>), String> {
        use plinth_engines::context::{ContextFacts, ContextSource, RopeScaling};
        if let Some(id) = plinth_engines::EngineId::for_native_pack(&p2) {
            let m = super::qeng::model_files(&p2).map_err(|e| e.plain())?;
            if id == plinth_engines::EngineId::Ninfer {
                let (has_vision, has_mtp) = plinth_engines::ninfer::model_components(&m);
                let ctx = ContextFacts::new(m.facts.context_length, RopeScaling::default(), ContextSource::NativePackHeader);
                return Ok((m.facts, ctx, Some(has_mtp), Some(has_vision)));
            }
            let ctx = match plinth_engines::basalt::pack_meta::facts(&p2) {
                Some(f) => ContextFacts::new(
                    f.context_length,
                    RopeScaling { kind: f.rope_scaling_type, factor: f.rope_scaling_factor, original_context: f.rope_scaling_original_context },
                    ContextSource::NativePackHeader,
                ),
                None => ContextFacts::unknown(),
            };
            Ok((m.facts, ctx, None, None))
        } else {
            let f = plinth_engines::gguf::read_facts(&p2).map_err(|e| errors::from_engines(&e).plain())?;
            let ctx = plinth_engines::gguf_meta::read_meta(&p2).map_or_else(ContextFacts::unknown, |m| ContextFacts::of_gguf(&m, ContextSource::GgufHeader));
            Ok((f, ctx, None, None))
        }
    }).await.map_err(|e| e.to_string())??;
    Ok(json!({
        "repo": repo, "revision": "imported", "endpoint": "local", "took_ms": 0,
        "files": [{ "name": path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), "size_bytes": std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0), "lfs_sha256_prefix": "" }],
        "arch": facts.architecture.clone().unwrap_or_default(), "layers": facts.block_count.unwrap_or(0), "kv_heads": facts.head_count_kv.unwrap_or(0), "head_dim": facts.key_length.unwrap_or(0),
        // The length the file itself states, and where that came from. `0` means nothing stated it: the screen then
        // says the length is unknown instead of showing a ceiling that looks like the model's own.
        "ctx_train": ctx.declared.unwrap_or(0),
        "ctx_source": ctx.source.as_str(),
        "ctx_rope_scaling": if ctx.rope.is_active() { json!({ "kind": ctx.rope.kind, "factor": ctx.rope.factor, "original_context": ctx.rope.original_context }) } else { Value::Null },
        "experts": match (facts.expert_count, facts.expert_used_count) { (Some(a), Some(b)) if a > 1 => json!([a, b]), _ => Value::Null },
        "chat_template": facts.has_chat_template, "header_bytes_read": 0, "weights_downloaded_bytes": 0,
        "mtp": mtp, "vision": vision,
        "supported": facts.architecture.as_deref().map(|a| plinth_hub::compat::LlamaCppBuild::pinned().supports(a)).unwrap_or(false),
        "support_source": Coded::new(Code::ProbeSupportLocal).with("tag", plinth_hub::compat::LlamaCppBuild::pinned().tag.clone()),
    }))
}

/// The plan of removing a model (issue #39, part 3): what goes, what stays, and what the disk really gives back.
/// Read-only; `delete_source` only changes the numbers and the source list, nothing is touched.
pub async fn removal_plan(app: &Arc<App>, id: String, delete_source: bool) -> Result<Value, String> {
    let root = app.library_root().await;
    let lib = Library::open(&root).map_err(|e| errors::from_runtime(&e).plain())?;
    let plan = tokio::task::spawn_blocking(move || lib.model_removal(&id, delete_source))
        .await
        .map_err(|e| errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))?
        .map_err(|e| errors::from_runtime(&e).plain())?;
    Ok(serde_json::to_value(&plan).unwrap_or(Value::Null))
}

/// Remove a model, and send the source files to the Recycle Bin when asked. The app's own saved references to the
/// removed model (the current model and the tutorial's choice) are cleared, and the answer names what was cleared.
pub async fn remove(app: &Arc<App>, id: String, delete_source: bool, sources: Vec<plinth_runtime::RemovalFile>) -> Result<Value, String> {
    let root = app.library_root().await;
    let lib = Library::open(&root).map_err(|e| errors::from_runtime(&e).plain())?;
    let outcome = tokio::task::spawn_blocking(move || lib.remove_model_confirmed(&id, delete_source, &sources))
        .await
        .map_err(|e| errors::err(Code::LibImportPanic, &[("detail", json!(e.to_string()))]))?
        .map_err(|e| errors::from_runtime(&e).plain())?;
    let cleared = clear_references(app, &outcome.plan.id);
    let mut v = serde_json::to_value(&outcome).map_err(|e| e.to_string())?;
    v["removed"] = json!(true);
    v["cleared"] = json!(cleared);
    Ok(v)
}

/// Forget a model the app still points at: the current model and the first-run tutorial's model choice. Returns the
/// names of the references that were cleared, so the screen can say what changed.
fn clear_references(app: &Arc<App>, id: &str) -> Vec<String> {
    let cleared = plinth_runtime::settings::clear_model_selection(&mut app.ui.lock().unwrap(), id);
    if !cleared.is_empty() {
        app.save_ui();
    }
    cleared
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Removing a model leaves no reference to it in the app's saved choices: the current model and the tutorial's
    /// model choice are cleared and said so, and everything else in the file stays.
    #[test]
    fn removing_a_model_clears_the_current_model_and_the_tutorial_choice() {
        let d = tempfile::tempdir().unwrap();
        write(
            &d.path().join("desktop-ui.json"),
            json!({
                "theme": "dark",
                "current_model": { "repo": "local/A", "file": "a.gguf" },
                "onboarding": { "done": true, "step": 8, "choices": { "model": { "repo": "local/A", "file": "a.gguf" } } }
            })
            .to_string()
            .as_bytes(),
        );
        let app = Arc::new(App::for_test(d.path()));
        assert_eq!(clear_references(&app, "local/A"), ["current_model", "onboarding.choices.model"]);
        let saved: Value = serde_json::from_slice(&std::fs::read(d.path().join("desktop-ui.json")).unwrap()).unwrap();
        assert!(saved.get("current_model").is_none(), "{saved}");
        assert!(saved["onboarding"]["choices"].get("model").is_none(), "{saved}");
        assert_eq!(saved["theme"], "dark", "the rest of the file is untouched");
        assert_eq!(saved["onboarding"]["step"], 8);

        // another model's references are left alone
        assert!(clear_references(&app, "local/B").is_empty());
        let saved: Value = serde_json::from_slice(&std::fs::read(d.path().join("desktop-ui.json")).unwrap()).unwrap();
        assert!(saved["onboarding"]["choices"].get("model").is_none(), "{saved}");
    }

    /// A hardlink from one volume to another fails at once with `ERROR_NOT_SAME_DEVICE` (os error 17), as it does on
    /// Windows with the model on `X:` and the library on `D:` (the fake linker of `crates/plinth-core/tests/common`).
    struct CrossVolume;

    impl plinth_core::cas::Linker for CrossVolume {
        fn hard_link(&self, _: &Path, _: &Path) -> std::io::Result<()> {
            #[cfg(windows)]
            let code = 17;
            #[cfg(not(windows))]
            let code = 18;
            Err(std::io::Error::from_raw_os_error(code))
        }
    }

    fn write(p: &Path, bytes: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    fn sha256(p: &Path) -> String {
        plinth_core::hash::sha256_file(p).unwrap().0
    }

    /// A library holding `Qwen3-0.6B-Q4_K_M` imported from a folder on another volume: the store got nothing, the model
    /// folder holds only the manifest and the sidecar, and the bytes stay in the source folder.
    fn cross_volume_import(root: &Path) -> (PathBuf, PathBuf) {
        let src = root.join("elsewhere").join("Qwen3-0.6B-Q4_K_M");
        write(&src.join("Qwen3-0.6B-Q4_K_M.gguf"), &vec![7u8; 4096]);
        write(&src.join("tokenizer.json"), b"{}");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let rep = lib.import_folder_with(cas, &src, &plinth_runtime::progress::NullSink).unwrap();
        assert!(
            rep.files.iter().all(|f| f.placement == ImportPlacement::ReferencedInPlace),
            "the fake linker fails every hardlink: {:?}",
            rep.files
        );
        (library, src)
    }

    #[test]
    fn refresh_lookup_finds_the_model_and_companion_without_the_source() {
        let d = tempfile::tempdir().unwrap();
        let (library, src) = cross_volume_import(d.path());
        let lib = Library::open(&library).unwrap();
        let rep = lib.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        std::fs::rename(&src, d.path().join("away")).unwrap();
        let name = "Qwen3-0.6B-Q4_K_M.gguf";
        for file in ["", name] {
            let found = find_model_path(&library, &rep.manifest_id, file).unwrap();
            assert_eq!(found, rep.model_dir.join(name));
            assert_eq!(std::fs::read(found).unwrap(), vec![7u8; 4096]);
        }
        assert_eq!(std::fs::read(rep.model_dir.join("tokenizer.json")).unwrap(), b"{}");
    }

    #[test]
    fn refresh_lookup_keeps_mixed_shards_together_until_retry() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Split");
        write(&src.join(FIRST), b"first");
        write(&src.join(LAST), b"last");
        let root = d.path().join("lib");
        let lib = Library::open(&root).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let rep = lib.import_folder_with(cas, &src, &sink).unwrap();
        std::fs::hard_link(src.join(FIRST), rep.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        assert_eq!(mixed.bytes_referenced, 4);
        let path = find_model_path(&root, &rep.manifest_id, FIRST).unwrap();
        assert_eq!(std::fs::canonicalize(&path).unwrap(), std::fs::canonicalize(src.join(FIRST)).unwrap());
        assert_eq!(std::fs::read(path.with_file_name(LAST)).unwrap(), b"last");
        let id = format!("{}/imported/{FIRST}", rep.manifest_id);
        assert_eq!(resolve_choice(&root, &rep.manifest_id, None, FIRST, Some(&id)).1, Some(path.clone()));
        assert_eq!(std::fs::read(path.with_file_name(LAST)).unwrap(), b"last");
        assert!(resolve_choice(&root, &rep.manifest_id, None, LAST, Some(&id)).1.is_none());
        let local_first = rep.model_dir.join(FIRST);
        // A different file of the same length at the original source is not the selected first shard.
        std::fs::remove_file(src.join(FIRST)).unwrap();
        write(&src.join(FIRST), b"other");
        assert_eq!(resolve_choice(&root, &rep.manifest_id, None, FIRST, Some(&id)).1, None, "the exact row cannot launch a mixed split without a coherent first shard");
        assert_eq!(find_model_path(&root, &rep.manifest_id, FIRST), Some(local_first.clone()), "a same-size replacement is not the imported shard");
        std::fs::remove_file(src.join(FIRST)).unwrap();
        std::fs::hard_link(&local_first, src.join(FIRST)).unwrap();
        std::fs::remove_file(src.join(LAST)).unwrap();
        // The local first shard alone is an incomplete split: exact-row Start refuses it until the
        // missing piece returns (an explicit Strata PLE route uses the AllowMissingLast policy).
        assert_eq!(resolve_choice(&root, &rep.manifest_id, None, FIRST, Some(&id)).1, None);
        assert_eq!(find_model_path(&root, &rep.manifest_id, FIRST), Some(local_first));
        write(&src.join(LAST), b"last");
        lib.import_folder(&src, &sink).unwrap();
        assert_eq!(find_model_path(&root, &rep.manifest_id, FIRST).unwrap(), rep.model_dir.join(FIRST));
    }

    #[test]
    fn listed_mixed_split_probe_reads_the_header_and_launch_uses_the_manifest_matched_source_set() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Split");
        let header = gguf_bytes(8192);
        write(&src.join(FIRST), &header);
        write(&src.join(LAST), b"last");
        let root = d.path().join("lib");
        let lib = Library::open(&root).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        // A separate physical, byte-identical library copy is enough for header facts; the exact launch accepts
        // it only by manifest verification and opens the complete adjacent source set.
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        assert_eq!(mixed.bytes_referenced, 4);
        let id = format!("{}/imported/{FIRST}", mixed.manifest_id);
        let path = listed_model_path_for(&root, &mixed.manifest_id, None, FIRST, &id, LibraryPathUse::Probe).unwrap();
        assert_eq!(path, mixed.model_dir.join(FIRST));
        assert_eq!(plinth_engines::gguf_meta::read_meta(&path).unwrap().context_length, Some(8192));
        assert_eq!(std::fs::read(&path).unwrap(), header);
        let launched = listed_model_path(&root, &mixed.manifest_id, None, FIRST, &id).unwrap();
        assert_eq!(launched, src.join(FIRST), "launch uses the complete source set after manifest verification");
        assert_eq!(std::fs::read(launched.with_file_name(LAST)).unwrap(), b"last");
        assert!(listed_model_path_for(&root, &mixed.manifest_id, Some("main"), FIRST, &id, LibraryPathUse::Probe).is_none());
        // A same-size replacement at the source fails the manifest check at launch while preview still reads the library copy.
        let mut changed = header.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        std::fs::write(src.join(FIRST), &changed).unwrap();
        assert_eq!(listed_model_path_for(&root, &mixed.manifest_id, None, FIRST, &id, LibraryPathUse::Probe).unwrap(), path);
        assert!(listed_model_path(&root, &mixed.manifest_id, None, FIRST, &id).is_none());
    }

    #[test]
    fn a_companion_does_not_bypass_the_mixed_split_missing_shard_guard() {
        const FIRST: &str = "m-00001-of-00003.gguf";
        const SECOND: &str = "m-00002-of-00003.gguf";
        const COMPANION: &str = "mmproj-F16.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("Split");
        write(&src.join(FIRST), &[1u8; 4096]);
        write(&src.join(SECOND), b"second");
        write(&src.join(COMPANION), b"vision");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        // A separate copy in the library plus the remaining referenced shard: a mixed, incomplete set.
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        assert_eq!(mixed.bytes_referenced, 12);
        let companion_id = format!("{}/imported/{COMPANION}", mixed.manifest_id);
        let main_id = format!("{}/imported/{FIRST}", mixed.manifest_id);
        let before: Vec<u8> = std::fs::read(mixed.model_dir.join(FIRST)).unwrap();
        let hashes = (sha256(&mixed.model_dir.join(FIRST)), sha256(&src.join(FIRST)), sha256(&src.join(SECOND)), sha256(&src.join(COMPANION)));
        assert!(listed_model_path(&library, &mixed.manifest_id, None, FIRST, &main_id).is_none());
        assert_eq!(
            listed_model_path_for(&library, &mixed.manifest_id, None, COMPANION, &companion_id, LibraryPathUse::Probe).unwrap(),
            mixed.model_dir.join(FIRST),
            "preview still names the main first shard"
        );
        assert!(
            listed_model_path(&library, &mixed.manifest_id, None, COMPANION, &companion_id).is_none(),
            "a companion redirect to the mixed main must keep the missing-shard refusal"
        );
        assert!(resolve_choice(&library, &mixed.manifest_id, None, COMPANION, Some(&companion_id)).1.is_none());
        assert_eq!(std::fs::read(mixed.model_dir.join(FIRST)).unwrap(), before);
        assert_eq!(hashes, (sha256(&mixed.model_dir.join(FIRST)), sha256(&src.join(FIRST)), sha256(&src.join(SECOND)), sha256(&src.join(COMPANION))));
        assert_eq!(std::fs::read(src.join(SECOND)).unwrap(), b"second");
        assert_eq!(std::fs::read(src.join(COMPANION)).unwrap(), b"vision");
    }

    #[test]
    fn the_legacy_lookup_never_redirects_to_a_same_sized_replacement() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("Split");
        write(&src.join(FIRST), b"first-byte");
        write(&src.join(LAST), b"last-bytes");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        // Replace the original source first shard with different bytes of the same length.
        write(&src.join(FIRST), b"other-byte");
        let library_first = mixed.model_dir.join(FIRST);
        let library_before = std::fs::read(&library_first).unwrap();
        let hashes = (sha256(&library_first), sha256(&src.join(FIRST)), sha256(&src.join(LAST)));
        let path = resolve_choice(&library, &mixed.manifest_id, None, FIRST, None).1;
        assert_eq!(path, Some(library_first.clone()), "the library copy stays selected, never a same-size replacement");
        assert_eq!(std::fs::read(&library_first).unwrap(), library_before);
        assert_eq!(std::fs::read(src.join(FIRST)).unwrap(), b"other-byte");
        assert_eq!(std::fs::read(src.join(LAST)).unwrap(), b"last-bytes");
        assert_eq!(hashes, (sha256(&library_first), sha256(&src.join(FIRST)), sha256(&src.join(LAST))));
    }

    #[test]
    fn a_hardlinked_first_shard_still_redirects_without_a_manifest() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("Split");
        write(&src.join(FIRST), b"first-byte");
        write(&src.join(LAST), b"last-bytes");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        std::fs::hard_link(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        assert_eq!(mixed.bytes_referenced, 10);
        let hashes = (sha256(&mixed.model_dir.join(FIRST)), sha256(&src.join(FIRST)), sha256(&src.join(LAST)));
        std::fs::remove_file(&mixed.manifest_path).unwrap();
        let path = resolve_choice(&library, &mixed.manifest_id, None, FIRST, None).1;
        assert_eq!(path, Some(src.join(FIRST)), "a hard link is the same file even when the old config has no manifest");
        assert_eq!(std::fs::read(mixed.model_dir.join(FIRST)).unwrap(), b"first-byte");
        assert_eq!(std::fs::read(src.join(FIRST)).unwrap(), b"first-byte");
        assert_eq!(std::fs::read(src.join(LAST)).unwrap(), b"last-bytes");
        assert_eq!(hashes, (sha256(&mixed.model_dir.join(FIRST)), sha256(&src.join(FIRST)), sha256(&src.join(LAST))));
    }

    #[test]
    fn independent_matching_first_shards_respect_the_cached_only_and_cached_or_fresh_modes() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("Split");
        write(&src.join(FIRST), b"first-byte");
        write(&src.join(LAST), b"last-bytes");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        let library_first = mixed.model_dir.join(FIRST);
        let source_first = src.join(FIRST);
        let englib = plinth_engines::Library::new(&library);
        let expected = plinth_core::hash::sha256_bytes(b"first-byte");
        let original_hashes = (sha256(&library_first), sha256(&source_first), sha256(&src.join(LAST)));
        assert_eq!(original_hashes, (expected.clone(), expected.clone(), sha256(&src.join(LAST))));
        assert!(plinth_engines::model_digest::known(&englib, &library_first).is_none());

        // Preview: CachedOnly has no record for the independent library copy, so it must keep that copy
        // without streaming model bytes or writing a digest.
        assert_eq!(find_model_path(&library, &mixed.manifest_id, FIRST), Some(library_first.clone()));
        assert!(plinth_engines::model_digest::known(&englib, &library_first).is_none(), "preview did not hash the model file");

        // Prepare: CachedOrFresh verifies both independent first shards against the manifest SHA and records them.
        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, source_first, "both copies match the manifest SHA");
        assert_eq!(plinth_engines::model_digest::known(&englib, &library_first).as_deref(), Some(expected.as_str()));
        assert_eq!(plinth_engines::model_digest::known(&englib, &source_first).as_deref(), Some(expected.as_str()));

        // Preview again: both digests are now cached, so CachedOnly can prove the alias without reading bytes.
        assert_eq!(find_model_path(&library, &mixed.manifest_id, FIRST), Some(source_first.clone()));
        assert_eq!(original_hashes, (sha256(&library_first), sha256(&source_first), sha256(&src.join(LAST))), "resolution never rewrites the originals");

        // A same-sized replacement cannot use the manifest as an alias, in Prepare or launch.
        write(&source_first, b"other-byte");
        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, library_first, "the replaced source copy does not match the manifest SHA");
        assert_eq!(resolve_choice(&library, &mixed.manifest_id, None, FIRST, None).1, Some(library_first.clone()));

        // Old configuration without the manifest: independent copies are not proven equal, so no redirect.
        write(&source_first, b"first-byte");
        std::fs::remove_file(&mixed.manifest_path).unwrap();
        assert_eq!(resolve_choice(&library, &mixed.manifest_id, None, FIRST, None).1, Some(library_first));
        assert_eq!(std::fs::read(source_first).unwrap(), b"first-byte");
        assert_eq!(std::fs::read(src.join(LAST)).unwrap(), b"last-bytes");
    }

    #[test]
    fn prepared_mixed_split_rejects_a_tampered_later_source_shard() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("Split");
        write(&src.join(FIRST), b"first-byte");
        write(&src.join(LAST), b"last-bytes");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        let library_first = mixed.model_dir.join(FIRST);
        let source_first = src.join(FIRST);
        let id = format!("{}/imported/{FIRST}", mixed.manifest_id);
        assert_eq!(resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap().path, source_first);
        assert_eq!(listed_model_path(&library, &mixed.manifest_id, None, FIRST, &id), Some(source_first.clone()));
        // The import manifest proves the first shard, but a later source shard is what the engine would read beside it.
        let mut changed = std::fs::read(src.join(LAST)).unwrap();
        changed[0] ^= 0x55;
        write(&src.join(LAST), &changed);
        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, library_first, "a tampered later source shard is never accepted for Prepare");
        assert_eq!(listed_model_path(&library, &mixed.manifest_id, None, FIRST, &id), None, "the exact row refuses the tampered source set at launch");
        assert_eq!(resolve_choice(&library, &mixed.manifest_id, None, FIRST, Some(&id)).1, None);
    }

    #[test]
    fn prepare_and_start_mixed_split_opens_the_source_set_and_keeps_the_selected_row_id() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("Split");
        write(&src.join(FIRST), b"first-byte");
        write(&src.join(LAST), b"last-bytes");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        // Independent byte-identical library copy (not a hardlink), with the import manifest's first-shard SHA-256.
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        let expected_source = src.join(FIRST);
        assert!(!same_file_identity(&mixed.model_dir.join(FIRST), &expected_source), "fixture uses an independent copy, not a hardlink");
        let row_id = format!("{}/imported/{}", mixed.manifest_id, FIRST);
        // Prepare phase: qeng's exact-row Fresh resolution accepts both manifest-matched copies.
        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::Fresh).unwrap();
        assert_eq!(prepared.path, expected_source, "Prepare selects the complete source set");
        assert_eq!(prepared.file, FIRST);
        let (launch_file, target_id) = prepared.launch_target(&mixed.manifest_id).unwrap();
        assert_eq!(launch_file, FIRST);
        assert_eq!(target_id, row_id, "the selected library row id is retained");
        assert_eq!(std::fs::read(prepared.path.with_file_name(LAST)).unwrap(), b"last-bytes");
        // Start phase: engine start_resolved opens the same exact row id and the adjacent complete source set.
        let started = resolve_choice(&library, &mixed.manifest_id, None, launch_file, Some(&target_id)).1
            .expect("Prepare & Start opens the complete source set for an independent matching first shard");
        assert_eq!(started, expected_source);
        assert_eq!(std::fs::read(started.with_file_name(LAST)).unwrap(), b"last-bytes");
        let recorded = crate::real::engine::launch_model_id(&library, &started, None, Some(&target_id));
        assert_eq!(recorded.as_deref(), Some(row_id.as_str()), "the instance keeps the selected library row id");
    }

    #[test]
    fn renamed_first_shard_mixed_import_is_selected_only_after_per_part_verification() {
        const FIRST: &str = "m-00001-of-00002-2.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("SplitRenamedFirst");
        write(&src.join(FIRST), &gguf_bytes(4096));
        write(&src.join(LAST), &gguf_bytes(8192));
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        let library_first = mixed.model_dir.join(FIRST);
        let source_first = src.join(FIRST);
        let source_last = src.join(LAST);
        let row_id = format!("{}/imported/{FIRST}", mixed.manifest_id);

        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, source_first, "a verified renamed first shard may use the complete source set");
        let started = resolve_choice(&library, &mixed.manifest_id, None, FIRST, Some(&row_id)).1
            .expect("the exact row opens the verified source set with a renamed first shard");
        assert_eq!(started, source_first);
        let opened = plinth_engines::ModelFiles::from_gguf(&started).unwrap();
        assert_eq!(opened.shards, vec![source_first.clone(), source_last.clone()], "the engine pairs the renamed first shard with its later shard");

        // Replacing the source's renamed first shard with other bytes of the same size must never be accepted.
        let mut changed = std::fs::read(&source_first).unwrap();
        *changed.last_mut().unwrap() ^= 0x55;
        write(&source_first, &changed);
        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, library_first, "a tampered renamed first source shard is refused; the verified library copy stays");
        assert_eq!(listed_model_path(&library, &mixed.manifest_id, None, FIRST, &row_id), None, "the exact row refuses the tampered renamed first source shard");
        assert_eq!(resolve_choice(&library, &mixed.manifest_id, None, FIRST, Some(&row_id)).1, None);
    }

    #[test]
    fn renamed_later_shard_mixed_import_is_found_and_verified_per_part() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002-2.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("SplitRenamedLast");
        let first_bytes = gguf_bytes(4096);
        let last_bytes = gguf_bytes(8192);
        write(&src.join(FIRST), &first_bytes);
        write(&src.join(LAST), &last_bytes);
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        let library_first = mixed.model_dir.join(FIRST);
        let source_first = src.join(FIRST);
        let source_last = src.join(LAST);
        let row_id = format!("{}/imported/{FIRST}", mixed.manifest_id);

        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, source_first, "a renamed referenced later shard still lets the source set open");
        assert_eq!(listed_model_path(&library, &mixed.manifest_id, None, FIRST, &row_id), Some(source_first.clone()));
        assert_eq!(resolve_choice(&library, &mixed.manifest_id, None, FIRST, Some(&row_id)).1, Some(source_first.clone()));
        let opened = plinth_engines::ModelFiles::from_gguf(&source_first).unwrap();
        assert_eq!(opened.shards, vec![source_first.clone(), source_last.clone()]);

        // A same-size replacement of the renamed later shard is refused; the library copy has no complete set beside it.
        let mut changed = last_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        write(&source_last, &changed);
        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, library_first, "a tampered renamed later shard is never accepted for Prepare");
        assert_eq!(listed_model_path(&library, &mixed.manifest_id, None, FIRST, &row_id), None, "the exact row refuses the tampered renamed later shard");
        assert_eq!(resolve_choice(&library, &mixed.manifest_id, None, FIRST, Some(&row_id)).1, None);

        // Two renamed copies of the later part and no plain one make the part ambiguous: never guess one.
        write(&source_last, &last_bytes);
        write(&src.join("m-00002-of-00002-3.gguf"), &last_bytes);
        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, library_first, "an ambiguous renamed later shard is refused");
        assert_eq!(listed_model_path(&library, &mixed.manifest_id, None, FIRST, &row_id), None, "the exact row refuses ambiguous renamed copies");
    }

    /// #364 severe: a downloader duplicate of a shard beside the plain-named shard is ignored by the engine's
    /// split opener (the plain name wins), so it must not make an otherwise complete model row unusable.
    #[test]
    fn renamed_duplicate_copy_does_not_block_a_complete_split_row() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        for (duplicate, source) in [
            ("m-00001-of-00002-2.gguf", FIRST),
            ("m-00002-of-00002-2.gguf", LAST),
        ] {
            let d = tempfile::tempdir().unwrap();
            let root = d.path().join("lib");
            let repo = "synthetic/Duplicate-Copy";
            let dir = root.join("models").join(repo).join("main");
            let first = dir.join(FIRST);
            let last = dir.join(LAST);
            write(&first, &gguf_bytes(4096));
            write(&last, &gguf_bytes(8192));
            write(&dir.join(duplicate), &std::fs::read(if source == FIRST { &first } else { &last }).unwrap());

            // The engine's own opener prefers the plain name and ignores the renamed duplicate.
            let opened = plinth_engines::ModelFiles::from_gguf(&first).unwrap_or_else(|e| panic!("{duplicate}: {e}"));
            assert_eq!(opened.shards, vec![first.clone(), last.clone()], "{duplicate}: the plain shards are paired");

            let row_id = format!("{repo}/main/{FIRST}");
            let prepared = resolve_model_file_with(&root, repo, None, FIRST, false, ShardCheck::CachedOrFresh)
                .unwrap_or_else(|| panic!("{duplicate}: an ordinary lookup still resolves the complete row"));
            assert_eq!(prepared.path, first, "{duplicate}: the ordinary lookup prefers the plain shard");
            let exact = resolve_listed_model_file(&root, repo, None, FIRST, &row_id, ShardCheck::CachedOrFresh)
                .unwrap_or_else(|| panic!("{duplicate}: the exact row refuses a complete model the engine opens"));
            assert_eq!(exact.path, first, "{duplicate}: Prepare keeps the exact row's plain first shard");
            assert_eq!(listed_model_path(&root, repo, None, FIRST, &row_id), Some(first.clone()), "{duplicate}: Prepare resolves the exact row");
            assert_eq!(resolve_choice(&root, repo, None, FIRST, Some(&row_id)).1, Some(first), "{duplicate}: Start resolves the exact row");
        }
    }

    /// A downloader-renamed first shard selected by its exact local row id is a legal member of the
    /// same split when the plain-named canonical copy exists. The engine's plain-name-first rule maps
    /// it uniquely to the canonical part; the mapping is accepted only for the same directory and
    /// only when both copies hold equivalent content. Missing files, changed bytes, ambiguity and
    /// later shards in another directory stay refused, and the selected row id is preserved.
    #[test]
    fn renamed_first_shard_beside_identical_canonical_copy_uses_unique_local_split_mapping() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let repo = "local/RenamedFirstCopy";
        let dir = root.join("models").join(repo).join("imported");
        let canonical = dir.join("m-00001-of-00002.gguf");
        let renamed = dir.join("m-00001-of-00002-2.gguf");
        let second = dir.join("m-00002-of-00002.gguf");
        let first_bytes = gguf_bytes(4096);
        let second_bytes = gguf_bytes(8192);
        write(&canonical, &first_bytes);
        write(&renamed, &first_bytes);
        write(&second, &second_bytes);
        let rel = "m-00001-of-00002-2.gguf";
        let id = format!("{repo}/imported/{rel}");

        let exact = resolve_listed_model_file(&root, repo, None, rel, &id, ShardCheck::CachedOrFresh)
            .expect("a renamed first shard with an identical canonical sibling is a legal exact local row");
        assert_eq!(exact.path, canonical, "the engine's plain-name-first resolver chooses the canonical part");
        assert_eq!(exact.file, rel, "the selected listed file keeps its row identity");
        assert_eq!(exact.launch_target(repo), Some((rel, id.clone())));
        assert_eq!(resolve_choice(&root, repo, None, rel, Some(&id)).1, Some(canonical.clone()));
        assert_eq!(crate::real::engine::launch_model_id(&root, &canonical, None, Some(&id)).as_deref(), Some(id.as_str()));
        assert_eq!(plinth_engines::ModelFiles::from_gguf(&canonical).unwrap().shards, vec![canonical.clone(), second.clone()]);

        // A differently named copy is not an alias when its bytes differ, even at the same size.
        let mut changed = first_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        write(&canonical, &changed);
        assert!(resolve_listed_model_file(&root, repo, None, rel, &id, ShardCheck::Fresh).is_none(), "changed canonical bytes are not the selected renamed shard");
        assert!(resolve_choice(&root, repo, None, rel, Some(&id)).1.is_none());
        write(&canonical, &first_bytes);

        // Missing selected renamed file never falls back to the canonical or a near name.
        std::fs::remove_file(&renamed).unwrap();
        assert!(resolve_listed_model_file(&root, repo, None, rel, &id, ShardCheck::CachedOrFresh).is_none(), "a missing selected file is refused, not substituted");
        write(&renamed, &first_bytes);

        // Without the canonical copy the renamed first shard is itself the engine's unique part.
        std::fs::remove_file(&canonical).unwrap();
        let alone = resolve_listed_model_file(&root, repo, None, rel, &id, ShardCheck::CachedOrFresh).expect("the unique renamed shard resolves when no plain copy exists");
        assert_eq!(alone.path, renamed);
        // Two renamed copies and no plain name are ambiguous.
        write(&dir.join("m-00001-of-00002-3.gguf"), &first_bytes);
        assert!(resolve_listed_model_file(&root, repo, None, rel, &id, ShardCheck::CachedOrFresh).is_none(), "two renamed first shards without a plain one are ambiguous");
        write(&canonical, &first_bytes);
        std::fs::remove_file(dir.join("m-00001-of-00002-3.gguf")).unwrap();

        // A missing later part refuses the whole exact row.
        std::fs::remove_file(&second).unwrap();
        assert!(resolve_listed_model_file(&root, repo, None, rel, &id, ShardCheck::CachedOrFresh).is_none(), "the complete later shards are required");
        write(&second, &second_bytes);

        // Nested directories keep their own boundary: a sibling quant folder never lends its second shard.
        let nested_repo = "local/RenamedNestedCopy";
        let nested = root.join("models").join(nested_repo).join("imported").join("nested").join("Q4_K_M");
        let nested_rel = "nested/Q4_K_M/m-00001-of-00002-2.gguf";
        let nested_id = format!("{nested_repo}/imported/{nested_rel}");
        write(&nested.join("m-00001-of-00002.gguf"), &first_bytes);
        write(&nested.join("m-00001-of-00002-2.gguf"), &first_bytes);
        write(&nested.join("m-00002-of-00002.gguf"), &second_bytes);
        let nested_ok = resolve_listed_model_file(&root, nested_repo, None, nested_rel, &nested_id, ShardCheck::CachedOrFresh)
            .expect("the identical canonical alias resolves inside its own nested directory");
        assert_eq!(nested_ok.path, nested.join("m-00001-of-00002.gguf"));
        std::fs::create_dir_all(nested.parent().unwrap().join("Q6_K")).unwrap();
        std::fs::rename(nested.join("m-00002-of-00002.gguf"), nested.parent().unwrap().join("Q6_K").join("m-00002-of-00002.gguf")).unwrap();
        assert!(resolve_listed_model_file(&root, nested_repo, None, nested_rel, &nested_id, ShardCheck::CachedOrFresh).is_none(), "a sibling directory cannot complete the split");
    }

    #[test]
    fn launch_fresh_check_ignores_a_stale_matching_cached_digest() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("elsewhere").join("Split");
        let original_bytes = vec![b'a'; 512 * 1024];
        write(&src.join(FIRST), &original_bytes);
        write(&src.join(LAST), b"last-bytes");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let original = lib.import_folder_with(cas, &src, &sink).unwrap();
        std::fs::copy(src.join(FIRST), original.model_dir.join(FIRST)).unwrap();
        let cas = plinth_core::cas::Cas::open_with_linker(lib.store_dir(), Box::new(CrossVolume)).unwrap();
        let mixed = lib.import_folder_with(cas, &src, &sink).unwrap();
        let library_first = mixed.model_dir.join(FIRST);
        let source_first = src.join(FIRST);
        let expected = sha256(&source_first);

        let prepared = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(prepared.path, source_first);

        // Edit an unsampled middle region in place, keep the same length, and restore the recorded mtime so the cache
        // (size + time + sampled witness) still claims the old hash while the bytes differ.
        let old_time = std::fs::metadata(&source_first).unwrap().modified().unwrap();
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&source_first).unwrap();
            f.seek(SeekFrom::Start(128 * 1024)).unwrap();
            f.write_all(&[b'b'; 4096]).unwrap();
            f.sync_all().unwrap();
        }
        std::fs::File::options().write(true).open(&source_first).unwrap().set_modified(old_time).unwrap();
        assert_ne!(sha256(&source_first), expected, "the source bytes changed");
        let englib = plinth_engines::Library::new(&library);
        assert_eq!(plinth_engines::model_digest::known(&englib, &source_first).as_deref(), Some(expected.as_str()), "the cache key still matches the stale record");

        // CachedOrFresh trusts the cache; launch uses Fresh and must read the bytes again.
        let cached = resolve_model_file_with(&library, &mixed.manifest_id, None, FIRST, false, ShardCheck::CachedOrFresh).unwrap();
        assert_eq!(cached.path, source_first, "cached mode documents why launch needs a fresh check");
        let hashes = (sha256(&library_first), sha256(&source_first), sha256(&src.join(LAST)));
        let launched = resolve_choice(&library, &mixed.manifest_id, None, FIRST, None).1;
        assert_eq!(launched, Some(library_first.clone()), "launch must not trust the stale digest");
        assert_eq!(sha256(&library_first), expected);
        assert_ne!(sha256(&source_first), expected);
        assert_eq!(std::fs::read(src.join(LAST)).unwrap(), b"last-bytes");
        assert_eq!(hashes, (sha256(&library_first), sha256(&source_first), sha256(&src.join(LAST))));
    }

    #[test]
    fn same_volume_split_stays_in_the_library_and_keeps_the_original_files() {
        const FIRST: &str = "m-00001-of-00002.gguf";
        const LAST: &str = "m-00002-of-00002.gguf";
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let src = root.join("Split");
        write(&src.join(FIRST), b"first-byte");
        write(&src.join(LAST), b"last-bytes");
        let library = root.join("lib");
        let lib = Library::open(&library).unwrap();
        let sink = plinth_runtime::progress::NullSink;
        let rep = lib.import_folder(&src, &sink).unwrap();
        assert_eq!(rep.bytes_referenced, 0);
        let library_first = rep.model_dir.join(FIRST);
        let hashes = (sha256(&library_first), sha256(&src.join(FIRST)), sha256(&src.join(LAST)));
        assert_eq!(resolve_choice(&library, &rep.manifest_id, None, FIRST, None).1, Some(library_first.clone()));
        let id = format!("{}/imported/{FIRST}", rep.manifest_id);
        assert_eq!(listed_model_path(&library, &rep.manifest_id, None, FIRST, &id), Some(library_first));
        assert_eq!(std::fs::read(src.join(FIRST)).unwrap(), b"first-byte");
        assert_eq!(std::fs::read(src.join(LAST)).unwrap(), b"last-bytes");
        assert_eq!(hashes, (sha256(&rep.model_dir.join(FIRST)), sha256(&src.join(FIRST)), sha256(&src.join(LAST))));
    }

    /// The smallest GGUF header Plinth reads: the signature, version 3, no tensors, and the architecture it is of.
    fn minimal_gguf() -> Vec<u8> {
        minimal_gguf_arch("qwen3")
    }

    fn minimal_gguf_arch(arch: &str) -> Vec<u8> {
        let mut b: Vec<u8> = b"GGUF".to_vec();
        let u32le = |b: &mut Vec<u8>, n: u32| b.extend_from_slice(&n.to_le_bytes());
        let u64le = |b: &mut Vec<u8>, n: u64| b.extend_from_slice(&n.to_le_bytes());
        let s = |b: &mut Vec<u8>, v: &str| {
            u64le(b, v.len() as u64);
            b.extend_from_slice(v.as_bytes());
        };
        u32le(&mut b, 3);
        u64le(&mut b, 0);
        u64le(&mut b, 2);
        s(&mut b, "general.architecture");
        u32le(&mut b, 8);
        s(&mut b, arch);
        s(&mut b, &format!("{arch}.block_count"));
        u32le(&mut b, 4);
        u32le(&mut b, 32);
        b
    }

    fn structured_gguf(arch: &str, kind: Option<&str>, blocks: Option<u32>, nextn: Option<u32>, tensors: &[&str]) -> Vec<u8> {
        fn s(b: &mut Vec<u8>, v: &str) {
            b.extend((v.len() as u64).to_le_bytes());
            b.extend(v.as_bytes());
        }
        let mut kvs: Vec<(String, u32, Vec<u8>)> = Vec::new();
        if let Some(kind) = kind {
            let mut v = Vec::new();
            s(&mut v, kind);
            kvs.push(("general.type".into(), 8, v));
        }
        let mut v = Vec::new();
        s(&mut v, arch);
        kvs.push(("general.architecture".into(), 8, v));
        if let Some(blocks) = blocks {
            kvs.push((format!("{arch}.block_count"), 4, blocks.to_le_bytes().to_vec()));
        }
        if let Some(nextn) = nextn {
            kvs.push((format!("{arch}.nextn_predict_layers"), 4, nextn.to_le_bytes().to_vec()));
        }
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((tensors.len() as u64).to_le_bytes());
        out.extend((kvs.len() as u64).to_le_bytes());
        for (key, t, value) in &kvs {
            s(&mut out, key);
            out.extend(t.to_le_bytes());
            out.extend(value);
        }
        for name in tensors {
            s(&mut out, name);
            out.extend(1u32.to_le_bytes());
            out.extend(4u64.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
        }
        out
    }

    /// The reported Windows layout: a full MTP-named model and its projector import as one model; the listing labels
    /// the model `model` and the projector `mmproj`, the size counts the model only, selecting either prepares the
    /// model, a saved profile reloads for that model, and the full model is not paired as its own draft.
    #[tokio::test]
    async fn an_mtp_named_full_model_lists_and_reselects_consistently() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let src = d.path().join("Qwen3.8-27B-TBrill-TurboFCFusion-735-882-Here-Uncen-NEO-CODER-MAX-MTP-Q8_0");
        let model_name = "Qwen3.8-27B-TBrill-TurboFCFusion-735-882-Here-Uncen-NEO-CODER-MAX-MTP-Q8_0.gguf";
        write(
            &src.join(model_name),
            &structured_gguf("qwen35", Some("model"), Some(65), Some(1), &["token_embd.weight", "output.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        );
        write(&src.join("mmproj-BF16.gguf"), &structured_gguf("clip", Some("mmproj"), None, None, &["mm.0.weight"]));
        let before = (std::fs::read(src.join(model_name)).unwrap(), std::fs::read(src.join("mmproj-BF16.gguf")).unwrap());
        let lib = Library::open(&library).unwrap();
        let rep = lib.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        let model = rep.model_dir.join(model_name);
        let projector = rep.model_dir.join("mmproj-BF16.gguf");
        assert!(model.is_file() && projector.is_file());

        let listed = list(&library);
        assert_eq!(listed.len(), 1, "{listed:?}");
        let files = listed[0]["files"].as_array().unwrap();
        let by = |name: &str| files.iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no {name} in {files:?}"));
        assert_eq!(by(model_name)["kind"], "model");
        assert_eq!(by("mmproj-BF16.gguf")["kind"], "mmproj");
        let model_size = std::fs::metadata(rep.model_dir.join(model_name)).unwrap().len() as f64 / 1e9;
        assert!((listed[0]["size_gb"].as_f64().unwrap() - model_size).abs() < 1e-9, "only the model counts in the row size: {}", listed[0]);

        let repo = "local/Qwen3.8-27B-TBrill-TurboFCFusion-735-882-Here-Uncen-NEO-CODER-MAX-MTP-Q8_0";
        assert_eq!(find_model_path(&library, repo, ""), Some(model.clone()));
        assert_eq!(find_model_path(&library, repo, model_name), Some(model.clone()));
        assert_eq!(find_model_path(&library, repo, "mmproj-BF16.gguf"), Some(model.clone()), "a projector selection prepares the full model");
        let model_id = format!("{repo}/imported/{model_name}");
        let projector_id = format!("{repo}/imported/mmproj-BF16.gguf");
        assert_eq!(resolve_choice(&library, repo, None, model_name, Some(&model_id)).1, Some(model.clone()));
        assert_eq!(resolve_choice(&library, repo, None, "mmproj-BF16.gguf", Some(&projector_id)).1, Some(model.clone()));

        // Saved settings and launch resolution use the same model file and do not turn it into a draft.
        let eng_lib = plinth_engines::Library::new(&library);
        let store = plinth_engines::modelmeta::ModelStore::new(&eng_lib);
        let mut profile = plinth_engines::modelmeta::LaunchProfile::new("mtp-full");
        profile.context = Some(12_288);
        store.save_profile(&model_id, profile).unwrap();
        store.set_default_profile(&model_id, Some("mtp-full")).unwrap();
        assert_eq!(store.get(&model_id).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["mtp-full"]);
        let params = d.path().join("params");
        let launch = plinth_engines::modelmeta::resolve_launch_with_params(&eng_lib, &model_id, None, false, Some(&params)).unwrap();
        assert_eq!(launch.model_path, model);
        assert_eq!(launch.options.context, Some(12_288));
        assert_eq!(plinth_engines::draft::sibling(&model), None, "the full model is not its own draft");
        let side = plinth_engines::adapter::SideInputs::for_engine(plinth_engines::EngineId::LlamaCpp);
        assert_eq!(plinth_engines::modelmeta::resolve_draft_with(&eng_lib, None, side, &model, None).unwrap(), None);
        let model_files = plinth_engines::ModelFiles::open(&model).unwrap();
        let opts = plinth_engines::LaunchOptions::default();
        let inputs = plinth_engines::inputs::ResolvedInputs::resolve(&model_files, &opts, side).unwrap();
        assert_eq!(inputs.projector(), Some(projector.as_path()), "the launch pairs the projector beside the model");
        assert!(inputs.draft().is_none(), "the main model is not passed back as a draft");

        // The gateway listing sees the same model, with its projector.
        let models = plinth_engines::manage::list_library_models(&eng_lib);
        let row = models.iter().find(|m| m.id.ends_with(model_name)).unwrap_or_else(|| panic!("no gateway model in {models:?}"));
        assert!(row.vision, "the projector beside it is paired: {row:?}");

        // The app card names the model, not the projector or a draft.
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());
        let card = local_card(&app, repo).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["files"][0]["name"], model_name, "{card}");
        assert_eq!(card["files"][0]["verdict"]["engine"], "llama_cpp", "{card}");
        assert_eq!(std::fs::read(src.join(model_name)).unwrap(), before.0);
        assert_eq!(std::fs::read(src.join("mmproj-BF16.gguf")).unwrap(), before.1);
    }

    /// A true draft beside the base stays a companion (draft kind, not counted in the model size), a selection of
    /// either resolves to the base, and Auto drafting still pairs the true draft rather than the model.
    #[tokio::test]
    async fn a_true_draft_beside_the_base_keeps_its_role_and_pairs_for_launch() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let src = d.path().join("BaseAndDraft");
        let base = "Qwen3.8-27B-Q4_K_M.gguf";
        let draft = "Qwen3.8-27B-MTP-Q8_0.gguf";
        write(&src.join(base), &structured_gguf("qwen35", Some("model"), Some(32), Some(1), &["blk.0.attn_q.weight", "blk.31.nextn.eh_proj.weight"]));
        write(&src.join(draft), &structured_gguf("qwen35", None, Some(1), Some(1), &["blk.0.nextn.eh_proj.weight", "blk.0.nextn.enorm.weight"]));
        let lib = Library::open(&library).unwrap();
        let rep = lib.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        let base_path = rep.model_dir.join(base);
        let draft_path = rep.model_dir.join(draft);
        let listed = list(&library);
        let files = listed[0]["files"].as_array().unwrap();
        let kind = |name: &str| files.iter().find(|f| f["name"] == name).unwrap()["kind"].clone();
        assert_eq!(kind(base), "model");
        assert_eq!(kind(draft), "draft");
        let repo = "local/BaseAndDraft";
        assert_eq!(find_model_path(&library, repo, base), Some(base_path.clone()));
        assert_eq!(find_model_path(&library, repo, draft), Some(base_path.clone()));
        assert_eq!(find_model_path(&library, repo, ""), Some(base_path.clone()));
        assert_eq!(plinth_engines::draft::sibling(&base_path), Some(draft_path.clone()));
        let eng_lib = plinth_engines::Library::new(&library);
        let side = plinth_engines::adapter::SideInputs::for_engine(plinth_engines::EngineId::LlamaCpp);
        assert_eq!(plinth_engines::modelmeta::resolve_draft_with(&eng_lib, None, side, &base_path, None).unwrap(), Some(draft_path.clone()));
        assert_eq!(plinth_engines::draft::sibling(&draft_path), None, "a draft is not paired with itself");
    }

    /// Issue #378: an unpinned selection with `main` and `v2` holding the same file reads `main` (the backend's
    /// find_model_path rule), and the launch file that start reads is main's. A file written for v2 (the row the newest
    /// listing shows first) is not silently applied to the main start, and the context it states reaches the Strata
    /// plan unchanged. Together with the UI test, this pins the identity the parameters page must name.
    #[test]
    fn a_revisionless_main_and_v2_file_keeps_the_main_launch_file_the_start_reads() {
        use plinth_engines::{EngineId, PresetId};
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let repo = "acme/versions";
        let file = "model-Q4_K_M.gguf";
        let main = library.join("models").join("acme").join("versions").join("main");
        let v2 = library.join("models").join("acme").join("versions").join("v2");
        write(&main.join(file), &minimal_gguf());
        write(&v2.join(file), &minimal_gguf());
        // The listing shows v2 first (a newer folder), but an unpinned start reads main.
        assert_eq!(find_model_path(&library, repo, file), Some(main.join(file)), "the start reads main");
        assert_eq!(find_model_path(&library, repo, ""), Some(main.join(file)), "the models page's ask reads main too");
        // A v2 folder has no revision in the listing: it is an unpinned name, not an explicit version. The backend's
        // explicit-revision path only accepts a commit, so v2 is the versionless entry this fix handles; the exact
        // folder lookup can name it, but the start's pinned path cannot. (Explicit v2 support would be a backend
        // contract change, not a UI choice; this is the evidence for the only-versionless case.)
        assert_eq!(find_pinned_model_path(&library, repo, "v2", file), None, "v2 is not a pinned revision");
        assert_eq!(find_model_path_at(&library, repo, Some("v2"), file), Some(v2.join(file)), "the exact folder lookup sees it");
        let (_, _, id) = super::super::hub::split_model_path(&library, &main.join(file)).unwrap();
        assert_eq!(id, format!("acme/versions/main/{file}"));
        let params = d.path().join("params");
        let files = plinth_engines::launchfile::LaunchFiles::new(&params);
        for (rev, ctx) in [("main", 6144), ("v2", 4096)] {
            let model_id = format!("acme/versions/{rev}/{file}");
            let p = files.path_for(&model_id).unwrap();
            write(&p, serde_json::json!({
                "schemaVersion": 1, "model": model_id, "engine": "strata", "preset": "balanced", "context": ctx
            }).to_string().as_bytes());
        }
        let lib = plinth_engines::Library::new(&library);
        let launch = plinth_engines::modelmeta::resolve_launch_with_params(&lib, &id, None, false, Some(&params)).unwrap();
        assert_eq!(launch.engine, EngineId::Strata);
        assert_eq!(launch.options.context, Some(6144), "main's launch file is the one this start reads");
        // A launch for the v2 row is its own file, not the main one: the page must not save there for a main start.
        let v2_id = format!("acme/versions/v2/{file}");
        let v2_launch = plinth_engines::modelmeta::resolve_launch_with_params(&lib, &v2_id, None, false, Some(&params)).unwrap();
        assert_eq!(v2_launch.options.context, Some(4096));
        // The explicit length is not clamped or re-sized: the Strata GGUF plan carries it as --max-context.
        let model = plinth_engines::types::ModelFiles::from_gguf(&main.join(file)).unwrap();
        let hw = plinth_engines::hardware::HardwareFacts::default();
        let tuning = plinth_engines::control::EngineTuning::for_engine(EngineId::Strata, &launch.options, &hw);
        assert_eq!(plinth_engines::control::engine_context_on(PresetId::Balanced, &launch.options, &model, &hw, &tuning, None, None), 6144);
    }

    /// A folder whose name has a space is an ordinary model of this PC: the card of `local/Qwen3 8B` is built from its files, with
    /// the folder name read as it is (issue #39).
    #[tokio::test]
    async fn a_local_folder_whose_name_has_a_space_is_carded() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Qwen3 8B").join("imported");
        write(&rev.join("Qwen3-8B-Q4_K_M.gguf"), &minimal_gguf());
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());

        let card = local_card(&app, "local/Qwen3 8B").await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["repo"], "local/Qwen3 8B", "{card}");
        assert_eq!(card["files"][0]["name"], "Qwen3-8B-Q4_K_M.gguf", "{card}");
        assert_eq!(card["files"][0]["verdict"]["engine"], "llama_cpp", "{card}");
        assert_eq!(find_model_path(&library, "local/Qwen3 8B", "Qwen3-8B-Q4_K_M.gguf"), Some(rev.join("Qwen3-8B-Q4_K_M.gguf")));
    }

    /// A version 2 `.basalt` container whose `meta` section states `qwen4exp.context_length` (no tensors, no engine).
    fn basalt_pack(ctx: u64) -> Vec<u8> {
        let meta = serde_json::to_vec(&serde_json::json!({
            "format": "basalt", "version": 2,
            "gguf_kv": { "general.architecture": "qwen4exp", "qwen4exp.context_length": ctx, "qwen4exp.block_count": 41 }
        }))
        .unwrap();
        let mut b: Vec<u8> = Vec::new();
        b.extend_from_slice(b"BASALTMF");
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&((64 * 1024 + meta.len()) as u64).to_le_bytes());
        b.extend_from_slice(&[0u8; 40]);
        let mut name = [0u8; 64];
        name[..4].copy_from_slice(b"meta");
        b.extend_from_slice(&name);
        b.extend_from_slice(&(64u64 * 1024).to_le_bytes());
        b.extend_from_slice(&(meta.len() as u64).to_le_bytes());
        b.extend_from_slice(&[0u8; 48]);
        b.resize(64 * 1024, 0);
        b.extend_from_slice(&meta);
        b
    }

    /// The repository, file and commits of the native-pack regression below: the same file name at two revisions of one
    /// repository, and a second commit that replaces the first.
    const PACK_FILE: &str = "Qwen4-35B-A3B-abliterated-NVFP4.basalt";
    const PACK_REPO: &str = "SC117/repo";
    const PACK_COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const PACK_COMMIT_2: &str = "89abcdef0123456789abcdef0123456789abcdef";

    /// The native-pack folder of one commit: `models/<owner>/<repo>/<commit>-<sha256(file)[..16]>/`, the layout
    /// `native_hub::model_dir` publishes and [`list`] keys its row by.
    fn pack_folder(library: &Path, commit: &str, file: &str) -> PathBuf {
        let suffix = plinth_core::hash::sha256_bytes(file.as_bytes());
        library.join("models").join("SC117").join("repo").join(format!("{commit}-{}", &suffix[..16]))
    }

    /// A real import of a folder holding one pack: the bytes go into the store and `models/local/<folder>/` holds a
    /// link to them. Returns the blob's SHA-256, which a later download of the same published bytes hits in the store.
    fn imported_pack(lib: &Library, src: &Path, file: &str, ctx: u64) -> String {
        write(&src.join(file), &basalt_pack(ctx));
        let rep = lib.import_folder(src, &plinth_runtime::progress::NullSink).unwrap();
        let imported = rep.files.iter().find(|f| f.path == file).unwrap_or_else(|| panic!("{file} was imported: {rep:?}"));
        let link = imported.materialized.clone().expect("the same volume: a link in the library");
        assert_eq!(
            plinth_runtime::filelock::identity_of(&link).unwrap(),
            plinth_runtime::filelock::identity_of(&src.join(file)).unwrap(),
            "the imported model is the source bytes, not a second copy"
        );
        imported.sha256.clone()
    }

    /// The download of a pinned commit whose bytes the store already holds: the file appears in the native-pack folder
    /// by hard link (a store hit, no second copy), next to the manifest the publisher wrote.
    fn downloaded_pack(lib: &Library, library: &Path, commit: &str, file: &str, sha256: &str) -> PathBuf {
        let dir = pack_folder(library, commit, file);
        let dest = dir.join(file);
        let got = lib.open_cas().unwrap().materialize(sha256, &dest, plinth_core::cas::CopyPolicy::forbid()).unwrap();
        assert!(
            matches!(got.placement, plinth_core::cas::Placement::Hardlinked | plinth_core::cas::Placement::AlreadyPresent),
            "a store hit links the bytes instead of copying them: {got:?}"
        );
        let size = std::fs::metadata(&dest).unwrap().len();
        let variant = plinth_core::manifest::Variant {
            schema: plinth_core::manifest::MANIFEST_SCHEMA,
            id: format!("{PACK_REPO}@{commit}:{file}"),
            family: "qwen4exp".into(),
            variant: plinth_core::manifest::VariantTag::Custom,
            name: file.into(),
            engines: vec!["basalt".into()],
            files: vec![plinth_core::manifest::ManifestFile {
                path: file.into(),
                role: plinth_core::manifest::Role::Weights,
                size,
                sha256: sha256.into(),
                shared: false,
            }],
        };
        variant.save(&dir.join(plinth_runtime::library::MANIFEST_FILE)).unwrap();
        dest
    }

    /// Issue #279, the flow the review found broken: a real import, then a pinned download of the same repository whose
    /// bytes the store already holds, then a fresh start that asks with the revision its own library row states. The
    /// row's revision is the commit; the bytes are in the folder named `<commit>-<key>`, and the probe must read that
    /// very file — the imported copy answers 1,048,576 and so must the download, while `main`'s file of the same name
    /// keeps its own 32,768.
    #[tokio::test]
    async fn a_downloaded_native_pack_answers_for_the_revision_its_row_names() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let lib = Library::open(&library).unwrap();

        // 1) the person's own copy, through the real importer
        let sha_1m = imported_pack(&lib, &d.path().join("mine").join("Qwen4 35B"), PACK_FILE, 1_048_576);
        // 2) the bytes `main` publishes for the same file name, imported as well so the store holds them too
        let sha_32k = imported_pack(&lib, &d.path().join("mine").join("Qwen4 35B main"), PACK_FILE, 32_768);
        // 3) the pinned download: a store hit, linked into the native-pack folder, and `main`'s own folder
        let dest = downloaded_pack(&lib, &library, PACK_COMMIT, PACK_FILE, &sha_1m);
        let on_main = library.join("models").join("SC117").join("repo").join("main").join(PACK_FILE);
        lib.open_cas().unwrap().materialize(&sha_32k, &on_main, plinth_core::cas::CopyPolicy::forbid()).unwrap();

        // 4) a fresh start: a new app reads the library from disk, and the row says which revision it is
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());
        let rows = list(&library);
        let row = rows.iter().find(|r| r["repo"] == PACK_REPO && r["revision"] == PACK_COMMIT).unwrap_or_else(|| panic!("the downloaded pack is a row: {rows:?}"));
        assert_eq!(row["source"], "download", "{row}");
        assert_eq!(row["files"][0]["name"], PACK_FILE, "{row}");
        let folder = pack_folder(&library, PACK_COMMIT, PACK_FILE);
        assert_eq!(row["files"][0]["id"], format!("{PACK_REPO}/{}/{PACK_FILE}", folder.file_name().unwrap().to_str().unwrap()), "the file id names the folder the bytes are in: {row}");

        // the row's own revision and file answer from that very file
        let probe = library_probe(&app, PACK_REPO, row["revision"].as_str(), Some(PACK_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(probe["ctx_train"], 1_048_576, "{probe}");
        assert_eq!(probe["ctx_source"], "native_pack_header", "{probe}");
        assert_eq!(find_model_path_at(&library, PACK_REPO, Some(PACK_COMMIT), PACK_FILE), Some(dest.clone()), "the lookup returns the file in the commit-key folder");
        // with no file named, the row's own weights file is the answer (the models page asks that way)
        let first = library_probe(&app, PACK_REPO, Some(PACK_COMMIT), None).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(first["ctx_train"], 1_048_576, "{first}");

        // the same file name on `main` is another model and keeps its own length
        let main = library_probe(&app, PACK_REPO, Some("main"), Some(PACK_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(main["ctx_train"], 32_768, "{main}");
        assert_eq!(find_model_path_at(&library, PACK_REPO, Some("main"), PACK_FILE), Some(on_main.clone()));
        // and the import the person made answers for itself
        let local = library_probe(&app, "local/Qwen4 35B", None, Some(PACK_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(local["ctx_train"], 1_048_576, "{local}");
        // the download is a link to the imported bytes, not a second copy
        assert_eq!(
            plinth_runtime::filelock::identity_of(&dest).unwrap(),
            plinth_runtime::filelock::identity_of(&library.join("models").join("local").join("Qwen4 35B").join("imported").join(PACK_FILE)).unwrap(),
            "hash reuse produced another link to the same file"
        );
    }

    /// Issue #279: a commit that is not here is an error, never another revision's file and never `main`'s. An old
    /// version still on disk answers only for its own commit, and when the repository has moved on to another commit the
    /// old one is not answered from the new folder either.
    #[tokio::test]
    async fn a_missing_or_replaced_commit_is_never_answered_from_another_revision() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let lib = Library::open(&library).unwrap();
        let sha_1m = imported_pack(&lib, &d.path().join("mine").join("One"), PACK_FILE, 1_048_576);
        let sha_256k = imported_pack(&lib, &d.path().join("mine").join("Two"), PACK_FILE, 262_144);
        let sha_32k = imported_pack(&lib, &d.path().join("mine").join("Three"), PACK_FILE, 32_768);
        let first = downloaded_pack(&lib, &library, PACK_COMMIT, PACK_FILE, &sha_1m);
        let on_main = library.join("models").join("SC117").join("repo").join("main").join(PACK_FILE);
        lib.open_cas().unwrap().materialize(&sha_32k, &on_main, plinth_core::cas::CopyPolicy::forbid()).unwrap();
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());
        let missing = "ffffffffffffffffffffffffffffffffffffffff";

        // a commit that was never here: an error, and no substitution of main's file of the same name
        assert!(library_probe(&app, PACK_REPO, Some(missing), Some(PACK_FILE)).await.is_err());
        assert_eq!(find_model_path_at(&library, PACK_REPO, Some(missing), PACK_FILE), None);
        assert_eq!(find_model_path_at(&library, PACK_REPO, Some(missing), ""), None);

        // an old version beside a newer one: each answers for its own commit, with its own bytes
        let second = downloaded_pack(&lib, &library, PACK_COMMIT_2, PACK_FILE, &sha_256k);
        let old = library_probe(&app, PACK_REPO, Some(PACK_COMMIT), Some(PACK_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(old["ctx_train"], 1_048_576, "the old commit answers with its own file: {old}");
        let new = library_probe(&app, PACK_REPO, Some(PACK_COMMIT_2), Some(PACK_FILE)).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(new["ctx_train"], 262_144, "the new commit answers with its own file: {new}");
        assert_eq!(find_model_path_at(&library, PACK_REPO, Some(PACK_COMMIT), PACK_FILE), Some(first.clone()));
        assert_eq!(find_model_path_at(&library, PACK_REPO, Some(PACK_COMMIT_2), PACK_FILE), Some(second.clone()));
        assert_eq!(library_probe(&app, PACK_REPO, Some("main"), Some(PACK_FILE)).await.unwrap()["ctx_train"], 32_768, "main is still its own model");

        // the repository moved on: the old commit's folder is gone, so the old revision is an error — never the new
        // commit's file and never main's
        std::fs::remove_dir_all(first.parent().unwrap()).unwrap();
        assert!(library_probe(&app, PACK_REPO, Some(PACK_COMMIT), Some(PACK_FILE)).await.is_err(), "a replaced commit is not answered from the one that replaced it");
        assert_eq!(find_model_path_at(&library, PACK_REPO, Some(PACK_COMMIT), PACK_FILE), None);
        assert_eq!(library_probe(&app, PACK_REPO, Some(PACK_COMMIT_2), Some(PACK_FILE)).await.unwrap()["ctx_train"], 262_144);
        assert_eq!(library_probe(&app, PACK_REPO, Some("main"), Some(PACK_FILE)).await.unwrap()["ctx_train"], 32_768);
    }

    /// Issue #279: an ask names folders of this library and nothing else. A repo, revision or file that is not one name
    /// inside `models/<owner>/<repo>/` — a separator, a drive, `.` or `..` — is refused before anything is read.
    #[test]
    fn a_lookup_never_leaves_the_folder_it_names() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let on_main = library.join("models").join("SC117").join("repo").join("main");
        write(&on_main.join(PACK_FILE), &basalt_pack(32_768));
        let outside = d.path().join("outside");
        write(&outside.join(PACK_FILE), &basalt_pack(4_096));
        // a native-pack folder whose manifest names the file, for the file-escape checks below
        let dir = pack_folder(&library, PACK_COMMIT, PACK_FILE);
        write(&dir.join(PACK_FILE), &basalt_pack(1_048_576));
        let variant = plinth_core::manifest::Variant {
            schema: plinth_core::manifest::MANIFEST_SCHEMA,
            id: format!("{PACK_REPO}@{PACK_COMMIT}:{PACK_FILE}"),
            family: "qwen4exp".into(),
            variant: plinth_core::manifest::VariantTag::Custom,
            name: PACK_FILE.into(),
            engines: vec!["basalt".into()],
            files: vec![plinth_core::manifest::ManifestFile {
                path: PACK_FILE.into(),
                role: plinth_core::manifest::Role::Weights,
                size: std::fs::metadata(dir.join(PACK_FILE)).unwrap().len(),
                sha256: plinth_core::hash::sha256_bytes(&basalt_pack(1_048_576)),
                shared: false,
            }],
        };
        variant.save(&dir.join(plinth_runtime::library::MANIFEST_FILE)).unwrap();

        assert_eq!(find_model_path_at(&library, PACK_REPO, Some("main"), PACK_FILE), Some(on_main.join(PACK_FILE)), "the ordinary ask still answers");
        for (repo, revision, file) in [
            ("SC117/..", Some("main"), PACK_FILE),
            ("../SC117", Some("main"), PACK_FILE),
            ("SC117/repo/../repo", Some("main"), PACK_FILE),
            ("SC117/repo", Some(".."), PACK_FILE),
            ("SC117/repo", Some("../repo"), PACK_FILE),
            ("SC117/repo", Some("main/.."), PACK_FILE),
            ("SC117/repo", Some("C:\\Windows"), PACK_FILE),
            ("SC117/repo", Some("main"), "../outside/Qwen4-35B-A3B-abliterated-NVFP4.basalt"),
            ("SC117/repo", Some("main"), "..\\outside\\Qwen4-35B-A3B-abliterated-NVFP4.basalt"),
            ("SC117/repo", Some(PACK_COMMIT), "../../outside/Qwen4-35B-A3B-abliterated-NVFP4.basalt"),
            ("SC117/repo", Some(PACK_COMMIT), "C:\\outside\\Qwen4-35B-A3B-abliterated-NVFP4.basalt"),
        ] {
            assert_eq!(find_model_path_at(&library, repo, revision, file), None, "{repo} / {revision:?} / {file} must not be answered");
        }
        assert!(outside.join(PACK_FILE).is_file(), "nothing outside the library was touched");
    }

    /// Issue #279: the revision of the row is part of the ask. The same repository and file name on `main` and on a
    /// pinned commit are two models that state two different lengths, and a commit that is not here is never answered
    /// with `main`'s file.
    #[tokio::test]
    async fn a_pinned_revision_is_never_answered_from_main() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let on_main = library.join("models").join("SC117").join("repo").join("main");
        let on_commit = library.join("models").join("SC117").join("repo").join(commit);
        write(&on_main.join("Qwen4-35B-A3B-abliterated-NVFP4.basalt"), &basalt_pack(32_768));
        write(&on_commit.join("Qwen4-35B-A3B-abliterated-NVFP4.basalt"), &basalt_pack(1_048_576));
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());
        let file = "Qwen4-35B-A3B-abliterated-NVFP4.basalt";

        let main = library_probe(&app, "SC117/repo", Some("main"), Some(file)).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(main["ctx_train"], 32_768, "{main}");
        assert_eq!(main["ctx_source"], "native_pack_header", "{main}");
        let pinned = library_probe(&app, "SC117/repo", Some(commit), Some(file)).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(pinned["ctx_train"], 1_048_576, "the pinned commit answers with its own file: {pinned}");
        // a revision that is not here is an error, never main's file
        assert!(library_probe(&app, "SC117/repo", Some("ffffffffffffffffffffffffffffffffffffffff"), Some(file)).await.is_err());
        // and the path lookup agrees
        assert_eq!(find_model_path_at(&library, "SC117/repo", Some(commit), file), Some(on_commit.join(file)));
        assert_eq!(find_model_path_at(&library, "SC117/repo", Some("main"), file), Some(on_main.join(file)));
        assert_eq!(find_model_path_at(&library, "SC117/repo", Some("ffffffffffffffffffffffffffffffffffffffff"), file), None);
        // only a pinned revision exists: it answers, and `main` is not invented for it
        let alone = d.path().join("lib2");
        write(&alone.join("models").join("SC117").join("repo").join(commit).join(file), &basalt_pack(262_144));
        assert_eq!(find_model_path_at(&alone, "SC117/repo", Some(commit), file).is_some(), true);
        assert_eq!(find_model_path_at(&alone, "SC117/repo", Some("main"), file), None);
        assert_eq!(find_model_path_at(&alone, "SC117/repo", None, file).is_some(), true, "no revision asked: the row's own file");
    }

    /// A folder holding one `.basalt` pack is a model of its own (issue #39): the card offers the pack, one file, and hands the
    /// prepare screen Basalt instead of refusing a folder that holds no GGUF.
    #[tokio::test]
    async fn a_folder_with_a_basalt_pack_is_carded_for_basalt() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Qwen3 8B").join("imported");
        write(&rev.join("qwen4-35b-a3b.basalt"), &[9u8; 4096]);
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());

        let card = local_card(&app, "local/Qwen3 8B").await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["local"], true, "{card}");
        assert_eq!(card["files"].as_array().map(Vec::len), Some(1), "the pack is the whole model: {card}");
        assert_eq!(card["files"][0]["name"], "qwen4-35b-a3b.basalt", "{card}");
        assert_eq!(card["engine_default"], "basalt", "the one engine that reads a .basalt pack: {card}");
        assert_eq!(card["engines"], json!(["basalt"]), "{card}");
        assert_eq!(card["verdict"]["engine"], "basalt", "{card}");
        // the pack is Basalt's own format, but these bytes are not one Plinth published: the card says verified only about the
        // digest, so an unrecognised pack is carded as unverified (the plan warns and Basalt decides at load)
        assert_eq!(card["verdict"]["verified"], false, "an unpublished pack is not a verified one: {card}");
        assert_eq!(card["verdict"]["level_label"], "unverified", "{card}");
        assert_eq!(card["verified"], false, "{card}");
        assert_eq!(card["verdict"]["reason"]["code"], "local_verdict_native", "{card}");
        // the file the card names is the one prepare resolves, so the pack is what Basalt is planned and started with
        let file = card["files"][0]["name"].as_str().unwrap();
        assert_eq!(find_model_path(&library, "local/Qwen3 8B", file), Some(rev.join("qwen4-35b-a3b.basalt")));
    }

    /// Issue #163: one folder, several files. The library row is one model whose files carry their role — the model,
    /// the MTP draft layer, the vision projector — and the size counts the model only. The prepared file of a draft
    /// selection is the main file beside it, never the draft.
    #[test]
    fn a_folder_with_several_files_is_one_row_with_a_role_for_each() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("MixedFiles").join("imported");
        write(&rev.join("Mixed-Q4_K_M.gguf"), &[1u8; 4000]);
        write(&rev.join("Mixed-MTP-Q8_0.gguf"), &[2u8; 300]);
        write(&rev.join("mmproj-Mixed-F16.gguf"), &[3u8; 200]);
        write(&rev.join("Qwen4-35B-A3B-PLE-Q4.gguf"), &[4u8; 100]);
        let rows = list(&library);
        assert_eq!(rows.len(), 1, "the draft and the projector are not models of their own: {rows:?}");
        let row = &rows[0];
        let files = row["files"].as_array().unwrap();
        let by = |name: &str| files.iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no {name} in {row}"));
        assert_eq!(by("Mixed-Q4_K_M.gguf")["kind"], "model");
        assert_eq!(by("Mixed-MTP-Q8_0.gguf")["kind"], "draft");
        assert_eq!(by("mmproj-Mixed-F16.gguf")["kind"], "mmproj");
        assert_eq!(by("Qwen4-35B-A3B-PLE-Q4.gguf")["kind"], "ple", "a PLE table is data beside the model");
        assert!((row["size_gb"].as_f64().unwrap() - 4000.0 / 1e9).abs() < 1e-9, "only the model's bytes count: {row}");
        // the default selection is the model file; a selection that names the draft prepares the model beside it
        let main = find_model_path(&library, "local/MixedFiles", "").unwrap();
        assert_eq!(main, rev.join("Mixed-Q4_K_M.gguf"));
        assert_eq!(find_model_path(&library, "local/MixedFiles", "Mixed-MTP-Q8_0.gguf"), Some(rev.join("Mixed-Q4_K_M.gguf")));
        // a folder of companions alone still lists them, so the screen can say what they are
        let only = library.join("models").join("local").join("OnlyDraft").join("imported");
        write(&only.join("Mixed-MTP-Q8_0.gguf"), &[2u8; 300]);
        let rows = list(&library);
        assert_eq!(rows.iter().filter(|r| r["repo"] == "local/OnlyDraft").count(), 1);
    }

    #[test]
    fn library_architecture_belongs_to_the_main_file_only() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let rev = d.path().join("models/local/Mixed/imported");
        for (file, arch) in [("a.gguf", "deepseekocr"), ("b.gguf", "flux"), ("OCR.gguf", "future"), ("c.gguf", "clip"), ("mmproj-x.gguf", "flux")] {
            write(&rev.join(file), &minimal_gguf_arch(arch));
        }
        write(&rev.join("broken.gguf"), b"GGUF");
        let rows = list(d.path());
        let files = rows[0]["files"].as_array().unwrap();
        assert_eq!(files.len(), 6);
        let by = |name: &str| files.iter().find(|f| f["name"] == name).unwrap();
        assert_eq!(by("a.gguf")["gguf_arch"], "deepseekocr");
        assert_eq!(by("b.gguf")["gguf_arch"], "flux");
        assert_eq!(by("OCR.gguf")["gguf_arch"], "future");
        assert!(by("broken.gguf")["gguf_arch"].is_null());
        assert!(files[..4].iter().all(|f| f["kind"] == "model"));
        assert!(files[4..].iter().all(|f| f["kind"] == "mmproj" && f["gguf_arch"].is_null()));
    }

    /// A vision model whose local files hold no projector is carded as one (issue #73): the card says it
    /// understands images and its multimodal state warns, so a start cannot silently ignore pictures.
    #[tokio::test]
    async fn a_vision_model_without_a_projector_is_carded_with_the_warning() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("VisionModel").join("imported");
        write(&rev.join("vision-Q4_K_M.gguf"), &minimal_gguf_arch("qwen3vl"));
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());

        let card = local_card(&app, "local/VisionModel").await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["task"], "text_vision", "{card}");
        assert_eq!(card["multimodal"]["understands_images"], json!(true), "{card}");
        assert_eq!(card["multimodal"]["kind"], "projector", "{card}");
        assert_eq!(card["multimodal"]["projector_present"], json!(false), "{card}");
        assert_eq!(card["multimodal"]["turned_off"], json!(false), "{card}");

        // the projector beside the weights clears the warning: the same facts the launch pairs
        write(&rev.join("mmproj-vision-F16.gguf"), &minimal_gguf_arch("clip"));
        let card = local_card(&app, "local/VisionModel").await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["multimodal"]["projector_present"], json!(true), "{card}");
    }

    /// A native pack is carded as understanding images through its engine (issue #73): its multimodal state
    /// is the native-pack kind, which never warns about a missing projector.
    #[tokio::test]
    async fn a_native_pack_is_carded_from_its_own_files_and_never_from_its_extension() {
        use std::io::{Seek, SeekFrom, Write};
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("PackedVision").join("imported");
        let pack = rev.join("packed.basalt");
        // a file that is not a readable v2 pack: nothing is known about its pictures, and the card says so instead of
        // calling it a vision pack because of its extension (issue #282)
        write(&pack, &[9u8; 4096]);
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());

        let card = local_card(&app, "local/PackedVision").await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["multimodal"]["kind"], "native_pack", "{card}");
        assert_eq!(card["multimodal"]["pack_vision"], "unknown", "{card}");
        assert_eq!(card["multimodal"]["understands_images"], json!(false), "{card}");
        assert_eq!(card["task"], "text", "{card}");
        // nothing is running, so the run's own answer is unknown — never "on"
        assert_eq!(card["run_vision"]["engine"], "unknown", "{card}");

        // a pack whose own section table names the tower: pictures, and still never a projector warning
        {
            let mut f = std::fs::File::create(&pack).unwrap();
            f.write_all(&[0u8; 64 * 1024]).unwrap();
            let off = f.stream_position().unwrap();
            let aligned = off.div_ceil(2 << 20) * (2 << 20);
            f.write_all(&vec![0u8; (aligned - off) as usize]).unwrap();
            f.write_all(&[7u8; 64]).unwrap();
            let end = f.stream_position().unwrap();
            let mut head = Vec::new();
            head.extend_from_slice(b"BASALTMF");
            head.extend_from_slice(&2u32.to_le_bytes());
            head.extend_from_slice(&1u32.to_le_bytes());
            head.extend_from_slice(&end.to_le_bytes());
            head.extend_from_slice(&[0u8; 40]);
            let mut n = [0u8; 64];
            n[..b"vision/mmproj".len()].copy_from_slice(b"vision/mmproj");
            head.extend_from_slice(&n);
            head.extend_from_slice(&aligned.to_le_bytes());
            head.extend_from_slice(&64u64.to_le_bytes());
            head.extend_from_slice(&[0u8; 48]);
            f.seek(SeekFrom::Start(0)).unwrap();
            f.write_all(&head).unwrap();
        }
        let card = local_card(&app, "local/PackedVision").await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["task"], "text_vision", "{card}");
        assert_eq!(card["multimodal"]["kind"], "native_pack", "{card}");
        assert_eq!(card["multimodal"]["pack_vision"], "tower", "{card}");
        assert_eq!(card["multimodal"]["understands_images"], json!(true), "{card}");
        assert_eq!(card["run_vision"]["requested"], json!(true), "{card}");
        assert_eq!(card["run_vision"]["engine"], "unknown", "nothing runs, so the engine's own answer is unknown");
    }

    /// The import preview of a parent folder: one entry per model it holds, with its own manifest id, file count, size
    /// and format (issue #39). A folder that holds weights is one model, as it always was.
    #[test]
    fn the_import_preview_lists_every_model_a_folder_holds() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("models");
        write(&root.join("Qwen3-8B-Q4_K_M/Qwen3-8B-Q4_K_M.gguf"), &[0u8; 100]);
        write(&root.join("Qwen3-8B-Q4_K_M/tokenizer.json"), b"{}");
        write(&root.join("deep/Packed/qwen4.basalt"), &[0u8; 40]);
        let scan = plinth_runtime::scan_import(&root).unwrap();
        let v = candidates_json(&scan.candidates);
        assert_eq!(v.len(), 2, "{v:?}");
        assert_eq!(v[0]["id"], "local/Qwen3-8B-Q4_K_M", "{v:?}");
        assert_eq!(v[0]["file_count"], 2);
        assert_eq!(v[0]["bytes"], 102);
        assert_eq!(v[0]["format"], "gguf");
        assert_eq!(v[0]["family"], "Q4_K_M");
        assert_eq!(v[1]["id"], "local/Packed");
        assert_eq!(v[1]["format"], "basalt");
        assert_eq!(v[1]["file_count"], 1);
        assert_eq!(import_folder_hint(&scan.candidates), Some("multiple_folders"));
    }

    #[test]
    fn import_folder_guidance_distinguishes_weights_shards_and_companions() {
        use plinth_core::native::{PACK, PLE_FILES, VISION_PACK};
        let d = tempfile::tempdir().unwrap();
        let cases: &[(&str, &[&str], usize, Option<&str>)] = &[
            ("mixed files", &["first.gguf", "second.gguf", "mmproj-F16.gguf"], 1, Some("mixed_weights")),
            ("mixed shard sets", &["a-00001-of-00002.gguf", "a-00002-of-00002.gguf", "b-00001-of-00002.gguf"], 1, Some("mixed_weights")),
            ("mixed native packs", &["Compact.strata", "Balanced.strata", VISION_PACK], 1, Some("mixed_weights")),
            ("separate folders", &["first/model.gguf", "second/model.gguf"], 2, Some("multiple_folders")),
            ("standalone", &["model.gguf"], 1, None),
            ("projector", &["model.gguf", "mmproj-F16.gguf", "model-MTP.gguf"], 1, None),
            ("adapter", &["model.gguf", "tune-LoRA.gguf"], 1, None),
            ("sharded", &["long-00001-of-00002.gguf", "long-00002-of-00002 (1).gguf", "mmproj-F16.gguf"], 1, None),
            ("one split set across folders", &["one/long-00001-of-00002.gguf", "two/long-00002-of-00002.gguf"], 2, None),
            ("native bundle", &[PACK, PLE_FILES[0], VISION_PACK, "MTP/model-MTP.strata", "tokenizer/tokenizer.json"], 1, None),
            ("safetensors checkpoint", &["config.json", "model-00001-of-00002.safetensors", "model-00002-of-00002.safetensors"], 1, None),
        ];
        for (name, files, count, hint) in cases {
            let root = d.path().join(name);
            for file in *files {
                write(&root.join(file), file.as_bytes());
            }
            let scan = plinth_runtime::scan_import(&root).unwrap();
            assert_eq!(scan.candidates.len(), *count, "{name}");
            assert_eq!(import_folder_hint(&scan.candidates), *hint, "{name}");
            for file in *files {
                assert_eq!(std::fs::read(root.join(file)).unwrap(), file.as_bytes(), "{name}: {file}");
            }
        }
    }

    #[test]
    fn preview_inside_library_uses_component_containment_and_never_creates_the_root() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        write(&root.join("models/local/Model/imported/Model-00001-of-00002.gguf"), b"shard");
        let root_src = plinth_runtime::library::canonical_import_source(&root).unwrap();
        assert!(preview_source_inside_library(&root_src, &root), "the library root itself is inside");
        let inside = root.join("models/local/Model/imported");
        let inside_src = plinth_runtime::library::canonical_import_source(&inside).unwrap();
        assert!(preview_source_inside_library(&inside_src, &root), "a folder below the root is inside");
        assert!(preview_source_inside_library(&inside_src, &root.join("models").join("..")), "root canonicalization matches runtime");

        let root_text = root_src.to_string_lossy().into_owned();
        let sibling = d.path().join("library-sibling");
        std::fs::create_dir_all(&sibling).unwrap();
        let sibling_src = plinth_runtime::library::canonical_import_source(&sibling).unwrap();
        assert!(sibling_src.to_string_lossy().as_ref().starts_with(root_text.as_str()), "fixture shares the root's textual path prefix");
        assert!(!preview_source_inside_library(&sibling_src, &root), "same-prefix sibling is not a contained component");

        let missing = d.path().join("missing-library");
        assert!(!missing.exists());
        assert!(!preview_source_inside_library(&sibling_src, &missing), "a missing root is indeterminate");
        assert!(!missing.exists(), "a missing library root must not be created");

        let file_root = d.path().join("library-file");
        write(&file_root, b"not a folder");
        assert!(!preview_source_inside_library(&sibling_src, &file_root), "a non-folder root is indeterminate");
        assert!(!preview_source_inside_library(&sibling_src, Path::new("")), "an empty root is indeterminate");
        assert_eq!(std::fs::read(&file_root).unwrap(), b"not a folder");
    }

    #[test]
    fn preview_local_model_top_level_count_counts_companion_files_but_not_subdirectories() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let selected = root.join("models").join("local").join("Model");
        write(&selected.join("Model-00001-of-00002.gguf"), b"direct");
        write(&selected.join("mmproj-F16.gguf"), b"top-level companion");
        write(&selected.join("tokenizer").join("tokenizer.json"), b"{}");
        write(&selected.join("MTP").join("model-MTP.gguf"), b"nested draft");
        write(&selected.join("imported").join("Model-00001-of-00002.gguf"), b"revision");
        let src = plinth_runtime::library::canonical_import_source(&selected).unwrap();
        assert_eq!(preview_local_model_top_level_count(&selected, &src, &root), Some(2), "top-level companion is an ordinary file; subdirs are skipped");

        // Only top-level companion files still count as ordinary files, without inferring models.
        let top_only = root.join("models").join("local").join("TopOnly");
        write(&top_only.join("mmproj-F16.gguf"), b"companion");
        write(&top_only.join("config.json"), b"{}");
        write(&top_only.join("tokenizer").join("tokenizer.json"), b"{}");
        let top_only_src = plinth_runtime::library::canonical_import_source(&top_only).unwrap();
        assert_eq!(preview_local_model_top_level_count(&top_only, &top_only_src, &root), Some(2));

        // Only companion subdirectories (zero top-level ordinary files) fall back.
        let subdir_only = root.join("models").join("local").join("SubdirOnly");
        write(&subdir_only.join("tokenizer").join("tokenizer.json"), b"{}");
        write(&subdir_only.join("MTP").join("model-MTP.gguf"), b"draft");
        let subdir_src = plinth_runtime::library::canonical_import_source(&subdir_only).unwrap();
        assert_eq!(preview_local_model_top_level_count(&subdir_only, &subdir_src, &root), None);

        // Non-target/deeper locations fall back.
        for wrong in [selected.join("imported"), selected.join("tokenizer"), root.join("models").join("local")] {
            let wrong_src = plinth_runtime::library::canonical_import_source(&wrong).unwrap();
            assert_eq!(preview_local_model_top_level_count(&wrong, &wrong_src, &root), None, "{wrong:?}");
        }

        // Lexical `..` escapes are rejected even when canonicalization resolves to the target.
        let escape_requested = root.join("models").join("local").join("..").join("local").join("Model");
        let escape_src = plinth_runtime::library::canonical_import_source(&escape_requested).unwrap();
        assert_eq!(escape_src, src);
        assert_eq!(preview_local_model_top_level_count(&escape_requested, &escape_src, &root), None, "lexical escape falls back");

        // Exactly 64 top-level entries are accepted; the 65th entry falls back as truncated.
        let exact = root.join("models").join("local").join("Exact64");
        for i in 0..PREVIEW_TOP_LEVEL_ENTRY_LIMIT {
            write(&exact.join(format!("f{i:03}.bin")), b"x");
        }
        let exact_src = plinth_runtime::library::canonical_import_source(&exact).unwrap();
        assert_eq!(preview_local_model_top_level_count(&exact, &exact_src, &root), Some(PREVIEW_TOP_LEVEL_ENTRY_LIMIT));
        let over = root.join("models").join("local").join("Over64");
        for i in 0..=PREVIEW_TOP_LEVEL_ENTRY_LIMIT {
            write(&over.join(format!("g{i:03}.bin")), b"x");
        }
        let over_src = plinth_runtime::library::canonical_import_source(&over).unwrap();
        assert_eq!(preview_local_model_top_level_count(&over, &over_src, &root), None);

        // Missing root is indeterminate and is not created.
        let missing = d.path().join("missing-library");
        let missing_requested = missing.join("models").join("local").join("Model");
        assert_eq!(preview_local_model_top_level_count(&missing_requested, &src, &missing), None);
        assert!(!missing.exists());

        // Original-path reparse points are rejected even when canonical src/root paths are exact.
        #[cfg(windows)]
        {
            let real_target = root.join("models").join("local").join("RealModel");
            write(&real_target.join("direct.gguf"), b"direct");
            let target_link = root.join("models").join("local").join("TargetLink");
            let target_junction = test_junction(&target_link, &real_target);
            let target_src = plinth_runtime::library::canonical_import_source(&target_link).unwrap();
            assert_eq!(preview_local_model_top_level_count(&target_link, &target_src, &root), None, "target reparse point falls back after canonicalization");
            drop(target_junction);
            assert!(std::fs::symlink_metadata(&target_link).is_err());
            assert!(real_target.join("direct.gguf").is_file());

            let alt_root = d.path().join("alt-library");
            let real_local = alt_root.join("real-local");
            write(&real_local.join("Model").join("direct.gguf"), b"direct");
            std::fs::create_dir_all(alt_root.join("models")).unwrap();
            let local_link = alt_root.join("models").join("local");
            let local_junction = test_junction(&local_link, &real_local);
            let intermediate_requested = local_link.join("Model");
            let intermediate_src = plinth_runtime::library::canonical_import_source(&intermediate_requested).unwrap();
            assert_eq!(preview_local_model_top_level_count(&intermediate_requested, &intermediate_src, &alt_root), None, "intermediate reparse point falls back");
            drop(local_junction);
            assert!(std::fs::symlink_metadata(&local_link).is_err());
            assert!(real_local.join("Model").join("direct.gguf").is_file());

            let real_root = d.path().join("real-root");
            write(&real_root.join("models").join("local").join("Model").join("direct.gguf"), b"direct");
            let root_link = d.path().join("root-link");
            let root_junction = test_junction(&root_link, &real_root);
            let root_requested = root_link.join("models").join("local").join("Model");
            let root_src = plinth_runtime::library::canonical_import_source(&root_requested).unwrap();
            assert_eq!(preview_local_model_top_level_count(&root_requested, &root_src, &root_link), None, "root reparse point falls back even when canonical paths match");
            drop(root_junction);
            assert!(std::fs::symlink_metadata(&root_link).is_err());
            assert!(real_root.join("models").join("local").join("Model").join("direct.gguf").is_file());

            let link_model = root.join("models").join("local").join("TopLevelLink");
            write(&link_model.join("Model-00001-of-00002.gguf"), b"one");
            write(&link_model.join("Model-00002-of-00002.gguf"), b"two");
            let link_target = d.path().join("top-level-link-target");
            write(&link_target.join("outside.bin"), b"outside");
            let escaping = test_junction(&link_model.join("escape"), &link_target);
            let link_src = plinth_runtime::library::canonical_import_source(&link_model).unwrap();
            assert!(preview_local_model_top_level(&link_model, &link_src, &root).is_none(), "top-level link falls back");
            drop(escaping);
            assert!(std::fs::symlink_metadata(&link_model.join("escape")).is_err());
            assert!(link_target.join("outside.bin").is_file());
        }

        // Existing count observation stays for grouping fallbacks; continuous standard split
        // numbering is reported only as a parts count, with no names, paths, content/model-role
        // reads, registration inference or name-based companion gate.
        let selected_observation = preview_local_model_top_level(&selected, &src, &root).unwrap();
        assert_eq!(selected_observation.file_count, 2);
        assert_eq!(selected_observation.standard_split_parts, None, "incomplete group plus mmproj falls back");

        let complete = root.join("models").join("local").join("StandardComplete");
        write(&complete.join("Model-00001-of-00002.gguf"), b"one");
        write(&complete.join("Model-00002-of-00002.gguf"), b"two");
        write(&complete.join("config.json"), b"{}");
        write(&complete.join("imported").join("plinth.manifest.json"), b"manifest");
        write(&complete.join("imported").join("Model-00001-of-00002.gguf"), b"revision");
        let complete_src = plinth_runtime::library::canonical_import_source(&complete).unwrap();
        let observation = preview_local_model_top_level(&complete, &complete_src, &root).unwrap();
        assert_eq!(observation.file_count, 3);
        assert_eq!(observation.standard_split_parts, Some(2));
        let debug = format!("{observation:?}");
        for forbidden in [
            root.to_string_lossy().into_owned(),
            complete.to_string_lossy().into_owned(),
            "Model-00001".to_string(),
            "plinth.manifest".to_string(),
            "registered".to_string(),
        ] {
            assert!(!debug.contains(forbidden.as_str()), "observation must not leak names/paths or registration: {debug}");
        }

        let split_hint = |names: &[&str]| -> Option<u32> {
            preview_single_complete_standard_split(&names.iter().map(|name| (*name).to_string()).collect::<Vec<_>>())
        };
        assert_eq!(split_hint(&["Model-00001-of-00002.gguf", "Model-00002-of-00002.gguf", "config.json"]), Some(2));
        assert_eq!(split_hint(&["Model-00001-of-00002.gguf", "Model-00002-of-00002-2.gguf"]), Some(2), "unique renamed part is accepted by the parser");
        assert_eq!(split_hint(&["Model-00001-of-00003.gguf"]), None, "missing shard falls back");
        assert_eq!(split_hint(&["Model-00001-of-00002.gguf", "Model-00002-of-00002.gguf", "Model-00002-of-00002-2.gguf"]), None, "duplicate part falls back");
        assert_eq!(split_hint(&["Model-00001-of-00002.gguf", "model-00002-of-00002.gguf"]), None, "case-conflicting base falls back");
        assert_eq!(split_hint(&["Model-00001-of-00002.gguf", "Model-00002-of-00003.gguf"]), None, "conflicting totals fall back");
        assert_eq!(split_hint(&["Model-00001-of-00002.gguf", "Model-00002-of-00002.gguf", "mmproj-F16.gguf"]), None, "projector sidecar ambiguity falls back");
        assert_eq!(split_hint(&["Model-00001-of-00002.gguf", "Model-00002-of-00002.gguf", "Model-MTP.gguf"]), None, "draft sidecar ambiguity falls back");
        assert_eq!(split_hint(&["Model-00001-of-00002.gguf", "Model-00002-of-00002.gguf", "Other.gguf"]), None, "standalone GGUF ambiguity falls back");
        assert_eq!(split_hint(&["Alpha-00001-of-00002.gguf", "Alpha-00002-of-00002.gguf", "Beta-00001-of-00002.gguf", "Beta-00002-of-00002.gguf"]), None, "multiple complete groups fall back");
        assert_eq!(split_hint(&["Alpha-00001-of-00002.gguf", "Alpha-00002-of-00002.gguf", "Gamma-00001-of-00002.gguf"]), None, "complete plus incomplete group falls back");
        assert_eq!(split_hint(&["One-00001-of-00001.gguf"]), None, "one-part shard name falls back");
        assert_eq!(split_hint(&["nested/Model-00001-of-00002.gguf"]), None, "unsafe direct name falls back");

        // Strict numeric positions / actual selection rule: parser-accepted unrenamed `+` forms
        // are ignored like the opener ignores them and cannot complete a group.
        assert_eq!(split_hint(&["Set-Plus-00001-of-00002.gguf", "Set-Plus-+0002-of-00002.GGUF"]), None, "unrenamed +0002 decoy cannot complete a group");
        assert_eq!(split_hint(&["Set-Plus-00001-of-00002.gguf", "Set-Plus-00002-of-00002.GGUF", "Set-Plus-+0002-of-00002.GGUF"]), Some(2), "valid .GGUF sibling completes while +0002 decoy is ignored like the opener");
        assert_eq!(split_hint(&["Set-Plus-+0001-of-00002.gguf", "Set-Plus-00002-of-00002.gguf"]), None, "leading + part 1 is not selectable");
        assert_eq!(split_hint(&["Set-Plus-00001-of-00002.gguf", "Set-Plus-+0002-of-00002-2.gguf"]), None, "strict numeric positions reject +0002 even with a downloader suffix");

        // Split-style companion names remain filename numbering continuity only (no main-model
        // claim and no mmproj/MTP/PLE filename gate). Existing name-based weight classification
        // differs and header-aware roles (not names) decide real model vs companion elsewhere.
        for (first, second, weight_by_name) in [
            ("mmproj-F16-00001-of-00002.gguf", "mmproj-F16-00002-of-00002.gguf", false),
            ("Qwen3.8-27B-MTP-Q8_0-00001-of-00002.gguf", "Qwen3.8-27B-MTP-Q8_0-00002-of-00002.gguf", false),
            ("Qwen4-35B-A3B-PLE-Q4-00001-of-00002.gguf", "Qwen4-35B-A3B-PLE-Q4-00002-of-00002.gguf", true),
        ] {
            assert_eq!(split_hint(&[first, second]), Some(2), "filename numbering continuity only; no name gate for {first}");
            assert_eq!(plinth_runtime::library::is_weight_file(first), weight_by_name, "existing weight/companion name boundary for {first}");
        }
        assert!(!plinth_runtime::library::is_weight_file("Qwen4-35B-A3B-PLE-Q4.gguf"), "exact PLE sidecar name stays distinct from split-style PLE names");

        // Duplicate plain + downloader-renamed copy: the opener picks the plain part while the
        // filename hint conservatively falls back and the existing #590 count is preserved.
        let dup_dir = root.join("models").join("local").join("DuplicateSample");
        write(&dup_dir.join("Model-00001-of-00002.gguf"), b"one");
        write(&dup_dir.join("Model-00002-of-00002.gguf"), b"two");
        write(&dup_dir.join("Model-00002-of-00002-2.gguf"), b"two copy");
        assert_eq!(split_part_file(&dup_dir, "Model", 2, 2), Some(dup_dir.join("Model-00002-of-00002.gguf")), "opener prefers plain while hint stays conservative");

        // Non-Unicode ordinary file keeps existing #590 `to_str()?` fallback (no new false hint).
        #[cfg(any(windows, unix))]
        {
            use std::ffi::OsString;
            #[cfg(windows)]
            let bad_name = {
                use std::os::windows::ffi::OsStringExt;
                OsString::from_wide(&[0xD800])
            };
            #[cfg(unix)]
            let bad_name = {
                use std::os::unix::ffi::OsStringExt;
                OsString::from_vec(vec![0xFF])
            };
            let bad_dir = root.join("models").join("local").join("BadNameSample");
            write(&bad_dir.join("Model-00001-of-00002.gguf"), b"one");
            write(&bad_dir.join("Model-00002-of-00002.gguf"), b"two");
            let bad_src = plinth_runtime::library::canonical_import_source(&bad_dir).unwrap();
            assert_eq!(preview_local_model_top_level(&bad_dir, &bad_src, &root).unwrap().standard_split_parts, Some(2));
            write(&bad_dir.join(bad_name), b"x");
            assert!(preview_local_model_top_level(&bad_dir, &bad_src, &root).is_none(), "non-Unicode ordinary file keeps existing #590 count fallback");
        }

        let over_split = root.join("models").join("local").join("OverSplit");
        write(&over_split.join("Model-00001-of-00002.gguf"), b"one");
        write(&over_split.join("Model-00002-of-00002.gguf"), b"two");
        for i in 0..PREVIEW_TOP_LEVEL_ENTRY_LIMIT - 1 {
            write(&over_split.join(format!("h{i:03}.bin")), b"x");
        }
        let over_split_src = plinth_runtime::library::canonical_import_source(&over_split).unwrap();
        assert!(preview_local_model_top_level(&over_split, &over_split_src, &root).is_none(), "over-limit fallback");
    }

    #[test]
    fn import_folder_guidance_leaves_an_existing_mixed_folder_import_available() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("mixed");
        write(&src.join("first.gguf"), b"first");
        write(&src.join("second.gguf"), b"second");
        let scan = plinth_runtime::scan_import(&src).unwrap();
        assert_eq!(import_folder_hint(&scan.candidates), Some("mixed_weights"));
        let lib = Library::open(d.path().join("lib")).unwrap();
        let result = lib.import_selected(&src, &scan.ids(), &plinth_runtime::progress::NullSink).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].manifest_id, "local/mixed");
        assert_eq!(result[0].files.len(), 2);
        assert_eq!(std::fs::read(src.join("first.gguf")).unwrap(), b"first");
        assert_eq!(std::fs::read(src.join("second.gguf")).unwrap(), b"second");
    }

    #[test]
    fn import_folder_guidance_leaves_unchecked_nested_model_out_of_import() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("collection");
        let parent = root.join("Qwen [Q4]/Qwen [Q4]-Q4_K_M.gguf");
        let child = root.join("Qwen [Q4]/NVFP4/NVFP4.basalt");
        write(&parent, b"parent fixture");
        write(&child, b"nested fixture");

        let scan = plinth_runtime::scan_import(&root).unwrap();
        assert_eq!(scan.candidates.len(), 2);
        assert_eq!(import_folder_hint(&scan.candidates), Some("multiple_folders"));

        let lib = Library::open(d.path().join("lib")).unwrap();
        let selected = ["local/Qwen [Q4]".to_owned()];
        let result = lib.import_selected(&root, &selected, &plinth_runtime::progress::NullSink).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].manifest_id, selected[0]);
        assert_eq!(result[0].files.len(), 1);
        assert_eq!(std::fs::read(&parent).unwrap(), b"parent fixture");
        assert_eq!(std::fs::read(&child).unwrap(), b"nested fixture");
    }

    /// Issue #94: a Strata folder imported without its `tokenizer/` folder (and without the PLE table) is a warning in the
    /// import preview, not a refusal — the person may add the files later. The same scan that names the files imports the
    /// folder, and the warning names the folder the files belong in.
    #[test]
    fn a_strata_import_without_its_companions_warns_and_still_imports() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("Qwen4-Strata");
        write(&src.join(plinth_core::native::PACK), &[9u8; 4096]);
        // the preview the import screen draws: the candidate carries what the package still lacks
        let scan = plinth_runtime::scan_import(&src).unwrap();
        let preview = candidates_json(&scan.candidates);
        let warnings = preview[0]["warnings"].as_array().cloned().unwrap_or_default();
        assert_eq!(warnings.len(), 1, "{preview:?}");
        assert_eq!(warnings[0]["code"], "import_strata_companions", "{preview:?}");
        let files = warnings[0]["params"]["files"].as_str().unwrap_or_default();
        assert!(files.contains(plinth_core::native::PLE_FILES[0]), "the PLE table is named: {files}");
        for name in plinth_core::native::TOKENIZER_FILES {
            assert!(files.contains(name), "the four tokenizer files are named: {files}");
        }
        assert_eq!(warnings[0]["params"]["folder"], json!(src.to_string_lossy()), "{preview:?}");

        // the import goes ahead: fixing the package later is the point of the warning
        let library = d.path().join("lib");
        let lib = Library::open(&library).unwrap();
        let report = lib.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        assert!(report.model_dir.join(plinth_core::native::PACK).is_file());
        // and the folder Plinth imported from is one it will open for the person (the missing files go there)
        let sources = import_source_folders(&library);
        assert_eq!(sources.len(), 1, "{sources:?}");
        assert_eq!(std::fs::canonicalize(&sources[0]).unwrap(), std::fs::canonicalize(&src).unwrap());
    }

    /// Issue #75: a native Strata package is one model. The library row lists the pack, not its `MTP/` draft layer or its
    /// `Vision.strata` picture file; the card names the pack; and a saved selection of the draft layer (`desktop-ui.json`
    /// pointed at `MTP/Qwen4-...-MTP-ptq-*.strata`, 0.38 GB) is resolved to the main pack beside it — the file Plinth's
    /// native package search hands the engine.
    #[tokio::test]
    async fn a_selection_of_the_mtp_companion_is_resolved_to_the_main_pack() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Qwen4-Strata").join("imported");
        let pack = plinth_core::native::PACK;
        write(&rev.join(pack), &[9u8; 4096]);
        write(&rev.join(plinth_core::native::PLE_FILES[0]), &[8u8; 512]);
        write(&rev.join(plinth_core::native::VISION_PACK), &[7u8; 64]);
        let draft = rev.join("MTP").join("Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata");
        write(&draft, &[6u8; 38]);
        for name in plinth_core::native::TOKENIZER_FILES {
            write(&rev.join("tokenizer").join(name), b"{}");
        }
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());

        // The library row: one model, with its PLE table, its Vision picture file and its MTP draft layer listed as
        // companions — each with its role, so the picker can name them (issue #163). Only the pack is the model.
        let listed = list(&library);
        assert_eq!(listed.len(), 1, "the companions are not models of their own: {listed:?}");
        let files = listed[0]["files"].as_array().unwrap();
        let by = |name: &str| files.iter().find(|f| f["name"] == name).unwrap_or_else(|| panic!("no {name} in {files:?}"));
        assert_eq!(by(pack)["kind"], "model");
        assert_eq!(by(plinth_core::native::PLE_FILES[0])["kind"], "ple");
        assert_eq!(by(plinth_core::native::VISION_PACK)["kind"], "mmproj");
        assert_eq!(by("MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata")["kind"], "draft");
        assert_eq!(files.iter().filter(|f| f["kind"] == "model").count(), 1, "the pack is the only model file: {files:?}");

        // the card names the pack, not the draft layer
        let card = local_card(&app, "local/Qwen4-Strata").await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["files"][0]["name"], pack, "{card}");
        assert_eq!(card["files"][0]["verdict"]["engine"], "strata", "{card}");

        // a saved selection of the draft layer prepares the main pack beside it
        let found = find_model_path(&library, "local/Qwen4-Strata", "MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata").unwrap();
        assert_eq!(found.file_name().unwrap().to_str().unwrap(), pack, "{found:?}");
        let pkg = plinth_engines::qwen4::native_package(&draft).unwrap();
        assert_eq!(pkg.pack, rev.join(pack));
        assert_eq!(pkg.root, rev, "the companions resolve from the package root, not the draft layer's folder");
        assert_eq!(pkg.ple.as_deref(), Some(rev.join(plinth_core::native::PLE_FILES[0]).as_path()));

        // the import's recorded source folder is the one folder outside the library Plinth opens for a person
        assert!(import_source_folders(&library).is_empty(), "nothing was imported through the library here");
    }

    /// The stall of issue #4: onboarding asks for the card of the folder it just imported, and the import of another
    /// volume left no link in `models/`, so the model has to be found through its sidecar.
    #[test]
    fn a_model_imported_from_another_volume_is_listed_and_found_where_it_stays() {
        let d = tempfile::tempdir().unwrap();
        let (library, src) = cross_volume_import(d.path());

        let listed = list(&library);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0]["repo"], "local/Qwen3-0.6B-Q4_K_M");
        assert_eq!(listed[0]["source"], "import");
        assert_eq!(listed[0]["files"][0]["name"], "Qwen3-0.6B-Q4_K_M.gguf");
        assert_eq!(listed[0]["files"][0]["size_bytes"], 4096);

        // The model is the file in the source folder; nothing was copied into the library. The import records the
        // canonical path, so compare the file, not the spelling a temp folder may be reached through (short 8.3 name).
        let found = find_model_path(&library, "local/Qwen3-0.6B-Q4_K_M", "Qwen3-0.6B-Q4_K_M.gguf").unwrap();
        assert_eq!(std::fs::canonicalize(&found).unwrap(), std::fs::canonicalize(src.join("Qwen3-0.6B-Q4_K_M.gguf")).unwrap());
        assert_eq!(found, find_model_path(&library, "local/Qwen3-0.6B-Q4_K_M", "").unwrap(), "picked by name alone too");
        assert_eq!(import_with_file(&library, "local/Qwen3-0.6B-Q4_K_M", None, "Qwen3-0.6B-Q4_K_M.gguf").as_deref(), Some("local/Qwen3-0.6B-Q4_K_M"));
        let name = "Qwen3-0.6B-Q4_K_M.gguf";
        let digest = plinth_core::hash::sha256_file(&found).unwrap().0;
        assert!(matching_import(&library, &[(name.into(), 4096, Some(digest))]).is_some());
        assert!(matching_import(&library, &[(name.into(), 4096, Some("0".repeat(64)))]).is_none());
        assert_eq!(matching_import(&library, &[("Qwen3-0.6B-Q4_K_M.gguf".to_string(), 4096, None)]).as_deref(), Some("local/Qwen3-0.6B-Q4_K_M"));
    }

    /// Issue #76: a selection saved from an offline catalog card named the variant id
    /// (`UD-Q4_K_XL/Qwen4-...-UD-Q4_K_XL`, no `.gguf`, no shard suffix). The plan must still find the
    /// model's first shard by that id, so a reload does not lose the choice.
    #[test]
    fn a_variant_id_selection_finds_the_first_shard() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("SC117").join("Qwen4-35B-A3B-abliterated-UD-GGUF").join("main").join("UD-Q4_K_XL");
        write(&rev.join("Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf"), &[7u8; 4096]);
        write(&rev.join("Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00002-of-00002.gguf"), &[7u8; 4096]);
        let repo = "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF";
        let found = find_model_path(&library, repo, "UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL").expect("the variant id finds shard 1");
        assert!(found.ends_with("Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf"), "{found:?}");
        // and the real name finds the same file, as does the second shard's name
        assert_eq!(find_model_path(&library, repo, "UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf"), Some(found.clone()));
        assert!(find_model_path(&library, repo, "UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00002-of-00002.gguf").is_some());
    }

    /// The file stayed where the user keeps it: when it is gone, the library says so instead of offering a model that
    /// cannot be read (the card then fails with `lib_not_in_library`, which the screen shows).
    #[test]
    fn a_model_whose_source_file_is_gone_is_not_offered() {
        let d = tempfile::tempdir().unwrap();
        let (library, src) = cross_volume_import(d.path());
        std::fs::remove_file(src.join("Qwen3-0.6B-Q4_K_M.gguf")).unwrap();
        assert!(list(&library).is_empty(), "no readable weights left");
        assert_eq!(find_model_path(&library, "local/Qwen3-0.6B-Q4_K_M", ""), None);
        assert_eq!(import_with_file(&library, "local/Qwen3-0.6B-Q4_K_M", None, "Qwen3-0.6B-Q4_K_M.gguf"), None);
    }

    /// The same folder on the store's own volume: the import hardlinks it into the store, the model folder holds the
    /// link, and the model is found there (nothing about that changed).
    #[test]
    fn a_model_imported_from_the_same_volume_is_found_inside_the_library() {
        let d = tempfile::tempdir().unwrap();
        let src = d.path().join("here").join("Qwen3-0.6B-Q4_K_M");
        write(&src.join("Qwen3-0.6B-Q4_K_M.gguf"), &[7u8; 4096]);
        let library = d.path().join("lib");
        let lib = Library::open(&library).unwrap();
        let rep = lib.import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        assert!(rep.files.iter().all(|f| f.placement == ImportPlacement::Hardlinked), "{:?}", rep.files);

        assert_eq!(list(&library).len(), 1);
        let found = find_model_path(&library, "local/Qwen3-0.6B-Q4_K_M", "Qwen3-0.6B-Q4_K_M.gguf").unwrap();
        assert!(found.starts_with(&library), "the link in the library is used: {}", found.display());
        assert_eq!(std::fs::read(&found).unwrap(), std::fs::read(src.join("Qwen3-0.6B-Q4_K_M.gguf")).unwrap());
    }

    /// Issue #137: one walk of a model folder is kept in `derived/.library-index.json`, and the next listing reads it instead
    /// of walking again. The entry written here names a file that is not on disk, so a row that shows it can only have come
    /// from the index.
    #[test]
    fn a_second_listing_of_an_unchanged_folder_comes_from_the_index() {
        use plinth_runtime::library::folder_index::{INDEX_FILE, WALK_VERSION};
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("One-Q4_K_M").join("imported");
        write(&rev.join("One-Q4_K_M.gguf"), &[7u8; 4096]);

        let first = list(&library);
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(first[0]["files"][0]["name"], "One-Q4_K_M.gguf");
        assert_eq!(first[0]["files"][0]["size_bytes"], 4096);
        let index = library.join("derived").join(INDEX_FILE);
        assert!(index.is_file(), "the walk was kept in {}", index.display());
        assert!(!index.starts_with(library.join("models")), "the index is never written into the model folders");

        // The folder has not changed since it was listed: its own stamp, and a file the folder does not hold.
        let stamp = std::fs::metadata(&rev).unwrap();
        let mtime_ns = stamp.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64;
        let mut revisions = serde_json::Map::new();
        revisions.insert(
            rev.to_string_lossy().into_owned(),
            json!({ "mtime_ns": mtime_ns, "size": stamp.len(), "files": [ { "path": "cached-Q4_K_M.gguf", "size": 4242 } ] }),
        );
        std::fs::write(&index, json!({ "version": WALK_VERSION, "revisions": revisions }).to_string().as_bytes()).unwrap();

        let second = list(&library);
        assert_eq!(second[0]["files"][0]["name"], "cached-Q4_K_M.gguf", "the kept listing, not the folder: {second:?}");
        assert_eq!(second[0]["files"][0]["size_bytes"], 4242);
        std::fs::write(&index, json!({ "version": 0, "revisions": {} }).to_string().as_bytes()).unwrap();
        assert_eq!(list(&library)[0]["files"][0]["name"], "One-Q4_K_M.gguf", "an index of another version is ignored and walked again");
    }

    /// A newly imported model is listed at once (the import forgets the folder's kept listing), not on the next start.
    #[test]
    fn a_new_import_is_listed_at_once() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let src = d.path().join("here").join("One-Q4_K_M");
        write(&src.join("One-Q4_K_M.gguf"), &[7u8; 4096]);
        assert!(list(&library).is_empty(), "the library is empty before the import");
        Library::open(&library).unwrap().import_folder(&src, &plinth_runtime::progress::NullSink).unwrap();
        let listed = list(&library);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0]["repo"], "local/One-Q4_K_M");
        assert_eq!(listed[0]["files"][0]["name"], "One-Q4_K_M.gguf");
    }

    /// Issue #291, the import half: a name is answered by the import of the repository that was asked, never by another
    /// repository's import with the same basename. The aliases a saved selection may use (a basename without its folder, a
    /// relative path, another case) still answer inside that repository; the revision and the library root are part of the
    /// identity; the models page's empty name remains no import answer.
    #[test]
    fn an_import_answers_only_in_its_own_repository() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        // Two imports hold a file with the same name and different bytes: one is `local/Twins`, the other `local/Other`.
        let twins = library.join("models").join("local").join("Twins").join("imported");
        write(&twins.join("Shared-Q8_0.gguf"), &[1u8; 4096]);
        write(&twins.join("sub").join("Eight-Q8_0.gguf"), &[2u8; 4096]);
        let other = library.join("models").join("local").join("Other").join("imported");
        write(&other.join("Shared-Q8_0.gguf"), &[3u8; 4096]);

        // The file is answered by the import that holds it, and only when that import's repository is the one asked.
        assert_eq!(import_with_file(&library, "local/Twins", None, "Shared-Q8_0.gguf").as_deref(), Some("local/Twins"));
        assert_eq!(import_with_file(&library, "local/Twins", None, "shared-q8_0.GGUF").as_deref(), Some("local/Twins"), "a name in another case is the same name");
        assert_eq!(import_with_file(&library, "local/Twins", None, "Eight-Q8_0.gguf").as_deref(), Some("local/Twins"), "a basename names the file inside its folder");
        assert_eq!(import_with_file(&library, "local/Twins", None, "sub/Eight-Q8_0.gguf").as_deref(), Some("local/Twins"), "a relative path names the same file");
        assert_eq!(import_with_file(&library, "local/Twins/", None, "Shared-Q8_0.gguf").as_deref(), Some("local/Twins"), "a trailing slash is the same repository");
        assert_eq!(import_with_file(&library, "local/Other", None, "Shared-Q8_0.gguf").as_deref(), Some("local/Other"), "each import answers for its own file");
        assert_eq!(import_with_file(&library, "SC117/Download", None, "Shared-Q8_0.gguf"), None, "a Hub repository is never backfilled with an import");
        assert_eq!(import_with_file(&library, "local/Twins", None, "Eight-Q4_K_M.gguf"), None, "a file this import does not hold is no answer");
        assert_eq!(import_with_file(&library, "local/Twins", None, ""), None, "the models page's empty name is no import answer");
        assert_eq!(import_with_file(&library, "", None, "Shared-Q8_0.gguf"), None, "no repository is no answer");
        // The revision is part of the identity: `imported` answers its own ask, another revision (or an unpinned ask of a
        // commit-tagged folder) does not.
        assert_eq!(import_with_file(&library, "local/Twins", Some("imported"), "Shared-Q8_0.gguf").as_deref(), Some("local/Twins"));
        assert_eq!(import_with_file(&library, "local/Twins", Some(&"c".repeat(40)), "Shared-Q8_0.gguf"), None);
        // Another library root is not this library's import.
        let elsewhere = d.path().join("other-lib");
        assert_eq!(import_with_file(&elsewhere, "local/Twins", None, "Shared-Q8_0.gguf"), None);
    }

    /// Issue #291: a file a model folder does not hold is never answered with another file of that folder. A selection
    /// whose file was moved away (or renamed) must be refused, not silently turned into the other quantisation beside it;
    /// the same holds for a revision that is not a commit (`main`, `imported`) and for another library root. The models
    /// page's ask (the file omitted) still picks the folder's first model, and the aliases that name the same model — a
    /// variant id, a companion, a name without its folder, a prefix of a real name — still answer.
    #[test]
    fn a_file_name_that_is_not_there_is_never_answered_by_another_file_of_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        // A Hub download whose folder is not a commit, and an imported folder: neither answer is pinned to a revision.
        let main = library.join("models").join("SC117").join("Eight").join("main");
        write(&main.join("Eight-Q8_0.gguf"), &[1u8; 4096]);
        write(&main.join("Eight-Q4_K_M.gguf"), &[2u8; 4096]);
        let imported = library.join("models").join("local").join("Eight").join("imported");
        write(&imported.join("Eight-Q8_0.gguf"), &[3u8; 4096]);
        write(&imported.join("Eight-Q4_K_M.gguf"), &[4u8; 4096]);
        // the file the selection names answers for itself while it is there
        assert_eq!(find_model_path(&library, "SC117/Eight", "Eight-Q8_0.gguf"), Some(main.join("Eight-Q8_0.gguf")));
        assert_eq!(find_model_path(&library, "local/Eight", "Eight-Q8_0.gguf"), Some(imported.join("Eight-Q8_0.gguf")));
        // a pinned commit folder of the same repository must not answer a missing name either
        let commit = "a".repeat(40);
        write(&library.join("models").join("SC117").join("Eight").join(&commit).join("Eight-Q8_0.gguf"), &[5u8; 4096]);

        std::fs::remove_file(main.join("Eight-Q8_0.gguf")).unwrap();
        std::fs::remove_file(imported.join("Eight-Q8_0.gguf")).unwrap();
        // the file is gone: nothing is substituted for it, in either unpinned folder or in a named revision
        assert_eq!(find_model_path(&library, "SC117/Eight", "Eight-Q8_0.gguf"), None, "a missing Q8 is not the Q4 beside it");
        assert_eq!(find_model_path(&library, "local/Eight", "Eight-Q8_0.gguf"), None, "the imported folder is not substituted either");
        assert_eq!(find_model_path_at(&library, "SC117/Eight", Some("main"), "Eight-Q8_0.gguf"), None, "nor is it answered by the commit folder");
        assert_eq!(find_model_path_at(&library, "SC117/Eight", Some(&commit), "Eight-Q8_0.gguf"), Some(library.join("models").join("SC117").join("Eight").join(&commit).join("Eight-Q8_0.gguf")));
        assert_eq!(find_model_path_at(&library, "SC117/Eight", Some("main"), "eight-Q8_0.GGUF"), None, "the same name in another case is the same name");
        assert_eq!(find_model_path(&library, "SC117/Eight", "Eight-Q8_0"), None, "a name without its extension is not the Q4 either");
        assert_eq!(find_model_path(&library, "SC117/Eight", "orphan-Q8_0.gguf"), None, "a renamed file is not the first file of the folder");
        // another library is not an answer
        let other = d.path().join("other-lib");
        assert_eq!(find_model_path(&other, "SC117/Eight", "Eight-Q8_0.gguf"), None);
        // the models page's ask omits the file, and the file that is there still answers for itself
        assert_eq!(find_model_path(&library, "SC117/Eight", ""), Some(main.join("Eight-Q4_K_M.gguf")), "the first model of the folder is the models page's answer");
        assert_eq!(find_model_path(&library, "local/Eight", ""), Some(imported.join("Eight-Q4_K_M.gguf")));
        assert_eq!(find_model_path(&library, "SC117/Eight", "Eight-Q4_K_M.gguf"), Some(main.join("Eight-Q4_K_M.gguf")));
        // an ask that names the model by its stem (an offline catalogue's quantisation) still answers
        assert_eq!(find_model_path(&library, "SC117/Eight", "Eight"), Some(main.join("Eight-Q4_K_M.gguf")));
    }

    /// Issue #291, the start half: a file that is not in the repository the selection names is not borrowed from another
    /// repository's import, even when the basename is the same. A legitimate import (the selection names that import's own
    /// repository) still answers; the models page's empty name keeps the requested folder's first model; a pinned revision
    /// answers only from its own folder.
    #[test]
    fn a_start_never_borrows_the_file_of_another_repository() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        // The requested row: two quantisations under a non-commit download folder, one name also held by another model.
        let download = library.join("models").join("SC117").join("Download").join("main");
        write(&download.join("Shared-Q8_0.gguf"), &[1u8; 4096]);
        write(&download.join("Shared-Q4_K_M.gguf"), &[2u8; 4096]);
        // Another repository's import: same file name, different bytes.
        let twins = library.join("models").join("local").join("Twins").join("imported");
        write(&twins.join("Shared-Q8_0.gguf"), &[3u8; 4096]);
        write(&twins.join("Eight-Q8_0.gguf"), &[4u8; 4096]);

        assert_eq!(
            resolve_selection(&library, "SC117/Download", None, "Shared-Q8_0.gguf"),
            ("SC117/Download".to_string(), Some(download.join("Shared-Q8_0.gguf"))),
            "the file that is there answers for the repository that names it"
        );
        std::fs::remove_file(download.join("Shared-Q8_0.gguf")).unwrap();
        // The file is gone from the named repository: no path at all, and the repository stays the one that was asked.
        assert_eq!(
            resolve_selection(&library, "SC117/Download", None, "Shared-Q8_0.gguf"),
            ("SC117/Download".to_string(), None),
            "another repository's same-named file is never this repository's file"
        );
        // A legitimate import: the selection names the import's own repository, so the file it holds is the answer.
        assert_eq!(
            resolve_selection(&library, "local/Twins", None, "Eight-Q8_0.gguf"),
            ("local/Twins".to_string(), Some(twins.join("Eight-Q8_0.gguf")))
        );
        // Another library root answers nothing for this repository either.
        let other = d.path().join("other-lib");
        assert_eq!(resolve_selection(&other, "SC117/Download", None, "Shared-Q8_0.gguf").1, None);
        // The models page's ask (no file) keeps the requested folder's first model.
        assert_eq!(resolve_selection(&library, "SC117/Download", None, "").1, Some(download.join("Shared-Q4_K_M.gguf")));
        // A pinned revision answers only from the folder that answers for it, never from an import.
        let commit = "b".repeat(40);
        write(&library.join("models").join("SC117").join("Download").join(&commit).join("Shared-Q8_0.gguf"), &[5u8; 4096]);
        assert_eq!(
            resolve_selection(&library, "SC117/Download", Some(&commit), "Shared-Q8_0.gguf").1,
            Some(library.join("models").join("SC117").join("Download").join(&commit).join("Shared-Q8_0.gguf"))
        );
        assert_eq!(resolve_selection(&library, "SC117/Download", Some(&commit), "Shared-Q4_K_M.gguf").1, None, "the pinned folder does not hold it");
    }

    /// Issue #291, the pack half: a missing file name is never answered by a pack (or by a GGUF beside one), and a pack
    /// that is there answers for itself. The models page's ask (the file omitted) keeps the folder's own order.
    #[test]
    fn a_pack_is_never_the_answer_to_a_missing_file_name() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Pack").join("imported");
        write(&rev.join("pack.basalt"), &[1u8; 4096]);
        write(&rev.join("beside-Q4_K_M.gguf"), &[2u8; 4096]);
        assert_eq!(find_model_path(&library, "local/Pack", "pack.basalt"), Some(rev.join("pack.basalt")));
        assert_eq!(find_model_path(&library, "local/Pack", "gone.basalt"), None, "a missing pack is not the GGUF beside it");
        assert_eq!(find_model_path(&library, "local/Pack", "gone-Q8_0.gguf"), None, "a missing GGUF is not the pack");
        assert_eq!(find_model_path(&library, "local/Pack", ""), Some(rev.join("beside-Q4_K_M.gguf")), "the models page's ask keeps the folder's own first file");
        // a directory-shaped ask (the folder of a pack, not the pack file) is not the pack inside it: the id of a
        // pack is its file, so a folder name is refused rather than quietly turned into the file it holds
        let nested = library.join("models").join("local").join("PackDir").join("imported").join("folder.basalt");
        write(&nested.join("pack.basalt"), &[5u8; 4096]);
        assert_eq!(find_model_path(&library, "local/PackDir", "folder.basalt"), None, "a folder is not the pack inside it");
        assert_eq!(find_model_path(&library, "local/PackDir", "folder.basalt/pack.basalt"), Some(nested.join("pack.basalt")), "the pack file is");
    }

    /// A whole source tree that an import dragged in beside the model is cut at the per-folder cap, the folder is named, and
    /// the model's own weights are still listed (issue #137).
    #[test]
    fn a_folder_over_the_cap_still_lists_the_model() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("One-Q4_K_M").join("imported");
        write(&rev.join("One-Q4_K_M.gguf"), &[7u8; 4096]);
        for i in 0..plinth_runtime::library::FOLDER_MAX_FILES + 2 {
            write(&rev.join("src").join(format!("module{i:05}.rs")), b"fn main() {}\n");
        }
        let (rows, caps) = list_with_warnings(&library);
        assert_eq!(rows.len(), 1, "the model is listed: {rows:?}");
        let names: Vec<&str> = rows[0]["files"].as_array().unwrap().iter().filter_map(|f| f["name"].as_str()).collect();
        assert_eq!(names, ["One-Q4_K_M.gguf"], "its weights, not the source tree");
        assert_eq!(caps.len(), 1, "one folder was cut: {caps:?}");
        assert_eq!(caps[0].dir, rev.join("src"));
        assert_eq!(caps[0].listed, plinth_runtime::library::FOLDER_MAX_FILES);
    }

    /// A minimal GGUF header with one stated context length: enough for the probe to say which file it read.
    fn gguf_bytes(ctx: u32) -> Vec<u8> {
        fn text(b: &mut Vec<u8>, v: &str) {
            b.extend_from_slice(&(v.len() as u64).to_le_bytes());
            b.extend_from_slice(v.as_bytes());
        }
        let mut b = Vec::new();
        b.extend_from_slice(b"GGUF");
        b.extend_from_slice(&3u32.to_le_bytes());
        b.extend_from_slice(&2u64.to_le_bytes());
        b.extend_from_slice(&2u64.to_le_bytes());
        text(&mut b, "general.architecture");
        b.extend_from_slice(&8u32.to_le_bytes());
        text(&mut b, "llama");
        text(&mut b, "llama.context_length");
        b.extend_from_slice(&4u32.to_le_bytes());
        b.extend_from_slice(&ctx.to_le_bytes());
        for (name, off) in [("a.weight", 0u64), ("b.weight", 64u64)] {
            text(&mut b, name);
            b.extend_from_slice(&2u32.to_le_bytes());
            b.extend_from_slice(&4u64.to_le_bytes());
            b.extend_from_slice(&4u64.to_le_bytes());
            b.extend_from_slice(&8u32.to_le_bytes());
            b.extend_from_slice(&off.to_le_bytes());
        }
        b.resize(4096, 0);
        b
    }

    /// Issues #378/#345: the CLI writes `v2` and `v3` folders (a branch name is not a commit), and a person's click on
    /// one row must start that row's file. The selection carries the listing's exact file id; it is the only identity
    /// that says which folder is meant when `main`, `v2` and `v3` hold a file with the same name.
    #[test]
    fn an_exact_library_file_id_reads_its_own_folder_never_main_or_the_first_folder() {
        for newest in ["v2", "main"] {
            let d = tempfile::tempdir().unwrap();
            let library = d.path().join("lib");
            let root = library.join("models").join("acme").join("versions");
            let (main, v2, v3) = (root.join("main"), root.join("v2"), root.join("v3"));
            // The library listing is ordered by each folder's mtime: create the folders in the order the CLI wrote them,
            // so both listing orders are covered (the folder written last is the newest row).
            for folder in if newest == "v2" { ["main", "v3", "v2"] } else { ["v2", "v3", "main"] } {
                std::thread::sleep(std::time::Duration::from_millis(20));
                match folder {
                    "main" => write(&main.join("model-Q8_0.gguf"), &[1u8; 4096]),
                    "v2" => {
                        write(&v2.join("model-Q8_0.gguf"), &[2u8; 4096]);
                        write(&v2.join("model-Q4_K_M.gguf"), &[3u8; 4096]);
                    }
                    _ => write(&v3.join("model-Q8_0.gguf"), &[4u8; 4096]),
                }
            }

            let rows = list(&library);
            let ids: Vec<&str> = rows.iter().flat_map(|r| r["files"].as_array().unwrap()).map(|f| f["id"].as_str().unwrap()).collect();
            let main_id = "acme/versions/main/model-Q8_0.gguf";
            let v2_id = "acme/versions/v2/model-Q8_0.gguf";
            let v2_q4 = "acme/versions/v2/model-Q4_K_M.gguf";
            let v3_id = "acme/versions/v3/model-Q8_0.gguf";
            assert!(ids.contains(&v2_id) && ids.contains(&main_id) && ids.contains(&v3_id), "{ids:?}");
            // main + v2: the chosen folder wins, in either listing order, and Q8 is not mixed with the Q4 beside it.
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(v2_id)).1, Some(v2.join("model-Q8_0.gguf")), "{newest}: the v2 row starts v2");
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(main_id)).1, Some(main.join("model-Q8_0.gguf")), "{newest}: the main row starts main");
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q4_K_M.gguf", Some(v2_q4)).1, Some(v2.join("model-Q4_K_M.gguf")), "{newest}: the chosen quantisation");
            // The same file name in another folder is not this row's file.
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some("acme/versions/v3/model-Q4_K_M.gguf")).1, None, "{newest}: no substituted file");
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some("acme/versions/v2/model-Q4_K_M.gguf")).1, None, "{newest}: a Q4 id is not the Q8 selection");
            // No identity keeps the old default exactly: `main` for an unpinned ask.
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", None).1, Some(main.join("model-Q8_0.gguf")), "{newest}: the identityless default is main");
            assert_eq!(resolve_selection(&library, "acme/versions", None, "model-Q8_0.gguf").1, Some(main.join("model-Q8_0.gguf")));

            // v2 + v3 without main: the chosen folder is the folder, not the first one on disk.
            std::fs::remove_dir_all(&main).unwrap();
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(v3_id)).1, Some(v3.join("model-Q8_0.gguf")), "{newest}: v3 starts v3");
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(v2_id)).1, Some(v2.join("model-Q8_0.gguf")), "{newest}: v2 starts v2");
        }
    }

    /// The row the selection names can go away before the start: then nothing is started in its place (no `main`, no
    /// other folder, no download), and a malformed id or one for another repository is refused before anything is read.
    #[test]
    fn a_vanished_or_foreign_library_file_id_is_refused_not_replaced() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let root = library.join("models").join("acme").join("versions");
        let (main, v2) = (root.join("main"), root.join("v2"));
        write(&main.join("model-Q8_0.gguf"), &[1u8; 4096]);
        write(&v2.join("model-Q8_0.gguf"), &[2u8; 4096]);
        let id = "acme/versions/v2/model-Q8_0.gguf";
        assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(id)).1, Some(v2.join("model-Q8_0.gguf")));
        // An old selection without an identity keeps the old main-first default exactly.
        assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", None).1, Some(main.join("model-Q8_0.gguf")));
        std::fs::remove_file(v2.join("model-Q8_0.gguf")).unwrap();
        assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(id)).1, None, "the vanished row is not main");
        std::fs::remove_dir_all(&v2).unwrap();
        assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(id)).1, None, "a removed row is not main");
        // A different library that does not hold the row refuses it; it never answers with its own main.
        let other = d.path().join("other");
        write(&other.join("models").join("acme").join("versions").join("main").join("model-Q8_0.gguf"), &[3u8; 4096]);
        assert_eq!(resolve_choice(&other, "acme/versions", None, "model-Q8_0.gguf", Some(id)).1, None, "a row that is not in this library is refused, not the other library's main");
        // Shapes that could lead a lookup out of the folder, and ids of a row or a repository that is not this one.
        for bad in [
            "acme/versions/v2/../main/model-Q8_0.gguf",
            "acme/versions/v2/sub/../../model-Q8_0.gguf",
            "acme/versions/v2/C:/model-Q8_0.gguf",
            "acme/versions/v2/..\\main\\model-Q8_0.gguf",
            "../versions/v2/model-Q8_0.gguf",
            "acme/other/v2/model-Q8_0.gguf",
            "acme/versions/nope/model-Q8_0.gguf",
            "acme/versions/v2",
            "acme/versions/v2/",
        ] {
            assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(bad)).1, None, "{bad}");
        }
        assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some("acme/versions/main/model-Q8_0.gguf")).1, Some(main.join("model-Q8_0.gguf")));
    }

    /// The pinned contract is untouched: a commit is still answered only through `find_pinned_model_path`, a folder name
    /// (`v2`) is not a commit and cannot become one, and a commit row is not unlocked by a folder id alone.
    #[test]
    fn a_library_id_never_stands_in_for_a_commit() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let root = library.join("models").join("acme").join("versions");
        let commit = "a".repeat(40);
        let v2 = root.join("v2");
        let pinned = root.join(&commit);
        write(&v2.join("model-Q8_0.gguf"), &[1u8; 4096]);
        write(&pinned.join("model-Q8_0.gguf"), &[2u8; 4096]);
        let v2_id = "acme/versions/v2/model-Q8_0.gguf";
        let pin_id = format!("acme/versions/{commit}/model-Q8_0.gguf");
        // A folder name is not a revision: the old pinned rule still refuses it, with or without an id.
        assert_eq!(resolve_choice(&library, "acme/versions", Some("v2"), "model-Q8_0.gguf", None).1, None);
        assert_eq!(resolve_choice(&library, "acme/versions", Some("v2"), "model-Q8_0.gguf", Some(v2_id)).1, None);
        assert_eq!(find_pinned_model_path(&library, "acme/versions", "v2", "model-Q8_0.gguf"), None);
        // A commit row is not answered from its folder name alone (no commit in the selection).
        assert_eq!(resolve_choice(&library, "acme/versions", None, "model-Q8_0.gguf", Some(&pin_id)).1, None);
        assert_eq!(listed_model_path(&library, "acme/versions", None, "model-Q8_0.gguf", &pin_id), None);
        // With the commit it is the pinned file, and another folder's id cannot redirect it.
        assert_eq!(resolve_choice(&library, "acme/versions", Some(&commit), "model-Q8_0.gguf", Some(&pin_id)).1, Some(pinned.join("model-Q8_0.gguf")));
        assert_eq!(resolve_choice(&library, "acme/versions", Some(&commit), "model-Q8_0.gguf", Some(v2_id)).1, None);
        assert_eq!(resolve_choice(&library, "acme/versions", Some(&commit), "model-Q8_0.gguf", None).1, Some(pinned.join("model-Q8_0.gguf")));
    }

    /// An import that keeps its bytes on another volume is still answered from the sidecar's own path (never one built
    /// from the id), and once the sidecar is gone the row is refused instead of reverting to a folder guess.
    #[test]
    fn a_referenced_import_answers_from_its_sidecar_and_not_from_an_assembled_path() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Remote").join("imported");
        let source = d.path().join("elsewhere").join("Remote-Q8_0.gguf");
        write(&source, &[9u8; 4096]);
        write(
            &rev.join("plinth.import.json"),
            serde_json::to_vec(&json!({
                "schema": 1, "source_folder": d.path().join("elsewhere"), "imported_unix": 0,
                "referenced": [{ "path": "Remote-Q8_0.gguf", "absolute": source.clone(), "size": 4096, "sha256": "" }],
            }))
            .unwrap()
            .as_slice(),
        );
        let rows = list(&library);
        let row = rows.iter().find(|r| r["repo"] == "local/Remote").unwrap_or_else(|| panic!("{rows:?}"));
        let id = row["files"][0]["id"].as_str().unwrap().to_string();
        assert_eq!(resolve_choice(&library, "local/Remote", None, "Remote-Q8_0.gguf", Some(&id)).1, Some(source.clone()));
        // The sidecar is the only thing that names bytes outside the folder: without it the file is not this row's.
        std::fs::remove_file(rev.join("plinth.import.json")).unwrap();
        assert_eq!(resolve_choice(&library, "local/Remote", None, "Remote-Q8_0.gguf", Some(&id)).1, None);
    }

    /// The probe of the parameters page names the same row as the page and the start: an exact id reads that folder's
    /// file, a vanished row is an error (never `main`), and the old identityless probe keeps its main-first answer.
    #[tokio::test]
    async fn the_probe_of_an_exact_library_file_id_reads_that_folder() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let root = library.join("models").join("acme").join("versions");
        let (main, v2) = (root.join("main"), root.join("v2"));
        write(&main.join("model-Q8_0.gguf"), &gguf_bytes(6144));
        write(&v2.join("model-Q8_0.gguf"), &gguf_bytes(4096));
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());
        let v2_id = "acme/versions/v2/model-Q8_0.gguf";
        let main_id = "acme/versions/main/model-Q8_0.gguf";
        // The page passes the row's folder as `revision` (the id part); the id is what selects the file.
        assert_eq!(listed_probe(&app, "acme/versions", Some("v2"), Some("model-Q8_0.gguf"), v2_id).await.unwrap()["ctx_train"], 4096);
        assert_eq!(listed_probe(&app, "acme/versions", None, Some("model-Q8_0.gguf"), v2_id).await.unwrap()["ctx_train"], 4096);
        assert_eq!(listed_probe(&app, "acme/versions", Some("main"), Some("model-Q8_0.gguf"), main_id).await.unwrap()["ctx_train"], 6144);
        // Another folder's name with this id is not this id's row.
        assert!(listed_probe(&app, "acme/versions", Some("main"), Some("model-Q8_0.gguf"), v2_id).await.is_err());
        assert_eq!(library_probe(&app, "acme/versions", None, Some("model-Q8_0.gguf")).await.unwrap()["ctx_train"], 6144, "the identityless probe is unchanged (main)");
        std::fs::remove_file(v2.join("model-Q8_0.gguf")).unwrap();
        assert!(listed_probe(&app, "acme/versions", Some("v2"), Some("model-Q8_0.gguf"), v2_id).await.is_err(), "a vanished row is not answered by main");
    }

    /// Issue #291 (the report's extra pitfall): a launch of a model whose bytes stay outside the library (an import in
    /// place) has an identity only for the files the model folder lists. A picked family companion used to be paired with
    /// the first main file of the **source** folder — a file this library never listed — so the start had no id at all and
    /// a saved launch profile was refused as "this model is not in the library". The pairing now comes from the library's
    /// own listing, so the start reads the model the row lists and its profile applies.
    #[test]
    fn a_companion_of_an_import_in_place_is_paired_with_the_file_the_library_lists() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let source = d.path().join("elsewhere").join("Remote");
        let rev = library.join("models").join("local").join("Remote").join("imported");
        // the source folder holds another model that sorts first: it was never imported, so it is not this model
        write(&source.join("A-Other-Q4_K_M.gguf"), &[1u8; 64]);
        write(&source.join("Remote-Q8_0.gguf"), &[9u8; 4096]);
        write(&source.join("Remote-MTP-Q8_0.gguf"), &[8u8; 512]);
        write(
            &rev.join(plinth_runtime::library::IMPORT_SIDECAR),
            serde_json::to_vec(&json!({
                "schema": 1, "source_folder": source, "imported_unix": 0,
                "referenced": [
                    { "path": "Remote-Q8_0.gguf", "absolute": source.join("Remote-Q8_0.gguf"), "size": 4096, "sha256": "" },
                    { "path": "Remote-MTP-Q8_0.gguf", "absolute": source.join("Remote-MTP-Q8_0.gguf"), "size": 512, "sha256": "" },
                ],
            }))
            .unwrap()
            .as_slice(),
        );

        // the draft layer a person may pick from the row is prepared as the main file of the same row
        let picked = resolve_choice(&library, "local/Remote", None, "Remote-MTP-Q8_0.gguf", None).1.unwrap_or_else(|| panic!("the companion resolves"));
        assert_eq!(picked, source.join("Remote-Q8_0.gguf"), "the library's own main, not the first file of the source folder");
        assert_eq!(model_id_of(&library, &picked).as_deref(), Some("local/Remote/imported/Remote-Q8_0.gguf"), "the start keeps the model's identity");
        // and a file the library does not list is still refused, never answered with a file beside it
        write(&source.join("Remote-NotImported-Q8_0.gguf"), &[7u8; 32]);
        assert_eq!(resolve_choice(&library, "local/Remote", None, "Remote-NotImported-Q8_0.gguf", None).1, None);
    }

    /// Issue #291 x #340: an import in place of an MTP-named full model keeps the listed model's identity when its
    /// true draft or projector is selected. Pairing reads the header of every listed candidate, so the full model is
    /// the main model (not a draft) and its saved default profile reloads while the bytes stay in the source folder.
    #[test]
    fn a_companion_of_an_mtp_named_full_model_imported_in_place_keeps_the_listed_identity() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let repo = "local/RemoteMtp";
        let rev = library.join("models").join("local").join("RemoteMtp").join("imported");
        let source = d.path().join("elsewhere").join("RemoteMtp");
        let main_name = "Qwen3.8-27B-CODER-MAX-MTP-Q8_0.gguf";
        let draft_name = "Qwen3.8-27B-Q4_K_M-MTP-Q8_0.gguf";
        let projector_name = "mmproj-BF16.gguf";
        let main_bytes = structured_gguf("qwen35", Some("model"), Some(65), Some(1), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]);
        let draft_bytes = structured_gguf("qwen4exp-mtp", None, Some(1), None, &["mtp.fc_embedding.weight"]);
        let projector_bytes = structured_gguf("clip", Some("mmproj"), None, None, &["mm.0.weight"]);
        let main = source.join(main_name);
        let draft = source.join(draft_name);
        let projector = source.join(projector_name);
        write(&main, &main_bytes);
        write(&draft, &draft_bytes);
        write(&projector, &projector_bytes);
        // An unlisted larger main file beside them in the source folder is never borrowed by the library selection.
        write(&source.join("Zz-Unlisted-Main.gguf"), &structured_gguf("qwen35", Some("model"), Some(80), Some(1), &["blk.0.attn_q.weight", "blk.79.nextn.eh_proj.weight"]));
        write(
            &rev.join(plinth_runtime::library::IMPORT_SIDECAR),
            serde_json::to_vec(&json!({
                "schema": 1, "source_folder": source, "imported_unix": 0,
                "referenced": [
                    { "path": main_name, "absolute": main.clone(), "size": main_bytes.len() as u64, "sha256": "" },
                    { "path": draft_name, "absolute": draft.clone(), "size": draft_bytes.len() as u64, "sha256": "" },
                    { "path": projector_name, "absolute": projector.clone(), "size": projector_bytes.len() as u64, "sha256": "" },
                ],
            }))
            .unwrap()
            .as_slice(),
        );

        // The listed full MTP model is itself; its true draft and projector prepare it from the listing.
        assert_eq!(resolve_choice(&library, repo, None, main_name, None).1, Some(main.clone()));
        for name in [draft_name, projector_name] {
            let picked = resolve_choice(&library, repo, None, name, None).1.unwrap_or_else(|| panic!("{name} resolves to the listed main"));
            assert_eq!(picked, main, "{name} pairs with the MTP-named full model");
        }
        let id = format!("{repo}/imported/{main_name}");
        assert_eq!(model_id_of(&library, &main).as_deref(), Some(id.as_str()));
        assert_eq!(plinth_runtime::gguf_peek::file_role(&main), plinth_core::native::PackRole::Main);
        assert_eq!(plinth_runtime::gguf_peek::file_role(&draft), plinth_core::native::PackRole::Draft);

        // Save a default profile for that identity and read it back through the referenced path.
        let eng_lib = plinth_engines::Library::new(&library);
        let store = plinth_engines::modelmeta::ModelStore::new(&eng_lib);
        let mut profile = plinth_engines::modelmeta::LaunchProfile::new("ref-mtp");
        profile.context = Some(12_288);
        store.save_profile(&id, profile).unwrap();
        store.set_default_profile(&id, Some("ref-mtp")).unwrap();
        let params = d.path().join("params");
        let launch = plinth_engines::modelmeta::resolve_launch_with_params(&eng_lib, &id, None, false, Some(&params)).unwrap();
        assert_eq!(launch.model_path, main);
        assert_eq!(launch.options.context, Some(12_288));
    }

    /// Issue #291, the native pack companion: an import in place of a `.strata` package keeps its bytes in the source
    /// folder, and a picked MTP draft layer still belongs to the main pack the library folder lists. Pairing it through
    /// `native_package` read the source folder and could prepare an unlisted, larger main pack there — no library id,
    /// so the saved launch profile was refused. The listing alone decides, and nothing in the source folder changes.
    #[test]
    fn a_strata_companion_of_an_import_in_place_is_paired_with_the_listed_main_pack() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let source = d.path().join("elsewhere").join("Pack");
        let rev = library.join("models").join("local").join("Pack").join("imported");
        let listed_main = source.join("Remote-Main.strata");
        let unlisted_bigger = source.join("Zz-Unlisted-Main.strata");
        let companion_rel = "MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata";
        let companion = source.join(companion_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        write(&listed_main, &[1u8; 1024]);
        write(&unlisted_bigger, &[2u8; 8192]);
        write(&companion, &[3u8; 64]);
        let untouched = || (std::fs::read(&listed_main).unwrap(), std::fs::read(&unlisted_bigger).unwrap(), std::fs::read(&companion).unwrap());
        let before = untouched();
        write(
            &rev.join(plinth_runtime::library::IMPORT_SIDECAR),
            serde_json::to_vec(&json!({
                "schema": 1, "source_folder": source, "imported_unix": 0,
                "referenced": [
                    { "path": "Remote-Main.strata", "absolute": listed_main.clone(), "size": 1024, "sha256": "" },
                    { "path": companion_rel, "absolute": companion.clone(), "size": 64, "sha256": "" },
                ],
            }))
            .unwrap()
            .as_slice(),
        );

        let picked = resolve_choice(&library, "local/Pack", None, companion_rel, None).1.unwrap_or_else(|| panic!("the companion resolves"));
        assert_eq!(picked, listed_main, "the listed main, not the larger main file of the source folder");
        assert_eq!(model_id_of(&library, &picked).as_deref(), Some("local/Pack/imported/Remote-Main.strata"));
        // The same when the row's exact companion id is sent along, as a saved selection does.
        let companion_id = format!("local/Pack/imported/{companion_rel}");
        let picked_by_id = resolve_choice(&library, "local/Pack", None, companion_rel, Some(&companion_id)).1.unwrap_or_else(|| panic!("the exact companion id resolves"));
        assert_eq!(picked_by_id, listed_main);
        assert_eq!(model_id_of(&library, &picked_by_id).as_deref(), Some("local/Pack/imported/Remote-Main.strata"));
        assert_eq!(untouched(), before, "no source file was moved, rewritten or removed");
    }

    /// Issue #291 / review: a companion in one variant folder is paired with the main file of that variant, never with
    /// the first main file of another variant in the same model folder (which would load another quantisation and read
    /// its profile).
    #[test]
    fn a_companion_in_a_variant_folder_is_paired_with_its_own_variants_main() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Variants").join("imported");
        write(&rev.join("Q4").join("Model-Q4.gguf"), &[1u8; 1024]);
        write(&rev.join("Q8").join("Model-Q8.gguf"), &[2u8; 2048]);
        write(&rev.join("Q8").join("Model-MTP.gguf"), &[3u8; 64]);
        write(&rev.join("Q4").join("Model.strata"), &[4u8; 1024]);
        write(&rev.join("Q8").join("Model.strata"), &[5u8; 2048]);
        write(&rev.join("Q8").join("MTP").join("Model-MTP.strata"), &[6u8; 64]);

        let gguf = resolve_choice(&library, "local/Variants", None, "Q8/Model-MTP.gguf", None).1.unwrap_or_else(|| panic!("the Q8 draft resolves"));
        assert_eq!(gguf, rev.join("Q8").join("Model-Q8.gguf"), "the Q8 draft pairs with the Q8 main, not Q4");
        assert_eq!(model_id_of(&library, &gguf).as_deref(), Some("local/Variants/imported/Q8/Model-Q8.gguf"));
        let pack = resolve_choice(&library, "local/Variants", None, "Q8/MTP/Model-MTP.strata", None).1.unwrap_or_else(|| panic!("the Q8 pack draft resolves"));
        assert_eq!(pack, rev.join("Q8").join("Model.strata"), "the Q8 pack draft pairs with the Q8 pack, not its Q4 sibling");
        assert_eq!(model_id_of(&library, &pack).as_deref(), Some("local/Variants/imported/Q8/Model.strata"));
    }

    /// Issue #291 / review: a native pack companion only pairs with a main pack of its own format, never with the
    /// other native format in the same folder (which would hand a Basalt file to the Strata route or the reverse).
    #[test]
    fn a_native_companion_never_pairs_with_the_other_native_format() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Mixed").join("imported");
        write(&rev.join("Main.strata"), &[1u8; 1024]);
        write(&rev.join("Other.basalt"), &[2u8; 8192]);
        write(&rev.join("Draft-MTP.strata"), &[3u8; 64]);
        write(&rev.join("Draft-MTP.basalt"), &[4u8; 64]);

        let strata = resolve_choice(&library, "local/Mixed", None, "Draft-MTP.strata", None).1.unwrap_or_else(|| panic!("the strata draft resolves"));
        assert_eq!(strata, rev.join("Main.strata"), "the Strata draft pairs with the listed Strata main, not the larger Basalt file");
        assert_eq!(model_id_of(&library, &strata).as_deref(), Some("local/Mixed/imported/Main.strata"));
        let basalt = resolve_choice(&library, "local/Mixed", None, "Draft-MTP.basalt", None).1.unwrap_or_else(|| panic!("the basalt draft resolves"));
        assert_eq!(basalt, rev.join("Other.basalt"), "the Basalt draft pairs with the Basalt main");
        assert_eq!(model_id_of(&library, &basalt).as_deref(), Some("local/Mixed/imported/Other.basalt"));
    }

    /// Issue #291 / review: equal-sized main packs keep the last path, the tie-break the UI mirrors.
    #[test]
    fn equal_sized_native_mains_follow_the_path_order() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Tie").join("imported");
        write(&rev.join("A.strata"), &[1u8; 1024]);
        write(&rev.join("B.strata"), &[2u8; 1024]);
        write(&rev.join("Draft-MTP.strata"), &[3u8; 64]);
        let picked = resolve_choice(&library, "local/Tie", None, "Draft-MTP.strata", None).1.unwrap_or_else(|| panic!("the draft resolves"));
        assert_eq!(picked, rev.join("B.strata"), "the last equal maximum is chosen in both Rust and the UI");
    }

    /// Review: a surviving native companion in an import in place is never a launch identity on its own. The library
    /// keeps it listed, but a start must refuse it before the native loader walks the source folder and can pick an
    /// unlisted replacement pack that was never imported (and whose bytes would run with the companion's profile).
    #[test]
    fn a_native_companion_without_a_listed_main_is_refused_before_the_native_loader_can_pick_an_unlisted_pack() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let source = d.path().join("elsewhere").join("Pack");
        let rev = library.join("models").join("local").join("Pack").join("imported");
        let companion_rel = "MTP/Draft-MTP.strata";
        let companion = source.join(companion_rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let replacement = source.join("Replacement.strata");
        write(&companion, &[3u8; 64]);
        write(&replacement, &[4u8; 8192]);
        // The only listed file is the surviving companion: the main pack referenced earlier is gone from the source.
        write(
            &rev.join(plinth_runtime::library::IMPORT_SIDECAR),
            serde_json::to_vec(&json!({
                "schema": 1, "source_folder": source, "imported_unix": 0,
                "referenced": [
                    { "path": "Gone-Main.strata", "absolute": source.join("Gone-Main.strata"), "size": 1024, "sha256": "" },
                    { "path": companion_rel, "absolute": companion.clone(), "size": 64, "sha256": "" },
                ],
            }))
            .unwrap()
            .as_slice(),
        );
        let rows = list(&library);
        let listed: Vec<&str> = rows[0]["files"].as_array().unwrap().iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(listed, vec![companion_rel], "the companion stays visible in the library");
        // The fixture really is one the native loader redirects to the unlisted replacement when handed the companion.
        let loaded = plinth_engines::ModelFiles::open(&companion).unwrap_or_else(|e| panic!("the replacement is a readable native model: {e}"));
        assert_eq!(loaded.first(), replacement.as_path(), "the native loader would pick the unlisted replacement from the source folder");
        let companion_id = format!("local/Pack/imported/{companion_rel}");
        // Start resolution refuses the companion, by exact id and by legacy name, before the native loader is called.
        assert_eq!(resolve_choice(&library, "local/Pack", None, companion_rel, None).1, None);
        assert_eq!(resolve_choice(&library, "local/Pack", None, companion_rel, Some(&companion_id)).1, None);
        // With a listed main of its own format beside it, the companion still resolves to that listed main, never the
        // larger unlisted replacement in the source folder.
        let listed_main_rel = "Remote-Main.strata";
        let listed_main = source.join(listed_main_rel);
        write(&listed_main, &[1u8; 1024]);
        write(
            &rev.join(plinth_runtime::library::IMPORT_SIDECAR),
            serde_json::to_vec(&json!({
                "schema": 1, "source_folder": source, "imported_unix": 0,
                "referenced": [
                    { "path": listed_main_rel, "absolute": listed_main.clone(), "size": 1024, "sha256": "" },
                    { "path": companion_rel, "absolute": companion.clone(), "size": 64, "sha256": "" },
                ],
            }))
            .unwrap()
            .as_slice(),
        );
        assert_eq!(resolve_choice(&library, "local/Pack", None, companion_rel, None).1, Some(listed_main.clone()));
        assert_eq!(resolve_choice(&library, "local/Pack", None, companion_rel, Some(&companion_id)).1, Some(listed_main));
    }

    /// Review: an identityless selection (a saved legacy companion without a library id or revision) resolves the same
    /// row the library list shows: `main` first, then the most recently modified folder. The UI and the start must not
    /// pick different rows when two versions list a file with the same name and have different defaults.
    #[test]
    fn an_identityless_companion_follows_the_same_row_order_as_the_library_list() {
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let repo = "acme/versions";
        let old = library.join("models").join("acme").join("versions").join("a-old");
        let new = library.join("models").join("acme").join("versions").join("z-new");
        write(&old.join("Model.gguf"), &[1u8; 1024]);
        write(&old.join("Model-MTP.gguf"), &[2u8; 64]);
        std::thread::sleep(std::time::Duration::from_millis(40));
        write(&new.join("Model.gguf"), &[3u8; 1024]);
        write(&new.join("Model-MTP.gguf"), &[4u8; 64]);
        let rows = list(&library);
        assert_eq!(rows[0]["id"], json!("acme/versions@z-new"), "the newest row is listed first: {rows:?}");
        assert_eq!(rows[1]["id"], json!("acme/versions@a-old"));
        let picked = resolve_choice(&library, repo, None, "Model-MTP.gguf", None).1.unwrap_or_else(|| panic!("the legacy companion resolves"));
        assert_eq!(picked, new.join("Model.gguf"), "the legacy companion uses the same newest row the list shows");
    }

    /// Review: two variants with the same main basename in one referenced import are resolved through their own
    /// companions to distinct main ids, and saving a profile through one companion (the main id the UI maps it to)
    /// never changes the other variant's profiles.
    #[test]
    fn two_same_named_variant_mains_resolved_through_their_companions_keep_separate_profiles() {
        use plinth_engines::modelmeta::{LaunchProfile, ModelStore, FILE_NAME};
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let source = d.path().join("elsewhere").join("Variants");
        let rev = library.join("models").join("local").join("Variants").join("imported");
        let mut referenced = Vec::new();
        for rel in ["Q4/Model.strata", "Q4/MTP/Model-MTP.strata", "Q8/Model.strata", "Q8/MTP/Model-MTP.strata"] {
            let absolute = source.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
            write(&absolute, &[9u8; 64]);
            referenced.push(json!({ "path": rel, "absolute": absolute, "size": 64, "sha256": "" }));
        }
        write(
            &rev.join(plinth_runtime::library::IMPORT_SIDECAR),
            serde_json::to_vec(&json!({ "schema": 1, "source_folder": source, "imported_unix": 0, "referenced": referenced })).unwrap().as_slice(),
        );
        let q4_companion = "Q4/MTP/Model-MTP.strata";
        let q8_companion = "Q8/MTP/Model-MTP.strata";
        let q4_main = resolve_choice(&library, "local/Variants", None, q4_companion, None).1.unwrap_or_else(|| panic!("the Q4 companion resolves"));
        let q8_main = resolve_choice(&library, "local/Variants", None, q8_companion, Some(&format!("local/Variants/imported/{q8_companion}"))).1.unwrap_or_else(|| panic!("the Q8 companion resolves"));
        assert_eq!(q4_main, source.join("Q4").join("Model.strata"));
        assert_eq!(q8_main, source.join("Q8").join("Model.strata"));
        let q4_id = model_id_of(&library, &q4_main).unwrap();
        let q8_id = model_id_of(&library, &q8_main).unwrap();
        assert_eq!((q4_id.as_str(), q8_id.as_str()), ("local/Variants/imported/Q4/Model.strata", "local/Variants/imported/Q8/Model.strata"));
        let store = ModelStore::new(&plinth_engines::Library::new(&library));
        store.save_profile(&q8_id, LaunchProfile::new("q8-default")).unwrap();
        assert_eq!(store.get(&q8_id).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["q8-default"]);
        assert!(store.get(&q4_id).unwrap().profiles.is_empty(), "Q4 must not inherit the profile saved through Q8's companion");
        store.save_profile(&q4_id, LaunchProfile::new("q4-default")).unwrap();
        assert_eq!(store.get(&q8_id).unwrap().profiles.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["q8-default"]);
        let raw: Value = serde_json::from_slice(&std::fs::read(rev.join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(raw["models"]["Q4/Model.strata"]["profiles"][0]["name"], "q4-default", "{raw}");
        assert_eq!(raw["models"]["Q8/Model.strata"]["profiles"][0]["name"], "q8-default", "{raw}");
        assert!(raw["models"].get("Model.strata").is_none(), "no shared basename entry: {raw}");
    }

    #[tokio::test]
    async fn an_incomplete_split_stays_selectable_in_local_card_and_offers_strata_without_a_chosen_ple() {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Qwen4 Split").join("imported");
        let bytes = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen4exp".into()))
            .kv("qwen4exp.block_count", V::U32(41))
            .kv("qwen4exp.embedding_length", V::U32(2048))
            .kv("qwen4exp.embedding_length_per_layer_input", V::U32(128))
            .kv("qwen4exp.ple.head_offsets", V::ArrU32(vec![0, 10]))
            .kv("qwen4exp.ple.head_vocab_sizes", V::ArrU32(vec![10, 10]))
            .kv("split.no", V::U32(0))
            .kv("split.count", V::U32(2))
            .kv("split.tensors.count", V::U32(2))
            .tensor("blk.0.attn_q.weight", &[4, 4], 0)
            .build(64);
        write(&rev.join("set-00001-of-00002.gguf"), &bytes);
        let app = Arc::new(App::for_test(d.path()));
        // Blackwell/RTX 50: PolyStrata is normally the first seat for complete GGUFs, but an incomplete split can only
        // be prepared as Strata's explicit PLE pairing, so the card must lead with Strata and show its PLE controls.
        let profile: plinth_runtime::hardware::HardwareProfile = serde_json::from_value(json!({
            "gpus": [{"name":"RTX 5070 Ti fixture","vendor":"nvidia","integrated":false,"vram_total_mib":16384,
                "driver_version":"621.47","compute_capability":"12.0","source":"nvidia_smi"}],
            "volumes":[], "notes":[], "probe_ms":0, "summary":{"gpu_class":"high_end","tips":[],"storage":[]}
        })).unwrap();
        *app.hw.lock().unwrap() = Some(Arc::new(profile));
        app.settings.lock().unwrap().active_library = Some(library.clone());
        let card = local_card(&app, "local/Qwen4 Split").await.unwrap_or_else(|e| panic!("an incomplete split must stay selectable: {e}"));
        assert_eq!(card["files"][0]["name"], "set-00001-of-00002.gguf", "{card}");
        assert_eq!(card["engine_default"], "strata", "an incomplete split must default to the one engine that can pair its PLE piece: {card}");
        assert_eq!(card["engine_order"][0]["engine"], "strata", "{card}");
        assert!(card["engines"].as_array().is_some_and(|a| a.iter().any(|x| x == "strata")), "Strata stays offered for the incomplete qwen4 split: {card}");
        assert!(card["engine_order"].as_array().is_some_and(|a| a.iter().any(|x| x["engine"] == "strata")), "{card}");
        assert_eq!(std::fs::read_dir(&rev).unwrap().count(), 1, "carding writes nothing next to the model");
    }

    #[tokio::test]
    async fn an_incomplete_split_with_a_proven_saved_ple_still_defaults_to_strata_on_blackwell() {
        use plinth_hub::gguf::builder::{GgufBuilder, V};
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("Qwen4 Split Saved").join("imported");
        let bytes = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen4exp".into()))
            .kv("qwen4exp.block_count", V::U32(41))
            .kv("qwen4exp.embedding_length", V::U32(2048))
            .kv("qwen4exp.embedding_length_per_layer_input", V::U32(128))
            .kv("qwen4exp.ple.head_offsets", V::ArrU32(vec![0, 10]))
            .kv("qwen4exp.ple.head_vocab_sizes", V::ArrU32(vec![10, 10]))
            .kv("split.no", V::U32(0))
            .kv("split.count", V::U32(2))
            .kv("split.tensors.count", V::U32(2))
            .tensor("blk.0.attn_q.weight", &[4, 4], 0)
            .build(64);
        write(&rev.join("set-00001-of-00002.gguf"), &bytes);
        let ple = GgufBuilder::new()
            .kv("split.no", V::U32(1))
            .kv("split.count", V::U32(2))
            .kv("split.tensors.count", V::U32(2))
            .tensor("per_layer_token_embd.weight", &[128, 32], 8)
            .build(128 / 32 * 34 * 32);
        let ple_dir = library.join("models").join("local").join("Shared PLE").join("imported");
        write(&ple_dir.join("Alt-PLE.gguf"), &ple);
        write(
            &rev.join("plinth.model.json"),
            json!({"schema": 1, "models": {"set-00001-of-00002.gguf": {"ple_gguf": "local/Shared PLE/imported/Alt-PLE.gguf"}}})
                .to_string()
                .as_bytes(),
        );
        let app = Arc::new(App::for_test(d.path()));
        let profile: plinth_runtime::hardware::HardwareProfile = serde_json::from_value(json!({
            "gpus": [{"name":"RTX 5070 Ti fixture","vendor":"nvidia","integrated":false,"vram_total_mib":16384,
                "driver_version":"621.47","compute_capability":"12.0","source":"nvidia_smi"}],
            "volumes":[], "notes":[], "probe_ms":0, "summary":{"gpu_class":"high_end","tips":[],"storage":[]}
        })).unwrap();
        *app.hw.lock().unwrap() = Some(Arc::new(profile));
        app.settings.lock().unwrap().active_library = Some(library.clone());
        let path = rev.join("set-00001-of-00002.gguf");
        let lib = plinth_engines::Library::new(&library);
        let opts = crate::real::qeng::ple_options(&lib, &library, &path, plinth_engines::adapter::SideInputs::for_engine(plinth_engines::EngineId::Strata)).unwrap();
        assert_eq!(opts.ple_gguf.as_deref(), Some(ple_dir.join("Alt-PLE.gguf").as_path()), "the saved proven PLE pairing resolves");
        assert!(crate::real::qeng::model_files_for_launch(&path, plinth_engines::EngineId::Strata, opts.ple_gguf.as_deref()).is_ok());
        let before: Vec<_> = std::fs::read_dir(&rev).unwrap().map(|e| e.unwrap().file_name()).collect();
        let card = local_card(&app, "local/Qwen4 Split Saved").await.unwrap_or_else(|e| panic!("a saved pairing must stay selectable: {e}"));
        assert_eq!(card["engine_default"], "strata", "{card}");
        assert_eq!(card["engine_order"][0]["engine"], "strata", "{card}");
        let after: Vec<_> = std::fs::read_dir(&rev).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(before.len(), after.len(), "carding writes nothing next to the model");
    }

    /// Codex r4967715696: a split under quantization/multi-level subfolders must pair physical shard
    /// names inside its own directory while the library-relative path stays the row's identity. Same-named
    /// sibling folders never lend pieces to each other; missing/renamed/ambiguous pieces stay actionable.
    #[test]
    fn nested_split_shards_pair_inside_their_own_directory_and_keep_relative_identity() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");

        // Multi-level same-directory split: exact row Prepare/Start and the engine opener agree.
        let repo = "synthetic/Nested-Split-GGUF";
        let dir = root.join("models").join(repo).join("main").join("nested").join("Q4_K_M").join("deep");
        let rel = "nested/Q4_K_M/deep/m-00001-of-00002.gguf";
        write(&dir.join("m-00001-of-00002.gguf"), &gguf_bytes(4096));
        write(&dir.join("m-00002-of-00002.gguf"), &gguf_bytes(8192));
        let id = format!("{repo}/main/{rel}");
        let exact = resolve_listed_model_file(&root, repo, None, rel, &id, ShardCheck::CachedOrFresh)
            .expect("a complete multi-level nested split resolves in its actual directory");
        assert_eq!(exact.path, dir.join("m-00001-of-00002.gguf"));
        assert_eq!(exact.file, rel, "the row keeps its library-relative file identity");
        assert_eq!(resolve_choice(&root, repo, None, rel, Some(&id)).1, Some(exact.path.clone()));
        let opened = plinth_engines::ModelFiles::from_gguf(&exact.path).unwrap();
        assert_eq!(opened.shards, vec![dir.join("m-00001-of-00002.gguf"), dir.join("m-00002-of-00002.gguf")]);

        // Same-named sibling folders: each split pairs only inside its own directory.
        let sib_repo = "synthetic/Nested-Siblings-GGUF";
        let sib = root.join("models").join(sib_repo).join("main");
        for (folder, fill) in [("Q4_K_M", 1u8), ("Q6_K", 2u8)] {
            write(&sib.join(folder).join("m-00001-of-00002.gguf"), &gguf_bytes(4096 + fill as u32));
            write(&sib.join(folder).join("m-00002-of-00002.gguf"), &gguf_bytes(8192 + fill as u32));
            let rel = format!("{folder}/m-00001-of-00002.gguf");
            let id = format!("{sib_repo}/main/{rel}");
            let exact = resolve_listed_model_file(&root, sib_repo, None, &rel, &id, ShardCheck::CachedOrFresh)
                .unwrap_or_else(|| panic!("{folder}: nested sibling row resolves"));
            assert_eq!(exact.path, sib.join(folder).join("m-00001-of-00002.gguf"), "{folder}");
            let opened = plinth_engines::ModelFiles::from_gguf(&exact.path).unwrap();
            assert_eq!(opened.shards, vec![sib.join(folder).join("m-00001-of-00002.gguf"), sib.join(folder).join("m-00002-of-00002.gguf")], "{folder}");
        }

        // A part in another same-named sibling folder is never borrowed to complete the set.
        let cross_repo = "synthetic/Nested-Cross-GGUF";
        let cross = root.join("models").join(cross_repo).join("main");
        write(&cross.join("Q4_K_M").join("m-00001-of-00002.gguf"), &gguf_bytes(4096));
        write(&cross.join("Q6_K").join("m-00002-of-00002.gguf"), &gguf_bytes(8192));
        let cross_rel = "Q4_K_M/m-00001-of-00002.gguf";
        let cross_id = format!("{cross_repo}/main/{cross_rel}");
        assert!(resolve_listed_model_file(&root, cross_repo, None, cross_rel, &cross_id, ShardCheck::CachedOrFresh).is_none(), "no cross-directory pairing");
        let missing = listed_split_missing(&root, cross_repo, cross_rel, &cross_id).expect("a missing nested piece keeps the engine's ShardMissing");
        assert!(matches!(missing, plinth_engines::Error::ShardMissing { expected: 2, .. }), "{missing:?}");

        // Missing nested piece stays actionable and creates nothing beside the selected row.
        let missing_repo = "synthetic/Nested-Missing-GGUF";
        let missing_dir = root.join("models").join(missing_repo).join("main").join("nested").join("Q4_K_M");
        let missing_rel = "nested/Q4_K_M/m-00001-of-00002.gguf";
        write(&missing_dir.join("m-00001-of-00002.gguf"), &gguf_bytes(4096));
        let missing_id = format!("{missing_repo}/main/{missing_rel}");
        assert!(resolve_listed_model_file(&root, missing_repo, None, missing_rel, &missing_id, ShardCheck::CachedOrFresh).is_none());
        let missing = listed_split_missing(&root, missing_repo, missing_rel, &missing_id).expect("missing nested shard is named");
        assert!(matches!(missing, plinth_engines::Error::ShardMissing { expected: 2, .. }), "{missing:?}");
        assert_eq!(std::fs::read_dir(&missing_dir).unwrap().count(), 1, "resolution never creates or renames shards");

        // Downloader-renamed nested shard resolves; two renamed copies stay ambiguous and never delete/rename files.
        let ren_repo = "synthetic/Nested-Renamed-GGUF";
        let ren_dir = root.join("models").join(ren_repo).join("main").join("nested").join("Q4_K_M");
        let ren_rel = "nested/Q4_K_M/m-00001-of-00002.gguf";
        write(&ren_dir.join("m-00001-of-00002.gguf"), &gguf_bytes(4096));
        write(&ren_dir.join("m-00002-of-00002-2.gguf"), &gguf_bytes(8192));
        let ren_id = format!("{ren_repo}/main/{ren_rel}");
        let resolved = resolve_listed_model_file(&root, ren_repo, None, ren_rel, &ren_id, ShardCheck::CachedOrFresh).expect("unique renamed nested piece resolves");
        assert_eq!(resolved.path, ren_dir.join("m-00001-of-00002.gguf"));
        assert_eq!(plinth_engines::ModelFiles::from_gguf(&resolved.path).unwrap().shards, vec![ren_dir.join("m-00001-of-00002.gguf"), ren_dir.join("m-00002-of-00002-2.gguf")]);
        write(&ren_dir.join("m-00002-of-00002-3.gguf"), &gguf_bytes(8192));
        assert!(resolve_listed_model_file(&root, ren_repo, None, ren_rel, &ren_id, ShardCheck::CachedOrFresh).is_none(), "ambiguous renamed nested pieces are refused");
        assert!(ren_dir.join("m-00002-of-00002-2.gguf").is_file() && ren_dir.join("m-00002-of-00002-3.gguf").is_file(), "refusal keeps every piece in place");
    }

    /// Codex r4967715696 + #356: a nested mixed import resolves the physical first shard from the source
    /// directory only after manifest verification, refuses a tampered later shard, and the explicit-PLE
    /// AllowMissingLast route keeps a missing nested last piece addressable without accepting a physical one.
    #[test]
    fn nested_mixed_import_and_ple_last_shard_keep_directory_boundaries() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let repo = "local/NestedMixed";
        let rel_first = "nested/Q4_K_M/m-00001-of-00002.gguf";
        let rel_last = "nested/Q4_K_M/m-00002-of-00002.gguf";
        let src = d.path().join("elsewhere").join("NestedMixed");
        let first_bytes = gguf_bytes(4096);
        let last_bytes = gguf_bytes(8192);
        write(&src.join(rel_first), &first_bytes);
        write(&src.join(rel_last), &last_bytes);
        let rev = root.join("models").join(repo).join("imported");
        write(&rev.join(rel_first), &first_bytes);
        write(&rev.join("plinth.import.json"), json!({
            "schema": 1, "source_folder": src, "imported_unix": 0,
            "referenced": [{ "path": rel_last, "absolute": src.join(rel_last), "size": last_bytes.len(), "sha256": "" }],
        }).to_string().as_bytes());
        write(&rev.join(MANIFEST_FILE), json!({
            "schema": 1, "id": repo, "family": "nested", "variant": "custom", "name": "imported", "engines": ["llama_cpp", "strata"],
            "files": [
                { "path": rel_first, "role": "weights", "size": first_bytes.len(), "sha256": sha256(&src.join(rel_first)), "shared": false },
                { "path": rel_last, "role": "weights", "size": last_bytes.len(), "sha256": sha256(&src.join(rel_last)), "shared": false },
            ],
        }).to_string().as_bytes());
        let id = format!("{repo}/imported/{rel_first}");

        let exact = resolve_listed_model_file(&root, repo, None, rel_first, &id, ShardCheck::Fresh)
            .expect("the verified nested mixed source set resolves");
        assert_eq!(exact.path, src.join(rel_first), "the first shard comes from the source directory holding its sibling");
        assert_eq!(exact.file, rel_first, "the library-relative identity is kept");
        let opened = plinth_engines::ModelFiles::from_gguf(&exact.path).unwrap();
        assert_eq!(opened.shards, vec![src.join(rel_first), src.join(rel_last)]);

        // A same-size tamper of the later nested source shard is refused, keeping the library link untouched.
        let mut changed = last_bytes.clone();
        *changed.last_mut().unwrap() ^= 0x55;
        write(&src.join(rel_last), &changed);
        assert!(resolve_listed_model_file(&root, repo, None, rel_first, &id, ShardCheck::Fresh).is_none(), "tampered nested later shard refused");
        assert_eq!(std::fs::read(rev.join(rel_first)).unwrap(), first_bytes);
        write(&src.join(rel_last), &last_bytes);

        // Nested #356 PLE route: strict refuses a missing last piece, AllowMissingLast resolves the nested first shard.
        let ple_repo = "local/NestedPle";
        let ple_rev = root.join("models").join(ple_repo).join("imported");
        let ple_rel = "nested/Q4_K_M/set-00001-of-00003.gguf";
        write(&ple_rev.join(ple_rel), &gguf_bytes(4096));
        write(&ple_rev.join("nested/Q4_K_M/set-00002-of-00003.gguf"), &gguf_bytes(4096));
        let ple_id = format!("{ple_repo}/imported/{ple_rel}");
        assert!(resolve_listed_model_file(&root, ple_repo, None, ple_rel, &ple_id, ShardCheck::CachedOrFresh).is_none(), "strict keeps refusing the missing nested last piece");
        let allow = resolve_listed_model_file_allowing_missing_last(&root, ple_repo, None, ple_rel, &ple_id, ShardCheck::CachedOrFresh)
            .expect("AllowMissingLast resolves a nested first shard for the explicit PLE proof");
        assert_eq!(allow.path, ple_rev.join(ple_rel));
        assert_eq!(allow.launch_target(ple_repo), Some((ple_rel, ple_id.clone())));
        let missing = listed_split_missing(&root, ple_repo, ple_rel, &ple_id).expect("missing nested last is named");
        assert!(matches!(missing, plinth_engines::Error::ShardMissing { expected: 3, .. }), "{missing:?}");
        // A physical uppercase extension last piece in the nested directory is visible to AllowMissingLast and blocks it.
        write(&ple_rev.join("nested/Q4_K_M/set-00003-of-00003.GGUF"), &gguf_bytes(4096));
        assert!(split_part_exists(&ple_rev.join("nested/Q4_K_M"), "set", 3, 3));
    }

    /// WSL ext4 dynamic check of the #335/#364 case-sensitive extension gap: a unique unrenamed `.GGUF`
    /// extension variant resolves exactly like the engine opener, while basename case, `+0002` decoys and
    /// multiple extension variants stay refused and `AllowMissingLast` still sees a physical uppercase last shard.
    /// Runs on non-Windows tempdirs naturally, or on Windows against a case-sensitive ext4 directory named by
    /// `PLINTH_TEST_CASE_DIR` (e.g. `\\\\wsl.localhost\\Plinth-Linux-I\\var\\tmp\\...`).
    #[test]
    fn case_sensitive_extension_variants_match_the_engine_and_keep_case_and_ambiguity() {
        let env_dir = std::env::var_os("PLINTH_TEST_CASE_DIR").map(PathBuf::from);
        if env_dir.is_none() && cfg!(windows) {
            return;
        }
        let owned;
        let base = match env_dir {
            Some(p) => p,
            None => { owned = tempfile::tempdir().unwrap(); owned.path().to_path_buf() }
        };
        std::fs::create_dir_all(&base).unwrap();
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let probe = base.join(format!("plinth-case-{}-{stamp}", std::process::id()));
        std::fs::create_dir_all(&probe).unwrap();
        let valid = gguf_bytes(4096);

        // Unique uppercase extension variant resolves for the complete split and agrees with the engine.
        let root = probe.join("lib");
        let repo = "synthetic/Case-Split";
        let dir = root.join("models").join(repo).join("main");
        write(&dir.join("Set-Mixed-00001-of-00003.gguf"), &valid);
        write(&dir.join("Set-Mixed-00002-of-00003.GGUF"), &valid);
        write(&dir.join("Set-Mixed-00003-of-00003.gguf"), &valid);
        let opened = plinth_engines::ModelFiles::from_gguf(&dir.join("Set-Mixed-00001-of-00003.gguf")).unwrap();
        assert_eq!(opened.shards.len(), 3);
        assert_eq!(opened.shards[1].file_name().unwrap().to_string_lossy(), "Set-Mixed-00002-of-00003.GGUF");
        assert_eq!(split_part_file(&dir, "Set-Mixed", 2, 3).unwrap().file_name().unwrap().to_string_lossy(), "Set-Mixed-00002-of-00003.GGUF");
        assert!(split_part_exists(&dir, "Set-Mixed", 2, 3));
        let row_id = format!("{repo}/main/Set-Mixed-00001-of-00003.gguf");
        let resolved = resolve_listed_model_file(&root, repo, None, "Set-Mixed-00001-of-00003.gguf", &row_id, ShardCheck::CachedOrFresh)
            .expect("the desktop exact-row resolver accepts the unique uppercase extension the engine opens");
        assert_eq!(resolved.path, dir.join("Set-Mixed-00001-of-00003.gguf"));

        // The full stem stays case-sensitive: a lowercase base is not the same split row.
        let case_dir = probe.join("basename-case");
        write(&case_dir.join("Set-Case-00001-of-00002.gguf"), &valid);
        write(&case_dir.join("set-case-00002-of-00002.GGUF"), &valid);
        assert!(split_part_file(&case_dir, "Set-Case", 2, 2).is_none());
        assert!(!split_part_exists(&case_dir, "Set-Case", 2, 2));
        assert!(matches!(plinth_engines::ModelFiles::from_gguf(&case_dir.join("Set-Case-00001-of-00002.gguf")), Err(plinth_engines::Error::ShardMissing { .. })));

        // Two distinct extension-case variants are ambiguous, never a present part or a silently missing one.
        let amb = probe.join("ambiguous");
        write(&amb.join("Set-Amb-00001-of-00002.gguf"), &valid);
        write(&amb.join("Set-Amb-00002-of-00002.GGUF"), &valid);
        write(&amb.join("Set-Amb-00002-of-00002.Gguf"), &valid);
        assert!(split_part_file(&amb, "Set-Amb", 2, 2).is_none());
        assert!(split_part_exists(&amb, "Set-Amb", 2, 2), "an ambiguous physical last shard is never treated as absent");
        assert!(matches!(plinth_engines::ModelFiles::from_gguf(&amb.join("Set-Amb-00001-of-00002.gguf")), Err(plinth_engines::Error::ShardMissing { .. })));

        // `+0002` is a decoy count spelling, not the canonical shard or an extension variant.
        let plus = probe.join("plus");
        write(&plus.join("Set-Plus-00001-of-00002.gguf"), &valid);
        write(&plus.join("Set-Plus-+0002-of-00002.GGUF"), &valid);
        assert!(split_part_file(&plus, "Set-Plus", 2, 2).is_none());
        assert!(!split_part_exists(&plus, "Set-Plus", 2, 2), "the +0002 decoy must not count as the missing last piece");
        assert!(matches!(plinth_engines::ModelFiles::from_gguf(&plus.join("Set-Plus-00001-of-00002.gguf")), Err(plinth_engines::Error::ShardMissing { .. })));

        // Downloader-renamed ambiguity stays refused, and a physical uppercase last shard is still visible to AllowMissingLast.
        let ren = probe.join("renamed");
        write(&ren.join("Set-Ren-00001-of-00002.gguf"), &valid);
        write(&ren.join("Set-Ren-00002-of-00002-2.gguf"), &valid);
        write(&ren.join("Set-Ren-00002-of-00002-3.gguf"), &valid);
        assert!(split_part_file(&ren, "Set-Ren", 2, 2).is_none());
        assert!(split_part_exists(&ren, "Set-Ren", 2, 2));
        let missing = probe.join("physical-last");
        write(&missing.join("Set-Last-00001-of-00003.gguf"), &valid);
        write(&missing.join("Set-Last-00002-of-00003.gguf"), &valid);
        write(&missing.join("Set-Last-00003-of-00003.GGUF"), &valid);
        assert!(split_part_exists(&missing, "Set-Last", 3, 3), "an unlisted physical uppercase final shard must block AllowMissingLast");

        // Nested quantization directory on the same case-sensitive ext4 filesystem: physical name pairing
        // works inside the subfolder, basename case stays strict, and ambiguous nested extensions refuse.
        let nroot = probe.join("nested-lib");
        let nrepo = "synthetic/Nested-Case";
        let ndir = nroot.join("models").join(nrepo).join("main").join("deep").join("Q4_K_M");
        write(&ndir.join("Set-Nested-00001-of-00003.gguf"), &valid);
        write(&ndir.join("Set-Nested-00002-of-00003.GGUF"), &valid);
        write(&ndir.join("Set-Nested-00003-of-00003.gguf"), &valid);
        let nrel = "deep/Q4_K_M/Set-Nested-00001-of-00003.gguf";
        let nid = format!("{nrepo}/main/{nrel}");
        let nopened = plinth_engines::ModelFiles::from_gguf(&ndir.join("Set-Nested-00001-of-00003.gguf")).unwrap();
        assert_eq!(nopened.shards.len(), 3);
        assert_eq!(nopened.shards[1].file_name().unwrap().to_string_lossy(), "Set-Nested-00002-of-00003.GGUF");
        let resolved = resolve_listed_model_file(&nroot, nrepo, None, nrel, &nid, ShardCheck::CachedOrFresh)
            .expect("the desktop exact-row resolver accepts the nested unique uppercase extension");
        assert_eq!(resolved.path, ndir.join("Set-Nested-00001-of-00003.gguf"));
        let ncase = probe.join("nested-basename-case");
        write(&ncase.join("deep/Q4_K_M/Set-Nest-00001-of-00002.gguf"), &valid);
        write(&ncase.join("deep/Q4_K_M/set-nest-00002-of-00002.GGUF"), &valid);
        assert!(split_part_file(&ncase.join("deep/Q4_K_M"), "Set-Nest", 2, 2).is_none(), "nested basename case stays strict");
        let namb = probe.join("nested-ambiguous");
        write(&namb.join("deep/Q4_K_M/Set-Namb-00001-of-00002.gguf"), &valid);
        write(&namb.join("deep/Q4_K_M/Set-Namb-00002-of-00002.GGUF"), &valid);
        write(&namb.join("deep/Q4_K_M/Set-Namb-00002-of-00002.Gguf"), &valid);
        assert!(split_part_file(&namb.join("deep/Q4_K_M"), "Set-Namb", 2, 2).is_none());
        assert!(split_part_exists(&namb.join("deep/Q4_K_M"), "Set-Namb", 2, 2), "nested ambiguous extension case blocks AllowMissingLast");

        let _ = std::fs::remove_dir_all(&probe);
    }

/// Devin new 0002 resolver half: an explicit local filename without a row id must match the
    /// exact listed file only — a near quantisation, a backup prefix, another path or ambiguous
    /// duplicate basename is refused; case-insensitive exact/path-qualified hits still resolve,
    /// and the unspecified-file recommendation is unchanged.
    #[test]
    fn named_local_prepare_file_requires_an_exact_unique_hit() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let repo = "local/Named";
        let rev = root.join("models").join("local").join("Named").join("imported");
        let bytes = gguf_bytes(4096);
        write(&rev.join("model-Q4.gguf"), &bytes);
        write(&rev.join("model-Q4-backup.gguf"), &bytes);
        // Exact top-level hits (case-insensitive) answer with the listed file; missing names never fall
        // through to a substring/subsequence or another path.
        assert_eq!(resolve_named_local_file(&root, repo, "model-Q4.gguf").unwrap().path, rev.join("model-Q4.gguf"));
        assert_eq!(resolve_named_local_file(&root, repo, "MODEL-q4.GGUF").unwrap().path, rev.join("model-Q4.gguf"));
        assert!(resolve_named_local_file(&root, repo, "model-Q4_K_M.gguf").is_none());
        assert!(resolve_named_local_file(&root, repo, "other/model-Q4.gguf").is_none());
        assert!(resolve_named_local_file(&root, repo, "").is_none());
        // A missing exact name is refused even when a backup model contains it as a prefix.
        std::fs::remove_file(rev.join("model-Q4.gguf")).unwrap();
        assert!(resolve_named_local_file(&root, repo, "model-Q4.gguf").is_none(), "never substitute model-Q4-backup.gguf");
        // A unique basename in a subfolder resolves, and case-insensitive path qualification resolves too.
        write(&rev.join("nested/Model-Q4.GGUF"), &bytes);
        assert_eq!(resolve_named_local_file(&root, repo, "model-q4.gguf").unwrap().path, rev.join("nested/Model-Q4.GGUF"));
        assert_eq!(resolve_named_local_file(&root, repo, "nested/model-q4.gguf").unwrap().path, rev.join("nested/Model-Q4.GGUF"));
        assert_eq!(resolve_named_local_file(&root, repo, "nested\\model-q4.gguf").unwrap().path, rev.join("nested/Model-Q4.GGUF"), "a saved Windows relative separator names the same listed path");
        // Duplicate basename in another subfolder is ambiguous without a path; path-qualified still resolves.
        write(&rev.join("other/Model-Q4.GGUF"), &bytes);
        assert!(resolve_named_local_file(&root, repo, "model-q4.gguf").is_none(), "two basenames are ambiguous");
        assert_eq!(resolve_named_local_file(&root, repo, "nested/model-q4.gguf").unwrap().path, rev.join("nested/Model-Q4.GGUF"));
        assert_eq!(resolve_named_local_file(&root, repo, "other/model-q4.gguf").unwrap().path, rev.join("other/Model-Q4.GGUF"));
        // The old unspecified-file recommendation still picks a model from the folder.
        assert!(resolve_model_file(&root, repo, None, "", false).is_some(), "empty name keeps the folder's recommendation");
    }

    /// Saved companion selections keep the companion filename on the running page while
    /// `launch_model_id` records the main file it redirected to. The chat's vision lookup must
    /// follow that redirect only inside the exact listed row/revision/id it recorded and refuse
    /// every other repository, folder, file, revision or traversal.
    #[test]
    fn vision_model_path_follows_a_saved_companion_only_inside_the_exact_listed_row() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let repo = "local/CompanionLookup";
        let dir = root.join("models").join("local").join("CompanionLookup").join("imported");
        let main = dir.join("Model.gguf");
        let projector = dir.join("mmproj-F16.gguf");
        let companion = dir.join("Model-MTP-Q8_0.gguf");
        let other = dir.join("Other.gguf");
        write(&main, &structured_gguf("llama", Some("model"), Some(2), None, &["blk.0.attn_q.weight"]));
        write(&projector, &structured_gguf("clip", Some("mmproj"), None, None, &["mm.0.weight"]));
        write(&companion, &structured_gguf("qwen35", None, Some(1), Some(1), &["blk.0.nextn.eh_proj.weight", "blk.0.nextn.enorm.weight"]));
        write(&other, &structured_gguf("llama", Some("model"), Some(2), None, &["blk.0.attn_q.weight"]));
        let main_id = format!("{repo}/imported/Model.gguf");
        let companion_id = format!("{repo}/imported/Model-MTP-Q8_0.gguf");
        let other_id = format!("{repo}/imported/Other.gguf");

        // The normal main id is still answered exactly, and the companion -> main redirect works
        // for the recorded main id as well as for the companion's own strict id.
        assert_eq!(vision_model_path(&root, repo, None, "Model.gguf", Some(&main_id)), Some(main.clone()));
        assert_eq!(vision_model_path(&root, repo, None, "Model-MTP-Q8_0.gguf", Some(&main_id)), Some(main.clone()));
        assert_eq!(vision_model_path(&root, repo, None, "Model-MTP-Q8_0.gguf", Some(&companion_id)), Some(main.clone()));
        assert_eq!(vision_model_path(&root, repo, None, "mmproj-F16.gguf", Some(&main_id)), Some(main.clone()));
        // Wrong repository, another main file, another row id, traversal or a missing file is refused.
        assert!(vision_model_path(&root, "local/Other", None, "Model-MTP-Q8_0.gguf", Some(&main_id)).is_none());
        assert!(vision_model_path(&root, repo, None, "Other.gguf", Some(&main_id)).is_none(), "another model file is not a companion redirect");
        assert!(vision_model_path(&root, repo, None, "Model-MTP-Q8_0.gguf", Some(&other_id)).is_none(), "another main id is not answered by this companion");
        assert!(vision_model_path(&root, repo, None, "Model-MTP-Q8_0.gguf", Some(&format!("{repo}/other/Model.gguf"))).is_none());
        assert!(vision_model_path(&root, repo, None, "../Model-MTP-Q8_0.gguf", Some(&main_id)).is_none());
        assert!(vision_model_path(&root, repo, None, "Model-MTP-Q8_0.gguf", Some(&format!("{repo}/imported/../imported/Model.gguf"))).is_none());
        assert!(vision_model_path(&root, repo, None, "Missing-MTP-Q8_0.gguf", Some(&main_id)).is_none());

        // A pinned commit row is answered only when the page names its exact revision and id;
        // the companion redirect never unlocks a pinned row without the revision.
        let commit = "a".repeat(40);
        let rev = root.join("models").join("local").join("CompanionLookup").join(&commit);
        let rev_model = rev.join("Model.gguf");
        write(&rev_model, &structured_gguf("llama", Some("model"), Some(2), None, &["blk.0.attn_q.weight"]));
        let pinned_id = format!("{repo}/{commit}/Model.gguf");
        assert_eq!(vision_model_path(&root, repo, Some(&commit), "Model.gguf", Some(&pinned_id)), Some(rev_model));
        assert!(vision_model_path(&root, repo, None, "Model.gguf", Some(&pinned_id)).is_none());
        assert!(vision_model_path(&root, repo, Some(&commit), "Model-MTP-Q8_0.gguf", Some(&pinned_id)).is_none());

        std::fs::remove_file(&main).unwrap();
        assert!(vision_model_path(&root, repo, None, "Model-MTP-Q8_0.gguf", Some(&main_id)).is_none(), "a deleted redirected main file is refused");

        // A filename that starts with a space is part of the recorded identity: trimming it would
        // turn a real listed model into a missing lookup and disable chat images for that model.
        let lead_repo = "local/LeadingSpace";
        let lead_dir = root.join("models").join("local").join("LeadingSpace").join("imported");
        let lead_file = lead_dir.join(" Model.gguf");
        write(&lead_file, &structured_gguf("llama", Some("model"), Some(2), None, &["blk.0.attn_q.weight"]));
        let lead_id = format!("{lead_repo}/imported/ Model.gguf");
        assert_eq!(vision_model_path(&root, lead_repo, None, " Model.gguf", Some(&lead_id)), Some(lead_file),
            "a leading space in the filename is preserved by the vision lookup");
    }

    #[test]
    fn a_ninfer_file_is_listed_in_the_desktop_library() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rev = root.join("models/local/NInfer-Demo/imported");
        write(&rev.join("demo-Q4_K_M.ninfer"), b"NINFER\0\0");
        write(&rev.join("demo-Q4_K_M.ngram-q8.ninfer"), b"NINFER\0\0");
        let rows = list(root);
        let row = rows.iter().find(|r| r["repo"] == "local/NInfer-Demo").unwrap_or_else(|| panic!("NInfer model missing from desktop library listing: {rows:?}"));
        let files = row["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "the base pack and its n-gram table are both listed: {row:?}");
        let file = &files[0];
        assert_eq!(file["name"], "demo-Q4_K_M.ninfer");
        assert_eq!(file["kind"], "model");
        assert_eq!(file["id"], "local/NInfer-Demo/imported/demo-Q4_K_M.ninfer");
        assert_eq!(files[1]["name"], "demo-Q4_K_M.ngram-q8.ninfer");
        assert_eq!(files[1]["kind"], "draft", "an optional n-gram override table is a companion, never a model: {row:?}");
        assert_eq!(import_file_kind(&rev.join("demo-Q4_K_M.ngram-q8.ninfer")), "draft");
    }

    #[tokio::test]
    async fn a_ninfer_ngram_table_is_a_companion_never_the_default_model() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("lib");
        let app = Arc::new(App::for_test(&d.path().join("profile")));
        app.settings.lock().unwrap().active_library = Some(root.clone());

        // Same folder: the base .ninfer pack is the model; the .ngram-*.ninfer table is support.
        let pair = root.join("models/local/NInfer-Pair/imported");
        write(&pair.join("demo-Q4_K_M.ninfer"), b"placeholder");
        write(&pair.join("demo-Q4_K_M.ngram-q8.ninfer"), b"placeholder");
        let base = "local/NInfer-Pair";
        let base_file = pair.join("demo-Q4_K_M.ninfer");
        assert_eq!(find_model_path(&root, base, ""), Some(base_file.clone()), "the default resolver chooses the base pack");
        assert_eq!(find_model_path(&root, base, "demo-Q4_K_M.ngram-q8.ninfer"), Some(base_file.clone()), "selecting the table prepares the base pack");
        let rows = list(&root);
        let row = rows.iter().find(|r| r["repo"] == base).unwrap_or_else(|| panic!("base row missing: {rows:?}"));
        let files = row["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "{row:?}");
        assert_eq!(files[0]["name"], "demo-Q4_K_M.ninfer");
        assert_eq!(files[1]["kind"], "draft");
        let card = local_card(&app, base).await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["files"][0]["name"], "demo-Q4_K_M.ninfer", "the local card names the base pack: {card}");
        assert_eq!(card["engine_default"], "ninfer", "{card}");

        // Only the table: it stays visible as a companion but is neither the default model nor a card.
        let only = root.join("models/local/NInfer-OnlyTable/imported");
        write(&only.join("demo-Q4_K_M.ngram-q8.ninfer"), b"placeholder");
        let only_repo = "local/NInfer-OnlyTable";
        assert_eq!(find_model_path(&root, only_repo, ""), None, "a lone table is not the default model");
        assert_eq!(find_model_path(&root, only_repo, "demo-Q4_K_M.ngram-q8.ninfer"), None, "a lone table cannot be selected as a model");
        let rows = list(&root);
        let row = rows.iter().find(|r| r["repo"] == only_repo).expect("the lone companion stays listed");
        assert_eq!(row["files"][0]["kind"], "draft");
        assert!(local_card(&app, only_repo).await.is_err(), "the local card refuses a folder with no model file");
    }

    #[cfg(windows)]
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum DesktopRecoveryCase {
        None,
        Pending,
        Retained,
    }

    #[cfg(windows)]
    struct DesktopImportRig {
        _temp: tempfile::TempDir,
        app: Arc<App>,
        handle: AppHandle,
        library_a: PathBuf,
        library_b: PathBuf,
        model_dir: PathBuf,
        new_source: PathBuf,
        settings_path: PathBuf,
        settings_before: Vec<u8>,
        library_a_before: std::collections::BTreeMap<String, Vec<u8>>,
        model_before: std::collections::BTreeMap<String, Vec<u8>>,
    }

    #[cfg(windows)]
    fn snapshot_tree(root: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        fn walk(root: &Path, dir: &Path, out: &mut std::collections::BTreeMap<String, Vec<u8>>) {
            let Ok(rd) = std::fs::read_dir(dir) else { return };
            for entry in rd.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(root, &path, out);
                } else if path.is_file() {
                    let rel = path.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/");
                    out.insert(rel, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut out = std::collections::BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    /// Mirrors the runtime library tests' private junction fixture/cleanup: create with `mklink /J`,
    /// remove only the link with `remove_dir` (never recursive delete), and do that on Drop so a
    /// failed assertion cannot leave the link behind or touch the target.
    #[cfg(windows)]
    struct TestJunction {
        link: PathBuf,
    }

    #[cfg(windows)]
    impl Drop for TestJunction {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.link);
        }
    }

    #[cfg(windows)]
    fn test_junction(link: &Path, target: &Path) -> TestJunction {
        use std::process::Command;
        let win = |p: &Path| p.to_string_lossy().replace('/', "\\");
        let ok = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(win(link))
            .arg(win(target))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        assert!(ok, "this test needs a real directory junction");
        TestJunction { link: link.to_path_buf() }
    }

    #[cfg(windows)]
    fn desktop_import_rig(recovery: DesktopRecoveryCase, active_b: bool) -> DesktopImportRig {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let temp = tempfile::tempdir().unwrap();
        let mount = temp.path().join("mount");
        std::fs::create_dir_all(&mount).unwrap();
        let library_a = temp.path().join("library-a");
        let library_b = mount.join("Plinth");
        Library::open(&library_a).unwrap();
        write(&library_a.join("a-sentinel.txt"), b"library-a sentinel");

        let old_source = temp.path().join("old source").join("Model");
        write(&old_source.join("old-Q4_K_M.gguf"), b"old model bytes");
        let lib_b = Library::open(&library_b).unwrap();
        let imported = lib_b.import_folder(&old_source, &plinth_runtime::progress::NullSink).unwrap();
        let model_dir = imported.model_dir;
        let recovery_root = match recovery {
            DesktopRecoveryCase::None => None,
            DesktopRecoveryCase::Pending => {
                let root = model_dir.join(".plinth-binding-pending");
                write(&root.join("pending"), b"");
                write(&root.join("original").join("plinth.model.json"), b"pending original");
                write(&root.join("candidate").join("plinth.model.json"), b"pending candidate");
                Some(root)
            }
            DesktopRecoveryCase::Retained => {
                let root = model_dir.join(".plinth-binding-retained");
                write(&root.join("forward-entry").join("plinth.model.json"), b"retained original bytes");
                Some(root)
            }
        };
        let _ = recovery_root;
        let new_source = temp.path().join("new source").join("Model");
        write(&new_source.join("new-Q8_0.gguf"), b"new model bytes");

        let profile = temp.path().join("profile");
        std::fs::create_dir_all(&profile).unwrap();
        let settings_path = profile.join("settings.json");
        let store = plinth_runtime::settings::SettingsStore::at(&settings_path);
        let mut settings = plinth_runtime::Settings::default();
        settings.library_roots = vec![library_a.clone(), library_b.clone()];
        settings.active_library = if active_b { Some(library_b.clone()) } else { None };
        store.save(&settings).unwrap();
        let settings_before = std::fs::read(&settings_path).unwrap();

        let app = Arc::new(App::for_test(&profile));
        *app.hw.lock().unwrap() = Some(Arc::new(plinth_runtime::HardwareProfile {
            cpu: None,
            memory: None,
            gpus: vec![],
            cuda_driver_version: None,
            volumes: vec![plinth_runtime::hardware::VolumeInfo {
                mount: mount.to_string_lossy().into_owned(),
                label: None,
                filesystem: None,
                total_bytes: 1 << 40,
                free_bytes: 1 << 39,
                media_type: plinth_runtime::hardware::MediaType::Ssd,
                disk_model: None,
                fixed: true,
            }],
            os: None,
            summary: Default::default(),
            notes: vec![],
            probe_ms: 0,
        }));
        let handle = {
            use tauri::Manager;
            tauri::Builder::default()
                .any_thread()
                .manage(app.clone())
                .build(tauri::generate_context!())
                .expect("isolated Tauri handle")
                .handle()
                .clone()
        };
        let library_a_before = snapshot_tree(&library_a);
        let model_before = snapshot_tree(&model_dir);
        DesktopImportRig {
            _temp: temp,
            app,
            handle,
            library_a,
            library_b,
            model_dir,
            new_source,
            settings_path,
            settings_before,
            library_a_before,
            model_before,
        }
    }

    #[cfg(windows)]
    async fn run_desktop_import(rig: &DesktopImportRig, replace: bool) -> Result<Value, String> {
        let src = rig.new_source.to_string_lossy().into_owned();
        // The source path has a space in its parent, so preview guess does not contact the Hub.
        import_folder_with_shared(
            &rig.app,
            &rig.handle,
            src,
            true,
            vec![],
            replace,
            vec![],
        ).await
    }

    #[cfg(windows)]
    async fn preview_desktop_import(rig: &DesktopImportRig, path: &Path) -> Result<Value, String> {
        import_folder_with_shared(
            &rig.app,
            &rig.handle,
            path.to_string_lossy().into_owned(),
            false,
            vec![],
            false,
            vec![],
        ).await
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_replace_pending_recovery_refuses_before_library_adoption() {
        let rig = desktop_import_rig(DesktopRecoveryCase::Pending, false);
        assert_eq!(rig.app.settings().active_library, None);
        assert_eq!(rig.app.library_root().await, rig.library_b);
        let error = run_desktop_import(&rig, true).await.unwrap_err();
        let error: Value = serde_json::from_str(&error).unwrap_or_else(|_| panic!("not coded error: {error}"));
        assert_eq!(error["code"], "invalid_request", "{error}");
        let detail = error["params"]["detail"].as_str().unwrap_or_default();
        assert!(detail.contains(".plinth-binding-pending"), "{detail}");
        assert_eq!(std::fs::read(&rig.settings_path).unwrap(), rig.settings_before, "pending refusal must not persist a library selection");
        assert_eq!(rig.app.settings().active_library, None);
        assert_eq!(rig.app.library_root().await, rig.library_b);
        assert_eq!(snapshot_tree(&rig.model_dir), rig.model_before);
        assert_eq!(snapshot_tree(&rig.library_a), rig.library_a_before);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_replace_retained_only_recovery_refuses_before_library_adoption() {
        let rig = desktop_import_rig(DesktopRecoveryCase::Retained, false);
        assert_eq!(rig.app.settings().active_library, None);
        assert_eq!(rig.app.library_root().await, rig.library_b);
        let error = run_desktop_import(&rig, true).await.unwrap_err();
        let error: Value = serde_json::from_str(&error).unwrap_or_else(|_| panic!("not coded error: {error}"));
        assert_eq!(error["code"], "invalid_request", "{error}");
        let detail = error["params"]["detail"].as_str().unwrap_or_default();
        assert!(detail.contains(".plinth-binding-retained"), "{detail}");
        assert!(detail.contains("Nothing was deleted or moved"), "{detail}");
        assert_eq!(std::fs::read(&rig.settings_path).unwrap(), rig.settings_before, "failed replace must not persist a library selection");
        assert_eq!(rig.app.settings().active_library, None);
        assert_eq!(rig.app.library_root().await, rig.library_b);
        assert_eq!(snapshot_tree(&rig.model_dir), rig.model_before, "old model and retained original must stay intact");
        assert_eq!(snapshot_tree(&rig.library_a), rig.library_a_before);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_replace_without_recovery_still_imports_and_adopts_library() {
        let rig = desktop_import_rig(DesktopRecoveryCase::None, false);
        let result = run_desktop_import(&rig, true).await.unwrap();
        assert_eq!(result["added"], json!(true), "{result}");
        assert_eq!(rig.app.settings().active_library, Some(rig.library_b.clone()));
        let saved: Value = serde_json::from_slice(&std::fs::read(&rig.settings_path).unwrap()).unwrap();
        assert_eq!(saved["active_library"], json!(rig.library_b.to_string_lossy()), "{saved}");
        assert!(rig.model_dir.join("new-Q8_0.gguf").is_file());
        assert!(!rig.model_dir.join("old-Q4_K_M.gguf").exists());
        assert_eq!(snapshot_tree(&rig.library_a), rig.library_a_before);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_non_replace_controls_still_reach_normal_conflict_and_keep_retained_entries() {
        let rig = desktop_import_rig(DesktopRecoveryCase::Retained, true);
        assert_eq!(rig.app.settings().active_library, Some(rig.library_b.clone()));
        let error = run_desktop_import(&rig, false).await.unwrap_err();
        let error: Value = serde_json::from_str(&error).unwrap_or_else(|_| panic!("not coded error: {error}"));
        assert_ne!(error["code"], "invalid_request", "a non-replacing import must not be turned into a recovery refusal: {error}");
        assert_eq!(error["code"], "import_conflict", "{error}");
        let detail = error["params"].to_string();
        assert!(!detail.contains(".plinth-binding-retained"), "{error}");
        assert_eq!(std::fs::read(&rig.settings_path).unwrap(), rig.settings_before);
        assert_eq!(rig.app.settings().active_library, Some(rig.library_b.clone()));
        assert_eq!(snapshot_tree(&rig.model_dir), rig.model_before);
        assert_eq!(snapshot_tree(&rig.library_a), rig.library_a_before);
    }

    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn desktop_replace_recovery_appearing_after_precheck_is_rejected_without_deleting_or_success() {
        let rig = desktop_import_rig(DesktopRecoveryCase::None, false);
        let gate = rig.app.test_gate("library.import.after_recovery_precheck");
        let import = run_desktop_import(&rig, true);
        tokio::pin!(import);
        tokio::select! {
            result = &mut import => panic!("import finished before the precheck gate: {result:?}"),
            reached = tokio::time::timeout(std::time::Duration::from_secs(10), gate.reached()) => reached.unwrap(),
        }
        // The desktop prechecks already passed; now recovery data appears before the runtime import.
        let recovery = rig.model_dir.join(".plinth-binding-late");
        write(&recovery.join("forward-entry").join("plinth.model.json"), b"late retained original");
        let model_after_late_state = snapshot_tree(&rig.model_dir);
        let source_before = snapshot_tree(&rig.new_source);
        gate.open();
        let error = import.await.unwrap_err();
        let error: Value = serde_json::from_str(&error).unwrap_or_else(|_| panic!("not coded error: {error}"));
        assert_eq!(error["code"], "invalid_request", "{error}");
        let detail = error["params"]["detail"].as_str().unwrap_or_default();
        assert!(detail.contains(".plinth-binding-late"), "{detail}");
        assert!(detail.contains("Nothing was deleted or moved"), "{detail}");
        // The late state is caught by the runtime final check; adoption may already have happened
        // after the precheck and is intentionally not rolled back here.
        assert_eq!(rig.app.settings().active_library, Some(rig.library_b.clone()));
        assert_eq!(snapshot_tree(&rig.model_dir), model_after_late_state, "old model and late recovery original must stay intact");
        assert!(!rig.model_dir.join("new-Q8_0.gguf").exists(), "replacement must not be imported");
        assert_eq!(snapshot_tree(&rig.library_a), rig.library_a_before);
        assert_eq!(snapshot_tree(&rig.new_source), source_before, "source folder must be untouched");
    }

    #[cfg(windows)]
    fn desktop_mixed_batch_rig(recovery: DesktopRecoveryCase) -> (DesktopImportRig, PathBuf) {
        let rig = desktop_import_rig(recovery, false);
        let temp = rig._temp.path();
        let old_other = temp.join("old other source").join("Other");
        write(&old_other.join("old-Q4_K_M.gguf"), b"old other bytes");
        let lib_b = Library::open(&rig.library_b).unwrap();
        lib_b.import_folder(&old_other, &plinth_runtime::progress::NullSink).unwrap();
        let mixed = temp.join("mixed source");
        write(&mixed.join("Model").join("old-Q4_K_M.gguf"), b"old model bytes");
        write(&mixed.join("Other").join("new-Q8_0.gguf"), b"new other bytes");
        (rig, mixed)
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_mixed_batch_refreshes_unchanged_retained_model_and_replaces_changed_model() {
        let (rig, mixed) = desktop_mixed_batch_rig(DesktopRecoveryCase::Retained);
        let retained = rig.model_dir.join(".plinth-binding-retained/forward-entry/plinth.model.json");
        let source_before = snapshot_tree(&mixed);
        let result = import_folder_with_shared(
            &rig.app,
            &rig.handle,
            mixed.to_string_lossy().into_owned(),
            true,
            vec![],
            true,
            vec![],
        )
        .await
        .unwrap();
        assert_eq!(result["added"], json!(true), "{result}");
        assert_eq!(rig.app.settings().active_library, Some(rig.library_b.clone()));
        let imported = result["imported"].as_array().unwrap();
        let model_row = imported.iter().find(|row| row["id"] == "local/Model").unwrap();
        assert_eq!(model_row["refreshed"], json!(true), "{model_row}");
        let other_row = imported.iter().find(|row| row["id"] == "local/Other").unwrap();
        assert_eq!(other_row["refreshed"], json!(false), "{other_row}");
        assert_eq!(std::fs::read(&retained).unwrap(), b"retained original bytes");
        assert!(rig.model_dir.join("old-Q4_K_M.gguf").is_file());
        assert!(!rig.model_dir.join("plinth.model.json").exists());
        let other_dir = rig.library_b.join("models/local/Other/imported");
        assert!(other_dir.join("new-Q8_0.gguf").is_file());
        assert!(!other_dir.join("old-Q4_K_M.gguf").exists());
        assert_eq!(snapshot_tree(&mixed), source_before);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_mixed_batch_still_refuses_pending_recovery_on_unchanged_model() {
        let (rig, mixed) = desktop_mixed_batch_rig(DesktopRecoveryCase::Pending);
        let before = snapshot_tree(&rig.model_dir);
        let error = import_folder_with_shared(
            &rig.app,
            &rig.handle,
            mixed.to_string_lossy().into_owned(),
            true,
            vec![],
            true,
            vec![],
        )
        .await
        .unwrap_err();
        let error: Value = serde_json::from_str(&error).unwrap_or_else(|_| panic!("not coded error: {error}"));
        assert_eq!(error["code"], "invalid_request", "{error}");
        let detail = error["params"]["detail"].as_str().unwrap_or_default();
        assert!(detail.contains(".plinth-binding-pending"), "{detail}");
        assert_eq!(std::fs::read(&rig.settings_path).unwrap(), rig.settings_before);
        assert_eq!(rig.app.settings().active_library, None);
        assert_eq!(snapshot_tree(&rig.model_dir), before);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_junction_preview_and_confirmation_use_the_canonical_projector_identity() {
        let rig = desktop_import_rig(DesktopRecoveryCase::None, false);
        let temp = rig._temp.path();
        let target = temp.join("linked collection").join("Collection");
        write(
            &target.join("A/Model-Q4_K_M.gguf"),
            &structured_gguf("qwen4exp", Some("model"), Some(2), None, &["blk.0.attn_q.weight"]),
        );
        write(
            &target.join("mmproj-F16.gguf"),
            &structured_gguf("clip", Some("mmproj"), None, None, &["mm.0.weight"]),
        );
        let link = temp.join("VisionModels");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .status()
            .expect("mklink /J");
        assert!(status.success(), "this test needs a real junction");
        let path = link.to_string_lossy().into_owned();
        let preview = import_folder_with_shared(&rig.app, &rig.handle, path.clone(), false, vec![], false, vec![]).await.unwrap();
        let preview_candidates = preview["candidates"].as_array().unwrap();
        let projector = preview_candidates
            .iter()
            .find(|c| c["companion_only"] == json!(true))
            .expect("root projector candidate");
        let projector_id = projector["id"].as_str().unwrap().to_string();
        assert!(
            projector_id.starts_with("local/Collection-projectors-"),
            "preview must use the canonical folder identity, got {projector_id}"
        );
        assert!(
            !preview_candidates.iter().any(|c| c["id"].as_str().is_some_and(|id| id.starts_with("local/VisionModels-projectors-"))),
            "{preview_candidates:?}"
        );
        let request = SharedBindingRequest {
            role: "vision".into(),
            companion: shared_bindings::SharedFileRef {
                candidate: projector_id.clone(),
                file: "mmproj-F16.gguf".into(),
            },
            models: vec![shared_bindings::SharedFileRef {
                candidate: "local/A".into(),
                file: "Model-Q4_K_M.gguf".into(),
            }],
            profile: None,
        };
        let result = import_folder_with_shared(
            &rig.app,
            &rig.handle,
            path,
            true,
            vec!["local/A".into(), projector_id.clone()],
            false,
            vec![request],
        )
        .await
        .unwrap();
        assert_eq!(result["added"], json!(true), "{result}");
        let settings = rig.library_b.join("models/local/A/imported/plinth.model.json");
        let meta: Value = serde_json::from_slice(&std::fs::read(&settings).unwrap()).unwrap();
        assert_eq!(
            meta["models"]["Model-Q4_K_M.gguf"]["mmproj"],
            json!({"mode": "file", "file": format!("{projector_id}/imported/mmproj-F16.gguf")}),
            "{meta}"
        );
        assert!(rig.library_b.join("models").join(&projector_id).join("imported/mmproj-F16.gguf").is_file());
        assert_eq!(std::fs::read(target.join("A/Model-Q4_K_M.gguf")).unwrap(), structured_gguf("qwen4exp", Some("model"), Some(2), None, &["blk.0.attn_q.weight"]));
        let _ = std::fs::remove_dir(&link);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_preview_reports_confirmed_inside_library_sources_read_only() {
        let rig = desktop_import_rig(DesktopRecoveryCase::None, true);
        let temp = rig._temp.path();
        let root = temp.join("synthetic library root").join("Lib");
        write(&root.join("models/local/Model/imported/Model-00001-of-00002.gguf"), b"root shard");
        write(&root.join("models/local/Model/imported/Model-00002-of-00002.gguf"), b"root shard");
        let inside = root.join("inside source").join("Model");
        write(&inside.join("Model-00001-of-00003.gguf"), b"inside shard");
        write(&inside.join("Model-00003-of-00003.gguf"), b"inside shard");
        let sibling = temp.join("synthetic library root").join("Lib-sibling").join("outside source").join("Model");
        write(&sibling.join("Model.gguf"), b"outside model");

        rig.app.settings.lock().unwrap().active_library = Some(root.clone());
        let root_preview = preview_desktop_import(&rig, &root).await.unwrap();
        assert_eq!(root_preview["source_inside_library"], json!(true), "{root_preview}");
        let inside_preview = preview_desktop_import(&rig, &inside).await.unwrap();
        assert_eq!(inside_preview["source_inside_library"], json!(true), "{inside_preview}");
        let sibling_preview = preview_desktop_import(&rig, &sibling).await.unwrap();
        assert!(sibling_preview.get("source_inside_library").is_none(), "same-prefix sibling stays ordinary preview: {sibling_preview}");

        let missing = temp.join("missing library root").join("Lib");
        rig.app.settings.lock().unwrap().active_library = Some(missing.clone());
        let missing_preview = preview_desktop_import(&rig, &sibling).await.unwrap();
        assert!(missing_preview.get("source_inside_library").is_none(), "missing root stays ordinary preview: {missing_preview}");
        assert!(!missing.exists(), "preview must not create a missing library root");

        let file_root = temp.join("root-file");
        write(&file_root, b"not a folder");
        rig.app.settings.lock().unwrap().active_library = Some(file_root.clone());
        let file_root_preview = preview_desktop_import(&rig, &sibling).await.unwrap();
        assert!(file_root_preview.get("source_inside_library").is_none(), "non-folder root stays ordinary preview: {file_root_preview}");
        assert_eq!(std::fs::read(&file_root).unwrap(), b"not a folder");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_preview_reports_inside_through_existing_library_root_junction() {
        let rig = desktop_import_rig(DesktopRecoveryCase::None, true);
        let temp = rig._temp.path();
        let target = temp.join("junction target root").join("Lib");
        write(&target.join("models/local/Model/imported/Model-00001-of-00002.gguf"), b"root shard");
        write(&target.join("models/local/Model/imported/Model-00002-of-00002.gguf"), b"root shard");
        let inside = target.join("inside source").join("Model");
        write(&inside.join("Model-00001-of-00002.gguf"), b"inside shard");
        write(&inside.join("Model-00002-of-00002.gguf"), b"inside shard");
        let sibling = temp.join("junction target root").join("Lib-sibling").join("outside source").join("Model");
        write(&sibling.join("Model.gguf"), b"outside model");
        let link = temp.join("library root link");
        let junction = test_junction(&link, &target);

        rig.app.settings.lock().unwrap().active_library = Some(link.clone());
        let before = snapshot_tree(&target);
        let root_preview = preview_desktop_import(&rig, &target).await.unwrap();
        assert_eq!(root_preview["source_inside_library"], json!(true), "{root_preview}");
        let link_root_preview = preview_desktop_import(&rig, &link).await.unwrap();
        assert_eq!(link_root_preview["source_inside_library"], json!(true), "{link_root_preview}");
        let via_link = link.join("inside source").join("Model");
        let inside_preview = preview_desktop_import(&rig, &via_link).await.unwrap();
        assert_eq!(inside_preview["source_inside_library"], json!(true), "{inside_preview}");
        let sibling_preview = preview_desktop_import(&rig, &sibling).await.unwrap();
        assert!(sibling_preview.get("source_inside_library").is_none(), "same-prefix sibling stays ordinary preview: {sibling_preview}");
        assert_eq!(snapshot_tree(&target), before, "junction-root previews must be read-only");
        assert!(std::fs::symlink_metadata(&link).is_ok(), "the junction link remains present during preview");

        drop(junction);
        assert!(std::fs::symlink_metadata(&link).is_err(), "safe cleanup removes only the link");
        assert_eq!(snapshot_tree(&target), before, "the junction target survives cleanup untouched");
    }

    fn preview_weight_entry(path: &str, size: u64, sha: &str) -> Value {
        json!({ "path": path, "role": "weights", "size": size, "sha256": sha, "shared": false })
    }

    fn preview_manifest_bytes(id: &str, files: Vec<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema": 1, "id": id, "family": "synthetic", "variant": "custom",
            "name": "Q4", "engines": ["llama_cpp"], "files": files,
        }))
        .unwrap()
    }

    fn preview_sidecar_entry(source: &Path, name: &str, size: u64, sha: &str) -> Value {
        json!({
            "path": name,
            "absolute": source.join(name).to_string_lossy().into_owned(),
            "size": size,
            "sha256": sha,
        })
    }

    fn preview_sidecar_bytes(source: &Path, referenced: Vec<Value>) -> Vec<u8> {
        serde_json::to_vec(&json!({
            "schema": 1,
            "source_folder": source.to_string_lossy().into_owned(),
            "imported_unix": 0,
            "referenced": referenced,
        }))
        .unwrap()
    }

    fn preview_padded_metadata(mut bytes: Vec<u8>, len: usize) -> Vec<u8> {
        assert!(bytes.len() <= len, "synthetic metadata is larger than its padding target");
        bytes.resize(len, b' ');
        bytes
    }

    fn preview_observe_registration(root: &Path, selected: &Path) -> PreviewLocalInLibraryObservation {
        let src = plinth_runtime::library::canonical_import_source(selected).unwrap();
        preview_local_in_library_observation(selected, &src, root).unwrap()
    }

    #[test]
    fn preview_local_registration_bounds_and_fallbacks() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("library");
        let root_text = root.to_string_lossy().into_owned();
        let models = root.join("models").join("local");
        let sha_a = "a".repeat(64);
        let sha_b = "b".repeat(64);

        let no_clue = models.join("NoClue");
        write(&no_clue.join("Model-00001-of-00002.gguf"), b"not opened one");
        write(&no_clue.join("Model-00002-of-00002.gguf"), b"not opened two");
        let observation = preview_observe_registration(&root, &no_clue);
        assert_eq!(observation.registration.status, PreviewLocalRegistrationStatus::NoClue);
        assert_eq!(observation.registration.reason, "no_registration_clue_direct_filename_set_only");
        assert_eq!(observation.top_level.unwrap().file_count, 2);
        let json = observation.registration.to_json().to_string();
        assert!(!json.contains(root_text.as_str()) && !json.contains("NoClue") && !json.contains("Model-00001"));

        let missing = models.join("Missing");
        write(&missing.join("Model-00001-of-00002.gguf"), b"one");
        let observation = preview_observe_registration(&root, &missing);
        assert_eq!(observation.registration.status, PreviewLocalRegistrationStatus::Unknown);
        assert_eq!(observation.registration.reason, "direct_filename_set_incomplete_or_ambiguous");
        assert_eq!(observation.top_level.unwrap().file_count, 1);

        // Metadata-only clue: listed model files do not exist and are never opened/statted.
        let clue = models.join("Clue");
        let imported = clue.join("imported");
        write(
            &imported.join(MANIFEST_FILE),
            &preview_manifest_bytes("local/Clue", vec![preview_weight_entry("absent-shard.gguf", 7, &sha_a)]),
        );
        let observation = preview_observe_registration(&root, &clue);
        assert_eq!(observation.registration.status, PreviewLocalRegistrationStatus::Clue);
        assert_eq!(observation.registration.reason, "registration_metadata_clue_unverified");
        assert!(observation.top_level.is_none());
        let clue_json = observation.registration.to_json();
        assert_eq!(clue_json["status"], json!("clue"));
        assert_eq!(clue_json["verification"], json!("not_performed"));
        assert_eq!(clue_json.as_object().unwrap().len(), 3, "only fixed code fields leave the backend");
        let clue_text = clue_json.to_string();
        assert!(!clue_text.contains("\"status\":\"verified\"") && !clue_text.contains("content_revalidated") && !clue_text.contains(root_text.as_str()));
        assert!(!clue_text.contains("absent-shard") && !clue_text.contains("plinth.manifest.json"));

        // A sidecar reference outside the library is metadata only: never followed, statted or read.
        let sidecar_case = models.join("Sidecar");
        let sidecar_imported = sidecar_case.join("imported");
        let outside_source = d.path().join("outside source");
        write(
            &sidecar_imported.join(MANIFEST_FILE),
            &preview_manifest_bytes("local/Sidecar", vec![preview_weight_entry("outside.gguf", 9, &sha_a)]),
        );
        write(
            &sidecar_imported.join(IMPORT_SIDECAR),
            &preview_sidecar_bytes(&outside_source, vec![preview_sidecar_entry(&outside_source, "outside.gguf", 9, &sha_a)]),
        );
        let observation = preview_observe_registration(&root, &sidecar_case);
        assert_eq!(observation.registration.status, PreviewLocalRegistrationStatus::Clue);
        assert!(!outside_source.exists(), "preview must not create or touch the external reference path");

        let malformed = models.join("Malformed");
        write(&malformed.join("imported").join(MANIFEST_FILE), b"{ not json");
        assert_eq!(preview_observe_registration(&root, &malformed).registration.reason, "metadata_conflict_or_invalid");

        let mismatch = models.join("Mismatch");
        let mismatch_imported = mismatch.join("imported");
        write(
            &mismatch_imported.join(MANIFEST_FILE),
            &preview_manifest_bytes("local/Mismatch", vec![preview_weight_entry("a.gguf", 1, &sha_a)]),
        );
        write(
            &mismatch_imported.join(IMPORT_SIDECAR),
            &preview_sidecar_bytes(&outside_source, vec![preview_sidecar_entry(&outside_source, "b.gguf", 1, &sha_b)]),
        );
        assert_eq!(preview_observe_registration(&root, &mismatch).registration.reason, "metadata_conflict_or_invalid");

        // Exact metadata caps are accepted; one byte over each falls back to unknown/over_limit.
        let exact_file = models.join("ExactFile");
        let exact_file_manifest = preview_padded_metadata(
            preview_manifest_bytes("local/ExactFile", vec![preview_weight_entry("a.gguf", 1, &sha_a)]),
            PREVIEW_REGISTRATION_METADATA_FILE_LIMIT as usize,
        );
        write(&exact_file.join("imported").join(MANIFEST_FILE), &exact_file_manifest);
        assert_eq!(preview_observe_registration(&root, &exact_file).registration.status, PreviewLocalRegistrationStatus::Clue);
        let over_file = models.join("OverFile");
        write(
            &over_file.join("imported").join(MANIFEST_FILE),
            &preview_padded_metadata(exact_file_manifest, PREVIEW_REGISTRATION_METADATA_FILE_LIMIT as usize + 1),
        );
        let over = preview_observe_registration(&root, &over_file);
        assert_eq!(over.registration.status, PreviewLocalRegistrationStatus::Unknown);
        assert_eq!(over.registration.reason, "metadata_over_limit");

        let exact_total = models.join("ExactTotal");
        let exact_total_imported = exact_total.join("imported");
        write(
            &exact_total_imported.join(MANIFEST_FILE),
            &preview_padded_metadata(preview_manifest_bytes("local/ExactTotal", vec![preview_weight_entry("a.gguf", 1, &sha_a)]), 24 * 1024),
        );
        let sidecar_base = preview_sidecar_bytes(&outside_source, Vec::new());
        write(&exact_total_imported.join(IMPORT_SIDECAR), &preview_padded_metadata(sidecar_base.clone(), 24 * 1024));
        assert_eq!(preview_observe_registration(&root, &exact_total).registration.status, PreviewLocalRegistrationStatus::Clue);
        let over_total = models.join("OverTotal");
        let over_total_imported = over_total.join("imported");
        write(
            &over_total_imported.join(MANIFEST_FILE),
            &preview_padded_metadata(preview_manifest_bytes("local/OverTotal", vec![preview_weight_entry("a.gguf", 1, &sha_a)]), 24 * 1024),
        );
        write(&over_total_imported.join(IMPORT_SIDECAR), &preview_padded_metadata(sidecar_base, 24 * 1024 + 1));
        let over = preview_observe_registration(&root, &over_total);
        assert_eq!(over.registration.status, PreviewLocalRegistrationStatus::Unknown);
        assert_eq!(over.registration.reason, "metadata_over_limit");

        // Entry list caps are independent of candidate count and over-limit is always unknown.
        let list_manifest = |id: &str, count: usize| {
            let files: Vec<Value> = (0..count)
                .map(|i| preview_weight_entry(&format!("f{i:02}.gguf"), 1, &format!("{i:064x}")))
                .collect();
            preview_manifest_bytes(id, files)
        };
        let exact_list = models.join("ExactList");
        write(&exact_list.join("imported").join(MANIFEST_FILE), &list_manifest("local/ExactList", PREVIEW_REGISTRATION_LIST_LIMIT));
        assert_eq!(preview_observe_registration(&root, &exact_list).registration.status, PreviewLocalRegistrationStatus::Clue);
        let over_list = models.join("OverList");
        write(&over_list.join("imported").join(MANIFEST_FILE), &list_manifest("local/OverList", PREVIEW_REGISTRATION_LIST_LIMIT + 1));
        let over = preview_observe_registration(&root, &over_list);
        assert_eq!(over.registration.status, PreviewLocalRegistrationStatus::Unknown);
        assert_eq!(over.registration.reason, "metadata_over_limit");

        let exact_refs = models.join("ExactRefs");
        let exact_refs_files = (0..PREVIEW_REGISTRATION_LIST_LIMIT)
            .map(|i| preview_weight_entry(&format!("r{i:02}.gguf"), 1, &format!("{i:064x}")))
            .collect::<Vec<_>>();
        let exact_refs_manifest = preview_manifest_bytes("local/ExactRefs", exact_refs_files.clone());
        let exact_refs_values: Vec<Value> = (0..PREVIEW_REGISTRATION_LIST_LIMIT)
            .map(|i| preview_sidecar_entry(&outside_source, &format!("r{i:02}.gguf"), 1, &format!("{i:064x}")))
            .collect();
        write(&exact_refs.join("imported").join(MANIFEST_FILE), &exact_refs_manifest);
        write(
            &exact_refs.join("imported").join(IMPORT_SIDECAR),
            &preview_sidecar_bytes(&outside_source, exact_refs_values),
        );
        assert_eq!(preview_observe_registration(&root, &exact_refs).registration.status, PreviewLocalRegistrationStatus::Clue);
        let over_refs = models.join("OverRefs");
        let over_refs_imported = over_refs.join("imported");
        write(
            &over_refs_imported.join(MANIFEST_FILE),
            &preview_manifest_bytes("local/OverRefs", vec![preview_weight_entry("only.gguf", 1, &sha_a)]),
        );
        let over_refs_values: Vec<Value> = (0..PREVIEW_REGISTRATION_LIST_LIMIT + 1)
            .map(|i| preview_sidecar_entry(&outside_source, &format!("x{i}.gguf"), 1, &sha_a))
            .collect();
        write(
            &over_refs_imported.join(IMPORT_SIDECAR),
            &preview_sidecar_bytes(&outside_source, over_refs_values),
        );
        let over = preview_observe_registration(&root, &over_refs);
        assert_eq!(over.registration.status, PreviewLocalRegistrationStatus::Unknown);
        assert_eq!(over.registration.reason, "metadata_over_limit");

        // The top-level entry cap is one fixed pass over immediate entries: nested candidate folders
        // do not multiply traversal/reads and one entry over the cap is unknown/entry_limit.
        let top_exact = models.join("TopExact");
        write(&top_exact.join("Set-00001-of-00002.gguf"), b"one");
        write(&top_exact.join("Set-00002-of-00002.gguf"), b"two");
        for i in 0..(PREVIEW_TOP_LEVEL_ENTRY_LIMIT - 2) {
            let nested = top_exact.join(format!("candidate{i:02}"));
            write(&nested.join("nested-00001-of-00002.gguf"), b"nested shard content must not be read");
        }
        let observation = preview_observe_registration(&root, &top_exact);
        assert_eq!(observation.registration.status, PreviewLocalRegistrationStatus::NoClue);
        assert_eq!(observation.top_level.unwrap().file_count, 2);
        let top_over = models.join("TopOver");
        write(&top_over.join("Set-00001-of-00002.gguf"), b"one");
        write(&top_over.join("Set-00002-of-00002.gguf"), b"two");
        for i in 0..(PREVIEW_TOP_LEVEL_ENTRY_LIMIT - 1) {
            write(&top_over.join(format!("candidate{i:02}")).join("nested.gguf"), b"nested");
        }
        let observation = preview_observe_registration(&root, &top_over);
        assert!(observation.top_level.is_none());
        assert_eq!(observation.registration.status, PreviewLocalRegistrationStatus::Unknown);
        assert_eq!(observation.registration.reason, "entry_limit");

        let conflict = models.join("Conflict");
        write(&conflict.join("Set-00001-of-00002.gguf"), b"one");
        write(&conflict.join("Set-00002-of-00002.gguf"), b"two");
        write(
            &conflict.join("imported").join(MANIFEST_FILE),
            &preview_manifest_bytes("local/Conflict", vec![preview_weight_entry("a.gguf", 1, &sha_a)]),
        );
        assert_eq!(preview_observe_registration(&root, &conflict).registration.reason, "direct_files_beside_registration_metadata");

        let facts = PreviewLocalRegistrationFacts {
            direct: PreviewDirectFilenameSet::None,
            imported_present: true,
            manifest: PreviewMetadataState::Valid,
            sidecar: PreviewMetadataState::Absent,
            metadata_conflict: false,
        };
        let clue = preview_classify_local_registration(facts, false);
        assert_eq!(clue.status, PreviewLocalRegistrationStatus::Clue);
        assert_eq!(clue.to_json()["verification"], json!("not_performed"));
        let verified = preview_classify_local_registration(facts, true);
        assert_eq!(verified.status, PreviewLocalRegistrationStatus::VerifiedRegistered);
        assert_eq!(verified.to_json()["verification"], json!("content_revalidated"));
        let over = preview_classify_local_registration(
            PreviewLocalRegistrationFacts { manifest: PreviewMetadataState::OverLimit, ..facts },
            true,
        );
        assert_eq!(over.status, PreviewLocalRegistrationStatus::Unknown);
        let changed = preview_classify_local_registration(
            PreviewLocalRegistrationFacts { manifest: PreviewMetadataState::Changed, ..facts },
            true,
        );
        assert_eq!(changed.status, PreviewLocalRegistrationStatus::Unknown);
        assert_eq!(changed.reason, "changed_during_scan");

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let locked = models.join("LockedModel");
            let locked_imported = locked.join("imported");
            write(&locked_imported.join("Model.gguf"), b"listed model content must stay unopened");
            write(
                &locked_imported.join(MANIFEST_FILE),
                &preview_manifest_bytes("local/LockedModel", vec![preview_weight_entry("Model.gguf", 1, &sha_a)]),
            );
            let _hold = std::fs::OpenOptions::new().read(true).share_mode(0).open(locked_imported.join("Model.gguf")).unwrap();
            assert_eq!(preview_observe_registration(&root, &locked).registration.status, PreviewLocalRegistrationStatus::Clue);

            let junction_case = models.join("JunctionCase");
            let outside_imported = d.path().join("outside-imported");
            write(
                &outside_imported.join(MANIFEST_FILE),
                &preview_manifest_bytes("local/JunctionCase", vec![preview_weight_entry("a.gguf", 1, &sha_a)]),
            );
            write(&junction_case.join("Set-00001-of-00002.gguf"), b"one");
            write(&junction_case.join("Set-00002-of-00002.gguf"), b"two");
            let junction = test_junction(&junction_case.join("imported"), &outside_imported);
            let observation = preview_observe_registration(&root, &junction_case);
            assert_eq!(observation.registration.status, PreviewLocalRegistrationStatus::Unknown);
            assert_eq!(observation.registration.reason, "boundary_link_or_reparse");
            drop(junction);
            assert!(outside_imported.join(MANIFEST_FILE).is_file(), "junction target must stay intact");
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn desktop_preview_reports_local_registration_read_only_detail() {
        let rig = desktop_import_rig(DesktopRecoveryCase::None, true);
        let root = rig.library_b.clone();
        let root_text = root.to_string_lossy().into_owned();
        let models = root.join("models").join("local");
        let settings_before = std::fs::read(&rig.settings_path).unwrap();
        let sha_a = "a".repeat(64);

        let clue = models.join("Reg Clue");
        write(&clue.join("imported").join("Model-00001-of-00002.gguf"), b"shard");
        write(
            &clue.join("imported").join(MANIFEST_FILE),
            &preview_manifest_bytes("local/Reg Clue", vec![preview_weight_entry("Model-00001-of-00002.gguf", 5, &sha_a)]),
        );
        let no_clue = models.join("Reg NoClue");
        write(&no_clue.join("Model-00001-of-00002.gguf"), b"one");
        write(&no_clue.join("Model-00002-of-00002.gguf"), b"two");
        let missing = models.join("Reg Missing");
        write(&missing.join("Model-00001-of-00002.gguf"), b"one");
        let conflict = models.join("Reg Conflict");
        write(&conflict.join("Set-00001-of-00002.gguf"), b"one");
        write(&conflict.join("Set-00002-of-00002.gguf"), b"two");
        write(
            &conflict.join("imported").join(MANIFEST_FILE),
            &preview_manifest_bytes("local/Reg Conflict", vec![preview_weight_entry("a.gguf", 1, &sha_a)]),
        );
        let over = models.join("Reg OverLimit");
        write(&over.join("imported").join("Model.gguf"), b"shard");
        write(
            &over.join("imported").join(MANIFEST_FILE),
            &preview_padded_metadata(
                preview_manifest_bytes("local/Reg OverLimit", vec![preview_weight_entry("Model.gguf", 1, &sha_a)]),
                PREVIEW_REGISTRATION_METADATA_FILE_LIMIT as usize + 1,
            ),
        );
        // Multiple preview entries must not inherit/combine the folder-level clue; even a
        // no_clue result becomes unknown instead of a negative result across candidates.
        let multi_clue = models.join("Reg Multi Clue");
        write(&multi_clue.join("sub-a").join("Model.gguf"), b"a");
        write(&multi_clue.join("sub-b").join("Model.gguf"), b"b");
        write(
            &multi_clue.join("imported").join(MANIFEST_FILE),
            &preview_manifest_bytes("local/Reg Multi Clue", vec![preview_weight_entry("a.gguf", 1, &sha_a)]),
        );
        let multi_no_clue = models.join("Reg Multi NoClue");
        write(&multi_no_clue.join("Set-00001-of-00002.gguf"), b"one");
        write(&multi_no_clue.join("Set-00002-of-00002.gguf"), b"two");
        write(&multi_no_clue.join("sub").join("Model.gguf"), b"sub");

        let models_before = snapshot_tree(&root.join("models"));
        let clue_before = snapshot_tree(&clue);
        let preview = preview_desktop_import(&rig, &clue).await.unwrap();
        assert_eq!(preview["source_inside_library"], json!(true), "{preview}");
        assert_eq!(preview["local_registration"]["status"], json!("clue"));
        assert_eq!(preview["local_registration"]["verification"], json!("not_performed"));
        assert_eq!(preview["local_registration"]["reason"], json!("registration_metadata_clue_unverified"));
        assert_eq!(preview["local_registration"].as_object().unwrap().len(), 3);
        assert!(preview.get("local_model_top_level").is_none(), "no top-level regular files keeps existing signal omitted");
        let registration_text = preview["local_registration"].to_string();
        assert!(!registration_text.contains("\"status\":\"verified\"") && !registration_text.contains("content_revalidated") && !registration_text.contains("Reg Clue"));
        assert!(!registration_text.contains("plinth.manifest") && !registration_text.contains(root_text.as_str()));
        assert_eq!(snapshot_tree(&clue), clue_before);

        let preview = preview_desktop_import(&rig, &no_clue).await.unwrap();
        assert_eq!(preview["local_registration"]["status"], json!("no_clue"));
        assert_eq!(preview["local_registration"]["reason"], json!("no_registration_clue_direct_filename_set_only"));
        assert_eq!(preview["local_model_top_level"]["file_count"], json!(2));
        assert_eq!(preview["local_model_top_level"]["standard_split_parts"], json!(2));

        let preview = preview_desktop_import(&rig, &missing).await.unwrap();
        assert_eq!(preview["local_registration"]["status"], json!("unknown"));
        assert_eq!(preview["local_registration"]["reason"], json!("direct_filename_set_incomplete_or_ambiguous"));
        assert_eq!(preview["local_model_top_level"]["file_count"], json!(1));
        assert!(preview["local_model_top_level"].get("standard_split_parts").is_none());

        let preview = preview_desktop_import(&rig, &conflict).await.unwrap();
        assert_eq!(preview["local_registration"]["status"], json!("unknown"));
        assert_eq!(preview["local_registration"]["reason"], json!("direct_files_beside_registration_metadata"));

        let preview = preview_desktop_import(&rig, &over).await.unwrap();
        assert_eq!(preview["local_registration"]["status"], json!("unknown"));
        assert_eq!(preview["local_registration"]["reason"], json!("metadata_over_limit"));

        let preview = preview_desktop_import(&rig, &multi_clue).await.unwrap();
        assert!(preview["candidates"].as_array().is_some_and(|rows| rows.len() >= 2), "{preview}");
        assert_eq!(preview["local_registration"]["status"], json!("unknown"));
        assert_eq!(preview["local_registration"]["reason"], json!("multiple_model_candidates"));
        assert_ne!(preview["local_registration"]["status"], json!("clue"));

        let preview = preview_desktop_import(&rig, &multi_no_clue).await.unwrap();
        assert!(preview["candidates"].as_array().is_some_and(|rows| rows.len() >= 2), "{preview}");
        assert_eq!(preview["local_registration"]["status"], json!("unknown"));
        assert_eq!(preview["local_registration"]["reason"], json!("multiple_model_candidates"));
        assert_ne!(preview["local_registration"]["status"], json!("no_clue"));

        let non_target = clue.join("imported");
        let preview = preview_desktop_import(&rig, &non_target).await.unwrap();
        assert_eq!(preview["source_inside_library"], json!(true), "{preview}");
        assert!(preview.get("local_registration").is_none(), "non-target inside-library paths keep the field absent");
        assert!(preview.get("local_model_top_level").is_none());

        assert_eq!(snapshot_tree(&root.join("models")), models_before, "preview must not write registration or library records");
        assert_eq!(std::fs::read(&rig.settings_path).unwrap(), settings_before, "preview must not change settings");
        assert_eq!(rig.app.settings().active_library, Some(root));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn actual_scan_and_preview_only_second_shard_reports_not_listed_without_fake_candidate() {
        let rig = desktop_import_rig(DesktopRecoveryCase::None, true);
        let temp = rig._temp.path();
        let settings_before = std::fs::read(&rig.settings_path).unwrap();
        let library_before = snapshot_tree(&rig.library_b);

        // Empty synthetic folder: the actual scan has no candidate and preview returns the
        // existing lib_no_weights error, instead of a fabricated candidate or hint field.
        let empty = temp.join("preview source").join("Empty");
        std::fs::create_dir_all(&empty).unwrap();
        let empty_before = snapshot_tree(&empty);
        let err = preview_desktop_import(&rig, &empty).await.unwrap_err();
        let err: Value = serde_json::from_str(&err).unwrap_or_else(|_| panic!("not coded error: {err}"));
        assert_eq!(err["code"], json!("lib_no_weights"), "{err}");
        assert!(err.get("candidates").is_none(), "no candidate or preview hint is fabricated: {err}");
        assert!(err.get("not_listed_shard_parts").is_none(), "no response-level preview hint is fabricated: {err}");
        assert_eq!(snapshot_tree(&empty), empty_before, "preview must not write into the empty folder");
        assert_eq!(rig.app.settings().active_library, Some(rig.library_b.clone()));

        // Only the second shard exists: the actual walk creates its one existing candidate; the
        // preview attaches the evidence to that candidate and mounts its files relative to its
        // relative directory. No first-shard candidate or file is synthesized.
        let only_second = temp.join("preview source").join("Model");
        write(&only_second.join("Model-00002-of-00002.gguf"), b"second shard fixture bytes");
        let source_before = snapshot_tree(&only_second);
        let preview = preview_desktop_import(&rig, &only_second).await.unwrap();
        let candidates = preview["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 1, "one existing candidate only: {preview}");
        let one = &candidates[0];
        assert_eq!(one["id"], json!("local/Model"), "{preview}");
        assert_eq!(one["rel"], json!(""), "{preview}");
        assert_eq!(one["file_count"], json!(1), "{preview}");
        assert_eq!(one["not_listed_shard_parts"], json!({"total": 2, "not_listed_parts": [1]}), "{preview}");
        assert_eq!(one["not_listed_shard_parts"].as_object().unwrap().len(), 2, "only total and part numbers leave the backend: {preview}");
        let files = one["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "the first shard is not listed or fabricated: {preview}");
        assert_eq!(files[0]["name"], json!("Model-00002-of-00002.gguf"), "{preview}");
        assert_eq!(files[0]["kind"], json!("model"), "{preview}");
        assert_eq!(files[0]["bindable"], json!(false), "a later shard is not offered as a shared companion: {preview}");
        assert!(one.get("companion_only").is_none(), "the existing candidate is not a companion: {preview}");
        assert_eq!(preview.get("not_listed_shard_parts"), None, "preview evidence stays on the candidate, not the response: {preview}");
        assert_eq!(preview["added"], json!(false), "{preview}");
        assert_eq!(snapshot_tree(&only_second), source_before, "preview must not write or rewrite the source");
        assert_eq!(std::fs::read(&rig.settings_path).unwrap(), settings_before, "preview must not change settings");
        assert_eq!(rig.app.settings().active_library, Some(rig.library_b.clone()));

        // Nested relative directory: walk_models records rel "nested"; the evidence keyed by that
        // relative directory reaches the candidate, and candidates_json_at mounts its file there.
        let nested = temp.join("preview source").join("Collection");
        write(&nested.join("nested").join("Model").join("Model-00002-of-00002.gguf"), b"nested second shard fixture");
        let nested_before = snapshot_tree(&nested);
        let preview = preview_desktop_import(&rig, &nested).await.unwrap();
        let candidates = preview["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 1, "one nested candidate only: {preview}");
        let one = &candidates[0];
        assert_eq!(one["id"], json!("local/Model"), "{preview}");
        assert_eq!(one["folder"], json!("Model"), "{preview}");
        assert_eq!(one["rel"], json!("nested/Model"), "{preview}");
        assert_eq!(one["not_listed_shard_parts"], json!({"total": 2, "not_listed_parts": [1]}), "{preview}");
        let files = one["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "{preview}");
        assert_eq!(files[0]["name"], json!("Model-00002-of-00002.gguf"), "{preview}");
        assert_eq!(files[0]["kind"], json!("model"), "{preview}");
        assert_eq!(snapshot_tree(&nested), nested_before, "nested preview must not write");

        // Only the first shard exists: the one real candidate reports part 2 as not listed;
        // the missing second file is never synthesized as a candidate or file entry.
        let only_first = temp.join("preview source").join("FirstOnly");
        write(&only_first.join("Model-00001-of-00002.gguf"), b"first shard fixture bytes");
        let first_before = snapshot_tree(&only_first);
        let preview = preview_desktop_import(&rig, &only_first).await.unwrap();
        let candidates = preview["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 1, "one first-shard candidate only: {preview}");
        let one = &candidates[0];
        assert_eq!(one["id"], json!("local/FirstOnly"), "{preview}");
        assert_eq!(one["rel"], json!(""), "{preview}");
        assert_eq!(one["file_count"], json!(1), "{preview}");
        assert_eq!(one["not_listed_shard_parts"], json!({"total": 2, "not_listed_parts": [2]}), "{preview}");
        assert_eq!(one["not_listed_shard_parts"].as_object().unwrap().len(), 2, "{preview}");
        let files = one["files"].as_array().unwrap();
        assert_eq!(files.len(), 1, "the second shard is not listed or fabricated: {preview}");
        assert_eq!(files[0]["name"], json!("Model-00001-of-00002.gguf"), "{preview}");
        assert_eq!(files[0]["kind"], json!("model"), "{preview}");
        assert_eq!(files[0]["bindable"], json!(true), "the first shard stays a valid shared target: {preview}");
        assert!(one.get("companion_only").is_none(), "{preview}");
        assert_eq!(preview.get("not_listed_shard_parts"), None, "{preview}");
        assert_eq!(preview["added"], json!(false), "{preview}");
        assert_eq!(snapshot_tree(&only_first), first_before, "first-only preview must not write");

        // Complete two-shard group: one candidate with both files and no not-listed field.
        let complete = temp.join("preview source").join("Complete");
        write(&complete.join("Model-00001-of-00002.gguf"), b"complete first shard");
        write(&complete.join("Model-00002-of-00002.gguf"), b"complete second shard");
        let complete_before = snapshot_tree(&complete);
        let preview = preview_desktop_import(&rig, &complete).await.unwrap();
        let candidates = preview["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 1, "complete pair is one candidate: {preview}");
        let one = &candidates[0];
        assert_eq!(one["id"], json!("local/Complete"), "{preview}");
        assert_eq!(one["rel"], json!(""), "{preview}");
        assert_eq!(one["file_count"], json!(2), "{preview}");
        assert!(one.get("not_listed_shard_parts").is_none(), "complete two-shard group emits no not-listed hint: {preview}");
        let files = one["files"].as_array().unwrap();
        assert_eq!(files.len(), 2, "{preview}");
        assert_eq!(files[0]["name"], json!("Model-00001-of-00002.gguf"), "{preview}");
        assert_eq!(files[1]["name"], json!("Model-00002-of-00002.gguf"), "{preview}");
        assert!(files.iter().all(|f| f["kind"] == "model"), "{preview}");
        assert_eq!(preview.get("not_listed_shard_parts"), None, "{preview}");
        assert_eq!(preview["added"], json!(false), "{preview}");
        assert_eq!(snapshot_tree(&complete), complete_before, "complete preview must not write");

        // Same shard base in two candidate directories must not cross-group into a not-listed
        // claim for either candidate; each directory keeps its own candidate and relative mount.
        let cross = temp.join("preview source").join("Cross");
        write(&cross.join("One").join("Model-00001-of-00002.gguf"), b"cross directory first shard");
        write(&cross.join("Two").join("Model-00002-of-00002.gguf"), b"cross directory second shard");
        let cross_before = snapshot_tree(&cross);
        let preview = preview_desktop_import(&rig, &cross).await.unwrap();
        let candidates = preview["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 2, "two directory candidates stay separate: {preview}");
        let one = candidates.iter().find(|c| c["rel"] == json!("One")).unwrap_or_else(|| panic!("One candidate missing: {preview}"));
        assert_eq!(one["id"], json!("local/One"), "{preview}");
        assert_eq!(one["folder"], json!("One"), "{preview}");
        assert_eq!(one["file_count"], json!(1), "{preview}");
        assert_eq!(one["files"][0]["name"], json!("Model-00001-of-00002.gguf"), "{preview}");
        assert!(one.get("not_listed_shard_parts").is_none(), "cross-directory same base must not attach a hint: {preview}");
        let two = candidates.iter().find(|c| c["rel"] == json!("Two")).unwrap_or_else(|| panic!("Two candidate missing: {preview}"));
        assert_eq!(two["id"], json!("local/Two"), "{preview}");
        assert_eq!(two["folder"], json!("Two"), "{preview}");
        assert_eq!(two["file_count"], json!(1), "{preview}");
        assert_eq!(two["files"][0]["name"], json!("Model-00002-of-00002.gguf"), "{preview}");
        assert!(two.get("not_listed_shard_parts").is_none(), "cross-directory same base must not attach a hint: {preview}");
        assert_eq!(preview.get("not_listed_shard_parts"), None, "{preview}");
        assert_eq!(preview["added"], json!(false), "{preview}");
        assert_eq!(snapshot_tree(&cross), cross_before, "cross-directory preview must not write");

        // Every preview in this test is read-only: source folders, settings, active library and
        // the isolated temp library remain unchanged after all previews.
        assert_eq!(std::fs::read(&rig.settings_path).unwrap(), settings_before, "previews must not change settings");
        assert_eq!(rig.app.settings().active_library, Some(rig.library_b.clone()));
        assert_eq!(snapshot_tree(&rig.library_b), library_before, "previews must not write the isolated temp library");

        // Confirmation receipt: reuse the same isolated temp rig with a fresh candidate folder so
        // it does not conflict with the rig's pre-imported local/Model. Only the receipt field
        // stripping and unchanged synthetic source are asserted; writes stay inside the temp rig.
        let receipt_src = temp.join("preview source").join("ReceiptOnlySecond");
        write(&receipt_src.join("Model-00002-of-00002.gguf"), b"receipt second shard fixture");
        let receipt_before = snapshot_tree(&receipt_src);
        let receipt = import_folder_with_shared(
            &rig.app,
            &rig.handle,
            receipt_src.to_string_lossy().into_owned(),
            true,
            vec![],
            false,
            vec![],
        ).await.unwrap();
        assert_eq!(receipt["added"], json!(true), "{receipt}");
        assert_eq!(receipt["refreshed"], json!(false), "{receipt}");
        let receipt_candidates = receipt["candidates"].as_array().unwrap();
        assert_eq!(receipt_candidates.len(), 1, "{receipt}");
        assert_eq!(receipt_candidates[0]["id"], json!("local/ReceiptOnlySecond"), "{receipt}");
        assert_eq!(receipt_candidates[0]["file_count"], json!(1), "{receipt}");
        assert!(receipt_candidates[0].get("not_listed_shard_parts").is_none(), "confirmation receipt must strip preview evidence: {receipt}");
        assert_eq!(receipt.get("not_listed_shard_parts"), None, "{receipt}");
        let imported = receipt["imported"].as_array().unwrap();
        assert_eq!(imported.len(), 1, "{receipt}");
        assert_eq!(imported[0]["id"], json!("local/ReceiptOnlySecond"), "{receipt}");
        assert_eq!(snapshot_tree(&receipt_src), receipt_before, "confirmation must keep the synthetic source unchanged");
        assert_eq!(std::fs::read(&rig.settings_path).unwrap(), settings_before, "active-library confirmation must not save settings");
    }
}

#[cfg(test)]
mod single_group_not_listed_preview_tests {
    use super::*;
    use serde_json::json;

    fn candidate(field: Option<plinth_runtime::StandardSplitNotListed>) -> plinth_runtime::ImportCandidate {
        plinth_runtime::ImportCandidate {
            rel: String::new(), folder: "Model".into(), id: "local/Model".into(),
            format: plinth_runtime::ModelFormat::Gguf, family: String::new(),
            files: vec!["Model-00001-of-00002.gguf".into(), "config.json".into()],
            file_count: 2, bytes: 100, warnings: Vec::new(), not_listed_shard_parts: field,
        }
    }

    #[test]
    fn candidates_json_includes_not_listed_parts_only_when_some() {
        let with = candidates_json(&[candidate(Some(plinth_runtime::StandardSplitNotListed {
            total: 2, not_listed_parts: vec![2],
        }))]);
        assert_eq!(with[0]["not_listed_shard_parts"], json!({"total": 2, "not_listed_parts": [2]}));
        let without = candidates_json(&[candidate(None)]);
        assert!(without[0].get("not_listed_shard_parts").is_none());
    }

    #[test]
    fn confirm_strip_removes_preview_evidence_but_keeps_other_candidate_fields() {
        let mut preview = vec![json!({
            "id": "local/Model", "rel": "", "file_count": 2,
            "not_listed_shard_parts": {"total": 2, "not_listed_parts": [2]}
        })];
        strip_preview_only_fields(&mut preview);
        assert!(preview[0].get("not_listed_shard_parts").is_none());
        assert_eq!(preview[0]["id"], json!("local/Model"));
        assert_eq!(preview[0]["file_count"], json!(2));
    }
}
