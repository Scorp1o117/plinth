//! One local VITS model per sidecar, with optional speaker configuration.
use std::io::Cursor;
use std::net::IpAddr;
use std::path::Path;
use std::sync::Arc;

use axum::extract::{rejection::JsonRejection, DefaultBodyLimit, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::json;
use sherpa_onnx::{GenerationConfig, OfflineTts, OfflineTtsConfig, OfflineTtsVitsModelConfig};
use tokio::sync::Mutex;

use super::{bad_request, health, serve, server_error};

/// A public identifier and the speaker it denotes in this particular model.
/// Neither is inferred from a directory, a request or an engine default.
pub struct SpeechVoice {
    pub name: String,
    pub sid: i32,
}

/// An optional request identifier and an independent engine override.
#[derive(Default)]
pub struct SpeechOptions {
    pub name: Option<String>,
    pub sid: Option<i32>,
}

impl From<SpeechVoice> for SpeechOptions {
    fn from(voice: SpeechVoice) -> Self {
        Self {
            name: Some(voice.name),
            sid: Some(voice.sid),
        }
    }
}

impl SpeechOptions {
    pub(super) fn validate(
        &self,
        model: Option<&str>,
        alias: Option<&str>,
    ) -> Result<(), &'static str> {
        if [model, alias, self.name.as_deref()]
            .into_iter()
            .flatten()
            .any(|s| s.trim().is_empty())
        {
            return Err("configured speech names must not be blank");
        }
        if self.sid.is_some_and(|sid| sid < 0) {
            return Err("speaker ID must be non-negative");
        }
        Ok(())
    }

    fn generation_config(&self, count: i32) -> Result<GenerationConfig, String> {
        let mut config = GenerationConfig::default();
        if let Some(sid) = self.sid {
            config.sid = sid;
        }
        // Single-speaker VITS exports can report zero speakers but still accept SID 0.
        let sid_limit = if count == 0 { 1 } else { count };
        if !(0..sid_limit).contains(&config.sid) {
            return Err(format!(
                "speaker ID {} is unavailable on this model ({count} speakers)",
                config.sid
            ));
        }
        Ok(config)
    }
}

pub(super) fn check_directory(dir: &Path) -> Result<(), &'static str> {
    let name = dir
        .to_str()
        .ok_or("speech requires a UTF-8 model directory")?;
    // A comma separates multiple lexicons in sherpa. Do not let a directory
    // name turn the one configured lexicon into a list of unrelated files.
    if name.contains([',', '\0']) || name.contains("://") || name.starts_with("//") {
        return Err("speech requires a local model directory without commas");
    }
    #[cfg(windows)]
    if let Some(std::path::Component::Prefix(p)) = dir.components().next() {
        use std::path::Prefix;
        if !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) {
            return Err("speech requires a local model directory");
        }
    }
    Ok(())
}

fn load(dir: &Path) -> Result<OfflineTts, String> {
    check_directory(dir)?;
    let component = |name: &str| {
        let path = dir.join(name);
        if !path.is_file() {
            return Err(format!("the configured VITS folder is missing {name}"));
        }
        Ok(Some(path.to_string_lossy().into_owned()))
    };
    let mut config = OfflineTtsConfig::default();
    config.model.provider = Some("cpu".into());
    config.model.num_threads = 1;
    config.model.vits = OfflineTtsVitsModelConfig {
        model: component("model.onnx")?,
        tokens: component("tokens.txt")?,
        lexicon: component("lexicon.txt")?,
        ..Default::default()
    };
    config.max_num_sentences = 1;
    config.silence_scale = 0.2;
    OfflineTts::create(&config).ok_or_else(|| "sherpa-onnx could not load the VITS model".into())
}

struct SpeechState {
    model: Option<String>,
    alias: Option<String>,
    voice: Option<String>,
    config: GenerationConfig,
    engine: Arc<Mutex<OfflineTts>>,
}

/// Load the model before binding. No ASR inference or directory discovery in this mode.
pub async fn run_speech_server(
    host: &str,
    port: u16,
    dir: &Path,
    model: String,
    alias: Option<String>,
    voice: SpeechVoice,
) -> Result<(), String> {
    run_speech_server_with_options(host, port, dir, Some(model), alias, voice.into()).await
}

