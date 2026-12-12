//! What a `.basalt` pack says about itself, read from the file's own `meta` section.
//!
//! A pack is a container (the layout in `include/basalt/core/model_format.hpp`, and its Python side
//! `tools/model_file.py`): a 64-byte header, a table of 128-byte section records inside the first 64 KiB, then the
//! sections themselves. One section is `meta`, a JSON object holding the source model's metadata as `gguf_kv` — the
//! keys the engine itself reads (`general.architecture`, `<arch>.attention.key_length`, `<arch>.attention.head_count_kv`,
//! `<arch>.context_length`, ...).
//!
//! Plinth reads it **read-only**, to say what a launch can prove instead of what a name or a version suggests: no
//! engine runs, no GPU is touched, nothing is written and nothing is downloaded. What the file does not state stays
//! unknown (`None`) — this module never fills a width in from a model name, a digest table or a version.
//!
//! Every figure here is the pack's own; nothing in this file decides anything. The judge is
//! [`crate::kvsupport`].

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde_json::Value;

/// `BASALTMF`.
const MAGIC: &[u8; 8] = b"BASALTMF";
/// `sizeof(FileHeader)`: magic[8], version u32, n_sections u32, file_bytes u64, reserved[40].
const HEADER_BYTES: u64 = 64;
/// `sizeof(SectionEntry)`: name[64], offset u64, bytes u64, sha256[32], reserved[16].
const ENTRY_BYTES: u64 = 128;
/// `kHeaderBytes`: the header and the whole section table live in the first 64 KiB.
const TABLE_BYTES: u64 = 64 << 10;
/// The most sections the table can hold (`kMaxSections`).
const MAX_SECTIONS: u32 = ((TABLE_BYTES - HEADER_BYTES) / ENTRY_BYTES) as u32;
/// The section this module reads.
const META: &str = "meta";
/// A `meta` section larger than this is not read: a JSON object of a model's tensors is a few megabytes, and a file
/// that claims hundreds of megabytes of it is not something to load into memory on a plan.
const META_MAX_BYTES: u64 = 64 << 20;

/// What one pack's `meta` section states. Every field is the file's own; `None` is "the file does not say".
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

