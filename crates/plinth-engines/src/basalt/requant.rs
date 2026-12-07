//! Plinth's requantize step for Basalt v0.7.x packs of the SC117 Qwen4-35B-A3B GGUF.
//!
//! Basalt v0.7.0 and v0.7.1 refuse a layer whose gate/up or down experts are Q6_K unless the pair is one of the engine's fast
//! kernel pairs (`qfn_run.cpp`, the check that ends in "Q6_K experts have fast kernels only for the covered pairs and
//! shapes"). The SC117 file has Q6_K down experts in layers 16 to 39 next to Q4_K or Q5_K gate/up, a pair the engine does not
//! have. The engine does have Q4_K/Q8_0 and Q5_K/Q8_0 (`DM_PAIRS` in `dec_moe.cuh`), and a layer with no Q6_K in it is not
//! subject to the check at all. So this step re-encodes only those down tensors, Q6_K -> Q8_0, exactly the way ggml does it:
//! dequantize with `dequantize_row_q6_K`, then quantize every 32 values with `quantize_row_q8_0_ref` (scale = amax / 127,
//! round half away from zero, scale stored as f16). Nothing else in the file is touched.
//!
//! The result goes to a side file next to the pack being made (`requant-<key>.bin`) with an index (`requant.json`) that the
//! trunk adapter reads: it shows these tensors to the pinned converter as Q8_0 at the side file's offsets. No copy of the GGUF
//! is made, and the side file is deleted when the pack has passed its checks.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::gguf::{TensorEntry, TensorTable};

/// The version of this step's code. It is part of the pack identity: another version is another pack.
pub const STEP_VERSION: u32 = 1;

/// A digest of this step's own code (this file without its tests). It is part of the pack identity next to [`STEP_VERSION`], so a
/// change to the implementation makes the packs it made not fresh without anyone having to remember to raise the version.
pub fn code_digest() -> &'static str {
    static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIGEST.get_or_init(|| super::source_digest(include_str!("requant.rs")))
}

pub const GGML_Q8_0: u32 = 8;
pub const GGML_Q6_K: u32 = 14;
const Q6K_ELEMS: usize = 256;
const Q6K_BYTES: usize = 210;
const Q8_ELEMS: usize = 32;
const Q8_BYTES: usize = 34;
/// Q8_0 blocks one Q6_K block turns into.
const Q8_PER_Q6K: usize = Q6K_ELEMS / Q8_ELEMS;

// ---- what the engine has kernels for --------------------------------------------------------------------------------

/// What a Basalt version's expert check accepts, read once from its source.
#[derive(Debug, Clone, Copy)]
pub struct PairTable {
    /// The Basalt versions it was read for.
    pub versions: &'static str,
    /// Where it was read: file and lines of the pinned source tags.
    pub source: &'static str,
    /// A layer with a Q6_K gate/up or down tensor must be one of these (gate/up type, down type) pairs (`DM_PAIRS`).
    pub pairs: &'static [(u32, u32)],
}

/// `DM_PAIRS` of v0.7.0 and v0.7.1 (identical in both), ggml type ids: 16..=29 and 42 are the IQ/Q2_0 types, 40 NVFP4,
/// 12 Q4_K, 13 Q5_K, 14 Q6_K, 8 Q8_0, 6 Q5_0, 7 Q5_1, 20 IQ4_NL.
pub const TABLE_V07: PairTable = PairTable {
    versions: "v0.7.0, v0.7.1",
    source: "src/models/qwen4exp/kernels/dec_moe.cuh:1067-1073 (DM_PAIRS), checked at src/models/qwen4exp/load/qfn_run.cpp:323-331 (v0.7.0) and :327-336 (v0.7.1)",
    pairs: &[
        (16, 20), (17, 20), (18, 20), (21, 20), (22, 20), (23, 20), (29, 20), (42, 20),
        (16, 42), (17, 42), (18, 42), (21, 42), (22, 42), (23, 42), (29, 42), (42, 42),
        (16, 6), (17, 6), (18, 6), (21, 6), (22, 6), (23, 6), (29, 6), (42, 6),
        (22, 7), (18, 7), (21, 7),
        (40, 40), (12, 7), (12, 8), (13, 8), (14, 8), (8, 8), (21, 8), (23, 8),
    ],
};

impl PairTable {
    /// The table as text, hashed into the pack identity together with [`STEP_VERSION`] and [`code_digest`].
    pub fn identity_text(&self) -> String {
        self.identity_text_with(code_digest())
    }

    /// [`identity_text`](Self::identity_text) for a given digest of the step's code (tests change it to show that a changed
    /// implementation changes the identity).
    pub fn identity_text_with(&self, code: &str) -> String {
        let pairs: Vec<String> = self.pairs.iter().map(|(g, d)| format!("{g}/{d}")).collect();
        format!("plinth-requant {STEP_VERSION} code {code}\nq6_k -> q8_0 for the down tensor of a layer whose pair is not covered\n{}\n{}\n{}", self.versions, self.source, pairs.join(" "))
    }

    fn covered(&self, gate_up: u32, down: u32) -> bool {
        self.pairs.contains(&(gate_up, down))
    }

