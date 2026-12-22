//! The hardware classes the engine order is decided on, and where each class's facts come from.
//!
//! The recommendation ([`crate::recommend`]) needs more than "an NVIDIA card exists": the family of that card decides
//! which package can run at all (CUDA 13 has no kernels for Pascal; Basalt has none for anything but Blackwell), and
//! an AMD card's `gfx` family decides which HIP package Plinth downloads. This module names those classes and reads
//! them off [`HardwareFacts`].
//!
//! # Where the facts come from
//!
//! * **NVIDIA** — `nvidia-smi` on a real start ([`crate::hardware::NVIDIA_SMI_QUERY`]) and NVML on a preview: the
//!   compute capability and the driver version are the driver's own answers.
//! * **AMD and Intel** — SetupAPI enumerates present display devices. Their driver keys provide `ProviderName`,
//!   `DriverDesc` and the dedicated memory. Driver keys left behind by removed adapters are never enumerated.
//!
//! **The AMD `gfx` target is read from the adapter's name**, not guessed from a PCI-id table: the driver's own name
//! for the card ("AMD Radeon RX 7900 XTX", "AMD Radeon(TM) 780M Graphics") carries the model, and the model decides
//! the family. A name Plinth does not recognise is [`AmdFamily::Unknown`], which keeps the engine in the list with a
//! reason instead of picking a package that cannot load. Reading the true `gfx` target needs the AMD driver's own
//! runtime, which is not installed before the engine is; `hipDeviceProp_t::gcnArchName` is the authoritative answer
//! once one is, and `tests` below pin the mapping for the names and `gfx` strings the vendors publish.

use crate::hardware::{GpuFacts, GpuVendor, HardwareFacts};
use crate::types::Backend;

/// The NVIDIA generation of the card an engine would run on, from its compute capability.
///
/// The numbers are the ones `nvidia-smi --query-gpu=compute_cap` prints. `Other` keeps a card Plinth knows nothing
/// about (Hopper sm_90, a data-centre card, or a capability the driver would not report) out of every specialist
/// order: none of the three ships kernels for it, and llama.cpp is a real answer there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NvidiaGen {
    /// Compute capability 12.x: Blackwell, the RTX 50 family, RTX PRO Blackwell and the DGX Spark's sm_121.
    Blackwell,
    /// 8.9: Ada, the RTX 40 family.
    Ada,
    /// 8.0 and 8.6: Ampere, the RTX 30 family and the A-series.
    Ampere,
    /// 7.5: Turing, the RTX 20 and GTX 16 families.
    Turing,
    /// 6.x and 7.0: Pascal (GTX 10, P40, P100) and Volta (V100). CUDA 13 cannot compile for these.
    PascalVolta,
    /// Another generation no package covers (Hopper sm_90, a data-centre card).
    Other,
    /// A compute capability nobody could read: the card may be anything, so nothing is refused on its account.
    Unknown,
}

impl NvidiaGen {
    pub fn of_compute_capability(cc: Option<(u32, u32)>) -> NvidiaGen {
        match cc {
            Some((12, _)) => NvidiaGen::Blackwell,
            Some((8, 9)) => NvidiaGen::Ada,
            Some((8, _)) => NvidiaGen::Ampere,
            Some((7, 5)) => NvidiaGen::Turing,
            Some((6, _)) | Some((7, 0)) => NvidiaGen::PascalVolta,
            Some(_) => NvidiaGen::Other,
            None => NvidiaGen::Unknown,
        }
    }

    /// The CUDA build this family needs, or `None` when no CUDA build Plinth installs has code for it.
    ///
    /// * Blackwell, Ada, Ampere and Turing: the CUDA 13 package (llama.cpp's CUDA 13.5 build carries `75-virtual`
    ///   through `120a-real`; Strata's `cuda13` package lists sm_75…sm_120).
    /// * Pascal and Volta: the CUDA 12 package only — CUDA 13 dropped them (Strata `docs/OLDER_GPUS.md`).
    /// * Everything else: `None`.
    pub fn cuda(self) -> Option<Backend> {
        match self {
            NvidiaGen::Blackwell | NvidiaGen::Ada | NvidiaGen::Ampere | NvidiaGen::Turing => Some(Backend::Cuda13),
            NvidiaGen::PascalVolta => Some(Backend::Cuda12),
            NvidiaGen::Other | NvidiaGen::Unknown => None,
        }
    }
}

