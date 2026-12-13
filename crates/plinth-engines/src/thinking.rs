//! Turning an engine's reasoning off from an API request (issue #104 item 3).
//!
//! The person's report: "不要思考直接回答 still shows thinking". The in-app chat has had a thinking switch from the
//! start (it sends `chat_template_kwargs.enable_thinking`), but an OpenAI- or Anthropic-compatible client had no way
//! to ask for the same thing: whatever it wrote was forwarded untouched, and a reasoning template kept thinking.
//!
//! This module is the one place that reads such a request and writes it in the field the running engine reads.
//!
//! # What a client can send
//!
//! | Request field | Asked for | Read by |
//! | --- | --- | --- |
//! | `chat_template_kwargs: {"enable_thinking": false}` | no reasoning | llama.cpp's chat template; the Strata family's control server |
//! | `reasoning_effort: "none"` (OpenAI's spelling; `minimal`/`low`/`medium`/`high`/`xhigh`/`max` mean "think") | no reasoning | the gateway maps it; the Strata family's control server |
//! | `thinking: {"type": "disabled"}` (Anthropic's Messages API; `"enabled"` and `"adaptive"` mean "think") | no reasoning | the gateway maps it |
//! | `enable_thinking: false` (top level, as vLLM clients send it) | no reasoning | the gateway maps it |
//!
//! The most specific field wins, in that order: a client that spells out `chat_template_kwargs` is never second-guessed
//! by a `reasoning_effort` next to it. Nothing in the request means the engine's own default stands, unless the person
//! set the API default in Settings ("API requests: no thinking unless asked", off by default), which [`apply`]'s
//! `default_off` carries for one request and which a start also carries into the engines that fix it at launch
//! (issue #194, see below).
//!
//! # What each engine reads
//!
//! * **llama.cpp**: `chat_template_kwargs` per request. Its server hands the object to the model's own Jinja chat
//!   template, and `enable_thinking` is the switch Qwen3/Qwen3.8, Gemma 3/4 and the templates derived from them read. A
//!   template without such a switch ignores the key, so the field is harmless there. Plinth's own chat already relies on
//!   this field (`crates/plinth-desktop/src/real/chat.rs`).
//! * **The Strata family** (Strata, PolyStrata): the control server reads both API fields per request —
//!   `chat_template_kwargs.enable_thinking` and `reasoning_effort` in `terminal/serve/frontend.py` (OpenAI chat
//!   completions; the `effort_kwargs`/`_answers_in_call_order` path), and its run config's level is only applied to a request
//!   that names neither field (`Service.with_shared` in `serve/server.py`). So a request can turn reasoning off *and* on.
//!   Plinth writes both fields, consistently: the template switch, and `reasoning_effort: "none"` beside it when reasoning is
//!   off (an engine's own reading of `"off"`/`"minimal"`/`"disabled"`). When reasoning is on, a loose effort that the engine
//!   maps to "off" is removed rather than left contradicting the template switch.
//!
//!   The run config's level is a **start's** answer, and it follows the same Settings switch (issue #194): while "API
//!   requests: no thinking unless asked" is on, the run config carries `reasoning_effort: "none"` (beside the plain
//!   `thinking: "off"` older controls read), so a client that names nothing gets no thinking even when it reaches the engine
//!   without a gateway; with the switch off the key is not written and the engine's own default stands. It used to be a
//!   hard-coded `"off"` no switch could change, dead on the PolyStrata control, which reads only `reasoning_effort`
//!   ([`crate::control::run_config_json`]).
//! * **Basalt**: this engine's server reads the same API fields per request as the Strata family, but Plinth's gateway still writes
//!   nothing into a Basalt body ([`ThinkingRoute::LaunchOnly`]): what a request that names no level gets is the start's model entry
//!   `reasoning-effort` (`serve/config.py`, `serve/service.py`; [`crate::basalt`]), written while the Settings switch is on. So the
//!   switch works for Basalt without a field any pack's dialect might read differently, and a request that names its own effort or
//!   thinking switch still wins (`Service.thinking_kwargs` applies the entry's level only when the request named none).