    /// What the expert check of this table does with one layer: nothing to do, a down tensor to re-encode, or no fix.
    pub fn decide(&self, gate: u32, up: u32, down: u32) -> LayerFix {
        let has_q6k = gate == GGML_Q6_K || up == GGML_Q6_K || down == GGML_Q6_K;
        if !has_q6k || (gate == up && self.covered(gate, down)) {
            return LayerFix::None;
        }
        // the check is for Q6_K only: a layer with no Q6_K left is not looked at again. Only the down tensor is re-encoded, and
        // only to a type the engine has a fast pair for.
        if down == GGML_Q6_K && gate != GGML_Q6_K && up != GGML_Q6_K && gate == up && self.covered(gate, GGML_Q8_0) {
            return LayerFix::DownToQ8_0;
        }
        LayerFix::Unfixable
    }
}

/// The table for a Basalt version (`vX.Y.Z`), or `None` for a build that has no such check.
pub fn table_for(version: &str) -> Option<&'static PairTable> {
    crate::basalt::needs_whole_groups(version).then_some(&TABLE_V07)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerFix {
    None,
    DownToQ8_0,
    Unfixable,
}

// ---- ggml's codecs ------------------------------------------------------------------------------------------------

/// IEEE half to single, as ggml's `GGML_FP16_TO_FP32`.
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h >> 15) & 1) as u32;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if man == 0 {
            sign << 31
        } else {
            // subnormal: normalise
            let mut e = 113u32;
            let mut m = man;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            (sign << 31) | (e << 23) | ((m & 0x3ff) << 13)
        }
    } else if exp == 0x1f {
        (sign << 31) | (0xff << 23) | (man << 13)
    } else {
        (sign << 31) | ((exp + 112) << 23) | (man << 13)
    };
    f32::from_bits(bits)
}

/// Single to half, round to nearest even, as the F16C instruction ggml uses.
pub fn f32_to_f16(f: f32) -> u16 {
    let bits = f.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let man = bits & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 | (man >> 13) as u16 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = m >> shift;
        let rem = m & ((1 << shift) - 1);
        let halfway = 1 << (shift - 1);
        let r = if rem > halfway || (rem == halfway && half & 1 == 1) { half + 1 } else { half };
        return sign | r as u16;
    }
    let half = ((e as u32) << 10) | (man >> 13);
    let rem = man & 0x1fff;
    let r = if rem > 0x1000 || (rem == 0x1000 && half & 1 == 1) { half + 1 } else { half };
    sign | r as u16
}

/// ggml's `dequantize_row_q6_K` for one block of 210 bytes.
pub fn dequant_q6k_block(b: &[u8], y: &mut [f32]) {
    assert_eq!((b.len(), y.len()), (Q6K_BYTES, Q6K_ELEMS));
    let (ql_all, rest) = b.split_at(128);
    let (qh_all, rest) = rest.split_at(64);
    let (sc_all, dh) = rest.split_at(16);
    let d = f16_to_f32(u16::from_le_bytes([dh[0], dh[1]]));
    for half in 0..2 {
        let ql = &ql_all[half * 64..];
        let qh = &qh_all[half * 32..];
        let sc = &sc_all[half * 8..];
        let out = &mut y[half * 128..half * 128 + 128];
        for l in 0..32 {
            let is = l / 16;
            let q1 = ((ql[l] & 0xF) | ((qh[l] & 3) << 4)) as i32 - 32;
            let q2 = ((ql[l + 32] & 0xF) | (((qh[l] >> 2) & 3) << 4)) as i32 - 32;
            let q3 = ((ql[l] >> 4) | (((qh[l] >> 4) & 3) << 4)) as i32 - 32;
            let q4 = ((ql[l + 32] >> 4) | (((qh[l] >> 6) & 3) << 4)) as i32 - 32;
            out[l] = d * (sc[is] as i8 as f32) * q1 as f32;
            out[l + 32] = d * (sc[is + 2] as i8 as f32) * q2 as f32;
            out[l + 64] = d * (sc[is + 4] as i8 as f32) * q3 as f32;
            out[l + 96] = d * (sc[is + 6] as i8 as f32) * q4 as f32;
        }
    }
}

/// ggml's `quantize_row_q8_0_ref` for one block of 32 values: 34 bytes (f16 scale, 32 signed bytes).
pub fn quant_q8_0_block(x: &[f32], out: &mut [u8]) {
    assert_eq!((x.len(), out.len()), (Q8_ELEMS, Q8_BYTES));
    let mut amax = 0f32;
    for v in x {
        amax = amax.max(v.abs());
    }
    let d = amax / 127.0;
    let id = if d != 0.0 { 1.0 / d } else { 0.0 };
    out[..2].copy_from_slice(&f32_to_f16(d).to_le_bytes());
    for (j, v) in x.iter().enumerate() {
        out[2 + j] = (v * id).round() as i8 as u8;
    }
}

/// What re-encoding did to the values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Quality {
    pub blocks: u64,
    /// The largest error of any value, in steps of its Q8_0 block (the scale d): at most about 0.5 plus the f16 rounding of d.
    pub max_error_steps: f64,
    /// The largest ratio of an error to the bound `0.5 d + 127 |d - f16(d)|` that rounding to the nearest level allows.
    pub max_error_vs_bound: f64,
    pub sum_sq_error: f64,
    pub sum_sq_value: f64,
}

