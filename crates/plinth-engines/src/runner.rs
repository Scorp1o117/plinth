//! The per-instance runner (`docs/instances-v1.md` sections 2, 3 and 8; the PEC v1 registry runner).
//!
//! One runner owns one instance alias end to end: the port reservation, the spawned child in its own
//! Windows Job Object (kill-on-close) or Linux process group, the child's stdin kept open as a pipe
//! (so a [`StopRequest::Stdin`](crate::contract::StopRequest::Stdin) plan can be performed), the
//! per-instance log files and run folder, the publish gate, the crash → restart policy, and the
//! model's occupancy locks until the whole tree is gone. Two runners in one host process never see
//! each other's state: there is no `static` and no `OnceLock` here — the alias, the port, the job
//! handle, the pid set and the operation lock are fields of the runner value, and the only shared
//! value is the [`PortRegistry`](crate::port::PortRegistry) both runners were handed (stateless
//! beyond the set of currently reserved ports, exactly like the gateway's shared HTTP client).
//!
//! ## The publish gate, in order
//!
//! `starting → running` happens only when every step holds (`docs/instances-v1.md` section 2.2):
//!
//! 1. **Health probe.** The engine's own `health(spec)` answers `Ready` (the engine says it is ready;
//!    `Loading` keeps polling until the ready timeout, `Refused` carries the engine's text).
//! 2. **Port ownership proven.** [`prove_port_ownership`](crate::port::prove_port_ownership) reads
//!    who listens on the assigned port from the kernel (`GetExtendedTcpTable` on Windows,
//!    `/proc/net/tcp*` + `/proc/<pid>/fd` on Linux) and compares it with this launch's claimed pids
//!    (child + job members / process group, recorded at spawn). A 200 from a stranger is
//!    indistinguishable from readiness, so health alone never publishes. An unproven port retries
//!    the allocation **once** ([`PORT_PROOF_RETRY`]); a second failure ends the start unpublished
//!    with `instance_port_unowned`, the tree down, the reservation released and the engine's own
//!    words kept.
//! 3. **Warmup, if the contract asks for one.** The runner sends the declared warm-up itself (the
//!    "answered `/health` but refuses the first request" case) and only then publishes. A refusal
//!    ends the start unpublished, tree down, reservation released, refusal kept verbatim.
//!
//! Any step failing leaves the instance un-published, takes the tree down, releases the port, and
//! keeps the engine's own words: in the per-instance log, in [`RunnerOutcome`], and in the same
//! `last_exit` a crash leaves (`InstanceView::last_exit_line` / `last_exit_code`, which the registry
//! writes onto the instance record) — the engine's line, never a sentence Plinth worded.
//!
//! ## Stop, crash, restart
//!
//! * **Stop** performs the engine's `StopPlan` when there is one (HTTP request, or one line on the
//!   piped stdin), waits the plan's deadline, then takes the whole job/process group down, confirms
//!   the job is empty, and only then releases the port and lets the model's locks go. With no plan
//!   the tree is killed directly. The per-instance log says which path was used.
//! * **Crash** (the child exits unasked) records the exit code and the engine's own last lines and
//!   never changes the launch: no `retry_launch`, no parameter change — a changed parameter set is a
//!   person's confirmed new start, never an automatic one (guardrail invariant 3). When the
//!   instance's `restart.mode` allows it, the **same** launch restarts with backoff, attempts capped
//!   at `max_attempts`, the reason kept in the per-instance log; a deliberate stop never restarts.
//!   Giving up is `instance_restart_exhausted` with the engine's line verbatim. The attempt counter
//!   resets once the instance has stayed `running` for `reset_after` (default 300 s in the design;
//!   the instance file has no such field yet, so the runner's option is the owner). A relaunch's
//!   spawn is serialized with a person's start for the same alias; the relaunch publish gate then
//!   runs outside that lock so a stop can interrupt it, while a later start joins the one starting
//!   generation instead of spawning a parallel tree.
//! * The exit watcher owns the child, the job and the runner from the spawn on — before the start
//!   future awaits anything — so a dropped start future cannot leave a child running behind a
//!   caller that thinks it failed: the watcher stops it.
//!
//! Nothing here routes a request: publishing a route is the gateway slice's job, and this module
//! only reports that the gate passed ([`InstanceView::is_published`]) with the port the runner
//! allocated. The gateway reads that view; it never owns a port or a child.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, oneshot, watch, Mutex};
use tokio::task::JoinHandle;

use plinth_core::msg::Code;

use crate::contract::{
    ContractError, Engine, Health, LaunchSpec as ContractLaunchSpec, Prepared, Readiness,
    StopRequest,
};
use crate::hardware::HardwareFacts;
use crate::instances::{validate_alias, RestartMode};
use crate::job::{process_alive, JobObject};
use crate::library::{utc_iso, Library};
use crate::manage::ManageError;
use crate::port::{prove_port_ownership, PortOwnership, PortRegistry, Reservation};
use crate::supervisor::log_tail;
use crate::types::{Preset, RUN_DIR};

/// Re-exported so callers do not need a second import for the model's occupancy locks.
pub use crate::mtp::FileLock;

/// How many times the publish gate re-allocates a port whose ownership could not be proven before
/// the start fails with `instance_port_unowned` (section 3: "retry once, then fail"). One retry
/// keyed on a fact the kernel gives, never on text read out of a log.
pub const PORT_PROOF_RETRY: usize = 1;

/// How long the failure paths wait, at most, for the exit watcher to confirm the job is empty.
/// The watcher itself keeps retrying however long it takes (and the state says `CleanupStuck`
/// meanwhile); a start/stop caller waiting past this margin reports the stuck cleanup instead of
/// pretending the tree is down.
pub const CLEANUP_WAIT_MARGIN: Duration = Duration::from_secs(2);

/// How long a graceful stop waits past the plan's deadline for the tree to empty before reporting
/// `cleanup_stuck` (the kill has already been issued; this only bounds the wait).
const STOP_CONFIRM_MARGIN: Duration = Duration::from_secs(30);

/// The published state of one instance (section 2.1). Internal richer states (cleanup stuck) ride
/// along as fields of [`InstanceView`] rather than states, exactly as the design keeps
/// `CleanupStuck` visible as `failed` plus a `cleanup` sub-object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerState {
    #[default]
    Stopped,
    Starting,
    Running,
    Stopping,
    Failed,
}

impl RunnerState {
    /// The word the instance file and the API use for this state.
    pub fn as_str(self) -> &'static str {
        match self {
            RunnerState::Stopped => "stopped",
            RunnerState::Starting => "starting",
            RunnerState::Running => "running",
            RunnerState::Stopping => "stopping",
            RunnerState::Failed => "failed",
        }
    }
}

/// Where a launch's cleanup stands: the kernel accounts for no process of this launch's job/group
/// and the model's locks have been let go. Observed through a `watch` channel by any number of
/// waiters; none of them can consume it (a channel that closed without `Done` is not a
/// confirmation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupPhase {
    /// The child is running, or its tree is being taken down; the model's locks are still held.
    Running,
    /// The tree is empty and the locks are released; a new start may proceed.
    Done,
}

/// An immutable snapshot of one runner's present state, for the gateway, the CLI and tests. It is
/// built from the runner's own fields only — a runner never reports another runner's data.
#[derive(Debug, Clone, Serialize)]
pub struct InstanceView {
    pub alias: String,
    pub state: RunnerState,
    /// The port this launch reserved; `None` before allocation and after release. A published
    /// instance always carries its port; a failed/stopped one carries `None`.
    pub port: Option<u16>,
    /// The `endpoint.alias` the engine was launched with (the model name clients send), from the
    /// launch spec.
    pub engine_alias: Option<String>,
    /// The projector choice this exact launch generation prepared. `None` means automatic, never
    /// a license to re-read a later saved Off/file setting during an already-running takeover.
    pub mmproj: Option<crate::types::MmprojChoice>,
    /// The engine build this exact launch generation prepared. This is a snapshot, not the
    /// instance's possibly older persisted pin or a later saved engine selection.
    #[serde(default)]
    pub build: Option<crate::types::BuildRef>,
    /// The child pid of the current launch, while it runs.
    pub pid: Option<u32>,
    /// Every pid in this launch's job/process group right now.
    pub pids: Vec<u32>,
    /// The run folder of the current (or last) launch (`<library>/runs/<stamp>-<engine>-<alias>/`).
    pub run_dir: Option<PathBuf>,
    pub started_at: Option<String>,
    /// How many crash restarts the current failure streak has used.
    pub restart_attempts: u32,
    /// The engine's own last line (or the publish gate's sentence), verbatim, for a failed
    /// instance. Never a Plinth paraphrase of the engine.
    pub last_exit_line: Option<String>,
    pub last_exit_code: Option<i32>,
    /// True while a previous launch's tree has not emptied: starts are refused with the stuck
    /// sentence, and the model's files stay locked, until it does (section 2.2).
    pub cleanup_stuck: bool,
    pub cleanup_active: Option<u32>,
    /// True only after the publish gate passed (health → ownership → warmup) for the current
    /// launch. The gateway forwards only to a published instance.
    pub published: bool,
    /// The runner's launch generation: bumped at every spawn and never repeated for this runner.
    /// A lifecycle event is only about this launch when its generation matches; a late event of an
    /// older launch cannot be taken for a newer one with the same alias.
    #[serde(skip)]
    pub generation: u64,
}

impl InstanceView {
    pub fn is_published(&self) -> bool {
        self.published && self.state == RunnerState::Running
    }
}

/// The stable identity of one runner value and one of its launch generations. An alias can be
/// removed and recreated (a fresh runner whose numeric generation restarts at 1) and a runner can
/// restart (same runner, a newer generation), so a generation-scoped stop or event needs both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub struct RunnerToken {
    /// Unique per `InstanceRunner` value for this process's lifetime; never reused.
    pub runner_id: u64,
    /// The runner's current launch generation.
    pub generation: u64,
}

/// Every runner constructed gets a new id; an alias destroyed and recreated never reuses one.
static NEXT_RUNNER_ID: AtomicU64 = AtomicU64::new(1);

/// What happened to one instance. Pushed on the runner's own broadcast channel; a slow receiver
/// misses the oldest events (the channel keeps 64), `view()` always has the current truth.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum RunnerEvent {
    /// The child was spawned; the publish gate is running.
    Starting { view: InstanceView },
    /// The publish gate passed; the runner is published on its port.
    Running { view: InstanceView },
    /// The child exited unasked. `view.last_exit_line` carries the engine's own words.
    Crashed { view: InstanceView },
    /// The instance was stopped on request and its tree is empty.
    Stopped { view: InstanceView },
    /// A crash restart is about to relaunch the same launch (attempt `attempt` of the cap).
    Restarting { view: InstanceView, attempt: u32 },
    /// The cleanup is stuck: the tree has not emptied and the model's locks stay held.
    CleanupStuck { view: InstanceView },
}

/// One launch attempt's outcome, returned by [`InstanceRunner::start`]. `published` is false for
/// every failure: a start that did not pass the whole gate publishes nothing.
#[derive(Debug, Clone)]
pub struct RunnerOutcome {
    pub alias: String,
    pub published: bool,
    /// True only when this start call spawned and published the launch it returns. False for an
    /// idempotent reuse of an already-running instance, a joined crash relaunch, stops and failures.
    pub spawned: bool,
    pub port: Option<u16>,
    pub pid: Option<u32>,
    pub run_dir: Option<PathBuf>,
    /// The failure's sentence, engine's own words first where the engine spoke.
    pub error: Option<RunnerFailure>,
}

/// Why a start (or a stop) did not publish / did not finish. Each variant maps to the message code
/// the API will carry; `detail` is the sentence, kept verbatim from whoever spoke it.
#[derive(Debug, Clone)]
pub enum RunnerFailure {
    /// No child was started: `launch`/`validate` refused before the spawn (a structural block or
    /// an engine-side failure to construct the spec). The port reservation was released in the
    /// same step and the error text is preserved verbatim.
    LaunchRefused {
        detail: String,
        code: Option<String>,
    },
    /// The engine exited (or was refused by its own health answer) before publishing; `detail` is
    /// the engine's own line(s), `exit_code` its code. `engine_words` is the sentence the engine
    /// itself answered with, verbatim, when the refusal came over HTTP and its log carries no
    /// `error:` line of its own; it is what `last_exit.line` keeps in that case.
    EngineFailed {
        detail: String,
        exit_code: Option<i32>,
        engine_words: Option<String>,
    },
    /// The listening socket on the assigned port could not be proven to be this launch's, after
    /// the one permitted re-allocation. `detail` names the port, the owner pid when the kernel
    /// names one, and the pids this launch claimed.
    PortUnowned {
        alias: String,
        detail: String,
        port: u16,
        owner_pid: Option<u32>,
    },
    /// The engine answered health but refused the warm-up; `detail` is the engine's refusal,
    /// unchanged. `engine_words` is that refusal when the engine wrote it in its own words (the
    /// status-only sentence Plinth falls back to is not one of them). Nothing was published.
    WarmupRefused {
        detail: String,
        engine_words: Option<String>,
    },
    /// Ready timeout: the health probe never answered in time. `detail` keeps the engine's lines.
    NotReady { detail: String },
    /// The instance is not in a state that allows this operation (already running, still
    /// cleaning up, …). `detail` is the actionable sentence.
    Refused { detail: String },
    /// The operation was asked but the tree has not emptied: the job/process group still holds
    /// processes (or the kernel cannot say). The model's locks stay held.
    CleanupStuck { detail: String, active: Option<u32> },
    /// A generated file name contains `:` (a Windows drive or alternate data stream) or otherwise
    /// is not one plain name in the run folder. Nothing was started.
    BadFileName { detail: String },
    /// Anything else (an io failure creating the run folder, …), with its sentence.
    Failed { detail: String },
}

impl RunnerFailure {
    /// The message code this failure carries in an API answer, when one is dedicated to it.
    pub fn code(&self) -> Option<Code> {
        match self {
            RunnerFailure::PortUnowned { .. } => Some(Code::InstancePortUnowned),
            RunnerFailure::BadFileName { .. } => Some(Code::InstanceInvalid),
            _ => None,
        }
    }

    /// The sentence a person reads. Engine words are passed through unchanged.
    pub fn detail(&self) -> &str {
        match self {
            RunnerFailure::LaunchRefused { detail, .. }
            | RunnerFailure::EngineFailed { detail, .. }
            | RunnerFailure::PortUnowned { detail, .. }
            | RunnerFailure::WarmupRefused { detail, .. }
            | RunnerFailure::NotReady { detail }
            | RunnerFailure::Refused { detail }
            | RunnerFailure::CleanupStuck { detail, .. }
            | RunnerFailure::BadFileName { detail }
            | RunnerFailure::Failed { detail } => detail,
        }
    }

    /// The engine's own sentence for this failure, when the failure's text is the engine's, verbatim
    /// (its health answer or its warm-up refusal). `None` for every sentence Plinth worded itself —
    /// a timeout, an unproven port, a cleanup refusal — so never becomes `last_exit.line`.
    pub fn engine_words(&self) -> Option<&str> {
        match self {
            RunnerFailure::EngineFailed { engine_words, .. }
            | RunnerFailure::WarmupRefused { engine_words, .. } => engine_words.as_deref(),
            _ => None,
        }
    }

    /// The engine's exit code, when its own exit produced one (a crash, or a refused health answer
    /// that carried the code). `None` for a refusal that no process exit backs.
    pub fn exit_code(&self) -> Option<i32> {
        match self {
            RunnerFailure::EngineFailed { exit_code, .. } => *exit_code,
            _ => None,
        }
    }

