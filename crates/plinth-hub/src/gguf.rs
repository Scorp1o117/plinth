//! GGUF header parser (pure, no I/O).
//!
//! [`parse_header`] reads the magic, the metadata key/values and the tensor infos from a byte
//! prefix of a `.gguf` file. If the prefix is too short it returns [`ParseOutcome::NeedMore`] with the
//! smallest prefix length that is known to be required, so a caller reading over HTTP Range can grow
//! its window (see `remote::read_gguf_header`). No tensor data is touched.
//!
//! Supported: GGUF v2 and v3 (little endian). v1 and big-endian files are rejected with a clear error.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{json, Value};

use crate::error::{HubError, Result};

pub const MAGIC: &[u8; 4] = b"GGUF";
/// Default alignment of the tensor data section when `general.alignment` is absent.
pub const DEFAULT_ALIGNMENT: u64 = 32;
/// Numeric/bool arrays up to this length keep their values (per-layer head counts and the like).
const KEEP_NUMERIC_ARRAY: u64 = 4096;
/// String and nested arrays up to this length keep their values; larger ones (the vocabulary) keep only the length.
const KEEP_OTHER_ARRAY: u64 = 64;
const MAX_STRING: u64 = 256 << 20;
const MAX_COUNT: u64 = 4_000_000;

#[derive(Debug, Clone, PartialEq)]
pub enum GgufValue {
    U8(u8),
    I8(i8),
    U16(u16),
    I16(i16),
    U32(u32),
    I32(i32),
    F32(f32),
    Bool(bool),
    Str(String),
    U64(u64),
    I64(i64),
    F64(f64),
    Array(GgufArray),
}

#[derive(Debug, Clone, PartialEq)]
pub struct GgufArray {
    /// GGUF value type id of the elements.
    pub elem_type: u32,
    pub len: u64,
    /// The values, empty when `truncated` (long string arrays such as the vocabulary).
    pub values: Vec<GgufValue>,
    pub truncated: bool,
}

