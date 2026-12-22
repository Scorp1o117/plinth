//! Basalt's opt-in instance launch-plan adapter and PEC v1 bridge.
//!
//! Preparation and launch stay separate. [`BasaltLaunchPlan::prepare_approved`] is for a caller
//! that can supply the exact content identity the person approved: it binds that approval to the
//! selected build, effective options, source files and already converted pack. It never turns a
//! preview or a legacy instance into an approval. [`bind_prepared`] is the smaller legacy-instance
//! step: the ordinary adapter has already checked its own approved inputs, so only the serving
//! Python check remains. Neither function starts a process or repairs an environment.
//!
//! [`BasaltEngine`] only describes the child. The registry writes the generated config, starts the
//! program, performs the declared one-token warm-up and stops the process tree (`stop` is `None`).
//! No conversion, Python installation, device probe or network request is hidden in `launch`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::adapter::{EngineAdapter, Progress, SideInputs};
use crate::contract::{
    BlockCode, Capabilities, ContractError, ContractResult, ContractVersion, DeviceSet, Engine,
    EngineBuild, EngineError, EngineKey, EngineManifest, ExtraArgs, FormatSupport, Fut, Health,
    LaunchSpec, ManifestTrust, ModelFormat, ModelRef, Prepared, RunOn, SCHEMA, Warmup,
    core_version,
};
use crate::hardware::HardwareFacts;
use crate::instances::identity::{
    Artifacts, ContentProof, Definition, EffectiveLaunch, FileStamp, LaunchIdentity, Ple, Vision,
};
use crate::instances::{EngineRef, Instance};
use crate::library::Library;
use crate::types::{
    BuildRef, EngineId, InputIdentity, InstallMode, InstalledBuild, MmprojChoice, ModelFiles,
    PrepPlan, Preset,
};

use super::{check_serve_start, native_pack};

/// A user-approved Basalt preparation and the receipt identity which describes it.
///
/// `definition` is not written by this module. The caller decides when to start it through
/// `PublishedLaunch::start_for`, and when to save the resulting receipt. The prepared value remains
/// port-free so the registry can retry a port without preparing or converting again.
#[derive(Debug)]
pub struct BasaltLaunchPlan {
    pub definition: Definition,
    pub prepared: Prepared,
    /// Full file evidence scoped to this preparation. Never persisted.
    pub content: ContentProof,
}

impl BasaltLaunchPlan {
    /// Carry out a plan whose `approved` identity was explicitly shown to and approved by the user.
    ///
    /// The approval is checked before the Python check and before `adapter.prepare`, so a stale or
    /// preview-only approval cannot cause a conversion or run a dependency check. The ordinary
    /// Basalt adapter checks the same inputs again during preparation; this adapter checks them once
    /// more afterwards. The converted pack is captured by content, not reused by file name or size.
    pub fn prepare_approved(
        library: &Library,
        adapter: &dyn EngineAdapter,
        instance: &Instance,
        plan: &PrepPlan,
        approved: &InputIdentity,
        requested_vision: Option<&MmprojChoice>,
        sink: &dyn Progress,
    ) -> crate::Result<Self> {
        Self::prepare_with_python(
            library,
            adapter,
            instance,
            plan,
            approved,
            requested_vision,
            sink,
            &check_serve_start,
        )
    }

    /// [`prepare_approved`](Self::prepare_approved) with the serving-Python check supplied by the
    /// caller. This keeps the dependency rule testable with a tiny fixture and no interpreter,
    /// package installation or network. Production uses [`check_serve_start`] through the method
    /// above; a test can return its interpreter or the original coded recovery error.
    pub fn prepare_with_python(
        library: &Library,
        adapter: &dyn EngineAdapter,
        instance: &Instance,
        plan: &PrepPlan,
        approved: &InputIdentity,
        requested_vision: Option<&MmprojChoice>,
        sink: &dyn Progress,
        check_python: &dyn Fn(&InstalledBuild) -> crate::Result<Option<PathBuf>>,
    ) -> crate::Result<Self> {
        Self::checked(library, adapter, instance, plan, approved, requested_vision, check_python,
            || adapter.prepare(plan, sink))
    }

