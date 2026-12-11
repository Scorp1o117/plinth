//! New MTP weights for an SC117 GGUF shard 1 (limits audit item 112): is this file the old shard, and the small `BPDELTA1` patch
//! that upgrades it in place of a full re-download.
//!
//! Official `Qwen/Qwen4-35B-A3B` changed its MTP weights on 2026-12-07 (commit `e45bb952`): only `mtp.*` / `blk.40.*` changed, the
//! L0-L39 weights and the file size are byte-identical. Every tier of `SC117/Qwen4-35B-A3B-abliterated-UD-GGUF` and
//! `SC117/Qwen4-35B-A3B-abliterated-GSQ-RCO-GGUF` therefore gets a new shard 1 (12.95-40.53 GB) plus a 0.49-1.72 GB patch
//! (`mtp_patch/<TIER>-mtp-….bin`) that rebuilds the new shard from the old one. The sizes a plan, the CLI and the app show come from
//! the pinned table itself, never from prose. This module holds that table ([`TIERS`]), the cheap detection ([`check`],
//! [`check_hashed`]), the library-wide search for a tier's shard 1 ([`library_shards`]), the upgrade ([`plan`], [`upgrade`]) and the
//! recovery ([`recover`]). The table also pins shard 2 of the file set for
//! the 9 UD tiers, so a file set's identity is content end to end ([`crate::qwen4::is_sc117_set`]); the 2 GSQ tiers publish shard 1 only
//! and say why in the table's note.
//!
//! **One lock per file, not per path.** A start holds a model file shared and an MTP upgrade or recovery holds it exclusively,
//! through the lock protocol of [`plinth_runtime::filelock`]: a lock file named after the file's identity (volume serial number and
//! file index on Windows, device and inode elsewhere) in the user's local app-data folder, so the same file through another library,
//! another path or a hard link has exactly one lock. The safe route replaces the directory entry with a new file, a new identity: the
//! exclusive lock is the one of the file the path names when the upgrade starts and is held across the replace, and a start that
//! opened the old identity keeps blocking maintenance of that path until it exits, because maintenance must take that old identity's
//! lock first.
//!
//! **A lock protects the file the path names.** The directory entry of a model path is only changed (the safe route's replace, a
//! recovery, a download of the same name) while holding the exclusive lock of the identity it currently names. Taking a lock opens
//! the path, reads the identity, locks it, and then checks that the path still names that file: a replace in between is retried on
//! the new identity, never locked as the old file. Every route then checks that the handle it writes through has the locked
//! identity. The safe route also takes the exclusive lock of the temporary file's identity before the replace, so the new identity is
//! protected from the moment it is created as the replacement, and holds both until the replace is done and the new digest recorded.
//!
//! **Identity is content; name and size are only a prefilter.** A file is looked at only when its name and size are a pinned tier's
//! shard 1, and it is that tier only when Plinth's recorded SHA-256 for that very file (path, size, modification time; see
//! [`crate::model_digest`]) is the tier's old shard ([`State::Old`]) or its new one ([`State::UpToDate`]). The same name and size
//! with any other content is an unknown file, never "old": a user's own edit or another model's file is never offered a patch, and
//! the sentence says so. A candidate without a valid record is [`State::Unknown`] until [`check_hashed`] streams it once
//! (cancellable, with progress, and never while an engine has it open - see [`in_use`]). The content question alone is answered by
//! [`by_digest`] (which pinned shard these bytes are, whatever the file is called), and [`crate::qwen4`] reads this table to prove
//! that a file set is SC117's abliterated one for every pinned tier, not only the measured `UD-Q4_K_XL` one.
//!
//! **A model folder is read where its bytes are.** The library-wide search reads each model folder through
//! [`plinth_runtime::library::folder_files`], so a model imported from another volume - whose shard stayed on the disk the user keeps
//! it on, recorded in the folder's `plinth.import.json` - is found under that file's own path, and a referenced file whose source is
//! gone is not offered at all. The path the search hands out is the path a plan and an upgrade take, so the temporary copy, the
//! journal and the free-space reading all belong to the file's own volume.
//!
//! **The upgrade never touches a file it cannot verify.** The patch is downloaded with the library's own resumable downloader and
//! charged to `PLINTH_MAX_NEW_BYTES` like any other write. The safe route (default) writes the patched file to a temp file next to
//! the original, checks the output hash and replaces the original in one atomic rename, so a failure leaves the original untouched.
//! The in-place route (only when there is no room for a second copy) first saves the original bytes of every patched range to a
//! journal next to the file, fsyncs it, then patches in place and verifies; a failure, a cancel or a crash is undone from the
//! journal by [`recover`], which restores the old bytes and checks them.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::adapter::{Progress, ProgressEvent};
use crate::bpdelta as bpd;
use crate::bpdelta::{Limits, PatchHeader, Record};
use crate::download::{DownloadRequest, Downloader};
use crate::error::{Error, IoContext, Result};
use crate::library::Library;
use crate::model_digest;
use plinth_runtime::budget::{Budget, Deleted, Tally};
use plinth_runtime::filelock::{file_identity, identity_of};
use plinth_runtime::library::{folder_files, import_sidecar, MANIFEST_FILE};

/// The lock protocol's types, re-exported where the engine code uses them.
pub use plinth_runtime::filelock::{FileIdentity, FileLock, LockKind};

use crate::types::ModelFiles;

/// A part of a tier's file set beyond shard 1: its path in the repository, its size and the SHA-256 of its bytes. Pinned only where
/// the repository publishes the file at [`Pinned::revision`]; a README sentence about a file of another repository is not a published
/// file of this one, and proves nothing about its bytes.
#[derive(Debug, Clone, Copy)]
pub struct Part {
    /// The part's path in the repository (the same folder and prefix as the tier's shard 1, with `-00002-of-` in place of `-00001-of-`).
    pub file: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

/// One pinned tier: the shard 1 of a GGUF repository, its old and new MTP digests, the patch between them, and the rest of the file set
/// where the repository publishes it.
#[derive(Debug, Clone, Copy)]
pub struct Pinned {
    /// The tier label the repository uses, e.g. `UD-Q4_K_XL` or `Q8_0`.
    pub tier: &'static str,
    /// The repository that publishes the shard and the patch (`owner/name`).
    pub repo: &'static str,
    /// The commit the shard and the patch are pinned to (never a branch: a re-upload would change what a patch applies to).
    pub revision: &'static str,
    /// The shard 1 file name in the repository (the file the user already has).
    pub file: &'static str,
    /// Its size in bytes: the same before and after the MTP update.
    pub size: u64,
    /// SHA-256 of the shard before the MTP update (what [`State::Old`] matches).
    pub old_sha256: &'static str,
    /// SHA-256 of the shard after it (the patch's output, and what [`State::UpToDate`] matches).
    pub new_sha256: &'static str,
    /// Shard 2 of the same split, when the repository publishes it at [`Pinned::revision`] (`None` when it does not: see [`TIERS`]). It is
    /// part of the file set's identity: when it is pinned, its size and content must be the published ones
    /// ([`crate::qwen4::is_sc117_set`]).
    pub shard2: Option<Part>,
    /// The patch's path in the repository (`mtp_patch/<TIER>-mtp-….bin`).
    pub patch_path: &'static str,
    pub patch_size: u64,
    pub patch_sha256: &'static str,
}

impl Pinned {
    /// `true` when `sha256` is this tier's shard 1 before the MTP update: the file the patch applies to.
    pub fn is_old(&self, sha256: &str) -> bool {
        self.old_sha256.eq_ignore_ascii_case(sha256)
    }

    /// `true` when `sha256` is this tier's shard 1 after the MTP update: the patch's output, and a fresh download.
    pub fn is_new(&self, sha256: &str) -> bool {
        self.new_sha256.eq_ignore_ascii_case(sha256)
    }

