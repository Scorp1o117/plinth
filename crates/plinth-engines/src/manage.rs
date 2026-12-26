//! What the gateway's management API (`/plinth/v1/...`) does: list the models in the library, load
//! (or switch to) one, stop it. This is what lets a remote device load a model, when remote
//! management is switched on; from this PC it is always available.
//!
//! The gateway only knows the [`Management`] trait. [`HostManager`] implements it on top of an
//! [`EngineHost`]; the desktop or the CLI attaches it with [`HostManager::attach`].

use plinth_core::msg::Code;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use plinth_runtime::library::{folder_files, import_sidecar, is_projector_file, native_hub_commit, native_hub_manifest, shard_of, FolderFile};

use crate::adapter::{EngineAdapter, NoProgress};
use crate::error::Error;
use crate::hardware::HardwareFacts;
use crate::host::EngineHost;
use crate::inputs::ResolvedInputs;
use crate::library::Library;
use crate::supervisor::StartOptions;
use crate::types::{BuildRef, EngineId, LaunchOptions, PresetId};

pub type BoxFut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A refusal the gateway turns into an HTTP error: `{"error": {"message", "type": code, "code": status}}`.
#[derive(Debug, Clone)]
pub struct ManageError {
    pub status: u16,
    pub code: String,
    /// English, for logs and API clients. The UI words the refusal from `code` and `params`.
    pub message: String,
    pub params: serde_json::Map<String, serde_json::Value>,
}

impl ManageError {
    /// A code that takes a `detail` parameter gets the message as its detail.
    pub fn new(status: u16, code: plinth_core::msg::Code, message: impl Into<String>) -> Self {
        let message = message.into();
        let mut params = serde_json::Map::new();
        if code.params().contains(&"detail") {
            params.insert("detail".into(), message.clone().into());
        }
        Self { status, code: code.as_str().into(), message, params }
    }

    /// The refusal as a message (`Internal` when the code is not in the table).
    pub fn coded(&self) -> plinth_core::msg::Coded {
        let code = plinth_core::msg::Code::parse(&self.code).unwrap_or(plinth_core::msg::Code::Internal);
        plinth_core::msg::Coded { code, params: self.params.clone() }
    }

    /// Adds a parameter of the code.
    pub fn with(mut self, name: &str, value: impl Into<serde_json::Value>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }

    /// Seconds a client should wait before asking again, for a refusal that passes by itself: the named model is being
    /// loaded, or a request is in flight so the model that runs may not be stopped yet. Sent as `Retry-After`.
    pub fn retry_after(&self) -> Option<u64> {
        match self.coded().code {
            Code::AnotherModelLoading | Code::SwitchBusy | Code::StopFailed => Some(crate::autoload::RETRY_AFTER_SECS),
            _ => None,
        }
    }
}

/// A model file in `<library>/models`. `id` is the path below `models/` with `/` separators; it is
/// what `load` takes. Absolute paths are never sent to remote devices.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LibraryModel {
    pub id: String,
    pub name: String,
    pub size_bytes: u64,
    /// Parts of a split model (1 for a single file).
    pub shards: u32,
    /// The name clients put in the `model` field of a request for this model: the alias of its default profile,
    /// else `name`.
    pub api_name: String,
    /// A vision projector will be passed to llama.cpp for this model.
    pub vision: bool,
    /// The projector's id the screen names: its path below `models/`, else the id of the model folder that lists it (an
    /// import from another volume keeps the weights and the projector where the user keeps them). A chosen projector whose
    /// file is gone keeps the id it was saved under, so the setting can say which file is missing instead of `null`.
    pub mmproj: Option<String>,
    /// `folder` (found beside the model), `override` (chosen), `off` (turned off), `none` (there is none).
    pub mmproj_source: crate::vision::VisionSource,
    /// The model's multimodal state (issue #73): whether it understands images and whether a projector is
    /// there for it, from the same facts the launch uses. A native pack never warns about a projector.
    #[serde(default)]
    pub multimodal: Option<crate::vision::MultimodalState>,
    /// May a request for this model start it? Default `deny`.
    pub auto_load: crate::modelmeta::AutoLoadPolicy,
    /// Names of the saved launch profiles.
    pub profiles: Vec<String>,
    pub default_profile: Option<String>,
    /// The saved settings of this model could not be read or are not valid (the sentence says why). The model
    /// still loads with the plain defaults.
    pub settings_error: Option<String>,
    /// This model is the one running now. Filled by the manager (the library listing alone cannot know).
    pub loaded: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LoadRequest {
    /// A [`LibraryModel::id`].
    pub model: String,
    /// `llama_cpp` (default), `strata`, `polystrata` or `basalt`; a saved profile's engine wins when this is left out.
    pub engine: Option<String>,
    /// `balanced` (default), `long_context` or `low_vram`.
    pub preset: Option<String>,
    pub context: Option<u32>,
    /// The name clients use in the `model` field.
    pub alias: Option<String>,
    /// An explicit installed build to prepare and load instead of the engine's active/default one.
    /// A missing or uninstalled selection is refused by the adapter rather than replaced by another build.
    #[serde(default)]
    pub build: Option<BuildRef>,
    /// A saved launch profile of the model (see [`crate::modelmeta`]). Without one, the model's default profile
    /// is used if it has one. `engine`, `preset`, `context` and `alias` above override what the profile says.
    #[serde(default)]
    pub profile: Option<String>,
    /// Answer only when the model is ready (or failed) instead of right away with 202.
    #[serde(default)]
    pub wait: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LoadOutcome {
    pub model: String,
    pub accepted: bool,
    /// The model is loaded and the gateway serves it.
    pub ready: bool,
    pub state: &'static str,
    pub alias: Option<String>,
    pub notes: Vec<String>,
}

pub trait Management: Send + Sync {
    fn list_models(&self) -> BoxFut<'_, Result<Vec<LibraryModel>, ManageError>>;
    fn load(&self, req: LoadRequest) -> BoxFut<'_, Result<LoadOutcome, ManageError>>;
    fn stop(&self) -> BoxFut<'_, Result<(), ManageError>>;
    /// `{"state": "idle|loading|ready|failed", "model": ..., "error": ...}`
    fn load_state(&self) -> Value;

    /// A request names a model that may not be the running one. `NotApplicable` (the default) means this
    /// manager has nothing to say and the gateway forwards the request as before. See [`crate::autoload`].
    fn auto_load(&self, _ask: crate::autoload::AutoLoadAsk) -> BoxFut<'_, crate::autoload::AutoLoadAnswer> {
        Box::pin(async { crate::autoload::AutoLoadAnswer::NotApplicable })
    }

    /// The models a client may name in a request: running ones and ones allowed to auto-load, for `GET /v1/models`.
    /// `management_auth`: the request itself passed management authentication.
    fn api_models(&self, _remote: bool, _management_auth: bool) -> BoxFut<'_, Vec<crate::autoload::ApiModel>> {
        Box::pin(async { Vec::new() })
    }

    /// The model a request-driven load is working on (an auto-load or a switch), as clients name it, while it lasts.
    /// The gateway refuses a request that names another model with `409 another_model_loading` and `Retry-After` for
    /// that time, so the model that is about to be stopped is handed no request (issue #240).
    fn request_load_in_progress(&self) -> Option<String> {
        None
    }

    /// Every other `/plinth/v1` route (model settings, estimate, auto-load settings, speed test). `sub` is the
    /// path after `/plinth/v1`. `None` means the route is not known here (404).
    fn handle<'a>(&'a self, _method: &'a str, _sub: &'a str, _query: &'a str, _body: Option<Value>) -> BoxFut<'a, Option<Result<(u16, Value), ManageError>>> {
        Box::pin(async { None })
    }
}

// ---------------------------------------------------------------------------------------------
// the library on disk

/// The path below `<library>/models` an id is, joined with `/`: the separator the ids and the API use.
fn join_id(folder: &str, path: &str) -> String {
    if folder.is_empty() {
        path.to_string()
    } else {
        format!("{folder}/{path}")
    }
}

/// Walks the folders below `<library>/models`, handing each one its files: the links in the folder itself and, for a
/// model folder with an import sidecar, the files the import referenced in place (their bytes stay on the volume the
/// user keeps them on). This is the only reader of a model folder's files: [`plinth_runtime::library::folder_files`]
/// decides what a folder holds, the same way the desktop does, and a file whose source is gone is already left out.
///
/// `f` gets the folder's id (its path below `models/`, `/` separators, empty for `models` itself) and every file it
/// lists, each `path` relative to the folder. Nothing below a model folder is walked again: its files are all in that
/// one list, wherever their bytes are kept.
fn walk_folders(dir: &Path, id: &str, depth: u32, f: &mut impl FnMut(&str, &[FolderFile])) {
    let files = folder_files(dir);
    // A folder with a sidecar is one model folder, so the files the import listed under it belong to it as they are.
    let model_folder = import_sidecar(dir).is_some() || native_hub_commit(dir).is_some();
    f(id, &files);
    if model_folder || depth >= 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || !e.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        walk_folders(&e.path(), &join_id(id, &name), depth + 1, f);
    }
}

