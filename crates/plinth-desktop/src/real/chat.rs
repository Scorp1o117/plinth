//! The in-app chat. It goes through the same gateway an outside client uses (`http://127.0.0.1:<port>/v1`), so what the
//! chat shows is what an API client gets. The reply is streamed (SSE) and pushed as `chat://delta`.

use super::{
    errors::{ui, UiErr, GO_LAUNCH, OPEN_LOGS, RETRY},
    state::App,
};
use plinth_core::msg::Code;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{sync::Arc, time::Instant};
use tauri::{AppHandle, Emitter};

fn done_err(h: &AppHandle, id: &str, e: UiErr) {
    let _ = h.emit("chat://delta", json!({ "id": id, "delta": "", "done": true, "error": e.json() }));
}

pub async fn run_chat(app: Arc<App>, h: AppHandle, id: String, messages: Vec<Value>) {
    let inst = app.instance.lock().unwrap().clone();
    if inst.state != "running" {
        return done_err(&h, &id, ui(Code::ChatNoModel, &[], &[GO_LAUNCH]));
    }
    let addr = app.gateway_addr.lock().unwrap().clone();
    let url = format!("http://{addr}/v1/chat/completions");
    let body = json!({
        "model": inst.alias,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
        "max_tokens": 1024,
        "chat_template_kwargs": { "enable_thinking": false },
    });
    let started = Instant::now();
    // The request proves that it comes from this Windows user (the gateway proves the same first) and carries no access key: the
    // gateway admits a valid proof from this PC without one, so a program in the middle finds no key to read. The reply is
    // streamed as before. Without a token (Credential Manager gave none) it goes out plain, which a gateway that is not in remote
    // mode answers as well; the key is never sent.
    let origin = format!("http://{addr}");
    let sent = match super::hub::local_token() {
        Some(token) => plinth_runtime::local_peer::send_signed(&app.http, &origin, &token, reqwest::Method::POST, "/v1/chat/completions", Some(&body), |rq| rq).await,
        None => app.http.post(&url).json(&body).send().await.map_err(plinth_runtime::local_peer::PeerError::Transport),
    };
    let resp = match sent {
        Ok(r) => r,
        Err(plinth_runtime::local_peer::PeerError::Unverified(why)) => {
            app.log(&h, "error", "gateway", format!("The chat request was not sent: the program at the gateway address did not prove that it is Plinth ({why})"));
            return done_err(&h, &id, ui(Code::LocalPeerUnverified, &[], &[OPEN_LOGS, RETRY]));
        }
        Err(e) => {
            app.log(&h, "error", "gateway", format!("The chat request failed: {e}"));
            return done_err(&h, &id, ui(Code::ChatGatewayDown, &[], &[OPEN_LOGS, RETRY]));
        }
    };
    if !resp.status().is_success() {
        let code = resp.status();
        let text = resp.text().await.unwrap_or_default();
        app.log(&h, "error", "gateway", format!("The chat request returned {code}: {text}"));
        let e = if code.as_u16() == 503 { ui(Code::ChatNotReady, &[], &[RETRY, OPEN_LOGS]) } else { ui(Code::ChatFailed, &[("status", json!(code.as_u16()))], &[RETRY, OPEN_LOGS]) };
        return done_err(&h, &id, e);
    }
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut tokens: u64 = 0;
    let mut usage_tokens: Option<u64> = None;
    let vram = inst.vram_mb;
    let mut first: Option<Instant> = None;
    let mut bytes: Vec<u8> = Vec::new();
    loop {
        if app.chat_cancel.lock().unwrap().remove(&id) {
            let _ = h.emit("chat://delta", json!({ "id": id, "delta": "", "done": true, "cancelled": true, "tokens": tokens }));
            return; // dropping the stream closes the connection, llama.cpp stops generating
        }
        let next = tokio::time::timeout(std::time::Duration::from_millis(250), stream.next()).await;
        let chunk = match next {
            Err(_) => continue,
            Ok(None) => break,
            Ok(Some(Err(e))) => {
                app.log(&h, "error", "gateway", format!("The chat was interrupted: {e}"));
                return done_err(&h, &id, ui(Code::ChatInterrupted, &[], &[OPEN_LOGS, RETRY]));
            }
            Ok(Some(Ok(c))) => c,
        };
        bytes.extend_from_slice(&chunk);
        // Decode only whole UTF-8 sequences; the rest waits for the next chunk.
        let valid = match std::str::from_utf8(&bytes) {
            Ok(_) => bytes.len(),
            Err(e) => e.valid_up_to(),
        };
        buf.push_str(&String::from_utf8_lossy(&bytes[..valid]));
        bytes.drain(..valid);
        while let Some(pos) = buf.find('\n') {
            let line: String = buf.drain(..=pos).collect();
            let line = line.trim();
            let Some(data) = line.strip_prefix("data:") else { continue };
            let data = data.trim();
            if data == "[DONE]" {
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
            if let Some(n) = v["usage"]["completion_tokens"].as_u64() {
                usage_tokens = Some(n);
            }
            let delta = v["choices"][0]["delta"]["content"].as_str().unwrap_or("");
            if delta.is_empty() {
                continue;
            }
            first.get_or_insert_with(Instant::now);
            tokens += 1;
            let el = started.elapsed().as_millis() as u64;
            let gen = first.map(|f| f.elapsed().as_secs_f64()).unwrap_or(0.0).max(0.001);
            let _ = h.emit("chat://delta", json!({ "id": id, "delta": delta, "done": false, "tokens": tokens, "tok_s": tokens as f64 / gen, "vram_mb": vram, "elapsed_ms": el }));
        }
    }
    let total = usage_tokens.unwrap_or(tokens);
    let el = started.elapsed().as_millis() as u64;
    let gen = first.map(|f| f.elapsed().as_secs_f64()).unwrap_or(0.0).max(0.001);
    let _ = h.emit("chat://delta", json!({ "id": id, "delta": "", "done": true, "tokens": total, "tok_s": total as f64 / gen, "vram_mb": vram, "elapsed_ms": el }));
}
