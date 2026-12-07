//! The native NVFP4 Basalt pack of Qwen4-35B-A3B: where it comes from, how its patch is applied and how it is got into the library.
//!
//! The main Basalt path for this model is SC117's own native pack, not a pack converted from the GGUF: the engine's W4A4 path reads
//! the native NVFP4 experts with the fast kernels, and a converted file's `Q4_K` / `Q5_K` / `Q8_0` experts go through the slower
//! ones (the measurement in `docs/evidence/basalt-official-vs-ours` puts the converted pack at 0.18 to 0.63 of the native pack's
//! prompt reading and 0.72 to 0.81 of its decoding). The pack is one file of 34.4 GB, and Plinth can also make it from the official
//! base pack of `jesdga/Qwen4-35B-A3B-Basalt` and a 4.17 GB binary delta: the result is bit-identical, and the patch is a third of
//! the download.
//!
//! What this module holds:
//!
//! * the published values, as one [`Spec`] ([`NATIVE`]) and the constants of [`NativePack`] the desktop's notice can point at;
//! * the `BPDELTA1` patch format and a pure-Rust streaming applier ([`apply`]): the source is only read, the output is hashed while
//!   it is written, it lands as `<name>.partial` and is renamed only when its SHA-256 is the published one, so an interrupted or
//!   wrong run leaves no file that looks finished. The write cap, the free-space reserve and `PLINTH_MAX_NEW_BYTES` apply: the
//!   bytes are charged on `<name>.partial` and the record moves to the final name with the rename;
//! * the plan ([`plan`], [`plan_with`]): the patch route while the library holds the official base pack (named by Plinth's digest
//!   record, read once when there is none), else the full pack; and the execution ([`get`], [`get_with`]) with the existing
//!   resumable downloader.
//!
//! The pack lives in `<library>/official/basalt/<file>`, next to the base pack when that is there. A digest record is written for it
//! (by the downloader, or by [`apply`] through [`crate::model_digest::record`] in [`get`]), so the Basalt adapter and later plans
//! know it is the pinned file without reading 34 GB again.
//!
//! The `BPDELTA1` layout, little-endian: a header `<8s32s32sQQ` (`BPDELTA1`, the source SHA-256 as 32 raw bytes, the output SHA-256,
//! the file size (the same for source and output), the number of chunks), then that many records `<QQ>` (`offset`, `length`) in
//! strictly ascending, non-overlapping order, each followed by `length` payload bytes. Bytes no record covers are copied from the
//! source. There are no trailing bytes. The reference applier this was written from is the Python `apply_basalt_delta.py` Gemini酱
//! used for the upload; it is not shipped.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::convert::{CAP_SLACK, SPACE_MARGIN};
use crate::download::{DownloadRequest, Downloader};
use crate::error::{Error, IoContext, Result};
use crate::library::Library;
use crate::model_digest;
use crate::types::ModelFiles;
use plinth_runtime::budget::{Budget, Deleted, Tally};

/// The repository of the full pack and of the patch (Apache-2.0, public).
pub const REPO: &str = "SC117/Qwen4-35B-A3B-abliterated-Basalt";
pub const REVISION: &str = "main";
/// The full native pack: Track A.
pub const FILE: &str = "Qwen4-35B-A3B-abliterated-NVFP4.basalt";
pub const SIZE_BYTES: u64 = 34_384_266_513;
pub const SHA256: &str = "e61ae94815946348d8fa7bbf4de98b756c5b0bd681163989bdafa1ed3782a057";
/// The patch: Track B, applied to the official base pack below. Its output is bit-identical to the full pack.
pub const PATCH_FILE: &str = "delta/basalt-p3-delta.bin";
pub const PATCH_SIZE_BYTES: u64 = 4_171_828_623;
pub const PATCH_SHA256: &str = "c93b38867f1d97d5d4fcca210582694a812e437be2bf088838b292331a0691c2";
pub const PATCH_CHUNKS: u64 = 6_694;
/// The official base pack the patch applies to (`jesdga/Qwen4-35B-A3B-Basalt`).
pub const BASE_REPO: &str = "jesdga/Qwen4-35B-A3B-Basalt";
pub const BASE_FILE: &str = "Qwen4-35B-A3B-NVFP4.basalt";
pub const BASE_SIZE_BYTES: u64 = 34_384_266_513;
pub const BASE_SHA256: &str = "82d6bdee6ec49ecf56ba38c55265d698d0954070ca8089c368820c14bfdd9371";

/// What Gemini酱 measured with Basalt v0.7.1 on the test PC (RTX 5070 Ti, MTP drafter on): tokens per second of three decode
/// runs, the 16K-token prompt read, and the resident experts.
pub const MTP_DECODE_TOK_S: [f64; 3] = [235.7, 337.8, 200.7];
pub const PREFILL_TOK_S: u64 = 9_603;
pub const EXPERTS_GIB: f64 = 16.9;
/// The build and card the pack was measured on. Basalt v0.7.1 is the release Plinth installs; its binary is compiled for sm_120.
pub const REQUIRES: &str = "Basalt v0.7.1 on an NVIDIA RTX 50-series card (sm_120)";
/// One line for the command line.
pub const SPEED: &str = "MTP decode 235.7 / 337.8 / 200.7 tok/s, 16K prompt read 9,603 tok/s, experts 16.9 GiB";

/// Where the native pack, its patch and its base are published: the values the caller of [`plan`] and [`get`] does not choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Spec {
    pub repo: &'static str,
    pub revision: &'static str,
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
    pub patch_file: &'static str,
    pub patch_size: u64,
    pub patch_sha256: &'static str,
    pub patch_chunks: u64,
    pub base_repo: &'static str,
    pub base_file: &'static str,
    pub base_size: u64,
    pub base_sha256: &'static str,
}

