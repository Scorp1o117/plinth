//! llama.cpp adapter: the general engine. Reads GGUF files in place.
//!
//! Flags and presets come from what the prototype proved on the RTX 5070 Ti 16 GB / 32 GB RAM
//! machine with build b12971 (see `README.md`): `-np 1`, `-ot per_layer_token_embd=CPU`, small
//! batches, explicit context, partial GPU offload, MoE experts kept on the CPU.

pub mod bridge;
pub mod builds;
pub mod catalog;
pub mod gpu_warning;
pub(crate) mod extra;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::adapter::{EngineAdapter, Progress, SideInputs};
use crate::download::Downloader;
use crate::error::{Error, IoContext, Result};
use crate::gguf::GgufFacts;
use crate::hardware::HardwareFacts;
use crate::library::Library;
use crate::supervisor::free_port;
use crate::types::*;
use crate::vision::{self, VisionSource};

pub struct LlamaCppAdapter {
    library: Library,
    downloader: Arc<dyn Downloader>,
    scan_dirs: Vec<(PathBuf, String)>,
    /// The mirrors an install is fetched through; the shipped default until a caller with settings of its own hands
    /// its list over (see [`LlamaCppAdapter::with_mirrors`]).
    mirrors: crate::mirrors::EngineMirrors,
}

impl LlamaCppAdapter {
    pub fn new(library: Library, downloader: Arc<dyn Downloader>) -> Self {
        Self { library, downloader, scan_dirs: Vec::new(), mirrors: crate::mirrors::EngineMirrors::defaults() }
    }

    /// The GitHub mirrors of the person's settings (`Settings::github_mirrors`), in the order they are tried; the
    /// official address is always tried last. An empty list means the official address only, and `PLINTH_NO_MIRROR`
    /// turns every mirror off.
    pub fn with_mirrors(mut self, mirrors: crate::mirrors::EngineMirrors) -> Self {
        self.mirrors = mirrors.honouring_no_mirror();
        self
    }

    /// The places a build may live, listed with `scan`: [`builds::scan`] runs each build it finds (`--version`), [`builds::scan_static`]
    /// runs none. The library's own folder comes first, then the folders the user added, then `PATH` (the least specific place).
    fn discovery(&self, scan: fn(&[(PathBuf, String)]) -> Vec<FoundBuild>) -> Vec<FoundBuild> {
        let mut dirs: Vec<(PathBuf, String)> = vec![(self.library.engines_dir(EngineId::LlamaCpp), "already in the Plinth library".into())];
        dirs.extend(self.scan_dirs.iter().cloned());
        let mut found = scan(&dirs);
        let path_dirs: Vec<(PathBuf, String)> = builds::path_dirs().into_iter().map(|d| (d, "found on your PATH".to_string())).collect();
        for b in scan(&path_dirs) {
            if !found.iter().any(|f| f.root == b.root) {
                found.push(b);
            }
        }
        found
    }

