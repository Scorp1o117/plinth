//! Plinth's drafter step for Basalt v0.7.1 (the MTP layer of the Qwen4-35B-A3B model file).
//!
//! The SC117 GGUF carries the model's next-token layer as `blk.40` (Q5_K, plus F32 norms and BF16 indexer weights). Basalt's
//! converter builds the drafter sections (`mtp/dense`, `mtp/dense.index`, `mtp/experts`) from the BF16 tensors of the Hugging
//! Face checkpoint (`mtp_fetch.py` writes them as `mtp-manifest.json` plus `tensors/<name>.bin`) and has no input for a GGUF
//! layer of this architecture. This step writes that same directory from `blk.40`: the same tensor names and shapes as the
//! checkpoint's `mtp.*` tensors, the values dequantized as ggml does and rounded once to BF16. The pinned converter then does
//! its own Q8_0 and Q2_0 rounding, unchanged (`--mtp-source DIR --draft-vocab FILE`), and the trunk adapter tells it the
//! drafter's width (`PLINTH_MTP_SHAPE`).
//!
//! The mapping was checked against the official `Qwen/Qwen4-35B-A3B` checkpoint by range reads (see the RC5.5 notes): the
//! indexer, gate and norm tensors equal it exactly (the GGUF's norms hold the checkpoint value + 1, so this step writes
//! value - 1, because the converter adds the 1), the Q5_K tensors equal it up to the Q5_K rounding.
//!
//! The step also writes the draft vocabulary (`draft-vocab.i32`, int32 token ids) from the file the Basalt source ships
//! (`data/draft-vocab/qwen4-mtp.txt`, extracted next to the converter by the converter component).

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::requant::{dequant_q6k_block, f16_to_f32, Hooks};
use crate::error::{Error, IoContext, Result};
use crate::gguf::TensorTable;

/// Version of this step's code and mapping; part of the pack identity.
pub const STEP_VERSION: u32 = 1;

/// A digest of this step's own code (this file without its tests): the mapping, the reading of the GGUF and the writing of the
/// BF16 tensors. It is part of the pack identity next to [`STEP_VERSION`], so a change to the implementation makes the packs it
/// made not fresh without anyone having to remember to raise the version.
pub fn code_digest() -> &'static str {
    static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIGEST.get_or_init(|| super::source_digest(include_str!("mtp.rs")))
}
/// The Basalt build this step was written and proven for.
pub const BUILD: &str = "v0.7.1";
/// Folder of the BF16 tensors in the work folder.
pub const DIR_NAME: &str = "mtp-src";
pub const MANIFEST_NAME: &str = "mtp-manifest.json";
pub const DRAFT_VOCAB_NAME: &str = "draft-vocab.i32";
/// What the step leaves in the work folder next to the pack.
pub const REPORT_NAME: &str = "mtp-report.json";
/// The drafter's width, number of expert slots and expert width (the pinned converter has the widths of another model).
pub const H: u64 = 2048;
pub const FF: u64 = 512;
pub const NE: u64 = 256;
/// Value of `PLINTH_MTP_SHAPE`: what the trunk adapter sets `model_sections.MTP_H, MTP_FF, MTP_NE` to.
pub const SHAPE_ENV: &str = "2048,512,256";
/// The vocabulary the shipped draft vocabulary was made for (`n_vocab=` in its header).
pub const N_VOCAB: u64 = 248_320;
/// Name of `data/draft-vocab/qwen4-mtp.txt` in the converter folder, and its SHA-256 in the v0.7.1 source.
pub const DRAFT_VOCAB_TXT: &str = "qwen4-mtp-draft-vocab.txt";
pub const DRAFT_VOCAB_TXT_SHA256: &str = "f40cfdb0e0873ce980a9147108585155dc03e46e087da2bd78d6605af1ac93cc";

const GGML_F32: u32 = 0;
const GGML_F16: u32 = 1;
const GGML_Q5_K: u32 = 13;
const GGML_Q6_K: u32 = 14;
const GGML_BF16: u32 = 30;
const QK_K: usize = 256;
const Q5K_BYTES: usize = 176;
const Q6K_BYTES: usize = 210;
/// Source bytes read at a time.
const CHUNK_BYTES: u64 = 8 << 20;

/// Whether this build gets the drafter step (and a model file that has the layer for it, see [`layer_of`]).
pub fn for_build(version: &str) -> bool {
    version == BUILD
}

// ---- the mapping --------------------------------------------------------------------------------------------------------