/// The published pack of Qwen4-35B-A3B.
pub const NATIVE: Spec = Spec {
    repo: REPO,
    revision: REVISION,
    file: FILE,
    size: SIZE_BYTES,
    sha256: SHA256,
    patch_file: PATCH_FILE,
    patch_size: PATCH_SIZE_BYTES,
    patch_sha256: PATCH_SHA256,
    patch_chunks: PATCH_CHUNKS,
    base_repo: BASE_REPO,
    base_file: BASE_FILE,
    base_size: BASE_SIZE_BYTES,
    base_sha256: BASE_SHA256,
};

/// The native pack a notice or a card recommends: repository, file, size and SHA-256 (the shape `basalt/notice.rs` uses; when the
/// branches are merged its `NATIVE_PACK` points at [`NATIVE_PACK`] here, one line).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativePack {
    pub repo: &'static str,
    pub file: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
}

/// The native Basalt pack of Qwen4-35B-A3B, final values.
pub const NATIVE_PACK: NativePack = NativePack { repo: NATIVE.repo, file: NATIVE.file, size_bytes: NATIVE.size, sha256: NATIVE.sha256 };

/// `<library>/official/basalt`.
pub fn official_dir(lib: &Library) -> PathBuf {
    lib.root().join("official").join("basalt")
}

/// Where the pinned pack lives in this library.
pub fn target(lib: &Library) -> PathBuf {
    official_dir(lib).join(FILE)
}

/// The name the published pack has as a model of its own, in the library and in every sentence that offers it.
pub const MODEL_NAME: &str = "SC117 Qwen4-35B-A3B abliterated, native Basalt pack";

/// The library entry of the native pack as a model of its own: `models/SC117/<pack repo>/main/<file>`, the same layout as every
/// other model, so the models page lists it and chooses it like any other. It is a hardlink to [`target`] (no copy, no new bytes).
pub fn model_entry(lib: &Library) -> PathBuf {
    lib.root().join("models").join("SC117").join("Qwen4-35B-A3B-abliterated-Basalt").join("main").join(FILE)
}

/// Whether this model is the published native pack itself, and not a GGUF that some rule might have been tempted to replace: exactly
/// one `.basalt` shard with the published name and size, whose digest is either unknown (a preview until it is read) or the published
/// one. Nothing about a GGUF, its name or its header makes this true.
pub fn is_model(lib: &Library, model: &ModelFiles) -> bool {
    let Some(p) = model.shards.first() else { return false };
    if model.shards.len() != 1 || !p.extension().is_some_and(|e| e.eq_ignore_ascii_case("basalt")) {
        return false;
    }
    if p.file_name().and_then(|n| n.to_str()) != Some(FILE) || !std::fs::metadata(p).is_ok_and(|m| m.len() == SIZE_BYTES) {
        return false;
    }
    model_digest::known(lib, p).is_none_or(|sha| sha == SHA256)
}

/// The model a native pack file is, for a plan, a start and the approval: its own name, one shard (the pack) and the facts of the
/// model it holds. The file is only measured here; its content is named by a digest record or read once by the caller.
pub fn model_files(pack: &Path) -> Result<ModelFiles> {
    let len = std::fs::metadata(pack).at(pack)?.len();
    let facts = crate::gguf::GgufFacts {
        architecture: Some("qwen4exp".into()),
        block_count: Some(crate::qwen4::PINNED_BLOCK_COUNT),
        full_attention_interval: Some(crate::qwen4::PINNED_ATTENTION_INTERVAL),
        nextn_predict_layers: Some(crate::qwen4::PINNED_NEXTN_LAYERS),
        ..Default::default()
    };
    Ok(ModelFiles { name: MODEL_NAME.into(), shards: vec![pack.to_path_buf()], total_bytes: len, facts, companions: vec![] })
}

/// Puts the pack in the library as a model of its own, once, as a hardlink and with a digest record for that path. The pack itself
/// stays where [`get`] wrote it; choosing the model later is a normal start of the `.basalt` file. Refuses when the entry holds
/// something else instead of overwriting it.
pub fn install_model(lib: &Library) -> Result<PathBuf> {
    let src = target(lib);
    let dst = model_entry(lib);
    if !src.is_file() {
        return Err(Error::Unsupported(format!("The native Basalt pack is not in {} yet, so it cannot be added as a model.", src.display())));
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).at(parent)?;
    }
    if dst.exists() {
        let sha = digest(lib, &dst, true, &crate::adapter::NoProgress)?;
        if sha != SHA256 {
            return Err(Error::Unsupported(format!(
                "{} already holds another file (its SHA-256 is {sha}, not the published {SHA256}). It was not replaced; delete it to have Plinth add the native pack as a model there.",
                dst.display()
            )));
        }
        return Ok(dst);
    }
    std::fs::hard_link(&src, &dst).map_err(|e| Error::Io { path: dst.clone(), source: e })?;
    model_digest::record(lib, &dst, SHA256, model_digest::Origin::Download)?;
    Ok(dst)
}

/// The library entry, when it holds the published pack and its digest is on record for that path (the state in which the models page
/// can choose it like any other model). Reads no file when the record is there.
pub fn installed_model(lib: &Library) -> Option<PathBuf> {
    let p = model_entry(lib);
    (p.is_file() && model_digest::known(lib, &p).as_deref() == Some(SHA256)).then_some(p)
}

/// Whether the GGUF the user selected is proven by content to be the SC117 abliterated file set the native pack holds: the two
/// pinned shards, their sizes and the published SHA-256 on record. Only then may an offer say it is the same model in another
/// format; sizes alone, another content or another model are not that proof.
pub fn selected_is_sc117(lib: &Library, model: &ModelFiles) -> bool {
    crate::qwen4::set_state(lib, model) == crate::qwen4::SetState::Verified
}

/// The native pack offered next to a GGUF on Basalt: the pack is a model of its own, and `same_model` says whether the selected GGUF
/// is proven to be the same weights (SC117's abliterated Qwen4-35B-A3B) or another model that the offer must not describe as a copy.
pub struct Offer {
    pub same_model: bool,
    pub plan: PackPlan,
}

