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
        self.skip_bytes(len)
    }
    fn skip_bytes(&mut self, mut left: u64) -> Option<()> {
        let mut buf = [0u8; 8192];
        while left > 0 {
            let n = usize::try_from(left.min(buf.len() as u64)).ok()?;
            self.exact(&mut buf[..n])?;
            left -= n as u64;
        }
        Some(())
    }
    fn unsigned(&mut self, t: u32) -> Option<u64> {
        match t {
            0 => Some(u64::from(self.u8()?)),
            1 => i64::from(self.u8()? as i8).try_into().ok(),
            2 => {
                let mut b = [0u8; 2];
                self.exact(&mut b)?;
                Some(u64::from(u16::from_le_bytes(b)))
            }
            3 => {
                let mut b = [0u8; 2];
                self.exact(&mut b)?;
                i64::from(i16::from_le_bytes(b)).try_into().ok()
            }
            4 => Some(u64::from(self.u32()?)),
            5 => i64::from(self.u32()? as i32).try_into().ok(),
            10 => Some(self.u64()?),
            11 => i64::try_from(self.u64()? as i64).ok().and_then(|v| v.try_into().ok()),
            _ => None,
        }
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
    WeightedFirst { count: u64 },
    MetadataOnlyFirst { count: u64 },
    WeightShard { index: u64, count: u64 },
    Other,
}

struct ImportMetadata {
    kind: Option<String>,
    architecture: Option<String>,
    tensors: u64,
    // None means absent; Some(None) means present but not an unambiguous unsigned value.
    split_no: Option<Option<u64>>,
    split_count: Option<Option<u64>>,
}

