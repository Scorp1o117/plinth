//! Minimal sherpa-onnx audio host and its `plinth.engine/v1` description.
//!
//! This is a proof that the frozen contract fits a non-LLM service. It is not the ASR/TTS product
//! feature: no model manager, no UI, no gateway route. One model per process:
//!
//! * `GET /health`
//! * by default, `POST /v1/audio/transcriptions` (multipart `file` and optional `model`). An explicit
//!   model must match the loaded model's configured name or alias exactly.
//! * in explicit VITS speech mode, `POST /v1/audio/speech` (JSON to WAV) instead.
//!
//! `AudioEngine` implements [`contract::Engine`] for the build: it describes, checks capabilities
//! and returns a [`contract::LaunchSpec`] on the caller's port. It never starts or stops the host;
//! the registry owns the process tree, exactly as for llama.cpp.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, FromRequest, Multipart, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, MethodRouter};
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

mod speech;
pub use speech::{run_speech_server, run_speech_server_with_options, SpeechOptions, SpeechVoice};

/// Operation names for a future route table. Contract v1 has no free-form feature list.
pub const CAPABILITY_TRANSCRIBE: &str = "audio.transcribe";
pub const CAPABILITY_SPEECH: &str = "audio.speech";

/// The contract value for the audio sidecar. It looks at the `Prepared` value and the build, never
/// at a global instance.
pub struct AudioEngine {
    manifest: EngineManifest,
    speech: Option<SpeechOptions>,
}

impl AudioEngine {
    pub fn new(manifest: EngineManifest) -> Self {
        Self {
            manifest,
            speech: None,
        }
    }

    /// Opt into VITS. Use a named SpeechVoice or SpeechOptions::default() for engine defaults.
    pub fn speech(manifest: EngineManifest, voice: impl Into<SpeechOptions>) -> Self {
        Self {
            manifest,
            speech: Some(voice.into()),
        }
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
        if let Some(voice) = &self.speech {
            voice
                .validate(
                    Some(&prepared.model.name),
                    prepared.options.alias.as_deref(),
                )
                .map_err(|e| ContractError::blocked(BlockCode::InvalidLaunchSpec, e))?;
        }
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
        if self.speech.is_some() {
            speech::check_directory(model_dir)
                .map_err(|e| ContractError::blocked(BlockCode::InvalidLaunchSpec, e))?;
        }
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
        if let Some(voice) = &self.speech {
            if voice.name.is_none() || voice.sid.is_none() {
                args.push("--speech".into());
            }
            if let Some(name) = &voice.name {
                args.push(format!("--tts-voice={name}"));
            }
            if let Some(sid) = voice.sid {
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
    model_names: Arc<[String]>,
}

/// Start the sidecar. The model is loaded before the listener is bound, so a successful `/health`
/// means the host is ready to transcribe; a model that cannot load exits non-zero without a server.
pub async fn run_server(host: &str, port: u16, model_dir: &Path) -> Result<(), String> {
    run_server_with_names(host, port, model_dir, None, None).await
}

/// Bind request identifiers to this single recognizer. A folder alone supplies no public name:
/// callers without a configured name or alias can still omit the multipart `model` field.
pub async fn run_server_with_names(
    host: &str,
    port: u16,
    model_dir: &Path,
    model_name: Option<String>,
    alias: Option<String>,
) -> Result<(), String> {
    let recognizer = load_recognizer(model_dir)?;
    let state = AppState {
        recognizer: Arc::new(Mutex::new(recognizer)),
        model_names: [model_name, alias]
            .into_iter()
            .flatten()
            .filter(|name| !name.trim().is_empty())
            .collect(),
    };
    let app = Router::new()
        .route("/health", get(health))
        .route(
            "/v1/audio/transcriptions",
            transcription_route(post(transcribe)),
        )
        .with_state(state);
    serve(host, port, app).await
}

async fn serve(host: &str, port: u16, app: Router) -> Result<(), String> {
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

// Match the desktop WAV contract. Allow bounded space for the filename,
// model identity, MIME headers and boundaries, including non-ASCII labels.
const MAX_TRANSCRIPTION_FILE: usize = 8 * 1024 * 1024;
const MAX_TRANSCRIPTION_OVERHEAD: usize = 16 * 1024;
const MAX_TRANSCRIPTION_BODY: usize = MAX_TRANSCRIPTION_FILE + MAX_TRANSCRIPTION_OVERHEAD;

fn transcription_route<S: Clone + Send + Sync + 'static>(route: MethodRouter<S>) -> MethodRouter<S> {
    route.layer(DefaultBodyLimit::max(MAX_TRANSCRIPTION_BODY))
}

async fn transcription_upload(request: Request, names: &[String]) -> Result<Bytes, Response> {
    // Multipart may finish at the closing boundary without reading the entire
    // stream. Count the full body first, including chunked uploads and epilogues.
    let (parts, body) = request.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_TRANSCRIPTION_BODY)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE.into_response())?;
    let total = bytes.len();
    let request = Request::from_parts(parts, Body::from(bytes));
    let form = Multipart::from_request(request, &())
        .await
        .map_err(IntoResponse::into_response)?;
    let audio = transcription_file(form, names).await.map_err(bad_request)?;
    if audio.len() > MAX_TRANSCRIPTION_FILE
        || total.saturating_sub(audio.len()) > MAX_TRANSCRIPTION_OVERHEAD
    {
        return Err(StatusCode::PAYLOAD_TOO_LARGE.into_response());
    }
    Ok(audio)
}

async fn transcription_file(
    mut multipart: Multipart,
    model_names: &[String],
) -> Result<Bytes, String> {
    let mut audio = None;
    let mut model = None;
    let mut duplicate_model = false;
    // Consume the form even when a bad model precedes a large file. Closing the connection
    // mid-upload can hide the JSON error from the client.
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| format!("the multipart body is invalid: {e}"))?
    {
        match field.name().unwrap_or_default() {
            "file" => {
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|e| format!("the file field could not be read: {e}"))?;
                if audio.replace(bytes).is_some() {
                    return Err("the file field must appear at most once".into());
                }
            }
            "model" => {
                let bytes = field
                    .bytes()
                    .await
                    .map_err(|e| format!("the model field could not be read: {e}"))?;
                duplicate_model |= model.replace(bytes).is_some();
            }
            _ => {}
        }
    }
    if duplicate_model {
        return Err("the model field must appear at most once".into());
    }
    if let Some(bytes) = model {
        let requested = std::str::from_utf8(&bytes).map_err(|_| "the model field must be UTF-8")?;
        if requested.trim().is_empty() {
            return Err("the model field must not be blank".into());
        }
        if model_names.is_empty() {
            return Err(
                "no model name or alias is configured on this host. Omit the model field".into(),
            );
        }
        if !model_names.iter().any(|name| name == requested) {
            return Err(
                "the requested model does not match the loaded model's name or alias".into(),
            );
        }
    }
    audio
        .filter(|data| !data.is_empty())
        .ok_or_else(|| "the request has no non-empty file field".into())
}

