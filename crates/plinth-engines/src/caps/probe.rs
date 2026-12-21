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
#[cfg(windows)]
use plinth_runtime::cache_guard::{metadata_snapshot, CacheFileKind};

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

/// What one process has already found out about one exe, so a plan that is computed often does not start the engine each time.
/// The key is the path, size, modification time and available manifest digest; on Unix and Windows, without a manifest digest
/// it also names the executable's actual file identity and, when available, its change time. Nothing that depends on a model is
/// cached here, nothing is written anywhere. Other platforms keep the mainline path/size/mtime/manifest key without extra access.
#[derive(Debug, Clone, Default)]
struct Seen {
    features: Option<Features>,
    sha256: Option<String>,
}

#[cfg(any(unix, windows))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct FileChangeStamp {
    #[cfg(unix)]
    seconds: i64,
    #[cfg(unix)]
    nanoseconds: i64,
    #[cfg(windows)]
    raw: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SeenKey {
    exe: PathBuf,
    exe_size: u64,
    exe_mtime_ns: u64,
    manifest_sha256: Option<String>,
    #[cfg(any(unix, windows))]
    file_identity: Option<String>,
    #[cfg(any(unix, windows))]
    change_stamp: Option<FileChangeStamp>,
}

/// The executable snapshot used only when the install manifest cannot name its digest on Unix/Windows. `None` makes callers
/// bypass the cache and preview as unknown rather than open a special file, probe it or reuse another identity's answer.
#[cfg(any(unix, windows))]
#[derive(Debug, Clone, PartialEq, Eq)]
struct FileVersion {
    identity: String,
    change_stamp: Option<FileChangeStamp>,
}

/// Unix takes every value from one `Metadata` snapshot: size, mtime, regular-file kind, `dev`/`ino` identity and, when the
/// filesystem records it, the inode change time. It never opens the executable for reading.
#[cfg(unix)]
fn file_version(exe: &Path, now: &Now) -> Option<FileVersion> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(exe).ok()?;
    if !meta.is_file() || meta.len() != now.exe_size || super::record::mtime_ns(&meta) != now.exe_mtime_ns {
        return None;
    }
    let seconds = meta.ctime();
    let nanoseconds = meta.ctime_nsec();
    let change_stamp = (1..1_000_000_000).contains(&nanoseconds).then_some(FileChangeStamp { seconds, nanoseconds });
    Some(FileVersion { identity: format!("{:x}-{:016x}", meta.dev(), meta.ino()), change_stamp })
}

/// Windows takes classification, identity and change time from one attributes-only, no-recall `metadata_snapshot` on the
/// same handle. Only Local regular files with matching length/mtime and an identity are usable; a missing identity or
/// Protected/CloudRemote classification bypasses the cache instead of reusing another object's answer.
#[cfg(windows)]
fn file_version(exe: &Path, now: &Now) -> Option<FileVersion> {
    let snapshot = metadata_snapshot(exe);
    if snapshot.kind != CacheFileKind::Local || snapshot.len != now.exe_size {
        return None;
    }
    let mtime_ns = snapshot.modified.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok()).map(|age| age.as_nanos() as u64);
    if mtime_ns != Some(now.exe_mtime_ns) {
        return None;
    }
    let identity = snapshot.identity?.token();
    let change_stamp = snapshot.change_time.map(|raw| FileChangeStamp { raw });
    Some(FileVersion { identity, change_stamp })
}

#[cfg(any(unix, windows))]
fn cache_key(exe: &Path, now: &Now, version: Option<FileVersion>) -> Option<SeenKey> {
    if let Some(manifest_sha256) = now.manifest_sha256.clone() {
        return Some(SeenKey {
            exe: exe.to_owned(),
            exe_size: now.exe_size,
            exe_mtime_ns: now.exe_mtime_ns,
            manifest_sha256: Some(manifest_sha256),
            file_identity: None,
            change_stamp: None,
        });
    }
    let version = version?;
    Some(SeenKey {
        exe: exe.to_owned(),
        exe_size: now.exe_size,
        exe_mtime_ns: now.exe_mtime_ns,
        manifest_sha256: None,
        file_identity: Some(version.identity),
        change_stamp: version.change_stamp,
    })
}

#[cfg(any(unix, windows))]
fn seen_key(exe: &Path, now: &Now) -> Option<SeenKey> {
    let version = if now.manifest_sha256.is_some() { None } else { Some(file_version(exe, now)?) };
    cache_key(exe, now, version)
}

/// Other platforms keep the mainline semantics: no extra handle, no extra access; same path/size/mtime/manifest key for them.
#[cfg(not(any(unix, windows)))]
fn seen_key(exe: &Path, now: &Now) -> Option<SeenKey> {
    Some(SeenKey { exe: exe.to_owned(), exe_size: now.exe_size, exe_mtime_ns: now.exe_mtime_ns, manifest_sha256: now.manifest_sha256.clone() })
}

fn seen() -> &'static std::sync::Mutex<std::collections::HashMap<SeenKey, Seen>> {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<SeenKey, Seen>>> = std::sync::OnceLock::new();
    SEEN.get_or_init(Default::default)
}

/// `--features` of `build` for a plan that has no record: asked once per process and build key.
pub fn features_cached(build: &InstalledBuild, now: &Now, runner: &Runner) -> Features {
    cached_features(&build.server_exe, now, || ask_features(build, runner))
}

#[cfg(not(any(unix, windows)))]
fn cached_features(exe: &Path, now: &Now, ask: impl FnOnce() -> Features) -> Features {
    match seen_key(exe, now) {
        Some(key) => cached_features_by_key(key, ask),
        None => ask(),
    }
}

#[cfg(any(unix, windows))]
fn unavailable_features() -> Features {
    Features::CannotBeAsked("the executable's file identity is unavailable or it is not a regular file".into())
}

