//! The probes: what asking the engine, reading its start-up line and running the control's own code give.
//!
//! Every probe is a plain question with a plain failure: a program that cannot be run, exits non-zero, prints nothing recognisable or does
//! not answer in 30 seconds is "cannot be asked", which is an unknown and never a "no". None of them loads a model, opens a window,
//! uses the network or writes a file. A probe that changes (what it runs, what it accepts) bumps [`super::record::RULES`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use crate::library::{utc_iso, Library};
use crate::types::{EngineId, InstalledBuild};

use super::record::{control_digest, control_of, ControlRecord, FeaturesRecord, Key, ModelRecord, Now, Observation, Record};
use super::{Cap, Evidence, Tri};

/// How long a probe may take before it is stopped and counted as "cannot be asked".
pub const TIMEOUT: Duration = Duration::from_secs(30);

/// How the probes run programs: the time they get. Tests use a shorter one.
#[derive(Debug, Clone)]
pub struct Runner {
    pub timeout: Duration,
}

impl Runner {
    pub fn real() -> Self {
        Self { timeout: TIMEOUT }
    }
}

/// What a finished program printed.
#[derive(Debug)]
struct Ran {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Runs `cmd` (no window, no input) and waits at most `timeout`; both streams are read while it runs, so a chatty program cannot block.
fn run(cmd: &mut Command, timeout: Duration) -> Result<Ran, String> {
    plinth_runtime::dialogs::no_system_error_dialogs();
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("it could not be started ({e})"))?;
    let read = |s: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut s) = s {
                let _ = s.read_to_end(&mut buf);
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = read(child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let err = read(child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>));
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if t0.elapsed() < timeout => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("it did not answer in {} seconds", timeout.as_secs()));
            }
            Err(e) => return Err(format!("it could not be waited for ({e})")),
        }
    };
    Ok(Ran { code: status.code(), stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

// ---- the engine's own answer: `exe --info <model file> --kv` ---------------------------------------------------------------

/// The facts of an engine's `--info FILE --kv` line: the first line that starts with `arch=`, read as space-separated `key=value` words.
/// This is what upstream's `serve/qwen4_kind.py::parse_info` does; `None` when there is no such line.
pub fn parse_info(text: &str) -> Option<(String, BTreeMap<String, String>)> {
    let line = text.lines().find(|l| l.starts_with("arch="))?;
    Some((line.trim_end().to_string(), pairs_of(line)))
}

/// The `key=value` words of a line (a word with no `=` is skipped; the value is everything after the first `=`).
fn pairs_of(line: &str) -> BTreeMap<String, String> {
    line.split_whitespace().filter_map(|w| w.split_once('=')).filter(|(k, _)| !k.is_empty()).map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

/// What the engine said to `--info <model> --kv`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Info {
    Answered { line: String, pairs: BTreeMap<String, String> },
    /// An older engine (it reads `--kv` as the cache type and exits 2), a file it does not read, a failure or a timeout: not a "no".
    CannotBeAsked(String),
}

/// The folders the engine's own libraries are looked for in, ahead of the system's: its own folder and the build's.
fn lib_dirs(build: &InstalledBuild) -> Vec<PathBuf> {
    let mut v = vec![build.bin_dir.clone()];
    if build.root != build.bin_dir {
        v.push(build.root.clone());
    }
    v
}

/// The engine started with `args` from the exe's folder, with the build's library folders first on `PATH`; `Err` is a sentence for "cannot
/// be asked" (it did not start, did not answer in time, or exited non-zero), `Ok` is what a clean exit printed.
fn run_engine(build: &InstalledBuild, args: &[&std::ffi::OsStr], runner: &Runner) -> Result<Ran, String> {
    let mut cmd = Command::new(&build.server_exe);
    cmd.args(args);
    if let Some(dir) = build.server_exe.parent() {
        cmd.current_dir(dir);
    }
    let mut paths = lib_dirs(build);
    paths.extend(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default());
    if let Ok(joined) = std::env::join_paths(paths) {
        cmd.env("PATH", joined);
    }
    let r = run(&mut cmd, runner.timeout)?;
    if r.code != Some(0) {
        let said = r.stderr.lines().chain(r.stdout.lines()).find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(200).collect::<String>();
        return Err(format!("it exited with {}{}", r.code.map_or("no code".to_string(), |c| format!("code {c}")), if said.is_empty() { String::new() } else { format!(": {said}") }));
    }
    Ok(r)
}

/// Runs `exe --info <model> --kv` from the exe's folder, with the build's library folders first on `PATH`.
pub fn ask_engine(build: &InstalledBuild, model: &Path, runner: &Runner) -> Info {
    match run_engine(build, &["--info".as_ref(), model.as_os_str(), "--kv".as_ref()], runner) {
        Err(why) => Info::CannotBeAsked(why),
        Ok(r) => match parse_info(&r.stdout) {
            Some((line, pairs)) => Info::Answered { line, pairs },
            None => Info::CannotBeAsked("it exited 0 and printed no arch= line".into()),
        },
    }
}

/// What the engine said to `--features`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Features {
    Answered { line: String, pairs: BTreeMap<String, String> },
    /// An engine that does not know the switch (`unknown option --features`, exit 2), a failure, a timeout or an answer with no
    /// `features ` line: not a "no".
    CannotBeAsked(String),
}

/// The capabilities a `features` line states, as the keys the engine prints them under.
const FEATURE_CAPS: [(&str, Cap); 4] = [("vision", Cap::NativeVision), ("mtp", Cap::Mtp), ("parallel", Cap::Parallel), ("serve", Cap::Serve)];

/// Runs `exe --features` (no model file, no card) and reads the line that starts with `features ` as space-separated `key=value` words.
pub fn ask_features(build: &InstalledBuild, runner: &Runner) -> Features {
    match run_engine(build, &["--features".as_ref()], runner) {
        Err(why) => Features::CannotBeAsked(why),
        Ok(r) => match parse_startup(r.stdout.lines().chain(r.stderr.lines())).into_iter().find(|f| f.kind == StartupKind::Features) {
            Some(f) => Features::Answered { line: f.line, pairs: f.pairs },
            None => Features::CannotBeAsked("it exited 0 and printed no features line".into()),
        },
    }
}

/// Does `--features` answer `cap`? (The capabilities the engine states about itself, which need no model file and no Python.)
pub fn answered_by_features(cap: Cap) -> bool {
    FEATURE_CAPS.iter().any(|(_, c)| *c == cap)
}

/// What one process has already found out about one exe, so a plan that is computed often does not start the engine each time. The key is
/// the path, size, modification time and available manifest digest. Reinstalls can preserve all three filesystem values. Nothing that
/// depends on a model is cached here, and nothing is written anywhere.
#[derive(Debug, Clone, Default)]
struct Seen {
    features: Option<Features>,
    sha256: Option<String>,
}

type SeenKey = (PathBuf, u64, u64, Option<String>);

fn seen_key(exe: &Path, now: &Now) -> SeenKey {
    (exe.to_owned(), now.exe_size, now.exe_mtime_ns, now.manifest_sha256.clone())
}

fn seen() -> &'static std::sync::Mutex<std::collections::HashMap<SeenKey, Seen>> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<SeenKey, Seen>>> = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// `--features` of `build` for a plan that has no record: asked once per process and build key.
pub fn features_cached(build: &InstalledBuild, now: &Now, runner: &Runner) -> Features {
    cached_features(&build.server_exe, now, || ask_features(build, runner))
}

fn cached_features(exe: &Path, now: &Now, ask: impl FnOnce() -> Features) -> Features {
    let key = seen_key(exe, now);
    if let Some(f) = seen().lock().ok().and_then(|m| m.get(&key).and_then(|s| s.features.clone())) {
        return f;
    }
    let f = ask();
    if let Ok(mut m) = seen().lock() {
        m.entry(key).or_default().features = Some(f.clone());
    }
    f
}

/// The exe's SHA-256 for a plan that has no record: the manifest's, else the file hashed once per process and exe (the table of measured
/// builds is keyed by it, and it is only needed when the engine did not answer for itself).
pub fn sha256_cached(build: &InstalledBuild, now: &Now, notes: &mut Vec<String>) -> String {
    if let Some(s) = &now.manifest_sha256 {
        return s.clone();
    }
    let key = seen_key(&build.server_exe, now);
    if let Some(s) = seen().lock().ok().and_then(|m| m.get(&key).and_then(|s| s.sha256.clone())) {
        return s;
    }
    let s = now.sha256(build, notes);
    if !s.is_empty() {
        if let Ok(mut m) = seen().lock() {
            m.entry(key).or_default().sha256 = Some(s.clone());
        }
    }
    s
}

/// What a `features` answer states: `vision`, `mtp`, `parallel` and `serve` are yes when 1 and no when 0. The line (which also carries
/// the engine's own `version=`) is the evidence text; no version is ever read from it to decide anything. The other words (`loop`,
/// `dflash2`, `version`) are kept raw by the caller.
pub(super) fn features_observations(pairs: &BTreeMap<String, String>, probe: &str, line: &str, at: &str) -> Vec<Observation> {
    FEATURE_CAPS
        .iter()
        .filter_map(|(key, cap)| {
            let state = match pairs.get(*key).map(String::as_str) {
                Some("1") => Tri::Yes,
                Some("0") => Tri::No,
                _ => return None,
            };
            Some(Observation { cap: *cap, state, evidence: Evidence::EngineSaid { probe: probe.to_string(), line: line.to_string() }, at: at.to_string() })
        })
        .collect()
}

/// What an `--info` answer states about the build's capabilities. `images=1` is a yes and `images=0` a no for this model; the other words
/// (`mtp`, `serve`, `batch_slots`, ...) are kept raw in the record and decide nothing yet.
fn info_observations(pairs: &BTreeMap<String, String>, probe: &str, line: &str, at: &str) -> Vec<Observation> {
    let mut out = Vec::new();
    let state = match pairs.get("images").map(String::as_str) {
        Some("1") => Some(Tri::Yes),
        Some("0") => Some(Tri::No),
        _ => None,
    };
    if let Some(state) = state {
        out.push(Observation { cap: Cap::NativeVision, state, evidence: Evidence::EngineSaid { probe: probe.to_string(), line: line.to_string() }, at: at.to_string() });
    }
    out
}

/// Only a Strata build answers `--info <model> --kv`, and only for a native `.strata` pack (the GGUF route's `strata.exe` is not the
/// program that reads pictures through `--vision`).
pub fn can_be_asked_about(engine: EngineId, model: &Path) -> bool {
    engine == EngineId::Strata && model.extension().is_some_and(|e| e.eq_ignore_ascii_case("strata"))
}

/// The id a model's facts are kept under: `sha256:<hex>` when Plinth already knows the file's digest (it never reads a model of many
/// gigabytes for this), else `file:<size>:<mtime_ns>`. The id names the content; [`model_record_matches`] also requires the file name
/// and backend, because the control's answer depends on them.
pub fn model_id(lib: &Library, model: &Path, size: u64, mtime_ns: u64) -> String {
    match crate::model_digest::known(lib, model) {
        Some(d) => format!("sha256:{d}"),
        None => format!("file:{size}:{mtime_ns}"),
    }
}

/// The name under which a model file is read by the engine and the control (the basename, as it is on disk now).
pub(crate) fn model_file_name(model: &Path) -> String {
    model.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Is `m` an answer for this file as it is now, on this build's backend? Content, size and time alone are not enough: the control
/// reads a native pack by its file name, and a backend-aware control asks with the build's backend.
pub(crate) fn model_record_matches(m: &ModelRecord, file: &str, size: u64, mtime_ns: u64, backend: &str) -> bool {
    m.file == file && m.size == size && m.mtime_ns == mtime_ns && m.backend == backend
}

/// Asks the build about `model` unless the record already holds an answer for this file as it is. Returns the model's id and whether the
/// record changed; `None` when the file cannot be read or this engine is not asked about it.
pub fn ask_model(lib: &Library, build: &InstalledBuild, rec: &mut Record, model: &Path, runner: &Runner, notes: &mut Vec<String>) -> Option<(String, bool)> {
    if !can_be_asked_about(build.build.engine, model) {
        return None;
    }
    let meta = match std::fs::metadata(model) {
        Ok(m) => m,
        Err(e) => {
            notes.push(format!("{} cannot be read ({e}), so the engine was not asked about it", model.display()));
            return None;
        }
    };
    let (size, mtime) = (meta.len(), super::record::mtime_ns(&meta));
    let file = model_file_name(model);
    let backend = build.build.backend.as_str();
    let id = model_id(lib, model, size, mtime);
    if rec.models.get(&id).is_some_and(|m| model_record_matches(m, &file, size, mtime, backend)) {
        return Some((id, false));
    }
    let at = utc_iso(SystemTime::now());
    let exe = build.server_exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let probe = format!("{exe} --info <model file> --kv");
    let mut entry = match ask_engine(build, model, runner) {
        Info::Answered { line, pairs } => ModelRecord { file, size, mtime_ns: mtime, backend: backend.to_string(), asked: true, why: None, observations: info_observations(&pairs, &probe, &line, &at), raw: pairs, at },
        Info::CannotBeAsked(why) => ModelRecord { file, size, mtime_ns: mtime, backend: backend.to_string(), asked: false, why: Some(why), observations: Vec::new(), raw: BTreeMap::new(), at },
    };
    // the control's answer about this pack (does it keep `--vision`?) is a fact of the pack and the build together, kept beside the engine's
    if let Some(answer) = native_kept_cached(lib, build, model, size, mtime, runner) {
        match answer {
            Ok(rep) => {
                entry.observations.push(Observation { cap: Cap::NativeVisionKeptByControl, state: rep.state, evidence: rep.evidence.clone(), at: entry.at.clone() });
                if let Some((name, source)) = &rep.family {
                    entry.raw.insert(FAMILY_NAME_KEY.to_string(), name.clone());
                    entry.raw.insert(FAMILY_SOURCE_KEY.to_string(), source.clone());
                }
            }
            Err(why) => notes.push(format!("the control could not be asked about this pack: {why}")),
        }
    }
    rec.models.insert(id.clone(), entry);
    Some((id, true))
}

// ---- the engine's start-up line ---------------------------------------------------------------------------------------------

/// Which kind of line an engine printed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupKind {
    /// Strata's `arch=... images=1 mtp=1 serve=1 batch_slots=...`, the same form `--info <file> --kv` prints, or the 0.1.77 log line
    /// `INFO engine=strata-q4-lite-serve-0 arch=... images=1 loop=0 ...`.
    Info,
    /// Strata's `features vision=1 mtp=1 loop=1 parallel=1 serve=1 ...`, what `--features` prints.
    Features,
    /// Basalt's `weights loaded, ctx=4096 images=off`.
    BasaltWeights,
    /// The native Strata engine when `--vision <file>` names a file it cannot open: `[vision] pictures are off: Failed to open .strata file: ...`
    /// and the model starts text-only. It has no `key=value` words.
    VisionFileMissing,
}

/// The facts one start-up line states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupFacts {
    pub kind: StartupKind,
    /// The line as the engine printed it, without the tag in front.
    pub line: String,
    pub pairs: BTreeMap<String, String>,
}

