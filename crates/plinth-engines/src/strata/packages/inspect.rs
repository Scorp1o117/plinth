use super::*;
use std::{
    collections::HashSet,
    fs,
    path::{Component, Path},
};

pub(super) const MANIFEST: &str = "engine-component.json";
pub(super) const RECEIPT: &str = "strata-package.json";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct FileEntry {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub(super) src: PathBuf,
    pub(super) key: Key,
    pub(super) entry: String,
    pub(super) aliases: Vec<String>,
    pub(super) files: Vec<FileEntry>,
    pub(super) min_runtime: Option<ComponentVersion>,
    pub(super) archs: Vec<String>,
}
impl Candidate {
    pub fn key(&self) -> &Key {
        &self.key
    }
    pub fn root(&self) -> &Path {
        &self.src
    }
    pub fn entry(&self) -> &str {
        &self.entry
    }
    pub fn files(&self) -> &[FileEntry] {
        &self.files
    }
    pub fn min_runtime(&self) -> Option<&ComponentVersion> {
        self.min_runtime.as_ref()
    }
}

pub(super) fn leaf(s: &str) -> bool {
    if s.is_empty()
        || s.ends_with('.')
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_+.".contains(&b))
    {
        return false;
    }
    let stem = s.split('.').next().unwrap().to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit())
}

/// Reject link redirects in intermediate directories as well as at the leaf.
pub(super) fn plain(path: &Path) -> Result<()> {
    require(path.is_absolute(), "absolute package path required")?;
    for c in path.components() {
        require(
            !matches!(c, Component::ParentDir | Component::CurDir),
            "relative path segment",
        )?
    }
    for p in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let md = match fs::symlink_metadata(p) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            other => other?,
        };
        require(!md.is_symlink(), "symlink in package path")?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            require(
                md.file_attributes() & 0x400 == 0,
                "reparse point in package path",
            )?;
        }
    }
    Ok(())
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    plain(path)?;
    let m = fs::metadata(path)?;
    require(
        m.is_file() && m.len() <= 8 * 1024 * 1024,
        "invalid metadata file",
    )?;
    fs::read(path)
}

/// Local inspection reads the library, referenced inspection reads only
/// handles whose identity and role match an independent host grant.
#[derive(Clone, Copy)]
pub(super) enum Access<'a> {
    Local,
    Reference(&'a Path, &'a ReferenceFiles),
}

impl Access<'_> {
    fn open(self, path: &Path, role: ReferenceUse) -> Result<fs::File> {
        use plinth_runtime::filelock::file_identity;
        let pin = match self {
            Self::Local => None,
            Self::Reference(_, grants) => {
                let (allowed, handle) = grants.get(path)
                    .ok_or_else(|| invalid("reference file not approved"))?;
                require(*allowed == role, "wrong reference purpose")?;
                Some(file_identity(handle).ok_or_else(|| invalid("missing file identity"))?)
            }
        };
        plain(path)?;
        require(fs::metadata(path)?.is_file(), "not a package file")?;
        let file = fs::File::open(path)?;
        if let Some(id) = pin {
            require(file_identity(&file) == Some(id), "reference file replaced")?;
        }
        Ok(file)
    }

    fn metadata(self, path: &Path) -> Result<Vec<u8>> {
        use std::io::Read;
        let file = self.open(path, ReferenceUse::Metadata)?;
        let mut bytes = Vec::new();
        file.take(8 * 1024 * 1024 + 1).read_to_end(&mut bytes)?;
        require(bytes.len() <= 8 * 1024 * 1024, "invalid metadata file")?;
        Ok(bytes)
    }

    fn payload(self, path: &Path) -> Result<fs::File> {
        let role = match self {
            Self::Reference(entry, _) if path == entry => ReferenceUse::Executable,
            _ => ReferenceUse::Payload,
        };
        self.open(path, role)
    }

    pub(super) fn verify(self, root: &Path, current: &ReferenceFiles) -> Result<()> {
        use plinth_runtime::filelock::file_identity;
        if let Self::Reference(entry, pins) = self {
            require(pins.len() == current.len(), "reference grant changed")?;
            require(
                matches!(pins.get(entry), Some((ReferenceUse::Executable, _))),
                "entry not approved",
            )?;
            for (path, (role, pin)) in pins {
                require(path.starts_with(root), "grant outside package")?;
                let (now, handle) = current.get(path)
                    .ok_or_else(|| invalid("reference approval revoked"))?;
                require(
                    role == now && file_identity(pin) == file_identity(handle),
                    "reference grant changed",
                )?;
                self.open(path, *role)?;
            }
        }
        Ok(())
    }
}

