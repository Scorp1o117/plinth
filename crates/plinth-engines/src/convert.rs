//! Converting GGUF files into the derived files an engine needs (Strata trunk and pack, the
//! PolyStrata tokenizer, the Basalt pack), as a fingerprinted, restartable job.
//!
//! * Output goes to `<library>/derived/<engine>/<kind>-<fingerprint[..16]>/`, the same folder
//!   [`crate::derived`] adopts into, with a `plinth-core` stamp written last. Nothing is ever written
//!   next to the source files.
//! * Work happens in `<final>.partial`. Because the final name contains the fingerprint, the same
//!   inputs always find the same partial folder. Each finished step leaves `steps/<name>.done`; a
//!   second run skips those steps and redoes the one that was interrupted (its half-written files
//!   are deleted first). Resuming is by step, not by byte.
//! * A lock file keeps two runs from working in the same folder.
//! * The converters run as child processes inside a Windows job object, so cancelling (or Plinth
//!   exiting) ends them and their worker processes.
//! * The source files are identified by the SHA-256 of their content (see [`crate::model_digest`]) before any step runs and
//!   again right before each step: against the published hash when they are the verified set, else against the digest the job
//!   was planned for. A truncated, modified or replaced file stops here with a clear message instead of producing a bad pack
//!   or a pack of another model. The digest is cached by path, size and modification time, so 36 GB is read once.
//! * Free space is checked first: the output estimate of the steps still to run plus 1.5 GB.
//! * With a disk budget (`PLINTH_MAX_NEW_BYTES`, see `plinth_runtime::budget`) the estimate of the
//!   steps still to run is asked for before anything starts, each step asks for its own estimate,
//!   and while a step runs the size of the work folder is counted every half second: when the real
//!   total passes the budget the step is ended and its output deleted.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use plinth_core::fingerprint::{self, Inputs, Status};
use plinth_runtime::budget::Budget;

use crate::adapter::{Progress, ProgressEvent};
use crate::derived;
use crate::engine_build::tree_size;
use crate::error::{Error, IoContext, Result};
use crate::job::{JobObject, MemoryLimits, SpawnError};
use crate::library::Library;
use crate::model_digest;
use crate::qwen4::Pinned;
use crate::types::{DerivedPlan, EngineId};

/// Free space that must remain after the conversion.
pub const SPACE_MARGIN: u64 = 1_500_000_000;
const WORK_TOKEN: &str = "{work}";

/// When a step counts as successful.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accept {
    /// The process exits with code 0.
    ExitZero,
    /// The output says `located N` with N at least this, whatever the exit code. The Basalt
    /// verifier reports the tensors it cannot match one by one and exits non-zero for the four
    /// families that are stored as halves of one source tensor; the split check covers those.
    LocatedAtLeast(u32),
    /// The output holds `"problem_count": 0`.
    NoProblems,
    /// The process exits with code 0 and says it did its work (`native_step::OK_LINE`): a step of Plinth's own that runs in a
    /// helper process (see [`crate::native_step`]). A program that is not the helper exits without saying it.
    NativeStepOk,
}

/// One program run of a conversion. `{work}` in arguments, environment values and paths is
/// replaced by the work folder.
#[derive(Debug, Clone)]
pub struct Step {
    pub name: &'static str,
    pub label: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    /// Output the step is expected to add, in bytes (for the space check and the progress bar).
    pub est_bytes: u64,
    /// Files and folders (relative to the work folder) that this step writes. Deleted when the
    /// step is interrupted or fails.
    pub outputs: Vec<&'static str>,
    pub accept: Accept,
    /// A script written to `steps/<name>` in the work folder before the step runs (the step's
    /// arguments refer to it as `{work}/steps/<name>`).
    pub script: Option<(&'static str, &'static str)>,
    /// A step Plinth does itself, in this process, instead of running `program`. It reads and writes only through its own
    /// bounded buffers (never a file mapping), and counts what it writes against the disk budget. `program`, `args`, `env`
    /// and `script` are not used for it.
    pub native: Option<NativeStep>,
}

/// What a native step gets: the work folder and the ways to report, to count written bytes and to see a cancel.
pub struct NativeCtx<'a> {
    pub work: &'a Path,
    sink: &'a dyn Progress,
    task: String,
    total: u64,
    tally: Option<&'a plinth_runtime::budget::Tally>,
    label: &'a str,
    started: Instant,
}

impl NativeCtx<'_> {
    pub fn cancelled(&self) -> bool {
        self.sink.cancelled()
    }
    /// `done` of `total` bytes of the step, and what it is working on.
    pub fn progress(&self, done: u64, total: u64, what: &str) {
        let _ = total;
        self.sink.event(ProgressEvent {
            task: self.task.clone(),
            done_bytes: done.min(self.total.max(1)),
            total_bytes: Some(self.total),
            message: Some(format!("{} [{}s] {}", self.label, self.started.elapsed().as_secs(), what)),
        });
    }
    /// Counts bytes just written against the disk budget; an error means the budget is spent and the step has to stop.
    pub fn wrote(&self, n: u64) -> Result<()> {
        match self.tally {
            Some(t) => t.wrote(n).map_err(Error::from),
            None => Ok(()),
        }
    }
}

type NativeFn = dyn Fn(&NativeCtx) -> Result<String> + Send + Sync;

