//! safetensors header and index parsing (pure, no I/O).
//!
//! A `.safetensors` file starts with a little-endian `u64` N followed by N bytes of JSON that map each
//! tensor to `{dtype, shape, data_offsets}`. [`parse_header`] needs only that prefix.
//! Sharded repositories also carry `model.safetensors.index.json` ([`parse_index`]).

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::error::{HubError, Result};

/// Largest JSON header accepted (real ones are well under 20 MB even for 1000-tensor models). One value with the
/// remote reader's window cap and the GGUF string cap, so the same file is accepted by every reader.
pub const MAX_HEADER_JSON: u64 = 256 << 20;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StTensor {
    pub name: String,
    pub dtype: String,
    pub shape: Vec<u64>,
    pub bytes: u64,
}

impl StTensor {
    pub fn numel(&self) -> u64 {
        self.shape.iter().fold(1u64, |a, d| a.saturating_mul(*d))
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct StHeader {
    pub tensors: Vec<StTensor>,
    pub metadata: BTreeMap<String, String>,
    /// 8 + JSON length: bytes at the start of the file that hold the header.
    pub header_bytes: u64,
}

#[derive(Debug)]
pub enum StOutcome {
    Done(StHeader),
    /// Total prefix length required (8 + header JSON length).
    NeedMore(u64),
}

/// Bytes per element of a safetensors dtype, as (numerator, denominator) so 4-bit types fit.
pub fn dtype_size(dtype: &str) -> Option<(u64, u64)> {
    Some(match dtype {
        "F64" | "I64" | "U64" => (8, 1),
        "F32" | "I32" | "U32" => (4, 1),
        "F16" | "BF16" | "I16" | "U16" => (2, 1),
        "I8" | "U8" | "BOOL" | "F8_E4M3" | "F8_E5M2" | "F8_E8M0" | "F8_E4M3FN" | "F8_E4M3FNUZ" | "F8_E5M2FNUZ" => (1, 1),
        "F4" | "I4" | "U4" => (1, 2),
        _ => return None,
    })
}

pub fn parse_header(buf: &[u8]) -> Result<StOutcome> {
    if buf.len() < 8 {
        return Ok(StOutcome::NeedMore(8));
    }
    let n = u64::from_le_bytes(buf[..8].try_into().unwrap());
    if n == 0 || n > MAX_HEADER_JSON {
        return Err(HubError::Safetensors(format!("implausible header length {n}; not a safetensors file")));
    }
    let total = 8 + n;
    if (buf.len() as u64) < total {
        return Ok(StOutcome::NeedMore(total));
    }
    let json: Value = serde_json::from_slice(&buf[8..total as usize])
        .map_err(|e| HubError::Safetensors(format!("header JSON: {e}")))?;
    let obj = json.as_object().ok_or_else(|| HubError::Safetensors("header is not a JSON object".into()))?;
    let mut tensors = Vec::new();
    let mut metadata = BTreeMap::new();
    for (k, v) in obj {
        if k == "__metadata__" {
            if let Some(m) = v.as_object() {
                for (mk, mv) in m {
                    metadata.insert(mk.clone(), mv.as_str().map(str::to_string).unwrap_or_else(|| mv.to_string()));
                }
            }
            continue;
        }
        let dtype = v
            .get("dtype")
            .and_then(Value::as_str)
            .ok_or_else(|| HubError::Safetensors(format!("tensor {k:?} has no dtype")))?
            .to_string();
        let shape = v
            .get("shape")
            .and_then(Value::as_array)
            .ok_or_else(|| HubError::Safetensors(format!("tensor {k:?} has no shape")))?
            .iter()
            .map(|d| d.as_u64().ok_or_else(|| HubError::Safetensors(format!("tensor {k:?} has a bad shape"))))
            .collect::<Result<Vec<_>>>()?;
        let offs = v
            .get("data_offsets")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 2)
            .ok_or_else(|| HubError::Safetensors(format!("tensor {k:?} has no data_offsets")))?;
        let (a, b) = (offs[0].as_u64().unwrap_or(0), offs[1].as_u64().unwrap_or(0));
        tensors.push(StTensor { name: k.clone(), dtype, shape, bytes: b.saturating_sub(a) });
    }
    tensors.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(StOutcome::Done(StHeader { tensors, metadata, header_bytes: total }))
}

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct DtypeStat {
    pub tensors: u64,
    pub params: u64,
    pub bytes: u64,
}

impl StHeader {
    pub fn by_dtype(&self) -> BTreeMap<String, DtypeStat> {
        let mut m: BTreeMap<String, DtypeStat> = BTreeMap::new();
        for t in &self.tensors {
            let e = m.entry(t.dtype.clone()).or_default();
            e.tensors += 1;
            e.params += t.numel();
            e.bytes += t.bytes;
        }
        m
    }
    pub fn params(&self) -> u64 {
        self.tensors.iter().map(|t| t.numel()).sum()
    }
    pub fn bytes(&self) -> u64 {
        self.tensors.iter().map(|t| t.bytes).sum()
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct StIndex {
    /// `metadata.total_size` in bytes, when present.
    pub total_size: Option<u64>,
    /// Distinct shard file names in sorted order.
    pub shards: Vec<String>,
    pub tensor_count: usize,
}

pub fn parse_index(bytes: &[u8]) -> Result<StIndex> {
    let v: Value = serde_json::from_slice(bytes).map_err(|e| HubError::Safetensors(format!("index JSON: {e}")))?;
    let wm = v
        .get("weight_map")
        .and_then(Value::as_object)
        .ok_or_else(|| HubError::Safetensors("index has no weight_map".into()))?;
    let mut shards: Vec<String> = wm.values().filter_map(|s| s.as_str().map(str::to_string)).collect();
    shards.sort();
    shards.dedup();
    let total_size = v.get("metadata").and_then(|m| m.get("total_size")).and_then(Value::as_u64);
    Ok(StIndex { total_size, shards, tensor_count: wm.len() })
}

/// Test/fixture helper: build a safetensors file prefix from `(name, dtype, shape)`; data is not included.
pub fn build_header(tensors: &[(&str, &str, &[u64])]) -> Vec<u8> {
    let mut map = serde_json::Map::new();
    let mut off = 0u64;
    for (name, dtype, shape) in tensors {
        let numel: u64 = shape.iter().product();
        let (n, d) = dtype_size(dtype).unwrap_or((1, 1));
        let bytes = numel * n / d;
        map.insert(
            name.to_string(),
            serde_json::json!({ "dtype": dtype, "shape": shape, "data_offsets": [off, off + bytes] }),
        );
        off += bytes;
    }
    map.insert("__metadata__".into(), serde_json::json!({ "format": "pt" }));
    let mut json = serde_json::to_vec(&Value::Object(map)).unwrap();
    while json.len() % 8 != 0 {
        json.push(b' ');
    }
    let mut out = (json.len() as u64).to_le_bytes().to_vec();
    out.extend_from_slice(&json);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_header_dtypes_and_params() {
        let b = build_header(&[
            ("model.embed_tokens.weight", "BF16", &[1000, 64]),
            ("model.layers.0.q.weight", "BF16", &[64, 64]),
            ("scale", "F32", &[64]),
            ("packed", "U8", &[128]),
        ]);
        let StOutcome::Done(h) = parse_header(&b).unwrap() else { panic!() };
        assert_eq!(h.tensors.len(), 4);
        assert_eq!(h.params(), 64000 + 4096 + 64 + 128);
        assert_eq!(h.bytes(), 64000 * 2 + 4096 * 2 + 256 + 128);
        let d = h.by_dtype();
        assert_eq!(d["BF16"].params, 68096);
        assert_eq!(d["F32"].bytes, 256);
        assert_eq!(h.metadata["format"], "pt");
        assert_eq!(h.header_bytes, b.len() as u64);
    }

    #[test]
    fn short_prefix_reports_exact_need() {
        let b = build_header(&[("a", "F16", &[2, 2])]);
        assert!(matches!(parse_header(&b[..3]).unwrap(), StOutcome::NeedMore(8)));
        match parse_header(&b[..20]).unwrap() {
            StOutcome::NeedMore(n) => assert_eq!(n, b.len() as u64),
            _ => panic!(),
        }
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_header(&[0xff; 64]).is_err());
        let mut b = 5u64.to_le_bytes().to_vec();
        b.extend_from_slice(b"[1,2]");
        assert!(parse_header(&b).is_err());
    }

    #[test]
    fn index_lists_shards() {
        let j = br#"{"metadata":{"total_size":12345},"weight_map":{"a":"m-2.safetensors","b":"m-1.safetensors","c":"m-1.safetensors"}}"#;
        let i = parse_index(j).unwrap();
        assert_eq!(i.shards, vec!["m-1.safetensors", "m-2.safetensors"]);
        assert_eq!(i.total_size, Some(12345));
        assert_eq!(i.tensor_count, 3);
        assert!(parse_index(b"{}").is_err());
    }
}
