//! Isolated candidate for #389: read an Inkling 2 Strata pack's Section 0
//! manifest and preview its five pre-exported o200k tokenizer files.
//!
//! The layout and family fields reuse the old `strata::shapes::pack` parser in
//! the historical development branch (`a118550`).  This module is deliberately
//! read-only and additive: it installs, converts, starts, downloads, and
//! changes nothing; it does not alter the Qwen4 route.  A family is established
//! only from the manifest fields, never from the file or folder name.  Unknown
//! and conflicting evidence are returned as their own outcomes, never guessed.

use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};

/// Decompressed Section 0 manifest cap, matching the public Control 0.1.85
/// contract and the old parser.  The decoder also limits its window.
pub const MAX_MANIFEST_BYTES: u64 = 64 << 20;
pub const MANIFEST_WINDOW_LOG_MAX: u32 = 26;

/// The five files of an Inkling 2 pre-exported o200k tokenizer directory.
pub const O200K_FILES: [&str; 5] = [
    "chat_template.jinja",
    "merges.txt",
    "token_type.json",
    "tokenizer.json",
    "vocab.json",
];

/// The official folder name beside the main pack.  It is an expected location,
/// not a family gate: an explicit tokenizer directory can be passed instead.
pub const INKLING_TOKENIZER_DIR: &str = "strata-tokenizer";

/// This candidate produces a preview only.  It grants no launch support.
pub const INKLING_LAUNCH_WIRED: bool = false;

const HEADER_BYTES: usize = 4096;
const TABLE_ENTRIES: usize = 6;
const TABLE_ENTRY_BYTES: usize = 64;
const LAYOUT_4K: (usize, u64) = (16, 4096);
const LAYOUT_16K: (usize, u64) = (32, 16384);

const MAX_TOKENIZER_JSON: u64 = 1 << 20;
const MAX_VOCAB_JSON: u64 = 32 << 20;
const MAX_TOKEN_TYPE_JSON: u64 = 8 << 20;
const MAX_MERGES: u64 = 32 << 20;

/// Families the old five-shape parser can name from manifest evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackFamily {
    Q4Lite,
    Hy4,
    Inkling2,
    Ling32,
    NemoChonk,
}

impl PackFamily {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Q4Lite => "Qwen4",
            Self::Hy4 => "Hy4",
            Self::Inkling2 => "Inkling 2",
            Self::Ling32 => "Ling 3.2",
            Self::NemoChonk => "NemoChonk",
        }
    }
}

/// Family evidence read from the manifest's six public field paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FamilyEvidence {
    Known(PackFamily),
    Unknown,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestLayout {
    Paged4K,
    Paged16K,
}

impl ManifestLayout {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Paged4K => "4K",
            Self::Paged16K => "16K",
        }
    }
}

/// The parts of a Strata pack manifest this candidate is allowed to read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrataPackManifest {
    pub layout: ManifestLayout,
    /// SHA-256 recorded in header entry 0 and verified over Section 0.
    pub manifest_sha256: String,
    pub family: FamilyEvidence,
    pub embedded_tokenizer: bool,
    pub embedded_chat_template: bool,
}

/// Structural failures when reading or checking the manifest/inputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewError {
    InvalidPath,
    OpenModel,
    StatModel,
    NotRegularFile,
    ShortHeader,
    BadMagic,
    InvalidSections,
    InvalidSectionZeroOffset,
    ShortSectionZero,
    SectionZeroDigestMismatch,
    BadManifestFrame,
    CannotBoundManifestWindow,
    BadCompressedManifest,
    OversizedManifest,
    InvalidManifestJson,
    ManifestNotObject,
}

