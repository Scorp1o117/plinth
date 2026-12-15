//! The MTP draft layer of a GGUF model family (issue #163).
//!
//! A repository may publish a model and, beside it, a small draft file for speculative decoding: `mtp-*.gguf`,
//! `*-MTP-*.gguf`, `*-draft-*.gguf`. Plinth used to list such a file as a model of its own (and `asset-use` could pick
//! it as the model). Since 0.1.8 the file is a companion of the family: the library row lists it under the model, the
//! import keeps it with its folder, and the launch reads it only when the person asks for automatic drafting.
//!
//! [`sibling`] is the one rule for the file a launch may pair with a model: a `.gguf` in the model's own folder whose
//! name says draft and whose header does not prove a complete model with embedded MTP layers
//! ([`is_draft_file_path`], [`plinth_runtime::gguf_peek::is_gguf_draft`]). With several, the one that shares the longest name prefix
//! with the model wins (so `Qwen3-8B-MTP-Q8_0.gguf` pairs with `Qwen3-8B-Q4_K_M.gguf` and not with a neighbouring
//! model's draft), then an `mtp` file, then the first by name. A draft-named file is checked against its GGUF header
//! (a complete model with embedded MTP layers is not a draft); the engine's own loader opens the chosen draft, and a
//! file it cannot open is reported by the start (see [`crate::inputs`]).
//!
//! The draft setting is `Tuning::drafting` (`Auto` when unset): `Auto` pairs a sibling draft, `Off` never does. A
//! missing file is not an error in Auto — the model simply starts without a drafter — so nothing here hardcodes the
//! choice off.

use std::path::{Path, PathBuf};

/// Whether a file name is a GGUF draft (MTP) layer, as the library and the import group it.
pub fn is_draft_file(name: &str) -> bool {
    plinth_core::native::is_gguf_draft(name)
}

/// Whether the file at `path` is a GGUF draft layer: its name says draft and its header does not
/// prove a complete model with embedded MTP blocks. An unreadable header keeps the name rule.
pub fn is_draft_file_path(path: &Path) -> bool {
    plinth_runtime::gguf_peek::is_gguf_draft(path)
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
            if e.path() == model_first || !is_draft_file_path(&e.path()) {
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

    fn structured_gguf(arch: &str, blocks: Option<u32>, nextn: Option<u32>, tensors: &[&str]) -> Vec<u8> {
        fn s(b: &mut Vec<u8>, v: &str) {
            b.extend((v.len() as u64).to_le_bytes());
            b.extend(v.as_bytes());
        }
        let mut kvs: Vec<(String, u32, Vec<u8>)> = Vec::new();
        let mut arch_value = Vec::new();
        s(&mut arch_value, arch);
        kvs.push(("general.architecture".into(), 8, arch_value));
        if let Some(b) = blocks {
            kvs.push((format!("{arch}.block_count"), 4, b.to_le_bytes().to_vec()));
        }
        if let Some(n) = nextn {
            kvs.push((format!("{arch}.nextn_predict_layers"), 4, n.to_le_bytes().to_vec()));
        }
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((tensors.len() as u64).to_le_bytes());
        out.extend((kvs.len() as u64).to_le_bytes());
        for (k, t, v) in &kvs {
            s(&mut out, k);
            out.extend(t.to_le_bytes());
            out.extend(v);
        }
        for name in tensors {
            s(&mut out, name);
            out.extend(1u32.to_le_bytes());
            out.extend(4u64.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
        }
        out
    }

    /// A full model whose name contains `MTP` (a quant with embedded next-token layers) is never another model's
    /// draft; only a true draft-only header is paired.
    #[test]
    fn a_full_mtp_named_model_is_not_paired_as_a_draft() {
        let d = tempfile::tempdir().unwrap();
        let base = d.path().join("Qwen3.8-27B-Q4_K_M.gguf");
        std::fs::write(&base, structured_gguf("qwen35", Some(65), Some(1), &["blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"])).unwrap();
        let full_mtp = d.path().join("Qwen3.8-27B-MTP-Q8_0.gguf");
        std::fs::write(&full_mtp, structured_gguf("qwen35", Some(65), Some(1), &["blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"])).unwrap();
        assert_eq!(sibling(&base), None, "the MTP-named full model is not a draft");
        assert_eq!(sibling(&full_mtp), None);
        // A real draft-only header beside them is still paired.
        let draft = d.path().join("Qwen3.8-27B-Q4_K_M-MTP-Q8_0.gguf");
        std::fs::write(&draft, structured_gguf("qwen4exp-mtp", Some(1), None, &["mtp.fc_embedding.weight", "mtp.layers.0.self_attn.q_proj.weight"])).unwrap();
        assert_eq!(sibling(&base), Some(draft.clone()));
        assert!(is_draft_file_path(&draft));
        assert!(!is_draft_file_path(&full_mtp));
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
