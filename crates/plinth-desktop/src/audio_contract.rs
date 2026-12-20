//! Shared, dependency-light contract for the restricted desktop audio IPC.
//!
//! The UI never sends a URL, host, port, path or header. It sends one of two fixed operations with a
//! client-generated request id; the real backend signs a fixed gateway route, and the demo backend
//! only simulates the same command shapes. Cancellation is keyed by that request id and never reused.

use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Mutex, OnceLock},
};
use tokio::sync::oneshot;

/// A single WAV upload (or returned WAV) is capped at 8 MiB in memory.
pub const MAX_AUDIO_BYTES: usize = 8 * 1024 * 1024;
/// A transcription response is capped at 256 KiB of text and 512 KiB of JSON body.
pub const MAX_TRANSCRIPT_BYTES: usize = 256 * 1024;
pub const MAX_TRANSCRIPT_RESPONSE_BYTES: usize = 512 * 1024;
/// The audio host's text contract: nonblank, no NUL, at most 256 Unicode scalar values.
pub const MAX_TEXT_CHARS: usize = 256;
/// Model and voice names are opaque request identities, passed unchanged when present.
pub const MAX_IDENTITY_CHARS: usize = 256;
/// A filename is only a multipart label; it is never a filesystem path.
pub const MAX_FILENAME_CHARS: usize = 120;
/// Request ids are 32 lowercase hex characters from the UI (128 bits of randomness).
pub const REQUEST_ID_LEN: usize = 32;
/// At most this many audio requests may be in flight in one app process.
pub const MAX_ACTIVE_JOBS: usize = 16;
const MAX_RECENT_JOBS: usize = 256;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioTranscribeReq {
    pub request_id: String,
    /// base64url without padding of the unchanged WAV file bytes.
    pub data: String,
    #[serde(default)]
    pub filename: String,
    #[serde(default)]
    pub model: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioSpeechReq {
    pub request_id: String,
    pub input: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub voice: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioCancelReq {
    pub request_id: String,
}

pub fn valid_request_id(id: &str) -> bool {
    id.len() == REQUEST_ID_LEN && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn validate_identity(value: &str, what: &str) -> Result<(), String> {
    if value.chars().count() > MAX_IDENTITY_CHARS {
        return Err(format!("The {what} name is longer than {MAX_IDENTITY_CHARS} characters; nothing was sent."));
    }
    if value.chars().any(|c| c == '\0' || c == '\r' || c == '\n' || c.is_control()) {
        return Err(format!("The {what} name contains a control character; nothing was sent."));
    }
    Ok(())
}

/// Keep a safe multipart label, never a path. Empty names use `audio.wav`.
pub fn safe_filename(name: &str) -> Result<String, String> {
    if name.is_empty() {
        return Ok("audio.wav".into());
    }
    if name.chars().count() > MAX_FILENAME_CHARS {
        return Err(format!("The file name is longer than {MAX_FILENAME_CHARS} characters; nothing was sent."));
    }
    if name.chars().any(|c| matches!(c, '/' | '\\' | '"' | '\0' | '\r' | '\n') || c.is_control()) {
        return Err("The file name contains a path separator or control character; nothing was sent.".into());
    }
    Ok(name.to_string())
}

pub fn validate_speech_input(input: &str) -> Result<(), String> {
    if input.trim().is_empty() || input.chars().any(|c| c == '\0') || input.chars().count() > MAX_TEXT_CHARS {
        return Err(format!("Text must be nonblank, free of NUL and at most {MAX_TEXT_CHARS} Unicode characters; nothing was sent."));
    }
    Ok(())
}

pub fn validate_wav_magic(bytes: &[u8]) -> Result<(), String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("The audio data is not a RIFF/WAVE file; nothing was sent.".into());
    }
    Ok(())
}

fn max_encoded_len(max_bytes: usize) -> usize {
    (max_bytes + 2) / 3 * 4
}

/// Decode base64url after a length check, so a hostile IPC payload cannot allocate past the cap.
pub fn decode_audio_b64(value: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    if value.len() > max_encoded_len(max_bytes) {
        return Err(format!("The audio data is larger than the {max_bytes} byte limit; nothing was sent."));
    }
    let bytes = plinth_runtime::local_peer::base64url_decode(value)
        .ok_or_else(|| "The audio data is not valid base64url; nothing was sent.".to_string())?;
    if bytes.len() > max_bytes {
        return Err(format!("The audio data is larger than the {max_bytes} byte limit; nothing was sent."));
    }
    Ok(bytes)
}

pub fn encode_audio_b64(bytes: &[u8]) -> String {
    plinth_runtime::settings::base64url(bytes)
}

/// The one error shape the audio IPC client reads: `{ error: { message, status, code, retry_after } }`.
pub fn audio_error(message: impl Into<String>, status: u16, code: &str, retry_after: Option<&str>) -> String {
    let mut message = message.into();
    if message.chars().count() > 1024 {
        message = message.chars().take(1024).collect();
    }
    serde_json::json!({
        "error": {
            "message": message,
            "status": status,
            "code": code,
            "retry_after": retry_after,
        }
    })
    .to_string()
}

/// Turns a gateway/host JSON error body into the same structured error, keeping 401/429 and Retry-After.
pub fn gateway_error(status: u16, body: &[u8], retry_after: Option<&str>) -> String {
    let value: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
    let message = value
        .pointer("/error/message")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/error").and_then(Value::as_str))
        .or_else(|| value.get("message").and_then(Value::as_str))
        .map(str::to_string)
        .unwrap_or_else(|| format!("The audio gateway returned HTTP {status}"));
    let code = value
        .pointer("/error/code")
        .and_then(Value::as_str)
        .or_else(|| value.pointer("/error/type").and_then(Value::as_str))
        .unwrap_or("audio_http_error");
    audio_error(message, status, code, retry_after)
}

struct JobTable {
    active: HashMap<String, oneshot::Sender<()>>,
    recent: VecDeque<String>,
    recent_set: HashSet<String>,
}

impl JobTable {
    fn new() -> Self {
        Self { active: HashMap::new(), recent: VecDeque::new(), recent_set: HashSet::new() }
    }

    fn remember(&mut self, id: String) {
        if self.recent_set.insert(id.clone()) {
            self.recent.push_back(id);
        }
        while self.recent.len() > MAX_RECENT_JOBS {
            if let Some(old) = self.recent.pop_front() {
                self.recent_set.remove(&old);
            }
        }
    }
}

fn jobs() -> &'static Mutex<JobTable> {
    static JOBS: OnceLock<Mutex<JobTable>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(JobTable::new()))
}

