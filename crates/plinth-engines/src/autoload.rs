//! Auto-load: a request names a model that is not running, and the gateway starts it.
//!
//! Applies to `/v1/chat/completions`, `/v1/completions`, `/v1/messages` and `/v1/embeddings` when the `model` field
//! names a library model that is **allowed to auto-load** (per-model `auto_load: allow`, default `deny`, saved in the
//! library: [`crate::modelmeta`]). A name matches a model's id (`owner/repo/rev/file.gguf`), its file name without
//! `.gguf`, or the alias of its default profile. Anything else is forwarded to the running model as before.
//!
//! What happens, in this order:
//!
//! 1. A request from another device needs the separate switch [`AutoLoadConfig::allow_remote`] (default off), on top
//!    of the access key every remote request needs, or it must itself have passed management authentication
//!    ([`crate::gateway::security::Auth::is_management`]: the management key, on a management route). The global
//!    `management_remote` setting does not count: it says who may *reach* the management API, not what an ordinary
//!    access key may do. Otherwise `403 remote_auto_load_disabled`. `GET /v1/models` follows the same rule.
//! 2. The model is already running: the request is forwarded.
//! 3. Another model is running: **switching on request** ([`AutoLoadConfig::switch_on_request`], default on) stops it and
//!    loads the named one, then forwards the request. Two things bound it. It never interrupts a request: when another
//!    request is in flight the answer is `409 switch_busy` with `Retry-After`, and for the length of the switch every
//!    request that names another model gets `409 another_model_loading` ("… is being loaded", also with `Retry-After`)
//!    instead of being handed to the model that is about to be stopped. And it is switched off in the auto-load settings,
//!    where a request for another model gets `409 another_model_running` and the model that runs is left alone. Switching
//!    is only possible where auto-load itself is on: a model whose per-model `auto_load` is `deny` is never started, so it
//!    is never the reason another model is stopped. One switch runs at a time (one flight, the host's operation lock): the
//!    estimate and the plan come first, so a request that cannot start leaves the running model alone; once the stop has
//!    happened a failure leaves a clean state (nothing running, the attempt recorded as failed, the next request free to
//!    start either model).
//! 4. Another model is loading for a request: `409 another_model_loading` with `Retry-After`, unless the request names that
//!    same model, in which case it shares the one load (single flight) below.
//! 5. The model loads with its saved launch (default profile, vision setting; embeddings models are started as such
//!    for `/v1/embeddings`). First [`crate::fit::check_auto`] works out the estimate (video memory and RAM for the chosen
//!    engine and options, the PolyStrata RAM floor, preparation that would be needed) against what is free now. The estimate is
//!    a **diagnostic**: `not_enough_vram`, `not_enough_ram` and `estimate_unavailable` are said in the report and never stop a
//!    start (owner's rule — an estimate is shown, it is not a gate), and the engine's own answer is what a person gets. What
//!    still refuses is structural: `needs_preparation` (409, a request never converts), `engine_unavailable` and
//!    `vram_unreadable` (503, a build that is not installed or a card this build cannot run on). The start itself repeats the
//!    engine's fixed RAM floor (PolyStrata, [`crate::POLYSTRATA_FREE_RAM_BYTES`]) under the host's lock, before the running
//!    model is touched — as a note, never a refusal.
//! 6. The request waits up to [`AutoLoadConfig::timeout_secs`] (default 120) for the model to be ready, then it is
//!    forwarded. At the timeout it gets `504 load_timeout`; **the load goes on in the background** and the next
//!    request finds the model ready.
//! 7. Requests that arrive while the model loads share that one load (single flight).
//!
//! **Idle unload** ([`AutoLoadConfig::idle_unload_minutes`], default 0 = off): a model that was started by an
//! auto-load and has had no request for that long, and has none running, is stopped. A model somebody loaded by
//! hand ([`crate::host::LoadOrigin::Manual`]) is never stopped this way.
//!
//! `GET /v1/models` then lists the running model and every model allowed to auto-load, each with `loaded`.
//!
//! The settings are global, kept in `<library>/autoload.json` (versioned).

