//! The control server's view of the engine Plinth starts.
//!
//! Strata's control server (`serve/qwen4_kind.py`) keeps `--vision <file>` for a `.strata` pack only while it can see an engine of the
//! right kind in **its own component folder** (`strata_control/qwen4_family.py::engine_has`, which reads `shape_engine.installed`, which
//! scans `<components>/shapes/q4_lite/engine/<package>/engine-component.json`). A Plinth library keeps its builds elsewhere, so without help the
//! control sees no engine, drops `--vision`, and the model starts without pictures although the plan said they were on.
//!
//! This module makes that folder for one build, and nothing more:
//!
//! ```text
//! <library>/derived/strata-components/<build folder name>/components/shapes/q4_lite/engine/<version>/engine-component.json
//! ```
//!
//! The one file is a hard link (or a copy) of the build's **own** `engine-component.json`; the control reads only that manifest when it
//! scans (it hashes nothing and opens none of the files the manifest lists). There is no exe in the folder, so nothing the control finds
//! there can start a different engine: the run config's `exe` stays the one Plinth wrote. The folder is Plinth's: the control is pointed at it
//! with its own `STRATA_COMPONENTS_DIR` in the child process's environment (see [`crate::control::ControlConfig::components_dir`]), never at
//! the person's own Strata folder (`%LOCALAPPDATA%\Strata`). The folder one level up (`<build folder name>`) is also Plinth's, because the control
//! puts a few of its own files beside the components folder.
//!
//! Making it is part of a start that reads pictures ([`ensure_view`]); a plan and the capability test only name it ([`view_dir`]).

use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::library::Library;
use crate::types::InstalledBuild;

/// The shape the control files the Qwen4 `strata-q4-lite` engine under (`qwen4_family.SHAPE`), and the two folder names it reads below it
/// (`shape_engine.DIR`, `engine_component.engine_dir`).
const SHAPE: &str = "q4_lite";
const MANIFEST: &str = "engine-component.json";

/// The folder the control server is pointed at for `build` (`STRATA_COMPONENTS_DIR`). It may not exist yet.
pub fn view_dir(lib: &Library, build: &InstalledBuild) -> PathBuf {
    let name = build.root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| build.build.version.clone());
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+') { c } else { '_' }).collect();
    lib.root().join("derived").join("strata-components").join(safe).join("components")
}

/// The build's own `engine-component.json`, when it has one (every build Plinth recognises as a Strata engine does).
pub fn manifest_of(build: &InstalledBuild) -> Option<PathBuf> {
    [&build.bin_dir, &build.root].into_iter().map(|d| d.join(MANIFEST)).find(|p| p.is_file())
}

/// The version folder name the manifest asks for: the manifest's `version`, when it is a plain name.
fn version_of(manifest: &Path) -> Result<String> {
    let bytes = std::fs::read(manifest).map_err(|e| Error::Io { path: manifest.to_path_buf(), source: e })?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| Error::Unsupported(format!("{} is not valid JSON ({e})", manifest.display())))?;
    let version = v.get("version").and_then(|x| x.as_str()).unwrap_or("");
    // it becomes a folder name below the view: no separators, and not ., .. or anything else that starts with a dot
    if version.is_empty() || version.starts_with('.') || !version.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+')) {
        return Err(Error::Unsupported(format!("{} has no usable version", manifest.display())));
    }
    Ok(version.to_string())
}