/// Why a pack's metadata could not be read, in one sentence. Nothing is refused for this: a pack whose `meta` cannot
/// be read still runs, and every figure that needed it stays unknown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable(pub String);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The pack's own metadata, or why it could not be read.
pub fn read(pack: &Path) -> Result<PackMeta, Unreadable> {
    let mut f = std::fs::File::open(pack).map_err(|e| Unreadable(format!("the pack could not be opened ({e})")))?;
    let len = f.metadata().map_err(|e| Unreadable(format!("the pack's size could not be read ({e})")))?.len();
    let mut head = [0u8; 64];
    f.read_exact(&mut head).map_err(|e| Unreadable(format!("the pack's header could not be read ({e})")))?;
    if &head[..8] != MAGIC {
        return Err(Unreadable("the file does not start with the .basalt magic (BASALTMF)".into()));
    }
    let version = u32::from_le_bytes([head[8], head[9], head[10], head[11]]);
    let sections = u32::from_le_bytes([head[12], head[13], head[14], head[15]]);
    if sections == 0 || sections > MAX_SECTIONS {
        return Err(Unreadable(format!("the pack's header names {sections} sections, and a section table holds at most {MAX_SECTIONS}")));
    }
    let mut table = vec![0u8; (sections as u64 * ENTRY_BYTES) as usize];
    f.read_exact(&mut table).map_err(|e| Unreadable(format!("the pack's section table could not be read ({e})")))?;
    let mut found = None;
    for entry in table.chunks_exact(ENTRY_BYTES as usize) {
        let name = entry[..64].split(|b| *b == 0).next().unwrap_or(&[]);
        if name == META.as_bytes() {
            let offset = u64::from_le_bytes(entry[64..72].try_into().unwrap());
            let bytes = u64::from_le_bytes(entry[72..80].try_into().unwrap());
            found = Some((offset, bytes));
            break;
        }
    }
    let (offset, bytes) = found.ok_or_else(|| Unreadable("the pack has no `meta` section".into()))?;
    if bytes == 0 {
        return Err(Unreadable("the pack's `meta` section is empty".into()));
    }
    if bytes > META_MAX_BYTES {
        return Err(Unreadable(format!("the pack's `meta` section is {bytes} bytes, more than this reader loads ({META_MAX_BYTES})")));
    }
    if offset.checked_add(bytes).is_none_or(|end| end > len) {
        return Err(Unreadable(format!("the pack's `meta` section ({offset} + {bytes}) reaches past the file's {len} bytes")));
    }
    f.seek(SeekFrom::Start(offset)).map_err(|e| Unreadable(format!("the pack's `meta` section could not be reached ({e})")))?;
    let mut raw = vec![0u8; bytes as usize];
    f.read_exact(&mut raw).map_err(|e| Unreadable(format!("the pack's `meta` section could not be read ({e})")))?;
    let json: Value = serde_json::from_slice(&raw).map_err(|e| Unreadable(format!("the pack's `meta` section is not JSON ({e})")))?;
    Ok(of(&json, version))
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

    fn write_pack(path: &Path, version: u32, sections: &[(&str, &[u8])]) {
        use std::io::Write;
        let mut f = std::fs::File::create(path).unwrap();
        f.write_all(&[0u8; TABLE_BYTES as usize]).unwrap();
        let mut entries = Vec::new();
        for (name, body) in sections {
            let offset = f.stream_position().unwrap();
            f.write_all(body).unwrap();
            let mut entry = [0u8; ENTRY_BYTES as usize];
            entry[..name.len()].copy_from_slice(name.as_bytes());
            entry[64..72].copy_from_slice(&offset.to_le_bytes());
            entry[72..80].copy_from_slice(&(body.len() as u64).to_le_bytes());
            entries.push(entry);
        }
        let len = f.stream_position().unwrap();
        let mut head = [0u8; HEADER_BYTES as usize];
        head[..8].copy_from_slice(MAGIC);
        head[8..12].copy_from_slice(&version.to_le_bytes());
        head[12..16].copy_from_slice(&(entries.len() as u32).to_le_bytes());
        head[16..24].copy_from_slice(&len.to_le_bytes());
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(&head).unwrap();
        for e in entries {
            f.write_all(&e).unwrap();
        }
    }

    fn qwen4_meta() -> Value {
        json!({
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
        })
    }

    #[test]
    fn the_pack_states_its_own_widths_and_length() {
        let t = tempfile::tempdir().unwrap();
        let pack = t.path().join("m.basalt");
        write_pack(&pack, 2, &[("meta", serde_json::to_vec(&qwen4_meta()).unwrap().as_slice()), ("dense", b"weights")]);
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
    fn a_pack_that_cannot_be_read_says_why_and_is_never_a_figure() {
        let t = tempfile::tempdir().unwrap();
        let not_a_pack = t.path().join("x.basalt");
        std::fs::write(&not_a_pack, [b'G'; 128]).unwrap();
        assert!(read(&not_a_pack).unwrap_err().0.contains("magic"));

        let no_meta = t.path().join("nometa.basalt");
        write_pack(&no_meta, 2, &[("dense", b"weights")]);
        assert!(read(&no_meta).unwrap_err().0.contains("no `meta` section"));

        let broken = t.path().join("broken.basalt");
        write_pack(&broken, 2, &[("meta", b"{not json")]);
        assert!(read(&broken).unwrap_err().0.contains("not JSON"));

        let absent = t.path().join("absent.basalt");
        assert!(read(&absent).is_err());

        // a section that reaches past the file is refused rather than read (under the reader's own size cap)
        let lying = t.path().join("lying.basalt");
        write_pack(&lying, 2, &[("meta", b"{}")]);
        let mut bytes = std::fs::read(&lying).unwrap();
        bytes[64 + 72..64 + 80].copy_from_slice(&(32u64 << 20).to_le_bytes());
        std::fs::write(&lying, &bytes).unwrap();
        assert!(read(&lying).unwrap_err().0.contains("past the file"));
    }
}
