//! Which engine Plinth recommends for a model on this PC, and in what order.
//!
//! One function every place that chooses an engine uses: `plinth run` without `--engine`, `plinth models fit`, the gateway's
//! auto-load, the desktop's model cards, its prepare screen and Studio. The rule is the owner's:
//!
//! * **RTX 50** (an NVIDIA card that reports compute capability 12.x): Basalt, PolyStrata, Strata, llama.cpp.
//! * **Any other NVIDIA card**: PolyStrata, Strata, llama.cpp.
//! * **No NVIDIA card**: llama.cpp.
//!
//! llama.cpp is always the last fallback, and the only choice when nothing above can run the model here. A compute
//! capability that cannot be read is not an RTX 50.
//!
//! An entry is kept only while the engine can run the model on this PC: the engine's own [`probe_model`] answer (its hard
//! requirements — an NVIDIA card, video memory, a driver, a compute capability — and the file format it reads) and the
//! architecture its kernels were built for. A model outside an engine's verified set is a *warning* (the entry stays, with
//! the warning in [`EngineChoice::support`]); a model an engine has no route for at all is left out. The caller's explicit
//! choice always wins: this order decides the default and how the choices are listed, never a choice already made.
//!
//! [`probe_model`]: crate::adapter::EngineAdapter::probe_model

use plinth_core::msg::{Code, Coded};

use crate::hardware::{GpuVendor, HardwareFacts};
use crate::qwen4;
use crate::types::{EngineId, ModelFiles, Support, SupportLevel};

/// What the order needs to know about the model: the architecture its file declares, and whether it is a Strata native pack.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelShape {
    pub architecture: Option<String>,
    /// The first file is a `.strata` pack: only Strata reads it.
    pub native_pack: bool,
    /// The first file is the native Basalt `.basalt` pack: only Basalt reads it.
    pub basalt_pack: bool,
}

impl ModelShape {
    pub fn of(model: &ModelFiles) -> ModelShape {
        ModelShape {
            architecture: model.facts.architecture.clone(),
            native_pack: model.shards.first().is_some_and(|p| qwen4::is_strata_native(p)),
            basalt_pack: model.shards.first().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("basalt"))),
        }
    }

    /// A GGUF of the one family Strata, PolyStrata and Basalt were built for (`qwen4exp`).
    pub fn qwen4(&self) -> bool {
        !self.native_pack && !self.basalt_pack && self.architecture.as_deref() == Some(qwen4::ARCH)
    }
}

/// The seat an engine takes in the order, which is also the reason it is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// An engine that needs the RTX 50's own instructions.
    Rtx50,
    /// An engine that runs on this PC's (non-RTX-50) NVIDIA card.
    Nvidia,
    /// llama.cpp, the last fallback: any graphics card, or the processor alone.
    Fallback,
}

/// One engine of the order, with why it is there and what its adapter said about this model on this PC.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EngineChoice {
    pub engine: EngineId,
    pub tier: Tier,
    /// A short sentence for the row (`msg.engine_choice_*`), in the reader's language.
    pub reason: Coded,
    pub level: SupportLevel,
    /// The adapter's full answer: its reasons, and the warnings that leave the entry in place.
    pub support: Support,
}

impl EngineChoice {
    pub fn fallback(&self) -> bool {
        self.tier == Tier::Fallback
    }
}

/// True when [`HardwareFacts::primary_gpu`] is an NVIDIA card reporting compute capability 12.x (Blackwell, the RTX 50
/// family). A card whose compute capability could not be read is not an RTX 50.
pub fn is_rtx50(hw: &HardwareFacts) -> bool {
    hw.primary_gpu()
        .filter(|g| g.vendor == GpuVendor::Nvidia)
        .and_then(|g| g.compute_capability)
        .is_some_and(|(major, _)| major == 12)
}

