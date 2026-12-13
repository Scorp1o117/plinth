//! Compatibility: can this model run on an engine, and on this PC?
//!
//! * llama.cpp: support comes from the architecture list of the **pinned build** (`data/llama-archs.json`,
//!   generated from that tag's `src/llama-arch.cpp` by `tools/gen-llama-archs.mjs`), not from guesses.
//! * Strata, PolyStrata and Basalt only run the Qwen4-35B-A3B files they were verified on
//!   (`data/verified.json`, matched by SHA-256).
//! * The hardware part comes from the estimator's plan.

use std::collections::HashSet;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::estimate::{ArchTraits, Hardware, Offload, Plan};
use crate::util::human_bytes;

const ARCHS_JSON: &str = include_str!("../data/llama-archs.json");
const VERIFIED_JSON: &str = include_str!("../data/verified.json");

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EngineId {
    LlamaCpp,
    Strata,
    #[serde(rename = "polystrata")]
    PolyStrata,
    Basalt,
    Ninfer,
}

impl EngineId {
    pub const ALL: [EngineId; 5] = [EngineId::LlamaCpp, EngineId::Strata, EngineId::PolyStrata, EngineId::Basalt, EngineId::Ninfer];

    pub fn as_str(self) -> &'static str {
        match self {
            EngineId::LlamaCpp => "llama_cpp",
            EngineId::Strata => "strata",
            EngineId::PolyStrata => "polystrata",
            EngineId::Basalt => "basalt",
            EngineId::Ninfer => "ninfer",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EngineId::LlamaCpp => "llama.cpp",
            EngineId::Strata => "Strata",
            EngineId::PolyStrata => "PolyStrata",
            EngineId::Basalt => "Basalt",
            EngineId::Ninfer => "NInfer",
        }
    }
}

/// What the architecture is for, so the UI can say "embedding model" or "not a chat model".
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelKind {
    /// Text generation (possibly multimodal with an `mmproj`).
    Chat,
    /// Text embeddings (`/v1/embeddings`).
    Embedding,
    /// Text diffusion models: need a different llama.cpp tool.
    Diffusion,
    /// Speech and audio codecs.
    Audio,
    /// Speculative-decoding draft heads, not standalone models.
    DraftHead,
    /// Encoder-decoder (T5 family) and other shapes the chat gateway does not drive.
    Other,
}

const EMBEDDING_ARCHS: &[&str] = &[
    "bert", "modern-bert", "nomic-bert", "nomic-bert-moe", "neo-bert", "jina-bert-v2", "jina-bert-v3", "eurobert",
    "gemma-embedding", "gemma-embedding2", "llama-embed", "t5encoder",
];
const AUDIO_ARCHS: &[&str] = &["wavtokenizer-dec", "qwen3tts", "pockettts", "moshi", "zonos3", "kokoro", "tiny-voca"];
const DRAFT_ARCHS: &[&str] = &["eagle3", "dflash", "gemma4-assistant"];
const OTHER_ARCHS: &[&str] = &["t5", "clip", "(unknown)"];

#[derive(Deserialize)]
struct ArchFile {
    llama_cpp_tag: String,
    source_url: String,
    source_sha256: String,
    archs: Vec<String>,
    traits: TraitLists,
}

#[derive(Deserialize)]
struct TraitLists {
    recurrent: Vec<String>,
    hybrid: Vec<String>,
    diffusion: Vec<String>,
}

/// The architecture table of the pinned llama.cpp build.
#[derive(Debug)]
pub struct LlamaCppBuild {
    pub tag: String,
    pub source_url: String,
    pub source_sha256: String,
    archs: HashSet<String>,
    recurrent: HashSet<String>,
    hybrid: HashSet<String>,
    diffusion: HashSet<String>,
    /// Normalised name -> real name, for matching Hugging Face `model_type` values.
    normalised: Vec<(String, String)>,
}

fn norm(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_ascii_lowercase()
}

