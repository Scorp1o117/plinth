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

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::download::{DownloadRequest, Downloader};
use crate::error::{Error, IoContext, Result};
use crate::library::Library;
use crate::model_digest;
use crate::types::ModelFiles;
use plinth_runtime::budget::Deleted;

/// The repository of the full pack and of the patch (Apache-2.0, public).
pub const REPO: &str = "SC117/Qwen4-35B-A3B-abliterated-Basalt";
pub const REVISION: &str = "main";
/// The full native pack: Track A.
pub const FILE: &str = "Qwen4-35B-A3B-abliterated-NVFP4.basalt";
pub const SIZE_BYTES: u64 = 34_384_266_513;
/// The currently published pack (2026-12-08 re-upload): the download target and the "published" value every screen
/// and plan quotes. Only the MTP section changed from [`PREVIOUS_SHA256`]; name and size are unchanged (issue #98).
pub const SHA256: &str = "75c5399dafda59944137ffc470882b0e9fb006957697ee32deadefb84ed36edf";
/// The previous published pack, before the 2026-12-08 MTP-only re-upload. Same file name and size, differs only in the
/// MTP drafter, and still runs: a copy already in a library stays accepted as this model instead of forcing a 34 GB
/// re-download (issue #98). It is never a download target; [`SHA256`] is.
pub const PREVIOUS_SHA256: &str = "e61ae94815946348d8fa7bbf4de98b756c5b0bd681163989bdafa1ed3782a057";
/// The digests of the packs Plinth itself published: the current download target [`SHA256`] and the previous
/// published version [`PREVIOUS_SHA256`]. They decide only the honest label — a file whose SHA-256 is one of these is
/// "verified"; any other `.basalt` file is an unverified third-party pack the user may still run, and Basalt decides
/// at load. They are also the download targets: a download whose bytes do not match its published digest is corrupt
/// and is refused/retried. Nothing about using a file the user already has is gated on this set.
pub const KNOWN_SHA256: [&str; 2] = [SHA256, PREVIOUS_SHA256];
/// The patch: Track B, applied to the official base pack below. Its output is bit-identical to the full pack.
pub const PATCH_FILE: &str = "delta/basalt-p3-delta.bin";
pub const PATCH_SIZE_BYTES: u64 = 4_171_827_519;
pub const PATCH_SHA256: &str = "078a0d4f92a8ce5a27e58619e7cb610040eb81e37497cf293e5c7925c02e6f81";
pub const PATCH_CHUNKS: u64 = 6_695;
/// The official base pack the patch applies to (`jesdga/Qwen4-35B-A3B-Basalt`).
pub const BASE_REPO: &str = "jesdga/Qwen4-35B-A3B-Basalt";
pub const BASE_FILE: &str = "Qwen4-35B-A3B-NVFP4.basalt";
pub const BASE_SIZE_BYTES: u64 = 34_384_266_513;
pub const BASE_SHA256: &str = "09bc931b1a7b8e2544fcc2b9d8c567f72e778fd4b4cbad0d7c21f7a74e3d07c0";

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

impl Spec {
    /// Whether `sha` is a digest Plinth published for this spec: for [`NATIVE`] the known set [`KNOWN_SHA256`]
    /// (the current pack and the previous published one); for any other spec (the test stand-ins) exactly its own
    /// `sha256`, so a small fixture decides by its one digest and nothing else. Downloads and patch output still
    /// target `sha256` itself, and a plan is only `ready` (nothing to download) for an accepted digest; a file on
    /// disk with another digest is unverified, never refused for that alone.
    pub fn accepts_sha256(&self, sha: &str) -> bool {
        if *self == NATIVE {
            is_known_sha256(sha)
        } else {
            sha == self.sha256
        }
    }
}

/// Whether `sha` is one of the known published pack digests ([`KNOWN_SHA256`]).
pub fn is_known_sha256(sha: &str) -> bool {
    KNOWN_SHA256.contains(&sha)
}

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

/// Whether this model is a `.basalt` pack Basalt can be asked to run: exactly one `.basalt` shard. Identity is
/// informational only — [`matches_model`] / [`is_known_sha256`] say whether it is a published pack (verified) or an
/// unverified third-party one; neither refuses the start, and Basalt decides at load. Nothing about a GGUF, its name
/// or its header makes this true.
pub fn is_model(_lib: &Library, model: &ModelFiles) -> bool {
    is_basalt_pack(model)
}

/// Whether the model is a single `.basalt` pack file (any name, any size, published or not).
pub fn is_basalt_pack(model: &ModelFiles) -> bool {
    model.shards.len() == 1 && model.shards.first().is_some_and(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("basalt")))
}

