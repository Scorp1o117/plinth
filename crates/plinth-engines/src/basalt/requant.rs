//! Plinth's requantize step for Basalt v0.7.x packs of the SC117 Qwen4-35B-A3B GGUF.
//!
//! The device-planned MoE tail of Basalt v0.7.0 and v0.7.1 (`Verifier::dm_init`, `decode/verify/expert_resources.cpp`) runs only for
//! layers whose expert formats its kernels read: `DM_PAIRS` in `kernels/dec_moe.cuh` pairs a gate/up format with a down format, and
//! `dec_moe_formats_ok` (`kernels/dec_moe_host.cuh`) refuses a layer outside that list, upon which the engine logs "the
//! device-planned MoE tail is off: an expert format the kernels do not cover" and runs the slower host-planned tail instead. The down
//! formats it reads are `DM_D_FMTS`: IQ4_NL 20, Q2_0 42, NVFP4 40, Q5_1 7, Q5_0 6 and Q8_0 8. The SC117 file's downs are Q5_K 13 (layers
//! 0 to 15) and Q6_K 14 (layers 16 to 39), neither of which is in that list, and the next-token layer 40 (also Q5_K) is left out of
//! the pack by the trunk adapter. So this step re-encodes the down tensor of every layer whose down type the tail cannot read, into a
//! type it can, exactly the way ggml does it: `dequantize_row_q5_K` / `dequantize_row_q6_K`, then 32 values at a time as Q8_0
//! (`quantize_row_q8_0_ref`: scale = amax / 127, round half away from zero, scale stored as f16) or as Q5_1 (`quantize_row_q5_1_ref`:
//! scale = (max - min) / 31 and the minimum, both stored as f16). Nothing else in the file is touched.
//!
//! Q8_0 and Q5_1 are both implemented and both measured ([`DEFAULT_DOWN_CHOICE`], the measured trade-off in its doc comment). The
//! Q6_K downs are always re-encoded as Q8_0: the engine's start check refuses a Q6_K down with every gate/up format it has a pair
//! for, so the pack would not load at all. The Q5_K downs only switch the device-planned tail on, so a model chooses what happens to
//! them in its `plinth.model.json` ([`DownChoice`]): as they are (`AsIs`, the default: the pack stays small and the tail stays off),
//! or Q5_1 / Q8_0. The target is decided per tensor from the GGUF header, and a layer whose gate/up has no pair for the chosen format
//! falls back to Q8_0 (Q5_1 down exists next to IQ gate/up formats only in part of `DM_PAIRS`, Q8_0 down next to Q4_K, Q5_K and Q6_K).
//!
//! The result goes to a side file next to the pack being made (`requant-<key>.bin`) with an index (`requant.json`) that the trunk
//! adapter reads: it shows these tensors to the pinned converter at the side file's offsets and types. No copy of the GGUF is made,
//! and the side file is deleted when the pack has passed its checks.
//!
//! What the tail can fix is decode: turned on, the tail is planned on the device again. On this PC that was measured slower than the
//! pack that leaves the Q5_K downs as they are ([`DEFAULT_DOWN_CHOICE`]), so the default does not turn it on. No choice makes prompt
//! reading faster either: that is the official all-NVFP4 pack's W4A4 path, which the measurement in
//! `docs/evidence/basalt-official-vs-ours` keeps apart.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};
use crate::gguf::{TensorEntry, TensorTable};

/// The version of this step's code. It is part of the pack identity: another version is another pack.
pub const STEP_VERSION: u32 = 2;

/// A digest of this step's own code (this file without its tests). It is part of the pack identity next to [`STEP_VERSION`], so a
/// change to the implementation makes the packs it made not fresh without anyone having to remember to raise the version.
pub fn code_digest() -> &'static str {
    static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIGEST.get_or_init(|| super::source_digest(include_str!("requant.rs")))
}

pub const GGML_Q5_1: u32 = 7;
pub const GGML_Q8_0: u32 = 8;
pub const GGML_Q5_K: u32 = 13;
pub const GGML_Q6_K: u32 = 14;
const QK_K_ELEMS: usize = 256;
const Q5K_BYTES: usize = 176;
const Q6K_BYTES: usize = 210;
const Q8_ELEMS: usize = 32;
const Q8_BYTES: usize = 34;
const Q51_ELEMS: usize = 32;
const Q51_BYTES: usize = 24;
/// Q8_0 blocks one source block turns into.
const Q8_PER_K: usize = QK_K_ELEMS / Q8_ELEMS;

// ---- what the engine has kernels for --------------------------------------------------------------------------------

/// What a Basalt version's expert check accepts, read once from its source.
#[derive(Debug, Clone, Copy)]
pub struct PairTable {
    /// The Basalt versions it was read for.
    pub versions: &'static str,
    /// Where it was read: file and lines of the pinned source tags.
    pub source: &'static str,
    /// The down formats the device-planned MoE tail reads (`DM_D_FMTS`). A down tensor of another type switches the tail off.
    pub downs: &'static [u32],
    /// A layer's (gate/up type, down type) must be one of these pairs (`DM_PAIRS`).
    pub pairs: &'static [(u32, u32)],
}

