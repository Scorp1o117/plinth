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
use plinth_runtime::budget::{Budget, ChargeClaim, Deleted};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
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

pub(crate) fn plain_path(path: &Path) -> Result<()> {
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
    budget: Option<&Budget>,
    sink: &dyn Progress,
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
    let written = extract_archive(asset, archive, &unpacked, sink, budget)?;
    plain_path(&unpacked)?;
    let result = (|| -> Result<ArchiveContents> {
        if sink.cancelled() {
            return Err(crate_error(crate::Error::Cancelled));
        }
        let contents = match &asset.key.track.kind {
            Kind::Control => {
                let actual = actual_files(&unpacked, false)?;
                let files = canonical_files(&actual)?;
                check_control_metadata(&unpacked, &files, &asset.key)?;
                ArchiveContents {
                    files,
                    candidate: None,
                }
            }
            Kind::Drafter { .. } => {
                let inspected = super::packages::inspect_drafter(&unpacked, asset)?;
                let files = verify_files(&unpacked, inspected.files())?;
                ArchiveContents {
                    files,
                    candidate: Some(inspected),
                }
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
                ArchiveContents {
                    files,
                    candidate: Some(inspected),
                }
            }
        };
        if sink.cancelled() {
            return Err(crate_error(crate::Error::Cancelled));
        }
        Ok(contents)
    })();
    let closed = scratch.close();
    if closed.is_ok() && written > 0 {
        if let Some(budget) = budget {
            budget
                .give_back_deleted(
                    &[Deleted {
                        path: unpacked,
                        freed: written,
                    }],
                    "verification unpack",
                )
                .map_err(|error| crate_error(error.into()))?;
        }
    }
    closed?;
    result
}

pub(super) fn archive_files(
    asset: &Asset,
    archive: &Path,
    scratch_parent: &Path,
    budget: Option<&Budget>,
    sink: &dyn Progress,
) -> Result<Vec<FileEntry>> {
    Ok(archive_contents(asset, archive, scratch_parent, budget, sink)?.files)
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
    budget: Option<Budget>,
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
        let budget = crate::Library::new(library.to_path_buf())
            .budget()
            .map_err(crate_error)?;
        Ok(Self {
            library: library.to_path_buf(),
            manifest: Some(ManifestState::from_trusted(manifest, accepted_sequence)?),
            budget,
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
        let budget = updater.budget().map_err(crate_error)?;
        Ok(Self::new(library, &trusted, accepted_sequence)?.with_budget(budget))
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
        let budget = crate::Library::new(library.to_path_buf())
            .budget()
            .map_err(crate_error)?;
        Ok(Self {
            library: library.to_path_buf(),
            manifest: None,
            budget,
        })
    }

    pub(crate) fn with_budget(mut self, budget: Option<Budget>) -> Self {
        self.budget = budget;
        self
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
                let contents = archive_contents(
                    asset,
                    &archive,
                    &self.library,
                    self.budget.as_ref(),
                    &NoProgress,
                )?;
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
                let contents = archive_contents(
                    asset,
                    &archive,
                    &self.library,
                    self.budget.as_ref(),
                    &NoProgress,
                )?;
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

    fn library_root(&self) -> Option<&Path> {
        Some(&self.library)
    }

    fn budget(&self) -> Option<Budget> {
        self.budget.clone()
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

struct RetainedArchive {
    path: PathBuf,
    created: bool,
    claim: Option<ChargeClaim>,
    staged_source: PathBuf,
}

fn refund_deleted(
    budget: Option<&Budget>,
    path: &Path,
    freed: u64,
    what: &str,
) -> Result<()> {
    if let Some(budget) = budget {
        if freed > 0 {
            budget
                .give_back_deleted(
                    &[Deleted {
                        path: path.to_path_buf(),
                        freed,
                    }],
                    what,
                )
                .map_err(|error| crate_error(error.into()))?;
        }
    }
    Ok(())
}

fn remove_retained_archive(
    asset: &Asset,
    retained: &RetainedArchive,
    budget: Option<&Budget>,
    refund_path: &Path,
) -> Result<()> {
    if !retained.created {
        return Ok(());
    }
    let removed = match fs::remove_file(&retained.path) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(invalid(format!(
                "could not remove retained archive {}: {error}",
                retained.path.display()
            )))
        }
    };
    if removed {
        refund_deleted(
            budget,
            refund_path,
            asset.source.size,
            "removed failed installation's retained Strata archive",
        )?;
    }
    if let Some(parent) = retained.path.parent() {
        if let Err(error) = fs::remove_dir(parent) {
            if error.kind() != io::ErrorKind::NotFound
                && error.kind() != io::ErrorKind::DirectoryNotEmpty
            {
                return Err(invalid(format!(
                    "could not remove retained archive parent {}: {error}",
                    parent.display()
                )));
            }
        }
    }
    Ok(())
}

fn budget_ledger_key(library: &Path, path: &Path) -> Result<String> {
    let relative = path
        .strip_prefix(library)
        .map_err(|_| invalid("budget path is outside the library"))?;
    let mut key = String::new();
    for part in relative.components() {
        let part = part.as_os_str().to_string_lossy().to_lowercase();
        if part.is_empty() || part == "." {
            continue;
        }
        if !key.is_empty() {
            key.push('/');
        }
        key.push_str(&part);
    }
    require(!key.is_empty(), "empty budget path")?;
    Ok(key)
}

/// Account for a downloaded archive that an injected downloader did not
/// charge before extracting it. A charge already recorded for the exact
/// archive path (the normal downloader transfers its partial-file charge to
/// the destination) is left untouched, so a metered download is never charged
/// twice.
fn ensure_archive_charged(
    budget: &Budget,
    library: &Path,
    archive: &Path,
    size: u64,
) -> Result<()> {
    let key = budget_ledger_key(library, archive)?;
    let already = budget
        .charged_paths()
        .map_err(|error| crate_error(error.into()))?
        .into_iter()
        .filter(|(path, _)| path == &key)
        .map(|(_, bytes)| bytes)
        .sum::<u64>();
    if already >= size {
        return Ok(());
    }
    let missing = size - already;
    let charge = (|| -> std::result::Result<(), plinth_runtime::budget::BudgetError> {
        let tally = budget.begin("account for verified Strata archive before extraction", missing)?;
        if let Err(error) = tally.wrote(missing) {
            tally.refund();
            return Err(error);
        }
        if let Err(error) = tally.charge_path(archive, missing) {
            tally.refund();
            return Err(error);
        }
        if let Err(error) = tally.finish() {
            tally.refund();
            return Err(error);
        }
        Ok(())
    })();
    charge.map_err(|error| crate_error(error.into()))
}

fn tree_file_bytes(root: &Path) -> u64 {
    let mut total = 0u64;
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                dirs.push(path);
            } else if metadata.is_file() {
                total = total.saturating_add(metadata.len());
            }
        }
    }
    total
}