    /// An update may reuse a ready pack but never authorizes a new conversion.
    pub fn resume_approved(
        library: &Library, adapter: &dyn EngineAdapter, instance: &Instance,
        plan: &PrepPlan, approved: &InputIdentity,
    ) -> crate::Result<Self> {
        Self::checked(library, adapter, instance, plan, approved, plan.options.mmproj.as_ref(),
            &check_serve_start, || adapter.prepared_readonly(plan))
    }

    #[allow(clippy::too_many_arguments)]
    fn checked(
        library: &Library, adapter: &dyn EngineAdapter, instance: &Instance,
        plan: &PrepPlan, approved: &InputIdentity, requested_vision: Option<&MmprojChoice>,
        check_python: &dyn Fn(&InstalledBuild) -> crate::Result<Option<PathBuf>>,
        prepare: impl FnOnce() -> crate::Result<crate::types::Prepared>,
    ) -> crate::Result<Self> {
        if adapter.id() != EngineId::Basalt
            || plan.engine != EngineId::Basalt
            || instance.engine.id != EngineId::Basalt
        {
            return Err(invalid(
                "the Basalt launch-plan adapter cannot prepare another engine",
            ));
        }
        // Never synthesize approval from the resolved plan. In particular, a schema-1 instance
        // reaching the legacy launcher has no such value to pass to this method.
        crate::qwen4::check_against_approved(approved, plan)?;
        if requested_vision != plan.options.mmproj.as_ref() {
            return Err(changed(
                &plan.model,
                "The vision choice is not the one this plan was approved for. Nothing was converted. Plan again to see what the files are now, and approve that.",
            ));
        }
        // The plan's stored identity is the user's approval; the files as they are now must still
        // have that identity before the Python check or any conversion side effect can run.
        crate::qwen4::check_approved_inputs(library, plan)?;
        let python = check_python(&plan.build)?;
        if let Some(path) = &python {
            check_python_path(path)?;
        }

        let mut prepared = prepare()?;
        crate::qwen4::check_approved_inputs(library, plan)?;
        if prepared.engine != EngineId::Basalt || prepared.build != plan.build {
            return Err(invalid(
                "Basalt preparation changed the selected engine or build",
            ));
        }
        if let Some(path) = python {
            prepared.artifacts.insert("serve_python".into(), path);
        }

        let mut content = ContentProof::new();
        let identity = capture_identity(library, instance, plan, &prepared, requested_vision, &mut content)?;
        let now = plan.input_identity.as_ref().ok_or_else(|| {
            invalid("the approved Basalt plan has no content identity; nothing was launched")
        })?;
        let definition = Definition::record(instance.clone(), identity, approved, now)
            .map_err(|e| invalid(format!("the Basalt approval cannot be recorded: {e}")))?;
        let prepared = contract_prepared(&prepared);
        Ok(Self {
            definition,
            prepared,
            content,
        })
    }

    pub fn identity(&self) -> &LaunchIdentity {
        self.definition
            .identity()
            .expect("an approved Basalt plan always has an identity")
    }
}

/// The legacy-instance preparation tail. `BasaltAdapter::prepare` has already enforced the plan's
/// own approved inputs and reused or made the pack; this adds the read-only serving-Python check
/// and records the interpreter which passed it. It deliberately creates no schema-2 approval.
pub fn bind_prepared(
    mut prepared: crate::types::Prepared,
) -> crate::Result<crate::types::Prepared> {
    if prepared.engine != EngineId::Basalt {
        return Err(invalid(
            "only a Basalt prepared value can be bound by the Basalt bridge",
        ));
    }
    if let Some(python) = check_serve_start(&prepared.build)? {
        check_python_path(&python)?;
        prepared.artifacts.insert("serve_python".into(), python);
    }
    Ok(prepared)
}