    /// Adds a folder to look in (it and its direct sub-folders) for an existing build.
    pub fn with_scan_dir(mut self, dir: impl Into<PathBuf>, origin: impl Into<String>) -> Self {
        self.scan_dirs.push((dir.into(), origin.into()));
        self
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    /// Plain-language lines describing what a launch will do (shown next to the command line).
    pub fn explain_launch(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> Vec<String> {
        self.explain_launch_on(prepared, preset, hw, None)
    }

    /// [`explain_launch`](Self::explain_launch) for a launch whose cards are already decided: a preview passes the very plan its
    /// command line was built from, so the context and the offload it names are the ones on that line (and never a request's sum
    /// beside a one-card command line).
    pub fn explain_launch_on(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, plan: Option<&crate::gpuplan::GpuPlan>) -> Vec<String> {
        let r = crate::llama_cpp::resolve_on(prepared, preset.id, hw, plan);
        let mut v = vec![format!(
            "Preset \"{}\": remembers up to {} tokens of conversation (context).",
            preset.label, r.context
        )];
        match &r.offload {
            Offload::CpuOnly => v.push("The model runs entirely on the processor.".into()),
            Offload::Explicit { gpu_layers, cpu_moe } => {
                let layers = gpu_layers.map_or("as many layers as fit".to_string(), |n| format!("{n} layers"));
                let moe = match cpu_moe {
                    CpuMoe::None => String::new(),
                    CpuMoe::All => ", with all expert weights kept in RAM".into(),
                    CpuMoe::FirstLayers(n) => format!(", with the expert weights of the first {n} layers kept in RAM"),
                };
                v.push(format!("The graphics card holds {layers}{moe}."));
            }
        }
        if r.ple_to_cpu {
            v.push("A very large embedding table in this model is kept in RAM instead of video memory.".into());
        }
        if let Some(k) = &r.cache_k {
            let value = r.cache_v.as_deref().unwrap_or(k);
            push_cache_line(&mut v, k, value);
        }
        if let Some(fa) = r.flash_attn {
            v.push(format!("Flash Attention is {}.", if fa { "on" } else { "off" }));
        }
        v.push(format!("Tokens are processed {} at a time (batch {}, micro-batch {}).", r.batch, r.batch, r.ubatch));
        if let Some(n) = r.threads {
            v.push(format!("The processor part uses {n} threads."));
        }
        if r.parallel > 1 {
            v.push(format!("{} requests are served at once; they share the {} tokens of context.", r.parallel, r.context));
        }
        v.extend(r.notes);
        v
    }
}

/// The cache sentence the explanation uses, for K and V possibly different (`-ctk` alone is allowed outside MLA models).
fn push_cache_line(v: &mut Vec<String>, k: &str, val: &str) {
    if k == val {
        v.push(format!("The conversation memory is kept as {k} (--cache-type-k and --cache-type-v)."));
    } else {
        v.push(format!("The conversation memory is kept as {k} for K and {val} for V (--cache-type-k/--cache-type-v)."));
    }
}

impl EngineAdapter for LlamaCppAdapter {
    fn id(&self) -> EngineId {
        EngineId::LlamaCpp
    }

    fn probe_support(&self, hw: &HardwareFacts) -> Support {
        let c = catalog::choose(hw);
        let level = match c.backend {
            Backend::Cuda12 | Backend::Cuda13 => SupportLevel::Recommended,
            Backend::Vulkan => SupportLevel::Works,
            Backend::Cpu => SupportLevel::Limited,
            // Never chosen by `catalog::choose`; a build with one of these backends is not a llama.cpp one.
            Backend::HipRdna1 | Backend::HipRdna2 | Backend::HipRdna3 | Backend::HipRdna4 | Backend::HipIgpu | Backend::Sycl => SupportLevel::Limited,
        };
        let mut reasons = c.reasons;
        reasons.push(format!("llama.cpp runs most GGUF models. Pinned release: {}.", catalog::RELEASE));
        Support { level, reasons, warnings: Vec::new() }
    }

    fn discover_existing(&self) -> Vec<FoundBuild> {
        self.discovery(builds::scan)
    }

    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.discovery(builds::scan_static)
    }

    fn recommend_build(&self, hw: &HardwareFacts) -> Option<BuildRef> {
        Some(BuildRef { engine: EngineId::LlamaCpp, version: catalog::RELEASE.into(), backend: catalog::choose(hw).backend })
    }

    fn install(&self, version: &BuildRef, sink: &dyn Progress) -> Result<InstalledBuild> {
        builds::install(&self.library, self.downloader.as_ref(), version, &self.mirrors, sink)
    }

    fn import(&self, found: &FoundBuild, sink: &dyn Progress) -> Result<InstalledBuild> {
        builds::import(&self.library, found, sink)
    }

    fn installed(&self) -> Vec<InstalledBuild> {
        builds::installed(&self.library)
    }

    fn presets(&self) -> Vec<Preset> {
        vec![
            Preset {
                id: PresetId::Balanced,
                label: "Balanced".into(),
                summary: "A good everyday setting: a moderate conversation length and as much of the model as fits on your graphics card.".into(),
            },
            Preset {
                id: PresetId::LongContext,
                label: "Long context".into(),
                summary: "Remembers much longer conversations and documents. Uses more memory, so less of the model fits on the graphics card.".into(),
            },
            Preset {
                id: PresetId::LowVram,
                label: "Low video memory".into(),
                summary: "Keeps video memory use small (about 6 GB) so games and other programs keep working. Slower, because more of the model stays in RAM.".into(),
            },
        ]
    }

    fn supports_vision(&self) -> bool {
        true
    }

    fn side_inputs(&self) -> SideInputs {
        // the projector (--mmproj) and the draft model (-md) are llama.cpp's own inputs; its plan and launch read both
        SideInputs { projector: true, draft: true, ple: false }
    }

    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        // extra arguments are one argv list after Plinth's own; what this engine does not take stops the plan here, before any build is picked
        check_extra_args_for(EngineId::LlamaCpp, false, &opts.extra_args).map_err(Error::Unsupported)?;
        // a conversation-memory format llama.cpp has no `--cache-type-k/-v` for (`nvfp4` is PolyStrata's) is refused here, in one sentence
        if let Some(c) = opts.tuning.cache_type {
            c.check_for(EngineId::LlamaCpp).map_err(Error::Unsupported)?;
        }
        let installed = self.installed();
        let build = match &opts.build {
            Some(want) => installed.into_iter().find(|b| &b.build == want),
            None => installed.into_iter().next(),
        }
        .ok_or_else(|| Error::NoBuild { engine: "llama.cpp".into() })?;
        let mut steps = vec![format!(
            "Use the model file{} where {} stored; nothing is copied or moved.",
            if model.shards.len() > 1 { format!("s ({} parts)", model.shards.len()) } else { String::new() },
            if model.shards.len() > 1 { "they are" } else { "it is" },
        )];
        steps.push(format!("Start llama.cpp {} ({}).", build.build.version, build.build.backend.label()));
        let mut warnings = Vec::new();
        if model.facts.architecture.is_none() {
            warnings.push("The model file does not say what kind of model it is; llama.cpp may refuse to load it.".into());
        }
        // An explicit, on-demand YaRN extension (issue #279): never on its own, never stacked, never a guessed factor.
        if let Some(target) = opts.tuning.yarn_target {
            if names_rope_flags(&opts.extra_args) {
                warnings.push(format!(
                    "The extra arguments already decide the rope scaling, so they are used as they are and Plinth writes no scaling of its own; the context is still {target} tokens as asked."
                ));
            } else {
                let (declared, rope) = context_of(model);
                if let Some(why) = yarn_refusal(declared, &rope, target) {
                    return Err(Error::Unsupported(why));
                }
                // Help output can be incomplete. The user explicitly requested this extension.
                match crate::multigpu::known_help_in(&build.root, &build.server_exe) {
                    Some(h) if !(h.rope_scaling && h.yarn_orig_ctx && h.rope_freq_scale) => warnings.push(format!(
                        "llama.cpp {} does not list all requested YaRN flags in its help. They will be passed as requested and the engine may reject them.",
                        build.build.version
                    )),
                    Some(_) => {}
                    None => warnings.push(
                        "This build's own help could not be read, so Plinth cannot confirm that it takes the rope flags; it passes them as written and llama.cpp decides.".to_string(),
                    ),
                }
                if let Some(train) = context_of(model).0 {
                    warnings.push(format!(
                        "The context is extended from the {train} tokens this model states to {target} with YaRN (factor {:.2}). Every position's rotation changes, short prompts included, and the memory grows with the longer context; remove the extension to go back to the model's own length.",
                        f64::from(target) / f64::from(train)
                    ));
                }
            }
        }
        let vision = vision::resolve(model.first(), opts.mmproj.as_ref());
        match (&vision.file, vision.source) {
            (Some(f), VisionSource::Override) => steps.push(format!("Use the vision projector {} (your choice), so the model can read images.", f.display())),
            (Some(f), _) => steps.push(format!("Use the vision projector {} found next to the model, so the model can read images.", f.display())),
            (None, VisionSource::Off) => steps.push("Run without the vision projector (you turned image input off).".into()),
            _ => {}
        }
        warnings.extend(vision.warnings);
        // The V cache is the side the engine checks (`ggml_is_quantized(type_v)` in `src/llama-context.cpp`). The person's own
        // `-ctv`/`-fa` are the effective values too, so the warning is not blind to an override.
        let user = extra::parse(&opts.extra_args);
        let effective_flash = match user.flash {
            Some(v) => v,
            None => opts.tuning.flash_attn,
        };
        let v_type = match &user.cache_v {
            Some(extra::KvWord::Known(c)) => Some(*c),
            Some(extra::KvWord::Unknown(_)) => None,
            None => opts.tuning.cache_type,
        };
        if let Some(c) = v_type.filter(|c| c.is_quantized()) {
            if effective_flash == Some(false) {
                warnings.push(format!(
                    "A quantized V cache (cache type {}) needs Flash Attention; with it off llama.cpp refuses to start. Turn Flash Attention on, or choose a float cache type.",
                    c.as_str()
                ));
            }
        }
        // H7: a saved PLE table is not a llama.cpp input. It is a Strata/Qwen4 side file; saying nothing left a profile that
        // named one looking as if it were used. The plan says so, and the launch writes no flag for it.
        if let Some(ple) = &opts.ple_gguf {
            warnings.push(format!(
                "llama.cpp does not read a PLE table, so {} is not used by this launch. Remove it from the profile, or start the Strata engine that reads it.",
                ple.display()
            ));
        }
        // a tuning field llama.cpp has no option for (the Strata reserves, for example) is said, never silently dropped
        if let Some(w) = opts.tuning.ignored_warning(EngineId::LlamaCpp, false) {
            warnings.push(w);
        }
        // The person's own `--spec-type` is the list that runs (`extra::filter` drops Plinth's copy). The plan must not
        // claim Plinth's MTP/draft types in that case; it says whose list is used instead.
        let user = extra::parse(&opts.extra_args);
        let spec_named = user.names("spec_type");
        if spec_named {
            steps.push("Use the speculative-decoding types in your extra arguments (--spec-type); Plinth writes none of its own.".into());
        }
        // `Drafting::Off` is the one choice that tells llama.cpp to draft nothing (`crate::types::Drafting`): no draft
        // layer is opened and no MTP blocks are read, so a saved draft model is not validated or stepped either.
        if opts.tuning.drafting != Some(crate::types::Drafting::Off) {
            if let Some(d) = &opts.draft_model {
                if !d.is_file() {
                    return Err(Error::Unsupported(format!("the draft model {} does not exist", d.display())));
                }
                steps.push(format!("Use {} as the draft model for speculative decoding.", d.display()));
            }
            // A saved `mtp: true` beside the explicit off is not read either, and a person's own list replaces it.
            if opts.mtp && !spec_named {
                steps.push("Use the model's own multi-token-prediction blocks for speculative decoding.".into());
            }
        }
        // Auto (unset) drafting: the MTP draft layer next to the model is used when there is one (issue #163)
        if opts.tuning.drafting != Some(crate::types::Drafting::Off) && !spec_named {
            if let Some(d) = &opts.draft_model {
                if crate::draft::is_mtp_file(&d.to_string_lossy()) && !steps.iter().any(|s| s.contains("multi-token-prediction")) {
                    steps.push(format!("Use {} as the MTP draft layer for speculative decoding.", d.display()));
                }
            }
        }
        Ok(PrepPlan {
            engine: EngineId::LlamaCpp,
            model: model.clone(),
            options: opts.clone(),
            build,
            steps,
            extra_disk_bytes: 0,
            warnings,
            derived: None,
            write_cap: None,
            input_identity: None,
            native_pack: None,
        })
    }

    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        for s in &plan.model.shards {
            if !s.is_file() {
                return Err(Error::Io { path: s.clone(), source: std::io::Error::from(std::io::ErrorKind::NotFound) });
            }
        }
        let port = free_port().map_err(|e| Error::Io { path: PathBuf::from("127.0.0.1"), source: e })?;
        // the projector and draft files this launch uses, decided now so the launch spec is a pure function of `Prepared`
        let mut artifacts: BTreeMap<String, PathBuf> = BTreeMap::new();
        if let Some(f) = vision::resolve(plan.model.first(), plan.options.mmproj.as_ref()).file {
            artifacts.insert("mmproj".into(), f);
        }
        if let Some(d) = &plan.options.draft_model {
            artifacts.insert("draft".into(), d.clone());
        }
        let fingerprint = fingerprint(plan, &artifacts)?;
        Ok(Prepared {
            engine: EngineId::LlamaCpp,
            model: plan.model.clone(),
            options: plan.options.clone(),
            build: plan.build.clone(),
            port,
            fingerprint,
            artifacts,
        })
    }

    /// llama.cpp reads the model where it is: carrying out the plan is the same read-only lookup a preview makes.
    fn prepare(&self, plan: &PrepPlan, _sink: &dyn Progress) -> Result<Prepared> {
        self.prepared_readonly(plan)
    }

    fn gpu_plan(&self, build: &InstalledBuild, _model: &ModelFiles, hw: &HardwareFacts, opts: &LaunchOptions) -> crate::gpuplan::GpuPlan {
        self.plan_with(build, hw, opts, ProbeMode::Start)
    }

    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        self.start_spec(prepared, preset, hw, ProbeMode::Start)
    }

    fn launch_spec_preview(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchPreview {
        let mut probes = Vec::new();
        let set = launch_cards(prepared.build.build.backend, hw, &prepared.options);
        // A preview runs nothing. It reads what a start already wrote down (the build's `--help` and its device list, both remembered
        // per build file), so from then on its command line is the start's command line. With nothing written down it shows the launch
        // it can prove without asking the build: one card, or every card of an `auto` request that the engine uses without `--device`.
        let plan = self.plan_with(&prepared.build, hw, &prepared.options, ProbeMode::Preview);
        if prepared.build.build.backend != Backend::Cpu && !set.is_empty() {
            let need_help = crate::multigpu::known_help_in(&prepared.build.root, &prepared.build.server_exe).is_none();
            let need_devices = crate::devices::known_devices_in(&prepared.build.root, &prepared.build.server_exe).is_none();
            if need_help || need_devices {
                let reads = match (need_help, need_devices) {
                    (true, true) => "`--help` (a fraction of a second) and `--list-devices`",
                    (true, false) => "`--help` (a fraction of a second)",
                    _ => "`--list-devices`",
                };
                probes.push(format!(
                    "a real start runs `{} {reads}` to read which graphics-card flags this build documents and how it numbers the {} card{} Plinth read, then names the cards with `--device CUDA<n>` when they match; this preview runs nothing, so it shows the launch it can decide without asking",
                    prepared.build.server_exe.display(),
                    set.len(),
                    if set.len() == 1 { "" } else { "s" }
                ));
            }
        }
        let plan = if set.is_empty() { crate::gpuplan::GpuPlan::cpu(plan.requested.clone(), plan.supported.clone()) } else { plan };
        LaunchPreview { spec: self.launch_spec_bound(prepared, preset, hw, &plan), plan, probes }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProbeMode {
    Preview,
    Start,
    // The workbench already asked through the contract runner. A missing
    // answer means the engine's choice is unknown, not an unprobed preview.
    Probed,
}

impl LlamaCppAdapter {
    fn start_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, mode: ProbeMode) -> LaunchSpec {
        // A start that stays on the processor needs no device; any other start is tied to the cards the plan says will run (listing
        // the build's devices is remembered per build file).
        let plan = self.plan_with(&prepared.build, hw, &prepared.options, mode);
        let plan = if resolve_on(prepared, preset.id, hw, Some(&plan)).offload == Offload::CpuOnly {
            crate::gpuplan::GpuPlan::cpu(plan.requested.clone(), plan.supported.clone())
        } else {
            plan
        };
        self.launch_spec_bound(prepared, preset, hw, &plan)
    }

    /// Only the supervisor probes directly. Other callers read cached answers.
    ///
    /// llama.cpp's own default is **every device it sees**, and its `-dev, --device <dev1,dev2,..>` takes a comma list. So the
    /// effective set is what the build's device list matched, and only that; a build whose list cannot be matched to the probe gets
    /// no `--device` and then picks its own cards, which is an unknown figure, never the requested set's sum.
    fn plan_with(&self, build: &InstalledBuild, hw: &HardwareFacts, opts: &LaunchOptions, mode: ProbeMode) -> crate::gpuplan::GpuPlan {
        use crate::gpuplan::{GpuPlan, Supported};
        use crate::hardware::{Devices, GpuSet};
        use crate::multigpu::{self, Help, Policy, Route};
        let backend = build.build.backend;
        let requested = opts.tuning.devices.clone().unwrap_or(Devices::Auto);
        let (cards, _) = hw.launch_gpus(&requested, backend.gpu_vendor(), backend == Backend::Cpu || opts.force_cpu, false);
        let help = if mode == ProbeMode::Start { multigpu::read_help_in(&build.root, &build.server_exe) } else { multigpu::known_help_in(&build.root, &build.server_exe) };
        let answered = help.as_ref();
        let asked = mode != ProbeMode::Preview;
        let help_arg = if asked { Help::Asked(answered) } else { answered.map_or(Help::NotRun, |h| Help::Asked(Some(h))) };
        let policy = multigpu::policy(Route::LlamaCpp, help_arg);
        let supported = Supported::of(&policy, answered.and_then(|h| h.device));
        let user = multigpu::user_device_args(&opts.extra_args);
        if cards.is_empty() {
            return GpuPlan::cpu(requested, supported).with_user_args(hw, &user);
        }
        let best = hw.best_card(&cards, backend.gpu_vendor(), backend.gpu_vendor());
        let one = best.map_or(GpuSet::default(), |c| GpuSet { indices: vec![c] });
        // which cards Plinth would name: every one the help documents a list for, else the best single card
        let several = matches!(policy, Policy::DeviceList { .. } | Policy::RepeatedDevice { .. })
            || (matches!(policy, Policy::Unknown) && asked);
        let wanted = if several { cards.clone() } else { one.clone() };
        // only a real start may run `--help`/`--list-devices`; a preview reads what a start already wrote down, and otherwise shows
        // the launch it can prove without asking the build
        let binding = if mode == ProbeMode::Start {
            crate::devices::bind_llama_build(backend, &build.root, &build.server_exe, hw, &wanted)
        } else if let Some(known) = crate::devices::known_binding(backend, &build.root, &build.server_exe, hw, &wanted) {
            known
        } else if mode == ProbeMode::Probed {
            crate::devices::GpuBinding::Unmappable("the build did not answer --list-devices".into())
        } else {
            // Nothing was run and no start wrote this build's device list down yet. llama.cpp without `--device` uses **every**
            // device it sees: that is exactly the request when the request covers every card that suits the build, so the preview
            // is sized for that set — the same figures a start uses. A chosen subset cannot be named without the probe (the build's
            // own device numbers are what `--list-devices` tells), so the preview shows the one card it can prove and says which
            // cards a start would bind.
            let suitable = hw.select_gpus(&Devices::Auto, backend.gpu_vendor());
            let plan = if several && cards.indices == suitable.indices {
                GpuPlan::cards(requested, supported, cards.clone(), vec![]).with_note(format!(
                    "A real start runs this build's `--help` and `--list-devices` (both once per build file) and names the cards it matched with `--device CUDA<n>`; this preview runs nothing, so it passes no device. llama.cpp then uses every graphics card it sees, which is this set ({}), so the figures here are that set's.",
                    cards.names(hw).join(" + ")
                ))
            } else {
                GpuPlan::cards(requested, Supported::Unknown, one.clone(), vec![]).with_note(format!(
                    "A real start runs this build's `--help` and `--list-devices` and names the cards you chose ({}) with `--device CUDA<n>`; this preview runs nothing and cannot tell this build's device numbers, so it shows one card ({}) and sizes for it. Nothing is refused.",
                    cards.names(hw).join(" + "),
                    one.names(hw).join(" + ")
                ))
            };
            return plan.with_user_args(hw, &user);
        };
        let plan = match binding {
            crate::devices::GpuBinding::Devices(ids) if ids.len() == wanted.len() => {
                // the build listed the probed cards itself: this is the set that runs, named the way the build numbers it
                let mut plan = GpuPlan::cards(requested, supported, wanted.clone(), vec!["--device".into(), ids.join(",")]);
                plan.binding = crate::devices::GpuBinding::Devices(ids);
                if !several && cards.is_multi() {
                    plan = plan.with_note(format!(
                        "This build takes one graphics card (its `--device` names one number), so this launch uses {} and cards {} stay idle; nothing is refused. Choose a card in Parameters (or `--devices`) to use another one.",
                        wanted.names(hw).join(" + "),
                        cards.without(best.unwrap_or(0)).names(hw).join(", ")
                    ));
                }
                if asked && answered.is_none() {
                    plan = plan.with_note("This build's `--help` did not answer, but its own `--list-devices` named these cards, so the device is passed by their numbers.");
                }
                plan
            }
            crate::devices::GpuBinding::Devices(_) => {
                // the build listed devices, but not the number this launch selected: nothing is named, and the engine's own choice
                // is what runs (an unknown figure, never the request's sum)
                GpuPlan::engine_chooses(
                    requested,
                    supported.clone(),
                    "this build's device list does not name the cards Plinth selected, so the engine picks its own",
                    one.clone(),
                    vec![],
                )
            }
            crate::devices::GpuBinding::Unmappable(why) => {
                // no device is passed: llama.cpp then uses every device it sees, which Plinth cannot read from the probe
                GpuPlan::engine_chooses(requested, supported.clone(), &why, one.clone(), vec![])
                    .with_note("Nothing is refused: the engine picks its own cards, and the video memory is marked unknown rather than summed over the cards you asked for. Choose a card in Parameters, or name the devices yourself in the extra arguments.")
            }
            crate::devices::GpuBinding::Unneeded => {
                // the build answered `--help` and documents no device flag: it picks its own cards
                GpuPlan::engine_chooses(
                    requested,
                    supported.clone(),
                    "its `--help` documents no `--device`, so the engine picks whichever cards it sees",
                    one.clone(),
                    vec![],
                )
            }
        };
        // a route that ends on one card, of a request for several: the plan says which card runs and which stay idle
        let plan = plan.explain_single(hw, &cards);
        // the person's own extra arguments name the cards: their flags win, and Plinth's step back
        plan.with_user_args(hw, &user)
    }

    /// [`EngineAdapter::launch_spec`] with the graphics cards decided: a bound CUDA start gets `--device` and the PCI bus order.
    fn launch_spec_bound(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, plan: &crate::gpuplan::GpuPlan) -> LaunchSpec {
        let alias = prepared.options.alias.clone().unwrap_or_else(|| prepared.model.name.clone());
        let mut args: Vec<String> = vec![
            "-m".into(),
            prepared.model.first().to_string_lossy().into_owned(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            prepared.port.to_string(),
            "--alias".into(),
            alias.clone(),
        ];
        args.extend(build_args_on(prepared, preset.id, hw, Some(plan)));
        let (device_args, mut env) = device_args(plan);
        args.extend(device_args);
        // On Linux the loader must find this build's own libraries beside the server (the CUDA build
        // links the runtime libraries the second archive put in the same folder); on Windows the DLLs
        // beside an exe are found without any search path, so nothing is added there.
        if !cfg!(windows) {
            if let Some(v) = crate::platform::child_loader_path(
                std::slice::from_ref(&prepared.build.bin_dir),
                std::env::var_os("LD_LIBRARY_PATH").as_deref(),
            ) {
                env.insert("LD_LIBRARY_PATH".into(), v);
            }
        }
        LaunchSpec {
            engine: EngineId::LlamaCpp,
            command: prepared.build.server_exe.clone(),
            args,
            env,
            env_clear: false,
            cwd: self.library.root().to_path_buf(),
            endpoint: Endpoint { port: prepared.port, health_path: "/health".into(), alias },
            files: vec![],
        }
    }
}

/// What the plan adds to the launch: the device arguments the plan decided (`--device CUDA<n>[,CUDA<m>]`, or nothing when the
/// engine picks its own cards), and the PCI bus order when a device is named, so CUDA numbers the cards the way the probe did.
fn device_args(plan: &crate::gpuplan::GpuPlan) -> (Vec<String>, BTreeMap<String, String>) {
    let named = !plan.binding.ids().is_empty() && plan.unknown.is_none();
    if !named && plan.args.is_empty() {
        return (vec![], BTreeMap::new());
    }
    let mut env = BTreeMap::new();
    if named || plan.args.iter().any(|a| a == "--device") {
        env.insert(crate::devices::CUDA_ORDER.0.to_string(), crate::devices::CUDA_ORDER.1.to_string());
    }
    let mut args = plan.args.clone();
    if named && !plan.args.iter().any(|a| a == "--device") {
        args.extend(["--device".to_string(), plan.binding.ids().join(",")]);
    }
    (args, env)
}

/// The cards a llama.cpp launch uses: the person's choice ([`crate::hardware::Devices`]), else every card that suits this build.
/// A launch that stays on the processor uses none.
fn launch_cards(backend: Backend, hw: &HardwareFacts, opts: &LaunchOptions) -> crate::hardware::GpuSet {
    if backend == Backend::Cpu || opts.force_cpu {
        return crate::hardware::GpuSet::default();
    }
    hw.select_gpus(opts.tuning.devices.as_ref().unwrap_or(&crate::hardware::Devices::Auto), backend.gpu_vendor())
}

fn fingerprint(plan: &PrepPlan, artifacts: &BTreeMap<String, PathBuf>) -> Result<String> {
    #[derive(serde::Serialize)]
    struct Inputs<'a> {
        engine: &'static str,
        build: &'a BuildRef,
        commit: &'a Option<String>,
        server_exe_len: u64,
        shards: Vec<(String, u64, u64)>,
        options: &'a LaunchOptions,
        /// projector and draft files; absent (so the hash is the old one) when there are none
        #[serde(skip_serializing_if = "Vec::is_empty")]
        extra_files: Vec<(String, String, u64, u64)>,
    }
    let mut extra_files = Vec::new();
    for (k, p) in artifacts {
        let m = std::fs::metadata(p).at(p)?;
        let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        extra_files.push((k.clone(), p.to_string_lossy().into_owned(), m.len(), mtime));
    }
    let exe_len = std::fs::metadata(&plan.build.server_exe).at(&plan.build.server_exe)?.len();
    let mut shards = Vec::new();
    for s in &plan.model.shards {
        let m = std::fs::metadata(s).at(s)?;
        let mtime = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        shards.push((s.to_string_lossy().into_owned(), m.len(), mtime));
    }
    let bytes = serde_json::to_vec(&Inputs {
        engine: "llama_cpp",
        build: &plan.build.build,
        commit: &plan.build.commit,
        server_exe_len: exe_len,
        shards,
        options: &plan.options,
        extra_files,
    })
    .expect("fingerprint inputs serialise");
    Ok(hex::encode(Sha256::digest(bytes)))
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CpuMoe {
    None,
    All,
    FirstLayers(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Offload {
    CpuOnly,
    /// `gpu_layers: None` leaves `-ngl` to llama.cpp (which then fits what it can).
    Explicit { gpu_layers: Option<u32>, cpu_moe: CpuMoe },
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Resolved {
    pub context: u32,
    pub batch: u32,
    pub ubatch: u32,
    /// The requests served at once (`-np`), the person's own value when their extra arguments name one.
    pub parallel: u32,
    /// The processor threads (`-t`), when the launch writes one.
    pub threads: Option<u32>,
    /// The Flash Attention setting the launch passes on (`-fa on/off`), when the user chose one. The same value feeds the
    /// memory estimate, so it cannot estimate an FA-on launch for a start that turns FA off.
    pub flash_attn: Option<bool>,
    pub offload: Offload,
    pub ple_to_cpu: bool,
    /// The K and V cache words this launch runs with, when it writes one. They can differ when the person names only one
    /// (`-ctk`), which the engine allows outside MLA models.
    pub cache_k: Option<String>,
    pub cache_v: Option<String>,
    /// A word in the person's own arguments that Plinth cannot size: the launch is kept, and the memory estimate says so.
    pub kv_unknown: bool,
    pub notes: Vec<String>,
}

const MIB: u64 = 1 << 20;

/// Floor for the video memory kept free beside the weights and the conversation memory: the CUDA context (230 MiB measured)
/// and the compute buffer of `-ub 256`. The per-preset margin comes on top. A launch whose own micro-batch, context or
/// effective Flash Attention setting needs more uses that computed figure instead (see [`Basis::compute_reserve_mib`]); the
/// measured floor stays for the dense, Flash-Attention-on case it was calibrated for. This was a flat 1024 MiB, about twice
/// what was measured, on top of the same margin.
const COMPUTE_RESERVE_MIB: u64 = 512;

/// The context a Balanced start begins from and never goes below (capped at the model's training length).
pub const CONTEXT_FLOOR: u32 = 4096;
/// The contexts tried above the floor, smallest first, besides the model's own training length.
const CONTEXT_STEPS: [u32; 8] = [8192, 16384, 32768, 65536, 131_072, 262_144, 524_288, 1_048_576];

/// Rough KV-cache size for `ctx` tokens at `bytes_per_element` (2.0 for f16), used to leave room for it on the GPU and to
/// choose the context. A model whose header says `full_attention_interval` keeps a KV cache only in those attention layers
/// (the same rule `plinth_hub::estimate::ModelShape::from_gguf` uses for the memory estimate); without that key it is an
/// upper bound counting every layer, falling back to a typical 8 KV heads x 128 when the header does not say.
fn kv_estimate_mib(f: &GgufFacts, ctx: u32, bytes_per_element: f64) -> u64 {
    (kv_bytes_per_token(f, bytes_per_element) * f64::from(ctx) / MIB as f64) as u64
}

/// The conversation memory one token costs, in bytes: keys and values of every layer that keeps a KV cache (see
/// [`kv_estimate_mib`]).
pub(crate) fn kv_bytes_per_token(f: &GgufFacts, bytes_per_element: f64) -> f64 {
    kv_bytes_per_token_split(f, bytes_per_element, bytes_per_element)
}

/// [`kv_bytes_per_token`] with different K and V words, as `-ctk`/`-ctv` allow outside MLA models.
pub(crate) fn kv_bytes_per_token_split(f: &GgufFacts, k_bytes: f64, v_bytes: f64) -> f64 {
    let block_layers = f.block_count.unwrap_or(32);
    // Next-token (MTP) blocks sit at the end of `block_count` and are not run layers, exactly as `ModelShape` counts them.
    let layers = block_layers.saturating_sub(f.nextn_predict_layers.unwrap_or(0)).max(1);
    // Hybrid models (Qwen3.5, Qwen4): every `full_attention_interval`-th layer is full attention and the others are linear
    // attention with a small fixed state, so only those layers carry a KV cache. A header without the key keeps every layer.
    let cached_layers = match f.full_attention_interval.filter(|interval| *interval > 1) {
        Some(interval) => layers / interval,
        None => layers,
    };
    let kv_heads = f.head_count_kv.or(f.head_count).unwrap_or(8);
    let head_dim = f
        .key_length
        .or_else(|| Some(f.embedding_length? / f.head_count?))
        .unwrap_or(128);
    (k_bytes + v_bytes) * cached_layers as f64 * kv_heads as f64 * head_dim as f64
}

/// [`kv_estimate_mib`] with different K and V words.
fn kv_estimate_mib_split(f: &GgufFacts, ctx: u32, k_bytes: f64, v_bytes: f64) -> u64 {
    (kv_bytes_per_token_split(f, k_bytes, v_bytes) * f64::from(ctx) / MIB as f64) as u64
}

/// Whether a launch at some context fits the memory that is free.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    Yes,
    No,
    /// The offload was chosen by the user or by llama.cpp itself, or the free video memory is unknown: Plinth cannot say.
    Unknown,
}

/// Where the weights go at one context, and what Plinth knows about whether that fits.
struct Placement {
    offload: Offload,
    fit: Fit,
    notes: Vec<String>,
}

/// The facts [`resolve_parts`] decides from.
struct Basis<'a> {
    model: &'a ModelFiles,
    o: &'a LaunchOptions,
    /// Free video memory of every card the launch may use, added up (one card's figure for a one-card launch). `None` when one of
    /// them does not report it.
    free_mib: Option<u64>,
    cpu_only: bool,
    margin_mib: u64,
    vram_cap_mib: Option<u64>,
    kv_k_bytes: f64,
    kv_v_bytes: f64,
    /// The micro-batch the launch passes (`-ub`), for the compute-buffer reserve the estimate sizes.
    ubatch: u32,
    /// The effective Flash Attention setting when this is llama.cpp's own placement: its compute reserve follows the launch's
    /// context, micro-batch and this setting. `None` for another engine's placement, which keeps the flat measured floor
    /// because it does not apply llama.cpp's `tuning.flash_attn` or size its estimate with it.
    flash_attention: Option<bool>,
    /// The model's feed-forward activation width and vocabulary, as the hub estimator's `ModelShape::from_gguf` reads them.
    /// They size the compute-buffer reserve (Qwen4's logits tensor and MoE expert width are not the 3x/150k fallbacks).
    compute_n_ff: u64,
    compute_n_vocab: Option<u64>,
    /// A person's own `-ngl auto/all` or `--cpu-moe` is an explicit placement Plinth cannot size, even when it names no number.
    force_explicit: bool,
}

impl Basis<'_> {
    fn kv_mib(&self, ctx: u32) -> u64 {
        kv_estimate_mib_split(&self.model.facts, ctx, self.kv_k_bytes, self.kv_v_bytes)
    }

    /// Video memory needed beside the weights and the conversation memory at `context`: the CUDA context plus the compute
    /// buffer the hub estimator computes for this launch's micro-batch and effective Flash Attention setting (the context
    /// mask and, with Flash Attention off, the score matrices grow with the context). Never below the measured floor.
    fn compute_reserve_mib(&self, context: u32) -> u64 {
        let Some(flash_attention) = self.flash_attention else {
            return COMPUTE_RESERVE_MIB;
        };
        let overhead = plinth_hub::estimate::overhead_for("llama_cpp");
        let f = &self.model.facts;
        let compute = plinth_hub::estimate::compute_buffer_bytes(
            f.architecture.as_deref().unwrap_or(""),
            f.embedding_length.unwrap_or(0),
            f.head_count.unwrap_or(0),
            self.compute_n_ff,
            self.compute_n_vocab,
            overhead,
            flash_attention,
            u64::from(self.ubatch),
            u64::from(context),
        );
        COMPUTE_RESERVE_MIB.max((overhead.gpu_context_bytes + compute).div_ceil(MIB))
    }

    /// The offload for `context`: what the user asked for, else what the free video memory allows after the reserve.
    fn place(&self, context: u32) -> Placement {
        let (o, f, model) = (self.o, &self.model.facts, self.model);
        if self.cpu_only {
            return Placement { offload: Offload::CpuOnly, fit: Fit::Yes, notes: vec![] };
        }
        if self.force_explicit || o.gpu_layers.is_some() || o.n_cpu_moe.is_some() || o.cpu_moe_all {
            // Plinth's own expert choice has always come with `-ngl 99` when it names no layer count; a person's own
            // `-ngl` is in their extra arguments and replaces this copy before the line is built.
            let gpu_layers = o.gpu_layers.or_else(|| (o.n_cpu_moe.is_some() || o.cpu_moe_all).then_some(99));
            let offload = Offload::Explicit { gpu_layers, cpu_moe: if o.cpu_moe_all { CpuMoe::All } else { o.n_cpu_moe.map_or(CpuMoe::None, CpuMoe::FirstLayers) } };
            return Placement { offload, fit: Fit::Unknown, notes: vec![] };
        }
        let Some(free) = self.free_mib else {
            // Without a reading, let llama.cpp decide placement for both manual and automatic launches.
            let notes = vec!["Plinth could not read how much video memory is free, so llama.cpp decides how much goes on the graphics card.".to_string()];
            return Placement { offload: Offload::Explicit { gpu_layers: None, cpu_moe: CpuMoe::None }, fit: Fit::Unknown, notes };
        };
        let budget = self.vram_cap_mib.map_or(free, |c| c.min(free));
        let kv = self.kv_mib(context);
        let reserve = self.compute_reserve_mib(context) + kv + self.margin_mib;
        let usable = budget.saturating_sub(reserve);
        let on_gpu_mib = (model.total_bytes.saturating_sub(f.ple_bytes)) / MIB;
        let layers = f.block_count;
        // what the weights placed on the card take, and whether they fit beside the reserve
        let fits = |weights_mib: u64| if weights_mib + reserve <= budget { Fit::Yes } else { Fit::No };
        if on_gpu_mib <= usable {
            Placement { offload: Offload::Explicit { gpu_layers: Some(99), cpu_moe: CpuMoe::None }, fit: Fit::Yes, notes: vec![] }
        } else if let (true, Some(n)) = (f.is_moe() && f.expert_bytes > 0, layers) {
            // Attention and shared weights stay on the GPU; experts fill what is left.
            let experts_mib = f.expert_bytes / MIB;
            let rest_mib = on_gpu_mib.saturating_sub(experts_mib);
            let per_layer = (experts_mib / n.max(1)).max(1);
            let experts_on_gpu = (usable.saturating_sub(rest_mib) / per_layer).min(n);
            let on_cpu = (n - experts_on_gpu) as u32;
            let notes = vec![format!("Estimate: about {usable} MiB of video memory is usable after leaving room for the conversation memory.")];
            let fit = fits(rest_mib + per_layer * experts_on_gpu);
            let cpu_moe = if on_cpu as u64 >= n { CpuMoe::All } else { CpuMoe::FirstLayers(on_cpu) };
            Placement { offload: Offload::Explicit { gpu_layers: Some(99), cpu_moe }, fit, notes }
        } else if let Some(n) = layers {
            let per_layer = (on_gpu_mib / (n + 1)).max(1);
            let fit_layers = (usable / per_layer).min(n + 1) as u32;
            let notes = vec![format!("Estimate: about {usable} MiB of video memory is usable after leaving room for the conversation memory.")];
            Placement { offload: Offload::Explicit { gpu_layers: Some(fit_layers), cpu_moe: CpuMoe::None }, fit: fits(per_layer * u64::from(fit_layers)), notes }
        } else {
            let notes = vec!["The model file does not say how many layers it has, so llama.cpp decides how much goes on the graphics card.".to_string()];
            Placement { offload: Offload::Explicit { gpu_layers: None, cpu_moe: CpuMoe::None }, fit: Fit::Unknown, notes }
        }
    }

    /// How much of the model sits on the card, as a number to compare two placements by (a full offload is the biggest).
    fn gpu_share(&self, o: &Offload) -> u64 {
        match o {
            Offload::CpuOnly => 0,
            Offload::Explicit { gpu_layers: None, .. } => 0,
            Offload::Explicit { gpu_layers: Some(g), cpu_moe: CpuMoe::None } => {
                if u64::from(*g) >= self.model.facts.block_count.unwrap_or(98) + 1 || *g >= 99 {
                    u64::MAX
                } else {
                    u64::from(*g)
                }
            }
            Offload::Explicit { cpu_moe: CpuMoe::All, .. } => 0,
            Offload::Explicit { cpu_moe: CpuMoe::FirstLayers(k), .. } => self.model.facts.block_count.unwrap_or(0).saturating_sub(u64::from(*k)),
        }
    }

    /// A longer context may not push more of the model onto the processor than a tenth of what the card held at the floor.
    fn same_class(&self, base: &Offload, cand: &Offload) -> bool {
        let (a, b) = (self.gpu_share(base), self.gpu_share(cand));
        if a == u64::MAX {
            return b == u64::MAX;
        }
        b + (a / 10).max(1) >= a
    }

    /// The most context that fits (see [`resolve_parts`]): the largest of the floor, the steps and the training length at
    /// which the model stays in the same place on the card and the conversation memory leaves free RAM. `None` when Plinth
    /// cannot tell (the training length is unknown, the offload was chosen by someone else): the floor then stays.
    fn auto_context(&self, train: Option<u32>, free_ram_mib: Option<u64>) -> Option<u32> {
        let train = train?;
        let floor = CONTEXT_FLOOR.min(train);
        let base = self.place(floor);
        if base.fit != Fit::Yes {
            return None;
        }
        let rungs = CONTEXT_STEPS.iter().copied().filter(|c| *c > floor && *c < train).chain(std::iter::once(train)).filter(|c| *c > floor);
        let mut best = floor;
        for c in rungs {
            let cand = self.place(c);
            let ram_ok = match free_ram_mib {
                // a quarter of the free RAM at most goes to the conversation memory; the weights are mapped and need not be free
                Some(free) => self.kv_mib(c) <= free / 4,
                None => self.gpu_share(&cand.offload) == u64::MAX,
            };
            if cand.fit != Fit::Yes || !self.same_class(&base.offload, &cand.offload) || !ram_ok {
                break;
            }
            best = c;
        }
        (best > floor).then_some(best)
    }
}

pub(crate) fn resolve(p: &Prepared, preset: PresetId, hw: &HardwareFacts) -> Resolved {
    resolve_on(p, preset, hw, None)
}

/// [`resolve`] with the launch's graphics-card plan: the context and the offload are sized from the **effective** cards
/// ([`crate::gpuplan::GpuPlan::estimate_set`]), and the free video memory is [`crate::gpuplan::GpuMemory`]'s figure — `None` when
/// the engine picks its own cards, so llama.cpp decides the offload itself instead of a sum being used as if it were that card's.
pub(crate) fn resolve_on(p: &Prepared, preset: PresetId, hw: &HardwareFacts, plan: Option<&crate::gpuplan::GpuPlan>) -> Resolved {
    resolve_parts_on(&p.model, &p.options, p.build.build.backend, preset, hw, plan)
}

/// What a launch of `model` with `o` on a build of this `backend` will do: context and offload. [`resolve`]
/// with the pieces of a [`Prepared`] taken apart, so the resource check can ask the same question before anything
/// is prepared.
///
/// The context of a Balanced start nobody chose is **the most that fits**: from [`CONTEXT_FLOOR`] up the ladder to the model's
/// training length, as long as the layers on the card stay the same (within a tenth), the conversation memory (at the cache type
/// the launch uses, by the KV estimate) fits the free video memory beside them, and it takes a quarter of the free RAM at most.
/// Without a training length in the file, with the offload chosen by the user or by llama.cpp, or without a reading of the free
/// video memory, it stays at the floor. The other presets keep their own number (Long context 32768, Low video memory 2048), and
/// a context the user gave always wins as it is: an explicit number is never rewritten to the model's stated length (the stated
/// length is said in the notes, no scaling is added). A preset nobody chose is capped there instead.
pub(crate) fn resolve_parts(model: &ModelFiles, o: &LaunchOptions, backend: Backend, preset: PresetId, hw: &HardwareFacts) -> Resolved {
    resolve_parts_on(model, o, backend, preset, hw, None)
}

/// [`resolve_parts`] for a launch whose cards are already decided (see [`resolve_on`]).
pub(crate) fn resolve_parts_on(model: &ModelFiles, o: &LaunchOptions, backend: Backend, preset: PresetId, hw: &HardwareFacts, plan: Option<&crate::gpuplan::GpuPlan>) -> Resolved {
    resolve_parts_with(model, o, backend, preset, hw, plan, PlacementRule::llama_cpp())
}

/// How a placement decision is made, when it is not llama.cpp's own (issue #288, item 3).
#[derive(Clone, Copy)]
pub(crate) struct PlacementRule {
    /// Print the notes of llama.cpp's own placement. They describe a `-ngl` / `--cpu-moe` choice, and the "usable" figure
    /// that goes with them is made with llama.cpp's own conversation-memory bound — so they are not printed for an engine
    /// that places its own weights and whose estimate is made another way.
    pub notes: bool,
    /// Parse the person's own llama.cpp flags (`-c`, `-ctk`, `-ngl`, ...). Only the llama.cpp adapter does: another engine's
    /// extra arguments are its own language, and reading them as llama.cpp's would change a launch nobody asked to change.
    pub llama_args: bool,
    /// Whether the placement reserve follows this launch's context, micro-batch and effective Flash Attention (the same
    /// inputs the llama.cpp estimate uses). Only llama.cpp's own placement does: the Strata engines do not apply
    /// `tuning.flash_attn` or size their estimate with it, so the flat measured floor stays for them.
    pub llama_compute_reserve: bool,
}

impl PlacementRule {
    /// llama.cpp's own placement, with its own notes and its own conversation-memory bound.
    pub(crate) fn llama_cpp() -> PlacementRule {
        PlacementRule { notes: true, llama_args: true, llama_compute_reserve: true }
    }

    /// The shared placement defaults another engine borrows from the estimate, without llama.cpp's Flash Attention-aware
    /// compute reserve: that setting and the resulting layer placement are not its own.
    pub(crate) fn shared(notes: bool, llama_args: bool) -> PlacementRule {
        PlacementRule { notes, llama_args, llama_compute_reserve: false }
    }
}

/// Resolve shared defaults without interpreting other engines' arguments as llama.cpp flags.
pub(crate) fn resolve_parts_on_for(
    model: &ModelFiles,
    o: &LaunchOptions,
    backend: Backend,
    preset: PresetId,
    hw: &HardwareFacts,
    plan: Option<&crate::gpuplan::GpuPlan>,
    placement: PlacementRule,
) -> Resolved {
    resolve_parts_with(model, o, backend, preset, hw, plan, placement)
}

fn resolve_parts_with(
    model: &ModelFiles,
    o: &LaunchOptions,
    backend: Backend,
    preset: PresetId,
    hw: &HardwareFacts,
    plan: Option<&crate::gpuplan::GpuPlan>,
    placement: PlacementRule,
) -> Resolved {
    let f = &model.facts;
    let user = if placement.llama_args { extra::parse(&o.extra_args) } else { extra::UserArgs::default() };
    // The person's own inference flags are the launch's values. The copy Plinth would write is removed from the line before
    // their arguments are appended (`extra::filter`), so the plan, the estimate and the argv say the same thing.
    let mut effective = o.clone();
    if user.batch.is_some() {
        effective.tuning.batch = user.batch;
    }
    if let Some(flash) = user.flash {
        effective.tuning.flash_attn = flash;
    }
    if user.threads.is_some() {
        effective.tuning.threads = user.threads;
    }
    if user.parallel.is_some() {
        effective.tuning.parallel = user.parallel;
    }
    let mut force_explicit = false;
    if let Some(layers) = user.gpu_layers {
        effective.gpu_layers = match layers {
            extra::Layers::N(n) => Some(n),
            extra::Layers::Auto | extra::Layers::All => None,
        };
        // `auto`/`all` name no number Plinth can size; the engine decides the placement.
        force_explicit = matches!(layers, extra::Layers::Auto | extra::Layers::All);
    }
    if let Some(moe) = user.cpu_moe {
        match moe {
            extra::CpuMoeChoice::All => {
                effective.cpu_moe_all = true;
                effective.n_cpu_moe = None;
            }
            extra::CpuMoeChoice::First(n) => {
                effective.cpu_moe_all = false;
                effective.n_cpu_moe = Some(n);
            }
        }
    }
    let o = &effective;
    let (base_ctx, batch, ubatch, margin_mib, vram_cap_mib) = match preset {
        PresetId::Balanced => (CONTEXT_FLOOR, 512u32, 256u32, 512u64, None),
        PresetId::LongContext => (32768, 512, 256, 768, None),
        PresetId::LowVram => (2048, 256, 128, 256, Some(6144u64)),
    };
    // a batch the user chose: `-b` is it, `-ub` stays at the preset's value unless that is more than the batch
    let batch = o.tuning.batch.filter(|b| *b > 0).unwrap_or(batch);
    let mut ubatch = ubatch.min(batch);
    if let Some(ub) = user.ubatch.filter(|n| *n > 0) {
        ubatch = ub;
    }
    // the cards that will really run; without a plan (the no-adapter path) the requested set stands in, as it always did
    let cards = plan.map_or_else(|| launch_cards(backend, hw, o), |p| p.estimate_set(hw));
    let free_mib = match plan.map(|p| p.memory(hw)) {
        Some(crate::gpuplan::GpuMemory::Known { free_mib, .. }) => free_mib,
        Some(crate::gpuplan::GpuMemory::Unknown { .. }) => None,
        None => cards.free_mib(hw),
    };
    let cpu_only = cards.is_empty() || backend == Backend::Cpu || o.force_cpu;
    // The effective Flash Attention setting the estimate uses too: the person's own choice (`-fa`), else whether the first
    // effective card supports it (an unread capability keeps the estimator's supported default). Only llama.cpp's own
    // placement follows it; another engine keeps the flat measured floor (see `PlacementRule::llama_compute_reserve`).
    let flash_attention = placement.llama_compute_reserve.then(|| {
        let flash_supported = cards
            .indices
            .first()
            .and_then(|i| hw.gpus.get(*i))
            .and_then(|g| g.compute_capability)
            .map_or(true, |(major, _)| major >= 7);
        o.tuning.flash_attn.unwrap_or(flash_supported)
    });
    // The hub estimator sizes the compute buffer with the model's own feed-forward width and vocabulary. Read them from
    // the header for llama.cpp's own placement reserve too (metadata only, `gguf_meta` is not part of a pack's identity);
    // when the header cannot be read, the old fallback stays.
    let compute_meta = placement.llama_compute_reserve.then(|| crate::gguf_meta::read_meta(model.first())).flatten();
    let compute_n_ff = compute_meta.as_ref().map_or(0, |m| m.feed_forward_width(f.expert_count, f.expert_used_count));
    let compute_n_vocab = compute_meta.as_ref().and_then(|m| m.vocab_size);
    let default_k_bytes = o.tuning.cache_type.map_or(CacheType::F16.bytes_per_element(), |c| c.bytes_per_element());
    let k_bytes = user.cache_k.as_ref().map_or(Some(default_k_bytes), extra::KvWord::bytes);
    let v_bytes = user.cache_v.as_ref().map_or(Some(default_k_bytes), extra::KvWord::bytes);
    let draft_kv_unknown = matches!(user.draft_cache_k, Some(extra::KvWord::Unknown(_))) || matches!(user.draft_cache_v, Some(extra::KvWord::Unknown(_)));
    let kv_unknown = k_bytes.is_none() || v_bytes.is_none() || draft_kv_unknown;
    let cache_k = user.cache_k.as_ref().map(|w| w.word().to_string()).filter(|w| !w.is_empty()).or_else(|| o.tuning.cache_type.map(|c| c.as_str().to_string()));
    let cache_v = user.cache_v.as_ref().map(|w| w.word().to_string()).filter(|w| !w.is_empty()).or_else(|| o.tuning.cache_type.map(|c| c.as_str().to_string()));
    let basis = Basis {
        model,
        o,
        free_mib,
        cpu_only,
        margin_mib,
        vram_cap_mib,
        kv_k_bytes: k_bytes.unwrap_or(CacheType::F16.bytes_per_element()),
        kv_v_bytes: v_bytes.unwrap_or(CacheType::F16.bytes_per_element()),
        ubatch,
        flash_attention,
        compute_n_ff,
        compute_n_vocab,
        force_explicit,
    };
    let train = f.context_length.and_then(|c| u32::try_from(c).ok());
    let mut notes = Vec::new();
    let mut context = match o.context {
        Some(c) => c,
        None if preset == PresetId::Balanced => {
            let free_ram_mib = hw.ram_free_bytes.map(|b| b / MIB);
            match basis.auto_context(train, free_ram_mib) {
                Some(c) => {
                    notes.push(format!("The context is {c} tokens: the most that fits in video memory and RAM with this model (it was trained for {}).", train.unwrap_or(c)));
                    c
                }
                None => base_ctx,
            }
        }
        None => base_ctx,
    };
    if let Some(train) = train {
        if context > train && o.tuning.yarn_target.is_none() {
            if o.context.is_some() {
                // A context the person gave (their launch file, profile or the parameters tab) is used as it is: the stated
                // length is a fact to say, never a reason to rewrite the number behind their back. No scaling is added on
                // its own; the engine decides whether it runs at that length.
                notes.push(format!("The context is {context} tokens, past the {train} this model states, as it was set; Plinth adds no rope scaling, so llama.cpp decides whether it runs at that length."));
            } else {
                context = train;
                notes.push(format!("The model was trained for at most {train} tokens, so the context is capped there."));
            }
        }
    }
    // An explicit extension (issue #279) is the length this launch runs at: the person's own target, not the model's
    // stated length and not a preset. The plan has already refused a target it cannot honour.
    if let Some(target) = o.tuning.yarn_target {
        context = target;
        notes.push(format!(
            "The context is {target} tokens: the length this launch extends to with YaRN (the model states {}).",
            train.map_or_else(|| "no length of its own".to_string(), |t| format!("{t} tokens"))
        ));
    }
    // The person's own `-c/--ctx-size` is the context this launch runs at, written as they wrote it. Plinth's training-length
    // cap is a fact about the model, not a second decision: it is said, and the engine decides.
    if let Some(c) = user.context {
        context = if c == 0 { train.unwrap_or(base_ctx) } else { c };
        notes.push(if c == 0 {
            format!("The context is {context} tokens: your `-c 0` asks llama.cpp to load the model's own length.")
        } else {
            format!("The context is {c} tokens: the value your extra arguments name (`-c/--ctx-size`), used as written.")
        });
        if let Some(train) = train.filter(|t| c > *t) {
            notes.push(format!("Your context is longer than the {train} tokens this model states; the engine decides how it runs."));
        }
    }
    let ple_to_cpu = f.has_per_layer_token_embd;
    let mut placed = basis.place(context);
    // An automatic projection of zero layers (or an impossible MoE split) must
    // not turn into an explicit CPU request. Keep manual choices and LowVram.
    if placement.llama_args && !cpu_only && vram_cap_mib.is_none()
        && !force_explicit && o.gpu_layers.is_none() && o.n_cpu_moe.is_none() && !o.cpu_moe_all
        && (placed.fit == Fit::No || matches!(placed.offload, Offload::Explicit { gpu_layers: Some(0), .. }))
    {
        placed.offload = Offload::Explicit { gpu_layers: None, cpu_moe: CpuMoe::None };
        placed.notes.push("Estimated GPU space is tight. llama.cpp will choose layer placement at load time.".into());
    }
    if placement.notes {
        notes.extend(placed.notes);
        if let Some(s) = user.sentence() {
            notes.push(s);
        }
        if let Some(s) = user.unknown_estimate() {
            notes.push(s);
        }
    }
    if cards.is_multi() && free_mib.is_some() {
        notes.push(format!(
            "The launch may use {} graphics cards ({}), so its context and offload are sized from their total free video memory, {} MiB.",
            cards.len(),
            cards.names(hw).join(" + "),
            free_mib.unwrap_or(0)
        ));
    }
    Resolved {
        context,
        batch,
        ubatch,
        parallel: o.tuning.parallel.filter(|n| *n > 0).unwrap_or(1),
        threads: o.tuning.threads.filter(|n| *n > 0),
        flash_attn: o.tuning.flash_attn,
        offload: placed.offload,
        ple_to_cpu,
        cache_k,
        cache_v,
        kv_unknown,
        notes,
    }
}

/// Whether the vision projector of this launch stays in system memory (llama.cpp `--no-mmproj-offload`). The person's own
/// tuning choice wins over everything, in both directions: chosen on, the projector stays in RAM even with every layer on the
/// card; chosen off, it goes to the card even on a launch that must stay on the processor. With no choice, Plinth's own rule
/// applies: a launch that has to stay on the processor ([`LaunchOptions::force_cpu`]) keeps the projector there too. A CPU build
/// has nothing to switch off, and a launch without a projector adds no flag either way.
fn projector_on_cpu(p: &Prepared) -> bool {
    p.options.tuning.projector_on_cpu.unwrap_or(p.options.force_cpu && p.build.build.backend != Backend::Cpu)
}

fn build_args(p: &Prepared, preset: PresetId, hw: &HardwareFacts) -> Vec<String> {
    build_args_on(p, preset, hw, None)
}

/// [`build_args`] with the launch's graphics-card plan (see [`resolve_on`]).
fn build_args_on(p: &Prepared, preset: PresetId, hw: &HardwareFacts, plan: Option<&crate::gpuplan::GpuPlan>) -> Vec<String> {
    let r = resolve_on(p, preset, hw, plan);
    let t = &p.options.tuning;
    let mut a: Vec<String> = vec![
        "-c".into(),
        r.context.to_string(),
        "-np".into(),
        r.parallel.to_string(),
        "-b".into(),
        r.batch.to_string(),
        "-ub".into(),
        r.ubatch.to_string(),
    ];
    if let Some(n) = r.threads {
        a.extend(["-t".into(), n.to_string()]);
    }
    if let Some(fa) = r.flash_attn {
        a.extend(["-fa".into(), if fa { "on" } else { "off" }.into()]);
    }
    if let Some(ct) = t.cache_type {
        a.extend(["--cache-type-k".into(), ct.as_str().into(), "--cache-type-v".into(), ct.as_str().into()]);
    }
    match &r.offload {
        Offload::CpuOnly => a.extend(["-ngl".into(), "0".into()]),
        Offload::Explicit { gpu_layers, cpu_moe } => {
            if let Some(n) = gpu_layers {
                a.extend(["-ngl".into(), n.to_string()]);
            }
            match cpu_moe {
                CpuMoe::None => {}
                CpuMoe::All => a.push("--cpu-moe".into()),
                CpuMoe::FirstLayers(n) => a.extend(["--n-cpu-moe".into(), n.to_string()]),
            }
        }
    }
    if r.ple_to_cpu && r.offload != Offload::CpuOnly {
        a.extend(["-ot".into(), "per_layer_token_embd=CPU".into()]);
    }
    if p.options.embedding {
        a.push("--embedding".into());
    }
    // On a GPU build the projector and the draft model go to the card by themselves; a launch that must stay on the
    // processor says so for each of them.
    let forced_cpu = p.options.force_cpu && p.build.build.backend != Backend::Cpu;
    if let Some(m) = p.artifacts.get("mmproj") {
        a.extend(["--mmproj".into(), m.to_string_lossy().into_owned()]);
        if projector_on_cpu(p) {
            a.push("--no-mmproj-offload".into());
        }
    }
    let mut spec: Vec<&str> = Vec::new();
    // `Drafting::Off` also keeps the saved draft model off the line: the person turned drafting off, and `-md` would open a
    // second model anyway (with `--spec-type draft-simple`, and with the MTP blocks of an MTP file).
    if t.drafting != Some(crate::types::Drafting::Off) {
        if let Some(d) = p.artifacts.get("draft") {
            a.extend(["-md".into(), d.to_string_lossy().into_owned()]);
            if r.offload != Offload::CpuOnly {
                a.extend(["-ngld".into(), "99".into()]);
            } else if forced_cpu {
                a.extend(["-ngld".into(), "0".into()]);
            }
            // The MTP draft layer of a model family is read with its own speculative type (issue #163); any other
            // draft model keeps llama.cpp's plain draft path.
            let name = d.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            spec.push(if crate::draft::is_mtp_file(name) { "draft-mtp" } else { "draft-simple" });
        }
    }
    // `Drafting::Off` wins over a saved `mtp: true`: the same rule as in `plan`, so the preview and the start agree.
    if p.options.mtp && t.drafting != Some(crate::types::Drafting::Off) && !spec.contains(&"draft-mtp") {
        spec.push("draft-mtp");
    }
    if !spec.is_empty() {
        a.extend(["--spec-type".into(), spec.join(",")]);
    }
    a.push("--no-webui".into());
    // An explicit YaRN extension (issue #279), unless the person's own arguments already decide the rope scaling.
    if let (Some(target), false) = (t.yarn_target, names_rope_flags(&p.options.extra_args)) {
        if let Some(train) = context_of(&p.model).0 {
            a.extend(rope_args(train, target));
        }
    }
    // the person's own extra arguments, last and verbatim (validated in the plan; one argv element each, no shell). Their
    // explicit value for an inference option replaces Plinth's copy instead of being appended beside it; aliases and both
    // sides of a boolean pair are one option (`extra::parse`/`extra::filter`).
    let user = extra::parse(&p.options.extra_args);
    extra::filter(&mut a, &user);
    a.extend(p.options.extra_args.iter().cloned());
    a
}

/// What the model states about its context and about positions: the GGUF header's own keys (`gguf_meta`), or a native
/// pack's own header (`basalt::pack_meta`). Metadata only — nothing here decides a byte of any pack (issue #279).
fn context_of(model: &ModelFiles) -> (Option<u32>, crate::context::RopeScaling) {
    let first = model.first();
    let meta = if crate::basalt::native_pack::is_basalt_pack(model) {
        crate::basalt::pack_meta::facts(first).map(|f| crate::gguf_meta::GgufMeta {
            architecture: f.architecture,
            context_length: f.context_length,
            rope_scaling_type: f.rope_scaling_type,
            rope_scaling_factor: f.rope_scaling_factor,
            rope_scaling_original_context: f.rope_scaling_original_context,
            rope_freq_base: f.rope_freq_base,
            ..Default::default()
        })
    } else {
        crate::gguf_meta::read_meta(first)
    };
    match meta {
        Some(m) => (
            m.context_length.and_then(|c| u32::try_from(c).ok()).filter(|n| *n > 0),
            crate::context::RopeScaling { kind: m.rope_scaling_type, factor: m.rope_scaling_factor, original_context: m.rope_scaling_original_context },
        ),
        None => (None, crate::context::RopeScaling::default()),
    }
}

/// The flags an extension from `train` to `target` passes: `--rope-scaling yarn`, `--yarn-orig-ctx <the stated length>`
/// and `--rope-freq-scale <stated / target>` (the raw ggml knob, 1 / factor).
fn rope_args(train: u32, target: u32) -> Vec<String> {
    vec![
        "--rope-scaling".into(),
        "yarn".into(),
        "--yarn-orig-ctx".into(),
        train.to_string(),
        "--rope-freq-scale".into(),
        rope_freq_scale(train, target),
    ]
}

/// The rope flags llama.cpp takes for an extension; the person's own extra arguments naming any of them decide the
/// scaling, and Plinth then writes none of its own (issue #279).
fn names_rope_flags(args: &[String]) -> bool {
    const ROPE: [&str; 6] = ["--rope-scaling", "--rope-scale", "--rope-freq-scale", "--yarn-orig-ctx", "--yarn-ext-factor", "--yarn-attn-factor"];
    args.iter().any(|a| ROPE.iter().any(|f| a == f || a.strip_prefix(f).is_some_and(|rest| rest.starts_with('='))))
}

/// `--rope-freq-scale` for an extension from `train` to `target`: the raw ggml knob, 1 / factor.
fn rope_freq_scale(train: u32, target: u32) -> String {
    let v = f64::from(train) / f64::from(target);
    let s = format!("{v:.6}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

/// Why an explicit extension to `target` cannot be written, in one sentence; `None` when it can. `declared` is the
/// length the model states and `rope` the scaling its own metadata already applies.
fn yarn_refusal(declared: Option<u32>, rope: &crate::context::RopeScaling, target: u32) -> Option<String> {
    if rope.is_active() {
        return Some(format!(
            "This model already scales positions in its own metadata ({}), and Plinth does not stack a second scaling on top of it. Remove the extension, or use a model file without one",
            rope.kind.clone().unwrap_or_else(|| format!("factor {}", rope.factor.unwrap_or(1.0)))
        ));
    }
    match declared {
        None => Some(
            "This model states no context length, so Plinth cannot work out the factor an extension needs and does not guess one. Pass --rope-scaling yarn, --yarn-orig-ctx <the length it was trained for> and --rope-freq-scale <that length / your target> yourself in the extra arguments, or remove the extension".to_string(),
        ),
        Some(train) if target <= train => Some(format!(
            "The extension asks for {target} tokens, which is not longer than the {train} tokens this model states; an extension has to extend. Choose a longer target, or remove the extension"
        )),
        Some(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{GpuFacts, GpuVendor};

    fn hw(vram_free: u64) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts {
                name: "RTX".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 16303,
                vram_free_mib: Some(vram_free),
                compute_capability: Some((12, 0)),
                driver_version: Some("621.40".into()),
                uuid: None,
            }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        }
    }

    fn prepared(facts: GgufFacts, total: u64, backend: Backend, opts: LaunchOptions) -> Prepared {
        Prepared {
            engine: EngineId::LlamaCpp,
            model: ModelFiles { name: "m".into(), shards: vec![PathBuf::from(r"D:\m\m-00001-of-00002.gguf")], total_bytes: total, facts, companions: vec![] },
            options: opts,
            build: InstalledBuild {
                build: BuildRef { engine: EngineId::LlamaCpp, version: "b12971".into(), backend },
                root: PathBuf::from(r"D:\lib\engines\llama_cpp\b12971-cuda12"),
                bin_dir: PathBuf::from(r"D:\lib\engines\llama_cpp\b12971-cuda12"),
                server_exe: PathBuf::from(r"D:\lib\engines\llama_cpp\b12971-cuda12\llama-server.exe"),
                mode: InstallMode::Hardlinked,
                commit: None,
                components: Default::default(),
            },
            port: 18200,
            fingerprint: "f".into(),
            artifacts: Default::default(),
        }
    }

    fn moe_facts() -> GgufFacts {
        GgufFacts {
            architecture: Some("qwen4moe".into()),
            block_count: Some(40),
            context_length: Some(262_144),
            expert_count: Some(256),
            head_count: Some(16),
            head_count_kv: Some(2),
            key_length: Some(128),
            has_per_layer_token_embd: true,
            ple_bytes: 11_520 * MIB,
            expert_bytes: 21_000 * MIB,
            ..Default::default()
        }
    }

    #[test]
    fn a_bound_start_names_its_device_and_the_card_order_and_an_unbound_one_names_nothing() {
        use crate::devices::GpuBinding;
        let plan = |binding| {
            let mut p = crate::gpuplan::GpuPlan::cards(crate::hardware::Devices::Auto, crate::gpuplan::Supported::DeviceList { flag: "--device", form: crate::multigpu::ValueForm::Comma }, crate::hardware::GpuSet { indices: vec![1] }, vec![]);
            p.binding = binding;
            p
        };
        let (a, e) = device_args(&plan(GpuBinding::one("CUDA1")));
        assert_eq!(a, ["--device", "CUDA1"]);
        assert_eq!(e.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
        // two cards: one --device, the ids joined the way llama.cpp takes them
        let (a, _) = device_args(&plan(GpuBinding::Devices(vec!["CUDA0".into(), "CUDA1".into()])));
        assert_eq!(a, ["--device", "CUDA0,CUDA1"]);
        for none in [GpuBinding::Unneeded, GpuBinding::Unmappable("x".into())] {
            let (a, e) = device_args(&plan(none));
            assert!(a.is_empty() && e.is_empty(), "an unmapped build names no device: {a:?}");
        }
    }

    #[test]
    fn a_tight_estimate_cannot_write_a_cpu_override_but_explicit_layer_counts_survive() {
        let mut p = prepared(small_dense_facts(), 4000 * MIB, Backend::Cuda12, LaunchOptions::default());
        for layers in [None, Some(0), Some(32)] {
            p.options.gpu_layers = layers;
            let args = build_args(&p, PresetId::Balanced, &hw(100));
            let actual = args.windows(2).find(|a| a[0] == "-ngl").map(|a| a[1].clone());
            assert_eq!(actual, layers.map(|n| n.to_string()), "{args:?}");
        }
    }

    #[test]
    fn a_forced_processor_launch_keeps_the_draft_model_and_the_projector_off_the_card_of_a_gpu_build() {
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() };
        let opts = LaunchOptions { force_cpu: true, ..Default::default() };
        let mut p = prepared(f, 4_000 * MIB, Backend::Cuda12, opts);
        p.artifacts.insert("mmproj".into(), PathBuf::from(r"D:\m\mmproj.gguf"));
        p.artifacts.insert("draft".into(), PathBuf::from(r"D:\m\draft.gguf"));
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-ngl 0") && !s.contains("-ngl 99"), "{s}");
        assert!(s.contains("-ngld 0") && !s.contains("-ngld 99"), "{s}");
        assert!(s.contains("--no-mmproj-offload"), "{s}");
        // the same options without the flag go to the card as before
        p.options.force_cpu = false;
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-ngl 99") && s.contains("-ngld 99") && !s.contains("no-mmproj-offload"), "{s}");
        // a CPU build has nothing to switch off
        let mut c = prepared(GgufFacts::default(), 4_000 * MIB, Backend::Cpu, LaunchOptions { force_cpu: true, ..Default::default() });
        c.artifacts.insert("mmproj".into(), PathBuf::from(r"D:\m\mmproj.gguf"));
        assert!(!build_args(&c, PresetId::Balanced, &hw(13_700)).join(" ").contains("no-mmproj-offload"));
    }

    #[test]
    fn the_projector_can_stay_in_system_memory_on_its_own() {
        let llama = || GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() };
        let proj = || PathBuf::from(r"D:\m\mmproj.gguf");
        // the person's choice is about the projector only: every layer stays on the card (-ngl 99)
        let opts = LaunchOptions { tuning: Tuning { projector_on_cpu: Some(true), ..Default::default() }, ..Default::default() };
        let mut p = prepared(llama(), 4_000 * MIB, Backend::Cuda12, opts);
        p.artifacts.insert("mmproj".into(), proj());
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("--no-mmproj-offload") && s.contains("-ngl 99") && !s.contains("-ngl 0"), "{s}");
        // no choice: Plinth's own rule, as before (a launch for the card leaves the projector to the card)
        p.options.tuning.projector_on_cpu = None;
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(!s.contains("--no-mmproj-offload"), "{s}");
        // an explicit "no" is never overridden by the automatic rule, even on a launch that must stay on the processor
        p.options.force_cpu = true;
        p.options.tuning.projector_on_cpu = Some(false);
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-ngl 0") && !s.contains("--no-mmproj-offload"), "{s}");
        // the choose-nothing launch of auto-load's processor plan keeps the projector in RAM (the rule above), which the forced
        // test pins too; and a model with no projector adds no flag whatever the person chose
        let mut q = prepared(llama(), 4_000 * MIB, Backend::Cuda12, LaunchOptions { tuning: Tuning { projector_on_cpu: Some(true), ..Default::default() }, ..Default::default() });
        let s = build_args(&q, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(!s.contains("mmproj"), "{s}");
        q.options.tuning.projector_on_cpu = Some(false);
        assert!(!build_args(&q, PresetId::Balanced, &hw(13_700)).join(" ").contains("mmproj"));
        // and the field is recorded as set, so an engine with no such option says so instead of dropping it in silence
        assert_eq!(Tuning { projector_on_cpu: Some(true), ..Default::default() }.set_fields(), ["projector_on_cpu"]);
        assert!(Tuning { projector_on_cpu: Some(true), ..Default::default() }.ignored_warning(EngineId::Strata, false).is_some());
    }

    #[test]
    fn an_unread_free_video_memory_is_not_replaced_by_a_share_of_the_total() {
        let mut h = hw(13_700);
        h.gpus[0].vram_free_mib = None;
        let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        let r = resolve(&p, PresetId::Balanced, &h);
        assert!(matches!(r.offload, Offload::Explicit { gpu_layers: None, cpu_moe: CpuMoe::None }), "{:?}", r.offload);
        assert!(r.notes.iter().any(|n| n.contains("could not read how much video memory")));
    }

    #[test]
    fn big_moe_keeps_some_experts_on_cpu_and_ple_in_ram() {
        let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        let args = build_args(&p, PresetId::Balanced, &hw(13_700));
        let s = args.join(" ");
        assert!(s.contains("-c 4096"), "{s}");
        assert!(s.contains("-np 1"));
        assert!(s.contains("-ngl 99"));
        assert!(s.contains("--n-cpu-moe "), "{s}");
        assert!(s.contains("-ot per_layer_token_embd=CPU"));
        assert!(s.ends_with("--no-webui"));
    }

    #[test]
    fn restored_cpu_experts_keep_the_exact_llama_flags() {
        for (all, n, expected) in [(true, None, "--cpu-moe"), (false, Some(7), "--n-cpu-moe 7")] {
            let options = LaunchOptions { gpu_layers: Some(99), cpu_moe_all: all, n_cpu_moe: n, ..Default::default() };
            let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cuda12, options);
            let args = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
            assert!(args.contains("-ngl 99") && args.contains(expected), "{args}");
        }
    }

    #[test]
    fn low_vram_moves_more_experts_to_cpu_than_balanced() {
        let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        let n = |preset| match resolve(&p, preset, &hw(13_700)).offload {
            Offload::Explicit { cpu_moe: CpuMoe::FirstLayers(n), .. } => n,
            Offload::Explicit { cpu_moe: CpuMoe::All, .. } => 40,
            other => panic!("unexpected {other:?}"),
        };
        assert!(n(PresetId::LowVram) > n(PresetId::Balanced));
        assert_eq!(resolve(&p, PresetId::LowVram, &hw(13_700)).context, 2048);
    }

    #[test]
    fn long_context_raises_context_but_caps_at_training_length() {
        let mut f = moe_facts();
        f.context_length = Some(8192);
        let p = prepared(f, 36_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        assert_eq!(resolve(&p, PresetId::LongContext, &hw(13_700)).context, 8192);
        let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        assert_eq!(resolve(&p, PresetId::LongContext, &hw(13_700)).context, 32768);
    }

    #[test]
    fn small_model_goes_fully_on_gpu() {
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() };
        let p = prepared(f, 4_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-ngl 99") && !s.contains("moe") && !s.contains("-ot"), "{s}");
    }

    #[test]
    fn big_dense_model_gets_partial_layers() {
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(80), ..Default::default() };
        let p = prepared(f, 40_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        match resolve(&p, PresetId::Balanced, &hw(13_700)).offload {
            Offload::Explicit { gpu_layers: Some(n), cpu_moe: CpuMoe::None } => assert!((10..70).contains(&n), "{n}"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn explicit_options_win_and_cpu_build_stays_on_cpu() {
        let opts = LaunchOptions { gpu_layers: Some(16), context: Some(1536), ..Default::default() };
        let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cuda12, opts);
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-c 1536") && s.contains("-ngl 16") && !s.contains("moe"), "{s}");
        let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cpu, LaunchOptions::default());
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-ngl 0") && !s.contains("-ot"), "{s}");
    }

    fn small_dense_facts() -> GgufFacts {
        GgufFacts { architecture: Some("qwen3".into()), block_count: Some(28), context_length: Some(40_960), head_count: Some(16), head_count_kv: Some(8), key_length: Some(128), ..Default::default() }
    }

    fn hw_ram(vram_free: u64, ram_free_gib: u64) -> HardwareFacts {
        HardwareFacts { ram_free_bytes: Some(ram_free_gib << 30), ..hw(vram_free) }
    }

    /// Qwen3.5-9B Q4_K_M as the catalog snapshot records it: 32 blocks, full attention every 4 (8 of 32 layers keep
    /// a KV cache; the others are linear attention with a fixed state), 4 KV heads of 256, 5680522464 bytes.
    fn qwen35_facts() -> GgufFacts {
        GgufFacts {
            architecture: Some("qwen35".into()),
            block_count: Some(32),
            full_attention_interval: Some(4),
            nextn_predict_layers: Some(0),
            context_length: Some(262_144),
            embedding_length: Some(4096),
            head_count: Some(16),
            head_count_kv: Some(4),
            key_length: Some(256),
            ..Default::default()
        }
    }

    fn hw_8_gib() -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts {
                name: "8 GB card".into(),
                vendor: GpuVendor::Nvidia,
                vram_total_mib: 8192,
                vram_free_mib: Some(7500),
                compute_capability: Some((8, 6)),
                driver_version: Some("580.0".into()),
                uuid: None,
            }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: Some(20 << 30),
        }
    }

    fn qwen35_args(opts: LaunchOptions) -> Vec<String> {
        build_args(&prepared(qwen35_facts(), 5_680_522_464, Backend::Cuda12, opts), PresetId::Balanced, &hw_8_gib())
    }

    fn ngl_of(args: &[String]) -> Option<String> {
        args.windows(2).find(|w| w[0] == "-ngl").map(|w| w[1].clone())
    }

    #[test]
    fn a_hybrid_model_counts_only_its_full_attention_layers_in_the_kv_estimate() {
        let f = qwen35_facts();
        // 8 full-attention layers x 4 KV heads x (256 K + 256 V) x 2 bytes = 32 KiB per token
        assert_eq!(kv_bytes_per_token(&f, 2.0), 32.0 * 1024.0);
        // an MTP block at the end is not a run layer; 30 run layers still hold 7 full-attention layers (positions 3..27)
        let mut mtp = qwen35_facts();
        mtp.block_count = Some(32);
        mtp.nextn_predict_layers = Some(2);
        assert_eq!(kv_bytes_per_token(&mtp, 2.0), 7.0 * 4.0 * 512.0 * 2.0);
        // the Qwen4 shape: 41 blocks with one next-token block and full attention every 4 -> 10 cached layers
        let mut q4 = qwen35_facts();
        q4.block_count = Some(41);
        q4.nextn_predict_layers = Some(1);
        q4.head_count_kv = Some(2);
        assert_eq!(kv_bytes_per_token(&q4, 2.0), 10.0 * 2.0 * 512.0 * 2.0);
        // a dense model has no interval and keeps every layer
        assert_eq!(kv_bytes_per_token(&small_dense_facts(), 2.0), 28.0 * 8.0 * 128.0 * 4.0);
        // the local header reader passes the hybrid keys through to the same answer
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("q35.gguf");
        let bytes = crate::gguf::testutil::Builder::new()
            .str("general.architecture", "qwen35")
            .u32("qwen35.block_count", 32)
            .u32("qwen35.full_attention_interval", 4)
            .u32("qwen35.nextn_predict_layers", 0)
            .u32("qwen35.context_length", 262_144)
            .u32("qwen35.embedding_length", 4096)
            .u32("qwen35.attention.head_count", 16)
            .u32("qwen35.attention.head_count_kv", 4)
            .u32("qwen35.attention.key_length", 256)
            .tensor("blk.0.attn_q.weight")
            .build();
        std::fs::write(&path, bytes).unwrap();
        let read = crate::gguf::read_facts(&path).unwrap();
        assert_eq!((read.block_count, read.full_attention_interval, read.nextn_predict_layers, read.head_count_kv), (Some(32), Some(4), Some(0), Some(4)));
        assert_eq!(kv_bytes_per_token(&read, 2.0), 32.0 * 1024.0);
    }

    fn hybrid_header(arch: &str, block: u32, interval: Option<u32>, nextn: Option<u32>, kv_heads: u32, key_len: u32, head_count: u32, embedding: u32) -> Vec<u8> {
        let mut b = plinth_hub::gguf::builder::GgufBuilder::new()
            .kv("general.architecture", plinth_hub::gguf::builder::V::Str(arch.into()))
            .kv(&format!("{arch}.block_count"), plinth_hub::gguf::builder::V::U32(block))
            .kv(&format!("{arch}.embedding_length"), plinth_hub::gguf::builder::V::U32(embedding))
            .kv(&format!("{arch}.attention.head_count"), plinth_hub::gguf::builder::V::U32(head_count))
            .kv(&format!("{arch}.attention.head_count_kv"), plinth_hub::gguf::builder::V::U32(kv_heads))
            .kv(&format!("{arch}.attention.key_length"), plinth_hub::gguf::builder::V::U32(key_len))
            .kv(&format!("{arch}.context_length"), plinth_hub::gguf::builder::V::U32(262_144));
        if let Some(iv) = interval {
            b = b.kv(&format!("{arch}.full_attention_interval"), plinth_hub::gguf::builder::V::U32(iv));
        }
        if let Some(n) = nextn {
            b = b.kv(&format!("{arch}.nextn_predict_layers"), plinth_hub::gguf::builder::V::U32(n));
        }
        b.build(64)
    }

    fn facts_of_header(bytes: &[u8], name: &str) -> GgufFacts {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        crate::gguf::read_facts(&path).unwrap()
    }

    fn hub_kv_bytes_per_token(bytes: &[u8], arch: &str) -> f64 {
        let plinth_hub::gguf::ParseOutcome::Done(header) = plinth_hub::gguf::parse_header(bytes, Some(bytes.len() as u64)).unwrap() else {
            panic!("synthetic header should parse whole");
        };
        let traits = plinth_hub::compat::LlamaCppBuild::pinned().traits(arch);
        let shape = plinth_hub::estimate::ModelShape::from_gguf(&header, &traits).unwrap();
        shape.kv.iter().map(|l| l.elems).sum::<u64>() as f64 * 2.0
    }

    #[test]
    fn the_placement_estimate_matches_the_hub_shape_for_dense_and_hybrid_headers() {
        // Real architecture metadata shapes: a dense model keeps every layer; Qwen3.5/Qwen4 hybrids keep full attention every
        // 4th layer, and Qwen4's next-token block is not a run layer.
        let cases: [(&str, u32, Option<u32>, Option<u32>, u32, u32, u32, u32, f64); 5] = [
            ("qwen35", 32, Some(4), Some(0), 4, 256, 16, 4096, 32_768.0),
            ("qwen35moe", 40, Some(4), Some(0), 2, 256, 16, 2048, 20_480.0),
            ("qwen4exp", 41, Some(4), Some(1), 2, 256, 16, 2048, 20_480.0),
            ("qwen3next", 8, Some(4), None, 2, 256, 16, 2048, 4_096.0),
            ("llama", 28, None, None, 8, 128, 16, 4096, 114_688.0),
        ];
        for (arch, block, interval, nextn, kv_heads, key_len, head_count, embedding, want) in cases {
            let bytes = hybrid_header(arch, block, interval, nextn, kv_heads, key_len, head_count, embedding);
            let facts = facts_of_header(&bytes, &format!("{arch}.gguf"));
            assert_eq!(facts.full_attention_interval, interval.map(u64::from), "{arch}");
            assert_eq!(facts.nextn_predict_layers, nextn.map(u64::from), "{arch}");
            assert_eq!(kv_bytes_per_token(&facts, 2.0), want, "{arch} placement estimate");
            assert_eq!(kv_bytes_per_token(&facts, 2.0), hub_kv_bytes_per_token(&bytes, arch), "{arch} differs from ModelShape");
        }
    }

    #[test]
    fn kv_layer_counting_handles_missing_or_odd_hybrid_metadata_without_refusing() {
        let facts = |block: u64, interval: Option<u64>, nextn: Option<u64>| GgufFacts {
            architecture: Some("qwen35".into()),
            block_count: Some(block),
            full_attention_interval: interval,
            nextn_predict_layers: nextn,
            embedding_length: Some(4096),
            head_count: Some(16),
            head_count_kv: Some(4),
            key_length: Some(256),
            context_length: Some(262_144),
            ..Default::default()
        };
        let per_full = 4.0 * 4.0 * 256.0; // (f16 K + f16 V) x 4 KV heads x 256
        // missing / zero / one interval: every layer counted, the same safe upper bound as a dense model
        for interval in [None, Some(0), Some(1)] {
            assert_eq!(kv_bytes_per_token(&facts(32, interval, Some(0)), 2.0), 32.0 * per_full, "{interval:?}");
        }
        // non-divisible layer counts and nextn boundaries use floor(run_layers / interval), like ModelShape::from_gguf
        assert_eq!(kv_bytes_per_token(&facts(31, Some(4), Some(0)), 2.0), 7.0 * per_full);
        assert_eq!(kv_bytes_per_token(&facts(33, Some(4), Some(1)), 2.0), 8.0 * per_full);
        assert_eq!(kv_bytes_per_token(&facts(33, Some(4), Some(2)), 2.0), 7.0 * per_full);
        assert_eq!(kv_bytes_per_token(&facts(32, Some(4), Some(32)), 2.0), 0.0);
        assert_eq!(kv_bytes_per_token(&facts(32, Some(4), Some(40)), 2.0), 0.0);
        assert_eq!(kv_bytes_per_token(&facts(32, Some(1000), Some(0)), 2.0), 0.0);
        // odd metadata is never turned into a refusal or a forced CPU launch: a launch still has an argument line, and where
        // the estimate is tight llama.cpp decides the placement (no -ngl 0).
        for (interval, nextn) in [(None, Some(0)), (Some(0), Some(0)), (Some(1), Some(0)), (Some(1000), Some(0)), (Some(4), Some(40))] {
            let args = build_args(
                &prepared(facts(32, interval, nextn), 5_680_522_464, Backend::Cuda12, LaunchOptions { context: Some(65_536), ..Default::default() }),
                PresetId::Balanced,
                &hw_8_gib(),
            );
            assert!(args.windows(2).any(|w| w == ["-c", "65536"]), "{interval:?} {nextn:?}: {args:?}");
            assert!(!args.windows(2).any(|w| w == ["-ngl", "0"]), "{interval:?} {nextn:?} became CPU: {args:?}");
        }
    }

    #[test]
    fn qwen35_on_an_8_gib_card_stays_on_the_gpu_and_explicit_choices_win() {
        // f16 at 16K and 32K: all layers fit once the 24 linear layers do not add a KV cache
        for ctx in [16_384u32, 32_768] {
            let a = qwen35_args(LaunchOptions { context: Some(ctx), ..Default::default() });
            assert_eq!(ngl_of(&a).as_deref(), Some("99"), "{ctx} tokens: {a:?}");
        }
        // f16 at 64K: still on the card (27 of 32 layers), not a silent fall back to the engine's placement
        let a = qwen35_args(LaunchOptions { context: Some(65_536), ..Default::default() });
        assert_eq!(ngl_of(&a).as_deref(), Some("27"), "{a:?}");
        // the smaller caches at 64K fit more; q4_0 fits the whole model
        let q8 = qwen35_args(LaunchOptions { context: Some(65_536), tuning: Tuning { cache_type: Some(CacheType::Q8_0), ..Default::default() }, ..Default::default() });
        assert_eq!(ngl_of(&q8).as_deref(), Some("32"), "{q8:?}");
        let q4 = qwen35_args(LaunchOptions { context: Some(65_536), tuning: Tuning { cache_type: Some(CacheType::Q4_0), ..Default::default() }, ..Default::default() });
        assert_eq!(ngl_of(&q4).as_deref(), Some("99"), "{q4:?}");
        // Balanced with no context chosen now reaches 32K on the card (it stopped at 8K on the inflated estimate)
        let auto = qwen35_args(LaunchOptions::default());
        assert!(auto.windows(2).any(|w| w == ["-c", "32768"]), "{auto:?}");
        assert_eq!(ngl_of(&auto).as_deref(), Some("99"), "{auto:?}");
        // an explicit layer count is used as written at 64K
        let explicit = qwen35_args(LaunchOptions { context: Some(65_536), gpu_layers: Some(20), ..Default::default() });
        assert_eq!(ngl_of(&explicit).as_deref(), Some("20"), "{explicit:?}");
        // extra arguments win: one answer per option, the person's values on the line, and the context they name is sized
        let extra = qwen35_args(LaunchOptions {
            extra_args: ["-c", "65536", "-ngl", "99", "-ctk", "q8_0", "-ctv", "q8_0"].into_iter().map(String::from).collect(),
            ..Default::default()
        });
        for (flag, want) in [("-c", "65536"), ("-ngl", "99"), ("-ctk", "q8_0"), ("-ctv", "q8_0")] {
            assert_eq!(extra.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect::<Vec<_>>(), [want], "{flag}: {extra:?}");
        }
        // -c alone in the extra arguments is used for the placement too (f16 64K -> 27 layers, not 64 as if empty)
        let c_only = qwen35_args(LaunchOptions { extra_args: vec!["-c".into(), "65536".into()], ..Default::default() });
        assert_eq!(c_only.windows(2).filter(|w| w[0] == "-c").count(), 1, "{c_only:?}");
        assert_eq!(ngl_of(&c_only).as_deref(), Some("27"), "{c_only:?}");
    }

    #[test]
    fn qwen35_launch_and_preview_argv_match_the_placement_and_keep_personal_flags_once() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("lib"));
        let build = builds::test_build(&lib, "b12971", Backend::Cuda12, &[]);
        let help = crate::multigpu::parse_help("-dev,  --device <dev1,dev2,..>  comma-separated list of devices\n");
        assert_eq!(help.device, Some(crate::multigpu::ValueForm::Comma));
        crate::multigpu::remember_help(&build.server_exe, help);
        crate::devices::remember_devices(&build.server_exe, vec![crate::devices::BackendDevice { id: "CUDA0".into(), name: "8 GB card".into() }]);
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(lib.root()).unwrap());
        let adapter = LlamaCppAdapter::new(lib, dl);
        let preset = adapter.presets().into_iter().find(|p| p.id == PresetId::Balanced).unwrap();
        let path = dir.path().join("Qwen3.5-9B-Q4_K_M.gguf");
        std::fs::write(&path, b"GGUF-synthetic").unwrap();
        let model = ModelFiles { name: "Qwen3.5-9B".into(), shards: vec![path], total_bytes: 5_680_522_464, facts: qwen35_facts(), companions: vec![] };
        let hw = hw_8_gib();
        let launch = |opts: LaunchOptions| {
            let plan = adapter.plan(&model, &opts).unwrap();
            let prepared = adapter.prepare(&plan, &crate::adapter::NoProgress).unwrap();
            let preview = adapter.launch_spec_preview(&prepared, &preset, &hw);
            let real = adapter.launch_spec(&prepared, &preset, &hw);
            assert_eq!(preview.spec.args, real.args, "preview and launch argv differ");
            assert_eq!(preview.spec.env, real.env, "preview and launch env differ");
            assert!(preview.probes.is_empty(), "cached help/devices need no probe: {:?}", preview.probes);
            (real, preview)
        };
        let known_plan = |preview: &LaunchPreview| {
            assert_eq!(preview.plan.effective, crate::hardware::GpuSet { indices: vec![0] }, "plan: {:?}", preview.plan);
            assert_eq!(preview.plan.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 8192, free_mib: Some(7500) });
        };
        let pairs = |args: &[String], flag: &str, want: &str| args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect::<Vec<_>>() == [want];
        // 32K f16: the full hybrid placement reaches the real argv with the bound device.
        let (real, preview) = launch(LaunchOptions { context: Some(32_768), ..Default::default() });
        known_plan(&preview);
        assert!(pairs(&real.args, "-c", "32768"), "{:?}", real.args);
        assert!(pairs(&real.args, "-ngl", "99"), "{:?}", real.args);
        assert!(pairs(&real.args, "--device", "CUDA0"), "{:?}", real.args);
        assert_eq!(real.env.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
        // 64K q8_0: one value per flag, and the user's own -c/-ngl/-ctk/-ctv passed last and never duplicated.
        let (real, preview) = launch(LaunchOptions { context: Some(65_536), tuning: Tuning { cache_type: Some(CacheType::Q8_0), ..Default::default() }, ..Default::default() });
        known_plan(&preview);
        assert!(pairs(&real.args, "-c", "65536") && pairs(&real.args, "-ngl", "32"), "{:?}", real.args);
        assert!(pairs(&real.args, "--cache-type-k", "q8_0") && pairs(&real.args, "--cache-type-v", "q8_0"), "{:?}", real.args);
        let (real, preview) = launch(LaunchOptions { extra_args: ["-c", "65536", "-ngl", "99", "-ctk", "q8_0", "-ctv", "q8_0"].into_iter().map(String::from).collect(), ..Default::default() });
        known_plan(&preview);
        for (flag, want) in [("-c", "65536"), ("-ngl", "99"), ("-ctk", "q8_0"), ("-ctv", "q8_0")] {
            assert!(pairs(&real.args, flag, want), "{flag}: {:?}", real.args);
            assert_eq!(real.args.iter().filter(|a| a.as_str() == flag).count(), 1, "{flag} duplicated: {:?}", real.args);
        }
        // A device named in the person's own extra arguments: Plinth leaves that flag and placement to the engine, and
        // the Effective GPU figure becomes unknown instead of a sum of requested cards.
        let (real, preview) = launch(LaunchOptions { extra_args: vec!["-dev".into(), "CUDA0".into()], ..Default::default() });
        assert!(!real.args.windows(2).any(|w| w[0] == "--device"), "{:?}", real.args);
        assert!(pairs(&real.args, "-dev", "CUDA0") && !real.args.iter().any(|a| a == "-ngl"), "{:?}", real.args);
        assert!(pairs(&real.args, "-c", "4096"), "{:?}", real.args);
        assert!(preview.plan.unknown.is_some() && !preview.plan.memory(&hw).known(), "{:?}", preview.plan);
    }

    fn hybrid_launch(fa: Option<bool>, context: Option<u32>) -> LaunchOptions {
        LaunchOptions { context, tuning: Tuning { flash_attn: fa, ..Default::default() }, ..Default::default() }
    }

    fn qwen35_9b_file(path: &std::path::Path) -> ModelFiles {
        let mut b = plinth_hub::gguf::builder::GgufBuilder::new()
            .kv("general.architecture", plinth_hub::gguf::builder::V::Str("qwen35".into()))
            .kv("qwen35.block_count", plinth_hub::gguf::builder::V::U32(32))
            .kv("qwen35.full_attention_interval", plinth_hub::gguf::builder::V::U32(4))
            .kv("qwen35.nextn_predict_layers", plinth_hub::gguf::builder::V::U32(0))
            .kv("qwen35.embedding_length", plinth_hub::gguf::builder::V::U32(4096))
            .kv("qwen35.attention.head_count", plinth_hub::gguf::builder::V::U32(16))
            .kv("qwen35.attention.head_count_kv", plinth_hub::gguf::builder::V::U32(4))
            .kv("qwen35.attention.key_length", plinth_hub::gguf::builder::V::U32(256))
            .kv("qwen35.feed_forward_length", plinth_hub::gguf::builder::V::U32(12288))
            .kv("qwen35.context_length", plinth_hub::gguf::builder::V::U32(262_144))
            .tensor("token_embd.weight", &[4096, 32000], 1);
        for i in 0..32 {
            b = b.tensor(&format!("blk.{i}.attn_q.weight"), &[4096, 20680], 1);
        }
        std::fs::write(path, b.build(1024)).unwrap();
        let mut m = ModelFiles::from_gguf(path).unwrap();
        m.total_bytes = 5_683_281_920;
        m
    }

    /// Devin's finding on PR #320, end to end on the real preview/launch arguments and the fit report: with Flash Attention
    /// off, the auto context is the shorter 16K that fits with full GPU placement, the preview's argv is the one an explicit
    /// 16K launch writes under the same card reading, KV, ubatch and preset, and the fit accepts it. FA on/unset keep 32K.
    #[test]
    fn qwen35_preview_argv_and_fit_agree_with_flash_attention_off_on_and_unset() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("lib"));
        let build = builds::test_build(&lib, "b12971", Backend::Cuda12, &[]);
        let help = crate::multigpu::parse_help("-dev,  --device <dev1,dev2,..>  comma-separated list of devices\n");
        assert_eq!(help.device, Some(crate::multigpu::ValueForm::Comma));
        crate::multigpu::remember_help(&build.server_exe, help);
        crate::devices::remember_devices(&build.server_exe, vec![crate::devices::BackendDevice { id: "CUDA0".into(), name: "8 GB card".into() }]);
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(lib.root()).unwrap());
        let adapter = LlamaCppAdapter::new(lib, dl);
        let preset = adapter.presets().into_iter().find(|p| p.id == PresetId::Balanced).unwrap();
        let model = qwen35_9b_file(&dir.path().join("Qwen3.5-9B-Q4_K_M.gguf"));
        let hw = hw_8_gib();
        let launch = |opts: LaunchOptions| {
            let plan = adapter.plan(&model, &opts).unwrap();
            let prepared = adapter.prepare(&plan, &crate::adapter::NoProgress).unwrap();
            let preview = adapter.launch_spec_preview(&prepared, &preset, &hw);
            let real = adapter.launch_spec(&prepared, &preset, &hw);
            assert_eq!(preview.spec.args, real.args, "preview and launch argv differ");
            assert_eq!(preview.spec.env, real.env, "preview and launch env differ");
            assert!(preview.probes.is_empty(), "cached help/devices need no probe: {:?}", preview.probes);
            real
        };
        let pairs = |args: &[String], flag: &str, want: &str| args.windows(2).filter(|w| w[0] == flag).map(|w| w[1].as_str()).collect::<Vec<_>>() == [want];
        let fit = |opts: &LaunchOptions| crate::fit::estimate(EngineId::LlamaCpp, &model, opts, PresetId::Balanced, Backend::Cuda12, &hw);
        for fa in [Some(false), Some(true), None] {
            let auto_opts = LaunchOptions { tuning: Tuning { flash_attn: fa, ..Default::default() }, ..Default::default() };
            let fit_auto = fit(&auto_opts);
            assert!(fit_auto.fits && fit_auto.code.is_none(), "{fa:?}: {fit_auto:?}");
            let auto_ctx = fit_auto.context.unwrap();
            let auto_spec = launch(auto_opts);
            assert!(pairs(&auto_spec.args, "-c", &auto_ctx.to_string()), "{fa:?}: {:?}", auto_spec.args);
            assert!(pairs(&auto_spec.args, "-ub", "256"), "{fa:?}: the comparison holds the same micro-batch: {:?}", auto_spec.args);
            // Same available VRAM, placement, KV, ubatch, effective FA and preset as the explicit context at the recommended size.
            let explicit_opts = hybrid_launch(fa, Some(auto_ctx));
            let explicit_spec = launch(explicit_opts.clone());
            let without_port = |args: &[String]| {
                let mut out = Vec::new();
                let mut i = 0;
                while i < args.len() {
                    if args[i] == "--port" {
                        i += 2;
                        continue;
                    }
                    out.push(args[i].clone());
                    i += 1;
                }
                out
            };
            assert_eq!(without_port(&auto_spec.args), without_port(&explicit_spec.args), "{fa:?}: auto {auto_ctx} vs explicit");
            assert_eq!(auto_spec.env, explicit_spec.env);
            let fit_explicit = fit(&explicit_opts);
            assert_eq!(fit_explicit.need_vram_bytes, fit_auto.need_vram_bytes, "{fa:?}");
            // An explicit 32K stays 32K in the argv; the fit report accepts the placement that argv writes.
            let long_opts = hybrid_launch(fa, Some(32_768));
            let long_spec = launch(long_opts.clone());
            assert!(pairs(&long_spec.args, "-c", "32768"), "{fa:?}: {:?}", long_spec.args);
            let fit_long = fit(&long_opts);
            assert_eq!(fit_long.context, Some(32_768));
            assert!(fit_long.fits && fit_long.code.is_none(), "{fa:?}: {fit_long:?}");
            if fa == Some(false) {
                assert_eq!(auto_ctx, 16_384, "FA off must not recommend the 32K the fit rejects");
                assert!(pairs(&auto_spec.args, "-ngl", "99") && pairs(&auto_spec.args, "-fa", "off"), "{:?}", auto_spec.args);
                assert!(pairs(&long_spec.args, "-ngl", "31"), "{:?}", long_spec.args);
                assert_eq!(fit_long.offload.as_deref(), Some("31/32 layers on the GPU"), "{fit_long:?}");
                // Manual layers and extra arguments still win with FA off, and are written once.
                let manual = LaunchOptions { context: Some(32_768), gpu_layers: Some(20), tuning: Tuning { flash_attn: Some(false), ..Default::default() }, ..Default::default() };
                let manual_spec = launch(manual.clone());
                assert!(pairs(&manual_spec.args, "-c", "32768") && pairs(&manual_spec.args, "-ngl", "20"), "{:?}", manual_spec.args);
                assert_eq!(fit(&manual).offload.as_deref(), Some("20/32 layers on the GPU"));
                let extra = LaunchOptions { extra_args: ["-fa", "off", "-c", "65536", "-ngl", "20", "-ctk", "q8_0", "-ctv", "q8_0"].map(String::from).to_vec(), ..Default::default() };
                let extra_spec = launch(extra.clone());
                assert!(pairs(&extra_spec.args, "-c", "65536") && pairs(&extra_spec.args, "-ngl", "20") && pairs(&extra_spec.args, "-fa", "off"), "{:?}", extra_spec.args);
                for flag in ["-c", "-ngl", "-fa", "-ctk", "-ctv"] {
                    assert_eq!(extra_spec.args.iter().filter(|a| a.as_str() == flag).count(), 1, "{flag} duplicated: {:?}", extra_spec.args);
                }
                assert_eq!(fit(&extra).context, Some(65_536));
            } else {
                assert_eq!(auto_ctx, 32_768, "{fa:?}");
                assert!(pairs(&auto_spec.args, "-ngl", "99"), "{:?}", auto_spec.args);
                assert!(pairs(&long_spec.args, "-ngl", "99"), "{:?}", long_spec.args);
                if fa == Some(true) {
                    assert!(pairs(&auto_spec.args, "-fa", "on"), "{:?}", auto_spec.args);
                } else {
                    assert!(!auto_spec.args.iter().any(|a| a == "-fa"), "{:?}", auto_spec.args);
                }
            }
        }
    }

    #[test]
    fn the_balanced_context_is_the_most_that_fits_up_to_the_training_length() {
        // a 0.6B-class model on a roomy PC: the whole training length (the old default was 4096)
        let p = prepared(small_dense_facts(), 700 * MIB, Backend::Cuda12, LaunchOptions::default());
        let r = resolve(&p, PresetId::Balanced, &hw_ram(13_700, 20));
        assert_eq!(r.context, 40_960);
        assert!(r.notes.iter().any(|n| n.contains("the most that fits") && n.contains("40960")), "{:?}", r.notes);
        // the conversation memory may take a quarter of the free RAM: 8 GiB free is 2048 MiB, which holds 16384 tokens at f16 ...
        assert_eq!(resolve(&p, PresetId::Balanced, &hw_ram(13_700, 8)).context, 16_384);
        // ... and 32768 tokens once the memory is kept as q8_0 (the cache type is part of the arithmetic)
        let q8 = prepared(small_dense_facts(), 700 * MIB, Backend::Cuda12, LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q8_0), ..Default::default() }, ..Default::default() });
        assert_eq!(resolve(&q8, PresetId::Balanced, &hw_ram(13_700, 8)).context, 32_768);
        // not enough video memory beside the weights: the rungs stop where the card is full
        let mid = resolve(&p, PresetId::Balanced, &hw_ram(2_300, 20)).context;
        assert!((4096..40_960).contains(&mid), "{mid}");
        // a context the user chose wins as it is (the stated length is said, not enforced)
        let own = prepared(small_dense_facts(), 700 * MIB, Backend::Cuda12, LaunchOptions { context: Some(100_000), ..Default::default() });
        let r = resolve(&own, PresetId::Balanced, &hw_ram(13_700, 20));
        assert_eq!(r.context, 100_000);
        assert!(r.notes.iter().any(|n| n.contains("100000") && n.contains("40960")), "{:?}", r.notes);
        let own = prepared(small_dense_facts(), 700 * MIB, Backend::Cuda12, LaunchOptions { context: Some(6_000), ..Default::default() });
        assert_eq!(resolve(&own, PresetId::Balanced, &hw_ram(13_700, 20)).context, 6_000);
        // the opt-in presets keep their own numbers
        assert_eq!(resolve(&p, PresetId::LongContext, &hw_ram(13_700, 20)).context, 32_768);
        assert_eq!(resolve(&p, PresetId::LowVram, &hw_ram(13_700, 20)).context, 2_048);
    }

    #[test]
    fn an_explicit_context_is_not_silently_cut_to_the_stated_length() {
        // Issue #279 review: a number the person (or another tool's launch file) set is the launch's number. The stated
        // length is a fact about the file, not a licence to rewrite the request; no scaling is added either.
        let t = tempfile::tempdir().unwrap();
        let m32 = t.path().join("m32.gguf");
        write_meta_gguf(&m32, "llama", Some(32_768), None);
        let facts32 = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), context_length: Some(32_768), ..Default::default() };
        let mut p = prepared(facts32, 4_000 * MIB, Backend::Cuda12, LaunchOptions { context: Some(65_536), ..Default::default() });
        p.model.shards = vec![m32.clone()];
        let r = resolve(&p, PresetId::Balanced, &hw(13_700));
        assert_eq!(r.context, 65_536, "an explicit context is not reduced: {:?}", r.notes);
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-c 65536"), "{s}");
        assert!(!s.contains("--rope-scaling"), "no extension is added on its own: {s}");
        assert!(r.notes.iter().any(|n| n.contains("65536") && n.contains("32768") && n.contains("no rope scaling")), "the stated length is said, not silently crossed: {:?}", r.notes);
        // A preset nobody chose keeps being capped at the stated length (a 2048-token file cannot hold Long context's 32768).
        let mut q = prepared(GgufFacts { architecture: Some("llama".into()), block_count: Some(32), context_length: Some(2_048), ..Default::default() }, 4_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        q.model.shards = vec![m32];
        assert_eq!(resolve(&q, PresetId::LongContext, &hw(13_700)).context, 2_048);
        // The matrix the review asked for: a 1048576-token header runs 256K/512K/1M exactly and writes no scaling; an
        // explicit YaRN target past it is written once, from that same stated length.
        let m1m = t.path().join("m1m.gguf");
        write_meta_gguf(&m1m, "llama", Some(1_048_576), None);
        let facts1m = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), context_length: Some(1_048_576), ..Default::default() };
        for ctx in [262_144u32, 524_288, 1_048_576] {
            let mut p = prepared(facts1m.clone(), 4_000 * MIB, Backend::Cuda12, LaunchOptions { context: Some(ctx), ..Default::default() });
            p.model.shards = vec![m1m.clone()];
            let r = resolve(&p, PresetId::Balanced, &hw(13_700));
            assert_eq!(r.context, ctx, "{ctx}");
            let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
            assert!(s.contains(&format!("-c {ctx}")) && !s.contains("--rope-scaling") && !s.contains("--yarn-orig-ctx"), "within the stated length nothing is scaled: {s}");
        }
        let mut p = prepared(facts1m, 4_000 * MIB, Backend::Cuda12, LaunchOptions { tuning: crate::types::Tuning { yarn_target: Some(2_097_152), ..Default::default() }, ..Default::default() });
        p.model.shards = vec![m1m];
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-c 2097152"), "{s}");
        assert_eq!(s.matches("--rope-scaling").count(), 1, "one scaling, not two: {s}");
        assert!(s.contains("--yarn-orig-ctx 1048576") && s.contains("--rope-freq-scale 0.5"), "{s}");
        // A file that states no length is not given one as a ceiling either.
        let mut u = prepared(GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() }, 4_000 * MIB, Backend::Cuda12, LaunchOptions { context: Some(1_048_576), ..Default::default() });
        u.model.shards = vec![m32_unknown(t.path())];
        assert_eq!(resolve(&u, PresetId::Balanced, &hw(13_700)).context, 1_048_576);
    }

    fn m32_unknown(dir: &std::path::Path) -> std::path::PathBuf {
        let p = dir.join("unknown.gguf");
        write_meta_gguf(&p, "llama", None, None);
        p
    }

    #[test]
    fn the_balanced_context_stays_at_the_floor_when_nothing_says_more_would_fit() {
        // no training length in the file
        let mut f = small_dense_facts();
        f.context_length = None;
        let p = prepared(f, 700 * MIB, Backend::Cuda12, LaunchOptions::default());
        assert_eq!(resolve(&p, PresetId::Balanced, &hw_ram(13_700, 20)).context, 4096);
        // a model of 80 layers that is already split between the card and the processor: a longer context would push layers off the card
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(80), context_length: Some(131_072), ..Default::default() };
        let p = prepared(f, 40_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        assert_eq!(resolve(&p, PresetId::Balanced, &hw_ram(13_700, 64)).context, 4096);
        // no reading of the free video memory
        let mut h = hw_ram(13_700, 20);
        h.gpus[0].vram_free_mib = None;
        let p = prepared(small_dense_facts(), 700 * MIB, Backend::Cuda12, LaunchOptions::default());
        assert_eq!(resolve(&p, PresetId::Balanced, &h).context, 4096);
        // a model whose training length is below the floor is capped there
        let mut f = small_dense_facts();
        f.context_length = Some(2048);
        assert_eq!(resolve(&prepared(f, 700 * MIB, Backend::Cuda12, LaunchOptions::default()), PresetId::Balanced, &hw_ram(13_700, 20)).context, 2048);
    }

    #[test]
    fn a_processor_only_start_gets_the_longer_context_too_when_the_ram_holds_the_conversation_memory() {
        let p = prepared(small_dense_facts(), 700 * MIB, Backend::Cpu, LaunchOptions::default());
        assert_eq!(resolve(&p, PresetId::Balanced, &hw_ram(13_700, 20)).context, 40_960);
        assert_eq!(resolve(&p, PresetId::Balanced, &hw_ram(13_700, 4)).context, 8_192);
    }

    #[test]
    fn the_compute_reserve_is_512_mib_so_a_model_that_needs_the_other_512_stays_whole_on_the_card() {
        // reserve = 512 (compute) + 512 (KV at 4096 for 32 layers x 8 heads x 128) + 512 (margin) = 1536; the old flat 1024 made it 2048
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() };
        let p = prepared(f, 3_600 * MIB, Backend::Cuda12, LaunchOptions { context: Some(4096), ..Default::default() });
        let s = build_args(&p, PresetId::Balanced, &hw(5_200)).join(" ");
        assert!(s.contains("-ngl 99"), "{s}");
        let s = build_args(&p, PresetId::Balanced, &hw(5_000)).join(" ");
        assert!(!s.contains("-ngl 99"), "just under the line it is split: {s}");
    }

    #[test]
    fn the_tuning_controls_reach_the_command_line_and_an_empty_one_adds_nothing() {
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() };
        let plain = prepared(f.clone(), 4_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        let s = build_args(&plain, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-np 1 -b 512 -ub 256"), "{s}");
        for absent in [" -t ", " -fa ", "--cache-type"] {
            assert!(!s.contains(absent), "{absent} must not be there by default: {s}");
        }
        let tuned = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q8_0), flash_attn: Some(true), batch: Some(1024), threads: Some(6), parallel: Some(2), ..Default::default() }, ..Default::default() };
        let p = prepared(f.clone(), 4_000 * MIB, Backend::Cuda12, tuned);
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        for want in ["-np 2 -b 1024 -ub 256", "-t 6", "-fa on", "--cache-type-k q8_0 --cache-type-v q8_0"] {
            assert!(s.contains(want), "{want} missing: {s}");
        }
        // a batch below the micro-batch pulls it down; Flash Attention can be switched off explicitly
        let small = LaunchOptions { tuning: Tuning { batch: Some(128), flash_attn: Some(false), ..Default::default() }, ..Default::default() };
        let s = build_args(&prepared(f, 4_000 * MIB, Backend::Cuda12, small), PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("-b 128 -ub 128") && s.contains("-fa off"), "{s}");
    }

    #[test]
    fn the_preview_shows_the_tuning_flags_a_start_would_pass_and_probes_nothing_for_a_cpu_build() {
        // The run preview is read-only: it decides the same command line without running an engine program, so the tuning a
        // start would pass has to be in it too, or the preview would show a launch that is not the one that happens.
        let t = tempfile::tempdir().unwrap();
        let a = adapter_with_fake_build(t.path());
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() };
        let tuned = LaunchOptions {
            context: Some(4096),
            tuning: Tuning { cache_type: Some(CacheType::Q8_0), flash_attn: Some(true), batch: Some(1024), threads: Some(6), ..Default::default() },
            ..Default::default()
        };
        let p = prepared(f, 4_000 * MIB, Backend::Cpu, tuned);
        let preset = a.presets().into_iter().find(|x| x.id == PresetId::Balanced).unwrap();
        let hw = crate::hardware::HardwareFacts::default();
        let spec = a.launch_spec(&p, &preset, &hw);
        let preview = a.launch_spec_preview(&p, &preset, &hw);
        let (start, shown) = (spec.args.join(" "), preview.spec.args.join(" "));
        for want in ["-np 1 -b 1024 -ub 256", "-t 6", "-fa on", "--cache-type-k q8_0 --cache-type-v q8_0"] {
            assert!(start.contains(want), "{want} missing from the start: {start}");
            assert!(shown.contains(want), "{want} missing from the preview: {shown}");
        }
        assert_eq!(preview.spec.args, spec.args, "a preview shows the command line a start would use");
        assert!(preview.probes.is_empty(), "a CPU build is not probed: {:?}", preview.probes);
    }

    /// The dry-run finding, as a test: once a start has written down the build's `--help` and device list, the preview's command line
    /// is the start's command line — same `--device`, same card order, same context — instead of a one-card line beside a two-card plan.
    #[test]
    fn a_preview_with_the_builds_written_down_answers_is_the_launch() {
        use crate::devices::{remember_devices, BackendDevice};
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("build");
        std::fs::create_dir_all(&root).unwrap();
        let exe = root.join("llama-server.exe");
        std::fs::write(&exe, b"exe").unwrap();
        crate::multigpu::remember_help(&exe, crate::multigpu::parse_help("-dev,  --device <dev1,dev2,..>          comma-separated list of devices to use for offloading (none = don't\n"));
        remember_devices(
            &exe,
            vec![
                BackendDevice { id: "CUDA0".into(), name: "RTX 4080 SUPER".into() },
                BackendDevice { id: "CUDA1".into(), name: "RTX 4080 SUPER".into() },
            ],
        );
        let mut p = prepared(small_dense_facts(), 12_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        p.build.root = root.clone();
        p.build.bin_dir = root.clone();
        p.build.server_exe = exe;
        let card = || GpuFacts { name: "RTX 4080 SUPER".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 32_760, vram_free_mib: Some(31_000), compute_capability: Some((8, 9)), driver_version: Some("617.42".into()), uuid: None };
        let hw = HardwareFacts { gpus: vec![card(), card()], ram_total_bytes: 137 << 30, ram_free_bytes: Some(100 << 30) };
        let lib = Library::new(t.path().join("lib"));
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(lib.root()).unwrap());
        let a = LlamaCppAdapter::new(lib, dl);
        let preset = a.presets().into_iter().find(|x| x.id == PresetId::Balanced).unwrap();
        let preview = a.launch_spec_preview(&p, &preset, &hw);
        let launch = a.launch_spec(&p, &preset, &hw);
        assert_eq!(preview.plan.effective.indices, [0, 1], "both cards are the effective set: {:?}", preview.plan);
        assert!(preview.spec.args.windows(2).any(|w| w == ["--device", "CUDA0,CUDA1"]), "{:?}", preview.spec.args);
        assert_eq!(preview.spec.args, launch.args, "the preview shows the launch's arguments");
        assert_eq!(preview.spec.env, launch.env, "the preview shows the launch's environment");
        assert!(preview.probes.is_empty(), "both answers are written down, so nothing is left to probe: {:?}", preview.probes);

        // A person's own `--device` is explicit: Plinth writes no second device and the plan marks the set and the figures
        // unknown, never the request's sum. The raw flag is the one on the line.
        let mut q = p.clone();
        q.options.extra_args = vec!["-dev".into(), "CUDA1".into()];
        let preview = a.launch_spec_preview(&q, &preset, &hw);
        assert!(preview.plan.unknown.is_some(), "the engine reads the person's cards: {:?}", preview.plan);
        assert!(preview.plan.effective.indices.is_empty(), "{:?}", preview.plan);
        assert!(!preview.spec.args.windows(2).any(|w| w == ["--device", "CUDA0,CUDA1"]), "no second device: {:?}", preview.spec.args);
        assert!(preview.spec.args.windows(2).any(|w| w == ["-dev", "CUDA1"]), "{:?}", preview.spec.args);
    }

    /// Zero GPU layers is not `force_cpu`: the card is still chosen and named with `--device`, and the plan still
    /// sizes with that card, as on origin/main (the fallback notice only stays silent for it).
    #[test]
    fn zero_gpu_layers_with_a_chosen_card_keeps_the_device_argument_and_card_plan() {
        use crate::devices::{remember_devices, BackendDevice};
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("build");
        std::fs::create_dir_all(&root).unwrap();
        let exe = root.join("llama-server.exe");
        std::fs::write(&exe, b"exe").unwrap();
        crate::multigpu::remember_help(&exe, crate::multigpu::parse_help("-dev,  --device <dev1,dev2,..>          comma-separated list of devices to use for offloading (none = don't\n"));
        remember_devices(&exe, vec![BackendDevice { id: "CUDA0".into(), name: "RTX 4080 SUPER".into() }]);
        let opts = LaunchOptions {
            gpu_layers: Some(0),
            tuning: Tuning { devices: Some(crate::hardware::Devices::Cards(vec![0])), ..Default::default() },
            ..Default::default()
        };
        let mut p = prepared(small_dense_facts(), 12_000 * MIB, Backend::Cuda12, opts);
        p.build.root = root.clone();
        p.build.bin_dir = root.clone();
        p.build.server_exe = exe;
        let card = GpuFacts { name: "RTX 4080 SUPER".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 32_760, vram_free_mib: Some(31_000), compute_capability: Some((8, 9)), driver_version: Some("617.42".into()) };
        let hw = HardwareFacts { gpus: vec![card], ram_total_bytes: 137 << 30, ram_free_bytes: Some(100 << 30) };
        let lib = Library::new(t.path().join("lib"));
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(lib.root()).unwrap());
        let a = LlamaCppAdapter::new(lib, dl);
        let preset = a.presets().into_iter().find(|x| x.id == PresetId::Balanced).unwrap();
        let preview = a.launch_spec_preview(&p, &preset, &hw);
        let launch = a.launch_spec(&p, &preset, &hw);
        assert_eq!(preview.plan.effective.indices, [0], "the chosen card stays in the plan: {:?}", preview.plan);
        assert_eq!(preview.plan.binding.ids().iter().map(String::as_str).collect::<Vec<_>>(), ["CUDA0"]);
        assert!(launch.args.windows(2).any(|w| w == ["--device", "CUDA0"]), "{:?}", launch.args);
        assert!(launch.args.windows(2).any(|w| w == ["-ngl", "0"]), "{:?}", launch.args);
        assert_eq!(launch.env.get(crate::devices::CUDA_ORDER.0).map(String::as_str), Some(crate::devices::CUDA_ORDER.1));
        assert_eq!(preview.spec.args, launch.args, "the preview shows the same zero-layer launch");
        assert_eq!(preview.spec.env, launch.env);
        assert!(preview.probes.is_empty(), "the remembered help and CUDA0 answer need no probe: {:?}", preview.probes);
    }

    #[test]
    fn a_quantized_cache_without_flash_attention_is_a_plan_warning() {
        let t = tempfile::tempdir().unwrap();
        let a = adapter_with_fake_build(t.path());
        let dir = t.path().join("models/o/m/main");
        std::fs::create_dir_all(&dir).unwrap();
        write_gguf(&dir.join("m-Q4_K_M.gguf"), "llama");
        let model = ModelFiles::from_gguf(&dir.join("m-Q4_K_M.gguf")).unwrap();
        let bad = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q4_0), flash_attn: Some(false), ..Default::default() }, ..Default::default() };
        assert!(a.plan(&model, &bad).unwrap().warnings.iter().any(|w| w.contains("needs Flash Attention")));
        let ok = LaunchOptions { tuning: Tuning { cache_type: Some(CacheType::Q4_0), flash_attn: Some(true), ..Default::default() }, ..Default::default() };
        assert!(!a.plan(&model, &ok).unwrap().warnings.iter().any(|w| w.contains("needs Flash Attention")));
        // the person's own words are the effective ones: `-fa off` with a quantized `-ctv` is the same refusal at the engine
        let extra = LaunchOptions { extra_args: ["-fa", "off", "-ctv", "q4_0"].map(String::from).to_vec(), ..Default::default() };
        assert!(a.plan(&model, &extra).unwrap().warnings.iter().any(|w| w.contains("needs Flash Attention") && w.contains("q4_0")), "the override is seen");
    }

    #[test]
    fn a_saved_ple_table_is_said_not_used_and_no_flag_is_written() {
        let t = tempfile::tempdir().unwrap();
        let a = adapter_with_fake_build(t.path());
        let dir = t.path().join("models/o/m/main");
        std::fs::create_dir_all(&dir).unwrap();
        write_gguf(&dir.join("m-Q4_K_M.gguf"), "llama");
        let model = ModelFiles::from_gguf(&dir.join("m-Q4_K_M.gguf")).unwrap();
        let ple = dir.join("ple.gguf");
        std::fs::write(&ple, b"x").unwrap();
        let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };
        let plan = a.plan(&model, &opts).unwrap();
        assert!(plan.warnings.iter().any(|w| w.contains("does not read a PLE table") && w.contains("ple.gguf")), "{:?}", plan.warnings);
        let p = prepared(model.facts.clone(), 700 * MIB, Backend::Cuda12, opts);
        assert!(!build_args(&p, PresetId::Balanced, &hw(13_700)).iter().any(|a| a == "--ple" || a == "-ot"), "no PLE flag is written");
    }

    #[test]
    fn ot_stays_refused_for_a_model_without_ple_too() {
        // H5: the audit proposed releasing `-ot` when the model has no per-layer embedding tensor. That would make an
        // option's ownership depend on a model fact read later; the boundary is checked before the facts, and the answer is
        // the same for every model. This pins the refusal on the model the proposal would have released it for.
        let t = tempfile::tempdir().unwrap();
        let a = adapter_with_fake_build(t.path());
        let dir = t.path().join("models/o/m/main");
        std::fs::create_dir_all(&dir).unwrap();
        write_gguf(&dir.join("m-Q4_K_M.gguf"), "llama");
        let model = ModelFiles::from_gguf(&dir.join("m-Q4_K_M.gguf")).unwrap();
        assert!(!model.facts.has_per_layer_token_embd, "the fixture is the model the proposal would release");
        let opts = LaunchOptions { extra_args: vec!["-ot".into(), "some_tensor=CPU".into()], ..Default::default() };
        let err = a.plan(&model, &opts).unwrap_err().to_string();
        assert!(err.contains("-ot") && err.contains("refused"), "{err}");
    }

    #[test]
    fn a_person_spec_type_replaces_plinths_mtp_step_and_argument() {
        let t = tempfile::tempdir().unwrap();
        let a = adapter_with_fake_build(t.path());
        let dir = t.path().join("models/o/m/main");
        std::fs::create_dir_all(&dir).unwrap();
        write_gguf(&dir.join("m-Q4_K_M.gguf"), "llama");
        let model = ModelFiles::from_gguf(&dir.join("m-Q4_K_M.gguf")).unwrap();
        let opts = LaunchOptions { mtp: true, extra_args: vec!["--spec-type".into(), "draft-simple".into()], ..Default::default() };
        let plan = a.plan(&model, &opts).unwrap();
        assert!(!plan.steps.iter().any(|s| s.contains("multi-token-prediction")), "{:?}", plan.steps);
        assert!(plan.steps.iter().any(|s| s.contains("speculative-decoding types in your extra arguments")), "{:?}", plan.steps);
        let p = prepared(model.facts.clone(), 700 * MIB, Backend::Cuda12, opts);
        let line = build_args(&p, PresetId::Balanced, &hw(13_700));
        assert_eq!(line.iter().filter(|a| a.as_str() == "--spec-type").count(), 1, "{line:?}");
        assert!(line.windows(2).any(|w| w == ["--spec-type", "draft-simple"]), "{line:?}");
        assert!(!line.iter().any(|a| a == "draft-mtp"), "{line:?}");
    }

    /// An adapter over a temp library that holds one (fake) CPU build, and a model folder inside it.
    fn adapter_with_fake_build(t: &std::path::Path) -> LlamaCppAdapter {
        let src = t.join("proto");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join(builds::SERVER_EXE), b"exe").unwrap();
        let found = FoundBuild {
            engine: EngineId::LlamaCpp,
            version: "b1".into(),
            backend: Backend::Cpu,
            root: src.clone(),
            server_exe: src.join(builds::SERVER_EXE),
            commit: None,
            origin: "test".into(),
            size_bytes: 3,
            components: Default::default(),
            recognition: None,
            missing: Vec::new(),
        };
        let lib = Library::new(t.join("lib"));
        builds::import(&lib, &found, &crate::adapter::NoProgress).unwrap();
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(t.join("lib")).unwrap());
        LlamaCppAdapter::new(lib, dl)
    }

    fn write_gguf(path: &std::path::Path, arch: &str) {
        std::fs::write(path, crate::gguf::testutil::Builder::new().str("general.architecture", arch).u32("llama.block_count", 4).tensor("t").build()).unwrap();
    }

    #[test]
    fn a_projector_next_to_the_model_reaches_the_command_line_and_the_plan_says_so() {
        let t = tempfile::tempdir().unwrap();
        let a = adapter_with_fake_build(t.path());
        let dir = t.path().join("models/o/m/main");
        std::fs::create_dir_all(&dir).unwrap();
        write_gguf(&dir.join("m-Q4_K_M.gguf"), "llama");
        let model = ModelFiles::from_gguf(&dir.join("m-Q4_K_M.gguf")).unwrap();
        // no projector: no flag, no step
        let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        let prepared = a.prepare(&plan, &crate::adapter::NoProgress).unwrap();
        let spec = a.launch_spec(&prepared, &a.presets().remove(0), &hw(13_700));
        assert!(!spec.args.iter().any(|x| x == "--mmproj"), "{:?}", spec.args);
        // with one in the same folder
        write_gguf(&dir.join("mmproj-F16.gguf"), "clip");
        let plan = a.plan(&model, &LaunchOptions::default()).unwrap();
        assert!(plan.steps.iter().any(|s| s.contains("vision projector") && s.contains("next to the model")), "{:?}", plan.steps);
        let prepared = a.prepare(&plan, &crate::adapter::NoProgress).unwrap();
        let spec = a.launch_spec(&prepared, &a.presets().remove(0), &hw(13_700));
        let i = spec.args.iter().position(|x| x == "--mmproj").expect("--mmproj");
        assert!(spec.args[i + 1].ends_with("mmproj-F16.gguf"), "{:?}", spec.args);
        // the projector is part of what makes the launch what it is
        let plain = a.prepare(&a.plan(&model, &LaunchOptions { mmproj: Some(MmprojChoice::Off), ..Default::default() }).unwrap(), &crate::adapter::NoProgress).unwrap();
        assert_ne!(plain.fingerprint, prepared.fingerprint);
        let off = a.launch_spec(&plain, &a.presets().remove(0), &hw(13_700));
        assert!(!off.args.iter().any(|x| x == "--mmproj"), "vision turned off: {:?}", off.args);
        // an override anywhere else wins over the folder
        let shared = t.path().join("shared-mmproj.gguf");
        write_gguf(&shared, "clip");
        let o = LaunchOptions { mmproj: Some(MmprojChoice::File(shared.clone())), ..Default::default() };
        let p = a.prepare(&a.plan(&model, &o).unwrap(), &crate::adapter::NoProgress).unwrap();
        let spec = a.launch_spec(&p, &a.presets().remove(0), &hw(13_700));
        let i = spec.args.iter().position(|x| x == "--mmproj").unwrap();
        assert_eq!(spec.args[i + 1], shared.to_string_lossy());
        // an override that is gone: text only, and the plan warns
        let gone = LaunchOptions { mmproj: Some(MmprojChoice::File(t.path().join("gone.gguf"))), ..Default::default() };
        let plan = a.plan(&model, &gone).unwrap();
        assert!(plan.warnings.iter().any(|w| w.contains("does not exist")), "{:?}", plan.warnings);
        assert!(!a.launch_spec(&a.prepare(&plan, &crate::adapter::NoProgress).unwrap(), &a.presets().remove(0), &hw(13_700)).args.iter().any(|x| x == "--mmproj"));
        assert!(a.supports_vision());
    }

    #[test]
    fn a_draft_model_and_mtp_become_speculative_decoding_flags() {
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() };
        let mut p = prepared(f, 4_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(!s.contains("--spec-type") && !s.contains("-md "), "{s}");
        p.artifacts.insert("draft".into(), PathBuf::from(r"D:\m\draft-Q8_0.gguf"));
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains(r"-md D:\m\draft-Q8_0.gguf") && s.contains("-ngld 99") && s.contains("--spec-type draft-simple"), "{s}");
        let cpu = prepared(GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() }, 4_000 * MIB, Backend::Cpu, LaunchOptions { mtp: true, ..Default::default() });
        let s = build_args(&cpu, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("--spec-type draft-mtp") && !s.contains("-ngld"), "{s}");
        p.options.mtp = true;
        assert!(build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ").contains("--spec-type draft-simple,draft-mtp"));
        // issue #163: a GGUF MTP draft layer beside the model is read as `draft-mtp`, not as the plain draft path
        let mut mtp = prepared(GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() }, 4_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        mtp.artifacts.insert("draft".into(), PathBuf::from(r"D:\m\mtp-Qwen3-8B-Q8_0.gguf"));
        let s = build_args(&mtp, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains(r"-md D:\m\mtp-Qwen3-8B-Q8_0.gguf") && s.contains("--spec-type draft-mtp") && !s.contains("draft-simple"), "{s}");
        // Auto drafting is a real tuning field for llama.cpp, and Off is the only choice that stops it
        assert!(crate::types::Tuning { drafting: Some(crate::types::Drafting::Off), ..Default::default() }.ignored_warning(EngineId::LlamaCpp, false).is_none());
    }

    /// `Drafting::Off` is documented as the one choice that tells llama.cpp to draft nothing: no draft layer and no MTP
    /// blocks (`crate::types::Drafting`). A saved `mtp: true` beside it must not put the blocks back on the command line
    /// — the person turned the engines' drafting off, and a model without MTP blocks would not even start with it.
    #[test]
    fn an_explicit_drafting_off_keeps_the_mtp_blocks_off_the_command_line_and_out_of_the_plan() {
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() };
        let off = crate::types::Tuning { drafting: Some(crate::types::Drafting::Off), ..Default::default() };
        let mut p = prepared(f.clone(), 4_000 * MIB, Backend::Cuda12, LaunchOptions { mtp: true, tuning: off.clone(), ..Default::default() });
        // a saved draft model is not opened either; `-md` and `-ngld` are what would open it
        p.artifacts.insert("draft".into(), PathBuf::from(r"D:\m\draft.gguf"));
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(!s.contains("--spec-type"), "drafting off, so no speculative type at all: {s}");
        assert!(!s.contains("draft-mtp"), "{s}");
        assert!(!s.contains("-md") && !s.contains("-ngld"), "no draft layer is opened: {s}");
        // without the explicit off, `mtp` still asks for the model's own blocks (unchanged)
        p.options.tuning = crate::types::Tuning::default();
        p.artifacts.clear();
        assert!(build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ").contains("--spec-type draft-mtp"));
        // and the plan says it drafts only when it really does
        let t = tempfile::tempdir().unwrap();
        let a = adapter_with_fake_build(t.path());
        let dir = t.path().join("models/o/m/main");
        std::fs::create_dir_all(&dir).unwrap();
        write_gguf(&dir.join("m-Q4_K_M.gguf"), "llama");
        let model = ModelFiles::from_gguf(&dir.join("m-Q4_K_M.gguf")).unwrap();
        let plan_off = a.plan(&model, &LaunchOptions { mtp: true, tuning: off, ..Default::default() }).unwrap();
        assert!(!plan_off.steps.iter().any(|s| s.contains("multi-token-prediction")), "{:?}", plan_off.steps);
        let plan_on = a.plan(&model, &LaunchOptions { mtp: true, ..Default::default() }).unwrap();
        assert!(plan_on.steps.iter().any(|s| s.contains("multi-token-prediction")), "{:?}", plan_on.steps);
    }

    /// A GGUF header with `general.architecture` and the context/rope keys given, and no tensors.
    fn write_meta_gguf(path: &std::path::Path, arch: &str, ctx: Option<u32>, rope: Option<(&str, u32)>) {
        fn kv_str(out: &mut Vec<u8>, k: &str, v: &str) {
            out.extend_from_slice(&(k.len() as u64).to_le_bytes());
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(&8u32.to_le_bytes());
            out.extend_from_slice(&(v.len() as u64).to_le_bytes());
            out.extend_from_slice(v.as_bytes());
        }
        fn kv_u32(out: &mut Vec<u8>, k: &str, v: u32) {
            out.extend_from_slice(&(k.len() as u64).to_le_bytes());
            out.extend_from_slice(k.as_bytes());
            out.extend_from_slice(&4u32.to_le_bytes());
            out.extend_from_slice(&v.to_le_bytes());
        }
        let mut kvs: Vec<Vec<u8>> = Vec::new();
        let mut a = Vec::new();
        kv_str(&mut a, "general.architecture", arch);
        kvs.push(a);
        if let Some(c) = ctx {
            let mut b = Vec::new();
            kv_u32(&mut b, &format!("{arch}.context_length"), c);
            kvs.push(b);
        }
        if let Some((kind, orig)) = rope {
            let mut c = Vec::new();
            kv_str(&mut c, &format!("{arch}.rope.scaling.type"), kind);
            kvs.push(c);
            let mut d = Vec::new();
            kv_u32(&mut d, &format!("{arch}.rope.scaling.original_context_length"), orig);
            kvs.push(d);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&(kvs.len() as u64).to_le_bytes());
        for k in &kvs {
            out.extend_from_slice(k);
        }
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn an_explicit_extension_writes_the_rope_flags_and_runs_at_the_target() {
        // Issue #279: an extension is written only when the person asks for one, and then exactly as asked.
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("m.gguf");
        write_meta_gguf(&file, "llama", Some(262_144), None);
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), context_length: Some(262_144), ..Default::default() };
        let opts = LaunchOptions { context: Some(8192), tuning: crate::types::Tuning { yarn_target: Some(524_288), ..Default::default() }, ..Default::default() };
        let mut p = prepared(f, 36_000 * MIB, Backend::Cuda12, opts);
        p.model.shards = vec![file.clone()];
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(s.contains("--rope-scaling yarn"), "{s}");
        assert!(s.contains("--yarn-orig-ctx 262144"), "{s}");
        assert!(s.contains("--rope-freq-scale 0.5"), "{s}");
        assert!(s.contains("-c 524288"), "the launch runs at the target, not at the stated length: {s}");
        // the preview and the real start write the same extension (they differ only in the device probe)
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(std::env::temp_dir().join("plinth-test-lib")).unwrap());
        let a = LlamaCppAdapter::new(Library::new(r"D:\lib"), dl);
        let preset = a.presets().remove(0);
        for spec in [a.launch_spec(&p, &preset, &hw(13_700)), a.launch_spec_preview(&p, &preset, &hw(13_700)).spec] {
            let line = spec.args.join(" ");
            assert!(line.contains("--rope-scaling yarn --yarn-orig-ctx 262144 --rope-freq-scale 0.5"), "{line}");
        }
        // without one there is no rope flag at all, and the model's own length stands
        let mut plain = prepared(GgufFacts { architecture: Some("llama".into()), block_count: Some(32), context_length: Some(262_144), ..Default::default() }, 36_000 * MIB, Backend::Cuda12, LaunchOptions { context: Some(262_144), ..Default::default() });
        plain.model.shards = vec![file];
        let s = build_args(&plain, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(!s.contains("--rope-scaling") && !s.contains("--yarn-orig-ctx") && !s.contains("--rope-freq-scale"), "{s}");
        assert!(s.contains("-c 262144"), "{s}");
        // a file whose header states a scaling of its own is never given a second one
        let scaled = t.path().join("scaled.gguf");
        write_meta_gguf(&scaled, "llama", Some(262_144), Some(("yarn", 65_536)));
        let mut q = prepared(GgufFacts { architecture: Some("llama".into()), block_count: Some(32), ..Default::default() }, 36_000 * MIB, Backend::Cuda12, LaunchOptions { tuning: crate::types::Tuning { yarn_target: Some(524_288), ..Default::default() }, ..Default::default() });
        q.model.shards = vec![scaled];
        let (declared, rope) = context_of(&q.model);
        assert_eq!(declared, Some(262_144));
        assert!(rope.is_active());
        assert!(yarn_refusal(declared, &rope, 524_288).is_some());
        // and the plan refuses it before anything starts
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(std::env::temp_dir().join("plinth-test-lib")).unwrap());
        let a = LlamaCppAdapter::new(Library::new(r"D:\lib"), dl);
        assert!(a.plan(&q.model, &q.options).is_err());
    }

    #[test]
    fn an_extension_is_never_stacked_guessed_or_shorter_and_raw_arguments_win() {
        let none = crate::context::RopeScaling::default();
        let yarn = crate::context::RopeScaling { kind: Some("yarn".into()), factor: Some(4.0), original_context: Some(65_536) };
        let off = crate::context::RopeScaling { kind: Some("none".into()), factor: None, original_context: None };
        // a file that already scales positions: a second scaling is never stacked on it
        assert!(yarn_refusal(Some(262_144), &yarn, 524_288).is_some());
        // a file that says `none` does not scale, so an extension is allowed
        assert!(yarn_refusal(Some(262_144), &off, 524_288).is_none());
        // a model that states no length: no factor is guessed
        assert!(yarn_refusal(None, &none, 524_288).is_some());
        // a target that is not longer than the stated length is not an extension
        assert!(yarn_refusal(Some(262_144), &none, 262_144).is_some());
        assert!(yarn_refusal(Some(262_144), &none, 131_072).is_some());
        assert!(yarn_refusal(Some(262_144), &none, 524_288).is_none());
        // the person's own rope arguments decide the scaling; Plinth writes none of its own
        let t = tempfile::tempdir().unwrap();
        let file = t.path().join("m.gguf");
        write_meta_gguf(&file, "llama", Some(262_144), None);
        let f = GgufFacts { architecture: Some("llama".into()), block_count: Some(32), context_length: Some(262_144), ..Default::default() };
        let opts = LaunchOptions {
            tuning: crate::types::Tuning { yarn_target: Some(524_288), ..Default::default() },
            extra_args: vec!["--rope-scaling".into(), "linear".into()],
            ..Default::default()
        };
        let mut p = prepared(f, 36_000 * MIB, Backend::Cuda12, opts);
        p.model.shards = vec![file];
        let s = build_args(&p, PresetId::Balanced, &hw(13_700)).join(" ");
        assert!(!s.contains("--yarn-orig-ctx"), "their flags are the ones that run: {s}");
        assert!(s.ends_with("--rope-scaling linear"), "{s}");
        // the knob is 1 / factor, written without trailing zeros
        assert_eq!(rope_freq_scale(262_144, 524_288), "0.5");
        assert_eq!(rope_freq_scale(262_144, 1_048_576), "0.25");
        assert_eq!(rope_freq_scale(65_536, 262_144), "0.25");
        assert_eq!(rope_args(262_144, 524_288).join(" "), "--rope-scaling yarn --yarn-orig-ctx 262144 --rope-freq-scale 0.5");
        // the field's own bounds are the launch file's rule for a context
        assert!(crate::types::Tuning { yarn_target: Some(255), ..Default::default() }.validate().is_err());
        assert!(crate::types::Tuning { yarn_target: Some(4_194_305), ..Default::default() }.validate().is_err());
        assert!(crate::types::Tuning { yarn_target: Some(524_288), ..Default::default() }.validate().is_ok());
        // an engine that has no option for it says so instead of writing a flag
        assert!(crate::types::Tuning { yarn_target: Some(524_288), ..Default::default() }.ignored_warning(EngineId::Basalt, false).is_some());
    }

    #[test]
    fn the_persons_own_inference_flags_replace_plinths_copy_and_the_plan_follows() {
        let opts = LaunchOptions {
            context: Some(8192),
            gpu_layers: Some(99),
            tuning: Tuning {
                batch: Some(1024),
                flash_attn: Some(true),
                cache_type: Some(CacheType::Q8_0),
                threads: Some(6),
                parallel: Some(2),
                projector_on_cpu: Some(true),
                ..Default::default()
            },
            extra_args: vec![
                "-c", "16384", "-ctk", "f8_e4m3", "-ctv", "bf16", "-fa", "off", "-np", "3", "-b", "2048", "--gpu-layers", "20", "--spec-type", "draft-simple", "--threads", "4", "--mmproj-offload",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            ..Default::default()
        };
        let mut p = prepared(small_dense_facts(), 700 * MIB, Backend::Cuda12, opts);
        p.artifacts.insert("mmproj".into(), PathBuf::from(r"D:\m\mmproj.gguf"));
        let r = resolve(&p, PresetId::Balanced, &hw(13_700));
        assert_eq!((r.context, r.batch, r.ubatch, r.parallel, r.threads), (16_384, 2_048, 256, 3, Some(4)));
        assert_eq!(r.flash_attn, Some(false));
        assert_eq!((r.cache_k.as_deref(), r.cache_v.as_deref()), (Some("f8_e4m3"), Some("bf16")));
        assert!(!r.kv_unknown);
        assert_eq!(r.offload, Offload::Explicit { gpu_layers: Some(20), cpu_moe: CpuMoe::None });
        assert!(r.notes.iter().any(|n| n.contains("Your own extra arguments decide")), "{:?}", r.notes);

        let line = build_args(&p, PresetId::Balanced, &hw(13_700));
        let count = |flag: &str| line.iter().filter(|a| a.as_str() == flag || a.starts_with(&format!("{flag}="))).count();
        for (flag, n) in [("-c", 1), ("-np", 1), ("-b", 1), ("-ub", 1), ("--threads", 1), ("-fa", 1), ("-ctk", 1), ("-ctv", 1), ("--gpu-layers", 1), ("--spec-type", 1), ("--mmproj-offload", 1), ("--no-mmproj-offload", 0), ("-t", 0), ("-ngl", 0), ("--cache-type-k", 0), ("--cache-type-v", 0)] {
            assert_eq!(count(flag), n, "{flag} in {line:?}");
        }
        for pair in [["-c", "16384"], ["-np", "3"], ["-b", "2048"], ["-ub", "256"], ["--threads", "4"], ["-fa", "off"], ["-ctk", "f8_e4m3"], ["-ctv", "bf16"], ["--gpu-layers", "20"], ["--spec-type", "draft-simple"]] {
            assert!(line.windows(2).any(|w| w[0] == pair[0] && w[1] == pair[1]), "{pair:?} in {line:?}");
        }
        assert!(line.iter().any(|a| a == "--mmproj-offload"), "{line:?}");
        assert!(!line.iter().any(|a| a == "8192" || a == "1024" || a == "q8_0" || a == "draft-mtp"), "Plinth's copy is gone: {line:?}");
    }

    #[test]
    fn a_cache_word_plinth_cannot_size_is_kept_and_the_estimate_is_marked_unknown() {
        let opts = LaunchOptions {
            context: Some(4096),
            tuning: Tuning { cache_type: Some(CacheType::Q8_0), ..Default::default() },
            extra_args: vec!["--cache-type-k".into(), "q3_k".into()],
            ..Default::default()
        };
        let p = prepared(small_dense_facts(), 700 * MIB, Backend::Cuda12, opts);
        let r = resolve(&p, PresetId::Balanced, &hw(13_700));
        assert!(r.kv_unknown);
        assert_eq!((r.cache_k.as_deref(), r.cache_v.as_deref()), (Some("q3_k"), Some("q8_0")));
        assert!(r.notes.iter().any(|n| n.contains("cannot size") && n.contains("q3_k")), "{:?}", r.notes);
        let line = build_args(&p, PresetId::Balanced, &hw(13_700));
        assert_eq!(line.iter().filter(|a| a.as_str() == "--cache-type-k").count(), 1, "{line:?}");
        assert!(line.windows(2).any(|w| w == ["--cache-type-k", "q3_k"]), "{line:?}");
        assert!(line.windows(2).any(|w| w == ["--cache-type-v", "q8_0"]), "the V side stays Plinth's: {line:?}");
    }

    #[test]
    fn launch_spec_has_loopback_port_alias_and_bat() {
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(std::env::temp_dir().join("plinth-test-lib")).unwrap());
        let a = LlamaCppAdapter::new(Library::new(r"D:\lib"), dl);
        let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cuda12, LaunchOptions::default());
        let preset = a.presets().remove(0);
        let spec = a.launch_spec(&p, &preset, &hw(13_700));
        assert_eq!(spec.endpoint.port, 18200);
        assert_eq!(spec.endpoint.alias, "m");
        assert!(spec.args.windows(2).any(|w| w == ["--host", "127.0.0.1"]));
        assert!(spec.to_bat().contains("--port 18200"));
    }

    #[test]
    fn extra_arguments_are_appended_verbatim_after_plinths_own() {
        let dl: Arc<dyn Downloader> = Arc::new(crate::download::RuntimeDownloader::new(std::env::temp_dir().join("plinth-test-lib")).unwrap());
        let a = LlamaCppAdapter::new(Library::new(r"D:\lib"), dl);
        let opts = LaunchOptions { extra_args: vec!["--temp".into(), "0.7".into(), "-n".into(), "512".into()], ..Default::default() };
        let p = prepared(moe_facts(), 36_000 * MIB, Backend::Cuda12, opts);
        let preset = a.presets().remove(0);
        // the real start and the preview build the same line (the preview differs only in the device probe)
        for spec in [a.launch_spec(&p, &preset, &hw(13_700)), a.launch_spec_preview(&p, &preset, &hw(13_700)).spec] {
            assert_eq!(&spec.args[spec.args.len() - 4..], ["--temp", "0.7", "-n", "512"], "{}", spec.command_line());
            assert!(spec.command_line().ends_with("--temp 0.7 -n 512"), "{}", spec.command_line());
        }
        // and the plan refuses what this engine does not take, before any build is picked
        let bad = LaunchOptions { extra_args: vec!["--port".into(), "9999".into()], ..Default::default() };
        assert!(a.plan(&p.model, &bad).is_err());
    }

    /// Devin's finding on PR #320: the compute-buffer reserve fed llama.cpp's estimator the 3x-width fallback and the
    /// 150k-vocabulary fallback for every model. Qwen4's `qwen4exp` logits tensor uses the real vocabulary (248,320) and
    /// its MoE activation uses `expert_feed_forward_length * expert_used_count`, so the reserve underbudgeted the card
    /// and could place more layers on the GPU than the fit estimate accepts. The header values now drive it exactly like
    /// the estimator's own `ModelShape`.
    #[test]
    fn qwen4_placement_reserve_uses_the_headers_feed_forward_width_and_vocab() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("qwen4-35b-a3b.gguf");
        let bytes = plinth_hub::gguf::builder::GgufBuilder::new()
            .kv("general.architecture", plinth_hub::gguf::builder::V::Str("qwen4exp".into()))
            .kv("qwen4exp.block_count", plinth_hub::gguf::builder::V::U32(41))
            .kv("qwen4exp.nextn_predict_layers", plinth_hub::gguf::builder::V::U32(1))
            .kv("qwen4exp.full_attention_interval", plinth_hub::gguf::builder::V::U32(4))
            .kv("qwen4exp.embedding_length", plinth_hub::gguf::builder::V::U32(2048))
            .kv("qwen4exp.attention.head_count", plinth_hub::gguf::builder::V::U32(16))
            .kv("qwen4exp.attention.head_count_kv", plinth_hub::gguf::builder::V::U32(2))
            .kv("qwen4exp.attention.key_length", plinth_hub::gguf::builder::V::U32(256))
            .kv("qwen4exp.feed_forward_length", plinth_hub::gguf::builder::V::U32(2048))
            .kv("qwen4exp.expert_count", plinth_hub::gguf::builder::V::U32(128))
            .kv("qwen4exp.expert_used_count", plinth_hub::gguf::builder::V::U32(8))
            .kv("qwen4exp.expert_feed_forward_length", plinth_hub::gguf::builder::V::U32(1024))
            .kv("qwen4exp.context_length", plinth_hub::gguf::builder::V::U32(262_144))
            .kv("tokenizer.ggml.tokens", plinth_hub::gguf::builder::V::ArrStr(vec!["t".into(); 248_320]))
            .tensor("token_embd.weight", &[2048, 248_320], 1)
            .build(1024);
        std::fs::write(&path, &bytes).unwrap();
        let mut m = ModelFiles::from_gguf(&path).unwrap();
        m.total_bytes = 13 << 30;
        let meta = crate::gguf_meta::read_meta(&path).expect("header metadata");
        assert_eq!((meta.feed_forward_length, meta.expert_feed_forward_length, meta.vocab_size), (Some(2048), Some(1024), Some(248_320)));
        assert_eq!(meta.feed_forward_width(m.facts.expert_count, m.facts.expert_used_count), 8192);
        // The same shape the hub estimator reads from this header.
        let plinth_hub::gguf::ParseOutcome::Done(header) = plinth_hub::gguf::parse_header(&bytes, Some(bytes.len() as u64)).unwrap() else {
            panic!("the synthetic header should parse whole");
        };
        let traits = plinth_hub::compat::LlamaCppBuild::pinned().traits("qwen4exp");
        let shape = plinth_hub::estimate::ModelShape::from_gguf(&header, &traits).unwrap();
        assert_eq!((shape.n_ff, shape.n_vocab), (8192, Some(248_320)));

        let opts = LaunchOptions { context: Some(131_072), tuning: Tuning { flash_attn: Some(true), ..Default::default() }, ..Default::default() };
        let free_mib = 5000;
        let hw = HardwareFacts {
            gpus: vec![GpuFacts { name: "card".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 16384, vram_free_mib: Some(free_mib), compute_capability: Some((8, 6)), driver_version: None, uuid: None }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: Some(20 << 30),
        };
        let r = resolve_parts(&m, &opts, Backend::Cuda12, PresetId::Balanced, &hw);
        let overhead = plinth_hub::estimate::overhead_for("llama_cpp");
        let real_compute = plinth_hub::estimate::compute_buffer_bytes("qwen4exp", 2048, 16, shape.n_ff, shape.n_vocab, overhead, true, 256, 131_072);
        let old_compute = plinth_hub::estimate::compute_buffer_bytes("qwen4exp", 2048, 16, 0, None, overhead, true, 256, 131_072);
        let real_reserve = COMPUTE_RESERVE_MIB.max((overhead.gpu_context_bytes + real_compute).div_ceil(MIB));
        let old_reserve = COMPUTE_RESERVE_MIB.max((overhead.gpu_context_bytes + old_compute).div_ceil(MIB));
        assert!(real_reserve > old_reserve, "the real Qwen4 width/vocab must need a larger reserve: {real_reserve} vs {old_reserve}");
        let kv = kv_estimate_mib(&m.facts, 131_072, 2.0);
        let usable = free_mib - real_reserve - kv - 512;
        assert!(
            r.notes.iter().any(|n| n.contains(&format!("about {usable} MiB of video memory is usable"))),
            "the reserve did not use the header's width/vocab: {:?}",
            r.notes
        );
        assert!(
            !r.notes.iter().any(|n| n.contains(&format!("about {} MiB of video memory is usable", free_mib - old_reserve - kv - 512))),
            "the old fallback is still in use: {:?}",
            r.notes
        );
    }

}
