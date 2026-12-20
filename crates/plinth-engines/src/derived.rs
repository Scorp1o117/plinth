//! Derived artifacts of the Qwen4 engines (Strata trunk and pack, PolyStrata tokenizer, Basalt
//! pack) in the library, each in a folder carrying a `plinth-core` build stamp.
//!
//! Layout: `<library>/derived/<engine>/<kind>-<fingerprint[..16]>/` with `build_stamp.json`. The
//! folder name is derived from the stamp's inputs, so a changed input finds no folder and the
//! adapter reports "needs conversion" instead of using an old file.
//!
//! The prototype already built these files. [`adopt`] brings them in without reconverting: it
//! hardlinks the outputs, checks them against the sizes and SHA-256 the prototype recorded in its
//! `ready.json`, compares the identity the prototype recorded with the identity computed from
//! today's files, and writes the stamp only when both agree. Any difference is returned as an
//! error that names it, and nothing is stamped.

use std::io::Write;
use std::path::{Path, PathBuf};

use plinth_core::fingerprint::{self, Inputs, Status};
use plinth_core::hash::sha256_file;
use serde_json::Value;

use crate::adapter::{Progress, ProgressEvent};
use crate::error::{Error, IoContext, Result};
use crate::library::{utc_iso, Library};
use crate::types::EngineId;

/// The prototype's `ready.json` of one derived artifact.
#[derive(Debug, Clone)]
pub struct Ready {
    pub path: PathBuf,
    pub json: Value,
    /// When the prototype finished the artifact, in ms since the Unix epoch.
    pub prepared_ms: Option<i64>,
}

impl Ready {
    pub fn load(path: &Path) -> Result<Ready> {
        let bytes = std::fs::read(path).at(path)?;
        let json: Value = serde_json::from_slice(&bytes).map_err(|source| Error::Json { path: path.to_path_buf(), source })?;
        let prepared_ms = json.get("preparedAt").and_then(Value::as_str).and_then(parse_iso_ms);
        Ok(Ready { path: path.to_path_buf(), json, prepared_ms })
    }

    pub fn dir(&self) -> &Path {
        self.path.parent().unwrap_or(Path::new("."))
    }

    pub fn get(&self, pointer: &str) -> Option<&Value> {
        self.json.pointer(pointer)
    }

    pub fn str_at(&self, pointer: &str) -> Option<&str> {
        self.get(pointer).and_then(Value::as_str)
    }
}

/// `2026-12-06T03:53:14.991Z` -> milliseconds since the Unix epoch.
pub fn parse_iso_ms(s: &str) -> Option<i64> {
    let s = s.strip_suffix('Z')?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (d.next()?.parse().ok()?, d.next()?.parse().ok()?, d.next()?.parse().ok()?);
    let (hms, frac) = time.split_once('.').unwrap_or((time, "0"));
    let mut t = hms.split(':');
    let (h, mi, sec): (i64, i64, i64) = (t.next()?.parse().ok()?, t.next()?.parse().ok()?, t.next()?.parse().ok()?);
    let ms: i64 = format!("{:0<3}", &frac[..frac.len().min(3)]).parse().ok()?;
    // days from civil (Howard Hinnant)
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + h) * 60 + mi) * 60_000 + sec * 1000 + ms)
}

/// The file's modification time in milliseconds, rounded up: a record dated at that millisecond or later was made after the file
/// last changed, with no half-millisecond left over in which it could have changed again.
pub fn mtime_ms(p: &Path) -> Option<i64> {
    let t = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(t.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos().div_ceil(1_000_000) as i64)
}

/// `<library>/derived/<engine>/<kind>-<first 16 hex of the fingerprint>`
pub fn derived_dir(lib: &Library, engine: EngineId, kind: &str, inputs: &Inputs) -> Result<PathBuf> {
    let fp = inputs.fingerprint().map_err(|e| Error::Unsupported(format!("invalid stamp inputs: {e}")))?;
    Ok(lib.root().join("derived").join(engine.as_str()).join(format!("{kind}-{}", &fp[..16])))
}

