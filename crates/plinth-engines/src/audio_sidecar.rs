//! Launch adapter for an explicitly selected `plinth_audio` sidecar build and model folder.
//!
//! The desktop resolves both paths from its own library after validating the managed build record and
//! the model layout; the webview only names opaque library candidate ids. This adapter turns that
//! backend-confirmed pair into the fixed sidecar command line and readiness probe. It never discovers
//! a host, starts one on its own, accepts paths from a request, or links a native audio runtime.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::adapter::SideInputs;
use crate::contract::{
    core_version, BlockCode, Capabilities, ContractError, ContractResult, ContractVersion, DeviceSet,
    Engine, EngineBuild, EngineError, EngineKey, EngineManifest, ExtraArgs, FormatSupport, Fut,
    Health, LaunchSpec, ManifestTrust, ModelFormat, Prepared, RunOn, SCHEMA,
};
use crate::hardware::{Devices, HardwareFacts};
use crate::types::{Backend, Endpoint, Preset};

/// The audio sidecar adapter for one backend-confirmed build and model selection.
pub struct AudioSidecarEngine {
    manifest: EngineManifest,
    speech: bool,
    tts_voice: Option<String>,
    tts_sid: Option<i32>,
}

impl AudioSidecarEngine {
    pub fn new(manifest: EngineManifest, speech: bool) -> Self {
        Self { manifest, speech, tts_voice: None, tts_sid: None }
    }

    /// Build the built-in description of one library engine record. `build_dir` is relative to the
    /// library root and `executable` relative to that build folder; both were already checked by the
    /// caller against its canonical library root and managed record.
    pub fn manifest_for(
        build_dir: impl Into<PathBuf>,
        executable: impl Into<PathBuf>,
        version: impl Into<String>,
        speech: bool,
    ) -> Self {
        let manifest = EngineManifest {
            schema: SCHEMA,
            contract: ContractVersion::V1,
            min_core_version: core_version(),
            engine_id: EngineKey::new(EngineKey::AUDIO).expect("the audio engine key is valid"),
            version: version.into(),
            backend: Backend::Cpu,
            build_dir: build_dir.into(),
            executable: executable.into(),
            health_path: "/health".into(),
            accepts_extra_args: false,
            toolchain: String::new(),
            arch: std::env::consts::ARCH.into(),
            trust: ManifestTrust::BuiltIn,
        };
        Self::new(manifest, speech)
    }

    /// A name labels the selected speaker for exact request matching. Only
    /// the engine knows the available IDs. Omission preserves its default.
    pub fn with_speech_options(
        mut self,
        voice: Option<String>,
        sid: Option<i32>,
    ) -> Result<Self, String> {
        if !self.speech && (voice.is_some() || sid.is_some()) {
            return Err("Speaker settings require a speech host.".into());
        }
        if voice.as_ref().is_some_and(|v| {
            v.trim().is_empty() || v.chars().count() > 256 || v.chars().any(char::is_control)
        }) {
            return Err("The voice name must contain 1–256 characters without controls.".into());
        }
        if sid.is_some_and(|id| id < 0) {
            return Err("The speaker ID must be non-negative.".into());
        }
        self.tts_voice = voice;
        self.tts_sid = sid;
        Ok(self)
    }

    pub fn is_speech(&self) -> bool {
        self.speech
    }

    fn check_speech_directory(dir: &Path) -> Result<(), String> {
        let name = dir
            .to_str()
            .ok_or_else(|| "speech requires a UTF-8 model directory".to_string())?;
        if name.contains([',', '\0']) || name.contains("://") || name.starts_with("//") {
            return Err("speech requires a local model directory without commas".into());
        }
        for file in ["model.onnx", "tokens.txt", "lexicon.txt"] {
            if !dir.join(file).is_file() {
                return Err(format!("the configured VITS folder is missing {file}"));
            }
        }
        Ok(())
    }
}