use plinth_core::msg::Code;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::adapter::NoProgress;
use crate::host::LoadOrigin;
use crate::inputs::{InputFile, ResolvedInputs};
use crate::library::Library;
use crate::manage::{plain, AdapterFactory, Inner, LibraryModel, LoadState, ManageError};
use crate::modelmeta::{resolve_launch, AutoLoadPolicy};
use crate::recommend;
use crate::supervisor::StartOptions;
use crate::types::{EngineId, LaunchOptions, ModelFiles};

pub const CONFIG_FILE: &str = "autoload.json";
pub const CONFIG_SCHEMA: u32 = 1;

/// Seconds a temporary refusal asks a client to wait: a model is being loaded, or a request is in flight so the running
/// model may not be stopped yet. Written as `Retry-After` on the HTTP answer (5 seconds: a load for a request that is
/// already under way, or the last seconds of a generation).
pub const RETRY_AFTER_SECS: u64 = 5;

/// Global auto-load settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoLoadConfig {
    /// Format version of the file.
    #[serde(default = "schema")]
    pub schema: u32,
    /// How long a request waits for the model to be ready.
    #[serde(default = "default_timeout")]
    pub timeout_secs: u64,
    /// Stop a model that auto-load started after this many minutes without a request. 0 = never.
    #[serde(default)]
    pub idle_unload_minutes: u32,
    /// Let requests from other devices auto-load even when remote management is off. Default off.
    #[serde(default)]
    pub allow_remote: bool,
    /// Let a request stop the model that is running and load the one it names, when nothing else is in flight. Default on.
    /// It only applies to models whose own `auto_load` is `allow`, so it is never on where auto-load itself is off.
    #[serde(default = "yes")]
    pub switch_on_request: bool,
}

fn yes() -> bool {
    true
}

fn schema() -> u32 {
    CONFIG_SCHEMA
}
fn default_timeout() -> u64 {
    120
}

impl Default for AutoLoadConfig {
    fn default() -> Self {
        Self { schema: CONFIG_SCHEMA, timeout_secs: 120, idle_unload_minutes: 0, allow_remote: false, switch_on_request: true }
    }
}

impl AutoLoadConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != CONFIG_SCHEMA {
            return Err(format!("the auto-load settings have format version {}, this version reads {CONFIG_SCHEMA}", self.schema));
        }
        if !(1..=3600).contains(&self.timeout_secs) {
            return Err("the wait for a model to load must be between 1 and 3600 seconds".into());
        }
        if self.idle_unload_minutes > 7 * 24 * 60 {
            return Err("the idle unload time must be at most 10080 minutes (a week); 0 turns it off".into());
        }
        Ok(())
    }

    /// The saved settings, or the defaults when there are none or the file is not usable.
    pub fn load(lib: &Library) -> Self {
        std::fs::read(lib.root().join(CONFIG_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice::<Self>(&b).ok())
            .filter(|c| c.validate().is_ok())
            .unwrap_or_default()
    }

    pub fn save(&self, lib: &Library) -> Result<(), String> {
        let p = lib.root().join(CONFIG_FILE);
        let tmp = lib.root().join(format!("{CONFIG_FILE}.tmp"));
        std::fs::create_dir_all(lib.root()).map_err(|e| format!("cannot create {}: {e}", lib.root().display()))?;
        std::fs::write(&tmp, serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
        std::fs::rename(&tmp, &p).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("cannot replace {}: {e}", p.display())
        })
    }
}

/// What the gateway tells the manager about a request.
#[derive(Debug, Clone)]
pub struct AutoLoadAsk {
    /// The `model` field of the request.
    pub model: String,
    /// The request came from another device.
    pub remote: bool,
    /// The request itself passed management authentication (the gateway decided that from the key it presented).
    pub management_auth: bool,
    /// The route is `/v1/embeddings`.
    pub embeddings: bool,
    /// Requests the gateway is serving besides this one (an answer that is still streaming, a request waiting for a
    /// load). Switching never interrupts one: with any of these the answer is `409 switch_busy`.
    pub others_in_flight: u64,
}

