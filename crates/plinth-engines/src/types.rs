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
    Ninfer,
    Strata,
    Polystrata,
    Basalt,
    /// KVMem's own Windows package distribution (kvmem/kvmem v0.20.poly2, a separate build of
    /// PolyStrata v0.2.20-poly.13). Kept apart from ordinary PolyStrata's builds, active pointer,
    /// run folders, caches and update slots.
    Kvmem,
}

impl EngineId {
    pub const ALL: [EngineId; 6] = [EngineId::LlamaCpp, EngineId::Ninfer, EngineId::Strata, EngineId::Polystrata, EngineId::Basalt, EngineId::Kvmem];

    pub fn for_native_pack(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("ninfer") { Some(Self::Ninfer) }
        else if ext.eq_ignore_ascii_case("strata") { Some(Self::Strata) }
        else if ext.eq_ignore_ascii_case("basalt") { Some(Self::Basalt) }
        else { None }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            EngineId::LlamaCpp => "llama_cpp",
            EngineId::Ninfer => "ninfer",
            EngineId::Strata => "strata",
            EngineId::Polystrata => "polystrata",
            EngineId::Basalt => "basalt",
            EngineId::Kvmem => "kvmem",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EngineId::LlamaCpp => "llama.cpp",
            EngineId::Ninfer => "NInfer",
            EngineId::Strata => "Strata",
            EngineId::Polystrata => "PolyStrata",
            EngineId::Basalt => "Basalt",
            EngineId::Kvmem => "KVMem",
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
            "ninfer" => Ok(EngineId::Ninfer),
            "strata" => Ok(EngineId::Strata),
            "polystrata" => Ok(EngineId::Polystrata),
            "basalt" => Ok(EngineId::Basalt),
            "kvmem" | "kvmem_polystrata" => Ok(EngineId::Kvmem),
            other => Err(format!("unknown engine {other:?}; expected llama_cpp, ninfer, strata, polystrata, basalt or kvmem")),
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

/// A folder the scan found something engine-shaped in but does not accept as a build, with the reason in one sentence.
///
/// Listed as "found, not yet usable" so that a folder someone pointed Plinth at is never silently ignored (issue #124: an
/// already-installed Strata folder that was simply missing from the list). Nothing here is a build: it has no version, nothing
/// is imported from it and nothing is run. The folder may be a package of another component, an interrupted download, a
/// different engine's program folder, or a Strata folder that holds the control server but no engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RejectedBuild {
    pub engine: EngineId,
    /// The folder the scan looked at: the one holding the executable, or the one holding the control server that names no engine.
    pub root: PathBuf,
    /// The executable that made the scan look there, when there is one.
    pub exe: Option<PathBuf>,
    /// Where it was found, in words ("a folder you added").
    pub origin: String,
    /// Why it is not usable, in one sentence a person can check (a missing file, a manifest that does not match its files).
    pub reason: String,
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
        let (stem, shards) = match plinth_core::shard::parse_shard_name(&file_name) {
            Some(parsed) => {
                let count = parsed.total;
                let mut v = Vec::new();
                for i in 1..=count {
                    match split_shard_in(dir, &parsed.base, i, count) {
                        Ok(Some(p)) => {
                            v.push(p);
                            continue;
                        }
                        // An absent part and an ambiguous set of candidates both stop here; the
                        // failure names the plain expected file and any downloader-renamed copies.
                        Ok(None) | Err(()) => {}
                    }
                    let plain = dir.join(format!("{}-{i:05}-of-{count:05}.gguf", parsed.base));
                    // A renamed copy of this very part standing next to the model says which
                    // file it is and what to call it (issue #81): plainly a downloader rename,
                    // never a missing PLE or a missing part.
                    let renamed = dir
                        .read_dir()
                        .ok()
                        .into_iter()
                        .flatten()
                        .flatten()
                        .filter_map(|e| {
                            let p = e.path();
                            let name = p.file_name()?.to_str()?.to_string();
                            plinth_core::shard::looks_like_renamed_shard(&name, &parsed.base, i, count).then_some(name)
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(Error::ShardMissing {
                        expected: count,
                        missing: plain.file_name().unwrap().to_string_lossy().into_owned(),
                        renamed,
                    });
                }
                (parsed.base, v)
            }
            None => (file_name.trim_end_matches(".gguf").to_string(), vec![path.to_path_buf()]),
        };
        Ok(Self::assemble(stem, shards)?)
    }

    /// Builds the model record from an already resolved list of present parts (used by the Strata-only
    /// missing-PLE-last-piece pairing after its structural proof, and by [`from_gguf`](Self::from_gguf)).
    pub(crate) fn from_present_parts(stem: String, shards: Vec<PathBuf>) -> Result<Self> {
        Self::assemble(stem, shards)
    }

    fn assemble(stem: String, shards: Vec<PathBuf>) -> Result<Self> {
        let mut facts = gguf::read_facts(&shards[0])?;
        // A LoRA adapter is not a model: its header says so (`general.type=adapter`), and an engine
        // given it fails deep inside its own loader. Name it here, where every caller opens the file.
        if facts.general_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("adapter")) {
            return Err(Error::NotGguf {
                path: shards[0].clone(),
                reason: "this is a LoRA adapter, not a model: it holds only the small trained deltas that go on top of a base model, so no engine can run it on its own. Use the base model it was trained for (and, where the engine supports it, load this file onto that model as an adapter)".into(),
            });
        }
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
            Some(EngineId::Ninfer) => crate::ninfer::model_files(path),
            Some(EngineId::Strata) => crate::strata::native_model(path),
            Some(EngineId::Basalt) => crate::basalt::native_pack::model_files(path),
            _ => Self::from_gguf(path),
        }
    }

    pub fn first(&self) -> &Path {
        &self.shards[0]
    }
}

/// Whether `name` is `expected` with only the `.gguf` extension's ASCII case different. The full
/// stem must match exactly: `parse_shard_name` reads numeric fields with `u32::from_str`, which
/// accepts a leading `+`, so `m-+0002-of-00002.GGUF` must not stand in for `m-00002-of-00002.gguf`.
pub fn extension_case_variant(name: &str, expected: &str) -> bool {
    let Some(stem) = expected.strip_suffix(".gguf") else { return false };
    let Some((name_stem, ext)) = name.rsplit_once('.') else { return false };
    name_stem == stem && ext.eq_ignore_ascii_case("gguf")
}

/// The unique unrenamed file in `dir` for part `index` of `base`/`total` whose `.gguf` extension
/// differs only in case from the plain lowercase name. `Err(())` means several distinct case variants exist.
pub fn unrenamed_extension_shard_in(dir: &Path, base: &str, index: u32, total: u32) -> std::result::Result<Option<PathBuf>, ()> {
    let expected = format!("{base}-{index:05}-of-{total:05}.gguf");
    let mut found: Option<PathBuf> = None;
    for e in std::fs::read_dir(dir).map_err(|_| ())?.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(parsed) = plinth_core::shard::parse_shard_name(name) else { continue };
        if !parsed.renamed && extension_case_variant(name, &expected) {
            if found.is_some() {
                return Err(());
            }
            found = Some(p);
        }
    }
    Ok(found)
}

/// The one file the engine's split opener pairs for part `index` of `base`/`total` inside `dir`:
/// the exact lowercase plain name first, else one unrenamed `.gguf` extension case variant with
/// the same full stem, else one downloader-renamed copy. `Err(())` means ambiguous candidates
/// (several extension variants or several renamed copies with no plain name); `Ok(None)` means
/// the part is absent. Every desktop resolver that names split files for approval, snapshots or
/// pre-stop checks must use this same order so approval and the engine select each slice alike,
/// including on case-sensitive filesystems where `.gguf` and `.GGUF` can coexist with different bytes.
pub fn split_shard_in(dir: &Path, base: &str, index: u32, total: u32) -> std::result::Result<Option<PathBuf>, ()> {
    let plain = dir.join(format!("{base}-{index:05}-of-{total:05}.gguf"));
    if plain.is_file() {
        return Ok(Some(plain));
    }
    // The same unrenamed part with a differently cased .gguf extension. Exact canonical names win
    // above; one extension variant is accepted, several are ambiguous.
    match unrenamed_extension_shard_in(dir, base, index, total)? {
        Some(p) => return Ok(Some(p)),
        None => {}
    }
    // A downloader renamed this part (`...-00002-of-00002-2.gguf`): the part is there under another
    // name, and the model is still whole. It is paired by its core.
    renamed_shard_in(dir, base, index, total)
}

/// The present parts of a split GGUF named by `path`, resolved the same way [`ModelFiles::from_gguf`] resolves them
/// (plain name first, one unrenamed `.gguf` extension case variant with the same full stem, then one downloader-renamed
/// copy). Missing entries are `None`; several extension variants (or several renamed copies where no plain name exists)
/// make `split_parts_of` return `None` altogether, never an absent part. This reads only directory entries.
pub(crate) struct SplitParts {
    pub base: String,
    pub total: u32,
    pub present: Vec<Option<PathBuf>>,
}

pub(crate) fn split_parts_of(path: &Path) -> Option<SplitParts> {
    let file_name = path.file_name().and_then(|n| n.to_str())?;
    let parsed = plinth_core::shard::parse_shard_name(file_name)?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let total = parsed.total;
    let mut present = Vec::with_capacity(total as usize);
    for i in 1..=total {
        // Resolve exactly like ModelFiles::from_gguf. Ambiguity is never treated as an absent part
        // that a PLE table may replace.
        let found = split_shard_in(dir, &parsed.base, i, total).ok()?;
        present.push(found);
    }
    Some(SplitParts { base: parsed.base, total, present })
}

/// The file in `dir` that is part `index` of the split `base`/`total` under a downloader-renamed
/// name (`...-00002-of-00002-2.gguf`), when exactly the plain name (and any unrenamed extension
/// variant) is missing. The plain name wins whenever it exists; renamed duplicates next to it are
/// ignored. Two renamed copies and no plain one are ambiguous and return `Err(())`.
fn renamed_shard_in(dir: &Path, base: &str, index: u32, total: u32) -> std::result::Result<Option<PathBuf>, ()> {
    let mut found: Option<PathBuf> = None;
    for e in std::fs::read_dir(dir).map_err(|_| ())?.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
        if plinth_core::shard::looks_like_renamed_shard(name, base, index, total) {
            if found.is_some() {
                return Err(()); // two renamed copies and no plain one: which is the part is not known
            }
            found = Some(p);
        }
    }
    Ok(found)
}

/// Every file in `dir` that looks like a downloader-renamed part of the split `base`/`total` still
/// missing from `have` (the part numbers the plain names cover): what [`ShardMissing`] names when a
/// part is absent, so the person is told to rename it back instead of hunting a PLE that is there
/// under another name (issue #81).
pub fn renamed_shards_in(dir: &Path, base: &str, total: u32, have: &[u32]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return out };
    for e in rd.flatten() {
        let p = e.path();
        if !p.is_file() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(parsed) = plinth_core::shard::parse_shard_name(name) else { continue };
        if parsed.renamed && parsed.base == base && parsed.total == total && !have.contains(&parsed.index) {
            out.push(p);
        }
    }
    out.sort();
    out
}

/// `name-00001-of-00002.gguf` -> (`name`, 1, 2), downloader suffixes included: kept for the tests
/// that read a name without opening the folder (see [`plinth_core::shard::parse_shard_name`]).
fn split_name(file: &str) -> Option<(String, u32, u32)> {
    plinth_core::shard::parse_shard_name(file).map(|s| (s.base, s.index, s.total))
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
    /// Reproduce llama.cpp's --cpu-moe for a one-shot desktop restore.
    #[serde(skip)]
    pub cpu_moe_all: bool,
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
    /// the vision projector with `--no-mmproj-offload`. Explicit only, never inferred from a fit report.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_cpu: bool,
    /// The per-layer token table (PLE) Strata reads with `--ple-gguf`, when the person chose the file
    /// themselves (issue #62): a GGUF that holds `per_layer_token_embd.weight` but is not one of the
    /// model's shards (a standalone PLE table next to a single-file model, or a shard kept in another
    /// folder). Unset: the shard that holds the tensor, as always. Validated where it is used (see
    /// [`crate::qwen4::validate_ple_file`]): a file without the tensor is refused, never passed on.
    /// For Strata's GGUF route an explicit pure PLE file may also fill a missing last split piece only
    /// when both headers prove the missing piece is only the PLE table (see `qwen4::open_gguf_with_ple`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ple_gguf: Option<PathBuf>,
    /// Extra engine arguments the person added (issue #74): one element per argument, appended after everything Plinth
    /// itself passes, never through a shell. Validated per engine before anything starts (see [`extra_args`]); an engine with
    /// no argument line of its own (Basalt, which reads a generated config file) takes none and refuses them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_args: Vec<String>,
    /// Tuning the user set. Every field is optional; an empty one means Plinth's own default for the engine.
    #[serde(flatten)]
    pub tuning: Tuning,
}

