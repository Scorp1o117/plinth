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
//!
//! The same table answers the other question a start has to get right (issue #282): whether the pack carries the vision
//! tower Basalt reads ([`VISION_SECTION`]), see [`vision_tower`]. It is a fact of the file, not of its name.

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
/// The section Basalt reads its vision tower from (the converter writes the projector into it; see the crate docs of
/// [`crate::basalt`]). This is the engine's own contract: a pack that names the tower anywhere else is not read as having one.
pub const VISION_SECTION: &str = "vision/mmproj";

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
///
/// Every entry is bounded before it is used: the table itself has to fit in the container the header declares, a section may not
/// start inside the header or the table, may not end past the container's own end, and two sections may not share bytes. A table
/// that breaks one of these is not a table to trust, so the whole file answers `None` — the caller then knows nothing rather
/// than something it made up.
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
    let table_end = (HEADER_BYTES + count * ENTRY_BYTES) as u64;
    // A container that claims more bytes than the file holds is not a pack. A container that states no size of its own
    // (`0`) states nothing, and then the file's own length is the bound; either way the table has to fit inside it.
    if file_bytes > len {
        return None;
    }
    let limit = if file_bytes == 0 { len } else { file_bytes };
    if limit < table_end {
        return None;
    }
    let mut table = vec![0u8; count * ENTRY_BYTES];
    f.read_exact(&mut table).ok()?;
    let mut sections = Vec::with_capacity(count);
    for entry in table.chunks_exact(ENTRY_BYTES) {
        let raw = &entry[..64];
        let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
        let name = String::from_utf8_lossy(&raw[..end]).into_owned();
        let offset = u64_at(entry, 64);
        let size = u64_at(entry, 72);
        // A section that starts inside the header or the table, or that ends past the container's own end, cannot be read.
        let end = offset.checked_add(size)?;
        if name.is_empty() || offset < table_end || end > limit {
            return None;
        }
        sections.push(Section { name, offset, size });
    }
    // Two sections that share bytes are not two sections: the table is not one this reader can trust either.
    let mut spans: Vec<(u64, u64)> = sections.iter().map(|s| (s.offset, s.offset + s.size)).collect();
    spans.sort_unstable();
    if spans.windows(2).any(|w| w[1].0 < w[0].1) {
        return None;
    }
    Some(Header { version, file_bytes, sections })
}

/// What a pack's own section table says about pictures — and only what it says.
///
/// `Unknown` is a real answer and is never turned into one of the other two: a file that is not a v2 pack, whose table is
/// implausible, or whose `vision/mmproj` entry holds no bytes is a pack Plinth cannot read pictures from *or* rule them out for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionTower {
    /// The table names a `vision/mmproj` section that holds bytes.
    Tower { size: u64 },
    /// The table was read and names no `vision/mmproj` section: the pack was converted without the tower.
    NoTower,
    /// The table could not be read (or names an empty section): nothing is known.
    Unknown,
}

