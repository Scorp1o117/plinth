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
//! * [`WriteLimits`] hold the run to what the user approved, whatever the sizes the steps estimated: while a step runs (a
//!   program, or a step of our own that reports its writes) and before each step, the whole work folder is measured, temporary
//!   files and the finished steps of earlier runs included, against the approved cap and the free space of the drive against a
//!   reserve. A run past either is stopped cleanly: the program is ended, the step's files are deleted, finished steps stay, and
//!   a coded error says how much was written and what the cap was. The next plan asks for more than a step had written when it
//!   was stopped at its cap. The budget above stays as an extra, global ceiling.
//!
//!   **How closely a limit is watched.** A program of another process (the Python converters) cannot be asked before each write,
//!   so it is polled: the work folder is measured every [`POLL_INTERVAL`] (250 ms, the loop sleeps 100 ms between looks), so
//!   such a program can go past the cap or into the reserve by what it writes between two looks (at 1 GB/s that is up to about
//!   0.35 GB) before it is stopped. A step of Plinth's own reports each write ([`NativeCtx::wrote`]) and is held to the cap
//!   at every report, and to the reserve at every look. Whatever happened between two looks is caught when the step ends: the
//!   cap and the reserve are checked again at the end of each step (a step that crossed either is not counted as done and its
//!   files are removed), and once more right before the folder is stamped, so a result that went past a limit is never stamped,
//!   even by a last step that was finished before the next look. A drive whose free space cannot be read is a refusal
//!   (`convert_free_space_unreadable`): the reserve cannot be promised without knowing it.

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
/// What a conversion's folder holds beyond the sizes of its steps' outputs: the step scripts, the done markers, the lock file.
/// A caller that approved `n` bytes of output hands `n + CAP_SLACK` to [`WriteLimits::capped`].
pub const CAP_SLACK: u64 = 128 << 20;
const WORK_TOKEN: &str = "{work}";
/// How often the work folder is measured while a step runs (the limits of a program of another process are polled, see the module doc).
pub const POLL_INTERVAL: Duration = Duration::from_millis(250);

type FreeProbe = std::sync::Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

/// What a conversion may write, enforced by the executor while the steps run (not only checked once before they start).
///
/// * `cap`: the most the work folder may hold, in bytes. It counts everything in the folder, the temporary files a tool leaves
///   next to its output and the files of steps that finished in an earlier run, so an interrupted run that is started again
///   does not get a fresh allowance. `None` holds the run to no approved amount.
/// * `reserve`: the free space that must remain on the drive. A run that would take the drive below it is stopped.
///
/// A stop is clean: the program is ended, the files of the step that was running are deleted, the steps that finished stay for
/// the next run, and the error says how much was written (`convert_write_cap_reached`, `convert_space_reserve_reached`).
/// `PLINTH_MAX_NEW_BYTES` ([`Budget`]) is a separate, global budget on top of these.
#[derive(Clone)]
pub struct WriteLimits {
    pub cap: Option<u64>,
    pub reserve: u64,
    free: Option<FreeProbe>,
}

impl Default for WriteLimits {
    fn default() -> Self {
        WriteLimits { cap: None, reserve: SPACE_MARGIN, free: None }
    }
}

impl std::fmt::Debug for WriteLimits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriteLimits").field("cap", &self.cap).field("reserve", &self.reserve).finish()
    }
}

impl WriteLimits {
    /// A cap on the work folder, with the default reserve.
    pub fn capped(cap: u64) -> Self {
        WriteLimits { cap: Some(cap), ..Default::default() }
    }

    pub fn with_cap(mut self, cap: Option<u64>) -> Self {
        self.cap = cap;
        self
    }

    pub fn with_reserve(mut self, reserve: u64) -> Self {
        self.reserve = reserve;
        self
    }

    /// Reads the free space of a drive through `probe` instead of the file system (a test that must not depend on the disk).
    pub fn with_free_space(mut self, probe: impl Fn(&Path) -> Option<u64> + Send + Sync + 'static) -> Self {
        self.free = Some(std::sync::Arc::new(probe));
        self
    }

    fn free_space(&self, dir: &Path) -> Option<u64> {
        match &self.free {
            Some(f) => f(dir),
            None => fs4::available_space(dir).ok(),
        }
    }

    /// `Err` when the folder already holds more than the cap or the drive is below the reserve. `held` is what the folder holds.
    /// A drive whose free space cannot be read is an error too: the reserve cannot be promised without it.
    fn check(&self, work: &Path, held: u64) -> Result<()> {
        self.check_cap(held)?;
        let free = self.free_space(work).ok_or_else(|| free_space_unreadable(work))?;
        if free < self.reserve {
            return Err(space_reserve_reached(held, free, self.reserve));
        }
        Ok(())
    }

    fn check_cap(&self, held: u64) -> Result<()> {
        match self.cap {
            Some(cap) if held > cap => Err(write_cap_reached(held, cap)),
            _ => Ok(()),
        }
    }
}

fn write_cap_reached(written: u64, cap: u64) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("written".into(), written.into());
    params.insert("cap".into(), cap.into());
    Error::refused(
        plinth_core::msg::Code::ConvertWriteCapReached,
        format!(
            "The conversion had written {:.2} GB, over the {:.2} GB that was approved. The step that was running was stopped and its files were removed; the steps that had finished are kept, so approving a new amount continues where it stopped.",
            written as f64 / 1e9,
            cap as f64 / 1e9
        ),
        params,
    )
}

/// The drive's free space cannot be read: the reserve cannot be kept by a run that does not know it.
fn free_space_unreadable(dir: &Path) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("dir".into(), dir.display().to_string().into());
    Error::refused(
        plinth_core::msg::Code::ConvertFreeSpaceUnreadable,
        format!("Plinth could not read the free space of the drive of {}, so it cannot guarantee the space it keeps free and does not convert without that guarantee.", dir.display()),
        params,
    )
}

fn space_reserve_reached(written: u64, free: u64, reserve: u64) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("written".into(), written.into());
    params.insert("free".into(), free.into());
    params.insert("reserve".into(), reserve.into());
    Error::refused(
        plinth_core::msg::Code::ConvertSpaceReserveReached,
        format!(
            "The conversion had written {:.2} GB and the drive was down to {:.2} GB free, less than the {:.2} GB Plinth keeps free. The step that was running was stopped and its files were removed; the steps that had finished are kept.",
            written as f64 / 1e9,
            free as f64 / 1e9,
            reserve as f64 / 1e9
        ),
        params,
    )
}

/// When a step counts as successful.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Accept {
    /// The process exits with code 0.
    ExitZero,
    /// The report of the pack verifier (`convert.py --verify`) says the pack matches the model's own GGUF: see
    /// [`pack_report_accepted`]. The expected tensors come from the verifier's own count of the tensors of that file, not from a
    /// fixed number. `min_located` is an extra floor that only the verified file set has (754 for it, 0 for any other file);
    /// `split_tensors` is how many of the file's tensors are stored fused (the four split families, checked byte by byte by the
    /// split check), the most the verifier may report as nowhere in the pack.
    PackReport { min_located: u32, split_tensors: u32 },
    /// The output holds `"problem_count": 0`.
    NoProblems,
    /// The output of the split check (`verify_split.py`) is accepted by [`split_report_accepted`]: it read all `parts` of the
    /// source model, checked every split tensor it lists as `ok`, and reconciled that list with the pack verifier's report.
    SplitChecked { parts: u32 },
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
    limits: &'a WriteLimits,
    /// What the work folder held at the last look, and what was reported written since.
    held: std::sync::Mutex<Held>,
}

