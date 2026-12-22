//! A fake engine for the PEC v1 contract: it **describes** a child and serves streaming chat plus one
//! audio endpoint once Plinth starts it. No GPU, no model, no engine binary.
//!
//! The contract never spawns a process, so this module is a test double in two parts:
//!
//! * [`FakeEngine`] implements [`Engine`](super::Engine): it declares a manifest, capabilities, a
//!   device set, a [`LaunchSpec`](super::LaunchSpec) for the caller's port, a readiness answer and a
//!   graceful [`StopPlan`](super::StopPlan).
//! * `src/bin/plinth_fake_engine.rs` is the child that spec names. Plinth (or a test) starts it,
//!   sends the SSE/audio requests, and asks it to stop. It is a real process on a real loopback port,
//!   so the registry's launch → health → request → stop path is exercised end to end.
//!
//! What it deliberately does not prove: real GPU binding, real model loading, or the engine's own
//! error wording. Those are the reference adapter's job in phase 2. Its `Refused` answer is the
//! helper's own fixed sentence, carried as the engine's text.
//!
//! The helper is not used by Plinth itself. [`helper_executable`] finds it next to the test binary (or
//! from `PLINTH_FAKE_ENGINE`), which is enough for the contract suite and for a registry test in this
//! workspace.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::adapter::SideInputs;
use crate::hardware::{Devices, HardwareFacts};
use crate::types::{Backend, Endpoint, Preset};

use super::{
    BlockCode, Capabilities, ContractError, ContractResult, DeviceSet, EffectiveDevices, Engine,
    EngineBuild, EngineDescription, EngineError, EngineKey, EngineManifest, ExtraArgs,
    FormatSupport, Fut, Health, LaunchSpec, ManifestTrust, ModelFormat, Prepared, RunOn, StopPlan,
    StopRequest, Warmup, CONTRACT_VERSION, SCHEMA,
};

/// The helper binary's file name, without the platform extension.
pub const HELPER_NAME: &str = "plinth_fake_engine";

/// How the fake behaves. The defaults are a healthy engine with chat and speech-to-text, a fixed
/// transcript, and a graceful `POST /shutdown`.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeConfig {
    pub health: FakeHealth,
    /// Number of SSE chunks before `data: [DONE]`.
    pub streaming_chunks: usize,
    /// How long the helper waits between two SSE chunks. `0` answers at once; a test that has to
    /// look at the gateway **while a body streams** sets this so the stream outlives the check.
    pub stream_delay_ms: u64,
    /// The assistant text a chat completion returns.
    pub chat_text: String,
    /// The transcript the audio endpoint returns.
    pub audio_text: String,
    /// Whether the build takes the person's own extra arguments.
    pub accept_extra_args: bool,
    pub formats: Vec<ModelFormat>,
    pub can_run_on: RunOn,
    /// `Some`: `stop` returns a graceful request; `None`: Plinth kills the tree directly.
    pub graceful_stop: bool,
    /// Declare a warm-up request. `/health` still answers `Ready`; the warm-up is a separate request
    /// the supervisor sends, and `refuse_warmup` makes it return the engine's own refusal.
    pub warmup: bool,
    /// The sentence the warm-up request refuses with (its own text). `None` accepts the warm-up.
    pub refuse_warmup: Option<String>,
}

impl Default for FakeConfig {
    fn default() -> Self {
        Self {
            health: FakeHealth::Ready,
            streaming_chunks: 3,
            stream_delay_ms: 0,
            chat_text: "Hello from the fake engine.".into(),
            audio_text: "fake transcript".into(),
            accept_extra_args: true,
            formats: vec![ModelFormat::Gguf, ModelFormat::SherpaOnnx],
            can_run_on: RunOn::Yes,
            graceful_stop: true,
            warmup: false,
            refuse_warmup: None,
        }
    }
}

/// What the helper's `/health` does.
#[derive(Debug, Clone, PartialEq)]
pub enum FakeHealth {
    /// Ready immediately.
    Ready,
    /// Starting (503) for three seconds, then ready: a registry test can see a load in progress.
    Slow,
    /// Alive but unusable; the sentence is the engine's own text a `Refused` carries.
    Unhealthy(String),
}

