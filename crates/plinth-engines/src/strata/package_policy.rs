//! Optional bridge from Plinth's verified engine manifest and checked download
//! metadata to the isolated Strata package [`Policy`].
//!
//! This module does not verify signatures, fetch or extract archives, choose a
//! model, probe a device, or run a package. The caller must pass the document
//! returned by the existing signature/expiry/replay checks and a `TargetFile`
//! whose trust was established by the existing update path. The archive is
//! hashed here again before its extracted candidate can be installed.
//!
//! A feed is only a source of identity rows. It is never authorization by
//! itself. Local imports require a separate explicit call and always retain
//! the package store's `source=None` third-party representation.

use super::packages::{
    Activation, Asset, Candidate, Choice, FileEntry, Installed, Inventory, Key, Kind, Policy,
    Result, State, Store, Track,
};
use crate::{
    adapter::{NoProgress, Progress},
    download::sha256_file,
    engine_manifest::{self, Doc, TrustedManifest},
    types::EngineId,
    update::{other::TargetFile, ChecksumTrust},
};
use plinth_runtime::budget::Budget;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Component, Path, PathBuf},
    sync::Mutex,
};

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
fn require(condition: bool, message: impl Into<String>) -> Result<()> {
    if condition {
        Ok(())
    } else {
        Err(invalid(message))
    }
}
fn lock<T>(mutex: &Mutex<T>) -> Result<std::sync::MutexGuard<'_, T>> {
    mutex
        .lock()
        .map_err(|_| invalid("package policy lock is poisoned"))
}
fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, crate::Error::Cancelled.to_string())
}

/// Host checks which this adapter must not replace or weaken.
///
/// In particular, there is no permissive default smoke test, installed-record
/// check, import authorization, or Control compatibility decision. An unknown
/// Control combination may be returned as a warning by the host; a known
/// missing interface may be refused. Neither decision is model-gated here.
pub trait PackageHost {
    fn authorize_release(&self, asset: &Asset, staged: &Candidate) -> Result<()>;
    fn authorize_import(&self, staged: &Candidate) -> Result<()>;
    fn recheck(&self, package: &Installed) -> Result<()>;
    fn control_support(&self, package: &Installed, control: &Installed) -> Result<Option<String>>;
    fn smoke(&self, selection: &Activation) -> Result<()>;

    /// Library root for scratch proof extractions; hosts without one keep the
    /// platform temporary directory. Only the library root can be charged and
    /// refunded against the library's disk budget by path.
    fn library_root(&self) -> Option<&Path> {
        None
    }

    /// Optional disk budget inherited from the installation updater. A host
    /// without one does not invent a limit.
    fn budget(&self) -> Option<Budget> {
        None
    }
}

/// A local archive whose path, size and SHA-256 matched both the existing
/// trusted download row and the already verified signed engine manifest.
/// Fields are private so callers cannot mint a proof from an upstream feed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedArchive {
    path: PathBuf,
    name: String,
    size: u64,
    sha256: String,
    trust: ChecksumTrust,
}

impl VerifiedArchive {
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn size(&self) -> u64 {
        self.size
    }
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
    pub fn trust(&self) -> ChecksumTrust {
        self.trust
    }
}

/// An extracted candidate bound to one verified local archive.
/// Construction is only through [`SignedPackagePolicy::stage`].
pub struct StagedPackage {
    asset: Asset,
    candidate: Candidate,
    archive: VerifiedArchive,
}

impl StagedPackage {
    pub fn asset(&self) -> &Asset {
        &self.asset
    }
    pub fn candidate(&self) -> &Candidate {
        &self.candidate
    }
    pub fn archive(&self) -> &VerifiedArchive {
        &self.archive
    }
}

/// A policy carrying a verified manifest and short-lived, exact installation
/// proofs. Official installation and explicit local import are separate
/// serialized operations; a proof never becomes a blanket authorization.
pub struct SignedPackagePolicy<'a> {
    doc: Doc,
    sequence: u64,
    host: &'a dyn PackageHost,
    official: Mutex<HashMap<Key, VerifiedArchive>>,
    local: Mutex<HashSet<Key>>,
    official_operation: Mutex<()>,
    local_operation: Mutex<()>,
}

