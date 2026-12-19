//! `<build>/plinth-caps.json`: what Plinth found out about one build, written once and read until the build changes.
//!
//! The file sits next to `engine.json` in the library's build folder (never in the folder an import came from) and holds the probes'
//! answers as observations, each with its evidence and the time it was made. It is valid only for the build it was made for:
//!
//! * `schema`: the layout of this file. Another schema is not read.
//! * `rules`: [`RULES`], bumped by whoever changes a probe, a parser or the self-test script. A record made under older rules is ignored
//!   and the probes run again.
//! * the key: the exe's SHA-256, size and modification time (ns), and `control_digest`, the SHA-256 over the control's `.py` files the
//!   self-test imported (their names are in `control.files`). Any difference means the build is not the one that was probed.
//! * each model entry: its file name, size and modification time, and the build's backend. The control reads a native pack by its
//!   name and asks its rules with the backend, so a renamed file or another backend is asked again rather than reusing an old answer.
//!
//! The exe's SHA-256 is not computed again when it is already known: a build installed from a trusted download has it in its install
//! manifest ([`crate::build_manifest`]); any other build is hashed once and the record keeps the answer (the size and the time guard it).
//!
//! [`crate::build_manifest`] skips this file (and its temporary name) when it lists a folder, so writing it never makes a build that was
//! checked against its manifest fail the check. The record is written by temporary file and rename, so a reader sees the old file or the
//! new one. It has the same trust as the manifest: someone who can rewrite the library can rewrite it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::types::InstalledBuild;

use super::{Cap, Evidence, Tri};

pub const RECORD_FILE: &str = "plinth-caps.json";
const SCHEMA: u32 = 1;
/// Bumped when a probe, a parser or the control self-test script changes what it asks or how it reads the answer. A record with an
/// older number is ignored and the probes run again.
pub const RULES: u32 = 6;

/// Is `rel` (a path inside a build folder, with `/`) the record or the temporary file it is written through? The manifest does not list
/// either.
pub fn is_record_name(rel: &str) -> bool {
    rel == RECORD_FILE || (rel.starts_with("plinth-caps.json.") && rel.ends_with(".tmp"))
}

/// What a probe found out about one capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub cap: Cap,
    pub state: Tri,
    pub evidence: Evidence,
    /// `utc_iso`, when it was found.
    pub at: String,
}

/// The build the record was made for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    pub exe_sha256: String,
    pub exe_size: u64,
    pub exe_mtime_ns: u64,
    /// SHA-256 over the control files named in [`ControlRecord::files`]; `None` when the build has no control tree to ask.
    pub control_digest: Option<String>,
}

/// What became of the control self-test.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ControlRecord {
    /// `ran`, `not_available` (the build has no Python or control folder yet) or `failed` (it was run and gave no answer; `error` says why).
    pub state: String,
    pub python: Option<String>,
    pub error: Option<String>,
    /// The control's `.py` files the digest covers, relative to the control folder, with `/`.
    pub files: Vec<String>,
}

/// What `exe --features` said: the build-level question that needs no model file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeaturesRecord {
    /// `true` when the engine printed a `features ` line; its facts are among the record's observations and its raw words in `raw`.
    pub asked: bool,
    /// Why it could not be asked, when `asked` is false.
    pub why: Option<String>,
    pub at: String,
}