impl LlamaCppBuild {
    pub fn from_json(json: &str) -> Result<LlamaCppBuild, serde_json::Error> {
        let f: ArchFile = serde_json::from_str(json)?;
        let set = |v: Vec<String>| v.into_iter().collect::<HashSet<_>>();
        let normalised = f.archs.iter().map(|a| (norm(a), a.clone())).collect();
        Ok(LlamaCppBuild {
            tag: f.llama_cpp_tag,
            source_url: f.source_url,
            source_sha256: f.source_sha256,
            archs: set(f.archs),
            recurrent: set(f.traits.recurrent),
            hybrid: set(f.traits.hybrid),
            diffusion: set(f.traits.diffusion),
            normalised,
        })
    }

    /// The build Plinth pins (same as the prototype's `install-manifest.json`: b12971).
    pub fn pinned() -> &'static LlamaCppBuild {
        static B: OnceLock<LlamaCppBuild> = OnceLock::new();
        B.get_or_init(|| LlamaCppBuild::from_json(ARCHS_JSON).expect("data/llama-archs.json is generated and valid"))
    }

    pub fn architecture_count(&self) -> usize {
        self.archs.len()
    }

    /// `general.architecture` is one this build can load.
    pub fn supports(&self, arch: &str) -> bool {
        arch != "(unknown)" && arch != "clip" && self.archs.contains(arch)
    }

    pub fn traits(&self, arch: &str) -> ArchTraits {
        ArchTraits {
            recurrent: self.recurrent.contains(arch),
            hybrid: self.hybrid.contains(arch),
            diffusion: self.diffusion.contains(arch),
        }
    }

    pub fn kind_of(&self, arch: &str) -> ModelKind {
        if self.diffusion.contains(arch) {
            ModelKind::Diffusion
        } else if EMBEDDING_ARCHS.contains(&arch) {
            ModelKind::Embedding
        } else if AUDIO_ARCHS.contains(&arch) {
            ModelKind::Audio
        } else if DRAFT_ARCHS.contains(&arch) {
            ModelKind::DraftHead
        } else if OTHER_ARCHS.contains(&arch) {
            ModelKind::Other
        } else {
            ModelKind::Chat
        }
    }

    /// Which GGUF architecture a Hugging Face model would convert to, from `model_type` and the class names
    /// in `architectures`. `exact` is true when the normalised names are equal, false for the small alias table.
    pub fn match_hf(&self, model_type: Option<&str>, architectures: &[String]) -> Option<HfArchMatch> {
        const ALIASES: &[(&str, &str)] = &[
            ("mistral", "llama"),
            ("mixtral", "llama"),
            ("deepseekv2", "deepseek2"),
            ("deepseekv3", "deepseek2"),
            ("cohere", "command-r"),
            ("gemma3text", "gemma3"),
            ("llama4text", "llama4"),
            ("qwen2moe", "qwen2moe"),
            ("gptneox", "gptneox"),
            ("phimoe", "phimoe"),
            // the Hugging Face model_type of Qwen4-35B-A3B is `qwen4_moe`; llama.cpp calls the architecture `qwen4exp`
            ("qwen4moe", "qwen4exp"),
        ];
        let mut cands: Vec<String> = Vec::new();
        if let Some(m) = model_type {
            cands.push(norm(m));
        }
        for a in architectures {
            // `Qwen3MoeForCausalLM` -> `qwen3moe`
            let base = a.split("For").next().unwrap_or(a);
            cands.push(norm(base));
        }
        for c in &cands {
            if let Some((_, real)) = self.normalised.iter().find(|(n, _)| n == c) {
                if self.supports(real) {
                    return Some(HfArchMatch { gguf_arch: real.clone(), exact: true });
                }
            }
        }
        for c in &cands {
            if let Some((_, to)) = ALIASES.iter().find(|(from, _)| from == c) {
                if self.supports(to) {
                    return Some(HfArchMatch { gguf_arch: (*to).to_string(), exact: false });
                }
            }
        }
        None
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct HfArchMatch {
    pub gguf_arch: String,
    pub exact: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct VerifiedEntry {
    pub engine: EngineId,
    pub build: String,
    pub repo: String,
    pub revision: String,
    pub file: String,
    pub sha256: String,
    /// The digest of the same file after the official MTP re-upload of 2026-12-07 (only `mtp.*` / `blk.40.*` changed; the trunk
    /// L0-L39 is byte-identical, see `plinth-engines`' `mtp`). It is the same verified file, so a download of the current file is
    /// not treated as another model.
    #[serde(default)]
    pub also_sha256: Option<String>,
    pub experimental: bool,
    pub evidence: String,
}

#[derive(Deserialize)]
struct VerifiedFile {
    hardware_note: String,
    entries: Vec<VerifiedEntry>,
}

pub struct Verified {
    pub hardware_note: String,
    pub entries: Vec<VerifiedEntry>,
}

pub fn verified() -> &'static Verified {
    static V: OnceLock<Verified> = OnceLock::new();
    V.get_or_init(|| {
        let f: VerifiedFile = serde_json::from_str(VERIFIED_JSON).expect("data/verified.json is valid");
        Verified { hardware_note: f.hardware_note, entries: f.entries }
    })
}

/// Which of an entry's two digests a file has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifiedMatch {
    /// The digest the engine ran end to end.
    Exact,
    /// The same file after the 2026-12-07 MTP re-upload: the trunk is the one that ran, only `blk.40` (MTP) differs.
    MtpUpdated,
}

