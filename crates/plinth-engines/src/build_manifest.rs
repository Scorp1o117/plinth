//! What a trusted install put into a build folder, and the check that it is still all there.
//!
//! The first install of a Strata, PolyStrata or Basalt build (by `plinth engine install` or by an update) happens only from a
//! checksum Plinth trusts: the digest api.github.com publishes for the asset, or a checksum pinned in Plinth. Right then the
//! install writes `plinth-build-manifest.json` into the build folder: the upstream source (repo, release tag, every asset with its
//! size and SHA-256) and every file of the folder (path, size, SHA-256).
//!
//! An update that finds the wanted build already in the library does not take its word for it. [`verify`] reads the files again
//! and compares them with the manifest, and [`BuildManifest::check_source`] compares the recorded source with the release the
//! update is about to install. Only when both agree is the build reused; before that nothing in it is started. A build with any
//! difference (a file changed, added or removed), with a manifest that is there but cannot be read or does not verify, or with no
//! manifest at all is never reused: the update installs the release again from the verified download instead.
//!
//! No manifest does not mean "old install": [`read`] tells a missing manifest from one that is present but unusable, and only a
//! build whose install record predates the manifest feature ([`MANIFEST_SINCE`]) may have none. The record is what decides: a
//! record that says a manifest was written (`manifest: true`, written by every trusted install and update since) with no manifest
//! next to it is a fault, and a record time that is not a valid RFC 3339 time proves nothing. That is the one legacy path, for
//! builds installed before Plinth wrote manifests; a folder without a manifest on a newer install record was not installed the way
//! this Plinth installs builds and is refused (a rollback does not start it).
//!
//! The manifest does not defend against someone who can rewrite the whole library (they can rewrite the manifest as well). It
//! answers the question the update has to ask: is this folder still what Plinth installed from that release?

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::assets::Asset;
use crate::download::sha256_file;
use crate::error::{Error, IoContext, Result};
use crate::library::utc_iso;
use crate::types::EngineId;
use crate::update::ChecksumTrust;

pub const MANIFEST_FILE: &str = "plinth-build-manifest.json";
const SCHEMA: u32 = 1;

/// The moment the manifest feature landed: the commit that added this file (`d03b496`). Read from git with
/// `git log -1 --format=%cI d03b496 -- crates/plinth-engines/src/build_manifest.rs`, which says `2026-12-07T13:15:49+08:00`,
/// converted to UTC. It is the real landing time, not that day's midnight: a build installed earlier that day by the previous
/// Plinth is an old install, a build installed after it is not. Compared as a time, never as text.
pub const MANIFEST_SINCE: &str = "2026-12-07T05:15:49Z";

/// One file of the release the build came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamAsset {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

/// Where the build came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upstream {
    /// `owner/name` of the GitHub repository.
    pub repo: String,
    pub release_tag: String,
    pub assets: Vec<UpstreamAsset>,
    /// The weakest source of the checksums of `assets`.
    pub trust: ChecksumTrust,
}

impl Upstream {
    pub fn new(repo: impl Into<String>, release_tag: impl Into<String>, assets: Vec<UpstreamAsset>, trust: ChecksumTrust) -> Self {
        Self { repo: repo.into(), release_tag: release_tag.into(), assets, trust }
    }

    /// The source of a build installed from files whose checksums are pinned in Plinth.
    pub fn pinned(repo: impl Into<String>, release_tag: impl Into<String>, files: &[Asset]) -> Self {
        let assets = files.iter().map(|a| UpstreamAsset { name: a.name.into(), size: a.size, sha256: a.sha256.into() }).collect();
        Self::new(repo, release_tag, assets, ChecksumTrust::Pinned)
    }
}

/// One file of the build folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    /// Relative to the build folder, with `/`.
    pub path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildManifest {
    pub schema: u32,
    pub engine: EngineId,
    pub version: String,
    pub upstream: Upstream,
    pub files: Vec<ManifestFile>,
    pub created_at: String,
}

