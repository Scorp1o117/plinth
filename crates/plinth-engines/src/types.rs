//! Types shared by every engine adapter. All of them derive `Serialize` because they reach the UI.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::gguf::{self, GgufFacts};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineId {
    LlamaCpp,
    Strata,
    Polystrata,
    Basalt,
}

impl EngineId {
    pub const ALL: [EngineId; 4] = [EngineId::LlamaCpp, EngineId::Strata, EngineId::Polystrata, EngineId::Basalt];

    pub fn for_native_pack(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("strata") { Some(Self::Strata) }
        else if ext.eq_ignore_ascii_case("basalt") { Some(Self::Basalt) }
        else { None }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            EngineId::LlamaCpp => "llama_cpp",
            EngineId::Strata => "strata",
            EngineId::Polystrata => "polystrata",
            EngineId::Basalt => "basalt",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EngineId::LlamaCpp => "llama.cpp",
            EngineId::Strata => "Strata",
            EngineId::Polystrata => "PolyStrata",
            EngineId::Basalt => "Basalt",
        }
    }
}

impl fmt::Display for EngineId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EngineId {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s.to_ascii_lowercase().replace(['-', '.'], "_").as_str() {
            "llama_cpp" | "llama" | "llamacpp" => Ok(EngineId::LlamaCpp),
            "strata" => Ok(EngineId::Strata),
            "polystrata" => Ok(EngineId::Polystrata),
            "basalt" => Ok(EngineId::Basalt),
            other => Err(format!("unknown engine {other:?}; expected llama_cpp, strata, polystrata or basalt")),
        }
    }
}

/// Which compute backend a build was compiled for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Backend {
    Cpu,
    Vulkan,
    Cuda12,
    Cuda13,
    /// AMD Radeon on HIP, the RDNA 1 family (`gfx101x`). PolyStrata ships this package; Strata does not.
    HipRdna1,
    /// AMD Radeon on HIP, the RDNA 2 family (`gfx103x`): RX 6000.
    HipRdna2,
    /// AMD Radeon on HIP, the RDNA 3 family (`gfx11xx`): RX 7000, the 780M and Ryzen AI Max (Strix Halo).
    HipRdna3,
    /// AMD Radeon on HIP, the RDNA 4 family (`gfx120x`): RX 9000 and the Radeon AI PRO R9700.
    HipRdna4,
    /// AMD integrated Radeon on HIP: PolyStrata's `hip-igpu` package for cards without a family package.
    HipIgpu,
    /// Intel Arc on SYCL (oneAPI).
    Sycl,
}