/// The work of a [`Step`] that Plinth does itself. Returns the text the step "printed" (kept for the log).
#[derive(Clone)]
pub struct NativeStep(pub std::sync::Arc<NativeFn>);

impl NativeStep {
    pub fn new(f: impl Fn(&NativeCtx) -> Result<String> + Send + Sync + 'static) -> Self {
        Self(std::sync::Arc::new(f))
    }
}

impl std::fmt::Debug for NativeStep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NativeStep")
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub engine: EngineId,
    pub kind: &'static str,
    pub inputs: Inputs,
    pub steps: Vec<Step>,
    /// Files that must exist (relative to the work folder) before the folder is stamped.
    pub required: Vec<&'static str>,
    /// Source files that must be the published ones before the first step. A file outside the verified set has no
    /// published hash (`None`): it is checked to exist, and the converter decides whether it can read it.
    pub sources: Vec<(String, PathBuf, Option<Pinned>)>,
}

impl Job {
    pub fn final_dir(&self, lib: &Library) -> Result<PathBuf> {
        derived::derived_dir(lib, self.engine, self.kind, &self.inputs)
    }

    pub fn partial_dir(&self, lib: &Library) -> Result<PathBuf> {
        Ok(PathBuf::from(format!("{}.partial", self.final_dir(lib)?.display())))
    }

    pub fn total_bytes(&self) -> u64 {
        self.steps.iter().map(|s| s.est_bytes).sum()
    }
}

fn marker(partial: &Path, step: &str) -> PathBuf {
    partial.join("steps").join(format!("{step}.done"))
}

/// Steps already finished in the partial folder.
fn steps_done(partial: &Path, job: &Job) -> Vec<&'static str> {
    job.steps.iter().filter(|s| marker(partial, s.name).is_file()).map(|s| s.name).collect()
}

/// What the job would do now. Changes nothing.
pub fn plan(lib: &Library, job: &Job) -> Result<DerivedPlan> {
    let fp = job.inputs.fingerprint().map_err(|e| Error::Unsupported(e.to_string()))?;
    let (dir, st) = derived::lookup(lib, job.engine, job.kind, &job.inputs)?;
    let partial = job.partial_dir(lib)?;
    let done = steps_done(&partial, job);
    let (state, needs) = match &st {
        Status::Fresh { .. } => ("ready", 0),
        Status::Stale { .. } => ("stale", 0),
        Status::Missing => ("missing", job.steps.iter().filter(|s| !done.contains(&s.name)).map(|s| s.est_bytes).sum()),
    };
    let mut steps: Vec<String> = job
        .steps
        .iter()
        .map(|s| format!("{}{}", s.label, if done.contains(&s.name) { " (already done in an earlier run, will be skipped)" } else { "" }))
        .collect();
    if state != "missing" {
        steps.clear();
    } else {
        // content nobody has hashed yet: reading it once comes before everything else
        let reads: Vec<String> = job
            .sources
            .iter()
            .filter(|(role, ..)| role.starts_with(crate::qwen4::UNHASHED))
            .map(|(_, p, _)| model_digest::hashing_sentence(p, std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)))
            .collect();
        steps.splice(0..0, reads);
    }
    let probe = dir.parent().unwrap_or(lib.root());
    let free = std::fs::create_dir_all(probe).ok().and_then(|()| fs4::available_space(probe).ok());
    Ok(DerivedPlan { dir, fingerprint: fp, state: state.into(), needs_bytes: needs, free_bytes: free, conversion_steps: steps })
}

/// Every source must be what the job was planned for, by the SHA-256 of its content: the published hash when it has one, else
/// the digest its role carries in the job's identity. A digest Plinth already has (cached by path, size and modification time,
/// or recorded when the model was downloaded or imported) costs nothing; otherwise the file is read once, with progress.
///
/// A source whose identity is only a preview (`unhashed:`) is refused: nothing is converted, resumed or stamped for content
/// nobody has looked at. A source that is not the planned content is refused with the digest it has now.
pub fn verify_sources(lib: &Library, job: &Job, sink: &dyn Progress) -> Result<()> {
    for (role, path, pin) in &job.sources {
        let size = std::fs::metadata(path).at(path)?.len();
        if role.starts_with(crate::qwen4::UNHASHED) {
            return Err(Error::Unsupported(format!("{role}: the content of {} has not been hashed yet, so nothing is converted for it.", path.display())));
        }
        let expected = match pin {
            Some(pin) => {
                if size != pin.size {
                    return Err(Error::Unsupported(format!(
                        "{role}: {} is {size} bytes but the published file is {} bytes. It is incomplete or not the verified model file, so nothing is converted.",
                        path.display(),
                        pin.size
                    )));
                }
                pin.sha256.to_string()
            }
            None => {
                if size == 0 {
                    return Err(Error::Unsupported(format!("{role}: {} is empty, so no converter can read it. Nothing is converted.", path.display())));
                }
                // a role the identity does not name has nothing to compare with: it is checked to exist
                match job.inputs.sources.iter().find(|s| &s.role == role) {
                    Some(s) => s.sha256.to_ascii_lowercase(),
                    None => continue,
                }
            }
        };
        let sha = model_digest::ensure(lib, role, path, sink)?;
        if sha != expected {
            return Err(Error::Unsupported(if pin.is_some() {
                format!(
                    "{role}: {} has SHA-256 {sha} but the published file has {expected}. The file is damaged or a different version; download it again. Nothing is converted.",
                    path.display()
                )
            } else {
                format!(
                    "{role}: {} has SHA-256 {sha} but this conversion was planned for the file with {expected}. The file was replaced or changed after the plan; plan again. Nothing is converted.",
                    path.display()
                )
            }));
        }
    }
    Ok(())
}

