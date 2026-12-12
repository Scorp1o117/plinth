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
//! has since stopped can never be used for the one that replaced it.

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

    /// One model row of `/v1/models`. Only `architecture.input_modalities` is read: a list of words the engine itself
    /// named. Anything else — the key missing, not a list, an empty list, a list holding something that is not a
    /// word — states nothing, and nothing is inferred from it.
    pub fn from_row(row: &Value) -> Self {
        let Some(list) = row.get("architecture").and_then(|a| a.get("input_modalities")).and_then(Value::as_array) else {
            return InputModalities::Unknown;
        };
        if list.is_empty() {
            return InputModalities::Unknown;
        }
        let mut words = Vec::with_capacity(list.len());
        for w in list {
            let Some(w) = w.as_str() else { return InputModalities::Unknown };
            words.push(w);
        }
        if words.iter().any(|w| w.eq_ignore_ascii_case("image")) {
            InputModalities::TextAndImages
        } else {
            InputModalities::Text
        }
    }

    /// A whole `/v1/models` body, for the row this run serves (`alias`): the row whose `id` is the alias, or the only
    /// row when the list holds exactly one. A list with several rows and none of them ours is not an answer about
    /// this run, so it stays unknown.
    pub fn from_models_response(body: &Value, alias: &str) -> Self {
        let Some(data) = body.get("data").and_then(Value::as_array) else {
            return InputModalities::Unknown;
        };
        if let Some(row) = data.iter().find(|r| r.get("id").and_then(Value::as_str).is_some_and(|id| id.eq_ignore_ascii_case(alias))) {
            return Self::from_row(row);
        }
        if data.len() == 1 {
            return Self::from_row(&data[0]);
        }
        InputModalities::Unknown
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

    #[test]
    fn the_row_of_this_run_is_the_one_its_alias_names() {
        let body = json!({ "object": "list", "data": [
            { "id": "other", "architecture": { "input_modalities": ["text", "image"] } },
            { "id": "ours", "architecture": { "input_modalities": ["text"] } }
        ]});
        assert_eq!(InputModalities::from_models_response(&body, "ours"), InputModalities::Text);
        assert_eq!(InputModalities::from_models_response(&body, "OURS"), InputModalities::Text);
        // a name that is in no row, with several rows to choose from: not an answer about this run
        assert_eq!(InputModalities::from_models_response(&body, "gone"), InputModalities::Unknown);
        // one row only is that run's own answer even when it does not carry the alias
        let single = json!({ "data": [{ "id": "engine-name", "architecture": { "input_modalities": ["text", "image"] } }] });
        assert_eq!(InputModalities::from_models_response(&single, "alias"), InputModalities::TextAndImages);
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
        let cases: [(&'static str, InputModalities); 3] = [
            (r#"{"object":"list","data":[{"id":"alias","architecture":{"input_modalities":["text"]}}]}"#, InputModalities::Text),
            (r#"{"object":"list","data":[{"id":"alias","architecture":{"input_modalities":["text","image"]}}]}"#, InputModalities::TextAndImages),
            (r#"{"object":"list","data":[{"id":"alias","object":"model"}]}"#, InputModalities::Unknown),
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
}