/// The facts the engine's log lines state: a pure function of the lines. A tag like `[server]` in front of a line and repeated blanks
/// inside it are ignored (Basalt prints `[server] weights  loaded, ctx=4096 images=off`). A line that states nothing is skipped.
pub fn parse_startup<'a>(lines: impl IntoIterator<Item = &'a str>) -> Vec<StartupFacts> {
    let mut out = Vec::new();
    for raw in lines {
        let mut s = raw.trim();
        while s.starts_with('[') {
            match s.find(']') {
                Some(end) => s = s[end + 1..].trim_start(),
                None => break,
            }
        }
        let line = s.split_whitespace().collect::<Vec<_>>().join(" ");
        // the 0.1.77 engine prints its facts as a log line: `INFO engine=strata-q4-lite-serve-0 arch=qwen4exp_q4_lite backend=cuda model=... images=0 ...`
        let log_form = line.starts_with("INFO ") && line.contains(" arch=") && line.contains(" images=");
        let kind = if line.starts_with("arch=") || log_form {
            StartupKind::Info
        } else if line.starts_with("features ") {
            StartupKind::Features
        } else if line.starts_with("weights loaded,") {
            StartupKind::BasaltWeights
        } else if line.starts_with("pictures are off:") && line.contains("Failed to open") {
            StartupKind::VisionFileMissing
        } else {
            continue;
        };
        let mut pairs = pairs_of(&line);
        if log_form {
            // which program printed it and which model it loaded are not facts of the build
            pairs.remove("engine");
            pairs.remove("model");
        }
        if !pairs.is_empty() || kind == StartupKind::VisionFileMissing {
            out.push(StartupFacts { kind, line, pairs });
        }
    }
    out
}

