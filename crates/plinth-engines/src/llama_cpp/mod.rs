//! llama.cpp adapter: the general engine. Reads GGUF files in place.
//!
//! Flags and presets come from what the prototype proved on the RTX 5070 Ti 16 GB / 32 GB RAM
//! machine with build b12971 (see `README.md`): `-np 1`, `-ot per_layer_token_embd=CPU`, small
//! batches, explicit context, partial GPU offload, MoE experts kept on the CPU.

pub mod builds;
pub mod catalog;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::adapter::{EngineAdapter, Progress};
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
}

impl LlamaCppAdapter {
    pub fn new(library: Library, downloader: Arc<dyn Downloader>) -> Self {
        Self { library, downloader, scan_dirs: Vec::new() }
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
        let r = resolve(prepared, preset.id, hw);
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
        v.extend(r.notes);
        v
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
        builds::install(&self.library, self.downloader.as_ref(), version, sink)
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

    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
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
        let vision = vision::resolve(model.first(), opts.mmproj.as_ref());
        match (&vision.file, vision.source) {
            (Some(f), VisionSource::Override) => steps.push(format!("Use the vision projector {} (your choice), so the model can read images.", f.display())),
            (Some(f), _) => steps.push(format!("Use the vision projector {} found next to the model, so the model can read images.", f.display())),
            (None, VisionSource::Off) => steps.push("Run without the vision projector (you turned image input off).".into()),
            _ => {}
        }
        warnings.extend(vision.warnings);
        if let Some(d) = &opts.draft_model {
            if !d.is_file() {
                return Err(Error::Unsupported(format!("the draft model {} does not exist", d.display())));
            }
            steps.push(format!("Use {} as the draft model for speculative decoding.", d.display()));
        }
        if opts.mtp {
            steps.push("Use the model's own multi-token-prediction blocks for speculative decoding.".into());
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

    fn gpu_binding(&self, build: &InstalledBuild, hw: &HardwareFacts) -> crate::devices::GpuBinding {
        crate::devices::bind_llama_build(build.build.backend, &build.server_exe, hw)
    }

    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        // A start that stays on the processor needs no device; any other start is tied to the probed card (listing the
        // build's devices is remembered per build file).
        let binding = if resolve(prepared, preset.id, hw).offload == Offload::CpuOnly {
            crate::devices::GpuBinding::Unneeded
        } else {
            self.gpu_binding(&prepared.build, hw)
        };
        self.launch_spec_bound(prepared, preset, hw, &binding)
    }

    fn launch_spec_preview(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchPreview {
        let mut probes = Vec::new();
        let binding = if resolve(prepared, preset.id, hw).offload == Offload::CpuOnly {
            crate::devices::GpuBinding::Unneeded
        } else if prepared.build.build.backend == Backend::Cpu || hw.launch_gpu_index().is_none() {
            // a real start runs no probe here either
            crate::devices::GpuBinding::Unneeded
        } else if prepared.build.build.backend == Backend::Vulkan {
            // the refusal is decided from the backend alone; nothing is run
            crate::devices::bind_llama_build(prepared.build.build.backend, &prepared.build.server_exe, hw)
        } else {
            // a real start lists this build's devices (`--list-devices`) to find which of them is the card the probe read. A preview
            // runs nothing, so it starts like a build whose device list did not answer: no `--device`, and it says so.
            probes.push(format!(
                "a real start lists the graphics devices of this CUDA build (`{} --list-devices`, a few seconds) to find which of them is the {} card{} Plinth read, and then starts it with `--device CUDA<n>` and CUDA_DEVICE_ORDER=PCI_BUS_ID when they match; this preview runs nothing and shows the command line without a chosen device",
                prepared.build.server_exe.display(),
                hw.gpus.len(),
                if hw.gpus.len() == 1 { "" } else { "s" }
            ));
            crate::devices::GpuBinding::Unneeded
        };
        LaunchPreview { spec: self.launch_spec_bound(prepared, preset, hw, &binding), probes }
    }
}

impl LlamaCppAdapter {
    /// [`EngineAdapter::launch_spec`] with the device binding decided: a bound CUDA start gets `--device` and the PCI bus order.
    fn launch_spec_bound(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, binding: &crate::devices::GpuBinding) -> LaunchSpec {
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
        args.extend(build_args(prepared, preset.id, hw));
        let (device_args, env) = device_args(binding);
        args.extend(device_args);
        LaunchSpec {
            engine: EngineId::LlamaCpp,
            command: prepared.build.server_exe.clone(),
            args,
            env,
            cwd: self.library.root().to_path_buf(),
            endpoint: Endpoint { port: prepared.port, health_path: "/health".into(), alias },
            files: vec![],
        }
    }
}

/// What a device binding adds to the launch: `--device CUDA<n>` and the PCI bus order, so CUDA numbers the cards the way the probe did.
fn device_args(binding: &crate::devices::GpuBinding) -> (Vec<String>, BTreeMap<String, String>) {
    match binding {
        crate::devices::GpuBinding::Device(id) => (
            vec!["--device".into(), id.clone()],
            BTreeMap::from([(crate::devices::CUDA_ORDER.0.to_string(), crate::devices::CUDA_ORDER.1.to_string())]),
        ),
        _ => (vec![], BTreeMap::new()),
    }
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
    pub offload: Offload,
    pub ple_to_cpu: bool,
    pub notes: Vec<String>,
}

const MIB: u64 = 1 << 20;

/// Rough KV-cache size for `ctx` tokens at f16, used only to leave room for it on the GPU.
/// An upper bound for hybrid models; falls back to a typical 8 KV heads x 128 when the header
/// does not say.
fn kv_estimate_mib(f: &GgufFacts, ctx: u32) -> u64 {
    let layers = f.block_count.unwrap_or(32);
    let kv_heads = f.head_count_kv.or(f.head_count).unwrap_or(8);
    let head_dim = f
        .key_length
        .or_else(|| Some(f.embedding_length? / f.head_count?))
        .unwrap_or(128);
    2 * layers * u64::from(ctx) * kv_heads * head_dim * 2 / MIB
}

pub(crate) fn resolve(p: &Prepared, preset: PresetId, hw: &HardwareFacts) -> Resolved {
    resolve_parts(&p.model, &p.options, p.build.build.backend, preset, hw)
}

/// What a launch of `model` with `o` on a build of this `backend` will do: context and offload. [`resolve`]
/// with the pieces of a [`Prepared`] taken apart, so the resource check can ask the same question before anything
/// is prepared.
pub(crate) fn resolve_parts(model: &ModelFiles, o: &LaunchOptions, backend: Backend, preset: PresetId, hw: &HardwareFacts) -> Resolved {
    let f = &model.facts;
    let (base_ctx, batch, ubatch, margin_mib, vram_cap_mib) = match preset {
        PresetId::Balanced => (4096u32, 512u32, 256u32, 512u64, None),
        PresetId::LongContext => (32768, 512, 256, 768, None),
        PresetId::LowVram => (2048, 256, 128, 256, Some(6144u64)),
    };
    let mut context = o.context.unwrap_or(base_ctx);
    let mut notes = Vec::new();
    if let Some(train) = f.context_length.and_then(|c| u32::try_from(c).ok()) {
        if context > train {
            context = train;
            notes.push(format!("The model was trained for at most {train} tokens, so the context is capped there."));
        }
    }
    let ple_to_cpu = f.has_per_layer_token_embd;

    let gpu = hw.primary_gpu();
    let cpu_only = gpu.is_none() || backend == Backend::Cpu || o.force_cpu;
    let offload = if cpu_only {
        Offload::CpuOnly
    } else if o.gpu_layers.is_some() || o.n_cpu_moe.is_some() {
        Offload::Explicit {
            gpu_layers: Some(o.gpu_layers.unwrap_or(99)),
            cpu_moe: o.n_cpu_moe.map_or(CpuMoe::None, CpuMoe::FirstLayers),
        }
    } else if gpu.and_then(|g| g.vram_free_mib).is_none() {
        // No reading of the free video memory: do not pretend that 90% of the total is free. The auto-load and the fit
        // check refuse such a start; a start a person asked for lets llama.cpp work out how much fits.
        notes.push("Plinth could not read how much video memory is free, so llama.cpp decides how much goes on the graphics card.".into());
        Offload::Explicit { gpu_layers: None, cpu_moe: CpuMoe::None }
    } else {
        let free = gpu.and_then(|g| g.vram_free_mib).expect("checked above");
        let budget = vram_cap_mib.map_or(free, |c| c.min(free));
        let reserve = 1024 + kv_estimate_mib(f, context) + margin_mib;
        let usable = budget.saturating_sub(reserve);
        let on_gpu_mib = (model.total_bytes.saturating_sub(f.ple_bytes)) / MIB;
        let layers = f.block_count;
        if on_gpu_mib <= usable {
            Offload::Explicit { gpu_layers: Some(99), cpu_moe: CpuMoe::None }
        } else if let (true, Some(n)) = (f.is_moe() && f.expert_bytes > 0, layers) {
            // Attention and shared weights stay on the GPU; experts fill what is left.
            let experts_mib = f.expert_bytes / MIB;
            let rest_mib = on_gpu_mib.saturating_sub(experts_mib);
            let per_layer = (experts_mib / n.max(1)).max(1);
            let experts_on_gpu = (usable.saturating_sub(rest_mib) / per_layer).min(n);
            let on_cpu = (n - experts_on_gpu) as u32;
            notes.push(format!(
                "Estimate: about {} MiB of video memory is usable after leaving room for the conversation memory.",
                usable
            ));
            if on_cpu as u64 >= n {
                Offload::Explicit { gpu_layers: Some(99), cpu_moe: CpuMoe::All }
            } else {
                Offload::Explicit { gpu_layers: Some(99), cpu_moe: CpuMoe::FirstLayers(on_cpu) }
            }
        } else if let Some(n) = layers {
            let per_layer = (on_gpu_mib / (n + 1)).max(1);
            let fit = (usable / per_layer).min(n + 1) as u32;
            notes.push(format!("Estimate: about {usable} MiB of video memory is usable after leaving room for the conversation memory."));
            Offload::Explicit { gpu_layers: Some(fit), cpu_moe: CpuMoe::None }
        } else {
            notes.push("The model file does not say how many layers it has, so llama.cpp decides how much goes on the graphics card.".into());
            Offload::Explicit { gpu_layers: None, cpu_moe: CpuMoe::None }
        }
    };
    Resolved { context, batch, ubatch, offload, ple_to_cpu, notes }
}

fn build_args(p: &Prepared, preset: PresetId, hw: &HardwareFacts) -> Vec<String> {
    let r = resolve(p, preset, hw);
    let mut a: Vec<String> = vec![
        "-c".into(),
        r.context.to_string(),
        "-np".into(),
        "1".into(),
        "-b".into(),
        r.batch.to_string(),
        "-ub".into(),
        r.ubatch.to_string(),
    ];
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
        if forced_cpu {
            a.push("--no-mmproj-offload".into());
        }
    }
    let mut spec: Vec<&str> = Vec::new();
    if let Some(d) = p.artifacts.get("draft") {
        a.extend(["-md".into(), d.to_string_lossy().into_owned()]);
        if r.offload != Offload::CpuOnly {
            a.extend(["-ngld".into(), "99".into()]);
        } else if forced_cpu {
            a.extend(["-ngld".into(), "0".into()]);
        }
        spec.push("draft-simple");
    }
    if p.options.mtp {
        spec.push("draft-mtp");
    }
    if !spec.is_empty() {
        a.extend(["--spec-type".into(), spec.join(",")]);
    }
    a.push("--no-webui".into());
    a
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
        let (a, e) = device_args(&GpuBinding::Device("CUDA1".into()));
        assert_eq!(a, ["--device", "CUDA1"]);
        assert_eq!(e.get("CUDA_DEVICE_ORDER").map(String::as_str), Some("PCI_BUS_ID"));
        for none in [GpuBinding::Unneeded, GpuBinding::Unmappable("x".into())] {
            let (a, e) = device_args(&none);
            assert!(a.is_empty() && e.is_empty());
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
}