fn cleanup_stage(stage: tempfile::TempDir, budget: Option<&Budget>) -> Result<()> {
    let path = stage.path().to_path_buf();
    let display = path.display().to_string();
    let freed = tree_file_bytes(&path);
    stage
        .close()
        .map_err(|error| invalid(format!("could not remove staging directory {display}: {error}")))?;
    if freed > 0 {
        if let Some(budget) = budget {
            budget
                .give_back_deleted(
                    &[Deleted { path, freed }],
                    "removed failed verified Strata staging",
                )
                .map_err(|error| crate_error(error.into()))?;
        }
    }
    Ok(())
}

fn remove_drafter_archive(
    archive: &Path,
    size: u64,
    budget: Option<&Budget>,
) -> Result<()> {
    let removed = match fs::remove_file(archive) {
        Ok(()) => true,
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(invalid(format!(
                "could not remove staged Strata drafter archive {}: {error}",
                archive.display()
            )))
        }
    };
    if removed {
        refund_deleted(
            budget,
            archive,
            size,
            "removed staged Strata drafter archive",
        )?;
    }
    Ok(())
}

#[cfg(test)]
std::thread_local! {
    static AFTER_PAYLOAD_CLAIM_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn set_after_payload_claim_hook(hook: impl FnOnce() + 'static) {
    AFTER_PAYLOAD_CLAIM_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_after_payload_claim_hook() {
    AFTER_PAYLOAD_CLAIM_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_after_payload_claim_hook() {
    #[cfg(test)]
    AFTER_PAYLOAD_CLAIM_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

#[cfg(test)]
std::thread_local! {
    static AFTER_ARCHIVE_CLAIM_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn set_after_archive_claim_hook(hook: impl FnOnce() + 'static) {
    AFTER_ARCHIVE_CLAIM_HOOK.with(|slot| {
        *slot.borrow_mut() = Some(Box::new(hook));
    });
}

#[cfg(test)]
fn clear_after_archive_claim_hook() {
    AFTER_ARCHIVE_CLAIM_HOOK.with(|slot| {
        *slot.borrow_mut() = None;
    });
}

fn run_after_archive_claim_hook() {
    #[cfg(test)]
    AFTER_ARCHIVE_CLAIM_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

#[cfg(test)]
std::thread_local! {
    static AFTER_RETAINED_CLAIM_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    static AFTER_RETAINED_MOVE_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    static AFTER_RECORD_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
    static AFTER_RECOVERY_CLEANUP_HOOK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        std::cell::RefCell::new(None);
}

#[cfg(test)]
fn set_after_retained_claim_hook(hook: impl FnOnce() + 'static) {
    AFTER_RETAINED_CLAIM_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
fn set_after_retained_move_hook(hook: impl FnOnce() + 'static) {
    AFTER_RETAINED_MOVE_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
fn set_after_record_hook(hook: impl FnOnce() + 'static) {
    AFTER_RECORD_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

#[cfg(test)]
fn set_after_recovery_cleanup_hook(hook: impl FnOnce() + 'static) {
    AFTER_RECOVERY_CLEANUP_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
}

fn run_after_retained_claim_hook() {
    #[cfg(test)]
    AFTER_RETAINED_CLAIM_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

fn run_after_retained_move_hook() {
    #[cfg(test)]
    AFTER_RETAINED_MOVE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

fn run_after_record_hook() {
    #[cfg(test)]
    AFTER_RECORD_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

fn run_after_recovery_cleanup_hook() {
    #[cfg(test)]
    AFTER_RECOVERY_CLEANUP_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

fn commit_retained_archive_claim(
    retained: &mut Option<RetainedArchive>,
    budget: Option<&Budget>,
    published: &str,
) -> Result<()> {
    let Some(retained) = retained.as_mut() else { return Ok(()) };
    let Some(claim) = retained.claim.clone() else { return Ok(()) };
    let Some(budget) = budget else {
        return Err(invalid("retained archive charge claim without a budget"));
    };
    match budget.commit_charge_claim(&claim) {
        Ok(()) => {
            retained.claim = None;
            Ok(())
        }
        Err(error) => Err(invalid(format!(
            "{published} but its retained archive charge claim {} at {} could not be committed: {error}",
            claim.token(),
            claim.to_key()
        ))),
    }
}

fn transfer_payload_claim(
    budget: &Budget,
    from: &Path,
    to: &Path,
    bytes: u64,
) -> Result<ChargeClaim> {
    budget
        .claim_charge_transfer(from, to, bytes)
        .map_err(|error| {
            invalid(format!(
                "could not transfer staged payload charge claim from {} to {}: {error}",
                from.display(),
                to.display()
            ))
        })
}

fn rollback_failed(original: io::Error, rollback: io::Error) -> io::Error {
    io::Error::new(
        original.kind(),
        format!("{original}; rollback failed: {rollback}"),
    )
}

fn publication_left_destination(error: &io::Error, destination: &Path) -> bool {
    error.to_string().contains("cannot retract package") && destination.exists()
}

fn find_staging_dir_for_claim(library: &Path, component: &str) -> Result<Option<PathBuf>> {
    if !component.starts_with(".strata-package-") {
        return Ok(None);
    }
    let mut matches = Vec::new();
    for entry in fs::read_dir(library)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(".strata-package-") && name.to_lowercase() == component.to_lowercase() {
            matches.push(entry.path());
        }
    }
    if matches.len() > 1 {
        return Err(invalid(format!(
            "multiple interrupted staging directories match {component}; preserving all staging content, occupancy and evidence"
        )));
    }
    Ok(matches.pop())
}

fn read_interrupted_record(
    host: &VerifiedPackageHost,
    asset: &Asset,
) -> Result<Option<VerificationRecord>> {
    let path = host.verification_record_path(&asset.key);
    plain_path(&path)?;
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let record: VerificationRecord = serde_json::from_slice(&bytes).map_err(|error| {
        invalid(format!(
            "interrupted verification record is invalid: {error}; preserving occupancy and staging evidence"
        ))
    })?;
    require(
        record.schema == RECORD_SCHEMA
            && record.key == asset.key
            && record.asset == *asset
            && record.archive_name == asset.source.name
            && record.archive_size == asset.source.size
            && record.archive_sha256 == asset.source.sha256,
        "interrupted verification record does not match this signed release; preserving occupancy and staging evidence",
    )?;
    Ok(Some(record))
}

fn archive_files_from_signed_archive(
    host: &VerifiedPackageHost,
    asset: &Asset,
    archive: &Path,
    budget: &Budget,
) -> Result<Vec<FileEntry>> {
    plain_path(archive)?;
    let contents = archive_contents(
        asset,
        archive,
        host.library(),
        Some(budget),
        &NoProgress,
    )
    .map_err(|error| {
        invalid(format!(
            "could not derive expected files from interrupted archive {}: {error}; preserving occupancy, staging evidence and diagnostics",
            archive.display()
        ))
    })?;
    match &asset.key.track.kind {
        Kind::Control => Ok(contents.files),
        _ => {
            let candidate = contents.candidate.ok_or_else(|| {
                invalid(format!(
                    "interrupted archive {} has no component identity; preserving occupancy, staging evidence and diagnostics",
                    archive.display()
                ))
            })?;
            if candidate.key() != &asset.key || candidate.min_runtime() != asset.min_runtime.as_ref() {
                return Err(invalid(format!(
                    "interrupted archive {} identity differs from the signed release; preserving occupancy, staging evidence and diagnostics",
                    archive.display()
                )));
            }
            Ok(contents.files)
        }
    }
}

fn reconcile_interrupted_install(
    host: &VerifiedPackageHost,
    asset: &Asset,
    destination: &Path,
    budget: &Budget,
) -> Result<()> {
    let library = host.library();
    let destination_key = budget_ledger_key(library, destination)?;
    let retained_path = host.verification_archive_path(&asset.key, &asset.source.name);
    let retained_key = budget_ledger_key(library, &retained_path)?;
    let needs_archive = needs_verified_archive(&asset.key.track.kind);
    let claims = budget.claims().map_err(|error| crate_error(error.into()))?;
    let payload_claims: Vec<ChargeClaim> = claims
        .iter()
        .filter(|claim| claim.to_key() == destination_key)
        .cloned()
        .collect();
    let retained_claims: Vec<ChargeClaim> = if needs_archive {
        claims
            .iter()
            .filter(|claim| claim.to_key() == retained_key)
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    if payload_claims.is_empty() && retained_claims.is_empty() {
        return Ok(());
    }
    if payload_claims.len() > 1 || retained_claims.len() > 1 {
        return Err(invalid(format!(
            "interrupted install has ambiguous ledger claims (payload={}, retained={}); preserving occupancy, staging evidence and diagnostics",
            payload_claims.len(),
            retained_claims.len()
        )));
    }
    let payload_claim = payload_claims.first().cloned();
    let retained_claim = retained_claims.first().cloned();
    let mut stage_dir: Option<PathBuf> = None;
    if let Some(claim) = &payload_claim {
        let parts: Vec<&str> = claim.from_key().split('/').collect();
        if parts.len() != 2 || !parts[0].starts_with(".strata-package-") || parts[1] != "unpacked" {
            return Err(invalid(format!(
                "interrupted payload claim {} has unexpected source key {}; preserving occupancy, staging content and evidence",
                claim.token(),
                claim.from_key()
            )));
        }
        let dir = find_staging_dir_for_claim(library, parts[0])?.ok_or_else(|| {
            invalid(format!(
                "interrupted payload claim {} source staging directory {} is missing; preserving occupancy and evidence",
                claim.token(),
                parts[0]
            ))
        })?;
        plain_path(&dir)?;
        let metadata = fs::symlink_metadata(&dir)?;
        if !metadata.is_dir() || metadata.is_symlink() {
            return Err(invalid(format!(
                "interrupted payload claim {} source staging path {} is not a plain directory; preserving occupancy and evidence",
                claim.token(),
                dir.display()
            )));
        }
        let unpacked = dir.join("unpacked");
        let actual_key = budget_ledger_key(library, &unpacked)?;
        if actual_key != claim.from_key() {
            return Err(invalid(format!(
                "interrupted payload claim {} source key {} does not match staging path {}; preserving occupancy and evidence",
                claim.token(),
                claim.from_key(),
                unpacked.display()
            )));
        }
        stage_dir = Some(dir);
    }
    if let Some(claim) = &retained_claim {
        if claim.bytes() != asset.source.size {
            return Err(invalid(format!(
                "interrupted retained archive claim {} has {} bytes but release archive is {} bytes; preserving occupancy and evidence",
                claim.token(),
                claim.bytes(),
                asset.source.size
            )));
        }
        let parts: Vec<&str> = claim.from_key().split('/').collect();
        let expected_suffix = asset.source.name.to_lowercase();
        if parts.len() != 2
            || !parts[0].starts_with(".strata-package-")
            || claim.from_key() != format!("{}/{}", parts[0], expected_suffix)
        {
            return Err(invalid(format!(
                "interrupted retained claim {} has unexpected source key {}; preserving occupancy, staging content and evidence",
                claim.token(),
                claim.from_key()
            )));
        }
        if let Some(dir) = find_staging_dir_for_claim(library, parts[0])? {
            plain_path(&dir)?;
            let metadata = fs::symlink_metadata(&dir)?;
            if !metadata.is_dir() || metadata.is_symlink() {
                return Err(invalid(format!(
                    "interrupted retained claim {} source staging path {} is not a plain directory; preserving occupancy and evidence",
                    claim.token(),
                    dir.display()
                )));
            }
            let staged_archive = dir.join(&asset.source.name);
            let actual_key = budget_ledger_key(library, &staged_archive)?;
            if actual_key != claim.from_key() {
                return Err(invalid(format!(
                    "interrupted retained claim {} source key {} does not match staging path {}; preserving occupancy and evidence",
                    claim.token(),
                    claim.from_key(),
                    staged_archive.display()
                )));
            }
            if let Some(existing) = &stage_dir {
                if existing != &dir {
                    return Err(invalid(format!(
                        "interrupted payload and retained-archive claims point to different staging directories ({} vs {}); preserving occupancy, staging content and evidence",
                        existing.display(),
                        dir.display()
                    )));
                }
            } else {
                stage_dir = Some(dir);
            }
        } else if payload_claim.is_none() {
            // A previous recovery completed staging cleanup and was stopped
            // before committing this exact archive claim. The verified
            // retained archive is still the proof; commit only the marker so a
            // fresh install can safely reuse it.
            plain_path(&retained_path)?;
            if !exists(&retained_path)? {
                return Err(invalid(format!(
                    "interrupted retained claim {} has no staging source directory and retained archive {} is missing; preserving occupancy and evidence",
                    claim.token(),
                    retained_path.display()
                )));
            }
            verify_archive_file(asset, &retained_path).map_err(|error| {
                invalid(format!(
                    "interrupted retained archive {} cannot be verified: {error}; preserving occupancy and evidence",
                    retained_path.display()
                ))
            })?;
            let _ = read_interrupted_record(host, asset)?;
            budget.commit_charge_claim(claim).map_err(|error| {
                invalid(format!(
                    "could not commit resumable interrupted retained archive claim {} (from {} to {}): {error}; retained archive, occupancy and evidence preserved",
                    claim.token(),
                    claim.from_key(),
                    claim.to_key()
                ))
            })?;
            return Ok(());
        } else {
            return Err(invalid(format!(
                "interrupted retained claim {} source staging directory {} is missing while a payload claim remains; preserving occupancy and evidence",
                claim.token(),
                parts[0]
            )));
        }
    }
    let Some(stage_dir) = stage_dir else {
        return Err(invalid(
            "interrupted install claims have no resolvable staging state; preserving occupancy and evidence",
        ));
    };
    plain_path(&stage_dir)?;
    let unpacked = stage_dir.join("unpacked");
    let staged_archive = stage_dir.join(&asset.source.name);
    let retained_exists = if needs_archive {
        plain_path(&retained_path)?;
        exists(&retained_path)?
    } else {
        false
    };
    let staged_archive_exists = exists(&staged_archive)?;
    let mut retained_needs_move = false;
    let mut archive_for_derivation: Option<PathBuf> = None;
    if needs_archive {
        if let Some(claim) = &retained_claim {
            if retained_exists {
                if staged_archive_exists {
                    return Err(invalid(format!(
                        "interrupted retained archive exists at both {} and {}; preserving occupancy, staging content and evidence",
                        staged_archive.display(),
                        retained_path.display()
                    )));
                }
                verify_archive_file(asset, &retained_path).map_err(|error| {
                    invalid(format!(
                        "interrupted retained archive {} cannot be verified: {error}; preserving occupancy and evidence",
                        retained_path.display()
                    ))
                })?;
                archive_for_derivation = Some(retained_path.clone());
            } else {
                if !staged_archive_exists {
                    return Err(invalid(format!(
                        "interrupted retained claim {} has neither staged archive {} nor retained archive {}; preserving occupancy, staging content and evidence",
                        claim.token(),
                        staged_archive.display(),
                        retained_path.display()
                    )));
                }
                plain_path(&staged_archive)?;
                let metadata = fs::symlink_metadata(&staged_archive)?;
                if !metadata.is_file() || metadata.is_symlink() {
                    return Err(invalid(format!(
                        "interrupted staged archive {} is not a regular file; preserving occupancy and evidence",
                        staged_archive.display()
                    )));
                }
                verify_archive_file(asset, &staged_archive).map_err(|error| {
                    invalid(format!(
                        "interrupted staged archive {} cannot be verified: {error}; preserving occupancy and evidence",
                        staged_archive.display()
                    ))
                })?;
                retained_needs_move = true;
                archive_for_derivation = Some(staged_archive.clone());
            }
        } else if retained_exists {
            verify_archive_file(asset, &retained_path).map_err(|error| {
                invalid(format!(
                    "existing retained archive {} cannot be verified: {error}; preserving occupancy and evidence",
                    retained_path.display()
                ))
            })?;
            archive_for_derivation = Some(retained_path.clone());
        }
    } else if staged_archive_exists {
        plain_path(&staged_archive)?;
        let metadata = fs::symlink_metadata(&staged_archive)?;
        if !metadata.is_file() || metadata.is_symlink() {
            return Err(invalid(format!(
                "interrupted staged archive {} is not a regular file; preserving occupancy and evidence",
                staged_archive.display()
            )));
        }
        verify_archive_file(asset, &staged_archive).map_err(|error| {
            invalid(format!(
                "interrupted staged archive {} cannot be verified: {error}; preserving occupancy and evidence",
                staged_archive.display()
            ))
        })?;
    }
    let record = read_interrupted_record(host, asset)?;
    let expected_files = if let Some(record) = &record {
        let files = canonical_files(&record.files)?;
        let total = files
            .iter()
            .map(|file| file.bytes)
            .fold(0u64, u64::saturating_add);
        if let Some(claim) = &payload_claim {
            if claim.bytes() != total {
                return Err(invalid(format!(
                    "interrupted payload claim {} has {} bytes but the verification record lists {} payload bytes; preserving occupancy and staging evidence",
                    claim.token(),
                    claim.bytes(),
                    total
                )));
            }
        }
        files
    } else {
        if payload_claim.is_some() {
            return Err(invalid(format!(
                "interrupted payload claim {} exists but verification record is missing; preserving occupancy, staging evidence and diagnostics",
                payload_claim.as_ref().map(ChargeClaim::token).unwrap_or("")
            )));
        }
        let archive = archive_for_derivation.as_ref().ok_or_else(|| {
            invalid(
                "interrupted retained claim has no verification record and no verified archive to derive expected files; preserving occupancy, staging evidence and diagnostics",
            )
        })?;
        archive_files_from_signed_archive(host, asset, archive, budget)?
    };

    let mut child_names: Vec<String> = fs::read_dir(&stage_dir)?
        .filter_map(|entry| {
            entry
                .ok()
                .map(|entry| entry.file_name().to_string_lossy().to_string())
        })
        .collect();
    child_names.sort();
    let mut expected_names = vec!["unpacked".to_string()];
    if needs_archive {
        if retained_needs_move {
            expected_names.push(asset.source.name.clone());
        }
    } else {
        expected_names.push(asset.source.name.clone());
    }
    expected_names.sort();
    if child_names != expected_names {
        return Err(invalid(format!(
            "interrupted staging {} contains unexpected entries {:?} (expected {:?}); preserving concurrent files, occupancy, staging evidence and diagnostics",
            stage_dir.display(),
            child_names,
            expected_names
        )));
    }
    plain_path(&unpacked)?;
    let unpacked_meta = fs::symlink_metadata(&unpacked)?;
    if !unpacked_meta.is_dir() || unpacked_meta.is_symlink() {
        return Err(invalid(format!(
            "interrupted staging payload {} is not a plain directory; preserving occupancy and staging evidence",
            unpacked.display()
        )));
    }
    verify_files(&unpacked, &expected_files).map_err(|error| {
        invalid(format!(
            "interrupted staging payload {} does not match its verified file table: {error}; preserving concurrent files, occupancy, staging evidence and diagnostics",
            unpacked.display()
        ))
    })?;

    if let Some(claim) = &payload_claim {
        budget.reverse_charge_claim(claim).map_err(|error| {
            invalid(format!(
                "could not reverse interrupted payload claim {} (from {} to {}): {error}; preserving occupancy, staging content and evidence",
                claim.token(),
                claim.from_key(),
                claim.to_key()
            ))
        })?;
    }
    if retained_needs_move {
        let parent = retained_path.parent().ok_or_else(|| {
            invalid("interrupted retained archive path has no parent; preserving occupancy and evidence")
        })?;
        plain_path(parent)?;
        fs::create_dir_all(parent)?;
        plain_path(parent)?;
        if exists(&retained_path)? {
            return Err(invalid(format!(
                "interrupted retained archive target {} appeared during recovery; preserving occupancy, staging content and evidence",
                retained_path.display()
            )));
        }
        if let Err(error) = fs::rename(&staged_archive, &retained_path) {
            return Err(invalid(format!(
                "could not complete interrupted archive move {} to {}: {error}; preserving occupancy, staging content and evidence",
                staged_archive.display(),
                retained_path.display()
            )));
        }
        if let Err(error) = verify_archive_file(asset, &retained_path) {
            let _ = fs::rename(&retained_path, &staged_archive);
            return Err(invalid(format!(
                "completed retained archive {} failed verification: {error}; preserved staged archive, occupancy and evidence",
                retained_path.display()
            )));
        }
    }
    let mut removed_bytes = 0u64;
    let mut cleanup_errors: Vec<String> = Vec::new();
    let mut dirs = HashSet::new();
    for file in &expected_files {
        let path = unpacked.join(&file.path);
        let mut current = path.parent();
        while let Some(dir) = current {
            if dir == unpacked || !dir.starts_with(&unpacked) {
                break;
            }
            dirs.insert(dir.to_path_buf());
            current = dir.parent();
        }
    }
    let mut dirs: Vec<PathBuf> = dirs.into_iter().collect();
    dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    for file in &expected_files {
        let path = unpacked.join(&file.path);
        let links = plinth_runtime::link_count(&path);
        if links == Some(1) {
            match fs::remove_file(&path) {
                Ok(()) => removed_bytes = removed_bytes.saturating_add(file.bytes),
                Err(error) if error.kind() == io::ErrorKind::NotFound => cleanup_errors.push(format!(
                    "interrupted staged file {} disappeared before reconciliation",
                    path.display()
                )),
                Err(error) => cleanup_errors.push(format!(
                    "could not remove interrupted staged file {}: {error}",
                    path.display()
                )),
            }
        }
        // Otherwise another hard link survives: keep the staged file and its
        // charge in place instead of claiming freed bytes or deleting unknown
        // concurrent data.
    }
    for dir in dirs {
        match fs::remove_dir(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
            Err(error) => cleanup_errors.push(format!(
                "could not remove interrupted staging directory {}: {error}",
                dir.display()
            )),
        }
    }
    match fs::remove_dir(&unpacked) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
        Err(error) => cleanup_errors.push(format!(
            "preserved interrupted staging directory {}: {error}",
            unpacked.display()
        )),
    }
    if !needs_archive {
        let links = plinth_runtime::link_count(&staged_archive);
        if links == Some(1) {
            match fs::remove_file(&staged_archive) {
                Ok(()) => removed_bytes = removed_bytes.saturating_add(asset.source.size),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => cleanup_errors.push(format!(
                    "could not remove interrupted staged archive {}: {error}",
                    staged_archive.display()
                )),
            }
        }
    }
    match fs::remove_dir(&stage_dir) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => {}
        Err(error) => cleanup_errors.push(format!(
            "preserved interrupted staging directory {}: {error}",
            stage_dir.display()
        )),
    }
    if removed_bytes > 0 {
        budget
            .give_back_deleted(
                &[Deleted {
                    path: stage_dir.clone(),
                    freed: removed_bytes,
                }],
                "reconciled interrupted verified Strata staging",
            )
            .map_err(|error| {
                invalid(format!(
                    "could not refund removed interrupted staging bytes: {error}; remaining occupancy and staging evidence preserved"
                ))
            })?;
    }
    if !cleanup_errors.is_empty() {
        return Err(invalid(format!(
            "interrupted install reconciliation preserved remaining staging content and diagnostics: {}",
            cleanup_errors.join("; ")
        )));
    }
    run_after_recovery_cleanup_hook();
    if let Some(claim) = &retained_claim {
        budget.commit_charge_claim(claim).map_err(|error| {
            invalid(format!(
                "could not commit interrupted retained archive claim {} (from {} to {}): {error}; retained archive, occupancy and evidence preserved",
                claim.token(),
                claim.from_key(),
                claim.to_key()
            ))
        })?;
    }
    Ok(())
}

fn persist_verified_archive(
    host: &VerifiedPackageHost,
    asset: &Asset,
    archive: &Path,
    budget: Option<&Budget>,
) -> Result<RetainedArchive> {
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
        // The staged download is a duplicate of the retained archive. Remove
        // it now and return its charge so it does not count as retained bytes.
        plain_path(archive)?;
        fs::remove_file(archive)?;
        refund_deleted(
            budget,
            archive,
            asset.source.size,
            "removed duplicate staged Strata archive",
        )?;
        return Ok(RetainedArchive {
            path,
            created: false,
            claim: None,
            staged_source: archive.to_path_buf(),
        });
    }
    plain_path(archive)?;
    let size = asset.source.size;
    // The staged archive was charged before extraction. Claim that exact
    // record onto the still-uncharged retained path atomically; the claim is
    // kept in InstallRollback so a failed install reverses only this
    // operation's ownership and never refunds a replacement record.
    let claim = if let Some(budget) = budget {
        Some(
            budget
                .claim_charge_transfer(archive, &path, size)
                .map_err(|error| {
                    invalid(format!(
                        "could not claim retained archive charge from {} to {} ({} bytes): {error}",
                        archive.display(),
                        path.display(),
                        size
                    ))
                })?,
        )
    } else {
        None
    };
    run_after_retained_claim_hook();
    if let Err(error) = fs::create_dir_all(parent) {
        if let (Some(claim), Some(budget)) = (claim.as_ref(), budget) {
            if let Err(reverse) = budget.reverse_charge_claim(claim) {
                return Err(invalid(format!(
                    "could not prepare retained archive directory {}: {error}; could not reverse retained archive charge claim {} from {} to {}: {reverse}",
                    parent.display(),
                    claim.token(),
                    claim.from_key(),
                    claim.to_key()
                )));
            }
        }
        return Err(error.into());
    }
    plain_path(parent)?;
    run_after_archive_claim_hook();
    if let Err(error) = fs::rename(archive, &path) {
        if let (Some(claim), Some(budget)) = (claim.as_ref(), budget) {
            if let Err(reverse) = budget.reverse_charge_claim(claim) {
                return Err(invalid(format!(
                    "could not move verified archive into the retained store: {error}; could not reverse retained archive charge claim {} from {} to {}: {reverse}",
                    claim.token(),
                    claim.from_key(),
                    claim.to_key()
                )));
            }
        }
        return Err(invalid(format!(
            "could not move verified archive into the retained store {}: {error}",
            path.display()
        )));
    }
    if let Err(error) = verify_archive_file(asset, &path) {
        let mut failures = Vec::new();
        let removed = match fs::remove_file(&path) {
            Ok(()) => true,
            Err(remove_error) if remove_error.kind() == io::ErrorKind::NotFound => false,
            Err(remove_error) => {
                failures.push(format!(
                    "could not remove unverified retained archive {}: {remove_error}",
                    path.display()
                ));
                false
            }
        };
        if removed {
            if let (Some(claim), Some(budget)) = (claim.as_ref(), budget) {
                match budget.reverse_charge_claim(claim) {
                    Ok(()) => {
                        if let Err(refund_error) = refund_deleted(
                            Some(budget),
                            archive,
                            size,
                            "removed unverified retained Strata archive",
                        ) {
                            failures.push(format!(
                                "could not refund unverified retained archive charge: {refund_error}"
                            ));
                        }
                    }
                    Err(reverse_error) => failures.push(format!(
                        "could not reverse retained archive charge claim {} after removing the unverified archive: {reverse_error}",
                        claim.token()
                    )),
                }
            }
        } else if let Some(claim) = claim.as_ref() {
            failures.push(format!(
                "preserved retained archive charge claim {} at {}",
                claim.token(),
                claim.to_key()
            ));
        }
        if let Err(remove_error) = fs::remove_dir(parent) {
            if remove_error.kind() != io::ErrorKind::NotFound
                && remove_error.kind() != io::ErrorKind::DirectoryNotEmpty
            {
                failures.push(format!(
                    "could not remove retained archive parent {}: {remove_error}",
                    parent.display()
                ));
            }
        }
        if failures.is_empty() {
            return Err(invalid(format!(
                "persisted verified archive failed its digest recheck: {error}"
            )));
        }
        return Err(invalid(format!(
            "persisted verified archive failed its digest recheck: {error}; cleanup issues: {}",
            failures.join("; ")
        )));
    }
    run_after_retained_move_hook();
    Ok(RetainedArchive {
        path,
        created: true,
        claim,
        staged_source: archive.to_path_buf(),
    })
}

struct InstallRollback<'a> {
    host: &'a VerifiedPackageHost,
    asset: &'a Asset,
    budget: Option<Budget>,
    stage: Option<tempfile::TempDir>,
    retained: Option<RetainedArchive>,
    charge_claim: Option<ChargeClaim>,
    previous_record: Option<Vec<u8>>,
    record_touched: bool,
    committed: bool,
}

impl InstallRollback<'_> {
    fn rollback(&mut self) -> Result<()> {
        let mut failures: Vec<String> = Vec::new();
        let mut preserve_evidence = false;
        if let (Some(claim), Some(budget)) =
            (self.charge_claim.take(), self.budget.as_ref())
        {
            match budget.reverse_charge_claim(&claim) {
                Ok(()) => {}
                Err(error) => {
                    preserve_evidence = true;
                    failures.push(format!(
                        "could not reverse payload charge claim {} (from {} to {}): {error}",
                        claim.token(),
                        claim.from_key(),
                        claim.to_key()
                    ));
                }
            }
        }
        let mut retained = self.retained.take();
        let mut retained_refund_source: Option<PathBuf> = None;
        if !preserve_evidence {
            if let Some(item) = retained.as_mut() {
                if item.created {
                    if let Some(claim) = item.claim.clone() {
                        if let Some(budget) = self.budget.as_ref() {
                            match budget.reverse_charge_claim(&claim) {
                                Ok(()) => {
                                    item.claim = None;
                                    retained_refund_source = Some(item.staged_source.clone());
                                }
                                Err(error) => {
                                    preserve_evidence = true;
                                    failures.push(format!(
                                        "could not reverse retained archive charge claim {} (from {} to {}): {error}",
                                        claim.token(),
                                        claim.from_key(),
                                        claim.to_key()
                                    ));
                                }
                            }
                        } else {
                            preserve_evidence = true;
                            failures.push(format!(
                                "retained archive charge claim {} has no budget",
                                claim.token()
                            ));
                        }
                    }
                }
            }
        }
        if preserve_evidence {
            if let Some(stage) = self.stage.take() {
                let path = stage.keep();
                failures.push(format!(
                    "preserved staging evidence at {}",
                    path.display()
                ));
            }
            if let Some(retained) = retained.take() {
                failures.push(format!(
                    "preserved retained archive evidence at {}",
                    retained.path.display()
                ));
            }
            // Leave the current verification record untouched as evidence.
            self.record_touched = false;
        } else {
            if let Some(retained) = retained.take() {
                let refund_path = retained_refund_source
                    .as_deref()
                    .unwrap_or(&retained.path);
                if let Err(error) = remove_retained_archive(
                    self.asset,
                    &retained,
                    self.budget.as_ref(),
                    refund_path,
                ) {
                    failures.push(format!("could not roll back retained archive: {error}"));
                    if let Some(stage) = self.stage.take() {
                        let path = stage.keep();
                        failures.push(format!(
                            "preserved staging evidence at {}",
                            path.display()
                        ));
                    }
                    self.record_touched = false;
                    return Err(invalid(failures.join("; ")));
                }
            }
            if self.record_touched {
                self.record_touched = false;
                if let Err(error) =
                    restore_record(self.host, &self.asset.key, self.previous_record.take())
                {
                    failures.push(format!("could not restore verification record: {error}"));
                }
            }
            if let Some(stage) = self.stage.take() {
                if let Err(error) = cleanup_stage(stage, self.budget.as_ref()) {
                    failures.push(format!("could not clean staging: {error}"));
                }
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(invalid(failures.join("; ")))
        }
    }
}

impl Drop for InstallRollback<'_> {
    fn drop(&mut self) {
        if !self.committed {
            if let Err(error) = self.rollback() {
                eprintln!("Strata package install rollback failed while unwinding: {error}");
            }
        }
    }
}

pub(crate) fn install_lock(library: &Path, key: &Key) -> Result<File> {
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

/// Trusted package identity and applicability survive a feed refresh: exact
/// key, producer/archive identity, minimum runtime and architectures must
/// match. `feed`, the feed's `release` label, `sequence` and `feed_sha256` are
/// snapshot metadata that legitimately change when a newer feed lists the same
/// signed producer archive; they are not package identity.
fn same_verified_release(existing: &Asset, incoming: &Asset) -> bool {
    existing.key == incoming.key
        && existing.source == incoming.source
        && existing.min_runtime == incoming.min_runtime
        && existing.archs == incoming.archs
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
    budget: Option<&Budget>,
) -> Result<u64> {
    plain_path(dest)?;
    fs::create_dir(dest)?;
    plain_path(dest)?;
    if matches!(asset.key.track.kind, Kind::Drafter { .. }) {
        let path = dest.join(&asset.source.name);
        if sink.cancelled() {
            return Err(crate_error(crate::Error::Cancelled));
        }
        let size = fs::metadata(archive)?.len();
        let tally = match budget {
            Some(budget) => Some(
                budget
                    .begin("unpack verified Strata drafter", size)
                    .map_err(|error| crate_error(error.into()))?,
            ),
            None => None,
        };
        let result = (|| -> Result<u64> {
            let mut source = File::open(archive)?;
            let mut output = File::create(&path)?;
            let mut buffer = [0u8; 64 * 1024];
            let mut total = 0u64;
            loop {
                if sink.cancelled() {
                    return Err(crate_error(crate::Error::Cancelled));
                }
                let read = source.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                output.write_all(&buffer[..read])?;
                total = total.saturating_add(read as u64);
                if let Some(tally) = &tally {
                    tally
                        .wrote(read as u64)
                        .map_err(|error| crate_error(error.into()))?;
                }
            }
            if sink.cancelled() {
                return Err(crate_error(crate::Error::Cancelled));
            }
            output.sync_all()?;
            if let Some(tally) = &tally {
                tally
                    .charge_path(dest, total)
                    .map_err(|error| crate_error(error.into()))?;
                tally
                    .finish()
                    .map_err(|error| crate_error(error.into()))?;
            }
            Ok(total)
        })();
        if result.is_err() {
            if let Some(tally) = &tally {
                tally.refund();
            }
            if let Err(error) = fs::remove_file(&path) {
                if error.kind() != io::ErrorKind::NotFound {
                    eprintln!(
                        "could not remove failed Strata drafter staging copy {}: {error}",
                        path.display()
                    );
                }
            }
        }
        return result;
    }
    let name = asset.source.name.as_str();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let written = extract::extract_tar_gz(
            archive,
            dest,
            "unpack verified Strata package",
            sink,
            budget,
        )
        .map_err(crate_error)?;
        return Ok(written);
    }
    if name.ends_with(".zip") {
        let written = extract::extract_zip(
            archive,
            dest,
            &|entry| Some(PathBuf::from(entry)),
            "unpack verified Strata package",
            sink,
            budget,
        )
        .map_err(crate_error)?;
        return Ok(written);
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
    let budget = updater.budget().map_err(crate_error)?;
    let host = &VerifiedPackageHost::new(lib.root(), &manifest, sequence)?
        .with_budget(budget.clone());
    let policy = &SignedPackagePolicy::new(&manifest, sequence, host)?;
    let store = &Store::new(lib.root(), policy)?;
    install_verified_prepared(updater, host, policy, store, asset, target, sink, budget)
}

#[allow(clippy::too_many_arguments)]
fn install_verified_prepared(
    updater: &Updater,
    host: &VerifiedPackageHost,
    policy: &SignedPackagePolicy<'_>,
    store: &Store<'_>,
    asset: &Asset,
    target: &TargetFile,
    sink: &dyn Progress,
    budget: Option<Budget>,
) -> Result<Installed> {
    check_target(host.current_manifest()?, asset, target)?;

    // Serialize the record-and-publish step for this exact package key. The
    // existing store also locks its destination, so other writers are covered
    // even when they do not use this installer.
    let _install_lock = install_lock(host.library(), &asset.key)?;
    host.current_manifest()?;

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
            existing
                .source
                .as_ref()
                .is_some_and(|old| same_verified_release(old, asset)),
            "another release already occupies this package destination; refusing to replace it",
        )?;
        host.current_manifest()?;
        return Ok(existing);
    }
    if let Some(budget) = &budget {
        reconcile_interrupted_install(host, asset, &destination, budget)?;
    }

    let stage = tempfile::Builder::new()
        .prefix(".strata-package-")
        .tempdir_in(host.library())?;
    plain_path(stage.path())?;
    let stage_path = stage.path().to_path_buf();
    let archive = stage_path.join(&asset.source.name);
    let unpacked = stage_path.join("unpacked");
    let mut guard = InstallRollback {
        host,
        asset,
        budget: budget.clone(),
        stage: Some(stage),
        retained: None,
        charge_claim: None,
        previous_record: None,
        record_touched: false,
        committed: false,
    };
    let result = (|| -> Result<Installed> {
        plain_path(&archive)?;
        updater
            .fetch_release_file(target, &archive, sink)
            .map_err(crate_error)?;
        verify_archive_file(asset, &archive)?;
        if let Some(budget) = &budget {
            ensure_archive_charged(budget, host.library(), &archive, asset.source.size)?;
        }

        let unpacked_bytes =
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

        if sink.cancelled() {
            return Err(crate_error(crate::Error::Cancelled));
        }
        let sequence = host.current_manifest()?.sequence;
        let record = VerificationRecord {
            schema: RECORD_SCHEMA,
            key: asset.key.clone(),
            asset: asset.clone(),
            archive_name: asset.source.name.clone(),
            archive_size: asset.source.size,
            archive_sha256: asset.source.sha256.clone(),
            manifest_sequence: sequence,
            files,
        };
        let record_path = host.verification_record_path(&asset.key);
        if exists(&record_path)? {
            plain_path(&record_path)?;
        }
        guard.previous_record = match fs::read(&record_path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        // Persist the verified archive (the trusted content proof independent
        // of the writable package receipt) and then the fact record before
        // publishing the package. A concurrent open of the new destination can
        // recheck it, and a failed write leaves neither a half-installed
        // package nor a record.
        let archive_path = if needs_verified_archive(&asset.key.track.kind) {
            let retained = persist_verified_archive(host, asset, &archive, budget.as_ref())?;
            let path = retained.path.clone();
            if retained.created {
                guard.retained = Some(retained);
            }
            path
        } else {
            archive.clone()
        };
        persist_record(host, &record)?;
        guard.record_touched = true;
        if sink.cancelled() {
            return Err(crate_error(crate::Error::Cancelled));
        }
        run_after_record_hook();

        // Atomically claim the staged payload charge onto the final
        // destination before publication. The claim is persisted with a unique
        // ownership token, refuses an already-charged target, and is reversed
        // only by that exact token; no ledger lock is held across publish I/O.
        if let Some(budget) = &budget {
            let claim = transfer_payload_claim(
                budget,
                &unpacked,
                &destination,
                unpacked_bytes,
            )?;
            guard.charge_claim = Some(claim);
            run_after_payload_claim_hook();
        }

        // Route every staging error after persistence through the same rollback.
        let publish = || match &asset.key.track.kind {
            Kind::Control => policy.install_control_with_progress(
                store,
                asset.clone(),
                target,
                &archive_path,
                &unpacked,
                &record.files,
                sink,
            ),
            _ => {
                let inspected = candidate.ok_or_else(|| invalid("missing inspected package"))?;
                let staged = policy.stage_with_progress(
                    asset.clone(),
                    target,
                    &archive_path,
                    inspected,
                    sink,
                )?;
                if sink.cancelled() {
                    return Err(crate_error(crate::Error::Cancelled));
                }
                policy.install(store, staged)
            }
        };
        let installed = match publish() {
            Ok(installed) => installed,
            Err(error) => {
                if publication_left_destination(&error, &destination) {
                    let mut details = vec![format!("{error}")];
                    details.push(format!(
                        "published destination {} was left in place; preserving payload accounting and recovery evidence",
                        destination.display()
                    ));
                    if let Some(claim) = guard.charge_claim.as_ref() {
                        details.push(format!(
                            "preserved payload charge claim {} (from {} to {})",
                            claim.token(),
                            claim.from_key(),
                            claim.to_key()
                        ));
                    }
                    if let Some(retained) = guard.retained.as_ref() {
                        details.push(format!(
                            "preserved retained archive evidence at {}",
                            retained.path.display()
                        ));
                        if let Some(claim) = retained.claim.as_ref() {
                            details.push(format!(
                                "preserved retained archive charge claim {} (from {} to {})",
                                claim.token(),
                                claim.from_key(),
                                claim.to_key()
                            ));
                        }
                    }
                    if let Some(stage) = guard.stage.take() {
                        let path = stage.keep();
                        details.push(format!("preserved staging evidence at {}", path.display()));
                    }
                    if guard.record_touched {
                        details.push(format!(
                            "preserved verification record at {}",
                            host.verification_record_path(&asset.key).display()
                        ));
                    }
                    guard.committed = true;
                    return Err(invalid(details.join("; ")));
                }
                return Err(error);
            }
        };
        require(
            installed.key == asset.key,
            "installed package identity differs from the signed release",
        )?;
        if installed.root != destination {
            // The store returned an existing alias target instead of
            // publishing our staged payload. Reverse our own claim and clean
            // the duplicate staging bytes; the existing target is untouched.
            if let Some(claim) = guard.charge_claim.clone() {
                let budget_ref = budget
                    .as_ref()
                    .ok_or_else(|| invalid("charge claim without a budget"))?;
                budget_ref.reverse_charge_claim(&claim).map_err(|error| {
                    invalid(format!(
                        "could not reverse payload charge claim {} for existing alias target {}: {error}",
                        claim.token(),
                        installed.root.display()
                    ))
                })?;
                guard.charge_claim = None;
                if let Some(stage) = guard.stage.take() {
                    cleanup_stage(stage, Some(budget_ref))?;
                }
            }
            if let Err(error) = commit_retained_archive_claim(
                &mut guard.retained,
                budget.as_ref(),
                "package was published to an existing alias target",
            ) {
                guard.committed = true;
                return Err(error);
            }
            guard.committed = true;
            return Ok(installed);
        }
        if let Some(claim) = guard.charge_claim.clone() {
            let budget_ref = budget
                .as_ref()
                .ok_or_else(|| invalid("charge claim without a budget"))?;
            if let Err(error) = budget_ref.commit_charge_claim(&claim) {
                guard.committed = true;
                return Err(invalid(format!(
                    "package was published but its payload charge claim {} could not be committed (from {} to {}): {error}",
                    claim.token(),
                    claim.from_key(),
                    claim.to_key()
                )));
            }
            guard.charge_claim = None;
        }
        if let Err(error) = commit_retained_archive_claim(
            &mut guard.retained,
            budget.as_ref(),
            "package was published",
        ) {
            guard.committed = true;
            return Err(error);
        }
        guard.committed = true;
        if !needs_verified_archive(&asset.key.track.kind) {
            remove_drafter_archive(&archive, asset.source.size, budget.as_ref())?;
        }
        Ok(installed)
    })();
    match result {
        Ok(installed) => {
            guard.committed = true;
            Ok(installed)
        }
        Err(error) => {
            if guard.committed {
                Err(error)
            } else {
                match guard.rollback() {
                    Ok(()) => Err(error),
                    Err(rollback) => Err(rollback_failed(error, rollback)),
                }
            }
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
