# Desktop audio workbench

Open **Settings → General → Local audio workbench**. Select a managed engine
build and a model from the active library for transcription or speech, then
choose **Use selected host**. The two routes can start and stop independently.
Opening Settings or refreshing status reads the library and gateway state
without launching a host or sending audio. The status reflects the gateway's
route table. Refreshing it does not probe the host.

Open the workbench (`#/audio`) to transcribe a WAV file or read text aloud.
Each request starts with an explicit action. An empty model or voice field
leaves the choice to the host. Explicit names are sent unchanged.

## How requests reach the host

- Settings calls `audio_hosts_status`, `audio_host_start` and `audio_host_stop`.
  The backend resolves the selected IDs against the current library again at
  launch. The page cannot supply a command, executable path, port or credential.
- The workbench uses `createTauriAudioClient` for `audio_transcribe`,
  `audio_speech` and `audio_cancel`. The Rust backend checks the matching
  route before sending a request. A confirmed audio route can coexist with
  a text backend. A missing audio route never falls through to a text model.
- The local management token stays in Rust. The desktop verifies the loopback
  gateway before sending audio data. The gateway checks listener ownership
  for each connection. Requests use the fixed paths
  `/v1/audio/transcriptions` and `/v1/audio/speech`.
- The UI shows request errors and offers manual retry where applicable.
  Cancelling ends the wait for the current request ID. A late result cannot
  replace a newer task. Cancellation does not guarantee that the host stops
  processing the request.
- `createMemoryAudioPlayback` decodes WAV bytes with Web Audio. Playback
  needs no media URL or additional content security policy permissions.

## Regression checks

Run these commands from `crates/plinth-desktop` with a recent Node.js release
that supports the built-in test runner, Fetch and ES module syntax detection.

```sh
node --test tools/test-audio-workbench.mjs tools/test-audio-ipc.mjs tools/test-audio-wiring.mjs
node tools/check-i18n.mjs
```

The Node tests use synthetic data, injected clients and simulated playback.
They cover the standalone loopback client, the desktop IPC adapter, the UI
state machine, routing and permissions. The product screen uses the IPC
adapter. Rust tests cover route confirmation, listener changes, cancellation
and payload limits. These checks do not measure model quality or hardware
playback.
