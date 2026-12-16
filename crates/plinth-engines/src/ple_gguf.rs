//! The GGUF structure and content rules of the PLE table Strata reads with `--ple-gguf`.
//!
//! This reader is separate from [`crate::gguf`] on purpose: that file's code is hashed into a Basalt pack's identity
//! (`gguf::code_digest`), and this validation must not make every derived Basalt pack stale. It reads only the header
//! (metadata and tensor directory), never tensor data. The rules mirror the Strata v0.2.31 PLE contract checked in
//! `REPORT-429-HEADER.md`: GGUF v2/v3, `per_layer_token_embd.weight` with a 2-D shape and a supported PLE format,
//! `strata.ple.format`/`strata.ple.scale` for I8 tables, and a tensor range that fits the data section (a table-only file
//! must have offset 0 and fill it exactly). The model-side compatibility checks (row width and row coverage) live in
//! [`crate::qwen4`].

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

const MAX_STRING: u64 = 256 << 20;
const MAX_TENSORS: u64 = 1_000_000;
const MAX_KV: u64 = 1_000_000;
const MAX_ARRAY: u64 = 4_000_000;

#[derive(Debug, Clone)]
pub(crate) struct TensorDesc {
    pub dims: Vec<u64>,
    pub ggml_type: u32,
    pub offset: u64,
}

#[derive(Debug, Clone, Default)]
#[allow(dead_code)]
pub(crate) struct GgufLite {
    pub version: u32,
    pub architecture: Option<String>,
    pub general_type: Option<String>,
    pub alignment: u64,
    pub split_no: Option<u64>,
    pub split_count: Option<u64>,
    pub split_tensors_count: Option<u64>,
    pub embedding_length: Option<u64>,
    pub embedding_length_per_layer_input: Option<u64>,
    pub ngram_size: Option<u64>,
    pub heads_per_ngram: Option<u64>,
    pub ple_head_offsets: Option<Vec<u64>>,
    pub ple_head_vocab_sizes: Option<Vec<u64>>,
    pub ple_format: Option<String>,
    pub ple_scale: Option<f64>,
    /// Total tensor directory entries, parsed without retaining their descriptors.
    pub tensor_count: u64,
    /// How many entries were named `per_layer_token_embd.weight`.
    pub ple_tensor_count: u64,
    /// The first PLE descriptor (when present), the only tensor descriptor kept.
    pub ple_tensor: Option<TensorDesc>,
    pub header_end: u64,
    pub data_start: u64,
    pub file_len: u64,
}

impl GgufLite {
    pub(crate) fn tensor_bytes(t: &TensorDesc) -> Result<u64, String> {
        let (_, block, bytes) = plinth_hub::gguf::ggml_type_info(t.ggml_type)
            .ok_or_else(|| format!("ggml type {} is unknown", t.ggml_type))?;
        if block == 0 || t.dims.is_empty() || t.dims.iter().any(|&d| d == 0) {
            return Err("a tensor has no usable dimensions".into());
        }
        if t.dims[0] % block != 0 {
            return Err(format!(
                "its row width {} is not a whole number of {}-element blocks for ggml type {}",
                t.dims[0], block, t.ggml_type
            ));
        }
        let rows = t.dims[1..].iter().try_fold(1u64, |a, &d| a.checked_mul(d)).ok_or("tensor shape overflows")?;
        let row_blocks = t.dims[0] / block;
        row_blocks
            .checked_mul(rows)
            .and_then(|b| b.checked_mul(bytes))
            .ok_or_else(|| "the tensor byte size overflows".into())
    }
}

struct R {
    inner: BufReader<File>,
    pos: u64,
    len: u64,
    path: std::path::PathBuf,
}

