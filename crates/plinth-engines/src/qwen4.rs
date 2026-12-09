//! What the Strata, PolyStrata and Basalt adapters were verified with.
//!
//! These three engines were proven only on one model family: Qwen4-35B-A3B from SC117 (the
//! "abliterated" release), on one PC (RTX 5070 Ti with 16 GB video memory, 32 GB RAM). This module
//! pins the exact files (name, size, SHA-256 as published on the Hugging Face repositories, copied
//! from the prototype's `manifest.json`) and turns "this is some other model" into a plain-language
//! answer instead of a crash inside the engine.

use std::path::Path;

use plinth_core::fingerprint::SourceInput;

use crate::hardware::HardwareFacts;
use crate::hwclass::{self, AmdFamily, HwClass, IntelKind, Needed, NvidiaGen};
use crate::library::Library;
use crate::model_digest;
use crate::types::{Backend, InputIdentity, ModelFiles, PrepPlan, Support, SupportLevel};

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
    name: "Qwen4-35B-A3B-Compact-abliterated.strata",
    size: 11_489_329_152,
    sha256: "38360e9a979b538e88f13b9225b635a2db817d5f8a2db7a6fbdb3d6922cb4e3b",
};
pub const NATIVE_PLE: Pinned = Pinned {
    name: "Qwen4-35B-A3B-PLE-Q4.gguf",
    size: 11_520_226_288,
    sha256: "2d98fe1c307fa80497dfc5e10ac47afddee0154a210f420431fe51831cda2c60",
};
/// The Q8_0 per-layer embedding table of the Balanced pack. It has no pinned digest here (nothing downloads it by
/// name yet), but the Hub layout must still know it is a companion table and not a model.
pub const NATIVE_PLE_Q8_0_FILE: &str = "Qwen4-35B-A3B-PLE-Q8_0.gguf";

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
    name: "Qwen4-35B-A3B-Vision.strata",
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
/// `qwen4exp.context_length` of the pinned files: the length the model was trained for, read from the GGUF header of
/// SC117's files (and the value the hub catalog snapshot records for them). A native `.basalt` pack has no GGUF header,
/// so the pack's own facts carry this pinned value instead of leaving the length unknown (issue #72).
pub const PINNED_CONTEXT_LENGTH: u64 = 262144;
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