impl Engine for AudioSidecarEngine {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    fn capabilities(&self, _build: &EngineBuild, _hw: &HardwareFacts) -> Capabilities {
        Capabilities {
            side_inputs: SideInputs::NONE,
            extra_args: ExtraArgs::Refused {
                why: "the audio host's command line is fixed by the contract; extra arguments are refused".into(),
            },
            model_formats: FormatSupport::Known {
                formats: vec![ModelFormat::SherpaOnnx],
            },
            // sherpa-onnx on this host is CPU-only; the processor is always there.
            can_run_on: RunOn::Yes,
        }
    }

    fn device_set(&self, prepared: &Prepared, _hw: &HardwareFacts) -> DeviceSet {
        let requested = prepared.options.tuning.devices.clone().unwrap_or(Devices::Auto);
        match requested {
            Devices::Cpu => DeviceSet::cards(requested, Vec::new()),
            _ => DeviceSet::unknown(
                requested,
                "the audio host is CPU-only; the effective device set is no card, not the requested one",
            ),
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
        if prepared.model.format != ModelFormat::SherpaOnnx {
            return Err(ContractError::blocked(
                BlockCode::IncompatibleFormat,
                format!(
                    "the audio host reads a sherpa-onnx model folder, and this model is a {}; nothing was started.",
                    prepared.model.format.label()
                ),
            ));
        }
        let model_dir = prepared.model.first().ok_or_else(|| {
            ContractError::blocked(
                BlockCode::RequiredFileMissing,
                "the prepared audio model names no folder; nothing was started.",
            )
        })?;
        if !model_dir.is_dir() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the prepared sherpa-onnx model folder is missing ({}); nothing was started.",
                    model_dir.display()
                ),
            ));
        }
        if self.speech {
            Self::check_speech_directory(model_dir).map_err(|e| {
                ContractError::blocked(BlockCode::InvalidLaunchSpec, e)
            })?;
        }
        if !prepared.build.build_dir.is_dir() {
            return Err(ContractError::blocked(
                BlockCode::NoMatchingBuild,
                format!(
                    "the audio host build folder is gone ({}); nothing was started.",
                    prepared.build.build_dir.display()
                ),
            ));
        }
        if !prepared.build.executable.is_file() {
            return Err(ContractError::blocked(
                BlockCode::RequiredFileMissing,
                format!(
                    "the audio host executable is missing ({}); nothing was started.",
                    prepared.build.executable.display()
                ),
            ));
        }
        if prepared.model.name.trim().is_empty() {
            return Err(ContractError::blocked(
                BlockCode::InvalidLaunchSpec,
                "the prepared audio model has a blank name; nothing was started.",
            ));
        }
        let alias = prepared
            .options
            .alias
            .clone()
            .unwrap_or_else(|| prepared.model.name.clone());
        let mut args = vec![
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "--model".into(),
            model_dir.to_string_lossy().into_owned(),
            format!("--model-name={}", prepared.model.name),
        ];
        if let Some(alias) = &prepared.options.alias {
            args.push(format!("--alias={alias}"));
        }
        if self.speech {
            args.push("--speech".into());
            if let Some(voice) = &self.tts_voice {
                args.push(format!("--tts-voice={voice}"));
            }
            if let Some(sid) = self.tts_sid {
                args.push(format!("--tts-sid={sid}"));
            }
        }
        Ok(LaunchSpec {
            engine_id: EngineKey::new(EngineKey::AUDIO).expect("the audio engine key is valid"),
            executable: prepared.build.executable.clone(),
            args,
            env: BTreeMap::new(),
            env_clear: false,
            cwd: prepared.build.build_dir.clone(),
            endpoint: Endpoint {
                port,
                health_path: "/health".into(),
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
                .redirect(reqwest::redirect::Policy::none())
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
                Ok(response) if response.status() == reqwest::StatusCode::SERVICE_UNAVAILABLE => {
                    Health::loading(path)
                }
                Ok(response) => {
                    let status = response.status();
                    let body = response.text().await.unwrap_or_default();
                    let body = body.trim();
                    let message = if body.is_empty() {
                        format!("the audio host answered HTTP {status} on {path}")
                    } else {
                        format!("the audio host answered HTTP {status} on {path}: {body}")
                    };
                    Health::refused(path, EngineError::new(message).log(spec.cwd.clone()))
                }
                Err(_) => Health::loading(path),
            }
        })
    }

    fn stop(&self, _spec: &LaunchSpec) -> Option<crate::contract::StopPlan> {
        // The audio host has no graceful request; the registry kills the process tree.
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::Engine as _;
    use crate::types::{LaunchOptions, Tuning};

    fn prepared(root: &Path, speech: bool) -> (AudioSidecarEngine, Prepared) {
        let build = root.join("engines/plinth_audio/fixture");
        std::fs::create_dir_all(&build).unwrap();
        std::fs::write(build.join("host.exe"), b"fixture").unwrap();
        let model = root.join("models/local/voice/rev");
        std::fs::create_dir_all(&model).unwrap();
        for f in ["model.onnx", "tokens.txt", "lexicon.txt"] {
            std::fs::write(model.join(f), b"fixture").unwrap();
        }
        let engine = AudioSidecarEngine::manifest_for(
            PathBuf::from("engines/plinth_audio/fixture"),
            PathBuf::from("host.exe"),
            "fixture-1",
            speech,
        );
        let build = engine.manifest().resolve(root).unwrap();
        let prepared = Prepared {
            build,
            model: crate::contract::ModelRef {
                name: "fixture".into(),
                format: ModelFormat::SherpaOnnx,
                files: vec![model],
                companions: vec![],
                total_bytes: 3,
            },
            options: LaunchOptions {
                alias: Some("fixture".into()),
                tuning: Tuning {
                    devices: Some(Devices::Cpu),
                    ..Default::default()
                },
                ..Default::default()
            },
            artifacts: Default::default(),
            fingerprint: "fixture".into(),
        };
        (engine, prepared)
    }

    #[test]
    fn speech_options_are_explicit_independent_and_single_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let preset = Preset {
            id: crate::types::PresetId::Balanced,
            label: String::new(),
            summary: String::new(),
        };
        for (voice, sid) in [
            (None, None),
            (Some(" Voice 甲 "), Some(2)),
            (Some("--port=42"), None),
            (None, Some(0)),
        ] {
            let (engine, plan) = prepared(tmp.path(), true);
            let engine = engine.with_speech_options(voice.map(str::to_owned), sid).unwrap();
            let spec = engine.launch(&plan, &preset, &HardwareFacts::default(), 43123).unwrap();
            let actual: Vec<_> = spec.args.iter().filter(|s| s.starts_with("--tts-")).cloned().collect();
            let expected: Vec<_> = voice.map(|v| format!("--tts-voice={v}")).into_iter()
                .chain(sid.map(|id| format!("--tts-sid={id}"))).collect();
            assert_eq!(actual, expected);
            assert_eq!(spec.endpoint.port, 43123);
        }
        for (speech, voice, sid) in [
            (false, Some("v"), None), (false, None, Some(0)),
            (true, Some("  "), None), (true, Some("a\nb"), None), (true, None, Some(-1)),
        ] {
            let (engine, _) = prepared(tmp.path(), speech);
            assert!(engine.with_speech_options(voice.map(str::to_owned), sid).is_err());
        }
    }

    #[test]
    fn fixed_sidecar_command_uses_only_the_prepared_folder_and_caller_port() {
        let tmp = tempfile::tempdir().unwrap();
        for speech in [false, true] {
            let (engine, prepared) = prepared(tmp.path(), speech);
            let preset = Preset {
                id: crate::types::PresetId::Balanced,
                label: String::new(),
                summary: String::new(),
            };
            let spec = engine
                .launch(&prepared, &preset, &HardwareFacts::default(), 43123)
                .unwrap();
            assert_eq!(spec.endpoint.port, 43123);
            assert_eq!(spec.endpoint.health_path, "/health");
            assert_eq!(spec.args[0], "--host");
            assert_eq!(spec.args[1], "127.0.0.1");
            assert_eq!(&spec.args[2..4], ["--port", "43123"]);
            assert!(spec.args.iter().any(|a| a == "--model"));
            assert!(spec.args.iter().any(|a| a == "--model-name=fixture"));
            assert_eq!(spec.args.iter().any(|a| a == "--speech"), speech);
            assert!(spec.executable.starts_with(&prepared.build.build_dir));
        }
    }
}
