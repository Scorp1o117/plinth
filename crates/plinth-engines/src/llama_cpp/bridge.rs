//! The `plinth.engine/v1` reference bridge for llama.cpp (Nexus phase 2a).
//!
//! This is **additional** to [`super::LlamaCppAdapter`]: the 0.1.x adapter keeps serving the current
//! supervisor, and nothing in this module is called by it. The bridge reuses the adapter's argument
//! building, device decision and support text, and only changes the shape of the answers:
//!
//! * a [`contract::Prepared`](crate::contract::Prepared) carries no port, so `launch(.., port)` fills a
//!   private `types::Prepared` with the caller's port;
//! * workbench starts run `device_set` before launch and replay the supervisor's planning
//!   rules from those answers, including missing answers. The general bridge uses
//!   `launch_spec_preview`, which reads only what a previous
//!   `device_set` wrote down; `device_set` is the one place a build program (its `--help` and
//!   `--list-devices`) may run, through the [`ProbeRunner`](crate::contract::ProbeRunner) Plinth
//!   supplies. A launch whose definition names its own cards (`launch.devices: "0"`) asks that
//!   answer first — once per build file while the remembered answer has a device of its own backend,
//!   and again at the next start when it has none — so its argv carries the build's own `--device`;
//!   a build that cannot answer still starts, without the flag.
//! * the adapter's own `llama-server --help`/`--list-devices` answers are parsed by the existing
//!   `multigpu`/`devices` code and written with the existing answer helpers, so the preview that
//!   `launch` uses names the same `--device CUDA<n>` a real start would;
//! * `health` is one GET of the manifest's readiness path; `stop` is `None` (llama-server has no
//!   graceful request in the pinned builds).
//!
//! The bridge owns no process, no port and no "current instance". Two values for the same build can
//! exist in one process; the only shared state is the existing per-executable probe cache.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime};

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
    Workbench(Arc<LlamaCppAdapter>),
}

