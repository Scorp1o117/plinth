//! What the Strata, PolyStrata and Basalt adapters were verified with.
//!
//! These three engines were proven only on one model family: Qwen4-35B-A3B from SC117 (the
//! "abliterated" release), on one PC (RTX 5070 Ti with 16 GB video memory, 32 GB RAM). This module
//! pins the exact files (name, size, SHA-256 as published on the Hugging Face repositories, copied
//! from the prototype's `manifest.json`) and turns "this is some other model" into a plain-language
//! answer instead of a crash inside the engine.

use std::path::Path;

use plinth_core::fingerprint::SourceInput;

use crate::hardware::{GpuVendor, HardwareFacts};
use crate::types::{ModelFiles, Support, SupportLevel};

pub const MODEL: &str = "Qwen4-35B-A3B";

/// A published file: its path in the repository, size and SHA-256.
#[derive(Debug, Clone, Copy)]
pub struct Pinned {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

impl Pinned {
    pub fn file_name(&self) -> &'static str {
        self.name.rsplit('/').next().unwrap_or(self.name)
    }
}

/// SC117/Qwen4-35B-A3B-abliterated-UD-GGUF, revision e37cb4dda0a1, tier UD-Q4_K_XL.
pub const GGUF_SHARDS: [Pinned; 2] = [
    Pinned {
        name: "UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf",
        size: 24_719_106_144,
        sha256: "aeb7f031efa5863aca942640c14a20c7d4f3402970ab72c33ddb4b94426cf511",
    },
    Pinned {
        name: "UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00002-of-00002.gguf",
        size: 11_520_258_240,
        sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
    },
];

/// SC117/Qwen4-35B-A3B-abliterated-Strata, revision 351f55eaa072: Compact pack, PLE Q4 table and
/// the four tokenizer files the Strata control server converts.
pub const NATIVE_PACK: Pinned = Pinned {
    name: "Qwen4-35B-A3B-Compact-abliterated.strata",
    size: 11_489_329_152,
    sha256: "38360e9a979b538e88f13b9225b635a2db817d5f8a2db7a6fbdb3d6922cb4e3b",
};
pub const NATIVE_PLE: Pinned = Pinned {
    name: "Qwen4-35B-A3B-PLE-Q4.gguf",
    size: 11_520_226_288,
    sha256: "2d98fe1c307fa80497dfc5e10ac47afddee0154a210f420431fe51831cda2c60",
};
pub const NATIVE_TOKENIZER: [Pinned; 4] = [
    Pinned {
        name: "tokenizer/chat_template.jinja",
        size: 11_897,
        sha256: "33d8fe1cbc49b3320af4afe54b00b9cb14dbf26745e2284fa601bbf46eb958e0",
    },
    Pinned {
        name: "tokenizer/generation_config.json",
        size: 201,
        sha256: "fd7aeda4b1c5c23c80381ab32a06bde66a1da9a0266a3ae75eff7395c83a09fc",
    },
    Pinned {
        name: "tokenizer/tokenizer.json",
        size: 13_305_274,
        sha256: "acfb8b5f1aefe5b6705cb33f4bd82e0525efcd6c26658f26a15397696983262e",
    },
    Pinned {
        name: "tokenizer/tokenizer_config.json",
        size: 8_645,
        sha256: "316eca8075beddb07a7b31357de252d0a208b9e550d44ec723459e46c8dafda9",
    },
];

/// What the headers of the pinned GGUF files say (read from the files of SC117): 41 blocks (40 layers and one next-token layer) and a
/// full-attention interval of 4. A stamp names these files by hash, so the answer to "can this Basalt build run them" can be given
/// without a path; the plan reads the real header of the file it is given as well.
pub const PINNED_BLOCK_COUNT: u64 = 41;
pub const PINNED_ATTENTION_INTERVAL: u64 = 4;
/// `qwen4exp.nextn_predict_layers` of the pinned files: the last block (blk.40) is the next-token (MTP) block, not part of the trunk.
pub const PINNED_NEXTN_LAYERS: u64 = 1;
/// The routed-expert tensor types of the pinned files, read from their headers: (first layer, last layer, gate, up, down) as ggml
/// type ids (12 Q4_K, 13 Q5_K, 14 Q6_K). Layer 40 is the next-token block.
pub const PINNED_EXPERT_TYPES: [(u64, u64, u32, u32, u32); 4] = [(0, 15, 12, 12, 13), (16, 23, 12, 12, 14), (24, 39, 13, 13, 14), (40, 40, 13, 13, 13)];

