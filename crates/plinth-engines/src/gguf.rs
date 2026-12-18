//! A small GGUF header reader: just enough for launch decisions.
//!
//! Reads only the header (metadata key/values and tensor names), never tensor data. The hub crate
//! owns the full, range-based reader for remote files; this one reads local files so an engine can
//! pick sensible flags (context cap, MoE, per-layer embedding tensors) without depending on it.

use std::fs::File;
use std::io::{BufReader, Read, Seek};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::error::{Error, IoContext, Result};

/// The version of this reader as part of a Basalt pack's identity (a conversion step that plans with the tensor table names it).
pub const READER_VERSION: u32 = 1;

/// A digest of this file's code, the tests after `#[cfg(test)]` left out. The requantize and drafter steps plan with the tensor table
/// read here (where a tensor's bytes start, its type, its shape), so a change to this reader can change the pack they make: the
/// digest is part of the pack identity, next to the digests of those two steps' own code.
pub fn code_digest() -> &'static str {
    static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIGEST.get_or_init(|| crate::basalt::source_digest(include_str!("gguf.rs")))
}

/// What a Basalt pack's identity says about this reader: its version and the digest of its code. The requantize and drafter steps
/// add it to their sources, so a pack planned with another reader is another pack.
pub fn identity_text_with(code: &str) -> String {
    format!("plinth-gguf reader {READER_VERSION} code {code}")
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct GgufFacts {
    pub version: u32,
    pub architecture: Option<String>,
    /// `general.type`: `model` for a model, `adapter` for a LoRA adapter (issue #81). Absent in most
    /// model files, which are models by having no type at all.
    pub general_type: Option<String>,
    pub name: Option<String>,
    pub block_count: Option<u64>,
    /// `<arch>.full_attention_interval`: every this many layers one is a full-attention layer (qwen4exp: 4).
    pub full_attention_interval: Option<u64>,
    /// `<arch>.nextn_predict_layers`: layers at the end of `block_count` that are next-token (MTP) layers.
    pub nextn_predict_layers: Option<u64>,
    pub context_length: Option<u64>,
    pub embedding_length: Option<u64>,
    pub expert_count: Option<u64>,
    pub expert_used_count: Option<u64>,
    pub file_type: Option<u64>,
    pub has_chat_template: bool,
    /// `split.count` when the file is one part of a split model.
    pub split_count: Option<u64>,
    pub split_no: Option<u64>,
    pub tensor_count: u64,
    /// The tensor named exactly `per_layer_token_embd.weight` is present (huge embedding table that belongs in RAM). A tensor whose name only starts the same way is not it.
    pub has_per_layer_token_embd: bool,
    pub head_count: Option<u64>,
    pub head_count_kv: Option<u64>,
    pub key_length: Option<u64>,
    /// Bytes of tensor data (file size minus header).
    pub data_bytes: u64,
    /// Bytes of the `per_layer_token_embd.weight` tensor (0 when absent).
    pub ple_bytes: u64,
    /// Bytes of the mixture-of-experts weight tensors (*_exps*).
    pub expert_bytes: u64,
    /// `general.?` metadata the header carries about being able to see: `<arch>.vision.*` or
    /// `*.image.*` keys, or a `clip.*` key of a projector file, whose whole job is turning pictures
    /// into tokens. What a text model carries is none of these; what a vision model carries is at
    /// least one, and [`crate::vision::multimodal_state`] reads the answer from here.
    pub declares_vision: bool,
}

impl GgufFacts {
    pub fn is_moe(&self) -> bool {
        self.expert_count.unwrap_or(0) > 1
    }
}

/// One metadata string may be this long. One value with the hub readers (`plinth_hub::remote::GGUF_WINDOW_CAP` and
/// `plinth_hub::gguf`'s own cap): a smaller value here refused files the hub had already offered.
const MAX_STRING: u64 = 256 << 20;
const MAX_TENSORS: u64 = 1_000_000;

struct R<'a> {
    inner: BufReader<File>,
    path: &'a Path,
}

