//! The in-app chat. It goes through the same gateway an outside client uses (`http://127.0.0.1:<port>/v1`), so what the
//! chat shows is what an API client gets. The reply is streamed (SSE) and pushed as `chat://delta`.

use super::{
    errors::{ui, UiErr, GO_LAUNCH, OPEN_LOGS, RETRY},
    library,
    state::{App, Instance},
};
use plinth_core::msg::{Code, HasCode};
use plinth_engines::modality::{InputModalities, RunVision};
use plinth_engines::vision::MultimodalState;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::{sync::Arc, time::Instant};
use tauri::{AppHandle, Emitter};

pub(super) const CHAT_COMPLETIONS: &str = "/v1/chat/completions";

fn done_err(h: &AppHandle, id: &str, e: UiErr) {
    let _ = h.emit("chat://delta", json!({ "id": id, "delta": "", "done": true, "error": e.json() }));
}

/// Why the chat request was not sent or not answered.
enum SendError {
    Changed,
    /// This Windows user has no local token, so the program at the address cannot be told from Plinth. Nothing was sent.
    NoToken,
    Peer(plinth_runtime::local_peer::PeerError),
}

/// The chat request, signed with the local token. Without a token no connection is made at all: the conversation is the user's
/// content and goes only to a program that proved it is Plinth.
async fn send(http: &reqwest::Client, origin: &str, token: Option<&plinth_runtime::local_token::LocalToken>, body: &Value) -> Result<reqwest::Response, SendError> {
    let Some(token) = token else { return Err(SendError::NoToken) };
    plinth_runtime::local_peer::send_signed(http, origin, token, reqwest::Method::POST, CHAT_COMPLETIONS, Some(body), |rq| rq).await.map_err(SendError::Peer)
}

/// The multimodal facts of the model **this instance** is running: what its own files say, with the choice **this
/// instance was started with** on top (`Instance::mmproj`). The saved vision setting is deliberately not read: it
/// belongs to the next start, so saving "off" (or "on") while a model runs cannot change what the engine that is
/// running right now was given (issue #282). `None` when the model's file cannot be found: without facts, pictures are
/// refused rather than guessed at.
pub async fn vision_state(app: Arc<App>, inst: &Instance) -> Option<MultimodalState> {
    if inst.repo.is_empty() || inst.file.is_empty() {
        return None;
    }
    let root = app.library_root().await;
    let (repo, file) = (inst.repo.clone(), inst.file.clone());
    let inst = inst.clone();
    tokio::task::spawn_blocking(move || {
        // The page names the exact row it loaded (`library_id`/`revision`): read the model's own
        // facts and projector from that row, never from the unpinned `main` row of the same file
        // name (issue #378; a pinned revision can carry a projector main does not have).
        let path = library::vision_model_path(&root, &repo, inst.revision.as_deref(), &file, inst.library_id.as_deref())?;
        Some(instance_state(&path, &inst))
    })
    .await
    .ok()
    .flatten()
}

/// The multimodal state a chat on **this instance** reads: the model's own files with the choice this instance was
/// started with ([`Instance::mmproj`]). The saved vision setting is not a parameter of this function at all, so no
/// caller can let it reach a running model by accident.
pub fn instance_state(path: &std::path::Path, inst: &Instance) -> MultimodalState {
    plinth_engines::vision::multimodal_state(path, inst.mmproj.as_ref())
}

/// The two facts of the run that is happening now, and the one answer they make together (issue #282): what **this
/// instance's** start asked the engine for, and what the engine that is running right now says it can read. The saved
/// vision setting is neither of them. This is the one place the answer is made, so the composer (`chat_capabilities`)
/// and the turn itself (`run_chat`) cannot disagree.
pub struct RunFacts {
    /// What this instance's own files and its own start say.
    pub state: Option<MultimodalState>,
    /// What this run's engine says it can read.
    pub run: RunVision,
    /// Whether a message on this run may carry pictures.
    pub images: bool,
}

pub async fn run_facts(app: &Arc<App>, inst: &Instance) -> RunFacts {
    let state = vision_state(app.clone(), inst).await;
    let requested = state.as_ref().is_some_and(plinth_engines::attachments::accepts_images);
    let run = run_vision(app, inst, requested).await;
    let images = state.as_ref().is_some_and(|s| plinth_engines::attachments::accepts_images_for_run(s, &run));
    RunFacts { state, run, images }
}