impl PreviewError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidPath => "expected resolved absolute path",
            Self::OpenModel => "cannot open model",
            Self::StatModel => "cannot stat model",
            Self::NotRegularFile => "expected a regular model file",
            Self::ShortHeader => "short Strata header",
            Self::BadMagic => "bad Strata magic",
            Self::InvalidSections => "invalid or ambiguous Strata sections",
            Self::InvalidSectionZeroOffset => "invalid section zero offset",
            Self::ShortSectionZero => "short section zero",
            Self::SectionZeroDigestMismatch => "section zero digest mismatch",
            Self::BadManifestFrame => "bad manifest frame",
            Self::CannotBoundManifestWindow => "cannot bound manifest window",
            Self::BadCompressedManifest => "bad compressed manifest",
            Self::OversizedManifest => "oversized manifest",
            Self::InvalidManifestJson => "invalid manifest JSON",
            Self::ManifestNotObject => "expected a Strata manifest object",
        }
    }
}

impl fmt::Display for PreviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::error::Error for PreviewError {}

/// State of the five pre-exported o200k files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokenizerPreview {
    Ready {
        dir: PathBuf,
    },
    Missing {
        dir: PathBuf,
        missing: Vec<&'static str>,
    },
    Invalid {
        dir: PathBuf,
        reason: &'static str,
    },
}

