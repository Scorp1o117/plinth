use super::inspect::{self, plain, read, RECEIPT};
use super::*;
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::Path,
};

/// A read grant for one inspection only. Never grants execution or release trust.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceUse {
    Executable,
    Metadata,
    Payload,
}

/// Absolute paths bound by the host to pre-approved open objects and roles.
pub type ReferenceFiles = std::collections::BTreeMap<PathBuf, (ReferenceUse, File)>;

/// Implemented by the host, never by downloaded metadata. No permissive default.
/// Require the existing signature, expiry/replay, producer, archive, extraction
/// and installed-record checks (including a complete file table for Control).
/// Local imports stay local. A mutable receipt cannot grant release trust.
pub trait Policy {
    /// Resolve an independent, current host approval for this registration
    /// and executable. Neither the writable record nor a path is authority.
    /// Do not open objects based solely on these untrusted arguments.
    fn authorize_reference_inspection(
        &self,
        _registration: &Path,
        _executable: &Path,
    ) -> Result<ReferenceFiles> {
        Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "external Strata inspection not authorized",
        ))
    }
    fn authorize_import(&self, staged: &Candidate) -> Result<()>;
    fn authorize(&self, asset: &Asset, staged: &Candidate) -> Result<()>;
    fn recheck(&self, package: &Installed) -> Result<()>;
    /// Return an advisory for unknown combinations. Only a demonstrably
    /// missing interface (e.g. Control dropped dsv41) warrants an error.
    fn control_support(&self, package: &Installed, control: &Installed) -> Result<Option<String>>;
    fn smoke(&self, selection: &Activation) -> Result<()>;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    pub key: Key,
    pub root: PathBuf,
    pub entry: String,
    pub aliases: Vec<String>,
    pub min_runtime: Option<ComponentVersion>,
    pub source: Option<Asset>,
    pub legacy: bool,
}
impl Installed {
    fn updates(&self, old: &Self) -> bool {
        let Some(asset) = &self.source else { return false };
        if !asset.updates(&old.key) {
            return false;
        }
        // A historical row in a newer feed can still name an older producer.
        // Only ties need a producer comparison. Local builds have no such proof.
        if asset.version_order(&old.key) != Some(std::cmp::Ordering::Equal) {
            return true;
        }
        old.source.as_ref().is_some_and(|prev| {
            matches!(
                (catalog::producer_version(&asset.source.tag), catalog::producer_version(&prev.source.tag)),
                (Some(new), Some(old)) if new >= old
            )
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activation {
    pub package: Installed,
    pub control: Option<Installed>,
}
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub active: Option<Activation>,
    pub previous: Option<Activation>,
    pub generation: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    schema: u32,
    key: Key,
    source: Option<Asset>,
    files: Vec<FileEntry>,
}

pub struct Store<'a> {
    library: PathBuf,
    policy: &'a dyn Policy,
}
fn exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}
fn make_dir(path: &Path) -> Result<()> {
    plain(path)?;
    fs::create_dir_all(path)?;
    plain(path)
}
fn installed(c: &Candidate, root: &Path, source: Option<Asset>, legacy: bool) -> Installed {
    Installed {
        key: c.key.clone(),
        entry: c.entry.clone(),
        root: root.into(),
        aliases: c.aliases.clone(),
        min_runtime: c.min_runtime.clone(),
        source,
        legacy,
    }
}

impl<'a> Store<'a> {
    /// Caller passes an existing, explicitly selected library root.
    pub fn new(library: &Path, policy: &'a dyn Policy) -> Result<Self> {
        plain(library)?;
        require(
            library.is_dir() && library.parent().is_some(),
            "invalid library root",
        )?;
        Ok(Self {
            library: library.into(),
            policy,
        })
    }
    fn engines(&self) -> PathBuf {
        self.library.join("engines").join("strata")
    }
    pub fn destination(&self, key: &Key) -> PathBuf {
        self.engines().join(key.directory())
    }
    fn lock(&self, name: &str) -> Result<File> {
        // Same cross-process key as engine_build::lock_destination.
        let dir = self.library.join(".locks").join("imports");
        make_dir(&dir)?;
        let path = dir.join(format!(
            "strata-{}.lock",
            hash(format!("strata\0{name}").as_bytes())
        ));
        plain(&path)?;
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)?;
        // Match the workspace MSRV (Rust 1.85). std::fs::File::lock is
        // stable only since 1.89; fs4 is the existing workspace lock wrapper.
        fs4::FileExt::lock(&file)?;
        Ok(file)
    }
    /// Read only the requested child. Do not scan another library or rewrite
    /// its active.json. The host also verifies the full existing engine record.
    pub fn open(&self, root: &Path) -> Result<Installed> {
        self.open_for_target(root, (std::env::consts::OS, std::env::consts::ARCH))
    }

