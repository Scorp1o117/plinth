//! The model library on disk: what is stored, "I already have model files" import, and local-only model cards.

use super::{
    errors,
    hw::hub_hardware,
    state::{gb, gib, App},
};
use plinth_core::msg::{Code, Coded};
use plinth_runtime::{
    library::{folder_files, native_hub_commit, native_hub_manifest, FolderCap, FolderFile, FolderIndex},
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
pub(super) fn file_kind(name: &str) -> &'static str {
    match plinth_core::native::file_role(name) {
        plinth_core::native::PackRole::Vision => "mmproj",
        plinth_core::native::PackRole::Draft => "draft",
        plinth_core::native::PackRole::Ple => "ple",
        plinth_core::native::PackRole::Main => "model",
    }
}

pub(super) fn is_weights(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".gguf") || n.ends_with(".safetensors") || n.ends_with(".strata") || n.ends_with(".basalt")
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

/// A folder of imported files whose names and sizes equal the Hub files of a repository: the same model, already here.
/// An imported folder is always preferred over a download of the same files.
pub fn matching_import(root: &Path, hub_files: &[(String, u64, Option<String>)]) -> Option<String> {
    if hub_files.is_empty() {
        return None;
    }
    for e in list(root).into_iter().filter(|e| e["source"] == "import") {
        let Some(dir) = e["path"].as_str() else { continue };
        let have = folder_files(Path::new(dir));
        let ok = hub_files.iter().all(|(p, size, _)| {
            let base = p.rsplit('/').next().unwrap_or(p);
            have.iter().any(|f| f.size == *size && f.path.rsplit('/').next().unwrap_or(&f.path).eq_ignore_ascii_case(base))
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
                let all: Vec<&FolderFile> = files.iter().filter(|f| is_weights(&f.path)).collect();
                // A model family's companions (a Vision picture file or a GGUF `mmproj`, an MTP draft layer or a GGUF
                // `*-MTP.gguf`) are not models of their own (issues #75, #94 and #163): the row lists the model under
                // them, with every file and its role, so the picker can show each one. A folder that holds only
                // companions keeps them listed, so the model is still visible and its plan can say what is missing.
                let main: Vec<&FolderFile> = all.iter().copied().filter(|f| file_kind(&f.path) == "model").collect();
                let companions: Vec<&FolderFile> = all.iter().copied().filter(|f| file_kind(&f.path) != "model").collect();
                let listed: Vec<&FolderFile> = if main.is_empty() { all.clone() } else { main.iter().copied().chain(companions).collect() };
                if listed.is_empty() {
                    continue;
                }
                let size: u64 = (if main.is_empty() { &all } else { &main }).iter().map(|f| f.size).sum();
                let import = owner == "local";
                let added = std::fs::metadata(rev.path()).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as u64).unwrap_or(0);
                let mut row = json!({
                    "id": format!("{owner}/{repo_name}@{revision}"),
                    "repo": format!("{owner}/{repo_name}"),
                    "name": repo_name,
                    "source": if import { "import" } else { "download" },
                    "path": rev.path().to_string_lossy(),
                    "files": listed.iter().map(|f| json!({ "name": f.path, "size_gb": gb(f.size), "size_bytes": f.size, "hash_state": "ok", "id": format!("{owner}/{repo_name}/{revision}/{}", f.path), "kind": file_kind(&f.path) })).collect::<Vec<_>>(),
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

/// The imported folder that holds a file with this name (an imported folder is always used before a Hub download).
pub fn import_with_file(root: &Path, file: &str) -> Option<String> {
    if file.is_empty() {
        return None;
    }
    let base = file.rsplit('/').next().unwrap_or(file);
    for e in list(root).into_iter().filter(|e| e["source"] == "import") {
        let Some(dir) = e["path"].as_str() else { continue };
        let have = folder_files(Path::new(dir));
        if have.iter().any(|f| f.path.rsplit('/').next().unwrap_or(&f.path).eq_ignore_ascii_case(base)) {
            return e["repo"].as_str().map(String::from);
        }
    }
    None
}

/// The file Plinth prepares for a library selection: a model family's companion (the `MTP/` draft layer of issue #75,
/// a `Vision.strata` picture file, a GGUF `*-MTP.gguf` draft of issue #163) is replaced by the main file beside it, so
/// the engine is never handed a 0.38 GB draft layer. A selection that already names the model, or any other file, is
/// returned as it is.
fn prepared_file(path: PathBuf) -> PathBuf {
    use plinth_core::native::{file_role, PackRole};
    if file_role(&path.to_string_lossy()) == PackRole::Main {
        return path;
    }
    if plinth_core::native::is_pack(&path.to_string_lossy()) {
        return plinth_engines::qwen4::native_package(&path).map(|p| p.pack).unwrap_or(path);
    }
    // a GGUF companion: the first main file beside it (shard 1 of a split). A PLE table belongs to a native package,
    // so a main pack wins for it; every other GGUF companion is paired with the GGUF model.
    let Some(dir) = path.parent() else { return path };
    let ple = file_role(&path.to_string_lossy()) == PackRole::Ple;
    let entries: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
    let main_pack = {
        let mut packs: Vec<PathBuf> = entries.iter().filter(|p| plinth_core::native::is_pack(&p.to_string_lossy()) && file_role(&p.to_string_lossy()) == PackRole::Main).cloned().collect();
        packs.sort();
        packs.into_iter().next()
    };
    if ple {
        if let Some(pack) = main_pack.clone() {
            return pack;
        }
    }
    let mut main: Vec<PathBuf> = entries.into_iter()
        .filter(|p| file_role(&p.to_string_lossy()) == PackRole::Main && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf")))
        .collect();
    main.sort();
    let picked = main.into_iter().find(|p| p.to_string_lossy().contains("00001-of-") || !p.to_string_lossy().contains("-of-"));
    picked.or(main_pack).unwrap_or(path)
}

/// The first shard (or only file) of a model in the library: by file name, then by variant id or quantisation.
pub fn find_model_path(root: &Path, repo: &str, file: &str) -> Option<PathBuf> {
    find_model_path_at(root, repo, None, file)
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
    let (owner, name) = repo.split_once('/')?;
    if !one_folder(owner) || !one_folder(name) {
        return None;
    }
    let dir = root.join("models").join(owner).join(name);
    let mut best: Option<PathBuf> = None;
    let mut revisions: Vec<_> = std::fs::read_dir(&dir).ok()?.flatten().filter(|e| e.path().is_dir()).collect();
    if let Some(want) = revision {
        if !one_folder(want) {
            return None;
        }
        // Exactly the folders that answer for this revision, by the identity the library listing gives their row. The
        // folder named exactly wins over a native pack that answers for the same commit, so a pinned GGUF download is
        // never shadowed by a pack folder beside it.
        revisions.retain(|e| revision_of(&e.path()).is_some_and(|id| id.eq_ignore_ascii_case(want)));
        if revisions.is_empty() {
            return None;
        }
        revisions.sort_by_key(|e| !e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(want)));
    } else {
        // Keep ordinary Hub selections on main when several unpinned revisions have the same name.
        revisions.sort_by_key(|rev| rev.file_name() != "main");
    }
    for rev in revisions {
        let rev_dir = rev.path();
        if let Some(commit) = native_hub_commit(&rev_dir) {
            // A native pack answers only through the canonical path its own manifest names: `ready_path` rebuilds the
            // folder from (commit, file) and takes the file from that manifest, so a pack of another commit or another
            // file can never answer for this ask. With no file named, the row's own weights file is the answer.
            if !file.is_empty() {
                if let Some(p) = super::native_hub::ready_path(root, repo, commit, file) { return Some(p); }
            } else if let Some(weights) = native_hub_weights(&rev_dir) {
                return Some(rev_dir.join(weights));
            }
            continue;
        }
        // A file the import referenced in place (another volume) is not in the folder: its absolute path is the model.
        let files = folder_files(&rev_dir);
        let pinned = rev_dir.file_name().and_then(|name| name.to_str()).is_some_and(plinth_hub::probe::is_commit);
        let candidates: Vec<&FolderFile> = files.iter().filter(|f| {
            // A commit-tagged GGUF is available only through the exact resolver, including when the file name is omitted.
            pack_engine(&f.path).is_some() || (!pinned && f.path.to_ascii_lowercase().ends_with(".gguf"))
        }).collect();
        let fl = file.to_ascii_lowercase();
        let exact_pack = pack_engine(file).is_some();
        let pick = candidates
            .iter()
            // an exact selection may name a companion (an old saved `MTP/...strata`): `prepared_file` hands the main file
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
                    .filter(|f| pack_engine(&f.path).is_none() && !plinth_core::native::is_companion(&f.path))
                    .filter(|f| {
                        let pfx = if stem.len() > variant_id.len() { stem } else { &variant_id[..] };
                        f.path.to_ascii_lowercase().contains(&pfx.to_ascii_lowercase())
                    })
                    .min_by_key(|f| f.path.to_ascii_lowercase())
            })
            .or_else(|| if fl.is_empty() || exact_pack { None } else { candidates.iter().find(|f| pack_engine(&f.path).is_none() && f.path.to_ascii_lowercase().contains(&fl) && !plinth_core::native::is_companion(&f.path)) });
        if let Some(p) = pick {
            return Some(prepared_file(p.absolute.clone()));
        }
        if best.is_none() && !exact_pack {
            best = candidates.iter().find(|f| (fl.is_empty() || pack_engine(&f.path).is_none()) && !plinth_core::native::is_companion(&f.path) && (f.path.contains("00001-of-") || !f.path.contains("-of-"))).map(|f| prepared_file(f.absolute.clone()));
        }
    }
    best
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
        || path.file_name().and_then(|base| base.to_str()).is_some_and(|n| plinth_engines::vision::is_mmproj_file(n) || plinth_core::native::is_companion(n))
    {
        return None;
    }
    let model = root.join("models").join(owner).join(name).join(revision).join(path);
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
fn candidates_json(candidates: &[plinth_runtime::ImportCandidate]) -> Vec<Value> {
    candidates
        .iter()
        .map(|c| {
            json!({
                "id": c.id, "rel": c.rel, "folder": c.folder, "format": c.format.as_str(), "family": c.family,
                "file_count": c.file_count, "bytes": c.bytes, "size_gb": gb(c.bytes),
                // What a native Strata package still lacks (issues #75, #94): the import goes ahead, the warning names the
                // files and the folder they belong in.
                "warnings": c.warnings.iter().map(|w| w.to_json()).collect::<Vec<_>>(),
            })
        })
        .collect()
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

/// Import a folder the user already has. `confirm = false` scans only; `only` names the candidates to import (their
/// ids, as the scan returned them), and an empty `only` imports every candidate — every one starts ticked. `replace` is
/// the person's answer to a conflict: the model already in the library has other files, and they chose to replace it
/// (issue #145). A folder with the same files is never replaced; its record is refreshed instead.
pub async fn import_folder(
    app: &Arc<App>, handle: &AppHandle, path: String, confirm: bool, only: Vec<String>, replace: bool,
) -> Result<Value, String> {
    let src = PathBuf::from(&path);
    if !src.is_dir() {
        return Err(errors::err(Code::LibFolderMissing, &[("path", json!(path))]));
    }
    let src2 = src.clone();
    let scan = tokio::task::spawn_blocking(move || plinth_runtime::scan_import(&src2))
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
    let mut result = json!({
        "path": path, "local_repo": first.id, "added": false, "total_gb": gb(total), "same_volume": same, "guess_repo": guess,
        "candidates": candidates_json(&scan.candidates),
        "files_scanned": scan.files_scanned,
        "depth_limited": scan.depth_limited,
        // the files of the first model, for a screen that only shows one
        "files": first.files.iter().map(|f| { let p = src.join(first.rel.replace('/', std::path::MAIN_SEPARATOR_STR)).join(f.replace('/', std::path::MAIN_SEPARATOR_STR)); json!({ "name": f, "size_gb": gb(std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)) }) }).collect::<Vec<_>>(),
        "note": Coded::new(if same { Code::LibNoteSameDisk } else { Code::LibNoteOtherDisk }).to_json(),
    });
    if !confirm {
        return Ok(result);
    }
    // The ticked models; every one is imported when the screen did not say (the default is all of them).
    let keys: Vec<String> = if only.is_empty() { scan.ids() } else { only };
    scan.pick(&keys).map_err(|e| errors::from_runtime(&e).plain())?;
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
        if replace {
            lib.import_selected_replacing(&src3, &keys2, &sink)
        } else {
            lib.import_selected(&src3, &keys2, &sink)
        }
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
        }))
        .collect::<Vec<_>>());
    result["linked_gb"] = json!(gb(linked));
    result["referenced_gb"] = json!(gb(referenced));
    result["note"] = if refreshed {
        Coded::new(Code::LibNoteRefreshed).to_json()
    } else {
        Coded::new(Code::LibNoteImported).with("hard", hard).to_json()
    };
    Ok(result)
}
/// A card for something that only exists on this PC (`local/<folder>`): a rough verdict from file size and hardware.
pub async fn local_card(app: &Arc<App>, repo: &str) -> Result<Value, String> {
    let root = app.library_root().await;
    let entry = list(&root).into_iter().find(|e| e["repo"] == repo).ok_or_else(|| errors::err(Code::LibNotInLibrary, &[("repo", json!(repo))]))?;
    let hw = hub_hardware(&*app.hardware().await);
    let files = entry["files"].as_array().cloned().unwrap_or_default();
    let lower = |f: &Value| f["name"].as_str().unwrap_or("").to_ascii_lowercase();
    let ggufs: Vec<&Value> = files.iter().filter(|f| { let n = lower(f); n.ends_with(".gguf") && !plinth_core::native::is_companion(&n) }).collect();
    // A `.strata` or `.basalt` pack is the model itself: nothing else in the folder counts towards its size. A companion
    // of a model family (the Vision picture file or a GGUF projector, an `MTP/` draft layer or a GGUF `*-MTP.gguf`)
    // is not a model, so the card names the model beside it (issues #75, #94 and #163).
    let packs: Vec<&Value> = files.iter().filter(|f| pack_engine(&lower(f)).is_some()).collect();
    let mains: Vec<&Value> = packs.iter().copied().filter(|f| !plinth_core::native::is_companion(&lower(f))).collect();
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
                let model = super::qeng::model_files(&path).ok()?;
                let of = |id: plinth_engines::EngineId| super::qeng::make(&a, &r, id).ok();
                Some(plinth_engines::recommend::engine_order_with(&f, &model, &of))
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
    let Some(engine) = engine else { return Err(errors::err(Code::LibStrataRefused, &[])) };
    if order.is_empty() {
        fields["engines"] = json!([engine]);
        fields["engine_default"] = json!(engine);
    }
    let label = engine.parse::<plinth_engines::EngineId>().map(|id| id.label().to_string()).unwrap_or_else(|_| engine.clone());
    let first = if native {
        packs.iter().find(|f| pack_engine(&lower(f)) == Some(engine.as_str())).or_else(|| packs.first()).and_then(|f| f["name"].as_str()).unwrap_or("").to_string()
    } else {
        ggufs[0]["name"].as_str().unwrap_or("").to_string()
    };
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
    // The multimodal state (issue #73): a native pack answers from its extension and never warns about a
    // projector; a GGUF model answers from the pairing the launch makes — a projector beside the weights
    // or not — so the card's 图文/仅文本 label and the warning match what a start would do.
    let multimodal = match find_model_path(&root, repo, &first) {
        Some(path) => serde_json::to_value(plinth_engines::vision::multimodal_state(&path, None)).unwrap_or(Value::Null),
        None => Value::Null,
    };
    let task = if multimodal["understands_images"] == json!(true) { "text_vision" } else { "text" };
    Ok(json!({
        "repo": repo, "name": name, "author": "", "params_b": 0.0, "arch": "", "task": task, "multimodal": multimodal,
        "summary": Coded::new(Code::LocalSummary), "downloads": 0, "likes": 0, "verified": native && !unverified_basalt,
        "engines": fields["engines"].clone(), "engine_default": fields["engine_default"].clone(), "engine_order": fields["engine_order"].clone(),
        "files": [{ "name": first, "quant": plinth_runtime::library::guess_quant(&name, &[PathBuf::from(&first)]).unwrap_or_default(), "size_gb": size_gb, "split": if native { 1 } else { ggufs.len() }, "recommended": true, "verdict": verdict.clone(), "variant_id": "" }],
        "recommended": 0, "verdict": verdict, "moe": false, "offline": false, "local": true,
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
    let p2 = path.clone();
    // A native pack has no GGUF header: its facts come from `ModelFiles::open`, and what it states about the context
    // comes from the pack's own `meta` section (`basalt::pack_meta`). A GGUF keeps its own header reading, and its
    // context and rope keys are read by `gguf_meta` (metadata only: it is not part of the pack identity's digest).
    let (facts, ctx) = tokio::task::spawn_blocking(move || -> Result<(plinth_engines::gguf::GgufFacts, plinth_engines::context::ContextFacts), String> {
        use plinth_engines::context::{ContextFacts, ContextSource, RopeScaling};
        if plinth_engines::EngineId::for_native_pack(&p2).is_some() {
            let m = super::qeng::model_files(&p2).map_err(|e| e.plain())?;
            let ctx = match plinth_engines::basalt::pack_meta::facts(&p2) {
                Some(f) => ContextFacts::new(
                    f.context_length,
                    RopeScaling { kind: f.rope_scaling_type, factor: f.rope_scaling_factor, original_context: f.rope_scaling_original_context },
                    ContextSource::NativePackHeader,
                ),
                None => ContextFacts::unknown(),
            };
            Ok((m.facts, ctx))
        } else {
            let f = plinth_engines::gguf::read_facts(&p2).map_err(|e| errors::from_engines(&e).plain())?;
            let ctx = plinth_engines::gguf_meta::read_meta(&p2).map_or_else(ContextFacts::unknown, |m| ContextFacts::of_gguf(&m, ContextSource::GgufHeader));
            Ok((f, ctx))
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
    async fn a_native_pack_is_carded_as_vision_without_a_projector_warning() {
        plinth_runtime::filelock::test_hooks::use_throwaway_lock_dir();
        let d = tempfile::tempdir().unwrap();
        let library = d.path().join("lib");
        let rev = library.join("models").join("local").join("PackedVision").join("imported");
        write(&rev.join("packed.basalt"), &[9u8; 4096]);
        let app = Arc::new(App::for_test(d.path()));
        app.settings.lock().unwrap().active_library = Some(library.clone());

        let card = local_card(&app, "local/PackedVision").await.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(card["task"], "text_vision", "{card}");
        assert_eq!(card["multimodal"]["kind"], "native_pack", "{card}");
        assert_eq!(card["multimodal"]["understands_images"], json!(true), "{card}");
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
        assert_eq!(import_with_file(&library, "Qwen3-0.6B-Q4_K_M.gguf").as_deref(), Some("local/Qwen3-0.6B-Q4_K_M"));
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
        assert_eq!(import_with_file(&library, "Qwen3-0.6B-Q4_K_M.gguf"), None);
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
}