#[derive(Debug, Clone)]
pub enum AutoLoadAnswer {
    /// Not a model that auto-load handles: forward the request as before.
    NotApplicable,
    /// The model is running now (it may just have been loaded): forward the request.
    Ready,
    Refused(ManageError),
}

/// A model a client may name, for `GET /v1/models`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ApiModel {
    /// What to put in the `model` field.
    pub id: String,
    /// The library id of the model file.
    pub model: String,
    pub loaded: bool,
}

type FlightResult = Option<Result<(), ManageError>>;

/// An auto-load in progress.
pub(crate) struct Flight {
    /// The library id of the model that is loading.
    model: String,
    /// The name clients use for it, for the refusals that name the model being loaded.
    pub(crate) name: String,
    rx: watch::Receiver<FlightResult>,
}

fn refuse(status: u16, code: Code, msg: impl Into<String>) -> AutoLoadAnswer {
    AutoLoadAnswer::Refused(ManageError::new(status, code, msg))
}

/// A refusal with one named parameter.
fn refuse_with(status: u16, code: Code, msg: impl Into<String>, name: &str, value: impl Into<serde_json::Value>) -> AutoLoadAnswer {
    AutoLoadAnswer::Refused(ManageError::new(status, code, msg).with(name, value))
}

fn matches(m: &LibraryModel, name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && (m.id == n || m.api_name.eq_ignore_ascii_case(n) || m.name.eq_ignore_ascii_case(n))
}

/// Whether a request from this client may start a model: any request from this PC, a remote one that carries
/// management rights, or any remote one when remote auto-load is switched on.
pub fn remote_allowed(cfg: &AutoLoadConfig, remote: bool, management_auth: bool) -> bool {
    !remote || management_auth || cfg.allow_remote
}

