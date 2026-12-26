//! One judge for the conversation-memory precision (`--kv`, and Basalt's `models[0].kv`), shared by the parameter
//! catalog, the plans, the launch config and the command preview.
//!
//! Plinth is a translation layer: what the person asks for is written in the engine's own word, and the engine's own
//! answer is kept. So this module **never refuses a precision because Plinth lacks evidence**. What it cannot prove is
//! said (`Unknown`) and the request still goes out; what it can prove against the request is the only thing that
//! changes the word, and there is exactly one such rule today:
//!
//! * `nvfp4` and `kv-resident` together. In the Basalt v0.7.1 guide checked by Plinth (`docs/configuration/index.md`)
//!   `nvfp4` runs "on one card and not with `kv-resident`", and its dense stack refuses the pair
//!   (`src/dense/model.cpp`: "`--kv nvfp4` needs 256-wide heads, the int8 buffers (kv_int8) and every cell on the card
//!   (no `--kv-resident`)"). Upstream v0.10.0 documents `nvfp4` sharing windows with `kv-resident`, but Plinth's guard
//!   is unchanged here (behavior change out of scope); Plinth writes no `kv-resident` key at all, so this only fires
//!   if a launch ever carries one; the guard is here so that combination is never written silently.
//!
//! Everything else is a **note**, in the order a person reads it: the engine's own words about what is measured, what
//! this build says about itself, what the pack's own metadata states, how many cards the launch names, and what the
//! format does to concurrency. Nothing here promises speed or quality. The evidence copy separates the Basalt v0.7.1
//! guide/build checked by Plinth (nvfp4 was not measured by Plinth) from upstream v0.10.0 documentation and makes no
//! claim for any other imported build; this uses the existing `build_version` fact only to choose the copy, never the
//! word or the decision. The rest of the facts are read from the actual build, the actual pack and the actual launch.
//!
//! The facts are the caller's; a fact the caller could not read is [`Evidence::Unknown`] and is reported as unknown,
//! never as a "no".

use serde::Serialize;

use crate::basalt::pack_meta::PackMeta;
use crate::types::{Backend, CacheType, EngineId};

/// What a caller could or could not read. `Unknown` is not a refusal: it is a sentence in the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Evidence<T> {
    Known(T),
    Unknown,
}

impl<T> Evidence<T> {
    pub fn known(self) -> Option<T> {
        match self {
            Evidence::Known(v) => Some(v),
            Evidence::Unknown => None,
        }
    }
    pub fn is_unknown(&self) -> bool {
        matches!(self, Evidence::Unknown)
    }
}

impl<T> Default for Evidence<T> {
    /// Nothing read is the honest default: a fact nobody asked for is unknown, never a "no".
    fn default() -> Self {
        Evidence::Unknown
    }
}

/// The only upstream release whose KV evidence is cited in the copy (import-compat/REPORT.md: v0.10.0 configuration
/// docs, Qwen4 guide and `kv_batch.hpp`). Exact match only: no other version is assumed to share its behavior.
const UPSTREAM_KV_EVIDENCE_VERSION: &str = "v0.10.0";

/// Which source an evidence note names: the Basalt v0.7.1 guide/build checked by Plinth, upstream v0.10.0
/// documentation, or a build for which Plinth has no evidence. This selects copy only; it never changes `word` or
/// `applied`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KvEvidence {
    Checked071,
    UpstreamV010,
    Other,
}

fn kv_evidence(facts: &Facts) -> KvEvidence {
    match facts.build_version.as_deref() {
        Some(version) if version == crate::assets::BASALT_RELEASE_VERSION => KvEvidence::Checked071,
        Some(UPSTREAM_KV_EVIDENCE_VERSION) => KvEvidence::UpstreamV010,
        _ => KvEvidence::Other,
    }
}

/// What this judge was given. Every field is a reading; none of them is a rule about which model or which version may
/// use which precision.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    /// The build this launch would start. `None`: no build is resolved yet (the catalog without a model).
    pub build_version: Option<String>,
    /// The build's backend, when a build is resolved.
    pub backend: Option<Backend>,
    /// Whether the build's own `--list-flags` answer lists `--kv` (the engine's own check, `serve/config.py`
    /// `engine_flags_of`; the answer is printed before anything touches CUDA).
    pub kv_flag: Evidence<bool>,
    /// The pack's own `meta` section, when a `.basalt` pack was read ([`crate::basalt::pack_meta`]).
    pub pack: Option<PackMeta>,
    /// Whether the model is a single `.basalt` pack (the native route), as opposed to a GGUF Plinth converts.
    pub native_pack: bool,
    /// How many cards the launch names. Basalt's config names exactly one (`"gpu": "<n>"`).
    pub cards: Evidence<usize>,
    /// Whether the config this launch writes carries a `kv-resident` key. Plinth writes none.
    pub kv_resident: bool,
    /// NInfer's own build answers (which optional CLI flags exist and whether the executable
    /// carries the KV ring switches) plus the model's vision/MTP components.
    pub ninfer: Option<NinferFacts>,
}

