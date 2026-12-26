//! The engine adapter contract (ADR 0002, "plinth-engines").

use crate::error::Result;
use crate::hardware::HardwareFacts;
use crate::types::*;

/// Progress events for long steps (download, unpack, link, hash).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ProgressEvent {
    /// Short stable name of the step, for example `download llama-b12971-bin-win-cpu-x64.zip`.
    pub task: String,
    pub done_bytes: u64,
    pub total_bytes: Option<u64>,
    pub message: Option<String>,
}

pub trait Progress: Send + Sync {
    fn event(&self, ev: ProgressEvent);

    /// True once the user asked to stop. Long steps (downloads, conversions) check it and return
    /// [`Error::Cancelled`](crate::Error::Cancelled), leaving no half-written file that looks finished.
    fn cancelled(&self) -> bool {
        false
    }
}

/// Discards events.
pub struct NoProgress;

impl Progress for NoProgress {
    fn event(&self, _: ProgressEvent) {}
}

/// The side inputs a launch of an engine reads besides the model's own weights: a vision projector the engine is given, and a
/// separate draft model. Resolving them is not free - a projector is paired from the model's folder and a draft model is opened, both
/// then locked and identity-checked for the whole run - so the Host resolves, locks and checks exactly what the engine that starts
/// reads. An engine that reads neither is not blocked by them.
///
/// Every engine but llama.cpp reads the projector itself (llama.cpp's `--mmproj`): Strata's GGUF route and PolyStrata hand it to
/// `strata-vision.exe` through the control server's run config, and a Basalt pack is converted from it. So the projector is a
/// resolved, locked input for all four; only llama.cpp also reads a draft model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SideInputs {
    /// A vision projector: `--mmproj` for llama.cpp, the run config's `"vision"` section for Strata and PolyStrata, a
    /// conversion input for Basalt.
    pub projector: bool,
    /// A separate draft model (llama.cpp's `-md`).
    pub draft: bool,
    /// A PLE table the person chose themselves (`--ple-gguf`, issue #62): read by Strata's GGUF route
    /// when the model's own shards hold none. Only a chosen file is a side input; a shard that holds
    /// the tensor is already one of the model's files.
    pub ple: bool,
}

impl SideInputs {
    /// Neither: the model's own files only.
    pub const NONE: SideInputs = SideInputs { projector: false, draft: false, ple: false };

    /// What the engine with this id reads: llama.cpp takes the vision projector and a draft model, the other three take the
    /// projector (each in its own way, see [`crate::vision::VisionRoute`]) and no draft model.
    pub fn for_engine(engine: EngineId) -> SideInputs {
        match engine {
            EngineId::LlamaCpp => SideInputs { projector: true, draft: true, ple: false },
            EngineId::Ninfer => SideInputs::NONE,
            EngineId::Strata => SideInputs { projector: true, draft: false, ple: true },
            EngineId::Polystrata | EngineId::Basalt => SideInputs { projector: true, draft: false, ple: false },
            // Minimal KVMem increment: text only; its wrapper's vision flags are not guessed or passed.
            EngineId::Kvmem => SideInputs::NONE,
        }
    }
}

/// One implementation per engine. The signatures follow ADR 0002; additions are marked.
pub trait EngineAdapter: Send + Sync {
    fn id(&self) -> EngineId;

    /// How well this engine fits the PC, in words a beginner can read.
    fn probe_support(&self, hw: &HardwareFacts) -> Support;

    /// How well this engine fits this model on this PC. Engines that only work with a specific
    /// model say so here, in words, for every other model. Default: same answer as
    /// [`probe_support`](Self::probe_support).
    fn probe_model(&self, _model: &ModelFiles, hw: &HardwareFacts) -> Support {
        self.probe_support(hw)
    }

    /// Like [`probe_model`](Self::probe_model), plus the optional native-only refusal code when this same probe
    /// produced one (the Strata native route). The default calls `probe_model` once and returns no code, so every
    /// other engine keeps its existing answer and call count.
    fn probe_model_with_cause(&self, model: &ModelFiles, hw: &HardwareFacts) -> (Support, Option<plinth_core::msg::Code>) {
        (self.probe_model(model, hw), None)
    }