/// Whether `pack`'s own section table names the vision tower Basalt reads ([`VISION_SECTION`]). Only the header and the
/// section table are read: no tensor bytes, no hashing, no engine.
pub fn vision_tower(pack: &Path) -> VisionTower {
    let Some(header) = read_header(pack) else { return VisionTower::Unknown };
    match header.section(VISION_SECTION) {
        Some(s) if s.size > 0 => VisionTower::Tower { size: s.size },
        // an entry with no bytes says nothing: it is neither a tower nor the absence of one
        Some(_) => VisionTower::Unknown,
        None => VisionTower::NoTower,
    }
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

    /// The table is bounded before anything reads it: a section inside the header or the table, a section past the
    /// container's own end, and two sections sharing bytes are all refused, so nothing is read from an address the
    /// header does not account for.
    #[test]
    fn a_section_table_outside_its_own_bounds_is_not_a_table_to_trust() {
        let d = tempfile::tempdir().unwrap();
        let good = d.path().join("good.basalt");
        write_pack(&good, &[("experts", vec![7u8; 32]), ("meta", meta(serde_json::json!({ "general.architecture": "qwen4exp" })))]);
        let header = read_header(&good).expect("the written pack reads");
        assert_eq!(header.sections.len(), 2);

        // a section that starts inside the table
        let inside = d.path().join("inside.basalt");
        std::fs::copy(&good, &inside).unwrap();
        let mut f = File::options().write(true).open(&inside).unwrap();
        f.seek(SeekFrom::Start(HEADER_BYTES as u64 + 64)).unwrap();
        f.write_all(&0u64.to_le_bytes()).unwrap();
        assert_eq!(read_header(&inside), None, "a section that starts at byte 0 is refused");

        // a section that ends past the container's own end
        let past = d.path().join("past.basalt");
        std::fs::copy(&good, &past).unwrap();
        let mut f = File::options().write(true).open(&past).unwrap();
        f.seek(SeekFrom::Start(HEADER_BYTES as u64 + 64)).unwrap();
        f.write_all(&header.file_bytes.to_le_bytes()).unwrap();
        assert_eq!(read_header(&past), None, "a section that starts at the very end is refused");

        // two sections that share bytes
        let shared = d.path().join("shared.basalt");
        std::fs::copy(&good, &shared).unwrap();
        let mut f = File::options().write(true).open(&shared).unwrap();
        // the second entry's offset becomes the first entry's offset
        f.seek(SeekFrom::Start((HEADER_BYTES + ENTRY_BYTES) as u64 + 64)).unwrap();
        f.write_all(&header.sections[0].offset.to_le_bytes()).unwrap();
        assert_eq!(read_header(&shared), None, "two sections over the same bytes are refused");

        // a container that claims more bytes than the file holds
        let bigger = d.path().join("bigger.basalt");
        std::fs::copy(&good, &bigger).unwrap();
        let mut f = File::options().write(true).open(&bigger).unwrap();
        f.seek(SeekFrom::Start(16)).unwrap();
        f.write_all(&(1u64 << 50).to_le_bytes()).unwrap();
        assert_eq!(read_header(&bigger), None);
    }

    /// The tower is a fact of the pack's own table: present, absent, or unknown — never a guess from a name.
    #[test]
    fn the_vision_tower_is_read_from_the_section_table_and_never_guessed() {
        let d = tempfile::tempdir().unwrap();
        let with = d.path().join("with-tower.basalt");
        write_pack(&with, &[("experts", vec![1u8; 16]), ("meta", meta(serde_json::json!({ "general.architecture": "qwen4exp" }))), (VISION_SECTION, vec![9u8; 64])]);
        assert_eq!(vision_tower(&with), VisionTower::Tower { size: 64 });

        let without = d.path().join("no-tower.basalt");
        write_pack(&without, &[("experts", vec![1u8; 16]), ("meta", meta(serde_json::json!({ "general.architecture": "qwen4exp" })))]);
        assert_eq!(vision_tower(&without), VisionTower::NoTower);

        // a file that is not a pack at all, and one whose table cannot be trusted, say nothing
        let junk = d.path().join("junk.basalt");
        std::fs::write(&junk, b"not a pack").unwrap();
        assert_eq!(vision_tower(&junk), VisionTower::Unknown);
        let missing = d.path().join("missing.basalt");
        assert_eq!(vision_tower(&missing), VisionTower::Unknown);

        // an entry with no bytes is neither a tower nor the absence of one
        let empty = d.path().join("empty-tower.basalt");
        write_pack(&empty, &[(VISION_SECTION, vec![])]);
        assert_eq!(vision_tower(&empty), VisionTower::Unknown);

        // another name is not the engine's contract: a `vision/other` section is not read as a tower
        let other = d.path().join("other.basalt");
        write_pack(&other, &[("vision/other", vec![9u8; 64])]);
        assert_eq!(vision_tower(&other), VisionTower::NoTower);
    }
}