/// [`PINNED_EXPERT_TYPES`] per layer: (layer, gate, up, down).
pub fn pinned_expert_types() -> Vec<(u64, u32, u32, u32)> {
    PINNED_EXPERT_TYPES.iter().flat_map(|&(a, b, g, u, d)| (a..=b).map(move |l| (l, g, u, d))).collect()
}

/// One sentence every probe starts its reasons with.
pub fn scope_sentence(engine: &str, what: &str) -> String {
    format!(
        "{engine} has only been verified with one model: {MODEL} from SC117 ({what}), on an NVIDIA \
         RTX 5070 Ti with 16 GB video memory and 32 GB RAM. Any other model is tried as well; Plinth \
         warns first and the engine decides."
    )
}

/// Source entries for a stamp: the two UD-Q4_K_XL shards, by their pinned hashes.
pub fn gguf_sources() -> Vec<SourceInput> {
    GGUF_SHARDS
        .iter()
        .enumerate()
        .map(|(i, p)| SourceInput::new(format!("weights:shard-{}", i + 1), p.sha256))
        .collect()
}

/// Is this exactly the verified GGUF file set (two parts, their published sizes)? Header-level and
/// cheap; the published hashes are checked by a conversion's own source check.
pub fn is_pinned_set(model: &ModelFiles) -> bool {
    model.shards.len() == GGUF_SHARDS.len()
        && model.shards.iter().zip(GGUF_SHARDS.iter()).all(|(p, pin)| std::fs::metadata(p).is_ok_and(|m| m.len() == pin.size))
}

fn mib(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// A stable 64-hex identity for a model file that has no published hash: its path, size and
/// modification time. A plan can be drawn without hashing tens of GB first, and a changed file
/// changes the identity.
pub fn file_identity(p: &Path) -> String {
    let meta = std::fs::metadata(p).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    plinth_core::hash::sha256_bytes(format!("{}|{size}|{mtime}", p.to_string_lossy().to_lowercase()).as_bytes())
}

/// The identity of a conversion's model inputs. The verified set keeps its two published hashes, so
/// stamps and derived folders written before this stay valid; any other file is named by
/// [`file_identity`].
pub fn conversion_sources(model: &ModelFiles) -> Vec<SourceInput> {
    if is_pinned_set(model) {
        return gguf_sources();
    }
    model.shards.iter().enumerate().map(|(i, p)| SourceInput::new(format!("weights:shard-{}", i + 1), file_identity(p))).collect()
}

/// The files a conversion reads, with the published hash when they are the verified set. A file
/// without one is still checked to exist before a step reads it.
pub fn conversion_files(model: &ModelFiles) -> Vec<(String, std::path::PathBuf, Option<Pinned>)> {
    let pinned = is_pinned_set(model);
    model
        .shards
        .iter()
        .enumerate()
        .map(|(i, p)| (format!("weights:shard-{}", i + 1), p.clone(), pinned.then(|| GGUF_SHARDS[i])))
        .collect()
}

pub fn is_strata_native(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("strata"))
}

/// What a GGUF route cannot do at all: `Err` names the file. These are the checks that stay a
/// refusal, because the engine cannot be given a command for this file.
pub fn require_gguf(engine: &str, model: &ModelFiles) -> Result<(), String> {
    let Some(first) = model.shards.first() else {
        return Err(format!("{engine} needs a GGUF model file, and this model has none."));
    };
    if is_strata_native(first) {
        return Err(format!(
            "{engine} reads GGUF files, and {} is a Strata native pack, not a GGUF file. Use the Strata engine for it.",
            first.display()
        ));
    }
    Ok(())
}

