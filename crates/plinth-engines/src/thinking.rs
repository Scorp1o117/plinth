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
//! | `chat_template_kwargs: {"enable_thinking": false}` | no reasoning | llama.cpp's chat template; the Strata family's control server; Basalt |
//! | `reasoning_effort: "none"` (OpenAI's spelling; `minimal`/`low`/`medium`/`high`/`xhigh`/`max` mean "think") | no reasoning | the gateway maps it; llama.cpp, the Strata family and Basalt read it too |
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
//!   this field (`crates/plinth-desktop/src/real/chat.rs`). Its server also reads `reasoning_effort`: `none`/`off`
//!   disables reasoning there, and it applies that field **after** `chat_template_kwargs` (`tools/server/server-common.cpp`).
//!   So a disabling word next to an explicit ask for thinking is removed for llama.cpp too. No other `reasoning_effort`
//!   value is rewritten: a level, a client's own conflicting field, or a word the gateway does not know (`"auto"`) is
//!   sent as the client wrote it, so the person's API default never replaces an explicit effort.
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
//! * **Basalt** (the pinned v0.7.1 release; `serve/frontend.py::openai_to_messages` and
//!   `serve/service.py::Service.thinking_kwargs`, [`crate::basalt`]): the start's model entry `reasoning-effort`
//!   (`none` while the Settings switch is on, absent while it is off) is what a request gets when it names neither an
//!   effort nor a thinking switch. The engine's frontend reads an explicit `reasoning_effort` (or
//!   `chat_template_kwargs.reasoning_effort`) and passes it to `thinking_kwargs` ahead of the launch level, so a client
//!   that names its own effort wins and its word is never rewritten by the gateway. The frontend reads
//!   `chat_template_kwargs.enable_thinking` only as an off switch: `false` disables reasoning
//!   (`chat_template_kwargs.thinking: false` is the same off switch), while `enable_thinking: true` is not carried
//!   into template kwargs and does not override the launch level. Basalt v0.7.1 has no neutral per-request
//!   "think on" switch: the only request fields that enable reasoning there are an explicit effort level or a
//!   reasoning budget. The gateway therefore carries an explicit **off**
//!   ask spelled outside that field (`thinking: {"type": "disabled"}`, top-level `enable_thinking: false`, or an
//!   Anthropic request translated into chat completions) into `chat_template_kwargs.enable_thinking: false`, which the
//!   engine reads; it leaves an ask for thinking in such a spelling untouched ([`Applied::LaunchOnly`]) rather than
//!   inventing an effort level or writing an `enable_thinking: true` the engine ignores. So on Basalt v0.7.1 a request
//!   that asks for thinking without naming an effort (for example `thinking: {"type": "enabled"}` with no
//!   `reasoning_effort`) still gets the launch level when the Settings switch is on; naming an effort level is the
//!   engine's own way to ask for reasoning. On its native `/v1/messages` route Basalt's own Anthropic parser reads the
//!   `thinking` object (`disabled`, or `budget_tokens` for a level); the translated route drops that object, so only
//!   the off ask can be carried there. The gateway never rewrites a client-written `reasoning_effort` or
//!   `chat_template_kwargs`; conflicts among the client's own fields stay the engine's call (`openai_to_messages` lets
//!   an off field win over an on field, and `Service.thinking_kwargs` applies the launch level only when neither
//!   `reasoning_effort` nor `enable_thinking` is in the request kwargs).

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
    /// The engine decides reasoning at launch unless the request names a field its server reads: Basalt v0.7.1
    /// reads a client `reasoning_effort` and an off `chat_template_kwargs.enable_thinking` per request, while Plinth
    /// sets the level a request that names none gets at launch (the model entry's `reasoning-effort`, from the same
    /// Settings switch, issue #194). The gateway leaves an unasked body untouched and carries only an explicit off ask
    /// from a spelling Basalt does not read into `chat_template_kwargs.enable_thinking: false`. An ask for thinking
    /// with no effort level stays as the client wrote it: v0.7.1 has no neutral per-request on switch, so the launch
    /// level stands rather than the gateway inventing a strength.
    LaunchOnly,
}