pub struct JobGuard {
    pub id: String,
    pub cancel: Option<oneshot::Receiver<()>>,
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        let mut t = jobs().lock().unwrap_or_else(|p| p.into_inner());
        t.active.remove(&self.id);
        t.remember(self.id.clone());
    }
}

/// Register one unique request id. An id still active or used before is refused, so a delayed cancel
/// for an old task can never land on a successor that happens to reuse the id.
pub fn begin_job(id: &str) -> Result<JobGuard, String> {
    if !valid_request_id(id) {
        return Err(audio_error("The audio request id must be 32 lowercase hex characters; nothing was sent.", 400, "invalid_request_id", None));
    }
    let mut t = jobs().lock().unwrap_or_else(|p| p.into_inner());
    if t.active.contains_key(id) || t.recent_set.contains(id) {
        return Err(audio_error("That audio request id was already used; nothing was sent.", 409, "request_id_in_use", None));
    }
    if t.active.len() >= MAX_ACTIVE_JOBS {
        return Err(audio_error("Too many audio requests are already running; wait or cancel one first.", 429, "audio_busy", None));
    }
    let (tx, rx) = oneshot::channel();
    t.active.insert(id.to_string(), tx);
    Ok(JobGuard { id: id.to_string(), cancel: Some(rx) })
}

/// Cancel exactly the active job with this id. Returns false for an unknown, finished or already cancelled id.
pub fn cancel_job(id: &str) -> bool {
    if !valid_request_id(id) {
        return false;
    }
    let mut t = jobs().lock().unwrap_or_else(|p| p.into_inner());
    if let Some(tx) = t.active.remove(id) {
        t.remember(id.to_string());
        let _ = tx.send(());
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: char) -> String { std::iter::repeat_n(n, REQUEST_ID_LEN).collect() }

    #[test]
    fn request_ids_are_strict_and_never_reused() {
        assert!(valid_request_id(&id('a')));
        assert!(!valid_request_id(&"A".repeat(REQUEST_ID_LEN)));
        assert!(!valid_request_id(&"a".repeat(31)));
        let g = begin_job(&id('b')).unwrap();
        assert!(begin_job(&id('b')).is_err(), "active id is refused");
        assert!(cancel_job(&id('b')));
        assert!(!cancel_job(&id('b')), "cancelling twice is a no-op");
        drop(g);
        assert!(begin_job(&id('b')).is_err(), "a used id stays reserved in the recent ring");
    }

    #[test]
    fn audio_base64_round_trips_and_enforces_the_cap_before_allocating() {
        let bytes: Vec<u8> = (0..2048u32).map(|i| (i * 31) as u8).collect();
        let text = encode_audio_b64(&bytes);
        assert_eq!(decode_audio_b64(&text, 2048).unwrap(), bytes);
        assert!(decode_audio_b64(&text, 2047).is_err());
        let too_long = "A".repeat(max_encoded_len(MAX_AUDIO_BYTES) + 1);
        assert!(decode_audio_b64(&too_long, MAX_AUDIO_BYTES).is_err());
    }

    #[test]
    fn identities_preserve_exact_spacing_while_rejecting_control_injection() {
        assert!(validate_identity(" ASR alias ", "model").is_ok());
        let value = "x".repeat(MAX_IDENTITY_CHARS + 1);
        assert!(validate_identity(&value, "model").is_err());
        assert!(validate_identity("bad\r\nX: y", "model").is_err());
        assert_eq!(safe_filename("").unwrap(), "audio.wav");
        assert_eq!(safe_filename("fixture.wav").unwrap(), "fixture.wav");
        assert!(safe_filename("../x.wav").is_err());
        assert!(safe_filename("a\"b.wav").is_err());
    }

    #[test]
    fn speech_and_wav_validation_match_the_host_contract() {
        assert!(validate_speech_input("  hello  ").is_ok());
        assert!(validate_speech_input(" \n ").is_err());
        assert!(validate_speech_input("bad\0text").is_err());
        assert!(validate_speech_input(&"😀".repeat(257)).is_err());
        assert!(validate_wav_magic(b"RIFF\0\0\0\0WAVEfmt ").is_ok());
        assert!(validate_wav_magic(b"not a wav").is_err());
    }

    #[test]
    fn gateway_errors_keep_status_code_and_retry_after() {
        let raw = br#"{"error":{"message":"busy","type":"rate_limited","code":"audio_busy"}}"#;
        let parsed: Value = serde_json::from_str(&gateway_error(429, raw, Some("7"))).unwrap();
        assert_eq!(parsed["error"]["status"], 429);
        assert_eq!(parsed["error"]["code"], "audio_busy");
        assert_eq!(parsed["error"]["retry_after"], "7");
        assert_eq!(parsed["error"]["message"], "busy");
    }
}
