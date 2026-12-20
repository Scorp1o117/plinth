//! Ties adapter, supervisor and gateway together: "run this model and serve it on the gateway".

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use crate::adapter::{EngineAdapter, Progress};
use crate::error::Result;
use crate::gateway::{self, ActiveBackend, Gateway};
use crate::hardware::HardwareFacts;
use crate::library::Library;
use crate::metrics::{MetricsConfig, MetricsService};
use crate::instances::InstanceRegistry;
use crate::runner::{InstanceRunner, RunnerEvent, RunnerFailure, RunnerState, RunnerToken};
use crate::supervisor::{EngineEvent, InstanceState, InstanceStatus, StartOptions, Supervisor};
use crate::types::*;
use plinth_core::msg::Code;

/// The files a start reads, resolved once (the model's shards and companions, the vision projector, the draft model). Where the
/// Host's callers name it: `host::ResolvedInputs`, defined in [`crate::inputs`].
pub use crate::inputs::ResolvedInputs;

/// Refuses a start whose resolved files are not the ones the estimate was made from: a same-name replacement, a projector that
/// appeared, or a draft model the launch would use and the estimate did not see. Nothing is started on files nobody estimated.
fn inputs_refusal(model: &ModelFiles, why: &str) -> crate::error::Error {
    let mut params = serde_json::Map::new();
    params.insert("model".into(), model.name.clone().into());
    crate::error::Error::refused(
        Code::PlanInputChanged,
        format!("The files of {} are not the ones Plinth estimated for this start: {why}. Nothing was started; load it again.", model.name),
        params,
    )
}

/// What an approved shard looked like when its full content was verified under the locks. After the
/// healthy resident stops, the launch only compares these cheap identities and stat pairs before
/// starting the engine: it never streams the whole model a second time in the switch downtime.
struct ApprovedWatch {
    path: std::path::PathBuf,
    size: u64,
    stat: Option<(u64, i64)>,
    identity: Option<String>,
    witness: Option<String>,
    sha256: String,
    /// OS change indicator covering every write; `None` when this filesystem cannot guarantee
    /// one, in which case the post-stop check falls back to a full SHA-256.
    change: Option<plinth_runtime::digests::ChangeStamp>,
}

fn same_approved_path(actual: &std::path::Path, expected: &std::path::Path) -> bool {
    actual == expected
        || actual.canonicalize().ok().zip(expected.canonicalize().ok()).is_some_and(|(a, b)| a == b)
}

/// Full SHA-256 verification of every shard an approved Prepare plan recorded, against the actual
/// `ModelFiles` shards the host holds locked. The caller runs this after taking the host operation
/// lock and the shard locks, and before stopping any healthy resident.
pub fn check_approved_shards(model: &ModelFiles, approved: &[ApprovedShard]) -> std::result::Result<(), String> {
    let watch = verify_approved_shards(model, approved)?;
    approved_watch_matches(&watch)
}

fn verify_approved_shards(model: &ModelFiles, approved: &[ApprovedShard]) -> std::result::Result<Vec<ApprovedWatch>, String> {
    if model.shards.is_empty() || model.shards.len() != approved.len() {
        return Err("the approved shard set does not name the shards the engine opens".into());
    }
    let mut watch = Vec::with_capacity(approved.len());
    for (path, want) in model.shards.iter().zip(approved.iter()) {
        if want.sha256.len() != 64 || !want.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("the approved shard record has no valid SHA-256 digest".into());
        }
        if !same_approved_path(path, &want.path) {
            return Err(format!("the engine now opens a different shard path than the approved one ({} instead of {})", path.display(), want.path.display()));
        }
        let before = plinth_runtime::digests::stat(path);
        let before_id = plinth_runtime::filelock::identity_of(path).ok().map(|id| id.token());
        let before_change = plinth_runtime::digests::change_stamp(path);
        if before.is_none() || before_id.is_none() || before.is_none_or(|(size, _)| size != want.size) {
            return Err(format!("the approved shard {} is missing or has a different size", path.display()));
        }
        let (sha, n) = plinth_core::hash::sha256_file(path).map_err(|e| format!("the approved shard {} could not be read: {e}", path.display()))?;
        let after = plinth_runtime::digests::stat(path);
        let after_id = plinth_runtime::filelock::identity_of(path).ok().map(|id| id.token());
        let witness = plinth_runtime::digests::witness(path);
        let after_change = plinth_runtime::digests::change_stamp(path);
        if before != after || before_id != after_id || before_change != after_change || n != want.size || !sha.eq_ignore_ascii_case(&want.sha256) {
            return Err(format!("the approved shard {} changed or no longer matches its approved SHA-256", path.display()));
        }
        watch.push(ApprovedWatch {
            path: path.clone(),
            size: want.size,
            stat: after,
            identity: after_id,
            witness,
            sha256: sha.to_ascii_lowercase(),
            change: after_change,
        });
    }
    Ok(watch)
}

/// Cheap post-stop recheck of the already verified shards: same file identity and stat pair, no
/// full read during downtime. A replacement, deletion or in-place rewrite is refused.
fn approved_watch_matches(watch: &[ApprovedWatch]) -> std::result::Result<(), String> {
    for w in watch {
        let stat = plinth_runtime::digests::stat(&w.path);
        let identity = plinth_runtime::filelock::identity_of(&w.path).ok().map(|id| id.token());
        let witness = plinth_runtime::digests::witness(&w.path);
        if stat != w.stat || identity != w.identity || stat.is_none_or(|(size, _)| size != w.size) || witness != w.witness {
            return Err(format!("the approved shard {} changed after its content was verified", w.path.display()));
        }
        // The full SHA-256 already completed before the stop. After it, compare the OS change
        // indicator (change time / ctime), which advances on every write even when the size,
        // file identity, sampled bytes and mtime are restored; no full read during downtime.
        match &w.change {
            Some(expected) => {
                if plinth_runtime::digests::change_stamp(&w.path).as_ref() != Some(expected) {
                    return Err(format!("the approved shard {} changed after its content was verified", w.path.display()));
                }
            }
            None => {
                // Safe fallback where the platform/filesystem gives no reliable change indicator:
                // verify the full content again rather than launching bytes nobody checked.
                let before = plinth_runtime::digests::stat(&w.path);
                let before_id = plinth_runtime::filelock::identity_of(&w.path).ok().map(|id| id.token());
                let (sha, n) = plinth_core::hash::sha256_file(&w.path)
                    .map_err(|e| format!("the approved shard {} could not be read again: {e}", w.path.display()))?;
                let after = plinth_runtime::digests::stat(&w.path);
                let after_id = plinth_runtime::filelock::identity_of(&w.path).ok().map(|id| id.token());
                if before != after || before_id != after_id || n != w.size || !sha.eq_ignore_ascii_case(&w.sha256) {
                    return Err(format!("the approved shard {} changed after its content was verified", w.path.display()));
                }
            }
        }
    }
    Ok(())
}

/// A switch that cannot stop the adopted runner is a temporary structured conflict (409
/// `stop_failed`), never an internal error: the adopted run, route and locks stay as they are.
fn adopted_stop_refusal(detail: String) -> crate::error::Error {
    let mut params = serde_json::Map::new();
    params.insert("detail".into(), detail.clone().into());
    crate::error::Error::refused(Code::StopFailed, detail, params)
}

/// Stops the engine a Host start made when the start ends without publishing it: an error or a dropped future during warm-up, the
/// native API probe or publishing. Armed after the supervisor said ready, disarmed once the backend and the running model are set.
struct StartStop<'a> {
    supervisor: &'a Supervisor,
    id: String,
    armed: bool,
}

impl<'a> StartStop<'a> {
    fn new(supervisor: &'a Supervisor, id: String) -> Self {
        Self { supervisor, id, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StartStop<'_> {
    fn drop(&mut self) {
        if self.armed {
            // no await in Drop: the cleanup task is asked to stop and owns the child, the job and the model's locks from there
            self.supervisor.request_stop(&self.id);
        }
    }
}

/// Runs a blocking call without stalling the async runtime when there is a multi-threaded one.
fn blocking<T>(f: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(h) if h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => tokio::task::block_in_place(f),
        _ => f(),
    }
}

pub struct EngineHost {
    pub library: Library,
    pub supervisor: Supervisor,
    pub gateway: Gateway,
    /// Live samples, model state and request history (see [`crate::metrics`]). Started with the host.
    pub metrics: MetricsService,
    /// What the last successful switch_to ran, so a stop-update-restart can bring it back.
    last_switch: std::sync::Mutex<Option<Restart>>,
    /// The model that is loaded now, cleared when it stops or crashes.
    running: Arc<std::sync::Mutex<Option<RunInfo>>>,
    /// Tells the app's monitor when the model is published (and with which origin) and why a published generation ended.
    /// The metrics service can report `Ready` before [`running`](Self::running) is set, because the native-API probe and
    /// the publish come after it; this is where a caller that watched the metrics events learns the origin afterwards.
    running_tx: tokio::sync::watch::Sender<Published>,
    /// Keeps the watch channel open before anyone subscribes (`watch::Sender::send` fails when no receiver is left).
    _running_keep: tokio::sync::watch::Receiver<Published>,
    /// The sequence number and last end for the values sent on the watch (shared with the supervisor event pump).
    publish: Arc<std::sync::Mutex<PublishState>>,
    /// The adopted registry publication the host currently serves, when it is not a supervisor run.
    adopted: Arc<StdMutex<Option<AdoptedRun>>>,
    /// The registry that owns an adopted runner's process, port and model locks. A switch that
    /// replaces an adopted publication stops exactly that runner generation through it; a failed
    /// cleanup keeps the adopted publication and route intact. `None` keeps the structured refusal.
    adopted_registry: StdMutex<Option<InstanceRegistry>>,
    /// Serializes publication changes (publish, replace, clear) so a late event cannot interleave
    /// with a takeover of the same alias.
    publication: Arc<StdMutex<()>>,
    /// Serializes everything that starts, switches or stops the instance (and an engine update that stops it).
    /// One operation at a time: a stop cannot land in the middle of a start, and two starts cannot stop each other's
    /// half-started instance. Held across the whole operation, including the wait for the model to become ready.
    op: tokio::sync::Mutex<()>,
    /// Pause points for tests (see [`Gate`]).
    gates: std::sync::Mutex<HashMap<&'static str, Arc<Gate>>>,
    /// Test override of the free-RAM read the start floor uses: `Some(None)` is "the system will not say".
    free_ram_override: std::sync::Mutex<Option<Option<u64>>>,
    /// Test override of the hardware facts read after a resident was stopped for a replacement.
    hardware_refresh_override: std::sync::Mutex<Option<HardwareFacts>>,
}

/// A pause point inside the host's start and stop sequences, for tests that must hit one interleaving exactly.
/// Register one with [`EngineHost::gate`]; the next time the host reaches that point it announces itself
/// ([`Gate::reached`]) and waits until the test calls [`Gate::open`]. Points: `switch.locked` (a start or switch
/// holds the lock and has not touched anything), `start.locked` (the same for an auto-load start), `switch.probing`
/// (the engine is ready and about to be asked for its native API, before anything is published), `switch.started`
/// (the new instance is live and the lock is still held), `switch.stopped` (the old resident has stopped and the new
/// engine has not been launched), `stop.locked`, `idle.observed` and `idle.done`
/// (the idle timer decided to stop what it saw / has finished its attempt), and `autoload.estimated` (the resource
/// check is done and the Host has not taken its locks yet). `switch.requested`, `start.requested` and
/// `stop.requested` are the moments just before the lock is asked for.
#[doc(hidden)]
pub struct Gate {
    reached: tokio::sync::Semaphore,
    go: tokio::sync::Semaphore,
}

impl Gate {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self { reached: tokio::sync::Semaphore::new(0), go: tokio::sync::Semaphore::new(0) })
    }

    /// Resolves when the host is waiting at this point.
    pub async fn reached(&self) {
        self.reached.acquire().await.expect("gate closed").forget();
    }

    /// Lets the host go on.
    pub fn open(&self) {
        self.go.add_permits(1);
    }

    pub(crate) async fn pass(&self) {
        self.reached.add_permits(1);
        self.go.acquire().await.expect("gate closed").forget();
    }
}

/// The result of one attempt to publish a supervisor start while another thread may have adopted a registry runner in
/// the meantime. Everything happens under the host's publication lock, so an adoption either happened before the
/// attempt (the switch must stop that exact publication first) or after it (serialized after the switch).
enum PublishAttempt {
    Published,
    Adopted(AdoptedRun),
}

