//! The three sets of graphics cards a launch has, and which one every figure is computed from.
//!
//! Plinth used to have one set: what the person asked for (`Devices`, `auto` meaning every card that suits the build). Everything
//! a start depends on was computed from it — the video memory the context was sized from, the estimator's budget, the plan's
//! note — and the engine was assumed to run on all of them. That held for llama.cpp and for Strata's `--gpu LIST` build, and was
//! wrong for the rest: the native `.strata` route takes one `--device`, Basalt's config names one card, PolyStrata takes no device
//! list at all, and a llama.cpp build whose device list cannot be matched to the probe is started with no `--device` and picks its
//! own cards.
//!
//! So there are three sets, and each is named:
//!
//! * **Requested** — [`Devices`]: what the person chose (`auto`, `cpu`, or card numbers), never replaced by Plinth.
//! * **Supported** — [`Supported`]: what the engine build's own `--help` (or config) actually allows, from [`crate::multigpu`]:
//!   a device list, one device, a spread over every device it sees, nothing at all (it picks), or unknown.
//! * **Effective** — [`GpuPlan::effective`]: the cards that will really run. This is the only set any figure is computed from,
//!   and when the engine decides silently it is **unknown**: [`GpuPlan::unknown`] says why, [`GpuPlan::memory`] is
//!   [`GpuMemory::Unknown`], and no summed figure is ever presented as if it were used.
//!
//! A person's own extra arguments that name the cards take precedence over the generated flags ([`crate::multigpu::UserArgs`]),
//! and the plan says so; a chosen card that is missing or has no readable facts keeps being the request, with a warning and an
//! unknown figure rather than a substitute card.

use serde::Serialize;

use crate::devices::GpuBinding;
use crate::hardware::{Devices, GpuSet, GpuVendor, HardwareFacts};
use crate::multigpu::{self, Policy, ValueForm};
use crate::types::Backend;