pub(super) fn check_files(root: &Path, files: &[FileEntry]) -> Result<()> {
    check_with(root, files, Access::Local)
}

fn check_with(root: &Path, files: &[FileEntry], access: Access<'_>) -> Result<()> {
    let mut seen = HashSet::new();
    require(!files.is_empty(), "empty file table")?;
    for f in files {
        let lower = f.path.to_ascii_lowercase();
        require(
            f.path.split('/').all(leaf)
                && !matches!(
                    lower.as_str(),
                    RECEIPT | "engine.json" | "plinth-caps.json" | "plinth-caps.json.tmp"
                )
                && seen.insert(lower)
                && digest(&f.sha256),
            "unsafe, duplicate or invalid file entry",
        )?;
        let path = root.join(&f.path);
        let file = if f.path == MANIFEST {
            access.open(&path, ReferenceUse::Metadata)?
        } else {
            access.payload(&path)?
        };
        let m = file.metadata()?;
        require(
            m.is_file() && m.len() == f.bytes,
            "missing file or size mismatch",
        )?;
        let (n, sha) = file_digest(file)?;
        if n != f.bytes || sha != f.sha256 {
            return Err(invalid(format!("digest mismatch for {}", f.path)));
        }
    }
    Ok(())
}

#[derive(Deserialize)]
struct Manifest {
    schema_version: u32,
    id: String,
    name: Option<String>,
    #[serde(default)]
    shape: String,
    platform: String,
    backend: String,
    #[serde(default)]
    variant: String,
    #[serde(default)]
    build_id: Option<String>,
    version: String,
    entrypoint: String,
    files: Vec<FileEntry>,
    archs: Vec<String>,
    min_runtime: Option<ComponentVersion>,
    #[serde(default)]
    features: Vec<String>,
}
fn aliases(t: &Track, archs: &[String]) -> Vec<String> {
    match t.backends[0].as_str() {
        "cuda" => vec![t.variant.clone()],
        "hip" if t.variant == "halo" => vec!["hip_igpu".into()],
        "hip" => {
            let mut out = vec![];
            for a in archs {
                let family = match a.get(..6) {
                    Some("gfx103") => "hip_rdna2",
                    Some("gfx110" | "gfx115") => "hip_rdna3",
                    Some("gfx120") => "hip_rdna4",
                    _ => continue,
                };
                if !out.iter().any(|s| s == family) {
                    out.push(family.to_string())
                }
            }
            out
        }
        b => vec![b.into()],
    }
}