/// The AMD Radeon family of a card, which is the HIP package it needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmdFamily {
    Rdna1,
    Rdna2,
    Rdna3,
    Rdna4,
    /// An integrated Radeon the driver names without a discrete model number.
    Igpu,
    /// A Radeon whose family Plinth cannot tell from the adapter's name.
    Unknown,
}

impl AmdFamily {
    /// The family an adapter name or a `gfx` target names.
    ///
    /// Two forms are accepted because two are real: the driver's marketing name ("AMD Radeon RX 9070 XT",
    /// "AMD Radeon(TM) 780M Graphics") and a `gfx` target ("gfx1201", which the AMD runtime prints). The order of
    /// the checks matters: a discrete model number wins over the integrated patterns, because "Radeon 780M" and
    /// "RX 7800 XT" both start with "Radeon 78".
    pub fn of_name(name: &str) -> AmdFamily {
        let lowered = name.trim().to_ascii_lowercase();
        // "Radeon(TM) Graphics" is how the driver names an APU; the marks are not part of the model.
        let n = lowered.replace("(tm)", " ").replace("(r)", " ").replace(['\u{2122}', '\u{ae}'], " ");
        let n = n.split_whitespace().collect::<Vec<_>>().join(" ");
        if n.is_empty() {
            return AmdFamily::Unknown;
        }
        if let Some(gfx) = n.split_whitespace().find(|word| word.starts_with("gfx")) {
            return match gfx.split(':').next().unwrap_or_default() {
                "gfx1010" | "gfx1011" | "gfx1012" => AmdFamily::Rdna1,
                "gfx1030" | "gfx1031" | "gfx1032" => AmdFamily::Rdna2,
                "gfx1100" | "gfx1101" | "gfx1102" => AmdFamily::Rdna3,
                "gfx1151" => AmdFamily::Igpu,
                "gfx1200" | "gfx1201" => AmdFamily::Rdna4,
                _ => AmdFamily::Unknown,
            };
        }
        // RDNA 4: RX 9000, the Radeon AI PRO R9700 and its PRO W9000 siblings.
        if n.contains("rx 9") || n.contains("r9700") || n.contains("w9700") || n.contains("ai pro r9") || n.contains("w9000") {
            return AmdFamily::Rdna4;
        }
        // RDNA 3: RX 7000, the PRO W7000 series.
        if n.contains("rx 7") || n.contains("w7900") || n.contains("w7800") || n.contains("w7700") || n.contains("w7600") || n.split(|c: char| !c.is_ascii_alphanumeric()).any(|p| p == "v710") {
            return AmdFamily::Rdna3;
        }
        // RDNA 2: RX 6000, the PRO W6000 series.
        if n.contains("rx 6") || n.contains("w6800") || n.contains("w6600") || n.contains("w6400") {
            return AmdFamily::Rdna2;
        }
        // RDNA 1: RX 5000.
        if n.contains("rx 5") || n.contains("w5700") || n.contains("w5500") {
            return AmdFamily::Rdna1;
        }
        // The Windows integrated package covers Strix Halo. A generic APU name is not evidence for this target.
        if n.contains("8050s") || n.contains("8060s") || n.contains("8065s") || n.contains("strix halo") {
            return AmdFamily::Igpu;
        }
        AmdFamily::Unknown
    }

    /// The HIP package for this family, or `None` when Plinth cannot tell which one the card needs.
    pub fn hip(self) -> Option<Backend> {
        match self {
            AmdFamily::Rdna1 => Some(Backend::HipRdna1),
            AmdFamily::Rdna2 => Some(Backend::HipRdna2),
            AmdFamily::Rdna3 => Some(Backend::HipRdna3),
            AmdFamily::Rdna4 => Some(Backend::HipRdna4),
            AmdFamily::Igpu => Some(Backend::HipIgpu),
            AmdFamily::Unknown => None,
        }
    }