/// What the engine build allows, in the words the plan and the API use.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Supported {
    /// The build takes a list of device numbers in this flag, in this form.
    DeviceList { flag: &'static str, form: ValueForm },
    /// The build takes this flag once per device.
    RepeatedDevice { flag: &'static str },
    /// The build takes one device number and one only.
    OneDevice { flag: &'static str },
    /// The build takes a list of cards in this flag, but documents nothing that spreads the model over them: the list selects the
    /// cards the engine may see, and the model stays on one of them (Strata `0.1.77`: `--gpu 0,1` ran on card 0 alone).
    ListSelectsOne { flag: &'static str },
    /// The build takes a list of cards in this flag **and** a spread flag its own `--help` never prints, which the build itself
    /// accepts: Strata `0.1.77` documents `--gpu LIST` and nothing that spreads the model, yet `--serve --layer-split bogus` makes it
    /// print the flag's grammar and a real `--layer-split auto` start splits a GGUF model over two cards (K=39 on the owner's PC).
    /// The list selects the cards; `--layer-split auto` spreads over them.
    ListAndSplit { flag: &'static str, form: ValueForm },
    /// The build spreads over every device it sees once the flags are added, and cannot be limited to a chosen subset.
    SpreadsAll,
    /// The build spreads by weight over the devices named (`--layer-split auto` with `--tensor-split`).
    TensorSplit,
    /// The help names devices but not how several are given: Plinth does not name several cards.
    Unclear { why: String },
    /// The build documents no device flag: it picks the cards itself.
    ChoosesItself,
    /// The build could not be asked: unknown, never a "no".
    Unknown,
}

impl Supported {
    /// This support from the build's policy, with the form the flag documents.
    pub fn of(policy: &Policy, form: Option<ValueForm>) -> Supported {
        match policy {
            Policy::DeviceList { flag, .. } => Supported::DeviceList { flag: *flag, form: form.unwrap_or(ValueForm::Comma) },
            Policy::RepeatedDevice { flag } => Supported::RepeatedDevice { flag: *flag },
            Policy::OneDevice { flag } => Supported::OneDevice { flag: *flag },
            Policy::ListSelectsOne { flag } => Supported::ListSelectsOne { flag: *flag },
            Policy::SpreadsAll { .. } => Supported::SpreadsAll,
            Policy::TensorSplit => Supported::TensorSplit,
            Policy::Unclear { why } => Supported::Unclear { why: why.clone() },
            Policy::ChoosesItself => Supported::ChoosesItself,
            Policy::Unknown => Supported::Unknown,
        }
    }

    /// A stable name for logs, JSON and tests.
    pub fn as_str(&self) -> &'static str {
        match self {
            Supported::DeviceList { .. } => "device_list",
            Supported::RepeatedDevice { .. } => "repeated_device",
            Supported::OneDevice { .. } => "one_device",
            Supported::ListSelectsOne { .. } => "list_selects_one",
            Supported::ListAndSplit { .. } => "list_and_split",
            Supported::SpreadsAll => "spreads_all",
            Supported::TensorSplit => "tensor_split",
            Supported::Unclear { .. } => "unclear",
            Supported::ChoosesItself => "chooses_itself",
            Supported::Unknown => "unknown",
        }
    }

    /// Whether this build can be told to run on several cards Plinth names.
    pub fn names_several(self) -> bool {
        matches!(self, Supported::DeviceList { .. } | Supported::RepeatedDevice { .. } | Supported::TensorSplit | Supported::ListAndSplit { .. })
    }
}

/// The video memory one launch may use, and whether Plinth can read it at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GpuMemory {
    /// The effective set's figures. `free_mib` is `None` when one card of it does not report it (never a partial sum).
    Known { total_mib: u64, free_mib: Option<u64> },
    /// The engine picks its own cards: Plinth has no figure for what it will use, and a sum of the requested cards would be a
    /// claim about cards that may stay idle.
    Unknown { why: String },
}

impl GpuMemory {
    pub fn known(&self) -> bool {
        matches!(self, GpuMemory::Known { .. })
    }

    /// Free video memory in bytes, when the whole effective set reports it.
    pub fn free_bytes(&self) -> Option<u64> {
        match self {
            GpuMemory::Known { free_mib: Some(f), .. } => Some(f * (1 << 20)),
            _ => None,
        }
    }

    /// Total video memory in bytes, when it is known.
    pub fn total_bytes(&self) -> Option<u64> {
        match self {
            GpuMemory::Known { total_mib, .. } => Some(total_mib * (1 << 20)),
            GpuMemory::Unknown { .. } => None,
        }
    }
}

/// Which cards one launch really uses, and the arguments that make it do so.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuPlan {
    /// What the person asked for; never replaced.
    pub requested: Devices,
    /// What this build allows.
    pub supported: Supported,
    /// The cards that will really run, in probe order. Empty when the engine picks its own (`unknown`), or for a CPU start.
    pub effective: GpuSet,
    /// Set when Plinth cannot tell which cards the engine runs: `effective` is then empty and every figure is unknown.
    pub unknown: Option<String>,
    /// The one card a figure *may* be based on when the engine's own choice cannot be read. Never presented as the set that runs.
    pub assumed: GpuSet,
    /// The arguments Plinth writes for the cards (`--gpu 0,1`, `--layer-split auto`, `--device CUDA0,CUDA1`, ...).
    pub args: Vec<String>,
    /// Environment the launch needs so the engine sees exactly these cards, for an engine with no device list of its own
    /// (PolyStrata: `CUDA_VISIBLE_DEVICES`, because its `--layer-split auto` spreads over every CUDA device the process sees).
    pub env: Vec<(String, String)>,
    /// The backend binding of a llama.cpp launch (its `--device` ids and the PCI bus order).
    pub binding: GpuBinding,
    /// Sentences for the plan: why this set, why not the requested one, what Plinth cannot confirm.
    pub notes: Vec<String>,
}

impl Default for Supported {
    fn default() -> Self {
        Supported::Unknown
    }
}

impl Default for GpuPlan {
    fn default() -> Self {
        GpuPlan {
            requested: Devices::Auto,
            supported: Supported::Unknown,
            effective: GpuSet::default(),
            unknown: None,
            assumed: GpuSet::default(),
            args: Vec::new(),
            env: Vec::new(),
            binding: GpuBinding::Unneeded,
            notes: Vec::new(),
        }
    }
}

impl GpuPlan {
    /// A launch that stays on the processor: nothing on a card, and nothing to explain.
    pub fn cpu(requested: Devices, supported: Supported) -> GpuPlan {
        GpuPlan { requested, supported, ..GpuPlan::default() }
    }

    /// A launch whose engine runs on these cards, named by `args`.
    pub fn cards(requested: Devices, supported: Supported, effective: GpuSet, args: Vec<String>) -> GpuPlan {
        GpuPlan { requested, supported, effective, args, ..GpuPlan::default() }
    }

    /// A launch whose engine picks its own cards: `why` says what Plinth cannot read, and `assumed` is the one card a figure may be
    /// based on (the best of the request, or empty when nothing was asked for).
    pub fn engine_chooses(requested: Devices, supported: Supported, why: impl Into<String>, assumed: GpuSet, args: Vec<String>) -> GpuPlan {
        GpuPlan { requested, supported, effective: GpuSet::default(), unknown: Some(why.into()), assumed, args, ..GpuPlan::default() }
    }

    /// One card chosen by Plinth out of a set that is all there is: the effective set of a single-card route.
    pub fn one_of(requested: Devices, supported: Supported, card: usize, args: Vec<String>) -> GpuPlan {
        GpuPlan { requested, supported, effective: GpuSet { indices: vec![card] }, args, ..GpuPlan::default() }
    }

    /// This plan with a sentence added to its notes.
    pub fn with_note(mut self, note: impl Into<String>) -> GpuPlan {
        let note = note.into();
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
        self
    }

    /// This plan with the environment the engine reads its cards from (`CUDA_VISIBLE_DEVICES` and the CUDA device order).
    pub fn with_env(mut self, env: Vec<(String, String)>) -> GpuPlan {
        self.env = env;
        self
    }

    /// The `CUDA_VISIBLE_DEVICES`/`CUDA_DEVICE_ORDER` binding of a set of probed cards: the engine then sees exactly these cards, in
    /// the order Plinth lists them, and `--layer-split auto` spreads over them instead of over every card in the PC.
    pub fn cuda_visibility(indices: &[usize]) -> Vec<(String, String)> {
        vec![
            ("CUDA_DEVICE_ORDER".to_string(), "PCI_BUS_ID".to_string()),
            ("CUDA_VISIBLE_DEVICES".to_string(), indices.iter().map(usize::to_string).collect::<Vec<_>>().join(",")),
        ]
    }

    /// The visibility binding for the runtime of a build's own backend, from the **vendor ordinals** of the chosen cards
    /// (`HardwareFacts::vendor_indices`): CUDA reads `CUDA_VISIBLE_DEVICES`, the HIP runtime reads `HIP_VISIBLE_DEVICES`, and
    /// Level Zero/SYCL reads `ZE_AFFINITY_MASK` (with `ONEAPI_DEVICE_SELECTOR` kept at the level-zero GPU selector unless the
    /// person already set it). A binding on a CUDA build must never be used for a HIP or SYCL one: the variable would name a
    /// runtime the engine does not load, and the card the plan sized from would not be the card that runs. Empty means no
    /// binding (one card named by the engine's own flag, or no card).
    pub fn visibility(backend: Backend, indices: &[usize]) -> Vec<(String, String)> {
        if indices.is_empty() {
            return Vec::new();
        }
        let words = indices.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
        if backend.is_hip() {
            vec![("HIP_VISIBLE_DEVICES".to_string(), words)]
        } else if backend == Backend::Sycl {
            vec![("ZE_AFFINITY_MASK".to_string(), words), ("ONEAPI_DEVICE_SELECTOR".to_string(), "level_zero:gpu".to_string())]
        } else {
            Self::cuda_visibility(indices)
        }
    }

    /// The sentence a one-card route needs when more than one card was asked for: which card runs, and which stay idle. Nothing is
    /// refused — the plan says what the engine's own flags allow.
    ///
    /// Not for a build that was not asked ([`Supported::Unknown`]) or one whose list selects a card without spreading the model
    /// ([`Supported::ListSelectsOne`]): neither is a one-card *route*, and each already says in its own note what it knows and what
    /// the engine's help allows. Claiming "this route takes one graphics card" there would be a decision Plinth did not make. Nor for
    /// a build that does spread ([`Supported::ListAndSplit`]) but whose cards Plinth could not all name: that note says why it is one
    /// card here, and "this route takes one card" would be the wrong reason.
    pub fn explain_single(mut self, hw: &HardwareFacts, requested: &GpuSet) -> GpuPlan {
        if self.effective.len() == 1
            && requested.len() > 1
            && !matches!(
                self.supported,
                Supported::Unknown | Supported::ListSelectsOne { .. } | Supported::ListAndSplit { .. } | Supported::ChoosesItself
            )
            && !self.notes.iter().any(|n| n.contains("takes one"))
        {
            let idle: Vec<String> = requested
                .indices
                .iter()
                .filter(|i| !self.effective.indices.contains(i))
                .filter_map(|i| hw.gpus.get(*i))
                .map(|g| g.name.clone())
                .collect();
            let running = self.effective.names(hw).join(" + ");
            let note = format!(
                "This route takes one graphics card, so this launch uses {running}{}; nothing is refused. Choose a card in Parameters (or `--devices`) to use another one.",
                if idle.is_empty() { String::new() } else { format!(" and cards {} stay idle", idle.join(", ")) }
            );
            self.notes.push(note);
        }
        self
    }

    /// This plan with the person's own extra arguments taken into account: their flags win over Plinth's, which are dropped, and the
    /// effective set becomes unknown (the engine reads what the person wrote, not what Plinth would have written). The best card of
    /// what Plinth would have used stays as the **assumed** card an estimate may be based on, marked unknown.
    pub fn with_user_args(mut self, hw: &HardwareFacts, user: &multigpu::UserArgs) -> GpuPlan {
        if user.flags.is_empty() {
            return self;
        }
        if let Some(note) = multigpu::user_args_conflict(user) {
            self = self.with_note(note);
        }
        if user.cards.is_some() {
            // the person named the cards: Plinth's generated flags step back, and what the engine makes of them is its own answer
            if self.assumed.is_empty() {
                if let Some(c) = hw.best_card(&self.effective, None, None) {
                    self.assumed = GpuSet { indices: vec![c] };
                }
            }
            self.args.clear();
            self.effective = GpuSet::default();
            self.unknown = Some(format!(
                "your own extra arguments name the cards ({}), so the engine reads those and Plinth cannot tell which cards it will use",
                user.flags.join(", ")
            ));
            self.binding = GpuBinding::Unneeded;
            // the binding Plinth made is for the cards it named; the person's own answer replaces it, not adds to it
            self.env.clear();
            if let Some(note) = multigpu::user_args_note(user) {
                self = self.with_note(note);
            }
        } else if user.spread {
            // a spread decided by hand: Plinth's own spread arguments would be a second answer
            if matches!(
                self.supported,
                Supported::SpreadsAll
                    | Supported::TensorSplit
                    | Supported::DeviceList { .. }
                    | Supported::RepeatedDevice { .. }
                    | Supported::ListSelectsOne { .. }
                    | Supported::ListAndSplit { .. }
            ) {
                self.args.clear();
                self = self.with_note("Plinth's own collection of spread arguments was left out because your extra arguments decide the spread themselves.");
            }
        }
        self
    }

    /// The memory figure of this launch, from the effective set and nothing else.
    pub fn memory(&self, hw: &HardwareFacts) -> GpuMemory {
        if let Some(why) = &self.unknown {
            return GpuMemory::Unknown { why: why.clone() };
        }
        if self.effective.is_empty() {
            return GpuMemory::Known { total_mib: 0, free_mib: None };
        }
        GpuMemory::Known { total_mib: self.effective.total_mib(hw), free_mib: self.effective.free_mib(hw) }
    }

    /// The cards a memory estimate is computed from: the effective set, or — when the engine decides silently — the one card that
    /// may be behind it (see [`assumed`](Self::assumed)). The figure it produces is marked unknown by [`memory`](Self::memory).
    pub fn estimate_set(&self, _hw: &HardwareFacts) -> GpuSet {
        match self.unknown {
            None => self.effective.clone(),
            Some(_) => self.assumed.clone(),
        }
    }

    /// One card really runs (or one card is the whole assumption).
    pub fn single(&self) -> bool {
        self.effective.len() == 1 || (self.unknown.is_some() && self.assumed.len() == 1)
    }

    /// The cards' names, for a note.
    pub fn names(&self, hw: &HardwareFacts) -> Vec<String> {
        self.effective.names(hw)
    }

    /// A note for a set of cards of several architectures: a build has kernels for the architectures it was compiled for, so a
    /// spread over cards it does not cover may fail. A warning, never a refusal (see `fit::judge`).
    pub fn architecture_note(&self, hw: &HardwareFacts) -> Option<String> {
        if self.effective.is_empty() || !self.effective.is_multi() {
            return None;
        }
        let mut kinds: Vec<&'static str> = Vec::new();
        for i in &self.effective.indices {
            if let Some(g) = hw.gpus.get(*i) {
                let k = crate::hwclass::HwClass::of_card(g).as_str();
                if !kinds.contains(&k) {
                    kinds.push(k);
                }
            }
        }
        if kinds.len() < 2 {
            return None;
        }
        let key = |k: &str| k.replace('_', " ");
        Some(format!(
            "The cards this launch spreads over are not of one architecture ({}). A build carries kernels for the architectures it was compiled for, so a card it does not cover can make the start fail or leave that card idle; nothing is refused here. Choose one card in Parameters (or `--devices n`) to start on one the build is known to cover.",
            kinds.iter().map(|k| key(k)).collect::<Vec<_>>().join(" and ")
        ))
    }

    /// Warnings this plan itself carries: the engine's own choice of cards, a mixed-architecture set, and a requested set the
    /// build cannot be given.
    pub fn warnings(&self, hw: &HardwareFacts) -> Vec<String> {
        let mut out: Vec<String> = self.notes.clone();
        if let Some(note) = self.architecture_note(hw) {
            out.push(note);
        }
        if let Some(why) = &self.unknown {
            out.push(format!("Plinth cannot tell which graphics cards this launch will use ({why}), so its video memory is unknown: no figure here is a sum of the cards you asked for."));
        }
        out
    }

    /// The JSON a fit report, the plan and the desktop read: the three sets named, and the figures only when they are known.
    pub fn summary(&self, hw: &HardwareFacts) -> GpuSummary {
        let memory = self.memory(hw);
        let effective_names = self.effective.names(hw);
        GpuSummary {
            requested: self.requested.to_string(),
            supported: self.supported.as_str().to_string(),
            effective: self.effective.indices.clone(),
            effective_names,
            cards: self.effective.len(),
            single: self.single(),
            memory_known: memory.known(),
            total_mib: memory.total_bytes().map(|b| b >> 20),
            free_mib: memory.free_bytes().map(|b| b >> 20),
            unknown: self.unknown.clone(),
            requested_cards: hw.select_gpus(&self.requested, None).len(),
        }
    }
}

/// The three sets and the figures, as JSON: one source of truth for the plan, the fit report and the desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct GpuSummary {
    /// `auto`, `cpu` or `0,1`: what was asked for.
    pub requested: String,
    /// `device_list`, `one_device`, `spreads_all`, `chooses_itself`, `unclear` or `unknown`: what the build allows.
    pub supported: String,
    /// Probe indices of the cards that will really run; empty when the engine picks, or for a CPU start.
    pub effective: Vec<usize>,
    pub effective_names: Vec<String>,
    /// The number of cards that run.
    pub cards: usize,
    /// One card really runs (or one card is the whole assumption).
    pub single: bool,
    /// Whether the video memory figures below are real: never when the engine picks its own cards.
    pub memory_known: bool,
    pub total_mib: Option<u64>,
    pub free_mib: Option<u64>,
    /// Why the figures are unknown, when they are.
    pub unknown: Option<String>,
    /// How many cards the request named (0 for a processor start): when more were asked for than run, the plan says so.
    pub requested_cards: usize,
}