/// `DM_D_FMTS` and `DM_PAIRS` of v0.7.0 and v0.7.1 (identical in both), ggml type ids: 16..=29 and 42 are the IQ/Q2_0 types, 40
/// NVFP4, 12 Q4_K, 13 Q5_K, 14 Q6_K, 8 Q8_0, 6 Q5_0, 7 Q5_1, 20 IQ4_NL.
pub const TABLE_V07: PairTable = PairTable {
    versions: "v0.7.0, v0.7.1",
    source: "src/models/qwen4exp/kernels/dec_moe.cuh:1065-1073 (DM_D_FMTS, DM_PAIRS), checked at src/models/qwen4exp/load/qfn_run.cpp:323-331 (v0.7.0) and :327-336 (v0.7.1), and by dec_moe_formats_ok at src/models/qwen4exp/kernels/dec_moe_host.cuh:254-284",
    downs: &[20, 42, 40, 7, 6, 8],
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
        self.identity_text_with(code_digest(), DEFAULT_DOWN_CHOICE)
    }

    /// [`identity_text`](Self::identity_text) for a given digest of the step's code and a given choice (tests change them to show
    /// that a changed implementation or another choice changes the identity).
    pub fn identity_text_with(&self, code: &str, choice: DownChoice) -> String {
        let pairs: Vec<String> = self.pairs.iter().map(|(g, d)| format!("{g}/{d}")).collect();
        let downs: Vec<String> = self.downs.iter().map(|d| d.to_string()).collect();
        format!(
            "plinth-requant {STEP_VERSION} code {code}\nthe down tensor of a layer whose type the device-planned MoE tail does not read ({}) is re-encoded: a Q6_K one as Q8_0 (the engine refuses it at start); a Q5_K one as {} (the model's setting, {} when it says nothing), or as Q8_0 when its gate/up has no pair for that; a type the tail reads is left as it is\n{}\n{}\n{}",
            downs.join(" "),
            choice.text(),
            DEFAULT_DOWN_CHOICE.text(),
            self.versions,
            self.source,
            pairs.join(" ")
        )
    }

    fn covered(&self, gate_up: u32, down: u32) -> bool {
        self.pairs.contains(&(gate_up, down))
    }

    /// Whether the device-planned MoE tail reads a down tensor of this type at all (`DM_D_FMTS`).
    pub fn down_covered(&self, down: u32) -> bool {
        self.downs.contains(&down)
    }

    fn gate_up_covered(&self, gate_up: u32) -> bool {
        self.pairs.iter().any(|(g, _)| *g == gate_up)
    }

    /// What this step does with one layer: nothing, a down tensor to re-encode as `target`, or no fix.
    pub fn decide(&self, gate: u32, up: u32, down: u32, choice: DownChoice) -> LayerFix {
        // a Q6_K gate/up expert is refused at the engine's start check (`qfn_run.cpp`) unless its pair is covered, and this step
        // cannot change a gate/up tensor
        if (gate == GGML_Q6_K || up == GGML_Q6_K) && !(gate == up && self.covered(gate, down)) {
            return LayerFix::Unfixable;
        }
        // the tail reads this down format, so the layer is left exactly as it is
        if self.down_covered(down) {
            return LayerFix::None;
        }
        // a down tensor of a type neither encoder knows, or a gate/up the kernels have no format for, or a gate and up that differ
        if gate != up || !self.gate_up_covered(gate) || source_block(down).is_none() {
            return LayerFix::Unfixable;
        }
        let target = match down {
            // the engine refuses a Q6_K down at start: it has to become a format the tail reads, next to this gate/up
            GGML_Q6_K => DownEncoding::Q8_0,
            // the Q5_K downs only turn the device-planned tail on, and the model chooses whether to pay for that
            _ => match choice {
                DownChoice::AsIs => return LayerFix::None,
                DownChoice::Q5_1 => DownEncoding::Q5_1,
                DownChoice::Q8_0 => DownEncoding::Q8_0,
            },
        };
        for target in [target, target.other()] {
            if self.covered(gate, target.ggml_type()) {
                return LayerFix::DownTo(target);
            }
        }
        LayerFix::Unfixable
    }
}

/// The table for a Basalt version (`vX.Y.Z`), or `None` for a build that has no such check.
pub fn table_for(version: &str) -> Option<&'static PairTable> {
    crate::basalt::needs_whole_groups(version).then_some(&TABLE_V07)
}

/// A down-expert format this step can write: both are in `DM_D_FMTS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownEncoding {
    Q8_0,
    Q5_1,
}

impl DownEncoding {
    pub const fn ggml_type(self) -> u32 {
        match self {
            DownEncoding::Q8_0 => GGML_Q8_0,
            DownEncoding::Q5_1 => GGML_Q5_1,
        }
    }

    /// The ggml name of the format, as the converter and the index write it.
    pub const fn name(self) -> &'static str {
        match self {
            DownEncoding::Q8_0 => "Q8_0",
            DownEncoding::Q5_1 => "Q5_1",
        }
    }

    /// Bytes of one 32-value block.
    pub const fn block_bytes(self) -> usize {
        match self {
            DownEncoding::Q8_0 => Q8_BYTES,
            DownEncoding::Q5_1 => Q51_BYTES,
        }
    }

    /// The other one: what the step writes when the layer's gate/up has no pair for the chosen one.
    pub const fn other(self) -> DownEncoding {
        match self {
            DownEncoding::Q8_0 => DownEncoding::Q5_1,
            DownEncoding::Q5_1 => DownEncoding::Q8_0,
        }
    }

    /// The choice that writes this format, for the `plinth.model.json` value.
    pub const fn choice(self) -> DownChoice {
        match self {
            DownEncoding::Q8_0 => DownChoice::Q8_0,
            DownEncoding::Q5_1 => DownChoice::Q5_1,
        }
    }
}

/// What happens to the Q5_K down experts of a GGUF converted for Basalt: the ones that only switch the device-planned MoE tail on
/// (the Q6_K downs are always re-encoded as Q8_0, because the engine refuses them at start).
///
/// A model sets this in its `plinth.model.json` (`"basalt_down_experts"`); [`DEFAULT_DOWN_CHOICE`] is what it gets otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownChoice {
    /// Leave them as the file has them: the pack stays the size it was before this step, and the device-planned MoE tail stays off
    /// for the layers that have them (the engine runs its slower host-planned tail).
    AsIs,
    /// Re-encode them as Q5_1: the tail on, almost no growth (about 6 bits per weight), 4.6 times the added error of Q8_0.
    Q5_1,
    /// Re-encode them as Q8_0: the tail on, the least added error, about 1.6 GB bigger for the 16 layers of the SC117 file.
    Q8_0,
}

impl DownChoice {
    /// The text the pack identity carries: the choice is part of what makes a pack the pack it is.
    pub const fn text(self) -> &'static str {
        match self {
            DownChoice::AsIs => "left as they are",
            DownChoice::Q5_1 => "Q5_1",
            DownChoice::Q8_0 => "Q8_0",
        }
    }

    /// The format the choice writes, or nothing for [`DownChoice::AsIs`].
    pub const fn encoding(self) -> Option<DownEncoding> {
        match self {
            DownChoice::AsIs => None,
            DownChoice::Q5_1 => Some(DownEncoding::Q5_1),
            DownChoice::Q8_0 => Some(DownEncoding::Q8_0),
        }
    }
}

