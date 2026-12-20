//! `plinth-audio-host`: the minimal sherpa-onnx sidecar (Nexus phase 2b).
//!
//! It is a separate binary because sherpa-onnx's static runtime is large and engine-specific:
//! keeping it out of `plinth-engines` leaves the registry able to describe an audio model without
//! carrying onnxruntime, and the contract's `LaunchSpec` can point at this one executable.

use std::path::PathBuf;

use clap::{CommandFactory, Parser};
use plinth_audio_host::{run_server_with_names, run_speech_server_with_options, SpeechOptions};

#[derive(Debug, Parser)]
#[command(
    name = "plinth-audio-host",
    version,
    about = "Local sherpa-onnx transcription or VITS speech sidecar"
)]
struct Args {
    /// The loopback address to serve on.
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    /// The caller-given loopback port.
    #[arg(long)]
    port: u16,
    /// Local sherpa-onnx folder (ASR, or model.onnx + tokens.txt + lexicon.txt for VITS).
    #[arg(long)]
    model: PathBuf,
    /// Optional public model name for exact request matching.
    #[arg(long)]
    model_name: Option<String>,
    /// Additional request identifier for the same loaded model.
    #[arg(long)]
    alias: Option<String>,
    /// Serve VITS speech instead of transcription, even without a voice name or speaker ID.
    #[arg(long)]
    speech: bool,
    /// Optional public name for the configured speaker.
    #[arg(long)]
    tts_voice: Option<String>,
    /// Override the engine's speaker ID for this local VITS model.
    #[arg(long)]
    tts_sid: Option<i32>,
}

impl Args {
    fn speech_options(&self) -> Result<Option<SpeechOptions>, &'static str> {
        if !self.speech {
            match (&self.tts_voice, self.tts_sid, &self.model_name) {
                (None, None, _) => return Ok(None),
                (Some(_), Some(_), Some(_)) => {} // Original explicit launch.
                _ => {
                    return Err(
                        "use --speech or supply --model-name, --tts-voice and --tts-sid together",
                    )
                }
            }
        }
        Ok(Some(SpeechOptions {
            name: self.tts_voice.clone(),
            sid: self.tts_sid,
        }))
    }
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    let result = match args.speech_options() {
        Ok(Some(options)) => {
            run_speech_server_with_options(
                &args.host,
                args.port,
                &args.model,
                args.model_name,
                args.alias,
                options,
            )
            .await
        }
        Ok(None) => {
            run_server_with_names(
                &args.host,
                args.port,
                &args.model,
                args.model_name,
                args.alias,
            )
            .await
        }
        Err(message) => Args::command()
            .error(clap::error::ErrorKind::MissingRequiredArgument, message)
            .exit(),
    };
    if let Err(e) = result {
        eprintln!("plinth-audio-host: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speech_is_an_explicit_mode_with_independent_options() {
        let parse = |flags: &[&str]| {
            Args::try_parse_from(
                ["host", "--port=1234", "--model=folder"]
                    .into_iter()
                    .chain(flags.iter().copied()),
            )
            .unwrap()
            .speech_options()
        };
        assert!(parse(&[]).unwrap().is_none());
        assert!(parse(&["--model-name=m", "--alias=a"]).unwrap().is_none());
        for flags in [
            &["--tts-sid=3"][..],
            &["--tts-voice=v"],
            &["--tts-voice=v", "--tts-sid=3"],
        ] {
            assert!(parse(flags).is_err());
        }
        let options = parse(&["--speech"]).unwrap().unwrap();
        assert_eq!((options.name, options.sid), (None, None));
        let options = parse(&["--speech", "--tts-sid=3"]).unwrap().unwrap();
        assert_eq!((options.name, options.sid), (None, Some(3)));
        let options = parse(&["--speech", "--tts-voice=v"]).unwrap().unwrap();
        assert_eq!((options.name.as_deref(), options.sid), (Some("v"), None));
        let options = parse(&["--model-name=m", "--tts-voice=v", "--tts-sid=3"])
            .unwrap()
            .unwrap();
        assert_eq!((options.name.as_deref(), options.sid), (Some("v"), Some(3)));
    }
}