    /// Read-only scan of the known places an existing build may live.
    fn discover_existing(&self) -> Vec<FoundBuild>;

    /// The same scan, with no program run: an external build is listed by its path and what is already on disk (the files' names, a
    /// receipt, a release-style folder name), never by starting it. A preview (`plinth run --dry-run`) uses this, so that nothing of
    /// a build is executed before the user agrees to import it or to start it; a real start and an import may probe it (a
    /// `llama-server --version`, which is how a llama.cpp build without a receipt gets its version).
    fn discover_existing_readonly(&self) -> Vec<FoundBuild>;

    /// Folders that hold something that looks like this engine's executable (or its control server) but that
    /// [`discover_existing`](Self::discover_existing) does not accept, each with the concrete reason. The list is shown as
    /// "found, not yet usable" instead of leaving the folder silently out (issue #124); nothing here is imported or run. The
    /// default is none, so an engine that does not report them is unchanged.
    fn discover_rejected(&self) -> Vec<RejectedBuild> {
        Vec::new()
    }

    /// The read-only scan and the folders it does not accept, for a page that lists both. Default: the two calls above, so an
    /// engine that does not report rejected folders is unchanged; an engine whose scan is expensive overrides it with one pass.
    fn discover_with_rejected(&self) -> (Vec<FoundBuild>, Vec<RejectedBuild>) {
        (self.discover_existing_readonly(), self.discover_rejected())
    }

    /// Added to the ADR: the build Plinth would install for this PC (pinned asset choice).
    fn recommend_build(&self, hw: &HardwareFacts) -> Option<BuildRef>;

    /// Downloads, checks and unpacks a pinned build into the library.
    fn install(&self, version: &BuildRef, sink: &dyn Progress) -> Result<InstalledBuild>;

    /// Added to the ADR: bring an existing build into the library without copying it
    /// (hardlink on the same volume, else a reference).
    fn import(&self, found: &FoundBuild, sink: &dyn Progress) -> Result<InstalledBuild>;

    /// Builds already in the library.
    fn installed(&self) -> Vec<InstalledBuild>;

    /// Added to the ADR: the presets this engine offers.
    fn presets(&self) -> Vec<Preset>;

    /// Whether this engine can take images at all. Default: no. An engine that reads a projector says so and its plan states what
    /// this start does with the model's pictures ([`crate::vision::VisionDecision`]).
    fn supports_vision(&self) -> bool {
        false
    }

    /// The side inputs a launch of this engine reads besides the model's own weights (see [`SideInputs`]). The Host resolves,
    /// locks and checks exactly these, so an engine is not blocked by a projector it ignores or a draft model it cannot take.
    /// Default: what the engine id says ([`SideInputs::for_engine`]).
    fn side_inputs(&self) -> SideInputs {
        SideInputs::for_engine(self.id())
    }

    /// Which graphics cards this launch asks for, what the build's own help supports, and which of them will really run — with
    /// the device arguments that make the engine run on them (see [`crate::gpuplan`]). Every memory figure, the context and the
    /// fit check are computed from the **effective** set and nothing else.
    ///
    /// An adapter that can read its engine answers here; the default is an honest unknown: the launch is assumed to use the
    /// cards that were asked for, but Plinth cannot confirm it, so the figures are not presented as fact. A preview must not run a
    /// program — callers that may not start the engine ask with what a real start already read (see
    /// [`crate::multigpu::known_help`]).
    fn gpu_plan(&self, _build: &InstalledBuild, _model: &ModelFiles, hw: &HardwareFacts, opts: &LaunchOptions) -> crate::gpuplan::GpuPlan {
        let requested = opts.tuning.devices.clone().unwrap_or(crate::hardware::Devices::Auto);
        let set = hw.select_gpus(&requested, None);
        let assumed = hw.best_card(&set, Some(crate::hardware::GpuVendor::Nvidia), None).map_or(crate::hardware::GpuSet::default(), |c| crate::hardware::GpuSet { indices: vec![c] });
        crate::gpuplan::GpuPlan::engine_chooses(
            requested,
            crate::gpuplan::Supported::Unknown,
            "this engine's adapter does not say which cards it uses",
            assumed,
            Vec::new(),
        )
    }