/// Every model file below `<library>/models` (first part of split models only, `mmproj` files left out): the files in
/// each folder, and the files an import from another volume referenced in place, under the id of the folder that lists
/// them. A source the user moved or deleted is not a model any more and is not listed.
fn collect(root: &Path, out: &mut Vec<LibraryModel>) {
    walk_folders(root, "", 0, &mut |id, files| {
        let dir = root.join(id);
        if native_hub_commit(&dir).is_some() {
            if let Some(manifest) = native_hub_manifest(&dir) {
                let f = manifest.files.iter().find(|f| f.role == plinth_core::manifest::Role::Weights).expect("validated manifest");
                let name = Path::new(&f.path).file_stem().and_then(|s| s.to_str()).unwrap_or(&f.path);
                out.push(model_row(join_id(id, &f.path), name.into(), manifest.files.iter().map(|f| f.size).sum(), 1));
            }
            return;
        }
        // the files of this folder itself; a file of a subfolder is listed under that subfolder's own id
        let here: Vec<&FolderFile> = files.iter().filter(|f| !f.path.contains('/')).collect();
        for file in here.iter().copied() {
            let name = file.path.as_str();
            let lower = name.to_ascii_lowercase();
            // A family's companions are never models of their own (issues #75, #94, #163): a GGUF projector, a
            // `*-MTP.gguf` draft layer, a native pack's `Vision`/`MTP` companion.
            if !(lower.ends_with(".gguf") || lower.ends_with(".basalt") || lower.ends_with(".strata") || lower.ends_with(".ninfer")) || is_projector_file(&lower) || plinth_runtime::gguf_peek::is_companion(&file.absolute) {
                continue;
            }
            let (shards, size) = match shard_of(name) {
                Some((1, count, base)) => {
                    let sum: u64 = here
                        .iter()
                        .filter(|o| shard_of(&o.path).is_some_and(|(_, c, b)| c == count && b == base))
                        .map(|o| o.size)
                        .sum();
                    (count, sum)
                }
                Some(_) => continue, // a later part of a split model
                None => (1, file.size),
            };
            let name = library_display_name(name);
            out.push(model_row(join_id(id, &file.path), name, size, shards));
        }
    });
}

pub(crate) fn library_display_name(name: &str) -> String {
    let stem = name.trim_end_matches(".gguf").trim_end_matches(".GGUF");
    match shard_of(&format!("{stem}.gguf")) {
        Some((_, _, base)) => base.to_string(),
        None => stem.to_string(),
    }
}

fn model_row(id: String, name: String, size_bytes: u64, shards: u32) -> LibraryModel {
    LibraryModel { id, api_name: name.clone(), name, size_bytes, shards, vision: false, mmproj: None,
        mmproj_source: crate::vision::VisionSource::None, multimodal: None, auto_load: Default::default(), profiles: vec![],
        default_profile: None, settings_error: None, loaded: false }
}

/// Fills the saved settings and the vision decision of every listed model.
fn enrich(lib: &Library, models: &mut [LibraryModel]) {
    use crate::modelmeta::{entry_for_rel, read_folder_file, resolve_model_file, MmprojSetting, ModelMeta};
    use crate::types::MmprojChoice;
    use crate::vision::{self, VisionSource};
    let mut folders: std::collections::HashMap<PathBuf, Result<crate::modelmeta::FolderFile, String>> = Default::default();
    for m in models.iter_mut() {
        // The settings of a model are saved in its own folder, and the model's bytes are where the folder lists them: an
        // import from another volume leaves the weights where the user keeps them.
        let (dir, rel) = model_folder(lib, &m.id);
        // the file where it is: one the library holds, or one the folder referenced on the other volume
        let listed = dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
        let path = if listed.is_file() { listed } else { resolve_model(lib, &m.id).unwrap_or(listed) };
        let entry = folders.entry(dir.clone()).or_insert_with_key(|dir| read_folder_file(dir));
        let mut meta = ModelMeta::default();
        match entry {
            Ok(folder) => match entry_for_rel(folder, &dir, &rel) {
                Ok(x) => meta = x,
                Err(e) => m.settings_error = Some(e),
            },
            Err(e) => m.settings_error = Some(e.clone()),
        }
        m.auto_load = meta.auto_load;
        m.profiles = meta.profiles.iter().map(|p| p.name.clone()).collect();
        m.default_profile = meta.selected_default().map(|p| p.name.clone());
        if let Some(a) = meta.selected_default().and_then(|p| p.alias.clone()) {
            m.api_name = a;
        }
        // The projector the launch pairs: the saved choice (a file that is gone stays a choice, see below), or the
        // one beside the model. Only the file names are looked at here; the launch reads the projector's header.
        let chosen = match &meta.mmproj {
            MmprojSetting::File { file } => Some(file.clone()),
            _ => None,
        };
        let resolved = chosen.as_deref().and_then(|f| resolve_model_file(lib, f).ok());
        let choice = match &meta.mmproj {
            MmprojSetting::Off => Some(MmprojChoice::Off),
            MmprojSetting::File { .. } => resolved.clone().map(MmprojChoice::File),
            MmprojSetting::Auto => None,
        };
        let (file, source) = match &meta.mmproj {
            MmprojSetting::Off => (None, VisionSource::Off),
            // the chosen file, or the fact that it is gone: the row still says which file was chosen
            MmprojSetting::File { .. } => (resolved.clone(), VisionSource::Override),
            MmprojSetting::Auto => match vision::auto_mmproj(&path) {
                Some(p) => (Some(p), VisionSource::Folder),
                None => (None, VisionSource::None),
            },
        };
        m.vision = file.is_some();
        // The id the screen names: the file's own id where the listing can give one (an import from another volume
        // keeps the projector beside the weights, outside `<library>/models`, and `model_id_of_file` finds the folder
        // that lists it), or, for a chosen projector that is not here any more, the id it was saved under. Never a
        // `null`: the vision setting used to print "null (file not found)" for both cases (issue #104 item 2).
        m.mmproj = match (&file, &chosen) {
            (Some(p), _) => model_id_of_file(lib, p),
            (None, Some(id)) => Some(id.clone()),
            (None, None) => None,
        };
        m.mmproj_source = source;
        // The multimodal state the card and the library row show: read from the file the launch reads (a
        // header only), with the saved choice applied exactly as the launch applies it (issue #73). A native
        // pack's state comes from its extension, and it never warns about a projector.
        let mut state = vision::multimodal_state(&path, choice.as_ref());
        // A projector that is here came from the repository (the revision's shared file or one chosen by hand), so
        // the repository ships one: the field says so instead of reporting false for a file the list just named.
        // A chosen projector that is not on this PC any more is not "the repository has none" either: the state
        // offers to fetch it (issue #106's two answers, which the screens word apart).
        if file.is_some() {
            state.projector_fetchable = true;
        } else if chosen.as_deref().is_some_and(|id| plinth_core::projector::is_projector(id.rsplit('/').next().unwrap_or(id))) {
            state.projector_fetchable = true;
            state.understands_images = true;
        }
        m.multimodal = Some(state);
    }
}

/// Every GGUF model below `<library>/models` (first part of split models only, no `mmproj` files), with the saved
/// settings and the vision projector each one gets. A model imported from another volume is listed like any other: its
/// folder records where the bytes are kept (see [`plinth_runtime::library::folder_files`]).
pub fn list_library_models(lib: &Library) -> Vec<LibraryModel> {
    let mut out = Vec::new();
    collect(&lib.root().join("models"), &mut out);
    out.sort_by(|a, b| a.id.cmp(&b.id));
    enrich(lib, &mut out);
    out
}

/// Every vision projector (`mmproj*.gguf`) below `<library>/models`, as ids, for choosing one as an override.
pub fn list_projectors(lib: &Library) -> Vec<String> {
    let mut out = Vec::new();
    walk_folders(&lib.root().join("models"), "", 0, &mut |id, files| {
        for file in files.iter().filter(|f| !f.path.contains('/')) {
            if crate::vision::is_mmproj_file(&file.path) {
                out.push(join_id(id, &file.path));
            }
        }
    });
    out.sort();
    out
}

/// The folder a model id's file belongs to, and the file's path inside it: the deepest folder below
/// `<library>/models` that the id names and that exists. An import from another volume names folders that only exist
/// on the other volume, so they are stepped over and the model folder that lists the file is the one that remains.
///
/// The settings of a model are saved here, so they stay with the model's folder even when its bytes are elsewhere.
pub(crate) fn model_folder(lib: &Library, id: &str) -> (PathBuf, String) {
    let root = lib.root().join("models");
    let parts: Vec<&str> = id.split('/').filter(|s| !s.is_empty()).collect();
    for k in (0..=parts.len()).rev() {
        let dir = parts[..k].iter().fold(root.clone(), |p, s| p.join(s));
        if dir.is_dir() {
            return (dir, parts[k..].join("/"));
        }
    }
    (root, id.to_string())
}

/// Refuses an id that could name a path outside `<library>/models`.
fn check_id(id: &str) -> Result<(), ManageError> {
    let bad = ManageError::new(400, Code::InvalidModel, "the model id must be a path inside the library's models folder, as listed by GET /plinth/v1/models");
    if id.is_empty() || id.contains("..") || id.contains(':') || id.starts_with(['/', '\\']) || id.contains('\0') {
        return Err(bad);
    }
    Ok(())
}

fn is_model_name(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf") || e.eq_ignore_ascii_case("basalt") || e.eq_ignore_ascii_case("strata") || e.eq_ignore_ascii_case("ninfer"))
}

/// The file behind an auxiliary library id (a structured DFlash2 drafter pack/sidecar): the same safe resolution as
/// [`resolve_model`] but without the `.gguf`/`.strata`/`.basalt` model-extension gate, because the engine interprets the
/// explicit file. A path outside `<library>/models` or a missing file is refused; nothing is copied, moved or renamed.
pub(crate) fn resolve_library_file(lib: &Library, id: &str) -> Result<PathBuf, ManageError> {
    check_id(id)?;
    let root = lib.root().join("models");
    let (folder, rel) = model_folder(lib, id);
    let path = folder.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    if let (Ok(p), Ok(r)) = (path.canonicalize(), root.canonicalize()) {
        if p.starts_with(&r) && p.is_file() {
            return Ok(path);
        }
    }
    folder_files(&folder)
        .into_iter()
        .find(|f| f.path == rel && f.absolute.is_file())
        .map(|f| f.absolute)
        .ok_or_else(|| ManageError::new(404, Code::ModelNotFound, format!("no model {id:?} in the library")).with("id", id))
}