/// The engines Plinth offers for this model on this PC, best first, llama.cpp last.
///
/// `support` is each engine's [`probe_model`](crate::adapter::EngineAdapter::probe_model) answer for this model and this
/// PC. An engine whose answer is [`SupportLevel::Unsupported`] is not in the list; an engine that would only warn stays,
/// with the warning.
pub fn engine_order(hw: &HardwareFacts, shape: &ModelShape, support: &dyn Fn(EngineId) -> Support) -> Vec<EngineChoice> {
    seats(hw)
        .iter()
        .filter(|(engine, _)| reads(*engine, shape))
        .filter_map(|(engine, tier)| {
            let s = support(*engine);
            (s.level != SupportLevel::Unsupported).then(|| EngineChoice { engine: *engine, tier: *tier, reason: reason(*engine), level: s.level, support: s })
        })
        .collect()
}

/// The engine the order recommends: the first entry. `None` when nothing can run this model here.
pub fn recommended(hw: &HardwareFacts, shape: &ModelShape, support: &dyn Fn(EngineId) -> Support) -> Option<EngineChoice> {
    engine_order(hw, shape, support).into_iter().next()
}

/// The entry after `after`, when a start with it failed and the next engine is to be offered. `None` when `after` is the
/// last one (or is not in the order at all).
pub fn next_after(order: &[EngineChoice], after: EngineId) -> Option<&EngineChoice> {
    let i = order.iter().position(|c| c.engine == after)?;
    order.get(i + 1)
}

/// [`engine_order`] with each engine's own answer taken from the adapters the caller can build (`probe_model` of this model on
/// this PC). An engine whose adapter cannot be built here is left out, except llama.cpp: a caller whose adapter builder only knows
/// the three specialists still has the general GGUF engine as the last fallback (the order's own rule), never as a refusal.
pub fn engine_order_with(hw: &HardwareFacts, model: &ModelFiles, adapter_of: &dyn Fn(EngineId) -> Option<std::sync::Arc<dyn crate::adapter::EngineAdapter>>) -> Vec<EngineChoice> {
    let shape = ModelShape::of(model);
    let support = |id: EngineId| {
        if let Some(a) = adapter_of(id) {
            return a.probe_model(model, hw);
        }
        if id == EngineId::LlamaCpp {
            return Support { level: SupportLevel::Recommended, reasons: vec!["llama.cpp runs most GGUF models.".into()], warnings: Vec::new() };
        }
        Support { level: SupportLevel::Unsupported, reasons: vec![format!("{} cannot be loaded on this PC.", id.label())], warnings: Vec::new() }
    };
    engine_order(hw, &shape, &support)
}

/// The engines of `order` a request may start *now*: their plan has nothing left to make (no conversion, no missing file), the
/// same rule [`crate::fit`] turns into `needs_preparation`. A request never converts, so these are the only candidates for it.
pub fn startable_now(
    order: &[EngineChoice],
    model: &ModelFiles,
    opts: &crate::types::LaunchOptions,
    adapter_of: &dyn Fn(EngineId) -> Option<std::sync::Arc<dyn crate::adapter::EngineAdapter>>,
) -> Vec<EngineId> {
    order
        .iter()
        .filter(|c| {
            adapter_of(c.engine).is_some_and(|a| match a.plan(model, opts) {
                Ok(p) => p.extra_disk_bytes == 0 && p.derived.as_ref().map_or(true, |d| d.state == "ready"),
                Err(_) => false,
            })
        })
        .map(|c| c.engine)
        .collect()
}

/// The first entry a start that may not convert (a request through the gateway, a "does it fit now?" question) can use:
/// `ready` is true for an engine whose plan has nothing left to make. `None` when every entry would have to convert first.
pub fn first_ready<'a>(order: &'a [EngineChoice], ready: impl Fn(EngineId) -> bool) -> Option<&'a EngineChoice> {
    order.iter().find(|c| ready(c.engine))
}

