# Local audio sidecar

A process loads one sherpa-onnx model before serving `GET /health`. The default
mode is transcription. Use `AudioEngine::new` or omit `--speech` and all
`--tts-*` flags to serve `POST /v1/audio/transcriptions`. The two modes use separate
processes and ports.

## Opt-in VITS speech

Select the local model directory and explicitly enable speech. No public names
or speaker ID are required.

```text
plinth-audio-host --port 9173 --model "D:\fixtures\vits" --speech
```

Send `POST /v1/audio/speech` with `Content-Type: application/json`.

```json
{"input":"你好，hello world。"}
```

With `--speech`, set `--tts-sid` to override sherpa-onnx's
`GenerationConfig::default()` speaker. The host checks the effective ID against
the loaded model's speaker count before listening. Independently, `--tts-voice`
labels that speaker for request matching. Neither a name nor an ID selects a
different model. The Rust equivalent is `AudioEngine::speech(manifest,
SpeechOptions::default())` with optional `name` and `sid` overrides.

The original `AudioEngine::speech(manifest, SpeechVoice { name, sid })` and
complete explicit CLI still work. Without `--speech`, either speaker flag
requires both flags and `--model-name`. For example, for a **test fixture**
with speaker ID 0, a named launch and matching request are

```text
plinth-audio-host --port 9173 --model "D:\fixtures\vits" --model-name=local-vits --alias=reader --tts-voice=fixture --tts-sid=0
```

```json
{"model":"reader","voice":"fixture","input":"你好，hello world。","response_format":"wav"}
```

Only `input` is required. Omitting `model` or `voice` uses the loaded model or
configured speaker. When provided, `model` must exactly match `--model-name`
or `--alias`, and `voice` must exactly match `--tts-voice`. Unconfigured names,
wrong names, explicit nulls, duplicate fields and request-side `sid` are rejected.
The optional `response_format` can only be `wav`.

The directory must already contain `model.onnx`, `tokens.txt` and `lexicon.txt`
from one trusted local VITS export. Commas delimit multiple lexicons in sherpa and cannot be used in
this folder path. No model discovery, download or voice fallback is performed.
The model must support lexicon-based synthesis. Only CPU and loopback are used.

A success returns `audio/wav`, mono PCM16 at the generated sample rate.
Speech generation can skip unknown
words. Punctuation alone can produce very quiet audio even when synthesis
succeeds. A valid WAV alone does not establish pronunciation or completeness.

The JSON body limit is 16 KiB. Text must be nonblank, free of NUL and at most
256 Unicode scalar values. Invalid fields return 400, oversized bodies 413 and
unsupported content types 415. One generation runs at a time. Busy requests
return 429, including while a disconnected client's native call finishes.
Synthesis failures return 500. The registry owns process termination.

## Tests

Run `cargo test --locked -p plinth-audio-host` for fixture-free tests. To run
the ignored contract tests as well, provide an isolated writable
`PLINTH_AUDIO_TEST_DIR`, a local `PLINTH_AUDIO_MODEL` and `PLINTH_AUDIO_WAV`
(16 kHz transcription sample), and a local zh/en VITS `PLINTH_TTS_MODEL`
with a valid engine default and speaker 0 for the explicit fixture. Append
`-- --include-ignored --test-threads=1` to the command.
The tests start real loopback processes. No weights are included.