pub(crate) async fn auto_load(me: &Arc<Inner>, ask: AutoLoadAsk) -> AutoLoadAnswer {
    let Some(host) = me.host.upgrade() else { return AutoLoadAnswer::NotApplicable };
    // the running model's own name is the common case and costs nothing
    let running = host.running();
    if running.as_ref().is_some_and(|r| r.alias == ask.model) {
        return AutoLoadAnswer::NotApplicable;
    }
    let models = me.models().await;
    let Some(cand) = models.iter().find(|m| matches(m, &ask.model)) else { return AutoLoadAnswer::NotApplicable };
    if cand.auto_load != AutoLoadPolicy::Allow {
        return AutoLoadAnswer::NotApplicable;
    }
    let cfg = me.auto_cfg.read().unwrap().clone();
    if !remote_allowed(&cfg, ask.remote, ask.management_auth) {
        return refuse(
            403,
            Code::RemoteAutoLoadDisabled,
            "This model is not running, and loading models from another device is switched off. Load it on the PC that runs Plinth, or allow remote auto-load in the settings.",
        );
    }
    if cand.loaded {
        return AutoLoadAnswer::Ready;
    }
    // A different model runs. With switching on, and with no other request in flight, a request may replace it (issue #240).
    // The stop itself happens in the load task below, under the host's operation lock, after the estimate and the plan.
    let wait = Duration::from_secs(cfg.timeout_secs);

    // Join the load in progress, or start one. A request for the model that is already loading joins that load even when the
    // model it replaces is still running (the switch has not stopped it yet): one load, one wait, one answer for all of them.
    let mut start: Option<(watch::Sender<FlightResult>, watch::Receiver<FlightResult>)> = None;
    let mut manual_wait = false;
    let mut replace = false;
    let rx = {
        let mut fl = me.flight.lock().unwrap();
        match &*fl {
            Some(f) if f.model == cand.id => f.rx.clone(),
            // another request is loading a different model: name the model being loaded as the client knows it
            Some(f) => return refuse_with(409, Code::AnotherModelLoading, format!("{} is being loaded; wait for it to finish.", f.name), "model", f.name.clone()),
            None => {
                let mut st = me.state.lock().unwrap();
                match &*st {
                    LoadState::Loading { model, .. } if *model == cand.id => {
                        manual_wait = true;
                        watch::channel(None).1
                    }
                    LoadState::Loading { model, .. } => return refuse_with(409, Code::AnotherModelLoading, format!("{model} is being loaded; wait for it to finish."), "model", model.clone()),
                    _ => {
                        // Nothing is loading: this request starts the model. A different model running is a switch, and a
                        // switch has to be allowed and must not interrupt a request that is in flight (issue #240).
                        replace = match &running {
                            Some(r) => {
                                if !cfg.switch_on_request {
                                    return refuse_with(
                                        409,
                                        Code::AnotherModelRunning,
                                        format!("{} is running. Switching models on request is turned off, so Plinth does not unload it to make room for another; stop it first.", r.alias),
                                        "model",
                                        r.alias.clone(),
                                    );
                                }
                                if ask.others_in_flight > 0 {
                                    let mut e = ManageError::new(
                                        409,
                                        Code::SwitchBusy,
                                        format!("{} is answering another request right now, so Plinth will not stop it to load {}. Try again when that request is done.", r.alias, cand.api_name),
                                    );
                                    e.params.insert("model".into(), r.alias.clone().into());
                                    e.params.insert("other".into(), cand.api_name.clone().into());
                                    return AutoLoadAnswer::Refused(e);
                                }
                                true
                            }
                            None => false,
                        };
                        let (tx, rx) = watch::channel(None);
                        *st = LoadState::Loading { model: cand.id.clone(), since: std::time::Instant::now() };
                        *fl = Some(Flight { model: cand.id.clone(), name: cand.api_name.clone(), rx: rx.clone() });
                        start = Some((tx, rx.clone()));
                        rx
                    }
                }
            }
        }
    };
    if manual_wait {
        return wait_for_manual_load(me, &cand.id, wait).await;
    }
    if let Some((tx, _)) = start {
        let me2 = me.clone();
        let id = cand.id.clone();
        let embeddings = ask.embeddings;
        // The load belongs to the manager, not to the request that asked for it: it goes on if that request leaves or times out.
        tokio::spawn(async move {
            let res = do_load(&me2, &id, embeddings, replace).await;
            {
                let mut st = me2.state.lock().unwrap();
                *st = match &res {
                    Ok(()) => LoadState::Ready { model: id.clone() },
                    Err(e) => LoadState::Failed { model: id.clone(), error: e.message.clone() },
                };
            }
            *me2.flight.lock().unwrap() = None;
            let _ = tx.send(Some(res));
        });
    }
    let mut rx = rx;
    let waited = match tokio::time::timeout(wait, rx.wait_for(|v| v.is_some())).await {
        Ok(Ok(v)) => Some(Ok(v.clone())),
        Ok(Err(_)) => Some(Err(())),
        Err(_) => None,
    };
    match waited {
        Some(Ok(Some(Ok(())))) => AutoLoadAnswer::Ready,
        Some(Ok(Some(Err(e)))) => AutoLoadAnswer::Refused(e),
        Some(Ok(None)) => refuse(500, Code::Internal, "the load ended without a result"),
        Some(Err(())) => refuse(500, Code::Internal, "the load task ended without a result"),
        None => refuse_with(
            504,
            Code::LoadTimeout,
            format!("The model is still loading after {} seconds. It keeps loading; try again in a moment.", cfg.timeout_secs),
            "seconds",
            cfg.timeout_secs,
        ),
    }
}

