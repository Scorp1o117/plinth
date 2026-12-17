//! An official Basalt release folder Plinth has never installed on this machine, checked against the official package.
//!
//! The scan recognises a release folder by [`super::RELEASE_EXE_PINS`] (the releases Plinth pins) and by the install
//! records of the library ([`BasaltAdapter::detect_release_by_record`], a build Plinth itself installed from a checksum it
//! trusts). A folder of a later official release that Plinth has never installed here has no such evidence: the scan lists
//! it under "found, not yet usable" with the reason, and nothing in it is started, downloaded or imported.
//!
//! This module is the explicit way to give that folder its evidence, and it adds no trust source of its own:
//!
//! 1. [`BasaltAdapter::official_offer`] asks the update chain ([`Updater::basalt_release_archive`]) what the official
//!    package of a named release is and which checksum it must have — a pin, the signed engine list, then api.github.com
//!    itself. It downloads no engine package (the release and its checksum may be looked up online for it). When a
//!    package is already on disk and its bytes are the trusted ones, the offer says that no package has to be fetched.
//! 2. [`BasaltAdapter::verify_official_folder`] fetches the package (only after the person confirmed it), checks it against
//!    that checksum, and compares **every file** of the folder with what the verified package unpacks to.
//! 3. [`BasaltAdapter::import_official_folder`] imports the folder through the ordinary import path.
//!
//! What this never does: it never marks a folder verified because its name, its own metadata or its executable alone looks
//! right — the folder has to be, file for file, the verified package; it never takes the archive's checksum for the
//! executable's (the executable's digest is read *out of* the verified archive); it never downloads anything because of a
//! scan or an ordinary import; and it never starts a program of a folder it has not verified.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use plinth_core::msg::{Code, Coded};
use sha2::{Digest, Sha256};

use super::{basalt_version_of, BasaltAdapter, ReleaseFolder, RELEASE_EXE_PINS};
use crate::adapter::Progress;
use crate::download::sha256_file;
use crate::error::{Error, Result};
use crate::types::{Backend, EngineId, FoundBuild, InstalledBuild};
use crate::update::other::TargetFile;
use crate::update::{ChecksumTrust, Updater};

/// Where the checksum of the official package comes from, in the words the offer and the recognition sentence use.
pub fn source_words(trust: ChecksumTrust) -> &'static str {
    match trust {
        ChecksumTrust::Pinned => "a checksum pinned in Plinth",
        ChecksumTrust::SignedManifest => "Plinth's signed engine list",
        ChecksumTrust::GithubOfficial => "the checksum api.github.com publishes",
        _ => "a checksum Plinth does not trust",
    }
}

fn refused(code: Code, message: impl Into<String>, params: serde_json::Map<String, serde_json::Value>) -> Error {
    Error::refused(code, message, params)
}

fn differs(path: &Path, detail: impl Into<String>) -> Error {
    let detail = detail.into();
    let mut params = serde_json::Map::new();
    params.insert("path".into(), path.display().to_string().into());
    params.insert("detail".into(), detail.clone().into());
    refused(
        Code::BasaltOfficialFolderDiffers,
        format!("{} is not what the official package contains: {detail} Nothing was imported.", path.display()),
        params,
    )
}

fn mismatch(name: &str, expected: &str, actual: &str, package: &Path, thrown_away: bool) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("name".into(), name.into());
    params.insert("expected".into(), expected.into());
    params.insert("actual".into(), actual.into());
    refused(
        Code::BasaltOfficialPackageMismatch,
        format!(
            "{name} is not the official package of this release: its SHA-256 is {actual}, and the checksum Plinth trusts is {expected}. {}{}",
            package.display(),
            if thrown_away { "The fetched file was thrown away." } else { "The file on disk was left as it is." }
        ),
        params,
    )
}

/// What an explicit verification would do, decided before anything is fetched.
#[derive(Debug, Clone, serde::Serialize)]
pub struct OfficialOffer {
    folder: PathBuf,
    exe: PathBuf,
    release: String,
    file: TargetFile,
    package: PathBuf,
    /// Which address answered the release lookup.
    via: String,
    /// A package the person pointed at (it is never overwritten, and never thrown away).
    given: bool,
    /// The package is already on disk and its bytes are the trusted ones: nothing has to be fetched.
    ready: bool,
}