/// Warnings for a GGUF file set outside the one the engine was verified with. Never a refusal: the
/// user may start anyway and the engine decides.
pub fn gguf_warnings(engine: &str, model: &ModelFiles) -> Vec<String> {
    if model.shards.is_empty() {
        return Vec::new();
    }
    let arch = model.facts.architecture.as_deref().unwrap_or("unknown");
    if arch != "qwen4exp" {
        return vec![format!(
            "Only verified with {MODEL} (its file says qwen4exp; this file says \"{arch}\"). {engine} may not \
             run this model: Plinth starts it anyway and shows the engine's own error if it cannot."
        )];
    }
    if !is_pinned_set(model) {
        return vec![format!(
            "Only verified with {MODEL}: the UD-Q4_K_XL files from SC117 (2 parts, {} and {}). These files are a \
             different size or quantization, so {engine} may not run them: Plinth starts it anyway and shows the \
             engine's own error if it cannot.",
            mib(GGUF_SHARDS[0].size),
            mib(GGUF_SHARDS[1].size)
        )];
    }
    Vec::new()
}

/// What the Strata native route cannot do at all: `Err` names the missing file. The control server
/// reads the pack, the PLE table next to it and the four tokenizer files.
pub fn native_requirement(model: &ModelFiles) -> Result<(), String> {
    let Some(pack) = model.shards.first() else {
        return Err("The Strata native route needs a .strata pack file, and this model has none.".into());
    };
    if !is_strata_native(pack) {
        return Err(format!("The Strata native route needs a .strata pack file, and {} is not one.", pack.display()));
    }
    let dir = pack.parent().unwrap_or(Path::new("."));
    let ple = model.shards.get(1).cloned().unwrap_or_else(|| dir.join(NATIVE_PLE.file_name()));
    if !ple.is_file() {
        return Err(format!("{} is missing: the Strata native route reads the PLE table next to the pack ({}, {}).", ple.display(), NATIVE_PLE.file_name(), mib(NATIVE_PLE.size)));
    }
    for pin in NATIVE_TOKENIZER.iter() {
        let want = pin.file_name();
        if !model.companions.iter().any(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some(want)) {
            return Err(format!(
                "{} is missing: the Strata control server reads the four tokenizer files of the pack (tokenizer/{want}).",
                dir.join("tokenizer").join(want).display()
            ));
        }
    }
    Ok(())
}

/// Warnings for a Strata native pack outside the one verified with this engine (pack name, file
/// sizes). Never a refusal.
pub fn native_warnings(model: &ModelFiles) -> Vec<String> {
    let Some(pack) = model.shards.first() else { return Vec::new() };
    let name = pack.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut details: Vec<String> = Vec::new();
    if name != NATIVE_PACK.file_name() {
        details.push(format!("\"{name}\" is a different Strata pack ({} is the verified one).", NATIVE_PACK.file_name()));
    }
    for (p, pin) in std::iter::once((pack.as_path(), &NATIVE_PACK)).chain(model.shards.iter().skip(1).map(|p| (p.as_path(), &NATIVE_PLE))) {
        if let Ok(m) = std::fs::metadata(p) {
            if m.len() != pin.size {
                details.push(format!("{} is {} bytes; the published file is {} bytes.", p.display(), m.len(), pin.size));
            }
        }
    }
    for (p, pin) in model.companions.iter().zip(NATIVE_TOKENIZER.iter()) {
        if p.file_name().and_then(|n| n.to_str()) != Some(pin.file_name()) || std::fs::metadata(p).map(|m| m.len()).ok() != Some(pin.size) {
            details.push(format!("{} is not the tokenizer file of the verified pack ({}).", p.display(), pin.file_name()));
        }
    }
    if details.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!(
        "Only verified with {MODEL}: one Strata Compact pack on one NVIDIA PC. Strata may not run this pack: \
         Plinth starts it anyway and shows the engine's own error if it cannot."
    )];
    out.extend(details);
    out
}