impl Quality {
    pub fn merge(&mut self, o: &Quality) {
        self.blocks += o.blocks;
        self.max_error_steps = self.max_error_steps.max(o.max_error_steps);
        self.max_error_vs_bound = self.max_error_vs_bound.max(o.max_error_vs_bound);
        self.sum_sq_error += o.sum_sq_error;
        self.sum_sq_value += o.sum_sq_value;
    }

    /// Root mean square error relative to the root mean square of the values.
    pub fn relative_rms(&self) -> f64 {
        if self.sum_sq_value > 0.0 {
            (self.sum_sq_error / self.sum_sq_value).sqrt()
        } else {
            0.0
        }
    }

    /// The per-value bound held everywhere (a hair of slack for float arithmetic).
    pub fn within_half_step(&self) -> bool {
        self.max_error_vs_bound <= 1.0 + 1e-4
    }
}

/// Re-encodes whole Q6_K blocks (`src`, a multiple of 210 bytes) as Q8_0 into `dst` (34 bytes per 32 values) and measures the error.
pub fn requant_q6k_to_q8_0(src: &[u8], dst: &mut [u8]) -> Quality {
    assert_eq!(src.len() % Q6K_BYTES, 0);
    assert_eq!(dst.len(), src.len() / Q6K_BYTES * Q8_PER_Q6K * Q8_BYTES);
    let mut q = Quality::default();
    let mut y = [0f32; Q6K_ELEMS];
    for (b, out) in src.chunks_exact(Q6K_BYTES).zip(dst.chunks_exact_mut(Q8_PER_Q6K * Q8_BYTES)) {
        dequant_q6k_block(b, &mut y);
        for (g, o) in y.chunks_exact(Q8_ELEMS).zip(out.chunks_exact_mut(Q8_BYTES)) {
            quant_q8_0_block(g, o);
            // what the engine will read back
            let d = f16_to_f32(u16::from_le_bytes([o[0], o[1]]));
            let exact_d = g.iter().fold(0f32, |m, v| m.max(v.abs())) / 127.0;
            let bound = 0.5 * exact_d as f64 + 127.0 * (d as f64 - exact_d as f64).abs();
            q.blocks += 1;
            for (v, s) in g.iter().zip(&o[2..]) {
                let back = (*s as i8 as f32) * d;
                let err = (back as f64 - *v as f64).abs();
                q.sum_sq_error += err * err;
                q.sum_sq_value += (*v as f64) * (*v as f64);
                if exact_d > 0.0 {
                    q.max_error_steps = q.max_error_steps.max(err / exact_d as f64);
                    if bound > 0.0 {
                        q.max_error_vs_bound = q.max_error_vs_bound.max(err / bound);
                    }
                } else if err > 0.0 {
                    q.max_error_vs_bound = f64::INFINITY;
                }
            }
        }
    }
    q
}

// ---- the plan ------------------------------------------------------------------------------------------------------

/// One tensor to re-encode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TensorJob {
    pub name: String,
    pub layer: u64,
    /// Index of the GGUF shard that holds it.
    pub shard: usize,
    pub dims: Vec<u64>,
    /// Absolute offset of its bytes in the shard.
    pub src_offset: u64,
    pub src_bytes: u64,
    /// Offset of its Q8_0 bytes in the side file.
    pub dst_offset: u64,
    pub dst_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub tensors: Vec<TensorJob>,
    /// Size of the side file.
    pub side_bytes: u64,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.tensors.is_empty()
    }
}

fn role_of(name: &str) -> Option<(u64, &'static str)> {
    let rest = name.strip_prefix("blk.")?;
    let (layer, tail) = rest.split_once('.')?;
    let role = match tail {
        "ffn_gate_exps.weight" => "gate",
        "ffn_up_exps.weight" => "up",
        "ffn_down_exps.weight" => "down",
        _ => return None,
    };
    Some((layer.parse().ok()?, role))
}

/// The layers' expert tensors (gate, up, down), over every shard.
fn layer_experts(tables: &[TensorTable]) -> std::collections::BTreeMap<u64, [Option<(usize, &TensorEntry, u64)>; 3]> {
    let mut m: std::collections::BTreeMap<u64, [Option<(usize, &TensorEntry, u64)>; 3]> = Default::default();
    for (i, t) in tables.iter().enumerate() {
        for e in &t.tensors {
            if let Some((layer, role)) = role_of(&e.name) {
                let slot = match role {
                    "gate" => 0,
                    "up" => 1,
                    _ => 2,
                };
                m.entry(layer).or_default()[slot] = Some((i, e, t.data_start));
            }
        }
    }
    m
}

/// Per layer (gate, up, down) ggml types of the model, the expert layers only.
pub fn expert_types(tables: &[TensorTable]) -> Vec<(u64, u32, u32, u32)> {
    layer_experts(tables)
        .into_iter()
        .filter_map(|(l, [g, u, d])| Some((l, g?.1.ggml_type, u?.1.ggml_type, d?.1.ggml_type)))
        .collect()
}