    /// What this content proves for this tier: [`State::Old`], [`State::UpToDate`], or `None` when the digest is neither (another
    /// file that happens to have the same name and size).
    pub fn state_of(&self, sha256: &str) -> Option<State> {
        if self.is_old(sha256) {
            Some(State::Old)
        } else if self.is_new(sha256) {
            Some(State::UpToDate)
        } else {
            None
        }
    }
}

/// A tier's pinned shard 2, for a caller that must have one: [`crate::qwen4::GGUF_SHARDS`] reads the measured set's part 2 through this,
/// so its path, size and SHA-256 are written once ([`UD_Q4_K_XL`]). A tier without a pinned shard 2 does not build, rather than yielding
/// a constant nobody checked.
pub const fn part2_of(tier: Pinned) -> Part {
    match tier.shard2 {
        Some(part) => part,
        None => panic!("this tier pins no shard 2"),
    }
}

/// The UD-Q4_K_XL tier, named separately because it is also the file set the three Qwen4 specialists and llama.cpp were verified
/// with: [`crate::qwen4`] reads its shard 1 name, size and both digests from this constant, so the table of files and the table of
/// MTP patches cannot disagree about that file.
pub const UD_Q4_K_XL: Pinned = Pinned {
    tier: "UD-Q4_K_XL",
    repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
    revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
    file: "UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf",
    size: 24_719_106_144,
    old_sha256: "aeb7f031efa5863aca942640c14a20c7d4f3402970ab72c33ddb4b94426cf511",
    new_sha256: "a61b69570bf33ed81ba1b6c43e634df5c3c89bcb9ac954b3b2c5f81b2060eb7d",
    shard2: Some(Part {
        file: "UD-Q4_K_XL/Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00002-of-00002.gguf",
        size: 11_520_258_240,
        sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
    }),
    patch_path: "mtp_patch/UD-Q4_K_XL-mtp-20261207.bin",
    patch_size: 593_886_776,
    patch_sha256: "e2ae5f480d59cdbe4e05b0048aea3c0bf3a6a8fd1e4f5a4e73c3f6bb83009463",
};

/// The pinned tiers.
///
/// Filled from Gemini酱's verification on Hugging Face (2026-12-08): 9 tiers of
/// `SC117/Qwen4-35B-A3B-abliterated-UD-GGUF` (HEAD `adc42b50ad912f36717a5c8836bd1922a18caac7`) and 2 of
/// `SC117/Qwen4-35B-A3B-abliterated-GSQ-RCO-GGUF` (HEAD `4c39dde13d1b3a25f31e68e5464f377631d808e3`), one entry per tier with
/// the repository, the shard 1 path and size, the old and new SHA-256, and the patch path, size and SHA-256. Filling it was a
/// data-only change: nothing else in Plinth names a tier.
///
/// Shard 2 was added for the 9 UD tiers on the owner's check of the same revisions (tree API and "SHA256SUMS.txt", where the `lfs.oid`
/// is the SHA-256 of the bytes): every UD tier publishes its `-00002-of-00002.gguf`, six of them share one 11.52 GB file
/// (`419b9385…`), and `UD-Q5_K_XL`, `UD-Q6_K_XL` and `UD-Q8_K_XL` have their own. The 2 GSQ tiers get no shard 2: that repository
/// publishes shard 1 only (its "SHA256SUMS.txt" and the tree at its pinned revision hold no `-00002-` file), and its README's sentence
/// that the Unsloth 11.52 GB second part is compatible is a sentence about a file of another repository, which nobody checked byte for
/// byte. Their sets stay proven by shard 1's content and the split's shape ([`crate::qwen4::is_sc117_set`]).
pub const TIERS: &[Pinned] = &[
    Pinned {
        tier: "IQ2_S",
        repo: "SC117/Qwen4-35B-A3B-abliterated-GSQ-RCO-GGUF",
        revision: "4c39dde13d1b3a25f31e68e5464f377631d808e3",
        file: "Qwen4-35B-A3B-GSQ-RCO-IQ2_S-abliterated-00001-of-00002.gguf",
        size: 13_386_391_840,
        old_sha256: "91fd3071ef9aaf1aa9eb39dc9bef13357ce8ea1fa4a9ae8f92b15bc50bac9a53",
        new_sha256: "e3a5937bda38d3fed42c6897b32abb40c56faf837e9403c5be98881319bd0c38",
        // No pinned shard 2: this repository publishes shard 1 only (see the note on [`TIERS`]).
        shard2: None,
        patch_path: "mtp_patch/IQ2_S-mtp-20261207.bin",
        patch_size: 486_792_760,
        patch_sha256: "a12fbcadca74d49bcd6d5ff123ee3834205596c322c9928b8913a5bdce2ab8b0",
    },
    Pinned {
        tier: "IQ3_XXS",
        repo: "SC117/Qwen4-35B-A3B-abliterated-GSQ-RCO-GGUF",
        revision: "4c39dde13d1b3a25f31e68e5464f377631d808e3",
        file: "Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS-abliterated-00001-of-00002.gguf",
        size: 15_537_914_144,
        old_sha256: "2904df7370cc8d29e40ed27c240528baee0c058b63bc128181b5a6f15a825be2",
        new_sha256: "8c10000e08a4c97def0fdddf0aeda3bb9c801c832eb256d56aee03c0b5e4b4f3",
        // No pinned shard 2: this repository publishes shard 1 only (see the note on [`TIERS`]).
        shard2: None,
        patch_path: "mtp_patch/IQ3_XXS-mtp-20261207.bin",
        patch_size: 486_792_760,
        patch_sha256: "1d58a8c7921e29824de9710a214426dc5f447b620c935b6048b1346c59c0c01b",
    },
    Pinned {
        tier: "UD-IQ2_XS",
        repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
        revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
        file: "UD-IQ2_XS/Qwen4-35B-A3B-abliterated-UD-IQ2_XS-00001-of-00002.gguf",
        size: 12_954_108_000,
        old_sha256: "6a87c51d3d7480882821c2afeceff9df9791484526e0caacbc729d20dc4087bb",
        new_sha256: "e26fdebdf2c17325c33a98760aabfa2f3f5e4ebcca2097b8b9c89f03ff2e4839",
        shard2: Some(Part {
            file: "UD-IQ2_XS/Qwen4-35B-A3B-abliterated-UD-IQ2_XS-00002-of-00002.gguf",
            size: 11_520_258_240,
            sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
        }),
        patch_path: "mtp_patch/UD-IQ2_XS-mtp-20261207.bin",
        patch_size: 486_792_760,
        patch_sha256: "95bdf1a4ea71bff7a21e80800429967dad17884cd821619c9a72e29ff279c602",
    },
    Pinned {
        tier: "UD-IQ4_XS",
        repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
        revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
        file: "UD-IQ4_XS/Qwen4-35B-A3B-abliterated-UD-IQ4_XS-00001-of-00002.gguf",
        size: 20_516_282_464,
        old_sha256: "ba74a00bd2cecd3c64af682668fc7d28175765f769c020b8026a37d998c0b50e",
        new_sha256: "7cfc30e5159a67346061c2084cf4e65f068b2b0ad17c12f255903767acdf317f",
        shard2: Some(Part {
            file: "UD-IQ4_XS/Qwen4-35B-A3B-abliterated-UD-IQ4_XS-00002-of-00002.gguf",
            size: 11_520_258_240,
            sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
        }),
        patch_path: "mtp_patch/UD-IQ4_XS-mtp-20261207.bin",
        patch_size: 593_886_776,
        patch_sha256: "3d8f427ad2f4c7fb3071c696a4276257cc7913eafb1844b5c5ab8795f41d9b13",
    },
    Pinned {
        tier: "UD-Q2_K_XL",
        repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
        revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
        file: "UD-Q2_K_XL/Qwen4-35B-A3B-abliterated-UD-Q2_K_XL-00001-of-00002.gguf",
        size: 16_161_538_144,
        old_sha256: "3ab905d27f14f94ec895c537f969e1989ec7c5901967f9047c24c5a74399ad13",
        new_sha256: "d0ddbf1635bbb9fc23172aeb1d9782d3634bab620a6869268a13f3fe01218339",
        shard2: Some(Part {
            file: "UD-Q2_K_XL/Qwen4-35B-A3B-abliterated-UD-Q2_K_XL-00002-of-00002.gguf",
            size: 11_520_258_240,
            sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
        }),
        patch_path: "mtp_patch/UD-Q2_K_XL-mtp-20261207.bin",
        patch_size: 486_792_760,
        patch_sha256: "45dbc326972eb944bdfa140ff55c6bdd979be5ed687534c85276419d8a3fbe53",
    },
    Pinned {
        tier: "UD-Q3_K_XL",
        repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
        revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
        file: "UD-Q3_K_XL/Qwen4-35B-A3B-abliterated-UD-Q3_K_XL-00001-of-00002.gguf",
        size: 19_360_743_520,
        old_sha256: "bf31f8e2b48fc6776471413c2d23ce49f23de60d65439616440051ebdafd6d4e",
        new_sha256: "4abe69b9844d2e5ec4f1eb91af014cf32d789277d19cc67126c8b149ce5bc9e7",
        shard2: Some(Part {
            file: "UD-Q3_K_XL/Qwen4-35B-A3B-abliterated-UD-Q3_K_XL-00002-of-00002.gguf",
            size: 11_520_258_240,
            sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
        }),
        patch_path: "mtp_patch/UD-Q3_K_XL-mtp-20261207.bin",
        patch_size: 486_792_760,
        patch_sha256: "16cc7857c6f04942eb67a15d5c10e352b33ee634fd0e89dd2f5508470343bf9a",
    },
    Pinned {
        tier: "UD-Q4_K_M",
        repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
        revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
        file: "UD-Q4_K_M/Qwen4-35B-A3B-abliterated-UD-Q4_K_M-00001-of-00002.gguf",
        size: 23_664_328_800,
        old_sha256: "2289d497f1037acc3880248f80f426b38cbde6ffaac2a7ca833c2c031b4c053b",
        new_sha256: "93808e18f16e4b34ed3a40d016f1eaa4464e520ccc4b247cba1d842d71137f4a",
        shard2: Some(Part {
            file: "UD-Q4_K_M/Qwen4-35B-A3B-abliterated-UD-Q4_K_M-00002-of-00002.gguf",
            size: 11_520_258_240,
            sha256: "419b93856e79a6f2338160d98d3b6b75042c57786af92c3010405b7b808dc4b4",
        }),
        patch_path: "mtp_patch/UD-Q4_K_M-mtp-20261207.bin",
        patch_size: 593_886_776,
        patch_sha256: "ae4bc2993148419b3933a1d48ddf183c61b29198fd71d78f74bab39d6a6c47d3",
    },
    UD_Q4_K_XL,
    Pinned {
        tier: "UD-Q5_K_XL",
        repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
        revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
        file: "UD-Q5_K_XL/Qwen4-35B-A3B-abliterated-UD-Q5_K_XL-00001-of-00002.gguf",
        size: 27_838_636_640,
        old_sha256: "fac4ee28a6f6e2a77a35c79c4107bf461a9132e5a6ae102bef54bd784f6ddb69",
        new_sha256: "2b7f55d6115eb64d3fefa73ff98a590feb1f52ea37ca2d0fb2fd1c43028e91f5",
        shard2: Some(Part {
            file: "UD-Q5_K_XL/Qwen4-35B-A3B-abliterated-UD-Q5_K_XL-00002-of-00002.gguf",
            size: 15_360_344_256,
            sha256: "936673997e4764f046df6db5b59875c26b2b7cd0dfeb4e369458b02bb9c2f25e",
        }),
        patch_path: "mtp_patch/UD-Q5_K_XL-mtp-20261207.bin",
        patch_size: 707_674_168,
        patch_sha256: "438c1419856831f3d5cfca664b28bbc5e840121150defb0831f6390898437ee9",
    },
    Pinned {
        tier: "UD-Q6_K_XL",
        repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
        revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
        file: "UD-Q6_K_XL/Qwen4-35B-A3B-abliterated-UD-Q6_K_XL-00001-of-00002.gguf",
        size: 30_450_999_392,
        old_sha256: "408243acd4cf5ac1f1c9c41086cd64b32d96560347fd5c5685a4dc554497c53e",
        new_sha256: "220d5281bcbc33e5efdd568163f38e7e36bae3bbd2cc59803ddc5b35bdef3f66",
        shard2: Some(Part {
            file: "UD-Q6_K_XL/Qwen4-35B-A3B-abliterated-UD-Q6_K_XL-00002-of-00002.gguf",
            size: 21_760_487_616,
            sha256: "537fac733dd303202d4d13e517fd27eb0726b4e6452a45ae6540fa5db067ba0e",
        }),
        patch_path: "mtp_patch/UD-Q6_K_XL-mtp-20261207.bin",
        patch_size: 915_168_824,
        patch_sha256: "23ee33367cb8ee19ebefb6f1f8d9c2b111dcc95216c4520c8d998295c421ade4",
    },
    Pinned {
        tier: "UD-Q8_K_XL",
        repo: "SC117/Qwen4-35B-A3B-abliterated-UD-GGUF",
        revision: "adc42b50ad912f36717a5c8836bd1922a18caac7",
        file: "UD-Q8_K_XL/Qwen4-35B-A3B-abliterated-UD-Q8_K_XL-00001-of-00002.gguf",
        size: 40_530_169_952,
        old_sha256: "c4ad2fd95951cf43f2e4fcddb65160b3fa7a1217caf0619fe8fe3affdcf47b0b",
        new_sha256: "547cc05a95fef0ba62db3e4fb516025509f27e09ee9f6f86fd031a3841ecd967",
        shard2: Some(Part {
            file: "UD-Q8_K_XL/Qwen4-35B-A3B-abliterated-UD-Q8_K_XL-00002-of-00002.gguf",
            size: 21_760_487_616,
            sha256: "537fac733dd303202d4d13e517fd27eb0726b4e6452a45ae6540fa5db067ba0e",
        }),
        patch_path: "mtp_patch/UD-Q8_K_XL-mtp-20261207.bin",
        patch_size: 1_718_373_944,
        patch_sha256: "ecde0e73e0d9821f5785c71143272be43e8acdfb882cda5f15f835d84dea5a9e",
    },
];


/// The tier whose shard 1 has this file name and size, if any (the name's last path part, compared without case; the size exactly).
/// This is a **candidate**, a cheap prefilter that reads nothing and proves nothing: a same-name, same-size file with another content
/// is not that tier. Confirm it with [`Pinned::state_of`] (or [`by_digest`]) before calling a file a tier's.
pub fn matching(file_name: &str, size: u64) -> Option<&'static Pinned> {
    matching_in(TIERS, file_name, size)
}

/// The tier and the version of its shard these bytes are, by content alone: [`State::Old`] when `sha256` is the tier's shard before
/// the MTP update, [`State::UpToDate`] when it is the shard after it. `None` for a digest no tier pins, whatever the file's name and
/// size are. This is the content proof of a tier's identity; the name and size only select candidates ([`matching`]).
pub fn by_digest(sha256: &str) -> Option<(&'static Pinned, State)> {
    TIERS.iter().find_map(|p| p.state_of(sha256).map(|state| (p, state)))
}