fn check_python_path(path: &Path) -> crate::Result<()> {
    if !path.is_absolute() || !path.is_file() {
        return Err(invalid(format!(
            "the checked Basalt Python interpreter is not an absolute file ({}); nothing was started",
            path.display()
        )));
    }
    Ok(())
}

fn invalid(message: impl Into<String>) -> crate::Error {
    crate::Error::Unsupported(message.into())
}

fn changed(model: &ModelFiles, message: impl Into<String>) -> crate::Error {
    let mut params = serde_json::Map::new();
    params.insert("model".into(), model.name.clone().into());
    crate::Error::refused(
        plinth_core::msg::Code::PlanInputChanged,
        message.into(),
        params,
    )
}

/// The model reference used by the contract. A converted launch retains its GGUF source identity;
/// the pack is a separately fingerprinted artifact. A native pack is the direct model itself.
pub fn model_ref(model: &ModelFiles) -> ModelRef {
    ModelRef::of_model_files(
        model,
        if native_pack::is_basalt_pack(model) {
            ModelFormat::BasaltPack
        } else {
            ModelFormat::Gguf
        },
    )
}

fn contract_prepared(prepared: &crate::types::Prepared) -> Prepared {
    Prepared {
        build: EngineBuild::of(&prepared.build),
        model: model_ref(&prepared.model),
        options: prepared.options.clone(),
        artifacts: prepared.artifacts.clone(),
        fingerprint: prepared.fingerprint.clone(),
    }
}

fn capture_identity(
    library: &Library,
    instance: &Instance,
    plan: &PrepPlan,
    prepared: &crate::types::Prepared,
    requested_vision: Option<&MmprojChoice>,
    content: &mut ContentProof,
) -> crate::Result<LaunchIdentity> {
    let mut shards = Vec::with_capacity(prepared.model.shards.len());
    for (index, path) in prepared.model.shards.iter().enumerate() {
        let logical = if index == 0 {
            instance.model.library_id.clone()
        } else {
            model_logical_path(library, path)?
        };
        shards.push(capture(content, &logical, path)?);
    }
    let companions = prepared
        .model
        .companions
        .iter()
        .map(|path| {
            let logical = model_logical_path(library, path)?;
            capture(content, &logical, path)
        })
        .collect::<crate::Result<Vec<_>>>()?;
    let effective_vision = prepared.options.mmproj.as_ref();
    let vision = match requested_vision {
        // A manual choice requests vision from the native pack. Keep the override
        // in the options but never capture the external file as an input.
        Some(MmprojChoice::File(_)) if plan.native_pack.is_some() && effective_vision == requested_vision => {
            Vision::Auto(None)
        }
        None => match effective_vision {
            Some(MmprojChoice::File(path)) => {
                let logical = model_logical_path(library, path)?;
                Vision::Auto(Some(capture(content, &logical, path)?))
            }
            _ => Vision::Auto(None),
        },
        Some(MmprojChoice::Off) => Vision::Off,
        Some(MmprojChoice::File(path)) => {
            if effective_vision != Some(&MmprojChoice::File(path.clone())) {
                return Err(invalid(
                    "the Basalt preparation replaced the explicitly selected vision projector",
                ));
            }
            let logical = model_logical_path(library, path)?;
            Vision::File(capture(content, &logical, path)?)
        }
    };
    let artifacts = if plan.native_pack.is_some() {
        Artifacts::Direct
    } else {
        let pack = prepared.artifacts.get("pack").ok_or_else(|| {
            invalid("the converted Basalt preparation names no pack; nothing was launched")
        })?;
        let logical = artifact_logical_path(library, pack)?;
        Artifacts::Derived {
            fingerprint: prepared.fingerprint.clone(),
            files: BTreeMap::from([("pack".to_string(), capture(content, &logical, pack)?)]),
        }
    };
    Ok(LaunchIdentity {
        build: EngineRef::from_build(&prepared.build, library),
        effective: EffectiveLaunch::from_options(
            instance.launch.profile.clone(),
            instance.launch.preset,
            &prepared.options,
        ),
        vision_override: requested_vision.is_some(),
        vision,
        ple_override: false,
        ple: Ple::Auto(None),
        shards,
        companions,
        tokenizer: Vec::new(),
        draft: Vec::new(),
        artifacts,
    })
}

