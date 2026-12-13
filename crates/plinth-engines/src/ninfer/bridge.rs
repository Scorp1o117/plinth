//! The `plinth.engine/v1` bridge for NInfer (`ninfer-serve-120a.exe`), bridged over the local
//! [`NInferAdapter`](super::NInferAdapter).
//!
//! This mirrors the llama.cpp and PolyStrata bridges: the adapter builds the exact command line
//! (`NInferAdapter::launch_spec`), so this module only reshapes the adapter's answers into the
//! contract's [`Engine`]:
//!
//! * `launch` takes the adapter's passive preview (no program runs) and returns it on the
//!   caller's port;
//! * `health` is one GET of `/v1/models`, which NInfer answers 200 once the pack is loaded;
//! * `stop` is `None`: NInfer has no graceful stop request, Plinth kills the process tree.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use crate::adapter::EngineAdapter;
use crate::contract::{
    core_version, Capabilities, ContractResult, ContractVersion, DeviceSet, Engine, EngineBuild,
    EngineKey, EngineManifest, ExtraArgs, FormatSupport, Fut, Health, LaunchSpec, ManifestTrust,
    ModelFormat, Prepared, RunOn, SCHEMA,
};
use crate::hardware::HardwareFacts;
use crate::types::{BuildRef, EngineId, InstallMode, InstalledBuild, ModelFiles, Preset};

/// A [`contract::Engine`](crate::contract::Engine) for NInfer, bridged over the local adapter.
pub struct NInferEngine {
    adapter: Arc<dyn EngineAdapter>,
    manifest: EngineManifest,
}

impl NInferEngine {
    pub fn from_shared(adapter: Arc<dyn EngineAdapter>, manifest: EngineManifest) -> Self {
        Self { adapter, manifest }
    }

    /// The bridge for an installed NInfer build: the manifest is the built-in description of that
    /// folder, and the adapter is the one the factory hands over.
    pub fn for_build_shared(adapter: Arc<dyn EngineAdapter>, build: &InstalledBuild) -> Self {
        Self::from_shared(adapter, manifest_for(build))
    }

    /// Turn the contract's port-free prepared value into the adapter's prepared value with `port`
    /// as the only port. No GGUF header is read: a `.ninfer` pack is opaque to Plinth.
    fn types_prepared(&self, prepared: &Prepared, port: u16) -> crate::types::Prepared {
        let model = ModelFiles {
            name: prepared.model.name.clone(),
            shards: prepared.model.files.clone(),
            total_bytes: prepared.model.total_bytes,
            facts: crate::gguf::GgufFacts::default(),
            companions: prepared.model.companions.clone(),
        };
        let build = self.types_build(prepared);
        crate::types::Prepared {
            engine: EngineId::Ninfer,
            model,
            options: prepared.options.clone(),
            build,
            port,
            fingerprint: prepared.fingerprint.clone(),
            artifacts: prepared.artifacts.clone(),
        }
    }

    fn types_build(&self, prepared: &Prepared) -> InstalledBuild {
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
                engine: EngineId::Ninfer,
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

impl Engine for NInferEngine {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    fn capabilities(&self, _build: &EngineBuild, hw: &HardwareFacts) -> Capabilities {
        let support = self.adapter.probe_support(hw);
        let can_run_on = if support.level == crate::types::SupportLevel::Unsupported {
            RunOn::No { reason: support.reasons.join(" ") }
        } else {
            RunOn::Yes
        };
        Capabilities {
            side_inputs: crate::adapter::SideInputs::NONE,
            extra_args: ExtraArgs::Accepted,
            // The contract speaks in formats; a `.ninfer` pack travels as the generic model file.
            model_formats: FormatSupport::Known { formats: vec![ModelFormat::Gguf] },
            can_run_on,
        }
    }

    fn device_set(&self, prepared: &Prepared, _hw: &HardwareFacts) -> DeviceSet {
        DeviceSet::unknown(
            prepared.options.tuning.devices.clone().unwrap_or(crate::hardware::Devices::Auto),
            "NInfer picks its GPU at start; this bridge runs nothing here".to_string(),
        )
    }

    fn device_set_readonly(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        self.device_set(prepared, hw)
    }

    fn launch(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        let types_prepared = self.types_prepared(prepared, port);
        let preview = self.adapter.launch_spec_preview(&types_prepared, preset, hw);
        let spec = preview.spec;
        Ok(LaunchSpec {
            engine_id: EngineKey::from(EngineId::Ninfer),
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
                .timeout(std::time::Duration::from_secs(2))
                .no_proxy()
                .build()
            {
                Ok(client) => client,
                Err(e) => {
                    return Health::refused(
                        path,
                        crate::contract::EngineError::new(format!("the readiness client could not be built: {e}")),
                    )
                }
            };
            match client.get(&url).send().await {
                Ok(response) if response.status().is_success() => Health::ready(path),
                // Still loading the pack: ask again.
                Ok(response) if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE => Health::loading(path),
                Ok(response) => {
                    let status = response.status();
                    let message = format!("NInfer answered HTTP {status} on {path}");
                    Health::refused(path, crate::contract::EngineError::new(message))
                }
                Err(_) => Health::loading(path),
            }
        })
    }

    fn stop(&self, _spec: &LaunchSpec) -> Option<crate::contract::StopPlan> {
        None
    }
}

/// The built-in manifest of one NInfer build folder.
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
        engine_id: EngineKey::from(EngineId::Ninfer),
        version: if build.build.version.trim().is_empty() { "external".into() } else { build.build.version.clone() },
        backend: build.build.backend,
        build_dir: build.root.clone(),
        executable,
        health_path: "/v1/models".into(),
        accepts_extra_args: false,
        toolchain: String::new(),
        arch: std::env::consts::ARCH.into(),
        trust: ManifestTrust::BuiltIn,
    }
}