/// What the engine that is running **right now** says it can read (issue #282): this run's own `/v1/models`,
/// asked through the gateway the chat itself uses. Nothing is cached and nothing is kept between calls, so an
/// instance that has since stopped can never lend its answer to the one that replaced it; an engine that cannot
/// be asked, or that states no modalities, is unknown — never "text only" and never "images".
pub async fn run_vision(app: &Arc<App>, inst: &Instance, requested: bool) -> RunVision {
    let unknown = RunVision { requested, engine: InputModalities::Unknown };
    let addr = app.gateway_addr.lock().unwrap().clone();
    if addr.is_empty() {
        return unknown;
    }
    let origin = format!("http://{addr}");
    let Some(token) = super::hub::local_token() else { return unknown };
    let sent = plinth_runtime::local_peer::send_signed(&app.http, &origin, &token, reqwest::Method::GET, "/v1/models", None, |rq| {
        rq.timeout(std::time::Duration::from_secs(5))
    })
    .await;
    let Ok(resp) = sent else { return unknown };
    if !resp.status().is_success() {
        return unknown;
    }
    let Ok(body) = resp.json::<Value>().await else { return unknown };
    RunVision { requested, engine: InputModalities::from_models_response(&body, &inst.alias) }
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

/// The generation clock: started by the first chunk that carries anything (thinking or answer), so the speed below
/// measures generating, not the wait for the first token. It used to start only on an answer chunk, while the final
/// total was the engine's `completion_tokens` (thinking + answer): a turn that only thought divided a real token
/// count by the 1 ms floor and reported a speed a thousand times too large (issue #83). One clock, one pair of counts.
struct GenClock { first: Option<Instant>, content_chunks: u64, thinking_chunks: u64 }

impl GenClock {
    fn new() -> Self {
        GenClock { first: None, content_chunks: 0, thinking_chunks: 0 }
    }

    /// One streamed chunk: thinking and answer both start the clock. Returns nothing; the counts are read back with `speed`.
    fn note(&mut self, thinking: bool, content: bool) {
        if thinking || content {
            self.first.get_or_insert_with(Instant::now);
        }
        if thinking {
            self.thinking_chunks += 1;
        }
        if content {
            self.content_chunks += 1;
        }
    }

    /// Seconds since the first chunk, never below the time one chunk takes to emit (the floor the old code used).
    /// With no chunk at all there is no generation to time, and the caller reports no speed.
    fn secs(&self) -> f64 {
        self.first.map(|f| f.elapsed().as_secs_f64()).unwrap_or(0.0).max(0.001)
    }

    fn any(&self) -> bool {
        self.first.is_some()
    }

    /// Tokens over the generation time. The live figure counts answer chunks (the only count known mid-stream);
    /// the final figure uses the engine's `completion_tokens` total when it sent one, over the same clock.
    fn speed(&self, tokens: u64) -> f64 {
        tokens as f64 / self.secs()
    }
}

// Usage and timings may arrive on separate events, including a final event with no choices.
#[derive(Default)]
struct ReplyUsage {
    prompt: Option<u64>,
    total: Option<u64>,
    prefill: Option<f64>,
    decode: Option<f64>,
    first_ms: Option<f64>,
    prompt_ms: Option<f64>,
    predicted_ms: Option<f64>,
}

impl ReplyUsage {
    fn observe(&mut self, v: &Value) {
        let usage = &v["usage"];
        let timings = &v["timings"];
        self.prompt = usage["prompt_tokens"].as_u64().or(self.prompt);
        self.total = usage["total_tokens"].as_u64().or(self.total);
        let positive = |k: &str| timings[k].as_f64().filter(|n| *n > 0.0 && n.is_finite());
        self.first_ms = positive("ttft_ms").or(self.first_ms);
        self.prefill = positive("prompt_per_second").or(self.prefill);
        self.decode = positive("predicted_per_second").or(self.decode);
        self.prompt_ms = positive("prompt_ms").or(self.prompt_ms);
        self.predicted_ms = positive("predicted_ms").or(self.predicted_ms);
    }

    fn finish(&self, event: &mut Value, completion: Option<u64>, ttft_ms: Option<f64>) {
        let total = self.total.or_else(|| self.prompt?.checked_add(completion?));
        event["ttft_ms"] = json!(self.first_ms.or(ttft_ms));
        event["ttft_source"] = json!(self.first_ms.map(|_| "engine").or(ttft_ms.map(|_| "desktop")));
        event["speed_source"] = json!(if self.decode.is_some() { Some("engine") } else if ttft_ms.is_some() { Some("desktop") } else { None });
        event["prompt_tokens"] = json!(self.prompt);
        event["completion_tokens"] = json!(completion);
        event["total_tokens"] = json!(total);
        event["tokens_estimated"] = json!(completion.is_none());
        event["prefill_tps"] = json!(self.prefill);
        event["decode_tps"] = json!(self.decode);
        event["prompt_ms"] = json!(self.prompt_ms);
        event["predicted_ms"] = json!(self.predicted_ms);
    }
}

/// Split one SSE `data:` payload into (thinking, answer, usage completion tokens). Pure, so the speed test below
/// needs no model. Both text fields default to empty when the shape does not carry them.
fn sse_pieces(v: &Value) -> (&str, &str, Option<u64>) {
    let usage = v["usage"]["completion_tokens"].as_u64();
    let delta = v["choices"][0]["delta"]["content"].as_str().unwrap_or("");
    // A reasoning model streams its thinking before the answer (`reasoning_content`, or `thinking` on the other
    // shape). It goes out as its own field so the page can show it above the answer and keep it out of the reply.
    let think = v["choices"][0]["delta"]["reasoning_content"].as_str().or_else(|| v["delta"]["thinking"].as_str()).unwrap_or("");
    (think, delta, usage)
}

struct ChatDispatch {
    host: Arc<plinth_engines::host::EngineHost>,
    run: plinth_engines::host::AdoptedRun,
    port: u16,
}

/// A turn can begin before staging starts. Bind routed PolyStrata turns even when
/// the update flag has not been set yet, without acquiring the host operation lock.
async fn chat_dispatch(app: &Arc<App>, inst: &Instance, addr: &str) -> Result<Option<ChatDispatch>, ()> {
    use plinth_engines::EngineId;
    let staging = app.eng_update.lock().unwrap().staging_instance.clone();
    let routed = inst.engine == EngineId::Polystrata.as_str() && inst.instance_id.starts_with("adopted:")
        && app.instances.lock().unwrap().as_ref().is_some_and(|layer| layer.routing);
    let dispatch = if staging.is_some() || routed {
        let host = super::engine::current_host(app).await.ok_or(())?;
        let ad = host.adopted_run().ok_or(())?;
        let run = host.running().ok_or(())?;
        if staging.is_some_and(|id| id != inst.instance_id)
            || inst.instance_id != super::engine::adopted_page_token(&ad)
            || addr != format!("127.0.0.1:{}", host.gateway.addr().port())
            || run.generation != ad.generation || run.instance != inst.instance_id
            || run.engine != EngineId::Polystrata
            || !host.gateway.desktop_chat_current(&ad, &inst.alias, run.port, inst.pid).await {
            return Err(());
        }
        Some(ChatDispatch { host, run: ad, port: run.port })
    } else { None };
    let page = app.instance.lock().unwrap();
    if page.state != "running" || page.instance_id != inst.instance_id || page.alias != inst.alias || page.pid != inst.pid {
        return Err(());
    }
    Ok(dispatch)
}

async fn send_bound(
    app: &App, origin: &str, inst: &Instance, body: &Value, target: ChatDispatch,
) -> Result<reqwest::Response, SendError> {
    let token = super::hub::local_token().ok_or(SendError::NoToken)?;
    let (proof, request) = plinth_runtime::local_peer::prepare_signed(
        &app.http, origin, &token, reqwest::Method::POST, CHAT_COMPLETIONS, Some(body),
    ).await.map_err(SendError::Peer)?;
    if !target.host.gateway.bind_desktop_chat(&proof, target.run, inst.alias.clone(), target.port, inst.pid) {
        return Err(SendError::Changed);
    }
    #[cfg(test)]
    app.cross_test_gate("chat.after_proof").await;
    request.send().await.map_err(|e| SendError::Peer(e.into()))
}

pub async fn run_chat(app: Arc<App>, h: AppHandle, id: String, messages: Vec<Value>, summary_tokens: Option<u32>) {
    let inst = app.instance.lock().unwrap().clone();
    if inst.state != "running" {
        return done_err(&h, &id, ui(Code::ChatNoModel, &[], &[GO_LAUNCH]));
    }
    // Attachments (issue #239) before anything goes out: the page's attachment lists become the `content` parts the
    // gateway passes through, and a picture on a model that cannot see it is refused here, with a sentence that says
    // which model and what to do — never silently dropped.
    //
    // Two facts, kept apart (issue #282): what **this instance's** start asked the engine for, and what the engine that
    // is running right now says it can read. An engine that answers `text` only refuses pictures even when Plinth asked
    // for them; an engine that says nothing is not a refusal, and is never called "on". The saved vision setting is
    // neither: saving "off" while this model runs changes the next start, not this one.
    let facts = run_facts(&app, &inst).await;
    #[cfg(test)]
    app.cross_test_gate("chat.after_facts").await;
    if facts.run.contradicted() {
        app.log(&h, "warn", "gateway", format!("The chat asked {} for pictures, but the engine that is running now says it takes text only; pictures are refused for this run.", inst.name));
    }
    let images = facts.images;
    let messages = match plinth_engines::attachments::request_messages(&messages, images, &inst.name) {
        Ok(m) => m,
        Err(r) => {
            let e = UiErr::of(r.coded());
            app.log(&h, "error", "gateway", format!("The chat request was not sent: {}", e.english()));
            return done_err(&h, &id, e);
        }
    };
    let addr = app.gateway_addr.lock().unwrap().clone();
    let Ok(dispatch) = chat_dispatch(&app, &inst, &addr).await else {
        return done_err(&h, &id, ui(Code::ChatNoModel, &[], &[GO_LAUNCH]));
    };
    let mut body = chat_body(&inst.alias, &messages, &app.settings().chat);
    if let Some(n) = summary_tokens {
        body["max_tokens"] = json!(n.clamp(1, 512));
        body["chat_template_kwargs"] = json!({"enable_thinking":false});
    }
    let started = Instant::now();
    // The request proves that it comes from this Windows user (the gateway proves the same first) and carries no access key: the
    // gateway admits a valid proof from this PC without one, so a program in the middle finds no key to read. The reply is
    // streamed as before. Without a token (Credential Manager gave none) nothing is sent: the conversation is the user's content
    // and Plinth cannot tell whether the program on that port is Plinth, so it says what is wrong instead (`send` below).
    let origin = format!("http://{addr}");
    let sent = match dispatch {
        Some(target) => send_bound(&app, &origin, &inst, &body, target).await,
        None => send(&app.http, &origin, super::hub::local_token().as_ref(), &body).await,
    };
    let resp = match sent {
        Err(SendError::Changed) => return done_err(&h, &id, ui(Code::ChatNoModel, &[], &[GO_LAUNCH])),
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
    let mut reply = ReplyUsage::default();
    let vram = inst.vram_mb;
    let mut clock = GenClock::new();
    let mut bytes: Vec<u8> = Vec::new();
    let mut complete = false;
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
                complete = true;
                continue;
            }
            let Ok(v) = serde_json::from_str::<Value>(data) else { continue };
            if summary_tokens.is_some() && (v.get("error").is_some() || v["choices"][0]["finish_reason"] == "length") {
                return done_err(&h, &id, ui(Code::ChatInterrupted, &[], &[RETRY]));
            }
            complete |= v["choices"][0]["finish_reason"] == "stop";
            reply.observe(&v);
            let (think, delta, usage) = sse_pieces(&v);
            if let Some(n) = usage {
                usage_tokens = Some(n);
            }
            // Thinking counts for the clock exactly like an answer chunk (issue #83): the generation starts at the
            // first thinking token, not at the first answer token.
            clock.note(!think.is_empty(), !delta.is_empty());
            if !think.is_empty() {
                let el = started.elapsed().as_millis() as u64;
                let _ = h.emit("chat://delta", json!({ "id": id, "thinking": think, "done": false, "elapsed_ms": el }));
            }
            if delta.is_empty() {
                continue;
            }
            tokens += 1;
            let el = started.elapsed().as_millis() as u64;
            let _ = h.emit("chat://delta", json!({ "id": id, "delta": delta, "done": false, "tokens": tokens, "tok_s": clock.speed(tokens), "vram_mb": vram, "elapsed_ms": el }));
        }
    }
    if summary_tokens.is_some() && !complete {
        return done_err(&h, &id, ui(Code::ChatInterrupted, &[], &[RETRY]));
    }
    // One numerator and one clock (issue #83): when the engine sent its usage total, the speed is that total over the
    // generation time measured from the first chunk of either kind; without it, the counted answer chunks. A turn
    // that produced nothing has nothing to divide, so it reports 0 rather than a speed over the 1 ms floor.
    let total = usage_tokens.unwrap_or(tokens);
    let el = started.elapsed().as_millis() as u64;
    let tok_s = if clock.any() { clock.speed(total) } else { 0.0 };
    let mut event = json!({ "id": id, "delta": "", "done": true, "tokens": total, "tok_s": tok_s, "vram_mb": vram, "elapsed_ms": el });
    let ttft = clock.first.map(|first| first.duration_since(started).as_secs_f64() * 1000.0);
    reply.finish(&mut event, usage_tokens, ttft);
    let _ = h.emit("chat://delta", event);
}

