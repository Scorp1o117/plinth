//! `probe`: judge one Hugging Face repository without downloading its weights.
//!
//! Reads the file list, the model info, small config files and file headers by HTTP Range, then derives the
//! model summary, the compatibility verdicts and the memory estimate for the given hardware.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tokio::task::JoinSet;

use crate::client::{HfClient, Usage};
use crate::registry::{RepoApi, RepoInfo, RepoMeta};
use crate::source::RepoSource;
use crate::compat::{self, EngineCompat, EngineId, LlamaCppBuild, ModelKind, Verdict};
use crate::discovery::QuantizedVariants;
use crate::error::{HubError, Result};
use crate::estimate::{
    bits_per_weight, Estimator, Hardware, KvType, ModelShape, Offload, ParamSplit, Plan, ProfileBasis, Recommendation, WeightProfile,
};
use crate::gguf::{file_type_name, GgufHeader, TensorInfo, TypeStat};
use crate::hfconfig::HfConfig;
use crate::remote::{read_gguf_header, read_gguf_header_from, read_gguf_meta, read_gguf_meta_through, read_safetensors_header};
use crate::repo::{self, GgufGroup, GgufKind, RepoFile, RepoLayout};
use crate::safetensors::{self, DtypeStat, StIndex};
use crate::util::human_bytes;

pub const REPORT_SCHEMA: u32 = 2;

/// How much of the first GGUF file of a variant is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadDepth {
    /// All metadata (tokenizer tables included) and every tensor info, also of the other shards: exact
    /// parameter counts, quantisation breakdown and weight split. 6 to 16 MiB per repository.
    #[default]
    Full,
    /// Early stop: only the metadata before the tokenizer is read, no tensor infos, no other shards. Parameter
    /// counts and the weight split are derived from the shape and the file size ([`ParamSplit`]). Tens of KB
    /// per repository. Used for catalog generation and refresh.
    Quick,
}

/// The offload to evaluate with [`AtRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AtOffload {
    /// What the estimator would choose at that context.
    Auto,
    FullGpu,
    /// `--n-cpu-moe N`: experts of the first N layers in RAM.
    CpuMoe(u32),
    /// `-ngl N`.
    GpuLayers(u32),
    CpuOnly,
}

/// Ask for the estimate at a given setting (what `plinth run` or a hand-written command line would use).
#[derive(Debug, Clone, Copy)]
pub struct AtRequest {
    pub context: u64,
    pub offload: AtOffload,
}

#[derive(Debug, Clone)]
pub struct ProbeOptions {
    pub hardware: Hardware,
    pub kv: KvType,
    /// Also read the tensor tables of the other shards of a split GGUF (a few KB each) so the RAM/VRAM
    /// split is exact. The metadata always comes from the first shard only.
    pub read_all_shards: bool,
    pub max_extra_shards: usize,
    /// Choose this variant (substring of the group id or quantisation, case-insensitive) as the one whose header is read.
    pub variant: Option<String>,
    /// For safetensors-only repositories, look for GGUF repositories of the model.
    pub discover_quantized: bool,
    pub max_safetensors_headers: usize,
    pub depth: ReadDepth,
    /// Also report the estimate for this exact setting (`ProbeReport::plan_at`).
    pub at: Option<AtRequest>,
    /// The names of the per-layer embedding tables a native Strata tree may carry, lower-case. The engine side owns
    /// these names ([`plinth_engines::qwen4::native_ple_files`] builds them from its pinned table); the hub only matches
    /// them, so a tree's PLE table is a companion and not a model. Empty means the hub has no list to match.
    pub ple_files: Vec<String>,
}