async fn transcribe(State(state): State<AppState>, request: Request) -> Response {
    let audio = match transcription_upload(request, &state.model_names).await {
        Ok(audio) => audio,
        Err(response) => return response,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn transcription_upload_limits_are_local_and_include_multipart_overhead() {
        async fn receive(req: Request) -> Response {
            match transcription_upload(req, &["fixture".into()]).await {
                Ok(audio) => audio.len().to_string().into_response(),
                Err(response) => response,
            }
        }
        let app = Router::new()
            .route("/v1/audio/transcriptions", transcription_route(post(receive)))
            .route("/control", post(|_: Bytes| async { StatusCode::OK }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().timeout(Duration::from_secs(10)).build().unwrap();
        let send = |body: Vec<u8>| client
            .post(format!("http://{addr}/v1/audio/transcriptions"))
            .header("content-type", "multipart/form-data; boundary=test")
            .body(body)
            .send();
        let form = |size| {
            let mut body = b"--test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"fixture.wav\"\r\nContent-Type: audio/wav\r\n\r\n".to_vec();
            body.resize(body.len() + size, 0);
            body.extend_from_slice(b"\r\n--test\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\nfixture\r\n--test--\r\n");
            body
        };
        for size in [2 * 1024 * 1024 + 1, MAX_TRANSCRIPTION_FILE] {
            let response = send(form(size)).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.text().await.unwrap(), size.to_string());
        }
        let mut exact = form(MAX_TRANSCRIPTION_FILE);
        exact.resize(MAX_TRANSCRIPTION_BODY, b' ');
        assert_eq!(send(exact.clone()).await.unwrap().status(), StatusCode::OK);
        exact.push(b' ');
        assert_eq!(send(exact).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(send(form(MAX_TRANSCRIPTION_FILE + 1)).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
        let mut padded = form(64);
        padded.resize(64 + MAX_TRANSCRIPTION_OVERHEAD + 1, b' ');
        assert_eq!(send(padded).await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
        let mut duplicate = b"--test\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\nwav\r\n".to_vec();
        duplicate.extend_from_slice(&form(64));
        assert_eq!(send(duplicate).await.unwrap().status(), StatusCode::BAD_REQUEST);
        let control = client.post(format!("http://{addr}/control"))
            .body(vec![0; 2 * 1024 * 1024 + 1]).send().await.unwrap();
        assert_eq!(control.status(), StatusCode::PAYLOAD_TOO_LARGE);
        server.abort();
    }

    // Exercise the multipart parser without a native model or a network listener.
    async fn request(models: &[&[u8]], names: &[String]) -> Result<Bytes, String> {
        let mut body =
            b"--test\r\nContent-Disposition: form-data; name=\"file\"\r\n\r\nwav\r\n".to_vec();
        for model in models {
            body.extend_from_slice(
                b"--test\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n",
            );
            body.extend_from_slice(model);
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--test--\r\n");
        let req = Request::builder()
            .header("content-type", "multipart/form-data; boundary=test")
            .body(Body::from(body))
            .unwrap();
        let form = Multipart::from_request(req, &()).await.unwrap();
        transcription_file(form, names).await
    }

    #[tokio::test]
    async fn unnamed_host_accepts_only_omitted_model() {
        assert_eq!(request(&[], &[]).await.unwrap(), "wav");
        let error = request(&[b"folder"], &[]).await.unwrap_err();
        assert!(error.contains("no model name or alias"));
    }

    #[tokio::test]
    async fn model_is_an_exact_identifier_for_one_recognizer() {
        let names = ["test-asr".into(), "听写".into()];
        assert_eq!(request(&[], &names).await.unwrap(), "wav");
        for name in &names {
            assert_eq!(request(&[name.as_bytes()], &names).await.unwrap(), "wav");
        }
        for invalid in [
            b"" as &[u8],
            b"  ",
            b"TEST-ASR",
            b"test-asr ",
            b"../test-asr",
            b"\xff",
        ] {
            assert!(request(&[invalid], &names)
                .await
                .unwrap_err()
                .contains("model"));
        }
        let duplicate = request(&[b"test-asr", b"test-asr"], &names)
            .await
            .unwrap_err();
        assert!(duplicate.contains("at most once"));
    }
}