/// Unix and Windows check the complete manifest-less key again before returning a cached value or writing a new one.
/// Sampling and ask/run stay outside the map lock; only lookup/insert holds it. A changed, missing or unconfirmable
/// object discards the result and uses the unavailable fallback without retrying. Two metadata samples cannot rule out
/// an ABA replacement between them or a change after the final sample.
#[cfg(any(unix, windows))]
fn key_matches(exe: &Path, now: &Now, key: &SeenKey) -> bool {
    cache_key(exe, now, file_version(exe, now)).as_ref() == Some(key)
}

#[cfg(any(unix, windows))]
fn cached_features(exe: &Path, now: &Now, ask: impl FnOnce() -> Features) -> Features {
    if now.manifest_sha256.is_some() {
        let Some(key) = cache_key(exe, now, None) else { return unavailable_features(); };
        return cached_features_by_key(key, ask);
    }
    let key = cache_key(exe, now, file_version(exe, now));
    cached_features_checked(exe, now, key, ask)
}

#[cfg(any(unix, windows))]
fn cached_features_checked(exe: &Path, now: &Now, key: Option<SeenKey>, ask: impl FnOnce() -> Features) -> Features {
    let Some(key) = key else { return unavailable_features(); };
    let hit = seen().lock().ok().and_then(|m| m.get(&key).and_then(|s| s.features.clone()));
    if let Some(f) = hit {
        return if key_matches(exe, now, &key) { f } else { unavailable_features() };
    }
    let f = ask();
    if !key_matches(exe, now, &key) {
        return unavailable_features();
    }
    if let Ok(mut m) = seen().lock() {
        m.entry(key).or_default().features = Some(f.clone());
    }
    f
}

#[cfg(all(test, any(unix, windows)))]
fn cached_features_with_version(exe: &Path, now: &Now, version: Option<FileVersion>, ask: impl FnOnce() -> Features) -> Features {
    let Some(key) = cache_key(exe, now, version) else {
        return Features::CannotBeAsked("the executable's file identity is unavailable or it is not a regular file".into());
    };
    cached_features_by_key(key, ask)
}

fn cached_features_by_key(key: SeenKey, ask: impl FnOnce() -> Features) -> Features {
    if let Some(f) = seen().lock().ok().and_then(|m| m.get(&key).and_then(|s| s.features.clone())) {
        return f;
    }
    let f = ask();
    if let Ok(mut m) = seen().lock() {
        m.entry(key).or_default().features = Some(f.clone());
    }
    f
}

#[cfg(any(unix, windows))]
fn missing_identity_sha256(_build: &InstalledBuild, _now: &Now, _notes: &mut Vec<String>) -> String {
    String::new()
}

#[cfg(not(any(unix, windows)))]
fn missing_identity_sha256(build: &InstalledBuild, now: &Now, notes: &mut Vec<String>) -> String {
    now.sha256(build, notes)
}

#[cfg(any(unix, windows))]
fn sha256_cached_with(exe: &Path, now: &Now, key: Option<SeenKey>, compute: impl FnOnce() -> String) -> String {
    let Some(key) = key else { return String::new(); };
    let hit = seen().lock().ok().and_then(|m| m.get(&key).and_then(|s| s.sha256.clone()));
    if let Some(s) = hit {
        return if key_matches(exe, now, &key) { s } else { String::new() };
    }
    let s = compute();
    if s.is_empty() {
        return s;
    }
    if !key_matches(exe, now, &key) {
        return String::new();
    }
    if let Ok(mut m) = seen().lock() {
        m.entry(key).or_default().sha256 = Some(s.clone());
    }
    s
}

/// The exe's SHA-256 for a plan that has no record: the manifest's, else the file hashed once per process and exe (the table of measured
/// builds is keyed by it, and it is only needed when the engine did not answer for itself). On Unix and Windows an executable
/// whose identity cannot be sampled yields an empty digest instead of being opened or reusing another identity's answer; others keep mainline.
#[cfg(any(unix, windows))]
pub fn sha256_cached(build: &InstalledBuild, now: &Now, notes: &mut Vec<String>) -> String {
    if let Some(s) = &now.manifest_sha256 {
        return s.clone();
    }
    let Some(key) = seen_key(&build.server_exe, now) else {
        return missing_identity_sha256(build, now, notes);
    };
    sha256_cached_with(&build.server_exe, now, Some(key), || now.sha256(build, notes))
}

/// Other platforms keep the mainline path/size/mtime/manifest cache without the extra metadata snapshot or recheck.
#[cfg(not(any(unix, windows)))]
pub fn sha256_cached(build: &InstalledBuild, now: &Now, notes: &mut Vec<String>) -> String {
    if let Some(s) = &now.manifest_sha256 {
        return s.clone();
    }
    let Some(key) = seen_key(&build.server_exe, now) else {
        return missing_identity_sha256(build, now, notes);
    };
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

#[cfg(all(test, unix))]
fn synthetic_manifestless_build(root: &Path) -> InstalledBuild {
    use crate::types::{Backend, BuildRef, InstallMode};
    InstalledBuild {
        build: BuildRef { engine: EngineId::Strata, version: "test".into(), backend: Backend::Cpu },
        root: root.to_owned(),
        bin_dir: root.to_owned(),
        server_exe: root.join("inert"),
        mode: InstallMode::Downloaded,
        commit: None,
        components: BTreeMap::new(),
    }
}

#[cfg(all(test, unix))]
fn fixed_metadata_time() -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)
}

#[cfg(all(test, unix))]
fn write_fixed(path: &Path, bytes: &[u8]) {
    let mut file = std::fs::File::create(path).unwrap();
    std::io::Write::write_all(&mut file, bytes).unwrap();
    file.set_modified(fixed_metadata_time()).unwrap();
}