/// Which conversions a start may run. A person's own start has approved what the plan said; the restart that follows an engine
/// update has not approved anything, so it runs no conversion at all, except the one the documentation names: PolyStrata's
/// tokenizer (about 14 MB, a few seconds), which that engine makes again at its first start after an update by itself.
/// A request-driven start (management load, auto-load) has approved nothing either, but for a stronger reason: it must never
/// convert or install anything, so it runs only when the derived files are already ready ([`Conversions::ReadyOnly`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Conversions {
    Approved,
    SmallRebuildOnly,
    /// Nothing left to make: refuse a plan whose derived files are not ready instead of converting them.
    ReadyOnly,
}

struct Restart {
    bench_settings: (String, serde_json::Value),
    adapter: Arc<dyn EngineAdapter>,
    model: ModelFiles,
    opts: LaunchOptions,
    preset: PresetId,
    hw: HardwareFacts,
    ready_timeout: std::time::Duration,
    origin: LoadOrigin,
}

/// Who started the model that is running. Only a model the gateway started for a request ([`LoadOrigin::Auto`])
/// is ever stopped by the idle timer; a model somebody loaded by hand stays until they stop it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoadOrigin {
    Manual,
    Auto,
}

/// What the loaded model is: enough to say which model, engine build, options and PC a measurement belongs to.
#[derive(Debug, Clone, serde::Serialize)]
pub struct RunInfo {
    pub engine: EngineId,
    pub build: BuildRef,
    /// Source commit of the engine build when it is known.
    pub commit: Option<String>,
    pub model_name: String,
    /// The first (or only) GGUF file.
    pub model_path: std::path::PathBuf,
    /// The library id (`owner/repo/revision/file.gguf`) this instance was resolved from, when
    /// known. Used only to recover an allowlisted public benchmark identity when an adopted
    /// runner loads its content-store copy; never serialized with RunInfo.
    #[serde(skip)]
    pub model_library_id: Option<String>,
    pub options: LaunchOptions,
    pub preset: PresetId,
    pub hardware: HardwareFacts,
    pub origin: LoadOrigin,
    pub port: u16,
    pub alias: String,
    /// The supervisor's id of the engine process (`InstanceStatus::id`): a metrics state event names it, so a late
    /// event of this instance cannot be taken for its successor's. It never repeats.
    pub instance: String,
    /// When the model became ready, milliseconds since 1970 UTC.
    pub ready_ms: i64,
    /// Which instance this is: every start that becomes ready gets the next number. A caller that decides
    /// something about "the model I looked at" (the idle timer) passes it back to [`EngineHost::stop_if_generation`],
    /// so a model that replaced it in between is left alone.
    pub generation: u64,
}

/// One model the desktop's instance registry started and this host published on `/v1`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptedRun {
    /// The host-wide publication generation (`RunInfo::generation`) assigned to this takeover.
    pub generation: u64,
    /// The registry alias whose runner owns the process (the model alias can differ).
    pub alias: String,
    /// The runner launch generation (`InstanceView::generation`) that was published.
    pub runner_generation: u64,
    /// The exact runner value's stable id; an alias removed and recreated has a different id,
    /// even when its numeric generation restarts at the same value.
    pub runner_id: u64,
}

impl AdoptedRun {
    pub fn runner_token(&self) -> RunnerToken {
        RunnerToken { runner_id: self.runner_id, generation: self.runner_generation }
    }
}

/// The unique instance id of an adopted publication, shared by `RunInfo::instance`, the metrics
/// state and the desktop page token so late events of an older publication cannot match a newer one.
pub fn adopted_instance_id(alias: &str, runner_generation: u64, generation: u64) -> String {
    format!("adopted:{alias}:{runner_generation}:{generation}")
}

/// Why a published model stopped being served, sent with the generation it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    /// The engine process exited on its own; `exit_code` is what the supervisor saw, when it saw one.
    /// `detail` is the engine's own last `error:` line from its log when it wrote one, and
    /// `run_dir` the folder holding that log: a crash after a successful start is shown with
    /// the engine's words, not only its exit code.
    Crashed { exit_code: Option<i32>, detail: Option<String>, run_dir: Option<std::path::PathBuf> },
    /// It was stopped on request (a person, the management API, the idle timer).
    Stopped,
    /// Another model was started in its place.
    Replaced,
}

/// The terminal reason a runner event gives for the publication of `adopted_generation`, or
/// `None` while that launch is still the runner's live/published one. Events of an older runner
/// generation are ignored (late old events); a newer generation or a terminal event means the
/// adopted launch ended.
pub fn adopted_ended_reason(event: &RunnerEvent, adopted_generation: u64) -> Option<Ended> {
    let view = match event {
        RunnerEvent::Starting { view }
        | RunnerEvent::Running { view }
        | RunnerEvent::Crashed { view }
        | RunnerEvent::Stopped { view }
        | RunnerEvent::Restarting { view, .. }
        | RunnerEvent::CleanupStuck { view } => view,
    };
    if view.generation < adopted_generation {
        return None;
    }
    match event {
        RunnerEvent::Crashed { view } => Some(Ended::Crashed {
            exit_code: view.last_exit_code,
            detail: view.last_exit_line.clone(),
            run_dir: view.run_dir.clone(),
        }),
        RunnerEvent::Stopped { .. } => Some(Ended::Stopped),
        // CleanupStuck means the tree has not emptied yet (a failed stop / deferred relaunch);
        // it is not the confirmed exit that ends the publication. A real crash/stop/relaunch
        // follows as its own terminal event.
        RunnerEvent::CleanupStuck { .. } => None,
        RunnerEvent::Restarting { view, .. }
        | RunnerEvent::Starting { view }
        | RunnerEvent::Running { view }
            if view.generation > adopted_generation =>
        {
            if view.last_exit_code.is_some() || view.last_exit_line.is_some() {
                Some(Ended::Crashed {
                    exit_code: view.last_exit_code,
                    detail: view.last_exit_line.clone(),
                    run_dir: view.run_dir.clone(),
                })
            } else {
                Some(Ended::Replaced)
            }
        }
        _ => None,
    }
}

/// What [`EngineHost::running_watch`] carries: the model the host serves now (its generation, origin and options), and the
/// last end the host knows, with the generation it belongs to. A generation ends before a newer one is published, so a
/// reader that only sees the newest value can still tell that an older instance it showed is gone — and why: `last_end`
/// survives later publishes and is replaced only by the next end. `seq` goes up with every value, so a reader can order
/// what it sees.
#[derive(Debug, Clone)]
pub struct Published {
    /// Goes up with every value the host sends.
    pub seq: u64,
    /// The generation this value is about (the one served, or the one that ended).
    pub generation: u64,
    /// The model being served, while this value says one is.
    pub run: Option<RunInfo>,
    /// The last end the host knows: the generation that ended and why. Kept when a newer generation is published, and
    /// replaced only by the next end, so a reader that arrives after both values still learns why the older one ended.
    pub last_end: Option<(u64, Ended)>,
}

/// What the host keeps across the values it sends: the sequence number and the last end.
#[derive(Default)]
struct PublishState {
    seq: u64,
    last_end: Option<(u64, Ended)>,
}

/// Counts the instances that became ready in this process, whichever host made them: [`RunInfo::generation`] says which one a
/// caller looked at. It is shared by every host so that a host built again (the gateway moved) never hands out a number an
/// earlier host gave to another instance.
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(0);

/// What to do when the engine being updated is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IfRunning {
    /// Fail with Error::AlreadyRunning and change nothing.
    Refuse,
    /// Stop the instance, update, and start the same model again on whatever build is active then.
    StopUpdateRestart,
    /// Like [`StopUpdateRestart`](Self::StopUpdateRestart), but only for the instance with this
    /// [`RunInfo::generation`], the one the caller saw and the person agreed to stop. The check is made under the host's
    /// operation lock, so a model that started or replaced it since (an auto-load, a person) is never stopped: the update is
    /// refused with `Error::AlreadyRunning` and nothing changes.
    StopIfGeneration(u64),
}

/// The result of EngineHost::update_engine.
#[derive(Debug, Clone, serde::Serialize)]
pub struct UpdateAndRestart {
    pub update: Option<crate::update::UpdateReport>,
    /// The update itself could not start or was cancelled (plain words).
    pub update_error: Option<String>,
    /// The same adopted runner remained published throughout the deferred update.
    /// Restoring the active pointer does not mean the process was restarted.
    pub kept_running: bool,
    /// Whether the model was started again on the build the update made active (only when it was stopped for
    /// the update).
    pub restarted: Option<bool>,
    pub restart_error: Option<String>,
    /// The restart on the new build failed after the update had switched to it, so the switch was undone: the old
    /// active pointer and any in-place build records are back (`Some(true)`), or could not be fully put back
    /// (`Some(false)`, see `rollback_error`). `None` when nothing needed undoing. A completed undo reports the update
    /// as failed at step `restart`; an incomplete one keeps the update in place and names the failure.
    pub rolled_back: Option<bool>,
    pub rollback_error: Option<String>,
    /// After a rollback, whether the original model runs again on the old build.
    pub old_build_restarted: Option<bool>,
    pub old_build_restart_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RunReport {
    pub status: InstanceStatus,
    pub spec: LaunchSpec,
    pub explanation_steps: Vec<String>,
    pub native_messages: bool,
    /// Remarks for the user in plain words: RAM too low, a start that was retried with other settings.
    pub notes: Vec<String>,
    /// The effective launch options this run was published with (the resolved projector included),
    /// the same value as [`RunInfo::options`]: the desktop page records what the engine really got.
    pub options: LaunchOptions,
}

impl EngineHost {
    /// The typed standard-benchmark settings of the run named by `instance`, or `null` when
    /// that instance is unknown/stale/missing metadata. Also called by the loopback and
    /// supervisor switch integration tests.
    #[doc(hidden)]
    pub async fn bench_settings(&self, instance: &str) -> serde_json::Value {
        let from_last_switch = self
            .last_switch
            .lock()
            .unwrap()
            .as_ref()
            .filter(|r| r.bench_settings.0 == instance)
            .map(|r| r.bench_settings.1.clone());
        if let Some(value) = from_last_switch {
            // The restart record stays intact for `update_engine`; expose its settings only while
            // that exact supervisor publication is still the live one. A stop/crash or an adopted
            // takeover must read as missing instead of serving the ended launch's settings.
            let live = {
                let _serial = self.publication.lock().unwrap_or_else(|p| p.into_inner());
                self.running()
                    .is_some_and(|run| run.instance == instance)
                    && self.adopted_run().is_none()
            };
            return if live { value } else { serde_json::Value::Null };
        }
        // An adopted registry run on #368 has no supervisor Restart record. Its effective
        // settings come from the registry entry's recorded start, bound to the exact runner
        // generation and port that is published now; a stale or missing record stays missing.
        let Some(adopted) = self.adopted_run() else {
            return serde_json::Value::Null;
        };
        let Some(run) = self.running() else {
            return serde_json::Value::Null;
        };
        if run.instance != instance || run.generation != adopted.generation {
            return serde_json::Value::Null;
        }
        let registry = self
            .adopted_registry
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let Some(registry) = registry else {
            return serde_json::Value::Null;
        };
        registry
            .started_bench_settings(&adopted.alias, adopted.runner_token(), run.port)
            .await
            .unwrap_or(serde_json::Value::Null)
    }

    /// Publishes a run for the loopback standard-benchmark test without starting a real engine.
    #[cfg(test)]
    pub(crate) fn publish_running_for_test(&self, info: RunInfo) {
        self.publish_running(info);
    }

    /// Must be called inside a Tokio runtime: it starts a small task that detaches the gateway
    /// from an engine that crashed, so clients get "no model is running" instead of a refused
    /// connection.
    pub fn new(library: Library, gateway: Gateway) -> Self {
        let metrics = MetricsService::start(MetricsConfig::for_library(&library))
            // a library folder that cannot be written must not stop the app: keep the numbers in memory
            .or_else(|_| MetricsService::start(MetricsConfig::default()))
            .expect("the metrics sampler thread could not be started");
        Self::with_metrics(library, gateway, metrics)
    }

