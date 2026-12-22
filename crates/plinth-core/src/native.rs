//! The files of a native model pack and the companions it reads beside it, named in the one place every crate looks.
//!
//! A native pack is a model file an engine reads as it is (`.strata` for Strata, `.basalt` for Basalt), not a file
//! Plinth converts first. A Strata package is more than the pack: the Compact pack, a PLE table (a `.gguf` that holds
//! `per_layer_token_embd.weight`) and a `tokenizer/` folder of four files the control server converts, plus two
//! companions that are **not** models of their own — a `Vision.strata` picture file and an `MTP/` draft layer.
//!
//! Two things went wrong for users because each of those facts was written down in more than one place (issues #75
//! and #94):
//!
//! * a draft (MTP) or picture (Vision) companion was offered, and selected, as the model, and the engine was handed a
//!   0.38 GB draft layer instead of the pack;
//! * an import that missed the `tokenizer/` folder could only say "chat_template.jinja is missing", without saying
//!   which four files or which folder they belong in.
//!
//! So the names and the roles live here, once: [`pack_role`] says what a `.strata`/`.basalt` file is within its
//! package, [`PLE_FILES`] and [`TOKENIZER_FILES`] name the companions, and [`tokenizer_file`] reads a name. The
//! engine's pinned sizes and SHA-256 values stay in `plinth-engines`, where the pins belong.

use serde::{Deserialize, Serialize};

/// The Compact pack the Strata native route was verified with (its pinned size and SHA-256 are in
/// `plinth-engines`' `qwen4` table).
pub const PACK: &str = "Qwen4-35B-A3B-Compact-abliterated.strata";

/// The picture file of a native pack: a companion of the pack, never the model.
pub const VISION_PACK: &str = "Qwen4-35B-A3B-Vision.strata";

/// The PLE tables a Strata native package may carry: the Q4 table of the Compact pack and the Q8_0 table of the
/// Balanced pack. A Hub path is matched case-insensitively, so the comparison is on the lower-case form.
pub const PLE_FILES: [&str; 2] = ["Qwen4-35B-A3B-PLE-Q4.gguf", "Qwen4-35B-A3B-PLE-Q8_0.gguf"];

/// The folder the four tokenizer files belong in, below the main pack's own folder.
pub const TOKENIZER_DIR: &str = "tokenizer";

/// The four files the Strata control server converts, in the order the pinned table lists them.
pub const TOKENIZER_FILES: [&str; 4] = ["chat_template.jinja", "generation_config.json", "tokenizer.json", "tokenizer_config.json"];

/// What a pack file is within its package.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackRole {
    /// The model itself: the pack Plinth prepares and the engine reads.
    Main,
    /// The picture file of a native pack. Strata reads it as `--vision <file>`; it is never the model.
    Vision,
    /// A draft layer (the MTP sidecars) or an optional NInfer n-gram table override:
    /// a companion of the model, never the model.
    Draft,
    /// A per-layer token table (a Strata package's PLE GGUF): data the engine reads beside the model, never the model.
    Ple,
}

impl PackRole {
    /// Whether this is a companion of the package rather than the model.
    pub const fn is_sidecar(self) -> bool {
        !matches!(self, PackRole::Main)
    }
}

/// The Strata native-pack families this build can name from a package or file name.
/// Used only to explain a refusal: it grants no trust and supports no launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrataPackShape {
    Q4Lite,
    Hy4,
    Inkling2,
    Ling32,
    NemoChonk,
    Dsv41,
}

impl StrataPackShape {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Q4Lite => "Qwen4",
            Self::Hy4 => "Hy4",
            Self::Inkling2 => "Inkling 2",
            Self::Ling32 => "Ling 3.2",
            Self::NemoChonk => "NemoChonk",
            Self::Dsv41 => "DSV41",
        }
    }

    pub const fn is_qwen4(self) -> bool {
        matches!(self, Self::Q4Lite)
    }
}

enum ShapeLookup {
    Unmatched,
    Found(StrataPackShape),
    Ambiguous,
}

