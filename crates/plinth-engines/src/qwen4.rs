//! What the Strata, PolyStrata and Basalt adapters were verified with.
//!
//! These three engines were proven only on one model family: Qwen4-35B-A3B from SC117 (the
//! "abliterated" release), on one PC (RTX 5070 Ti with 16 GB video memory, 32 GB RAM). This module
//! pins the exact files (name, size, SHA-256 as published on the Hugging Face repositories, copied
//! from the prototype's `manifest.json`) and turns "this is some other model" into a plain-language
//! answer instead of a crash inside the engine.

use std::path::{Path, PathBuf};

use plinth_core::fingerprint::SourceInput;
use plinth_core::msg::HasCode;

use crate::hardware::HardwareFacts;
use crate::hwclass::{self, AmdFamily, HwClass, IntelKind, Needed, NvidiaGen};
use crate::library::Library;
use crate::model_digest;
use crate::types::{Backend, InputIdentity, ModelFiles, PrepPlan, Support, SupportLevel};

#[cfg(test)]
std::thread_local! {
    pub(crate) static NATIVE_REQUIREMENT_CALLS: std::cell::Cell<usize> = std::cell::Cell::new(0);
}

pub const MODEL: &str = "Qwen4-35B-A3B";

/// The GGUF architecture the three Qwen4 engines' kernels were built for. Another architecture is a warning for them (they
/// may still try), and the recommendation order leaves them out of the choices for it (see [`crate::recommend`]).
pub const ARCH: &str = "qwen4exp";

/// A published file: its path in the repository, size and SHA-256.
#[derive(Debug, Clone, Copy)]
pub struct Pinned {
    pub name: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

impl Pinned {
    pub fn file_name(&self) -> &'static str {
        self.name.rsplit('/').next().unwrap_or(self.name)
    }
}

/// SC117/Qwen4-35B-A3B-abliterated-UD-GGUF, revision e37cb4dda0a1, tier UD-Q4_K_XL: the file set the three engines were measured with.
/// Both shards are the MTP tier table's ([`crate::mtp::UD_Q4_K_XL`], which also holds the digest of shard 1 before the 2026-12-07
/// re-upload): [`accepted_hashes`] accepts both, and the two tables cannot disagree, because shard 2 is read from that entry
/// ([`UD_Q4_K_XL_SHARD2`]) instead of being written down a second time. The rest of the pinned tiers are not described here at all: their
/// identity is their parts' content in [`crate::mtp::TIERS`], read by [`sc117_tier`] and [`is_sc117_set`].
pub const GGUF_SHARDS: [Pinned; 2] = [
    Pinned {
        name: crate::mtp::UD_Q4_K_XL.file,
        size: crate::mtp::UD_Q4_K_XL.size,
        sha256: crate::mtp::UD_Q4_K_XL.new_sha256,
    },
    Pinned { name: UD_Q4_K_XL_SHARD2.file, size: UD_Q4_K_XL_SHARD2.size, sha256: UD_Q4_K_XL_SHARD2.sha256 },
];

/// Shard 2 of the measured set, taken from the tier table ([`crate::mtp::part2_of`]): the file's path, size and SHA-256 are written once,
/// in [`crate::mtp::UD_Q4_K_XL`], and a tier that stopped naming a shard 2 would fail to build instead of pinning a stale number.
const UD_Q4_K_XL_SHARD2: crate::mtp::Part = crate::mtp::part2_of(crate::mtp::UD_Q4_K_XL);

/// The SHA-256 values accepted as shard `i` of the verified set. Shard 1 has two: the file before and after the official MTP
/// re-upload of 2026-12-07 (only `mtp.*` and `blk.40.*` changed, see [`crate::mtp`]). Both are the verified SC117 file, whose
/// trunk (L0-L39) is byte-identical, so a fresh download and a shard Plinth itself upgraded with `mtp-upgrade` are the same
/// model. The values are the tier table's, so the two tables cannot drift.
pub fn accepted_hashes(i: usize) -> &'static [&'static str] {
    const SHARD_2: [&str; 1] = [GGUF_SHARDS[1].sha256];
    match i {
        0 => &[crate::mtp::UD_Q4_K_XL.new_sha256, crate::mtp::UD_Q4_K_XL.old_sha256],
        1 => &SHARD_2,
        _ => &[],
    }
}

/// The accepted hash of shard `i` that `sha` names, as the `'static` value of the table (`None` for another file).
pub fn accepted_hash(i: usize, sha: &str) -> Option<&'static str> {
    accepted_hashes(i).iter().copied().find(|a| a.eq_ignore_ascii_case(sha))
}

/// SC117/Qwen4-35B-A3B-abliterated-Strata, revision 351f55eaa072: Compact pack, PLE Q4 table and
/// the four tokenizer files the Strata control server converts.
pub const NATIVE_PACK: Pinned = Pinned {
    name: plinth_core::native::PACK,
    size: 11_489_329_152,
    sha256: "38360e9a979b538e88f13b9225b635a2db817d5f8a2db7a6fbdb3d6922cb4e3b",
};
pub const NATIVE_PLE: Pinned = Pinned {
    name: plinth_core::native::PLE_FILES[0],
    size: 11_520_226_288,
    sha256: "2d98fe1c307fa80497dfc5e10ac47afddee0154a210f420431fe51831cda2c60",
};
/// The Q8_0 per-layer embedding table of the Balanced pack. It has no pinned digest here (nothing downloads it by
/// name yet), but the Hub layout must still know it is a companion table and not a model.
pub const NATIVE_PLE_Q8_0_FILE: &str = plinth_core::native::PLE_FILES[1];

/// The PLE table names a Strata native-pack tree may carry, lower-case: a Hub path is matched case-insensitively.
/// This is the one place that names them; [`plinth_hub::repo::layout`] is given this list by its caller instead of
/// writing the names down in the hub ([`NATIVE_PLE`] is the pinned Q4 table, [`NATIVE_PLE_Q8_0_FILE`] the Q8_0 one).
pub fn native_ple_files() -> Vec<String> {
    [NATIVE_PLE.file_name(), NATIVE_PLE_Q8_0_FILE].iter().map(|n| n.to_ascii_lowercase()).collect()
}
pub const NATIVE_TOKENIZER: [Pinned; 4] = [
    Pinned {
        name: "tokenizer/chat_template.jinja",
        size: 11_897,
        sha256: "33d8fe1cbc49b3320af4afe54b00b9cb14dbf26745e2284fa601bbf46eb958e0",
    },
    Pinned {
        name: "tokenizer/generation_config.json",
        size: 201,
        sha256: "fd7aeda4b1c5c23c80381ab32a06bde66a1da9a0266a3ae75eff7395c83a09fc",
    },
    Pinned {
        name: "tokenizer/tokenizer.json",
        size: 13_305_274,
        sha256: "acfb8b5f1aefe5b6705cb33f4bd82e0525efcd6c26658f26a15397696983262e",
    },
    Pinned {
        name: "tokenizer/tokenizer_config.json",
        size: 8_645,
        sha256: "316eca8075beddb07a7b31357de252d0a208b9e550d44ec723459e46c8dafda9",
    },
];

/// The picture file of a native pack: `Qwen4-35B-A3B-Vision.strata`, a **companion** of the pack — it comes from the same
/// repository, it is read by the engine itself (an engine that says `vision=1`, `--vision <file>`; verified on 0.1.77, see
/// [`crate::strata::caps_shim::native_vision`]), and the pack runs without it. It is not one of [`NATIVE_TOKENIZER`]: nothing hashes
/// it into the pack's identity and nothing converts it, so a model with pictures off is the same model.
///
/// Size and SHA-256 are the file's own: Strata's table for it (`strata_control/qwen4_family.py`, `FILES["Qwen4-35B-A3B-Vision.strata"]`,
/// control 0.1.77: 893,190,144 B) and the Hugging Face file at [`NATIVE_VISION_REVISION`].
pub const NATIVE_VISION: Pinned = Pinned {
    name: plinth_core::native::VISION_PACK,
    size: 893_190_144,
    sha256: "950cf1924f70cc7022d77a8608e2530441c877c4668095571392ded39f2005b0",
};

/// The repository the pack's companion files come from ([`NATIVE_PACK`]), and its revision: the plan names them when a companion is
/// missing, so a person knows where the file comes from (Plinth downloads nothing beside the model).
pub const NATIVE_VISION_REPO: &str = "SC117/Qwen4-35B-A3B-abliterated-Strata";
pub const NATIVE_VISION_REVISION: &str = "351f55eaa07218d7d43b9d68cfcc56e3bd1b7af8";

/// The picture file of a native pack, when it is there: beside the pack (`<pack folder>/Qwen4-35B-A3B-Vision.strata`, where Strata's
/// own setup puts it — `strata_control/pictures.py::_fetch_strata_vision` tries "the model's own folder" first), or among the files
/// the model was given as companions. `None` is a complete pack without pictures, never a refusal: the engine reads no pictures
/// without the file, and Plinth does not invent a download for a companion (it is not in a repository Plinth owns a pin for).
pub fn native_vision(model: &ModelFiles) -> Option<std::path::PathBuf> {
    let name = NATIVE_VISION.file_name();
    if let Some(p) = model.companions.iter().find(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some(name)) {
        return Some(p.clone());
    }
    let dir = model.first().parent()?;
    let beside = dir.join(name);
    beside.is_file().then_some(beside)
}

/// What the headers of the pinned GGUF files say (read from the files of SC117): 41 blocks (40 layers and one next-token layer) and a
/// full-attention interval of 4. A stamp names these files by hash, so the answer to "can this Basalt build run them" can be given
/// without a path; the plan reads the real header of the file it is given as well.
pub const PINNED_BLOCK_COUNT: u64 = 41;
pub const PINNED_ATTENTION_INTERVAL: u64 = 4;
/// `qwen4exp.nextn_predict_layers` of the pinned files: the last block (blk.40) is the next-token (MTP) block, not part of the trunk.
pub const PINNED_NEXTN_LAYERS: u64 = 1;
/// The routed-expert tensor types of the pinned files, read from their headers: (first layer, last layer, gate, up, down) as ggml
/// type ids (12 Q4_K, 13 Q5_K, 14 Q6_K). Layer 40 is the next-token block.
pub const PINNED_EXPERT_TYPES: [(u64, u64, u32, u32, u32); 4] = [(0, 15, 12, 12, 13), (16, 23, 12, 12, 14), (24, 39, 13, 13, 14), (40, 40, 13, 13, 13)];

/// [`PINNED_EXPERT_TYPES`] per layer: (layer, gate, up, down).
pub fn pinned_expert_types() -> Vec<(u64, u32, u32, u32)> {
    PINNED_EXPERT_TYPES.iter().flat_map(|&(a, b, g, u, d)| (a..=b).map(move |l| (l, g, u, d))).collect()
}

/// One sentence every probe starts its reasons with.
pub fn scope_sentence(engine: &str, what: &str) -> String {
    format!(
        "{engine} has only been verified with one model: {MODEL} from SC117 ({what}), on an NVIDIA \
         RTX 5070 Ti with 16 GB video memory and 32 GB RAM. Any other model is tried as well; Plinth \
         warns first and the engine decides."
    )
}

/// Source entries for a stamp: the two UD-Q4_K_XL shards, by their pinned hashes. Shard 1 is the current digest; a caller that
/// must accept either variant of it (a pack made before or after the 2026-12-07 MTP re-upload) uses [`gguf_source_variants`].
pub fn gguf_sources() -> Vec<SourceInput> {
    GGUF_SHARDS
        .iter()
        .enumerate()
        .map(|(i, p)| SourceInput::new(format!("weights:shard-{}", i + 1), p.sha256))
        .collect()
}

/// One shard identity list per accepted variant of the verified file set: only shard 1 differs, by its digest. Same model, same
/// sizes, so a pack stamped under either is a pack of the verified files and both are looked for.
pub fn gguf_source_variants() -> Vec<Vec<SourceInput>> {
    accepted_hashes(0)
        .iter()
        .map(|sha| vec![SourceInput::new("weights:shard-1", *sha), SourceInput::new("weights:shard-2", GGUF_SHARDS[1].sha256)])
        .collect()
}

/// Do these files have the sizes of the verified GGUF file set (two parts, their published sizes)? Header-level and cheap, and
/// it says nothing about the content: another model can have the same sizes. Whether the files are the verified ones is
/// [`set_state`], which compares the digest of their content with the published hashes.
pub fn is_pinned_set(model: &ModelFiles) -> bool {
    model.shards.len() == GGUF_SHARDS.len()
        && model.shards.iter().zip(GGUF_SHARDS.iter()).all(|(p, pin)| std::fs::metadata(p).is_ok_and(|m| m.len() == pin.size))
}

/// What is known about a file set against the verified one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetState {
    /// Sizes and the SHA-256 of every part equal the published ones.
    Verified,
    /// The sizes are the verified ones, but at least one part has no digest yet, so the content is not known. A plan may
    /// say so; nothing is reused or stamped until the digests exist (see [`resolve_content`]).
    SizesOnly,
    /// Not the verified set: other sizes, or the same sizes with another content.
    Other,
}

/// [`SetState`] of these files, from digests Plinth already has (nothing is read from the model files).
///
/// This answers "is this the file set the three engines were measured with" - the `UD-Q4_K_XL` set, whose exact conversion sizes and
/// reference figures `write_estimate` uses - and nothing broader. Whether a file set is SC117's abliterated release in **any** of the
/// pinned tiers is [`is_sc117_set`], which reads the MTP table.
pub fn set_state(lib: &Library, model: &ModelFiles) -> SetState {
    if !is_pinned_set(model) {
        return SetState::Other;
    }
    let mut unknown = false;
    for (i, p) in model.shards.iter().enumerate() {
        match model_digest::known(lib, p) {
            Some(sha) if accepted_hash(i, &sha).is_some() => {}
            Some(_) => return SetState::Other,
            None => unknown = true,
        }
    }
    if unknown {
        SetState::SizesOnly
    } else {
        SetState::Verified
    }
}

