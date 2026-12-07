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

/// Why the chat request was not sent or not answered.
enum SendError {
    /// This Windows user has no local token, so the program at the address cannot be told from Plinth. Nothing was sent.
    NoToken,
    Peer(plinth_runtime::local_peer::PeerError),
}

/// The chat request, signed with the local token. Without a token no connection is made at all: the conversation is the user's
/// content and goes only to a program that proved it is Plinth.
async fn send(http: &reqwest::Client, origin: &str, token: Option<&plinth_runtime::local_token::LocalToken>, body: &Value) -> Result<reqwest::Response, SendError> {
    let Some(token) = token else { return Err(SendError::NoToken) };
    plinth_runtime::local_peer::send_signed(http, origin, token, reqwest::Method::POST, "/v1/chat/completions", Some(body), |rq| rq).await.map_err(SendError::Peer)
}

/// The body of the chat request. Split out so a test can check it without a model.
///
/// `max_tokens` is only sent when the chat settings name a number: empty means no limit from Plinth, and the engine writes
/// until the model's context is full (it then stops with `finish_reason: "length"` like any truncation, which is why the
/// setting exists at all). `enable_thinking` is on unless the setting says otherwise — a model whose chat template has no such
/// switch ignores it, and a reasoning model answers better with its thinking shown (it is streamed separately and shown as
/// quiet text above the answer, never mixed into the reply).
fn chat_body(alias: &str, messages: &[Value], s: &plinth_runtime::settings::ChatSettings) -> Value {
    let mut body = json!({
        "model": alias,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
        "chat_template_kwargs": { "enable_thinking": s.thinking.unwrap_or(true) },
    });
    if let Some(n) = s.max_tokens {
        body["max_tokens"] = json!(n);
    }
    body
}

pub async fn run_chat(app: Arc<App>, h: AppHandle, id: String, messages: Vec<Value>) {
    let inst = app.instance.lock().unwrap().clone();
    if inst.state != "running" {
        return done_err(&h, &id, ui(Code::ChatNoModel, &[], &[GO_LAUNCH]));
    }
    let addr = app.gateway_addr.lock().unwrap().clone();
    let body = chat_body(&inst.alias, &messages, &app.settings().chat);
    let started = Instant::now();
    // The request proves that it comes from this Windows user (the gateway proves the same first) and carries no access key: the
    // gateway admits a valid proof from this PC without one, so a program in the middle finds no key to read. The reply is
    // streamed as before. Without a token (Credential Manager gave none) nothing is sent: the conversation is the user's content
    // and Plinth cannot tell whether the program on that port is Plinth, so it says what is wrong instead (`send` below).
    let origin = format!("http://{addr}");
    let sent = send(&app.http, &origin, super::hub::local_token().as_ref(), &body).await;
    let resp = match sent {
        Ok(r) => r,
        Err(SendError::NoToken) => {
            app.log(&h, "error", "gateway", "The chat request was not sent: this Windows user has no local Plinth token, so the program at the gateway address cannot be told from Plinth".to_string());
            return done_err(&h, &id, ui(Code::ChatNoLocalToken, &[], &[OPEN_LOGS, RETRY]));
        }
        Err(SendError::Peer(plinth_runtime::local_peer::PeerError::Unverified(why))) => {
            app.log(&h, "error", "gateway", format!("The chat request was not sent: the program at the gateway address did not prove that it is Plinth ({why})"));
            return done_err(&h, &id, ui(Code::LocalPeerUnverified, &[], &[OPEN_LOGS, RETRY]));
        }
        Err(SendError::Peer(e)) => {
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
            // A reasoning model streams its thinking before the answer (`reasoning_content`, or `thinking` on the other
            // shape). It goes out as its own field so the page can show it above the answer and keep it out of the reply.
            let think = v["choices"][0]["delta"]["reasoning_content"].as_str().or_else(|| v["delta"]["thinking"].as_str()).unwrap_or("");
            if !think.is_empty() {
                let el = started.elapsed().as_millis() as u64;
                let _ = h.emit("chat://delta", json!({ "id": id, "thinking": think, "done": false, "elapsed_ms": el }));
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_runtime::settings::ChatSettings;

    /// A loopback listener that notes whether anything connected to it.
    fn watched() -> (std::net::TcpListener, String) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", l.local_addr().unwrap());
        (l, origin)
    }

    #[tokio::test]
    async fn without_a_local_token_the_conversation_is_not_sent_anywhere() {
        let (listener, origin) = watched();
        let body = json!({ "messages": [{ "role": "user", "content": "my private question" }] });
        let r = send(&reqwest::Client::new(), &origin, None, &body).await;
        assert!(matches!(r, Err(SendError::NoToken)), "no token must stop the request before any connection");
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let accepted = listener.accept();
        assert!(matches!(&accepted, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock), "something connected to the port: {accepted:?}");
    }

    #[tokio::test]
    async fn with_a_token_the_request_does_reach_the_port_so_the_check_above_can_fail() {
        let (listener, origin) = watched();
        let token = plinth_runtime::local_token::LocalToken::generate().unwrap();
        let body = json!({ "messages": [] });
        // nothing answers properly, so the exchange ends in an error; what matters is that the connection was made
        let _ = send(&reqwest::Client::new(), &origin, Some(&token), &body).await;
        assert!(listener.accept().is_ok(), "a token must make the request go out");
    }

    /// Row 41: no number means no limit from Plinth; a number is sent as `max_tokens`. Row 42: thinking is on by default and
    /// follows the switch when it is set.
    #[test]
    fn the_reply_length_is_left_out_unless_a_number_is_set_and_thinking_is_on_by_default() {
        let dflt = ChatSettings::default();
        let b = chat_body("m", &[json!({ "role": "user", "content": "hi" })], &dflt);
        assert!(b.get("max_tokens").is_none(), "empty means the engine stops at the end of its context: {b}");
        assert_eq!(b["chat_template_kwargs"]["enable_thinking"], true, "thinking is asked for unless switched off");
        assert_eq!((b["stream"].clone(), b["model"].clone()), (json!(true), json!("m")), "the rest of the request is as before");
        assert_eq!(b["stream_options"]["include_usage"], true);

        let set = ChatSettings { max_tokens: Some(4096), thinking: Some(false) };
        let b = chat_body("m", &[], &set);
        assert_eq!(b["max_tokens"], 4096);
        assert_eq!(b["chat_template_kwargs"]["enable_thinking"], false);

        let on = ChatSettings { max_tokens: Some(1), thinking: Some(true) };
        assert_eq!(chat_body("m", &[], &on)["chat_template_kwargs"]["enable_thinking"], true);
    }

    #[test]
    fn the_refusal_is_a_coded_message_with_nothing_missing_and_the_buttons_to_retry() {
        let u = ui(Code::ChatNoLocalToken, &[], &[OPEN_LOGS, RETRY]);
        assert_eq!(u.coded.code, Code::ChatNoLocalToken);
        assert!(u.coded.missing().is_empty());
        assert!(u.json()["next"].as_array().unwrap().iter().any(|n| n["action"] == "retry"));
    }
}