/// Every regular file below `dir` except the manifest itself and the capability record (`plinth-caps.json`, which Plinth writes after the
/// manifest and which is no part of what was installed). A link or another kind of entry is an error: a build folder holds
/// plain files.
fn list_files(dir: &Path) -> std::result::Result<Vec<(String, std::path::PathBuf)>, String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, std::path::PathBuf)>) -> std::result::Result<(), String> {
        let rd = std::fs::read_dir(dir).map_err(|e| format!("{} cannot be read: {e}", dir.display()))?;
        for e in rd {
            let e = e.map_err(|e| format!("{} cannot be read: {e}", dir.display()))?;
            let path = e.path();
            let ty = e.file_type().map_err(|e| format!("{} cannot be read: {e}", path.display()))?;
            if ty.is_dir() {
                walk(base, &path, out)?;
            } else if ty.is_file() {
                let rel = path.strip_prefix(base).map_err(|e| e.to_string())?.to_string_lossy().replace('\\', "/");
                if rel != MANIFEST_FILE && rel != format!("{MANIFEST_FILE}.tmp") && !crate::caps::record::is_record_name(&rel) {
                    out.push((rel, path));
                }
            } else {
                return Err(format!("{} is a link or another kind of entry, not a file", path.display()));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn describe(dir: &Path) -> std::result::Result<Vec<ManifestFile>, String> {
    let mut files = Vec::new();
    for (rel, path) in list_files(dir)? {
        let size = std::fs::metadata(&path).map_err(|e| format!("{rel} cannot be read: {e}"))?.len();
        let sha256 = sha256_file(&path).map_err(|e| format!("{rel} cannot be read: {e}"))?;
        files.push(ManifestFile { path: rel, size, sha256 });
    }
    Ok(files)
}

/// Records the files now in `dir` and where they came from. Call it when the folder is complete and before anything in it is run.
pub fn write(dir: &Path, engine: EngineId, version: &str, upstream: Upstream) -> Result<()> {
    let files = describe(dir).map_err(Error::Unsupported)?;
    let m = BuildManifest { schema: SCHEMA, engine, version: version.to_string(), upstream, files, created_at: utc_iso(std::time::SystemTime::now()) };
    let path = dir.join(MANIFEST_FILE);
    let tmp = dir.join(format!("{MANIFEST_FILE}.tmp"));
    let payload = serde_json::to_vec_pretty(&m).map_err(|source| Error::Json { path: path.clone(), source })?;
    if let Err(source) = std::fs::write(&tmp, payload).at(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(source);
    }
    if let Err(source) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(Error::Io { path, source });
    }
    Ok(())
}

/// What a build folder's manifest file is. The three cases are told apart because they mean different things: no manifest is an
/// install from before Plinth wrote them (or a folder put there by hand), a manifest that is there but unusable is a folder that
/// claims to be an install of a release and cannot back it up, and only the third is a manifest Plinth can check.
#[derive(Debug, Clone, PartialEq)]
pub enum ManifestState {
    /// The folder has a manifest that parses and has the schema this Plinth writes.
    Present(BuildManifest),
    /// The folder has no manifest file at all.
    Missing,
    /// The manifest file is there but cannot be read, is not valid JSON, or has another schema. The sentence says which.
    Bad(String),
}

/// The manifest of a build folder: missing, present, or present but unusable.
pub fn read(dir: &Path) -> ManifestState {
    let path = dir.join(MANIFEST_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ManifestState::Missing,
        Err(e) => return ManifestState::Bad(format!("the manifest file cannot be read ({e})")),
    };
    let m: BuildManifest = match serde_json::from_slice(&bytes) {
        Ok(m) => m,
        Err(e) => return ManifestState::Bad(format!("the manifest file is not valid JSON ({e})")),
    };
    if m.schema != SCHEMA {
        return ManifestState::Bad(format!("the manifest file says schema {}, and this Plinth writes {SCHEMA}", m.schema));
    }
    ManifestState::Present(m)
}

/// The days in a month of the proleptic Gregorian calendar (`0` for a month that does not exist, which the caller rejects first).
fn days_in_month(year: i64, month: u32) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => 0,
    }
}