impl GpuSummary {
    /// Nothing known about the cards (a fit report made without an adapter): the requested set as it was written.
    pub fn unplanned(requested: &Devices) -> GpuSummary {
        GpuSummary { requested: requested.to_string(), supported: Supported::Unknown.as_str().into(), ..GpuSummary::default() }
    }
}

/// The vendor a card set was chosen for, in the words a note uses.
pub fn vendor_word(vendor: Option<GpuVendor>) -> &'static str {
    match vendor {
        Some(GpuVendor::Nvidia) => "NVIDIA",
        Some(GpuVendor::Amd) => "AMD",
        Some(GpuVendor::Intel) => "Intel",
        Some(GpuVendor::Other) | None => "graphics",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::GpuFacts;

    fn card(name: &str, vendor: GpuVendor, mib: u64, free: Option<u64>, cc: Option<(u32, u32)>) -> GpuFacts {
        GpuFacts { name: name.into(), vendor, vram_total_mib: mib, vram_free_mib: free, compute_capability: cc, driver_version: None, uuid: None }
    }

    fn two() -> HardwareFacts {
        HardwareFacts {
            gpus: vec![
                card("Small Ada", GpuVendor::Nvidia, 8192, Some(7000), Some((8, 9))),
                card("Big Blackwell", GpuVendor::Nvidia, 24576, Some(20000), Some((12, 0))),
            ],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: Some(20 << 30),
        }
    }

    #[test]
    fn the_visibility_binding_follows_the_build_s_own_runtime() {
        // The same chosen card numbers bind through different variables: a CUDA build reads CUDA_VISIBLE_DEVICES, a HIP
        // build HIP_VISIBLE_DEVICES, a SYCL build ZE_AFFINITY_MASK (+ the level-zero selector). A CUDA binding on a HIP
        // build would name a runtime the engine does not load.
        assert_eq!(
            GpuPlan::visibility(Backend::Cuda13, &[0, 2]),
            [("CUDA_DEVICE_ORDER".to_string(), "PCI_BUS_ID".to_string()), ("CUDA_VISIBLE_DEVICES".to_string(), "0,2".to_string())]
        );
        for hip in [Backend::HipRdna1, Backend::HipRdna2, Backend::HipRdna3, Backend::HipRdna4, Backend::HipIgpu] {
            assert_eq!(GpuPlan::visibility(hip, &[0, 2]), [("HIP_VISIBLE_DEVICES".to_string(), "0,2".to_string())], "{hip:?}");
            assert!(!GpuPlan::visibility(hip, &[0, 2]).iter().any(|(k, _)| k == "CUDA_VISIBLE_DEVICES"), "{hip:?}");
        }
        assert_eq!(
            GpuPlan::visibility(Backend::Sycl, &[1]),
            [("ZE_AFFINITY_MASK".to_string(), "1".to_string()), ("ONEAPI_DEVICE_SELECTOR".to_string(), "level_zero:gpu".to_string())]
        );
        assert!(GpuPlan::visibility(Backend::Cuda13, &[]).is_empty(), "no card, no binding");
    }

    #[test]
    fn a_two_card_plan_reports_both_cards_and_their_total() {
        let hw = two();
        let set = hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia));
        let plan = GpuPlan::cards(Devices::Auto, Supported::DeviceList { flag: "--gpu", form: ValueForm::Comma }, set, vec!["--gpu".into(), "0,1".into()]);
        assert_eq!(plan.memory(&hw), GpuMemory::Known { total_mib: 32_768, free_mib: Some(27_000) });
        let s = plan.summary(&hw);
        assert_eq!((s.cards, s.memory_known, s.total_mib, s.free_mib, s.single), (2, true, Some(32_768), Some(27_000), false));
        assert!(!plan.warnings(&hw).iter().any(|w| w.contains("cannot tell which graphics cards")));
    }

    #[test]
    fn a_single_card_estimate_is_that_card_and_never_the_sum_of_the_request() {
        let hw = two();
        // the native route takes one card: the best of the two (newer architecture first), and the figure is that card's
        let best = hw.best_card(&hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia)), Some(GpuVendor::Nvidia), Some(GpuVendor::Nvidia)).unwrap();
        let plan = GpuPlan::one_of(Devices::Auto, Supported::OneDevice { flag: "--device" }, best, vec!["--device".into(), "1".into()]);
        assert!(plan.single());
        assert_eq!(plan.memory(&hw), GpuMemory::Known { total_mib: 24_576, free_mib: Some(20_000) });
        assert_eq!(plan.summary(&hw).cards, 1);
    }

    #[test]
    fn an_engine_that_picks_its_own_cards_has_no_memory_figure_and_says_so() {
        let hw = two();
        let assumed = hw.select_gpus(&Devices::Cards(vec![0]), Some(GpuVendor::Nvidia));
        let plan = GpuPlan::engine_chooses(Devices::Auto, Supported::ChoosesItself, "the build documents no device flag", assumed, vec![]);
        // the estimate is computed from the one card that may be behind it, and the figure is marked unknown
        assert_eq!(plan.estimate_set(&hw).indices, [0]);
        assert_eq!(plan.memory(&hw), GpuMemory::Unknown { why: "the build documents no device flag".into() });
        assert!(plan.memory(&hw).free_bytes().is_none());
        let s = plan.summary(&hw);
        assert!(!s.memory_known && s.total_mib.is_none() && s.effective.is_empty(), "{s:?}");
        assert!(plan.warnings(&hw).iter().any(|w| w.contains("no figure here is a sum of the cards you asked for")));
    }

    #[test]
    fn a_cpu_start_has_no_cards_and_a_known_zero() {
        let hw = two();
        let plan = GpuPlan::cpu(Devices::Cpu, Supported::OneDevice { flag: "--device" });
        assert_eq!(plan.memory(&hw), GpuMemory::Known { total_mib: 0, free_mib: None });
        assert!(plan.effective.is_empty() && !plan.single());
    }

    #[test]
    fn a_spread_over_cards_of_two_architectures_is_a_warning() {
        let hw = two();
        let set = hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia));
        let plan = GpuPlan::cards(Devices::Auto, Supported::DeviceList { flag: "--gpu", form: ValueForm::Comma }, set, vec![]);
        let note = plan.architecture_note(&hw).unwrap_or_default();
        assert!(note.contains("not of one architecture") && note.contains("nvidia ada") && note.contains("nvidia blackwell"), "{note}");
        // one architecture is not a warning, and neither is one card
        let mut one = hw.clone();
        one.gpus[0].compute_capability = Some((12, 0));
        let set = one.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia));
        assert!(GpuPlan::cards(Devices::Auto, Supported::DeviceList { flag: "--gpu", form: ValueForm::Comma }, set, vec![]).architecture_note(&one).is_none());
    }

    #[test]
    fn the_persons_own_device_arguments_win_and_the_generated_ones_step_back() {
        let hw = two();
        let set = hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia));
        let plan = GpuPlan::cards(Devices::Auto, Supported::DeviceList { flag: "--gpu", form: ValueForm::Comma }, set.clone(), vec!["--gpu".into(), "0,1".into()])
            .with_user_args(&hw, &multigpu::user_device_args(&["--device".into(), "CUDA1".into()]));
        assert!(plan.args.is_empty(), "no second answer: {plan:?}");
        assert!(plan.unknown.is_some() && plan.effective.is_empty());
        assert!(plan.notes.iter().any(|n| n.contains("passed last")), "{:?}", plan.notes);
        // a spread of the person's own: Plinth's collection steps back, the plan says so, and the cards stay unknown
        let spread = multigpu::user_device_args(&["--layer-split".into(), "auto".into()]);
        let plan = GpuPlan::cards(Devices::Auto, Supported::SpreadsAll, set, vec!["--layer-split".into(), "auto".into()]).with_user_args(&hw, &spread);
        assert!(plan.args.is_empty() && plan.notes.iter().any(|n| n.contains("left out")), "{plan:?}");
    }
}