impl TokenizerPreview {
    pub fn dir(&self) -> &Path {
        match self {
            Self::Ready { dir } | Self::Missing { dir, .. } | Self::Invalid { dir, .. } => dir,
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

/// Read-only preparation preview for an Inkling 2 native pack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InklingPreparationPreview {
    pub pack: PathBuf,
    pub layout: ManifestLayout,
    pub manifest_sha256: String,
    pub embedded_tokenizer: bool,
    pub embedded_chat_template: bool,
    pub tokenizer_dir: PathBuf,
    pub tokenizer: TokenizerPreview,
    pub tokenizer_ready: bool,
    pub launch_wired: bool,
    pub warnings: Vec<String>,
    pub steps: Vec<String>,
}

/// An explicit result for every possible manifest family, so callers never
/// have to infer a family from names or fall through to another family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InklingPreparationLookup {
    Inkling(InklingPreparationPreview),
    OtherKnownFamily(PackFamily),
    UnknownFamily,
    ConflictingFamily,
}

fn absolute(path: &Path) -> Result<(), PreviewError> {
    if !path.is_absolute()
        || path.components().any(|c| matches!(c, Component::ParentDir))
        || path.to_str().is_none_or(|s| s.contains('\0'))
    {
        return Err(PreviewError::InvalidPath);
    }
    Ok(())
}

fn table_entry(
    header: &[u8; HEADER_BYTES],
    size: u64,
    base: usize,
    page: u64,
) -> Option<(u64, u64, [u8; 32])> {
    let mut ranges: Vec<(u64, u64)> = Vec::new();
    let mut first = None;
    for index in 0..TABLE_ENTRIES {
        let start = base + TABLE_ENTRY_BYTES * index;
        let entry = &header[start..start + TABLE_ENTRY_BYTES];
        let offset = u64::from_le_bytes(entry[..8].try_into().ok()?);
        let len = u64::from_le_bytes(entry[8..16].try_into().ok()?);
        if u32::from_le_bytes(entry[48..52].try_into().ok()?) != index as u32 {
            return None;
        }
        if len == 0 {
            continue;
        }
        let end = offset.checked_add(len)?;
        if offset < HEADER_BYTES as u64
            || offset % page != 0
            || end > size
            || ranges.iter().any(|&(a, b)| offset < b && end > a)
        {
            return None;
        }
        ranges.push((offset, end));
        if index == 0 && len <= MAX_MANIFEST_BYTES {
            first = Some((offset, len, entry[16..48].try_into().ok()?));
        }
    }
    first
}

fn family(word: &str) -> Option<PackFamily> {
    let normalized = word.to_ascii_lowercase().replace(['-', '_', ' ', '.'], "");
    if normalized.contains("inkling") {
        Some(PackFamily::Inkling2)
    } else if normalized.contains("nemochonk") {
        Some(PackFamily::NemoChonk)
    } else if normalized.contains("bailing") || normalized.contains("ling32") {
        Some(PackFamily::Ling32)
    } else if normalized.contains("qwen4moe")
        || normalized.contains("qwen435b")
        || normalized == "qwen4expq4lite"
    {
        Some(PackFamily::Q4Lite)
    } else if normalized.contains("hy4") || normalized.contains("hunyuan") {
        Some(PackFamily::Hy4)
    } else {
        None
    }
}

fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

fn parse_manifest(
    data: Value,
    layout: ManifestLayout,
    manifest_sha256: String,
) -> Result<StrataPackManifest, PreviewError> {
    if !data.is_object() {
        return Err(PreviewError::ManifestNotObject);
    }
    let config = &data["config"];
    let mut detected: Option<PackFamily> = None;
    let mut conflict = false;
    for value in [
        &data["arch"],
        &data["strata_family"],
        &data["model_type"],
        &config["model_type"],
        &config["text_config"]["model_type"],
    ]
    .into_iter()
    .chain(config["architectures"].as_array().into_iter().flatten())
    {
        if let Some(shape) = value.as_str().and_then(family) {
            if let Some(other) = detected.replace(shape) {
                if other != shape {
                    conflict = true;
                }
            }
        }
    }
    let family = if conflict {
        FamilyEvidence::Conflict
    } else {
        detected.map_or(FamilyEvidence::Unknown, FamilyEvidence::Known)
    };
    Ok(StrataPackManifest {
        layout,
        manifest_sha256,
        family,
        embedded_tokenizer: nonempty(&data["tokenizer_json"]),
        embedded_chat_template: nonempty(&data["chat_template"]),
    })
}

/// Public bound: read Section 0 with the 64 MiB compressed-frame and
/// decompressed-output limit.  A decompression bomb stops at `MAX + 1` bytes.
pub fn inspect_pack_manifest(pack: &Path) -> Result<StrataPackManifest, PreviewError> {
    inspect_pack_manifest_with_limit(pack, MAX_MANIFEST_BYTES)
}

pub(crate) fn inspect_pack_manifest_with_limit(
    pack: &Path,
    max_manifest_bytes: u64,
) -> Result<StrataPackManifest, PreviewError> {
    absolute(pack)?;
    let mut file = File::open(pack).map_err(|_| PreviewError::OpenModel)?;
    let metadata = file.metadata().map_err(|_| PreviewError::StatModel)?;
    if !metadata.is_file() {
        return Err(PreviewError::NotRegularFile);
    }
    let size = metadata.len();
    let mut header = [0u8; HEADER_BYTES];
    file.read_exact(&mut header).map_err(|_| PreviewError::ShortHeader)?;
    if &header[..8] != b"STRATA\0\x01" {
        return Err(PreviewError::BadMagic);
    }
    let (layout, offset, len, expected) = match (
        table_entry(&header, size, LAYOUT_4K.0, LAYOUT_4K.1),
        table_entry(&header, size, LAYOUT_16K.0, LAYOUT_16K.1),
    ) {
        (Some(entry), None) => (ManifestLayout::Paged4K, entry.0, entry.1, entry.2),
        (None, Some(entry)) => (ManifestLayout::Paged16K, entry.0, entry.1, entry.2),
        _ => return Err(PreviewError::InvalidSections),
    };
    file.seek(SeekFrom::Start(offset))
        .map_err(|_| PreviewError::InvalidSectionZeroOffset)?;
    let len = usize::try_from(len).map_err(|_| PreviewError::InvalidSections)?;
    let mut raw = vec![0u8; len];
    file.read_exact(&mut raw).map_err(|_| PreviewError::ShortSectionZero)?;
    if Sha256::digest(&raw).as_slice() != expected.as_slice() {
        return Err(PreviewError::SectionZeroDigestMismatch);
    }
    let mut decoder =
        zstd::stream::read::Decoder::new(&raw[..]).map_err(|_| PreviewError::BadManifestFrame)?;
    decoder
        .window_log_max(MANIFEST_WINDOW_LOG_MAX)
        .map_err(|_| PreviewError::CannotBoundManifestWindow)?;
    let mut text = Vec::new();
    decoder
        .take(max_manifest_bytes.saturating_add(1))
        .read_to_end(&mut text)
        .map_err(|_| PreviewError::BadCompressedManifest)?;
    if text.len() as u64 > max_manifest_bytes {
        return Err(PreviewError::OversizedManifest);
    }
    let data: Value = serde_json::from_slice(&text).map_err(|_| PreviewError::InvalidManifestJson)?;
    parse_manifest(data, layout, hex::encode(expected))
}

fn tokenizer_dir_for(
    pack: &Path,
    explicit: Option<&Path>,
) -> Result<PathBuf, PreviewError> {
    let dir = match explicit {
        Some(dir) => dir.to_path_buf(),
        None => pack
            .parent()
            .ok_or(PreviewError::InvalidPath)?
            .join(INKLING_TOKENIZER_DIR),
    };
    absolute(&dir)?;
    Ok(dir)
}

fn require_file(path: &Path) -> Result<(), &'static str> {
    if !path.is_absolute() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err("expected resolved absolute path");
    }
    if !path.metadata().is_ok_and(|m| m.is_file() && m.len() > 0) {
        return Err("missing or empty selected input");
    }
    Ok(())
}