impl ProbeOptions {
    pub fn new(hardware: Hardware) -> Self {
        ProbeOptions {
            hardware,
            kv: KvType::F16,
            read_all_shards: true,
            max_extra_shards: 64,
            variant: None,
            discover_quantized: true,
            max_safetensors_headers: 16,
            depth: ReadDepth::Full,
            at: None,
            ple_files: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoKind {
    Gguf,
    Safetensors,
    /// Only pickled `.bin` weights.
    PickleOnly,
    Diffusers,
    /// Native packs without standalone GGUF weights.
    NativePacks,
    NoWeights,
}

/// Condensed `Plan` for tables.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlanSummary {
    pub fits: bool,
    pub offload: Offload,
    pub context: u64,
    pub vram_bytes: u64,
    pub ram_bytes: u64,
    pub disk_bytes: u64,
    pub kv_bytes: u64,
}

impl From<&Plan> for PlanSummary {
    fn from(p: &Plan) -> Self {
        PlanSummary {
            fits: p.fits,
            offload: p.offload,
            context: p.context,
            vram_bytes: p.vram_bytes,
            ram_bytes: p.ram_bytes,
            disk_bytes: p.disk_bytes,
            kv_bytes: p.kv_bytes,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Variant {
    pub id: String,
    pub quant: Option<String>,
    pub files: Vec<RepoFile>,
    pub total_bytes: u64,
    pub shards: u32,
    pub complete: bool,
    /// Average bits per weight, from the file size and the parameter count.
    pub bits_per_weight: Option<f64>,
    /// Estimate for this PC (scaled from the header that was read).
    pub plan: Option<PlanSummary>,
    pub llama_cpp: Option<Verdict>,
    /// Engines this exact file was verified on (by SHA-256).
    pub verified_engines: Vec<EngineId>,
    /// This variant's header was read; the others are scaled from it.
    pub header_read: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RopeInfo {
    pub freq_base: Option<f64>,
    pub dimension_count: Option<u64>,
    pub scaling_type: Option<String>,
    pub scaling_factor: Option<f64>,
    pub original_context: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelSummary {
    pub architecture: String,
    pub kind: ModelKind,
    pub name: Option<String>,
    pub size_label: Option<String>,
    pub parameters: u64,
    pub parameters_exact: bool,
    pub layers: u64,
    pub embedding_length: Option<u64>,
    pub feed_forward_length: Option<u64>,
    pub heads: Option<u64>,
    pub kv_heads: Option<u64>,
    /// `key_length` / head size.
    pub head_dim: Option<u64>,
    pub context_length: Option<u64>,
    pub rope: RopeInfo,
    pub sliding_window: Option<u64>,
    pub experts: Option<u64>,
    pub experts_used: Option<u64>,
    pub expert_feed_forward_length: Option<u64>,
    pub vocab_size: Option<u64>,
    pub tokenizer: Option<String>,
    /// `None` when the header was read only up to the tokenizer (quick read): the template sits behind it.
    pub has_chat_template: Option<bool>,
    pub file_type: Option<String>,
    pub quant_types: BTreeMap<String, TypeStat>,
    pub hybrid: bool,
    pub recurrent: bool,
    /// An `mmproj` file is in the repository: image input is possible.
    pub multimodal_projector: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeaderRead {
    /// File whose header gave the metadata.
    pub file: String,
    pub windows: Vec<u64>,
    pub bytes_received: u64,
    pub header_len: u64,
    pub tensors: u64,
    pub metadata_keys: u64,
    pub shards_with_tensor_tables: usize,
    pub extra_shard_bytes: u64,
    pub profile_basis: ProfileBasis,
    pub depth: ReadDepth,
}

#[derive(Debug, Clone, Serialize)]
pub struct NativePack {
    pub file: RepoFile,
    pub strata_verified: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConvertEstimate {
    pub quant: String,
    pub bytes: u64,
    pub plan: PlanSummary,
}

#[derive(Debug, Clone, Serialize)]
pub struct SafetensorsReport {
    pub shards: usize,
    pub total_bytes: u64,
    pub parameters: u64,
    pub parameters_extrapolated: bool,
    pub dtypes: BTreeMap<String, DtypeStat>,
    pub index: Option<StIndex>,
    pub headers_read: usize,
    pub hf_config: Option<HfConfig>,
    /// What the model would need after conversion to GGUF (estimates).
    pub if_converted: Vec<ConvertEstimate>,
    pub quantized: Option<QuantizedVariants>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProbeReport {
    pub schema: u32,
    /// Everything about memory below is an estimate.
    pub label: &'static str,
    pub repo: String,
    pub revision: String,
    /// The registry whose file list supplied the sizes and hashes (`huggingface` / `modelscope`).
    pub source: RepoSource,
    pub resolved_sha: Option<String>,
    /// The base URL of that registry that answered.
    pub endpoint: String,
    pub kind: RepoKind,
    pub info: RepoInfo,
    pub file_count: usize,
    pub total_bytes: u64,
    pub model: Option<ModelSummary>,
    pub variants: Vec<Variant>,
    pub recommended_variant: Option<String>,
    pub recommendation: Option<Recommendation>,
    /// Verdicts for the recommended variant, one per engine, in [`EngineId::ALL`] order: a fact per engine, not a recommendation.
    /// The order Plinth recommends engines in (RTX 50 -> Basalt first, llama.cpp last) is decided in `plinth-engines`'s
    /// `recommend` module, which every place that offers a choice uses.
    pub compat: Vec<EngineCompat>,
    pub mmproj: Vec<GgufGroup>,
    pub other_gguf: Vec<GgufGroup>,
    pub native_packs: Vec<NativePack>,
    /// Full tree for native formats whose adapters require exact companion paths.
    #[serde(skip)]
    pub repo_files: Vec<RepoFile>,
    pub safetensors: Option<SafetensorsReport>,
    pub config_files: repo::ConfigFiles,
    pub header: Option<HeaderRead>,
    pub hardware: Hardware,
    pub llama_cpp_tag: String,
    /// Bytes of response bodies read for this probe (no weights).
    pub usage: Usage,
    pub notes: Vec<String>,
    /// The estimate for the setting asked for with `ProbeOptions::at`, for the recommended variant.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_at: Option<Plan>,
    /// Shape and weight structure of the header that was read (used by the catalog; not part of the JSON).
    #[serde(skip)]
    pub shape: Option<ModelShape>,
    #[serde(skip)]
    pub profile: Option<WeightProfile>,
}

struct GroupRead {
    header: GgufHeader,
    file: String,
    windows: Vec<u64>,
    bytes_received: u64,
    tensors: Vec<TensorInfo>,
    shards_with_tables: usize,
    complete: bool,
    extra_bytes: u64,
}

fn lc(s: &str) -> String {
    s.to_ascii_lowercase()
}

/// The group whose header is read: the requested one, else a typical 4-bit quantisation, else the smallest.
/// GGUF ids omit the extension and split suffix. Match actual files as well.
pub fn matches_variant(id: &str, quant: Option<&str>, files: &[RepoFile], want: &str) -> bool {
    let w = lc(want);
    !w.is_empty() && (lc(id).contains(&w) || quant.is_some_and(|q| lc(q) == w)
        || files.iter().any(|f| lc(&f.path) == w || lc(f.name()) == w))
}

fn pick_representative<'a>(groups: &[&'a GgufGroup], want: Option<&str>) -> Option<&'a GgufGroup> {
    let usable: Vec<&GgufGroup> = groups.iter().copied().filter(|g| g.complete).collect();
    if let Some(w) = want {
        // Repositories are case-sensitive. A literal path wins over folded matches.
        if let Some(g) = usable.iter().find(|g| g.files.iter().any(|f| f.path == w)) {
            return Some(g);
        }
        if let Some(g) = usable.iter().find(|g| g.files.iter().any(|f| f.name() == w)) {
            return Some(g);
        }
        let w = lc(w);
        if let Some(g) = usable.iter().find(|g| g.files.iter().any(|f| lc(&f.path) == w)) {
            return Some(g);
        }
        if let Some(g) = usable.iter().find(|g| lc(&g.id) == w || g.quant.as_deref().map(lc).as_deref() == Some(w.as_str())) {
            return Some(g);
        }
        if let Some(g) = usable.iter().find(|g| matches_variant(&g.id, g.quant.as_deref(), &g.files, &w)) {
            return Some(g);
        }
    }
    for pref in ["q4_k_m", "ud-q4_k_m", "q4_k_xl", "ud-q4_k_xl", "q4_k_s", "q5_k_m", "q8_0", "q4_0", "mxfp4"] {
        if let Some(g) = usable.iter().find(|g| g.quant.as_deref().map(lc).as_deref() == Some(pref)) {
            return Some(g);
        }
    }
    usable.iter().min_by_key(|g| g.total_bytes).copied()
}

async fn read_group(client: &std::sync::Arc<dyn RepoApi>, repo: &str, rev: &str, g: &GgufGroup, opts: &ProbeOptions) -> Result<GroupRead> {
    let first = g.first();
    if opts.depth == ReadDepth::Quick {
        // Early stop: the shape keys only. No tensor infos, so the other shards are not read either.
        let mut r = read_gguf_meta(client, repo, rev, &first.path, Some(first.size)).await?;
        // Stopped at the tokenizer without the shape keys, for an architecture llama.cpp knows: the file writes its keys
        // after the tokenizer. Read through it (rare). Unknown architectures (speech, image models) stay cheap.
        let arch = r.header.architecture().unwrap_or("(unknown)").to_string();
        if r.header.arch_u64("block_count").is_none() && LlamaCppBuild::pinned().supports(&arch) {
            let first_pass = r.bytes_received;
            r = read_gguf_meta_through(client, repo, rev, &first.path, Some(first.size)).await?;
            r.windows.insert(0, first_pass);
        }
        let complete = g.complete;
        return Ok(GroupRead {
            header: r.header,
            file: first.path.clone(),
            windows: r.windows,
            bytes_received: r.bytes_received,
            tensors: Vec::new(),
            shards_with_tables: 0,
            complete,
            extra_bytes: 0,
        });
    }
    let r = read_gguf_header(client, repo, rev, &first.path, Some(first.size)).await?;
    let mut tensors = r.header.tensors.clone();
    let mut shards = 1usize;
    let mut extra_bytes = 0u64;
    let mut complete = g.files.len() == 1;
    if g.files.len() > 1 && opts.read_all_shards {
        let rest: Vec<RepoFile> = g.files.iter().skip(1).take(opts.max_extra_shards).cloned().collect();
        complete = rest.len() == g.files.len() - 1;
        let mut set = JoinSet::new();
        for f in rest {
            let (c, repo, rev) = (client.clone(), repo.to_string(), rev.to_string());
            set.spawn(async move { read_gguf_header_from(&c, &repo, &rev, &f.path, Some(f.size), 64 << 10).await });
        }
        while let Some(res) = set.join_next().await {
            match res {
                Ok(Ok(sr)) => {
                    extra_bytes += sr.bytes_received;
                    shards += 1;
                    tensors.extend(sr.header.tensors);
                }
                // a shard table that cannot be read only makes the split less exact
                _ => complete = false,
            }
        }
    }
    Ok(GroupRead {
        header: r.header,
        file: first.path.clone(),
        windows: r.windows,
        bytes_received: r.bytes_received,
        tensors,
        shards_with_tables: shards,
        complete,
        extra_bytes,
    })
}

fn summarize(h: &GgufHeader, shape: &ModelShape, params: u64, params_exact: bool, build: &LlamaCppBuild, stats: BTreeMap<String, TypeStat>, mmproj: bool) -> ModelSummary {
    let arch = h.architecture().unwrap_or("").to_string();
    let t = build.traits(&arch);
    let kvh = h.arch_max("attention.head_count_kv");
    let key_len = h.arch_u64("attention.key_length").or_else(|| {
        let (e, hd) = (h.arch_u64("embedding_length")?, h.arch_max("attention.head_count")?);
        (hd > 0).then(|| e / hd)
    });
    ModelSummary {
        kind: build.kind_of(&arch),
        name: h.get_str("general.name").map(str::to_string),
        size_label: h.get_str("general.size_label").map(str::to_string),
        parameters: params,
        parameters_exact: params_exact,
        layers: shape.n_layer as u64,
        embedding_length: h.arch_u64("embedding_length"),
        feed_forward_length: h.arch_max("feed_forward_length"),
        heads: h.arch_max("attention.head_count"),
        kv_heads: kvh,
        head_dim: key_len,
        context_length: h.arch_u64("context_length"),
        rope: RopeInfo {
            freq_base: h.arch_f64("rope.freq_base"),
            dimension_count: h.arch_u64("rope.dimension_count"),
            scaling_type: h.arch_key("rope.scaling.type").and_then(|v| v.as_str()).map(str::to_string),
            scaling_factor: h.arch_f64("rope.scaling.factor"),
            original_context: h.arch_u64("rope.scaling.original_context_length"),
        },
        sliding_window: h.arch_u64("attention.sliding_window"),
        experts: h.arch_u64("expert_count"),
        experts_used: h.arch_u64("expert_used_count"),
        expert_feed_forward_length: h.arch_u64("expert_feed_forward_length"),
        vocab_size: shape.n_vocab,
        tokenizer: h.get_str("tokenizer.ggml.model").map(str::to_string),
        has_chat_template: if h.partial { None } else { Some(h.get("tokenizer.chat_template").is_some()) },
        file_type: h.get_u64("general.file_type").map(file_type_name),
        quant_types: stats,
        hybrid: t.hybrid,
        recurrent: t.recurrent,
        multimodal_projector: mmproj,
        architecture: arch,
    }
}

/// Score used to pick the variant to recommend (lower is better): where it runs, with a penalty for very low-bit
/// quantisations (an acceptable 3.5+ bit file that needs MoE offload beats a 1-bit file that fits the GPU), then
/// quality capped at 6 bits.
fn variant_score(plan: &Plan, bpw: f64) -> Option<(u8, i64)> {
    if !plan.fits {
        return None;
    }
    let class = match plan.offload {
        Offload::FullGpu if plan.context >= 8192 => 0,
        Offload::FullGpu => 1,
        Offload::CpuMoe { .. } => 2,
        Offload::GpuLayers { gpu_layers, total_layers } if gpu_layers * 2 >= total_layers => 3,
        Offload::GpuLayers { .. } => 4,
        Offload::CpuOnly => 5,
    };
    let class = class * 2 + if bpw >= 3.5 { 0 } else if bpw >= 2.5 { 3 } else { 6 };
    // quality counts up to about 6 bits; beyond that the extra size buys almost nothing for chat
    let q = if bpw < 3.0 { bpw - 2.0 } else { bpw.min(6.0) };
    Some((class, -((q * 100.0) as i64)))
}

pub async fn probe(client: &HfClient, repo_id: &str, rev: &str, opts: &ProbeOptions) -> Result<ProbeReport> {
    let c: std::sync::Arc<dyn RepoApi> = std::sync::Arc::new(client.clone());
    probe_with(&c, repo_id, rev, opts).await
}

/// The registry-neutral probe: `client` is a [`HfClient`] or a [`crate::modelscope::MsClient`].
pub async fn probe_with(client: &std::sync::Arc<dyn RepoApi>, repo_id: &str, rev: &str, opts: &ProbeOptions) -> Result<ProbeReport> {
    let u0 = client.usage();
    let (files_res, info_res) = tokio::join!(client.list_files(repo_id, rev), client.model_info(repo_id, rev));
    probe_files(client, repo_id, rev, opts, u0, files_res?, info_res).await
}

/// Resolve the reference before listing files or reading headers, so the report's file identity
/// and the revision used to download it cannot disagree if a branch moves during discovery.
pub async fn probe_pinned(client: &HfClient, repo_id: &str, rev: &str, opts: &ProbeOptions) -> Result<ProbeReport> {
    let c: std::sync::Arc<dyn RepoApi> = std::sync::Arc::new(client.clone());
    probe_pinned_with(&c, repo_id, rev, opts).await
}

/// [`probe_pinned`] over either registry. A commit the registry names is used as the file-list
/// revision, so a branch move cannot make the report and the download disagree.
pub async fn probe_pinned_with(client: &std::sync::Arc<dyn RepoApi>, repo_id: &str, rev: &str, opts: &ProbeOptions) -> Result<ProbeReport> {
    let u0 = client.usage();
    let info = client.model_info(repo_id, rev).await;
    // A mirror without model info can still supply existing GGUF listings. Native selection
    // requires a commit, so its eligibility check refuses symbolic refs in that case.
    let resolved = if is_commit(rev) {
        rev
    } else {
        info.as_ref().ok().and_then(|m| m.resolved_sha.as_deref()).filter(|s| is_commit(s)).unwrap_or(rev)
    }
    .to_string();
    let files = client.list_files(repo_id, &resolved).await?;
    probe_files(client, repo_id, &resolved, opts, u0, files, info).await
}

pub fn is_commit(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn probe_files(client: &std::sync::Arc<dyn RepoApi>, repo_id: &str, rev: &str, opts: &ProbeOptions, u0: Usage, (files, endpoint): (Vec<RepoFile>, String), info_res: Result<RepoMeta>) -> Result<ProbeReport> {
    let mut notes: Vec<String> = Vec::new();
    let (resolved_sha, info) = match info_res {
        Ok(meta) => (meta.resolved_sha, meta.info),
        Err(e) => {
            notes.push(format!("Model info unavailable ({e}); the file list is still complete."));
            (None, RepoInfo::default())
        }
    };
    let source = client.source();
    if source == RepoSource::ModelScope {
        notes.push(format!(
            "Files, sizes and SHA-256 come from ModelScope ({endpoint}); ModelScope publishes a digest for plain files too, so this list is an identity the download can be verified against."
        ));
    }
    if let Some(g) = &info.gated {
        let registry = if source == RepoSource::ModelScope { "ModelScope" } else { "Hugging Face" };
        notes.push(format!("This repository is gated ({g}): downloading needs a {registry} login that accepted its terms. Headers were read anyway."));
    }
    let layout = repo::layout(&files, &opts.ple_files);
    let build = LlamaCppBuild::pinned();
    let hw = &opts.hardware;

    let models: Vec<&GgufGroup> = layout.models().collect();
    let mut report = ProbeReport {
        schema: REPORT_SCHEMA,
        label: "estimate",
        repo: repo_id.to_string(),
        revision: rev.to_string(),
        source,
        resolved_sha,
        endpoint,
        kind: RepoKind::NoWeights,
        info,
        file_count: layout.file_count,
        total_bytes: layout.total_bytes,
        model: None,
        variants: vec![],
        recommended_variant: None,
        recommendation: None,
        compat: vec![],
        mmproj: layout.mmproj().cloned().collect(),
        other_gguf: layout.gguf.iter().filter(|g| matches!(g.kind, GgufKind::Imatrix | GgufKind::Lora | GgufKind::Draft | GgufKind::Ple)).cloned().collect(),
        native_packs: layout
            .native_packs
            .iter()
            .map(|f| NativePack {
                strata_verified: f.sha256.as_deref().and_then(|s| compat::verified().lookup(EngineId::Strata, s)).is_some(),
                file: f.clone(),
            })
            .collect(),
        repo_files: files,
        safetensors: None,
        config_files: layout.configs.clone(),
        header: None,
        hardware: hw.clone(),
        llama_cpp_tag: build.tag.clone(),
        usage: Usage::default(),
        notes,
        plan_at: None,
        shape: None,
        profile: None,
    };

    if !models.is_empty() {
        report.kind = RepoKind::Gguf;
        if let Err(e) = probe_gguf(client, repo_id, rev, opts, &layout, &models, &mut report).await {
            if layout.native_packs.is_empty() { return Err(e); }
            report.notes.push(format!("GGUF inspection failed: {e}"));
        }
        if report.model.is_none() && !layout.native_packs.is_empty() { report.kind = RepoKind::NativePacks; }
    } else if !layout.native_packs.is_empty() {
        report.kind = RepoKind::NativePacks;
    } else if layout.safetensors.is_some() {
        report.kind = RepoKind::Safetensors;
        probe_safetensors(client, repo_id, rev, opts, &layout, &mut report).await?;
    } else if layout.is_diffusers {
        report.kind = RepoKind::Diffusers;
        report.notes.push("This is a diffusers pipeline (image/video generation), not a language model.".into());
    } else if !layout.pickle_weights.is_empty() {
        report.kind = RepoKind::PickleOnly;
        report.notes.push("Only pickled PyTorch weights (.bin/.pt): they cannot be read safely without running code, and llama.cpp cannot load them. Look for a safetensors or GGUF version.".into());
    } else {
        report.notes.push("No model weights found in this repository (no GGUF, safetensors or pickle files).".into());
    }
    if !layout.native_packs.is_empty() {
        report.notes.push("A native pack's file extension identifies its engine. The pack and any companion files must satisfy that engine's requirements.".into());
        if matches!(report.kind, RepoKind::NativePacks) && layout.native_packs.iter().any(|f| f.name().to_ascii_lowercase().ends_with(".strata")) {
            let verified_sha = report.native_packs.iter().find(|p| p.strata_verified).and_then(|p| p.file.sha256.as_deref());
            report.compat = vec![compat::judge_qwen_engines(EngineId::Strata, "qwen4exp", verified_sha, hw)];
        }
    }
    report.usage = client.usage().since(u0);
    Ok(report)
}

async fn probe_gguf(
    client: &std::sync::Arc<dyn RepoApi>,
    repo: &str,
    rev: &str,
    opts: &ProbeOptions,
    layout: &RepoLayout,
    models: &[&GgufGroup],
    report: &mut ProbeReport,
) -> Result<()> {
    let build = LlamaCppBuild::pinned();
    let hw = &opts.hardware;
    let mut rep = pick_representative(models, opts.variant.as_deref()).ok_or_else(|| {
        HubError::Input("every GGUF model in this repository is an incomplete split (a shard is missing)".into())
    })?;
    // A "model" whose tensors have no transformer layers is a companion table (per-layer or Engram embeddings);
    // it is not offered as a variant. Try the next candidates (smallest first) a few times.
    let mut companions: Vec<String> = Vec::new();
    let mut gr = read_group(client, repo, rev, rep, opts).await?;
    // Without tensor infos (quick read) the block count says whether there are transformer layers.
    // A quick read also compares the file size with the parameter count the shape implies: a speculative-decoding head
    // declares a block count too, but its file is far too small for it (below 0.75 bits per weight; the smallest real
    // quantisations are above 1.5).
    // LoRA tensors can have blk.* names too. Their declared file type takes precedence.
    let is_adapter = |h: &GgufHeader| h.get_str("general.type").is_some_and(|t| t.eq_ignore_ascii_case("adapter"));
    let not_a_model = |gr: &GroupRead, file_bytes: u64| {
        if is_adapter(&gr.header) {
            return true;
        }
        let layers = if gr.header.partial { gr.header.arch_u64("block_count").unwrap_or(0) > 0 } else { gr.tensors.iter().any(|t| t.name.starts_with("blk.")) };
        let arch = gr.header.architecture().unwrap_or("");
        let too_small = gr.header.partial
            && ModelShape::from_gguf(&gr.header, &build.traits(arch))
                .map(|s| {
                    let params = ParamSplit::from_header(&gr.header, &s).total().max(1);
                    (file_bytes as f64 * 8.0 / params as f64) < 0.75
                })
                .unwrap_or(false);
        !layers || too_small || build.kind_of(arch) == ModelKind::DraftHead
    };
    while not_a_model(&gr, rep.total_bytes) && companions.len() < 3 {
        let next = models.iter().copied().filter(|g| g.complete && g.id != rep.id && !companions.contains(&g.id)).min_by_key(|g| g.total_bytes);
        let Some(next) = next else { break };
        companions.push(rep.id.clone());
        rep = next;
        gr = read_group(client, repo, rev, rep, opts).await?;
    }
    let all_models = models;
    let kept: Vec<&GgufGroup>;
    let models: &[&GgufGroup] = if companions.is_empty() || not_a_model(&gr, rep.total_bytes) {
        all_models
    } else {
        for c in &companions {
            report.notes.push(format!("{c} is a companion table or a speculative-decoding draft head, not a model that runs alone; it is not listed as a variant."));
        }
        kept = all_models.iter().copied().filter(|g| !companions.contains(&g.id)).collect();
        &kept
    };
    if let Some(w) = &opts.variant {
        if !matches_variant(&rep.id, rep.quant.as_deref(), &rep.files, w) {
            report.notes.push(format!("No variant matches {w:?}; used {} instead.", rep.id));
        }
    }
    let h = &gr.header;
    let arch = h.architecture().unwrap_or("").to_string();
    let traits = build.traits(&arch);
    report.header = Some(HeaderRead {
        file: gr.file.clone(),
        windows: gr.windows.clone(),
        bytes_received: gr.bytes_received,
        header_len: h.header_len,
        tensors: h.tensor_count,
        metadata_keys: h.kv_count,
        shards_with_tensor_tables: gr.shards_with_tables,
        extra_shard_bytes: gr.extra_bytes,
        profile_basis: if gr.header.partial {
            ProfileBasis::Synthetic
        } else if gr.complete {
            ProfileBasis::AllTensors
        } else {
            ProfileBasis::FirstShardScaled
        },
        depth: opts.depth,
    });

    let has_layers = if h.partial { h.arch_u64("block_count").unwrap_or(0) > 0 } else { gr.tensors.iter().any(|t| t.name.starts_with("blk.")) };
    if is_adapter(h) {
        report.notes.push(format!("{} is a LoRA adapter. It needs a base model and cannot run alone.", rep.id));
        return Ok(());
    }
    if !has_layers {
        report.notes.push(format!(
            "{} has no transformer layers: it is a companion table (for example per-layer embeddings), not a model that runs alone.",
            rep.id
        ));
        let sha = rep.first().sha256.as_deref();
        let incomplete: Vec<&GgufGroup> = all_models.iter().copied().filter(|g| !g.complete).collect();
        // An architecture llama.cpp cannot run (audio, VAD, encoders) is reported as that, not as a companion table.
        let by_arch = compat::judge_llama_cpp(&arch, None, sha);
        let verdict = if !arch.is_empty() && matches!(by_arch.verdict, Verdict::Unsupported { .. }) {
            by_arch
        } else if !incomplete.is_empty() {
            for g in &incomplete {
                report.variants.push(Variant {
                    id: g.id.clone(),
                    quant: g.quant.clone(),
                    files: g.files.clone(),
                    total_bytes: g.total_bytes,
                    shards: g.shards_expected,
                    complete: false,
                    bits_per_weight: None,
                    plan: None,
                    llama_cpp: Some(Verdict::Unsupported { cause: compat::Cause::Files, reason: format!("Shard missing: {} of {} files present.", g.files.len(), g.shards_expected) }),
                    verified_engines: vec![],
                    header_read: false,
                });
            }
            EngineCompat {
                engine: EngineId::LlamaCpp,
                verdict: Verdict::Unsupported {
                    cause: compat::Cause::Files,
                    reason: format!("Every model variant in this repository is an incomplete split ({} variants miss a shard); the only complete GGUF is a companion table.", incomplete.len()),
                },
                verified: false,
                experimental: false,
                reasons: vec![],
                engine_build: Some(format!("llama.cpp {}", build.tag)),
            }
        } else {
            EngineCompat {
                engine: EngineId::LlamaCpp,
                verdict: Verdict::Unsupported { cause: compat::Cause::Files, reason: "This GGUF has no transformer layers; it is a companion file of another model.".into() },
                verified: false,
                experimental: false,
                reasons: vec![],
                engine_build: Some(format!("llama.cpp {}", build.tag)),
            }
        };
        report.compat = vec![verdict];
        return Ok(());
    }
    // A full tensor table can prove this is a model even without standard shape keys.
    // Only offer the inspected group in this case: no extrapolation to other files.
    if !h.partial && (h.architecture().is_none() || h.arch_u64("block_count").is_none()) {
        let compat = compat::judge_llama_cpp(&arch, None, rep.first().sha256.as_deref());
        report.notes.push("Transformer layers found, but the header lacks standard shape keys. Memory use is unknown.".into());
        report.variants.push(Variant {
            id: rep.id.clone(), quant: rep.quant.clone(), files: rep.files.clone(),
            total_bytes: rep.total_bytes, shards: rep.shards_expected, complete: rep.complete,
            bits_per_weight: None, plan: None, llama_cpp: Some(compat.verdict.clone()),
            verified_engines: Vec::new(), header_read: true,
        });
        report.compat = vec![compat];
        report.recommended_variant = Some(rep.id.clone());
        return Ok(());
    }
    let shape = ModelShape::from_gguf(h, &traits)?;
    // parameters: exact when every shard table was read, otherwise scaled by bytes; from the shape in a quick read
    let split = h.partial.then(|| ParamSplit::from_header(h, &shape));
    let seen_bytes: u64 = gr.tensors.iter().map(|t| t.n_bytes).sum();
    let seen_params: u64 = gr.tensors.iter().map(|t| t.n_elements).sum();
    let params_exact = gr.complete && split.is_none();
    let params = match &split {
        Some(s) => s.total(),
        None if params_exact || seen_bytes == 0 => seen_params,
        None => (seen_params as f64 * rep.total_bytes as f64 / seen_bytes as f64) as u64,
    };
    let mut stats: BTreeMap<String, TypeStat> = BTreeMap::new();
    for t in &gr.tensors {
        let e = stats.entry(t.type_name()).or_default();
        e.tensors += 1;
        e.params += t.n_elements;
        e.bytes += t.n_bytes;
    }
    if split.is_some() {
        report.notes.push("Quick read: the tensor table was not read, so parameter counts and the split of the weights between GPU and RAM are derived from the shape and the file size (approximate). Use a full probe for exact figures.".into());
    }
    let profile = match &split {
        Some(s) => WeightProfile::from_split(s, rep.total_bytes),
        None => WeightProfile::from_tensors(&gr.tensors, shape.n_layer, rep.total_bytes, gr.complete),
    };
    let rep_bpw = if params > 0 { rep.total_bytes as f64 * 8.0 / params as f64 } else { 0.0 };
    report.model = Some(summarize(h, &shape, params, params_exact, build, stats, layout.mmproj().next().is_some()));
    report.notes.extend(shape.notes.iter().cloned());
    report.shape = Some(shape.clone());
    report.profile = Some(profile.clone());

    // variants
    let mut best: Option<(((u8, i64), u64), usize)> = None;
    let mut rec_by_variant: Vec<Option<Recommendation>> = Vec::new();
    for g in models {
        let sha = g.first().sha256.clone();
        let verified_engines: Vec<EngineId> = EngineId::ALL
            .iter()
            .copied()
            .filter(|e| sha.as_deref().map(|s| compat::verified().lookup(*e, s).is_some()).unwrap_or(false))
            .collect();
        let is_rep = g.id == rep.id;
        // nominal bits per weight from the quantisation name; derived from the file size when the name has none
        let bpw = g
            .quant
            .as_deref()
            .and_then(bits_per_weight)
            .or_else(|| (rep_bpw > 0.0 && rep.total_bytes > 0).then(|| rep_bpw * g.total_bytes as f64 / rep.total_bytes as f64));
        let (plan, rec, verdict) = if g.complete {
            let w = if is_rep { profile.clone() } else { profile.scaled_to(g.total_bytes) };
            let mut est = Estimator::new(&shape, &w, hw);
            est.kv = opts.kv;
            let r = est.recommend();
            let v = compat::judge_llama_cpp(&arch, Some(&r.plan), sha.as_deref()).verdict;
            (Some(PlanSummary::from(&r.plan)), Some(r), Some(v))
        } else {
            let v = Verdict::Unsupported { cause: compat::Cause::Files, reason: format!("Shard missing: {} of {} files present.", g.files.len(), g.shards_expected) };
            (None, None, Some(v))
        };
        // a file far smaller than its label allows (a stub or helper) is listed but never recommended
        let plausible = bpw.map(|b| crate::catalog::plausible_size(g.total_bytes, params, b)).unwrap_or(true);
        if let (Some(r), Some(b), true) = (&rec, bpw, plausible) {
            if let Some(sc) = variant_score(&r.plan, b) {
                let key = (sc, g.total_bytes);
                if best.as_ref().map(|(s, _)| key < *s).unwrap_or(true) {
                    best = Some((key, report.variants.len()));
                }
            }
        }
        rec_by_variant.push(rec);
        report.variants.push(Variant {
            id: g.id.clone(),
            quant: g.quant.clone(),
            files: g.files.clone(),
            total_bytes: g.total_bytes,
            shards: g.shards_expected,
            complete: g.complete,
            bits_per_weight: bpw.map(|b| (b * 100.0).round() / 100.0),
            plan,
            llama_cpp: verdict,
            verified_engines,
            header_read: is_rep,
        });
    }
    // The requested variant wins over the score; otherwise the best-scoring one; if nothing fits, the smallest.
    let pick = if opts.variant.is_some() {
        report.variants.iter().position(|v| v.id == rep.id)
    } else {
        best.map(|(_, i)| i).or_else(|| report.variants.iter().enumerate().filter(|(_, v)| v.complete).min_by_key(|(_, v)| v.total_bytes).map(|(i, _)| i))
    };
    if let Some(i) = pick {
        let v = &report.variants[i];
        let g = models[i];
        let sha = g.first().sha256.clone();
        report.recommended_variant = Some(v.id.clone());
        let r = rec_by_variant[i].take();
        let mut compat_list = vec![compat::judge_llama_cpp(&arch, r.as_ref().map(|r| &r.plan), sha.as_deref())];
        for e in [EngineId::Strata, EngineId::PolyStrata, EngineId::Basalt] {
            compat_list.push(compat::judge_qwen_engines(e, &arch, sha.as_deref(), hw));
        }
        report.compat = compat_list;
        for e in [EngineId::Strata, EngineId::PolyStrata, EngineId::Basalt] {
            if report.variants[i].verified_engines.contains(&e) {
                continue;
            }
            if let Some(other) = report.variants.iter().find(|v| v.verified_engines.contains(&e)) {
                report.notes.push(format!(
                    "{} is verified on another variant of this repository: {} (use --variant {} to judge it).",
                    e.label(),
                    other.id,
                    other.quant.as_deref().unwrap_or(&other.id)
                ));
            }
        }
        report.recommendation = r;
        if let Some(at) = &opts.at {
            let w = if g.id == rep.id { profile.clone() } else { profile.scaled_to(g.total_bytes) };
            let mut est = Estimator::new(&shape, &w, hw);
            est.kv = opts.kv;
            let n = shape.n_layer;
            let offload = match at.offload {
                AtOffload::Auto => est.best_at(at.context).offload,
                AtOffload::FullGpu => Offload::FullGpu,
                AtOffload::CpuMoe(m) => Offload::CpuMoe { cpu_moe_layers: m, total_layers: n },
                AtOffload::GpuLayers(l) => Offload::GpuLayers { gpu_layers: l, total_layers: n },
                AtOffload::CpuOnly => Offload::CpuOnly,
            };
            report.plan_at = Some(est.plan_for(at.context, offload));
        }
        if report.variants.iter().filter(|v| v.complete).count() > 1 {
            report.notes.push("Memory figures for variants other than the one whose header was read are scaled from it (same layer structure, different file size).".into());
        }
    }
    Ok(())
}

async fn probe_safetensors(
    client: &std::sync::Arc<dyn RepoApi>,
    repo: &str,
    rev: &str,
    opts: &ProbeOptions,
    layout: &RepoLayout,
    report: &mut ProbeReport,
) -> Result<()> {
    let build = LlamaCppBuild::pinned();
    let hw = &opts.hardware;
    let set = layout.safetensors.as_ref().expect("checked by caller");
    let hf = match &layout.configs.config {
        Some(f) if f.size <= 4 << 20 => HfConfig::parse(&client.get_file(repo, rev, &f.path, 4 << 20).await?).ok(),
        _ => None,
    };
    if hf.is_none() {
        report.notes.push("config.json is missing or unreadable: the shape of the model is unknown.".into());
    }
    let index = match &set.index {
        Some(f) if f.size <= 16 << 20 => match client.get_file(repo, rev, &f.path, 16 << 20).await {
            Ok(b) => safetensors::parse_index(&b).ok(),
            Err(_) => None,
        },
        _ => None,
    };
    // headers of up to N shards, in parallel
    let to_read: Vec<RepoFile> = set.shards.iter().take(opts.max_safetensors_headers).cloned().collect();
    let mut tasks = JoinSet::new();
    for f in to_read {
        let (c, repo, rev) = (client.clone(), repo.to_string(), rev.to_string());
        tasks.spawn(async move { read_safetensors_header(&c, &repo, &rev, &f.path).await.map(|r| (f.size, r)) });
    }
    let mut dtypes: BTreeMap<String, DtypeStat> = BTreeMap::new();
    let (mut params, mut read_bytes, mut headers) = (0u64, 0u64, 0usize);
    while let Some(res) = tasks.join_next().await {
        if let Ok(Ok((size, r))) = res {
            headers += 1;
            read_bytes += size;
            params += r.header.params();
            for (k, v) in r.header.by_dtype() {
                let e = dtypes.entry(k).or_default();
                e.tensors += v.tensors;
                e.params += v.params;
                e.bytes += v.bytes;
            }
        }
    }
    let extrapolated = headers < set.shards.len() && read_bytes > 0;
    if extrapolated {
        let f = set.total_bytes as f64 / read_bytes as f64;
        params = (params as f64 * f) as u64;
        for v in dtypes.values_mut() {
            v.tensors = (v.tensors as f64 * f) as u64;
            v.params = (v.params as f64 * f) as u64;
            v.bytes = (v.bytes as f64 * f) as u64;
        }
        report.notes.push(format!("Read {headers} of {} shard headers; parameter counts are scaled by file size.", set.shards.len()));
    }

    let quantized = if opts.discover_quantized { client.quantized_variants(repo, 30).await.ok() } else { None };
    let n_gguf = quantized.as_ref().map(|q| q.gguf.len()).unwrap_or(0);

    let mut if_converted = Vec::new();
    let mut plan_q4: Option<Plan> = None;
    if let Some(hf) = &hf {
        {
            let traits = build.match_hf(hf.model_type.as_deref(), &hf.architectures).map(|m| build.traits(&m.gguf_arch)).unwrap_or_default();
            if let Ok(shape) = ModelShape::from_hf_config(hf, &traits) {
                let expert_frac = match (hf.n_experts, hf.moe_intermediate_size, hf.hidden_size, hf.num_hidden_layers) {
                    (Some(e), Some(mi), Some(h), Some(l)) if e > 1 && params > 0 => ((l * e * 3 * h * mi) as f64 / params as f64).min(0.97),
                    _ => 0.0,
                };
                let embed_frac = match (hf.vocab_size, hf.hidden_size) {
                    (Some(v), Some(h)) if params > 0 => ((v * h) as f64 / params as f64).min(0.25),
                    _ => 0.03,
                };
                for q in ["Q4_K_M", "Q8_0"] {
                    let bytes = (params as f64 * bits_per_weight(q).unwrap_or(4.89) / 8.0) as u64;
                    let w = WeightProfile::synthetic(bytes, shape.n_layer, expert_frac, embed_frac);
                    let mut est = Estimator::new(&shape, &w, hw);
                    est.kv = opts.kv;
                    let r = est.recommend();
                    if q == "Q4_K_M" {
                        plan_q4 = Some(r.plan.clone());
                        report.recommendation = Some(r.clone());
                    }
                    if_converted.push(ConvertEstimate { quant: q.to_string(), bytes, plan: PlanSummary::from(&r.plan) });
                }
                report.notes.extend(shape.notes.iter().cloned());
                report.model = Some(ModelSummary {
                    architecture: hf.model_type.clone().unwrap_or_default(),
                    kind: ModelKind::Chat,
                    name: Some(repo.rsplit('/').next().unwrap_or(repo).to_string()),
                    size_label: None,
                    parameters: params,
                    parameters_exact: !extrapolated,
                    layers: shape.n_layer as u64,
                    embedding_length: hf.hidden_size,
                    feed_forward_length: hf.intermediate_size,
                    heads: hf.num_attention_heads,
                    kv_heads: hf.num_key_value_heads,
                    head_dim: hf.head_dim,
                    context_length: hf.max_position_embeddings,
                    rope: RopeInfo { freq_base: hf.rope_theta, dimension_count: None, scaling_type: None, scaling_factor: None, original_context: None },
                    sliding_window: hf.sliding_window,
                    experts: hf.n_experts,
                    experts_used: hf.experts_per_token,
                    expert_feed_forward_length: hf.moe_intermediate_size,
                    vocab_size: hf.vocab_size,
                    tokenizer: None,
                    has_chat_template: Some(layout.configs.chat_template.is_some()),
                    file_type: dtypes.iter().max_by_key(|(_, v)| v.bytes).map(|(k, _)| k.clone()),
                    quant_types: BTreeMap::new(),
                    hybrid: traits.hybrid,
                    recurrent: traits.recurrent,
                    multimodal_projector: hf.multimodal,
                });
            }
        }
    }
    report.compat = match &hf {
        Some(hf) => vec![compat::judge_safetensors(hf, n_gguf, plan_q4.as_ref())],
        None => vec![],
    };
    if n_gguf == 0 && opts.discover_quantized {
        report.notes.push("No GGUF repository of this model was found on the Hub.".into());
    }
    report.notes.push(format!(
        "Safetensors weights are {}. Conversion to GGUF and the figures under if_converted are estimates.",
        human_bytes(set.total_bytes)
    ));
    report.safetensors = Some(SafetensorsReport {
        shards: set.shards.len(),
        total_bytes: set.total_bytes,
        parameters: params,
        parameters_extrapolated: extrapolated,
        dtypes,
        index,
        headers_read: headers,
        hf_config: hf,
        if_converted,
        quantized,
    });
    Ok(())
}

pub fn offload_label(o: &Offload) -> String {
    match o {
        Offload::FullGpu => "fully on the GPU".to_string(),
        Offload::GpuLayers { gpu_layers, total_layers } => format!("{gpu_layers}/{total_layers} layers on the GPU"),
        Offload::CpuMoe { cpu_moe_layers, total_layers } => format!("experts of {cpu_moe_layers}/{total_layers} layers in RAM"),
        Offload::CpuOnly => "CPU only".to_string(),
    }
}

/// One-paragraph summary for people (the CLI prints it after the JSON).
pub fn human_summary(r: &ProbeReport) -> String {
    let mut s = String::new();
    s.push_str(&format!("{}@{}", r.repo, r.revision));
    if let Some(sha) = &r.resolved_sha {
        s.push_str(&format!(" ({})", &sha[..sha.len().min(10)]));
    }
    s.push_str(&format!(": {} files, {}\n", r.file_count, human_bytes(r.total_bytes)));
    if let Some(m) = &r.model {
        let params = if m.parameters > 0 { format!("{:.1}B parameters", m.parameters as f64 / 1e9) } else { "parameters unknown".into() };
        s.push_str(&format!(
            "  Model: {} ({:?}), {params}, {} layers, context {} tokens",
            m.architecture,
            m.kind,
            m.layers,
            m.context_length.map(|c| c.to_string()).unwrap_or_else(|| "?".into())
        ));
        if let Some(e) = m.experts {
            s.push_str(&format!(", {} experts ({} used)", e, m.experts_used.unwrap_or(0)));
        }
        s.push('\n');
    }
    match r.kind {
        RepoKind::Gguf => {
            let n = r.variants.iter().filter(|v| v.complete).count();
            s.push_str(&format!("  {n} GGUF variants; recommended: {}\n", r.recommended_variant.as_deref().unwrap_or("none")));
        }
        RepoKind::Safetensors => s.push_str("  Safetensors repository (not directly runnable).\n"),
        ref k => s.push_str(&format!("  Repository kind: {k:?}\n")),
    }
    if let Some(rec) = &r.recommendation {
        let p = &rec.plan;
        s.push_str(&format!(
            "  Estimate on this PC: {} at {} tokens context, VRAM {}, RAM {}, disk {}\n",
            offload_label(&p.offload),
            p.context,
            human_bytes(p.vram_bytes),
            human_bytes(p.ram_bytes),
            human_bytes(p.disk_bytes)
        ));
        if !p.fits {
            s.push_str("  Estimated memory use exceeds this PC's budget. The engine may still load it.\n");
        }
    }
    if let Some(p) = &r.plan_at {
        let m = |b: u64| human_bytes(b);
        s.push_str(&format!(
            "  At {} tokens, {}: VRAM {} (weights {}, KV {}, compute {}, CUDA context {}), RAM {} (weights {}, KV {}, compute {}, process {}){}\n",
            p.context,
            offload_label(&p.offload),
            m(p.vram_bytes),
            m(p.vram_parts.weights),
            m(p.vram_parts.kv),
            m(p.vram_parts.compute),
            m(p.vram_parts.fixed),
            m(p.ram_bytes),
            m(p.ram_parts.weights),
            m(p.ram_parts.kv),
            m(p.ram_parts.compute),
            m(p.ram_parts.fixed),
            if p.fits { "" } else { "; estimated over budget" }
        ));
    }
    for c in &r.compat {
        let v = match &c.verdict {
            Verdict::Runnable => "runnable".to_string(),
            Verdict::RunnableWithOffload { .. } => "runnable with offload".to_string(),
            Verdict::NeedsConversion { .. } => "needs conversion".to_string(),
            Verdict::Unconfirmed { reason } => format!("unconfirmed: {reason}"),
            Verdict::Unsupported { reason, .. } => format!("unsupported: {reason}"),
        };
        s.push_str(&format!("  {}: {}{}{}\n", c.engine.label(), v, if c.verified { " [verified]" } else { "" }, if c.experimental { " [experimental]" } else { "" }));
    }
    s.push_str(&format!(
        "  Read {} in {} requests (no weights downloaded). All memory figures are estimates.\n",
        human_bytes(r.usage.bytes_read),
        r.usage.requests
    ));
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_shard_selects_its_group_before_the_default_quant() {
        let group = |id: &str, file: &str| GgufGroup {
            id: id.into(), kind: GgufKind::Model, quant: Some("Q4_K_M".into()),
            files: vec![RepoFile { path: file.into(), size: 100, sha256: None }],
            total_bytes: 100, shards_expected: 1, complete: true,
        };
        let a = group("a", "a.gguf");
        let b = group("dir/b", "dir/b-00001-of-00001.gguf");
        let mut incomplete = group("q8", "q8-00001-of-00002.gguf");
        incomplete.complete = false;
        incomplete.shards_expected = 2;
        assert_eq!(pick_representative(&[&incomplete, &a], Some(&incomplete.first().path)).unwrap().id, a.id);
        let upper = group("dir/B", "dir/B-00001-of-00001.gguf");
        assert_eq!(pick_representative(&[&upper, &b], Some(&b.first().path)).unwrap().id, b.id);
        for w in ["dir/b-00001-of-00001.gguf", "b-00001-of-00001.gguf"] {
            let g = pick_representative(&[&a, &b], Some(w)).unwrap();
            assert_eq!(g.id, b.id);
            assert!(matches_variant(&g.id, None, &g.files, w));
            assert!(!matches_variant(&a.id, None, &a.files, w));
        }
    }

    fn plan(offload: Offload, context: u64) -> Plan {
        Plan {
            label: "estimate",
            context,
            offload,
            fits: true,
            vram_bytes: 0,
            ram_bytes: 0,
            disk_bytes: 0,
            weights_bytes: 0,
            kv_bytes: 0,
            compute_bytes: 0,
            vram_parts: Default::default(),
            ram_parts: Default::default(),
            tight: false,
            extras: vec![],
            reasons: vec![],
        }
    }

    #[test]
    fn acceptable_quant_with_moe_offload_beats_a_one_bit_file_on_the_gpu() {
        let q4_moe = variant_score(&plan(Offload::CpuMoe { cpu_moe_layers: 20, total_layers: 41 }, 16384), 4.9).unwrap();
        let iq1_gpu = variant_score(&plan(Offload::FullGpu, 32768), 1.6).unwrap();
        assert!(q4_moe < iq1_gpu, "{q4_moe:?} vs {iq1_gpu:?}");
    }

    #[test]
    fn full_gpu_wins_between_acceptable_quants_and_quality_is_capped() {
        let q4_gpu = variant_score(&plan(Offload::FullGpu, 32768), 4.9).unwrap();
        let q4_layers = variant_score(&plan(Offload::GpuLayers { gpu_layers: 30, total_layers: 40 }, 8192), 4.9).unwrap();
        assert!(q4_gpu < q4_layers);
        // 6 bits and 8 bits score the same quality, so the smaller file decides later
        let q6 = variant_score(&plan(Offload::FullGpu, 32768), 6.6).unwrap();
        let q8 = variant_score(&plan(Offload::FullGpu, 32768), 8.5).unwrap();
        assert_eq!(q6, q8);
    }

    #[test]
    fn a_three_bit_gpu_file_beats_a_four_bit_file_that_mostly_runs_on_the_cpu() {
        let q3_gpu = variant_score(&plan(Offload::FullGpu, 16384), 3.0).unwrap();
        let q4_cpu = variant_score(&plan(Offload::GpuLayers { gpu_layers: 5, total_layers: 40 }, 4096), 4.9).unwrap();
        assert!(q3_gpu < q4_cpu);
    }

    #[test]
    fn a_plan_that_does_not_fit_has_no_score() {
        let mut p = plan(Offload::CpuOnly, 4096);
        p.fits = false;
        assert!(variant_score(&p, 4.9).is_none());
    }
}
