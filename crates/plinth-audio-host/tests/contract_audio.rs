//! The real-model proof for the minimal audio sidecar (Nexus phase 2b).
//!
//! Ignored by default. It needs a sherpa-onnx Whisper-tiny or SenseVoice folder in
//! `PLINTH_AUDIO_MODEL`, a short 16 kHz WAV (default: the model's `test_wavs/0.wav`) in
//! `PLINTH_AUDIO_WAV`, and a scratch folder in `PLINTH_AUDIO_TEST_DIR`. It launches the host through
//! `contract::Engine`, probes `/health`, transcribes the WAV over the OpenAI-compatible multipart
//! endpoint, stops it, and checks the port and process tree are gone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use plinth_audio_host::{manifest_for, AudioEngine, SpeechOptions, SpeechVoice};
use plinth_engines::contract::{
    Engine, EngineBuild, EngineKey, ModelFormat, ModelRef, Prepared, Readiness,
};
use plinth_engines::hardware::HardwareFacts;
use plinth_engines::supervisor::free_port;
use plinth_engines::types::{Backend, LaunchOptions, Preset, PresetId};
use serde_json::json;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.trim().is_empty())
}

fn test_dir() -> PathBuf {
    let dir = env("PLINTH_AUDIO_TEST_DIR")
        .map(PathBuf::from)
        .expect("PLINTH_AUDIO_TEST_DIR must name a scratch folder");
    std::fs::create_dir_all(&dir).expect("the test folder can be made");
    dir
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        let output = Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        output.is_ok_and(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            text.split_whitespace().any(|word| word == pid.to_string())
        })
    }
    #[cfg(not(windows))]
    {
        Command::new("ps")
            .args(["-p", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}")
            .parse()
            .expect("a loopback address"),
        Duration::from_millis(300),
    )
    .is_ok()
}

struct Running {
    child: Child,
    log: PathBuf,
    port: u16,
}