impl Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Backend::Cpu => "cpu",
            Backend::Vulkan => "vulkan",
            Backend::Cuda12 => "cuda12",
            Backend::Cuda13 => "cuda13",
            Backend::HipRdna1 => "hip_rdna1",
            Backend::HipRdna2 => "hip_rdna2",
            Backend::HipRdna3 => "hip_rdna3",
            Backend::HipRdna4 => "hip_rdna4",
            Backend::HipIgpu => "hip_igpu",
            Backend::Sycl => "sycl",
        }
    }
    /// Plain-language name for the UI.
    pub fn label(self) -> &'static str {
        match self {
            Backend::Cpu => "CPU only (slowest)",
            Backend::Vulkan => "Vulkan graphics card",
            Backend::Cuda12 => "NVIDIA CUDA 12",
            Backend::Cuda13 => "NVIDIA CUDA 13",
            Backend::HipRdna1 => "AMD Radeon (RDNA 1, HIP)",
            Backend::HipRdna2 => "AMD Radeon (RDNA 2, HIP)",
            Backend::HipRdna3 => "AMD Radeon (RDNA 3, HIP)",
            Backend::HipRdna4 => "AMD Radeon (RDNA 4, HIP)",
            Backend::HipIgpu => "AMD integrated Radeon (HIP)",
            Backend::Sycl => "Intel Arc (SYCL)",
        }
    }
    /// The AMD HIP backend of a `gfx` target, when that target's family has a package.
    pub fn hip_of_gfx(gfx: &str) -> Option<Backend> {
        let g = gfx.trim().to_ascii_lowercase();
        let n = g.strip_prefix("gfx")?;
        match n.get(..3)? {
            // gfx101x: Navi 10/12/14
            "101" => Some(Backend::HipRdna1),
            // gfx103x: Navi 21/22/23/24
            "103" => Some(Backend::HipRdna2),
            // gfx110x / gfx115x: Navi 31/32/33, the 780M/890M iGPUs and Strix Halo
            "110" | "115" => Some(Backend::HipRdna3),
            // gfx120x: Navi 48/44
            "120" => Some(Backend::HipRdna4),
            _ => None,
        }
    }
    /// A HIP backend (AMD) rather than CUDA, Vulkan, SYCL or CPU.
    pub fn is_hip(self) -> bool {
        matches!(self, Backend::HipRdna1 | Backend::HipRdna2 | Backend::HipRdna3 | Backend::HipRdna4 | Backend::HipIgpu)
    }
    /// A CUDA backend (NVIDIA).
    pub fn is_cuda(self) -> bool {
        matches!(self, Backend::Cuda12 | Backend::Cuda13)
    }
    /// Device lists for these backends contain only cards from one vendor.
    pub fn gpu_vendor(self) -> Option<crate::hardware::GpuVendor> {
        use crate::hardware::GpuVendor;
        match self {
            Backend::Cuda12 | Backend::Cuda13 => Some(GpuVendor::Nvidia),
            Backend::Sycl => Some(GpuVendor::Intel),
            backend if backend.is_hip() => Some(GpuVendor::Amd),
            _ => None,
        }
    }
    /// Higher is preferred when several installed builds could serve the same model.
    pub fn rank(self) -> u8 {
        match self {
            Backend::Cpu => 0,
            Backend::Vulkan => 1,
            // A HIP, SYCL or CUDA package is picked by the card, never by rank; the numbers only keep the order stable.
            Backend::Sycl => 2,
            Backend::HipRdna1 => 2,
            Backend::HipIgpu => 2,
            Backend::HipRdna2 => 3,
            Backend::HipRdna3 => 4,
            Backend::HipRdna4 => 5,
            Backend::Cuda12 => 6,
            Backend::Cuda13 => 7,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SupportLevel {
    /// Plinth would pick this engine on this PC.
    Recommended,
    /// Runs, but not the best match.
    Works,
    /// Runs with a clear penalty (for example CPU only).
    Limited,
    Unsupported,
}

/// How well an engine fits this PC, with reasons a beginner can read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Support {
    pub level: SupportLevel,
    pub reasons: Vec<String>,
    /// Model-scope warnings: the file set is outside the one this engine was verified with. They do not
    /// change the level; the engine is still offered and decides at start whether it can run the model.
    #[serde(default)]
    pub warnings: Vec<String>,
}

/// A build of an engine that already exists on disk and was found without changing anything.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FoundBuild {
    pub engine: EngineId,
    /// Engine's own version tag, for example `b12971`.
    pub version: String,
    pub backend: Backend,
    pub root: PathBuf,
    pub server_exe: PathBuf,
    pub commit: Option<String>,
    /// Where it was found, in words ("already installed in the library", "folder you added").
    pub origin: String,
    pub size_bytes: u64,
    /// Parts of the build found next to or near the executable (Python, control server, CUDA
    /// runtime, converter). See [`InstalledBuild::components`].
    #[serde(default)]
    pub components: BTreeMap<String, PathBuf>,
    /// How the folder was recognised, in one line a person can check: a receipt Plinth verified, or the executable's
    /// published SHA-256 / `basalt --version` answer (issue #61). A download Plinth checks itself is never recognised by
    /// this route. Absent in scans from before the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recognition: Option<String>,
    /// What `import` still needs that the scan did not find (a Python interpreter, a control folder, a converter), in
    /// words. Empty when the build can be imported as found. Shown instead of silently hiding a build Plinth cannot use.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
}

/// A build Plinth can install: engine version plus the variant picked for the hardware.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BuildRef {
    pub engine: EngineId,
    pub version: String,
    pub backend: Backend,
}

