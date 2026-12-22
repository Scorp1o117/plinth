//! Opt-in launches for an installed Strata build and its recorded Control.
//! A trusted host resolves the exact selection, shows the plan for approval,
//! then prepares a fresh request for the same persisted instance. This module
//! neither imports packages nor authorizes a new interpreter or a conversion.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};

use super::{control, qwen4, StrataAdapter};
use crate::adapter::{EngineAdapter, SideInputs};
use crate::contract::{self as pec, Engine, EngineKey, ModelFormat};
use crate::hardware::HardwareFacts;
use crate::instances::{
    identity::{
        store::PublishedLaunch, Artifacts, ContentProof, Definition, EffectiveLaunch, FileStamp,
        LaunchIdentity, Ple, Vision,
    },
    EngineRef, Instance, InstanceLaunch, InstanceRegistry,
};
use crate::library::Library;
use crate::types::{
    self, EngineId, InputIdentity, InstalledBuild, LaunchOptions, MmprojChoice, ModelFiles, Preset,
};

mod cache;
mod engine;
mod registered;
#[cfg(test)]
mod tests;

/// The host supplies the package kind explicitly, never from a model name.
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub enum Package {
    Engine,
    Shape(String),
    Dsv41,
    Other(String),
}

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct PackageKey {
    pub package: Package,
    pub platform: String,
    pub variant: String,
    pub build_id: String,
    pub control_version: String,
    /// Exact selection, including the companion outside the engine folder.
    /// These are comparisons only. Execution paths come from the installation.
    pub build: EngineRef,
    pub executable: PathBuf,
    pub python: PathBuf,
    pub control_dir: PathBuf,
}

/// A native or GGUF input opened in place. The package-specific resolver
/// chooses the Control architecture and model flag, never a program or port.
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub enum Entry {
    Native,
    Model,
}

pub enum Source {
    /// Only for an approved Qwen4 preparation. Includes the selected PLE.
    /// Missing conversions must return to the explicit preparation flow.
    Qwen4 { approved: InputIdentity },
    /// The generic engine or a provider with the same direct Control ABI.
    /// The tokenizer is an existing, complete directory, never generated here.
    Direct {
        arch: String,
        entry: Entry,
        tokenizer: PathBuf,
        family: Option<String>,
    },
}

pub struct Request {
    pub instance: Instance,
    pub package: PackageKey,
    pub source: Source,
    /// Effective options after explicit instance overrides, before Auto
    /// vision is resolved. The model alias is checked against the instance.
    pub options: LaunchOptions,
    /// Provenance is independent of the effective path: an explicit Auto
    /// and an inherited Auto may resolve to exactly the same bytes.
    pub vision_override: bool,
    pub ple_override: bool,
    pub profile: Option<String>,
    pub hw: HardwareFacts,
}

/// The launch and the locked inputs cannot be replaced by the caller after
/// planning. A plan holds start locks until it is dropped or consumed.
pub struct Plan {
    launch: InstanceLaunch,
    library_root: PathBuf,
    instance: Instance,
    identity: LaunchIdentity,
    inputs: InputIdentity,
    pub warnings: Vec<String>,
    /// Stamp of the cached preparation, separate from the launch fingerprint.
    pub conversion: Option<String>,
}

impl Plan {
    /// Current input evidence for a later generation-bound publication check.
    pub fn inputs(&self) -> &InputIdentity {
        &self.inputs
    }

    /// Snapshot to present to the user. A snapshot alone grants no authority.
    pub fn definition(&self) -> Result<Definition> {
        Definition::record(
            self.instance.clone(),
            self.identity.clone(),
            &self.inputs,
            &self.inputs,
        )
    }

    fn check_approval(&self, approved: &Definition) -> Result<()> {
        if approved.instance().created_at != self.instance.created_at {
            return Err("The selected Strata instance was replaced".into());
        }
        approved.recheck(&self.instance, &self.identity, &self.inputs)
    }

    /// Call only with a host-confirmed definition and a freshly prepared plan.
    /// The registry reopens the persisted definition and owns the runner's
    /// generation, publication, locks and port. There is no alias-only retry.
    pub async fn start_approved(
        self,
        registry: &InstanceRegistry,
        approved: &Definition,
    ) -> Result<PublishedLaunch> {
        self.check_approval(approved)?;
        if registry.library().root() != self.library_root.as_path() {
            return Err("The approved Strata launch belongs to a different library".into());
        }
        PublishedLaunch::start_for(
            registry,
            &self.instance,
            self.launch,
            self.identity,
            &self.inputs,
            &self.inputs,
        )
        .await
        .map_err(|e| e.message)
    }
}