impl R<'_> {
    fn bad(&self, reason: impl Into<String>) -> Error {
        Error::NotGguf { path: self.path.to_path_buf(), reason: reason.into() }
    }
    fn exact(&mut self, buf: &mut [u8]) -> Result<()> {
        self.inner.read_exact(buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                self.bad("the file ends inside the header")
            } else {
                Error::Io { path: self.path.to_path_buf(), source: e }
            }
        })
    }
    fn u8(&mut self) -> Result<u8> {
        let mut b = [0u8; 1];
        self.exact(&mut b)?;
        Ok(b[0])
    }
    fn u32(&mut self) -> Result<u32> {
        let mut b = [0u8; 4];
        self.exact(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn u64(&mut self) -> Result<u64> {
        let mut b = [0u8; 8];
        self.exact(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    fn skip(&mut self, n: u64) -> Result<()> {
        let n = i64::try_from(n).map_err(|_| self.bad("implausible length in header"))?;
        self.inner.seek_relative(n).at(self.path)
    }
    fn string(&mut self) -> Result<String> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return Err(self.bad("implausibly long string in header"));
        }
        let mut b = vec![0u8; len as usize];
        self.exact(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    fn skip_string(&mut self) -> Result<()> {
        let len = self.u64()?;
        self.skip(len)
    }
}

/// Fixed byte size of a scalar GGUF value type, or `None` for string/array.
fn scalar_size(t: u32) -> Option<u64> {
    match t {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

enum Value {
    Uint(u64),
    Str(String),
    Other,
}

fn read_value(r: &mut R, t: u32, want: bool) -> Result<Value> {
    match t {
        0 | 2 | 4 | 10 if want => {
            let v = match t {
                0 => u64::from(r.u8()?),
                2 => {
                    let mut b = [0u8; 2];
                    r.exact(&mut b)?;
                    u64::from(u16::from_le_bytes(b))
                }
                4 => u64::from(r.u32()?),
                _ => r.u64()?,
            };
            Ok(Value::Uint(v))
        }
        // signed ints that hold small positive counts in practice
        1 | 3 | 5 | 11 if want => {
            let v = match t {
                1 => i64::from(r.u8()? as i8),
                3 => {
                    let mut b = [0u8; 2];
                    r.exact(&mut b)?;
                    i64::from(i16::from_le_bytes(b))
                }
                5 => i64::from(r.u32()? as i32),
                _ => r.u64()? as i64,
            };
            Ok(if v >= 0 { Value::Uint(v as u64) } else { Value::Other })
        }
        8 if want => Ok(Value::Str(r.string()?)),
        8 => {
            r.skip_string()?;
            Ok(Value::Other)
        }
        9 => {
            let et = r.u32()?;
            let n = r.u64()?;
            if let Some(sz) = scalar_size(et) {
                r.skip(n.checked_mul(sz).ok_or_else(|| r.bad("array too large"))?)?;
            } else if et == 8 {
                for _ in 0..n {
                    r.skip_string()?;
                }
            } else {
                return Err(r.bad(format!("unsupported array element type {et}")));
            }
            Ok(Value::Other)
        }
        t => {
            let sz = scalar_size(t).ok_or_else(|| r.bad(format!("unknown value type {t}")))?;
            r.skip(sz)?;
            Ok(Value::Other)
        }
    }
}

/// Reads the header of one GGUF file.
pub fn read_facts(path: &Path) -> Result<GgufFacts> {
    let f = File::open(path).at(path)?;
    let mut r = R { inner: BufReader::with_capacity(1 << 20, f), path };
    let mut magic = [0u8; 4];
    r.exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(r.bad("missing the GGUF signature at the start of the file"));
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return Err(r.bad(format!("unsupported GGUF version {version}")));
    }
    let tensor_count = r.u64()?;
    let kv_count = r.u64()?;
    if tensor_count > MAX_TENSORS || kv_count > 1_000_000 {
        return Err(r.bad("implausible counts in header"));
    }
    let mut facts = GgufFacts { version, tensor_count, ..Default::default() };
    let mut alignment = 32u64;
    for _ in 0..kv_count {
        let key = r.string()?;
        let t = r.u32()?;
        let arch = facts.architecture.clone();
        let suffix = arch.as_deref().and_then(|a| key.strip_prefix(a)).and_then(|s| s.strip_prefix('.'));
        let wanted = matches!(
            key.as_str(),
            "general.architecture"
                | "general.type"
                | "general.name"
                | "general.file_type"
                | "split.count"
                | "split.no"
                | "general.alignment"
                | "tokenizer.chat_template"
        ) || matches!(
            suffix,
            Some(
                "block_count"
                    | "full_attention_interval"
                    | "nextn_predict_layers"
                    | "context_length"
                    | "embedding_length"
                    | "expert_count"
                    | "expert_used_count"
                    | "attention.head_count"
                    | "attention.head_count_kv"
                    | "attention.key_length"
            )
        );
        // A vision declaration is a key of the architecture's own `vision`/`image` family, or of a
        // projector's `clip` family; it is read for its presence only, after the value is skipped.
        let declares_vision = matches!(key.rsplit('.').nth(1), Some("vision" | "image" | "clip"));
        let v = read_value(&mut r, t, wanted)?;
        if declares_vision {
            facts.declares_vision = true;
        }
        match (key.as_str(), suffix, v) {
            ("general.architecture", _, Value::Str(s)) => facts.architecture = Some(s),
            ("general.type", _, Value::Str(s)) => facts.general_type = Some(s),
            ("general.name", _, Value::Str(s)) => facts.name = Some(s),
            ("general.file_type", _, Value::Uint(n)) => facts.file_type = Some(n),
            ("general.alignment", _, Value::Uint(n)) => alignment = n.max(1),
            ("split.count", _, Value::Uint(n)) => facts.split_count = Some(n),
            ("split.no", _, Value::Uint(n)) => facts.split_no = Some(n),
            ("tokenizer.chat_template", _, Value::Str(_)) => facts.has_chat_template = true,
            (_, Some("block_count"), Value::Uint(n)) => facts.block_count = Some(n),
            (_, Some("full_attention_interval"), Value::Uint(n)) => facts.full_attention_interval = Some(n),
            (_, Some("nextn_predict_layers"), Value::Uint(n)) => facts.nextn_predict_layers = Some(n),
            (_, Some("context_length"), Value::Uint(n)) => facts.context_length = Some(n),
            (_, Some("embedding_length"), Value::Uint(n)) => facts.embedding_length = Some(n),
            (_, Some("expert_count"), Value::Uint(n)) => facts.expert_count = Some(n),
            (_, Some("expert_used_count"), Value::Uint(n)) => facts.expert_used_count = Some(n),
            (_, Some("attention.head_count"), Value::Uint(n)) => facts.head_count = Some(n),
            (_, Some("attention.head_count_kv"), Value::Uint(n)) => facts.head_count_kv = Some(n),
            (_, Some("attention.key_length"), Value::Uint(n)) => facts.key_length = Some(n),
            _ => {}
        }
    }
    let mut tensors: Vec<(u64, bool, bool)> = Vec::new(); // (offset, is_ple, is_expert)
    for _ in 0..tensor_count {
        let name = r.string()?;
        let n_dims = r.u32()?;
        if n_dims > 8 {
            return Err(r.bad("a tensor has more than 8 dimensions"));
        }
        r.skip(u64::from(n_dims) * 8 + 4)?;
        let offset = r.u64()?;
        let ple = name == crate::qwen4::PLE_TENSOR;
        facts.has_per_layer_token_embd |= ple;
        tensors.push((offset, ple, name.contains("_exps")));
    }
    // Tensor sizes follow from the offsets: each tensor runs to the start of the next one, the
    // last runs to the end of the file.
    let header_end = r.inner.stream_position().at(path)?;
    let file_len = r.inner.get_ref().metadata().at(path)?.len();
    let data_start = header_end.div_ceil(alignment) * alignment;
    facts.data_bytes = file_len.saturating_sub(data_start);
    let mut order: Vec<usize> = (0..tensors.len()).collect();
    order.sort_by_key(|&i| tensors[i].0);
    for (k, &i) in order.iter().enumerate() {
        let end = order.get(k + 1).map_or(facts.data_bytes, |&j| tensors[j].0);
        let size = end.saturating_sub(tensors[i].0);
        if tensors[i].1 {
            facts.ple_bytes += size;
        }
        if tensors[i].2 {
            facts.expert_bytes += size;
        }
    }
    Ok(facts)
}

/// Whether `path` is a GGUF file whose header lists the tensor named exactly `tensor`.
///
/// Reads only the header (metadata and tensor names), like [`read_facts`]. A file that is not a
/// GGUF, or whose header cannot be read, is `false` (not an error): the caller words what that
/// means for the file it picked (see `crate::qwen4::validate_ple_file`).
pub fn has_tensor(path: &Path, tensor: &str) -> bool {
    let Ok(table) = read_tensor_table(path) else { return false };
    table.tensors.iter().any(|t| t.name == tensor)
}

/// One tensor of a GGUF file: where its bytes are and what type they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TensorEntry {
    pub name: String,
    /// `ne` as the file writes it: the fastest-changing dimension first.
    pub dims: Vec<u64>,
    /// The ggml type id (8 = Q8_0, 12 = Q4_K, 13 = Q5_K, 14 = Q6_K).
    pub ggml_type: u32,
    /// Offset from the start of the tensor data.
    pub offset: u64,
}

impl TensorEntry {
    pub fn elements(&self) -> u64 {
        self.dims.iter().product()
    }
}

/// The tensor directory of one GGUF file (names, shapes, types, offsets) and where its data starts. No metadata value is kept.
#[derive(Debug, Clone)]
pub struct TensorTable {
    pub data_start: u64,
    pub tensors: Vec<TensorEntry>,
}

/// Reads the tensor directory of one GGUF file (only the header; no tensor data).
pub fn read_tensor_table(path: &Path) -> Result<TensorTable> {
    let f = File::open(path).at(path)?;
    let mut r = R { inner: BufReader::with_capacity(1 << 20, f), path };
    let mut magic = [0u8; 4];
    r.exact(&mut magic)?;
    if &magic != b"GGUF" {
        return Err(r.bad("missing the GGUF signature at the start of the file"));
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return Err(r.bad(format!("unsupported GGUF version {version}")));
    }
    let tensor_count = r.u64()?;
    let kv_count = r.u64()?;
    if tensor_count > MAX_TENSORS || kv_count > 1_000_000 {
        return Err(r.bad("implausible counts in header"));
    }
    let mut alignment = 32u64;
    for _ in 0..kv_count {
        let key = r.string()?;
        let t = r.u32()?;
        let wanted = key == "general.alignment";
        if let (Value::Uint(n), true) = (read_value(&mut r, t, wanted)?, wanted) {
            alignment = n.max(1);
        }
    }
    let mut tensors = Vec::with_capacity(tensor_count as usize);
    for _ in 0..tensor_count {
        let name = r.string()?;
        let n_dims = r.u32()?;
        if n_dims == 0 || n_dims > 8 {
            return Err(r.bad("a tensor has no or more than 8 dimensions"));
        }
        let mut dims = Vec::with_capacity(n_dims as usize);
        for _ in 0..n_dims {
            dims.push(r.u64()?);
        }
        let ggml_type = r.u32()?;
        let offset = r.u64()?;
        tensors.push(TensorEntry { name, dims, ggml_type, offset });
    }
    let header_end = r.inner.stream_position().at(path)?;
    Ok(TensorTable { data_start: header_end.div_ceil(alignment) * alignment, tensors })
}

#[cfg(test)]
pub(crate) mod testutil {
    //! Builds tiny synthetic GGUF headers for tests.
    pub struct Builder {
        kv: Vec<u8>,
        kv_n: u64,
        tensors: Vec<u8>,
        tensor_n: u64,
        data_len: usize,
    }
    fn s(out: &mut Vec<u8>, v: &str) {
        out.extend((v.len() as u64).to_le_bytes());
        out.extend(v.as_bytes());
    }
    impl Builder {
        pub fn new() -> Self {
            Self { kv: vec![], kv_n: 0, tensors: vec![], tensor_n: 0, data_len: 64 }
        }
        pub fn str(mut self, k: &str, v: &str) -> Self {
            s(&mut self.kv, k);
            self.kv.extend(8u32.to_le_bytes());
            s(&mut self.kv, v);
            self.kv_n += 1;
            self
        }
        pub fn u32(mut self, k: &str, v: u32) -> Self {
            s(&mut self.kv, k);
            self.kv.extend(4u32.to_le_bytes());
            self.kv.extend(v.to_le_bytes());
            self.kv_n += 1;
            self
        }
        pub fn str_array(mut self, k: &str, items: &[&str]) -> Self {
            s(&mut self.kv, k);
            self.kv.extend(9u32.to_le_bytes());
            self.kv.extend(8u32.to_le_bytes());
            self.kv.extend((items.len() as u64).to_le_bytes());
            for i in items {
                s(&mut self.kv, i);
            }
            self.kv_n += 1;
            self
        }
        pub fn f32_array(mut self, k: &str, n: u64) -> Self {
            s(&mut self.kv, k);
            self.kv.extend(9u32.to_le_bytes());
            self.kv.extend(6u32.to_le_bytes());
            self.kv.extend(n.to_le_bytes());
            self.kv.extend(vec![0u8; (n * 4) as usize]);
            self.kv_n += 1;
            self
        }
        pub fn u32_array(mut self, k: &str, items: &[u32]) -> Self {
            s(&mut self.kv, k);
            self.kv.extend(9u32.to_le_bytes());
            self.kv.extend(4u32.to_le_bytes());
            self.kv.extend((items.len() as u64).to_le_bytes());
            for v in items {
                self.kv.extend(v.to_le_bytes());
            }
            self.kv_n += 1;
            self
        }
        pub fn f32(mut self, k: &str, v: f32) -> Self {
            s(&mut self.kv, k);
            self.kv.extend(6u32.to_le_bytes());
            self.kv.extend(v.to_le_bytes());
            self.kv_n += 1;
            self
        }
        pub fn data(mut self, n: usize) -> Self {
            self.data_len = n;
            self
        }
        pub fn tensor(self, name: &str) -> Self {
            self.tensor_at(name, 0)
        }
        pub fn tensor_at(mut self, name: &str, offset: u64) -> Self {
            s(&mut self.tensors, name);
            self.tensors.extend(2u32.to_le_bytes());
            self.tensors.extend(4u64.to_le_bytes());
            self.tensors.extend(4u64.to_le_bytes());
            self.tensors.extend(0u32.to_le_bytes());
            self.tensors.extend(offset.to_le_bytes());
            self.tensor_n += 1;
            self
        }
        /// A tensor with its own shape, ggml type and offset.
        pub fn tensor_typed(mut self, name: &str, dims: &[u64], ggml_type: u32, offset: u64) -> Self {
            s(&mut self.tensors, name);
            self.tensors.extend((dims.len() as u32).to_le_bytes());
            for d in dims {
                self.tensors.extend(d.to_le_bytes());
            }
            self.tensors.extend(ggml_type.to_le_bytes());
            self.tensors.extend(offset.to_le_bytes());
            self.tensor_n += 1;
            self
        }
        pub fn build(self) -> Vec<u8> {
            let mut out = b"GGUF".to_vec();
            out.extend(3u32.to_le_bytes());
            out.extend(self.tensor_n.to_le_bytes());
            out.extend(self.kv_n.to_le_bytes());
            out.extend(self.kv);
            out.extend(self.tensors);
            out.resize(out.len().div_ceil(32) * 32, 0);
            out.extend(vec![0u8; self.data_len]);
            out
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testutil::Builder;
    use super::*;

    #[test]
    fn reads_moe_header_and_skips_arrays() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("m.gguf");
        let bytes = Builder::new()
            .str("general.architecture", "qwen4moe")
            .str("general.name", "Tiny")
            .str_array("tokenizer.ggml.tokens", &["a", "bb", "ccc"])
            .f32_array("tokenizer.ggml.scores", 3)
            .u32("qwen4moe.block_count", 40)
            .u32("qwen4moe.context_length", 262144)
            .u32("qwen4moe.expert_count", 256)
            .u32("qwen4moe.expert_used_count", 8)
            .u32("general.file_type", 15)
            .str("tokenizer.chat_template", "{{ x }}")
            .tensor("blk.0.attn_q.weight")
            .tensor("per_layer_token_embd.weight")
            .build();
        std::fs::write(&p, bytes).unwrap();
        let f = read_facts(&p).unwrap();
        assert_eq!(f.architecture.as_deref(), Some("qwen4moe"));
        assert_eq!(f.block_count, Some(40));
        assert_eq!(f.context_length, Some(262144));
        assert_eq!(f.expert_count, Some(256));
        assert!(f.is_moe());
        assert!(f.has_chat_template);
        assert!(f.has_per_layer_token_embd);
        assert_eq!(f.tensor_count, 2);
    }

    #[test]
    fn tensor_sizes_come_from_offsets() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("s.gguf");
        let bytes = Builder::new()
            .str("general.architecture", "llama")
            .tensor_at("blk.0.ffn_up_exps.weight", 0)
            .tensor_at("per_layer_token_embd.weight", 100)
            .tensor_at("output.weight", 400)
            .data(1000)
            .build();
        std::fs::write(&p, bytes).unwrap();
        let f = read_facts(&p).unwrap();
        assert_eq!(f.data_bytes, 1000);
        assert_eq!(f.expert_bytes, 100);
        assert_eq!(f.ple_bytes, 300);
    }

    #[test]
    fn the_tensor_table_has_names_shapes_types_offsets_and_where_the_data_starts() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("t.gguf");
        let bytes = Builder::new()
            .str("general.architecture", "qwen4exp")
            .str_array("tokenizer.ggml.tokens", &["a", "bb"])
            .u32("general.alignment", 64)
            .tensor_typed("blk.16.ffn_down_exps.weight", &[512, 2048, 256], 14, 0)
            .tensor_typed("blk.16.ffn_gate_exps.weight", &[2048, 512, 256], 12, 860_160 * 256)
            .data(100)
            .build();
        std::fs::write(&p, bytes).unwrap();
        let t = read_tensor_table(&p).unwrap();
        assert_eq!(t.tensors.len(), 2);
        assert_eq!((t.tensors[0].name.as_str(), t.tensors[0].dims.clone(), t.tensors[0].ggml_type, t.tensors[0].offset), ("blk.16.ffn_down_exps.weight", vec![512, 2048, 256], 14, 0));
        assert_eq!(t.tensors[0].elements(), 512 * 2048 * 256);
        assert_eq!((t.tensors[1].ggml_type, t.tensors[1].offset), (12, 860_160 * 256));
        // the builder pads the header to 32; the file says 64, so the data starts at the next multiple of 64
        assert_eq!(t.data_start % 64, 0);
        assert!(t.data_start > 0);
    }

    #[test]
    fn rejects_non_gguf_and_truncated_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.gguf");
        std::fs::write(&p, b"not a model at all").unwrap();
        assert!(matches!(read_facts(&p), Err(Error::NotGguf { .. })));
        std::fs::write(&p, b"GGUF\x03\x00\x00\x00\x05\x00").unwrap();
        assert!(matches!(read_facts(&p), Err(Error::NotGguf { .. })));
    }
}

/// Issue #279: this reader's code is hashed into a Basalt pack's identity, because the requantize and drafter steps plan
/// with the tensor table it reads — where a tensor's bytes start, its type, its shape. Reading one more metadata key
/// cannot change a single byte of a pack those steps make, so metadata that only the screens read lives in
/// `gguf_meta.rs`, which is **not** hashed here: a change there cannot make a derived pack stale (a 34 GB
/// re-conversion for nothing), and a change to the code above these tests still does.
///
/// The guard is structural rather than a pinned digest on purpose: the digest is taken over this file's text as it is
/// checked out, so a pinned value would differ between a CRLF and an LF checkout and fail for a reason that has nothing
/// to do with the packs. What must hold is that the hashed code decides bytes only.
#[cfg(test)]
mod identity_digest {
    use super::*;

    /// The code the digest is taken over: everything before the first test module.
    fn hashed_code() -> &'static str {
        include_str!("gguf.rs").split("
#[cfg(test)]").next().expect("the code before the tests")
    }

    #[test]
    fn the_hashed_code_decides_bytes_and_metadata_reading_stays_beside_it() {
        let code = hashed_code();
        assert!(!code.contains("gguf_meta"), "metadata-only reading must stay out of the hashed code");
        assert!(!code.contains("rope_scaling"), "a key only the screens read must not enter the hashed code");
        // the identity still names this reader, and a different reader is another pack
        assert_ne!(identity_text_with("G"), identity_text_with("H"));
        assert!(identity_text_with(code_digest()).contains(code_digest()));
        // the metadata reader beside it has no digest of its own to be named by
        assert!(!include_str!("gguf_meta.rs").contains("fn code_digest"), "the metadata reader has no digest of its own to be named by");
    }
}