impl OfficialOffer {
    pub fn folder(&self) -> &Path {
        &self.folder
    }
    pub fn exe(&self) -> &Path {
        &self.exe
    }
    /// The release the folder is checked against. It comes from the chain, never from the folder's name.
    pub fn release(&self) -> &str {
        &self.release
    }
    pub fn package_name(&self) -> &str {
        &self.file.name
    }
    pub fn package_size(&self) -> u64 {
        self.file.size
    }
    /// The SHA-256 the package must have, from a source Plinth trusts.
    pub fn package_sha256(&self) -> &str {
        self.file.sha256.as_deref().unwrap_or_default()
    }
    pub fn trust(&self) -> ChecksumTrust {
        self.file.trust
    }
    /// Which address answered the release lookup.
    pub fn metadata_via(&self) -> &str {
        &self.via
    }
    pub fn package_path(&self) -> &Path {
        &self.package
    }
    /// A package on disk whose bytes are already the trusted ones.
    pub fn package_ready(&self) -> bool {
        self.ready
    }
    /// The traffic fetching the package would cause. Zero when a package on disk is already the trusted one.
    pub fn download_bytes(&self) -> u64 {
        if self.ready {
            0
        } else {
            self.file.size
        }
    }
    /// The sentence to show before anything is fetched: the release, where its checksum comes from and what fetching it
    /// would transfer. Both languages word it from the catalogs.
    pub fn coded(&self) -> Coded {
        Coded::new(Code::BasaltOfficialOffer)
            .with("release", self.release.clone())
            .with("source", source_words(self.file.trust))
            .with("size", self.download_bytes())
    }
}

/// A folder that is, file for file, the official package of a release the chain named.
///
/// There is no public constructor: the only way to hold one is to have verified a folder against a package whose checksum a
/// trusted source published ([`BasaltAdapter::verify_official_folder`]).
#[derive(Debug, Clone)]
pub struct VerifiedFolder {
    root: PathBuf,
    exe: PathBuf,
    version: String,
    package: PathBuf,
    package_sha256: String,
    exe_sha256: String,
    files: usize,
    recognition: String,
}

impl VerifiedFolder {
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn exe(&self) -> &Path {
        &self.exe
    }
    /// The release the chain named — never a folder's name or anything the folder says about itself.
    pub fn version(&self) -> &str {
        &self.version
    }
    pub fn package(&self) -> &Path {
        &self.package
    }
    pub fn package_sha256(&self) -> &str {
        &self.package_sha256
    }
    /// The SHA-256 of `bin/basalt.exe` read out of the verified package.
    pub fn exe_sha256(&self) -> &str {
        &self.exe_sha256
    }
    /// How many files of the folder were compared with the package.
    pub fn files(&self) -> usize {
        self.files
    }
    pub fn recognition(&self) -> &str {
        &self.recognition
    }
    pub fn coded(&self) -> Coded {
        Coded::new(Code::BasaltOfficialVerified)
            .with("release", self.version.clone())
            .with("folder", self.root.display().to_string())
            .with("files", self.files)
    }
}

/// What an import of a verified folder left, beside the build itself.
#[derive(Debug, Clone)]
pub struct OfficialImport {
    pub build: InstalledBuild,
    /// What the build's folder does not have (Python, the converter, the CUDA libraries), in the scan's own words.
    pub missing: Vec<String>,
    /// How many files were compared with the verified package.
    pub files: usize,
    /// What running `basalt --version` on the verified folder said, when it did not answer.
    pub notes: Vec<String>,
}

/// A relative path that stays inside the folder: no absolute path, no `..`, nothing but plain components.
fn safe_relative(p: &str) -> bool {
    let path = Path::new(p);
    !path.is_absolute() && !p.contains('\\') && path.components().all(|c| matches!(c, Component::Normal(_)))
}