#[cfg(all(test, unix))]
fn negative_features() -> Features {
    let line = "features vision=0";
    Features::Answered { line: line.into(), pairs: pairs_of(line) }
}

#[cfg(all(test, unix))]
fn replace_unix_same_metadata(target: &Path, bytes: &[u8]) {
    let next = target.with_file_name("inert.next");
    write_fixed(&next, bytes);
    std::fs::rename(&next, target).unwrap();
}

#[cfg(all(test, unix))]
fn preview_state(lib: &Library, build: &InstalledBuild) -> Tri {
    super::fact_of(lib, build, Cap::NativeVision, super::Mode::Preview).state
}

#[cfg(all(test, unix))]
fn same_metadata_replacement_starts_unknown(root: &Path, prepare_manifest: impl FnOnce(&Path)) {
    prepare_manifest(root);
    let build = synthetic_manifestless_build(root);
    write_fixed(&build.server_exe, b"aaaa");
    let first = Now::of(&build, &mut vec![]).unwrap();
    assert!(first.manifest_sha256.is_none());
    cached_features(&build.server_exe, &first, negative_features);
    let lib = Library::new(root.to_owned());
    assert_eq!(preview_state(&lib, &build), Tri::No);

    let next = root.join("inert.next");
    write_fixed(&next, b"bbbb");
    std::fs::rename(&next, &build.server_exe).unwrap();
    let second = Now::of(&build, &mut vec![]).unwrap();
    assert_eq!((first.exe_size, first.exe_mtime_ns), (second.exe_size, second.exe_mtime_ns));
    assert!(second.manifest_sha256.is_none());
    cached_features(&build.server_exe, &second, || Features::CannotBeAsked("unavailable".into()));
    assert_eq!(preview_state(&lib, &build), Tri::Unknown);
}

#[cfg(unix)]
#[test]
fn preview_reuses_negative_features_for_unchanged_build_without_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_manifestless_build(tmp.path());
    write_fixed(&build.server_exe, b"aaaa");
    let now = Now::of(&build, &mut vec![]).unwrap();
    assert!(now.manifest_sha256.is_none());
    cached_features(&build.server_exe, &now, negative_features);
    assert!(matches!(cached_features(&build.server_exe, &now, || panic!("unchanged executable must hit the cache")), Features::Answered { .. }));
    let lib = Library::new(tmp.path().to_owned());
    assert_eq!(preview_state(&lib, &build), Tri::No);
}

#[cfg(unix)]
#[test]
fn preview_does_not_reuse_negative_features_without_manifest_after_same_metadata_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    same_metadata_replacement_starts_unknown(tmp.path(), |_| {});
}

#[cfg(unix)]
#[test]
fn preview_does_not_reuse_negative_features_when_manifest_omits_exe_after_same_metadata_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    same_metadata_replacement_starts_unknown(tmp.path(), |root| {
        std::fs::write(root.join("other.txt"), b"keep").unwrap();
        let upstream = crate::build_manifest::Upstream::new("test/test", "test", vec![], crate::update::ChecksumTrust::Pinned);
        crate::build_manifest::write(root, EngineId::Strata, "test", upstream).unwrap();
    });
}

#[cfg(target_os = "linux")]
#[test]
fn preview_does_not_reuse_negative_features_without_manifest_after_same_metadata_in_place_write() {
    use std::os::unix::fs::MetadataExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let build = synthetic_manifestless_build(root);
    write_fixed(&build.server_exe, b"aaaa");
    let first = Now::of(&build, &mut vec![]).unwrap();
    let first_meta = std::fs::metadata(&build.server_exe).expect("observed metadata");
    let first_ctime = (first_meta.ctime(), first_meta.ctime_nsec());
    if !(1..1_000_000_000).contains(&first_ctime.1) {
        eprintln!("IN_PLACE_CROSS_TICK_UNCOVERED: inode subsecond change time unavailable on this filesystem");
        return;
    }
    let first_version = file_version(&build.server_exe, &first).expect("regular file metadata");
    let first_key = seen_key(&build.server_exe, &first).expect("manifestless key");
    cached_features(&build.server_exe, &first, negative_features);
    let lib = Library::new(root.to_owned());
    assert_eq!(preview_state(&lib, &build), Tri::No);

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut observed = false;
    while Instant::now() < deadline {
        {
            let mut file = std::fs::File::options().write(true).open(&build.server_exe).expect("open temp file for in-place rewrite");
            std::io::Write::write_all(&mut file, b"bbbb").expect("rewrite temp file");
            file.set_modified(fixed_metadata_time()).expect("restore mtime");
        }
        let meta = std::fs::metadata(&build.server_exe).expect("observed metadata after rewrite");
        if (meta.ctime(), meta.ctime_nsec()) != first_ctime {
            observed = true;
            break;
        }
        let now = Instant::now();
        if now < deadline {
            std::thread::sleep((deadline - now).min(Duration::from_millis(50)));
        }
    }
    if !observed {
        eprintln!("IN_PLACE_CROSS_TICK_UNCOVERED: ctime did not advance within the bounded 2s wait");
        return;
    }
    eprintln!("IN_PLACE_CROSS_TICK_OBSERVED: ctime advanced within the bounded wait");

    let second = Now::of(&build, &mut vec![]).unwrap();
    let second_version = file_version(&build.server_exe, &second).expect("regular file metadata");
    let second_meta = std::fs::metadata(&build.server_exe).expect("observed metadata after rewrite");
    assert_eq!((first_meta.dev(), first_meta.ino()), (second_meta.dev(), second_meta.ino()), "in-place write keeps the same file identity");
    assert_eq!(first_version.identity, second_version.identity, "observed and production identities agree");
    assert_eq!((first.exe_size, first.exe_mtime_ns), (second.exe_size, second.exe_mtime_ns), "same length and mtime");
    assert_eq!((first_meta.len(), first_meta.mtime(), first_meta.mtime_nsec()), (second_meta.len(), second_meta.mtime(), second_meta.mtime_nsec()));
    assert!(second.manifest_sha256.is_none());
    let second_key = seen_key(&build.server_exe, &second).expect("manifestless key");
    assert_ne!(first_key, second_key, "a changed ctime must change the cache key");
    cached_features(&build.server_exe, &second, || Features::CannotBeAsked("unavailable".into()));
    assert_eq!(preview_state(&lib, &build), Tri::Unknown);
}

