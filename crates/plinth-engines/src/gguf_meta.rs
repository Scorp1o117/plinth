//! The context and rope keys of a GGUF header, read for the parameters screen (issue #279).
//!
//! This is deliberately **not** part of `gguf.rs`: that file's source is hashed into a Basalt pack's identity
//! (`gguf::code_digest`), because the requantize and drafter steps plan with the tensor table it reads — where a tensor's
//! bytes start, its type, its shape. Reading one more metadata key cannot change a single byte of a pack those steps
//! make, so it must not move that digest and make every derived pack stale (a 34 GB re-conversion for nothing).
//!
//! What is read here is metadata only: `<arch>.context_length` (the length the file states) and the rope keys a file may
//! already carry (`<arch>.rope.scaling.type`, `.factor`, `.original_context_length` / `.original_n`, `<arch>.rope.freq_base`).
//! A file that is not a GGUF, or whose header cannot be read, answers `None`: an unknown length stays unknown.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// What a GGUF header states about the context and about positions.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GgufMeta {
    pub architecture: Option<String>,
    /// `<arch>.context_length`, the length the file states.
    pub context_length: Option<u64>,
    /// `<arch>.rope.scaling.type` (`none`, `linear` or `yarn`), when the file states one.
    pub rope_scaling_type: Option<String>,
    pub rope_scaling_factor: Option<f64>,
    /// `<arch>.rope.scaling.original_context_length` (or `.original_n`).
    pub rope_scaling_original_context: Option<u64>,
    pub rope_freq_base: Option<f64>,
    /// `<arch>.feed_forward_length` (the largest entry when the header stores a per-layer array).
    pub feed_forward_length: Option<u64>,
    /// `<arch>.expert_feed_forward_length` (the largest entry when it is an array).
    pub expert_feed_forward_length: Option<u64>,
    /// `<arch>.vocab_size`, else the length of `tokenizer.ggml.tokens`.
    pub vocab_size: Option<u64>,
}

impl GgufMeta {
    /// The feed-forward activation width the hub estimator's `ModelShape::from_gguf` derives:
    /// `feed_forward_length`, or the widest expert activation `expert_feed_forward_length * expert_used_count` for
    /// an MoE model when that is wider. `0` when the header states neither, which the compute formula takes as 3x.
    pub fn feed_forward_width(&self, expert_count: Option<u64>, expert_used_count: Option<u64>) -> u64 {
        let ff = self.feed_forward_length.unwrap_or(0);
        if expert_count.unwrap_or(0) > 1 {
            let exp_ff = self.expert_feed_forward_length.unwrap_or(ff);
            ff.max(exp_ff.saturating_mul(expert_used_count.unwrap_or(0)))
        } else {
            ff
        }
    }
}

struct R {
    inner: BufReader<File>,
}

impl R {
    fn exact(&mut self, b: &mut [u8]) -> Option<()> {
        self.inner.read_exact(b).ok()
    }
    fn u32(&mut self) -> Option<u32> {
        let mut b = [0u8; 4];
        self.exact(&mut b)?;
        Some(u32::from_le_bytes(b))
    }
    fn u64(&mut self) -> Option<u64> {
        let mut b = [0u8; 8];
        self.exact(&mut b)?;
        Some(u64::from_le_bytes(b))
    }
    fn skip(&mut self, n: u64) -> Option<()> {
        let n = i64::try_from(n).ok()?;
        std::io::Seek::seek_relative(&mut self.inner, n).ok()
    }
    fn string(&mut self) -> Option<String> {
        let len = self.u64()?;
        if len > (1 << 20) {
            return None;
        }
        let mut b = vec![0u8; len as usize];
        self.exact(&mut b)?;
        Some(String::from_utf8_lossy(&b).into_owned())
    }
}

