//! Does this model fit in the memory that is free right now?
//!
//! The resource check behind auto-load (a request names a model that is not running) and behind the
//! "can I load this?" question of a UI. It uses the same estimator as the model hub
//! ([`plinth_hub::estimate`]), fed with the real files on disk and the launch the adapter would make:
//! the engine's context and offload choice, the vision projector, a draft model, MTP blocks.
//!
//! Nothing here starts a process, changes a file or unloads a model. The answer is a [`FitReport`];
//! when `fits` is false, `code` is a stable machine name and `message` says it in words.
//!
//! **The answer is a diagnostic, never a gate** (owner's rule, 2026-12-12): `fits: false` says what the estimate thinks, and
//! no start is refused for it. `plinth models fit` prints it and exits 2, `POST /plinth/v1/models/fit` returns it, the app
//! shows it — and a start goes on to the engine, whose own answer is what a person gets. What still refuses is structural and
//! is not an estimate: `needs_preparation`, `engine_unavailable` and `vram_unreadable` (the auto-load path names them in
//! `structural_refusal`).
//!
//! Error codes: `not_enough_vram`, `not_enough_ram`, `needs_preparation` (the engine would have to convert files
//! first), `estimate_unavailable` (the model file cannot be read), `engine_unavailable` (the adapter cannot plan the
//! launch, for example no build is installed).
//!
//! What the numbers are: free video memory (NVML) and free RAM (the OS) now, against the estimate with
//! headroom ([`VRAM_HEADROOM_BYTES`], [`RAM_HEADROOM_BYTES`]). The file-backed weights of a mapped model are not counted as
//! memory that must be free: what has to fit is the conversation memory, the compute buffers and the process itself, so a model
//! the engine can page in runs (audit row 25). PolyStrata's 11.5 GB table is a note, never a refusal (row 22). A start a
//! person asked for is worded as a warning when the estimate says tight, and a start nobody watches gets the code instead —
//! the difference is only in how the report says it, since neither stops a start. Free RAM that cannot be read passes with a note. The estimate for plain llama.cpp
//! models is calibrated; the figures for the projector, draft and MTP blocks and for the Strata family are not measured, and the
//! notes say so.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use plinth_core::msg::Code;
use plinth_hub::compat::LlamaCppBuild;
use plinth_hub::estimate::{
    overhead_for, Estimator, ExtraCost, ExtraModel, Hardware, KvType, ModelShape, Offload, Overhead, Plan, WeightProfile,
};
use plinth_hub::gguf::{parse_header, GgufHeader, ParseOutcome};
use plinth_hub::probe::offload_label;
use serde::Serialize;

use crate::adapter::EngineAdapter;
use crate::gpuplan::{GpuMemory, GpuPlan, GpuSummary};
use crate::hardware::{GpuSet, HardwareFacts};
use crate::llama_cpp::{CpuMoe, Offload as LlamaOffload};
use crate::types::{Backend, CacheType, EngineId, LaunchOptions, ModelFiles, PresetId, SupportLevel};
use crate::vision;

/// PolyStrata maps its 11.5 GB per-layer embedding table into memory. This is the free RAM the verified run had, and it is a
/// **note**, not a gate: the pages are file-backed and clean, so the OS can evict them and the engine can read them back from
/// disk (audit row 22). The desktop has the same constant for its own label (`plinth-desktop/src/real/qeng.rs`); Strata and
/// Basalt have no such figure.
pub const POLYSTRATA_FREE_RAM_BYTES: u64 = 12_000_000_000;
/// Video memory kept free on top of the estimate (display, other programs).
pub const VRAM_HEADROOM_BYTES: u64 = 256 << 20;
/// RAM kept free on top of the estimate.
pub const RAM_HEADROOM_BYTES: u64 = 1 << 30;

const MIB: u64 = 1 << 20;
const HEADER_START: u64 = 8 * MIB;
const HEADER_CAP: u64 = 512 * MIB;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FitReport {
    pub fits: bool,
    /// Stable machine name of the refusal; `None` when it fits.
    pub code: Option<String>,
    /// One English sentence for logs, the CLI and API clients, whether it fits or not.
    pub message: String,
    /// The parameters of `code` (`plinth_core::msg`): what the UI needs to word the refusal in its own language.
    pub params: serde_json::Map<String, serde_json::Value>,
    pub engine: EngineId,
    /// False when no estimate could be made (the figures are then 0 and `notes` says why).
    pub estimated: bool,
    pub context: Option<u32>,
    /// Where the weights go, in words ("fully on the GPU", "CPU only", ...).
    pub offload: Option<String>,
    pub need_vram_bytes: u64,
    /// All of the system RAM the model may touch; the file-backed weights in it can be paged out.
    pub need_ram_bytes: u64,
    /// The part of [`Self::need_ram_bytes`] that must be free at once: the conversation memory, the compute buffers and the
    /// process itself. It is what a start needs even when the weight file is mapped and mostly read from disk (the audit's
    /// row 25: a mapped expert weight need not be free before the start).
    pub need_ram_private_bytes: u64,
    pub free_vram_bytes: Option<u64>,
    pub free_ram_bytes: Option<u64>,
    /// What the projector, draft model and MTP blocks add.
    pub extras: Vec<ExtraCost>,
    pub notes: Vec<String>,
    /// Legacy wire field. The estimator never forces a CPU launch.
    pub cpu_fallback: bool,
    /// The three card sets and their figures (see [`crate::gpuplan`]): requested, supported and effective, and the video memory
    /// only when it is known. `None` when no adapter was asked (the [`estimate`] path).
    #[serde(default)]
    pub gpus: Option<GpuSummary>,
    /// What Plinth could not **confirm**: a device mapping it could not make, a card that does not report its free video memory,
    /// a set of mixed architectures, an engine that picks its own cards. These are warnings, and `fits` stays true: a refusal is
    /// for a confirmed no (see [`gpu_blocks`]), never for an estimate Plinth could not read.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconfirmed: Vec<String>,
}

impl FitReport {
    /// Adds a parameter of the code.
    pub fn with(mut self, name: &str, value: impl Into<serde_json::Value>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }

    /// A report that says no, with a code and a sentence.
    pub fn refuse(engine: EngineId, code: Code, message: impl Into<String>) -> Self {
        FitReport {
            fits: false,
            code: Some(code.as_str().into()),
            message: message.into(),
            params: serde_json::Map::new(),
            engine,
            estimated: false,
            context: None,
            offload: None,
            need_vram_bytes: 0,
            need_ram_bytes: 0,
            need_ram_private_bytes: 0,
            free_vram_bytes: None,
            free_ram_bytes: None,
            extras: vec![],
            notes: vec![],
            cpu_fallback: false,
            gpus: None,
            unconfirmed: vec![],
        }
    }
}

/// The adapter's own plan first (so a missing build, a missing draft file or a conversion that has not run yet is
/// reported as such), then [`estimate`] for the build the plan chose.
pub fn check(adapter: &dyn EngineAdapter, model: &ModelFiles, opts: &LaunchOptions, preset: PresetId, hw: &HardwareFacts) -> FitReport {
    check_mode(adapter, model, opts, preset, hw, false)
}

/// Auto-load checks the same inputs the host will lock, without changing launch options.
pub fn check_auto(
    adapter: &dyn EngineAdapter,
    model: &ModelFiles,
    opts: &LaunchOptions,
    preset: PresetId,
    hw: &HardwareFacts,
    inputs: &crate::inputs::ResolvedInputs,
) -> FitReport {
    let effective = inputs.options(opts);
    let mut r = check_mode(adapter, model, &effective, preset, hw, true);
    for w in inputs.warnings() {
        if !r.notes.contains(w) {
            r.notes.push(w.clone());
        }
    }
    r
}

fn check_mode(adapter: &dyn EngineAdapter, model: &ModelFiles, opts: &LaunchOptions, preset: PresetId, hw: &HardwareFacts, auto: bool) -> FitReport {
    let engine = adapter.id();
    // A `.basalt` pack is Basalt's own file, whatever its name, size or digest: no other engine can be given it, so a fit
    // question that would send it to llama.cpp (the default when nothing was chosen) says which engine reads it instead of
    // reading the pack as a GGUF. Nothing about the pack's identity is decided here.
    if is_basalt_pack(model) && engine != EngineId::Basalt {
        return FitReport::refuse(EngineId::Basalt, Code::EngineUnavailable, "This is a native Basalt pack: only Basalt reads a .basalt file, so no GGUF engine can be given it. Start it with Basalt. Nothing is started.");
    }
    // The same for a `.ninfer` pack: only NInfer reads it, and no GGUF engine can be given it.
    if is_ninfer_pack(model) && engine != EngineId::Ninfer {
        return FitReport::refuse(EngineId::Ninfer, Code::EngineUnavailable, "This is a native NInfer pack: only NInfer reads a .ninfer file, so no GGUF engine can be given it. Start it with NInfer. Nothing is started.");
    }
    let plan = match adapter.plan_for_hardware(model, opts, hw) {
        Ok(p) => p,
        Err(e) => return FitReport::refuse(engine, Code::EngineUnavailable, e.to_string()).with("detail", e.to_string()),
    };
    if is_basalt_pack(model) {
        let support = adapter.probe_model(model, hw);
        if support.level == SupportLevel::Unsupported {
            return FitReport::refuse(EngineId::Basalt, Code::EngineUnavailable, format!("This Basalt pack can only run where Basalt can: {}", support.reasons.join(" "))).with("detail", support.reasons.join(" "));
        }
    }
    if is_ninfer_pack(model) {
        let support = adapter.probe_model(model, hw);
        if support.level == SupportLevel::Unsupported {
            return FitReport::refuse(EngineId::Ninfer, Code::EngineUnavailable, format!("This NInfer pack can only run where NInfer can: {}", support.reasons.join(" "))).with("detail", support.reasons.join(" "));
        }
    }
    let derived_not_ready = plan.derived.as_ref().is_some_and(|d| d.state != "ready");
    if plan.extra_disk_bytes > 0 || derived_not_ready {
        let mut r = FitReport::refuse(
            engine,
            Code::NeedsPreparation,
            "This model has to be prepared for this engine first (a conversion that takes time and disk space), so it cannot be loaded by a request. Load it once from the models page.",
        );
        r.notes = plan.warnings;
        return r;
    }
    // Which cards this launch will really use, from the engine's own build (see [`crate::gpuplan`]): every figure below — the
    // context, the offload, the estimate and the fit — is computed from the effective set, and an engine that picks its own cards
    // gives an honest unknown instead of the requested set's sum.
    let gpus = adapter.gpu_plan(&plan.build, model, hw, opts);
    let mut r = estimate_with(engine, model, opts, preset, plan.build.build.backend, hw, &Mode { auto, gpus: Some(gpus) });
    for w in plan.warnings {
        if !r.notes.contains(&w) {
            r.notes.push(w);
        }
    }
    r
}

/// The estimate for a launch, without asking an adapter. `engine` picks the overhead table and decides whether
/// a vision projector is looked for (only llama.cpp takes one).
pub fn estimate(engine: EngineId, model: &ModelFiles, opts: &LaunchOptions, preset: PresetId, backend: Backend, hw: &HardwareFacts) -> FitReport {
    estimate_with(engine, model, opts, preset, backend, hw, &Mode::default())
}

/// How strict an estimate is: `auto` for a start nobody watches, and which cards the launch really uses.
///
/// `gpus` is the adapter's [`GpuPlan`] — requested, supported, effective. `None` is the no-adapter path ([`estimate`]): the
/// launch is assumed to use the requested set, and nothing is claimed about an engine that might pick its own.
#[derive(Debug, Clone, Default)]
pub struct Mode {
    pub auto: bool,
    pub gpus: Option<GpuPlan>,
}