/// What the start-up facts of an engine say about its capabilities. Only a Strata or PolyStrata line decides anything, and only as a yes:
/// a line that says `images=0` tells what that start did (it may not have been given the picture file), not what the engine cannot do, so
/// it is kept raw. A `features` line names what the engine can do: `vision`, `mtp`, `parallel` and `serve` are yes when 1 and no when 0.
/// Basalt's line is kept raw (its capabilities move to this module in a later phase).
pub fn startup_observations(engine: EngineId, facts: &StartupFacts, at: &str) -> Vec<Observation> {
    if !matches!(engine, EngineId::Strata | EngineId::Polystrata) {
        return Vec::new();
    }
    let mut out = Vec::new();
    match facts.kind {
        StartupKind::Info => {
            if facts.pairs.get("images").map(String::as_str) == Some("1") {
                out.push(Observation { cap: Cap::NativeVision, state: Tri::Yes, evidence: Evidence::EngineSaid { probe: "start-up line".into(), line: facts.line.clone() }, at: at.to_string() });
            }
        }
        StartupKind::Features => out.extend(features_observations(&facts.pairs, "start-up line", &facts.line, at)),
        StartupKind::BasaltWeights => {}
        // the engine was given a picture file it could not open and went on without it: that is what it does, whatever else it says
        StartupKind::VisionFileMissing => out.push(Observation {
            cap: Cap::NativeVisionMissingFileDegrades,
            state: Tri::Yes,
            evidence: Evidence::EngineSaid { probe: "start-up line".into(), line: facts.line.clone() },
            at: at.to_string(),
        }),
    }
    out
}