#[cfg(unix)]
#[test]
fn manifestless_cache_invalidates_on_change_stamp_only_and_hits_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("inert");
    let now = Now { exe_size: 4, exe_mtime_ns: 1_700_000_000_000_000_000, manifest_sha256: None };
    let version = |seconds: i64, nanoseconds: i64| FileVersion {
        identity: "volume-a".into(),
        change_stamp: Some(FileChangeStamp { seconds, nanoseconds }),
    };
    let first = cached_features_with_version(&exe, &now, Some(version(10, 250)), negative_features);
    assert!(matches!(first, Features::Answered { .. }));
    let hit = cached_features_with_version(&exe, &now, Some(version(10, 250)), || panic!("identical fields must hit the cache"));
    assert!(matches!(hit, Features::Answered { .. }));
    let changed = cached_features_with_version(&exe, &now, Some(version(10, 251)), || Features::CannotBeAsked("unavailable".into()));
    assert!(matches!(changed, Features::CannotBeAsked(_)), "only the timestamp changed; the cache must miss");
    let after_hit = cached_features_with_version(&exe, &now, Some(version(10, 251)), || panic!("the changed timestamp must be cached"));
    assert!(matches!(after_hit, Features::CannotBeAsked(_)));
}

#[cfg(unix)]
#[test]
fn manifestless_cache_key_degrades_without_change_stamp_or_identity() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("inert");
    let now = Now { exe_size: 4, exe_mtime_ns: 1_700_000_000_000_000_000, manifest_sha256: None };
    let version = |identity: &str| FileVersion { identity: identity.into(), change_stamp: None };

    let first = cached_features_with_version(&exe, &now, Some(version("volume-a")), negative_features);
    assert!(matches!(first, Features::Answered { .. }));
    let hit = cached_features_with_version(&exe, &now, Some(version("volume-a")), || panic!("same identity without a change stamp must hit"));
    assert!(matches!(hit, Features::Answered { .. }));
    let replaced = cached_features_with_version(&exe, &now, Some(version("volume-b")), || Features::CannotBeAsked("unavailable".into()));
    assert!(matches!(replaced, Features::CannotBeAsked(_)), "a different identity must miss even without a change stamp");
    let unknown = cached_features_with_version(&exe, &now, None, || panic!("unavailable metadata must bypass the cache without probing"));
    assert!(matches!(unknown, Features::CannotBeAsked(_)), "missing identity metadata must bypass the cache, not reuse an old identity");
}

#[cfg(unix)]
#[test]
fn manifestless_cache_bypasses_when_the_executable_is_unavailable() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_manifestless_build(tmp.path());
    write_fixed(&build.server_exe, b"aaaa");
    let now = Now::of(&build, &mut vec![]).unwrap();
    std::fs::remove_file(&build.server_exe).unwrap();
    let asked = cached_features(&build.server_exe, &now, || panic!("a missing executable must bypass the cache without probing"));
    assert!(matches!(asked, Features::CannotBeAsked(_)));
    let lib = Library::new(tmp.path().to_owned());
    assert_eq!(preview_state(&lib, &build), Tri::Unknown);
}

#[cfg(unix)]
#[test]
fn manifestless_preview_bypasses_cache_for_a_non_regular_file() {
    use std::os::unix::net::UnixListener;
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_manifestless_build(tmp.path());
    let _listener = UnixListener::bind(&build.server_exe).unwrap();
    let now = Now::of(&build, &mut vec![]).unwrap();
    assert!(now.manifest_sha256.is_none());
    assert!(file_version(&build.server_exe, &now).is_none());
    let asked = cached_features(&build.server_exe, &now, || panic!("a non-regular file must bypass the cache without probing"));
    assert!(matches!(asked, Features::CannotBeAsked(_)));
    let mut notes = Vec::new();
    assert!(sha256_cached(&build, &now, &mut notes).is_empty());
    let lib = Library::new(tmp.path().to_owned());
    assert_eq!(preview_state(&lib, &build), Tri::Unknown);
}

