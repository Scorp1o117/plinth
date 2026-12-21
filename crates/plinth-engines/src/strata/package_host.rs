//! Installation-side [`PackageHost`] for signed Strata releases.
//!
//! This module turns an already verified signed engine manifest and an existing
//! trusted download row into a concrete install path:
//!
//! * the existing [`crate::update::Updater`] downloader fetches the archive and
//!   rechecks its size and SHA-256;
//! * the existing safe extractors unpack it into a private staging directory;
//! * the verified archive is retained under the library and a short-lived
//!   verification record is persisted atomically before the existing [`Store`]
//!   publishes the package through [`SignedPackagePolicy`];
//! * reopening a package with [`PackageHost::recheck`] hashes the installed
//!   package again and derives the expected file table from the **current**
//!   verified signed manifest plus the verified archive (or, for a drafter, the
//!   file digest the manifest lists directly). The persisted record is only a
//!   consistency cache and never grants trust; without a current verified
//!   manifest or the verified archive proof the host is explicitly unavailable.
//!
//! No archive program is executed, no signature or trust default is changed,
//! no secret is stored, and installing a package never changes selection.

use super::package_policy::{PackageHost, SignedPackagePolicy};
use super::packages::{
    Activation, Asset, Candidate, FileEntry, Installed, Key, Kind, Result, Store,
};
use crate::{
    adapter::{NoProgress, Progress},
    download::sha256_file,
    engine_manifest::{self, Doc, TrustedManifest},
    extract,
    types::EngineId,
    update::{other::TargetFile, ChecksumTrust, Updater},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

const RECORD_SCHEMA: u32 = 1;
const RECORD_DIR: &str = ".strata-verifications";
const VERIFIED_ARCHIVE_DIR: &str = ".strata-verified-archives";
const INSTALL_LOCK_DIR: &str = "package-host";
const RECEIPT_FILE: &str = "strata-package.json";

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
fn unavailable(message: impl Into<String>) -> io::Error {
    io::Error::other(format!(
        "package verification unavailable: {}",
        message.into()
    ))
}
fn require(condition: bool, message: impl Into<String>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(invalid(message))
    }
}
fn crate_error(error: crate::Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error.to_string())
}

fn digest_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn leaf(value: &str) -> bool {
    if value.is_empty()
        || value.ends_with('.')
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_+.".contains(&b))
    {
        return false;
    }
    let stem = value
        .split('.')
        .next()
        .unwrap_or(value)
        .to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit())
}

fn plain_path(path: &Path) -> Result<()> {
    require(path.is_absolute(), "absolute path required")?;
    for component in path.components() {
        require(
            !matches!(component, Component::ParentDir | Component::CurDir),
            "relative path segment",
        )?;
    }
    for ancestor in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let metadata = match fs::symlink_metadata(ancestor) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error),
        };
        require(!metadata.is_symlink(), "link in path")?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            require(
                metadata.file_attributes() & 0x400 == 0,
                "reparse point in path",
            )?;
        }
    }
    Ok(())
}

fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub(super) fn canonical_files(files: &[FileEntry]) -> Result<Vec<FileEntry>> {
    require(!files.is_empty(), "empty package file table")?;
    let mut seen = HashSet::new();
    for file in files {
        require(digest_hex(&file.sha256), "invalid file digest")?;
        require(
            !file.path.is_empty() && file.path.split('/').all(leaf),
            "unsafe package file path",
        )?;
        require(
            seen.insert(file.path.to_ascii_lowercase()),
            "duplicate package file path",
        )?;
    }
    let mut out = files.to_vec();
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Hash every regular file below `root`, refusing links, reparse points and
/// non-regular entries. The package receipt is excluded only at the root.
fn actual_files(root: &Path, exclude_receipt: bool) -> Result<Vec<FileEntry>> {
    plain_path(root)?;
    require(root.is_dir(), "package root is not a directory")?;
    let mut files = Vec::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            plain_path(&path)?;
            let metadata = fs::symlink_metadata(&path)?;
            require(!metadata.is_symlink(), "link in package contents")?;
            let kind = metadata.file_type();
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| invalid("package file outside root"))?;
                let mut parts = Vec::new();
                for component in relative.components() {
                    match component {
                        Component::Normal(part) => parts.push(
                            part.to_str()
                                .ok_or_else(|| invalid("non-UTF-8 package file path"))?,
                        ),
                        _ => return Err(invalid("unsafe package file path")),
                    }
                }
                let relative = parts.join("/");
                if exclude_receipt && relative == RECEIPT_FILE {
                    continue;
                }
                let sha256 = sha256_file(&path).map_err(crate_error)?;
                files.push(FileEntry {
                    path: relative,
                    bytes: metadata.len(),
                    sha256,
                });
            } else {
                return Err(invalid("non-regular entry in package contents"));
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn verify_files(root: &Path, expected: &[FileEntry]) -> Result<Vec<FileEntry>> {
    let expected = canonical_files(expected)?;
    let actual = actual_files(root, false)?;
    require(
        actual == expected,
        "extracted or staged files differ from the verified file table",
    )?;
    Ok(expected)
}

/// Contents independently re-derived from a verified archive. For a Control
/// package there is no signed per-file table in the manifest, so this archive
/// extraction is the trusted content proof; for an executable package the
/// extracted component manifest plus the signed archive digest bind identity
/// and every file. Fields are private to the host/policy modules.
pub(super) struct ArchiveContents {
    pub(super) files: Vec<FileEntry>,
    pub(super) candidate: Option<Candidate>,
}

pub(super) fn needs_verified_archive(kind: &Kind) -> bool {
    // A drafter is one data file that the signed manifest lists directly by
    // name, size and SHA-256; no separate archive copy is needed for it.
    !matches!(kind, Kind::Drafter { .. })
}

pub(super) fn archive_contents(
    asset: &Asset,
    archive: &Path,
    scratch_parent: &Path,
) -> Result<ArchiveContents> {
    plain_path(archive)?;
    plain_path(scratch_parent)?;
    require(
        scratch_parent.is_dir(),
        "archive scratch root is not a directory",
    )?;
    let scratch = tempfile::Builder::new()
        .prefix(".strata-archive-proof-")
        .tempdir_in(scratch_parent)?;
    plain_path(scratch.path())?;
    let unpacked = scratch.path().join("unpacked");
    extract_archive(asset, archive, &unpacked, &NoProgress, None)?;
    plain_path(&unpacked)?;
    match &asset.key.track.kind {
        Kind::Control => {
            let actual = actual_files(&unpacked, false)?;
            let files = canonical_files(&actual)?;
            check_control_metadata(&unpacked, &files, &asset.key)?;
            Ok(ArchiveContents {
                files,
                candidate: None,
            })
        }
        Kind::Drafter { .. } => {
            let inspected = super::packages::inspect_drafter(&unpacked, asset)?;
            let files = verify_files(&unpacked, inspected.files())?;
            Ok(ArchiveContents {
                files,
                candidate: Some(inspected),
            })
        }
        _ => {
            let platform = asset
                .key
                .track
                .platform
                .as_deref()
                .ok_or_else(|| invalid("executable package has no platform"))?;
            let inspected = super::packages::inspect(&unpacked, platform)?;
            let files = verify_files(&unpacked, inspected.files())?;
            Ok(ArchiveContents {
                files,
                candidate: Some(inspected),
            })
        }
    }
}

pub(super) fn archive_files(
    asset: &Asset,
    archive: &Path,
    scratch_parent: &Path,
) -> Result<Vec<FileEntry>> {
    Ok(archive_contents(asset, archive, scratch_parent)?.files)
}

pub(super) fn verify_directory_matches(root: &Path, expected: &[FileEntry]) -> Result<()> {
    let expected = canonical_files(expected)?;
    let actual = canonical_files(&actual_files(root, false)?)?;
    require(
        actual == expected,
        "package directory contents differ from the verified archive",
    )
}

fn read_small(path: &Path, limit: u64) -> Result<Vec<u8>> {
    plain_path(path)?;
    let metadata = fs::metadata(path)?;
    require(
        metadata.is_file() && metadata.len() <= limit,
        "invalid metadata file",
    )?;
    fs::read(path).map_err(Into::into)
}

fn check_control_metadata(root: &Path, files: &[FileEntry], key: &Key) -> Result<()> {
    require(key.track.kind == Kind::Control, "not a Control package")?;
    let platform = key
        .track
        .platform
        .as_deref()
        .ok_or_else(|| invalid("Control package has no platform"))?;
    let python = if platform == "windows-x86_64" {
        "python/python.exe"
    } else {
        "python/bin/python"
    };
    for required in ["BUNDLE.json", "strata.py", "serve/server.py", python] {
        require(
            files
                .iter()
                .any(|file| file.path == required && file.bytes > 0),
            "incomplete Control package",
        )?;
    }
    let bundle: serde_json::Value =
        serde_json::from_slice(&read_small(&root.join("BUNDLE.json"), 8 * 1024 * 1024)?)
            .map_err(|error| invalid(format!("invalid Control BUNDLE.json: {error}")))?;
    require(
        bundle["component"] == "strata-control" && bundle["version"] == key.version,
        "incorrect Control identity",
    )?;
    if let Some(platform_value) = bundle.get("platform") {
        require(
            platform_value.as_str() == Some(platform),
            "incorrect Control platform",
        )?;
    }
    Ok(())
}

#[derive(Clone, Debug)]
struct ManifestState {
    doc: Doc,
    sequence: u64,
    accepted_sequence: u64,
}

impl ManifestState {
    fn from_trusted(manifest: &TrustedManifest, accepted_sequence: u64) -> Result<Self> {
        let doc = manifest.doc();
        require(
            doc.schema == engine_manifest::SCHEMA,
            "unsupported signed engine manifest schema",
        )?;
        require(
            doc.sequence >= accepted_sequence,
            "signed engine manifest is older than the accepted sequence",
        )?;
        Ok(Self {
            doc: doc.clone(),
            sequence: doc.sequence,
            accepted_sequence,
        })
    }

    fn signed_entry(&self, asset: &Asset) -> Result<()> {
        let matching: Vec<_> = self
            .doc
            .versions(EngineId::Strata)
            .iter()
            .filter(|version| {
                version.release.as_deref() == Some(asset.source.tag.as_str())
                    && (asset.key.track.kind == Kind::Control
                        || matches!(&asset.key.track.kind, Kind::Drafter { .. })
                        || version.version == asset.key.version)
            })
            .flat_map(|version| version.assets.iter())
            .filter(|entry| entry.name == asset.source.name)
            .collect();
        require(
            matching.len() == 1
                && matching[0].size == asset.source.size
                && matching[0].sha256() == asset.source.sha256,
            "package is not an exact Strata version/release entry in the current verified manifest",
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct VerificationRecord {
    schema: u32,
    key: Key,
    asset: Asset,
    archive_name: String,
    archive_size: u64,
    archive_sha256: String,
    manifest_sequence: u64,
    files: Vec<FileEntry>,
}

/// Concrete installation-side package host backed by a library and a current
/// verified signed manifest.
///
/// The host never verifies signatures itself: callers must pass the opaque
/// [`TrustedManifest`] produced by the existing `engine_manifest::Trust` path
/// (for example through [`TrustedManifest`] from `Trust::accept_trusted` /
/// `load_with_trusted` / `Updater::trusted_manifest`). A caller-built
/// `SignedManifest` or a test-only `Updater::with_signed_manifest` override
/// cannot be consumed here. If no verified document is available, every
/// operation reports that verification is unavailable instead of falling back
/// to local records or receipts.
#[derive(Clone, Debug)]
pub struct VerifiedPackageHost {
    library: PathBuf,
    manifest: Option<ManifestState>,
}

impl VerifiedPackageHost {
    /// Create a host for `library` from an opaque manifest that the existing
    /// Trust path accepted (signature, schema, expiry and replay checks).
    pub fn new(library: &Path, manifest: &TrustedManifest, accepted_sequence: u64) -> Result<Self> {
        plain_path(library)?;
        require(
            library.is_dir(),
            "library root must be an existing directory",
        )?;
        Ok(Self {
            library: library.to_path_buf(),
            manifest: Some(ManifestState::from_trusted(manifest, accepted_sequence)?),
        })
    }

    /// Create a host directly from the updater's type-safe Trust result. A
    /// test-only manifest override is refused by `Updater::trusted_manifest`.
    pub fn from_updater(library: &Path, updater: &Updater, accepted_sequence: u64) -> Result<Self> {
        let trusted = updater.trusted_manifest().map_err(|problem| {
            unavailable(format!(
                "the signed engine manifest was not accepted: {}",
                problem.sentence()
            ))
        })?;
        Self::new(library, &trusted, accepted_sequence)
    }

    /// Create a host with no current trusted manifest. This exists so a caller
    /// opening an existing library before a manifest is available gets an
    /// explicit "unavailable" refusal from every check, never implicit trust
    /// from old local records.
    pub fn without_current_manifest(library: &Path) -> Result<Self> {
        plain_path(library)?;
        require(
            library.is_dir(),
            "library root must be an existing directory",
        )?;
        Ok(Self {
            library: library.to_path_buf(),
            manifest: None,
        })
    }

    pub fn library(&self) -> &Path {
        &self.library
    }

    pub fn manifest_sequence(&self) -> Result<u64> {
        Ok(self.current_manifest()?.sequence)
    }

    pub fn accepted_sequence(&self) -> Result<u64> {
        Ok(self.current_manifest()?.accepted_sequence)
    }

    pub fn verification_record_path(&self, key: &Key) -> PathBuf {
        self.library
            .join(RECORD_DIR)
            .join(format!("{}.json", key.directory()))
    }

    /// Where the verified copy of a non-drafter release archive is retained so
    /// reopening can re-derive the installed file table from the signed digest.
    pub fn verification_archive_path(&self, key: &Key, archive_name: &str) -> PathBuf {
        self.library
            .join(VERIFIED_ARCHIVE_DIR)
            .join(key.directory())
            .join(archive_name)
    }

    fn current_manifest(&self) -> Result<&ManifestState> {
        let manifest = self
            .manifest
            .as_ref()
            .ok_or_else(|| unavailable("no current verified signed engine manifest is loaded"))?;
        let library = crate::Library::new(self.library.clone());
        let now = now_unix_seconds()?;
        manifest_freshness_at(&library, &manifest.doc, manifest.sequence, now)?;
        Ok(manifest)
    }

    fn read_record(&self, key: &Key) -> Result<VerificationRecord> {
        let path = self.verification_record_path(key);
        plain_path(&path)?;
        let bytes = read_small(&path, 16 * 1024 * 1024).map_err(|error| {
            invalid(format!(
                "verification record is missing or unreadable: {error}"
            ))
        })?;
        let record: VerificationRecord = serde_json::from_slice(&bytes)
            .map_err(|error| invalid(format!("verification record is invalid: {error}")))?;
        Ok(record)
    }

    fn check_record_header(
        &self,
        current: &ManifestState,
        package: &Installed,
        asset: &Asset,
        record: &VerificationRecord,
    ) -> Result<()> {
        require(
            record.schema == RECORD_SCHEMA,
            "unsupported verification record schema",
        )?;
        require(
            record.key == package.key && record.asset == *asset,
            "verification record does not match the installed release",
        )?;
        require(
            record.manifest_sequence <= current.sequence,
            "current signed manifest is older than the persisted verification record",
        )?;
        require(
            record.archive_name == asset.source.name
                && record.archive_size == asset.source.size
                && record.archive_sha256 == asset.source.sha256,
            "verification record archive identity differs from the signed release",
        )?;
        Ok(())
    }

    /// Return the retained archive only when it exists and is byte-for-byte
    /// the release the *current* signed manifest lists. A missing or altered
    /// archive is an explicit managed-use refusal, never a fallback to local
    /// record facts or a mutable receipt.
    fn require_verified_archive(&self, asset: &Asset) -> Result<PathBuf> {
        let path = self.verification_archive_path(&asset.key, &asset.source.name);
        plain_path(&path)?;
        if !exists(&path)? {
            return Err(unavailable(format!(
                "verified archive for {} is missing; the signed manifest only carries the archive digest, so installed contents cannot be proven without it",
                asset.source.name
            )));
        }
        verify_archive_file(asset, &path).map_err(|error| {
            unavailable(format!(
                "verified archive for {} is not the signed release: {error}",
                asset.source.name
            ))
        })?;
        Ok(path)
    }
}

impl PackageHost for VerifiedPackageHost {
    fn authorize_release(&self, asset: &Asset, staged: &Candidate) -> Result<()> {
        let current = self.current_manifest()?;
        current.signed_entry(asset)?;
        require(asset.key == *staged.key(), "release and candidate differ")?;
        plain_path(staged.root())?;
        verify_files(staged.root(), staged.files())?;
        Ok(())
    }

    fn authorize_import(&self, _staged: &Candidate) -> Result<()> {
        Err(unavailable(
            "local imports have no signed release trust; this PackageHost does not authorize them",
        ))
    }

    fn recheck(&self, package: &Installed) -> Result<()> {
        let current = self.current_manifest()?;
        require(
            !package.legacy,
            "legacy packages have no verified release record",
        )?;
        let asset = package
            .source
            .as_ref()
            .ok_or_else(|| unavailable("local packages have no signed release record"))?;
        require(
            asset.key == package.key,
            "installed package key differs from its release",
        )?;
        current.signed_entry(asset)?;
        plain_path(&package.root)?;
        let expected_parent = self.library.join("engines").join("strata");
        require(
            package.root.parent() == Some(expected_parent.as_path()),
            "package is outside this host library",
        )?;
        let record = self.read_record(&package.key)?;
        // The persisted record is a consistency cache, never the expected file
        // table. Derive the expected contents from the current signed manifest
        // and the verified archive (for Control and executable packages) or
        // from the directly signed drafter digest.
        let expected = match &package.key.track.kind {
            Kind::Control => {
                let archive = self.require_verified_archive(asset)?;
                let contents = archive_contents(asset, &archive, &self.library)?;
                check_control_metadata(&package.root, &contents.files, &package.key)?;
                require(package.entry == "strata.py", "incorrect Control entrypoint")?;
                require(
                    package.min_runtime.is_none(),
                    "Control package cannot carry an engine min_runtime",
                )?;
                contents.files
            }
            Kind::Drafter { .. } => {
                let candidate = super::packages::inspect_drafter(&package.root, asset)?;
                require(
                    candidate.key() == &package.key,
                    "installed pack identity changed",
                )?;
                require(candidate.entry() == package.entry, "incorrect pack entry")?;
                canonical_files(candidate.files())?
            }
            _ => {
                let archive = self.require_verified_archive(asset)?;
                let contents = archive_contents(asset, &archive, &self.library)?;
                let candidate = contents
                    .candidate
                    .ok_or_else(|| invalid("verified archive has no component identity"))?;
                require(
                    candidate.key() == &package.key,
                    "installed component identity differs from the verified archive",
                )?;
                require(
                    candidate.min_runtime() == package.min_runtime.as_ref(),
                    "installed component min_runtime differs from the verified archive",
                )?;
                require(
                    candidate.entry() == package.entry,
                    "incorrect component entry",
                )?;
                require(
                    canonical_files(candidate.files())? == contents.files,
                    "verified archive file table is inconsistent",
                )?;
                contents.files
            }
        };
        self.check_record_header(current, package, asset, &record)?;
        require(
            canonical_files(&record.files)? == expected,
            "verification record file table differs from the verified archive",
        )?;
        let actual = actual_files(&package.root, true)?;
        require(
            actual == expected,
            "installed package contents differ from the verified file table",
        )?;
        Ok(())
    }

    fn control_support(&self, package: &Installed, control: &Installed) -> Result<Option<String>> {
        require(
            package.key.track.kind.executable(),
            "Control package must be paired with an executable package",
        )?;
        require(
            control.key.track.kind == Kind::Control
                && control.key.track.platform == package.key.track.platform,
            "Control package does not match the package platform",
        )?;
        self.recheck(package)?;
        self.recheck(control)?;
        Ok(Some(
            "Control compatibility is not certified by this install-side host; unknown combinations are advisory and may be tried explicitly by the user."
                .into(),
        ))
    }

    fn smoke(&self, selection: &Activation) -> Result<()> {
        // Offline structural smoke only: recheck the installed files and pairing.
        // No executable, script or archive member is launched here.
        self.recheck(&selection.package)?;
        if let Some(control) = &selection.control {
            self.recheck(control)?;
            require(
                control.key.track.kind == Kind::Control
                    && control.key.track.platform == selection.package.key.track.platform,
                "Control package does not match the package platform",
            )?;
        }
        Ok(())
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("verification path has no parent"))?;
    plain_path(parent)?;
    fs::create_dir_all(parent)?;
    plain_path(parent)?;
    if exists(path)? {
        plain_path(path)?;
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)
        .map_err(|error| io::Error::new(error.error.kind(), error.error.to_string()))?;
    Ok(())
}

fn persist_record(host: &VerifiedPackageHost, record: &VerificationRecord) -> Result<()> {
    let bytes = serde_json::to_vec(record)
        .map_err(|error| invalid(format!("could not encode verification record: {error}")))?;
    require(
        bytes.len() <= 16 * 1024 * 1024,
        "verification record too large",
    )?;
    write_atomic(&host.verification_record_path(&record.key), &bytes)
}

fn restore_record(host: &VerifiedPackageHost, key: &Key, previous: Option<Vec<u8>>) -> Result<()> {
    let path = host.verification_record_path(key);
    match previous {
        Some(bytes) => write_atomic(&path, &bytes),
        None => match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        },
    }
}

/// Store the verified release archive under the library before publishing the
/// package. Returns `true` when this call created the archive path (so a later
/// failure can remove it again).
fn persist_verified_archive(
    host: &VerifiedPackageHost,
    asset: &Asset,
    archive: &Path,
) -> Result<bool> {
    verify_archive_file(asset, archive)?;
    let path = host.verification_archive_path(&asset.key, &asset.source.name);
    let parent = path
        .parent()
        .ok_or_else(|| invalid("verified archive path has no parent"))?;
    plain_path(parent)?;
    if exists(&path)? {
        plain_path(&path)?;
        verify_archive_file(asset, &path).map_err(|error| {
            invalid(format!(
                "verified archive store holds a different or damaged archive: {error}"
            ))
        })?;
        return Ok(false);
    }
    fs::create_dir_all(parent)?;
    plain_path(parent)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    let mut source = File::open(archive)?;
    io::copy(&mut source, temp.as_file_mut())?;
    temp.as_file_mut().sync_all()?;
    temp.persist(&path)
        .map_err(|error| io::Error::new(error.error.kind(), error.error.to_string()))?;
    if let Err(error) = verify_archive_file(asset, &path) {
        let _ = fs::remove_file(&path);
        let _ = fs::remove_dir(parent);
        return Err(invalid(format!(
            "persisted verified archive failed its digest recheck: {error}"
        )));
    }
    Ok(true)
}

fn remove_persisted_archive(host: &VerifiedPackageHost, key: &Key, archive_name: &str) {
    let path = host.verification_archive_path(key, archive_name);
    let _ = fs::remove_file(&path);
    if let Some(parent) = path.parent() {
        let _ = fs::remove_dir(parent);
    }
}

fn install_lock(library: &Path, key: &Key) -> Result<File> {
    let dir = library.join(".locks").join(INSTALL_LOCK_DIR);
    plain_path(&dir)?;
    fs::create_dir_all(&dir)?;
    plain_path(&dir)?;
    let path = dir.join(format!("{}.lock", key.directory()));
    plain_path(&path)?;
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&path)?;
    fs4::FileExt::lock(&file)?;
    Ok(file)
}

fn check_target(current: &ManifestState, asset: &Asset, target: &TargetFile) -> Result<()> {
    require(
        target.trust.is_trusted()
            && target.trust != ChecksumTrust::MirrorOnly
            && target.trust != ChecksumTrust::Missing,
        "download has no trusted checksum",
    )?;
    require(
        target.name == asset.source.name
            && target.url == asset.source.url
            && target.size == asset.source.size
            && target.sha256.as_deref() == Some(asset.source.sha256.as_str()),
        "download row and producer identity differ",
    )?;
    require(
        leaf(&asset.source.name) && digest_hex(&asset.source.sha256),
        "invalid release asset name or digest",
    )?;
    require(
        crate::update::other::strata_producer_tag(&target.url, &target.name)
            == Some(asset.source.tag.as_str()),
        "download URL differs from the Strata producer",
    )?;
    current.signed_entry(asset)
}

fn verify_archive_file(asset: &Asset, archive: &Path) -> Result<()> {
    plain_path(archive)?;
    require(
        archive.file_name().and_then(|name| name.to_str()) == Some(asset.source.name.as_str()),
        "archive file name differs from the verified asset",
    )?;
    let before = fs::metadata(archive)?;
    require(before.is_file(), "archive is not a regular file")?;
    let hash = sha256_file(archive).map_err(crate_error)?;
    let after = fs::metadata(archive)?;
    plain_path(archive)?;
    require(
        before.len() == asset.source.size
            && after.len() == before.len()
            && hash == asset.source.sha256,
        "archive size or SHA-256 differs from the verified asset",
    )?;
    Ok(())
}

fn extract_archive(
    asset: &Asset,
    archive: &Path,
    dest: &Path,
    sink: &dyn Progress,
    budget: Option<&plinth_runtime::budget::Budget>,
) -> Result<()> {
    plain_path(dest)?;
    fs::create_dir(dest)?;
    plain_path(dest)?;
    if matches!(asset.key.track.kind, Kind::Drafter { .. }) {
        let path = dest.join(&asset.source.name);
        fs::copy(archive, &path)?;
        return Ok(());
    }
    let name = asset.source.name.as_str();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        extract::extract_tar_gz(
            archive,
            dest,
            "unpack verified Strata package",
            sink,
            budget,
        )
        .map_err(crate_error)?;
        return Ok(());
    }
    if name.ends_with(".zip") {
        extract::extract_zip(
            archive,
            dest,
            &|entry| Some(PathBuf::from(entry)),
            "unpack verified Strata package",
            sink,
            budget,
        )
        .map_err(crate_error)?;
        return Ok(());
    }
    Err(invalid("unsupported verified package archive format"))
}

fn now_unix_seconds() -> Result<i64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .map_err(io::Error::other)
}