/// Speech is selected by the caller, independently of model and voice labels.
pub async fn run_speech_server_with_options(
    host: &str,
    port: u16,
    dir: &Path,
    model: Option<String>,
    alias: Option<String>,
    options: SpeechOptions,
) -> Result<(), String> {
    options.validate(model.as_deref(), alias.as_deref())?;
    let host = match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) if ip.is_loopback() => ip.to_string(),
        Ok(IpAddr::V6(ip)) if ip.is_loopback() => format!("[{ip}]"),
        _ => return Err("speech requires a loopback IP address".into()),
    };
    let engine = load(dir)?;
    let state = SpeechState {
        config: options.generation_config(engine.num_speakers())?,
        engine: Arc::new(Mutex::new(engine)),
        model,
        alias,
        voice: options.name,
    };
    let app = Router::new()
        .route("/health", get(health))
        .route(
            "/v1/audio/speech",
            post(speech).layer(DefaultBodyLimit::max(16 * 1024)),
        )
        .with_state(Arc::new(state));
    serve(&host, port, app).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default, deserialize_with = "identifier")]
    model: Option<String>,
    #[serde(default, deserialize_with = "identifier")]
    voice: Option<String>,
    input: String,
    #[serde(default = "wav")]
    response_format: String,
}

// Only omission means "use this host". Explicit null must fail like any non-string.
fn identifier<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    String::deserialize(d).map(Some)
}

fn wav() -> String {
    "wav".into()
}

impl Request {
    fn validate(
        &self,
        model: Option<&str>,
        alias: Option<&str>,
        voice: Option<&str>,
    ) -> Result<(), &'static str> {
        if self.model.is_some() && self.model.as_deref() != model && self.model.as_deref() != alias
        {
            return Err("the requested model does not match the loaded model's name or alias");
        }
        if self.voice.is_some() && self.voice.as_deref() != voice {
            return Err("the requested voice does not match the configured voice");
        }
        if self.response_format != "wav" {
            return Err("only response_format wav is supported");
        }
        if self.input.trim().is_empty()
            || self.input.contains('\0')
            || self.input.chars().count() > 256
        {
            return Err("input must contain nonblank text, no NUL and at most 256 characters");
        }
        Ok(())
    }
}