fn capture(content: &mut ContentProof, logical: &str, path: &Path) -> crate::Result<FileStamp> {
    content.capture(logical, path).map_err(|e| {
        invalid(format!(
            "the approved Basalt input {logical:?} could not be captured: {e}"
        ))
    })
}

fn model_logical_path(library: &Library, path: &Path) -> crate::Result<String> {
    crate::manage::model_id_of_file(library, path).ok_or_else(|| {
        invalid(format!(
            "the Basalt input {} has no library row; its approval cannot name it",
            path.display()
        ))
    })
}

fn artifact_logical_path(library: &Library, path: &Path) -> crate::Result<String> {
    if !path.is_absolute() {
        return Err(invalid(format!(
            "the Basalt artifact path {} is not absolute",
            path.display()
        )));
    }
    let root = library
        .root()
        .canonicalize()
        .map_err(|e| invalid(format!("the Basalt library cannot be resolved: {e}")))?;
    let actual = path.canonicalize().map_err(|e| {
        invalid(format!(
            "the Basalt artifact {} cannot be resolved: {e}",
            path.display()
        ))
    })?;
    let relative = actual.strip_prefix(&root).map_err(|_| {
        invalid(format!(
            "the converted Basalt pack {} is outside the approved library {}",
            path.display(),
            library.root().display()
        ))
    })?;
    relative
        .to_str()
        .map(|s| s.replace('\\', "/"))
        .ok_or_else(|| invalid("the converted Basalt pack path is not valid UTF-8"))
}

/// A PEC v1 value over the existing Basalt adapter. It owns no child, port or current instance.
pub struct BasaltEngine {
    adapter: Arc<dyn EngineAdapter>,
    manifest: EngineManifest,
}

impl BasaltEngine {
    pub fn from_shared(adapter: Arc<dyn EngineAdapter>, manifest: EngineManifest) -> Self {
        Self { adapter, manifest }
    }

    pub fn for_build_shared(adapter: Arc<dyn EngineAdapter>, build: &InstalledBuild) -> Self {
        Self::from_shared(adapter, manifest_for(build))
    }