impl Offer {
    pub fn plan(&self) -> &PackPlan {
        &self.plan
    }
}

/// The offer for a GGUF on Basalt, when the library holds no native pack yet or does. `record` is the CLI's and the desktop's rule
/// for reading the official base pack once (see [`plan`]); the selected GGUF's own proof comes from records only ([`selected_is_sc117`]).
pub fn offer(lib: &Library, model: &ModelFiles, free: Option<u64>, record: bool, sink: &dyn Progress) -> Result<Option<Offer>> {
    let is_gguf = model.shards.first().and_then(|p| p.extension()).is_some_and(|e| e.eq_ignore_ascii_case("gguf"));
    if !is_gguf {
        return Ok(None);
    }
    Ok(Some(Offer { same_model: selected_is_sc117(lib, model), plan: plan(lib, free, record, sink)? }))
}

/// The digest Plinth holds for `path`, reading the file once when it holds none (or the record no longer fits the file). Nothing is
/// recorded when `record` is false (the CLI's `--dry-run` writes nothing).
pub fn digest(lib: &Library, path: &Path, record: bool, sink: &dyn Progress) -> Result<String> {
    if let Some(sha) = model_digest::known(lib, path) {
        return Ok(sha);
    }
    if record {
        return model_digest::ensure(lib, "basalt-base", path, sink);
    }
    hash_file(path, sink)
}

/// The SHA-256 of a file, streamed with progress and never recorded (the read-only form [`digest`] uses for a dry run).
pub fn hash_file(path: &Path, sink: &dyn Progress) -> Result<String> {
    let total = std::fs::metadata(path).at(path)?.len();
    let task = "hash basalt-base".to_string();
    let what = format!("Computing the SHA-256 of {} ({:.1} GB) to know which file it is", path.display(), total as f64 / 1e9);
    sink.event(ProgressEvent { task: task.clone(), done_bytes: 0, total_bytes: Some(total), message: Some(what.clone()) });
    let mut f = BufReader::with_capacity(BUF, File::open(path).at(path)?);
    let mut h = Sha256::new();
    let mut buf = vec![0u8; BUF];
    let mut done = 0u64;
    let mut last = Instant::now() - Duration::from_secs(1);
    loop {
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let n = f.read(&mut buf).at(path)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        done += n as u64;
        if last.elapsed() >= Duration::from_millis(250) {
            last = Instant::now();
            sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(what.clone()) });
        }
    }
    Ok(hex::encode(h.finalize()))
}

// ---- the BPDELTA1 format -------------------------------------------------------------------------------------------------------

/// The magic of the patch header.
pub const MAGIC: &[u8; 8] = b"BPDELTA1";
/// 8 magic + 32 source SHA-256 + 32 output SHA-256 + 8 file size + 8 chunk count.
pub const HEADER_BYTES: u64 = 88;
/// Two `u64`s: offset and length.
pub const RECORD_BYTES: u64 = 16;
/// Streaming buffer for the source, the patch payloads and the output.
const BUF: usize = 8 << 20;
/// How often the free space and the cap are checked while the output is written.
const CHECK_EVERY: u64 = 256 << 20;

/// A parsed `BPDELTA1` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchHeader {
    pub src_sha256: [u8; 32],
    pub dst_sha256: [u8; 32],
    pub file_size: u64,
    pub num_chunks: u64,
}

impl PatchHeader {
    pub fn src_hex(&self) -> String {
        hex::encode(self.src_sha256)
    }
    pub fn dst_hex(&self) -> String {
        hex::encode(self.dst_sha256)
    }
}

fn bad(patch: &Path, why: impl Into<String>) -> Error {
    Error::Unsupported(format!("{} is not a usable BPDELTA1 patch: {}", patch.display(), why.into()))
}

fn read_exact_at(f: &mut File, patch: &Path, buf: &mut [u8], what: &str) -> Result<()> {
    f.read_exact(buf).map_err(|e| {
        if e.kind() == std::io::ErrorKind::UnexpectedEof {
            bad(patch, format!("it ends before {what} is complete"))
        } else {
            Error::Io { path: patch.to_path_buf(), source: e }
        }
    })
}

/// The header of a patch, without applying it.
pub fn read_header(patch: &Path) -> Result<PatchHeader> {
    let mut f = File::open(patch).at(patch)?;
    let mut b = [0u8; HEADER_BYTES as usize];
    read_exact_at(&mut f, patch, &mut b, "the header")?;
    header_from(&b, patch)
}

fn header_from(b: &[u8; HEADER_BYTES as usize], patch: &Path) -> Result<PatchHeader> {
    if &b[..8] != MAGIC {
        return Err(bad(patch, "its first eight bytes are not BPDELTA1"));
    }
    let mut src = [0u8; 32];
    src.copy_from_slice(&b[8..40]);
    let mut dst = [0u8; 32];
    dst.copy_from_slice(&b[40..72]);
    let file_size = u64::from_le_bytes(b[72..80].try_into().expect("8 bytes"));
    let num_chunks = u64::from_le_bytes(b[80..88].try_into().expect("8 bytes"));
    Ok(PatchHeader { src_sha256: src, dst_sha256: dst, file_size, num_chunks })
}

/// One record: `length` output bytes at `offset`, taken from the patch instead of the source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record {
    pub offset: u64,
    pub length: u64,
}