fn mib(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// The tier of Plinth's MTP table ([`crate::mtp::TIERS`]) whose shard 1 these bytes are, and which version of it: [`crate::mtp::State::Old`]
/// before the official 2026-12-07 MTP re-upload, [`crate::mtp::State::UpToDate`] after it. The content is the identity, so the digest is
/// compared with the pinned `old_sha256` / `new_sha256` of every tier ([`crate::mtp::by_digest`]) and the first part's size must be that
/// tier's (the same size before and after the update; a cheap prefilter, never the proof). Reads no file contents, and no name: a copy of
/// the same bytes under another name is the same file. `None` when the first part's content is not a pinned shard.
pub fn sc117_tier(lib: &Library, model: &ModelFiles) -> Option<(&'static crate::mtp::Pinned, crate::mtp::State)> {
    let first = model.shards.first()?;
    let size = std::fs::metadata(first).ok()?.len();
    let digest = model_digest::known(lib, first)?;
    let (tier, state) = crate::mtp::by_digest(&digest)?;
    (tier.size == size).then_some((tier, state))
}

/// How many parts the split a tier's shard 1 belongs to has (`…-00001-of-00002.gguf` -> 2).
fn parts_of(tier: &crate::mtp::Pinned) -> usize {
    tier.file
        .rsplit_once("-of-")
        .and_then(|(_, tail)| tail.split('.').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(1)
}

/// The published part `i` (0-based) of a tier's file set beyond shard 1: only shard 2 is pinned, and only for the tiers whose repository
/// publishes it ([`crate::mtp::Pinned::shard2`]); the MTP table itself pins shard 1 of every tier.
fn pinned_part(tier: &crate::mtp::Pinned, i: usize) -> Option<crate::mtp::Part> {
    if i == 1 {
        tier.shard2
    } else {
        None
    }
}

/// `true` when this file set is SC117's abliterated Qwen4-35B-A3B GGUF release, in **any** of the pinned tiers, proven by content: its
/// first part's SHA-256 is a tier's `old_sha256` or `new_sha256` ([`sc117_tier`], the one table the MTP patch flow reads too), the set has
/// as many parts as that tier's split, and every part the tier pins a digest for is the published file. Part 1 is the part the MTP
/// re-upload changed, so it is the part that names the tier; 9 of the 11 tiers also pin shard 2 ([`crate::mtp::Pinned::shard2`]), so for
/// them the whole file set is a content proof. The 2 GSQ tiers publish shard 1 only, so their second part is required to be the same
/// split and nothing more (see [`crate::mtp::TIERS`] for why: the repository holds no part 2, and its README's sentence about the Unsloth
/// 11.52 GB file is a sentence about another repository's file). Sizes alone, another content or another model are `false`. Reads no file
/// contents.
pub fn is_sc117_set(lib: &Library, model: &ModelFiles) -> bool {
    let Some((tier, _)) = sc117_tier(lib, model) else { return false };
    if model.shards.len() != parts_of(tier) {
        return false;
    }
    model.shards.iter().enumerate().skip(1).all(|(i, p)| match pinned_part(tier, i) {
        // no published part: the split's shape is all there is to check (the two GSQ tiers)
        None => true,
        Some(pin) => {
            std::fs::metadata(p).map(|m| m.len()).ok() == Some(pin.size) && model_digest::known(lib, p).is_some_and(|sha| sha.eq_ignore_ascii_case(pin.sha256))
        }
    })
}

/// A stable 64-hex preview identity for a model file whose content has not been hashed: its path, size and modification time.
/// A plan can be drawn with it without reading tens of GB, but it is never a reason to reuse a derived folder or to write a
/// stamp: its role starts with [`UNHASHED`], and no lookup finds anything for such an identity.
pub fn file_identity(p: &Path) -> String {
    let meta = std::fs::metadata(p).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis())
        .unwrap_or(0);
    plinth_core::hash::sha256_bytes(format!("{}|{size}|{mtime}", p.to_string_lossy().to_lowercase()).as_bytes())
}

/// Prefix of the role of a model file whose content digest is not known yet (a preview identity).
pub const UNHASHED: &str = "unhashed:";

/// Role, identity and whether it is a content digest, for each part: `weights:shard-N` with the accepted published hash the
/// content has (one of [`accepted_hashes`]; shard 1 has two) for the verified set, `content:shard-N` with the file's own SHA-256
/// for any other file whose digest is known, and `unhashed:shard-N` with the preview identity when it is not.
fn shard_identities(lib: &Library, model: &ModelFiles) -> Vec<(String, String, bool)> {
    let verified = set_state(lib, model) == SetState::Verified;
    model
        .shards
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let n = i + 1;
            match model_digest::known(lib, p) {
                Some(sha) if verified => (
                    format!("weights:shard-{n}"),
                    accepted_hash(i, &sha).unwrap_or(GGUF_SHARDS[i].sha256).to_string(),
                    true,
                ),
                Some(sha) => (format!("content:shard-{n}"), sha, true),
                None => (format!("{UNHASHED}shard-{n}"), file_identity(p), false),
            }
        })
        .collect()
}

/// The identity of a conversion's model inputs, by content. The verified set keeps its two published hashes (stamps and derived
/// folders written for it stay valid) once its content is shown to have them; any other file is named by its own SHA-256. A
/// file whose digest is not known yet gets a preview identity that no stamp can match.
pub fn conversion_sources(lib: &Library, model: &ModelFiles) -> Vec<SourceInput> {
    shard_identities(lib, model).into_iter().map(|(role, id, _)| SourceInput::new(role, id)).collect()
}

/// The files a conversion reads, under the roles of [`conversion_sources`], with the published hash when they are the verified
/// set. [`crate::convert::verify_sources`] compares the content of each with the identity its role carries.
pub fn conversion_files(lib: &Library, model: &ModelFiles) -> Vec<(String, std::path::PathBuf, Option<Pinned>)> {
    let verified = set_state(lib, model) == SetState::Verified;
    shard_identities(lib, model)
        .into_iter()
        .zip(model.shards.iter())
        .enumerate()
        .map(|(i, ((role, _, _), p))| {
            // the published file the content has: shard 1 may be either accepted digest, and the check compares with the one the
            // file is, so a file upgraded to the new MTP weights is not refused for the old digest
            let pin = verified.then(|| Pinned {
                sha256: model_digest::known(lib, p).and_then(|s| accepted_hash(i, &s)).unwrap_or(GGUF_SHARDS[i].sha256),
                ..GGUF_SHARDS[i]
            });
            (role, p.clone(), pin)
        })
        .collect()
}

/// The content id of each part for names that must tell models apart (the key of Basalt's side file): its SHA-256, or the
/// preview identity while it is not known.
pub fn content_ids(lib: &Library, model: &ModelFiles) -> Vec<String> {
    shard_identities(lib, model).into_iter().map(|(_, id, _)| id).collect()
}

/// Makes sure every part has a digest: parts Plinth already has one for cost nothing, the others are read once (see
/// [`model_digest::ensure`]), with progress events that say what is read and how big it is.
pub fn resolve_content(lib: &Library, model: &ModelFiles, sink: &dyn crate::adapter::Progress) -> crate::Result<()> {
    for (i, p) in model.shards.iter().enumerate() {
        model_digest::ensure(lib, &format!("weights:shard-{}", i + 1), p, sink)?;
    }
    Ok(())
}

/// Only a GGUF model selects a PLE table through [`gguf_ple_source_with`]; native `.strata`/`.basalt` packs have their own
/// companion rules and must not be parsed as GGUF here.
fn is_gguf_model(model: &ModelFiles) -> bool {
    model
        .shards
        .first()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .is_none_or(|e| !e.eq_ignore_ascii_case("strata") && !e.eq_ignore_ascii_case("basalt") && !e.eq_ignore_ascii_case("ninfer"))
}

/// Like [`resolve_content`], and for the Strata GGUF route also reads the PLE table that this launch actually selects (the
/// model's own part, or the person's chosen file outside the shards) once, with progress and cancellation. The selection is
/// validated first, so a missing, conflicting or malformed PLE table is refused before any large model file is read.
pub fn resolve_content_with_ple(lib: &Library, model: &ModelFiles, chosen: Option<&Path>, sink: &dyn crate::adapter::Progress) -> crate::Result<()> {
    let selected = if is_gguf_model(model) { gguf_ple_source_with(model, chosen)? } else { None };
    resolve_content(lib, model, sink)?;
    if let Some(selected) = selected {
        if !model.shards.iter().chain(model.companions.iter()).any(|p| same_file(p, &selected)) {
            model_digest::ensure(lib, "ple", &selected, sink)?;
        }
    }
    Ok(())
}

fn identity_from_parts(parts: &[(String, String, bool)]) -> InputIdentity {
    let hashed = parts.iter().all(|(_, _, h)| *h);
    let joined = parts.iter().map(|(role, id, _)| format!("{role}={id}")).collect::<Vec<_>>().join("\n");
    InputIdentity { id: plinth_core::hash::sha256_bytes(joined.as_bytes()), hashed }
}

/// The identity of the model's input files as they are now, from the digests Plinth already has (no file is read): `hashed` when
/// every part has one, else a preview of path, size and modification time per part.
pub fn input_identity(lib: &Library, model: &ModelFiles) -> InputIdentity {
    identity_from_parts(&shard_identities(lib, model))
}

/// The identity of a Basalt GGUF conversion plan: every model shard plus the resolved vision choice.
///
/// Automatic resolution is fixed to its actual outcome: no projector has the explicit `vision:off` role, and a
/// found projector has the `vision:projector` role with its file token and the SHA-256 of its bytes, so a
/// same-size/same-time replacement or a switch to a different file of equal bytes is another identity. Before
/// the projector is hashed it is a preview (`unhashed:...`), which cannot approve. A native `.basalt` pack does
/// not read a separate projector and keeps the model-only identity.
pub fn basalt_input_identity(lib: &Library, model: &ModelFiles, choice: Option<&crate::types::MmprojChoice>) -> InputIdentity {
    let mut parts = shard_identities(lib, model);
    append_vision_part(lib, &mut parts, model, choice, false);
    identity_from_parts(&parts)
}

/// The current identity of a Basalt GGUF plan when it is checked again before a side effect or a launch.
///
/// Unlike the plan-time preview this reads the selected projector's bytes in full (`sha256_file`), so an
/// in-place same-size/same-time edit outside the sampled witness windows cannot keep the old digest.
pub fn basalt_input_identity_now(lib: &Library, model: &ModelFiles, choice: Option<&crate::types::MmprojChoice>) -> InputIdentity {
    let mut parts = shard_identities(lib, model);
    append_vision_part(lib, &mut parts, model, choice, true);
    identity_from_parts(&parts)
}

fn append_vision_part(lib: &Library, parts: &mut Vec<(String, String, bool)>, model: &ModelFiles, choice: Option<&crate::types::MmprojChoice>, full_hash: bool) {
    let pairing = crate::vision::resolve(model.first(), choice);
    match choice {
        Some(crate::types::MmprojChoice::Off) => parts.push(("vision:off".into(), "off".into(), true)),
        Some(crate::types::MmprojChoice::File(path)) => {
            if pairing.file.as_deref() == Some(path.as_path()) {
                push_vision_file(lib, parts, "vision:projector", path, full_hash);
            } else {
                parts.push((format!("{UNHASHED}vision:projector"), format!("{}:{}", file_identity(path), file_token(path)), false));
            }
        }
        None => match pairing.file.as_deref() {
            Some(path) => push_vision_file(lib, parts, "vision:projector", path, full_hash),
            None => parts.push(("vision:off".into(), "off".into(), true)),
        },
    }
}

fn push_vision_file(lib: &Library, parts: &mut Vec<(String, String, bool)>, role: &str, path: &Path, full_hash: bool) {
    let token = file_token(path);
    let digest = if full_hash {
        plinth_core::hash::sha256_file(path).ok().map(|(sha, _)| sha.to_ascii_lowercase())
    } else {
        model_digest::known(lib, path).map(|sha| sha.to_ascii_lowercase())
    };
    match digest {
        Some(sha) => parts.push((role.into(), format!("{sha}:{token}"), true)),
        None => parts.push((format!("{UNHASHED}{role}"), format!("{}:{token}", file_identity(path)), false)),
    }
}

/// The identity of what a Strata GGUF launch reads, including the PLE table actually selected (the model's own part, or a
/// chosen file outside the shards). The chosen PLE is a content role of its own (`ple:selected`, never `weights:shard-*`):
/// a selected model shard is named by its canonical index and the digest already carried for that shard (hard-link aliases
/// of the same shard agree and the file is not hashed twice), and a chosen file outside the shards carries the file identity
/// as well as the SHA-256 (so a same-size, same-time replacement at the same path is not taken for the approved file). It is
/// a preview until [`resolve_content_with_ple`] has read it. A conflict or invalid selection is an error here too: no
/// approval is made for a selection that cannot be carried out. The selection is only part of this approval identity, never
/// of the conversion fingerprint (`conversion_sources`).
pub fn input_identity_with_ple(lib: &Library, model: &ModelFiles, chosen: Option<&Path>) -> crate::Result<InputIdentity> {
    let mut parts = shard_identities(lib, model);
    if is_gguf_model(model) {
        if let Some(selected) = gguf_ple_source_with(model, chosen)? {
            if let Some(index) = model.shards.iter().position(|p| same_file(p, &selected)) {
                let (_, digest, hashed) = parts[index].clone();
                parts.push(("ple:selected".into(), format!("shard-{}:{digest}", index + 1), hashed));
            } else {
                let token = file_token(&selected);
                match model_digest::known(lib, &selected) {
                    Some(sha) => parts.push(("ple:selected".into(), format!("{sha}:{token}"), true)),
                    None => parts.push((format!("{UNHASHED}ple"), format!("{}:{token}", file_identity(&selected)), false)),
                }
            }
        }
    }
    Ok(identity_from_parts(&parts))
}

fn plan_refusal(code: plinth_core::msg::Code, model: &ModelFiles, message: String) -> crate::Error {
    let mut params = serde_json::Map::new();
    params.insert("model".into(), model.name.clone().into());
    crate::Error::refused(code, message, params)
}

/// The check `prepare` makes before it reads, links or converts anything from the model files of a GGUF plan: the plan must
/// carry an identity made of content digests (a plan of unhashed files is a preview, see [`resolve_plan`]), and the files must
/// still have the identity the plan was approved with. A file replaced, restored or edited since is refused with a coded
/// error that tells the user to plan again.
pub fn check_approved_inputs(lib: &Library, plan: &PrepPlan) -> crate::Result<()> {
    check_identity(plan, || {
        if plan.engine == crate::types::EngineId::Strata && is_gguf_model(&plan.model) {
            input_identity_with_ple(lib, &plan.model, plan.options.ple_gguf.as_deref())
        } else if plan.engine == crate::types::EngineId::Basalt && plan.native_pack.is_none() && is_gguf_model(&plan.model) {
            Ok(basalt_input_identity_now(lib, &plan.model, plan.options.mmproj.as_ref()))
        } else {
            Ok(input_identity(lib, &plan.model))
        }
    })
}

/// [`check_approved_inputs`] with the identity of the files as they are now given by `now_of`: the same two refusals for a plan
/// without an identity of content (`PlanInputsUnresolved`) and for files that are not the ones approved (`PlanInputChanged`).
/// The Strata native route uses it with the identity of its pack, its PLE table and its tokenizer files.
pub fn check_identity(plan: &PrepPlan, now_of: impl FnOnce() -> crate::Result<InputIdentity>) -> crate::Result<()> {
    // the plan's own identity first: one that is not of content is refused before the files are looked at
    if !plan.input_identity.as_ref().is_some_and(InputIdentity::approvable) {
        return hold_to_approved(plan.input_identity.as_ref(), None, &plan.model);
    }
    let now = now_of()?;
    hold_to_approved(plan.input_identity.as_ref(), Some(&now), &plan.model)
}

/// The files of `plan` against the identity the user approved (`approved`, from the plan that was shown). Both must be
/// identities of content: an approval that is only a preview, or a plan whose files have not been read yet, is
/// `PlanInputsUnresolved`; digests that differ are `PlanInputChanged`, which tells the user to plan again. Call it on the plan
/// after [`EngineAdapter::resolve_inputs`](crate::adapter::EngineAdapter::resolve_inputs).
pub fn check_against_approved(approved: &InputIdentity, plan: &PrepPlan) -> crate::Result<()> {
    hold_to_approved(Some(approved), plan.input_identity.as_ref(), &plan.model)
}

/// The one comparison every check of the approval makes: `approved` is what the user was shown, `now` the identity of the files
/// as they are at this step. No approval of content, or no identity of the files at all, is `PlanInputsUnresolved` (nothing is
/// carried out on a guess). Files that are not the approved content are `PlanInputChanged`: that covers other digests and also
/// files whose digest Plinth no longer holds (a file that changed since it was read has no record, see `plinth-runtime`'s
/// `digests`), since neither is the file that was approved.
pub fn hold_to_approved(approved: Option<&InputIdentity>, now: Option<&InputIdentity>, model: &ModelFiles) -> crate::Result<()> {
    let (Some(approved), Some(now)) = (approved.filter(|a| a.approvable()), now) else {
        return Err(plan_refusal(
            plinth_core::msg::Code::PlanInputsUnresolved,
            model,
            format!("Plinth has not read {} to find out exactly which files it is, so this plan cannot be carried out yet. Nothing was converted. Plan again: the files are read once, and then the plan can be approved.", model.name),
        ));
    };
    if !approved.same_inputs(now) {
        return Err(plan_refusal(
            plinth_core::msg::Code::PlanInputChanged,
            model,
            format!("The files of {} are not the ones this plan was approved for: a file was replaced, restored or edited after the approval. Nothing was converted. Plan again to see what the files are now, and approve that.", model.name),
        ));
    }
    Ok(())
}