#[cfg(unix)]
#[test]
fn manifestless_preview_bypasses_cache_when_metadata_is_unreadable() {
    use std::os::unix::fs::PermissionsExt;
    struct RestorePermissions {
        path: PathBuf,
        mode: u32,
        active: bool,
    }
    impl RestorePermissions {
        fn restore(&mut self) -> std::io::Result<()> {
            let result = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
            if result.is_ok() {
                self.active = false;
            }
            result
        }
    }
    impl Drop for RestorePermissions {
        fn drop(&mut self) {
            if self.active {
                let result = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(self.mode));
                if !std::thread::panicking() {
                    result.expect("restore temporary directory permissions");
                }
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let build = synthetic_manifestless_build(root);
    write_fixed(&build.server_exe, b"aaaa");
    let now = Now::of(&build, &mut vec![]).unwrap();
    assert!(std::fs::metadata(&build.server_exe).is_ok(), "readable control path before chmod");
    let original = std::fs::metadata(root).unwrap().permissions().mode();
    let mut restore = RestorePermissions { path: root.to_owned(), mode: original, active: false };
    std::fs::set_permissions(root, std::fs::Permissions::from_mode(0)).unwrap();
    restore.active = true;
    let unreadable = match std::fs::metadata(&build.server_exe) {
        Ok(_) => false,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => true,
        Err(e) => panic!("unexpected metadata error after chmod: {e}"),
    };
    if !unreadable {
        restore.restore().expect("restore temporary directory permissions");
        eprintln!("metadata stayed readable under mode 000 (privileged user); permission regression skipped");
        return;
    }
    let asked = cached_features(&build.server_exe, &now, || panic!("unreadable metadata must bypass the cache without probing"));
    let lib = Library::new(root.to_owned());
    let preview = preview_state(&lib, &build);
    restore.restore().expect("restore temporary directory permissions");
    assert!(std::fs::metadata(&build.server_exe).is_ok(), "readable control path restored");
    assert!(matches!(asked, Features::CannotBeAsked(_)));
    assert_eq!(preview, Tri::Unknown);
}

#[cfg(unix)]
#[test]
fn unix_recheck_discards_features_changed_during_ask_or_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_manifestless_build(tmp.path());
    write_fixed(&build.server_exe, b"aaaa");
    let now = Now::of(&build, &mut vec![]).unwrap();
    assert!(now.manifest_sha256.is_none());
    let seeded = cached_features(&build.server_exe, &now, negative_features);
    assert!(matches!(seeded, Features::Answered { .. }));
    assert!(matches!(
        cached_features(&build.server_exe, &now, || panic!("unchanged executable must hit the cache")),
        Features::Answered { .. }
    ));

    let tmp2 = tempfile::tempdir().unwrap();
    let build2 = synthetic_manifestless_build(tmp2.path());
    write_fixed(&build2.server_exe, b"aaaa");
    let now2 = Now::of(&build2, &mut vec![]).unwrap();
    let ask_key = seen_key(&build2.server_exe, &now2).expect("ask key");
    let target2 = build2.server_exe.clone();
    let asked = cached_features(&build2.server_exe, &now2, move || {
        replace_unix_same_metadata(&target2, b"bbbb");
        negative_features()
    });
    assert!(matches!(asked, Features::CannotBeAsked(_)), "changed-during-ask result must be discarded");
    {
        let map = seen().lock().unwrap();
        assert!(map.get(&ask_key).and_then(|s| s.features.clone()).is_none(), "changed-during-ask answer must not pollute old key");
    }

    let tmp3 = tempfile::tempdir().unwrap();
    let build3 = synthetic_manifestless_build(tmp3.path());
    write_fixed(&build3.server_exe, b"aaaa");
    let now3 = Now::of(&build3, &mut vec![]).unwrap();
    let missing_key = seen_key(&build3.server_exe, &now3).expect("missing key");
    let target3 = build3.server_exe.clone();
    let missing = cached_features(&build3.server_exe, &now3, move || {
        std::fs::remove_file(&target3).unwrap();
        negative_features()
    });
    assert!(matches!(missing, Features::CannotBeAsked(_)), "missing-during-ask result must be discarded");
    {
        let map = seen().lock().unwrap();
        assert!(map.get(&missing_key).and_then(|s| s.features.clone()).is_none(), "missing-during-ask result must not pollute old key");
    }
}

#[cfg(unix)]
#[test]
fn unix_recheck_discards_sha256_changed_during_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_manifestless_build(tmp.path());
    write_fixed(&build.server_exe, b"aaaa");
    let now = Now::of(&build, &mut vec![]).unwrap();
    let mut notes = Vec::new();
    let seeded = sha256_cached(&build, &now, &mut notes);
    assert_eq!(seeded, plinth_core::hash::sha256_bytes(b"aaaa"));
    assert!(notes.is_empty());
    let mut notes = Vec::new();
    assert_eq!(sha256_cached(&build, &now, &mut notes), seeded, "unchanged executable must hit the digest cache");
    assert!(notes.is_empty());

    let tmp2 = tempfile::tempdir().unwrap();
    let build2 = synthetic_manifestless_build(tmp2.path());
    write_fixed(&build2.server_exe, b"aaaa");
    let now2 = Now::of(&build2, &mut vec![]).unwrap();
    let hash_key = seen_key(&build2.server_exe, &now2).expect("hash key");
    let target2 = build2.server_exe.clone();
    let changed = sha256_cached_with(&build2.server_exe, &now2, Some(hash_key.clone()), move || {
        replace_unix_same_metadata(&target2, b"bbbb");
        plinth_core::hash::sha256_bytes(b"bbbb")
    });
    assert!(changed.is_empty(), "changed-during-hash digest must be discarded");
    {
        let map = seen().lock().unwrap();
        assert!(map.get(&hash_key).and_then(|s| s.sha256.clone()).is_none(), "changed-during-hash digest must not pollute old key");
    }

    let tmp3 = tempfile::tempdir().unwrap();
    let build3 = synthetic_manifestless_build(tmp3.path());
    write_fixed(&build3.server_exe, b"aaaa");
    let now3 = Now::of(&build3, &mut vec![]).unwrap();
    let missing_key = seen_key(&build3.server_exe, &now3).expect("missing key");
    let target3 = build3.server_exe.clone();
    let missing = sha256_cached_with(&build3.server_exe, &now3, Some(missing_key.clone()), move || {
        std::fs::remove_file(&target3).unwrap();
        plinth_core::hash::sha256_bytes(b"bbbb")
    });
    assert!(missing.is_empty(), "missing-during-hash digest must be discarded");
    {
        let map = seen().lock().unwrap();
        assert!(map.get(&missing_key).and_then(|s| s.sha256.clone()).is_none(), "missing-during-hash digest must not pollute old key");
    }
}