/// The seats of the rule on this PC, best first, llama.cpp last.
fn seats(hw: &HardwareFacts) -> &'static [(EngineId, Tier)] {
    if is_rtx50(hw) {
        &[
            (EngineId::Basalt, Tier::Rtx50),
            (EngineId::Polystrata, Tier::Rtx50),
            (EngineId::Strata, Tier::Rtx50),
            (EngineId::LlamaCpp, Tier::Fallback),
        ]
    } else if hw.gpus.iter().any(|g| g.vendor == GpuVendor::Nvidia) {
        &[(EngineId::Polystrata, Tier::Nvidia), (EngineId::Strata, Tier::Nvidia), (EngineId::LlamaCpp, Tier::Fallback)]
    } else {
        &[(EngineId::LlamaCpp, Tier::Fallback)]
    }
}

/// Whether the engine has a route for this model at all (format and the architecture its kernels were built for). This is
/// the support the engine really has, not the file set it was verified on: another quant of the same architecture stays
/// in the list as a warning.
fn reads(engine: EngineId, shape: &ModelShape) -> bool {
    match engine {
        EngineId::LlamaCpp => !shape.native_pack && !shape.basalt_pack,
        EngineId::Strata => shape.native_pack || shape.qwen4(),
        EngineId::Polystrata => shape.qwen4(),
        EngineId::Basalt => shape.basalt_pack || shape.qwen4(),
    }
}