    /// The `ManageError` an API route returns for this failure (status by category).
    pub fn manage_error(&self) -> ManageError {
        let (status, code) = match self {
            RunnerFailure::PortUnowned { .. } => (409, Code::InstancePortUnowned),
            RunnerFailure::BadFileName { .. } => (400, Code::InstanceInvalid),
            RunnerFailure::LaunchRefused { .. } => (422, Code::InstanceInvalid),
            RunnerFailure::Refused { .. } => (409, Code::InstanceInvalid),
            RunnerFailure::CleanupStuck { .. } => (409, Code::InstanceInvalid),
            _ => (502, Code::EngineError),
        };
        let mut err = ManageError::new(status, code, self.detail().to_string());
        if let RunnerFailure::PortUnowned {
            alias,
            port,
            owner_pid,
            ..
        } = self
        {
            err = err
                .with("alias", alias.clone())
                .with("port", *port)
                .with("pid", owner_pid.map(|p| p as i64).unwrap_or(-1));
        }
        err
    }
}

/// What a caller hands the runner to start one launch: the shared engine value, the port-free
/// prepared plan, the preset and hardware facts PEC v1's `launch` reads, plus the per-instance
/// policies the instance file carries (restart). The engine is an `Arc` because a crash relaunch
/// and its publish gate can outlive the start call; the prepared value is borrowed and never
/// mutated. One prepared value launches any number of times, at any port, on any runner.
pub struct LaunchRequest<'a> {
    pub engine: Arc<dyn Engine>,
    pub prepared: &'a Prepared,
    pub preset: &'a Preset,
    pub hw: &'a HardwareFacts,
    /// The model's occupancy locks, taken by the caller before the start (shared start locks, in
    /// path order — two instances of one model may hold them together). The runner's watcher owns
    /// them from the spawn on and lets them go only after the tree is empty.
    pub locks: Vec<FileLock>,
    /// Set once the locks have been moved into a launch; a second `start` with the same request
    /// then takes fresh locks from the caller instead of an empty set.
    locks_taken: bool,
    /// How long the health probe may keep answering `Loading`. `None` keeps the health answer's
    /// own `ready_timeout` (the engine contract's default, today's 1800 s).
    pub ready_timeout: Option<Duration>,
    /// Poll cadence for the health probe. Default 250 ms, today's value.
    pub poll_interval: Option<Duration>,
    /// Crash policy for this instance (from its file): `no` never restarts; `on_failure` restarts
    /// the same launch up to `max_attempts` with `backoff_secs` (last repeats).
    pub restart: crate::instances::RestartPolicy,
    /// How long the instance must stay `running` before the restart counter resets. The design
    /// defaults this to 300 s; the instance file (schema 1) has no field for it yet.
    pub reset_after: Option<Duration>,
    /// Engine display name for the run folder (`<stamp>-<engine>-<alias>`); the engine key.
    pub engine_label: String,
}

impl<'a> LaunchRequest<'a> {
    /// The request with today's defaults filled in (poll 250 ms; the health answer's own ready
    /// timeout; no restart), ready for a caller to override the fields it cares about.
    pub fn new(
        engine: Arc<dyn Engine>,
        prepared: &'a Prepared,
        preset: &'a Preset,
        hw: &'a HardwareFacts,
        locks: Vec<FileLock>,
        engine_label: impl Into<String>,
    ) -> Self {
        Self {
            engine,
            prepared,
            preset,
            hw,
            locks,
            locks_taken: false,
            ready_timeout: None,
            poll_interval: None,
            restart: crate::instances::RestartPolicy::default(),
            reset_after: None,
            engine_label: engine_label.into(),
        }
    }

    /// Move the locks once. The start operation shares them across proof attempts.
    pub fn take_locks(&mut self) -> Vec<FileLock> {
        if self.locks_taken {
            Vec::new()
        } else {
            self.locks_taken = true;
            std::mem::take(&mut self.locks)
        }
    }
}

/// One runner per alias. Cheap to share behind an `Arc`; every field below is this instance's own.
/// There is deliberately **no** static, `OnceLock`, "current" slot or process-wide operation lock
/// anywhere in this module: two runners constructed for two aliases of the same model are fully
/// independent (own port reservation, own job, own stdin pipe, own logs, own operation lock).
pub struct InstanceRunner {
    pub(crate) basalt_update: Option<crate::active::BasaltPublication>,
    /// Unique identity of this runner value (see [`RunnerToken`]).
    id: u64,
    alias: String,
    library: Library,
    ports: Arc<PortRegistry>,
    http: reqwest::Client,
    inner: Arc<StdMutex<Shared>>,
    /// One operation at a time **for this alias** (a start never waits on another alias's load,
    /// and a stop of this alias never waits on a start of that one).
    op: Arc<Mutex<()>>,
    events: broadcast::Sender<RunnerEvent>,
    /// How long the publish gate polls health. Kept per runner so a test can shorten it without
    /// touching another runner.
    poll_interval: Arc<StdMutex<Duration>>,
    /// How long a `Loading` answer may last when the request does not say. Per runner for the
    /// same reason as the poll interval.
    ready_timeout: Arc<StdMutex<Option<Duration>>>,
    /// For tests: the next spawned launch's job process query (and terminate) fail for this long
    /// after cleanup starts, so stop can report `CleanupStuck` with a real child alive.
    next_job_fault: Arc<StdMutex<Option<Duration>>>,
    /// For tests: how long a stop waits for the tree to empty before reporting `CleanupStuck`.
    stop_confirm_margin: Arc<StdMutex<Duration>>,
}

/// The runner's mutable present, behind one short-held std mutex (never held across an await that
/// waits for the child; the exit watcher holds it only to record facts).
#[derive(Default)]
struct Shared {
    state: RunnerState,
    reservation: Option<Reservation>,
    port: Option<u16>,
    engine_alias: Option<String>,
    pid: Option<u32>,
    run_dir: Option<PathBuf>,
    /// Set by a manual spawn and inherited unchanged by its automatic restarts.
    initial_run_dir: Option<PathBuf>,
    started_at: Option<String>,
    running_since: Option<Instant>,
    mmproj: Option<crate::types::MmprojChoice>,
    build: Option<crate::types::BuildRef>,
    restart_attempts: u32,
    /// The restart policy the current launch was started with; a crash relaunch inherits exactly
    /// this policy (same cap, same backoff) rather than the defaults.
    restart_policy: Option<crate::instances::RestartPolicy>,
    last_exit_line: Option<String>,
    last_exit_code: Option<i32>,
    cleanup_stuck: bool,
    cleanup_active: Option<u32>,
    published: bool,
    /// The current launch's watcher identity: a stale watcher from a previous launch must not
    /// record its facts over a newer launch. Bumped at every spawn.
    generation: u64,
    /// Whether the current `starting` generation is a crash relaunch with its own detached publish
    /// gate. Only those starts may be joined by a later caller; a manual start's gate holds the
    /// operation lock, so a free lock plus this bit is what makes joining safe.
    relaunch_starting: bool,
    /// The current launch's job, kept so `view()` can read its pids and the ownership proof can
    /// read its claimed set. Dropped (closing a Windows job, killing its members) only by the
    /// watcher, after the tree is down and empty, or by the runner's own drop.
    job: Option<Arc<JobObject>>,
    /// Tells the exit watcher to stop the child. A `watch` channel: the stop call and a dropped
    /// start future can both send, and the task only needs the fact.
    stop_tx: Option<watch::Sender<bool>>,
    /// The current launch's cleanup phase, observed (never consumed) by stops and starts.
    cleanup_rx: Option<watch::Receiver<CleanupPhase>>,
    /// The child's stdin, kept open as a pipe for the whole launch so a `StopRequest::Stdin`
    /// plan can write its one line. `None` once closed (after a stdin stop, or between launches).
    stdin: Option<tokio::process::ChildStdin>,
}

/// The fields the publish gate needs. They are shared with restart watchers so a crash
/// relaunch runs exactly the same health → ownership → warmup gate as the first launch.
#[derive(Clone)]
struct GateParts {
    basalt_update: Option<crate::active::BasaltPublication>,
    inner: Arc<StdMutex<Shared>>,
    alias: String,
    http: reqwest::Client,
    poll_interval: Arc<StdMutex<Duration>>,
    ready_timeout: Arc<StdMutex<Option<Duration>>>,
}

impl GateParts {
    /// The launch's claimed pids for the ownership proof: the child pid plus every pid in its
    /// job (Windows) or its process-group leader (Linux), recorded at spawn and re-read now.
    /// Never "a pid that looks alive", and never the job of a newer generation.
    fn claimed_pids(&self, spawned: &Spawned) -> Vec<u32> {
        claims_for(spawned.pid, Some(&spawned.job))
    }

    /// The publish gate's three steps, in order. On success the runner is `Running` and published;
    /// on any failure the caller tears the tree down and releases the port. The engine's own words
    /// travel in every failure.
    async fn run(
        &self,
        engine: &dyn Engine,
        spec: &ContractLaunchSpec,
        spawned: &Spawned,
        ready_timeout: Option<Duration>,
        poll_interval: Option<Duration>,
    ) -> GateOutcome {
        let poll = poll_interval
            .unwrap_or_else(|| *self.poll_interval.lock().unwrap_or_else(|p| p.into_inner()));
        let mut deadline: Option<Instant> = None;
        let mut warmup_timeout = None;
        let health_path = spec.endpoint.health_path.clone();
        loop {
            // A crash recorded a moment earlier is never overwritten by a late answer.
            {
                let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                if s.state == RunnerState::Failed || s.cleanup_stuck {
                    let detail = s
                        .last_exit_line
                        .clone()
                        .unwrap_or_else(|| log_tail(spawned.run_dir.as_path(), 40));
                    let code = s.last_exit_code;
                    return GateOutcome::Failed(RunnerFailure::EngineFailed {
                        detail,
                        exit_code: code,
                        // A crash recorded this line itself (its own log tail); the line above is
                        // already the engine's, so nothing here is added.
                        engine_words: None,
                    });
                }
                if s.state == RunnerState::Stopping {
                    return GateOutcome::Failed(RunnerFailure::Refused {
                        detail: format!(
                            "instance {:?} was stopped while starting; nothing was published",
                            self.alias
                        ),
                    });
                }
            }
            if let Some(pid) = spawned.pid {
                if !process_alive(pid) {
                    // Give the watcher one poll to record the crash (it owns the log tail).
                    tokio::time::sleep(poll).await;
                    let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    let detail = s
                        .last_exit_line
                        .clone()
                        .unwrap_or_else(|| log_tail(spawned.run_dir.as_path(), 40));
                    return GateOutcome::Failed(RunnerFailure::EngineFailed {
                        detail,
                        exit_code: s.last_exit_code,
                        engine_words: None,
                    });
                }
            }
            let health: Health = engine.health(spec).await;
            if deadline.is_none() {
                let timeout = ready_timeout
                    .or_else(|| *self.ready_timeout.lock().unwrap_or_else(|p| p.into_inner()))
                    .unwrap_or(health.ready_timeout);
                deadline = Some(Instant::now() + timeout);
                // Basalt's first completion can take much longer than a health
                // probe. Preserve the supervisor's configured warm-up budget.
                if spec.engine_id.as_engine_id() == Some(crate::EngineId::Basalt) {
                    warmup_timeout = Some(timeout);
                }
            }
            match health.state.clone() {
                Readiness::Ready => {
                    // Step 2: port ownership, proven against this launch's claimed pids.
                    let claimed = self.claimed_pids(spawned);
                    let proof_port = spawned.port;
                    let ownership = tokio::task::spawn_blocking(move || {
                        prove_port_ownership(proof_port, &claimed)
                    })
                    .await
                    .unwrap_or_else(|_| PortOwnership::Unproven {
                        reason: "the ownership proof task did not finish".into(),
                    });
                    if !ownership.is_owned() {
                        return GateOutcome::Unowned(RunnerFailure::PortUnowned {
                            alias: self.alias.clone(),
                            port: spawned.port,
                            owner_pid: ownership.owner_pid(),
                            detail: ownership.describe(spawned.port, &self.claimed_pids(spawned)),
                        });
                    }
                    // Step 3: the warm-up the contract asks for, sent by the runner itself. A
                    // refusal is never re-read as a pass: the engine's text is kept verbatim.
                    if let Some(warmup) = &health.warmup {
                        if let Err(failure) = self
                            .perform_warmup(spec, warmup.path.as_str(), warmup.max_tokens, warmup_timeout)
                            .await
                        {
                            return GateOutcome::Failed(failure);
                        }
                    }
                    // Still alive? A crash in the last moment wins over publishing.
                    if let Some(pid) = spawned.pid {
                        if !process_alive(pid)
                            || self.inner.lock().unwrap_or_else(|p| p.into_inner()).state
                                == RunnerState::Failed
                        {
                            let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                            let detail = s
                                .last_exit_line
                                .clone()
                                .unwrap_or_else(|| log_tail(spawned.run_dir.as_path(), 40));
                            return GateOutcome::Failed(RunnerFailure::EngineFailed {
                                detail,
                                exit_code: s.last_exit_code,
                                engine_words: None,
                            });
                        }
                    }
                    {
                        // A route becomes visible here, before the desktop adopts it.
                        // Serialize the full selection check and this transition with writers.
                        let _selection = match self.basalt_update.as_ref().map(crate::active::BasaltPublication::lock).transpose() {
                            Ok(lock) => lock,
                            Err(e) => return GateOutcome::Failed(RunnerFailure::Refused { detail: e.to_string() }),
                        };
                        let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                        if s.generation == spawned.generation && s.state == RunnerState::Starting {
                            s.state = RunnerState::Running;
                            s.published = true;
                            s.running_since = Some(Instant::now());
                            s.cleanup_stuck = false;
                            s.cleanup_active = None;
                            s.relaunch_starting = false;
                            s.last_exit_line = None;
                            s.last_exit_code = None;
                        } else {
                            return GateOutcome::Failed(RunnerFailure::Refused {
                                detail: format!(
                                    "instance {:?} changed state while its publish gate was running; nothing was published",
                                    self.alias
                                ),
                            });
                        }
                    }
                    self.log_note(
                        spawned.run_dir.as_path(),
                        &format!(
                            "published: health {} answered, port {} ownership proven, warmup {} — instance {:?} is running\n",
                            health_path,
                            spawned.port,
                            if health.warmup.is_some() { "passed" } else { "not declared" },
                            self.alias
                        ),
                    );
                    return GateOutcome::Published;
                }
                Readiness::Loading => {}
                Readiness::Refused(err) => {
                    // The refusal is the engine's own answer; when it carried the engine's sentence,
                    // that sentence is also what `last_exit.line` keeps when the log has no line
                    // of the engine's own (it answered over HTTP and wrote none).
                    let engine_words =
                        (!err.message.trim().is_empty()).then(|| err.message.clone());
                    let detail = match &engine_words {
                        Some(words) => words.clone(),
                        None => log_tail(spawned.run_dir.as_path(), 40),
                    };
                    self.log_note(
                        spawned.run_dir.as_path(),
                        &format!("health refused: {detail}\n"),
                    );
                    return GateOutcome::Failed(RunnerFailure::EngineFailed {
                        detail,
                        exit_code: err.exit_code,
                        engine_words,
                    });
                }
            }
            if Instant::now() >= deadline.expect("set on the first probe") {
                let tail = log_tail(spawned.run_dir.as_path(), 40);
                return GateOutcome::Failed(RunnerFailure::NotReady {
                    detail: format!(
                        "the engine did not become ready within {} seconds; its last log lines:\n{tail}",
                        deadline
                            .expect("set")
                            .duration_since(Instant::now())
                            .as_secs()
                            .max(1)
                    ),
                });
            }
            tokio::time::sleep(poll).await;
        }
    }