/// The folder for these inputs and what its stamp says about it.
pub fn lookup(lib: &Library, engine: EngineId, kind: &str, expected: &Inputs) -> Result<(PathBuf, Status)> {
    let dir = derived_dir(lib, engine, kind, expected)?;
    // An identity with a preview of a model file's content (path, size and time, see `qwen4::file_identity`) finds nothing:
    // no stamp is reused for content nobody has hashed.
    if expected.sources.iter().any(|s| s.role.starts_with(crate::qwen4::UNHASHED)) {
        return Ok((dir, Status::Missing));
    }
    let st = fingerprint::check(&dir, expected).map_err(|e| Error::Unsupported(format!("stamp check failed: {e}")))?;
    Ok((dir, st))
}

/// Human-readable lines for every difference between two identities (empty when equal).
pub fn diff(recorded: &Inputs, expected: &Inputs) -> Vec<String> {
    let (Ok(a), Ok(b)) = (recorded.normalized(), expected.normalized()) else {
        return vec!["an identity is invalid".into()];
    };
    let mut out = Vec::new();
    if a.engine_id != b.engine_id {
        out.push(format!("engine: recorded {:?}, now {:?}", a.engine_id, b.engine_id));
    }
    if a.engine_version != b.engine_version {
        out.push(format!("engine/control version: recorded {:?}, now {:?}", a.engine_version, b.engine_version));
    }
    if a.format_version != b.format_version {
        out.push(format!("format version: recorded {}, now {}", a.format_version, b.format_version));
    }
    if a.prep_flags != b.prep_flags {
        out.push(format!("preparation settings: recorded {:?}, now {:?}", a.prep_flags, b.prep_flags));
    }
    for s in &a.sources {
        match b.sources.iter().find(|x| x.role == s.role) {
            None => out.push(format!("{} was recorded but is not an input now", s.role)),
            Some(n) if n.sha256 != s.sha256 => out.push(format!("{}: recorded {}, now {}", s.role, s.sha256, n.sha256)),
            Some(_) => {}
        }
    }
    for n in &b.sources {
        if !a.sources.iter().any(|x| x.role == n.role) {
            out.push(format!("{} is an input now but was not recorded", n.role));
        }
    }
    out
}

/// How a source file was confirmed.
#[derive(Debug, Clone)]
pub struct Confirmation {
    pub role: String,
    pub sha256: String,
    /// Plain-language basis: "size and recorded hash match the published file, record is newer than the file" or "re-hashed".
    pub how: String,
    /// The size and modification time of the file as they were when Plinth hashed it here. `None` when the confirmation rests on
    /// a hash recorded by something else: only a hash Plinth computed itself is recorded as the file's digest.
    pub hashed_at: Option<(u64, i64)>,
}

/// Confirms that `path` is the published file whose `size` and `accepted` digests are given: one file can have more than one
/// accepted digest (shard 1 of UD-Q4_K_XL before and after the 2026-12-07 MTP re-upload), and any of them is that file.
///
/// The recorded hash (from the prototype's `ready.json`) is accepted when: the size equals the
/// published size, the recorded hash is one of the accepted ones, and the record was written after the file was
/// last modified (so the record describes this file's current bytes). In every other case the
/// file is hashed again. A hash that is none of them is an error: the file is not the one the
/// artifact was built from, and nothing is stamped. The returned digest is the one the file has.
pub fn confirm_source(role: &str, path: &Path, size: u64, accepted: &[&str], recorded_sha: Option<&str>, ready: &Ready, sink: &dyn Progress) -> Result<Confirmation> {
    let have = std::fs::metadata(path).at(path)?.len();
    if have != size {
        return Err(Error::Unsupported(format!(
            "{role}: {} is {have} bytes, the published file is {size} bytes; identity not confirmed, nothing stamped.",
            path.display()
        )));
    }
    let known = |sha: &str| accepted.iter().copied().find(|a| a.eq_ignore_ascii_case(sha));
    let covered = match (recorded_sha, ready.prepared_ms, mtime_ms(path)) {
        (Some(r), Some(prepared), Some(modified)) => known(r).is_some() && prepared >= modified,
        _ => false,
    };
    if let (true, Some(r)) = (covered, recorded_sha) {
        return Ok(Confirmation {
            role: role.into(),
            sha256: known(r).unwrap_or(r).into(),
            how: "size matches the published file; the recorded hash equals the published hash and the record is newer than the file".into(),
            hashed_at: None,
        });
    }
    let why = match recorded_sha {
        None => "no hash recorded".to_string(),
        Some(r) if known(r).is_none() => format!("recorded hash {r} differs from the published one"),
        Some(_) => "the file was modified after the record was written".into(),
    };
    sink.event(ProgressEvent { task: format!("hash {role}"), done_bytes: 0, total_bytes: Some(have), message: Some(why.clone()) });
    let before = crate::model_digest::stat(path);
    let (sha, _) = sha256_file(path).map_err(|e| Error::Unsupported(format!("could not hash {}: {e}", path.display())))?;
    if known(&sha).is_none() {
        return Err(Error::Unsupported(format!(
            "{role}: {} hashes to {sha}, the published file has {}; identity not confirmed, nothing stamped.",
            path.display(),
            accepted.join(" or ")
        )));
    }
    Ok(Confirmation { role: role.into(), sha256: sha, how: format!("re-hashed ({why}); equals the published hash"), hashed_at: before })
}