/// [`estimate`] with its [`Mode`].
pub fn estimate_with(engine: EngineId, model: &ModelFiles, opts: &LaunchOptions, preset: PresetId, backend: Backend, hw: &HardwareFacts, mode: &Mode) -> FitReport {
    let mut notes: Vec<String> = Vec::new();
    let llama = engine == EngineId::LlamaCpp;

    // What was asked for ([`Devices`]): the person's choice, else every card that suits the engine, and none for a launch that
    // stays on the processor. The request is kept as it was made; the figures below never come from it.
    let (requested_cards, cpu_choice_ignored) = hw.launch_gpus(
        opts.tuning.devices.as_ref().unwrap_or(&crate::hardware::Devices::Auto),
        backend.gpu_vendor(),
        backend == Backend::Cpu || (llama && opts.force_cpu),
        engine != EngineId::LlamaCpp,
    );
    if cpu_choice_ignored {
        notes.push(format!("{} runs on a graphics card only, so the CPU choice is not applied and this launch uses every card that suits it.", engine.label()));
    }
    // The cards that will **really** run, and the video memory that follows: the plan's effective set, or the single card its
    // engine's own choice may be behind. With no plan (the no-adapter path) the requested set stands in, as it always did.
    let cards = match &mode.gpus {
        Some(p) => p.estimate_set(hw),
        None => requested_cards.clone(),
    };
    let memory = match &mode.gpus {
        Some(p) => p.memory(hw),
        None => GpuMemory::Known { total_mib: cards.total_mib(hw), free_mib: cards.free_mib(hw) },
    };
    if let Some(p) = &mode.gpus {
        notes.extend(p.notes.iter().cloned());
    }
    if cards.is_multi() && memory.known() {
        notes.push(format!(
            "The launch uses {} graphics cards ({}): {} MiB of video memory, and {} free.",
            cards.len(),
            cards.names(hw).join(" + "),
            cards.total_mib(hw),
            cards.free_mib(hw).map_or_else(|| "an amount that could not be read".to_string(), |f| format!("{f} MiB"))
        ));
    }

    // The launch the engine will make: context and offload. The Strata engines work their context out themselves (from the
    // cards and the RAM, never below the verified 1536), so the estimate is made for that same number, not for one number
    // here and another at the launch.
    let mut effective = opts.clone();
    if cpu_choice_ignored {
        // the launch is made as it will really run: the cards the engine takes
        effective.tuning.devices = Some(crate::hardware::Devices::Auto);
    }
    if matches!(engine, EngineId::Strata | EngineId::Polystrata) {
        let t = crate::control::EngineTuning::for_engine(engine, opts, hw);
        effective.context = Some(crate::control::engine_context_on(preset, opts, model, hw, &t, backend.gpu_vendor(), mode.gpus.as_ref()));
    } else if engine == EngineId::Kvmem {
        effective.context = Some(crate::kvmem::adapter::context_for(preset, opts));
    }
    // Share context defaults, but never present llama.cpp placement as PolyStrata's decision, and never lend llama.cpp's
    // Flash Attention-aware compute reserve to an engine that does not apply that setting.
    let placement = match engine {
        EngineId::LlamaCpp => crate::llama_cpp::PlacementRule::llama_cpp(),
        EngineId::Polystrata | EngineId::Kvmem => crate::llama_cpp::PlacementRule::shared(false, false),
        _ => crate::llama_cpp::PlacementRule::shared(true, true),
    };
    let resolved = crate::llama_cpp::resolve_parts_on_for(model, &effective, backend, preset, hw, mode.gpus.as_ref(), placement);
    notes.extend(resolved.notes.iter().cloned());
    // A cache word the plan could not read is kept for the engine, but no figure is presented as if it had been sized: the
    // report is `estimated: false` and says why. This is the "unknown estimate is marked unknown" rule, not a refusal.
    let unknown_kv = match engine {
        EngineId::LlamaCpp => resolved.kv_unknown,
        EngineId::Strata | EngineId::Polystrata => crate::control::known_kv_bytes(crate::control::effective_kv_word(engine, opts)).is_none(),
        _ => false,
    };
    if unknown_kv {
        notes.push("The conversation-memory type in your extra arguments is not one Plinth can size, so no memory estimate is made; the engine decides at start.".into());
        let mut r = unestimated(engine, hw, &cards, &resolved.context, notes, mode.auto);
        let needs_gpu = launch_uses_gpu(engine, backend, opts, false);
        r.gpus = mode.gpus.as_ref().map(|p| p.summary(hw));
        r.free_vram_bytes = if backend == Backend::Cpu { None } else { memory.free_bytes() };
        apply_gpu_blocks(&mut r, gpu_blocks(hw, backend, needs_gpu, mode.gpus.as_ref(), &requested_cards));
        judge(&mut r, engine, needs_gpu, mode.auto);
        if r.fits {
            r.message = "No estimate: the conversation-memory type cannot be sized. Only the engine's own limits were checked.".into();
        }
        return r;
    }

    // The native packs are not GGUF and have no tensor table to size: they run as they are (the engine owns their memory
    // planning), and are never sent through the GGUF reader for an estimate. Their own engine's limits and the card check
    // still apply.
    if is_basalt_pack(model) || is_ninfer_pack(model) {
        let note = if is_basalt_pack(model) {
            "The native Basalt pack is run as it is; its memory is not estimated from a GGUF header."
        } else {
            "The native NInfer pack is run as it is; its memory is not estimated from a GGUF header."
        };
        notes.push(note.into());
        let mut r = unestimated(engine, hw, &cards, &resolved.context, notes, mode.auto);
        let needs_gpu = launch_uses_gpu(engine, backend, &effective, false);
        r.gpus = mode.gpus.as_ref().map(|p| p.summary(hw));
        // the free video memory of the effective set, and nothing when the engine picks its own cards
        r.free_vram_bytes = if backend == Backend::Cpu { None } else { memory.free_bytes() };
        apply_gpu_blocks(&mut r, gpu_blocks(hw, backend, needs_gpu, mode.gpus.as_ref(), &requested_cards));
        judge(&mut r, engine, needs_gpu, mode.auto);
        if r.fits {
            r.message = "No estimate for this model; only the engine's own limits were checked.".into();
        }
        return r;
    }

    let parsed = match read_model(model) {
        Ok(p) => p,
        Err(why) => {
            if llama {
                return FitReport::refuse(engine, Code::EstimateUnavailable, format!("The model file cannot be read for an estimate: {why}")).with("detail", why);
            }
            // Other engines can take model packs that are not GGUF; the estimate does not apply to them. The graphics
            // card is still needed to run them, so its free memory has to be readable.
            notes.push(format!("No memory estimate could be made ({why})."));
            let mut r = unestimated(engine, hw, &cards, &resolved.context, notes, mode.auto);
            let needs_gpu = launch_uses_gpu(engine, backend, &effective, false);
            r.gpus = mode.gpus.as_ref().map(|p| p.summary(hw));
            r.free_vram_bytes = if backend == Backend::Cpu { None } else { memory.free_bytes() };
            apply_gpu_blocks(&mut r, gpu_blocks(hw, backend, needs_gpu, mode.gpus.as_ref(), &requested_cards));
            judge(&mut r, engine, needs_gpu, mode.auto);
            if r.fits {
                r.message = "No estimate for this model; only the engine's own limits were checked.".into();
            }
            return r;
        }
    };
    let ModelBasis { shape, weights, first } = parsed;

    let cpu_only = cards.is_empty() || backend == Backend::Cpu;
    let est_hw = Hardware {
        gpu_name: (!cards.is_empty()).then(|| cards.names(hw).join(" + ")),
        // the effective set: with several cards the engine spreads the model over all of them, which is exactly what one figure of
        // their total describes. An engine that picks its own cards is sized for the one card that may be behind it, and the report
        // marks that figure unknown (never the requested set's sum).
        vram_bytes: if cpu_only { 0 } else { cards.total_mib(hw) * MIB },
        ram_bytes: hw.ram_total_bytes,
        compute_capability: cards.indices.first().and_then(|i| hw.gpus.get(*i)).and_then(|g| g.compute_capability),
        free_disk_bytes: None,
    };

    // The estimate parameters of the launch, decided in one place (below) so the table and the micro-batch its compute buffer
    // and sliding-window KV are sized for always come together.
    let (overhead, ubatch) = launch_overhead(engine, &resolved, opts);
    let mut est = Estimator::for_engine(&shape, &weights, &est_hw, overhead.engine, ubatch);
    if llama {
        // The same numbers the start will pass: the micro-batch from resolve_parts (the -ub build_args writes) and the Flash
        // Attention setting (-fa on/off); with no -fa the engine keeps its own default, which follows the card.
        est.flash_attention = resolved.flash_attn.unwrap_or_else(|| est.hw.flash_attention_supported());
        notes.push("The estimate is calibrated for plain llama.cpp models.".into());
    } else {
        notes.push(format!("The memory figures for {} are not measured; they use the Strata defaults.", engine.as_str()));
    }
    let (kv_k, kv_v) = kv_types(engine, opts);
    est.kv = kv_k;
    est.kv_v = kv_v;
    let (draft_k, draft_v) = draft_kv_types(engine, opts);
    est.draft_kv = draft_k;
    est.draft_kv_v = draft_v;
    if !llama && crate::control::extra_flag_word(&opts.extra_args, "--kv").is_some() {
        // the person's own argument is the format that runs, so the estimate is made with it rather than with a default they replaced
        notes.push(format!(
            "Your own `--kv {}` is the conversation-memory format of this launch, and the cache is estimated at its size ({} bytes per element, K and V each).",
            crate::control::effective_kv_word(engine, opts),
            crate::control::kv_word_bytes(crate::control::effective_kv_word(engine, opts))
        ));
    }
    // Only the layers that really keep a KV cache are counted: the header's `full_attention_interval` marks the attention layers
    // of a Qwen4-style model (its GDN layers hold no cache, only a small fixed state the estimator adds separately). When the header
    // does not carry that fact, `ModelShape::from_gguf` says so in its own sentence instead of guessing which layers are which, and
    // that sentence is repeated here so the answer shows what is not in the estimate.
    if let Some(guess) = shape.notes.iter().find(|n| n.contains("KV is probably overestimated")) {
        notes.push(guess.clone());
    }

    // Second models loaded next to the main one.
    let mut mmproj_used = false;
    if llama {
        let v = vision::resolve(&model.shards[0], opts.mmproj.as_ref());
        notes.extend(v.warnings.iter().cloned());
        if let Some(file) = &v.file {
            mmproj_used = true;
            match std::fs::metadata(file) {
                Ok(m) => est.extras.push(ExtraModel::mmproj(label_of(file), m.len())),
                Err(e) => notes.push(format!("The vision projector {} could not be measured: {e}", file.display())),
            }
        }
        if let Some(path) = &opts.draft_model {
            // The engine loads the draft with the normal model loader: it reads the first part's split count and opens every part, so
            // the estimate counts the weights of all of them. A split set whose other parts are missing is refused here, before it
            // can be started half-read; the header and the shape still come from the first part.
            let draft = match ModelFiles::from_gguf(path) {
                Ok(d) => d,
                Err(why) => {
                    return FitReport::refuse(engine, Code::EstimateUnavailable, format!("The draft model {} cannot be read: {why}", path.display()))
                        .with("detail", format!("{}: {why}", path.display()));
                }
            };
            let first = draft.first();
            match read_single(first) {
                Ok((h, _size)) => {
                    let traits = LlamaCppBuild::pinned().traits(h.architecture().unwrap_or(""));
                    match ModelShape::from_gguf(&h, &traits) {
                        Ok(s) => est.extras.push(ExtraModel::draft(label_of(first), &s, draft.total_bytes)),
                        Err(e) => {
                            return FitReport::refuse(engine, Code::EstimateUnavailable, format!("The draft model {} cannot be sized: {e}", first.display()))
                                .with("detail", format!("{}: {e}", first.display()));
                        }
                    }
                }
                Err(why) => {
                    return FitReport::refuse(engine, Code::EstimateUnavailable, format!("The draft model {} cannot be read: {why}", first.display()))
                        .with("detail", format!("{}: {why}", first.display()));
                }
            }
        }
        if opts.mtp {
            match mtp_extra(&first, &shape, &weights, model) {
                Some(x) => est.extras.push(x),
                None => notes.push("MTP was asked for but the model file has no multi-token-prediction blocks.".into()),
            }
        }
    }
    if !llama && vision::route_of(engine) == vision::VisionRoute::Reader {
        // Strata's GGUF route and PolyStrata hand the projector to a separate program (`strata-vision.exe`): it is not part of the
        // model the card holds and never counts as engine video memory. Its own memory is named here instead of being hidden (the
        // model's own figures are unchanged by it). Strata's GGUF route can put the reader on the card (issue #377): then the
        // reader's video memory is its own too, said as a hint and never counted (the estimate stays what the engine's model needs).
        let v = vision::resolve(model.first(), opts.mmproj.as_ref());
        notes.extend(v.warnings.iter().cloned());
        if let Some(file) = &v.file {
            let on_card = engine == EngineId::Strata && opts.tuning.vision_gpu.unwrap_or(false);
            match std::fs::metadata(file) {
                Ok(_) if on_card => notes.push(format!(
                    "Images are on: the picture reader loads the vision projector {} on the card. It is not part of the model the card holds, so the model's figures above are unchanged, but the reader asks the card for its own video memory when it starts (not counted here; the control server falls back to the CPU reader if it cannot start).",
                    label_of(file)
                )),
                Ok(m) => notes.push(format!(
                    "Images are on: the picture reader loads the vision projector {} on the CPU (about {} MiB of RAM, the file's own size) and takes no video memory, so the model's figures above are unchanged.",
                    label_of(file),
                    m.len().div_ceil(MIB)
                )),
                Err(e) => notes.push(format!("The vision projector {} could not be measured: {e}", file.display())),
            }
        }
    }

    let ctx = u64::from(resolved.context);
    // Estimate the base before PolyStrata fills its runtime expert cache. Mapped
    // experts count toward RAM, not a fixed number of GPU-resident layers.
    let offload = if engine == EngineId::Polystrata && !cpu_only {
        if weights.expert_total() > 0 {
            Offload::CpuMoe { cpu_moe_layers: shape.n_layer, total_layers: shape.n_layer }
        } else {
            Offload::FullGpu
        }
    } else {
        hub_offload(&resolved.offload, &shape, &est, ctx, cpu_only)
    };
    let plan = est.plan_for(ctx, offload);

    // Only a real reading of the **effective** set counts as free video memory. A card that does not report it is not assumed to
    // have 90% of its total free, and an engine that picks its own cards leaves the figure unknown instead of summing a request
    // (see [`GpuMemory`]).
    let free_vram = if cpu_only { None } else { memory.free_bytes() };
    if engine == EngineId::Polystrata {
        // What a PolyStrata answer says beside its figures, made of the plan the figures come from (issue #288, item 3).
        notes.extend(polystrata_notes(&plan, &shape, est.kv, crate::control::effective_kv_word(engine, opts), free_vram, cpu_only, &cards, hw));
    }
    let needs_gpu = launch_uses_gpu(engine, backend, &effective, mmproj_used);
    let cpu_projection = needs_gpu && matches!(offload, Offload::CpuOnly);
    if cpu_projection {
        notes.push("The estimate assumes CPU placement. Your GPU settings are unchanged.".into());
    }
    let free_ram = hw.ram_free_bytes;
    let private_ram = plan.ram_parts.kv.saturating_add(plan.ram_parts.compute).saturating_add(plan.ram_parts.fixed);
    let mut report = FitReport {
        fits: true,
        code: None,
        message: String::new(),
        params: serde_json::Map::new(),
        engine,
        estimated: true,
        context: Some(resolved.context),
        offload: (!cpu_projection && engine != EngineId::Polystrata).then(|| offload_label(&plan.offload)),
        need_vram_bytes: plan.vram_bytes,
        need_ram_bytes: plan.ram_bytes,
        need_ram_private_bytes: private_ram.min(plan.ram_bytes),
        free_vram_bytes: free_vram,
        free_ram_bytes: free_ram,
        extras: plan.extras.clone(),
        notes,
        cpu_fallback: false,
        gpus: mode.gpus.as_ref().map(|p| p.summary(hw)),
        unconfirmed: Vec::new(),
    };
    if needs_gpu {
        apply_gpu_blocks(&mut report, gpu_blocks(hw, backend, true, mode.gpus.as_ref(), &requested_cards));
        if !report.fits {
            return report;
        }
    }
    if free_ram.is_none() {
        let note = "Free RAM could not be read, so RAM is not checked.".to_string();
        report.unconfirmed.push(note.clone());
        report.notes.push(note);
    }
    if engine == EngineId::Polystrata && needs_gpu {
        report.unconfirmed.push("PolyStrata manages GPU residency at runtime. Memory figures are estimates, not allocation requirements.".into());
    }
    judge(&mut report, engine, needs_gpu, mode.auto);
    report
}

/// Whether the launch will use the graphics card, from the arguments it will be given and not from the plan the
/// estimator picked. Only a start that is certain to stay on the processor is exempt: a CPU build, or llama.cpp with
/// `-ngl 0` and nothing else that touches the card (no `--cpu-moe`/`--n-cpu-moe`, which presuppose offload, no draft
/// model, which gets `-ngld 99`, and no vision projector, which the engine loads on the card). Every other launch
/// either offloads or leaves the choice to the engine. Of the other engines every build but the CPU one runs on the card.
///
/// The callers pass the **effective** options (the launch the engine will really make): an engine that runs on a card only
/// ignores a `Devices::Cpu` choice, so [`estimate_with`] has already replaced it with `Auto` there, and the card check still
/// applies. llama.cpp honors the choice with `-ngl 0`, and only then is the launch a processor one.
fn launch_uses_gpu(engine: EngineId, backend: Backend, opts: &LaunchOptions, mmproj_used: bool) -> bool {
    if backend == Backend::Cpu {
        return false;
    }
    // A person who chose the processor keeps the launch off every card (`Devices::Cpu`), which llama.cpp can do (`-ngl 0`).
    // An engine that runs on a card only is answered with `Auto` before this is asked (`launch_gpus`), with a note.
    if opts.tuning.devices.as_ref().is_some_and(|d| d.is_cpu()) {
        return false;
    }
    // An explicitly requested CPU launch touches no card.
    if opts.force_cpu {
        return false;
    }
    if engine == EngineId::LlamaCpp {
        let certainly_cpu = opts.gpu_layers == Some(0) && opts.n_cpu_moe.is_none() && opts.draft_model.is_none() && !mmproj_used;
        return !certainly_cpu;
    }
    true
}

/// Why a start that needs the graphics card is refused, or what Plinth merely cannot confirm.
#[derive(Debug, Clone, PartialEq, Eq)]
enum GpuBlock {
    /// Confirmed: this build cannot run on any card of this PC (no card at all, or none of its vendor), so starting it is
    /// pointless and it is refused. This is a fact about the hardware, not an estimate.
    CannotRun(String),
    /// Plinth cannot confirm the figures: a device mapping it could not make, a card that does not report its free video memory,
    /// a chosen card of another vendor, a mixed-architecture set, an engine that picks its own cards. A **warning**, never a
    /// refusal: the engine decides, and a person can start it by hand.
    Unconfirmed(String),
}

/// [`GpuBlock`]s of a start that needs the graphics card.
///
/// One card or two is not a reason to refuse anything: the set the launch uses is decided by Plinth (`Devices`, every suitable card
/// by default) or read from the engine's own help, and the figures compared are that set's. What is left is the one confirmed no —
/// a build with no card of its own vendor on this PC — and everything Plinth could not confirm, which is warned about
/// (`FitReport::unconfirmed`) and never turns a start into a refusal (the owner's rule of 2026-12-10: a refusal is for a confirmed
/// no, an unknown is a warning and a manual start path).
fn gpu_blocks(hw: &HardwareFacts, backend: Backend, needs_gpu: bool, plan: Option<&GpuPlan>, requested: &GpuSet) -> Vec<GpuBlock> {
    let mut out = Vec::new();
    if !needs_gpu {
        return out;
    }
    let cards = plan.map_or_else(|| requested.clone(), |p| p.estimate_set(hw));
    let vendor = backend.gpu_vendor();
    if cards.is_empty() {
        // nothing was asked for, nothing suitable was found, or the chosen cards are not on this PC: a build that needs a card has
        // none to run on. The sentence names which of those it is, so the person knows what to change.
        let chosen: Vec<usize> = plan.and_then(|p| p.requested.chosen()).map(|c| c.to_vec()).unwrap_or_default();
        let missing: Vec<String> = chosen.iter().filter(|n| **n >= hw.gpus.len()).map(usize::to_string).collect();
        let why = if hw.gpus.is_empty() {
            "Plinth found no graphics card".to_string()
        } else if !missing.is_empty() && missing.len() == chosen.len() {
            format!(
                "You chose card{}, and this PC lists {} graphics card{}: no card was left to start on",
                if missing.len() == 1 { format!(" {}", missing[0]) } else { format!("s {}", missing.join(", ")) },
                hw.gpus.len(),
                if hw.gpus.len() == 1 { "" } else { "s" }
            )
        } else if vendor.is_some_and(|v| !hw.gpus.iter().any(|g| g.vendor == v)) {
            format!("Plinth found no {} card, and this {} build needs one", crate::gpuplan::vendor_word(vendor), backend.label())
        } else {
            format!("Plinth has no graphics card matching this {} build", backend.label())
        };
        out.push(GpuBlock::CannotRun(format!("{why}, so it will not start a model that needs one.")));
        return out;
    }
    let of = |f: &dyn Fn(&crate::hardware::GpuFacts) -> bool| -> Vec<String> {
        cards.indices.iter().filter_map(|i| hw.gpus.get(*i)).filter(|g| f(g)).map(|g| g.name.clone()).collect()
    };
    let wrong = of(&|g| vendor.is_some_and(|v| v != g.vendor));
    if !wrong.is_empty() {
        out.push(GpuBlock::Unconfirmed(format!(
            "You chose {}, which this {} build cannot run on; Plinth keeps your choice and cannot size the cards it will use instead. Choose a card of the build's own vendor, or start it and let the engine decide.",
            wrong.join(", "),
            backend.label()
        )));
    }
    if let Some(p) = plan {
        if let Some(why) = &p.unknown {
            out.push(GpuBlock::Unconfirmed(format!(
                "Plinth cannot confirm how much video memory this start will use, because it cannot tell which cards the engine will run on ({why})."
            )));
        } else {
            let unread = of(&|g| g.vram_free_mib.is_none());
            if !unread.is_empty() {
                out.push(GpuBlock::Unconfirmed(format!(
                    "Plinth could not read how much video memory is free on {}, so it cannot confirm that this start fits; the start is not refused for it. Close programs that use the card, or start it and watch it.",
                    unread.join(", ")
                )));
            }
            if let Some(note) = p.architecture_note(hw) {
                out.push(GpuBlock::Unconfirmed(note));
            }
        }
    } else {
        let unread = of(&|g| g.vram_free_mib.is_none());
        if !unread.is_empty() {
            out.push(GpuBlock::Unconfirmed(format!(
                "Plinth could not read how much video memory is free on {}, so it cannot confirm that this start fits; the start is not refused for it.",
                unread.join(", ")
            )));
        }
    }
    out
}

/// Applies [`GpuBlock`]s to a report: a confirmed no refuses it, an unknown is recorded as unconfirmed (and in the notes, where a
/// plan shows it) and changes nothing else.
fn apply_gpu_blocks(report: &mut FitReport, blocks: Vec<GpuBlock>) {
    for block in blocks {
        match block {
            GpuBlock::CannotRun(message) => {
                refuse_vram_unreadable(report, message);
                return;
            }
            GpuBlock::Unconfirmed(message) => {
                if !report.unconfirmed.contains(&message) {
                    report.unconfirmed.push(message.clone());
                }
                if !report.notes.contains(&message) {
                    report.notes.push(message);
                }
            }
        }
    }
}

fn refuse_vram_unreadable(r: &mut FitReport, message: String) {
    r.fits = false;
    r.code = Some(Code::VramUnreadable.as_str().into());
    r.message = message;
}

