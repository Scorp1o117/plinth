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
         RTX 5070 Ti with 16 GB video memory and 32 GB RAM. Any other model is refused before the engine starts."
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

fn mib(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// Is this the verified GGUF file set? `Err` holds a plain sentence for the user.
///
/// The check is by header (architecture `qwen4exp`) and exact file sizes. It does not hash the
/// 36 GB; the pinned hashes are used when a stamp is written or checked.
pub fn check_gguf(engine: &str, model: &ModelFiles) -> Result<(), String> {
    let arch = model.facts.architecture.as_deref().unwrap_or("unknown");
    if model.shards.first().is_some_and(|p| is_strata_native(p)) {
        return Err(format!(
            "{engine} reads the GGUF files of {MODEL}; this is a Strata native pack. Use the Strata engine for it."
        ));
    }
    if arch != "qwen4exp" {
        return Err(format!(
            "{engine} has only been verified with {MODEL} from SC117, whose file says its architecture is \"qwen4exp\". \
             This file says \"{arch}\", so it is not supported here. Use llama.cpp for other models."
        ));
    }
    let sizes_ok = model.shards.len() == GGUF_SHARDS.len()
        && model.shards.iter().zip(GGUF_SHARDS.iter()).all(|(p, pin)| std::fs::metadata(p).is_ok_and(|m| m.len() == pin.size));
    if !sizes_ok {
        return Err(format!(
            "This looks like a Qwen4 model, but {engine} has only been verified with the {MODEL} UD-Q4_K_XL files from SC117 \
             (2 parts, {} and {}). Other quantizations and other builds of the model were not tested.",
            mib(GGUF_SHARDS[0].size),
            mib(GGUF_SHARDS[1].size)
        ));
    }
    Ok(())
}

pub fn is_strata_native(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("strata"))
}

/// Is this the verified native Strata pack (Compact + PLE Q4)? `shards` = [pack, ple];
/// `companions` = the four tokenizer files.
pub fn check_native(model: &ModelFiles) -> Result<(), String> {
    let pack = model.shards.first().ok_or("no model file")?;
    let name = pack.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if !is_strata_native(pack) {
        return Err("The Strata native route needs a .strata pack file.".into());
    }
    if name != NATIVE_PACK.file_name() {
        return Err(format!(
            "Strata has only been verified with the Compact pack of {MODEL} from SC117 ({}). \"{name}\" is a different pack \
             (the Balanced and Ultra packs need more video memory and were not tested).",
            NATIVE_PACK.file_name()
        ));
    }
    let want = [(pack.as_path(), &NATIVE_PACK), (model.shards.get(1).map(|p| p.as_path()).unwrap_or(Path::new("")), &NATIVE_PLE)];
    for (p, pin) in want {
        match std::fs::metadata(p) {
            Ok(m) if m.len() == pin.size => {}
            Ok(m) => {
                return Err(format!(
                    "{} is {} bytes but the verified file is {} bytes; it was probably not downloaded completely or is a different release.",
                    p.display(),
                    m.len(),
                    pin.size
                ))
            }
            Err(_) => return Err(format!("{} is missing ({} from the same SC117 repository is needed next to the pack).", p.display(), pin.file_name())),
        }
    }
    if model.companions.len() != NATIVE_TOKENIZER.len() {
        return Err("The four tokenizer files (tokenizer.json, tokenizer_config.json, chat_template.jinja, generation_config.json) are needed.".into());
    }
    for (p, pin) in model.companions.iter().zip(NATIVE_TOKENIZER.iter()) {
        if p.file_name() != Some(std::ffi::OsStr::new(pin.file_name())) || std::fs::metadata(p).map(|m| m.len()).ok() != Some(pin.size) {
            return Err(format!("{} is not the tokenizer file published with this pack ({}, {} bytes).", p.display(), pin.file_name(), pin.size));
        }
    }
    Ok(())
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
    Support { level, reasons }
}

/// Plain-language answer to "can this engine run this model on this PC?".
pub fn model_support(engine: &str, base: Support, model_check: Result<(), String>) -> Support {
    match model_check {
        Ok(()) => {
            let mut s = base;
            s.reasons.push(format!("This is the verified {MODEL} file set."));
            s
        }
        Err(why) => Support { level: SupportLevel::Unsupported, reasons: vec![why, format!("(Checked for {engine}.)")] },
    }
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
    fn another_architecture_gets_a_plain_refusal() {
        let m = model("llama", vec![PathBuf::from("a.gguf")]);
        let e = check_gguf("PolyStrata", &m).unwrap_err();
        assert!(e.contains("only been verified with Qwen4-35B-A3B"), "{e}");
        assert!(e.contains("\"llama\""), "{e}");
        assert!(e.contains("llama.cpp"), "{e}");
    }

    #[test]
    fn qwen4_with_other_sizes_is_refused_as_untested_quantization() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a-00001-of-00002.gguf");
        std::fs::write(&a, b"x").unwrap();
        let m = model("qwen4exp", vec![a.clone(), a]);
        let e = check_gguf("Basalt", &m).unwrap_err();
        assert!(e.contains("UD-Q4_K_XL") && e.contains("Other quantizations"), "{e}");
    }

    #[test]
    fn a_strata_pack_is_refused_by_gguf_engines() {
        let m = model("qwen4exp", vec![PathBuf::from("x.strata")]);
        assert!(check_gguf("PolyStrata", &m).unwrap_err().contains("Strata native pack"));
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
