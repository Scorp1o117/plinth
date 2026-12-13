//! What is known about the context a model was built for, and where that answer came from (issue #279).
//!
//! Plinth is a translation layer: it reports what a file states and lets the engine decide. Three answers are kept apart,
//! because they are not the same claim:
//!
//! * the **declared length** — the context the model's own metadata states (`<arch>.context_length` in a GGUF header, the
//!   same key in a `.basalt` pack's `meta` section). It is what the file says, not a promise that a given card can hold it;
//! * the **scaling already in the file** — `<arch>.rope.scaling.*`, which a run must not stack a second scaling on top of;
//! * the **source** — a GGUF header, a native pack's own header, or nothing at all.
//!
//! A length that is not stated stays [`None`]. Plinth never answers an unknown length with a number of its own: the
//! parameters screen used to fall back to 32768 tokens, which read as if the model stopped there (issue #279).

use crate::gguf_meta::GgufMeta;
use serde::Serialize;

/// Where a context answer came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextSource {
    /// The GGUF header's `<arch>.context_length`.
    GgufHeader,
    /// The `.basalt` pack's own `meta` section (`basalt::pack_meta`).
    NativePackHeader,
    /// A Hub `config.json` (`text_config.max_position_embeddings`, or the top-level key), read for a model that is not on this PC.
    HubConfig,
    /// Nothing stated it: the length is unknown.
    Unknown,
}

impl ContextSource {
    pub fn as_str(self) -> &'static str {
        match self {
            ContextSource::GgufHeader => "gguf_header",
            ContextSource::NativePackHeader => "native_pack_header",
            ContextSource::HubConfig => "hub_config",
            ContextSource::Unknown => "unknown",
        }
    }
}

/// The scaling a file's own metadata already applies to positions.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RopeScaling {
    /// `none`, `linear` or `yarn`, when the file states one.
    pub kind: Option<String>,
    pub factor: Option<f64>,
    /// The length that scaling was fitted to.
    pub original_context: Option<u64>,
}

impl RopeScaling {
    /// Whether the file already scales positions past its original context (a second scaling must not be stacked on it).
    pub fn is_active(&self) -> bool {
        match self.kind.as_deref() {
            Some("none") => false,
            Some(_) => true,
            None => self.factor.is_some_and(|f| f > 1.0),
        }
    }
}

/// What is known about a model's context, with its source.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ContextFacts {
    /// The declared length, or `None` when nothing states one.
    pub declared: Option<u64>,
    /// The scaling the file already carries.
    pub rope: RopeScaling,
    pub source: ContextSource,
}

impl ContextFacts {
    /// The facts a file states, read from `source`.
    pub fn new(declared: Option<u64>, rope: RopeScaling, source: ContextSource) -> Self {
        Self { declared: declared.filter(|n| *n > 0), rope, source }
    }

    /// The facts a GGUF header states (`gguf_meta`), read from `source`.
    pub fn of_gguf(meta: &GgufMeta, source: ContextSource) -> Self {
        Self::new(
            meta.context_length,
            RopeScaling {
                kind: meta.rope_scaling_type.clone(),
                factor: meta.rope_scaling_factor,
                original_context: meta.rope_scaling_original_context,
            },
            source,
        )
    }

    /// Nothing is known: the length stays unknown.
    pub fn unknown() -> Self {
        Self { declared: None, rope: RopeScaling::default(), source: ContextSource::Unknown }
    }

    /// Whether a context of `tokens` is inside what the file declares (an unknown length is not a refusal).
    pub fn covers(&self, tokens: u64) -> bool {
        self.declared.is_none_or(|d| tokens <= d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unstated_length_stays_unknown_and_is_never_a_number() {
        let f = ContextFacts::of_gguf(&GgufMeta::default(), ContextSource::GgufHeader);
        assert_eq!(f.declared, None);
        assert_eq!(f.source, ContextSource::GgufHeader);
        assert!(f.covers(1_048_576), "an unknown length refuses nothing");
    }

    #[test]
    fn the_declared_length_and_the_files_own_scaling_are_kept_apart() {
        let meta = GgufMeta {
            context_length: Some(262_144),
            rope_scaling_type: Some("yarn".into()),
            rope_scaling_factor: Some(4.0),
            rope_scaling_original_context: Some(65_536),
            ..Default::default()
        };
        let f = ContextFacts::of_gguf(&meta, ContextSource::NativePackHeader);
        assert_eq!(f.declared, Some(262_144));
        assert!(f.rope.is_active());
        assert!(f.covers(262_144));
        assert!(!f.covers(262_145));
        // a file that says `none` does not scale, and one that states nothing is not scaling either
        assert!(!RopeScaling { kind: Some("none".into()), factor: Some(4.0), original_context: None }.is_active());
        assert!(!RopeScaling::default().is_active());
    }
}
