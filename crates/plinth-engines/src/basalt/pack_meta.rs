//! What a `.basalt` pack's own header says about the model it holds.
//!
//! A pack is not a GGUF file: it is a `BASALTMF` container (version 2) whose section table names a `meta` section, and that
//! section is one JSON document with a `gguf_kv` object — the very keys a GGUF header carries (`general.architecture`,
//! `<arch>.context_length`, `<arch>.rope.scaling.*`, …). The converter writes the checkpoint's own
//! `text_config.max_position_embeddings` into `<arch>.context_length` (`tools/convert/checkpoint.py`), so the pack states
//! the length it was built for; Plinth reads that instead of assuming one.
//!
//! Only the header and the `meta` section are read (a few hundred kilobytes of a 34 GB file): no tensor bytes, no hashing,
//! no engine. A file that is not a v2 pack, whose table is implausible, or whose `meta` is larger than [`MAX_META_BYTES`]
//! answers [`None`] — the caller then keeps the length unknown rather than inventing one.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::{Map, Value};

/// The container's signature (`tools/model_file.py`, `MAGIC`).
pub const MAGIC: &[u8; 8] = b"BASALTMF";
/// The only container version this reader takes (`tools/model_file.py`, `VERSION`).
pub const VERSION: u32 = 2;
/// Bytes of the fixed header: `<8sIIQ40s` — magic, version, section count, file bytes, reserved.
const HEADER_BYTES: usize = 64;
/// Bytes of one section table entry: `<64sQQ32s16s` — name, offset, size, SHA-256, reserved.
const ENTRY_BYTES: usize = 128;
/// The table lives in the first 64 KiB (`HEADER_BYTES` of the writer), so it holds at most this many entries.
const MAX_SECTIONS: usize = (64 * 1024 - HEADER_BYTES) / ENTRY_BYTES;
/// The largest `meta` section this reader will read. A bigger one is answered as unknown, never truncated and guessed.
pub const MAX_META_BYTES: u64 = 64 << 20;

/// One section of the table: its name, where it starts and how long it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

/// The container's header and section table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub version: u32,
    pub file_bytes: u64,
    pub sections: Vec<Section>,
}

impl Header {
    pub fn section(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|s| s.name == name)
    }
}

/// What the pack's `meta` section states about the model. Every field is optional: a key the pack leaves out stays
/// `None`, and `None` means unknown — never a default length.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PackFacts {
    pub architecture: Option<String>,
    pub context_length: Option<u64>,
    pub block_count: Option<u64>,
    pub embedding_length: Option<u64>,
    pub expert_count: Option<u64>,
    pub expert_used_count: Option<u64>,
    pub head_count: Option<u64>,
    pub head_count_kv: Option<u64>,
    pub key_length: Option<u64>,
    pub full_attention_interval: Option<u64>,
    pub nextn_predict_layers: Option<u64>,
    /// `<arch>.rope.scaling.type` (`none`, `linear` or `yarn`), when the pack's own metadata already scales positions.
    pub rope_scaling_type: Option<String>,
    /// `<arch>.rope.scaling.factor`, when the pack states one.
    pub rope_scaling_factor: Option<f64>,
    /// `<arch>.rope.scaling.original_context_length` (or `.original_n`), the length that scaling was fitted to.
    pub rope_scaling_original_context: Option<u64>,
    pub rope_freq_base: Option<f64>,
    pub has_chat_template: bool,
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut v = [0u8; 8];
    v.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(v)
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    let mut v = [0u8; 4];
    v.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(v)
}

/// The header and section table of `pack`, or `None` when the file is not a version 2 pack this reader can trust.
pub fn read_header(pack: &Path) -> Option<Header> {
    let mut f = File::open(pack).ok()?;
    let len = f.metadata().ok()?.len();
    let mut head = [0u8; HEADER_BYTES];
    f.read_exact(&mut head).ok()?;
    if &head[..8] != MAGIC {
        return None;
    }
    let version = u32_at(&head, 8);
    if version != VERSION {
        return None;
    }
    let count = u32_at(&head, 12) as usize;
    if count == 0 || count > MAX_SECTIONS {
        return None;
    }
    let file_bytes = u64_at(&head, 16);
    // A table that claims more bytes than the file holds, or a file that is shorter than its own header, is not a pack.
    if file_bytes > len || len < (HEADER_BYTES + count * ENTRY_BYTES) as u64 {
        return None;
    }
    let mut table = vec![0u8; count * ENTRY_BYTES];
    f.read_exact(&mut table).ok()?;
    let mut sections = Vec::with_capacity(count);
    for (i, entry) in table.chunks_exact(ENTRY_BYTES).enumerate() {
        let raw = &entry[..64];
        let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
        let name = String::from_utf8_lossy(&raw[..end]).into_owned();
        let offset = u64_at(entry, 64);
        let size = u64_at(entry, 72);
        // A section that starts or ends past the file cannot be read; a table with one is not a table to trust.
        if name.is_empty() || offset.checked_add(size).is_none_or(|end| end > len) {
            return None;
        }
        let _ = i;
        sections.push(Section { name, offset, size });
    }
    Some(Header { version, file_bytes, sections })
}

