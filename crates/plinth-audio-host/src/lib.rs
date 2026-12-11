//! Minimal sherpa-onnx ASR host and its `plinth.engine/v1` description (Nexus phase 2b).
//!
//! This is a proof that the frozen contract fits a non-LLM service. It is not the ASR/TTS product
//! feature: no model manager, no UI, no gateway route. The binary serves only:
//!
//! * `GET /health`
//! * `POST /v1/audio/transcriptions` (OpenAI-compatible multipart, field `file` and `model`)
//!
//! `AudioEngine` implements [`contract::Engine`] for the build: it describes, checks capabilities
//! and returns a [`contract::LaunchSpec`] on the caller's port. It never starts or stops the host;
//! the registry owns the process tree, exactly as for llama.cpp.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Multipart, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use plinth_engines::adapter::SideInputs;
use plinth_engines::contract::{
    core_version, BlockCode, Capabilities, ContractError, ContractResult, ContractVersion,
    DeviceSet, Engine, EngineBuild, EngineError, EngineKey, EngineManifest, ExtraArgs,
    FormatSupport, Fut, Health, LaunchSpec, ManifestTrust, ModelFormat, Prepared, RunOn, SCHEMA,
};
use plinth_engines::hardware::{Devices, HardwareFacts};
use serde_json::{json, Value};
use sherpa_onnx::{
    OfflineRecognizer, OfflineRecognizerConfig, OfflineSenseVoiceModelConfig,
    OfflineWhisperModelConfig,
};

/// The one operation this sidecar offers, named for a future route table. The frozen contract's
/// minimal `Capabilities` has no free-form feature list; the engine key plus the `SherpaOnnx` model
/// format and this constant are the audio capability.
pub const CAPABILITY_TRANSCRIBE: &str = "audio.transcribe";

/// The contract value for the audio sidecar. It looks at the `Prepared` value and the build, never
/// at a global instance.
pub struct AudioEngine {
    manifest: EngineManifest,
}

impl AudioEngine {
    pub fn new(manifest: EngineManifest) -> Self {
        Self { manifest }
    }
}

/// The built-in manifest for a host binary. `build_dir` is the folder that contains the executable;
/// the executable is stored relative to it so the manifest can move with a library.
pub fn manifest_for(build: &EngineBuild) -> EngineManifest {
    let executable = build
        .executable
        .strip_prefix(&build.build_dir)
        .map(Path::to_path_buf)
        .unwrap_or_else(|_| build.executable.clone());
    EngineManifest {
        schema: SCHEMA,
        contract: ContractVersion::V1,
        min_core_version: core_version(),
        engine_id: EngineKey::new(EngineKey::AUDIO).expect("the audio engine key is valid"),
        version: if build.version.trim().is_empty() {
            "external".into()
        } else {
            build.version.clone()
        },
        backend: build.backend,
        build_dir: build.build_dir.clone(),
        executable,
        health_path: "/health".into(),
        accepts_extra_args: false,
        toolchain: String::new(),
        arch: std::env::consts::ARCH.into(),
        trust: ManifestTrust::BuiltIn,
    }
}

impl Engine for AudioEngine {
    fn manifest(&self) -> &EngineManifest {
        &self.manifest
    }

    fn capabilities(&self, _build: &EngineBuild, _hw: &HardwareFacts) -> Capabilities {
        Capabilities {
            // The host reads an audio model folder and nothing beside it.
            side_inputs: SideInputs::NONE,
            // Its command line is fixed by launch; extra arguments have no place in it.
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
        let requested = prepared
            .options
            .tuning
            .devices
            .clone()
            .unwrap_or(Devices::Auto);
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
        _preset: &plinth_engines::types::Preset,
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
        let alias = prepared
            .options
            .alias
            .clone()
            .unwrap_or_else(|| prepared.model.name.clone());
        let args = vec![
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "--model".into(),
            model_dir.to_string_lossy().into_owned(),
        ];
        Ok(LaunchSpec {
            engine_id: EngineKey::new(EngineKey::AUDIO).expect("the audio engine key is valid"),
            executable: prepared.build.executable.clone(),
            args,
            env: BTreeMap::new(),
            cwd: prepared.build.build_dir.clone(),
            endpoint: plinth_engines::types::Endpoint {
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

    fn stop(&self, _spec: &LaunchSpec) -> Option<plinth_engines::contract::StopPlan> {
        // The host has no graceful request; the registry kills the process tree.
        None
    }
}

// ---------------------------------------------------------------------------------------------
// the sidecar
// ---------------------------------------------------------------------------------------------

#[derive(Clone)]
struct AppState {
    recognizer: Arc<Mutex<OfflineRecognizer>>,
}

/// Start the sidecar. The model is loaded before the listener is bound, so a successful `/health`
/// means the host is ready to transcribe; a model that cannot load exits non-zero without a server.
pub async fn run_server(host: &str, port: u16, model_dir: &Path) -> Result<(), String> {
    let recognizer = load_recognizer(model_dir)?;
    let state = AppState {
        recognizer: Arc::new(Mutex::new(recognizer)),
    };
    let app = Router::new()
        .route("/health", get(health))
        .route("/v1/audio/transcriptions", post(transcribe))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(format!("{host}:{port}"))
        .await
        .map_err(|e| format!("cannot listen on {host}:{port}: {e}"))?;
    axum::serve(listener, app)
        .await
        .map_err(|e| format!("the audio server stopped: {e}"))
}

async fn health() -> Json<Value> {
    Json(json!({"status": "ok"}))
}

async fn transcribe(State(state): State<AppState>, mut multipart: Multipart) -> Response {
    let mut audio: Option<Vec<u8>> = None;
    let mut requested_model: Option<String> = None;
    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(e) => return bad_request(format!("the multipart body is invalid: {e}")),
        };
        match field.name().unwrap_or_default() {
            "file" => match field.bytes().await {
                Ok(bytes) => audio = Some(bytes.to_vec()),
                Err(e) => return bad_request(format!("the file field could not be read: {e}")),
            },
            "model" => match field.text().await {
                Ok(text) => requested_model = Some(text),
                Err(e) => return bad_request(format!("the model field could not be read: {e}")),
            },
            _ => {}
        }
    }
    let audio = match audio {
        Some(audio) if !audio.is_empty() => audio,
        _ => return bad_request("the request has no non-empty file field".into()),
    };
    let (sample_rate, samples) = match decode_wav(&audio) {
        Ok(v) => v,
        Err(e) => return bad_request(e),
    };
    let text = {
        let recognizer = match state.recognizer.lock() {
            Ok(guard) => guard,
            Err(_) => return server_error("the recognizer lock is poisoned"),
        };
        let stream = recognizer.create_stream();
        stream.accept_waveform(sample_rate, &samples);
        recognizer.decode(&stream);
        match stream.get_result() {
            Some(result) => result.text,
            None => return server_error("sherpa-onnx returned no result"),
        }
    };
    let _ = requested_model;
    (StatusCode::OK, Json(json!({"text": text}))).into_response()
}

fn bad_request(message: String) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": message}))).into_response()
}

fn server_error(message: &str) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({"error": message})),
    )
        .into_response()
}