fn substitute(s: &str, work: &Path) -> String {
    s.replace(WORK_TOKEN, &work.to_string_lossy())
}

/// Splits a byte stream into lines at `\n` and `\r` (progress bars rewrite one line).
fn pump(mut r: impl Read + Send + 'static, tx: mpsc::Sender<String>) {
    std::thread::spawn(move || {
        let mut buf = [0u8; 8192];
        let mut line = Vec::new();
        loop {
            let n = match r.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            for &b in &buf[..n] {
                if b == b'\n' || b == b'\r' {
                    if !line.is_empty() {
                        let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
                        line.clear();
                    }
                } else {
                    line.push(b);
                }
            }
        }
        if !line.is_empty() {
            let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
        }
    });
}

fn accepted(rule: Accept, success: bool, text: &str) -> bool {
    match rule {
        Accept::ExitZero => success,
        Accept::LocatedAtLeast(min) => text
            .lines()
            .filter_map(|l| {
                let rest = l.split("located").nth(1)?;
                rest.trim().split(|c: char| !c.is_ascii_digit()).next()?.parse::<u32>().ok()
            })
            .any(|n| n >= min),
        Accept::NoProblems => text.contains("\"problem_count\": 0"),
        Accept::NativeStepOk => success && text.lines().any(|l| l.trim() == crate::native_step::OK_LINE),
    }
}

fn remove_outputs(work: &Path, step: &Step) {
    for o in &step.outputs {
        let p = work.join(o);
        if p.is_dir() {
            let _ = std::fs::remove_dir_all(&p);
        } else {
            let _ = std::fs::remove_file(&p);
        }
        // Some tools (convert.py) write to a hidden `.<name>.<random>.partial` next to the output
        // and rename it at the end. A killed tool leaves that behind.
        if let (Some(parent), Some(name)) = (p.parent(), p.file_name().and_then(|n| n.to_str())) {
            let prefix = format!(".{name}.");
            if let Ok(rd) = std::fs::read_dir(parent) {
                for e in rd.flatten() {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.starts_with(&prefix) && n.ends_with(".partial") {
                        if e.path().is_dir() {
                            let _ = std::fs::remove_dir_all(e.path());
                        } else {
                            let _ = std::fs::remove_file(e.path());
                        }
                    }
                }
            }
        }
    }
}

fn list_files(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let r = rel.join(e.file_name());
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                list_files(&e.path(), &r, out);
            } else {
                out.push(r);
            }
        }
    }
}

fn last_lines(lines: &[String], n: usize) -> String {
    lines.iter().rev().take(n).rev().cloned().collect::<Vec<_>>().join(" | ")
}

/// Every byte below `dir`, whatever the tool named it (including its hidden temp files).
fn dir_bytes(dir: &Path) -> u64 {
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => n += dir_bytes(&e.path()),
                Ok(_) => n += e.metadata().map(|m| m.len()).unwrap_or(0),
                Err(_) => {}
            }
        }
    }
    n
}