struct Held {
    base: u64,
    added: u64,
    looked: Instant,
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
    /// Counts bytes just written against the disk budget and the write limits; an error means the budget is spent or a limit
    /// is reached and the step has to stop. The folder is measured again every quarter of a second, so the temporary files of
    /// the step count, and in between the bytes reported here are added to the last measure.
    pub fn wrote(&self, n: u64) -> Result<()> {
        if let Some(t) = self.tally {
            // What this step wrote into its folder is charged to that folder, so a cleanup of the folder can give the charged
            // bytes back (and never a byte it did not charge). The charge is recorded even when the first call reports an overrun:
            // those bytes are in the ledger already, and the refund of a step that deletes its output takes back only what its
            // record names.
            let over = t.wrote(n).err();
            t.charge_path(self.work, n).map_err(Error::from)?;
            if let Some(e) = over {
                return Err(e.into());
            }
        }
        let mut h = self.held.lock().unwrap_or_else(|p| p.into_inner());
        if h.looked.elapsed() >= POLL_INTERVAL {
            h.base = dir_bytes(self.work);
            h.added = 0;
            h.looked = Instant::now();
            return self.limits.check(self.work, h.base);
        }
        h.added = h.added.saturating_add(n);
        let held = h.base.saturating_add(h.added);
        self.limits.check_cap(held)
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
    /// Whether the steps' `est_bytes` are exact sizes. Only the verified file set has them; for any other file they are
    /// conservative estimates worked out from its own tensors (see [`crate::write_estimate`]) and the plan says so.
    pub write_exact: bool,
    /// The rule the job's checking steps (`PackReport`, `NoProblems`, `SplitChecked`) are accepted by, when it has one. A step marker
    /// and a stamp record it; a marker or a stamp without it, or with another one, was made under other checks: its checking steps
    /// run again (the steps in [`VerifyRule::body`] are kept) and the stamp gets the current rule only when they pass.
    pub verify: Option<VerifyRule>,
}

/// The version of the checks a conversion is accepted by (see [`Job::verify`]).
#[derive(Debug, Clone)]
pub struct VerifyRule {
    /// Names the checks in force: a version number, and the code of the checker when that is part of the rule.
    pub id: String,
    /// The steps that made the files (not the checks): kept, not run again, when a folder made under an older rule is checked again.
    pub body: Vec<&'static str>,
}

/// The key of a stamp's `rules` that holds [`VerifyRule::id`].
pub const VERIFY_RULE_KEY: &str = "verify_rule";

/// The verify rule a finished folder was stamped with.
pub fn stamped_verify_rule(dir: &Path) -> Option<String> {
    fingerprint::read_stamp(dir)?.rules.get(VERIFY_RULE_KEY).cloned()
}

fn is_checking(a: &Accept) -> bool {
    matches!(a, Accept::PackReport { .. } | Accept::NoProblems | Accept::SplitChecked { .. })
}

impl Job {
    /// Whether `step` finished in `partial` under the rule in force: its marker exists, and a checking step's marker names the
    /// current rule (a marker an older version wrote does not), and the pack verifier's printed report, which the split check
    /// reads, is there.
    fn step_done(&self, partial: &Path, step: &Step) -> bool {
        let m = marker(partial, step.name);
        if !m.is_file() {
            return false;
        }
        let Some(rule) = &self.verify else { return true };
        if !is_checking(&step.accept) {
            return true;
        }
        let text = std::fs::read_to_string(&m).unwrap_or_default();
        text.lines().any(|l| l == format!("verify-rule={}", rule.id)) && (!matches!(step.accept, Accept::PackReport { .. }) || output_of(partial, step.name).is_file())
    }

    /// A finished folder whose stamp was written under another rule (or none): the checks have to run again over it.
    pub fn needs_verification(&self, final_dir: &Path) -> bool {
        self.verify.as_ref().is_some_and(|r| stamped_verify_rule(final_dir).as_deref() != Some(r.id.as_str()))
    }

    /// What the steps outside the kept body would write, for a folder that is checked again.
    fn todo_after_reopen(&self) -> u64 {
        let body = self.verify.as_ref().map(|r| r.body.clone()).unwrap_or_default();
        self.steps.iter().filter(|s| !body.contains(&s.name)).map(|s| s.est_bytes).sum()
    }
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

    /// The bytes the steps that are not finished in `partial` still have to write: their estimates, raised for a step that an
    /// earlier run stopped at its cap after it had already written more than its estimate.
    fn todo_bytes(&self, partial: &Path) -> u64 {
        self.steps.iter().filter(|s| !self.step_done(partial, s)).map(|s| est_now(partial, s)).sum()
    }
}

fn marker(partial: &Path, step: &str) -> PathBuf {
    partial.join("steps").join(format!("{step}.done"))
}

/// Where a step that ran a program leaves what the program printed (the last [`REPORT_KEEP_BYTES`] of it).
pub fn output_of(partial: &Path, step: &str) -> PathBuf {
    partial.join("steps").join(format!("{step}.out"))
}

const REPORT_KEEP_BYTES: usize = 1 << 20;

/// Where a step that was stopped at the write cap leaves how much it had written by then.
fn reached(partial: &Path, step: &str) -> PathBuf {
    partial.join("steps").join(format!("{step}.reached"))
}

/// A step's estimate for the next run: when an earlier run stopped it at the cap after `r` bytes, it needs more than `r`.
fn est_now(partial: &Path, s: &Step) -> u64 {
    let r = std::fs::read_to_string(reached(partial, s.name)).ok().and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(0);
    s.est_bytes.max(r.saturating_add(r / 4))
}

/// Steps already finished in the partial folder.
fn steps_done(partial: &Path, job: &Job) -> Vec<&'static str> {
    job.steps.iter().filter(|s| job.step_done(partial, s)).map(|s| s.name).collect()
}