impl<'a> SignedPackagePolicy<'a> {
    /// `manifest` must be the opaque [`TrustedManifest`] produced by the
    /// existing Trust signature/expiry/replay path. A public `Doc` or legacy
    /// `SignedManifest` DTO is not accepted here.
    /// `accepted_sequence` is the caller's existing anti-replay watermark;
    /// this adapter refuses an older document but does not persist or advance
    /// that watermark itself.
    pub fn new(
        manifest: &TrustedManifest,
        accepted_sequence: u64,
        host: &'a dyn PackageHost,
    ) -> Result<Self> {
        let doc = manifest.doc().clone();
        require(
            doc.schema == engine_manifest::SCHEMA,
            "unsupported signed engine manifest schema",
        )?;
        require(
            doc.sequence >= accepted_sequence,
            "signed engine manifest is older than the accepted sequence",
        )?;
        Ok(Self {
            sequence: doc.sequence,
            doc,
            host,
            official: Mutex::new(HashMap::new()),
            local: Mutex::new(HashSet::new()),
            official_operation: Mutex::new(()),
            local_operation: Mutex::new(()),
        })
    }

    /// Test-only construction with an already parsed document. Production
    /// callers still need the opaque [`TrustedManifest`] through [`Self::new`].
    #[cfg(test)]
    pub(crate) fn for_test_doc(
        doc: Doc,
        accepted_sequence: u64,
        host: &'a dyn PackageHost,
    ) -> Result<Self> {
        require(
            doc.schema == engine_manifest::SCHEMA,
            "unsupported signed engine manifest schema",
        )?;
        require(
            doc.sequence >= accepted_sequence,
            "signed engine manifest is older than the accepted sequence",
        )?;
        Ok(Self {
            sequence: doc.sequence,
            doc,
            host,
            official: Mutex::new(HashMap::new()),
            local: Mutex::new(HashSet::new()),
            official_operation: Mutex::new(()),
            local_operation: Mutex::new(()),
        })
    }

    pub fn manifest_sequence(&self) -> u64 {
        self.sequence
    }

