//! The notice a user sees when Plinth converts a GGUF into a Basalt pack and runs it.
//!
//! The main Basalt path is a native NVFP4 pack (`Qwen4-35B-A3B-NVFP4.basalt`), which the engine reads as it is. A GGUF has to be
//! converted first, and the pack it makes is slower: the engine's W4A4 path needs the native pack's NVFP4 experts, and the `Q4_K` /
//! `Q5_K` / `Q8_0` experts of a converted file are read by the slower kernels (the measurement in
//! `docs/evidence/basalt-official-vs-ours` puts prompt reading at 0.18 to 0.63 of the native pack's speed and decode at 0.72 to
//! 0.81). So every plan whose input is a GGUF says so, in the user's language, and points at the native pack.
//!
//! The native pack is recommended by one constant ([`NATIVE_PACK`]): repository, file name, size and SHA-256. Its values come
//! from [`super::native_pack`], the module that also plans, downloads and verifies that very file, so the notice, the plan and the
//! thing that is fetched cannot disagree. [`EMPTY_NATIVE_PACK`] remains for tests of the "being prepared" state.

use plinth_core::msg::{Code, Coded};

use crate::types::ModelFiles;

/// The native Basalt pack Plinth recommends for this model: repository, file name, size and SHA-256.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativePack {
    pub repo: &'static str,
    pub file: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
}

/// An empty recommendation: the notice then says the native pack is being prepared (no link, no name).
pub const EMPTY_NATIVE_PACK: NativePack = NativePack { repo: "", file: "", size_bytes: 0, sha256: "" };

/// The native Basalt pack of this model, read from the one place that also plans and verifies it.
pub const NATIVE_PACK: NativePack = NativePack {
    repo: super::native_pack::REPO,
    file: super::native_pack::FILE,
    size_bytes: super::native_pack::SIZE_BYTES,
    sha256: super::native_pack::SHA256,
};

impl NativePack {
    /// Nothing is known about the pack yet.
    pub const fn is_empty(&self) -> bool {
        self.repo.is_empty() && self.file.is_empty() && self.sha256.is_empty()
    }

    /// The recommendation as a message: [`Code::BasaltNativePackSoon`] while empty, else [`Code::BasaltNativePackLink`].
    pub fn coded(&self) -> Coded {
        if self.is_empty() {
            Coded::new(Code::BasaltNativePackSoon)
        } else {
            Coded::new(Code::BasaltNativePackLink).with("repo", self.repo).with("file", self.file).with("size", self.size_bytes).with("sha256", self.sha256)
        }
    }

    /// The same for a UI that composes the notice itself (the engine row of the desktop's studio page).
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({ "repo": self.repo, "file": self.file, "size_bytes": self.size_bytes, "sha256": self.sha256, "known": !self.is_empty() })
    }
}

/// Whether Basalt would convert this model from a GGUF file. A native pack (`.basalt`) is read as it is and has no such notice.
pub fn is_gguf_input(model: &ModelFiles) -> bool {
    model
        .shards
        .first()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
}

/// The notices to show for this model on Basalt, in order: none for a native pack, else the compatibility warning and the native
/// pack recommendation ([`NATIVE_PACK`]).
pub fn gguf_notices(model: &ModelFiles) -> Vec<Coded> {
    notices_for(model, &NATIVE_PACK)
}

/// [`gguf_notices`] with a given recommendation (tests use a filled one to show the link).
pub fn notices_for(model: &ModelFiles, native: &NativePack) -> Vec<Coded> {
    if !is_gguf_input(model) {
        return Vec::new();
    }
    vec![Coded::new(Code::BasaltGgufCompat), native.coded()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(first: &str) -> ModelFiles {
        ModelFiles { name: "m".into(), shards: vec![std::path::PathBuf::from(first)], total_bytes: 1, facts: Default::default(), companions: vec![] }
    }

    #[test]
    fn a_gguf_gets_the_compatibility_warning_and_the_native_pack_recommendation_in_both_states() {
        let gguf = model(r"D:\m\a-00001-of-00002.gguf");
        // while the constant is empty: the warning, then "being prepared" with no link
        let soon = notices_for(&gguf, &EMPTY_NATIVE_PACK);
        assert_eq!(soon.iter().map(|c| c.code).collect::<Vec<_>>(), [Code::BasaltGgufCompat, Code::BasaltNativePackSoon]);
        assert!(soon.iter().all(|c| c.missing().is_empty()), "{soon:?}");
        let text = soon[1].english();
        assert!(text.contains("being prepared") && text.contains("offered in Plinth"), "{text}");
        assert!(!text.contains("http") && !text.contains('/') && !text.to_lowercase().contains("hugging face"), "no link and no made-up name: {text}");
        // once it is known: the same warning, and the link with its size and hash
        let known = NativePack {
            repo: "owner/Qwen4-35B-A3B-Basalt",
            file: "Qwen4-35B-A3B-NVFP4.basalt",
            size_bytes: 34_384_266_513,
            sha256: "82d6bdee6ec49ecf56ba38c55265d698d0954070ca8089c368820c14bfdd9371",
        };
        let linked = notices_for(&gguf, &known);
        assert_eq!(linked[0], soon[0], "the compatibility warning does not depend on the constant");
        assert_eq!(linked[1].code, Code::BasaltNativePackLink);
        assert!(linked[1].missing().is_empty());
        let text = linked[1].english();
        assert!(text.contains("owner/Qwen4-35B-A3B-Basalt") && text.contains("Qwen4-35B-A3B-NVFP4.basalt") && text.contains("82d6bdee"), "{text}");
        assert!(text.contains("34.4 GB"), "the size as bytes, rendered: {text}");
        assert!(!known.is_empty() && EMPTY_NATIVE_PACK.is_empty());
        assert_eq!(known.json()["known"], serde_json::json!(true));
        assert_eq!(EMPTY_NATIVE_PACK.json()["known"], serde_json::json!(false));
        // the shipped constant is the published pack, complete, with no parameter missing
        let shipped = gguf_notices(&gguf);
        assert_eq!(shipped.len(), 2);
        assert!(shipped.iter().all(|c| c.missing().is_empty()), "{shipped:?}");
        assert_eq!(shipped[1].code, Code::BasaltNativePackLink);
        let text = shipped[1].english();
        assert!(text.contains("SC117/Qwen4-35B-A3B-abliterated-Basalt") && text.contains("e61ae948") && text.contains("34.4 GB"), "{text}");
        assert_eq!(NATIVE_PACK.json()["known"], serde_json::json!(true));
    }

    #[test]
    fn a_native_pack_is_not_converted_and_gets_no_such_notice() {
        for first in [r"D:\m\p.basalt", r"D:\m\p.BASALT", r"D:\m\p.strata"] {
            assert!(gguf_notices(&model(first)).is_empty(), "{first}");
            assert!(!is_gguf_input(&model(first)));
        }
        assert!(is_gguf_input(&model(r"D:\m\p.GGUF")));
        // no file at all: nothing to say
        assert!(gguf_notices(&ModelFiles { name: "m".into(), shards: vec![], total_bytes: 0, facts: Default::default(), companions: vec![] }).is_empty());
    }
}