impl BuildRef {
    /// Folder name inside `<library>/engines/<engine>/`.
    pub fn dir_name(&self) -> String {
        format!("{}-{}", self.version, self.backend.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InstallMode {
    /// Files downloaded, checked against a pinned SHA-256 and unpacked.
    Downloaded,
    /// Existing files hardlinked into the library: same bytes, no extra disk.
    Hardlinked,
    /// Existing files used in place (different volume); nothing is copied or moved.
    Referenced,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InstalledBuild {
    pub build: BuildRef,
    /// The library folder holding `engine.json`.
    pub root: PathBuf,
    /// Folder the executable and its DLLs live in (equals `root` unless `Referenced`).
    pub bin_dir: PathBuf,
    pub server_exe: PathBuf,
    pub mode: InstallMode,
    pub commit: Option<String>,
    /// Other parts of the build that are not the main executable: the Python interpreter and
    /// control server of Strata/PolyStrata, the CUDA runtime folder, the converter folder.
    /// Keys are stable names (`python`, `control_dir`, `runtime_dir`, ...).
    #[serde(default)]
    pub components: BTreeMap<String, PathBuf>,
}

/// A local model: one GGUF file or all parts of a split GGUF.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelFiles {
    /// Display name and default API alias, without the `-0000N-of-0000M` suffix.
    pub name: String,
    /// All parts in order. `shards[0]` is the one passed to the engine.
    pub shards: Vec<PathBuf>,
    pub total_bytes: u64,
    pub facts: GgufFacts,
    /// Files that belong to the model but are not weights, for example the tokenizer files of a
    /// Strata native pack. Empty for GGUF models.
    #[serde(default)]
    pub companions: Vec<PathBuf>,
}

impl ModelFiles {
    /// Opens a GGUF (or the first/any part of a split GGUF), finds the other parts next to it and
    /// reads the headers. Files are only read.
    pub fn from_gguf(path: &Path) -> Result<Self> {
        let meta = std::fs::metadata(path).at(path)?;
        if !meta.is_file() {
            return Err(Error::NotGguf { path: path.to_path_buf(), reason: "it is not a file".into() });
        }
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        let dir = path.parent().unwrap_or(Path::new("."));
        let (stem, shards) = match split_name(&file_name) {
            Some((stem, _no, count)) => {
                let mut v = Vec::new();
                for i in 1..=count {
                    let p = dir.join(format!("{stem}-{i:05}-of-{count:05}.gguf"));
                    if !p.is_file() {
                        return Err(Error::ShardMissing {
                            expected: count,
                            missing: p.file_name().unwrap().to_string_lossy().into_owned(),
                        });
                    }
                    v.push(p);
                }
                (stem, v)
            }
            None => (file_name.trim_end_matches(".gguf").to_string(), vec![path.to_path_buf()]),
        };
        let mut facts = gguf::read_facts(&shards[0])?;
        let mut total = 0u64;
        for (i, s) in shards.iter().enumerate() {
            total += std::fs::metadata(s).at(s)?.len();
            if i > 0 {
                // later parts hold more tensors; only their names matter
                let f = gguf::read_facts(s)?;
                facts.has_per_layer_token_embd |= f.has_per_layer_token_embd;
                facts.tensor_count += f.tensor_count;
                facts.data_bytes += f.data_bytes;
                facts.ple_bytes += f.ple_bytes;
                facts.expert_bytes += f.expert_bytes;
            }
        }
        Ok(Self { name: stem, shards, total_bytes: total, facts, companions: Vec::new() })
    }

    /// Opens a model by what its file is: a `.strata` native pack, the published `.basalt` Basalt pack, or a GGUF. One constructor
    /// for the gateway, the adapters and the desktop, so a registered native pack is never parsed as a GGUF.
    pub fn open(path: &Path) -> Result<Self> {
        match EngineId::for_native_pack(path) {
            Some(EngineId::Strata) => crate::strata::native_model(path),
            Some(EngineId::Basalt) => crate::basalt::native_pack::model_files(path),
            _ => Self::from_gguf(path),
        }
    }

    pub fn first(&self) -> &Path {
        &self.shards[0]
    }
}

/// `name-00001-of-00002.gguf` -> (`name`, 1, 2)
fn split_name(file: &str) -> Option<(String, u32, u32)> {
    let base = file.strip_suffix(".gguf")?;
    let (rest, count) = base.rsplit_once("-of-")?;
    let (stem, no) = rest.rsplit_once('-')?;
    if no.len() != 5 || count.len() != 5 {
        return None;
    }
    Some((stem.to_string(), no.parse().ok()?, count.parse().ok()?))
}

/// What the user can change per run. Everything is optional; presets fill the gaps.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LaunchOptions {
    /// Name clients use in the `model` field. Defaults to the model name.
    pub alias: Option<String>,
    pub context: Option<u32>,
    /// Explicit number of layers on the GPU. Unset lets llama.cpp fit the model to free VRAM.
    pub gpu_layers: Option<u32>,
    /// Keep the experts of the first N layers on the CPU (mixture-of-experts models).
    pub n_cpu_moe: Option<u32>,
    /// Serve embeddings instead of chat.
    pub embedding: bool,
    /// Pin a specific installed build. Default: the best installed one.
    pub build: Option<BuildRef>,
    /// The vision projector (llama.cpp `--mmproj`). Unset: automatic, an `mmproj*.gguf` in the model's own
    /// folder is used when there is one. See [`MmprojChoice`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmproj: Option<MmprojChoice>,
    /// A separate draft model for speculative decoding (llama.cpp `-md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft_model: Option<PathBuf>,
    /// Use the multi-token-prediction blocks stored in the model file for speculative decoding.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mtp: bool,
    /// Keep every part of this launch off the graphics card even on a GPU build: `-ngl 0`, the draft model with `-ngld 0`,
    /// the vision projector with `--no-mmproj-offload`. Set by auto-load when the approved estimate is the processor plan,
    /// so the plan that was approved is the plan that runs. Never saved with a model's launch.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_cpu: bool,
    /// Tuning the user set. Every field is optional; an empty one means Plinth's own default for the engine.
    #[serde(flatten)]
    pub tuning: Tuning,
}

/// The precision of the conversation memory (the KV cache). llama.cpp takes it as `--cache-type-k/v`, the Strata engines as
/// `--kv` (`f16` is `fp16`, `q8_0` is `int8`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CacheType {
    #[serde(rename = "f16")]
    F16,
    #[serde(rename = "q8_0")]
    Q8_0,
    #[serde(rename = "q4_0")]
    Q4_0,
}

impl CacheType {
    pub fn as_str(self) -> &'static str {
        match self {
            CacheType::F16 => "f16",
            CacheType::Q8_0 => "q8_0",
            CacheType::Q4_0 => "q4_0",
        }
    }