/// What `exe --info <model> --kv` and the control said about one model file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRecord {
    /// The file's name when it was asked about: the control reads a pack by its name, so a rename asks again.
    pub file: String,
    /// Size and modification time of the model file when it was asked about: a file that changed is asked again.
    pub size: u64,
    pub mtime_ns: u64,
    /// The build's backend when the control was asked: a backend-aware control can answer differently on another one.
    #[serde(default)]
    pub backend: String,
    pub asked: bool,
    pub why: Option<String>,
    pub observations: Vec<Observation>,
    pub raw: BTreeMap<String, String>,
    pub at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub schema: u32,
    pub rules: u32,
    pub written_at: String,
    pub key: Key,
    pub control: ControlRecord,
    /// The build-level observations: the control self-test and the facts the engine printed when it started.
    pub observations: Vec<Observation>,
    /// The raw `key=value` words of the engine's `--features` and start-up lines (`loop`, `dflash2`, `version`, ...).
    #[serde(default)]
    pub raw: BTreeMap<String, String>,
    /// The answer to `--features`; `None` when the build was not asked (only a Strata build is).
    #[serde(default)]
    pub features: Option<FeaturesRecord>,
    /// Per model, by content id; a record is reused only while its file name, size, time and the build's backend still match.
    #[serde(default)]
    pub models: BTreeMap<String, ModelRecord>,
    /// The CUDA architectures the build's kernels were compiled for ([`crate::cuda_arch`]), read once from the build's own metadata or
    /// its fatbin: `None` when the build states none. A record written before this field existed has none either, and a reader reads
    /// the build's files again — the field is optional, so those records stay valid (no [`RULES`] bump for a warning-only fact).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cuda: Option<crate::cuda_arch::Target>,
}

impl Record {
    pub fn new(key: Key, control: ControlRecord) -> Self {
        Self {
            schema: SCHEMA,
            rules: RULES,
            written_at: crate::library::utc_iso(std::time::SystemTime::now()),
            key,
            control,
            observations: Vec::new(),
            raw: BTreeMap::new(),
            features: None,
            models: BTreeMap::new(),
            cuda: None,
        }
    }

    /// A record with nothing in it, for a build whose exe cannot be read.
    pub fn empty() -> Self {
        Self::new(
            Key { exe_sha256: String::new(), exe_size: 0, exe_mtime_ns: 0, control_digest: None },
            ControlRecord { state: "not_available".into(), python: None, error: None, files: Vec::new() },
        )
    }
}

/// The exe's modification time as nanoseconds since 1970 (0 for a time before it).
pub fn mtime_ns(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos() as u64).unwrap_or(0)
}

/// What the build's exe is now, without hashing it unless the install manifest does not say.
#[derive(Debug, Clone)]
pub struct Now {
    pub exe_size: u64,
    pub exe_mtime_ns: u64,
    /// The exe's SHA-256 from the install manifest, when the build has one that names this exe with this size.
    pub manifest_sha256: Option<String>,
}

impl Now {
    /// `None` (with a note) when the exe cannot be read.
    pub fn of(build: &InstalledBuild, notes: &mut Vec<String>) -> Option<Now> {
        let meta = match std::fs::metadata(&build.server_exe) {
            Ok(m) => m,
            Err(e) => {
                notes.push(format!("{} cannot be read ({e}), so nothing is known about this build", build.server_exe.display()));
                return None;
            }
        };
        Some(Now { exe_size: meta.len(), exe_mtime_ns: mtime_ns(&meta), manifest_sha256: manifest_sha256(build, meta.len()) })
    }

    /// The exe's SHA-256: the manifest's, or the file hashed (once; a record keeps it).
    pub fn sha256(&self, build: &InstalledBuild, notes: &mut Vec<String>) -> String {
        if let Some(s) = &self.manifest_sha256 {
            return s.clone();
        }
        match crate::download::sha256_file(&build.server_exe) {
            Ok(s) => s,
            Err(e) => {
                notes.push(format!("{} could not be hashed ({e})", build.server_exe.display()));
                String::new()
            }
        }
    }
}

/// The SHA-256 the install manifest of the build lists for its exe, if the manifest is there, parses, and lists a file of that path and size.
fn manifest_sha256(build: &InstalledBuild, size: u64) -> Option<String> {
    let rel = build.server_exe.strip_prefix(&build.root).ok()?.to_string_lossy().replace('\\', "/");
    match crate::build_manifest::read(&build.root) {
        crate::build_manifest::ManifestState::Present(m) => m.files.iter().find(|f| f.path == rel && f.size == size).map(|f| f.sha256.clone()),
        _ => None,
    }
}