    /// Checks that the model can run and says what preparation will do. Changes nothing.
    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan>;

    /// Whether a launch's requested device scope can actually use `backend` on `hw`. The
    /// host may own a suitable card that the person excluded (CPU-only or another card was
    /// selected); an installed conversion for that excluded GPU must not be preferred.
    fn launch_can_use_backend(&self, hw: &HardwareFacts, opts: &LaunchOptions, backend: crate::types::Backend) -> bool {
        use crate::hardware::Devices;
        if opts.force_cpu {
            return backend == crate::types::Backend::Cpu;
        }
        let requested = opts.tuning.devices.clone().unwrap_or(Devices::Auto);
        let effective = match requested {
            Devices::Cpu => return backend == crate::types::Backend::Cpu,
            Devices::Auto => hw.clone(),
            Devices::Cards(_) => {
                let selected = hw.select_gpus(&requested, None);
                let gpus = selected.indices.iter().filter_map(|i| hw.gpus.get(*i).cloned()).collect();
                HardwareFacts { gpus, ..hw.clone() }
            }
        };
        crate::install::usable_build(self.id(), &effective, backend)
    }

    /// Plan against an installed backend for this PC. An explicitly selected build remains the caller's choice.
    fn plan_for_hardware(&self, model: &ModelFiles, opts: &LaunchOptions, hw: &HardwareFacts) -> Result<PrepPlan> {
        let mut plan = if opts.build.is_some() || !matches!(self.id(), EngineId::Strata | EngineId::Polystrata | EngineId::LlamaCpp) {
            self.plan(model, opts)?
        } else {
            // An unpinned Strata model may already have converted files for an older build on a compatible
            // backend (for example CUDA 12 next to a recommended CUDA 13 build). Give the adapter's
            // ready-build selection a chance to reuse that conversion before narrowing to the recommended
            // backend. A failure while probing one arbitrary build (for example the newest build lacks
            // its control/Python) must not block the normal hardware-specific plan below; explicit and
            // active selections never enter this branch, and the final plan still validates the model.
            let reuse = if self.id() == EngineId::Strata {
                match self.plan(model, opts) {
                    Ok(p) if self.launch_can_use_backend(hw, opts, p.build.build.backend)
                        && p.derived.as_ref().is_none_or(|d| d.state == "ready") => Some(p),
                    _ => None,
                }
            } else {
                None
            };
            if let Some(plan) = reuse {
                plan
            } else if let Some(wanted) = self.recommend_build(hw) {
                let installed = self.installed();
                if installed.is_empty() || installed.iter().all(|b| b.build.backend == wanted.backend) {
                    self.plan(model, opts)?
                } else {
                    let mut compatible = installed.iter().find(|b| b.build.backend == wanted.backend);
                    if compatible.is_none() && self.id() != EngineId::LlamaCpp {
                        compatible = installed.iter().find(|b| crate::install::compatible_package(self.id(), hw, b.build.backend));
                    }
                    if self.id() == EngineId::LlamaCpp && compatible.is_none() {
                        use crate::types::Backend;
                        compatible = installed.iter().find(|b| match b.build.backend {
                            Backend::Cpu | Backend::Vulkan => true,
                            backend => opts.force_cpu || hw.primary_gpu().is_none()
                                || crate::llama_cpp::catalog::compatible_cuda(backend, hw),
                        });
                        // A build the person already has is not refused for the kernels it lacks: the CUDA 12.4 build on a Blackwell
                        // card runs through the driver's JIT of its PTX. The plan below says so; the catalog still never picks it.
                        if compatible.is_none() {
                            compatible = installed.iter().find(|b| crate::llama_cpp::catalog::runs_through_ptx_jit(b.build.backend, hw));
                        }
                    }
                    let build = compatible.ok_or_else(|| crate::error::Error::NoBuild { engine: format!("{} ({})", self.id().label(), wanted.backend.label()) })?;
                    self.plan(model, &LaunchOptions { build: Some(build.build.clone()), ..opts.clone() })?
                }
            } else {
                self.plan(model, opts)?
            }
        };
        if self.id() == EngineId::LlamaCpp {
            if let Some(w) = crate::llama_cpp::catalog::ptx_jit_warning(&plan.build.build.version, plan.build.build.backend, hw) {
                let note = w.english();
                if !plan.warnings.contains(&note) {
                    plan.warnings.push(note);
                }
            }
        }
        // A build whose kernels were compiled for another card says so before the start, naming both sides. A warning, never a
        // refusal: the engine's own error stays the last word if it still fails ([`crate::cuda_arch`]).
        if !opts.force_cpu {
            if let Some(w) = crate::cuda_arch::warning(&plan.build, hw) {
                let note = w.english();
                if !plan.warnings.contains(&note) {
                    plan.warnings.push(note);
                }
            }
        }
        Ok(plan)
    }

