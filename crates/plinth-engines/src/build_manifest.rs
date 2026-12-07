//! What a trusted install put into a build folder, and the check that it is still all there.
//!
//! The first install of a Strata, PolyStrata or Basalt build (by `plinth engine install` or by an update) happens only from a
//! checksum Plinth trusts: the digest api.github.com publishes for the asset, or a checksum pinned in Plinth. Right then the
//! install writes `plinth-build-manifest.json` into the build folder: the upstream source (repo, release tag, every asset with its
//! size and SHA-256) and every file of the folder (path, size, SHA-256).
//!
//! An update that finds the wanted build already in the library does not take its word for it. [`verify`] reads the files again
//! and compares them with the manifest, and [`BuildManifest::check_source`] compares the recorded source with the release the
//! update is about to install. Only when both agree is the build reused; before that nothing in it is started. A build without a
//! manifest (installed before manifests existed, or put there by hand) or with any difference (a file changed, added or removed)
//! is never reused: the update installs the release again from the verified download instead.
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

/// Every regular file below `dir` except the manifest itself. A link or another kind of entry is an error: a build folder holds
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
                if rel != MANIFEST_FILE {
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
    std::fs::write(&path, serde_json::to_vec_pretty(&m).map_err(|source| Error::Json { path: path.clone(), source })?).at(&path)
}

/// The manifest of a build folder, if it has a readable one.
pub fn read(dir: &Path) -> Option<BuildManifest> {
    let m: BuildManifest = serde_json::from_slice(&std::fs::read(dir.join(MANIFEST_FILE)).ok()?).ok()?;
    (m.schema == SCHEMA).then_some(m)
}

/// Reads every file of `dir` again and compares it with its manifest. The reason is a sentence for the person.
pub fn verify(dir: &Path) -> std::result::Result<BuildManifest, String> {
    let m = read(dir).ok_or_else(|| "it has no install manifest (it was installed before manifests existed, or put there by hand), so Plinth cannot tell what is in it.".to_string())?;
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
    fn no_manifest_means_not_verified() {
        let t = folder();
        assert!(read(t.path()).is_none());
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
