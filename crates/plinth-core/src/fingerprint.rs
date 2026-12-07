//! Build stamps for derived artifacts.
//!
//! A derived artifact (a Strata `trunk40*.gguf` / `packs/*`, a Basalt `.basalt`, a converted
//! cache) is only valid for the exact inputs it was built from. The stamp records them:
//!
//! ```text
//! fingerprint = SHA-256( canonical JSON of {
//!     engine_id, engine_version, format_version,
//!     prep_flags (sorted),
//!     sources: [{role, sha256}] (sorted by role)
//! } )
//! ```
//!
//! "Canonical" here means: object keys in lexicographic order, no whitespace, strings escaped
//! by `serde_json`. The struct field order below is that order; a golden test pins the result.
//!
//! `check` never reports an artifact as usable unless it is [`Status::Fresh`].

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::hash::{is_valid_sha256, sha256_bytes};
use crate::manifest::ManifestFile;

pub const STAMP_FILE: &str = "build_stamp.json";
pub const STAMP_VERSION: u32 = 1;

/// One source file. `role` is a label unique within a stamp, for example
/// `weights:UD-Q4_K_XL/model-00001-of-00002.gguf` or `tool:convert.py`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceInput {
    pub role: String,
    pub sha256: String,
}

impl SourceInput {
    pub fn new(role: impl Into<String>, sha256: impl Into<String>) -> Self {
        SourceInput { role: role.into(), sha256: sha256.into() }
    }

    /// Source entry for a manifest file: role label is `<role>:<path>`.
    pub fn from_manifest(file: &ManifestFile) -> Self {
        SourceInput::new(format!("{}:{}", file.role.as_str(), file.path), file.sha256.clone())
    }
}

/// Everything a derived artifact depends on. Field order is the canonical key order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inputs {
    pub engine_id: String,
    /// Release version or commit of the engine or converter that produced the artifact.
    pub engine_version: String,
    /// Version of the artifact format Plinth expects; bump to invalidate every old stamp.
    pub format_version: u32,
    /// Flags that change the output. Each entry is one opaque string such as `--ctx=4096`.
    pub prep_flags: Vec<String>,
    pub sources: Vec<SourceInput>,
}

impl Inputs {
    /// Sorted copy, with duplicates and malformed hashes rejected.
    pub fn normalized(&self) -> Result<Inputs> {
        if self.engine_id.trim().is_empty() {
            return Err(Error::InvalidInputs("engine_id is empty".into()));
        }
        let mut n = self.clone();
        n.prep_flags.sort();
        n.sources.sort_by(|a, b| a.role.cmp(&b.role));
        for w in n.sources.windows(2) {
            if w[0].role == w[1].role {
                return Err(Error::InvalidInputs(format!("source role {:?} appears twice", w[0].role)));
            }
        }
        for s in &n.sources {
            if !is_valid_sha256(&s.sha256) {
                return Err(Error::InvalidInputs(format!(
                    "source {:?}: sha256 {:?} is not 64 lowercase hex characters",
                    s.role, s.sha256
                )));
            }
        }
        Ok(n)
    }

    pub fn canonical_json(&self) -> Result<Vec<u8>> {
        let n = self.normalized()?;
        Ok(serde_json::to_vec(&n).expect("plain data serializes"))
    }