/// Puts what an engine said at start-up into the record: the raw words and the observations, replacing what an earlier start said.
/// Returns whether the record changed.
pub fn apply_startup(rec: &mut Record, engine: EngineId, facts: &[StartupFacts]) -> bool {
    let at = utc_iso(SystemTime::now());
    let mut changed = false;
    for f in facts {
        for (k, v) in &f.pairs {
            if rec.raw.get(k) != Some(v) {
                rec.raw.insert(k.clone(), v.clone());
                changed = true;
            }
        }
        for o in startup_observations(engine, f, &at) {
            rec.observations.retain(|old| !(old.cap == o.cap && matches!(&old.evidence, Evidence::EngineSaid { probe, .. } if probe == "start-up line")));
            rec.observations.push(o);
            changed = true;
        }
    }
    changed
}

// ---- the control's own code ---------------------------------------------------------------------------------------------------

/// The script that asks the control's own code (see its header). Embedded the way `basalt/trunk_adapter.py` is.
pub const CONTROL_SELFTEST_PY: &str = include_str!("control_selftest.py");

const MARKER: &str = "PLINTH_CAPS_SELFTEST=";

/// The files the digest covers when the self-test could not say which it imported.
const CONTROL_ENTRY_FILES: [&str; 2] = ["serve/qwen4_kind.py", "strata_control/qwen4_family.py"];

