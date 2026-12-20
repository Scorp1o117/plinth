//! Demo-backend versions of the restricted audio IPC for WebView/UI walkthroughs.
//! They never touch a gateway, network, model, file or audio device; all results are synthetic.

use crate::audio_contract::{
    audio_error, begin_job, cancel_job, decode_audio_b64, encode_audio_b64, safe_filename, validate_identity,
    validate_speech_input, validate_wav_magic, AudioCancelReq, AudioSpeechReq, AudioTranscribeReq,
    MAX_AUDIO_BYTES,
};
use serde_json::{json, Value};
use std::{collections::HashMap, sync::Mutex, time::Duration};

type R<T> = Result<T, String>;

fn attempts() -> &'static Mutex<HashMap<String, usize>> {
    static ATTEMPTS: std::sync::OnceLock<Mutex<HashMap<String, usize>>> = std::sync::OnceLock::new();
    ATTEMPTS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn bump(key: &str) -> usize {
    let mut g = attempts().lock().unwrap_or_else(|p| p.into_inner());
    let n = g.entry(key.to_string()).or_insert(0);
    *n += 1;
    *n
}

fn wav_for(input: &str) -> Vec<u8> {
    let samples = 320 + input.chars().count() * 16;
    let data_len = samples * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&((36 + data_len) as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&8000u32.to_le_bytes());
    out.extend_from_slice(&16000u32.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    let mut state = (input.bytes().fold(17u32, |a, b| (a.wrapping_mul(33).wrapping_add(b as u32))) & 255) as i32 + 1;
    for i in 0..samples {
        state = (state * 33 + i as i32) & 255;
        let v = ((state - 128) * 32) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

async fn simulate<F>(request_id: &str, work: F, slow: bool) -> R<Value>
where
    F: std::future::Future<Output = R<Value>>,
{
    let mut guard = begin_job(request_id)?;
    let cancel = guard.cancel.take().expect("fresh job has a cancel receiver");
    let wait = async move {
        if slow {
            tokio::time::sleep(Duration::from_millis(2500)).await;
        } else {
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        work.await
    };
    tokio::pin!(wait);
    tokio::select! {
        biased;
        _ = cancel => Err(audio_error("The audio request was cancelled.", 0, "audio_cancelled", None)),
        result = &mut wait => result,
    }
}

pub(crate) async fn transcribe_inner(req: AudioTranscribeReq) -> R<Value> {
    if !crate::audio_contract::valid_request_id(&req.request_id) {
        return Err(audio_error("The audio request id must be 32 lowercase hex characters; nothing was sent.", 400, "invalid_request_id", None));
    }
    validate_identity(&req.model, "model")?;
    let filename = safe_filename(&req.filename)?;
    let bytes = decode_audio_b64(&req.data, MAX_AUDIO_BYTES)?;
    validate_wav_magic(&bytes)?;
    let slow = filename.contains("slow");
    let work = async move {
        if filename == "error-once.wav" && bump("asr:error-once") == 1 {
            return Err(audio_error("The demo audio host is busy; try again once.", 429, "rate_limited", Some("1")));
        }
        let text = if req.model.is_empty() {
            format!("mock transcript: {filename}")
        } else {
            format!("mock transcript: {filename} [model={}]", req.model)
        };
        Ok(json!({ "text": text }))
    };
    simulate(&req.request_id, work, slow).await
}

pub(crate) async fn speech_inner(req: AudioSpeechReq) -> R<Value> {
    if !crate::audio_contract::valid_request_id(&req.request_id) {
        return Err(audio_error("The audio request id must be 32 lowercase hex characters; nothing was sent.", 400, "invalid_request_id", None));
    }
    validate_speech_input(&req.input)?;
    validate_identity(&req.model, "model")?;
    validate_identity(&req.voice, "voice")?;
    let slow = req.input.contains("slow");
    let work = async move {
        if req.input == "error once" && bump("tts:error-once") == 1 {
            return Err(audio_error("The demo speech host is busy; try again once.", 429, "rate_limited", Some("1")));
        }
        let mut seed = req.input.clone();
        if !req.model.is_empty() {
            seed.push_str(&format!("|m={}", req.model));
        }
        if !req.voice.is_empty() {
            seed.push_str(&format!("|v={}", req.voice));
        }
        Ok(json!({ "audio": encode_audio_b64(&wav_for(&seed)) }))
    };
    simulate(&req.request_id, work, slow).await
}

pub(crate) fn cancel_inner(req: AudioCancelReq) -> R<Value> {
    Ok(json!({ "cancelled": cancel_job(&req.request_id) }))
}

#[tauri::command]
pub async fn audio_transcribe(req: AudioTranscribeReq) -> R<Value> {
    transcribe_inner(req).await
}

#[tauri::command]
pub async fn audio_speech(req: AudioSpeechReq) -> R<Value> {
    speech_inner(req).await
}

#[tauri::command]
pub fn audio_cancel(req: AudioCancelReq) -> R<Value> {
    cancel_inner(req)
}

#[tauri::command]
pub async fn audio_hosts_status() -> R<Value> {
    Ok(json!({
        "listening": false,
        "transcriptions": { "state": "unconfigured", "configured": false, "ready": false },
        "speech": { "state": "unconfigured", "configured": false, "ready": false },
        "candidates": { "engines": [], "transcriptions": [], "speech": [] }
    }))
}

#[tauri::command]
pub async fn audio_host_start(_req: Value) -> R<Value> {
    Err("The demo backend has no managed audio host; use the real app with a library build and model.".into())
}

#[tauri::command]
pub async fn audio_host_stop(_req: Value) -> R<Value> {
    Ok(json!({ "ok": true }))
}