impl Verified {
    pub fn lookup(&self, engine: EngineId, sha256: &str) -> Option<(&VerifiedEntry, VerifiedMatch)> {
        self.entries.iter().find_map(|e| {
            if e.engine != engine {
                return None;
            }
            if e.sha256.eq_ignore_ascii_case(sha256) {
                return Some((e, VerifiedMatch::Exact));
            }
            e.also_sha256.as_deref().is_some_and(|s| s.eq_ignore_ascii_case(sha256)).then_some((e, VerifiedMatch::MtpUpdated))
        })
    }
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    /// The engine does not know this architecture.
    Architecture,
    /// The model is not something the chat gateway serves (audio, diffusion, draft head).
    ModelKind,
    /// The PC cannot hold it.
    Hardware,
    /// The files are incomplete or in a format no engine reads.
    Files,
    /// The engine is limited to the files it was verified on.
    EngineScope,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Verdict {
    Runnable,
    RunnableWithOffload { offload: Offload },
    NeedsConversion { reason: String },
    Unsupported { cause: Cause, reason: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct EngineCompat {
    pub engine: EngineId,
    pub verdict: Verdict,
    /// True only for file and engine combinations that were run end to end (see `data/verified.json`).
    pub verified: bool,
    /// Kept for the JSON shape. No engine is experimental any more, so this is false; the verification scope is in `reasons`.
    pub experimental: bool,
    /// Plain-language reasons.
    pub reasons: Vec<String>,
    /// For llama.cpp: the pinned build the architecture list comes from.
    pub engine_build: Option<String>,
}

fn verdict_from_plan(plan: &Plan) -> Verdict {
    if !plan.fits {
        let reason = if plan.vram_bytes > 0 && matches!(plan.offload, Offload::CpuOnly) {
            format!("It needs about {} of memory and this PC does not have it.", human_bytes(plan.ram_bytes))
        } else {
            "It does not fit in this PC's video memory and system RAM together.".to_string()
        };
        return Verdict::Unsupported { cause: Cause::Hardware, reason };
    }
    match plan.offload {
        Offload::FullGpu => Verdict::Runnable,
        o => Verdict::RunnableWithOffload { offload: o },
    }
}

/// llama.cpp on a GGUF model. `plan` is the estimator's recommendation for the PC (None if it was not computed).
pub fn judge_llama_cpp(arch: &str, plan: Option<&Plan>, file_sha256: Option<&str>) -> EngineCompat {
    let b = LlamaCppBuild::pinned();
    let engine_build = Some(format!("llama.cpp {}", b.tag));
    let mut reasons = Vec::new();
    let mk = |verdict: Verdict, verified: bool, reasons: Vec<String>| EngineCompat {
        engine: EngineId::LlamaCpp,
        verdict,
        verified,
        experimental: false,
        reasons,
        engine_build: engine_build.clone(),
    };
    if !b.supports(arch) {
        return mk(
            Verdict::Unsupported {
                cause: Cause::Architecture,
                reason: format!("llama.cpp {} does not know the architecture '{arch}'.", b.tag),
            },
            false,
            vec![format!(
                "The pinned llama.cpp build ({}) lists {} architectures and '{arch}' is not one of them. A newer llama.cpp may add it.",
                b.tag,
                b.architecture_count()
            )],
        );
    }
    reasons.push(format!("llama.cpp {} supports the '{arch}' architecture.", b.tag));
    match b.kind_of(arch) {
        ModelKind::Chat => {}
        ModelKind::Embedding => reasons.push("This is an embedding model: it serves /v1/embeddings, not chat.".into()),
        k => {
            let what = match k {
                ModelKind::Diffusion => "a text-diffusion model, which needs llama.cpp's separate diffusion tool",
                ModelKind::Audio => "a speech/audio model",
                ModelKind::DraftHead => "a draft head for speculative decoding, not a model of its own",
                _ => "an encoder-decoder or helper model that the chat gateway does not drive",
            };
            return mk(
                Verdict::Unsupported { cause: Cause::ModelKind, reason: format!("'{arch}' is {what}.") },
                false,
                reasons,
            );
        }
    }
    let hit = file_sha256.and_then(|s| verified().lookup(EngineId::LlamaCpp, s));
    let verified = hit.is_some();
    if let Some((_, m)) = hit {
        reasons.push(match m {
            VerifiedMatch::Exact => "This exact file was run end to end with llama.cpp b12971 on an RTX 5070 Ti 16 GB (chat, streaming, restart).".into(),
            VerifiedMatch::MtpUpdated => "This is the same file that was run end to end with llama.cpp b12971 on an RTX 5070 Ti 16 GB (chat, streaming, restart), re-uploaded on 2026-12-07 with new MTP weights: the trunk layers llama.cpp runs are byte-identical, only the optional draft block (blk.40) changed.".into(),
        });
    }
    let verdict = match plan {
        Some(p) => {
            reasons.extend(p.reasons.iter().cloned());
            verdict_from_plan(p)
        }
        None => Verdict::Runnable,
    };
    mk(verdict, verified, reasons)
}

/// File-level evidence for the specialists. The engine adapter checks the available package for the actual device.
pub fn judge_qwen_engines(engine: EngineId, arch: &str, file_sha256: Option<&str>, hw: &Hardware) -> EngineCompat {
    let entry = file_sha256.and_then(|s| verified().lookup(engine, s));
    let mk = |verdict: Verdict, verified: bool, experimental: bool, reasons: Vec<String>| EngineCompat {
        engine,
        verdict,
        verified,
        experimental,
        reasons,
        engine_build: entry.map(|(e, _)| e.build.clone()),
    };
    if engine == EngineId::Basalt && hw.compute_capability.is_some_and(|(major, _)| major != 12) {
        let why = "Basalt's Windows build requires an NVIDIA Blackwell GPU.".to_string();
        return mk(Verdict::Unsupported { cause: Cause::Hardware, reason: why.clone() }, entry.is_some(), false, vec![why]);
    }
    let Some((e, matched)) = entry else {
        let why = format!(
            "{} has only been verified with the Qwen4-35B-A3B files from SC117, on one NVIDIA PC. This file ('{arch}') is not one of them; Plinth offers the engine anyway and the engine decides.",
            engine.label()
        );
        return mk(Verdict::Runnable, false, false, vec![why]);
    };
    let mut reasons = vec![match matched {
        VerifiedMatch::Exact => format!("Verified: {} ran this exact file. Evidence: {}.", engine.label(), e.evidence),
        VerifiedMatch::MtpUpdated => format!(
            "Verified trunk: {} ran layers 0 to 39 end to end. The file re-uploaded on 2026-12-07 keeps those layers byte-identical. Its replacement MTP weights (blk.40) are outside that run's coverage. Evidence: {}.",
            engine.label(),
            e.evidence
        ),
    }];
    reasons.push(verified().hardware_note.clone());
    if hw.compute_capability.is_none() {
        reasons.push("This result describes the file. The engine checks whether a Windows package matches the card at start.".into());
    }
    mk(Verdict::Runnable, true, false, reasons)
}

/// Safetensors-only repository: nothing runs it directly.
pub fn judge_safetensors(
    hf: &crate::hfconfig::HfConfig,
    quant_variants: usize,
    plan_q4: Option<&Plan>,
) -> EngineCompat {
    let b = LlamaCppBuild::pinned();
    let engine_build = Some(format!("llama.cpp {}", b.tag));
    let mk = |verdict: Verdict, reasons: Vec<String>| EngineCompat {
        engine: EngineId::LlamaCpp,
        verdict,
        verified: false,
        experimental: false,
        reasons,
        engine_build: engine_build.clone(),
    };
    if let Some(m) = hf.quant_method.as_deref() {
        if matches!(m, "gptq" | "awq" | "bitsandbytes" | "bnb" | "hqq" | "aqlm" | "eetq" | "quanto" | "marlin") {
            let why = format!("This repository is already quantised with {m}; llama.cpp cannot convert that format to GGUF.");
            return mk(Verdict::Unsupported { cause: Cause::Files, reason: why.clone() }, vec![why]);
        }
    }
    if hf.is_encoder_decoder {
        let why = "Encoder-decoder models are not driven by Plinth's chat gateway.".to_string();
        return mk(Verdict::Unsupported { cause: Cause::ModelKind, reason: why.clone() }, vec![why]);
    }
    match b.match_hf(hf.model_type.as_deref(), &hf.architectures) {
        None => {
            let name = hf.model_type.clone().or_else(|| hf.architectures.first().cloned()).unwrap_or_else(|| "unknown".into());
            let why = format!("llama.cpp {} has no architecture that matches '{name}', so it cannot be converted to GGUF.", b.tag);
            mk(Verdict::Unsupported { cause: Cause::Architecture, reason: why.clone() }, vec![why])
        }
        Some(m) => {
            let mut reasons = vec![format!(
                "This repository holds safetensors, which llama.cpp does not read. It would convert to the '{}' architecture{} (llama.cpp {}).",
                m.gguf_arch,
                if m.exact { "" } else { " (matched by name alias, not verified)" },
                b.tag
            )];
            if quant_variants > 0 {
                reasons.push(format!("{quant_variants} ready-made GGUF repositories of this model exist; use one of those instead of converting."));
            } else {
                reasons.push("No ready-made GGUF repository was found; you would have to convert and quantise it yourself.".into());
            }
            if let Some(p) = plan_q4 {
                reasons.push(format!("As a 4-bit GGUF it would need about {} of video memory and {} of RAM at {}k context (estimate).", human_bytes(p.vram_bytes), human_bytes(p.ram_bytes), p.context / 1024));
            }
            mk(Verdict::NeedsConversion { reason: reasons[0].clone() }, reasons)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_list_is_loaded_and_matches_prototype_build() {
        let b = LlamaCppBuild::pinned();
        assert_eq!(b.tag, "b12971"); // same as local-inference-manager/src/install-manifest.json
        assert!(b.architecture_count() > 150);
        assert_eq!(b.source_sha256.len(), 64);
        for a in ["llama", "qwen3moe", "gemma3", "gpt-oss", "deepseek2", "qwen4exp", "mamba", "phi3"] {
            assert!(b.supports(a), "{a}");
        }
        assert!(!b.supports("clip"));
        assert!(!b.supports("(unknown)"));
        assert!(!b.supports("totally-new-arch"));
    }

    #[test]
    fn traits_and_kinds() {
        let b = LlamaCppBuild::pinned();
        assert!(b.traits("mamba").recurrent);
        assert!(b.traits("qwen3next").hybrid);
        assert!(!b.traits("llama").recurrent && !b.traits("llama").hybrid);
        assert_eq!(b.kind_of("llama"), ModelKind::Chat);
        assert_eq!(b.kind_of("bert"), ModelKind::Embedding);
        assert_eq!(b.kind_of("llada"), ModelKind::Diffusion);
        assert_eq!(b.kind_of("wavtokenizer-dec"), ModelKind::Audio);
    }

    #[test]
    fn hf_names_map_to_gguf_architectures() {
        let b = LlamaCppBuild::pinned();
        let m = b.match_hf(Some("qwen3_moe"), &["Qwen3MoeForCausalLM".into()]).unwrap();
        assert_eq!((m.gguf_arch.as_str(), m.exact), ("qwen3moe", true));
        let m = b.match_hf(Some("gpt_oss"), &[]).unwrap();
        assert_eq!(m.gguf_arch, "gpt-oss");
        let m = b.match_hf(Some("mistral"), &["MistralForCausalLM".into()]).unwrap();
        assert_eq!((m.gguf_arch.as_str(), m.exact), ("llama", false));
        let m = b.match_hf(Some("qwen4_moe"), &[]).unwrap();
        assert_eq!((m.gguf_arch.as_str(), m.exact), ("qwen4exp", false));
        assert!(b.match_hf(Some("brand_new_thing"), &["BrandNewForCausalLM".into()]).is_none());
    }

    #[test]
    fn llama_cpp_verdicts() {
        let hw = Hardware::new(16.0, 32.0);
        let _ = hw;
        let r = judge_llama_cpp("totally-new-arch", None, None);
        assert!(matches!(r.verdict, Verdict::Unsupported { cause: Cause::Architecture, .. }));
        let r = judge_llama_cpp("wavtokenizer-dec", None, None);
        assert!(matches!(r.verdict, Verdict::Unsupported { cause: Cause::ModelKind, .. }));
        let r = judge_llama_cpp("llama", None, None);
        assert_eq!(r.verdict, Verdict::Runnable);
        assert!(!r.verified);
        assert_eq!(r.engine_build.as_deref(), Some("llama.cpp b12971"));
        let r = judge_llama_cpp("qwen4exp", None, Some("aeb7f031efa5863aca942640c14a20c7d4f3402970ab72c33ddb4b94426cf511"));
        assert!(r.verified);
        assert!(r.reasons.join(" ").contains("This exact file"));
        // the same file after the 2026-12-07 MTP re-upload: verified too, and the reason says what differs
        let r = judge_llama_cpp("qwen4exp", None, Some("a61b69570bf33ed81ba1b6c43e634df5c3c89bcb9ac954b3b2c5f81b2060eb7d"));
        assert!(r.verified);
        assert!(r.reasons.join(" ").contains("re-uploaded on 2026-12-07") && r.reasons.join(" ").contains("byte-identical"));
    }

    #[test]
    fn a_verified_entry_names_the_digest_it_matches() {
        let exact = "aeb7f031efa5863aca942640c14a20c7d4f3402970ab72c33ddb4b94426cf511";
        let updated = "a61b69570bf33ed81ba1b6c43e634df5c3c89bcb9ac954b3b2c5f81b2060eb7d";
        for e in [EngineId::LlamaCpp, EngineId::Strata, EngineId::PolyStrata, EngineId::Basalt] {
            assert_eq!(verified().lookup(e, exact).map(|(_, m)| m), Some(VerifiedMatch::Exact), "{e:?}");
            assert_eq!(verified().lookup(e, &updated.to_ascii_uppercase()).map(|(_, m)| m), Some(VerifiedMatch::MtpUpdated), "{e:?}");
            assert!(verified().lookup(e, "00").is_none(), "{e:?}");
        }
        // the native pack has one digest only
        let pack = "38360e9a979b538e88f13b9225b635a2db817d5f8a2db7a6fbdb3d6922cb4e3b";
        assert_eq!(verified().lookup(EngineId::Strata, pack).map(|(_, m)| m), Some(VerifiedMatch::Exact));
        let entry = verified().entries.iter().find(|e| e.sha256 == pack).expect("the native pack entry");
        assert!(entry.also_sha256.is_none(), "the MTP alias belongs to the GGUF shard entries, not to the native pack");
    }

    #[test]
    fn strata_family_only_on_verified_files() {
        let mut hw = Hardware::new(16.0, 32.0);
        hw.compute_capability = Some((12, 0));
        let sha = "aeb7f031efa5863aca942640c14a20c7d4f3402970ab72c33ddb4b94426cf511";
        let updated = "a61b69570bf33ed81ba1b6c43e634df5c3c89bcb9ac954b3b2c5f81b2060eb7d";
        for e in [EngineId::Strata, EngineId::PolyStrata, EngineId::Basalt] {
            // the digest the engine ran, and the same file after the 2026-12-07 MTP re-upload, are both the verified file
            for s in [sha, updated] {
                let r = judge_qwen_engines(e, "qwen4exp", Some(s), &hw);
                assert_eq!(r.verdict, Verdict::Runnable, "{e:?}");
                assert!(r.verified, "{e:?}");
                assert!(!r.experimental, "no engine is experimental any more");
            }
            let r = judge_qwen_engines(e, "qwen4exp", Some(updated), &hw);
            assert!(r.reasons.join(" ").contains("re-uploaded on 2026-12-07"), "{:?}", r.reasons);
            let other = judge_qwen_engines(e, "qwen4exp", Some("00"), &hw);
            assert_eq!(other.verdict, Verdict::Runnable, "another file set is offered, not refused");
            assert!(!other.verified);
            assert!(other.reasons[0].contains("only been verified with") && other.reasons[0].contains("engine decides"), "{:?}", other.reasons);
            let llama_like = judge_qwen_engines(e, "llama", None, &hw);
            assert_eq!(llama_like.verdict, Verdict::Runnable, "another architecture is offered too");
        }
        // native pack is verified for Strata only
        let pack = "38360e9a979b538e88f13b9225b635a2db817d5f8a2db7a6fbdb3d6922cb4e3b";
        assert!(judge_qwen_engines(EngineId::Strata, "qwen4exp", Some(pack), &hw).verified);
        assert!(!judge_qwen_engines(EngineId::PolyStrata, "qwen4exp", Some(pack), &hw).verified);
        let r = judge_qwen_engines(EngineId::Strata, "qwen4exp", Some(sha), &Hardware::new(16.0, 32.0));
        assert_eq!(r.verdict, Verdict::Runnable, "file evidence is independent of CUDA detection");
        hw.compute_capability = Some((8, 9));
        let r = judge_qwen_engines(EngineId::Basalt, "qwen4exp", Some(sha), &hw);
        assert!(matches!(r.verdict, Verdict::Unsupported { cause: Cause::Hardware, .. }));
    }

    #[test]
    fn safetensors_verdicts() {
        use crate::hfconfig::HfConfig;
        let c = HfConfig::parse(br#"{"model_type":"qwen3_moe","architectures":["Qwen3MoeForCausalLM"]}"#).unwrap();
        let r = judge_safetensors(&c, 5, None);
        assert!(matches!(r.verdict, Verdict::NeedsConversion { .. }));
        let c = HfConfig::parse(br#"{"model_type":"zzz","architectures":["ZzzForCausalLM"]}"#).unwrap();
        assert!(matches!(judge_safetensors(&c, 0, None).verdict, Verdict::Unsupported { cause: Cause::Architecture, .. }));
        let c = HfConfig::parse(br#"{"model_type":"llama","quantization_config":{"quant_method":"gptq","bits":4}}"#).unwrap();
        assert!(matches!(judge_safetensors(&c, 0, None).verdict, Verdict::Unsupported { cause: Cause::Files, .. }));
    }
}