/// One piece of an output tensor: rows `row0..row0+rows` and columns `col0..col0+cols` of the GGUF tensor `blk.<layer>.<src>`
/// (a GGUF tensor is `rows` rows of `dims[0]` values; the rows of a 3-D tensor are `dims[1] * dims[2]`).
type PieceSpec = (&'static str, u64, u64, u64, u64);

struct Spec {
    /// The checkpoint's tensor name (`mtp.` + ...), which the converter shortens.
    out: &'static str,
    /// Its shape (numpy order).
    shape: &'static [u64],
    /// The converter adds 1 to 1-D tensors (the Gemma RMSNorm); the GGUF holds the value with the 1 already in.
    minus_one: bool,
    pieces: &'static [PieceSpec],
}

macro_rules! spec {
    ($out:expr, [$($d:expr),+], $m1:expr, [$($p:expr),+]) => {
        Spec { out: $out, shape: &[$($d),+], minus_one: $m1, pieces: &[$($p),+] }
    };
}

/// The 29 tensors that are plain slices of GGUF tensors (the experts' two tensors come with [`EXPERT_OUT`]).
const SPECS: &[Spec] = &[
    spec!("mtp.fc_embedding.weight", [2048, 2048], false, [("nextn.eh_proj.weight", 0, 2048, 0, 2048)]),
    spec!("mtp.fc_hidden.weight", [2048, 2048], false, [("nextn.eh_proj.weight", 0, 2048, 2048, 2048)]),
    spec!("mtp.pre_fc_norm_embedding.weight", [2048], true, [("nextn.enorm.weight", 0, 1, 0, 2048)]),
    spec!("mtp.pre_fc_norm_hidden.weight", [8192], true, [("nextn.hnorm.weight", 0, 1, 0, 8192)]),
    spec!("mtp.hyper_connection_mixer.hc_norm.weight", [8192], true, [("nextn.hc_head_norm.weight", 0, 1, 0, 8192)]),
    spec!("mtp.hyper_connection_mixer.input_mix_weight_down.weight", [256, 8192], false, [("nextn.hc_head_down.weight", 0, 256, 0, 8192)]),
    spec!("mtp.hyper_connection_mixer.input_mix_weight_up.weight", [8192, 256], false, [("nextn.hc_head_up.weight", 0, 8192, 0, 256)]),
    spec!("mtp.layers.0.attn_hyper_connection.block_inject_weight.weight", [4, 8192], false, [("hc_attn_down_inject.weight", 256, 4, 0, 8192)]),
    spec!("mtp.layers.0.attn_hyper_connection.hc_norm.weight", [8192], true, [("hc_attn_norm.weight", 0, 1, 0, 8192)]),
    spec!("mtp.layers.0.attn_hyper_connection.input_mix_weight_down.weight", [256, 8192], false, [("hc_attn_down_inject.weight", 0, 256, 0, 8192)]),
    spec!("mtp.layers.0.attn_hyper_connection.input_mix_weight_up.weight", [8192, 256], false, [("hc_attn_up.weight", 0, 8192, 0, 256)]),
    spec!("mtp.layers.0.mlp_hyper_connection.block_inject_weight.weight", [4, 8192], false, [("hc_ffn_down_inject.weight", 256, 4, 0, 8192)]),
    spec!("mtp.layers.0.mlp_hyper_connection.hc_norm.weight", [8192], true, [("hc_ffn_norm.weight", 0, 1, 0, 8192)]),
    spec!("mtp.layers.0.mlp_hyper_connection.input_mix_weight_down.weight", [256, 8192], false, [("hc_ffn_down_inject.weight", 0, 256, 0, 8192)]),
    spec!("mtp.layers.0.mlp_hyper_connection.input_mix_weight_up.weight", [8192, 256], false, [("hc_ffn_up.weight", 0, 8192, 0, 256)]),
    spec!("mtp.layers.0.mlp.experts.down_proj", [256, 2048, 512], false, [("ffn_down_exps.weight", 0, 524_288, 0, 512)]),
    spec!("mtp.layers.0.mlp.gate.weight", [256, 2048], false, [("ffn_gate_inp.weight", 0, 256, 0, 2048)]),
    spec!("mtp.layers.0.mlp.shared_expert.down_proj.weight", [2048, 512], false, [("ffn_down_shexp.weight", 0, 2048, 0, 512)]),
    spec!("mtp.layers.0.mlp.shared_expert.gate_proj.weight", [512, 2048], false, [("ffn_gate_shexp.weight", 0, 512, 0, 2048)]),
    spec!("mtp.layers.0.mlp.shared_expert.up_proj.weight", [512, 2048], false, [("ffn_up_shexp.weight", 0, 512, 0, 2048)]),
    spec!("mtp.layers.0.mlp.shared_expert_gate.weight", [1, 2048], false, [("ffn_gate_inp_shexp.weight", 0, 1, 0, 2048)]),
    spec!("mtp.layers.0.self_attn.indexer.index_qk_proj.weight", [640, 2048], false, [("indexer.q_proj.weight", 0, 512, 0, 2048), ("indexer.k_proj.weight", 0, 128, 0, 2048)]),
    spec!("mtp.layers.0.self_attn.indexer.k_layernorm.weight", [128], true, [("indexer.k_norm.weight", 0, 1, 0, 128)]),
    spec!("mtp.layers.0.self_attn.indexer.q_layernorm.weight", [128], true, [("indexer.q_norm.weight", 0, 1, 0, 128)]),
    spec!("mtp.layers.0.self_attn.k_norm.weight", [256], true, [("attn_k_norm.weight", 0, 1, 0, 256)]),
    spec!("mtp.layers.0.self_attn.k_proj.weight", [512, 2048], false, [("attn_k.weight", 0, 512, 0, 2048)]),
    spec!("mtp.layers.0.self_attn.o_proj.weight", [2048, 4096], false, [("attn_output.weight", 0, 2048, 0, 4096)]),
    spec!("mtp.layers.0.self_attn.q_norm.weight", [256], true, [("attn_q_norm.weight", 0, 1, 0, 256)]),
    spec!("mtp.layers.0.self_attn.q_proj.weight", [8192, 2048], false, [("attn_q.weight", 0, 8192, 0, 2048)]),
    spec!("mtp.layers.0.self_attn.v_proj.weight", [512, 2048], false, [("attn_v.weight", 0, 512, 0, 2048)]),
];

/// `gate_up_proj` [256, 1024, 2048]: per expert, its gate rows then its up rows.
const EXPERT_OUT: &str = "mtp.layers.0.mlp.experts.gate_up_proj";

/// The text that names this step's code and mapping in the pack identity.
pub fn identity_text() -> String {
    identity_text_with(code_digest())
}

/// [`identity_text`] for a given digest of the step's code (tests change it to show that a changed implementation changes the identity).
pub fn identity_text_with(code: &str) -> String {
    let mut s = format!("plinth-mtp step {STEP_VERSION} code {code} build {BUILD} shape {SHAPE_ENV} n_vocab {N_VOCAB} draft-vocab {DRAFT_VOCAB_TXT_SHA256}\n");
    for sp in SPECS {
        s.push_str(&format!("{} {:?} -1:{}", sp.out, sp.shape, sp.minus_one));
        for (src, r0, r, c0, c) in sp.pieces {
            s.push_str(&format!(" {src}[{r0}+{r},{c0}+{c}]"));
        }
        s.push('\n');
    }
    s.push_str(&format!("{EXPERT_OUT} [{NE}, {}, {H}] per expert ffn_gate_exps[e*{FF}+{FF}] then ffn_up_exps[e*{FF}+{FF}]\n", 2 * FF));
    s
}

// ---- the plan -----------------------------------------------------------------------------------------------------------

/// A GGUF tensor the step reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Source {
    pub name: String,
    pub shard: usize,
    pub ggml_type: u32,
    /// Values per row (`dims[0]`) and number of rows (the product of the other dimensions, 1 for a vector).
    pub cols: u64,
    pub rows: u64,
    /// Absolute offset of the tensor's bytes in the shard.
    pub offset: u64,
}