impl GgufValue {
    pub fn as_u64(&self) -> Option<u64> {
        match *self {
            GgufValue::U8(v) => Some(v as u64),
            GgufValue::U16(v) => Some(v as u64),
            GgufValue::U32(v) => Some(v as u64),
            GgufValue::U64(v) => Some(v),
            GgufValue::I8(v) if v >= 0 => Some(v as u64),
            GgufValue::I16(v) if v >= 0 => Some(v as u64),
            GgufValue::I32(v) if v >= 0 => Some(v as u64),
            GgufValue::I64(v) if v >= 0 => Some(v as u64),
            GgufValue::Bool(b) => Some(b as u64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match *self {
            GgufValue::F32(v) => Some(v as f64),
            GgufValue::F64(v) => Some(v),
            _ => self.as_u64().map(|v| v as f64).or(match *self {
                GgufValue::I8(v) => Some(v as f64),
                GgufValue::I16(v) => Some(v as f64),
                GgufValue::I32(v) => Some(v as f64),
                GgufValue::I64(v) => Some(v as f64),
                _ => None,
            }),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            GgufValue::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            GgufValue::Bool(b) => Some(*b),
            other => other.as_u64().map(|v| v != 0),
        }
    }

    pub fn as_array(&self) -> Option<&GgufArray> {
        match self {
            GgufValue::Array(a) => Some(a),
            _ => None,
        }
    }

    /// JSON for reports. Long strings are cut, long arrays become `{"array_len": n}`.
    pub fn to_json(&self) -> Value {
        match self {
            GgufValue::U8(v) => json!(v),
            GgufValue::I8(v) => json!(v),
            GgufValue::U16(v) => json!(v),
            GgufValue::I16(v) => json!(v),
            GgufValue::U32(v) => json!(v),
            GgufValue::I32(v) => json!(v),
            GgufValue::F32(v) => json!(v),
            GgufValue::Bool(v) => json!(v),
            GgufValue::Str(s) => {
                if s.chars().count() > 200 {
                    let cut: String = s.chars().take(200).collect();
                    json!(format!("{cut}…"))
                } else {
                    json!(s)
                }
            }
            GgufValue::U64(v) => json!(v),
            GgufValue::I64(v) => json!(v),
            GgufValue::F64(v) => json!(v),
            GgufValue::Array(a) => {
                if a.truncated || a.len > 64 {
                    json!({ "array_len": a.len })
                } else {
                    Value::Array(a.values.iter().map(|v| v.to_json()).collect())
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TensorInfo {
    pub name: String,
    pub dims: Vec<u64>,
    /// ggml type id.
    pub ggml_type: u32,
    /// Offset inside the tensor data section.
    pub offset: u64,
    pub n_elements: u64,
    /// Bytes of the tensor in the file. Exact for known ggml types; for an unknown type derived from the next offset.
    pub n_bytes: u64,
    pub size_exact: bool,
}

impl TensorInfo {
    pub fn type_name(&self) -> String {
        ggml_type_name(self.ggml_type)
    }
}

#[derive(Debug, Clone)]
pub struct GgufHeader {
    pub version: u32,
    pub tensor_count: u64,
    pub kv_count: u64,
    /// Metadata in file order.
    pub metadata: Vec<(String, GgufValue)>,
    pub tensors: Vec<TensorInfo>,
    pub alignment: u64,
    /// Bytes parsed (end of the last tensor info).
    pub header_len: u64,
    /// Absolute offset where tensor data starts (`header_len` rounded up to `alignment`).
    pub data_offset: u64,
    /// The metadata was read only up to the first tokenizer table ([`ParseMode::Meta`]): `tensors` is empty,
    /// `header_len` is the number of bytes consumed and `data_offset` is 0.
    pub partial: bool,
}

#[derive(Debug)]
pub enum ParseOutcome {
    Done(GgufHeader),
    /// The prefix is too short; at least this many bytes are needed (a lower bound, not the exact size).
    NeedMore(u64),
}

/// How much of the header to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ParseMode {
    /// All metadata and every tensor info.
    #[default]
    Full,
    /// Stop at the first large tokenizer table (more than 64 elements) once the architecture is known. The
    /// estimate's keys (block count, embedding length, context length) sit before the tokenizer in files written by
    /// llama.cpp's converters. Tensor infos are not read; the vocabulary size stays available as the length of
    /// the array `tokenizer.ggml.tokens`.
    Meta,
    /// Like `Meta`, but a tokenizer table is read through until the shape keys are found (files that write the
    /// architecture keys after the tokenizer). Still no tensor infos.
    MetaThrough,
}

/// The keys after which a quick read may stop: everything the shape and memory estimate use sits before the
/// tokenizer in files written by llama.cpp's converters.
fn meta_complete(md: &[(String, GgufValue)]) -> bool {
    let Some(arch) = md.iter().find(|(k, _)| k == "general.architecture").and_then(|(_, v)| v.as_str()) else { return false };
    ["block_count", "embedding_length", "context_length"].iter().all(|s| {
        let key = format!("{arch}.{s}");
        md.iter().any(|(k, _)| *k == key)
    })
}

/// `general.architecture` is parsed. The converters write the architecture's own keys right after it and before the
/// tokenizer, so a big tokenizer table now means the shape keys are either parsed or not there at all (audio, image and
/// other non-language models use other key names).
fn arch_known(md: &[(String, GgufValue)]) -> bool {
    md.iter().any(|(k, _)| k == "general.architecture")
}

enum PErr {
    Short(u64),
    Bad(String),
}

struct Cur<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Cur<'a> {
    fn take(&mut self, n: u64) -> std::result::Result<&'a [u8], PErr> {
        if n > (1u64 << 40) {
            return Err(PErr::Bad(format!("implausible length {n}")));
        }
        let end = (self.pos as u64).checked_add(n).ok_or_else(|| PErr::Bad("length overflow".into()))?;
        if end > self.buf.len() as u64 {
            return Err(PErr::Short(end));
        }
        let s = &self.buf[self.pos..end as usize];
        self.pos = end as usize;
        Ok(s)
    }
    fn u8(&mut self) -> std::result::Result<u8, PErr> {
        Ok(self.take(1)?[0])
    }
    fn u16(&mut self) -> std::result::Result<u16, PErr> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    fn u32(&mut self) -> std::result::Result<u32, PErr> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> std::result::Result<u64, PErr> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self, v2plus: bool) -> std::result::Result<String, PErr> {
        let len = if v2plus { self.u64()? } else { self.u32()? as u64 };
        if len > MAX_STRING {
            return Err(PErr::Bad(format!("string of {len} bytes")));
        }
        let b = self.take(len)?;
        Ok(String::from_utf8_lossy(b).into_owned())
    }
}

/// Byte width of a fixed-size GGUF value type, `None` for string/array/unknown.
fn fixed_size(t: u32) -> Option<u64> {
    Some(match t {
        0 | 1 | 7 => 1,
        2 | 3 => 2,
        4..=6 => 4,
        10..=12 => 8,
        _ => return None,
    })
}

fn read_scalar(c: &mut Cur, t: u32) -> std::result::Result<GgufValue, PErr> {
    Ok(match t {
        0 => GgufValue::U8(c.u8()?),
        1 => GgufValue::I8(c.u8()? as i8),
        2 => GgufValue::U16(c.u16()?),
        3 => GgufValue::I16(c.u16()? as i16),
        4 => GgufValue::U32(c.u32()?),
        5 => GgufValue::I32(c.u32()? as i32),
        6 => GgufValue::F32(f32::from_bits(c.u32()?)),
        7 => GgufValue::Bool(c.u8()? != 0),
        10 => GgufValue::U64(c.u64()?),
        11 => GgufValue::I64(c.u64()? as i64),
        12 => GgufValue::F64(f64::from_bits(c.u64()?)),
        other => return Err(PErr::Bad(format!("unknown value type {other}"))),
    })
}

fn read_value(c: &mut Cur, t: u32, depth: u32) -> std::result::Result<GgufValue, PErr> {
    match t {
        8 => Ok(GgufValue::Str(c.string(true)?)),
        9 => {
            if depth >= 4 {
                return Err(PErr::Bad("arrays nested too deep".into()));
            }
            let et = c.u32()?;
            let len = c.u64()?;
            if len > (1u64 << 36) {
                return Err(PErr::Bad(format!("array of {len} elements")));
            }
            if let Some(sz) = fixed_size(et) {
                if len <= KEEP_NUMERIC_ARRAY {
                    let mut values = Vec::with_capacity(len as usize);
                    for _ in 0..len {
                        values.push(read_scalar(c, et)?);
                    }
                    Ok(GgufValue::Array(GgufArray { elem_type: et, len, values, truncated: false }))
                } else {
                    c.take(len.checked_mul(sz).ok_or_else(|| PErr::Bad("array size overflow".into()))?)?;
                    Ok(GgufValue::Array(GgufArray { elem_type: et, len, values: vec![], truncated: true }))
                }
            } else if et == 8 || et == 9 {
                let keep = len <= KEEP_OTHER_ARRAY;
                let mut values = Vec::new();
                for _ in 0..len {
                    let v = read_value(c, et, depth + 1)?;
                    if keep {
                        values.push(v);
                    }
                }
                Ok(GgufValue::Array(GgufArray { elem_type: et, len, values, truncated: !keep }))
            } else {
                Err(PErr::Bad(format!("unknown array element type {et}")))
            }
        }
        other => read_scalar(c, other),
    }
}

/// (name, elements per block, bytes per block) of a ggml tensor type.
pub fn ggml_type_info(id: u32) -> Option<(&'static str, u64, u64)> {
    Some(match id {
        0 => ("F32", 1, 4),
        1 => ("F16", 1, 2),
        2 => ("Q4_0", 32, 18),
        3 => ("Q4_1", 32, 20),
        6 => ("Q5_0", 32, 22),
        7 => ("Q5_1", 32, 24),
        8 => ("Q8_0", 32, 34),
        9 => ("Q8_1", 32, 36),
        10 => ("Q2_K", 256, 84),
        11 => ("Q3_K", 256, 110),
        12 => ("Q4_K", 256, 144),
        13 => ("Q5_K", 256, 176),
        14 => ("Q6_K", 256, 210),
        15 => ("Q8_K", 256, 292),
        16 => ("IQ2_XXS", 256, 66),
        17 => ("IQ2_XS", 256, 74),
        18 => ("IQ3_XXS", 256, 98),
        19 => ("IQ1_S", 256, 50),
        20 => ("IQ4_NL", 32, 18),
        21 => ("IQ3_S", 256, 110),
        22 => ("IQ2_S", 256, 82),
        23 => ("IQ4_XS", 256, 136),
        24 => ("I8", 1, 1),
        25 => ("I16", 1, 2),
        26 => ("I32", 1, 4),
        27 => ("I64", 1, 8),
        28 => ("F64", 1, 8),
        29 => ("IQ1_M", 256, 56),
        30 => ("BF16", 1, 2),
        34 => ("TQ1_0", 256, 54),
        35 => ("TQ2_0", 256, 66),
        39 => ("MXFP4", 32, 17),
        40 => ("NVFP4", 64, 36),
        _ => return None,
    })
}

pub fn ggml_type_name(id: u32) -> String {
    ggml_type_info(id).map(|(n, _, _)| n.to_string()).unwrap_or_else(|| format!("type{id}"))
}

/// Name of a `general.file_type` value (llama.cpp `llama_ftype`).
pub fn file_type_name(id: u64) -> String {
    match id {
        0 => "ALL_F32",
        1 => "F16",
        2 => "Q4_0",
        3 => "Q4_1",
        7 => "Q8_0",
        8 => "Q5_0",
        9 => "Q5_1",
        10 => "Q2_K",
        11 => "Q3_K_S",
        12 => "Q3_K_M",
        13 => "Q3_K_L",
        14 => "Q4_K_S",
        15 => "Q4_K_M",
        16 => "Q5_K_S",
        17 => "Q5_K_M",
        18 => "Q6_K",
        19 => "IQ2_XXS",
        20 => "IQ2_XS",
        21 => "Q2_K_S",
        22 => "IQ3_XS",
        23 => "IQ3_XXS",
        24 => "IQ1_S",
        25 => "IQ4_NL",
        26 => "IQ3_S",
        27 => "IQ3_M",
        28 => "IQ2_S",
        29 => "IQ2_M",
        30 => "IQ4_XS",
        31 => "IQ1_M",
        32 => "BF16",
        36 => "TQ1_0",
        37 => "TQ2_0",
        38 => "MXFP4_MOE",
        other => return format!("ftype{other}"),
    }
    .to_string()
}

fn tensor_bytes(ty: u32, n_elements: u64) -> Option<u64> {
    let (_, block, bytes) = ggml_type_info(ty)?;
    Some(n_elements.div_ceil(block).saturating_mul(bytes))
}

fn parse_inner(buf: &[u8], file_size: Option<u64>, mode: ParseMode) -> std::result::Result<GgufHeader, PErr> {
    let mut c = Cur { buf, pos: 0 };
    let magic = c.take(4)?;
    if magic != MAGIC {
        return Err(PErr::Bad(format!("not a GGUF file (magic {:02x?})", magic)));
    }
    let version = c.u32()?;
    if version == 0 || version > 0xFFFF {
        return Err(PErr::Bad(format!(
            "unsupported GGUF version field {version:#x} (big-endian files are not supported)"
        )));
    }
    if version == 1 {
        return Err(PErr::Bad("GGUF version 1 is obsolete and not supported".into()));
    }
    if version > 3 {
        return Err(PErr::Bad(format!("GGUF version {version} is newer than this reader knows (2 and 3)")));
    }
    let tensor_count = c.u64()?;
    let kv_count = c.u64()?;
    if tensor_count > MAX_COUNT || kv_count > MAX_COUNT {
        return Err(PErr::Bad(format!("implausible counts: {tensor_count} tensors, {kv_count} metadata entries")));
    }
    let mut metadata = Vec::with_capacity(kv_count as usize);
    for _ in 0..kv_count {
        let key = c.string(true)?;
        let t = c.u32()?;
        if mode != ParseMode::Full && t == 9 && key.starts_with("tokenizer.") && (mode == ParseMode::Meta && arch_known(&metadata) || meta_complete(&metadata)) {
            // Peek at the array header (element type, length). A large table is where a quick read stops.
            let save = c.pos;
            let et = c.u32()?;
            let len = c.u64()?;
            if len > KEEP_OTHER_ARRAY {
                metadata.push((key, GgufValue::Array(GgufArray { elem_type: et, len, values: vec![], truncated: true })));
                return Ok(GgufHeader {
                    version,
                    tensor_count,
                    kv_count,
                    metadata,
                    tensors: vec![],
                    alignment: DEFAULT_ALIGNMENT,
                    header_len: c.pos as u64,
                    data_offset: 0,
                    partial: true,
                });
            }
            c.pos = save;
        }
        let v = read_value(&mut c, t, 0)?;
        metadata.push((key, v));
    }
    if mode != ParseMode::Full {
        return Ok(GgufHeader { version, tensor_count, kv_count, metadata, tensors: vec![], alignment: DEFAULT_ALIGNMENT, header_len: c.pos as u64, data_offset: 0, partial: true });
    }
    let alignment = metadata
        .iter()
        .find(|(k, _)| k == "general.alignment")
        .and_then(|(_, v)| v.as_u64())
        .filter(|a| *a > 0 && a.is_power_of_two())
        .unwrap_or(DEFAULT_ALIGNMENT);

    let mut tensors = Vec::with_capacity(tensor_count as usize);
    for _ in 0..tensor_count {
        let name = c.string(true)?;
        let n_dims = c.u32()?;
        if n_dims > 8 {
            return Err(PErr::Bad(format!("tensor {name:?} has {n_dims} dimensions")));
        }
        let mut dims = Vec::with_capacity(n_dims as usize);
        for _ in 0..n_dims {
            dims.push(c.u64()?);
        }
        let ggml_type = c.u32()?;
        let offset = c.u64()?;
        let n_elements = dims.iter().fold(1u64, |a, d| a.saturating_mul(*d));
        let (n_bytes, size_exact) = match tensor_bytes(ggml_type, n_elements) {
            Some(b) => (b, true),
            None => (0, false),
        };
        tensors.push(TensorInfo { name, dims, ggml_type, offset, n_elements, n_bytes, size_exact });
    }
    let header_len = c.pos as u64;
    let data_offset = header_len.div_ceil(alignment) * alignment;

    // Unknown ggml types: take the size from the distance to the next tensor (or the end of the file).
    if tensors.iter().any(|t| !t.size_exact) {
        let mut offs: Vec<u64> = tensors.iter().map(|t| t.offset).collect();
        offs.sort_unstable();
        let end = file_size.map(|f| f.saturating_sub(data_offset));
        for t in tensors.iter_mut().filter(|t| !t.size_exact) {
            let next = offs.iter().copied().find(|o| *o > t.offset).or(end);
            if let Some(n) = next {
                t.n_bytes = n.saturating_sub(t.offset);
            }
        }
    }
    Ok(GgufHeader { version, tensor_count, kv_count, metadata, tensors, alignment, header_len, data_offset, partial: false })
}

/// Parse a GGUF header from a prefix of the file. `file_size` (if known) only improves the size of
/// tensors with unknown ggml types.
pub fn parse_header(buf: &[u8], file_size: Option<u64>) -> Result<ParseOutcome> {
    parse_header_mode(buf, file_size, ParseMode::Full)
}

/// Like [`parse_header`], with a choice of how much to parse (see [`ParseMode`]).
pub fn parse_header_mode(buf: &[u8], file_size: Option<u64>, mode: ParseMode) -> Result<ParseOutcome> {
    match parse_inner(buf, file_size, mode) {
        Ok(h) => Ok(ParseOutcome::Done(h)),
        Err(PErr::Short(n)) => Ok(ParseOutcome::NeedMore(n)),
        Err(PErr::Bad(m)) => Err(HubError::Gguf(m)),
    }
}

/// Per-type totals over the tensors of one file.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct TypeStat {
    pub tensors: u64,
    pub params: u64,
    pub bytes: u64,
}

impl GgufHeader {
    pub fn get(&self, key: &str) -> Option<&GgufValue> {
        self.metadata.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(|v| v.as_str())
    }
    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(|v| v.as_u64())
    }
    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.get(key).and_then(|v| v.as_f64())
    }
    pub fn architecture(&self) -> Option<&str> {
        self.get_str("general.architecture")
    }
    /// `{architecture}.{suffix}`
    pub fn arch_key(&self, suffix: &str) -> Option<&GgufValue> {
        let a = self.architecture()?;
        self.get(&format!("{a}.{suffix}"))
    }
    pub fn arch_u64(&self, suffix: &str) -> Option<u64> {
        self.arch_key(suffix).and_then(|v| v.as_u64())
    }
    pub fn arch_f64(&self, suffix: &str) -> Option<f64> {
        self.arch_key(suffix).and_then(|v| v.as_f64())
    }