    /// Bytes per cached element (the same figures the hub estimator uses).
    pub fn bytes_per_element(self) -> f64 {
        match self {
            CacheType::F16 => 2.0,
            CacheType::Q8_0 => 34.0 / 32.0,
            CacheType::Q4_0 => 18.0 / 32.0,
        }
    }

    /// The word the Strata engines' `--kv` takes for it.
    pub fn strata_word(self) -> &'static str {
        match self {
            CacheType::F16 => "fp16",
            CacheType::Q8_0 => "int8",
            CacheType::Q4_0 => "q4_0",
        }
    }
}

impl FromStr for CacheType {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "f16" | "fp16" => Ok(CacheType::F16),
            "q8_0" | "int8" => Ok(CacheType::Q8_0),
            "q4_0" => Ok(CacheType::Q4_0),
            other => Err(format!("unknown cache type {other:?}; use f16, q8_0 or q4_0")),
        }
    }
}

/// Engine tuning a person can set per model (a launch profile keeps the same fields). `None` is "Plinth's default": what the
/// engine gets then is decided by Plinth from the PC (see each adapter), never a fixed number from a past test run.
/// Which fields an engine takes is [`Tuning::supported`]; a field the engine has no option for is ignored with a plan warning.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tuning {
    /// Precision of the conversation memory (llama.cpp `--cache-type-k/v`, Strata and PolyStrata `--kv`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_type: Option<CacheType>,
    /// Flash Attention on or off (llama.cpp `-fa`). Unset leaves it to llama.cpp (auto).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flash_attn: Option<bool>,
    /// Tokens processed together (llama.cpp `-b`; `-ub` follows when it is smaller).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<u32>,
    /// CPU threads (llama.cpp `-t`, PolyStrata and the Strata GGUF route `--threads`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
    /// Requests served at once (llama.cpp `-np`); the context is shared between them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<u32>,
    /// GiB of the model the Strata GGUF route keeps in RAM (`--ram-keep-gib`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_keep_gib: Option<u32>,
    /// MiB of video memory Strata and PolyStrata leave free (`--vram-reserve`, `--vram-reserve-mib`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_reserve_mib: Option<u32>,
    /// Strata GGUF route `--pool-workers`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pool_workers: Option<u32>,
    /// Strata GGUF route `--prefill`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefill: Option<u32>,
    /// MiB of RAM for the conversation cache (`--conversation-cache-mib`, Strata GGUF route and PolyStrata).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_cache_mib: Option<u32>,
    /// Keep the vision projector in system memory (llama.cpp `--no-mmproj-offload`), on its own: the model's own layers may still
    /// go to the card (`-ngl`), so this is a different choice from [`LaunchOptions::force_cpu`]. Unset leaves it to Plinth's own
    /// rule: a launch that has to stay on the processor keeps the projector there too, and every other launch lets the projector
    /// go to the card with the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projector_on_cpu: Option<bool>,
}

impl Tuning {
    pub fn is_empty(&self) -> bool {
        *self == Tuning::default()
    }

    /// Every field `other` sets replaces this one's; a field it leaves empty keeps what this one had. A request that names some
    /// tuning (the Studio's parameters, a fit question) says nothing about the fields it leaves out, and the saved profile's
    /// value for those stays: an empty value is Plinth's default, never "unset it".
    pub fn merge_from(&mut self, other: &Tuning) {
        fn keep<T: Copy>(a: &mut Option<T>, b: Option<T>) {
            if b.is_some() {
                *a = b;
            }
        }
        keep(&mut self.cache_type, other.cache_type);
        keep(&mut self.flash_attn, other.flash_attn);
        keep(&mut self.batch, other.batch);
        keep(&mut self.threads, other.threads);
        keep(&mut self.parallel, other.parallel);
        keep(&mut self.ram_keep_gib, other.ram_keep_gib);
        keep(&mut self.vram_reserve_mib, other.vram_reserve_mib);
        keep(&mut self.pool_workers, other.pool_workers);
        keep(&mut self.prefill, other.prefill);
        keep(&mut self.conversation_cache_mib, other.conversation_cache_mib);
        keep(&mut self.projector_on_cpu, other.projector_on_cpu);
    }