fn matching_in(tiers: &'static [Pinned], file_name: &str, size: u64) -> Option<&'static Pinned> {
    let base = base_name(file_name);
    tiers.iter().find(|p| p.size == size && base_name(p.file).eq_ignore_ascii_case(base))
}

/// The tier with this label (`UD-Q4_K_XL`), for a caller that names one directly.
pub fn tier(label: &str) -> Option<&'static Pinned> {
    TIERS.iter().find(|p| p.tier.eq_ignore_ascii_case(label))
}

fn base_name(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s)
}

/// What a local shard 1 is, as far as Plinth can tell without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// Not any pinned tier's shard 1: another name or size, or the right name and size with a content that is neither the old nor
    /// the new shard of that tier. Nothing is said or done about such a file.
    NotOurs,
    /// The name and size of a pinned tier's shard 1, but Plinth has no valid digest for the file yet: [`check_hashed`] reads it once.
    Unknown,
    /// Content that is exactly the pinned shard 1 with the new MTP weights already in it.
    UpToDate,
    /// Content that is exactly the pinned shard 1 with the old MTP weights: the patch upgrades it.
    Old,
}

impl State {
    /// `true` when this state is a fact about the file's content (a pinned digest matched), not a candidate.
    pub fn is_proven(self) -> bool {
        matches!(self, State::Old | State::UpToDate)
    }
}

/// The result of [`check`] / [`check_hashed`] for one file.
#[derive(Debug, Clone)]
pub struct Check {
    pub state: State,
    /// The tier the file's content proves it is: `Some` only for [`State::Old`] and [`State::UpToDate`]. A file that only has a
    /// tier's name and size is not that tier, so this is `None` for [`State::Unknown`] and [`State::NotOurs`].
    pub tier: Option<&'static Pinned>,
    /// The tier whose shard 1 this file's name and size are (the prefilter that decides whether the file is looked at at all),
    /// whether or not its content proves it. `None` for a file no tier names.
    pub candidate: Option<&'static Pinned>,
    /// Plinth's digest for the file as it is now, when it has one.
    pub digest: Option<String>,
    pub size: u64,
}

impl Check {
    pub fn json(&self) -> serde_json::Value {
        let tier = self.tier;
        let candidate = self.candidate;
        serde_json::json!({
            "state": self.state,
            "digest": self.digest,
            "size_bytes": self.size,
            "tier": tier.map(|p| p.tier),
            "candidate_tier": candidate.map(|p| p.tier),
            "repo": tier.map(|p| p.repo),
            "file": tier.map(|p| p.file),
            "patch_bytes": tier.map(|p| p.patch_size),
            "patch_sha256": tier.map(|p| p.patch_sha256),
            "old_sha256": tier.map(|p| p.old_sha256),
            "new_sha256": tier.map(|p| p.new_sha256),
        })
    }
}

/// The cheap check: name and size against the table, then the recorded digest. Reads no file contents.
pub fn check(lib: &Library, path: &Path) -> Result<Check> {
    check_in(TIERS, lib, path)
}

fn check_in(tiers: &'static [Pinned], lib: &Library, path: &Path) -> Result<Check> {
    let size = std::fs::metadata(path).at(path)?.len();
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let Some(candidate) = matching_in(tiers, &name, size) else {
        return Ok(Check { state: State::NotOurs, tier: None, candidate: None, digest: None, size });
    };
    let digest = model_digest::known(lib, path);
    // The name and size made it a candidate; the digest is what says it is the tier. A candidate whose recorded content is neither of
    // the tier's two shards is an unknown file, not "the old shard with a change".
    let state = match digest.as_deref() {
        None => State::Unknown,
        Some(d) => candidate.state_of(d).unwrap_or(State::NotOurs),
    };
    Ok(Check { state, tier: state.is_proven().then_some(candidate), candidate: Some(candidate), digest, size })
}

/// [`check`], and when the file is a candidate Plinth has no valid digest for, read it once (`hash mtp shard`, cancellable, with
/// progress) and remember the result. A digest that is already recorded is never computed again: the record only applies while the
/// file's size and modification time stay the same.
pub fn check_hashed(lib: &Library, path: &Path, sink: &dyn Progress) -> Result<Check> {
    check_hashed_in(TIERS, lib, path, sink)
}

pub(crate) fn check_hashed_in(tiers: &'static [Pinned], lib: &Library, path: &Path, sink: &dyn Progress) -> Result<Check> {
    let first = check_in(tiers, lib, path)?;
    if first.state != State::Unknown {
        return Ok(first);
    }
    let candidate = first.candidate.expect("an unknown file has a candidate tier by name and size");
    let digest = model_digest::ensure(lib, "mtp shard", path, sink)?;
    let state = candidate.state_of(&digest).unwrap_or(State::NotOurs);
    Ok(Check { state, tier: state.is_proven().then_some(candidate), candidate: Some(candidate), digest: Some(digest), size: first.size })
}

/// One shard 1 candidate the library holds, and what it is.
#[derive(Debug, Clone)]
pub struct Found {
    /// The file itself: the link in its model folder, or the file an import left where the user keeps it. A plan, a dry run and an
    /// upgrade take this path, so everything they write lands beside these bytes, on the volume they are on.
    pub path: PathBuf,
    pub check: Check,
}

/// Every shard 1 candidate below `<library>/models`, with the cheap [`check`] of each: the files whose name and size are a pinned
/// tier's shard 1 (the prefilter [`matching`] is, which proves nothing). Each model folder is read through
/// [`plinth_runtime::library::folder_files`], so a model imported from another volume - its folder holds the manifest and the import
/// sidecar, and its bytes stay where the user keeps them - is searched like any other, under the path its bytes are at (the file a
/// plan or an upgrade is given, so the journal, the temp copy and the free-space reading are all on that file's own volume). A
/// referenced file whose source is gone is left out by that reader: nothing unreadable is offered. Nothing here reads file contents;
/// a candidate Plinth has no valid digest for is [`State::Unknown`] until [`library_shards_hashed`] streams it.
pub fn library_shards(lib: &Library) -> Result<Vec<Found>> {
    library_shards_in(TIERS, lib, None)
}

/// [`library_shards`], and a candidate Plinth has no valid digest for is read once (`hash mtp shard`, cancellable, with progress) and
/// the result recorded, as [`check_hashed`] does.
pub fn library_shards_hashed(lib: &Library, sink: &dyn Progress) -> Result<Vec<Found>> {
    library_shards_in(TIERS, lib, Some(sink))
}

/// [`library_shards`] with the tier table given (tests use a fixture tier), and, when `sink` is given, one read of a candidate Plinth
/// has no valid digest for.
pub(crate) fn library_shards_in(tiers: &'static [Pinned], lib: &Library, sink: Option<&dyn Progress>) -> Result<Vec<Found>> {
    let mut out = Vec::new();
    for path in shard_paths_in(tiers, &lib.root().join("models")) {
        // The listing is a snapshot of the folders: a file that went away while the library was read is not a candidate any more.
        let checked = match sink {
            Some(sink) => check_hashed_in(tiers, lib, &path, sink),
            None => check_in(tiers, lib, &path),
        };
        match checked {
            Ok(check) => out.push(Found { path, check }),
            Err(Error::Io { .. }) => continue,
            Err(e) => return Err(e),
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// The files below `dir` with the name and size of a pinned tier's shard 1, as the paths their bytes are at.
///
/// A model folder (one with a manifest or an import sidecar) is read as a whole through [`folder_files`], which is the one reader that
/// knows a file an import kept on another volume, and whose list already leaves out a referenced source that is gone. Nothing below
/// such a folder is walked again: the files it lists are all of it. Other folders are walked as before, so a folder a user filled by
/// hand is still searched.
fn shard_paths_in(tiers: &'static [Pinned], dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_shard_paths(tiers, dir, 0, &mut out);
    out
}

fn walk_shard_paths(tiers: &'static [Pinned], dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    if dir.join(MANIFEST_FILE).is_file() || import_sidecar(dir).is_some() {
        for f in folder_files(dir) {
            let name = f.path.rsplit('/').next().unwrap_or(&f.path);
            if matching_in(tiers, name, f.size).is_some() {
                out.push(f.absolute);
            }
        }
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        if e.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if depth < 8 {
                walk_shard_paths(tiers, &e.path(), depth + 1, out);
            }
        } else if ft.is_file() {
            let name = e.file_name().to_string_lossy().into_owned();
            if matching_in(tiers, &name, e.metadata().map(|m| m.len()).unwrap_or(0)).is_some() {
                out.push(e.path());
            }
        }
    }
}

/// How the patch is applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Write the patched file beside the original, verify it, then replace the original in one atomic rename (the default).
    Safe,
    /// Save the original bytes of every patched range to a journal, then patch the file in place (only for a file of its own, and only
    /// when a second copy does not fit; the journal is what a failure or a crash is restored from).
    InPlace,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Safe => "safe",
            Mode::InPlace => "in-place",
        }
    }
}

/// What an upgrade of one file would download and write, and the mode the space and the file's links allow.
#[derive(Debug, Clone)]
pub struct Plan {
    pub path: PathBuf,
    pub tier: &'static Pinned,
    /// The mode this plan would run in (safe unless a second copy does not fit and the file is its own).
    pub mode: Mode,
    pub shard_bytes: u64,
    pub patch_bytes: u64,
    /// Free space on the file's volume now.
    pub free_bytes: u64,
    /// What the chosen mode needs free before it starts: the patched copy plus the patch for the safe route, twice the patch for
    /// the in-place route (the patch file and its journal).
    pub needs_bytes: u64,
    /// There is room for the in-place route and the file is not shared.
    pub in_place_available: bool,
    pub safe_available: bool,
    /// How many directory entries point at the file's bytes (1 = unshared). `None` when it cannot be told.
    pub links: Option<u64>,
    /// Why the in-place route cannot be used, when it cannot (a shared hard link, an unknown link count, no room).
    pub in_place_refused: Option<String>,
}

impl Plan {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.to_string_lossy(),
            "tier": self.tier.tier,
            "repo": self.tier.repo,
            "patch_path": self.tier.patch_path,
            "patch_bytes": self.patch_bytes,
            "patch_sha256": self.tier.patch_sha256,
            "shard_bytes": self.shard_bytes,
            "mode": self.mode,
            "free_bytes": self.free_bytes,
            "needs_bytes": self.needs_bytes,
            "safe_needs_bytes": safe_needs(self.shard_bytes, self.patch_bytes),
            "in_place_needs_bytes": in_place_needs(self.patch_bytes),
            "safe_available": self.safe_available,
            "in_place_available": self.in_place_available,
            "links": self.links,
            "in_place_refused": self.in_place_refused,
            // the safe route writes a second copy and replaces this path's entry: the old blob is still there, so no space comes back
            "safe_frees_nothing": true,
        })
    }
}

/// What the safe route needs free: the patched copy and the patch file beside it.
pub fn safe_needs(shard_bytes: u64, patch_bytes: u64) -> u64 {
    shard_bytes.saturating_add(patch_bytes)
}

/// What the in-place route needs free: the patch file and the journal that holds the bytes it replaces.
pub fn in_place_needs(patch_bytes: u64) -> u64 {
    patch_bytes.saturating_mul(2)
}

