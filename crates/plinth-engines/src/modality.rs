//! What a running engine says it can read — read from **this run's** own `/v1/models`.
//!
//! Plinth asks an engine for pictures in the launch (a projector beside GGUF weights, a reader program, a pack's own
//! tower with `"vision": "dynamic"` in Basalt's run config). That is a *request*. Whether the engine that is running
//! right now really takes images is a different fact, and the only place it is stated is the engine's own model list:
//! `data[].architecture.input_modalities`.
//!
//! Issue #282 is what happens when the two are confused: a pack that carries a vision tower was started with no
//! `vision` key at all, the engine answered `text` only, and every screen still said the model could see. Nothing read
//! the engine's answer, so nothing could notice.
//!
//! Three answers, kept apart and never merged:
//!
//! * [`InputModalities::TextAndImages`] — the engine named `image` among its input modalities;
//! * [`InputModalities::Text`] — the engine named its input modalities and `image` is not one of them;
//! * [`InputModalities::Unknown`] — the engine said nothing this reader can read (no key, not a list of words, an
//!   empty list, a body that is not a model list, a row that cannot be told apart from another). Unknown is a real
//!   answer: it is never turned into "text only" and never into "images".
//!
//! Nothing here is cached. Every read is a read of the engine that is running now, so an answer from an instance that
//! has since stopped can never be used for the one that replaced it. The row is found by the target's **identity**,
//! never by its position in the list: a list where the target is not present, or where two rows claim its name, is
//! unknown — the first row is never taken as ours, and unknown is never read as "on".

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

/// What one engine's model row says it can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InputModalities {
    /// `image` is one of the input modalities the engine named.
    TextAndImages,
    /// The engine named its input modalities and `image` is not one of them.
    Text,
    /// The engine stated nothing this reader can read.
    Unknown,
}

impl InputModalities {
    /// The word the screens and the JSON use (`text_and_images`, `text`, `unknown`).
    pub fn as_str(self) -> &'static str {
        match self {
            InputModalities::TextAndImages => "text_and_images",
            InputModalities::Text => "text",
            InputModalities::Unknown => "unknown",
        }
    }

    /// Whether this engine says it takes images: `Some(true)`, `Some(false)`, or `None` when it says nothing.
    pub fn images(self) -> Option<bool> {
        match self {
            InputModalities::TextAndImages => Some(true),
            InputModalities::Text => Some(false),
            InputModalities::Unknown => None,
        }
    }

    /// One model row of `/v1/models`. `architecture.input_modalities` is read first: a list of words the engine
    /// itself named. NInfer states the same fact as `modalities.vision` (whether `--vision` accepts images); a
    /// boolean there answers when the input-modality list is absent. Anything else — the key missing, not a
    /// list, an empty list, a list holding something that is not a word — states nothing, and nothing is inferred
    /// from it.
    pub fn from_row(row: &Value) -> Self {
        if let Some(list) = row.get("architecture").and_then(|a| a.get("input_modalities")).and_then(Value::as_array) {
            if list.is_empty() {
                return InputModalities::Unknown;
            }
            let mut words = Vec::with_capacity(list.len());
            for w in list {
                let Some(w) = w.as_str() else { return InputModalities::Unknown };
                words.push(w);
            }
            return if words.iter().any(|w| w.eq_ignore_ascii_case("image")) {
                InputModalities::TextAndImages
            } else {
                InputModalities::Text
            };
        }
        if let Some(vision) = row.get("modalities").and_then(|m| m.get("vision")).and_then(Value::as_bool) {
            return if vision { InputModalities::TextAndImages } else { InputModalities::Text };
        }
        InputModalities::Unknown
    }

    /// A whole `/v1/models` body, for the row **this run** serves (`alias`).
    pub fn from_models_response(body: &Value, alias: &str) -> Self {
        Self::from_models_response_for(body, &[alias])
    }

    /// A whole `/v1/models` body, for the row of the target whose ids are `ids` (its alias and its `model_alias`).
    ///
    /// The row is found by **identity**, never by position: a list where the target's row is second, or the rows are in
    /// any other order, answers for the target's own row. Two answers are not answers:
    ///
    /// * no row carries one of the ids — the first row is not taken as ours, so nothing is claimed for a target that
    ///   is not in the list;
    /// * several rows claim the ids — ambiguous, so nothing is claimed either.
    ///
    /// Both are [`InputModalities::Unknown`], and unknown is never read as "on".
    pub fn from_models_response_for(body: &Value, ids: &[&str]) -> Self {
        let Some(data) = body.get("data").and_then(Value::as_array) else {
            return InputModalities::Unknown;
        };
        let wanted: Vec<String> = ids.iter().map(|id| id.trim().to_ascii_lowercase()).filter(|id| !id.is_empty()).collect();
        if wanted.is_empty() {
            return InputModalities::Unknown;
        }
        let mut found: Option<&Value> = None;
        for row in data {
            let Some(id) = row.get("id").and_then(Value::as_str) else { continue };
            if !wanted.iter().any(|w| w == &id.trim().to_ascii_lowercase()) {
                continue;
            }
            if found.is_some() {
                // two rows claim this target's identity: which one is the run's is not something this reader can say
                return InputModalities::Unknown;
            }
            found = Some(row);
        }
        found.map(Self::from_row).unwrap_or(InputModalities::Unknown)
    }
}