/// Makes the folder for `build` (idempotent) and returns it. A folder made for an earlier version of the same build folder is replaced.
pub fn ensure_view(lib: &Library, build: &InstalledBuild) -> Result<PathBuf> {
    let manifest = manifest_of(build).ok_or_else(|| Error::Unsupported(format!("The Strata build in {} has no {MANIFEST}, so the control server cannot be shown which engine starts.", build.root.display())))?;
    let version = version_of(&manifest)?;
    let view = view_dir(lib, build);
    let engines = view.join("shapes").join(SHAPE).join("engine");
    let target = engines.join(&version);
    let file = target.join(MANIFEST);
    let want = std::fs::read(&manifest).map_err(|e| Error::Io { path: manifest.clone(), source: e })?;
    if std::fs::read(&file).ok().as_deref() == Some(want.as_slice()) {
        return Ok(view);
    }
    // anything else in the folder is for another version of this build folder: the control must see exactly one engine
    if engines.is_dir() {
        std::fs::remove_dir_all(&engines).map_err(|e| Error::Io { path: engines.clone(), source: e })?;
    }
    std::fs::create_dir_all(&target).map_err(|e| Error::Io { path: target.clone(), source: e })?;
    if std::fs::hard_link(&manifest, &file).is_err() {
        std::fs::write(&file, &want).map_err(|e| Error::Io { path: file.clone(), source: e })?;
    }
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{Backend, BuildRef, EngineId};
    use std::collections::BTreeMap;

    fn build_in(root: &Path, version: &str) -> InstalledBuild {
        let dir = root.join("engines").join("strata").join(format!("{version}-cuda13"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("engine-component.json"), format!(r#"{{"version":"{version}","files":[]}}"#)).unwrap();
        InstalledBuild {
            build: BuildRef { engine: EngineId::Strata, version: version.into(), backend: Backend::Cuda13 },
            root: dir.clone(),
            bin_dir: dir.clone(),
            server_exe: dir.join("strata-q4-lite.exe"),
            mode: crate::types::InstallMode::Hardlinked,
            commit: None,
            components: BTreeMap::new(),
        }
    }

    fn files_under(dir: &Path) -> Vec<String> {
        let mut out = Vec::new();
        fn walk(d: &Path, base: &Path, out: &mut Vec<String>) {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, base, out);
                } else {
                    out.push(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"));
                }
            }
        }
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn the_folder_holds_the_builds_own_manifest_in_the_layout_the_control_scans_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().to_path_buf());
        let b = build_in(tmp.path(), "0.1.77");
        let view = view_dir(&lib, &b);
        assert!(view.starts_with(tmp.path().join("derived").join("strata-components")), "{view:?}");
        assert!(!view.exists(), "naming the folder makes nothing");
        assert_eq!(ensure_view(&lib, &b).unwrap(), view);
        assert_eq!(files_under(&view), ["shapes/q4_lite/engine/0.1.77/engine-component.json"]);
        assert_eq!(std::fs::read(view.join("shapes/q4_lite/engine/0.1.77/engine-component.json")).unwrap(), std::fs::read(b.root.join("engine-component.json")).unwrap());
        // again: the same folder, no change
        assert_eq!(ensure_view(&lib, &b).unwrap(), view);
        assert_eq!(files_under(&view).len(), 1);
    }

    #[test]
    fn a_rebuilt_engine_with_another_version_replaces_the_old_one_so_the_control_sees_exactly_one() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().to_path_buf());
        let b = build_in(tmp.path(), "0.1.77");
        let view = ensure_view(&lib, &b).unwrap();
        std::fs::write(b.root.join("engine-component.json"), r#"{"version":"0.1.78","files":[]}"#).unwrap();
        assert_eq!(ensure_view(&lib, &b).unwrap(), view);
        assert_eq!(files_under(&view), ["shapes/q4_lite/engine/0.1.78/engine-component.json"]);
    }

    #[test]
    fn a_build_with_no_manifest_or_an_odd_version_gets_no_folder_and_a_sentence() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().to_path_buf());
        let b = build_in(tmp.path(), "0.1.77");
        std::fs::write(b.root.join("engine-component.json"), r#"{"version":"..\\x"}"#).unwrap();
        assert!(ensure_view(&lib, &b).unwrap_err().to_string().contains("no usable version"));
        std::fs::remove_file(b.root.join("engine-component.json")).unwrap();
        assert!(ensure_view(&lib, &b).unwrap_err().to_string().contains("engine-component.json"));
        assert!(!view_dir(&lib, &b).exists());
    }
}