/// The identity of what a native Strata start actually reads, by content: the `.strata` pack (every pack part of the set), the PLE
/// table and the four tokenizer files. The pack and the PLE are large, so they are named by the digests Plinth holds for them
/// ([`model_digest::known`]): read once (before the plan is approved, see [`resolve_content`]) and then trusted only while the
/// file's size and modification time are the ones that were hashed, exactly like a GGUF model's parts. A part with no such record
/// makes the whole identity a preview, which cannot be approved. The tokenizer files are small and are read here.
///
/// What the derived folder is named by is a different question (tokenizer + converter + control-package versions, see
/// `StrataAdapter::tokenizer_inputs_for`); this identity only answers "which files did the user approve".
pub fn native_input_identity(lib: &Library, model: &ModelFiles) -> crate::Result<InputIdentity> {
    // A package without its companions has no identity of content to approve: the refusal names the missing file, where
    // it was looked for and the fix (issues #75, #94) — never a bare `os error 2` from hashing a file that is not there.
    native_requirement(model)?;
    let mut parts = Vec::new();
    let mut hashed = true;
    for (i, p) in model.shards.iter().enumerate() {
        let role = if is_strata_native(p) { format!("pack:shard-{}", i + 1) } else { format!("ple:shard-{}", i + 1) };
        match model_digest::known(lib, p) {
            Some(sha) => parts.push(format!("{role}={sha}")),
            None => {
                hashed = false;
                parts.push(format!("{UNHASHED}{role}={}", file_identity(p)));
            }
        }
    }
    let mut tokenizer = Vec::new();
    for p in &model.companions {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("tokenizer").to_string();
        let (sha, _) = plinth_core::hash::sha256_file(p).map_err(|e| crate::Error::Unsupported(format!("could not hash {}: {e}", p.display())))?;
        tokenizer.push(format!("tokenizer:{name}={sha}"));
    }
    tokenizer.sort();
    parts.extend(tokenizer);
    Ok(InputIdentity { id: plinth_core::hash::sha256_bytes(parts.join("\n").as_bytes()), hashed })
}

/// The identity of the model's files as they are now, whatever the engine and whether it is installed: a native pack by its pack,
/// its PLE and its tokenizer files ([`native_input_identity`]), a GGUF model by the digests Plinth holds for its parts
/// ([`input_identity`]). No file is read that Plinth has a digest for.
pub fn identity_now(lib: &Library, model: &ModelFiles) -> crate::Result<InputIdentity> {
    if is_strata_native(model.first()) {
        native_input_identity(lib, model)
    } else {
        Ok(input_identity(lib, model))
    }
}

/// [`identity_now`] for a Strata GGUF launch with its selected PLE table: native packs keep their pack/PLE/tokenizer identity,
/// any other model includes the chosen PLE file selected by [`gguf_ple_source_with`].
pub fn identity_now_with_ple(lib: &Library, model: &ModelFiles, chosen: Option<&Path>) -> crate::Result<InputIdentity> {
    if is_strata_native(model.first()) {
        native_input_identity(lib, model)
    } else if is_gguf_model(model) {
        input_identity_with_ple(lib, model, chosen)
    } else {
        Ok(input_identity(lib, model))
    }
}

/// Makes a preview plan executable: reads each part that has no digest once (with progress), plans again so that the derived
/// folder, the sizes and the steps are those of the files as they are now, and returns the plan with the identity of their
/// content. The approved write cap stays.
pub fn resolve_plan(lib: &Library, plan: PrepPlan, replan: impl Fn(&ModelFiles, &crate::types::LaunchOptions) -> crate::Result<PrepPlan>, sink: &dyn crate::adapter::Progress) -> crate::Result<PrepPlan> {
    if plan.engine == crate::types::EngineId::Strata && is_gguf_model(&plan.model) {
        resolve_content_with_ple(lib, &plan.model, plan.options.ple_gguf.as_deref(), sink)?;
    } else {
        resolve_content(lib, &plan.model, sink)?;
    }
    let mut fresh = replan(&plan.model, &plan.options)?;
    fresh.write_cap = plan.write_cap;
    Ok(fresh)
}

/// What a plan says about reading the model files once: one sentence per part that has no digest yet.
pub fn hashing_sentences(lib: &Library, model: &ModelFiles) -> Vec<String> {
    model_digest::unhashed(lib, model.shards.iter()).iter().map(|(p, size)| model_digest::hashing_sentence(p, *size)).collect()
}

/// A warning for files that have exactly the sizes of the verified set and another content. A digest proves content only: it
/// never turns a file into the verified one, and it never removes a warning.
pub fn content_warnings(lib: &Library, engine: &str, model: &ModelFiles) -> Vec<String> {
    if is_pinned_set(model) && set_state(lib, model) == SetState::Other {
        return vec![format!(
            "Only verified with {MODEL}: the UD-Q4_K_XL files from SC117. These files have the same sizes, but their SHA-256 is not \
             the published one, so they are another file and {engine} may not run them: Plinth starts it anyway and shows the \
             engine's own error if it cannot."
        )];
    }
    Vec::new()
}

pub fn is_strata_native(p: &Path) -> bool {
    p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("strata"))
}

/// What a GGUF route cannot do at all: `Err` names the file. These are the checks that stay a
/// refusal, because the engine cannot be given a command for this file.
pub fn require_gguf(engine: &str, model: &ModelFiles) -> Result<(), String> {
    let Some(first) = model.shards.first() else {
        return Err(format!("{engine} needs a GGUF model file, and this model has none."));
    };
    if is_strata_native(first) {
        return Err(format!(
            "{engine} reads GGUF files, and {} is a Strata native pack, not a GGUF file. Use the Strata engine for it.",
            first.display()
        ));
    }
    Ok(())
}

/// Warnings for a GGUF file set outside the one the engine was verified with. Never a refusal: the
/// user may start anyway and the engine decides.
pub fn gguf_warnings(engine: &str, model: &ModelFiles) -> Vec<String> {
    if model.shards.is_empty() {
        return Vec::new();
    }
    let arch = model.facts.architecture.as_deref().unwrap_or("unknown");
    if arch != ARCH {
        return vec![format!(
            "Only verified with {MODEL} (its file says {ARCH}; this file says \"{arch}\"). {engine} may not \
             run this model: Plinth starts it anyway and shows the engine's own error if it cannot."
        )];
    }
    if !is_pinned_set(model) {
        return vec![format!(
            "Only verified with {MODEL}: the UD-Q4_K_XL files from SC117 (2 parts, {} and {}). These files are a \
             different size or quantization, so {engine} may not run them: Plinth starts it anyway and shows the \
             engine's own error if it cannot.",
            mib(GGUF_SHARDS[0].size),
            mib(GGUF_SHARDS[1].size)
        )];
    }
    Vec::new()
}

/// The Qwen4 build this file set is, in the control server's own words, or `None` when its name does not say.
///
/// The control server derives the build from the run config's `model_name` (`strata_control/qwen4_family.build_of_model_name`),
/// and `serve/qwen4_kind.py` drops `--vision` for a name it cannot place unless the run config has a usable `"vision"` section (see
/// [`crate::strata::caps_shim::gguf_vision_needs_family_name`]). Plinth writes this value as `model_name` and its alias into
/// `aliases`.
///
/// The quant is part of the file's own name (`Qwen4-35B-A3B-abliterated-UD-Q4_K_XL-00001-of-00002.gguf`), and the control server
/// knows three of them, the Unsloth builds. A file whose name names none of them gets no guess: its pictures stay off, with the
/// reason in the plan.
pub fn gguf_family_model_name(model: &ModelFiles) -> Option<&'static str> {
    const BUILDS: [(&str, &str); 3] = [
        ("ud-q4_k_xl", "qwen4-35b-a3b-ud-q4_k_xl"),
        ("ud-iq4_xs", "qwen4-35b-a3b-ud-iq4_xs"),
        ("ud-iq3_xxs", "qwen4-35b-a3b-ud-iq3_xxs"),
    ];
    let name = model.shards.first()?.file_name()?.to_string_lossy().to_ascii_lowercase();
    BUILDS.iter().find(|(tag, _)| name.contains(tag)).map(|(_, key)| *key)
}

/// The name the control server knows a native pack by (`strata_control/qwen4_family.build_of_model_name`), when Plinth knows which of the
/// control's builds the pack is and the control's own `build_of_file` cannot say (it knows `Qwen4-35B-A3B-Compact.strata`, not SC117's
/// `Qwen4-35B-A3B-Compact-abliterated.strata`). Only the pinned Compact pack of [`NATIVE_PACK`] (its name and its exact size) gets one;
/// any other `.strata` file gets none, and the caps self-test asks the control first and uses this only as a candidate it then checks.
pub fn native_family_model_name(pack: &Path) -> Option<&'static str> {
    let name = pack.file_name()?.to_str()?;
    let size = std::fs::metadata(pack).ok()?.len();
    native_family_name_of(name, size)
}

/// The rule of [`native_family_model_name`] on a file name and size: only the pinned pack (this name and this size) has a name here.
pub fn native_family_name_of(name: &str, size: u64) -> Option<&'static str> {
    (name == NATIVE_PACK.name && size == NATIVE_PACK.size).then_some("qwen4-35b-a3b-compact")
}

/// [`model_support`] for a GGUF file set: the content warnings join the others, and the "verified" line is written only when the
/// content was shown to have the published hashes. Files that have the verified sizes but no digest yet get a sentence that says
/// so instead; the label is never a claim Plinth has not checked.
pub fn gguf_support(lib: &Library, mut base: Support, model: &ModelFiles, engine: &str, mut warnings: Vec<String>) -> Support {
    warnings.extend(content_warnings(lib, engine, model));
    if warnings.is_empty() {
        match set_state(lib, model) {
            SetState::Verified => base.reasons.push(format!("This is the verified {MODEL} file set (the SHA-256 of every part is the published one).")),
            SetState::SizesOnly => base.reasons.push(format!(
                "These files have the sizes of the verified {MODEL} file set. Their content has not been checked yet: Plinth computes the SHA-256 once before it converts or uses anything."
            )),
            SetState::Other => {}
        }
    }
    base.warnings.extend(warnings);
    base
}

/// The PLE table of a Strata native pack: the second file of the model when it has one, else the table next to the pack.
pub fn native_ple(model: &ModelFiles) -> std::path::PathBuf {
    model.shards.get(1).cloned().unwrap_or_else(|| model.shards.first().and_then(|p| p.parent()).unwrap_or(Path::new(".")).join(NATIVE_PLE.file_name()))
}

/// The tensor Strata's `--ple-gguf` reads.
pub const PLE_TENSOR: &str = "per_layer_token_embd.weight";

/// The same file, whatever the spelling of the two paths: canonicalization covers symlinks and Windows case, and the
/// volume/file identity covers a hard link under another path.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        if x == y {
            return true;
        }
    }
    match (plinth_runtime::filelock::identity_of(a), plinth_runtime::filelock::identity_of(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn file_token(path: &Path) -> String {
    plinth_runtime::filelock::identity_of(path).map(|id| id.token()).unwrap_or_else(|_| "unreadable".into())
}

/// A cheap version token for a selected PLE file: size, modification time, volume/file identity and a sample of its bytes.
/// It catches an in-place edit of the same size as well as a replacement at the same path between two launch steps.
pub(crate) fn ple_version(path: &Path) -> String {
    let (size, mtime) = plinth_runtime::digests::stat(path).unwrap_or((0, 0));
    let sample = plinth_runtime::digests::witness(path).unwrap_or_default();
    format!("{size}|{mtime}|{}|{sample}", file_token(path))
}

fn ple_params(model_label: &str, path: &Path) -> serde_json::Map<String, serde_json::Value> {
    let mut params = serde_json::Map::new();
    params.insert("model".into(), model_label.to_string().into());
    params.insert("tensor".into(), PLE_TENSOR.into());
    params.insert("file".into(), path.to_string_lossy().into_owned().into());
    params.insert("renamed".into(), String::new().into());
    params
}

fn ple_missing(model_label: &str, path: &Path) -> crate::Error {
    crate::Error::refused(
        plinth_core::msg::Code::StrataNoPleSource,
        format!("The chosen PLE file {} does not exist or is not a file. Choose the GGUF file that holds {} (--ple-gguf), or use another engine for this model.", path.display(), PLE_TENSOR),
        ple_params(model_label, path),
    )
}

fn ple_no_tensor(model_label: &str, path: &Path) -> crate::Error {
    crate::Error::refused(
        plinth_core::msg::Code::StrataNoPleSource,
        format!("{} holds no {} tensor, so Strata cannot read its per-layer token table from it. Choose a GGUF file that really contains that tensor (--ple-gguf), or use another engine for this model.", path.display(), PLE_TENSOR),
        ple_params(model_label, path),
    )
}

fn ple_bad(model_label: &str, path: &Path, reason: impl AsRef<str>) -> crate::Error {
    crate::Error::refused(
        plinth_core::msg::Code::StrataNoPleSource,
        format!(
            "The PLE table {} cannot be used: {}. Choose a GGUF file that holds {} in the layout Strata reads (--ple-gguf), or use another engine for this model. Nothing is converted.",
            path.display(),
            reason.as_ref(),
            PLE_TENSOR
        ),
        ple_params(model_label, path),
    )
}

fn ple_conflict(model: &ModelFiles, holders: &[std::path::PathBuf], chosen: Option<&Path>) -> crate::Error {
    let model_label = model.shards.first().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| model.name.clone());
    let list = holders.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ");
    let message = match chosen {
        Some(c) => format!(
            "The model {model_label} already reads its PLE table ({PLE_TENSOR}) from {list}, but you chose a different PLE file {}. Plinth will not ignore the choice or silently use the model's part instead. Choose that same file, clear the PLE choice, or use another engine for this model. Nothing is converted.",
            c.display()
        ),
        None => format!(
            "More than one part of the model {model_label} holds {PLE_TENSOR}: {list}. Plinth cannot tell which one Strata should read; choose one explicitly (--ple-gguf) or use another engine for this model. Nothing is converted."
        ),
    };
    let file = chosen.map(Path::to_path_buf).unwrap_or_else(|| holders.first().cloned().unwrap_or_default());
    crate::Error::refused(plinth_core::msg::Code::StrataNoPleSource, message, ple_params(&model_label, &file))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PleKind {
    Normal,
    F8,
    Nvfp4,
}

/// Validate the intrinsic GGUF structure of a candidate PLE file against the Strata v0.2.31 contract. When
/// `require_table_only` is set (a file chosen outside the model's own shards, or [`validate_ple_file`]), the file must hold
/// only `per_layer_token_embd.weight`; a model's own part may carry other tensors too, as long as the PLE tensor fits inside
/// the file's data section at its own offset.
fn validate_ple_structure(model_label: &str, path: &Path, require_table_only: bool) -> crate::Result<(crate::ple_gguf::GgufLite, PleKind)> {
    if !path.is_file() {
        return Err(ple_missing(model_label, path));
    }
    let info = crate::ple_gguf::read(path).map_err(|e| ple_bad(model_label, path, format!("it is not a readable GGUF file ({e})")))?;
    if info.general_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("adapter")) {
        return Err(ple_bad(model_label, path, "it declares general.type=adapter (a LoRA adapter), not a model or a PLE table"));
    }
    match info.ple_tensor_count {
        0 => Err(ple_no_tensor(model_label, path)),
        1 => {
            if require_table_only && info.tensor_count != 1 {
                return Err(ple_bad(
                    model_label,
                    path,
                    format!("it holds {} tensors, not only {PLE_TENSOR}; a standalone PLE table must hold only that tensor", info.tensor_count),
                ));
            }
            let t = info.ple_tensor.as_ref().ok_or_else(|| ple_bad(model_label, path, format!("its {PLE_TENSOR} tensor could not be summarized")))?;
            if t.dims.len() != 2 || t.dims[0] == 0 || t.dims[1] == 0 {
                return Err(ple_bad(model_label, path, format!("its {PLE_TENSOR} tensor is not a non-empty 2-D table (shape {:?})", t.dims)));
            }
            let kind = match t.ggml_type {
                2 | 6 | 7 | 8 | 20 | 30 => PleKind::Normal,
                24 => {
                    let scale_ok = info.ple_scale.is_some_and(|s| s.is_finite() && s > 0.0);
                    match info.ple_format.as_deref() {
                        Some("f8_e4m3") if scale_ok => PleKind::F8,
                        Some("nvfp4x16") if scale_ok => PleKind::Nvfp4,
                        Some(f) => {
                            return Err(ple_bad(
                                model_label,
                                path,
                                format!("its {PLE_TENSOR} uses I8 with strata.ple.format={f:?}, but Strata needs \"f8_e4m3\" or \"nvfp4x16\" and a positive strata.ple.scale"),
                            ))
                        }
                        None => {
                            return Err(ple_bad(
                                model_label,
                                path,
                                format!("its {PLE_TENSOR} uses I8 without strata.ple.format = f8_e4m3/nvfp4x16 and a positive strata.ple.scale"),
                            ))
                        }
                    }
                }
                other => {
                    return Err(ple_bad(
                        model_label,
                        path,
                        format!("its {PLE_TENSOR} is ggml type {other}, which is not a format Strata can read (IQ4_NL, Q5_0, Q5_1, Q8_0, Q4_0, BF16, or I8 FP8/NVFP4 with metadata)"),
                    ))
                }
            };
            let need = crate::ple_gguf::GgufLite::tensor_bytes(t).map_err(|e| ple_bad(model_label, path, e))?;
            if info.data_start > info.file_len {
                return Err(ple_bad(model_label, path, format!("its data section starts at {} past the file size {}", info.data_start, info.file_len)));
            }
            let have = info.file_len - info.data_start;
            if t.offset > have || need > have - t.offset {
                return Err(ple_bad(
                    model_label,
                    path,
                    format!(
                        "its {PLE_TENSOR} needs {need} bytes at data offset {} but the file holds only {have} bytes from data_start {} (truncated or damaged)",
                        t.offset, info.data_start
                    ),
                ));
            }
            if require_table_only && (t.offset != 0 || need != have) {
                return Err(ple_bad(
                    model_label,
                    path,
                    format!(
                        "its only tensor is {need} bytes at offset {} but the file's data section holds {have} bytes from data_start {}; a table-only PLE file must start at offset 0 and fill its data section exactly",
                        t.offset, info.data_start
                    ),
                ));
            }
            Ok((info, kind))
        }
        _ => Err(ple_bad(model_label, path, format!("it lists {PLE_TENSOR} more than once"))),
    }
}

struct ModelPleSpec {
    arch: Option<String>,
    expected_dim: Option<u64>,
    row_end: Option<u64>,
    row_error: Option<String>,
}

fn model_ple_spec(model: &ModelFiles) -> Option<ModelPleSpec> {
    let first = model.shards.first()?.clone();
    let Ok(info) = crate::ple_gguf::read(&first) else {
        return Some(ModelPleSpec { arch: model.facts.architecture.clone(), expected_dim: None, row_end: None, row_error: None });
    };
    let arch = info.architecture.clone().or_else(|| model.facts.architecture.clone());
    let expected_dim = info.embedding_length_per_layer_input.or_else(|| {
        let emb = info.embedding_length?;
        let denom = info.ngram_size?.checked_sub(1)?.checked_mul(info.heads_per_ngram?)?;
        if denom == 0 || emb % denom != 0 {
            return None;
        }
        Some(emb / denom)
    }).or_else(|| (arch.as_deref() == Some(ARCH)).then_some(128));
    let (row_end, row_error) = match (&info.ple_head_offsets, &info.ple_head_vocab_sizes) {
        (Some(offsets), Some(vocabs)) => {
            if offsets.len() != vocabs.len() || offsets.is_empty() {
                (
                    None,
                    Some(format!(
                        "the model header's ple.head_offsets ({} entries) and ple.head_vocab_sizes ({} entries) are inconsistent",
                        offsets.len(),
                        vocabs.len()
                    )),
                )
            } else {
                let mut end = 0u64;
                let mut err = None;
                for (&o, &v) in offsets.iter().zip(vocabs) {
                    match o.checked_add(v) {
                        Some(e) => end = end.max(e),
                        None => {
                            err = Some("the model header's PLE head range overflows 64 bits".to_string());
                            break;
                        }
                    }
                }
                if err.is_some() {
                    (None, err)
                } else {
                    (Some(end), None)
                }
            }
        }
        _ => (None, None),
    };
    Some(ModelPleSpec { arch, expected_dim, row_end, row_error })
}

fn validate_ple_for_model(model: &ModelFiles, path: &Path) -> crate::Result<std::path::PathBuf> {
    let model_label = model.shards.first().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| model.name.clone());
    let in_shards = model.shards.iter().any(|p| same_file(p, path));
    let (info, kind) = validate_ple_structure(&model_label, path, !in_shards)?;
    let t = info.ple_tensor.as_ref().ok_or_else(|| ple_bad(&model_label, path, format!("its {PLE_TENSOR} tensor could not be summarized")))?;
    if let Some(spec) = model_ple_spec(model) {
        if let (Some(march), Some(carch)) = (spec.arch.as_deref(), info.architecture.as_deref()) {
            if !carch.eq_ignore_ascii_case(march) && !carch.eq_ignore_ascii_case("strata-ple") {
                return Err(ple_bad(&model_label, path, format!("its header declares architecture {carch:?}, but the model declares {march:?}")));
            }
        }
        if let Some(err) = spec.row_error {
            return Err(ple_bad(&model_label, path, err));
        }
        if let Some(expected) = spec.expected_dim {
            let expected_ne0 = match kind {
                PleKind::Nvfp4 => expected / 2 + expected / 16,
                PleKind::F8 | PleKind::Normal => expected,
            };
            if t.dims[0] != expected_ne0 {
                return Err(ple_bad(
                    &model_label,
                    path,
                    format!(
                        "its {PLE_TENSOR} has shape {:?}, but the model header expects row width {expected_ne0} (embedding_length_per_layer_input is {expected})",
                        t.dims
                    ),
                ));
            }
        }
        if let Some(row_end) = spec.row_end {
            if t.dims[1] < row_end {
                return Err(ple_bad(
                    &model_label,
                    path,
                    format!(
                        "its {PLE_TENSOR} has {} rows, fewer than the {row_end} rows the model header's ple.head_offsets/ple.head_vocab_sizes require",
                        t.dims[1]
                    ),
                ));
            }
        }
    }
    Ok(path.to_path_buf())
}