/// Reads and validates every record (each followed by its payload) and the exact patch length (no trailing bytes). Nothing is
/// written. The returned records are in the order the file holds them.
pub fn read_records(patch: &Path, header: &PatchHeader) -> Result<Vec<Record>> {
    let patch_len = std::fs::metadata(patch).at(patch)?.len();
    if header.num_chunks > header.file_size {
        return Err(bad(patch, format!("it names {} chunks for a {} byte file", header.num_chunks, header.file_size)));
    }
    let records_end = HEADER_BYTES.checked_add(header.num_chunks.checked_mul(RECORD_BYTES).ok_or_else(|| bad(patch, "the chunk count is too large"))?).ok_or_else(|| bad(patch, "the chunk count is too large"))?;
    if patch_len < records_end {
        return Err(bad(patch, format!("it is {patch_len} bytes, shorter than its {} records ({records_end} bytes)", header.num_chunks)));
    }
    let mut f = File::open(patch).at(patch)?;
    f.seek(SeekFrom::Start(HEADER_BYTES)).at(patch)?;
    let mut records = Vec::with_capacity(header.num_chunks.min(1 << 20) as usize);
    let mut cursor = 0u64;
    let mut offset_in_file = HEADER_BYTES;
    let mut b = [0u8; RECORD_BYTES as usize];
    for i in 0..header.num_chunks {
        read_exact_at(&mut f, patch, &mut b, &format!("record {i} is complete"))?;
        let offset = u64::from_le_bytes(b[..8].try_into().expect("8 bytes"));
        let length = u64::from_le_bytes(b[8..].try_into().expect("8 bytes"));
        if length == 0 {
            return Err(bad(patch, format!("record {i} has no length")));
        }
        if offset < cursor {
            return Err(bad(patch, format!("record {i} starts at {offset}, before the end of the one before it ({cursor}): the records overlap or are out of order")));
        }
        let end = offset.checked_add(length).ok_or_else(|| bad(patch, format!("record {i} runs past the end of a 64-bit file")))?;
        if end > header.file_size {
            return Err(bad(patch, format!("record {i} ends at {end}, past the {}-byte file", header.file_size)));
        }
        // the payload follows the record, so the next record's header is past it
        offset_in_file = offset_in_file
            .checked_add(RECORD_BYTES)
            .and_then(|p| p.checked_add(length))
            .ok_or_else(|| bad(patch, "its payload lengths are too large"))?;
        if offset_in_file > patch_len {
            return Err(bad(patch, format!("it is {patch_len} bytes but record {i} is cut short")));
        }
        f.seek(SeekFrom::Start(offset_in_file)).at(patch)?;
        cursor = end;
        records.push(Record { offset, length });
    }
    if offset_in_file != patch_len {
        return Err(bad(
            patch,
            if offset_in_file > patch_len {
                format!("it is {patch_len} bytes but {offset_in_file} are needed for the header, the records and the payloads: it is truncated")
            } else {
                format!("it has {} trailing bytes after its last payload", patch_len - offset_in_file)
            },
        ));
    }
    Ok(records)
}

/// What the applier may write: the approved cap, the free space kept, a disk budget, and a fixed free-space reading for tests.
#[derive(Clone)]
pub struct Limits {
    pub cap: Option<u64>,
    pub reserve: u64,
    pub budget: Option<Budget>,
    /// A free-space reading instead of the drive's own (tests).
    pub free_space: Option<u64>,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { cap: None, reserve: SPACE_MARGIN, budget: None, free_space: None }
    }
}

impl Limits {
    /// The cap the desktop/CLI approve for the output: its size plus the small allowance the plan shows.
    pub fn capped(write_bytes: u64) -> Self {
        Limits { cap: Some(write_bytes.saturating_add(CAP_SLACK)), ..Default::default() }
    }

    pub fn with_budget(mut self, budget: Option<Budget>) -> Self {
        self.budget = budget;
        self
    }

    pub fn with_free_space(mut self, free: u64) -> Self {
        self.free_space = Some(free);
        self
    }
}

fn free_space(limits: &Limits, dir: &Path) -> Result<u64> {
    if let Some(f) = limits.free_space {
        return Ok(f);
    }
    fs4::available_space(dir).map_err(|e| {
        let mut params = serde_json::Map::new();
        params.insert("dir".into(), dir.display().to_string().into());
        Error::refused(
            plinth_core::msg::Code::ConvertFreeSpaceUnreadable,
            format!("Plinth could not read the free space of the drive of {}, so it cannot guarantee the space it keeps free and does not apply the patch without that guarantee ({e}).", dir.display()),
            params,
        )
    })
}

fn cap_refusal(written: u64, cap: u64) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("written".into(), written.into());
    params.insert("cap".into(), cap.into());
    Error::refused(
        plinth_core::msg::Code::ConvertWriteCapReached,
        format!(
            "Applying the patch had written {:.2} GB, over the {:.2} GB that was approved. It was stopped and its unfinished output was removed. Raise the approved size and run it again.",
            written as f64 / 1e9,
            cap as f64 / 1e9
        ),
        params,
    )
}

fn reserve_refusal(written: u64, free: u64, reserve: u64) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("written".into(), written.into());
    params.insert("free".into(), free.into());
    params.insert("reserve".into(), reserve.into());
    Error::refused(
        plinth_core::msg::Code::ConvertSpaceReserveReached,
        format!(
            "Applying the patch had written {:.2} GB and the drive was down to {:.2} GB free, less than the {:.2} GB Plinth keeps free. It was stopped and its unfinished output was removed.",
            written as f64 / 1e9,
            free as f64 / 1e9,
            reserve as f64 / 1e9
        ),
        params,
    )
}

/// The streaming state of one application: the hashes, the bytes written, the periodic checks and the progress events.
struct Stream<'a> {
    src: &'a Path,
    dst: &'a Path,
    /// The file being written (`dst` with `.partial`): the charge is recorded on it and moves to `dst` with the rename.
    partial: &'a Path,
    limits: &'a Limits,
    tally: Option<&'a plinth_runtime::budget::Tally>,
    sink: &'a dyn Progress,
    src_h: Sha256,
    dst_h: Sha256,
    out: BufWriter<File>,
    written: u64,
    total: u64,
    next_check: u64,
    last: Instant,
    task: String,
    what: String,
}

