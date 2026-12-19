//! The `plinth.engine/v1` bridge for PolyStrata (`strata-poly.exe`), bridged over the existing
//! [`PolyStrataAdapter`].
//!
//! This mirrors the llama.cpp bridge (`llama_cpp::bridge`): the adapter already builds the exact
//! command line (through its Strata control server, `control_spec`), so this module only reshapes
//! the adapter's answers into the contract's [`Engine`]:
//!
//! * `launch` takes the adapter's passive preview command line (`launch_spec_preview`, which runs
//!   no program) and returns it on the **caller's** port;
//! * `health` is one GET of the manifest's readiness path (`/health`, the control server's own);
//! * `stop` is `None`: the pinned `strata-poly` has no graceful stop request, Plinth kills the
//!   process tree.
//!
//! The bridge owns no process, port or "current instance"; two values for the same build may exist
//! in one process.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use crate::adapter::{EngineAdapter, SideInputs};
use crate::contract::{
    core_version, BlockCode, Capabilities, ContractError, ContractResult, ContractVersion,
    DeviceSet, Engine, EngineBuild, EngineError, EngineKey, EngineManifest, ExtraArgs,
    FormatSupport, Fut, Health, LaunchSpec, ManifestTrust, ModelFormat, Prepared, RunOn, SCHEMA,
};
use crate::hardware::HardwareFacts;
use crate::types::{
    BuildRef, EngineId, InstallMode, InstalledBuild, ModelFiles, Preset,
};

/// A [`contract::Engine`](crate::contract::Engine) for PolyStrata, bridged over the existing
/// [`PolyStrataAdapter`].
pub struct PolystrataEngine {
    adapter: Arc<dyn EngineAdapter>,
    manifest: EngineManifest,
}

impl PolystrataEngine {
    pub fn from_shared(adapter: Arc<dyn EngineAdapter>, manifest: EngineManifest) -> Self {
        Self { adapter, manifest }
    }

    /// The bridge for an installed PolyStrata build: the manifest is the built-in description of
    /// that folder, and the adapter is the existing one a factory hands over.
    pub fn for_build_shared(adapter: Arc<dyn EngineAdapter>, build: &InstalledBuild) -> Self {
        Self::from_shared(adapter, manifest_for(build))
    }

