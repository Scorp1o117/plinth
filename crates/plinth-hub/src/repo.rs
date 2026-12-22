//! Repository file listing: sizes, LFS hashes and the grouping the rest of the hub works on.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// One entry of `GET /api/models/{repo}/tree/{rev}?recursive=true`.
#[derive(Debug, Clone, Deserialize)]
pub struct TreeEntry {
    #[serde(rename = "type")]
    pub kind: String,
    pub path: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub oid: Option<String>,
    #[serde(default)]
    pub lfs: Option<LfsPointer>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct LfsPointer {
    pub oid: String,
    #[serde(default)]
    pub size: u64,
}

/// A file of the repository. `sha256` is the LFS object id (the SHA-256 of the content); small files that
/// are stored in git directly have none.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct RepoFile {
    pub path: String,
    pub size: u64,
    pub sha256: Option<String>,
}

impl RepoFile {
    pub fn name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }
    pub fn dir(&self) -> &str {
        self.path.rsplit_once('/').map(|(d, _)| d).unwrap_or("")
    }
}

pub fn files_from_tree(entries: Vec<TreeEntry>) -> Vec<RepoFile> {
    let mut v: Vec<RepoFile> = entries
        .into_iter()
        .filter(|e| e.kind == "file")
        .map(|e| {
            let (size, sha256) = match e.lfs {
                Some(l) => (if l.size > 0 { l.size } else { e.size }, Some(l.oid.to_lowercase())),
                None => (e.size, None),
            };
            RepoFile { path: e.path, size, sha256 }
        })
        .collect();
    v.sort_by(|a, b| a.path.cmp(&b.path));
    v
}

/// What a GGUF file in the repository is.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GgufKind {
    /// Model weights.
    Model,
    /// Multimodal projector (`mmproj`), needed next to a model for image input. The name spellings
    /// are [`plinth_core::projector::is_projector`]'s: the repository listing is where they are read.
    Mmproj,
    /// Importance matrix, not a model.
    Imatrix,
    /// LoRA adapter.
    Lora,
    /// Multi-token-prediction / speculative draft head (MTP/mtp-*.gguf): speeds up a model, does not run alone.
    Draft,
    /// A per-layer embedding table beside native Strata packs.
    Ple,
}

/// A GGUF model as the user would choose it: one file, or all shards of a split.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct GgufGroup {
    /// `dir/prefix` without shard suffix and extension; unique within the repo.
    pub id: String,
    pub kind: GgufKind,
    /// Quantisation label taken from the file name (`Q4_K_M`, `UD-Q4_K_XL`, `BF16`); `None` if the name has none.
    pub quant: Option<String>,
    pub files: Vec<RepoFile>,
    pub total_bytes: u64,
    /// `of N` of the split, 1 for a single file.
    pub shards_expected: u32,
    /// All shards 1..=N are present.
    pub complete: bool,
}