fn strata_shape_of_segment(segment: &str) -> ShapeLookup {
    let lower = segment.to_ascii_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let compact = words.concat();
    let found = [
        (StrataPackShape::Inkling2, words.iter().any(|word| word.contains("inkling"))),
        (StrataPackShape::NemoChonk, words.iter().any(|word| word.contains("nemochonk"))),
        (
            StrataPackShape::Hy4,
            words.iter().any(|word| *word == "hy4" || word.contains("hunyuan")),
        ),
        (
            StrataPackShape::Ling32,
            compact.contains("ling32")
                || words.iter().any(|word| word.contains("ling32") || *word == "bailing"),
        ),
        (
            StrataPackShape::Dsv41,
            words.iter().any(|word| word.contains("dsv41")) || compact.contains("deepseekv41"),
        ),
        (
            StrataPackShape::Q4Lite,
            words.iter().any(|word| word.contains("qwen4")),
        ),
    ];
    let mut hit = None;
    for (shape, matched) in found {
        if matched {
            if hit.is_some_and(|other| other != shape) {
                return ShapeLookup::Ambiguous;
            }
            hit = Some(shape);
        }
    }
    hit.map_or(ShapeLookup::Unmatched, ShapeLookup::Found)
}

/// A name/path hint for the Strata native-pack shape used only to word existing missing-companion errors.
/// It reads path segments and the file name, never file contents; an ambiguous segment or conflicting
/// segments answer `None` for the whole path so every caller falls back to the conservative Qwen4 check.
pub fn strata_pack_shape_hint(name: &str) -> Option<StrataPackShape> {
    let mut hit = None;
    for segment in name.rsplit(['/', '\\']) {
        match strata_shape_of_segment(segment) {
            ShapeLookup::Ambiguous => return None,
            ShapeLookup::Unmatched => continue,
            ShapeLookup::Found(shape) => {
                if hit.is_some_and(|other| other != shape) {
                    return None;
                }
                hit = Some(shape);
            }
        }
    }
    hit
}

/// A non-Qwen4 shape hint for wording warnings; never a rejection by itself.
pub fn non_qwen4_pack_shape_hint(name: &str) -> Option<StrataPackShape> {
    strata_pack_shape_hint(name).filter(|shape| !shape.is_qwen4())
}

/// The words a companion's name uses. Matched as whole words of the file stem (`-`, `_`, `.` and a space separate
/// words), so `Qwen4-35B-A3B-MTP-ptq-Q4.strata` is a draft layer while `Qwen4-35B-A3B-Compact-abliterated.strata` is
/// the model.
const VISION_WORDS: [&str; 2] = ["vision", "mmproj"];
const DRAFT_WORDS: [&str; 5] = ["mtp", "draft", "dflash", "dflash2", "eagle"];

/// What a `.strata` or `.basalt` file is within its package, from its name alone.
///
/// A name is a hint, not a proof: a package can hold several packs, and only the files of the same package can be
/// compared. Callers prefer a [`PackRole::Main`] pack when the package has one and never refuse a pack for its name
/// alone (`plinth-engines`' native package search).
pub fn pack_role(name: &str) -> PackRole {
    let file = last_segment(name).to_ascii_lowercase();
    let stem = file.rsplit_once('.').map(|(head, _)| head).unwrap_or(&file);
    let words: Vec<&str> = stem.split(['-', '_', '.', ' ', '/', '\\']).filter(|w| !w.is_empty()).collect();
    if words.iter().any(|w| VISION_WORDS.contains(w)) {
        PackRole::Vision
    } else if words.iter().any(|w| DRAFT_WORDS.contains(w)) {
        PackRole::Draft
    } else {
        PackRole::Main
    }
}

/// Whether a file is the native pack of an engine at all (a `.strata` or `.basalt` file).
pub fn is_pack(name: &str) -> bool {
    let n = last_segment(name).to_ascii_lowercase();
    n.ends_with(".strata") || n.ends_with(".basalt")
}

/// An optional NInfer n-gram table override (`<model>.ngram-<quant>.ninfer`) is a companion of the base
/// `.ninfer` pack. One shared name rule keeps every library and import consumer from offering it as a model.
pub fn is_ninfer_override_table(name: &str) -> bool {
    let file = last_segment(name).to_ascii_lowercase();
    file.ends_with(".ninfer") && file.contains(".ngram-")
}

/// Whether a file is a companion of a native package rather than the model ([`pack_role`] is not
/// [`PackRole::Main`]). A file that is not a pack at all is not a sidecar either.
pub fn is_sidecar(name: &str) -> bool {
    is_pack(name) && pack_role(name).is_sidecar()
}