/// The fake engine's value. It never owns a child and never has "current instance" state.
#[derive(Clone)]
pub struct FakeEngine {
    manifest: EngineManifest,
    config: FakeConfig,
}

impl FakeEngine {
    /// A healthy fake that runs `executable` (the helper binary, or a copy of it) when launched.
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self::with_config(executable, FakeConfig::default())
    }

    /// A fake with the given behaviour.
    pub fn with_config(executable: impl Into<PathBuf>, config: FakeConfig) -> Self {
        let executable = absolute(executable.into());
        let build_dir = executable
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            manifest: EngineManifest {
                schema: SCHEMA,
                contract: CONTRACT_VERSION,
                min_core_version: crate::contract::core_version(),
                engine_id: EngineKey::new(EngineKey::FAKE).expect("a valid key"),
                version: "0.0.0-fake".into(),
                backend: Backend::Cpu,
                build_dir,
                executable,
                health_path: "/health".into(),
                accepts_extra_args: config.accept_extra_args,
                toolchain: "test".into(),
                arch: std::env::consts::ARCH.into(),
                trust: ManifestTrust::BuiltIn,
            },
            config,
        }
    }

    /// The fake's description (an inherent method so a test can read it without the trait).
    pub fn config(&self) -> &FakeConfig {
        &self.config
    }

    fn health_arg(&self) -> (&'static str, Option<&str>) {
        match &self.config.health {
            FakeHealth::Ready => ("ready", None),
            FakeHealth::Slow => ("slow", None),
            FakeHealth::Unhealthy(why) => ("unhealthy", Some(why.as_str())),
        }
    }
}

impl Engine for FakeEngine {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    fn describe(&self, build: &EngineBuild) -> EngineDescription {
        EngineDescription::of(build)
    }

    fn capabilities(&self, _build: &EngineBuild, _hw: &HardwareFacts) -> Capabilities {
        Capabilities {
            side_inputs: SideInputs::NONE,
            extra_args: if self.config.accept_extra_args {
                ExtraArgs::Accepted
            } else {
                ExtraArgs::Refused {
                    why: "the fake engine's arguments are fixed in this configuration".into(),
                }
            },
            model_formats: FormatSupport::Known {
                formats: self.config.formats.clone(),
            },
            can_run_on: self.config.can_run_on.clone(),
        }
    }

    fn device_set(&self, prepared: &Prepared, _hw: &HardwareFacts) -> DeviceSet {
        let requested = prepared
            .options
            .tuning
            .devices
            .clone()
            .unwrap_or(Devices::Auto);
        match requested {
            Devices::Cpu => DeviceSet::cards(requested, Vec::new()),
            _ => DeviceSet::unknown(requested, "the fake engine has no graphics devices, so the effective card set is unknown rather than the requested one"),
        }
    }

    fn device_set_readonly(&self, prepared: &Prepared, hw: &HardwareFacts) -> DeviceSet {
        self.device_set(prepared, hw)
    }