    /// Like [`EngineHost::new`] with a metrics service you configured (interval, retention, GPU source).
    pub fn with_metrics(library: Library, gateway: Gateway, metrics: MetricsService) -> Self {
        let supervisor = Supervisor::new(library.clone());
        let mut events = supervisor.subscribe();
        let backend = gateway.backend_handle();
        metrics.set_pid_source(supervisor.pid_source());
        gateway.set_metrics(Some(metrics.clone()));
        let m = metrics.clone();
        let running: Arc<std::sync::Mutex<Option<RunInfo>>> = Arc::new(std::sync::Mutex::new(None));
        let (running_tx, running_keep) = tokio::sync::watch::channel(Published { seq: 0, generation: 0, run: None, last_end: None });
        let running_ev = running.clone();
        let running_tx_ev = running_tx.clone();
        let publish = Arc::new(std::sync::Mutex::new(PublishState::default()));
        let publish_ev = publish.clone();
        let adopted: Arc<StdMutex<Option<AdoptedRun>>> = Arc::new(StdMutex::new(None));
        let adopted_ev = adopted.clone();
        let publication: Arc<StdMutex<()>> = Arc::new(StdMutex::new(()));
        let publication_ev = publication.clone();
        // Supervisor events and publication changes are serialized by the same host publication
        // lock, and metrics events are scoped to the exact supervisor instance id. A late
        // supervisor Started/Ready/Crashed/Stopped after an adopted takeover can therefore
        // never clear the adopted publication or rewrite the adopted run's metrics state.
        tokio::spawn(async move {
            while let Ok(ev) = events.recv().await {
                let _serial = publication_ev.lock().unwrap_or_else(|p| p.into_inner());
                let adopted_present = adopted_ev.lock().unwrap_or_else(|p| p.into_inner()).is_some();
                match ev {
                    EngineEvent::Started { status } => {
                        let running_allows = running_ev.lock().unwrap().as_ref().is_none_or(|i| i.instance == status.id);
                        if !adopted_present && running_allows {
                            m.engine_started(&status);
                        }
                    }
                    EngineEvent::Ready { status } => {
                        if !adopted_present {
                            m.engine_supervisor_ready(&status.id);
                        }
                    }
                    EngineEvent::Crashed { status } => {
                        let (code, tail) = match &status.state {
                            crate::supervisor::InstanceState::Crashed { exit_code, log_tail } => (*exit_code, log_tail.clone()),
                            _ => (None, String::new()),
                        };
                        let detail = crate::error::last_engine_error_line(&tail);
                        let cleared = if adopted_present {
                            false
                        } else {
                            let mut r = running_ev.lock().unwrap();
                            let is_adopted = r.as_ref().is_some_and(|i| {
                                adopted_ev.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|a| a.generation == i.generation)
                            });
                            if !is_adopted && r.as_ref().is_some_and(|i| i.port == status.port && i.instance == status.id) {
                                let info = r.take().expect("just checked");
                                let why = Ended::Crashed { exit_code: code, detail, run_dir: Some(status.run_dir.clone()) };
                                let mut st = publish_ev.lock().unwrap();
                                st.seq += 1;
                                st.last_end = Some((info.generation, why));
                                let _ = running_tx_ev.send(Published { seq: st.seq, generation: info.generation, run: None, last_end: st.last_end.clone() });
                                true
                            } else {
                                false
                            }
                        };
                        if cleared {
                            backend.clear_if_port(status.port);
                        }
                        if !adopted_present {
                            m.engine_supervisor_error(&status.id, format!("the engine exited (exit code {})", code.map_or("unknown".to_string(), |c| c.to_string())));
                        }
                    }
                    EngineEvent::Stopped { status } => {
                        if !adopted_present {
                            let mut r = running_ev.lock().unwrap();
                            let is_adopted = r.as_ref().is_some_and(|i| {
                                adopted_ev.lock().unwrap_or_else(|p| p.into_inner()).as_ref().is_some_and(|a| a.generation == i.generation)
                            });
                            if !is_adopted && r.as_ref().is_some_and(|i| i.port == status.port && i.instance == status.id) {
                                let info = r.take().expect("just checked");
                                let mut st = publish_ev.lock().unwrap();
                                st.seq += 1;
                                st.last_end = Some((info.generation, Ended::Stopped));
                                let _ = running_tx_ev.send(Published { seq: st.seq, generation: info.generation, run: None, last_end: st.last_end.clone() });
                            }
                            drop(r);
                            m.engine_supervisor_stopped(&status.id);
                        }
                    }
                }
            }
        });
        Self {
            supervisor,
            library,
            gateway,
            metrics,
            last_switch: std::sync::Mutex::new(None),
            running,
            running_tx,
            _running_keep: running_keep,
            publish,
            adopted,
            adopted_registry: StdMutex::new(None),
            publication,
            op: tokio::sync::Mutex::new(()),
            gates: Default::default(),
            free_ram_override: Default::default(),
            hardware_refresh_override: Default::default(),
        }
    }

    /// Test override of the fresh hardware facts a replacement start reads after it has
    /// stopped the old resident. `None` reads the machine for real.
    #[doc(hidden)]
    pub fn set_hardware_refresh_override(&self, v: Option<HardwareFacts>) {
        *self.hardware_refresh_override.lock().unwrap_or_else(|p| p.into_inner()) = v;
    }