    /// A per-layer value: a scalar is repeated, an array of `n_layer` entries is used as is.
    /// Arrays with another length (and truncated arrays) give `None`.
    pub fn arch_per_layer(&self, suffix: &str, n_layer: u64) -> Option<Vec<u64>> {
        match self.arch_key(suffix)? {
            GgufValue::Array(a) => {
                if a.truncated || a.len != n_layer {
                    return None;
                }
                a.values.iter().map(|v| v.as_u64()).collect()
            }
            v => v.as_u64().map(|x| vec![x; n_layer as usize]),
        }
    }

    /// Largest value of a scalar-or-array key (for a single summary number).
    pub fn arch_max(&self, suffix: &str) -> Option<u64> {
        match self.arch_key(suffix)? {
            GgufValue::Array(a) => a.values.iter().filter_map(|v| v.as_u64()).max(),
            v => v.as_u64(),
        }
    }

    pub fn array_len(&self, key: &str) -> Option<u64> {
        self.get(key).and_then(|v| v.as_array()).map(|a| a.len)
    }

    pub fn tensor_bytes_total(&self) -> u64 {
        self.tensors.iter().map(|t| t.n_bytes).sum()
    }

    pub fn tensor_params_total(&self) -> u64 {
        self.tensors.iter().map(|t| t.n_elements).sum()
    }

