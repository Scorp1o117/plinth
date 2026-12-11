//! Builds of engines that are more than one flat folder: Strata and PolyStrata (engine folder plus a
//! Python control server), Basalt (engine, Python service, CUDA runtime).
//!
//! A build lives in `<library>/engines/<engine>/<version>-<backend>/` with an `engine.json`. The
//! engine files are hardlinked from the existing install (same volume, no extra disk). The Python
//! interpreter and control-server tree are recorded by absolute path and used in place: a
//! virtual environment cannot be moved by linking its files, and the control tree is large.
//! Nothing here writes into the folder the build came from.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::adapter::{Progress, ProgressEvent};
use crate::error::{Error, IoContext, Result};
use crate::library::{utc_iso, Library};
use crate::types::*;

const ENGINE_JSON: &str = "engine.json";

pub(crate) fn is_import_metadata_file(name: &str) -> bool {
    [ENGINE_JSON, "plinth-caps.json", "plinth-caps.json.tmp"].iter().any(|owned| name.eq_ignore_ascii_case(owned))
}
const ROOT_PREFIX: &str = "root:";
/// `lib:<relative path>`: a part shared between builds that lives below the library root
/// (`components/<id>/...`), recorded relative so a moved library still works.
const LIB_PREFIX: &str = "lib:";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EngineJson {
    engine: EngineId,
    version: String,
    backend: Backend,
    commit: Option<String>,
    mode: InstallMode,
    /// Path of the main executable relative to the build folder.
    server_exe: String,
    /// Folder holding the executable, relative to the build folder.
    bin_dir: String,
    /// `root:<relative path>` for parts linked into the build folder, otherwise an absolute path.
    components: BTreeMap<String, String>,
    imported_from: Option<PathBuf>,
    created_at: String,
    /// `Some(true)` when the Plinth that wrote this record wrote the install manifest next to it (every trusted install and update
    /// from the manifest feature on); `Some(false)` for a folder put in by hand, which has none; absent in records from before the
    /// field, which is what the legacy path is recognised from. Keeping the field optional keeps those records readable.
    #[serde(default)]
    manifest: Option<bool>,
}

/// One file or folder to hardlink into the build folder.
#[derive(Debug, Clone)]
pub struct LinkItem {
    pub from: PathBuf,
    /// Relative to the build folder.
    pub to: PathBuf,
}

pub struct BuildMeta {
    pub build: BuildRef,
    pub commit: Option<String>,
    pub server_exe_rel: PathBuf,
    /// `(name, relative path inside the build folder)`
    pub linked_components: Vec<(String, PathBuf)>,
    /// `(name, absolute path used in place)`
    pub external_components: Vec<(String, PathBuf)>,
    /// `(name, path relative to the library root)`: shared components installed by Plinth.
    pub library_components: Vec<(String, PathBuf)>,
    pub imported_from: PathBuf,
}

fn rel_string(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

/// The build in `dir` (a folder with an `engine.json`), if it is complete.
pub fn installed_from(dir: &Path) -> Option<InstalledBuild> {
    let j: EngineJson = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).ok()?).ok()?;
    let server_exe = dir.join(&j.server_exe);
    if !server_exe.is_file() {
        return None;
    }
    let library_root = dir.ancestors().nth(3);
    let components = j
        .components
        .iter()
        .map(|(k, v)| {
            let path = if let Some(rel) = v.strip_prefix(ROOT_PREFIX) {
                dir.join(rel)
            } else if let (Some(rel), Some(root)) = (v.strip_prefix(LIB_PREFIX), library_root) {
                root.join(rel)
            } else {
                PathBuf::from(v)
            };
            (k.clone(), path)
        })
        .collect();
    Some(InstalledBuild {
        build: BuildRef { engine: j.engine, version: j.version, backend: j.backend },
        root: dir.to_path_buf(),
        bin_dir: if j.bin_dir.is_empty() { dir.to_path_buf() } else { dir.join(&j.bin_dir) },
        server_exe,
        mode: j.mode,
        commit: j.commit,
        components,
    })
}