/// What the self-test said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlReport {
    pub python: String,
    /// The control's `.py` files it imported, relative to the control folder.
    pub imported: Vec<String>,
    pub facts: Vec<(Cap, Tri, Evidence)>,
}

/// Runs [`CONTROL_SELFTEST_PY`] with the build's own Python on the control folder: `python -B -c <script> <control_dir>`, bytecode off, no
/// network (the script refuses socket connections), at most `runner.timeout`. Nothing is written into the control folder.
pub fn control_selftest(python: &Path, control_dir: &Path, runner: &Runner) -> Result<ControlReport, String> {
    let mut cmd = Command::new(python);
    cmd.arg("-B")
        .arg("-c")
        .arg(CONTROL_SELFTEST_PY)
        .arg(control_dir)
        .current_dir(control_dir)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .env_remove("PYTHONPATH");
    let ran = run(&mut cmd, runner.timeout)?;
    parse_selftest(&ran.stdout).ok_or_else(|| {
        let said = ran.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(200).collect::<String>();
        format!("the script gave no answer (exit {}){}", ran.code.map_or("none".to_string(), |c| c.to_string()), if said.is_empty() { String::new() } else { format!(": {said}") })
    })
}

/// Reads the script's answer line.
pub fn parse_selftest(stdout: &str) -> Option<ControlReport> {
    let json = stdout.lines().rev().find_map(|l| l.strip_prefix(MARKER))?;
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut facts = Vec::new();
    for cap in [Cap::GgufVisionNeedsFamilyName, Cap::BareVisionLast, Cap::VisionSectionFatal] {
        let Some(f) = v.get("facts").and_then(|f| f.get(cap.key())) else { continue };
        let state = match f.get("state").and_then(|s| s.as_str()) {
            Some("yes") => Tri::Yes,
            Some("no") => Tri::No,
            _ => Tri::Unknown,
        };
        let text = |k: &str| f.get(k).and_then(|s| s.as_str()).unwrap_or("").to_string();
        facts.push((cap, state, Evidence::ControlSaid { function: text("function"), input: text("input"), output: text("output") }));
    }
    let imported = v.get("imported").and_then(|i| i.as_array()).map(|a| a.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
    Some(ControlReport { python: v.get("python").and_then(|p| p.as_str()).unwrap_or("").to_string(), imported, facts })
}

// ---- the control's answer about one native pack ----------------------------------------------------------------------------

/// The script that asks the control whether it keeps `--vision <file>` for one pack (see its header).
pub const CONTROL_NATIVE_PY: &str = include_str!("control_native.py");

const NATIVE_MARKER: &str = "PLINTH_CAPS_NATIVE=";

/// The words under which a model's record keeps the control's own name for the pack and where that name came from.
pub const FAMILY_NAME_KEY: &str = "control_family_model_name";
pub const FAMILY_SOURCE_KEY: &str = "control_family_source";

/// What the native-route test says: the answer, the control's evidence for it, and the name it found for the pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeReport {
    pub state: Tri,
    pub evidence: Evidence,
    /// The model name the control reads as this pack's build, and where that name came from.
    pub family: Option<(String, String)>,
}