    pub fn fingerprint(&self) -> Result<String> {
        Ok(sha256_bytes(&self.canonical_json()?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRef {
    /// Relative to the stamp directory, or absolute.
    pub path: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub stamp_version: u32,
    pub fingerprint: String,
    pub inputs: Inputs,
    /// Output files recorded with their size at build time. `check` compares sizes only.
    #[serde(default)]
    pub artifacts: Vec<ArtifactRef>,
    pub created_unix: u64,
    /// Named rules the artifact was accepted by, for example the version of the checks it passed (`verify_rule`). Not part of the
    /// fingerprint: the same inputs keep the same folder, and the rule says whether the checks that passed are the current ones.
    /// Absent in a stamp made before the rule existed, which is not the same as a rule that matches.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rules: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    FormatVersion { old: u32, new: u32 },
    EngineId { old: String, new: String },
    EngineVersion { old: String, new: String },
    PrepFlags { old: Vec<String>, new: Vec<String> },
    SourceChanged { role: String, old: String, new: String },
    SourceAdded { role: String, new: String },
    SourceRemoved { role: String, old: String },
    ArtifactMissing { path: String },
    ArtifactSizeChanged { path: String, old: u64, new: u64 },
    StampUnreadable { reason: String },
    StampUnsupported { version: u32 },
    /// The stamp's recorded fingerprint does not match its recorded inputs.
    StampInconsistent,
}

impl std::fmt::Display for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Change::FormatVersion { old, new } => write!(f, "format_version {old} -> {new}"),
            Change::EngineId { old, new } => write!(f, "engine_id {old} -> {new}"),
            Change::EngineVersion { old, new } => write!(f, "engine_version {old} -> {new}"),
            Change::PrepFlags { old, new } => write!(f, "prep_flags {old:?} -> {new:?}"),
            Change::SourceChanged { role, old, new } => write!(f, "source {role}: {old} -> {new}"),
            Change::SourceAdded { role, new } => write!(f, "source {role} added ({new})"),
            Change::SourceRemoved { role, old } => write!(f, "source {role} removed (was {old})"),
            Change::ArtifactMissing { path } => write!(f, "artifact {path} is missing"),
            Change::ArtifactSizeChanged { path, old, new } => {
                write!(f, "artifact {path} size {old} -> {new}")
            }
            Change::StampUnreadable { reason } => write!(f, "stamp unreadable: {reason}"),
            Change::StampUnsupported { version } => write!(f, "stamp version {version} unsupported"),
            Change::StampInconsistent => write!(f, "stamp fingerprint does not match its recorded inputs"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Stamp present and equal to the expected inputs; artifacts present with recorded sizes.
    Fresh { fingerprint: String },
    /// A stamp exists but the artifact must not be used. `changes` is never empty.
    Stale { changes: Vec<Change> },
    /// No `build_stamp.json` in the directory.
    Missing,
}

impl Status {
    /// The only status under which the artifact may be used.
    pub fn usable(&self) -> bool {
        matches!(self, Status::Fresh { .. })
    }
}

/// Write `<dir>/build_stamp.json` for the artifacts built from `inputs`.
///
/// `artifacts` are existing files (relative to `dir`, or absolute); their sizes are recorded.
pub fn write_stamp(dir: &Path, inputs: &Inputs, artifacts: &[PathBuf]) -> Result<Stamp> {
    write_stamp_with(dir, inputs, artifacts, BTreeMap::new())
}

/// [`write_stamp`] that also records the `rules` the artifact was accepted by.
pub fn write_stamp_with(dir: &Path, inputs: &Inputs, artifacts: &[PathBuf], rules: BTreeMap<String, String>) -> Result<Stamp> {
    let normalized = inputs.normalized()?;
    let fingerprint = normalized.fingerprint()?;
    let mut refs = Vec::new();
    for a in artifacts {
        let full = dir.join(a);
        let meta = fs::metadata(&full).at(&full)?;
        if !meta.is_file() {
            return Err(Error::NotAFile { path: full });
        }
        refs.push(ArtifactRef { path: a.to_string_lossy().replace('\\', "/"), size: meta.len() });
    }
    refs.sort_by(|a, b| a.path.cmp(&b.path));
    let stamp = Stamp {
        stamp_version: STAMP_VERSION,
        fingerprint,
        inputs: normalized,
        artifacts: refs,
        created_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
        rules,
    };

    fs::create_dir_all(dir).at(dir)?;
    let path = dir.join(STAMP_FILE);
    let tmp = dir.join(format!("{STAMP_FILE}.tmp"));
    let data = serde_json::to_vec_pretty(&stamp).expect("plain data serializes");
    {
        let mut f = fs::File::create(&tmp).at(&tmp)?;
        f.write_all(&data).at(&tmp)?;
        f.sync_all().at(&tmp)?;
    }
    fs::rename(&tmp, &path).at(&path)?;
    Ok(stamp)
}

/// The stamp in `dir`, as written; `None` when there is none or it cannot be read.
pub fn read_stamp(dir: &Path) -> Option<Stamp> {
    serde_json::from_slice(&fs::read(dir.join(STAMP_FILE)).ok()?).ok()
}

/// Compare the stamp in `dir` against the inputs the artifact is about to be used with.
///
/// Errors only when `expected` itself is invalid. Every problem with the stamp or the
/// artifacts becomes a `Stale` status.
pub fn check(dir: &Path, expected: &Inputs) -> Result<Status> {
    let expected = expected.normalized()?;
    let expected_fp = expected.fingerprint()?;
    let path = dir.join(STAMP_FILE);

    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Status::Missing),
        Err(e) => return Ok(stale(Change::StampUnreadable { reason: e.to_string() })),
    };
    let stamp: Stamp = match serde_json::from_slice(&bytes) {
        Ok(s) => s,
        Err(e) => return Ok(stale(Change::StampUnreadable { reason: e.to_string() })),
    };
    if stamp.stamp_version != STAMP_VERSION {
        return Ok(stale(Change::StampUnsupported { version: stamp.stamp_version }));
    }

    let mut changes = Vec::new();

    match stamp.inputs.fingerprint() {
        Ok(fp) if fp == stamp.fingerprint => {}
        _ => changes.push(Change::StampInconsistent),
    }

    let old = match stamp.inputs.normalized() {
        Ok(n) => n,
        Err(_) => {
            changes.push(Change::StampInconsistent);
            return Ok(Status::Stale { changes });
        }
    };
    diff_inputs(&old, &expected, &mut changes);

    for a in &stamp.artifacts {
        let full = dir.join(&a.path);
        match fs::metadata(&full) {
            Ok(m) if m.is_file() => {
                if m.len() != a.size {
                    changes.push(Change::ArtifactSizeChanged { path: a.path.clone(), old: a.size, new: m.len() });
                }
            }
            _ => changes.push(Change::ArtifactMissing { path: a.path.clone() }),
        }
    }

    if changes.is_empty() && stamp.fingerprint != expected_fp {
        changes.push(Change::StampInconsistent);
    }
    Ok(if changes.is_empty() {
        Status::Fresh { fingerprint: expected_fp }
    } else {
        Status::Stale { changes }
    })
}

fn stale(c: Change) -> Status {
    Status::Stale { changes: vec![c] }
}

fn diff_inputs(old: &Inputs, new: &Inputs, out: &mut Vec<Change>) {
    if old.format_version != new.format_version {
        out.push(Change::FormatVersion { old: old.format_version, new: new.format_version });
    }
    if old.engine_id != new.engine_id {
        out.push(Change::EngineId { old: old.engine_id.clone(), new: new.engine_id.clone() });
    }
    if old.engine_version != new.engine_version {
        out.push(Change::EngineVersion { old: old.engine_version.clone(), new: new.engine_version.clone() });
    }
    if old.prep_flags != new.prep_flags {
        out.push(Change::PrepFlags { old: old.prep_flags.clone(), new: new.prep_flags.clone() });
    }
    // Both lists are sorted by role: merge-walk.
    let (mut i, mut j) = (0, 0);
    while i < old.sources.len() || j < new.sources.len() {
        match (old.sources.get(i), new.sources.get(j)) {
            (Some(o), Some(n)) if o.role == n.role => {
                if o.sha256 != n.sha256 {
                    out.push(Change::SourceChanged { role: o.role.clone(), old: o.sha256.clone(), new: n.sha256.clone() });
                }
                i += 1;
                j += 1;
            }
            (Some(o), Some(n)) if o.role < n.role => {
                out.push(Change::SourceRemoved { role: o.role.clone(), old: o.sha256.clone() });
                i += 1;
            }
            (Some(_), Some(n)) => {
                out.push(Change::SourceAdded { role: n.role.clone(), new: n.sha256.clone() });
                j += 1;
            }
            (Some(o), None) => {
                out.push(Change::SourceRemoved { role: o.role.clone(), old: o.sha256.clone() });
                i += 1;
            }
            (None, Some(n)) => {
                out.push(Change::SourceAdded { role: n.role.clone(), new: n.sha256.clone() });
                j += 1;
            }
            (None, None) => break,
        }
    }
}