/// Read a WAV from memory. The proof's sample is 16 kHz mono PCM; a stereo or other sample rate is
/// refused with a sentence rather than silently resampled.
fn decode_wav(bytes: &[u8]) -> Result<(i32, Vec<f32>), String> {
    let mut reader =
        hound::WavReader::new(Cursor::new(bytes)).map_err(|e| format!("not a WAV file: {e}"))?;
    let spec = reader.spec();
    if spec.sample_rate != 16_000 {
        return Err(format!(
            "the WAV sample rate is {} Hz; the audio host accepts 16000 Hz",
            spec.sample_rate
        ));
    }
    let mut samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Int if spec.bits_per_sample == 16 => reader
            .samples::<i16>()
            .map(|s| s.map(|v| v as f32 / 32768.0))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("the WAV samples could not be read: {e}"))?,
        hound::SampleFormat::Float if spec.bits_per_sample == 32 => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("the WAV samples could not be read: {e}"))?,
        _ => {
            return Err(format!(
                "the WAV is {} bits; the audio host accepts 16-bit PCM or 32-bit float",
                spec.bits_per_sample
            ))
        }
    };
    if spec.channels > 1 {
        let channels = spec.channels as usize;
        samples = samples
            .chunks(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32)
            .collect();
    }
    if samples.is_empty() {
        return Err("the WAV has no samples".into());
    }
    Ok((spec.sample_rate as i32, samples))
}

fn load_recognizer(model_dir: &Path) -> Result<OfflineRecognizer, String> {
    if !model_dir.is_dir() {
        return Err(format!(
            "the model folder is missing: {}",
            model_dir.display()
        ));
    }
    let tokens = find_file(model_dir, "tokens.txt")
        .or_else(|| find_file(model_dir, "tiny-tokens.txt"))
        .ok_or_else(|| format!("no tokens.txt in {}", model_dir.display()))?;
    let mut config = OfflineRecognizerConfig::default();
    config.model_config.tokens = Some(tokens.to_string_lossy().into_owned());
    config.model_config.num_threads = 4;
    if let (Some(encoder), Some(decoder)) = (
        find_file(model_dir, "encoder.int8.onnx").or_else(|| find_file(model_dir, "encoder.onnx")),
        find_file(model_dir, "decoder.int8.onnx").or_else(|| find_file(model_dir, "decoder.onnx")),
    ) {
        config.model_config.whisper = OfflineWhisperModelConfig {
            encoder: Some(encoder.to_string_lossy().into_owned()),
            decoder: Some(decoder.to_string_lossy().into_owned()),
            language: None,
            task: Some("transcribe".into()),
            tail_paddings: 0,
            enable_token_timestamps: false,
            enable_segment_timestamps: false,
        };
    } else if let Some(model) =
        find_file(model_dir, "model.int8.onnx").or_else(|| find_file(model_dir, "model.onnx"))
    {
        config.model_config.sense_voice = OfflineSenseVoiceModelConfig {
            model: Some(model.to_string_lossy().into_owned()),
            language: Some("auto".into()),
            use_itn: true,
        };
    } else {
        return Err(format!(
            "no sherpa-onnx Whisper or SenseVoice model found in {}",
            model_dir.display()
        ));
    }
    OfflineRecognizer::create(&config).ok_or_else(|| {
        format!(
            "sherpa-onnx could not create a recognizer for {}",
            model_dir.display()
        )
    })
}

fn find_file(dir: &Path, suffix: &str) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(suffix))
        })
        .collect();
    found.sort();
    found.into_iter().next()
}