    /// Sends the declared warm-up request (the runner's step, after the ownership proof and before
    /// publishing). A non-2xx answer is the engine's refusal, kept verbatim: the JSON error message
    /// when the engine sends one (the fake helper's shape), else the body, else the status.
    async fn perform_warmup(
        &self,
        spec: &ContractLaunchSpec,
        path: &str,
        max_tokens: u32,
        timeout: Option<Duration>,
    ) -> std::result::Result<(), RunnerFailure> {
        let model = spec.endpoint.alias.clone();
        let body = serde_json::json!({
            "model": model,
            "messages": [{"role": "user", "content": "Hi"}],
            "max_tokens": max_tokens,
            "stream": false,
        })
        .to_string();
        let url = format!("http://127.0.0.1:{}{path}", spec.endpoint.port);
        let request = self.http.post(&url).header("content-type", "application/json").body(body);
        let request = match timeout {
            Some(limit) => request.timeout(limit),
            None => request,
        };
        let resp = request.send().await;
        match resp {
            Ok(r) if r.status().is_success() => Ok(()),
            Ok(r) => {
                let status = r.status();
                let text = r.text().await.unwrap_or_default();
                let (detail, engine_words) = warmup_refusal_text(status.as_u16(), &text);
                Err(RunnerFailure::WarmupRefused {
                    detail,
                    engine_words,
                })
            }
            Err(e) => Err(RunnerFailure::WarmupRefused {
                detail: format!("the warm-up request to {url} could not be delivered: {e}"),
                engine_words: None,
            }),
        }
    }

    /// Appends one runner note to this instance's own log (stderr.log tail, where the engine's
    /// words are). Best effort: a note never fails a start.
    fn log_note(&self, run_dir: &Path, note: &str) {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(run_dir.join("stderr.log"))
        {
            let _ = f.write_all(note.as_bytes());
        }
    }
}

/// One launch's worth of things the main task needs after spawning, while the watcher owns the
/// child and the locks. The job handle is shared here too so a gate teardown terminates this
/// generation's tree, never whichever newer generation the runner state may already name.
struct Spawned {
    port: u16,
    reservation: Reservation,
    pid: Option<u32>,
    run_dir: PathBuf,
    #[allow(dead_code)]
    started_at: String,
    generation: u64,
    job: Arc<JobObject>,
    cleanup_rx: watch::Receiver<CleanupPhase>,
    stop_tx: watch::Sender<bool>,
}

/// The synchronous relaunch spawn's result: the launch facts the publish gate needs, plus the
/// one-shot job-assignment verdict the new watcher sends before the engine resumes.
struct RelaunchSpawned {
    spawned: Spawned,
    spec: ContractLaunchSpec,
    assign_rx: oneshot::Receiver<std::io::Result<()>>,
}

impl InstanceRunner {
    /// A runner for `alias` in `library`, sharing `ports` with its sibling runners (the one
    /// process-wide value, handed in explicitly). The alias is validated exactly as the instance
    /// store validates it; a bad alias is refused here rather than becoming a file name.
    pub fn new(
        alias: impl Into<String>,
        library: Library,
        ports: Arc<PortRegistry>,
    ) -> std::result::Result<Self, RunnerFailure> {
        let alias = alias.into();
        validate_alias(&alias).map_err(|reason| RunnerFailure::BadFileName {
            detail: format!(
                "the instance alias {alias:?} cannot be used for a runner ({reason}); nothing was started"
            ),
        })?;
        let http = crate::download::http_client_builder()
            .timeout(Duration::from_secs(3))
            .no_proxy()
            .build()
            .expect("reqwest client");
        let (events, _) = broadcast::channel(64);
        Ok(Self {
            basalt_update: None,
            id: NEXT_RUNNER_ID.fetch_add(1, Ordering::Relaxed),
            alias,
            library,
            ports,
            http,
            inner: Arc::new(StdMutex::new(Shared::default())),
            op: Arc::new(Mutex::new(())),
            events,
            poll_interval: Arc::new(StdMutex::new(Duration::from_millis(250))),
            ready_timeout: Arc::new(StdMutex::new(None)),
            next_job_fault: Arc::new(StdMutex::new(None)),
            stop_confirm_margin: Arc::new(StdMutex::new(STOP_CONFIRM_MARGIN)),
        })
    }

    pub fn alias(&self) -> &str {
        &self.alias
    }

    /// This runner value's stable id (not reused when an alias is removed and recreated).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The runner identity and current launch generation, read together under the state lock.
    pub fn token(&self) -> RunnerToken {
        let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        RunnerToken { runner_id: self.id, generation: s.generation }
    }

    /// Failure is recorded before teardown. Only the watcher's confirmation also
    /// proves that this launch's process tree, port and locks have been released.
    pub(crate) fn failed_and_cleaned(&self) -> bool {
        let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        s.state == RunnerState::Failed
            && s.pid.is_none()
            && !s.cleanup_stuck
            && s.cleanup_rx.as_ref().is_some_and(|rx| *rx.borrow() == CleanupPhase::Done)
    }