    /// The `gfx` targets the family covers, for a message a person can check against AMD's own table.
    pub fn gfx_targets(self) -> &'static str {
        match self {
            AmdFamily::Rdna1 => "gfx1010, gfx1011, gfx1012",
            AmdFamily::Rdna2 => "gfx1030, gfx1031, gfx1032",
            AmdFamily::Rdna3 => "gfx1100, gfx1101, gfx1102",
            AmdFamily::Rdna4 => "gfx1200, gfx1201",
            AmdFamily::Igpu => "gfx1151 (Strix Halo)",
            AmdFamily::Unknown => "an unknown gfx target",
        }
    }
}

/// What kind of Intel graphics a PC has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntelKind {
    /// A Battlemage G31 device, the target listed in Strata's Windows SYCL feed.
    ArcG31,
    /// An Arc card whose target does not match the published Windows SYCL package.
    Arc,
    /// An integrated Intel GPU. Only llama.cpp's Vulkan build covers it.
    Integrated,
}

impl IntelKind {
    pub fn of_name(name: &str) -> IntelKind {
        let name = name.to_ascii_lowercase();
        if name.contains("bmg-g31") || (name.contains("arc") && name.split(|c: char| !c.is_ascii_alphanumeric()).any(|part| part == "b70")) {
            IntelKind::ArcG31
        } else if name.contains("arc") {
            IntelKind::Arc
        } else {
            IntelKind::Integrated
        }
    }
}

/// The class of the card the engines would run on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwClass {
    Nvidia(NvidiaGen),
    Amd(AmdFamily),
    Intel(IntelKind),
    /// No graphics card this build can see: the processor alone.
    Cpu,
}

impl HwClass {
    /// The class of [`HardwareFacts::primary_gpu`] — the one card a launch and its memory estimate both mean.
    pub fn of(hw: &HardwareFacts) -> HwClass {
        match hw.primary_gpu() {
            Some(g) => HwClass::of_card(g),
            None => HwClass::Cpu,
        }
    }

    /// The class of one card, which is what a set of cards of different classes is compared card by card by
    /// [`HardwareFacts::best_card`].
    pub fn of_card(g: &GpuFacts) -> HwClass {
        match g.vendor {
            GpuVendor::Nvidia => HwClass::Nvidia(NvidiaGen::of_compute_capability(g.compute_capability)),
            GpuVendor::Amd => HwClass::Amd(AmdFamily::of_name(&g.name)),
            GpuVendor::Intel => HwClass::Intel(IntelKind::of_name(&g.name)),
            GpuVendor::Other => HwClass::Cpu,
        }
    }

    /// How good a card of this class is for a model, newer and faster first: the second key [`HardwareFacts::best_card`] sorts by.
    /// It ranks the architecture the way the vendors do (Blackwell over Ada over Ampere over Turing over Pascal/Volta; RDNA 4
    /// over 3 over 2 over 1), never the card's marketing tier: a card nobody can classify is ranked last, not guessed at.
    pub fn class_rank(self) -> u8 {
        match self {
            HwClass::Nvidia(NvidiaGen::Blackwell) => 9,
            HwClass::Nvidia(NvidiaGen::Ada) => 8,
            HwClass::Nvidia(NvidiaGen::Ampere) => 7,
            HwClass::Nvidia(NvidiaGen::Turing) => 6,
            HwClass::Nvidia(NvidiaGen::PascalVolta) => 5,
            HwClass::Nvidia(NvidiaGen::Other) => 3,
            HwClass::Nvidia(NvidiaGen::Unknown) => 2,
            HwClass::Amd(AmdFamily::Rdna4) => 9,
            HwClass::Amd(AmdFamily::Rdna3) => 8,
            HwClass::Amd(AmdFamily::Rdna2) => 7,
            HwClass::Amd(AmdFamily::Rdna1) => 6,
            HwClass::Amd(AmdFamily::Igpu) => 3,
            HwClass::Amd(AmdFamily::Unknown) => 2,
            HwClass::Intel(IntelKind::ArcG31) => 9,
            HwClass::Intel(IntelKind::Arc) => 7,
            HwClass::Intel(IntelKind::Integrated) => 3,
            HwClass::Cpu => 0,
        }
    }