fn reason(engine: EngineId) -> Coded {
    Coded::new(match engine {
        EngineId::Basalt => Code::EngineChoiceBasalt,
        EngineId::Polystrata => Code::EngineChoicePolystrata,
        EngineId::Strata => Code::EngineChoiceStrata,
        EngineId::LlamaCpp => Code::EngineChoiceFallback,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::GgufFacts;
    use crate::hardware::GpuFacts;
    use std::path::PathBuf;

    /// An RTX 5070 Ti as the preview and a real start read it.
    fn rtx5070ti() -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts {
                name: "NVIDIA GeForce RTX 5070 Ti".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 16_303,
                vram_free_mib: Some(14_155),
                compute_capability: Some((12, 0)),
                driver_version: Some("621.47".into()),
            }],
            ram_total_bytes: 33_929_129_984,
            ram_free_bytes: Some(14_275_444_736),
        }
    }

    fn with_gpu(mut hw: HardwareFacts, g: GpuFacts) -> HardwareFacts {
        hw.gpus = vec![g];
        hw
    }

    fn rtx4090() -> HardwareFacts {
        with_gpu(
            rtx5070ti(),
            GpuFacts {
                name: "NVIDIA GeForce RTX 4090".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 24_563,
                vram_free_mib: Some(22_000),
                compute_capability: Some((8, 9)),
                driver_version: Some("621.47".into()),
            },
        )
    }

    fn radeon() -> HardwareFacts {
        with_gpu(
            rtx5070ti(),
            GpuFacts {
                name: "AMD Radeon RX 7900 XTX".into(),
                vendor: GpuVendor::Amd,
                vram_total_mib: 24_576,
                vram_free_mib: Some(20_000),
                compute_capability: None,
                driver_version: None,
            },
        )
    }

    fn qwen4_gguf() -> ModelShape {
        ModelShape { architecture: Some(qwen4::ARCH.into()), native_pack: false, basalt_pack: false }
    }

    fn native_pack() -> ModelShape {
        ModelShape { architecture: Some(qwen4::ARCH.into()), native_pack: true, basalt_pack: false }
    }

    fn generic_gguf() -> ModelShape {
        ModelShape { architecture: Some("llama".into()), native_pack: false, basalt_pack: false }
    }

    fn basalt_pack() -> ModelShape {
        ModelShape { architecture: Some(qwen4::ARCH.into()), native_pack: false, basalt_pack: true }
    }

    /// What the real adapters answer, without a library: the three Qwen4 engines only on an RTX 50 for the verified
    /// model, llama.cpp everywhere (its own level differs by backend, never Unsupported).
    fn support_on<'a>(hw: &'a HardwareFacts, shape: &'a ModelShape) -> impl Fn(EngineId) -> Support + 'a {
        move |id| match id {
            EngineId::LlamaCpp => Support { level: SupportLevel::Recommended, reasons: vec!["llama.cpp runs most GGUF models.".into()], warnings: Vec::new() },
            _ => {
                let has_card = hw.gpus.iter().any(|g| g.vendor == GpuVendor::Nvidia);
                let cc_ok = hw.primary_gpu().and_then(|g| g.compute_capability).is_some_and(|(m, _)| m == 12);
                let needs_rtx = id == EngineId::Basalt;
                if !has_card || (needs_rtx && !cc_ok) || (!shape.qwen4() && !shape.native_pack && !shape.basalt_pack) {
                    Support { level: SupportLevel::Unsupported, reasons: vec![format!("{} cannot run this.", id.label())], warnings: Vec::new() }
                } else {
                    Support { level: SupportLevel::Works, reasons: vec![format!("{} can run this.", id.label())], warnings: Vec::new() }
                }
            }
        }
    }

    fn ids(order: &[EngineChoice]) -> Vec<&'static str> {
        order.iter().map(|c| c.engine.as_str()).collect()
    }

    #[test]
    fn an_rtx50_takes_basalt_polystrata_strata_then_llama_cpp() {
        let hw = rtx5070ti();
        let shape = qwen4_gguf();
        let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
        assert_eq!(ids(&order), ["basalt", "polystrata", "strata", "llama_cpp"]);
        assert!(order[..3].iter().all(|c| c.tier == Tier::Rtx50));
        assert!(order[3].fallback(), "llama.cpp is the fallback");
        assert_eq!(order[0].reason.code, Code::EngineChoiceBasalt);
        assert_eq!(order[3].reason.code, Code::EngineChoiceFallback);
        assert_eq!(recommended(&hw, &shape, &support_on(&hw, &shape)).map(|c| c.engine), Some(EngineId::Basalt));
    }

    #[test]
    fn another_nvidia_card_takes_polystrata_strata_then_llama_cpp() {
        let hw = rtx4090();
        let shape = qwen4_gguf();
        let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
        assert_eq!(ids(&order), ["polystrata", "strata", "llama_cpp"]);
        assert!(order[..2].iter().all(|c| c.tier == Tier::Nvidia));
    }

    #[test]
    fn no_nvidia_card_takes_llama_cpp_only() {
        let hw = radeon();
        let shape = qwen4_gguf();
        let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
        assert_eq!(ids(&order), ["llama_cpp"]);
        assert!(order[0].fallback());
    }

    #[test]
    fn an_unknown_compute_capability_is_not_an_rtx50() {
        let mut g = rtx5070ti().gpus.remove(0);
        g.compute_capability = None;
        let hw = with_gpu(rtx5070ti(), g);
        assert!(!is_rtx50(&hw), "a capability nobody could read is not 12.x");
        let shape = qwen4_gguf();
        // with the real gates Basalt is refused for it, and the order starts at PolyStrata
        let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
        assert_eq!(ids(&order), ["polystrata", "strata", "llama_cpp"]);
    }

    #[test]
    fn a_generic_gguf_is_llama_cpp_only_on_any_card() {
        for hw in [rtx5070ti(), rtx4090(), radeon()] {
            let shape = generic_gguf();
            let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
            assert_eq!(ids(&order), ["llama_cpp"], "{}", hw.primary_gpu().map_or("no card".into(), |g| g.name.clone()));
        }
    }

    #[test]
    fn a_native_pack_is_strata_only() {
        for hw in [rtx5070ti(), rtx4090()] {
            let shape = native_pack();
            let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
            assert_eq!(ids(&order), ["strata"], "llama.cpp cannot read a .strata pack");
        }
    }

    #[test]
    fn a_native_basalt_pack_is_basalt_only_and_only_on_an_rtx50() {
        let hw = rtx5070ti();
        let shape = basalt_pack();
        let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
        assert_eq!(ids(&order), ["basalt"], "only Basalt reads a .basalt pack, and only on an RTX 50");
        assert!(order[0].tier == Tier::Rtx50);
        for hw in [rtx4090(), radeon()] {
            let shape = basalt_pack();
            let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
            assert!(order.is_empty(), "no engine on this PC can read the native Basalt pack: {:?}", ids(&order));
        }
        // the shape reads the file, not the name: architecture qwen4exp with a .basalt first file is the pack, not a GGUF
        let model = ModelFiles { name: "m".into(), shards: vec![PathBuf::from(r"D:\m\p.basalt")], total_bytes: 1, facts: GgufFacts { architecture: Some(qwen4::ARCH.into()), ..Default::default() }, companions: vec![] };
        let shape = ModelShape::of(&model);
        assert!(shape.basalt_pack && !shape.qwen4() && !shape.native_pack);
        assert!(reads(EngineId::Basalt, &shape));
        for id in [EngineId::LlamaCpp, EngineId::Strata, EngineId::Polystrata] {
            assert!(!reads(id, &shape), "{} must not take a .basalt pack", id.as_str());
        }
    }

    #[test]
    fn an_unsupported_engine_is_left_out_and_the_rest_keeps_its_order() {
        let hw = rtx5070ti();
        let shape = qwen4_gguf();
        let support = |id: EngineId| match id {
            EngineId::Polystrata => Support { level: SupportLevel::Unsupported, reasons: vec!["needs 30 GB of RAM".into()], warnings: Vec::new() },
            other => support_on(&hw, &shape)(other),
        };
        let order = engine_order(&hw, &shape, &support);
        assert_eq!(ids(&order), ["basalt", "strata", "llama_cpp"]);
    }

    #[test]
    fn a_warning_keeps_the_entry() {
        let hw = rtx5070ti();
        let shape = qwen4_gguf();
        let support = |id: EngineId| {
            let mut s = support_on(&hw, &shape)(id);
            if id == EngineId::Basalt {
                s.warnings.push("Only verified with Qwen4-35B-A3B: these files are another quantization.".into());
            }
            s
        };
        let order = engine_order(&hw, &shape, &support);
        assert_eq!(order[0].engine, EngineId::Basalt, "a warning does not remove an engine");
        assert_eq!(order[0].support.warnings.len(), 1);
    }

    #[test]
    fn the_offer_after_a_failed_start_is_the_next_entry() {
        let hw = rtx5070ti();
        let shape = qwen4_gguf();
        let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
        assert_eq!(next_after(&order, EngineId::Basalt).map(|c| c.engine), Some(EngineId::Polystrata));
        assert_eq!(next_after(&order, EngineId::Strata).map(|c| c.engine), Some(EngineId::LlamaCpp));
        assert_eq!(next_after(&order, EngineId::LlamaCpp).map(|c| c.engine), None, "llama.cpp is the last offer");
        assert_eq!(next_after(&order, EngineId::Strata).map(|c| c.fallback()), Some(true));
    }

    #[test]
    fn a_start_that_may_not_convert_skips_an_engine_that_would() {
        let hw = rtx5070ti();
        let shape = qwen4_gguf();
        let order = engine_order(&hw, &shape, &support_on(&hw, &shape));
        let ready = |id: EngineId| id == EngineId::LlamaCpp;
        assert_eq!(first_ready(&order, ready).map(|c| c.engine), Some(EngineId::LlamaCpp));
        assert_eq!(first_ready(&order, |_| false).map(|c| c.engine), None);
        assert_eq!(first_ready(&order, |_| true).map(|c| c.engine), Some(EngineId::Basalt));
    }

    #[test]
    fn the_order_reads_the_model_file_set_it_is_given() {
        // ModelShape::of reads the same two facts the order uses
        let gguf = ModelFiles { name: "m".into(), shards: vec![PathBuf::from("m.gguf")], total_bytes: 0, facts: GgufFacts { architecture: Some(qwen4::ARCH.into()), ..Default::default() }, companions: vec![] };
        assert_eq!(ModelShape::of(&gguf), qwen4_gguf());
        let pack = ModelFiles { shards: vec![PathBuf::from("m.strata")], facts: GgufFacts { architecture: Some(qwen4::ARCH.into()), ..Default::default() }, ..gguf.clone() };
        assert_eq!(ModelShape::of(&pack), native_pack());
    }
}