#[cfg(test)]
mod tests {
    use super::*;
    use plinth_runtime::settings::ChatSettings;

    #[test]
    fn reply_usage_keeps_split_frames_and_marks_missing_counts() {
        let mut r = ReplyUsage::default();
        let mut e = json!({});
        r.observe(&json!({"timings":{"prompt_per_second":42.5,"predicted_per_second":-1}}));
        r.observe(&json!({"usage":{"prompt_tokens":18}}));
        r.finish(&mut e, Some(7), Some(123.456));
        assert_eq!(e["total_tokens"], 25);
        assert_eq!(e["ttft_ms"], 123.456);
        assert_eq!(e["ttft_source"], "desktop");
        assert_eq!(e["prefill_tps"], 42.5);
        assert!(e["decode_tps"].is_null());
        r.finish(&mut e, None, None);
        assert_eq!(e["tokens_estimated"], true);
        assert!(e["total_tokens"].is_null() && e["ttft_ms"].is_null());
        r.observe(&json!({"timings":{"ttft_ms":111.5}}));
        r.finish(&mut e, None, Some(123.456));
        assert_eq!(e["ttft_source"], "engine");
        assert_eq!(e["ttft_ms"], 111.5);
    }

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

    /// Issue #83: the clock starts at the first chunk of either kind. Backdating `first` simulates a thinking phase
    /// that ran before any answer arrived — the shape that used to report an absurd speed.
    #[test]
    fn thinking_starts_the_clock_so_a_thinking_only_turn_reports_a_sane_speed() {
        let mut c = GenClock::new();
        c.note(true, false); // a thinking chunk, no answer yet
        c.first = Some(Instant::now() - std::time::Duration::from_millis(2000));
        // the old code never set `first` here and divided the usage total by the 1 ms floor (x1000)
        let secs = c.secs();
        assert!(secs >= 2.0, "the clock must run from the first thinking chunk, not the floor: {secs}");
        let total = 50u64; // what the engine would report as completion_tokens for a thinking-only turn
        let s = c.speed(total);
        assert!(s < 100.0, "50 thinking tokens over 2 s is 25 tok/s, not thousands: {s}");
        assert_eq!(c.thinking_chunks, 1);
        assert_eq!(c.content_chunks, 0);
    }

