//! Memory estimator: how much VRAM, RAM and disk a model needs at a context size on given hardware,
//! how to split it between GPU and CPU, and which context to recommend.
//!
//! **Everything here is an estimate.** Weights are exact file sizes. The KV cache follows the formula
//! `ctx * kv_heads * (key_len + value_len) * bytes(kv type)` per attention layer from the GGUF header
//! (sliding-window layers are capped at `window + ubatch`, MLA layers store the compressed latent,
//! recurrent layers keep a fixed state). Compute buffers and the CUDA context come from the overhead
//! table below. The llama.cpp row was calibrated against real runs (see the crate README, section
//! "Calibration"); rows that were not measured say so.

use serde::{Deserialize, Serialize};

use crate::error::{HubError, Result};
use crate::gguf::{GgufHeader, GgufValue, TensorInfo};
use crate::hfconfig::HfConfig;
use crate::util::{human_bytes, GIB, MIB};

/// What the estimator needs to know about the PC. `plinth-runtime` will fill this from its hardware profile.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Hardware {
    pub gpu_name: Option<String>,
    /// Video memory of the GPU that will run the model; 0 when there is no usable GPU.
    pub vram_bytes: u64,
    /// Installed system memory.
    pub ram_bytes: u64,
    /// CUDA compute capability (major, minor); `None` for non-NVIDIA or unknown.
    pub compute_capability: Option<(u32, u32)>,
    pub free_disk_bytes: Option<u64>,
}

impl Hardware {
    pub fn new(vram_gib: f64, ram_gib: f64) -> Hardware {
        Hardware {
            gpu_name: None,
            vram_bytes: (vram_gib * GIB as f64) as u64,
            ram_bytes: (ram_gib * GIB as f64) as u64,
            compute_capability: None,
            free_disk_bytes: None,
        }
    }

    /// VRAM left for the model after the desktop and driver take theirs (Windows keeps roughly 0.5 GiB + 4%).
    pub fn usable_vram(&self) -> u64 {
        if self.vram_bytes == 0 {
            return 0;
        }
        self.vram_bytes.saturating_sub(512 * MIB + self.vram_bytes / 25)
    }

    /// RAM left after the OS and normal applications (the larger of 3 GiB and 15%, at most 12 GiB).
    pub fn usable_ram(&self) -> u64 {
        let reserve = (self.ram_bytes * 15 / 100).clamp(3 * GIB, 12 * GIB);
        self.ram_bytes.saturating_sub(reserve)
    }

    /// Flash attention (and so quantised KV and small attention scratch) needs Volta or newer on NVIDIA. What the launch
    /// actually asks for can differ: the caller sets `Estimator::flash_attention` from the same tuning the start passes on.
    pub fn flash_attention_supported(&self) -> bool {
        self.compute_capability.map(|(maj, _)| maj >= 7).unwrap_or(true)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum KvType {
    #[default]
    F16,
    Q8_0,
    Q4_0,
    /// PolyStrata's native NVFP4-G16 cache (`--kv nvfp4`): E2M1 nibbles plus one UE4M3 scale per 16 values, half a byte per
    /// element and a sixteenth of a byte of scale, so 0.5625 bytes per element per K or V plane.
    Nvfp4,
    // The other seven words llama.cpp b12971 takes for its K/V cache. They are mapped only for llama.cpp; the specialist
    // engines keep their own lists and never see these variants.
    #[serde(rename = "f32")]
    F32,
    #[serde(rename = "bf16")]
    BF16,
    #[serde(rename = "f8_e4m3")]
    F8E4M3,
    #[serde(rename = "q4_1")]
    Q4_1,
    #[serde(rename = "iq4_nl")]
    IQ4NL,
    #[serde(rename = "q5_0")]
    Q5_0,
    #[serde(rename = "q5_1")]
    Q5_1,
}

impl KvType {
    /// The variant with exactly this figure, when one has it (the estimator's inverse for a word it read elsewhere).
    pub fn of_bytes(bytes: f64) -> Option<KvType> {
        [KvType::F32, KvType::F16, KvType::BF16, KvType::F8E4M3, KvType::Q8_0, KvType::Q4_0, KvType::Q4_1, KvType::IQ4NL, KvType::Q5_0, KvType::Q5_1, KvType::Nvfp4]
            .into_iter()
            .find(|t| (t.bytes_per_element() - bytes).abs() < 1e-12)
    }

    pub fn bytes_per_element(self) -> f64 {
        match self {
            KvType::F16 => 2.0,
            KvType::Q8_0 => 34.0 / 32.0,
            KvType::Q4_0 => 18.0 / 32.0,
            KvType::Nvfp4 => 9.0 / 16.0,
            // `sizeof(block)` / `ggml_blck_size` at b12971 (`ggml/src/ggml-common.h`, `ggml/src/ggml.c`).
            KvType::F32 => 4.0,
            KvType::BF16 => 2.0,
            KvType::F8E4M3 => 1.0,
            KvType::Q4_1 => 20.0 / 32.0,
            KvType::IQ4NL => 18.0 / 32.0,
            KvType::Q5_0 => 22.0 / 32.0,
            KvType::Q5_1 => 24.0 / 32.0,
        }
    }
}

/// Fixed costs on top of weights and KV, and the compute-buffer model. `measured` says whether the numbers come
/// from real runs.
///
/// llama.cpp's compute buffer for one micro-batch of `ubatch` tokens was fitted on four dense/hybrid models
/// (see README "Calibration"): `ubatch * (gpu_compute_per_embd * n_embd + gpu_compute_per_ff * n_ff)`, plus the
/// attention mask `ubatch * ctx * 2` bytes. The pinned-host twin is `ubatch * host_compute_per_embd * n_embd` plus
/// the same mask.
#[derive(Debug, Clone, Serialize)]
pub struct Overhead {
    pub engine: &'static str,
    /// CUDA/driver context and library workspaces on the GPU, outside llama.cpp's own buffers.
    pub gpu_context_bytes: u64,
    /// Micro-batch the compute buffer and the sliding-window KV cache are sized for: llama.cpp's `-ub` (256), or the
    /// specialist engines' conservative prefill (512), whose launch passes `--prefill` when a person set one. Read it together
    /// with the table it sits in, never as a separate default ([`Estimator::for_engine`] sets both).
    pub ubatch: u64,
    /// Private memory of the engine process on the host (runtime, CUDA driver state, tokenizer), outside llama.cpp's own
    /// buffers and not counting memory-mapped weights or shared library pages. Measured 350 to 410 MiB.
    pub host_fixed_bytes: u64,
    /// Bytes per micro-batch token per embedding column in the GPU compute buffer.
    pub gpu_compute_per_embd: u64,
    /// Bytes per micro-batch token per feed-forward column in the GPU compute buffer.
    pub gpu_compute_per_ff: u64,
    /// Bytes per micro-batch token per embedding column in the pinned host compute buffer.
    pub host_compute_per_embd: u64,
    pub measured: bool,
    pub source: &'static str,
}

/// Architectures whose compute buffer also holds a float32 logits tensor of `ubatch * n_vocab` (measured on
/// qwen4exp: 247 MiB where the dense formula gives about 25 MiB; the other measured architectures do not).
const LOGITS_IN_COMPUTE: &[&str] = &["qwen4exp"];

/// The overhead table. `llama_cpp` is the general engine; the Qwen4 engines reuse the same defaults
/// until `plinth-engines` reports measured values.
pub fn overhead_table() -> &'static [Overhead] {
    static T: [Overhead; 2] = [
        Overhead {
            engine: "llama_cpp",
            gpu_context_bytes: 230 * MIB,
            ubatch: 256,
            host_fixed_bytes: 370 * MIB,
            gpu_compute_per_embd: 16,
            gpu_compute_per_ff: 12,
            host_compute_per_embd: 16,
            measured: true,
            source: "measured on llama.cpp b12971 CUDA 12.4, RTX 5070 Ti, -ub 256, 9 models; CPU-only and Vulkan builds not measured",
        },
        Overhead {
            engine: "strata",
            gpu_context_bytes: 1536 * MIB,
            ubatch: 512,
            host_fixed_bytes: 1024 * MIB,
            gpu_compute_per_embd: 32,
            gpu_compute_per_ff: 12,
            host_compute_per_embd: 16,
            measured: false,
            source: "Strata passes --vram-reserve 1536 in the prototype's real run; other terms default",
        },
    ];
    &T
}

pub fn overhead_for(engine: &str) -> &'static Overhead {
    let t = overhead_table();
    t.iter().find(|o| o.engine == engine).unwrap_or(&t[0])
}

/// KV need of one layer.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct KvLayer {
    /// K plus V elements stored per token (0 for layers without a KV cache).
    pub elems: u64,
    /// Elements of the K and V planes per token; their sum is `elems`. A unified cache (MLA's one compressed
    /// latent/rope plane) keeps `v_elems = 0` and is priced with the larger of the two formats, as before.
    #[serde(skip)]
    pub k_elems: u64,
    #[serde(skip)]
    pub v_elems: u64,
    /// Sliding-window size when the layer only attends to the last `window` tokens.
    pub window: Option<u64>,
}