#[cfg(unix)]
#[test]
fn unix_recheck_discards_stale_features_hit_without_polluting_old_key() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_manifestless_build(tmp.path());
    write_fixed(&build.server_exe, b"aaaa");
    let now = Now::of(&build, &mut vec![]).unwrap();
    let old_key = seen_key(&build.server_exe, &now).expect("old key");
    let seeded = cached_features(&build.server_exe, &now, negative_features);
    assert!(matches!(seeded, Features::Answered { .. }));
    assert!(matches!(
        cached_features(&build.server_exe, &now, || panic!("stable unchanged file must hit after recheck")),
        Features::Answered { .. }
    ));
    replace_unix_same_metadata(&build.server_exe, b"bbbb");
    let stale_hit = cached_features_checked(&build.server_exe, &now, Some(old_key.clone()), || panic!("stale hit must not ask"));
    assert!(matches!(stale_hit, Features::CannotBeAsked(_)), "changed object must discard cached hit instead of returning the old value");
    {
        let map = seen().lock().unwrap();
        assert!(
            matches!(map.get(&old_key).and_then(|s| s.features.clone()), Some(Features::Answered { .. })),
            "old key keeps its original value and is not overwritten by a changed-object hit"
        );
    }

    let tmp2 = tempfile::tempdir().unwrap();
    let build2 = synthetic_manifestless_build(tmp2.path());
    write_fixed(&build2.server_exe, b"aaaa");
    let now2 = Now::of(&build2, &mut vec![]).unwrap();
    let missing_key = seen_key(&build2.server_exe, &now2).expect("missing hit key");
    cached_features(&build2.server_exe, &now2, negative_features);
    std::fs::remove_file(&build2.server_exe).unwrap();
    let disappeared_hit = cached_features_checked(&build2.server_exe, &now2, Some(missing_key.clone()), || panic!("disappeared hit must not ask"));
    assert!(matches!(disappeared_hit, Features::CannotBeAsked(_)), "missing object must discard cached hit instead of returning the old value");
    {
        let map = seen().lock().unwrap();
        assert!(
            matches!(map.get(&missing_key).and_then(|s| s.features.clone()), Some(Features::Answered { .. })),
            "old key keeps its original value and is not overwritten by a missing-object hit"
        );
    }
}

#[cfg(unix)]
#[test]
fn unix_recheck_discards_stale_sha256_hit_without_polluting_old_key() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_manifestless_build(tmp.path());
    write_fixed(&build.server_exe, b"aaaa");
    let now = Now::of(&build, &mut vec![]).unwrap();
    let old_key = seen_key(&build.server_exe, &now).expect("old key");
    let mut notes = Vec::new();
    let seeded = sha256_cached(&build, &now, &mut notes);
    assert!(notes.is_empty());
    assert_eq!(seeded, plinth_core::hash::sha256_bytes(b"aaaa"));
    let mut notes = Vec::new();
    assert_eq!(sha256_cached(&build, &now, &mut notes), seeded, "stable unchanged digest must hit after recheck");
    assert!(notes.is_empty());
    replace_unix_same_metadata(&build.server_exe, b"bbbb");
    let stale_hit = sha256_cached_with(&build.server_exe, &now, Some(old_key.clone()), || panic!("stale digest hit must not hash"));
    assert!(stale_hit.is_empty(), "changed object must discard cached digest hit instead of returning the old value");
    {
        let map = seen().lock().unwrap();
        assert_eq!(map.get(&old_key).and_then(|s| s.sha256.clone()), Some(seeded.clone()), "old key keeps its original digest and is not overwritten");
    }

    let tmp2 = tempfile::tempdir().unwrap();
    let build2 = synthetic_manifestless_build(tmp2.path());
    write_fixed(&build2.server_exe, b"aaaa");
    let now2 = Now::of(&build2, &mut vec![]).unwrap();
    let missing_key = seen_key(&build2.server_exe, &now2).expect("missing hit key");
    let mut notes = Vec::new();
    let seeded2 = sha256_cached(&build2, &now2, &mut notes);
    assert!(notes.is_empty());
    std::fs::remove_file(&build2.server_exe).unwrap();
    let disappeared_hit = sha256_cached_with(&build2.server_exe, &now2, Some(missing_key.clone()), || panic!("disappeared digest hit must not hash"));
    assert!(disappeared_hit.is_empty(), "missing object must discard cached digest hit instead of returning the old value");
    {
        let map = seen().lock().unwrap();
        assert_eq!(map.get(&missing_key).and_then(|s| s.sha256.clone()), Some(seeded2), "old key keeps its original digest and is not overwritten by a missing-object hit");
    }
}

#[cfg(all(test, windows))]
fn synthetic_windows_build(root: &Path) -> InstalledBuild {
    use crate::types::{Backend, BuildRef, InstallMode};
    InstalledBuild {
        build: BuildRef { engine: EngineId::Strata, version: "test".into(), backend: Backend::Cpu },
        root: root.to_owned(),
        bin_dir: root.to_owned(),
        server_exe: root.join("inert"),
        mode: InstallMode::Downloaded,
        commit: None,
        components: BTreeMap::new(),
    }
}

#[cfg(all(test, windows))]
fn write_windows_fixed(path: &Path, bytes: &[u8]) {
    let mut file = std::fs::File::create(path).unwrap();
    std::io::Write::write_all(&mut file, bytes).unwrap();
    file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000)).unwrap();
}

#[cfg(all(test, windows))]
fn windows_negative_features() -> Features {
    let line = "features vision=0";
    Features::Answered { line: line.into(), pairs: pairs_of(line) }
}