    /// The names of the fields set, in the order of the struct.
    pub fn set_fields(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.cache_type.is_some() {
            v.push("cache_type");
        }
        if self.flash_attn.is_some() {
            v.push("flash_attn");
        }
        if self.batch.is_some() {
            v.push("batch");
        }
        if self.threads.is_some() {
            v.push("threads");
        }
        if self.parallel.is_some() {
            v.push("parallel");
        }
        if self.ram_keep_gib.is_some() {
            v.push("ram_keep_gib");
        }
        if self.vram_reserve_mib.is_some() {
            v.push("vram_reserve_mib");
        }
        if self.pool_workers.is_some() {
            v.push("pool_workers");
        }
        if self.prefill.is_some() {
            v.push("prefill");
        }
        if self.conversation_cache_mib.is_some() {
            v.push("conversation_cache_mib");
        }
        if self.projector_on_cpu.is_some() {
            v.push("projector_on_cpu");
        }
        v
    }

    /// The fields an engine has an option for. `strata_native` is the Strata route of a `.strata` pack, whose engine program
    /// (`strata-q4-lite`) takes `--kv` and `--vram-reserve` and ignores the rest of what the GGUF route takes: its own serve
    /// path lists `--threads`, `--conversation-cache-mib` and `--ple-io` as ignored (`strata_control/qwen4_family.py`). Basalt
    /// picks all of these itself and takes none.
    pub fn supported(engine: EngineId, strata_native: bool) -> &'static [&'static str] {
        match (engine, strata_native) {
            (EngineId::LlamaCpp, _) => &["cache_type", "flash_attn", "batch", "threads", "parallel", "projector_on_cpu"],
            (EngineId::Strata, true) => &["cache_type", "vram_reserve_mib"],
            (EngineId::Strata, false) => &["cache_type", "vram_reserve_mib", "ram_keep_gib", "pool_workers", "prefill", "conversation_cache_mib"],
            (EngineId::Polystrata, _) => &["cache_type", "threads", "vram_reserve_mib", "conversation_cache_mib"],
            (EngineId::Basalt, _) => &[],
        }
    }

    /// The fields that are set and that `engine` has no option for.
    pub fn ignored_by(&self, engine: EngineId, strata_native: bool) -> Vec<&'static str> {
        let ok = Self::supported(engine, strata_native);
        self.set_fields().into_iter().filter(|f| !ok.contains(f)).collect()
    }

    /// A plan warning for the fields set that `engine` ignores, or `None`.
    pub fn ignored_warning(&self, engine: EngineId, strata_native: bool) -> Option<String> {
        let ignored = self.ignored_by(engine, strata_native);
        (!ignored.is_empty()).then(|| format!("{} has no option for {}, so {} not used.", engine.label(), ignored.join(", "), if ignored.len() == 1 { "it is" } else { "they are" }))
    }

    /// The rules a saved profile's tuning must meet; the message names the field.
    pub fn validate(&self) -> std::result::Result<(), String> {
        let ranges: [(&str, Option<u32>, u32, u32); 8] = [
            ("batch", self.batch, 1, 65_536),
            ("threads", self.threads, 1, 1024),
            ("parallel", self.parallel, 1, 64),
            ("ram_keep_gib", self.ram_keep_gib, 1, 1024),
            ("vram_reserve_mib", self.vram_reserve_mib, 0, 1_048_576),
            ("pool_workers", self.pool_workers, 0, 1024),
            ("prefill", self.prefill, 1, 1_048_576),
            ("conversation_cache_mib", self.conversation_cache_mib, 0, 1_048_576),
        ];
        for (name, value, lo, hi) in ranges {
            if let Some(n) = value {
                if n < lo || n > hi {
                    return Err(format!("{name} must be between {lo} and {hi}"));
                }
            }
        }
        Ok(())
    }
}

/// What to do about a vision projector, when not left to the automatic choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MmprojChoice {
    /// No projector: the model runs as a text model.
    Off,
    /// This projector file (it may live anywhere, for example one shared by several fine-tunes).
    File(PathBuf),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresetId {
    Balanced,
    LongContext,
    LowVram,
}

impl PresetId {
    pub const ALL: [PresetId; 3] = [PresetId::Balanced, PresetId::LongContext, PresetId::LowVram];
    pub fn as_str(self) -> &'static str {
        match self {
            PresetId::Balanced => "balanced",
            PresetId::LongContext => "long_context",
            PresetId::LowVram => "low_vram",
        }
    }
}

impl FromStr for PresetId {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s.to_ascii_lowercase().replace('-', "_").as_str() {
            "balanced" => Ok(PresetId::Balanced),
            "long_context" | "long" => Ok(PresetId::LongContext),
            "low_vram" | "low" => Ok(PresetId::LowVram),
            o => Err(format!("unknown preset {o:?}; expected balanced, long_context or low_vram")),
        }
    }
}

/// A named bundle of settings with a plain-language description.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Preset {
    pub id: PresetId,
    pub label: String,
    pub summary: String,
}