impl<'a> Stream<'a> {
    fn emit(&mut self, force: bool) {
        if force || self.last.elapsed() >= Duration::from_millis(250) {
            self.last = Instant::now();
            self.sink.event(ProgressEvent { task: self.task.clone(), done_bytes: self.written, total_bytes: Some(self.total), message: Some(self.what.clone()) });
        }
    }

    fn check(&mut self) -> Result<()> {
        if self.written < self.next_check {
            return Ok(());
        }
        self.next_check = self.written.saturating_add(CHECK_EVERY);
        let dir = self.dst.parent().unwrap_or(Path::new("."));
        let free = free_space(self.limits, dir)?;
        if free < self.limits.reserve {
            return Err(reserve_refusal(self.written, free, self.limits.reserve));
        }
        if let Some(cap) = self.limits.cap {
            if self.written > cap {
                return Err(cap_refusal(self.written, cap));
            }
        }
        Ok(())
    }

    fn write(&mut self, buf: &[u8]) -> Result<()> {
        self.dst_h.update(buf);
        self.out.write_all(buf).at(self.dst)?;
        self.written += buf.len() as u64;
        if let Some(t) = self.tally {
            t.wrote(buf.len() as u64)?;
            // the bytes land in the partial file, so that is the path the ledger charges (the rename moves the record)
            t.charge_path(self.partial, buf.len() as u64).map_err(Error::from)?;
        }
        self.check()
    }

    /// Copies `n` bytes of the source, always hashing them; writes (and hashes) them too when `write` is set.
    fn from_src(&mut self, f: &mut BufReader<File>, n: u64, write: bool) -> Result<()> {
        let mut left = n;
        let mut buf = vec![0u8; BUF];
        while left > 0 {
            if self.sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            let read = f.read(&mut buf[..take]).at(self.src)?;
            if read == 0 {
                return Err(Error::Unsupported(format!("{} ended before the patch's file size", self.src.display())));
            }
            self.src_h.update(&buf[..read]);
            if write {
                self.write(&buf[..read])?;
            }
            left -= read as u64;
        }
        self.emit(false);
        Ok(())
    }
}

/// What one applied patch produced.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyReport {
    pub output: PathBuf,
    pub bytes: u64,
    pub chunks: u64,
    pub src_sha256: String,
    pub dst_sha256: String,
    pub seconds: f64,
}

/// Applies `patch` to `src`, writing `dst` (through `dst.partial` and one rename), and checks every hash first. `expected_dst` is
/// the published SHA-256 of the output (the pack's known value): the patch's header must name it too. `expected_src` is the
/// published hash of the base pack when the caller knows it; the header must name it. Nothing is written when the patch is
/// malformed, and `dst` is never created unless the output hashes to `expected_dst`.
pub fn apply(src: &Path, patch: &Path, dst: &Path, expected_dst: &str, expected_src: Option<&str>, limits: &Limits, sink: &dyn Progress) -> Result<ApplyReport> {
    let started = Instant::now();
    let mut hf = File::open(patch).at(patch)?;
    let mut hb = [0u8; HEADER_BYTES as usize];
    read_exact_at(&mut hf, patch, &mut hb, "the header")?;
    let header = header_from(&hb, patch)?;
    let records = read_records(patch, &header)?;
    let src_len = std::fs::metadata(src).at(src)?.len();
    if src_len != header.file_size {
        return Err(Error::Unsupported(format!(
            "{} is {src_len} bytes but the patch is for a {} byte file: it is not the pack this patch applies to.",
            src.display(),
            header.file_size
        )));
    }
    if header.file_size == 0 {
        return Err(bad(patch, "it names a zero-byte file"));
    }
    if header.dst_hex() != expected_dst.to_ascii_lowercase() {
        return Err(Error::Unsupported(format!(
            "{} is a patch to a file with SHA-256 {}, not to the published pack ({expected_dst}). Nothing was written.",
            patch.display(),
            header.dst_hex()
        )));
    }
    if let Some(want) = expected_src {
        if header.src_hex() != want.to_ascii_lowercase() {
            return Err(Error::Unsupported(format!(
                "{} is a patch for a base pack with SHA-256 {}, not the official base pack ({want}). Nothing was written.",
                patch.display(),
                header.src_hex()
            )));
        }
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).at(parent)?;
    }
    let partial = partial_path(dst);
    // An earlier interrupted run leaves a partial file, never a final one; it is not trusted for a resume, so it starts over.
    delete_unfinished(limits, &partial, None, "an unfinished Basalt patch output was deleted");
    let space_dir = dst.parent().unwrap_or(Path::new("."));
    let free = free_space(limits, space_dir)?;
    if free < limits.reserve {
        return Err(reserve_refusal(0, free, limits.reserve));
    }
    if let Some(cap) = limits.cap {
        if header.file_size > cap {
            return Err(cap_refusal(header.file_size, cap));
        }
    }
    let tally = match &limits.budget {
        Some(b) => Some(b.begin("basalt native pack", header.file_size)?),
        None => None,
    };
    let inner = apply_inner(src, patch, dst, &partial, &header, &records, limits, tally.as_ref(), sink);
    match inner {
        Ok((src_sha, dst_sha)) => Ok(ApplyReport {
            output: dst.to_path_buf(),
            bytes: header.file_size,
            chunks: header.num_chunks,
            src_sha256: src_sha,
            dst_sha256: dst_sha,
            seconds: started.elapsed().as_secs_f64(),
        }),
        Err(e) => {
            // The unfinished output goes back only when it is really gone: a partial whose delete failed still holds its bytes (and
            // its record), so nothing is given back for it - a later run or the cache page can then give them back once.
            delete_unfinished(limits, &partial, tally.as_ref(), "a failed Basalt patch output was deleted");
            Err(e)
        }
    }
}