    #[test]
    fn an_answer_chunk_alone_also_starts_the_clock_and_both_kinds_count() {
        let mut c = GenClock::new();
        assert!(!c.any());
        c.note(false, true); // an answer chunk with no thinking before it
        assert!(c.any());
        assert_eq!(c.content_chunks, 1);
        assert_eq!(c.thinking_chunks, 0);
        // a chunk carrying both kinds is one generation step of each kind, and the clock is already running
        c.note(true, true);
        assert_eq!(c.content_chunks, 2);
        assert_eq!(c.thinking_chunks, 1);
        // an empty chunk starts nothing
        let mut e = GenClock::new();
        e.note(false, false);
        assert!(!e.any());
    }

    #[test]
    fn the_final_speed_uses_the_usage_total_over_the_same_clock() {
        let mut c = GenClock::new();
        c.note(true, false);
        c.note(false, true);
        c.note(false, true);
        c.first = Some(Instant::now() - std::time::Duration::from_millis(1000));
        // 30 completion tokens (thinking + answer) over the 1 s the generation took: the numerator and the clock
        // now describe the same span, so the figure is the engine's own generation pace.
        let s = c.speed(30);
        assert!((25.0..=35.0).contains(&s), "expected about 30 tok/s, got {s}");
    }

    #[test]
    fn sse_payloads_split_into_thinking_answer_and_usage() {
        let both = json!({
            "choices": [{ "delta": { "reasoning_content": "hmm", "content": "hi" } }],
            "usage": { "completion_tokens": 7 }
        });
        assert_eq!(sse_pieces(&both), ("hmm", "hi", Some(7)));
        // the other shape carries its thinking outside `choices`
        let other = json!({ "choices": [{ "delta": {} }], "delta": { "thinking": "wait", "content": "no" } });
        assert_eq!(sse_pieces(&other).0, "wait");
        assert_eq!(sse_pieces(&other).2, None);
        // a payload with neither field is empty, not a generation step
        let empty = json!({ "choices": [{ "delta": {} }] });
        assert_eq!(sse_pieces(&empty), ("", "", None));
    }