    pub(super) fn open_for_target(&self, root: &Path, target: (&str, &str)) -> Result<Installed> {
        require(
            root.parent() == Some(self.engines().as_path()),
            "foreign build directory",
        )?;
        plain(root)?;
        let receipt = root.join(RECEIPT);
        let package = if exists(&receipt)? {
            let r: Receipt = serde_json::from_slice(&read(&receipt)?)?;
            require(
                r.schema == 1 && root == self.destination(&r.key),
                "wrong package location or schema",
            )?;
            r.key.check()?;
            exact_files(root, &r.files)?;
            let c = match &r.key.track.kind {
                Kind::Control => inspect::control(root, &r.key, &r.files)?,
                Kind::Drafter { .. } => inspect_drafter(
                    root,
                    r.source
                        .as_ref()
                        .ok_or_else(|| invalid("pack source required"))?,
                )?,
                _ => inspect(root, r.key.track.platform.as_deref().unwrap())?,
            };
            require(
                c.key == r.key && c.files == r.files,
                "package receipt mismatch",
            )?;
            if let Some(asset) = &r.source {
                Self::bind(asset, &c)?;
            } else {
                require(c.key.track.kind.executable(), "asset receipt required")?;
            }
            installed(&c, root, r.source, false)
        } else {
            let record = read(&root.join("engine.json"))?;
            let j: serde_json::Value = serde_json::from_slice(&record)?;
            let backend = j["backend"]
                .as_str()
                .ok_or_else(|| invalid("legacy backend missing"))?;
            let entry = j["server_exe"]
                .as_str()
                .ok_or_else(|| invalid("legacy executable missing"))?;
            let referenced = j["mode"] == "referenced";
            if !referenced {
                require(
                    entry.split('/').all(inspect::leaf),
                    "unsafe legacy executable",
                )?;
            } else {
                require(Path::new(entry).is_absolute(), "absolute reference required")?;
            }
            let exe = root.join(entry);
            let dir = exe
                .parent()
                .ok_or_else(|| invalid("missing engine folder"))?;
            let platform = if entry.ends_with(".exe") {
                "windows-x86_64"
            } else if referenced && target == ("linux", "aarch64") {
                // The host target, never the writable registration or manifest,
                // determines which Linux architecture a reference must match.
                "linux-aarch64"
            } else {
                "linux-x86_64"
            };
            let grants;
            let access = if referenced {
                let version = j["version"].as_str().ok_or_else(|| invalid("missing version"))?;
                require(
                    j["engine"] == "strata"
                        && j["manifest"] == false
                        && component_parts(version).is_ok()
                        && inspect::leaf(backend)
                        && root == self.engines().join(format!("{version}-{backend}"))
                        && j["imported_from"].as_str().map(Path::new) == Some(dir)
                        && j["bin_dir"].as_str().map(Path::new) == Some(dir)
                        && exe.file_name().and_then(|s| s.to_str()).is_some_and(inspect::leaf),
                    "inconsistent external registration",
                )?;
                // No external filesystem access before the host grants inspection.
                grants = self.policy.authorize_reference_inspection(root, &exe)?;
                let access = inspect::Access::Reference(&exe, &grants);
                access.verify(dir, &grants)?;
                access
            } else {
                inspect::Access::Local
            };
            let c = inspect::inspect_legacy(dir, platform, access)?;
            require(
                matches!(c.key.track.kind, Kind::Q4Lite | Kind::Engine)
                    && j["engine"] == "strata"
                    && j["version"] == c.key.version
                    && c.aliases.iter().any(|b| b == backend)
                    && exe == dir.join(&c.entry)
                    && root == self.engines().join(format!("{}-{backend}", c.key.version)),
                "legacy record does not identify the component",
            )?;
            let mut p = installed(&c, root, None, true);
            p.entry = entry.into();
            if referenced {
                self.policy.recheck(&p)?;
                let current = self.policy.authorize_reference_inspection(root, &exe)?;
                access.verify(dir, &current)?;
                require(
                    !exists(&receipt)? && read(&root.join("engine.json"))? == record,
                    "external registration changed",
                )?;
                return Ok(p);
            }
            p
        };
        self.policy.recheck(&package)?;
        Ok(package)
    }
    /// Enumerate this library's Strata children only, including unusable
    /// entries as diagnostics instead of silently selecting the next one.
    pub fn inventory(&self) -> Result<Inventory> {
        let mut result = Inventory::default();
        let dir = self.engines();
        plain(&dir)?;
        if !exists(&dir)? {
            return Ok(result);
        }
        for child in fs::read_dir(dir)? {
            let child = child?;
            if child.file_type()?.is_file() {
                continue;
            }
            match self.open(&child.path()) {
                Ok(row) => result.rows.push(row),
                Err(err) => result.rejected.push((child.path(), err.to_string())),
            }
        }
        result.rows.sort_by(|a, b| a.root.cmp(&b.root));
        Ok(result)
    }
    fn bind(asset: &Asset, c: &Candidate) -> Result<()> {
        require(
            asset.key == c.key && asset.min_runtime == c.min_runtime && asset.archs == c.archs,
            "release and component disagree",
        )
    }
    /// Explicitly imported folders are never called a verified release.
    pub fn import(&self, c: &Candidate) -> Result<Installed> {
        require(
            c.key.track.kind.executable(),
            "sidecars require their asset row",
        )?;
        self.policy.authorize_import(c)?;
        self.publish(c, None)
    }
    /// For a verified archive already extracted by Plinth, or a checked pack.
    pub fn install(&self, asset: &Asset, c: &Candidate) -> Result<Installed> {
        Self::bind(asset, c)?;
        self.policy.authorize(asset, c)?;
        self.publish(c, Some(asset))
    }
    pub fn install_control(
        &self,
        asset: &Asset,
        root: &Path,
        files: &[FileEntry],
    ) -> Result<Installed> {
        let c = inspect::control(root, &asset.key, files)?;
        self.install(asset, &c)
    }
    fn publish(&self, c: &Candidate, asset: Option<&Asset>) -> Result<Installed> {
        c.key.check()?;
        let _dest = self.lock(&c.key.directory())?;
        let dest = self.destination(&c.key);
        let mut hits = vec![];
        let mut locks = vec![];
        let mut aliases = c.aliases.clone();
        aliases.sort();
        aliases.dedup();
        for backend in aliases {
            let name = format!("{}-{backend}", c.key.version);
            locks.push(self.lock(&name)?);
            let p = self.engines().join(name);
            if exists(&p)? {
                // A broken alias is never repaired, overwritten or considered proof of identity.
                if let Ok(old) = self.open(&p) {
                    // Inspection of a reference is not consent to redirect an import.
                    if old.key == c.key && !Path::new(&old.entry).is_absolute() {
                        hits.push(old);
                    }
                }
            }
        }
        if exists(&dest)? {
            hits.push(self.open(&dest)?);
        }
        require(
            hits.len() <= 1,
            "multiple locations match this package; select a path",
        )?;
        if let Some(hit) = hits.pop() {
            require(hit.key == c.key, "another build occupies destination")?;
            if let Some(a) = asset {
                require(
                    hit.source
                        .as_ref()
                        .is_some_and(|old| old.source == a.source),
                    "cannot promote a local or different release in place",
                )?;
            }
            return Ok(hit);
        }
        make_dir(&self.engines())?;
        // Stage hard links only. No copy fallback, executable probing or source mutation.
        let stage = tempfile::Builder::new()
            .prefix(".strata-")
            .tempdir_in(self.library.join(".locks"))?;
        let package = stage.path().join("package");
        make_dir(&package)?;
        inspect::check_files(&c.src, &c.files)?;
        for f in &c.files {
            let dst = package.join(&f.path);
            make_dir(dst.parent().unwrap())?;
            fs::hard_link(c.src.join(&f.path), dst)?;
        }
        inspect::check_files(&package, &c.files)?;
        let mut staged = c.clone();
        staged.src = package.clone();
        if let Some(a) = asset {
            self.policy.authorize(a, &staged)?;
        } else {
            self.policy.authorize_import(&staged)?;
        }
        let receipt = Receipt {
            schema: 1,
            key: c.key.clone(),
            source: asset.cloned(),
            files: c.files.clone(),
        };
        let bytes = serde_json::to_vec(&receipt)?;
        require(bytes.len() <= 8 * 1024 * 1024, "receipt too large")?;
        let mut record = File::create_new(package.join(RECEIPT))?;
        record.write_all(&bytes)?;
        record.sync_all()?;
        drop(record);
        // Keep a witness outside the published folder. Never retract a
        // successor or a directory containing files we did not publish.
        let witness = stage.path().join("receipt");
        fs::hard_link(package.join(RECEIPT), &witness)?;
        require(!exists(&dest)?, "destination changed during import")?;
        fs::rename(&package, &dest)?;
        match self.open(&dest) {
            Ok(row) => Ok(row),
            Err(err) => {
                let rollback = || -> Result<()> {
                    use plinth_runtime::filelock::file_identity;
                    plain(&dest)?;
                    exact_files(&dest, &c.files)?;
                    for f in &c.files {
                        let src = c.src.join(&f.path);
                        plain(&src)?;
                        let original = file_identity(&File::open(src)?);
                        require(
                            original.is_some()
                                && original == file_identity(&File::open(dest.join(&f.path))?),
                            "published file changed",
                        )?;
                    }
                    let id = file_identity(&File::open(&witness)?);
                    let current = dest.join(RECEIPT);
                    require(
                        id.is_some()
                            && id == file_identity(&File::open(&current)?)
                            && read(&current)? == bytes,
                        "published receipt changed",
                    )?;
                    fs::rename(&dest, &package)
                };
                rollback().map_err(|cause| invalid(format!("{err}; cannot retract package: {cause}")))?;
                Err(err)
            }
        }
    }