/// A person started the same model a moment ago: wait for their load instead of starting a second one.
async fn wait_for_manual_load(me: &Arc<Inner>, id: &str, wait: Duration) -> AutoLoadAnswer {
    let t0 = std::time::Instant::now();
    loop {
        let st = me.state.lock().unwrap().clone();
        match st {
            LoadState::Loading { ref model, .. } if model == id => {}
            LoadState::Failed { error, .. } => return refuse(500, Code::LoadFailed, error),
            _ => {
                return match me.host.upgrade().and_then(|h| h.running()) {
                    Some(_) => AutoLoadAnswer::Ready,
                    None => refuse(409, Code::NotRunning, "the model that was being loaded is not running"),
                }
            }
        }
        if t0.elapsed() >= wait {
            return refuse_with(504, Code::LoadTimeout, format!("The model is still loading after {} seconds. It keeps loading; try again in a moment.", wait.as_secs()), "seconds", wait.as_secs());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The engine a request-driven start uses when no saved profile names one: the recommendation order's first entry that has
/// nothing left to convert (a request never converts), so llama.cpp when nothing better can start right now. `None` when the
/// order has no such entry, and the caller keeps the saved default.
/// [`recommended_start_engine`] with the one exclusion a request must keep even when the engine is allowed here: a
/// native Basalt pack (`is_basalt_pack`) is never *chosen* by a request: silently picking Basalt for a pack nobody measured
/// could start a 15 GB pack on a guess, and a request never converts. A saved profile that names Basalt is not affected: it
/// is the person's own choice, made with the pack known.
pub(crate) async fn recommended_start_engine(factory: AdapterFactory, hw: crate::hardware::HardwareFacts, model: ModelFiles, opts: LaunchOptions) -> Option<EngineId> {
    let is_pack = crate::fit::is_basalt_pack(&model);
    tokio::task::spawn_blocking(move || {
        let of = |engine: EngineId| factory(engine).ok();
        let order = recommend::engine_order_with(&hw, &model, &of);
        let startable = recommend::startable_now(&order, &model, &opts, &hw, &of);
        recommend::first_ready(&order, |engine| startable.contains(&engine) && !(is_pack && engine == EngineId::Basalt)).map(|c| c.engine)
    })
    .await
    .ok()
    .flatten()
}

/// Whether a report's code is a structural answer about this start rather than the estimate's own opinion of the memory: a
/// conversion that has to run first, a build that is not installed, a card this build cannot run on. Everything else it says —
/// not enough video memory, not enough RAM, no estimate at all — is a diagnostic and never stops a start.
fn structural_refusal(code: Code) -> bool {
    matches!(code, Code::NeedsPreparation | Code::EngineUnavailable | Code::VramUnreadable)
}

/// The load itself: the saved launch, the resource check, then the start. With `replace`, the model that runs now is
/// stopped to make room for this one (the one place a request unloads a model); without it, a model that appeared
/// meanwhile keeps running and the start refuses with 409.
async fn do_load(me: &Arc<Inner>, id: &str, embeddings: bool, replace: bool) -> Result<(), ManageError> {
    let host = me.host.upgrade().ok_or_else(|| ManageError::new(503, Code::Unavailable, "Plinth is shutting down"))?;
    let lib = me.library.clone();
    let id2 = id.to_string();
    let mut launch = tokio::task::spawn_blocking(move || resolve_launch(&lib, &id2, None, embeddings))
        .await
        .map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))??;
    let hw = me.hardware().await;
    let path = launch.model_path.clone();
    // Two openings: the model's identities are read first and the facts the engine choice and the estimate use from a second one, so a
    // file replaced in between is refused by the Host instead of being started on the facts of the file it replaced.
    let (model, model_files) = tokio::task::spawn_blocking(move || -> crate::error::Result<(ModelFiles, Vec<InputFile>)> {
        let first = ModelFiles::open(&path)?;
        let files = ResolvedInputs::model_identities(&first)?;
        let model = ModelFiles::open(&path)?;
        Ok((model, files))
    })
    .await
    .map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))?
    .map_err(|e| ManageError::new(422, Code::ModelUnreadable, plain(&e)))?;
    // A saved profile names the engine and wins. Without one, the recommendation order decides ([`crate::recommend`]): its first
    // entry that can start now, since a request never converts files. It is chosen once, here; nothing switches engine by itself.
    if launch.profile.is_none() {
        if let Some(engine) = recommended_start_engine(me.factory.clone(), hw.clone(), model.clone(), launch.options.clone()).await {
            launch.engine = engine;
        }
    }
    let adapter = (me.factory)(launch.engine).map_err(|e| ManageError::new(503, Code::EngineUnavailable, plain(&e)))?;

    // The saved draft model is looked up only for an engine that reads one (see `resolve_draft`): the same saved profile starts on a
    // native engine even when the draft file was removed since it was saved.
    // the saved draft, or the MTP draft layer beside the model when drafting is Auto (issue #163); Off reads none
    launch.options.draft_model = crate::modelmeta::resolve_draft_with(
        &me.library, launch.draft.as_deref(), adapter.side_inputs(), &launch.model_path, launch.options.tuning.drafting,
    )?;
    if launch.options.tuning.drafting == Some(crate::types::Drafting::Off) {
        launch.options.mtp = false;
    }

    // The launch's files for that engine: a vision projector and a draft model are side inputs of llama.cpp only (`SideInputs`), so
    // the record holds what this engine reads - resolved once, before the estimate, with the identities the Host will lock and check.
    let inputs = {
        let (m, o) = (model.clone(), launch.options.clone());
        let side = adapter.side_inputs();
        tokio::task::spawn_blocking(move || ResolvedInputs::resolve_with(&m, &o, side, model_files).map_err(|e| plain(&e)))
            .await
            .map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))?
            .map_err(|e| ManageError::new(422, Code::ModelUnreadable, e))?
    };

    // The resource check, with the same estimator the model hub uses. Its answer is a **diagnostic**: what it says stays in the
    // report (`POST /plinth/v1/models/fit`, `plinth models fit`, the app's verdict card) and never stops a start — not when the
    // estimate says the memory is not enough, and not when it could not be made at all (owner's rule: an estimate is shown, it
    // is not a gate). The engine's own answer is what a person gets.
    let report = {
        let (a, m, o, h, i) = (adapter.clone(), model.clone(), launch.options.clone(), hw.clone(), inputs.clone());
        let preset = launch.preset;
        tokio::task::spawn_blocking(move || crate::fit::check_auto(&*a, &m, &o, preset, &h, &i)).await.map_err(|e| ManageError::new(500, Code::Internal, e.to_string()))?
    };
    // What still refuses is structural, and is not the estimate's opinion: a conversion that has to run first, a build that is
    // not installed, a card this build cannot run on. Authorization, the model's locks, idle unload, the processor fallback
    // below and the identity checks are untouched by this.
    if !report.fits {
        if let Some(code) = report.code.as_deref().and_then(Code::parse).filter(|c| structural_refusal(*c)) {
            let status = if code == Code::NeedsPreparation { 409 } else { 503 };
            let mut e = ManageError::new(status, code, report.message);
            e.params = report.params;
            return Err(e);
        }
    }
    // The approved plan is the plan that launches: an estimate that settled on the processor means a launch with
    // nothing on the card (`-ngl 0`, no draft model or vision projector offloaded). That downgrade rule is unchanged.
    if report.cpu_fallback {
        launch.options.force_cpu = true;
    }

    // The estimate is done; a download's same-name replace may happen from here on, and the Host must not start the new file on the
    // estimate of the old one (a test stops here to do exactly that).
    host.sync_point("autoload.estimated").await;
    // Without switching, never unload another model: the checks above looked at a moment that is already past, so the start
    // itself looks again under the host's lock (a person may have loaded something meanwhile) and refuses with 409.
    // With switching, this start is the one that replaces the model that runs; both are one operation under the host's lock.
    let started = if replace {
        host.switch_to_on_request(adapter, &model, &launch.options, launch.preset, &hw, &StartOptions::configured(), &NoProgress, LoadOrigin::Auto, Some(&inputs)).await
    } else {
        host.switch_to_if_idle(adapter, &model, &launch.options, launch.preset, &hw, &StartOptions::configured(), &NoProgress, LoadOrigin::Auto, Some(&inputs)).await
    };
    started
        .map(|_| ())
        .map_err(|e| crate::manage::manage_error(&e, 500, Code::LoadFailed))
}