/// Validates a caller-chosen PLE file (issue #62): it must exist, be a readable GGUF that holds the tensor Strata reads in
/// the layout Strata's engine reads (a table-only file when chosen outside the model's own parts). Returns the file, or a
/// coded refusal naming what is wrong with it — a file without the tensor, with other tensors, truncated, an adapter, or
/// of an unsupported shape/type is never passed on as `--ple-gguf`. The model-specific shape and row checks live in
/// [`gguf_ple_source_with`].
pub fn validate_ple_file(path: &Path) -> crate::Result<std::path::PathBuf> {
    let label = path.to_string_lossy().into_owned();
    validate_ple_structure(&label, path, true).map(|_| path.to_path_buf())
}

/// Validates a PLE choice in the context of the model that will read it: one of the owning model's own shards may carry
/// ordinary weights beside the PLE tensor, while a file outside its shards must still be a standalone table-only PLE
/// file. Conflicts with the model's own PLE-holding shard(s) are refused exactly as they are at plan time.
pub(crate) fn validate_ple_choice_for_model(model: &ModelFiles, path: &Path) -> crate::Result<std::path::PathBuf> {
    gguf_ple_source_with(model, Some(path)).map(|_| path.to_path_buf())
}

fn ple_pair_refusal(orig: &crate::Error, reason: &str) -> crate::Error {
    let mut coded = orig.coded();
    coded.params.insert("ple_reason".into(), reason.into());
    crate::Error::Refused { code: coded.code, message: orig.to_string(), params: coded.params }
}

/// Opens a GGUF for the Strata GGUF route with the person's explicit PLE choice. A complete model opens exactly as
/// [`ModelFiles::from_gguf`] always has. When the last piece of a split is missing, the choice may fill it only when
/// the GGUF headers prove that the missing piece holds one tensor — the PLE table — and the chosen file is a pure PLE
/// table with the matching layout and split counters (if it carries any): the model's header must declare its PLE
/// layout, every present shard must agree on the split number/count/tensor total, no present shard may already hold
/// the PLE tensor, and `sum(present tensor counts) + 1 == split.tensors.count`. Anything short of that keeps the
/// original `ShardMissing` refusal, with a `ple_reason` parameter explaining what could not be proven. No file is
/// copied, renamed, moved or written; the selected table stays where it is and is not added to `shards`.
pub fn open_gguf_with_ple(path: &Path, chosen: Option<&Path>) -> crate::Result<ModelFiles> {
    match ModelFiles::from_gguf(path) {
        Ok(model) => Ok(model),
        Err(orig @ crate::Error::ShardMissing { .. }) => match chosen {
            Some(chosen) => pair_missing_ple_shard(path, chosen, orig),
            None => Err(orig),
        },
        Err(e) => Err(e),
    }
}

fn pair_missing_ple_shard(path: &Path, chosen: &Path, orig: crate::Error) -> crate::Result<ModelFiles> {
    // Reuse step A's intrinsic table validation first: a missing file, a file without the tensor, a mixed-weight file,
    // an adapter, a truncated table or an unsupported type/shape/data range is the existing PLE refusal.
    validate_ple_file(chosen)?;
    let chosen_info = crate::ple_gguf::read(chosen).map_err(|e| ple_bad(path.to_string_lossy().as_ref(), chosen, format!("it is not a readable GGUF file ({e})")))?;
    let scan = crate::types::split_parts_of(path).ok_or_else(|| ple_pair_refusal(&orig, "split_proof"))?;
    let missing: Vec<usize> = scan.present.iter().enumerate().filter_map(|(i, p)| p.is_none().then_some(i)).collect();
    if scan.total < 2 || missing.len() != 1 || missing[0] + 1 != scan.total as usize {
        return Err(ple_pair_refusal(&orig, "split_proof"));
    }
    let present: Vec<std::path::PathBuf> = scan.present.iter().flatten().cloned().collect();
    let mut infos = Vec::with_capacity(present.len());
    for p in &present {
        let info = crate::ple_gguf::read(p).map_err(|_| ple_pair_refusal(&orig, "split_proof"))?;
        if info.general_type.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("adapter")) {
            return Err(crate::Error::NotGguf {
                path: p.clone(),
                reason: "this is a LoRA adapter, not a model: it holds only the small trained deltas that go on top of a base model, so no engine can run it on its own. Use the base model it was trained for (and, where the engine supports it, load this file onto that model as an adapter)".into(),
            });
        }
        infos.push(info);
    }
    let arch = infos[0].architecture.clone().filter(|a| !a.is_empty()).ok_or_else(|| ple_pair_refusal(&orig, "split_proof"))?;
    let total_tensors = infos[0].split_tensors_count.ok_or_else(|| ple_pair_refusal(&orig, "split_proof"))?;
    let mut present_tensors = 0u64;
    let first_info = &infos[0];
    for (i, info) in infos.iter().enumerate() {
        if info.architecture.as_deref() != Some(arch.as_str())
            || info.split_count != Some(scan.total as u64)
            || info.split_no != Some(i as u64)
            || info.split_tensors_count != Some(total_tensors)
            || info.embedding_length != first_info.embedding_length
            || info.embedding_length_per_layer_input != first_info.embedding_length_per_layer_input
            || info.ngram_size != first_info.ngram_size
            || info.heads_per_ngram != first_info.heads_per_ngram
            || info.ple_head_offsets != first_info.ple_head_offsets
            || info.ple_head_vocab_sizes != first_info.ple_head_vocab_sizes
        {
            return Err(ple_pair_refusal(&orig, "split_proof"));
        }
        if info.ple_tensor_count > 0 {
            return Err(ple_pair_refusal(&orig, "present_ple"));
        }
        present_tensors = present_tensors.checked_add(info.tensor_count).ok_or_else(|| ple_pair_refusal(&orig, "split_proof"))?;
    }
    if present_tensors.checked_add(1) != Some(total_tensors) {
        return Err(ple_pair_refusal(&orig, "split_proof"));
    }
    let model = ModelFiles::from_present_parts(scan.base, present)?;
    let Some(spec) = model_ple_spec(&model) else { return Err(ple_pair_refusal(&orig, "model_metadata")) };
    // The proof needs the model header itself to state its PLE width (directly, or by the geometry formula),
    // not the fallback 128 of the qwen4exp contract; and it must state the PLE head ranges.
    let header_dim = infos[0].embedding_length_per_layer_input.or_else(|| {
        let emb = infos[0].embedding_length?;
        let denom = infos[0].ngram_size?.checked_sub(1)?.checked_mul(infos[0].heads_per_ngram?)?;
        if denom == 0 || emb % denom != 0 {
            return None;
        }
        Some(emb / denom)
    });
    if spec.arch.is_none()
        || spec.row_error.is_some()
        || header_dim.filter(|d| *d > 0) != spec.expected_dim.filter(|d| *d > 0)
        || spec.expected_dim.filter(|d| *d > 0).is_none()
        || spec.row_end.filter(|r| *r > 0).is_none()
    {
        return Err(ple_pair_refusal(&orig, "model_metadata"));
    }
    let has_split_keys = chosen_info.split_no.is_some() || chosen_info.split_count.is_some() || chosen_info.split_tensors_count.is_some();
    if has_split_keys
        && (chosen_info.split_no != Some((scan.total - 1) as u64)
            || chosen_info.split_count != Some(scan.total as u64)
            || chosen_info.split_tensors_count != Some(total_tensors))
    {
        return Err(ple_pair_refusal(&orig, "table_split"));
    }
    validate_ple_for_model(&model, chosen)?;
    Ok(model)
}

/// The GGUF file that holds the PLE table of a GGUF model: what the Strata GGUF route passes as `--ple-gguf`. `None` when this
/// model has no table to pass and does not need one (see the last paragraph).
///
/// The selected source is validated against the model's header and the engine's table contract. A shard that holds the tensor
/// is the automatic source; the caller's chosen file (issue #62) is used only when no shard holds the tensor. An explicit
/// choice that differs from the model's own PLE part, or a missing/invalid choice, is refused rather than silently ignored; a
/// model with more than one PLE-holding part is a conflict unless the choice names one of them. A chosen file that does not
/// hold the tensor is refused, never silently replaced by a shard guess.
///
/// What the pinned engine says (`strata.exe --help`, 0.1.77): `--ple-gguf PATH` is the n-gram/PLE shard, "the model's shard that
/// holds per_layer_token_embd.weight", and without it the first layer's PLE is silently skipped, which changes every number. It
/// takes a GGUF file by tensor name, not a second part by number, so a single file that holds the tensor is passed as it is, and
/// of a multi-part set the part whose header lists the tensor is passed (the second part of the verified set). The converted
/// trunk leaves the table out (`qwen4_split_gguf.py`), so it always comes from the original file.
///
/// A set none of whose files holds the tensor has no PLE source. Whether that is a refusal depends on the model itself (issue
/// #165): a header that declares [`ARCH`] says its first layer really has a per-layer token table, so a set without one is an
/// error that names the file expected, returned before anything is converted. A header that declares another architecture (the
/// reporter's file says `qwen35`, for example) has no such tensor at all — nothing is missing, there is simply nothing to pass
/// — so the model is handed to Strata as it is and the engine's own error is what a user sees if it cannot run it.
pub fn gguf_ple_source(model: &ModelFiles) -> crate::Result<Option<std::path::PathBuf>> {
    gguf_ple_source_with(model, None)
}