    use super::*;
    use plinth_engines::modality::InputModalities;
    use plinth_engines::types::MmprojChoice;

    /// A version 2 `BASALTMF` pack with a `vision/mmproj` section, written the way `tools/model_file.py` lays one out.
    fn pack_with_tower(path: &std::path::Path) {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&[0u8; 64 * 1024]).unwrap();
        let off = f.stream_position().unwrap();
        let aligned = off.div_ceil(2 << 20) * (2 << 20);
        f.write_all(&vec![0u8; (aligned - off) as usize]).unwrap();
        f.write_all(&[7u8; 64]).unwrap();
        let end = f.stream_position().unwrap();
        let mut head = Vec::new();
        head.extend_from_slice(b"BASALTMF");
        head.extend_from_slice(&2u32.to_le_bytes());
        head.extend_from_slice(&1u32.to_le_bytes());
        head.extend_from_slice(&end.to_le_bytes());
        head.extend_from_slice(&[0u8; 40]);
        let mut n = [0u8; 64];
        n[..b"vision/mmproj".len()].copy_from_slice(b"vision/mmproj");
        head.extend_from_slice(&n);
        head.extend_from_slice(&aligned.to_le_bytes());
        head.extend_from_slice(&64u64.to_le_bytes());
        head.extend_from_slice(&[0u8; 48]);
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(&head).unwrap();
    }

    fn running(mmproj: Option<MmprojChoice>) -> Instance {
        Instance { state: "running", repo: "local/m".into(), file: "m.basalt".into(), name: "m".into(), alias: "m".into(), mmproj, ..Instance::stopped() }
    }

    /// Issue #282: a chat on the running model reads **this instance's** start, so saving "off" (or "on") for the next
    /// start cannot change the run that is happening now — in either direction.
    #[test]
    fn the_saved_setting_belongs_to_the_next_start_not_to_this_run() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("m.basalt");
        pack_with_tower(&pack);

        // this instance was started automatically: the pack's own tower is what it was given, whatever the settings say now
        let auto = running(None);
        let state = instance_state(&pack, &auto);
        assert!(state.understands_images && !state.turned_off, "{state:?}");
        assert!(plinth_engines::attachments::accepts_images(&state));

        // this instance was started with pictures off: it runs text only, and saving "on" for the next start cannot
        // turn pictures on for it (the reverse of the first case)
        let off = running(Some(MmprojChoice::Off));
        let state = instance_state(&pack, &off);
        assert!(!state.understands_images && state.turned_off, "{state:?}");
        assert!(!plinth_engines::attachments::accepts_images(&state));

        // a projector chosen by hand for this start is this start's own choice
        let asked = running(Some(MmprojChoice::File(d.path().join("mmproj-F16.gguf"))));
        assert!(instance_state(&pack, &asked).understands_images);
    }

    /// And the engine's own answer for this run still decides: an instance started with pictures whose engine says
    /// text only refuses them, and an engine that says nothing is neither a refusal nor a proof.
    #[test]
    fn the_running_engines_own_answer_still_decides_this_run() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("m.basalt");
        pack_with_tower(&pack);
        let state = instance_state(&pack, &running(None));
        let yes = RunVision { requested: true, engine: InputModalities::TextAndImages };
        let text = RunVision { requested: true, engine: InputModalities::Text };
        let unknown = RunVision { requested: true, engine: InputModalities::Unknown };
        assert!(plinth_engines::attachments::accepts_images_for_run(&state, &yes));
        assert!(!plinth_engines::attachments::accepts_images_for_run(&state, &text), "the engine says text only");
        assert!(plinth_engines::attachments::accepts_images_for_run(&state, &unknown), "an engine that says nothing is not a refusal");
        // and the run that was started without pictures is refused whatever the engine says
        let off_state = instance_state(&pack, &running(Some(MmprojChoice::Off)));
        for run in [yes, text, unknown] {
            assert!(!plinth_engines::attachments::accepts_images_for_run(&off_state, &RunVision { requested: false, engine: run.engine }));
        }
    }

}