    fn launch(
        &self,
        prepared: &Prepared,
        _preset: &Preset,
        _hw: &HardwareFacts,
        port: u16,
    ) -> ContractResult<LaunchSpec> {
        if !prepared.build.build_dir.is_dir() {
            return Err(ContractError::blocked(
                BlockCode::NoMatchingBuild,
                format!(
                    "the fake build folder is gone ({}); nothing was started",
                    prepared.build.build_dir.display()
                ),
            ));
        }
        if !prepared.build.executable.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the fake engine program is missing ({}); nothing was started",
                    prepared.build.executable.display()
                ),
            ));
        }
        let alias = prepared
            .options
            .alias
            .clone()
            .unwrap_or_else(|| prepared.model.name.clone());
        let (health, reason) = self.health_arg();
        let mut args: Vec<String> = vec![
            "--port".into(),
            port.to_string(),
            "--health".into(),
            health.into(),
            "--alias".into(),
            alias.clone(),
            "--chunks".into(),
            self.config.streaming_chunks.to_string(),
            "--chat-text".into(),
            self.config.chat_text.clone(),
            "--audio-text".into(),
            self.config.audio_text.clone(),
        ];
        if self.config.stream_delay_ms > 0 {
            args.push("--chunk-delay-ms".into());
            args.push(self.config.stream_delay_ms.to_string());
        }
        if let Some(reason) = reason {
            args.push("--reason".into());
            args.push(reason.into());
        }
        if self.config.warmup || self.config.refuse_warmup.is_some() {
            args.push("--warmup".into());
        }
        if let Some(reason) = &self.config.refuse_warmup {
            args.push("--refuse-warmup".into());
            args.push(reason.clone());
        }
        // The person's own arguments are last and verbatim, the same rule every real adapter keeps.
        // The `--` is this helper's own "stop parsing here" marker; a real engine's flags follow it.
        if self.config.accept_extra_args && !prepared.options.extra_args.is_empty() {
            args.push("--".into());
            args.extend(prepared.options.extra_args.iter().cloned());
        }
        Ok(LaunchSpec {
            engine_id: self.manifest.engine_id.clone(),
            executable: prepared.build.executable.clone(),
            args,
            env: BTreeMap::new(),
            env_clear: false,
            cwd: prepared.build.build_dir.clone(),
            endpoint: Endpoint {
                port,
                health_path: self.manifest.health_path.clone(),
                alias,
            },
            files: Vec::new(),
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
                Ok(c) => c,
                Err(e) => {
                    return Health::refused(
                        path,
                        EngineError::new(format!("the readiness client could not be built: {e}"))
                            .log(spec.cwd.clone()),
                    )
                }
            };
            match client.get(&url).send().await {
                Ok(response) if response.status().is_success() => {
                    let mut health = Health::ready(path);
                    if self.config.warmup || self.config.refuse_warmup.is_some() {
                        health = health.with_warmup(Warmup {
                            path: "/v1/chat/completions".into(),
                            max_tokens: 1,
                        });
                    }
                    health
                }
                Ok(response) => {
                    // The helper's 503 carries its own sentence while unhealthy and a plain
                    // "starting" while loading. An engine that refuses with its own text is the
                    // `Refused` case; a loading process is `Loading`.
                    let _status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    let reason = serde_json::from_str::<serde_json::Value>(&body)
                        .ok()
                        .and_then(|v| v.get("reason").and_then(|r| r.as_str()).map(str::to_string));
                    match reason {
                        Some(reason) => {
                            Health::refused(path, EngineError::new(reason).log(spec.cwd.clone()))
                        }
                        None => Health::loading(path),
                    }
                }
                // Nothing is listening yet (the process is still starting) or the connection was
                // refused: keep waiting. A process that exited is the registry's `Exited`/`Refused`
                // observation from its own job, not a verdict this contract invents.
                Err(_) => Health::loading(path),
            }
        })
    }

    fn stop(&self, _spec: &LaunchSpec) -> Option<StopPlan> {
        self.config.graceful_stop.then(|| StopPlan {
            request: StopRequest::Http {
                method: "POST".into(),
                path: "/shutdown".into(),
                body: None,
            },
            deadline: Duration::from_secs(5),
        })
    }
}

/// Where the helper binary is.
///
/// * `PLINTH_FAKE_ENGINE`, when set, wins (a copied helper, a different profile).
/// * Otherwise the file next to the running test binary's directory chain
///   (`target/debug/deps/<test>.exe` → `target/debug/plinth_fake_engine[.exe]`).
///
/// The contract integration test uses Cargo's `CARGO_BIN_EXE_plinth_fake_engine` directly; this is the
/// fallback for a registry test in another crate of the workspace.
pub fn helper_executable() -> PathBuf {
    if let Some(path) = std::env::var_os("PLINTH_FAKE_ENGINE") {
        return absolute(PathBuf::from(path));
    }
    if let Ok(exe) = std::env::current_exe() {
        for dir in exe.ancestors().skip(1) {
            let candidate = dir.join(format!("{HELPER_NAME}{}", std::env::consts::EXE_SUFFIX));
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    PathBuf::from(format!("{HELPER_NAME}{}", std::env::consts::EXE_SUFFIX))
}

fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .map(|d| d.join(&path))
            .unwrap_or(path)
    }
}

/// The effective set a fake launch reports, for a test that reads `DeviceSet` without building one.
pub fn fake_device_set(requested: Devices) -> DeviceSet {
    match requested {
        Devices::Cpu => DeviceSet {
            requested,
            effective: EffectiveDevices::Cards(Vec::new()),
            why: None,
        },
        _ => DeviceSet::unknown(requested, "the fake engine has no graphics devices"),
    }
}