impl ImportMetadata {
    /// A vision projector header: llama.cpp's `clip`/`mmproj` architecture, or a projector type.
    /// Such a file is never a base model however it is named.
    fn is_projector(&self) -> bool {
        self.kind.as_deref().is_some_and(|kind| kind.eq_ignore_ascii_case("mmproj") || kind.eq_ignore_ascii_case("projector"))
            || self.architecture.as_deref().is_some_and(|arch| arch.eq_ignore_ascii_case("clip") || arch.eq_ignore_ascii_case("mmproj"))
    }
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
    let mut metadata = ImportMetadata { kind: None, architecture: None, tensors, split_no: None, split_count: None };
    for _ in 0..kv_count {
        let key = r.string()?;
        let t = r.u32()?;
        if key == "general.type" && t == 8 {
            metadata.kind = Some(r.string()?);
        } else if key == "general.architecture" && t == 8 {
            metadata.architecture = Some(r.string()?);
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
    use ImportRole::{Adapter, MetadataOnlyFirst, Other, PrimaryModel, WeightShard, WeightedFirst};
    let Some(metadata) = import_metadata(path) else { return Other };
    // Most model GGUFs have no `general.type` at all; only an explicit adapter (or an
    // unknown type) is not a base model.
    let model = metadata.kind.as_deref().is_none_or(|kind| kind.eq_ignore_ascii_case("model"));
    if metadata.kind.as_deref().is_some_and(|kind| kind.eq_ignore_ascii_case("adapter")) {
        return Adapter;
    }
    if metadata.is_projector() {
        return Other;
    }
    // An untyped split header still has to agree with a shard-shaped filename: a canonical
    // later part whose header declares split 0 is a wrong-position file, not a second base model.
    let untyped = metadata.kind.is_none();
    let named_part = path.file_name().and_then(|n| n.to_str()).and_then(plinth_core::shard::parse_shard_name);
    let named = |index: u64, count: u64| !untyped || named_part.as_ref().is_none_or(|part| u64::from(part.index) == index + 1 && u64::from(part.total) == count);
    match (metadata.split_no, metadata.split_count) {
        (Some(Some(0)), Some(Some(count @ 2..))) if model && metadata.tensors == 0 && named(0, count) => MetadataOnlyFirst { count },
        (Some(Some(0)), Some(Some(count @ 2..))) if model && metadata.tensors > 0 && named(0, count) => WeightedFirst { count },
        (None, None) | (Some(Some(0)), Some(Some(1))) if model && metadata.tensors > 0 => PrimaryModel,
        (Some(Some(index @ 1..)), Some(Some(count))) if index < count && metadata.tensors > 0 && model && named(index, count) => WeightShard { index, count },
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

/// What a GGUF header says about a file whose name suggests a draft companion.
///
/// The file name is only a hint (issue #163): a repository that ships full quants with embedded
/// multi-token-prediction layers can put `MTP` in the model file's own name. The header proves what
/// the file actually is: a full model has a base trunk (layers before the next-token layers) and
/// embedded MTP/next-token weights; a pure draft has only draft layers and no base trunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GgufStructure {
    /// A complete base model with embedded MTP/next-token layers (the `MTP` in its name names a feature).
    CompleteModelWithMtp,
    /// Only draft/MTP layers: no base transformer trunk (a true companion draft layer).
    DraftOnly,
    /// Not a readable model header, or the structure does not prove either side.
    Other,
}

fn block_index(name: &str) -> Option<u64> {
    let rest = name.strip_prefix("blk.")?;
    let (index, tail) = rest.split_once('.')?;
    if tail.is_empty() || index.is_empty() || !index.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    index.parse().ok()
}

fn tensor_has_draft_word(name: &str) -> bool {
    const WORDS: [&str; 6] = ["mtp", "nextn", "draft", "dflash", "dflash2", "eagle"];
    name
        .split(['.', '_', '-', '/', '\\'])
        .filter(|w| !w.is_empty())
        .any(|w| WORDS.contains(&w))
}

/// Read the metadata and tensor names of a local GGUF header (no tensor data) and classify its
/// base-trunk and draft-layer structure. Returns [`GgufStructure::Other`] for unreadable or
/// non-GGUF files, adapters and projectors.
pub fn structure(path: &Path) -> GgufStructure {
    use GgufStructure::{CompleteModelWithMtp, DraftOnly, Other};
    fn read(path: &Path) -> Option<GgufStructure> {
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
        if tensors > 1_000_000 || kv_count > MAX_KV {
            return None;
        }
        let mut kind: Option<String> = None;
        let mut arch: Option<String> = None;
        let mut block_keys: Vec<(String, u64)> = Vec::new();
        let mut nextn_keys: Vec<(String, u64)> = Vec::new();
        let mut split_count: Option<u64> = None;
        let mut split_no: Option<u64> = None;
        for _ in 0..kv_count {
            let key = r.string()?;
            let t = r.u32()?;
            if key == "general.type" && t == 8 {
                kind = Some(r.string()?);
            } else if key == "general.architecture" && t == 8 {
                arch = Some(r.string()?);
            } else if key == "split.count" && matches!(t, 0 | 1 | 2 | 3 | 4 | 5 | 10 | 11) {
                split_count = Some(r.unsigned(t)?);
            } else if key == "split.no" && matches!(t, 0 | 1 | 2 | 3 | 4 | 5 | 10 | 11) {
                split_no = Some(r.unsigned(t)?);
            } else if key.ends_with(".block_count") || key.ends_with(".nextn_predict_layers") {
                if matches!(t, 0 | 1 | 2 | 3 | 4 | 5 | 10 | 11) {
                    let value = r.unsigned(t)?;
                    if key.ends_with(".block_count") {
                        block_keys.push((key, value));
                    } else {
                        nextn_keys.push((key, value));
                    }
                } else {
                    r.skip_value(t)?;
                }
            } else {
                r.skip_value(t)?;
            }
        }
        if kind.as_deref().is_some_and(|k| k.eq_ignore_ascii_case("adapter") || k.eq_ignore_ascii_case("mmproj")) {
            return Some(Other);
        }
        let arch_lower = arch.as_deref().map(str::to_ascii_lowercase);
        let pick = |keys: &[(String, u64)], suffix: &str| -> Option<u64> {
            if let Some(a) = &arch_lower {
                let want = format!("{a}.{suffix}");
                return keys.iter().find(|(k, _)| k.eq_ignore_ascii_case(&want)).map(|(_, v)| *v);
            }
            (keys.len() == 1).then(|| keys[0].1)
        };
        let block_count = pick(&block_keys, "block_count");
        let nextn = pick(&nextn_keys, "nextn_predict_layers");
        let trunk_blocks = match (block_count, nextn) {
            (Some(blocks), Some(layers)) if layers > 0 && blocks >= layers => Some(blocks - layers),
            (Some(blocks), _) => Some(blocks),
            _ => None,
        };
        let mut parsed = 0u64;
        let mut draft_named = 0u64;
        let mut trunk_block_tensors = 0u64;
        let mut nextn_block_tensors = 0u64;
        for _ in 0..tensors {
            let name = r.string()?.to_ascii_lowercase();
            let n_dims = r.u32()?;
            if n_dims > 8 {
                return None;
            }
            r.skip_bytes(u64::from(n_dims) * 8 + 4 + 8)?;
            parsed += 1;
            let draft_name = tensor_has_draft_word(&name);
            if draft_name {
                draft_named += 1;
            }
            if let Some(index) = block_index(&name) {
                match trunk_blocks {
                    Some(trunk) if index < trunk => {
                        if !draft_name {
                            trunk_block_tensors += 1;
                        }
                    }
                    Some(_) => nextn_block_tensors += 1,
                    None => {
                        if !draft_name {
                            trunk_block_tensors += 1;
                        }
                    }
                }
            }
        }
        let metadata_trunk = matches!((block_count, nextn), (Some(b), Some(n)) if n > 0 && b > n);
        // A shard of a multi-file model can hold only the next-token layer's weights (or no tensors at all); its
        // header still states the full model's trunk block count, and the other shard carries the base layers.
        let split_part = split_count.is_some_and(|count| count > 1) || split_no.is_some_and(|no| no > 0);
        if metadata_trunk && split_part {
            return Some(CompleteModelWithMtp);
        }
        // Every tensor is in a draft namespace (`mtp.*`, `nextn.*`, ...): no base model weights.
        if parsed > 0 && draft_named == parsed {
            return Some(DraftOnly);
        }
        // An assistant/draft architecture declares as many next-token layers as all of its blocks.
        if let (Some(blocks), Some(layers)) = (block_count, nextn) {
            if blocks > 0 && layers > 0 && layers >= blocks {
                return Some(DraftOnly);
            }
        }
        let metadata_draft = nextn.is_some_and(|n| n > 0);
        let has_trunk = trunk_block_tensors > 0 || (parsed == 0 && metadata_trunk);
        let has_draft = metadata_draft || draft_named > 0 || nextn_block_tensors > 0;
        if has_trunk && has_draft {
            return Some(CompleteModelWithMtp);
        }
        if parsed > 0 && trunk_block_tensors == 0 && has_draft {
            return Some(DraftOnly);
        }
        Some(Other)
    }
    read(path).unwrap_or(Other)
}

/// The role of a model file at `path`: the same name rule as [`plinth_core::native::file_role`],
/// refined by the GGUF header when the name leaves it open. A full model with embedded
/// MTP/next-token layers is the model, not a companion; a pure draft stays a draft; a GGUF whose
/// header declares a projector (`clip`/`mmproj`, or a projector type) is a vision companion even
/// when its filename has no projector spelling; an unreadable header keeps the conservative name
/// rule (true draft protection, issues #163/#170).
pub fn file_role(path: &Path) -> plinth_core::native::PackRole {
    file_role_with_arch(path).0
}

/// The library can label a main model from the same header read used to check for projectors.
/// The optional architecture is descriptive only. It never changes the file role.
pub fn file_role_with_arch(path: &Path) -> (plinth_core::native::PackRole, Option<String>) {
    use plinth_core::native::PackRole;
    let name = path.file_name().and_then(|n| n.to_str()).map(str::to_owned).unwrap_or_else(|| path.to_string_lossy().into_owned());
    let role = plinth_core::native::file_role(&path.to_string_lossy());
    if role == PackRole::Draft && structure(path) == GgufStructure::CompleteModelWithMtp {
        return (PackRole::Main, None);
    }
    if role == PackRole::Main && name.to_ascii_lowercase().ends_with(".gguf") {
        if let Some(metadata) = import_metadata(path) {
            if metadata.is_projector() {
                return (PackRole::Vision, None);
            }
            if metadata.kind.as_deref().is_none_or(|kind| kind.eq_ignore_ascii_case("model")) {
                return (role, metadata.architecture);
            }
        }
    }
    (role, None)
}

/// Whether `path` is a companion of a model family rather than a model, with a draft-named GGUF
/// verified against its header (see [`file_role`]).
pub fn is_companion(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).map(str::to_owned).unwrap_or_else(|| path.to_string_lossy().into_owned());
    let lower = name.to_ascii_lowercase();
    plinth_core::native::is_ninfer_override_table(&name)
        || ((plinth_core::native::is_pack(&name) || lower.ends_with(".gguf")) && file_role(path).is_sidecar())
}

/// Whether `path` is a true GGUF draft (MTP) layer: its name says draft and its header does not
/// prove a complete model with embedded MTP layers.
pub fn is_gguf_draft(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).map(str::to_owned).unwrap_or_else(|| path.to_string_lossy().into_owned());
    name.to_ascii_lowercase().ends_with(".gguf") && file_role(path) == plinth_core::native::PackRole::Draft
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

    fn structured(arch: &str, kind: Option<&str>, blocks: Option<u32>, nextn: Option<u32>, split: Option<(u32, u32)>, tensors: &[&str]) -> Vec<u8> {
        fn s(out: &mut Vec<u8>, v: &str) {
            out.extend((v.len() as u64).to_le_bytes());
            out.extend(v.as_bytes());
        }
        let mut kvs: Vec<(String, u32, Vec<u8>)> = Vec::new();
        let put_s = |k: String, v: &str, kvs: &mut Vec<(String, u32, Vec<u8>)>| {
            let mut b = Vec::new();
            s(&mut b, v);
            kvs.push((k, 8, b));
        };
        let put_u = |k: String, v: u32, kvs: &mut Vec<(String, u32, Vec<u8>)>| kvs.push((k, 4, v.to_le_bytes().to_vec()));
        if let Some(k) = kind { put_s("general.type".into(), k, &mut kvs); }
        put_s("general.architecture".into(), arch, &mut kvs);
        if let Some(b) = blocks { put_u(format!("{arch}.block_count"), b, &mut kvs); }
        if let Some(n) = nextn { put_u(format!("{arch}.nextn_predict_layers"), n, &mut kvs); }
        if let Some((no, count)) = split { put_u("split.no".into(), no, &mut kvs); put_u("split.count".into(), count, &mut kvs); }
        let mut out = b"GGUF".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((tensors.len() as u64).to_le_bytes());
        out.extend((kvs.len() as u64).to_le_bytes());
        for (k, t, v) in &kvs { s(&mut out, k); out.extend(t.to_le_bytes()); out.extend(v); }
        for name in tensors {
            s(&mut out, name);
            out.extend(1u32.to_le_bytes());
            out.extend(4u64.to_le_bytes());
            out.extend(0u32.to_le_bytes());
            out.extend(0u64.to_le_bytes());
        }
        out
    }

    /// The name word `MTP` is checked against the GGUF header: a complete trunk with embedded next-token layers is
    /// the model; only draft layers stay a companion; an unreadable header keeps the conservative name rule.
    #[test]
    fn draft_named_files_are_classified_by_their_header_structure() {
        use plinth_core::native::PackRole;
        let dir = tempfile::tempdir().unwrap();
        let full_name = "Qwen3.8-27B-TBrill-TurboFCFusion-735-882-Here-Uncen-NEO-CODER-MAX-MTP-Q8_0.gguf";
        let full = dir.path().join(full_name);
        let bytes = structured("qwen35", Some("model"), Some(65), Some(1), None, &["token_embd.weight", "blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"]);
        std::fs::write(&full, &bytes).unwrap();
        assert_eq!(structure(&full), GgufStructure::CompleteModelWithMtp);
        assert_eq!(file_role(&full), PackRole::Main);
        assert!(!is_companion(&full));
        assert!(!is_gguf_draft(&full));
        // no general.type still complete
        let plain = dir.path().join("Plain-MTP-Q8_0.gguf");
        std::fs::write(&plain, structured("qwen35", None, Some(65), Some(1), None, &["blk.0.attn_q.weight", "blk.64.nextn.eh_proj.weight"])).unwrap();
        assert_eq!(file_role(&plain), PackRole::Main);

        let mtp = dir.path().join("mtp-Qwen4-Q8_0.gguf");
        std::fs::write(&mtp, structured("qwen4exp-mtp", None, Some(1), None, None, &["mtp.fc_embedding.weight", "mtp.layers.0.self_attn.q_proj.weight"])).unwrap();
        assert_eq!(structure(&mtp), GgufStructure::DraftOnly);
        assert_eq!(file_role(&mtp), PackRole::Draft);
        assert!(is_companion(&mtp) && is_gguf_draft(&mtp));

        let assistant = dir.path().join("assistant-mtp.gguf");
        std::fs::write(&assistant, structured("gemma4-assistant", Some("model"), Some(2), Some(2), None, &["token_embd.weight", "blk.0.attn_norm.weight", "nextn.pre_projection.weight"])).unwrap();
        assert_eq!(structure(&assistant), GgufStructure::DraftOnly);
        assert_eq!(file_role(&assistant), PackRole::Draft);

        // Split shards: a later shard can hold only next-token weights; the header's split count and trunk block
        // count still say it is part of the complete model.
        let shard = dir.path().join("Split-MTP-00002-of-00002.gguf");
        std::fs::write(&shard, structured("qwen35", Some("model"), Some(65), Some(1), Some((1, 2)), &["blk.64.attn_q.weight"])).unwrap();
        assert_eq!(structure(&shard), GgufStructure::CompleteModelWithMtp);
        assert_eq!(file_role(&shard), PackRole::Main);

        // Name-only fallback: unreadable, adapter and native companions keep the previous classifications.
        let junk = dir.path().join("Junk-MTP.gguf");
        std::fs::write(&junk, b"GGUF").unwrap();
        assert_eq!(structure(&junk), GgufStructure::Other);
        assert_eq!(file_role(&junk), PackRole::Draft);
        let adapter = dir.path().join("Adapter-MTP.gguf");
        std::fs::write(&adapter, structured("llama", Some("adapter"), None, None, None, &["blk.0.attn_q.weight"])).unwrap();
        assert_eq!(structure(&adapter), GgufStructure::Other);
        assert_eq!(file_role(&adapter), PackRole::Draft);
        let mmproj = dir.path().join("mmproj-BF16.gguf");
        std::fs::write(&mmproj, structured("clip", Some("mmproj"), None, None, None, &["mm.0.weight"])).unwrap();
        assert_eq!(file_role(&mmproj), PackRole::Vision);
        assert!(is_companion(&mmproj));
        let pack = dir.path().join("MTP/Qwen4-MTP.strata");
        assert_eq!(file_role(&pack), PackRole::Draft);
        assert!(!is_gguf_draft(&pack));
        let table = dir.path().join("demo.ngram-q8.ninfer");
        assert!(is_companion(&table));
        assert_eq!(file_role(&table), PackRole::Draft);
        let base = dir.path().join("demo.ninfer");
        assert!(!is_companion(&base), "the base NInfer pack is the model");
        assert_eq!(file_role(&base), PackRole::Main);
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