/// The id a file has in the library: its path below `<library>/models` when it is there, else the id of the model
/// folder that lists it — an import from another volume keeps its bytes where the user keeps them.
pub fn model_id_of_file(lib: &Library, file: &Path) -> Option<String> {
    let root = lib.root().join("models");
    let target = file.canonicalize().ok()?;
    if let Ok(models) = root.canonicalize() {
        if let Ok(rel) = target.strip_prefix(&models) {
            return Some(rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
        }
    }
    let mut found = None;
    walk_folders(&root, "", 0, &mut |id, files| {
        if found.is_some() {
            return;
        }
        if let Some(f) = files.iter().find(|f| f.absolute.canonicalize().is_ok_and(|p| p == target)) {
            found = Some(join_id(id, &f.path));
        }
    });
    found
}

/// The file behind a model id, where its bytes are: the link in the model folder, or the source file an import from
/// another volume referenced in place. Ids with `..`, a drive letter or a leading slash are refused, and a file that is
/// really in the folder must lie below `<library>/models` (links are followed before the check).
pub fn resolve_model(lib: &Library, id: &str) -> Result<PathBuf, ManageError> {
    check_id(id)?;
    let root = lib.root().join("models");
    let rev = id.split('/').take(3).fold(root.clone(), |p, s| p.join(s));
    if native_hub_commit(&rev).is_some() {
        if let Some(rel) = id.splitn(4, '/').nth(3) {
            if native_hub_manifest(&rev).is_some_and(|m| m.files.iter().any(|f| f.role == plinth_core::manifest::Role::Weights && f.path == rel)) {
                let path = rev.join(rel);
                if path.canonicalize().is_ok_and(|p| root.canonicalize().is_ok_and(|r| p.starts_with(&r))) { return Ok(path); }
            }
        }
        return Err(ManageError::new(404, Code::ModelNotFound, format!("no model {id:?} in the library")).with("id", id));
    }
    let (folder, rel) = model_folder(lib, id);
    let path = folder.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    // A file that is really in the folder, as it stands; a link must not carry the models folder anywhere else.
    if is_model_name(&rel) {
        if let (Ok(p), Ok(r)) = (path.canonicalize(), root.canonicalize()) {
            if p.starts_with(&r) && p.is_file() {
                return Ok(path);
            }
        }
    }
    // Else a file the import referenced in place: the model folder lists it, its bytes stayed on the other volume.
    folder_files(&folder)
        .into_iter()
        .find(|f| f.path == rel && is_model_name(&f.path))
        .map(|f| f.absolute)
        .ok_or_else(|| ManageError::new(404, Code::ModelNotFound, format!("no model {id:?} in the library")).with("id", id))
}

// ---------------------------------------------------------------------------------------------
// the implementation on an EngineHost

/// Builds the adapter for an engine. The desktop gives its own (with its settings and downloader).
pub type AdapterFactory = Arc<dyn Fn(EngineId) -> crate::Result<Arc<dyn EngineAdapter>> + Send + Sync>;

/// Every engine, built from the library alone (what the CLI's served gateway may load): llama.cpp with the
/// runtime downloader, the three Strata-family adapters with their downloader attached. Nothing here installs or
/// converts anything at load time: a build that is not installed is refused by the plan, and derived files that are
/// not ready are refused by the Host (see [`EngineHost::switch_to_ready`](crate::host::EngineHost::switch_to_ready)).
/// The desktop attaches its own factory instead, with its scan folders and settings (`real/engine.rs`).
pub fn library_factory(lib: Library) -> AdapterFactory {
    Arc::new(move |id| {
        let dl = crate::download::RuntimeDownloader::for_engine_assets(lib.root())?;
        let dl: Arc<dyn crate::download::Downloader> = Arc::new(dl);
        Ok(match id {
            EngineId::LlamaCpp => Arc::new(crate::llama_cpp::LlamaCppAdapter::new(lib.clone(), dl)) as Arc<dyn EngineAdapter>,
            EngineId::Ninfer => Arc::new(crate::ninfer::NinferAdapter::new(lib.clone())) as Arc<dyn EngineAdapter>,
            EngineId::Strata => Arc::new(crate::strata::StrataAdapter::new(lib.clone()).with_downloader(dl)) as Arc<dyn EngineAdapter>,
            EngineId::Polystrata => Arc::new(crate::polystrata::PolyStrataAdapter::new(lib.clone()).with_downloader(dl)) as Arc<dyn EngineAdapter>,
            EngineId::Basalt => Arc::new(crate::basalt::BasaltAdapter::new(lib.clone()).with_downloader(dl)) as Arc<dyn EngineAdapter>,
            EngineId::Kvmem => Arc::new(crate::kvmem::KvmemAdapter::new(lib.clone())) as Arc<dyn EngineAdapter>,
        })
    })
}

/// [`library_factory`], kept for callers and tests that named the llama.cpp-only factory. It builds every engine now.
pub fn llama_cpp_factory(lib: Library) -> AdapterFactory {
    library_factory(lib)
}

#[derive(Debug, Clone)]
pub(crate) enum LoadState {
    Idle,
    Loading { model: String, since: Instant },
    Ready { model: String },
    Failed { model: String, error: String },
}

/// Everything the manager shares with the tasks it starts (a load that goes on after the request that asked for
/// it has given up, the idle timer, a speed test).
pub(crate) struct Inner {
    pub(crate) host: Weak<EngineHost>,
    pub(crate) library: Library,
    pub(crate) factory: AdapterFactory,
    pub(crate) state: Mutex<LoadState>,
    /// The auto-load in progress, if any: later requests for the same model wait on it.
    pub(crate) flight: Mutex<Option<crate::autoload::Flight>>,
    pub(crate) auto_cfg: std::sync::RwLock<crate::autoload::AutoLoadConfig>,
    /// The library listing, kept for a moment so a busy gateway does not walk the disk for every request.
    pub(crate) catalog: Mutex<Option<(Instant, Arc<Vec<LibraryModel>>)>>,
    /// How long one "minute" of the idle setting is and how often the idle timer looks (tests make both short).
    pub(crate) idle_minute_ms: std::sync::atomic::AtomicU64,
    pub(crate) idle_tick_ms: std::sync::atomic::AtomicU64,
    pub(crate) bench: crate::bench::BenchState,
    /// Hardware to judge fit against instead of probing this PC (tests).
    pub(crate) hw_override: Mutex<Option<HardwareFacts>>,
    /// Test-only CPU label for the standard benchmark. `Some(label)` supplies a deterministic
    /// public name (`Some(None)` simulates a host with no usable CPU metadata); `None` probes the host.
    #[cfg(test)]
    pub(crate) cpu_label_override: Mutex<Option<Option<String>>>,
}

pub struct HostManager {
    pub(crate) inner: Arc<Inner>,
}

impl HostManager {
    /// Makes `host`'s gateway answer the management routes, auto-load requests for models that allow it and start
    /// the idle timer. Holds only a weak reference, so the host can still be dropped. Must be called inside a
    /// Tokio runtime.
    pub fn attach(host: &Arc<EngineHost>, factory: AdapterFactory) -> Arc<Self> {
        let cfg = crate::autoload::AutoLoadConfig::load(&host.library);
        let inner = Arc::new(Inner {
            host: Arc::downgrade(host),
            library: host.library.clone(),
            factory,
            state: Mutex::new(LoadState::Idle),
            flight: Mutex::new(None),
            auto_cfg: std::sync::RwLock::new(cfg),
            catalog: Mutex::new(None),
            idle_minute_ms: std::sync::atomic::AtomicU64::new(60_000),
            idle_tick_ms: std::sync::atomic::AtomicU64::new(15_000),
            bench: crate::bench::BenchState::default(),
            hw_override: Mutex::new(None),
            #[cfg(test)]
            cpu_label_override: Mutex::new(None),
        });
        let m = Arc::new(Self { inner });
        host.gateway.set_management(Some(m.clone()));
        crate::autoload::spawn_idle_timer(&m.inner);
        m
    }

    /// `attach` with the from-the-library factory (every engine).
    pub fn attach_llama_cpp(host: &Arc<EngineHost>) -> Arc<Self> {
        Self::attach(host, library_factory(host.library.clone()))
    }

    /// [`attach_llama_cpp`](Self::attach_llama_cpp) under the name that says what it builds now.
    pub fn attach_library(host: &Arc<EngineHost>) -> Arc<Self> {
        Self::attach_llama_cpp(host)
    }

    /// Makes the idle timer look every `tick` and count one "minute" of the setting as `minute`. For tests.
    #[doc(hidden)]
    pub fn set_idle_timing(&self, tick: Duration, minute: Duration) {
        use std::sync::atomic::Ordering::Relaxed;
        self.inner.idle_tick_ms.store(tick.as_millis() as u64, Relaxed);
        self.inner.idle_minute_ms.store(minute.as_millis() as u64, Relaxed);
    }

    /// Judge fit against these facts instead of probing the PC. For tests.
    #[doc(hidden)]
    pub fn set_hardware_override(&self, hw: Option<HardwareFacts>) {
        *self.inner.hw_override.lock().unwrap() = hw;
    }

    /// The auto-load settings in force.
    pub fn auto_load_config(&self) -> crate::autoload::AutoLoadConfig {
        self.inner.auto_cfg.read().unwrap().clone()
    }

    /// Changes and saves the auto-load settings (`<library>/autoload.json`).
    pub fn set_auto_load_config(&self, cfg: crate::autoload::AutoLoadConfig) -> Result<(), ManageError> {
        cfg.validate().map_err(|m| ManageError::new(422, Code::InvalidAutoloadSettings, m))?;
        cfg.save(&self.inner.library).map_err(|m| ManageError::new(500, Code::SettingsNotSaved, m))?;
        *self.inner.auto_cfg.write().unwrap() = cfg;
        Ok(())
    }
}

pub(crate) fn plain(e: &Error) -> String {
    e.to_string()
}

/// The HTTP status a refusal code is answered with.
pub(crate) fn refusal_status(code: Code) -> u16 {
    match code {
        Code::AnotherModelRunning | Code::AnotherModelLoading | Code::NeedsPreparation | Code::SwitchBusy | Code::StopFailed => 409,
        Code::EstimateUnavailable => 422,
        _ => 503,
    }
}

/// A start error as the management API's refusal: a [`Error::Refused`] keeps its own code, parameters and status;
/// anything else is `status` with `code` and the error's text.
pub(crate) fn manage_error(e: &Error, status: u16, code: Code) -> ManageError {
    match e {
        Error::Refused { code, message, params } => {
            let mut m = ManageError::new(refusal_status(*code), *code, message.clone());
            m.params = params.clone();
            m
        }
        other => ManageError::new(status, code, plain(other)),
    }
}

impl Inner {
    #[cfg(test)]
    pub(crate) fn set_cpu_label_for_test(&self, label: Option<String>) {
        *self.cpu_label_override.lock().unwrap() = Some(label);
    }

    /// The library listing, at most a few seconds old; `loaded` is always current.
    pub(crate) async fn models(self: &Arc<Self>) -> Arc<Vec<LibraryModel>> {
        let cached = {
            let c = self.catalog.lock().unwrap();
            c.as_ref().filter(|(t, _)| t.elapsed() < Duration::from_secs(3)).map(|(_, v)| v.clone())
        };
        let list = match cached {
            Some(l) => l,
            None => {
                let lib = self.library.clone();
                let l = Arc::new(tokio::task::spawn_blocking(move || list_library_models(&lib)).await.unwrap_or_default());
                *self.catalog.lock().unwrap() = Some((Instant::now(), l.clone()));
                l
            }
        };
        let running = self.host.upgrade().and_then(|h| h.running());
        let mut out = (*list).clone();
        if let Some(r) = running {
            for m in out.iter_mut() {
                // the file where it is kept, not only where the folder would put it: an import from another volume is running
                // from the volume the user keeps it on
                let listed = self.library.root().join("models").join(m.id.replace('/', std::path::MAIN_SEPARATOR_STR));
                m.loaded = same_file(&listed, &r.model_path) || resolve_model(&self.library, &m.id).is_ok_and(|p| same_file(&p, &r.model_path));
            }
        }
        Arc::new(out)
    }

    /// The PC's hardware facts now (a fresh probe, off the async threads).
    pub(crate) async fn hardware(&self) -> HardwareFacts {
        let o = self.hw_override.lock().unwrap().clone();
        match o {
            Some(h) => h,
            None => tokio::task::spawn_blocking(HardwareFacts::probe_basic).await.unwrap_or_default(),
        }
    }

    /// Forget the kept listing (a setting changed).
    pub(crate) fn forget_catalog(&self) {
        *self.catalog.lock().unwrap() = None;
    }
}

/// The same file, whatever the spelling of the two paths.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

// ---------------------------------------------------------------------------------------------
// the launcher the registry's start route asks (docs/instances-v1.md sections 2.3 and 4.6)

impl crate::instances::InstanceLauncher for HostManager {
    fn prepare<'a>(&'a self, definition: &'a crate::instances::Instance) -> crate::instances::LaunchFut<'a, Result<crate::instances::InstanceLaunch, ManageError>> {
        let inner = self.inner.clone();
        let definition = definition.clone();
        let alias = definition.alias.clone();
        Box::pin(async move {
            // A model header, a plan and a preparation are file work (a conversion can take an hour):
            // never on the async runtime the gateway answers requests on.
            tokio::task::spawn_blocking(move || prepare_launch(&inner, &definition))
                .await
                .map_err(|e| ManageError::new(500, Code::Internal, format!("the launch of instance {alias:?} could not be prepared: {e}")))?
        })
    }
}

/// A stored definition can name a Strata pack even on builds without a Strata instance
/// adapter. Resolve its contents for migration and review without enabling the adapter.
pub(crate) fn instance_draft_files(
    lib: &Library,
    engine: EngineId,
    id: &str,
) -> Result<(PathBuf, Vec<PathBuf>), String> {
    match engine {
        EngineId::Strata => {
            let path = crate::modelmeta::resolve_draft_file(lib, id)?;
            Ok((path.clone(), vec![path]))
        }
        EngineId::LlamaCpp => {
            let path = crate::modelmeta::resolve_model_file(lib, id)?;
            let files = crate::types::ModelFiles::from_gguf(&path).map_err(|e| e.to_string())?;
            Ok((path, files.shards))
        }
        _ => Err(format!("{} does not read a structured drafter", engine.as_str())),
    }
}

/// Holds a reused instance's structured drafter to the exact file(s) and content SHA-256 its approved definition
/// recorded. A same-size replacement, an in-place edit, a missing part or a different pack is refused with
/// `plan_input_changed` before anything is planned or started; nothing is downloaded, converted or moved.
fn verify_instance_draft_files(
    paths: &[PathBuf],
    approved: &[crate::instances::DraftFileRef],
    alias: &str,
) -> Result<(), ManageError> {
    let lost = || ManageError::new(
        409,
        Code::PlanInputChanged,
        format!("the structured drafter of instance {alias:?} is not the file its approved definition recorded; nothing was started. Plan or update the instance again."),
    ).with("model", alias.to_string());
    if paths.len() != approved.len() {
        return Err(lost());
    }
    for (p, want) in paths.iter().zip(approved.iter()) {
        let same_path = p.to_string_lossy() == want.path
            || p.canonicalize().ok().zip(Path::new(&want.path).canonicalize().ok()).is_some_and(|(a, b)| a == b);
        if !same_path {
            return Err(lost());
        }
        let meta = std::fs::metadata(p).map_err(|_| lost())?;
        if !meta.is_file() || meta.len() != want.size_bytes {
            return Err(lost());
        }
        let (sha, n) = plinth_core::hash::sha256_file(p).map_err(|_| lost())?;
        if n != want.size_bytes || !sha.eq_ignore_ascii_case(&want.sha256) {
            return Err(lost());
        }
    }
    Ok(())
}

/// The start review of one explicit drafter reference. Explicit Off never reads a drafter (the
/// file may be gone without blocking that start). Otherwise a missing or unavailable explicit
/// drafter is refused with `draft_not_found` and a sentence naming the instance, the drafter and
/// the missing file; a reference retained unbound by migration is refused with
/// `plan_input_changed` even if the file has appeared, because no exact content was approved
/// yet. A bound reference is held to its recorded file(s) and full SHA-256. Nothing is downloaded,
/// created, converted, renamed or moved here.
fn review_instance_draft(
    lib: &Library,
    engine: EngineId,
    id: &str,
    unbound: bool,
    drafting: Option<crate::types::Drafting>,
    approved: &[crate::instances::DraftFileRef],
    alias: &str,
) -> Result<Option<PathBuf>, ManageError> {
    if drafting == Some(crate::types::Drafting::Off)
        || !matches!(engine, EngineId::LlamaCpp | EngineId::Strata)
    {
        return Ok(None);
    }
    let (path, paths) = match instance_draft_files(lib, engine, id) {
        Ok(files) => files,
        Err(e) => {
            return Err(ManageError::new(
                404,
                Code::DraftNotFound,
                format!("the explicit drafter {id:?} of instance {alias:?} is missing or unavailable: {}. The reference is kept on the instance; restore the file and bind the instance to its exact content again before starting; nothing was started.", e),
            )
            .with("model", alias.to_string())
            .with("file", id.to_string()));
        }
    };
    if unbound {
        return Err(ManageError::new(
            409,
            Code::PlanInputChanged,
            format!("the explicit drafter {id:?} of instance {alias:?} was kept without an exact content binding when the instance was migrated; the file is present now, but Plinth will not use an unbound drafter. Bind the instance again with the current file hash before starting; nothing was started."),
        )
        .with("model", alias.to_string())
        .with("file", id.to_string()));
    }
    verify_instance_draft_files(&paths, approved, alias)?;
    Ok(Some(path))
}

/// Whether a saved instance of `engine` can be started through the instance registry in this
/// release. Keep this in step with the engine match in [`prepare_launch`]: engines without a
/// launch bridge still start directly from the workbench, but a normal start must not be
/// adopted by a saved definition that cannot launch.
pub fn instance_launch_supported(engine: EngineId) -> bool {
    matches!(engine, EngineId::LlamaCpp | EngineId::Polystrata | EngineId::Basalt)
}

fn unsupported_instance_engine(engine: EngineId) -> ManageError {
    ManageError::new(400, Code::InstanceEngineUnavailable,
        format!("{} cannot start from a saved instance in this release. Start the model from Studio instead; the saved instance is unchanged.", engine.label()))
        .with("engine", engine.as_str())
}

/// Turns one definition into a launch, from the files as they are now: the model the record's
/// `model.library_id` names, the adapter for its engine, this PC's hardware, and the model's own
/// locks. A record that cannot be prepared is refused before any child process exists.
///
/// Which file the engine is given is decided by section 1.3's identity, never by the id alone: the
/// content store's blob for the recorded `model.sha256`, else the library file checked against the
/// digest record, else one hashing pass. A file whose content is not the recorded hash is the
/// structural block `instance_model_mismatch` and is answered here, before any child process.
///
/// The registry's runner speaks the engine contract. The existing llama.cpp, PolyStrata and Basalt
/// adapters have bridges; an instance of another engine is refused with
/// `instance_engine_unavailable` rather than started through a second, older path.
fn prepare_launch(inner: &Inner, def: &crate::instances::Instance) -> Result<crate::instances::InstanceLaunch, ManageError> {
    let engine_id = def.engine.id;
    // What the record selects, resolved against the builds installed now: a pinned build is used
    // exactly, and a pinned build that is gone is refused here rather than replaced by the active
    // one; a `follow_active` record takes the active build (first installed). The same resolution
    // answers `instance show`/`instance list`, so what a person reads is what starts.
    let selected_build = def.resolve_engine(&inner.library)?.build;
    let path = crate::instances::model::resolve(&inner.library, &def.model, &NoProgress)?.path;
    let mut options = instance_options(def)?;
    // Pin the launch to the build the selection resolved: the adapter must not pick another one
    // (its own order is active-first, which is not the same as an explicit pin that is old).
    options.build = Some(selected_build);
    // The model's own vision setting is a choice about this model, not about one launch: an instance of it uses the
    // projector chosen by hand or images turned off, exactly as `plinth run` and the app do. Automatic stays automatic
    // (a projector beside the model, else the revision's shared one).
    options.mmproj = crate::modelmeta::vision_choice(&inner.library, &def.model.library_id)?;
    let adapter = (inner.factory)(engine_id).map_err(|e| ManageError::new(400, Code::EngineUnavailable, plain(&e)))?;
    if let Some(id) = def.launch.draft_model.as_deref() {
        if let Some(path) = review_instance_draft(
            &inner.library,
            engine_id,
            id,
            def.launch.draft_unbound,
            options.tuning.drafting,
            &def.launch.draft_files,
            &def.alias,
        )? {
            if !adapter.side_inputs().draft {
                return Err(ManageError::new(400, Code::EngineUnavailable,
                    "this instance adapter cannot use the selected drafter; nothing was started"));
            }
            options.draft_model = Some(path);
        }
    }
    let hw = match inner.hw_override.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        Some(hw) => hw,
        None => HardwareFacts::probe_basic(),
    };
    let (model, inputs) = ResolvedInputs::open(&path, &options, adapter.side_inputs()).map_err(|e| manage_error(&e, 400, Code::InstanceInvalid))?;
    // The model's occupancy locks, as every start takes them: the launch keeps them until it stops.
    let locks = crate::mtp::lock_paths(&inputs.lock_paths()).map_err(|e| manage_error(&e, 409, Code::InstanceInvalid))?;
    let plan = adapter.plan_for_hardware(&model, &options, &hw).map_err(|e| manage_error(&e, 400, Code::InstanceInvalid))?;
    let plan = adapter.resolve_inputs(plan, &NoProgress).map_err(|e| manage_error(&e, 400, Code::InstanceInvalid))?;
    let prepared = adapter.prepare(&plan, &NoProgress).map_err(|e| manage_error(&e, 400, Code::InstanceInvalid))?;
    // Basalt's ordinary adapter already checked this plan's approved inputs. Only its serving
    // Python remains to bind here; a schema-1 instance is not given a synthetic schema-2 approval.
    let prepared = if engine_id == EngineId::Basalt {
        crate::basalt::bridge::bind_prepared(prepared).map_err(|e| manage_error(&e, 400, Code::InstanceInvalid))?
    } else {
        prepared
    };
    let build = prepared.build.clone();
    let engine: Arc<dyn crate::contract::Engine> = match engine_id {
        // The registry's probe runner belongs to the start path: a record that names its cards itself is only honoured
        // when this build's own device answer is known, and asking for it is the one thing the contract lets a build's
        // program do. A build that cannot answer stays an unknown and the start proceeds.
        EngineId::LlamaCpp => Arc::new(crate::llama_cpp::bridge::LlamaCppEngine::for_build_shared(
            adapter.clone(),
            &build,
            Some(Arc::new(crate::contract::runner::ProcessProbeRunner::new())),
        )),
        EngineId::Polystrata => Arc::new(crate::polystrata::bridge::PolystrataEngine::for_build_shared(
            adapter.clone(),
            &build,
        )),
        EngineId::Basalt => Arc::new(crate::basalt::bridge::BasaltEngine::for_build_shared(
            adapter.clone(),
            &build,
        )),
        other => return Err(unsupported_instance_engine(other)),
    };
    let preset = adapter
        .presets()
        .into_iter()
        .find(|p| p.id == def.launch.preset)
        .unwrap_or(crate::types::Preset { id: def.launch.preset, label: def.launch.preset.as_str().to_string(), summary: String::new() });
    // What the registry's runner launches is the port-free value (section 4.1 of the contract): the
    // port is the launch's argument, never a field of the prepared plan.
    let prepared = crate::contract::Prepared {
        build: crate::contract::EngineBuild::of(&build),
        model: if engine_id == EngineId::Basalt {
            crate::basalt::bridge::model_ref(&prepared.model)
        } else {
            crate::llama_cpp::bridge::model_ref(&prepared.model)
        },
        options: prepared.options.clone(),
        artifacts: prepared.artifacts.clone(),
        fingerprint: prepared.fingerprint.clone(),
    };
    Ok(crate::instances::InstanceLaunch {
        engine,
        prepared,
        preset,
        hw,
        locks,
        ready_timeout: Some(Duration::from_secs(crate::instances::launch::DEFAULT_READY_TIMEOUT_SECS)),
        poll_interval: None,
        content: None,
    })
}