    fn pointer(&self, t: &Track) -> PathBuf {
        self.library
            .join(".strata-active")
            .join(format!("{}.json", t.id()))
    }
    pub fn state(&self, t: &Track) -> Result<State> {
        t.check()?;
        let path = self.pointer(t);
        plain(&path)?;
        if !exists(&path)? {
            return Ok(State::default());
        }
        let state: State = serde_json::from_slice(&read(&path)?)?;
        require(
            state.active.is_some()
                && state.generation > 0
                && state
                    .active
                    .iter()
                    .chain(&state.previous)
                    .all(|a| &a.package.key.track == t),
            "invalid track state",
        )?;
        Ok(state)
    }
    pub fn assess(&self, a: &Activation) -> Result<Option<String>> {
        let pkg = &a.package;
        require(&self.open(&pkg.root)? == pkg, "selected package changed")?;
        let t = &pkg.key.track;
        if t.kind.executable() {
            let ctl = a
                .control
                .as_ref()
                .ok_or_else(|| invalid("explicit matching Control required"))?;
            require(
                ctl.key.track.kind == Kind::Control
                    && ctl.key.track.platform == t.platform
                    && &self.open(&ctl.root)? == ctl,
                "Control mismatch",
            )?;
            require(
                pkg.min_runtime.as_ref().is_none_or(|min| {
                    component_order(&ctl.key.version, min.as_str()).is_some_and(|o| !o.is_lt())
                }),
                "Control below min_runtime",
            )?;
            return self.policy.control_support(pkg, ctl);
        } else {
            require(a.control.is_none(), "sidecar cannot have a Control")?;
        }
        Ok(None)
    }
    /// Pointer bytes are not authority for a launch. Resolve and recheck
    /// before handing anything to a separate launch adapter.
    pub fn active(&self, t: &Track) -> Result<Option<Activation>> {
        let a = self.state(t)?.active;
        if let Some(target) = &a {
            self.assess(target)?;
        }
        Ok(a)
    }
    /// Revalidate the full build and paired Control under the track lock.
    /// The expected generation prevents stale UI actions, including ABA.
    pub fn activate(&self, t: &Track, generation: u64, next: Activation) -> Result<State> {
        self.switch(t, generation, Some(next), false)
    }
    /// An update must stay on the selected track. Explicit selection and
    /// rollback have separate paths and can intentionally select an older build.
    pub fn update(&self, t: &Track, generation: u64, next: Activation) -> Result<State> {
        self.switch(t, generation, Some(next), true)
    }
    fn check_update(old: &Activation, next: &Activation) -> Result<()> {
        let engine_changed = old.package.key != next.package.key;
        if engine_changed {
            require(next.package.updates(&old.package), "not an update for this track")?;
        } else {
            // A Control-only update must retain the entire selected installation.
            require(next.package == old.package, "engine selection changed")?;
        }
        if old.control != next.control {
            let ctl = next
                .control
                .as_ref()
                .ok_or_else(|| invalid("verified Control required"))?;
            require(
                old.control
                    .as_ref()
                    .is_some_and(|prev| ctl.updates(prev)),
                "not a Control update",
            )?;
        } else {
            require(engine_changed, "no update")?;
        }
        Ok(())
    }
    pub fn rollback(&self, t: &Track, generation: u64) -> Result<State> {
        self.switch(t, generation, None, false)
    }
    fn switch(
        &self,
        t: &Track,
        generation: u64,
        next: Option<Activation>,
        update: bool,
    ) -> Result<State> {
        t.check()?;
        let _track = self.lock(&format!("active-{}", t.id()))?;
        let old = self.state(t)?;
        require(old.generation == generation, "selection changed")?;
        let target = next
            .or(old.previous.clone())
            .ok_or_else(|| invalid("no rollback package"))?;
        require(&target.package.key.track == t, "wrong update track")?;
        if update {
            let current = old.active.as_ref().ok_or_else(|| invalid("no active build"))?;
            Self::check_update(current, &target)?;
        }
        self.assess(&target)?;
        if old.active.as_ref() == Some(&target) {
            return Ok(old);
        }
        // A damaged current package must not prevent recovery. Only the
        // target is used now. Every future rollback checks its own target.
        self.policy.smoke(&target)?;
        self.assess(&target)?;
        let state = State {
            active: Some(target),
            previous: old.active,
            generation: generation
                .checked_add(1)
                .ok_or_else(|| invalid("generation overflow"))?,
        };
        let path = self.pointer(t);
        let parent = path.parent().unwrap();
        make_dir(parent)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer(&mut temp, &state)?;
        temp.as_file().sync_all()?;
        temp.persist(path).map_err(|e| e.error)?;
        Ok(state)
    }
}

#[derive(Default, Debug)]
pub struct Inventory {
    pub rows: Vec<Installed>,
    pub rejected: Vec<(PathBuf, String)>,
}

fn exact_files(root: &Path, files: &[FileEntry]) -> Result<()> {
    let expected: std::collections::HashSet<_> = files
        .iter()
        .map(|f| root.join(&f.path))
        .chain([root.join(RECEIPT)])
        .collect();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for item in fs::read_dir(&dir)? {
            let item = item?;
            let path = item.path();
            plain(&path)?;
            if item.file_type()?.is_dir() {
                require(
                    expected.iter().any(|p| p.starts_with(&path)),
                    "unlisted directory in package",
                )?;
                dirs.push(path);
            } else {
                require(
                    item.file_type()?.is_file() && expected.contains(&path),
                    "unlisted file in package",
                )?;
            }
        }
    }
    Ok(())
}