/// The models a client may name: the running one and the ones allowed to auto-load.
pub(crate) async fn api_models(me: &Arc<Inner>, remote: bool, management_auth: bool) -> Vec<ApiModel> {
    let cfg = me.auto_cfg.read().unwrap().clone();
    if !remote_allowed(&cfg, remote, management_auth) {
        return Vec::new();
    }
    me.models()
        .await
        .iter()
        .filter(|m| m.auto_load == AutoLoadPolicy::Allow || m.loaded)
        .map(|m| ApiModel { id: m.api_name.clone(), model: m.id.clone(), loaded: m.loaded })
        .collect()
}

/// The idle timer: stops a model that auto-load started when nobody has used it for the configured time.
pub(crate) fn spawn_idle_timer(me: &Arc<Inner>) {
    use std::sync::atomic::Ordering::Relaxed;
    let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
    let weak = Arc::downgrade(me);
    rt.spawn(async move {
        loop {
            let tick = match weak.upgrade() {
                Some(m) => m.idle_tick_ms.load(Relaxed).max(5),
                None => return,
            };
            tokio::time::sleep(Duration::from_millis(tick)).await;
            let Some(m) = weak.upgrade() else { return };
            idle_check(&m).await;
        }
    });
}

async fn idle_check(me: &Arc<Inner>) {
    use std::sync::atomic::Ordering::Relaxed;
    let minutes = me.auto_cfg.read().unwrap().idle_unload_minutes;
    if minutes == 0 {
        return;
    }
    let Some(host) = me.host.upgrade() else { return };
    let Some(r) = host.running() else { return };
    // a model somebody loaded stays until they stop it
    if r.origin != LoadOrigin::Auto || me.bench.is_running() || me.flight.lock().unwrap().is_some() {
        return;
    }
    let limit = Duration::from_millis(u64::from(minutes) * me.idle_minute_ms.load(Relaxed));
    let a = host.gateway.activity();
    if a.in_flight == 0 && a.idle_for >= limit {
        host.sync_point("idle.observed").await;
        // Stop only the instance that was looked at: if somebody replaced it since, it is not idle at all.
        if matches!(host.stop_if_generation(r.generation).await, Ok(true)) {
            *me.state.lock().unwrap() = LoadState::Idle;
        }
        host.sync_point("idle.done").await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_have_safe_defaults_and_are_saved_versioned() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        let c = AutoLoadConfig::load(&lib);
        assert_eq!((c.timeout_secs, c.idle_unload_minutes, c.allow_remote, c.switch_on_request), (120, 0, false, true));
        let mut c2 = c.clone();
        c2.idle_unload_minutes = 30;
        c2.switch_on_request = false;
        c2.save(&lib).unwrap();
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(d.path().join(CONFIG_FILE)).unwrap()).unwrap();
        assert_eq!(raw["schema"], 1);
        assert_eq!(AutoLoadConfig::load(&lib), c2);
        // a file from a newer version, or with absurd numbers, is not used
        std::fs::write(d.path().join(CONFIG_FILE), br#"{"schema":2,"timeout_secs":5}"#).unwrap();
        assert_eq!(AutoLoadConfig::load(&lib), AutoLoadConfig::default());
        assert!(AutoLoadConfig { timeout_secs: 0, ..Default::default() }.validate().is_err());
        assert!(AutoLoadConfig { idle_unload_minutes: 99_999, ..Default::default() }.validate().is_err());
    }

    /// A settings file written before switching existed keeps the new switch on: the default is what the desktop and the
    /// CLI save, and a file that does not mention it is not a file that turned it off.
    #[test]
    fn an_older_settings_file_switches_models_on_request() {
        let d = tempfile::tempdir().unwrap();
        let lib = Library::new(d.path());
        std::fs::write(d.path().join(CONFIG_FILE), br#"{"schema":1,"timeout_secs":30,"idle_unload_minutes":0,"allow_remote":false}"#).unwrap();
        let c = AutoLoadConfig::load(&lib);
        assert_eq!((c.timeout_secs, c.switch_on_request), (30, true));
        std::fs::write(d.path().join(CONFIG_FILE), br#"{"schema":1,"switch_on_request":false}"#).unwrap();
        assert!(!AutoLoadConfig::load(&lib).switch_on_request);
    }

    #[test]
    fn remote_clients_need_a_permission() {
        let off = AutoLoadConfig::default();
        assert!(remote_allowed(&off, false, false), "this PC is always fine");
        assert!(!remote_allowed(&off, true, false));
        assert!(remote_allowed(&off, true, true), "a request with management rights is allowed");
        assert!(remote_allowed(&AutoLoadConfig { allow_remote: true, ..off }, true, false), "so does the separate switch");
    }
}