/// What the NInfer parameter catalog may show for the installed build and chosen model.
#[derive(Debug, Clone, Default)]
pub struct NinferFacts {
    pub caps: crate::ninfer::Capabilities,
    pub has_vision: bool,
    pub has_mtp: bool,
}

/// One reason, as an i18n key (so both interface languages say the same thing about the same control) and as the
/// English sentence a plan, a log line or a command line prints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Note {
    pub key: &'static str,
    pub text: String,
}

impl Note {
    fn new(key: &'static str, text: impl Into<String>) -> Note {
        Note { key, text: text.into() }
    }
}

/// What a launch writes, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decision {
    /// The engine's own word (`fp16`, `int8`, `q4_0`, `nvfp4`), or `None` for an engine that takes no `--kv`
    /// (llama.cpp takes `--cache-type-k/v` and reads its own tuning).
    pub word: Option<&'static str>,
    /// The precision that runs: the request when it is applied, `None` when nothing was asked or the request was not
    /// applied (the engine's own default then runs).
    pub applied: Option<CacheType>,
    /// Every reason, in reading order. Empty for a launch that asks for nothing.
    pub notes: Vec<Note>,
}

impl Decision {
    /// The notes whose key starts with `prefix`, for a caller that shows one kind only.
    pub fn notes_with(&self, prefix: &str) -> Vec<&Note> {
        self.notes.iter().filter(|n| n.key.starts_with(prefix)).collect()
    }
    /// The English sentences, for a plan warning or a launch note.
    pub fn sentences(&self) -> Vec<String> {
        self.notes.iter().map(|n| n.text.clone()).collect()
    }
}

/// The `--kv` word an engine uses when nothing is asked: Strata `int8`, PolyStrata and Basalt `fp16`
/// (`control::default_kv` for the Strata family; Basalt's config is written by Plinth and has always said `fp16`).
pub fn default_word(engine: EngineId) -> Option<&'static str> {
    match engine {
        EngineId::LlamaCpp => None,
        EngineId::Ninfer => None,
        EngineId::Strata => Some(crate::control::default_kv(engine)),
        EngineId::Polystrata | EngineId::Basalt => Some("fp16"),
        EngineId::Kvmem => Some("f16"),
    }
}

/// The precisions the Parameters screen offers for `engine`, given what is known. llama.cpp, Strata and PolyStrata are
/// unchanged (PolyStrata keeps its own `nvfp4`); Basalt offers `nvfp4` (issue #279) beside its default. The facts are
/// read so the list can grow with what a build proves; nothing in it is a version or model-name list.
pub fn options(engine: EngineId, _facts: &Facts) -> Vec<&'static str> {
    match engine {
        // The ten words b12971's `common_parse_kv_cache_type` accepts, in the engine's own order (common/arg.cpp:281-292).
        // The control is the reachable path for all of them; `-ctk/-ctv` remain overridable in the extra arguments too.
        EngineId::LlamaCpp => vec!["f32", "f16", "bf16", "f8_e4m3", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1"],
        EngineId::Strata => vec!["f16", "q8_0", "q4_0"],
        EngineId::Polystrata => vec!["f16", "q8_0", "q4_0", "nvfp4"],
        EngineId::Basalt => vec!["nvfp4"],
        // NInfer's KV format is chosen by the adapter (`--kv-dtype k8v4` in the built-in presets).
        EngineId::Ninfer => Vec::new(),
        EngineId::Kvmem => vec!["f16", "q8_0"],
    }
}

/// The decision for one launch: the word it writes, the precision that runs, and every reason.
pub fn decide(engine: EngineId, requested: Option<CacheType>, facts: &Facts) -> Decision {
    let default = default_word(engine);
    let Some(requested) = requested else {
        return Decision { word: default, applied: None, notes: Vec::new() };
    };
    match engine {
        // llama.cpp takes the precision as its own `--cache-type-k/v`; its adapter reads the request itself.
        EngineId::LlamaCpp => Decision { word: None, applied: Some(requested), notes: Vec::new() },
        EngineId::Strata | EngineId::Polystrata | EngineId::Kvmem => {
            // the request's word in the engine's own spelling: Strata's `int8` for `q8_0`, PolyStrata's own `q8_0`
            Decision { word: Some(requested.engine_word(engine)), applied: Some(requested), notes: Vec::new() }
        }
        EngineId::Basalt => basalt(requested, facts, default.unwrap_or("fp16")),
        // The built-in NInfer launch line fixes its own KV precision; a parameter-screen request is not written.
        EngineId::Ninfer => Decision { word: None, applied: None, notes: Vec::new() },
    }
}