    /// Whether a build Plinth installs is known to run on this card: `2` known to run, `1` Plinth cannot tell, `0` no package
    /// has kernels for it. [`HardwareFacts::best_card`] sorts a card known to run before one nobody can read, and both before one
    /// no package covers — a card that may run is never treated as one that cannot.
    pub fn support(self) -> u8 {
        match self.needed() {
            Needed::One(_) => 2,
            Needed::Unknown(_) => 1,
            Needed::Impossible(_) => 0,
        }
    }
    
    /// Which package a card of this class needs, and whether one exists at all.
    pub fn needed(self) -> Needed {
        match self {
            // A capability nobody read is not a refusal: the card may be any generation, so the engines stay listed with
            // the reason that Plinth cannot tell.
            HwClass::Nvidia(NvidiaGen::Unknown) => Needed::Unknown(
                "its compute capability could not be read, so Plinth cannot tell which CUDA package has kernels for it".into(),
            ),
            HwClass::Nvidia(gen) => match gen.cuda() {
                Some(b) => Needed::One(b),
                None => Needed::Impossible(
                    "no CUDA build Plinth installs has kernels for this card: CUDA 13 covers sm_75 and newer, CUDA 12 covers sm_50 to sm_90".into(),
                ),
            },
            HwClass::Amd(family) => match family.hip() {
                Some(b) => Needed::One(b),
                None => Needed::Unknown(format!(
                    "Plinth cannot tell which gfx family this Radeon is from its name, so it cannot tell which AMD package fits; the families the engines ship are {}",
                    family.gfx_targets()
                )),
            },
            HwClass::Intel(IntelKind::ArcG31) => Needed::One(Backend::Sycl),
            HwClass::Intel(IntelKind::Arc) => Needed::Unknown("the Windows SYCL package lists only the Battlemage G31 target, and this adapter does not identify as G31".into()),
            HwClass::Intel(IntelKind::Integrated) => {
                Needed::Impossible("no engine ships a package for an integrated Intel GPU; llama.cpp's Vulkan build runs on it".into())
            }
            HwClass::Cpu => Needed::Impossible("no graphics card was found, and none of these engines runs on the processor alone".into()),
        }
    }

    /// A stable name for logs, JSON and tests.
    pub fn as_str(self) -> &'static str {
        match self {
            HwClass::Nvidia(NvidiaGen::Blackwell) => "nvidia_blackwell",
            HwClass::Nvidia(NvidiaGen::Ada) => "nvidia_ada",
            HwClass::Nvidia(NvidiaGen::Ampere) => "nvidia_ampere",
            HwClass::Nvidia(NvidiaGen::Turing) => "nvidia_turing",
            HwClass::Nvidia(NvidiaGen::PascalVolta) => "nvidia_pascal_volta",
            HwClass::Nvidia(NvidiaGen::Other) => "nvidia_other",
            HwClass::Nvidia(NvidiaGen::Unknown) => "nvidia_unknown",
            HwClass::Amd(AmdFamily::Rdna1) => "amd_rdna1",
            HwClass::Amd(AmdFamily::Rdna2) => "amd_rdna2",
            HwClass::Amd(AmdFamily::Rdna3) => "amd_rdna3",
            HwClass::Amd(AmdFamily::Rdna4) => "amd_rdna4",
            HwClass::Amd(AmdFamily::Igpu) => "amd_igpu",
            HwClass::Amd(AmdFamily::Unknown) => "amd_unknown",
            HwClass::Intel(IntelKind::Arc) => "intel_arc",
            HwClass::Intel(IntelKind::ArcG31) => "intel_arc_g31",
            HwClass::Intel(IntelKind::Integrated) => "intel_integrated",
            HwClass::Cpu => "cpu",
        }
    }
}