/// The launch options an instance record describes: the same values a saved profile carries
/// (`modelmeta::LaunchProfile`), so an instance starts what its file says and nothing else. The
/// fixed fields win over the raw `tuning` object, because they are the same settings written out.
pub(crate) fn instance_options(def: &crate::instances::Instance) -> Result<LaunchOptions, ManageError> {
    let invalid = |detail: String| ManageError::new(400, Code::InstanceInvalid, detail).with("alias", def.alias.clone());
    let mut o = LaunchOptions::default();
    // Section 6.2: `model_alias` is what 0.1.7 put in the endpoint's alias, so an instance without
    // one is known by its own name to the engine and to the request that reaches it.
    o.alias = Some(def.model_alias.clone().unwrap_or_else(|| def.alias.clone()));
    o.context = def.launch.context;
    o.gpu_layers = def.launch.gpu_layers;
    o.n_cpu_moe = def.launch.n_cpu_moe;
    o.embedding = def.launch.embedding;
    o.mtp = def.launch.mtp;
    o.extra_args = def.launch.extra_args.clone();
    let mut tuning: crate::types::Tuning = match &def.launch.tuning {
        Some(v) if !v.is_null() => serde_json::from_value(v.clone()).map_err(|e| invalid(format!("launch.tuning is not valid for this version: {e}")))?,
        _ => crate::types::Tuning::default(),
    };
    if let Some(c) = def.launch.cache_type {
        tuning.cache_type = Some(c);
    }
    if let Some(f) = def.launch.flash_attn {
        tuning.flash_attn = Some(f);
    }
    if let Some(b) = def.launch.batch_size {
        tuning.batch = Some(b);
    }
    if let Some(t) = def.launch.threads {
        tuning.threads = Some(t);
    }
    let devices: crate::hardware::Devices = def.launch.devices.parse().map_err(|e: String| invalid(format!("launch.devices {e}")))?;
    tuning.devices = Some(devices);
    o.tuning = tuning;
    Ok(o)
}