fn basalt(requested: CacheType, facts: &Facts, default: &'static str) -> Decision {
    let mut notes = Vec::new();
    let evidence = kv_evidence(facts);
    // The one rule that changes the word: Plinth's guard for the Basalt v0.7.1 guide/build "not with kv-resident"
    // rule. Upstream v0.10.0 documents the pair as supported, but changing this guard would be a behavior change; the
    // copy says which evidence applies and that Plinth still writes fp16.
    if requested == CacheType::Nvfp4 && facts.kv_resident {
        let (key, text) = match evidence {
            KvEvidence::Checked071 => (
                "params.kv_note.kv_resident_conflict",
                "This launch carries kv-resident. Plinth checked the Basalt v0.7.1 guide/build: nvfp4 cannot run with kv-resident there, so Plinth writes fp16 for this launch. Plinth itself does not write kv-resident.".to_string(),
            ),
            KvEvidence::UpstreamV010 => (
                "params.kv_note.kv_resident_conflict_v010",
                "This launch carries kv-resident. Upstream Basalt v0.10.0 documents nvfp4 sharing windows with kv-resident (resident or streamed), but Plinth writes fp16 for this launch because it carries kv-resident. Plinth has not tested this imported build and does not write kv-resident itself.".to_string(),
            ),
            KvEvidence::Other => (
                "params.kv_note.kv_resident_conflict_other",
                "This launch carries kv-resident. Plinth checked only the Basalt v0.7.1 guide/build and has no evidence for this build on nvfp4 with kv-resident; it writes fp16 for this launch. Plinth itself does not write kv-resident.".to_string(),
            ),
        };
        notes.push(Note::new(key, text));
        return Decision { word: Some(default), applied: None, notes };
    }
    if requested == CacheType::Nvfp4 {
        match evidence {
            KvEvidence::Checked071 => {
                notes.push(Note::new(
                    "params.kv_note.unmeasured",
                    "Plinth checked the Basalt v0.7.1 guide/build for Qwen4-35B-A3B: nvfp4 is accepted but was not measured on that model, and Plinth has not measured nvfp4; only fp16 and int8 were measured there. It passes nvfp4 as the engine's word; speed, memory and answer quality are not promised.",
                ));
                notes.push(Note::new(
                    "params.kv_note.no_batch_kernels",
                    "Plinth checked the Basalt v0.7.1 guide/build: nvfp4 has no batch attention kernels for Qwen4-35B-A3B, so requests take turns on single windows. Nothing is refused; nvfp4 is passed as the engine's word.",
                ));
            }
            KvEvidence::UpstreamV010 => {
                notes.push(Note::new(
                    "params.kv_note.unmeasured_v010",
                    "Upstream Basalt v0.10.0 lists fp16, int8 and nvfp4 as measured KV formats for Qwen4-35B-A3B (nvfp4 is opt-in). Plinth has not tested this imported build and passes nvfp4 as the engine's word; upstream documentation is not a support promise.",
                ));
                notes.push(Note::new(
                    "params.kv_note.no_batch_kernels_v010",
                    "Upstream Basalt v0.10.0 lists nvfp4 among Qwen4-35B-A3B's batch attention kernel formats (resident or streamed with kv-resident) and reports multi-slot measurements for it. Plinth has not tested this imported build; nothing is refused, and the engine decides at load.",
                ));
            }
            KvEvidence::Other => {
                notes.push(Note::new(
                    "params.kv_note.unmeasured_other",
                    "Plinth checked only the Basalt v0.7.1 guide/build, has not measured nvfp4, and has no KV evidence for this build. It passes nvfp4 as the engine's word; the engine decides at load, and this does not claim nvfp4 is measured or supported here.",
                ));
                notes.push(Note::new(
                    "params.kv_note.no_batch_kernels_other",
                    "Plinth checked only the Basalt v0.7.1 guide/build for batch attention kernels and has no evidence for this build. Nothing is refused; nvfp4 is passed as the engine's word, and the engine decides at load.",
                ));
            }
        }
        notes.push(concurrency_note(facts, evidence));
        notes.push(head_width_note(facts));
        notes.push(build_note(facts));
    } else if requested != CacheType::F16 {
        notes.push(Note::new(
            "params.kv_note.not_offered",
            format!(
                "{} is passed to Basalt as the engine's own `--kv` word because this launch file asks for it; the Parameters screen offers nvfp4 for Basalt (issue #279) and leaves the default to fp16.",
                requested.as_str()
            ),
        ));
    }
    // What Plinth writes is a request. A running Basalt does not report the precision it ended up with, so this value is
    // never presented as the engine's own report.
    notes.push(Note::new(
        "params.kv_note.requested_not_reported",
        "Plinth writes this as the requested value: a running Basalt does not report the precision it uses over HTTP (/health, /props and /status carry no kv; only basalt-bench writes an engine_info with it), so the engine's own log is what confirms it.",
    ));
    Decision { word: Some(requested.strata_word()), applied: Some(requested), notes }
}