    /// Makes a plan executable. A plan of model files whose content Plinth has not hashed yet is a preview: its identity is made of
    /// path, size and modification time, and `prepare` refuses it. This reads those files once (with progress events that name the
    /// file and its size), plans again for the files as they are, and returns that plan, which carries the content identity
    /// `prepare` holds the files to. Engines that read the model as it is return the plan unchanged (the default).
    fn resolve_inputs(&self, plan: PrepPlan, _sink: &dyn Progress) -> Result<PrepPlan> {
        Ok(plan)
    }

    /// Carries the plan out (links, conversions) and returns a fingerprinted result. A plan with an input identity is carried out
    /// only while the files still have it, see [`PrepPlan::input_identity`].
    fn prepare(&self, plan: &PrepPlan, sink: &dyn Progress) -> Result<Prepared>;

    /// The result a start would use, read from the files that are already there: the derived folder's stamp and files are checked
    /// read-only, and nothing is made — no program runs, no folder and no lock is created. `Err` names what is missing or no longer
    /// matches, so a preview can say why it is not ready. A preview calls this instead of [`prepare`](Self::prepare), which may
    /// convert.
    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared>;

    /// The exact command line for a prepared model.
    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec;

    /// [`launch_spec`](Self::launch_spec) for a preview: the command line a start would use, decided from `hw` alone. It runs no
    /// program of the engine (no device probe) and writes nothing; `probes` says what a real start would find out by running the
    /// engine's program, and what this preview therefore left undecided. Default: nothing to probe, the same spec as
    /// [`launch_spec`](Self::launch_spec).
    fn launch_spec_preview(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchPreview {
        LaunchPreview { spec: self.launch_spec(prepared, preset, hw), plan: crate::gpuplan::GpuPlan::default(), probes: Vec::new() }
    }

    /// Plain-language remarks about this launch on this PC (for example "only 2 GB of RAM is free,
    /// so part of the model is read from disk"). Default: none.
    fn launch_notes(&self, _prepared: &Prepared, _hw: &HardwareFacts) -> Vec<String> {
        Vec::new()
    }

    /// A second launch to try when the engine refused to start with `failure` (its message and
    /// log tail), and a sentence saying what was changed. `None` when nothing can be changed.
    /// Called at most once per start.
    fn retry_launch(&self, _prepared: &Prepared, _preset: &Preset, _hw: &HardwareFacts, _failure: &str) -> Option<(LaunchSpec, String)> {
        None
    }

    /// Called once the engine's health endpoint answers. Some engines answer it before the model
    /// is loaded and only refuse the first request (Basalt names a too-high RAM budget that way).
    /// An engine like that sends one tiny request here and returns `StartFailed` carrying the
    /// engine's own message, so `retry_launch` can act on it. Default: nothing to check.
    fn warm_up(&self, _spec: &LaunchSpec, _timeout: std::time::Duration) -> Result<()> {
        Ok(())
    }
}
