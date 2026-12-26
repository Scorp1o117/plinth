//! Process supervisor: one resident engine instance at a time.
//!
//! * the backend port is a free loopback port chosen by the adapter ([`free_port`]);
//! * readiness is the engine's own health endpoint, polled until it answers 200;
//! * stdout/stderr go to `<library>/runs/<ts>-<engine>/`, and a crash returns the last log lines;
//! * every child is in a Windows Job Object, so it dies with Plinth;
//! * one cleanup task per instance owns the child, its job and the model's occupancy locks from the spawn on, takes the whole job
//!   down and lets the locks go only after the kernel accounts for no process at all - never early, and never before a dropped start
//!   future has had its instance stopped;
//! * that task pushes [`EngineEvent`]s (started, ready, crashed, stopped) to every subscriber, so a desktop app needs no polling;
//! * the cleanup's completion is a shared [`CleanupPhase`] in a `watch` channel: every stop, start and dropped wait observes it and
//!   none can consume it, so only the task's own "job empty, locks released" ever counts as finished.

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, oneshot, Mutex};
use tokio::task::JoinHandle;

use crate::error::{Error, IoContext, Result};
use crate::host::Gate;
use crate::job::JobObject;
use crate::mtp::FileLock;
use crate::library::{utc_iso, Library};
use crate::types::{EngineId, LaunchSpec};

/// A free TCP port on 127.0.0.1. The port is only reserved until the caller binds it.
pub fn free_port() -> std::io::Result<u16> {
    let l = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    Ok(l.local_addr()?.port())
}