fn concurrency_note(facts: &Facts, evidence: KvEvidence) -> Note {
    match (evidence, facts.cards) {
        (KvEvidence::Checked071, Evidence::Known(1)) => Note::new(
            "params.kv_note.one_card",
            "Plinth's config names one graphics card for this launch. Plinth checked the Basalt v0.7.1 guide/build for Qwen4-35B-A3B: nvfp4 is documented as on one card only; Plinth does not check other GPUs.",
        ),
        (KvEvidence::UpstreamV010, Evidence::Known(1)) => Note::new(
            "params.kv_note.one_card_v010",
            "Plinth's config names one graphics card for this launch and does not check other GPUs. Upstream Basalt v0.10.0 documents peer/split multi-card operation for Qwen4-35B-A3B and states no one-card limit for nvfp4; Plinth has not tested this imported build.",
        ),
        (KvEvidence::Other, Evidence::Known(1)) => Note::new(
            "params.kv_note.one_card_other",
            "Plinth's config names one graphics card for this launch and does not check other GPUs. Plinth checked only the Basalt v0.7.1 guide/build and makes no nvfp4 card-count claim for this build; the engine decides at load.",
        ),
        (KvEvidence::Checked071, Evidence::Known(n)) => Note::new(
            "params.kv_note.more_than_one_card",
            format!("This launch names {n} cards. Plinth checked the Basalt v0.7.1 guide/build for Qwen4-35B-A3B: nvfp4 is documented as on one card only; Plinth passes the request on and Basalt decides at load."),
        ),
        (KvEvidence::UpstreamV010, Evidence::Known(n)) => Note::new(
            "params.kv_note.more_than_one_card_v010",
            format!("This launch names {n} cards. Upstream Basalt v0.10.0 documents peer/split multi-card operation for Qwen4-35B-A3B with no one-card nvfp4 limit; Plinth has not tested this imported build, passes the request on, and keeps the engine's own message at load."),
        ),
        (KvEvidence::Other, Evidence::Known(n)) => Note::new(
            "params.kv_note.more_than_one_card_other",
            format!("This launch names {n} cards. Plinth checked only the Basalt v0.7.1 guide/build and makes no nvfp4 card-count claim for this build; it passes the request on and keeps the engine's own message at load."),
        ),
        (KvEvidence::Checked071, Evidence::Unknown) => Note::new(
            "params.kv_note.cards_unknown",
            "Plinth could not tell how many cards this launch names. Plinth checked the Basalt v0.7.1 guide/build for Qwen4-35B-A3B: nvfp4 is documented as on one card only; the engine decides at load.",
        ),
        (KvEvidence::UpstreamV010, Evidence::Unknown) => Note::new(
            "params.kv_note.cards_unknown_v010",
            "Plinth could not tell how many cards this launch names. Upstream Basalt v0.10.0 documents peer/split multi-card operation for Qwen4-35B-A3B with no one-card nvfp4 limit; Plinth has not tested this imported build, and the engine decides at load.",
        ),
        (KvEvidence::Other, Evidence::Unknown) => Note::new(
            "params.kv_note.cards_unknown_other",
            "Plinth could not tell how many cards this launch names. Plinth checked only the Basalt v0.7.1 guide/build and makes no nvfp4 card-count claim for this build; the engine decides at load.",
        ),
    }
}

fn head_width_note(facts: &Facts) -> Note {
    match facts.pack.as_ref().and_then(|p| p.head_dim) {
        Some(256) => Note::new(
            "params.kv_note.head_width_ok",
            "The pack's own metadata states attention heads 256 wide, the width Basalt's dense stack requires for nvfp4.",
        ),
        Some(other) => Note::new(
            "params.kv_note.head_width_other",
            format!(
                "The pack's own metadata states attention heads {other} wide, and Basalt's dense stack refuses nvfp4 unless they are 256 wide. Plinth passes the request on: this engine's own kernels are checked at load and its message is kept."
            ),
        ),
        None => Note::new(
            "params.kv_note.head_width_unknown",
            "Plinth could not read the pack's head width (no `meta` section, or no attention.key_length in it), so it cannot confirm Basalt's 256-wide condition. The request still goes out; the engine decides at load.",
        ),
    }
}