    /// Hardware facts for the successor launch, read after the previous resident has stopped so
    /// its VRAM is no longer counted as occupied. The GPU roster must match the pre-stop facts
    /// (same cards and total memory); if it does not (a failed/partial probe), the pre-stop roster
    /// is kept with free memory unknown so the engine decides instead of a wrong CPU fallback or
    /// stale budget. A machine with no GPUs keeps its facts unchanged.
    #[doc(hidden)]
    pub fn hardware_after_stop(&self, before: &HardwareFacts) -> HardwareFacts {
        if before.gpus.is_empty() {
            return before.clone();
        }
        let after = match self.hardware_refresh_override.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            Some(h) => h,
            None => HardwareFacts::probe_basic(),
        };
        let same_roster = before.gpus.len() == after.gpus.len()
            && before.gpus.iter().zip(&after.gpus).all(|(a, b)| {
                a.name == b.name && a.vendor == b.vendor && a.vram_total_mib == b.vram_total_mib
            });
        if same_roster {
            after
        } else {
            let mut fallback = before.clone();
            for g in &mut fallback.gpus {
                g.vram_free_mib = None;
            }
            fallback
        }
    }

    /// Replaces the free-RAM read the start floor makes (`Some(None)`: the system will not say; `None`: read it
    /// for real). For tests.
    #[doc(hidden)]
    pub fn set_free_ram_override(&self, v: Option<Option<u64>>) {
        *self.free_ram_override.lock().unwrap() = v;
    }

    /// Registers the registry that can stop an adopted registry runner by its exact alias,
    /// runner id and launch generation before a switch may start a successor.
    pub fn set_adopted_registry(&self, registry: Option<InstanceRegistry>) {
        *self.adopted_registry.lock().unwrap_or_else(|p| p.into_inner()) = registry;
    }

    /// Stops the exact adopted runner this publication names, or refuses with a structured
    /// conflict while keeping the publication, gateway route, process, port and model locks.
    async fn stop_adopted(&self, adopted: &AdoptedRun, why: Ended) -> Result<()> {
        let registry = self.adopted_registry.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(registry) = registry else {
            return Err(adopted_stop_refusal(format!(
                "the adopted instance {:?} is still published on this host and no exact stop path is available; stop it before starting another model",
                adopted.alias
            )));
        };
        match registry.stop_generation(&adopted.alias, adopted.runner_token()).await {
            Ok(outcome) if outcome.error.is_none() => {
                // The registry confirmed the tree empty and released the process, port and locks.
                // Clear only this exact publication generation; a late stop event is a no-op.
                self.clear_adopted_generation(adopted.generation, why);
                Ok(())
            }
            Ok(outcome) => match outcome.error.expect("checked above") {
                RunnerFailure::Refused { detail } => {
                    // A concurrent restart/recreation replaced the runner: leave the newer process
                    // untouched, clear only this stale publication generation, and refuse the switch
                    // so the newer launch is not overwritten under its owner.
                    self.clear_adopted_generation(adopted.generation, Ended::Replaced);
                    Err(adopted_stop_refusal(format!("instance {:?} was replaced while switching: {detail}", adopted.alias)))
                }
                other => Err(adopted_stop_refusal(format!(
                    "instance {:?} could not be stopped: {}",
                    adopted.alias,
                    other.detail()
                ))),
            },
            Err(e) => Err(adopted_stop_refusal(format!(
                "instance {:?} could not be stopped: {}",
                adopted.alias, e.message
            ))),
        }
    }

    /// Stop only this publication under the operation guard, after successor validation.
    pub async fn stop_adopted_for_switch(&self, adopted: &AdoptedRun) -> Result<()> {
        self.stop_adopted(adopted, Ended::Replaced).await
    }

    /// Refuse a switch while a registry runner that is not already a published route still owns a
    /// process/port/model lock (for example a start whose library changed during launch and whose
    /// cleanup returned `CleanupStuck`, so it was never adopted). Ignoring it would start a second
    /// model beside the live tree. Published instances (the current adopted publication is stopped
    /// exactly below; unrelated routed instances are allowed) do not block.
    async fn refuse_pending_registry_switch(&self) -> Result<()> {
        self.check_pending_registry(self.adopted_run().map(|a| a.alias)).await
    }

    /// A routed start leaves unrelated live routes alone. Unlike switch_locked,
    /// it will not retry an adopted stop, so no pending cleanup may be skipped.
    pub async fn check_workbench_switch(&self) -> Result<()> {
        self.check_pending_registry(None).await
    }

    /// Caller holds the host operation guard and has prepared a routed successor.
    pub async fn stop_supervised_for_workbench(&self, expected: Option<u64>) -> Result<()> {
        if self.adopted_run().is_some() || self.running().map(|r| r.generation) != expected {
            return Err(adopted_stop_refusal("the resident changed during preparation".into()));
        }
        match self.supervisor.stop().await {
            Ok(_) | Err(crate::error::Error::NotRunning) => {}
            Err(e) => return Err(e),
        }
        let _serial = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        if self.running().is_some_and(|r| Some(r.generation) != expected) {
            return Err(adopted_stop_refusal("the resident changed during stop".into()));
        }
        self.gateway.set_backend(None);
        self.end_running_locked(Ended::Replaced);
        Ok(())
    }

    async fn check_pending_registry(&self, adopted_alias: Option<String>) -> Result<()> {
        let registry = self.adopted_registry.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let Some(registry) = registry else { return Ok(()); };
        for inst in registry.list().await {
            let v = &inst.view;
            if v.is_published() {
                continue;
            }
            let holds_tree = v.cleanup_stuck
                || v.pid.is_some()
                || matches!(v.state, RunnerState::Starting | RunnerState::Running | RunnerState::Stopping);
            if !holds_tree {
                continue;
            }
            if adopted_alias.as_ref().is_some_and(|a| a.eq_ignore_ascii_case(&inst.definition.alias)) {
                continue;
            }
            return Err(adopted_stop_refusal(format!(
                "instance {:?} is {} and still owns its process and model locks; stop it and wait for its cleanup before starting another model",
                inst.definition.alias,
                v.state.as_str()
            )));
        }
        Ok(())
    }

    /// The engine's own free-RAM figure, as a note for the report. It is a note and never a refusal: PolyStrata maps a table of
    /// about 11.5 GB and the pages of a mapping are file-backed and clean, so the OS can drop them under pressure and the
    /// engine can read them back from disk (audit row 22). Plinth says what it knows; the engine decides whether it runs.
    /// Every way of starting a model goes through [`switch_locked`](Self::switch_locked), so the desktop, the CLI, the
    /// management API and auto-load all see the same note. A figure that cannot be read says nothing at all.
    fn ram_floor_note(&self, engine: EngineId, hw: &HardwareFacts) -> Option<String> {
        let needed = crate::fit::ram_floor(engine)?;
        let now = match *self.free_ram_override.lock().unwrap() {
            Some(v) => v,
            None => HardwareFacts::probe_free_ram(),
        };
        let free = match (now, hw.ram_free_bytes) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }?;
        (free < needed).then(|| {
            format!(
                "{} maps a table of about {:.1} GB and {:.1} GB of free RAM was read: below the {:.1} GB the verified run had. It pages from disk instead of refusing.",
                engine.label(),
                needed as f64 / 1e9,
                free as f64 / 1e9,
                needed as f64 / 1e9
            )
        })
    }

    /// Registers a pause point for the next time the host reaches `point`. For tests; see [`Gate`].
    #[doc(hidden)]
    pub fn gate(&self, point: &'static str) -> Arc<Gate> {
        let g = Gate::new();
        self.gates.lock().unwrap().insert(point, g.clone());
        g
    }

    /// Where a test can stop the host (a no-op when no gate is registered for `point`).
    pub(crate) async fn sync_point(&self, point: &'static str) {
        let g = self.gates.lock().unwrap().remove(point);
        if let Some(g) = g {
            g.pass().await;
        }
    }

    /// The model that is loaded now (`None` while nothing runs, while one is loading, and after a crash).
    pub fn running(&self) -> Option<RunInfo> {
        self.running.lock().unwrap().clone()
    }

    /// Publishes a model that the desktop's instance registry started, so the monitor, the speed test
    /// and `/v1` see exactly what a start made through this host publishes. Returns the fresh
    /// host-wide publication generation used to match later clear events.
    pub fn adopt_run(&self, info: RunInfo) -> u64 {
        self.adopt_run_for(info, 0)
    }

    /// Like [`adopt_run`](Self::adopt_run), recording the registry runner generation that owns
    /// the process so a stop can target exactly that launch and a same-alias replacement is left
    /// alone.
    pub fn adopt_run_for(&self, info: RunInfo, runner_generation: u64) -> u64 {
        self.publish_adopted(info, runner_generation, 0, None)
    }

    /// Publishes an adopted run and subscribes to its registry runner lifecycle, clearing the host
    /// publication and `/v1` backend when that exact runner generation ends (crash, stop, relaunch
    /// or a newer generation). Returns `None` when the runner is already no longer published.
    pub fn adopt_runner_run(
        self: &Arc<Self>,
        info: RunInfo,
        runner_generation: u64,
        runner: Arc<InstanceRunner>,
        events: tokio::sync::broadcast::Receiver<RunnerEvent>,
    ) -> Option<u64> {
        let (view, token) = runner.view_with_token();
        if !view.is_published() || token.generation != runner_generation {
            return None;
        }
        let publication_generation = self.publish_adopted(info, runner_generation, token.runner_id, view.pid);
        self.watch_adopted(runner_generation, publication_generation, runner, events);
        Some(publication_generation)
    }

    /// Called only inside LiveGeneration::consume, with the runner state already held.
    /// Never re-enter the runner here. The operation guard serializes desktop commands;
    /// this separate publication guard also excludes asynchronous exit callbacks.
    pub(crate) fn adopt_confirmed(
        self: &Arc<Self>, registry: &InstanceRegistry, info: RunInfo, expected: Option<u64>,
        runner: Arc<InstanceRunner>, token: RunnerToken, pid: u32,
    ) -> Option<u64> {
        let attached = self.adopted_registry.lock().ok()?;
        if !attached.as_ref()?.same_registry(registry) {
            return None;
        }
        let _serial = self.publication.lock().ok()?;
        if self.running().map(|r| r.generation) != expected {
            return None;
        }
        if let Some(ad) = self.adopted_run().filter(|ad| ad.runner_token() == token && ad.alias == info.alias) {
            return Some(ad.generation);
        }
        let events = runner.subscribe();
        let generation = self.publish_adopted_locked(info, token.generation, token.runner_id, Some(pid));
        self.watch_adopted(token.generation, generation, runner, events);
        Some(generation)
    }

    fn watch_adopted(
        self: &Arc<Self>, runner_generation: u64, publication_generation: u64,
        runner: Arc<InstanceRunner>, mut events: tokio::sync::broadcast::Receiver<RunnerEvent>,
    ) {
        let host = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(ev) => {
                        if let Some(why) = adopted_ended_reason(&ev, runner_generation) {
                            host.clear_adopted_generation(publication_generation, why);
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        let v = runner.view();
                        let live = v.generation == runner_generation && v.is_published();
                        if !live {
                            let why = if v.generation > runner_generation {
                                Ended::Replaced
                            } else if v.state == RunnerState::Failed {
                                Ended::Crashed {
                                    exit_code: v.last_exit_code,
                                    detail: v.last_exit_line.clone(),
                                    run_dir: v.run_dir.clone(),
                                }
                            } else {
                                Ended::Stopped
                            };
                            host.clear_adopted_generation(publication_generation, why);
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        host.clear_adopted_generation(publication_generation, Ended::Stopped);
                        break;
                    }
                }
            }
        });
    }

    /// The adopted registry publication this host currently serves, if any.
    pub fn adopted_run(&self) -> Option<AdoptedRun> {
        let r = self.running.lock().unwrap();
        let adopted = self.adopted.lock().unwrap().clone();
        adopted.filter(|a| r.as_ref().is_some_and(|i| i.generation == a.generation))
    }

    /// Clears the adopted publication with this host publication generation, and its matching
    /// `/v1` backend, only when that generation is still the current adopted publication.
    pub fn clear_adopted_generation(&self, generation: u64, why: Ended) -> bool {
        let _serial = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        let ended_instance = {
            let r = self.running.lock().unwrap();
            let a = self.adopted.lock().unwrap();
            match (r.as_ref(), a.as_ref()) {
                (Some(info), Some(ad)) if info.generation == generation && ad.generation == generation => Some(info.instance.clone()),
                _ => None,
            }
        };
        let Some(instance) = ended_instance else {
            return false;
        };
        self.end_running_locked(why.clone());
        self.gateway.clear_backend_if_generation(generation);
        match &why {
            Ended::Crashed { detail, .. } => {
                self.metrics.engine_adopted_error(&instance, detail.clone().unwrap_or_else(|| "the engine exited".to_string()));
            }
            Ended::Stopped | Ended::Replaced => self.metrics.engine_adopted_stopped(&instance),
        }
        true
    }

    /// Clears an adopted publication only when it belongs to `alias` and the exact runner
    /// identity/generation pair. A newer same-alias launch or a recreated runner is untouched.
    pub fn clear_adopted_alias_generation(&self, alias: &str, token: RunnerToken, why: Ended) -> bool {
        let generation = {
            let a = self.adopted.lock().unwrap();
            a.as_ref()
                .filter(|ad| {
                    ad.alias.eq_ignore_ascii_case(alias)
                        && ad.runner_generation == token.generation
                        && ad.runner_id == token.runner_id
                })
                .map(|ad| ad.generation)
        };
        generation.is_some_and(|g| self.clear_adopted_generation(g, why))
    }

    /// Clears the model published for an instance that was stopped outside this host, so `/v1`, the monitor and
    /// the speed test stop reporting a model that no longer runs. Also detaches the tagged adopted
    /// backend when the cleared publication was the adopted one.
    pub fn clear_run(&self) {
        let _serial = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        let (generation, adopted_instance) = {
            let r = self.running.lock().unwrap();
            let a = self.adopted.lock().unwrap();
            match r.as_ref() {
                Some(info) if a.as_ref().is_some_and(|ad| ad.generation == info.generation) => {
                    (Some(info.generation), Some(info.instance.clone()))
                }
                Some(info) => (Some(info.generation), None),
                None => (None, None),
            }
        };
        self.end_running_locked(Ended::Stopped);
        if let Some(g) = generation {
            self.gateway.clear_backend_if_generation(g);
        }
        if let Some(instance) = adopted_instance {
            self.metrics.engine_adopted_stopped(&instance);
        }
    }

    /// Receives [`Published`] when the host publishes a model, and when the model of a generation ends — with the reason
    /// and the generation it belongs to, in the value that clears it and in the later values (`last_end`). The metrics
    /// service can report `Ready` before the publish (the native-API probe comes first), so a caller that follows the
    /// metrics events must not read the origin once and give up: this changes when the publish happens and carries what
    /// the metrics service cannot say (the origin, and why a crash ended it).
    pub fn running_watch(&self) -> tokio::sync::watch::Receiver<Published> {
        self.running_tx.subscribe()
    }

    /// Publishes an adopted run with a fresh host-wide generation and tags its gateway backend
    /// with that generation. Any previous publication ends as `Replaced` first.
    fn publish_adopted(&self, info: RunInfo, runner_generation: u64, runner_id: u64, pid: Option<u32>) -> u64 {
        let _serial = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        self.publish_adopted_locked(info, runner_generation, runner_id, pid)
    }

    fn publish_adopted_locked(&self, mut info: RunInfo, runner_generation: u64, runner_id: u64, pid: Option<u32>) -> u64 {
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::SeqCst) + 1;
        info.generation = generation;
        // Every adopted publication names a unique instance id: the page token, metrics state
        // and monitor checks all compare this exact identity, so an earlier same-alias run's late
        // events never match the replacement.
        info.instance = adopted_instance_id(&info.alias, runner_generation, generation);
        self.end_running_locked(Ended::Replaced);
        {
            let mut r = self.running.lock().unwrap();
            let mut a = self.adopted.lock().unwrap();
            *a = Some(AdoptedRun {
                generation,
                alias: info.alias.clone(),
                runner_generation,
                runner_id,
            });
            *r = Some(info.clone());
        }
        {
            let mut st = self.publish.lock().unwrap();
            st.seq += 1;
            let _ = self.running_tx.send(Published {
                seq: st.seq,
                generation,
                run: Some(info.clone()),
                last_end: st.last_end.clone(),
            });
        }
        self.gateway.set_backend_tagged(
            Some(ActiveBackend {
                port: info.port,
                alias: info.alias.clone(),
                native_messages: false,
                engine: Some(info.engine),
            }),
            Some(generation),
        );
        self.metrics.engine_adopted_ready(info.engine, &info.alias, &info.instance, pid, info.port);
        generation
    }

    /// Records the model the host serves now and tells the watchers of [`running_watch`](Self::running_watch).
    fn publish_running(&self, info: RunInfo) {
        let _serial = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        self.publish_running_locked(info);
    }

    /// The body of [`publish_running`](Self::publish_running) for a caller already holding `publication`.
    fn publish_running_locked(&self, info: RunInfo) {
        {
            let mut r = self.running.lock().unwrap();
            *self.adopted.lock().unwrap() = None;
            *r = Some(info.clone());
        }
        let mut st = self.publish.lock().unwrap();
        st.seq += 1;
        let _ = self.running_tx.send(Published { seq: st.seq, generation: info.generation, run: Some(info), last_end: st.last_end.clone() });
    }

    /// Clears the published model and tells the watchers why its generation ended. A stop or a replacement ends the
    /// generation; a crash is ended by the supervisor's crash event (see [`EngineHost::with_metrics`]).
    fn end_running(&self, why: Ended) {
        let _serial = self.publication.lock().unwrap_or_else(|p| p.into_inner());
        self.end_running_locked(why);
    }

    fn end_running_locked(&self, why: Ended) {
        let mut r = self.running.lock().unwrap();
        if let Some(info) = r.take() {
            {
                let mut a = self.adopted.lock().unwrap();
                if a.as_ref().is_some_and(|ad| ad.generation == info.generation) {
                    *a = None;
                }
            }
            let mut st = self.publish.lock().unwrap();
            st.seq += 1;
            st.last_end = Some((info.generation, why));
            let _ = self.running_tx.send(Published { seq: st.seq, generation: info.generation, run: None, last_end: st.last_end.clone() });
        }
    }

    /// Engine events (started, ready, crashed, stopped) as they happen.
    pub fn events(&self) -> tokio::sync::broadcast::Receiver<EngineEvent> {
        self.supervisor.subscribe()
    }

    /// Stops the resident instance (if any), prepares and starts the model, waits until it is
    /// healthy, then points the gateway at it. The gateway address never changes.
    pub async fn switch_to(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        sink: &dyn Progress,
    ) -> Result<RunReport> {
        self.switch_to_with(adapter, model, opts, preset, hw, start, sink, LoadOrigin::Manual, None).await
    }

    /// [`switch_to`](Self::switch_to) for a caller that made its estimate (the engine choice, the fit check, the headers it read) from
    /// files opened before the Host took its locks: `estimated` are those files' identities. Under its shared locks the Host compares
    /// them with the files the locks hold and refuses with [`Code::PlanInputChanged`](plinth_core::msg::Code) if a same-name
    /// replacement happened in between, instead of starting the new file on the old estimate.
    ///
    /// This entry point is a person's own start (the CLI's `plinth run`): conversion is allowed, under the plan's write cap,
    /// because the person asked for this engine on this model. A start nobody watched goes through
    /// [`switch_to_ready`](Self::switch_to_ready) instead.
    #[allow(clippy::too_many_arguments)]
    pub async fn switch_to_checked(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        sink: &dyn Progress,
        estimated: Option<&ResolvedInputs>,
    ) -> Result<RunReport> {
        self.switch_to_with(adapter, model, opts, preset, hw, start, sink, LoadOrigin::Manual, estimated).await
    }

    /// [`switch_to_with`](Self::switch_to_with) for a start nobody watched (the management API's load, auto-load): like
    /// a checked start, but nothing is converted or installed for it. The plan is re-made under the operation lock and
    /// refused with [`Code::NeedsPreparation`] when its derived files are not ready, so a request can never grow the library,
    /// hold the lock for a conversion, or replace the running model with a conversion that then fails. `origin` is recorded
    /// as with `switch_to_with` (the idle timer only ever stops [`LoadOrigin::Auto`]).
    #[allow(clippy::too_many_arguments)]
    pub async fn switch_to_ready(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        sink: &dyn Progress,
        origin: LoadOrigin,
        estimated: Option<&ResolvedInputs>,
    ) -> Result<RunReport> {
        self.sync_point("switch.requested").await;
        let _op = self.op.lock().await;
        self.sync_point("switch.locked").await;
        self.switch_locked(adapter, model, opts, preset, hw, start, sink, origin, Conversions::ReadyOnly, None, estimated, None).await
    }

    /// [`switch_to`](Self::switch_to) for a start whose plan a person approved: `approved` is the identity of the model files the
    /// plan that was shown stands for (a Qwen4 engine's prepare plan, see `PrepPlan::input_identity`). The host plans again inside
    /// its operation lock, from the files as they are at that moment, and holds that plan to `approved` before anything is prepared
    /// or started: files that are not the approved ones are refused with [`Code::PlanInputChanged`](plinth_core::msg::Code), and an
    /// approval that is not of content with [`Code::PlanInputsUnresolved`](plinth_core::msg::Code). `None` is a start nobody
    /// approved a plan for (the model list, the lifecycle): there is nothing to compare, and the start goes ahead as before.
    #[allow(clippy::too_many_arguments)]
    pub async fn switch_to_approved(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        approved: Option<&InputIdentity>,
        sink: &dyn Progress,
    ) -> Result<RunReport> {
        self.sync_point("switch.requested").await;
        let _op = self.op.lock().await;
        self.sync_point("switch.locked").await;
        self.switch_locked(adapter, model, opts, preset, hw, start, sink, LoadOrigin::Manual, Conversions::Approved, approved, None, None).await
    }

    /// Like [`switch_to_approved`](Self::switch_to_approved), also carrying the exact shard paths,
    /// sizes and SHA-256 digests an approved Prepare plan recorded. The host takes its operation
    /// lock, then the shard locks, and verifies every shard by full SHA-256 before it stops any
    /// healthy resident; the verified files are the ones the plan and launch use. A changed
    /// first/later shard, same-size replacement or changed row is refused with
    /// [`Code::PlanInputChanged`](plinth_core::msg::Code) while the resident stays published.
    #[allow(clippy::too_many_arguments)]
    pub async fn switch_to_approved_checked(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        approved: Option<&InputIdentity>,
        approved_shards: Option<&[ApprovedShard]>,
        sink: &dyn Progress,
    ) -> Result<RunReport> {
        self.sync_point("switch.requested").await;
        let _op = self.op.lock().await;
        self.sync_point("switch.locked").await;
        self.switch_locked(adapter, model, opts, preset, hw, start, sink, LoadOrigin::Manual, Conversions::Approved, approved, None, approved_shards).await
    }

    /// Pause point `switch.requested` before the host operation lock, for a desktop caller that
    /// takes [`operation`](Self::operation) itself and then calls
    /// [`switch_to_approved_under_operation`](Self::switch_to_approved_under_operation).
    #[doc(hidden)]
    pub async fn wait_switch_requested(&self) {
        self.sync_point("switch.requested").await;
    }

    /// Pause point `switch.locked` after the caller took [`operation`](Self::operation).
    #[doc(hidden)]
    pub async fn wait_switch_locked(&self) {
        self.sync_point("switch.locked").await;
    }

    /// The body of an approved switch for a caller that already holds [`operation`](Self::operation).
    /// It resolves and locks the files, verifies the approved shards by full SHA-256 before any
    /// resident is stopped, and launches the verified files. The caller must have reached
    /// [`wait_switch_requested`](Self::wait_switch_requested) before taking the operation lock and
    /// [`wait_switch_locked`](Self::wait_switch_locked) after taking it.
    #[allow(clippy::too_many_arguments)]
    #[doc(hidden)]
    pub async fn switch_to_approved_under_operation(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        approved: Option<&InputIdentity>,
        approved_shards: Option<&[ApprovedShard]>,
        sink: &dyn Progress,
    ) -> Result<RunReport> {
        self.switch_locked(adapter, model, opts, preset, hw, start, sink, LoadOrigin::Manual, Conversions::Approved, approved, None, approved_shards).await
    }

    /// [`switch_to`](Self::switch_to) that also records who started the model. The gateway's auto-load uses
    /// [`LoadOrigin::Auto`]; the idle timer only ever stops such a model.
    ///
    /// This is a person's explicit "run this one": it replaces whatever runs now. It takes the host's operation lock,
    /// so it never overlaps another start, switch or stop.
    #[allow(clippy::too_many_arguments)]
    pub async fn switch_to_with(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        sink: &dyn Progress,
        origin: LoadOrigin,
        estimated: Option<&ResolvedInputs>,
    ) -> Result<RunReport> {
        self.sync_point("switch.requested").await;
        let _op = self.op.lock().await;
        self.sync_point("switch.locked").await;
        self.switch_locked(adapter, model, opts, preset, hw, start, sink, origin, Conversions::Approved, None, estimated, None).await
    }

    /// The start for a request that named a model (auto-load): checks under the operation lock that nothing is
    /// running or loading, and refuses with 409 [`Code::AnotherModelRunning`](plinth_core::msg::Code) instead of
    /// stopping it. The caller's own look at "is anything running" happened earlier and may be out of date by
    /// now; this one cannot be. A crashed instance does not count as running.
    #[allow(clippy::too_many_arguments)]
    pub async fn switch_to_if_idle(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        sink: &dyn Progress,
        origin: LoadOrigin,
        estimated: Option<&ResolvedInputs>,
    ) -> Result<RunReport> {
        self.sync_point("start.requested").await;
        let _op = self.op.lock().await;
        self.sync_point("start.locked").await;
        // Without replace, a model that appeared meanwhile (here an adopted registry publication)
        // keeps running: refuse like any other running model, never stop it.
        if let Some(ad) = self.adopted_run() {
            return Err(crate::error::Error::another_model_running(&ad.alias));
        }
        if let Some(s) = self.supervisor.status().await {
            if !matches!(s.state, crate::supervisor::InstanceState::Crashed { .. }) {
                return Err(crate::error::Error::another_model_running(&s.alias));
            }
        }
        self.switch_locked(adapter, model, opts, preset, hw, start, sink, origin, Conversions::ReadyOnly, None, estimated, None).await
    }

    /// [`switch_to`](Self::switch_to) for the one start a *request* may make at the expense of the model that runs: a
    /// request named another model and switching on request is on (issue #240). It replaces what runs, under the same
    /// operation lock as every other start, switch and stop, so one switch runs at a time and no two loads overlap.
    /// Planning and preparing come before the stop: a request that cannot start leaves the running model alone. After
    /// the stop, a failure leaves nothing running and nothing locked, which the next request may start from.
    ///
    /// Nothing here looks at the gateway's request counters. The caller (the manager, [`crate::autoload`]) has already
    /// answered `409 switch_busy` when another request was in flight, and refuses every request that names another model
    /// for as long as this load is pending, so the only request that can be waiting is one for this very model.
    ///
    /// Like every request-driven start it converts nothing: a model that is not ready is refused before anything is stopped.
    #[allow(clippy::too_many_arguments)]
    pub async fn switch_to_on_request(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        sink: &dyn Progress,
        origin: LoadOrigin,
        estimated: Option<&ResolvedInputs>,
    ) -> Result<RunReport> {
        self.switch_to_ready(adapter, model, opts, preset, hw, start, sink, origin, estimated).await
    }

    /// The body of a start. The operation lock is held by the caller.
    #[allow(clippy::too_many_arguments)]
    async fn switch_locked(
        &self,
        adapter: Arc<dyn EngineAdapter>,
        model: &ModelFiles,
        opts: &LaunchOptions,
        preset: PresetId,
        hw: &HardwareFacts,
        start: &StartOptions,
        sink: &dyn Progress,
        origin: LoadOrigin,
        conversions: Conversions,
        approved: Option<&InputIdentity>,
        estimated: Option<&ResolvedInputs>,
        approved_shards: Option<&[ApprovedShard]>,
    ) -> Result<RunReport> {
        // The launch reads more than the shards: a vision projector and a draft model are part of the resolved set (see
        // `ResolvedInputs`), and every file of it is locked, its identity checked and its journals checked before anything is planned
        // or started. The planner and the launch use the set's options, so nothing re-resolves a projector or a draft model after this
        // point. A caller with no record (the update restart, a test) gets one built here: resolve, lock, and resolve again, so the
        // files it locks are the files it uses.
        let side = adapter.side_inputs();
        let (record, locks) = match estimated {
            Some(record) => {
                let locks = crate::mtp::lock_paths(&record.lock_paths())?;
                if let Some(why) = crate::mtp::start_refusal_for(&record.lock_paths()) {
                    return Err(crate::error::Error::Unsupported(why));
                }
                if let Err(why) = record.check(model) {
                    return Err(inputs_refusal(model, &why));
                }
                (None, locks)
            }
            None => {
                let mut built = None;
                for _ in 0..3 {
                    let candidate = ResolvedInputs::resolve(model, opts, side)?;
                    let locks = crate::mtp::lock_paths(&candidate.lock_paths())?;
                    if let Some(why) = crate::mtp::start_refusal_for(&candidate.lock_paths()) {
                        return Err(crate::error::Error::Unsupported(why));
                    }
                    if candidate.check(model).is_ok() {
                        built = Some((candidate, locks));
                        break;
                    }
                    drop(locks);
                }
                match built {
                    Some((record, locks)) => (Some(record), locks),
                    None => return Err(inputs_refusal(model, "they kept changing while the start resolved them")),
                }
            }
        };
        let inputs: &ResolvedInputs = record.as_ref().or(estimated).expect("one of them is set");
        // The record names what its engine reads (`SideInputs`): one resolved for another engine may leave out a projector or the parts
        // of a draft model, and the plan would resolve them again. Every caller builds the record for the adapter it starts, so this is
        // a guard against a wrong pairing of the two, not a user's choice.
        if inputs.side() != side {
            return Err(crate::error::Error::Unsupported(format!(
                "The files for this start were resolved for another engine, not {}; nothing was started. Load it again.",
                adapter.id().label()
            )));
        }
        // An approved Prepare plan is carried through the host operation lock and the model's
        // shared locks: every shard's full SHA-256 is verified here, before the plan reads
        // anything or any healthy resident is stopped. The verified shard file list is the one
        // the plan and launch below use, and the watch record lets the post-stop launch check
        // cheap identity/stat pairs without reading the whole model again during downtime.
        let approved_watch = match approved_shards {
            Some(approved) => Some(blocking(|| verify_approved_shards(model, approved)).map_err(|why| inputs_refusal(model, &why))?),
            None => None,
        };
        // The options the estimate, the plan and the launch use: the projector the set decided (an explicit file, or off when there
        // is none) and the draft model it decided. A projector that appears later is not picked up by the plan or the launch.
        let effective = inputs.options(opts);
        let opts = &effective;
        let mut start_locks = Some(locks);
        let preset = adapter
            .presets()
            .into_iter()
            .find(|p| p.id == preset)
            .ok_or_else(|| crate::error::Error::Unsupported(format!("{} has no preset {}", adapter.id(), preset.as_str())))?;
        // Plan and prepare first: a bad request must not stop the model that is running now. It is made under the locks taken above,
        // and it is made again from scratch for a retry, under that attempt's locks (see the loop). The final,
        // hardware-dependent launch spec and notes are built after a resident replacement has stopped, from
        // fresh facts (see below), so automatic GPU placement does not use the VRAM the outgoing model held.
        let (mut plan, mut prepared) = self.plan_and_prepare(&*adapter, model, opts, hw, approved, conversions, sink)?;

        // What this build can do is written down once per build (and, for a native pack, once per model): a build with no valid record gets
        // one now, before anything is stopped. It only reads and writes `plinth-caps.json` in the build's folder and runs the build's own
        // `--info`; whatever it cannot find out stays unknown, and an unknown never stops a start.
        {
            let (build, model_file) = (plan.build.clone(), model.shards.first().cloned());
            let _ = blocking(|| crate::caps::ensure_recorded(&self.library, &build, model_file.as_deref()));
        }
        if let Err(why) = inputs.check(model) {
            return Err(inputs_refusal(model, &why));
        }
        if let Some(watch) = &approved_watch {
            if let Err(why) = approved_watch_matches(watch) {
                return Err(inputs_refusal(model, &why));
            }
        }
        // The successor is planned and prepared (validated under its model locks). Only now stop
        // the adopted registry publication this host serves: on a failed cleanup the adoption,
        // gateway route, process, port and locks stay exactly as they are and nothing starts.
        // An unadopted runner still owning its tree (for example an unapproved cleanup-stuck
        // launch) also blocks the switch instead of letting a successor start beside it.
        let replaced_resident = self.running().is_some() || self.adopted_run().is_some();
        self.refuse_pending_registry_switch().await?;
        if let Some(ad) = self.adopted_run() {
            self.stop_adopted_for_switch(&ad).await?;
        }
        self.gateway.set_backend(None);
        self.end_running(Ended::Replaced);
        // A stop that did not confirm the old engine's job empty must not be followed by a start: its processes may still hold the
        // model. `NotRunning` is the one news that is fine (there was nothing to stop).
        match self.supervisor.stop().await {
            Ok(_) | Err(crate::error::Error::NotRunning) => {}
            Err(e) => return Err(e),
        }
        self.sync_point("switch.stopped").await;
        // The old resident is gone: rebuild the hardware-dependent spec, notes and retry spec from
        // current facts (fresh VRAM, including any other running instance's occupancy). Explicit
        // options and the effective card set stay in the adapter's own planner.
        let launch_hw = if replaced_resident { self.hardware_after_stop(hw) } else { hw.clone() };
        let mut spec = adapter.launch_spec(&prepared, &preset, &launch_hw);
        let mut notes = adapter.launch_notes(&prepared, &launch_hw);
        if let Some(n) = self.ram_floor_note(adapter.id(), &launch_hw) {
            notes.push(n);
        }
        let mut started = None;
        let mut last_error: Option<crate::error::Error> = None;
        let model_file = model.shards.first().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| model.name.clone());
        for attempt in 0..2 {
            // the progress estimate of the loading bar is worked out from how long loads of this file took before
            self.metrics.set_load_hint(&model_file, model.total_bytes);
            // Every attempt, first and retry alike: hold the shared locks, then refuse a file whose journal still waits for a replay,
            // then hold the plan to the approved content, and only then use a spec made from those files. A retry takes the locks
            // again (shared locks do not exclude the failed attempt's, which its exit watcher still owns) before anything is
            // re-read or re-planned, so maintenance can neither replace a file between the checks and the start nor leave a journal
            // the start never looks at. Nothing of the previous attempt's plan, preparation or spec is reused.
            let locks = match start_locks.take() {
                Some(l) => l,
                None => {
                    let locks = crate::mtp::lock_paths(&inputs.lock_paths())?;
                    if let Some(why) = crate::mtp::start_refusal_for(&inputs.lock_paths()) {
                        return Err(crate::error::Error::Unsupported(why));
                    }
                    if let Err(why) = inputs.check(model) {
                        return Err(inputs_refusal(model, &why));
                    }
                    let failure = last_error.as_ref().map(|e| e.to_string()).unwrap_or_default();
                    let (again_plan, again_prepared) = self.plan_and_prepare(&*adapter, model, opts, &launch_hw, approved, conversions, sink)?;
                    plan = again_plan;
                    prepared = again_prepared;
                    match adapter.retry_launch(&prepared, &preset, &launch_hw, &failure) {
                        Some((again, why)) => {
                            notes.push(why);
                            spec = again;
                        }
                        None => {
                            return Err(last_error.take().unwrap_or_else(|| crate::error::Error::StartFailed {
                                reason: "the engine was not started".into(),
                                log_tail: String::new(),
                                run_dir: None,
                            }))
                        }
                    }
                    locks
                }
            };
            // No full read after the stop: the approved content was streamed once under the lock
            // before downtime. The launch still checks the locked file identities and stat pairs
            // (and the other resolved inputs) right before the engine starts.
            if let Err(why) = inputs.check(model) {
                return Err(inputs_refusal(model, &why));
            }
            if let Some(watch) = &approved_watch {
                if let Err(why) = approved_watch_matches(watch) {
                    return Err(inputs_refusal(model, &why));
                }
            }
            let tried = match self.supervisor.start(&spec, start, locks).await {
                Ok(s) => match blocking(|| adapter.warm_up(&spec, start.ready_timeout)) {
                    Ok(()) => Ok(s),
                    Err(e) => {
                        // The engine answered /health and then refused (or exited on) the warm-up
                        // request: its own log tail -- the `error: ...` line it wrote as it went --
                        // and its run folder ride along, so the failure a person sees names the
                        // engine's words and where its log lives, not only Plinth's generic
                        // "refused its first request (HTTP 503)". The tail is read while the
                        // instance is still the supervisor's; `stop` only then takes it down, and a
                        // start that is retried re-reads nothing from this attempt (`retry_launch`
                        // gets the enriched failure, which still names the refused budget).
                        let tail = crate::supervisor::log_tail(&s.run_dir, 40);
                        let e = crate::error::enrich_start_failure(e, &s.run_dir, &tail);
                        let _ = self.supervisor.stop().await;
                        Err(e)
                    }
                },
                Err(e) => Err(e),
            };
            match tried {
                Ok(s) => {
                    started = Some(s);
                    break;
                }
                Err(e @ crate::error::Error::StartFailed { .. }) if attempt == 0 => {
                    // The failed attempt's instance is stopped before the retry takes its locks; whether a retry is possible at all
                    // is decided at the top of the next attempt, from the fresh plan and the failure that is remembered here. A stop
                    // that did not confirm the job empty refuses the retry: the old engine's processes may still hold the model.
                    match self.supervisor.stop().await {
                        Ok(_) | Err(crate::error::Error::NotRunning) => {}
                        Err(stop_error) => return Err(stop_error),
                    }
                    last_error = Some(e);
                }
                Err(e) => {
                    self.metrics.engine_error(first_line(&e));
                    return Err(e);
                }
            }
        }
        let status = started.ok_or_else(|| crate::error::Error::StartFailed { reason: "the engine was not started".into(), log_tail: String::new(), run_dir: None })?;
        // What the engine said about itself when it started (a facts line in its log) is the best evidence there is: record it.
        {
            let lines = crate::supervisor::startup_lines(&status.run_dir);
            let _ = blocking(|| crate::caps::record_startup(&self.library, &plan.build, &lines));
        }
        // From here on the start can fail or be dropped after the supervisor said ready: warm-up, the native API probe and publishing.
        // The guard stops the instance if that happens, so an engine nobody published never keeps running with the model's locks.
        let mut start_guard = StartStop::new(&self.supervisor, status.id.clone());
        // The engine is running now. A failure here (the access log cannot be opened) must stop it, not leave it running: the stop
        // reaps the process, and its exit watcher then lets go of the model's locks.
        if let Err(e) = self.gateway.set_access_log(Some(&status.run_dir.join("access.jsonl"))) {
            let _ = self.supervisor.stop().await;
            return Err(e);
        }
        self.sync_point("switch.probing").await;
        let native = gateway::probe_native_messages(spec.endpoint.port).await;
        // Publishing the backend and the running model is conditional on that instance still being the current, alive one: its exit
        // watcher records a crash under the supervisor's lock, and this check takes the same lock, so an engine that died during the
        // probe cannot be published as ready (there would be no second crash event to clean the records up again).
        // A registry adoption published while this switch was starting the successor (for example a desktop restart that ran
        // without taking the host operation lock) is an exact publication that must be stopped before the successor can replace it;
        // overwriting it silently would leave its process, port and model locks running with no owner. Check and publish under the
        // one publication lock so an adoption either comes before this check (we stop it and retry) or after the publish.
        let mut published = false;
        loop {
            let attempt = self
                .supervisor
                .publish_if_alive(&status.id, || {
                    let _serial = self.publication.lock().unwrap_or_else(|p| p.into_inner());
                    if let Some(ad) = self.adopted_run() {
                        return PublishAttempt::Adopted(ad);
                    }
                    self.gateway.set_backend(Some(ActiveBackend {
                        port: spec.endpoint.port,
                        alias: spec.endpoint.alias.clone(),
                        native_messages: native,
                        engine: Some(adapter.id()),
                    }));
                    *self.last_switch.lock().unwrap() = Some(Restart {
                        bench_settings: (status.id.clone(), crate::bench::launch_settings(&spec, opts)),
                        adapter: adapter.clone(), model: model.clone(), opts: opts.clone(), preset: preset.id, hw: launch_hw.clone(), ready_timeout: start.ready_timeout, origin });
                    self.publish_running_locked(RunInfo {
                        engine: plan.engine,
                        build: plan.build.build.clone(),
                        commit: plan.build.commit.clone(),
                        model_name: model.name.clone(),
                        model_path: model.shards.first().cloned().unwrap_or_default(),
                        model_library_id: None,
                        options: opts.clone(),
                        preset: preset.id,
                        hardware: launch_hw.clone(),
                        origin,
                        port: spec.endpoint.port,
                        alias: spec.endpoint.alias.clone(),
                        instance: status.id.clone(),
                        ready_ms: crate::metrics::now_ms(),
                        generation: NEXT_GENERATION.fetch_add(1, Ordering::SeqCst) + 1,
                    });
                    PublishAttempt::Published
                })
                .await;
            match attempt {
                Some(PublishAttempt::Published) => {
                    published = true;
                    break;
                }
                Some(PublishAttempt::Adopted(ad)) => {
                    match self.stop_adopted_for_switch(&ad).await {
                        Ok(()) => continue,
                        Err(e) => {
                            // The successor was started but cannot be published while the adopted run still owns the
                            // gateway and locks. Stop it before returning the structured refusal; the adopted run keeps
                            // its publication, route, process, port and model locks.
                            let _ = self.supervisor.stop().await;
                            return Err(e);
                        }
                    }
                }
                None => break,
            }
        }
        if !published {
            // The process may have exited a moment ago without the exit watcher having recorded it yet: give it a moment, so the error
            // carries the crash and its last log lines like every other start-up failure.
            let mut crash = None;
            for _ in 0..40 {
                match self.supervisor.status().await.map(|s| s.state) {
                    Some(InstanceState::Crashed { exit_code, log_tail }) => {
                        crash = Some((exit_code, log_tail));
                        break;
                    }
                    Some(_) => tokio::time::sleep(std::time::Duration::from_millis(25)).await,
                    None => break,
                }
            }
            let (reason, log_tail) = match crash {
                Some((exit_code, log_tail)) => (
                    format!("the engine exited during its first request after start-up (exit code {})", exit_code.map_or("unknown".into(), |c| c.to_string())),
                    log_tail,
                ),
                None => ("the engine was stopped while it was being started".to_string(), String::new()),
            };
            let _ = self.supervisor.stop().await;
            return Err(crate::error::Error::StartFailed { reason, log_tail, run_dir: Some(status.run_dir.clone()) });
        }
        // The backend and the running model are published: from here a dropped future leaves a published engine, not an unpublished one.
        start_guard.disarm();
        // a model that just became ready has not been idle yet
        self.gateway.touch_activity();
        self.sync_point("switch.started").await;
        Ok(RunReport { status, spec, explanation_steps: plan.steps, native_messages: native, notes, options: opts.clone() })
    }

    /// Plans and prepares one start attempt from the files as they are **now**, under the model's shared locks (the caller holds
    /// them): the plan, the inputs the plan is held to and the prepared launch all name the files that were locked, and a start
    /// somebody approved a plan for is held to that content before and after the inputs are read. Nothing of a previous attempt is
    /// reused: a retry calls this again, after it has taken its own locks.
    fn plan_and_prepare(
        &self,
        adapter: &dyn EngineAdapter,
        model: &ModelFiles,
        opts: &LaunchOptions,
        hw: &HardwareFacts,
        approved: Option<&InputIdentity>,
        conversions: Conversions,
        sink: &dyn Progress,
    ) -> Result<(crate::types::PrepPlan, crate::types::Prepared)> {
        let mut plan = adapter.plan_for_hardware(model, opts, hw)?;
        // A start that is allowed to convert has approved what its plan said, and no more: the executor holds the conversion to the
        // size the plan names (plus what an interrupted run left, and the folder's small files) and to the free-space reserve. The
        // desktop's prepare passes the amount the person confirmed on the page; this is the same bound for every other start.
        if plan.write_cap.is_none() {
            plan.write_cap = plan.derived.as_ref().filter(|d| d.state == "missing").map(|d| d.needs_bytes.saturating_add(d.written_bytes).saturating_add(crate::convert::CAP_SLACK));
        }
        // A start nobody watched (management load, auto-load) converts nothing and installs nothing: a plan whose derived files
        // are not ready is refused here, under the operation lock and before anything is stopped, with the same code the fit
        // check reports. The derived state is read from files that are already there, so nothing is written by asking.
        if conversions == Conversions::ReadyOnly {
            if let Some(d) = &plan.derived {
                if d.work_left() {
                    let mut params = serde_json::Map::new();
                    params.insert("model".into(), model.name.clone().into());
                    return Err(crate::error::Error::refused(
                        Code::NeedsPreparation,
                        format!(
                            "{} needs its converted files (about {} in {}) before it can be loaded by a request; nothing was converted or started. Load it once from the models page to prepare it.",
                            adapter.id().label(),
                            plinth_core::tmpl::fmt_bytes(d.needs_bytes as f64, false),
                            d.dir.display()
                        ),
                        params,
                    ));
                }
            }
            if plan.extra_disk_bytes > 0 {
                let mut params = serde_json::Map::new();
                params.insert("model".into(), model.name.clone().into());
                return Err(crate::error::Error::refused(
                    Code::NeedsPreparation,
                    format!(
                        "{} needs about {} of prepared files before it can be loaded by a request; nothing was converted or started. Load it once from the models page to prepare it.",
                        adapter.id().label(),
                        plinth_core::tmpl::fmt_bytes(plan.extra_disk_bytes as f64, false)
                    ),
                    params,
                ));
            }
        }
        // A restart after an update never starts a conversion nobody approved (the model that ran is not stopped for it either).
        if conversions == Conversions::SmallRebuildOnly && plan.derived.is_some() && adapter.id() != EngineId::Polystrata {
            return Err(crate::error::Error::Unsupported(format!(
                "{} needs converted files that are not there for build {}, and Plinth does not start a conversion as part of an update. Start the model yourself to convert it.",
                adapter.id().label(),
                plan.build.build.version
            )));
        }
        // Preparation can run a converter for an hour; it must not hold up the async runtime. Model files Plinth has not hashed
        // yet are read once first (with progress), and the plan that is carried out is the one made for them.
        //
        // A start somebody approved a plan for is held to the files that plan named, under this lock: the host's own plan (made
        // from the files as they are *now*) must stand for the same content. It is checked before the read below as well, so files
        // that cannot be the approved ones (no digest names them any more: they were replaced) are refused without being read.
        if let Some(approved) = approved {
            crate::qwen4::check_against_approved(approved, &plan)?;
        }
        let plan = blocking(|| adapter.resolve_inputs(plan, sink))?;
        if let Some(approved) = approved {
            crate::qwen4::check_against_approved(approved, &plan)?;
        }
        // This is the actual, resolved build. A locked Basalt serving environment must be
        // usable before conversion, before stopping the current engine, and before spawning.
        let serve_python = if plan.build.build.engine == EngineId::Basalt {
            blocking(|| crate::basalt::check_serve_start(&plan.build))?
        } else {
            None
        };
        let mut prepared = blocking(|| adapter.prepare(&plan, sink))?;
        if let Some(python) = serve_python {
            prepared.artifacts.insert("serve_python".into(), python);
        }
        Ok((plan, prepared))
    }

    /// Updates an engine while this host may be running it.
    ///
    /// * Nothing of that engine runs: the update runs as it is.
    /// * It runs and if_running is Refuse: returns Error::AlreadyRunning, nothing changes.
    /// * It runs and if_running is StopUpdateRestart: stops it, updates, and starts the same model
    ///   again with the same settings on the build that is active afterwards (the old one if the update
    ///   failed). Engine events (Stopped, Started, Ready) are pushed as usual.
    ///
    /// The update is only kept once the user's model runs on the new build. If the new build passes its own
    /// test but the model does not start on it, the old active pointer is restored, the model is started again
    /// on the old build with its original launch settings, and the report says the update failed at step
    /// `restart`. [`UpdateAndRestart`] keeps both results: the failed restart and the restart on the old build.
    pub async fn update_engine(&self, updater: &crate::update::Updater, engine: EngineId, opts: &crate::update::UpdateOptions, if_running: IfRunning, sink: &dyn Progress) -> Result<UpdateAndRestart> {
        self.update_engine_inner(updater, engine, opts, if_running, sink, None).await
    }

    /// Same as [`update_engine`], but keeps an adopted registry runner alive while `preflight` examines the
    /// updated build. It runs under the host operation lock after the update selected a new active build and
    /// before the adopted runner is stopped. A refusal leaves the running publication untouched and tries
    /// to restore the previous pointer without overwriting a newer PolyStrata selection.
    #[doc(hidden)]
    pub async fn update_engine_with_preflight<F>(
        &self, updater: &crate::update::Updater, engine: EngineId, opts: &crate::update::UpdateOptions,
        if_running: IfRunning, sink: &dyn Progress, preflight: F,
    ) -> Result<UpdateAndRestart>
    where F: FnOnce(&crate::update::UpdateReport) -> std::result::Result<(), String> + Send + 'static {
        self.update_engine_inner(updater, engine, opts, if_running, sink, Some(Box::new(preflight))).await
    }

    async fn update_engine_inner(
        &self, updater: &crate::update::Updater, engine: EngineId, opts: &crate::update::UpdateOptions,
        if_running: IfRunning, sink: &dyn Progress,
        mut preflight: Option<Box<dyn FnOnce(&crate::update::UpdateReport) -> std::result::Result<(), String> + Send>>,
    ) -> Result<UpdateAndRestart> {
        // The whole stop, update, restart is one operation: nothing else may start a model in between.
        let _op = self.op.lock().await;
        let running = self.supervisor.status().await.filter(|s| s.engine == engine && !matches!(s.state, crate::supervisor::InstanceState::Crashed { .. }));
        let adopted = self.adopted_run().filter(|_| self.running().is_some_and(|info| info.engine == engine));
        let had_adopted = adopted.is_some();
        let mut opts = opts.clone();
        let mut restart = None;
        let mut deferred_adopted = None;
        // Old builds are deleted only once the model that was running has started again on the new build (and not at all when
        // that fails: the rollback needs the build it returns to). So with a running model the update itself does not prune.
        let mut prune_after_restart = false;
        if let Some(r) = running {
            let refused = match if_running {
                IfRunning::Refuse => true,
                IfRunning::StopUpdateRestart => false,
                IfRunning::StopIfGeneration(g) => self.running().map(|i| i.generation) != Some(g),
            };
            if refused {
                return Err(crate::error::Error::AlreadyRunning { id: format!("{} {}", engine.label(), r.alias) });
            }
            restart = self.last_switch.lock().unwrap().take_if(|l| l.adapter.id() == engine);
            self.stop_locked().await?;
            prune_after_restart = opts.prune_old && restart.is_some();
            if prune_after_restart {
                opts.prune_old = false;
            }
        }
        if let Some(ad) = adopted {
            let refused = match if_running {
                IfRunning::Refuse => true,
                IfRunning::StopUpdateRestart => false,
                IfRunning::StopIfGeneration(g) => self.running().map(|info| info.generation) != Some(g),
            };
            if refused {
                return Err(crate::error::Error::AlreadyRunning { id: format!("{} {}", engine.label(), ad.alias) });
            }
            // Registry runners do not have a supervisor Restart record. Normally stop the exact adopted
            // generation before touching its build; a deferred preflight keeps it alive until the
            // updated build has been shown ready to replace it.
            if preflight.is_some() {
                deferred_adopted = Some(ad);
                opts.allow_running_exe = true;
            } else {
                self.stop_adopted_for_switch(&ad).await?;
            }
        }
        if had_adopted {
            // An adopted restart is republished by the desktop, not by `last_switch`. Never let
            // the updater prune a pinned build that restart (or a later rollback) still needs.
            opts.prune_old = false;
        }
        opts.engine_running = false;
        // what an undo has to put back: the pointer as it is now (the update rewrites it)
        // (A library that never had one is using the adapter's own rule, "the newest build"; the update's pointer
        // would then outlive an undo as the only thing naming the old build, so the old build is written down.)
        let old_pointer = crate::active::read(&self.library, engine).or_else(|| {
            let first = if engine == EngineId::LlamaCpp { crate::llama_cpp::builds::installed(&self.library) } else { crate::engine_build::installed_builds(&self.library, engine) }.into_iter().next()?;
            Some(crate::active::ActivePointer { active: crate::active::dir_name(&first), previous: None, switched_at: String::new(), note: String::new() })
        });
        // A same-version Control repair rewrites the active build's small record files in place; keep their previous bytes
        // so a failed restart can restore the old activation's Control references before starting the model again.
        let repair_snapshot = if engine == EngineId::Strata {
            crate::engine_build::installed_builds(&self.library, engine)
                .into_iter()
                .next()
                .and_then(|b| crate::update::other::snapshot_build_records(&b.root).map(|snapshot| (b.root, snapshot)))
        } else {
            None
        };
        let (mut restarted, mut restart_error) = (None, None);
        let (mut rolled_back, mut rollback_error, mut old_build_restarted, mut old_build_restart_error) = (None, None, None, None);
        let update = blocking(|| updater.update(engine, &opts, sink));
        let (update, update_error) = match update {
            Ok(r) => (Some(r), None),
            Err(e) => (None, Some(e.to_string())),
        };
        let mut update = update;
        if let Some(ad) = deferred_adopted.as_ref() {
            if let Some(report) = update.as_mut() {
                let switched = matches!(report.outcome, crate::update::UpdateOutcome::Updated | crate::update::UpdateOutcome::SwitchedToExisting);
                if switched {
                    // The host lock cannot exclude a different host selecting a build during
                    // preflight or stop. Compare this job's full pointer under the writer lock.
                    let restore = |note: &str| {
                        let pointer = old_pointer.as_ref().ok_or_else(|| crate::error::Error::Unsupported("there was no active build to put back".into()))?;
                        if engine == EngineId::Polystrata {
                            updater.restore_polystrata_switch(pointer, note).map(|_| ())
                        } else {
                            crate::active::restore(&self.library, engine, pointer, note)
                        }
                    };
                    let check = preflight.take().expect("deferred adopted update needs its preflight");
                    match check(report) {
                        Ok(()) => {
                            if let Err(e) = self.stop_adopted_for_switch(ad).await {
                                if let Err(err) = restore("restored after the adopted runner could not be stopped for the deferred update") {
                                    return Err(adopted_stop_refusal(format!("{e}. The previous active pointer could not be restored: {err}")));
                                }
                                return Err(e);
                            }
                        }
                        Err(why) => {
                            match restore("restored because the updated build was not ready") {
                                Ok(()) => {
                                    report.outcome = crate::update::UpdateOutcome::Failed;
                                    report.failed_step = Some("restart".into());
                                    report.active_version = report.from.clone();
                                    report.previous_build = old_pointer.as_ref().and_then(|p| p.previous.clone());
                                    report.result = plinth_core::msg::Coded::new(Code::UpdateSwitchFailed).with("detail", format!("the updated build is not ready: {why}"));
                                    report.message = format!(
                                        "{} The updated build {} was installed but not activated because it is not ready to run ({}). Your running model was left unchanged on {}; prepare its tokenizer explicitly for {} and run the update again.",
                                        report.engine.label(), report.to.clone().unwrap_or_default(), why,
                                        report.from.clone().unwrap_or_default(), report.to.clone().unwrap_or_default()
                                    );
                                    rolled_back = Some(true);
                                }
                                Err(e) => {
                                    report.outcome = crate::update::UpdateOutcome::Failed;
                                    report.failed_step = Some("restart".into());
                                    // The selection in the original update report may no longer be ours.
                                    report.active_version = None;
                                    report.previous_build = None;
                                    report.result = plinth_core::msg::Coded::new(Code::UpdateSwitchFailed).with("detail", format!("the updated build is not ready ({why}) and the previous active pointer could not be restored: {e}"));
                                    report.message = format!("{} The updated build {} was not ready to run ({}), and the previous active pointer could not be restored: {e}. The running model was left unchanged.", report.engine.label(), report.to.clone().unwrap_or_default(), why);
                                    rolled_back = Some(false);
                                    rollback_error = Some(e.to_string());
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(r) = restart {
            let launch = restart_options(&r.opts, update.as_ref());
            let start = StartOptions { ready_timeout: r.ready_timeout, ..StartOptions::default() };
            match self.switch_locked(r.adapter.clone(), &r.model, &launch, r.preset, &r.hw, &start, sink, r.origin, Conversions::SmallRebuildOnly, None, None, None).await {
                Ok(_) => restarted = Some(true),
                Err(e) => {
                    restarted = Some(false);
                    restart_error = Some(e.to_string());
                    let _ = self.stop_locked().await; // whatever is left of the failed start
                    // The update is only final once the model runs on the new build. It switched the pointer, so a
                    // failed restart takes the pointer back and starts the model as it was launched before.
                    if let Some(rep) = update.as_mut().filter(|u| matches!(u.outcome, crate::update::UpdateOutcome::Updated | crate::update::UpdateOutcome::SwitchedToExisting)) {
                        let to = rep.to.clone().unwrap_or_default();
                        let note = format!("restored after the model did not start on {to}");
                        match old_pointer.as_ref().ok_or_else(|| crate::error::Error::Unsupported("there was no active build to put back".into())).and_then(|p| crate::active::restore(&self.library, engine, p, &note)) {
                            Ok(()) => {
                                let in_place_repair = rep.outcome == crate::update::UpdateOutcome::Updated && rep.from.is_some() && rep.from == rep.to;
                                let restore_error = if in_place_repair {
                                    match repair_snapshot.as_ref() {
                                        Some((root, snapshot)) => {
                                            crate::update::other::restore_build_records(root, snapshot)
                                                .err()
                                                .map(|err| format!("the previous build records could not be restored: {err}"))
                                        }
                                        None => Some("the previous build records could not be saved before the in-place repair, so they cannot be restored".into()),
                                    }
                                } else {
                                    None
                                };
                                // A completed undo needs the old active pointer and, for an in-place repair, the old build
                                // records restored. A record-restoration failure is reported as a rollback failure and does not
                                // mark the update undone: the repaired records, the old Control folder, the engine files and
                                // the user's data all remain where a later rollback or update can recover from them.
                                if let Some(err) = restore_error.clone() {
                                    rolled_back = Some(false);
                                    rollback_error = Some(err.clone());
                                    mark_update_undone(rep, old_pointer.as_ref(), &e.to_string(), false);
                                    rep.message = format!(
                                        "{} {to} passed the start-up test, but your model did not start on it ({why}); the update could not be fully undone: {err}. The repaired build records stay in place and your previous build and Control are kept; run `rollback` to return to {from}.",
                                        rep.engine.label(),
                                        why = e,
                                        from = rep.from.clone().unwrap_or_default()
                                    );
                                } else {
                                    rolled_back = Some(true);
                                    mark_update_undone(rep, old_pointer.as_ref(), &e.to_string(), true);
                                }
                                match self.switch_locked(r.adapter.clone(), &r.model, &r.opts, r.preset, &r.hw, &start, sink, r.origin, Conversions::SmallRebuildOnly, None, None, None).await {
                                    Ok(_) => {
                                        old_build_restarted = Some(true);
                                    }
                                    Err(e2) => {
                                        old_build_restarted = Some(false);
                                        old_build_restart_error = Some(match restore_error {
                                            Some(err) => format!("{e2}; {err}"),
                                            None => e2.to_string(),
                                        });
                                    }
                                }
                            }
                            Err(e2) => {
                                rolled_back = Some(false);
                                rollback_error = Some(e2.to_string());
                                mark_update_undone(rep, old_pointer.as_ref(), &e.to_string(), false);
                            }
                        }
                    }
                }
            }
        }
        if let (true, Some(rep), Some(true)) = (prune_after_restart, update.as_mut(), restarted) {
            // The model runs on the new build: the old ones may go now (never the active one and the one a rollback returns to).
            if matches!(rep.outcome, crate::update::UpdateOutcome::Updated | crate::update::UpdateOutcome::SwitchedToExisting) {
                if let Ok(p) = blocking(|| updater.prune_old_builds(engine)) {
                    if !p.removed.is_empty() {
                        let freed = if p.reclaimed_bytes >= 1_000_000_000 { format!("{:.1} GB", p.reclaimed_bytes as f64 / 1e9) } else { format!("{:.1} MB", p.reclaimed_bytes as f64 / 1e6) };
                        rep.message = format!("{} Removed {} older build{} and freed {freed}.", rep.message, p.removed.len(), if p.removed.len() == 1 { "" } else { "s" });
                        rep.result = rep.result.clone().with("removed", p.removed.len()).with("reclaimed", p.reclaimed_bytes);
                        rep.reclaimed_bytes = p.reclaimed_bytes;
                        rep.pruned = p.removed;
                    }
                }
            }
        }
        let kept_running = deferred_adopted.as_ref().is_some_and(|ad| self.adopted_run().as_ref() == Some(ad));
        Ok(UpdateAndRestart { update, update_error, kept_running, restarted, restart_error, rolled_back, rollback_error, old_build_restarted, old_build_restart_error })
    }

    /// Points `engine` back at its previous build. The engine must not run from the build that is left: a running model is
    /// stopped first, under the same operation lock and with the same rule as [`update_engine`](Self::update_engine) (`Refuse`
    /// fails with `Error::AlreadyRunning` and changes nothing, `StopIfGeneration` stops only the instance the person agreed to
    /// stop). The model is not started again by this. Windows may hold the stopped build's files for a moment, so a build that is
    /// still reported in use is tried again for a few seconds.
    pub async fn rollback_engine(&self, updater: &crate::update::Updater, engine: EngineId, if_running: IfRunning) -> Result<crate::update::RollbackReport> {
        let _op = self.op.lock().await;
        let running = self.supervisor.status().await.filter(|s| s.engine == engine && !matches!(s.state, crate::supervisor::InstanceState::Crashed { .. }));
        let adopted = self.adopted_run().filter(|_| self.running().is_some_and(|info| info.engine == engine));
        if let Some(ad) = adopted {
            let refused = match if_running {
                IfRunning::Refuse => true,
                IfRunning::StopUpdateRestart => false,
                IfRunning::StopIfGeneration(g) => self.running().map(|info| info.generation) != Some(g),
            };
            if refused {
                return Err(crate::error::Error::AlreadyRunning { id: format!("{} {}", engine.label(), ad.alias) });
            }
            self.stop_adopted_for_switch(&ad).await?;
        }
        if let Some(r) = running {
            let refused = match if_running {
                IfRunning::Refuse => true,
                IfRunning::StopUpdateRestart => false,
                IfRunning::StopIfGeneration(g) => self.running().map(|i| i.generation) != Some(g),
            };
            if refused {
                return Err(crate::error::Error::AlreadyRunning { id: format!("{} {}", engine.label(), r.alias) });
            }
            self.stop_locked().await?;
        }
        let mut tries = 0;
        loop {
            match blocking(|| updater.rollback(engine, false)) {
                Err(crate::error::Error::AlreadyRunning { .. }) if tries < 8 => {
                    tries += 1;
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                }
                other => return other,
            }
        }
    }

    /// The host's one operation lock, exposed for the desktop's registry start/restart/publish
    /// paths so they are serialized with every host switch, gateway load and stop. Holding this
    /// guard across stopping the old adopted publication, starting the registry runner and
    /// publishing it makes the whole replacement one operation.
    #[doc(hidden)]
    pub async fn operation(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.op.lock().await
    }

    /// Stops the supervisor instance for a caller that already holds [`operation`](Self::operation).
    #[doc(hidden)]
    pub async fn stop_under_operation(&self) -> Result<InstanceStatus> {
        self.stop_locked().await
    }

    /// Stops the instance. Takes the operation lock: a stop requested while a start is in progress waits for
    /// that start to finish and then stops the instance it made.
    pub async fn stop(&self) -> Result<InstanceStatus> {
        self.sync_point("stop.requested").await;
        let _op = self.op.lock().await;
        self.sync_point("stop.locked").await;
        self.stop_locked().await
    }

    /// Stops the instance only if it is still generation `generation` ([`RunInfo::generation`]). `Ok(false)` when
    /// another instance (or none) is running by the time the lock is taken, which is left alone.
    pub async fn stop_if_generation(&self, generation: u64) -> Result<bool> {
        let _op = self.op.lock().await;
        if self.running().is_none_or(|r| r.generation != generation) {
            return Ok(false);
        }
        self.stop_locked().await.map(|_| true)
    }

    async fn stop_locked(&self) -> Result<InstanceStatus> {
        // A management stop owns the same exact adopted lifecycle as a switch: never clear the
        // host's only ownership record while the registry child is still alive. A failed cleanup
        // returns before touching the gateway or publication, leaving the route and retry intact.
        if let Some(ad) = self.adopted_run() {
            self.stop_adopted(&ad, Ended::Stopped).await?;
        }
        self.gateway.set_backend(None);
        self.end_running(Ended::Stopped);
        self.supervisor.stop().await
    }

    pub async fn shutdown(self) {
        // Section 2.3 of docs/instances-v1.md: Plinth exiting stops every instance. A host that attached the
        // registry stops all of them in parallel, each with its own wait for its tree to empty; without one this
        // is a no-op and the single backend below is all there is.
        if let Some(registry) = self.gateway.registry() {
            registry.shutdown().await;
        }
        let _ = self.stop().await;
        self.gateway.shutdown().await;
        self.metrics.shutdown(); // writes the minute in progress
    }
}

/// The launch options for the restart after an update. When the update switched to another build, the model follows the active
/// build (a pinned build is only the old one the update just left). When it did not switch (it failed, there was nothing newer, or
/// it could not even ask), the model starts again exactly as it was started, a build the person pinned included.
fn restart_options(original: &LaunchOptions, update: Option<&crate::update::UpdateReport>) -> LaunchOptions {
    let switched = update.is_some_and(|u| matches!(u.outcome, crate::update::UpdateOutcome::Updated | crate::update::UpdateOutcome::SwitchedToExisting));
    let mut launch = original.clone();
    if switched {
        launch.build = None;
    }
    launch
}

/// Rewrites an update report whose new build did not start the user's model: the update failed at step `restart`.
/// With `restored` the old build is active again; without it the pointer could not be put back and still names the
/// new build, which the message says.
fn mark_update_undone(rep: &mut crate::update::UpdateReport, old: Option<&crate::active::ActivePointer>, why: &str, restored: bool) {
    let to = rep.to.clone().unwrap_or_default();
    let from = rep.from.clone().unwrap_or_default();
    rep.failed_step = Some("restart".into());
    if restored {
        rep.outcome = crate::update::UpdateOutcome::Failed;
        rep.active_version = rep.from.clone();
        rep.previous_build = old.and_then(|p| p.previous.clone());
        rep.message = format!("{} {to} passed the start-up test, but your model did not start on it ({why}), so {from} is active again and the update was not kept.", rep.engine.label());
        rep.result = plinth_core::msg::Coded::new(Code::UpdateSwitchFailed).with("detail", format!("your model did not start on {to}: {why}"));
    } else {
        rep.message = format!("{} Your model did not start on it ({why}), and the previous build could not be put back; run `rollback` to return to {from}.", rep.message);
    }
}

fn first_line(e: &crate::error::Error) -> String {
    e.to_string().lines().next().unwrap_or("").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsampled_watch(path: &std::path::Path, change: Option<plinth_runtime::digests::ChangeStamp>) -> ApprovedWatch {
        let stat = plinth_runtime::digests::stat(path);
        let identity = plinth_runtime::filelock::identity_of(path).ok().map(|id| id.token());
        let witness = plinth_runtime::digests::witness(path);
        let sha256 = plinth_core::hash::sha256_file(path).unwrap().0;
        ApprovedWatch {
            path: path.to_path_buf(),
            size: stat.unwrap().0,
            stat,
            identity,
            witness,
            sha256,
            change,
        }
    }

    #[test]
    fn fallback_full_hash_refuses_an_unsampled_edit_when_no_change_stamp_is_guaranteed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("shard.gguf");
        std::fs::write(&p, vec![0u8; 1 << 20]).unwrap();
        let watch = vec![unsampled_watch(&p, None)];
        assert!(approved_watch_matches(&watch).is_ok(), "unchanged shard passes the fallback check");
        let mtime = std::fs::metadata(&p).unwrap().modified().unwrap();
        {
            use std::io::{Read, Seek, SeekFrom, Write};
            let mut f = std::fs::File::options().read(true).write(true).open(&p).unwrap();
            let mut one = [0u8; 1];
            f.seek(SeekFrom::Start(128 * 1024)).unwrap();
            f.read_exact(&mut one).unwrap();
            f.seek(SeekFrom::Start(128 * 1024)).unwrap();
            f.write_all(&[one[0] ^ 0x55]).unwrap();
            f.flush().unwrap();
            f.set_modified(mtime).unwrap();
        }
        assert!(approved_watch_matches(&watch).is_err(), "the full-hash fallback refuses changed bytes outside the sample");
    }

    /// WSL2/Linux coarse clocks (HZ=250 => about 4 ms ticks) give every write in one tick the
    /// same nonzero ctime. An unsampled in-place edit with restored mtime that lands in the same
    /// tick as the verified stamp must still be refused: the production stamp is captured only
    /// once its tick has passed, so a later write can never share it.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_same_coarse_tick_ctime_edit_is_refused_by_the_approved_watch() {
        use std::io::{Read, Seek, SeekFrom, Write};
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("shard.gguf");
        let content = vec![0u8; 384 * 1024];
        std::fs::write(&p, &content).unwrap();
        let mtime = std::fs::metadata(&p).unwrap().modified().unwrap();
        let mut watch = vec![unsampled_watch(&p, None)];
        for attempt in 0..8 {
            // Restore the hashed bytes and mtime so the watch's identity/stat/witness still fit;
            // this rewrite sets a fresh ctime in the current coarse tick.
            std::fs::write(&p, &content).unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(mtime).unwrap();
            watch[0].change = plinth_runtime::digests::change_stamp(&p);
            // One byte outside the first/middle/last 64 KiB witness windows, mtime restored.
            {
                let mut f = std::fs::File::options().read(true).write(true).open(&p).unwrap();
                let mut one = [0u8; 1];
                f.seek(SeekFrom::Start(96 * 1024)).unwrap();
                f.read_exact(&mut one).unwrap();
                f.seek(SeekFrom::Start(96 * 1024)).unwrap();
                f.write_all(&[one[0] ^ 0x55]).unwrap();
                f.flush().unwrap();
                f.set_modified(mtime).unwrap();
            }
            assert_eq!(plinth_runtime::digests::stat(&p), watch[0].stat, "attempt {attempt}: the edit restores size and mtime");
            assert_eq!(plinth_runtime::digests::witness(&p).as_deref(), watch[0].witness.as_deref(), "attempt {attempt}: the edit stays outside the sampled bytes");
            assert!(approved_watch_matches(&watch).is_err(),
                "attempt {attempt}: an unsampled edit in the same coarse ctime tick must be refused, not accepted as the verified version");
        }
    }
}