/// Whether this pack is verified: a `.basalt` pack whose recorded SHA-256 is a known published digest
/// ([`KNOWN_SHA256`]). A pack with no record yet is not verified — it has not been read.
pub fn is_verified(lib: &Library, model: &ModelFiles) -> bool {
    is_basalt_pack(model) && model_digest::known(lib, model.first()).is_some_and(|s| is_known_sha256(&s))
}

/// One sentence naming an unverified pack by its file name, size and actual SHA-256 (or that it has not been read
/// yet), with the published values beside it: shown in plans and probes, never a refusal.
pub fn unverified_sentence(pack: &Path, size: u64, sha: Option<&str>) -> String {
    let name = pack.file_name().and_then(|n| n.to_str()).unwrap_or("pack.basalt");
    let actual = sha.unwrap_or("<not read yet>");
    format!(
        "Unverified third-party pack: \"{name}\" ({size} bytes, SHA-256 {actual}) is not a pack Plinth published ({FILE}, {SIZE_BYTES} bytes, SHA-256 {SHA256} or the previous published {PREVIOUS_SHA256}), so Plinth cannot confirm these bytes. It is started as it is and Basalt decides at load; if Basalt refuses it, its own error is shown."
    )
}

/// The same statement as a coded message (`basalt_pack_unverified`, from [`plinth_core::msg::Code`]) for a screen or a
/// command line that words it in its own language: the file name, its size and its recorded digest (or that there is
/// none). Nothing is refused; the caller shows it beside a plan that runs the pack as it is.
pub fn unverified_coded(pack: &Path, size: u64, sha: Option<&str>) -> plinth_core::msg::Coded {
    let name = pack.file_name().and_then(|n| n.to_str()).unwrap_or("pack.basalt").to_string();
    plinth_core::msg::Coded::new(plinth_core::msg::Code::BasaltPackUnverified)
        .with("file", name)
        .with("size", size)
        .with("sha256", sha.map(str::to_string).unwrap_or_else(|| "<not read yet>".into()))
}

/// Whether a file has the published pack's name and size and, when its digest has been read, a real SHA-256: the
/// shape of the published file. Verified additionally requires the digest to be a known published one
/// ([`is_known_sha256`]); an upstream (`jesdga/...`) or otherwise unpublished `.basalt` file fails this on its name
/// or size and is still usable as an unverified pack (see [`is_model`]).
pub fn matches_model(name: &str, size: u64, sha: Option<&str>) -> bool {
    name == FILE && size == SIZE_BYTES && sha.is_none_or(plinth_core::hash::is_valid_sha256)
}

/// The model a native pack file is, for a plan, a start and the approval: its own name, one shard (the pack) and the facts of the
/// model it holds. The file is only measured here (its header and `meta` section, never its tensors); its content is named by a
/// digest record or read once by the caller. A pack whose name is the published file keeps the published model's name; any other
/// `.basalt` file — an upstream or third-party pack — is named by its own stem.
pub fn model_files(pack: &Path) -> Result<ModelFiles> {
    let len = std::fs::metadata(pack).at(pack)?.len();
    // What the pack itself states, read from its own header (`basalt::pack_meta`): the context length it was built
    // for, the rope keys and the widths. Nothing here is assumed from a name: a pack whose header cannot be read
    // keeps the pinned model's *shape* (the widths the kernels are built for) and says nothing about the context,
    // so an unknown length stays unknown instead of being answered with a number (issue #279).
    let own = super::pack_meta::facts(pack);
    let own = own.as_ref();
    let facts = crate::gguf::GgufFacts {
        architecture: own.and_then(|f| f.architecture.clone()).or_else(|| Some(crate::qwen4::ARCH.into())),
        block_count: own.and_then(|f| f.block_count).or(Some(crate::qwen4::PINNED_BLOCK_COUNT)),
        full_attention_interval: own.and_then(|f| f.full_attention_interval).or(Some(crate::qwen4::PINNED_ATTENTION_INTERVAL)),
        nextn_predict_layers: own.and_then(|f| f.nextn_predict_layers).or(Some(crate::qwen4::PINNED_NEXTN_LAYERS)),
        context_length: own.and_then(|f| f.context_length),
        embedding_length: own.and_then(|f| f.embedding_length),
        expert_count: own.and_then(|f| f.expert_count),
        expert_used_count: own.and_then(|f| f.expert_used_count),
        head_count: own.and_then(|f| f.head_count),
        head_count_kv: own.and_then(|f| f.head_count_kv),
        key_length: own.and_then(|f| f.key_length),
        rope_scaling_type: own.and_then(|f| f.rope_scaling_type.clone()),
        rope_scaling_factor: own.and_then(|f| f.rope_scaling_factor),
        rope_scaling_original_context: own.and_then(|f| f.rope_scaling_original_context),
        rope_freq_base: own.and_then(|f| f.rope_freq_base),
        has_chat_template: own.is_some_and(|f| f.has_chat_template),
        ..Default::default()
    };
    let name = match pack.file_name().and_then(|n| n.to_str()) {
        Some(FILE) => MODEL_NAME.into(),
        Some(n) => Path::new(n).file_stem().and_then(|s| s.to_str()).unwrap_or(n).to_string(),
        None => MODEL_NAME.into(),
    };
    Ok(ModelFiles { name, shards: vec![pack.to_path_buf()], total_bytes: len, facts, companions: vec![] })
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
        // The entry holds a file already: keep it and say so. Overwriting another file — verified or not — would
        // destroy the user's bytes; the published pack is added again only once that file is deleted.
        let sha = digest(lib, &dst, true, &crate::adapter::NoProgress)?;
        if is_known_sha256(&sha) {
            return Ok(dst);
        }
        return Err(Error::Unsupported(format!(
            "{} already holds another file (its SHA-256 is {sha}, not a known published native pack SHA-256: the published {SHA256} or the previous published {PREVIOUS_SHA256}). It was not replaced; delete it to have Plinth add the native pack as a model there.",
            dst.display()
        )));
    }
    std::fs::hard_link(&src, &dst).map_err(|e| Error::Io { path: dst.clone(), source: e })?;
    // Record what the source pack actually is, by its own record when it has one: this path is only reached after
    // `get`, which downloaded or built the published bytes and recorded their digest, so the record carried over is
    // a known published one. A source with no record gets no record for the entry either — hashing it here would
    // read the whole pack, and writing the published digest for an unread file would claim a check that never happened.
    if let Some(src_sha) = model_digest::known(lib, &src) {
        model_digest::record(lib, &dst, &src_sha, model_digest::Origin::Download)?;
    }
    Ok(dst)
}