/// Where an instance's cleanup task stands. Only [`CleanupPhase::Done`] means the kernel accounts for no process of the engine's job
/// and the model's locks have been let go; a channel that closed without it is *not* a confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupPhase {
    /// The child is running, or its job is being taken down; the model's locks are still held.
    Running,
    /// The job is empty and the locks are released.
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum InstanceState {
    Starting,
    Ready,
    Stopping,
    Crashed { exit_code: Option<i32>, log_tail: String },
    /// The root process exited but processes it started are still in its job (or the kernel could not say): the model's locks stay
    /// held and a start is refused until they are gone. `active` is `None` when the query itself failed.
    CleanupStuck { active: Option<u32>, since: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstanceStatus {
    pub id: String,
    pub engine: EngineId,
    pub alias: String,
    pub port: u16,
    pub pid: Option<u32>,
    pub run_dir: PathBuf,
    pub started_at: String,
    #[serde(flatten)]
    pub state: InstanceState,
}

/// Something that happened to the resident instance. Pushed by the supervisor; see
/// [`Supervisor::subscribe`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum EngineEvent {
    /// The process was launched and is loading the model.
    Started { status: InstanceStatus },
    /// The health endpoint answered; the engine can take requests.
    Ready { status: InstanceStatus },
    /// The process ended on its own (during start-up or later). `status.state` is `crashed` with
    /// the exit code and the last log lines.
    Crashed { status: InstanceStatus },
    /// The instance was stopped on request.
    Stopped { status: InstanceStatus },
}

struct Instance {
    status: InstanceStatus,
    /// Shared with the exit watcher, which keeps it alive until the whole job is empty: the job's handle must not close (its
    /// `KILL_ON_JOB_CLOSE` would fire) before the watcher has reaped the engine's processes.
    job: Arc<JobObject>,
    /// Tells the cleanup task to stop the child. A `watch` channel, not a oneshot: the stop call and the start's drop guard can both
    /// send, and the task only needs the fact.
    stop: tokio::sync::watch::Sender<bool>,
    /// Where the cleanup task stands: a `watch` channel, so any number of stops, starts and dropped waits can observe it and none
    /// can consume it (a one-shot receiver could: a second stop then took "gone" for "finished", cleared the instance and let the next
    /// engine run beside the old one's helpers).
    cleanup: tokio::sync::watch::Receiver<CleanupPhase>,
    /// The cleanup task; nothing waits on its handle (the cleanup phase says when it is finished), it is kept so the task cannot be
    /// lost track of.
    _watcher: JoinHandle<()>,
}

type Current = Arc<Mutex<Option<Instance>>>;

pub struct StartOptions {
    /// How long to wait for the health endpoint. Large models can take minutes to load.
    pub ready_timeout: Duration,
    pub poll_interval: Duration,
}

impl Default for StartOptions {
    fn default() -> Self {
        Self { ready_timeout: DEFAULT_READY_TIMEOUT, poll_interval: Duration::from_millis(250) }
    }
}

/// How long a start may take when nothing else says: 30 minutes (it was 600 s). A 38 GB pack is 320 s of pure reading on a
/// spinning disk before the engine has even started, and an external or busy disk gets close to the old limit; the failure there
/// (`load_timeout`) left the model stopped with no way to wait longer.
pub const DEFAULT_READY_TIMEOUT: Duration = Duration::from_secs(1800);

impl StartOptions {
    /// [`StartOptions::default`] with the ready timeout a person set in `settings.json` (`engine_ready_timeout_secs`; 0 there is
    /// Plinth's [`DEFAULT_READY_TIMEOUT`]). Reads plain settings only, never a secret.
    pub fn configured() -> Self {
        Self { ready_timeout: plinth_runtime::EngineLimits::read().ready_timeout(), ..Self::default() }
    }
}

/// The pause points a test can register (see [`Supervisor::gate`]): the model's locks are let go at `engine.exited`, after the
/// process has exited and been reaped.
type Gates = Arc<StdMutex<HashMap<&'static str, Arc<Gate>>>>;

pub struct Supervisor {
    library: Library,
    http: reqwest::Client,
    current: Current,
    events: broadcast::Sender<EngineEvent>,
    gates: Gates,
    /// For tests: the next engine process is made unassignable to its job (the assignment waits this long and fails).
    fail_assign: StdMutex<Option<Duration>>,
    /// For tests: the next engine process' job reports a query failure (and a terminate failure) for this long.
    fail_query: StdMutex<Option<Duration>>,
    fail_terminate: StdMutex<Option<Duration>>,
    /// How long the exit watcher keeps asking the kernel for the job's process count before it reports `CleanupStuck`; it never
    /// lets the locks go before the count is 0. A test can shorten it.
    cleanup_timeout: StdMutex<Duration>,
    /// The current instance's stop channel, kept outside `current` so a stop can be requested from a `Drop` without awaiting (the
    /// host's start guard). An entry whose id no longer matches the current instance is ignored.
    stop_request: StdMutex<Option<(String, tokio::sync::watch::Sender<bool>)>>,
}

impl Supervisor {
    pub fn new(library: Library) -> Self {
        let http = crate::download::http_client_builder()
            .timeout(Duration::from_secs(3))
            .no_proxy()
            .build()
            .expect("reqwest client");
        let (events, _) = broadcast::channel(64);
        Self {
            library,
            http,
            current: Arc::new(Mutex::new(None)),
            events,
            gates: Default::default(),
            fail_assign: StdMutex::new(None),
            fail_query: StdMutex::new(None),
            fail_terminate: StdMutex::new(None),
            cleanup_timeout: StdMutex::new(CLEANUP_TIMEOUT),
            stop_request: StdMutex::new(None),
        }
    }

    /// For tests: the next engine process is made unassignable to its job, so the start's failure path can be exercised.
    #[doc(hidden)]
    pub fn fail_next_job_assign_after(&self, delay: Duration) {
        *self.fail_assign.lock().unwrap_or_else(|p| p.into_inner()) = Some(delay);
    }

    /// For tests: the next engine process' job fails its process query (and its terminate) for `age`, counted from the moment the
    /// engine's root process has exited and its cleanup begins - not from the start, which on a loaded machine can spend seconds
    /// getting the engine into its job and resumed.
    #[doc(hidden)]
    pub fn fail_next_job_query_for(&self, age: Duration) {
        *self.fail_query.lock().unwrap_or_else(|p| p.into_inner()) = Some(age);
        *self.fail_terminate.lock().unwrap_or_else(|p| p.into_inner()) = Some(age);
    }

    /// For tests: the next engine process' job fails its terminate for `age`, counted from the start of its cleanup (see
    /// [`Self::fail_next_job_query_for`]).
    #[doc(hidden)]
    pub fn fail_next_job_terminate_for(&self, age: Duration) {
        *self.fail_terminate.lock().unwrap_or_else(|p| p.into_inner()) = Some(age);
    }

    /// For tests: how long the cleanup waits before it reports `CleanupStuck` (it keeps the locks either way).
    #[doc(hidden)]
    pub fn set_cleanup_timeout(&self, timeout: Duration) {
        *self.cleanup_timeout.lock().unwrap_or_else(|p| p.into_inner()) = timeout;
    }

    fn cleanup_timeout(&self) -> Duration {
        *self.cleanup_timeout.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Registers a pause point for the next engine exit. For tests; see [`Gate`].
    #[doc(hidden)]
    pub fn gate(&self, point: &'static str) -> Arc<Gate> {
        let g = Gate::new();
        self.gates.lock().unwrap_or_else(|p| p.into_inner()).insert(point, g.clone());
        g
    }

    /// Where a test can stop the exit watcher (a no-op when no gate is registered for `point`).
    async fn sync_point(gates: &Gates, point: &'static str) {
        let g = gates.lock().unwrap_or_else(|p| p.into_inner()).remove(point);
        if let Some(g) = g {
            g.pass().await;
        }
    }

    /// Runs `publish` only while the instance `id` is still the current one and alive, under the same lock the exit watcher records
    /// its state with: a start cannot publish a backend and a running model for an engine that has already exited.
    pub async fn publish_if_alive<T>(&self, id: &str, publish: impl FnOnce() -> T) -> Option<T> {
        let cur = self.current.lock().await;
        let inst = cur
            .as_ref()
            .filter(|i| i.status.id == id && matches!(i.status.state, InstanceState::Starting | InstanceState::Ready))?;
        // The state the watcher records is only as fresh as its last look at the process: ask the process itself, so an engine that
        // exited a moment ago (and has not been reaped yet) cannot be published as ready.
        if !inst.status.pid.is_some_and(crate::job::process_alive) {
            return None;
        }
        Some(publish())
    }

    /// Receives every [`EngineEvent`] from now on. A slow receiver misses the oldest events
    /// (the channel keeps 64); `status()` always has the current truth.
    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events.subscribe()
    }

    fn emit(&self, ev: EngineEvent) {
        let _ = self.events.send(ev); // no subscriber is fine
    }

    /// Starts the engine and waits until it is healthy. Fails if another instance is resident.
    ///
    /// `spec` may contain the [`RUN_DIR`](crate::types::RUN_DIR) placeholder and extra files; both are resolved against the new run
    /// folder before the process starts. `locks` are the model's occupancy locks: the process lifecycle owns them from the spawn on -
    /// a detached cleanup task takes the child, its job and the locks before the first `await` - and lets them go only after the
    /// kernel accounts for no process of the engine, so a maintenance job cannot take the file while a dying engine or a helper it
    /// started still reads it. A start that fails before the spawn drops them at once. A crashed instance is only replaced once its
    /// cleanup task has finished and let the locks go; a start in between is refused and the crash (or its `CleanupStuck`) stays
    /// visible.
    pub async fn start(&self, spec: &LaunchSpec, opts: &StartOptions, locks: Vec<FileLock>) -> Result<InstanceStatus> {
        let cleanup = Cleanup { timeout: self.cleanup_timeout(), poll: CLEANUP_POLL };
        let (started, mut guard, assign_rx) = {
            let mut cur = self.current.lock().await;
            if let Some(inst) = cur.as_mut() {
                match &inst.status.state {
                    InstanceState::Crashed { .. } => {
                        // The crash is recorded before the cleanup task has taken the job down and let the locks go, and that can take
                        // the whole cleanup timeout: a start may only replace a crashed instance whose cleanup has finished, or the
                        // new engine would run next to processes the old engine left behind. Leaving the instance in place keeps a
                        // stuck cleanup visible (the task turns the state into `CleanupStuck` once its timeout passes).
                        if !cleanup_finished(inst) {
                            return Err(Error::Unsupported(format!(
                                "the previous engine ({}) crashed and its processes are still being cleaned up; the model's files stay locked until they exit. Nothing was started.",
                                inst.status.id
                            )));
                        }
                    }
                    InstanceState::CleanupStuck { active, .. } => {
                        return Err(Error::Unsupported(format!(
                            "the engine Plinth stopped still has {} process{} in its job; the model's files stay locked until they exit. Nothing was started.",
                            active.map_or("an unknown number of".to_string(), |n| n.to_string()),
                            if *active == Some(1) { "" } else { "es" }
                        )));
                    }
                    _ => return Err(Error::AlreadyRunning { id: inst.status.id.clone() }),
                }
                *cur = None;
            }
            let run_dir = self.library.new_run_dir(spec.engine)?;
            let spec = spec.resolve(&run_dir);
            write_run_files(&run_dir, &spec)?;
            let stdout = std::fs::File::create(run_dir.join("stdout.log")).at(run_dir.join("stdout.log"))?;
            let stderr = std::fs::File::create(run_dir.join("stderr.log")).at(run_dir.join("stderr.log"))?;
            let mut job = JobObject::new().at(&run_dir)?;
            if let Some(delay) = self.fail_assign.lock().unwrap_or_else(|p| p.into_inner()).take() {
                job.fail_assign_after_for_tests(delay);
            }
            if let Some(age) = self.fail_query.lock().unwrap_or_else(|p| p.into_inner()).take() {
                job.fail_query_for_tests(age);
            }
            if let Some(age) = self.fail_terminate.lock().unwrap_or_else(|p| p.into_inner()).take() {
                job.fail_terminate_for_tests(age);
            }
            let mut cmd = Command::new(&spec.command);
            // An engine command that is not a program (a wrong interpreter path in the build) must fail the start, never wait on
            // a Windows message box: the box blocks `CreateProcessW` and, behind std's start lock, every other program start.
            plinth_runtime::dialogs::no_system_error_dialogs();
            if spec.env_clear {
                cmd.env_clear();
            }
            cmd.args(&spec.args)
                .envs(&spec.env)
                .current_dir(&spec.cwd)
                .stdin(std::process::Stdio::null())
                .stdout(stdout)
                .stderr(stderr)
                .kill_on_drop(true);
            // Created suspended: the cleanup task below puts the process into its job and resumes it before it runs its first
            // instruction, so every helper it starts later joins the job too, and a process that never gets into the job is killed and
            // reaped there, by the task that already owns the child and the model's locks.
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000 | 0x0000_0004); // CREATE_NO_WINDOW | CREATE_SUSPENDED
            }
            // Unix: the engine runs in its own process group from the first instruction, so `terminate`
            // takes down everything it started (the supervisor registers the leader below).
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0);
            }
            let child = cmd.spawn().map_err(|e| Error::start_spawn(&spec.command, &run_dir, e))?;
            let status = InstanceStatus {
                id: run_dir.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                engine: spec.engine,
                alias: spec.endpoint.alias.clone(),
                port: spec.endpoint.port,
                pid: child.id(),
                run_dir: run_dir.clone(),
                started_at: utc_iso(SystemTime::now()),
                state: InstanceState::Starting,
            };
            let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
            let (assign_tx, assign_rx) = oneshot::channel();
            let (cleanup_tx, cleanup_rx) = tokio::sync::watch::channel(CleanupPhase::Running);
            let job = Arc::new(job);
            let watcher = tokio::spawn(watch(
                self.current.clone(),
                self.events.clone(),
                status.clone(),
                child,
                stop_rx,
                locks,
                self.gates.clone(),
                job.clone(),
                cleanup,
                assign_tx,
                cleanup_tx,
            ));
            *cur = Some(Instance { status: status.clone(), job, stop: stop_tx.clone(), cleanup: cleanup_rx, _watcher: watcher });
            *self.stop_request.lock().unwrap_or_else(|p| p.into_inner()) = Some((status.id.clone(), stop_tx.clone()));
            drop(cur);
            // The start future owns nothing that a dropped `start` could lose: the cleanup task has the child, the job and the
            // locks, and this guard tells it to stop the instance if the caller goes away before the start has finished.
            (status, StartGuard::new(stop_tx), assign_rx)
        };
        self.emit(EngineEvent::Started { status: started.clone() });
        // The job assignment and the resume happen in the cleanup task, which owns the child: it says whether the engine really
        // started. A failure leaves nothing running (the task kills and reaps the suspended process) and the locks are let go only
        // after that.
        let assigned = match assign_rx.await {
            Ok(r) => r,
            Err(_) => {
                guard.disarm();
                return Err(Error::StartFailed {
                    reason: "the engine's cleanup task stopped before the process could be put into its job".into(),
                    log_tail: log_tail(&started.run_dir, 40),
                    run_dir: Some(started.run_dir.clone()),
                });
            }
        };
        if let Err(source) = assigned {
            guard.disarm();
            // The task kills and reaps the process and lets the locks go; wait for that confirmation, so the caller's next start cannot
            // run beside it. The phase is observed, not consumed.
            let mut cleanup_rx = { self.current.lock().await.as_ref().filter(|i| i.status.id == started.id).map(|i| i.cleanup.clone()) };
            if let Some(rx) = cleanup_rx.as_mut() {
                let _ = self.await_cleanup(rx).await;
            }
            return Err(Error::Io { path: started.run_dir.clone(), source });
        }
        let url = format!("http://127.0.0.1:{}{}", spec.endpoint.port, spec.endpoint.health_path);
        let deadline = Instant::now() + opts.ready_timeout;
        loop {
            {
                let mut cur = self.current.lock().await;
                let Some(inst) = cur.as_mut() else {
                    guard.disarm();
                    return Err(Error::StartFailed {
                        reason: "the instance was stopped while starting".into(),
                        log_tail: log_tail(&started.run_dir, 40),
                        run_dir: Some(started.run_dir.clone()),
                    });
                };
                match &inst.status.state {
                    InstanceState::Crashed { exit_code, log_tail } => {
                        let reason = format!(
                            "the engine exited during start-up (exit code {})",
                            exit_code.map_or("unknown".into(), |c| c.to_string())
                        );
                        let tail = log_tail.clone();
                        // The instance stays: its cleanup task may still be taking the job down, and the state must stay visible
                        // until the model's locks are really gone (the next start checks `cleanup_finished`).
                        guard.disarm();
                        return Err(Error::StartFailed { reason, log_tail: tail, run_dir: Some(started.run_dir.clone()) });
                    }
                    InstanceState::CleanupStuck { active, .. } => {
                        guard.disarm();
                        return Err(Error::StartFailed {
                            reason: format!(
                                "the engine exited during start-up and {} of its processes are still running; Plinth keeps the model's files locked until they exit",
                                active.map_or("some".to_string(), |n| n.to_string())
                            ),
                            log_tail: log_tail(&started.run_dir, 40),
                            run_dir: Some(started.run_dir.clone()),
                        });
                    }
                    _ => {}
                }
            }
            if let Ok(r) = self.http.get(&url).send().await {
                if r.status().is_success() {
                    let mut cur = self.current.lock().await;
                    if let Some(inst) = cur.as_mut() {
                        // A crash that the watcher recorded a moment ago must not be overwritten.
                        if matches!(inst.status.state, InstanceState::Starting) {
                            inst.status.state = InstanceState::Ready;
                            let status = inst.status.clone();
                            drop(cur);
                            self.emit(EngineEvent::Ready { status: status.clone() });
                            guard.disarm();
                            return Ok(status);
                        }
                    }
                }
            }
            if Instant::now() >= deadline {
                let tail = log_tail(&started.run_dir, 40);
                let _ = self.stop().await;
                guard.disarm();
                return Err(Error::StartFailed {
                    reason: format!("the engine did not become ready within {} seconds", opts.ready_timeout.as_secs()),
                    log_tail: tail,
                    run_dir: Some(started.run_dir.clone()),
                });
            }
            tokio::time::sleep(opts.poll_interval).await;
        }
    }

    /// Waits (at most the cleanup timeout plus a margin) for an instance's cleanup task to confirm that its job is empty and the
    /// model's locks are let go. The phase is observed, never consumed: any number of stops may wait on their own receiver clones.
    async fn await_cleanup(&self, cleanup: &mut tokio::sync::watch::Receiver<CleanupPhase>) -> bool {
        let wait = self.cleanup_timeout() + Duration::from_secs(2);
        let confirmed = async {
            loop {
                let done = *cleanup.borrow_and_update() == CleanupPhase::Done;
                if done {
                    return true;
                }
                if cleanup.changed().await.is_err() {
                    // the task ended without saying the job was empty: not a confirmation
                    return false;
                }
            }
        };
        tokio::time::timeout(wait, confirmed).await.unwrap_or(false)
    }

    /// Asks the cleanup task of the instance `id` to stop it, without awaiting: the Host's start guard calls this from `Drop`. A
    /// stale id (the instance is gone or was replaced) is ignored. Used by tests too.
    #[doc(hidden)]
    pub fn request_stop(&self, id: &str) {
        let tx = {
            let requests = self.stop_request.lock().unwrap_or_else(|p| p.into_inner());
            match requests.as_ref() {
                Some((current, tx)) if current == id => Some(tx.clone()),
                _ => None,
            }
        };
        if let Some(tx) = tx {
            let _ = tx.send(true);
        }
    }

    /// Current instance, `None` when nothing was started. A crash shows up here as soon as the
    /// watcher has seen the process end; `subscribe()` pushes the same fact without polling.
    pub async fn status(&self) -> Option<InstanceStatus> {
        self.current.lock().await.as_ref().map(|i| i.status.clone())
    }

    /// Stops the resident instance: kills the whole process tree and waits until its processes are gone and the model's locks are
    /// let go. A job the kernel keeps reporting processes for is not taken for an empty one: the instance stays with
    /// [`InstanceState::CleanupStuck`], the cleanup task keeps retrying in the background, and the locks stay held until the count
    /// is 0.
    pub async fn stop(&self) -> Result<InstanceStatus> {
        let (status, stop_tx, mut cleanup) = {
            let mut cur = self.current.lock().await;
            let Some(inst) = cur.as_mut() else { return Err(Error::NotRunning) };
            let _crashed = matches!(inst.status.state, InstanceState::Crashed { .. });
            if !_crashed {
                inst.status.state = InstanceState::Stopping;
            }
            (inst.status.clone(), inst.stop.clone(), inst.cleanup.clone())
        };
        let _ = stop_tx.send(true);
        // The phase is observed, not taken: a second stop (or a dropped first wait) must still see "not finished" when it is not.
        let cleaned = self.await_cleanup(&mut cleanup).await;
        if cleaned {
            // The cleanup task removes a stopped instance itself, and leaves a crashed one for the UI: a stop takes that one away.
            let mut cur = self.current.lock().await;
            if cur.as_ref().is_some_and(|i| i.status.id == status.id) {
                *cur = None;
            }
            drop(cur);
            // Windows can keep the listening socket for a moment after the process is gone.
            let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, status.port));
            for _ in 0..50 {
                if tokio::net::TcpStream::connect(addr).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }
        if !cleaned {
            return Err(Error::Unsupported(format!(
                "the engine's processes are still running ({}); Plinth keeps the model's files locked until they exit and tries again in the background.",
                match self.status().await.map(|s| s.state) {
                    Some(InstanceState::CleanupStuck { active, .. }) => active.map_or("an unknown number of them".to_string(), |n| format!("{n} of them")),
                    _ => "an unknown number of them".to_string(),
                }
            )));
        }
        Ok(InstanceStatus { state: InstanceState::Stopping, ..status })
    }

    /// Last `n` lines of the current (or last crashed) instance's logs.
    pub async fn log_tail(&self, n: usize) -> Option<String> {
        let cur = self.current.lock().await;
        cur.as_ref().map(|i| log_tail(&i.status.run_dir, n))
    }

    /// Process ids of the running instance (every process in its job object). Empty when nothing
    /// runs or the lock is busy for a moment. Cheap and not async, so a sampler thread can call it.
    pub fn engine_pids(&self) -> Vec<u32> {
        pids_of(&self.current)
    }

    /// The same as a closure that owns what it needs, for [`crate::metrics::MetricsService::set_pid_source`].
    pub fn pid_source(&self) -> Arc<dyn Fn() -> Vec<u32> + Send + Sync> {
        let cur = self.current.clone();
        Arc::new(move || pids_of(&cur))
    }
}

