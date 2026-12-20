//! Restricted desktop audio IPC: transcription, speech and cancellation.
//!
//! The webview can only name one of two fixed gateway routes. It cannot pass a URL, host, port,
//! path or header. The commands resolve the app's own live loopback gateway, prove the peer knows
//! the local management token before sending any audio bytes, sign the exact body, preserve
//! gateway 401/429/redirect semantics, and cap every input/output buffer.

use super::state::{App, Slot};
use crate::audio_contract::{
    audio_error, begin_job, cancel_job, decode_audio_b64, encode_audio_b64, gateway_error, safe_filename,
    validate_identity, validate_speech_input, validate_wav_magic, AudioCancelReq, AudioSpeechReq,
    AudioTranscribeReq, MAX_AUDIO_BYTES, MAX_TRANSCRIPT_BYTES, MAX_TRANSCRIPT_RESPONSE_BYTES,
};
use plinth_engines::gateway::AudioKind;
use plinth_runtime::local_peer::{self, PeerError};
use plinth_runtime::local_token::LocalToken;
use serde_json::{json, Value};
use std::{sync::Arc, time::Duration};
use tauri::State;

type A<'a> = State<'a, Arc<App>>;
type R<T> = Result<T, String>;

const TRANSCRIBE_TARGET: &str = "/v1/audio/transcriptions";
const SPEECH_TARGET: &str = "/v1/audio/speech";
const AUDIO_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ERROR_BYTES: usize = 4096;

fn header_text(resp: &reqwest::Response, name: reqwest::header::HeaderName) -> Option<String> {
    resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string)
}

fn mime_of(resp: &reqwest::Response) -> String {
    resp.headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

async fn read_prefix(mut resp: reqwest::Response, cap: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while out.len() < cap {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let room = cap - out.len();
                out.extend_from_slice(&chunk[..chunk.len().min(room)]);
            }
            Ok(None) | Err(_) => break,
        }
    }
    out
}

async fn read_capped(mut resp: reqwest::Response, cap: usize, what: &str) -> Result<Vec<u8>, String> {
    if resp.content_length().is_some_and(|n| n > cap as u64) {
        return Err(audio_error(
            format!("{what} exceeded the {cap} byte limit; the result was rejected."),
            413,
            "audio_output_too_large",
            None,
        ));
    }
    let mut out = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if out.len().saturating_add(chunk.len()) > cap {
                    return Err(audio_error(
                        format!("{what} exceeded the {cap} byte limit; the result was rejected."),
                        413,
                        "audio_output_too_large",
                        None,
                    ));
                }
                out.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(out),
            Err(e) => {
                return Err(audio_error(
                    format!("The audio response could not be read: {e}"),
                    502,
                    "gateway_read_failed",
                    None,
                ))
            }
        }
    }
}