fn bounded(path: &Path, limit: u64) -> Result<Vec<u8>, &'static str> {
    require_file(path)?;
    let mut buf = Vec::new();
    File::open(path)
        .map_err(|_| "unreadable input")?
        .take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|_| "unreadable input")?;
    if buf.len() as u64 > limit {
        return Err("oversized input");
    }
    Ok(buf)
}

fn small_json(dir: &Path, name: &str, limit: u64) -> Result<Value, &'static str> {
    serde_json::from_slice(&bounded(&dir.join(name), limit)?).map_err(|_| "invalid tokenizer JSON")
}

/// The old `strata::shapes::prepare::validate_ready` checks for shape
/// `Inkling2` (pre `o200k`), lifted verbatim with the same static reasons.
fn validate_o200k_ready(dir: &Path) -> Result<(), &'static str> {
    absolute(dir).map_err(|_| "expected resolved absolute path")?;
    let cfg = small_json(dir, "tokenizer.json", MAX_TOKENIZER_JSON)?;
    if cfg["pre"] != "o200k" || cfg["model"] != "gpt2" {
        return Err("tokenizer belongs to a different family");
    }
    let vocab_size = cfg["vocab_size"]
        .as_u64()
        .filter(|&n| (1..=1_000_000).contains(&n))
        .ok_or("invalid vocabulary size")? as usize;
    let vocab = small_json(dir, "vocab.json", MAX_VOCAB_JSON)?;
    let mut seen = vec![false; vocab_size];
    for id in vocab
        .as_object()
        .filter(|v| v.len() == vocab_size)
        .ok_or("wrong vocabulary size")?
        .values()
    {
        let index = id
            .as_u64()
            .filter(|&x| x < vocab_size as u64)
            .ok_or("bad vocabulary id")? as usize;
        if std::mem::replace(&mut seen[index], true) {
            return Err("duplicate vocabulary id");
        }
    }
    let types = small_json(dir, "token_type.json", MAX_TOKEN_TYPE_JSON)?;
    if !types
        .as_array()
        .is_some_and(|a| a.len() == vocab_size && a.iter().all(Value::is_u64))
    {
        return Err("invalid token types");
    }
    let merges = bounded(&dir.join("merges.txt"), MAX_MERGES)?;
    let lines = std::str::from_utf8(&merges)
        .map_err(|_| "invalid merges")?
        .lines();
    if cfg["n_merges"].as_u64() != Some(lines.count() as u64) {
        return Err("incomplete tokenizer merges");
    }
    require_file(&dir.join("chat_template.jinja"))
}