/// The SHA-256 over `files` (relative to `dir`, in the order given): each file's name, length and bytes. `None` when `files` is empty or a
/// file cannot be read, which makes a record that named it stale.
pub fn control_digest(dir: &Path, files: &[String]) -> Option<String> {
    use sha2::{Digest, Sha256};
    if files.is_empty() {
        return None;
    }
    let mut h = Sha256::new();
    for rel in files {
        let bytes = std::fs::read(dir.join(rel)).ok()?;
        h.update(rel.as_bytes());
        h.update([0u8]);
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(&bytes);
    }
    Some(hex::encode(h.finalize()))
}

/// The control folder and Python of a build, when it has both.
pub fn control_of(build: &InstalledBuild) -> Option<(PathBuf, PathBuf)> {
    let python = build.components.get("python").filter(|p| p.is_file())?.clone();
    let control = build.components.get("control_dir").filter(|p| p.is_dir())?.clone();
    Some((python, control))
}

/// The record of `build` when there is one that is still valid for it, else `None` (with a note when a file is there and is not used).
pub fn read_valid(build: &InstalledBuild, now: &Now, notes: &mut Vec<String>) -> Option<Record> {
    let path = build.root.join(RECORD_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            notes.push(format!("{RECORD_FILE} cannot be read ({e}); the build is probed again"));
            return None;
        }
    };
    let rec: Record = match serde_json::from_slice(&bytes) {
        Ok(r) => r,
        Err(e) => {
            notes.push(format!("{RECORD_FILE} is not a record this Plinth reads ({e}); the build is probed again"));
            return None;
        }
    };
    stale_reason(build, now, &rec).map_or(Some(rec), |why| {
        notes.push(format!("{RECORD_FILE} is out of date ({why}); the build is probed again"));
        None
    })
}

/// Why `rec` does not hold for the build as it is now, or `None` when it does.
pub fn stale_reason(build: &InstalledBuild, now: &Now, rec: &Record) -> Option<String> {
    if rec.schema != SCHEMA {
        return Some(format!("schema {} is not {SCHEMA}", rec.schema));
    }
    if rec.rules < RULES {
        return Some(format!("it was made under rules {}, and the rules are {RULES} now", rec.rules));
    }
    if rec.key.exe_sha256.is_empty() {
        return Some("it has no exe SHA-256".into());
    }
    if rec.key.exe_size != now.exe_size {
        return Some("the exe's size changed".into());
    }
    if rec.key.exe_mtime_ns != now.exe_mtime_ns {
        return Some("the exe's modification time changed".into());
    }
    if let Some(sha) = &now.manifest_sha256 {
        if *sha != rec.key.exe_sha256 {
            return Some("the exe's SHA-256 is not the one the install manifest lists".into());
        }
    }
    let available = control_of(build);
    match (rec.control.state.as_str(), &available) {
        ("not_available", Some(_)) => return Some("the build has a Python and a control folder now".into()),
        ("ran" | "failed", None) => return Some("the control folder or its Python is gone".into()),
        _ => {}
    }
    if let Some((_, dir)) = &available {
        if rec.control.state != "not_available" && control_digest(dir, &rec.control.files) != rec.key.control_digest {
            return Some("a control file the self-test imported changed".into());
        }
    }
    None
}

/// Writes `rec` to `<dir>/plinth-caps.json` through a temporary file in the same folder and a rename.
pub fn write(dir: &Path, rec: &Record) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = dir.join(format!("{RECORD_FILE}.{}.{}.tmp", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)));
    let body = serde_json::to_vec_pretty(rec).map_err(std::io::Error::other)?;
    let put = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        drop(f);
        crate::fsretry::rename(&tmp, &dir.join(RECORD_FILE))
    };
    let r = put();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r
}