    pub fn type_histogram(&self) -> BTreeMap<String, TypeStat> {
        let mut m: BTreeMap<String, TypeStat> = BTreeMap::new();
        for t in &self.tensors {
            let e = m.entry(t.type_name()).or_default();
            e.tensors += 1;
            e.params += t.n_elements;
            e.bytes += t.n_bytes;
        }
        m
    }

    /// Metadata for a report: everything except the tokenizer tables, long arrays reduced to their length.
    pub fn metadata_excerpt(&self) -> BTreeMap<String, Value> {
        self.metadata
            .iter()
            .filter(|(k, _)| k != "tokenizer.chat_template" && !k.starts_with("tokenizer.ggml.") || k == "tokenizer.ggml.model" || k == "tokenizer.ggml.pre")
            .map(|(k, v)| (k.clone(), v.to_json()))
            .collect()
    }
}

/// Builder for synthetic GGUF bytes. Used by the tests of this crate and by offline fixtures.
pub mod builder {
    use super::*;

    pub enum V {
        U8(u8),
        U32(u32),
        I32(i32),
        U64(u64),
        F32(f32),
        Bool(bool),
        Str(String),
        ArrU32(Vec<u32>),
        ArrBool(Vec<bool>),
        ArrStr(Vec<String>),
        ArrF32(Vec<f32>),
    }