/// When the install record of the build in `dir` (`engine.json`) was written, and whether it says an install manifest was written
/// next to it. This is what the legacy no-manifest path is decided from (see `build_manifest::installed_before_manifests`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRecord {
    /// As Plinth writes it (`utc_iso`), to be parsed as an RFC 3339 time by whoever compares it.
    pub created_at: String,
    /// `Some(true)` when the record says a manifest was written next to it, `Some(false)` for a folder put in by hand, `None` for a
    /// record from before the field existed.
    pub manifest: Option<bool>,
}

/// The install record of the build in `dir` (`engine.json`), or `None` when it cannot be read as one.
pub fn install_record(dir: &Path) -> Option<InstallRecord> {
    let j: EngineJson = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).ok()?).ok()?;
    Some(InstallRecord { created_at: j.created_at, manifest: j.manifest })
}

/// Builds of `engine` in the library: the active one first (`active.json`, written by an update or a rollback), then
/// the others, newest first. Without a pointer the newest build is first.
///
/// llama.cpp is asked, not read here: its installer and importer write a release record of their own
/// ([`crate::llama_cpp::builds`]) rather than the multi-part `engine.json` this module reads, so this module's
/// reader finds nothing there. Delegating to [`crate::llama_cpp::builds::installed`] is what makes one library
/// answer one list — `plinth engine list`, `plinth run`, `plinth instance create` and the 0.1.x migration name
/// the same builds. A second reader of the same folders is the bug issue #179 fixed in `status`, not the design.
pub fn installed_builds(lib: &Library, engine: EngineId) -> Vec<InstalledBuild> {
    if engine == EngineId::LlamaCpp {
        return crate::llama_cpp::builds::installed(lib);
    }
    let mut v: Vec<InstalledBuild> = std::fs::read_dir(lib.engines_dir(engine))
        .map(|rd| rd.flatten().filter(|e| !e.file_name().to_string_lossy().starts_with('.')).filter_map(|e| installed_from(&e.path())).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| b.build.version.cmp(&a.build.version).then_with(|| a.root.cmp(&b.root)));
    crate::active::put_active_first(lib, engine, &mut v);
    v
}

/// Hardlinks every item into the build folder and writes `engine.json`. Idempotent: a build that
/// is already there is returned as it is. Fails (and removes the links it made) when a link cannot
/// be made, for example across volumes; nothing is ever copied.
pub fn import_build(lib: &Library, meta: &BuildMeta, items: &[LinkItem], sink: &dyn Progress) -> Result<InstalledBuild> {
    let dest = lib.build_dir(meta.build.engine, &meta.build.dir_name());
    if let Some(done) = installed_from(&dest) {
        return Ok(done);
    }
    let task = format!("import {} {}", meta.build.engine, meta.build.dir_name());
    let mut files = Vec::new();
    for it in items {
        collect_files(&it.from, &it.to, &mut files)?;
    }
    files.retain(|(_, rel)| {
        let mut parts = rel.components().filter(|p| !matches!(p, std::path::Component::CurDir));
        let Some(name) = parts.next().and_then(|p| p.as_os_str().to_str()) else { return true };
        parts.next().is_some() || !is_import_metadata_file(name)
    });
    let total = files.len() as u64;
    let mut made: Vec<PathBuf> = Vec::new();
    for (i, (from, to)) in files.iter().enumerate() {
        let target = dest.join(to);
        if let Some(p) = target.parent() {
            std::fs::create_dir_all(p).at(p)?;
        }
        match std::fs::hard_link(from, &target) {
            Ok(()) => {
                made.push(target);
                sink.event(ProgressEvent { task: task.clone(), done_bytes: i as u64 + 1, total_bytes: Some(total), message: None });
            }
            Err(_) => {
                // Another volume: the build stays where the person keeps it and the library only records where it is
                // (issue #39, part 5). Nothing is copied and the folder is never written to; only the links made so far go.
                for m in &made {
                    let _ = std::fs::remove_file(m);
                }
                return write_referenced(&dest, meta, items);
            }
        }
    }
    write_engine_json(&dest, meta, InstallMode::Hardlinked, false)?;
    let built = installed_from(&dest).ok_or_else(|| Error::NoBuild { engine: meta.build.engine.label().into() })?;
    // what the imported build can do, found out and recorded in the library's copy of the folder (a failure here never fails the import)
    let _ = crate::caps::record_build(lib, &built);
    Ok(built)
}