/// What preparing a model for an engine will do, before it does it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrepPlan {
    pub engine: EngineId,
    pub model: ModelFiles,
    pub options: LaunchOptions,
    pub build: InstalledBuild,
    /// Human-readable steps ("use both model files in place", ...).
    pub steps: Vec<String>,
    /// Extra disk the preparation needs. Zero when the engine reads the GGUF in place.
    pub extra_disk_bytes: u64,
    pub warnings: Vec<String>,
    /// Set when preparation converts the model into derived files (Strata GGUF route, PolyStrata
    /// tokenizer, Basalt pack): where they go and what is still to do.
    #[serde(default)]
    pub derived: Option<DerivedPlan>,
    /// The most the conversion may have written in its work folder, in bytes, earlier runs included: what the user approved,
    /// set by the caller after `plan` (see [`crate::convert::WriteLimits`]). `None`: no approved amount to hold it to (the free
    /// space reserve and `PLINTH_MAX_NEW_BYTES` still apply).
    #[serde(default)]
    pub write_cap: Option<u64>,
    /// The identity of the model files this plan was made for, by their content, when the engine converts from them (Strata
    /// GGUF route, PolyStrata, Basalt). `prepare` compares it with the files it is about to read and refuses when they differ
    /// ([`Code::PlanInputChanged`](plinth_core::msg::Code::PlanInputChanged)); a plan whose files have not been hashed yet is
    /// a preview, and `prepare` refuses it until [`EngineAdapter::resolve_inputs`](crate::adapter::EngineAdapter::resolve_inputs)
    /// has hashed them. `None` for engines that read the files as they are.
    #[serde(default)]
    pub input_identity: Option<InputIdentity>,
    /// The native `.basalt` pack this plan will use instead of converting (Basalt, Qwen4-35B-A3B): the published NVFP4 pack in
    /// the library. `prepare` hashes it once when its record is missing and refuses another file; `None` when the plan converts.
    #[serde(default)]
    pub native_pack: Option<std::path::PathBuf>,
}

/// The identity of a model's input files at one moment: one id for all of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputIdentity {
    /// The SHA-256 of the files' content digests (in their order) once every file has been hashed; before that a preview made
    /// of each file's path, size and modification time. The two forms never equal each other.
    pub id: String,
    /// True when `id` is made of content digests.
    pub hashed: bool,
}

impl InputIdentity {
    /// Can the user approve a plan made for these files? Only an identity of content can be approved: a preview (path, size and
    /// time) says which file a path had, not which file it is, so a plan that has only a preview is read first (see
    /// [`EngineAdapter::resolve_inputs`](crate::adapter::EngineAdapter::resolve_inputs)) and approved after.
    pub fn approvable(&self) -> bool {
        self.hashed
    }

    /// Are `now` the files `self` was approved for? Both must be identities of content, and the same one. A preview on either
    /// side is never "the same": it cannot tell a replaced file from the file that was approved.
    pub fn same_inputs(&self, now: &InputIdentity) -> bool {
        self.hashed && now.hashed && self.id == now.id
    }
}

/// The derived files one preparation makes, before it makes them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DerivedPlan {
    /// `<library>/derived/<engine>/<kind>-<fingerprint[..16]>`
    pub dir: PathBuf,
    /// The `plinth-core` fingerprint of the inputs (full hex).
    pub fingerprint: String,
    /// `ready`, `missing` (will be converted) or `stale` (the folder no longer matches its inputs).
    pub state: String,
    /// Disk the conversion needs (output size, without the safety margin).
    pub needs_bytes: u64,
    /// Whether `needs_bytes` is the exact size of what the conversion writes. Only the verified file set has exact sizes; for
    /// any other file it is a conservative estimate (an upper bound worked out from the file's own tensors).
    #[serde(default)]
    pub write_exact: bool,
    /// What an earlier, interrupted run already left in the work folder (finished steps and their files). It counts toward the
    /// write cap of the next run.
    #[serde(default)]
    pub written_bytes: u64,
    /// Free bytes on the library drive when the plan was made.
    pub free_bytes: Option<u64>,
    /// What will run, in order, in words.
    pub conversion_steps: Vec<String>,
}

impl DerivedPlan {
    /// Is there work for the preparation? The folder's state and the steps left decide, never the size: a pack that was checked
    /// under an older rule keeps its body and needs 0 new bytes, and its checks still have to run (`missing`, with the steps in
    /// [`conversion_steps`](Self::conversion_steps)). `stale` has work too: the preparation refuses it with that reason. The byte
    /// estimate only feeds the write cap and the text.
    pub fn work_left(&self) -> bool {
        self.state != "ready"
    }
}