    /// Receives every [`RunnerEvent`] from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<RunnerEvent> {
        self.events.subscribe()
    }

    fn emit(&self, ev: RunnerEvent) {
        let _ = self.events.send(ev);
    }

    fn gate_parts(&self) -> GateParts {
        GateParts {
            basalt_update: self.basalt_update.clone(),
            inner: self.inner.clone(),
            alias: self.alias.clone(),
            http: self.http.clone(),
            poll_interval: self.poll_interval.clone(),
            ready_timeout: self.ready_timeout.clone(),
        }
    }

    /// The runner's current view. Never blocks on the operation lock; the pid set is read from this
    /// launch's own job.
    pub fn view(&self) -> InstanceView {
        let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        view_from_shared(&self.alias, &s)
    }

    /// The view and the runner/generation identity, read atomically from the same state snapshot.
    pub fn view_with_token(&self) -> (InstanceView, RunnerToken) {
        let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        (
            view_from_shared(&self.alias, &s),
            RunnerToken { runner_id: self.id, generation: s.generation },
        )
    }

    /// Whether the instance is published (the publish gate passed and it is `running`).
    pub fn is_published(&self) -> bool {
        self.view().is_published()
    }

    /// The port this launch reserved, while it holds one. `None` when stopped/failed or not yet
    /// allocated — a published instance always has one.
    pub fn port(&self) -> Option<u16> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).port
    }

    /// Process ids of the current launch (every process in its job / group). Empty when nothing
    /// runs. Cheap and synchronous, so a sampler can call it per alias.
    pub fn engine_pids(&self) -> Vec<u32> {
        let job = self
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .job
            .clone();
        job.map(|j| j.pids()).unwrap_or_default()
    }

    /// For tests: shorten the health poll and the ready deadline of this runner only.
    #[doc(hidden)]
    pub fn set_poll_for_tests(&self, poll: Duration, ready_timeout: Duration) {
        *self.poll_interval.lock().unwrap_or_else(|p| p.into_inner()) = poll;
        *self.ready_timeout.lock().unwrap_or_else(|p| p.into_inner()) = Some(ready_timeout);
    }

    /// For tests: make the next launched job's process count/terminate fail for `age` from its
    /// creation, so a stop against a real child reports `CleanupStuck` deterministically.
    #[doc(hidden)]
    pub fn fail_next_job_query_for_tests(&self, age: Duration) {
        *self.next_job_fault.lock().unwrap_or_else(|p| p.into_inner()) = Some(age);
    }

    /// For tests: shorten this runner's stop confirmation wait (default: 30 s).
    #[doc(hidden)]
    pub fn set_stop_confirm_margin_for_tests(&self, margin: Duration) {
        *self.stop_confirm_margin.lock().unwrap_or_else(|p| p.into_inner()) = margin;
    }

    fn published_outcome(&self, v: InstanceView) -> RunnerOutcome {
        RunnerOutcome {
            alias: self.alias.clone(),
            published: true,
            spawned: false,
            port: v.port,
            pid: v.pid,
            run_dir: v.run_dir,
            error: None,
        }
    }

    /// Starts this instance and waits for the publish gate. Idempotent while running (a second
    /// call returns the published view's outcome); refused while a previous launch's cleanup has
    /// not finished, with the stuck sentence — and that refusal never touches another runner.
    ///
    /// The port is allocated by the runner (the caller never chooses it), handed to
    /// `engine.launch(.., port)`, and released on every failure path. A `launch` error starts no
    /// child: the reservation is released and the engine's text kept verbatim
    /// ([`RunnerFailure::LaunchRefused`]).
    pub async fn start(&self, req: LaunchRequest<'_>) -> RunnerOutcome {
        self.start_captured(req, &mut None).await
    }

    /// A different run folder belongs to the recorded launch only if the watcher
    /// inherited it from that launch. A new manual start resets this association.
    pub(crate) fn stopped_restart_time(&self, initial: &Path, stopped: &Path) -> Option<String> {
        let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if s.state != RunnerState::Stopped
            || s.pid.is_some()
            || s.cleanup_stuck
            || s.initial_run_dir.as_deref() != Some(initial)
            || s.run_dir.as_deref() != Some(stopped)
        {
            return None;
        }
        s.started_at.clone()
    }

    /// Hold the state across the final receipt commit, never across staging or fsync.
    pub(crate) fn publication_guard(&self, generation: u64) -> Option<impl Drop + '_> {
        self.published_state(generation)
    }

    fn published_state(&self, generation: u64) -> Option<std::sync::MutexGuard<'_, Shared>> {
        let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        (s.generation == generation && s.published && s.state == RunnerState::Running).then_some(s)
    }

    /// Check the actual endpoint and consume it without releasing the generation lock.
    pub(crate) fn with_publication(
        &self,
        generation: u64,
        pid: u32,
        port: u16,
        dir: &Path,
        consume: impl FnOnce(),
    ) -> Option<()> {
        let s = self.published_state(generation)?;
        if s.pid != Some(pid) || s.port != Some(port) || s.run_dir.as_deref() != Some(dir) {
            return None;
        }
        consume();
        Some(())
    }

    /// Only the spawn that passed this call's gate owns a new spec and generation.
    /// An idempotent start or a joined crash restart must never claim another plan.
    pub(crate) async fn start_captured(
        &self,
        mut req: LaunchRequest<'_>,
        published: &mut Option<(u64, ContractLaunchSpec)>,
    ) -> RunnerOutcome {
        *published = None;
        let _op = self.op.lock().await;
        let current = self.view();
        if current.state == RunnerState::Running && current.is_published() {
            return self.published_outcome(current);
        }
        // One alias has one starting generation. A crash relaunch's publish gate deliberately runs
        // outside the operation lock so a stop can interrupt it; therefore a start that arrives
        // while that relaunch is starting joins it here instead of spawning a parallel tree. An
        // orphaned non-restart `starting` launch is not joined: its live tree is refused by the
        // cleanup check below rather than duplicated.
        let starting_generation = {
            let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (s.state == RunnerState::Starting && s.relaunch_starting).then_some(s.generation)
        };
        if let Some(generation) = starting_generation {
            let configured_poll = *self.poll_interval.lock().unwrap_or_else(|p| p.into_inner());
            let wait_poll = std::cmp::max(configured_poll, Duration::from_millis(10));
            loop {
                let still_starting = {
                    let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    s.generation == generation && s.state == RunnerState::Starting
                };
                if !still_starting {
                    break;
                }
                tokio::time::sleep(wait_poll).await;
            }
            let current = self.view();
            if current.state == RunnerState::Running && current.is_published() {
                return self.published_outcome(current);
            }
        }
        // The previous launch's tree must be empty before a new one starts (section 2.2): a stuck
        // cleanup refuses with the locks still held, per instance.
        if let Some(failure) = self.stuck_refusal().await {
            return self.failed_outcome(failure);
        }
        self.reset_streak_if_aged(req.reset_after.unwrap_or(RESET_AFTER_DEFAULT));
        // Each watcher holds its own share until cleanup. Keep one across the gap
        // between the first watcher's Done and a fresh proof attempt.
        let locks = Arc::new(req.take_locks());
        let mut attempts_left = PORT_PROOF_RETRY + 1;
        #[allow(unused_assignments)]
        let mut last_unowned: Option<RunnerFailure> = None;
        loop {
            attempts_left -= 1;
            let reservation = match self.ports.acquire(&self.alias).await {
                Ok(r) => r,
                Err(e) => {
                    return self.failed_outcome(RunnerFailure::Failed {
                        detail: format!(
                            "instance {:?} could not reserve a loopback port: {e}",
                            self.alias
                        ),
                    })
                }
            };
            // `launch` gets the port the runner allocated. An error starts no child; the
            // reservation goes back in the same step and the error text is preserved verbatim.
            let mut spec =
                match req
                    .engine
                    .launch(req.prepared, req.preset, req.hw, reservation.port())
                {
                    Ok(s) => s,
                    Err(e) => {
                        self.ports.release(&reservation);
                        let detail = match &e {
                            ContractError::Blocked(b) => b.message.clone(),
                            ContractError::Failed(err) => err.message.clone(),
                        };
                        let code = e.block().map(|b| format!("{:?}", b.code));
                        return self.failed_outcome(RunnerFailure::LaunchRefused { detail, code });
                    }
                };
            // A colon (or any escape) in a generated file name is refused before anything is
            // written — the validate step below covers it too, but the runner writes the spec's
            // files itself on some paths and must never let one through (must-have 6).
            if let Some(bad) = spec
                .files
                .iter()
                .find(|f| !is_plain_generated_name(&f.name))
            {
                self.ports.release(&reservation);
                return self.failed_outcome(RunnerFailure::BadFileName {
                    detail: generated_name_refusal(&bad.name, &self.alias),
                });
            }
            let build_dir = req.prepared.build.build_dir.clone();
            let canonical = match spec.validate(&build_dir, reservation.port()) {
                Ok(exe) => exe,
                Err(e) => {
                    self.ports.release(&reservation);
                    return self.failed_outcome(RunnerFailure::LaunchRefused {
                        detail: e.message.clone(),
                        code: Some(format!("{:?}", e.code)),
                    });
                }
            };
            spec.executable = canonical;
            // The runner writes the spec's small files into the run folder before the spawn, with
            // `{run_dir}` resolved, exactly as the supervisor does today.
            let spawned = match self.spawn(&spec, &reservation, &req, locks.clone()).await {
                Ok(s) => s,
                Err(f) => {
                    self.ports.release(&reservation);
                    return self.failed_outcome(f);
                }
            };
            let outcome = self
                .publish_gate(
                    &*req.engine,
                    &spec,
                    &spawned,
                    req.ready_timeout,
                    req.poll_interval,
                )
                .await;
            match outcome {
                GateOutcome::Published => {
                    self.emit(RunnerEvent::Running { view: self.view() });
                    *published = Some((spawned.generation, spec));
                    return RunnerOutcome {
                        alias: self.alias.clone(),
                        published: true,
                        spawned: true,
                        port: Some(reservation.port()),
                        pid: spawned.pid,
                        run_dir: Some(spawned.run_dir.clone()),
                        error: None,
                    };
                }
                GateOutcome::Unowned(failure) => {
                    // Unpublished, tree down (the gate already stopped it), port released by the
                    // gate's teardown or here: retry the allocation once with a fresh candidate.
                    last_unowned = Some(failure.clone());
                    let down = self.teardown_failed_launch(&spawned, &failure).await;
                    if !down || attempts_left == 0 {
                        break;
                    }
                    // The teardown confirmed the tree is down; loop for the one re-allocation.
                }
                GateOutcome::Failed(failure) => {
                    self.teardown_failed_launch(&spawned, &failure).await;
                    return self.failed_outcome(failure);
                }
            }
        }
        self.failed_outcome(last_unowned.unwrap_or_else(|| RunnerFailure::Failed {
            detail: format!(
                "instance {:?} could not prove ownership of its port",
                self.alias
            ),
        }))
    }

    /// Tears a failed launch down in the order section 3 requires: the tree goes down first, the
    /// job empties, only then is the port reservation released. The watcher owns the child and the
    /// job; asking it to stop and waiting for its `CleanupPhase::Done` is what orders the release.
    ///
    /// The gate's failure is recorded exactly as a crash leaves its own: `state` failed, the
    /// engine's own last line and the exit code when the engine's exit produced one. A line a crash
    /// already recorded for this generation is never overwritten by the gate's (the watcher owns
    /// the log tail); the gate writes only where nothing did.
    async fn teardown_failed_launch(&self, spawned: &Spawned, failure: &RunnerFailure) -> bool {
        // A failed gate takes the tree down now (section 3): ask the watcher to stop, then kill
        // the job — a refused engine does not get a graceful deadline it never asked for here.
        let _ = spawned.stop_tx.send(true);
        if let Err(e) = spawned.job.terminate() {
            eprintln!(
                "plinth: instance {:?} job could not be terminated: {e}",
                self.alias
            );
        }
        let mut rx = spawned.cleanup_rx.clone();
        if !await_cleanup(&mut rx, CLEANUP_WAIT_MARGIN + Duration::from_secs(30)).await {
            // The watcher still owns the reservation and locks. Never supersede it.
            return false;
        }
        self.ports.release(&spawned.reservation);
        // A gate failure is a failed instance (section 2.2), never a leftover `starting`: the
        // watcher stops the tree on request and does not write a crash state for it.
        {
            // Unconditional within this generation: the watcher reports a requested stop as
            // `Stopped`, but a gate failure is a failure (section 2.2), and this teardown is the
            // only writer that knows the gate failed — so it has the last word for its launch.
            let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if s.generation == spawned.generation {
                s.state = RunnerState::Failed;
                s.published = false;
                // The engine's own words, the same field and the same shape a crash leaves
                // (`record_crash`): the last `error:` line of this attempt's log, else the sentence
                // the engine itself answered with, never a sentence Plinth wrote.
                if s.last_exit_line.is_none() {
                    s.last_exit_line = gate_exit_line(&spawned.run_dir, failure);
                }
                if s.last_exit_code.is_none() {
                    s.last_exit_code = failure.exit_code();
                }
            }
        }
        self.clear_launch_fields(spawned.generation);
        true
    }

    fn clear_launch_fields(&self, generation: u64) {
        let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation == generation {
            s.port = None;
            s.reservation = None;
            // `job` and `pid` stay until the watcher drops them: the view must keep naming the
            // tree it says is stuck, never a newer launch's.
        }
    }

    /// Stops this instance. Writes the engine's graceful request when the contract declares one
    /// (`StopRequest::Stdin` writes one line to the child's piped stdin; `Http` performs the
    /// request), waits the plan's deadline, then takes the whole job/process group down, confirms
    /// the job is empty, and only then releases the port and lets the model's locks go. A deliberate
    /// stop never triggers a crash restart. Stopping a stopped instance is a no-op outcome.
    pub async fn stop(&self, engine: &dyn Engine, spec: &ContractLaunchSpec) -> RunnerOutcome {
        self.stop_checked(engine, spec, None, |_| {}).await
    }

    /// Stops this instance only when its runner identity and launch generation are exactly
    /// `expected`. The identity check happens under the runner's operation lock, before
    /// `on_verified` runs: the registry uses that callback to wall the instance queue only after
    /// the stop is accepted, so a stale request never changes the replacement's queue or process.
    pub async fn stop_checked<F>(
        &self,
        engine: &dyn Engine,
        spec: &ContractLaunchSpec,
        expected: Option<RunnerToken>,
        on_verified: F,
    ) -> RunnerOutcome
    where
        F: FnOnce(u64),
    {
        let _op = self.op.lock().await;
        let view = self.view();
        if let Some(expected) = expected {
            if expected.runner_id != self.id || view.generation != expected.generation {
                return RunnerOutcome {
                    alias: self.alias.clone(),
                    published: false,
                    spawned: false,
                    port: None,
                    pid: None,
                    run_dir: view.run_dir,
                    error: Some(RunnerFailure::Refused {
                        detail: format!(
                            "instance {:?} was replaced by another runner or launch before the stop reached it; the newer launch was left alone",
                            self.alias
                        ),
                    }),
                };
            }
        }
        // The token check and queue change are atomic with respect to spawns/relaunches because
        // the operation lock is held here until the stop finishes.
        on_verified(view.generation);
        if view.state == RunnerState::Stopped && view.pid.is_none() && !view.cleanup_stuck {
            return RunnerOutcome {
                alias: self.alias.clone(),
                published: false,
                spawned: false,
                port: None,
                pid: None,
                run_dir: view.run_dir,
                error: None,
            };
        }
        // Mark the stopping state before the graceful request goes out, so the exit watcher's
        // crash recording (which checks this state) cannot mistake a requested stop for a crash.
        // The watcher's stop fact is sent at the same moment — before the request — because the
        // watcher kills the child as soon as it changes; the graceful request is then performed
        // against a child that is already being asked to stop, and `wait_tree_down` below waits
        // out the plan's deadline for the tree to empty on its own before the kill.
        let stop_tx_now = {
            let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            if s.state == RunnerState::Running || s.state == RunnerState::Starting {
                s.state = RunnerState::Stopping;
                s.published = false;
            }
            s.stop_tx.clone()
        };
        let _ = stop_tx_now.map(|tx| tx.send(true));
        // 1) The graceful half, when the engine asks for one, and the log says which path was used.
        let mut graceful_used: Option<String> = None;
        if let Some(plan) = engine.stop(spec) {
            let ran = self
                .perform_stop_plan(&plan.request, spec.endpoint.port)
                .await;
            graceful_used = Some(match ran {
                StopPath::Stdin => "stdin line".to_string(),
                StopPath::Http => stop_plan_label(&plan.request),
                StopPath::Failed(why) => {
                    format!("graceful request failed ({why}); killed the tree")
                }
            });
            if let Some(run_dir) = view.run_dir.as_deref() {
                let _ = std::fs::write(
                    run_dir.join("stop.txt"),
                    format!(
                        "stop path: {}\ndeadline: {}s\n",
                        graceful_used.as_deref().unwrap_or_default(),
                        plan.deadline.as_secs()
                    ),
                );
            }
            // Wait the graceful deadline for the tree to exit on its own (the watcher records the
            // exit without a crash, because a stop was asked for).
            if !self.wait_tree_down(plan.deadline).await {
                // 2) Deadline passed: take the whole job/process group down.
                self.kill_tree();
            }
        } else {
            self.kill_tree();
        }
        // 3) Confirm the job is empty; only then release the port.
        let confirm_margin = *self.stop_confirm_margin.lock().unwrap_or_else(|p| p.into_inner());
        let confirmed = self.wait_tree_down(confirm_margin).await;
        let view2 = self.view();
        if confirmed {
            if let Some(run_dir) = view2.run_dir.as_deref() {
                let note = format!(
                    "stop: {} — job empty, port {} released, model locks released\n",
                    graceful_used
                        .as_deref()
                        .unwrap_or("kill (no graceful plan)"),
                    view2
                        .port
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "none".into())
                );
                let _ = std::fs::OpenOptions::new()
                    .append(true)
                    .open(run_dir.join("stderr.log"))
                    .map(|mut f| {
                        use std::io::Write as _;
                        let _ = f.write_all(note.as_bytes());
                    });
            }
            self.emit(RunnerEvent::Stopped { view: self.view() });
            RunnerOutcome {
                alias: self.alias.clone(),
                published: false,
                spawned: false,
                port: None,
                pid: None,
                run_dir: view2.run_dir,
                error: None,
            }
        } else {
            let active = view2.cleanup_active;
            self.failed_outcome(RunnerFailure::CleanupStuck {
                detail: format!(
                    "instance {:?} was asked to stop but {} of its processes are still running; Plinth keeps the model's files locked until they exit and keeps trying in the background. Nothing of this instance was released early.",
                    self.alias,
                    active.map_or("some".to_string(), |n| n.to_string())
                ),
                active,
            })
        }
    }

    /// Performs one graceful stop request: one stdin line to the piped child stdin, or the HTTP
    /// request on the instance's own port. The contract returns the plan; the runner performs it.
    async fn perform_stop_plan(&self, request: &StopRequest, port: u16) -> StopPath {
        match request {
            StopRequest::Stdin { line } => {
                let mut stdin = {
                    let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
                    s.stdin.take()
                };
                match stdin.as_mut() {
                    Some(stdin) => {
                        use tokio::io::AsyncWriteExt as _;
                        let mut line = line.clone();
                        if !line.ends_with('\n') {
                            line.push('\n');
                        }
                        match stdin.write_all(line.as_bytes()).await {
                            Ok(()) => StopPath::Stdin,
                            Err(e) => {
                                StopPath::Failed(format!("writing the stop line to stdin: {e}"))
                            }
                        }
                    }
                    None => StopPath::Failed("the child's stdin pipe is already closed".into()),
                }
            }
            StopRequest::Http { method, path, body } => {
                let url = format!("http://127.0.0.1:{port}{path}");
                let parsed_method =
                    reqwest::Method::from_bytes(method.as_bytes()).unwrap_or(reqwest::Method::POST);
                let mut rb = self.http.request(parsed_method.clone(), &url);
                if let Some(body) = body {
                    rb = rb.body(body.clone());
                }
                match rb.send().await {
                    Ok(_) => StopPath::Http,
                    Err(e) => StopPath::Failed(format!("{parsed_method} {url}: {e}")),
                }
            }
        }
    }

    /// Asks the exit watcher to take the whole tree down (job terminate / group kill). The watcher
    /// owns the child and the job; the kill is confirmed by `wait_tree_down`, never assumed.
    pub(crate) fn kill_tree(&self) {
        let (stop_tx, job) = {
            let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (s.stop_tx.clone(), s.job.clone())
        };
        if let Some(tx) = stop_tx {
            let _ = tx.send(true);
        }
        if let Some(job) = job {
            if let Err(e) = job.terminate() {
                eprintln!(
                    "plinth: instance {alias:?} job could not be terminated: {e}",
                    alias = self.alias
                );
            }
        }
    }

    /// An observer of this launch only, including exits with no restart policy.
    pub(crate) fn cleanup(&self) -> Option<watch::Receiver<CleanupPhase>> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).cleanup_rx.clone()
    }

    /// Waits at most `within` for the current launch's cleanup to confirm the tree is empty.
    pub(crate) async fn wait_tree_down(&self, within: Duration) -> bool {
        let Some(mut rx) = self.cleanup() else {
            return self.view().pid.is_none() && !self.view().cleanup_stuck;
        };
        await_cleanup(&mut rx, within).await
    }

    /// The `failed`-cleanup refusal for a new start, if the previous launch has not finished
    /// cleaning up. Per instance: another runner is never consulted. The kernel's process count is
    /// the decisive fact: a crash restart may keep its watcher alive for backoff after the tree is
    /// empty, and that empty tree must not block a person's confirmed replacement start.
    async fn stuck_refusal(&self) -> Option<RunnerFailure> {
        let (active, confirmed, job, cleanup_channel_open, starting, relaunch_starting) = {
            let s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let confirmed = s
                .cleanup_rx
                .as_ref()
                .is_some_and(|rx| *rx.borrow() == CleanupPhase::Done);
            (
                s.cleanup_active,
                confirmed,
                s.job.clone(),
                s.cleanup_rx.is_some(),
                s.state == RunnerState::Starting,
                s.relaunch_starting,
            )
        };
        // The kernel query can scan `/proc` on Linux; never hold the runner's state mutex for it.
        let job_active = job.as_ref().map(|job| job.active_processes());
        let mut active = active;
        // A non-restart `starting` generation with a free operation lock belongs to a caller that
        // went away. Even before the suspended child is visible inside its job it is not a safe
        // launch slot: refuse it here; a stop remains the explicit way to tear that orphan down.
        let starting_incomplete = starting && !relaunch_starting && job.is_some();
        let processes_incomplete = starting_incomplete
            || match job_active {
                Some(Ok(0)) => {
                    active = None;
                    false
                }
                Some(Ok(n)) => {
                    active = Some(n);
                    true
                }
                Some(Err(_)) => true,
                None => false,
            };
        // After the job handle is dropped there is a short tail in which the watcher is still
        // releasing the reservation and locks. A crashed launch in restart backoff still has its
        // job handle (already empty), so this case does not block a manual replacement start.
        let tail_incomplete = job_active.is_none() && cleanup_channel_open && !confirmed;
        if processes_incomplete || tail_incomplete {
            let detail = match active {
                Some(n) if n > 0 => format!(
                    "instance {:?} cannot start yet because {n} of its previous launch's processes are still being cleaned up; the model's files stay locked until they exit. Nothing was started on this instance; other instances are not affected.",
                    self.alias
                ),
                _ => format!(
                    "instance {:?} cannot start yet because its previous launch's cleanup has not finished; the model's files stay locked until they exit. Nothing was started on this instance; other instances are not affected.",
                    self.alias
                ),
            };
            return Some(RunnerFailure::CleanupStuck { detail, active });
        }
        None
    }

    fn reset_streak_if_aged(&self, reset_after: Duration) {
        let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if s.restart_attempts > 0 {
            if let Some(since) = s.running_since {
                if since.elapsed() >= reset_after {
                    s.restart_attempts = 0;
                }
            }
        }
    }

    fn failed_outcome(&self, failure: RunnerFailure) -> RunnerOutcome {
        let v = self.view();
        RunnerOutcome {
            alias: self.alias.clone(),
            published: false,
            spawned: false,
            port: None,
            pid: v.pid,
            run_dir: v.run_dir,
            error: Some(failure),
        }
    }

    /// Spawns one launch: writes the spec's files into a fresh run folder, starts the canonical
    /// program in this launch's own job/process group with stdin piped and stdout/stderr to the
    /// per-instance logs, and hands child+job+locks to the exit watcher before returning (so a
    /// dropped start future is stopped by the watcher, never orphaned).
    async fn spawn(
        &self,
        spec: &ContractLaunchSpec,
        reservation: &Reservation,
        req: &LaunchRequest<'_>,
        locks: Arc<Vec<FileLock>>,
    ) -> std::result::Result<Spawned, RunnerFailure> {
        let run_dir = self
            .library
            .new_run_dir_named(&req.engine_label, Some(&self.alias))
            .map_err(|e| RunnerFailure::Failed {
                detail: format!(
                    "cannot create the run folder for instance {:?}: {e}",
                    self.alias
                ),
            })?;
        // `{run_dir}` in args/env/cwd/files, resolved against this run folder.
        let resolved = resolve_spec(spec, &run_dir);
        write_spec_files(&run_dir, &resolved).map_err(|failure| failure)?;
        self.write_launch_record(&run_dir, &resolved, reservation.port());
        let stdout = std::fs::File::create(run_dir.join("stdout.log")).map_err(|e| {
            RunnerFailure::Failed {
                detail: format!(
                    "cannot create {}: {e}",
                    run_dir.join("stdout.log").display()
                ),
            }
        })?;
        let stderr = std::fs::File::create(run_dir.join("stderr.log")).map_err(|e| {
            RunnerFailure::Failed {
                detail: format!(
                    "cannot create {}: {e}",
                    run_dir.join("stderr.log").display()
                ),
            }
        })?;
        let mut job = JobObject::new().map_err(|e| RunnerFailure::Failed {
            detail: format!(
                "cannot create the job object for instance {:?}: {e}",
                self.alias
            ),
        })?;
        if let Some(age) = self.next_job_fault.lock().unwrap_or_else(|p| p.into_inner()).take() {
            job.fail_query_for_tests(age);
            job.fail_terminate_for_tests(age);
            job.start_failure_windows();
        }
        let mut cmd = Command::new(&resolved.executable);
        plinth_runtime::dialogs::no_system_error_dialogs();
        if resolved.env_clear {
            cmd.env_clear();
        }
        cmd.args(&resolved.args)
            .envs(&resolved.env)
            .current_dir(&resolved.cwd)
            // stdin stays an open pipe for the whole launch: a `StopRequest::Stdin` plan writes
            // one line to it (section 9 of the contract). It is never `Stdio::null()`.
            .stdin(std::process::Stdio::piped())
            .stdout(stdout)
            .stderr(stderr)
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // CREATE_NO_WINDOW | CREATE_SUSPENDED: created suspended, put into the job by the
            // watcher, then resumed — nothing it starts can escape the job (section 2.6).
            cmd.creation_flags(0x0800_0000 | 0x0000_0004);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                return Err(
                    crate::error::Error::start_spawn(&resolved.executable, &run_dir, e)
                        .into_runner_failure(&run_dir),
                );
            }
        };
        let stdin = child.stdin.take();
        let pid = child.id();
        let started_at = utc_iso(SystemTime::now());
        let (stop_tx, stop_rx) = watch::channel(false);
        let (cleanup_tx, cleanup_rx) = watch::channel(CleanupPhase::Running);
        let (assign_tx, assign_rx) = oneshot::channel::<std::io::Result<()>>();
        let generation = {
            let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            s.generation += 1;
            s.generation
        };
        let job = Arc::new(job);
        // A crashed launch whose restart is still pending can be superseded by this confirmed
        // manual start. Its tree is empty by the start refusal before spawn, so its candidate port
        // is done with here; the old watcher cannot release it after the generation changes.
        let (superseded, superseded_stop) = {
            let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            (s.reservation.take(), s.stop_tx.clone())
        };
        if let Some(old) = superseded {
            self.ports.release(&old);
        }
        // Record this launch before the watcher runs: the view names its port, pid, job and locks
        // from the spawn on, and a dropped start future leaves the watcher to stop it.
        {
            let mut s = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            s.state = RunnerState::Starting;
            s.reservation = Some(reservation.clone());
            s.port = Some(reservation.port());
            s.engine_alias = Some(spec.endpoint.alias.clone());
            s.mmproj = req.prepared.options.mmproj.clone();
            s.build = req.prepared.options.build.clone();
            s.pid = pid;
            s.run_dir = Some(run_dir.clone());
            s.initial_run_dir = Some(run_dir.clone());
            s.started_at = Some(started_at.clone());
            s.running_since = None;
            s.published = false;
            s.cleanup_stuck = false;
            s.cleanup_active = None;
            s.job = Some(job.clone());
            s.stop_tx = Some(stop_tx.clone());
            s.cleanup_rx = Some(cleanup_rx.clone());
            s.stdin = stdin;
            s.generation = generation;
            s.relaunch_starting = false;
            s.restart_policy = Some(req.restart.clone());
        }
        // Replacing the stop sender would already wake the previous watcher when the old sender
        // drops, but the cancellation is intentional rather than incidental: a confirmed manual
        // start supersedes any crash relaunch still pending for the older generation.
        if let Some(tx) = superseded_stop {
            let _ = tx.send(true);
        }
        let watcher = WatcherArgs {
            runner: self.clone_handle(),
            generation,
            child,
            job: job.clone(),
            stop_rx,
            locks,
            cleanup_tx,
            assign_tx: Some(assign_tx),
            spec: resolved.clone(),
            engine: req.engine.clone(),
            ready_timeout: req.ready_timeout,
            poll_interval: req.poll_interval,
            restart: req.restart.clone(),
            reset_after: req.reset_after.unwrap_or(RESET_AFTER_DEFAULT),
        };
        let handle = tokio::spawn(run_watcher(watcher));
        self.store_watcher(generation, handle);
        // The job assignment (suspended child into the job, then resume) happens in the watcher,
        // which owns the child: it says whether the engine really started.
        match assign_rx.await {
            Ok(Ok(())) => Ok(Spawned {
                port: reservation.port(),
                reservation: reservation.clone(),
                pid,
                run_dir,
                started_at,
                generation,
                job,
                cleanup_rx,
                stop_tx,
            }),
            Ok(Err(e)) => Err(RunnerFailure::Failed {
                detail: format!(
                    "instance {:?} could not be put into its job/process group before it ran: {e}; it was killed and reaped by its watcher",
                    self.alias
                ),
            }),
            Err(_) => Err(RunnerFailure::Failed {
                detail: format!(
                    "instance {:?} watcher stopped before the process could be put into its job",
                    self.alias
                ),
            }),
        }
    }

    /// The publish gate's three steps, in order. On success the runner is `Running` and published;
    /// on any failure the caller tears the tree down and releases the port. The engine's own words
    /// travel in every failure.
    async fn publish_gate(
        &self,
        engine: &dyn Engine,
        spec: &ContractLaunchSpec,
        spawned: &Spawned,
        ready_timeout: Option<Duration>,
        poll_interval: Option<Duration>,
    ) -> GateOutcome {
        self.gate_parts()
            .run(engine, spec, spawned, ready_timeout, poll_interval)
            .await
    }

    fn write_launch_record(&self, run_dir: &Path, spec: &ContractLaunchSpec, port: u16) {
        let record = serde_json::json!({
            "alias": self.alias,
            "engine": spec.engine_id.as_str(),
            "port": port,
            "health_path": spec.endpoint.health_path,
            "engine_alias": spec.endpoint.alias,
            "started_at": utc_iso(SystemTime::now()),
        });
        if let Ok(bytes) = serde_json::to_vec_pretty(&record) {
            let _ = std::fs::write(run_dir.join("launch.json"), bytes);
        }
        let _ = std::fs::write(run_dir.join("launch.bat"), to_bat(spec));
    }

    /// A handle the watcher task keeps: the watcher outlives any one start/stop call and must be
    /// able to record facts on the runner without a second strong owner cycle. The runner is held
    /// by the caller (the registry) for the host's lifetime; the watcher holds an `Arc` to the same
    /// value through this clone of the shared state, not through `self`.
    fn clone_handle(&self) -> RunnerHandle {
        let inner = self.inner.clone();
        RunnerHandle {
            inner: self.inner.clone(),
            alias: self.alias.clone(),
            library: self.library.clone(),
            ports: self.ports.clone(),
            op: self.op.clone(),
            events: self.events.clone(),
            gate: self.gate_parts(),
            run_dir_of: Arc::new(move |generation| {
                let s = inner.lock().unwrap_or_else(|p| p.into_inner());
                if s.generation == generation {
                    s.run_dir.clone()
                } else {
                    None
                }
            }),
        }
    }

    fn store_watcher(&self, _generation: u64, _handle: JoinHandle<()>) {
        // The watcher task is detached on purpose (the supervisor does the same): `cleanup_rx`
        // is the confirmation every caller observes, and the task owns the child/job/locks from
        // the spawn on, so nothing needs to join it. Dropping the handle detaches it.
    }
}