async fn speech(
    State(state): State<Arc<SpeechState>>,
    body: Result<Json<Request>, JsonRejection>,
) -> Response {
    let request = match body {
        Ok(Json(request)) => request,
        Err(e) => {
            let status = match e.status() {
                s @ (StatusCode::PAYLOAD_TOO_LARGE | StatusCode::UNSUPPORTED_MEDIA_TYPE) => s,
                _ => StatusCode::BAD_REQUEST,
            };
            // Deserializer diagnostics can contain untrusted request text.
            return (status, Json(json!({"error": "expected JSON with input and optional model, voice and response_format"}))).into_response();
        }
    };
    if let Err(message) = request.validate(
        state.model.as_deref(),
        state.alias.as_deref(),
        state.voice.as_deref(),
    ) {
        return bad_request(message.into());
    }
    // No queue. Keep the permit inside the native call even if the client disconnects.
    let Ok(engine) = state.engine.clone().try_lock_owned() else {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({"error": "speech synthesis is busy"})),
        )
            .into_response();
    };
    let result = tokio::task::spawn_blocking(move || {
        let audio = engine
            .generate_with_config::<fn(&[f32], f32) -> bool>(&request.input, &state.config, None)
            .ok_or("sherpa-onnx returned no speech")?;
        encode_wav(audio.sample_rate(), audio.samples())
    })
    .await;
    match result {
        Ok(Ok(bytes)) => (
            [
                (header::CONTENT_TYPE, "audio/wav"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            bytes,
        )
            .into_response(),
        Ok(Err(message)) => server_error(message),
        Err(_) => server_error("the speech worker stopped"),
    }
}

fn encode_wav(rate: i32, samples: &[f32]) -> Result<Vec<u8>, &'static str> {
    if rate <= 0 || samples.is_empty() || samples.len() > 16 * 1024 * 1024 {
        return Err("sherpa-onnx returned an invalid or oversized waveform");
    }
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: rate as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut bytes = Vec::with_capacity(44 + 2 * samples.len());
    let error = "could not encode the speech WAV";
    let mut writer = hound::WavWriter::new(Cursor::new(&mut bytes), spec).map_err(|_| error)?;
    let mut audible = false;
    for &v in samples {
        if !v.is_finite() {
            return Err("sherpa-onnx returned non-finite samples");
        }
        let pcm = (v.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        audible |= pcm != 0;
        writer.write_sample(pcm).map_err(|_| error)?;
    }
    writer.finalize().map_err(|_| error)?;
    if !audible {
        return Err("sherpa-onnx returned only silence");
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_is_required_and_explicit_fields_are_unique_and_typed() {
        for body in [
            r#"{"model":"m","voice":"v"}"#,
            r#"{"input":"ok","model":null}"#,
            r#"{"input":"ok","voice":null}"#,
            r#"{"input":"ok","voice":0}"#,
            r#"{"model":"m","voice":"v","input":"ok","voice":"v"}"#,
            r#"{"model":"m","model":"m","voice":"v","input":"ok"}"#,
            r#"{"model":"m","voice":"v","input":"ok","input":"ok"}"#,
            r#"{"model":"m","voice":"v","input":"ok","response_format":null}"#,
            r#"{"model":"m","voice":"v","input":"ok","sid":1}"#,
        ] {
            assert!(serde_json::from_str::<Request>(body).is_err());
        }
    }

    #[test]
    fn only_omission_uses_the_loaded_model_and_speaker() {
        let parse = |body| serde_json::from_str::<Request>(body).unwrap();
        let unnamed = parse(r#"{"input":"ok"}"#);
        assert!(unnamed.validate(None, None, None).is_ok());
        assert!(unnamed.validate(Some("m"), None, Some("v")).is_ok());
        let model = parse(r#"{"model":"m","input":"ok"}"#);
        assert!(model.validate(None, None, None).is_err());
        assert!(model.validate(None, Some("m"), None).is_ok());
        let voice = parse(r#"{"voice":"v","input":"ok"}"#);
        assert!(voice.validate(None, None, None).is_err());
        assert!(voice.validate(None, None, Some("v")).is_ok());
        for body in [
            r#"{"voice":"","input":"ok"}"#,
            r#"{"model":" ","input":"ok"}"#,
        ] {
            assert!(parse(body).validate(Some("m"), None, Some("v")).is_err());
        }
    }

    #[test]
    fn zero_speaker_count_accepts_the_engine_default() {
        let options = SpeechOptions::default();
        assert_eq!(
            options.generation_config(0).unwrap().sid,
            GenerationConfig::default().sid
        );
    }

    #[test]
    fn single_speaker_exports_accept_only_explicit_zero() {
        let mut options = SpeechOptions::default();
        for count in [0, 1] {
            for sid in [-1, 1, i32::MAX] {
                options.sid = Some(sid);
                assert!(options.generation_config(count).is_err());
            }
            options.sid = Some(0);
            assert_eq!(options.generation_config(count).unwrap().sid, 0);
        }
    }

    #[test]
    fn speaker_selection_keeps_engine_defaults_and_checks_overrides() {
        let mut options = SpeechOptions::default();
        assert!(options.generation_config(-1).is_err());
        assert_eq!(
            options.generation_config(1).unwrap().sid,
            GenerationConfig::default().sid
        );
        options.name = Some("label".into());
        assert_eq!(
            options.generation_config(4).unwrap().sid,
            GenerationConfig::default().sid
        );
        options.sid = Some(3);
        assert_eq!(options.generation_config(4).unwrap().sid, 3);
        assert!(options.generation_config(3).is_err());
        options.sid = Some(-1);
        assert!(options.generation_config(4).is_err());
    }

    #[test]
    fn exact_binding_and_bounded_utf8_input() {
        let mut req: Request =
            serde_json::from_str(r#"{"model":"别名","voice":"A","input":"混读 hello"}"#).unwrap();
        let check = |r: &Request| r.validate(Some("test"), Some("别名"), Some("A"));
        assert!(check(&req).is_ok());
        for name in ["TEST", "test ", "", "../test", " 别名"] {
            req.model = Some(name.into());
            assert!(check(&req).is_err());
        }
        req.model = Some("test".into());
        req.voice = Some("a".into());
        assert!(check(&req).is_err());
        req.voice = Some("A".into());
        for text in ["", " \t\n", "hello\0world", &"中".repeat(257)] {
            req.input = text.into();
            assert!(check(&req).is_err());
        }
        req.input = "中".repeat(256);
        assert!(check(&req).is_ok());
        req.response_format = "mp3".into();
        assert!(check(&req).is_err());
    }

    #[test]
    fn reject_path_lists_and_network_locations() {
        for dir in ["a,b", "//server/share", "https://example.invalid"] {
            assert!(check_directory(Path::new(dir)).is_err());
        }
        #[cfg(windows)]
        assert!(check_directory(Path::new(r"\\server\share")).is_err());
    }

    #[test]
    fn wav_preserves_rate_clips_and_rejects_bad_or_silent_samples() {
        for samples in [&[][..], &[0.0], &[f32::NAN], &[1.0, f32::INFINITY]] {
            assert!(encode_wav(44_100, samples).is_err());
        }
        assert!(encode_wav(0, &[1.0]).is_err());
        let data = encode_wav(44_100, &[-2.0, 0.0, 2.0]).unwrap();
        let mut wav = hound::WavReader::new(Cursor::new(data)).unwrap();
        assert_eq!(wav.spec().sample_rate, 44_100);
        assert_eq!(
            wav.samples::<i16>().collect::<Result<Vec<_>, _>>().unwrap(),
            [-32767, 0, 32767]
        );
    }
}