impl GgufGroup {
    pub fn first(&self) -> &RepoFile {
        &self.files[0]
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SafetensorsSet {
    pub shards: Vec<RepoFile>,
    pub index: Option<RepoFile>,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct ConfigFiles {
    pub config: Option<RepoFile>,
    pub generation_config: Option<RepoFile>,
    pub tokenizer_config: Option<RepoFile>,
    pub tokenizer: Option<RepoFile>,
    pub chat_template: Option<RepoFile>,
    pub other: Vec<RepoFile>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Default)]
pub struct RepoLayout {
    pub gguf: Vec<GgufGroup>,
    pub safetensors: Option<SafetensorsSet>,
    /// `.bin`/`.pt`/`.pth` pickled weights (cannot be read without code execution).
    pub pickle_weights: Vec<RepoFile>,
    pub onnx: Vec<RepoFile>,
    /// Native pack candidates (`*.strata`, `*.basalt` and `*.ninfer`).
    pub native_packs: Vec<RepoFile>,
    pub configs: ConfigFiles,
    /// `model_index.json` present (diffusers pipeline).
    pub is_diffusers: bool,
    pub total_bytes: u64,
    pub file_count: usize,
}

impl RepoLayout {
    pub fn models(&self) -> impl Iterator<Item = &GgufGroup> {
        self.gguf.iter().filter(|g| g.kind == GgufKind::Model)
    }
    pub fn mmproj(&self) -> impl Iterator<Item = &GgufGroup> {
        self.gguf.iter().filter(|g| g.kind == GgufKind::Mmproj)
    }
}

/// `(prefix, index, total)` for `name-00001-of-00004.gguf`.
///
/// One parser for every crate (`plinth_core::shard::parse_shard_name`): a Hub listing carries the
/// published names, so no downloader suffix appears here, but the remote header probe pairs parts
/// by the same rule the local opener uses.
pub fn split_parts(file_name: &str) -> Option<(String, u32, u32)> {
    plinth_core::shard::parse_shard_name(file_name).map(|s| (s.base, s.index, s.total))
}

fn is_quant_token(t: &str) -> bool {
    let u = t.to_ascii_uppercase();
    let b = u.as_bytes();
    let digits_after = |s: &[u8]| !s.is_empty() && s[0].is_ascii_digit();
    if u == "BF16" || u == "F16" || u == "F32" || u == "FP16" || u == "FP32" || u == "BF32" {
        return true;
    }
    if u.starts_with("MXFP4") || u.starts_with("NVFP4") {
        return true;
    }
    if u.starts_with("TQ") && digits_after(&b[2.min(b.len())..]) {
        return true;
    }
    let after_q = if u.starts_with("IQ") {
        &b[2..]
    } else if u.starts_with('Q') {
        &b[1..]
    } else {
        return false;
    };
    // Q4_K_M, Q8_0, IQ2_XXS, Q2_K_L: a digit then only [A-Z0-9_]
    digits_after(after_q) && after_q.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
}

/// Quantisation label found in a file or folder name, with an `UD-` (Unsloth Dynamic) prefix when present.
pub fn quant_label(name: &str) -> Option<String> {
    let stem = name.strip_suffix(".gguf").unwrap_or(name);
    let toks: Vec<&str> = stem.split(['-', '.', ' ']).collect();
    // Search from the end: the quant is the last token that looks like one.
    for i in (0..toks.len()).rev() {
        if is_quant_token(toks[i]) {
            let ud = i > 0 && toks[i - 1].eq_ignore_ascii_case("UD");
            return Some(if ud { format!("UD-{}", toks[i]) } else { toks[i].to_string() });
        }
    }
    None
}

/// path is the full path in the repository; folders count (MTP/mtp-Model-Q8_0.gguf).
fn classify_gguf(path: &str) -> GgufKind {
    let l = path.to_ascii_lowercase();
    let name = l.rsplit('/').next().unwrap_or(&l);
    let in_mtp_dir = l.split('/').rev().skip(1).any(|d| d == "mtp" || d == "draft" || d == "drafts");
    let draft_name = ["mtp-", "mtp_", "draft-", "draft_", "eagle"].iter().any(|p| name.starts_with(p));
    if in_mtp_dir || draft_name {
        GgufKind::Draft
    } else if plinth_core::projector::is_projector(path) {
        GgufKind::Mmproj
    } else if l.contains("imatrix") {
        GgufKind::Imatrix
    } else if l.contains("lora") {
        GgufKind::Lora
    } else {
        GgufKind::Model
    }
}

pub fn layout(files: &[RepoFile], ple_files: &[String]) -> RepoLayout {
    let mut l = RepoLayout { total_bytes: files.iter().map(|f| f.size).sum(), file_count: files.len(), ..Default::default() };

    // GGUF groups
    let mut groups: BTreeMap<String, (Vec<(u32, RepoFile)>, u32, GgufKind, Option<String>)> = BTreeMap::new();
    let mut st_shards: Vec<RepoFile> = Vec::new();
    let strata_dirs: BTreeSet<_> = files.iter().filter(|f| f.name().to_ascii_lowercase().ends_with(".strata")).map(RepoFile::dir).collect();
    for f in files {
        let lname = f.name().to_ascii_lowercase();
        if lname.ends_with(".gguf") {
            let (prefix, idx, total) = split_parts(f.name()).unwrap_or_else(|| (f.name().trim_end_matches(".gguf").trim_end_matches(".GGUF").to_string(), 1, 1));
            let dir = f.dir();
            let id = if dir.is_empty() { prefix.clone() } else { format!("{dir}/{prefix}") };
            let is_strata_ple = strata_dirs.contains(dir) && ple_files.iter().any(|n| n.eq_ignore_ascii_case(&lname));
            let kind = if is_strata_ple { GgufKind::Ple } else { classify_gguf(&f.path) };
            let quant = quant_label(&prefix).or_else(|| quant_label(dir.rsplit('/').next().unwrap_or("")));
            let e = groups.entry(id).or_insert_with(|| (vec![], total, kind, quant));
            e.0.push((idx, f.clone()));
        } else if lname.ends_with(".safetensors") && !lname.ends_with(".index.json") {
            st_shards.push(f.clone());
        } else if lname.ends_with(".bin") || lname.ends_with(".pt") || lname.ends_with(".pth") || lname.ends_with(".ckpt") {
            // training state and similar small files are not weights
            if f.size > 50 << 20 && !lname.contains("optimizer") && !lname.contains("scheduler") {
                l.pickle_weights.push(f.clone());
            }
        } else if lname.ends_with(".onnx") {
            l.onnx.push(f.clone());
        } else if lname.ends_with(".strata") || lname.ends_with(".basalt")
            || (lname.ends_with(".ninfer") && !plinth_core::native::is_ninfer_override_table(&lname))
        {
            // `.ngram-*.ninfer` are optional NInfer table overrides, not standalone model choices.
            l.native_packs.push(f.clone());
        }
        let c = &mut l.configs;
        match f.path.as_str() {
            "config.json" => c.config = Some(f.clone()),
            "generation_config.json" => c.generation_config = Some(f.clone()),
            "tokenizer_config.json" => c.tokenizer_config = Some(f.clone()),
            "tokenizer.json" => c.tokenizer = Some(f.clone()),
            "chat_template.jinja" | "chat_template.json" => c.chat_template = Some(f.clone()),
            "model_index.json" => l.is_diffusers = true,
            "params.json" | "special_tokens_map.json" | "tokenizer.model" | "preprocessor_config.json" | "added_tokens.json" => c.other.push(f.clone()),
            _ => {}
        }
        if f.path.ends_with("safetensors.index.json") && !f.path.contains('/') {
            l.safetensors.get_or_insert(SafetensorsSet { shards: vec![], index: None, total_bytes: 0 }).index = Some(f.clone());
        }
    }
    for (id, (mut parts, total, kind, quant)) in groups {
        parts.sort_by_key(|(i, _)| *i);
        let complete = (1..=total).all(|i| parts.iter().any(|(j, _)| *j == i)) && parts.len() as u32 == total;
        let files: Vec<RepoFile> = parts.into_iter().map(|(_, f)| f).collect();
        let total_bytes = files.iter().map(|f| f.size).sum();
        l.gguf.push(GgufGroup { id, kind, quant, files, total_bytes, shards_expected: total, complete });
    }
    // Largest weights last is not useful; keep a stable, readable order: models first, by size.
    l.gguf.sort_by(|a, b| (a.kind as u8, a.total_bytes, &a.id).cmp(&(b.kind as u8, b.total_bytes, &b.id)));

    // Top-level safetensors only (subfolders hold encoders of pipelines).
    let top: Vec<RepoFile> = st_shards.into_iter().filter(|f| !f.path.contains('/')).collect();
    if !top.is_empty() || l.safetensors.is_some() {
        let total_bytes = top.iter().map(|f| f.size).sum();
        let set = l.safetensors.get_or_insert(SafetensorsSet { shards: vec![], index: None, total_bytes: 0 });
        set.shards = top;
        set.total_bytes = total_bytes;
        if set.shards.is_empty() {
            l.safetensors = None;
        }
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str, size: u64, sha: Option<&str>) -> RepoFile {
        RepoFile { path: path.into(), size, sha256: sha.map(str::to_string) }
    }

    #[test]
    fn the_projectors_the_real_repositories_ship_are_found_in_the_listing() {
        // the file lists of the three repositories of the report, shortened to the projector and one
        // weights file each (Hugging Face API, revision main)
        let qwen38 = vec![f("Qwen3.8-27B-UD-Q4_K_XL.gguf", 17_659_407_264, Some("a")), f("mmproj-BF16.gguf", 931_146_432, Some("b")), f("mmproj-F16.gguf", 927_607_488, Some("c"))];
        let l = layout(&qwen38, &[]);
        assert_eq!(l.mmproj().count(), 2, "unsloth/Qwen3.8-27B-GGUF ships mmproj-BF16 and mmproj-F16");
        assert_eq!(l.models().count(), 1);
        let gemma = vec![f("gemma-4-26B-A4B-it-UD-Q4_K_M.gguf", 16_947_541_728, Some("d")), f("mmproj-F32.gguf", 2_291_200_480, Some("e")), f("mmproj-F16.gguf", 1_193_058_784, Some("g")), f("mmproj-BF16.gguf", 1_194_828_256, Some("h")), f("MTP/mtp-gemma-4-26B-A4B-it-Q8_0.gguf", 461_766_816, Some("i"))];
        let l = layout(&gemma, &[]);
        assert_eq!(l.mmproj().count(), 3, "unsloth/gemma-4-26B-A4B-it-GGUF ships F32, F16 and BF16");
        assert_eq!(l.models().count(), 1, "the draft head is not a model");
        let cloudroom = vec![f("Qwen4-35B-A3B-Cloudroom-4bit.gguf", 31_432_015_456, Some("j")), f("mmproj-BF16.gguf", 902_822_144, Some("k"))];
        let l = layout(&cloudroom, &[]);
        assert_eq!(l.mmproj().count(), 1, "davidondrej/Qwen4-35B-A3B-Cloudroom-GGUF ships mmproj-BF16");
        assert_eq!(l.models().next().unwrap().id, "Qwen4-35B-A3B-Cloudroom-4bit", "a name without a quant token is still the model");
        // a repository without a projector says so (nothing to fetch)
        let none = vec![f("model-Q4_K_M.gguf", 100, None), f("imatrix_unsloth.gguf", 10, None)];
        assert_eq!(layout(&none, &[]).mmproj().count(), 0);
        // a vision model's weights say "Vision" too, and stay the model
        let weights = vec![f("qwen4-35b-a3b-Vision-Q4_K_XL.gguf", 100, None), f("Model-vision-f16.gguf", 20, None), f("Granite-Vision-3.3-2B-BE-F16.gguf", 30, None)];
        let l = layout(&weights, &[]);
        assert_eq!(l.mmproj().count(), 1, "only the `-vision-<precision>` tail is a projector name");
        assert_eq!(l.models().count(), 2);
    }

    #[test]
    fn draft_heads_are_not_models() {
        assert_eq!(classify_gguf("MTP/mtp-Qwen4-35B-A3B-Q8_0.gguf"), GgufKind::Draft);
        assert_eq!(classify_gguf("mtp-model-Q4_0.gguf"), GgufKind::Draft);
        assert_eq!(classify_gguf("eagle3-gpt-oss-20b-Q8_0.gguf"), GgufKind::Draft);
        assert_eq!(classify_gguf("Qwen3.6-35B-A3B-MTP-Q4_K_M.gguf"), GgufKind::Model, "a full model that has MTP layers inside");
        assert_eq!(classify_gguf("mmproj-F16.gguf"), GgufKind::Mmproj);
        let files = vec![f("MTP/mtp-A-Q8_0.gguf", 10, None), f("A-Q4_0.gguf", 100, None)];
        let l = layout(&files, &[]);
        assert_eq!(l.models().count(), 1);
        assert_eq!(l.models().next().unwrap().id, "A-Q4_0");
    }

    #[test]
    fn ninfer_entries_are_native_packs_and_their_parts_and_metadata_are_not() {
        let files = vec![
            f("text.ninfer", 1000, Some("aa")),
            f("text.ninfer.part-0001", 700, Some("bb")),
            f("text.ninfer.part-0002", 300, Some("cc")),
            f("text.ninfer.conversion.json", 20, None),
            f("text.ngram-q8.ninfer", 1000, Some("dd")),
        ];
        let l = layout(&files, &[]);
        assert_eq!(l.native_packs.iter().map(|p| p.path.as_str()).collect::<Vec<_>>(), vec!["text.ninfer"]);
        assert!(l.gguf.is_empty() && l.safetensors.is_none());
    }

    #[test]
    fn split_name_parsing() {
        assert_eq!(split_parts("Model-Q4_K_M-00002-of-00005.gguf"), Some(("Model-Q4_K_M".into(), 2, 5)));
        assert_eq!(split_parts("model.gguf"), None);
        assert_eq!(split_parts("m-00006-of-00005.gguf"), None);
        assert_eq!(split_parts("m-2-of-5.gguf"), None);
        // the shared parser: a downloader suffix after the core pairs too (issue #81)
        assert_eq!(split_parts("Model-Q4_K_M-00002-of-00005-2.gguf"), Some(("Model-Q4_K_M".into(), 2, 5)));
    }

    #[test]
    fn quant_labels() {
        assert_eq!(quant_label("Qwen3-30B-A3B-Q4_K_M.gguf").as_deref(), Some("Q4_K_M"));
        assert_eq!(quant_label("Qwen4-35B-A3B-UD-Q4_K_XL").as_deref(), Some("UD-Q4_K_XL"));
        assert_eq!(quant_label("gemma-3-270m-it-IQ4_NL.gguf").as_deref(), Some("IQ4_NL"));
        assert_eq!(quant_label("gemma-3-270m-it-BF16.gguf").as_deref(), Some("BF16"));
        assert_eq!(quant_label("model.Q8_0.gguf").as_deref(), Some("Q8_0"));
        assert_eq!(quant_label("gpt-oss-20b-mxfp4.gguf").as_deref(), Some("mxfp4"));
        assert_eq!(quant_label("Llama-3.2-3B-Instruct.gguf"), None);
        assert_eq!(quant_label("Qwen3-4B"), None); // Q is not followed by a digit... "4B" is not a quant
    }

    #[test]
    fn groups_splits_mmproj_and_others() {
        let files = vec![
            f("README.md", 100, None),
            f("config.json", 700, None),
            f("Q4_K_M/M-Q4_K_M-00001-of-00002.gguf", 1000, Some("aa")),
            f("Q4_K_M/M-Q4_K_M-00002-of-00002.gguf", 500, Some("bb")),
            f("M-Q8_0.gguf", 2000, Some("cc")),
            f("M-Q2_K-00001-of-00003.gguf", 300, Some("dd")),
            f("mmproj-F16.gguf", 50, Some("ee")),
            f("imatrix_unsloth.gguf", 10, Some("ff")),
            f("model.safetensors.index.json", 9, None),
            f("model-00001-of-00002.safetensors", 4000, Some("s1")),
            f("model-00002-of-00002.safetensors", 3000, Some("s2")),
            f("vae/diffusion.safetensors", 99, None),
            f("pytorch_model.bin", 100 << 20, Some("p")),
            f("training_args.bin", 1000, None),
            f("tokenizer.json", 5, None),
            f("generation_config.json", 5, None),
        ];
        let l = layout(&files, &[]);
        let models: Vec<_> = l.models().collect();
        assert_eq!(models.len(), 3);
        let split = models.iter().find(|g| g.id == "Q4_K_M/M-Q4_K_M").unwrap();
        assert_eq!((split.shards_expected, split.complete, split.total_bytes), (2, true, 1500));
        assert_eq!(split.quant.as_deref(), Some("Q4_K_M"));
        assert_eq!(split.first().sha256.as_deref(), Some("aa"));
        let partial = models.iter().find(|g| g.id == "M-Q2_K").unwrap();
        assert!(!partial.complete);
        assert_eq!(l.mmproj().count(), 1);
        assert_eq!(l.gguf.iter().filter(|g| g.kind == GgufKind::Imatrix).count(), 1);
        let st = l.safetensors.as_ref().unwrap();
        assert_eq!((st.shards.len(), st.total_bytes), (2, 7000));
        assert!(st.index.is_some());
        assert_eq!(l.pickle_weights.len(), 1);
        assert!(l.configs.config.is_some() && l.configs.tokenizer.is_some() && l.configs.generation_config.is_some());
        assert_eq!(l.file_count, files.len());
    }

    #[test]
    fn a_ple_table_beside_a_strata_pack_is_a_companion_not_a_model() {
        let files = vec![f("quant A/qwen4-35b-a3b-ple-q4.gguf", 100, None), f("quant A/twin.strata", 50, None), f("qwen4-35b-a3b-ple-q4.gguf", 100, None)];
        // The caller gives the names (the engine side owns them); without the list the hub cannot tell.
        let named: Vec<String> = ["qwen4-35b-a3b-ple-q4.gguf", "qwen4-35b-a3b-ple-q8_0.gguf"].iter().map(|s| s.to_string()).collect();
        let l = layout(&files, &named);
        assert_eq!(l.gguf.iter().filter(|g| g.kind == GgufKind::Ple).count(), 1, "only the table beside the pack");
        assert_eq!(l.models().count(), 1, "the top-level table is still a model: it has no pack beside it");
        let unnamed = layout(&files, &[]);
        assert_eq!(unnamed.gguf.iter().filter(|g| g.kind == GgufKind::Ple).count(), 0);
    }

    #[test]
    fn tree_entries_use_lfs_hash_and_size() {
        let j = r#"[{"type":"directory","path":"sub","oid":"x"},
            {"type":"file","oid":"b","size":134,"path":"a.gguf","lfs":{"oid":"ABCDEF","size":1234,"pointerSize":134}},
            {"type":"file","oid":"c","size":7,"path":"README.md"}]"#;
        let files = files_from_tree(serde_json::from_str(j).unwrap());
        assert_eq!(files.len(), 2);
        let g = files.iter().find(|f| f.path == "a.gguf").unwrap();
        assert_eq!((g.size, g.sha256.as_deref()), (1234, Some("abcdef")));
        assert_eq!(files.iter().find(|f| f.path == "README.md").unwrap().sha256, None);
    }
}