fn preview_tokenizer(dir: &Path) -> TokenizerPreview {
    if !dir.is_dir() {
        if dir.exists() {
            return TokenizerPreview::Invalid {
                dir: dir.to_path_buf(),
                reason: "tokenizer path is not a directory",
            };
        }
        return TokenizerPreview::Missing {
            dir: dir.to_path_buf(),
            missing: O200K_FILES.to_vec(),
        };
    }
    let missing: Vec<&'static str> = O200K_FILES
        .iter()
        .copied()
        .filter(|name| !dir.join(name).is_file())
        .collect();
    if !missing.is_empty() {
        return TokenizerPreview::Missing {
            dir: dir.to_path_buf(),
            missing,
        };
    }
    match validate_o200k_ready(dir) {
        Ok(()) => TokenizerPreview::Ready {
            dir: dir.to_path_buf(),
        },
        Err(reason) => TokenizerPreview::Invalid {
            dir: dir.to_path_buf(),
            reason,
        },
    }
}

/// Read the pack manifest, then (only for proven Inkling 2) validate the five
/// pre-exported o200k files.  No other family, unknown manifest or conflict is
/// guessed or routed into this preview.
pub fn inkling_preparation_preview(
    pack: &Path,
    tokenizer_dir: Option<&Path>,
) -> Result<InklingPreparationLookup, PreviewError> {
    let manifest = inspect_pack_manifest(pack)?;
    match manifest.family {
        FamilyEvidence::Conflict => return Ok(InklingPreparationLookup::ConflictingFamily),
        FamilyEvidence::Unknown => return Ok(InklingPreparationLookup::UnknownFamily),
        FamilyEvidence::Known(PackFamily::Inkling2) => {}
        FamilyEvidence::Known(other) => return Ok(InklingPreparationLookup::OtherKnownFamily(other)),
    }
    let dir = tokenizer_dir_for(pack, tokenizer_dir)?;
    let tokenizer = preview_tokenizer(&dir);
    let tokenizer_ready = tokenizer.is_ready();
    let mut warnings = Vec::new();
    if manifest.embedded_tokenizer || manifest.embedded_chat_template {
        warnings.push(
            "The manifest carries embedded tokenizer data; this preview does not run a converter and checks the five pre-exported o200k files instead."
                .into(),
        );
    }
    let mut steps = vec![
        format!(
            "{} native pack recognized from its Strata Section 0 manifest ({} layout; manifest SHA-256 {}); the file name was not used.",
            PackFamily::Inkling2.label(),
            manifest.layout.label(),
            manifest.manifest_sha256
        ),
        "Use the five pre-exported o200k tokenizer files as they are; do not add a Qwen4 PLE table or convert with pre=qwen35."
            .into(),
    ];
    match &tokenizer {
        TokenizerPreview::Ready { dir } => steps.push(format!(
            "Tokenizer: all five o200k files validated in {}.",
            dir.display()
        )),
        TokenizerPreview::Missing { dir, missing } => steps.push(format!(
            "Tokenizer: missing {} in {}; put the five pre-exported o200k files there and preview again.",
            missing.join(", "),
            dir.display()
        )),
        TokenizerPreview::Invalid { dir, reason } => steps.push(format!(
            "Tokenizer: {} is not ready ({}); repair it and preview again.",
            dir.display(),
            reason
        )),
    }
    steps.push(
        "Preview only: Inkling 2 engine selection and launch are not wired in this candidate; nothing was installed, converted, downloaded, or started."
            .into(),
    );
    Ok(InklingPreparationLookup::Inkling(InklingPreparationPreview {
        pack: pack.to_path_buf(),
        layout: manifest.layout,
        manifest_sha256: manifest.manifest_sha256,
        embedded_tokenizer: manifest.embedded_tokenizer,
        embedded_chat_template: manifest.embedded_chat_template,
        tokenizer_dir: dir,
        tokenizer,
        tokenizer_ready,
        launch_wired: INKLING_LAUNCH_WIRED,
        warnings,
        steps,
    }))
}

#[cfg(test)]
mod tests;
