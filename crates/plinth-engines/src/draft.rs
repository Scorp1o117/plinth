//! The MTP draft layer of a GGUF model family (issue #163).
//!
//! A repository may publish a model and, beside it, a small draft file for speculative decoding: `mtp-*.gguf`,
//! `*-MTP-*.gguf`, `*-draft-*.gguf`. Plinth used to list such a file as a model of its own (and `asset-use` could pick
//! it as the model). Since 0.1.8 the file is a companion of the family: the library row lists it under the model, the
//! import keeps it with its folder, and the launch reads it only when the person asks for automatic drafting.
//!
//! [`sibling`] is the one rule for the file a launch may pair with a model: a `.gguf` in the model's own folder whose
//! name says draft ([`plinth_core::native::is_gguf_draft`]). With several, the one that shares the longest name prefix
//! with the model wins (so `Qwen3-8B-MTP-Q8_0.gguf` pairs with `Qwen3-8B-Q4_K_M.gguf` and not with a neighbouring
//! model's draft), then an `mtp` file, then the first by name. Nothing reads the file's header here: the engine's own
//! loader does that, and a file it cannot open is reported by the start (see [`crate::inputs`]).
//!
//! The draft setting is `Tuning::drafting` (`Auto` when unset): `Auto` pairs a sibling draft, `Off` never does. A
//! missing file is not an error in Auto — the model simply starts without a drafter — so nothing here hardcodes the
//! choice off.

use std::path::{Path, PathBuf};

/// Whether a file name is a GGUF draft (MTP) layer, as the library and the import group it.
pub fn is_draft_file(name: &str) -> bool {
    plinth_core::native::is_gguf_draft(name)
}

/// Whether a draft file is specifically an MTP layer (`mtp` or `MTP` in its name): what llama.cpp is told as
/// `--spec-type draft-mtp` rather than `draft-simple`.
pub fn is_mtp_file(name: &str) -> bool {
    let lower = last(name).to_ascii_lowercase();
    lower.ends_with(".gguf") && words(&lower).iter().any(|w| *w == "mtp")
}

/// The draft layer of the model family, if there is one (see the module comment for the choice). A repository that keeps
/// its draft in a subfolder (`MTP/`, `mtp/`) is read too; the folders are looked at in that order, never higher up.
pub fn sibling(model_first: &Path) -> Option<PathBuf> {
    let dir = model_first.parent()?;
    let raw = stem(model_first.file_name().and_then(|n| n.to_str()).unwrap_or_default());
    // a split model names its first part `...-00001-of-00002`: the family's name is the base
    let model = plinth_core::shard::parse_shard_name(raw).map(|s| s.base).unwrap_or_else(|| raw.to_string()).to_ascii_lowercase();
    let mut found: Vec<(u8, usize, u8, String, PathBuf)> = Vec::new();
    for d in [Some(dir.to_path_buf()), Some(dir.join(MTP_DIR)), Some(dir.join("mtp"))] {
        let Some(d) = d.filter(|d| d.is_dir()) else { continue };
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())) {
            let name = e.file_name().to_string_lossy().into_owned();
            if !is_draft_file(&name) || e.path() == model_first {
                continue;
            }
            let draft_stem = stem(&name.to_ascii_lowercase()).to_ascii_lowercase();
            let shared = model.bytes().zip(draft_stem.bytes()).take_while(|(a, b)| a == b).count();
            // the file named after the model itself wins over a shorter shared prefix; then the longest prefix, then
            // MTP, then the first name, so the answer is the same every time
            let named_after = u8::from(draft_stem.starts_with(&model) && !model.is_empty());
            found.push((named_after, shared, if is_mtp_file(&name) { 0 } else { 1 }, name.to_ascii_lowercase(), e.path()));
        }
    }
    found.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then(a.2.cmp(&b.2)).then(a.3.cmp(&b.3)));
    found.into_iter().map(|(_, _, _, _, p)| p).next()
}

/// The `MTP/` folder of a package, where a repository that ships a draft layer beside its model keeps it.
const MTP_DIR: &str = "MTP";

fn last(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

fn stem(name: &str) -> &str {
    name.rsplit_once('.').map(|(head, _)| head).unwrap_or(name)
}

fn words(name: &str) -> Vec<&str> {
    let s = stem(name);
    s.split(['-', '_', '.', ' ', '/', '\\']).filter(|w| !w.is_empty()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gguf(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, b"GGUF").unwrap();
        p
    }

    /// Issue #163: the draft file is a companion of the family, and Auto pairs it without any other setting.
    #[test]
    fn a_draft_layer_beside_the_model_is_paired_and_a_missing_one_is_simply_absent() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf(d.path(), "Qwen3-8B-Q4_K_M.gguf");
        assert_eq!(sibling(&model), None, "no draft in the folder is not an error");
        std::fs::write(d.path().join("mmproj-F16.gguf"), b"GGUF").unwrap();
        gguf(d.path(), "other-model-MTP-Q8_0.gguf");
        let mtp = gguf(d.path(), "Qwen3-8B-MTP-Q8_0.gguf");
        assert_eq!(sibling(&model), Some(mtp), "the file that shares the model's name wins over another family's draft");
        assert!(is_mtp_file("Qwen3-8B-MTP-Q8_0.gguf"));
        assert!(!is_mtp_file("Qwen3-8B-draft-Q8_0.gguf"));
        assert!(is_draft_file("Qwen3-8B-draft-Q8_0.gguf"));
        assert!(!is_draft_file("Qwen3-8B-Q4_K_M.gguf"), "the model itself is never its own draft");
        assert!(!is_draft_file("mmproj-F16.gguf"), "a projector is not a draft layer");
    }

    /// A repository that keeps its draft in `MTP/` beside the model is paired too (issue #163): the layer belongs to the
    /// family, not to the folder it happens to be in.
    #[test]
    fn a_draft_kept_in_the_mtp_folder_is_paired() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf(d.path(), "pack-Q4_K_M.gguf");
        let sub = d.path().join("MTP");
        std::fs::create_dir_all(&sub).unwrap();
        let draft = gguf(&sub, "pack-MTP-Q8_0.gguf");
        assert_eq!(sibling(&model), Some(draft));
    }

    /// A split draft is paired by its first part; the parts after it are not read here (the model loader opens them).
    #[test]
    fn a_split_draft_pairs_by_its_first_part() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf(d.path(), "m-Q4_K_M.gguf");
        let first = gguf(d.path(), "m-MTP-00001-of-00002.gguf");
        gguf(d.path(), "m-MTP-00002-of-00002.gguf");
        assert_eq!(sibling(&model), Some(first));
    }
}