impl R {
    fn bad(&self, what: impl Into<String>) -> String {
        format!("{}: {}", self.path.display(), what.into())
    }
    fn take(&mut self, n: u64, buf: &mut [u8]) -> Result<(), String> {
        if buf.len() as u64 != n {
            return Err(self.bad("internal read length"));
        }
        self.inner.read_exact(buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                self.bad("the file ends inside the header")
            } else {
                self.bad(format!("cannot read the header: {e}"))
            }
        })?;
        self.pos = self.pos.checked_add(n).ok_or_else(|| self.bad("header position overflow"))?;
        Ok(())
    }
    fn u8(&mut self) -> Result<u8, String> {
        let mut b = [0u8; 1];
        self.take(1, &mut b)?;
        Ok(b[0])
    }
    fn u16(&mut self) -> Result<u16, String> {
        let mut b = [0u8; 2];
        self.take(2, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }
    fn u32(&mut self) -> Result<u32, String> {
        let mut b = [0u8; 4];
        self.take(4, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn u64(&mut self) -> Result<u64, String> {
        let mut b = [0u8; 8];
        self.take(8, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    fn skip(&mut self, n: u64) -> Result<(), String> {
        let next = self.pos.checked_add(n).ok_or_else(|| self.bad("implausible length in header"))?;
        if next > self.len {
            return Err(self.bad("the file ends inside the header"));
        }
        let step = i64::try_from(n).map_err(|_| self.bad("implausible length in header"))?;
        self.inner.seek_relative(step).map_err(|e| self.bad(format!("cannot seek in the header: {e}")))?;
        self.pos = next;
        Ok(())
    }
    fn string(&mut self) -> Result<String, String> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return Err(self.bad("implausibly long string in header"));
        }
        let mut b = vec![0u8; len as usize];
        self.take(len, &mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    /// Consume a length-prefixed string and test whether it equals the ASCII `expected` without
    /// retaining the bytes. Raw-byte equality matches `from_utf8_lossy(..) == expected` because
    /// lossy decoding never turns invalid UTF-8 into ASCII characters.
    fn string_is(&mut self, expected: &str) -> Result<bool, String> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return Err(self.bad("implausibly long string in header"));
        }
        let want = expected.as_bytes();
        let mut same = len == want.len() as u64;
        let mut matched = 0usize;
        let mut left = len;
        let mut buf = [0u8; 256];
        while left > 0 {
            let n = left.min(buf.len() as u64) as usize;
            self.take(n as u64, &mut buf[..n])?;
            if same {
                if &buf[..n] == &want[matched..matched + n] {
                    matched += n;
                } else {
                    same = false;
                }
            }
            left -= n as u64;
        }
        Ok(same)
    }
    fn skip_string(&mut self) -> Result<(), String> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return Err(self.bad("implausibly long string in header"));
        }
        self.skip(len)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Want {
    None,
    Str,
    UInt,
    Float,
    UIntArray,
}

fn want_of(key: &str) -> Want {
    match key {
        "general.architecture" | "general.type" | "strata.ple.format" => Want::Str,
        "general.alignment" | "split.no" | "split.count" | "split.tensors.count" => Want::UInt,
        "strata.ple.scale" => Want::Float,
        _ if key.ends_with(".embedding_length_per_layer_input")
            || key.ends_with(".embedding_length")
            || key.ends_with(".ple.ngram_size")
            || key.ends_with(".ple.heads_per_ngram") =>
        {
            Want::UInt
        }
        _ if key.ends_with(".ple.head_offsets") || key.ends_with(".ple.head_vocab_sizes") => Want::UIntArray,
        _ => Want::None,
    }
}

#[derive(Debug, Clone)]
enum MetaVal {
    Str(String),
    UInt(u64),
    Float(f64),
    UIntArray(Vec<u64>),
    Bad,
}

fn scalar_fixed_size(t: u32) -> Option<u64> {
    match t {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

fn read_scalar(r: &mut R, t: u32) -> Result<MetaVal, String> {
    Ok(match t {
        0 => MetaVal::UInt(u64::from(r.u8()?)),
        1 => {
            let v = r.u8()? as i8;
            if v >= 0 { MetaVal::UInt(v as u64) } else { MetaVal::Bad }
        }
        2 => MetaVal::UInt(u64::from(r.u16()?)),
        3 => {
            let v = r.u16()? as i16;
            if v >= 0 { MetaVal::UInt(v as u64) } else { MetaVal::Bad }
        }
        4 => MetaVal::UInt(u64::from(r.u32()?)),
        5 => {
            let v = r.u32()? as i32;
            if v >= 0 { MetaVal::UInt(v as u64) } else { MetaVal::Bad }
        }
        6 => MetaVal::Float(f64::from(f32::from_bits(r.u32()?))),
        7 => MetaVal::UInt(u64::from(r.u8()? != 0)),
        10 => MetaVal::UInt(r.u64()?),
        11 => {
            let v = r.u64()? as i64;
            if v >= 0 { MetaVal::UInt(v as u64) } else { MetaVal::Bad }
        }
        12 => MetaVal::Float(f64::from_bits(r.u64()?)),
        _ => return Err(r.bad(format!("unknown metadata value type {t}"))),
    })
}

fn skip_scalar(r: &mut R, t: u32) -> Result<(), String> {
    let n = scalar_fixed_size(t).ok_or_else(|| r.bad(format!("unknown metadata value type {t}")))?;
    r.skip(n)
}

fn skip_array(r: &mut R, et: u32, n: u64, depth: u32) -> Result<(), String> {
    if n > MAX_ARRAY {
        return Err(r.bad("implausibly long array in header"));
    }
    if let Some(sz) = scalar_fixed_size(et) {
        let total = n.checked_mul(sz).ok_or_else(|| r.bad("array size overflow"))?;
        r.skip(total)
    } else if et == 8 {
        for _ in 0..n {
            r.skip_string()?;
        }
        Ok(())
    } else if et == 9 {
        if depth >= 4 {
            return Err(r.bad("arrays nested too deep"));
        }
        for _ in 0..n {
            let inner = r.u32()?;
            let len = r.u64()?;
            skip_array(r, inner, len, depth + 1)?;
        }
        Ok(())
    } else {
        Err(r.bad(format!("unknown array element type {et}")))
    }
}

fn read_value(r: &mut R, t: u32, want: Want) -> Result<MetaVal, String> {
    match want {
        Want::None => {
            if t == 8 {
                r.skip_string()?;
            } else if t == 9 {
                let et = r.u32()?;
                let n = r.u64()?;
                skip_array(r, et, n, 0)?;
            } else {
                skip_scalar(r, t)?;
            }
            Ok(MetaVal::Bad)
        }
        Want::Str => match t {
            8 => Ok(MetaVal::Str(r.string()?)),
            9 => {
                let et = r.u32()?;
                let n = r.u64()?;
                skip_array(r, et, n, 0)?;
                Ok(MetaVal::Bad)
            }
            _ => {
                skip_scalar(r, t)?;
                Ok(MetaVal::Bad)
            }
        },
        Want::UInt => match t {
            0 | 2 | 4 | 10 => Ok(read_scalar(r, t)?),
            1 | 3 | 5 | 11 => Ok(read_scalar(r, t)?),
            7 => Ok(read_scalar(r, t)?),
            8 => {
                r.skip_string()?;
                Ok(MetaVal::Bad)
            }
            9 => {
                let et = r.u32()?;
                let n = r.u64()?;
                skip_array(r, et, n, 0)?;
                Ok(MetaVal::Bad)
            }
            _ => {
                skip_scalar(r, t)?;
                Ok(MetaVal::Bad)
            }
        },
        Want::Float => match t {
            6 | 12 | 0..=5 | 7 | 10 | 11 => Ok(read_scalar(r, t)?),
            8 => {
                r.skip_string()?;
                Ok(MetaVal::Bad)
            }
            9 => {
                let et = r.u32()?;
                let n = r.u64()?;
                skip_array(r, et, n, 0)?;
                Ok(MetaVal::Bad)
            }
            _ => {
                skip_scalar(r, t)?;
                Ok(MetaVal::Bad)
            }
        },
        Want::UIntArray => {
            if t != 9 {
                if t == 8 {
                    r.skip_string()?;
                } else {
                    skip_scalar(r, t)?;
                }
                return Ok(MetaVal::Bad);
            }
            let et = r.u32()?;
            let n = r.u64()?;
            if n > MAX_ARRAY {
                return Err(r.bad("implausibly long array in header"));
            }
            if scalar_fixed_size(et).is_none() || et == 8 || et == 9 {
                skip_array(r, et, n, 0)?;
                return Ok(MetaVal::Bad);
            }
            let mut out = Vec::with_capacity(n.min(65_536) as usize);
            let mut bad = false;
            for _ in 0..n {
                match read_scalar(r, et)? {
                    MetaVal::UInt(v) => out.push(v),
                    _ => {
                        bad = true;
                    }
                }
            }
            if bad {
                Ok(MetaVal::Bad)
            } else {
                Ok(MetaVal::UIntArray(out))
            }
        }
    }
}

fn string_of(map: &BTreeMap<String, MetaVal>, key: &str) -> Option<String> {
    match map.get(key) {
        Some(MetaVal::Str(s)) => Some(s.clone()),
        _ => None,
    }
}

fn uint_of(map: &BTreeMap<String, MetaVal>, key: &str) -> Option<u64> {
    match map.get(key) {
        Some(MetaVal::UInt(v)) => Some(*v),
        _ => None,
    }
}

fn float_of(map: &BTreeMap<String, MetaVal>, key: &str) -> Option<f64> {
    match map.get(key) {
        Some(MetaVal::Float(v)) => Some(*v),
        Some(MetaVal::UInt(v)) => Some(*v as f64),
        _ => None,
    }
}

fn arch_val<'a>(map: &'a BTreeMap<String, MetaVal>, arch: Option<&str>, suffix: &str) -> Option<&'a MetaVal> {
    if let Some(a) = arch {
        if let Some(v) = map.get(&format!("{a}.{suffix}")) {
            return Some(v);
        }
    }
    let dot = format!(".{suffix}");
    map.iter().find(|(k, _)| k.ends_with(&dot)).map(|(_, v)| v)
}

fn arch_uint(map: &BTreeMap<String, MetaVal>, arch: Option<&str>, suffix: &str) -> Option<u64> {
    match arch_val(map, arch, suffix) {
        Some(MetaVal::UInt(v)) => Some(*v),
        _ => None,
    }
}

fn arch_array(map: &BTreeMap<String, MetaVal>, arch: Option<&str>, suffix: &str) -> Option<Vec<u64>> {
    match arch_val(map, arch, suffix) {
        Some(MetaVal::UIntArray(v)) => Some(v.clone()),
        _ => None,
    }
}

/// Read the header metadata and tensor directory of one local GGUF file (never the tensor data).
pub(crate) fn read(path: &Path) -> Result<GgufLite, String> {
    let f = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    let len = f.metadata().map_err(|e| format!("cannot stat {}: {e}", path.display()))?.len();
    let mut r = R { inner: BufReader::with_capacity(1 << 20, f), pos: 0, len, path: path.to_path_buf() };
    let mut magic = [0u8; 4];
    r.take(4, &mut magic)?;
    if &magic != b"GGUF" {
        return Err(r.bad("missing the GGUF signature at the start of the file"));
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return Err(r.bad(format!("unsupported GGUF version {version}")));
    }
    let tensor_count = r.u64()?;
    let kv_count = r.u64()?;
    if tensor_count > MAX_TENSORS || kv_count > MAX_KV {
        return Err(r.bad("implausible counts in header"));
    }
    let mut map: BTreeMap<String, MetaVal> = BTreeMap::new();
    for _ in 0..kv_count {
        let key = r.string()?;
        let t = r.u32()?;
        let want = want_of(&key);
        let val = read_value(&mut r, t, want)?;
        if want != Want::None {
            map.insert(key, val);
        }
    }
    let architecture = string_of(&map, "general.architecture");
    let general_type = string_of(&map, "general.type");
    let alignment = uint_of(&map, "general.alignment").unwrap_or(32);
    // Stream the tensor directory: every entry is still read and structurally checked, but only
    // the PLE descriptor (and how many times it appeared) is kept, so skipped names and shapes do
    // not accumulate in memory.
    let mut ple_tensor_count = 0u64;
    let mut ple_tensor = None;
    for _ in 0..tensor_count {
        let is_ple = r.string_is(crate::qwen4::PLE_TENSOR)?;
        let n_dims = r.u32()?;
        if n_dims == 0 || n_dims > 8 {
            return Err(r.bad(format!("a tensor has {n_dims} dimensions; only 1 to 8 are valid")));
        }
        let dims = if is_ple {
            let mut dims = Vec::with_capacity(n_dims as usize);
            for _ in 0..n_dims {
                dims.push(r.u64()?);
            }
            Some(dims)
        } else {
            for _ in 0..n_dims {
                r.u64()?;
            }
            None
        };
        let ggml_type = r.u32()?;
        let offset = r.u64()?;
        if let Some(dims) = dims {
            ple_tensor_count += 1;
            if ple_tensor.is_none() {
                ple_tensor = Some(TensorDesc { dims, ggml_type, offset });
            }
        }
    }
    let header_end = r.pos;
    let alignment = alignment.max(1);
    let data_start = header_end
        .checked_add(alignment - 1)
        .ok_or_else(|| r.bad("header alignment overflow"))?
        / alignment
        * alignment;
    let arch = architecture.as_deref();
    let embedding_length = arch_uint(&map, arch, "embedding_length");
    let embedding_length_per_layer_input = arch_uint(&map, arch, "embedding_length_per_layer_input");
    let ngram_size = arch_uint(&map, arch, "ple.ngram_size");
    let heads_per_ngram = arch_uint(&map, arch, "ple.heads_per_ngram");
    let ple_head_offsets = arch_array(&map, arch, "ple.head_offsets");
    let ple_head_vocab_sizes = arch_array(&map, arch, "ple.head_vocab_sizes");
    let info = GgufLite {
        version,
        architecture,
        general_type,
        alignment,
        split_no: uint_of(&map, "split.no"),
        split_count: uint_of(&map, "split.count"),
        split_tensors_count: uint_of(&map, "split.tensors.count"),
        embedding_length,
        embedding_length_per_layer_input,
        ngram_size,
        heads_per_ngram,
        ple_head_offsets,
        ple_head_vocab_sizes,
        ple_format: string_of(&map, "strata.ple.format"),
        ple_scale: float_of(&map, "strata.ple.scale"),
        tensor_count,
        ple_tensor_count,
        ple_tensor,
        header_end,
        data_start,
        file_len: len,
    };
    Ok(info)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::testutil::Builder;
    use crate::qwen4::{validate_ple_file, PLE_TENSOR};

    fn write_gguf(dir: &Path, name: &str, bytes: Vec<u8>) -> std::path::PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    fn push_name(out: &mut Vec<u8>, name: &str) {
        out.extend((name.len() as u64).to_le_bytes());
        out.extend(name.as_bytes());
    }

    fn tensor_entry(out: &mut Vec<u8>, name: &str, dims: &[u64], ty: u32, offset: u64) {
        push_name(out, name);
        out.extend((dims.len() as u32).to_le_bytes());
        for d in dims {
            out.extend(d.to_le_bytes());
        }
        out.extend(ty.to_le_bytes());
        out.extend(offset.to_le_bytes());
    }

    fn raw_gguf(tensor_count: u64, tensors: &[u8]) -> Vec<u8> {
        let mut b = b"GGUF".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(tensor_count.to_le_bytes());
        b.extend(0u64.to_le_bytes());
        b.extend(tensors);
        b
    }

    #[test]
    fn tensor_directory_is_streamed_and_retains_only_the_ple_summary() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = Builder::new();
        let mut skipped_name_bytes = 0usize;
        for i in 0..512 {
            let name = format!("blk.{i:04}.{}", "w".repeat(128));
            skipped_name_bytes += name.len();
            b = b.tensor_typed(&name, &[4, 4], 0, 64 + i as u64);
        }
        b = b.tensor_typed(PLE_TENSOR, &[128, 32], 8, 0);
        for i in 512..1024 {
            let name = format!("blk.{i:04}.{}", "w".repeat(128));
            skipped_name_bytes += name.len();
            b = b.tensor_typed(&name, &[4, 4], 0, 64 + i as u64);
        }
        // Tiny synthetic header: 1024 skipped names plus the one PLE tensor.
        let p = write_gguf(dir.path(), "many.gguf", b.data(128 / 32 * 34 * 32).build());
        let info = read(&p).unwrap();
        assert_eq!(info.tensor_count, 1025);
        assert_eq!(info.ple_tensor_count, 1);
        let t = info.ple_tensor.as_ref().expect("the one PLE descriptor is kept");
        assert_eq!(t.dims, vec![128, 32]);
        assert_eq!((t.ggml_type, t.offset), (8, 0));
        let retained = std::mem::size_of::<TensorDesc>() + t.dims.capacity() * std::mem::size_of::<u64>();
        assert!(skipped_name_bytes > 128 * 1024, "the skipped names sum to {skipped_name_bytes} bytes");
        assert!(retained < 256, "retained tensor state is bounded at {retained} bytes");
    }

    #[test]
    fn skipped_entries_are_still_structurally_checked_after_the_ple_tensor() {
        let dir = tempfile::tempdir().unwrap();
        let mut tensors = Vec::new();
        tensor_entry(&mut tensors, PLE_TENSOR, &[128, 2], 8, 0);
        tensor_entry(&mut tensors, "blk.0.weight", &[], 0, 0);
        let p = write_gguf(dir.path(), "bad-dims.gguf", raw_gguf(2, &tensors));
        let e = read(&p).unwrap_err();
        assert!(e.contains("a tensor has 0 dimensions; only 1 to 8 are valid"), "{e}");

        // A long non-PLE name is consumed in bounded chunks, but a short file still hits EOF inside it.
        let mut tensors = Vec::new();
        tensor_entry(&mut tensors, PLE_TENSOR, &[128, 2], 8, 0);
        tensors.extend(1024u64.to_le_bytes());
        tensors.extend(b"blk.".iter());
        let p = write_gguf(dir.path(), "truncated-name.gguf", raw_gguf(2, &tensors));
        let e = read(&p).unwrap_err();
        assert!(e.contains("the file ends inside the header"), "{e}");

        // The per-string limit is unchanged and rejected from its length alone.
        let mut tensors = Vec::new();
        tensors.extend((MAX_STRING + 1).to_le_bytes());
        let p = write_gguf(dir.path(), "huge-name.gguf", raw_gguf(1, &tensors));
        let e = read(&p).unwrap_err();
        assert!(e.contains("implausibly long string in header"), "{e}");
    }

    #[test]
    fn duplicate_ple_entries_and_mixed_weights_are_still_refused() {
        let dir = tempfile::tempdir().unwrap();
        let dup = Builder::new()
            .tensor_typed(PLE_TENSOR, &[128, 2], 8, 0)
            .tensor_typed(PLE_TENSOR, &[128, 2], 8, 0)
            .data(128 / 32 * 34 * 2)
            .build();
        let p = write_gguf(dir.path(), "duplicate.gguf", dup);
        let info = read(&p).unwrap();
        assert_eq!((info.tensor_count, info.ple_tensor_count), (2, 2));
        assert!(info.ple_tensor.is_some());
        let e = validate_ple_file(&p).unwrap_err();
        assert!(e.to_string().contains("more than once"), "{e}");

        let mixed = Builder::new()
            .tensor_typed(PLE_TENSOR, &[128, 2], 8, 0)
            .tensor_typed("blk.0.attn_q.weight", &[4, 4], 0, 128 / 32 * 34 * 2)
            .data(128 / 32 * 34 * 2 + 64)
            .build();
        let p = write_gguf(dir.path(), "mixed.gguf", mixed);
        let info = read(&p).unwrap();
        assert_eq!((info.tensor_count, info.ple_tensor_count), (2, 1));
        let e = validate_ple_file(&p).unwrap_err();
        assert!(e.to_string().contains("it holds 2 tensors, not only"), "{e}");
    }
}