/// The identity of the model's input files as they are now, from the digests Plinth already has (no file is read): `hashed` when
/// every part has one, else a preview of path, size and modification time per part.
pub fn input_identity(lib: &Library, model: &ModelFiles) -> InputIdentity {
    let parts = shard_identities(lib, model);
    let hashed = parts.iter().all(|(_, _, h)| *h);
    let joined = parts.iter().map(|(role, id, _)| format!("{role}={id}")).collect::<Vec<_>>().join("\n");
    InputIdentity { id: plinth_core::hash::sha256_bytes(joined.as_bytes()), hashed }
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
    check_identity(plan, || Ok(input_identity(lib, &plan.model)))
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

/// Makes a preview plan executable: reads each part that has no digest once (with progress), plans again so that the derived
/// folder, the sizes and the steps are those of the files as they are now, and returns the plan with the identity of their
/// content. The approved write cap stays.
pub fn resolve_plan(lib: &Library, plan: PrepPlan, replan: impl Fn(&ModelFiles, &crate::types::LaunchOptions) -> crate::Result<PrepPlan>, sink: &dyn crate::adapter::Progress) -> crate::Result<PrepPlan> {
    resolve_content(lib, &plan.model, sink)?;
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

/// Validates a caller-chosen PLE file (issue #62): it must exist and really hold the tensor
/// Strata reads. Returns the file, or a coded refusal naming what is wrong with it — a file
/// without the tensor is never passed on as `--ple-gguf`.
pub fn validate_ple_file(path: &Path) -> crate::Result<std::path::PathBuf> {
    let mut params = serde_json::Map::new();
    params.insert("model".into(), path.to_string_lossy().into_owned().into());
    params.insert("tensor".into(), PLE_TENSOR.into());
    params.insert("file".into(), path.to_string_lossy().into_owned().into());
    params.insert("renamed".into(), String::new().into());
    if !path.is_file() {
        params.insert("file".into(), path.to_string_lossy().into_owned().into());
        return Err(crate::Error::refused(
            plinth_core::msg::Code::StrataNoPleSource,
            format!("The chosen PLE file {} does not exist or is not a file. Choose the GGUF file that holds {} (--ple-gguf), or use another engine for this model.", path.display(), PLE_TENSOR),
            params,
        ));
    }
    if !crate::gguf::has_tensor(path, PLE_TENSOR) {
        params.insert("file".into(), path.to_string_lossy().into_owned().into());
        return Err(crate::Error::refused(
            plinth_core::msg::Code::StrataNoPleSource,
            format!("{} holds no {} tensor, so Strata cannot read its per-layer token table from it. Choose a GGUF file that really contains that tensor (--ple-gguf), or use another engine for this model.", path.display(), PLE_TENSOR),
            params,
        ));
    }
    Ok(path.to_path_buf())
}

/// The GGUF file that holds the PLE table of a GGUF model: what the Strata GGUF route passes as `--ple-gguf`.
///
/// The PLE source comes first: a shard that holds the tensor, else the caller's chosen file
/// ([`validate_ple_file`], issue #62) when one is given, else the coded refusal. A chosen file
/// that does not hold the tensor is refused, never silently replaced by a shard guess.
///
/// What the pinned engine says (`strata.exe --help`, 0.1.77): `--ple-gguf PATH` is the n-gram/PLE shard, "the model's shard that
/// holds per_layer_token_embd.weight", and without it the first layer's PLE is silently skipped, which changes every number. It
/// takes a GGUF file by tensor name, not a second part by number, so a single file that holds the tensor is passed as it is, and
/// of a multi-part set the part whose header lists the tensor is passed (the second part of the verified set). The converted
/// trunk leaves the table out (`qwen4_split_gguf.py`), so it always comes from the original file.
///
/// A set none of whose files holds the tensor has no PLE source: that is an error that names the file expected, returned before
/// anything is converted.
pub fn gguf_ple_source(model: &ModelFiles) -> crate::Result<std::path::PathBuf> {
    gguf_ple_source_with(model, None)
}

/// [`gguf_ple_source`] with the caller's chosen PLE file (issue #62): a shard that holds the
/// tensor wins; otherwise the chosen file, validated by [`validate_ple_file`]; otherwise the
/// coded refusal that names where the table usually is and that another engine can be used.
pub fn gguf_ple_source_with(model: &ModelFiles, chosen: Option<&Path>) -> crate::Result<std::path::PathBuf> {
    if let Some(p) = model.shards.iter().find(|p| crate::gguf::read_facts(p).is_ok_and(|f| f.has_per_layer_token_embd)) {
        return Ok(p.clone());
    }
    if let Some(p) = chosen {
        return validate_ple_file(p);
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

/// What the Strata native route cannot do at all: `Err` names the missing file. The control server
/// reads the pack, the PLE table next to it and the four tokenizer files.
pub fn native_requirement(model: &ModelFiles) -> Result<(), String> {
    let Some(pack) = model.shards.first() else {
        return Err("The Strata native route needs a .strata pack file, and this model has none.".into());
    };
    if !is_strata_native(pack) {
        return Err(format!("The Strata native route needs a .strata pack file, and {} is not one.", pack.display()));
    }
    let dir = pack.parent().unwrap_or(Path::new("."));
    let ple = native_ple(model);
    if !ple.is_file() {
        return Err(format!("{} is missing: the Strata native route reads the PLE table next to the pack ({}, {}).", ple.display(), NATIVE_PLE.file_name(), mib(NATIVE_PLE.size)));
    }
    for pin in NATIVE_TOKENIZER.iter() {
        let want = pin.file_name();
        if !model.companions.iter().any(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()) == Some(want)) {
            return Err(format!(
                "{} is missing: the Strata control server reads the four tokenizer files of the pack (tokenizer/{want}).",
                dir.join("tokenizer").join(want).display()
            ));
        }
    }
    Ok(())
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
    for (p, pin) in model.companions.iter().zip(NATIVE_TOKENIZER.iter()) {
        if p.file_name().and_then(|n| n.to_str()) != Some(pin.file_name()) || std::fs::metadata(p).map(|m| m.len()).ok() != Some(pin.size) {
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

/// Where the tokenizer files of a native pack are expected: `<pack folder>/tokenizer/`.
pub fn native_model(pack: &Path) -> crate::Result<ModelFiles> {
    use crate::error::IoContext;
    let dir = pack.parent().unwrap_or(Path::new("."));
    let ple = dir.join(NATIVE_PLE.file_name());
    let facts = crate::gguf::read_facts(&ple)?;
    let pack_len = std::fs::metadata(pack).at(pack)?.len();
    let ple_len = std::fs::metadata(&ple).at(&ple)?.len();
    Ok(ModelFiles {
        name: pack.file_stem().and_then(|s| s.to_str()).unwrap_or("strata-model").to_string(),
        shards: vec![pack.to_path_buf(), ple],
        total_bytes: pack_len + ple_len,
        facts,
        companions: NATIVE_TOKENIZER.iter().map(|p| dir.join("tokenizer").join(p.file_name())).collect(),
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
    /// Every Windows package this engine ships. The pair is the variant and, for a CUDA one, the minimum NVIDIA driver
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
    fn candidates(&self, hw: &HardwareFacts, preferred: Backend) -> Vec<Backend> {
        match preferred {
            // Strata's CUDA 13 archive omits sm_80, while its CUDA 12 archive includes it.
            Backend::Cuda13 if self.engine == "Strata" && hw.primary_gpu().and_then(|g| g.compute_capability) == Some((8, 0)) => vec![Backend::Cuda12],
            Backend::Cuda13 => vec![Backend::Cuda13, Backend::Cuda12],
            // Strix Halo (gfx1151) also appears in Strata's Windows RDNA 3 archive.
            Backend::HipIgpu => vec![Backend::HipIgpu, Backend::HipRdna3],
            other => vec![other],
        }
    }

    /// The variant this PC would install, when the engine has a Windows package for its card.
    pub fn package(&self, hw: &HardwareFacts) -> Option<Backend> {
        self.package_for_platform(hw, crate::platform::HostPlatform::host())
    }

    /// [`Self::package`] for one platform: on Linux only the packages Plinth pins there race
    /// (Strata's CUDA pair, PolyStrata's CUDA 13, Basalt's CUDA 13); an AMD or Intel card there
    /// gets no package and the probe says why instead of offering a HIP/SYCL guess.
    pub fn package_for_platform(&self, hw: &HardwareFacts, platform: crate::platform::HostPlatform) -> Option<Backend> {
        if !self.cards.is_empty() && !self.cards.contains(&HwClass::of(hw)) {
            return None;
        }
        let preferred = hwclass::needed(hw).backend()?;
        self.candidates(hw, preferred).into_iter().find(|&b| self.driver_matches(hw, b) && self.package_exists_for(b, platform))
    }

    /// Whether Plinth pins a package of this backend for this engine on this platform.
    fn package_exists_for(&self, backend: Backend, platform: crate::platform::HostPlatform) -> bool {
        use crate::platform::HostPlatform;
        match platform {
            HostPlatform::Linux => match backend {
                Backend::Cuda12 | Backend::Cuda13 => matches!(self.engine, "Strata" | "PolyStrata" | "Basalt"),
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
            self.candidates(hw, preferred).contains(&backend) && self.driver_matches(hw, backend) && self.package_exists_for(backend, platform)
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
                let candidates = self.candidates(hw, preferred);
                let shipped: Vec<(Backend, Option<(u32, u32)>)> = candidates
                    .iter()
                    .filter(|b| self.package_exists_for(**b, crate::platform::HostPlatform::host()))
                    .filter_map(|b| self.packages.iter().find(|(p, _)| p == b).copied())
                    .collect();
                if shipped.is_empty() {
                    let have: Vec<&str> = self.packages.iter().map(|(p, _)| p.label()).collect();
                    why.push(format!(
                        "{} ships no {} package for {} ({}); its Linux packages are CUDA 12 and CUDA 13 only.",
                        self.engine,
                        crate::platform::HostPlatform::host().word(),
                        card,
                        class_label(class)
                    ));
                    let _ = have;
                    warnings.push(format!("llama.cpp's Vulkan build runs on this card; choose {} only if you have its package yourself.", self.engine));
                    return (SupportLevel::Limited, why, warnings);
                }
                // The first shipped package whose driver floor the card meets wins; if none meets it, the first one is named
                // with what it needs, because that build cannot start.
                let driver_ok = |min: Option<(u32, u32)>| -> Option<bool> {
                    let (major, minor) = min?;
                    hw.primary_gpu().and_then(|g| g.driver_at_least(major, minor))
                };
                let chosen = shipped.iter().find(|(_, min)| driver_ok(*min) != Some(false)).copied().unwrap_or(shipped[0]);
                let (b, min_driver) = chosen;
                why.push(format!("{} is {}, and {} ships that {} package.", card, b.label(), self.engine, crate::platform::HostPlatform::host().word()));
                if let Some((major, minor)) = min_driver {
                    let have = hw.primary_gpu().and_then(|g| g.driver_version.clone());
                    match driver_ok(Some((major, minor))) {
                        Some(true) => why.push(format!("NVIDIA driver {} is new enough (needs {major}.{minor} or later).", have.unwrap_or_default())),
                        Some(false) => {
                            why.push(format!(
                                "The NVIDIA driver is {}; the CUDA runtime of {} needs {major}.{minor} or later. Update the driver.",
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
        assert!(e.contains("PLE") && e.contains(NATIVE_PLE.file_name()), "{e}");
        let ple = t.path().join(NATIVE_PLE.file_name());
        std::fs::write(&ple, b"x").unwrap();
        let m = ModelFiles { shards: vec![pack, ple], ..m };
        let e = native_requirement(&m).unwrap_err();
        assert!(e.contains("tokenizer/") && e.contains("is missing"), "{e}");
    }

    fn nv(name: &str, vram: u64, cc: (u32, u32), drv: &str) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: vram, vram_free_mib: None, compute_capability: Some(cc), driver_version: Some(drv.into()) }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        }
    }

    fn amd(name: &str) -> HardwareFacts {
        HardwareFacts {
            gpus: vec![GpuFacts { name: name.into(), vendor: GpuVendor::Amd, vram_total_mib: 16_384, vram_free_mib: None, compute_capability: None, driver_version: None }],
            ram_total_bytes: 32 << 30,
            ram_free_bytes: None,
        }
    }

    const STRATA: Gate = Gate {
        engine: "Strata",
        packages: &[
            (Backend::Cuda13, Some((580, 0))),
            (Backend::Cuda12, Some((576, 2))),
            (Backend::HipRdna2, None),
            (Backend::HipRdna3, None),
            (Backend::HipRdna4, None),
            (Backend::Sycl, None),
        ],
        cards: &[],
        cards_label: "",
    };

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
            gpus: vec![GpuFacts { name: "RTX 4090".into(), vendor: GpuVendor::Nvidia, vram_total_mib: 24_563, vram_free_mib: None, compute_capability: Some((8, 9)), driver_version: None }],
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
    fn an_amd_card_gets_the_hip_package_of_its_family() {
        // The Windows catalog is pinned: on Linux no HIP package races at all.
        use crate::platform::HostPlatform;
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 9070 XT"), HostPlatform::Windows), Some(Backend::HipRdna4));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 7900 XTX"), HostPlatform::Windows), Some(Backend::HipRdna3));
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon RX 6800 XT"), HostPlatform::Windows), Some(Backend::HipRdna2));
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon RX 5700 XT"), HostPlatform::Windows), Some(Backend::HipRdna1));
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon(TM) 780M Graphics"), HostPlatform::Windows), None);
        assert_eq!(POLY.package_for_platform(&amd("AMD Radeon 8060S Graphics"), HostPlatform::Windows), Some(Backend::HipIgpu));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon 8060S Graphics"), HostPlatform::Windows), Some(Backend::HipRdna3));
        assert_eq!(STRATA.package_for_platform(&nv("A100", 40_000, (8, 0), "621.40"), HostPlatform::Windows), Some(Backend::Cuda12));
        assert_eq!(STRATA.package_for_platform(&amd("AMD Radeon RX 9070 XT"), HostPlatform::Linux), None, "Linux offers no HIP package");
        assert_eq!(STRATA.package_for_platform(&nv("RTX 4070", 12_288, (8, 9), "621.40"), HostPlatform::Linux), Some(Backend::Cuda13));
        // Strata ships no RDNA 1 package: listed with the reason, not hidden and not refused as impossible
        assert_eq!(STRATA.package(&amd("AMD Radeon RX 5700 XT")), None);
        assert_eq!(STRATA.check(&amd("AMD Radeon RX 5700 XT")).0, SupportLevel::Limited);
        // a Radeon whose family the name does not give: the reason says so
        let (level, why, _) = STRATA.check_advisory(&amd("AMD Radeon Pro V520"));
        assert_eq!(level, SupportLevel::Limited);
        assert!(why.join(" ").contains("cannot tell which gfx family"), "{why:?}");
    }

    #[test]
    fn an_intel_arc_gets_the_sycl_package_and_nothing_runs_on_the_processor() {
        let mut arc = HardwareFacts {
            gpus: vec![GpuFacts { name: "Intel(R) Arc(TM) B580 Graphics".into(), vendor: GpuVendor::Intel, vram_total_mib: 12_288, vram_free_mib: None, compute_capability: None, driver_version: None }],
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