/// Runs [`CONTROL_NATIVE_PY`] with the build's own Python on the control folder for `pack`: `python -B -c <script> <control_dir> <json>`.
/// Nothing is written into the control folder; the script may make (and remove) one scratch folder in the system's temp folder.
pub fn control_native_selftest(build: &InstalledBuild, lib: &Library, pack: &Path, runner: &Runner) -> Result<NativeReport, String> {
    let (python, control_dir) = control_of(build).ok_or_else(|| "this build has no Python and control folder to ask".to_string())?;
    let vision = pack.parent().unwrap_or_else(|| Path::new("")).join(crate::qwen4::NATIVE_VISION.file_name());
    let request = serde_json::json!({
        "pack": pack,
        "vision": vision,
        "exe": build.server_exe,
        "lib_dirs": lib_dirs(build),
        "alias": "plinth-caps-alias",
        "backend": crate::control::control_backend(build.build.backend),
        "candidate": crate::qwen4::native_family_model_name(pack),
        "components": crate::strata::components::view_dir(lib, build),
        "manifest": crate::strata::components::manifest_of(build),
    });
    let mut cmd = Command::new(&python);
    cmd.arg("-B")
        .arg("-c")
        .arg(CONTROL_NATIVE_PY)
        .arg(&control_dir)
        .arg(request.to_string())
        .current_dir(&control_dir)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONUTF8", "1")
        .env_remove("PYTHONPATH");
    let ran = run(&mut cmd, runner.timeout)?;
    parse_native(&ran.stdout).ok_or_else(|| {
        let said = ran.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(200).collect::<String>();
        format!("the script gave no answer (exit {}){}", ran.code.map_or("none".to_string(), |c| c.to_string()), if said.is_empty() { String::new() } else { format!(": {said}") })
    })
}