impl Delegate {
    fn as_adapter(&self) -> &dyn EngineAdapter {
        match self {
            Delegate::Owned(a) => &**a,
            Delegate::Shared(a) => a.as_ref(),
            Delegate::Workbench(a) => a.as_ref(),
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

    /// Session starts ask through device_set before launch. Observation must
    /// reconstruct the same active plan without running another probe.
    pub fn for_workbench(
        adapter: Arc<LlamaCppAdapter>,
        build: &InstalledBuild,
        probe: Arc<dyn ProbeRunner>,
    ) -> Self {
        Self { adapter: Delegate::Workbench(adapter), manifest: manifest_for(build), probe: Some(probe) }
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

    /// The trusted folder beside the program: the same `bin_dir` a launch uses.
    fn build_bin_dir(build: &EngineBuild) -> PathBuf {
        build
            .executable
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| build.build_dir.clone())
    }

    /// The existing build value. `bin_dir` is the program's folder (a referenced/build folder layout).
    fn types_build(&self, prepared: &Prepared) -> InstalledBuild {
        let bin_dir = Self::build_bin_dir(&prepared.build);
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
                Some(a.plan_with(&build, hw, &prepared.options, super::ProbeMode::Preview))
            }
            Delegate::Workbench(a) => {
                Some(a.plan_with(&self.types_build(prepared), hw, &prepared.options, super::ProbeMode::Preview))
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
    /// the existing helpers. A failed or empty answer, and a non-zero exit that printed no real help
    /// flags, is not written: an unknown stays an unknown, and a missing library restored later can
    /// be probed again on the next start. A legitimate non-zero `--help` that printed documented
    /// flags is kept, so single-device routes and previews stay consistent.
    ///
    /// A build this process already asked and that answered nothing is not asked again: the probe
    /// timeout is paid once per build file, not once per start, which is the same rule the answer
    /// caches' files apply to a build that does answer. A remembered list with no device for this
    /// build's own backend is asked again at the next start and the new answer replaces it.
    fn probe_build(&self, prepared: &Prepared, runner: &dyn ProbeRunner) {
        if prepared.build.backend == Backend::Cpu || super::gpu_warning::cpu_chosen(&prepared.options) {
            return;
        }
        let dir = &prepared.build.build_dir;
        let exe = &prepared.build.executable;
        if asked_without_answer(exe) {
            return;
        }
        let mut wrote = false;
        let mut failed_exit = false;
        if crate::multigpu::known_help_in(dir, exe).is_none() {
            match self.probe_text(prepared, runner, &["--help"]) {
                Some((text, ok)) => {
                    let flags = crate::multigpu::parse_help(&text);
                    if ok || flags != crate::multigpu::HelpFlags::default() {
                        crate::multigpu::remember_help_answer(dir, exe, flags);
                        wrote = true;
                    } else {
                        failed_exit = true;
                    }
                }
                None => {}
            }
        }
        let needs_devices = match crate::devices::known_devices_in(dir, exe) {
            Some(list) => !crate::devices::list_has_backend_device(&list, prepared.build.backend),
            None => true,
        };
        if needs_devices {
            match self.probe_text(prepared, runner, &["--list-devices"]) {
                Some((text, true)) => {
                    let devices = crate::devices::parse_list_devices(&text);
                    crate::devices::remember_devices_answer(dir, exe, devices);
                    wrote = true;
                }
                Some((_, false)) => failed_exit = true,
                None => {}
            }
        }
        if !wrote
            && !failed_exit
            && crate::multigpu::known_help_in(dir, exe).is_none()
            && crate::devices::known_devices_in(dir, exe).is_none()
        {
            // Nothing at all: this build cannot answer device questions. That fact is kept for this
            // process only (the build file may change), so a later start does not wait out the probe
            // timeout again. A non-zero exit is not remembered, so restoring a missing library and
            // retrying can recover the real device answer.
            remember_asked_without_answer(exe);
        }
    }

    /// The line a start writes when the definition named its cards itself but the argv carries no
    /// `--device`.
    ///
    /// The start still proceeds — an unknown device answer is never an admission refusal, and the cards
    /// are never quietly replaced by `auto`. What it says is which cards were asked for, that this
    /// build could not name them, and the exact argv the child gets, so the engine's own card choice is
    /// visible in the log instead of being a silent fallback.
    fn no_device_line(prepared: &Prepared, command: &Path, args: &[String]) -> String {
        let requested = prepared.options.tuning.devices.clone().unwrap_or(Devices::Auto);
        let one = requested.chosen().is_some_and(|c| c.len() == 1);
        format!(
            "plinth: {} cannot say which of its devices card{} {} {}: its device answer is unknown (it did not answer `--help`/`--list-devices`, or its answer names other devices than Plinth read), so this start passes no `--device` and the engine chooses the cards it sees. The launch still starts with: {} {}",
            prepared.build.executable.display(),
            if one { "" } else { "s" },
            requested,
            if one { "is" } else { "are" },
            command.display(),
            args.join(" "),
        )
    }

    /// Whether the definition names its cards itself (`launch.devices: "0"`, `"0,1"`) rather than asking
    /// for `auto` or the processor. Such a set is never quietly replaced by `auto`: the cards have to be
    /// passed by the numbers this build uses, which only its own device answer can say.
    fn names_cards(prepared: &Prepared) -> bool {
        matches!(prepared.options.tuning.devices.as_ref(), Some(Devices::Cards(_)))
    }

    /// One probe, joined streams and whether the build exited successfully. `None` when the runner
    /// could not run it, or when a successful answer was empty. A non-zero exit is returned even
    /// when it printed nothing (the Windows loader exits non-zero without stderr), so it is not
    /// remembered as a silent build.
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
        if !cfg!(windows) {
            // A Linux CUDA build keeps its bundled runtime beside the server. The probe child uses
            // the same trusted bin_dir and loader rule as the launch, without touching this process.
            let bin_dir = Self::build_bin_dir(&prepared.build);
            let inherited = std::env::var_os("LD_LIBRARY_PATH");
            if let Some(value) = crate::platform::child_loader_path(
                std::slice::from_ref(&bin_dir),
                inherited.as_deref(),
            ) {
                env.insert("LD_LIBRARY_PATH".into(), value);
            }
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
                let ok = exit_code == Some(0);
                if ok && text.trim().is_empty() {
                    None
                } else {
                    Some((text, ok))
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
            if !matches!(self.adapter, Delegate::Workbench(_))
                || !super::launch_cards(prepared.build.backend, hw, &prepared.options).is_empty()
            {
                self.probe_build(prepared, runner.as_ref());
            }
        }
        if let Delegate::Workbench(a) = &self.adapter {
            let plan = a.plan_with(&self.types_build(prepared), hw, &prepared.options, super::ProbeMode::Probed);
            for warning in plan.warnings(hw) {
                eprintln!("plinth: {warning}");
            }
            return Self::device_set_of(&plan);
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
        // A definition that names its cards itself (`launch.devices: "0"`) is only honoured when this
        // build's own device answer is known: llama.cpp takes `--device CUDA<n>` with the numbers its
        // own `--list-devices` prints, and the preview path below runs nothing. So the answer is asked
        // for here, before the spec is built, through the same per-build cache every other probe uses:
        // a second start of the same build reads what the first one wrote and runs nothing.
        let named = Self::names_cards(prepared);
        if named && !matches!(self.adapter, Delegate::Workbench(_)) {
            if let Some(runner) = &self.probe {
                self.probe_build(prepared, runner.as_ref());
            }
        }
        // Workbench replay must distinguish a probe that did not answer from a
        // preview that never asked. Neither path here runs another process.
        let spec = match &self.adapter {
            Delegate::Workbench(a) => a.start_spec(&types_prepared, preset, hw, super::ProbeMode::Probed),
            other => other.as_adapter().launch_spec_preview(&types_prepared, preset, hw).spec,
        };
        // An explicit set that could not be named is never replaced by `auto`, and it is never a reason
        // to refuse: the start proceeds with no `--device`, and the log says so and prints the argv.
        if named && !spec.args.iter().any(|a| a == "--device") {
            eprintln!("{}", Self::no_device_line(prepared, &spec.command, &spec.args));
        }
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

/// The build files this process already asked and that answered nothing, keyed the way the answer
/// caches are keyed (path, size, modification time): a build whose file changed is asked again.
fn asked_without_answer(exe: &Path) -> bool {
    match exe_key(exe) {
        Some(key) => asked().lock().unwrap().contains(&key),
        None => false,
    }
}

fn remember_asked_without_answer(exe: &Path) {
    if let Some(key) = exe_key(exe) {
        asked().lock().unwrap().insert(key);
    }
}

fn asked() -> &'static Mutex<HashSet<(PathBuf, u64, Option<SystemTime>)>> {
    static A: OnceLock<Mutex<HashSet<(PathBuf, u64, Option<SystemTime>)>>> = OnceLock::new();
    A.get_or_init(Default::default)
}

fn exe_key(exe: &Path) -> Option<(PathBuf, u64, Option<SystemTime>)> {
    let meta = std::fs::metadata(exe).ok()?;
    Some((exe.to_path_buf(), meta.len(), meta.modified().ok()))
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

#[cfg(test)]
mod tests {
    //! The start path's device answer, without a GPU and without a real engine: the build's program is
    //! a stand-in runner that answers `--help`/`--list-devices`, and the argv is what a start would get.

    use super::*;

    use crate::hardware::{GpuFacts, GpuVendor};
    use crate::library::Library;
    use crate::types::{PresetId, Tuning};

    /// What a CUDA build's `--help` documents (the flag the device binding reads).
    const HELP: &str = "-dev,  --device <dev1,dev2,..>          comma-separated list of devices to use for offloading (none = don't\n";
    /// What the same build's `--list-devices` prints, in the order the card probe uses.
    const DEVICES: &str = "Available devices:\n  CUDA0: RTX 5070 Ti (16275 MiB, 15037 MiB free)\n  CUDA1: RTX 5070 Ti (16275 MiB, 15037 MiB free)\n";

    /// The stand-in for the registry's runner: it counts what it was asked, and can be made to answer
    /// nothing at all (a build that cannot say which devices it has).
    struct StubProbe {
        answered: bool,
        asked: Mutex<Vec<String>>,
        envs: Mutex<Vec<BTreeMap<String, String>>>,
    }

    impl StubProbe {
        fn answering() -> Arc<Self> {
            Arc::new(Self { answered: true, asked: Mutex::new(Vec::new()), envs: Mutex::new(Vec::new()) })
        }

        fn silent() -> Arc<Self> {
            Arc::new(Self { answered: false, asked: Mutex::new(Vec::new()), envs: Mutex::new(Vec::new()) })
        }

        fn asked(&self) -> Vec<String> {
            self.asked.lock().unwrap().clone()
        }
    }

    impl ProbeRunner for StubProbe {
        fn run(&self, request: &ProbeRequest) -> ProbeResult {
            let arg = request.args.first().cloned().unwrap_or_default();
            self.asked.lock().unwrap().push(arg.clone());
            self.envs.lock().unwrap().push(request.env.clone());
            if !self.answered {
                return ProbeResult::Failed { message: "the build did not answer".into() };
            }
            let text = if arg == "--help" { HELP } else { DEVICES };
            ProbeResult::Output { stdout: text.into(), stderr: String::new(), exit_code: Some(0) }
        }
    }

    /// One CUDA build, one model file and two identical cards: an empty device cache for this build
    /// (the answer files are written into a fresh folder), and the launch a definition describes.
    struct Fixture {
        _dir: tempfile::TempDir,
        engine: LlamaCppEngine,
        prepared: Prepared,
        preset: Preset,
        hw: HardwareFacts,
    }

    fn fixture(devices: Devices, probe: Option<Arc<dyn ProbeRunner>>) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let build_dir = dir.path().join("engines/llama_cpp/b12971-cuda12");
        std::fs::create_dir_all(&build_dir).unwrap();
        let exe = build_dir.join("llama-server.exe");
        std::fs::write(&exe, b"exe").unwrap();
        let model_dir = dir.path().join("models/o/m/main");
        std::fs::create_dir_all(&model_dir).unwrap();
        let model = model_dir.join("m-Q4_K_M.gguf");
        std::fs::write(
            &model,
            crate::gguf::testutil::Builder::new()
                .str("general.architecture", "qwen3")
                .u32("llama.block_count", 28)
                .tensor("t")
                .build(),
        )
        .unwrap();
        let library = Library::new(dir.path());
        let downloader: Arc<dyn crate::download::Downloader> =
            Arc::new(crate::download::RuntimeDownloader::new(library.root()).unwrap());
        let adapter = LlamaCppAdapter::new(library, downloader);
        let build = InstalledBuild {
            build: BuildRef { engine: EngineId::LlamaCpp, version: "b12971".into(), backend: Backend::Cuda12 },
            root: build_dir.clone(),
            bin_dir: build_dir.clone(),
            server_exe: exe,
            mode: InstallMode::Referenced,
            commit: None,
            components: BTreeMap::new(),
        };
        let engine = LlamaCppEngine::new(adapter, manifest_for(&build), probe);
        let prepared = Prepared {
            build: EngineBuild::of(&build),
            model: ModelRef::of_model_files(&ModelFiles::from_gguf(&model).unwrap(), ModelFormat::Gguf),
            options: LaunchOptions {
                context: Some(512),
                tuning: Tuning { devices: Some(devices), parallel: Some(1), ..Default::default() },
                ..Default::default()
            },
            artifacts: BTreeMap::new(),
            fingerprint: "test".into(),
        };
        let preset = Preset { id: PresetId::Balanced, label: "Balanced".into(), summary: String::new() };
        let card = || GpuFacts {
            name: "RTX 5070 Ti".into(),
            vendor: GpuVendor::Nvidia,
            vram_total_mib: 16_275,
            vram_free_mib: Some(15_037),
            compute_capability: Some((12, 0)),
            driver_version: Some("621.40".into()),
        };
        let hw = HardwareFacts { gpus: vec![card(), card()], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) };
        Fixture { _dir: dir, engine, prepared, preset, hw }
    }

    /// The engine's own device argument, when the argv names one.
    fn device_arg(args: &[String]) -> Option<&str> {
        let i = args.iter().position(|a| a == "--device")?;
        args.get(i + 1).map(String::as_str)
    }

    /// `launch.devices: "0"` and `"1"` are two launches of one build, each with the card the record
    /// names in its own argv — both from the same code path (the start path asks the device set first).
    #[test]
    fn a_definition_that_names_a_card_names_it_in_its_own_argv() {
        for (card, want) in [(0usize, "CUDA0"), (1usize, "CUDA1")] {
            let f = fixture(Devices::Cards(vec![card]), Some(StubProbe::answering()));
            let spec = f.engine.launch(&f.prepared, &f.preset, &f.hw, 18_080).unwrap();
            assert_eq!(device_arg(&spec.args), Some(want), "card {card}: {:?}", spec.args);
            assert_eq!(spec.env.get(crate::devices::CUDA_ORDER.0).map(String::as_str), Some(crate::devices::CUDA_ORDER.1), "the build numbers the cards the way the probe does");
        }
    }

    #[test]
    fn workbench_auto_replays_the_probed_start_without_asking_again() {
        for probe in [StubProbe::answering(), StubProbe::silent()] {
            let f = fixture(Devices::Auto, None);
            let build = f.engine.types_build(&f.prepared);
            let Delegate::Owned(adapter) = f.engine.adapter else { unreachable!() };
            let engine = LlamaCppEngine::for_workbench(Arc::from(adapter), &build, probe.clone());
            engine.device_set_readonly(&f.prepared, &f.hw);
            assert!(probe.asked().is_empty());
            let cards = engine.device_set(&f.prepared, &f.hw);
            let start = engine.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap();
            let replay = engine.launch(&f.prepared, &f.preset, &f.hw, 18080).unwrap();
            assert_eq!(start, replay);
            assert_eq!(probe.asked(), ["--help", "--list-devices"]);
            if probe.answered {
                assert_eq!(device_arg(&start.args), Some("CUDA0,CUDA1"));
                assert_eq!(cards.effective_cards(), Some(&[0, 1][..]));
            } else {
                assert!(cards.why.is_some());
                assert!(device_arg(&start.args).is_none());
                assert!(!start.args.iter().any(|a| a == "-ngl"));
            }
        }
    }

    /// The build is asked once per build, not once per start: the second launch of the same folder
    /// reads the answers the first one wrote down (the same per-build cache every other probe uses).
    #[test]
    fn the_device_answer_is_asked_once_per_build_not_once_per_start() {
        let probe = StubProbe::answering();
        let f = fixture(Devices::Cards(vec![1]), Some(probe.clone()));
        let first = f.engine.launch(&f.prepared, &f.preset, &f.hw, 18_080).unwrap();
        let second = f.engine.launch(&f.prepared, &f.preset, &f.hw, 18_081).unwrap();
        assert_eq!(device_arg(&first.args), Some("CUDA1"));
        // the same launch apart from its port
        let without_port = |args: &[String]| {
            let mut a = args.to_vec();
            if let Some(i) = a.iter().position(|x| x == "--port") {
                a.remove(i + 1);
            }
            a
        };
        assert_eq!(without_port(&first.args), without_port(&second.args));
        assert_eq!(probe.asked(), ["--help", "--list-devices"], "one `--help` and one `--list-devices` for the build, not per start");
    }

    /// An empty remembered device list is asked again on the next start, and the new answer replaces it.
    #[test]
    fn a_remembered_empty_device_list_is_asked_again_and_the_new_answer_is_saved() {
        let probe = StubProbe::answering();
        let f = fixture(Devices::Cards(vec![0]), Some(probe.clone()));
        crate::devices::remember_devices_answer(&f.prepared.build.build_dir, &f.prepared.build.executable, Vec::new());
        // The runtime files beside the executable change; the executable's own metadata does not.
        std::fs::write(f.prepared.build.build_dir.join(super::super::gpu_warning::cuda_runtime_files(12)[0]), b"dll").unwrap();
        let spec = f.engine.launch(&f.prepared, &f.preset, &f.hw, 18_080).unwrap();
        assert_eq!(device_arg(&spec.args), Some("CUDA0"));
        assert_eq!(probe.asked(), ["--help", "--list-devices"], "the empty remembered list asks again");
        let saved = crate::devices::known_devices_in(&f.prepared.build.build_dir, &f.prepared.build.executable).unwrap();
        assert_eq!(saved[0].id, "CUDA0", "the new answer is saved");
        let again = f.engine.launch(&f.prepared, &f.preset, &f.hw, 18_081).unwrap();
        assert_eq!(device_arg(&again.args), Some("CUDA0"));
        assert_eq!(probe.asked(), ["--help", "--list-devices"], "a list with CUDA0 is reused");
    }

    /// A build that cannot answer is never a refusal: the start proceeds, the argv carries no
    /// `--device`, the requested cards are not replaced by `auto`, and the log line says both.
    #[test]
    fn a_build_that_cannot_answer_the_device_question_still_starts() {
        let probe = StubProbe::silent();
        let f = fixture(Devices::Cards(vec![1]), Some(probe.clone()));
        let spec = f.engine.launch(&f.prepared, &f.preset, &f.hw, 18_080).unwrap();
        assert_eq!(device_arg(&spec.args), None, "{:?}", spec.args);
        assert_eq!(probe.asked(), ["--help", "--list-devices"], "the build was asked and did not answer");
        // A build that cannot answer is not asked again on every start: the next launch of the same
        // build spends no probe timeout at all.
        let again = f.engine.launch(&f.prepared, &f.preset, &f.hw, 18_081).unwrap();
        assert_eq!(device_arg(&again.args), None, "{:?}", again.args);
        assert_eq!(probe.asked(), ["--help", "--list-devices"], "asked once per build, not once per start");
        assert_eq!(f.prepared.options.tuning.devices, Some(Devices::Cards(vec![1])), "an explicit set is never quietly replaced by `auto`");
        let line = LlamaCppEngine::no_device_line(&f.prepared, &spec.executable, &spec.args);
        for want in ["device answer is unknown", "no `--device`", "card 1", "--port 18080", "m-Q4_K_M.gguf"] {
            assert!(line.contains(want), "{want:?} missing from the log line: {line}");
        }
    }

    /// On Linux a probe child gets the trusted build folder ahead of the inherited loader path,
    /// exactly as a launch does, and the parent's environment is left untouched.
    #[cfg(not(windows))]
    #[test]
    fn a_linux_probe_reuses_the_launch_loader_path_without_mutating_this_process() {
        let probe = StubProbe::answering();
        let f = fixture(Devices::Auto, None);
        let build = f.engine.types_build(&f.prepared);
        let Delegate::Owned(adapter) = f.engine.adapter else { unreachable!() };
        let engine = LlamaCppEngine::for_workbench(Arc::from(adapter), &build, probe.clone());
        let before = std::env::var_os("LD_LIBRARY_PATH");
        let set = engine.device_set(&f.prepared, &f.hw);
        assert_eq!(set.effective_cards(), Some(&[0, 1][..]), "why={:?}", set.why);
        let envs = probe.envs.lock().unwrap().clone();
        assert_eq!(envs.len(), 2);
        let bin_dir = f.prepared.build.executable.parent().unwrap().to_path_buf();
        let expected = crate::platform::child_loader_path(
            std::slice::from_ref(&bin_dir),
            std::env::var_os("LD_LIBRARY_PATH").as_deref(),
        )
        .unwrap();
        for env in envs {
            assert_eq!(env.get("LD_LIBRARY_PATH"), Some(&expected));
            let value = env.get("LD_LIBRARY_PATH").unwrap();
            assert!(value.split(':').all(|entry| !entry.is_empty()), "empty loader segment: {value:?}");
            assert_eq!(env.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
        }
        assert_eq!(std::env::var_os("LD_LIBRARY_PATH"), before);
    }

    /// An explicit CPU choice runs no `--help`/`--list-devices` probe, even when an empty device list was
    /// remembered and a runner is available.
    #[test]
    fn an_explicit_cpu_choice_runs_no_device_probe() {
        for options in [
            LaunchOptions { force_cpu: true, ..Default::default() },
            LaunchOptions { tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() }, ..Default::default() },
            LaunchOptions { gpu_layers: Some(0), ..Default::default() },
            LaunchOptions { extra_args: vec!["-ngl".into(), "0".into()], ..Default::default() },
            LaunchOptions { extra_args: vec!["--device".into(), "none".into()], ..Default::default() },
        ] {
            let probe = StubProbe::answering();
            let mut f = fixture(Devices::Auto, Some(probe.clone()));
            f.prepared.options = options;
            crate::devices::remember_devices_answer(&f.prepared.build.build_dir, &f.prepared.build.executable, Vec::new());
            let _ = f.engine.device_set(&f.prepared, &f.hw);
            assert!(probe.asked().is_empty(), "explicit CPU choice must not probe: {:?}", probe.asked());
        }
    }

    /// A launch with no runner behind it (a read-only value) runs nothing and passes no `--device`,
    /// exactly as before: the fix adds an answer, it never adds a program.
    #[test]
    fn a_launch_without_a_runner_runs_nothing() {
        let f = fixture(Devices::Cards(vec![0]), None);
        let spec = f.engine.launch(&f.prepared, &f.preset, &f.hw, 18_080).unwrap();
        assert_eq!(device_arg(&spec.args), None, "{:?}", spec.args);
        assert!(crate::devices::known_devices_in(&f.prepared.build.build_dir, &f.prepared.build.executable).is_none());
    }
}
