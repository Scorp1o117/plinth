//! `plinth-audio-host`: the minimal sherpa-onnx sidecar (Nexus phase 2b).
//!
//! It is a separate binary because sherpa-onnx's static runtime is large and engine-specific:
//! keeping it out of `plinth-engines` leaves the registry able to describe an audio model without
//! carrying onnxruntime, and the contract's `LaunchSpec` can point at this one executable.

use std::path::PathBuf;

use clap::Parser;

#[derive(Debug, Parser)]
#[command(
    name = "plinth-audio-host",
    version,
    about = "Minimal sherpa-onnx ASR sidecar"
)]
struct Args {
    /// The loopback address to serve on.
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    /// The caller-given loopback port.
    #[arg(long)]
    port: u16,
    /// A sherpa-onnx model folder (Whisper tiny export or SenseVoice small).
    #[arg(long)]
    model: PathBuf,
    /// Public name accepted in the optional multipart model field.
    #[arg(long)]
    model_name: Option<String>,
    /// Additional request identifier for the same loaded model.
    #[arg(long)]
    alias: Option<String>,
}

#[tokio::main]
async fn main() {
    let args = Args::parse();
    if let Err(e) = plinth_audio_host::run_server_with_names(
        &args.host,
        args.port,
        &args.model,
        args.model_name,
        args.alias,
    )
    .await
    {
        eprintln!("plinth-audio-host: {e}");
        std::process::exit(1);
    }
}