/// Reads the native-route test's answer line.
pub fn parse_native(stdout: &str) -> Option<NativeReport> {
    let json = stdout.lines().rev().find_map(|l| l.strip_prefix(NATIVE_MARKER))?;
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let state = match v.get("state").and_then(|s| s.as_str()) {
        Some("yes") => Tri::Yes,
        Some("no") => Tri::No,
        _ => Tri::Unknown,
    };
    let text = |k: &str| v.get(k).and_then(|s| s.as_str()).unwrap_or("").to_string();
    let family = v.get("family").filter(|f| f.is_object()).and_then(|f| Some((f.get("name")?.as_str()?.to_string(), f.get("source")?.as_str()?.to_string())));
    Some(NativeReport { state, evidence: Evidence::ControlSaid { function: text("function"), input: text("input"), output: text("output") }, family })
}

fn native_seen() -> &'static std::sync::Mutex<std::collections::HashMap<String, NativeReport>> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, NativeReport>>> = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// The native-route test for one pack, run once per process for the same exe, control, pack and view (a plan is computed often, and the
/// start that follows it asks the same question). `None` when the build has no Python and control folder or the engine is not asked about
/// this file; `Some(Err)` is a test that did not run. Nothing is written.
pub fn native_kept_cached(lib: &Library, build: &InstalledBuild, pack: &Path, size: u64, mtime_ns: u64, runner: &Runner) -> Option<Result<NativeReport, String>> {
    if !can_be_asked_about(build.build.engine, pack) {
        return None;
    }
    let (python, control_dir) = control_of(build)?;
    let exe = std::fs::metadata(&build.server_exe).ok();
    let key = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}",
        python.display(),
        control_dir.display(),
        pack.display(),
        size,
        mtime_ns,
        exe.as_ref().map_or(0, |m| m.len()),
        exe.as_ref().map_or(0, super::record::mtime_ns),
        build.build.backend.as_str(),
        crate::strata::components::view_dir(lib, build).display()
    );
    if let Some(r) = native_seen().lock().ok().and_then(|m| m.get(&key).cloned()) {
        return Some(Ok(r));
    }
    let r = control_native_selftest(build, lib, pack, runner);
    if let (Ok(rep), Ok(mut m)) = (&r, native_seen().lock()) {
        m.insert(key, rep.clone());
    }
    Some(r)
}

// ---- one fresh record ---------------------------------------------------------------------------------------------------------