/// The files the official package unpacks to, by the rule the install and the update unpack with (the archive's own top
/// folder is stripped): relative path, size, SHA-256. Nothing is written to disk.
fn package_files(package: &Path, sink: &dyn Progress) -> Result<BTreeMap<String, (u64, String)>> {
    let bad = |why: String| Error::Archive { archive: package.to_path_buf(), reason: why };
    let file = std::fs::File::open(package).map_err(|e| bad(e.to_string()))?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file)).map_err(|e| bad(e.to_string()))?;
    let mut out: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for i in 0..zip.len() {
        let mut e = zip.by_index(i).map_err(|x| bad(x.to_string()))?;
        if e.is_dir() {
            continue;
        }
        let name = e.name().map_err(|x| bad(x.to_string()))?.to_string();
        // the same rule `install_basalt` and the update unpack with: an entry without a top folder is not written
        let Some((_, rest)) = name.split_once('/') else { continue };
        if rest.is_empty() {
            continue;
        }
        if !safe_relative(rest) {
            return Err(bad(format!("{name} would unpack outside the folder, so the package was not used")));
        }
        if out.contains_key(rest) {
            return Err(bad(format!("{name} is in the package twice, so the package was not used")));
        }
        let mut hasher = Sha256::new();
        let mut size = 0u64;
        let mut buf = vec![0u8; 1 << 20];
        loop {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let n = e.read(&mut buf).map_err(|x| bad(format!("{name} could not be read: {x}")))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            size += n as u64;
        }
        out.insert(rest.to_string(), (size, hex::encode(hasher.finalize())));
    }
    Ok(out)
}