/// Deletes the unfinished output of a run (`dst.partial`) and gives back what the ledger charged for it - but only when it is
/// really gone: a partial whose delete failed still holds its bytes on disk, so they stay counted and keep their record, and a
/// later run (or the cache page) can give them back once it really deletes them. Bytes that were on disk before the ledger existed
/// have no record and are never given back; the meter is finished first, so what this run charged reaches the ledger before the
/// refund takes it out again.
fn delete_unfinished(limits: &Limits, partial: &Path, tally: Option<&Tally>, what: &str) {
    if !partial.exists() {
        return;
    }
    let freed = std::fs::metadata(partial).map(|m| m.len()).unwrap_or(0);
    let gone = match std::fs::remove_file(partial) {
        Ok(()) => true,
        Err(_) => !partial.exists(),
    };
    if !gone {
        return;
    }
    if let Some(t) = tally {
        let _ = t.finish();
    }
    if let Some(b) = &limits.budget {
        let _ = b.give_back_deleted(&[Deleted { path: partial.to_path_buf(), freed }], what);
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_inner(
    src: &Path,
    patch: &Path,
    dst: &Path,
    partial: &Path,
    header: &PatchHeader,
    records: &[Record],
    limits: &Limits,
    tally: Option<&plinth_runtime::budget::Tally>,
    sink: &dyn Progress,
) -> Result<(String, String)> {
    let out = OpenOptions::new().write(true).create_new(true).open(partial).at(partial)?;
    let task = "apply basalt delta".to_string();
    let what = format!("Applying {} to {} ({:.1} GB)", patch.display(), src.display(), header.file_size as f64 / 1e9);
    let mut s = Stream {
        src,
        dst,
        partial,
        limits,
        tally,
        sink,
        src_h: Sha256::new(),
        dst_h: Sha256::new(),
        out: BufWriter::with_capacity(BUF, out),
        written: 0,
        total: header.file_size,
        next_check: CHECK_EVERY,
        last: Instant::now() - Duration::from_secs(1),
        task: task.clone(),
        what: what.clone(),
    };
    sink.event(ProgressEvent { task: task.clone(), done_bytes: 0, total_bytes: Some(header.file_size), message: Some(what.clone()) });
    let mut src_f = BufReader::with_capacity(BUF, File::open(src).at(src)?);
    let mut patch_f = BufReader::with_capacity(BUF, File::open(patch).at(patch)?);
    patch_f.seek(SeekFrom::Start(HEADER_BYTES)).at(patch)?;
    let mut cursor = 0u64;
    let mut buf = vec![0u8; BUF];
    for r in records {
        // the record header comes right before its payload; `read_records` already checked both
        let mut rec = [0u8; RECORD_BYTES as usize];
        patch_f.read_exact(&mut rec).map_err(|e| Error::Io { path: patch.to_path_buf(), source: e })?;
        let gap = r.offset - cursor;
        s.from_src(&mut src_f, gap, true)?;
        // The source span the payload replaces is still read: its SHA-256 is checked over the whole file.
        s.from_src(&mut src_f, r.length, false)?;
        let mut left = r.length;
        while left > 0 {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            patch_f.read_exact(&mut buf[..take]).map_err(|e| Error::Io { path: patch.to_path_buf(), source: e })?;
            s.write(&buf[..take])?;
            left -= take as u64;
        }
        cursor = r.offset + r.length;
        s.emit(false);
    }
    let tail = header.file_size.saturating_sub(cursor);
    if tail > 0 {
        s.from_src(&mut src_f, tail, true)?;
    }
    if s.written != header.file_size {
        return Err(Error::Unsupported(format!("the patch rebuilt {} bytes, not the {} it names", s.written, header.file_size)));
    }
    let src_sha = hex::encode(s.src_h.finalize());
    let dst_sha = hex::encode(s.dst_h.finalize());
    if src_sha != header.src_hex() {
        return Err(Error::HashMismatch { path: src.to_path_buf(), expected: header.src_hex(), actual: src_sha });
    }
    if dst_sha != header.dst_hex() {
        return Err(Error::HashMismatch { path: dst.to_path_buf(), expected: header.dst_hex(), actual: dst_sha });
    }
    s.out.flush().at(dst)?;
    s.out.get_ref().sync_all().at(dst)?;
    drop(s.out);
    // The verified output takes the final name; an older file there (a wrong pack) is replaced only now.
    if dst.exists() {
        std::fs::remove_file(dst).at(dst)?;
    }
    std::fs::rename(partial, dst).at(dst)?;
    // The bytes were charged to `….partial`; the file that exists is `dst`, so the record follows the rename (before the meter
    // is finished, so the move lands in the same ledger as the charge).
    if let Some(t) = tally {
        let _ = t.rename_charged(partial, dst);
    }
    sink.event(ProgressEvent { task: task.clone(), done_bytes: header.file_size, total_bytes: Some(header.file_size), message: Some(format!("{} is verified and in place", dst.display())) });
    Ok((hex::encode(header.src_sha256), dst_sha))
}

/// The unfinished output of `dst`: `<name>.partial` (the final name is only used after the hashes match).
pub fn partial_path(dst: &Path) -> PathBuf {
    let mut name = dst.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "pack.basalt".into());
    name.push(".partial");
    dst.with_file_name(name)
}

// ---- the plan: patch from the official base, or the full pack ---------------------------------------------------------------

/// How the pack is got.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// Download the full pack.
    Full,
    /// Download the 4.17 GB patch and apply it to this official base pack.
    Patch { base: PathBuf },
}

impl Route {
    pub fn name(&self) -> &'static str {
        match self {
            Route::Full => "full",
            Route::Patch { .. } => "patch",
        }
    }
}

/// What a plan says about the patch, for the screens and the CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchInfo {
    pub file: &'static str,
    pub size_bytes: u64,
    pub sha256: &'static str,
    pub chunks: u64,
}

impl PatchInfo {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({ "file": self.file, "size_bytes": self.size_bytes, "sha256": self.sha256, "chunks": self.chunks })
    }
}