/// What [`apply`] did with the body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// `chat_template_kwargs.enable_thinking` was written (`false` for no reasoning).
    ChatTemplate { enable_thinking: bool },
    /// The engine decides reasoning at launch and the body was sent as the client wrote it: an unasked request (while
    /// the person's default is on or off, as the launch level decides), an explicit ask already in a field the engine
    /// reads (`reasoning_effort` or `chat_template_kwargs` on Basalt), or an ask for thinking Basalt v0.7.1 cannot
    /// express without an effort level.
    LaunchOnly,
}

/// The key a chat template reads for the switch (Qwen3/Qwen3.8 and the templates derived from it).
pub const TEMPLATE_KEY: &str = "enable_thinking";

/// Which request field the winning ask was read from, in the order [`ask`] uses (most specific first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AskField {
    /// `chat_template_kwargs.enable_thinking`
    Template,
    /// Anthropic's `thinking` object (`disabled`/`enabled`/`adaptive`), also sent by some OpenAI-compatible clients.
    Thinking,
    /// Top-level `enable_thinking`, as vLLM clients send it.
    TopLevel,
    /// OpenAI's `reasoning_effort`.
    Effort,
}

/// Where the reasoning switch of `engine` lives.
pub fn route_of(engine: Option<EngineId>) -> ThinkingRoute {
    match engine {
        // A gateway attached to a port whose engine it does not know (`plinth gateway --backend-port`) is talking to an
        // OpenAI-compatible server: the template field is the common denominator, and a template that does not read it
        // ignores it. Its own precedence is unknown (it may be Basalt), so this path writes only that switch and never
        // removes a client-written `reasoning_effort`: an off word there would be the client's off switch on Basalt.
        None | Some(EngineId::LlamaCpp) | Some(EngineId::Ninfer) => ThinkingRoute::ChatTemplate,
        // The Strata family's control server reads `chat_template_kwargs`/`reasoning_effort` per request, and applies
        // its run config's level only when the request names neither (serve/server.py: `with_shared`).
        Some(EngineId::Strata) | Some(EngineId::Polystrata) | Some(EngineId::Kvmem) => ThinkingRoute::ChatTemplate,
        // Basalt sets the level for a request that names none at launch; a client's own reasoning_effort wins per
        // request, and only an explicit off ask spelled somewhere else is carried into the template switch Basalt
        // reads (v0.7.1 ignores `enable_thinking: true`, so think-on asks are left untouched).
        Some(EngineId::Basalt) => ThinkingRoute::LaunchOnly,
    }
}

/// What the client asked and which field it won from; `None` when it said nothing about reasoning.
fn ask_with_field(body: &Value) -> Option<(ThinkingAsk, AskField)> {
    // the chat template's own switch: what Plinth's chat sends, and what llama.cpp hands to the template
    if let Some(on) = body.pointer("/chat_template_kwargs").and_then(|k| k.get(TEMPLATE_KEY)).and_then(Value::as_bool) {
        return Some((if on { ThinkingAsk::On } else { ThinkingAsk::Off }, AskField::Template));
    }
    // Anthropic's `thinking` object (`disabled`/`enabled`, and `adaptive`: the model decides, which is thinking on),
    // the same shape some OpenAI-compatible clients send
    match body.pointer("/thinking/type").and_then(Value::as_str) {
        Some("disabled") => return Some((ThinkingAsk::Off, AskField::Thinking)),
        Some("enabled" | "adaptive") => return Some((ThinkingAsk::On, AskField::Thinking)),
        _ => {}
    }
    // the top-level switch a vLLM client writes
    if let Some(on) = body.get(TEMPLATE_KEY).and_then(Value::as_bool) {
        return Some((if on { ThinkingAsk::On } else { ThinkingAsk::Off }, AskField::TopLevel));
    }
    // OpenAI's spelling: "none" is "no reasoning"; the levels (including the deepest, `xhigh`/`max`) ask for some
    match body.get("reasoning_effort").and_then(Value::as_str) {
        Some("none") => Some((ThinkingAsk::Off, AskField::Effort)),
        Some("minimal" | "low" | "medium" | "high" | "xhigh" | "max") => Some((ThinkingAsk::On, AskField::Effort)),
        _ => None,
    }
}