/// The precision of the conversation memory (the KV cache). llama.cpp takes it as `--cache-type-k/v`, the Strata engines as
/// `--kv` (`f16` is `fp16`; Strata writes `q8_0` as its `int8`, while PolyStrata 0.1.66 has both words and keeps them apart:
/// its `int8`/`int8k` are Gemma 4's, and a Qwen4 model is refused with them).
///
/// `nvfp4` is PolyStrata's own format (`--kv nvfp4`, also spelled `fp4`): the unrotated NVFP4-G16 cache of Qwen4, E2M1 nibbles
/// with one UE4M3 scale per 16 values, which the engine keeps natively. The engine accepts it only for a Qwen4 model on an NVIDIA
/// CUDA SM80+ card and refuses everything else at load with its own message; Plinth makes no such decision itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CacheType {
    #[serde(rename = "f16")]
    F16,
    #[serde(rename = "q8_0")]
    Q8_0,
    #[serde(rename = "q4_0")]
    Q4_0,
    #[serde(rename = "nvfp4")]
    Nvfp4,
    // The other seven words llama.cpp b12971's `-ctk/-ctv/--cache-type-k/-v` accepts (common/arg.cpp:281-292). They are
    // llama.cpp's own values: no other engine is offered them, and `check_for` refuses them there. The names are the
    // engine's own `ggml_type_name` words, so the same value reaches the launch line, the preview and the estimate.
    #[serde(rename = "f32")]
    F32,
    #[serde(rename = "bf16")]
    BF16,
    #[serde(rename = "f8_e4m3")]
    F8E4M3,
    #[serde(rename = "q4_1")]
    Q4_1,
    #[serde(rename = "iq4_nl")]
    Iq4Nl,
    #[serde(rename = "q5_0")]
    Q5_0,
    #[serde(rename = "q5_1")]
    Q5_1,
}

impl CacheType {
    pub fn as_str(self) -> &'static str {
        match self {
            CacheType::F16 => "f16",
            CacheType::Q8_0 => "q8_0",
            CacheType::Q4_0 => "q4_0",
            CacheType::Nvfp4 => "nvfp4",
            CacheType::F32 => "f32",
            CacheType::BF16 => "bf16",
            CacheType::F8E4M3 => "f8_e4m3",
            CacheType::Q4_1 => "q4_1",
            CacheType::Iq4Nl => "iq4_nl",
            CacheType::Q5_0 => "q5_0",
            CacheType::Q5_1 => "q5_1",
        }
    }

    /// Whether llama.cpp b12971's `ggml_is_quantized` is true for this cache type: the types whose V cache requires Flash
    /// Attention (`src/llama-context.cpp`, "quantized V cache requires flash_attn to be enabled"). `f32`, `f16`, `bf16` and
    /// `f8_e4m3` are floats there, not quantized formats; `nvfp4` is PolyStrata's own and never reaches llama.cpp.
    pub fn is_quantized(self) -> bool {
        matches!(self, CacheType::Q8_0 | CacheType::Q4_0 | CacheType::Q4_1 | CacheType::Iq4Nl | CacheType::Q5_0 | CacheType::Q5_1)
    }

    /// Bytes per cached element (the same figures the hub estimator uses). `nvfp4` is 0.5625: half a byte per element for the
    /// E2M1 nibbles plus one byte of UE4M3 scale per 16 values (`kv_nvfp4_bytes_per_head` of the engine: `head_dim / 2 +
    /// head_dim / 16`, i.e. 144 bytes for a 256-wide head, for K and for V).
    pub fn bytes_per_element(self) -> f64 {
        match self {
            CacheType::F16 => 2.0,
            CacheType::Q8_0 => 34.0 / 32.0,
            CacheType::Q4_0 => 18.0 / 32.0,
            CacheType::Nvfp4 => 9.0 / 16.0,
            // b12971's own block sizes (`ggml/src/ggml-common.h`; `ggml_type_size` is `sizeof(block)` per
            // `ggml_blck_size`): q4_1 2+2+16=20/32, iq4_nl 2+16=18/32, q5_0 2+4+16=22/32, q5_1 2+2+4+16=24/32.
            // The audit's matrix said q5_0=20/32; the pinned source says 22/32, and the source wins.
            CacheType::F32 => 4.0,
            CacheType::BF16 => 2.0,
            CacheType::F8E4M3 => 1.0,
            CacheType::Q4_1 => 20.0 / 32.0,
            CacheType::Iq4Nl => 18.0 / 32.0,
            CacheType::Q5_0 => 22.0 / 32.0,
            CacheType::Q5_1 => 24.0 / 32.0,
        }
    }

    /// The word the Strata engine's `--kv` takes for it (`q8_0` is the Strata family's `int8`).
    pub fn strata_word(self) -> &'static str {
        match self {
            CacheType::F16 => "fp16",
            CacheType::Q8_0 => "int8",
            CacheType::Q4_0 => "q4_0",
            CacheType::Nvfp4 => "nvfp4",
            // The other words are llama.cpp's and are refused for the Strata family before this is read; this is here so a
            // stored value always has a word, never a panic. Nothing writes it to a Strata launch line.
            CacheType::F32 | CacheType::BF16 | CacheType::F8E4M3 | CacheType::Q4_1 | CacheType::Iq4Nl | CacheType::Q5_0 | CacheType::Q5_1 => self.as_str(),
        }
    }

    /// The word `strata-poly.exe` takes for it. Its engine keeps `q8_0` (the ggml Q8_0 blocks) apart from `int8`/`int8k`,
    /// which are Gemma 4's: it refuses `--kv int8` for a Qwen4 model (`engine/src/poly/engine.cpp`, the load check
    /// "`--kv int8 and --kv int8k are Gemma 4's`"). So a `q8_0` request is written as `q8_0`, never as Strata's word.
    pub fn poly_word(self) -> &'static str {
        match self {
            CacheType::Q8_0 => "q8_0",
            other => other.strata_word(),
        }
    }

    /// The engine's own word for this precision: PolyStrata has its own spelling, KVMem's
    /// wrapper takes `f16`/`q8_0`, and every other engine takes [`Self::strata_word`].
    pub fn engine_word(self, engine: EngineId) -> &'static str {
        match engine {
            EngineId::Polystrata => self.poly_word(),
            EngineId::Kvmem => match self {
                CacheType::F16 => "f16",
                CacheType::Q8_0 => "q8_0",
                other => other.as_str(),
            },
            _ => self.strata_word(),
        }
    }

    /// Whether this engine has this format at all. `nvfp4` is PolyStrata's: its engine decides for itself whether the model and
    /// the card can take it (Qwen4 on an NVIDIA CUDA SM80+ GPU) and says so clearly at load. The other engines' argument lines
    /// have no such format, so a saved profile that asks for it is refused in the plan, with a sentence that names the format
    /// rather than a launch that fails later.
    ///
    /// Basalt is **not** decided here: its config's `models[0].kv` takes the engine's own words, and what a launch may
    /// write is judged from the actual build, the actual pack and the actual launch by [`crate::kvsupport`], which never
    /// refuses a precision for lack of evidence. `nvfp4` is offered for Basalt (issue #279).
    pub fn check_for(self, engine: EngineId) -> std::result::Result<(), String> {
        match (self, engine) {
            (CacheType::Nvfp4, EngineId::Polystrata) | (CacheType::Nvfp4, EngineId::Basalt) => Ok(()),
            (CacheType::Nvfp4, _) => Err(format!(
                "{} has no nvfp4 conversation memory: `nvfp4` is PolyStrata's own cache format (its `--kv nvfp4`, Qwen4 on an NVIDIA CUDA SM80+ GPU, which the engine checks itself). Choose f16, q8_0 or q4_0 for {}.",
                engine.label(),
                engine.label()
            )),
            // The seven words b12971's llama.cpp accepts beside f16/q8_0/q4_0 belong to llama.cpp. A stored value is
            // refused for every other engine here, before anything writes a second engine's word, and the message names
            // the values that engine really has instead of inventing one.
            (CacheType::F32 | CacheType::BF16 | CacheType::F8E4M3 | CacheType::Q4_1 | CacheType::Iq4Nl | CacheType::Q5_0 | CacheType::Q5_1, EngineId::LlamaCpp) => Ok(()),
            (CacheType::F32 | CacheType::BF16 | CacheType::F8E4M3 | CacheType::Q4_1 | CacheType::Iq4Nl | CacheType::Q5_0 | CacheType::Q5_1, _) => Err(format!(
                "{} has no {} conversation memory: this word is one llama.cpp b12971 takes for `--cache-type-k/-v`. Choose f16, q8_0 or q4_0 for {} (PolyStrata also takes nvfp4; Basalt takes its own config word).",
                engine.label(),
                self.as_str(),
                engine.label()
            )),
            _ => Ok(()),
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
            "nvfp4" | "fp4" => Ok(CacheType::Nvfp4),
            // b12971's other seven words (`common/arg.cpp:281-292`), spelled exactly as the engine prints them.
            "f32" => Ok(CacheType::F32),
            "bf16" => Ok(CacheType::BF16),
            "f8_e4m3" => Ok(CacheType::F8E4M3),
            "q4_1" => Ok(CacheType::Q4_1),
            "iq4_nl" => Ok(CacheType::Iq4Nl),
            "q5_0" => Ok(CacheType::Q5_0),
            "q5_1" => Ok(CacheType::Q5_1),
            other => Err(format!("unknown cache type {other:?}; use f16, q8_0, q4_0 or nvfp4 (PolyStrata/Basalt only), or a llama.cpp b12971 type f32, bf16, f8_e4m3, q4_1, iq4_nl, q5_0, q5_1")),
        }
    }
}

/// The conversation cache (`--conversation-cache-mib` of the Strata engines): a number of MiB, or the engine's own `auto`.
///
/// A launch that sets none writes no flag, and the engine then keeps **its own default**. On the PolyStrata builds whose source was
/// read for issue #288 (0.1.66-cuda13, and the `v0.2.20-poly.10/.11/.12` tags) that default is the cache **off**: the engine sizes
/// it only when the flag says `auto`. `auto` asks for exactly that sizing explicitly: 40 % of the RAM that is still free once the
/// model is loaded, above `--conversation-cache-min-free-mib`, at most 8192 MiB in steps of 256, and off when less than 1024 MiB
/// would be left. `0` turns the cache off; a saved `0` (the Strata default, as the verified run passed it) still does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConversationCache {
    /// The engine sizes it (`--conversation-cache-mib auto`).
    Auto,
    /// A fixed number of MiB; `0` is off.
    Mib(u32),
}

impl ConversationCache {
    /// The word the flag takes: `auto`, or the number.
    pub fn word(self) -> String {
        match self {
            ConversationCache::Auto => "auto".to_string(),
            ConversationCache::Mib(n) => n.to_string(),
        }
    }

    /// The MiB figure, when this is one (`None` for `auto`).
    pub fn mib(self) -> Option<u32> {
        match self {
            ConversationCache::Auto => None,
            ConversationCache::Mib(n) => Some(n),
        }
    }
}

impl Serialize for ConversationCache {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self {
            ConversationCache::Auto => s.serialize_str("auto"),
            ConversationCache::Mib(n) => s.serialize_u32(*n),
        }
    }
}