/// Which tensors of this model the Basalt `version` needs re-encoded. `Ok(empty)` when the build has no such check or the file
/// has nothing it refuses; an error when a layer has a pair the engine refuses and this step cannot fix.
pub fn plan(version: &str, tables: &[TensorTable]) -> std::result::Result<Plan, String> {
    let Some(table) = table_for(version) else { return Ok(Plan::default()) };
    let mut p = Plan::default();
    for (layer, [g, u, d]) in layer_experts(tables) {
        let (Some((_, g, _)), Some((_, u, _)), Some((si, d, data_start))) = (g, u, d) else { continue };
        match table.decide(g.ggml_type, u.ggml_type, d.ggml_type) {
            LayerFix::None => {}
            LayerFix::Unfixable => {
                return Err(format!(
                    "layer {layer}: experts are ggml types {}/{}/{} (gate/up/down), which Basalt {version} has no kernel pair for, and re-encoding the down tensor does not fix it",
                    g.ggml_type, u.ggml_type, d.ggml_type
                ))
            }
            LayerFix::DownToQ8_0 => {
                let elems = d.elements();
                if elems % Q6K_ELEMS as u64 != 0 || !d.dims.first().is_some_and(|n| n % Q6K_ELEMS as u64 == 0) {
                    return Err(format!("{}: its rows are not whole Q6_K blocks", d.name));
                }
                let src_bytes = elems / Q6K_ELEMS as u64 * Q6K_BYTES as u64;
                let dst_bytes = elems / Q8_ELEMS as u64 * Q8_BYTES as u64;
                p.tensors.push(TensorJob { name: d.name.clone(), layer, shard: si, dims: d.dims.clone(), src_offset: data_start + d.offset, src_bytes, dst_offset: p.side_bytes, dst_bytes });
                p.side_bytes += dst_bytes;
            }
        }
    }
    Ok(p)
}

// ---- the run -------------------------------------------------------------------------------------------------------

/// The side file's index, read by the trunk adapter (`PLINTH_REQUANT_MAP`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Index {
    pub step_version: u32,
    pub key: String,
    /// File name of the side file, in the folder of the index.
    pub file: String,
    pub file_bytes: u64,
    pub tensors: std::collections::BTreeMap<String, IndexEntry>,
    pub quality: Quality,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexEntry {
    pub type_id: u32,
    pub type_name: String,
    pub offset: u64,
    pub bytes: u64,
    pub source_type: String,
    pub source_shard: usize,
    pub source_offset: u64,
}

/// Name of the index file in the work folder.
pub const INDEX_NAME: &str = "requant.json";

/// The key of a side file: the pinned source hashes and this step's code and table.
pub fn side_key(source_sha256: &[&str], table: &PairTable) -> String {
    let mut text = table.identity_text();
    for s in source_sha256 {
        text.push('\n');
        text.push_str(s);
    }
    plinth_core::hash::sha256_bytes(text.as_bytes())[..16].to_string()
}

pub fn side_name(key: &str) -> String {
    format!("requant-{key}.bin")
}

/// The hooks the step reports through.
pub struct Hooks<'a> {
    pub cancelled: &'a dyn Fn() -> bool,
    /// (bytes of the side file written so far, total, what is being done)
    pub progress: &'a dyn Fn(u64, u64, &str),
    /// Called with the bytes just written (the disk budget).
    pub wrote: &'a dyn Fn(u64) -> Result<()>,
}

/// Source blocks read and re-encoded at a time (about 14 MB read, 18 MB written).
const CHUNK_BLOCKS: usize = 65_536;

fn threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4)
}

/// Re-encodes the planned tensors into `<dir>/requant-<key>.bin` and writes `<dir>/requant.json`. Reads the shards with plain
/// reads (no mapping) and holds at most one chunk in memory, so the working set stays small. The index is written last: a folder
/// without it is an unfinished side file.
pub fn run(plan: &Plan, shards: &[PathBuf], dir: &Path, key: &str, hooks: &Hooks) -> Result<Index> {
    let side_path = dir.join(side_name(key));
    let _ = std::fs::remove_file(dir.join(INDEX_NAME));
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&side_path).at(&side_path)?);
    let mut quality = Quality::default();
    let mut entries = std::collections::BTreeMap::new();
    let mut done = 0u64;
    let n_threads = threads();
    for t in &plan.tensors {
        let shard = shards.get(t.shard).ok_or_else(|| Error::Unsupported(format!("{}: no shard {}", t.name, t.shard)))?;
        let mut f = std::fs::File::open(shard).at(shard)?;
        f.seek(SeekFrom::Start(t.src_offset)).at(shard)?;
        let mut left = t.src_bytes;
        let mut src = vec![0u8; CHUNK_BLOCKS * Q6K_BYTES];
        let mut dst = vec![0u8; CHUNK_BLOCKS * Q8_PER_Q6K * Q8_BYTES];
        while left > 0 {
            if (hooks.cancelled)() {
                drop(out);
                let _ = std::fs::remove_file(&side_path);
                return Err(Error::Cancelled);
            }
            let n = (left as usize).min(src.len());
            f.read_exact(&mut src[..n]).at(shard)?;
            let blocks = n / Q6K_BYTES;
            let dn = blocks * Q8_PER_Q6K * Q8_BYTES;
            let per = blocks.div_ceil(n_threads).max(1);
            let mut parts = Vec::new();
            std::thread::scope(|s| {
                let mut handles = Vec::new();
                for (sc, dc) in src[..n].chunks(per * Q6K_BYTES).zip(dst[..dn].chunks_mut(per * Q8_PER_Q6K * Q8_BYTES)) {
                    handles.push(s.spawn(move || requant_q6k_to_q8_0(sc, dc)));
                }
                for h in handles {
                    parts.push(h.join().expect("requant thread"));
                }
            });
            for p in &parts {
                quality.merge(p);
            }
            out.write_all(&dst[..dn]).at(&side_path)?;
            (hooks.wrote)(dn as u64).map_err(|e| {
                let _ = std::fs::remove_file(&side_path);
                e
            })?;
            left -= n as u64;
            done += dn as u64;
            (hooks.progress)(done, plan.side_bytes, &t.name);
        }
        entries.insert(
            t.name.clone(),
            IndexEntry { type_id: GGML_Q8_0, type_name: "Q8_0".into(), offset: t.dst_offset, bytes: t.dst_bytes, source_type: "Q6_K".into(), source_shard: t.shard, source_offset: t.src_offset },
        );
    }
    out.flush().at(&side_path)?;
    drop(out);
    if !quality.within_half_step() {
        let _ = std::fs::remove_file(&side_path);
        return Err(Error::Unsupported(format!(
            "the re-encoded values are further from the source than half a Q8_0 step allows (worst {:.4} of the bound); the side file was deleted",
            quality.max_error_vs_bound
        )));
    }
    let index = Index { step_version: STEP_VERSION, key: key.to_string(), file: side_name(key), file_bytes: plan.side_bytes, tensors: entries, quality };
    let p = dir.join(INDEX_NAME);
    std::fs::write(&p, serde_json::to_vec_pretty(&index).map_err(|e| Error::Unsupported(e.to_string()))?).at(&p)?;
    Ok(index)
}