use serde_json::{Map, Value};

use crate::types::EngineId;

/// What a request asked about the engine's reasoning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingAsk {
    /// No reasoning before the answer.
    Off,
    /// Reasoning asked for (in the API's own words, never Plinth's invention).
    On,
}

/// How an engine can be told about reasoning for one request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingRoute {
    /// The server reads the switch per request: it hands `chat_template_kwargs` to the model's own chat template
    /// (llama.cpp) or maps it itself (the Strata family's control server).
    ChatTemplate,
    /// The engine's server has no per-request switch Plinth's gateway writes to: the launch decides. Basalt reads the API fields per
    /// request, but Plinth sets the level a request that names none gets at launch (the model entry's `reasoning-effort`, from the
    /// same Settings switch, issue #194), and writes nothing into a body.
    LaunchOnly,
}

/// What [`apply`] did with the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// `chat_template_kwargs.enable_thinking` was written (`false` for no reasoning).
    ChatTemplate { enable_thinking: bool },
    /// The request asked, but this engine decides reasoning at launch: the body was sent as the client wrote it.
    LaunchOnly,
}

/// The key a chat template reads for the switch (Qwen3/Qwen3.8 and the templates derived from it).
pub const TEMPLATE_KEY: &str = "enable_thinking";

/// Whether this engine's server also reads OpenAI's `reasoning_effort` per request. The Strata family's control server
/// does (`effort_kwargs` on the chat completions path), so a request that writes only the template switch can leave a
/// contradicting `reasoning_effort` next to it — which the server would apply first.
fn reads_effort(engine: Option<EngineId>) -> bool {
    matches!(engine, Some(EngineId::Strata | EngineId::Polystrata))
}

/// Where the reasoning switch of `engine` lives.
pub fn route_of(engine: Option<EngineId>) -> ThinkingRoute {
    match engine {
        // A gateway attached to a port whose engine it does not know (`plinth gateway --backend-port`) is talking to an
        // OpenAI-compatible server: the template field is the common denominator, and a template that does not read it
        // ignores it.
        None | Some(EngineId::LlamaCpp) => ThinkingRoute::ChatTemplate,
        // The Strata family's control server reads `chat_template_kwargs`/`reasoning_effort` per request, and applies
        // its run config's level only when the request names neither (serve/server.py: `with_shared`).
        Some(EngineId::Strata) | Some(EngineId::Polystrata) => ThinkingRoute::ChatTemplate,
        // NInfer's serve is OpenAI-compatible: the template field is what it reads.
        Some(EngineId::Ninfer) => ThinkingRoute::ChatTemplate,
        // A Basalt pack fixes reasoning at launch: nothing in the body can change it.
        Some(EngineId::Basalt) => ThinkingRoute::LaunchOnly,
    }
}

/// What the client asked, from the API's own fields; `None` when it said nothing about reasoning.
pub fn ask(body: &Value) -> Option<ThinkingAsk> {
    // the chat template's own switch: what Plinth's chat sends, and what llama.cpp hands to the template
    if let Some(on) = body.pointer("/chat_template_kwargs").and_then(|k| k.get(TEMPLATE_KEY)).and_then(Value::as_bool) {
        return Some(if on { ThinkingAsk::On } else { ThinkingAsk::Off });
    }
    // Anthropic's `thinking` object (`disabled`/`enabled`, and `adaptive`: the model decides, which is thinking on),
    // the same shape some OpenAI-compatible clients send
    match body.pointer("/thinking/type").and_then(Value::as_str) {
        Some("disabled") => return Some(ThinkingAsk::Off),
        Some("enabled" | "adaptive") => return Some(ThinkingAsk::On),
        _ => {}
    }
    // the top-level switch a vLLM client writes
    if let Some(on) = body.get(TEMPLATE_KEY).and_then(Value::as_bool) {
        return Some(if on { ThinkingAsk::On } else { ThinkingAsk::Off });
    }
    // OpenAI's spelling: "none" is "no reasoning"; the levels (including the deepest, `xhigh`/`max`) ask for some
    match body.get("reasoning_effort").and_then(Value::as_str) {
        Some("none") => Some(ThinkingAsk::Off),
        Some("minimal" | "low" | "medium" | "high" | "xhigh" | "max") => Some(ThinkingAsk::On),
        _ => None,
    }
}