/// What a model file is within its family, from its name alone (issue #163).
///
/// One folder may hold several runnable files (quants, split shards) beside companions the engine reads *with* the
/// model: a vision projector (`mmproj*.gguf`, a `Vision.strata` pack), a draft layer for speculative decoding
/// (`*-MTP.gguf`, a `MTP/` `.strata` pack) and a Strata PLE table (`Qwen4-...-PLE-Q4.gguf`). The companions are never
/// models of their own: the family is the main file or files, and the screen lists a companion under its role and size.
///
/// The GGUF rule is deliberately narrow: only a `.gguf` whose name uses a whole draft word (`mtp`, `draft`, `dflash`,
/// `eagle`) is a draft layer. A name is only a hint, though: callers that have the file's path resolve a draft-named
/// GGUF against its header through `plinth_runtime::gguf_peek::file_role`, which keeps a complete model with embedded
/// MTP/next-token layers as the model while a pure draft (or an unreadable header) stays the companion (issues #163/#170).
pub fn file_role(name: &str) -> PackRole {
    if is_ninfer_override_table(name) {
        return PackRole::Draft;
    }
    if is_pack(name) {
        return pack_role(name);
    }
    let n = last_segment(name).to_ascii_lowercase();
    if n.ends_with(".gguf") && crate::projector::is_projector(&n) {
        return PackRole::Vision;
    }
    if n.ends_with(".gguf") && ple_file(&n).is_some() {
        return PackRole::Ple;
    }
    if n.ends_with(".gguf") && stem_words(&n).iter().any(|w| DRAFT_WORDS.contains(w)) {
        return PackRole::Draft;
    }
    PackRole::Main
}

/// Whether a file is a companion of a model family rather than a model: a native package's `Vision`/`MTP` pack, a
/// GGUF projector, a GGUF draft layer or a PLE table (see [`file_role`]).
pub fn is_companion(name: &str) -> bool {
    let n = last_segment(name).to_ascii_lowercase();
    is_ninfer_override_table(name)
        || ((is_pack(name) || n.ends_with(".gguf")) && file_role(name).is_sidecar())
}

/// Whether a `.gguf` name says draft (MTP) layer: the word in its name, as [`file_role`] reads it. Callers with the
/// file's path use `plinth_runtime::gguf_peek::is_gguf_draft` so a full model's header wins over the name.
pub fn is_gguf_draft(name: &str) -> bool {
    let n = last_segment(name).to_ascii_lowercase();
    n.ends_with(".gguf") && file_role(name) == PackRole::Draft
}

fn stem_words(file: &str) -> Vec<&str> {
    let stem = file.rsplit_once('.').map(|(head, _)| head).unwrap_or(file);
    stem.split(['-', '_', '.', ' ', '/', '\\']).filter(|w| !w.is_empty()).collect()
}

/// The index of `name` in [`PLE_FILES`], case-insensitively.
pub fn ple_file(name: &str) -> Option<usize> {
    let n = last_segment(name);
    PLE_FILES.iter().position(|p| p.eq_ignore_ascii_case(n))
}

/// The index of `name` in [`TOKENIZER_FILES`], case-insensitively.
pub fn tokenizer_file(name: &str) -> Option<usize> {
    let n = last_segment(name);
    TOKENIZER_FILES.iter().position(|f| f.eq_ignore_ascii_case(n))
}

/// Whether a relative path is one of the four tokenizer files inside a `tokenizer/` folder (`tokenizer/tokenizer.json`,
/// `quant A/tokenizer/tokenizer.json`): what a model's record registers, whatever the folder above it is called.
pub fn is_tokenizer_path(rel: &str) -> bool {
    let path = rel.replace('\\', "/");
    let mut parts = path.rsplit('/');
    let Some(file) = parts.next() else { return false };
    let Some(dir) = parts.next() else { return false };
    dir.eq_ignore_ascii_case(TOKENIZER_DIR) && tokenizer_file(file).is_some()
}