/// The live app gateway's loopback origin, or a refusal that sent nothing.
async fn gateway_origin(app: &Arc<App>) -> Result<String, String> {
    let status = app.gateway_status_json().await;
    if status.get("listening").and_then(Value::as_bool) != Some(true) {
        return Err(audio_error(
            "The local Plinth gateway is not listening, so a managed audio route cannot be confirmed; nothing was sent.",
            503,
            "gateway_not_open",
            None,
        ));
    }
    let address = status.get("address").and_then(Value::as_str).unwrap_or("");
    let port = address
        .strip_prefix("127.0.0.1:")
        .and_then(|p| p.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .ok_or_else(|| {
            audio_error(
                "The gateway address is not a confirmed loopback endpoint; nothing was sent.",
                503,
                "gateway_not_loopback",
                None,
            )
        })?;
    Ok(format!("http://127.0.0.1:{port}"))
}

fn proof_refusal(error: PeerError) -> String {
    match error {
        PeerError::Refused { status, body } => {
            let bytes = serde_json::to_vec(&body).unwrap_or_default();
            gateway_error(status, &bytes, None)
        }
        PeerError::Unverified(why) => audio_error(
            format!("The program on the local gateway address did not prove it is Plinth ({why}); no audio data was sent."),
            502,
            "local_peer_unverified",
            None,
        ),
        PeerError::Transport(e) => audio_error(
            format!("The local gateway did not answer; no audio data was sent ({e})."),
            503,
            "gateway_unreachable",
            None,
        ),
        PeerError::Local(e) => audio_error(
            format!("Could not prepare the local proof; nothing was sent ({e})."),
            500,
            "local_proof_failed",
            None,
        ),
    }
}

async fn signed_post(
    app: &Arc<App>,
    origin: &str,
    token: &LocalToken,
    target: &str,
    body: Vec<u8>,
    content_type: &str,
    accept: &str,
) -> Result<reqwest::Response, String> {
    // Challenge first: an impostor listener never receives a single business byte.
    let proof = local_peer::prove(&app.http, origin, token, "POST", target, &body)
        .await
        .map_err(proof_refusal)?;
    let url = reqwest::Url::parse(&format!("{origin}{target}"))
        .map_err(|_| audio_error("The fixed gateway audio address is invalid; nothing was sent.", 500, "invalid_gateway_url", None))?;
    let request = app
        .http
        .post(url)
        .header(local_peer::PROOF_HEADER, proof)
        .header(reqwest::header::CONTENT_TYPE, content_type)
        .header(reqwest::header::ACCEPT, accept)
        .header(reqwest::header::CACHE_CONTROL, "no-store")
        .body(body)
        .timeout(AUDIO_TIMEOUT);
    let resp = request.send().await.map_err(|e| {
        audio_error(
            format!("The local gateway request failed: {e}"),
            503,
            "gateway_unreachable",
            None,
        )
    })?;
    if resp.status().is_redirection() {
        return Err(audio_error(
            "The local gateway returned a redirect; it was refused and no result was accepted.",
            502,
            "audio_redirect_refused",
            None,
        ));
    }
    Ok(resp)
}

async fn gateway_response_error(resp: reqwest::Response) -> String {
    let status = resp.status().as_u16();
    let retry_after = header_text(&resp, reqwest::header::RETRY_AFTER);
    let bytes = read_prefix(resp, MAX_ERROR_BYTES).await;
    gateway_error(status, &bytes, retry_after.as_deref())
}

fn fresh_boundary(request_id: &str) -> String {
    LocalToken::generate()
        .map(|token| format!("plinth-{}", token.expose()))
        .unwrap_or_else(|_| format!("plinth-{request_id}"))
}

fn build_multipart(boundary: &str, filename: &str, bytes: &[u8], model: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + boundary.len() * 3 + filename.len() + model.len() + 320);
    out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{filename}\"\r\nContent-Type: audio/wav\r\n\r\n").as_bytes());
    out.extend_from_slice(bytes);
    out.extend_from_slice(b"\r\n");
    if !model.is_empty() {
        out.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\n").as_bytes());
        out.extend_from_slice(model.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

async fn run_transcription(app: &Arc<App>, req: AudioTranscribeReq, bytes: Vec<u8>) -> R<Value> {
    let (origin, token) = resolve_gateway(app, AudioKind::Transcriptions).await?;
    let target = TRANSCRIBE_TARGET;
    let boundary = fresh_boundary(&req.request_id);
    let body = build_multipart(&boundary, &req.filename, &bytes, &req.model);
    let content_type = format!("multipart/form-data; boundary={boundary}");
    let resp = signed_post(app, &origin, &token, target, body, &content_type, "application/json").await?;
    if !resp.status().is_success() {
        return Err(gateway_response_error(resp).await);
    }
    if mime_of(&resp) != "application/json" {
        return Err(audio_error(
            "The transcription host returned a non-JSON response; no result was accepted.",
            502,
            "audio_bad_response",
            None,
        ));
    }
    let raw = read_capped(resp, MAX_TRANSCRIPT_RESPONSE_BYTES, "The transcription response").await?;
    let parsed: Value = serde_json::from_slice(&raw).map_err(|_| {
        audio_error(
            "The transcription response was not valid JSON; no result was accepted.",
            502,
            "audio_bad_response",
            None,
        )
    })?;
    let text = parsed.get("text").and_then(Value::as_str).ok_or_else(|| {
        audio_error(
            "The transcription response has no text field; no result was accepted.",
            502,
            "audio_bad_response",
            None,
        )
    })?;
    if text.len() > MAX_TRANSCRIPT_BYTES {
        return Err(audio_error(
            format!("The transcription text exceeded the {MAX_TRANSCRIPT_BYTES} byte limit; the result was rejected."),
            413,
            "audio_output_too_large",
            None,
        ));
    }
    Ok(json!({ "text": text }))
}

async fn run_speech(app: &Arc<App>, req: AudioSpeechReq) -> R<Value> {
    let (origin, token) = resolve_gateway(app, AudioKind::Speech).await?;
    let mut body = serde_json::Map::new();
    body.insert("input".into(), Value::String(req.input.clone()));
    body.insert("response_format".into(), Value::String("wav".into()));
    if !req.model.is_empty() {
        body.insert("model".into(), Value::String(req.model.clone()));
    }
    if !req.voice.is_empty() {
        body.insert("voice".into(), Value::String(req.voice.clone()));
    }
    let raw = serde_json::to_vec(&Value::Object(body))
        .map_err(|e| audio_error(format!("Could not encode the speech request: {e}"), 500, "invalid_request", None))?;
    let resp = signed_post(app, &origin, &token, SPEECH_TARGET, raw, "application/json", "audio/wav").await?;
    if !resp.status().is_success() {
        return Err(gateway_response_error(resp).await);
    }
    if mime_of(&resp) != "audio/wav" {
        return Err(audio_error(
            "The speech host did not return audio/wav; no result was accepted.",
            502,
            "audio_bad_response",
            None,
        ));
    }
    let wav = read_capped(resp, MAX_AUDIO_BYTES, "The speech WAV").await?;
    if let Err(message) = validate_wav_magic(&wav) {
        return Err(audio_error(message, 502, "audio_bad_response", None));
    }
    Ok(json!({ "audio": encode_audio_b64(&wav) }))
}

async fn ensure_audio_route_confirmed(app: &Arc<App>, kind: AudioKind) -> Result<(), String> {
    let (configured, backend, registry) = {
        let slot = app.slot.lock().await;
        match &*slot {
            Slot::Pending(gw) => (
                gw.audio_route_configured(kind),
                gw.backend().is_some(),
                gw.registry().is_some(),
            ),
            Slot::Host(h) => (
                h.gateway.audio_route_configured(kind),
                h.gateway.backend().is_some(),
                h.gateway.registry().is_some(),
            ),
            Slot::Failed | Slot::Empty => {
                return Err(audio_error(
                    "The local Plinth gateway is not listening, so a managed audio route cannot be confirmed; nothing was sent.",
                    503,
                    "gateway_not_open",
                    None,
                ))
            }
        }
    };
    if configured {
        // The gateway itself holds an explicit route for this exact fixed path. It still checks the
        // listener's ownership for every connection; the desktop only confirms the route exists.
        return Ok(());
    }
    let guidance = "No trusted local audio host is configured for this route. Open Settings > Local audio workbench, select a managed engine build and a library model, then start the host explicitly. Nothing starts on its own and nothing was sent.";
    if backend || registry {
        return Err(audio_error(
            format!("The gateway has a text route published and no confirmed managed audio route for this request; refusing so audio bytes cannot be routed to the text engine. {guidance}"),
            503,
            "audio_route_unconfirmed",
            None,
        ));
    }
    Err(audio_error(guidance, 503, "audio_unconfigured", None))
}

async fn resolve_gateway(app: &Arc<App>, kind: AudioKind) -> Result<(String, LocalToken), String> {
    // The address comes from the app's own live gateway publication, never from the page.
    let origin = gateway_origin(app).await?;
    // Confirm the exact audio route before any token proof or business bytes. A configured route may
    // coexist with a text backend; a missing one is refused with explicit guidance.
    ensure_audio_route_confirmed(app, kind).await?;
    // The token stays in Rust: it only authenticates the local proof and never crosses IPC.
    let token = super::hub::local_token().ok_or_else(|| {
        audio_error(
            "The local management token is unavailable, so the gateway's ownership cannot be proven; nothing was sent.",
            503,
            "local_token_unavailable",
            None,
        )
    })?;
    Ok((origin, token))
}

async fn with_job<F>(request_id: &str, work: F) -> R<Value>
where
    F: std::future::Future<Output = R<Value>>,
{
    let mut guard = begin_job(request_id)?;
    let cancel = guard.cancel.take().expect("fresh job has a cancel receiver");
    tokio::pin!(work);
    tokio::select! {
        biased;
        _ = cancel => Err(audio_error("The audio request was cancelled.", 0, "audio_cancelled", None)),
        result = &mut work => result,
    }
}

pub(crate) async fn transcribe_inner(app: &Arc<App>, req: AudioTranscribeReq) -> R<Value> {
    if !crate::audio_contract::valid_request_id(&req.request_id) {
        return Err(audio_error("The audio request id must be 32 lowercase hex characters; nothing was sent.", 400, "invalid_request_id", None));
    }
    validate_identity(&req.model, "model")?;
    let filename = safe_filename(&req.filename)?;
    let bytes = decode_audio_b64(&req.data, MAX_AUDIO_BYTES)?;
    validate_wav_magic(&bytes)?;
    let request_id = req.request_id.clone();
    let req = AudioTranscribeReq { filename, ..req };
    let app = app.clone();
    let work = async move { run_transcription(&app, req, bytes).await };
    with_job(&request_id, work).await
}

pub(crate) async fn speech_inner(app: &Arc<App>, req: AudioSpeechReq) -> R<Value> {
    if !crate::audio_contract::valid_request_id(&req.request_id) {
        return Err(audio_error("The audio request id must be 32 lowercase hex characters; nothing was sent.", 400, "invalid_request_id", None));
    }
    validate_speech_input(&req.input)?;
    validate_identity(&req.model, "model")?;
    validate_identity(&req.voice, "voice")?;
    let request_id = req.request_id.clone();
    let app = app.clone();
    let work = async move { run_speech(&app, req).await };
    with_job(&request_id, work).await
}

pub(crate) fn cancel_inner(req: AudioCancelReq) -> R<Value> {
    Ok(json!({ "cancelled": cancel_job(&req.request_id) }))
}

#[tauri::command]
pub async fn audio_transcribe(app: A<'_>, req: AudioTranscribeReq) -> R<Value> {
    transcribe_inner(app.inner(), req).await
}

#[tauri::command]
pub async fn audio_speech(app: A<'_>, req: AudioSpeechReq) -> R<Value> {
    speech_inner(app.inner(), req).await
}

#[tauri::command]
pub fn audio_cancel(req: AudioCancelReq) -> R<Value> {
    cancel_inner(req)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_contract::MAX_TEXT_CHARS;
    use crate::real::state::App;
    use crate::real::state::Slot;
    use plinth_engines::gateway::{Gateway, GatewayConfig};
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::{oneshot, Mutex};

    fn id(n: u32) -> String {
        format!("{n:032x}")
    }

    fn tiny_wav() -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&36u32.to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&8000u32.to_le_bytes());
        bytes.extend_from_slice(&16000u32.to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes
    }

    fn speech_wav() -> Vec<u8> {
        let mut bytes = tiny_wav();
        // Give it a few real samples and sane sizes so both Rust and WebView decoders accept it.
        let samples = 160u16;
        let data_len = samples * 2;
        bytes[4..8].copy_from_slice(&((36 + data_len as u32).to_le_bytes()));
        bytes[40..44].copy_from_slice(&(data_len as u32).to_le_bytes());
        for i in 0..samples {
            let v = (((i as i32) * 73) % 2000 - 1000) as i16;
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes
    }

    #[derive(Clone)]
    struct StubReply {
        status: u16,
        content_type: String,
        body: Vec<u8>,
        retry_after: Option<String>,
        hold: Option<tokio::sync::watch::Receiver<bool>>,
    }

    impl StubReply {
        fn json(body: &str) -> Self {
            Self {
                status: 200,
                content_type: "application/json".into(),
                body: body.as_bytes().to_vec(),
                retry_after: None,
                hold: None,
            }
        }
        fn wav(bytes: Vec<u8>) -> Self {
            Self {
                status: 200,
                content_type: "audio/wav".into(),
                body: bytes,
                retry_after: None,
                hold: None,
            }
        }
        fn error(status: u16, body: &str) -> Self {
            Self {
                status,
                content_type: "application/json".into(),
                body: body.as_bytes().to_vec(),
                retry_after: None,
                hold: None,
            }
        }
        fn retry(mut self, value: &str) -> Self {
            self.retry_after = Some(value.into());
            self
        }
    }

    struct Stub {
        port: u16,
        received: Arc<Mutex<Vec<(String, Vec<u8>)>>>,
        stop: Option<oneshot::Sender<()>>,
        task: tokio::task::JoinHandle<()>,
    }

    impl Stub {
        async fn start(reply: StubReply) -> Self {
            let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let received = Arc::new(Mutex::new(Vec::new()));
            let got = received.clone();
            let stop = oneshot::channel::<()>();
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut socket, _)) = listener.accept().await else { break };
                    let reply = reply.clone();
                    let got = got.clone();
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut tmp = [0u8; 8192];
                        let head_end = loop {
                            let Ok(n) = socket.read(&mut tmp).await else { return };
                            if n == 0 { return; }
                            buf.extend_from_slice(&tmp[..n]);
                            if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break p + 4;
                            }
                        };
                        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                        let mut lines = head.lines();
                        let request_line = lines.next().unwrap_or("").to_string();
                        let mut len = 0usize;
                        for line in lines {
                            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                                len = v.trim().parse().unwrap_or(0);
                            }
                        }
                        while buf.len() < head_end + len {
                            let Ok(n) = socket.read(&mut tmp).await else { return };
                            if n == 0 { break; }
                            buf.extend_from_slice(&tmp[..n]);
                        }
                        let body = buf[head_end..(head_end + len).min(buf.len())].to_vec();
                        got.lock().await.push((request_line, body));
                        if let Some(hold) = reply.hold.clone() {
                            let mut hold = hold;
                            let _ = hold.wait_for(|v| *v).await;
                        }
                        let reason = match reply.status {
                            200 => "OK",
                            302 => "Found",
                            401 => "Unauthorized",
                            429 => "Too Many Requests",
                            500 => "Internal Server Error",
                            503 => "Service Unavailable",
                            _ => "Status",
                        };
                        let mut out = format!(
                            "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                            reply.status,
                            reason,
                            reply.content_type,
                            reply.body.len()
                        );
                        if let Some(retry) = &reply.retry_after {
                            out.push_str(&format!("Retry-After: {retry}\r\n"));
                        }
                        if reply.status == 302 {
                            out.push_str("Location: /should-not-follow\r\n");
                        }
                        out.push_str("\r\n");
                        let _ = socket.write_all(out.as_bytes()).await;
                        let _ = socket.write_all(&reply.body).await;
                        let _ = socket.shutdown().await;
                    });
                }
            });
            Self { port, received, stop: Some(stop.0), task }
        }

        async fn received(&self) -> Vec<(String, Vec<u8>)> {
            self.received.lock().await.clone()
        }

        async fn stop(mut self) {
            if let Some(tx) = self.stop.take() {
                let _ = tx.send(());
            }
            self.task.abort();
            let _ = self.task.await;
        }
    }

    async fn make_app_with_hosts(
        asr_port: Option<u16>,
        tts_port: Option<u16>,
    ) -> (Arc<App>, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let app = Arc::new(App::for_test(dir.path()));
        let token = super::super::hub::local_token().expect("test token");
        let gw = Gateway::start(GatewayConfig {
            listen: SocketAddr::from(([127, 0, 0, 1], 0)),
            local_token: Some(token),
            ..GatewayConfig::default()
        })
        .await
        .unwrap();
        if asr_port.is_some() || tts_port.is_some() {
            gw.set_audio_hosts(asr_port, tts_port).unwrap();
        }
        app.gateway_is_live(gw.addr());
        *app.slot.lock().await = Slot::Pending(gw);
        (app, dir)
    }

    async fn make_app(asr_port: u16, tts_port: u16) -> (Arc<App>, tempfile::TempDir) {
        make_app_with_hosts(Some(asr_port), Some(tts_port)).await
    }

    async fn shutdown_app(app: &Arc<App>) {
        let slot = std::mem::replace(&mut *app.slot.lock().await, Slot::Empty);
        if let Slot::Pending(gw) = slot {
            gw.shutdown().await;
        }
    }

    async fn transcribe_req(app: &Arc<App>, req_id: &str, filename: &str, model: &str) -> R<Value> {
        transcribe_inner(app, AudioTranscribeReq {
            request_id: req_id.into(),
            data: encode_audio_b64(&tiny_wav()),
            filename: filename.into(),
            model: model.into(),
        }).await
    }

    async fn speech_req(app: &Arc<App>, req_id: &str, input: &str, model: &str, voice: &str) -> R<Value> {
        speech_inner(app, AudioSpeechReq {
            request_id: req_id.into(),
            input: input.into(),
            model: model.into(),
            voice: voice.into(),
        }).await
    }

    #[tokio::test]
    async fn a_configured_audio_route_preserves_bytes_and_explicit_identity() {
        let asr = Stub::start(StubReply::json(r#"{"text":"hello transcript"}"#)).await;
        let tts = Stub::start(StubReply::wav(speech_wav())).await;
        let (app, _dir) = make_app(asr.port, tts.port).await;

        let wav = tiny_wav();
        let out = transcribe_inner(&app, AudioTranscribeReq {
            request_id: id(1),
            data: encode_audio_b64(&wav),
            filename: "fixture.wav".into(),
            model: " ASR alias ".into(),
        }).await.unwrap();
        assert_eq!(out["text"], "hello transcript");
        let got = asr.received().await;
        assert_eq!(got.len(), 1);
        let (line, body) = &got[0];
        assert!(line.starts_with("POST /v1/audio/transcriptions HTTP/1.1"));
        let text = String::from_utf8_lossy(body);
        assert!(text.contains("name=\"file\"; filename=\"fixture.wav\""));
        assert!(text.contains("name=\"model\"\r\n\r\n ASR alias \r\n"));
        let start = body.windows(4).position(|w| w == b"RIFF").unwrap();
        assert_eq!(&body[start..start + wav.len()], wav.as_slice(), "bytes unchanged");

        let out = speech_inner(&app, AudioSpeechReq {
            request_id: id(2),
            input: "  Keep punctuation!  ".into(),
            model: "tts-exact".into(),
            voice: "voice-exact".into(),
        }).await.unwrap();
        let returned = decode_audio_b64(out["audio"].as_str().unwrap(), MAX_AUDIO_BYTES).unwrap();
        assert_eq!(returned, speech_wav());
        let got = tts.received().await;
        assert_eq!(got.len(), 1);
        let (line, body) = &got[0];
        assert!(line.starts_with("POST /v1/audio/speech HTTP/1.1"));
        let json: Value = serde_json::from_slice(body).unwrap();
        assert_eq!(json["input"], "  Keep punctuation!  ");
        assert_eq!(json["response_format"], "wav");
        assert_eq!(json["model"], "tts-exact");
        assert_eq!(json["voice"], "voice-exact");

        // Defaults are omitted, never guessed or sent as null.
        let out = speech_inner(&app, AudioSpeechReq {
            request_id: id(3),
            input: "default speech".into(),
            model: "".into(),
            voice: "".into(),
        }).await.unwrap();
        assert!(out["audio"].is_string());
        let got = tts.received().await;
        let json: Value = serde_json::from_slice(&got[1].1).unwrap();
        assert_eq!(json, json!({"input": "default speech", "response_format": "wav"}));
        assert!(asr.received().await.iter().all(|(_, body)| !String::from_utf8_lossy(body).contains("Authorization")));
        shutdown_app(&app).await;
        asr.stop().await;
        tts.stop().await;
    }

    #[tokio::test]
    async fn gateway_401_429_and_redirect_are_kept_without_retry() {
        let asr = Stub::start(StubReply::error(429, r#"{"error":{"message":"slow down","code":"rate_limited","type":"rate_limited"}}"#).retry("9")).await;
        let tts = Stub::start(StubReply::error(401, r#"{"error":{"message":"key needed","code":"key_required"}}"#)).await;
        let (app, _dir) = make_app(asr.port, tts.port).await;
        let err = transcribe_req(&app, &id(4), "fixture.wav", "").await.unwrap_err();
        let v: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["error"]["status"], 429);
        assert_eq!(v["error"]["retry_after"], "9");
        assert_eq!(v["error"]["message"], "slow down");
        assert_eq!(asr.received().await.len(), 1, "no automatic retry");

        let err = speech_req(&app, &id(5), "hello", "", "").await.unwrap_err();
        let v: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["error"]["status"], 401);
        assert_eq!(v["error"]["message"], "key needed");
        assert_eq!(tts.received().await.len(), 1);
        shutdown_app(&app).await;
        asr.stop().await;
        tts.stop().await;

        // A host redirect is refused by the gateway, so the redirected target is never called.
        let redirect = Stub::start(StubReply { status: 302, content_type: "text/plain".into(), body: b"moved".to_vec(), retry_after: None, hold: None }).await;
        let (app, _dir) = make_app(redirect.port, redirect.port).await;
        let err = speech_req(&app, &id(6), "hello", "", "").await.unwrap_err();
        let v: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["error"]["status"], 502);
        assert_eq!(redirect.received().await.len(), 1, "the redirect target must not be reached");
        shutdown_app(&app).await;
        redirect.stop().await;
    }

    #[tokio::test]
    async fn oversize_invalid_and_unconfirmed_inputs_send_nothing() {
        let asr = Stub::start(StubReply::json(r#"{"text":"unexpected"}"#)).await;
        let tts = Stub::start(StubReply::wav(speech_wav())).await;
        let (app, _dir) = make_app(asr.port, tts.port).await;

        // Oversize upload is rejected before proof/request.
        let huge = encode_audio_b64(&vec![0u8; MAX_AUDIO_BYTES + 1]);
        let err = transcribe_inner(&app, AudioTranscribeReq { request_id: id(7), data: huge, filename: "big.wav".into(), model: "".into() }).await.unwrap_err();
        assert!(err.contains("audio_output_too_large") || err.contains("byte limit") || err.contains("larger than"));
        assert!(asr.received().await.is_empty());

        // Non-WAV bytes and bad request ids are refused before any network step.
        let err = transcribe_inner(&app, AudioTranscribeReq { request_id: id(8), data: encode_audio_b64(b"not wav"), filename: "x.wav".into(), model: "".into() }).await.unwrap_err();
        assert!(err.contains("WAV"));
        let bad_id = transcribe_inner(&app, AudioTranscribeReq { request_id: "short".into(), data: encode_audio_b64(&tiny_wav()), filename: "x.wav".into(), model: "".into() }).await.unwrap_err();
        assert!(bad_id.contains("request id"));
        assert!(asr.received().await.is_empty());

        // Speech text / identity constraints are refused locally.
        let too_long = "😀".repeat(MAX_TEXT_CHARS + 1);
        assert!(speech_req(&app, &id(9), &too_long, "", "").await.unwrap_err().contains("256"));
        assert!(speech_req(&app, &id(10), "bad\0text", "", "").await.unwrap_err().contains("NUL"));
        assert!(speech_req(&app, &id(11), "ok", "bad\r\nX: y", "").await.unwrap_err().contains("control"));
        assert!(tts.received().await.is_empty());

        // Gateway absent: well-formed request is refused before any network.
        let empty = Arc::new(App::for_test(_dir.path()));
        let err = transcribe_req(&empty, &id(12), "fixture.wav", "").await.unwrap_err();
        let v: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["error"]["code"], "gateway_not_open");

        shutdown_app(&app).await;
        asr.stop().await;
        tts.stop().await;
    }

    #[tokio::test]
    async fn output_caps_reject_oversize_transcript_and_wav() {
        let big_text = "x".repeat(MAX_TRANSCRIPT_BYTES + 1);
        let asr = Stub::start(StubReply::json(&serde_json::json!({"text": big_text}).to_string())).await;
        let mut huge_wav = speech_wav();
        huge_wav.resize(MAX_AUDIO_BYTES + 1, 0);
        let tts = Stub::start(StubReply::wav(huge_wav)).await;
        let (app, _dir) = make_app(asr.port, tts.port).await;
        let err = transcribe_req(&app, &id(13), "fixture.wav", "").await.unwrap_err();
        assert!(err.contains("audio_output_too_large") || err.contains("byte limit"), "{err}");
        let err = speech_req(&app, &id(14), "hello", "", "").await.unwrap_err();
        assert!(err.contains("audio_output_too_large") || err.contains("byte limit"), "{err}");
        shutdown_app(&app).await;
        asr.stop().await;
        tts.stop().await;
    }

    #[tokio::test]
    async fn cancel_releases_the_wait_and_late_responses_cannot_cross_tasks() {
        let (hold_tx, hold_rx) = tokio::sync::watch::channel(false);
        let asr = Stub::start(StubReply { status: 200, content_type: "application/json".into(), body: br#"{"text":"late"}"#.to_vec(), retry_after: None, hold: Some(hold_rx) }).await;
        let tts = Stub::start(StubReply::wav(speech_wav())).await;
        let (app, _dir) = make_app(asr.port, tts.port).await;

        let app1 = app.clone();
        let slow_id = id(15);
        let slow = tokio::spawn(async move { transcribe_req(&app1, &slow_id, "slow.wav", "").await });
        // Wait until the stub has received the request (the wait is now inside the host request).
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while asr.received().await.is_empty() {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let cancelled = cancel_inner(AudioCancelReq { request_id: id(15) }).unwrap();
        assert_eq!(cancelled["cancelled"], true);
        let result = tokio::time::timeout(Duration::from_secs(2), slow).await.expect("cancel released the wait").unwrap();
        assert!(result.unwrap_err().contains("cancelled"));
        assert!(!cancel_inner(AudioCancelReq { request_id: id(15) }).unwrap()["cancelled"].as_bool().unwrap());
        assert!(cancel_inner(AudioCancelReq { request_id: "not-an-id".into() }).unwrap()["cancelled"] == false);

        // While the old request is cancelled, a different request id completes independently.
        let fresh = speech_req(&app, &id(16), "fresh", "", "").await.unwrap();
        assert!(fresh["audio"].is_string());
        // A late completion of the old request cannot resolve or overwrite anything; its id is also spent.
        let _ = hold_tx.send(true);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(begin_job(&id(15)).is_err(), "a cancelled id cannot be reused");
        // Cancelling the old id after completion stays false and cannot touch the new request's id.
        assert_eq!(cancel_inner(AudioCancelReq { request_id: id(15) }).unwrap()["cancelled"], false);

        shutdown_app(&app).await;
        asr.stop().await;
        tts.stop().await;
    }

    #[tokio::test]
    async fn a_wrong_or_impostor_listener_receives_zero_business_bytes() {
        // A listener that is not the Plinth gateway: it answers the challenge with wrong bytes.
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(AtomicUsize::new(0));
        let bodies = Arc::new(Mutex::new(Vec::<Vec<u8>>::new()));
        let seen2 = seen.clone();
        let bodies2 = bodies.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let seen = seen2.clone();
                let bodies = bodies2.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let head_end = loop {
                        let Ok(n) = socket.read(&mut tmp).await else { return };
                        if n == 0 { return; }
                        buf.extend_from_slice(&tmp[..n]);
                        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") { break p + 4; }
                    };
                    let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
                    let mut len = 0usize;
                    for line in head.lines() {
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                    }
                    while buf.len() < head_end + len {
                        let Ok(n) = socket.read(&mut tmp).await else { return };
                        if n == 0 { break; }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                    seen.fetch_add(1, Ordering::SeqCst);
                    bodies.lock().await.push(buf[head_end..(head_end + len).min(buf.len())].to_vec());
                    let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").await;
                });
            }
        });

        let token = LocalToken::parse("test-local-token-0123456789-abcdefghijklmnopqrstuv").unwrap();
        let client = reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).build().unwrap();
        let origin = format!("http://127.0.0.1:{port}");
        let body = b"SECRET-WAV-BYTES".to_vec();
        let err = signed_post_test(&client, &origin, &token, "/v1/audio/transcriptions", body, "application/json", "application/json").await.unwrap_err();
        assert!(err.contains("local_peer_unverified"), "{err}");
        let seen_count = seen.load(Ordering::SeqCst);
        assert!(seen_count >= 1, "the challenge reached the listener");
        let bodies = bodies.lock().await.clone();
        assert!(bodies.iter().all(|b| b.is_empty()), "no business bytes were sent: {bodies:?}");
        assert!(bodies.iter().all(|b| !b.windows(6).any(|w| w == b"SECRET")));
        task.abort();
    }

    #[tokio::test]
    async fn a_published_text_route_blocks_unconfirmable_audio_with_zero_bytes() {
        let asr = Stub::start(StubReply::json(r#"{"text":"must not be reached"}"#)).await;
        let (app, _dir) = make_app_with_hosts(None, None).await;
        {
            let slot = app.slot.lock().await;
            if let Slot::Pending(gw) = &*slot {
                gw.set_backend(Some(plinth_engines::gateway::ActiveBackend {
                    port: asr.port,
                    alias: "text".into(),
                    native_messages: false,
                    engine: None,
                }));
            } else {
                panic!("expected pending gateway");
            }
        }
        let err = transcribe_req(&app, &id(17), "fixture.wav", "").await.unwrap_err();
        let v: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["error"]["code"], "audio_route_unconfirmed", "{err}");
        assert!(asr.received().await.is_empty(), "no request reached any host");
        shutdown_app(&app).await;
        asr.stop().await;
    }

    #[tokio::test]
    async fn unconfigured_audio_route_reports_guidance_without_sending() {
        let asr = Stub::start(StubReply::json(r#"{"text":"must not be reached"}"#)).await;
        let (app, _dir) = make_app_with_hosts(None, None).await;
        let err = transcribe_req(&app, &id(18), "fixture.wav", "").await.unwrap_err();
        let v: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["error"]["code"], "audio_unconfigured", "{err}");
        assert!(v["error"]["message"].as_str().is_some_and(|m| m.contains("Settings") && m.contains("Nothing starts on its own")));
        let err = speech_req(&app, &id(19), "hello", "", "").await.unwrap_err();
        let v: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["error"]["code"], "audio_unconfigured", "{err}");
        assert!(asr.received().await.is_empty(), "no request reached any host");
        shutdown_app(&app).await;
        asr.stop().await;
    }

    #[tokio::test]
    async fn a_missing_sibling_audio_route_does_not_fall_through_to_text_with_zero_bytes() {
        let asr = Stub::start(StubReply::json(r#"{"text":"must not be reached"}"#)).await;
        let text = Stub::start(StubReply::json(r#"{"choices":[]}"#)).await;
        let (app, _dir) = make_app_with_hosts(Some(asr.port), None).await;
        {
            let slot = app.slot.lock().await;
            if let Slot::Pending(gw) = &*slot {
                gw.set_backend(Some(plinth_engines::gateway::ActiveBackend {
                    port: text.port,
                    alias: "text".into(),
                    native_messages: false,
                    engine: None,
                }));
            } else {
                panic!("expected pending gateway");
            }
        }
        let err = speech_req(&app, &id(22), "hello", "", "").await.unwrap_err();
        let v: Value = serde_json::from_str(&err).unwrap();
        assert_eq!(v["error"]["code"], "audio_route_unconfirmed", "{err}");
        assert!(text.received().await.is_empty(), "the text backend must receive no request");
        assert!(asr.received().await.is_empty(), "speech must not reach the configured transcribe host");
        shutdown_app(&app).await;
        asr.stop().await;
        text.stop().await;
    }

    #[tokio::test]
    async fn a_confirmed_audio_route_beside_a_text_backend_is_allowed() {
        let asr = Stub::start(StubReply::json(r#"{"text":"confirmed transcript"}"#)).await;
        let tts = Stub::start(StubReply::wav(speech_wav())).await;
        let (app, _dir) = make_app(asr.port, tts.port).await;
        {
            let slot = app.slot.lock().await;
            if let Slot::Pending(gw) = &*slot {
                gw.set_backend(Some(plinth_engines::gateway::ActiveBackend {
                    port: asr.port,
                    alias: "text".into(),
                    native_messages: false,
                    engine: None,
                }));
            } else {
                panic!("expected pending gateway");
            }
        }
        let out = transcribe_req(&app, &id(20), "fixture.wav", "").await.unwrap();
        assert_eq!(out["text"], "confirmed transcript");
        assert_eq!(asr.received().await.len(), 1);
        let out = speech_req(&app, &id(21), "hello", "", "").await.unwrap();
        assert!(out["audio"].is_string());
        assert_eq!(tts.received().await.len(), 1);
        shutdown_app(&app).await;
        asr.stop().await;
        tts.stop().await;
    }

    async fn signed_post_test(
        client: &reqwest::Client,
        origin: &str,
        token: &LocalToken,
        target: &str,
        body: Vec<u8>,
        content_type: &str,
        accept: &str,
    ) -> Result<reqwest::Response, String> {
        let proof = local_peer::prove(client, origin, token, "POST", target, &body)
            .await
            .map_err(proof_refusal)?;
        let url = reqwest::Url::parse(&format!("{origin}{target}")).unwrap();
        let resp = client
            .post(url)
            .header(local_peer::PROOF_HEADER, proof)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .header(reqwest::header::ACCEPT, accept)
            .body(body)
            .send()
            .await
            .map_err(|e| audio_error(format!("transport: {e}"), 503, "gateway_unreachable", None))?;
        Ok(resp)
    }
}
