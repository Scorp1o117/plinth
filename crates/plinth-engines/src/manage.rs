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

use crate::adapter::{EngineAdapter, NoProgress};
use crate::error::Error;
use crate::hardware::HardwareFacts;
use crate::host::EngineHost;
use crate::inputs::ResolvedInputs;
use crate::library::Library;
use crate::supervisor::StartOptions;
use crate::types::{EngineId, LaunchOptions, PresetId};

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
    /// The projector's id (a path below `models/`), when `vision` is on.
    pub mmproj: Option<String>,
    /// `folder` (found beside the model), `override` (chosen), `off` (turned off), `none` (there is none).
    pub mmproj_source: crate::vision::VisionSource,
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
    /// `llama_cpp` (default).
    pub engine: Option<String>,
    /// `balanced` (default), `long_context` or `low_vram`.
    pub preset: Option<String>,
    pub context: Option<u32>,
    /// The name clients use in the `model` field.
    pub alias: Option<String>,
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

    /// Every other `/plinth/v1` route (model settings, estimate, auto-load settings, speed test). `sub` is the
    /// path after `/plinth/v1`. `None` means the route is not known here (404).
    fn handle<'a>(&'a self, _method: &'a str, _sub: &'a str, _query: &'a str, _body: Option<Value>) -> BoxFut<'a, Option<Result<(u16, Value), ManageError>>> {
        Box::pin(async { None })
    }
}

// ---------------------------------------------------------------------------------------------
// the library on disk

/// `name-00002-of-00005.gguf` -> (index, count, "name")
fn shard_of(file_name: &str) -> Option<(u32, u32, &str)> {
    let stem = file_name.strip_suffix(".gguf").or_else(|| file_name.strip_suffix(".GGUF"))?;
    let (rest, count) = stem.rsplit_once("-of-")?;
    let (base, idx) = rest.rsplit_once('-')?;
    (idx.len() == 5 && count.len() == 5).then_some(())?;
    Some((idx.parse().ok()?, count.parse().ok()?, base))
}

fn collect(dir: &Path, root: &Path, depth: u32, out: &mut Vec<LibraryModel>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let entries: Vec<_> = rd.flatten().collect();
    for e in &entries {
        let Ok(ft) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if ft.is_dir() {
            if depth < 8 && !name.starts_with('.') {
                collect(&e.path(), root, depth + 1, out);
            }
            continue;
        }
        let lower = name.to_ascii_lowercase();
        if !(lower.ends_with(".gguf") || lower.ends_with(".basalt")) || lower.contains("mmproj") {
            continue;
        }
        let (shards, size) = match shard_of(&name) {
            Some((1, count, base)) => {
                let sum: u64 = entries
                    .iter()
                    .filter(|o| shard_of(&o.file_name().to_string_lossy()).is_some_and(|(_, c, b)| c == count && b == base))
                    .filter_map(|o| o.metadata().ok())
                    .map(|m| m.len())
                    .sum();
                (count, sum)
            }
            Some(_) => continue, // a later part of a split model
            None => (1, e.metadata().map(|m| m.len()).unwrap_or(0)),
        };
        let Ok(rel) = e.path().strip_prefix(root).map(|p| p.to_path_buf()) else { continue };
        let id = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/");
        let name = name.trim_end_matches(".gguf").trim_end_matches(".GGUF").to_string();
        let name = match shard_of(&format!("{name}.gguf")) {
            Some((_, _, base)) => base.to_string(),
            None => name,
        };
        out.push(LibraryModel {
            id,
            api_name: name.clone(),
            name,
            size_bytes: size,
            shards,
            vision: false,
            mmproj: None,
            mmproj_source: crate::vision::VisionSource::None,
            auto_load: Default::default(),
            profiles: vec![],
            default_profile: None,
            settings_error: None,
            loaded: false,
        });
    }
}

