//! Which engine Plinth recommends for a model on this PC, and in what order.
//!
//! One function every place that chooses an engine uses: `plinth run` without `--engine`, `plinth models fit`, the gateway's
//! auto-load, the desktop's model cards, its prepare screen and Studio. The order is a table of the card's class (see
//! [`HwClass`]) and of the model's family (see [`crate::families`]), and each entry carries the reason it is there, for this
//! card, in [`EngineChoice::reason`]:
//!
//! * **Blackwell** (compute capability 12.x, the RTX 50 family and RTX PRO Blackwell), plain GGUF: PolyStrata, Strata, Basalt
//!   (which converts the file into its own pack first, the slower path it documents), llama.cpp. Basalt's own `.basalt` pack:
//!   Basalt alone.
//! * **Ada and Ampere**: PolyStrata, Strata, llama.cpp. **Turing**: Strata, PolyStrata, llama.cpp.
//! * **Pascal and Volta** (and any card whose driver is older than CUDA 13's floor): Strata through its CUDA 12 package,
//!   PolyStrata listed with the reason it has no package for the card, llama.cpp.
//! * **AMD**: RDNA 3, RDNA 4 and the integrated parts are Strata then PolyStrata; RDNA 2 leads with llama.cpp and RDNA 1 with
//!   PolyStrata.
//! * **Intel Arc**: on a BMG-G31 card Strata through its SYCL package, llama.cpp; an Arc the package does not cover lists
//!   llama.cpp and then Strata with the reason it has no package for the card. An integrated Intel GPU, and a PC without one of
//!   these cards: llama.cpp alone.
//!
//! llama.cpp is always the last fallback, and the only choice when nothing above can run the model here. A compute
//! capability that cannot be read is not Blackwell, and a card whose family does not resolve keeps the engines listed with the
//! reason instead of dropping them.
//!
//! An entry is kept only while the engine can run the model on this PC: the engine's own [`probe_model`] answer (what its
//! Windows package needs — a card class, a driver, the file format). A model outside an engine's verified set — including one
//! of a family the engine's own documentation does not list — is a *warning* (the entry stays, with the warning in
//! [`EngineChoice::support`]); a file format no other engine reads (a `.basalt` pack off Blackwell, a `.strata` pack) is left
//! out by the adapter's own answer, never by Plinth's family table, which only decides the seat's reason. The caller's
//! explicit choice always wins: this order decides the default and how the choices are listed, never a choice already made.
//!
//! [`probe_model`]: crate::adapter::EngineAdapter::probe_model

use plinth_core::msg::{Code, Coded};

use crate::hardware::{GpuVendor, HardwareFacts};
use crate::hwclass::{AmdFamily, HwClass, IntelKind, NvidiaGen};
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
    /// The first file is a native NInfer `.ninfer` artifact: only NInfer reads it.
    pub ninfer_pack: bool,
}

impl ModelShape {
    pub fn of(model: &ModelFiles) -> ModelShape {
        ModelShape {
            architecture: model.facts.architecture.clone(),
            native_pack: model.shards.first().is_some_and(|p| qwen4::is_strata_native(p)),
            basalt_pack: model.shards.first().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("basalt"))),
            ninfer_pack: model.shards.first().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ninfer"))),
        }
    }

    /// Whether the engine documents this family ([`crate::families::reads`]): it decides only the seat's reason
    /// ([`Code::EngineChoiceUnlisted`]) now, never whether the engine is offered. Kept so the seat table can still
    /// say plainly that the engine does not list the family while the user is free to try it.
    pub fn listed(&self, engine: EngineId) -> bool {
        crate::families::reads(engine, self.architecture.as_deref().unwrap_or(""))
    }

    /// A GGUF of the one family Strata, PolyStrata and Basalt were built for (`qwen4exp`).
    pub fn qwen4(&self) -> bool {
        !self.native_pack && !self.basalt_pack && !self.ninfer_pack && self.architecture.as_deref() == Some(qwen4::ARCH)
    }
}