impl Running {
    fn start(spec: &plinth_engines::contract::LaunchSpec, canonical: &Path, dir: &Path) -> Running {
        let port = spec.endpoint.port;
        let log = dir.join(format!("audio-{port}.log"));
        let out = std::fs::File::create(&log).expect("the host log can be created");
        let err = out.try_clone().expect("the host log can be shared");
        let mut command = Command::new(canonical);
        command
            .args(&spec.args)
            .envs(&spec.env)
            .env("TMP", dir)
            .env("TEMP", dir)
            .current_dir(&spec.cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err));
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let child = command
            .spawn()
            .unwrap_or_else(|e| panic!("the audio host could not be started: {e}"));
        Running { child, log, port }
    }

    fn pid(&self) -> u32 {
        self.child.id()
    }

    fn log_tail(&self) -> String {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .rev()
            .take(20)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn terminate(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(windows)]
        {
            let _ = Command::new("taskkill")
                .args(["/PID", &self.pid().to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        #[cfg(not(windows))]
        {
            let _ = self.child.kill();
        }
        let status = self
            .child
            .wait()
            .expect("the audio host process can be waited for");
        if !status.success() {
            eprintln!(
                "port {} (pid {}) exited with {status}; last log lines:\n{}",
                self.port,
                self.pid(),
                self.log_tail()
            );
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        // A panic before the explicit stop must not leave a host behind.
        self.terminate();
    }
}

async fn wait_ready(
    engine: &AudioEngine,
    spec: &plinth_engines::contract::LaunchSpec,
    running: &Running,
    timeout: Duration,
) -> Duration {
    let started = Instant::now();
    loop {
        match engine.health(spec).await.state {
            Readiness::Ready => return started.elapsed(),
            Readiness::Refused(error) => panic!(
                "port {} (pid {}) refused readiness: {}; last log lines:\n{}",
                running.port,
                running.pid(),
                error.message,
                running.log_tail()
            ),
            Readiness::Loading => {}
        }
        if started.elapsed() > timeout {
            panic!(
                "port {} (pid {}) was not ready after {timeout:?}; last log lines:\n{}",
                running.port,
                running.pid(),
                running.log_tail()
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn transcribe(
    port: u16,
    wav: &[u8],
    models: &[&str],
) -> (reqwest::StatusCode, serde_json::Value) {
    let file = reqwest::multipart::Part::bytes(wav.to_vec())
        .file_name("sample.wav")
        .mime_str("audio/wav")
        .expect("the WAV MIME type is valid");
    let mut form = reqwest::multipart::Form::new();
    for model in models {
        form = form.text("model", (*model).to_owned());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .no_proxy()
        .build()
        .expect("the transcription client can be built");
    let response = client
        .post(format!("http://127.0.0.1:{port}/v1/audio/transcriptions"))
        .multipart(form.part("file", file))
        .send()
        .await
        .unwrap_or_else(|e| panic!("transcription on port {port} failed: {e}"));
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    let value: serde_json::Value = serde_json::from_str(&body)
        .unwrap_or_else(|e| panic!("transcription on port {port} was not JSON: {e}"));
    (status, value)
}

async fn wait_closed(port: u16) {
    let started = Instant::now();
    while port_open(port) {
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "port {port} is still open after the stop"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn fixture(model_dir: &Path, name: &str, alias: &str) -> (Prepared, Preset, HardwareFacts) {
    let bin = PathBuf::from(env!("CARGO_BIN_EXE_plinth-audio-host"));
    let build_dir = bin
        .parent()
        .expect("the audio host binary has a folder")
        .to_path_buf();
    let build = EngineBuild {
        engine_id: EngineKey::new(EngineKey::AUDIO).expect("the audio engine key is valid"),
        version: env!("CARGO_PKG_VERSION").into(),
        backend: Backend::Cpu,
        commit: None,
        build_dir,
        executable: bin,
        toolchain: String::new(),
        arch: std::env::consts::ARCH.into(),
    };
    let model = ModelRef {
        name: name.into(),
        format: ModelFormat::SherpaOnnx,
        files: vec![model_dir.to_path_buf()],
        companions: Vec::new(),
        total_bytes: 0,
    };
    let options = LaunchOptions {
        alias: Some(alias.into()),
        ..Default::default()
    };
    let prepared = Prepared {
        build,
        model,
        options,
        artifacts: BTreeMap::<String, PathBuf>::new(),
        fingerprint: format!("pec-v1-audio-proof-{}", std::process::id()),
    };
    let hw = HardwareFacts {
        gpus: Vec::new(),
        ram_total_bytes: 0,
        ram_free_bytes: None,
    };
    let preset = Preset {
        id: PresetId::Balanced,
        label: "Balanced".into(),
        summary: "The audio proof preset.".into(),
    };
    (prepared, preset, hw)
}

#[tokio::test]
#[ignore = "needs PLINTH_AUDIO_MODEL, PLINTH_AUDIO_TEST_DIR and a 16 kHz WAV"]
async fn pec_v1_audio_sidecar_follows_the_same_lifecycle() {
    assert_eq!(plinth_audio_host::CAPABILITY_TRANSCRIBE, "audio.transcribe");
    let model_dir = PathBuf::from(env("PLINTH_AUDIO_MODEL").expect("set PLINTH_AUDIO_MODEL"));
    assert!(
        model_dir.is_dir(),
        "the model folder {} is missing",
        model_dir.display()
    );
    let wav_path = env("PLINTH_AUDIO_WAV")
        .map(PathBuf::from)
        .unwrap_or_else(|| model_dir.join("test_wavs").join("0.wav"));
    let wav = std::fs::read(&wav_path)
        .unwrap_or_else(|e| panic!("the WAV {} cannot be read: {e}", wav_path.display()));
    let (prepared, preset, hw) = fixture(&model_dir, "test-asr", "local-dictation");
    let engine = AudioEngine::new(manifest_for(&prepared.build));
    let build_dir = &prepared.build.build_dir;
    let port = free_port().expect("a free port for the audio host");
    let spec = engine
        .launch(&prepared, &preset, &hw, port)
        .expect("the audio host's launch spec");
    assert_eq!(spec.endpoint.port, port);
    assert_eq!(spec.endpoint.alias, "local-dictation");
    let canonical = spec
        .validate(build_dir, port)
        .expect("the audio host's spec validates");

    let work = test_dir();
    let mut running = Running::start(&spec, &canonical, &work);
    let ready = wait_ready(&engine, &spec, &running, Duration::from_secs(120)).await;
    eprintln!(
        "audio host: port {port}, pid {}, ready in {ready:?}",
        running.pid()
    );
    for models in [
        &["another-instance"][..],
        &["../test-asr"],
        &[""],
        &["another-instance", "test-asr"],
        &["local-dictation", "another-instance"],
    ] {
        let (status, body) = transcribe(port, &wav, models).await;
        assert_eq!(status, reqwest::StatusCode::BAD_REQUEST, "{models:?}");
        assert!(body["error"].as_str().is_some_and(|s| s.contains("model")));
        assert!(body.get("text").is_none());
    }
    for models in [
        &[prepared.model.name.as_str()][..],
        &[spec.endpoint.alias.as_str()],
        &[],
    ] {
        let (status, body) = transcribe(port, &wav, models).await;
        assert_eq!(status, reqwest::StatusCode::OK, "{models:?}");
        assert!(body["text"].as_str().is_some_and(|s| !s.trim().is_empty()));
    }
    assert_eq!(
        engine.stop(&spec),
        None,
        "the audio host has no graceful request"
    );
    let pid = running.pid();
    running.terminate();
    wait_closed(port).await;
    assert!(
        !pid_alive(pid),
        "the audio host process tree survived the stop"
    );
    eprintln!("audio host stopped: port {port} closed, pid {pid} exited");
}

#[test]
fn speech_is_opt_in_and_preserves_explicit_configuration() {
    let dir = std::env::current_dir().unwrap();
    let (mut prepared, preset, hw) = fixture(&dir, "test", "alias");
    let manifest = || manifest_for(&prepared.build);
    let asr = AudioEngine::new(manifest())
        .launch(&prepared, &preset, &hw, 8080)
        .unwrap();
    assert_eq!(asr.args.len(), 8);
    assert!(!asr.args.iter().any(|arg| arg.starts_with("--tts")));
    for (options, expected) in [
        (SpeechOptions::default(), vec!["--speech"]),
        (
            SpeechOptions {
                name: None,
                sid: Some(3),
            },
            vec!["--speech", "--tts-sid=3"],
        ),
        (
            SpeechOptions {
                name: Some("v".into()),
                sid: None,
            },
            vec!["--speech", "--tts-voice=v"],
        ),
    ] {
        let spec = AudioEngine::speech(manifest(), options)
            .launch(&prepared, &preset, &hw, 8080)
            .unwrap();
        assert_eq!(&spec.args[..8], asr.args);
        assert_eq!(&spec.args[8..], expected);
    }
    for (name, sid) in [("  ", 0), ("test", -1)] {
        let engine = AudioEngine::speech(
            manifest(),
            SpeechVoice {
                name: name.into(),
                sid,
            },
        );
        assert!(engine.launch(&prepared, &preset, &hw, 8080).is_err());
    }
    let engine = AudioEngine::speech(
        manifest(),
        SpeechVoice {
            name: "test".into(),
            sid: 42,
        },
    );
    let tts = engine.launch(&prepared, &preset, &hw, 8080).unwrap();
    assert_eq!(&tts.args[..8], asr.args);
    assert_eq!(&tts.args[8..], ["--tts-voice=test", "--tts-sid=42"]);
    prepared.model.name.clear();
    assert!(engine.launch(&prepared, &preset, &hw, 8080).is_err());
}

#[tokio::test]
#[ignore = "needs PLINTH_TTS_MODEL (local zh/en VITS with SID 0) and PLINTH_AUDIO_TEST_DIR"]
async fn pec_v1_speech_uses_an_explicit_voice_and_returns_pcm() {
    let voice = SpeechVoice {
        name: "--试听 = 1".into(),
        sid: 0,
    };
    check_speech(
        voice.into(),
        &["--tts-voice=--试听 = 1", "--tts-sid=0"],
        &[
            json!({"model":"other","voice":"--试听 = 1","input":"你好"}),
            json!({"model":"test-tts","voice":"other","input":"你好"}),
            json!({"model":"local-reader","voice":"--试听 = 1","input":"  "}),
        ],
        &[
            json!({"model":"test-tts","voice":"--试听 = 1","input":"你好，hello world.","response_format":"wav"}),
            json!({"model":"local-reader","voice":"--试听 = 1","input":"你好，hello world.","response_format":"wav"}),
            json!({"input":"你好，hello world."}),
        ],
    ).await;
}

#[tokio::test]
#[ignore = "needs PLINTH_TTS_MODEL (local zh/en VITS) and PLINTH_AUDIO_TEST_DIR"]
async fn pec_v1_speech_accepts_input_alone_without_inventing_a_voice() {
    check_speech(
        SpeechOptions::default(),
        &["--speech"],
        &[
            json!({"input":"你好","voice":"default"}),
            json!({"input":"你好","model":"different"}),
            json!({"input":"你好","voice":null}),
        ],
        &[json!({"input":"你好，hello world."})],
    )
    .await;
}

async fn check_speech(
    options: SpeechOptions,
    flags: &[&str],
    rejected: &[serde_json::Value],
    accepted: &[serde_json::Value],
) {
    let dir = PathBuf::from(env("PLINTH_TTS_MODEL").expect("set PLINTH_TTS_MODEL"));
    let (prepared, preset, hw) = fixture(&dir, "test-tts", "local-reader");
    let engine = AudioEngine::speech(manifest_for(&prepared.build), options);
    let port = free_port().unwrap();
    let spec = engine.launch(&prepared, &preset, &hw, port).unwrap();
    assert_eq!(&spec.args[8..], flags);
    let canonical = spec.validate(&prepared.build.build_dir, port).unwrap();
    let mut running = Running::start(&spec, &canonical, &test_dir());
    let ready = wait_ready(&engine, &spec, &running, Duration::from_secs(120)).await;
    let pid = running.pid();
    eprintln!("speech host: port {port}, pid {pid}, ready in {ready:?}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap();
    let url = format!("http://127.0.0.1:{port}/v1/audio/speech");
    for body in rejected {
        let result = client.post(&url).json(body).send().await.unwrap();
        assert_eq!(result.status(), reqwest::StatusCode::BAD_REQUEST);
        assert!(result.json::<serde_json::Value>().await.unwrap()["error"].is_string());
    }
    for body in accepted {
        let result = client.post(&url).json(body).send().await.unwrap();
        assert_eq!(result.status(), reqwest::StatusCode::OK);
        assert_eq!(result.headers()["content-type"], "audio/wav");
        let bytes = result.bytes().await.unwrap();
        let mut reader = hound::WavReader::new(std::io::Cursor::new(bytes)).unwrap();
        let spec = reader.spec();
        assert_eq!(
            (spec.channels, spec.bits_per_sample, spec.sample_format),
            (1, 16, hound::SampleFormat::Int)
        );
        assert!(spec.sample_rate > 0);
        let pcm = reader
            .samples::<i16>()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert!(pcm.iter().any(|&s| s != 0));
    }
    assert_eq!(engine.stop(&spec), None);
    running.terminate();
    wait_closed(port).await;
    assert!(!pid_alive(pid));
    eprintln!("speech host stopped: port {port} closed, pid {pid} exited");
}