/// Manifest recognition never executes the entrypoint or promotes local
/// checksums to a trusted installation. Caller supplies the expected platform.
pub fn inspect(root: &Path, platform: &str) -> Result<Candidate> {
    inspect_manifest(root, platform, false, Access::Local)
}
pub(super) fn inspect_legacy(root: &Path, platform: &str, access: Access<'_>) -> Result<Candidate> {
    plain(root)?;
    match fs::symlink_metadata(root.join(MANIFEST)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => bare(root, platform, access),
        Err(e) => Err(e),
        Ok(_) => inspect_manifest(root, platform, true, access),
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DualReceipt {
    version: String,
    backend: String,
    files: Vec<FileEntry>,
}

impl DualReceipt {
    fn inspect(self, root: &Path, platform: &str, fingerprint: String, access: Access<'_>) -> Result<Candidate> {
        require(
            matches!(self.backend.as_str(), "cuda12" | "cuda13"),
            "unrecognized dual-program backend",
        )?;
        let suffix = if platform.starts_with("windows") { ".exe" } else { "" };
        let entry = format!("strata-q4-lite{suffix}");
        let main = format!("strata{suffix}");
        require(
            [&entry, &main].iter().all(|name| {
                self.files.iter().any(|f| &f.path == *name && f.bytes > 0)
            }),
            "dual-program Q4 executable missing",
        )?;
        let key = Key {
            track: Track {
                kind: Kind::Q4Lite,
                platform: Some(platform.into()),
                backends: vec!["cuda".into()],
                variant: self.backend.clone(),
            },
            version: self.version,
            build_id: format!("legacy-{fingerprint}"),
            fingerprint,
        };
        key.check()?;
        check_with(root, &self.files, access)?;
        Ok(Candidate {
            src: root.into(),
            key,
            entry,
            aliases: vec![self.backend],
            files: self.files,
            min_runtime: None,
            archs: vec![],
        })
    }
}

fn inspect_manifest(root: &Path, platform: &str, legacy: bool, access: Access<'_>) -> Result<Candidate> {
    let bytes = access.metadata(&root.join(MANIFEST))?;
    // Only a registered legacy row can use the original unversioned
    // dual-program receipt. Never downgrade a malformed modern manifest.
    if legacy {
        if let Ok(old) = serde_json::from_slice::<DualReceipt>(&bytes) {
            return old.inspect(root, platform, hash(&bytes), access);
        }
    }
    let m: Manifest = serde_json::from_slice(&bytes)?;
    require(
        m.schema_version == 2
            && m.platform == platform
            && !m.archs.is_empty()
            && m.archs.iter().all(|a| !a.is_empty()),
        "schema, platform or archs mismatch",
    )?;
    let exe = |name: &str| {
        if platform.starts_with("windows") {
            format!("{name}.exe")
        } else {
            name.into()
        }
    };
    let kind = if m.shape.is_empty() {
        require(m.id == "strata-engine", "unknown engine component")?;
        if m.entrypoint == exe("strata-dsv41") {
            Kind::Dsv41
        } else {
            Kind::Engine
        }
    } else {
        let k = Kind::shape(&m.shape)?;
        require(m.id == k.stem(), "id and shape disagree")?;
        k
    };
    require(
        m.name.as_ref().is_none_or(|n| n == &m.id),
        "component name mismatch",
    )?;
    let program = match kind {
        Kind::Engine | Kind::Q4Lite => "strata",
        _ => kind.stem(),
    };
    let listed = |s: &str| m.files.iter().any(|f| f.path == s && f.bytes > 0);
    require(
        m.entrypoint == exe(program) && listed(&m.entrypoint),
        "incorrect component entrypoint",
    )?;
    let mut entry = m.entrypoint;
    if kind == Kind::Q4Lite {
        if listed(&exe("strata-q4-lite")) {
            entry = exe("strata-q4-lite")
        } else {
            require(
                m.features.iter().any(|f| f == "strata_on_main"),
                "missing second Q4 executable or unified feature",
            )?;
        }
    }
    let track = Track {
        kind,
        platform: Some(m.platform),
        backends: vec![m.backend],
        variant: m.variant,
    };
    let build_id = match m.build_id {
        Some(id) => id,
        None if legacy && matches!(track.kind, Kind::Q4Lite | Kind::Engine) => {
            format!("legacy-{}", hash(&bytes))
        }
        _ => return Err(invalid("missing build id")),
    };
    let key = Key {
        track,
        version: m.version,
        build_id,
        fingerprint: hash(&bytes),
    };
    key.check()?;
    let aliases = aliases(&key.track, &m.archs);
    let mut files = m.files;
    files.push(FileEntry {
        path: MANIFEST.into(),
        bytes: bytes.len() as u64,
        sha256: key.fingerprint.clone(),
    });
    check_with(root, &files, access)?;
    Ok(Candidate {
        src: root.into(),
        key,
        entry,
        aliases,
        files,
        min_runtime: m.min_runtime,
        archs: m.archs,
    })
}

/// Pack bytes must match the exact expected row. No inference from a .pack suffix.
pub fn inspect_drafter(root: &Path, asset: &Asset) -> Result<Candidate> {
    asset.key.check()?;
    let Kind::Drafter { name, .. } = &asset.key.track.kind else {
        return Err(invalid("not a drafter"));
    };
    require(
        asset.source.name == *name
            && asset.source.sha256 == asset.key.fingerprint
            && asset.source.size > 0,
        "wrong pack row",
    )?;
    let files = vec![FileEntry {
        path: name.clone(),
        bytes: asset.source.size,
        sha256: asset.source.sha256.clone(),
    }];
    check_files(root, &files)?;
    Ok(Candidate {
        src: root.into(),
        key: asset.key.clone(),
        entry: name.clone(),
        files,
        aliases: vec![],
        min_runtime: None,
        archs: vec![],
    })
}

/// The host supplies the complete, approved extraction inventory. BUNDLE.json
/// alone cannot authenticate the other files of a Control tree.
pub(super) fn control(root: &Path, key: &Key, files: &[FileEntry]) -> Result<Candidate> {
    key.check()?;
    let python = if key.track.platform.as_deref() == Some("windows-x86_64") {
        "python/python.exe"
    } else {
        "python/bin/python"
    };
    require(
        key.track.kind == Kind::Control
            && ["BUNDLE.json", "strata.py", "serve/server.py", python]
                .iter()
                .all(|name| files.iter().any(|f| f.path == *name && f.bytes > 0)),
        "incomplete Control",
    )?;
    check_files(root, files)?;
    let bundle: serde_json::Value = serde_json::from_slice(&read(&root.join("BUNDLE.json"))?)?;
    require(
        bundle["component"] == "strata-control"
            && bundle["version"] == key.version
            && bundle
                .get("platform")
                .is_none_or(|p| p.as_str() == key.track.platform.as_deref()),
        "incorrect Control identity",
    )?;
    Ok(Candidate {
        src: root.into(),
        key: key.clone(),
        entry: "strata.py".into(),
        files: files.to_vec(),
        aliases: vec![],
        min_runtime: None,
        archs: vec![],
    })
}

#[derive(Default, Debug)]
pub struct Scan {
    pub found: Vec<Candidate>,
    pub rejected: Vec<(PathBuf, String)>,
}

/// Only inspect explicitly enumerated candidate folders. One bad folder must
/// not abort an import batch or be reinterpreted as a bare generic engine.
pub fn scan(roots: impl IntoIterator<Item = PathBuf>, platform: &str) -> Scan {
    let mut out = Scan::default();
    for root in roots {
        match inspect(&root, platform) {
            Ok(c) => out.found.push(c),
            Err(e) => out.rejected.push((root, e.to_string())),
        }
    }
    out
}

/// Only for a recorded old generic engine, never a fallback on a parse error.
/// Bind the BUILD, binary, reader and declared runtime without editing them.
fn bare(root: &Path, platform: &str, access: Access<'_>) -> Result<Candidate> {
    let build = access.metadata(&root.join("BUILD.json"))?;
    let b: serde_json::Value = serde_json::from_slice(&build)?;
    let version = b["version"]
        .as_str()
        .ok_or_else(|| invalid("missing bare version"))?;
    let major = b["cuda"]
        .as_str()
        .and_then(|s| s.split('.').next())
        .ok_or_else(|| invalid("missing bare CUDA version"))?;
    require(
        matches!(major, "12" | "13")
            && (b["backend"] == "cuda"
                || b["vision"]
                    .as_str()
                    .is_some_and(|s| s == format!("gpu-cuda{major}")))
            && b.get("shape").is_none_or(|s| s == ""),
        "unrecognized bare layout",
    )?;
    let windows = platform == "windows-x86_64";
    let exe = if windows { "strata.exe" } else { "strata" };
    let reader = if windows {
        "strata-vision.exe"
    } else {
        "strata-vision"
    };
    let runtime = if windows {
        format!("cudart64_{major}.dll")
    } else {
        let n = format!("libcudart.so.{major}");
        let mut names = vec![];
        let mut consider = |name: String| {
            if name == n || name.starts_with(&format!("{n}.")) {
                names.push(name)
            }
        };
        match access {
            Access::Local => {
                for item in fs::read_dir(root)? {
                    consider(item?.file_name().to_string_lossy().into_owned());
                }
            }
            // Never enumerate the external directory to discover siblings.
            Access::Reference(_, pins) => {
                for p in pins.keys().filter(|p| p.parent() == Some(root)) {
                    if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                        consider(name.into());
                    }
                }
            }
        }
        names.sort();
        names
            .into_iter()
            .next()
            .ok_or_else(|| invalid("CUDA runtime missing"))?
    };
    let mut files = vec![];
    for name in ["BUILD.json", exe, reader, &runtime] {
        let path = root.join(name);
        let file = if name == "BUILD.json" {
            access.open(&path, ReferenceUse::Metadata)?
        } else {
            access.payload(&path)?
        };
        let meta = file.metadata()?;
        require(
            leaf(name) && meta.is_file() && meta.len() > 0,
            "invalid bare component",
        )?;
        let (_, sha256) = file_digest(file)?;
        files.push(FileEntry {
            path: name.into(),
            bytes: meta.len(),
            sha256,
        });
    }
    let variant = format!("cuda{major}");
    let track = Track {
        kind: Kind::Engine,
        platform: Some(platform.into()),
        backends: vec!["cuda".into()],
        variant: variant.clone(),
    };
    let key = Key {
        track,
        version: version.into(),
        build_id: format!("bare-{}", hash(&build)),
        fingerprint: hash(&serde_json::to_vec(&files)?),
    };
    key.check()?;
    Ok(Candidate {
        key,
        src: root.into(),
        entry: exe.into(),
        aliases: vec![variant],
        files,
        min_runtime: None,
        archs: vec![],
    })
}

fn file_digest(mut file: fs::File) -> Result<(u64, String)> {
    let mut hasher = Sha256::new();

    use std::io::Read;
    let mut buf = [0u8; 64 * 1024];
    let mut n = 0u64;
    loop {
        let size = file.read(&mut buf)?;
        if size == 0 {
            break;
        }
        n += size as u64;
        hasher.update(&buf[..size]);
    }
    Ok((n, hex::encode(hasher.finalize())))
}

/// Bounded upstream layout, rooted only at the explicitly chosen components
/// directory. Folder names locate candidates; the manifest identifies them.
/// Drafter packs use inspect_drafter with a concrete row from the catalog.
pub fn scan_components(components: &Path, platform: &str) -> Result<Scan> {
    plain(components)?;
    require(components.is_dir(), "missing components root")?;
    let mut parents = vec![components.join("engine"), components.join("engine-dsv41")];
    for shape in ["q4_lite", "inkling2", "hy4", "nemochonk", "ling32"] {
        parents.push(components.join("shapes").join(shape).join("engine"));
    }
    let mut roots = vec![];
    let mut rejected = vec![];
    for parent in parents {
        if let Err(e) = plain(&parent) {
            rejected.push((parent, e.to_string()));
            continue;
        }
        let entries = match fs::read_dir(&parent) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => {
                rejected.push((parent, e.to_string()));
                continue;
            }
            Ok(entries) => entries,
        };
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                roots.push(entry.path());
            }
        }
    }
    roots.sort();
    let mut result = scan(roots, platform);
    result.rejected.extend(rejected);
    Ok(result)
}