fn pids_of(cur: &Current) -> Vec<u32> {
    match cur.try_lock() {
        Ok(cur) => cur.as_ref().map(|i| i.job.pids()).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// The last `max_bytes` of a text file (lossy UTF-8); empty when it cannot be read.
pub(crate) fn log_tail_text(path: &Path, max_bytes: u64) -> String {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return String::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let take = len.min(max_bytes);
    if f.seek(SeekFrom::Start(len - take)).is_err() {
        return String::new();
    }
    let mut buf = Vec::new();
    let _ = f.take(take).read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

/// How long the exit watcher keeps asking the kernel for the job's process count before it reports
/// [`InstanceState::CleanupStuck`](crate::supervisor::InstanceState::CleanupStuck). It keeps the locks and keeps retrying however long
/// it takes; this only decides when the state says so.
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(15);
/// How often the exit watcher looks at the job while it waits for it to empty.
const CLEANUP_POLL: Duration = Duration::from_millis(20);

/// What the cleanup task needs to know about waiting.
#[derive(Debug, Clone, Copy)]
struct Cleanup {
    timeout: Duration,
    poll: Duration,
}

/// Signals the cleanup task to stop the instance when a `start` call is dropped before it has finished: the child, the job and the
/// model's locks are the task's, so a cancelled start stops the engine instead of leaving it running behind a caller that thinks it
/// failed. Disarmed only when `start` returns success.
struct StartGuard {
    stop: tokio::sync::watch::Sender<bool>,
    armed: bool,
}

impl StartGuard {
    fn new(stop: tokio::sync::watch::Sender<bool>) -> Self {
        Self { stop, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StartGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.stop.send(true);
        }
    }
}

/// Whether a crashed instance's cleanup task has finished and let the model's locks go, checked without blocking. A receiver that
/// already has its value (or whose task ended) is finished; an empty one (or one a stop is waiting on) means the cleanup, and the
/// locks, may still be there.
fn cleanup_finished(inst: &Instance) -> bool {
    *inst.cleanup.borrow() == CleanupPhase::Done
}

/// Records the stuck cleanup on the current instance, once; later calls only update the count.
async fn mark_cleanup_stuck(current: &Current, id: &str, active: Option<u32>) {
    let mut cur = current.lock().await;
    let Some(inst) = cur.as_mut().filter(|i| i.status.id == id) else { return };
    match &mut inst.status.state {
        InstanceState::CleanupStuck { active: seen, .. } => {
            if *seen != active {
                *seen = active;
            }
        }
        _ => inst.status.state = InstanceState::CleanupStuck { active, since: utc_iso(SystemTime::now()) },
    }
}

/// Waits for the child to end and then for its whole job to empty. If nobody asked it to stop, records the crash and pushes the event.
/// It owns the child, the job and the model's occupancy locks from the spawn on - before `start` awaits anything - and drops the locks
/// only after the kernel accounts for no process at all, so the locks live exactly as long as the engine and everything it started.
/// It never gives them up early: a job that cannot be emptied or queried is reported as [`InstanceState::CleanupStuck`] and retried
/// here, in this task, however long it takes.
async fn watch(
    current: Current,
    events: broadcast::Sender<EngineEvent>,
    status: InstanceStatus,
    mut child: Child,
    mut stop: tokio::sync::watch::Receiver<bool>,
    locks: Vec<FileLock>,
    gates: Gates,
    job: Arc<JobObject>,
    cleanup: Cleanup,
    assign: oneshot::Sender<std::io::Result<()>>,
    phase: tokio::sync::watch::Sender<CleanupPhase>,
) {
    let id = status.id.clone();
    let mut requested = false;
    // The process was created suspended: it is put into its job and resumed here, before it runs its first instruction, so every
    // helper it starts later joins the job too. A failure is killed and reaped in this task, which also holds the model's locks.
    #[cfg(windows)]
    let started = match child.raw_handle() {
        Some(h) => job.assign(h).and_then(|()| crate::job::resume_process(h)),
        None => Err(std::io::Error::other("the process handle was gone before it could be put into its job")),
    };
    #[cfg(not(windows))]
    let started: std::io::Result<()> = (|| {
        job.assign(std::ptr::null_mut())?;
        if let Some(pid) = child.id() {
            job.set_leader(pid);
        }
        Ok(())
    })();
    let _ = assign.send(match &started {
        Ok(()) => Ok(()),
        // a fresh error: the caller must not depend on this task's copy
        Err(e) => Err(std::io::Error::new(e.kind(), e.to_string())),
    });
    let mut crash: Option<InstanceState> = None;
    if let Err(e) = started {
        requested = true;
        eprintln!("plinth: the engine could not be put into its job: {e}");
        let _ = child.start_kill();
        let _ = child.wait().await;
    } else {
        let code = tokio::select! {
            r = child.wait() => Some(r.ok().and_then(|s| s.code())),
            _ = stop.changed() => {
                requested = true;
                let _ = child.start_kill();
                let _ = child.wait().await;
                None
            }
        };
        if let (Some(code), false) = (code, requested) {
            let mut cur = current.lock().await;
            if let Some(inst) = cur.as_mut() {
                if inst.status.id == id && matches!(inst.status.state, InstanceState::Starting | InstanceState::Ready) {
                    let state = InstanceState::Crashed { exit_code: code, log_tail: log_tail(&inst.status.run_dir, 40) };
                    crash = Some(state.clone());
                    inst.status.state = state;
                    let _ = events.send(EngineEvent::Crashed { status: inst.status.clone() });
                }
            }
        }
    }
    // The root process is gone. The test pause sits right after that exit (its helper processes may still run): at this point, and
    // until the cleanup below is done, the model's locks are still held.
    Supervisor::sync_point(&gates, "engine.exited").await;
    // A test's failure windows (the job made to fail its query or its terminate) start here, with the cleanup, and not when the job was
    // created: the engine can spend seconds between its creation and its first instruction (it is created suspended, then put into its
    // job and resumed, which walks the system's threads), and a window counted from the creation would be spent before the engine had
    // even run - the cleanup would then look finished to the test while it had only just begun.
    job.start_failure_windows();
    // Take the whole job down and wait until the kernel accounts for no process at all. Every failure (a terminate that fails, a
    // query that cannot answer) is treated as "processes may still be there": the locks stay and the next look tries again.
    if let Err(e) = job.terminate() {
        eprintln!("plinth: the engine's job could not be terminated: {e}");
    }
    let started = Instant::now();
    let mut stuck: Option<Instant> = None;
    loop {
        let active = job.active_processes();
        if matches!(active, Ok(0)) {
            break;
        }
        if stuck.is_none() {
            if active.is_err() || started.elapsed() >= cleanup.timeout {
                stuck = Some(Instant::now());
            }
        }
        if stuck.is_some() {
            if let Err(e) = job.terminate() {
                eprintln!("plinth: the engine's job could not be terminated again: {e}");
            }
            if active.is_err() {
                eprintln!("plinth: the engine's job could not say how many processes it holds; keeping the model's locks");
            }
            mark_cleanup_stuck(&current, &id, active.as_ref().ok().copied()).await;
        }
        tokio::time::sleep(cleanup.poll).await;
    }
    // Every process of the engine's job has exited and been reaped: the state goes back to the crash (or the stopped instance goes
    // away) and only now are the model's locks let go.
    {
        let mut cur = current.lock().await;
        enum After {
            Keep,
            RestoreCrash,
            Stopped(InstanceStatus),
            CrashTaken,
        }
        let after = match cur.as_ref().filter(|i| i.status.id == id) {
            Some(inst) if requested => {
                if matches!(inst.status.state, InstanceState::Crashed { .. }) {
                    After::CrashTaken
                } else {
                    After::Stopped(InstanceStatus { state: InstanceState::Stopping, ..inst.status.clone() })
                }
            }
            Some(inst) if stuck.is_some() && crash.is_some() && matches!(inst.status.state, InstanceState::CleanupStuck { .. }) => After::RestoreCrash,
            Some(_) => After::Keep,
            None => After::Keep,
        };
        match after {
            After::Keep => {}
            After::RestoreCrash => {
                if let Some(inst) = cur.as_mut() {
                    if let Some(c) = crash {
                        inst.status.state = c;
                    }
                }
            }
            After::Stopped(st) => {
                *cur = None;
                let _ = events.send(EngineEvent::Stopped { status: st });
            }
            After::CrashTaken => *cur = None,
        }
    }
    drop(locks);
    // The one confirmation every stop, start and dropped wait observes: only now is the job empty and the model's locks let go.
    let _ = phase.send(CleanupPhase::Done);
}

fn write_run_files(run_dir: &Path, spec: &LaunchSpec) -> Result<()> {
    for f in &spec.files {
        // names come from adapters, but never let one leave the run folder
        if Path::new(&f.name).components().count() != 1 || f.name.contains("..") {
            return Err(Error::Unsupported(format!("launch file name {:?} is not a plain file name", f.name)));
        }
        std::fs::write(run_dir.join(&f.name), &f.contents).at(run_dir.join(&f.name))?;
    }
    let json = serde_json::to_vec_pretty(spec).map_err(|source| Error::Json { path: run_dir.join("launch.json"), source })?;
    std::fs::write(run_dir.join("launch.json"), json).at(run_dir.join("launch.json"))?;
    std::fs::write(run_dir.join("launch.bat"), spec.to_bat()).at(run_dir.join("launch.bat"))
}

/// The first lines an engine printed (stdout, then stderr): where it says what it is and what it reads. At most 256 KiB of each log are
/// read. The caps parser ([`crate::caps::probe::parse_startup`]) picks the facts out of them.
pub fn startup_lines(run_dir: &Path) -> Vec<String> {
    use std::io::Read;
    let mut lines = Vec::new();
    for name in ["stdout.log", "stderr.log"] {
        let Ok(f) = std::fs::File::open(run_dir.join(name)) else { continue };
        let mut buf = Vec::new();
        let _ = f.take(256 * 1024).read_to_end(&mut buf);
        lines.extend(String::from_utf8_lossy(&buf).lines().map(str::to_string));
    }
    lines
}

/// Last `n` lines of stderr then stdout (llama.cpp logs to stderr), plus a recognized Strata child refusal.
pub fn log_tail(run_dir: &Path, n: usize) -> String {
    let mut out = String::new();
    for name in ["stderr.log", "stdout.log"] {
        let lines = tail_lines(&run_dir.join(name), n);
        if !lines.is_empty() {
            out.push_str(&format!("[{name}]\n{}\n", lines.join("\n")));
        }
    }
    // Strata Control logs this child refusal separately from its generic wait message. Keep only
    // the recognized diagnostic, not the rest of the separate engine log.
    if let Some(line) = tail_lines(&run_dir.join("strata.log"), n)
        .into_iter()
        .rev()
        .find(|line| crate::error::is_strata_serve_refusal(line))
    {
        out.push_str(&format!("[strata.log]\n{}\n", line.trim()));
    }
    out
}

fn tail_lines(path: &Path, n: usize) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(path) else { return Vec::new() };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let take = len.min(256 * 1024);
    if f.seek(SeekFrom::Start(len - take)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::new();
    let _ = f.take(take).read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].iter().map(|s| s.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strata_start_failure_reports_the_engine_refusal_not_the_control_wait_message() {
        use plinth_core::msg::HasCode;
        let d = tempfile::tempdir().unwrap();
        let waiting = "Please wait and don't close this window; the server says when it is ready.";
        let refusal = "strata serve: needs --spec T and --prefill CHUNK (and a fillable --expert-cache; the graphed hit path additionally needs --expert-profile P)";
        std::fs::write(d.path().join("stdout.log"), waiting).unwrap();
        std::fs::write(d.path().join("stderr.log"), "the engine process ended: exit code 2").unwrap();
        std::fs::write(d.path().join("strata.log"), format!("error: not part of the failure detail\n{refusal}\nordinary shutdown\n")).unwrap();
        let log_tail = log_tail(d.path(), 40);
        assert!(!log_tail.contains("not part of the failure detail"));
        let reason = "the engine process ended: exit code 2";
        let e = Error::StartFailed { reason: reason.into(), log_tail, run_dir: None }.coded();
        assert_eq!(e.params["reason"].as_str(), Some(reason));
        assert_eq!(e.params["engine_error"].as_str(), Some(refusal));
        assert_eq!(e.params["detail"].as_str(), Some(refusal));
    }

    #[test]
    fn llama_error_details_are_unchanged_without_a_strata_child_log() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("stderr.log"), "llama: error: could not load model\n").unwrap();
        std::fs::write(d.path().join("stdout.log"), "server waiting\n").unwrap();
        let tail = log_tail(d.path(), 40);
        assert_eq!(crate::error::last_engine_error_line(&tail).as_deref(), Some("llama: error: could not load model"));
        assert!(!tail.contains("strata.log"));
    }

    #[test]
    fn free_port_is_bindable() {
        let p = free_port().unwrap();
        assert!(p > 1023);
        TcpListener::bind((Ipv4Addr::LOCALHOST, p)).unwrap();
    }

    #[test]
    fn the_ready_timeout_is_thirty_minutes_unless_a_person_set_one() {
        // audit row 71: 600 s was sized for a fast disk; a 38 GB pack on a slow one gets close to it (the old failure code
        // load_timeout left the model stopped with no way to wait longer)
        assert_eq!(StartOptions::default().ready_timeout, Duration::from_secs(1800));
        assert_eq!(DEFAULT_READY_TIMEOUT, Duration::from_secs(1800));
        // a setting in settings.json replaces it; 0 there is the default
        let set = plinth_runtime::EngineLimits { ready_timeout_secs: Some(3600), ..Default::default() };
        assert_eq!(set.ready_timeout(), Duration::from_secs(3600));
        assert_eq!(plinth_runtime::EngineLimits::default().ready_timeout(), DEFAULT_READY_TIMEOUT);
    }

    #[test]
    fn run_files_are_written_with_the_run_folder_filled_in() {
        use crate::types::{Endpoint, SpecFile, RUN_DIR};
        let d = tempfile::tempdir().unwrap();
        let spec = LaunchSpec {
            engine: EngineId::Strata,
            command: PathBuf::from("python.exe"),
            args: vec!["--config".into(), format!("{RUN_DIR}/run.json")],
            env: Default::default(),
            env_clear: false,
            cwd: PathBuf::from(RUN_DIR),
            endpoint: Endpoint { port: 1, health_path: "/health".into(), alias: "a".into() },
            files: vec![SpecFile { name: "run.json".into(), contents: format!("{{\"log\":\"{RUN_DIR}/x.log\"}}") }],
        };
        let resolved = spec.resolve(d.path());
        assert_eq!(resolved.cwd, d.path());
        assert!(resolved.args[1].starts_with(&*d.path().to_string_lossy()));
        write_run_files(d.path(), &resolved).unwrap();
        // the JSON file must still parse, with the Windows path's backslashes escaped
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(d.path().join("run.json")).unwrap()).unwrap();
        assert_eq!(v["log"].as_str().unwrap(), format!("{}/x.log", d.path().display()));
        let mut bad = resolved.clone();
        bad.files[0].name = "..\\evil.json".into();
        assert!(write_run_files(d.path(), &bad).is_err());
    }

    #[test]
    fn env_clear_run_files_keep_the_managed_spec_and_write_only_a_disabled_batch_notice() {
        use crate::types::{Endpoint, RUN_DIR};
        let d = tempfile::tempdir().unwrap();
        let spec = LaunchSpec {
            engine: EngineId::Kvmem,
            command: PathBuf::from(r"D:\pkg\runtime\python.exe"),
            args: vec!["tools/polystrata/server.py".into(), "--port".into(), "1234".into()],
            env: [("LOCALAPPDATA".to_string(), RUN_DIR.to_string())].into(),
            env_clear: true,
            cwd: PathBuf::from(RUN_DIR),
            endpoint: Endpoint { port: 1234, health_path: "/health".into(), alias: "kv".into() },
            files: vec![],
        };
        let resolved = spec.resolve(d.path());
        write_run_files(d.path(), &resolved).unwrap();
        let recorded: serde_json::Value =
            serde_json::from_slice(&std::fs::read(d.path().join("launch.json")).unwrap()).unwrap();
        assert_eq!(recorded["env_clear"], serde_json::json!(true));
        assert_eq!(recorded["endpoint"]["port"], serde_json::json!(1234));
        assert_eq!(recorded["env"]["LOCALAPPDATA"], serde_json::json!(d.path().to_string_lossy()));
        let bat = std::fs::read_to_string(d.path().join("launch.bat")).unwrap();
        assert!(bat.contains("clears inherited environment variables"), "{bat}");
        assert!(bat.contains("non-executable"), "{bat}");
        assert!(bat.contains("managed start"), "{bat}");
        assert!(bat.lines().all(|line| line.starts_with("rem ")), "only remarks may be in the disabled batch: {bat}");
        assert!(!bat.contains("python.exe"), "{bat}");
        assert!(!bat.contains("LOCALAPPDATA"), "{bat}");
        assert!(!bat.contains("--port"), "{bat}");
    }

    #[test]
    fn tail_reads_end_of_file() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("stderr.log");
        let text: String = (0..1000).map(|i| format!("line {i}\n")).collect();
        std::fs::write(&p, text).unwrap();
        let t = tail_lines(&p, 3);
        assert_eq!(t, vec!["line 997", "line 998", "line 999"]);
        assert!(log_tail(d.path(), 2).contains("line 999"));
    }
}