/// The record of a build used where it is: the executable, its folder and every linked part are absolute paths into the
/// folder the person keeps, so nothing is copied and nothing in that folder changes. The library folder holds the record
/// (and, for a shared component, a link Plinth made itself).
fn write_referenced(dest: &Path, meta: &BuildMeta, items: &[LinkItem]) -> Result<InstalledBuild> {
    let source_path = |rel: &Path| items.iter().find_map(|it| {
        if it.to == Path::new(".") {
            Some(it.from.join(rel))
        } else {
            let remainder = rel.strip_prefix(&it.to).ok()?;
            Some(if remainder.as_os_str().is_empty() { it.from.clone() } else { it.from.join(remainder) })
        }
    });
    let server = source_path(&meta.server_exe_rel).filter(|p| p.is_file())
        .ok_or_else(|| Error::Unsupported(format!("the build in {} has no {} to record", meta.imported_from.display(), meta.server_exe_rel.display())))?;
    let mut components: BTreeMap<String, String> = BTreeMap::new();
    for (name, rel) in &meta.linked_components {
        let from = source_path(rel).unwrap_or_else(|| meta.imported_from.join(rel));
        components.insert(name.clone(), from.to_string_lossy().into_owned());
    }
    for (name, rel) in &meta.library_components {
        components.insert(name.clone(), format!("{LIB_PREFIX}{}", rel_string(rel)));
    }
    for (name, path) in &meta.external_components {
        components.insert(name.clone(), path.to_string_lossy().into_owned());
    }
    let json = EngineJson {
        engine: meta.build.engine,
        version: meta.build.version.clone(),
        backend: meta.build.backend,
        commit: meta.commit.clone(),
        mode: InstallMode::Referenced,
        server_exe: server.to_string_lossy().into_owned(),
        bin_dir: server.parent().map(rel_string).unwrap_or_default(),
        components,
        imported_from: Some(meta.imported_from.clone()),
        created_at: utc_iso(std::time::SystemTime::now()),
        manifest: Some(false),
    };
    std::fs::create_dir_all(dest).at(dest)?;
    let path = dest.join(ENGINE_JSON);
    std::fs::write(&path, serde_json::to_vec_pretty(&json).map_err(|source| Error::Json { path: path.clone(), source })?).at(&path)?;
    installed_from(dest).ok_or_else(|| Error::NoBuild { engine: meta.build.engine.label().into() })
}
/// Writes `engine.json` into `dir` (which must already hold the build files). Used by the
/// importer, and by the installers on their staging folder before it is renamed into place.
/// For an installed build `meta.imported_from` is ignored when `mode` is `Downloaded`.
/// `manifest` says whether the caller writes the install manifest next to it right away: `true` for a trusted install or update
/// (from the manifest feature on), `false` for a folder imported by hand, which has none.
pub fn write_engine_json(dir: &Path, meta: &BuildMeta, mode: InstallMode, manifest: bool) -> Result<()> {
    let mut components = BTreeMap::new();
    for (name, rel) in &meta.linked_components {
        components.insert(name.clone(), format!("{ROOT_PREFIX}{}", rel_string(rel)));
    }
    for (name, rel) in &meta.library_components {
        components.insert(name.clone(), format!("{LIB_PREFIX}{}", rel_string(rel)));
    }
    for (name, path) in &meta.external_components {
        components.insert(name.clone(), path.to_string_lossy().into_owned());
    }
    let bin_dir = meta.server_exe_rel.parent().map(rel_string).unwrap_or_default();
    let json = EngineJson {
        engine: meta.build.engine,
        version: meta.build.version.clone(),
        backend: meta.build.backend,
        commit: meta.commit.clone(),
        mode,
        server_exe: rel_string(&meta.server_exe_rel),
        bin_dir,
        components,
        imported_from: (mode != InstallMode::Downloaded).then(|| meta.imported_from.clone()),
        created_at: utc_iso(std::time::SystemTime::now()),
        manifest: Some(manifest),
    };
    let path = dir.join(ENGINE_JSON);
    std::fs::create_dir_all(dir).at(dir)?;
    std::fs::write(&path, serde_json::to_vec_pretty(&json).map_err(|source| Error::Json { path: path.clone(), source })?).at(&path)
}