/// What an upgrade of `path` would do. `prefer_in_place` asks for the in-place route when it fits. Refuses when the file is not the
/// old shard (by [`check`]: it must have a recorded digest, so a dry run hashes nothing).
pub fn plan(lib: &Library, path: &Path, prefer_in_place: bool) -> Result<Plan> {
    plan_in(TIERS, lib, path, prefer_in_place, None)
}

/// [`plan`] with the tier table and a fixed free-space reading (tests).
pub(crate) fn plan_in(tiers: &'static [Pinned], lib: &Library, path: &Path, prefer_in_place: bool, free_override: Option<u64>) -> Result<Plan> {
    let c = check_in(tiers, lib, path)?;
    plan_for(&c, path, prefer_in_place, free_override)
}

/// [`plan`] for a check that was already made (the upgrade reuses the one it hashed for).
pub(crate) fn plan_for(c: &Check, path: &Path, prefer_in_place: bool, free_override: Option<u64>) -> Result<Plan> {
    let Some(candidate) = c.candidate else {
        return Err(Error::Unsupported(format!(
            "{} is not the shard 1 of a tier Plinth knows the MTP patch for, so there is nothing to upgrade.",
            path.display()
        )));
    };
    match c.state {
        State::Old => {}
        State::UpToDate => {
            return Err(Error::Unsupported(format!("{} already has the new MTP weights; there is nothing to upgrade.", path.display())))
        }
        State::Unknown => {
            return Err(Error::Unsupported(format!(
                "Plinth has no valid SHA-256 for {} yet, so it cannot tell whether the MTP patch applies. Run `plinth models mtp-check --hash` (or open the model in the app) first.",
                path.display()
            )))
        }
        State::NotOurs => {
            return Err(Error::Unsupported(format!(
                "{} has the name and size of the {} shard 1, but its SHA-256 is neither the old nor the new shard of it: it is an unknown file, not that tier, so the MTP patch is not offered and the file is left alone.",
                path.display(),
                candidate.tier
            )))
        }
    }
    let tier = c.tier.expect("State::Old proves the tier by content");
    let dir = path.parent().unwrap_or(Path::new("."));
    let free = match free_override {
        Some(f) => f,
        None => fs4::available_space(dir).map_err(|e| Error::Io { path: dir.to_path_buf(), source: e })?,
    };
    let safe = safe_needs(tier.size, tier.patch_size);
    let in_place = in_place_needs(tier.patch_size);
    let safe_available = free >= safe;
    // An in-place patch writes through the file's bytes: with more than one hard link (a model the downloader materialised from the
    // content store) that would change the store's blob and every other model linked to it, so such a file may only take the safe
    // route, which replaces this path's directory entry and leaves the blob and the other links alone.
    let links = hard_links(path);
    let shared = links.map_or(true, |n| n > 1);
    let in_place_available = free >= in_place && !shared;
    let in_place_refused = if shared {
        shared_refusal(path, links)
    } else if free < in_place {
        Some(format!("The in-place route needs {} free next to {} (the patch and its journal), and only {:.1} GB is free.", gb(in_place), path.display(), free as f64 / 1e9))
    } else {
        None
    };
    let mode = if prefer_in_place {
        Mode::InPlace
    } else if safe_available {
        Mode::Safe
    } else {
        Mode::InPlace
    };
    let needs_bytes = match mode {
        Mode::Safe => safe,
        Mode::InPlace => in_place,
    };
    if mode == Mode::InPlace {
        if let Some(why) = &in_place_refused {
            return Err(Error::Unsupported(format!(
                "{why}{}",
                if safe_available {
                    " The safe route fits: it needs a second copy of the shard and keeps the old bytes beside it."
                } else {
                    " The safe route does not fit either: Free some space and try again."
                }
            )));
        }
    }
    Ok(Plan {
        path: path.to_path_buf(),
        tier,
        mode,
        shard_bytes: tier.size,
        patch_bytes: tier.patch_size,
        free_bytes: free,
        needs_bytes,
        in_place_available,
        safe_available,
        links,
        in_place_refused,
    })
}

