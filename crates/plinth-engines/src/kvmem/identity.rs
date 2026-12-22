//! Fixed KVMem × PolyStrata release identity.
//!
//! The identity constants below are copied from the reviewed public release evidence
//! (`kvmem/kvmem` tag `v0.20.poly2`, source revision
//! `6b957db7b84027f4ba906eadf4f1c9030c72bd16`, upstream `PolyStrata v0.2.20-poly.13`). They
//! only identify the package a person explicitly unpacked and imported; they are not a
//! signature and Plinth does not download, install or update this distribution.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use crate::types::Backend;

pub const PUBLISHER: &str = "kvmem/kvmem";
pub const DISTRIBUTION: &str = "kvmem-polystrata";
pub const RELEASE: &str = "v0.20.poly2";
pub const PACKAGE_VERSION: &str = "0.20.poly2";
pub const SOURCE_REVISION: &str = "6b957db7b84027f4ba906eadf4f1c9030c72bd16";
pub const UPSTREAM: &str = "v0.2.20-poly.13";

/// The five reviewed Windows x64 packages. Each keeps its own backend/update/state identity;
/// two releases of the same version are never inferred from tag ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    NvidiaRtx50,
    NvidiaCuda12,
    AmdRx6000,
    AmdRx7000,
    AmdRx9000,
}

impl Variant {
    pub const ALL: [Variant; 5] = [
        Variant::NvidiaRtx50,
        Variant::NvidiaCuda12,
        Variant::AmdRx6000,
        Variant::AmdRx7000,
        Variant::AmdRx9000,
    ];

    /// The exact `target` written into `BUILD-INFO.json` and used in the published archive name.
    pub fn target(self) -> &'static str {
        match self {
            Variant::NvidiaRtx50 => "nvidia-rtx50",
            Variant::NvidiaCuda12 => "nvidia-gtx10-16-rtx20-30-40-p100-v100",
            Variant::AmdRx6000 => "amd-rx6000",
            Variant::AmdRx7000 => "amd-rx7000",
            Variant::AmdRx9000 => "amd-rx9000",
        }
    }

    pub fn backend(self) -> Backend {
        match self {
            Variant::NvidiaRtx50 => Backend::Cuda13,
            Variant::NvidiaCuda12 => Backend::Cuda12,
            Variant::AmdRx6000 => Backend::HipRdna2,
            Variant::AmdRx7000 => Backend::HipRdna3,
            Variant::AmdRx9000 => Backend::HipRdna4,
        }
    }

    pub fn launcher_backend(self) -> &'static str {
        match self {
            Variant::NvidiaRtx50 | Variant::NvidiaCuda12 => "cuda",
            Variant::AmdRx6000 | Variant::AmdRx7000 | Variant::AmdRx9000 => "hip",
        }
    }

    pub fn archive_name(self) -> String {
        format!("kvmem-{RELEASE}-windows-x64-{}-polystrata.zip", self.target())
    }

    pub fn archive_sha256(self) -> &'static str {
        match self {
            Variant::NvidiaRtx50 => "8e4e90b3c78a5a90618d8ec974f771df5df5ea976e88b44c79657aff990a3869",
            Variant::NvidiaCuda12 => "50523ab6b5c8f9181ae575efb0519f5129a99c4803d4155dbae51e7302f57e22",
            Variant::AmdRx6000 => "9a26edf640156d2e2e4d14c6c4406c53856464db6a28da77b00a4bc78740ee51",
            Variant::AmdRx7000 => "7e0b346898b5b9dc134c3916cf7adeb61223cbd5cdc07d6bc63e2fb498f103c4",
            Variant::AmdRx9000 => "fff49acbc20d65787c3604bd3d82ef989ebd18a11fc973d890623bb0806c43b5",
        }
    }

    pub fn from_target(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.target() == value)
    }

    pub fn from_backend(backend: Backend) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.backend() == backend)
    }
}

/// The reviewed non-interactive entrypoints and package metadata. Extra files are left to the
/// package's own `SHA256SUMS`; Plinth never writes into the unpacked folder.
pub const REQUIRED_FILES: &[&str] = &[
    "VERSION",
    "BUILD-INFO.json",
    "SHA256SUMS",
    "backends/polystrata/serve/kvmem.py",
    "backends/polystrata/serve/server.py",
    "backends/polystrata/tools/gguf_reader.py",
    "backends/polystrata/tools/strata_tokenizer.py",
    "backends/versions.json",
    "runtime/python/python.exe",
    "scripts/launcher/keep_bands.py",
    "scripts/launcher/recall.py",
    "scripts/launcher/worker.py",
    "tools/polystrata/assets.py",
    "tools/polystrata/server.py",
    "workers/polystrata/strata-poly.exe",
];