impl Source {
    fn row_bytes(&self) -> u64 {
        let (block, bytes) = geometry(self.ggml_type).expect("a planned source has a supported type");
        self.cols / block * bytes
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Piece {
    pub source: usize,
    pub row0: u64,
    pub rows: u64,
    pub col0: u64,
    pub cols: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OutTensor {
    pub name: String,
    pub shape: Vec<u64>,
    pub minus_one: bool,
    pub pieces: Vec<Piece>,
}

impl OutTensor {
    pub fn bytes(&self) -> u64 {
        self.shape.iter().product::<u64>() * 2
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub layer: u64,
    pub sources: Vec<Source>,
    pub outputs: Vec<OutTensor>,
    /// The BF16 bytes the step writes (without the vocabulary).
    pub total_bytes: u64,
}

/// (values per block, bytes per block) of a ggml type this step reads.
fn geometry(t: u32) -> Option<(u64, u64)> {
    match t {
        GGML_F32 => Some((1, 4)),
        GGML_F16 | GGML_BF16 => Some((1, 2)),
        GGML_Q5_K => Some((QK_K as u64, Q5K_BYTES as u64)),
        GGML_Q6_K => Some((QK_K as u64, Q6K_BYTES as u64)),
        _ => None,
    }
}

/// The index of the next-token layer of a model file: the first layer after the trunk.
pub fn layer_of(block_count: u64, nextn_predict_layers: u64) -> Option<u64> {
    (nextn_predict_layers == 1 && block_count > 1).then(|| block_count - 1)
}

/// The tensors to write for the model file with these tensor tables, or why the file cannot give a drafter.
pub fn plan(tables: &[TensorTable], layer: u64) -> std::result::Result<Plan, String> {
    let mut p = Plan { layer, ..Default::default() };
    let find = |name: &str| -> std::result::Result<(usize, &crate::gguf::TensorEntry, u64), String> {
        let mut found = None;
        for (i, t) in tables.iter().enumerate() {
            for e in &t.tensors {
                if e.name == name {
                    if found.is_some() {
                        return Err(format!("{name} is in the model file twice"));
                    }
                    found = Some((i, e, t.data_start));
                }
            }
        }
        found.ok_or_else(|| format!("the model file has no {name}, which the drafter needs (its next-token layer is blk.{layer})"))
    };
    let add_source = |p: &mut Plan, tail: &str| -> std::result::Result<usize, String> {
        let name = format!("blk.{layer}.{tail}");
        if let Some(i) = p.sources.iter().position(|s| s.name == name) {
            return Ok(i);
        }
        let (shard, e, data_start) = find(&name)?;
        let Some((block, _)) = geometry(e.ggml_type) else {
            return Err(format!("{name} is ggml type {}, which this step cannot read (F32, F16, BF16, Q5_K and Q6_K)", e.ggml_type));
        };
        let cols = *e.dims.first().ok_or_else(|| format!("{name} has no dimensions"))?;
        if cols % block != 0 {
            return Err(format!("{name}: its rows of {cols} values are not whole blocks of {block}"));
        }
        let rows: u64 = e.dims.iter().skip(1).product();
        p.sources.push(Source { name, shard, ggml_type: e.ggml_type, cols, rows, offset: data_start + e.offset });
        Ok(p.sources.len() - 1)
    };
    let push = |p: &mut Plan, name: &str, shape: &[u64], minus_one: bool, pieces: Vec<(usize, u64, u64, u64, u64)>| -> std::result::Result<(), String> {
        let numel: u64 = shape.iter().product();
        let mut have = 0;
        let mut out = Vec::new();
        for (source, row0, rows, col0, cols) in pieces {
            let s = &p.sources[source];
            if row0 + rows > s.rows || col0 + cols > s.cols {
                return Err(format!("{}: the file's tensor is {} x {} values, {name} needs rows {row0}..{} and columns {col0}..{}", s.name, s.rows, s.cols, row0 + rows, col0 + cols));
            }
            if Some(&cols) != shape.last() {
                return Err(format!("{name}: a piece of {cols} columns does not fit the shape {shape:?}"));
            }
            have += rows * cols;
            out.push(Piece { source, row0, rows, col0, cols });
        }
        if have != numel {
            return Err(format!("{name}: its pieces hold {have} values, the shape {shape:?} has {numel}"));
        }
        p.total_bytes += numel * 2;
        p.outputs.push(OutTensor { name: name.to_string(), shape: shape.to_vec(), minus_one, pieces: out });
        Ok(())
    };
    for sp in SPECS {
        let mut pieces = Vec::new();
        for (tail, r0, r, c0, c) in sp.pieces {
            pieces.push((add_source(&mut p, tail)?, *r0, *r, *c0, *c));
        }
        push(&mut p, sp.out, sp.shape, sp.minus_one, pieces)?;
    }
    let gate = add_source(&mut p, "ffn_gate_exps.weight")?;
    let up = add_source(&mut p, "ffn_up_exps.weight")?;
    let mut pieces = Vec::new();
    for e in 0..NE {
        pieces.push((gate, e * FF, FF, 0, H));
        pieces.push((up, e * FF, FF, 0, H));
    }
    push(&mut p, EXPERT_OUT, &[NE, 2 * FF, H], false, pieces)?;
    // the vocabulary the shipped draft vocabulary is for: the token embedding says how many tokens the model has
    let (_, emb, _) = find("token_embd.weight")?;
    if emb.dims.get(1) != Some(&N_VOCAB) {
        return Err(format!("the model has {:?} tokens, the draft vocabulary of Basalt {BUILD} is for {N_VOCAB}", emb.dims.get(1)));
    }
    p.outputs.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(p)
}

// ---- dequantization and rounding -----------------------------------------------------------------------------------------

/// ggml's `get_scale_min_k4`.
fn scale_min_k4(j: usize, q: &[u8]) -> (u8, u8) {
    if j < 4 {
        (q[j] & 63, q[j + 4] & 63)
    } else {
        ((q[j + 4] & 0xF) | ((q[j - 4] >> 6) << 4), (q[j + 4] >> 4) | ((q[j] >> 6) << 4))
    }
}

/// ggml's `dequantize_row_q5_K` for one block of 176 bytes (d, dmin, 12 scale bytes, 32 high bits, 128 low nibbles).
pub fn dequant_q5k_block(b: &[u8], y: &mut [f32]) {
    let d = f16_to_f32(u16::from_le_bytes([b[0], b[1]]));
    let min = f16_to_f32(u16::from_le_bytes([b[2], b[3]]));
    let scales = &b[4..16];
    let qh = &b[16..48];
    let ql = &b[48..176];
    let (mut is, mut u1, mut u2) = (0usize, 1u8, 2u8);
    let mut o = 0;
    for j in (0..QK_K).step_by(64) {
        let (sc, m) = scale_min_k4(is, scales);
        let (d1, m1) = (d * sc as f32, min * m as f32);
        let (sc, m) = scale_min_k4(is + 1, scales);
        let (d2, m2) = (d * sc as f32, min * m as f32);
        let q = &ql[j / 2..j / 2 + 32];
        for l in 0..32 {
            y[o + l] = d1 * ((q[l] & 0xF) as i32 + if qh[l] & u1 != 0 { 16 } else { 0 }) as f32 - m1;
        }
        for l in 0..32 {
            y[o + 32 + l] = d2 * ((q[l] >> 4) as i32 + if qh[l] & u2 != 0 { 16 } else { 0 }) as f32 - m2;
        }
        o += 64;
        is += 2;
        u1 <<= 2;
        u2 <<= 2;
    }
}

/// `f32` to BF16, round to nearest even, a NaN made quiet (ggml's `ggml_compute_fp32_to_bf16`).
pub fn f32_to_bf16(f: f32) -> u16 {
    let n = f.to_bits();
    if n & 0x7fff_ffff > 0x7f80_0000 {
        return ((n >> 16) as u16) | 0x40;
    }
    (n.wrapping_add(0x7fff + ((n >> 16) & 1)) >> 16) as u16
}

/// The values of `raw` (whole blocks of `ty`) appended to `out`.
fn dequant_into(ty: u32, raw: &[u8], out: &mut Vec<f32>) {
    match ty {
        GGML_F32 => out.extend(raw.chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))),
        GGML_F16 => out.extend(raw.chunks_exact(2).map(|c| f16_to_f32(u16::from_le_bytes([c[0], c[1]])))),
        GGML_BF16 => out.extend(raw.chunks_exact(2).map(|c| f32::from_bits((u16::from_le_bytes([c[0], c[1]]) as u32) << 16))),
        GGML_Q5_K | GGML_Q6_K => {
            let bytes = if ty == GGML_Q5_K { Q5K_BYTES } else { Q6K_BYTES };
            let start = out.len();
            out.resize(start + raw.len() / bytes * QK_K, 0.0);
            for (b, y) in raw.chunks_exact(bytes).zip(out[start..].chunks_exact_mut(QK_K)) {
                if ty == GGML_Q5_K {
                    dequant_q5k_block(b, y)
                } else {
                    dequant_q6k_block(b, y)
                }
            }
        }
        _ => unreachable!("a planned source has a supported type"),
    }
}

// ---- writing the directory ----------------------------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WrittenTensor {
    pub name: String,
    pub shape: Vec<u64>,
    pub file: String,
    pub sha256: String,
    pub dtype: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub step_version: u32,
    pub layer: u64,
    pub tensors: Vec<WrittenTensor>,
    pub bf16_bytes: u64,
    pub draft_vocab_ids: u64,
    pub draft_vocab_sha256: String,
    pub draft_vocab_txt_sha256: String,
}

fn writes(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes).at(path)
}