/// The `reasoning_effort` words the Strata family's control server maps to "no thinking" (`EFFORT`/`effort_kwargs`: a
/// missing level means `enable_thinking: false`). Kept in step with `ask()`'s own words.
fn is_off_effort(word: &str) -> bool {
    matches!(word.to_ascii_lowercase().as_str(), "none" | "off" | "minimal" | "disabled" | "false")
}

/// Writes the ask into `body` in the field `engine` reads, merging with a `chat_template_kwargs` the client already
/// wrote (its other keys are kept). Returns what was written, or `None` when the body is not a JSON object.
pub fn set(body: &mut Value, ask: ThinkingAsk, engine: Option<EngineId>) -> Option<Applied> {
    if route_of(engine) == ThinkingRoute::LaunchOnly {
        return Some(Applied::LaunchOnly);
    }
    let obj = body.as_object_mut()?;
    let enable_thinking = ask == ThinkingAsk::On;
    {
        let kwargs = obj.entry("chat_template_kwargs").or_insert_with(|| Value::Object(Map::new()));
        if !kwargs.is_object() {
            *kwargs = Value::Object(Map::new());
        }
        kwargs.as_object_mut()?.insert(TEMPLATE_KEY.to_string(), Value::Bool(enable_thinking));
    }
    if reads_effort(engine) {
        // The Strata family reads this field too, and in that order of application the loose one wins. Write the
        // second field so the two agree: "none" beside `enable_thinking: false`, and no "none" left beside
        // `enable_thinking: true` (the template's own default, which thinks, then stands).
        match ask {
            ThinkingAsk::Off => {
                obj.insert("reasoning_effort".into(), Value::String("none".into()));
            }
            ThinkingAsk::On => {
                if obj.get("reasoning_effort").and_then(Value::as_str).is_some_and(is_off_effort) {
                    obj.remove("reasoning_effort");
                }
            }
        }
    }
    Some(Applied::ChatTemplate { enable_thinking })
}

/// The whole mapping for one request: what it asked (else the person's API default, `default_off`), written into the
/// body the engine receives. `None` when nothing was asked and nothing had to be written — the template's own default
/// stands, exactly as before this module existed.
pub fn apply(body: &mut Value, engine: Option<EngineId>, default_off: bool) -> Option<Applied> {
    let ask = ask(body).or(default_off.then_some(ThinkingAsk::Off))?;
    set(body, ask, engine)
}