/// The library entry, when it holds a known published pack (the current [`SHA256`] or the previous
/// [`PREVIOUS_SHA256`]) and its digest is on record for that path (the state in which the models page can choose it
/// like any other model). Reads no file when the record is there.
pub fn installed_model(lib: &Library) -> Option<PathBuf> {
    let p = model_entry(lib);
    (p.is_file() && model_digest::known(lib, &p).is_some_and(|s| is_known_sha256(&s))).then_some(p)
}

/// Whether the GGUF the user selected is proven by content to be the SC117 abliterated file set the native pack holds: its first part's
/// SHA-256 is the pinned shard of one of the eleven tiers of [`crate::mtp::TIERS`] (before or after the official MTP re-upload), it has the
/// sizes of that tier's split, and every part the tier pins is the published file - shard 2 by content for the 9 UD tiers, and the split's
/// shape only for the 2 GSQ tiers, which publish shard 1 only (see [`crate::qwen4::is_sc117_set`]). Only then may an offer say it is the
/// same model in another format; sizes alone, another content or another model are not that proof.
pub fn selected_is_sc117(lib: &Library, model: &ModelFiles) -> bool {
    crate::qwen4::is_sc117_set(lib, model)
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

// ---- the BPDELTA1 format (shared with the MTP upgrade, crate::bpdelta) --------------------------------------------------------

// The header, the records and the streaming applier live in crate::bpdelta, so the native pack and the MTP upgrade of a GGUF shard
// use one implementation. Re-exported here under the names the pack, its plans and the CLI already use.
pub use crate::bpdelta::{apply, partial_path, read_header, read_records, ApplyReport, Limits, PatchHeader, Record, HEADER_BYTES, MAGIC, RECORD_BYTES};
use crate::bpdelta::BUF;
#[cfg(test)]
use crate::bpdelta::delete_unfinished;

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

/// The pack, when the library holds it and its digest is a known published one ([`KNOWN_SHA256`]; the record is read, not the file).
pub fn installed(lib: &Library) -> Option<PathBuf> {
    installed_with(lib, &NATIVE)
}

/// [`installed`] for a given spec (tests use small stand-ins): the published size and a digest record this spec
/// accepts, for that very file.
pub fn installed_with(lib: &Library, spec: &Spec) -> Option<PathBuf> {
    let p = official_dir(lib).join(spec.file);
    let size = std::fs::metadata(&p).map(|m| m.len()).ok()?;
    (size == spec.size && model_digest::known(lib, &p).is_some_and(|s| spec.accepts_sha256(&s))).then_some(p)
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
        if size == spec.size && spec.accepts_sha256(&sha) {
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