/// The plan to get the pack: the exact bytes, where they go, and which route.
#[derive(Debug, Clone)]
pub struct PackPlan {
    pub spec: Spec,
    pub target: PathBuf,
    pub route: Route,
    /// The pack is already there and its digest is the published one: nothing to do.
    pub ready: bool,
    pub download_bytes: u64,
    pub write_bytes: u64,
    pub free_bytes: Option<u64>,
    /// The most the drive holds for this route while it runs: the download plus the output (or only the full pack).
    pub peak_bytes: u64,
    /// The base pack the patch route applies to.
    pub base: Option<PathBuf>,
    pub patch: PatchInfo,
    /// Download URLs, when a caller (a test) does not want the public sources.
    pub urls: Option<Vec<String>>,
}

impl PackPlan {
    pub fn spec_json(&self) -> serde_json::Value {
        serde_json::json!({
            "repo": self.spec.repo, "revision": self.spec.revision, "file": self.spec.file,
            "size_bytes": self.spec.size, "sha256": self.spec.sha256,
        })
    }

    pub fn json(&self) -> serde_json::Value {
        let mut v = self.spec_json();
        let o = v.as_object_mut().expect("an object");
        o.insert("target".into(), serde_json::json!(self.target.to_string_lossy()));
        o.insert("route".into(), serde_json::json!(self.route.name()));
        o.insert("ready".into(), serde_json::json!(self.ready));
        o.insert("download_bytes".into(), serde_json::json!(self.download_bytes));
        o.insert("write_bytes".into(), serde_json::json!(self.write_bytes));
        o.insert("peak_bytes".into(), serde_json::json!(self.peak_bytes));
        o.insert("free_bytes".into(), serde_json::json!(self.free_bytes));
        o.insert("base".into(), self.base.as_ref().map_or(serde_json::Value::Null, |p| serde_json::json!(p.to_string_lossy())));
        o.insert("patch".into(), self.patch.json());
        o.insert("speed".into(), serde_json::json!({ "decode_tok_s": MTP_DECODE_TOK_S, "prefill_tok_s": PREFILL_TOK_S, "experts_gib": EXPERTS_GIB }));
        o.insert("requires".into(), serde_json::json!(REQUIRES));
        v
    }
}

/// The public download URLs of one file, the mirror first and the official source last, as the hub client uses them.
pub fn public_urls(file: &str, revision: &str, repo: &str) -> Vec<String> {
    ["https://hf-mirror.com", "https://huggingface.co"].iter().map(|base| format!("{base}/{repo}/resolve/{revision}/{file}")).collect()
}

/// The pack, when the library holds it and its digest is the published one (the record is read, not the file).
pub fn installed(lib: &Library) -> Option<PathBuf> {
    installed_with(lib, &NATIVE)
}

/// [`installed`] for a given spec (tests use small stand-ins): the published size and the digest record of that very file.
pub fn installed_with(lib: &Library, spec: &Spec) -> Option<PathBuf> {
    let p = official_dir(lib).join(spec.file);
    let size = std::fs::metadata(&p).map(|m| m.len()).ok()?;
    (size == spec.size && model_digest::known(lib, &p).as_deref() == Some(spec.sha256)).then_some(p)
}

/// The official base pack, when the library holds one whose digest is the published base. The record is used when it fits; a
/// candidate without one is read once (and recorded when `record` is true). The official folder is tried first, then the rest of
/// the library (the big working folders are skipped).
pub fn find_base(lib: &Library, spec: &Spec, record: bool, sink: &dyn Progress) -> Result<Option<PathBuf>> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let first = official_dir(lib).join(spec.base_file);
    if first.is_file() && std::fs::metadata(&first).map(|m| m.len()).unwrap_or(0) == spec.base_size {
        candidates.push(first);
    } else {
        let mut found = Vec::new();
        walk_for(&lib.root().to_path_buf(), spec.base_file, spec.base_size, 0, &mut found);
        candidates.extend(found);
    }
    for p in candidates {
        if let Some(sha) = model_digest::known(lib, &p) {
            if sha == spec.base_sha256 {
                return Ok(Some(p));
            }
            continue;
        }
        let sha = digest(lib, &p, record, sink)?;
        if sha == spec.base_sha256 {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

fn walk_for(dir: &Path, name: &str, size: u64, depth: u32, out: &mut Vec<PathBuf>) {
    if depth > 4 || out.len() > 4 {
        return;
    }
    let skip = ["derived", "downloads", "engines", "components", "runs", "cache", "store", "updates", "metrics"];
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(md) = e.metadata() else { continue };
        if md.is_dir() {
            let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_ascii_lowercase();
            if !skip.iter().any(|s| *s == n) {
                walk_for(&p, name, size, depth + 1, out);
            }
        } else if md.len() == size && p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            out.push(p);
        }
    }
}

/// The plan for the published pack ([`NATIVE`]).
pub fn plan(lib: &Library, free: Option<u64>, record: bool, sink: &dyn Progress) -> Result<PackPlan> {
    plan_with(&NATIVE, lib, free, record, sink)
}

/// The plan for `spec`: the target, whether it is already the published file, and the route with its exact bytes. `free` is the
/// free space of the target's drive when the caller knows it.
pub fn plan_with(spec: &Spec, lib: &Library, free: Option<u64>, record: bool, sink: &dyn Progress) -> Result<PackPlan> {
    let target = official_dir(lib).join(spec.file);
    let patch = PatchInfo { file: spec.patch_file, size_bytes: spec.patch_size, sha256: spec.patch_sha256, chunks: spec.patch_chunks };
    // already the pinned file (a record that still fits the file, or one read now)
    if target.is_file() {
        let size = std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        let sha = digest(lib, &target, record, sink)?;
        if size == spec.size && sha == spec.sha256 {
            return Ok(PackPlan {
                spec: *spec,
                target,
                route: Route::Full,
                ready: true,
                download_bytes: 0,
                write_bytes: 0,
                free_bytes: free,
                peak_bytes: 0,
                base: None,
                patch,
                urls: None,
            });
        }
    }
    let base = find_base(lib, spec, record, sink)?;
    let (route, download, write) = match &base {
        Some(b) => (Route::Patch { base: b.clone() }, spec.patch_size, spec.size),
        None => (Route::Full, spec.size, 0),
    };
    Ok(PackPlan {
        spec: *spec,
        target,
        route,
        ready: false,
        download_bytes: download,
        write_bytes: write,
        free_bytes: free,
        peak_bytes: download.saturating_add(write),
        base,
        patch,
        urls: None,
    })
}