    fn signed_entry(&self, asset: &Asset) -> Result<()> {
        let versions = self.doc.versions(EngineId::Strata);
        let matching: Vec<_> = versions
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
            "package is not an exact Strata version/release entry in the verified manifest",
        )
    }

    fn plain_path(path: &Path) -> Result<()> {
        require(path.is_absolute(), "absolute staging path required")?;
        for component in path.components() {
            require(
                !matches!(component, Component::ParentDir | Component::CurDir),
                "relative segment in staging path",
            )?;
        }
        for ancestor in path.ancestors() {
            let metadata = match fs::symlink_metadata(ancestor) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                Err(error) => return Err(error),
            };
            require(!metadata.is_symlink(), "link in staging path")?;
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                require(
                    metadata.file_attributes() & 0x400 == 0,
                    "reparse point in staging path",
                )?;
            }
        }
        Ok(())
    }

    /// Bind an already downloaded local archive and its already extracted
    /// candidate. Nothing is downloaded, unpacked, moved, or deleted here.
    pub fn stage(
        &self,
        asset: Asset,
        download: &TargetFile,
        archive: &Path,
        candidate: Candidate,
    ) -> Result<StagedPackage> {
        self.stage_with_progress(asset, download, archive, candidate, &NoProgress)
    }

    pub fn stage_with_progress(
        &self,
        asset: Asset,
        download: &TargetFile,
        archive: &Path,
        candidate: Candidate,
        sink: &dyn Progress,
    ) -> Result<StagedPackage> {
        require(
            asset.key == *candidate.key(),
            "release and extracted package identities differ",
        )?;
        let archive = self.verify_archive(&asset, download, archive)?;
        match &asset.key.track.kind {
            Kind::Control => {
                return Err(invalid(
                    "Control packages must use the archive-backed install_control path",
                ));
            }
            Kind::Drafter { .. } => {
                let expected = vec![FileEntry {
                    path: asset.source.name.clone(),
                    bytes: asset.source.size,
                    sha256: asset.source.sha256.clone(),
                }];
                require(
                    super::package_host::canonical_files(candidate.files())? == expected,
                    "extracted pack file table differs from the signed release",
                )?;
                super::package_host::verify_directory_matches(candidate.root(), &expected)?;
            }
            _ => {
                let budget = self.host.budget();
                let scratch_parent = self
                    .host
                    .library_root()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(std::env::temp_dir);
                let contents = super::package_host::archive_contents(
                    &asset,
                    archive.path(),
                    &scratch_parent,
                    budget.as_ref(),
                    sink,
                )?;
                let derived = contents
                    .candidate
                    .ok_or_else(|| invalid("verified archive has no component identity"))?;
                require(
                    derived.key() == candidate.key(),
                    "extracted candidate identity differs from the verified archive",
                )?;
                require(
                    derived.entry() == candidate.entry(),
                    "extracted candidate entry differs from the verified archive",
                )?;
                require(
                    derived.min_runtime() == candidate.min_runtime(),
                    "extracted candidate min_runtime differs from the verified archive",
                )?;
                require(
                    super::package_host::canonical_files(candidate.files())? == contents.files,
                    "extracted candidate file table differs from the verified archive",
                )?;
                super::package_host::verify_directory_matches(candidate.root(), &contents.files)?;
            }
        }
        if sink.cancelled() {
            return Err(cancelled());
        }
        Ok(StagedPackage {
            asset,
            candidate,
            archive,
        })
    }

    fn verify_archive(
        &self,
        asset: &Asset,
        download: &TargetFile,
        archive: &Path,
    ) -> Result<VerifiedArchive> {
        require(
            download.trust.is_trusted()
                && download.trust != ChecksumTrust::MirrorOnly
                && download.trust != ChecksumTrust::Missing,
            "download has no trusted checksum",
        )?;
        require(
            download.name == asset.source.name
                && download.url == asset.source.url
                && download.size == asset.source.size
                && download.sha256.as_deref() == Some(asset.source.sha256.as_str()),
            "download row and producer identity differ",
        )?;
        self.signed_entry(asset)?;
        Self::plain_path(archive)?;
        require(
            archive.file_name().and_then(|name| name.to_str()) == Some(asset.source.name.as_str()),
            "archive file name differs from the verified asset",
        )?;
        let before = fs::metadata(archive)?;
        require(before.is_file(), "archive is not a regular file")?;
        let actual = sha256_file(archive).map_err(|error| invalid(error.to_string()))?;
        let after = fs::metadata(archive)?;
        Self::plain_path(archive)?;
        require(
            before.len() == asset.source.size
                && after.len() == before.len()
                && actual == asset.source.sha256,
            "archive size or SHA-256 differs from the verified asset",
        )?;
        Ok(VerifiedArchive {
            path: archive.into(),
            name: asset.source.name.clone(),
            size: before.len(),
            sha256: actual,
            trust: download.trust,
        })
    }

    fn with_official<T>(
        &self,
        asset: &Asset,
        archive: VerifiedArchive,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let _operation = lock(&self.official_operation)?;
        require(
            archive.name == asset.source.name
                && archive.size == asset.source.size
                && archive.sha256 == asset.source.sha256,
            "archive proof and package identity differ",
        )?;
        lock(&self.official)?.insert(asset.key.clone(), archive);
        let result = operation();
        lock(&self.official)?.remove(&asset.key);
        result
    }

    /// Install a staged official package through the existing package store.
    /// No selection changes as a side effect.
    pub fn install(&self, store: &Store<'_>, staged: StagedPackage) -> Result<Installed> {
        let archive = staged.archive.clone();
        self.with_official(&staged.asset, archive, || {
            store.install(&staged.asset, &staged.candidate)
        })
    }

    /// Control has a complete caller-supplied unpacked file table, so it uses
    /// the package store's dedicated inspector rather than an engine manifest.
    pub fn install_control(
        &self,
        store: &Store<'_>,
        asset: Asset,
        download: &TargetFile,
        archive: &Path,
        root: &Path,
        files: &[FileEntry],
    ) -> Result<Installed> {
        self.install_control_with_progress(
            store,
            asset,
            download,
            archive,
            root,
            files,
            &NoProgress,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn install_control_with_progress(
        &self,
        store: &Store<'_>,
        asset: Asset,
        download: &TargetFile,
        archive: &Path,
        root: &Path,
        files: &[FileEntry],
        sink: &dyn Progress,
    ) -> Result<Installed> {
        require(
            asset.key.track.kind == Kind::Control,
            "not a Control package",
        )?;
        let proof = self.verify_archive(&asset, download, archive)?;
        // The signed manifest lists only the archive digest for Control. Derive
        // the complete file table from the verified archive itself instead of
        // trusting caller-supplied facts or a later writable receipt.
        let budget = self.host.budget();
        let expected = super::package_host::archive_files(
            &asset,
            archive,
            store.library_root(),
            budget.as_ref(),
            sink,
        )?;
        require(
            super::package_host::canonical_files(files)? == expected,
            "supplied Control file table differs from the verified archive",
        )?;
        super::package_host::verify_directory_matches(root, &expected)?;
        if sink.cancelled() {
            return Err(cancelled());
        }
        self.with_official(&asset, proof, || {
            store.install_control(&asset, root, &expected)
        })
    }

    /// A local import is explicit and remains third-party (`source=None`).
    /// It cannot borrow an official archive proof or become official in place.
    pub fn import_third_party(
        &self,
        store: &Store<'_>,
        candidate: &Candidate,
    ) -> Result<Installed> {
        let _operation = lock(&self.local_operation)?;
        lock(&self.local)?.insert(candidate.key().clone());
        let result = store.import(candidate);
        lock(&self.local)?.remove(candidate.key());
        result
    }

    fn exact(inventory: &Inventory, key: &Key) -> Result<Installed> {
        match inventory.choose(Some(key), None, None)? {
            Choice::Selected(package) => Ok(package.clone()),
            Choice::Missing => Err(invalid("exact package is not installed")),
            Choice::Ambiguous(_) => Err(invalid(
                "exact package exists in multiple locations; select an explicit path",
            )),
        }
    }

    fn at_path(inventory: &Inventory, root: &Path) -> Result<Installed> {
        match inventory.choose(None, Some(root), None)? {
            Choice::Selected(package) => Ok(package.clone()),
            Choice::Missing => Err(invalid("package path is not installed")),
            Choice::Ambiguous(_) => Err(invalid("ambiguous package path")),
        }
    }

    /// Resolve an exact key, never a latest-version or same-name fallback.
    /// An unrelated blocked library-external registration does not block this exact in-library
    /// selection; a blocked registration itself is reported as `PermissionDenied`, not missing.
    pub fn select(
        &self,
        store: &Store<'_>,
        key: &Key,
        control: Option<&Installed>,
    ) -> Result<State> {
        let inventory = store.inventory()?;
        let package = Self::exact(&inventory, key)?;
        self.activate(store, &package, control)
    }

    /// Resolve an explicit path when duplicate locations have the same key.
    /// Selecting a blocked library-external registration returns its explicit permission error
    /// instead of reporting it as an uninstalled path or falling back to another package.
    pub fn select_path(
        &self,
        store: &Store<'_>,
        root: &Path,
        control: Option<&Installed>,
    ) -> Result<State> {
        let inventory = store.inventory()?;
        let package = Self::at_path(&inventory, root)?;
        self.activate(store, &package, control)
    }

    pub fn activate(
        &self,
        store: &Store<'_>,
        package: &Installed,
        control: Option<&Installed>,
    ) -> Result<State> {
        let next = Activation {
            package: package.clone(),
            control: control.cloned(),
        };
        let generation = store.state(&package.key.track)?.generation;
        store.activate(&package.key.track, generation, next)
    }

    /// Update only along the package store's exact track. Explicit activation
    /// of an older installed build remains available through [`Self::select`].
    pub fn update(
        &self,
        store: &Store<'_>,
        package: &Installed,
        control: Option<&Installed>,
    ) -> Result<State> {
        let next = Activation {
            package: package.clone(),
            control: control.cloned(),
        };
        let generation = store.state(&package.key.track)?.generation;
        store.update(&package.key.track, generation, next)
    }

    /// Roll back only the store's already verified previous selection. Smoke
    /// or reassessment failure returns before the active pointer is replaced.
    pub fn rollback(&self, store: &Store<'_>, track: &Track) -> Result<State> {
        let generation = store.state(track)?.generation;
        store.rollback(track, generation)
    }
}

impl Policy for SignedPackagePolicy<'_> {
    fn authorize_import(&self, staged: &Candidate) -> Result<()> {
        require(
            lock(&self.local)?.contains(staged.key()),
            "third-party import was not explicitly authorized",
        )?;
        self.host.authorize_import(staged)
    }

    fn authorize(&self, asset: &Asset, staged: &Candidate) -> Result<()> {
        require(asset.key == *staged.key(), "release and candidate differ")?;
        let proof = {
            let official = lock(&self.official)?;
            official
                .get(&asset.key)
                .cloned()
                .ok_or_else(|| invalid("official package has no exact local archive proof"))?
        };
        require(
            proof.name == asset.source.name
                && proof.size == asset.source.size
                && proof.sha256 == asset.source.sha256,
            "official archive proof does not match the package",
        )?;
        self.signed_entry(asset)?;
        self.host.authorize_release(asset, staged)
    }

    fn recheck(&self, package: &Installed) -> Result<()> {
        self.host.recheck(package)
    }

    fn control_support(&self, package: &Installed, control: &Installed) -> Result<Option<String>> {
        self.host.control_support(package, control)
    }

    fn smoke(&self, selection: &Activation) -> Result<()> {
        self.host.smoke(selection)
    }
}

/// Stable fingerprint for diagnostics and tests; it is not a trust decision.
pub fn archive_identity(archive: &VerifiedArchive) -> String {
    let mut hash = Sha256::new();
    hash.update(archive.name.as_bytes());
    hash.update(archive.size.to_le_bytes());
    hash.update(archive.sha256.as_bytes());
    hex::encode(hash.finalize())
}
