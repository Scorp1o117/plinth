//! A minimal GGUF header peek for import: just enough to tell a LoRA adapter from a model.
//!
//! The runtime owns no GGUF reader (that is `plinth-engines`' header reader, and the dependency
//! runs the other way), and importing must not hash a file only to learn it is an adapter
//! (issue #81). So the import reads the metadata of each weight file's header — string values
//! only, no tensor data — and refuses a file whose `general.type` is `adapter` before anything
//! is hashed or linked. A file that is not a GGUF, or whose header cannot be read, is not
//! judged here: it imports as before and the engine surfaces its own error.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::Path;

/// How much of the header the peek may read: metadata ends long before this in any real file.
const MAX_KV: u64 = 1_000_000;
/// One metadata string may be this long; a longer one means the header is not what it claims.
const MAX_STRING: u64 = 16 << 20;

struct R {
    inner: BufReader<File>,
}

impl R {
    fn exact(&mut self, buf: &mut [u8]) -> Option<()> {
        self.inner.read_exact(buf).ok()
    }
    fn u8(&mut self) -> Option<u8> {
        let mut b = [0u8; 1];
        self.exact(&mut b)?;
        Some(b[0])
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
    fn string(&mut self) -> Option<String> {
        let len = usize::try_from(self.u64()?).ok()?;
        if len as u64 > MAX_STRING {
            return None;
        }
        let mut b = vec![0u8; len];
        self.exact(&mut b)?;
        Some(String::from_utf8_lossy(&b).into_owned())
    }
    fn skip_string(&mut self) -> Option<()> {
        let len = self.u64()?;
        if len > MAX_STRING {
            return None;
        }
        let mut buf = [0u8; 8192];
        let mut left = len;
        while left > 0 {
            let n = usize::try_from(left.min(buf.len() as u64)).ok()?;
            self.exact(&mut buf[..n])?;
            left -= n as u64;
        }
        Some(())
    }
    fn skip_value(&mut self, t: u32) -> Option<()> {
        match t {
            0 | 1 | 7 => {
                self.u8()?;
            }
            2 | 3 => {
                let mut b = [0u8; 2];
                self.exact(&mut b)?;
            }
            4..=6 => {
                let mut b = [0u8; 4];
                self.exact(&mut b)?;
            }
            10..=12 => {
                let mut b = [0u8; 8];
                self.exact(&mut b)?;
            }
            8 => self.skip_string()?,
            9 => {
                let et = self.u32()?;
                let n = self.u64()?;
                let sz = match et {
                    0 | 1 | 7 => Some(1u64),
                    2 | 3 => Some(2),
                    4..=6 => Some(4),
                    10..=12 => Some(8),
                    8 => None,
                    _ => return None,
                };
                match sz {
                    Some(sz) => {
                        let total = n.checked_mul(sz)?;
                        if total > MAX_STRING * 64 {
                            return None;
                        }
                        let mut buf = [0u8; 8192];
                        let mut left = total;
                        while left > 0 {
                            let take = usize::try_from(left.min(buf.len() as u64)).ok()?;
                            self.exact(&mut buf[..take])?;
                            left -= take as u64;
                        }
                    }
                    None => {
                        for _ in 0..n {
                            self.skip_string()?;
                        }
                    }
                }
            }
            _ => return None,
        }
        Some(())
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum ImportRole {
    Adapter,
    PrimaryModel,
    MetadataOnlyFirst { count: u64 },
    WeightShard { index: u64, count: u64 },
    Other,
}

struct ImportMetadata {
    kind: Option<String>,
    tensors: u64,
    // None means absent; Some(None) means present but not an unambiguous unsigned value.
    split_no: Option<Option<u64>>,
    split_count: Option<Option<u64>>,
}

fn import_metadata(path: &Path) -> Option<ImportMetadata> {
    let f = File::open(path).ok()?;
    let mut r = R { inner: BufReader::with_capacity(1 << 16, f) };
    let mut magic = [0u8; 4];
    r.exact(&mut magic)?;
    if &magic != b"GGUF" {
        return None;
    }
    let version = r.u32()?;
    if !(2..=3).contains(&version) {
        return None;
    }
    let tensors = r.u64()?;
    let kv_count = r.u64()?;
    if kv_count > MAX_KV {
        return None;
    }
    let mut metadata = ImportMetadata { kind: None, tensors, split_no: None, split_count: None };
    for _ in 0..kv_count {
        let key = r.string()?;
        let t = r.u32()?;
        if key == "general.type" && t == 8 {
            metadata.kind = Some(r.string()?);
        } else if key == "split.no" || key == "split.count" {
            let slot = if key == "split.no" { &mut metadata.split_no } else { &mut metadata.split_count };
            let value = match t {
                2 => {
                    let mut bytes = [0; 2];
                    r.exact(&mut bytes)?;
                    Some(u64::from(u16::from_le_bytes(bytes)))
                }
                4 => Some(u64::from(r.u32()?)),
                _ => {
                    r.skip_value(t)?;
                    None
                }
            };
            *slot = Some(if slot.is_none() { value } else { None });
        } else {
            r.skip_value(t)?;
        }
    }
    Some(metadata)
}

/// Classify using the header's zero-based shard position. An empty first shard is only
/// a candidate; its sibling set must be checked before it can establish a base model.
pub(crate) fn import_role(path: &Path) -> ImportRole {
    use ImportRole::{Adapter, MetadataOnlyFirst, Other, PrimaryModel, WeightShard};
    let Some(metadata) = import_metadata(path) else { return Other };
    let model = metadata.kind.as_deref().is_some_and(|kind| kind.eq_ignore_ascii_case("model"));
    if metadata.kind.as_deref().is_some_and(|kind| kind.eq_ignore_ascii_case("adapter")) {
        return Adapter;
    }
    match (metadata.split_no, metadata.split_count) {
        (Some(Some(0)), Some(Some(count @ 2..))) if model && metadata.tensors == 0 => MetadataOnlyFirst { count },
        (Some(Some(0)), Some(Some(2..))) | (None, None) | (Some(Some(0)), Some(Some(1)))
            if model && metadata.tensors > 0 => PrimaryModel,
        (Some(Some(index @ 1..)), Some(Some(count))) if index < count && metadata.tensors > 0
            && (model || metadata.kind.is_none()) => WeightShard { index, count },
        _ => Other,
    }
}

/// The `general.type` metadata of a readable GGUF file.
pub fn general_type(path: &Path) -> Option<String> {
    import_metadata(path)?.kind
}

/// Whether `path` is a GGUF LoRA adapter (`general.type=adapter`).
pub fn is_adapter(path: &Path) -> bool {
    general_type(path).is_some_and(|t| t.eq_ignore_ascii_case("adapter"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A GGUF header with the given string metadata and one tensor, built byte by byte.
    fn gguf(kv: &[(&str, &str)]) -> Vec<u8> {
        fn s(out: &mut Vec<u8>, v: &str) {
            out.extend((v.len() as u64).to_le_bytes());
            out.extend(v.as_bytes());
        }
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend(1u64.to_le_bytes()); // tensor count
        out.extend((kv.len() as u64).to_le_bytes());
        for (k, v) in kv {
            s(&mut out, k);
            out.extend(8u32.to_le_bytes());
            s(&mut out, v);
        }
        s(&mut out, "blk.0.w");
        out.extend(2u32.to_le_bytes());
        out.extend(4u64.to_le_bytes());
        out.extend(4u64.to_le_bytes());
        out.extend(0u32.to_le_bytes());
        out.extend(0u64.to_le_bytes());
        out
    }

    #[test]
    fn an_adapter_header_is_read_and_a_model_header_is_not_mistaken() {
        let dir = tempfile::tempdir().unwrap();
        let adapter = dir.path().join("P3-LoRA-r2-F16.gguf");
        std::fs::write(&adapter, gguf(&[("general.architecture", "llama"), ("general.type", "adapter")])).unwrap();
        assert_eq!(general_type(&adapter).as_deref(), Some("adapter"));
        assert!(is_adapter(&adapter));

        let model = dir.path().join("model.gguf");
        std::fs::write(&model, gguf(&[("general.architecture", "llama"), ("general.type", "model")])).unwrap();
        assert_eq!(general_type(&model).as_deref(), Some("model"));
        assert!(!is_adapter(&model));

        // no type at all: a model, as most model files are written
        let plain = dir.path().join("plain.gguf");
        std::fs::write(&plain, gguf(&[("general.architecture", "llama")])).unwrap();
        assert_eq!(general_type(&plain), None);
        assert!(!is_adapter(&plain));

        // not a GGUF, truncated, missing: no judgement
        let junk = dir.path().join("junk.gguf");
        std::fs::write(&junk, b"not a model at all").unwrap();
        assert_eq!(general_type(&junk), None);
        assert!(!is_adapter(&junk));
        assert!(!is_adapter(&dir.path().join("nope.gguf")));
    }
}