/// Writes `<dir>/mtp-src/` (the tensors, the draft vocabulary and, last, the manifest) from the planned tensors of the shards.
pub fn run(plan: &Plan, shards: &[PathBuf], dir: &Path, vocab_txt: &Path, hooks: &Hooks) -> Result<Report> {
    let out_dir = dir.join(DIR_NAME);
    let _ = std::fs::remove_dir_all(&out_dir);
    let result = run_inner(plan, shards, dir, &out_dir, vocab_txt, hooks);
    if result.is_err() {
        let _ = std::fs::remove_dir_all(&out_dir);
    }
    result
}

fn run_inner(plan: &Plan, shards: &[PathBuf], dir: &Path, out_dir: &Path, vocab_txt: &Path, hooks: &Hooks) -> Result<Report> {
    let vocab = draft_vocab(vocab_txt)?;
    std::fs::create_dir_all(out_dir.join("tensors")).at(out_dir)?;
    let written = write_tensors(&plan.sources, &plan.outputs, shards, out_dir, plan.total_bytes, hooks)?;
    let vp = out_dir.join(DRAFT_VOCAB_NAME);
    let ids = vocab.len() as u64 / 4;
    writes(&vp, &vocab)?;
    (hooks.wrote)(vocab.len() as u64)?;
    let report = Report {
        step_version: STEP_VERSION,
        layer: plan.layer,
        tensors: written,
        bf16_bytes: plan.total_bytes,
        draft_vocab_ids: ids,
        draft_vocab_sha256: plinth_core::hash::sha256_bytes(&vocab),
        draft_vocab_txt_sha256: DRAFT_VOCAB_TXT_SHA256.to_string(),
    };
    // the manifest the converter reads (a list, as mtp_fetch.py writes it), last: a folder without it is unfinished
    let manifest = serde_json::to_vec_pretty(&report.tensors).map_err(|e| Error::Unsupported(e.to_string()))?;
    writes(&out_dir.join(MANIFEST_NAME), &manifest)?;
    writes(&dir.join(REPORT_NAME), &serde_json::to_vec_pretty(&report).map_err(|e| Error::Unsupported(e.to_string()))?)?;
    Ok(report)
}

/// The shipped draft vocabulary as int32 ids (what `convert.qwen4_draft_vocab` makes of it), after the file is checked against
/// the hash of the Basalt source it comes from.
pub fn draft_vocab(txt: &Path) -> Result<Vec<u8>> {
    let bytes = std::fs::read(txt).map_err(|e| Error::Unsupported(format!("The Basalt converter folder has no draft vocabulary ({}: {e}). Install the converter component again: plinth engine install --engine basalt --only basalt-converter-071.", txt.display())))?;
    let sha = plinth_core::hash::sha256_bytes(&bytes);
    if sha != DRAFT_VOCAB_TXT_SHA256 {
        return Err(Error::Unsupported(format!("{} is not the draft vocabulary of Basalt {BUILD} (SHA-256 {sha}).", txt.display())));
    }
    ids_from_text(&String::from_utf8_lossy(&bytes))
}

fn ids_from_text(text: &str) -> Result<Vec<u8>> {
    let bad = |why: &str| Error::Unsupported(format!("The draft vocabulary: {why}."));
    let n_vocab: u64 = text
        .split("n_vocab=")
        .nth(1)
        .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next())
        .and_then(|d| d.parse().ok())
        .ok_or_else(|| bad("its header names no n_vocab"))?;
    if n_vocab != N_VOCAB {
        return Err(bad(&format!("it is for {n_vocab} tokens, not {N_VOCAB}")));
    }
    let mut out = Vec::new();
    for line in text.lines().filter(|l| !l.starts_with('#')) {
        for w in line.split_whitespace() {
            let id: i64 = w.parse().map_err(|_| bad(&format!("`{w}` is not an id")))?;
            if id < 0 || id as u64 >= N_VOCAB {
                return Err(bad(&format!("id {id} lies outside the vocabulary")));
            }
            out.extend((id as i32).to_le_bytes());
        }
    }
    if out.is_empty() {
        return Err(bad("it has no ids"));
    }
    Ok(out)
}