/// Where the tokenizer files of a native pack are expected: `<pack folder>/tokenizer/`.
pub fn native_model(pack: &Path) -> crate::Result<ModelFiles> {
    use crate::error::IoContext;
    let dir = pack.parent().unwrap_or(Path::new("."));
    let ple = dir.join(NATIVE_PLE.file_name());
    let facts = crate::gguf::read_facts(&ple)?;
    let pack_len = std::fs::metadata(pack).at(pack)?.len();
    let ple_len = std::fs::metadata(&ple).at(&ple)?.len();
    Ok(ModelFiles {
        name: pack.file_stem().and_then(|s| s.to_str()).unwrap_or("strata-model").to_string(),
        shards: vec![pack.to_path_buf(), ple],
        total_bytes: pack_len + ple_len,
        facts,
        companions: NATIVE_TOKENIZER.iter().map(|p| dir.join("tokenizer").join(p.file_name())).collect(),
    })
}

/// What the NVIDIA-only engines need from the PC.
pub struct Gate {
    pub engine: &'static str,
    /// Minimum video memory in MiB (what the verified run needed).
    pub min_vram_mib: u64,
    /// Minimum NVIDIA driver major version (the CUDA runtime the build ships needs it).
    pub min_driver: u32,
    /// Required compute capability major version, when the build was compiled for one family only.
    pub cc_major: Option<u32>,
    /// Minimum system RAM in bytes, if the engine keeps big tables there.
    pub min_ram_bytes: u64,
}

impl Gate {
    /// `Works` when everything fits; `Unsupported` with the reasons otherwise.
    pub fn check(&self, hw: &HardwareFacts) -> (SupportLevel, Vec<String>) {
        let mut why = Vec::new();
        let Some(gpu) = hw.gpus.iter().filter(|g| g.vendor == GpuVendor::Nvidia).max_by_key(|g| g.vram_total_mib) else {
            why.push(format!("{} needs an NVIDIA graphics card; none was found.", self.engine));
            return (SupportLevel::Unsupported, why);
        };
        let mut ok = true;
        if gpu.vram_total_mib < self.min_vram_mib {
            ok = false;
            why.push(format!(
                "{} needs about {} MiB of video memory (the verified run used that much); {} has {} MiB.",
                self.engine, self.min_vram_mib, gpu.name, gpu.vram_total_mib
            ));
        } else {
            why.push(format!("{} has {} MiB of video memory (needs {}).", gpu.name, gpu.vram_total_mib, self.min_vram_mib));
        }
        match gpu.driver_major() {
            Some(d) if d >= self.min_driver => why.push(format!("NVIDIA driver {} is new enough (needs {} or later).", gpu.driver_version.as_deref().unwrap_or("?"), self.min_driver)),
            Some(d) => {
                ok = false;
                why.push(format!("The NVIDIA driver is {d}.x; the CUDA 13 runtime of {} needs {} or later. Update the driver.", self.engine, self.min_driver));
            }
            None => {
                ok = false;
                why.push("The NVIDIA driver version could not be read, so CUDA 13 support cannot be confirmed.".into());
            }
        }
        if let Some(major) = self.cc_major {
            match gpu.compute_capability {
                Some((m, _)) if m == major => why.push(format!("The graphics card is compute capability {major}.x, which this build was compiled for.")),
                other => {
                    ok = false;
                    why.push(format!(
                        "This build was compiled only for compute capability {major}.x (RTX 50-series); this card is {}.",
                        other.map_or("unknown".to_string(), |c| format!("{}.{}", c.0, c.1))
                    ));
                }
            }
        }
        if self.min_ram_bytes > 0 && hw.ram_total_bytes > 0 && hw.ram_total_bytes < self.min_ram_bytes {
            ok = false;
            why.push(format!(
                "{} keeps a large table in RAM and needs at least {:.0} GB; this PC has {:.1} GB.",
                self.engine,
                self.min_ram_bytes as f64 / 1e9,
                hw.ram_total_bytes as f64 / 1e9
            ));
        }
        (if ok { SupportLevel::Works } else { SupportLevel::Unsupported }, why)
    }
}

/// Builds a [`Support`] whose first reason is the scope sentence.
pub fn support(level: SupportLevel, scope: String, mut reasons: Vec<String>) -> Support {
    reasons.insert(0, scope);
    Support { level, reasons, warnings: Vec::new() }
}