/// The seat an engine takes in the order, which is also the reason it is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier {
    /// An engine that needs the Blackwell (sm_120/sm_121) kernels only Basalt has.
    Blackwell,
    /// An engine that runs on this PC's NVIDIA card through its default CUDA package.
    Nvidia,
    /// An engine that needs the CUDA 12 package: Pascal and Volta, or any card on a driver older than 580.
    Cuda12,
    /// An engine that runs on this PC's AMD Radeon through a HIP package.
    Amd,
    /// An engine that runs on this PC's Intel Arc through the SYCL package.
    Intel,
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

/// True when [`HardwareFacts::primary_gpu`] is an NVIDIA Blackwell card (compute capability 12.x: the RTX 50 family,
/// RTX PRO Blackwell, the DGX Spark's sm_121). A card whose compute capability could not be read is not one.
pub fn is_blackwell(hw: &HardwareFacts) -> bool {
    hw.primary_gpu()
        .filter(|g| g.vendor == GpuVendor::Nvidia)
        .and_then(|g| g.compute_capability)
        .is_some_and(|(major, _)| major == 12)
}

/// The name this used to have, when "RTX 50" was the whole of Basalt's reach. Kept for callers that still say it.
pub fn is_rtx50(hw: &HardwareFacts) -> bool {
    is_blackwell(hw)
}