impl<'de> Deserialize<'de> for ConversationCache {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        use serde::de::Error;
        struct Word;
        impl serde::de::Visitor<'_> for Word {
            type Value = ConversationCache;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a number of MiB or \"auto\"")
            }
            fn visit_u64<E: Error>(self, n: u64) -> std::result::Result<Self::Value, E> {
                u32::try_from(n).map(ConversationCache::Mib).map_err(|_| E::invalid_value(serde::de::Unexpected::Unsigned(n), &self))
            }
            fn visit_i64<E: Error>(self, n: i64) -> std::result::Result<Self::Value, E> {
                u32::try_from(n).map(ConversationCache::Mib).map_err(|_| E::invalid_value(serde::de::Unexpected::Signed(n), &self))
            }
            fn visit_str<E: Error>(self, s: &str) -> std::result::Result<Self::Value, E> {
                let word = s.trim();
                // an empty control is Plinth's default, never a value: it leaves the field unset
                if word.is_empty() {
                    return Err(E::invalid_value(serde::de::Unexpected::Str(s), &self));
                }
                if word.eq_ignore_ascii_case("auto") {
                    return Ok(ConversationCache::Auto);
                }
                word.parse::<u32>().map(ConversationCache::Mib).map_err(|_| E::invalid_value(serde::de::Unexpected::Str(s), &self))
            }
        }
        // a saved profile may hold a number (the number field) or the word `auto`
        d.deserialize_any(Word)
    }
}

impl FromStr for ConversationCache {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        let word = s.trim();
        if word.eq_ignore_ascii_case("auto") {
            return Ok(ConversationCache::Auto);
        }
        word.parse::<u32>().map(ConversationCache::Mib).map_err(|_| format!("conversation cache {word:?}: use a number of MiB or auto"))
    }
}

/// Speculative decoding for the engines that have a drafter of their own (PolyStrata's embedded MTP layer, issue #135).
///
/// The words are the engine's: PolyStrata's control server reads `"drafting": "off" | "auto" | "mtp"` (its own
/// `dflash2`, which needs a downloaded drafter pack Plinth does not manage, is not offered) and its own default for the key is
/// `auto`. `Auto` is Plinth's default too (owner's rule, 2026-12-10): the choice is not Plinth's to make, so the engine gets its
/// own default and drafts with the model's MTP layer when the file carries one, and runs its normal path when it does not.
/// `Mtp` asks for the model's own MTP layer and, when the PolyStrata control folder ships `data/draft_vocab.bin`, adds its draft
/// vocabulary and the 4-bit draft head. `Off` is the only choice that tells the engine not to draft (`--no-draft`), and only a
/// person can make it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Drafting {
    /// No speculative decoding: the engine is told to draft nothing (`--no-draft`). Only an explicit choice makes this start.
    Off,
    /// The engine's own behaviour, and Plinth's default: the model's own MTP layer where the weights have it, else the normal path.
    #[default]
    Auto,
    /// The model's own MTP draft layer, with PolyStrata's draft vocabulary when the control folder has it.
    Mtp,
}

impl Drafting {
    /// Every choice, in the order the parameters screen offers them: the default first, then the two explicit ones.
    pub const ALL: [Drafting; 3] = [Drafting::Auto, Drafting::Mtp, Drafting::Off];

    /// The word PolyStrata's control server reads as `"drafting"`.
    pub fn as_str(self) -> &'static str {
        match self {
            Drafting::Off => "off",
            Drafting::Auto => "auto",
            Drafting::Mtp => "mtp",
        }
    }

    /// The same choice as the run config's `"qwen4_mtp_mode"` word (Strata's Qwen4 family: `off` | `auto` | `on`). PolyStrata's
    /// control server does not read this key today; it is written from the same choice so the file never claims a different
    /// setting than the one the person made.
    pub fn qwen4_mtp_mode(self) -> &'static str {
        match self {
            Drafting::Off => "off",
            Drafting::Auto => "auto",
            Drafting::Mtp => "on",
        }
    }
}

impl FromStr for Drafting {
    type Err = String;
    fn from_str(s: &str) -> std::result::Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" => Ok(Drafting::Off),
            "auto" => Ok(Drafting::Auto),
            "mtp" => Ok(Drafting::Mtp),
            other => Err(format!("unknown drafting choice {other:?}; use off, auto or mtp")),
        }
    }
}

/// Engine tuning a person can set per model (a launch profile keeps the same fields). `None` is "Plinth's default": what the
/// engine gets then is decided by Plinth from the PC (see each adapter), never a fixed number from a past test run.
/// Which fields an engine takes is [`Tuning::supported`]; a field the engine has no option for is ignored with a plan warning.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tuning {
    /// Precision of the conversation memory (llama.cpp `--cache-type-k/v`, Strata, PolyStrata and Basalt `--kv`).
    /// PolyStrata's own `nvfp4` is offered for PolyStrata; Basalt offers `nvfp4` too (issue #279), judged by
    /// [`crate::kvsupport`] from the build, the pack and the launch rather than from a version or a model name.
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
    /// MiB of RAM for the conversation cache (`--conversation-cache-mib`, Strata GGUF route and PolyStrata): a number, or `auto`
    /// for the engine to size it from the free RAM itself. Unset leaves the flag out for PolyStrata, which then keeps the engine's
    /// own default — the cache off on the builds read for issue #288, so a start that wants it sized says `auto`; Strata keeps the
    /// verified `0` instead (its control server has no `auto` proven for it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_cache_mib: Option<ConversationCache>,
    /// Keep the Strata GGUF route's expert weights in the model files (`--mmap-experts`) instead of loading them into RAM: the
    /// engine reads them through the OS file cache as its expert cache and its requests need them. Unset is Plinth's default,
    /// the switch every earlier start passed (mapped); an explicit `false` leaves the flag out, and the engine then loads every
    /// expert into RAM, which takes much more memory (Strata's own control describes both cases in
    /// `serve/server_parts/engines.py::experts_loading_words`). The native pack route and the other engines have no such flag.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mmap_experts: Option<bool>,
    /// Keep the vision projector in system memory (llama.cpp `--no-mmproj-offload`), on its own: the model's own layers may still
    /// go to the card (`-ngl`), so this is a different choice from [`LaunchOptions::force_cpu`]. Unset leaves it to Plinth's own
    /// rule: a launch that has to stay on the processor keeps the projector there too, and every other launch lets the projector
    /// go to the card with the model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projector_on_cpu: Option<bool>,
    /// The Strata GGUF route's external picture reader (`strata-vision.exe`) on the card: the run config's `"vision".gpu`, which the
    /// control server turns into the reader's own `--gpu` (`serve/server.py::Vision.reader_args`). Unset is Plinth's default, the
    /// CPU reader every earlier start wrote (no video memory; the reader's own RAM is the projector's file). `false` says the same
    /// on purpose; no card number is written, because the section has none (a GPU reader that cannot start falls back to the CPU by
    /// itself). The native pack route reads pictures inside the engine and has no reader.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_gpu: Option<bool>,
    /// The most image tokens one picture may become for that reader (the run config's `"vision".max_tokens`; the reader's own
    /// `--max-tokens`). This is per picture: it is not the conversation's context and Plinth never turns it into a video memory figure.
    /// Unset is Plinth's 300, the value every earlier start wrote; `0` is the engine's own "no limit", passed as itself. Empty and a
    /// number are both Plinth's, and nothing above it is invented here (a larger limit needs more of the reader's own memory per
    /// picture).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision_max_tokens: Option<u32>,
    /// Speculative decoding (PolyStrata's `"drafting"`, issue #135; llama.cpp's own MTP draft layer, issue #163). Unset is
    /// Plinth's default, [`Drafting::Auto`]: PolyStrata keeps its own behaviour (the model's own MTP layer where the file has
    /// one), and llama.cpp pairs the MTP draft file beside the model when the family carries one. Only an explicit
    /// [`Drafting::Off`] turns drafting off: PolyStrata is told `--no-draft`, llama.cpp reads no draft layer and no MTP blocks.
    /// An engine without a drafter (Strata, Basalt) says so in [`Tuning::ignored_warning`] and keeps its run config as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drafting: Option<Drafting>,
    /// Which graphics cards this launch may use ([`crate::hardware::Devices`]): unset is `auto`, every card that suits the engine,
    /// so a PC with two cards uses both. `Cards` names the probe's indices (`0`, `0,1` on the command line, an array in JSON) and
    /// `Cpu` keeps the launch off every card. Every engine has the option; a card list an engine can only take one of says so in
    /// the plan rather than being ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub devices: Option<crate::hardware::Devices>,
    /// An explicit, on-demand extension of the context with YaRN (issue #279): the length the person asked for. Unset is the
    /// model's own context, with no scaling of any kind — Plinth never adds one on its own. A value is written as llama.cpp's
    /// `--rope-scaling yarn`, `--yarn-orig-ctx <the length the model states>` and `--rope-freq-scale <stated / target>`, and
    /// the launch runs at that length. It is never stacked on a file that already scales positions, and a model that states no
    /// length of its own is not given a guessed factor: pass the flags yourself in the extra arguments then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yarn_target: Option<u32>,
    /// NInfer `--kv-dtype` word (for example `k8v4` or `bf16`). Unset keeps Plinth's `k8v4` when the build lists it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_kv_dtype: Option<String>,
    /// NInfer `--kv-capacity`: tokens in the device KV pool, or `auto`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_kv_capacity: Option<ConversationCache>,
    /// NInfer `--host-kv-mib`: host KV pool in MiB. Unset keeps the preset's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_host_kv_mib: Option<u32>,
    /// NInfer `--host-cache-mib`: a single host cache ceiling instead of the separate host pools.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_host_cache_mib: Option<u32>,
    /// NInfer `--kv-headroom-mib`: headroom kept free when `--kv-capacity auto` sizes the pool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_kv_headroom_mib: Option<u32>,
    /// NInfer CUDA graphs: unset/`true` keeps them on, `false` passes `--no-cuda-graph`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_cuda_graphs: Option<bool>,
    /// NInfer `--cuda-graph-allowance-mib`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_cuda_graph_allowance_mib: Option<u32>,
    /// NInfer `--disk-kv-path`: folder for the disk KV tier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_disk_kv_path: Option<String>,
    /// NInfer `--disk-kv-gib`: GiB cap for the disk KV tier.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_disk_kv_gib: Option<u32>,
    /// NInfer `--disk-kv-restore`: load the disk KV tier back on start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_disk_kv_restore: Option<bool>,
    /// Optional KV ring cache, environment switch `NINFER_KV_RING` (only shown when the executable has the ring).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_kv_ring: Option<bool>,
    /// Optional KV ring window in tokens, environment switch `NINFER_KV_WINDOW`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_kv_ring_window: Option<u32>,
    /// Optional KV ring retrieval budget in tokens, environment switch `NINFER_KV_RETRIEVE`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_kv_ring_retrieve: Option<u32>,
    /// NInfer `--default-max-tokens`. Unset keeps the preset's value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_default_max_tokens: Option<u32>,
    /// NInfer `--default-reasoning-effort`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_reasoning_effort: Option<String>,
    /// NInfer `--default-thinking-budget`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_thinking_budget: Option<u32>,
    /// NInfer `--temperature`, stored as decimal text so the tuning record keeps exact equality.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_number_text")]
    pub ninfer_temperature: Option<String>,
    /// NInfer `--top-p`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_number_text")]
    pub ninfer_top_p: Option<String>,
    /// NInfer `--top-k`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_top_k: Option<u32>,
    /// NInfer `--presence-penalty`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_number_text")]
    pub ninfer_presence_penalty: Option<String>,
    /// NInfer `--min-p`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "de_opt_number_text")]
    pub ninfer_min_p: Option<String>,
    /// NInfer `--greedy`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_greedy: Option<bool>,
    /// NInfer `--structured-output`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_structured_output: Option<bool>,
    /// NInfer `--vision`: unset follows the model component, `false` turns image input off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_vision: Option<bool>,
    /// NInfer `--vision-residency` (`resident`, `overlay` or `cpu` as the build lists them).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_vision_residency: Option<String>,
    /// NInfer `--vision-max-merged`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_vision_max_merged: Option<u32>,
    /// NInfer `--media-cache-mib`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_media_cache_mib: Option<u32>,
    /// NInfer `--context-cache-policy` (`default` or `rolling`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_context_cache_policy: Option<String>,
    /// NInfer `--max-shared-prefixes`; unset keeps 7, or 0 while the KV ring is active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_max_shared_prefixes: Option<u32>,
    /// NInfer `--derive-session-keys`: unset/`true` keeps it on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_derive_session_keys: Option<bool>,
    /// NInfer `--auto-long-anchors`: unset/`true` keeps it on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_auto_long_anchors: Option<bool>,
    /// NInfer `--long-anchor-spacing`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_long_anchor_spacing: Option<u32>,
    /// NInfer `--draft-tokens` (MTP).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_draft_tokens: Option<u32>,
    /// NInfer `--mtp-attention-window`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ninfer_mtp_attention_window: Option<u32>,
}

