//! The `plinth.engine/v1` reference bridge for llama.cpp (Nexus phase 2a).
//!
//! This is **additional** to [`super::LlamaCppAdapter`]: the 0.1.x adapter keeps serving the current
//! supervisor, and nothing in this module is called by it. The bridge reuses the adapter's argument
//! building, device decision and support text, and only changes the shape of the answers:
//!
//! * a [`contract::Prepared`](crate::contract::Prepared) carries no port, so `launch(.., port)` fills a
//!   private `types::Prepared` with the caller's port before asking the existing preview path;
//! * `launch` runs nothing. It uses `launch_spec_preview`, which reads only what a previous
//!   `device_set` wrote down; `device_set` is the one place a build program (its `--help` and
//!   `--list-devices`) may run, through the [`ProbeRunner`](crate::contract::ProbeRunner) Plinth
//!   supplies;
//! * the adapter's own `llama-server --help`/`--list-devices` answers are parsed by the existing
//!   `multigpu`/`devices` code and written with the existing answer helpers, so the preview that
//!   `launch` uses names the same `--device CUDA<n>` a real start would;
//! * `health` is one GET of the manifest's readiness path; `stop` is `None` (llama-server has no
//!   graceful request in the pinned builds).
//!
//! The bridge owns no process, no port and no "current instance". Two values for the same build can
//! exist in one process; the only shared state is the existing per-executable probe cache.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crate::adapter::{EngineAdapter, SideInputs};
use crate::contract::{
    core_version, BlockCode, Capabilities, ContractError, ContractResult, ContractVersion,
    DeviceSet, Engine, EngineBuild, EngineError, EngineKey, EngineManifest, ExtraArgs,
    FormatSupport, Fut, Health, LaunchSpec, ManifestTrust, ModelFormat, ModelRef, Prepared,
    ProbeRequest, ProbeResult, ProbeRunner, RunOn, SCHEMA,
};
use crate::gpuplan::GpuPlan;
use crate::hardware::{Devices, HardwareFacts};
use crate::types::{
    Backend, BuildRef, EngineId, InstallMode, InstalledBuild, LaunchOptions, ModelFiles, Preset,
};

use super::LlamaCppAdapter;

/// How long the bridge gives one build probe. `--help`/`--list-devices` are a fraction of a second
/// to a few seconds; a build that has not answered by then is an unknown, never a refusal.
const PROBE_TIMEOUT: Duration = Duration::from_secs(30);

/// The adapter a bridge reads through. `Owned` is the bridge's own value (a test, or a value built for
/// one launch); `Shared` is the one a caller already holds, the way a registry's launcher gets its
/// adapter from a factory and cannot take it out of its `Arc` again.
enum Delegate {
    Owned(Box<LlamaCppAdapter>),
    Shared(Arc<dyn EngineAdapter>),
}

impl Delegate {
    fn as_adapter(&self) -> &dyn EngineAdapter {
        match self {
            Delegate::Owned(a) => &**a,
            Delegate::Shared(a) => a.as_ref(),
        }
    }
}

/// A `contract::Engine` for llama.cpp, bridged over an existing [`LlamaCppAdapter`].
pub struct LlamaCppEngine {
    adapter: Delegate,
    manifest: EngineManifest,
    /// The registry's runner; `None` means this value can answer read-only questions only. A bridge
    /// built without one never runs a build program from `device_set`.
    probe: Option<Arc<dyn ProbeRunner>>,
}

impl LlamaCppEngine {
    pub fn new(
        adapter: LlamaCppAdapter,
        manifest: EngineManifest,
        probe: Option<Arc<dyn ProbeRunner>>,
    ) -> Self {
        Self {
            adapter: Delegate::Owned(Box::new(adapter)),
            manifest,
            probe,
        }
    }

    /// The same bridge over an adapter somebody else holds (a factory's answer).
    pub fn from_shared(
        adapter: Arc<dyn EngineAdapter>,
        manifest: EngineManifest,
        probe: Option<Arc<dyn ProbeRunner>>,
    ) -> Self {
        Self {
            adapter: Delegate::Shared(adapter),
            manifest,
            probe,
        }
    }

    /// The bridge for an installed llama.cpp build: the manifest is the built-in description of that
    /// folder, and the adapter is the existing one. `probe` is the registry's runner.
    pub fn for_build(
        adapter: LlamaCppAdapter,
        build: &InstalledBuild,
        probe: Option<Arc<dyn ProbeRunner>>,
    ) -> Self {
        Self::new(adapter, manifest_for(build), probe)
    }