/// All regular files below `from` (or `from` itself), paired with their place below `to`.
fn collect_files(from: &Path, to: &Path, out: &mut Vec<(PathBuf, PathBuf)>) -> Result<()> {
    let meta = std::fs::metadata(from).at(from)?;
    if meta.is_file() {
        out.push((from.to_path_buf(), to.to_path_buf()));
        return Ok(());
    }
    for e in std::fs::read_dir(from).at(from)?.flatten() {
        collect_files(&e.path(), &to.join(e.file_name()), out)?;
    }
    Ok(())
}

/// The component key one runtime library of a build is recorded under: `runtime_dll:cudart64_13.dll` is the file itself
/// (issue #124). A scan writes one entry per library it found, so a folder that holds three of the four CUDA 13 DLLs keeps
/// the three instead of recording nothing, and whoever names what is missing can name it from disk.
pub const RUNTIME_DLL_KEY: &str = "runtime_dll:";

/// The folders a spawned engine process loads its own libraries from, in the order the loader tries them: the executable's
/// own folder first (Windows searches it before anything else, and it is the one place the person's `PATH` cannot outvote),
/// then the folders the build records for its runtime libraries (one per `runtime_dll:…` record, then `runtime_dir` itself),
/// then the interpreter's folder. The person's own `PATH` is kept by the caller, after these entries — never instead of them.
///
/// This is the whole of a child process's loader search path that Plinth can set: `SetDefaultDllDirectories` and
/// `AddDllDirectory` are per-process and are not inherited through `CreateProcess`, so a parent cannot add a directory to a
/// program it starts. The folders here are what the child is given, and the build's own executable folder (the loader's first
/// rule) is why an import puts the runtime DLLs beside the executable.
pub fn dll_search_dirs(build: &InstalledBuild) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = vec![build.bin_dir.clone()];
    let mut add = |p: PathBuf| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for (k, v) in &build.components {
        if k.starts_with(RUNTIME_DLL_KEY) {
            if let Some(d) = v.parent() {
                add(d.to_path_buf());
            }
        }
    }
    if let Some(rt) = build.components.get("runtime_dir") {
        add(rt.clone());
    }
    if let Some(py) = build.components.get("python").and_then(|p| p.parent()) {
        add(py.to_path_buf());
    }
    out
}

/// The runtime files of `names` that are not reachable from `build`, by name, computed from disk at the folders
/// [`dll_search_dirs`] gives the spawned process (issue #124). A message that names what is missing is built from this, so a
/// build whose folder holds three of the four CUDA 13 DLLs is never told all four are absent.
pub fn missing_runtime_dlls(build: &InstalledBuild, names: &[&str]) -> Vec<String> {
    let dirs = dll_search_dirs(build);
    names.iter().filter(|n| !dirs.iter().any(|d| d.join(n).is_file())).map(|n| n.to_string()).collect()
}

/// Size of all files below `dir`.
pub fn tree_size(dir: &Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(dir) else { return std::fs::metadata(dir).map(|m| m.len()).unwrap_or(0) };
    rd.flatten().map(|e| tree_size(&e.path())).sum()
}

/// Folders never searched when looking for a build: they hold models, derived files, runs or
/// large source trees, never an engine install.
const SKIP_DIRS: &[&str] = &[
    ".git", "node_modules", "__pycache__", "downloads", "build", "msvc", "sdk", "vsenv", "tmp", "packs", "derived", "runs",
    "models", "venv", "python", "tests", "test", "docs", "web",
];

/// Files called `name` (case-insensitive) below `root`, at most `depth` folders deep. Read-only.
pub fn find_files(root: &Path, name: &str, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(root, name, depth, &mut out);
    out
}

fn walk(dir: &Path, name: &str, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut subdirs = Vec::new();
    for e in rd.flatten() {
        let Ok(t) = e.file_type() else { continue };
        if t.is_file() && e.file_name().to_string_lossy().eq_ignore_ascii_case(name) {
            out.push(e.path());
        } else if t.is_dir() && depth > 0 {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            if !n.starts_with('.') && !SKIP_DIRS.contains(&n.as_str()) {
                subdirs.push(e.path());
            }
        }
    }
    for d in subdirs {
        walk(&d, name, depth - 1, out);
    }
}

