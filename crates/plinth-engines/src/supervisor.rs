//! Process supervisor: one resident engine instance at a time.
//!
//! * the backend port is a free loopback port chosen by the adapter ([`free_port`]);
//! * readiness is the engine's own health endpoint, polled until it answers 200;
//! * stdout/stderr go to `<library>/runs/<ts>-<engine>/`, and a crash returns the last log lines;
//! * every child is in a Windows Job Object, so it dies with Plinth;
//! * a watcher task per instance waits for the process and pushes [`EngineEvent`]s (started,
//!   ready, crashed, stopped) to every subscriber, so a desktop app needs no polling.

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

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum InstanceState {
    Starting,
    Ready,
    Stopping,
    Crashed { exit_code: Option<i32>, log_tail: String },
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
    /// Tells the watcher to kill the child.
    kill: Option<oneshot::Sender<()>>,
    watcher: JoinHandle<()>,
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
}

impl Supervisor {
    pub fn new(library: Library) -> Self {
        let http = crate::download::http_client_builder()
            .timeout(Duration::from_secs(3))
            .no_proxy()
            .build()
            .expect("reqwest client");
        let (events, _) = broadcast::channel(64);
        Self { library, http, current: Arc::new(Mutex::new(None)), events, gates: Default::default(), fail_assign: StdMutex::new(None) }
    }