/// A model ready to launch. `fingerprint` changes when any input that affects the launch changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prepared {
    pub engine: EngineId,
    pub model: ModelFiles,
    pub options: LaunchOptions,
    pub build: InstalledBuild,
    /// Free loopback port chosen for the backend process.
    pub port: u16,
    /// For engines with derived files this is the `plinth-core` build-stamp fingerprint of those
    /// files; for engines that read the model in place it is a hash over the launch inputs.
    pub fingerprint: String,
    /// Prepared files the launch uses (for example `trunk`, `pack`, `tokenizer`), by name.
    #[serde(default)]
    pub artifacts: BTreeMap<String, PathBuf>,
}

/// Where a started engine can be reached and how to tell it is ready.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Endpoint {
    pub port: u16,
    pub health_path: String,
    /// The name clients can use in the `model` field.
    pub alias: String,
}

/// A full command line the user can view, copy and export as `.bat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchSpec {
    pub engine: EngineId,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: PathBuf,
    pub endpoint: Endpoint,
    /// Small files the engine needs next to its command line (for example the JSON run config of
    /// the Strata control server). The supervisor writes them into the run folder before the
    /// start. `args`, `env`, `cwd` and the file contents may contain [`RUN_DIR`], which becomes the
    /// run folder's path.
    #[serde(default)]
    pub files: Vec<SpecFile>,
}

/// The command line of a launch for a preview (`plinth run --dry-run`), and what a real start would find out by running the
/// engine's own program to build it ([`EngineAdapter::launch_spec_preview`](crate::adapter::EngineAdapter::launch_spec_preview)).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchPreview {
    /// The command line, `.bat` and files a start would use, decided without running a program.
    pub spec: LaunchSpec,
    /// What a real start probes by running the engine's program (for example the device list of a CUDA build), in words: a
    /// preview decides without it, and says what it therefore did not decide.
    #[serde(default)]
    pub probes: Vec<String>,
}

/// Placeholder for the run folder inside a [`LaunchSpec`]; replaced by [`LaunchSpec::resolve`].
pub const RUN_DIR: &str = "{run_dir}";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpecFile {
    /// File name inside the run folder.
    pub name: String,
    pub contents: String,
}

impl LaunchSpec {
    /// A copy with [`RUN_DIR`] replaced by `run_dir` everywhere it can appear.
    pub fn resolve(&self, run_dir: &Path) -> LaunchSpec {
        let dir = run_dir.to_string_lossy().into_owned();
        let sub = |s: &str| s.replace(RUN_DIR, &dir);
        LaunchSpec {
            engine: self.engine,
            command: PathBuf::from(sub(&self.command.to_string_lossy())),
            args: self.args.iter().map(|a| sub(a)).collect(),
            env: self.env.iter().map(|(k, v)| (k.clone(), sub(v))).collect(),
            cwd: PathBuf::from(sub(&self.cwd.to_string_lossy())),
            endpoint: self.endpoint.clone(),
            // Inside a .json file a path needs its backslashes doubled.
            files: self
                .files
                .iter()
                .map(|f| SpecFile {
                    name: f.name.clone(),
                    contents: if f.name.ends_with(".json") {
                        f.contents.replace(RUN_DIR, &dir.replace('\\', "\\\\"))
                    } else {
                        f.contents.replace(RUN_DIR, &dir)
                    },
                })
                .collect(),
        }
    }

    /// The command line as a single string, quoted for `cmd.exe`.
    pub fn command_line(&self) -> String {
        let mut s = quote_cmd(&self.command.to_string_lossy());
        for a in &self.args {
            s.push(' ');
            s.push_str(&quote_cmd(a));
        }
        s
    }

    /// A `.bat` that reproduces the launch.
    pub fn to_bat(&self) -> String {
        let mut out = String::from("@echo off\r\n");
        out.push_str(&format!("rem Plinth launch: {} on port {}\r\n", self.engine.label(), self.endpoint.port));
        out.push_str(&format!("cd /d {}\r\n", quote_cmd(&self.cwd.to_string_lossy())));
        for (k, v) in &self.env {
            out.push_str(&format!("set \"{}={}\"\r\n", k, v.replace('%', "%%")));
        }
        out.push_str(&self.command_line());
        out.push_str("\r\n");
        out
    }
}