    #[derive(Default)]
    pub struct GgufBuilder {
        pub version: u32,
        kvs: Vec<(String, V)>,
        tensors: Vec<(String, Vec<u64>, u32)>,
    }

    fn put_str(out: &mut Vec<u8>, s: &str) {
        out.extend_from_slice(&(s.len() as u64).to_le_bytes());
        out.extend_from_slice(s.as_bytes());
    }

    impl GgufBuilder {
        pub fn new() -> Self {
            GgufBuilder { version: 3, ..Default::default() }
        }
        pub fn kv(mut self, k: &str, v: V) -> Self {
            self.kvs.push((k.to_string(), v));
            self
        }
        pub fn tensor(mut self, name: &str, dims: &[u64], ggml_type: u32) -> Self {
            self.tensors.push((name.to_string(), dims.to_vec(), ggml_type));
            self
        }

        /// Header bytes only (what a Range read of the start of a real file would return), followed by `pad` zero
        /// bytes standing in for tensor data.
        pub fn build(&self, pad: usize) -> Vec<u8> {
            let mut o = Vec::new();
            o.extend_from_slice(MAGIC);
            o.extend_from_slice(&self.version.to_le_bytes());
            o.extend_from_slice(&(self.tensors.len() as u64).to_le_bytes());
            o.extend_from_slice(&(self.kvs.len() as u64).to_le_bytes());
            for (k, v) in &self.kvs {
                put_str(&mut o, k);
                match v {
                    V::U8(x) => {
                        o.extend_from_slice(&0u32.to_le_bytes());
                        o.push(*x);
                    }
                    V::U32(x) => {
                        o.extend_from_slice(&4u32.to_le_bytes());
                        o.extend_from_slice(&x.to_le_bytes());
                    }
                    V::I32(x) => {
                        o.extend_from_slice(&5u32.to_le_bytes());
                        o.extend_from_slice(&x.to_le_bytes());
                    }
                    V::F32(x) => {
                        o.extend_from_slice(&6u32.to_le_bytes());
                        o.extend_from_slice(&x.to_le_bytes());
                    }
                    V::Bool(x) => {
                        o.extend_from_slice(&7u32.to_le_bytes());
                        o.push(*x as u8);
                    }
                    V::Str(s) => {
                        o.extend_from_slice(&8u32.to_le_bytes());
                        put_str(&mut o, s);
                    }
                    V::U64(x) => {
                        o.extend_from_slice(&10u32.to_le_bytes());
                        o.extend_from_slice(&x.to_le_bytes());
                    }
                    V::ArrU32(xs) => {
                        o.extend_from_slice(&9u32.to_le_bytes());
                        o.extend_from_slice(&4u32.to_le_bytes());
                        o.extend_from_slice(&(xs.len() as u64).to_le_bytes());
                        for x in xs {
                            o.extend_from_slice(&x.to_le_bytes());
                        }
                    }
                    V::ArrF32(xs) => {
                        o.extend_from_slice(&9u32.to_le_bytes());
                        o.extend_from_slice(&6u32.to_le_bytes());
                        o.extend_from_slice(&(xs.len() as u64).to_le_bytes());
                        for x in xs {
                            o.extend_from_slice(&x.to_le_bytes());
                        }
                    }
                    V::ArrBool(xs) => {
                        o.extend_from_slice(&9u32.to_le_bytes());
                        o.extend_from_slice(&7u32.to_le_bytes());
                        o.extend_from_slice(&(xs.len() as u64).to_le_bytes());
                        for x in xs {
                            o.push(*x as u8);
                        }
                    }
                    V::ArrStr(xs) => {
                        o.extend_from_slice(&9u32.to_le_bytes());
                        o.extend_from_slice(&8u32.to_le_bytes());
                        o.extend_from_slice(&(xs.len() as u64).to_le_bytes());
                        for x in xs {
                            put_str(&mut o, x);
                        }
                    }
                }
            }
            let mut offset = 0u64;
            for (name, dims, ty) in &self.tensors {
                put_str(&mut o, name);
                o.extend_from_slice(&(dims.len() as u32).to_le_bytes());
                for d in dims {
                    o.extend_from_slice(&d.to_le_bytes());
                }
                o.extend_from_slice(&ty.to_le_bytes());
                o.extend_from_slice(&offset.to_le_bytes());
                let n: u64 = dims.iter().product();
                offset += tensor_bytes(*ty, n).unwrap_or(0).div_ceil(32) * 32;
            }
            o.resize(o.len().div_ceil(32) * 32 + pad, 0);
            o
        }
    }
}