/// The `meta` section of `pack` as JSON, or `None` when there is none, it is too large, or it is not a JSON object.
pub fn read_meta(pack: &Path) -> Option<Value> {
    let header = read_header(pack)?;
    let meta = header.section("meta")?;
    if meta.size == 0 || meta.size > MAX_META_BYTES {
        return None;
    }
    let mut f = File::open(pack).ok()?;
    f.seek(SeekFrom::Start(meta.offset)).ok()?;
    let mut buf = vec![0u8; meta.size as usize];
    f.read_exact(&mut buf).ok()?;
    match serde_json::from_slice::<Value>(&buf) {
        Ok(v @ Value::Object(_)) => Some(v),
        _ => None,
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

fn count(v: &Value) -> Option<u64> {
    let n = number(v)?;
    (n.is_finite() && n >= 0.0 && n.fract() == 0.0).then_some(n as u64)
}

fn text(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

/// The facts the pack's own `gguf_kv` states, or `None` when the pack has no readable `meta` section.
pub fn facts(pack: &Path) -> Option<PackFacts> {
    let meta = read_meta(pack)?;
    let kv: &Map<String, Value> = meta.get("gguf_kv")?.as_object()?;
    // The architecture is `general.architecture`; a pack that leaves it out is read by the one key family it does carry.
    let arch = kv.get("general.architecture").and_then(text).or_else(|| {
        kv.keys()
            .find_map(|k| k.strip_suffix(".context_length").map(str::to_string))
            .or_else(|| kv.keys().find_map(|k| k.strip_suffix(".block_count").map(str::to_string)))
    })?;
    let get = |suffix: &str| kv.get(&format!("{arch}.{suffix}"));
    Some(PackFacts {
        architecture: Some(arch.clone()),
        context_length: get("context_length").and_then(count),
        block_count: get("block_count").and_then(count),
        embedding_length: get("embedding_length").and_then(count),
        expert_count: get("expert_count").and_then(count),
        expert_used_count: get("expert_used_count").and_then(count),
        head_count: get("attention.head_count").and_then(count),
        head_count_kv: get("attention.head_count_kv").and_then(count),
        key_length: get("attention.key_length").and_then(count),
        full_attention_interval: get("full_attention_interval").and_then(count),
        nextn_predict_layers: get("nextn_predict_layers").and_then(count),
        rope_scaling_type: get("rope.scaling.type").and_then(text),
        rope_scaling_factor: get("rope.scaling.factor").and_then(number),
        rope_scaling_original_context: get("rope.scaling.original_context_length")
            .or_else(|| get("rope.scaling.original_n"))
            .and_then(count),
        rope_freq_base: get("rope.freq_base").and_then(number),
        has_chat_template: kv.contains_key("tokenizer.chat_template"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Writes a version 2 container with the sections given, the way `tools/model_file.py` lays one out.
    fn write_pack(path: &Path, sections: &[(&str, Vec<u8>)]) {
        let mut f = File::create(path).unwrap();
        f.write_all(&[0u8; 64 * 1024]).unwrap();
        let mut entries = Vec::new();
        for (name, data) in sections {
            let off = f.stream_position().unwrap();
            let aligned = off.div_ceil(2 << 20) * (2 << 20);
            f.write_all(&vec![0u8; (aligned - off) as usize]).unwrap();
            f.write_all(data).unwrap();
            entries.push((name.to_string(), aligned, data.len() as u64));
        }
        let end = f.stream_position().unwrap();
        let mut head = Vec::new();
        head.extend_from_slice(MAGIC);
        head.extend_from_slice(&VERSION.to_le_bytes());
        head.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        head.extend_from_slice(&end.to_le_bytes());
        head.extend_from_slice(&[0u8; 40]);
        for (name, off, size) in &entries {
            let mut n = [0u8; 64];
            n[..name.len()].copy_from_slice(name.as_bytes());
            head.extend_from_slice(&n);
            head.extend_from_slice(&off.to_le_bytes());
            head.extend_from_slice(&size.to_le_bytes());
            head.extend_from_slice(&[0u8; 48]);
        }
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(&head).unwrap();
    }

    fn meta(kv: serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(&serde_json::json!({ "format": "basalt", "version": 2, "gguf_kv": kv })).unwrap()
    }

    #[test]
    fn the_packs_own_header_states_the_context_it_was_built_for() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("a.basalt");
        write_pack(
            &pack,
            &[
                ("experts", vec![1u8; 16]),
                (
                    "meta",
                    meta(serde_json::json!({
                        "general.architecture": "qwen4exp",
                        "qwen4exp.block_count": 41,
                        "qwen4exp.context_length": 1048576,
                        "qwen4exp.attention.head_count_kv": 2,
                        "qwen4exp.attention.key_length": 256,
                        "qwen4exp.rope.freq_base": 1000000.0
                    })),
                ),
            ],
        );
        let f = facts(&pack).expect("the pack states its facts");
        assert_eq!(f.architecture.as_deref(), Some("qwen4exp"));
        assert_eq!(f.context_length, Some(1_048_576));
        assert_eq!(f.block_count, Some(41));
        assert_eq!(f.head_count_kv, Some(2));
        assert_eq!(f.key_length, Some(256));
        assert_eq!(f.rope_scaling_type, None, "the pack states no scaling of its own");
    }

    #[test]
    fn a_pack_that_states_a_rope_scaling_says_so() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("scaled.basalt");
        write_pack(
            &pack,
            &[(
                "meta",
                meta(serde_json::json!({
                    "general.architecture": "qwen4exp",
                    "qwen4exp.context_length": 262144,
                    "qwen4exp.rope.scaling.type": "yarn",
                    "qwen4exp.rope.scaling.factor": 4.0,
                    "qwen4exp.rope.scaling.original_context_length": 65536
                })),
            )],
        );
        let f = facts(&pack).unwrap();
        assert_eq!(f.rope_scaling_type.as_deref(), Some("yarn"));
        assert_eq!(f.rope_scaling_factor, Some(4.0));
        assert_eq!(f.rope_scaling_original_context, Some(65_536));
    }

    #[test]
    fn a_file_that_is_not_a_v2_pack_or_has_no_meta_answers_unknown() {
        let d = tempfile::tempdir().unwrap();
        let not_a_pack = d.path().join("x.basalt");
        std::fs::write(&not_a_pack, b"GGUF").unwrap();
        assert_eq!(facts(&not_a_pack), None);

        let no_meta = d.path().join("nometa.basalt");
        write_pack(&no_meta, &[("experts", vec![0u8; 8])]);
        assert_eq!(read_header(&no_meta).map(|h| h.sections.len()), Some(1));
        assert_eq!(facts(&no_meta), None);

        let other_version = d.path().join("v1.basalt");
        write_pack(&other_version, &[("meta", meta(serde_json::json!({ "general.architecture": "qwen4exp" })))]);
        let mut f = File::options().write(true).open(&other_version).unwrap();
        f.seek(SeekFrom::Start(8)).unwrap();
        f.write_all(&1u32.to_le_bytes()).unwrap();
        assert_eq!(read_header(&other_version), None);

        // a table that claims a section past the end of the file is not a table to trust
        let lying = d.path().join("lying.basalt");
        write_pack(&lying, &[("meta", meta(serde_json::json!({ "general.architecture": "qwen4exp" })))]);
        let mut f = File::options().write(true).open(&lying).unwrap();
        f.seek(SeekFrom::Start((HEADER_BYTES + 72) as u64)).unwrap();
        f.write_all(&(1u64 << 40).to_le_bytes()).unwrap();
        assert_eq!(read_header(&lying), None);
    }

    #[test]
    fn a_pack_without_a_context_key_leaves_the_length_unknown() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("quiet.basalt");
        write_pack(&pack, &[("meta", meta(serde_json::json!({ "general.architecture": "qwen4exp", "qwen4exp.block_count": 41 })))]);
        let f = facts(&pack).unwrap();
        assert_eq!(f.context_length, None, "unknown stays unknown");
        assert_eq!(f.block_count, Some(41));
    }
}
