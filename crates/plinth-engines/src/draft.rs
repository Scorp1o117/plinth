//! The MTP draft layer of a GGUF model family (issue #163).
//!
//! A repository may publish a model and, beside it, a small draft file for speculative decoding: `mtp-*.gguf`,
//! `*-MTP-*.gguf`, `*-draft-*.gguf`. Plinth used to list such a file as a model of its own (and `asset-use` could pick
//! it as the model). Since 0.1.8 the file is a companion of the family: the library row lists it under the model, the
//! import keeps it with its folder, and the launch reads it only when the person asks for automatic drafting.
//!
//! [`sibling`] is the one rule for the file a launch may pair with a model: a `.gguf` in the model's own folder whose
//! name says draft and whose header does not prove a complete model with embedded MTP layers
//! ([`is_draft_file_path`], [`plinth_runtime::gguf_peek::is_gguf_draft`]). The model's own resolved shard files are
//! excluded before candidates are ranked, so a later shard whose header looks draft-only is never paired as its model's
//! draft; a real draft beside the model stays eligible. With several, the one that shares the longest name prefix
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
    let file_name = model_first.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    // a split model names its first part `...-00001-of-00002`: the family's name is the base
    let parsed_model = plinth_core::shard::parse_shard_name(file_name);
    let model = parsed_model
        .as_ref()
        .map(|s| s.base.as_str())
        .unwrap_or_else(|| stem(file_name))
        .to_ascii_lowercase();
    // The model's own parts are never its draft (issue #163/#170): resolve the set exactly as the model loader does,
    // so a later shard with only nextn tensors and no model-wide layer counts is ruled out before candidates rank.
    let own = OwnFiles::resolve(model_first);
    let mut found: Vec<(u8, usize, u8, String, PathBuf)> = Vec::new();
    for d in [Some(dir.to_path_buf()), Some(dir.join(MTP_DIR)), Some(dir.join("mtp"))] {
        let Some(d) = d.filter(|d| d.is_dir()) else { continue };
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())) {
            let name = e.file_name().to_string_lossy().into_owned();
            // Every candidate directory (`MTP/` and `mtp/` included) is filtered: a separate copy of an own shard in a
            // draft subfolder has a different path and identity, but the parsed split family still says it is ours.
            if own.contains(&e.path()) || same_split_family(&name, parsed_model.as_ref()) || !is_draft_file_path(&e.path()) {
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

/// The model's own files that must never be ranked as drafts: its resolved split shards, compared by file identity as
/// well as path (Windows paths are case-insensitive, and a second link to a shard is the same file).
struct OwnFiles {
    paths: Vec<PathBuf>,
    identities: Vec<plinth_runtime::filelock::FileIdentity>,
}

impl OwnFiles {
    fn resolve(model_first: &Path) -> Self {
        let mut paths = match crate::types::ModelFiles::from_gguf(model_first) {
            Ok(model) => model.shards,
            Err(_) => Vec::new(),
        };
        // Even when the loader resolved the family, a second downloader copy of an own part (or a renamed duplicate
        // of a part that is also present under its canonical name) is still this family's file by base and total.
        for p in split_family_names(model_first) {
            if !paths.iter().any(|own| same_path(own, &p)) {
                paths.push(p);
            }
        }
        if !paths.iter().any(|p| same_path(p, model_first)) {
            paths.push(model_first.to_path_buf());
        }
        let identities = paths.iter().filter_map(|p| plinth_runtime::filelock::identity_of(p).ok()).collect();
        Self { paths, identities }
    }

    fn contains(&self, path: &Path) -> bool {
        self.paths.iter().any(|own| same_path(own, path))
            || plinth_runtime::filelock::identity_of(path).ok().is_some_and(|id| self.identities.contains(&id))
    }
}

/// Same path spelling, with Windows' case-insensitive and separator-insensitive comparison. File identity is the
/// stronger check in [`OwnFiles::contains`]; this stays useful when an identity cannot be read.
fn same_path(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    #[cfg(windows)]
    {
        let norm = |p: &Path| p.to_string_lossy().replace('/', "\\").to_lowercase();
        if norm(a) == norm(b) {
            return true;
        }
    }
    false
}

/// The split family's existing files recognized by name, including downloader-renamed copies and duplicates of a
/// part that is also present canonically. Used both when the model cannot be opened (a missing or unreadable shard)
/// and beside the resolved shard set, so such a file is never ranked as a draft.
fn split_family_names(model_first: &Path) -> Vec<PathBuf> {
    let mut paths = vec![model_first.to_path_buf()];
    let (Some(dir), Some(name)) = (model_first.parent(), model_first.file_name().and_then(|n| n.to_str())) else {
        return paths;
    };
    let Some(parsed) = plinth_core::shard::parse_shard_name(name) else { return paths };
    let Ok(rd) = std::fs::read_dir(dir) else { return paths };
    for e in rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_file())) {
        let Some(name) = e.file_name().to_str().map(str::to_owned) else { continue };
        let Some(part) = plinth_core::shard::parse_shard_name(&name) else { continue };
        if part.total == parsed.total && same_split_base(&part.base, &parsed.base) {
            paths.push(e.path());
        }
    }
    paths
}