/// Every file below `root`, by relative path (`/`), size and SHA-256. A link or another kind of entry is refused: an import
/// links the folder's files into the library, and only plain files are ever compared.
fn folder_files(root: &Path, sink: &dyn Progress) -> Result<BTreeMap<String, (u64, String)>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, (u64, String)>, sink: &dyn Progress) -> Result<()> {
        let rd = std::fs::read_dir(dir).map_err(|e| Error::Io { path: dir.to_path_buf(), source: e })?;
        for e in rd {
            let e = e.map_err(|x| Error::Io { path: dir.to_path_buf(), source: x })?;
            let path = e.path();
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let ty = e.file_type().map_err(|x| Error::Io { path: path.clone(), source: x })?;
            if ty.is_dir() {
                walk(base, &path, out, sink)?;
            } else if ty.is_file() {
                let rel = path.strip_prefix(base).map_err(|x| Error::Unsupported(x.to_string()))?.to_string_lossy().replace('\\', "/");
                let sha = sha256_file(&path)?;
                let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                out.insert(rel, (size, sha));
            } else {
                return Err(differs(&path, "it is a link or another kind of entry, not a file, so the folder is not a plain unpacked package."));
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out, sink)?;
    Ok(out)
}

/// Is `folder` exactly what `package` unpacks to? Every file the package has must be in the folder with the same size and
/// SHA-256, and the folder must hold nothing the package does not. The answer is the folder's own file list.
fn compare(folder: &Path, package: &Path, sink: &dyn Progress) -> Result<BTreeMap<String, (u64, String)>> {
    let expected = package_files(package, sink)?;
    if !expected.contains_key("bin/basalt.exe") {
        return Err(differs(package, "the package has no bin/basalt.exe, so it is not a Basalt release package."));
    }
    let found = folder_files(folder, sink)?;
    for (rel, (size, sha)) in &expected {
        match found.get(rel) {
            None => return Err(differs(folder, format!("{rel} is missing; the official package has it."))),
            Some((fs, fsha)) if fs != size || fsha != sha => {
                return Err(differs(folder, format!("{rel} is not the file of the official package (its size or SHA-256 differs).")))
            }
            Some(_) => {}
        }
    }
    if let Some(rel) = found.keys().find(|k| !expected.contains_key(*k)) {
        return Err(differs(folder, format!("{rel} is in the folder but not in the official package, so the folder is not the package.")));
    }
    Ok(found)
}

impl BasaltAdapter {
    /// What checking `folder` against the official package of `release` would do — **no engine package is downloaded
    /// here**.
    ///
    /// The release is the one the person names (or the latest one when none is named); it comes from the update chain
    /// ([`Updater::basalt_release_archive`]), which is also where the checksum comes from. A package the person points at is
    /// used only when its bytes are the trusted ones — a different file is refused here, before anything is fetched, and is
    /// left on disk untouched.
    pub fn official_offer(&self, updater: &Updater, folder: &Path, release: Option<&str>, package: Option<&Path>) -> Result<OfficialOffer> {
        let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
        let exe = folder.join("bin").join("basalt.exe");
        if !exe.is_file() {
            return Err(differs(&folder, "it has no bin/basalt.exe, so it is not an unpacked official Basalt release folder."));
        }
        let target = updater.basalt_release_archive(release, false)?;
        let file = target
            .files
            .into_iter()
            .next()
            .ok_or_else(|| Error::Unsupported("The Basalt release has no engine package, so there is nothing to check the folder against.".into()))?;
        let expected = file.sha256.clone().unwrap_or_default();
        if !file.trust.is_trusted() || expected.is_empty() {
            let mut params = serde_json::Map::new();
            params.insert("release".into(), target.release_tag.clone().into());
            params.insert("sources".into(), "none of them could vouch for the engine package".into());
            return Err(refused(
                Code::BasaltOfficialNoSource,
                format!("No source Plinth trusts could vouch for the engine package of Basalt {}, so no engine package was downloaded and nothing was imported.", target.release_tag),
                params,
            ));
        }
        let (package, given) = match package {
            Some(p) => (p.to_path_buf(), true),
            None => (self.library.downloads_dir().join(&file.name), false),
        };
        let on_disk = std::fs::metadata(&package).ok().filter(|m| m.len() == file.size).and_then(|_| sha256_file(&package).ok());
        let ready = on_disk.as_deref() == Some(expected.as_str());
        if given && !ready {
            let actual = sha256_file(&package).unwrap_or_else(|_| "nothing that could be read".into());
            return Err(mismatch(&file.name, &expected, &actual, &package, false));
        }
        Ok(OfficialOffer { folder, exe, release: target.release_tag, file, package, via: target.metadata_via, given, ready })
    }

    /// Fetches the official package (unless one on disk is already the trusted one), checks it against the checksum a
    /// trusted source published, and compares every file of the folder with what that package unpacks to.
    ///
    /// The folder is verified as a whole: its executable, the serve tree, the tools and the profile, and nothing else. A
    /// file that differs, is missing, or is in the folder but not in the package refuses the whole folder.
    pub fn verify_official_folder(&self, updater: &Updater, offer: &OfficialOffer, sink: &dyn Progress) -> Result<VerifiedFolder> {
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let expected = offer.package_sha256().to_string();
        if !offer.file.trust.is_trusted() || expected.is_empty() {
            return Err(Error::Unsupported("Plinth has no checksum it trusts for this package, so nothing was fetched.".into()));
        }
        let mut thrown_away = false;
        if !offer.ready {
            if offer.given {
                // never fetched over a file the person pointed at
                let actual = sha256_file(&offer.package).unwrap_or_default();
                return Err(mismatch(&offer.file.name, &expected, &actual, &offer.package, false));
            }
            updater.fetch_release_file(&offer.file, &offer.package, sink)?;
            thrown_away = true;
        }
        // the package is checked again here, whatever route brought it
        let actual = sha256_file(&offer.package)?;
        if actual != expected {
            if thrown_away {
                let _ = std::fs::remove_file(&offer.package);
            }
            return Err(mismatch(&offer.file.name, &expected, &actual, &offer.package, thrown_away));
        }
        let files = compare(&offer.folder, &offer.package, sink)?;
        let exe_sha256 = files.get("bin/basalt.exe").map(|(_, s)| s.clone()).unwrap_or_default();
        let release = offer.release.clone();
        let recognition = format!(
            "official Basalt {release} release: the folder is, file for file, what the official package of {release} unpacks to (the package's SHA-256 was checked against {}; bin/basalt.exe is {exe_sha256} inside it)",
            source_words(offer.file.trust)
        );
        Ok(VerifiedFolder {
            root: offer.folder.clone(),
            exe: offer.exe.clone(),
            version: release.clone(),
            package: offer.package.clone(),
            package_sha256: expected,
            exe_sha256,
            files: files.len(),
            recognition,
        })
    }

    /// Imports a folder [`verify_official_folder`](Self::verify_official_folder) verified, through the ordinary import path.
    ///
    /// The package and the folder are checked again here — a package replaced or a file changed since the verification
    /// refuses the import — and `basalt --version` is asked of the verified executable as the scan's second witness. The
    /// version is the release the chain named, never the folder's name.
    pub fn import_official_folder(&self, verified: &VerifiedFolder, sink: &dyn Progress) -> Result<OfficialImport> {
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let actual = sha256_file(&verified.package)?;
        if actual != verified.package_sha256 {
            return Err(mismatch(
                &verified.package.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                &verified.package_sha256,
                &actual,
                &verified.package,
                false,
            ));
        }
        let files = compare(&verified.root, &verified.package, sink)?;
        let exe_sha = files.get("bin/basalt.exe").map(|(_, s)| s.as_str()).unwrap_or_default();
        if exe_sha != verified.exe_sha256 {
            return Err(differs(&verified.root, "bin/basalt.exe is no longer the executable of the verified package."));
        }
        // the scan's second witness, now that the folder is known: it must not answer another version. An executable that
        // does not answer at all is not a reason to refuse a folder whose bytes are the official ones; it is said.
        let mut notes: Vec<String> = Vec::new();
        match basalt_version_of(&verified.exe) {
            Some(said) if said == verified.version => {}
            Some(said) => {
                return Err(differs(
                    &verified.root,
                    format!("its executable answers {said} to `--version`, and the verified package is {}.", verified.version),
                ))
            }
            None => notes.push(format!(
                "{} did not answer `--version`, so Plinth could not see it start; the folder's files are the official package of {}, so the import is not refused for that. A start that cannot load its CUDA libraries says so in the engine's own words.",
                verified.exe.display(),
                verified.version
            )),
        }
        let release = ReleaseFolder { version: verified.version.clone(), recognition: verified.recognition.clone() };
        let recognise = |_rel_root: &Path, _exe: &Path| Some(ReleaseFolder { version: verified.version.clone(), recognition: verified.recognition.clone() });
        let scanned = self
            .scan_release_with(&verified.root, &verified.exe, false, &recognise)
            .ok_or_else(|| differs(&verified.root, "it is not a whole official release folder (bin/, serve/, tools/ and data/ beside the executable)."))?;
        let found = FoundBuild {
            engine: EngineId::Basalt,
            version: scanned.version.clone(),
            backend: Backend::Cuda13,
            root: scanned.root.clone(),
            server_exe: scanned.exe.clone(),
            commit: None,
            origin: "a folder you chose".into(),
            size_bytes: scanned.size,
            components: scanned.components.clone(),
            recognition: Some(scanned.recognition.clone()),
            missing: scanned.missing.clone(),
        };
        let build = self.import_recognised(&found, false, Some(release), RELEASE_EXE_PINS, sink)?;
        if let Some(note) = referenced_import_note(&build) {
            notes.push(note);
        }
        Ok(OfficialImport { build, missing: scanned.missing, files: verified.files, notes })
    }
}

/// The repair guidance an official cross-volume (referenced) import adds to its result: the library folder only holds
/// `engine.json`, so the real project files (and the `uv.lock`) are in the source folder. Nothing is written there.
fn referenced_import_note(build: &InstalledBuild) -> Option<String> {
    if build.mode != crate::types::InstallMode::Referenced {
        return None;
    }
    let root = plinth_runtime::library::resolved_display(&super::serve_root(build));
    let quoted = crate::types::quote_cmd(&root.to_string_lossy());
    let mut note = format!(
        "This build is used where it is, in {quoted} (the real source folder where its `uv.lock` and `pyproject.toml` are; the library folder holds only its record). Plinth did not write to that folder."
    );
    if root.join("uv.lock").is_file() {
        note.push_str(" Run `uv sync --locked` in that folder to make its `.venv` before using it.");
    }
    Some(note)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::NoProgress;
    use crate::library::Library;
    use std::io::Write;

    /// A stand-in official release package: the archive's own top folder, then the release layout.
    fn package_of(tag: &str, exe: &[u8]) -> (tempfile::TempDir, PathBuf, String) {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join(format!("basalt-{tag}-windows-x64.zip"));
        let top = format!("basalt-{tag}-windows-x64");
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            let files: Vec<(String, Vec<u8>)> = vec![
                (format!("{top}/bin/basalt.exe"), exe.to_vec()),
                (format!("{top}/serve/__init__.py"), b"x".to_vec()),
                (format!("{top}/tools/model_file.py"), b"VERSION = 2\n".to_vec()),
                (format!("{top}/data/profiles/qwen4exp-40x256.prof"), b"x".to_vec()),
                (format!("{top}/LICENSE"), b"licence".to_vec()),
            ];
            for (n, b) in &files {
                w.start_file(n.as_str(), o).unwrap();
                w.write_all(b).unwrap();
            }
            w.finish().unwrap();
        }
        std::fs::write(&path, &buf).unwrap();
        let sha = sha256_file(&path).unwrap();
        (t, path, sha)
    }

    /// A v0.8-style official package that carries the server's `uv.lock` and `pyproject.toml` at the root.
    fn package_with_lock_of(tag: &str, exe: &[u8]) -> (tempfile::TempDir, PathBuf, String) {
        let t = tempfile::tempdir().unwrap();
        let path = t.path().join(format!("basalt-{tag}-windows-x64.zip"));
        let top = format!("basalt-{tag}-windows-x64");
        let mut buf = Vec::new();
        {
            let mut w = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            let files: Vec<(String, Vec<u8>)> = vec![
                (format!("{top}/bin/basalt.exe"), exe.to_vec()),
                (format!("{top}/serve/__init__.py"), b"x".to_vec()),
                (format!("{top}/tools/model_file.py"), b"VERSION = 2\n".to_vec()),
                (format!("{top}/data/profiles/qwen4exp-40x256.prof"), b"x".to_vec()),
                (format!("{top}/LICENSE"), b"licence".to_vec()),
                (format!("{top}/uv.lock"), b"version = 1\n".to_vec()),
                (format!("{top}/pyproject.toml"), b"[project]\nname = \"basalt\"\n".to_vec()),
            ];
            for (n, b) in &files {
                w.start_file(n.as_str(), o).unwrap();
                w.write_all(b).unwrap();
            }
            w.finish().unwrap();
        }
        std::fs::write(&path, &buf).unwrap();
        let sha = sha256_file(&path).unwrap();
        (t, path, sha)
    }

    /// The folder a person keeps: the package unpacked the way the install and the update unpack it.
    fn unpack(package: &Path, into: &Path) -> PathBuf {
        let f = std::fs::File::open(package).unwrap();
        let mut zip = zip::ZipArchive::new(f).unwrap();
        for i in 0..zip.len() {
            let mut e = zip.by_index(i).unwrap();
            if e.is_dir() {
                continue;
            }
            let name = e.name().unwrap().to_string();
            let Some((_, rest)) = name.split_once('/') else { continue };
            let dest = into.join(rest);
            std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
            let mut out = std::fs::File::create(&dest).unwrap();
            std::io::copy(&mut e, &mut out).unwrap();
        }
        into.to_path_buf()
    }

    /// The proof a verification leaves, made the way only this module can make it.
    fn verified(root: &Path, package: &Path, sha: &str, version: &str) -> VerifiedFolder {
        let files = compare(root, package, &NoProgress).unwrap();
        VerifiedFolder {
            root: root.to_path_buf(),
            exe: root.join("bin").join("basalt.exe"),
            version: version.into(),
            package: package.to_path_buf(),
            package_sha256: sha.into(),
            exe_sha256: files["bin/basalt.exe"].1.clone(),
            files: files.len(),
            recognition: format!("official Basalt {version} release"),
        }
    }

    #[test]
    fn a_folder_that_is_the_package_is_verified_as_a_whole_and_imports() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_p, package, sha) = package_of("v0.7.3", b"the v0.7.3 executable");
        let folder = unpack(&package, &t.path().join("basalt-v0.7.3-windows-x64"));
        let v = verified(&folder, &package, &sha, "v0.7.3");
        assert_eq!(v.files, 5, "every file of the package is compared");
        // the executable's digest is the one read out of the verified package, never the archive's
        assert_ne!(v.exe_sha256, sha);
        let ad = BasaltAdapter::new(lib.clone());
        let r = ad.import_official_folder(&v, &NoProgress).expect("a verified folder imports");
        assert_eq!(r.build.build.version, "v0.7.3");
        assert!(r.build.server_exe.ends_with("bin/basalt.exe") && r.build.server_exe.is_file());
        assert_eq!(r.files, 5);
        // an import is not a source of recognition: the record says no install manifest was written
        assert_eq!(crate::engine_build::install_record(&r.build.root).and_then(|r| r.manifest), Some(false));
        let other = t.path().join("another-copy");
        unpack(&package, &other);
        assert!(ad.detect_release_by_record(&other, &other.join("bin/basalt.exe")).is_none(), "an import never bootstraps recognition");
    }

    /// v0.8.0's server reads `uv.lock` from the build root and `uv sync --locked` needs `pyproject.toml`; an import that
    /// linked only `bin/`, `serve/`, `tools/` and `data/` left an imported build unable to pass its own doctor or be repaired.
    #[test]
    fn an_official_release_import_keeps_the_lock_and_project_files() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let (_p, package, sha) = package_with_lock_of("v0.8.0", b"the v0.8.0 executable");
        let folder = unpack(&package, &t.path().join("basalt-v0.8.0-windows-x64"));
        let v = verified(&folder, &package, &sha, "v0.8.0");
        let ad = BasaltAdapter::new(lib.clone());
        let r = ad.import_official_folder(&v, &NoProgress).expect("a verified v0.8.0 folder imports");
        assert_eq!(std::fs::read(r.build.root.join("uv.lock")).unwrap(), b"version = 1\n");
        assert_eq!(std::fs::read(r.build.root.join("pyproject.toml")).unwrap(), b"[project]\nname = \"basalt\"\n");
    }

    #[test]
    fn one_changed_file_refuses_the_whole_folder() {
        let t = tempfile::tempdir().unwrap();
        let (_p, package, sha) = package_of("v0.7.3", b"the v0.7.3 executable");
        let case = |name: &str, change: &dyn Fn(&Path)| {
            let folder = unpack(&package, &t.path().join(name));
            change(&folder);
            let e = compare(&folder, &package, &NoProgress).unwrap_err().to_string();
            assert!(e.contains("is not what the official package contains"), "{name}: {e}");
        };
        case("changed-exe", &|f| std::fs::write(f.join("bin/basalt.exe"), b"the v0.7.3 executablE").unwrap());
        case("changed-serve", &|f| std::fs::write(f.join("serve/__init__.py"), b"y").unwrap());
        case("missing-tool", &|f| std::fs::remove_file(f.join("tools/model_file.py")).unwrap());
        case("extra-file", &|f| std::fs::write(f.join("bin/cudart64_13.dll"), b"dll").unwrap());
        case("extra-tree", &|f| {
            std::fs::create_dir_all(f.join("runtime")).unwrap();
            std::fs::write(f.join("runtime/cudart64_13.dll"), b"dll").unwrap();
        });
        // a file that is not a plain file is refused as well
        let folder = unpack(&package, &t.path().join("link"));
        #[cfg(unix)]
        std::os::unix::fs::symlink(folder.join("bin/basalt.exe"), folder.join("bin/other")).unwrap();
        #[cfg(windows)]
        let _ = std::os::windows::fs::symlink_file(folder.join("bin/basalt.exe"), folder.join("bin/other"));
        #[cfg(unix)]
        assert!(compare(&folder, &package, &NoProgress).is_err());
    }

    #[test]
    fn a_package_that_is_not_the_trusted_one_is_refused_and_left_alone() {
        let t = tempfile::tempdir().unwrap();
        let (_p, package, sha) = package_of("v0.7.3", b"the v0.7.3 executable");
        let folder = unpack(&package, &t.path().join("basalt-v0.7.3-windows-x64"));
        // the same folder, verified against a package whose checksum is another one
        let other = t.path().join("other.zip");
        std::fs::copy(&package, &other).unwrap();
        let v = verified(&folder, &package, &sha, "v0.7.3");
        let mut wrong = v.clone();
        wrong.package = other.clone();
        wrong.package_sha256 = "ab".repeat(32);
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        let e = ad.import_official_folder(&wrong, &NoProgress).unwrap_err();
        assert!(matches!(plinth_core::msg::HasCode::coded(&e).code, Code::BasaltOfficialPackageMismatch), "{e}");
        assert!(other.is_file(), "a package the person pointed at is never thrown away");
    }

    #[test]
    fn a_folder_changed_after_the_verification_is_not_imported() {
        let t = tempfile::tempdir().unwrap();
        let (_p, package, sha) = package_of("v0.7.3", b"the v0.7.3 executable");
        let folder = unpack(&package, &t.path().join("basalt-v0.7.3-windows-x64"));
        let v = verified(&folder, &package, &sha, "v0.7.3");
        std::fs::write(folder.join("tools/model_file.py"), b"VERSION = 3\n").unwrap();
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        let e = ad.import_official_folder(&v, &NoProgress).unwrap_err();
        assert!(matches!(plinth_core::msg::HasCode::coded(&e).code, Code::BasaltOfficialFolderDiffers), "{e}");
        assert!(crate::engine_build::installed_builds(&ad.library(), EngineId::Basalt).is_empty(), "nothing was imported");
    }

    #[test]
    fn a_cancelled_operation_imports_nothing() {
        struct Stop;
        impl Progress for Stop {
            fn event(&self, _: crate::adapter::ProgressEvent) {}
            fn cancelled(&self) -> bool {
                true
            }
        }
        let t = tempfile::tempdir().unwrap();
        let (_p, package, sha) = package_of("v0.7.3", b"the v0.7.3 executable");
        let folder = unpack(&package, &t.path().join("basalt-v0.7.3-windows-x64"));
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        assert!(matches!(compare(&folder, &package, &Stop), Err(Error::Cancelled)));
        let v = verified(&folder, &package, &sha, "v0.7.3");
        assert!(matches!(ad.import_official_folder(&v, &Stop), Err(Error::Cancelled)));
        assert!(crate::engine_build::installed_builds(&ad.library(), EngineId::Basalt).is_empty());
    }

    #[test]
    fn two_later_releases_in_a_clean_library_are_both_imported() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        for (tag, exe) in [("v0.7.3", b"the v0.7.3 executable".to_vec()), ("v0.7.4", b"the v0.7.4 executable".to_vec())] {
            let (_p, package, sha) = package_of(tag, &exe);
            let folder = unpack(&package, &t.path().join(format!("basalt-{tag}-windows-x64")));
            let v = verified(&folder, &package, &sha, tag);
            let r = ad.import_official_folder(&v, &NoProgress).unwrap_or_else(|e| panic!("{tag}: {e}"));
            assert_eq!(r.build.build.version, tag);
        }
        let mut versions: Vec<String> = crate::engine_build::installed_builds(&lib, EngineId::Basalt).into_iter().map(|b| b.build.version).collect();
        versions.sort();
        assert_eq!(versions, ["v0.7.3", "v0.7.4"]);
        // and the same folder verified again is the build that is already there
        let (_p, package, sha) = package_of("v0.7.4", b"the v0.7.4 executable");
        let folder = unpack(&package, &t.path().join("again"));
        let v = verified(&folder, &package, &sha, "v0.7.4");
        let r = ad.import_official_folder(&v, &NoProgress).unwrap();
        assert_eq!(r.build.build.version, "v0.7.4");
        assert_eq!(crate::engine_build::installed_builds(&lib, EngineId::Basalt).len(), 2, "the same release is not imported twice");
    }

    /// A cross-volume referenced build's repair note names the source folder (where `uv.lock` is) and not the library
    /// record folder; it is read-only and legacy records are not changed by it either.
    #[test]
    fn a_referenced_import_note_points_at_the_real_source_folder_read_only() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        let source = t.path().join("source v0.8.0");
        std::fs::create_dir_all(source.join("bin")).unwrap();
        std::fs::write(source.join("bin").join("basalt.exe"), b"exe").unwrap();
        std::fs::write(source.join("uv.lock"), b"version = 1\n").unwrap();
        let root = lib.join("engines").join("basalt").join("v0.8.0-cuda13");
        std::fs::create_dir_all(&root).unwrap();
        let build = InstalledBuild {
            build: crate::types::BuildRef { engine: EngineId::Basalt, version: "v0.8.0".into(), backend: Backend::Cuda13 },
            root: root.clone(),
            bin_dir: source.join("bin"),
            server_exe: source.join("bin").join("basalt.exe"),
            commit: None,
            components: std::collections::BTreeMap::new(),
            mode: crate::types::InstallMode::Referenced,
        };
        let note = referenced_import_note(&build).expect("a referenced build gets source guidance");
        let source_s = plinth_runtime::library::resolved_display(&source).to_string_lossy().to_string();
        assert!(note.contains("uv sync --locked") && note.contains(&source_s), "{note}");
        assert!(!note.contains(&root.to_string_lossy().to_string()), "the note does not point at the library record folder: {note}");
        assert!(!source.join(".venv").exists());
        let mut hardlinked = build.clone();
        hardlinked.mode = crate::types::InstallMode::Hardlinked;
        assert!(referenced_import_note(&hardlinked).is_none(), "only a referenced build needs the source-folder note");
        let mut downloaded = build;
        downloaded.mode = crate::types::InstallMode::Downloaded;
        assert!(referenced_import_note(&downloaded).is_none());
    }
}