#[cfg(test)]
mod tests {
    use super::builder::*;
    use super::*;

    fn sample() -> GgufBuilder {
        GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("general.name", V::Str("tiny".into()))
            .kv("general.file_type", V::U32(15))
            .kv("llama.block_count", V::U32(4))
            .kv("llama.embedding_length", V::U32(64))
            .kv("llama.attention.head_count", V::U32(8))
            .kv("llama.attention.head_count_kv", V::ArrU32(vec![2, 2, 2, 2]))
            .kv("llama.rope.freq_base", V::F32(10000.0))
            .kv("flags", V::ArrBool(vec![true, false, true]))
            .kv("tokenizer.ggml.tokens", V::ArrStr((0..500).map(|i| format!("tok{i}")).collect()))
            .kv("tokenizer.chat_template", V::Str("{{ x }}".into()))
            .kv("big.u64", V::U64(u64::MAX))
            .kv("neg", V::I32(-3))
            .tensor("token_embd.weight", &[64, 100], 12)
            .tensor("blk.0.attn_q.weight", &[64, 64], 14)
            .tensor("output_norm.weight", &[64], 0)
    }

    #[test]
    fn parses_all_value_kinds_and_tensors() {
        let bytes = sample().build(0);
        let ParseOutcome::Done(h) = parse_header(&bytes, None).unwrap() else { panic!("need more") };
        assert_eq!(h.version, 3);
        assert_eq!(h.kv_count, 13);
        assert_eq!(h.architecture(), Some("llama"));
        assert_eq!(h.arch_u64("block_count"), Some(4));
        assert_eq!(h.get_f64("llama.rope.freq_base"), Some(10000.0));
        assert_eq!(h.get_u64("big.u64"), Some(u64::MAX));
        assert_eq!(h.get("neg"), Some(&GgufValue::I32(-3)));
        assert_eq!(h.get_u64("neg"), None);
        assert_eq!(h.arch_per_layer("attention.head_count_kv", 4), Some(vec![2, 2, 2, 2]));
        assert_eq!(h.arch_per_layer("attention.head_count", 4), Some(vec![8, 8, 8, 8]));
        assert_eq!(h.arch_per_layer("attention.head_count_kv", 5), None);
        assert_eq!(h.array_len("tokenizer.ggml.tokens"), Some(500));
        let flags = h.get("flags").unwrap().as_array().unwrap();
        assert_eq!(flags.values, vec![GgufValue::Bool(true), GgufValue::Bool(false), GgufValue::Bool(true)]);
        assert_eq!(h.tensors.len(), 3);
        let q = &h.tensors[1];
        assert_eq!((q.name.as_str(), q.n_elements, q.n_bytes), ("blk.0.attn_q.weight", 4096, 4096 / 256 * 210));
        assert_eq!(h.tensors[0].n_bytes, 6400 / 256 * 144);
        assert_eq!(h.tensors[2].n_bytes, 64 * 4);
        assert_eq!(h.data_offset % 32, 0);
        assert!(h.data_offset >= h.header_len);
        // the vocabulary is not kept, the chat template is not in the excerpt
        let ex = h.metadata_excerpt();
        assert!(!ex.contains_key("tokenizer.ggml.tokens"));
        assert!(!ex.contains_key("tokenizer.chat_template"));
        assert_eq!(ex["general.name"], serde_json::json!("tiny"));
    }