/// An RFC 3339 date-time as seconds since the Unix epoch in UTC, or `None` when `text` is not one. `YYYY-MM-DDTHH:MM:SS`, an optional
/// fraction (1 to 9 digits) and `Z` or `±HH:MM`, and every field has to be a real date and time (leap years included, no leap
/// seconds: Plinth's `utc_iso` never writes one). An empty, partial or otherwise malformed text is `None`, never `0`.
pub(crate) fn parse_rfc3339_utc(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    if !b.is_ascii() || b.len() < 20 {
        return None;
    }
    let num = |from: usize, len: usize| -> Option<i64> { text.get(from..from + len)?.parse::<i64>().ok().filter(|_| b[from..from + len].iter().all(u8::is_ascii_digit)) };
    if b[4] != b'-' || b[7] != b'-' || !(b[10] == b'T' || b[10] == b't') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let (year, month, day) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hour, minute, second) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let month_len = days_in_month(year, month as u32);
    if month_len == 0 || day < 1 || day > month_len || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start || i - start > 9 {
            return None;
        }
    }
    let offset = match b.get(i) {
        Some(b'Z') | Some(b'z') => {
            i += 1;
            0
        }
        Some(b'+') | Some(b'-') => {
            let negative = b[i] == b'-';
            if b.get(i + 3) != Some(&b':') {
                return None;
            }
            let (oh, om) = (num(i + 1, 2)?, num(i + 4, 2)?);
            if oh > 23 || om > 59 {
                return None;
            }
            i += 6;
            let seconds = oh * 3600 + om * 60;
            if negative {
                -seconds
            } else {
                seconds
            }
        }
        _ => return None,
    };
    if i != b.len() {
        return None;
    }
    Some(crate::library::days_from_civil(year, month as u32, day as u32) * 86_400 + hour * 3600 + minute * 60 + second - offset)
}

/// The one legacy path: may the build in `dir` have no install manifest because it was installed before Plinth wrote them? Its install
/// record (`engine.json`, written at install time) decides; the missing manifest alone never does.
///
/// * A record with the field (`manifest`; every record written from now on has it: `true` for a trusted install or update, `false`
///   for a folder put in by hand) and a folder without a manifest is not an old install, whatever its time says.
/// * Otherwise `created_at` is parsed as an RFC 3339 time and compared as a time with [`MANIFEST_SINCE`]. An empty, partial or
///   unparsable time is not an old install: text order proves nothing about dates.
/// * Only a record without the field, with a valid time before the feature, is the legacy path.
///
/// `Ok(())` means that path and allows the build to be started without a manifest; `Err` is the reason it is not.
pub fn installed_before_manifests(dir: &Path) -> std::result::Result<(), String> {
    let Some(record) = crate::engine_build::install_record(dir) else {
        return Err("its install record cannot be read, so Plinth cannot tell when it was installed".into());
    };
    match record.manifest {
        Some(true) => return Err("its install record says an install manifest was written, and the folder has none".into()),
        Some(false) => {
            return Err("its install record says it was installed without an install manifest, so it was not an install from before manifests existed".into())
        }
        None => {}
    }
    let Some(at) = parse_rfc3339_utc(&record.created_at) else {
        return Err(format!("the install record time is not a valid RFC 3339 time ({:?})", record.created_at));
    };
    let since = parse_rfc3339_utc(MANIFEST_SINCE).expect("MANIFEST_SINCE is an RFC 3339 time");
    if at < since {
        Ok(())
    } else {
        Err(format!("its install record time {} is not before the manifest feature ({MANIFEST_SINCE})", record.created_at))
    }
}

/// Reads every file of `dir` again and compares it with its manifest. The reason is a sentence for the person, and it names which of
/// the three cases the folder is in (no manifest, a manifest that cannot be used, a folder that differs from its manifest).
pub fn verify(dir: &Path) -> std::result::Result<BuildManifest, String> {
    let m = match read(dir) {
        ManifestState::Present(m) => m,
        ManifestState::Missing => {
            return Err("it has no install manifest (it was installed before manifests existed, or put there by hand), so Plinth cannot tell what is in it.".to_string())
        }
        ManifestState::Bad(why) => return Err(format!("its install manifest is there but cannot be used: {why}.")),
    };
    let now = describe(dir)?;
    let was: BTreeMap<&str, &ManifestFile> = m.files.iter().map(|f| (f.path.as_str(), f)).collect();
    let is: BTreeMap<&str, &ManifestFile> = now.iter().map(|f| (f.path.as_str(), f)).collect();
    if let Some(p) = was.keys().find(|p| !is.contains_key(*p)) {
        return Err(format!("the file {p} is missing; the install manifest lists it."));
    }
    if let Some(p) = is.keys().find(|p| !was.contains_key(*p)) {
        return Err(format!("the file {p} was added; the install manifest does not list it."));
    }
    for (p, f) in &is {
        let w = was[p];
        if w.size != f.size || w.sha256 != f.sha256 {
            return Err(format!("the file {p} was changed (size or SHA-256 differ from the install manifest)."));
        }
    }
    Ok(m)
}