/// Probes a build whose record is missing or stale: hashes the exe (unless the install manifest says), runs the control self-test when the
/// build has a Python and a control folder, asks a Strata build `--features` (no model file needed), and returns the record to keep. The
/// answers that need a model file come from [`ask_model`].
pub fn fresh_record(build: &InstalledBuild, now: &Now, runner: &Runner, notes: &mut Vec<String>) -> Record {
    let at = utc_iso(SystemTime::now());
    let exe_sha256 = now.sha256(build, notes);
    let mut control = ControlRecord { state: "not_available".into(), python: None, error: None, files: Vec::new() };
    let mut observations = Vec::new();
    let mut digest = None;
    if let Some((python, dir)) = control_of(build) {
        let mut files: Vec<String> = Vec::new();
        match control_selftest(&python, &dir, runner) {
            Ok(rep) => {
                control.state = "ran".into();
                control.python = Some(rep.python.clone());
                files = rep.imported.clone();
                for (cap, state, evidence) in rep.facts {
                    observations.push(Observation { cap, state, evidence, at: at.clone() });
                }
            }
            Err(e) => {
                control.state = "failed".into();
                control.error = Some(e.clone());
                notes.push(format!("the control self-test did not run: {e}"));
            }
        }
        if files.is_empty() {
            files = CONTROL_ENTRY_FILES.iter().filter(|f| dir.join(f).is_file()).map(|f| f.to_string()).collect();
        }
        digest = control_digest(&dir, &files);
        control.files = files;
    }
    // the build-level question to the engine itself: no model file, no card. Only a Strata build is asked (see `can_be_asked_about`)
    let mut raw = BTreeMap::new();
    let mut features = None;
    if build.build.engine == EngineId::Strata {
        let exe = build.server_exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        features = Some(match ask_features(build, runner) {
            Features::Answered { line, pairs } => {
                observations.extend(features_observations(&pairs, &format!("{exe} --features"), &line, &at));
                raw = pairs;
                FeaturesRecord { asked: true, why: None, at: at.clone() }
            }
            Features::CannotBeAsked(why) => FeaturesRecord { asked: false, why: Some(why), at: at.clone() },
        });
    }
    let key = Key { exe_sha256, exe_size: now.exe_size, exe_mtime_ns: now.exe_mtime_ns, control_digest: digest };
    let mut rec = Record::new(key, control);
    rec.written_at = at;
    rec.observations = observations;
    rec.raw = raw;
    rec.features = features;
    // the build's own compiler targets, read once here so a plan never has to read a 65 MB CUDA library again
    rec.cuda = crate::cuda_arch::from_files(build);
    rec
}

#[test]
fn preview_does_not_reuse_negative_features_across_manifest_digests() {
    use crate::types::{Backend, BuildRef, InstallMode};
    use crate::{build_manifest, update::ChecksumTrust};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_owned();
    let build = InstalledBuild {
        build: BuildRef { engine: EngineId::Strata, version: "test".into(), backend: Backend::Cpu },
        root: root.clone(),
        bin_dir: root.clone(),
        server_exe: root.join("inert"),
        mode: InstallMode::Downloaded,
        commit: None,
        components: BTreeMap::new(),
    };
    let install = |bytes: &[u8]| {
        let mut file = std::fs::File::create(&build.server_exe).unwrap();
        std::io::Write::write_all(&mut file, bytes).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)).unwrap();
        drop(file);
        let upstream = build_manifest::Upstream::new("test/test", "test", vec![], ChecksumTrust::Pinned);
        build_manifest::write(&root, EngineId::Strata, "test", upstream).unwrap();
        Now::of(&build, &mut vec![]).unwrap()
    };
    let lib = Library::new(root.clone());
    let preview = || super::fact_of(&lib, &build, Cap::NativeVision, super::Mode::Preview).state;
    let first = install(b"aaaa");
    let line = "features vision=0";
    cached_features(&build.server_exe, &first, || Features::Answered { line: line.into(), pairs: pairs_of(line) });
    assert_eq!(preview(), Tri::No);

    let second = install(b"bbbb");
    assert_eq!((first.exe_size, first.exe_mtime_ns), (second.exe_size, second.exe_mtime_ns));
    assert_ne!(first.manifest_sha256.unwrap(), second.manifest_sha256.clone().unwrap());
    cached_features(&build.server_exe, &second, || Features::CannotBeAsked("unavailable".into()));
    assert_eq!(preview(), Tri::Unknown);
}