/// Fills the saved settings and the vision decision of every listed model.
fn enrich(lib: &Library, models: &mut [LibraryModel]) {
    use crate::modelmeta::{read_dir_entries, resolve_model_file, MmprojSetting, ModelMeta};
    use crate::types::MmprojChoice;
    use crate::vision::{self, VisionSource};
    let root = lib.root().join("models");
    let mut folders: std::collections::HashMap<PathBuf, std::collections::BTreeMap<String, Result<ModelMeta, String>>> = Default::default();
    let id_of = |p: &Path| p.strip_prefix(&root).ok().map(|r| r.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
    for m in models.iter_mut() {
        let path = root.join(m.id.replace('/', std::path::MAIN_SEPARATOR_STR));
        let (Some(dir), Some(file)) = (path.parent(), path.file_name().map(|n| n.to_string_lossy().into_owned())) else { continue };
        let entries = folders.entry(dir.to_path_buf()).or_insert_with(|| read_dir_entries(dir));
        let mut meta = ModelMeta::default();
        match entries.get(&file) {
            Some(Ok(x)) => meta = x.clone(),
            Some(Err(e)) => m.settings_error = Some(e.clone()),
            None => {}
        }
        if let Some(Err(e)) = entries.get("*") {
            m.settings_error = Some(e.clone());
        }
        m.auto_load = meta.auto_load;
        m.profiles = meta.profiles.iter().map(|p| p.name.clone()).collect();
        m.default_profile = meta.selected_default().map(|p| p.name.clone());
        if let Some(a) = meta.selected_default().and_then(|p| p.alias.clone()) {
            m.api_name = a;
        }
        let choice = match &meta.mmproj {
            MmprojSetting::Auto => None,
            MmprojSetting::Off => Some(MmprojChoice::Off),
            MmprojSetting::File { file } => resolve_model_file(lib, file).ok().map(MmprojChoice::File),
        };
        // Only the file names are looked at here; the launch reads the projector's header.
        let (file, source) = match &choice {
            Some(MmprojChoice::Off) => (None, VisionSource::Off),
            Some(MmprojChoice::File(p)) => (Some(p.clone()), VisionSource::Override),
            None => match vision::sibling_mmproj(&path) {
                Some(p) => (Some(p), VisionSource::Folder),
                None => (None, VisionSource::None),
            },
        };
        m.vision = file.is_some();
        m.mmproj = file.as_deref().and_then(id_of);
        m.mmproj_source = source;
    }
}

/// Every GGUF model below `<library>/models` (first part of split models only, no `mmproj` files), with the saved
/// settings and the vision projector each one gets.
pub fn list_library_models(lib: &Library) -> Vec<LibraryModel> {
    let root = lib.root().join("models");
    let mut out = Vec::new();
    collect(&root, &root, 0, &mut out);
    out.sort_by(|a, b| a.id.cmp(&b.id));
    enrich(lib, &mut out);
    out
}

/// Every vision projector (`mmproj*.gguf`) below `<library>/models`, as ids, for choosing one as an override.
pub fn list_projectors(lib: &Library) -> Vec<String> {
    fn walk(dir: &Path, root: &Path, depth: u32, out: &mut Vec<String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if depth < 8 && !name.starts_with('.') {
                    walk(&e.path(), root, depth + 1, out);
                }
            } else if crate::vision::is_mmproj_file(&name) {
                if let Ok(rel) = e.path().strip_prefix(root) {
                    out.push(rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>().join("/"));
                }
            }
        }
    }
    let root = lib.root().join("models");
    let mut out = Vec::new();
    walk(&root, &root, 0, &mut out);
    out.sort();
    out
}

/// The file behind a model id. Ids with `..`, a drive letter or a leading slash are refused, and the
/// result must really lie below `<library>/models` (links are followed before the check).
pub fn resolve_model(lib: &Library, id: &str) -> Result<PathBuf, ManageError> {
    let bad = || ManageError::new(400, Code::InvalidModel, "the model id must be a path inside the library's models folder, as listed by GET /plinth/v1/models");
    if id.is_empty() || id.contains("..") || id.contains(':') || id.starts_with(['/', '\\']) || id.contains('\0') {
        return Err(bad());
    }
    let root = lib.root().join("models");
    let path = root.join(id.replace('/', std::path::MAIN_SEPARATOR_STR));
    let (Ok(p), Ok(r)) = (path.canonicalize(), root.canonicalize()) else {
        return Err(ManageError::new(404, Code::ModelNotFound, format!("no model {id:?} in the library")).with("id", id));
    };
    if !p.starts_with(&r) || !p.is_file() || !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("gguf") || e.eq_ignore_ascii_case("basalt")) {
        return Err(ManageError::new(404, Code::ModelNotFound, format!("no model {id:?} in the library")).with("id", id));
    }
    Ok(path)
}

// ---------------------------------------------------------------------------------------------
// the implementation on an EngineHost

/// Builds the adapter for an engine. The desktop gives its own (with its settings and downloader).
pub type AdapterFactory = Arc<dyn Fn(EngineId) -> crate::Result<Arc<dyn EngineAdapter>> + Send + Sync>;

/// llama.cpp only, built from the library (what a remote device may load in this version).
pub fn llama_cpp_factory(lib: Library) -> AdapterFactory {
    Arc::new(move |id| match id {
        EngineId::LlamaCpp => {
            let dl = crate::download::RuntimeDownloader::new(lib.root())?;
            Ok(Arc::new(crate::llama_cpp::LlamaCppAdapter::new(lib.clone(), Arc::new(dl))))
        }
        other => Err(Error::Unsupported(format!("{} cannot be loaded through the management API in this version; use llama_cpp", other.label()))),
    })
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
        });
        let m = Arc::new(Self { inner });
        host.gateway.set_management(Some(m.clone()));
        crate::autoload::spawn_idle_timer(&m.inner);
        m
    }

    /// `attach` with the llama.cpp-from-library factory.
    pub fn attach_llama_cpp(host: &Arc<EngineHost>) -> Arc<Self> {
        Self::attach(host, llama_cpp_factory(host.library.clone()))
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
        Code::AnotherModelRunning | Code::AnotherModelLoading | Code::NeedsPreparation => 409,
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
                m.loaded = same_file(&self.library.root().join("models").join(m.id.replace('/', std::path::MAIN_SEPARATOR_STR)), &r.model_path);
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
            launch.options.draft_model = crate::modelmeta::resolve_draft(&me.library, launch.draft.as_deref(), side)?;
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
                    // a refusal (the engine's RAM floor, another model) keeps its own code
                    let rep = host
                        .switch_to_checked(adapter, &model, &opts, preset, &hw, &StartOptions::configured(), &NoProgress, Some(&estimates))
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
            match host.stop().await {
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
}