/// The overhead table and the micro-batch of the launch being estimated: the two the compute buffer and the sliding-window KV
/// cache are sized for, and so what the estimate is accurate for. Every path comes through [`estimate_with`] (`/models/fit`,
/// auto-load, the desktop), which makes this the one place that decides them.
///
/// * llama.cpp: its measured table, and the `-ub` [`crate::llama_cpp::resolve_parts_on`] writes for this launch (256 when the build picked nothing).
/// * The specialist engines: the Strata table and the micro-batch that table is the conservative value for (512). The Strata
///   GGUF launch passes `--prefill` as its chunk when a person set one, so the estimate follows it: a larger chunk needs a larger
///   compute buffer and a wider sliding window, and keeping 512 would under-estimate such a start. PolyStrata and Basalt pass no
///   chunk of their own and keep the table value. The table's 512 never falls back to llama.cpp's 256 — the table's compute and
///   context terms were declared for 512, and 256 under-estimates what these engines hold (`Estimator.ubatch` sizes both).
///
/// The KV cache type is not decided here: it is the launch's own `cache_type`, or the person's own `--kv` in their extra arguments,
/// with f16 when a person set neither (an upper bound for the specialist engines' own defaults), read by [`kv_types`]. What the shape
/// reports for the layers is what is counted: a Qwen4-style model keeps a cache only in its attention layers (the header's
/// `full_attention_interval`; its GDN layers keep a fixed state instead), and a header that does not say so is named in a note rather
/// than guessed.
fn launch_overhead(engine: EngineId, resolved: &crate::llama_cpp::Resolved, opts: &LaunchOptions) -> (&'static Overhead, u64) {
    if engine == EngineId::LlamaCpp {
        return (overhead_for("llama_cpp"), u64::from(resolved.ubatch));
    }
    let table = overhead_for("strata");
    // `--prefill` is the Strata GGUF route's chunk ([`crate::control::EngineTuning::prefill`]); the other specialists launch
    // without one (the tuner does not offer it for them, and a saved profile is per engine).
    let chunk = (engine == EngineId::Strata).then_some(opts.tuning.prefill).flatten();
    (table, chunk.map_or(table.ubatch, u64::from))
}

/// The conversation-memory formats the estimate is made with: the person's own `--kv` word when their extra arguments name one (a
/// real argument of the Strata-family engines, and the format that runs), else their cache type, else f16. F16 stays the default when
/// nothing was set, as it always was: it is an upper bound for the specialist engines' own defaults (Strata's `int8`, PolyStrata's
/// `fp16`) and so never makes a start look smaller than it is. Format words whose size the estimator does not know keep f16 for the
/// same reason. `KvType::Nvfp4` is 0.5625 bytes per element, the engine's own `kv_nvfp4_bytes_per_head`.
///
/// llama.cpp's `-ctk` and `-ctv` can name different formats: return the K and V formats separately so the estimate charges each
/// plane for its own elements (the same arithmetic the placement reserve uses), instead of pricing both at the larger word.
fn kv_types(engine: EngineId, opts: &LaunchOptions) -> (KvType, KvType) {
    // The seven new words are llama.cpp's. A specialist with a stored one (it is refused at plan time) is not given a
    // figure for a word its engine never listed; the conservative f16 stays.
    let control = opts
        .tuning
        .cache_type
        .map(|c| if engine == EngineId::LlamaCpp || matches!(c, CacheType::F16 | CacheType::Q8_0 | CacheType::Q4_0 | CacheType::Nvfp4) { kv_of(c) } else { KvType::F16 })
        .unwrap_or(KvType::F16);
    // `--kv` is the Strata engines' flag; llama.cpp has no such option, so its own list is not read for one
    if matches!(engine, EngineId::Strata | EngineId::Polystrata) {
        if let Some(word) = crate::control::extra_flag_word(&opts.extra_args, "--kv") {
            let t = KvType::of_bytes(crate::control::kv_word_bytes(word)).unwrap_or(KvType::F16);
            return (t, t);
        }
        return (control, control);
    }
    if engine == EngineId::LlamaCpp {
        // A word Plinth cannot size keeps the control's figure and the plan says the estimate is unknown.
        let user = crate::llama_cpp::extra::parse(&opts.extra_args);
        let bytes = |w: &Option<crate::llama_cpp::extra::KvWord>, fallback: KvType| -> KvType {
            match w {
                Some(w) => match w.bytes() {
                    Some(b) => KvType::of_bytes(b).unwrap_or(fallback),
                    None => fallback,
                },
                None => fallback,
            }
        };
        return (bytes(&user.cache_k, control), bytes(&user.cache_v, control));
    }
    (control, control)
}

/// The cache formats of the draft model / MTP blocks: llama.cpp initialises the draft context's cache separately and
/// defaults both planes to f16 (`common/arg.cpp` and `common_params_speculative_draft` in b12971). Only its draft-cache
/// flags change them; the target model's `-ctk`/`-ctv` do not.
fn draft_kv_types(engine: EngineId, opts: &LaunchOptions) -> (KvType, KvType) {
    if engine != EngineId::LlamaCpp {
        return (KvType::F16, KvType::F16);
    }
    let user = crate::llama_cpp::extra::parse(&opts.extra_args);
    let bytes = |w: &Option<crate::llama_cpp::extra::KvWord>| -> KvType {
        match w {
            Some(w) => w.bytes().and_then(KvType::of_bytes).unwrap_or(KvType::F16),
            None => KvType::F16,
        }
    };
    (bytes(&user.draft_cache_k), bytes(&user.draft_cache_v))
}

/// The estimator's word for a `CacheType`; the specialist engines only ever pass their own four.
fn kv_of(c: CacheType) -> KvType {
    match c {
        CacheType::F16 => KvType::F16,
        CacheType::Q8_0 => KvType::Q8_0,
        CacheType::Q4_0 => KvType::Q4_0,
        CacheType::Nvfp4 => KvType::Nvfp4,
        CacheType::F32 => KvType::F32,
        CacheType::BF16 => KvType::BF16,
        CacheType::F8E4M3 => KvType::F8E4M3,
        CacheType::Q4_1 => KvType::Q4_1,
        CacheType::Iq4Nl => KvType::IQ4NL,
        CacheType::Q5_0 => KvType::Q5_0,
        CacheType::Q5_1 => KvType::Q5_1,
    }
}

/// `needed` and `available`, in bytes.
fn fit_params(needed: u64, available: u64) -> serde_json::Map<String, serde_json::Value> {
    let mut m = serde_json::Map::new();
    m.insert("needed".into(), needed.into());
    m.insert("available".into(), available.into());
    m
}

/// The free RAM the verified PolyStrata run had, when the engine has one: a note, never a gate (see
/// [`POLYSTRATA_FREE_RAM_BYTES`]). The other engines have no such figure.
pub fn ram_floor(engine: EngineId) -> Option<u64> {
    (engine == EngineId::Polystrata).then_some(POLYSTRATA_FREE_RAM_BYTES)
}

/// Applies the free-memory comparison and the engine's own floor to a filled report.
/// `needs_gpu`: the start uses the card, so the comparison with its free memory always runs. A report with no video memory
/// need for such a start has no GPU estimate and says so, instead of passing because zero is below any free memory.
/// `auto`: a start nobody is watching. A private-RAM shortfall is then a code in the report and a sentence for a person
/// (audit rows 22 and 25) — the difference is only in the wording, because the report is a diagnostic and no start is
/// refused for it (see the module doc).
fn judge(r: &mut FitReport, engine: EngineId, needs_gpu: bool, auto: bool) {
    if !r.fits {
        return; // Keep a structural error even when the memory reading is incomplete.
    }
    let gib = |b: u64| format!("{:.1} GB", b as f64 / 1e9);
    if needs_gpu && r.free_vram_bytes.is_some() && r.need_vram_bytes == 0 {
        // Plinth has no estimate for what this start needs on the card: that is an unknown, not a confirmed no
        let note = "Plinth has no estimate of the video memory this start needs on the graphics card, so it cannot compare it with what is free.";
        if !r.unconfirmed.iter().any(|u| u == note) {
            r.unconfirmed.push(note.into());
        }
        if !r.notes.iter().any(|n| n == note) {
            r.notes.push(note.into());
        }
    }
    if let (Some(free), true) = (r.free_vram_bytes, r.need_vram_bytes > 0) {
        if r.need_vram_bytes + VRAM_HEADROOM_BYTES > free {
            if engine == EngineId::Polystrata {
                r.notes.push(format!(
                    "The base projection ({}) plus headroom exceeds free video memory ({}). Loading may fail. PolyStrata decides placement.",
                    gib(r.need_vram_bytes), gib(free)
                ));
            } else {
                r.fits = false;
                r.code = Some(Code::NotEnoughVram.as_str().into());
                r.params = fit_params(r.need_vram_bytes, free);
                r.message = format!("The model needs about {} of video memory and only {} is free.", gib(r.need_vram_bytes), gib(free));
                return;
            }
        }
    }
    if let Some(free) = r.free_ram_bytes {
        // PolyStrata maps a table of about 11.5 GB and the pages of a mapping are file-backed and clean, so the OS can
        // drop them under pressure: a shortfall is a note, never a refusal (row 22).
        if engine == EngineId::Polystrata && free < POLYSTRATA_FREE_RAM_BYTES {
            r.notes.push(format!(
                "PolyStrata maps a table of about 11.5 GB and {} of free RAM was read: below the {} the verified run had. It pages from disk instead of refusing; it may load slowly.",
                gib(free),
                gib(POLYSTRATA_FREE_RAM_BYTES)
            ));
        }
        // The file-backed weights (the mapped model and experts) need not be free: what must fit is the conversation memory,
        // the compute buffers and the process itself (row 25).
        let private = if r.need_ram_private_bytes > 0 { r.need_ram_private_bytes } else { r.need_ram_bytes };
        if private + RAM_HEADROOM_BYTES > free {
            if auto {
                r.fits = false;
                r.code = Some(Code::NotEnoughRam.as_str().into());
                r.params = fit_params(private, free);
                r.message = format!("The model needs about {} of RAM that has to be free and only {} is free.", gib(private), gib(free));
                return;
            }
            r.notes.push(format!(
                "The model needs about {} of RAM that has to be free and only {} is free, so it will be slow while the system makes room.",
                gib(private),
                gib(free)
            ));
        } else if r.need_ram_bytes + RAM_HEADROOM_BYTES > free {
            r.notes.push(format!(
                "The whole model is about {} and {} of RAM is free; the rest is mapped from the file and read as it is used, so it runs without all of it in RAM.",
                gib(r.need_ram_bytes),
                gib(free)
            ));
        }
    }
    r.message = match r.unconfirmed.first() {
        // the figures are an estimate and part of it could not be confirmed: say so instead of "fits"
        Some(why) if r.fits => format!("Plinth cannot confirm that this fits: {why}"),
        _ => format!("Fits: about {} of video memory and {} of RAM.", gib(r.need_vram_bytes), gib(r.need_ram_bytes)),
    };
}

/// A report for a model that could not be estimated: only the engine floor applies.
fn unestimated(engine: EngineId, hw: &HardwareFacts, cards: &crate::hardware::GpuSet, context: &u32, notes: Vec<String>, auto: bool) -> FitReport {
    let mut r = FitReport {
        fits: true,
        code: None,
        message: String::new(),
        params: serde_json::Map::new(),
        engine,
        estimated: false,
        context: Some(*context),
        offload: None,
        need_vram_bytes: 0,
        need_ram_bytes: 0,
        need_ram_private_bytes: 0,
        free_vram_bytes: cards.free_mib(hw).map(|f| f * MIB),
        free_ram_bytes: hw.ram_free_bytes,
        extras: vec![],
        notes,
        cpu_fallback: false,
        gpus: None,
        unconfirmed: Vec::new(),
    };
    judge(&mut r, engine, false, auto);
    if r.fits {
        r.message = "No estimate for this model; only the engine's own limits were checked.".into();
    }
    r
}

/// Whether this model is the native Basalt pack (a .basalt file), which only Basalt reads.
pub(crate) fn is_basalt_pack(model: &ModelFiles) -> bool {
    model.shards.first().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("basalt")))
}

pub(crate) fn is_ninfer_pack(model: &ModelFiles) -> bool {
    model.shards.first().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ninfer")))
}

fn label_of(p: &Path) -> String {
    p.file_name().and_then(|n| n.to_str()).unwrap_or("model").to_string()
}

struct ModelBasis {
    shape: ModelShape,
    weights: WeightProfile,
    /// Header of the first shard.
    first: GgufHeader,
}

fn read_model(model: &ModelFiles) -> Result<ModelBasis, String> {
    let mut headers = Vec::new();
    for s in &model.shards {
        headers.push(read_header(s)?.0);
    }
    let first = headers.first().ok_or("the model has no files")?.clone();
    let arch = first.architecture().ok_or("the file does not name an architecture")?.to_string();
    let traits = LlamaCppBuild::pinned().traits(&arch);
    let shape = ModelShape::from_gguf(&first, &traits).map_err(|e| e.to_string())?;
    let tensors: Vec<_> = headers.iter().flat_map(|h| h.tensors.iter().cloned()).collect();
    let complete = headers.iter().all(|h| !h.partial);
    let weights = WeightProfile::from_tensors(&tensors, shape.n_layer, model.total_bytes, complete);
    Ok(ModelBasis { shape, weights, first })
}

/// One GGUF file: its header and its size.
fn read_single(path: &Path) -> Result<(GgufHeader, u64), String> {
    read_header(path)
}

/// Reads the header of a GGUF file from a growing prefix of it. Returns the header and the file size.
fn read_header(path: &Path) -> Result<(GgufHeader, u64), String> {
    let size = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?.len();
    let mut want = HEADER_START;
    loop {
        let n = want.min(size);
        let mut buf = vec![0u8; n as usize];
        File::open(path)
            .and_then(|mut f| f.read_exact(&mut buf))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        match parse_header(&buf, Some(size)).map_err(|e| format!("{}: {e}", path.display()))? {
            ParseOutcome::Done(h) => return Ok((h, size)),
            ParseOutcome::NeedMore(m) => {
                if n >= size || want >= HEADER_CAP {
                    return Err(format!("{}: the header is longer than the file or than {} MiB", path.display(), HEADER_CAP / MIB));
                }
                want = m.max(want * 2).min(HEADER_CAP);
            }
        }
    }
}

/// The MTP blocks of the main model (tensors `blk.N.*` with N at or past the run layers).
fn mtp_extra(first: &GgufHeader, shape: &ModelShape, _weights: &WeightProfile, model: &ModelFiles) -> Option<ExtraModel> {
    // The blocks may sit in a later shard, so the tensor tables of every shard count.
    let mut merged = first.clone();
    for s in model.shards.iter().skip(1) {
        if let Ok((h, _)) = read_header(s) {
            merged.tensors.extend(h.tensors);
        }
    }
    ExtraModel::mtp_from_header(&merged, shape)
}

/// What a PolyStrata answer says beside its figures (issue #288, item 3).
///
/// Every number here is taken from the plan `need_vram_bytes` is made of — the same conversation-memory format (the person's
/// own `--kv` included), the same layers that keep a cache, the same effective cards — so a note can never contradict the
/// requirement the way a second, llama.cpp-shaped calculation did (128K to 192K: the requirement grew by the cache alone
/// while the old note fell from 2978 MiB to 0).
///
/// Two things are kept apart on purpose:
/// * the **base estimate**: what the placement the estimate is sized with puts on the card;
/// * what PolyStrata decides while it runs: it keeps a changing set of hot experts in video memory and reads the rest
///   from RAM, which no figure here measures. That is said, never guessed from a sample, and never a gate.
fn polystrata_notes(plan: &Plan, shape: &ModelShape, kv: KvType, kv_word: &str, free_vram: Option<u64>, cpu_only: bool, cards: &crate::hardware::GpuSet, hw: &HardwareFacts) -> Vec<String> {
    let mib = |b: u64| b / MIB;
    let cached = shape.kv.iter().filter(|l| l.elems > 0).count();
    let cache = format!("{} bytes per element at `--kv {kv_word}`, {cached} of {} layers keep a cache", kv.bytes_per_element(), shape.kv.len());
    let mut out = Vec::new();
    if !cpu_only {
        match free_vram {
            Some(free) => {
                let reserved = plan.vram_parts.kv.saturating_add(plan.vram_parts.compute).saturating_add(plan.vram_parts.fixed);
                out.push(format!(
                    "Estimate: about {} MiB of the {} MiB of video memory free on {} is left for the weights after the conversation memory ({}), the compute buffers and the fixed reserve. The base estimate is {} MiB before runtime cache adjustments.",
                    mib(free.saturating_sub(reserved)),
                    mib(free),
                    cards.names(hw).join(" + "),
                    cache,
                    mib(plan.vram_bytes)
                ));
            }
            None => out.push(format!(
                "Plinth could not read how much video memory is free on {}, so it cannot say how much is left for the weights; the conversation memory is estimated at {}.",
                cards.names(hw).join(" + "),
                cache
            )),
        }
    }
    out.push("PolyStrata manages hot experts at runtime. The base estimate cannot predict how many experts stay on the GPU. Check the engine log for actual placement.".into());
    out
}