    #[test]
    fn every_truncation_asks_for_more_and_the_hint_is_a_lower_bound() {
        let bytes = sample().build(0);
        let full = match parse_header(&bytes, None).unwrap() {
            ParseOutcome::Done(h) => h.header_len as usize,
            _ => panic!(),
        };
        for cut in 0..full {
            match parse_header(&bytes[..cut], None).unwrap() {
                ParseOutcome::NeedMore(n) => {
                    assert!(n as usize > cut, "hint {n} must exceed prefix {cut}");
                    assert!(n as usize <= full, "hint {n} must not exceed the real header {full}");
                }
                ParseOutcome::Done(_) => panic!("parsed from {cut} < {full} bytes"),
            }
        }
        assert!(matches!(parse_header(&bytes[..full], None).unwrap(), ParseOutcome::Done(_)));
    }

    #[test]
    fn rejects_bad_magic_and_versions() {
        assert!(parse_header(b"GGML\x03\0\0\0", None).is_err());
        let mut b = sample().build(0);
        b[4..8].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse_header(&b, None).unwrap_err().to_string().contains("obsolete"));
        b[4..8].copy_from_slice(&0x0300_0000u32.to_le_bytes());
        assert!(parse_header(&b, None).unwrap_err().to_string().contains("big-endian"));
        b[4..8].copy_from_slice(&9u32.to_le_bytes());
        assert!(parse_header(&b, None).is_err());
    }

    #[test]
    fn version_2_is_accepted() {
        let mut g = sample();
        g.version = 3;
        let mut b = g.build(0);
        b[4..8].copy_from_slice(&2u32.to_le_bytes());
        assert!(matches!(parse_header(&b, None).unwrap(), ParseOutcome::Done(h) if h.version == 2));
    }

    #[test]
    fn unknown_tensor_type_takes_size_from_offsets() {
        // type 999 is unknown; builder writes offset deltas of 0 for it, so build by hand-patching the type of the last tensor
        let g = GgufBuilder::new()
            .kv("general.architecture", V::Str("x".into()))
            .tensor("a", &[32], 0)
            .tensor("b", &[32], 999);
        let bytes = g.build(0);
        let ParseOutcome::Done(h) = parse_header(&bytes, Some(10_000)).unwrap() else { panic!() };
        assert!(h.tensors[0].size_exact);
        let b = &h.tensors[1];
        assert!(!b.size_exact);
        assert_eq!(b.type_name(), "type999");
        assert_eq!(b.n_bytes, 10_000 - h.data_offset - b.offset);
    }

    #[test]
    fn alignment_key_is_used() {
        let g = GgufBuilder::new().kv("general.architecture", V::Str("x".into())).kv("general.alignment", V::U32(64));
        let ParseOutcome::Done(h) = parse_header(&g.build(0), None).unwrap() else { panic!() };
        assert_eq!(h.alignment, 64);
        assert_eq!(h.data_offset % 64, 0);
    }

    #[test]
    fn type_histogram_and_names() {
        let ParseOutcome::Done(h) = parse_header(&sample().build(0), None).unwrap() else { panic!() };
        let hist = h.type_histogram();
        assert_eq!(hist["Q4_K"].tensors, 1);
        assert_eq!(hist["Q6_K"].params, 4096);
        assert_eq!(hist["F32"].bytes, 256);
        assert_eq!(file_type_name(15), "Q4_K_M");
        assert_eq!(file_type_name(999), "ftype999");
        assert_eq!(ggml_type_name(39), "MXFP4");
    }


    fn tok_after_meta() -> GgufBuilder {
        GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(4))
            .kv("llama.embedding_length", V::U32(64))
            .kv("llama.context_length", V::U32(2048))
            .kv("tokenizer.ggml.tokens", V::ArrStr((0..500).map(|i| format!("tok{i}")).collect()))
            .kv("general.file_type", V::U32(15))
            .tensor("token_embd.weight", &[64, 100], 12)
    }

    #[test]
    fn meta_mode_stops_at_the_tokenizer_once_the_shape_keys_are_in() {
        let bytes = tok_after_meta().build(0);
        let ParseOutcome::Done(h) = parse_header_mode(&bytes, None, ParseMode::Meta).unwrap() else { panic!() };
        assert!(h.partial && h.tensors.is_empty());
        assert_eq!(h.arch_u64("block_count"), Some(4));
        assert_eq!(h.array_len("tokenizer.ggml.tokens"), Some(500));
        // file_type is behind the tokenizer: quick mode does not see it
        assert_eq!(h.get_u64("general.file_type"), None);
        // the prefix it needs is far shorter than the whole header, and nothing past the array head is asked for
        let full = match parse_header(&bytes, None).unwrap() {
            ParseOutcome::Done(h) => h.header_len,
            _ => panic!(),
        };
        assert!(h.header_len + 3000 < full, "quick {} vs full {}", h.header_len, full);
        let cut = h.header_len as usize;
        assert!(matches!(parse_header_mode(&bytes[..cut], None, ParseMode::Meta).unwrap(), ParseOutcome::Done(_)));
        // the full parse of the same prefix still needs more bytes
        assert!(matches!(parse_header(&bytes[..cut], None).unwrap(), ParseOutcome::NeedMore(_)));
    }

    #[test]
    fn meta_through_mode_reads_through_a_tokenizer_that_comes_first() {
        let g = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("tokenizer.ggml.tokens", V::ArrStr((0..500).map(|i| format!("tok{i}")).collect()))
            .kv("llama.block_count", V::U32(4))
            .kv("llama.embedding_length", V::U32(64))
            .kv("llama.context_length", V::U32(2048))
            .tensor("token_embd.weight", &[64, 100], 12);
        let bytes = g.build(0);
        let ParseOutcome::Done(first) = parse_header_mode(&bytes, None, ParseMode::Meta).unwrap() else { panic!() };
        assert_eq!(first.arch_u64("block_count"), None, "Meta stops at the tokenizer");
        let ParseOutcome::Done(h) = parse_header_mode(&bytes, None, ParseMode::MetaThrough).unwrap() else { panic!() };
        // read through the tokenizer (the shape keys come after it), but the tensor infos are still skipped
        assert!(h.partial && h.tensors.is_empty());
        assert_eq!(h.arch_u64("context_length"), Some(2048));
        assert_eq!(h.array_len("tokenizer.ggml.tokens"), Some(500));
    }

    #[test]
    fn meta_mode_does_not_read_through_a_tokenizer_of_a_model_without_the_usual_keys() {
        // a speech model: its own keys, no block_count, then a big tokenizer table
        let g = GgufBuilder::new()
            .kv("general.architecture", V::Str("tts".into()))
            .kv("tts.sample_rate", V::U32(24000))
            .kv("tokenizer.ggml.tokens", V::ArrStr((0..500).map(|i| format!("tok{i}")).collect()))
            .kv("general.name", V::Str("x".into()));
        let bytes = g.build(0);
        let ParseOutcome::Done(h) = parse_header_mode(&bytes, None, ParseMode::Meta).unwrap() else { panic!() };
        assert!(h.partial);
        assert_eq!(h.arch_u64("block_count"), None);
        assert_eq!(h.get_str("general.name"), None, "stopped at the tokenizer");
    }

    #[test]
    fn meta_mode_keeps_small_tokenizer_arrays_and_matches_full_mode_on_metadata() {
        let g = GgufBuilder::new()
            .kv("general.architecture", V::Str("llama".into()))
            .kv("llama.block_count", V::U32(4))
            .kv("llama.embedding_length", V::U32(64))
            .kv("llama.context_length", V::U32(2048))
            .kv("tokenizer.ggml.token_type", V::ArrU32(vec![1, 2, 3]))
            .kv("general.file_type", V::U32(7));
        let b = g.build(0);
        let ParseOutcome::Done(q) = parse_header_mode(&b, None, ParseMode::Meta).unwrap() else { panic!() };
        let ParseOutcome::Done(f) = parse_header(&b, None).unwrap() else { panic!() };
        assert!(q.partial && q.tensors.is_empty());
        assert_eq!(q.metadata, f.metadata);
    }
    #[test]
    fn huge_numeric_array_is_skipped_but_needs_its_bytes() {
        let g = GgufBuilder::new().kv("general.architecture", V::Str("x".into())).kv("scores", V::ArrF32(vec![0.5; 10_000]));
        let bytes = g.build(0);
        let ParseOutcome::Done(h) = parse_header(&bytes, None).unwrap() else { panic!() };
        let a = h.get("scores").unwrap().as_array().unwrap();
        assert!(a.truncated && a.len == 10_000);
        // cut inside the array: asks for the rest in one go
        let cut = bytes.len() - 1000;
        match parse_header(&bytes[..cut], None).unwrap() {
            ParseOutcome::NeedMore(n) => assert!(n as usize > cut),
            _ => panic!(),
        }
    }
}