/// Deletes the side file and its index (after the pack has passed its checks).
pub fn remove_side_files(dir: &Path) -> Result<u64> {
    let mut freed = 0;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n == INDEX_NAME || (n.starts_with("requant-") && n.ends_with(".bin")) {
                freed += e.metadata().map(|m| m.len()).unwrap_or(0);
                std::fs::remove_file(e.path()).at(e.path())?;
            }
        }
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::testutil::Builder;

    struct Fixture {
        q6k: Vec<u8>,
        f32s: Vec<u8>,
        q8: Vec<u8>,
    }

    fn fixture() -> Fixture {
        let text = include_str!("requant_fixture.txt");
        let get = |k: &str| {
            let l = text.lines().find(|l| l.starts_with(&format!("{k} "))).unwrap();
            hex::decode(l[k.len() + 1..].trim()).unwrap()
        };
        Fixture { q6k: get("q6k"), f32s: get("f32"), q8: get("q8") }
    }

    #[test]
    fn q6_k_dequantizes_to_the_bits_ggml_gives() {
        let f = fixture();
        let n = f.q6k.len() / Q6K_BYTES;
        assert_eq!(n, 6);
        let mut got = Vec::new();
        for b in f.q6k.chunks_exact(Q6K_BYTES) {
            let mut y = [0f32; Q6K_ELEMS];
            dequant_q6k_block(b, &mut y);
            for v in y {
                got.extend(v.to_le_bytes());
            }
        }
        assert_eq!(got, f.f32s, "the floats differ from ggml's dequantize_row_q6_K");
        // the block that is all zero (d = 0) gives zeros
        assert!(f.f32s[4 * 1024..5 * 1024].chunks_exact(4).all(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0.0));
    }

    #[test]
    fn q8_0_quantizes_to_the_bytes_ggml_gives() {
        let f = fixture();
        let mut got = Vec::new();
        for g in f.f32s.chunks_exact(Q8_ELEMS * 4) {
            let x: Vec<f32> = g.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
            let mut o = [0u8; Q8_BYTES];
            quant_q8_0_block(&x, &mut o);
            got.extend(o);
        }
        assert_eq!(got, f.q8, "the Q8_0 bytes differ from ggml's quantize_row_q8_0_ref");
        // and the whole chain Q6_K -> Q8_0 gives the same bytes
        let mut dst = vec![0u8; f.q8.len()];
        let q = requant_q6k_to_q8_0(&f.q6k, &mut dst);
        assert_eq!(dst, f.q8);
        assert_eq!(q.blocks as usize, f.q8.len() / Q8_BYTES);
    }

    #[test]
    fn rounding_is_half_away_from_zero_like_roundf() {
        // amax 127 gives d = 1 exactly, so 2.5 and -2.5 sit on a tie
        let mut x = [0f32; 32];
        x[0] = 127.0;
        x[1] = 2.5;
        x[2] = -2.5;
        x[3] = 0.5;
        x[4] = -0.5;
        x[5] = 3.49;
        let mut o = [0u8; Q8_BYTES];
        quant_q8_0_block(&x, &mut o);
        assert_eq!(&o[..2], &0x3c00u16.to_le_bytes());
        let q: Vec<i8> = o[2..8].iter().map(|b| *b as i8).collect();
        assert_eq!(q, vec![127, 3, -3, 1, -1, 3]);
    }

    #[test]
    fn half_floats_round_to_nearest_even_and_cover_the_edges() {
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(-2.0), 0xc000);
        assert_eq!(f32_to_f16(65504.0), 0x7bff);
        assert_eq!(f32_to_f16(65520.0), 0x7c00, "past the largest half is infinity");
        assert_eq!(f32_to_f16(1.0 + 1.0 / 2048.0), 0x3c00, "a tie goes to the even mantissa");
        assert_eq!(f32_to_f16(1.0 + 3.0 / 2048.0), 0x3c02);
        assert_eq!(f32_to_f16(5.960_464_5e-8), 0x0001, "the smallest subnormal");
        assert_eq!(f32_to_f16(1.0e-9), 0);
        assert_eq!(f32_to_f16(0.0), 0);
        assert_eq!(f32_to_f16(-0.0), 0x8000);
        for h in [0x0000u16, 0x0001, 0x03ff, 0x0400, 0x3c00, 0x7bff, 0x8001, 0xc000, 0xfbff] {
            assert_eq!(f32_to_f16(f16_to_f32(h)), h, "{h:#06x}");
        }
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert!(f16_to_f32(0x7c00).is_infinite());
    }

    #[test]
    fn the_error_after_q6_k_to_q8_0_is_within_half_a_q8_0_step_on_real_and_random_blocks() {
        let f = fixture();
        let mut dst = vec![0u8; f.q6k.len() / Q6K_BYTES * Q8_PER_Q6K * Q8_BYTES];
        let q = requant_q6k_to_q8_0(&f.q6k, &mut dst);
        assert!(q.within_half_step(), "{q:?}");
        // in steps of the block's own scale: half a step plus the f16 rounding of the scale (at most 127 / 2048 of a step)
        assert!(q.max_error_steps <= 0.5 + 127.0 / 2048.0 + 1e-6, "{}", q.max_error_steps);
        assert!(q.relative_rms() < 0.01, "{}", q.relative_rms());
        // random blocks with random scales
        let mut s = 0x1234_5678_9abc_def0u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut src = vec![0u8; 200 * Q6K_BYTES];
        for b in src.chunks_exact_mut(Q6K_BYTES) {
            for x in b[..208].iter_mut() {
                *x = next() as u8;
            }
            let d = f32_to_f16(((next() % 1000) as f32 + 1.0) * 1e-4);
            b[208..].copy_from_slice(&d.to_le_bytes());
        }
        let mut dst = vec![0u8; 200 * Q8_PER_Q6K * Q8_BYTES];
        let q = requant_q6k_to_q8_0(&src, &mut dst);
        assert!(q.within_half_step() && q.max_error_steps <= 0.5 + 127.0 / 2048.0 + 1e-6, "{q:?}");
        assert_eq!(q.blocks, 200 * 8);
    }

    #[test]
    fn the_pair_table_decides_per_layer_and_only_for_builds_that_have_the_check() {
        let t = table_for("v0.7.1").unwrap();
        assert!(std::ptr::eq(t, table_for("v0.7.0").unwrap()));
        assert!(table_for("v0.6.2").is_none(), "v0.6.2 has no such check");
        // the SC117 file: Q4_K/Q4_K/Q5_K, Q4_K/Q4_K/Q6_K, Q5_K/Q5_K/Q6_K, and the next-token layer Q5_K/Q5_K/Q5_K
        assert_eq!(t.decide(12, 12, 13), LayerFix::None);
        assert_eq!(t.decide(12, 12, 14), LayerFix::DownToQ8_0);
        assert_eq!(t.decide(13, 13, 14), LayerFix::DownToQ8_0);
        assert_eq!(t.decide(13, 13, 13), LayerFix::None);
        // a pair the engine covers is left alone
        assert_eq!(t.decide(14, 14, 8), LayerFix::None);
        // Q6_K gate/up, or a gate and up that differ, or a down that is not Q8_0-friendly cannot be fixed by the down tensor
        assert_eq!(t.decide(14, 14, 14), LayerFix::Unfixable);
        assert_eq!(t.decide(14, 14, 13), LayerFix::Unfixable);
        assert_eq!(t.decide(12, 13, 14), LayerFix::Unfixable);
        // a gate/up type that has no Q8_0 pair (IQ1_S is 19) is not made Q8_0 down
        assert_eq!(t.decide(19, 19, 14), LayerFix::Unfixable);
        assert!(t.identity_text().contains("12/8") && t.identity_text().contains("dec_moe.cuh:1067"));
        assert_ne!(side_key(&["a", "b"], t), side_key(&["a", "c"], t));
        assert_eq!(side_key(&["a", "b"], t).len(), 16);
    }

    /// A shard with expert tensors of the given (gate, up, down) types per layer; the data is `Q6_K` random bytes where it matters.
    fn fake_shard(dir: &Path, name: &str, layers: &[(u32, u32, u32)]) -> PathBuf {
        let mut b = Builder::new().str("general.architecture", "qwen4exp");
        // [256, 2, 2]: 4 Q6_K blocks, or the matching bytes of another type (only the down tensors are ever read)
        let mut off = 0u64;
        for (l, (g, u, d)) in layers.iter().enumerate() {
            for (role, ty) in [("gate", g), ("up", u), ("down", d)] {
                b = b.tensor_typed(&format!("blk.{l}.ffn_{role}_exps.weight"), &[256, 2, 2], *ty, off);
                off += 4 * Q6K_BYTES as u64;
            }
        }
        let mut bytes = b.data(off as usize).build();
        // fill the data area with a pattern so each tensor has its own bytes
        let start = bytes.len() - off as usize;
        for (i, x) in bytes[start..].iter_mut().enumerate() {
            *x = (i as u32).wrapping_mul(2654435761).to_le_bytes()[2];
        }
        // every Q6_K block's scale is a sane half (0.01) so nothing is infinite
        for blk in bytes[start..].chunks_exact_mut(Q6K_BYTES) {
            blk[208..].copy_from_slice(&f32_to_f16(0.01).to_le_bytes());
        }
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn the_plan_picks_exactly_the_down_tensors_of_the_layers_that_need_it() {
        let t = tempfile::tempdir().unwrap();
        let p = fake_shard(t.path(), "a.gguf", &[(12, 12, 13), (12, 12, 14), (13, 13, 14)]);
        let tables = vec![crate::gguf::read_tensor_table(&p).unwrap()];
        assert_eq!(expert_types(&tables), vec![(0, 12, 12, 13), (1, 12, 12, 14), (2, 13, 13, 14)]);
        let plan = plan("v0.7.1", &tables).unwrap();
        assert_eq!(plan.tensors.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["blk.1.ffn_down_exps.weight", "blk.2.ffn_down_exps.weight"]);
        // 4 Q6_K blocks (840 bytes) become 32 Q8_0 blocks (1088 bytes)
        assert_eq!((plan.tensors[0].src_bytes, plan.tensors[0].dst_bytes, plan.tensors[1].dst_offset, plan.side_bytes), (840, 1088, 1088, 2176));
        assert_eq!(plan.tensors[0].src_offset, tables[0].data_start + 5 * 840);
        // nothing for a build with no such check, nothing for a file that has no Q6_K
        assert!(super::plan("v0.6.2", &tables).unwrap().is_empty());
        let q = fake_shard(t.path(), "b.gguf", &[(12, 12, 13)]);
        assert!(super::plan("v0.7.1", &[crate::gguf::read_tensor_table(&q).unwrap()]).unwrap().is_empty());
        // a layer the step cannot fix is an error that names the layer
        let u = fake_shard(t.path(), "c.gguf", &[(12, 12, 13), (14, 14, 14)]);
        let e = super::plan("v0.7.1", &[crate::gguf::read_tensor_table(&u).unwrap()]).unwrap_err();
        assert!(e.contains("layer 1") && e.contains("14/14/14"), "{e}");
    }

    #[test]
    fn the_run_writes_the_side_file_and_an_index_and_a_cancel_removes_the_file() {
        let t = tempfile::tempdir().unwrap();
        let p = fake_shard(t.path(), "a.gguf", &[(12, 12, 14), (13, 13, 14)]);
        let tables = vec![crate::gguf::read_tensor_table(&p).unwrap()];
        let pl = plan("v0.7.0", &tables).unwrap();
        let wrote = std::cell::Cell::new(0u64);
        let hooks = Hooks { cancelled: &|| false, progress: &|_, _, _| {}, wrote: &|n| { wrote.set(wrote.get() + n); Ok(()) } };
        let key = "0123456789abcdef";
        let idx = run(&pl, &[p.clone()], t.path(), key, &hooks).unwrap();
        assert_eq!(idx.file, "requant-0123456789abcdef.bin");
        assert_eq!(wrote.get(), pl.side_bytes);
        let side = std::fs::read(t.path().join(&idx.file)).unwrap();
        assert_eq!(side.len() as u64, pl.side_bytes);
        // each tensor's bytes are exactly what the codec gives for its source bytes
        let data = std::fs::read(&p).unwrap();
        for job in &pl.tensors {
            let src = &data[job.src_offset as usize..(job.src_offset + job.src_bytes) as usize];
            let mut want = vec![0u8; job.dst_bytes as usize];
            requant_q6k_to_q8_0(src, &mut want);
            let e = &idx.tensors[&job.name];
            assert_eq!((e.type_id, e.type_name.as_str(), e.offset, e.bytes), (8, "Q8_0", job.dst_offset, job.dst_bytes));
            assert_eq!(&side[e.offset as usize..(e.offset + e.bytes) as usize], &want[..]);
        }
        // the index on disk reads back
        let back: Index = serde_json::from_slice(&std::fs::read(t.path().join(INDEX_NAME)).unwrap()).unwrap();
        assert_eq!((back.key.as_str(), back.tensors.len(), back.step_version), (key, 2, STEP_VERSION));
        assert!(back.quality.within_half_step());
        // removing the side files frees both
        let idx_len = std::fs::metadata(t.path().join(INDEX_NAME)).unwrap().len();
        assert_eq!(remove_side_files(t.path()).unwrap(), side.len() as u64 + idx_len);
        assert!(!t.path().join(INDEX_NAME).exists() && !t.path().join(&idx.file).exists());
        // a cancel leaves no side file and no index
        let hooks = Hooks { cancelled: &|| true, progress: &|_, _, _| {}, wrote: &|_| Ok(()) };
        assert!(matches!(run(&pl, &[p], t.path(), key, &hooks), Err(Error::Cancelled)));
        assert!(!t.path().join("requant-0123456789abcdef.bin").exists() && !t.path().join(INDEX_NAME).exists());
    }

    /// A Python that can run the adapter: `PLINTH_TEST_PYTHON`, or `python` / `python3` when they work.
    fn test_python() -> Option<String> {
        let candidates = std::env::var("PLINTH_TEST_PYTHON").ok().into_iter().chain(["python".to_string(), "python3".to_string()]);
        candidates.into_iter().find(|c| {
            std::process::Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).starts_with("Python 3"))
        })
    }

    #[test]
    fn the_adapter_shows_the_converter_the_side_file_tensors_as_q8_0_and_leaves_the_others_alone() {
        let Some(python) = test_python() else {
            eprintln!("no Python 3 here: the adapter redirect is not run");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let p = fake_shard(t.path(), "a.gguf", &[(12, 12, 13), (12, 12, 14), (13, 13, 14)]);
        let pl = plan("v0.7.1", &[crate::gguf::read_tensor_table(&p).unwrap()]).unwrap();
        let hooks = Hooks { cancelled: &|| false, progress: &|_, _, _| {}, wrote: &|_| Ok(()) };
        let work = t.path().join("work");
        std::fs::create_dir_all(work.join("steps")).unwrap();
        let idx = run(&pl, &[p], &work, "k", &hooks).unwrap();
        std::fs::write(work.join("steps/sitecustomize.py"), super::super::TRUNK_ADAPTER_PY).unwrap();
        // a stand-in for the converter's two modules, with the shapes the adapter uses: every tensor starts as Q6_K or Q5_K in a GGUF
        let conv = t.path().join("conv");
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::write(
            conv.join("gguf_reader.py"),
            "class TensorInfo:\n    def __init__(self, name, shape, type_id, type_name, offset):\n        self.name, self.shape, self.type_id, self.type_name, self.offset = name, shape, type_id, type_name, offset\n\nclass GGUFFile:\n    pass\n",
        )
        .unwrap();
        std::fs::write(
            conv.join("model_sections.py"),
            "import types\nfrom gguf_reader import TensorInfo\n\nclass SourceModel:\n    def __init__(self, path):\n        gguf = types.SimpleNamespace(data_start=1000, tensors=[], metadata={}, path=path)\n        self.where = {\n            'blk.0.ffn_down_exps.weight': (gguf, TensorInfo('blk.0.ffn_down_exps.weight', [256, 2, 2], 13, 'Q5_K', 0), path),\n            'blk.1.ffn_down_exps.weight': (gguf, TensorInfo('blk.1.ffn_down_exps.weight', [256, 2, 2], 14, 'Q6_K', 0), path),\n            'blk.2.ffn_down_exps.weight': (gguf, TensorInfo('blk.2.ffn_down_exps.weight', [256, 2, 2], 14, 'Q6_K', 0), path),\n        }\n",
        )
        .unwrap();
        let script = "import json\nfrom model_sections import SourceModel\nm = SourceModel('orig.gguf')\nprint(json.dumps({n: [g.data_start, t.type_id, t.type_name, t.offset, t.shape, str(p)] for n, (g, t, p) in m.where.items()}))\n";
        let out = std::process::Command::new(&python)
            .args(["-c", script])
            .env("PYTHONPATH", format!("{}{}{}", work.join("steps").display(), if cfg!(windows) { ";" } else { ":" }, conv.display()))
            .env("PLINTH_BASALT_CONVERTER", &conv)
            .env("PLINTH_REQUANT_MAP", work.join(INDEX_NAME))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stderr).contains("2 tensors are read as Q8_0"), "{}", String::from_utf8_lossy(&out.stderr));
        let seen: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        // the tensor that was Q5_K stays what it was, in the GGUF
        assert_eq!(seen["blk.0.ffn_down_exps.weight"], serde_json::json!([1000, 13, "Q5_K", 0, [256, 2, 2], "orig.gguf"]));
        // the two that were re-encoded are Q8_0 in the side file: no data start, the side file's own offsets, the same shape
        let side = work.join(&idx.file).to_string_lossy().into_owned();
        for name in ["blk.1.ffn_down_exps.weight", "blk.2.ffn_down_exps.weight"] {
            let e = &idx.tensors[name];
            assert_eq!(seen[name], serde_json::json!([0, 8, "Q8_0", e.offset, [256, 2, 2], side]), "{name}");
        }
        assert_eq!(idx.tensors["blk.2.ffn_down_exps.weight"].offset, 1088);
        // a side file that is not the size the index says stops the interpreter's start-up with the adapter's own exit code
        std::fs::OpenOptions::new().append(true).open(work.join(&idx.file)).unwrap().write_all(b"x").unwrap();
        let bad = std::process::Command::new(&python)
            .args(["-c", "print(1)"])
            .env("PYTHONPATH", format!("{}{}{}", work.join("steps").display(), if cfg!(windows) { ";" } else { ":" }, conv.display()))
            .env("PLINTH_BASALT_CONVERTER", &conv)
            .env("PLINTH_REQUANT_MAP", work.join(INDEX_NAME))
            .output()
            .unwrap();
        assert_eq!(bad.status.code(), Some(97), "{}", String::from_utf8_lossy(&bad.stderr));
    }
}