// ---- getting it -------------------------------------------------------------------------------------------------------------

/// What getting the pack did.
#[derive(Debug, Clone, PartialEq)]
pub struct GetReport {
    pub path: PathBuf,
    /// The model entry the pack was also added as (`models/SC117/...`), when this is the published pack. Choosing it later is a
    /// normal start of that `.basalt` file, with its own digest and approval.
    pub model: Option<PathBuf>,
    pub route: &'static str,
    pub downloaded_bytes: u64,
    pub written_bytes: u64,
    pub seconds: f64,
}

impl GetReport {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.to_string_lossy(), "model": self.model.as_ref().map(|p| p.to_string_lossy()), "route": self.route,
            "downloaded_bytes": self.downloaded_bytes, "written_bytes": self.written_bytes, "seconds": self.seconds,
        })
    }
}

/// Gets the pack the plan names: the full download, or the patch downloaded and applied to the base. The finished file is checked
/// by size and SHA-256 (the downloader and [`apply`] both do that) and its digest is recorded, so no later step reads it again.
/// `patch_file` is a local patch instead of the download (the CLI's `--patch`, and the one real proof); `None` downloads it.
/// With a budget (`limits.budget`, given to the downloader as well) nothing is recorded here: the downloader charges its own bytes
/// on the partial file and moves that record to the file it lands on (a resumed download therefore records only what it charged),
/// the applier charges its output on `….partial` and moves the record with the rename, and the patch is given back below as soon as
/// it is deleted. A record made here from `spec.size` would put bytes on the pack that this run never charged.
pub fn get(lib: &Library, plan: &PackPlan, downloader: &dyn Downloader, patch_file: Option<&Path>, limits: &Limits, sink: &dyn Progress) -> Result<GetReport> {
    let started = Instant::now();
    if plan.ready {
        let model = if plan.spec == NATIVE { Some(install_model(lib)?) } else { None };
        return Ok(GetReport { path: plan.target.clone(), model, route: "none", downloaded_bytes: 0, written_bytes: 0, seconds: 0.0 });
    }
    let dir = official_dir(lib);
    std::fs::create_dir_all(&dir).at(&dir)?;
    let spec = &plan.spec;
    match &plan.route {
        Route::Full => {
            let urls = plan.urls.clone().unwrap_or_else(|| public_urls(spec.file, spec.revision, spec.repo));
            downloader.download(&DownloadRequest { urls, dest: plan.target.clone(), expected_sha256: spec.sha256.to_string(), expected_size: spec.size }, sink)?;
            record(lib, &plan.target, spec.sha256)?;
            let model = if plan.spec == NATIVE { Some(install_model(lib)?) } else { None };
            Ok(GetReport { path: plan.target.clone(), model, route: "full", downloaded_bytes: spec.size, written_bytes: 0, seconds: started.elapsed().as_secs_f64() })
        }
        Route::Patch { base } => {
            let local;
            let patch_path: &Path = match patch_file {
                Some(p) => p,
                None => {
                    local = lib.downloads_dir().join("basalt-p3-delta.bin");
                    let urls = plan.urls.clone().unwrap_or_else(|| public_urls(spec.patch_file, spec.revision, spec.repo));
                    downloader.download(&DownloadRequest { urls, dest: local.clone(), expected_sha256: spec.patch_sha256.to_string(), expected_size: spec.patch_size }, sink)?;
                    &local
                }
            };
            let r = apply(base, patch_path, &plan.target, spec.sha256, Some(spec.base_sha256), limits, sink)?;
            // the bytes were hashed as they were written; the record names this very file (the rename kept it)
            model_digest::record(lib, &plan.target, spec.sha256, model_digest::Origin::Download)?;
            if patch_file.is_none() {
                // The patch is no longer needed: the full pack is there. Its bytes are the ledger's to give back with the file,
                // and only what the ledger charged for it (a resumed patch download charged only its own bytes).
                if std::fs::remove_file(patch_path).is_ok() {
                    if let Some(b) = &limits.budget {
                        let deleted = Deleted { path: patch_path.to_path_buf(), freed: spec.patch_size };
                        let _ = b.give_back_deleted(&[deleted], "the Basalt patch was deleted once the pack was built");
                    }
                }
            }
            let model = if plan.spec == NATIVE { Some(install_model(lib)?) } else { None };
            Ok(GetReport { path: r.output, model, route: "patch", downloaded_bytes: if patch_file.is_none() { spec.patch_size } else { 0 }, written_bytes: r.bytes, seconds: started.elapsed().as_secs_f64() })
        }
    }
}

/// Records the published digest for the file as it is now (the downloader records its own; this covers the patch route and a file
/// that was already there). The file's bytes are hashed again first, so a file that changed since it was written records nothing.
pub fn record(lib: &Library, path: &Path, sha256: &str) -> Result<()> {
    if model_digest::known(lib, path).as_deref() == Some(sha256) {
        return Ok(());
    }
    let (actual, _) = plinth_core::hash::sha256_file(path).map_err(|e| Error::Unsupported(e.to_string()))?;
    if actual != sha256 {
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: sha256.to_string(), actual });
    }
    model_digest::record(lib, path, sha256, model_digest::Origin::Download)
}

#[cfg(test)]
mod tests;