fn de_opt_number_text<'de, D>(d: D) -> std::result::Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Value {
        Text(String),
        Number(f64),
    }
    Ok(Option::<Value>::deserialize(d)?.map(|v| match v {
        Value::Text(s) => s,
        Value::Number(n) => format!("{n}"),
    }))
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
        keep(&mut self.mmap_experts, other.mmap_experts);
        keep(&mut self.projector_on_cpu, other.projector_on_cpu);
        keep(&mut self.vision_gpu, other.vision_gpu);
        keep(&mut self.vision_max_tokens, other.vision_max_tokens);
        keep(&mut self.drafting, other.drafting);
        keep(&mut self.yarn_target, other.yarn_target);
        if other.devices.is_some() {
            self.devices = other.devices.clone();
        }
        if other.ninfer_kv_dtype.is_some() {
            self.ninfer_kv_dtype = other.ninfer_kv_dtype.clone();
        }
        if other.ninfer_kv_capacity.is_some() {
            self.ninfer_kv_capacity = other.ninfer_kv_capacity;
        }
        if other.ninfer_host_kv_mib.is_some() {
            self.ninfer_host_kv_mib = other.ninfer_host_kv_mib;
        }
        if other.ninfer_host_cache_mib.is_some() {
            self.ninfer_host_cache_mib = other.ninfer_host_cache_mib;
        }
        if other.ninfer_kv_headroom_mib.is_some() {
            self.ninfer_kv_headroom_mib = other.ninfer_kv_headroom_mib;
        }
        if other.ninfer_cuda_graphs.is_some() {
            self.ninfer_cuda_graphs = other.ninfer_cuda_graphs;
        }
        if other.ninfer_cuda_graph_allowance_mib.is_some() {
            self.ninfer_cuda_graph_allowance_mib = other.ninfer_cuda_graph_allowance_mib;
        }
        if other.ninfer_disk_kv_path.is_some() {
            self.ninfer_disk_kv_path = other.ninfer_disk_kv_path.clone();
        }
        if other.ninfer_disk_kv_gib.is_some() {
            self.ninfer_disk_kv_gib = other.ninfer_disk_kv_gib;
        }
        if other.ninfer_disk_kv_restore.is_some() {
            self.ninfer_disk_kv_restore = other.ninfer_disk_kv_restore;
        }
        if other.ninfer_kv_ring.is_some() {
            self.ninfer_kv_ring = other.ninfer_kv_ring;
        }
        if other.ninfer_kv_ring_window.is_some() {
            self.ninfer_kv_ring_window = other.ninfer_kv_ring_window;
        }
        if other.ninfer_kv_ring_retrieve.is_some() {
            self.ninfer_kv_ring_retrieve = other.ninfer_kv_ring_retrieve;
        }
        if other.ninfer_default_max_tokens.is_some() {
            self.ninfer_default_max_tokens = other.ninfer_default_max_tokens;
        }
        if other.ninfer_reasoning_effort.is_some() {
            self.ninfer_reasoning_effort = other.ninfer_reasoning_effort.clone();
        }
        if other.ninfer_thinking_budget.is_some() {
            self.ninfer_thinking_budget = other.ninfer_thinking_budget;
        }
        if other.ninfer_temperature.is_some() {
            self.ninfer_temperature = other.ninfer_temperature.clone();
        }
        if other.ninfer_top_p.is_some() {
            self.ninfer_top_p = other.ninfer_top_p.clone();
        }
        if other.ninfer_top_k.is_some() {
            self.ninfer_top_k = other.ninfer_top_k;
        }
        if other.ninfer_presence_penalty.is_some() {
            self.ninfer_presence_penalty = other.ninfer_presence_penalty.clone();
        }
        if other.ninfer_min_p.is_some() {
            self.ninfer_min_p = other.ninfer_min_p.clone();
        }
        if other.ninfer_greedy.is_some() {
            self.ninfer_greedy = other.ninfer_greedy;
        }
        if other.ninfer_structured_output.is_some() {
            self.ninfer_structured_output = other.ninfer_structured_output;
        }
        if other.ninfer_vision.is_some() {
            self.ninfer_vision = other.ninfer_vision;
        }
        if other.ninfer_vision_residency.is_some() {
            self.ninfer_vision_residency = other.ninfer_vision_residency.clone();
        }
        if other.ninfer_vision_max_merged.is_some() {
            self.ninfer_vision_max_merged = other.ninfer_vision_max_merged;
        }
        if other.ninfer_media_cache_mib.is_some() {
            self.ninfer_media_cache_mib = other.ninfer_media_cache_mib;
        }
        if other.ninfer_context_cache_policy.is_some() {
            self.ninfer_context_cache_policy = other.ninfer_context_cache_policy.clone();
        }
        if other.ninfer_max_shared_prefixes.is_some() {
            self.ninfer_max_shared_prefixes = other.ninfer_max_shared_prefixes;
        }
        if other.ninfer_derive_session_keys.is_some() {
            self.ninfer_derive_session_keys = other.ninfer_derive_session_keys;
        }
        if other.ninfer_auto_long_anchors.is_some() {
            self.ninfer_auto_long_anchors = other.ninfer_auto_long_anchors;
        }
        if other.ninfer_long_anchor_spacing.is_some() {
            self.ninfer_long_anchor_spacing = other.ninfer_long_anchor_spacing;
        }
        if other.ninfer_draft_tokens.is_some() {
            self.ninfer_draft_tokens = other.ninfer_draft_tokens;
        }
        if other.ninfer_mtp_attention_window.is_some() {
            self.ninfer_mtp_attention_window = other.ninfer_mtp_attention_window;
        }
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
        if self.mmap_experts.is_some() {
            v.push("mmap_experts");
        }
        if self.projector_on_cpu.is_some() {
            v.push("projector_on_cpu");
        }
        if self.vision_gpu.is_some() {
            v.push("vision_gpu");
        }
        if self.vision_max_tokens.is_some() {
            v.push("vision_max_tokens");
        }
        if self.drafting.is_some() {
            v.push("drafting");
        }
        if self.devices.is_some() {
            v.push("devices");
        }
        if self.yarn_target.is_some() {
            v.push("yarn_target");
        }
        macro_rules! field {
            ($name:ident) => {
                if self.$name.is_some() {
                    v.push(stringify!($name));
                }
            };
        }
        field!(ninfer_kv_dtype);
        field!(ninfer_kv_capacity);
        field!(ninfer_host_kv_mib);
        field!(ninfer_host_cache_mib);
        field!(ninfer_kv_headroom_mib);
        field!(ninfer_cuda_graphs);
        field!(ninfer_cuda_graph_allowance_mib);
        field!(ninfer_disk_kv_path);
        field!(ninfer_disk_kv_gib);
        field!(ninfer_disk_kv_restore);
        field!(ninfer_kv_ring);
        field!(ninfer_kv_ring_window);
        field!(ninfer_kv_ring_retrieve);
        field!(ninfer_default_max_tokens);
        field!(ninfer_reasoning_effort);
        field!(ninfer_thinking_budget);
        field!(ninfer_temperature);
        field!(ninfer_top_p);
        field!(ninfer_top_k);
        field!(ninfer_presence_penalty);
        field!(ninfer_min_p);
        field!(ninfer_greedy);
        field!(ninfer_structured_output);
        field!(ninfer_vision);
        field!(ninfer_vision_residency);
        field!(ninfer_vision_max_merged);
        field!(ninfer_media_cache_mib);
        field!(ninfer_context_cache_policy);
        field!(ninfer_max_shared_prefixes);
        field!(ninfer_derive_session_keys);
        field!(ninfer_auto_long_anchors);
        field!(ninfer_long_anchor_spacing);
        field!(ninfer_draft_tokens);
        field!(ninfer_mtp_attention_window);
        v
    }

    /// The fields an engine has an option for. `strata_native` is the Strata route of a `.strata` pack, whose engine program
    /// (`strata-q4-lite`) takes `--kv` and `--vram-reserve` and ignores the rest of what the GGUF route takes: its own serve
    /// path lists `--threads`, `--conversation-cache-mib` and `--ple-io` as ignored (`strata_control/qwen4_family.py`). Basalt
    /// picks all of these itself; the graphics cards and the conversation cache precision (the `kv` key of the config Plinth
    /// generates, issue #279) are choices there.
    pub fn supported(engine: EngineId, strata_native: bool) -> &'static [&'static str] {
        match (engine, strata_native) {
            (EngineId::LlamaCpp, _) => &["cache_type", "flash_attn", "batch", "threads", "parallel", "projector_on_cpu", "drafting", "devices", "yarn_target"],
            (EngineId::Strata, true) => &["cache_type", "vram_reserve_mib", "devices"],
            (EngineId::Strata, false) => &["cache_type", "vram_reserve_mib", "ram_keep_gib", "pool_workers", "prefill", "conversation_cache_mib", "devices", "mmap_experts", "vision_gpu", "vision_max_tokens"],
            (EngineId::Polystrata, _) => &["cache_type", "threads", "vram_reserve_mib", "conversation_cache_mib", "drafting", "devices"],
            // KVMem's reviewed launcher takes its own KV token pair, cache precision, prefill,
            // VRAM reserve and one-card selection. Nothing else is silently invented as a flag.
            (EngineId::Kvmem, _) => &["cache_type", "vram_reserve_mib", "prefill", "devices"],
            // Basalt's generated config has a `kv` key of its own, so the precision is a choice there too (issue #279);
            // what it may write is judged by `crate::kvsupport` from the build, the pack and the launch. The request-slot
            // count (`max-running`, `parallel` on v0.6.2) is the one instance's concurrency, so it is the same control the
            // other engines take; Plinth writes it only when the person set it.
            (EngineId::Basalt, _) => &["cache_type", "devices", "parallel"],
            // NInfer takes its own flag family plus the shared request count, prefill chunk,
            // drafting choice and graphics-card choice. Options that exist only in some builds
            // (disk KV, vision residency, KV ring, ...) are gated by the build's own answers.
            (EngineId::Ninfer, _) => &[
                "parallel", "prefill", "drafting", "devices",
                "ninfer_kv_dtype", "ninfer_kv_capacity", "ninfer_host_kv_mib", "ninfer_host_cache_mib",
                "ninfer_kv_headroom_mib", "ninfer_cuda_graphs", "ninfer_cuda_graph_allowance_mib",
                "ninfer_disk_kv_path", "ninfer_disk_kv_gib", "ninfer_disk_kv_restore",
                "ninfer_kv_ring", "ninfer_kv_ring_window", "ninfer_kv_ring_retrieve",
                "ninfer_default_max_tokens", "ninfer_reasoning_effort", "ninfer_thinking_budget",
                "ninfer_temperature", "ninfer_top_p", "ninfer_top_k", "ninfer_presence_penalty",
                "ninfer_min_p", "ninfer_greedy", "ninfer_structured_output",
                "ninfer_vision", "ninfer_vision_residency", "ninfer_vision_max_merged", "ninfer_media_cache_mib",
                "ninfer_context_cache_policy", "ninfer_max_shared_prefixes", "ninfer_derive_session_keys",
                "ninfer_auto_long_anchors", "ninfer_long_anchor_spacing",
                "ninfer_draft_tokens", "ninfer_mtp_attention_window",
            ],
        }
    }

    /// The fields that are set and that `engine` has no option for.
    pub fn ignored_by(&self, engine: EngineId, strata_native: bool) -> Vec<&'static str> {
        let ok = Self::supported(engine, strata_native);
        let spec_off = engine == EngineId::Strata && !strata_native && self.drafting == Some(Drafting::Off);
        self.set_fields().into_iter().filter(|f| !ok.contains(f) && !(spec_off && *f == "drafting")).collect()
    }

    /// A plan warning for the fields set that `engine` ignores, or `None`.
    pub fn ignored_warning(&self, engine: EngineId, strata_native: bool) -> Option<String> {
        let ignored = self.ignored_by(engine, strata_native);
        (!ignored.is_empty()).then(|| format!("{} has no option for {}, so {} not used.", engine.label(), ignored.join(", "), if ignored.len() == 1 { "it is" } else { "they are" }))
    }

    /// The rules a saved profile's tuning must meet; the message names the field.
    pub fn validate(&self) -> std::result::Result<(), String> {
        let ranges: [(&str, Option<u32>, u32, u32); 24] = [
            ("batch", self.batch, 1, 65_536),
            ("threads", self.threads, 1, 1024),
            ("parallel", self.parallel, 1, 64),
            ("ram_keep_gib", self.ram_keep_gib, 1, 1024),
            ("vram_reserve_mib", self.vram_reserve_mib, 0, 1_048_576),
            ("pool_workers", self.pool_workers, 0, 1024),
            ("prefill", self.prefill, 1, 1_048_576),
            // the launch file's own rule for a context (launchfile.rs), so an extension is bounded by the same numbers
            ("yarn_target", self.yarn_target, 256, 4_194_304),
            ("ninfer_host_kv_mib", self.ninfer_host_kv_mib, 0, 1_048_576),
            ("ninfer_host_cache_mib", self.ninfer_host_cache_mib, 0, 1_048_576),
            ("ninfer_kv_headroom_mib", self.ninfer_kv_headroom_mib, 0, 1_048_576),
            ("ninfer_cuda_graph_allowance_mib", self.ninfer_cuda_graph_allowance_mib, 0, 1_048_576),
            ("ninfer_disk_kv_gib", self.ninfer_disk_kv_gib, 1, 4096),
            ("ninfer_kv_ring_window", self.ninfer_kv_ring_window, 1024, 1_048_576),
            ("ninfer_kv_ring_retrieve", self.ninfer_kv_ring_retrieve, 0, 262_144),
            ("ninfer_default_max_tokens", self.ninfer_default_max_tokens, 0, 4_194_304),
            ("ninfer_thinking_budget", self.ninfer_thinking_budget, 0, 4_194_304),
            ("ninfer_top_k", self.ninfer_top_k, 0, 100),
            ("ninfer_vision_max_merged", self.ninfer_vision_max_merged, 1, 65_536),
            ("ninfer_media_cache_mib", self.ninfer_media_cache_mib, 0, 1_048_576),
            ("ninfer_max_shared_prefixes", self.ninfer_max_shared_prefixes, 0, 4096),
            ("ninfer_long_anchor_spacing", self.ninfer_long_anchor_spacing, 0, 4_194_304),
            ("ninfer_draft_tokens", self.ninfer_draft_tokens, 1, 15),
            ("ninfer_mtp_attention_window", self.ninfer_mtp_attention_window, 0, 65_536),
        ];
        for (name, value, lo, hi) in ranges {
            if let Some(n) = value {
                if n < lo || n > hi {
                    return Err(format!("{name} must be between {lo} and {hi}"));
                }
            }
        }
        if let Some(n) = self.conversation_cache_mib.and_then(ConversationCache::mib) {
            if n > 1_048_576 {
                return Err("conversation_cache_mib must be between 0 and 1048576, or auto".into());
            }
        }
        if let Some(n) = self.ninfer_kv_capacity.and_then(ConversationCache::mib) {
            if !(1024..=4_194_304).contains(&n) {
                return Err("ninfer_kv_capacity must be between 1024 and 4194304, or auto".into());
            }
        }
        for (name, value, lo, hi) in [
            ("ninfer_temperature", &self.ninfer_temperature, 0.0, 2.0),
            ("ninfer_top_p", &self.ninfer_top_p, 0.0, 1.0),
            ("ninfer_presence_penalty", &self.ninfer_presence_penalty, -2.0, 2.0),
            ("ninfer_min_p", &self.ninfer_min_p, 0.0, 1.0),
        ] {
            if let Some(text) = value {
                let n: f64 = text.trim().parse().map_err(|_| format!("{name} must be a number"))?;
                if !n.is_finite() || n < lo || n > hi {
                    return Err(format!("{name} must be between {lo} and {hi}"));
                }
            }
        }
        for (name, value) in [
            ("ninfer_kv_dtype", &self.ninfer_kv_dtype),
            ("ninfer_reasoning_effort", &self.ninfer_reasoning_effort),
            ("ninfer_vision_residency", &self.ninfer_vision_residency),
            ("ninfer_context_cache_policy", &self.ninfer_context_cache_policy),
        ] {
            if let Some(text) = value {
                let word = text.trim();
                if word.is_empty() || word.chars().any(|c| c.is_whitespace() || c.is_control()) {
                    return Err(format!("{name} must be one word"));
                }
            }
        }
        if let Some(path) = &self.ninfer_disk_kv_path {
            if path.trim().is_empty() || path.chars().any(|c| c.is_control()) || path.chars().count() > 1024 {
                return Err("ninfer_disk_kv_path must be a non-empty path without control characters".into());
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

/// One model shard as an approved Prepare plan recorded it: the actual file the engine opens,
/// its size and its full SHA-256. The Host checks an approved start against this record under
/// its operation lock and the shard locks, before any healthy resident is stopped, and binds
/// the verified files to the launch that follows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovedShard {
    pub path: std::path::PathBuf,
    pub size: u64,
    pub sha256: String,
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// When true the child starts with an empty environment and receives only `env` (plus OS
    /// essentials every caller must put there explicitly). Existing engines leave this false.
    #[serde(default)]
    pub env_clear: bool,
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
    /// The card plan that command line was built from (requested, supported and effective, and why): the preview's own figures —
    /// its context, its estimate and its explanation — come from this same plan, so one preview never describes two launches.
    #[serde(skip)]
    pub plan: crate::gpuplan::GpuPlan,
    /// What a real start probes by running the engine's program (for example the device list of a CUDA build), in words: a
    /// preview decides without it, and says what it therefore did not decide.
    #[serde(default)]
    pub probes: Vec<String>,
}

/// Placeholder for the run folder inside a [`LaunchSpec`]; replaced by [`LaunchSpec::resolve`].
pub const RUN_DIR: &str = "{run_dir}";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
            env_clear: self.env_clear,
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

    /// A `.bat` that reproduces the launch, or a non-executable notice when the launch requires a cleared
    /// environment: a batch file's `set` commands cannot remove inherited variables (for example `PYTHONPATH`,
    /// `PYTHONHOME` or `CUDA_VISIBLE_DEVICES`), so no runnable reproduction is exported for those specs.
    pub fn to_bat(&self) -> String {
        if self.env_clear {
            return non_executable_batch_note(self.engine.label(), self.endpoint.port);
        }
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

/// The only batch content written for a launch that requires a cleared environment. It contains remarks only, so
/// running it cannot start an engine with inherited variables; Plinth's managed start still performs the real
/// cleared-environment launch.
pub(crate) fn non_executable_batch_note(engine: &str, port: u16) -> String {
    format!(
        "rem Plinth launch: {engine} on port {port}\r\n\
         rem This start clears inherited environment variables; this .bat cannot reproduce that isolation.\r\n\
         rem This batch is intentionally non-executable and launches no engine; use Plinth's managed start instead.\r\n"
    )
}

/// Quotes one argument for `cmd.exe` / the MSVC argv parser. Plain words pass through unchanged.
pub(crate) fn quote_cmd(a: &str) -> String {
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

/// Extra engine arguments a person adds (issue #74): the one deliberate hole in Plinth's generated command lines.
///
/// The shape is fixed so the hole stays small: **extra argv elements only** (one element per argument, appended after
/// everything Plinth itself passes, run without a shell), never a free-form command. The executable, the model file,
/// the loopback host/port and Plinth's own options are always Plinth's; the arguments are saved with the launch profile
/// (or the model's parameters), validated here before anything starts, shown in the command preview and appended by
/// every engine that has an argument line of its own. Resetting is clearing the list.
///
/// Two layers of rules, both engine-specific:
///
/// * the *shape* rules ([`validate_extra_args`] alone): at most 64 arguments, each at most 512 characters, no empty
///   element, no control characters, no NUL/newline (an element can never smuggle a second command into a copied `.bat`),
///   and no shell metacharacter outside quotes (`& | < > ^ %`), so a copied command or `.bat` cannot chain. A leading
///   `-` element is a flag and is fine; a bare value is fine too (some engines take positional values).
/// * the *engine* rules ([`check_extra_args_for`]): the arguments Plinth itself owns are refused, so an extra argument
///   cannot silently override the model, the context Plinth sized, the loopback address, the alias or a Plinth-owned
///   switch — the person changes those with Plinth's own controls. An engine that takes no argument line (Basalt:
///   `serve --config <generated file>`) refuses every extra argument, and says why.
///
/// Validation is a refusal, never a silent drop: a saved profile the engine cannot take is refused whole, and the
/// message names the engine and the argument.
pub mod extra_args {
    use super::EngineId;

    /// At most this many extra arguments: a person adds a handful of flags, not a second command line.
    pub const MAX_ARGS: usize = 64;
    /// At most this many characters in one argument.
    pub const MAX_ARG_CHARS: usize = 512;

    /// Splits typed text into argv elements ([`MAX_ARGS`] at most, each [`MAX_ARG_CHARS`] at most): whitespace separates,
    /// single or double quotes group one element (with their contents verbatim), and a backslash before a quote or a
    /// backslash escapes it, so a Windows path can be typed either way. An unterminated quote is an error naming the
    /// problem, never a guessed split. `Err` is one plain sentence; the callers word it for their own surface.
    pub fn split(text: &str) -> Result<Vec<String>, String> {
        let mut out: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut started = false;
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                c if c.is_whitespace() => {
                    if started {
                        out.push(std::mem::take(&mut cur));
                        started = false;
                    }
                }
                '\\' if matches!(chars.peek(), Some('"') | Some('\'') | Some('\\')) => {
                    cur.push(chars.next().expect("peeked"));
                    started = true;
                }
                '"' | '\'' => {
                    started = true;
                    let quote = c;
                    loop {
                        match chars.next() {
                            None => return Err("an opening quote (\" or ') is never closed; add the closing quote or remove it".into()),
                            Some(c) if c == quote => break,
                            Some('\\') if quote == '"' && matches!(chars.peek(), Some('"') | Some('\\')) => cur.push(chars.next().expect("peeked")),
                            Some(c) => cur.push(c),
                        }
                    }
                }
                _ => {
                    cur.push(c);
                    started = true;
                }
            }
        }
        if started {
            out.push(cur);
        }
        if out.len() > MAX_ARGS {
            return Err(format!("at most {MAX_ARGS} extra arguments are allowed, and {} were given", out.len()));
        }
        for a in &out {
            if a.chars().count() > MAX_ARG_CHARS {
                return Err(format!("one extra argument is {} characters; at most {MAX_ARG_CHARS} are allowed", a.chars().count()));
            }
        }
        Ok(out)
    }

    /// The shape rules alone, for a saved list: any engine. The message names the offending argument.
    pub fn validate_shape(args: &[String]) -> Result<(), String> {
        if args.len() > MAX_ARGS {
            return Err(format!("at most {MAX_ARGS} extra arguments are allowed, and {} were given", args.len()));
        }
        // Shell metacharacters that would chain or redirect a copied command line or `.bat` (and nothing else runs them:
        // the launch itself is argv through `Command`, never a shell). A `%` inside a value is Plinth's own `%VAR%`
        // expansion risk in a `.bat`, so it is refused everywhere, quoted or not.
        const SHELL: &[char] = &['&', '|', '<', '>', '^', '%', '\n', '\r'];
        for a in args {
            if a.is_empty() {
                return Err("an extra argument is empty; remove it (one element per argument)".into());
            }
            if a.chars().count() > MAX_ARG_CHARS {
                return Err(format!("the argument {a:?} is too long; at most {MAX_ARG_CHARS} characters are allowed"));
            }
            if a.chars().any(char::is_control) {
                return Err(format!("the argument {a:?} contains a control character (tab, newline or similar), which cannot be one argv element"));
            }
            if a.chars().any(|c| SHELL.contains(&c)) {
                let bad = a.chars().find(|c| SHELL.contains(c)).expect("checked above");
                return Err(format!("the argument {a:?} contains {bad:?}, a shell character: extra arguments are passed as argv, never through a shell, so drop it"));
            }
        }
        Ok(())
    }

    /// The llama.cpp options whose *decision* is a boundary of Plinth's and not an inference preference: the model file
    /// (path, source and identity), the loopback address, the alias clients see, the embedding mode, the PLE tensor override
    /// Plinth itself uses, the projector and draft-model files (paths), the engine's own chat UI, its `/slots` and `/metrics`
    /// endpoints, auth/TLS/CORS/path, the multi-model router, media/slot files, and the agent/tool/tunnel surfaces. Every
    /// spelling and both sides of a boolean pair are here, so a second spelling is the same answer, not a loophole. The inference and
    /// performance flags (`-c`, `-np`, `-b/-ub`, `-t`, `-fa`, `-ctk/-ctv`, `-ngl`, `-cmoe/-ncmoe`, `-ngld`, `--spec-type`,
    /// `-dev`, `--mmproj-offload`) are deliberately **not** here: their own explicit value wins, and Plinth writes no second
    /// copy (see `LLAMA_OVERRIDE_GROUPS` and `llama_cpp::extra`). This list is a boundary, not a denylist expanded until a
    /// test stops failing.
    const LLAMA_OWNED: &[&str] = &[
        "-m", "--model",
        "--host", "--port",
        "-a", "--alias",
        "--embedding", "--embeddings",
        "-ot", "--override-tensor",
        "-mm", "--mmproj", "--mmproj-auto", "--no-mmproj", "--no-mmproj-auto",
        "-md", "--model-draft", "--spec-draft-model",
        "--webui", "--ui", "--no-webui", "--no-ui",
        // The engine's own HTTP/observability surface: `/slots` carries prompts and `/metrics` is the engine's own endpoint.
        // Plinth does not open either, and an extra argument may not open one behind the gateway's back.
        "--slots", "--no-slots", "--metrics", "--props", "--slot-save-path",
        // Auth, TLS, CORS, the server path/prefix and the port-reuse switch: the gateway owns these boundaries.
        "--api-key", "--api-key-file", "--ssl-key-file", "--ssl-cert-file",
        "--cors-origins", "--cors-methods", "--cors-headers", "--cors-credentials",
        "--path", "--api-prefix", "--reuse-port",
        // Model source and credentials: Plinth resolves, downloads and vouches for the file itself; a token never enters argv.
        "-mu", "--model-url", "-hf", "-hfr", "--hf-repo", "-hff", "--hf-file", "-hft", "--hf-token",
        // The engine's multi-model router and its media/slot files: Plinth is one model per instance and owns the prompt files.
        "--models-dir", "--models-preset", "--models-max", "--models-memory-margin", "--models-autoload",
        "--media-path", "--media-allow-private-urls",
        // Agent/tool/tunnel surfaces: these make the engine port executable or reachable beyond the loopback gateway.
        "-ag", "--agent", "--tools", "--tools-runtime", "--allow-unauthenticated-tools",
        "--ui-mcp-proxy", "--webui-mcp-proxy", "--ui-mcp-proxy-allow-private-urls", "--connect", "--connect-code",
        // Model metadata identity: changing it would change what the file says it is.
        "--override-kv",
    ];

    /// The llama.cpp flags Plinth writes that are the person's to override: an explicit extra argument is the value that
    /// runs, and `llama_cpp::extra` drops Plinth's own copy of the same canonical option (aliases and both sides of a
    /// boolean pair are one group) before it appends the person's list. This is the opposite of a denylist: the groups
    /// name the aliases once, so no spelling can silently re-decide an inference setting behind the preview or the estimate.
    pub const LLAMA_OVERRIDE_GROUPS: &[(&str, &[&str])] = &[
        ("context", &["-c", "--ctx-size"]),
        ("parallel", &["-np", "--parallel"]),
        ("batch", &["-b", "--batch-size"]),
        ("ubatch", &["-ub", "--ubatch-size"]),
        ("threads", &["-t", "--threads"]),
        ("flash", &["-fa", "--flash-attn"]),
        ("cache_k", &["-ctk", "--cache-type-k"]),
        ("cache_v", &["-ctv", "--cache-type-v"]),
        ("draft_cache_k", &["--spec-draft-type-k", "-ctkd", "--cache-type-k-draft"]),
        ("draft_cache_v", &["--spec-draft-type-v", "-ctvd", "--cache-type-v-draft"]),
        ("gpu_layers", &["-ngl", "--gpu-layers", "--n-gpu-layers"]),
        ("cpu_moe", &["-cmoe", "--cpu-moe"]),
        ("n_cpu_moe", &["-ncmoe", "--n-cpu-moe"]),
        ("draft_ngl", &["--spec-draft-ngl", "-ngld", "--gpu-layers-draft", "--n-gpu-layers-draft"]),
        ("spec_type", &["--spec-type"]),
        ("device", &["-dev", "--device"]),
        ("mmproj_offload", &["--mmproj-offload", "--no-mmproj-offload"]),
    ];
    // Keep ownership of paths and devices. Inference arguments override generated values.
    const STRATA_OWNED: &[&str] = &[
        "--model", "--pack", "--native", "--native-dense-gguf", "--ple-gguf", "--expert-profile", "--device", "--gpu", "--vision",
    ];
    const POLYSTRATA_OWNED: &[&str] = &["--model", "--device", "--gpu"];
    /// KVMem starts through its own wrapper. Host-owned addresses, paths, identity and memory
    /// settings cannot be overridden through extra arguments; inference arguments still go to
    /// the worker after the wrapper's `--` separator.
    const KVMEM_OWNED: &[&str] = &[
        "--model", "--source", "--worker", "--tokenizer", "--backend", "--gpu", "--log", "--model-alias",
        "--host", "--port", "--context", "--budget", "--reserve", "--kvmem-block-tokens", "--host-mib",
        "--disk-path", "--disk-mib", "--prefill", "--kv-type", "--draft-method", "--mtp-drafts",
        "--retained-sessions", "--history-reuse", "--no-history-reuse", "--concurrency", "--device",
        "--offline", "--vram-reserve-mib", "--vision-worker", "--mmproj", "--kv", "--kvmem", "--max-context",
        "--prompt-batch", "--window", "--lookup", "--draft-model", "--dmtp", "--dflash2", "--basinkv",
        "--kv-resident", "--mcp-config",
    ];
    /// NInfer's network, identity, Web UI, CORS and request-log paths belong to the launcher. Inference and memory
    /// settings stay overridable, because NInfer accepts the last value on its command line.
    const NINFER_OWNED: &[&str] = &[
        "--host", "--port", "--model-id", "--api-key", "--no-webui", "--webui-mcp-proxy", "--cors",
        "--stats-port", "--request-log-jsonl", "--request-log-keep", "--request-log-max-mib",
    ];

    /// Whether the person's own extra arguments name the thinking level the engine takes at start: `--reasoning-effort
    /// <level>`, or the `--reasoning-effort=<level>` spelling.
    ///
    /// Plinth never passes this flag itself (issue #194). For the Strata family the flag is not an engine option at all: the
    /// control server takes it out of the engine's arguments and uses it as its run config's `reasoning_effort` key
    /// (`serve/server_parts/http_api.py`, `lift_reasoning_effort_arg`, control 0.1.77). So a start that finds it here has
    /// already been told the level by the person, and writes none of its own — one answer, and never a second flag.
    pub fn names_reasoning_effort(args: &[String]) -> bool {
        args.iter().any(|a| a == "--reasoning-effort" || a.starts_with("--reasoning-effort="))
    }

    /// llama.cpp's long option lookup turns underscores into hyphens (`common/arg.cpp` b12971); match the same option
    /// whatever spelling the person typed. Values are never changed and the original arguments are still forwarded.
    pub(crate) fn canonical_flag(flag: &str) -> std::borrow::Cow<'_, str> {
        if flag.starts_with("--") && flag.contains('_') {
            std::borrow::Cow::Owned(flag.replace('_', "-"))
        } else {
            std::borrow::Cow::Borrowed(flag)
        }
    }

    /// `flag` in `owned`'s sense: an `--flag=value` element counts as the flag.
    fn owns(owned: &[&str], flag: &str) -> bool {
        let flag = canonical_flag(flag);
        let flag = flag.as_ref();
        owned.iter().any(|o| flag == *o || flag.strip_prefix(o).is_some_and(|rest| rest.starts_with('=')))
    }

    /// Shared with the launch editor so it never offers to keep an engine-owned flag.
    pub fn owned_flags(engine: EngineId) -> &'static [&'static str] {
        match engine {
            EngineId::LlamaCpp => LLAMA_OWNED,
            EngineId::Ninfer => NINFER_OWNED,
            EngineId::Strata => STRATA_OWNED,
            EngineId::Polystrata => POLYSTRATA_OWNED,
            EngineId::Basalt => &[],
            EngineId::Kvmem => KVMEM_OWNED,
        }
    }

    /// The extra arguments refused for `engine`, with the reason in one sentence, or `Ok(())` when the engine takes them
    /// all as they are. The shape rules run first. `strata_native` tells the Strata native route from its GGUF route
    /// (only the GGUF route reads pictures through a reader program; extra arguments go to the engine program either way).
    pub fn check_for(engine: EngineId, strata_native: bool, args: &[String]) -> Result<(), String> {
        validate_shape(args)?;
        if args.is_empty() {
            return Ok(());
        }
        let label = engine.label();
        if engine == EngineId::Basalt {
            return Err(format!(
                "{label} takes no extra arguments: it is started with a generated config file (serve --config), not an argument line. Use the Parameters controls for the settings Basalt reads, and remove the extra arguments from this profile"
            ));
        }
        let owned = owned_flags(engine);
        let _ = strata_native;
        for a in args {
            if a.starts_with("--") || (a.starts_with('-') && a.len() > 1) {
                if owns(owned, a) {
                    return Err(format!(
                        "the extra argument {a:?} was refused: {label} already gets the model, the loopback address and Plinth's own settings from Plinth. Change them with the Parameters controls instead (context, GPU layers, cache, and so on), and remove {a:?} from the extra arguments"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Splits typed extra arguments (the field on the Parameters screen, `plinth run --extra-arg`) into argv elements.
/// See [`extra_args::split`].
pub fn split_extra_args(text: &str) -> std::result::Result<Vec<String>, String> {
    extra_args::split(text)
}

/// The shape rules for a saved extra-argument list (any engine). See [`extra_args::validate_shape`].
pub fn validate_extra_args(args: &[String]) -> std::result::Result<(), String> {
    extra_args::validate_shape(args)
}

/// The engine rules for extra arguments: refused whole (never silently dropped) when the engine does not take them.
/// See [`extra_args::check_for`].
pub fn check_extra_args_for(engine: EngineId, strata_native: bool, args: &[String]) -> std::result::Result<(), String> {
    extra_args::check_for(engine, strata_native, args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::testutil::Builder;

    #[test]
    fn typed_extra_arguments_split_one_element_per_argument() {
        assert_eq!(split_extra_args("").unwrap(), Vec::<String>::new());
        assert_eq!(split_extra_args("  --temp 0.7   -n 512 ").unwrap(), ["--temp", "0.7", "-n", "512"]);
        // quotes group one element; a quoted value keeps its spaces
        assert_eq!(split_extra_args("--prompt \"a b c\" 'd e'").unwrap(), ["--prompt", "a b c", "d e"]);
        // a Windows path, quoted or with escaped backslashes
        assert_eq!(split_extra_args(r#"--log-file "D:\my logs\llama.log""#).unwrap(), ["--log-file", r"D:\my logs\llama.log"]);
        assert_eq!(split_extra_args(r"--log-file D:\\logs\\llama.log").unwrap(), ["--log-file", r"D:\logs\llama.log"]);
        // `=` stays inside its element, and a quoted empty element is still an (invalid) argument, not nothing
        assert_eq!(split_extra_args("--temp=0.7").unwrap(), ["--temp=0.7"]);
        assert_eq!(split_extra_args("''").unwrap(), [""]);
        assert!(validate_extra_args(&split_extra_args("''").unwrap()).is_err());
        // an unterminated quote is refused, never guessed
        assert!(split_extra_args("--prompt \"abc").is_err());
        // the caps are the caps
        assert!(split_extra_args(&"x ".repeat(extra_args::MAX_ARGS + 1)).is_err());
        assert!(split_extra_args(&"x".repeat(extra_args::MAX_ARG_CHARS + 1)).is_err());
    }

    #[test]
    fn extra_arguments_refuse_shell_characters_and_control_characters() {
        for bad in ["a&b", "a|b", "a<b", "a>b", "100%", "a^b", "line\nbreak", "tab\there"] {
            assert!(validate_extra_args(&[bad.to_string()]).is_err(), "{bad:?} must be refused");
        }
        // an ordinary flag and value, and a path, pass
        assert!(validate_extra_args(&["--temp".into(), "0.7".into(), "-n".into(), "512".into(), r"D:\logs\a.log".into()]).is_ok());
    }

    #[test]
    fn the_persons_own_thinking_level_is_recognized_in_both_spellings() {
        // issue #194: a start that sees one of these writes no level of its own
        for args in [&["--reasoning-effort", "none"][..], &["--reasoning-effort=high"][..], &["--seed", "7", "--reasoning-effort", "low"][..]] {
            assert!(extra_args::names_reasoning_effort(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()), "{args:?}");
        }
        for args in [&[][..], &["--reasoning-budget", "512"][..], &["--reasoning-efforts", "none"][..], &["--temperature", "0.7"][..]] {
            assert!(!extra_args::names_reasoning_effort(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()), "{args:?}");
        }
    }

    #[test]
    fn extra_arguments_keep_the_boundaries_and_let_inference_values_through() {
        // Path, identity, network, mode, PLE and the engine UI are Plinth's: every spelling is the same answer, and both sides
        // of the webui/UI pair are refused together.
        let bad: &[&[&str]] = &[
            &["-m", "other.gguf"], &["--model=other.gguf"], &["--port", "9999"], &["--host", "0.0.0.0"],
            &["--alias=x"], &["-a", "other"], &["--mmproj", "x.gguf"], &["-mm", "x.gguf"], &["--no-mmproj"],
            &["--webui"], &["--ui"], &["--no-webui"], &["--no-ui"], &["-md", "d.gguf"], &["--spec-draft-model=d.gguf"],
            &["-ot", "per_layer_token_embd=CPU"], &["--embedding"], &["--embeddings"],
            &["--slots"], &["--metrics"], &["--slot-save-path", "x"], &["--api-key", "secret"], &["--hf-token", "x"],
            &["--override-kv", "general.architecture=str:x"], &["--agent"], &["--tools", "x"], &["--connect"],
            &["--models-dir", "x"], &["--media-path", "x"], &["--model-url", "http://x"], &["-hf", "o/r"],
        ];
        for b in bad {
            let args: Vec<String> = b.iter().map(|s| s.to_string()).collect();
            assert!(check_extra_args_for(EngineId::LlamaCpp, false, &args).is_err(), "{b:?} must be refused for llama.cpp");
        }
        // Inference and performance values are the person's: they are passed and `llama_cpp::extra` replaces Plinth's copy.
        for ok in [
            &["-c", "8192"][..], &["--ctx-size=8192"][..], &["-ctk", "q8_0"][..], &["--cache-type-k", "q8_0"][..],
            &["-ngl", "0"][..], &["-np", "2"][..], &["-fa", "off"][..], &["-dev", "CUDA1"][..],
            &["--mmproj-offload"][..], &["--no-mmproj-offload"][..], &["-t", "8"][..], &["--spec-type", "draft-simple"][..],
            &["--temp", "0.7", "-n", "512"][..],
        ] {
            let args: Vec<String> = ok.iter().map(|s| s.to_string()).collect();
            assert!(check_extra_args_for(EngineId::LlamaCpp, false, &args).is_ok(), "{ok:?} must be accepted for llama.cpp");
        }
        // A neighbouring option is not the owned option: `owns` matches a complete spelling (or `=value`), never a prefix.
        for ok in [
            &["-ctkd", "q8_0"][..], &["-ctvd", "q8_0"][..], &["-cmoed"][..], &["-devd", "CUDA1"][..], &["-mmu", "url"][..],
            &["-ctxcp", "2"][..], &["--ui-config", "{}"][..], &["--ui-agent"][..], &["--spec-draft-p-min", "0.1"][..],
            &["--embd-normalize", "2"][..], &["--modelx"][..],
        ] {
            let args: Vec<String> = ok.iter().map(|s| s.to_string()).collect();
            assert!(check_extra_args_for(EngineId::LlamaCpp, false, &args).is_ok(), "{ok:?} is not the owned option");
        }
        // other engines keep their own boundaries
        assert!(check_extra_args_for(EngineId::Strata, false, &["--max-context".into(), "8192".into()]).is_ok());
        assert!(check_extra_args_for(EngineId::Strata, true, &["--vision".into(), "p.strata".into()]).is_err());
        assert!(check_extra_args_for(EngineId::Polystrata, false, &["--model".into(), "x.gguf".into()]).is_err());
        // a flag of another engine's is not this engine's business
        assert!(check_extra_args_for(EngineId::LlamaCpp, false, &["--max-context".into(), "8192".into()]).is_ok());
    }

    #[test]
    fn llama_kv_types_are_the_ten_b12971_lists_and_no_other_engine_is_given_them() {
        let words = ["f32", "f16", "bf16", "f8_e4m3", "q8_0", "q4_0", "q4_1", "iq4_nl", "q5_0", "q5_1"];
        for word in words {
            let c: CacheType = word.parse().unwrap();
            assert_eq!(c.as_str(), word);
            assert!(c.check_for(EngineId::LlamaCpp).is_ok(), "{word}");
        }
        // the seven new words are llama.cpp's only; the four older words stay the common ones
        for word in ["f32", "bf16", "f8_e4m3", "q4_1", "iq4_nl", "q5_0", "q5_1"] {
            let c: CacheType = word.parse().unwrap();
            for e in [EngineId::Strata, EngineId::Polystrata, EngineId::Basalt] {
                assert!(c.check_for(e).is_err(), "{word} must be refused for {e:?}");
            }
        }
        assert!(CacheType::Nvfp4.check_for(EngineId::LlamaCpp).is_err());
        assert!(CacheType::Nvfp4.check_for(EngineId::Polystrata).is_ok());
        // b12971's block sizes (the audit's q5_0 figure was 20/32; the pinned source says 22/32)
        let bytes = |w: &str| w.parse::<CacheType>().unwrap().bytes_per_element();
        assert_eq!(bytes("f32"), 4.0);
        assert_eq!(bytes("bf16"), 2.0);
        assert_eq!(bytes("f8_e4m3"), 1.0);
        assert_eq!(bytes("q4_1"), 20.0 / 32.0);
        assert_eq!(bytes("iq4_nl"), 18.0 / 32.0);
        assert_eq!(bytes("q5_0"), 22.0 / 32.0);
        assert_eq!(bytes("q5_1"), 24.0 / 32.0);
        assert!(CacheType::Q5_0.is_quantized() && !CacheType::F8E4M3.is_quantized() && !CacheType::BF16.is_quantized());
    }

    #[test]
    fn basalt_takes_no_extra_arguments_at_all() {
        assert!(check_extra_args_for(EngineId::Basalt, false, &[]).is_ok());
        let e = check_extra_args_for(EngineId::Basalt, false, &["--temp".into()]).unwrap_err();
        assert!(e.contains("Basalt") && e.contains("config file"), "{e}");
    }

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
        t.merge_from(&Tuning { flash_attn: Some(false), batch: Some(1024), threads: Some(6), parallel: Some(2), ram_keep_gib: Some(3), vram_reserve_mib: Some(0), pool_workers: Some(1), prefill: Some(512), conversation_cache_mib: Some(ConversationCache::Mib(2048)), ..Default::default() });
        assert_eq!((t.flash_attn, t.batch, t.threads, t.parallel, t.ram_keep_gib, t.vram_reserve_mib, t.pool_workers, t.prefill, t.conversation_cache_mib), (Some(false), Some(1024), Some(6), Some(2), Some(3), Some(0), Some(1), Some(512), Some(ConversationCache::Mib(2048))));
    }

    #[test]
    fn the_conversation_cache_takes_a_number_of_mib_or_auto() {
        let n: ConversationCache = serde_json::from_str("2048").unwrap();
        assert_eq!(n, ConversationCache::Mib(2048));
        assert_eq!(serde_json::to_string(&n).unwrap(), "2048");
        let a: ConversationCache = serde_json::from_str("\"auto\"").unwrap();
        assert_eq!(a, ConversationCache::Auto);
        assert_eq!(serde_json::to_string(&a).unwrap(), "\"auto\"");
        assert_eq!((ConversationCache::Auto.word(), ConversationCache::Mib(0).word()), ("auto".to_string(), "0".to_string()));
        // a saved profile's tuning holds either, and the number it was given is the number it keeps
        let t: Tuning = serde_json::from_str(r#"{"conversation_cache_mib": "auto"}"#).unwrap();
        assert_eq!(t.conversation_cache_mib, Some(ConversationCache::Auto));
        let t: Tuning = serde_json::from_str(r#"{"conversation_cache_mib": 4096}"#).unwrap();
        assert_eq!(t.conversation_cache_mib, Some(ConversationCache::Mib(4096)));
        assert_eq!(serde_json::to_string(&t).unwrap(), r#"{"conversation_cache_mib":4096}"#);
        // a word that is neither a number nor auto is refused, never read as 0 (which would turn the cache off)
        assert!("lots".parse::<ConversationCache>().is_err());
        assert_eq!("AUTO".parse::<ConversationCache>().unwrap(), ConversationCache::Auto);
        assert!(Tuning { conversation_cache_mib: Some(ConversationCache::Mib(2_000_000)), ..Default::default() }.validate().is_err());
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
        // a downloader suffix after the core still names the part (issue #81)
        let (stem, no, n) = split_name("Qwen-UD-Q4_K_XL-00002-of-00003-2.gguf").unwrap();
        assert_eq!((stem.as_str(), no, n), ("Qwen-UD-Q4_K_XL", 2, 3));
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
            env_clear: false,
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
    fn env_clear_is_opt_in_by_default_and_resolves_with_the_spec() {
        let spec = LaunchSpec {
            engine: EngineId::Kvmem,
            command: PathBuf::from(r"D:\lib\python.exe"),
            args: vec!["--log".into(), format!("{RUN_DIR}\\native.log")],
            env: [
                ("LOCALAPPDATA".to_string(), RUN_DIR.to_string()),
                ("PATH".to_string(), r"C:\Windows\System32".to_string()),
            ]
            .into(),
            env_clear: true,
            cwd: PathBuf::from(RUN_DIR),
            endpoint: Endpoint { port: 1234, health_path: "/health".into(), alias: "a".into() },
            files: vec![],
        };
        let resolved = spec.resolve(Path::new(r"D:\lib\runs\r1"));
        assert!(resolved.env_clear);
        assert_eq!(resolved.cwd, PathBuf::from(r"D:\lib\runs\r1"));
        assert!(resolved.args[1].contains(r"D:\lib\runs\r1"));
        let bat = resolved.to_bat();
        assert!(bat.contains("clears inherited environment variables"), "{bat}");
        assert!(bat.contains("non-executable"), "{bat}");
        assert!(bat.contains("managed start"), "{bat}");
        assert!(
            bat.lines().all(|line| line.starts_with("rem ")),
            "an env_clear batch must only be remarks, not runnable commands: {bat}"
        );
        assert!(!bat.contains("python.exe"), "{bat}");
        assert!(!bat.contains("LOCALAPPDATA"), "{bat}");
        assert!(!bat.contains("cd /d"), "{bat}");
        let old: LaunchSpec = serde_json::from_value(serde_json::json!({
            "engine": "llama_cpp", "command": "x", "args": [], "env": {}, "cwd": "c",
            "endpoint": { "port": 1, "health_path": "/health", "alias": "a" }, "files": []
        }))
        .unwrap();
        assert!(!old.env_clear, "old specs keep inheriting the environment as they always did");
    }

    #[test]
    fn downloader_suffixes_pair_and_a_missing_part_names_the_rename() {
        let dir = tempfile::tempdir().unwrap();
        let a = Builder::new().str("general.architecture", "llama").tensor("blk.0.w").build();
        let b = Builder::new().str("general.architecture", "llama").tensor("per_layer_token_embd.weight").build();
        std::fs::write(dir.path().join("m-00001-of-00002.gguf"), &a).unwrap();
        // issue #81: IDM saved shard 2 as ...-00002-of-00002-2.gguf — the model is still whole
        std::fs::write(dir.path().join("m-00002-of-00002-2.gguf"), &b).unwrap();
        let m = ModelFiles::from_gguf(&dir.path().join("m-00001-of-00002.gguf")).unwrap();
        assert_eq!(m.shards.len(), 2);
        assert!(m.shards[1].ends_with("m-00002-of-00002-2.gguf"), "{:?}", m.shards);
        assert!(m.facts.has_per_layer_token_embd);
        // every suffix shape pairs the same way
        let mut shard2 = m.shards[1].clone();
        for suffix in [" (1)", " copy", "-00002-of-00002"] {
            std::fs::remove_file(&shard2).unwrap();
            let name = format!("m-00002-of-00002{suffix}.gguf");
            std::fs::write(dir.path().join(&name), &b).unwrap();
            shard2 = dir.path().join(&name);
            let m = ModelFiles::from_gguf(&shard2).unwrap_or_else(|e| panic!("{suffix}: opening by the renamed copy: {e}"));
            assert!(m.shards[1].ends_with(&name), "{suffix}: {:?}", m.shards);
            assert!(m.first().ends_with("m-00001-of-00002.gguf"), "{suffix}: shard 1 is the entry point");
        }
        // no copy at all: the missing part is named, and the message says a renamed copy may be the reason
        std::fs::remove_file(dir.path().join("m-00002-of-00002-00002-of-00002.gguf")).unwrap();
        let e = ModelFiles::from_gguf(&dir.path().join("m-00001-of-00002.gguf")).unwrap_err();
        assert!(matches!(e, Error::ShardMissing { .. }), "{e}");
        assert!(e.to_string().contains("renamed"), "{e}");
        // a renamed copy of another part does not stand in for this one
        std::fs::write(dir.path().join("m-00001-of-00002-2.gguf"), &b).unwrap();
        assert!(matches!(ModelFiles::from_gguf(&dir.path().join("m-00001-of-00002.gguf")), Err(Error::ShardMissing { .. })));
    }

    #[test]
    fn uppercase_gguf_extension_is_found_as_an_unrenamed_sibling() {
        let dir = tempfile::tempdir().unwrap();
        let a = Builder::new().str("general.architecture", "llama").tensor("blk.0.w").build();
        let b = Builder::new().str("general.architecture", "llama").tensor("per_layer_token_embd.weight").build();
        std::fs::write(dir.path().join("m-00001-of-00002.gguf"), &a).unwrap();
        std::fs::write(dir.path().join("m-00002-of-00002.GGUF"), &b).unwrap();
        let m = ModelFiles::from_gguf(&dir.path().join("m-00001-of-00002.gguf")).unwrap();
        assert_eq!(m.shards.len(), 2);
        let second = m.shards[1].file_name().unwrap().to_string_lossy();
        assert!(second.eq_ignore_ascii_case("m-00002-of-00002.GGUF"), "{:?}", m.shards);
        assert!(m.facts.has_per_layer_token_embd);
        let m = ModelFiles::from_gguf(&dir.path().join("m-00002-of-00002.GGUF")).unwrap();
        assert!(m.first().ends_with("m-00001-of-00002.gguf"), "{:?}", m.shards);
    }

    #[test]
    fn leading_plus_shard_number_is_not_an_extension_sibling() {
        let a = Builder::new().str("general.architecture", "llama").tensor("blk.0.w").build();
        let b = Builder::new().str("general.architecture", "llama").tensor("per_layer_token_embd.weight").build();

        // `m-+0002-of-00002.GGUF` parses numerically as part 2 but its stem is not `m-00002-of-00002`.
        let plus_only = tempfile::tempdir().unwrap();
        std::fs::write(plus_only.path().join("m-00001-of-00002.gguf"), &a).unwrap();
        std::fs::write(plus_only.path().join("m-+0002-of-00002.GGUF"), &b).unwrap();
        let e = ModelFiles::from_gguf(&plus_only.path().join("m-00001-of-00002.gguf")).unwrap_err();
        assert!(matches!(e, Error::ShardMissing { .. }), "{e:?}");

        // Alongside a valid `.GGUF` sibling, the plus-named file is not a second match or a conflict.
        let beside = tempfile::tempdir().unwrap();
        std::fs::write(beside.path().join("m-00001-of-00002.gguf"), &a).unwrap();
        std::fs::write(beside.path().join("m-00002-of-00002.GGUF"), &b).unwrap();
        std::fs::write(beside.path().join("m-+0002-of-00002.GGUF"), &b).unwrap();
        let m = ModelFiles::from_gguf(&beside.path().join("m-00001-of-00002.gguf")).unwrap();
        assert_eq!(m.shards.len(), 2);
        let second = m.shards[1].file_name().unwrap().to_string_lossy();
        assert!(second.eq_ignore_ascii_case("m-00002-of-00002.GGUF"), "{:?}", m.shards);
        assert!(m.facts.has_per_layer_token_embd);

        // Two distinct extension spellings remain ambiguous.
        if !cfg!(windows) {
            let two = tempfile::tempdir().unwrap();
            std::fs::write(two.path().join("m-00001-of-00002.gguf"), &a).unwrap();
            std::fs::write(two.path().join("m-00002-of-00002.GGUF"), &b).unwrap();
            std::fs::write(two.path().join("m-00002-of-00002.Gguf"), &b).unwrap();
            assert!(matches!(ModelFiles::from_gguf(&two.path().join("m-00001-of-00002.gguf")), Err(Error::ShardMissing { .. })));
        }
    }

    #[test]
    fn a_lora_adapter_is_named_as_an_adapter_not_a_model() {
        let dir = tempfile::tempdir().unwrap();
        // issue #81: the 66 MB P3-LoRA-r2-F16.gguf — general.type=adapter, no model layers
        let a = Builder::new().str("general.architecture", "llama").str("general.type", "adapter").tensor("blk.0.attn_q.weight").build();
        std::fs::write(dir.path().join("P3-LoRA-r2-F16.gguf"), &a).unwrap();
        let e = ModelFiles::from_gguf(&dir.path().join("P3-LoRA-r2-F16.gguf")).unwrap_err();
        let text = e.to_string();
        assert!(text.contains("LoRA adapter") && text.contains("not a model"), "{text}");
        assert!(matches!(e, Error::NotGguf { .. }), "{e:?}");
        // the header fact itself, for every caller that reads headers without opening a model
        assert_eq!(crate::gguf::read_facts(&dir.path().join("P3-LoRA-r2-F16.gguf")).unwrap().general_type.as_deref(), Some("adapter"));
        // a model file (no general.type, or type=model) still opens
        let b = Builder::new().str("general.architecture", "llama").str("general.type", "model").tensor("blk.0.w").build();
        std::fs::write(dir.path().join("atelier.gguf"), &b).unwrap();
        assert!(ModelFiles::from_gguf(&dir.path().join("atelier.gguf")).is_ok());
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

    #[test]
    fn split_parts_of_matches_from_gguf_for_uppercase_extensions_and_rejects_ambiguity_and_plus() {
        let dir = tempfile::tempdir().unwrap();
        let a = Builder::new().str("general.architecture", "llama").tensor("blk.0.w").build();
        let b = Builder::new().str("general.architecture", "llama").tensor("blk.1.w").build();
        let c = Builder::new().str("general.architecture", "llama").tensor("blk.2.w").build();
        std::fs::write(dir.path().join("m-00001-of-00003.gguf"), &a).unwrap();
        std::fs::write(dir.path().join("m-00002-of-00003.GGUF"), &b).unwrap();
        std::fs::write(dir.path().join("m-00003-of-00003.gguf"), &c).unwrap();
        let first = dir.path().join("m-00001-of-00003.gguf");
        let model = ModelFiles::from_gguf(&first).unwrap();
        assert_eq!(model.shards.len(), 3);
        let parts = split_parts_of(&first).unwrap();
        assert_eq!(parts.total, 3);
        assert!(
            parts.present.iter().all(|p| p.as_ref().is_some_and(|p| p.is_file())),
            "split_parts_of disagrees with ModelFiles::from_gguf: {:?}",
            parts.present
        );

        if !cfg!(windows) {
            // On a case-sensitive filesystem the unique uppercase extension resolves to that real file.
            assert!(parts.present[1].as_ref().unwrap().file_name().unwrap().to_string_lossy().ends_with(".GGUF"));

            // Two distinct uppercase extension variants are ambiguous. ModelFiles refuses them, and
            // split_parts_of must not treat the final part as absent (which would let explicit PLE
            // recovery silently replace it).
            let amb = tempfile::tempdir().unwrap();
            std::fs::write(amb.path().join("m-00001-of-00002.gguf"), &a).unwrap();
            std::fs::write(amb.path().join("m-00002-of-00002.GGUF"), &b).unwrap();
            std::fs::write(amb.path().join("m-00002-of-00002.Gguf"), &c).unwrap();
            let amb_first = amb.path().join("m-00001-of-00002.gguf");
            assert!(matches!(ModelFiles::from_gguf(&amb_first), Err(Error::ShardMissing { .. })));
            assert!(split_parts_of(&amb_first).is_none(), "ambiguous extension variants must stay ambiguous");
        }

        // `+0002` is neither the canonical shard nor an extension-case sibling.
        let plus = tempfile::tempdir().unwrap();
        std::fs::write(plus.path().join("m-00001-of-00003.gguf"), &a).unwrap();
        std::fs::write(plus.path().join("m-+0002-of-00003.GGUF"), &b).unwrap();
        let plus_first = plus.path().join("m-00001-of-00003.gguf");
        assert!(matches!(ModelFiles::from_gguf(&plus_first), Err(Error::ShardMissing { .. })));
        let parts = split_parts_of(&plus_first).unwrap();
        assert!(parts.present[1].is_none() && parts.present[2].is_none(), "{:?}", parts.present);
    }

    /// WSL Linux ext4: same-directory later shard names with different content. The unified resolver
    /// and ModelFiles::from_gguf must select the same exact file slice-by-slice: plain lowercase wins,
    /// a unique uppercase extension beats a renamed copy, uppercase-only is legal, and ambiguity refuses.
    #[test]
    fn case_sensitive_later_shard_selection_is_consistent_for_plain_extension_and_renamed() {
        if cfg!(windows) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let part = |no: u32, fill: u8| {
            let mut b = Builder::new()
                .str("general.architecture", "llama")
                .tensor(&format!("blk.{no}.w"))
                .data(64 + fill as usize)
                .build();
            if let Some(last) = b.last_mut() { *last ^= fill; }
            b
        };
        let a = part(0, 1);
        let lower = part(1, 2);
        let upper = part(1, 3);
        let renamed = part(1, 4);
        std::fs::write(dir.path().join("m-00001-of-00002.gguf"), &a).unwrap();
        std::fs::write(dir.path().join("m-00002-of-00002.gguf"), &lower).unwrap();
        std::fs::write(dir.path().join("m-00002-of-00002.GGUF"), &upper).unwrap();
        let first = dir.path().join("m-00001-of-00002.gguf");
        assert_eq!(split_shard_in(dir.path(), "m", 2, 2).unwrap().unwrap(), dir.path().join("m-00002-of-00002.gguf"));
        assert_eq!(ModelFiles::from_gguf(&first).unwrap().shards[1], dir.path().join("m-00002-of-00002.gguf"));

        std::fs::remove_file(dir.path().join("m-00002-of-00002.gguf")).unwrap();
        std::fs::write(dir.path().join("m-00002-of-00002-2.gguf"), &renamed).unwrap();
        assert_eq!(split_shard_in(dir.path(), "m", 2, 2).unwrap().unwrap(), dir.path().join("m-00002-of-00002.GGUF"));
        assert_eq!(ModelFiles::from_gguf(&first).unwrap().shards[1], dir.path().join("m-00002-of-00002.GGUF"));

        std::fs::remove_file(dir.path().join("m-00002-of-00002-2.gguf")).unwrap();
        assert_eq!(split_shard_in(dir.path(), "m", 2, 2).unwrap().unwrap(), dir.path().join("m-00002-of-00002.GGUF"));
        assert_eq!(ModelFiles::from_gguf(&first).unwrap().shards[1], dir.path().join("m-00002-of-00002.GGUF"));

        std::fs::write(dir.path().join("m-00002-of-00002.Gguf"), &renamed).unwrap();
        assert!(split_shard_in(dir.path(), "m", 2, 2).is_err());
        assert!(split_parts_of(&first).is_none());
        assert!(matches!(ModelFiles::from_gguf(&first), Err(Error::ShardMissing { .. })));
    }
}