/// Which package a card needs — the answer the engine gates and the installer both read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Needed {
    /// The card needs this package (CUDA, HIP or SYCL).
    One(Backend),
    /// No package can run on this card: it has no kernels for it. The sentence says exactly why.
    Impossible(String),
    /// A package may exist, but Plinth cannot tell which. The engine stays listed with this reason.
    Unknown(String),
}

impl Needed {
    /// The backend, when the card has one.
    pub fn backend(&self) -> Option<Backend> {
        match self {
            Needed::One(b) => Some(*b),
            _ => None,
        }
    }
}

/// [`HwClass::needed`] of this PC's card.
pub fn needed(hw: &HardwareFacts) -> Needed {
    HwClass::of(hw).needed()
}

/// The class of one card ([`HwClass::of_card`]).
pub fn class_of_card(g: &GpuFacts) -> HwClass {
    HwClass::of_card(g)
}

/// Whether a build Plinth installs is known to run on this card, read from its class: `true` for a class
/// [`Needed::One`] names (a package exists), `false` for one no package covers ([`Needed::Impossible`]).
pub fn card_can_run(g: &GpuFacts) -> bool {
    HwClass::of_card(g).needed().backend().is_some()
}

/// The [`HwClass::support`] rating of this card (2 known to run, 1 unknown, 0 impossible).
pub fn card_support(g: &GpuFacts) -> u8 {
    HwClass::of_card(g).support()
}

/// The [`HwClass::class_rank`] of this card.
pub fn class_rank(g: &GpuFacts) -> u8 {
    HwClass::of_card(g).class_rank()
}