/// The choice a model gets when its `plinth.model.json` says nothing.
///
/// **Left as they are**, decided by measurement on this PC (`docs/evidence/basalt-official-vs-ours`, "Round 8"): the other two
/// choices turn the device-planned MoE tail on for the 16 Q5_K layers, and on a 32 GB PC that is slower than the pack that leaves the
/// Q5_K downs as they are. Three packs of the same file, same engine (v0.7.1), same flags, decode conversation / structured / prose
/// and the 16K prompt read (tok/s):
///
/// | Q5_K downs | Pack bytes | MTP decode | MTP 16K prompt | `--spec 0` decode | `--spec 0` 16K prompt |
/// |---|---:|---:|---:|---:|---:|
/// | left as they are (the default) | 38,717,441,500 | 188.0 / 292.0 / 190.1 | 2,163 | 138.2 / 149.9 / 144.4 | 3,283 |
/// | Q5_1 (tail on) | 38,985,876,956 | 101.0 / 226.1 / 139.6 | 1,934 | 104.3 / 145.5 / 125.3 | 1,810 |
/// | Q8_0 (tail on) | 40,328,054,236 | 63.2 / 135.5 / 96.4 | 1,606 | 116.1 / 149.3 / 129.6 | 1,829 |
///
/// The tail is on in both re-encoded packs (the engine's log says so), but the expert section no longer fits this PC's RAM and VRAM
/// as the old pack did: the bigger packs read 4 to 12 GiB of experts from the SSD, and the prompt read does not benefit at all. So the
/// step keeps the pack that has the tail off, exactly as before this choice existed, and a model that wants the tail asks for it. On
/// the tensors it does re-encode, Q5_1 adds 2.6333 % relative RMS error against Q8_0's 0.5567 % (4.64 times) for 0.27 GB instead of
/// 1.61 GB.
pub const DEFAULT_DOWN_CHOICE: DownChoice = DownChoice::AsIs;

impl Default for DownChoice {
    fn default() -> Self {
        DEFAULT_DOWN_CHOICE
    }
}


