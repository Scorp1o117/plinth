//! The `BPDELTA1` binary delta: one pinned patch rebuilds a file in place, byte for byte.
//!
//! The format, little-endian: a header `<8s32s32sQQ` (`BPDELTA1`, the source SHA-256 as 32 raw bytes, the output SHA-256, the
//! file size (the same for source and output), the number of chunks), then that many records `<QQ>` (`offset`, `length`) in
//! strictly ascending, non-overlapping order, each followed by `length` payload bytes. Bytes no record covers are copied from the
//! source. There are no trailing bytes. A patch is a third or less of the file it rebuilds, which is why it is published beside
//! the file instead of a new upload.
//!
//! What this module holds: the header and record parsing (strict, nothing is written for a malformed patch), and the streaming
//! applier: the source is only read, the output is hashed while it is written to `<name>.partial` and renamed only when its
//! SHA-256 is the expected one, so an interrupted or wrong run leaves no file that looks finished. The write cap, the free-space
//! reserve and `PLINTH_MAX_NEW_BYTES` apply, and the bytes are charged on the partial file with the record moved to the final name
//! by the rename.
//!
//! Two callers use it: the native Basalt pack (a 4.17 GB patch from the official base, or the 34.4 GB pack) and the MTP upgrade of
//! an SF117 GGUF shard (`crate::mtp`). The reference applier this was written from is the Python `apply_basalt_delta.py` Gemini酱
//! used for the upload; it is not shipped.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::convert::{CAP_SLACK, SPACE_MARGIN};
use crate::error::{Error, IoContext, Result};
use plinth_runtime::budget::{Budget, Deleted, Tally};

// ---- the BPDELTA1 format -------------------------------------------------------------------------------------------------------

/// The magic of the patch header.
pub const MAGIC: &[u8; 8] = b"BPDELTA1";
/// 8 magic + 32 source SHA-256 + 32 output SHA-256 + 8 file size + 8 chunk count.
pub const HEADER_BYTES: u64 = 88;
/// Two `u64`s: offset and length.
pub const RECORD_BYTES: u64 = 16;
/// Streaming buffer for the source, the patch payloads and the output.
pub(crate) const BUF: usize = 8 << 20;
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

pub(crate) fn header_from(b: &[u8; HEADER_BYTES as usize], patch: &Path) -> Result<PatchHeader> {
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
pub(crate) fn delete_unfinished(limits: &Limits, partial: &Path, tally: Option<&Tally>, what: &str) {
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