/// Active display devices and their driver facts. The runtime uses the same probe for the desktop.
pub fn probe_display_adapters() -> Vec<GpuFacts> {
    use plinth_runtime::hardware::GpuVendor as Vendor;
    plinth_runtime::hardware::native_adapters()
        .into_iter()
        .filter_map(|g| {
            // A virtual display adapter has no compute device behind it: the engine facts never include one.
            if g.virtual_display {
                return None;
            }
            let vendor = match g.vendor {
                Vendor::Nvidia => GpuVendor::Nvidia,
                Vendor::Amd => GpuVendor::Amd,
                Vendor::Intel => GpuVendor::Intel,
                Vendor::Other => return None,
            };
            Some(GpuFacts {
                name: g.name,
                vendor,
                vram_total_mib: g.vram_total_mib.unwrap_or(0),
                vram_free_mib: g.vram_free_mib,
                compute_capability: None,
                driver_version: None,
                uuid: None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hw(vendor: GpuVendor, name: &str, cc: Option<(u32, u32)>) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: name.into(), vendor, vram_total_mib: 16_303, vram_free_mib: None, compute_capability: cc, driver_version: None, uuid: None }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        }
    }

    #[test]
    fn every_nvidia_generation_keeps_its_cuda_build() {
        let cases = [
            (Some((12, 0)), NvidiaGen::Blackwell, Some(Backend::Cuda13)),
            (Some((8, 9)), NvidiaGen::Ada, Some(Backend::Cuda13)),
            (Some((8, 6)), NvidiaGen::Ampere, Some(Backend::Cuda13)),
            (Some((8, 0)), NvidiaGen::Ampere, Some(Backend::Cuda13)),
            (Some((7, 5)), NvidiaGen::Turing, Some(Backend::Cuda13)),
            (Some((7, 0)), NvidiaGen::PascalVolta, Some(Backend::Cuda12)),
            (Some((6, 1)), NvidiaGen::PascalVolta, Some(Backend::Cuda12)),
            (Some((6, 0)), NvidiaGen::PascalVolta, Some(Backend::Cuda12)),
            // a card no package of Plinth has kernels for, and one the driver would not report
            (Some((9, 0)), NvidiaGen::Other, None),
            (Some((10, 0)), NvidiaGen::Other, None),
            (Some((5, 2)), NvidiaGen::Other, None),
            (None, NvidiaGen::Unknown, None),
        ];
        for (cc, want_gen, want_cuda) in cases {
            assert_eq!(NvidiaGen::of_compute_capability(cc), want_gen, "{cc:?}");
            assert_eq!(NvidiaGen::of_compute_capability(cc).cuda(), want_cuda, "{cc:?}");
        }
    }

    #[test]
    fn an_adapter_name_names_its_amd_family() {
        let cases = [
            ("AMD Radeon RX 9070 XT", AmdFamily::Rdna4),
            ("AMD Radeon RX 9060 XT", AmdFamily::Rdna4),
            ("AMD Radeon AI PRO R9700", AmdFamily::Rdna4),
            ("AMD Radeon RX 7900 XTX", AmdFamily::Rdna3),
            ("AMD Radeon RX 7800 XT", AmdFamily::Rdna3),
            ("AMD Radeon PRO W7900", AmdFamily::Rdna3),
            ("AMD Radeon PRO V710", AmdFamily::Rdna3),
            ("AMD Radeon RX 6800 XT", AmdFamily::Rdna2),
            ("AMD Radeon RX 6600", AmdFamily::Rdna2),
            ("AMD Radeon RX 5700 XT", AmdFamily::Rdna1),
            ("AMD Radeon RX 5500 XT", AmdFamily::Rdna1),
            ("AMD Radeon(TM) 780M Graphics", AmdFamily::Unknown),
            ("AMD Radeon 890M", AmdFamily::Unknown),
            ("AMD Radeon(TM) Graphics", AmdFamily::Unknown),
            ("AMD Ryzen AI Max+ 395 w/ Radeon 8060S", AmdFamily::Igpu),
            ("AMD Radeon Graphics (Strix Halo)", AmdFamily::Igpu),
            // a gfx target reads the same way, and the vendor's own strings are accepted
            ("gfx1201", AmdFamily::Rdna4),
            ("gfx1100", AmdFamily::Rdna3),
            ("gfx1030", AmdFamily::Rdna2),
            ("gfx1010", AmdFamily::Rdna1),
            ("GFX1151", AmdFamily::Igpu),
            ("gfx1035", AmdFamily::Unknown),
            ("gfx1150", AmdFamily::Unknown),
            // no Radeon model number and no integrated pattern: the family is not guessed
            ("AMD Radeon Pro V520", AmdFamily::Unknown),
            ("ATI Radeon HD 4650 (RV710)", AmdFamily::Unknown),
            ("AMD Radeon PRO V7100", AmdFamily::Unknown),
            ("", AmdFamily::Unknown),
        ];
        for (name, want) in cases {
            assert_eq!(AmdFamily::of_name(name), want, "{name}");
            assert_eq!(AmdFamily::of_name(name).hip().is_some(), want != AmdFamily::Unknown, "{name}");
        }
    }

    #[test]
    fn linux_pci_ids_name_their_amd_family() {
        use plinth_runtime::hardware::{linux::marketing_name, GpuVendor as Vendor};
        let cases = [
            (0x7550, AmdFamily::Rdna4, false),
            (0x744c, AmdFamily::Rdna3, false),
            (0x747e, AmdFamily::Rdna3, false),
            (0x7480, AmdFamily::Rdna3, false),
            (0x73bf, AmdFamily::Rdna2, false),
            (0x73df, AmdFamily::Rdna2, false),
            (0x73ff, AmdFamily::Rdna2, false),
            (0x1586, AmdFamily::Igpu, true),
            (0x7421, AmdFamily::Unknown, false),
            (0x743f, AmdFamily::Unknown, false),
            (0x7460, AmdFamily::Rdna3, false),
            (0x7461, AmdFamily::Rdna3, false),
            (0x9999, AmdFamily::Unknown, false),
        ];
        for (id, want, integrated) in cases {
            let (name, igpu) = marketing_name(Vendor::Amd, id);
            assert_eq!(AmdFamily::of_name(&name), want, "{id:04x} {name}");
            assert_eq!(igpu, integrated, "{id:04x} {name}");
        }
    }

    #[test]
    fn an_intel_adapter_is_arc_or_integrated() {
        assert_eq!(IntelKind::of_name("Intel(R) Arc(TM) B580 Graphics"), IntelKind::Arc);
        assert_eq!(IntelKind::of_name("Intel(R) Arc(TM) Pro B70 Graphics"), IntelKind::ArcG31);
        assert_eq!(IntelKind::of_name("Intel(R) Arc(TM) A770 Graphics"), IntelKind::Arc);
        assert_eq!(IntelKind::of_name("Intel(R) UHD Graphics 770"), IntelKind::Integrated);
        assert_eq!(IntelKind::of_name("Intel(R) Iris(R) Xe Graphics"), IntelKind::Integrated);
    }

    #[test]
    fn the_class_follows_the_card_a_launch_would_use() {
        assert_eq!(HwClass::of(&hw(GpuVendor::Nvidia, "NVIDIA GeForce RTX 5070 Ti", Some((12, 0)))), HwClass::Nvidia(NvidiaGen::Blackwell));
        assert_eq!(HwClass::of(&hw(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4090", Some((8, 9)))), HwClass::Nvidia(NvidiaGen::Ada));
        assert_eq!(HwClass::of(&hw(GpuVendor::Nvidia, "NVIDIA GeForce RTX 2080 Ti", Some((7, 5)))), HwClass::Nvidia(NvidiaGen::Turing));
        assert_eq!(HwClass::of(&hw(GpuVendor::Nvidia, "Tesla V100", Some((7, 0)))), HwClass::Nvidia(NvidiaGen::PascalVolta));
        assert_eq!(HwClass::of(&hw(GpuVendor::Amd, "AMD Radeon RX 9070 XT", None)), HwClass::Amd(AmdFamily::Rdna4));
        assert_eq!(HwClass::of(&hw(GpuVendor::Intel, "Intel(R) Arc(TM) B580 Graphics", None)), HwClass::Intel(IntelKind::Arc));
        assert_eq!(HwClass::of(&HardwareFacts::default()), HwClass::Cpu);
        // the NVIDIA card wins over an integrated Radeon, because it is the card a launch would use
        let both = HardwareFacts {
            gpus: vec![
                GpuFacts { name: "AMD Radeon(TM) Graphics".into(), vendor: GpuVendor::Amd, vram_total_mib: 512, vram_free_mib: None, compute_capability: None, driver_version: None, uuid: None },
                GpuFacts { name: "NVIDIA GeForce RTX 4090".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 24_563, vram_free_mib: None, compute_capability: Some((8, 9)), driver_version: None, uuid: None },
            ],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: None,
        };
        assert_eq!(HwClass::of(&both), HwClass::Nvidia(NvidiaGen::Ada));
    }

    #[test]
    fn every_class_has_a_stable_name() {
        let all = [
            HwClass::Nvidia(NvidiaGen::Blackwell),
            HwClass::Nvidia(NvidiaGen::Ada),
            HwClass::Nvidia(NvidiaGen::Ampere),
            HwClass::Nvidia(NvidiaGen::Turing),
            HwClass::Nvidia(NvidiaGen::PascalVolta),
            HwClass::Nvidia(NvidiaGen::Other),
            HwClass::Amd(AmdFamily::Rdna1),
            HwClass::Amd(AmdFamily::Rdna2),
            HwClass::Amd(AmdFamily::Rdna3),
            HwClass::Amd(AmdFamily::Rdna4),
            HwClass::Amd(AmdFamily::Igpu),
            HwClass::Amd(AmdFamily::Unknown),
            HwClass::Intel(IntelKind::Arc),
            HwClass::Intel(IntelKind::ArcG31),
            HwClass::Intel(IntelKind::Integrated),
            HwClass::Cpu,
        ];
        let mut seen = std::collections::BTreeSet::new();
        for c in all {
            assert!(seen.insert(c.as_str()), "{} is used twice", c.as_str());
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_registry_read_describes_this_pc_without_starting_anything() {
        // On this PC (an RTX 5070 Ti) the class key holds at least the NVIDIA adapter. The test states what the read
        // must never do rather than what a particular PC has: no started program, and no vendor it cannot name.
        for g in probe_display_adapters() {
            assert!(!g.name.trim().is_empty());
            assert_ne!(g.vendor, GpuVendor::Other, "{}", g.name);
        }
    }
}
