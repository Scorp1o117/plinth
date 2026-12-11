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
    /// A draft layer (the MTP sidecars): a speculative-decoding companion, never the model.
    Draft,
}

impl PackRole {
    /// Whether this is a companion of the package rather than the model.
    pub const fn is_sidecar(self) -> bool {
        !matches!(self, PackRole::Main)
    }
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

/// Whether a file is a companion of a native package rather than the model ([`pack_role`] is not
/// [`PackRole::Main`]). A file that is not a pack at all is not a sidecar either.
pub fn is_sidecar(name: &str) -> bool {
    is_pack(name) && pack_role(name).is_sidecar()
}

/// Whether a relative path lies in an `MTP/` folder of a model (issue #163): `MTP/draft.gguf`,
/// `quant A/mtp/x.gguf`. The file's own name is not looked at.
pub fn in_mtp_folder(rel: &str) -> bool {
    let path = rel.replace('\\', "/");
    path.split('/').rev().skip(1).any(|p| p.eq_ignore_ascii_case("mtp"))
}

/// Whether a file name carries the MTP word as a whole word of its stem (`...-MTP-Q4.gguf`, `_MTP_`,
/// `mtp-draft.gguf`). A name that only contains the letters (`Qwen3MTP.gguf`) does not: the word is a
/// hint, never a proof, so a name that merely embeds it is left alone.
pub fn mtp_word_in_name(name: &str) -> bool {
    let file = last_segment(name).to_ascii_lowercase();
    let stem = file.rsplit_once('.').map(|(head, _)| head).unwrap_or(&file);
    stem.split(['-', '_', '.', ' ', '/', '\\']).any(|w| w == "mtp")
}

/// Whether a file looks like an MTP draft layer of a GGUF model at all (issue #163): a `.gguf` in an
/// `MTP/` folder, or one whose name carries the MTP word. What it is beside is decided by
/// [`is_mtp_component`], which needs the files around it.
pub fn is_mtp_draft_file(rel: &str) -> bool {
    last_segment(rel).to_ascii_lowercase().ends_with(".gguf") && (in_mtp_folder(rel) || mtp_word_in_name(rel))
}

/// Whether `rel` is an MTP draft component of a model, given its folder's files as (relative path, size).
///
/// The rule is deliberately conservative (issue #163): a draft is a `.gguf` in an `MTP/` folder, or a
/// `.gguf` whose name carries the MTP word **and** a strictly larger base `.gguf` sits beside it. A model
/// whose name merely contains `MTP` and has no larger model next to it stays a model of its own.
pub fn is_mtp_component(rel: &str, files: &[(String, u64)]) -> bool {
    if !is_mtp_draft_file(rel) {
        return false;
    }
    if in_mtp_folder(rel) {
        return true;
    }
    let size = files.iter().find(|(p, _)| p.eq_ignore_ascii_case(rel)).map(|(_, s)| *s).unwrap_or(0);
    files.iter().any(|(p, s)| {
        !p.eq_ignore_ascii_case(rel) && last_segment(p).to_ascii_lowercase().ends_with(".gguf") && *s > size
    })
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

    /// The GGUF MTP draft of issue #163: a file in an `MTP/` folder, or an MTP-named file beside a larger
    /// base model. A model whose name merely contains the letters, and a draft with nothing larger beside it,
    /// stay models.
    #[test]
    fn a_gguf_mtp_draft_is_a_component_only_beside_its_model() {
        let f = |p: &str, s: u64| (p.to_string(), s);
        let folder = vec![f("Qwen4-35B-A3B-UD-Q4_K_XL.gguf", 20_000), f("Qwen4-35B-A3B-MTP-Q8_0.gguf", 1_200)];
        assert!(is_mtp_component("Qwen4-35B-A3B-MTP-Q8_0.gguf", &folder));
        assert!(!is_mtp_component("Qwen4-35B-A3B-UD-Q4_K_XL.gguf", &folder));
        // in an MTP/ subfolder the folder is the proof, the name need not say anything
        assert!(is_mtp_draft_file("MTP/draft.gguf") && is_mtp_component("MTP/draft.gguf", &[]));
        assert!(is_mtp_component(r"quant A\mtp\draft-Q8_0.gguf", &[]));
        // an MTP-named model with nothing larger beside it stays a model, whatever else is in the folder
        let alone = vec![f("Qwen3-MTP-8B-Q4_K_M.gguf", 5_000), f("tokenizer.json", 2)];
        assert!(is_mtp_draft_file("Qwen3-MTP-8B-Q4_K_M.gguf"));
        assert!(!is_mtp_component("Qwen3-MTP-8B-Q4_K_M.gguf", &alone), "no larger base model: it is a model");
        // the letters alone are no word: no separator, no MTP word
        assert!(!mtp_word_in_name("Qwen3MTP.gguf"));
        assert!(mtp_word_in_name("Qwen3-mtp-draft.gguf") && !mtp_word_in_name("Qwen3_MTPS.gguf"));
        assert!(!is_mtp_draft_file("MTP/README.md") && !is_mtp_draft_file("Qwen3-Q4.gguf"));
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