/// The exact size of the journal of these ranges: the header, each range's 16 bytes, and the original bytes it holds.
fn journal_bytes(records: &[Record]) -> u64 {
    JOURNAL_HEADER + records.iter().map(|r| bpd::RECORD_BYTES + r.length).sum::<u64>()
}

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// The Windows information block of an open file: its link count, and the volume and file numbers that identify it.
#[cfg(windows)]
fn file_info(file: &File) -> Option<windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION};
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` owns a live file handle for the call, and `info` is a valid out parameter.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    (ok != 0).then_some(info)
}

/// How many directory entries point at the bytes of an open file (1 = unshared). `None` when it cannot be told. This is the count
/// that matters for a write: it is read from the very handle the write goes through, so a file replaced between a plan and the write
/// (or a link added meanwhile) cannot be mistaken for the file that was checked.
pub fn hard_links_of(file: &File) -> Option<u64> {
    #[cfg(windows)]
    {
        file_info(file).map(|i| i.nNumberOfLinks as u64)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        file.metadata().ok().map(|m| m.nlink())
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = file;
        None
    }
}

/// How many directory entries point at the bytes of `path` (1 = unshared). `None` when it cannot be told. A read-only open of the
/// path: for the checks that precede a write, use [`hard_links_of`] on the handle the write goes through.
pub fn hard_links(path: &Path) -> Option<u64> {
    File::open(path).ok().and_then(|f| hard_links_of(&f))
}

/// `Some(sentence)` when an in-place write through `path` would change bytes other names point at (the content store's blob, another
/// model), or when the count cannot be read: such a file may only take the safe route, which replaces this path's entry.
fn shared_refusal(path: &Path, links: Option<u64>) -> Option<String> {
    match links {
        Some(1) => None,
        Some(n) => Some(format!(
            "{} is one of {n} hard links to the same bytes (a model the downloader stored is linked to the content store), so patching it in place would change the content store and every other link at once. Only the safe route may modify a shared file: it writes a verified copy and replaces this path's entry; the other link and the store keep the old bytes, and no space is freed until they are deleted.",
            path.display()
        )),
        None => Some(format!("Plinth cannot tell how many hard links {} has, so it does not patch it in place.", path.display())),
    }
}

/// The refusal of a replay into a file that is not the journal's file: a shared file is somebody's blob (a re-downloaded shard
/// materialised from the store, another model), so writing the journal's bytes into it would change every link.
fn journal_not_applicable(path: &Path, links: Option<u64>) -> String {
    let journal = journal_path(path);
    match links {
        Some(n) if n > 1 => format!(
            "The journal at {} does not apply to this file: {} is one of {n} hard links to the same bytes (a model linked to the content store), and replaying the journal would change every link. The file is left untouched and the journal is kept as not applicable to this file; it can be deleted once you confirm the file is the shard you want.",
            journal.display(),
            path.display()
        ),
        _ => format!(
            "The journal at {} does not apply to this file: Plinth cannot tell how many hard links {} has, and it never replays a journal into a file it cannot check. The file is left untouched and the journal is kept.",
            journal.display(),
            path.display()
        ),
    }
}

/// Upgrades and recoveries of one file in this process, by canonical lower-case path. A start of that model is refused while one is
/// here (`EngineHost` asks [`start_refusal`]), and a second upgrade or recovery of the same file is refused too, so the app's start
/// recovery, a user's upgrade and the gateway's auto-load cannot overlap.
fn jobs() -> &'static Mutex<HashMap<String, &'static str>> {
    static JOBS: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    JOBS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn job_key(path: &Path) -> String {
    let p = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    p.to_string_lossy().to_lowercase()
}

/// Held for the whole upgrade or recovery of one file; dropping it lets a start and the next job go.
#[derive(Debug)]
pub(crate) struct JobGuard {
    key: String,
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        jobs().lock().unwrap_or_else(|p| p.into_inner()).remove(&self.key);
    }
}

fn begin_job(path: &Path) -> Result<JobGuard> {
    let key = job_key(path);
    let mut g = jobs().lock().unwrap_or_else(|p| p.into_inner());
    if g.contains_key(&key) {
        return Err(Error::Unsupported(format!(
            "{} is already being upgraded or restored by another MTP job; wait for it to finish.",
            path.display()
        )));
    }
    g.insert(key.clone(), "an MTP job");
    Ok(JobGuard { key })
}

/// The shared lock a start holds from before its plan until the engine has stopped using the model (its whole run: a running engine
/// keeps the file mapped, and the upgrade never patches a file in use). Refused while an upgrade or recovery of the file holds the
/// exclusive lock, in this process or another.
pub fn start_lock(path: &Path) -> Result<FileLock> {
    plinth_runtime::filelock::start_lock(path).map_err(Into::into)
}

/// The exclusive lock an MTP upgrade (either route) or a recovery holds from before it checks the plan and downloads to the commit or
/// the rollback. Refused while a start holds the file (loading or running it), in this process or another.
pub fn maintenance_lock(path: &Path) -> Result<FileLock> {
    plinth_runtime::filelock::maintenance_lock(path).map_err(Into::into)
}

/// The shared locks of `paths`, taken in path order (two starts cannot deadlock) and released together. Every file the launch reads
/// is locked, not only the shards: a projector or a draft model can be replaced or upgraded like any other file.
pub fn lock_paths(paths: &[PathBuf]) -> Result<Vec<FileLock>> {
    let mut paths: Vec<PathBuf> = paths.to_vec();
    paths.sort();
    paths.dedup();
    let mut held = Vec::with_capacity(paths.len());
    for p in paths {
        held.push(start_lock(&p)?);
    }
    Ok(held)
}

/// The shared locks of every shard of `model` (and its companions), taken in path order and released together.
pub fn start_locks(model: &ModelFiles) -> Result<Vec<FileLock>> {
    let mut paths: Vec<PathBuf> = model.shards.clone();
    paths.extend(model.companions.iter().cloned());
    lock_paths(&paths)
}

/// Why a start of these files must wait: one of them is being upgraded or restored right now, or an unfinished journal waits for a
/// recovery. Called from the shared start path (`EngineHost`) with every file of the resolved set, so a person's start, the
/// management API and the gateway's auto-load are all refused the same way.
pub fn start_refusal_for(paths: &[PathBuf]) -> Option<String> {
    let mut paths: Vec<&PathBuf> = paths.iter().collect();
    paths.sort();
    paths.dedup();
    for path in paths {
        if jobs().lock().unwrap_or_else(|p| p.into_inner()).contains_key(&job_key(path)) {
            return Some(format!("{} is being upgraded (an MTP job is running); wait for it to finish.", path.display()));
        }
        if journal_path(path).is_file() {
            return Some(format!(
                "An unfinished MTP upgrade left a journal at {}; the file must be restored (Plinth does it at start, or from the model's MTP notice) before the model can be loaded.",
                journal_path(path).display()
            ));
        }
    }
    None
}

/// [`start_refusal_for`] for a model's own files (its shards and companions).
pub fn start_refusal(model: &ModelFiles) -> Option<String> {
    let mut paths: Vec<PathBuf> = model.shards.clone();
    paths.extend(model.companions.iter().cloned());
    start_refusal_for(&paths)
}

/// The journal of an in-place upgrade of `path`: `<file>.mtp-journal`, beside it (same volume, so a restore is a seek and a write).
pub fn journal_path(path: &Path) -> PathBuf {
    with_suffix(path, ".mtp-journal")
}

/// The journal while it is written: `<file>.mtp-journal.tmp`. Only a synced journal is renamed to [`journal_path`], so a crash while
/// writing it leaves no journal and the model untouched; a left-over `.tmp` is deleted on the next start or recovery.
pub fn journal_tmp_path(path: &Path) -> PathBuf {
    with_suffix(path, ".mtp-journal.tmp")
}

/// A journal that is done with but could not be deleted: `<file>.mtp-journal.done`. Ignored by the start guard and by
/// [`pending_journals`]; the next recovery deletes it and gives its ledger charge back.
fn journal_done_path(path: &Path) -> PathBuf {
    with_suffix(path, ".mtp-journal.done")
}

fn with_suffix(path: &Path, add: &str) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "model.gguf".into());
    name.push(add);
    path.with_file_name(name)
}

/// `MTPJRNL2`: 8 magic + 4 version + 32 source SHA-256 + 32 output SHA-256 + 8 file size + 8 range count.
const JOURNAL_MAGIC: &[u8; 8] = b"MTPJRNL2";
const JOURNAL_VERSION: u32 = 1;
const JOURNAL_HEADER: u64 = 8 + 4 + 32 + 32 + 8 + 8;
/// One range in a journal: where it replaces bytes in the model, how many, and where its original bytes sit in the journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JournalRange {
    offset: u64,
    length: u64,
    at: u64,
}

/// A validated journal: what it restores and where its bytes are.
struct Journal {
    src_sha256: String,
    file_size: u64,
    ranges: Vec<JournalRange>,
}

/// What an upgrade did.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub path: PathBuf,
    pub tier: &'static str,
    pub mode: Mode,
    pub shard_bytes: u64,
    pub patch_bytes: u64,
    /// The old bytes restored from a journal before the upgrade started (a crash of an earlier run).
    pub recovered: bool,
    pub seconds: f64,
}

impl Outcome {
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "path": self.path.to_string_lossy(), "tier": self.tier, "mode": self.mode, "shard_bytes": self.shard_bytes,
            "patch_bytes": self.patch_bytes, "recovered": self.recovered, "seconds": self.seconds,
        })
    }
}

/// Upgrades the shard 1 at `path` with the pinned patch: download it (charged to the library's ledger), verify it and the header,
/// apply it in `mode`, verify the result and record the new digest. Refuses while another program has the file open ([`in_use`]),
/// while another MTP job of the same file runs, when the file is not the old shard, and when the chosen mode does not fit (see
/// [`plan`]). A failure leaves the original as it was: the safe route writes and verifies a second copy first, and the in-place
/// route is restored from its journal (a rollback that cannot finish returns [`Error::NeedsRecovery`]).
pub fn upgrade(lib: &Library, path: &Path, mode: Mode, downloader: &dyn Downloader, sink: &dyn Progress) -> Result<Outcome> {
    upgrade_in(TIERS, lib, path, mode, lib.budget()?, downloader, sink)
}

/// [`upgrade`] with the tier table and the disk budget given instead of read from the environment (tests, and a caller that
/// already holds the ledger).
pub(crate) fn upgrade_in(
    tiers: &'static [Pinned],
    lib: &Library,
    path: &Path,
    mode: Mode,
    budget: Option<Budget>,
    downloader: &dyn Downloader,
    sink: &dyn Progress,
) -> Result<Outcome> {
    let started = Instant::now();
    // One upgrade or recovery of this file at a time, and no start of it while this runs.
    let _job = begin_job(path)?;
    // The cross-process exclusive lock of this file: from before the journal recovery, the plan check and the download to the commit
    // or the rollback. A start in this or another process (the app's gateway, a CLI run) is refused while it is held.
    let file_lock = maintenance_lock(path)?;
    // A journal left by a crash of an earlier run: restore it first, so the file is the old shard again.
    let recovered = recover_locked(tiers, lib, path, budget.as_ref(), sink, &file_lock)?.is_some();
    if let Some(why) = in_use(path) {
        return Err(Error::Unsupported(why));
    }
    let c = check_hashed_in(tiers, lib, path, sink)?;
    let Some(candidate) = c.candidate else {
        return Err(Error::Unsupported(format!("{} is not a shard 1 Plinth knows an MTP patch for.", path.display())));
    };
    match c.state {
        State::Old => {}
        State::UpToDate => return Err(Error::Unsupported(format!("{} already has the new MTP weights.", path.display()))),
        State::Unknown => return Err(Error::Unsupported(format!("Plinth could not establish the SHA-256 of {}.", path.display()))),
        State::NotOurs => {
            return Err(Error::Unsupported(format!(
                "{} has the name and size of the {} shard 1, but its SHA-256 is neither the old nor the new shard of it: it is an unknown file, so it is left alone.",
                path.display(),
                candidate.tier
            )))
        }
    }
    let tier = c.tier.expect("State::Old proves the tier by content");
    let p = plan_for(&c, path, mode == Mode::InPlace, None)?;
    if p.mode != mode {
        return Err(Error::Unsupported(format!(
            "The {} route needs {} free next to the model and only {:.1} GB is free. {}",
            mode.as_str(),
            gb(p.needs_bytes),
            p.free_bytes as f64 / 1e9,
            if p.in_place_available { "The in-place route fits." } else { "Free some space and try again." }
        )));
    }

    // The patch, through the library's own resumable downloader: it is charged to PLINTH_MAX_NEW_BYTES as it is written, verified
    // against the pinned SHA-256, and kept when the upgrade fails so a retry does not download it again.
    let patch = patch_file(lib, tier);
    if let Some(dir) = patch.parent() {
        std::fs::create_dir_all(dir).at(dir)?;
    }
    let urls = crate::basalt::native_pack::public_urls(tier.patch_path, tier.revision, tier.repo);
    downloader.download(
        &DownloadRequest { urls, dest: patch.clone(), expected_sha256: tier.patch_sha256.to_string(), expected_size: tier.patch_size },
        sink,
    )?;

    let new_lock = match mode {
        Mode::Safe => apply_safe(path, &patch, tier, budget.as_ref(), sink, &file_lock)?,
        Mode::InPlace => {
            patch_in_place(tiers, path, &patch, tier, budget.as_ref(), sink, &file_lock)?;
            None
        }
    };

    // The patch is no longer needed. Its bytes leave the disk, so the ledger gives back what it charged for it, and only when it is
    // really gone.
    let freed = std::fs::metadata(&patch).map(|m| m.len()).unwrap_or(0);
    if delete_if_exists(&patch) {
        if let Some(b) = &budget {
            let _ = b.give_back_deleted(&[Deleted { path: patch.clone(), freed }], "the MTP patch was deleted once it was applied");
        }
    }
    model_digest::record(lib, path, tier.new_sha256, model_digest::Origin::Patch)?;
    // A safe route's new identity is held until its digest is recorded; only then is the new file an ordinary, lockable model file.
    drop(new_lock);
    Ok(Outcome {
        path: path.to_path_buf(),
        tier: tier.tier,
        mode,
        shard_bytes: tier.size,
        patch_bytes: tier.patch_size,
        recovered,
        seconds: started.elapsed().as_secs_f64(),
    })
}

/// Where the pinned patch is downloaded: `<library>/downloads/mtp-<first 16 of its SHA-256>.bin` (one name per patch, so a retry
/// resumes the same part file).
pub fn patch_file(lib: &Library, tier: &Pinned) -> PathBuf {
    lib.downloads_dir().join(format!("mtp-{}.bin", &tier.patch_sha256[..16.min(tier.patch_sha256.len())]))
}

/// `true` when the file is gone afterwards (also when there was nothing there).
fn delete_if_exists(path: &Path) -> bool {
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(_) => !path.exists(),
    }
}

/// Deletes a file Plinth wrote and gives back what the ledger charged for it (its record, never more), only when the delete worked:
/// a file that is still there keeps its bytes counted and its record with them.
fn delete_and_give_back(budget: Option<&Budget>, path: &Path, what: &str) -> bool {
    let freed = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if !delete_if_exists(path) {
        return false;
    }
    if let Some(b) = budget {
        let _ = b.give_back_deleted(&[Deleted { path: path.to_path_buf(), freed }], what);
    }
    true
}

/// Moves a journal that was used but could not be deleted out of the start guard's way (`<file>.mtp-journal.done` is ignored) and moves
/// its ledger record with it, but only after the rename worked, so a later delete of the `.done` file gives back exactly what the
/// journal was charged - once.
fn retire_journal(budget: Option<&Budget>, journal: &Path, path: &Path) -> bool {
    let done = journal_done_path(path);
    if std::fs::rename(journal, &done).is_err() {
        return false;
    }
    if let Some(b) = budget {
        let _ = b.rename_charged(journal, &done);
    }
    true
}

/// The safe route: patch into a temp file next to the original, verify it, then replace the original in one atomic rename. A failure
/// leaves the original as it was and gives back what it charged for the temp files it deletes.
fn apply_safe(
    path: &Path,
    patch: &Path,
    tier: &Pinned,
    budget: Option<&Budget>,
    sink: &dyn Progress,
    lock: &FileLock,
) -> Result<Option<FileLock>> {
    // The applier reads the source by path: it must be the file the lock protects, or the new copy would be built from another file.
    if identity_of(path)? != lock.identity() {
        return Err(Error::Unsupported(format!(
            "{} is not the file Plinth locked: the path was replaced while the upgrade was starting. Nothing was written.",
            path.display()
        )));
    }
    let tmp = temp_path(path);
    let limits = Limits::capped(tier.size).with_budget(budget.cloned());
    let r = bpd::apply(path, patch, &tmp, tier.new_sha256, Some(tier.old_sha256), &limits, sink);
    if let Err(e) = r {
        delete_and_give_back(budget, &bpd::partial_path(&tmp), "an unfinished MTP output was deleted");
        delete_and_give_back(budget, &tmp, "an unfinished MTP output was deleted");
        return Err(e);
    }
    // The temporary file is a new identity, and the replace makes it the model file: the protocol locks it before that happens and
    // checks that the entry still names the locked file, so the new identity is protected from the moment it is created as the
    // replacement and a replace by something else is not overwritten by ours.
    let tmp_lock = match plinth_runtime::filelock::replace_locked(path, &tmp, lock) {
        Ok(l) => l,
        Err(e) => {
            delete_and_give_back(budget, &tmp, "an MTP output was deleted because the model changed under the upgrade");
            return Err(Error::from(e));
        }
    };
    // The bytes the applier charged on the temp file are now the model file, so the record follows it (the old copy is gone).
    if let Some(b) = budget {
        let _ = b.rename_charged(&tmp, path);
    }
    Ok(Some(tmp_lock))
}

/// The temp file the safe route writes: `<file>.mtp-new` beside the original (same volume, so the replace is one rename).
pub fn temp_path(path: &Path) -> PathBuf {
    with_suffix(path, ".mtp-new")
}

/// `Some(sentence)` when another program has `path` open in a way that would make patching it unsafe: the model is loaded by an
/// engine (llama.cpp keeps the file open for its whole life) or another program holds it. The upgrade's real exclusion is
/// [`hold_model`](hold_model), which keeps the file closed to everyone for the whole in-place transaction; this is the early,
/// friendly answer for a plan and a dry run.
pub fn in_use(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    open_by_another_program(path).then(|| {
        format!(
            "{} is open by another program (an engine that runs it, or a download). Stop it first: the MTP upgrade never patches a file that is in use.",
            path.display()
        )
    })
}

/// Whether another program has `path` open. On Windows this is a read handle that shares nothing, and a handle that allows
/// reading is enough to prove it is open; anywhere else nothing is checked and the answer is `false` (the same platform limit
/// [`crate::job::process_alive`] has). Used by [`in_use`] and by the library cleanup, which must not delete a file another
/// Plinth is writing or reading (`plinth cache clean`, [`crate::cache`]).
pub fn open_by_another_program(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        match OpenOptions::new().read(true).share_mode(0).open(path) {
            Ok(_) => false,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        false
    }
}

/// Opens the model for the whole in-place transaction (and a replay): reads and writes, and on Windows shares nothing, so no engine
/// can open it while the journal, the patch or a restore runs - the check is not a window any more, it is the handle itself.
fn hold_model(path: &Path) -> Result<File> {
    let mut o = OpenOptions::new();
    o.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0);
    }
    o.open(path).map_err(|e| {
        #[cfg(windows)]
        if e.raw_os_error() == Some(32) {
            return Error::Unsupported(format!(
                "{} is open by another program (an engine that runs it, or a download). Stop it first: the MTP upgrade never patches a file that is in use.",
                path.display()
            ));
        }
        Error::Io { path: path.to_path_buf(), source: e }
    })
}

/// Opens the journal for the whole replay: one read-only handle that on Windows shares reads only (no other writer, and no delete or
/// rename, while the replay runs) and that is held until the restored file is verified. The parse, the dry-run hash and the replay all
/// read this handle, so a journal swapped by path after the dry run cannot change what is written; on Unix, where a rename cannot be
/// refused, the open handle still pins the same bytes.
fn hold_journal(journal: &Path) -> Result<File> {
    let mut o = OpenOptions::new();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0x0000_0001); // FILE_SHARE_READ: nobody may write, delete or rename it while the replay runs
    }
    o.open(journal).map_err(|e| Error::Io { path: journal.to_path_buf(), source: e })
}

/// One restored file: the journal of an in-place upgrade that did not finish was replayed, and the file is the old shard again.
#[derive(Debug, Clone)]
pub struct Recovery {
    pub path: PathBuf,
    pub journal: PathBuf,
    pub bytes: u64,
    /// The digest the restored file was verified to have (the journal's source hash).
    pub sha256: String,
}

/// Undoes an unfinished in-place upgrade of `path`: when `<file>.mtp-journal` exists, it is validated against the pinned tiers and the
/// current file, the file is verified (with the journal's bytes standing in for the patched ranges) against the journal's source hash,
/// and only then are the ranges written back; the restored file is hashed again and only a file that is the old shard again gets its
/// journal deleted. `Ok(None)` when there is nothing to do. A target that does not verify, or a damaged journal, is left untouched
/// with the journal kept: nothing is written that could not be checked first.
pub fn recover(lib: &Library, path: &Path, sink: &dyn Progress) -> Result<Option<Recovery>> {
    recover_with(TIERS, lib, path, sink)
}

/// [`recover`] with the tier table given (tests): a journal is only replayed when it belongs to one of `tiers`.
pub(crate) fn recover_with(tiers: &'static [Pinned], lib: &Library, path: &Path, sink: &dyn Progress) -> Result<Option<Recovery>> {
    let budget = lib.budget()?;
    recover_with_budget(tiers, lib, path, budget, sink)
}

/// [`recover_with`] with the ledger given instead of read from the environment (tests, and an upgrade that already holds it).
pub(crate) fn recover_with_budget(
    tiers: &'static [Pinned],
    lib: &Library,
    path: &Path,
    budget: Option<Budget>,
    sink: &dyn Progress,
) -> Result<Option<Recovery>> {
    let _job = begin_job(path)?;
    // The cross-process exclusive lock: a start that is loading or running the file refuses the recovery, and the recovery refuses it.
    let file_lock = maintenance_lock(path)?;
    recover_locked(tiers, lib, path, budget.as_ref(), sink, &file_lock)
}

/// [`recover`] for a caller that already holds the file's [`JobGuard`] and exclusive lock.
fn recover_locked(
    tiers: &'static [Pinned],
    lib: &Library,
    path: &Path,
    budget: Option<&Budget>,
    sink: &dyn Progress,
    lock: &FileLock,
) -> Result<Option<Recovery>> {
    // A leftover `.tmp` was never published (the model is untouched): delete it and give back what it was charged. A `.done` journal
    // is one that was used and could not be deleted at the time.
    delete_and_give_back(budget, &journal_tmp_path(path), "an unfinished MTP journal was deleted");
    delete_and_give_back(budget, &journal_done_path(path), "an MTP journal that was already used was deleted");
    let journal = journal_path(path);
    if !journal.is_file() {
        return Ok(None);
    }
    // One protected handle for the parse, the dry-run hash and the replay: nobody can replace or delete the journal under us.
    let jh = hold_journal(&journal)?;
    // Everything is checked before one byte is written: the journal's format and completeness, the tier it belongs to, and that the
    // file's bytes outside the ranges still are the old shard (with the journal's bytes standing in for the ranges).
    let j = read_journal(tiers, &journal, &jh, path)?;
    // The file the exclusive handle points at is the one that is written: its link count is read from that handle, and a shared file
    // (a re-downloaded shard materialised from the store) is refused before any write, with the journal kept as not applicable.
    let file = hold_model(path)?;
    if file_identity(&file) != Some(lock.identity()) {
        return Err(Error::Unsupported(format!(
            "{} is not the file Plinth locked: the path was replaced while the recovery was starting. Nothing was written and the journal is kept.",
            path.display()
        )));
    }
    let links = hard_links_of(&file);
    if links.map_or(true, |n| n > 1) {
        return Err(Error::Unsupported(journal_not_applicable(path, links)));
    }
    verify_restored(&file, &journal, &jh, &j, sink)?;
    let links = hard_links_of(&file);
    if links.map_or(true, |n| n > 1) {
        return Err(Error::Unsupported(journal_not_applicable(path, links)));
    }
    restore_from_journal(&file, &journal, &jh, &j, sink)?;
    let sha = hash_handle(&file, path, sink)?;
    if !sha.eq_ignore_ascii_case(&j.src_sha256) {
        return Err(Error::Unsupported(format!(
            "The journal of {} was replayed, but the file hashes to {sha} instead of the old shard {}; the journal is kept at {}.",
            path.display(),
            j.src_sha256,
            journal.display()
        )));
    }
    // The replay is done and verified: the handle goes now, because its share mode denies the delete (and the rename) it took.
    drop(jh);
    let freed = std::fs::metadata(&journal).map(|m| m.len()).unwrap_or(0);
    if delete_if_exists(&journal) {
        if let Some(b) = budget {
            let _ = b.give_back_deleted(&[Deleted { path: journal.clone(), freed }], "the MTP journal was replayed and deleted");
        }
    } else {
        // The bytes are restored and verified, so the model may be used; the journal only could not be removed. Keep it out of the
        // start guard's way (`<file>.mtp-journal.done` is ignored), its charge moving with it, and let the next recovery delete it.
        retire_journal(budget, &journal, path);
    }
    model_digest::record(lib, path, &sha, model_digest::Origin::Local)?;
    Ok(Some(Recovery { path: path.to_path_buf(), journal, bytes: j.ranges.iter().map(|r| r.length).sum(), sha256: sha }))
}

/// The model files of this library with an unfinished in-place upgrade (a `*.mtp-journal` beside them), for a start-up recovery.
/// Only `<library>/models` is walked: a journal can only sit beside a model file, because only a model file is ever patched, and the
/// library's other folders (the store, downloads, derived packs) are never scanned.
pub fn pending_journals(lib: &Library) -> Vec<PathBuf> {
    journal_like(lib).into_iter().filter(|(_, f)| f.to_string_lossy().to_ascii_lowercase().ends_with(".mtp-journal")).map(|(m, _)| m).collect()
}

/// Every model path with an MTP file beside it (a journal, an unpublished `.tmp` or a used `.done`).
fn journal_like(lib: &Library) -> Vec<(PathBuf, PathBuf)> {
    fn walk(dir: &Path, depth: u32, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() => {
                    if depth < 8 && !e.file_name().to_string_lossy().starts_with('.') {
                        walk(&p, depth + 1, out);
                    }
                }
                Ok(t) if t.is_file() => {
                    if p.to_string_lossy().to_ascii_lowercase().contains(".mtp-journal") {
                        out.push(p);
                    }
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(&lib.root().join("models"), 0, &mut found);
    let mut out: Vec<(PathBuf, PathBuf)> = found.into_iter().map(|f| (model_of_journal(&f), f)).collect();
    out.sort();
    out.dedup();
    out
}

/// [`recover`] for every model with an unfinished upgrade (the app calls this at start, before its gateway runs; the CLI before an
/// upgrade). Returns what was restored; the first failure is returned after the others were tried, so one damaged file does not hide
/// the rest.
pub fn recover_all(lib: &Library, sink: &dyn Progress) -> Result<Vec<Recovery>> {
    recover_all_in(TIERS, lib, sink)
}

/// [`recover_all`] with the tier table given (tests use a fixture tier; the shipped table is [`TIERS`]).
pub(crate) fn recover_all_in(tiers: &'static [Pinned], lib: &Library, sink: &dyn Progress) -> Result<Vec<Recovery>> {
    let mut done = Vec::new();
    let mut first: Option<Error> = None;
    let mut seen: Vec<PathBuf> = Vec::new();
    for (path, _) in journal_like(lib) {
        if seen.contains(&path) {
            continue;
        }
        seen.push(path.clone());
        match recover_with(tiers, lib, &path, sink) {
            Ok(Some(r)) => done.push(r),
            Ok(None) => {}
            Err(e) => {
                if first.is_none() {
                    first = Some(e);
                }
            }
        }
    }
    match first {
        Some(e) => Err(e),
        None => Ok(done),
    }
}

/// `model.gguf.mtp-journal` (or `.tmp` / `.done`) -> `model.gguf`.
fn model_of_journal(journal: &Path) -> PathBuf {
    let name = journal.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let stem = name
        .strip_suffix(".mtp-journal.tmp")
        .or_else(|| name.strip_suffix(".mtp-journal.done"))
        .or_else(|| name.strip_suffix(".mtp-journal"))
        .unwrap_or(&name)
        .to_string();
    journal.with_file_name(stem)
}

/// Writes the journal of an in-place upgrade and checks the source in the same pass: the model is read once (hashing it) and the
/// original bytes of every patched range go into `<file>.mtp-journal.tmp`, which is fsynced and only then renamed to the journal's
/// final name. Every byte written (the header, each range's header, each payload) is reported to the ledger, and a budget or ledger
/// error is returned, not swallowed; the caller deletes the `.tmp` and gives back what it charged.
fn write_journal(
    file: &File,
    path: &Path,
    journal: &Path,
    header: &PatchHeader,
    records: &[Record],
    sink: &dyn Progress,
    tally: Option<&Tally>,
) -> Result<()> {
    let tmp = journal_tmp_path(path);
    let out = File::create(&tmp).at(&tmp)?;
    let mut w = BufWriter::with_capacity(bpd::BUF, &out);
    let task = "apply MTP patch".to_string();
    let total = header.file_size;
    let mut buf = vec![0u8; bpd::BUF];
    let mut h = Sha256::new();
    let mut pos = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    let write = |w: &mut BufWriter<&File>, tally: Option<&Tally>, bytes: &[u8]| -> Result<()> {
        w.write_all(bytes).at(&tmp)?;
        if let Some(t) = tally {
            // both calls are made even when the first reports an overrun: the bytes are written and must be recorded, so the
            // cleanup (delete, then give back) can take exactly them out again
            let over = t.wrote(bytes.len() as u64).err();
            let record = t.charge_path(&tmp, bytes.len() as u64).err();
            if let Some(e) = over.or(record) {
                return Err(e.into());
            }
        }
        Ok(())
    };
    let mut head = Vec::with_capacity(JOURNAL_HEADER as usize);
    head.extend_from_slice(JOURNAL_MAGIC);
    head.extend_from_slice(&JOURNAL_VERSION.to_le_bytes());
    head.extend_from_slice(&header.src_sha256);
    head.extend_from_slice(&header.dst_sha256);
    head.extend_from_slice(&header.file_size.to_le_bytes());
    head.extend_from_slice(&(records.len() as u64).to_le_bytes());
    write(&mut w, tally, &head)?;
    let mut rd = BufReader::with_capacity(bpd::BUF, file.try_clone().at(path)?);
    let mut emit = |done: u64, last: &mut Instant, sink: &dyn Progress, what: &str| {
        if last.elapsed() >= std::time::Duration::from_millis(250) {
            *last = Instant::now();
            sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(what.to_string()) });
        }
    };
    for r in records {
        // the unchanged bytes before this range: hashed, not kept
        let gap = r.offset - pos;
        copy_hash(&mut rd, &mut h, gap, &mut buf, path, &mut emit, &mut last, sink)?;
        // the range the patch replaces: its header and its original bytes go to the journal, and into the source hash
        pos = r.offset;
        let mut rec = [0u8; bpd::RECORD_BYTES as usize];
        rec[..8].copy_from_slice(&r.offset.to_le_bytes());
        rec[8..].copy_from_slice(&r.length.to_le_bytes());
        write(&mut w, tally, &rec)?;
        let mut left = r.length;
        while left > 0 {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            rd.read_exact(&mut buf[..take]).at(path)?;
            h.update(&buf[..take]);
            write(&mut w, tally, &buf[..take])?;
            left -= take as u64;
            pos += take as u64;
            emit(pos, &mut last, sink, "Saving the bytes the patch replaces");
        }
        pos = r.offset + r.length;
    }
    copy_hash(&mut rd, &mut h, header.file_size - pos, &mut buf, path, &mut emit, &mut last, sink)?;
    w.flush().at(&tmp)?;
    drop(w);
    out.sync_all().at(&tmp)?;
    let sha = hex::encode(h.finalize());
    if sha != header.src_hex() {
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: header.src_hex(), actual: sha });
    }
    // Only a complete, synced journal may carry the final name: a crash before this leaves a `.tmp`, which is never replayed. The
    // ledger's record follows the bytes only once the file really has the new name; a rename that fails leaves it on the `.tmp`, so
    // the caller's delete-and-give-back takes exactly what was charged.
    std::fs::rename(&tmp, journal).at(journal)?;
    if let Some(t) = tally {
        let _ = t.rename_charged(&tmp, journal);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn copy_hash(
    rd: &mut BufReader<File>,
    h: &mut Sha256,
    mut left: u64,
    buf: &mut [u8],
    path: &Path,
    emit: &mut impl FnMut(u64, &mut Instant, &dyn Progress, &str),
    last: &mut Instant,
    sink: &dyn Progress,
) -> Result<()> {
    let mut done = 0u64;
    while left > 0 {
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let take = left.min(buf.len() as u64) as usize;
        rd.read_exact(&mut buf[..take]).at(path)?;
        h.update(&buf[..take]);
        left -= take as u64;
        done += take as u64;
        emit(done, last, sink, "Checking the model and saving the bytes the patch replaces");
    }
    Ok(())
}

/// The patch pass of the in-place route: reads the model in order (hashing the result), writes each range's payload at its offset,
/// and verifies the output hash. `file` is the exclusive handle the whole transaction holds, so nothing else can open the model
/// meanwhile. On any error the caller restores from the journal.
fn patch_bytes_in_place(file: &File, path: &Path, patch: &Path, tier: &Pinned, sink: &dyn Progress) -> Result<()> {
    let mut pf = File::open(patch).at(patch)?;
    let mut hb = [0u8; bpd::HEADER_BYTES as usize];
    pf.read_exact(&mut hb).at(patch)?;
    let header = bpd::header_from(&hb, patch)?;
    if header.file_size != tier.size {
        return Err(Error::Unsupported(format!("{} is a patch for a {} byte file, not the {} byte shard.", patch.display(), header.file_size, tier.size)));
    }
    if header.dst_hex() != tier.new_sha256.to_ascii_lowercase() || header.src_hex() != tier.old_sha256.to_ascii_lowercase() {
        return Err(Error::Unsupported(format!("{} does not rebuild the pinned new shard of {}.", patch.display(), tier.tier)));
    }
    let records = bpd::read_records(patch, &header)?;
    pf.seek(SeekFrom::Start(bpd::HEADER_BYTES)).at(patch)?;
    let task = "apply MTP patch".to_string();
    let total = tier.size;
    let mut m = file.try_clone().at(path)?;
    let mut dst = Sha256::new();
    let mut buf = vec![0u8; bpd::BUF];
    let mut pos = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    for r in records {
        // the unchanged bytes before this range are the result's bytes too
        m.seek(SeekFrom::Start(pos)).at(path)?;
        hash_file_range(&mut m, &mut dst, r.offset - pos, &mut buf, path)?;
        // the payload replaces the range; its record header (offset and length) comes first in the patch
        let mut rec = [0u8; bpd::RECORD_BYTES as usize];
        pf.read_exact(&mut rec).at(patch)?;
        m.seek(SeekFrom::Start(r.offset)).at(path)?;
        let mut left = r.length;
        while left > 0 {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            pf.read_exact(&mut buf[..take]).at(patch)?;
            dst.update(&buf[..take]);
            m.write_all(&buf[..take]).at(path)?;
            left -= take as u64;
            if last.elapsed() >= std::time::Duration::from_millis(250) {
                last = Instant::now();
                let done = r.offset + (r.length - left);
                sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(format!("Writing the new MTP weights into {}", path.display())) });
            }
        }
        pos = r.offset + r.length;
    }
    m.seek(SeekFrom::Start(pos)).at(path)?;
    hash_file_range(&mut m, &mut dst, tier.size - pos, &mut buf, path)?;
    file.sync_all().at(path)?;
    let sha = hex::encode(dst.finalize());
    if sha != header.dst_hex() {
        return Err(Error::HashMismatch { path: path.to_path_buf(), expected: header.dst_hex(), actual: sha });
    }
    sink.event(ProgressEvent { task, done_bytes: total, total_bytes: Some(total), message: Some(format!("{} has the new MTP weights and was verified", path.display())) });
    Ok(())
}

fn hash_file_range(rd: &mut impl Read, h: &mut Sha256, mut left: u64, buf: &mut [u8], path: &Path) -> Result<()> {
    while left > 0 {
        let take = left.min(buf.len() as u64) as usize;
        rd.read_exact(&mut buf[..take]).at(path)?;
        h.update(&buf[..take]);
        left -= take as u64;
    }
    Ok(())
}

/// The in-place route: the whole transaction holds the model's exclusive handle and its [`JobGuard`]. The journal is written to a
/// `.tmp`, fsynced and renamed; the patch writes the ranges while hashing; the result is verified. A failure (or a cancel after the
/// writing started) is rolled back from the journal with a sink that cannot be cancelled, and a rollback that cannot finish returns
/// [`Error::NeedsRecovery`] with the journal kept - never "the original was untouched" when it is not true.
fn patch_in_place(
    tiers: &'static [Pinned],
    path: &Path,
    patch: &Path,
    tier: &Pinned,
    budget: Option<&Budget>,
    sink: &dyn Progress,
    lock: &FileLock,
) -> Result<()> {
    let journal = journal_path(path);
    let file = hold_model(path)?;
    // The handle the patch is written through must be the file the lock protects: a path replaced between locking and opening is
    // refused, never patched in place.
    if file_identity(&file) != Some(lock.identity()) {
        return Err(Error::Unsupported(format!(
            "{} is not the file Plinth locked: the path was replaced while the upgrade was starting. Nothing was written.",
            path.display()
        )));
    }
    // The link count of the handle the patch will be written through: a hard link added after the plan (or a file that was replaced
    // by a shared one once the plan said it was unshared) would make this write change the store and every other link, so it is
    // refused before the journal is written.
    if let Some(why) = shared_refusal(path, hard_links_of(&file)) {
        return Err(Error::Unsupported(format!("{why} The upgrade was stopped before one byte was written; use the safe route.")));
    }
    let mut hf = File::open(patch).at(patch)?;
    let mut hb = [0u8; bpd::HEADER_BYTES as usize];
    hf.read_exact(&mut hb).at(patch)?;
    let header = bpd::header_from(&hb, patch)?;
    let records = bpd::read_records(patch, &header)?;
    // A `.tmp` from an earlier crash was never published: the model is untouched, so it goes (and its charge with it).
    delete_and_give_back(budget, &journal_tmp_path(path), "an unfinished MTP journal was deleted");
    // The journal is new bytes on the disk while it exists: charged like any other write, and given back when it is deleted.
    // The journal's size is exact before a byte is written: the header, every range's 16 bytes, and the bytes it saves.
    let tally = match budget {
        Some(b) => Some(b.begin("mtp journal", journal_bytes(&records))?),
        None => None,
    };
    if let Err(e) = write_journal(&file, path, &journal, &header, &records, sink, tally.as_ref()) {
        if let Some(t) = &tally {
            let _ = t.finish();
        }
        delete_and_give_back(budget, &journal_tmp_path(path), "an unfinished MTP journal was deleted");
        return Err(e);
    }
    // Second look right before the first byte goes into the model: a hard link can be added while the file is open, and the write
    // must not change other names even then. The journal is not needed for a file that is not written, so it goes.
    if let Some(why) = shared_refusal(path, hard_links_of(&file)) {
        if let Some(t) = &tally {
            let _ = t.finish();
        }
        delete_and_give_back(budget, &journal, "the MTP journal of a refused in-place upgrade was deleted");
        return Err(Error::Unsupported(format!("{why} The upgrade was stopped before one byte was written; use the safe route.")));
    }
    let result = patch_bytes_in_place(&file, path, patch, tier, sink);
    if let Some(t) = &tally {
        let _ = t.finish();
    }
    let err = match result {
        Ok(()) => {
            // Done: the journal is dead. If it cannot be deleted (another program opened it), it is renamed out of the start guard's
            // way and the next recovery deletes it; its charge stays with the file until then.
            if !delete_and_give_back(budget, &journal, "the MTP journal was deleted after the upgrade") {
                retire_journal(budget, &journal, path);
            }
            return Ok(());
        }
        Err(e) => e,
    };
    // Roll the original bytes back before reporting. This must not stop at once because the user pressed cancel: the sink is
    // non-cancellable, so a cancelled upgrade still ends with a whole file.
    match rollback(&file, path, &journal, tiers, budget) {
        Ok(()) => Err(err),
        Err(rb) => Err(Error::NeedsRecovery {
            path: path.to_path_buf(),
            journal,
            reason: format!("the upgrade failed ({err}) and restoring the original bytes failed too ({rb})."),
        }),
    }
}

/// Restores the original bytes from a validated journal into `file` and verifies the result. Used by the rollback and by
/// [`recover_locked`]; both call it with a non-cancellable sink when it matters.
fn rollback(file: &File, path: &Path, journal: &Path, tiers: &'static [Pinned], budget: Option<&Budget>) -> Result<()> {
    // The same protected handle the upgrade wrote with: parse, dry-run hash and replay read the bytes that were verified.
    let jh = hold_journal(journal)?;
    let j = read_journal(tiers, journal, &jh, path)?;
    verify_restored(file, journal, &jh, &j, &NoProgress)?;
    restore_from_journal(file, journal, &jh, &j, &NoProgress)?;
    let sha = hash_handle(file, path, &NoProgress)?;
    if !sha.eq_ignore_ascii_case(&j.src_sha256) {
        return Err(Error::Unsupported(format!("after restoring, the file hashes to {sha} instead of the old shard {}", j.src_sha256)));
    }
    drop(jh);
    if !delete_and_give_back(budget, journal, "the MTP journal was replayed and deleted") {
        retire_journal(budget, journal, path);
    }
    Ok(())
}

/// Where the payload of each range sits in the journal, from its header; validates the whole file before anything is written.
fn read_journal(tiers: &'static [Pinned], journal: &Path, jh: &File, path: &Path) -> Result<Journal> {
    let len = jh.metadata().at(journal)?.len();
    if len < JOURNAL_HEADER {
        return Err(Error::Unsupported(format!("{} is shorter than an MTP journal header; it is left alone and nothing is replayed.", journal.display())));
    }
    let mut f = jh.try_clone().at(journal)?;
    f.seek(SeekFrom::Start(0)).at(journal)?;
    let mut hb = [0u8; JOURNAL_HEADER as usize];
    f.read_exact(&mut hb).at(journal)?;
    if &hb[..8] != JOURNAL_MAGIC {
        return Err(Error::Unsupported(format!("{} is not an MTP journal; it is left alone and nothing is replayed.", journal.display())));
    }
    let version = u32::from_le_bytes(hb[8..12].try_into().expect("4 bytes"));
    if version != JOURNAL_VERSION {
        return Err(Error::Unsupported(format!(
            "{} is an MTP journal of version {version} and this Plinth writes version {JOURNAL_VERSION}; it is left alone and nothing is replayed.",
            journal.display()
        )));
    }
    let src = hex::encode(&hb[12..44]);
    let dst = hex::encode(&hb[44..76]);
    let file_size = u64::from_le_bytes(hb[76..84].try_into().expect("8 bytes"));
    let count = u64::from_le_bytes(hb[84..92].try_into().expect("8 bytes"));
    if !tiers.iter().any(|p| p.old_sha256.eq_ignore_ascii_case(&src) && p.new_sha256.eq_ignore_ascii_case(&dst)) {
        return Err(Error::Unsupported(format!(
            "{} is a journal for an MTP patch from {src} to {dst}, which is not one of the pinned tiers Plinth knows; it is an unknown journal, left alone, and nothing is replayed.",
            journal.display()
        )));
    }
    let have = std::fs::metadata(path).at(path)?.len();
    if have != file_size {
        return Err(Error::Unsupported(format!(
            "{} is {have} bytes but the journal of {} is for a {file_size} byte file; the journal is left alone and nothing is replayed.",
            path.display(),
            journal.display()
        )));
    }
    if count > len / (bpd::RECORD_BYTES + 1) {
        return Err(Error::Unsupported(format!("{} names {count} ranges, more than the file can hold; it is left alone.", journal.display())));
    }
    let mut ranges = Vec::with_capacity(count as usize);
    let mut at = JOURNAL_HEADER;
    let mut prev_end = 0u64;
    for _ in 0..count {
        if at + bpd::RECORD_BYTES > len {
            return Err(Error::Unsupported(format!("{} is truncated: a range header is missing; it is left alone and nothing is replayed.", journal.display())));
        }
        let mut rec = [0u8; bpd::RECORD_BYTES as usize];
        f.read_exact(&mut rec).at(journal)?;
        at += bpd::RECORD_BYTES;
        let offset = u64::from_le_bytes(rec[..8].try_into().expect("8 bytes"));
        let length = u64::from_le_bytes(rec[8..].try_into().expect("8 bytes"));
        if length == 0 || offset < prev_end || offset.saturating_add(length) > file_size {
            return Err(Error::Unsupported(format!(
                "{} is not a valid journal: its ranges are not ascending, non-overlapping and inside the file. It is left alone and nothing is replayed.",
                journal.display()
            )));
        }
        if at + length > len {
            return Err(Error::Unsupported(format!(
                "{} is truncated: a range's {length} bytes are not all there; it is left alone and nothing is replayed.",
                journal.display()
            )));
        }
        at += length;
        f.seek(SeekFrom::Start(at)).at(journal)?;
        prev_end = offset + length;
        ranges.push(JournalRange { offset, length, at: at - length });
    }
    if at != len {
        return Err(Error::Unsupported(format!(
            "{} has {} bytes after its last range; it is not a complete journal, so it is left alone and nothing is replayed.",
            journal.display(),
            len - at
        )));
    }
    Ok(Journal { src_sha256: src, file_size, ranges })
}

/// Hashes the model as it would be after a replay, without writing: the ranges are taken from the journal, every other byte from the
/// file. A file that does not come out as the journal's source (another file of the same size, a model that changed) is refused
/// before any byte is written.
fn verify_restored(file: &File, journal: &Path, jh: &File, j: &Journal, sink: &dyn Progress) -> Result<()> {
    let task = "restore MTP journal".to_string();
    let total = j.file_size;
    let mut m = file.try_clone().at(journal)?;
    let mut jr = jh.try_clone().at(journal)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; bpd::BUF];
    let mut pos = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    for r in &j.ranges {
        m.seek(SeekFrom::Start(pos)).at(journal)?;
        hash_file_range(&mut m, &mut h, r.offset - pos, &mut buf, journal)?;
        jr.seek(SeekFrom::Start(r.at)).at(journal)?;
        hash_file_range(&mut jr, &mut h, r.length, &mut buf, journal)?;
        pos = r.offset + r.length;
        if last.elapsed() >= std::time::Duration::from_millis(250) {
            last = Instant::now();
            sink.event(ProgressEvent {
                task: task.clone(),
                done_bytes: pos.min(total),
                total_bytes: Some(total),
                message: Some("Checking that the journal belongs to this file".into()),
            });
        }
    }
    m.seek(SeekFrom::Start(pos)).at(journal)?;
    hash_file_range(&mut m, &mut h, j.file_size - pos, &mut buf, journal)?;
    let sha = hex::encode(h.finalize());
    if !sha.eq_ignore_ascii_case(&j.src_sha256) {
        return Err(Error::Unsupported(format!(
            "The journal at {} does not restore this file to the old shard (the result would hash to {sha}, not {}): the file is left untouched and the journal is kept. It belongs to another file, or the model changed.",
            journal.display(),
            j.src_sha256
        )));
    }
    if sink.cancelled() {
        return Err(Error::Cancelled);
    }
    Ok(())
}

/// Writes the original bytes of every range of `journal` back into `file` (the caller verified the result first and hashes it again).
fn restore_from_journal(file: &File, journal: &Path, jh: &File, j: &Journal, sink: &dyn Progress) -> Result<()> {
    let task = "restore MTP journal".to_string();
    let total = j.ranges.iter().map(|r| r.length).sum::<u64>();
    let mut jr = BufReader::with_capacity(bpd::BUF, jh.try_clone().at(journal)?);
    let mut m = file.try_clone().at(journal)?;
    let mut buf = vec![0u8; bpd::BUF];
    let mut done = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    for r in &j.ranges {
        jr.seek(SeekFrom::Start(r.at)).at(journal)?;
        m.seek(SeekFrom::Start(r.offset)).at(journal)?;
        let mut left = r.length;
        while left > 0 {
            if sink.cancelled() {
                return Err(Error::Cancelled);
            }
            let take = left.min(buf.len() as u64) as usize;
            jr.read_exact(&mut buf[..take]).at(journal)?;
            m.write_all(&buf[..take]).at(journal)?;
            left -= take as u64;
            done += take as u64;
            if last.elapsed() >= std::time::Duration::from_millis(250) {
                last = Instant::now();
                sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(format!("Restoring the original bytes of the model in {}", journal.display())) });
            }
        }
    }
    file.sync_all().at(journal)?;
    Ok(())
}

/// The SHA-256 of an open file, streamed from its start with progress (the in-place route's verification and recovery).
fn hash_handle(file: &File, label: &Path, sink: &dyn Progress) -> Result<String> {
    let mut m = file.try_clone().at(label)?;
    m.seek(SeekFrom::Start(0)).at(label)?;
    let total = m.metadata().map(|md| md.len()).unwrap_or(0);
    let task = "hash mtp shard".to_string();
    let what = format!("Computing the SHA-256 of the model ({}) to know exactly which file this is", gb(total));
    sink.event(ProgressEvent { task: task.clone(), done_bytes: 0, total_bytes: Some(total), message: Some(what.clone()) });
    let mut h = Sha256::new();
    let mut buf = vec![0u8; bpd::BUF];
    let mut done = 0u64;
    let mut last = Instant::now() - std::time::Duration::from_secs(1);
    loop {
        if sink.cancelled() {
            return Err(Error::Cancelled);
        }
        let n = m.read(&mut buf).at(label)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        done += n as u64;
        if last.elapsed() >= std::time::Duration::from_millis(250) {
            last = Instant::now();
            sink.event(ProgressEvent { task: task.clone(), done_bytes: done, total_bytes: Some(total), message: Some(what.clone()) });
        }
    }
    Ok(hex::encode(h.finalize()))
}

/// The SHA-256 of a file, streamed with progress (the in-place route's verification and recovery).
pub fn hash_file(path: &Path, sink: &dyn Progress) -> Result<String> {
    let file = File::open(path).at(path)?;
    hash_handle(&file, path, sink)
}

/// A sink that never cancels: a rollback must finish even when the user cancelled the upgrade that started it.
struct NoProgress;

impl Progress for NoProgress {
    fn event(&self, _: ProgressEvent) {}
    fn cancelled(&self) -> bool {
        false
    }
}

/// Test-only pause points: a test can stop a lock acquisition between taking the lock and checking that the path still names the
/// locked file, and replace the directory entry exactly in that window.
#[cfg(test)]
pub(crate) mod test_hooks {
    use std::sync::{Arc, Condvar, Mutex};

    /// One pause: the acquire announces that it holds the lock and waits until the test lets it look at the path again.
    #[derive(Default)]
    pub(crate) struct Pause {
        state: Mutex<(bool, bool)>,
        cv: Condvar,
    }

    impl Pause {
        /// Waits until the acquire is paused (holding the lock, before its check).
        pub(crate) fn wait_paused(&self) {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            while !s.0 {
                s = self.cv.wait(s).unwrap_or_else(|p| p.into_inner());
            }
        }

        /// Lets the acquire go on.
        pub(crate) fn resume(&self) {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            s.1 = true;
            self.cv.notify_all();
        }

        fn pass(&self) {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            s.0 = true;
            self.cv.notify_all();
            while !s.1 {
                s = self.cv.wait(s).unwrap_or_else(|p| p.into_inner());
            }
        }
    }

    /// Makes the next lock acquisition of `path` pause after it took the lock (the protocol's own hook, in the runtime, where the
    /// lock lives).
    pub(crate) fn pause_next_acquire(path: &std::path::Path, pause: Arc<Pause>) {
        plinth_runtime::filelock::test_hooks::pause_after_lock(path, Arc::new(move || pause.pass()));
    }
}

#[cfg(test)]
mod tests;