/// How long a crashed launch's restart counter is kept (section 2.4's `reset_after_secs` default).
/// The instance file (schema 1) has no field for it yet; the runner's request option owns it.
pub const RESET_AFTER_DEFAULT: Duration = Duration::from_secs(300);

/// The shared state the exit watcher records into — the same `inner` the runner's methods read,
/// without a back-reference to the runner (so the watcher cannot keep a dropped runner alive, and
/// a runner dropped by its owner still lets the watcher finish its teardown).
pub struct RunnerHandle {
    inner: Arc<StdMutex<Shared>>,
    alias: String,
    library: Library,
    ports: Arc<PortRegistry>,
    op: Arc<Mutex<()>>,
    events: broadcast::Sender<RunnerEvent>,
    gate: GateParts,
    run_dir_of: Arc<dyn Fn(u64) -> Option<PathBuf> + Send + Sync>,
}

impl RunnerHandle {
    /// Relaunches the *same* resolved launch after a crash: a fresh run folder, a fresh port
    /// reservation, a fresh job/process group and a fresh stdin pipe — with the identical command
    /// line apart from the port argument the runner allocated (the one thing a relaunch may
    /// change, because a port belongs to one launch). No parameter is changed and no
    /// `retry_launch` is consulted: that is the crash policy's non-negotiable (section 2.4).
    /// The new launch is handed to a fresh watcher, which records `Starting`; once the watcher
    /// confirms the process entered its job, the same health → ownership → warmup publish gate as
    /// the first launch runs before the instance can become `Running` again.
    async fn relaunch_same(
        handle: RunnerHandle,
        generation: u64,
        attempt: u32,
        mut stop_rx: watch::Receiver<bool>,
        spec: ContractLaunchSpec,
        engine: Arc<dyn Engine>,
        locks: Arc<Vec<FileLock>>,
        ready_timeout: Option<Duration>,
        poll_interval: Option<Duration>,
    ) -> Result<bool, String> {
        // A crash relaunch serializes its spawn with a person's start. The publish gate stays
        // outside the operation lock so a stop remains responsive; a start that arrives during it
        // joins the existing starting generation instead of spawning a parallel tree. If the
        // person's start won the lock first, its spawn advanced the generation and this pending
        // relaunch is superseded rather than retried as an error.
        let relaunched = {
            // While this waiter is queued behind a person's start or stop it owns nothing. A stop
            // fact must still wake it: otherwise the stopper could hold the operation lock while
            // waiting for this watcher to confirm cleanup, with both sides waiting on each other.
            let op = tokio::select! {
                _ = stop_rx.changed() => return Ok(false),
                guard = handle.op.lock() => guard,
            };
            let _op = op;
            let current = {
                let s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
                s.generation == generation
            };
            if !current {
                return Ok(false);
            }
            let reservation = handle
                .ports
                .acquire(&handle.alias)
                .await
                .map_err(|e| format!("no port could be reserved for the restart: {e}"))?;
            let relaunched = handle.relaunch_spawn(
                &spec,
                &reservation,
                attempt,
                engine.clone(),
                locks,
                ready_timeout,
                poll_interval,
            )?;
            // Announce the attempt only after its process and watcher really exist. The spawn has
            // already recorded the generation's attempt count, so this only emits the event and
            // can never overwrite a crash the fast watcher recorded first.
            let _ = handle.events.send(RunnerEvent::Restarting {
                view: view_of(&handle),
                attempt,
            });
            relaunched
        };
        let RelaunchSpawned {
            spawned,
            spec: resolved,
            assign_rx,
        } = relaunched;
        match assign_rx.await {
            Ok(Ok(())) => {
                tokio::spawn(run_relaunch_publish_gate(
                    handle.clone_parts(),
                    engine,
                    resolved,
                    spawned,
                    ready_timeout,
                    poll_interval,
                ));
                Ok(true)
            }
            Ok(Err(e)) => Err(format!(
                "the relaunched engine could not be put into its job/process group before it ran: {e}"
            )),
            Err(_) => Err(
                "the relaunched engine's watcher stopped before the process could be put into its job"
                    .to_string(),
            ),
        }
    }

    /// The restart policy the current launch was started with, kept on the runner so a crash
    /// relaunch inherits exactly the same policy (the watcher of a relaunched engine must apply
    /// the same cap and backoff, not the defaults).
    fn restart_policy_snapshot(&self) -> crate::instances::RestartPolicy {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .restart_policy
            .clone()
            .unwrap_or_default()
    }

    /// The synchronous half of a relaunch: fresh run folder, fresh job, fresh stdin pipe, with the
    /// identical command line apart from the port this launch reserved.
    fn relaunch_spawn(
        &self,
        spec: &ContractLaunchSpec,
        reservation: &Reservation,
        attempt: u32,
        engine: Arc<dyn Engine>,
        locks: Arc<Vec<FileLock>>,
        ready_timeout: Option<Duration>,
        poll_interval: Option<Duration>,
    ) -> Result<RelaunchSpawned, String> {
        match self.relaunch_spawn_inner(
            spec,
            reservation,
            attempt,
            engine,
            locks,
            ready_timeout,
            poll_interval,
        ) {
            Ok(spawned) => Ok(spawned),
            Err(why) => {
                // A spawn error before the launch is recorded owns no watcher that could release
                // this candidate later; the reservation goes back with the error.
                self.ports.release(reservation);
                Err(why)
            }
        }
    }

    fn relaunch_spawn_inner(
        &self,
        spec: &ContractLaunchSpec,
        reservation: &Reservation,
        attempt: u32,
        engine: Arc<dyn Engine>,
        locks: Arc<Vec<FileLock>>,
        ready_timeout: Option<Duration>,
        poll_interval: Option<Duration>,
    ) -> Result<RelaunchSpawned, String> {
        let alias = self.alias.clone();
        let library = self.library.clone();
        let next_handle = self.clone_parts();
        let run_dir = library
            .new_run_dir_named(spec.engine_id.as_str(), Some(&alias))
            .map_err(|e| format!("cannot create the restart run folder: {e}"))?;
        let with_port = with_port(&spec, reservation.port());
        let resolved = resolve_spec(&with_port, &run_dir);
        write_spec_files(&run_dir, &resolved).map_err(|f| f.detail().to_string())?;
        let stdout = std::fs::File::create(run_dir.join("stdout.log")).map_err(|e| {
            format!(
                "cannot create {}: {e}",
                run_dir.join("stdout.log").display()
            )
        })?;
        let stderr = std::fs::File::create(run_dir.join("stderr.log")).map_err(|e| {
            format!(
                "cannot create {}: {e}",
                run_dir.join("stderr.log").display()
            )
        })?;
        let job = JobObject::new()
            .map_err(|e| format!("cannot create the job object for the restart: {e}"))?;
        // Built in its own synchronous scope: a `Command` must never live across an await in the
        // relaunch future (on Windows the command builder is not `Send`).
        let mut child = {
            let mut cmd = Command::new(&resolved.executable);
            if resolved.env_clear {
                cmd.env_clear();
            }
            cmd.args(&resolved.args)
                .envs(&resolved.env)
                .current_dir(&resolved.cwd)
                .stdin(std::process::Stdio::piped())
                .stdout(stdout)
                .stderr(stderr)
                .kill_on_drop(true);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000 | 0x0000_0004);
            }
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            cmd.spawn()
        }
        .map_err(|e| format!("could not start {}: {e}", resolved.executable.display()))?;
        let stdin = child.stdin.take();
        let pid = child.id();
        let (stop_tx, stop_rx) = watch::channel(false);
        let (cleanup_tx, cleanup_rx) = watch::channel(CleanupPhase::Running);
        let (assign_tx, assign_rx) = oneshot::channel::<std::io::Result<()>>();
        // The crashed watcher's locks move forward with the restart lineage: the relaunched
        // engine reads the same model files, so the shared start locks are never dropped between
        // the crashed process exiting and the replacement watcher taking ownership.
        let generation = {
            let mut s = next_handle.inner.lock().unwrap_or_else(|p| p.into_inner());
            s.generation += 1;
            s.generation
        };
        let job = Arc::new(job);
        let started_at = utc_iso(SystemTime::now());
        // The crashed launch's reservation is done with: its port belongs to a dead launch, and
        // the new launch holds its own (just reserved). Release the old one here, by id, so the
        // registry never leaks a superseded launch's candidate — the old watcher cannot release
        // it (its generation no longer matches the shared state, by design).
        let superseded = next_handle
            .inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .reservation
            .take();
        if let Some(old) = superseded {
            self.ports.release(&old);
        }
        {
            let mut s = next_handle.inner.lock().unwrap_or_else(|p| p.into_inner());
            s.state = RunnerState::Starting;
            s.reservation = Some(reservation.clone());
            s.port = Some(reservation.port());
            s.pid = pid;
            s.run_dir = Some(run_dir.clone());
            s.started_at = Some(started_at.clone());
            s.running_since = None;
            s.published = false;
            s.cleanup_stuck = false;
            s.cleanup_active = None;
            s.job = Some(job.clone());
            s.stop_tx = Some(stop_tx.clone());
            s.cleanup_rx = Some(cleanup_rx.clone());
            s.stdin = stdin;
            s.generation = generation;
            s.restart_attempts = attempt;
            s.relaunch_starting = true;
        }
        let args = WatcherArgs {
            runner: next_handle,
            generation,
            child,
            job: job.clone(),
            stop_rx,
            locks,
            cleanup_tx,
            assign_tx: Some(assign_tx),
            spec: resolved.clone(),
            engine,
            ready_timeout,
            poll_interval,
            restart: self.restart_policy_snapshot(),
            reset_after: RESET_AFTER_DEFAULT,
        };
        tokio::spawn(run_watcher(args));
        Ok(RelaunchSpawned {
            spawned: Spawned {
                port: reservation.port(),
                reservation: reservation.clone(),
                pid,
                run_dir,
                started_at,
                generation,
                job,
                cleanup_rx,
                stop_tx,
            },
            spec: resolved,
            assign_rx,
        })
    }
}