fn build_note(facts: &Facts) -> Note {
    let version = facts.build_version.as_deref().unwrap_or("this build");
    match facts.kv_flag {
        Evidence::Known(true) => Note::new(
            "params.kv_note.build_has_kv",
            format!("{version} lists --kv among its own flags (`--list-flags`, which touches no GPU), so the word is one this build takes."),
        ),
        Evidence::Known(false) => Note::new(
            "params.kv_note.build_has_no_kv",
            format!("{version} does not list --kv among its own flags, so this build may refuse the word at start. Plinth passes it on and keeps the engine's own error."),
        ),
        Evidence::Unknown => Note::new(
            "params.kv_note.build_unknown",
            format!("Plinth did not read {version}'s own flag list, so it cannot confirm that this build takes --kv. The request still goes out; the engine decides at start."),
        ),
    }
}

/// The notes the Parameters screen shows beside the control itself, whatever value is chosen. They are about the
/// engine's precision list, not about one launch's facts.
pub fn control_notes(engine: EngineId, _facts: &Facts) -> Vec<Note> {
    if engine != EngineId::Basalt {
        return Vec::new();
    }
    vec![
        Note::new(
            "params.kv_note.basalt_control",
            "Basalt takes the conversation cache precision as the model entry's `kv` key of the config Plinth generates. fp16 is Plinth's default and is left out of this control; nvfp4 is offered here (issue #279) and passed as the engine's own word.",
        ),
        Note::new(
            "params.kv_note.requested_not_reported",
            "What Plinth writes is the requested value. A running Basalt does not report the precision it ended up with over HTTP (`/health`, `/props`, `/status` carry no `kv`); only `basalt-bench` writes an `engine_info` with it. So the effective value is confirmed by the engine's own log, not by this screen.",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> Facts {
        Facts {
            build_version: Some("v0.7.1".into()),
            backend: Some(Backend::Cuda13),
            kv_flag: Evidence::Known(true),
            pack: Some(PackMeta { format_version: 2, architecture: Some("qwen4exp".into()), head_dim: Some(256), head_count_kv: Some(2), context_length: Some(1_048_576), tensors: None }),
            native_pack: true,
            cards: Evidence::Known(1),
            kv_resident: false,
            ninfer: None,
        }
    }

    #[test]
    fn nothing_asked_writes_the_engines_own_default_and_says_nothing() {
        for e in EngineId::ALL {
            let d = decide(e, None, &facts());
            assert_eq!(d.applied, None);
            assert!(d.notes.is_empty(), "{e:?}");
        }
        assert_eq!(decide(EngineId::Basalt, None, &facts()).word, Some("fp16"));
        assert_eq!(decide(EngineId::Strata, None, &facts()).word, Some("int8"));
        assert_eq!(decide(EngineId::Polystrata, None, &facts()).word, Some("fp16"));
        assert_eq!(decide(EngineId::LlamaCpp, None, &facts()).word, None);
    }

    #[test]
    fn the_other_engines_keep_the_word_they_always_wrote() {
        for e in [EngineId::Strata, EngineId::Polystrata] {
            for c in [CacheType::F16, CacheType::Q8_0, CacheType::Q4_0, CacheType::Nvfp4] {
                let d = decide(e, Some(c), &facts());
                assert_eq!(d.word, Some(c.engine_word(e)));
                assert_eq!(d.applied, Some(c));
                assert!(d.notes.is_empty(), "{e:?} {c:?}");
            }
        }
        // the two engines spell q8_0 differently, and each launch gets its own: Strata's int8, PolyStrata's q8_0
        assert_eq!(decide(EngineId::Strata, Some(CacheType::Q8_0), &facts()).word, Some("int8"));
        assert_eq!(decide(EngineId::Polystrata, Some(CacheType::Q8_0), &facts()).word, Some("q8_0"));
        // llama.cpp keeps reading its own tuning; this judge has no `--kv` word for it
        assert_eq!(decide(EngineId::LlamaCpp, Some(CacheType::Q8_0), &facts()).word, None);
    }

    #[test]
    fn basalt_nvfp4_is_written_as_the_engines_own_word_with_its_reasons() {
        let d = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &facts());
        assert_eq!(d.word, Some("nvfp4"));
        assert_eq!(d.applied, Some(CacheType::Nvfp4));
        let keys: Vec<&str> = d.notes.iter().map(|n| n.key).collect();
        assert!(keys.contains(&"params.kv_note.unmeasured"));
        assert!(keys.contains(&"params.kv_note.no_batch_kernels"));
        assert!(keys.contains(&"params.kv_note.one_card"));
        assert!(keys.contains(&"params.kv_note.head_width_ok"));
        assert!(keys.contains(&"params.kv_note.build_has_kv"));
        // every note carries a sentence a plan can print, and a key a screen can translate
        for n in &d.notes {
            assert!(!n.text.is_empty() && n.key.starts_with("params.kv_note."));
        }
        // nothing is refused for lack of evidence
        assert!(d.applied.is_some());
    }

    #[test]
    fn unknown_evidence_is_reported_as_unknown_and_never_blocks() {
        let f = Facts { kv_flag: Evidence::Unknown, cards: Evidence::Unknown, pack: None, build_version: None, ..facts() };
        let d = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f);
        assert_eq!(d.word, Some("nvfp4"));
        let keys: Vec<&str> = d.notes.iter().map(|n| n.key).collect();
        assert!(keys.contains(&"params.kv_note.build_unknown"));
        assert!(keys.contains(&"params.kv_note.cards_unknown_other"));
        assert!(keys.contains(&"params.kv_note.head_width_unknown"));
    }

    #[test]
    fn a_head_width_that_is_not_256_is_said_and_still_passed_on() {
        let f = Facts { pack: Some(PackMeta { head_dim: Some(128), ..facts().pack.unwrap() }), ..facts() };
        let d = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f);
        assert_eq!(d.word, Some("nvfp4"), "the engine decides at load; Plinth keeps its own message");
        assert!(d.notes.iter().any(|n| n.key == "params.kv_note.head_width_other" && n.text.contains("128")));
    }

    #[test]
    fn a_build_that_does_not_list_kv_is_said_and_still_passed_on() {
        let f = Facts { kv_flag: Evidence::Known(false), ..facts() };
        let d = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f);
        assert_eq!(d.word, Some("nvfp4"));
        assert!(d.notes.iter().any(|n| n.key == "params.kv_note.build_has_no_kv"));
    }

    #[test]
    fn the_one_hard_rule_is_nvfp4_with_kv_resident() {
        let f = Facts { kv_resident: true, ..facts() };
        let d = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f);
        assert_eq!((d.word, d.applied), (Some("fp16"), None));
        assert_eq!(d.notes.len(), 1);
        assert_eq!(d.notes[0].key, "params.kv_note.kv_resident_conflict");
        // and only that pair: fp16 with kv-resident is the engine's own business
        let d = decide(EngineId::Basalt, Some(CacheType::F16), &f);
        assert_eq!((d.word, d.applied), (Some("fp16"), Some(CacheType::F16)));
        assert_eq!(d.notes.len(), 1);
        assert_eq!(d.notes[0].key, "params.kv_note.requested_not_reported");
    }

    #[test]
    fn an_explicit_word_the_screen_does_not_offer_is_passed_as_the_engines_own() {
        let d = decide(EngineId::Basalt, Some(CacheType::Q8_0), &facts());
        assert_eq!((d.word, d.applied), (Some("int8"), Some(CacheType::Q8_0)));
        assert_eq!(d.notes.len(), 2);
        assert_eq!(d.notes[0].key, "params.kv_note.not_offered");
        assert!(d.notes.iter().any(|n| n.key == "params.kv_note.requested_not_reported"));
        // fp16 asked for explicitly is the default word: the only thing left to say is what the value is
        let d = decide(EngineId::Basalt, Some(CacheType::F16), &facts());
        assert_eq!(d.notes.len(), 1);
        assert_eq!(d.notes[0].key, "params.kv_note.requested_not_reported");
    }

    #[test]
    fn kv_evidence_copy_distinguishes_checked_v071_from_upstream_v010_and_other_builds() {
        let no_decision_change = |f: &Facts| {
            let d = decide(EngineId::Basalt, Some(CacheType::Nvfp4), f);
            assert_eq!((d.word, d.applied), (Some("nvfp4"), Some(CacheType::Nvfp4)));
            d
        };
        let d071 = no_decision_change(&facts());
        let k071: Vec<&str> = d071.notes.iter().map(|n| n.key).collect();
        assert!(k071.contains(&"params.kv_note.unmeasured"));
        assert!(k071.contains(&"params.kv_note.no_batch_kernels"));
        assert!(k071.contains(&"params.kv_note.one_card"));
        let t071 = d071.sentences().join("\n");
        assert!(t071.contains("Plinth checked the Basalt v0.7.1 guide") && t071.contains("has not measured nvfp4") && t071.contains("not measured") && t071.contains("take turns"), "{t071}");
        assert!(t071.contains("does not check other GPUs"), "{t071}");
        assert!(!t071.contains("Upstream Basalt v0.10.0") && !t071.contains("stays idle") && !t071.contains("verified nvfp4"), "{t071}");

        let f010 = Facts { build_version: Some("v0.10.0".into()), ..facts() };
        let d010 = no_decision_change(&f010);
        let k010: Vec<&str> = d010.notes.iter().map(|n| n.key).collect();
        assert!(k010.contains(&"params.kv_note.unmeasured_v010"));
        assert!(k010.contains(&"params.kv_note.no_batch_kernels_v010"));
        assert!(k010.contains(&"params.kv_note.one_card_v010"));
        assert!(!k010.contains(&"params.kv_note.unmeasured") && !k010.contains(&"params.kv_note.no_batch_kernels") && !k010.contains(&"params.kv_note.one_card"));
        let t010 = d010.sentences().join("\n");
        assert!(t010.contains("Upstream Basalt v0.10.0") && t010.contains("measured KV formats") && t010.contains("batch attention kernel formats"), "{t010}");
        assert!(t010.contains("Plinth has not tested this imported build") && t010.contains("upstream documentation is not a support promise"), "{t010}");
        assert!(t010.contains("peer/split multi-card") && t010.contains("no one-card limit for nvfp4"), "{t010}");
        assert!(!t010.contains("has no batch attention kernels") && !t010.contains("documents nvfp4 for one card only") && !t010.contains("was not measured on that model") && !t010.contains("stays idle") && !t010.contains("not changing"), "{t010}");
        assert_eq!(options(EngineId::Basalt, &f010), ["nvfp4"], "options are unchanged");

        // Other/unreadable builds explain this request and the unknown boundary only.
        for version in [Some("v0.7.2"), Some("v0.11.0"), None] {
            let f = Facts { build_version: version.map(str::to_string), ..facts() };
            let d = no_decision_change(&f);
            let keys: Vec<&str> = d.notes.iter().map(|n| n.key).collect();
            assert!(keys.contains(&"params.kv_note.unmeasured_other") && keys.contains(&"params.kv_note.no_batch_kernels_other") && keys.contains(&"params.kv_note.one_card_other"), "{version:?} {keys:?}");
            let text = d.sentences().join("\n");
            assert!(text.contains("checked only the Basalt v0.7.1 guide/build") && text.contains("has not measured nvfp4") && text.contains("has no KV evidence for this build") && text.contains("does not claim nvfp4 is measured or supported here"), "{version:?} {text}");
            assert!(text.contains("does not check other GPUs"), "{version:?} {text}");
            assert!(!text.contains("Upstream Basalt v0.10.0") && !text.contains("has no batch attention kernels") && !text.contains("documents nvfp4 for one card only") && !text.contains("verified nvfp4") && !text.contains("has verified") && !text.contains("stays idle"), "{version:?} {text}");
        }

        // Card-count branches exist in the judge even though the current Basalt writer always names one card.
        let f010_2 = Facts { build_version: Some("v0.10.0".into()), cards: Evidence::Known(2), ..facts() };
        let d = no_decision_change(&f010_2);
        assert!(d.notes.iter().any(|n| n.key == "params.kv_note.more_than_one_card_v010" && n.text.contains("2 cards") && n.text.contains("peer/split") && n.text.contains("Plinth has not tested this imported build")));
        let f010_unknown = Facts { build_version: Some("v0.10.0".into()), cards: Evidence::Unknown, ..facts() };
        let d = no_decision_change(&f010_unknown);
        assert!(d.notes.iter().any(|n| n.key == "params.kv_note.cards_unknown_v010" && n.text.contains("peer/split") && n.text.contains("Plinth has not tested this imported build")));
        let f_other_2 = Facts { build_version: Some("v0.7.2".into()), cards: Evidence::Known(2), ..facts() };
        let d = no_decision_change(&f_other_2);
        assert!(d.notes.iter().any(|n| n.key == "params.kv_note.more_than_one_card_other" && n.text.contains("2 cards") && n.text.contains("checked only the Basalt v0.7.1 guide/build") && n.text.contains("makes no nvfp4 card-count claim") && !n.text.contains("verified nvfp4") && !n.text.contains("has verified") && !n.text.contains("stays idle") && !n.text.contains("v0.10.0")), "{:?}", d.notes);
        let f_other_unknown = Facts { build_version: Some("v0.7.2".into()), cards: Evidence::Unknown, ..facts() };
        let d = no_decision_change(&f_other_unknown);
        assert!(d.notes.iter().any(|n| n.key == "params.kv_note.cards_unknown_other" && n.text.contains("checked only the Basalt v0.7.1 guide/build") && n.text.contains("makes no nvfp4 card-count claim") && !n.text.contains("verified nvfp4") && !n.text.contains("has verified") && !n.text.contains("stays idle") && !n.text.contains("v0.10.0")), "{:?}", d.notes);

        // The latent kv-resident guard keeps its decision (fp16, applied None) on every version; only the evidence copy differs.
        for (version, expected_key) in [("v0.7.1", "params.kv_note.kv_resident_conflict"), ("v0.10.0", "params.kv_note.kv_resident_conflict_v010"), ("v0.7.2", "params.kv_note.kv_resident_conflict_other")] {
            let f = Facts { build_version: Some(version.into()), kv_resident: true, ..facts() };
            let d = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f);
            assert_eq!((d.word, d.applied), (Some("fp16"), None), "{version}");
            assert_eq!(d.notes.len(), 1, "{version}");
            assert_eq!(d.notes[0].key, expected_key, "{version}");
        }
        let f010_res = Facts { build_version: Some("v0.10.0".into()), kv_resident: true, ..facts() };
        let t = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f010_res).sentences().join("\n");
        assert!(t.contains("Upstream Basalt v0.10.0 documents nvfp4 sharing windows with kv-resident") && t.contains("Plinth writes fp16 for this launch") && t.contains("Plinth has not tested this imported build") && !t.contains("not changing") && !t.contains("guard"), "{t}");
        let f071_res = Facts { build_version: Some("v0.7.1".into()), kv_resident: true, ..facts() };
        let t = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f071_res).sentences().join("\n");
        assert!(t.contains("Plinth checked the Basalt v0.7.1 guide") && t.contains("writes fp16") && !t.contains("verified nvfp4"), "{t}");
        let f_other_res = Facts { build_version: Some("v0.7.2".into()), kv_resident: true, ..facts() };
        let t = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f_other_res).sentences().join("\n");
        assert!(t.contains("checked only the Basalt v0.7.1 guide/build") && t.contains("no evidence for this build on nvfp4 with kv-resident") && t.contains("writes fp16 for this launch") && !t.contains("changing behavior"), "{t}");

        // Every user-visible variant of this PR stays free of the old contradictions and development notes.
        let expected = [
            "params.kv_note.unmeasured", "params.kv_note.unmeasured_v010", "params.kv_note.unmeasured_other",
            "params.kv_note.no_batch_kernels", "params.kv_note.no_batch_kernels_v010", "params.kv_note.no_batch_kernels_other",
            "params.kv_note.one_card", "params.kv_note.one_card_v010", "params.kv_note.one_card_other",
            "params.kv_note.more_than_one_card", "params.kv_note.more_than_one_card_v010", "params.kv_note.more_than_one_card_other",
            "params.kv_note.cards_unknown", "params.kv_note.cards_unknown_v010", "params.kv_note.cards_unknown_other",
            "params.kv_note.kv_resident_conflict", "params.kv_note.kv_resident_conflict_v010", "params.kv_note.kv_resident_conflict_other",
        ];
        let forbidden = ["verified nvfp4", "has verified", "stays idle", "every other card", "not changing", "changing behavior", "rather than changing", "not verified"];
        let mut seen: Vec<&str> = Vec::new();
        for version in [Some("v0.7.1"), Some("v0.10.0"), Some("v0.7.2"), None] {
            for cards in [Evidence::Known(1), Evidence::Known(2), Evidence::Unknown] {
                for kv_resident in [false, true] {
                    let f = Facts { build_version: version.map(str::to_string), cards, kv_resident, ..facts() };
                    let d = decide(EngineId::Basalt, Some(CacheType::Nvfp4), &f);
                    assert!(!d.notes.is_empty());
                    for n in &d.notes {
                        if let Some(key) = expected.iter().find(|k| **k == n.key) {
                            if !seen.contains(key) { seen.push(key); }
                            for bad in forbidden {
                                assert!(!n.text.contains(bad), "{} still contains forbidden copy {:?}: {}", n.key, bad, n.text);
                            }
                            if version != Some("v0.10.0") {
                                assert!(!n.text.contains("v0.10.0") && !n.text.contains("Upstream"), "{}: {}", n.key, n.text);
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(seen.len(), expected.len(), "all 18 copy variants were exercised: {seen:?}");
    }

    #[test]
    fn the_catalog_options_are_what_each_engine_always_offered_plus_basalts_nvfp4() {
        assert_eq!(options(EngineId::LlamaCpp, &facts()), ["f32", "f16", "bf16", "f8_e4m3", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1"]);
        assert_eq!(options(EngineId::Strata, &facts()), ["f16", "q8_0", "q4_0"]);
        assert_eq!(options(EngineId::Polystrata, &facts()), ["f16", "q8_0", "q4_0", "nvfp4"]);
        assert_eq!(options(EngineId::Basalt, &facts()), ["nvfp4"]);
        assert!(control_notes(EngineId::Basalt, &facts()).len() >= 2);
        assert!(control_notes(EngineId::LlamaCpp, &facts()).is_empty());
        assert!(control_notes(EngineId::Polystrata, &facts()).is_empty());
    }
}