/// The monitor, `/v1` and the speed test read the loaded model through `EngineHost::running`; an instance
/// the desktop started lives in the registry instead, so describe it in the same shape. The model path is
/// resolved with the same strict content identity a start enforces (`instances::model::resolve`).
pub fn run_info_for_instance(
    library: &crate::library::Library,
    def: &crate::instances::Instance,
    port: u16,
) -> Result<crate::host::RunInfo, ManageError> {
    let selected = def.resolve_engine(library)?.build;
    let mut options = instance_options(def)?;
    options.build = Some(selected.clone());
    // The adopted publication overlays the prepared launch's own recorded choice below; never
    // reconstruct the running engine's vision state from a possibly newer saved setting.
    let ident = crate::instances::model::resolve(library, &def.model, &NoProgress)?;
    Ok(crate::host::RunInfo {
        engine: def.engine.id,
        build: selected,
        commit: def.engine.commit.clone(),
        model_name: def.alias.clone(),
        model_path: ident.path,
        model_library_id: Some(def.model.library_id.clone()),
        options,
        preset: def.launch.preset,
        hardware: HardwareFacts::probe_basic(),
        origin: crate::host::LoadOrigin::Manual,
        port,
        alias: def.alias.clone(),
        instance: def.alias.clone(),
        ready_ms: crate::metrics::now_ms(),
        generation: 0,
    })
}