/// The installation components stored in `engine.json`, all relative to the package root.
pub const PYTHON_REL: &str = "runtime/python/python.exe";
pub const WRAPPER_REL: &str = "tools/polystrata/server.py";
pub const SOURCE_REL: &str = "backends/polystrata";
pub const WORKER_REL: &str = "workers/polystrata/strata-poly.exe";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageInfo {
    pub variant: Variant,
    pub backend: Backend,
    pub version: &'static str,
    pub release: &'static str,
    pub upstream: &'static str,
    pub source_revision: &'static str,
    pub archive_name: String,
    pub archive_sha256: &'static str,
}

pub fn inspect_package(root: &Path) -> std::result::Result<PackageInfo, String> {
    let meta = fs::symlink_metadata(root)
        .map_err(|e| format!("cannot read the KVMem package folder {}: {e}", root.display()))?;
    if !meta.is_dir() || crate::reparse::metadata_is_link(root, &meta) {
        return Err(format!(
            "the KVMem package root {} is not a plain folder (a link or reparse point is not accepted)",
            root.display()
        ));
    }
    let version_text = read_text(root, "VERSION")?;
    let version_text = version_text.trim_start_matches('\u{feff}').trim();
    if version_text.trim_start_matches('v') != PACKAGE_VERSION {
        return Err(format!(
            "the KVMem package VERSION is {version_text:?}; this build only recognizes the reviewed {PACKAGE_VERSION} release"
        ));
    }
    let build_text = read_text(root, "BUILD-INFO.json")?;
    let build: serde_json::Value = serde_json::from_str(build_text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("BUILD-INFO.json is not valid JSON: {e}"))?;
    let object = build
        .as_object()
        .ok_or_else(|| "BUILD-INFO.json is not an object".to_string())?;
    if object.get("backend").and_then(|v| v.as_str()) != Some("polystrata") {
        return Err("BUILD-INFO.json does not mark this package as a PolyStrata build".into());
    }
    let target = object
        .get("target")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "BUILD-INFO.json has no target".to_string())?;
    let variant = Variant::from_target(target).ok_or_else(|| {
        format!(
            "BUILD-INFO.json target {target:?} is not one of the five reviewed KVMem v0.20.poly2 Windows variants"
        )
    })?;
    let gpu_backend = object
        .get("gpu_backend")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "BUILD-INFO.json has no gpu_backend".to_string())?;
    if gpu_backend != variant.launcher_backend() {
        return Err(format!(
            "BUILD-INFO.json says gpu_backend {gpu_backend:?}, but the reviewed {target} variant is {}",
            variant.launcher_backend()
        ));
    }
    let upstream = build
        .get("source")
        .and_then(|v| v.get("upstream"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "BUILD-INFO.json has no source.upstream".to_string())?;
    if upstream != UPSTREAM {
        return Err(format!(
            "BUILD-INFO.json names PolyStrata upstream {upstream:?}; this build only recognizes the reviewed {UPSTREAM}"
        ));
    }
    let offline_python = object
        .get("offline_python_included")
        .and_then(|v| v.as_bool());
    if offline_python == Some(false) {
        return Err("BUILD-INFO.json says this package does not include its offline Python runtime".into());
    }
    let gpu_count = build
        .get("capability_scope")
        .and_then(|v| v.get("gpu_count"))
        .and_then(|v| v.as_u64());
    if gpu_count.is_some_and(|n| n != 1) {
        return Err(
            "BUILD-INFO.json describes more than one graphics card, not the reviewed single-card KVMem package"
                .into(),
        );
    }
    for name in REQUIRED_FILES {
        let path = root.join(name);
        let meta =
            fs::symlink_metadata(&path).map_err(|e| format!("the KVMem package is missing {name}: {e}"))?;
        if crate::reparse::metadata_is_link(&path, &meta) || !meta.is_file() {
            return Err(format!(
                "the KVMem package component {name} is not a plain file"
            ));
        }
    }
    inspect_sums(root)?;
    Ok(PackageInfo {
        variant,
        backend: variant.backend(),
        version: PACKAGE_VERSION,
        release: RELEASE,
        upstream: UPSTREAM,
        source_revision: SOURCE_REVISION,
        archive_name: variant.archive_name(),
        archive_sha256: variant.archive_sha256(),
    })
}