    /// Turn the port-free prepared value into the existing adapter's prepared value, with `port` as
    /// the **only** port. The model header is read here (a file read, no program).
    fn types_prepared(
        &self,
        prepared: &Prepared,
        port: u16,
    ) -> ContractResult<crate::types::Prepared> {
        if prepared.model.format != ModelFormat::Gguf {
            return Err(ContractError::blocked(
                BlockCode::IncompatibleFormat,
                format!(
                    "PolyStrata reads GGUF, and this model is a {}; nothing was started.",
                    prepared.model.format.label()
                ),
            ));
        }
        let first = prepared.model.first().ok_or_else(|| {
            ContractError::blocked(
                BlockCode::RequiredFileMissing,
                "the prepared PolyStrata model names no file; nothing was started.",
            )
        })?;
        if !first.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the prepared PolyStrata model is missing ({}); nothing was started.",
                    first.display()
                ),
            ));
        }
        if !prepared.build.build_dir.is_dir() {
            return Err(ContractError::blocked(
                BlockCode::NoMatchingBuild,
                format!(
                    "the PolyStrata build folder is gone ({}); nothing was started.",
                    prepared.build.build_dir.display()
                ),
            ));
        }
        if !prepared.build.executable.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the PolyStrata program is missing ({}); nothing was started.",
                    prepared.build.executable.display()
                ),
            ));
        }
        let facts = crate::gguf::read_facts(first).map_err(|e| {
            ContractError::blocked(
                BlockCode::IncompatibleFormat,
                format!(
                    "PolyStrata cannot read the model header ({}): {e}; nothing was started.",
                    first.display()
                ),
            )
        })?;
        let model = ModelFiles {
            name: prepared.model.name.clone(),
            shards: prepared.model.files.clone(),
            total_bytes: prepared.model.total_bytes,
            facts,
            companions: prepared.model.companions.clone(),
        };
        let build = self.types_build(prepared);
        Ok(crate::types::Prepared {
            engine: EngineId::Polystrata,
            model,
            options: prepared.options.clone(),
            build,
            port,
            fingerprint: prepared.fingerprint.clone(),
            artifacts: prepared.artifacts.clone(),
        })
    }

    /// The existing build value. `bin_dir` is the program's folder (a referenced/build folder layout).
    fn types_build(&self, prepared: &Prepared) -> InstalledBuild {
        // The contract's build keeps only the folder, executable and version; the components the
        // control server needs (the Python interpreter and the `terminal` control tree) live in the
        // build's `engine.json`. Read them back from there so a start can find them, instead of
        // dropping them on the floor.
        if let Some(b) = crate::engine_build::installed_from(&prepared.build.build_dir) {
            return b;
        }
        let bin_dir = prepared
            .build
            .executable
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| prepared.build.build_dir.clone());
        InstalledBuild {
            build: BuildRef {
                engine: EngineId::Polystrata,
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
}

impl Engine for PolystrataEngine {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    fn capabilities(&self, _build: &EngineBuild, hw: &HardwareFacts) -> Capabilities {
        let support = self.adapter.probe_support(hw);
        let can_run_on = if support.level == crate::types::SupportLevel::Unsupported {
            RunOn::No {
                reason: if support.reasons.is_empty() {
                    "no official PolyStrata package matches this PC.".into()
                } else {
                    support.reasons.join(" ")
                },
            }
        } else {
            RunOn::Yes
        };
        Capabilities {
            side_inputs: SideInputs::for_engine(EngineId::Polystrata),
            extra_args: ExtraArgs::Accepted,
            model_formats: FormatSupport::Known {
                formats: vec![ModelFormat::Gguf],
            },
            can_run_on,
        }
    }

    fn device_set(&self, prepared: &Prepared, _hw: &HardwareFacts) -> DeviceSet {
        // Diagnostics only (never a gate). The cards are decided by the adapter's own plan when the
        // command line is built; this bridge runs no program here, so it answers an honest unknown.
        DeviceSet::unknown(
            prepared
                .options
                .tuning
                .devices
                .clone()
                .unwrap_or(crate::hardware::Devices::Auto),
            "PolyStrata's cards are decided by its own plan at start; this bridge runs nothing here".to_string(),
        )
    }

    fn device_set_readonly(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        // Deliberately does not fall back to `device_set`: a preview must run nothing.
        self.device_set(prepared, hw)
    }

    fn launch(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        let types_prepared = self.types_prepared(prepared, port)?;
        // The preview path is the passive one: it reads the hardware alone and runs nothing.
        let preview = self.adapter.launch_spec_preview(&types_prepared, preset, hw);
        let spec = preview.spec;
        Ok(LaunchSpec {
            engine_id: EngineKey::from(EngineId::Polystrata),
            executable: spec.command,
            args: spec.args,
            env: spec.env,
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
                    )
                }
            };
            match client.get(&url).send().await {
                Ok(response) if response.status().is_success() => Health::ready(path),
                // The control server answers 503 while the model loads; that is "ask again", not a
                // refusal with the engine's own text.
                Ok(response) if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE => {
                    Health::loading(path)
                }
                Ok(response) => {
                    let status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    let body = body.trim();
                    let message = if body.is_empty() {
                        format!("PolyStrata answered HTTP {status} on {path}")
                    } else {
                        format!("PolyStrata answered HTTP {status} on {path}: {body}")
                    };
                    Health::refused(path, EngineError::new(message).log(spec.cwd.clone()))
                }
                // Nothing is listening yet: the process is still starting.
                Err(_) => Health::loading(path),
            }
        })
    }

    fn stop(&self, _spec: &LaunchSpec) -> Option<crate::contract::StopPlan> {
        // The pinned strata-poly builds have no graceful stop request; Plinth kills the job tree.
        None
    }
}

/// The built-in manifest of one PolyStrata build folder. Built from the build record, never from a
/// file: the `trust` value is [`ManifestTrust::BuiltIn`] because the loader compiled this in.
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
        engine_id: EngineKey::from(EngineId::Polystrata),
        version: if build.build.version.trim().is_empty() {
            "external".into()
        } else {
            build.build.version.clone()
        },
        backend: build.build.backend,
        build_dir: build.root.clone(),
        executable,
        health_path: "/health".into(),
        accepts_extra_args: true,
        toolchain: String::new(),
        arch: std::env::consts::ARCH.into(),
        trust: ManifestTrust::BuiltIn,
    }
}