impl KvLayer {
    /// A layer whose K and V elements are known separately (standard attention).
    pub fn split(k_elems: u64, v_elems: u64, window: Option<u64>) -> KvLayer {
        KvLayer { elems: k_elems + v_elems, k_elems, v_elems, window }
    }
    /// A single-plane cache (MLA latent/rope): priced with the larger of the K and V formats.
    pub fn unified(elems: u64, window: Option<u64>) -> KvLayer {
        KvLayer { elems, k_elems: elems, v_elems: 0, window }
    }
    /// A summary layer whose total elements divide evenly between K and V (catalog/compact shape).
    pub fn balanced(elems: u64, window: Option<u64>) -> KvLayer {
        KvLayer::split(elems / 2, elems - elems / 2, window)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ModelShape {
    pub arch: String,
    /// Where the numbers came from: "gguf" or "hf-config".
    pub source: &'static str,
    pub n_layer: u32,
    pub n_embd: u64,
    pub n_head: u64,
    pub n_vocab: Option<u64>,
    /// Widest feed-forward activation per token: `feed_forward_length`, or `expert_ff * experts_used` for MoE;
    /// 0 when the header does not say. Only the compute-buffer estimate uses it.
    pub n_ff: u64,
    pub context_train: Option<u64>,
    pub kv: Vec<KvLayer>,
    /// Constant memory of recurrent / linear-attention layers (independent of context).
    pub state_bytes: u64,
    pub n_expert: u32,
    pub n_expert_used: u32,
    /// Things the estimator assumed or could not model, in plain words.
    pub notes: Vec<String>,
}

/// Layers that attend to a sliding window, by architecture, when the header has no pattern key.
/// `(arch, pattern)`: layer `il` is a sliding-window layer when `il % pattern < pattern - 1`.
const SWA_PATTERNS: &[(&str, u64)] = &[("gemma2", 2), ("gemma3", 6), ("cohere2", 4), ("gpt-oss", 2), ("gemma3n", 5)];

impl ModelShape {
    pub fn from_gguf(h: &GgufHeader, traits: &ArchTraits) -> Result<ModelShape> {
        let arch = h.architecture().ok_or_else(|| HubError::Gguf("no general.architecture".into()))?.to_string();
        let n_layer = h.arch_u64("block_count").ok_or_else(|| HubError::Gguf(format!("no {arch}.block_count")))?;
        // Blocks used only for multi-token prediction are in the file but llama.cpp does not load them.
        let n_run = n_layer.saturating_sub(h.arch_u64("nextn_predict_layers").unwrap_or(0)).max(1);
        let n_embd = h.arch_u64("embedding_length").unwrap_or(0);
        let mut notes = Vec::new();
        let heads = h.arch_per_layer("attention.head_count", n_layer);
        let n_head_max = h.arch_max("attention.head_count").unwrap_or(0);
        let kv_heads = h
            .arch_per_layer("attention.head_count_kv", n_layer)
            .or_else(|| heads.clone())
            .unwrap_or_else(|| vec![n_head_max; n_layer as usize]);
        let key_len_default = if n_head_max > 0 { n_embd / n_head_max } else { 0 };
        let key_len = h.arch_u64("attention.key_length").unwrap_or(key_len_default);
        let val_len = h.arch_u64("attention.value_length").unwrap_or(key_len);
        let n_ctx_train = h.arch_u64("context_length");

        // layers that have a KV cache at all
        let mut has_kv = vec![true; n_layer as usize];
        let interval = h.arch_u64("full_attention_interval").filter(|i| *i > 1);
        if let Some(iv) = interval {
            for (il, v) in has_kv.iter_mut().enumerate() {
                *v = (il as u64 + 1) % iv == 0;
            }
        }
        if traits.recurrent {
            has_kv.iter_mut().for_each(|v| *v = false);
            notes.push(format!("{arch} is a recurrent architecture: no KV cache, only a small fixed state."));
        } else if traits.hybrid && interval.is_none() && !kv_heads.iter().any(|k| *k == 0) {
            notes.push(format!(
                "{arch} mixes attention with recurrent layers but the header does not say which layers have a KV cache; all layers are counted, so KV is probably overestimated."
            ));
        }
        if let Some(sh) = h.arch_u64("attention.shared_kv_layers").filter(|s| *s > 0) {
            for v in has_kv.iter_mut().rev().take(sh as usize) {
                *v = false;
            }
        }
        // MLA: the cache holds the compressed latent plus the rope part, one "head".
        let kv_lora = h.arch_u64("attention.kv_lora_rank").filter(|r| *r > 0);
        let rope_dim = h.arch_u64("rope.dimension_count").unwrap_or(0);
        if kv_lora.is_some() {
            notes.push("MLA attention: the KV cache stores the compressed latent, far smaller than the usual formula.".into());
        }

        // sliding window
        let window = h.arch_u64("attention.sliding_window").filter(|w| *w > 0);
        let mut swa = vec![false; n_layer as usize];
        if let Some(w) = window {
            let pat_key = h.arch_key("attention.sliding_window_pattern");
            match pat_key {
                Some(GgufValue::Array(a)) if !a.truncated && a.len == n_layer => {
                    for (il, v) in a.values.iter().enumerate() {
                        swa[il] = v.as_bool().unwrap_or(false);
                    }
                }
                Some(v) if v.as_u64().is_some() => {
                    let p = v.as_u64().unwrap().max(1);
                    for (il, s) in swa.iter_mut().enumerate() {
                        *s = (il as u64 % p) < p - 1;
                    }
                }
                _ => {
                    if let Some((_, p)) = SWA_PATTERNS.iter().find(|(a, _)| *a == arch) {
                        for (il, s) in swa.iter_mut().enumerate() {
                            *s = (il as u64 % p) < p - 1;
                        }
                    } else {
                        notes.push(format!(
                            "The header has a sliding window of {w} tokens but no layer pattern, so it is ignored and KV may be overestimated."
                        ));
                    }
                }
            }
        }

        // DeepSeek-style sparse attention keeps a second, small key cache for its indexer (measured: 2 x key length per token).
        let indexer = h.arch_u64("attention.indexer.key_length").unwrap_or(0);
        let kv = (0..n_run as usize)
            .map(|il| {
                if !has_kv[il] {
                    KvLayer::unified(0, if swa[il] { window } else { None })
                } else if let Some(r) = kv_lora {
                    // MLA stores one compressed latent/rope plane; it cannot split K and V formats.
                    KvLayer::unified(r + rope_dim + 2 * indexer, if swa[il] { window } else { None })
                } else {
                    let heads = kv_heads.get(il).copied().unwrap_or(0);
                    KvLayer::split(heads * key_len + 2 * indexer, heads * val_len, if swa[il] { window } else { None })
                }
            })
            .collect::<Vec<_>>();

        // fixed state of recurrent / linear-attention layers
        let n_rec = (0..n_run as usize).filter(|il| !has_kv[*il] || (kv_lora.is_none() && kv_heads.get(*il).copied() == Some(0))).count() as u64;
        let mut state_bytes = 0;
        if n_rec > 0 && (traits.recurrent || traits.hybrid) {
            let d_state = h.arch_u64("ssm.state_size").unwrap_or(0);
            let d_inner = h.arch_u64("ssm.inner_size").unwrap_or(0);
            let d_conv = h.arch_u64("ssm.conv_kernel").unwrap_or(0);
            let groups = h.arch_u64("ssm.group_count").unwrap_or(1);
            if d_state > 0 && d_inner > 0 {
                let per_layer = d_state * d_inner + d_conv.saturating_sub(1) * (d_inner + 2 * groups * d_state);
                state_bytes = n_rec * per_layer * 4;
            } else if traits.recurrent {
                notes.push("The header has no recurrent-state sizes; the fixed state is not counted (it is small).".into());
            }
        }

        let n_vocab = h.arch_u64("vocab_size").or_else(|| h.array_len("tokenizer.ggml.tokens"));
        let n_ff = {
            let ff = h.arch_max("feed_forward_length").unwrap_or(0);
            let n_exp = h.arch_u64("expert_count").unwrap_or(0);
            if n_exp > 1 {
                // some MoE headers (granitemoe) store the expert width in feed_forward_length
                let exp_ff = h.arch_u64("expert_feed_forward_length").unwrap_or(ff);
                ff.max(exp_ff * h.arch_u64("expert_used_count").unwrap_or(0))
            } else {
                ff
            }
        };
        Ok(ModelShape {
            arch,
            source: "gguf",
            n_layer: n_run as u32,
            n_embd,
            n_head: n_head_max,
            n_vocab,
            n_ff,
            context_train: n_ctx_train,
            kv,
            state_bytes,
            n_expert: h.arch_u64("expert_count").unwrap_or(0) as u32,
            n_expert_used: h.arch_u64("expert_used_count").unwrap_or(0) as u32,
            notes,
        })
    }

    pub fn from_hf_config(c: &HfConfig, traits: &ArchTraits) -> Result<ModelShape> {
        let n_layer = c.num_hidden_layers.ok_or_else(|| HubError::Config("config.json has no number of layers".into()))?;
        let n_head = c.num_attention_heads.unwrap_or(0);
        let kv_heads = c.num_key_value_heads.unwrap_or(n_head);
        let head_dim = c.head_dim.unwrap_or(0);
        let mut notes = vec!["Shape taken from config.json; KV assumes the layers are standard attention unless layer_types says otherwise.".to_string()];
        let kv = (0..n_layer as usize)
            .map(|il| {
                let kind = c.layer_types.get(il).map(String::as_str).unwrap_or("full_attention");
                let linear = matches!(kind, "linear_attention" | "mamba" | "ssm" | "recurrent");
                let sliding = kind.starts_with("sliding");
                if linear {
                    KvLayer::unified(0, if sliding { c.sliding_window } else { None })
                } else if let Some(r) = c.kv_lora_rank {
                    KvLayer::unified(r + c.qk_rope_head_dim.unwrap_or(0), if sliding { c.sliding_window } else { None })
                } else {
                    let plane = kv_heads * head_dim;
                    KvLayer::split(plane, plane, if sliding { c.sliding_window } else { None })
                }
            })
            .collect();
        if traits.recurrent {
            notes.push("Recurrent architecture: KV cache not counted.".into());
        }
        Ok(ModelShape {
            arch: c.model_type.clone().unwrap_or_else(|| c.architectures.first().cloned().unwrap_or_default()),
            source: "hf-config",
            n_layer: n_layer as u32,
            n_embd: c.hidden_size.unwrap_or(0),
            n_head,
            n_vocab: c.vocab_size,
            n_ff: c.intermediate_size.unwrap_or(0).max(c.moe_intermediate_size.unwrap_or(0) * c.experts_per_token.unwrap_or(0)),
            context_train: c.max_position_embeddings,
            kv,
            state_bytes: 0,
            n_expert: c.n_experts.unwrap_or(0) as u32,
            n_expert_used: c.experts_per_token.unwrap_or(0) as u32,
            notes,
        })
    }

    pub fn is_moe(&self) -> bool {
        self.n_expert > 1
    }

    /// KV cache bytes of all layers at `ctx` tokens (plus recurrent state).
    pub fn kv_bytes(&self, ctx: u64, kv: KvType, ubatch: u64) -> u64 {
        self.kv_bytes_split(ctx, kv, kv, ubatch)
    }

    /// KV cache bytes when K and V use their own formats (`-ctk`/`-ctv`): standard-attention layers charge their
    /// K and V elements at the matching format; a unified (MLA) layer is charged at the larger one.
    pub fn kv_bytes_split(&self, ctx: u64, k: KvType, v: KvType, ubatch: u64) -> u64 {
        self.kv.iter().map(|l| layer_kv_bytes(l, ctx, k, v, ubatch)).sum::<u64>() + self.state_bytes
    }
}

/// The compute buffer of one micro-batch for a model described by its raw shape values (see [`Overhead`]).
///
/// This is the one formula behind both the memory estimate ([`Estimator`]) and the llama.cpp placement reserve, so the two
/// cannot drift on the context mask or the score matrices Flash Attention off materialises. An unknown feed-forward width
/// (`0`) is taken as the common 3x, matching [`ModelShape::from_gguf`] when the header has no `feed_forward_length`.
pub fn compute_buffer_bytes(arch: &str, n_embd: u64, n_head: u64, n_ff: u64, n_vocab: Option<u64>, o: &Overhead, flash_attention: bool, ubatch: u64, ctx: u64) -> u64 {
    let ub = ubatch.max(1);
    let n_embd = n_embd.max(256);
    let n_ff = if n_ff > 0 { n_ff } else { 3 * n_embd };
    let mut b = ub * (o.gpu_compute_per_embd * n_embd + o.gpu_compute_per_ff * n_ff);
    if LOGITS_IN_COMPUTE.contains(&arch) {
        b += ub * n_vocab.unwrap_or(150_000) * 4;
    }
    // attention mask (f16, ubatch x ctx)
    b += ub * ctx * 2;
    if !flash_attention {
        // without flash attention the score matrices are materialised: heads x ctx x ubatch floats
        b += n_head.max(8) * ctx * ub * 4;
    }
    b
}

/// The compute buffer of one micro-batch for a model of this shape (see [`Overhead`]).
fn compute_for(s: &ModelShape, o: &Overhead, flash_attention: bool, ubatch: u64, ctx: u64) -> u64 {
    compute_buffer_bytes(&s.arch, s.n_embd, s.n_head, s.n_ff, s.n_vocab, o, flash_attention, ubatch, ctx)
}

fn layer_kv_bytes(l: &KvLayer, ctx: u64, k: KvType, v: KvType, ubatch: u64) -> u64 {
    if l.elems == 0 {
        return 0;
    }
    let tokens = match l.window {
        Some(w) => ctx.min(w + ubatch),
        None => ctx,
    };
    let per_token = if l.v_elems == 0 {
        // A unified plane (MLA latent/rope): price it with the wider format, as a single `kv` setting did.
        let wider = if k.bytes_per_element() >= v.bytes_per_element() { k } else { v };
        l.elems as f64 * wider.bytes_per_element()
    } else {
        l.k_elems as f64 * k.bytes_per_element() + l.v_elems as f64 * v.bytes_per_element()
    };
    (per_token * tokens as f64) as u64
}

/// Which architecture families the KV model must treat specially (from the pinned llama.cpp's own predicates).
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct ArchTraits {
    pub recurrent: bool,
    pub hybrid: bool,
    pub diffusion: bool,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProfileBasis {
    /// Tensor tables of every shard were read.
    AllTensors,
    /// Only the first shard's tensors were read; the rest was scaled from them.
    FirstShardScaled,
    /// No tensor table: derived from a parameter count and a bits-per-weight guess.
    Synthetic,
}

/// How the weight bytes divide between places.
#[derive(Debug, Clone, Serialize)]
pub struct WeightProfile {
    pub total: u64,
    /// Input embeddings (`token_embd`, per-layer embeddings): llama.cpp keeps them in system RAM.
    pub ram_only: u64,
    /// Output head and norms: go to the GPU with the last layer.
    pub nonlayer_gpu: u64,
    /// Non-expert weights of each layer.
    pub layer_dense: Vec<u64>,
    /// Routed-expert weights of each layer (0 for dense models).
    pub layer_expert: Vec<u64>,
    pub basis: ProfileBasis,
}

impl WeightProfile {
    pub fn expert_total(&self) -> u64 {
        self.layer_expert.iter().sum()
    }

    /// Build from tensor infos. `total_file_bytes` is the sum of all shard files; `complete` says the
    /// tensor tables of all shards were read.
    pub fn from_tensors(tensors: &[TensorInfo], n_layer: u32, total_file_bytes: u64, complete: bool) -> WeightProfile {
        let n = n_layer as usize;
        let mut dense = vec![0u64; n];
        let mut expert = vec![0u64; n];
        let mut seen = vec![false; n];
        let (mut ram_only, mut nonlayer, mut token_embd) = (0u64, 0u64, 0u64);
        let mut has_output = false;
        for t in tensors {
            if let Some(rest) = t.name.strip_prefix("blk.") {
                let idx = rest.split('.').next().and_then(|s| s.parse::<usize>().ok());
                match idx {
                    Some(i) if i < n => {
                        seen[i] = true;
                        if t.name.contains("_exps") || t.name.contains("_chexps") {
                            expert[i] += t.n_bytes;
                        } else {
                            dense[i] += t.n_bytes;
                        }
                    }
                    // extra blocks beyond n_layer (MTP / draft heads) are not counted
                    _ => {}
                }
            } else if t.name == "token_embd.weight" {
                token_embd += t.n_bytes;
                ram_only += t.n_bytes;
            } else if t.name.contains("per_layer_token_embd") || t.name.contains("tok_embd") {
                ram_only += t.n_bytes;
            } else {
                if t.name == "output.weight" {
                    has_output = true;
                }
                nonlayer += t.n_bytes;
            }
        }
        if !has_output {
            // tied embeddings: llama.cpp keeps a second copy of the table on the GPU for the output projection
            nonlayer += token_embd;
        }
        // fill layers we did not see (other shards) with the mean of those we did
        let n_seen = seen.iter().filter(|s| **s).count();
        if n_seen > 0 && n_seen < n {
            let md = dense.iter().sum::<u64>() / n_seen as u64;
            let me = expert.iter().sum::<u64>() / n_seen as u64;
            for i in 0..n {
                if !seen[i] {
                    dense[i] = md;
                    expert[i] = me;
                }
            }
        }
        let fixed = ram_only + if has_output { nonlayer } else { nonlayer - token_embd };
        let layers_sum: u64 = dense.iter().sum::<u64>() + expert.iter().sum::<u64>();
        // Files are a little larger than the tensors (header, alignment). If the tables were incomplete, the
        // difference is unseen shards: scale the layer weights to the file total.
        let basis = if complete { ProfileBasis::AllTensors } else { ProfileBasis::FirstShardScaled };
        if !complete && layers_sum > 0 {
            let target = total_file_bytes.saturating_sub(fixed);
            if target > layers_sum + layers_sum / 100 {
                let f = target as f64 / layers_sum as f64;
                dense.iter_mut().for_each(|v| *v = (*v as f64 * f) as u64);
                expert.iter_mut().for_each(|v| *v = (*v as f64 * f) as u64);
            }
        }
        WeightProfile { total: total_file_bytes, ram_only, nonlayer_gpu: nonlayer, layer_dense: dense, layer_expert: expert, basis }
    }

    /// A profile for a file set of another size with the same structure (another quantisation of the
    /// same model): every part scales with the total.
    pub fn scaled_to(&self, new_total: u64) -> WeightProfile {
        if self.total == 0 {
            return self.clone();
        }
        let f = new_total as f64 / self.total as f64;
        let s = |v: u64| (v as f64 * f) as u64;
        WeightProfile {
            total: new_total,
            ram_only: s(self.ram_only),
            nonlayer_gpu: s(self.nonlayer_gpu),
            layer_dense: self.layer_dense.iter().map(|v| s(*v)).collect(),
            layer_expert: self.layer_expert.iter().map(|v| s(*v)).collect(),
            basis: self.basis,
        }
    }

    /// Profile from a parameter count when no tensor table exists (safetensors-only repos, estimated as
    /// the GGUF they would convert to).
    pub fn synthetic(total_bytes: u64, n_layer: u32, expert_fraction: f64, embed_fraction: f64) -> WeightProfile {
        let n = n_layer.max(1) as usize;
        let ram_only = (total_bytes as f64 * embed_fraction) as u64;
        let nonlayer = (total_bytes as f64 * embed_fraction * 0.5) as u64;
        let rest = total_bytes.saturating_sub(ram_only + nonlayer);
        let e = (rest as f64 * expert_fraction) as u64 / n as u64;
        let d = (rest - e * n as u64) / n as u64;
        WeightProfile { total: total_bytes, ram_only, nonlayer_gpu: nonlayer, layer_dense: vec![d; n], layer_expert: vec![e; n], basis: ProfileBasis::Synthetic }
    }
}

/// Parameter counts worked out from the metadata alone, when the tensor table was not read (quick probe).
///
/// Approximate by construction: standard attention and gated feed-forward blocks, MoE experts from
/// `expert_count * expert_feed_forward_length`, recurrent layers from `ssm.inner_size`. The output matrix is
/// assumed tied to the embedding table below about 3.2 B layer parameters (true for the small Qwen3, Llama 3.2
/// and Gemma models, false for 7B and up). Per-layer embeddings are counted when the header names their width.
#[derive(Debug, Clone, Serialize)]
pub struct ParamSplit {
    pub token_embd: u64,
    /// Separate output matrix; 0 when assumed tied to `token_embd`.
    pub output: u64,
    pub per_layer_embd: u64,
    pub layer_dense: Vec<u64>,
    pub layer_expert: Vec<u64>,
    pub tied: bool,
}

impl ParamSplit {
    pub fn from_header(h: &GgufHeader, shape: &ModelShape) -> ParamSplit {
        let n = shape.n_layer as usize;
        let e = shape.n_embd;
        let vocab = shape.n_vocab.unwrap_or(0);
        let heads = h.arch_max("attention.head_count").unwrap_or(0);
        let kvh_layers = h.arch_per_layer("attention.head_count_kv", n as u64);
        let kvh_max = h.arch_max("attention.head_count_kv").unwrap_or(heads);
        let key_len = h.arch_u64("attention.key_length").unwrap_or(if heads > 0 { e / heads } else { 0 });
        let val_len = h.arch_u64("attention.value_length").unwrap_or(key_len);
        let ff = h.arch_max("feed_forward_length").filter(|f| *f > 0).unwrap_or(4 * e);
        let n_exp = shape.n_expert as u64;
        let exp_ff = h.arch_u64("expert_feed_forward_length").filter(|f| *f > 0).unwrap_or(ff);
        let shared_ff = h
            .arch_u64("expert_shared_feed_forward_length")
            .unwrap_or_else(|| exp_ff * h.arch_u64("expert_shared_count").unwrap_or(0));
        let leading_dense = h.arch_u64("leading_dense_block_count").unwrap_or(0) as usize;
        let ssm_inner = h.arch_u64("ssm.inner_size").unwrap_or(0);
        let mut layer_dense = Vec::with_capacity(n);
        let mut layer_expert = Vec::with_capacity(n);
        for il in 0..n {
            let has_attn = shape.kv.get(il).map(|l| l.elems > 0).unwrap_or(true);
            let attn = if has_attn {
                let kvh = kvh_layers.as_ref().and_then(|v| v.get(il).copied()).unwrap_or(kvh_max);
                e * heads * key_len + e * kvh * (key_len + val_len) + heads * val_len * e
            } else if ssm_inner > 0 {
                3 * e * ssm_inner
            } else {
                4 * e * e
            };
            if n_exp > 1 && il >= leading_dense {
                layer_dense.push(attn + 3 * e * shared_ff + e * n_exp);
                layer_expert.push(n_exp * 3 * e * exp_ff);
            } else {
                layer_dense.push(attn + 3 * e * ff);
                layer_expert.push(0);
            }
        }
        let layers: u64 = layer_dense.iter().chain(&layer_expert).sum();
        let tied = layers < 3_200_000_000;
        // Per-layer input embeddings: one table of n_layer * dim columns over the vocabulary (Gemma 3n style), or hashed
        // n-gram tables whose row counts the header lists (Qwen4: 16 heads of about 10 M rows).
        let ple_dim = h.arch_u64("embedding_length_per_layer_input").unwrap_or(0);
        let ple_rows = match h.arch_key("ple.head_vocab_sizes") {
            Some(GgufValue::Array(a)) if !a.truncated => a.values.iter().filter_map(|v| v.as_u64()).sum(),
            _ => n as u64 * vocab,
        };
        ParamSplit {
            token_embd: vocab * e,
            output: if tied { 0 } else { vocab * e },
            per_layer_embd: ple_dim * ple_rows,
            layer_dense,
            layer_expert,
            tied,
        }
    }

    pub fn total(&self) -> u64 {
        self.token_embd + self.output + self.per_layer_embd + self.layer_dense.iter().sum::<u64>() + self.layer_expert.iter().sum::<u64>()
    }
}

impl WeightProfile {
    /// A profile from parameter counts and the file size: every part gets the same bytes per parameter.
    pub fn from_split(s: &ParamSplit, total_file_bytes: u64) -> WeightProfile {
        let total = s.total().max(1);
        let bpp = total_file_bytes as f64 / total as f64;
        let b = |p: u64| (p as f64 * bpp) as u64;
        WeightProfile {
            total: total_file_bytes,
            ram_only: b(s.token_embd + s.per_layer_embd),
            // tied embeddings: llama.cpp keeps a second copy of the table on the GPU for the output projection
            nonlayer_gpu: b(if s.tied { s.token_embd } else { s.output }),
            layer_dense: s.layer_dense.iter().map(|p| b(*p)).collect(),
            layer_expert: s.layer_expert.iter().map(|p| b(*p)).collect(),
            basis: ProfileBasis::Synthetic,
        }
    }
}
/// `Q4_K_M` and friends: average bits per weight of the whole file (llama.cpp quantize tables).
pub fn bits_per_weight(quant: &str) -> Option<f64> {
    let q = quant.to_ascii_uppercase();
    let q = q.strip_prefix("UD-").unwrap_or(&q);
    Some(match q {
        "F32" => 32.0,
        "F16" | "BF16" => 16.0,
        "Q8_0" => 8.5,
        "Q6_K" => 6.56,
        "Q5_K_M" | "Q5_K_L" => 5.69,
        "Q5_K_S" | "Q5_K_XL" => 5.54,
        "Q5_0" | "Q5_1" => 5.5,
        "Q4_K_M" | "Q4_K_L" | "Q4_K_XL" => 4.89,
        "Q4_K_S" => 4.58,
        "Q4_0" | "Q4_1" | "IQ4_NL" => 4.5,
        "IQ4_XS" => 4.25,
        "Q3_K_M" | "Q3_K_L" | "Q3_K_XL" => 3.91,
        "Q3_K_S" | "IQ3_M" | "IQ3_S" => 3.5,
        "IQ3_XS" | "IQ3_XXS" => 3.2,
        "Q2_K" | "Q2_K_L" | "Q2_K_XL" => 2.96,
        "IQ2_M" | "IQ2_S" | "IQ2_XS" => 2.6,
        "IQ2_XXS" => 2.3,
        "IQ1_M" => 1.75,
        "IQ1_S" => 1.56,
        "MXFP4" | "MXFP4_MOE" => 4.25,
        _ => return None,
    })
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Offload {
    /// Every layer on the GPU.
    FullGpu,
    /// `-ngl gpu_layers`: the last layers on the GPU, the first ones on the CPU.
    GpuLayers { gpu_layers: u32, total_layers: u32 },
    /// MoE: attention and shared weights on the GPU, the routed experts of the first `cpu_moe_layers` layers in RAM (`--n-cpu-moe`).
    CpuMoe { cpu_moe_layers: u32, total_layers: u32 },
    /// No GPU use.
    CpuOnly,
}

/// What kind of second model loads next to the main one.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExtraKind {
    /// The vision projector (`mmproj*.gguf`).
    Mmproj,
    /// A separate draft model for speculative decoding.
    Draft,
    /// The multi-token-prediction blocks stored in the main file (`nextn_predict_layers`).
    Mtp,
}

/// Memory for a second model that the engine loads next to the main one: the vision projector, a
/// draft model, the multi-token-prediction blocks. With none of these the estimate is exactly the
/// calibrated one for a plain model.
///
/// Not measured on real runs (the calibration covers plain models only): weights are exact file
/// sizes, the draft's KV cache and compute buffer use the same formulas as the main model, and the
/// projector's compute buffer is a size-based guess ([`ExtraModel::mmproj`]).
#[derive(Debug, Clone, Serialize)]
pub struct ExtraModel {
    pub kind: ExtraKind,
    pub label: String,
    pub weights_bytes: u64,
    /// KV layers of the extra model at the plan's context (empty for a projector).
    pub kv: Vec<KvLayer>,
    pub state_bytes: u64,
    /// Compute buffer that does not depend on a shape (projector, MTP blocks).
    pub compute_fixed: u64,
    /// A draft model's own shape: its compute buffer is computed like the main model's.
    pub compute_shape: Option<ModelShape>,
}

impl ExtraModel {
    /// A vision projector. Its image-encoder compute buffer scales with the projector size; there is no
    /// measurement behind the `size / 4`, clamped to 128..512 MiB (an estimate).
    pub fn mmproj(label: impl Into<String>, file_bytes: u64) -> ExtraModel {
        ExtraModel {
            kind: ExtraKind::Mmproj,
            label: label.into(),
            weights_bytes: file_bytes,
            kv: vec![],
            state_bytes: 0,
            compute_fixed: (file_bytes / 4).clamp(128 * MIB, 512 * MIB),
            compute_shape: None,
        }
    }

    /// A draft model with its own shape and file size. It runs at the main model's context.
    pub fn draft(label: impl Into<String>, shape: &ModelShape, file_bytes: u64) -> ExtraModel {
        ExtraModel {
            kind: ExtraKind::Draft,
            label: label.into(),
            weights_bytes: file_bytes,
            kv: shape.kv.clone(),
            state_bytes: shape.state_bytes,
            compute_fixed: 0,
            compute_shape: Some(shape.clone()),
        }
    }

    /// The MTP blocks of the main model: `weights_bytes` is the size of the `blk.N.*` tensors with N at or past
    /// the run layer count, `n_blocks` how many such blocks there are. Each block has the attention of a
    /// normal layer of the main model, so it keeps a KV cache like one.
    pub fn mtp(label: impl Into<String>, main: &ModelShape, n_blocks: u32, weights_bytes: u64) -> ExtraModel {
        let proto = main
            .kv
            .iter()
            .filter(|l| l.elems > 0)
            .max_by_key(|l| l.window.is_none())
            .map(|l| KvLayer { elems: l.elems, k_elems: l.k_elems, v_elems: l.v_elems, window: None })
            .unwrap_or_else(|| KvLayer::unified(0, None));
        ExtraModel {
            kind: ExtraKind::Mtp,
            label: label.into(),
            weights_bytes,
            kv: vec![proto; n_blocks as usize],
            state_bytes: 0,
            compute_fixed: 0,
            compute_shape: None,
        }
    }

    /// The MTP extra of a GGUF header whose tensor table was read: `None` when the file has no
    /// `nextn_predict_layers` or no tensors past the run layers.
    pub fn mtp_from_header(h: &GgufHeader, shape: &ModelShape) -> Option<ExtraModel> {
        let n_mtp = h.arch_u64("nextn_predict_layers").filter(|n| *n > 0)? as u32;
        let run = shape.n_layer as u64;
        let bytes: u64 = h
            .tensors
            .iter()
            .filter_map(|t| {
                let idx = t.name.strip_prefix("blk.")?.split('.').next()?.parse::<u64>().ok()?;
                (idx >= run).then_some(t.n_bytes)
            })
            .sum();
        (bytes > 0).then(|| ExtraModel::mtp("MTP blocks", shape, n_mtp, bytes))
    }

    fn cost(&self, ctx: u64, k: KvType, v: KvType, o: &Overhead, flash: bool, on_gpu: bool) -> ExtraCost {
        let kv_bytes = self.kv.iter().map(|l| layer_kv_bytes(l, ctx, k, v, o.ubatch)).sum::<u64>() + self.state_bytes;
        let compute = match &self.compute_shape {
            Some(s) => compute_for(s, o, flash, o.ubatch, ctx),
            None => self.compute_fixed,
        };
        let total = self.weights_bytes + kv_bytes + compute;
        ExtraCost {
            kind: self.kind,
            label: self.label.clone(),
            weights_bytes: self.weights_bytes,
            kv_bytes,
            compute_bytes: compute,
            vram_bytes: if on_gpu { total } else { 0 },
            ram_bytes: if on_gpu { 0 } else { total },
        }
    }
}

/// What one [`ExtraModel`] adds to a plan, and where.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ExtraCost {
    pub kind: ExtraKind,
    pub label: String,
    pub weights_bytes: u64,
    pub kv_bytes: u64,
    pub compute_bytes: u64,
    /// The whole extra goes to video memory when the plan uses a GPU, to RAM otherwise.
    pub vram_bytes: u64,
    pub ram_bytes: u64,
}

/// Where the bytes of one memory pool go.
#[derive(Debug, Clone, Copy, Default, Serialize, PartialEq, Eq)]
pub struct Parts {
    pub weights: u64,
    /// KV cache and recurrent state.
    pub kv: u64,
    /// llama.cpp compute buffers.
    pub compute: u64,
    /// Fixed cost outside llama.cpp's own buffers: the CUDA context (video memory) or the process itself (RAM).
    pub fixed: u64,
}

impl Parts {
    pub fn total(&self) -> u64 {
        self.weights + self.kv + self.compute + self.fixed
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Plan {
    /// Always `"estimate"`: nothing here was measured on this PC.
    pub label: &'static str,
    pub context: u64,
    pub offload: Offload,
    pub fits: bool,
    pub vram_bytes: u64,
    pub ram_bytes: u64,
    /// Download / storage size of the weight files.
    pub disk_bytes: u64,
    pub weights_bytes: u64,
    pub kv_bytes: u64,
    pub compute_bytes: u64,
    /// The video-memory total split into its parts.
    pub vram_parts: Parts,
    /// The system-RAM total split into its parts. Memory-mapped weights count in full (what the model can touch).
    pub ram_parts: Parts,
    /// RAM use is above the comfortable limit but below installed memory.
    pub tight: bool,
    /// What the vision projector, a draft model and MTP blocks add (already included in the totals above).
    pub extras: Vec<ExtraCost>,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Recommendation {
    pub plan: Plan,
    pub usable_vram_bytes: u64,
    pub usable_ram_bytes: u64,
    pub kv_type: KvType,
    /// Largest context the model was trained for, when the header says.
    pub context_train: Option<u64>,
    pub notes: Vec<String>,
}

/// A longer context is only accepted when it does not push noticeably more of the model onto the CPU.
fn same_class(base: &Offload, p: &Offload) -> bool {
    match (base, p) {
        (Offload::FullGpu, Offload::FullGpu) | (Offload::CpuOnly, Offload::CpuOnly) => true,
        (Offload::GpuLayers { gpu_layers: a, .. }, Offload::GpuLayers { gpu_layers: b, .. }) => *b + (*a / 10).max(1) >= *a,
        (Offload::CpuMoe { cpu_moe_layers: a, total_layers: n }, Offload::CpuMoe { cpu_moe_layers: b, .. }) => *b <= *a + (*n / 10).max(1),
        _ => false,
    }
}

pub const CONTEXT_LADDER: [u64; 10] = [2048, 4096, 8192, 16384, 32768, 65536, 131072, 262144, 524288, 1048576];

pub struct Estimator<'a> {
    pub shape: &'a ModelShape,
    pub weights: &'a WeightProfile,
    pub hw: &'a Hardware,
    pub overhead: &'a Overhead,
    pub kv: KvType,
    /// The V cache format when it differs from K (`-ctk`/`-ctv`); equal to `kv` unless a caller sets a mixed pair.
    /// Standard-attention layers charge K and V at their own formats; MLA/unified layers keep the wider format.
    pub kv_v: KvType,
    /// The draft model / MTP blocks have their own cache formats: llama.cpp defaults both planes to f16 unless its
    /// draft-cache flags (`-ctkd`/`-ctvd`, `--cache-type-{k,v}-draft`, `--spec-draft-type-{k,v}`) override them.
    pub draft_kv: KvType,
    pub draft_kv_v: KvType,
    /// Whether Flash Attention is on in the launch this estimate is for. It changes the compute buffer (off materialises the
    /// score matrices), so it must be the launch's own setting, not only what the card supports.
    pub flash_attention: bool,
    /// The micro-batch (`-ub`) the launch will pass. The compute buffers and the sliding-window KV cache are sized for it.
    pub ubatch: u64,
    /// Second models loaded next to the main one (projector, draft, MTP). Empty for a plain model.
    pub extras: Vec<ExtraModel>,
}

impl<'a> Estimator<'a> {
    pub fn new(shape: &'a ModelShape, weights: &'a WeightProfile, hw: &'a Hardware) -> Self {
        let table = overhead_for("llama_cpp");
        Self::for_engine(shape, weights, hw, table.engine, table.ubatch)
    }

    /// The estimator of one adapter's launch: the overhead table of `engine` and the micro-batch `ubatch` its compute buffer and
    /// sliding-window KV cache are sized for, set together so a table can never be swapped without its micro-batch. A caller
    /// takes `ubatch` from the launch it estimates (`plinth-engines`' `fit` does it in one place, for the fit question and for
    /// auto-load).
    pub fn for_engine(shape: &'a ModelShape, weights: &'a WeightProfile, hw: &'a Hardware, engine: &str, ubatch: u64) -> Self {
        let overhead = overhead_for(engine);
        Estimator { shape, weights, hw, overhead, kv: KvType::F16, kv_v: KvType::F16, draft_kv: KvType::F16, draft_kv_v: KvType::F16, flash_attention: hw.flash_attention_supported(), ubatch: ubatch.max(1), extras: Vec::new() }
    }

    /// The overhead table with this estimate's micro-batch, for the costs that are sized by it.
    fn overhead(&self) -> Overhead {
        Overhead { ubatch: self.ubatch, ..self.overhead.clone() }
    }

    /// llama.cpp compute buffer on the GPU (or on the CPU when no GPU is used) for one micro-batch.
    fn compute_gpu(&self, ctx: u64) -> u64 {
        compute_for(self.shape, self.overhead, self.flash_attention, self.ubatch, ctx)
    }

    /// Pinned host twin of the compute buffer, present when a GPU is used.
    fn compute_host(&self, ctx: u64) -> u64 {
        let o = self.overhead;
        self.ubatch * (o.host_compute_per_embd * self.shape.n_embd.max(256) + ctx * 2)
    }

    fn compute_bytes(&self, ctx: u64) -> u64 {
        self.compute_gpu(ctx)
    }

    fn layer_kv(&self, il: usize, ctx: u64) -> u64 {
        layer_kv_bytes(&self.shape.kv[il], ctx, self.kv, self.kv_v, self.ubatch)
    }

    /// Cost of putting a set of layers on the GPU (`on_gpu(il)`), with `experts_on_gpu(il)` deciding about experts.
    /// Returns the video-memory and the system-RAM breakdown.
    fn costs(&self, ctx: u64, gpu_layer: impl Fn(usize) -> bool, experts_on_gpu: impl Fn(usize) -> bool, any_gpu: bool) -> (Parts, Parts) {
        let w = self.weights;
        let n = self.shape.n_layer as usize;
        let (mut vram, mut ram) = (Parts::default(), Parts { weights: w.ram_only, ..Parts::default() });
        let state_per_layer = if n > 0 { self.shape.state_bytes / n as u64 } else { 0 };
        for il in 0..n {
            let kv = self.layer_kv(il, ctx) + state_per_layer;
            let d = w.layer_dense.get(il).copied().unwrap_or(0);
            let e = w.layer_expert.get(il).copied().unwrap_or(0);
            if gpu_layer(il) {
                vram.weights += d;
                vram.kv += kv;
                if experts_on_gpu(il) {
                    vram.weights += e;
                } else {
                    ram.weights += e;
                }
            } else {
                ram.weights += d + e;
                ram.kv += kv;
            }
        }
        if any_gpu {
            vram.weights += w.nonlayer_gpu;
            vram.compute = self.compute_gpu(ctx);
            vram.fixed = self.overhead.gpu_context_bytes;
            ram.compute = self.compute_host(ctx);
        } else {
            ram.weights += w.nonlayer_gpu;
            ram.compute = self.compute_gpu(ctx);
        }
        ram.fixed = self.overhead.host_fixed_bytes;
        let overhead = self.overhead();
        for x in &self.extras {
            let c = x.cost(ctx, self.draft_kv, self.draft_kv_v, &overhead, self.flash_attention, any_gpu);
            let p = if any_gpu { &mut vram } else { &mut ram };
            p.weights += c.weights_bytes;
            p.kv += c.kv_bytes;
            p.compute += c.compute_bytes;
        }
        (vram, ram)
    }

    fn make_plan(&self, ctx: u64, offload: Offload, vram_parts: Parts, ram_parts: Parts) -> Plan {
        let uv = self.hw.usable_vram();
        let ur = self.hw.usable_ram();
        let (vram, ram) = (vram_parts.total(), ram_parts.total());
        let kv_total = self.shape.kv_bytes_split(ctx, self.kv, self.kv_v, self.ubatch);
        let fits_vram = vram <= uv;
        let fits_ram = ram <= ur;
        let tight = !fits_ram && ram <= self.hw.ram_bytes * 95 / 100;
        let fits = fits_vram && (fits_ram || tight);
        let mut p = Plan {
            label: "estimate",
            context: ctx,
            offload,
            fits,
            vram_bytes: vram,
            ram_bytes: ram,
            disk_bytes: self.weights.total,
            weights_bytes: self.weights.total,
            kv_bytes: kv_total,
            compute_bytes: self.compute_bytes(ctx),
            vram_parts,
            ram_parts,
            tight,
            extras: {
                let overhead = self.overhead();
                self.extras.iter().map(|x| x.cost(ctx, self.draft_kv, self.draft_kv_v, &overhead, self.flash_attention, !matches!(offload, Offload::CpuOnly))).collect()
            },
            reasons: vec![],
        };
        p.reasons = self.reasons(&p);
        p
    }

    /// The plan for a chosen setting (what a user or a launcher actually runs) instead of the best one.
    pub fn plan_for(&self, ctx: u64, offload: Offload) -> Plan {
        let n = self.shape.n_layer as usize;
        let (v, r) = match offload {
            Offload::FullGpu => self.costs(ctx, |_| true, |_| true, true),
            Offload::CpuMoe { cpu_moe_layers, .. } => self.costs(ctx, |_| true, |il| il >= cpu_moe_layers as usize, true),
            Offload::GpuLayers { gpu_layers, .. } => self.costs(ctx, |il| il + gpu_layers as usize >= n, |_| true, true),
            Offload::CpuOnly => self.costs(ctx, |_| false, |_| false, false),
        };
        self.make_plan(ctx, offload, v, r)
    }
    /// Candidate plans at `ctx`, best first, each marked with whether it fits.
    pub fn plans_at(&self, ctx: u64) -> Vec<Plan> {
        let n = self.shape.n_layer as usize;
        let uv = self.hw.usable_vram();
        let mut out = Vec::new();
        if uv > 0 && n > 0 {
            // A: everything on the GPU
            let (v, r) = self.costs(ctx, |_| true, |_| true, true);
            out.push(self.make_plan(ctx, Offload::FullGpu, v, r));
            // B: MoE experts of the first m layers in RAM
            if self.shape.is_moe() && self.weights.expert_total() > 0 {
                let mut chosen = None;
                for m in 1..=n {
                    let (v, r) = self.costs(ctx, |_| true, |il| il >= m, true);
                    if v.total() <= uv {
                        chosen = Some((m, v, r));
                        break;
                    }
                }
                if let Some((m, v, r)) = chosen {
                    out.push(self.make_plan(ctx, Offload::CpuMoe { cpu_moe_layers: m as u32, total_layers: n as u32 }, v, r));
                }
            }
            // C: the last g layers on the GPU, experts included
            let mut best_g = None;
            for g in (1..n).rev() {
                let (v, r) = self.costs(ctx, |il| il >= n - g, |_| true, true);
                if v.total() <= uv {
                    best_g = Some((g, v, r));
                    break;
                }
            }
            if let Some((g, v, r)) = best_g {
                out.push(self.make_plan(ctx, Offload::GpuLayers { gpu_layers: g as u32, total_layers: n as u32 }, v, r));
            }
        }
        let (v, r) = self.costs(ctx, |_| false, |_| false, false);
        out.push(self.make_plan(ctx, Offload::CpuOnly, v, r));
        out
    }

    pub fn best_at(&self, ctx: u64) -> Plan {
        let plans = self.plans_at(ctx);
        plans.iter().find(|p| p.fits).cloned().unwrap_or_else(|| plans.into_iter().last().unwrap())
    }

    /// The recommended context and offload for this hardware.
    ///
    /// The context is the longest that fits with the same offload class. The ceiling is the model's **own training length** (it
    /// used to be a policy 32768 on a full card and 16384 otherwise, which hid a 131072-token model's selling point);
    /// [`same_class`] and the design that a longer context may not push more of the model onto the processor decide the rest, and
    /// the rungs of [`CONTEXT_LADDER`] are tried from the top down.
    pub fn recommend(&self) -> Recommendation {
        let train = self.shape.context_train;
        let ceiling = train.unwrap_or(32_768);
        let floor = train.map(|t| t.min(4096)).unwrap_or(4096).max(2048);
        let mut notes = Vec::new();

        // 1. the best way to run it at a basic context
        let base = {
            let b = self.best_at(floor);
            if b.fits || floor <= 2048 {
                b
            } else {
                let b2 = self.best_at(2048);
                if b2.fits { b2 } else { b }
            }
        };
        let plan = if !base.fits {
            base
        } else {
            // 2. raise the context while the offload class does not get worse
            let cap = ceiling;
            let mut chosen = base.clone();
            for c in CONTEXT_LADDER.iter().rev().copied().filter(|c| *c <= cap && *c > base.context) {
                let p = self.best_at(c);
                if p.fits && same_class(&base.offload, &p.offload) {
                    chosen = p;
                    break;
                }
            }
            chosen
        };
        if self.shape.n_layer == 0 {
            notes.push("The header has no layer count; the estimate is not reliable.".into());
        }
        notes.extend(self.shape.notes.iter().cloned());
        if !self.overhead.measured {
            notes.push(format!("Compute buffers and CUDA context use default values ({}).", self.overhead.source));
        }
        Recommendation {
            plan,
            usable_vram_bytes: self.hw.usable_vram(),
            usable_ram_bytes: self.hw.usable_ram(),
            kv_type: self.kv,
            context_train: train,
            notes,
        }
    }

    fn reasons(&self, p: &Plan) -> Vec<String> {
        let hw = self.hw;
        let mut r = Vec::new();
        let w = human_bytes(self.weights.total);
        let gpu = hw.gpu_name.clone().unwrap_or_else(|| "your GPU".into());
        let ctx_label = format!("{}k tokens", p.context / 1024);
        let ctx_label = if p.context < 1024 { format!("{} tokens", p.context) } else { ctx_label };
        r.push(format!(
            "The model files are {w}. The conversation memory (KV cache) at {ctx_label} is about {}.",
            human_bytes(p.kv_bytes)
        ));
        match p.offload {
            Offload::FullGpu => r.push(format!(
                "All layers fit on {gpu}: about {} of {} usable video memory.",
                human_bytes(p.vram_bytes),
                human_bytes(hw.usable_vram())
            )),
            Offload::CpuMoe { cpu_moe_layers, total_layers } => r.push(format!(
                "The whole model does not fit in video memory ({} usable). Attention and shared weights stay on the GPU; the experts of the first {cpu_moe_layers} of {total_layers} layers live in system RAM. Only a few experts are read per token, so this stays reasonably fast.",
                human_bytes(hw.usable_vram())
            )),
            Offload::GpuLayers { gpu_layers, total_layers } => r.push(format!(
                "The model is larger than video memory ({} usable): {gpu_layers} of {total_layers} layers run on the GPU, the rest on the CPU. Expect it to be noticeably slower than a model that fits.",
                human_bytes(hw.usable_vram())
            )),
            Offload::CpuOnly => {
                if hw.vram_bytes == 0 {
                    r.push("No usable GPU was given, so the model runs on the CPU. Smaller models and lower quantisations are much faster.".into());
                } else {
                    r.push("Even one layer on the GPU would not fit, so the model runs on the CPU. Pick a smaller model or a lower quantisation for speed.".into());
                }
            }
        }
        if p.vram_bytes > 0 && !matches!(p.offload, Offload::CpuOnly) {
            r.push(format!("Estimated video memory: {}; system RAM: {}.", human_bytes(p.vram_bytes), human_bytes(p.ram_bytes)));
        } else {
            r.push(format!("Estimated system RAM: {}.", human_bytes(p.ram_bytes)));
        }
        for x in &p.extras {
            r.push(format!(
                "{} adds about {} ({} of files, {} of conversation memory, {} of working buffers) to {}.",
                x.label,
                human_bytes(x.vram_bytes + x.ram_bytes),
                human_bytes(x.weights_bytes),
                human_bytes(x.kv_bytes),
                human_bytes(x.compute_bytes),
                if x.vram_bytes > 0 { "video memory" } else { "system RAM" }
            ));
        }
        if p.vram_bytes > hw.usable_vram() {
            r.push(format!("Needs {} of video memory but only {} is usable.", human_bytes(p.vram_bytes), human_bytes(hw.usable_vram())));
        }
        if !p.fits {
            r.push(format!(
                "System RAM is the limit: {} needed, {} installed. Choose a smaller model or a lower quantisation.",
                human_bytes(p.ram_bytes),
                human_bytes(hw.ram_bytes)
            ));
        } else if p.tight {
            r.push("System RAM will be nearly full; close other programs while the model runs.".into());
        }
        if let Some(free) = hw.free_disk_bytes {
            if free < p.disk_bytes {
                r.push(format!("Not enough disk space: {} needed to store the model, {} free.", human_bytes(p.disk_bytes), human_bytes(free)));
            }
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::builder::{GgufBuilder, V};
    use crate::gguf::{parse_header, ParseOutcome};

    fn header(b: GgufBuilder) -> GgufHeader {
        match parse_header(&b.build(0), None).unwrap() {
            ParseOutcome::Done(h) => h,
            _ => panic!(),
        }
    }

    fn dense_llama(layers: u32, kv_heads: u32) -> GgufBuilder {
        GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(layers))
            .kv("llama.embedding_length", V::U32(4096))
            .kv("llama.attention.head_count", V::U32(32))
            .kv("llama.attention.head_count_kv", V::U32(kv_heads))
            .kv("llama.context_length", V::U32(131072))
    }

    #[test]
    fn kv_formula_matches_hand_calculation() {
        // Llama-3-8B shape: 32 layers, 8 kv heads, head_dim 128, f16, 8192 ctx
        let h = header(dense_llama(32, 8));
        let s = ModelShape::from_gguf(&h, &ArchTraits::default()).unwrap();
        // 2 (K and V) * 32 * 8192 * 8 * 128 * 2 bytes = 1 GiB
        assert_eq!(s.kv_bytes(8192, KvType::F16, 512), 1 << 30);
        assert_eq!(s.kv_bytes(8192, KvType::Q8_0, 512), (1u64 << 30) * 17 / 32);
        // Mixed formats charge K and V separately: q4_0 K (18/32 bytes) and f16 V (2 bytes) over 32 * 8192 * 8 * 128 elements each.
        let plane = 32u64 * 8192 * 8 * 128;
        let expect = (plane as f64 * (18.0 / 32.0 + 2.0)) as u64;
        assert_eq!(s.kv_bytes_split(8192, KvType::Q4_0, KvType::F16, 512), expect);
        assert_eq!(s.context_train, Some(131072));
    }

    #[test]
    fn sliding_window_layers_are_capped() {
        // gemma3-like: pattern 6 -> 5 of 6 layers are sliding
        let b = GgufBuilder::new()
            .kv("general.architecture", V::Str("gemma3".into()))
            .kv("gemma3.block_count", V::U32(12))
            .kv("gemma3.embedding_length", V::U32(1024))
            .kv("gemma3.attention.head_count", V::U32(4))
            .kv("gemma3.attention.head_count_kv", V::U32(1))
            .kv("gemma3.attention.key_length", V::U32(256))
            .kv("gemma3.attention.sliding_window", V::U32(1024));
        let s = ModelShape::from_gguf(&header(b), &ArchTraits::default()).unwrap();
        let swa = s.kv.iter().filter(|l| l.window.is_some()).count();
        assert_eq!(swa, 10); // il % 6 < 5 -> 5 per 6 layers, two blocks of 6
        // at 32k: 2 global layers full, 10 sliding layers capped at 1024+512
        let per_tok = 512u64; // 1 head * (256 + 256)
        let expect = (2 * 32768 * per_tok + 10 * (1024 + 512) * per_tok) * 2;
        assert_eq!(s.kv_bytes(32768, KvType::F16, 512), expect);
    }

    #[test]
    fn explicit_pattern_array_and_hybrid_interval() {
        let b = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen3next".into()))
            .kv("qwen3next.block_count", V::U32(8))
            .kv("qwen3next.embedding_length", V::U32(2048))
            .kv("qwen3next.attention.head_count", V::U32(16))
            .kv("qwen3next.attention.head_count_kv", V::U32(2))
            .kv("qwen3next.attention.key_length", V::U32(256))
            .kv("qwen3next.full_attention_interval", V::U32(4))
            .kv("qwen3next.ssm.state_size", V::U32(128))
            .kv("qwen3next.ssm.inner_size", V::U32(4096))
            .kv("qwen3next.ssm.conv_kernel", V::U32(4))
            .kv("qwen3next.ssm.group_count", V::U32(16));
        let t = ArchTraits { hybrid: true, ..Default::default() };
        let s = ModelShape::from_gguf(&header(b), &t).unwrap();
        assert_eq!(s.kv.iter().filter(|l| l.elems > 0).count(), 2); // layers 3 and 7
        let per_layer = 128 * 4096 + 3 * (4096 + 2 * 16 * 128);
        assert_eq!(s.state_bytes, 6 * per_layer * 4);
        let kv0 = s.kv_bytes(0, KvType::F16, 512);
        assert_eq!(kv0, s.state_bytes);
    }

    #[test]
    fn mla_uses_the_latent() {
        let b = GgufBuilder::new()
            .kv("general.architecture", V::Str("deepseek2".into()))
            .kv("deepseek2.block_count", V::U32(10))
            .kv("deepseek2.embedding_length", V::U32(2048))
            .kv("deepseek2.attention.head_count", V::U32(16))
            .kv("deepseek2.attention.head_count_kv", V::U32(16))
            .kv("deepseek2.attention.kv_lora_rank", V::U32(512))
            .kv("deepseek2.rope.dimension_count", V::U32(64));
        let s = ModelShape::from_gguf(&header(b), &ArchTraits::default()).unwrap();
        assert_eq!(s.kv_bytes(1000, KvType::F16, 512), 10 * 576 * 1000 * 2);
    }

    fn weights_8b() -> (ModelShape, WeightProfile) {
        let h = header(dense_llama(32, 8));
        let s = ModelShape::from_gguf(&h, &ArchTraits::default()).unwrap();
        // 4.9 GB model: 32 layers of 140 MB, embeddings 0.4 GB, output 0.0 GB
        let w = WeightProfile {
            total: 4_900_000_000,
            ram_only: 400_000_000,
            nonlayer_gpu: 100_000_000,
            layer_dense: vec![140_000_000; 32],
            layer_expert: vec![0; 32],
            basis: ProfileBasis::AllTensors,
        };
        (s, w)
    }

    #[test]
    fn small_model_on_big_gpu_is_full_gpu_with_long_context() {
        let (s, w) = weights_8b();
        let hw = Hardware::new(16.0, 32.0);
        let r = Estimator::new(&s, &w, &hw).recommend();
        assert!(r.plan.fits);
        assert_eq!(r.plan.offload, Offload::FullGpu);
        // the model was trained for 131072; the old policy cap of 32768 is gone, so the recommendation is longer than that
        assert!(r.plan.context > 32_768 && r.plan.context <= 131_072, "{}", r.plan.context);
        assert!(r.plan.vram_bytes < hw.usable_vram());
        assert_eq!(r.plan.label, "estimate");
        assert!(!r.plan.reasons.is_empty());
    }

    #[test]
    fn same_model_on_a_4gb_card_offloads_layers() {
        let (s, w) = weights_8b();
        let hw = Hardware::new(4.0, 16.0);
        let r = Estimator::new(&s, &w, &hw).recommend();
        assert!(r.plan.fits);
        match r.plan.offload {
            Offload::GpuLayers { gpu_layers, total_layers } => assert!(gpu_layers > 0 && gpu_layers < total_layers),
            o => panic!("expected partial offload, got {o:?}"),
        }
        assert!(r.plan.vram_bytes <= hw.usable_vram());
        // partial offload: the old cap was 16384, and a rung is only taken when the offload class stays
        assert!(r.plan.context > 0 && r.plan.context <= 131_072, "{}", r.plan.context);
    }

    #[test]
    fn no_gpu_means_cpu_only_and_ram_limit_is_reported() {
        let (s, w) = weights_8b();
        let r = Estimator::new(&s, &w, &Hardware::new(0.0, 16.0)).recommend();
        assert_eq!(r.plan.offload, Offload::CpuOnly);
        assert!(r.plan.fits);
        let r = Estimator::new(&s, &w, &Hardware::new(0.0, 5.0)).recommend();
        assert!(!r.plan.fits);
        assert!(r.plan.reasons.iter().any(|x| x.contains("System RAM is the limit")));
    }

    #[test]
    fn plan_for_scales_the_compute_buffer_with_context_by_the_mask_term() {
        let (s, w) = weights_8b();
        let hw = Hardware::new(24.0, 32.0);
        let e = Estimator::new(&s, &w, &hw);
        let a = e.plan_for(4096, Offload::FullGpu);
        let b = e.plan_for(8192, Offload::FullGpu);
        let ub = overhead_for("llama_cpp").ubatch;
        // ubatch * ctx * 2 bytes (f16 mask) is the only context-dependent part of the compute buffer
        assert_eq!(b.vram_parts.compute - a.vram_parts.compute, ub * 4096 * 2);
        assert_eq!(a.vram_parts.weights, b.vram_parts.weights);
        assert!(b.vram_parts.kv > a.vram_parts.kv);
        assert_eq!(a.vram_parts.fixed, overhead_for("llama_cpp").gpu_context_bytes);
        assert!(a.ram_parts.fixed > 0);
        // the CPU-only plan holds the weights in RAM and nothing in VRAM
        let c = e.plan_for(4096, Offload::CpuOnly);
        assert_eq!(c.vram_bytes, 0);
        assert!(c.ram_parts.weights >= w.total);
    }

    #[test]
    fn mtp_layer_is_not_counted_as_a_run_layer() {
        let with_mtp = dense_llama(41, 8).kv("llama.nextn_predict_layers", V::U32(1));
        let s = ModelShape::from_gguf(&header(with_mtp), &ArchTraits::default()).unwrap();
        let plain = ModelShape::from_gguf(&header(dense_llama(40, 8)), &ArchTraits::default()).unwrap();
        assert_eq!(s.n_layer, 40);
        assert_eq!(s.kv_bytes(4096, KvType::F16, 256), plain.kv_bytes(4096, KvType::F16, 256));
    }

    #[test]
    fn param_split_from_shape_alone_is_close_and_the_profile_keeps_the_file_size() {
        let b = dense_llama(32, 8)
            .kv("llama.feed_forward_length", V::U32(14336))
            .kv("llama.vocab_size", V::U32(128256))
            .kv("tokenizer.ggml.tokens", V::ArrStr(vec!["a".into(); 128]));
        let h = header(b);
        let s = ModelShape::from_gguf(&h, &ArchTraits::default()).unwrap();
        let p = ParamSplit::from_header(&h, &s);
        // an 8B Llama: 7.0 B in the layers, 0.5 B embedding, separate output matrix above 3.2 B layer parameters
        assert!(!p.tied);
        let layers: u64 = p.layer_dense.iter().sum();
        assert!((6.9e9..7.1e9).contains(&(layers as f64)), "{layers}");
        let w = WeightProfile::from_split(&p, 4_900_000_000);
        assert_eq!(w.total, 4_900_000_000);
        assert_eq!(w.layer_dense.len(), 32);
        let parts = w.ram_only + w.nonlayer_gpu + w.layer_dense.iter().sum::<u64>() + w.layer_expert.iter().sum::<u64>();
        assert!(parts.abs_diff(w.total) < w.total / 100, "{parts} vs {}", w.total);
    }
    #[test]
    fn moe_keeps_attention_on_gpu_and_moves_experts() {
        // 40 layers: dense 100 MB, experts 700 MB each (30 GB total), 8 GB-ish card
        let b = GgufBuilder::new()
            .kv("general.architecture", V::Str("qwen3moe".into()))
            .kv("qwen3moe.block_count", V::U32(40))
            .kv("qwen3moe.embedding_length", V::U32(2048))
            .kv("qwen3moe.attention.head_count", V::U32(32))
            .kv("qwen3moe.attention.head_count_kv", V::U32(4))
            .kv("qwen3moe.attention.key_length", V::U32(128))
            .kv("qwen3moe.expert_count", V::U32(128))
            .kv("qwen3moe.expert_used_count", V::U32(8))
            .kv("qwen3moe.context_length", V::U32(40960));
        let s = ModelShape::from_gguf(&header(b), &ArchTraits::default()).unwrap();
        assert!(s.is_moe());
        let w = WeightProfile {
            total: 32_000_000_000,
            ram_only: 300_000_000,
            nonlayer_gpu: 300_000_000,
            layer_dense: vec![100_000_000; 40],
            layer_expert: vec![750_000_000; 40],
            basis: ProfileBasis::AllTensors,
        };
        let hw = Hardware::new(8.0, 64.0);
        let r = Estimator::new(&s, &w, &hw).recommend();
        assert!(r.plan.fits);
        match r.plan.offload {
            Offload::CpuMoe { cpu_moe_layers, total_layers } => {
                assert_eq!(total_layers, 40);
                assert!(cpu_moe_layers > 20, "most experts must leave the GPU: {cpu_moe_layers}");
            }
            o => panic!("expected cpu-moe, got {o:?}"),
        }
        assert!(r.plan.vram_bytes <= hw.usable_vram());
        // and a 24 GB card has to take everything it can: more of the model on GPU
        let r24 = Estimator::new(&s, &w, &Hardware::new(24.0, 64.0)).recommend();
        match r24.plan.offload {
            Offload::CpuMoe { cpu_moe_layers, .. } => assert!(cpu_moe_layers < 20),
            Offload::FullGpu => panic!("30 GB of weights cannot fit in 24 GB"),
            _ => {}
        }
    }

    #[test]
    fn profile_from_tensors_classifies_and_scales() {
        let mk = |name: &str, bytes: u64| TensorInfo {
            name: name.into(),
            dims: vec![1],
            ggml_type: 0,
            offset: 0,
            n_elements: 1,
            n_bytes: bytes,
            size_exact: true,
        };
        let tensors = vec![
            mk("token_embd.weight", 1000),
            mk("output.weight", 500),
            mk("output_norm.weight", 10),
            mk("blk.0.attn_q.weight", 100),
            mk("blk.0.ffn_gate_exps.weight", 900),
            mk("blk.0.ffn_gate_shexp.weight", 50),
            mk("blk.1.attn_q.weight", 100),
            mk("blk.1.ffn_down_exps.weight", 900),
        ];
        let w = WeightProfile::from_tensors(&tensors, 4, 10_000, true);
        assert_eq!(w.ram_only, 1000);
        assert_eq!(w.nonlayer_gpu, 510);
        assert_eq!(w.layer_dense[0], 150);
        assert_eq!(w.layer_expert[1], 900);
        // layers 2 and 3 were not seen: filled with the mean of seen layers
        assert_eq!(w.layer_dense[3], 125);
        assert_eq!(w.layer_expert[2], 900);
        // incomplete tables get scaled up to the file total
        let w2 = WeightProfile::from_tensors(&tensors, 2, 20_000, false);
        let layers: u64 = w2.layer_dense.iter().chain(&w2.layer_expert).sum();
        assert!((layers as i64 - (20_000 - 1000 - 510)).abs() < 8, "{layers}");
        assert_eq!(w2.basis, ProfileBasis::FirstShardScaled);
        // tied output: no output.weight -> the embedding table is also needed on the GPU
        let w3 = WeightProfile::from_tensors(&[mk("token_embd.weight", 1000), mk("blk.0.attn_q.weight", 5)], 1, 1005, true);
        assert_eq!(w3.nonlayer_gpu, 1000);
        // scaling to another quantisation keeps the structure
        let half = w.scaled_to(5_000);
        assert_eq!(half.ram_only, 500);
    }

    #[test]
    fn usable_memory_reserves() {
        let hw = Hardware::new(16.0, 32.0);
        assert!(hw.usable_vram() < 15 * GIB && hw.usable_vram() > 14 * GIB);
        assert_eq!(hw.usable_ram(), 32 * GIB - (32 * GIB * 15 / 100));
        assert_eq!(Hardware::new(0.0, 8.0).usable_vram(), 0);
    }

    #[test]
    fn quant_table() {
        assert_eq!(bits_per_weight("UD-Q4_K_XL"), Some(4.89));
        assert_eq!(bits_per_weight("bf16"), Some(16.0));
        assert_eq!(bits_per_weight("nope"), None);
    }

    fn est_with(extras: Vec<ExtraModel>) -> (Plan, Plan) {
        let (s, w) = weights_8b();
        let hw = Hardware::new(16.0, 32.0);
        let mut e = Estimator::new(&s, &w, &hw);
        let ctx = 8192;
        let plain = e.plan_for(ctx, Offload::FullGpu);
        e.extras = extras;
        (plain, e.plan_for(ctx, Offload::FullGpu))
    }

    #[test]
    fn a_plain_model_is_estimated_exactly_as_before_extras_existed() {
        let (s, w) = weights_8b();
        let hw = Hardware::new(16.0, 32.0);
        let e = Estimator::new(&s, &w, &hw);
        assert!(e.extras.is_empty());
        let p = e.plan_for(8192, Offload::FullGpu);
        let o = overhead_for("llama_cpp");
        // weights of the 32 layers and the output head, the f16 KV cache, one micro-batch of compute buffers, the CUDA context
        let weights = 32 * 140_000_000 + 100_000_000;
        let kv = 1u64 << 30;
        let compute = o.ubatch * (16 * 4096 + 12 * 12288) + o.ubatch * 8192 * 2;
        assert_eq!(p.vram_parts.weights, weights);
        assert_eq!(p.vram_parts.kv, kv);
        assert_eq!(p.vram_parts.compute, compute);
        assert_eq!(p.vram_bytes, weights + kv + compute + o.gpu_context_bytes);
        assert!(p.extras.is_empty());
    }

    #[test]
    fn the_vision_projector_adds_its_weights_and_a_compute_buffer_to_video_memory() {
        let proj = ExtraModel::mmproj("Vision projector", 600 * MIB);
        let (plain, with) = est_with(vec![proj.clone()]);
        // 600 MiB / 4 = 150 MiB compute buffer (inside the 128..512 MiB clamp)
        assert_eq!(with.vram_bytes - plain.vram_bytes, 600 * MIB + 150 * MIB);
        assert_eq!(with.ram_bytes, plain.ram_bytes, "the projector is offloaded with the model");
        assert_eq!(with.extras.len(), 1);
        assert_eq!((with.extras[0].kind, with.extras[0].vram_bytes), (ExtraKind::Mmproj, 750 * MIB));
        // tiny and huge projectors hit the clamp
        assert_eq!(ExtraModel::mmproj("p", 10 * MIB).compute_fixed, 128 * MIB);
        assert_eq!(ExtraModel::mmproj("p", 8 * GIB).compute_fixed, 512 * MIB);
        // no GPU: everything lands in RAM
        let (s, w) = weights_8b();
        let hw = Hardware::new(0.0, 32.0);
        let mut e = Estimator::new(&s, &w, &hw);
        let base = e.plan_for(4096, Offload::CpuOnly);
        e.extras = vec![proj];
        let cpu = e.plan_for(4096, Offload::CpuOnly);
        assert_eq!(cpu.vram_bytes, 0);
        assert_eq!(cpu.ram_bytes - base.ram_bytes, 750 * MIB);
    }

    #[test]
    fn a_draft_model_adds_weights_its_own_kv_cache_and_compute_buffer() {
        // a small draft: 12 layers, 2 KV heads of 64
        let b = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(12))
            .kv("llama.embedding_length", V::U32(1024))
            .kv("llama.attention.head_count", V::U32(16))
            .kv("llama.attention.head_count_kv", V::U32(2))
            .kv("llama.feed_forward_length", V::U32(2816));
        let ds = ModelShape::from_gguf(&header(b), &ArchTraits::default()).unwrap();
        let draft = ExtraModel::draft("Draft model", &ds, 400 * MIB);
        let (plain, with) = est_with(vec![draft]);
        let o = overhead_for("llama_cpp");
        let kv = 12 * 8192 * 2 * (64 + 64) * 2; // layers * ctx * kv_heads * (k + v) * f16
        let compute = o.ubatch * (16 * 1024 + 12 * 2816) + o.ubatch * 8192 * 2;
        assert_eq!(with.vram_bytes - plain.vram_bytes, 400 * MIB + kv + compute);
        assert_eq!(with.extras[0].kv_bytes, kv);
        assert!(with.reasons.iter().any(|r| r.contains("Draft model adds")), "{:?}", with.reasons);
        // the main model's own numbers did not move
        assert_eq!(with.kv_bytes, plain.kv_bytes);
    }

    #[test]
    fn mtp_blocks_are_counted_from_the_tensors_past_the_run_layers() {
        // 5 blocks in the file, the last one is the MTP block: 4 layers run
        let b = dense_llama(5, 8)
            .kv("llama.nextn_predict_layers", V::U32(1))
            .tensor("blk.0.attn_q.weight", &[10, 10], 0)
            .tensor("blk.3.attn_q.weight", &[10, 10], 0)
            .tensor("blk.4.nextn.eh_proj.weight", &[100, 10], 0)
            .tensor("blk.4.attn_q.weight", &[10, 10], 0);
        let h = header(b);
        let shape = ModelShape::from_gguf(&h, &ArchTraits::default()).unwrap();
        assert_eq!(shape.n_layer, 4);
        let x = ExtraModel::mtp_from_header(&h, &shape).expect("mtp blocks");
        assert_eq!(x.kind, ExtraKind::Mtp);
        assert_eq!(x.weights_bytes, (1000 + 100) * 4, "only blk.4.* (f32)");
        assert_eq!(x.kv.len(), 1);
        // 1 block * 8 heads * (128 + 128) elements * 1000 tokens * 2 bytes
        let c = x.cost(1000, KvType::F16, KvType::F16, overhead_for("llama_cpp"), true, true);
        assert_eq!(c.kv_bytes, 8 * 256 * 1000 * 2);
        // a file without the key, or an MTP key with no tensors read, adds nothing
        let plain = header(dense_llama(4, 8).tensor("blk.0.attn_q.weight", &[10, 10], 0));
        assert!(ExtraModel::mtp_from_header(&plain, &shape).is_none());
        let (base, with) = est_with(vec![ExtraModel::mtp("MTP blocks", &shape, 1, 4400)]);
        assert_eq!(with.vram_bytes - base.vram_bytes, 4400 + 8 * 256 * 8192 * 2);
    }
}