fn claims_for(pid: Option<u32>, job: Option<&JobObject>) -> Vec<u32> {
    let mut claimed: Vec<u32> = Vec::new();
    if let Some(pid) = pid {
        claimed.push(pid);
    }
    if let Some(job) = job {
        for pid in job.pids() {
            if !claimed.contains(&pid) {
                claimed.push(pid);
            }
        }
        if let Some(leader) = job.leader_pid() {
            if !claimed.contains(&leader) {
                claimed.push(leader);
            }
        }
    }
    claimed
}

/// Sends the job-assignment verdict once, taking the sender out of its `Option` slot (the watcher
/// args struct itself is borrowed again by the teardown paths below, so the sender cannot move
/// out of it directly).
fn replace_assign(
    slot: &mut Option<oneshot::Sender<std::io::Result<()>>>,
    verdict: std::io::Result<()>,
) {
    if let Some(tx) = slot.take() {
        let _ = tx.send(verdict);
    }
}

/// The relaunch spec on its new reserved port: the endpoint and any `--port <n>` style argument
/// the first launch carried are retargeted, everything else is byte-identical (that is what "the
/// same launch" means — no parameter change). The scan replaces the exact old port token wherever
/// it stands as its own argv element.
fn with_port(spec: &ContractLaunchSpec, new_port: u16) -> ContractLaunchSpec {
    let old = spec.endpoint.port.to_string();
    let new = new_port.to_string();
    let args = spec
        .args
        .iter()
        .map(|a| if *a == old { new.clone() } else { a.clone() })
        .collect();
    let mut out = spec.clone();
    out.args = args;
    out.endpoint.port = new_port;
    out
}

/// The gate's three outcomes.
enum GateOutcome {
    Published,
    /// Ownership could not be proven: retry the allocation once, then fail unpublished.
    Unowned(RunnerFailure),
    Failed(RunnerFailure),
}

/// Which path a graceful stop took, for the per-instance log.
enum StopPath {
    Stdin,
    Http,
    Failed(String),
}

fn stop_plan_label(request: &StopRequest) -> String {
    match request {
        StopRequest::Http { method, path, .. } => format!("{method} {path}"),
        StopRequest::Stdin { line } => format!("stdin line {line:?}"),
    }
}