impl Management for HostManager {
    fn list_models(&self) -> BoxFut<'_, Result<Vec<LibraryModel>, ManageError>> {
        Box::pin(async move {
            // a listing for a person is always fresh
            self.inner.forget_catalog();
            Ok((*self.inner.models().await).clone())
        })
    }

    fn load(&self, req: LoadRequest) -> BoxFut<'_, Result<LoadOutcome, ManageError>> {
        let me = self.inner.clone();
        Box::pin(async move {
            let host = me.host.upgrade().ok_or_else(|| ManageError::new(503, Code::Unavailable, "Plinth is shutting down"))?;
            // the saved launch of this model (a profile and the vision setting), then what the request says on top
            let mut launch = crate::modelmeta::resolve_launch(&me.library, &req.model, req.profile.as_deref(), false)?;
            if let Some(e) = req.engine.as_deref() {
                launch.engine = e.parse().map_err(|e: String| ManageError::new(400, Code::InvalidEngine, e))?;
            }
            if let Some(id) = EngineId::for_native_pack(&launch.model_path).filter(|id| *id != launch.engine) {
                return Err(ManageError::new(400, Code::InvalidEngine, format!("This native pack requires {}.", id.label())));
            }
            if let Some(build) = &req.build {
                if build.engine != launch.engine {
                    return Err(ManageError::new(400, Code::InvalidRequest, format!("build engine {} does not match {}", build.engine.as_str(), launch.engine.as_str())));
                }
                if build.version.trim().is_empty() {
                    return Err(ManageError::new(400, Code::InvalidRequest, "build version must not be empty"));
                }
                if crate::engine_build::selected_build(&me.library, launch.engine, Some(build)).is_none() {
                    return Err(ManageError::new(400, Code::NoBuild, format!("the selected {} build {} is not installed", launch.engine.label(), build.dir_name())).with("engine", launch.engine.as_str()));
                }
                launch.options.build = Some(build.clone());
            } else {
                match crate::engine_build::default_build_choice(&me.library, launch.engine) {
                    crate::engine_build::DefaultBuildChoice::Pinned(build) => launch.options.build = Some(build),
                    crate::engine_build::DefaultBuildChoice::MissingActive => {
                        return Err(ManageError::new(400, Code::NoBuild, format!("the active {} build named by active.json is not installed", launch.engine.label())).with("engine", launch.engine.as_str()));
                    }
                    crate::engine_build::DefaultBuildChoice::Unpinned => {}
                }
            }
            if let Some(p) = req.preset.as_deref() {
                launch.preset = p.parse().map_err(|e: String| ManageError::new(400, Code::InvalidPreset, e))?;
            }
            if req.context.is_some() {
                launch.options.context = req.context;
            }
            if req.alias.is_some() {
                launch.options.alias = req.alias.clone();
            }
            let adapter = (me.factory)(launch.engine).map_err(|e| ManageError::new(400, Code::EngineUnavailable, plain(&e)))?;
            // what this engine reads besides the model's weights: the record is resolved for it, so nothing it ignores is locked
            let side = adapter.side_inputs();
            // The saved draft model is looked up only for an engine that reads one: a profile that names a draft for llama.cpp can be
            // started with Strata, and a draft that was removed since the profile was saved must not refuse that start.
            // the saved draft, or the MTP draft layer beside the model when drafting is Auto (issue #163); Off reads none
            launch.options.draft_model = crate::modelmeta::resolve_draft_with(
                &me.library, launch.draft.as_deref(), side, &launch.model_path, launch.options.tuning.drafting,
            )?;
            if launch.options.tuning.drafting == Some(crate::types::Drafting::Off) {
                launch.options.mtp = false;
            }
            if me.flight.lock().unwrap().is_some() {
                return Err(ManageError::new(409, Code::AlreadyLoading, "a model is being loaded for a request; wait for it or stop it first").with("model", ""));
            }
            {
                let mut st = me.state.lock().unwrap();
                if let LoadState::Loading { model, .. } = &*st {
                    return Err(ManageError::new(409, Code::AlreadyLoading, format!("{model} is still loading; wait for it or stop it first")).with("model", model.to_string()));
                }
                *st = LoadState::Loading { model: req.model.clone(), since: Instant::now() };
            }
            let state_me = me.clone();
            let model_id = req.model.clone();
            let ResolvedParts { path, preset, opts } = ResolvedParts { path: launch.model_path, preset: launch.preset, opts: launch.options };
            let task = tokio::spawn(async move {
                let result: Result<(Option<String>, Vec<String>), ManageError> = async {
                    let load_failed = |e: String| ManageError::new(500, Code::LoadFailed, e);
                    let (hw, model, estimates) = {
                        let p = path.clone();
                        let o = opts.clone();
                        let hw = tokio::task::spawn_blocking(HardwareFacts::probe_basic).await.map_err(|e| load_failed(e.to_string()))?;
                        // the launch's files (the model, its projector or the decision that there is none, the draft model) are resolved
                        // once here; the Host locks and checks the same files before it starts anything
                        let (model, estimates) = tokio::task::spawn_blocking(move || ResolvedInputs::open(&p, &o, side)).await.map_err(|e| load_failed(e.to_string()))?.map_err(|e| load_failed(plain(&e)))?;
                        (hw, model, estimates)
                    };
                    // a refusal (the engine's RAM floor, another model, unprepared files) keeps its own code; nothing is installed or converted for a request
                    let rep = host
                        .switch_to_ready(adapter, &model, &opts, preset, &hw, &StartOptions::configured(), &NoProgress, crate::host::LoadOrigin::Manual, Some(&estimates))
                        .await
                        .map_err(|e| manage_error(&e, 500, Code::LoadFailed))?;
                    Ok((Some(rep.spec.endpoint.alias.clone()), rep.notes))
                }
                .await;
                let mut st = state_me.state.lock().unwrap();
                match &result {
                    Ok(_) => *st = LoadState::Ready { model: model_id.clone() },
                    Err(e) => *st = LoadState::Failed { model: model_id.clone(), error: e.message.clone() },
                }
                result
            });
            if !req.wait {
                return Ok(LoadOutcome { model: req.model, accepted: true, ready: false, state: "loading", alias: None, notes: vec![] });
            }
            match task.await {
                Ok(Ok((alias, notes))) => Ok(LoadOutcome { model: req.model, accepted: true, ready: true, state: "ready", alias, notes }),
                Ok(Err(e)) => Err(e),
                Err(e) => Err(ManageError::new(500, Code::Internal, e.to_string())),
            }
        })
    }

    fn stop(&self) -> BoxFut<'_, Result<(), ManageError>> {
        Box::pin(async move {
            let host = self.inner.host.upgrade().ok_or_else(|| ManageError::new(503, Code::Unavailable, "Plinth is shutting down"))?;
            let had_adopted = host.adopted_run().is_some();
            match host.stop().await {
                Ok(_) | Err(Error::NotRunning) if had_adopted => {
                    *self.inner.state.lock().unwrap() = LoadState::Idle;
                    Ok(())
                }
                Ok(_) => {
                    *self.inner.state.lock().unwrap() = LoadState::Idle;
                    Ok(())
                }
                Err(Error::NotRunning) => Err(ManageError::new(409, Code::NotRunning, "no model is running")),
                Err(e) => Err(ManageError::new(500, Code::StopFailed, plain(&e))),
            }
        })
    }

    fn load_state(&self) -> Value {
        let mut v = match &*self.inner.state.lock().unwrap() {
            LoadState::Idle => json!({"state": "idle"}),
            LoadState::Loading { model, since } => json!({"state": "loading", "model": model, "elapsed_ms": since.elapsed().as_millis() as u64}),
            LoadState::Ready { model } => json!({"state": "ready", "model": model}),
            LoadState::Failed { model, error } => json!({"state": "failed", "model": model, "error": error}),
        };
        if let Some(r) = self.inner.host.upgrade().and_then(|h| h.running()) {
            v["origin"] = json!(r.origin);
        }
        v
    }

    fn auto_load(&self, ask: crate::autoload::AutoLoadAsk) -> BoxFut<'_, crate::autoload::AutoLoadAnswer> {
        let me = self.inner.clone();
        Box::pin(async move { crate::autoload::auto_load(&me, ask).await })
    }

    fn api_models(&self, remote: bool, management_auth: bool) -> BoxFut<'_, Vec<crate::autoload::ApiModel>> {
        let me = self.inner.clone();
        Box::pin(async move { crate::autoload::api_models(&me, remote, management_auth).await })
    }

    fn request_load_in_progress(&self) -> Option<String> {
        self.inner.flight.lock().unwrap().as_ref().map(|f| f.name.clone())
    }

    fn handle<'a>(&'a self, method: &'a str, sub: &'a str, query: &'a str, body: Option<Value>) -> BoxFut<'a, Option<Result<(u16, Value), ManageError>>> {
        let me = self.inner.clone();
        Box::pin(async move { crate::routes::handle(&me, method, sub, query, body).await })
    }
}

struct ResolvedParts {
    path: PathBuf,
    preset: PresetId,
    opts: LaunchOptions,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vision::VisionSource;

    /// A GGUF header a launch can read (the projector pairing and the card's state look at it).
    fn header(architecture: &str) -> Vec<u8> {
        crate::gguf::testutil::Builder::new().str("general.architecture", architecture).tensor("t").build()
    }