/// Writes every output as `<dir>/tensors/<name>.bin` (raw little-endian BF16).
fn write_tensors(sources: &[Source], outputs: &[OutTensor], shards: &[PathBuf], dir: &Path, total: u64, hooks: &Hooks) -> Result<Vec<WrittenTensor>> {
    let mut done = 0u64;
    let mut written = Vec::new();
    let mut raw: Vec<u8> = Vec::new();
    let mut vals: Vec<f32> = Vec::new();
    let mut buf: Vec<u8> = Vec::new();
    for o in outputs {
        let rel = format!("tensors/{}.bin", o.name);
        let path = dir.join(&rel);
        let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&path).at(&path)?);
        let mut hasher = Sha256::new();
        let mut files: std::collections::HashMap<usize, std::fs::File> = Default::default();
        for pc in &o.pieces {
            let s = &sources[pc.source];
            let shard = shards.get(s.shard).ok_or_else(|| Error::Unsupported(format!("{}: no shard {}", s.name, s.shard)))?;
            if !files.contains_key(&s.shard) {
                files.insert(s.shard, std::fs::File::open(shard).at(shard)?);
            }
            let f = files.get_mut(&s.shard).expect("just opened");
            let row_bytes = s.row_bytes();
            let step = (CHUNK_BYTES / row_bytes.max(1)).clamp(1, pc.rows.max(1));
            let mut r = 0;
            while r < pc.rows {
                if (hooks.cancelled)() {
                    return Err(Error::Cancelled);
                }
                let n = step.min(pc.rows - r);
                raw.resize((n * row_bytes) as usize, 0);
                f.seek(SeekFrom::Start(s.offset + (pc.row0 + r) * row_bytes)).at(shard)?;
                f.read_exact(&mut raw).at(shard)?;
                vals.clear();
                dequant_into(s.ggml_type, &raw, &mut vals);
                buf.clear();
                for row in vals.chunks_exact(s.cols as usize) {
                    for &v in &row[pc.col0 as usize..(pc.col0 + pc.cols) as usize] {
                        let v = if o.minus_one { v - 1.0 } else { v };
                        buf.extend(f32_to_bf16(v).to_le_bytes());
                    }
                }
                hasher.update(&buf);
                w.write_all(&buf).at(&path)?;
                (hooks.wrote)(buf.len() as u64)?;
                done += buf.len() as u64;
                (hooks.progress)(done, total, &o.name);
                r += n;
            }
        }
        w.flush().at(&path)?;
        drop(w);
        let len = std::fs::metadata(&path).at(&path)?.len();
        if len != o.bytes() {
            return Err(Error::Unsupported(format!("{}: wrote {len} bytes, expected {}", o.name, o.bytes())));
        }
        written.push(WrittenTensor { name: o.name.clone(), shape: o.shape.clone(), file: rel, sha256: hex::encode(hasher.finalize()), dtype: "BF16".into() });
    }
    Ok(written)
}

/// Deletes the BF16 folder (after the pack has passed its checks) and returns the bytes freed.
pub fn remove_side_files(dir: &Path) -> Result<u64> {
    let d = dir.join(DIR_NAME);
    let mut freed = 0;
    let mut stack = vec![d.clone()];
    while let Some(p) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&p) {
            for e in rd.flatten() {
                match e.metadata() {
                    Ok(m) if m.is_dir() => stack.push(e.path()),
                    Ok(m) => freed += m.len(),
                    Err(_) => {}
                }
            }
        }
    }
    if d.exists() {
        std::fs::remove_dir_all(&d).at(&d)?;
    }
    Ok(freed)
}