/// Whether a candidate file name parses as another part (or a renamed copy of a part) of the model's own split family.
fn same_split_family(name: &str, model: Option<&plinth_core::shard::ShardName>) -> bool {
    let Some(model) = model else { return false };
    let Some(part) = plinth_core::shard::parse_shard_name(name) else { return false };
    part.total == model.total && same_split_base(&part.base, &model.base)
}

fn same_split_base(a: &str, b: &str) -> bool {
    #[cfg(windows)]
    {
        a.eq_ignore_ascii_case(b)
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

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

    fn structured_gguf(arch: &str, blocks: Option<u32>, nextn: Option<u32>, split: Option<(u32, u32)>, tensors: &[&str]) -> Vec<u8> {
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
        if let Some((no, count)) = split {
            kvs.push(("split.no".into(), 4, no.to_le_bytes().to_vec()));
            kvs.push(("split.count".into(), 4, count.to_le_bytes().to_vec()));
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
        std::fs::write(&base, structured_gguf("qwen35", Some(65), Some(1), None, &["blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"])).unwrap();
        let full_mtp = d.path().join("Qwen3.8-27B-MTP-Q8_0.gguf");
        std::fs::write(&full_mtp, structured_gguf("qwen35", Some(65), Some(1), None, &["blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"])).unwrap();
        assert_eq!(sibling(&base), None, "the MTP-named full model is not a draft");
        assert_eq!(sibling(&full_mtp), None);
        // A real draft-only header beside them is still paired.
        let draft = d.path().join("Qwen3.8-27B-Q4_K_M-MTP-Q8_0.gguf");
        std::fs::write(&draft, structured_gguf("qwen4exp-mtp", Some(1), None, None, &["mtp.fc_embedding.weight", "mtp.layers.0.self_attn.q_proj.weight"])).unwrap();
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

    /// A later shard of a split MTP-named full model may hold only next-token tensors and omit the model-wide layer
    /// counts, so its own header looks draft-only. The model's own resolved shard set is excluded before candidates
    /// are ranked: with no independent draft the answer is None, and a real companion is still chosen.
    #[test]
    fn a_split_models_own_nextn_only_later_shard_is_not_paired_as_its_draft() {
        let d = tempfile::tempdir().unwrap();
        let base = "Qwen3.8-27B-MTP-Q8_0";
        let first = d.path().join(format!("{base}-00001-of-00002.gguf"));
        let second = d.path().join(format!("{base}-00002-of-00002.gguf"));
        std::fs::write(
            &first,
            structured_gguf("qwen35", Some(65), Some(1), Some((0, 2)), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        )
        .unwrap();
        std::fs::write(&second, structured_gguf("qwen35", None, None, Some((1, 2)), &["blk.64.nextn.eh_proj.weight"])).unwrap();
        assert!(is_draft_file_path(&second), "the fixture reproduces the misleading later-shard header");
        assert_eq!(sibling(&first), None, "a split model's own shard is never its draft");
        assert_eq!(sibling(&second), None, "opened by a later shard, the same family still excludes itself");

        // A real independent draft is still paired, over another family's draft too.
        let draft = d.path().join(format!("{base}-draft.gguf"));
        std::fs::write(
            &draft,
            structured_gguf("qwen4exp-mtp", Some(1), None, None, &["mtp.fc_embedding.weight", "mtp.layers.0.self_attn.q_proj.weight"]),
        )
        .unwrap();
        let other = d.path().join("another-model-MTP-Q8_0.gguf");
        std::fs::write(&other, structured_gguf("qwen4exp-mtp", Some(1), None, None, &["mtp.fc_embedding.weight"])).unwrap();
        assert_eq!(sibling(&first), Some(draft.clone()), "an independent companion still pairs");
        assert_eq!(sibling(&second), Some(draft), "the family name comes from the split base");
    }

    /// An unrelated bracketed GGUF in `MTP/` (for example a projector with unmatched brackets) is ordinary text
    /// for the shard parser, not a reason for the draft scan to panic while a split model auto-loads.
    #[test]
    fn an_unmatched_bracket_in_a_draft_subfolder_does_not_panic() {
        let d = tempfile::tempdir().unwrap();
        let base = "Model-Q4_K_M";
        let first = d.path().join(format!("{base}-00001-of-00002.gguf"));
        let second = d.path().join(format!("{base}-00002-of-00002.gguf"));
        std::fs::write(
            &first,
            structured_gguf("qwen35", Some(65), Some(1), Some((0, 2)), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        )
        .unwrap();
        std::fs::write(&second, structured_gguf("qwen35", Some(65), Some(1), Some((1, 2)), &["blk.0.attn_q.weight"])).unwrap();
        let sub = d.path().join(MTP_DIR);
        std::fs::create_dir_all(&sub).unwrap();
        let odd = gguf(&sub, "mmproj-[BF16]-[backup.gguf");
        assert!(!is_draft_file_path(&odd));
        assert_eq!(sibling(&first), None);
    }

    /// A downloader-renamed copy of the model's own later shard is still that resolved model part, not a draft.
    #[test]
    fn a_renamed_own_later_shard_is_not_paired_as_a_draft() {
        let d = tempfile::tempdir().unwrap();
        let base = "Qwen3.8-27B-MTP-Q8_0";
        let first = d.path().join(format!("{base}-00001-of-00002.gguf"));
        let second = d.path().join(format!("{base}-00002-of-00002-2.gguf"));
        std::fs::write(
            &first,
            structured_gguf("qwen35", Some(65), Some(1), Some((0, 2)), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        )
        .unwrap();
        std::fs::write(&second, structured_gguf("qwen35", None, None, Some((1, 2)), &["blk.64.nextn.eh_proj.weight"])).unwrap();
        assert!(is_draft_file_path(&second));
        assert_eq!(sibling(&first), None);
    }

    /// A second downloader copy of an own shard next to the canonical part is not a draft either: the loader uses the
    /// canonical part, while the extra copy shares the split family's base and total (and its misleading header).
    #[test]
    fn a_duplicate_downloader_copy_of_an_own_shard_is_not_paired_as_a_draft() {
        let d = tempfile::tempdir().unwrap();
        let base = "Qwen3.8-27B-MTP-Q8_0";
        let first = d.path().join(format!("{base}-00001-of-00002.gguf"));
        let second = d.path().join(format!("{base}-00002-of-00002.gguf"));
        let copy = d.path().join(format!("{base}-00002-of-00002-2.gguf"));
        let second_bytes = structured_gguf("qwen35", None, None, Some((1, 2)), &["blk.64.nextn.eh_proj.weight"]);
        std::fs::write(
            &first,
            structured_gguf("qwen35", Some(65), Some(1), Some((0, 2)), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        )
        .unwrap();
        std::fs::write(&second, &second_bytes).unwrap();
        std::fs::write(&copy, &second_bytes).unwrap();
        assert!(is_draft_file_path(&copy));
        assert_eq!(sibling(&first), None, "the extra copy of an own part is not an independent draft");
        let draft = d.path().join(format!("{base}-draft.gguf"));
        std::fs::write(&draft, structured_gguf("qwen4exp-mtp", Some(1), None, None, &["mtp.fc_embedding.weight"])).unwrap();
        assert_eq!(sibling(&first), Some(draft), "a distinct draft companion is still paired");
    }

    /// A separate physical copy of an own nextn-only shard in `MTP/` or `mtp/` has neither the shard's path nor its
    /// file identity, but its parsed split family still says it is the model's own part. Every candidate directory the
    /// ranking reads is filtered before ranking, so the copy is never selected (nor allowed to outrank a real draft).
    fn same_family_copy_in_draft_subfolder_is_not_a_draft(folder: &str) {
        let d = tempfile::tempdir().unwrap();
        let base = "Qwen3.8-27B-MTP-Q8_0";
        let first = d.path().join(format!("{base}-00001-of-00002.gguf"));
        let second = d.path().join(format!("{base}-00002-of-00002.gguf"));
        let second_bytes = structured_gguf("qwen35", None, None, Some((1, 2)), &["blk.64.nextn.eh_proj.weight"]);
        std::fs::write(
            &first,
            structured_gguf("qwen35", Some(65), Some(1), Some((0, 2)), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        )
        .unwrap();
        std::fs::write(&second, &second_bytes).unwrap();
        let sub = d.path().join(folder);
        std::fs::create_dir_all(&sub).unwrap();
        let copy = sub.join(format!("{base}-00002-of-00002-2.gguf"));
        std::fs::write(&copy, &second_bytes).unwrap();
        assert!(is_draft_file_path(&copy), "{folder}: the copy's header looks draft-only");
        assert_eq!(sibling(&first), None, "{folder}: a same-family copy in a draft subfolder is not an independent draft");
        assert_eq!(sibling(&second), None, "{folder}: opening by the later shard still excludes the family copy");

        // A missing canonical part is not hidden: the copy stays excluded and the loader still reports the missing shard.
        std::fs::remove_file(&second).unwrap();
        assert_eq!(sibling(&first), None, "{folder}: the copy does not replace the missing part as a draft");
        assert!(matches!(crate::types::ModelFiles::from_gguf(&first), Err(crate::Error::ShardMissing { .. })));

        // A real independent draft beside the model is still paired, although the copy's name sorts before it.
        let draft = d.path().join(format!("{base}-draft.gguf"));
        std::fs::write(
            &draft,
            structured_gguf("qwen4exp-mtp", Some(1), None, None, &["mtp.fc_embedding.weight", "mtp.layers.0.self_attn.q_proj.weight"]),
        )
        .unwrap();
        assert_eq!(sibling(&first), Some(draft), "{folder}: a distinct draft companion is still paired over the copy");
    }

    #[test]
    fn same_family_shard_copies_in_uppercase_mtp_subfolder_are_not_paired_as_drafts() {
        same_family_copy_in_draft_subfolder_is_not_a_draft(MTP_DIR);
    }

    #[test]
    fn same_family_shard_copies_in_lowercase_mtp_subfolder_are_not_paired_as_drafts() {
        same_family_copy_in_draft_subfolder_is_not_a_draft("mtp");
    }

    /// File identity, not only the path spelling, excludes a model shard (for example a second link to it).
    #[test]
    fn a_linked_copy_of_an_own_shard_is_not_paired_as_a_draft() {
        let d = tempfile::tempdir().unwrap();
        let base = "Qwen3.8-27B-MTP-Q8_0";
        let first = d.path().join(format!("{base}-00001-of-00002.gguf"));
        let second = d.path().join(format!("{base}-00002-of-00002.gguf"));
        std::fs::write(
            &first,
            structured_gguf("qwen35", Some(65), Some(1), Some((0, 2)), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        )
        .unwrap();
        std::fs::write(&second, structured_gguf("qwen35", None, None, Some((1, 2)), &["blk.64.nextn.eh_proj.weight"])).unwrap();
        let link = d.path().join(format!("{base}-draft.gguf"));
        std::fs::hard_link(&second, &link).unwrap();
        assert!(is_draft_file_path(&link));
        assert_eq!(sibling(&first), None, "the same file identity as a shard is not an independent draft");
    }

    /// A missing part is not hidden by the sibling rule: the fallback still excludes the family's existing files,
    /// a genuine draft is still paired, and opening the model reports the missing shard as before.
    #[test]
    fn a_missing_part_is_left_to_the_model_loader_and_a_real_draft_is_still_paired() {
        let d = tempfile::tempdir().unwrap();
        let base = "Qwen3.8-27B-MTP-Q8_0";
        let first = d.path().join(format!("{base}-00001-of-00002.gguf"));
        std::fs::write(
            &first,
            structured_gguf("qwen35", Some(65), Some(1), Some((0, 2)), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        )
        .unwrap();
        assert_eq!(sibling(&first), None);
        let draft = d.path().join(format!("{base}-draft.gguf"));
        std::fs::write(&draft, structured_gguf("qwen4exp-mtp", Some(1), None, None, &["mtp.fc_embedding.weight"])).unwrap();
        assert_eq!(sibling(&first), Some(draft));
        assert!(matches!(crate::types::ModelFiles::from_gguf(&first), Err(crate::Error::ShardMissing { .. })));
    }

    /// Windows paths are case-insensitive: a differently cased spelling of the model path still resolves and excludes
    /// the model's own shards while leaving an independent draft pair-able.
    #[cfg(windows)]
    #[test]
    fn a_differently_cased_model_path_still_excludes_its_own_shards() {
        let d = tempfile::tempdir().unwrap();
        let base = "Qwen3.8-27B-MTP-Q8_0";
        let first = d.path().join(format!("{base}-00001-of-00002.gguf"));
        let second = d.path().join(format!("{base}-00002-of-00002.gguf"));
        std::fs::write(
            &first,
            structured_gguf("qwen35", Some(65), Some(1), Some((0, 2)), &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]),
        )
        .unwrap();
        std::fs::write(&second, structured_gguf("qwen35", None, None, Some((1, 2)), &["blk.64.nextn.eh_proj.weight"])).unwrap();
        let alt_first = d.path().join(format!("{}-00001-of-00002.gguf", base.to_ascii_lowercase()));
        assert_eq!(sibling(&alt_first), None);
        let draft = d.path().join(format!("{base}-draft.gguf"));
        std::fs::write(&draft, structured_gguf("qwen4exp-mtp", Some(1), None, None, &["mtp.fc_embedding.weight", "mtp.layers.0.self_attn.q_proj.weight"])).unwrap();
        assert_eq!(sibling(&alt_first), Some(draft));
    }
}