/// The same for a translated Anthropic request: the ask is read from `request` (the Anthropic body, whose `thinking`
/// object the translation drops) and written into `chat`, the chat-completions body the gateway builds for the engine.
pub fn apply_translated(request: &Value, chat: &mut Value, engine: Option<EngineId>, default_off: bool) -> Option<Applied> {
    let ask = ask(request).or(default_off.then_some(ThinkingAsk::Off))?;
    set(chat, ask, engine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An OpenAI chat request with one extra field, as an outside client writes it.
    fn chat(extra: Value) -> Value {
        let mut body = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]});
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        body
    }

    #[test]
    fn openai_clients_can_ask_for_no_thinking() {
        assert_eq!(ask(&chat(json!({"reasoning_effort": "none"}))), Some(ThinkingAsk::Off));
        for on in ["minimal", "low", "medium", "high", "xhigh", "max"] {
            assert_eq!(ask(&chat(json!({"reasoning_effort": on}))), Some(ThinkingAsk::On), "{on}");
        }
        assert_eq!(ask(&chat(json!({"chat_template_kwargs": {"enable_thinking": false}}))), Some(ThinkingAsk::Off));
        assert_eq!(ask(&chat(json!({"chat_template_kwargs": {"enable_thinking": true}}))), Some(ThinkingAsk::On));
        assert_eq!(ask(&chat(json!({"enable_thinking": false}))), Some(ThinkingAsk::Off));
        assert_eq!(ask(&chat(json!({"thinking": {"type": "disabled"}}))), Some(ThinkingAsk::Off));
        assert_eq!(ask(&chat(json!({"thinking": {"type": "enabled"}}))), Some(ThinkingAsk::On));
        // nothing about reasoning: the template's own default stands
        assert_eq!(ask(&chat(json!({}))), None);
        assert_eq!(ask(&chat(json!({"temperature": 0.2, "reasoning_effort": "mediumish"}))), None);
    }

    #[test]
    fn anthropic_clients_can_ask_for_no_thinking() {
        // Anthropic's Messages API: a `thinking` object, and no chat template anywhere
        let body = json!({"model": "claude", "max_tokens": 32, "thinking": {"type": "disabled", "budget_tokens": 0},
            "messages": [{"role": "user", "content": "hi"}]});
        assert_eq!(ask(&body), Some(ThinkingAsk::Off));
        assert_eq!(ask(&json!({"thinking": {"type": "enabled", "budget_tokens": 1024}})), Some(ThinkingAsk::On));
        // `adaptive` is Anthropic's "the model decides", which is not a request for none
        assert_eq!(ask(&json!({"thinking": {"type": "adaptive"}})), Some(ThinkingAsk::On));
        assert_eq!(ask(&json!({"thinking": {"type": "disabled"}})), Some(ThinkingAsk::Off));
        assert_eq!(ask(&json!({"max_tokens": 32})), None);
    }

    #[test]
    fn the_specific_field_wins_over_the_loose_one() {
        // a client that spelled out the template switch is not second-guessed by a reasoning_effort next to it
        let body = chat(json!({"chat_template_kwargs": {"enable_thinking": true}, "reasoning_effort": "none"}));
        assert_eq!(ask(&body), Some(ThinkingAsk::On));
        let body = chat(json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"}));
        assert_eq!(ask(&body), Some(ThinkingAsk::On));
        // the template switch is more specific than the top-level one too
        let body = chat(json!({"chat_template_kwargs": {"enable_thinking": false}, "enable_thinking": true}));
        assert_eq!(ask(&body), Some(ThinkingAsk::Off));
    }

    #[test]
    fn llama_cpp_is_told_through_its_chat_template_and_the_clients_other_kwargs_survive() {
        let mut body = chat(json!({"chat_template_kwargs": {"foo": "bar"}, "reasoning_effort": "none"}));
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), false), Some(Applied::ChatTemplate { enable_thinking: false }));
        assert_eq!(body["chat_template_kwargs"], json!({"foo": "bar", "enable_thinking": false}), "the client's own keys stay: {body}");
        // asked for thinking: the field is written as true, never left out
        let mut body = chat(json!({"reasoning_effort": "medium"}));
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), false), Some(Applied::ChatTemplate { enable_thinking: true }));
        assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}));
        // a body with a chat_template_kwargs that is not an object is replaced, not mangled
        let mut body = chat(json!({"chat_template_kwargs": "nonsense"}));
        assert!(apply(&mut body, Some(EngineId::LlamaCpp), true).is_some());
        assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}));
    }

    #[test]
    fn nothing_asked_and_no_default_leaves_the_body_byte_for_byte() {
        let original = chat(json!({"temperature": 0.7}));
        let mut body = original.clone();
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), false), None);
        assert_eq!(body, original, "the gateway must not rewrite what it was not asked to change");
        // the person's API default (off by default in Settings) is what makes an unasked request silent
        let mut body = original.clone();
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), true), Some(Applied::ChatTemplate { enable_thinking: false }));
        assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}));
        // a request that asks for thinking wins over the person's default
        let mut body = chat(json!({"reasoning_effort": "high"}));
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), true), Some(Applied::ChatTemplate { enable_thinking: true }));
        // the deepest levels, and Anthropic's adaptive mode, are thinking too — never turned off by the default
        for ask in [json!({"reasoning_effort": "xhigh"}), json!({"reasoning_effort": "max"}), json!({"thinking": {"type": "adaptive"}})] {
            let mut body = chat(ask.clone());
            assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), true), Some(Applied::ChatTemplate { enable_thinking: true }), "{ask}");
            assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}), "{ask}");
        }
    }

    #[test]
    fn the_strata_family_is_told_per_request_and_its_two_fields_agree() {
        for engine in [EngineId::Strata, EngineId::Polystrata] {
            assert_eq!(route_of(Some(engine)), ThinkingRoute::ChatTemplate, "{engine:?}");
            // off: both fields the control server reads say so
            let mut body = chat(json!({"temperature": 0.2}));
            assert_eq!(apply(&mut body, Some(engine), true), Some(Applied::ChatTemplate { enable_thinking: false }));
            assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}), "{engine:?}");
            assert_eq!(body["reasoning_effort"], json!("none"), "{engine:?}");
            assert_eq!(body["temperature"], json!(0.2), "the client's own fields stay");
            // on through the template switch: a loose effort the engine maps to "off" would win over it, so it goes
            let mut body = chat(json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"}));
            assert_eq!(apply(&mut body, Some(engine), false), Some(Applied::ChatTemplate { enable_thinking: true }));
            assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}), "{engine:?}");
            assert!(body.get("reasoning_effort").is_none(), "{engine:?}: {body}");
            // an effort that chose thinking is left where the client wrote it, and wins over the person's default
            let mut body = chat(json!({"reasoning_effort": "xhigh"}));
            assert_eq!(apply(&mut body, Some(engine), true), Some(Applied::ChatTemplate { enable_thinking: true }));
            assert_eq!(body["reasoning_effort"], json!("xhigh"), "{engine:?}");
            assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}), "{engine:?}");
            // the client's other template kwargs survive
            let mut body = chat(json!({"chat_template_kwargs": {"preserve_thinking": false}, "reasoning_effort": "high"}));
            assert!(apply(&mut body, Some(engine), false).is_some());
            assert_eq!(body["chat_template_kwargs"], json!({"preserve_thinking": false, "enable_thinking": true}), "{engine:?}");
        }
        // a gateway that was not told the engine of its port treats it as an OpenAI-compatible server
        assert_eq!(route_of(None), ThinkingRoute::ChatTemplate);
    }

    #[test]
    fn basalt_decides_at_launch_and_says_so() {
        assert_eq!(route_of(Some(EngineId::Basalt)), ThinkingRoute::LaunchOnly);
        // the body goes to the engine untouched: no field this server does not know
        let mut body = chat(json!({"reasoning_effort": "none"}));
        let original = body.clone();
        assert_eq!(apply(&mut body, Some(EngineId::Basalt), false), Some(Applied::LaunchOnly));
        assert_eq!(body, original);
        assert_eq!(apply(&mut body, Some(EngineId::Basalt), true), Some(Applied::LaunchOnly), "the person's default does not invent a field either");
        assert_eq!(body, original);
    }

    #[test]
    fn a_translated_anthropic_request_carries_the_ask_into_the_chat_body() {
        let request = json!({"model": "m", "max_tokens": 16, "thinking": {"type": "disabled"},
            "messages": [{"role": "user", "content": "hi"}]});
        let mut chat = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}], "max_tokens": 16});
        assert_eq!(apply_translated(&request, &mut chat, Some(EngineId::LlamaCpp), false), Some(Applied::ChatTemplate { enable_thinking: false }));
        assert_eq!(chat["chat_template_kwargs"], json!({"enable_thinking": false}));
        // the translated body never carries Anthropic's own field: the engine would not know it
        assert!(chat.get("thinking").is_none(), "{chat}");
    }

    #[test]
    fn a_body_that_is_not_an_object_is_refused_quietly() {
        let mut body = json!(["not", "an", "object"]);
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), true), None);
    }
}