/// Shared freshness rule for installation and for reopening/selecting installed
/// packages: the manifest snapshot may not lag the library's accepted sequence,
/// and its `expires_at` may not have passed. `now_secs` is explicit so tests can
/// cover the exact boundary without touching the system clock.
fn manifest_freshness_at(
    library: &crate::Library,
    doc: &Doc,
    manifest_sequence: u64,
    now_secs: i64,
) -> Result<u64> {
    let sequence = engine_manifest::Trust::in_library(library).sequence();
    if manifest_sequence < sequence {
        return Err(invalid("a newer engine manifest has already been accepted"));
    }
    if let Some(at) = &doc.expires_at {
        if !crate::build_manifest::parse_rfc3339_utc(at)
            .is_some_and(|t| t >= now_secs)
        {
            return Err(invalid("the cached engine manifest has expired"));
        }
    }
    Ok(sequence)
}

/// A previously verified snapshot can expire or fall behind the library watermark.
pub(crate) fn current_sequence(lib: &crate::Library, manifest: &TrustedManifest) -> Result<u64> {
    let now = now_unix_seconds()?;
    manifest_freshness_at(lib, manifest.doc(), manifest.sequence(), now)
}

/// Explicitly install one signed package without changing the selection.
/// Build the host, policy and store together. In particular, an existing
/// destination must be reopened by this updater's verified policy.
pub fn install_verified_package(
    updater: &Updater,
    asset: &Asset,
    target: &TargetFile,
    sink: &dyn Progress,
) -> Result<Installed> {
    let lib = updater.library();
    let manifest = updater
        .trusted_manifest()
        .map_err(|e| unavailable(&e.sentence()))?;
    let sequence = current_sequence(lib, &manifest)?;
    let host = &VerifiedPackageHost::new(lib.root(), &manifest, sequence)?;
    let policy = &SignedPackagePolicy::new(&manifest, sequence, host)?;
    let store = &Store::new(lib.root(), policy)?;
    check_target(host.current_manifest()?, asset, target)?;

    // Serialize the record-and-publish step for this exact package key. The
    // existing store also locks its destination, so other writers are covered
    // even when they do not use this installer.
    let _install_lock = install_lock(host.library(), &asset.key)?;
    current_sequence(lib, &manifest)?;

    let destination = store.destination(&asset.key);
    if exists(&destination)? {
        let existing = store.open(&destination).map_err(|error| {
            invalid(format!(
                "an existing package at the destination cannot be verified and was left untouched: {error}"
            ))
        })?;
        require(
            existing.key == asset.key,
            "destination holds another package",
        )?;
        require(
            existing.source.as_ref() == Some(asset),
            "another release already occupies this package destination; refusing to replace it",
        )?;
        current_sequence(lib, &manifest)?;
        return Ok(existing);
    }

    let stage = tempfile::Builder::new()
        .prefix(".strata-package-")
        .tempdir_in(host.library())?;
    plain_path(stage.path())?;
    let archive = stage.path().join(&asset.source.name);
    plain_path(&archive)?;
    updater
        .fetch_release_file(target, &archive, sink)
        .map_err(crate_error)?;
    verify_archive_file(asset, &archive)?;

    let unpacked = stage.path().join("unpacked");
    let budget = updater.budget().map_err(crate_error)?;
    extract_archive(asset, &archive, &unpacked, sink, budget.as_ref())?;
    plain_path(&unpacked)?;

    let mut candidate: Option<Candidate> = None;
    let files = match &asset.key.track.kind {
        Kind::Control => {
            let actual = actual_files(&unpacked, false)?;
            let files = canonical_files(&actual)?;
            check_control_metadata(&unpacked, &files, &asset.key)?;
            files
        }
        Kind::Drafter { .. } => {
            let inspected = super::packages::inspect_drafter(&unpacked, asset)?;
            require(
                inspected.key() == &asset.key,
                "archive pack identity differs from the signed release",
            )?;
            let files = verify_files(&unpacked, inspected.files())?;
            candidate = Some(inspected);
            files
        }
        _ => {
            let platform = asset
                .key
                .track
                .platform
                .as_deref()
                .ok_or_else(|| invalid("executable package has no platform"))?;
            let inspected = super::packages::inspect(&unpacked, platform)?;
            require(
                inspected.key() == &asset.key,
                "archive component identity differs from the signed release",
            )?;
            require(
                inspected.min_runtime() == asset.min_runtime.as_ref(),
                "archive min_runtime differs from the signed release",
            )?;
            let files = verify_files(&unpacked, inspected.files())?;
            candidate = Some(inspected);
            files
        }
    };

    current_sequence(lib, &manifest)?;
    let record = VerificationRecord {
        schema: RECORD_SCHEMA,
        key: asset.key.clone(),
        asset: asset.clone(),
        archive_name: asset.source.name.clone(),
        archive_size: asset.source.size,
        archive_sha256: asset.source.sha256.clone(),
        manifest_sequence: manifest.sequence(),
        files,
    };
    let record_path = host.verification_record_path(&asset.key);
    if exists(&record_path)? {
        plain_path(&record_path)?;
    }
    let previous_record = match fs::read(&record_path) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };
    // Persist the verified archive (the trusted content proof independent of
    // the writable package receipt) and then the fact record before publishing
    // the package. A concurrent open of the new destination can recheck it,
    // and a failed write leaves neither a half-installed package nor a record.
    let archive_created = if needs_verified_archive(&asset.key.track.kind) {
        persist_verified_archive(host, asset, &archive)?
    } else {
        false
    };
    if let Err(error) = persist_record(host, &record) {
        if archive_created {
            remove_persisted_archive(host, &asset.key, &asset.source.name);
        }
        return Err(error);
    }

    // Route every staging error after persistence through the same rollback.
    let publish = || match &asset.key.track.kind {
        Kind::Control => policy.install_control(
            store,
            asset.clone(),
            target,
            &archive,
            &unpacked,
            &record.files,
        ),
        _ => {
            let inspected = candidate.ok_or_else(|| invalid("missing inspected package"))?;
            let staged = policy.stage(asset.clone(), target, &archive, inspected)?;
            policy.install(store, staged)
        }
    };
    match publish() {
        Ok(installed) => {
            require(
                installed.key == asset.key,
                "installed package identity differs from the signed release",
            )?;
            Ok(installed)
        }
        Err(error) => {
            if archive_created {
                remove_persisted_archive(host, &asset.key, &asset.source.name);
            }
            if let Err(restore) = restore_record(host, &asset.key, previous_record) {
                return Err(invalid(format!(
                    "{error}; additionally the verification record could not be restored: {restore}"
                )));
            }
            Err(error)
        }
    }
}

/// Stable hash helper for diagnostics only; it carries no trust decision.
pub fn verification_identity(record_key: &Key, files: &[FileEntry]) -> Result<String> {
    let files = canonical_files(files)?;
    let mut hash = Sha256::new();
    hash.update(record_key.directory().as_bytes());
    for file in files {
        hash.update(file.path.as_bytes());
        hash.update(file.bytes.to_le_bytes());
        hash.update(file.sha256.as_bytes());
    }
    Ok(hex::encode(hash.finalize()))
}

#[cfg(test)]
mod tests;