    /// For tests: the next engine process is made unassignable to its job, so the start's failure path can be exercised.
    #[doc(hidden)]
    pub fn fail_next_job_assign_after(&self, delay: Duration) {
        *self.fail_assign.lock().unwrap_or_else(|p| p.into_inner()) = Some(delay);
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
    /// `spec` may contain the [`RUN_DIR`](crate::types::RUN_DIR) placeholder and extra files; both
    /// are resolved against the new run folder before the process starts. `locks` are the model's occupancy locks: the process
    /// lifecycle owns them from the spawn on, and the exit watcher drops them only after the child (process tree) has exited and been
    /// reaped, so a maintenance job cannot take the file while a dying engine still reads it. A start that fails before the spawn
    /// drops them at once; one that fails after it stops the process it made.
    pub async fn start(&self, spec: &LaunchSpec, opts: &StartOptions, locks: Vec<FileLock>) -> Result<InstanceStatus> {
        let (run_dir, started) = {
            let mut cur = self.current.lock().await;
            if let Some(inst) = cur.as_ref() {
                if !matches!(inst.status.state, InstanceState::Crashed { .. }) {
                    return Err(Error::AlreadyRunning { id: inst.status.id.clone() });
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
            let mut cmd = Command::new(&spec.command);
            // An engine command that is not a program (a wrong interpreter path in the build) must fail the start, never wait on
            // a Windows message box: the box blocks `CreateProcessW` and, behind std's start lock, every other program start.
            plinth_runtime::dialogs::no_system_error_dialogs();
            cmd.args(&spec.args)
                .envs(&spec.env)
                .current_dir(&spec.cwd)
                .stdin(std::process::Stdio::null())
                .stdout(stdout)
                .stderr(stderr)
                .kill_on_drop(true);
            #[cfg(windows)]
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            let mut child = cmd.spawn().map_err(|e| Error::StartFailed {
                reason: format!("could not start {}: {e}", spec.command.display()),
                log_tail: String::new(),
            })?;
            #[cfg(windows)]
            if let Some(h) = child.raw_handle() {
                if let Err(e) = job.assign(h).at(&run_dir) {
                    // The process exists and is not in the job: kill it and wait for it to be gone (both are async and must be
                    // awaited - a dropped future would not run), so the model's locks are let go only after the exit is confirmed.
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    return Err(e);
                }
            }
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
            let (kill_tx, kill_rx) = oneshot::channel();
            let job = Arc::new(job);
            let watcher = tokio::spawn(watch(
                self.current.clone(),
                self.events.clone(),
                status.id.clone(),
                child,
                kill_rx,
                locks,
                self.gates.clone(),
                job.clone(),
            ));
            *cur = Some(Instance { status: status.clone(), job, kill: Some(kill_tx), watcher });
            (run_dir, status)
        };
        self.emit(EngineEvent::Started { status: started });

        let url = format!("http://127.0.0.1:{}{}", spec.endpoint.port, spec.endpoint.health_path);
        let deadline = Instant::now() + opts.ready_timeout;
        loop {
            {
                let mut cur = self.current.lock().await;
                let Some(inst) = cur.as_mut() else {
                    return Err(Error::StartFailed { reason: "the instance was stopped while starting".into(), log_tail: log_tail(&run_dir, 40) });
                };
                if let InstanceState::Crashed { exit_code, log_tail } = &inst.status.state {
                    let reason = format!("the engine exited during start-up (exit code {})", exit_code.map_or("unknown".into(), |c| c.to_string()));
                    let tail = log_tail.clone();
                    *cur = None;
                    return Err(Error::StartFailed { reason, log_tail: tail });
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
                            return Ok(status);
                        }
                    }
                }
            }
            if Instant::now() >= deadline {
                let tail = log_tail(&run_dir, 40);
                let _ = self.stop().await;
                return Err(Error::StartFailed {
                    reason: format!("the engine did not become ready within {} seconds", opts.ready_timeout.as_secs()),
                    log_tail: tail,
                });
            }
            tokio::time::sleep(opts.poll_interval).await;
        }
    }

    /// Current instance, `None` when nothing was started. A crash shows up here as soon as the
    /// watcher has seen the process end; `subscribe()` pushes the same fact without polling.
    pub async fn status(&self) -> Option<InstanceStatus> {
        self.current.lock().await.as_ref().map(|i| i.status.clone())
    }

    /// Stops the resident instance: kills the whole process tree and waits until the port is free.
    pub async fn stop(&self) -> Result<InstanceStatus> {
        let mut inst = self.current.lock().await.take().ok_or(Error::NotRunning)?;
        let was_crashed = matches!(inst.status.state, InstanceState::Crashed { .. });
        inst.status.state = InstanceState::Stopping;
        inst.job.terminate();
        if let Some(k) = inst.kill.take() {
            let _ = k.send(());
        }
        let _ = tokio::time::timeout(Duration::from_secs(10), &mut inst.watcher).await;
        // Windows can keep the listening socket for a moment after the process is gone.
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, inst.status.port));
        for _ in 0..50 {
            if tokio::net::TcpStream::connect(addr).await.is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !was_crashed {
            self.emit(EngineEvent::Stopped { status: inst.status.clone() });
        }
        Ok(inst.status)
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

/// Waits for the child to end. If nobody asked it to stop, records the crash and pushes the event. It owns the model's occupancy
/// locks and drops them only after `wait()` returned - after a requested stop, a crash, or an exit during start-up - so the locks
/// live exactly as long as the process (the job object takes the tree down with it).
async fn watch(
    current: Current,
    events: broadcast::Sender<EngineEvent>,
    id: String,
    mut child: Child,
    kill: oneshot::Receiver<()>,
    locks: Vec<FileLock>,
    gates: Gates,
    job: Arc<JobObject>,
) {
    let code = tokio::select! {
        r = child.wait() => Some(r.ok().and_then(|s| s.code())),
        _ = kill => {
            let _ = child.start_kill();
            let _ = child.wait().await;
            None // a requested stop; `stop()` reports it
        }
    };
    if let Some(code) = code {
        let mut cur = current.lock().await;
        if let Some(inst) = cur.as_mut() {
            if inst.status.id == id && matches!(inst.status.state, InstanceState::Starting | InstanceState::Ready) {
                inst.status.state = InstanceState::Crashed { exit_code: code, log_tail: log_tail(&inst.status.run_dir, 40) };
                let _ = events.send(EngineEvent::Crashed { status: inst.status.clone() });
            }
        }
    }
    // The root process is gone. The test pause sits right after that exit (its helper processes may still run): at this point, and
    // until the cleanup below is done, the model's locks are still held.
    Supervisor::sync_point(&gates, "engine.exited").await;
    // The engine may have started helpers that are still reading the model (a loader, a server child). Take the whole job down
    // unless it is empty, and wait until the kernel accounts for no process at all; the model's locks are let go only after that. This
    // cleanup lives in this task, which owns the child, the job and the locks from the spawn on, so it continues even when the
    // `start` call that made the instance is cancelled.
    if job.active_processes() > 0 {
        job.terminate();
    }
    let deadline = Instant::now() + Duration::from_secs(15);
    while job.active_processes() > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if job.active_processes() > 0 {
        eprintln!("plinth: the engine's job still reports processes after it was terminated; the model's locks are let go anyway");
    }
    // Every process of the engine's job has exited and been reaped: only now may the model's locks be let go.
    drop(locks);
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

/// Last `n` lines of stderr then stdout (llama.cpp logs to stderr), read from the end of the files.
pub fn log_tail(run_dir: &Path, n: usize) -> String {
    let mut out = String::new();
    for name in ["stderr.log", "stdout.log"] {
        let lines = tail_lines(&run_dir.join(name), n);
        if !lines.is_empty() {
            out.push_str(&format!("[{name}]\n{}\n", lines.join("\n")));
        }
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