/// The engines Plinth offers for this model on this PC, best first, llama.cpp last.
///
/// `support` is each engine's [`probe_model`](crate::adapter::EngineAdapter::probe_model) answer for this model and this
/// PC. An engine whose answer is [`SupportLevel::Unsupported`] is not in the list; an engine that would only warn stays,
/// with the warning. The family table ([`ModelShape::listed`]) no longer removes an engine: a seat an engine does not list
/// the family for stays with [`Code::EngineChoiceUnlisted`] as its reason, so the choice is the user's and the engine's. What
/// the table still decides is the recommendation: a GGUF of a family no in-place specialist documents puts llama.cpp first,
/// because it reads that file without a conversion.
pub fn engine_order(hw: &HardwareFacts, shape: &ModelShape, support: &dyn Fn(EngineId) -> Support) -> Vec<EngineChoice> {
    let mut order: Vec<_> = seats(hw, shape)
        .into_iter()
        .filter(|s| reads(s.engine, shape))
        .map(|s| {
            let reason = if shape.ninfer_pack {
                Coded::new(Code::EngineChoiceNinfer)
            } else if shape.listed(s.engine) || s.engine == EngineId::LlamaCpp || shape.native_pack || shape.basalt_pack {
                s.reason
            } else {
                Coded::new(Code::EngineChoiceUnlisted).with("engine", s.engine.label().to_string())
            };
            Seat { reason, ..s }
        })
        .filter_map(|s| {
            let answer = support(s.engine);
            (answer.level != SupportLevel::Unsupported).then(|| EngineChoice { engine: s.engine, tier: s.tier, reason: s.reason, level: answer.level, support: answer })
        })
        .collect();
    // When no specialist that reads a GGUF in place documents this family, prefer reading it directly in llama.cpp over a
    // conversion (Basalt and Strata both convert a GGUF; PolyStrata does not). A native pack is the route for which its own
    // engine leads, and a specialist that does document the family keeps its seat ahead of llama.cpp: this prefers, it never
    // hides an engine.
    let direct_specialist = shape.listed(EngineId::Strata) || shape.listed(EngineId::Polystrata);
    if !shape.native_pack && !shape.basalt_pack && !shape.ninfer_pack && !direct_specialist {
        if let Some(llama) = order.iter().position(|c| c.engine == EngineId::LlamaCpp) {
            let l = order.remove(llama);
            order.insert(0, l);
        }
    }
    order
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
    hw: &HardwareFacts,
    adapter_of: &dyn Fn(EngineId) -> Option<std::sync::Arc<dyn crate::adapter::EngineAdapter>>,
) -> Vec<EngineId> {
    order
        .iter()
        .filter(|c| {
            adapter_of(c.engine).is_some_and(|a| match a.plan_for_hardware(model, opts, hw) {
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

/// The seats of the rule on this PC, best first, llama.cpp last, each with the reason it is there.
///
/// The order is a function of the card class ([`HwClass`]), never of the model: which file formats an engine can be
/// given at all is [`reads`]'s question, and which families its package documents only changes the seat's reason
/// ([`Code::EngineChoiceUnlisted`]). The final order prefers llama.cpp for a GGUF no specialist lists, because it can
/// read GGUF without conversion — it prefers, it never hides the specialists.
///
/// Two rules shape the list:
///
/// * an engine is in it only where its binaries have kernels for the card (Basalt on Blackwell alone);
/// * an engine with no Windows package for the card stays in it, with a plain reason, rather than disappearing
///   ([`Code::EngineChoiceNoPackage`]) — the person may have that package already.
fn seats(hw: &HardwareFacts, shape: &ModelShape) -> Vec<Seat> {
    let seat = |engine: EngineId, tier: Tier, code: Code| Seat { engine, tier, reason: Coded::new(code) };
    let no_package = |engine: EngineId, tier: Tier| Seat { engine, tier, reason: Coded::new(Code::EngineChoiceNoPackage).with("engine", engine.label().to_string()) };
    // A native NInfer artifact has one reader: NInfer itself.
    if shape.ninfer_pack {
        return vec![Seat { engine: EngineId::Ninfer, tier: Tier::Nvidia, reason: Coded::new(Code::EngineChoiceNinfer) }];
    }
    // A native Basalt pack has one reader, and it is the only thing the order can offer (llama.cpp cannot read it).
    if shape.basalt_pack {
        return vec![seat(EngineId::Basalt, Tier::Blackwell, Code::EngineChoiceBasalt)];
    }
    match HwClass::of(hw) {
        // Blackwell: PolyStrata reads a plain GGUF in place with MTP and DFlash2, Strata converts it, and Basalt converts
        // it into its own pack (which Basalt's own documentation calls the slower path). A native `.basalt` pack took the
        // branch above and is first there.
        HwClass::Nvidia(NvidiaGen::Blackwell) => vec![
            seat(EngineId::Polystrata, Tier::Blackwell, Code::EngineChoicePolystrata),
            seat(EngineId::Strata, Tier::Blackwell, Code::EngineChoiceStrata),
            seat(EngineId::Basalt, Tier::Blackwell, Code::EngineChoiceBasaltConverted),
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
        ],
        HwClass::Nvidia(NvidiaGen::Ada) | HwClass::Nvidia(NvidiaGen::Ampere) => vec![
            seat(EngineId::Polystrata, Tier::Nvidia, Code::EngineChoicePolystrata),
            seat(EngineId::Strata, Tier::Nvidia, Code::EngineChoiceStrata),
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
        ],
        // Turing: Strata lists the RTX 20 family as supported and ships sm_75 in both CUDA packages; PolyStrata documents
        // the same cards with a slower prompt read there.
        HwClass::Nvidia(NvidiaGen::Turing) => vec![
            seat(EngineId::Strata, Tier::Nvidia, Code::EngineChoiceStrata),
            seat(EngineId::Polystrata, Tier::Nvidia, Code::EngineChoicePolystrata),
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
        ],
        // Pascal and Volta: the CUDA 12 package, which only Strata ships on Windows.
        HwClass::Nvidia(NvidiaGen::PascalVolta) => vec![
            seat(EngineId::Strata, Tier::Cuda12, Code::EngineChoiceStrataCuda12),
            no_package(EngineId::Polystrata, Tier::Cuda12),
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
        ],
        // A card none of the three compiled for (Hopper, a data-centre part).
        HwClass::Nvidia(NvidiaGen::Other) => vec![
            no_package(EngineId::Strata, Tier::Nvidia),
            no_package(EngineId::Polystrata, Tier::Nvidia),
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
        ],
        // When no CUDA target can be selected, lead with the safe Vulkan fallback. The specialists stay listed.
        HwClass::Nvidia(NvidiaGen::Unknown) => vec![
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
            no_package(EngineId::Polystrata, Tier::Nvidia),
            no_package(EngineId::Strata, Tier::Nvidia),
        ],
        // AMD: Strata's HIP packages are maintainer-tested on RDNA 3 and 4; PolyStrata's cover RDNA 1 to 4 and the
        // integrated parts. RDNA 2 has a package from each and no validated run, so llama.cpp's Vulkan build is offered
        // first there. RDNA 1 has a PolyStrata package only.
        HwClass::Amd(AmdFamily::Rdna3) | HwClass::Amd(AmdFamily::Rdna4) | HwClass::Amd(AmdFamily::Igpu) => vec![
            seat(EngineId::Strata, Tier::Amd, Code::EngineChoiceStrataAmd),
            seat(EngineId::Polystrata, Tier::Amd, Code::EngineChoicePolystrataAmd),
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
        ],
        HwClass::Amd(AmdFamily::Rdna2) => vec![
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
            seat(EngineId::Strata, Tier::Amd, Code::EngineChoiceStrataAmd),
            seat(EngineId::Polystrata, Tier::Amd, Code::EngineChoicePolystrataAmd),
        ],
        HwClass::Amd(AmdFamily::Rdna1) => vec![
            seat(EngineId::Polystrata, Tier::Amd, Code::EngineChoicePolystrataAmd),
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
            no_package(EngineId::Strata, Tier::Amd),
        ],
        // A Radeon whose family the name does not give: neither HIP package can be chosen with confidence, so llama.cpp
        // leads and both are listed with the reason their own probe gives.
        HwClass::Amd(AmdFamily::Unknown) => vec![
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
            no_package(EngineId::Strata, Tier::Amd),
            no_package(EngineId::Polystrata, Tier::Amd),
        ],
        // Intel Arc: Strata's SYCL package is the only specialist build for it (the Windows one is not documented as run), and it
        // covers BMG-G31 alone. An Arc the package does not cover keeps Strata in the list with the reason rather than dropping it.
        HwClass::Intel(IntelKind::ArcG31) => vec![
            seat(EngineId::Strata, Tier::Intel, Code::EngineChoiceStrataIntel),
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
        ],
        HwClass::Intel(IntelKind::Arc) => vec![
            seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback),
            no_package(EngineId::Strata, Tier::Intel),
        ],
        HwClass::Intel(IntelKind::Integrated) | HwClass::Cpu => vec![seat(EngineId::LlamaCpp, Tier::Fallback, Code::EngineChoiceFallback)],
    }
}

/// One entry of [`seats`] before the adapters are asked.
#[derive(Debug, Clone)]
struct Seat {
    engine: EngineId,
    tier: Tier,
    reason: Coded,
}

/// Whether the engine has a file-format route for this model at all: the formats are structural (llama.cpp cannot be
/// given a native pack; the GGUF engines cannot be given a pack of another engine's), never a family question. Which
/// families an engine's package documents is [`ModelShape::listed`]'s answer, used only for the seat's reason. The
/// seat table itself still decides which engines have kernels for the card: there is no Basalt seat off Blackwell, and
/// none for any specialist on a processor-only PC — those removals are the binaries', not a family whitelist.
fn reads(engine: EngineId, shape: &ModelShape) -> bool {
    match engine {
        // The general GGUF engine; it cannot read another engine's native pack.
        EngineId::LlamaCpp => !shape.native_pack && !shape.basalt_pack && !shape.ninfer_pack,
        // Strata reads its own `.strata` pack and any GGUF (its tools convert, the engine labels the result).
        EngineId::Strata => !shape.ninfer_pack && (shape.native_pack || !shape.basalt_pack),
        // PolyStrata reads GGUF files; it has no pack route in Plinth.
        EngineId::Polystrata => !shape.native_pack && !shape.basalt_pack && !shape.ninfer_pack,
        // KVMem reads plain GGUF files; it is opt-in (no recommendation seat) so it never changes the default order.
        EngineId::Kvmem => !shape.native_pack && !shape.basalt_pack && !shape.ninfer_pack,
        // Basalt reads its own `.basalt` pack, and converts any GGUF it is given once.
        EngineId::Basalt => !shape.ninfer_pack && (shape.basalt_pack || !shape.native_pack),
        // NInfer reads only its own `.ninfer` artifact.
        EngineId::Ninfer => shape.ninfer_pack,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::GgufFacts;
    use crate::hardware::GpuFacts;
    use std::path::PathBuf;

    /// An RTX 5070 Ti as a real start reads it.
    fn rtx5070ti() -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts {
                name: "NVIDIA GeForce RTX 5070 Ti".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 16_303,
                vram_free_mib: Some(14_155),
                compute_capability: Some((12, 0)),
                driver_version: Some("621.47".into()),
                uuid: None,
            }],
            ram_total_bytes: 33_929_129_984,
            ram_free_bytes: Some(14_275_444_736),
        }
    }

    fn nv(name: &str, cc: Option<(u32, u32)>) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: 24_563, vram_free_mib: None, compute_capability: cc, driver_version: Some("621.47".into()), uuid: None }],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: None,
        }
    }

    fn amd(name: &str) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: name.into(), vendor: GpuVendor::Amd, vram_total_mib: 16_384, vram_free_mib: None, compute_capability: None, driver_version: None, uuid: None }],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: None,
        }
    }

    fn intel(name: &str) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: name.into(), vendor: GpuVendor::Intel, vram_total_mib: 12_288, vram_free_mib: None, compute_capability: None, driver_version: None, uuid: None }],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: None,
        }
    }

    fn gguf(arch: &str) -> ModelShape {
        ModelShape { architecture: Some(arch.into()), native_pack: false, basalt_pack: false, ninfer_pack: false }
    }

    fn strata_pack() -> ModelShape {
        ModelShape { architecture: Some("qwen4exp".into()), native_pack: true, basalt_pack: false, ninfer_pack: false }
    }

    fn basalt_pack() -> ModelShape {
        ModelShape { architecture: Some("qwen4exp".into()), native_pack: false, basalt_pack: true, ninfer_pack: false }
    }

    /// Every adapter says it can run the model: the order then shows exactly the seats, which is what these tests are
    /// about. The adapters' own refusals are tested with them (`qwen4`, `strata`, `polystrata`, `basalt`). A GGUF of
    /// any architecture keeps every seat on this card — the family table only changes the seat's reason
    /// ([`Code::EngineChoiceUnlisted`]), never whether the engine is offered.
    fn all_work(_: EngineId) -> Support {
        Support { level: SupportLevel::Works, reasons: vec!["can run".into()], warnings: Vec::new() }
    }

    fn ids(order: &[EngineChoice]) -> Vec<&'static str> {
        order.iter().map(|c| c.engine.as_str()).collect()
    }

    fn order(hw: &HardwareFacts, shape: &ModelShape) -> Vec<&'static str> {
        ids(&engine_order(hw, shape, &all_work))
    }

    /// The whole matrix the owner asked for: card class × model family → the order. One line per case, so a change to a
    /// seat or a family row shows up as a changed line.
    #[test]
    fn the_order_per_card_and_model_family() {
        let cases: &[(&str, fn() -> HardwareFacts, fn() -> ModelShape, &[&str])] = &[
            // --- NVIDIA Blackwell (RTX 50, RTX PRO Blackwell) ---
            ("blackwell + qwen4", rtx5070ti, || gguf("qwen4exp"), &["polystrata", "strata", "basalt", "llama_cpp"]),
            ("blackwell + qwen3.8-flash-next (same arch)", rtx5070ti, || gguf("qwen4exp"), &["polystrata", "strata", "basalt", "llama_cpp"]),
            ("blackwell + qwen3.6", rtx5070ti, || gguf("qwen35moe"), &["polystrata", "strata", "basalt", "llama_cpp"]),
            ("blackwell + gemma4 (Strata does not list it, and is still offered)", rtx5070ti, || gguf("gemma4"), &["polystrata", "strata", "basalt", "llama_cpp"]),
            ("blackwell + glm5 (only Basalt lists it, and all are still offered)", rtx5070ti, || gguf("glm5-next"), &["llama_cpp", "polystrata", "strata", "basalt"]),
            ("blackwell + deepseek41", rtx5070ti, || gguf("deepseek41"), &["llama_cpp", "polystrata", "strata", "basalt"]),
            ("blackwell + qwen3.8-27b", rtx5070ti, || gguf("qwen35"), &["llama_cpp", "polystrata", "strata", "basalt"]),
            ("blackwell + lfm2.5 (Basalt does not list it, and is still offered)", rtx5070ti, || gguf("lfm2moe"), &["polystrata", "strata", "basalt", "llama_cpp"]),
            ("blackwell + a plain llama GGUF (no specialist lists it, and all are still offered)", rtx5070ti, || gguf("llama"), &["llama_cpp", "polystrata", "strata", "basalt"]),
            ("blackwell + a native Basalt pack", rtx5070ti, basalt_pack, &["basalt"]),
            ("blackwell + a native Strata pack", rtx5070ti, strata_pack, &["strata"]),
            // --- NVIDIA Ada and Ampere: no Basalt, PolyStrata first ---
            ("ada + qwen4", || nv("NVIDIA GeForce RTX 4090", Some((8, 9))), || gguf("qwen4exp"), &["polystrata", "strata", "llama_cpp"]),
            ("ampere + qwen4", || nv("NVIDIA GeForce RTX 3080", Some((8, 6))), || gguf("qwen4exp"), &["polystrata", "strata", "llama_cpp"]),
            ("ampere + gemma4", || nv("NVIDIA GeForce RTX 3080", Some((8, 6))), || gguf("gemma4"), &["polystrata", "strata", "llama_cpp"]),
            ("ada + glm5 (no specialist that reads a GGUF in place documents it, so llama.cpp leads; every seat is still listed)", || nv("NVIDIA GeForce RTX 4090", Some((8, 9))), || gguf("glm5-next"), &["llama_cpp", "polystrata", "strata"]),
            ("ada + a native Basalt pack (only Basalt reads it)", || nv("NVIDIA GeForce RTX 4090", Some((8, 9))), basalt_pack, &["basalt"]),
            // --- Turing: Strata is the documented one ---
            ("turing + qwen4", || nv("NVIDIA GeForce RTX 2080 Ti", Some((7, 5))), || gguf("qwen4exp"), &["strata", "polystrata", "llama_cpp"]),
            // --- Pascal and Volta: PolyStrata has no Windows CUDA 12 package, and is still listed ---
            ("pascal + qwen4", || nv("Tesla P40", Some((6, 1))), || gguf("qwen4exp"), &["strata", "polystrata", "llama_cpp"]),
            ("volta + qwen4", || nv("Tesla V100", Some((7, 0))), || gguf("qwen4exp"), &["strata", "polystrata", "llama_cpp"]),
            // --- a card none of the three compiled for ---
            ("hopper + anything", || nv("NVIDIA H100", Some((9, 0))), || gguf("qwen4exp"), &["strata", "polystrata", "llama_cpp"]),
            // --- AMD ---
            ("rdna4 + qwen4", || amd("AMD Radeon RX 9070 XT"), || gguf("qwen4exp"), &["strata", "polystrata", "llama_cpp"]),
            ("rdna3 + qwen4", || amd("AMD Radeon RX 7900 XTX"), || gguf("qwen4exp"), &["strata", "polystrata", "llama_cpp"]),
            ("rdna2 + qwen4 (neither has a validated run)", || amd("AMD Radeon RX 6800 XT"), || gguf("qwen4exp"), &["llama_cpp", "strata", "polystrata"]),
            ("rdna1 + qwen4 (PolyStrata only)", || amd("AMD Radeon RX 5700 XT"), || gguf("qwen4exp"), &["polystrata", "llama_cpp", "strata"]),
            ("strix halo + qwen3.6", || amd("AMD Radeon 8060S Graphics"), || gguf("qwen35moe"), &["strata", "polystrata", "llama_cpp"]),
            ("an AMD card whose family is unknown", || amd("AMD Radeon Pro V520"), || gguf("qwen4exp"), &["llama_cpp", "strata", "polystrata"]),
            ("amd + glm5 (Basalt needs Blackwell and has no seat here; llama.cpp leads and the listed specialists stay)", || amd("AMD Radeon RX 9070 XT"), || gguf("glm5-next"), &["llama_cpp", "strata", "polystrata"]),
            // --- Intel and the processor alone ---
            ("intel G31 + qwen4", || intel("Intel Arc Pro B70 Graphics"), || gguf("qwen4exp"), &["strata", "llama_cpp"]),
            ("intel B580 + qwen4", || intel("Intel Arc B580 Graphics"), || gguf("qwen4exp"), &["llama_cpp", "strata"]),
            ("intel integrated + qwen4", || intel("Intel(R) UHD Graphics 770"), || gguf("qwen4exp"), &["llama_cpp"]),
            ("no card + qwen4", HardwareFacts::default, || gguf("qwen4exp"), &["llama_cpp"]),
        ];
        for (what, hw, shape, want) in cases {
            assert_eq!(order(&hw(), &shape()), *want, "{what}");
        }
    }

    /// Every entry says why it is there, and the reason changes with the card: the same engine on two PCs is two rows with
    /// two sentences, which is what the CLI's JSON and the UI read.
    #[test]
    fn every_entry_carries_the_reason_for_this_card() {
        let codes = |hw: &HardwareFacts, shape: &ModelShape| -> Vec<Code> {
            engine_order(hw, shape, &all_work).iter().map(|c| c.reason.code).collect()
        };
        assert_eq!(
            codes(&rtx5070ti(), &gguf("qwen4exp")),
            [Code::EngineChoicePolystrata, Code::EngineChoiceStrata, Code::EngineChoiceBasaltConverted, Code::EngineChoiceFallback]
        );
        assert_eq!(codes(&rtx5070ti(), &basalt_pack()), [Code::EngineChoiceBasalt]);
        assert_eq!(codes(&amd("AMD Radeon RX 9070 XT"), &gguf("qwen4exp")), [Code::EngineChoiceStrataAmd, Code::EngineChoicePolystrataAmd, Code::EngineChoiceFallback]);
        assert_eq!(codes(&intel("Intel Arc Pro B70 Graphics"), &gguf("qwen4exp")), [Code::EngineChoiceStrataIntel, Code::EngineChoiceFallback]);
        // an Arc the SYCL package does not cover lists Strata with its reason instead of hiding it
        assert_eq!(codes(&intel("Intel Arc B580 Graphics"), &gguf("qwen4exp")), [Code::EngineChoiceFallback, Code::EngineChoiceNoPackage]);
        assert_eq!(codes(&nv("Tesla P40", Some((6, 1))), &gguf("qwen4exp")), [Code::EngineChoiceStrataCuda12, Code::EngineChoiceNoPackage, Code::EngineChoiceFallback]);
        // a family the engine's package does not list keeps the seat, with the unlisted reason naming the engine
        let unlisted = engine_order(&rtx5070ti(), &gguf("llama"), &all_work);
        assert!(unlisted.iter().filter(|c| c.reason.code == Code::EngineChoiceUnlisted).count() >= 2, "{:?}", unlisted.iter().map(|c| c.reason.code).collect::<Vec<_>>());
        assert_eq!(unlisted.iter().find(|c| c.engine == EngineId::Basalt).unwrap().reason.params.get("engine").and_then(|v| v.as_str()), Some("Basalt"));
        // the no-package row names the engine it is about
        let o = engine_order(&nv("Tesla P40", Some((6, 1))), &gguf("qwen4exp"), &all_work);
        assert_eq!(o[1].reason.params.get("engine").and_then(|v| v.as_str()), Some("PolyStrata"));
    }

    #[test]
    fn a_native_basalt_pack_is_basalt_first_and_only_on_blackwell() {
        let order = engine_order(&rtx5070ti(), &basalt_pack(), &all_work);
        assert_eq!(ids(&order), ["basalt"], "only Basalt reads a .basalt pack, and only on Blackwell");
        assert_eq!(order[0].tier, Tier::Blackwell);
        // on a card without Blackwell kernels Basalt's own answer removes the entry, and nothing else can read the pack
        let real = |id: EngineId| -> Support {
            if id == EngineId::Basalt {
                Support { level: SupportLevel::Unsupported, reasons: vec!["Blackwell only".into()], warnings: Vec::new() }
            } else {
                all_work(id)
            }
        };
        assert!(engine_order(&nv("NVIDIA GeForce RTX 4090", Some((8, 9))), &basalt_pack(), &real).is_empty());
    }

    #[test]
    fn a_native_strata_pack_is_strata_only() {
        for hw in [rtx5070ti(), nv("NVIDIA GeForce RTX 4090", Some((8, 9))), amd("AMD Radeon RX 9070 XT")] {
            assert_eq!(order(&hw, &strata_pack()), ["strata"], "{}", hw.primary_gpu().map_or("no card".into(), |g| g.name.clone()));
        }
    }

    #[test]
    fn an_unsupported_engine_is_left_out_and_the_rest_keeps_its_order() {
        let hw = rtx5070ti();
        let shape = gguf("qwen4exp");
        let support = |id: EngineId| match id {
            EngineId::Polystrata => Support { level: SupportLevel::Unsupported, reasons: vec!["no package".into()], warnings: Vec::new() },
            other => all_work(other),
        };
        assert_eq!(ids(&engine_order(&hw, &shape, &support)), ["strata", "basalt", "llama_cpp"]);
    }

    #[test]
    fn a_warning_keeps_the_entry() {
        let hw = rtx5070ti();
        let shape = gguf("qwen4exp");
        let support = |id: EngineId| {
            let mut s = all_work(id);
            if id == EngineId::Basalt {
                s.warnings.push("A pack converted from a GGUF is slower than Basalt's own pack.".into());
            }
            s
        };
        let order = engine_order(&hw, &shape, &support);
        assert_eq!(order[2].engine, EngineId::Basalt, "a warning does not remove an engine");
        assert_eq!(order[2].support.warnings.len(), 1);
    }

    #[test]
    fn the_offer_after_a_failed_start_is_the_next_entry() {
        let hw = rtx5070ti();
        let shape = gguf("qwen4exp");
        let order = engine_order(&hw, &shape, &all_work);
        assert_eq!(next_after(&order, EngineId::Polystrata).map(|c| c.engine), Some(EngineId::Strata));
        assert_eq!(next_after(&order, EngineId::Strata).map(|c| c.engine), Some(EngineId::Basalt));
        assert_eq!(next_after(&order, EngineId::Basalt).map(|c| c.engine), Some(EngineId::LlamaCpp));
        assert_eq!(next_after(&order, EngineId::LlamaCpp).map(|c| c.engine), None, "llama.cpp is the last offer");
        assert_eq!(next_after(&order, EngineId::Strata).map(|c| c.fallback()), Some(false));
    }

    #[test]
    fn a_start_that_may_not_convert_skips_an_engine_that_would() {
        let hw = rtx5070ti();
        let shape = gguf("qwen4exp");
        let order = engine_order(&hw, &shape, &all_work);
        let ready = |id: EngineId| id == EngineId::LlamaCpp;
        assert_eq!(first_ready(&order, ready).map(|c| c.engine), Some(EngineId::LlamaCpp));
        assert_eq!(first_ready(&order, |_| false).map(|c| c.engine), None);
        assert_eq!(first_ready(&order, |_| true).map(|c| c.engine), Some(EngineId::Polystrata));
    }

    #[test]
    fn the_order_reads_the_model_file_set_it_is_given() {
        let gguf = ModelFiles { name: "m".into(), shards: vec![PathBuf::from("m.gguf")], total_bytes: 0, facts: GgufFacts { architecture: Some("qwen4exp".into()), ..Default::default() }, companions: vec![] };
        assert_eq!(ModelShape::of(&gguf), super::tests::gguf("qwen4exp"));
        let pack = ModelFiles { shards: vec![PathBuf::from("m.strata")], ..gguf.clone() };
        assert_eq!(ModelShape::of(&pack), strata_pack());
        // a .basalt pack is recognised by its extension, not by its architecture
        let b = ModelFiles { shards: vec![PathBuf::from(r"D:\m\p.basalt")], ..gguf.clone() };
        assert!(ModelShape::of(&b).basalt_pack && !ModelShape::of(&b).qwen4());
    }

    #[test]
    fn an_unknown_compute_capability_is_not_blackwell() {
        let mut g = rtx5070ti().gpus.remove(0);
        g.compute_capability = None;
        let hw = HardwareFacts { gpus: vec![g], ..rtx5070ti() };
        assert!(!is_blackwell(&hw), "a capability nobody could read is not 12.x");
        assert_eq!(HwClass::of(&hw), HwClass::Nvidia(NvidiaGen::Unknown));
        assert_eq!(order(&hw, &gguf("qwen4exp")), ["llama_cpp", "polystrata", "strata"]);
    }
}