/// The elements and the bytes of one source block, for the types the encoders read.
pub fn source_block(ggml_type: u32) -> Option<(usize, usize)> {
    match ggml_type {
        GGML_Q5_K => Some((QK_K_ELEMS, Q5K_BYTES)),
        GGML_Q6_K => Some((QK_K_ELEMS, Q6K_BYTES)),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayerFix {
    None,
    DownTo(DownEncoding),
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
    assert_eq!((b.len(), y.len()), (Q6K_BYTES, QK_K_ELEMS));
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

/// ggml's `get_scale_min_k4` (`ggml_quants.c`): the 6-bit scale and minimum of one 32-value group of a Q5_K block.
fn get_scale_min_k4(j: usize, q: &[u8]) -> (u8, u8) {
    if j < 4 {
        (q[j] & 63, q[j + 4] & 63)
    } else {
        ((q[j + 4] & 0xF) | ((q[j - 4] >> 6) << 4), (q[j + 4] >> 4) | ((q[j] >> 6) << 4))
    }
}

/// ggml's `dequantize_row_q5_K` for one block of 176 bytes: `d dmin scales[12] qh[32] qs[128]`.
pub fn dequant_q5k_block(b: &[u8], y: &mut [f32]) {
    assert_eq!((b.len(), y.len()), (Q5K_BYTES, QK_K_ELEMS));
    let d = f16_to_f32(u16::from_le_bytes([b[0], b[1]]));
    let dmin = f16_to_f32(u16::from_le_bytes([b[2], b[3]]));
    let scales = &b[4..16];
    let qh = &b[16..48];
    let qs = &b[48..176];
    for it in 0..4 {
        let (sc1, m1) = get_scale_min_k4(2 * it, scales);
        let (sc2, m2) = get_scale_min_k4(2 * it + 1, scales);
        let d1 = d * sc1 as f32;
        let mn1 = dmin * m1 as f32;
        let d2 = d * sc2 as f32;
        let mn2 = dmin * m2 as f32;
        let u1 = 1u8 << (2 * it);
        let u2 = 2u8 << (2 * it);
        for l in 0..32 {
            let ql = qs[it * 32 + l];
            let low = ((ql & 0xF) + if qh[l] & u1 != 0 { 16 } else { 0 }) as f32;
            let high = ((ql >> 4) + if qh[l] & u2 != 0 { 16 } else { 0 }) as f32;
            y[it * 64 + l] = d1 * low - mn1;
            y[it * 64 + 32 + l] = d2 * high - mn2;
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

/// ggml's `quantize_row_q5_1_ref` for one block of 32 values: 24 bytes (f16 scale, f16 minimum, 4 bytes of fifth bits, 16 bytes
/// of two 4-bit values each). The values are `min + q * d` with `d = (max - min) / 31`.
pub fn quant_q5_1_block(x: &[f32], out: &mut [u8]) {
    assert_eq!((x.len(), out.len()), (Q51_ELEMS, Q51_BYTES));
    let (mut min, mut max) = (x[0], x[0]);
    for v in x {
        if *v < min {
            min = *v;
        }
        if *v > max {
            max = *v;
        }
    }
    let d = (max - min) / 31.0;
    let id = if d != 0.0 { 1.0 / d } else { 0.0 };
    out[..2].copy_from_slice(&f32_to_f16(d).to_le_bytes());
    out[2..4].copy_from_slice(&f32_to_f16(min).to_le_bytes());
    let mut qh = 0u32;
    for j in 0..16 {
        // `(uint8_t)(x0 + 0.5f)`: truncation toward zero, which is the cast in Rust too
        let xi0 = ((x[j] - min) * id + 0.5) as u8;
        let xi1 = ((x[j + 16] - min) * id + 0.5) as u8;
        out[8 + j] = (xi0 & 0x0F) | ((xi1 & 0x0F) << 4);
        qh |= ((xi0 & 0x10) as u32 >> 4) << j;
        qh |= ((xi1 & 0x10) as u32 >> 4) << (j + 16);
    }
    out[4..8].copy_from_slice(&qh.to_le_bytes());
}

/// What re-encoding did to the values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Quality {
    pub blocks: u64,
    /// The largest error of any value, in steps of its block's scale d: at most about 0.5 plus the f16 rounding of d.
    pub max_error_steps: f64,
    /// The largest ratio of an error to the bound rounding to the nearest level allows: for Q8_0
    /// `0.5 d + 127 |d - f16(d)|`, for Q5_1 `0.5 d + 31 |d - f16(d)| + |min - f16(min)|`.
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

/// Reads one re-encoded block back the way the engine will and adds its error to `q`.
fn measure_block(target: DownEncoding, x: &[f32; 32], out: &[u8], q: &mut Quality) {
    let d = f16_to_f32(u16::from_le_bytes([out[0], out[1]]));
    let (m, qh) = match target {
        DownEncoding::Q8_0 => (0.0, 0),
        DownEncoding::Q5_1 => (f16_to_f32(u16::from_le_bytes([out[2], out[3]])), u32::from_le_bytes([out[4], out[5], out[6], out[7]])),
    };
    let (exact_d, bound) = match target {
        DownEncoding::Q8_0 => {
            let exact_d = x.iter().fold(0f32, |m, v| m.max(v.abs())) / 127.0;
            (exact_d, 0.5 * exact_d as f64 + 127.0 * (d as f64 - exact_d as f64).abs())
        }
        DownEncoding::Q5_1 => {
            let (mut min, mut max) = (x[0], x[0]);
            for v in x {
                min = min.min(*v);
                max = max.max(*v);
            }
            let exact_d = (max - min) / 31.0;
            (exact_d, 0.5 * exact_d as f64 + 31.0 * (d as f64 - exact_d as f64).abs() + (m as f64 - min as f64).abs())
        }
    };
    q.blocks += 1;
    for k in 0..32 {
        let back = match target {
            DownEncoding::Q8_0 => (out[2 + k] as i8 as f32) * d,
            DownEncoding::Q5_1 => {
                let nib = (out[8 + k % 16] >> (4 * (k / 16))) & 0xF;
                ((nib as u32 | (((qh >> k) & 1) << 4)) as f32) * d + m
            }
        };
        let v = x[k];
        let err = (back as f64 - v as f64).abs();
        q.sum_sq_error += err * err;
        q.sum_sq_value += (v as f64) * (v as f64);
        if exact_d > 0.0 {
            q.max_error_steps = q.max_error_steps.max(err / exact_d as f64);
        }
        // the bound covers a block whose values are all equal too: Q5_1 then has no scale and only the f16 rounding of the minimum
        if bound > 0.0 {
            q.max_error_vs_bound = q.max_error_vs_bound.max(err / bound);
        } else if err > 0.0 {
            q.max_error_vs_bound = f64::INFINITY;
        }
    }
}

/// ggml's dequantizer for one source block, and its size in bytes.
fn source_codec(ggml_type: u32) -> (usize, fn(&[u8], &mut [f32])) {
    match ggml_type {
        GGML_Q5_K => (Q5K_BYTES, dequant_q5k_block),
        GGML_Q6_K => (Q6K_BYTES, dequant_q6k_block),
        other => panic!("no dequantizer for ggml type {other}"),
    }
}

/// Re-encodes whole source blocks of `source_type` (`src`, a multiple of the source block's bytes) as `target` blocks into `dst`,
/// and measures the error.
pub fn requant(source_type: u32, target: DownEncoding, src: &[u8], dst: &mut [u8]) -> Quality {
    let (src_block, dequant) = source_codec(source_type);
    assert_eq!(src.len() % src_block, 0, "whole source blocks");
    assert_eq!(dst.len(), src.len() / src_block * Q8_PER_K * target.block_bytes(), "one target block per 32 values");
    let mut q = Quality::default();
    let mut y = [0f32; QK_K_ELEMS];
    for (b, out) in src.chunks_exact(src_block).zip(dst.chunks_exact_mut(Q8_PER_K * target.block_bytes())) {
        dequant(b, &mut y);
        for (g, o) in y.chunks_exact(Q8_ELEMS).zip(out.chunks_exact_mut(target.block_bytes())) {
            let g: &[f32; 32] = g.try_into().expect("32 values");
            match target {
                DownEncoding::Q8_0 => quant_q8_0_block(g, o),
                DownEncoding::Q5_1 => quant_q5_1_block(g, o),
            }
            measure_block(target, g, o, &mut q);
        }
    }
    q
}

/// Re-encodes whole Q6_K blocks (`src`, a multiple of 210 bytes) as Q8_0 into `dst` (34 bytes per 32 values) and measures the error.
pub fn requant_q6k_to_q8_0(src: &[u8], dst: &mut [u8]) -> Quality {
    requant(GGML_Q6_K, DownEncoding::Q8_0, src, dst)
}

/// The same for Q5_K source blocks (176 bytes each) and the other target.
pub fn requant_q5k_to_q5_1(src: &[u8], dst: &mut [u8]) -> Quality {
    requant(GGML_Q5_K, DownEncoding::Q5_1, src, dst)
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
    /// The ggml type the tensor has in the GGUF (Q5_K or Q6_K).
    pub source_type: u32,
    /// Offset of its re-encoded bytes in the side file.
    pub dst_offset: u64,
    pub dst_bytes: u64,
    /// The format it is re-encoded as.
    pub target: DownEncoding,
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

/// Which tensors of this model the Basalt `version` needs re-encoded. `Ok(empty)` when the build has no such check or the file has
/// nothing the device-planned MoE tail cannot read; an error when a layer has experts the engine refuses and this step cannot fix.
///
/// `trunk` is the number of layers the pack keeps (the trunk), when the trunk adapter hides next-token layers: their experts are not
/// in the pack, so re-encoding them would be wasted work and a side file the converter never reads. `choice` is what happens to
/// the Q5_K downs ([`DownChoice`]).
pub fn plan(version: &str, tables: &[TensorTable], trunk: Option<u64>, choice: DownChoice) -> std::result::Result<Plan, String> {
    let Some(table) = table_for(version) else { return Ok(Plan::default()) };
    let mut p = Plan::default();
    for (layer, [g, u, d]) in layer_experts(tables) {
        if trunk.is_some_and(|t| layer >= t) {
            continue;
        }
        let (Some((_, g, _)), Some((_, u, _)), Some((si, d, data_start))) = (g, u, d) else { continue };
        match table.decide(g.ggml_type, u.ggml_type, d.ggml_type, choice) {
            LayerFix::None => {}
            LayerFix::Unfixable => {
                return Err(format!(
                    "layer {layer}: experts are ggml types {}/{}/{} (gate/up/down), which Basalt {version} has no kernels for; the device-planned MoE tail reads the down type only as one of {}, and this step re-encodes only Q5_K or Q6_K down tensors that sit next to one covered gate/up type",
                    g.ggml_type,
                    u.ggml_type,
                    d.ggml_type,
                    table.downs.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(", ")
                ))
            }
            LayerFix::DownTo(target) => {
                let (block_elems, block_bytes) = source_block(d.ggml_type).expect("decide names only source types with a codec");
                let elems = d.elements();
                if elems % block_elems as u64 != 0 || !d.dims.first().is_some_and(|n| n % block_elems as u64 == 0) {
                    return Err(format!("{}: its rows are not whole {}-value blocks", d.name, block_elems));
                }
                let src_bytes = elems / block_elems as u64 * block_bytes as u64;
                let dst_bytes = elems / Q8_ELEMS as u64 * target.block_bytes() as u64;
                p.tensors.push(TensorJob {
                    name: d.name.clone(),
                    layer,
                    shard: si,
                    dims: d.dims.clone(),
                    src_offset: data_start + d.offset,
                    src_bytes,
                    source_type: d.ggml_type,
                    dst_offset: p.side_bytes,
                    dst_bytes,
                    target,
                });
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

/// The key of a side file: the pinned source hashes and this step's code, table and choice.
pub fn side_key(source_sha256: &[&str], table: &PairTable, choice: DownChoice) -> String {
    let mut text = table.identity_text_with(code_digest(), choice);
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

/// Source blocks read and re-encoded at a time (about 11 MB read, 15 MB written).
const CHUNK_BLOCKS: usize = 65_536;

fn threads() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4)
}

/// The ggml name of a type this step writes or reads, for the side file's index.
fn type_name(ggml_type: u32) -> &'static str {
    match ggml_type {
        GGML_Q8_0 => "Q8_0",
        GGML_Q5_1 => "Q5_1",
        GGML_Q5_K => "Q5_K",
        GGML_Q6_K => "Q6_K",
        _ => "?",
    }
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
        let (_, src_block) = source_block(t.source_type).ok_or_else(|| Error::Unsupported(format!("{}: ggml type {} cannot be re-encoded", t.name, t.source_type)))?;
        let dst_block = t.target.block_bytes();
        let mut f = std::fs::File::open(shard).at(shard)?;
        f.seek(SeekFrom::Start(t.src_offset)).at(shard)?;
        let mut left = t.src_bytes;
        let mut src = vec![0u8; CHUNK_BLOCKS * src_block];
        let mut dst = vec![0u8; CHUNK_BLOCKS * Q8_PER_K * dst_block];
        while left > 0 {
            if (hooks.cancelled)() {
                drop(out);
                let _ = std::fs::remove_file(&side_path);
                return Err(Error::Cancelled);
            }
            let n = (left as usize).min(src.len());
            f.read_exact(&mut src[..n]).at(shard)?;
            let blocks = n / src_block;
            let dn = blocks * Q8_PER_K * dst_block;
            let per = blocks.div_ceil(n_threads).max(1);
            let (source_type, target) = (t.source_type, t.target);
            let mut parts = Vec::new();
            std::thread::scope(|s| {
                let mut handles = Vec::new();
                for (sc, dc) in src[..n].chunks(per * src_block).zip(dst[..dn].chunks_mut(per * Q8_PER_K * dst_block)) {
                    handles.push(s.spawn(move || requant(source_type, target, sc, dc)));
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
            IndexEntry {
                type_id: t.target.ggml_type(),
                type_name: type_name(t.target.ggml_type()).into(),
                offset: t.dst_offset,
                bytes: t.dst_bytes,
                source_type: type_name(t.source_type).into(),
                source_shard: t.shard,
                source_offset: t.src_offset,
            },
        );
    }
    out.flush().at(&side_path)?;
    drop(out);
    if !quality.within_half_step() {
        let _ = std::fs::remove_file(&side_path);
        return Err(Error::Unsupported(format!(
            "the re-encoded values are further from the source than half a block step allows (worst {:.4} of the bound); the side file was deleted",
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
    use crate::basalt::requant::DownChoice::{AsIs, Q5_1, Q8_0};
    use crate::gguf::testutil::Builder;

    struct Fixture {
        q6k: Vec<u8>,
        f32s: Vec<u8>,
        q8: Vec<u8>,
        q5k: Vec<u8>,
        q5k_f32: Vec<u8>,
        q5k_q8: Vec<u8>,
        q5k_q51: Vec<u8>,
    }

    fn fixture() -> Fixture {
        let text = include_str!("requant_fixture.txt");
        let get = |k: &str| {
            let l = text.lines().find(|l| l.starts_with(&format!("{k} "))).unwrap();
            hex::decode(l[k.len() + 1..].trim()).unwrap()
        };
        Fixture { q6k: get("q6k"), f32s: get("f32"), q8: get("q8"), q5k: get("q5k"), q5k_f32: get("q5k_f32"), q5k_q8: get("q5k_q8"), q5k_q51: get("q5k_q51") }
    }

    fn floats(bytes: &[u8]) -> Vec<f32> {
        bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect()
    }

    #[test]
    fn q6_k_dequantizes_to_the_bits_ggml_gives() {
        let f = fixture();
        let n = f.q6k.len() / Q6K_BYTES;
        assert_eq!(n, 6);
        let mut got = Vec::new();
        for b in f.q6k.chunks_exact(Q6K_BYTES) {
            let mut y = [0f32; QK_K_ELEMS];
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
    fn q5_k_dequantizes_to_the_bits_ggml_gives() {
        let f = fixture();
        let n = f.q5k.len() / Q5K_BYTES;
        assert_eq!(n, 6);
        let mut got = Vec::new();
        for b in f.q5k.chunks_exact(Q5K_BYTES) {
            let mut y = [0f32; QK_K_ELEMS];
            dequant_q5k_block(b, &mut y);
            for v in y {
                got.extend(v.to_le_bytes());
            }
        }
        assert_eq!(got, f.q5k_f32, "the floats differ from ggml's dequantize_row_q5_K");
        // the all-zero block (d = dmin = 0) gives zeros, the random one does not
        assert!(f.q5k_f32[4 * 1024..5 * 1024].chunks_exact(4).all(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) == 0.0));
        assert!(f.q5k_f32[5 * 1024..].chunks_exact(4).any(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) != 0.0));
    }

    #[test]
    fn q5_1_quantizes_to_the_bytes_ggml_gives() {
        let f = fixture();
        let x = floats(&f.q5k_f32);
        let mut got = Vec::new();
        for g in x.chunks_exact(Q51_ELEMS) {
            let mut o = [0u8; Q51_BYTES];
            quant_q5_1_block(g, &mut o);
            got.extend(o);
        }
        assert_eq!(got, f.q5k_q51, "the Q5_1 bytes differ from ggml's quantize_row_q5_1_ref");
        // and the whole chain Q5_K -> Q5_1 gives the same bytes
        let mut dst = vec![0u8; f.q5k_q51.len()];
        let q = requant_q5k_to_q5_1(&f.q5k, &mut dst);
        assert_eq!(dst, f.q5k_q51);
        assert!(q.within_half_step(), "{q:?}");
        assert_eq!(q.blocks as usize, f.q5k_q51.len() / Q51_BYTES);
    }

    #[test]
    fn q5_k_to_q8_0_quantizes_to_the_bytes_ggml_gives() {
        let f = fixture();
        let x = floats(&f.q5k_f32);
        let mut got = Vec::new();
        for g in x.chunks_exact(Q8_ELEMS) {
            let mut o = [0u8; Q8_BYTES];
            quant_q8_0_block(g, &mut o);
            got.extend(o);
        }
        assert_eq!(got, f.q5k_q8, "the Q8_0 bytes differ from ggml's quantize_row_q8_0_ref");
        let mut dst = vec![0u8; f.q5k_q8.len()];
        let q = requant(GGML_Q5_K, DownEncoding::Q8_0, &f.q5k, &mut dst);
        assert_eq!(dst, f.q5k_q8);
        assert!(q.within_half_step(), "{q:?}");
    }

    #[test]
    fn q5_1_rounds_like_ggml_and_holds_the_bound_on_real_and_random_blocks() {
        let f = fixture();
        // a block whose values span 0..31*d exactly, and one with a negative minimum and one that is all equal
        let mut x = [0f32; 32];
        for (j, v) in x.iter_mut().enumerate() {
            *v = j as f32 - 16.0;
        }
        let mut o = [0u8; Q51_BYTES];
        quant_q5_1_block(&x, &mut o);
        assert_eq!(f16_to_f32(u16::from_le_bytes([o[0], o[1]])), 1.0, "(31 - (-16)) / 31");
        assert_eq!(f16_to_f32(u16::from_le_bytes([o[2], o[3]])), -16.0);
        // q = value + 16, so the nibbles are 0 and 16, ... 15 and 31; the fifth bits are set for the values 16 to 31
        assert_eq!((o[8], o[8 + 15]), (0x00, 0x0F | (0x0F << 4)));
        assert_eq!(u32::from_le_bytes([o[4], o[5], o[6], o[7]]), 0xFFFF_0000);
        let equal = [0.25f32; 32];
        quant_q5_1_block(&equal, &mut o);
        assert_eq!((o[0], o[1], o[2], o[3]), (0, 0, 0x00, 0x34), "d = 0 and min = 0.25 as f16");
        // real blocks: at most half a step plus the f16 roundings of d and the minimum
        let mut dst = vec![0u8; f.q5k.len() / Q5K_BYTES * Q8_PER_K * Q51_BYTES];
        let q = requant_q5k_to_q5_1(&f.q5k, &mut dst);
        assert!(q.within_half_step(), "{q:?}");
        assert!(q.max_error_steps <= 0.5 + 31.0 / 2048.0 + 1e-6, "{}", q.max_error_steps);
        // random blocks with random scales, against the bound
        let mut s = 0x0fed_cba9_8765_4321u64;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let mut src = vec![0u8; 100 * Q5K_BYTES];
        for b in src.chunks_exact_mut(Q5K_BYTES) {
            for x in b[..172].iter_mut() {
                *x = next() as u8;
            }
            b[0..2].copy_from_slice(&f32_to_f16(((next() % 1000) as f32 + 1.0) * 1e-4).to_le_bytes());
            b[2..4].copy_from_slice(&f32_to_f16(((next() % 1000) as f32 + 1.0) * 1e-5).to_le_bytes());
        }
        let mut dst = vec![0u8; 100 * Q8_PER_K * Q51_BYTES];
        let q = requant_q5k_to_q5_1(&src, &mut dst);
        assert!(q.within_half_step(), "{q:?}");
        assert_eq!(q.blocks, 100 * 8);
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
        let mut dst = vec![0u8; f.q6k.len() / Q6K_BYTES * Q8_PER_K * Q8_BYTES];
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
        let mut dst = vec![0u8; 200 * Q8_PER_K * Q8_BYTES];
        let q = requant_q6k_to_q8_0(&src, &mut dst);
        assert!(q.within_half_step() && q.max_error_steps <= 0.5 + 127.0 / 2048.0 + 1e-6, "{q:?}");
        assert_eq!(q.blocks, 200 * 8);
    }

    #[test]
    fn the_pair_table_decides_per_layer_and_only_for_builds_that_have_the_check() {
        let t = table_for("v0.7.1").unwrap();
        assert!(std::ptr::eq(t, table_for("v0.7.0").unwrap()));
        assert!(table_for("v0.6.2").is_none(), "v0.6.2 has no such check");
        // the down formats the device-planned MoE tail reads, from DM_D_FMTS: IQ4_NL, Q2_0, NVFP4, Q5_1, Q5_0, Q8_0
        assert_eq!(t.downs, [20u32, 42, 40, 7, 6, 8].as_slice());
        for d in t.downs {
            assert!(t.down_covered(*d), "{d}");
        }
        for d in [13u32, 14, 12, 19] {
            assert!(!t.down_covered(d), "{d}");
        }
        // the SC117 file: Q4_K/Q4_K/Q5_K (layers 0-15), Q4_K/Q4_K/Q6_K (16-23), Q5_K/Q5_K/Q6_K (24-39)
        // a Q5_K down is what the model's choice decides: left alone, or Q5_1/Q8_0 (the pair (12, x) covers both)
        assert_eq!(t.decide(12, 12, 13, AsIs), LayerFix::None);
        assert_eq!(t.decide(12, 12, 13, Q5_1), LayerFix::DownTo(DownEncoding::Q5_1));
        assert_eq!(t.decide(12, 12, 13, Q8_0), LayerFix::DownTo(DownEncoding::Q8_0));
        // a Q6_K down cannot stay: the engine's start check refuses it with every covered gate/up, so it is Q8_0 whatever the choice
        for choice in [AsIs, Q5_1, Q8_0] {
            assert_eq!(t.decide(12, 12, 14, choice), LayerFix::DownTo(DownEncoding::Q8_0), "{choice:?}");
            assert_eq!(t.decide(13, 13, 14, choice), LayerFix::DownTo(DownEncoding::Q8_0), "{choice:?}");
        }
        // Q5_K gate/up has no Q5_1 pair: the choice falls back to Q8_0 for it
        assert_eq!(t.decide(13, 13, 13, AsIs), LayerFix::None);
        assert_eq!(t.decide(13, 13, 13, Q5_1), LayerFix::DownTo(DownEncoding::Q8_0));
        assert_eq!(t.decide(13, 13, 13, Q8_0), LayerFix::DownTo(DownEncoding::Q8_0));
        // a pair the engine covers is left alone, and so is a down type the tail reads
        assert_eq!(t.decide(14, 14, 8, Q8_0), LayerFix::None);
        assert_eq!(t.decide(12, 12, 8, Q5_1), LayerFix::None);
        assert_eq!(t.decide(22, 16, 42, Q8_0), LayerFix::None, "a mixed gate/up layer the engine covers");
        // Q6_K gate/up, or a gate and up that differ, or a down this step cannot decode
        assert_eq!(t.decide(14, 14, 14, Q8_0), LayerFix::Unfixable);
        assert_eq!(t.decide(14, 14, 13, Q8_0), LayerFix::Unfixable);
        assert_eq!(t.decide(12, 13, 14, Q8_0), LayerFix::Unfixable);
        assert_eq!(t.decide(12, 12, 12, Q5_1), LayerFix::Unfixable, "Q4_K down: no encoder for it here");
        // a gate/up type that has no pair (IQ1_S is 19) is not made Q8_0 down
        assert_eq!(t.decide(19, 19, 14, Q8_0), LayerFix::Unfixable);
        // the target follows the pair: Q4_K gate/up has a pair for both, IQ4_XS (23) has one for Q8_0 and Q5_1
        assert!(t.covered(12, DownEncoding::Q5_1.ggml_type()) && t.covered(12, DownEncoding::Q8_0.ggml_type()));
        assert!(!t.covered(13, DownEncoding::Q5_1.ggml_type()), "Q5_K gate/up with Q5_1 down is not a covered pair");
        assert!(t.covered(13, DownEncoding::Q8_0.ggml_type()));
        assert!(t.identity_text().contains("12/8") && t.identity_text().contains("dec_moe.cuh:1065") && t.identity_text().contains("20 42 40 7 6 8"));
        // the choice is part of the identity: two choices make two packs
        assert!(t.identity_text().contains(DEFAULT_DOWN_CHOICE.text()));
        assert_ne!(t.identity_text_with("A", AsIs), t.identity_text_with("A", Q5_1));
        assert_ne!(t.identity_text_with("A", Q5_1), t.identity_text_with("A", Q8_0));
        assert_ne!(t.identity_text_with("A", Q5_1), t.identity_text_with("B", Q5_1));
        assert_ne!(side_key(&["a", "b"], t, Q5_1), side_key(&["a", "c"], t, Q5_1));
        assert_ne!(side_key(&["a", "b"], t, Q5_1), side_key(&["a", "b"], t, AsIs));
        assert_eq!(side_key(&["a", "b"], t, Q5_1).len(), 16);
    }

    /// A shard with expert tensors of the given (gate, up, down) types per layer; the data is bytes of the tensor's own type, and a
    /// sane scale wherever the down tensors' codecs read one.
    fn fake_shard(dir: &Path, name: &str, layers: &[(u32, u32, u32)]) -> PathBuf {
        let mut b = Builder::new().str("general.architecture", "qwen4exp");
        // [256, 2, 2]: 4 blocks of the tensor's type (only the down tensors are ever read)
        let size = |ty: u32| 4 * source_block(ty).map_or(Q6K_BYTES, |(_, bytes)| bytes) as u64;
        let mut off = 0u64;
        let mut down_at: Vec<(u64, u32)> = Vec::new();
        for (l, (g, u, d)) in layers.iter().enumerate() {
            for (role, ty) in [("gate", g), ("up", u), ("down", d)] {
                b = b.tensor_typed(&format!("blk.{l}.ffn_{role}_exps.weight"), &[256, 2, 2], *ty, off);
                if role == "down" {
                    down_at.push((off, *ty));
                }
                off += size(*ty);
            }
        }
        let mut bytes = b.data(off as usize).build();
        // fill the data area with a pattern so each tensor has its own bytes
        let start = bytes.len() - off as usize;
        for (i, x) in bytes[start..].iter_mut().enumerate() {
            *x = (i as u32).wrapping_mul(2654435761).to_le_bytes()[2];
        }
        // the down tensors' scales are sane halves (0.01, and 0.02 of minimum for Q5_K) so nothing is infinite
        for (at, ty) in down_at {
            let at = start + at as usize;
            let block = source_block(ty).map_or(Q6K_BYTES, |(_, bytes)| bytes);
            for blk in bytes[at..at + 4 * block].chunks_exact_mut(block) {
                if ty == GGML_Q5_K {
                    blk[0..2].copy_from_slice(&f32_to_f16(0.01).to_le_bytes());
                    blk[2..4].copy_from_slice(&f32_to_f16(0.02).to_le_bytes());
                } else {
                    blk[block - 2..].copy_from_slice(&f32_to_f16(0.01).to_le_bytes());
                }
            }
        }
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn the_plan_picks_exactly_the_down_tensors_the_tail_cannot_read_and_skips_the_hidden_next_token_layer() {
        let t = tempfile::tempdir().unwrap();
        let p = fake_shard(t.path(), "a.gguf", &[(12, 12, 13), (12, 12, 14), (13, 13, 14)]);
        let tables = vec![crate::gguf::read_tensor_table(&p).unwrap()];
        assert_eq!(expert_types(&tables), vec![(0, 12, 12, 13), (1, 12, 12, 14), (2, 13, 13, 14)]);
        let p = plan("v0.7.1", &tables, None, Q5_1).unwrap();
        assert_eq!(p.tensors.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["blk.0.ffn_down_exps.weight", "blk.1.ffn_down_exps.weight", "blk.2.ffn_down_exps.weight"]);
        // 4 Q5_K blocks (704 bytes) become 32 Q8_0 blocks (1088 bytes); 4 Q6_K blocks (840) likewise
        assert_eq!((p.tensors[0].src_bytes, p.tensors[0].dst_bytes, p.tensors[0].source_type, p.tensors[0].target), (704, 768, GGML_Q5_K, DownEncoding::Q5_1));
        assert_eq!((p.tensors[1].src_bytes, p.tensors[1].dst_bytes, p.tensors[1].source_type), (840, 1088, GGML_Q6_K));
        assert_eq!((p.tensors[2].dst_offset, p.side_bytes, p.tensors[2].layer), (1856, 2944, 2));
        assert_eq!(p.tensors[0].src_offset, tables[0].data_start + 2 * 4 * 210);
        // the next-token layer is not in the pack: nothing to re-encode for it
        let one = plan("v0.7.1", &tables, Some(1), Q5_1).unwrap();
        assert_eq!(one.tensors.iter().map(|t| t.layer).collect::<Vec<_>>(), [0]);
        assert!(plan("v0.7.1", &tables, Some(0), Q5_1).unwrap().is_empty());
        // left as they are: only the Q6_K downs are in the plan (layers 1 and 2), and nothing on the Q5_K layer
        let kept = plan("v0.7.1", &tables, None, AsIs).unwrap();
        assert_eq!(kept.tensors.iter().map(|t| t.layer).collect::<Vec<_>>(), [1, 2]);
        assert!(kept.tensors.iter().all(|t| t.target == DownEncoding::Q8_0 && t.source_type == GGML_Q6_K));
        // Q8_0 for everything: the Q5_K down becomes 1088 bytes too
        let wide = plan("v0.7.1", &tables, None, Q8_0).unwrap();
        assert!(wide.tensors.iter().all(|t| t.target == DownEncoding::Q8_0) && wide.side_bytes == 3264);
        // nothing for a build with no such check, nothing for a file whose down types the tail reads
        assert!(super::plan("v0.6.2", &tables, None, Q5_1).unwrap().is_empty());
        let q = fake_shard(t.path(), "b.gguf", &[(12, 12, 13), (12, 12, 8)]);
        let only = super::plan("v0.7.1", &[crate::gguf::read_tensor_table(&q).unwrap()], None, Q5_1).unwrap();
        assert_eq!(only.tensors.iter().map(|t| t.layer).collect::<Vec<_>>(), [0]);
        // a layer the step cannot fix is an error that names the layer
        let u = fake_shard(t.path(), "c.gguf", &[(12, 12, 13), (14, 14, 14)]);
        let e = super::plan("v0.7.1", &[crate::gguf::read_tensor_table(&u).unwrap()], None, Q5_1).unwrap_err();
        assert!(e.contains("layer 1") && e.contains("14/14/14"), "{e}");
        let v = fake_shard(t.path(), "d.gguf", &[(12, 12, 12)]);
        let e = super::plan("v0.7.1", &[crate::gguf::read_tensor_table(&v).unwrap()], None, Q5_1).unwrap_err();
        assert!(e.contains("12/12/12") && e.contains("Q5_K or Q6_K"), "{e}");
    }

    #[test]
    fn the_run_writes_the_side_file_and_an_index_and_a_cancel_removes_the_file() {
        let t = tempfile::tempdir().unwrap();
        let p = fake_shard(t.path(), "a.gguf", &[(12, 12, 13), (13, 13, 14)]);
        let tables = vec![crate::gguf::read_tensor_table(&p).unwrap()];
        let pl = plan("v0.7.0", &tables, None, Q5_1).unwrap();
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
            requant(job.source_type, job.target, src, &mut want);
            let e = &idx.tensors[&job.name];
            assert_eq!((e.type_id, e.type_name.as_str(), e.offset, e.bytes), (job.target.ggml_type(), job.target.name(), job.dst_offset, job.dst_bytes));
            assert_eq!(e.source_type, if job.source_type == GGML_Q5_K { "Q5_K" } else { "Q6_K" });
            assert_eq!(&side[e.offset as usize..(e.offset + e.bytes) as usize], &want[..]);
        }
        assert_eq!((idx.tensors["blk.0.ffn_down_exps.weight"].source_type.as_str(), idx.tensors["blk.1.ffn_down_exps.weight"].source_type.as_str()), ("Q5_K", "Q6_K"));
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
        plinth_runtime::dialogs::no_system_error_dialogs();
        candidates.into_iter().find(|c| {
            std::process::Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).starts_with("Python 3"))
        })
    }

    #[test]
    fn the_adapter_shows_the_converter_the_side_file_tensors_and_leaves_the_others_alone() {
        let Some(python) = test_python() else {
            eprintln!("no Python 3 here: the adapter redirect is not run");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let p = fake_shard(t.path(), "a.gguf", &[(12, 12, 13), (12, 12, 14), (12, 12, 8)]);
        let pl = plan("v0.7.1", &[crate::gguf::read_tensor_table(&p).unwrap()], None, Q5_1).unwrap();
        let hooks = Hooks { cancelled: &|| false, progress: &|_, _, _| {}, wrote: &|_| Ok(()) };
        let work = t.path().join("work");
        std::fs::create_dir_all(work.join("steps")).unwrap();
        let idx = run(&pl, &[p], &work, "k", &hooks).unwrap();
        std::fs::write(work.join("steps/sitecustomize.py"), super::super::TRUNK_ADAPTER_PY).unwrap();
        // a stand-in for the converter's two modules, with the shapes the adapter uses: every tensor starts as Q5_K, Q6_K or Q8_0 in a GGUF
        let conv = t.path().join("conv");
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::write(
            conv.join("gguf_reader.py"),
            "class TensorInfo:\n    def __init__(self, name, shape, type_id, type_name, offset):\n        self.name, self.shape, self.type_id, self.type_name, self.offset = name, shape, type_id, type_name, offset\n\nclass GGUFFile:\n    pass\n",
        )
        .unwrap();
        std::fs::write(
            conv.join("model_sections.py"),
            "import types\nfrom gguf_reader import TensorInfo\n\nclass SourceModel:\n    def __init__(self, path):\n        gguf = types.SimpleNamespace(data_start=1000, tensors=[], metadata={}, path=path)\n        self.where = {\n            'blk.0.ffn_down_exps.weight': (gguf, TensorInfo('blk.0.ffn_down_exps.weight', [256, 2, 2], 13, 'Q5_K', 0), path),\n            'blk.1.ffn_down_exps.weight': (gguf, TensorInfo('blk.1.ffn_down_exps.weight', [256, 2, 2], 14, 'Q6_K', 0), path),\n            'blk.2.ffn_down_exps.weight': (gguf, TensorInfo('blk.2.ffn_down_exps.weight', [256, 2, 2], 8, 'Q8_0', 0), path),\n        }\n",
        )
        .unwrap();
        let script = "import json\nfrom model_sections import SourceModel\nm = SourceModel('orig.gguf')\nprint(json.dumps({n: [g.data_start, t.type_id, t.type_name, t.offset, t.shape, str(p)] for n, (g, t, p) in m.where.items()}))\n";
        plinth_runtime::dialogs::no_system_error_dialogs();
        let out = std::process::Command::new(&python)
            .args(["-c", script])
            .env("PYTHONPATH", format!("{}{}{}", work.join("steps").display(), if cfg!(windows) { ";" } else { ":" }, conv.display()))
            .env("PLINTH_BASALT_CONVERTER", &conv)
            .env("PLINTH_REQUANT_MAP", work.join(INDEX_NAME))
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stderr).contains("2 down-expert tensors are re-encoded for the engine"), "{}", String::from_utf8_lossy(&out.stderr));
        let seen: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        // the tensor the tail reads (Q8_0 down) stays where it was, in the GGUF
        assert_eq!(seen["blk.2.ffn_down_exps.weight"], serde_json::json!([1000, 8, "Q8_0", 0, [256, 2, 2], "orig.gguf"]));
        // the two that were re-encoded are in the side file with the format they were written as: no data start, the side file's own
        // offsets, the same shape (the Q5_K down as Q5_1, the Q6_K one as Q8_0)
        let side = work.join(&idx.file).to_string_lossy().into_owned();
        for name in ["blk.0.ffn_down_exps.weight", "blk.1.ffn_down_exps.weight"] {
            let e = &idx.tensors[name];
            assert_eq!(seen[name], serde_json::json!([0, e.type_id, e.type_name, e.offset, [256, 2, 2], side]), "{name}");
        }
        assert_eq!((idx.tensors["blk.0.ffn_down_exps.weight"].type_id, idx.tensors["blk.0.ffn_down_exps.weight"].type_name.as_str()), (7, "Q5_1"));
        // blk.0's Q5_K down is 768 bytes as Q5_1, so blk.1's Q6_K down starts there as Q8_0
        assert_eq!((idx.tensors["blk.1.ffn_down_exps.weight"].offset, idx.tensors["blk.1.ffn_down_exps.weight"].type_id), (768, 8));
        // a side file that is not the size the index says stops the interpreter's start-up with the adapter's own exit code
        std::fs::OpenOptions::new().append(true).open(work.join(&idx.file)).unwrap().write_all(b"x").unwrap();
        plinth_runtime::dialogs::no_system_error_dialogs();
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