/// The two facts of one running model, kept apart: what Plinth asked the engine for, and what the engine says it
/// can read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RunVision {
    /// What the launch asked this run's engine for (a projector, a reader, a pack's own tower).
    pub requested: bool,
    /// What this run's engine says it can read.
    pub engine: InputModalities,
}

impl RunVision {
    /// Whether a message on this run may carry pictures. Plinth's own request is necessary; the engine saying
    /// `text` only is enough to refuse, because that is the engine's own answer about the run that is happening now.
    /// An engine that says nothing is not a refusal — most engines state no modalities at all — but it is not a proof
    /// either: nothing here ever calls a run's vision "on" on the strength of an unknown.
    pub fn accepts_images(&self) -> bool {
        self.requested && self.engine != InputModalities::Text
    }

    /// Whether the engine's own answer contradicts the request (asked for pictures, the engine says text only).
    pub fn contradicted(&self) -> bool {
        self.requested && self.engine == InputModalities::Text
    }
}

/// Reads `http://127.0.0.1:<port>/v1/models` now and answers what that engine says it can read. No cache: the answer
/// belongs to the engine that answered this call. A request that fails, times out or answers something that is not a
/// model list is unknown.
pub async fn read_input_modalities(http: &reqwest::Client, port: u16, alias: &str) -> InputModalities {
    let url = format!("http://127.0.0.1:{port}/v1/models");
    let Ok(r) = http.get(&url).timeout(Duration::from_secs(5)).send().await else {
        return InputModalities::Unknown;
    };
    let Ok(v) = r.json::<Value>().await else {
        return InputModalities::Unknown;
    };
    InputModalities::from_models_response(&v, alias)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(modalities: Value) -> Value {
        json!({ "id": "alias", "object": "model", "architecture": { "input_modalities": modalities } })
    }

    #[test]
    fn an_engine_that_names_image_takes_images_and_one_that_does_not_does_not() {
        assert_eq!(InputModalities::from_row(&row(json!(["text", "image"]))), InputModalities::TextAndImages);
        assert_eq!(InputModalities::from_row(&row(json!(["image"]))), InputModalities::TextAndImages);
        assert_eq!(InputModalities::from_row(&row(json!(["IMAGE", "text"]))), InputModalities::TextAndImages);
        assert_eq!(InputModalities::from_row(&row(json!(["text"]))), InputModalities::Text);
        assert_eq!(InputModalities::from_row(&row(json!(["text", "audio"]))), InputModalities::Text);
    }

    #[test]
    fn an_engine_that_states_nothing_is_unknown_and_never_text_only() {
        for body in [
            json!({ "id": "alias", "object": "model" }),
            json!({ "id": "alias", "architecture": {} }),
            json!({ "id": "alias", "architecture": { "input_modalities": [] } }),
            json!({ "id": "alias", "architecture": { "input_modalities": "text" } }),
            json!({ "id": "alias", "architecture": { "input_modalities": ["text", 7] } }),
            json!({ "id": "alias", "architecture": { "input_modalities": null } }),
        ] {
            assert_eq!(InputModalities::from_row(&body), InputModalities::Unknown, "{body}");
            assert_eq!(InputModalities::from_row(&body).images(), None, "{body}");
        }
        // a body that is not a model list at all
        assert_eq!(InputModalities::from_models_response(&json!({ "error": "no" }), "alias"), InputModalities::Unknown);
        assert_eq!(InputModalities::from_models_response(&json!([]), "alias"), InputModalities::Unknown);
    }

    /// The row of this run is the one its alias names — and only that one. A list where the alias is not present
    /// answers nothing, even when the list holds exactly one row: the first row is never taken as ours.
    #[test]
    fn the_row_of_this_run_is_the_one_its_alias_names() {
        let body = json!({ "object": "list", "data": [
            { "id": "other", "architecture": { "input_modalities": ["text", "image"] } },
            { "id": "ours", "architecture": { "input_modalities": ["text"] } }
        ]});
        assert_eq!(InputModalities::from_models_response(&body, "ours"), InputModalities::Text);
        assert_eq!(InputModalities::from_models_response(&body, "OURS"), InputModalities::Text);
        // a name that is in no row, however many rows there are: not an answer about this run
        assert_eq!(InputModalities::from_models_response(&body, "gone"), InputModalities::Unknown);
        let single = json!({ "data": [{ "id": "engine-name", "architecture": { "input_modalities": ["text", "image"] } }] });
        assert_eq!(InputModalities::from_models_response(&single, "alias"), InputModalities::Unknown, "the only row is not ours, so it is not our answer");
        // an empty list says nothing
        assert_eq!(InputModalities::from_models_response(&json!({ "data": [] }), "alias"), InputModalities::Unknown);
    }

    #[test]
    fn a_run_that_asks_for_pictures_and_gets_text_only_is_refused() {
        let asked = RunVision { requested: true, engine: InputModalities::Text };
        assert!(!asked.accepts_images() && asked.contradicted());
        // an engine that says nothing is not a refusal, and never a proof either
        let silent = RunVision { requested: true, engine: InputModalities::Unknown };
        assert!(silent.accepts_images() && !silent.contradicted());
        let yes = RunVision { requested: true, engine: InputModalities::TextAndImages };
        assert!(yes.accepts_images() && !yes.contradicted());
        // Plinth did not ask: the engine's answer cannot turn pictures on
        for engine in [InputModalities::Text, InputModalities::TextAndImages, InputModalities::Unknown] {
            assert!(!RunVision { requested: false, engine }.accepts_images(), "{engine:?}");
        }
    }

    /// A fake backend: a loopback listener that answers one `GET /v1/models` with the bytes given, and nothing else.
    /// No engine, no GPU, no model.
    fn fake_backend(body: &'static str) -> (u16, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else { return };
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let response = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        });
        (port, handle)
    }

    #[tokio::test]
    async fn a_fake_backend_answers_text_image_and_unknown() {
        let http = reqwest::Client::new();
        let cases: [(&'static str, InputModalities); 5] = [
            (r#"{"object":"list","data":[{"id":"alias","architecture":{"input_modalities":["text"]}}]}"#, InputModalities::Text),
            (r#"{"object":"list","data":[{"id":"alias","architecture":{"input_modalities":["text","image"]}}]}"#, InputModalities::TextAndImages),
            (r#"{"object":"list","data":[{"id":"alias","object":"model"}]}"#, InputModalities::Unknown),
            (r#"{"object":"list","data":[{"id":"alias","modalities":{"vision":true}}]}"#, InputModalities::TextAndImages),
            (r#"{"object":"list","data":[{"id":"alias","modalities":{"vision":false}}]}"#, InputModalities::Text),
        ];
        for (body, want) in cases {
            let (port, handle) = fake_backend(body);
            let got = read_input_modalities(&http, port, "alias").await;
            handle.join().unwrap();
            assert_eq!(got, want, "{body}");
        }
    }

    #[tokio::test]
    async fn an_engine_that_is_not_there_is_unknown_not_text_only() {
        // a port nothing listens on (the listener is bound and dropped, so the port is free)
        let port = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        assert_eq!(read_input_modalities(&reqwest::Client::new(), port, "alias").await, InputModalities::Unknown);
    }

    /// The target's own row, by identity: the row whose `id` is one of `ids` (case-insensitive, trimmed). Several rows
    /// matching is not an answer about this target, and neither is a list where no row is ours — the first row is never
    /// taken as ours. Both are unknown, and unknown is never "on".
    #[test]
    fn the_target_is_matched_by_identity_and_never_by_position() {
        let row = |id: &str, mods: serde_json::Value| json!({ "id": id, "architecture": { "input_modalities": mods } });
        // the target is the second row
        let second = json!({ "data": [row("other", json!(["text", "image"])), row("ours", json!(["text"]))] });
        assert_eq!(InputModalities::from_models_response_for(&second, &["ours"]), InputModalities::Text);
        // the same list the other way round
        let reversed = json!({ "data": [row("ours", json!(["text"])), row("other", json!(["text", "image"]))] });
        assert_eq!(InputModalities::from_models_response_for(&reversed, &["ours"]), InputModalities::Text);
        // no row is ours: the first row is not taken as ours
        let none = json!({ "data": [row("other", json!(["text", "image"])), row("another", json!(["text", "image"]))] });
        assert_eq!(InputModalities::from_models_response_for(&none, &["ours"]), InputModalities::Unknown);
        // one row only, and it is not ours: still not ours (the first row is never a fallback)
        let single = json!({ "data": [row("engine-name", json!(["text", "image"]))] });
        assert_eq!(InputModalities::from_models_response_for(&single, &["ours"]), InputModalities::Unknown);
        // two rows claim the same identity: ambiguous, so unknown — and never the first of them
        let ambiguous = json!({ "data": [row("ours", json!(["text", "image"])), row("OURS", json!(["text"]))] });
        assert_eq!(InputModalities::from_models_response_for(&ambiguous, &["ours"]), InputModalities::Unknown);
        // the id is matched the way the routing map matches it: trimmed and case-insensitive
        let spaced = json!({ "data": [row("  OURS ", json!(["text", "image"]))] });
        assert_eq!(InputModalities::from_models_response_for(&spaced, &["ours"]), InputModalities::TextAndImages);
        // any of the target's ids names its row, when exactly one row claims one of them
        let one_of_two = json!({ "data": [row("a", json!(["text"])), row("b", json!(["text", "image"]))] });
        assert_eq!(InputModalities::from_models_response_for(&one_of_two, &["b"]), InputModalities::TextAndImages);
        // two rows claiming two of the target's ids say two different things: ambiguous, so unknown
        assert_eq!(InputModalities::from_models_response_for(&one_of_two, &["a", "b"]), InputModalities::Unknown);
        // an unknown target never reads as "on"
        assert_ne!(InputModalities::from_models_response_for(&none, &["ours"]), InputModalities::TextAndImages);
        // and the one-alias form is the same rule
        assert_eq!(InputModalities::from_models_response(&ambiguous, "ours"), InputModalities::Unknown);
    }
}