type Files = BTreeMap<String, PathBuf>;
type Result<T> = std::result::Result<T, String>;
fn detail(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn digest(v: impl serde::Serialize) -> Result<String> {
    Ok(plinth_core::hash::sha256_bytes(
        &serde_json::to_vec(&v).map_err(detail)?,
    ))
}

struct Bundle {
    model: ModelFiles,
    format: ModelFormat,
    artifacts: Files,
    outputs: Files,
    conversion: Option<String>,
    warnings: Vec<String>,
}

fn plain_file(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || !path.is_file()
        || path.to_str().is_none_or(|s| s.contains(types::RUN_DIR))
    {
        return Err(format!(
            "Missing or invalid Strata input: {}",
            path.display()
        ));
    }
    Ok(())
}

fn inside(root: &Path, path: &Path) -> Result<String> {
    let rel = path.strip_prefix(root).map_err(detail)?;
    if rel
        .components()
        .any(|p| !matches!(p, std::path::Component::Normal(_)))
        || !path
            .canonicalize()
            .map_err(detail)?
            .starts_with(root.canonicalize().map_err(detail)?)
    {
        return Err(format!(
            "Path leaves the selected directory: {}",
            path.display()
        ));
    }
    Ok(rel.to_str().ok_or("invalid path")?.replace('\\', "/"))
}

// An explicit Off keeps the saved reference dormant. Reject inconsistent
// host options before resolving, locking or hashing that file.
fn active_draft<'a>(inst: &'a Instance, opts: &LaunchOptions) -> Result<Option<&'a str>> {
    let Some(id) = inst.launch.draft_model.as_deref() else {
        return Ok(None);
    };
    let requested = crate::manage::instance_options(inst).map_err(|e| e.message)?;
    let mode = opts.tuning.drafting;
    let active = mode != Some(types::Drafting::Off);
    if (requested.tuning.drafting.is_some() && requested.tuning.drafting != mode)
        || active != opts.draft_model.is_some()
        || (active && inst.launch.draft_unbound)
    {
        return Err("The selected Strata drafter binding changed. Review again.".into());
    }
    Ok(active.then_some(id))
}

fn check_build(
    lib: &Library,
    b: &InstalledBuild,
    key: &PackageKey,
) -> Result<control::PyEnv> {
    use crate::build_manifest::{self, ManifestState};
    inside(&lib.engines_dir(EngineId::Strata), &b.root)?;
    inside(&registered::package_root(b)?, &b.server_exe)?;
    if b.build.engine != EngineId::Strata
        || crate::engine_build::installed_from(&b.root).as_ref() != Some(b)
        || EngineRef::from_build(b, lib) != key.build
        || b.server_exe != key.executable
    {
        return Err("The selected Strata build changed".into());
    }
    match build_manifest::read(&b.root) {
        ManifestState::Present(_) => {
            build_manifest::verify(&b.root)?.check_build(EngineId::Strata, &b.build.version)?
        }
        ManifestState::Bad(why) => return Err(why),
        ManifestState::Missing if b.mode == types::InstallMode::Downloaded => {
            build_manifest::installed_before_manifests(&b.root)?
        }
        ManifestState::Missing => {}
    }
    super::verify_build_requirement(b).map_err(detail)?;
    if let Some(path) = super::components::manifest_of(b) {
        let meta: Value =
            serde_json::from_slice(&std::fs::read(&path).map_err(detail)?).map_err(detail)?;
        if let Some(platform) = meta["platform"].as_str() {
            let host = match (std::env::consts::OS, std::env::consts::ARCH) {
                ("macos", "aarch64") => "macos-arm64".to_owned(),
                (os, arch) => format!("{os}-{arch}"),
            };
            if platform != host {
                return Err(format!(
                    "Strata package platform {platform} differs from {host}"
                ));
            }
        }
        if meta["id"] == "strata-engine" {
            let parent = path
                .parent()
                .ok_or("Strata manifest has no package folder")?;
            let entry = super::manifest_entrypoint(&meta)
                .map_err(detail)?
                .ok_or("Missing generic engine entrypoint")?;
            if parent.join(entry) != b.server_exe
                || meta["version"] != b.build.version
                || super::component_backend(&meta, &Value::Null)
                    .is_some_and(|v| meta["backend"].is_string() && v != b.build.backend)
            {
                return Err("Generic Strata engine differs from its recorded entrypoint, version or backend".into());
            }
        }
        let expected = match super::StrataPackageShape::from_manifest(&meta) {
            Some(super::StrataPackageShape::Q4Lite) => {
                Some(Package::Shape(super::Q4LITE_SHAPE.into()))
            }
            Some(super::StrataPackageShape::StrataEngine) => Some(Package::Engine),
            None => None,
        };
        if expected.is_some_and(|p| p != key.package) {
            return Err("Strata package does not match the manifest".into());
        }
        for (field, value) in [
            ("build_id", &key.build_id),
            ("variant", &key.variant),
            ("platform", &key.platform),
        ] {
            if meta[field].as_str().is_some_and(|v| v != value) {
                return Err(format!("Strata package {field} changed"));
            }
        }
    }
    if super::build_control_version(b).is_some_and(|v| v != key.control_version) {
        return Err("The selected Strata Control version changed".into());
    }
    let py = control::PyEnv::from_build(b).map_err(detail)?;
    if py.python != key.python || py.control_dir != key.control_dir {
        return Err("The selected Strata Control or interpreter changed".into());
    }
    for path in [&b.server_exe, &py.python, &py.server_py()] {
        plain_file(path)?;
    }
    Ok(py)
}