    fn types_build(prepared: &Prepared) -> InstalledBuild {
        // Keep the recorded install mode and Python/component paths. The contract projection does
        // not carry them, and the real build record is the authority rather than a guessed layout.
        if let Some(build) = crate::engine_build::installed_from(&prepared.build.build_dir) {
            return build;
        }
        let bin_dir = prepared
            .build
            .executable
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| prepared.build.build_dir.clone());
        InstalledBuild {
            build: BuildRef {
                engine: EngineId::Basalt,
                version: prepared.build.version.clone(),
                backend: prepared.build.backend,
            },
            root: prepared.build.build_dir.clone(),
            bin_dir,
            server_exe: prepared.build.executable.clone(),
            mode: InstallMode::Referenced,
            commit: prepared.build.commit.clone(),
            components: BTreeMap::new(),
        }
    }

    fn types_prepared(
        &self,
        prepared: &Prepared,
        port: u16,
    ) -> ContractResult<crate::types::Prepared> {
        if !prepared.options.extra_args.is_empty() {
            return Err(ContractError::blocked(
                BlockCode::InvalidLaunchSpec,
                "Basalt reads a generated config and cannot take extra arguments; nothing was started",
            ));
        }
        if !matches!(
            prepared.model.format,
            ModelFormat::Gguf | ModelFormat::BasaltPack
        ) {
            return Err(ContractError::blocked(
                BlockCode::IncompatibleFormat,
                format!(
                    "Basalt cannot launch a {} through this bridge; nothing was started",
                    prepared.model.format.label()
                ),
            ));
        }
        let source = prepared.model.first().ok_or_else(|| {
            ContractError::blocked(
                BlockCode::RequiredFileMissing,
                "the Basalt launch names no source model; nothing was started",
            )
        })?;
        if !source.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the Basalt source model is missing ({}); nothing was started",
                    source.display()
                ),
            ));
        }
        if !prepared.build.build_dir.is_dir() {
            return Err(ContractError::blocked(
                BlockCode::NoMatchingBuild,
                format!(
                    "the Basalt build folder is gone ({}); nothing was started",
                    prepared.build.build_dir.display()
                ),
            ));
        }
        if !prepared.build.executable.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the Basalt program is missing ({}); nothing was started",
                    prepared.build.executable.display()
                ),
            ));
        }
        let pack = prepared.artifacts.get("pack").ok_or_else(|| {
            ContractError::blocked(
                BlockCode::RequiredFileMissing,
                "the prepared Basalt launch names no converted pack; nothing was started",
            )
        })?;
        if !pack.is_absolute() || !pack.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the prepared Basalt pack is missing ({}); nothing was started",
                    pack.display()
                ),
            ));
        }
        if prepared.model.format == ModelFormat::BasaltPack {
            let same = source.canonicalize().ok().zip(pack.canonicalize().ok());
            if !same.is_some_and(|(source, pack)| source == pack) {
                return Err(ContractError::blocked(
                    BlockCode::InvalidLaunchSpec,
                    "a native Basalt model and its prepared pack name different files; nothing was started",
                ));
            }
        }
        if let Some(python) = prepared.artifacts.get("serve_python") {
            if !python.is_absolute() || !python.is_file() {
                return Err(ContractError::blocked(
                    BlockCode::RequiredFileMissing,
                    format!(
                        "the checked Basalt Python is missing ({}); nothing was started",
                        python.display()
                    ),
                ));
            }
        }
        let model = ModelFiles {
            name: prepared.model.name.clone(),
            shards: prepared.model.files.clone(),
            total_bytes: prepared.model.total_bytes,
            facts: Default::default(),
            companions: prepared.model.companions.clone(),
        };
        Ok(crate::types::Prepared {
            engine: EngineId::Basalt,
            model,
            options: prepared.options.clone(),
            build: Self::types_build(prepared),
            port,
            fingerprint: prepared.fingerprint.clone(),
            artifacts: prepared.artifacts.clone(),
        })
    }
}

impl Engine for BasaltEngine {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    fn capabilities(&self, _build: &EngineBuild, hw: &HardwareFacts) -> Capabilities {
        let support = self.adapter.probe_support(hw);
        let can_run_on = if support.level == crate::types::SupportLevel::Unsupported {
            RunOn::No {
                reason: if support.reasons.is_empty() {
                    "no installed Basalt package matches this PC".into()
                } else {
                    support.reasons.join(" ")
                },
            }
        } else {
            RunOn::Yes
        };
        Capabilities {
            side_inputs: SideInputs::for_engine(EngineId::Basalt),
            extra_args: ExtraArgs::Refused {
                why: "Basalt reads a generated config and has no safe extra-argument channel"
                    .into(),
            },
            // GGUF is the approved source of a converted launch, never the file Basalt opens.
            model_formats: FormatSupport::Known {
                formats: vec![ModelFormat::Gguf, ModelFormat::BasaltPack],
            },
            can_run_on,
        }
    }