/// Plain-language answer to "can this engine run this model on this PC?". Warnings for a model outside
/// the verified set leave the level alone: the engine is still offered and decides at start.
pub fn model_support(mut base: Support, warnings: Vec<String>) -> Support {
    if warnings.is_empty() {
        base.reasons.push(format!("This is the verified {MODEL} file set."));
    }
    base.warnings.extend(warnings);
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::GgufFacts;
    use crate::hardware::GpuFacts;
    use std::path::PathBuf;

    fn model(arch: &str, shards: Vec<PathBuf>) -> ModelFiles {
        ModelFiles {
            name: "m".into(),
            shards,
            total_bytes: 0,
            facts: GgufFacts { architecture: Some(arch.into()), ..Default::default() },
            companions: vec![],
        }
    }

    #[test]
    fn another_architecture_gets_a_warning_not_a_refusal() {
        let m = model("llama", vec![PathBuf::from("a.gguf")]);
        assert!(require_gguf("PolyStrata", &m).is_ok());
        let w = gguf_warnings("PolyStrata", &m);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("Only verified with Qwen4-35B-A3B") && w[0].contains("may not run this model"), "{}", w[0]);
        assert!(w[0].contains("\"llama\""), "{}", w[0]);
    }

    #[test]
    fn qwen4_with_other_sizes_is_offered_with_the_file_set_warning() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a-00001-of-00002.gguf");
        std::fs::write(&a, b"x").unwrap();
        let m = model("qwen4exp", vec![a.clone(), a]);
        let w = gguf_warnings("Basalt", &m);
        assert!(w[0].contains("Only verified with Qwen4-35B-A3B") && w[0].contains("UD-Q4_K_XL"), "{}", w[0]);
    }

    #[test]
    fn a_strata_pack_is_refused_by_gguf_engines_and_the_file_is_named() {
        let m = model("qwen4exp", vec![PathBuf::from("x.strata")]);
        let e = require_gguf("PolyStrata", &m).unwrap_err();
        assert!(e.contains("Strata native pack") && e.contains("x.strata"), "{e}");
    }

    #[test]
    fn a_native_pack_without_its_ple_table_or_tokenizer_names_the_missing_file() {
        let t = tempfile::tempdir().unwrap();
        let pack = t.path().join("m.strata");
        std::fs::write(&pack, b"x").unwrap();
        let m = ModelFiles { name: "m".into(), shards: vec![pack.clone()], total_bytes: 1, facts: Default::default(), companions: vec![] };
        let e = native_requirement(&m).unwrap_err();
        assert!(e.contains("PLE") && e.contains(NATIVE_PLE.file_name()), "{e}");
        let ple = t.path().join(NATIVE_PLE.file_name());
        std::fs::write(&ple, b"x").unwrap();
        let m = ModelFiles { shards: vec![pack, ple], ..m };
        let e = native_requirement(&m).unwrap_err();
        assert!(e.contains("tokenizer/") && e.contains("is missing"), "{e}");
    }

    #[test]
    fn gate_explains_each_failure() {
        let gate = Gate { engine: "Basalt", min_vram_mib: 15_000, min_driver: 580, cc_major: Some(12), min_ram_bytes: 0 };
        let gpu = |name: &str, vram, cc, drv: &str| GpuFacts {
            name: name.into(),
            vendor: GpuVendor::Nvidia,
            vram_total_mib: vram,
            vram_free_mib: None,
            compute_capability: Some(cc),
            driver_version: Some(drv.into()),
        };
        let hw = |g| HardwareFacts { gpus: vec![g], ram_total_bytes: 32 << 30, ram_free_bytes: None };
        assert_eq!(gate.check(&hw(gpu("RTX 5070 Ti", 16303, (12, 0), "621.40"))).0, SupportLevel::Works);
        let (l, why) = gate.check(&hw(gpu("RTX 4090", 24564, (8, 9), "621.40")));
        assert_eq!(l, SupportLevel::Unsupported);
        assert!(why.join(" ").contains("compute capability 12.x"), "{why:?}");
        let (l, why) = gate.check(&hw(gpu("RTX 5070", 12288, (12, 0), "550.10")));
        assert_eq!(l, SupportLevel::Unsupported);
        let w = why.join(" ");
        assert!(w.contains("video memory") && w.contains("driver"), "{w}");
        assert_eq!(gate.check(&HardwareFacts::default()).0, SupportLevel::Unsupported);
    }
}