impl Request {
    /// Blocking. Call again before reuse/restart and compare the full identity
    /// and inputs with the confirmed plan under the host's operation guards.
    pub fn plan(mut self, lib: &Library) -> Result<Plan> {
        self.instance.validate()?;
        if !lib.root().is_absolute() || self.instance.engine.id != EngineId::Strata {
            return Err("Expected a Strata instance and absolute library root".into());
        }
        let mut adapter = StrataAdapter::new(lib.clone());
        let b = if self.instance.engine.follow_active {
            self.instance.resolve_engine(lib).map_err(|e| e.message)?
        } else {
            // A version/backend pair can name several imported packages.
            // Match the full pin among real install rows, never open a caller path.
            let selected = self
                .instance
                .engine
                .configured_build()
                .ok_or("No Strata build selected")?;
            adapter
                .installed_for_launch(Some(&selected))
                .map_err(detail)?
                .into_iter()
                .find(|b| b.build == selected && EngineRef::from_build(b, lib) == self.package.build)
                .ok_or("The exact selected Strata build is not installed")?
        };
        adapter.exact_build_dir = Some(b.root.clone());
        let inst = &self.instance;
        let py = check_build(lib, &b, &self.package)?;
        let opts = &mut self.options;
        if opts.build.as_ref().is_some_and(|pin| pin != &b.build) {
            return Err("Explicit Strata build differs from the resolved instance".into());
        }
        opts.build = Some(b.build.clone());
        opts.alias.get_or_insert_with(|| {
            inst.model_alias
                .clone()
                .unwrap_or_else(|| inst.alias.clone())
        });
        opts.tuning.validate().map_err(detail)?;
        let active_draft_id = active_draft(inst, opts)?;
        let resolved = EngineRef::from_build(&b, lib);
        if !inst.engine.follow_active
            && (inst.engine.build_dir != resolved.build_dir
                || inst
                    .engine
                    .commit
                    .as_ref()
                    .is_some_and(|c| Some(c) != resolved.commit.as_ref()))
        {
            return Err("The selected Strata build directory or commit changed".into());
        }
        let path =
            crate::manage::resolve_model(lib, &inst.model.library_id).map_err(|e| e.message)?;
        plain_file(&path)?;
        if opts
            .alias
            .as_ref()
            .is_some_and(|a| a.contains(types::RUN_DIR))
        {
            return Err("Invalid Strata alias placeholder".into());
        }
        let native = qwen4::is_strata_native(&path);
        types::check_extra_args_for(EngineId::Strata, native, &opts.extra_args)?;
        for a in &opts.extra_args {
            let flag = a.split('=').next().unwrap_or("").replace('_', "-");
            if a.contains(types::RUN_DIR)
                || matches!(
                    flag.as_str(),
                    "--host"
                        | "--port"
                        | "--bind"
                        | "--config"
                        | "--draft-model"
                        | "--tokenizer"
                        | "--mmproj"
                        | "--vision-shard"
                        | "--engram"
                        | "--dspark"
                )
            {
                return Err(format!("Use a structured Strata input for {a}"));
            }
        }
        let mut bundle = match &self.source {
            Source::Qwen4 { approved } => {
                if self.package.package != Package::Shape(super::Q4LITE_SHAPE.into())
                    && (native || self.package.package != Package::Engine)
                {
                    return Err("Qwen4 preparation cannot be used for this package".into());
                }
                cache::cached(&adapter, &b, &path, opts, approved)?
            }
            Source::Direct {
                tokenizer, arch, ..
            } => {
                if opts.ple_gguf.is_some() || matches!(opts.mmproj, Some(MmprojChoice::File(_))) {
                    return Err("This direct route has no PLE or projector argument".into());
                }
                if self.package.package == Package::Shape(super::Q4LITE_SHAPE.into()) {
                    return Err("Use the approved Qwen4 preparation for q4_lite".into());
                }
                inside(lib.root(), tokenizer)?;
                if arch.trim().is_empty() || !tokenizer.join("vocab.json").is_file() {
                    return Err("Direct Control requires an architecture and an existing tokenizer/vocab.json".into());
                }
                let (model, format) = if native {
                    (
                        ModelFiles {
                            name: inst.model.name.clone(),
                            shards: vec![path.clone()],
                            companions: vec![],
                            total_bytes: path.metadata().map_err(detail)?.len(),
                            facts: Default::default(),
                        },
                        ModelFormat::StrataPack,
                    )
                } else if path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("gguf"))
                {
                    (
                        ModelFiles::from_gguf(&path).map_err(detail)?,
                        ModelFormat::Gguf,
                    )
                } else {
                    return Err("Strata requires a native pack or GGUF".into());
                };
                let mut model = model;
                if model.first() != path {
                    return Err("Select the first model shard".into());
                }
                for entry in std::fs::read_dir(tokenizer).map_err(detail)? {
                    let file = entry.map_err(detail)?.path();
                    if file.is_file() {
                        inside(tokenizer, &file)?;
                        model.companions.push(file);
                    }
                }
                model.companions.sort();
                Bundle {
                    model,
                    format,
                    artifacts: Files::from([("tokenizer".into(), tokenizer.clone())]),
                    outputs: Files::new(),
                    conversion: None,
                    warnings: vec![
                        "Direct Strata compatibility is unverified. The selected engine will decide."
                            .into(),
                    ],
                }
            }
        };
        let preset = adapter
            .presets()
            .into_iter()
            .find(|p| p.id == inst.launch.preset)
            .unwrap_or_else(|| Preset {
                id: inst.launch.preset,
                label: inst.launch.preset.as_str().into(),
                summary: String::new(),
            });
        let gpu = super::device_plan(
            &b,
            opts,
            &self.hw,
            native && bundle.conversion.is_some(),
            false,
        );
        bundle.warnings.extend(gpu.notes.clone());
        if super::build_control_version(&b).is_none() {
            bundle.warnings.push(
                "The installed Control has no version record. Compatibility is unverified.".into(),
            );
        }
        let model = &bundle.model;
        let vision_path = bundle
            .artifacts
            .get(control::VISION_PACK)
            .or_else(|| bundle.artifacts.get(control::VISION_PROJECTOR))
            .cloned();
        let ple_path = bundle.artifacts.get("ple").cloned();
        let mut files = bundle.outputs;
        let package_root = registered::package_root(&b)?;
        let import = registered::Import::open(lib, &inst.model.library_id, &mut files)?;
        let draft_import = match active_draft_id {
            Some(id)
                if opts
                    .draft_model
                    .as_ref()
                    .is_some_and(|p| !p.starts_with(lib.root()))
                    && crate::manage::model_folder(lib, id).0
                        != crate::manage::model_folder(lib, &inst.model.library_id).0 =>
            {
                registered::Import::open_draft(lib, id, &mut files)?
            }
            _ => None,
        };
        let hub = registered::hub_files(lib, inst, &path, &mut files)?;
        if let Some(auto) = bundle.artifacts.get("strata/auto-vision") {
            if vision_path.as_ref() != Some(auto) {
                files.insert("auto-candidate".into(), auto.clone());
            }
        }
        for (key, path) in [
            ("engine", b.server_exe.clone()),
            ("record", b.root.join("engine.json")),
            ("control", py.server_py()),
            ("python", py.python.clone()),
        ] {
            files.insert(key.into(), path);
        }
        for (role, path) in [
            ("control-bundle", py.control_dir.join("BUNDLE.json")),
            ("control-release", py.control_dir.join("docs/data/release.json")),
            ("build-identity", b.root.join(crate::update::other::IDENTITY_FILE)),
        ] {
            if path.is_file() {
                files.insert(role.into(), path);
            }
        }
        if let Some(path) = b.components.get("release_json").filter(|p| p.is_file()) {
            files.insert("release".into(), path.clone());
        }
        let install_manifest = b.root.join(crate::build_manifest::MANIFEST_FILE);
        if install_manifest.is_file() {
            files.insert("install-manifest".into(), install_manifest);
        }
        if let Some(path) = super::components::manifest_of(&b) {
            files.insert("manifest".into(), path);
        }
        if bundle.format == ModelFormat::Gguf && bundle.conversion.is_some() {
            let exe = super::gguf_exe_of(&b);
            inside(&package_root, &exe)?;
            files.insert("gguf-exe".into(), exe);
        }
        if let Some(reader) = bundle.artifacts.get(control::VISION_READER) {
            inside(&package_root, reader)?;
            files.insert("vision-reader".into(), reader.clone());
        }
        let paths: Vec<_> = model
            .shards
            .iter()
            .chain(&model.companions)
            .chain(vision_path.iter())
            .chain(ple_path.iter())
            .chain(opts.draft_model.iter())
            .chain(files.values())
            .cloned()
            .collect();
        for path in &paths {
            plain_file(path)?;
        }
        let locks = crate::mtp::lock_paths(&paths).map_err(detail)?;
        if crate::engine_build::installed_from(&b.root).as_ref() != Some(&b) {
            return Err("Strata build changed while acquiring locks".into());
        }
        if let Some(why) = crate::mtp::start_refusal_for(&paths) {
            return Err(why);
        }
        let mut proof = ContentProof::new();
        let mut watched = BTreeMap::new();
        let mut external = BTreeMap::new();
        let mut draft_external = BTreeMap::new();
        let mut stamp = |p: &PathBuf| -> Result<FileStamp> {
            let s = if p.starts_with(lib.root()) {
                let models = lib.root().join("models");
                let root = if p.starts_with(&models) { models.as_path() } else { lib.root() };
                proof.capture(&inside(root, p)?, p)?
            } else if opts.draft_model.as_ref() == Some(p) && draft_import.is_some() {
                let registered = draft_import.as_ref().expect("checked drafted import");
                let s = registered.stamp(p, &mut proof)?;
                draft_external.insert(p.clone(), s.path.clone());
                s
            } else {
                let registered = import.as_ref().ok_or("Unregistered external Strata input")?;
                let s = registered.stamp(p, &mut proof)?;
                external.insert(p.clone(), s.path.clone());
                s
            };
            if p == &path && s.path != inst.model.library_id {
                return Err("The selected Strata library entry changed".into());
            }
            watched.insert(p.clone(), s.clone());
            Ok(s)
        };
        let shards: Vec<_> = model.shards.iter().map(&mut stamp).collect::<Result<_>>()?;
        let companions: Vec<_> = model
            .companions
            .iter()
            .map(&mut stamp)
            .collect::<Result<_>>()?;
        let draft = opts
            .draft_model
            .iter()
            .map(&mut stamp)
            .collect::<Result<Vec<_>>>()?;
        if let Some(id) = active_draft_id {
            // A cache hit cannot prove that the selected drafter still matches
            // the host's review. Use the full hash captured under the locks.
            let changed = "The locked Strata drafter binding changed. Review again.";
            let ([bound], [actual]) = (inst.launch.draft_files.as_slice(), draft.as_slice()) else {
                return Err(changed.into());
            };
            let selected = crate::modelmeta::resolve_draft_file(lib, id)?;
            let recorded = Path::new(&bound.path);
            let same_path = selected == recorded
                || selected
                    .canonicalize()
                    .ok()
                    .zip(recorded.canonicalize().ok())
                    .is_some_and(|(a, b)| a == b);
            if !same_path
                || opts.draft_model.as_ref() != Some(&selected)
                || actual.path != id
                || actual.size_bytes != bound.size_bytes
                || actual.sha256 != bound.sha256
            {
                return Err(changed.into());
            }
        }
        let vision = match (&opts.mmproj, vision_path.as_ref()) {
            (None, p) => Vision::Auto(p.map(&mut stamp).transpose()?),
            (Some(MmprojChoice::Off), None) => Vision::Off,
            (Some(MmprojChoice::File(want)), Some(p)) if want == p => Vision::File(stamp(p)?),
            _ => return Err("The explicit vision choice was not preserved".into()),
        };
        let ple = match (&opts.ple_gguf, ple_path.as_ref()) {
            (None, p) => Ple::Auto(p.map(&mut stamp).transpose()?),
            (Some(want), Some(p)) if want == p => Ple::File(stamp(p)?),
            _ => return Err("The explicit PLE choice was not preserved".into()),
        };
        let mut stamps = BTreeMap::new();
        for (role, p) in files {
            let f = if let Some(expected) = hub.get(&p) {
                let actual = match watched.get(&p) {
                    Some(s) => s.clone(),
                    None => proof.capture(&expected.path, &p)?,
                };
                if &actual != expected {
                    return Err("Strata file differs from the native Hub manifest".into());
                }
                actual
            } else {
                proof.capture(&format!("strata/{role}"), &p)?
            };
            watched.insert(p.clone(), f.clone());
            bundle.artifacts.insert(format!("strata/{role}"), p);
            stamps.insert(format!("strata/{role}"), f);
        }
        if let Some(source) = &import {
            source.recheck(&external)?;
        }
        if let Some(source) = &draft_import {
            source.recheck(&draft_external)?;
        }
        if !hub.is_empty() && registered::hub_files(lib, inst, &path, &mut Files::new())? != hub {
            return Err("Strata Hub inventory changed during preparation".into());
        }
        let mut file_ids = Vec::with_capacity(paths.len());
        for p in &paths {
            let id = plinth_runtime::filelock::identity_of(p).map_err(detail)?;
            file_ids.push(id.token());
            if !locks.iter().any(|l| l.identity() == id) {
                return Err("A Strata file changed during preparation".into());
            }
        }
        let inputs = match &self.source {
            Source::Qwen4 { approved } => {
                let now = qwen4::identity_now_with_ple(lib, model, opts.ple_gguf.as_deref())
                    .map_err(detail)?;
                if !approved.same_inputs(&now) {
                    return Err("The approved Strata inputs changed".into());
                }
                for p in model.shards.iter().chain(ple_path.iter()) {
                    if crate::model_digest::known(lib, p).as_ref() != Some(&watched[p].sha256) {
                        return Err("The approved Strata content changed".into());
                    }
                }
                now
            }
            Source::Direct { .. } => InputIdentity {
                id: digest((&shards, &companions, &draft))?,
                hashed: true,
            },
        };
        let spec = engine::template(
            &adapter,
            &self.source,
            &b,
            &py,
            model,
            opts,
            &bundle.artifacts,
            &preset,
            &gpu,
            &self.hw,
        )?;
        let fingerprint = digest((
            &self.package,
            lib.root(),
            &bundle.conversion,
            &spec.files,
            &spec.env,
            &stamps,
            &file_ids,
        ))?;
        let artifacts = if bundle.conversion.is_some() || !hub.is_empty() {
            Artifacts::Derived {
                fingerprint: fingerprint.clone(),
                files: stamps,
            }
        } else {
            Artifacts::Direct
        };
        let mut inputs = inputs;
        if bundle.conversion.is_none() {
            inputs.id = digest((&inputs.id, &fingerprint))?;
        }
        let identity = LaunchIdentity {
            build: resolved,
            effective: EffectiveLaunch::from_options(self.profile, preset.id, opts),
            vision_override: self.vision_override,
            vision,
            ple_override: self.ple_override,
            ple,
            shards,
            tokenizer: if native || bundle.conversion.is_none() {
                companions.clone()
            } else {
                vec![]
            },
            companions,
            draft,
            artifacts,
        };
        Definition::record(inst.clone(), identity.clone(), &inputs, &inputs)?;
        let prepared = pec::Prepared {
            build: pec::EngineBuild::of(&b),
            model: pec::ModelRef::of_model_files(model, bundle.format),
            options: self.options,
            artifacts: bundle.artifacts,
            fingerprint,
        };
        let engine = engine::Frozen::new(
            &b,
            &prepared,
            &preset,
            &self.hw,
            gpu,
            spec,
            watched,
            import,
            external,
            draft_import,
            draft_external,
            bundle.conversion.is_some(),
            proof.clone(),
        )?;
        let launch = InstanceLaunch {
            engine: Arc::new(engine),
            prepared,
            preset,
            hw: self.hw,
            locks,
            ready_timeout: None,
            poll_interval: None,
            content: Some(proof),
        };
        Ok(Plan {
            launch,
            library_root: lib.root().to_path_buf(),
            identity,
            inputs,
            warnings: bundle.warnings,
            conversion: bundle.conversion,
            instance: self.instance,
        })
    }
}
