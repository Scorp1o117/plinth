//! One reader for what a `.basalt` pack says about itself: its header, its section table and its `meta` section.
//!
//! A pack is not a GGUF file. It is a `BASALTMF` container (version 2) whose section table names a `meta` section, and
//! that section is one JSON document with a `gguf_kv` object — the very keys a GGUF header carries
//! (`general.architecture`, `<arch>.attention.key_length`, `<arch>.attention.head_count_kv`, `<arch>.context_length`,
//! `<arch>.rope.scaling.*`, …). The converter writes the checkpoint's own `text_config.max_position_embeddings` into
//! `<arch>.context_length` (`tools/convert/checkpoint.py`), so the pack states the length it was built for; Plinth reads
//! that instead of assuming one. The layout is `include/basalt/core/model_format.hpp` and its Python side
//! `tools/model_file.py`.
//!
//! **One reader, one parse.** Three callers used to bring readers here (the context/YaRN work, the conversation cache
//! precision and the vision tower of a native pack), each with its own header parser and its own strictness, so the same
//! file could be readable for one and unreadable for the other. There is now one: [`scan`] opens the file once, parses
//! the header once and reads the `meta` section once, and every answer below is a projection of that one pass. The
//! section table is kept ([`Header`], [`Section`], [`read_header`]) for the callers that need a section other than
//! `meta`, and the tower question is answered from that same table ([`vision_tower`], [`vision_tower_of`]).
//!
//! Only the header and the `meta` section are read (a few hundred kilobytes of a 34 GB file): no tensor bytes, no
//! hashing, no engine, no GPU, nothing written. What the file does not state stays unknown (`None`) — this module never
//! fills a width or a length in from a model name, a digest table or a version. Nothing here decides anything: the
//! conversation cache precision is judged by [`crate::kvsupport`].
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
/// The section every caller here reads.
const META: &str = "meta";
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

/// Why a pack could not be read, in one sentence. Nothing is refused for this: a pack whose header or `meta` cannot be
/// read still runs, and every figure that needed it stays unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable(pub String);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// One pass over a pack: its header with the whole section table, and its `meta` section as JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct Container {
    pub header: Header,
    /// The `meta` section as a JSON object, or why there is none to read. The header still stands when this is an
    /// `Err`: a pack with an unreadable `meta` is still a pack whose sections can be named.
    pub meta: Result<Value, Unreadable>,
}

/// What the pack's `meta` section states about the model, for the context and the launch. Every field is optional: a
/// key the pack leaves out stays `None`, and `None` means unknown — never a default length.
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

/// What the pack's `meta` section states for the conversation cache precision. Every field is the file's own; `None` is
/// "the file does not say". This is a projection of the same parsed `meta` as [`PackFacts`], not a second parse.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackMeta {
    /// The container's format version (`FileHeader::version`); 2 is the format this reader knows.
    pub format_version: u32,
    /// `gguf_kv["general.architecture"]`, the architecture the engine's adapters are named for.
    pub architecture: Option<String>,
    /// `<arch>.attention.key_length`: the width of one attention head, the number the engine's own KV formats are
    /// checked against.
    pub head_dim: Option<u64>,
    /// `<arch>.attention.head_count_kv`: how many key/value heads the model has.
    pub head_count_kv: Option<u64>,
    /// `<arch>.context_length`: the model's own trained length.
    pub context_length: Option<u64>,
    /// How many source tensors `meta.tensors` lists.
    pub tensors: Option<usize>,
}