/// One output file of an artifact.
#[derive(Debug, Clone)]
pub struct OutFile {
    pub from: PathBuf,
    /// Relative to the derived folder.
    pub rel: PathBuf,
    pub size: u64,
    /// Recorded SHA-256, if the record has one.
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct AdoptReport {
    pub dir: PathBuf,
    pub fingerprint: String,
    pub files: usize,
    pub bytes: u64,
    pub hashed_bytes: u64,
    /// True when the stamped folder was already there and fresh.
    pub already_present: bool,
    pub notes: Vec<String>,
}

/// Errors, naming every difference, unless the recorded identity equals the current one. Cheap:
/// call it before hashing anything.
pub fn require_same_identity(engine: EngineId, kind: &str, ready: &Ready, recorded: &Inputs, expected: &Inputs) -> Result<()> {
    let differences = diff(recorded, expected);
    if differences.is_empty() {
        return Ok(());
    }
    Err(Error::Unsupported(format!(
        "The {} {kind} in {} was built from a different identity than the files in use now, so it is not stamped: {}",
        engine.label(),
        ready.dir().display(),
        differences.join("; ")
    )))
}

/// Names Plinth writes itself at the root of every derived folder. An output with one of these as
/// its first path component would be hardlinked and then overwritten through the link, or would
/// collide with an existing note/stamp/record.
fn is_plinth_metadata_name(part: &str) -> bool {
    ["adopted.json", "prototype-ready.json", plinth_core::fingerprint::STAMP_FILE, "build_stamp.json.tmp"]
        .iter()
        .any(|name| part.eq_ignore_ascii_case(name))
}

/// Every output must be a plain relative path below the derived folder: no `..`, no root and no
/// drive prefix, so a record cannot link or stamp outside the folder Plinth owns. The root-level
/// names Plinth writes itself are reserved and refused before anything is created.
fn validate_artifact_rel(rel: &Path) -> Result<()> {
    let mut parts = 0usize;
    let mut first: Option<&std::ffi::OsStr> = None;
    for c in rel.components() {
        match c {
            std::path::Component::Normal(name) => {
                if parts == 0 {
                    first = Some(name);
                }
                parts += 1;
            }
            _ => {
                return Err(Error::Unsupported(format!(
                    "Output path {} is not a plain relative path inside the derived folder; nothing stamped.",
                    rel.display()
                )));
            }
        }
    }
    if parts == 0 {
        return Err(Error::Unsupported("An output path is empty; nothing stamped.".into()));
    }
    if first.and_then(|n| n.to_str()).is_some_and(is_plinth_metadata_name) {
        return Err(Error::Unsupported(format!(
            "Output path {} collides with Plinth's metadata file name; nothing stamped.",
            rel.display()
        )));
    }
    Ok(())
}

/// Brings one prototype artifact into the library, stamped. See the module description.
#[allow(clippy::too_many_arguments)]
pub fn adopt(
    lib: &Library,
    engine: EngineId,
    kind: &str,
    recorded: &Inputs,
    expected: &Inputs,
    ready: &Ready,
    outs: &[OutFile],
    verify_hash: bool,
    notes: Vec<String>,
    sink: &dyn Progress,
) -> Result<AdoptReport> {
    require_same_identity(engine, kind, ready, recorded, expected)?;
    let fp = expected.fingerprint().map_err(|e| Error::Unsupported(format!("invalid stamp inputs: {e}")))?;
    let (dir, st) = lookup(lib, engine, kind, expected)?;
    let mut report = AdoptReport { dir: dir.clone(), fingerprint: fp, notes, ..Default::default() };
    if st.usable() {
        report.already_present = true;
        report.files = outs.len();
        report.bytes = outs.iter().map(|o| o.size).sum();
        return Ok(report);
    }
    for o in outs {
        validate_artifact_rel(&o.rel)?;
    }
    // Existing metadata is never overwritten: merging into or repairing a partial folder is the person's call.
    for name in ["prototype-ready.json", plinth_core::fingerprint::STAMP_FILE, "adopted.json"] {
        let existing = dir.join(name);
        if existing.exists() {
            return Err(Error::Unsupported(format!(
                "{} already exists; Plinth does not overwrite an existing file in the derived folder {}; remove that folder and retry, nothing stamped.",
                existing.display(),
                dir.display()
            )));
        }
    }
    let tmp_stamp = dir.join(format!("{}.tmp", plinth_core::fingerprint::STAMP_FILE));
    if tmp_stamp.exists() {
        return Err(Error::Unsupported(format!(
            "{} already exists; Plinth does not overwrite an existing file in the derived folder {}; remove that folder and retry, nothing stamped.",
            tmp_stamp.display(),
            dir.display()
        )));
    }

    // 1. the prototype's files must be what its record says
    let total: u64 = outs.iter().map(|o| o.size).sum();
    let task = format!("verify {} {kind}", engine.as_str());
    let mut done = 0u64;
    for o in outs {
        let len = std::fs::metadata(&o.from).at(&o.from)?.len();
        if len != o.size {
            return Err(Error::Unsupported(format!("{} is {len} bytes, the record says {}; not stamped.", o.from.display(), o.size)));
        }
        if verify_hash {
            let Some(want) = &o.sha256 else {
                return Err(Error::Unsupported(format!("the record has no hash for {}; not stamped.", o.from.display())));
            };
            let (got, _) = sha256_file(&o.from).map_err(|e| Error::Unsupported(format!("could not hash {}: {e}", o.from.display())))?;
            if &got != want {
                return Err(Error::Unsupported(format!("{} hashes to {got}, the record says {want}; not stamped.", o.from.display())));
            }
            report.hashed_bytes += len;
        }
        done += len;
        sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(o.rel.to_string_lossy().into_owned()) });
    }

    // 2. link and 3. stamp; roll back everything this call created when any later step fails.
    // Removing a hardlink only removes the new directory entry; the external source is untouched.
    let body = serde_json::to_vec_pretty(&serde_json::json!({
        "adopted_at": utc_iso(std::time::SystemTime::now()),
        "from": ready.dir(),
        "engine": engine.as_str(),
        "kind": kind,
        "outputs_hash_verified": verify_hash,
        "notes": &report.notes,
    }))
    .expect("json");
    let dir_existed = dir.exists();
    let mut created_files: Vec<PathBuf> = Vec::new();
    let mut created_dirs: Vec<PathBuf> = Vec::new();
    let result: Result<()> = (|| {
        for o in outs {
            let target = dir.join(&o.rel);
            if let Some(p) = target.parent() {
                let mut missing = Vec::new();
                let mut cur = p;
                while !cur.exists() {
                    missing.push(cur.to_path_buf());
                    match cur.parent() {
                        Some(parent) if parent != cur => cur = parent,
                        _ => break,
                    }
                }
                created_dirs.extend(missing);
                std::fs::create_dir_all(p).at(p)?;
            }
            if target.exists() {
                let meta = std::fs::metadata(&target).at(&target)?;
                if !meta.is_file() {
                    return Err(Error::Unsupported(format!("{} already exists and is not a file; remove the folder {} and retry.", target.display(), dir.display())));
                }
                if meta.len() != o.size {
                    return Err(Error::Unsupported(format!("{} already exists with a different size; remove the folder {} and retry.", target.display(), dir.display())));
                }
                // A same-size file is not proof it is the recorded output. With the default full
                // check, only reuse it after its content matches the record's digest; with output
                // hashing explicitly skipped, the size comparison is the check the caller chose.
                if verify_hash {
                    let Some(want) = o.sha256.as_deref() else {
                        return Err(Error::Unsupported(format!(
                            "{} already exists with the recorded size but the record has no hash to confirm it; remove the folder {} and retry.",
                            target.display(),
                            dir.display()
                        )));
                    };
                    let (got, _) = sha256_file(&target).map_err(|e| Error::Unsupported(format!("could not hash existing {}: {e}", target.display())))?;
                    if !got.eq_ignore_ascii_case(want) {
                        return Err(Error::Unsupported(format!(
                            "{} already exists with the recorded size but different content (hashes to {got}, the record says {want}); remove the folder {} and retry.",
                            target.display(),
                            dir.display()
                        )));
                    }
                }
                continue;
            }
            if let Err(e) = std::fs::hard_link(&o.from, &target) {
                return Err(Error::Unsupported(format!(
                    "could not hardlink {} into the library ({e}); the library must be on the same drive. Nothing was copied.",
                    o.from.display()
                )));
            }
            created_files.push(target);
        }
        let copy = dir.join("prototype-ready.json");
        let ready_bytes = std::fs::read(&ready.path).at(&ready.path)?;
        let mut ready_out = std::fs::OpenOptions::new().write(true).create_new(true).open(&copy).at(&copy)?;
        created_files.push(copy.clone());
        ready_out.write_all(&ready_bytes).at(&copy)?;
        ready_out.sync_all().at(&copy)?;

        let normalized = expected.normalized().map_err(|e| Error::Unsupported(format!("invalid stamp inputs: {e}")))?;
        let fingerprint = normalized.fingerprint().map_err(|e| Error::Unsupported(format!("invalid stamp inputs: {e}")))?;
        let mut artifacts = Vec::new();
        for o in outs {
            let full = dir.join(&o.rel);
            let meta = std::fs::metadata(&full).at(&full)?;
            if !meta.is_file() {
                return Err(Error::Unsupported(format!("could not write the stamp: {} is not a regular file", full.display())));
            }
            artifacts.push(plinth_core::fingerprint::ArtifactRef { path: o.rel.to_string_lossy().replace('\\', "/"), size: meta.len() });
        }
        artifacts.sort_by(|a, b| a.path.cmp(&b.path));
        let stamp = plinth_core::fingerprint::Stamp {
            stamp_version: plinth_core::fingerprint::STAMP_VERSION,
            fingerprint,
            inputs: normalized,
            artifacts,
            created_unix: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0),
            rules: std::collections::BTreeMap::new(),
        };
        let stamp_data = serde_json::to_vec_pretty(&stamp).expect("plain data serializes");
        let stamp_path = dir.join(plinth_core::fingerprint::STAMP_FILE);
        let mut stamp_out = std::fs::OpenOptions::new().write(true).create_new(true).open(&stamp_path).at(&stamp_path)?;
        created_files.push(stamp_path.clone());
        stamp_out.write_all(&stamp_data).at(&stamp_path)?;
        stamp_out.sync_all().at(&stamp_path)?;
        let note = dir.join("adopted.json");
        let mut note_out = std::fs::OpenOptions::new().write(true).create_new(true).open(&note).at(&note)?;
        created_files.push(note.clone());
        note_out.write_all(&body).at(&note)?;
        note_out.sync_all().at(&note)?;
        match fingerprint::check(&dir, expected) {
            Ok(Status::Fresh { .. }) => Ok(()),
            other => Err(Error::Unsupported(format!("the stamp written to {} does not check as fresh: {other:?}", dir.display()))),
        }
    })();
    if let Err(e) = result {
        for f in created_files.iter().rev() {
            let _ = std::fs::remove_file(f);
        }
        let _ = std::fs::remove_file(dir.join(format!("{}.tmp", plinth_core::fingerprint::STAMP_FILE)));
        // Remove descendants before their parents even when several outputs created folders.
        created_dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
        for d in &created_dirs {
            let _ = std::fs::remove_dir(d);
        }
        if !dir_existed {
            let _ = std::fs::remove_dir(&dir);
        }
        return Err(e);
    }
    report.files = outs.len();
    report.bytes = total;
    Ok(report)
}