/// What the job would do now. Changes nothing.
pub fn plan(lib: &Library, job: &Job) -> Result<DerivedPlan> {
    let fp = job.inputs.fingerprint().map_err(|e| Error::Unsupported(e.to_string()))?;
    let (dir, st) = derived::lookup(lib, job.engine, job.kind, &job.inputs)?;
    let partial = job.partial_dir(lib)?;
    // a finished folder stamped under another verify rule keeps its files and runs the checks again: it is planned like a folder
    // whose body is done
    let reopen = matches!(st, Status::Fresh { .. }) && job.needs_verification(&dir);
    let done: Vec<&'static str> = if reopen { job.verify.as_ref().map(|r| r.body.clone()).unwrap_or_default() } else { steps_done(&partial, job) };
    let (state, needs) = match &st {
        Status::Fresh { .. } if reopen => ("missing", job.todo_after_reopen()),
        Status::Fresh { .. } => ("ready", 0),
        Status::Stale { .. } => ("stale", 0),
        Status::Missing => ("missing", job.todo_bytes(&partial)),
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
        if reopen {
            let was = stamped_verify_rule(&dir).map_or("no rule recorded".to_string(), |r| format!("rule {r}"));
            steps.insert(0, format!("The files in {} were checked under an older rule ({was}). They are kept, and the checks run again under the current one ({}); nothing is converted again.", dir.display(), job.verify.as_ref().map_or("", |r| r.id.as_str())));
        }
    }
    let probe = dir.parent().unwrap_or(lib.root());
    // the drive of the folder the files would go to, asked at the nearest folder that exists: a plan creates nothing
    let free = probe.ancestors().find(|p| p.is_dir()).and_then(|p| fs4::available_space(p).ok());
    let written = if reopen { dir_bytes(&dir) } else if state == "missing" && partial.is_dir() { dir_bytes(&partial) } else { 0 };
    Ok(DerivedPlan { dir, fingerprint: fp, state: state.into(), needs_bytes: needs, write_exact: job.write_exact, written_bytes: written, free_bytes: free, conversion_steps: steps })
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

/// The fused tensor families that `verify_split.py` checks byte by byte against the halves the pack stores.
pub const SPLIT_FAMILIES: [&str; 4] = ["attn_qkv_gate", "ssm_beta_alpha", "hc_attn_down_inject", "hc_ffn_down_inject"];

/// The first whole number after `key` in `line`.
fn number_after(line: &str, key: &str) -> Option<u64> {
    let rest = line.split(key).nth(1)?;
    rest.trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// The whole number right before the word that starts with `word` in `line` (`"0 differ,"` gives 0 for `differ`).
fn number_before(line: &str, word: &str) -> Option<u64> {
    let tokens: Vec<&str> = line.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).collect();
    let at = tokens.iter().position(|t| t.starts_with(word))?;
    tokens.get(at.checked_sub(1)?)?.parse().ok()
}

/// Whether the report of `convert.py --verify` (its printed lines) shows a pack that matches the model's own GGUF.
///
/// The verifier reads the GGUF itself and prints how many source tensors it found (`source: S tensors ...`) and how many it
/// located in the pack (`located L`), so the tensors this model is expected to have are the verifier's own `S`, not a fixed number
/// from the reference model. The pack is accepted when
///
/// * every one of the `S` tensors is located, apart from `N` that the verifier reports as nowhere in the pack and that are all
///   split families (stored as halves of one source tensor; `verify_split.py` checks those), at most `split_tensors` of them:
///   `L + N == S`;
/// * it checked every located tensor's bytes and none differ (`tensors: X checked, 0 differ`);
/// * every other failure line is absent: a section whose checksum differs, a tensor stored twice, a type, shape or size that
///   disagrees, a missing tokenizer or metadata section. The closing line `verify: ...` counts the same failures;
/// * `L` reaches `min_located`, a floor that only the verified file set has.
///
/// The exit code does not decide: the verifier exits non-zero for the split families alone. A damaged pack fails one of the
/// points above.
pub fn pack_report_accepted(text: &str, min_located: u32, split_tensors: u32) -> bool {
    let (mut source, mut located, mut checked, mut differ, mut closing): (Option<u64>, Option<u64>, Option<u64>, Option<u64>, Option<String>) = (None, None, None, None, None);
    let mut fails: Vec<&str> = Vec::new();
    for raw in text.lines() {
        let l = raw.trim();
        if let Some(f) = l.strip_prefix("FAIL ") {
            fails.push(f.trim());
        } else if l.contains("sha256 MISMATCH") {
            return false;
        } else if l.starts_with("source:") && l.contains("located") {
            source = number_after(l, "source:");
            located = number_after(l, "located");
        } else if l.starts_with("tensors:") && l.contains("differ") {
            checked = number_before(l, "checked");
            differ = number_before(l, "differ");
        } else if let Some(c) = l.strip_prefix("verify:") {
            closing = Some(c.trim().to_string());
        }
    }
    let (Some(s), Some(loc), Some(checked), Some(differ), Some(closing)) = (source, located, checked, differ, closing) else { return false };
    let mut nowhere = 0u64;
    for f in &fails {
        let Some(rest) = f.split_once(" source tensors are nowhere in the pack:") else { return false };
        let (Ok(n), true) = (rest.0.trim().parse::<u64>(), nowhere == 0) else { return false };
        // the names the verifier lists (it lists the first few) must be split families
        for name in rest.1.split('\'').skip(1).step_by(2) {
            let family = name.strip_prefix("blk.").and_then(|r| r.split_once('.')).map(|(_, r)| r.trim_end_matches(".weight"));
            if !family.is_some_and(|fam| SPLIT_FAMILIES.contains(&fam)) {
                return false;
            }
        }
        nowhere = n;
    }
    // the closing line counts every failure line: "OK", or "<n> problems in <t> s"
    let counted = if closing.starts_with("OK") { Some(0) } else { closing.split_whitespace().next().and_then(|w| w.parse::<u64>().ok()) };
    counted == Some(fails.len() as u64)
        && nowhere <= u64::from(split_tensors)
        && loc.checked_add(nowhere) == Some(s)
        && differ == 0
        && checked == loc
        && loc >= u64::from(min_located)
        && s > 0
}

/// Whether the printed report of the split check (`verify_split.py`, JSON) shows that every split tensor of the model was proved.
///
/// Accepted only when the script read all `parts` of the source model, found no problem, lists every tensor it checked with the
/// outcome `ok`, and its own reconciliation with the pack verifier's report holds: every tensor the pack does not hold by its own
/// name (`nowhere.derived`) is among the tensors checked and good, the verifier's count of tensors it could not find is 0 or
/// exactly that list, and the names the verifier printed are in it. Anything missing from the report (a key, a list, a count that
/// does not add up) is not enough information, so it is not accepted.
pub fn split_report_accepted(text: &str, parts: u32) -> bool {
    use serde_json::Value;
    let (Some(a), Some(b)) = (text.find('{'), text.rfind('}')) else { return false };
    let Ok(v) = serde_json::from_str::<Value>(&text[a..=b]) else { return false };
    let num = |k: &str| v.get(k).and_then(Value::as_u64);
    let (Some(problems), Some(checked_count), Some(read_parts)) = (num("problem_count"), num("checked_count"), num("parts")) else { return false };
    if problems != 0 || read_parts != u64::from(parts) || parts == 0 || v.get("reconciled") != Some(&Value::Bool(true)) {
        return false;
    }
    let Some(checked) = v.get("checked").and_then(Value::as_array) else { return false };
    if checked.len() as u64 != checked_count {
        return false;
    }
    let mut good = std::collections::BTreeSet::new();
    for e in checked {
        let (Some(name), Some("ok")) = (e.get("tensor").and_then(Value::as_str), e.get("outcome").and_then(Value::as_str)) else { return false };
        good.insert(name);
    }
    let Some(nowhere) = v.get("nowhere") else { return false };
    let names = |k: &str| nowhere.get(k).and_then(Value::as_array).map(|a| a.iter().map(|n| n.as_str()).collect::<Option<Vec<&str>>>());
    let (Some(Some(derived)), Some(Some(listed)), Some(reported)) = (names("derived"), names("verifier_listed"), nowhere.get("verifier_count").and_then(Value::as_u64)) else { return false };
    derived.iter().all(|n| good.contains(n)) && listed.iter().all(|n| derived.contains(n)) && (reported == 0 || reported == derived.len() as u64)
}

fn accepted(rule: Accept, success: bool, text: &str) -> bool {
    match rule {
        Accept::ExitZero => success,
        Accept::PackReport { min_located, split_tensors } => pack_report_accepted(text, min_located, split_tensors),
        Accept::NoProblems => text.contains("\"problem_count\": 0"),
        Accept::SplitChecked { parts } => success && split_report_accepted(text, parts),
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

fn run_step(job: &Job, step: &Step, work: &Path, index: usize, base_done: u64, sink: &dyn Progress, budget: Option<&Budget>, write_limits: &WriteLimits) -> Result<()> {
    let task = format!("convert {} ({}/{})", job.engine.as_str(), index + 1, job.steps.len());
    // The step asks for its estimate before its program starts.
    let tally = match budget {
        Some(b) => Some(b.begin(&format!("convert {}: {}", job.engine.as_str(), step.label), step.est_bytes)?),
        None => None,
    };
    // what the folder holds when the step starts: the finished steps of this and of earlier runs
    let held_at_start = dir_bytes(work);
    let counted_from = held_at_start;
    let mut counted = counted_from;
    let mut last_look = Instant::now();
    // looks in a row that saw free RAM below the floor (see CONVERSION_FREE_RAM_FLOOR)
    let mut low_looks = 0u32;
    // A limit stops the step like a cancel does: its files go, the finished steps stay. A cap stop leaves how much the step had
    // written, so that the next plan asks for more than that.
    let stop_for_limit = |e: &Error, held: u64| {
        remove_outputs(work, step);
        if matches!(e, Error::Refused { code: plinth_core::msg::Code::ConvertWriteCapReached, .. }) {
            let _ = std::fs::write(reached(work, step.name), held.saturating_sub(held_at_start).to_string());
        }
    };
    if let Some((name, text)) = step.script {
        let p = work.join("steps").join(name);
        std::fs::write(&p, text).at(&p)?;
    }
    if let Some(native) = &step.native {
        let ctx = NativeCtx {
            work,
            sink,
            task: task.clone(),
            total: job.total_bytes(),
            tally: tally.as_ref(),
            label: &step.label,
            started: Instant::now(),
            limits: write_limits,
            held: std::sync::Mutex::new(Held { base: held_at_start, added: 0, looked: Instant::now() }),
        };
        return match (native.0)(&ctx) {
            Ok(_) => {
                // the step is finished: what it holds is looked at once more, the cap and the reserve both, before it counts as done
                let now = dir_bytes(work);
                match write_limits.check(work, now) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        stop_for_limit(&e, now);
                        if let Some(t) = &tally {
                            t.refund();
                        }
                        Err(e)
                    }
                }
            }
            Err(e) => {
                let held = dir_bytes(work);
                stop_for_limit(&e, held);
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
            let _ = jobobj.terminate();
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
            let _ = jobobj.terminate();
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
                if last_look.elapsed() >= POLL_INTERVAL {
                    last_look = Instant::now();
                    let now = dir_bytes(work);
                    // the disk budget counts what the program wrote since the last look; the write limits look at what the whole
                    // folder holds, the temporary files of the program and the finished steps of earlier runs included
                    let mut stop: Option<Error> = None;
                    if let Some(free) = free_ram_now() {
                        if free < CONVERSION_FREE_RAM_FLOOR {
                            low_looks += 1;
                            if low_looks >= FREE_RAM_LOW_LOOKS {
                                stop = Some(free_ram_low(free, CONVERSION_FREE_RAM_FLOOR));
                            }
                        } else {
                            low_looks = 0;
                        }
                    }
                    if let Some(t) = &tally {
                        if now > counted {
                            let grew = now - counted;
                            counted = now;
                            if let Err(e) = t.wrote(grew) {
                                stop = Some(e.into());
                            }
                            // recorded even after an overrun, so the refund of a deleted output takes back every byte it counted
                            if let Err(e) = t.charge_path(work, grew) {
                                stop = Some(e.into());
                            }
                        }
                    }
                    if stop.is_none() {
                        if let Err(e) = write_limits.check(work, now) {
                            stop = Some(e);
                        }
                    }
                    if let Some(e) = stop {
                        // over a limit: end the program, delete what it wrote, give the bytes back
                        let _ = jobobj.terminate();
                        let _ = child.kill();
                        let _ = child.wait();
                        std::thread::sleep(Duration::from_millis(150));
                        stop_for_limit(&e, now);
                        if let Some(t) = &tally {
                            t.refund();
                        }
                        return Err(e);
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
    let _ = jobobj.terminate();
    std::thread::sleep(Duration::from_millis(150));
    while let Ok(l) = rx.try_recv() {
        lines.push(l);
    }
    let text = lines.join("\n");
    // what the program printed stays next to the step's marker for the checks that follow (the split check reads the verifier's
    // report from it); the folder of steps is removed with the finished conversion
    {
        let keep: String = if text.len() > REPORT_KEEP_BYTES { text.chars().rev().take(REPORT_KEEP_BYTES).collect::<Vec<_>>().into_iter().rev().collect() } else { text.clone() };
        let _ = std::fs::write(output_of(work, step.name), keep);
    }
    // what the program wrote after the last look
    {
        let now = dir_bytes(work);
        let mut stop: Option<Error> = None;
        if let Some(t) = &tally {
            if now > counted {
                if let Err(e) = t.wrote(now - counted) {
                    stop = Some(e.into());
                }
                // recorded even after an overrun, so the refund of a deleted output takes back every byte it counted
                if let Err(e) = t.charge_path(work, now - counted) {
                    stop = Some(e.into());
                }
            }
        }
        if stop.is_none() {
            // The step is finished, and what it wrote between the last two looks is only known now: the cap and the reserve are both
            // checked, so a step that crossed either between two samples is not counted as done (and so never stamped)
            if let Err(e) = write_limits.check(work, now) {
                stop = Some(e);
            }
        }
        if let Some(e) = stop {
            stop_for_limit(&e, now);
            if let Some(t) = &tally {
                t.refund();
            }
            return Err(e);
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

/// The free RAM a conversion must keep: the rule the proofs used by hand ("free RAM was sampled every 2 s with a stop under
/// 3 GB", `docs/release-readiness.md`), now a stop in the product. It protects what the working-set ceiling cannot: the OS and the
/// other programs need room, and the ceiling only says how much one converter may keep.
pub const CONVERSION_FREE_RAM_FLOOR: u64 = 3 << 30;
/// How many looks in a row (about 3 s) free RAM has to be below the floor before the step ends: a momentary dip is not a reason
/// to throw an hour of work away, a real shortage is.
const FREE_RAM_LOW_LOOKS: u32 = 12;

/// The limits of a conversion program: half the installed RAM as the working-set ceiling (2 GiB at least), 8 GiB of private
/// memory, or what the person set in `settings.json`. See `docs/conversion-memory.md`.
fn conversion_limits() -> MemoryLimits {
    #[cfg(test)]
    if let Some(l) = tests::LIMITS_OVERRIDE.with(|c| c.get()) {
        return l;
    }
    MemoryLimits::with_settings(crate::hardware::total_ram_bytes(), &plinth_runtime::EngineLimits::read())
}

/// Free RAM now, for the stop above. `None` when the system will not say (no stop then: nothing to compare).
fn free_ram_now() -> Option<u64> {
    #[cfg(test)]
    if let Some(v) = tests::FREE_RAM_OVERRIDE.with(|c| c.get()) {
        return v;
    }
    crate::hardware::free_ram_bytes()
}

fn free_ram_low(free: u64, floor: u64) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("available".into(), free.into());
    params.insert("floor".into(), floor.into());
    Error::refused(
        plinth_core::msg::Code::ConvertFreeRamLow,
        format!(
            "The conversion was stopped because only {} MiB of RAM was left free; it keeps {} MiB free so the PC stays usable. Nothing was kept from this step.",
            free >> 20,
            floor >> 20
        ),
        params,
    )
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

/// [`run`] holding the work folder to `cap` bytes (what the user approved, [`CAP_SLACK`] included; `None` for no approved
/// amount) and to the default free-space reserve.
pub fn run_capped(lib: &Library, job: &Job, sink: &dyn Progress, cap: Option<u64>) -> Result<PathBuf> {
    run_with_limits(lib, job, sink, lib.budget()?.as_ref(), &WriteLimits::default().with_cap(cap))
}

/// [`run`] with the disk budget given instead of read from `PLINTH_MAX_NEW_BYTES`.
pub fn run_with_budget(lib: &Library, job: &Job, sink: &dyn Progress, budget: Option<&Budget>) -> Result<PathBuf> {
    run_with_limits(lib, job, sink, budget, &WriteLimits::default())
}

/// [`run_with_budget`] with the write limits given: the executor holds the work folder to `limits.cap` and the drive to
/// `limits.reserve` free while the steps run, before each step and in the middle of one. The global budget stays as an extra
/// ceiling on top.
pub fn run_with_limits(lib: &Library, job: &Job, sink: &dyn Progress, budget: Option<&Budget>, limits: &WriteLimits) -> Result<PathBuf> {
    let (final_dir, st) = derived::lookup(lib, job.engine, job.kind, &job.inputs)?;
    let mut reopen = false;
    match st {
        // finished and checked under the rule in force: used as it is. Finished under another rule: its files are kept and the
        // checks run again (below); the folder is used only when they pass.
        Status::Fresh { .. } if job.needs_verification(&final_dir) => reopen = true,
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
    // what an interrupted earlier run left counts toward the cap, so starting again does not give a fresh allowance
    let partial = job.partial_dir(lib)?;
    if reopen && partial.exists() {
        return Err(Error::Unsupported(format!("{} is finished, and another unfinished conversion folder ({}) is next to it. Remove the one that is not wanted, then run again.", final_dir.display(), partial.display())));
    }
    let existing = if reopen { dir_bytes(&final_dir) } else if partial.is_dir() { dir_bytes(&partial) } else { 0 };
    let todo = if reopen { job.todo_after_reopen() } else { job.todo_bytes(&partial) };
    if let Some(cap) = limits.cap {
        if existing > cap || (job.write_exact && existing.saturating_add(todo) > cap) {
            // the sizes are exact, or the folder is full already: refused before a program starts or a file is hashed
            return Err(write_cap_reached(existing.saturating_add(if job.write_exact { todo } else { 0 }), cap));
        }
    }
    if let Some(b) = budget {
        // refused before even the source files are hashed
        b.check(&format!("convert {}", job.engine.as_str()), todo)?;
    }
    verify_sources(lib, job, sink)?;

    let parent = partial.parent().unwrap_or(lib.root()).to_path_buf();
    std::fs::create_dir_all(&parent).at(&parent)?;
    let free = limits.free_space(&parent).ok_or_else(|| free_space_unreadable(&parent))?;
    if free < todo + limits.reserve {
        return Err(Error::Unsupported(format!(
            "Not enough free space to convert: {:.1} GB needed ({:.1} GB for the converted files and {:.1} GB left free), {:.1} GB free on the drive of {}. Nothing was written.",
            (todo + limits.reserve) as f64 / 1e9,
            todo as f64 / 1e9,
            limits.reserve as f64 / 1e9,
            free as f64 / 1e9,
            parent.display()
        )));
    }

    if reopen {
        reopen_as_partial(job, &final_dir, &partial)?;
        // the charge record follows the folder back to the name it is worked on under
        if let Some(b) = budget {
            let _ = b.rename_charged(&final_dir, &partial);
        }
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
            if job.step_done(&partial, step) {
                base += step.est_bytes;
                continue;
            }
            // The inputs are checked again right before the step that reads them: a file replaced since the plan, or since the
            // step before, is never read.
            verify_sources(lib, job, sink)?;
            // the limits are looked at before every step, so a run that was stopped and is started again does not begin a step
            // it cannot finish within them
            limits.check(&partial, dir_bytes(&partial))?;
            // whatever an interrupted earlier run left of this step
            remove_outputs(&partial, step);
            sink.event(ProgressEvent { task: format!("convert {}", job.engine.as_str()), done_bytes: base, total_bytes: Some(job.total_bytes()), message: Some(format!("starting: {}", step.label)) });
            run_step(job, step, &partial, i, base, sink, budget, limits)?;
            // a checking step's marker names the rule it passed under
            let mark = match &job.verify {
                Some(r) if is_checking(&step.accept) => format!("done\nverify-rule={}\n", r.id),
                _ => "done".to_string(),
            };
            std::fs::write(marker(&partial, step.name), mark).at(marker(&partial, step.name))?;
            let _ = std::fs::remove_file(reached(&partial, step.name));
            base += step.est_bytes;
        }
        for r in &job.required {
            if !partial.join(r).is_file() {
                return Err(Error::Unsupported(format!("The conversion finished but {r} is missing, so the result is not used.")));
            }
        }
        // the stamp names the content the files were made from: it is written only if that is still the content on disk
        verify_sources(lib, job, sink)?;
        // and only if the folder is still within what was approved and the drive still has what Plinth keeps free: the last
        // look before the files become the result
        limits.check(&partial, dir_bytes(&partial))?;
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
            // the charge record follows the folder to its final name, in one ledger write: a cleanup of the finished folder can
            // give its bytes back, and the ledger keeps no record on the `.partial` path that is gone. A ledger that cannot be
            // written leaves the record behind, which the cleanup reports as a dead record instead of refunding it.
            if let Some(b) = budget {
                let _ = b.rename_charged(&partial, &final_dir);
            }
            let rules = job.verify.as_ref().map(|r| std::collections::BTreeMap::from([(VERIFY_RULE_KEY.to_string(), r.id.clone())])).unwrap_or_default();
            fingerprint::write_stamp_with(&final_dir, &job.inputs, &files, rules).map_err(|e| Error::Unsupported(format!("could not write the stamp: {e}")))?;
            Ok(final_dir)
        }
        Err(e) => {
            drop(lock);
            let _ = std::fs::remove_file(&lock_path);
            // nothing worth resuming: leave no empty folder behind (a step stopped at its cap keeps its note, so the next plan
            // asks for more than the step had written)
            if steps_done(&partial, job).is_empty() && !job.steps.iter().any(|s| reached(&partial, s.name).is_file()) {
                let _ = std::fs::remove_dir_all(&partial);
            }
            Err(e)
        }
    }
}

/// A finished folder that is to be checked again becomes the partial folder of the job: its stamp is taken away (it is not a result
/// until the checks pass again) and the steps of the kept body are marked done. Nothing is converted again.
fn reopen_as_partial(job: &Job, final_dir: &Path, partial: &Path) -> Result<()> {
    std::fs::rename(final_dir, partial).at(final_dir)?;
    let stamp = partial.join(fingerprint::STAMP_FILE);
    std::fs::remove_file(&stamp).at(&stamp)?;
    std::fs::create_dir_all(partial.join("steps")).at(partial)?;
    for name in job.verify.as_ref().map(|r| r.body.clone()).unwrap_or_default() {
        std::fs::write(marker(partial, name), b"done").at(marker(partial, name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;

    thread_local! {
        /// Limits a test runs its steps with, on this thread, instead of the ones of the RAM.
        pub(super) static LIMITS_OVERRIDE: std::cell::Cell<Option<MemoryLimits>> = const { std::cell::Cell::new(None) };
        /// A free-RAM reading a test wants the free-RAM stop to see: `Some(None)` is "the system will not say".
        pub(super) static FREE_RAM_OVERRIDE: std::cell::Cell<Option<Option<u64>>> = const { std::cell::Cell::new(None) };
    }
    use plinth_core::fingerprint::SourceInput;
    use sha2::{Digest, Sha256};
    #[cfg(windows)]
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn inputs() -> Inputs {
        Inputs { engine_id: "strata".into(), engine_version: "t 1".into(), format_version: 1, prep_flags: vec!["x".into()], sources: vec![SourceInput::new("weights:a", "ab".repeat(32))] }
    }

    fn cmd_exe() -> PathBuf {
        PathBuf::from("cmd.exe")
    }

    /// The byte estimate never decides whether a preparation is carried out: a Basalt pack checked under an older rule keeps its body,
    /// needs 0 new bytes and still has its checks run again, so its plan has work. `convert::plan` says the same with `missing` and the
    /// steps it lists ([`DerivedPlan::conversion_steps`]).
    #[test]
    fn a_derived_plan_with_no_new_bytes_still_has_work_while_its_checks_are_left() {
        let d = |state: &str, bytes: u64, steps: &[&str]| DerivedPlan {
            dir: PathBuf::from("derived/x"),
            fingerprint: "f".repeat(64),
            state: state.into(),
            needs_bytes: bytes,
            write_exact: true,
            written_bytes: 0,
            free_bytes: None,
            conversion_steps: steps.iter().map(|s| s.to_string()).collect(),
        };
        assert!(!d("ready", 0, &[]).work_left(), "a folder of the rule in force has nothing left");
        assert!(d("missing", 0, &["run the checks again"]).work_left(), "0 new bytes, and its checks are still to do");
        assert!(d("stale", 1, &[]).work_left(), "a folder that no longer matches its inputs is not used");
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
        Job { engine: EngineId::Strata, kind: "gguf", inputs: inputs(), steps, required, sources: vec![], write_exact: false, verify: None }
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
        // ...and a changed file is hashed again and caught (the mtime is moved explicitly: a rewrite
        // inside one filesystem timestamp tick would otherwise still match the cache)
        std::fs::write(&f, b"abd").unwrap();
        let later = std::fs::metadata(&f).unwrap().modified().unwrap() + std::time::Duration::from_secs(2);
        File::options().write(true).open(&f).unwrap().set_modified(later).unwrap();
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

    // ---- the verifier's report of a pack

    /// What `convert.py --verify` prints for a model of `s` source tensors of which `n` are split families it does not find.
    fn verify_output(s: u32, located: u32, nowhere: u32, differ: u32, extra_fail: Option<&str>, closing: &str) -> String {
        let mut o = String::from("pack.basalt: 33 sections, 36880329671 bytes; source 2 GGUFs, 758 tensors\nsections:\n  dense   2097152   809652736  sha256 ok\n");
        if nowhere > 0 {
            o += &format!("  FAIL {nowhere} source tensors are nowhere in the pack: ['blk.0.attn_qkv_gate.weight', 'blk.1.ssm_beta_alpha.weight']\n");
        }
        if let Some(f) = extra_fail {
            o += &format!("  FAIL {f}\n");
        }
        o += &format!("tensors: {located} checked, {differ} differ, 0 copied from --sections-from\n");
        o += &format!("  source: {s} tensors, 21.4 GiB; located {located} (float tensors are in the dense pool and in gguf)\n");
        o += closing;
        o
    }

    #[test]
    fn a_pack_is_accepted_by_the_tensors_its_own_gguf_has_not_by_the_reference_models_754() {
        // the verified model on the v0.7.0 verifier: everything located, "verify: OK"
        let ok = verify_output(758, 758, 0, 0, None, "verify: OK in 76 s\n");
        assert!(pack_report_accepted(&ok, 754, 142));
        // on the v0.6.2 verifier four tensors are reported as nowhere (split families), the exit code is not zero
        let old = verify_output(758, 754, 4, 0, None, "verify: 1 problems in 80 s\n");
        assert!(pack_report_accepted(&old, 754, 142) && accepted(Accept::PackReport { min_located: 754, split_tensors: 142 }, false, &old));
        // a model with a handful of tensors converts fine: 120 tensors, no floor of 754
        let small = verify_output(120, 118, 2, 0, None, "verify: 1 problems in 3 s\n");
        assert!(pack_report_accepted(&small, 0, 2));
        // the floor still holds for the verified set
        assert!(!pack_report_accepted(&small, 754, 2));
        // more nowhere tensors than the file has split families is not the split families
        assert!(!pack_report_accepted(&small, 0, 1));
    }

    #[test]
    fn a_damaged_pack_is_still_refused_whatever_the_tensor_count() {
        let closing_ok = "verify: OK in 3 s\n";
        // bytes that differ from the source
        assert!(!pack_report_accepted(&verify_output(120, 120, 0, 3, Some("blk.3.attn_q.weight: bytes differ from the source"), "verify: 1 problems in 3 s\n"), 0, 0));
        assert!(!pack_report_accepted(&verify_output(120, 120, 0, 1, None, closing_ok), 0, 0), "a differ count alone refuses");
        // a section whose checksum differs
        let mismatch = format!("{}  dense 0 10 sha256 MISMATCH\n", verify_output(120, 120, 0, 0, None, closing_ok));
        assert!(!pack_report_accepted(&mismatch, 0, 0));
        // any other failure line, with or without the split families next to it
        assert!(!pack_report_accepted(&verify_output(120, 120, 0, 0, Some("section dense: checksum differs"), "verify: 1 problems in 3 s\n"), 0, 0));
        assert!(!pack_report_accepted(&verify_output(120, 118, 2, 0, Some("tokenizer/vocab.json has 5 entries, the GGUF 6"), "verify: 2 problems in 3 s\n"), 0, 2));
        // tensors that are missing from the pack and are not split families
        let names = "pack: 3 sections\n  FAIL 2 source tensors are nowhere in the pack: ['blk.0.attn_q.weight', 'blk.1.attn_k.weight']\ntensors: 118 checked, 0 differ, 0 copied from --sections-from\n  source: 120 tensors, 1.0 GiB; located 118 (x)\nverify: 1 problems in 3 s\n";
        assert!(!pack_report_accepted(names, 0, 10));
        // the located and source counts do not add up
        assert!(!pack_report_accepted(&verify_output(120, 117, 2, 0, None, "verify: 1 problems in 3 s\n"), 0, 2));
        // the checked count is not the located count
        assert!(!pack_report_accepted(&verify_output(120, 120, 0, 0, None, closing_ok).replace("120 checked", "100 checked"), 0, 0));
        // the verifier did not finish: no closing line, or no counts at all
        assert!(!pack_report_accepted(&verify_output(120, 120, 0, 0, None, ""), 0, 0));
        assert!(!pack_report_accepted("Traceback (most recent call last):\n  ValueError: boom\n", 0, 0));
        // the closing line counts more failures than the lines show
        assert!(!pack_report_accepted(&verify_output(120, 120, 0, 0, None, "verify: 2 problems in 3 s\n"), 0, 0));
    }

    // ---- the write limits

    use plinth_core::msg::{Code as MsgCode, HasCode};

    fn code_of(e: &Error) -> MsgCode {
        e.coded().code
    }

    /// A step that writes `bytes` to `out` and lingers (so only a limit can end it quickly).
    #[cfg(windows)]
    fn writer(name: &'static str, out: &'static str, bytes: u64, est: u64) -> Step {
        ps_step(name, &format!("[IO.File]::WriteAllBytes('{{out}}', (New-Object byte[] {bytes})); Start-Sleep 60"), out, est)
    }

    /// A step that writes `bytes` to `out` and ends.
    #[cfg(windows)]
    fn quick_writer(name: &'static str, out: &'static str, bytes: u64, est: u64) -> Step {
        ps_step(name, &format!("[IO.File]::WriteAllBytes('{{out}}', (New-Object byte[] {bytes}))"), out, est)
    }

    #[cfg(windows)]
    #[test]
    fn a_step_that_goes_over_the_approved_cap_is_stopped_and_the_error_says_what_was_written_and_the_cap() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        // estimates 10 bytes, writes 3 MB, then lingers; the user approved 1 MB
        let j = job(vec![writer("liar", "pack.bin", 3_000_000, 10)], vec!["pack.bin"]);
        let limits = WriteLimits::capped(1_000_000).with_reserve(0);
        let started = Instant::now();
        let e = run_with_limits(&lib, &j, &NoProgress, None, &limits).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(30), "the program must be ended, not waited for");
        assert_eq!(code_of(&e), MsgCode::ConvertWriteCapReached, "{e}");
        let c = e.coded();
        assert!(c.missing().is_empty());
        assert_eq!(c.params["cap"], 1_000_000u64);
        assert!(c.params["written"].as_u64().unwrap() > 1_000_000, "{:?}", c.params);
        // its output is gone and no stamped folder exists
        let partial = j.partial_dir(&lib).unwrap();
        assert!(!partial.join("pack.bin").exists() && !j.final_dir(&lib).unwrap().exists());
        // the next plan asks for more than the step had written, so a new approval is for a larger amount
        let p = plan(&lib, &j).unwrap();
        assert!(p.needs_bytes >= 1_250_000, "{}", p.needs_bytes);
    }

    #[cfg(windows)]
    #[test]
    fn a_step_that_would_take_the_drive_below_the_free_space_reserve_is_stopped() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![writer("big", "pack.bin", 8_000_000, 10)], vec!["pack.bin"]);
        // a drive of 10 MB: what the folder holds is gone from it; 5 MB must stay free.
        // The fast PowerShell write can land between the monitor's held-size sample and this probe's
        // own dir_bytes sample. Record the first low reading and keep the fake free space high; the
        // writer sleeps 60 s, so the file stays and the next 250 ms poll still sees both the bytes and
        // the low free space. Only a second consecutive low sample triggers the stop.
        let pending_low = std::sync::atomic::AtomicBool::new(false);
        let limits = WriteLimits::default().with_reserve(5_000_000).with_free_space(move |d| {
            let free = 10_000_000u64.saturating_sub(dir_bytes(d));
            if free >= 5_000_000 {
                pending_low.store(false, std::sync::atomic::Ordering::SeqCst);
                Some(free)
            } else if pending_low.swap(true, std::sync::atomic::Ordering::SeqCst) {
                Some(free)
            } else {
                Some(10_000_000)
            }
        });
        let started = Instant::now();
        let e = run_with_limits(&lib, &j, &NoProgress, None, &limits).unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(30), "the program must be ended, not waited for");
        assert_eq!(code_of(&e), MsgCode::ConvertSpaceReserveReached, "{e}");
        let c = e.coded();
        assert!(c.missing().is_empty());
        assert_eq!(c.params["reserve"], 5_000_000u64);
        assert!(c.params["free"].as_u64().unwrap() < 5_000_000 && c.params["written"].as_u64().unwrap() >= 5_000_000, "{:?}", c.params);
        assert!(!j.partial_dir(&lib).unwrap().join("pack.bin").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_resumed_run_counts_what_the_finished_steps_already_wrote() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let none = WriteLimits::default().with_reserve(0);
        // run 1: step one writes 600 kB and finishes, step two fails: the folder is kept with step one in it
        let failing = ps_step("two", "exit 1", "b.bin", 10);
        let j1 = job(vec![quick_writer("one", "a.bin", 600_000, 10), failing], vec!["a.bin", "b.bin"]);
        assert!(run_with_limits(&lib, &j1, &NoProgress, None, &none).is_err());
        let partial = j1.partial_dir(&lib).unwrap();
        assert!(partial.join("a.bin").is_file() && marker(&partial, "one").is_file());
        // run 2: step two would write 600 kB, less than the 1 MB approved on its own, but the folder holds 600 kB already
        let j2 = job(vec![quick_writer("one", "a.bin", 600_000, 10), writer("two", "b.bin", 600_000, 10)], vec!["a.bin", "b.bin"]);
        let capped = WriteLimits::capped(1_000_000).with_reserve(0);
        let e = run_with_limits(&lib, &j2, &NoProgress, None, &capped).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertWriteCapReached, "{e}");
        assert!(e.coded().params["written"].as_u64().unwrap() > 1_000_000, "{:?}", e.coded().params);
        assert!(partial.join("a.bin").is_file() && marker(&partial, "one").is_file(), "the finished step is kept");
        assert!(!partial.join("b.bin").exists(), "the step that was stopped is removed");
        // a folder that is over the cap before anything starts is refused without starting a program
        let tiny = WriteLimits::capped(100_000).with_reserve(0);
        let e = run_with_limits(&lib, &j2, &NoProgress, None, &tiny).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertWriteCapReached, "{e}");
        assert!(e.coded().params["written"].as_u64().unwrap() >= 600_000);
        assert!(!partial.join("b.bin").exists());
        // run 3: a new, larger approval continues from step two and finishes
        let more = WriteLimits::capped(2_000_000).with_reserve(0);
        let j3 = job(vec![quick_writer("one", "a.bin", 600_000, 10), quick_writer("two", "b.bin", 600_000, 10)], vec!["a.bin", "b.bin"]);
        let dir = run_with_limits(&lib, &j3, &NoProgress, None, &more).unwrap();
        assert!(dir.join("a.bin").is_file() && dir.join("b.bin").is_file());
        assert!(!partial.exists());
    }

    #[test]
    fn a_step_of_our_own_that_reports_its_writes_is_held_to_the_cap_too() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let native = Step {
            name: "native",
            label: "native writer".into(),
            program: PathBuf::new(),
            args: vec![],
            env: vec![],
            est_bytes: 10,
            outputs: vec!["out.bin"],
            accept: Accept::ExitZero,
            script: None,
            native: Some(NativeStep::new(|ctx| {
                // 100 chunks of 100 kB, each reported as it is written
                let mut f = File::create(ctx.work.join("out.bin")).map_err(|e| Error::Unsupported(e.to_string()))?;
                for _ in 0..100 {
                    std::io::Write::write_all(&mut f, &[0u8; 100_000]).map_err(|e| Error::Unsupported(e.to_string()))?;
                    ctx.wrote(100_000)?;
                }
                Ok("done".into())
            })),
        };
        let j = job(vec![native], vec!["out.bin"]);
        let e = run_with_limits(&lib, &j, &NoProgress, None, &WriteLimits::capped(1_000_000).with_reserve(0)).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertWriteCapReached, "{e}");
        let written = e.coded().params["written"].as_u64().unwrap();
        assert!((1_000_000..2_000_000).contains(&written), "it stopped soon after the cap, not at the end: {written}");
        assert!(!j.partial_dir(&lib).unwrap().join("out.bin").exists());
        // without the cap the same step runs to the end
        let dir = run_with_limits(&lib, &j, &NoProgress, None, &WriteLimits::default().with_reserve(0)).unwrap();
        assert_eq!(std::fs::metadata(dir.join("out.bin")).unwrap().len(), 10_000_000);
    }

    #[cfg(windows)]
    #[test]
    fn a_last_step_that_crosses_the_reserve_between_two_looks_is_not_stamped() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        // the step ends within milliseconds, long before the first look of the loop (every 250 ms): nothing but the check at the
        // end of the step can see what it did to the drive
        let j = job(vec![step("only", "echo a> {out}", "a.txt")], vec!["a.txt"]);
        let limits = WriteLimits::default().with_reserve(1000).with_free_space(|d| Some(if d.join("a.txt").is_file() { 10 } else { 1 << 40 }));
        let e = run_with_limits(&lib, &j, &NoProgress, None, &limits).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertSpaceReserveReached, "{e}");
        assert!(!j.final_dir(&lib).unwrap().exists(), "no folder, so no stamp");
        assert!(!j.partial_dir(&lib).unwrap().join("a.txt").exists(), "the files of the step that crossed the reserve are removed");
        assert!(matches!(derived::lookup(&lib, j.engine, j.kind, &j.inputs).unwrap().1, Status::Missing));
    }

    #[cfg(windows)]
    #[test]
    fn a_result_that_crosses_the_reserve_after_its_last_step_is_not_stamped_and_the_finished_step_is_kept() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![step("one", "echo a> {out}", "a.txt")], vec!["a.txt"]);
        // fine while the step runs and right after it; the drive is down once the step is marked done, which is the moment before the stamp
        let limits = WriteLimits::default().with_reserve(1000).with_free_space(|d| Some(if d.join("steps").join("one.done").is_file() { 10 } else { 1 << 40 }));
        let e = run_with_limits(&lib, &j, &NoProgress, None, &limits).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertSpaceReserveReached, "{e}");
        assert!(!j.final_dir(&lib).unwrap().exists(), "not stamped");
        let partial = j.partial_dir(&lib).unwrap();
        assert!(marker(&partial, "one").is_file() && partial.join("a.txt").is_file(), "the finished step is kept for a run that has the space");
        // with the space back, the run stamps without running the step again
        let dir = run_with_limits(&lib, &j, &NoProgress, None, &WriteLimits::default().with_reserve(0)).unwrap();
        assert!(dir.join("a.txt").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_native_step_that_ends_over_the_reserve_without_reporting_it_is_not_counted_as_done() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let native = Step {
            name: "native",
            label: "native writer".into(),
            program: PathBuf::new(),
            args: vec![],
            env: vec![],
            est_bytes: 10,
            outputs: vec!["n.bin"],
            accept: Accept::ExitZero,
            script: None,
            native: Some(NativeStep::new(|ctx| {
                // writes and says nothing: no `wrote` call, so only the check at the end of the step can see it
                std::fs::write(ctx.work.join("n.bin"), [0u8; 10]).map_err(|e| Error::Unsupported(e.to_string()))?;
                Ok("done".into())
            })),
        };
        let j = job(vec![native], vec!["n.bin"]);
        let limits = WriteLimits::default().with_reserve(1000).with_free_space(|d| Some(if d.join("n.bin").is_file() { 10 } else { 1 << 40 }));
        let e = run_with_limits(&lib, &j, &NoProgress, None, &limits).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertSpaceReserveReached, "{e}");
        assert!(!j.final_dir(&lib).unwrap().exists());
        assert!(!j.partial_dir(&lib).unwrap().join("n.bin").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_whose_free_space_cannot_be_read_stops_the_run_with_its_own_code() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![step("one", "echo a> {out}", "a.txt")], vec!["a.txt"]);
        // nothing can be read: refused before anything runs
        let e = run_with_limits(&lib, &j, &NoProgress, None, &WriteLimits::default().with_free_space(|_| None)).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertFreeSpaceUnreadable, "{e}");
        assert!(e.coded().missing().is_empty() && e.coded().params["dir"].as_str().is_some());
        assert!(!j.partial_dir(&lib).unwrap().exists());
        // the drive of the library reads fine at first and not from the work folder: the step does not start
        let limits = WriteLimits::default().with_reserve(0).with_free_space(|d| if d.extension().is_some_and(|x| x == "partial") { None } else { Some(1 << 40) });
        let e = run_with_limits(&lib, &j, &NoProgress, None, &limits).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertFreeSpaceUnreadable, "{e}");
        assert!(!j.partial_dir(&lib).unwrap().join("a.txt").exists(), "the step never ran");
    }

    /// What the split check prints for a model of two parts whose later part holds the split tensors `names`.
    fn split_report(parts: u32, outcomes: &[(&str, &str)], derived: &[&str], verifier_count: u64, listed: &[&str], reconciled: bool, problems: u64) -> String {
        let checked: Vec<_> = outcomes.iter().map(|(n, o)| serde_json::json!({ "tensor": n, "part": 1, "file": "m-2.gguf", "outcome": o, "detail": "" })).collect();
        serde_json::json!({
            "pack": "p.basalt", "parts": parts, "checked_count": checked.len(), "checked": checked,
            "nowhere": { "verifier_count": verifier_count, "verifier_listed": listed, "derived": derived, "report": "verify: OK in 3 s" },
            "reconciled": reconciled, "problem_count": problems, "problems": [], "warning_count": 0,
        })
        .to_string()
    }

    #[test]
    fn the_split_report_is_accepted_only_when_every_tensor_the_pack_check_let_through_was_proved() {
        let a = "blk.0.ssm_beta_alpha.weight";
        let b = "blk.1.attn_qkv_gate.weight";
        // all good, the verifier found nothing missing
        assert!(split_report_accepted(&split_report(2, &[(a, "ok"), (b, "ok")], &[a, b], 0, &[], true, 0), 2));
        // all good, an older verifier reports both as nowhere in the pack and lists them
        assert!(split_report_accepted(&split_report(2, &[(a, "ok"), (b, "ok")], &[a, b], 2, &[a, b], true, 0), 2));
        // noise around the JSON (a warning on the error stream) does not matter
        let noisy = format!("warning: something\n{}\ndone", split_report(2, &[(a, "ok"), (b, "ok")], &[a, b], 0, &[], true, 0));
        assert!(split_report_accepted(&noisy, 2));
        // a tensor the pack lets through as missing that the split check did not prove
        assert!(!split_report_accepted(&split_report(2, &[(a, "ok")], &[a, b], 2, &[a, b], true, 0), 2), "b is in the derived list but not in the checked list");
        assert!(!split_report_accepted(&split_report(2, &[(a, "ok"), (b, "half_missing")], &[a, b], 2, &[a, b], true, 1), 2));
        assert!(!split_report_accepted(&split_report(2, &[(a, "ok"), (b, "bytes_differ")], &[a, b], 0, &[], true, 0), 2), "an outcome that is not ok never passes, whatever else says");
        // a count that is not the list, a listed name that is not in it, a reconciliation that did not hold
        assert!(!split_report_accepted(&split_report(2, &[(a, "ok"), (b, "ok")], &[a, b], 1, &[a], true, 0), 2));
        assert!(!split_report_accepted(&split_report(2, &[(a, "ok"), (b, "ok")], &[a], 0, &["blk.9.ssm_beta_alpha.weight"], true, 0), 2));
        assert!(!split_report_accepted(&split_report(2, &[(a, "ok"), (b, "ok")], &[a, b], 0, &[], false, 0), 2));
        // a run that read fewer parts than the model has, or none; text that is not a report
        assert!(!split_report_accepted(&split_report(1, &[(a, "ok"), (b, "ok")], &[a, b], 0, &[], true, 0), 2));
        assert!(!split_report_accepted(&split_report(2, &[(a, "ok")], &[a], 0, &[], true, 0), 0));
        assert!(!split_report_accepted("verify: OK", 2) && !split_report_accepted("{}", 2) && !split_report_accepted("", 2));
        // a count that does not add up (checked_count says more than the list holds)
        assert!(!split_report_accepted(&split_report(2, &[(a, "ok")], &[a], 0, &[], true, 0).replace("\"checked_count\":1", "\"checked_count\":2"), 2));
    }

    #[test]
    fn exact_sizes_over_the_cap_are_refused_before_anything_runs_and_estimates_are_not() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let mut j = job(vec![step("one", "echo a> {out}", "a.txt"), step("two", "echo b> {out}", "b.txt")], vec!["a.txt", "b.txt"]);
        j.write_exact = true;
        // the steps say 20 bytes; the approved cap is 15
        let e = run_with_limits(&lib, &j, &NoProgress, None, &WriteLimits::capped(15).with_reserve(0)).unwrap_err();
        assert_eq!(code_of(&e), MsgCode::ConvertWriteCapReached, "{e}");
        assert_eq!(e.coded().params["written"], 20u64);
        assert!(!j.partial_dir(&lib).unwrap().exists(), "no folder, no program started");
        // the plan says whether its sizes are exact
        assert!(plan(&lib, &j).unwrap().write_exact);
        j.write_exact = false;
        assert!(!plan(&lib, &j).unwrap().write_exact);
    }

    #[test]
    fn the_global_budget_still_applies_on_top_of_the_write_limits() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path());
        let j = job(vec![step("one", "echo a> {out}", "a.txt"), step("two", "echo b> {out}", "b.txt")], vec!["a.txt", "b.txt"]);
        let b = Budget::new(t.path(), 15);
        let e = run_with_limits(&lib, &j, &NoProgress, Some(&b), &WriteLimits::capped(1 << 30).with_reserve(0)).unwrap_err();
        assert!(e.to_string().contains("Disk budget"), "{e}");
    }
    // ---- the verify rule: an older pack or an older partial folder is checked again, and its files are kept ------------------------

    /// A job of two steps: `convert` (writes `a.bin`, counted in `ran-convert.txt`) and `check` (a checking step that prints
    /// `"problem_count": <result>`, counted in `ran-check.txt`), under the verify rule `rule`.
    #[cfg(windows)]
    fn rule_job(rule: &str, counters: &Path, result: &str) -> Job {
        let convert = step("convert", &format!("echo x>> {} & echo a> {{out}}", counters.join("ran-convert.txt").display()), "a.bin");
        let check = Step {
            name: "check",
            label: "check".into(),
            program: cmd_exe(),
            args: vec!["/C".into(), "{work}\\steps\\check.bat".into()],
            env: vec![("COUNTER".into(), counters.join("ran-check.txt").display().to_string()), ("RESULT".into(), result.into())],
            est_bytes: 5,
            outputs: vec![],
            accept: Accept::NoProblems,
            script: Some(("check.bat", "@echo off\r\necho x>> \"%COUNTER%\"\r\necho \"problem_count\": %RESULT%\r\n")),
            native: None,
        };
        Job { verify: Some(VerifyRule { id: rule.into(), body: vec!["convert"] }), ..job(vec![convert, check], vec!["a.bin"]) }
    }

    #[cfg(windows)]
    fn ran(counters: &Path, what: &str) -> usize {
        std::fs::read_to_string(counters.join(format!("ran-{what}.txt"))).map(|t| t.lines().count()).unwrap_or(0)
    }

    #[cfg(windows)]
    #[test]
    fn a_pack_stamped_under_an_older_rule_is_checked_again_and_its_files_are_kept() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let c = t.path().join("counters");
        std::fs::create_dir_all(&c).unwrap();
        let old = rule_job("r1", &c, "0");
        let dir = run(&lib, &old, &NoProgress).unwrap();
        assert_eq!((ran(&c, "convert"), ran(&c, "check")), (1, 1));
        assert_eq!(stamped_verify_rule(&dir).as_deref(), Some("r1"));
        // the same job under the rule in force now: the stamp is for the same inputs, so the folder is found, and it is not ready
        let new = rule_job("r2", &c, "0");
        let p = plan(&lib, &new).unwrap();
        assert_eq!(p.state, "missing", "a pack checked under an older rule is not used as it is");
        assert_eq!(p.needs_bytes, 5, "only the checking step is left to run: the body is not converted again");
        assert!(p.written_bytes > 0, "the files that are kept count toward the cap");
        assert!(p.conversion_steps[0].contains("older rule") && p.conversion_steps[1].contains("already done"), "{:?}", p.conversion_steps);
        let dir = run(&lib, &new, &NoProgress).unwrap();
        assert_eq!((ran(&c, "convert"), ran(&c, "check")), (1, 2), "the body was reused and the check ran again");
        assert!(dir.join("a.bin").is_file() && !dir.join("steps").exists() && !dir.join(".lock").exists());
        assert_eq!(stamped_verify_rule(&dir).as_deref(), Some("r2"), "after the checks passed the stamp carries the new rule");
        assert_eq!(plan(&lib, &new).unwrap().state, "ready");
        run(&lib, &new, &NoProgress).unwrap();
        assert_eq!((ran(&c, "convert"), ran(&c, "check")), (1, 2), "a pack under the current rule is not checked again");
    }

    /// Eighth review follow-up: a conversion's charge follows the folder through the stamp step's rename, and back when a folder
    /// made under an older check rule is reopened (`….partial`), so the ledger keeps no record on a path that is gone and a
    /// cleanup that deletes the finished folder can give its bytes back.
    #[cfg(windows)]
    #[test]
    fn a_conversions_charge_follows_the_folder_through_the_rename() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let c = t.path().join("counters");
        std::fs::create_dir_all(&c).unwrap();
        let b = Budget::new(lib.root(), 1_000_000);
        let first = rule_job("r1", &c, "0");
        let dir = run_with_budget(&lib, &first, &NoProgress, Some(&b)).unwrap();
        assert!(dir.is_dir());
        let used = b.used().unwrap();
        assert!(used > 0, "the steps charged something");
        assert_eq!(b.dead_records().unwrap().count, 0, "the record moved to the finished folder: {:?}", b.charged_paths().unwrap());
        assert_eq!(b.charged_paths().unwrap().iter().map(|(_, n)| *n).sum::<u64>(), used, "the whole charge is recorded against the folder that exists");
        // an older-rule folder is reopened (final -> .partial), its check runs, and the finish renames it back
        let second = rule_job("r2", &c, "0");
        let dir = run_with_budget(&lib, &second, &NoProgress, Some(&b)).unwrap();
        assert_eq!(stamped_verify_rule(&dir).as_deref(), Some("r2"));
        assert_eq!(b.dead_records().unwrap().count, 0, "the record followed the folder back and forth: {:?}", b.charged_paths().unwrap());
        assert_eq!(b.charged_paths().unwrap().len(), 1, "one record, on the folder that exists");
    }

    #[cfg(windows)]
    #[test]
    fn a_pack_with_no_rule_in_its_stamp_is_checked_and_a_failing_check_rejects_it() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let c = t.path().join("counters");
        std::fs::create_dir_all(&c).unwrap();
        // a pack of a build from before the rule existed: files and a stamp with no rule
        let j = rule_job("r2", &c, "3");
        let dir = j.final_dir(&lib).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.bin"), b"pack").unwrap();
        fingerprint::write_stamp(&dir, &j.inputs, &[PathBuf::from("a.bin")]).unwrap();
        assert!(derived::lookup(&lib, j.engine, j.kind, &j.inputs).unwrap().1.usable(), "the stamp alone says it is fine");
        assert_eq!(stamped_verify_rule(&dir), None);
        // the check says there are problems: the pack is rejected, nothing was converted, and the files stay for the next run
        let e = run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("problem"), "{e}");
        assert_eq!((ran(&c, "convert"), ran(&c, "check")), (0, 1));
        assert!(!derived::lookup(&lib, j.engine, j.kind, &j.inputs).unwrap().1.usable(), "a pack that failed the check has no stamp");
        let partial = j.partial_dir(&lib).unwrap();
        assert!(partial.join("a.bin").is_file(), "the converted body is kept");
        // checked again and passing: stamped under the new rule, still without converting
        let j = rule_job("r2", &c, "0");
        let dir = run(&lib, &j, &NoProgress).unwrap();
        assert_eq!((ran(&c, "convert"), ran(&c, "check")), (0, 2));
        assert_eq!(stamped_verify_rule(&dir).as_deref(), Some("r2"));
        assert!(dir.join("a.bin").is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_partial_folder_of_an_older_rule_runs_its_checks_again_and_keeps_the_body() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let c = t.path().join("counters");
        std::fs::create_dir_all(&c).unwrap();
        let j = rule_job("r2", &c, "0");
        let partial = j.partial_dir(&lib).unwrap();
        let steps = partial.join("steps");
        std::fs::create_dir_all(&steps).unwrap();
        std::fs::write(partial.join("a.bin"), b"pack").unwrap();
        // an interrupted run of an older version: the body is done and so is the check, but the check carries no rule
        std::fs::write(steps.join("convert.done"), b"done").unwrap();
        std::fs::write(steps.join("check.done"), b"done").unwrap();
        assert_eq!(steps_done(&partial, &j), ["convert"], "the old check marker does not count");
        assert_eq!(j.todo_bytes(&partial), 5);
        // a marker of another rule does not count either; one of the rule in force does
        std::fs::write(steps.join("check.done"), b"done\nverify-rule=r1\n").unwrap();
        assert_eq!(steps_done(&partial, &j), ["convert"]);
        let dir = run(&lib, &j, &NoProgress).unwrap();
        assert_eq!((ran(&c, "convert"), ran(&c, "check")), (0, 1), "the body was reused, the check ran");
        assert_eq!(stamped_verify_rule(&dir).as_deref(), Some("r2"));
        // a marker of the current rule is kept: nothing runs again
        let j2 = rule_job("r3", &c, "0");
        let partial = j2.partial_dir(&lib).unwrap();
        std::fs::create_dir_all(partial.join("steps")).unwrap();
        std::fs::write(partial.join("a.bin"), b"pack").unwrap();
        std::fs::write(partial.join("steps").join("convert.done"), b"done").unwrap();
        std::fs::write(partial.join("steps").join("check.done"), b"done\nverify-rule=r3\n").unwrap();
        assert_eq!(steps_done(&partial, &j2), ["convert", "check"]);
    }

    #[test]
    fn a_pack_verifier_marker_counts_only_with_the_printed_report_the_split_check_reads() {
        let t = tempfile::tempdir().unwrap();
        let partial = t.path().join("p");
        let steps = partial.join("steps");
        std::fs::create_dir_all(&steps).unwrap();
        let mut verify = step("verify", "rem", "x");
        verify.accept = Accept::PackReport { min_located: 0, split_tensors: 0 };
        let j = Job { verify: Some(VerifyRule { id: "r2".into(), body: vec![] }), ..job(vec![verify.clone()], vec![]) };
        // an older marker (no rule, no report)
        std::fs::write(steps.join("verify.done"), b"done").unwrap();
        assert!(!j.step_done(&partial, &verify));
        // the rule of today but no report: the split check could not be reconciled with it, so the verifier runs again
        std::fs::write(steps.join("verify.done"), b"done\nverify-rule=r2\n").unwrap();
        assert!(!j.step_done(&partial, &verify));
        std::fs::write(output_of(&partial, "verify"), b"verify: ok").unwrap();
        assert!(j.step_done(&partial, &verify));
        // a job with no rule counts a marker as it always did
        let plain = job(vec![verify.clone()], vec![]);
        std::fs::remove_file(output_of(&partial, "verify")).unwrap();
        std::fs::write(steps.join("verify.done"), b"done").unwrap();
        assert!(plain.step_done(&partial, &verify));
    }
}