    fn lib_with(files: &[(&str, usize)]) -> (tempfile::TempDir, Library) {
        let d = tempfile::tempdir().unwrap();
        for (p, n) in files {
            let f = d.path().join("models").join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, vec![0u8; *n]).unwrap();
        }
        let lib = Library::new(d.path());
        (d, lib)
    }

    #[test]
    fn library_listing_groups_split_models_and_skips_projectors() {
        let (_d, lib) = lib_with(&[
            ("unsloth/a-GGUF/main/a-Q4_K_M.gguf", 100),
            ("o/big/main/big-00001-of-00002.gguf", 1000),
            ("o/big/main/big-00002-of-00002.gguf", 500),
            ("o/vis/main/mmproj-vis.gguf", 5),
            ("o/vis/main/vis-Q8_0.gguf", 7),
            ("o/readme.txt", 3),
        ]);
        let l = list_library_models(&lib);
        let ids: Vec<_> = l.iter().map(|m| (m.id.as_str(), m.size_bytes, m.shards)).collect();
        assert_eq!(ids, [("o/big/main/big-00001-of-00002.gguf", 1500, 2), ("o/vis/main/vis-Q8_0.gguf", 7, 1), ("unsloth/a-GGUF/main/a-Q4_K_M.gguf", 100, 1)]);
        assert_eq!(l[2].name, "a-Q4_K_M");
    }

    #[test]
    fn library_listing_keeps_the_ninfer_pack_and_skips_ngram_override_tables() {
        let (_d, lib) = lib_with(&[
            ("local/demo/imported/demo.ninfer", 1000),
            ("local/demo/imported/demo.ngram-q8.ninfer", 200),
            ("local/only-table/imported/demo.ngram-q8.ninfer", 200),
        ]);
        let l = list_library_models(&lib);
        let ids: Vec<(&str, u64)> = l.iter().map(|m| (m.id.as_str(), m.size_bytes)).collect();
        assert_eq!(ids, [("local/demo/imported/demo.ninfer", 1000)], "the table override is not a runnable model");
    }

    #[test]
    fn model_ids_cannot_leave_the_models_folder() {
        let (d, lib) = lib_with(&[("o/m/m.gguf", 1)]);
        std::fs::write(d.path().join("secret.gguf"), b"x").unwrap();
        assert!(resolve_model(&lib, "o/m/m.gguf").is_ok());
        for bad in ["../secret.gguf", "o/../../secret.gguf", "C:/Windows/x.gguf", "/etc/x.gguf", "\\\\host\\share\\x.gguf", "", "o/m/missing.gguf", "o/m", "o/m/m.gguf\0"] {
            assert!(resolve_model(&lib, bad).is_err(), "{bad:?}");
        }
        std::fs::write(d.path().join("models/o/m/notes.txt"), b"x").unwrap();
        assert_eq!(resolve_model(&lib, "o/m/notes.txt").unwrap_err().status, 404, "only .gguf files");
    }

    #[test]
    fn shard_names() {
        assert_eq!(shard_of("big-00001-of-00002.gguf"), Some((1, 2, "big")));
        assert_eq!(shard_of("a-Q4_K_M.gguf"), None);
        assert_eq!(shard_of("x-1-of-2.gguf"), None);
    }

    /// A model folder the way an import from another volume leaves it: no weight file at all, the manifest and the sidecar
    /// in the folder, and the files where the user keeps them (`plinth_runtime::library::folder_files` reads it this way).
    fn imported_in_place(d: &tempfile::TempDir, repo: &str, files: &[(&str, usize)]) -> std::path::PathBuf {
        let source = d.path().join("elsewhere").join(repo);
        std::fs::create_dir_all(&source).unwrap();
        let referenced = files
            .iter()
            .map(|(path, size)| {
                std::fs::write(source.join(path), vec![0u8; *size]).unwrap();
                plinth_runtime::library::ReferencedFile { path: (*path).into(), absolute: source.join(path), size: *size as u64, sha256: "0".repeat(64) }
            })
            .collect();
        let dir = d.path().join("models").join("local").join(repo).join("imported");
        std::fs::create_dir_all(&dir).unwrap();
        let sidecar = plinth_runtime::library::ImportSidecar { schema: 1, source_folder: source, imported_unix: 0, referenced };
        std::fs::write(dir.join(plinth_runtime::library::IMPORT_SIDECAR), serde_json::to_vec_pretty(&sidecar).unwrap()).unwrap();
        dir
    }

    #[test]
    fn a_model_imported_from_another_volume_is_listed_and_resolved_where_it_stays() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let dir = imported_in_place(&d, "keep", &[("keep-Q4_K_M.gguf", 700), ("mmproj-keep.gguf", 5)]);
        // the folder holds no link to the weights: only the sidecar says where they are
        assert!(!dir.join("keep-Q4_K_M.gguf").exists());
        // a real header on the projector: pairing it reads the file's own facts (its size in the listing stays the sidecar's)
        std::fs::write(d.path().join("elsewhere/keep/mmproj-keep.gguf"), header("clip")).unwrap();

        // listed under the id of its folder, with the bytes it has, like every other model
        let l = list_library_models(&lib);
        let ids: Vec<(&str, u64, u32)> = l.iter().map(|m| (m.id.as_str(), m.size_bytes, m.shards)).collect();
        assert_eq!(ids, [("local/keep/imported/keep-Q4_K_M.gguf", 700, 1)]);
        assert_eq!(l[0].name, "keep-Q4_K_M");

        // resolved to the file where it actually is, as the desktop does
        assert_eq!(resolve_model(&lib, "local/keep/imported/keep-Q4_K_M.gguf").unwrap(), d.path().join("elsewhere/keep/keep-Q4_K_M.gguf"));
        // and the file a run names gets the id the listing gives the model
        assert_eq!(model_id_of_file(&lib, &d.path().join("elsewhere/keep/keep-Q4_K_M.gguf")).as_deref(), Some("local/keep/imported/keep-Q4_K_M.gguf"));

        let params = d.path().join("params");
        let id = model_id_of_file(&lib, &d.path().join("elsewhere/keep/keep-Q4_K_M.gguf")).unwrap();
        let mut file = crate::launchfile::LaunchFile::new(&id, EngineId::LlamaCpp);
        file.context = Some(16384);
        crate::launchfile::LaunchFiles::new(&params).write(&id, &file, None, false).unwrap();
        let launch = crate::modelmeta::resolve_launch_with_params(&lib, &id, None, false, Some(&params)).unwrap();
        assert_eq!(launch.options.context, file.context);

        // the projector the import left beside the weights is offered as an override (it is not a model of its own)
        assert_eq!(list_projectors(&lib), ["local/keep/imported/mmproj-keep.gguf"]);
        assert!(l[0].vision, "a projector sits beside the weights");
        // and the row names it: the old listing asked the path for an id below `<library>/models`, which a projector kept
        // beside imported weights is not, so the vision setting said "null (file not found)" (issue #104 item 2)
        assert_eq!(l[0].mmproj.as_deref(), Some("local/keep/imported/mmproj-keep.gguf"), "the projector's id, never null");
        assert_eq!((l[0].mmproj_source, l[0].multimodal.as_ref().map(|v| v.projector_present)), (VisionSource::Folder, Some(true)));
        assert_eq!(l[0].multimodal.as_ref().unwrap().label(), "text_vision");
    }

    /// Turning image recognition on for a local model must name the projector beside it. The row used to keep the raw path
    /// and strip `<library>/models` off it, which is nothing for a file the launch resolves elsewhere; the screen then drew
    /// `null (file not found)` (issue #104 item 2).
    #[test]
    fn a_local_vision_model_names_the_projector_that_sits_beside_it() {
        let (d, lib) = lib_with(&[
            ("o/vis/main/vis-Q8_0.gguf", 700),
            ("o/vis/main/mmproj-vis-F16.gguf", 5),
            // a second projector, the worse one by preference: f16 wins over q8_0
            ("o/vis/main/mmproj-vis-Q8_0.gguf", 4),
        ]);
        for (file, arch) in [("vis-Q8_0.gguf", "qwen3vl"), ("mmproj-vis-F16.gguf", "clip"), ("mmproj-vis-Q8_0.gguf", "clip")] {
            std::fs::write(d.path().join("models/o/vis/main").join(file), header(arch)).unwrap();
        }
        let l = list_library_models(&lib);
        assert_eq!(l.len(), 1);
        let row = &l[0];
        assert_eq!(row.mmproj.as_deref(), Some("o/vis/main/mmproj-vis-F16.gguf"));
        assert_eq!((row.vision, row.mmproj_source), (true, VisionSource::Folder));
        // the JSON a screen reads carries a string there, and the card's badge is "text + images"
        let json = serde_json::to_value(row).unwrap();
        assert_eq!(json["mmproj"], serde_json::json!("o/vis/main/mmproj-vis-F16.gguf"), "{json}");
        assert_eq!(row.multimodal.as_ref().unwrap().label(), "text_vision");
    }

    /// The projector a repository publishes once at its revision root belongs to the model in the quantisation
    /// folder below it: `auto` names it, `plinth run` uses it, and the row is not "no projector" (issue #290).
    #[test]
    fn a_model_in_a_quantisation_folder_uses_the_revisions_shared_projector() {
        let (d, lib) = lib_with(&[
            ("o/vis/main/UD-Q4_K_XL/vis-00001-of-00002.gguf", 700),
            ("o/vis/main/UD-Q4_K_XL/vis-00002-of-00002.gguf", 300),
            ("o/vis/main/mmproj-BF16.gguf", 5),
        ]);
        let dir = d.path().join("models/o/vis/main");
        std::fs::write(dir.join("UD-Q4_K_XL/vis-00001-of-00002.gguf"), header("qwen3vl")).unwrap();
        std::fs::write(dir.join("UD-Q4_K_XL/vis-00002-of-00002.gguf"), header("qwen3vl")).unwrap();
        std::fs::write(dir.join("mmproj-BF16.gguf"), header("clip")).unwrap();
        let l = list_library_models(&lib);
        assert_eq!(l.len(), 1);
        let row = &l[0];
        assert_eq!(row.mmproj.as_deref(), Some("o/vis/main/mmproj-BF16.gguf"), "the shared projector is named");
        assert_eq!((row.vision, row.mmproj_source), (true, VisionSource::Folder));
        let state = row.multimodal.as_ref().unwrap();
        assert_eq!((state.projector_present, state.projector_fetchable, state.projector_missing()), (true, true, false), "{state:?}");
        assert_eq!(state.label(), "text_vision");
        // and a second revision's projector is not borrowed when this revision has none
        let (d2, lib2) = lib_with(&[
            ("o/vis/main/UD-Q4_K_XL/vis-00001-of-00002.gguf", 700),
            ("o/vis/old/mmproj-F16.gguf", 5),
        ]);
        std::fs::write(d2.path().join("models/o/vis/main/UD-Q4_K_XL/vis-00001-of-00002.gguf"), header("qwen3vl")).unwrap();
        let l = list_library_models(&lib2);
        assert_eq!(l[0].mmproj, None, "the other revision's file is not this model's");
        assert_eq!(l[0].mmproj_source, VisionSource::None);
    }

    /// A chosen projector whose file is gone (removed after it was saved) is not `null` and not "the repository has none":
    /// the row keeps the id so the setting names the file, and the state asks to fetch it (issue #104 item 2).
    #[test]
    fn a_chosen_projector_that_is_not_here_keeps_its_id_and_asks_to_fetch_it() {
        let (d, lib) = lib_with(&[
            ("o/vis/main/vis-Q8_0.gguf", 700),
            ("o/vis/main/mmproj-vis-F16.gguf", 5),
        ]);
        std::fs::write(d.path().join("models/o/vis/main/vis-Q8_0.gguf"), header("qwen3vl")).unwrap();
        std::fs::write(d.path().join("models/o/vis/main/mmproj-vis-F16.gguf"), header("clip")).unwrap();
        let id = "o/vis/main/vis-Q8_0.gguf";
        let projector = "o/vis/main/mmproj-vis-F16.gguf";
        {
            let store = crate::modelmeta::ModelStore::new(&lib);
            store.set_mmproj(id, crate::modelmeta::MmprojSetting::File { file: projector.into() }).unwrap();
        }
        // the file goes away; the saved choice stays (a launch warns and runs text only)
        std::fs::remove_file(d.path().join("models/o/vis/main/mmproj-vis-F16.gguf")).unwrap();
        let l = list_library_models(&lib);
        let row = &l[0];
        assert_eq!(row.mmproj.as_deref(), Some(projector), "the chosen file is named, not null");
        assert_eq!((row.vision, row.mmproj_source), (false, VisionSource::Override));
        let state = row.multimodal.as_ref().unwrap();
        assert_eq!((state.projector_present, state.projector_fetchable), (false, true), "{state:?}");
        assert_eq!(state.label(), "vision_projector_available", "the offer is to fetch it, not \"the repository has none\"");
        assert_eq!(serde_json::to_value(row).unwrap()["mmproj"], serde_json::json!(projector));
    }

    #[test]
    fn the_parts_of_a_split_model_kept_on_another_volume_are_listed_once_and_summed() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        imported_in_place(&d, "split", &[("big-00001-of-00002.gguf", 1000), ("big-00002-of-00002.gguf", 500)]);
        let l = list_library_models(&lib);
        let ids: Vec<(&str, u64, u32)> = l.iter().map(|m| (m.id.as_str(), m.size_bytes, m.shards)).collect();
        assert_eq!(ids, [("local/split/imported/big-00001-of-00002.gguf", 1500, 2)]);
        assert_eq!(l[0].name, "big");
        // a later part is not a model of its own, and cannot be loaded as one
        assert!(resolve_model(&lib, "local/split/imported/big-00002-of-00002.gguf").is_ok(), "a part of a model is a file, resolved like the first one");
    }

    #[test]
    fn a_source_moved_away_takes_the_model_out_of_the_listing() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        imported_in_place(&d, "gone", &[("gone.gguf", 10)]);
        assert_eq!(list_library_models(&lib).len(), 1, "the source is there");
        // the user moved the folder their model is kept in: nothing is offered that cannot be read
        std::fs::remove_file(d.path().join("elsewhere/gone/gone.gguf")).unwrap();
        assert!(list_library_models(&lib).is_empty());
        assert!(list_projectors(&lib).is_empty());
        assert_eq!(resolve_model(&lib, "local/gone/imported/gone.gguf").unwrap_err().status, 404);
        assert_eq!(resolve_model(&lib, "local/gone/imported/gone.gguf").unwrap_err().code, "model_not_found");
    }

    /// The tuning a record carries is the tuning the launch is planned with (issue #288, item 4): the fixed fields and the
    /// verbatim `launch.tuning` object become one `LaunchOptions`, and what the record does not name stays Plinth's default.
    #[test]
    fn an_instance_record_becomes_the_launch_options_its_file_says() {
        let def: crate::instances::Instance = serde_json::from_value(serde_json::json!({
            "schema": 1,
            "alias": "coder",
            "created_at": "2026-12-12T00:00:00Z",
            "updated_at": "2026-12-12T00:00:00Z",
            "engine": { "id": "polystrata", "version": "0.1.66", "backend": "cuda13", "build_dir": "engines/polystrata/0.1.66-cuda13" },
            "model": { "library_id": "o/m/main/m.gguf", "name": "m", "size_bytes": 4, "shards": 1 },
            "launch": {
                "preset": "balanced",
                "devices": "auto",
                "threads": 8,
                "cache_type": "nvfp4",
                "extra_args": ["--seed", "7"],
                "tuning": { "drafting": "mtp", "vram_reserve_mib": 512, "conversation_cache_mib": "auto" }
            }
        }))
        .expect("a schema 1 record");
        def.validate().expect("the record is valid");
        let o = instance_options(&def).expect("the record becomes launch options");
        assert_eq!(o.tuning.threads, Some(8));
        assert_eq!(o.tuning.cache_type, Some(crate::types::CacheType::Nvfp4));
        assert_eq!(o.tuning.drafting, Some(crate::types::Drafting::Mtp));
        assert_eq!(o.tuning.vram_reserve_mib, Some(512));
        assert_eq!(o.tuning.conversation_cache_mib, Some(crate::types::ConversationCache::Auto));
        assert_eq!(o.extra_args, ["--seed".to_string(), "7".to_string()]);
        // and a record that names none of them leaves every one of them to Plinth and to the engine
        let plain: crate::instances::Instance = serde_json::from_value(serde_json::json!({
            "schema": 1,
            "alias": "plain",
            "created_at": "2026-12-12T00:00:00Z",
            "updated_at": "2026-12-12T00:00:00Z",
            "engine": { "id": "polystrata", "version": "0.1.66", "backend": "cuda13", "build_dir": "engines/polystrata/0.1.66-cuda13" },
            "model": { "library_id": "o/m/main/m.gguf", "name": "m", "size_bytes": 4, "shards": 1 },
            "launch": { "preset": "balanced", "devices": "auto" }
        }))
        .expect("a schema 1 record");
        let o = instance_options(&plain).expect("the record becomes launch options");
        assert_eq!((o.tuning.threads, o.tuning.cache_type, o.tuning.drafting), (None, None, None));
        assert_eq!((o.tuning.vram_reserve_mib, o.tuning.conversation_cache_mib), (None, None));
    }
    #[test]
    fn an_instance_draft_reference_holds_exact_content_and_refuses_same_size_same_time_swaps() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("drafter.pack");
        std::fs::write(&pack, b"DF2P drafter A bytes").unwrap();
        let sha = plinth_core::hash::sha256_bytes(b"DF2P drafter A bytes");
        let approved = vec![crate::instances::DraftFileRef {
            path: pack.to_string_lossy().into_owned(),
            size_bytes: b"DF2P drafter A bytes".len() as u64,
            sha256: sha,
        }];
        verify_instance_draft_files(std::slice::from_ref(&pack), &approved, "draft-inst").unwrap();
        // Another file of the same size with the original time replaces the pack: the old record refuses.
        let old_time = std::fs::metadata(&pack).unwrap().modified().unwrap();
        let replacement = d.path().join("replacement.pack");
        std::fs::write(&replacement, b"DF2P drafter B bytes").unwrap();
        std::fs::File::options().write(true).open(&replacement).unwrap().set_modified(old_time).unwrap();
        std::fs::rename(&replacement, &pack).unwrap();
        let e = verify_instance_draft_files(std::slice::from_ref(&pack), &approved, "draft-inst").unwrap_err();
        assert_eq!(e.code, "plan_input_changed", "{e:?}");
        assert!(e.message.contains("structured drafter"), "{}", e.message);
    }

    #[test]
    fn the_draft_start_review_reports_missing_unbound_off_and_bound_swap() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let id = "o/shared/main/drafter.pack";
        let pack = lib.root().join("models").join(id);
        std::fs::create_dir_all(pack.parent().unwrap()).unwrap();
        let auto = Some(crate::types::Drafting::Auto);
        let off = Some(crate::types::Drafting::Off);

        // Missing + Auto: the retained unbound reference is reported with the instance, drafter id and missing file.
        let e = review_instance_draft(&lib, EngineId::Strata, id, true, auto, &[], "default").unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (404, "draft_not_found"), "{e:?}");
        assert!(
            e.message.contains("explicit drafter")
                && e.message.contains(id)
                && e.message.contains("default")
                && e.message.contains("missing"),
            "{}",
            e.message
        );

        // Missing + Off: explicit Off reads no drafter, so the same unbound reference does not block it.
        assert_eq!(review_instance_draft(&lib, EngineId::Strata, id, true, off, &[], "default").unwrap(), None);

        // Restore the file: unbound is not auto-trusted; it needs an explicit content binding first.
        std::fs::write(&pack, b"DF2P fixture bytes").unwrap();
        let e = review_instance_draft(&lib, EngineId::Strata, id, true, auto, &[], "default").unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (409, "plan_input_changed"), "{e:?}");
        assert!(e.message.contains("exact content binding") && e.message.contains(id), "{}", e.message);

        // Bound reference: passes when the content matches, and refuses a same-size replacement.
        let approved = vec![crate::instances::DraftFileRef {
            path: pack.to_string_lossy().into_owned(),
            size_bytes: b"DF2P fixture bytes".len() as u64,
            sha256: plinth_core::hash::sha256_bytes(b"DF2P fixture bytes"),
        }];
        assert_eq!(
            review_instance_draft(&lib, EngineId::Strata, id, false, auto, &approved, "default").unwrap(),
            Some(pack.clone())
        );
        assert_eq!(review_instance_draft(&lib, EngineId::Strata, id, false, off, &approved, "default").unwrap(), None);
        let old_time = std::fs::metadata(&pack).unwrap().modified().unwrap();
        let replacement = d.path().join("replacement.pack");
        std::fs::write(&replacement, b"DF2P fixture XXXX!").unwrap();
        std::fs::File::options().write(true).open(&replacement).unwrap().set_modified(old_time).unwrap();
        std::fs::rename(&replacement, &pack).unwrap();
        let e = review_instance_draft(&lib, EngineId::Strata, id, false, auto, &approved, "default").unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (409, "plan_input_changed"), "{e:?}");
        assert!(e.message.contains("structured drafter"), "{}", e.message);
    }

    #[test]
    fn only_engines_with_a_launch_bridge_can_start_as_saved_instances() {
        for id in [EngineId::LlamaCpp, EngineId::Polystrata, EngineId::Basalt] {
            assert!(instance_launch_supported(id), "{id} has an instance launch bridge");
        }
        for id in [EngineId::Strata, EngineId::Ninfer] {
            assert!(!instance_launch_supported(id), "{id} has no instance launch bridge");
            let e = unsupported_instance_engine(id);
            assert_eq!((e.status, e.code.as_str()), (400, "instance_engine_unavailable"));
            assert_eq!(e.params.get("engine").and_then(Value::as_str), Some(id.as_str()));
            assert!(e.message.contains(id.label()) && e.message.contains("Studio"), "{}", e.message);
        }
    }

}