/// One short phrase for a stamp status.
pub fn status_text(st: &Status) -> String {
    match st {
        Status::Fresh { fingerprint } => format!("fresh, stamp {}", &fingerprint[..16]),
        Status::Missing => "missing (needs adopting or converting)".to_string(),
        Status::Stale { changes } => format!("stale: {}", changes.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; ")),
    }
}

/// SHA-256 of each named file below `dir`, in the order given.
pub fn hash_files(dir: &Path, names: &[&str]) -> Result<Vec<(String, String)>> {
    names
        .iter()
        .map(|n| {
            let p = dir.join(n);
            let (sha, _) = sha256_file(&p).map_err(|error| match error {
                plinth_core::Error::Io { path, source } => Error::Io { path, source },
                other => Error::Io { path: p.clone(), source: std::io::Error::other(other.to_string()) },
            })?;
            Ok((n.to_string(), sha))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;
    use plinth_core::fingerprint::SourceInput;

    const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    fn inputs(sha: &str) -> Inputs {
        Inputs {
            engine_id: "strata".into(),
            engine_version: "1".into(),
            format_version: 1,
            prep_flags: vec!["x".into()],
            sources: vec![SourceInput::new("weights:s1", sha)],
        }
    }

    #[test]
    fn iso_times_parse() {
        assert_eq!(parse_iso_ms("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(parse_iso_ms("2026-12-06T17:30:45.123Z"), Some(1_796_578_245_123));
        assert_eq!(parse_iso_ms("2024-02-29T00:00:00Z"), Some(1_709_164_800_000));
        assert_eq!(parse_iso_ms("nonsense"), None);
    }

    fn fixture(t: &Path, body: &[u8]) -> (Ready, Vec<OutFile>) {
        let src = t.join("proto/key");
        std::fs::create_dir_all(src.join("pack")).unwrap();
        std::fs::write(src.join("trunk.gguf"), body).unwrap();
        let sha = plinth_core::hash::sha256_bytes(body);
        let ready = src.join("ready.json");
        std::fs::write(&ready, br#"{"preparedAt":"2026-12-06T00:00:00.000Z"}"#).unwrap();
        let outs = vec![OutFile { from: src.join("trunk.gguf"), rel: PathBuf::from("trunk.gguf"), size: body.len() as u64, sha256: Some(sha) }];
        (Ready::load(&ready).unwrap(), outs)
    }

    #[test]
    fn adopt_links_stamps_and_is_idempotent() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (ready, outs) = fixture(t.path(), b"trunk bytes");
        let inp = inputs(A);
        let r = adopt(&lib, EngineId::Strata, "gguf", &inp, &inp, &ready, &outs, true, vec![], &NoProgress).unwrap();
        assert!(!r.already_present && r.files == 1 && r.hashed_bytes == 11);
        assert!(r.dir.starts_with(lib.root().join("derived/strata")));
        let (dir, st) = lookup(&lib, EngineId::Strata, "gguf", &inp).unwrap();
        assert_eq!(dir, r.dir);
        assert!(st.usable());
        // a hardlink: edits show through, and no extra copy exists
        std::fs::write(dir.join("trunk.gguf"), b"trunk bytes").unwrap();
        assert!(dir.join("prototype-ready.json").is_file());
        let again = adopt(&lib, EngineId::Strata, "gguf", &inp, &inp, &ready, &outs, true, vec![], &NoProgress).unwrap();
        assert!(again.already_present);
        // a different source hash finds no folder: it needs conversion
        let (_, st) = lookup(&lib, EngineId::Strata, "gguf", &inputs(B)).unwrap();
        assert_eq!(st, Status::Missing);
    }

    #[test]
    fn adopt_refuses_a_different_identity_and_stamps_nothing() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (ready, outs) = fixture(t.path(), b"abc");
        let e = adopt(&lib, EngineId::Strata, "gguf", &inputs(A), &inputs(B), &ready, &outs, true, vec![], &NoProgress).unwrap_err().to_string();
        assert!(e.contains("weights:s1") && e.contains("not stamped"), "{e}");
        assert!(!lib.root().join("derived").exists());
    }

    #[test]
    fn adopt_refuses_a_file_that_does_not_match_the_record() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (ready, mut outs) = fixture(t.path(), b"abc");
        outs[0].sha256 = Some(A.into());
        let inp = inputs(A);
        let e = adopt(&lib, EngineId::Strata, "gguf", &inp, &inp, &ready, &outs, true, vec![], &NoProgress).unwrap_err().to_string();
        assert!(e.contains("the record says"), "{e}");
        assert!(!lib.root().join("derived").exists(), "no folder is made before the files check out");
        outs[0].size += 1;
        assert!(adopt(&lib, EngineId::Strata, "gguf", &inp, &inp, &ready, &outs, false, vec![], &NoProgress).is_err());
    }

    #[test]
    fn adopt_refuses_an_output_path_outside_the_derived_folder() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (ready, mut outs) = fixture(t.path(), b"abc");
        outs[0].rel = PathBuf::from("../escaped.gguf");
        let inp = inputs(A);
        let e = adopt(&lib, EngineId::Strata, "gguf", &inp, &inp, &ready, &outs, true, vec![], &NoProgress).unwrap_err().to_string();
        assert!(e.contains("Output path") && e.contains("nothing stamped"), "{e}");
        assert!(!lib.root().join("derived").exists(), "nothing is created for an unsafe output path");
    }

    #[test]
    fn adopt_rolls_back_links_and_created_folders_when_copying_the_record_fails() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let src = t.path().join("proto/key");
        std::fs::create_dir_all(&src).unwrap();
        let a = src.join("a.bin");
        let b = src.join("b.bin");
        std::fs::write(&a, b"first bytes").unwrap();
        std::fs::write(&b, b"second bytes").unwrap();
        let sha = |p: &Path| plinth_core::hash::sha256_file(p).unwrap().0;
        let outs = vec![
            OutFile { from: a.clone(), rel: PathBuf::from("a.bin"), size: 11, sha256: Some(sha(&a)) },
            OutFile { from: b.clone(), rel: PathBuf::from("pack/b.bin"), size: 12, sha256: Some(sha(&b)) },
        ];
        // The record path does not exist, so copying it fails after both hardlinks were made.
        let ready = Ready { path: src.join("missing-ready.json"), json: Value::Null, prepared_ms: None };
        let inp = inputs(A);
        assert!(adopt(&lib, EngineId::Strata, "gguf", &inp, &inp, &ready, &outs, true, vec![], &NoProgress).is_err());
        assert!(!lib.root().join("derived").exists(), "created links and folders are rolled back");
        assert_eq!(std::fs::read(&a).unwrap(), b"first bytes", "source files are untouched");
        assert_eq!(std::fs::read(&b).unwrap(), b"second bytes", "source files are untouched");
    }

    #[test]
    fn source_record_is_trusted_only_when_newer_than_the_file() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("shard.gguf");
        std::fs::write(&f, b"hello").unwrap();
        let sha = plinth_core::hash::sha256_bytes(b"hello");
        let accepted = [sha.as_str()];
        let mut ready = Ready { path: t.path().join("ready.json"), json: Value::Null, prepared_ms: Some(mtime_ms(&f).unwrap() + 1000) };
        let c = confirm_source("weights:s", &f, 5, &accepted, Some(&sha), &ready, &NoProgress).unwrap();
        assert!(c.how.contains("record is newer"), "{}", c.how);
        // record older than the file: hashed again, same answer
        ready.prepared_ms = Some(mtime_ms(&f).unwrap() - 1000);
        let c = confirm_source("weights:s", &f, 5, &accepted, Some(&sha), &ready, &NoProgress).unwrap();
        assert!(c.how.contains("re-hashed") && c.how.contains("modified after"), "{}", c.how);
        // a file with the pinned size but other bytes fails
        std::fs::write(&f, b"HELLO").unwrap();
        assert!(confirm_source("weights:s", &f, 5, &accepted, None, &ready, &NoProgress).unwrap_err().to_string().contains("not confirmed"));
    }

    #[test]
    fn one_file_can_have_more_than_one_accepted_digest() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("shard1.gguf");
        std::fs::write(&f, b"hello").unwrap();
        let sha = plinth_core::hash::sha256_bytes(b"hello");
        let other = "00".repeat(32);
        let accepted = [other.as_str(), sha.as_str()];
        let ready = Ready { path: t.path().join("ready.json"), json: Value::Null, prepared_ms: Some(mtime_ms(&f).unwrap() + 1000) };
        // the record names the second accepted digest: trusted, and the digest the file has is returned
        let c = confirm_source("weights:s", &f, 5, &accepted, Some(&sha), &ready, &NoProgress).unwrap();
        assert_eq!(c.sha256, sha);
        // a recorded digest that is none of them is not trusted: the file is hashed and accepted
        let stranger = "11".repeat(32);
        let c = confirm_source("weights:s", &f, 5, &accepted, Some(&stranger), &ready, &NoProgress).unwrap();
        assert!(c.how.contains("re-hashed"), "{}", c.how);
        assert_eq!(c.sha256, sha);
    }
}