/// Maps what llama.cpp will do onto the estimator's offload modes.
fn hub_offload(o: &LlamaOffload, shape: &ModelShape, est: &Estimator<'_>, ctx: u64, cpu_only: bool) -> Offload {
    let n = shape.n_layer;
    if cpu_only {
        return Offload::CpuOnly;
    }
    match o {
        LlamaOffload::CpuOnly => Offload::CpuOnly,
        LlamaOffload::Explicit { cpu_moe: CpuMoe::FirstLayers(m), .. } => Offload::CpuMoe { cpu_moe_layers: (*m).min(n), total_layers: n },
        LlamaOffload::Explicit { cpu_moe: CpuMoe::All, .. } => Offload::CpuMoe { cpu_moe_layers: n, total_layers: n },
        LlamaOffload::Explicit { gpu_layers: Some(g), cpu_moe: CpuMoe::None } => {
            if *g >= n {
                Offload::FullGpu
            } else {
                Offload::GpuLayers { gpu_layers: *g, total_layers: n }
            }
        }
        // llama.cpp fits what it can; the best plan the estimator finds is the closest reading.
        LlamaOffload::Explicit { gpu_layers: None, cpu_moe: CpuMoe::None } => est.best_at(ctx).offload,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{GpuFacts, GpuVendor};
    use crate::types::Tuning;
    use plinth_hub::gguf::builder::{GgufBuilder, V};
    use std::path::PathBuf;

    /// A small llama-shaped header: `layers` blocks, 512-wide, each with attention and feed-forward tensors of
    /// F16, so the weights are about 3 MiB per layer.
    fn llama(layers: u32) -> GgufBuilder {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(layers))
            .kv("llama.embedding_length", V::U32(512))
            .kv("llama.attention.head_count", V::U32(8))
            .kv("llama.attention.head_count_kv", V::U32(8))
            .kv("llama.feed_forward_length", V::U32(1024))
            .kv("llama.context_length", V::U32(8192))
            .tensor("token_embd.weight", &[512, 1000], 1)
            .tensor("output_norm.weight", &[512], 0);
        for i in 0..layers {
            b = b
                .tensor(&format!("blk.{i}.attn_q.weight"), &[512, 512], 1)
                .tensor(&format!("blk.{i}.attn_k.weight"), &[512, 512], 1)
                .tensor(&format!("blk.{i}.attn_v.weight"), &[512, 512], 1)
                .tensor(&format!("blk.{i}.ffn_up.weight"), &[512, 1024], 1);
        }
        b
    }

    fn write(dir: &Path, name: &str, b: &GgufBuilder) -> PathBuf {
        let p = dir.join(name);
        // A real header, with zero bytes standing in for the tensor data.
        std::fs::write(&p, b.build(1024)).unwrap();
        p
    }

    /// A Qwen4-shaped header whose tensors are a real size (about 11.7 GiB), so the estimator's weights are the model's own
    /// and not a guess from the file's length.
    fn qwen4_heavy(interval: Option<u32>) -> GgufBuilder {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen4exp".into()))
            .kv("qwen4exp.block_count", V::U32(41))
            .kv("qwen4exp.nextn_predict_layers", V::U32(1))
            .kv("qwen4exp.embedding_length", V::U32(2048))
            .kv("qwen4exp.attention.head_count", V::U32(16))
            .kv("qwen4exp.attention.head_count_kv", V::U32(2))
            .kv("qwen4exp.attention.key_length", V::U32(256))
            .kv("qwen4exp.attention.value_length", V::U32(256))
            .kv("qwen4exp.context_length", V::U32(262_144))
            .kv("qwen4exp.expert_count", V::U32(128))
            .tensor("token_embd.weight", &[2048, 32_000], 1)
            .tensor("output_norm.weight", &[2048], 0);
        if let Some(iv) = interval {
            b = b.kv("qwen4exp.full_attention_interval", V::U32(iv));
        }
        for i in 0..40 {
            b = b.tensor(&format!("blk.{i}.attn_q.weight"), &[2048, 2048], 1).tensor(&format!("blk.{i}.ffn_up_exps.weight"), &[2048, 576, 128], 1);
        }
        b
    }

    fn model(path: &Path) -> ModelFiles {
        let size = std::fs::metadata(path).unwrap().len();
        ModelFiles {
            name: "m".into(),
            shards: vec![path.to_path_buf()],
            total_bytes: size,
            facts: crate::gguf::GgufFacts {
                architecture: Some("llama".into()),
                block_count: Some(8),
                embedding_length: Some(512),
                head_count: Some(8),
                head_count_kv: Some(8),
                data_bytes: size,
                ..Default::default()
            },
            companions: vec![],
        }
    }

    fn hw(vram_free_mib: Option<u64>, ram_free: Option<u64>) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts {
                name: "Test GPU".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 16384,
                vram_free_mib,
                compute_capability: Some((8, 9)),
                driver_version: None,
                uuid: None,
            }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: ram_free,
        }
    }

    /// The set a one-card reading stands for: card 0 of the same [`hw`], which is what the estimates below are about.
    fn first_card(vram_free_mib: Option<u64>, ram_free: Option<u64>) -> crate::hardware::GpuSet {
        let h = hw(vram_free_mib, ram_free);
        h.select_gpus(&crate::hardware::Devices::Cards(vec![0]), Some(GpuVendor::Nvidia))
    }

    fn run(m: &ModelFiles, o: &LaunchOptions, h: &HardwareFacts, backend: Backend, engine: EngineId) -> FitReport {
        estimate(engine, m, o, PresetId::Balanced, backend, h)
    }

    #[test]
    fn a_small_model_fits_a_roomy_pc() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let r = run(&m, &LaunchOptions::default(), &hw(Some(12000), Some(20 << 30)), Backend::Cuda12, EngineId::LlamaCpp);
        assert!(r.fits, "{r:?}");
        assert!(r.estimated);
        assert!(r.code.is_none());
        assert!(r.need_vram_bytes > 0);
        assert_eq!(r.context, Some(4096));
        assert!(r.extras.is_empty());
    }

    #[test]
    fn no_free_video_memory_refuses_with_a_code() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let o = LaunchOptions { gpu_layers: Some(99), ..Default::default() };
        let r = run(&m, &o, &hw(Some(100), Some(20 << 30)), Backend::Cuda12, EngineId::LlamaCpp);
        assert!(!r.fits);
        assert_eq!(r.code.as_deref(), Some("not_enough_vram"));
        assert!(r.message.contains("video memory"));
    }

    #[test]
    fn a_gpu_start_without_a_free_video_memory_reading_is_warned_about_and_never_refused_for_the_gap() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        // the card reports its total but not what is free: no "90% of the total" guess, and no refusal either — Plinth cannot
        // confirm the start fits, says so, and the engine decides
        let r = run(&m, &LaunchOptions::default(), &hw(None, Some(20 << 30)), Backend::Cuda12, EngineId::LlamaCpp);
        assert!(r.fits && r.code.is_none(), "{r:?}");
        assert_eq!(r.free_vram_bytes, None);
        assert!(r.unconfirmed.iter().any(|u| u.contains("could not read how much video memory")), "{:?}", r.unconfirmed);
        // the hardware data names no card although a GPU build was chosen: that is a confirmed no (a CUDA build without a card)
        let none = HardwareFacts { gpus: vec![], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) };
        let r = run(&m, &LaunchOptions::default(), &none, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(r.code.as_deref(), Some("vram_unreadable"), "{r:?}");
        // an unread figure on a Vulkan build (whose device list Plinth cannot read) is a warning too
        let o = LaunchOptions { gpu_layers: Some(99), ..Default::default() };
        let r = run(&m, &o, &hw(None, Some(20 << 30)), Backend::Vulkan, EngineId::LlamaCpp);
        assert!(r.fits && r.code.is_none(), "{r:?}");
        // a real reading that is low is still the confirmed refusal, a real one that is high fits
        let low = run(&m, &o, &hw(Some(100), Some(20 << 30)), Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(low.code.as_deref(), Some("not_enough_vram"));
        assert!(low.unconfirmed.is_empty(), "{:?}", low.unconfirmed);
        assert!(run(&m, &o, &hw(Some(12000), Some(20 << 30)), Backend::Cuda12, EngineId::LlamaCpp).fits);
    }

    #[test]
    fn a_cpu_only_start_needs_no_video_memory_reading() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let r = run(&m, &LaunchOptions::default(), &hw(None, Some(20 << 30)), Backend::Cpu, EngineId::LlamaCpp);
        assert!(r.fits, "{r:?}");
        assert_eq!(r.free_vram_bytes, None);
        let none = HardwareFacts { gpus: vec![], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) };
        assert!(run(&m, &LaunchOptions::default(), &none, Backend::Cpu, EngineId::LlamaCpp).fits);
    }

    #[test]
    fn an_estimate_that_falls_back_to_the_processor_does_not_exempt_a_start_that_may_still_use_the_card() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        // a card too small for any plan: the estimator's best plan is the processor, but this start passes no -ngl, so
        // the CUDA engine decides by itself and may still put layers on the card
        let mut small = hw(None, Some(20 << 30));
        small.gpus[0].vram_total_mib = 1;
        let r = run(&m, &LaunchOptions::default(), &small, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(r.offload.is_none() && !r.cpu_fallback, "{r:?}");
        // the plan fell back but the start may still use the card: its unread free memory is an unknown, said plainly
        assert!(r.fits && r.code.is_none(), "{r:?}");
        assert!(r.notes.iter().any(|n| n.contains("GPU settings are unchanged")), "{:?}", r.notes);
        assert!(r.unconfirmed.iter().any(|u| u.contains("could not read how much video memory")), "{:?}", r.unconfirmed);
        // with a real reading the comparison is made, and the plan that needs nothing from the card passes it
        let mut read = hw(Some(100), Some(20 << 30));
        read.gpus[0].vram_total_mib = 1;
        assert_ne!(run(&m, &LaunchOptions::default(), &read, Backend::Cuda12, EngineId::LlamaCpp).code.as_deref(), Some("vram_unreadable"));
    }

    /// The plan of a launch whose requested cards all run (what most of these tests are about).
    fn plan_all(h: &HardwareFacts, devices: crate::hardware::Devices) -> crate::gpuplan::GpuPlan {
        let set = h.select_gpus(&devices, None);
        crate::gpuplan::GpuPlan::cards(devices, crate::gpuplan::Supported::DeviceList { flag: "--device", form: crate::multigpu::ValueForm::Comma }, set, vec![])
    }

    /// The plan of a launch whose engine picks its own cards: `why` says what Plinth cannot read, and the assumed card is the best of
    /// the request (a figure that is marked unknown, never presented as the set that runs).
    fn plan_unknown(h: &HardwareFacts, why: &str) -> crate::gpuplan::GpuPlan {
        let auto = crate::hardware::Devices::Auto;
        let set = h.select_gpus(&auto, Some(crate::hardware::GpuVendor::Nvidia));
        let assumed = h.best_card(&set, Some(crate::hardware::GpuVendor::Nvidia), None).map_or(crate::hardware::GpuSet::default(), |c| crate::hardware::GpuSet { indices: vec![c] });
        crate::gpuplan::GpuPlan::engine_chooses(auto, crate::gpuplan::Supported::ChoosesItself, why, assumed, vec![])
    }

    fn run_auto(m: &ModelFiles, o: &LaunchOptions, h: &HardwareFacts, backend: Backend, gpus: Option<crate::gpuplan::GpuPlan>) -> FitReport {
        estimate_with(EngineId::LlamaCpp, m, o, PresetId::Balanced, backend, h, &Mode { auto: true, gpus })
    }

    #[test]
    fn a_processor_projection_never_forces_auto_load_to_cpu() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let mut small = hw(None, Some(20 << 30));
        small.gpus[0].vram_total_mib = 1;
        let o = LaunchOptions::default();
        let r = run_auto(&m, &o, &small, Backend::Cuda12, None);
        assert!(r.fits, "{r:?}");
        assert!(!r.cpu_fallback && r.offload.is_none() && !r.unconfirmed.is_empty(), "{r:?}");
        // with a reading there is no fallback to speak of: the launch sizes its own offload from the reading and the
        // comparison with that reading is made
        let mut read = hw(Some(100), Some(20 << 30));
        read.gpus[0].vram_total_mib = 1;
        let r = run_auto(&m, &o, &read, Backend::Cuda12, None);
        assert!(!r.cpu_fallback);
        assert!(r.code.as_deref() == Some("not_enough_vram") || r.fits, "{r:?}");
        // a person's start keeps the comparison and is not told it will run on the processor: the card's unread free figure is a
        // warning, not a refusal and not a fallback
        let r = run(&m, &o, &small, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(!r.cpu_fallback && r.fits, "{r:?}");
        assert!(r.unconfirmed.iter().any(|u| u.contains("could not read how much video memory")), "{:?}", r.unconfirmed);
        // a GPU plan is not a fallback, and a card that does not report its free memory is an unknown: the start goes ahead with
        // a warning (a refusal is for a confirmed no), never as a processor start
        let r = run_auto(&m, &o, &hw(None, Some(20 << 30)), Backend::Cuda12, None);
        assert!(r.fits && r.code.is_none(), "{r:?}");
        assert!(!r.cpu_fallback);
        assert!(r.unconfirmed.iter().any(|u| u.contains("could not read how much video memory")), "{:?}", r.unconfirmed);
        // and a GPU build with no card at all is still refused, not run on the processor by itself
        let none = HardwareFacts { gpus: vec![], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) };
        let r = run_auto(&m, &o, &none, Backend::Cuda12, None);
        assert_eq!(r.code.as_deref(), Some("vram_unreadable"), "{r:?}");
    }

    #[test]
    fn a_gpu_plan_always_gets_the_video_memory_comparison_even_when_the_report_says_it_needs_none() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        // a reading is there and the report claims no video memory need: an unknown, warned about, not a refusal
        let mut r = unestimated(EngineId::LlamaCpp, &hw(Some(12000), Some(20 << 30)), &first_card(Some(12000), Some(20 << 30)), &4096, vec![], false);
        assert!(r.fits && r.need_vram_bytes == 0);
        judge(&mut r, EngineId::LlamaCpp, true, false);
        assert!(r.fits, "{r:?}");
        assert!(r.code.is_none());
        assert!(r.unconfirmed.iter().any(|u| u.contains("no estimate of the video memory")), "{:?}", r.unconfirmed);
        // a start that stays off the card is not held to it
        let mut cpu = unestimated(EngineId::LlamaCpp, &hw(Some(12000), Some(20 << 30)), &first_card(Some(12000), Some(20 << 30)), &4096, vec![], false);
        judge(&mut cpu, EngineId::LlamaCpp, false, false);
        assert!(cpu.fits);
        // and a real need is compared with the reading, in both a low and a high case
        let o = LaunchOptions { gpu_layers: Some(99), ..Default::default() };
        assert_eq!(run_auto(&m, &o, &hw(Some(100), Some(20 << 30)), Backend::Cuda12, None).code.as_deref(), Some("not_enough_vram"));
        assert!(run_auto(&m, &o, &hw(Some(12000), Some(20 << 30)), Backend::Cuda12, None).fits);
    }

    #[test]
    fn a_card_the_build_s_device_list_cannot_be_matched_to_is_an_unknown_and_never_a_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let reading = hw(Some(12000), Some(20 << 30));
        let o = LaunchOptions::default();
        let why = "This llama.cpp build sees 2 graphics devices and Plinth read 1 card.".to_string();
        // auto-load, nobody watching: the engine picks its own cards, so the figure is unknown — and the start is not refused for it
        let r = run_auto(&m, &o, &reading, Backend::Cuda12, Some(plan_unknown(&reading, &why)));
        assert!(r.fits, "{r:?}");
        assert!(r.code.is_none());
        assert!(r.unconfirmed.iter().any(|u| u.contains("could not be matched") || u.contains("sees 2")) || r.notes.iter().any(|n| n.contains("sees 2")), "{r:?}");
        let gpus = r.gpus.clone().expect("a plan is reported");
        assert!(!gpus.memory_known && gpus.effective.is_empty(), "{gpus:?}");
        // matched: the effective set is the card, and the figure is its own
        let r = run_auto(&m, &o, &reading, Backend::Cuda12, Some(plan_all(&reading, crate::hardware::Devices::Auto)));
        assert!(r.fits && r.gpus.as_ref().is_some_and(|g| g.memory_known && g.cards == 1), "{r:?}");
        assert_eq!(r.free_vram_bytes, Some(12000 << 20));
        // a person's start from the desktop gets the same warning, and still goes ahead
        let manual = estimate_with(EngineId::LlamaCpp, &m, &o, PresetId::Balanced, Backend::Cuda12, &reading, &Mode { auto: false, gpus: Some(plan_unknown(&reading, &why)) });
        assert!(manual.fits && manual.unconfirmed.len() == 1, "{manual:?}");
        // a start that stays on the processor needs no match at all
        let cpu = LaunchOptions { gpu_layers: Some(0), ..Default::default() };
        assert!(run_auto(&m, &cpu, &reading, Backend::Cuda12, Some(plan_unknown(&reading, &why))).fits);
    }

    #[test]
    fn only_a_launch_that_is_certainly_on_the_processor_is_exempt_from_the_video_memory_reading() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let unread = hw(None, Some(20 << 30));
        let go = |o: &LaunchOptions, backend| run(&m, o, &unread, backend, EngineId::LlamaCpp);
        // -ngl 0 and nothing else that touches the card
        assert!(go(&LaunchOptions { gpu_layers: Some(0), ..Default::default() }, Backend::Cuda12).fits);
        assert!(go(&LaunchOptions::default(), Backend::Cpu).fits);
        // --n-cpu-moe presupposes offload, and any other layer count offloads: an unread free figure is a warning, not a refusal,
        // because Plinth cannot confirm it either way and a refusal is only for a confirmed no
        for o in [
            LaunchOptions { gpu_layers: Some(0), n_cpu_moe: Some(4), ..Default::default() },
            LaunchOptions { gpu_layers: Some(1), ..Default::default() },
            LaunchOptions::default(),
        ] {
            let r = go(&o, Backend::Cuda12);
            assert!(r.fits && r.code.is_none(), "{o:?}: {r:?}");
            assert!(r.unconfirmed.iter().any(|u| u.contains("could not read how much video memory")), "{:?}", r.unconfirmed);
        }
    }

    #[test]
    fn two_cards_are_one_place_for_the_engine_and_are_not_a_refusal() {
        use crate::hardware::Devices;
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let card = |name: &str, mib: u64, free: u64| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some((8, 9)), driver_version: None, uuid: None };
        let two = HardwareFacts { gpus: vec![card("small", 8192, 7000), card("big", 24576, 20000)], ram_total_bytes: 32 << 30, ram_free_bytes: Some(20 << 30) };
        // the default is every card: the figures are their total, and the start is not refused for having two
        let r = run(&m, &LaunchOptions::default(), &two, Backend::Cuda12, EngineId::LlamaCpp);
        let both = Some((7000 + 20000) * MIB);
        assert_eq!(r.free_vram_bytes, both, "{r:?}");
        assert!(r.fits, "{r:?}");
        assert!(r.notes.iter().any(|n| n.contains("2 graphics cards") && n.contains("small + big")), "{:?}", r.notes);
        // one card chosen by hand: the figures are that card's, and the choice wins over "all"
        let one = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![1])), ..Default::default() }, ..Default::default() };
        let r = run(&m, &one, &two, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(r.free_vram_bytes, Some(20000 * MIB), "{r:?}");
        assert!(!r.notes.iter().any(|n| n.contains("2 graphics cards")), "{:?}", r.notes);
        // the estimate and the launch agree in either order of the probe's list
        let swapped = HardwareFacts { gpus: vec![two.gpus[1].clone(), two.gpus[0].clone()], ..two.clone() };
        assert_eq!(run(&m, &LaunchOptions::default(), &swapped, Backend::Cuda12, EngineId::LlamaCpp).free_vram_bytes, both);
        // a card that does not report its free memory makes the set's figure unknown, which is the old one-card rule for the whole set
        let blind = GpuFacts { vram_free_mib: None, ..two.gpus[0].clone() };
        let unsure = HardwareFacts { gpus: vec![blind, two.gpus[1].clone()], ..two.clone() };
        let r = run(&m, &LaunchOptions::default(), &unsure, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(r.free_vram_bytes, None, "{r:?}");
        assert!(r.notes.iter().any(|n| n.contains("decides how much goes on the graphics card")), "{:?}", r.notes);
        // a start on the processor needs no card at all
        assert!(run(&m, &LaunchOptions::default(), &two, Backend::Cpu, EngineId::LlamaCpp).fits);
    }

    /// The owner's regression case: two cards requested, the engine's build starts on one. Every figure — the free video memory,
    /// the context, the offload and the fit — is computed from that one card, and the plan says it is one.
    #[test]
    fn two_cards_requested_and_one_used_make_every_figure_that_one_card_and_the_plan_says_single() {
        use crate::hardware::Devices;
        let dir = tempfile::tempdir().unwrap();
        // 48 layers of 4096/11008: about 9 GiB of weights, so the offload itself depends on which cards are counted
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(48))
            .kv("llama.embedding_length", V::U32(4096))
            .kv("llama.attention.head_count", V::U32(32))
            .kv("llama.attention.head_count_kv", V::U32(8))
            .kv("llama.feed_forward_length", V::U32(11008))
            .kv("llama.context_length", V::U32(32768))
            .tensor("token_embd.weight", &[4096, 32000], 1);
        for i in 0..48 {
            b = b
                .tensor(&format!("blk.{i}.attn_q.weight"), &[4096, 4096], 1)
                .tensor(&format!("blk.{i}.attn_k.weight"), &[4096, 1024], 1)
                .tensor(&format!("blk.{i}.attn_v.weight"), &[4096, 1024], 1)
                .tensor(&format!("blk.{i}.ffn_up.weight"), &[4096, 11008], 1);
        }
        let mut m = model(&write(dir.path(), "big.gguf", &b));
        // the facts the launch's own context and KV estimate read, as the header declares them
        m.facts = crate::gguf::GgufFacts {
            architecture: Some("llama".into()),
            block_count: Some(48),
            embedding_length: Some(4096),
            head_count: Some(32),
            head_count_kv: Some(8),
            key_length: Some(128),
            context_length: Some(32768),
            data_bytes: m.total_bytes,
            ..Default::default()
        };
        // about 4.5 GiB of weights, as a real file of this header would be measured (the stub's bytes are only its header)
        m.total_bytes = 4500 << 20;
        let card = |name: &str, mib: u64, free: u64| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some((8, 9)), driver_version: None, uuid: None };
        // two 8 GB cards, 3 GB free each: the pair holds a longer context than one of them, and the pair is a bigger place
        let hw = HardwareFacts { gpus: vec![card("first", 8192, 4000), card("second", 8192, 4000)], ram_total_bytes: 64 << 30, ram_free_bytes: Some(48 << 30) };
        let o = LaunchOptions { tuning: Tuning { devices: Some(Devices::Auto), ..Default::default() }, ..Default::default() };
        // the build takes one card: the plan's effective set is the best of the request (a tie keeps the probe's first card)
        let plan = crate::gpuplan::GpuPlan::one_of(Devices::Auto, crate::gpuplan::Supported::OneDevice { flag: "--device" }, 0, vec!["--device".into(), "0".into()])
            .explain_single(&hw, &hw.select_gpus(&Devices::Auto, Some(GpuVendor::Nvidia)));
        let one = estimate_with(EngineId::LlamaCpp, &m, &o, PresetId::Balanced, Backend::Cuda12, &hw, &Mode { auto: false, gpus: Some(plan) });
        // both cards, for comparison: the no-adapter path stands the request in
        let pair = run(&m, &o, &hw, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(one.free_vram_bytes, Some(4000 * MIB), "one card's reading, not the pair's: {one:?}");
        assert_eq!(pair.free_vram_bytes, Some(8000 * MIB));
        assert!(one.context.unwrap() < pair.context.unwrap(), "the context is sized from one card: {:?} vs {:?}", one.context, pair.context);
        // the whole report is the one a PC with only that card gives: the estimate, the context and the offload are that card's
        let only_best = HardwareFacts { gpus: vec![hw.gpus[0].clone()], ..hw.clone() };
        let single = run(&m, &o, &only_best, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!((one.offload.clone(), one.need_vram_bytes, one.context), (single.offload.clone(), single.need_vram_bytes, single.context), "the pair was used somewhere: {one:?} vs {single:?}");
        // the plan says single, and the cards it names are the one that runs
        let gpus = one.gpus.clone().expect("the plan is reported");
        assert_eq!((gpus.cards, gpus.single, gpus.memory_known, gpus.total_mib), (1, true, true, Some(8192)), "{gpus:?}");
        assert_eq!(gpus.effective, [0]);
        assert_eq!(gpus.requested_cards, 2);
        assert!(one.notes.iter().any(|n| n.contains("uses first")), "{:?}", one.notes);
        // and nothing about the estimate is a sum of the two cards
        assert!(one.notes.iter().all(|n| !n.contains("2 graphics cards")), "{:?}", one.notes);
    }

    #[test]
    fn an_engine_that_runs_on_a_card_only_ignores_a_cpu_choice_with_a_note() {
        use crate::hardware::Devices;
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let h = hw(Some(12000), Some(20 << 30));
        let cpu = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() }, ..Default::default() };
        let r = run(&m, &cpu, &h, Backend::Cuda12, EngineId::Strata);
        assert!(r.fits, "{r:?}");
        assert!(r.notes.iter().any(|n| n.contains("runs on a graphics card only")), "{:?}", r.notes);
        // llama.cpp honours it, and then the launch is a processor one
        let l = run(&m, &cpu, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(l.fits, "{l:?}");
        assert!(!l.notes.iter().any(|n| n.contains("runs on a graphics card only")), "{:?}", l.notes);
    }

    #[test]
    fn a_cpu_choice_on_an_engine_that_runs_on_a_card_only_still_checks_the_card() {
        // PolyStrata runs on a graphics card only, so its CPU choice is not applied (the plan says so and uses every suitable
        // card). The card check must not be skipped with it: an estimate that says "fits" on a PC with no card at all is wrong,
        // and the same launch with a card is the one the engine really makes.
        use crate::hardware::Devices;
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let cpu = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cpu), ..Default::default() }, ..Default::default() };
        let none = HardwareFacts { gpus: vec![], ram_total_bytes: 64 << 30, ram_free_bytes: Some(48 << 30) };
        let r = run(&m, &cpu, &none, Backend::Cuda13, EngineId::Polystrata);
        assert!(!r.fits, "the engine ignores the CPU choice, so there is no card to run on: {r:?}");
        assert!(r.notes.iter().any(|n| n.contains("runs on a graphics card only")), "and the note still says the choice is not applied: {:?}", r.notes);
        let with = hw(Some(12000), Some(20 << 30));
        assert!(run(&m, &cpu, &with, Backend::Cuda13, EngineId::Polystrata).fits, "the same launch on a PC with a card fits");
    }

    #[test]
    fn little_free_ram_is_a_warning_for_a_person_and_a_refusal_only_for_a_start_nobody_watches() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let tight = hw(Some(12000), Some(300 << 20));
        // a person asked for this start: the engine decides, Plinth says what it sees (audit rows 22 and 25)
        let r = run(&m, &LaunchOptions::default(), &tight, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(r.fits, "{r:?}");
        assert_eq!(r.code, None);
        assert!(r.notes.iter().any(|n| n.contains("has to be free")), "{:?}", r.notes);
        // nobody is watching: the same start is refused, because a wrong guess is somebody else's outage
        let a = run_auto(&m, &LaunchOptions::default(), &tight, Backend::Cuda12, None);
        assert!(!a.fits, "{a:?}");
        assert_eq!(a.code.as_deref(), Some("not_enough_ram"));
    }

    #[test]
    fn mapped_weights_count_as_pageable_and_only_the_private_memory_has_to_be_free() {
        // the shape of a 7 GB MoE whose experts are mapped from the file: 3 GB free RAM is not the whole model, and the model
        // still runs because the engine pages the experts in (audit row 25)
        let mut r = unestimated(EngineId::LlamaCpp, &hw(Some(12000), Some(3 << 30)), &first_card(Some(12000), Some(3 << 30)), &4096, vec![], false);
        r.need_ram_bytes = 7 << 30;
        r.need_ram_private_bytes = 1100 << 20;
        judge(&mut r, EngineId::LlamaCpp, false, false);
        assert!(r.fits, "{r:?}");
        assert!(r.notes.iter().any(|n| n.contains("mapped from the file")), "{:?}", r.notes);
        // an unattended start with the same figures also runs: the mapped experts need not be free
        let mut a = r.clone();
        a.notes.clear();
        judge(&mut a, EngineId::LlamaCpp, false, true);
        assert!(a.fits, "{a:?}");
        // but the private memory (conversation memory, compute buffers, the process) must fit even when nobody watches
        let mut b = unestimated(EngineId::LlamaCpp, &hw(Some(12000), Some(3 << 30)), &first_card(Some(12000), Some(3 << 30)), &4096, vec![], false);
        b.need_ram_bytes = 7 << 30;
        b.need_ram_private_bytes = 2_500 << 20;
        judge(&mut b, EngineId::LlamaCpp, false, true);
        assert!(!b.fits && b.code.as_deref() == Some("not_enough_ram"), "{b:?}");
        // and a person's start of the same model is warned, not refused
        b.notes.clear();
        b.fits = true;
        b.code = None;
        judge(&mut b, EngineId::LlamaCpp, false, false);
        assert!(b.fits, "{b:?}");
        assert!(b.notes.iter().any(|n| n.contains("has to be free")), "{:?}", b.notes);
    }

    #[test]
    fn unknown_free_ram_passes_with_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let r = run(&m, &LaunchOptions::default(), &hw(Some(12000), None), Backend::Cuda12, EngineId::LlamaCpp);
        assert!(r.fits);
        assert!(r.notes.iter().any(|n| n.contains("Free RAM could not be read")));
    }

    #[test]
    fn cpu_only_counts_everything_as_ram() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let r = run(&m, &LaunchOptions::default(), &hw(Some(0), Some(20 << 30)), Backend::Cpu, EngineId::LlamaCpp);
        assert!(r.fits, "no video memory is needed on a CPU build: {r:?}");
        assert_eq!(r.need_vram_bytes, 0);
        assert!(r.need_ram_bytes > 0);
        assert_eq!(r.offload.as_deref(), Some("CPU only"));
    }

    #[test]
    fn the_polystrata_ram_figure_is_a_note_and_never_a_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        // 8 GB free: below the 12 GB the verified run had. The table is file-backed and pageable, so the start goes ahead
        // (audit row 22) for a person and for auto-load alike.
        let r = run(&m, &LaunchOptions::default(), &hw(Some(12000), Some(8_000_000_000)), Backend::Cuda12, EngineId::Polystrata);
        assert!(r.fits, "{r:?}");
        assert_eq!(r.code, None);
        assert!(r.notes.iter().any(|n| n.contains("PolyStrata maps")), "{:?}", r.notes);
        let a = run_auto(&m, &LaunchOptions::default(), &hw(Some(12000), Some(8_000_000_000)), Backend::Cuda12, None);
        assert!(a.fits, "{a:?}");
        // a figure that cannot be read says nothing at all
        let blind = run(&m, &LaunchOptions::default(), &hw(Some(12000), None), Backend::Cuda12, EngineId::Polystrata);
        assert!(blind.fits && !blind.notes.iter().any(|n| n.contains("PolyStrata maps")), "{blind:?}");
        let ok = run(&m, &LaunchOptions::default(), &hw(Some(12000), Some(20_000_000_000)), Backend::Cuda12, EngineId::Polystrata);
        assert!(ok.fits, "{ok:?}");
        assert!(ok.notes.iter().any(|n| n.contains("not measured")));
    }

    #[test]
    fn a_projector_beside_the_model_adds_to_the_need() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "m.gguf", &llama(8));
        let m = model(&path);
        let h = hw(Some(12000), Some(20 << 30));
        let plain = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::LlamaCpp);
        let proj = dir.path().join("mmproj-f16.gguf");
        let proj_bytes = GgufBuilder::new().kv("general.architecture", V::Str("clip".into())).build(50 << 20);
        std::fs::write(&proj, &proj_bytes).unwrap();
        let size = proj_bytes.len() as u64;
        let with = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(with.extras.len(), 1, "{with:?}");
        assert_eq!(with.extras[0].weights_bytes, size);
        assert!(with.need_vram_bytes >= plain.need_vram_bytes + size + (128 << 20), "{with:?} vs {plain:?}");
        // "none" turns the projector off again.
        let off = LaunchOptions { mmproj: Some(crate::MmprojChoice::Off), ..Default::default() };
        let r = run(&m, &off, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(r.extras.is_empty());
        assert_eq!(r.need_vram_bytes, plain.need_vram_bytes);
        // The engines with a separate picture reader (Strata's GGUF route, PolyStrata) load the projector on the CPU: it is not an
        // extra model and not engine video memory, so the model's figures do not move, and the reader's RAM is said instead.
        let strata = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::Strata);
        assert!(strata.extras.is_empty(), "the projector is the reader's, not the engine's: {strata:?}");
        assert!(strata.notes.iter().any(|n| n.contains("Images are on") && n.contains("CPU") && n.contains("no video memory")), "{:?}", strata.notes);
        assert!(strata.notes.iter().any(|n| n.contains("mmproj-f16.gguf") && n.contains("MiB of RAM")), "the reader's RAM is named, not hidden: {:?}", strata.notes);
        let poly = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::Polystrata);
        assert!(poly.notes.iter().any(|n| n.contains("Images are on")), "{:?}", poly.notes);
        // The Strata GGUF route's own reader-device choice: the model's figures do not move (the reader's video memory is its own
        // and is said as a hint, never counted), and the note says where it runs; PolyStrata keeps its CPU reader whatever a
        // saved field says (its adapter never reads the choice, and the plan says so).
        let gpu_reader = LaunchOptions { tuning: crate::types::Tuning { vision_gpu: Some(true), vision_max_tokens: Some(512), ..Default::default() }, ..Default::default() };
        let strata_gpu = run(&m, &gpu_reader, &h, Backend::Cuda12, EngineId::Strata);
        assert_eq!((strata_gpu.need_vram_bytes, strata_gpu.need_ram_bytes), (strata.need_vram_bytes, strata.need_ram_bytes), "the picture reader is no engine memory, on either device");
        assert!(strata_gpu.notes.iter().any(|n| n.contains("Images are on") && n.contains("on the card") && !n.contains("no video memory")), "the GPU reader is said, with its own memory: {:?}", strata_gpu.notes);
        let poly_gpu = run(&m, &gpu_reader, &h, Backend::Cuda12, EngineId::Polystrata);
        assert!(poly_gpu.notes.iter().any(|n| n.contains("Images are on") && n.contains("CPU")), "PolyStrata's reader stays on the CPU: {:?}", poly_gpu.notes);
        // with no projector there is no reader note at all, and the numbers are the same as with one
        std::fs::remove_file(&proj).unwrap();
        let without = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::Strata);
        assert!(!without.notes.iter().any(|n| n.contains("Images are on")), "{:?}", without.notes);
        assert_eq!((without.need_vram_bytes, without.need_ram_bytes), (strata.need_vram_bytes, strata.need_ram_bytes), "the projector is no engine memory");
    }

    #[test]
    fn a_draft_model_adds_weights_and_its_own_cache() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let draft = write(dir.path(), "draft.gguf", &llama(2));
        let h = hw(Some(12000), Some(20 << 30));
        let plain = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::LlamaCpp);
        let o = LaunchOptions { draft_model: Some(draft.clone()), ..Default::default() };
        let r = run(&m, &o, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(r.extras.len(), 1);
        let x = &r.extras[0];
        assert_eq!(x.weights_bytes, std::fs::metadata(&draft).unwrap().len());
        assert!(x.kv_bytes > 0, "the draft keeps a cache at the main context");
        assert!(r.need_vram_bytes > plain.need_vram_bytes);
        // a draft file that is not a model is refused, not ignored
        let junk = dir.path().join("junk.gguf");
        std::fs::write(&junk, b"not a model").unwrap();
        let bad = run(&m, &LaunchOptions { draft_model: Some(junk), ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(bad.code.as_deref(), Some("estimate_unavailable"));
        // a split draft model is counted as all of its parts: the engine's model loader reads the first part's split count and opens
        // every part, so the estimate must not size it from the part the launch happens to name
        let first = write(dir.path(), "split-00001-of-00002.gguf", &llama(2));
        let second = write(dir.path(), "split-00002-of-00002.gguf", &llama(2));
        let split = run(&m, &LaunchOptions { draft_model: Some(first.clone()), ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(split.extras.len(), 1, "{split:?}");
        let both = std::fs::metadata(&first).unwrap().len() + std::fs::metadata(&second).unwrap().len();
        assert_eq!(split.extras[0].weights_bytes, both, "every part of the draft model is counted");
        assert_eq!(split.extras[0].label, "split-00001-of-00002.gguf");
        assert!(split.need_vram_bytes > r.need_vram_bytes);
        // a split draft whose other part is missing is refused before it can be started half-read
        let solo = write(dir.path(), "solo-00001-of-00002.gguf", &llama(2));
        let missing = run(&m, &LaunchOptions { draft_model: Some(solo), ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(missing.code.as_deref(), Some("estimate_unavailable"));
        assert!(missing.message.contains("cannot be found") || missing.message.contains("split"), "{}", missing.message);
    }

    #[test]
    fn mtp_blocks_are_counted_when_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        // 8 run layers plus 1 MTP block (block_count 9, nextn_predict_layers 1)
        let b = llama(9).kv("llama.nextn_predict_layers", V::U32(1)).kv("llama.block_count", V::U32(9));
        let m = model(&write(dir.path(), "m.gguf", &b));
        let h = hw(Some(12000), Some(20 << 30));
        let off = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(off.extras.is_empty());
        let on = run(&m, &LaunchOptions { mtp: true, ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(on.extras.len(), 1, "{on:?}");
        assert!(on.extras[0].weights_bytes > 0);
        assert!(on.need_vram_bytes > off.need_vram_bytes);
        // a model without the blocks says so
        let plain = model(&write(dir.path(), "p.gguf", &llama(8)));
        let r = run(&plain, &LaunchOptions { mtp: true, ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(r.extras.is_empty());
        assert!(r.notes.iter().any(|n| n.contains("no multi-token-prediction")));
    }

    #[test]
    fn an_unreadable_llama_file_is_refused_and_a_pack_for_another_engine_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.gguf");
        std::fs::write(&p, b"GGUF but broken").unwrap();
        let m = model(&p);
        let h = hw(Some(12000), Some(20 << 30));
        let r = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(r.code.as_deref(), Some("estimate_unavailable"));
        let other = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::Basalt);
        assert!(other.fits && !other.estimated, "{other:?}");
        // a report without an estimate still gets the PolyStrata note, and still runs
        let low = run(&m, &LaunchOptions::default(), &hw(Some(12000), Some(5_000_000_000)), Backend::Cuda12, EngineId::Polystrata);
        assert!(low.fits && low.code.is_none(), "{low:?}");
        assert!(low.notes.iter().any(|n| n.contains("PolyStrata maps")), "{:?}", low.notes);
    }

    #[test]
    fn explicit_layers_map_to_the_estimators_offload_modes() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let h = hw(Some(12000), Some(20 << 30));
        let part = LaunchOptions { gpu_layers: Some(3), ..Default::default() };
        let r = run(&m, &part, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(r.offload.as_deref(), Some("3/8 layers on the GPU"));
        let full = LaunchOptions { gpu_layers: Some(99), ..Default::default() };
        assert_eq!(run(&m, &full, &h, Backend::Cuda12, EngineId::LlamaCpp).offload.as_deref(), Some("fully on the GPU"));
        let moe = LaunchOptions { n_cpu_moe: Some(2), ..Default::default() };
        assert_eq!(run(&m, &moe, &h, Backend::Cuda12, EngineId::LlamaCpp).offload.as_deref(), Some("experts of 2/8 layers in RAM"));
    }

    #[test]
    fn the_estimate_uses_the_flash_attention_and_micro_batch_the_launch_will_pass() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let h = hw(Some(12000), Some(20 << 30));
        let base = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::LlamaCpp);
        // -fa off materialises the score matrices, so the same launch needs more video memory
        let off = LaunchOptions { tuning: Tuning { flash_attn: Some(false), ..Default::default() }, ..Default::default() };
        let no_fa = run(&m, &off, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(no_fa.need_vram_bytes > base.need_vram_bytes, "FA off has to cost more: {} vs {}", no_fa.need_vram_bytes, base.need_vram_bytes);
        // a larger micro-batch (Balanced 256 vs LowVram 128 at the same context) is a larger estimate
        let low = estimate(EngineId::LlamaCpp, &m, &LaunchOptions { context: Some(4096), ..Default::default() }, PresetId::LowVram, Backend::Cuda12, &h);
        assert!(base.need_vram_bytes > low.need_vram_bytes, "Balanced -ub 256 has to cost more than LowVram -ub 128: {} vs {}", base.need_vram_bytes, low.need_vram_bytes);
        // a long context with FA off can stop fitting where FA on fits: the score matrices are real bytes
        let long = LaunchOptions { context: Some(8192), gpu_layers: Some(99), ..Default::default() };
        let on_long = run(&m, &long, &h, Backend::Cuda12, EngineId::LlamaCpp);
        let mut off_long = long.clone();
        off_long.tuning.flash_attn = Some(false);
        let no_fa_long = run(&m, &off_long, &h, Backend::Cuda12, EngineId::LlamaCpp);
        let free = no_fa_long.need_vram_bytes + VRAM_HEADROOM_BYTES - 1;
        let mut tight = hw(Some(free / (1 << 20)), Some(20 << 30));
        tight.gpus[0].vram_total_mib = 16384;
        assert!(run(&m, &long, &tight, Backend::Cuda12, EngineId::LlamaCpp).fits, "FA on has to fit: {on_long:?}");
        let r = run(&m, &off_long, &tight, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(!r.fits, "FA off at the same context must not fit: {r:?}");
        assert_eq!(r.code.as_deref(), Some("not_enough_vram"));
        // -b 64 caps -ub at 64, and the compute and sliding-window buffers follow it
        let small = LaunchOptions { tuning: Tuning { batch: Some(64), ..Default::default() }, ..Default::default() };
        let less = run(&m, &small, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(less.need_vram_bytes < base.need_vram_bytes, "a smaller micro-batch has to cost less: {} vs {}", less.need_vram_bytes, base.need_vram_bytes);
        // and the estimate's context is the launch's own, not a hard-coded one
        assert_eq!(base.context, Some(4096));
    }

    #[test]
    fn an_estimate_never_overrides_the_requested_device() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let mode = Mode { auto: true, gpus: None };
        // a card too small for any plan: the estimator's best plan is the processor
        let mut tiny = hw(None, Some(20 << 30));
        tiny.gpus[0].vram_total_mib = 1;
        let llama = estimate_with(EngineId::LlamaCpp, &m, &LaunchOptions::default(), PresetId::Balanced, Backend::Cuda12, &tiny, &mode);
        assert!(llama.fits && !llama.cpu_fallback, "{llama:?}");
        // PolyStrata is a card engine and does not honour it: the card stays, and an unread free figure is a warning (not a refusal,
        // and not a processor fallback)
        let poly = estimate_with(EngineId::Polystrata, &m, &LaunchOptions::default(), PresetId::Balanced, Backend::Cuda12, &tiny, &mode);
        assert!(poly.fits && !poly.cpu_fallback, "{poly:?}");
        assert!(poly.unconfirmed.iter().any(|u| u.contains("could not read how much video memory")), "{:?}", poly.unconfirmed);
        // a real reading is compared with the real need, never waived
        let mut low = hw(Some(100), Some(20 << 30));
        low.gpus[0].vram_total_mib = 1;
        let poly = estimate_with(EngineId::Polystrata, &m, &LaunchOptions::default(), PresetId::Balanced, Backend::Cuda12, &low, &mode);
        assert!(poly.fits && poly.code.is_none() && !poly.unconfirmed.is_empty(), "{poly:?}");
    }

    /// The estimator's own hardware view, as [`estimate_with`] builds it for a card start: the card's total, not the free
    /// reading (the free reading is compared with the plan afterwards).
    fn est_hardware(h: &HardwareFacts) -> Hardware {
        let gpu = h.primary_gpu().unwrap();
        Hardware {
            gpu_name: Some(gpu.name.clone()),
            vram_bytes: gpu.vram_total_mib * MIB,
            ram_bytes: h.ram_total_bytes,
            compute_capability: gpu.compute_capability,
            free_disk_bytes: None,
        }
    }

    /// The specialist engines are sized for the Strata table's micro-batch (512), never llama.cpp's 256: the compute buffer and
    /// the sliding-window KV read `Estimator.ubatch`, so switching the table alone used to lower them.
    #[test]
    fn a_specialist_estimate_uses_the_strata_tables_micro_batch_and_not_llamas() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let h = hw(Some(12000), Some(20 << 30));
        let ehw = est_hardware(&h);
        let parsed = read_model(&m).unwrap_or_else(|e| panic!("the fixture has to be readable: {e}"));
        let table = overhead_for("strata");
        assert_eq!(table.ubatch, 512, "the conservative value this test is about");
        let at512 = Estimator::for_engine(&parsed.shape, &parsed.weights, &ehw, table.engine, 512);
        let at256 = Estimator::for_engine(&parsed.shape, &parsed.weights, &ehw, table.engine, 256);
        // the report the fit question gives a specialist with nothing set, at the context the launch works out
        let strata = run(&m, &LaunchOptions::default(), &h, Backend::Cuda12, EngineId::Strata);
        assert!(strata.fits, "{strata:?}");
        let ctx = u64::from(strata.context.expect("a specialist report carries its context"));
        let plan512 = at512.plan_for(ctx, Offload::FullGpu);
        let plan256 = at256.plan_for(ctx, Offload::FullGpu);
        assert!(plan512.vram_bytes > plan256.vram_bytes, "512 has to cost more than 256: {} vs {}", plan512.vram_bytes, plan256.vram_bytes);
        assert_eq!(strata.need_vram_bytes, plan512.vram_bytes, "the specialist report has to be the table's 512 plan, not llama.cpp's 256");
        assert!(strata.need_vram_bytes > plan256.vram_bytes, "the specialist report used llama.cpp's 256: {} vs {}", strata.need_vram_bytes, plan256.vram_bytes);
        // `--prefill` above the table raises the estimate; it is the chunk the Strata launch passes
        let big = LaunchOptions { tuning: Tuning { prefill: Some(1024), ..Default::default() }, ..Default::default() };
        let raised = run(&m, &big, &h, Backend::Cuda12, EngineId::Strata);
        assert!(raised.fits, "{raised:?}");
        assert!(raised.need_vram_bytes > strata.need_vram_bytes, "a 1024 prefill has to cost more than 512: {} vs {}", raised.need_vram_bytes, strata.need_vram_bytes);
    }

    /// An auto-load near the video-memory threshold: the 512 estimate is refused where the old 256 one was let through.
    #[test]
    fn an_auto_load_near_the_threshold_is_refused_for_a_specialist_because_of_the_tables_micro_batch() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let mode = Mode { auto: true, gpus: None };
        // the old estimate is the same launch with llama.cpp's 256 as an explicit chunk
        let old = LaunchOptions { tuning: Tuning { prefill: Some(256), ..Default::default() }, ..Default::default() };
        let roomy = hw(Some(12000), Some(20 << 30));
        let (old_need, new_need) = (
            estimate_with(EngineId::Strata, &m, &old, PresetId::Balanced, Backend::Cuda12, &roomy, &mode).need_vram_bytes,
            estimate_with(EngineId::Strata, &m, &LaunchOptions::default(), PresetId::Balanced, Backend::Cuda12, &roomy, &mode).need_vram_bytes,
        );
        assert!(new_need > old_need, "the table's 512 has to cost more than the old 256: {new_need} vs {old_need}");
        // a free reading that holds the old estimate (with the headroom) and not the new one
        let free_mib = (old_need + VRAM_HEADROOM_BYTES).div_ceil(MIB);
        assert!(free_mib * MIB >= old_need + VRAM_HEADROOM_BYTES && free_mib * MIB < new_need + VRAM_HEADROOM_BYTES, "the reading has to separate the two: {free_mib} MiB, {old_need} / {new_need}");
        let mut tight = hw(Some(free_mib), Some(20 << 30));
        tight.gpus[0].vram_total_mib = 16384;
        let before = estimate_with(EngineId::Strata, &m, &old, PresetId::Balanced, Backend::Cuda12, &tight, &mode);
        assert!(before.fits, "the old 256 estimate was let through: {before:?}");
        let now = estimate_with(EngineId::Strata, &m, &LaunchOptions::default(), PresetId::Balanced, Backend::Cuda12, &tight, &mode);
        assert!(!now.fits, "the 512 estimate has to be refused at this reading: {now:?}");
        assert_eq!(now.code.as_deref(), Some("not_enough_vram"), "{now:?}");
    }

    #[test]
    fn the_new_kv_words_are_sized_only_for_llama() {
        let o = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q5_0), ..Default::default() }, ..Default::default() };
        assert_eq!(kv_types(EngineId::LlamaCpp, &o), (KvType::Q5_0, KvType::Q5_0));
        for e in [EngineId::Strata, EngineId::Polystrata, EngineId::Basalt] {
            assert_eq!(kv_types(e, &o), (KvType::F16, KvType::F16), "{e:?} keeps its conservative figure");
        }
        // their own four words are unchanged
        let o = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q8_0), ..Default::default() }, ..Default::default() };
        assert_eq!(kv_types(EngineId::Strata, &o), (KvType::Q8_0, KvType::Q8_0));
        // Draft/MTP caches default to f16 regardless of the target cache; only draft-cache flags change them.
        let target_only = LaunchOptions { extra_args: ["-ctk", "q4_0"].map(String::from).to_vec(), tuning: Tuning { cache_type: Some(CacheType::Q4_0), ..Default::default() }, ..Default::default() };
        assert_eq!(draft_kv_types(EngineId::LlamaCpp, &target_only), (KvType::F16, KvType::F16));
        let draft_flags = LaunchOptions { extra_args: ["-ctkd", "q8_0", "--cache-type-v-draft", "q4_0"].map(String::from).to_vec(), ..Default::default() };
        assert_eq!(draft_kv_types(EngineId::LlamaCpp, &draft_flags), (KvType::Q8_0, KvType::Q4_0));
        let spec_aliases = LaunchOptions { extra_args: ["--spec-draft-type-k", "q5_1", "--spec-draft-type-v", "q4_1"].map(String::from).to_vec(), ..Default::default() };
        assert_eq!(draft_kv_types(EngineId::LlamaCpp, &spec_aliases), (KvType::Q5_1, KvType::Q4_1));
        // llama.cpp's K and V are kept apart when the person sets one side only, or different words on each side.
        let k_only = LaunchOptions { extra_args: ["-ctk", "q4_0"].map(String::from).to_vec(), ..Default::default() };
        assert_eq!(kv_types(EngineId::LlamaCpp, &k_only), (KvType::Q4_0, KvType::F16));
        let both = LaunchOptions { extra_args: ["-ctk", "q8_0", "-ctv", "q5_1"].map(String::from).to_vec(), ..Default::default() };
        assert_eq!(kv_types(EngineId::LlamaCpp, &both), (KvType::Q8_0, KvType::Q5_1));
    }

    #[test]
    fn a_llama_cache_word_that_cannot_be_sized_marks_the_estimate_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let h = hw(Some(12000), Some(20 << 30));
        let o = LaunchOptions { extra_args: vec!["--cache-type-k".into(), "q3_k".into()], ..Default::default() };
        let r = run(&m, &o, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(!r.estimated, "an unread cache word is not presented as an estimate: {r:?}");
        assert_eq!(r.need_vram_bytes, 0, "no figure is invented");
        assert!(r.notes.iter().any(|n| n.contains("cannot size q3_k") && n.contains("engine decides")), "{:?}", r.notes);
        // a word the pinned engine lists is sized and the estimate is real
        let o = LaunchOptions { extra_args: vec!["--cache-type-k".into(), "q5_0".into()], ..Default::default() };
        let r = run(&m, &o, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(r.estimated, "{r:?}");
        assert!(r.need_vram_bytes > 0);
    }

    /// llama.cpp keeps exactly the parameters it had: its measured table and the `-ub` `resolve_parts` writes for this launch.
    #[test]
    fn the_llama_cpp_estimate_keeps_its_own_table_and_micro_batch() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let h = hw(Some(12000), Some(20 << 30));
        let o = LaunchOptions::default();
        let resolved = crate::llama_cpp::resolve_parts(&m, &o, Backend::Cuda12, PresetId::Balanced, &h);
        assert_eq!(resolved.ubatch, 256, "the default llama.cpp launch passes -ub 256");
        let (table, ubatch) = launch_overhead(EngineId::LlamaCpp, &resolved, &o);
        assert_eq!((table.engine, ubatch), ("llama_cpp", u64::from(resolved.ubatch)));
        // the same launch through the fit question is the plan of that table and micro-batch
        let report = run(&m, &o, &h, Backend::Cuda12, EngineId::LlamaCpp);
        let ehw = est_hardware(&h);
        let parsed = read_model(&m).unwrap_or_else(|e| panic!("the fixture has to be readable: {e}"));
        let mut est = Estimator::for_engine(&parsed.shape, &parsed.weights, &ehw, table.engine, ubatch);
        est.flash_attention = resolved.flash_attn.unwrap_or_else(|| est.hw.flash_attention_supported());
        assert_eq!(report.need_vram_bytes, est.plan_for(u64::from(resolved.context), Offload::FullGpu).vram_bytes, "llama.cpp's estimate changed");
    }

    /// A Qwen4-shaped header (the pinned family): 41 blocks of which the last is the MTP block, one full-attention layer every 4
    /// (`interval`) and GDN layers in between, which keep no KV cache, and 2 KV heads of 256. `interval` is `None` for a header that
    /// does not say which layers keep a cache.
    fn qwen4(interval: Option<u32>) -> GgufBuilder {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen4exp".into()))
            .kv("qwen4exp.block_count", V::U32(41))
            .kv("qwen4exp.nextn_predict_layers", V::U32(1))
            .kv("qwen4exp.embedding_length", V::U32(2048))
            .kv("qwen4exp.attention.head_count", V::U32(16))
            .kv("qwen4exp.attention.head_count_kv", V::U32(2))
            .kv("qwen4exp.attention.key_length", V::U32(256))
            .kv("qwen4exp.attention.value_length", V::U32(256))
            .kv("qwen4exp.context_length", V::U32(262_144))
            .tensor("token_embd.weight", &[2048, 32_000], 1)
            .tensor("output_norm.weight", &[2048], 0);
        if let Some(iv) = interval {
            b = b.kv("qwen4exp.full_attention_interval", V::U32(iv));
        }
        for i in 0..40 {
            b = b.tensor(&format!("blk.{i}.attn_q.weight"), &[2048, 2048], 1).tensor(&format!("blk.{i}.ffn_up.weight"), &[2048, 2048], 1);
        }
        b
    }

    fn qwen4_model(path: &Path, interval: Option<u32>) -> ModelFiles {
        let size = std::fs::metadata(path).unwrap().len();
        ModelFiles {
            name: "qwen4".into(),
            shards: vec![path.to_path_buf()],
            total_bytes: size,
            facts: crate::gguf::GgufFacts {
                architecture: Some("qwen4exp".into()),
                block_count: Some(41),
                full_attention_interval: interval.map(u64::from),
                nextn_predict_layers: Some(1),
                embedding_length: Some(2048),
                head_count: Some(16),
                head_count_kv: Some(2),
                key_length: Some(256),
                context_length: Some(262_144),
                data_bytes: size,
                ..Default::default()
            },
            companions: vec![],
        }
    }

    /// The reporter's case (issue #201, item 4): a Qwen4 file at 128K with `--kv nvfp4` on a 16 GB card. Only the ten attention
    /// layers keep a KV cache (the GDN layers hold a small fixed state instead), and nvfp4 is 0.5625 bytes per element, so the cache
    /// is about a quarter of what f16 would take: the estimate is nowhere near "30 MiB left / every layer in RAM".
    #[test]
    fn nvfp4_at_128k_counts_only_the_layers_that_keep_a_cache() {
        let dir = tempfile::tempdir().unwrap();
        let m = qwen4_model(&write(dir.path(), "q.gguf", &qwen4(Some(4))), Some(4));
        let h = hw(Some(15_000), Some(20 << 30));
        let at = |kv: Option<CacheType>| LaunchOptions { context: Some(131_072), tuning: Tuning { cache_type: kv, ..Default::default() }, ..Default::default() };
        let nv = run(&m, &at(Some(CacheType::Nvfp4)), &h, Backend::Cuda13, EngineId::Polystrata);
        let f16 = run(&m, &at(None), &h, Backend::Cuda13, EngineId::Polystrata);
        assert!(nv.estimated && f16.estimated, "{nv:?}");
        // 10 of the 40 trunk layers keep a cache at a full-attention interval of 4, 2 heads x (256 K + 256 V) per token
        let per_layer = 2 * (256 + 256);
        let tokens = 131_072u64;
        let nv_kv = 10 * per_layer * tokens * 9 / 16;
        let f16_kv = 10 * per_layer * tokens * 2;
        assert_eq!(f16.need_vram_bytes - nv.need_vram_bytes, f16_kv - nv_kv, "only the attention layers are cached: {nv:?} / {f16:?}");
        // all 40 layers at f16 would be several times the nvfp4 figure, and that is not what this file holds
        assert!(nv.need_vram_bytes < f16.need_vram_bytes, "{nv:?} / {f16:?}");
        assert_ne!(nv.offload.as_deref(), Some("CPU only"), "a 16 GB card with this file is a GPU plan: {nv:?}");
        assert!(nv.fits && nv.code.is_none(), "{nv:?}");
    }

    #[test]
    fn unlisted_strata_kv_is_passed_without_claiming_an_estimate() {
        let dir = tempfile::tempdir().unwrap();
        let model = model(&write(dir.path(), "m.gguf", &llama(8)));
        let opts = LaunchOptions { extra_args: vec!["--kv=future".into(), "--max-context=262144".into()], ..Default::default() };
        for e in [EngineId::Strata, EngineId::Polystrata] {
            let r = run(&model, &opts, &hw(Some(10_000), Some(20 << 30)), Backend::Cuda13, e);
            assert!(r.fits && !r.estimated && r.code.is_none(), "{r:?}");
            assert_eq!(r.context, Some(262144));
        }
    }

    #[test]
    fn a_persons_own_kv_argument_is_the_format_the_estimate_is_made_with() {
        let dir = tempfile::tempdir().unwrap();
        let m = qwen4_model(&write(dir.path(), "q.gguf", &qwen4(Some(4))), Some(4));
        let h = hw(Some(15_000), Some(20 << 30));
        let extra = LaunchOptions { context: Some(131_072), extra_args: ["--kv", "nvfp4"].map(String::from).to_vec(), ..Default::default() };
        let nv = run(&m, &extra, &h, Backend::Cuda13, EngineId::Polystrata);
        let f16 = run(&m, &LaunchOptions { context: Some(131_072), ..Default::default() }, &h, Backend::Cuda13, EngineId::Polystrata);
        assert!(nv.need_vram_bytes < f16.need_vram_bytes, "the person's `--kv nvfp4` was estimated as f16: {nv:?} / {f16:?}");
        assert!(nv.notes.iter().any(|n| n.contains("--kv nvfp4") && n.contains("0.5625")), "{:?}", nv.notes);
        // An unknown format is passed through without fabricating an f16 estimate.
        let other = LaunchOptions { context: Some(131_072), extra_args: ["--kv", "some-new-word"].map(String::from).to_vec(), ..Default::default() };
        assert!(!run(&m, &other, &h, Backend::Cuda13, EngineId::Polystrata).estimated);
    }

    #[test]
    fn a_header_that_does_not_say_which_layers_keep_a_cache_is_a_note_not_a_guess() {
        let dir = tempfile::tempdir().unwrap();
        let quiet = qwen4_model(&write(dir.path(), "q.gguf", &qwen4(None)), None);
        let said = qwen4_model(&write(dir.path(), "s.gguf", &qwen4(Some(4))), Some(4));
        let h = hw(Some(15_000), Some(20 << 30));
        let o = LaunchOptions { context: Some(131_072), ..Default::default() };
        let guess = run(&quiet, &o, &h, Backend::Cuda13, EngineId::Polystrata);
        // the answer names what it could not model (the header is a hybrid's without its layer pattern), and counts every layer
        assert!(guess.notes.iter().any(|n| n.contains("does not say which layers have a KV cache") && n.contains("overestimated")), "{:?}", guess.notes);
        let known = run(&said, &o, &h, Backend::Cuda13, EngineId::Polystrata);
        assert!(guess.need_vram_bytes > known.need_vram_bytes, "counting every layer is the overestimate the note names: {guess:?} / {known:?}");
    }

    /// #313: a static projection cannot establish the peak allocation of a dynamic expert cache.
    #[test]
    fn polystrata_dynamic_residency_does_not_get_a_static_vram_refusal() {
        let dir = tempfile::tempdir().unwrap();
        // The file stays small; `total_bytes` carries the synthetic model size without allocating a 13 GiB file.
        let path = write(dir.path(), "q.gguf", &qwen4_heavy(Some(4)));
        assert!(std::fs::metadata(&path).unwrap().len() < 1 << 20, "the synthetic fixture stays small on disk");
        let mut m = qwen4_model(&path, Some(4));
        m.total_bytes = 13 << 30;
        for context in [16_384, 131_072, 196_608, 262_144] {
            let o = LaunchOptions { context: Some(context), extra_args: ["--kv", "nvfp4"].map(String::from).to_vec(), ..Default::default() };
            for free in [100, 15_266] {
                let h = hw(Some(free), Some(20 << 30));
                let r = run(&m, &o, &h, Backend::Cuda13, EngineId::Polystrata);
                assert_eq!(r.context, Some(context));
                assert!(r.need_ram_bytes > 10 << 30 && r.need_vram_bytes < 10 << 30, "{r:?}");
                assert!(r.fits && r.code.is_none() && !r.unconfirmed.is_empty(), "{r:?}");
                assert!(r.offload.is_none() && !r.cpu_fallback);
                if free == 100 {
                    assert!(r.notes.iter().any(|n| n.contains("Loading may fail")), "{r:?}");
                }
            }
        }
    }

    #[test]
    fn a_basalt_pack_is_never_read_as_a_gguf_by_the_fit_question() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("p.basalt");
        std::fs::write(&p, b"not a gguf, and never read as one").unwrap();
        let m = ModelFiles { name: "m".into(), shards: vec![p.clone()], total_bytes: std::fs::metadata(&p).unwrap().len(), facts: Default::default(), companions: vec![] };
        let h = hw(Some(12000), Some(20 << 30));
        // the models page and the gateway build the model by its file, not with a GGUF parser
        let opened = ModelFiles::open(&p).unwrap();
        assert_eq!(opened.shards, vec![p.clone()]);
        assert_eq!(opened.facts.architecture.as_deref(), Some("qwen4exp"));
        // a llama.cpp fit question says what the pack needs instead of reading it as a GGUF
        let llama = crate::llama_cpp::LlamaCppAdapter::new(
            crate::library::Library::new(dir.path()),
            std::sync::Arc::new(crate::download::RuntimeDownloader::new(dir.path()).unwrap()),
        );
        let r = check(&llama, &m, &LaunchOptions::default(), PresetId::Balanced, &h);
        assert!(!r.fits);
        assert_eq!(r.engine, EngineId::Basalt);
        assert!(r.message.contains("only Basalt reads a .basalt file"), "{}", r.message);
        // Basalt itself takes the pack as it is: a pack whose bytes Plinth did not publish is planned (unverified, the
        // engine decides at load). With no build installed the one thing that stops the plan is the missing build, and
        // the answer says so rather than blaming the pack's identity.
        let basalt = crate::basalt::BasaltAdapter::new(crate::library::Library::new(dir.path()));
        let r = check(&basalt, &m, &LaunchOptions::default(), PresetId::Balanced, &h);
        assert!(!r.fits);
        assert_eq!(r.engine, EngineId::Basalt);
        assert_eq!(r.code.as_deref(), Some("engine_unavailable"), "{r:?}");
        assert!(r.message.contains("Basalt build"), "{}", r.message);
        assert!(!r.message.contains("not the published"), "{}", r.message);
    }

    /// Issue #288, item 3: PolyStrata at 128K and at 192K with the person's own `--kv nvfp4` on a card with 14,367 MiB free.
    /// The requirement and the notes have to be one set of figures. Before this the note was made with llama.cpp's own
    /// conversation-memory bound (every layer, the tuning's cache type, never the person's `--kv`), so it fell from a few
    /// thousand MiB to 0 while the requirement grew by the cache alone — and nothing about the note was a gate.
    #[test]
    fn a_polystrata_answer_says_what_is_left_in_the_same_figures_as_its_requirement() {
        let dir = tempfile::tempdir().unwrap();
        let m = qwen4_model(&write(dir.path(), "q.gguf", &qwen4(Some(4))), Some(4));
        let h = hw(Some(14_367), Some(20 << 30));
        let at = |ctx: u32| LaunchOptions { context: Some(ctx), extra_args: ["--kv", "nvfp4"].map(String::from).to_vec(), ..Default::default() };
        let a = run(&m, &at(131_072), &h, Backend::Cuda13, EngineId::Polystrata);
        let b = run(&m, &at(196_608), &h, Backend::Cuda13, EngineId::Polystrata);
        assert!(a.estimated && b.estimated, "{a:?} / {b:?}");
        // the requirement grows by the cache alone (ten attention layers at nvfp4, one and a half times the tokens) and by
        // the attention mask of the micro-batch (512 tokens x context x 2 bytes), which is the same plan's other term
        let per_layer = 2 * (256 + 256);
        let more_tokens = 196_608u64 - 131_072;
        assert_eq!(b.need_vram_bytes - a.need_vram_bytes, 10 * per_layer * more_tokens * 9 / 16 + 512 * more_tokens * 2, "{a:?} / {b:?}");
        for r in [&a, &b] {
            // llama.cpp's placement note is not this engine's fact, and is not printed for it
            assert!(!r.notes.iter().any(|n| n.contains("usable after leaving room for the conversation memory")), "{:?}", r.notes);
            // what is left for the weights is said from the plan the requirement is made of, with the same format word
            let left = r.notes.iter().find(|n| n.contains("is left for the weights")).unwrap_or_else(|| panic!("no unified note: {:?}", r.notes));
            assert!(left.contains("`--kv nvfp4`") && left.contains("0.5625"), "{left}");
            assert!(left.contains("10 of 40 layers keep a cache"), "{left}");
            assert!(!left.contains("about 0 MiB of the"), "the old note collapsed to zero while the requirement grew: {left}");
            // the base estimate and what the engine decides at run time are told apart, without a number invented for it
            assert!(r.notes.iter().any(|n| n.contains("hot experts") && n.contains("base estimate")), "{:?}", r.notes);
            // nothing here is a gate: the verdict is still the comparison of the requirement with the free memory
            assert!(r.fits && r.code.is_none(), "{r:?}");
        }
    }

    /// The same file at 192K with real weight bytes behind the header, which is the case where llama.cpp's own placement
    /// moves weights off the card: llama.cpp keeps exactly the note and the placement it had, and PolyStrata's placement
    /// follows the conversation memory its own estimate counts instead of borrowing that bound.
    #[test]
    fn llama_cpp_keeps_its_own_placement_note_and_polystrata_does_not_borrow_it() {
        let dir = tempfile::tempdir().unwrap();
        // The header file stays small; `total_bytes` is the synthetic 10 GiB model size, so no giant file is allocated and
        // the corrected hybrid KV estimate still leaves less room than these weights need.
        let path = write(dir.path(), "q.gguf", &qwen4(Some(4)));
        assert!(std::fs::metadata(&path).unwrap().len() < 1 << 20, "the synthetic fixture stays small on disk");
        let mut m = qwen4_model(&path, Some(4));
        m.total_bytes = 10 << 30;
        let h = hw(Some(14_367), Some(20 << 30));
        let o = LaunchOptions { context: Some(196_608), extra_args: ["--kv", "nvfp4"].map(String::from).to_vec(), ..Default::default() };
        let llama = run(&m, &o, &h, Backend::Cuda13, EngineId::LlamaCpp);
        assert!(llama.notes.iter().any(|n| n.contains("usable after leaving room for the conversation memory")), "{:?}", llama.notes);
        assert!(!llama.notes.iter().any(|n| n.contains("hot experts")), "{:?}", llama.notes);
        let poly = run(&m, &o, &h, Backend::Cuda13, EngineId::Polystrata);
        assert!(!poly.notes.iter().any(|n| n.contains("usable after leaving room for the conversation memory")), "{:?}", poly.notes);
        assert!(poly.notes.iter().any(|n| n.contains("is left for the weights")), "{:?}", poly.notes);
        assert!(poly.offload.is_none(), "{poly:?}");
        assert_ne!(llama.offload, poly.offload, "{llama:?} / {poly:?}");
    }

    /// The same engine, with no reading of the free video memory: the answer says what it could not read instead of
    /// borrowing a figure, and the placement note stays out of it.
    #[test]
    fn a_polystrata_answer_without_a_free_reading_says_so_and_never_borrows_one() {
        let dir = tempfile::tempdir().unwrap();
        let m = qwen4_model(&write(dir.path(), "q.gguf", &qwen4(Some(4))), Some(4));
        let o = LaunchOptions { context: Some(131_072), ..Default::default() };
        let r = run(&m, &o, &hw(None, Some(20 << 30)), Backend::Cuda13, EngineId::Polystrata);
        assert!(r.notes.iter().any(|n| n.contains("could not read how much video memory is free") && n.contains("left for the weights")), "{:?}", r.notes);
        assert!(!r.notes.iter().any(|n| n.contains("is left for the weights after")), "{:?}", r.notes);
        assert!(!r.notes.iter().any(|n| n.contains("usable after leaving room for the conversation memory")), "{:?}", r.notes);
    }

    /// A Qwen3.5-9B-shaped header whose tensors add up to the Q4_K_M file (about 5.4 GiB on the card: 32 layers of 4096 wide,
    /// 16 attention heads with 4 KV heads of 256, full attention every 4th layer). The file stays a small header on disk.
    fn qwen35_9b() -> GgufBuilder {
        let mut b = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen35".into()))
            .kv("qwen35.block_count", V::U32(32))
            .kv("qwen35.full_attention_interval", V::U32(4))
            .kv("qwen35.nextn_predict_layers", V::U32(0))
            .kv("qwen35.embedding_length", V::U32(4096))
            .kv("qwen35.attention.head_count", V::U32(16))
            .kv("qwen35.attention.head_count_kv", V::U32(4))
            .kv("qwen35.attention.key_length", V::U32(256))
            .kv("qwen35.feed_forward_length", V::U32(12288))
            .kv("qwen35.context_length", V::U32(262_144))
            .tensor("token_embd.weight", &[4096, 32000], 1);
        for i in 0..32 {
            b = b.tensor(&format!("blk.{i}.attn_q.weight"), &[4096, 20680], 1);
        }
        b
    }

    fn qwen35_model(path: &Path) -> ModelFiles {
        let mut m = ModelFiles::from_gguf(path).unwrap();
        // The header file stays tiny; the sum of its tensor sizes is the model size the placement and estimator size.
        m.total_bytes = 5_683_281_920;
        assert_eq!((m.facts.block_count, m.facts.full_attention_interval, m.facts.head_count_kv), (Some(32), Some(4), Some(4)));
        m
    }

    fn card_hw(total_mib: u64, free_mib: u64, cap: Option<(u32, u32)>, ram_free_gib: u64) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: "Test card".into(), vendor: GpuVendor::Nvidia, vram_total_mib: total_mib, vram_free_mib: Some(free_mib), compute_capability: cap, driver_version: None, uuid: None }],
            ram_total_bytes: 64 << 30,
            ram_free_bytes: Some(ram_free_gib << 30),
        }
    }

    fn hybrid_launch(fa: Option<bool>, context: Option<u32>) -> LaunchOptions {
        LaunchOptions { context, tuning: Tuning { flash_attn: fa, ..Default::default() }, ..Default::default() }
    }

    /// Devin's finding on PR #320: with Flash Attention off the llama.cpp auto context spent the hybrid KV savings without
    /// budgeting for the score matrices the context grows, so the fit check rejected the selected 32K even though 16K fit with
    /// full GPU placement. Auto must recommend a context its own fit accepts, with the reserve computed for this launch's
    /// effective Flash Attention, micro-batch and context, not from a fixed example.
    #[test]
    fn hybrid_auto_context_budgets_flash_attention_off_and_agrees_with_its_fit() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "qwen35.gguf", &qwen35_9b());
        assert!(std::fs::metadata(&path).unwrap().len() < 1 << 20, "the fixture stays small on disk");
        let m = qwen35_model(&path);
        let h = card_hw(8192, 7500, Some((8, 6)), 20);
        let fit = |o: LaunchOptions| estimate(EngineId::LlamaCpp, &m, &o, PresetId::Balanced, Backend::Cuda12, &h);

        let auto = fit(hybrid_launch(Some(false), None));
        let sixteen = fit(hybrid_launch(Some(false), Some(16_384)));
        assert_eq!(sixteen.context, Some(16_384));
        assert!(sixteen.fits && sixteen.code.is_none(), "{sixteen:?}");
        assert_eq!(auto.context, sixteen.context, "the auto context is not the one the fit accepts: {auto:?}");
        assert!(auto.fits && auto.code.is_none(), "fit rejected the auto context: {auto:?}");
        assert_eq!(auto.offload, sixteen.offload, "same GPU placement as the explicit shorter context: {auto:?}");
        assert_eq!(auto.need_vram_bytes, sixteen.need_vram_bytes, "same KV, ubatch, placement and FA off as the explicit context");
        assert!(auto.need_vram_bytes + VRAM_HEADROOM_BYTES <= auto.free_vram_bytes.unwrap(), "{auto:?}");

        // An explicit 32K is kept as written; with FA off the reserve places 31 of 32 layers on the card, and that plan fits.
        let thirty = fit(hybrid_launch(Some(false), Some(32_768)));
        assert_eq!(thirty.context, Some(32_768));
        assert!(thirty.fits && thirty.code.is_none(), "{thirty:?}");
        assert_eq!(thirty.offload.as_deref(), Some("31/32 layers on the GPU"), "{thirty:?}");
        assert!(thirty.need_vram_bytes + VRAM_HEADROOM_BYTES <= thirty.free_vram_bytes.unwrap(), "{thirty:?}");

        // Flash Attention on and unset (what the card supports) keep the 32K full-GPU recommendation and fit it.
        for fa in [Some(true), None] {
            let r = fit(hybrid_launch(fa, None));
            assert_eq!(r.context, Some(32_768), "{fa:?}");
            assert!(r.fits && r.code.is_none(), "{fa:?}: {r:?}");
            assert_eq!(r.offload.as_deref(), Some("fully on the GPU"), "{fa:?}: {r:?}");
        }
        // An unread capability takes the estimator's supported default (Flash Attention on).
        let unknown_hw = card_hw(8192, 7500, None, 20);
        let r = estimate(EngineId::LlamaCpp, &m, &hybrid_launch(None, None), PresetId::Balanced, Backend::Cuda12, &unknown_hw);
        assert_eq!(r.context, Some(32_768));
        assert!(r.fits && r.code.is_none(), "{r:?}");
        // A card without Flash Attention gets the same shorter context as an explicit `-fa off`, fully on the card.
        let old_hw = card_hw(8192, 7500, Some((6, 1)), 20);
        let r = estimate(EngineId::LlamaCpp, &m, &hybrid_launch(None, None), PresetId::Balanced, Backend::Cuda12, &old_hw);
        assert_eq!(r.context, Some(16_384));
        assert!(r.fits && r.code.is_none(), "{r:?}");
        assert_eq!(r.offload.as_deref(), Some("fully on the GPU"), "{r:?}");

        // The person's own `-fa off` and `-ub 512` are the effective values for both recommendation and fit.
        let extra = LaunchOptions { extra_args: ["-fa", "off"].map(String::from).to_vec(), ..Default::default() };
        let r = estimate(EngineId::LlamaCpp, &m, &extra, PresetId::Balanced, Backend::Cuda12, &h);
        assert_eq!(r.context, Some(16_384));
        assert!(r.fits && r.code.is_none(), "{r:?}");
        let wide = LaunchOptions { extra_args: ["-fa", "off", "-ub", "512"].map(String::from).to_vec(), ..Default::default() };
        let r = estimate(EngineId::LlamaCpp, &m, &wide, PresetId::Balanced, Backend::Cuda12, &h);
        assert_eq!(r.context, Some(16_384), "the larger micro-batch is in the reserve: {r:?}");
        assert!(r.fits && r.code.is_none(), "{r:?}");
    }

    #[test]
    fn flash_attention_off_auto_context_keeps_ample_vram_dense_manual_64k_and_strata() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "qwen35.gguf", &qwen35_9b());
        let m = qwen35_model(&path);
        // A roomy 24 GiB card: FA off still grows with the free memory and RAM, and the recommendation fits.
        let roomy = card_hw(24576, 22000, Some((8, 6)), 20);
        let r = estimate(EngineId::LlamaCpp, &m, &hybrid_launch(Some(false), None), PresetId::Balanced, Backend::Cuda12, &roomy);
        assert_eq!(r.context, Some(131_072), "{r:?}");
        assert!(r.fits && r.code.is_none(), "{r:?}");
        assert_eq!(r.offload.as_deref(), Some("fully on the GPU"), "{r:?}");
        let more_ram = card_hw(24576, 22000, Some((8, 6)), 64);
        let r = estimate(EngineId::LlamaCpp, &m, &hybrid_launch(Some(false), None), PresetId::Balanced, Backend::Cuda12, &more_ram);
        assert_eq!(r.context, Some(262_144), "{r:?}");
        assert!(r.fits && r.code.is_none(), "{r:?}");

        // A manual 64K is kept as written, stays on the card (not forced to the CPU) and its fit accepts it.
        let tight = card_hw(8192, 7500, Some((8, 6)), 20);
        let r = estimate(EngineId::LlamaCpp, &m, &hybrid_launch(Some(false), Some(65_536)), PresetId::Balanced, Backend::Cuda12, &tight);
        assert_eq!(r.context, Some(65_536), "{r:?}");
        assert!(r.fits && r.code.is_none(), "{r:?}");
        assert!(r.offload.as_deref().is_some_and(|s| s.ends_with("layers on the GPU") && !s.starts_with("0/")), "{r:?}");

        // Dense models: the same recommendation and fit agreement with FA off on a tight card.
        let dense_path = write(dir.path(), "dense.gguf", &llama(8));
        let mut dense = ModelFiles::from_gguf(&dense_path).unwrap();
        dense.total_bytes = 21_995_520;
        let dense_hw = card_hw(8192, 2000, Some((8, 6)), 20);
        let on = estimate(EngineId::LlamaCpp, &dense, &hybrid_launch(Some(true), None), PresetId::Balanced, Backend::Cuda12, &dense_hw);
        let off = estimate(EngineId::LlamaCpp, &dense, &hybrid_launch(Some(false), None), PresetId::Balanced, Backend::Cuda12, &dense_hw);
        assert_eq!(off.context, Some(8_192), "{off:?}");
        assert_eq!(off.context, on.context, "{on:?} / {off:?}");
        assert!(off.fits && off.code.is_none(), "{off:?}");
        assert!(on.fits && on.code.is_none(), "{on:?}");

        // Strata/PolyStrata: their own context sizing and fit do not follow llama.cpp's Flash Attention setting.
        let q4 = qwen4_model(&write(dir.path(), "q4.gguf", &qwen4(Some(4))), Some(4));
        let hq = hw(Some(14_367), Some(20 << 30));
        let o = LaunchOptions { context: Some(131_072), extra_args: ["--kv", "nvfp4"].map(String::from).to_vec(), ..Default::default() };
        let base = run(&q4, &o, &hq, Backend::Cuda13, EngineId::Polystrata);
        let mut with_fa = o.clone();
        with_fa.tuning.flash_attn = Some(false);
        let after = run(&q4, &with_fa, &hq, Backend::Cuda13, EngineId::Polystrata);
        assert_eq!((after.context, after.fits, after.need_vram_bytes), (base.context, base.fits, base.need_vram_bytes), "{base:?} / {after:?}");
        let strata = run(&q4, &o, &hq, Backend::Cuda13, EngineId::Strata);
        let strata_fa = run(&q4, &with_fa, &hq, Backend::Cuda13, EngineId::Strata);
        assert_eq!((strata_fa.context, strata_fa.fits, strata_fa.need_vram_bytes), (strata.context, strata.fits, strata.need_vram_bytes), "{strata:?} / {strata_fa:?}");
    }

    /// Devin's draft-cache finding on the split K/V estimate: a target-only cache override changes the target cache cost
    /// but leaves the draft model's and the MTP blocks' caches at llama.cpp's f16 default; the draft-cache flags change
    /// those caches on their own.
    #[test]
    fn target_cache_override_does_not_change_draft_or_mtp_cache_costs() {
        let dir = tempfile::tempdir().unwrap();
        let m = model(&write(dir.path(), "m.gguf", &llama(8)));
        let draft = write(dir.path(), "draft.gguf", &llama(2));
        let h = hw(Some(12_000), Some(20 << 30));
        let draft_base = run(&m, &LaunchOptions { draft_model: Some(draft.clone()), ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        let target_only = LaunchOptions { draft_model: Some(draft.clone()), extra_args: ["-ctk", "q4_0"].map(String::from).to_vec(), ..Default::default() };
        let draft_target = run(&m, &target_only, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(draft_target.extras.len(), 1, "{draft_target:?}");
        assert_eq!(draft_target.extras[0].kv_bytes, draft_base.extras[0].kv_bytes, "the target -ctk must not change the draft cache");
        assert!(draft_target.need_vram_bytes < draft_base.need_vram_bytes, "the target cache itself is smaller");
        let with_draft_flag = LaunchOptions { draft_model: Some(draft.clone()), extra_args: ["-ctk", "q4_0", "-ctvd", "q4_0"].map(String::from).to_vec(), ..Default::default() };
        let draft_lowered = run(&m, &with_draft_flag, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(draft_lowered.extras[0].kv_bytes < draft_base.extras[0].kv_bytes, "-ctvd q4_0 lowers the draft V cache: {draft_base:?} / {draft_lowered:?}");
        // The long underscored spelling llama.cpp normalises is the same override, not the f16 default.
        let hyphen = LaunchOptions { draft_model: Some(draft.clone()), extra_args: ["-ctk", "q4_0", "--cache-type-k-draft", "q4_0"].map(String::from).to_vec(), ..Default::default() };
        let underscore = LaunchOptions { draft_model: Some(draft), extra_args: ["-ctk", "q4_0", "--cache_type_k_draft", "q4_0"].map(String::from).to_vec(), ..Default::default() };
        let hyphen = run(&m, &hyphen, &h, Backend::Cuda12, EngineId::LlamaCpp);
        let underscore = run(&m, &underscore, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(underscore.extras[0].kv_bytes, hyphen.extras[0].kv_bytes, "the underscored spelling is read like the hyphenated one");
        assert_eq!(underscore.need_vram_bytes, hyphen.need_vram_bytes);
        assert!(hyphen.extras[0].kv_bytes < draft_base.extras[0].kv_bytes, "--cache-type-k-draft q4_0 lowers the draft K cache");

        // MTP blocks are the other speculative cache: same rule.
        let b = llama(9).kv("llama.nextn_predict_layers", V::U32(1)).kv("llama.block_count", V::U32(9));
        let mtp_m = model(&write(dir.path(), "mtp.gguf", &b));
        let mtp_base = run(&mtp_m, &LaunchOptions { mtp: true, ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        let mtp_target = run(&mtp_m, &LaunchOptions { mtp: true, extra_args: ["-ctk", "q4_0"].map(String::from).to_vec(), ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert_eq!(mtp_target.extras.len(), 1, "{mtp_target:?}");
        assert_eq!(mtp_target.extras[0].kv_bytes, mtp_base.extras[0].kv_bytes, "the target -ctk must not change the MTP cache");
        let mtp_with_flag = run(&mtp_m, &LaunchOptions { mtp: true, extra_args: ["-ctk", "q4_0", "-ctkd", "q4_0"].map(String::from).to_vec(), ..Default::default() }, &h, Backend::Cuda12, EngineId::LlamaCpp);
        assert!(mtp_with_flag.extras[0].kv_bytes < mtp_base.extras[0].kv_bytes, "-ctkd q4_0 lowers the MTP K cache: {mtp_base:?} / {mtp_with_flag:?}");
    }

    /// Devin's mixed-precision finding on PR #320: with `-ctk q4_0` and f16 values, placement budgets the hybrid KV cache
    /// at 2,624 MiB for 128K and keeps the whole model on the GPU, while the fit check used to price both planes at f16
    /// (4,096 MiB) and reject the same recommendation. One split K/V calculation now sizes both the recommendation and
    /// the fit report, so they agree; an explicit 64K also passes with the same cache settings.
    #[test]
    fn mixed_kv_formats_recommend_a_context_the_fit_accepts() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "qwen35.gguf", &qwen35_9b());
        let m = qwen35_model(&path);
        let h = card_hw(16_384, 9_200, Some((8, 6)), 20);
        let mixed = LaunchOptions { extra_args: ["-ctk", "q4_0"].map(String::from).to_vec(), tuning: Tuning { flash_attn: Some(true), ..Default::default() }, ..Default::default() };
        let r = estimate(EngineId::LlamaCpp, &m, &mixed, PresetId::Balanced, Backend::Cuda12, &h);
        assert_eq!(r.context, Some(131_072), "the split KV cache fits 128K: {r:?}");
        assert!(r.fits && r.code.is_none(), "the recommendation has to pass its own fit check: {r:?}");
        assert_eq!(r.offload.as_deref(), Some("fully on the GPU"), "{r:?}");
        // The same figures with the cache formats swapped show the K and V planes are each charged at their own format.
        let swapped = LaunchOptions { extra_args: ["-ctk", "f16", "-ctv", "q4_0"].map(String::from).to_vec(), tuning: Tuning { flash_attn: Some(true), ..Default::default() }, ..Default::default() };
        let swapped = estimate(EngineId::LlamaCpp, &m, &swapped, PresetId::Balanced, Backend::Cuda12, &h);
        assert_eq!(swapped.need_vram_bytes, r.need_vram_bytes, "standard attention has equal K and V element counts: {r:?} / {swapped:?}");
        // At the same explicit 128K, pricing both planes at f16 needs more reserve and pushes layers off the card; the mixed
        // launch keeps the whole model on the GPU and its fit accepts that placement.
        let both_f16 = LaunchOptions { context: Some(131_072), tuning: Tuning { flash_attn: Some(true), ..Default::default() }, ..Default::default() };
        let both_f16 = estimate(EngineId::LlamaCpp, &m, &both_f16, PresetId::Balanced, Backend::Cuda12, &h);
        assert_eq!(both_f16.context, Some(131_072));
        assert_ne!(both_f16.offload.as_deref(), Some("fully on the GPU"), "both-f16 needs a larger reserve at 128K: {both_f16:?}");
        assert!(r.need_vram_bytes > 0 && r.fits, "{r:?}");
        for ctx in [65_536u32, 131_072] {
            let explicit = LaunchOptions { context: Some(ctx), extra_args: ["-ctk", "q4_0"].map(String::from).to_vec(), tuning: Tuning { flash_attn: Some(true), ..Default::default() }, ..Default::default() };
            let r = estimate(EngineId::LlamaCpp, &m, &explicit, PresetId::Balanced, Backend::Cuda12, &h);
            assert_eq!(r.context, Some(ctx));
            assert!(r.fits && r.code.is_none(), "{ctx}: {r:?}");
        }
    }

    /// Codex's finding on PR #320: the context-dependent placement reserve follows this launch's effective Flash
    /// Attention, micro-batch and context, which are llama.cpp's own inputs. Near a placement threshold, toggling the
    /// setting a Strata launch ignores used to change its offload and even turn its rejected fit into an accepted one.
    /// Strata keeps one unchanged answer with or without the setting (in tuning or in extra arguments), and PolyStrata
    /// keeps its own placement and explicit arguments.
    #[test]
    fn strata_and_polystrata_keep_their_offload_and_fit_when_the_llama_cpp_flash_attention_setting_toggles() {
        let dir = tempfile::tempdir().unwrap();
        let path = write(dir.path(), "q4-heavy.gguf", &qwen4_heavy(Some(4)));
        assert!(std::fs::metadata(&path).unwrap().len() < 1 << 20, "the synthetic fixture stays small on disk");
        let mut m = qwen4_model(&path, Some(4));
        m.total_bytes = 13 << 30;
        let h = hw(Some(14_367), Some(20 << 30));
        // 128K on a 14,367 MiB reading sits near the threshold where llama.cpp's FA-aware reserve moves the placement by
        // several layers and would flip the fit check.
        let base_opts = LaunchOptions { context: Some(131_072), ..Default::default() };
        let mut toggled = base_opts.clone();
        toggled.tuning.flash_attn = Some(false);
        let mut extra_fa_off = base_opts.clone();
        extra_fa_off.extra_args = ["-fa", "off"].map(String::from).to_vec();
        let strata_base = run(&m, &base_opts, &h, Backend::Cuda13, EngineId::Strata);
        assert!(
            strata_base.offload.as_deref().is_some_and(|s| s.ends_with("layers on the GPU") && !s.starts_with("0/")),
            "the fixture has to be a partial GPU placement near the threshold: {strata_base:?}"
        );
        assert!(!strata_base.fits, "the fixture has to be near enough to the threshold that the old reserve flipped the fit: {strata_base:?}");
        for engine in [EngineId::Strata, EngineId::Polystrata] {
            let base = if engine == EngineId::Strata { strata_base.clone() } else { run(&m, &base_opts, &h, Backend::Cuda13, engine) };
            for (what, o) in [("tuning.flash_attn", &toggled), ("extra -fa off", &extra_fa_off)] {
                let r = run(&m, o, &h, Backend::Cuda13, engine);
                assert_eq!(
                    (r.context, r.offload.clone(), r.fits, r.code.clone(), r.need_vram_bytes, r.need_ram_bytes),
                    (base.context, base.offload.clone(), base.fits, base.code.clone(), base.need_vram_bytes, base.need_ram_bytes),
                    "{engine:?}: the ignored llama.cpp {what} changed the estimate: {base:?} / {r:?}"
                );
            }
        }
        // PolyStrata's own explicit `--kv nvfp4` keeps its own figures too, with the setting on or off.
        let mut poly = LaunchOptions { context: Some(131_072), extra_args: ["--kv", "nvfp4"].map(String::from).to_vec(), ..Default::default() };
        let poly_base = run(&m, &poly, &h, Backend::Cuda13, EngineId::Polystrata);
        poly.tuning.flash_attn = Some(false);
        let poly_fa = run(&m, &poly, &h, Backend::Cuda13, EngineId::Polystrata);
        assert_eq!((poly_fa.context, poly_fa.fits, poly_fa.need_vram_bytes), (poly_base.context, poly_base.fits, poly_base.need_vram_bytes), "{poly_base:?} / {poly_fa:?}");
        assert!(poly_base.offload.is_none(), "PolyStrata never shows a llama.cpp layer split: {poly_base:?}");
    }
}