/// Quotes one argument for `cmd.exe` / the MSVC argv parser. Plain words pass through unchanged.
fn quote_cmd(a: &str) -> String {
    let plain = !a.is_empty()
        && a.chars().all(|c| c.is_ascii_alphanumeric() || "-_.:/\\=,+@".contains(c));
    if plain {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0usize;
    for c in a.chars() {
        match c {
            '\\' => {
                backslashes += 1;
                out.push('\\');
            }
            '"' => {
                out.push_str(&"\\".repeat(backslashes));
                out.push_str("\\\"");
                backslashes = 0;
            }
            '%' => {
                out.push_str("%%");
                backslashes = 0;
            }
            c => {
                backslashes = 0;
                out.push(c);
            }
        }
    }
    out.push_str(&"\\".repeat(backslashes));
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::testutil::Builder;

    #[test]
    fn a_partial_tuning_changes_only_the_fields_it_names() {
        let saved = Tuning { cache_type: Some(CacheType::F16), flash_attn: Some(true), batch: Some(512), threads: Some(8), ..Default::default() };
        let mut t = saved.clone();
        t.merge_from(&Tuning { cache_type: Some(CacheType::Q8_0), ..Default::default() });
        assert_eq!((t.cache_type, t.flash_attn, t.batch, t.threads), (Some(CacheType::Q8_0), Some(true), Some(512), Some(8)));
        // an empty request changes nothing (an empty value is Plinth's default, never "unset the profile's")
        t.merge_from(&Tuning::default());
        assert_eq!(t, Tuning { cache_type: Some(CacheType::Q8_0), ..saved });
        // and every field can be replaced
        t.merge_from(&Tuning { flash_attn: Some(false), batch: Some(1024), threads: Some(6), parallel: Some(2), ram_keep_gib: Some(3), vram_reserve_mib: Some(0), pool_workers: Some(1), prefill: Some(512), conversation_cache_mib: Some(2048), ..Default::default() });
        assert_eq!((t.flash_attn, t.batch, t.threads, t.parallel, t.ram_keep_gib, t.vram_reserve_mib, t.pool_workers, t.prefill, t.conversation_cache_mib), (Some(false), Some(1024), Some(6), Some(2), Some(3), Some(0), Some(1), Some(512), Some(2048)));
    }

    #[test]
    fn engine_ids_parse() {
        assert_eq!("llama.cpp".parse::<EngineId>().unwrap(), EngineId::LlamaCpp);
        assert_eq!("llama_cpp".parse::<EngineId>().unwrap(), EngineId::LlamaCpp);
        assert!("nope".parse::<EngineId>().is_err());
    }

    #[test]
    fn split_names() {
        let (stem, no, n) = split_name("Qwen-UD-Q4_K_XL-00002-of-00003.gguf").unwrap();
        assert_eq!((stem.as_str(), no, n), ("Qwen-UD-Q4_K_XL", 2, 3));
        assert!(split_name("plain.gguf").is_none());
    }

    #[test]
    fn quoting_for_cmd() {
        assert_eq!(quote_cmd("--port"), "--port");
        assert_eq!(quote_cmd(r"D:\a b\c.gguf"), r#""D:\a b\c.gguf""#);
        assert_eq!(quote_cmd(r"D:\dir with space\"), r#""D:\dir with space\\""#);
        assert_eq!(quote_cmd("a\"b"), "\"a\\\"b\"");
        assert_eq!(quote_cmd("100%"), "\"100%%\"");
    }

    #[test]
    fn bat_has_cwd_env_and_command() {
        let spec = LaunchSpec {
            engine: EngineId::LlamaCpp,
            command: PathBuf::from(r"D:\lib\llama-server.exe"),
            args: vec!["-m".into(), r"D:\my models\a.gguf".into()],
            env: [("FOO".to_string(), "50%".to_string())].into(),
            cwd: PathBuf::from(r"D:\lib"),
            endpoint: Endpoint { port: 1234, health_path: "/health".into(), alias: "a".into() },
            files: vec![],
        };
        let bat = spec.to_bat();
        assert!(bat.contains("cd /d D:\\lib\r\n"));
        assert!(bat.contains("set \"FOO=50%%\""));
        assert!(bat.contains(r#"D:\lib\llama-server.exe -m "D:\my models\a.gguf""#));
    }

    #[test]
    fn model_files_finds_all_shards_and_reads_headers() {
        let dir = tempfile::tempdir().unwrap();
        let a = Builder::new().str("general.architecture", "llama").u32("llama.block_count", 4).tensor("blk.0.w").build();
        let b = Builder::new().str("general.architecture", "llama").tensor("per_layer_token_embd.weight").build();
        std::fs::write(dir.path().join("m-00001-of-00002.gguf"), &a).unwrap();
        // pass the second part: the first one is still used as entry point
        assert!(matches!(
            ModelFiles::from_gguf(&dir.path().join("m-00001-of-00002.gguf")),
            Err(Error::ShardMissing { .. })
        ));
        std::fs::write(dir.path().join("m-00002-of-00002.gguf"), &b).unwrap();
        let m = ModelFiles::from_gguf(&dir.path().join("m-00002-of-00002.gguf")).unwrap();
        assert_eq!(m.name, "m");
        assert_eq!(m.shards.len(), 2);
        assert!(m.first().ends_with("m-00001-of-00002.gguf"));
        assert_eq!(m.total_bytes, (a.len() + b.len()) as u64);
        assert!(m.facts.has_per_layer_token_embd);
        assert_eq!(m.facts.block_count, Some(4));
    }
}