#[cfg(windows)]
#[test]
fn windows_preview_reuses_negative_for_unchanged_and_not_for_same_metadata_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_windows_build(tmp.path());
    write_windows_fixed(&build.server_exe, b"aaaa");
    let first = Now::of(&build, &mut vec![]).unwrap();
    assert!(first.manifest_sha256.is_none());
    cached_features(&build.server_exe, &first, windows_negative_features);
    let lib = Library::new(tmp.path().to_owned());
    let preview = || super::fact_of(&lib, &build, Cap::NativeVision, super::Mode::Preview).state;
    assert_eq!(preview(), Tri::No);
    let first_key = seen_key(&build.server_exe, &first).expect("Local Windows metadata key");
    let again_key = seen_key(&build.server_exe, &first).expect("unchanged Windows metadata key");
    assert_eq!(first_key, again_key, "an unchanged Local file keeps the same identity and ChangeTime key");
    assert!(matches!(
        cached_features(&build.server_exe, &first, || panic!("unchanged executable must hit the cache")),
        Features::Answered { .. }
    ));

    let before_meta = std::fs::metadata(&build.server_exe).unwrap();
    let next = tmp.path().join("inert.next");
    write_windows_fixed(&next, b"bbbb");
    let next_meta = std::fs::metadata(&next).unwrap();
    assert_eq!((next_meta.len(), next_meta.modified().unwrap()), (before_meta.len(), before_meta.modified().unwrap()));
    // next is created while the old target still exists, so its identity is allocated before the old file is removed.
    std::fs::rename(&next, &build.server_exe).unwrap();
    let after_meta = std::fs::metadata(&build.server_exe).unwrap();
    assert_eq!((after_meta.len(), after_meta.modified().unwrap()), (before_meta.len(), before_meta.modified().unwrap()));
    let second = Now::of(&build, &mut vec![]).unwrap();
    assert_eq!((first.exe_size, first.exe_mtime_ns), (second.exe_size, second.exe_mtime_ns));
    assert!(second.manifest_sha256.is_none());
    let second_key = seen_key(&build.server_exe, &second).expect("replacement Windows metadata key");
    assert_ne!(first_key, second_key, "equal-length, same-mtime replacement must not reuse the old Windows key");
    cached_features(&build.server_exe, &second, || Features::CannotBeAsked("unavailable".into()));
    assert_eq!(preview(), Tri::Unknown, "replacement must not reuse the old negative answer");
}

#[cfg(windows)]
#[test]
fn windows_sha256_cache_separates_same_metadata_replacement() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_windows_build(tmp.path());
    write_windows_fixed(&build.server_exe, b"aaaa");
    let first = Now::of(&build, &mut vec![]).unwrap();
    let mut notes = Vec::new();
    let first_sha = sha256_cached(&build, &first, &mut notes);
    assert_eq!(first_sha, plinth_core::hash::sha256_bytes(b"aaaa"));
    assert!(notes.is_empty());
    let mut notes = Vec::new();
    assert_eq!(sha256_cached(&build, &first, &mut notes), first_sha, "an unchanged file keeps its cached SHA-256");
    assert!(notes.is_empty());

    let next = tmp.path().join("inert.next");
    write_windows_fixed(&next, b"bbbb");
    std::fs::rename(&next, &build.server_exe).unwrap();
    let second = Now::of(&build, &mut vec![]).unwrap();
    assert_eq!((first.exe_size, first.exe_mtime_ns), (second.exe_size, second.exe_mtime_ns));
    assert!(second.manifest_sha256.is_none());
    let mut notes = Vec::new();
    let second_sha = sha256_cached(&build, &second, &mut notes);
    assert_eq!(second_sha, plinth_core::hash::sha256_bytes(b"bbbb"));
    assert_ne!(first_sha, second_sha, "equal-length, same-mtime replacement must not reuse the old SHA-256 cache entry");
    assert!(notes.is_empty());
}

#[cfg(windows)]
#[test]
fn windows_manifestless_key_degrades_without_fields_and_manifest_path_stays_independent() {
    let tmp = tempfile::tempdir().unwrap();
    let exe = tmp.path().join("inert");
    let now = Now { exe_size: 4, exe_mtime_ns: 1_700_000_000_000_000_000, manifest_sha256: None };
    let version = |identity: &str| FileVersion { identity: identity.into(), change_stamp: None };
    let first = cached_features_with_version(&exe, &now, Some(version("volume-a")), windows_negative_features);
    assert!(matches!(first, Features::Answered { .. }));
    let hit = cached_features_with_version(&exe, &now, Some(version("volume-a")), || panic!("same identity without ChangeTime must hit"));
    assert!(matches!(hit, Features::Answered { .. }));
    let replaced = cached_features_with_version(&exe, &now, Some(version("volume-b")), || Features::CannotBeAsked("unavailable".into()));
    assert!(matches!(replaced, Features::CannotBeAsked(_)), "a different identity must miss even without ChangeTime");
    let unknown = cached_features_with_version(&exe, &now, None, || panic!("missing identity must bypass the cache without probing"));
    assert!(matches!(unknown, Features::CannotBeAsked(_)));

    let build = synthetic_windows_build(tmp.path());
    let mut notes = Vec::new();
    assert!(missing_identity_sha256(&build, &now, &mut notes).is_empty());
    assert!(notes.is_empty(), "missing identity must not hash or read file content");

    let dir = tmp.path().join("dir");
    std::fs::create_dir(&dir).unwrap();
    let mut protected_build = synthetic_windows_build(tmp.path());
    protected_build.server_exe = dir;
    let protected_now = Now::of(&protected_build, &mut vec![]).unwrap();
    let asked = cached_features(&protected_build.server_exe, &protected_now, || panic!("Protected path must bypass the cache without probing"));
    assert!(matches!(asked, Features::CannotBeAsked(_)));
    let mut notes = Vec::new();
    assert!(sha256_cached(&protected_build, &protected_now, &mut notes).is_empty());
    assert!(notes.is_empty(), "Protected path must not hash or read file content");
    let lib = Library::new(tmp.path().to_owned());
    assert_eq!(
        super::fact_of(&lib, &protected_build, Cap::NativeVision, super::Mode::Preview).state,
        Tri::Unknown,
        "missing identity is not capability No and does not close start"
    );

    let manifest_now = Now { exe_size: 4, exe_mtime_ns: 1_700_000_000_000_000_000, manifest_sha256: Some("ab".repeat(32)) };
    let with_snapshot = cache_key(&exe, &manifest_now, Some(FileVersion { identity: "volume-a".into(), change_stamp: Some(FileChangeStamp { raw: 123 }) })).unwrap();
    let without_snapshot = cache_key(&exe, &manifest_now, None).unwrap();
    assert_eq!(with_snapshot, without_snapshot, "manifest key must not depend on the metadata snapshot");
    assert!(with_snapshot.file_identity.is_none());
    assert!(with_snapshot.change_stamp.is_none());
    assert_eq!(with_snapshot.manifest_sha256, manifest_now.manifest_sha256);
}