impl PackMeta {
    /// Whether the file states this architecture.
    pub fn is_arch(&self, arch: &str) -> bool {
        self.architecture.as_deref() == Some(arch)
    }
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

fn open(pack: &Path) -> Result<(File, u64), Unreadable> {
    let f = File::open(pack).map_err(|e| Unreadable(format!("the pack could not be opened ({e})")))?;
    let len = f.metadata().map_err(|e| Unreadable(format!("the pack's size could not be read ({e})")))?.len();
    Ok((f, len))
}

/// The header and the whole section table, from the file's first bytes. A file that is not a version 2 pack, whose
/// table is implausible, or that names a section reaching past its own end is not a pack this reader trusts.
fn header_from(f: &mut File, len: u64) -> Result<Header, Unreadable> {
    let mut head = [0u8; HEADER_BYTES];
    f.read_exact(&mut head).map_err(|e| Unreadable(format!("the pack's header could not be read ({e})")))?;
    if &head[..8] != MAGIC {
        return Err(Unreadable("the file does not start with the .basalt magic (BASALTMF)".into()));
    }
    let version = u32_at(&head, 8);
    if version != VERSION {
        return Err(Unreadable(format!("this reader takes container version {VERSION}; the file says {version}")));
    }
    let count = u32_at(&head, 12) as usize;
    if count == 0 || count > MAX_SECTIONS {
        return Err(Unreadable(format!("the pack's header names {count} sections, and a section table holds at most {MAX_SECTIONS}")));
    }
    let file_bytes = u64_at(&head, 16);
    let table_end = (HEADER_BYTES + count * ENTRY_BYTES) as u64;
    // A table that claims more bytes than the file holds, or a file shorter than its own header and table, is not a pack.
    if file_bytes > len {
        return Err(Unreadable(format!("the pack's header says {file_bytes} bytes, and the file holds {len}")));
    }
    // A container that states no size of its own (`0`) states nothing, and then the file's own length is the bound;
    // either way the table has to fit inside it.
    let limit = if file_bytes == 0 { len } else { file_bytes };
    if limit < table_end {
        return Err(Unreadable(format!("the pack's header says {file_bytes} bytes and {count} sections, and the file holds {len}")));
    }
    let mut table = vec![0u8; count * ENTRY_BYTES];
    f.read_exact(&mut table).map_err(|e| Unreadable(format!("the pack's section table could not be read ({e})")))?;
    let mut sections = Vec::with_capacity(count);
    for entry in table.chunks_exact(ENTRY_BYTES) {
        let raw = &entry[..64];
        let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
        let name = String::from_utf8_lossy(&raw[..end]).into_owned();
        let offset = u64_at(entry, 64);
        let size = u64_at(entry, 72);
        // A section that starts inside the header or the table, or that ends past the container's own end, cannot be
        // read; a table with one is not a table to trust.
        if name.is_empty() {
            return Err(Unreadable("the pack's section table names a section with no name".into()));
        }
        if offset < table_end {
            return Err(Unreadable(format!("the pack's section table names a section ({name:?} at {offset}) that starts inside the header or the table")));
        }
        if offset.checked_add(size).is_none_or(|end| end > limit) {
            return Err(Unreadable(format!("the pack's section table names a section ({name:?} at {offset} + {size}) that reaches past the file's {len} bytes")));
        }
        sections.push(Section { name, offset, size });
    }
    // Two sections that share bytes are not two sections: the table is not one this reader can trust either.
    let mut spans: Vec<(u64, u64)> = sections.iter().map(|s| (s.offset, s.offset + s.size)).collect();
    spans.sort_unstable();
    if spans.windows(2).any(|w| w[1].0 < w[0].1) {
        return Err(Unreadable("the pack's section table names two sections over the same bytes".into()));
    }
    Ok(Header { version, file_bytes, sections })
}

/// The `meta` section as a JSON object, read from where the table says it is.
fn meta_from(f: &mut File, header: &Header) -> Result<Value, Unreadable> {
    let meta = header.section(META).ok_or_else(|| Unreadable("the pack has no `meta` section".into()))?;
    if meta.size == 0 {
        return Err(Unreadable("the pack's `meta` section is empty".into()));
    }
    if meta.size > MAX_META_BYTES {
        return Err(Unreadable(format!("the pack's `meta` section is {} bytes, more than this reader loads ({MAX_META_BYTES})", meta.size)));
    }
    f.seek(SeekFrom::Start(meta.offset)).map_err(|e| Unreadable(format!("the pack's `meta` section could not be reached ({e})")))?;
    let mut buf = vec![0u8; meta.size as usize];
    f.read_exact(&mut buf).map_err(|e| Unreadable(format!("the pack's `meta` section could not be read ({e})")))?;
    match serde_json::from_slice::<Value>(&buf) {
        Ok(v @ Value::Object(_)) => Ok(v),
        Ok(_) => Err(Unreadable("the pack's `meta` section is not a JSON object".into())),
        Err(e) => Err(Unreadable(format!("the pack's `meta` section is not JSON ({e})"))),
    }
}

/// One pass over a pack: the file is opened once, the header and its section table are parsed once, and the `meta`
/// section is read once. Every answer below comes from this, so two callers can never disagree about the same file.
pub fn scan(pack: &Path) -> Result<Container, Unreadable> {
    let (mut f, len) = open(pack)?;
    let header = header_from(&mut f, len)?;
    let meta = meta_from(&mut f, &header);
    Ok(Container { header, meta })
}

/// The header and section table of `pack`, without reading any section. `None` when the file is not a version 2 pack
/// this reader can trust.
pub fn read_header(pack: &Path) -> Option<Header> {
    let (mut f, len) = open(pack).ok()?;
    header_from(&mut f, len).ok()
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

/// What an already read section table says about pictures, so a caller that scanned the pack once asks the same one
/// pass instead of opening the file again.
pub fn vision_tower_of(header: &Header) -> VisionTower {
    match header.section(VISION_SECTION) {
        Some(s) if s.size > 0 => VisionTower::Tower { size: s.size },
        // an entry with no bytes says nothing: it is neither a tower nor the absence of one
        Some(_) => VisionTower::Unknown,
        None => VisionTower::NoTower,
    }
}

/// Whether `pack`'s own section table names the vision tower Basalt reads ([`VISION_SECTION`]). Only the header and the
/// section table are read: no tensor bytes, no hashing, no engine.
pub fn vision_tower(pack: &Path) -> VisionTower {
    match read_header(pack) {
        Some(header) => vision_tower_of(&header),
        None => VisionTower::Unknown,
    }
}

/// The `meta` section of `pack` as JSON, or `None` when there is none, it is too large, or it is not a JSON object.
pub fn read_meta(pack: &Path) -> Option<Value> {
    scan(pack).ok()?.meta.ok()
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
    facts_of(&read_meta(pack)?)
}

/// [`facts`] of an already parsed `meta` object, so a caller that scanned the pack once can ask for both answers
/// without reading the file again.
pub fn facts_of(meta: &Value) -> Option<PackFacts> {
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

/// The pack's own metadata for the conversation cache precision, or why it could not be read.
pub fn read(pack: &Path) -> Result<PackMeta, Unreadable> {
    let container = scan(pack)?;
    let meta = container.meta?;
    Ok(of(&meta, container.header.version))
}

/// The [`PackMeta`] of an already parsed `meta` object (the reader's own parsing, split out so a fixture can be checked
/// without writing a file).
pub fn of(meta: &Value, format_version: u32) -> PackMeta {
    let kv = meta.get("gguf_kv").and_then(Value::as_object);
    let arch = kv.and_then(|k| k.get("general.architecture")).and_then(Value::as_str).map(str::to_string);
    // the widths are looked up under the architecture the file itself names; a key the file leaves out stays unknown
    let keyed = |suffix: &str| -> Option<u64> {
        let prefix = arch.as_deref()?;
        let v = kv?.get(&format!("{prefix}.{suffix}"))?;
        // a GGUF reader may keep a number as a number or as its text; both are the file's own value
        v.as_u64().or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
    };
    let (head_dim, head_count_kv, context_length) = (keyed("attention.key_length"), keyed("attention.head_count_kv"), keyed("context_length"));
    PackMeta {
        format_version,
        architecture: arch,
        head_dim,
        head_count_kv,
        context_length,
        tensors: meta.get("tensors").and_then(Value::as_object).map(serde_json::Map::len),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    /// Writes a version 2 container with the sections given, the way `tools/model_file.py` lays one out: a 64 KiB head
    /// holding the header and the table, then every section on a 2 MiB boundary.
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

    fn qwen4_meta() -> Vec<u8> {
        serde_json::to_vec(&json!({
            "format": 2,
            "gguf_kv": {
                "general.architecture": "qwen4exp",
                "qwen4exp.attention.head_count": 16,
                "qwen4exp.attention.head_count_kv": 2,
                "qwen4exp.attention.key_length": 256,
                "qwen4exp.context_length": 1048576,
                "general.sampling.temp": 1.0
            },
            "tensors": { "token_embd.weight": { "shape": [1, 2] }, "output.weight": { "shape": [1, 2] } }
        }))
        .unwrap()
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
    fn the_pack_states_its_own_widths_and_length() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("m.basalt");
        write_pack(&pack, &[("meta", qwen4_meta()), ("dense", b"weights".to_vec())]);
        let m = read(&pack).unwrap();
        assert_eq!(m.format_version, 2);
        assert_eq!(m.architecture.as_deref(), Some("qwen4exp"));
        assert_eq!(m.head_dim, Some(256));
        assert_eq!(m.head_count_kv, Some(2));
        assert_eq!(m.context_length, Some(1_048_576));
        assert_eq!(m.tensors, Some(2));
        assert!(m.is_arch("qwen4exp"));
    }

    #[test]
    fn a_number_kept_as_text_is_still_the_files_own_value() {
        let m = of(&json!({ "gguf_kv": { "general.architecture": "qwen4exp", "qwen4exp.attention.key_length": "256" } }), 2);
        assert_eq!(m.head_dim, Some(256));
    }

    #[test]
    fn what_the_file_leaves_out_stays_unknown() {
        let m = of(&json!({ "gguf_kv": { "general.architecture": "qwen4exp" } }), 2);
        assert_eq!((m.head_dim, m.head_count_kv, m.context_length, m.tensors), (None, None, None, None));
        // and no architecture at all: no key is guessed from another one
        let m = of(&json!({ "gguf_kv": { "qwen4exp.attention.key_length": 256 } }), 2);
        assert_eq!((m.architecture.as_deref(), m.head_dim), (None, None));
    }

    #[test]
    fn one_pass_answers_both_callers_and_keeps_the_section_table() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("one.basalt");
        write_pack(&pack, &[("experts", vec![7u8; 32]), ("meta", qwen4_meta())]);
        // one scan: the header with its whole table, and the `meta` section
        let c = scan(&pack).expect("the pack is read once");
        assert_eq!(c.header.version, VERSION);
        assert_eq!(c.header.sections.len(), 2);
        assert_eq!(c.header.section("experts").map(|s| s.size), Some(32));
        assert_eq!(c.header.section("meta").map(|s| s.size), Some(qwen4_meta().len() as u64));
        // the two projections of that one parse agree with what the two entry points answer
        let meta = c.meta.clone().expect("the `meta` section is JSON");
        let (f, m) = (facts_of(&meta).expect("facts"), of(&meta, c.header.version));
        assert_eq!(Some(f.clone()), facts(&pack), "the facts are the same one parse");
        assert_eq!(m, read(&pack).unwrap(), "and so is the precision metadata");
        assert_eq!((f.context_length, m.context_length), (Some(1_048_576), Some(1_048_576)));
        assert_eq!((f.key_length, m.head_dim), (Some(256), Some(256)));
        // the cheap header-only read names the same sections without reading any of them
        assert_eq!(read_header(&pack), Some(c.header));
    }

    #[test]
    fn a_file_that_is_not_a_v2_pack_or_has_no_meta_answers_unknown() {
        let d = tempfile::tempdir().unwrap();
        // a file that is long enough to hold a header but does not start with the container's signature
        let not_a_pack = d.path().join("x.basalt");
        std::fs::write(&not_a_pack, [b'G'; 128]).unwrap();
        assert_eq!(facts(&not_a_pack), None);
        assert_eq!(read_header(&not_a_pack), None);
        assert!(read(&not_a_pack).unwrap_err().0.contains("magic"));

        // a file shorter than the header says so instead of guessing
        let stub = d.path().join("stub.basalt");
        std::fs::write(&stub, b"GGUF").unwrap();
        assert_eq!(read_header(&stub), None);
        assert!(read(&stub).unwrap_err().0.contains("header"));

        let no_meta = d.path().join("nometa.basalt");
        write_pack(&no_meta, &[("experts", vec![0u8; 8])]);
        assert_eq!(read_header(&no_meta).map(|h| h.sections.len()), Some(1));
        assert_eq!(facts(&no_meta), None);
        assert!(read(&no_meta).unwrap_err().0.contains("no `meta` section"));

        let other_version = d.path().join("v1.basalt");
        write_pack(&other_version, &[("meta", meta(serde_json::json!({ "general.architecture": "qwen4exp" })))]);
        let mut f = File::options().write(true).open(&other_version).unwrap();
        f.seek(SeekFrom::Start(8)).unwrap();
        f.write_all(&1u32.to_le_bytes()).unwrap();
        assert_eq!(read_header(&other_version), None);
        assert!(read(&other_version).unwrap_err().0.contains("version 2"));

        // a table that claims a section past the end of the file is not a table to trust
        let lying = d.path().join("lying.basalt");
        write_pack(&lying, &[("meta", meta(serde_json::json!({ "general.architecture": "qwen4exp" })))]);
        let mut f = File::options().write(true).open(&lying).unwrap();
        f.seek(SeekFrom::Start((HEADER_BYTES + 72) as u64)).unwrap();
        f.write_all(&(1u64 << 40).to_le_bytes()).unwrap();
        assert_eq!(read_header(&lying), None);
        assert!(read(&lying).unwrap_err().0.contains("past the file"));

        // a `meta` section that is not JSON, and one that is empty, are both said rather than read
        let broken = d.path().join("broken.basalt");
        write_pack(&broken, &[("meta", b"{not json".to_vec())]);
        assert!(read(&broken).unwrap_err().0.contains("not JSON"));
        assert_eq!(read_meta(&broken), None);
        assert_eq!(read_header(&broken).map(|h| h.sections.len()), Some(1), "the header still stands");

        let empty = d.path().join("empty.basalt");
        write_pack(&empty, &[("meta", Vec::new())]);
        assert!(read(&empty).unwrap_err().0.contains("empty"));

        let absent = d.path().join("absent.basalt");
        assert!(read(&absent).is_err());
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

    #[test]
    fn one_pack_states_a_million_tokens_and_256_wide_heads_and_nvfp4_is_judged_from_it() {
        // The joint sample: the pack's own `meta` says the native context (1,048,576) and the head width nvfp4 needs
        // (256), and the one judge answers an explicit nvfp4 from exactly those readings — no name, no version, no
        // digest list. Nothing here runs an engine.
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("joint.basalt");
        write_pack(&pack, &[("experts", vec![0u8; 16]), ("meta", qwen4_meta())]);
        let c = scan(&pack).unwrap();
        let meta = c.meta.clone().unwrap();
        let f = facts_of(&meta).unwrap();
        let m = of(&meta, c.header.version);
        assert_eq!(f.context_length, Some(1_048_576), "the native context is the pack's own");
        assert_eq!(m.context_length, Some(1_048_576));
        assert_eq!(m.head_dim, Some(256));

        let facts = crate::kvsupport::Facts {
            pack: Some(m),
            native_pack: true,
            cards: crate::kvsupport::Evidence::Known(1),
            ..crate::kvsupport::Facts::default()
        };
        let decision = crate::kvsupport::decide(crate::types::EngineId::Basalt, Some(crate::types::CacheType::Nvfp4), &facts);
        assert_eq!(decision.word, Some("nvfp4"), "the request is passed on as the engine's own word");
        assert_eq!(decision.applied, Some(crate::types::CacheType::Nvfp4));
        assert!(decision.notes.iter().any(|n| n.key == "params.kv_note.head_width_ok"), "the head width is confirmed from the pack");
        assert!(decision.notes.iter().any(|n| n.key == "params.kv_note.build_unknown"), "and the build stays unknown, never a guess");
        assert!(decision.notes.iter().any(|n| n.key == "params.kv_note.requested_not_reported"), "what is written is the requested value");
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
        assert!(read(&inside).unwrap_err().0.contains("inside the header or the table"));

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
        assert!(read(&shared).unwrap_err().0.contains("same bytes"));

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

    /// The joint sample of the three branches: one scan answers the context, the conversation cache precision and the
    /// vision tower — the file is opened once and parsed once, and the three answers cannot disagree.
    #[test]
    fn one_scan_answers_the_context_the_precision_and_the_vision_tower() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("joint-three.basalt");
        write_pack(&pack, &[("experts", vec![0u8; 16]), ("meta", qwen4_meta()), (VISION_SECTION, vec![9u8; 64])]);
        let c = scan(&pack).expect("the pack is read once");
        let meta = c.meta.clone().expect("the `meta` section is JSON");
        // the three projections of the one pass
        let f = facts_of(&meta).expect("facts");
        let m = of(&meta, c.header.version);
        let tower = vision_tower_of(&c.header);
        assert_eq!(f.context_length, Some(1_048_576), "1M tokens, the pack's own");
        assert_eq!(m.head_dim, Some(256), "the width nvfp4 is judged against");
        assert_eq!(tower, VisionTower::Tower { size: 64 }, "and the tower the table names");
        // and the same answers through the entry points that open the file themselves
        assert_eq!(vision_tower(&pack), tower);
        assert_eq!(facts(&pack), Some(f));
        assert_eq!(read(&pack).unwrap(), m);
        // the judge of the precision is given that same reading
        let facts = crate::kvsupport::Facts {
            pack: Some(m),
            native_pack: true,
            cards: crate::kvsupport::Evidence::Known(1),
            ..crate::kvsupport::Facts::default()
        };
        let decision = crate::kvsupport::decide(crate::types::EngineId::Basalt, Some(crate::types::CacheType::Nvfp4), &facts);
        assert_eq!(decision.word, Some("nvfp4"));
    }
}