fn run_step(job: &Job, step: &Step, work: &Path, index: usize, base_done: u64, sink: &dyn Progress, budget: Option<&Budget>) -> Result<()> {
    let task = format!("convert {} ({}/{})", job.engine.as_str(), index + 1, job.steps.len());
    // The step asks for its estimate before its program starts.
    let tally = match budget {
        Some(b) => Some(b.begin(&format!("convert {}: {}", job.engine.as_str(), step.label), step.est_bytes)?),
        None => None,
    };
    let counted_from = if tally.is_some() { dir_bytes(work) } else { 0 };
    let mut counted = counted_from;
    let mut last_look = Instant::now();
    if let Some((name, text)) = step.script {
        let p = work.join("steps").join(name);
        std::fs::write(&p, text).at(&p)?;
    }
    if let Some(native) = &step.native {
        let ctx = NativeCtx { work, sink, task: task.clone(), total: job.total_bytes(), tally: tally.as_ref(), label: &step.label, started: Instant::now() };
        return match (native.0)(&ctx) {
            Ok(_) => Ok(()),
            Err(e) => {
                remove_outputs(work, step);
                if let Some(t) = &tally {
                    t.refund();
                }
                Err(e)
            }
        };
    }
    let mut cmd = std::process::Command::new(&step.program);
    cmd.args(step.args.iter().map(|a| substitute(a, work)))
        .current_dir(work)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONNOUSERSITE", "1")
        .env("PYTHONUTF8", "1")
        .env("PYTHONUNBUFFERED", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (k, v) in &step.env {
        cmd.env(k, substitute(v, work));
    }
    // Every conversion program runs with a working-set ceiling and a private-memory limit, and without them it does not run:
    // it is created suspended, put under the limits, and only then let go (`JobObject::spawn`), so they hold from its first
    // instruction. What it starts is in the job and limited the moment it joins.
    let limits = conversion_limits();
    let jobobj = JobObject::with_memory_limits(limits).map_err(|e| memory_limit_unavailable(&e))?;
    let mut child = match jobobj.spawn(&mut cmd, CREATE_NO_WINDOW) {
        Ok(c) => c,
        Err(SpawnError::Start(e)) => return Err(Error::Unsupported(format!("Could not start {} for the step \"{}\": {e}", step.program.display(), step.label))),
        Err(SpawnError::Limit(e)) => return Err(memory_limit_unavailable(&e)),
    };
    let (tx, rx) = mpsc::channel();
    if let Some(o) = child.stdout.take() {
        pump(o, tx.clone());
    }
    if let Some(e) = child.stderr.take() {
        pump(e, tx.clone());
    }
    drop(tx);

    let mut lines: Vec<String> = Vec::new();
    let mut shown = String::new();
    let mut last_tick = Instant::now() - Duration::from_secs(1);
    let started = Instant::now();
    let status = loop {
        while let Ok(l) = rx.try_recv() {
            shown = l.chars().take(160).collect();
            lines.push(l);
            if lines.len() > 4000 {
                lines.drain(..2000);
            }
        }
        if sink.cancelled() {
            jobobj.terminate();
            let _ = child.kill();
            let _ = child.wait();
            std::thread::sleep(Duration::from_millis(150));
            remove_outputs(work, step);
            if let Some(t) = &tally {
                t.refund();
            }
            return Err(Error::Cancelled);
        }
        // the backstop of the job's watcher: a member that has no ceiling and cannot get one ends the conversion
        if let Err(why) = jobobj.limit_working_sets() {
            jobobj.terminate();
            let _ = child.kill();
            let _ = child.wait();
            std::thread::sleep(Duration::from_millis(150));
            remove_outputs(work, step);
            if let Some(t) = &tally {
                t.refund();
            }
            return Err(memory_limit_unavailable(&std::io::Error::other(why)));
        }
        match child.try_wait().at(&step.program)? {
            Some(s) => break s,
            None => {
                if let Some(t) = tally.as_ref().filter(|_| last_look.elapsed() >= Duration::from_millis(250)) {
                    last_look = Instant::now();
                    let now = dir_bytes(work);
                    if now > counted {
                        let grew = now - counted;
                        counted = now;
                        if let Err(e) = t.wrote(grew) {
                            // over budget: end the program, delete what it wrote, give the bytes back
                            jobobj.terminate();
                            let _ = child.kill();
                            let _ = child.wait();
                            std::thread::sleep(Duration::from_millis(150));
                            remove_outputs(work, step);
                            t.refund();
                            return Err(e.into());
                        }
                    }
                }
                if last_tick.elapsed() >= Duration::from_millis(500) {
                    last_tick = Instant::now();
                    let done = tree_size(work).max(base_done).min(job.total_bytes().max(1));
                    sink.event(ProgressEvent {
                        task: task.clone(),
                        done_bytes: done,
                        total_bytes: Some(job.total_bytes()),
                        message: Some(format!("{} [{}s] {}", step.label, started.elapsed().as_secs(), shown)),
                    });
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    };
    // a worker process that outlived the parent must not keep writing
    jobobj.terminate();
    std::thread::sleep(Duration::from_millis(150));
    while let Ok(l) = rx.try_recv() {
        lines.push(l);
    }
    let text = lines.join("\n");
    if let Some(t) = &tally {
        // what the program wrote after the last look
        let now = dir_bytes(work);
        if now > counted {
            if let Err(e) = t.wrote(now - counted) {
                remove_outputs(work, step);
                t.refund();
                return Err(e.into());
            }
        }
    }
    if accepted(step.accept, status.success(), &text) {
        return Ok(());
    }
    remove_outputs(work, step);
    if let Some(t) = &tally {
        t.refund();
    }
    // a step that ran into the private-memory limit dies with a memory error; say so with its own code
    if limits.private_max > 0 && jobobj.peak_process_memory() >= limits.private_max / 100 * 95 {
        return Err(memory_exceeded(limits.private_max));
    }
    Err(Error::Unsupported(format!("The step \"{}\" failed ({status}). Last output: {}", step.label, last_lines(&lines, 8))))
}

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The limits of a conversion program: a quarter of the RAM as the working-set ceiling (2 GiB at least, 8 GiB at most) and 8 GiB
/// of private memory. See `docs/conversion-memory.md`.
fn conversion_limits() -> MemoryLimits {
    #[cfg(test)]
    if let Some(l) = tests::LIMITS_OVERRIDE.with(|c| c.get()) {
        return l;
    }
    MemoryLimits::for_conversion(crate::hardware::total_ram_bytes())
}

/// Runs a program Plinth starts for a conversion outside the steps of a [`Job`] (Strata's tokenizer converter) under the same
/// limits and the same way: created suspended inside a job with its ceiling, so no work is done before the limits hold; a limit
/// that cannot be applied is an error (`convert_memory_limit_unavailable`) and the program does not run. Waits for it and returns
/// what it printed; whatever it started is ended with it.
pub(crate) fn run_limited_output(cmd: &mut std::process::Command, what: &str) -> Result<std::process::Output> {
    cmd.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
    let jobobj = JobObject::with_memory_limits(conversion_limits()).map_err(|e| memory_limit_unavailable(&e))?;
    let mut child = match jobobj.spawn(cmd, CREATE_NO_WINDOW) {
        Ok(c) => c,
        Err(SpawnError::Start(e)) => return Err(Error::Unsupported(format!("Could not start {what}: {e}"))),
        Err(SpawnError::Limit(e)) => return Err(memory_limit_unavailable(&e)),
    };
    let read = |r: Option<Box<dyn Read + Send>>| std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(mut r) = r {
            let _ = r.read_to_end(&mut v);
        }
        v
    });
    let (out, err) = (read(child.stdout.take().map(|s| Box::new(s) as _)), read(child.stderr.take().map(|s| Box::new(s) as _)));
    let status = loop {
        if let Err(why) = jobobj.limit_working_sets() {
            jobobj.terminate();
            let _ = child.kill();
            let _ = child.wait();
            return Err(memory_limit_unavailable(&std::io::Error::other(why)));
        }
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => {
                jobobj.terminate();
                return Err(Error::Unsupported(format!("Waiting for {what} failed: {e}")));
            }
        }
    };
    // a worker that outlived the program must not keep running
    jobobj.terminate();
    Ok(std::process::Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

fn memory_limit_unavailable(e: &std::io::Error) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("detail".into(), e.to_string().into());
    Error::refused(
        plinth_core::msg::Code::ConvertMemoryLimitUnavailable,
        format!("Plinth could not put its memory limit on the conversion program ({e}) and does not run a conversion without it."),
        params,
    )
}

fn memory_exceeded(limit: u64) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("limit".into(), limit.into());
    Error::refused(
        plinth_core::msg::Code::ConvertMemoryExceeded,
        format!("The conversion program asked for more than {} MiB of private memory, the limit Plinth sets for a conversion.", limit >> 20),
        params,
    )
}

/// Runs the job to a stamped folder and returns it. Does nothing when the folder is already there
/// and fresh. Stops with [`Error::Cancelled`] when `sink.cancelled()` turns true.
pub fn run(lib: &Library, job: &Job, sink: &dyn Progress) -> Result<PathBuf> {
    run_with_budget(lib, job, sink, lib.budget()?.as_ref())
}

/// [`run`] with the disk budget given instead of read from `PLINTH_MAX_NEW_BYTES`.
pub fn run_with_budget(lib: &Library, job: &Job, sink: &dyn Progress, budget: Option<&Budget>) -> Result<PathBuf> {
    let (final_dir, st) = derived::lookup(lib, job.engine, job.kind, &job.inputs)?;
    match st {
        Status::Fresh { .. } => return Ok(final_dir),
        Status::Stale { changes } => {
            return Err(Error::Unsupported(format!(
                "The folder {} exists but no longer matches its inputs ({}); it will not be used or overwritten. Remove it to convert again.",
                final_dir.display(),
                changes.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; ")
            )))
        }
        Status::Missing => {}
    }
    if let Some(b) = budget {
        // refused before even the source files are hashed
        let partial = job.partial_dir(lib)?;
        let todo: u64 = job.steps.iter().filter(|s| !marker(&partial, s.name).is_file()).map(|s| s.est_bytes).sum();
        b.check(&format!("convert {}", job.engine.as_str()), todo)?;
    }
    verify_sources(lib, job, sink)?;

    let partial = job.partial_dir(lib)?;
    let parent = partial.parent().unwrap_or(lib.root()).to_path_buf();
    std::fs::create_dir_all(&parent).at(&parent)?;
    let todo: u64 = job.steps.iter().filter(|s| !marker(&partial, s.name).is_file()).map(|s| s.est_bytes).sum();
    let free = fs4::available_space(&parent).map_err(|e| Error::Unsupported(format!("could not read the free space of {}: {e}", parent.display())))?;
    if free < todo + SPACE_MARGIN {
        return Err(Error::Unsupported(format!(
            "Not enough free space to convert: {:.1} GB needed ({:.1} GB for the converted files and {:.1} GB left free), {:.1} GB free on the drive of {}. Nothing was written.",
            (todo + SPACE_MARGIN) as f64 / 1e9,
            todo as f64 / 1e9,
            SPACE_MARGIN as f64 / 1e9,
            free as f64 / 1e9,
            parent.display()
        )));
    }

    std::fs::create_dir_all(partial.join("steps")).at(&partial)?;
    let lock_path = partial.join(".lock");
    let lock = File::create(&lock_path).at(&lock_path)?;
    if lock.try_lock().is_err() {
        return Err(Error::Unsupported(format!("Another conversion is already working in {}.", partial.display())));
    }

    let outcome = (|| -> Result<()> {
        let mut base = 0u64;
        for (i, step) in job.steps.iter().enumerate() {
            if marker(&partial, step.name).is_file() {
                base += step.est_bytes;
                continue;
            }
            // The inputs are checked again right before the step that reads them: a file replaced since the plan, or since the
            // step before, is never read.
            verify_sources(lib, job, sink)?;
            // whatever an interrupted earlier run left of this step
            remove_outputs(&partial, step);
            sink.event(ProgressEvent { task: format!("convert {}", job.engine.as_str()), done_bytes: base, total_bytes: Some(job.total_bytes()), message: Some(format!("starting: {}", step.label)) });
            run_step(job, step, &partial, i, base, sink, budget)?;
            std::fs::write(marker(&partial, step.name), b"done").at(marker(&partial, step.name))?;
            base += step.est_bytes;
        }
        for r in &job.required {
            if !partial.join(r).is_file() {
                return Err(Error::Unsupported(format!("The conversion finished but {r} is missing, so the result is not used.")));
            }
        }
        // the stamp names the content the files were made from: it is written only if that is still the content on disk
        verify_sources(lib, job, sink)?;
        Ok(())
    })();

    match outcome {
        Ok(()) => {
            drop(lock);
            let _ = std::fs::remove_file(&lock_path);
            let _ = std::fs::remove_dir_all(partial.join("steps"));
            let mut files = Vec::new();
            list_files(&partial, Path::new(""), &mut files);
            if final_dir.exists() {
                std::fs::remove_dir_all(&final_dir).at(&final_dir)?;
            }
            std::fs::rename(&partial, &final_dir).at(&final_dir)?;
            fingerprint::write_stamp(&final_dir, &job.inputs, &files).map_err(|e| Error::Unsupported(format!("could not write the stamp: {e}")))?;
            Ok(final_dir)
        }
        Err(e) => {
            drop(lock);
            let _ = std::fs::remove_file(&lock_path);
            // nothing worth resuming: leave no empty folder behind
            if steps_done(&partial, job).is_empty() {
                let _ = std::fs::remove_dir_all(&partial);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;

    thread_local! {
        /// Limits a test runs its steps with, on this thread, instead of the ones of the RAM.
        pub(super) static LIMITS_OVERRIDE: std::cell::Cell<Option<MemoryLimits>> = const { std::cell::Cell::new(None) };
    }
    use plinth_core::fingerprint::SourceInput;
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn inputs() -> Inputs {
        Inputs { engine_id: "strata".into(), engine_version: "t 1".into(), format_version: 1, prep_flags: vec!["x".into()], sources: vec![SourceInput::new("weights:a", "ab".repeat(32))] }
    }

    fn cmd_exe() -> PathBuf {
        PathBuf::from("cmd.exe")
    }

    #[test]
    fn the_memory_refusals_carry_the_parameters_their_codes_declare() {
        use plinth_core::msg::HasCode;
        let c = memory_exceeded(8 << 30).coded();
        assert_eq!(c.code, plinth_core::msg::Code::ConvertMemoryExceeded);
        assert!(c.missing().is_empty() && c.params["limit"] == 8u64 << 30);
        let c = memory_limit_unavailable(&std::io::Error::other("denied")).coded();
        assert_eq!(c.code, plinth_core::msg::Code::ConvertMemoryLimitUnavailable);
        assert!(c.missing().is_empty() && c.params["detail"].as_str().unwrap().contains("denied"));
    }



    /// Limits the working set of a process cannot be set to: Windows refuses a ceiling below its 200 KiB minimum.
    #[cfg(windows)]
    fn unappliable_limits() -> MemoryLimits {
        MemoryLimits { working_set_max: 100 * 1024, private_max: 1 << 30 }
    }

    #[cfg(windows)]
    #[test]
    fn a_step_whose_limits_cannot_be_applied_fails_with_the_limit_code_and_never_runs() {
        use plinth_core::msg::HasCode;
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![step("one", "echo a> {out}", "a.txt")], vec!["a.txt"]);
        LIMITS_OVERRIDE.with(|c| c.set(Some(unappliable_limits())));
        let e = run(&lib, &j, &NoProgress);
        LIMITS_OVERRIDE.with(|c| c.set(None));
        let e = e.unwrap_err();
        assert_eq!(e.coded().code, plinth_core::msg::Code::ConvertMemoryLimitUnavailable, "{e}");
        assert!(e.to_string().contains("does not run a conversion without it"), "{e}");
        std::thread::sleep(Duration::from_millis(500));
        assert!(!j.partial_dir(&lib).unwrap().join("a.txt").exists() && !j.final_dir(&lib).unwrap().exists(), "the program ran although it had no limit");
    }

    #[cfg(windows)]
    #[test]
    fn a_program_outside_the_steps_runs_under_the_same_limits_and_refuses_without_them() {
        use plinth_core::msg::HasCode;
        let mut cmd = std::process::Command::new("cmd.exe");
        cmd.args(["/C", "echo hello"]);
        let out = run_limited_output(&mut cmd, "cmd").unwrap();
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("hello"));
        LIMITS_OVERRIDE.with(|c| c.set(Some(unappliable_limits())));
        let t = tempfile::tempdir().unwrap();
        let marker = t.path().join("ran.txt");
        let mut cmd = std::process::Command::new("cmd.exe");
        cmd.args(["/C", &format!("echo x> {}", marker.display())]);
        let e = run_limited_output(&mut cmd, "cmd");
        LIMITS_OVERRIDE.with(|c| c.set(None));
        assert_eq!(e.unwrap_err().coded().code, plinth_core::msg::Code::ConvertMemoryLimitUnavailable);
        std::thread::sleep(Duration::from_millis(500));
        assert!(!marker.exists());
        // a program that does not exist is not a limit problem
        let mut missing = std::process::Command::new("plinth-no-such-program.exe");
        let e = run_limited_output(&mut missing, "the missing program").unwrap_err();
        assert_ne!(e.coded().code, plinth_core::msg::Code::ConvertMemoryLimitUnavailable, "{e}");
    }

    fn step(name: &'static str, script: &str, out: &'static str) -> Step {
        Step {
            name,
            label: format!("step {name}"),
            program: cmd_exe(),
            args: vec!["/C".into(), script.replace("{out}", &format!("{{work}}\\{out}"))],
            env: vec![],
            est_bytes: 10,
            outputs: vec![out],
            accept: Accept::ExitZero,
            script: None,
            native: None,
        }
    }

    fn job(steps: Vec<Step>, required: Vec<&'static str>) -> Job {
        Job { engine: EngineId::Strata, kind: "gguf", inputs: inputs(), steps, required, sources: vec![] }
    }

    #[test]
    fn removing_a_steps_outputs_also_removes_the_tools_hidden_partial_file() {
        let tmp = tempfile::tempdir().unwrap();
        let w = tmp.path();
        std::fs::write(w.join("pack.bin"), b"x").unwrap();
        std::fs::write(w.join(".pack.bin.0123abcd.partial"), b"half").unwrap();
        std::fs::write(w.join(".other.bin.0123abcd.partial"), b"keep").unwrap();
        remove_outputs(w, &step("s", "rem", "pack.bin"));
        assert!(!w.join("pack.bin").exists());
        assert!(!w.join(".pack.bin.0123abcd.partial").exists());
        assert!(w.join(".other.bin.0123abcd.partial").exists(), "another file's temp is left alone");
    }

    #[test]
    fn located_and_problem_rules() {
        assert!(accepted(Accept::LocatedAtLeast(754), false, "x\nlocated 754 of 758\ny"));
        assert!(!accepted(Accept::LocatedAtLeast(754), true, "located 700 of 758"));
        assert!(accepted(Accept::NoProblems, false, "{\n  \"problem_count\": 0\n}"));
        assert!(!accepted(Accept::NoProblems, true, "\"problem_count\": 3"));
        assert!(accepted(Accept::ExitZero, true, "") && !accepted(Accept::ExitZero, false, ""));
        // a step that runs in the helper process is done only when the helper says so (a program that is not the helper does not)
        let ok = crate::native_step::OK_LINE;
        assert!(accepted(Accept::NativeStepOk, true, &format!("requant: 24 tensors\n{ok}")));
        assert!(!accepted(Accept::NativeStepOk, true, "the window opened") && !accepted(Accept::NativeStepOk, false, ok));
    }

    #[cfg(windows)]
    #[test]
    fn a_job_runs_stamps_and_is_not_repeated() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![step("one", "echo a> {out}", "a.txt"), step("two", "echo b> {out}", "b.txt")], vec!["a.txt", "b.txt"]);
        let p = plan(&lib, &j).unwrap();
        assert_eq!(p.state, "missing");
        assert_eq!(p.needs_bytes, 20);
        let dir = run(&lib, &j, &NoProgress).unwrap();
        assert!(dir.join("a.txt").is_file() && dir.join("b.txt").is_file());
        assert!(!dir.join("steps").exists() && !dir.join(".lock").exists());
        assert!(!j.partial_dir(&lib).unwrap().exists());
        assert_eq!(plan(&lib, &j).unwrap().state, "ready");
        // second run does nothing
        assert_eq!(run(&lib, &j, &NoProgress).unwrap(), dir);
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_step_keeps_the_finished_ones_and_the_next_run_resumes() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let counter = t.path().join("count.txt");
        let first = step("one", &format!("echo x>> {} & echo a> {{out}}", counter.display()), "a.txt");
        let bad = step("two", "echo half> {out} & exit 3", "b.txt");
        let j = job(vec![first.clone(), bad], vec!["a.txt", "b.txt"]);
        let e = run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("step two") && e.contains("failed"), "{e}");
        let partial = j.partial_dir(&lib).unwrap();
        assert!(partial.join("a.txt").is_file(), "finished step kept");
        assert!(!partial.join("b.txt").exists(), "half-written output of the failed step removed");
        assert_eq!(plan(&lib, &j).unwrap().needs_bytes, 10, "only the failed step is left");
        // fix the step and run again: step one is not run a second time
        let good = step("two", "echo b> {out}", "b.txt");
        let j2 = job(vec![first, good], vec!["a.txt", "b.txt"]);
        run(&lib, &j2, &NoProgress).unwrap();
        assert_eq!(std::fs::read_to_string(&counter).unwrap().lines().count(), 1);
    }

    #[cfg(windows)]
    #[test]
    fn cancel_kills_the_process_and_removes_its_output() {
        struct After(AtomicUsize);
        impl Progress for After {
            fn event(&self, _: ProgressEvent) {}
            fn cancelled(&self) -> bool {
                self.0.fetch_add(1, Ordering::SeqCst) > 8
            }
        }
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![step("slow", "echo partial> {out} & ping -n 60 127.0.0.1 > nul", "a.txt")], vec!["a.txt"]);
        let started = Instant::now();
        let e = run(&lib, &j, &After(AtomicUsize::new(0))).unwrap_err();
        assert!(matches!(e, Error::Cancelled), "{e}");
        assert!(started.elapsed() < Duration::from_secs(20));
        assert!(!j.partial_dir(&lib).unwrap().exists(), "nothing to resume, nothing left");
        assert!(!j.final_dir(&lib).unwrap().exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_second_run_in_the_same_folder_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![step("one", "echo a> {out}", "a.txt")], vec!["a.txt"]);
        let partial = j.partial_dir(&lib).unwrap();
        std::fs::create_dir_all(partial.join("steps")).unwrap();
        let held = File::create(partial.join(".lock")).unwrap();
        held.try_lock().unwrap();
        let e = run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("Another conversion"), "{e}");
    }

    #[test]
    fn a_source_with_the_wrong_size_is_refused_before_anything_runs() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let mut j = job(vec![], vec![]);
        j.sources = vec![("weights:shard-1".into(), f, Some(Pinned { name: "m.gguf", size: 5, sha256: "00" }))];
        let e = verify_sources(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("incomplete") && e.contains("3 bytes"), "{e}");
    }

    #[test]
    fn a_source_without_a_published_hash_is_checked_for_existence_only() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let f = t.path().join("other.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let mut j = job(vec![], vec![]);
        j.sources = vec![("weights:shard-1".into(), f.clone(), None)];
        verify_sources(&lib, &j, &NoProgress).unwrap();
        // a file that is gone is still refused, and the role names it
        std::fs::remove_file(&f).unwrap();
        let e = verify_sources(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("other.gguf"), "{e}");
        // an empty file cannot be converted either
        std::fs::write(&f, b"").unwrap();
        let e = verify_sources(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("empty"), "{e}");
    }

    #[test]
    fn verified_sources_are_cached_by_size_and_mtime() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let f = t.path().join("m.gguf");
        std::fs::write(&f, b"abc").unwrap();
        let sha: &'static str = Box::leak(hex::encode(Sha256::digest(b"abc")).into_boxed_str());
        let mut j = job(vec![], vec![]);
        j.sources = vec![("weights:shard-1".into(), f.clone(), Some(Pinned { name: "m.gguf", size: 3, sha256: sha }))];
        verify_sources(&lib, &j, &NoProgress).unwrap();
        assert!(model_digest::cache_path(&lib).is_file());
        // a cached source is not hashed again: a pin whose hash is wrong still passes while size and mtime match...
        let mut j2 = j.clone();
        j2.sources[0].2.as_mut().unwrap().sha256 = "ff";
        assert!(verify_sources(&lib, &j2, &NoProgress).is_err(), "the cache only answers for the pinned hash it recorded");
        // ...and a changed file is hashed again and caught
        std::fs::write(&f, b"abd").unwrap();
        assert!(verify_sources(&lib, &j, &NoProgress).unwrap_err().to_string().contains("damaged"));
    }

    #[cfg(windows)]
    fn ps_step(name: &'static str, ps: &str, out: &'static str, est: u64) -> Step {
        Step {
            name,
            label: format!("step {name}"),
            program: PathBuf::from("powershell.exe"),
            args: vec!["-NoProfile".into(), "-Command".into(), ps.replace("{out}", &format!("{{work}}\\{out}"))],
            env: vec![],
            est_bytes: est,
            outputs: vec![out],
            accept: Accept::ExitZero,
            script: None,
            native: None,
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_conversion_that_does_not_fit_the_disk_budget_is_refused_before_it_starts() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![step("one", "echo a> {out}", "a.txt"), step("two", "echo b> {out}", "b.txt")], vec!["a.txt", "b.txt"]);
        // the two steps estimate 10 bytes each
        let b = Budget::new(t.path(), 15);
        let e = run_with_budget(&lib, &j, &NoProgress, Some(&b)).unwrap_err().to_string();
        assert!(e.contains("Disk budget") && e.contains("Nothing was written"), "{e}");
        assert!(!j.partial_dir(&lib).unwrap().exists(), "no work folder, no program started");
        assert_eq!(b.used().unwrap(), 0);

        // with room, the written bytes are counted
        let ok = Budget::new(t.path(), 1_000_000);
        let dir = run_with_budget(&lib, &j, &NoProgress, Some(&ok)).unwrap();
        assert!(dir.join("a.txt").is_file());
        let used = ok.used().unwrap();
        assert!(used > 0 && used < 1000, "{used}");
    }

    #[cfg(windows)]
    #[test]
    fn a_step_that_writes_more_than_it_estimated_is_stopped_and_its_output_deleted() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        // estimates 10 bytes, writes 3 MB, then would linger for a minute
        let liar = ps_step("liar", "[IO.File]::WriteAllBytes('{out}', (New-Object byte[] 3000000)); Start-Sleep 60", "pack.bin", 10);
        let j = job(vec![liar], vec!["pack.bin"]);
        let b = Budget::new(t.path(), 1_000_000);
        let started = Instant::now();
        let e = run_with_budget(&lib, &j, &NoProgress, Some(&b)).unwrap_err().to_string();
        assert!(e.contains("exceeded while writing"), "{e}");
        assert!(started.elapsed() < Duration::from_secs(30), "the program must be ended, not waited for");
        assert!(!j.partial_dir(&lib).unwrap().exists(), "nothing worth resuming is left");
        assert!(!j.final_dir(&lib).unwrap().exists());
        assert_eq!(b.used().unwrap(), 0, "the deleted bytes are given back");
    }
}