/// `true` when `name` is one plain file name inside the run folder: no separator, no drive prefix,
/// no `:` at all (a Windows alternate data stream such as `run.json:evil` or `x::$DATA`), not
/// `.`/`..`, not empty. The same rule `LaunchSpec::validate` enforces, applied by the runner to
/// every generated name it is handed — including names that never reach `validate` — so a colon
/// anywhere in a generated name is refused with an actionable error on every platform.
pub fn is_plain_generated_name(name: &str) -> bool {
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains(':') {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

/// The refusal sentence for a generated name that cannot be used (must-have 6): names the file,
/// says why a colon is refused, and says what to do instead. Actionable, never a bare code.
pub fn generated_name_refusal(name: &str, alias: &str) -> String {
    if name.contains(':') {
        format!(
            "the generated file name {name:?} for instance {alias:?} contains ':'; on Windows a colon names a drive or an alternate data stream (for example `run.json:evil`), so Plinth refuses it instead of writing outside the run folder. Rename the file to a plain name without a colon and start again; nothing was started."
        )
    } else {
        format!(
            "the generated file name {name:?} for instance {alias:?} is not one plain file name inside the run folder (a separator, `..` or an empty name would leave it). Use a plain name such as `run.json` and start again; nothing was started."
        )
    }
}

/// Writes the spec's `files` into `run_dir` (contents already `{run_dir}`-resolved). Every name is
/// checked with [`is_plain_generated_name`] first — including on the runner's own write path, so a
/// colon can never reach the file system from here.
fn write_spec_files(
    run_dir: &Path,
    spec: &ContractLaunchSpec,
) -> std::result::Result<(), RunnerFailure> {
    for f in &spec.files {
        if !is_plain_generated_name(&f.name) {
            return Err(RunnerFailure::BadFileName {
                detail: generated_name_refusal(&f.name, &format!("run in {}", run_dir.display())),
            });
        }
        std::fs::write(run_dir.join(&f.name), &f.contents).map_err(|e| RunnerFailure::Failed {
            detail: format!(
                "cannot write {} for the run folder: {e}",
                run_dir.join(&f.name).display()
            ),
        })?;
    }
    Ok(())
}

/// `{run_dir}` replaced in args, env, cwd and file contents (`.json` contents get doubled
/// backslashes, exactly as the supervisor's resolve does today).
fn resolve_spec(spec: &ContractLaunchSpec, run_dir: &Path) -> ContractLaunchSpec {
    let dir = run_dir.to_string_lossy().into_owned();
    let sub = |s: &str| s.replace(RUN_DIR, &dir);
    ContractLaunchSpec {
        engine_id: spec.engine_id.clone(),
        executable: PathBuf::from(sub(&spec.executable.to_string_lossy())),
        args: spec.args.iter().map(|a| sub(a)).collect(),
        env: spec.env.iter().map(|(k, v)| (k.clone(), sub(v))).collect(),
        env_clear: spec.env_clear,
        cwd: PathBuf::from(sub(&spec.cwd.to_string_lossy())),
        endpoint: spec.endpoint.clone(),
        files: spec
            .files
            .iter()
            .map(|f| crate::types::SpecFile {
                name: f.name.clone(),
                contents: if f.name.ends_with(".json") {
                    f.contents.replace(RUN_DIR, &dir.replace('\\', "\\\\"))
                } else {
                    f.contents.replace(RUN_DIR, &dir)
                },
            })
            .collect(),
    }
}

/// The `.bat` reproduction of a contract launch (the supervisor writes one per run today). A launch that
/// requires a cleared environment gets the same non-executable notice as [`LaunchSpec::to_bat`]; its managed
/// start still clears the child's environment itself.
fn to_bat(spec: &ContractLaunchSpec) -> String {
    if spec.env_clear {
        return crate::types::non_executable_batch_note(&spec.engine_id.to_string(), spec.endpoint.port);
    }
    let mut out = String::from("@echo off\r\n");
    out.push_str(&format!(
        "rem Plinth launch: {} on port {}\r\n",
        spec.engine_id, spec.endpoint.port
    ));
    out.push_str(&format!("cd /d {}\r\n", quote(&spec.cwd.to_string_lossy())));
    for (k, v) in &spec.env {
        out.push_str(&format!("set \"{k}={}\"\r\n", v.replace('%', "%%")));
    }
    out.push_str(&quote(&spec.executable.to_string_lossy()));
    for a in &spec.args {
        out.push(' ');
        out.push_str(&quote(a));
    }
    out.push_str("\r\n");
    out
}

fn quote(a: &str) -> String {
    let plain = !a.is_empty()
        && a.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:/\\=,+@".contains(c));
    if plain {
        return a.to_string();
    }
    format!("\"{}\"", a.replace('%', "%%").replace('"', "\\\""))
}

/// The engine's refusal text out of a warm-up body: the JSON `error.message` (the fake helper's
/// shape) when present, else `error` as a string, else the body trimmed, else the status. The
/// engine's words, unchanged apart from the extraction. The second half is the engine's own
/// sentence alone — `None` when the body carried none and the status-only sentence is Plinth's —
/// so `last_exit.line` never keeps Plinth's wording in its place.
fn warmup_refusal_text(status: u16, body: &str) -> (String, Option<String>) {
    let text = body.trim();
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(m) = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(|m| m.as_str())
        {
            if !m.trim().is_empty() {
                return (m.to_string(), Some(m.to_string()));
            }
        }
        if let Some(m) = v.get("error").and_then(|e| e.as_str()) {
            if !m.trim().is_empty() {
                return (m.to_string(), Some(m.to_string()));
            }
        }
        if let Some(m) = v.get("message").and_then(|m| m.as_str()) {
            if !m.trim().is_empty() {
                return (m.to_string(), Some(m.to_string()));
            }
        }
    }
    // An empty JSON object carries no engine words either: keep the status-only sentence.
    if text.is_empty() || text == "{}" {
        (
            format!("the engine refused its first request (HTTP {status})"),
            None,
        )
    } else {
        (
            format!("the engine refused its first request (HTTP {status}): {text}"),
            None,
        )
    }
}

/// How much of the engine's own line `last_exit.line` keeps (docs/instances-v1.md section 1.2 and
/// question 11): that line is evidence, not a log dump, and the instance record refuses a longer one.
const LAST_EXIT_LINE_CAP: usize = 4096;

/// `line` cut to what the instance record accepts (4 KiB), on a character boundary. The engine's
/// own words are kept as they are; only a line too long for the record is shortened.
pub fn capped_exit_line(line: &str) -> String {
    if line.chars().count() <= LAST_EXIT_LINE_CAP {
        return line.to_string();
    }
    line.chars()
        .take(LAST_EXIT_LINE_CAP - 1)
        .chain(std::iter::once('\u{2026}'))
        .collect()
}

/// The engine's own last error line for a failed gate, selected the way `Ended::Crashed.detail`
/// selects it (`crate::error::last_engine_error_line`). An engine that wrote no `error:` line of
/// its own but answered with one (its health refusal, its warm-up refusal) keeps that sentence,
/// verbatim. A failure without the engine's words leaves the line empty rather than filled in
/// with Plinth's: a timeout, an unproven port or a cleanup refusal is never the engine's wording.
fn gate_exit_line(run_dir: &Path, failure: &RunnerFailure) -> Option<String> {
    let tail = log_tail(run_dir, 40);
    let line = crate::error::last_engine_error_line(&tail)
        .or_else(|| failure.engine_words().map(str::to_string))?;
    Some(capped_exit_line(&line))
}

/// Observes a cleanup phase until `Done`, at most `within`. A channel that closes without `Done`
/// is not a confirmation.
async fn await_cleanup(rx: &mut watch::Receiver<CleanupPhase>, within: Duration) -> bool {
    let confirmed = async {
        loop {
            if *rx.borrow_and_update() == CleanupPhase::Done {
                return true;
            }
            if rx.changed().await.is_err() {
                return false;
            }
        }
    };
    tokio::time::timeout(within, confirmed)
        .await
        .unwrap_or(false)
}

impl From<crate::error::Error> for RunnerFailure {
    fn from(e: crate::error::Error) -> Self {
        RunnerFailure::Failed {
            detail: e.to_string(),
        }
    }
}

trait IntoRunnerFailure {
    fn into_runner_failure(self, run_dir: &Path) -> RunnerFailure;
}

impl IntoRunnerFailure for crate::error::Error {
    fn into_runner_failure(self, _run_dir: &Path) -> RunnerFailure {
        RunnerFailure::Failed {
            detail: self.to_string(),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// the exit watcher
// ---------------------------------------------------------------------------------------------

/// Runs the publish gate for one crash relaunch. Unlike the first start there is no caller left
/// to await the result, so this task owns the success event and the failure teardown for that
/// generation. A user stop already in progress stays a stop: the gate must not turn it into a
/// launch failure or race its teardown.
async fn run_relaunch_publish_gate(
    handle: RunnerHandle,
    engine: Arc<dyn Engine>,
    spec: ContractLaunchSpec,
    spawned: Spawned,
    ready_timeout: Option<Duration>,
    poll_interval: Option<Duration>,
) {
    let outcome = handle
        .gate
        .run(&*engine, &spec, &spawned, ready_timeout, poll_interval)
        .await;
    match outcome {
        GateOutcome::Published => {
            let publish = {
                let s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
                (s.generation == spawned.generation && s.state == RunnerState::Running)
                    .then(|| view_from_shared(&handle.alias, &s))
            };
            if let Some(view) = publish {
                let _ = handle.events.send(RunnerEvent::Running { view });
            }
        }
        GateOutcome::Unowned(failure) | GateOutcome::Failed(failure) => {
            let (stopped_by_user, crashed) = {
                let s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
                (
                    s.generation == spawned.generation && s.state == RunnerState::Stopping,
                    s.generation == spawned.generation && s.state == RunnerState::Failed,
                )
            };
            let process_gone = spawned.pid.is_some_and(|pid| !process_alive(pid));
            if stopped_by_user && matches!(failure, RunnerFailure::Refused { .. }) {
                return;
            }
            // A process crash is the watcher's restart-policy decision, not a failed gate teardown:
            // sending this generation's stop fact here would look like a user stop and cancel the
            // restart the watcher is entitled to attempt.
            if crashed || process_gone {
                return;
            }
            handle_log(
                &handle,
                spawned.generation,
                &format!("relaunch publish gate failed: {}\n", failure.detail()),
            );
            teardown_failed_relaunch(&handle, &spawned, &failure).await;
        }
    }
}

/// Tears down one relaunched engine whose publish gate failed, using the same ordering as the
/// first launch's gate teardown: stop the watcher, terminate the job, wait for cleanup, then
/// release this launch's port reservation and leave the generation failed.
async fn teardown_failed_relaunch(
    handle: &RunnerHandle,
    spawned: &Spawned,
    failure: &RunnerFailure,
) {
    let current = {
        let s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
        s.generation == spawned.generation
    };
    if !current {
        return;
    }
    let _ = spawned.stop_tx.send(true);
    if let Err(e) = spawned.job.terminate() {
        eprintln!(
            "plinth: instance {:?} job could not be terminated: {e}",
            handle.alias
        );
    }
    let mut rx = spawned.cleanup_rx.clone();
    let _ = await_cleanup(&mut rx, CLEANUP_WAIT_MARGIN + Duration::from_secs(30)).await;
    handle.ports.release(&spawned.reservation);
    let terminal = {
        let mut s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation == spawned.generation {
            s.state = RunnerState::Failed;
            s.published = false;
            if s.last_exit_line.is_none() {
                s.last_exit_line = gate_exit_line(&spawned.run_dir, failure);
            }
            if s.last_exit_code.is_none() {
                s.last_exit_code = failure.exit_code();
            }
            s.port = None;
            s.reservation = None;
            Some(view_from_shared(&handle.alias, &s))
        } else {
            None
        }
    };
    if let Some(view) = terminal {
        let _ = handle.events.send(RunnerEvent::Crashed { view });
    }
}

struct WatcherArgs {
    runner: RunnerHandle,
    generation: u64,
    child: Child,
    job: Arc<JobObject>,
    stop_rx: watch::Receiver<bool>,
    locks: Arc<Vec<FileLock>>,
    cleanup_tx: watch::Sender<CleanupPhase>,
    assign_tx: Option<oneshot::Sender<std::io::Result<()>>>,
    spec: ContractLaunchSpec,
    engine: Arc<dyn Engine>,
    ready_timeout: Option<Duration>,
    poll_interval: Option<Duration>,
    restart: crate::instances::RestartPolicy,
    #[allow(dead_code)]
    reset_after: Duration,
}

/// Waits for the child to end, then for its whole job/group to empty, and records every fact on
/// the runner's own shared state. It owns the child, the job and the model's locks from the spawn
/// on, takes the whole tree down on a stop request or a crash, and lets the locks go only after
/// the kernel accounts for no process at all. A job that cannot be emptied (or queried) is
/// reported as `cleanup_stuck` and retried here, in this task, however long it takes; the model's
/// locks stay held meanwhile.
///
/// A crash with `restart.mode = on_failure` relaunches the *same* spec (fresh run folder, fresh
/// port reservation through the registry, fresh job) at most `max_attempts` times with backoff,
/// and records the reason in the per-instance log. The watcher lineage owns the engine value and
/// the model's shared locks across that relaunch, so the replacement launch can run the same
/// publish gate without a gap in the file-lock invariant — see `relaunch_same`.
async fn run_watcher(mut args: WatcherArgs) {
    let handle = args.runner.clone_parts();
    let alias = handle.alias.clone();
    // The child was created suspended (Windows): put it into its job and resume it here, before
    // its first instruction, so every helper it starts joins the job too. On Unix the group was
    // set at spawn and only the leader registration remains.
    #[cfg(windows)]
    let started: std::io::Result<()> = {
        match args.child.raw_handle() {
            Some(h) => args
                .job
                .assign(h)
                .and_then(|()| crate::job::resume_process(h)),
            None => Err(std::io::Error::other(
                "the process handle was gone before it could be put into its job",
            )),
        }
    };
    #[cfg(not(windows))]
    let started: std::io::Result<()> = (|| {
        args.job.assign(std::ptr::null_mut())?;
        if let Some(pid) = args.child.id() {
            args.job.set_leader(pid);
        }
        Ok(())
    })();
    // A cancelled owner can request termination before this watcher gets its first
    // poll. The earlier kill then targeted an empty job. Close that window after
    // assignment, before acknowledging it to the caller.
    if started.is_ok() && *args.stop_rx.borrow() {
        let _ = args.job.terminate();
    }
    replace_assign(
        &mut args.assign_tx,
        match &started {
            Ok(()) => Ok(()),
            Err(e) => Err(std::io::Error::new(e.kind(), e.to_string())),
        },
    );
    // The streak continues across relaunches: a relaunched engine's watcher resumes the count the
    // crash that relaunched it recorded, so the cap bounds the whole failure streak, not each
    // single launch (section 2.4: resets only after staying `running` for `reset_after`).
    let mut restarts_used: u32 = handle
        .inner
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .restart_attempts;
    let mut requested = false;
    if let Err(e) = started {
        requested = true;
        eprintln!("plinth: instance {alias:?} could not be put into its job: {e}");
        let _ = args.child.start_kill();
        let _ = args.child.wait().await;
    } else {
        // Wait for the child, or for a stop request. A stop request mid-wait means the graceful
        // half already ran (or the tree is being killed): kill the child here and let the job
        // teardown below confirm the emptying.
        let code = tokio::select! {
            r = args.child.wait() => Some(r.ok().and_then(|s| s.code())),
            _ = args.stop_rx.changed() => {
                // A stop was asked for. Do not kill the child here: the graceful half (an HTTP
                // request, or one stdin line) gets its deadline first, and the caller kills the
                // tree when it passes (`kill_tree`). Record the fact and keep waiting for the
                // child to exit — on its own, or by that kill.
                requested = true;
                match args.child.wait().await {
                    Ok(status) => Some(status.code()),
                    Err(_) => None,
                }
            }
        };
        if let (Some(code), false) = (code, requested) {
            // A graceful stop in flight wins over the exit: the child may exit from the stop
            // request a moment before the stop watch fires, and a deliberate stop is never a
            // crash (and never a restart). Re-check the watcher's own stop fact now.
            if *args.stop_rx.borrow() {
                finalize(&handle, &mut args, true).await;
                return;
            }
            // A crash (or an exit during start-up): record the engine's own words.
            let run_dir = (handle.run_dir_of)(args.generation);
            let tail = run_dir
                .as_deref()
                .map(|d| log_tail(d, 40))
                .unwrap_or_default();
            let line = crate::error::last_engine_error_line(&tail)
                .unwrap_or_else(|| tail_lines_last(&tail));
            record_crash(
                &handle,
                args.generation,
                code,
                line.clone(),
                Some(tail.clone()),
            );
            handle_log(
                &handle,
                args.generation,
                &format!(
                    "crashed (exit code {}): {line}\n",
                    code.map_or("unknown".into(), |c| c.to_string())
                ),
            );
            // Restart policy: the same launch, backoff, capped — only on a crash, never on a stop.
            if args.restart.mode == RestartMode::OnFailure {
                restarts_used =
                    restart_after_crash(&handle, &mut args, code, line, restarts_used).await;
                let _ = restarts_used;
                // The relaunch path owns its own watcher from here; this task is done.
                return;
            }
        }
    }
    if requested {
        finalize(&handle, &mut args, true).await;
    } else {
        // The child exited unasked with no restart policy: record the final crashed state
        // and emit RunnerEvent::Crashed so subscribers (including adopted publication watchers)
        // learn about the exit.
        finalize_crash(&handle, &mut args, true).await;
    }
}

/// After a crash with `on_failure`: waits for the crashed launch's tree to empty, then relaunches
/// the *same* launch up to the cap with backoff, writing the reason into the per-instance log each
/// time. A stop observed before or during that backoff cancels the pending relaunch and finishes
/// as a deliberate stop. A successful spawn hands the replacement child to a fresh watcher and an
/// asynchronous publish gate; the restart lineage never becomes routable before that gate passes.
async fn restart_after_crash(
    handle: &RunnerHandle,
    args: &mut WatcherArgs,
    _code: Option<i32>,
    line: String,
    mut used: u32,
) -> u32 {
    // The crashed launch's tree must be empty before anything relaunches (the rule a start
    // follows): terminate the job, then wait for the kernel's count to reach 0.
    if let Err(e) = args.job.terminate() {
        eprintln!(
            "plinth: instance {:?} job could not be terminated: {e}",
            handle.alias
        );
    }
    let emptied = wait_job_empty(&args.job).await;
    if std::env::var_os("PLINTH_RUNNER_DEBUG").is_some() {}
    if !emptied {
        let active = args.job.active_processes().ok();
        mark_stuck(handle, args.generation, active);
        handle_log(
            handle,
            args.generation,
            &format!(
                "restart deferred: {} process(es) of the crashed launch are still running; the same launch relaunches only once they are gone, and the model's locks stay held meanwhile
",
                active.map_or("some".to_string(), |n| n.to_string())
            ),
        );
        finalize_crash(handle, args, true).await;
        return used;
    }
    if *args.stop_rx.borrow() {
        finalize(handle, args, true).await;
        return used;
    }
    let max = args.restart.max_attempts;
    while used < max {
        if *args.stop_rx.borrow() {
            finalize(handle, args, true).await;
            return used;
        }
        used += 1;
        let backoff = backoff_for(&args.restart, used);
        handle_log(
            handle,
            args.generation,
            &format!(
                "restart attempt {used} of {max} after {backoff:?}: relaunching the same launch (no parameter change, no `retry_launch`); reason: {line}
"
            ),
        );
        if backoff.as_secs() > 0 || backoff.subsec_millis() > 0 {
            tokio::select! {
                _ = tokio::time::sleep(backoff) => {}
                _ = args.stop_rx.changed() => {
                    finalize(handle, args, true).await;
                    return used;
                }
            }
        }
        if *args.stop_rx.borrow() {
            finalize(handle, args, true).await;
            return used;
        }
        if std::env::var_os("PLINTH_RUNNER_DEBUG").is_some() {}
        match RunnerHandle::relaunch_same(
            handle.clone_parts(),
            args.generation,
            used,
            args.stop_rx.clone(),
            args.spec.clone(),
            args.engine.clone(),
            args.locks.clone(),
            args.ready_timeout,
            args.poll_interval,
        )
        .await
        {
            Ok(relaunched) => {
                if !relaunched && *args.stop_rx.borrow() {
                    finalize(handle, args, true).await;
                }
                return used;
            }
            Err(why) => {
                handle_log(
                    handle,
                    args.generation,
                    &format!(
                        "restart attempt {used} could not start: {why}
"
                    ),
                );
                if used >= max {
                    break;
                }
            }
        }
    }
    if std::env::var_os("PLINTH_RUNNER_DEBUG").is_some() {}
    // Giving up shows the engine's words, with the dedicated code at the API boundary.
    record_exhausted(handle, args.generation, &line);
    handle_log(
        handle,
        args.generation,
        &format!(
            "instance_restart_exhausted after {used} attempt(s): the engine's own last line was: {line}
"
        ),
    );
    if std::env::var_os("PLINTH_RUNNER_DEBUG").is_some() {}
    finalize_crash(handle, args, true).await;
    if std::env::var_os("PLINTH_RUNNER_DEBUG").is_some() {}
    used
}

/// Backoff before attempt `attempt` (1-based usage count already incremented by the caller reads
/// `backoff_secs[attempt-1]`, last value repeats; an empty list means no wait).
fn backoff_for(policy: &crate::instances::RestartPolicy, used: u32) -> Duration {
    if policy.backoff_secs.is_empty() || used == 0 {
        return Duration::ZERO;
    }
    let idx = ((used - 1) as usize).min(policy.backoff_secs.len() - 1);
    Duration::from_secs(policy.backoff_secs[idx])
}

/// Waits for a job's kernel count to reach 0 (bounded by the caller's patience: this loop is the
/// watcher's own, and it keeps the model's locks however long it takes).
async fn wait_job_empty(job: &JobObject) -> bool {
    loop {
        match job.active_processes() {
            Ok(0) => return true,
            _ => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
}

/// The tail of a watcher: take the rest of the tree down, wait for the job to empty (reporting
/// `cleanup_stuck` meanwhile, never letting the locks go early), record the final state, release
/// the port reservation, drop the locks, and confirm `CleanupPhase::Done`.
async fn finalize(handle: &RunnerHandle, args: &mut WatcherArgs, requested: bool) {
    finalize_inner(handle, args, requested, false).await
}

async fn finalize_crash(handle: &RunnerHandle, args: &mut WatcherArgs, crashed: bool) {
    finalize_inner(handle, args, crashed, true).await
}

async fn finalize_inner(
    handle: &RunnerHandle,
    args: &mut WatcherArgs,
    requested: bool,
    crashed: bool,
) {
    if std::env::var_os("PLINTH_RUNNER_DEBUG").is_some() {}
    if let Err(e) = args.job.terminate() {
        eprintln!(
            "plinth: instance {:?} job could not be terminated: {e}",
            handle.alias
        );
    }
    let started = Instant::now();
    let mut stuck_since: Option<Instant> = None;
    loop {
        let active = args.job.active_processes();
        if std::env::var_os("PLINTH_RUNNER_DEBUG").is_some() {}
        if matches!(active, Ok(0)) {
            break;
        }
        if stuck_since.is_none() && (active.is_err() || started.elapsed() >= CLEANUP_STUCK_AFTER) {
            stuck_since = Some(Instant::now());
        }
        if stuck_since.is_some() {
            if let Err(e) = args.job.terminate() {
                eprintln!(
                    "plinth: instance {:?} job could not be terminated again: {e}",
                    handle.alias
                );
            }
            mark_stuck(handle, args.generation, active.as_ref().ok().copied());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = stuck_since;
    // Take this launch's reservation out before the state block below clears the fields: the
    // release must name the reservation this launch held (id-checked in the registry).
    let my_reservation = {
        let mut s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation == args.generation {
            s.reservation.take()
        } else {
            None
        }
    };
    // Read the fallback log line outside the state lock: `run_dir_of` takes the same mutex.
    let fallback_tail = if crashed {
        let dir = {
            let s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
            if s.generation == args.generation { s.run_dir.clone() } else { None }
        };
        dir.as_deref().and_then(|d| {
            let tail = log_tail(d, 40);
            crate::error::last_engine_error_line(&tail).or_else(|| tail_lines_last_opt(&tail))
        })
    } else {
        None
    };
    // The tree is empty: record the final state for this generation only, and snapshot the
    // terminal view under the same lock before `CleanupPhase::Done` lets a new launch advance the
    // shared generation. A late watcher event must carry its own generation, never the successor's.
    let terminal_view = {
        let mut s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation == args.generation {
            if crashed {
                s.state = RunnerState::Failed;
                s.published = false;
                if s.last_exit_line.is_none() {
                    s.last_exit_line = fallback_tail.clone();
                }
            } else if requested {
                s.state = RunnerState::Stopped;
                s.published = false;
            }
            s.cleanup_stuck = false;
            s.cleanup_active = None;
            s.port = None;
            s.pid = None;
            s.job = None;
            s.stdin = None;
            s.running_since = None;
            Some(view_from_shared(&handle.alias, &s))
        } else {
            None
        }
    };
    if let Some(reservation) = my_reservation {
        handle.ports.release(&reservation);
    }
    // Drop this watcher generation's share of the lineage's locks. When this is the last watcher
    // of that lineage the `Arc` drop releases the underlying file locks; a crash relaunch instead
    // already moved one share forward, so the invariant has no gap.
    drop(std::mem::take(&mut args.locks));
    let _ = args.cleanup_tx.send(CleanupPhase::Done);
    if let Some(view) = terminal_view {
        if crashed {
            let _ = handle.events.send(RunnerEvent::Crashed { view });
        } else if requested {
            let _ = handle.events.send(RunnerEvent::Stopped { view });
        }
    }
}

/// How long the watcher waits for a job to empty before it reports `cleanup_stuck` (it keeps the
/// locks and keeps retrying however long it takes; this only decides when the state says so — the
/// supervisor's 15 s).
const CLEANUP_STUCK_AFTER: Duration = Duration::from_secs(15);

fn take_reservation(handle: &RunnerHandle, generation: u64) -> Option<Reservation> {
    let mut s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
    if s.generation == generation {
        s.reservation.take()
    } else {
        None
    }
}

fn view_from_shared(alias: &str, s: &Shared) -> InstanceView {
    InstanceView {
        alias: alias.to_string(),
        state: s.state,
        port: s.port,
        engine_alias: s.engine_alias.clone(),
        mmproj: s.mmproj.clone(),
        build: s.build.clone(),
        pid: s.pid,
        pids: s.job.as_ref().map(|j| j.pids()).unwrap_or_default(),
        run_dir: s.run_dir.clone(),
        started_at: s.started_at.clone(),
        restart_attempts: s.restart_attempts,
        last_exit_line: s.last_exit_line.clone(),
        last_exit_code: s.last_exit_code,
        cleanup_stuck: s.cleanup_stuck,
        cleanup_active: s.cleanup_active,
        published: s.published,
        generation: s.generation,
    }
}

fn view_of(handle: &RunnerHandle) -> InstanceView {
    let s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
    view_from_shared(&handle.alias, &s)
}

fn record_crash(
    handle: &RunnerHandle,
    generation: u64,
    code: Option<i32>,
    line: String,
    _tail: Option<String>,
) {
    let mut s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
    if s.generation == generation {
        s.state = RunnerState::Failed;
        s.published = false;
        s.last_exit_line = Some(line);
        s.last_exit_code = code;
    }
}

fn record_exhausted(handle: &RunnerHandle, generation: u64, line: &str) {
    let view = {
        let mut s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation == generation {
            s.state = RunnerState::Failed;
            s.published = false;
            // The engine's own line, verbatim: the exhausted sentence is built at the API boundary
            // from this line, never replacing it.
            if s.last_exit_line.is_none() {
                s.last_exit_line = Some(line.to_string());
            }
            Some(view_from_shared(&handle.alias, &s))
        } else {
            None
        }
    };
    if let Some(view) = view {
        let _ = handle.events.send(RunnerEvent::Crashed { view });
    }
}

fn mark_stuck(handle: &RunnerHandle, generation: u64, active: Option<u32>) {
    let mut announce = None;
    {
        let mut s = handle.inner.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation == generation && !s.cleanup_stuck {
            s.cleanup_stuck = true;
            s.cleanup_active = active;
            announce = Some(view_from_shared(&handle.alias, &s));
        } else if s.generation == generation {
            s.cleanup_active = active;
        }
    }
    if let Some(view) = announce {
        let _ = handle.events.send(RunnerEvent::CleanupStuck { view });
    }
}

fn handle_log(handle: &RunnerHandle, generation: u64, note: &str) {
    let run_dir = (handle.run_dir_of)(generation);
    if let Some(dir) = run_dir {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("stderr.log"))
        {
            let _ = f.write_all(note.as_bytes());
        }
    }
}

fn run_dir_tail_line(handle: &RunnerHandle, generation: u64) -> Option<String> {
    let dir = (handle.run_dir_of)(generation)?;
    let tail = log_tail(&dir, 40);
    crate::error::last_engine_error_line(&tail).or_else(|| tail_lines_last_opt(&tail))
}

fn tail_lines_last(tail: &str) -> String {
    tail_lines_last_opt(tail).unwrap_or_default()
}

fn tail_lines_last_opt(tail: &str) -> Option<String> {
    tail.lines()
        .rev()
        .find(|l| !l.trim().is_empty() && !(l.trim().starts_with('[') && l.trim().ends_with(']')))
        .map(|l| l.trim().to_string())
}

impl RunnerHandle {
    fn clone_parts(&self) -> RunnerHandle {
        RunnerHandle {
            inner: self.inner.clone(),
            alias: self.alias.clone(),
            library: self.library.clone(),
            ports: self.ports.clone(),
            op: self.op.clone(),
            events: self.events.clone(),
            gate: self.gate.clone(),
            run_dir_of: self.run_dir_of.clone(),
        }
    }
}

impl std::fmt::Display for RunnerFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.detail())
    }
}

impl std::error::Error for RunnerFailure {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_names_with_a_colon_are_refused_with_an_actionable_sentence() {
        for bad in ["run.json:evil", "x::$DATA", "C:evil", "a:b:c"] {
            assert!(!is_plain_generated_name(bad), "{bad:?} was accepted");
            let sentence = generated_name_refusal(bad, "coder");
            assert!(sentence.contains(&format!("{bad:?}")), "{sentence}");
            assert!(sentence.contains("alternate data stream"), "{sentence}");
            assert!(sentence.contains("nothing was started"), "{sentence}");
        }
        for good in ["run.json", "launch.bat", "access.jsonl", "a-b_c.log"] {
            assert!(is_plain_generated_name(good), "{good:?} was refused");
        }
    }

    #[test]
    fn a_colon_name_never_reaches_the_file_system() {
        let dir = tempfile::tempdir().unwrap();
        let spec = ContractLaunchSpec {
            engine_id: crate::contract::EngineKey::new("fake").unwrap(),
            executable: dir.path().join("engine"),
            args: vec![],
            env: Default::default(),
            env_clear: false,
            cwd: dir.path().to_path_buf(),
            endpoint: crate::types::Endpoint {
                port: 1,
                health_path: "/health".into(),
                alias: "m".into(),
            },
            files: vec![crate::types::SpecFile {
                name: "run.json:evil".into(),
                contents: "{}".into(),
            }],
        };
        let err = write_spec_files(dir.path(), &spec).unwrap_err();
        assert!(matches!(err, RunnerFailure::BadFileName { .. }));
        assert!(!dir.path().join("run.json").exists());
        assert!(!dir.path().join("run.json:evil").exists());
    }

    #[test]
    fn env_clear_contract_batch_is_a_notice_while_non_cleared_batch_and_clear_flag_stay() {
        let spec = ContractLaunchSpec {
            engine_id: crate::contract::EngineKey::new("kvmem").unwrap(),
            executable: PathBuf::from(r"D:\pkg\runtime\python.exe"),
            args: vec!["tools/polystrata/server.py".into()],
            env: [("LOCALAPPDATA".to_string(), "{run_dir}".to_string())].into(),
            env_clear: true,
            cwd: PathBuf::from("{run_dir}"),
            endpoint: crate::types::Endpoint {
                port: 1234,
                health_path: "/health".into(),
                alias: "m".into(),
            },
            files: vec![],
        };
        let resolved = resolve_spec(&spec, Path::new(r"D:\lib\runs\r1"));
        assert!(resolved.env_clear, "the managed contract launch keeps the clear-environment flag");
        let disabled = to_bat(&resolved);
        assert!(disabled.contains("clears inherited environment variables"), "{disabled}");
        assert!(disabled.contains("non-executable"), "{disabled}");
        assert!(disabled.lines().all(|line| line.starts_with("rem ")), "{disabled}");
        assert!(!disabled.contains("python.exe"), "{disabled}");
        assert!(!disabled.contains("LOCALAPPDATA"), "{disabled}");
        let mut plain = resolved.clone();
        plain.env_clear = false;
        let runnable = to_bat(&plain);
        assert!(runnable.contains("@echo off"), "{runnable}");
        assert!(runnable.contains(r"D:\pkg\runtime\python.exe"), "{runnable}");
        assert!(runnable.contains("set \"LOCALAPPDATA="), "{runnable}");
    }

    #[test]
    fn the_warmup_refusal_keeps_the_engines_words() {
        let body = r#"{"error":{"message":"the model needs 9 GiB and 7.6 GiB is reserved"}}"#;
        let (detail, engine_words) = warmup_refusal_text(503, body);
        assert_eq!(detail, "the model needs 9 GiB and 7.6 GiB is reserved");
        assert_eq!(
            engine_words.as_deref(),
            Some("the model needs 9 GiB and 7.6 GiB is reserved"),
            "the engine's own sentence is what `last_exit.line` may keep"
        );
        // A body with no engine words keeps the status-only sentence, and that sentence is Plinth's:
        // it must never become `last_exit.line` in place of the engine's own words.
        let (detail, engine_words) = warmup_refusal_text(503, "{}");
        assert_eq!(detail, "the engine refused its first request (HTTP 503)");
        assert_eq!(engine_words, None);
        let (detail, engine_words) = warmup_refusal_text(500, "boom");
        assert!(detail.contains("boom"));
        assert_eq!(engine_words, None);
    }

    #[test]
    fn the_last_exit_line_is_capped_at_4_kib_without_splitting_a_character() {
        let short = "error: the engine said no";
        assert_eq!(capped_exit_line(short), short, "a short line is kept verbatim");
        let exact: String = "错".repeat(LAST_EXIT_LINE_CAP);
        assert_eq!(capped_exit_line(&exact), exact, "exactly 4 KiB fits");
        let long: String = "错".repeat(LAST_EXIT_LINE_CAP + 50);
        let cut = capped_exit_line(&long);
        assert_eq!(
            cut.chars().count(),
            LAST_EXIT_LINE_CAP,
            "one character over the cap is cut to the cap"
        );
        assert!(cut.ends_with('\u{2026}'), "the cut says it was cut: {cut}");
        assert!(
            cut.chars().take(LAST_EXIT_LINE_CAP - 1).all(|c| c == '错'),
            "a cut line keeps whole characters only"
        );
    }

    /// The cross-process helper half of the generation-scoped job test: this test binary,
    /// started again with `PLINTH_RUNNER_JOB_CHILD` set, simply stays alive as the job member.
    #[test]
    fn gate_job_child() {
        if std::env::var_os("PLINTH_RUNNER_JOB_CHILD").is_none() {
            return;
        }
        std::thread::sleep(Duration::from_secs(20));
    }

    async fn child_exited_within(child: &mut std::process::Child, within: Duration) -> bool {
        let started = Instant::now();
        loop {
            if child.try_wait().unwrap().is_some() {
                return true;
            }
            if started.elapsed() >= within {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[tokio::test]
    async fn a_failed_gate_teardown_terminates_its_own_generations_job() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::new(dir.path().join("lib"));
        let ports = Arc::new(PortRegistry::new());
        let runner = InstanceRunner::new("gate-job", library, ports.clone()).unwrap();
        let reservation = ports.acquire("gate-job").await.unwrap();
        let old_job = Arc::new(JobObject::new().unwrap());
        let new_job = Arc::new(JobObject::new().unwrap());
        let spawn_child = |job: &JobObject| {
            let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
            cmd.args(["runner::tests::gate_job_child", "--exact", "--nocapture"])
                .env("PLINTH_RUNNER_JOB_CHILD", "1")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null());
            job.spawn(&mut cmd, 0x0800_0000).unwrap()
        };
        let mut old_child = spawn_child(&old_job);
        let mut new_child = spawn_child(&new_job);
        {
            let mut s = runner.inner.lock().unwrap_or_else(|p| p.into_inner());
            s.generation = 2;
            s.state = RunnerState::Starting;
            s.job = Some(new_job.clone());
        }
        let (_cleanup_tx, cleanup_rx) = watch::channel(CleanupPhase::Done);
        let (stop_tx, _stop_rx) = watch::channel(false);
        let spawned = Spawned {
            port: reservation.port(),
            reservation: reservation.clone(),
            pid: Some(old_child.id()),
            run_dir: dir.path().join("old-run"),
            started_at: "test".into(),
            generation: 1,
            job: old_job.clone(),
            cleanup_rx,
            stop_tx,
        };
        let claimed = runner.gate_parts().claimed_pids(&spawned);
        assert!(claimed.contains(&old_child.id()), "the launch's own pid is claimed");
        assert!(
            !claimed.contains(&new_child.id()),
            "the replacement generation's pid leaked into the old launch's ownership proof"
        );

        runner
            .teardown_failed_launch(
                &spawned,
                &RunnerFailure::Failed {
                    detail: "the test gate failed".into(),
                },
            )
            .await;

        let old_exited = child_exited_within(&mut old_child, Duration::from_secs(5)).await;
        let new_exited = child_exited_within(&mut new_child, Duration::from_secs(1)).await;
        let _ = old_job.terminate();
        let _ = new_job.terminate();
        let _ = child_exited_within(&mut old_child, Duration::from_secs(5)).await;
        let _ = child_exited_within(&mut new_child, Duration::from_secs(5)).await;
        assert!(old_exited, "the failed generation's own job was not terminated");
        assert!(
            !new_exited,
            "the failed generation's teardown terminated the replacement generation's job"
        );
    }

    #[tokio::test]
    async fn failed_workbench_requires_confirmed_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let runner = InstanceRunner::new(
            "workbench-cleanup", Library::new(dir.path().join("lib")), Arc::new(PortRegistry::new()),
        ).unwrap();
        let (tx, rx) = watch::channel(CleanupPhase::Running);
        {
            let mut s = runner.inner.lock().unwrap();
            s.state = RunnerState::Failed;
            s.cleanup_rx = Some(rx);
        }
        assert!(!runner.failed_and_cleaned());
        runner.inner.lock().unwrap().cleanup_stuck = true;
        tx.send(CleanupPhase::Done).unwrap();
        assert!(!runner.failed_and_cleaned());
        runner.inner.lock().unwrap().cleanup_stuck = false;
        assert!(runner.failed_and_cleaned());
    }

    #[tokio::test]
    async fn start_refusal_uses_the_jobs_live_process_count() {
        let dir = tempfile::tempdir().unwrap();
        let library = Library::new(dir.path().join("lib"));
        let ports = Arc::new(PortRegistry::new());
        let runner = InstanceRunner::new("cleanup-count", library, ports).unwrap();
        let job = Arc::new(JobObject::new().unwrap());
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["runner::tests::gate_job_child", "--exact", "--nocapture"])
            .env("PLINTH_RUNNER_JOB_CHILD", "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = job.spawn(&mut cmd, 0x0800_0000).unwrap();
        let (_cleanup_tx, cleanup_rx) = watch::channel(CleanupPhase::Running);
        {
            let mut s = runner.inner.lock().unwrap_or_else(|p| p.into_inner());
            s.job = Some(job.clone());
            s.cleanup_rx = Some(cleanup_rx);
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        while matches!(job.active_processes(), Ok(0)) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            job.active_processes().unwrap_or(1) > 0,
            "the helper never entered the test job"
        );
        assert!(
            runner.stuck_refusal().await.is_some(),
            "a start was allowed beside the previous launch's live process"
        );

        let _ = job.terminate();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !matches!(job.active_processes(), Ok(0)) && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = child_exited_within(&mut child, Duration::from_secs(5)).await;
        assert_eq!(
            job.active_processes().ok(),
            Some(0),
            "the test job did not empty"
        );
        assert!(
            runner.stuck_refusal().await.is_none(),
            "an empty crash-restart job still blocked a replacement start"
        );
    }

    #[test]
    fn port_unowned_refusal_carries_alias_port_and_owner() {
        let failure = RunnerFailure::PortUnowned {
            alias: "coder".into(),
            detail: "port 51234 is owned by pid 9876, which is not part of this launch".into(),
            port: 51234,
            owner_pid: Some(9876),
        };
        let err = failure.manage_error();
        let coded = err.coded();
        assert_eq!(coded.code, Code::InstancePortUnowned);
        assert_eq!(coded.params.get("alias"), Some(&serde_json::json!("coder")), "{:?}", coded.params);
        assert_eq!(coded.params.get("port"), Some(&serde_json::json!(51234)), "{:?}", coded.params);
        assert_eq!(coded.params.get("pid"), Some(&serde_json::json!(9876)), "{:?}", coded.params);
    }

    #[test]
    fn backoff_repeats_the_last_value() {
        let policy = crate::instances::RestartPolicy {
            mode: RestartMode::OnFailure,
            max_attempts: 4,
            backoff_secs: vec![5, 20],
        };
        assert_eq!(backoff_for(&policy, 1), Duration::from_secs(5));
        assert_eq!(backoff_for(&policy, 2), Duration::from_secs(20));
        assert_eq!(backoff_for(&policy, 3), Duration::from_secs(20));
        assert_eq!(backoff_for(&policy, 4), Duration::from_secs(20));
    }
}