    /// [`for_build`](Self::for_build) over an adapter somebody else holds.
    pub fn for_build_shared(
        adapter: Arc<dyn EngineAdapter>,
        build: &InstalledBuild,
        probe: Option<Arc<dyn ProbeRunner>>,
    ) -> Self {
        Self::from_shared(adapter, manifest_for(build), probe)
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
                    "llama.cpp reads GGUF, and this model is a {}; nothing was started.",
                    prepared.model.format.label()
                ),
            ));
        }
        let first = prepared.model.first().ok_or_else(|| {
            ContractError::blocked(
                BlockCode::RequiredFileMissing,
                "the prepared llama.cpp model names no file; nothing was started.",
            )
        })?;
        if !first.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the prepared llama.cpp model is missing ({}); nothing was started.",
                    first.display()
                ),
            ));
        }
        if !prepared.build.build_dir.is_dir() {
            return Err(ContractError::blocked(
                BlockCode::NoMatchingBuild,
                format!(
                    "the llama.cpp build folder is gone ({}); nothing was started.",
                    prepared.build.build_dir.display()
                ),
            ));
        }
        if !prepared.build.executable.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the llama.cpp program is missing ({}); nothing was started.",
                    prepared.build.executable.display()
                ),
            ));
        }
        let facts = crate::gguf::read_facts(first).map_err(|e| {
            ContractError::blocked(
                BlockCode::IncompatibleFormat,
                format!(
                    "llama.cpp cannot read the model header ({}): {e}; nothing was started.",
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
            engine: EngineId::LlamaCpp,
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
        let bin_dir = prepared
            .build
            .executable
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| prepared.build.build_dir.clone());
        InstalledBuild {
            build: BuildRef {
                engine: EngineId::LlamaCpp,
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

    /// The plan the passive path can prove.
    ///
    /// A shared adapter (the launcher's, out of a factory) answers no plan here: `plan_with` is the
    /// concrete adapter's own method, and a launch that reaches this bridge through a shared adapter
    /// has already had its plan made; the device set is an honest unknown rather than a guess.
    fn plan(&self, prepared: &Prepared, hw: &HardwareFacts) -> Option<GpuPlan> {
        match &self.adapter {
            Delegate::Owned(a) => {
                let build = self.types_build(prepared);
                Some(a.plan_with(&build, hw, &prepared.options, false))
            }
            Delegate::Shared(_) => None,
        }
    }

    /// The device set, with an unknown where the plan cannot be made.
    fn device_set_of_prepared(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        match self.plan(prepared, hw) {
            Some(plan) => Self::device_set_of(&plan),
            None => DeviceSet::unknown(
                prepared.options.tuning.devices.clone().unwrap_or(Devices::Auto),
                "the cards of a launch prepared outside this bridge are not known here without running the build".to_string(),
            ),
        }
    }

    /// Ask the build's own `--help` and `--list-devices` through `runner`, then write the answers with
    /// the existing helpers. A failed or empty answer is not written: an unknown stays an unknown.
    fn probe_build(&self, prepared: &Prepared, runner: &dyn ProbeRunner) {
        if prepared.build.backend == Backend::Cpu || prepared.options.force_cpu {
            return;
        }
        let dir = &prepared.build.build_dir;
        let exe = &prepared.build.executable;
        if crate::multigpu::known_help_in(dir, exe).is_none() {
            if let Some((text, _)) = self.probe_text(prepared, runner, &["--help"]) {
                let flags = crate::multigpu::parse_help(&text);
                crate::multigpu::remember_help_answer(dir, exe, flags);
            }
        }
        if crate::devices::known_devices_in(dir, exe).is_none() {
            if let Some((text, true)) = self.probe_text(prepared, runner, &["--list-devices"]) {
                let devices = crate::devices::parse_list_devices(&text);
                crate::devices::remember_devices_answer(dir, exe, devices);
            }
        }
    }

    /// One probe, joined streams and whether the build exited successfully. `None` when the runner
    /// could not run it or the answer was empty.
    fn probe_text(
        &self,
        prepared: &Prepared,
        runner: &dyn ProbeRunner,
        args: &[&str],
    ) -> Option<(String, bool)> {
        let mut env = BTreeMap::new();
        if matches!(prepared.build.backend, Backend::Cuda12 | Backend::Cuda13) {
            // The device list a start reads is the one CUDA numbers the way the card probe does.
            env.insert(
                crate::devices::CUDA_ORDER.0.to_string(),
                crate::devices::CUDA_ORDER.1.to_string(),
            );
        }
        let request = ProbeRequest {
            build_dir: prepared.build.build_dir.clone(),
            executable: prepared.build.executable.clone(),
            args: args.iter().map(|a| (*a).to_string()).collect(),
            env,
            cwd: Some(prepared.build.build_dir.clone()),
            timeout: PROBE_TIMEOUT,
        };
        match runner.run(&request) {
            ProbeResult::Output {
                stdout,
                stderr,
                exit_code,
            } => {
                let text = if stderr.trim().is_empty() {
                    stdout
                } else if stdout.trim().is_empty() {
                    stderr
                } else {
                    format!("{stdout}\n{stderr}")
                };
                if text.trim().is_empty() {
                    None
                } else {
                    Some((text, exit_code == Some(0)))
                }
            }
            ProbeResult::TimedOut { .. } | ProbeResult::Failed { .. } => None,
        }
    }

    /// The contract's minimal answer from the adapter's full plan: only the cards that run, or an
    /// unknown with the plan's own sentence. `effective` is empty for a CPU start; a plan that could
    /// not name the cards is `Unknown`, never the requested set.
    fn device_set_of(plan: &GpuPlan) -> DeviceSet {
        let requested = plan.requested.clone();
        match &plan.unknown {
            Some(why) => DeviceSet::unknown(requested, why.clone()),
            None if plan.effective.is_empty() => DeviceSet::cards(requested, Vec::new()),
            None => DeviceSet::cards(requested, plan.effective.indices.clone()),
        }
    }
}

impl Engine for LlamaCppEngine {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    fn capabilities(&self, _build: &EngineBuild, hw: &HardwareFacts) -> Capabilities {
        let support = self.adapter.as_adapter().probe_support(hw);
        let can_run_on = if support.level == crate::types::SupportLevel::Unsupported {
            RunOn::No {
                reason: if support.reasons.is_empty() {
                    "no official llama.cpp package matches this PC.".into()
                } else {
                    support.reasons.join(" ")
                },
            }
        } else {
            RunOn::Yes
        };
        Capabilities {
            side_inputs: SideInputs::for_engine(EngineId::LlamaCpp),
            extra_args: ExtraArgs::Accepted,
            model_formats: FormatSupport::Known {
                formats: vec![ModelFormat::Gguf],
            },
            can_run_on,
        }
    }

    fn device_set(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        if let Some(runner) = &self.probe {
            self.probe_build(prepared, runner.as_ref());
        }
        self.device_set_of_prepared(prepared, hw)
    }

    fn device_set_readonly(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        // Deliberately does not fall back to `device_set`: a preview must run nothing.
        self.device_set_of_prepared(prepared, hw)
    }

    fn launch(
        &self,
        prepared: &Prepared,
        preset: &Preset,
        hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        let types_prepared = self.types_prepared(prepared, port)?;
        // The preview path is the passive one: it reads the answers a `device_set` wrote down and
        // runs nothing. A start built from it is the same child the 0.1.x adapter would start once
        // its probes are known; with no answers yet it passes no `--device` and the engine chooses.
        let preview = self
            .adapter
            .as_adapter()
            .launch_spec_preview(&types_prepared, preset, hw);
        let spec = preview.spec;
        Ok(LaunchSpec {
            engine_id: EngineKey::from(EngineId::LlamaCpp),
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
                // llama-server answers 503 with "Loading model" while it loads; that is the one
                // status that means "ask again", not a refusal with the engine's own text.
                Ok(response) if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE => {
                    Health::loading(path)
                }
                Ok(response) => {
                    let status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    let body = body.trim();
                    let message = if body.is_empty() {
                        format!("llama.cpp answered HTTP {status} on {path}")
                    } else {
                        format!("llama.cpp answered HTTP {status} on {path}: {body}")
                    };
                    Health::refused(path, EngineError::new(message).log(spec.cwd.clone()))
                }
                // Nothing is listening yet: the process is still starting. A process that exited is
                // the registry's observation from its own job, not a readiness verdict.
                Err(_) => Health::loading(path),
            }
        })
    }

    fn stop(&self, _spec: &LaunchSpec) -> Option<crate::contract::StopPlan> {
        // The pinned llama-server builds have no graceful stop request; Plinth kills the job tree.
        None
    }
}

/// The built-in manifest of one llama.cpp build folder. Built from the build record, never from a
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
        engine_id: EngineKey::from(EngineId::LlamaCpp),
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

/// The model a bridge test prepares: the same values `ModelRef::of_model_files` writes for a GGUF
/// opened in place. Public so the ignored real-build test does not duplicate the projection.
pub fn model_ref(model: &ModelFiles) -> ModelRef {
    ModelRef::of_model_files(model, ModelFormat::Gguf)
}

/// The options a bridge test starts with: the person's context, one request at a time, and no card
/// when the build is the CPU one. The adapter's own defaults fill everything else.
pub fn cpu_options() -> LaunchOptions {
    let mut options = LaunchOptions::default();
    options.context = Some(512);
    options.force_cpu = true;
    options.tuning.devices = Some(Devices::Cpu);
    options.tuning.parallel = Some(1);
    options
}