/// A Python interpreter that can run the control servers: `<venv>/Scripts/python.exe` found in or
/// below `root` (the interpreters of virtual environments carry the installed packages). On Unix the
/// venv layout is `<venv>/bin/python` (no `.exe`), so both spellings are looked for.
pub fn find_venv_python(root: &Path) -> Option<PathBuf> {
    // `venv` is on the skip list for engine searches, so look for it by name here.
    let mut rels = vec!["venv/Scripts/python.exe", "Scripts/python.exe", ".venv/Scripts/python.exe", "data/venv/Scripts/python.exe"];
    rels.extend(["venv/bin/python", "bin/python", ".venv/bin/python", "data/venv/bin/python"]);
    for rel in rels {
        let p = rel.split('/').fold(root.to_path_buf(), |acc, part| acc.join(part));
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;

    fn meta() -> BuildMeta {
        BuildMeta {
            build: BuildRef { engine: EngineId::Basalt, version: "v1".into(), backend: Backend::Cuda13 },
            commit: Some("abc".into()),
            server_exe_rel: PathBuf::from("src/bin/basalt.exe"),
            linked_components: vec![("serve_dir".into(), PathBuf::from("src/serve"))],
            external_components: vec![("python".into(), PathBuf::from(r"D:\venv\Scripts\python.exe"))],
            library_components: vec![],
            imported_from: PathBuf::from("proto"),
        }
    }

    #[test]
    fn import_hardlinks_the_tree_and_records_components() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("proto");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::create_dir_all(src.join("serve/sub")).unwrap();
        std::fs::write(src.join("bin/basalt.exe"), b"exe").unwrap();
        std::fs::write(src.join("serve/__init__.py"), b"x").unwrap();
        std::fs::write(src.join("serve/sub/a.py"), b"y").unwrap();
        let lib = Library::new(t.path().join("lib"));
        let items = [
            LinkItem { from: src.join("bin/basalt.exe"), to: PathBuf::from("src/bin/basalt.exe") },
            LinkItem { from: src.join("serve"), to: PathBuf::from("src/serve") },
        ];
        let b = import_build(&lib, &meta(), &items, &NoProgress).unwrap();
        assert_eq!(b.mode, InstallMode::Hardlinked);
        assert!(b.server_exe.ends_with("src/bin/basalt.exe") && b.server_exe.is_file());
        assert_eq!(b.bin_dir, b.root.join("src/bin"));
        assert!(b.components["serve_dir"].join("sub/a.py").is_file());
        assert_eq!(b.components["python"], PathBuf::from(r"D:\venv\Scripts\python.exe"));
        // the same bytes, not a copy: writing through one name shows through the other
        std::fs::write(&b.server_exe, b"exe2").unwrap();
        assert_eq!(std::fs::read(src.join("bin/basalt.exe")).unwrap(), b"exe2");
        // idempotent
        assert_eq!(import_build(&lib, &meta(), &items, &NoProgress).unwrap().root, b.root);
        assert_eq!(installed_builds(&lib, EngineId::Basalt).len(), 1);
        // a folder put in by hand has no install manifest, and its record says so
        assert_eq!(install_record(&b.root).unwrap().manifest, Some(false));
    }

    #[test]
    fn the_record_says_whether_the_install_manifest_was_written_and_old_records_still_read() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("v1-cuda13");
        std::fs::create_dir_all(dir.join("src/bin")).unwrap();
        std::fs::write(dir.join("src/bin/basalt.exe"), b"exe").unwrap();
        // a trusted install or update: the record says the manifest was written next to it
        write_engine_json(&dir, &meta(), InstallMode::Downloaded, true).unwrap();
        assert_eq!(install_record(&dir).unwrap().manifest, Some(true));
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).unwrap()).unwrap();
        assert_eq!(raw["manifest"], serde_json::json!(true));
        // a hand import writes no manifest, and says so
        write_engine_json(&dir, &meta(), InstallMode::Hardlinked, false).unwrap();
        assert_eq!(install_record(&dir).unwrap().manifest, Some(false));
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(ENGINE_JSON)).unwrap()).unwrap();
        assert_eq!(raw["manifest"], serde_json::json!(false));
        // a record from before the field existed still reads, and does not claim a manifest
        let old = serde_json::json!({ "engine": "basalt", "version": "v1", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "server_exe": "src/bin/basalt.exe", "bin_dir": "src/bin", "components": {}, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z" });
        std::fs::write(dir.join(ENGINE_JSON), old.to_string()).unwrap();
        let b = installed_from(&dir).expect("an old record still makes a build");
        assert_eq!(b.build.version, "v1");
        assert_eq!(install_record(&dir), Some(InstallRecord { created_at: "2026-01-01T00:00:00.000Z".into(), manifest: None }));
    }

    /// The llama.cpp installer and importer write a release record of their own (`llama_cpp::builds`), not the
    /// multi-part one this module reads, so this list has to ask that engine. It is the list `plinth instance create`
    /// and the 0.1.x migration ask for: when it was empty for a library Plinth had just installed a build into,
    /// create refused with `no_build` while `engine list` and `run` named the build. The folder here is produced by
    /// the product's own write path ([`crate::llama_cpp::builds::test_build`], the last step of `engine install`),
    /// never by hand, so the two records cannot drift apart here again (issue #179: a second reader of the same
    /// folders reported an empty list).
    #[test]
    fn the_list_names_a_llama_cpp_build_the_installer_wrote() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        assert!(installed_builds(&lib, EngineId::LlamaCpp).is_empty(), "nothing installed yet");
        let written = crate::llama_cpp::builds::test_build(&lib, "b12971", Backend::Cuda13, &[("ggml-cuda.dll", b"x"), ("cudart64_13.dll", b"y")]);
        let listed = installed_builds(&lib, EngineId::LlamaCpp);
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].build, written.build);
        assert_eq!(listed[0].build.version, "b12971");
        assert_eq!(listed[0].build.backend, Backend::Cuda13);
        assert_eq!(listed[0].server_exe, written.server_exe);
        assert!(listed[0].server_exe.is_file());
        // the engine's own list is the only answer: asking either way gives the same builds
        assert_eq!(listed, crate::llama_cpp::builds::installed(&lib));
        // the other engines keep reading their own records and nothing else
        assert!(installed_builds(&lib, EngineId::Basalt).is_empty());
    }

    #[test]
    fn find_files_skips_model_and_derived_folders() {
        let t = tempfile::tempdir().unwrap();
        for d in ["a/engine", "derived/x", "models/y"] {
            std::fs::create_dir_all(t.path().join(d)).unwrap();
            std::fs::write(t.path().join(d).join("Tool.EXE"), b"x").unwrap();
        }
        let found = find_files(t.path(), "tool.exe", 4);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].ends_with("a/engine/Tool.EXE") || found[0].ends_with(r"a\engine\Tool.EXE"));
    }
    /// A build on another volume (the hard link fails) is recorded where it is: the library holds the record, the executable
    /// and every part stay in the person's folder, which is not written to (issue #39, part 5).
    #[test]
    fn a_build_that_cannot_be_hardlinked_is_recorded_where_it_is() {
        let t = tempfile::tempdir().unwrap();
        let src = t.path().join("elsewhere");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::create_dir_all(src.join("serve")).unwrap();
        std::fs::write(src.join("bin/basalt.exe"), b"exe").unwrap();
        std::fs::write(src.join("serve/x.py"), b"x").unwrap();
        let lib = Library::new(t.path().join("lib"));
        let items = [
            LinkItem { from: src.join("bin/basalt.exe"), to: PathBuf::from("src/bin/basalt.exe") },
            LinkItem { from: src.join("serve"), to: PathBuf::from("src/serve") },
        ];
        let dest = lib.build_dir(EngineId::Basalt, &meta().build.dir_name());
        let b = write_referenced(&dest, &meta(), &items).unwrap();
        assert_eq!(b.mode, InstallMode::Referenced);
        assert_eq!(b.server_exe, src.join("bin/basalt.exe"), "the executable is used where the person keeps it");
        assert_eq!(b.components.get("serve_dir").map(PathBuf::as_path), Some(src.join("serve").as_path()));
        assert!(!dest.join("src").exists(), "nothing is copied into the library for a referenced build");
        assert!(src.join("bin/basalt.exe").is_file() && std::fs::read(src.join("bin/basalt.exe")).unwrap() == b"exe", "the source folder is untouched");
        // and it reads back from disk with the same absolute paths
        let again = installed_from(&dest).unwrap();
        assert_eq!((again.mode, again.server_exe), (InstallMode::Referenced, b.server_exe));
    }

}