/// What the client asked, from the API's own fields; `None` when it said nothing about reasoning.
pub fn ask(body: &Value) -> Option<ThinkingAsk> {
    ask_with_field(body).map(|(ask, _)| ask)
}

/// The `reasoning_effort` words the Strata family's control server maps to "no thinking" (`EFFORT`/`effort_kwargs`: a
/// missing level means `enable_thinking: false`). Kept in step with `ask()`'s own words.
fn is_off_effort(word: &str) -> bool {
    matches!(word.to_ascii_lowercase().as_str(), "none" | "off" | "minimal" | "disabled" | "false")
}

/// `reasoning_effort` words that disable reasoning on servers that read the field themselves: llama.cpp's server
/// (`tools/server/server-common.cpp`) sets `enable_thinking = false` for `none`/`off` **after** reading
/// `chat_template_kwargs`, and `disabled`/`false` say the same thing in words some clients send. `minimal` is not here:
/// it is a level, not an off switch, so an explicit `reasoning_effort: "minimal"` keeps its word.
fn disables_reasoning(word: &str) -> bool {
    matches!(word.to_ascii_lowercase().as_str(), "none" | "off" | "disabled" | "false")
}

/// Writes the ask into `chat_template_kwargs.enable_thinking`, merging with other template kwargs the client wrote.
/// For the Strata family the two fields it reads are kept in agreement; for a known llama.cpp only a disabling
/// `reasoning_effort` word beside an explicit ask for thinking is removed — the server applies it after the template
/// switch and `none`/`off` disables thinking outright. Every other `reasoning_effort` value is left exactly as the
/// client wrote it: a level, a conflicting off field beside a client's own template switch, or a word the gateway does
/// not know (`"auto"`), so a default the gateway applies never rewrites a person's explicit value. An unknown attached
/// backend (`None`, `plinth gateway --backend-port`) also keeps its client-written `reasoning_effort`: its precedence
/// is unknown and it may be Basalt, which lets an off field win over an on field. Basalt reads the request fields
/// itself, so nothing here touches its `reasoning_effort` at all; its caller only writes the template switch for an
/// explicit off ask. Returns `enable_thinking`.
fn write_ask(obj: &mut Map<String, Value>, ask: ThinkingAsk, engine: Option<EngineId>) -> bool {
    let enable_thinking = ask == ThinkingAsk::On;
    {
        let kwargs = obj.entry("chat_template_kwargs").or_insert_with(|| Value::Object(Map::new()));
        if !kwargs.is_object() {
            *kwargs = Value::Object(Map::new());
        }
        if let Some(kwargs) = kwargs.as_object_mut() {
            kwargs.insert(TEMPLATE_KEY.to_string(), Value::Bool(enable_thinking));
        }
    }
    match engine {
        // An unknown attached backend only gets the template switch above; never rewrite its client's fields.
        None => {}
        // Basalt's serve reads chat_template_kwargs.enable_thinking only as an off switch (v0.7.1
        // serve/frontend.py::openai_to_messages); `apply` reaches this arm for an explicit off ask only.
        Some(EngineId::Basalt) => {}
        Some(EngineId::Strata | EngineId::Polystrata | EngineId::Kvmem) => {
            // These control servers read `reasoning_effort` too; write "none" beside `enable_thinking: false`, and
            // remove a loose off word beside `enable_thinking: true`, so the two fields say one thing.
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
        Some(EngineId::LlamaCpp) | Some(EngineId::Ninfer) => {
            // llama.cpp's server reads reasoning_effort after chat_template_kwargs, and `none`/`off` there sets
            // thinking off whatever the template switch said. Remove only such a disabling word beside an explicit
            // ask for thinking; another level stays, and an ask for off never rewrites the client's effort word.
            if ask == ThinkingAsk::On && obj.get("reasoning_effort").and_then(Value::as_str).is_some_and(disables_reasoning) {
                obj.remove("reasoning_effort");
            }
        }
    }
    enable_thinking
}

/// Writes the ask into `body` in the field `engine` reads, merging with a `chat_template_kwargs` the client already
/// wrote (its other keys are kept). Returns what was written, or `None` when the body is not a JSON object.
pub fn set(body: &mut Value, ask: ThinkingAsk, engine: Option<EngineId>) -> Option<Applied> {
    if route_of(engine) == ThinkingRoute::LaunchOnly {
        return Some(Applied::LaunchOnly);
    }
    let obj = body.as_object_mut()?;
    let enable_thinking = write_ask(obj, ask, engine);
    Some(Applied::ChatTemplate { enable_thinking })
}

/// The whole mapping for one request: what it asked (else the person's API default, `default_off`), written into the
/// body the engine receives. `None` when nothing was asked and nothing had to be written — the template's own default
/// stands, exactly as before this module existed.
pub fn apply(body: &mut Value, engine: Option<EngineId>, default_off: bool) -> Option<Applied> {
    let launch_only = route_of(engine) == ThinkingRoute::LaunchOnly;
    match (ask_with_field(body), launch_only) {
        (Some((ask, field)), true) => match field {
            // Basalt's serve reads reasoning_effort and chat_template_kwargs.enable_thinking per request itself; a
            // field the client wrote is sent byte for byte (its frontend lets an off field win).
            AskField::Effort | AskField::Template => Some(Applied::LaunchOnly),
            // These off spellings are not fields Basalt's serve reads: carry the off ask in the template switch it
            // reads per request, without touching anything the client wrote itself.
            AskField::Thinking | AskField::TopLevel if ask == ThinkingAsk::Off => {
                let obj = body.as_object_mut()?;
                let enable_thinking = write_ask(obj, ask, engine);
                Some(Applied::ChatTemplate { enable_thinking })
            }
            // Basalt v0.7.1 ignores chat_template_kwargs.enable_thinking: true and has no neutral on switch; only
            // an explicit effort level (or a reasoning budget) enables reasoning per request there. Leave the body as
            // written instead of inventing a strength the client never asked for.
            AskField::Thinking | AskField::TopLevel => Some(Applied::LaunchOnly),
        },
        (Some((ask, _)), false) => {
            let obj = body.as_object_mut()?;
            let enable_thinking = write_ask(obj, ask, engine);
            Some(Applied::ChatTemplate { enable_thinking })
        }
        (None, true) => default_off.then_some(Applied::LaunchOnly),
        (None, false) => {
            let ask = default_off.then_some(ThinkingAsk::Off)?;
            let obj = body.as_object_mut()?;
            let enable_thinking = write_ask(obj, ask, engine);
            Some(Applied::ChatTemplate { enable_thinking })
        }
    }
}

/// The same for a translated Anthropic request: the ask is read from `request` (the Anthropic body, whose `thinking`
/// object the translation drops) and written into `chat`, the chat-completions body the gateway builds for the engine.
/// The translation drops the other spellings of the ask too (top-level `enable_thinking`, `chat_template_kwargs`,
/// `reasoning_effort`), so an explicit ask is written into the chat body. For Basalt v0.7.1 only an explicit off ask
/// can be carried (`chat_template_kwargs.enable_thinking: false`); an ask for thinking is left unmatched rather than
/// given an invented effort level, because its serve ignores `enable_thinking: true` and uses the launch level when
/// the request names no effort. No client-written field exists in the translated body yet, so no client value is
/// rewritten.
pub fn apply_translated(request: &Value, chat: &mut Value, engine: Option<EngineId>, default_off: bool) -> Option<Applied> {
    match ask_with_field(request) {
        Some((ThinkingAsk::On, _)) if route_of(engine) == ThinkingRoute::LaunchOnly => Some(Applied::LaunchOnly),
        Some((ask, _)) => {
            let obj = chat.as_object_mut()?;
            let enable_thinking = write_ask(obj, ask, engine);
            Some(Applied::ChatTemplate { enable_thinking })
        }
        None if route_of(engine) == ThinkingRoute::LaunchOnly => default_off.then_some(Applied::LaunchOnly),
        None => {
            let ask = default_off.then_some(ThinkingAsk::Off)?;
            let obj = chat.as_object_mut()?;
            let enable_thinking = write_ask(obj, ask, engine);
            Some(Applied::ChatTemplate { enable_thinking })
        }
    }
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
    fn an_explicit_ask_for_thinking_is_not_turned_off_by_a_loose_reasoning_effort() {
        // llama.cpp's server parses chat_template_kwargs first and then reasoning_effort, where `none`/`off`
        // disables reasoning regardless (server-common.cpp). Remove only such a disabling word beside an explicit
        // ask for thinking; never rewrite any other effort the client wrote.
        for loose in ["none", "off", "disabled", "false"] {
            for extra in [
                json!({"chat_template_kwargs": {"enable_thinking": true}, "reasoning_effort": loose}),
                json!({"thinking": {"type": "enabled"}, "reasoning_effort": loose}),
                json!({"enable_thinking": true, "reasoning_effort": loose}),
            ] {
                let mut body = chat(extra.clone());
                assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), true), Some(Applied::ChatTemplate { enable_thinking: true }), "{extra}");
                assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}), "{extra}");
                assert!(body.get("reasoning_effort").is_none(), "the conflicting disabling word is removed: {extra} -> {body}");
            }
        }
        // every level, including minimal, is kept exactly as the client wrote it beside the explicit switch
        for level in ["minimal", "low", "medium", "high", "xhigh", "max"] {
            let mut body = chat(json!({"chat_template_kwargs": {"enable_thinking": true}, "reasoning_effort": level}));
            apply(&mut body, Some(EngineId::LlamaCpp), true);
            assert_eq!(body["reasoning_effort"], json!(level), "{level}: {body}");
            assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}), "{level}: {body}");
        }
        // the reverse conflict: a specific field that says off does not rewrite the client's own level
        let mut body = chat(json!({"chat_template_kwargs": {"enable_thinking": false}, "reasoning_effort": "high"}));
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), false), Some(Applied::ChatTemplate { enable_thinking: false }));
        assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}), "{body}");
        assert_eq!(body["reasoning_effort"], json!("high"), "the client's explicit level is left untouched: {body}");
    }

    #[test]
    fn the_gateway_default_never_rewrites_an_explicit_reasoning_effort() {
        // An effort word the gateway does not recognize is still the client's value: with the default off the body
        // stays byte for byte, and with the default on only the template switch is added, never a replacement effort.
        let original = chat(json!({"reasoning_effort": "auto"}));
        let mut body = original.clone();
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), false), None);
        assert_eq!(body, original);
        let mut body = original.clone();
        assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), true), Some(Applied::ChatTemplate { enable_thinking: false }));
        assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}), "{body}");
        assert_eq!(body["reasoning_effort"], json!("auto"), "the client's own effort word is not overwritten: {body}");
        // an explicit level wins over the default and keeps its word: minimal is not upgraded or removed either
        for level in ["minimal", "low", "medium", "high", "xhigh", "max"] {
            let mut body = chat(json!({"reasoning_effort": level}));
            assert_eq!(apply(&mut body, Some(EngineId::LlamaCpp), true), Some(Applied::ChatTemplate { enable_thinking: true }), "{level}");
            assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}), "{level}: {body}");
            assert_eq!(body["reasoning_effort"], json!(level), "{level}: the explicit level stays: {body}");
        }
    }

    #[test]
    fn basalt_only_carries_the_off_ask_the_client_spelled_in_another_field() {
        // Basalt v0.7.1 reads chat_template_kwargs.enable_thinking only as an off switch (false); it ignores true.
        // It has no neutral per-request on switch, so an on-ask written in a spelling its frontend does not parse
        // stays untouched instead of the gateway inventing a reasoning strength.
        for extra in [json!({"thinking": {"type": "disabled"}}), json!({"enable_thinking": false})] {
            let mut body = chat(extra.clone());
            assert_eq!(apply(&mut body, Some(EngineId::Basalt), true), Some(Applied::ChatTemplate { enable_thinking: false }), "{extra}");
            assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}), "{extra} -> {body}");
            for key in extra.as_object().unwrap().keys() {
                assert_eq!(body[key], extra[key], "the client's own field stays as written: {key} in {body}");
            }
        }
        for extra in [
            json!({"thinking": {"type": "enabled"}}),
            json!({"thinking": {"type": "adaptive"}}),
            json!({"enable_thinking": true}),
        ] {
            let initial = chat(extra.clone());
            let mut body = initial.clone();
            assert_eq!(apply(&mut body, Some(EngineId::Basalt), true), Some(Applied::LaunchOnly), "{extra}");
            assert_eq!(body, initial, "no ineffective template switch and no invented effort level: {extra} -> {body}");
        }
        // Conflicts among fields the client wrote are Basalt's own call; the gateway never rewrites a client's effort
        // and never adds an effort of its own. An on-ask beside effort none is left exactly as written.
        let initial = chat(json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"}));
        let mut body = initial.clone();
        assert_eq!(apply(&mut body, Some(EngineId::Basalt), true), Some(Applied::LaunchOnly));
        assert_eq!(body, initial, "the client's explicit effort stays and no enable_thinking true is added: {body}");
        // An off-ask beside an explicit level writes only the off template switch, keeping the client's level.
        let mut body = chat(json!({"thinking": {"type": "disabled"}, "reasoning_effort": "high"}));
        apply(&mut body, Some(EngineId::Basalt), true);
        assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}), "{body}");
        assert_eq!(body["reasoning_effort"], json!("high"), "the client's explicit level stays: {body}");
        // fields Basalt's serve reads itself are left byte for byte, including a client's own conflict, as is an unasked body
        for extra in [
            json!({"reasoning_effort": "high"}),
            json!({"chat_template_kwargs": {"enable_thinking": true}, "reasoning_effort": "none"}),
            json!({"chat_template_kwargs": {"enable_thinking": false}, "reasoning_effort": "high"}),
        ] {
            let initial = chat(extra.clone());
            let mut body = initial.clone();
            assert_eq!(apply(&mut body, Some(EngineId::Basalt), true), Some(Applied::LaunchOnly), "{extra}");
            assert_eq!(body, initial, "the client's own fields are not rewritten: {extra}");
        }
        let initial = chat(json!({"temperature": 0.2}));
        let mut body = initial.clone();
        assert_eq!(apply(&mut body, Some(EngineId::Basalt), false), None);
        assert_eq!(body, initial);
        // a translated Anthropic request: the `thinking` object is dropped by the translation, so an off ask is carried here
        let off = json!({"model": "m", "max_tokens": 16, "thinking": {"type": "disabled"},
            "messages": [{"role": "user", "content": "hi"}]});
        let mut translated = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}], "max_tokens": 16});
        assert_eq!(apply_translated(&off, &mut translated, Some(EngineId::Basalt), true), Some(Applied::ChatTemplate { enable_thinking: false }));
        assert_eq!(translated["chat_template_kwargs"], json!({"enable_thinking": false}), "{translated}");
        assert!(translated.get("thinking").is_none(), "{translated}");
        // an on ask is left unmatched: no template switch Basalt ignores and no strength the client never named
        let on = json!({"model": "m", "max_tokens": 16, "thinking": {"type": "enabled"},
            "messages": [{"role": "user", "content": "hi"}]});
        let initial = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}], "max_tokens": 16});
        let mut translated = initial.clone();
        assert_eq!(apply_translated(&on, &mut translated, Some(EngineId::Basalt), true), Some(Applied::LaunchOnly));
        assert_eq!(translated, initial, "no template true and no strength invented: {translated}");
        // an unasked translated request with the default on still leaves the launch level alone
        let plain = json!({"model": "m", "max_tokens": 16, "messages": [{"role": "user", "content": "hi"}]});
        let mut translated = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}], "max_tokens": 16});
        assert_eq!(apply_translated(&plain, &mut translated, Some(EngineId::Basalt), true), Some(Applied::LaunchOnly));
        assert!(translated.get("chat_template_kwargs").is_none(), "{translated}");
    }

    #[test]
    fn an_unknown_openai_compatible_backend_uses_the_template_switch_and_keeps_client_fields() {
        assert_eq!(route_of(None), ThinkingRoute::ChatTemplate);
        let untouched = chat(json!({}));
        let mut body = untouched.clone();
        assert_eq!(apply(&mut body, None, false), None);
        assert_eq!(body, untouched);
        let mut body = chat(json!({}));
        assert_eq!(apply(&mut body, None, true), Some(Applied::ChatTemplate { enable_thinking: false }));
        assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": false}));
        // an explicit ask for thinking wins over the default; the client's own off word is not removed because the
        // unknown attached engine may be Basalt, whose off field has precedence over the template switch
        let mut body = chat(json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none", "temperature": 0.3}));
        assert_eq!(apply(&mut body, None, true), Some(Applied::ChatTemplate { enable_thinking: true }));
        assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}));
        assert_eq!(body["reasoning_effort"], json!("none"), "the client's off switch stays: {body}");
        assert_eq!(body["temperature"], json!(0.3));
        // an explicit level is kept as written and asks for thinking; an explicit off ask writes only the switch
        let mut body = chat(json!({"reasoning_effort": "high"}));
        assert_eq!(apply(&mut body, None, true), Some(Applied::ChatTemplate { enable_thinking: true }));
        assert_eq!(body["reasoning_effort"], json!("high"));
        let mut body = chat(json!({"reasoning_effort": "none"}));
        assert_eq!(apply(&mut body, None, true), Some(Applied::ChatTemplate { enable_thinking: false }));
        assert_eq!(body["reasoning_effort"], json!("none"));
    }

    #[test]
    fn an_unknown_attached_backend_keeps_the_clients_own_off_switch() {
        // `plinth gateway --backend-port` attaches with `engine = None`: the server may be Basalt, whose frontend
        // gives any off field precedence over an on field. Only a known llama.cpp reads reasoning_effort after the
        // template switch, so an unknown attached backend must keep the client's own off word untouched.
        for loose in ["none", "off", "disabled", "false"] {
            let mut body = chat(json!({"thinking": {"type": "enabled"}, "reasoning_effort": loose}));
            assert_eq!(apply(&mut body, None, true), Some(Applied::ChatTemplate { enable_thinking: true }));
            assert_eq!(body["chat_template_kwargs"], json!({"enable_thinking": true}));
            assert_eq!(body["reasoning_effort"], json!(loose), "the unknown attached engine keeps the client's off switch: {body}");
        }
        // A known Basalt attached with its engine id leaves the client's conflicting fields untouched.
        let original = chat(json!({"thinking": {"type": "enabled"}, "reasoning_effort": "none"}));
        let mut body = original.clone();
        assert_eq!(apply(&mut body, Some(EngineId::Basalt), true), Some(Applied::LaunchOnly));
        assert_eq!(body, original);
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