#[cfg(all(test, windows))]
fn replace_windows_same_metadata(target: &Path, bytes: &[u8]) {
    let next = target.with_file_name("inert.next");
    write_windows_fixed(&next, bytes);
    std::fs::rename(&next, target).unwrap();
}

#[cfg(windows)]
#[test]
fn windows_recheck_discards_features_changed_during_ask_or_after_hit() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_windows_build(tmp.path());
    write_windows_fixed(&build.server_exe, b"aaaa");
    let first = Now::of(&build, &mut vec![]).unwrap();
    let old_key = seen_key(&build.server_exe, &first).expect("old key");
    let seeded = cached_features(&build.server_exe, &first, windows_negative_features);
    assert!(matches!(seeded, Features::Answered { .. }));
    assert!(matches!(
        cached_features(&build.server_exe, &first, || panic!("stable unchanged file must hit after recheck")),
        Features::Answered { .. }
    ));

    replace_windows_same_metadata(&build.server_exe, b"bbbb");
    let stale_hit = cached_features_checked(&build.server_exe, &first, Some(old_key.clone()), || panic!("stale hit must not ask"));
    assert!(matches!(stale_hit, Features::CannotBeAsked(_)), "changed object must discard cached hit instead of returning the old value");
    {
        let map = seen().lock().unwrap();
        assert!(
            matches!(map.get(&old_key).and_then(|s| s.features.clone()), Some(Features::Answered { .. })),
            "old key keeps its original value and is not overwritten by a changed-object hit"
        );
    }

    let tmp2 = tempfile::tempdir().unwrap();
    let build2 = synthetic_windows_build(tmp2.path());
    write_windows_fixed(&build2.server_exe, b"aaaa");
    let now2 = Now::of(&build2, &mut vec![]).unwrap();
    let ask_key = seen_key(&build2.server_exe, &now2).expect("ask key");
    let target2 = build2.server_exe.clone();
    let asked = cached_features(&build2.server_exe, &now2, move || {
        replace_windows_same_metadata(&target2, b"bbbb");
        windows_negative_features()
    });
    assert!(matches!(asked, Features::CannotBeAsked(_)), "changed-during-ask result must be discarded");
    {
        let map = seen().lock().unwrap();
        assert!(map.get(&ask_key).and_then(|s| s.features.clone()).is_none(), "changed-during-ask answer must not pollute old key");
    }
}

#[cfg(windows)]
#[test]
fn windows_recheck_discards_sha256_changed_during_hash_or_after_hit() {
    let tmp = tempfile::tempdir().unwrap();
    let build = synthetic_windows_build(tmp.path());
    write_windows_fixed(&build.server_exe, b"aaaa");
    let now = Now::of(&build, &mut vec![]).unwrap();
    let old_key = seen_key(&build.server_exe, &now).expect("old key");
    let mut notes = Vec::new();
    let seeded = sha256_cached(&build, &now, &mut notes);
    assert_eq!(seeded, plinth_core::hash::sha256_bytes(b"aaaa"));
    assert!(notes.is_empty());
    let mut notes = Vec::new();
    assert_eq!(sha256_cached(&build, &now, &mut notes), seeded, "stable unchanged digest must hit after recheck");
    assert!(notes.is_empty());

    replace_windows_same_metadata(&build.server_exe, b"bbbb");
    let stale_hit = sha256_cached_with(&build.server_exe, &now, Some(old_key.clone()), || panic!("stale digest hit must not hash"));
    assert!(stale_hit.is_empty(), "changed object must discard cached digest hit instead of returning the old value");
    {
        let map = seen().lock().unwrap();
        assert_eq!(map.get(&old_key).and_then(|s| s.sha256.clone()), Some(seeded.clone()), "old key keeps its original digest and is not overwritten");
    }

    let tmp2 = tempfile::tempdir().unwrap();
    let build2 = synthetic_windows_build(tmp2.path());
    write_windows_fixed(&build2.server_exe, b"aaaa");
    let now2 = Now::of(&build2, &mut vec![]).unwrap();
    let hash_key = seen_key(&build2.server_exe, &now2).expect("hash key");
    let target2 = build2.server_exe.clone();
    let changed = sha256_cached_with(&build2.server_exe, &now2, Some(hash_key.clone()), move || {
        replace_windows_same_metadata(&target2, b"bbbb");
        plinth_core::hash::sha256_bytes(b"bbbb")
    });
    assert!(changed.is_empty(), "changed-during-hash digest must be discarded");
    {
        let map = seen().lock().unwrap();
        assert!(map.get(&hash_key).and_then(|s| s.sha256.clone()).is_none(), "changed-during-hash digest must not pollute old key");
    }
}