/// The tensors of the pinned file's next-token layer that the step reads (name, dims as the file writes them, ggml type): the real
/// file's directory of `blk.40`, for the tests of this module and of the conversion job.
#[cfg(test)]
pub(crate) fn pinned_layer_tensors(layer: u64) -> Vec<(String, Vec<u64>, u32)> {
    let t = |name: &str, dims: &[u64], ggml_type: u32| (format!("blk.{layer}.{name}"), dims.to_vec(), ggml_type);
    vec![
        t("nextn.eh_proj.weight", &[4096, 2048], 13),
        t("nextn.enorm.weight", &[2048], 0),
        t("nextn.hnorm.weight", &[8192], 0),
        t("nextn.hc_head_down.weight", &[8192, 256], 13),
        t("nextn.hc_head_up.weight", &[256, 8192], 13),
        t("nextn.hc_head_norm.weight", &[8192], 0),
        t("hc_attn_down_inject.weight", &[8192, 260], 13),
        t("hc_attn_up.weight", &[256, 8192], 13),
        t("hc_attn_norm.weight", &[8192], 0),
        t("hc_ffn_down_inject.weight", &[8192, 260], 13),
        t("hc_ffn_up.weight", &[256, 8192], 13),
        t("hc_ffn_norm.weight", &[8192], 0),
        t("ffn_down_exps.weight", &[512, 2048, 256], 13),
        t("ffn_gate_exps.weight", &[2048, 512, 256], 13),
        t("ffn_up_exps.weight", &[2048, 512, 256], 13),
        t("ffn_gate_inp.weight", &[2048, 256], 0),
        t("ffn_gate_inp_shexp.weight", &[2048], 0),
        t("ffn_down_shexp.weight", &[512, 2048], 13),
        t("ffn_gate_shexp.weight", &[2048, 512], 13),
        t("ffn_up_shexp.weight", &[2048, 512], 13),
        t("indexer.q_proj.weight", &[2048, 512], 30),
        t("indexer.k_proj.weight", &[2048, 128], 30),
        t("indexer.q_norm.weight", &[128], 0),
        t("indexer.k_norm.weight", &[128], 0),
        t("attn_k_norm.weight", &[256], 0),
        t("attn_q_norm.weight", &[256], 0),
        t("attn_k.weight", &[2048, 512], 13),
        t("attn_q.weight", &[2048, 8192], 13),
        t("attn_v.weight", &[2048, 512], 13),
        t("attn_output.weight", &[4096, 2048], 13),
    ]
}
#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{mtp_converter_can_draft, mtp_takes_drafter, MtpChoice, MTP_DRAFTER_BUILDS};
    use crate::gguf::TensorEntry;

    struct Fixture {
        q5k: Vec<u8>,
        f32s: Vec<u8>,
        bf16_in: Vec<u8>,
        bf16_out: Vec<u8>,
    }

    fn fixture() -> Fixture {
        let text = include_str!("mtp_fixture.txt");
        let get = |k: &str| {
            let l = text.lines().find(|l| l.starts_with(&format!("{k} "))).unwrap();
            hex::decode(l[k.len() + 1..].trim()).unwrap()
        };
        Fixture { q5k: get("q5k"), f32s: get("f32"), bf16_in: get("bf16_in"), bf16_out: get("bf16_out") }
    }

    #[test]
    fn q5_k_dequantizes_to_the_bits_ggml_gives() {
        let f = fixture();
        assert_eq!(f.q5k.len() / Q5K_BYTES, 7);
        let mut got = Vec::new();
        for b in f.q5k.chunks_exact(Q5K_BYTES) {
            let mut y = [0f32; QK_K];
            dequant_q5k_block(b, &mut y);
            for v in y {
                got.extend(v.to_le_bytes());
            }
        }
        assert_eq!(got, f.f32s, "the floats differ from ggml's dequantize_row_q5_K");
        // the block with d = dmin = 0 gives zeros
        assert!(f.f32s[5 * 1024..6 * 1024].chunks_exact(4).all(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0.0));
        // and the same blocks through the generic path
        let mut v = Vec::new();
        dequant_into(GGML_Q5_K, &f.q5k, &mut v);
        assert_eq!(v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>(), f.f32s);
    }

    #[test]
    fn bf16_rounding_is_the_one_ggml_and_the_converter_use() {
        let f = fixture();
        let n = f.bf16_in.len() / 4;
        assert!(n >= 1000 && f.bf16_out.len() == n * 2);
        for i in 0..n {
            let x = f32::from_le_bytes(f.bf16_in[i * 4..i * 4 + 4].try_into().unwrap());
            let want = u16::from_le_bytes([f.bf16_out[i * 2], f.bf16_out[i * 2 + 1]]);
            assert_eq!(f32_to_bf16(x), want, "value {i}: {x:e} ({:#010x})", x.to_bits());
        }
    }

    #[test]
    fn the_draft_vocabulary_text_gives_int32_ids_and_refuses_what_is_wrong() {
        let ok = "# MTP draft vocabulary (n_vocab=248320): header\n# more\n0 1 2 3\n248319 7\n";
        let ids = ids_from_text(ok).unwrap();
        assert_eq!(ids, [0i32, 1, 2, 3, 248319, 7].iter().flat_map(|i| i.to_le_bytes()).collect::<Vec<u8>>());
        assert!(ids_from_text("# n_vocab=248320\n248320\n").is_err(), "an id outside the vocabulary");
        assert!(ids_from_text("# n_vocab=151936\n1 2\n").is_err(), "a vocabulary for another model");
        assert!(ids_from_text("0 1 2\n").is_err(), "no header");
        assert!(ids_from_text("# n_vocab=248320\n").is_err(), "no ids");
        assert!(ids_from_text("# n_vocab=248320\n1 x\n").is_err());
    }

    // ---- the mapping --------------------------------------------------------------------------------------------------

    /// The shapes and byte sizes of the 31 `mtp.*` tensors of Qwen/Qwen4-35B-A3B (safetensors headers, shards 31-33).
    const OFFICIAL: &str = include_str!("mtp_official_shapes.txt");

    fn official() -> Vec<(String, Vec<u64>, u64)> {
        OFFICIAL
            .lines()
            .filter(|l| !l.trim().is_empty() && !l.starts_with('#'))
            .map(|l| {
                let mut w = l.split_whitespace();
                let (name, shape, bytes) = (w.next().unwrap().to_string(), w.next().unwrap(), w.next().unwrap().parse().unwrap());
                (name, shape.split('x').map(|d| d.parse().unwrap()).collect(), bytes)
            })
            .collect()
    }

    /// The tensor directories of a model file shaped like the pinned one (blk.40 of it, no data).
    fn pinned_like(layer: u64) -> Vec<TensorTable> {
        let mut tensors: Vec<TensorEntry> = pinned_layer_tensors(layer).into_iter().map(|(name, dims, ggml_type)| TensorEntry { name, dims, ggml_type, offset: 0 }).collect();
        tensors.push(TensorEntry { name: "token_embd.weight".into(), dims: vec![2048, 248_320], ggml_type: 12, offset: 0 });
        vec![TensorTable { data_start: 0, tensors }]
    }
    #[test]
    fn the_plan_makes_exactly_the_31_tensors_and_shapes_of_the_official_checkpoint() {
        let p = plan(&pinned_like(40), 40).unwrap();
        let want = official();
        assert_eq!(want.len(), 31);
        assert_eq!(p.outputs.len(), 31);
        let mut want = want;
        want.sort();
        for (o, (name, shape, bytes)) in p.outputs.iter().zip(&want) {
            assert_eq!((&o.name, &o.shape, o.bytes()), (name, shape, *bytes));
        }
        assert_eq!(p.total_bytes, 1_717_249_536, "the checkpoint's mtp.* tensors, byte for byte");
        // every GGUF tensor of blk.40 is used (the model file has 30), the pieces of a tensor cover it exactly once
        assert_eq!(p.sources.len(), 30);
        for s in &p.sources {
            let used: u64 = p.outputs.iter().flat_map(|o| &o.pieces).filter(|pc| p.sources[pc.source].name == s.name).map(|pc| pc.rows * pc.cols).sum();
            assert_eq!(used, s.rows * s.cols, "{} is read exactly once", s.name);
        }
    }

    #[test]
    fn the_experts_gate_up_alternates_gate_and_up_rows_per_expert() {
        let p = plan(&pinned_like(40), 40).unwrap();
        let gu = p.outputs.iter().find(|o| o.name == EXPERT_OUT).unwrap();
        assert_eq!(gu.pieces.len(), 512);
        let name = |i: usize| p.sources[gu.pieces[i].source].name.clone();
        assert_eq!((name(0).as_str(), name(1).as_str()), ("blk.40.ffn_gate_exps.weight", "blk.40.ffn_up_exps.weight"));
        assert_eq!((gu.pieces[2].row0, gu.pieces[2].rows, gu.pieces[3].row0), (512, 512, 512));
        assert_eq!((gu.pieces[510].row0, gu.pieces[511].row0), (255 * 512, 255 * 512));
        // the column split of eh_proj and the row split of the hyper-connection down and inject tensors
        let by = |n: &str| p.outputs.iter().find(|o| o.name.ends_with(n)).unwrap().pieces[0].clone();
        assert_eq!((by("fc_embedding.weight").col0, by("fc_hidden.weight").col0), (0, 2048));
        assert_eq!((by("attn_hyper_connection.input_mix_weight_down.weight").row0, by("attn_hyper_connection.block_inject_weight.weight").row0), (0, 256));
    }

    #[test]
    fn a_model_file_without_the_layer_or_with_other_shapes_gets_no_plan() {
        let mut t = pinned_like(40);
        t[0].tensors.retain(|e| e.name != "blk.40.attn_q.weight");
        assert!(plan(&t, 40).unwrap_err().contains("blk.40.attn_q.weight"));
        let mut t = pinned_like(40);
        t[0].tensors.iter_mut().find(|e| e.name == "blk.40.attn_k.weight").unwrap().dims = vec![2048, 256];
        assert!(plan(&t, 40).is_err());
        let mut t = pinned_like(40);
        t[0].tensors.iter_mut().find(|e| e.name == "blk.40.attn_k.weight").unwrap().ggml_type = 12;
        assert!(plan(&t, 40).unwrap_err().contains("cannot read"));
        let mut t = pinned_like(40);
        t[0].tensors.iter_mut().find(|e| e.name == "token_embd.weight").unwrap().dims = vec![2048, 151_936];
        assert!(plan(&t, 40).unwrap_err().contains("draft vocabulary"));
        assert!(plan(&pinned_like(40), 39).is_err(), "another layer index finds no tensors");
        assert_eq!((layer_of(41, 1), layer_of(40, 0), layer_of(44, 2)), (Some(40), None, None));
    }

    #[test]
    fn the_identity_changes_with_the_mapping_and_names_the_build() {
        let t = identity_text();
        assert!(t.contains(&format!("step {STEP_VERSION} code {} build v0.7.1", code_digest())) && t.contains(DRAFT_VOCAB_TXT_SHA256) && t.contains("nextn.eh_proj.weight[0+2048,2048+2048]"));
        assert!(for_build("v0.7.1") && !for_build("v0.7.0") && !for_build("v0.6.2"));
    }

    #[test]
    fn the_step_names_the_build_it_was_proven_on_and_the_ones_that_share_its_interface() {
        // one build was run and its pack loaded; the two after it add no option and remove or rename no section
        assert_eq!(MTP_DRAFTER_BUILDS.iter().filter(|v| for_build(v)).copied().collect::<Vec<_>>(), [BUILD]);
        for v in MTP_DRAFTER_BUILDS {
            assert!(mtp_takes_drafter(v), "{v}");
        }
        for v in ["v0.6.2", "v0.7.0", "v0.7.4", "v0.8.0", "v0.10.0", "unknown", ""] {
            assert!(!mtp_takes_drafter(v), "{v} is not a build whose drafter interface was checked");
            assert!(!for_build(v), "{v} is not the proven build");
        }
        // the identity text still names the proven build (the mapping is the one that build was checked with)
        assert!(identity_text().contains("build v0.7.1"));
        // the words a model setting holds
        assert_eq!((MtpChoice::Auto.as_str(), MtpChoice::Off.as_str(), MtpChoice::On.as_str()), ("auto", "off", "on"));
        assert_eq!(MtpChoice::default(), MtpChoice::Auto);
    }

    #[test]
    fn the_converter_check_reads_the_installed_files_not_the_builds_version() {
        let t = tempfile::tempdir().unwrap();
        let pinned = |dir: &Path| {
            std::fs::write(dir.join("convert.py"), "ap.add_argument(\"--mtp-source\", metavar=\"DIR\")\nap.add_argument(\"--draft-vocab\", metavar=\"FILE\")\njob.chunks(\"mtp/dense\", c)\njob.bytes(\"mtp/experts.layout\", x)\n").unwrap();
            std::fs::write(dir.join("model_sections.py"), "MTP_H, MTP_FF, MTP_NE = 2560, 640, 512\n").unwrap();
        };
        pinned(t.path());
        assert!(mtp_converter_can_draft(t.path()).is_ok());
        // a converter without the draft-vocabulary option cannot make the drafter this step was written for
        std::fs::write(t.path().join("convert.py"), "ap.add_argument(\"--mtp-source\", metavar=\"DIR\")\njob.chunks(\"mtp/dense\", c)\njob.bytes(\"mtp/experts.layout\", x)\n").unwrap();
        let e = mtp_converter_can_draft(t.path()).unwrap_err().to_string();
        assert!(e.contains("--draft-vocab") && e.contains("did not convert anything"), "{e}");
        assert!(!e.contains("basalt-converter-071") && e.contains("this build's own release") && e.contains("basalt_mtp") && e.contains("auto"), "{e}");
        // a converter whose sections are not the ones the engine reads is not taken on the version's word either
        pinned(t.path());
        std::fs::write(t.path().join("convert.py"), "ap.add_argument(\"--mtp-source\", metavar=\"DIR\")\nap.add_argument(\"--draft-vocab\", metavar=\"FILE\")\njob.chunks(\"draft/dense\", c)\n").unwrap();
        let e = mtp_converter_can_draft(t.path()).unwrap_err().to_string();
        assert!(e.contains("mtp/dense") && e.contains("mtp/experts"), "{e}");
        // and without the constants the trunk adapter patches, the widths would be the other model's
        pinned(t.path());
        std::fs::write(t.path().join("model_sections.py"), "MTP_H, MTP_FF = 2560, 640\n").unwrap();
        let e = mtp_converter_can_draft(t.path()).unwrap_err().to_string();
        assert!(e.contains("MTP_NE"), "{e}");
        // a folder that is not a converter at all is refused, not read as empty
        let empty = tempfile::tempdir().unwrap();
        assert!(mtp_converter_can_draft(empty.path()).unwrap_err().to_string().contains("convert.py"));
    }

    // ---- writing --------------------------------------------------------------------------------------------------------

    fn hooks_none() -> (impl Fn() -> bool, impl Fn(u64, u64, &str), impl Fn(u64) -> Result<()>) {
        (|| false, |_: u64, _: u64, _: &str| {}, |_: u64| Ok(()))
    }

    #[test]
    fn written_tensors_are_the_dequantized_slices_rounded_to_bf16_with_the_one_taken_from_norms() {
        let f = fixture();
        let dir = tempfile::tempdir().unwrap();
        // a "shard": 2 Q5_K blocks (a 2 x 256 tensor), then F32 [4] = 1.5 2.5 -0.25 1e-3, then BF16 [2 x 2] (a 2-row tensor)
        let mut shard = Vec::new();
        shard.extend(&f.q5k[..2 * Q5K_BYTES]);
        let q_at = 0u64;
        let f_at = shard.len() as u64;
        for v in [1.5f32, 2.5, -0.25, 1e-3] {
            shard.extend(v.to_le_bytes());
        }
        let b_at = shard.len() as u64;
        for v in [0x3f80u16, 0x4000, 0xbf80, 0x4040] {
            shard.extend(v.to_le_bytes());
        }
        let shard_path = dir.path().join("shard.gguf");
        std::fs::write(&shard_path, &shard).unwrap();
        let src = |name: &str, ty, cols, rows, offset| Source { name: name.into(), shard: 0, ggml_type: ty, cols, rows, offset };
        let sources = vec![src("q", GGML_Q5_K, 256, 2, q_at), src("n", GGML_F32, 4, 1, f_at), src("b", GGML_BF16, 2, 2, b_at)];
        let pc = |source, row0, rows, col0, cols| Piece { source, row0, rows, col0, cols };
        let outputs = vec![
            // the last 64 columns of row 1, then the first 64 columns of row 0
            OutTensor { name: "t.q".into(), shape: vec![2, 64], minus_one: false, pieces: vec![pc(0, 1, 1, 192, 64), pc(0, 0, 1, 0, 64)] },
            OutTensor { name: "t.n".into(), shape: vec![4], minus_one: true, pieces: vec![pc(1, 0, 1, 0, 4)] },
            OutTensor { name: "t.b".into(), shape: vec![2, 2], minus_one: false, pieces: vec![pc(2, 1, 1, 0, 2), pc(2, 0, 1, 0, 2)] },
        ];
        let (c, p, w) = hooks_none();
        let hooks = Hooks { cancelled: &c, progress: &p, wrote: &w };
        std::fs::create_dir_all(dir.path().join("tensors")).unwrap();
        let written = write_tensors(&sources, &outputs, &[shard_path], dir.path(), 0, &hooks).unwrap();
        assert_eq!(written.len(), 3);
        let mut vals = Vec::new();
        dequant_into(GGML_Q5_K, &f.q5k[..2 * Q5K_BYTES], &mut vals);
        let bf = |x: f32| f32_to_bf16(x).to_le_bytes();
        let want_q: Vec<u8> = vals[256 + 192..512].iter().chain(&vals[0..64]).flat_map(|&x| bf(x)).collect();
        assert_eq!(std::fs::read(dir.path().join("tensors/t.q.bin")).unwrap(), want_q);
        let want_n: Vec<u8> = [1.5f32 - 1.0, 2.5 - 1.0, -0.25 - 1.0, 1e-3 - 1.0].iter().flat_map(|&x| bf(x)).collect();
        assert_eq!(std::fs::read(dir.path().join("tensors/t.n.bin")).unwrap(), want_n);
        let want_b: Vec<u8> = [0xbf80u16, 0x4040, 0x3f80, 0x4000].iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_eq!(std::fs::read(dir.path().join("tensors/t.b.bin")).unwrap(), want_b, "a BF16 source passes through unchanged");
        assert_eq!(written[2].sha256, plinth_core::hash::sha256_bytes(&want_b));
        assert_eq!((written[0].file.as_str(), written[0].dtype.as_str(), written[0].shape.clone()), ("tensors/t.q.bin", "BF16", vec![2, 64]));
    }

    fn test_python() -> Option<String> {
        let candidates = std::env::var("PLINTH_TEST_PYTHON").ok().into_iter().chain(["python".to_string(), "python3".to_string()]);
        plinth_runtime::dialogs::no_system_error_dialogs();
        candidates.into_iter().find(|c| std::process::Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).starts_with("Python 3")))
    }

    #[test]
    fn the_adapter_gives_the_converters_drafter_constants_this_models_sizes_and_only_when_asked() {
        let Some(python) = test_python() else {
            eprintln!("no Python 3 here: the adapter's drafter sizes are not run");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let steps = t.path().join("steps");
        let conv = t.path().join("conv");
        std::fs::create_dir_all(&steps).unwrap();
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::write(steps.join("sitecustomize.py"), super::super::TRUNK_ADAPTER_PY).unwrap();
        // the pinned converter's constants (Qwen3.8 Flash-Next) and the one function that uses them for the experts' size
        std::fs::write(conv.join("model_sections.py"), "MTP_H, MTP_FF, MTP_NE = 2560, 640, 512\n\ndef expert_bytes():\n    return MTP_NE * 3 * (MTP_H * MTP_FF * 18 // 64)\n").unwrap();
        let script = "import json, model_sections as S\nprint(json.dumps([S.MTP_H, S.MTP_FF, S.MTP_NE, S.expert_bytes()]))\n";
        let run = |shape: Option<&str>| {
            plinth_runtime::dialogs::no_system_error_dialogs();
            let mut c = std::process::Command::new(&python);
            c.args(["-c", script])
                .env("PYTHONPATH", format!("{}{}{}", steps.display(), if cfg!(windows) { ";" } else { ":" }, conv.display()))
                .env("PLINTH_BASALT_CONVERTER", &conv)
                .env_remove("PLINTH_MTP_SHAPE");
            if let Some(s) = shape {
                c.env("PLINTH_MTP_SHAPE", s);
            }
            c.output().unwrap()
        };
        let plain = run(None);
        assert!(plain.status.success(), "{}", String::from_utf8_lossy(&plain.stderr));
        assert_eq!(String::from_utf8_lossy(&plain.stdout).trim(), "[2560, 640, 512, 707788800]", "without the variable the converter is as it is");
        let on = run(Some(SHAPE_ENV));
        assert!(on.status.success(), "{}", String::from_utf8_lossy(&on.stderr));
        // 256 experts of 884,736 bytes: the size of mtp/experts in the published Qwen4-35B-A3B pack
        assert_eq!(String::from_utf8_lossy(&on.stdout).trim(), "[2048, 512, 256, 226492416]");
        assert!(String::from_utf8_lossy(&on.stderr).contains("the drafter is 2048 wide"), "{}", String::from_utf8_lossy(&on.stderr));
        // a value the adapter cannot read stops the interpreter with its own exit code instead of converting with the wrong sizes
        assert_eq!(run(Some("2048,512")).status.code(), Some(97));
    }

    #[test]
    fn a_wrong_vocabulary_file_stops_the_run_before_anything_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let vocab = dir.path().join("v.txt");
        std::fs::write(&vocab, "x").unwrap();
        let (c, p, w) = hooks_none();
        let hooks = Hooks { cancelled: &c, progress: &p, wrote: &w };
        // the wrong file for the vocabulary stops the run before anything is written
        let err = run(&Plan::default(), &[], dir.path(), &vocab, &hooks).unwrap_err();
        assert!(format!("{err}").contains("is not the draft vocabulary"), "{err}");
        assert!(!dir.path().join(DIR_NAME).exists());
        assert_eq!(remove_side_files(dir.path()).unwrap(), 0);
        // The fingerprinted production source keeps its baseline bytes and message; the outer adapter rewrites the
        // guidance for builds where the pinned v0.7.1 component does not apply.
        let missing = dir.path().join("no-such-vocab.txt");
        let err = draft_vocab(&missing).unwrap_err().to_string();
        assert!(err.contains("converter folder has no draft vocabulary") && err.contains("Install the converter component again: plinth engine install --engine basalt --only basalt-converter-071."), "{err}");
    }
}