impl BuildManifest {
    /// Does the manifest name this build: the engine and the version its install record names?
    pub fn check_build(&self, engine: EngineId, version: &str) -> std::result::Result<(), String> {
        if self.engine != engine {
            return Err(format!("its manifest is for another engine ({}).", self.engine.label()));
        }
        if self.version != version {
            return Err(format!("its manifest is for version {}, not {version}.", self.version));
        }
        Ok(())
    }

    /// Does the recorded source say this folder is the build of `release_tag` made from exactly `assets` (name, size, SHA-256)?
    pub fn check_source(&self, engine: EngineId, release_tag: &str, assets: &[UpstreamAsset]) -> std::result::Result<(), String> {
        if self.engine != engine {
            return Err(format!("its manifest is for another engine ({}).", self.engine.label()));
        }
        if self.upstream.release_tag != release_tag {
            return Err(format!("its manifest says it came from release {}, not {release_tag}.", self.upstream.release_tag));
        }
        if !self.upstream.trust.is_trusted() {
            return Err("its checksums did not come from GitHub itself or from Plinth's own pins.".into());
        }
        for a in assets {
            if !self.upstream.assets.iter().any(|u| u == a) {
                return Err(format!("it was not made from {} with the size and SHA-256 of this release.", a.name));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("bin")).unwrap();
        std::fs::write(t.path().join("bin").join("e.exe"), b"exe").unwrap();
        std::fs::write(t.path().join("engine.json"), b"{}").unwrap();
        t
    }

    fn up() -> Upstream {
        Upstream::new("o/r", "v1", vec![UpstreamAsset { name: "a.zip".into(), size: 3, sha256: "ab".repeat(32) }], ChecksumTrust::GithubOfficial)
    }

    #[test]
    fn a_folder_that_is_as_recorded_verifies_and_every_difference_is_named() {
        let t = folder();
        write(t.path(), EngineId::Basalt, "v1", up()).unwrap();
        let m = verify(t.path()).unwrap();
        assert_eq!(m.files.len(), 2, "{:?}", m.files);
        assert!(m.files.iter().any(|f| f.path == "bin/e.exe" && f.size == 3));
        // changed
        std::fs::write(t.path().join("bin").join("e.exe"), b"EXE").unwrap();
        assert!(verify(t.path()).unwrap_err().contains("bin/e.exe was changed"));
        std::fs::write(t.path().join("bin").join("e.exe"), b"exe").unwrap();
        assert!(verify(t.path()).is_ok());
        // added
        std::fs::write(t.path().join("evil.dll"), b"x").unwrap();
        assert!(verify(t.path()).unwrap_err().contains("evil.dll was added"));
        std::fs::remove_file(t.path().join("evil.dll")).unwrap();
        // removed
        std::fs::remove_file(t.path().join("engine.json")).unwrap();
        assert!(verify(t.path()).unwrap_err().contains("engine.json is missing"));
    }

    #[test]
    fn the_reader_tells_a_missing_manifest_from_one_that_is_there_but_unusable() {
        let t = folder();
        assert_eq!(read(t.path()), ManifestState::Missing, "no file at all");
        // present, but not JSON
        std::fs::write(t.path().join(MANIFEST_FILE), b"not json").unwrap();
        match read(t.path()) {
            ManifestState::Bad(why) => assert!(why.contains("not valid JSON"), "{why}"),
            other => panic!("a manifest that is not JSON is bad, not {other:?}"),
        }
        assert!(verify(t.path()).unwrap_err().contains("there but cannot be used"));
        // present, valid JSON, but another schema than this Plinth writes
        let mut m = BuildManifest { schema: SCHEMA + 1, engine: EngineId::Basalt, version: "v1".into(), upstream: up(), files: vec![], created_at: "2026-12-01T00:00:00.000Z".into() };
        std::fs::write(t.path().join(MANIFEST_FILE), serde_json::to_vec(&m).unwrap()).unwrap();
        match read(t.path()) {
            ManifestState::Bad(why) => assert!(why.contains("schema 2"), "{why}"),
            other => panic!("a manifest of another schema is bad, not {other:?}"),
        }
        // present, but cannot be read (a folder where the file should be)
        std::fs::remove_file(t.path().join(MANIFEST_FILE)).unwrap();
        std::fs::create_dir(t.path().join(MANIFEST_FILE)).unwrap();
        match read(t.path()) {
            ManifestState::Bad(why) => assert!(why.contains("cannot be read"), "{why}"),
            other => panic!("an unreadable manifest is bad, not {other:?}"),
        }
        std::fs::remove_dir(t.path().join(MANIFEST_FILE)).unwrap();
        // and one that is there and whole is present
        m.schema = SCHEMA;
        std::fs::write(t.path().join(MANIFEST_FILE), serde_json::to_vec(&m).unwrap()).unwrap();
        assert!(matches!(read(t.path()), ManifestState::Present(_)));
    }

    /// Writes `engine.json` into `dir`: `manifest` is the field a Plinth from the feature on writes (`None` is a record from before
    /// the field existed).
    fn write_record(dir: &Path, created_at: &str, manifest: Option<bool>) {
        let mut j = serde_json::json!({ "engine": "basalt", "version": "v1", "backend": "cuda13", "commit": null, "mode": "downloaded",
            "server_exe": "bin/e.exe", "bin_dir": "bin", "components": {}, "imported_from": null, "created_at": created_at });
        if let Some(m) = manifest {
            j["manifest"] = serde_json::json!(m);
        }
        std::fs::write(dir.join("engine.json"), j.to_string()).unwrap();
    }

    #[test]
    fn a_build_without_a_manifest_is_legacy_only_through_an_old_record_with_a_valid_time() {
        let t = folder();
        std::fs::remove_file(t.path().join("engine.json")).unwrap();
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("install record cannot be read"), "a folder with no install record is not an install from before manifests");
        // the old record shape has no `manifest` field, and still parses
        write_record(t.path(), "2026-01-01T00:00:00.000Z", None);
        assert_eq!(installed_before_manifests(t.path()), Ok(()), "installed before manifests existed");
        // exactly the moment the feature landed is not before it
        write_record(t.path(), MANIFEST_SINCE, None);
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("is not before the manifest feature"));
        write_record(t.path(), "2026-12-07T05:15:50Z", None);
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("is not before the manifest feature"));
        // offsets and fractions are parsed as times, not compared as text: Plinth writes UTC, but an RFC 3339 time may carry its own
        write_record(t.path(), "2026-12-07T13:15:48+08:00", None);
        assert_eq!(installed_before_manifests(t.path()), Ok(()), "one second before the feature, written with its original offset");
        write_record(t.path(), "2026-12-07T05:15:48.500Z", None);
        assert_eq!(installed_before_manifests(t.path()), Ok(()), "a fraction does not matter");
        // a record with the field is from a Plinth that writes manifests: a missing one there is a fault, whatever the time says
        write_record(t.path(), "2026-01-01T00:00:00.000Z", Some(true));
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("install record says an install manifest was written"));
        write_record(t.path(), MANIFEST_SINCE, Some(true));
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("install record says an install manifest was written"));
        // and `false` is a folder put in by hand, which is not an install from before manifests either
        write_record(t.path(), "2026-01-01T00:00:00.000Z", Some(false));
        assert!(installed_before_manifests(t.path()).unwrap_err().contains("installed without an install manifest"));
    }

    #[test]
    fn an_empty_partial_or_garbled_install_time_is_never_legacy() {
        let t = folder();
        for bad in [
            "",
            " ",
            "not a time",
            "2026-12-07",
            "2026-12-07T05:15",
            "2026-12-07 05:15:49",
            "2026-12-07T05:15:49",
            "2026-12-07T05:15:49.Z",
            "2026-12-07T05:15:49.1234567890Z",
            "2026-02-30T00:00:00Z",
            "2026-12-07T24:00:00Z",
            "2026-12-07T05:15:60Z",
            "2026-12-07T05:15:49+8:00",
            "2026-12-07T05:15:49Zx",
        ] {
            write_record(t.path(), bad, None);
            let why = installed_before_manifests(t.path()).unwrap_err();
            assert!(why.contains("the install record time is not a valid RFC 3339 time"), "{bad:?}: {why}");
        }
    }

    #[test]
    fn the_rfc3339_reader_takes_real_times_and_refuses_everything_else() {
        // the epoch the library's formatter tests use: 2026-12-06T17:30:45Z
        assert_eq!(parse_rfc3339_utc("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_rfc3339_utc("2026-12-06T17:30:45Z"), Some(1_796_578_245));
        // the same moment written with an offset, a fraction, lowercase and `+00:00`
        let since = parse_rfc3339_utc(MANIFEST_SINCE).unwrap();
        assert_eq!(parse_rfc3339_utc("2026-12-07T13:15:49+08:00"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07T06:45:49+01:30"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07T05:15:49.999Z"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07T05:15:49+00:00"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07t05:15:49z"), Some(since));
        assert_eq!(parse_rfc3339_utc("2026-12-07T05:15:49-01:00"), Some(since + 3600));
        // leap years come from the calendar, not from a fixed table
        assert!(parse_rfc3339_utc("2024-02-29T00:00:00Z").is_some());
        assert!(parse_rfc3339_utc("2000-02-29T00:00:00Z").is_some());
        assert!(parse_rfc3339_utc("2023-02-29T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2100-02-29T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-13-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-00-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-00T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-32T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:60:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00+24:00").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00+00:60").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00ZZ").is_none());
        assert!(parse_rfc3339_utc("+026-01-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-1-01T00:00:00Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00 Z").is_none());
        assert!(parse_rfc3339_utc("2026-01-01T00:00:00Z ").is_none());
        assert!(parse_rfc3339_utc("الوقت").is_none());
    }

    #[test]
    fn a_manifest_has_to_name_the_build_it_sits_in() {
        let t = folder();
        write(t.path(), EngineId::Basalt, "v1", up()).unwrap();
        let m = verify(t.path()).unwrap();
        assert!(m.check_build(EngineId::Basalt, "v1").is_ok());
        assert!(m.check_build(EngineId::Strata, "v1").unwrap_err().contains("another engine"));
        assert!(m.check_build(EngineId::Basalt, "v2").unwrap_err().contains("version v1"));
    }

    #[test]
    fn no_manifest_means_not_verified() {
        let t = folder();
        assert_eq!(read(t.path()), ManifestState::Missing);
        assert!(verify(t.path()).unwrap_err().contains("no install manifest"));
        std::fs::write(t.path().join(MANIFEST_FILE), b"not json").unwrap();
        assert!(verify(t.path()).is_err());
    }

    #[test]
    fn the_source_has_to_be_the_release_that_is_being_installed() {
        let t = folder();
        write(t.path(), EngineId::Basalt, "v1", up()).unwrap();
        let m = verify(t.path()).unwrap();
        let a = up().assets;
        assert!(m.check_source(EngineId::Basalt, "v1", &a).is_ok());
        assert!(m.check_source(EngineId::Strata, "v1", &a).unwrap_err().contains("another engine"));
        assert!(m.check_source(EngineId::Basalt, "v2", &a).unwrap_err().contains("release v1"));
        let other = vec![UpstreamAsset { sha256: "cd".repeat(32), ..a[0].clone() }];
        assert!(m.check_source(EngineId::Basalt, "v1", &other).unwrap_err().contains("a.zip"));
        let mut weak = m.clone();
        weak.upstream.trust = ChecksumTrust::MirrorOnly;
        assert!(weak.check_source(EngineId::Basalt, "v1", &a).unwrap_err().contains("did not come from GitHub"));
    }
}