    fn device_set(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        let requested = prepared
            .options
            .tuning
            .devices
            .clone()
            .unwrap_or(crate::hardware::Devices::Auto);
        let model = ModelFiles {
            name: prepared.model.name.clone(),
            shards: prepared.model.files.clone(),
            total_bytes: prepared.model.total_bytes,
            facts: Default::default(),
            companions: prepared.model.companions.clone(),
        };
        let plan =
            self.adapter
                .gpu_plan(&Self::types_build(prepared), &model, hw, &prepared.options);
        if let Some(why) = plan.unknown {
            DeviceSet::unknown(requested, why)
        } else {
            DeviceSet::cards(requested, plan.effective.indices)
        }
    }

    fn device_set_readonly(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        // Basalt's device plan is computed from the supplied facts and runs no program.
        self.device_set(prepared, hw)
    }

    fn launch(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        let prepared = self.types_prepared(prepared, port)?;
        // The passive preview is intentional: contract launch must not run `--list-flags`, Python,
        // a converter or any other helper. The serving Python was checked during preparation.
        let spec = self.adapter.launch_spec_preview(&prepared, preset, hw).spec;
        Ok(LaunchSpec {
            engine_id: EngineKey::from(EngineId::Basalt),
            executable: spec.command,
            args: spec.args,
            env: spec.env,
            env_clear: spec.env_clear,
            cwd: spec.cwd,
            endpoint: spec.endpoint,
            files: spec.files,
        })
    }

    fn health<'a>(&'a self, spec: &'a LaunchSpec) -> Fut<'a, Health> {
        Box::pin(async move {
            let path = spec.endpoint.health_path.clone();
            let url = format!("http://127.0.0.1:{}{}", spec.endpoint.port, path);
            let client = match reqwest::Client::builder()
                .timeout(Duration::from_secs(2))
                .no_proxy()
                .build()
            {
                Ok(client) => client,
                Err(e) => {
                    return Health::refused(
                        path,
                        EngineError::new(format!("the readiness client could not be built: {e}"))
                            .log(spec.cwd.clone()),
                    );
                }
            };
            match client.get(&url).send().await {
                Ok(response) if response.status().is_success() => {
                    Health::ready(path).with_warmup(Warmup {
                        path: "/v1/chat/completions".into(),
                        max_tokens: 1,
                    })
                }
                Ok(response) if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE => {
                    Health::loading(path)
                }
                Ok(response) => {
                    let status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    let body = body.trim();
                    let message = if body.is_empty() {
                        format!("Basalt answered HTTP {status} on {path}")
                    } else {
                        format!("Basalt answered HTTP {status} on {path}: {body}")
                    };
                    Health::refused(path, EngineError::new(message).log(spec.cwd.clone()))
                }
                Err(_) => Health::loading(path),
            }
        })
    }

    fn stop(&self, _spec: &LaunchSpec) -> Option<crate::contract::StopPlan> {
        // The pinned Basalt serve interface has no graceful stop request. The registry owns the
        // process tree and kills it; this bridge never signals a child itself.
        None
    }
}

/// The built-in manifest of one Basalt build, derived from the installed record rather than a file
/// which could choose its own trust or program.
pub fn manifest_for(build: &InstalledBuild) -> EngineManifest {
    let executable = build
        .server_exe
        .strip_prefix(&build.root)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| build.server_exe.clone());
    EngineManifest {
        schema: SCHEMA,
        contract: ContractVersion::V1,
        min_core_version: core_version(),
        engine_id: EngineKey::from(EngineId::Basalt),
        version: if build.build.version.trim().is_empty() {
            "external".into()
        } else {
            build.build.version.clone()
        },
        backend: build.build.backend,
        build_dir: build.root.clone(),
        executable,
        health_path: "/health".into(),
        accepts_extra_args: false,
        toolchain: String::new(),
        arch: std::env::consts::ARCH.into(),
        trust: ManifestTrust::BuiltIn,
    }
}