/// [`gguf_ple_source`] with the caller's chosen PLE file (issue #62): the model's PLE-holding part(s), validated, or the chosen
/// file, validated; conflicts are refused, never silently resolved by picking one.
pub fn gguf_ple_source_with(model: &ModelFiles, chosen: Option<&Path>) -> crate::Result<Option<std::path::PathBuf>> {
    let holders: Vec<std::path::PathBuf> = model
        .shards
        .iter()
        .filter(|p| crate::gguf::read_facts(p).is_ok_and(|f| f.has_per_layer_token_embd))
        .cloned()
        .collect();
    if holders.len() > 1 {
        if let Some(c) = chosen {
            if let Some(matched) = holders.iter().find(|p| same_file(p, c)) {
                validate_ple_for_model(model, matched)?;
                return Ok(Some(matched.clone()));
            }
            // The choice is not one of the model's PLE parts: report its own problem if it has one, else the conflict.
            return match validate_ple_for_model(model, c) {
                Ok(_) => Err(ple_conflict(model, &holders, Some(c))),
                Err(e) => Err(e),
            };
        }
        return Err(ple_conflict(model, &holders, None));
    }
    if let Some(auto) = holders.first() {
        if let Some(c) = chosen {
            if same_file(auto, c) {
                validate_ple_for_model(model, auto)?;
                return Ok(Some(auto.clone()));
            }
            return match validate_ple_for_model(model, c) {
                Ok(_) => Err(ple_conflict(model, &holders, Some(c))),
                Err(e) => Err(e),
            };
        }
        validate_ple_for_model(model, auto)?;
        return Ok(Some(auto.clone()));
    }
    if let Some(p) = chosen {
        validate_ple_for_model(model, p)?;
        return Ok(Some(p.to_path_buf()));
    }
    if !declares_ple(model) {
        return Ok(None);
    }
    // A renamed copy of the expected part standing next to the model is not a missing PLE (issue
    // #81): the shard pairing tolerates downloader suffixes, and what is left is told plainly.
    let first = model.shards.first().cloned().unwrap_or_default();
    let dir = first.parent().unwrap_or(Path::new("."));
    let n = model.shards.len() as u32 + 1;
    let file = dir.join(format!("{}-{n:05}-of-{n:05}.gguf", model.name));
    let renamed = crate::types::renamed_shards_in(dir, &model.name, n, &[])
        .iter()
        .map(|p| p.file_name().unwrap_or_default().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(", ");
    let mut params = serde_json::Map::new();
    params.insert("model".into(), first.to_string_lossy().into_owned().into());
    params.insert("tensor".into(), PLE_TENSOR.into());
    params.insert("file".into(), file.to_string_lossy().into_owned().into());
    params.insert("renamed".into(), renamed.clone().into());
    let tail = if renamed.is_empty() {
        format!("{} expected next to it. The table usually lives in the last shard of a multi-shard model; choose that PLE file yourself (--ple-gguf), or use another engine for this model.", file.display())
    } else {
        format!("{renamed} looks renamed by a downloader; rename it back to {} and the shards will pair. The table usually lives in the last shard of a multi-shard model; you can also choose the PLE file yourself (--ple-gguf), or use another engine for this model.", file.file_name().unwrap_or_default().to_string_lossy())
    };
    Err(crate::Error::refused(
        plinth_core::msg::Code::StrataNoPleSource,
        format!(
            "Strata reads the per-layer token table ({PLE_TENSOR}) from a GGUF file with --ple-gguf, and without it the first layer's table is silently skipped. {} holds no {PLE_TENSOR}, and there is no other part that does ({}). Nothing is converted.",
            first.display(),
            tail
        ),
        params,
    ))
}

/// Whether the model's own header says its first layer has a per-layer token table, which is what makes a missing one a refusal
/// (issue #165). Only the family Plinth was verified with ([`ARCH`]) declares one; a file whose header says another architecture
/// (or no architecture at all) has no such tensor, so Strata is given the model without a table and the engine decides.
pub fn declares_ple(model: &ModelFiles) -> bool {
    model.facts.architecture.as_deref() == Some(ARCH)
}

/// The folder a pack's record lives in: the library model folder that holds the pack — a download's
/// `plinth.manifest.json` or an import's `plinth.import.json` — looked for up to [`RECORD_DEPTH`] folders above the
/// file. `None` for a folder outside the library (a model the person points Plinth at directly).
const RECORD_DEPTH: usize = 4;

fn record_dir(dir: &Path) -> Option<PathBuf> {
    let mut cur = Some(dir);
    for _ in 0..=RECORD_DEPTH {
        let d = cur?;
        if d.join(plinth_runtime::library::MANIFEST_FILE).is_file() || plinth_runtime::library::import_sidecar(d).is_some() {
            return Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    None
}

/// What a native Strata package holds and where each companion was looked for (issues #75 and #94): the answer the
/// plan carries, the prepare screen's "open the model folder" action reads, and every missing-companion error names.
///
/// The package root is the **main pack's** folder, never the folder of whichever file was selected. A selection that
/// names a companion (`MTP/Qwen4-35B-A3B-MTP-ptq-Q4.strata`, `Vision.strata`) therefore prepares the main pack beside
/// it: the `.strata` siblings are compared by [`plinth_core::native::pack_role`], and the files Plinth registered for
/// the model (its manifest's paths, its import's record) are what it looks at first.
#[derive(Debug, Clone, PartialEq)]
pub struct NativePackage {
    /// The folder the companions live in: the main pack's own folder.
    pub root: PathBuf,
    /// The main pack Plinth prepares.
    pub pack: PathBuf,
    /// The PLE table, when one is there.
    pub ple: Option<PathBuf>,
    /// The `tokenizer/` folder, when one holds all four files.
    pub tokenizer: Option<PathBuf>,
    /// Every file the PLE table was looked for at, in order.
    pub ple_searched: Vec<PathBuf>,
    /// Every folder the four tokenizer files were looked for in, in order.
    pub tokenizer_searched: Vec<PathBuf>,
    /// The file Plinth was given (the selection), which may be a companion of [`Self::pack`].
    pub selected: PathBuf,
    /// What the selected file is, by [`plinth_core::native::pack_role`].
    pub selected_role: plinth_core::native::PackRole,
}

impl NativePackage {
    /// Whether the selection named a companion and Plinth prepares the main pack beside it instead.
    pub fn redirected(&self) -> bool {
        self.selected != self.pack
    }

    /// The tokenizer files the package still lacks, by name (empty when the whole folder is there). A folder that holds
    /// some of them names the rest: the one closest to complete is the folder the person is filling.
    pub fn missing_tokenizer(&self) -> Vec<&'static str> {
        if self.tokenizer.is_some() {
            return Vec::new();
        }
        for dir in &self.tokenizer_searched {
            if NATIVE_TOKENIZER.iter().any(|pin| dir.join(pin.file_name()).is_file()) {
                return NATIVE_TOKENIZER.iter().filter(|pin| !dir.join(pin.file_name()).is_file()).map(|pin| pin.file_name()).collect();
            }
        }
        NATIVE_TOKENIZER.iter().map(|pin| pin.file_name()).collect()
    }

    /// Where the PLE table was looked for, in one line for a message.
    pub fn ple_searched_line(&self) -> String {
        searched_line(&self.ple_searched)
    }

    /// Where the tokenizer files were looked for, in one line for a message.
    pub fn tokenizer_searched_line(&self) -> String {
        searched_line(&self.tokenizer_searched)
    }
}

fn searched_line(paths: &[PathBuf]) -> String {
    paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join(", ")
}

/// The word a companion is named by in a message: `Vision` for the picture file, `MTP` for a draft layer.
pub fn sidecar_kind(role: plinth_core::native::PackRole) -> &'static str {
    match role {
        plinth_core::native::PackRole::Vision => "Vision",
        plinth_core::native::PackRole::Draft => "MTP",
        plinth_core::native::PackRole::Ple => "PLE",
        plinth_core::native::PackRole::Main => "main",
    }
}

fn strata_files_in(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_file() && is_strata_native(p)).collect())
        .unwrap_or_default();
    out.sort();
    out
}

/// The files below `dir`, up to `depth` folders down (the PLE table can sit in a `PLE/` folder of the package).
/// Sorted, so the search is the same every time.
fn files_below(dir: &Path, depth: u32, files: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut here: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    here.sort();
    for p in here {
        if p.is_file() {
            files.push(p);
        } else if depth > 0 && p.is_dir() {
            files_below(&p, depth - 1, files);
        }
    }
}