fn scalar_size(t: u32) -> Option<u64> {
    match t {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

/// One value, read when `want` says so and skipped otherwise; either way the same bytes are consumed.
fn value(r: &mut R, t: u32, want: bool) -> Option<Option<Value>> {
    Some(match t {
        0 | 2 | 4 | 10 if want => Some(Value::Uint(match t {
            0 => {
                let mut b = [0u8; 1];
                r.exact(&mut b)?;
                u64::from(b[0])
            }
            2 => {
                let mut b = [0u8; 2];
                r.exact(&mut b)?;
                u64::from(u16::from_le_bytes(b))
            }
            4 => u64::from(r.u32()?),
            _ => r.u64()?,
        })),
        8 if want => Some(Value::Str(r.string()?)),
        6 | 12 if want => Some(Value::Float(if t == 6 {
            let mut b = [0u8; 4];
            r.exact(&mut b)?;
            f64::from(f32::from_le_bytes(b))
        } else {
            let mut b = [0u8; 8];
            r.exact(&mut b)?;
            f64::from_le_bytes(b)
        })),
        // a string that is not wanted is skipped by its own length (it has no fixed size)
        8 => {
            let len = r.u64()?;
            r.skip(len)?;
            None
        }
        9 => {
            let et = r.u32()?;
            let n = r.u64()?;
            // A wanted unsigned numeric array (per-layer widths) keeps its maximum, as `ModelShape::from_gguf` reads
            // `arch_max`; a wanted string array (the vocabulary) is only sized, never materialised.
            if want && matches!(et, 0 | 2 | 4 | 10) {
                let mut max_uint: Option<u64> = None;
                for _ in 0..n {
                    let v = match et {
                        0 => {
                            let mut b = [0u8; 1];
                            r.exact(&mut b)?;
                            u64::from(b[0])
                        }
                        2 => {
                            let mut b = [0u8; 2];
                            r.exact(&mut b)?;
                            u64::from(u16::from_le_bytes(b))
                        }
                        4 => u64::from(r.u32()?),
                        _ => r.u64()?,
                    };
                    max_uint = Some(max_uint.map_or(v, |m| m.max(v)));
                }
                Some(Value::Array { len: n, max_uint })
            } else if let Some(sz) = scalar_size(et) {
                r.skip(n.checked_mul(sz)?)?;
                if want {
                    Some(Value::Array { len: n, max_uint: None })
                } else {
                    None
                }
            } else if et == 8 {
                for _ in 0..n {
                    let len = r.u64()?;
                    r.skip(len)?;
                }
                if want {
                    Some(Value::Array { len: n, max_uint: None })
                } else {
                    None
                }
            } else {
                return None;
            }
        }
        t => {
            r.skip(scalar_size(t)?)?;
            None
        }
    })
}

enum Value {
    Uint(u64),
    Float(f64),
    Str(String),
    Array { len: u64, max_uint: Option<u64> },
}

/// The context and rope keys of `path`'s GGUF header, or `None` when the file is not a GGUF whose header can be read.
pub fn read_meta(path: &Path) -> Option<GgufMeta> {
    let f = File::open(path).ok()?;
    let mut r = R { inner: BufReader::new(f) };
    let mut magic = [0u8; 4];
    r.exact(&mut magic)?;
    if &magic != b"GGUF" {
        return None;
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return None;
    }
    let _tensor_count = r.u64()?;
    let kv_count = r.u64()?;
    if kv_count > 1_000_000 {
        return None;
    }
    let mut meta = GgufMeta::default();
    let mut arch: Option<String> = None;
    let mut tok_len: Option<u64> = None;
    let mut pending: Vec<(String, Value)> = Vec::new();
    for _ in 0..kv_count {
        let key = r.string()?;
        let t = r.u32()?;
        let is_arch = key == "general.architecture";
        let wanted = is_arch
            || key == "tokenizer.ggml.tokens"
            || key.ends_with(".context_length")
            || key.ends_with(".feed_forward_length")
            || key.ends_with(".expert_feed_forward_length")
            || key.ends_with(".vocab_size")
            || key.ends_with(".rope.scaling.type")
            || key.ends_with(".rope.scaling.factor")
            || key.ends_with(".rope.scaling.original_context_length")
            || key.ends_with(".rope.scaling.original_n")
            || key.ends_with(".rope.freq_base");
        match value(&mut r, t, wanted)? {
            Some(v) => {
                if is_arch {
                    if let Value::Str(s) = &v {
                        arch = Some(s.clone());
                        meta.architecture = Some(s.clone());
                    }
                } else if key == "tokenizer.ggml.tokens" {
                    if let Value::Array { len, .. } = v {
                        tok_len = Some(len);
                    }
                } else {
                    pending.push((key, v));
                }
            }
            None => {}
        }
    }
    // The architecture key may come after the keys it prefixes, so the prefixed keys are read once it is known.
    let arch = arch?;
    for (key, v) in pending {
        let Some(suffix) = key.strip_prefix(&arch).and_then(|s| s.strip_prefix('.')) else { continue };
        match (suffix, v) {
            ("context_length", Value::Uint(n)) => meta.context_length = Some(n),
            ("feed_forward_length", Value::Uint(n)) => meta.feed_forward_length = Some(n),
            ("feed_forward_length", Value::Array { max_uint: Some(n), .. }) => meta.feed_forward_length = Some(n),
            ("expert_feed_forward_length", Value::Uint(n)) => meta.expert_feed_forward_length = Some(n),
            ("expert_feed_forward_length", Value::Array { max_uint: Some(n), .. }) => meta.expert_feed_forward_length = Some(n),
            ("vocab_size", Value::Uint(n)) => meta.vocab_size = Some(n),
            ("rope.scaling.type", Value::Str(s)) => meta.rope_scaling_type = Some(s),
            ("rope.scaling.factor", Value::Float(f)) => meta.rope_scaling_factor = Some(f),
            ("rope.scaling.factor", Value::Uint(n)) => meta.rope_scaling_factor = Some(n as f64),
            ("rope.scaling.original_context_length" | "rope.scaling.original_n", Value::Uint(n)) => meta.rope_scaling_original_context = Some(n),
            ("rope.freq_base", Value::Float(f)) => meta.rope_freq_base = Some(f),
            ("rope.freq_base", Value::Uint(n)) => meta.rope_freq_base = Some(n as f64),
            _ => {}
        }
    }
    if meta.vocab_size.is_none() {
        meta.vocab_size = tok_len;
    }
    Some(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn kv_str(out: &mut Vec<u8>, k: &str, v: &str) {
        out.extend_from_slice(&(k.len() as u64).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(&8u32.to_le_bytes());
        out.extend_from_slice(&(v.len() as u64).to_le_bytes());
        out.extend_from_slice(v.as_bytes());
    }
    fn kv_u32(out: &mut Vec<u8>, k: &str, v: u32) {
        out.extend_from_slice(&(k.len() as u64).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn kv_f32(out: &mut Vec<u8>, k: &str, v: f32) {
        out.extend_from_slice(&(k.len() as u64).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(&6u32.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    fn kv_arr_u32(out: &mut Vec<u8>, k: &str, v: &[u32]) {
        out.extend_from_slice(&(k.len() as u64).to_le_bytes());
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(&9u32.to_le_bytes());
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(&(v.len() as u64).to_le_bytes());
        for n in v {
            out.extend_from_slice(&n.to_le_bytes());
        }
    }
    fn write_gguf(path: &Path, kvs: &[&str], body: &[u8]) {
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&(kvs.len() as u64).to_le_bytes());
        let mut all = Vec::new();
        for k in kvs {
            all.extend_from_slice(k.as_bytes());
        }
        out.extend_from_slice(&all);
        out.extend_from_slice(body);
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn the_stated_length_and_the_rope_keys_are_read() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("m.gguf");
        let mut kvs: Vec<Vec<u8>> = Vec::new();
        let mut a = Vec::new();
        kv_str(&mut a, "general.architecture", "qwen4exp");
        kvs.push(a);
        let mut b = Vec::new();
        kv_u32(&mut b, "qwen4exp.context_length", 1_048_576);
        kvs.push(b);
        let mut c = Vec::new();
        kv_f32(&mut c, "qwen4exp.rope.freq_base", 1_000_000.0);
        kvs.push(c);
        let mut e = Vec::new();
        kv_arr_u32(&mut e, "qwen4exp.attention.compress_ratios", &[0, 4, 0, 4]);
        kvs.push(e);
        let mut f = Vec::new();
        kv_str(&mut f, "tokenizer.chat_template", "{}");
        kvs.push(f);
        let joined: Vec<u8> = kvs.iter().flatten().copied().collect();
        write_gguf(&p, &[], &[]);
        // rebuild with the real kv count
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&(kvs.len() as u64).to_le_bytes());
        out.extend_from_slice(&joined);
        std::fs::write(&p, out).unwrap();

        let m = read_meta(&p).expect("a GGUF header");
        assert_eq!(m.architecture.as_deref(), Some("qwen4exp"));
        assert_eq!(m.context_length, Some(1_048_576));
        assert_eq!(m.rope_freq_base, Some(1_000_000.0));
        assert_eq!(m.rope_scaling_type, None, "the file states no scaling of its own");
    }

    #[test]
    fn compute_width_and_vocabulary_come_from_the_header_as_the_estimator_reads_them() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("width.gguf");
        let mut kvs: Vec<Vec<u8>> = Vec::new();
        let mut a = Vec::new();
        kv_str(&mut a, "general.architecture", "qwen4exp");
        kvs.push(a);
        let mut b = Vec::new();
        kv_arr_u32(&mut b, "qwen4exp.feed_forward_length", &[4096, 8192, 2048]);
        kvs.push(b);
        let mut c = Vec::new();
        kv_u32(&mut c, "qwen4exp.expert_feed_forward_length", 1024);
        kvs.push(c);
        let mut e = Vec::new();
        kv_u32(&mut e, "qwen4exp.expert_count", 128);
        kvs.push(e);
        let mut f = Vec::new();
        kv_u32(&mut f, "qwen4exp.expert_used_count", 8);
        kvs.push(f);
        // A string array is only sized: 248,320 tokens, not kept in memory by the metadata reader.
        let mut t = Vec::new();
        t.extend_from_slice(&(21u64).to_le_bytes());
        t.extend_from_slice(b"tokenizer.ggml.tokens");
        t.extend_from_slice(&9u32.to_le_bytes());
        t.extend_from_slice(&8u32.to_le_bytes());
        let n = 248_320u64;
        t.extend_from_slice(&n.to_le_bytes());
        for _ in 0..n {
            t.extend_from_slice(&1u64.to_le_bytes());
            t.push(b't');
        }
        kvs.push(t);
        let joined: Vec<u8> = kvs.iter().flatten().copied().collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&(kvs.len() as u64).to_le_bytes());
        out.extend_from_slice(&joined);
        std::fs::write(&p, out).unwrap();
        let m = read_meta(&p).expect("a GGUF header");
        assert_eq!(m.feed_forward_length, Some(8192), "the widest entry of the array, as arch_max reads");
        assert_eq!(m.expert_feed_forward_length, Some(1024));
        assert_eq!(m.vocab_size, Some(248_320));
        assert_eq!(m.feed_forward_width(Some(128), Some(8)), 8192);
        assert_eq!(m.feed_forward_width(Some(128), Some(16)), 16_384);
        assert_eq!(m.feed_forward_width(None, None), 8192);

        // `<arch>.vocab_size` wins over the tokenizer array length, as ModelShape::from_gguf chooses it.
        let p2 = d.path().join("vocab.gguf");
        let mut b = Vec::new();
        kv_str(&mut b, "general.architecture", "llama");
        let mut v = Vec::new();
        kv_u32(&mut v, "llama.vocab_size", 128_256);
        let mut t = Vec::new();
        t.extend_from_slice(&(21u64).to_le_bytes());
        t.extend_from_slice(b"tokenizer.ggml.tokens");
        t.extend_from_slice(&9u32.to_le_bytes());
        t.extend_from_slice(&8u32.to_le_bytes());
        t.extend_from_slice(&3u64.to_le_bytes());
        for _ in 0..3 {
            t.extend_from_slice(&1u64.to_le_bytes());
            t.push(b'x');
        }
        let joined: Vec<u8> = [b, v, t].concat();
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&3u64.to_le_bytes());
        out.extend_from_slice(&joined);
        std::fs::write(&p2, out).unwrap();
        let m = read_meta(&p2).unwrap();
        assert_eq!(m.vocab_size, Some(128_256));
    }

    #[test]
    fn a_file_that_states_a_scaling_says_so_and_a_file_that_is_not_a_gguf_answers_nothing() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("scaled.gguf");
        let mut kvs: Vec<Vec<u8>> = Vec::new();
        let mut a = Vec::new();
        kv_str(&mut a, "general.architecture", "qwen4exp");
        kvs.push(a);
        let mut b = Vec::new();
        kv_u32(&mut b, "qwen4exp.context_length", 262_144);
        kvs.push(b);
        let mut c = Vec::new();
        kv_str(&mut c, "qwen4exp.rope.scaling.type", "yarn");
        kvs.push(c);
        let mut e = Vec::new();
        kv_u32(&mut e, "qwen4exp.rope.scaling.original_context_length", 65_536);
        kvs.push(e);
        let joined: Vec<u8> = kvs.iter().flatten().copied().collect();
        let mut out = Vec::new();
        out.extend_from_slice(b"GGUF");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&0u64.to_le_bytes());
        out.extend_from_slice(&(kvs.len() as u64).to_le_bytes());
        out.extend_from_slice(&joined);
        std::fs::write(&p, out).unwrap();
        let m = read_meta(&p).unwrap();
        assert_eq!(m.rope_scaling_type.as_deref(), Some("yarn"));
        assert_eq!(m.rope_scaling_original_context, Some(65_536));

        let not = d.path().join("x.gguf");
        std::fs::write(&not, b"not a gguf at all").unwrap();
        assert_eq!(read_meta(&not), None);
    }
}