fn read_text(root: &Path, name: &str) -> std::result::Result<String, String> {
    let path = root.join(name);
    let meta =
        fs::symlink_metadata(&path).map_err(|e| format!("the KVMem package is missing {name}: {e}"))?;
    if crate::reparse::metadata_is_link(&path, &meta) || !meta.is_file() {
        return Err(format!(
            "the KVMem package entry {name} is not a plain file"
        ));
    }
    fs::read_to_string(&path).map_err(|e| format!("cannot read {name}: {e}"))
}

/// Checks the shape of the package's own `SHA256SUMS`: every required entry is listed with a
/// 64-hex digest, no path escapes the root or repeats. This is an integrity table shipped by
/// the same package, not a signature; Plinth does not treat it as trust and does not hash all
/// 5,000 files during a read-only scan.
fn inspect_sums(root: &Path) -> std::result::Result<(), String> {
    let bytes = fs::read(root.join("SHA256SUMS"))
        .map_err(|e| format!("cannot read SHA256SUMS: {e}"))?;
    let text = std::str::from_utf8(&bytes).map_err(|_| "SHA256SUMS is not UTF-8".to_string())?;
    let text = text.trim_start_matches('\u{feff}');
    let mut seen = BTreeSet::new();
    let mut folded = BTreeSet::new();
    let mut listed_required = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        let (digest, name) = line
            .split_once(char::is_whitespace)
            .ok_or_else(|| "SHA256SUMS has a malformed row".to_string())?;
        let name = name.trim();
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!(
                "SHA256SUMS row for {name:?} has no 64-hex SHA-256"
            ));
        }
        if name.is_empty() || name.starts_with('/') || name.contains('\\') || name.contains(':') {
            return Err(format!("SHA256SUMS contains an unsafe path {name:?}"));
        }
        let path = Path::new(name);
        if !path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(format!(
                "SHA256SUMS path escapes the package root: {name:?}"
            ));
        }
        if !seen.insert(name.to_string()) {
            return Err(format!("SHA256SUMS repeats the entry {name}"));
        }
        if !folded.insert(name.to_ascii_lowercase()) {
            return Err(format!("SHA256SUMS has a case-folded alias for {name}"));
        }
        if REQUIRED_FILES.contains(&name) {
            listed_required.insert(name.to_string());
        }
    }
    for required in REQUIRED_FILES.iter().filter(|n| **n != "SHA256SUMS") {
        if !listed_required.contains(*required) {
            return Err(format!(
                "SHA256SUMS does not cover the required component {required}"
            ));
        }
    }
    let mut actual = BTreeSet::new();
    collect_package_files(root, root, &mut actual)?;
    let mut expected: BTreeSet<String> = seen.clone();
    expected.insert("SHA256SUMS".to_string());
    if actual != expected {
        let extra: Vec<&String> = actual.difference(&expected).take(8).collect();
        let missing: Vec<&String> = expected.difference(&actual).take(8).collect();
        return Err(format!(
            "the package file table differs from SHA256SUMS (extra: {extra:?}; missing: {missing:?}); extra, missing or redirected entries are refused"
        ));
    }
    Ok(())
}

fn collect_package_files(
    root: &Path,
    directory: &Path,
    names: &mut BTreeSet<String>,
) -> std::result::Result<(), String> {
    let meta = fs::symlink_metadata(directory)
        .map_err(|e| format!("cannot read package folder {}: {e}", directory.display()))?;
    if !meta.is_dir() || crate::reparse::metadata_is_link(directory, &meta) {
        return Err(format!(
            "the KVMem package contains a redirected directory {}",
            directory.display()
        ));
    }
    for entry in fs::read_dir(directory)
        .map_err(|e| format!("cannot list package folder {}: {e}", directory.display()))?
    {
        let entry = entry.map_err(|e| format!("cannot read package entry in {}: {e}", directory.display()))?;
        let path = entry.path();
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| format!("cannot inspect package entry {}: {e}", path.display()))?;
        if crate::reparse::metadata_is_link(&path, &meta) {
            return Err(format!(
                "the KVMem package contains a link or reparse point: {}",
                path.display()
            ));
        }
        if meta.is_dir() {
            collect_package_files(root, &path, names)?;
        } else if meta.is_file() {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| "package member escaped its root".to_string())?;
            let name = relative
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if !names.insert(name) {
                return Err(format!("the KVMem package has a case-folded or duplicate path alias"));
            }
        } else {
            return Err(format!(
                "the KVMem package contains a non-regular entry: {}",
                path.display()
            ));
        }
    }
    Ok(())
}