/// The native package of a `.strata` selection: the main pack, its PLE table and its tokenizer folder, with every
/// place searched recorded.
///
/// Order, for the pack itself:
/// 1. the files Plinth registered for this model (its manifest's paths, its import's record, wherever in the model
///    folder they are);
/// 2. the folder of the selected file, then the folders above it (a companion in `MTP/` names the pack one level up);
/// 3. the largest [`plinth_core::native::PackRole::Main`] pack, preferring the published name.
///
/// A package whose only pack is a companion is refused with a coded message naming what it is
/// ([`plinth_core::msg::Code::StrataSidecarOnly`]), never prepared as a model of 0.38 GB.
pub fn native_package(selected: &Path) -> crate::Result<NativePackage> {
    use plinth_core::native::{self as nat, PackRole};

    if !is_strata_native(selected) {
        return Err(crate::Error::Unsupported(format!(
            "The Strata native route needs a .strata pack file, and {} is not one.",
            selected.display()
        )));
    }
    let selected_role = nat::pack_role(&selected.to_string_lossy());
    let given = selected.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();

    // 1. what Plinth registered for this model: a downloaded pack's manifest, an import's record (referenced files
    //    included). This is the whole package, whatever folders it spreads over.
    let registered = given.is_absolute().then(|| record_dir(&given)).flatten().map(|root| {
        let files: Vec<PathBuf> = plinth_runtime::library::folder_files(&root).into_iter().map(|f| f.absolute).collect();
        (root, files)
    });

    // 2. every `.strata` file of the package
    let mut packs: Vec<PathBuf> = registered
        .as_ref()
        .map(|(_, files)| files.iter().filter(|p| is_strata_native(p)).cloned().collect())
        .unwrap_or_default();
    if packs.is_empty() {
        let mut dir = Some(given.clone());
        for _ in 0..=RECORD_DEPTH {
            let Some(d) = dir else { break };
            let here = strata_files_in(&d);
            let has_main = here.iter().any(|p| nat::pack_role(&p.to_string_lossy()) == PackRole::Main);
            packs.extend(here);
            if has_main {
                break;
            }
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    packs.dedup();
    // a pack that is not there at all (deleted, moved) is still the file the selection names: the model is not a companion
    if packs.is_empty() && selected_role == PackRole::Main {
        packs.push(selected.to_path_buf());
    }

    let role_of = |p: &PathBuf| nat::pack_role(&p.to_string_lossy());
    let size_of = |p: &PathBuf| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    let main = packs
        .iter()
        .find(|p| p.as_path() == selected && role_of(p) == PackRole::Main)
        .or_else(|| packs.iter().find(|p| role_of(p) == PackRole::Main && name(p) == nat::PACK))
        .or_else(|| packs.iter().filter(|p| role_of(p) == PackRole::Main).max_by_key(|p| size_of(p)))
        .cloned();
    let Some(pack) = main else {
        // A package of companions alone: Plinth says what they are and where the model is expected, never prepares one.
        let mut params = serde_json::Map::new();
        params.insert("file".into(), name(selected).into());
        params.insert("kind".into(), sidecar_kind(selected_role).into());
        params.insert("dir".into(), given.to_string_lossy().into_owned().into());
        return Err(crate::Error::refused(
            plinth_core::msg::Code::StrataSidecarOnly,
            format!(
                "{} is the {} companion of a Strata pack, not a model: it cannot be prepared on its own, and nothing is converted. Choose the main .strata pack of the package in {} (that is the model's file; this companion is then used beside it), or import the whole folder that holds it.",
                selected.display(),
                sidecar_kind(selected_role),
                given.display()
            ),
            params,
        ));
    };
    let root = pack.parent().map(Path::to_path_buf).unwrap_or_else(|| given.clone());
    let registered_files: Vec<PathBuf> = registered.map(|(_, f)| f).unwrap_or_default();

    // The PLE table: the registered paths first, then the package root, then the folders below it (the reported users
    // keep it in `PLE/`), then the folder of the file that was selected.
    let mut ple_searched: Vec<PathBuf> = Vec::new();
    let see = |p: PathBuf, searched: &mut Vec<PathBuf>| {
        if !searched.contains(&p) {
            searched.push(p);
        }
    };
    for target in nat::PLE_FILES.iter() {
        for f in registered_files.iter().filter(|f| f.is_file() && nat::ple_file(&f.to_string_lossy()).is_some() && name(f).eq_ignore_ascii_case(target)) {
            see(f.clone(), &mut ple_searched);
        }
    }
    for target in nat::PLE_FILES.iter() {
        see(root.join(target), &mut ple_searched);
    }
    // a folder named for the table (the reported `PLE/`), then any other folder below the package root
    let table_dir = root.join("PLE");
    for target in nat::PLE_FILES.iter() {
        see(table_dir.join(target), &mut ple_searched);
    }
    let mut below = Vec::new();
    files_below(&root, 2, &mut below);
    below.retain(|f| f.parent() != Some(root.as_path()) && f.parent() != Some(table_dir.as_path()));
    for target in nat::PLE_FILES.iter() {
        for f in below.iter().filter(|f| f.is_file() && name(f).eq_ignore_ascii_case(target)) {
            see(f.clone(), &mut ple_searched);
        }
    }
    for target in nat::PLE_FILES.iter() {
        see(given.join(target), &mut ple_searched);
    }
    let ple = ple_searched.iter().find(|p| p.is_file() && nat::ple_file(&p.to_string_lossy()).is_some()).cloned();

    // The four tokenizer files: the registered paths first, then `<package root>\tokenizer\`, then the selected
    // file's own folder (the same layers).
    let mut tokenizer_searched: Vec<PathBuf> = Vec::new();
    let hold_all = |dir: &Path| NATIVE_TOKENIZER.iter().all(|pin| dir.join(pin.file_name()).is_file());
    for f in registered_files.iter().filter(|f| nat::is_tokenizer_path(&f.to_string_lossy())) {
        if let Some(dir) = f.parent() {
            if !tokenizer_searched.iter().any(|d| d == dir) {
                tokenizer_searched.push(dir.to_path_buf());
            }
        }
    }
    for dir in [root.join(nat::TOKENIZER_DIR), given.join(nat::TOKENIZER_DIR)] {
        if !tokenizer_searched.contains(&dir) {
            tokenizer_searched.push(dir);
        }
    }
    let tokenizer = tokenizer_searched.iter().find(|d| hold_all(d)).cloned();

    Ok(NativePackage { root, pack, ple, tokenizer, ple_searched, tokenizer_searched, selected: selected.to_path_buf(), selected_role })
}

/// The file a native pack's PLE table is expected at, when the package search found none: the first name of the table,
/// at the package root. Used for the message alone.
fn ple_expected(pack: &NativePackage) -> PathBuf {
    pack.root.join(NATIVE_PLE.file_name())
}

/// The coded refusal for a native package without its PLE table: the file expected, every place looked at, and the
/// fixes (put the file there, choose the PLE file yourself, open the model folder).
pub fn native_ple_missing(pack: &NativePackage) -> crate::Error {
    let mut params = serde_json::Map::new();
    params.insert("pack".into(), pack.pack.to_string_lossy().into_owned().into());
    params.insert("pack_dir".into(), pack.root.to_string_lossy().into_owned().into());
    params.insert("file".into(), NATIVE_PLE.file_name().into());
    params.insert("searched".into(), pack.ple_searched_line().into());
    params.insert("repo".into(), NATIVE_VISION_REPO.into());
    crate::Error::refused(
        plinth_core::msg::Code::StrataPleMissing,
        format!(
            "The PLE table ({} or {}) is missing: the Strata native route reads the per-layer token table from it (--ple-gguf), and without it the first layer's table is silently skipped, which changes every number. Nothing is converted. Plinth looked at: {}. Put the table in {} (it comes from the same Hugging Face repository as the pack, {}), or choose the PLE file yourself (--ple-gguf).",
            NATIVE_PLE.file_name(),
            NATIVE_PLE_Q8_0_FILE,
            pack.ple_searched_line(),
            ple_expected(pack).display(),
            NATIVE_VISION_REPO
        ),
        params,
    )
}

/// The coded refusal for a native package without its four tokenizer files: the folder they belong in, their names, and
/// that they come from the same Hugging Face repository as the pack (issue #94).
pub fn native_tokenizer_missing(pack: &NativePackage, missing: &[&'static str]) -> crate::Error {
    let dir = pack.tokenizer.clone().unwrap_or_else(|| pack.root.join(plinth_core::native::TOKENIZER_DIR));
    let mut params = serde_json::Map::new();
    params.insert("pack".into(), pack.pack.to_string_lossy().into_owned().into());
    params.insert("pack_dir".into(), pack.root.to_string_lossy().into_owned().into());
    params.insert("tokenizer_dir".into(), dir.to_string_lossy().into_owned().into());
    params.insert("files".into(), missing.join(", ").into());
    params.insert("repo".into(), NATIVE_VISION_REPO.into());
    crate::Error::refused(
        plinth_core::msg::Code::StrataTokenizerMissing,
        format!(
            "{} {} missing from {}: the Strata control server converts the four tokenizer files of the pack ({}), and it reads them from that folder only. Nothing is converted. They come from the same Hugging Face repository as the pack ({}): download its tokenizer folder into {} - the four files belong in that folder, not beside the pack - and prepare again. Plinth looked in: {}.",
            missing.join(", "),
            if missing.len() == 1 { "is" } else { "are" },
            dir.display(),
            plinth_core::native::TOKENIZER_FILES.join(", "),
            NATIVE_VISION_REPO,
            dir.display(),
            pack.tokenizer_searched_line()
        ),
        params,
    )
}

fn non_qwen4_native_shape(pack: &Path) -> Option<plinth_core::native::StrataPackShape> {
    plinth_core::native::non_qwen4_pack_shape_hint(&pack.to_string_lossy())
}

fn native_shape_unsupported(pack: &Path, shape: plinth_core::native::StrataPackShape, missing: String) -> crate::Error {
    let file = pack
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_else(|| "model.strata")
        .to_string();
    let mut params = serde_json::Map::new();
    params.insert("shape".into(), shape.label().into());
    params.insert("file".into(), file.clone().into());
    params.insert("missing".into(), missing.clone().into());
    crate::Error::refused(
        plinth_core::msg::Code::StrataShapeUnsupported,
        format!(
            "Plinth's Qwen4 companion check did not find {missing}. The path or file name also contains {}, which may indicate a {} Strata native pack; if it is one, this build does not support that shape, and the Qwen4 PLE table and tokenizer files do not apply to it and are not needed. Nothing was converted or started ({file}).",
            shape.label(),
            shape.label()
        ),
        params,
    )
}

/// What the Strata native route cannot do at all: the pack, the PLE table beside it and the four tokenizer files the
/// control server reads. `Err` is a coded refusal that names the missing file, every place it was looked for and the
/// fix (issues #75 and #94), never a bare `os error 2`.
pub fn native_requirement(model: &ModelFiles) -> crate::Result<()> {
    #[cfg(test)]
    NATIVE_REQUIREMENT_CALLS.with(|calls| calls.set(calls.get() + 1));
    let Some(selected) = model.shards.first() else {
        return Err(crate::Error::Unsupported("The Strata native route needs a .strata pack file, and this model has none.".into()));
    };
    if !is_strata_native(selected) {
        return Err(crate::Error::Unsupported(format!("The Strata native route needs a .strata pack file, and {} is not one.", selected.display())));
    }
    let pack = native_package(selected)?;
    // A model built by hand (a test, a caller outside the library) may name the table among its parts: that file counts.
    let ple = pack.ple.clone().or_else(|| model.shards.iter().skip(1).find(|p| p.is_file()).cloned());
    if ple.is_none() {
        if let Some(shape) = non_qwen4_native_shape(&pack.pack) {
            return Err(native_shape_unsupported(
                &pack.pack,
                shape,
                format!("{} / {}", NATIVE_PLE.file_name(), NATIVE_PLE_Q8_0_FILE),
            ));
        }
        return Err(native_ple_missing(&pack));
    }
    let missing: Vec<&'static str> = pack
        .missing_tokenizer()
        .into_iter()
        .filter(|name| !model.companions.iter().any(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some(*name)))
        .collect();
    if !missing.is_empty() {
        if let Some(shape) = non_qwen4_native_shape(&pack.pack) {
            return Err(native_shape_unsupported(&pack.pack, shape, missing.join(", ")));
        }
        return Err(native_tokenizer_missing(&pack, &missing));
    }
    Ok(())
}

/// One native-route probe: runs [`native_requirement`] once and returns both the existing [`Support`] answer and
/// the native-only refusal code from that same read. Parameters are deliberately not carried here, so no paths or
/// companion names cross this boundary; generic refusals and successes carry no code.
pub fn native_probe(model: &ModelFiles, base: Support) -> (Support, Option<plinth_core::msg::Code>) {
    match native_requirement(model) {
        Ok(()) => (model_support(base, native_warnings(model)), None),
        Err(why) => {
            let code = why.coded().code;
            let cause = matches!(code, plinth_core::msg::Code::StrataPleMissing | plinth_core::msg::Code::StrataTokenizerMissing | plinth_core::msg::Code::StrataShapeUnsupported | plinth_core::msg::Code::StrataSidecarOnly).then_some(code);
            (Support { level: SupportLevel::Unsupported, reasons: vec![why.to_string()], warnings: native_warnings(model) }, cause)
        }
    }
}

/// Warnings for a Strata native pack outside the one verified with this engine (pack name, file
/// sizes). Never a refusal.
pub fn native_warnings(model: &ModelFiles) -> Vec<String> {
    let Some(pack) = model.shards.first() else { return Vec::new() };
    let name = pack.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let mut details: Vec<String> = Vec::new();
    if name != NATIVE_PACK.file_name() {
        details.push(format!("\"{name}\" is a different Strata pack ({} is the verified one).", NATIVE_PACK.file_name()));
    }
    for (p, pin) in std::iter::once((pack.as_path(), &NATIVE_PACK)).chain(model.shards.iter().skip(1).map(|p| (p.as_path(), &NATIVE_PLE))) {
        if let Ok(m) = std::fs::metadata(p) {
            if m.len() != pin.size {
                details.push(format!("{} is {} bytes; the published file is {} bytes.", p.display(), m.len(), pin.size));
            }
        }
    }
    // the four tokenizer files by name, not by position: a folder missing one is still named the same way
    for p in &model.companions {
        let Some(file) = p.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(pin) = NATIVE_TOKENIZER.iter().find(|pin| pin.file_name() == file) else {
            details.push(format!("{} is not one of the four tokenizer files of the verified pack.", p.display()));
            continue;
        };
        if std::fs::metadata(p).map(|m| m.len()).ok() != Some(pin.size) {
            details.push(format!("{} is not the tokenizer file of the verified pack ({}).", p.display(), pin.file_name()));
        }
    }
    if details.is_empty() {
        return Vec::new();
    }
    let mut out = vec![format!(
        "Only verified with {MODEL}: one Strata Compact pack on one NVIDIA PC. Strata may not run this pack: \
         Plinth starts it anyway and shows the engine's own error if it cannot."
    )];
    out.extend(details);
    out
}

/// The native model of a `.strata` selection: the main pack, its PLE table when one is there and the tokenizer files
/// that exist (issues #75 and #94).
///
/// A selection that names a companion (`MTP/...strata`, `Vision.strata`) is resolved to the main pack beside it
/// ([`native_package`]), so the engine is never handed a draft layer. A missing companion is not an `os error 2` and not
/// a half-built model either: the files that are there are what the model reads, and [`native_requirement`] names what is
/// missing (with where it was looked for) before anything is converted.
pub fn native_model(pack: &Path) -> crate::Result<ModelFiles> {
    let pkg = native_package(pack)?;
    let mut shards = vec![pkg.pack.clone()];
    if let Some(ple) = &pkg.ple {
        shards.push(ple.clone());
    }
    let companions: Vec<PathBuf> = pkg
        .tokenizer
        .as_ref()
        .map(|dir| NATIVE_TOKENIZER.iter().map(|pin| dir.join(pin.file_name())).filter(|f| f.is_file()).collect())
        .unwrap_or_default();
    let facts = pkg.ple.as_ref().and_then(|ple| crate::gguf::read_facts(ple).ok()).unwrap_or_default();
    let total_bytes: u64 = shards.iter().chain(companions.iter()).filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
    Ok(ModelFiles {
        name: pkg.pack.file_stem().and_then(|s| s.to_str()).unwrap_or("strata-model").to_string(),
        shards,
        total_bytes,
        facts,
        companions,
    })
}

/// What a specialist engine needs from the PC: the Windows packages it ships, and the cards its binaries have kernels
/// for.
///
/// The gate used to be a hard memory floor plus "an NVIDIA card". Neither is true of the projects any more: Basalt has
/// no minimum video memory it states (it keeps experts in RAM), and Strata and PolyStrata ship Windows packages for
/// AMD cards and — Strata — for Intel Arc. What a binary physically cannot do is a refusal; everything else is a
/// reason. Video memory and RAM are `fit`'s business ([`crate::fit`]), from the real file sizes, not a number Plinth
/// made up.
pub struct Gate {
    pub engine: &'static str,
    /// Every package this engine ships, on any platform. The pair is the variant and, for a CUDA one, the minimum NVIDIA driver
    /// it starts on as (major, minor) — the package's own `min_driver` where the project publishes one, NVIDIA's
    /// CUDA minor-version-compatibility table otherwise.
    pub packages: &'static [(Backend, Option<(u32, u32)>)],
    /// The cards the binaries have kernels for, when that is narrower than the packages (Basalt: Blackwell only).
    /// Empty means every card the packages cover.
    pub cards: &'static [HwClass],
    /// Those cards in words, for the refusal.
    pub cards_label: &'static str,
}

impl Gate {
    fn candidates(&self, hw: &HardwareFacts, preferred: Backend, platform: crate::platform::HostPlatform) -> Vec<Backend> {
        match preferred {
            // Strata's CUDA 13 archive omits sm_80, while its CUDA 12 archive includes it.
            Backend::Cuda13 if self.engine == "Strata" && hw.primary_gpu().and_then(|g| g.compute_capability) == Some((8, 0)) => vec![Backend::Cuda12],
            Backend::Cuda13 => vec![Backend::Cuda13, Backend::Cuda12],
            // Strix Halo (gfx1151) is in Strata's Windows RDNA 3 archive, not the Linux one.
            Backend::HipIgpu if platform == crate::platform::HostPlatform::Linux => vec![Backend::HipIgpu],
            Backend::HipIgpu => vec![Backend::HipIgpu, Backend::HipRdna3],
            other => vec![other],
        }
    }

    /// The variant this PC would install, when the engine has a Windows package for its card.
    pub fn package(&self, hw: &HardwareFacts) -> Option<Backend> {
        self.package_for_platform(hw, crate::platform::HostPlatform::host())
    }

    /// [`Self::package`] for one platform: only the packages Plinth pins there race.
    pub fn package_for_platform(&self, hw: &HardwareFacts, platform: crate::platform::HostPlatform) -> Option<Backend> {
        if !self.cards.is_empty() && !self.cards.contains(&HwClass::of(hw)) {
            return None;
        }
        let preferred = hwclass::needed(hw).backend()?;
        self.candidates(hw, preferred, platform).into_iter().find(|&b| self.driver_matches(hw, b) && self.package_exists_for(b, platform))
    }

    /// Whether Plinth pins a package of this backend for this engine on this platform.
    fn package_exists_for(&self, backend: Backend, platform: crate::platform::HostPlatform) -> bool {
        use crate::platform::HostPlatform;
        if self.engine == "Strata" {
            return crate::assets::strata_package_for(backend, platform).is_some();
        }
        match platform {
            HostPlatform::Linux => match backend {
                Backend::Cuda12 | Backend::Cuda13 => matches!(self.engine, "PolyStrata" | "Basalt"),
                _ => false,
            },
            _ => true,
        }
    }

    pub(crate) fn supports_package(&self, hw: &HardwareFacts, backend: Backend) -> bool {
        self.supports_package_for(hw, backend, crate::platform::HostPlatform::host())
    }

    /// [`Self::supports_package`] for one platform.
    pub(crate) fn supports_package_for(&self, hw: &HardwareFacts, backend: Backend, platform: crate::platform::HostPlatform) -> bool {
        hwclass::needed(hw).backend().is_some_and(|preferred| {
            self.candidates(hw, preferred, platform).contains(&backend) && self.driver_matches(hw, backend) && self.package_exists_for(backend, platform)
        })
    }

    fn driver_matches(&self, hw: &HardwareFacts, backend: Backend) -> bool {
        self.packages.iter().find(|(p, _)| *p == backend).is_some_and(|(_, min)| match min {
            Some((major, minor)) => hw.primary_gpu().and_then(|g| g.driver_at_least(*major, *minor)) == Some(true),
            None => true,
        })
    }

    /// `Works` or `Limited` with the reasons; `Unsupported` only where the binary cannot run.
    pub fn check(&self, hw: &HardwareFacts) -> (SupportLevel, Vec<String>) {
        let (level, why, _) = self.evaluate(hw);
        (level, why)
    }

    /// [`Gate::check`] with the warnings as well. Kept as a separate name because callers that used the advisory form
    /// did so to keep an engine offered on a short memory figure; there is no such figure any more, and both forms
    /// answer the same.
    pub fn check_advisory(&self, hw: &HardwareFacts) -> (SupportLevel, Vec<String>, Vec<String>) {
        self.evaluate(hw)
    }

    fn evaluate(&self, hw: &HardwareFacts) -> (SupportLevel, Vec<String>, Vec<String>) {
        let mut why = Vec::new();
        let mut warnings = Vec::new();
        let class = HwClass::of(hw);
        let card = hw.primary_gpu().map(|g| g.name.clone()).unwrap_or_else(|| "no graphics card".into());

        // 1. The card the binaries were built for, when that is narrower than the packages.
        if !self.cards.is_empty() && !self.cards.contains(&class) {
            why.push(format!(
                "{} ships kernels only for {}; {} is {}.",
                self.engine,
                self.cards_label,
                card,
                class_label(class)
            ));
            return (SupportLevel::Unsupported, why, warnings);
        }

        // 2. Which package this card needs, and whether this engine ships one.
        match class.needed() {
            Needed::Impossible(why_not) => {
                why.push(format!("{} cannot run on this PC: {why_not}.", self.engine));
                return (SupportLevel::Unsupported, why, warnings);
            }
            Needed::Unknown(dunno) => {
                why.push(format!("{} is listed, but Plinth cannot pick its package: {dunno}.", self.engine));
                warnings.push("Choose an existing build only if it matches this card's hardware target.".into());
                return (SupportLevel::Limited, why, warnings);
            }
            Needed::One(preferred) => {
                // The package this card needs first, then the CUDA 12 one as the fallback for an NVIDIA card whose driver is
                // too old for CUDA 13 (Pascal and Volta already need CUDA 12, so only a CUDA 13 card is retried).
                let host = crate::platform::HostPlatform::host();
                let candidates = self.candidates(hw, preferred, host);
                let shipped: Vec<(Backend, Option<(u32, u32)>)> = candidates
                    .iter()
                    .filter(|b| self.package_exists_for(**b, host))
                    .filter_map(|b| self.packages.iter().find(|(p, _)| p == b).copied())
                    .collect();
                if shipped.is_empty() {
                    let have: Vec<&str> = self.packages.iter().filter(|(p, _)| self.package_exists_for(*p, host)).map(|(p, _)| p.label()).collect();
                    why.push(format!(
                        "{} ships no {} package for {} ({}); its {} packages are {}.",
                        self.engine,
                        host.word(),
                        card,
                        class_label(class),
                        host.word(),
                        if have.is_empty() { "none".to_string() } else { have.join(", ") }
                    ));
                    warnings.push(format!("llama.cpp's Vulkan build runs on this card; choose {} only if you have its package yourself.", self.engine));
                    return (SupportLevel::Limited, why, warnings);
                }
                // Keep the package preference when a driver can match it. When all shipped
                // packages are blocked by the known driver, name the least demanding compatible
                // package rather than telling the user to upgrade past a valid fallback.
                let driver_ok = |min: Option<(u32, u32)>| -> Option<bool> {
                    let (major, minor) = min?;
                    hw.primary_gpu().and_then(|g| g.driver_at_least(major, minor))
                };
                let chosen = shipped.iter().copied().find(|(_, min)| driver_ok(*min) != Some(false))
                    .unwrap_or_else(|| shipped.iter().copied().min_by_key(|(_, min)| *min).unwrap_or(shipped[0]));
                let (b, min_driver) = chosen;
                why.push(format!("{} is {}, and {} ships that {} package.", card, b.label(), self.engine, crate::platform::HostPlatform::host().word()));
                if let Some((major, minor)) = min_driver {
                    let have = hw.primary_gpu().and_then(|g| g.driver_version.clone());
                    match driver_ok(Some((major, minor))) {
                        Some(true) => why.push(format!("NVIDIA driver {} is new enough (needs {major}.{minor:02} or later).", have.unwrap_or_default())),
                        Some(false) => {
                            why.push(format!(
                                "The NVIDIA driver is {}; the CUDA runtime of {} needs {major}.{minor:02} or later. Update the driver.",
                                have.unwrap_or_default(),
                                self.engine
                            ));
                            return (SupportLevel::Unsupported, why, warnings);
                        }
                        None => {
                            why.push("The NVIDIA driver version could not be read, so this CUDA package cannot be confirmed.".into());
                            return (SupportLevel::Limited, why, warnings);
                        }
                    }
                }
            }
        }
        (SupportLevel::Works, why, warnings)
    }
}

/// A card class in words a person can match to their PC.
fn class_label(class: HwClass) -> String {
    match class {
        HwClass::Nvidia(g) => format!(
            "an NVIDIA card of compute capability {}",
            match g {
                NvidiaGen::Blackwell => "12.x (Blackwell)",
                NvidiaGen::Ada => "8.9 (Ada)",
                NvidiaGen::Ampere => "8.x (Ampere)",
                NvidiaGen::Turing => "7.5 (Turing)",
                NvidiaGen::PascalVolta => "6.x/7.0 (Pascal or Volta)",
                NvidiaGen::Other => "another generation",
                NvidiaGen::Unknown => "a generation the driver did not report",
            }
        ),
        HwClass::Amd(f) => format!("an AMD Radeon ({})", match f {
            AmdFamily::Rdna1 => "RDNA 1",
            AmdFamily::Rdna2 => "RDNA 2",
            AmdFamily::Rdna3 => "RDNA 3",
            AmdFamily::Rdna4 => "RDNA 4",
            AmdFamily::Igpu => "integrated",
            AmdFamily::Unknown => "family unknown",
        }),
        HwClass::Intel(k) => match k {
            IntelKind::Arc | IntelKind::ArcG31 => "an Intel Arc card".to_string(),
            IntelKind::Integrated => "an integrated Intel GPU".to_string(),
        },
        HwClass::Cpu => "no graphics card".to_string(),
    }
}

/// Builds a [`Support`] whose first reason is the scope sentence.
pub fn support(level: SupportLevel, scope: String, mut reasons: Vec<String>) -> Support {
    reasons.insert(0, scope);
    Support { level, reasons, warnings: Vec::new() }
}

/// Plain-language answer to "can this engine run this model on this PC?". Warnings for a model outside
/// the verified set leave the level alone: the engine is still offered and decides at start.
pub fn model_support(mut base: Support, warnings: Vec<String>) -> Support {
    if warnings.is_empty() {
        base.reasons.push(format!("This is the verified {MODEL} file set."));
    }
    base.warnings.extend(warnings);
    base
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::GgufFacts;
    use crate::hardware::{GpuFacts, GpuVendor};
    use plinth_core::msg::HasCode;
    use std::path::PathBuf;

    fn model(arch: &str, shards: Vec<PathBuf>) -> ModelFiles {
        ModelFiles {
            name: "m".into(),
            shards,
            total_bytes: 0,
            facts: GgufFacts { architecture: Some(arch.into()), ..Default::default() },
            companions: vec![],
        }
    }

    #[test]
    fn another_architecture_gets_a_warning_not_a_refusal() {
        let m = model("llama", vec![PathBuf::from("a.gguf")]);
        assert!(require_gguf("PolyStrata", &m).is_ok());
        let w = gguf_warnings("PolyStrata", &m);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("Only verified with Qwen4-35B-A3B") && w[0].contains("may not run this model"), "{}", w[0]);
        assert!(w[0].contains("\"llama\""), "{}", w[0]);
    }

    #[test]
    fn qwen4_with_other_sizes_is_offered_with_the_file_set_warning() {
        let t = tempfile::tempdir().unwrap();
        let a = t.path().join("a-00001-of-00002.gguf");
        std::fs::write(&a, b"x").unwrap();
        let m = model("qwen4exp", vec![a.clone(), a]);
        let w = gguf_warnings("Basalt", &m);
        assert!(w[0].contains("Only verified with Qwen4-35B-A3B") && w[0].contains("UD-Q4_K_XL"), "{}", w[0]);
    }

    #[test]
    fn a_strata_pack_is_refused_by_gguf_engines_and_the_file_is_named() {
        let m = model("qwen4exp", vec![PathBuf::from("x.strata")]);
        let e = require_gguf("PolyStrata", &m).unwrap_err();
        assert!(e.contains("Strata native pack") && e.contains("x.strata"), "{e}");
    }

    #[test]
    fn a_native_pack_without_its_ple_table_or_tokenizer_names_the_missing_file() {
        let t = tempfile::tempdir().unwrap();
        let pack = t.path().join("m.strata");
        std::fs::write(&pack, b"x").unwrap();
        let m = ModelFiles { name: "m".into(), shards: vec![pack.clone()], total_bytes: 1, facts: Default::default(), companions: vec![] };
        let e = native_requirement(&m).unwrap_err();
        assert_eq!(e.coded().code, plinth_core::msg::Code::StrataPleMissing, "{e}");
        assert!(e.to_string().contains("PLE") && e.to_string().contains(NATIVE_PLE.file_name()), "{e}");
        let c = e.coded();
        assert_eq!(c.params["pack_dir"], serde_json::json!(t.path().to_string_lossy()), "the error says which folder to put it in");
        assert!(c.params["searched"].as_str().is_some_and(|s| s.contains("PLE-Q4.gguf")), "and every place it looked at: {c:?}");
        // the PLE table is there, the four tokenizer files are not: the message names the folder they belong in
        let ple = t.path().join(NATIVE_PLE.file_name());
        std::fs::write(&ple, b"x").unwrap();
        let m = ModelFiles { shards: vec![pack, ple], ..m };
        let e = native_requirement(&m).unwrap_err();
        assert_eq!(e.coded().code, plinth_core::msg::Code::StrataTokenizerMissing, "{e}");
        let msg = e.to_string();
        for name in plinth_core::native::TOKENIZER_FILES {
            assert!(msg.contains(name), "the four files are listed: {msg}");
        }
        assert!(msg.contains("tokenizer"), "the folder is named: {msg}");
        let c = e.coded();
        assert!(c.params["tokenizer_dir"].as_str().is_some_and(|d| d.ends_with("tokenizer")), "{c:?}");
        assert_eq!(c.params["files"], serde_json::json!(plinth_core::native::TOKENIZER_FILES.join(", ")));
        // one of the four is there: the message names the three that are not, in the same folder
        std::fs::create_dir_all(t.path().join("tokenizer")).unwrap();
        std::fs::write(t.path().join("tokenizer").join(plinth_core::native::TOKENIZER_FILES[2]), b"{}").unwrap();
        let e = native_requirement(&m).unwrap_err();
        let only = [plinth_core::native::TOKENIZER_FILES[0], plinth_core::native::TOKENIZER_FILES[1], plinth_core::native::TOKENIZER_FILES[3]].join(", ");
        assert_eq!(e.coded().params["files"], serde_json::json!(only), "{e}");
        assert!(e.to_string().starts_with(&only), "the message opens with the files that are really missing: {e}");
    }

    #[test]
    fn native_probe_returns_support_and_refusal_code_from_one_probe() {
        let t = tempfile::tempdir().unwrap();
        let pack = t.path().join("renamed.strata");
        std::fs::write(&pack, b"x").unwrap();
        let model = ModelFiles { name: "renamed".into(), shards: vec![pack], total_bytes: 1, facts: Default::default(), companions: vec![] };
        let base = Support { level: SupportLevel::Works, reasons: vec!["base".into()], warnings: vec![] };
        NATIVE_REQUIREMENT_CALLS.with(|calls| calls.set(0));
        let (support, cause) = native_probe(&model, base);
        assert_eq!(NATIVE_REQUIREMENT_CALLS.with(|calls| calls.get()), 1, "one native_requirement read produces both values");
        assert_eq!(cause, Some(plinth_core::msg::Code::StrataPleMissing));
        assert_eq!(support.level, SupportLevel::Unsupported);
        let expected = native_requirement(&model).unwrap_err();
        assert_eq!(support.reasons, vec![expected.to_string()], "the raw reason and the coded cause come from the same refusal");
        assert_eq!(support.warnings, native_warnings(&model));

        let (_t2, main, _mtp) = native_package_fixture();
        let model = native_model(&main).unwrap();
        let base = Support { level: SupportLevel::Works, reasons: vec!["base".into()], warnings: vec![] };
        NATIVE_REQUIREMENT_CALLS.with(|calls| calls.set(0));
        let (support, cause) = native_probe(&model, base.clone());
        assert_eq!(NATIVE_REQUIREMENT_CALLS.with(|calls| calls.get()), 1);
        assert_eq!(cause, None, "a complete package has no refusal code");
        assert_eq!(support, model_support(base, native_warnings(&model)));
    }

    #[test]
    fn named_non_qwen_native_pack_reports_its_shape_not_a_missing_qwen4_companion() {
        use plinth_core::native::StrataPackShape;
        for (name, shape, label) in [
            ("Inkling-2-Mini-SQ-10-abliterated.strata", StrataPackShape::Inkling2, "Inkling 2"),
            ("Hy4-Flash-Q4.strata", StrataPackShape::Hy4, "Hy4"),
            ("Ling-3.2-Air-Q4.strata", StrataPackShape::Ling32, "Ling 3.2"),
            ("Nemochonk-Q4.strata", StrataPackShape::NemoChonk, "NemoChonk"),
            ("DeepSeek-V4.1-Strata.strata", StrataPackShape::Dsv41, "DSV41"),
        ] {
            let t = tempfile::tempdir().unwrap();
            let pack = t.path().join(name);
            std::fs::write(&pack, b"pack").unwrap();
            assert_eq!(plinth_core::native::strata_pack_shape_hint(&pack.to_string_lossy()), Some(shape));
            let model = native_model(&pack).unwrap();
            assert_eq!(model.shards, vec![pack.clone()]);
            let e = native_requirement(&model).unwrap_err();
            assert_eq!(e.coded().code, plinth_core::msg::Code::StrataShapeUnsupported, "{e}");
            assert_eq!(e.coded().params["shape"], serde_json::json!(label), "{e}");
            assert_eq!(e.coded().params["file"], serde_json::json!(name), "{e}");
            assert!(e.coded().params["missing"].as_str().is_some_and(|m| m.contains(NATIVE_PLE.file_name())), "{e}");
            assert!(e.to_string().contains(label) && e.to_string().contains("may indicate") && e.to_string().contains("if it is one"), "{e}");
        }
        // A Qwen4-named pack and an unrelated renamed pack keep the existing companion requirement.
        for name in [NATIVE_PACK.file_name(), "renamed.strata"] {
            let t = tempfile::tempdir().unwrap();
            let pack = t.path().join(name);
            std::fs::write(&pack, b"pack").unwrap();
            let e = native_requirement(&native_model(&pack).unwrap()).unwrap_err();
            assert_eq!(e.coded().code, plinth_core::msg::Code::StrataPleMissing, "{e}");
        }
        assert_eq!(plinth_core::native::strata_pack_shape_hint("SC117/Qwen4-35B-A3B-abliterated-Strata/main/model.strata"), Some(StrataPackShape::Q4Lite));
        assert_eq!(plinth_core::native::strata_pack_shape_hint("Inkling/Qwen4/renamed.strata"), None, "conflicting names fall back instead of guessing");
        // A conflicting segment must poison the whole path, not fall through to the parent segment.
        assert_eq!(plinth_core::native::strata_pack_shape_hint("Inkling/Qwen4-Inkling.strata"), None);
    }

    #[test]
    fn complete_qwen4_in_a_misleading_directory_keeps_the_success_path() {
        use plinth_core::native::StrataPackShape;
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("Inkling");
        std::fs::create_dir_all(dir.join("tokenizer")).unwrap();
        let pack = dir.join("model.strata");
        std::fs::write(&pack, b"pack").unwrap();
        std::fs::write(dir.join(NATIVE_PLE.file_name()), b"ple").unwrap();
        for name in plinth_core::native::TOKENIZER_FILES {
            std::fs::write(dir.join("tokenizer").join(name), b"tokenizer").unwrap();
        }
        assert_eq!(non_qwen4_native_shape(&pack), Some(StrataPackShape::Inkling2), "the name hint still sees the parent");
        let model = native_model(&pack).unwrap();
        assert!(native_requirement(&model).is_ok(), "complete Qwen4 companions stay accepted regardless of the parent name");
    }

    #[test]
    fn ambiguous_family_name_falls_back_to_the_existing_qwen4_missing_error() {
        use plinth_core::native::StrataPackShape;
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("Inkling");
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join("Qwen4-Inkling.strata");
        std::fs::write(&pack, b"pack").unwrap();
        assert_eq!(plinth_core::native::strata_pack_shape_hint(&pack.to_string_lossy()), None);
        assert_eq!(plinth_core::native::strata_pack_shape_hint("Inkling/Qwen4/model.strata"), None);
        assert_eq!(plinth_core::native::strata_pack_shape_hint("Qwen4-Inkling.strata"), None);
        let e = native_requirement(&native_model(&pack).unwrap()).unwrap_err();
        assert_eq!(e.coded().code, plinth_core::msg::Code::StrataPleMissing, "{e}");
        // A missing tokenizer on a clear non-Qwen4 name uses the hint only after the existing PLE check passes.
        std::fs::write(dir.join(NATIVE_PLE.file_name()), b"ple").unwrap();
        let pack = dir.join("Inkling-2-Mini.strata");
        std::fs::write(&pack, b"pack").unwrap();
        assert_eq!(plinth_core::native::strata_pack_shape_hint(&pack.to_string_lossy()), Some(StrataPackShape::Inkling2));
        let e = native_requirement(&native_model(&pack).unwrap()).unwrap_err();
        assert_eq!(e.coded().code, plinth_core::msg::Code::StrataShapeUnsupported, "{e}");
        assert!(e.coded().params["missing"].as_str().is_some_and(|m| m.contains(plinth_core::native::TOKENIZER_FILES[0])), "{e}");
    }

    /// A package root: the main pack, the PLE table in a `PLE/` folder (the reported layout), the four tokenizer files
    /// and the two companions that are not models — an `MTP/` draft layer and a `Vision.strata` picture file.
    fn native_package_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("Qwen4-35B-A3B-abliterated-Strata");
        std::fs::create_dir_all(root.join("PLE")).unwrap();
        std::fs::create_dir_all(root.join("MTP")).unwrap();
        std::fs::create_dir_all(root.join("tokenizer")).unwrap();
        let main = root.join(plinth_core::native::PACK);
        std::fs::write(&main, b"the pack").unwrap();
        std::fs::write(root.join("PLE").join(NATIVE_PLE.file_name()), b"the ple table").unwrap();
        std::fs::write(root.join(plinth_core::native::VISION_PACK), b"the picture file").unwrap();
        let mtp = root.join("MTP").join("Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata");
        std::fs::write(&mtp, b"a 0.38 GB draft layer").unwrap();
        for name in plinth_core::native::TOKENIZER_FILES {
            std::fs::write(root.join("tokenizer").join(name), format!("tokenizer file {name}")).unwrap();
        }
        (t, main, mtp)
    }

    /// Issue #75: the MTP draft layer selected as the model prepares the main pack beside it, with the companions
    /// resolved from the package root — the draft layer's own folder has no PLE table and no `tokenizer/`.
    #[test]
    fn the_mtp_draft_layer_selected_as_the_model_prepares_the_main_pack_beside_it() {
        let (_t, main, mtp) = native_package_fixture();
        let pkg = native_package(&mtp).unwrap();
        assert_eq!(pkg.selected, mtp, "the selection is remembered ...");
        assert_eq!(pkg.pack, main, "... but the main pack is what Plinth prepares");
        assert!(pkg.redirected());
        assert_eq!(pkg.selected_role, plinth_core::native::PackRole::Draft);
        assert_eq!(pkg.root, main.parent().unwrap());
        assert_eq!(pkg.ple.as_deref(), Some(pkg.root.join("PLE").join(NATIVE_PLE.file_name()).as_path()), "the table in PLE/ is found from the root");
        assert!(pkg.missing_tokenizer().is_empty());
        let model = native_model(&mtp).unwrap();
        assert_eq!(model.shards[0], main);
        assert_eq!(model.shards.len(), 2);
        assert_eq!(model.companions.len(), 4);
        assert_eq!(model.companions[0].parent(), Some(pkg.root.join("tokenizer").as_path()));
        let expected: u64 = std::iter::once(&main)
            .chain(std::iter::once(&model.shards[1]))
            .map(|p| std::fs::metadata(p).unwrap().len())
            .chain(plinth_core::native::TOKENIZER_FILES.iter().map(|n| std::fs::metadata(model.companions[0].parent().unwrap().join(n)).unwrap().len()))
            .sum();
        assert_eq!(model.total_bytes, expected, "every file that is there counts");
        assert!(native_requirement(&model).is_ok(), "a complete package is prepared");
        // the picture file is still the pack's companion, and the model's pictures are read from the package root
        assert_eq!(native_vision(&model), Some(pkg.root.join(plinth_core::native::VISION_PACK)));
    }

    /// The package root wins over the folder of whichever file was selected: the same companion name in both places is
    /// resolved beside the main pack.
    #[test]
    fn the_main_packs_root_wins_over_the_selected_files_folder() {
        let (_t, main, mtp) = native_package_fixture();
        // a second table, beside the draft layer as well: it is never the one Plinth hands the engine
        let beside = mtp.parent().unwrap().join(NATIVE_PLE.file_name());
        std::fs::write(&beside, b"another table").unwrap();
        let pkg = native_package(&mtp).unwrap();
        let want = main.parent().unwrap().join("PLE").join(NATIVE_PLE.file_name());
        assert_eq!(pkg.ple.as_deref(), Some(want.as_path()), "the main pack's root wins: {:?}", pkg.ple_searched);
        let model = native_model(&mtp).unwrap();
        assert_eq!(model.shards[1], want);
        assert_ne!(model.shards[1], beside);
        // a selection of the main pack itself resolves the same package
        let own = native_model(&main).unwrap();
        assert_eq!(own.shards, model.shards);
        assert!(!native_package(&main).unwrap().redirected());
    }

    /// A package whose only pack is a companion is refused with the file and the folder, never prepared as a model.
    #[test]
    fn a_package_of_companions_alone_refuses_the_selection_and_names_the_folder() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("MTP");
        std::fs::create_dir_all(&dir).unwrap();
        let mtp = dir.join("Qwen4-35B-A3B-MTP-ptq-Q4_K_M.strata");
        std::fs::write(&mtp, b"draft").unwrap();
        let e = native_model(&mtp).unwrap_err();
        assert_eq!(e.coded().code, plinth_core::msg::Code::StrataSidecarOnly, "{e}");
        let c = e.coded();
        assert_eq!(c.params["kind"], serde_json::json!("MTP"));
        assert_eq!(c.params["dir"], serde_json::json!(dir.to_string_lossy()));
        // the Vision picture file alone says so too
        let vision = t.path().join(plinth_core::native::VISION_PACK);
        std::fs::write(&vision, b"pictures").unwrap();
        assert_eq!(native_package(&vision).unwrap_err().coded().code, plinth_core::msg::Code::StrataSidecarOnly);
    }

    /// The names of a package's companions are written once (`plinth_core::native`), and the pinned table agrees with them:
    /// the size and SHA-256 stay here, where the pins belong.
    #[test]
    fn the_pinned_companion_names_are_the_shared_ones() {
        for (i, pin) in NATIVE_TOKENIZER.iter().enumerate() {
            assert_eq!(pin.file_name(), plinth_core::native::TOKENIZER_FILES[i]);
            assert!(pin.name.starts_with("tokenizer/"), "the control server reads them from that folder: {}", pin.name);
        }
        assert_eq!(NATIVE_PLE.file_name(), plinth_core::native::PLE_FILES[0]);
        assert_eq!(NATIVE_PLE_Q8_0_FILE, plinth_core::native::PLE_FILES[1]);
        assert_eq!(NATIVE_PACK.file_name(), plinth_core::native::PACK);
        assert_eq!(NATIVE_VISION.file_name(), plinth_core::native::VISION_PACK);
        assert_eq!(native_ple_files(), plinth_core::native::PLE_FILES.iter().map(|n| n.to_ascii_lowercase()).collect::<Vec<_>>());
    }

    /// A package without its companion files has no identity of content to approve: the coded refusal comes before anything
    /// is hashed, so a plan cannot fail with a bare `os error 2` from a file that is not there (issue #94).
    #[test]
    fn a_package_without_its_tokenizer_files_has_no_identity_to_approve() {
        let (_t, main, _mtp) = native_package_fixture();
        let lib = crate::library::Library::new(main.parent().unwrap().join("lib"));
        std::fs::remove_dir_all(main.parent().unwrap().join("tokenizer")).unwrap();
        let model = native_model(&main).unwrap();
        assert!(model.companions.is_empty());
        let e = native_input_identity(&lib, &model).unwrap_err();
        assert_eq!(e.coded().code, plinth_core::msg::Code::StrataTokenizerMissing, "{e}");
        assert_eq!(e.coded().params["pack"], serde_json::json!(main.to_string_lossy()));
    }

    fn nv(name: &str, vram: u64, cc: (u32, u32), drv: &str) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: vram, vram_free_mib: None, compute_capability: Some(cc), driver_version: Some(drv.into()), uuid: None }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        }
    }

    fn amd(name: &str) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: name.into(), vendor: GpuVendor::Amd, vram_total_mib: 16_384, vram_free_mib: None, compute_capability: None, driver_version: None, uuid: None }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        }
    }

    const STRATA: Gate = crate::strata::GATE;

    const POLY: Gate = Gate {
        engine: "PolyStrata",
        packages: &[
            (Backend::Cuda13, Some((580, 0))),
            (Backend::HipRdna1, None),
            (Backend::HipRdna2, None),
            (Backend::HipRdna3, None),
            (Backend::HipRdna4, None),
            (Backend::HipIgpu, None),
        ],
        cards: &[],
        cards_label: "",
    };

    const BASALT: Gate = Gate {
        engine: "Basalt",
        packages: &[(Backend::Cuda13, Some((580, 0)))],
        cards: &[HwClass::Nvidia(NvidiaGen::Blackwell)],
        cards_label: "NVIDIA Blackwell cards",
    };

    #[test]
    fn the_package_this_card_needs_is_the_one_offered() {
        let cases = [
            ("RTX 5070 Ti", (12, 0), "621.40", Some(Backend::Cuda13)),
            ("RTX 4090", (8, 9), "590.10", Some(Backend::Cuda13)),
            ("RTX 3080", (8, 6), "576.02", Some(Backend::Cuda12)),
            ("RTX 2080 Ti", (7, 5), "580.88", Some(Backend::Cuda13)),
            ("Tesla V100", (7, 0), "580.88", Some(Backend::Cuda12)),
            ("Tesla P40", (6, 1), "576.02", Some(Backend::Cuda12)),
        ];
        for (name, cc, drv, want) in cases {
            assert_eq!(STRATA.package(&nv(name, 16_303, cc, drv)), want, "{name}");
            assert_eq!(STRATA.check(&nv(name, 16_303, cc, drv)).0, SupportLevel::Works, "{name}");
        }
        // PolyStrata ships no CUDA 12 package: a Pascal card is listed, with the reason, and not refused as "cannot run"
        assert_eq!(POLY.package(&nv("Tesla P40", 24_576, (6, 1), "576.02")), None);
        let (level, why, warn) = POLY.check_advisory(&nv("Tesla P40", 24_576, (6, 1), "576.02"));
        assert_eq!(level, SupportLevel::Limited, "{why:?}");
        assert!(why.join(" ").contains("ships no") && why.join(" ").contains("package for Tesla P40"), "{why:?}");
        assert!(!warn.is_empty());
    }

    #[test]
    fn a_cuda_package_needs_its_own_driver() {
        // CUDA 13 needs 580; 575 is refused with the exact sentence, not offered a package it cannot start
        assert_eq!(STRATA.check(&nv("RTX 5070 Ti", 16_303, (12, 0), "575.10")).0, SupportLevel::Unsupported);
        assert_eq!(STRATA.check(&nv("RTX 5070 Ti", 16_303, (12, 0), "580.00")).0, SupportLevel::Works);
        // a driver nobody could read is not confirmed either
        let no_driver = HardwareFacts {
            gpus: vec![GpuFacts { name: "RTX 4090".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 24_563, vram_free_mib: None, compute_capability: Some((8, 9)), driver_version: None, uuid: None }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        };
        assert_eq!(STRATA.check(&no_driver).0, SupportLevel::Limited);
        assert_eq!(STRATA.package(&no_driver), None);
        // the CUDA 12 floor is 576.02, and 576.00 is not 576.02
        assert_eq!(STRATA.check(&nv("Tesla P40", 24_576, (6, 1), "576.00")).0, SupportLevel::Unsupported);
        assert_eq!(STRATA.check(&nv("Tesla P40", 24_576, (6, 1), "576.02")).0, SupportLevel::Works);
    }

    #[test]
    fn a_blocked_driver_is_told_the_lowest_shipped_fallback_requirement() {
        let old = nv("RTX 4070", 12_288, (8, 9), "550.00");
        assert_eq!(STRATA.package(&old), None);
        let (level, why) = STRATA.check(&old);
        assert_eq!(level, SupportLevel::Unsupported);
        let why = why.join(" ");
        assert!(why.contains("576.02") && !why.contains("580.00"), "{why}");
        let cuda12 = nv("RTX 4070", 12_288, (8, 9), "576.02");
        assert_eq!(STRATA.package(&cuda12), Some(Backend::Cuda12));
        let cuda13 = nv("RTX 4070", 12_288, (8, 9), "580.00");
        assert_eq!(STRATA.package(&cuda13), Some(Backend::Cuda13));
    }

    #[test]
    fn only_what_has_no_kernel_is_refused() {
        assert_eq!(BASALT.check(&nv("RTX 5070 Ti", 16_303, (12, 0), "621.40")).0, SupportLevel::Works);
        // an Ada card has no Blackwell kernel: refused, with the card class named
        let (level, why) = BASALT.check(&nv("RTX 4090", 24_563, (8, 9), "621.40"));
        assert_eq!(level, SupportLevel::Unsupported);
        assert!(why.join(" ").contains("Blackwell"), "{why:?}");
        assert_eq!(BASALT.check(&amd("AMD Radeon RX 9070 XT")).0, SupportLevel::Unsupported);
        assert_eq!(BASALT.check(&HardwareFacts::default()).0, SupportLevel::Unsupported);
        // video memory is never a refusal: an 8 GB Blackwell card is offered, and the sizes are `fit`'s question
        assert_eq!(BASALT.check(&nv("RTX 5060", 8_187, (12, 0), "621.40")).0, SupportLevel::Works);
        assert_eq!(STRATA.check(&nv("RTX 5070 Ti", 8_187, (12, 0), "621.40")).0, SupportLevel::Works);
    }

    #[test]
    fn strata_recognizes_radeon_8065s_as_halo() {
        use crate::platform::HostPlatform;
        let gate = &crate::strata::GATE;
        for name in ["AMD Radeon 8065S Graphics", "AMD Radeon(TM) 8065s", "gfx1151"] {
            let hw = amd(name);
            assert_eq!(gate.package_for_platform(&hw, HostPlatform::Windows), Some(Backend::HipRdna3), "{name}");
            assert_eq!(gate.package_for_platform(&hw, HostPlatform::Linux), Some(Backend::HipIgpu), "{name}");
            assert!(gate.supports_package_for(&hw, Backend::HipIgpu, HostPlatform::Linux), "{name}");
            assert!(!gate.supports_package_for(&hw, Backend::HipIgpu, HostPlatform::Windows), "{name}");
        }
        for name in ["AMD Radeon(TM) Graphics", "AMD Radeon 890M", "gfx1150"] {
            assert_eq!(gate.package_for_platform(&amd(name), HostPlatform::Windows), None, "{name}");
            assert_eq!(gate.package_for_platform(&amd(name), HostPlatform::Linux), None, "{name}");
        }
        // no RDNA 3 fallback for Strix Halo on Linux
        let no_halo = Gate { engine: "Strata", packages: &[(Backend::HipRdna3, None)], cards: &[], cards_label: "" };
        assert_eq!(no_halo.package_for_platform(&amd("AMD Radeon 8060S Graphics"), HostPlatform::Linux), None);
        assert_eq!(no_halo.package_for_platform(&amd("AMD Radeon 8060S Graphics"), HostPlatform::Windows), Some(Backend::HipRdna3));
    }

    #[test]
    fn an_amd_card_gets_the_hip_package_of_its_family() {
        use crate::platform::HostPlatform;
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 9070 XT"), HostPlatform::Windows), Some(Backend::HipRdna4));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 7900 XTX"), HostPlatform::Windows), Some(Backend::HipRdna3));
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon RX 6800 XT"), HostPlatform::Windows), Some(Backend::HipRdna2));
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon RX 5700 XT"), HostPlatform::Windows), Some(Backend::HipRdna1));
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon(TM) 780M Graphics"), HostPlatform::Windows), None);
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon 8060S Graphics"), HostPlatform::Windows), Some(Backend::HipIgpu));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon 8060S Graphics"), HostPlatform::Windows), Some(Backend::HipRdna3));
        assert_eq!(STRATA.package_for_platform(&nv("A100", 40_000, (8, 0), "621.40"), HostPlatform::Windows), Some(Backend::Cuda12));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 9070 XT"), HostPlatform::Linux), Some(Backend::HipRdna4));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 7900 XTX"), HostPlatform::Linux), Some(Backend::HipRdna3));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 6800 XT"), HostPlatform::Linux), Some(Backend::HipRdna2));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 5700 XT"), HostPlatform::Linux), None);
        assert!(STRATA.supports_package_for(&amd("AMD Radeon RX 7900 XTX"), Backend::HipRdna3, HostPlatform::Linux));
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon RX 7900 XTX"), HostPlatform::Linux), None);
        assert_eq!(STRATA.package_for_platform(&nv("RTX 4070", 12_288, (8, 9), "621.40"), HostPlatform::Linux), Some(Backend::Cuda13));
        // Strata ships no RDNA 1 package: listed with the reason, not hidden and not refused as impossible
        assert_eq!(STRATA.package(&amd("AMD Radeon RX 5700 XT")), None);
        let (level, why) = STRATA.check(&amd("AMD Radeon RX 5700 XT"));
        assert_eq!(level, SupportLevel::Limited);
        assert!(why.join(" ").contains(&format!("its {} packages are", HostPlatform::host().word())), "{why:?}");
        // a Radeon whose family the name does not give: the reason says so
        let (level, why, _) = STRATA.check_advisory(&amd("AMD Radeon Pro V520"));
        assert_eq!(level, SupportLevel::Limited);
        assert!(why.join(" ").contains("cannot tell which gfx family"), "{why:?}");
    }

    #[test]
    fn an_intel_arc_gets_the_sycl_package_and_nothing_runs_on_the_processor() {
        let mut arc = HardwareFacts {
            gpus: vec![GpuFacts { name: "Intel(R) Arc(TM) B580 Graphics".into(), vendor: GpuVendor::Intel, vram_total_mib: 12_288, vram_free_mib: None, compute_capability: None, driver_version: None, uuid: None }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        };
        use crate::platform::HostPlatform;
        assert_eq!(STRATA.package_for_platform(&arc, HostPlatform::Windows), None);
        arc.gpus[0].name = "Intel Arc Pro B70 Graphics".into();
        assert_eq!(STRATA.package_for_platform(&arc, HostPlatform::Windows), Some(Backend::Sycl));
        assert_eq!(STRATA.package_for_platform(&arc, HostPlatform::Linux), None, "Linux offers no SYCL package");
        if HostPlatform::host() != HostPlatform::Linux {
            assert_eq!(STRATA.check(&arc).0, SupportLevel::Works);
        } else {
            assert_eq!(STRATA.check(&arc).0, SupportLevel::Limited, "on Linux an Arc card gets the reason, not a SYCL package");
        }
        assert_eq!(POLY.package(&arc), None);
        assert_eq!(POLY.check(&arc).0, SupportLevel::Limited);
        assert_eq!(STRATA.check(&HardwareFacts::default()).0, SupportLevel::Unsupported);
    }
}