fn last_segment(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The draft layer of issue #75 and the picture file are companions; the Compact pack is the model.
    #[test]
    fn the_reported_mtp_draft_layer_is_a_companion_and_the_compact_pack_is_the_model() {
        assert_eq!(pack_role("MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata"), PackRole::Draft);
        assert_eq!(pack_role(r"D:\models\imported\MTP\Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata"), PackRole::Draft);
        assert_eq!(pack_role("Qwen4-35B-A3B-Vision.strata"), PackRole::Vision);
        assert_eq!(pack_role("quant A/mmproj-qwen4.strata"), PackRole::Vision);
        assert_eq!(pack_role(PACK), PackRole::Main);
        assert_eq!(pack_role("Qwen4-35B-A3B-Compact-abliterated.strata"), PackRole::Main, "a renamed main pack stays the model");
        assert_eq!(pack_role("qwen4-35b-a3b.BASALT"), PackRole::Main);
        assert!(is_sidecar("Qwen4-35B-A3B-Vision.strata"));
        assert!(is_sidecar("MTP/mtp-Qwen4-Q8_0.strata"));
        assert!(!is_sidecar(PACK));
        assert!(!is_sidecar("m.gguf"), "a GGUF is not a pack, so never a pack's sidecar");
        assert!(is_pack("a.STRATA") && is_pack("b.basalt") && !is_pack("c.gguf"));
    }

    /// Issue #163: a GGUF draft layer and a GGUF projector are companions of the model family, not models of their
    /// own; the main files (quants, split shards, a native pack) are the model.
    #[test]
    fn gguf_companions_are_not_models_and_the_main_files_are() {
        assert_eq!(file_role("mtp-Qwen4-35B-A3B-Q8_0.gguf"), PackRole::Draft);
        assert_eq!(file_role("Qwen4-35B-A3B-MTP-ptq-Q4.gguf"), PackRole::Draft);
        assert_eq!(file_role("Qwen3-8B-Draft-F16.gguf"), PackRole::Draft);
        assert_eq!(file_role("mmproj-Qwen4-F16.gguf"), PackRole::Vision);
        assert_eq!(file_role("Qwen4-35B-A3B-PLE-Q4.gguf"), PackRole::Ple, "the PLE table is data beside the model");
        assert!(is_companion("Qwen4-35B-A3B-PLE-Q4.gguf"));
        assert_eq!(file_role("Qwen3.8-27B-Uncensored-vision-f16.gguf"), PackRole::Vision);
        assert_eq!(file_role("Qwen4-35B-A3B-Vision.strata"), PackRole::Vision);
        assert_eq!(file_role("MTP/Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata"), PackRole::Draft);
        assert_eq!(file_role("Qwen3-8B-Q4_K_M.gguf"), PackRole::Main);
        assert_eq!(file_role("Qwen3-8B-Q4_K_M-00001-of-00002.gguf"), PackRole::Main);
        assert_eq!(file_role("qwen4-35b-a3b-Vision-Q4_K_XL.gguf"), PackRole::Main, "the weights of a vision model are the model");
        assert_eq!(file_role("Qwen4-35B-A3B-Compact-abliterated.strata"), PackRole::Main);
        assert!(is_companion("mtp-Qwen4-Q8_0.gguf"));
        assert!(is_companion("mmproj-Qwen4-F16.gguf"));
        assert!(!is_companion("Qwen3-8B-Q4_K_M.gguf"));
        assert!(!is_companion("model.safetensors"), "only packs and GGUFs carry these companion names");
        assert!(is_gguf_draft("model-draft.gguf") && !is_gguf_draft("model.gguf"));
    }

    #[test]
    fn ninfer_ngram_override_tables_are_companions_not_models() {
        assert!(is_ninfer_override_table("demo.ngram-q8.ninfer"));
        assert!(is_ninfer_override_table(r"D:\models\demo.NGRAM-Q8.NINFER"));
        assert!(!is_ninfer_override_table("demo.ninfer"), "the base pack is the model");
        assert!(!is_ninfer_override_table(r"D:\models\demo.ngram-test\demo.ninfer"), "directory names do not make the base pack a table");
        assert_eq!(file_role("demo.ngram-q8.ninfer"), PackRole::Draft);
        assert!(is_companion("demo.ngram-q8.ninfer"));
        assert_eq!(file_role("demo.ninfer"), PackRole::Main);
        assert!(!is_companion("demo.ninfer"));
    }

    /// The four tokenizer files and the PLE tables are named once, and matched the way a Hub path is (case-insensitive).
    #[test]
    fn companions_are_recognised_by_their_names() {
        assert_eq!(ple_file("Qwen4-35B-A3B-PLE-Q4.gguf"), Some(0));
        assert_eq!(ple_file("PLE/qwen4-35b-a3b-ple-q8_0.GGUF"), Some(1));
        assert_eq!(ple_file("Qwen4-35B-A3B-PLE-Q5.gguf"), None);
        assert_eq!(tokenizer_file("tokenizer/tokenizer.json"), Some(2));
        assert_eq!(tokenizer_file("CHAT_TEMPLATE.JINJA"), Some(0));
        assert!(is_tokenizer_path("tokenizer/tokenizer.json"));
        assert!(is_tokenizer_path("quant A/tokenizer/tokenizer_config.json"));
        assert!(is_tokenizer_path(r"quant A\tokenizer\generation_config.json"));
        assert!(!is_tokenizer_path("tokenizer.json"), "the folder is part of what the control server reads");
        assert!(!is_tokenizer_path("tokenizer/size.txt"));
        assert_eq!(TOKENIZER_FILES.len(), 4);
    }
}
