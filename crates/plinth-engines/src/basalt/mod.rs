//! Basalt adapter. `basalt.exe serve --config <run folder>/basalt_config.json` loads a `.basalt`
//! pack that the Basalt converter made from the two UD-Q4_K_XL GGUF shards of Qwen4-35B-A3B (SC117),
//! the only file set these readings cover. The official v0.7.1 release is the build Plinth installs
//! and updates to, but it refuses the pack that v0.6.2 made with the SC117 Qwen4 converter (`the layer count is not whole groups
//! of 4) although the file format version in the header is 2 for both. A pack therefore belongs to the Basalt version that made it:
//! the stamp records that version, the converter files and the preparation flags, and a build uses only a pack whose stamp names the
//! build's own version ([BasaltAdapter::pack_inputs]).
//!
//! There is no gate: the adapter plans and runs like the others. A model outside the verified
//! file set is planned with a warning and the engine decides. The pack takes minutes to convert, so
//! it can also be adopted from an earlier build and stamped ([`BasaltAdapter::adopt_pack`]); this
//! adapter does not build Basalt from source.
//!
//! Pictures are a **converter** input, not a launch input: Basalt reads the vision projector from the
//! `vision/mmproj` section of its own pack, so the projector (`mmproj-*.gguf`, see [`crate::vision::resolve`])
//! is given to `convert.py` (`--mmproj <file>`, instead of `--no-vision`) and its content is part of the
//! pack's identity: a pack made with the tower is another pack. At start the run config only says
//! `"vision": "dynamic"` (the engine's own encoder, no sidecar program and no video memory at rest).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use plinth_core::fingerprint::{Inputs, SourceInput, Status};
use plinth_core::hash::sha256_file;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::adapter::{EngineAdapter, Progress};
use crate::control;
use crate::convert::{self, Accept, Job, NativeStep, Step};
use crate::download::Downloader;
use crate::install;
use crate::derived::{self, AdoptReport, OutFile, Ready};
use crate::engine_build::{self, BuildMeta, LinkItem};
use crate::error::{Error, Result};
use crate::hardware::HardwareFacts;
use crate::hwclass::{HwClass, NvidiaGen};
use crate::kvsupport;
use crate::library::Library;
use crate::model_digest;
use crate::native_step;
use crate::qwen4::{self, Gate, GGUF_SHARDS};

pub mod bridge;
pub mod mtp;
pub mod native_pack;
pub mod notice;
pub mod official;
pub mod pack_meta;
pub mod requant;
use crate::supervisor::free_port;
use crate::types::*;

const WHAT: &str = "the UD-Q4_K_XL GGUF files converted to a .basalt pack";
pub(crate) const GATE: Gate = Gate {
    engine: "Basalt",
    // The official v0.7.1 Windows archive is one CUDA 13 build, and `docs/platforms.md` says the main card is always
    // sm_120 (sm_121 on Arm64); every other path and architecture is Blackwell-only.
    packages: &[(Backend::Cuda13, Some((580, 0)))],
    cards: &[HwClass::Nvidia(NvidiaGen::Blackwell)],
    cards_label: "NVIDIA Blackwell cards (compute capability 12.x: RTX 50, RTX PRO Blackwell, DGX Spark)",
};

pub const VERSION: &str = "v0.6.2";
pub const COMMIT: &str = "5772b8e84038064f86d54643faea5e9a91197cc3";
pub const EXE_SHA256: &str = "0604d8dcfee097aaad5fb2ec50314d21fec29ab12cf2c6997c9f4ef54af6e2c7";
pub const EXE_SIZE: u64 = 207_360_512;
const KIND: &str = "pack";
/// Name of the pack file made by the conversion, and the model name stored inside it.
pub const PACK_NAME: &str = "qwen4-35b-a3b-ud-q4-k-xl.basalt";
const PACK_ALIAS: &str = "qwen4-35b-a3b-ud-q4-k-xl";
/// Size of the pack the verified conversion makes.
pub const PACK_BYTES: u64 = 36_880_329_671;
/// What the drafter adds to the pack (`mtp/dense` with the hyper-connection matrices as BF16, `mtp/experts`, the index, the vocabulary
/// and the hc8 copies of the drafter's matrices), and the draft vocabulary file of the drafter step.
const MTP_SECTIONS_BYTES: u64 = 330_000_000;
const MTP_VOCAB_BYTES: u64 = 424_224;
/// `convert.py --verify` reports "located N" for the tensors it matched; 754 is what the verified pack gives (the split families
/// are covered by the split check). It is a floor for the verified file set only: any other file is accepted by what its own
/// GGUF holds, see [`convert::pack_report_accepted`].
const MIN_LOCATED_TENSORS: u32 = 754;

/// The least number of located tensors the verifier must report for this model: 754 only when the content of its files is proven to
/// be the verified set ([`qwen4::SetState::Verified`], by SHA-256), 0 for every other file, including files that only have the
/// verified sizes (those are accepted by what their own GGUF holds).
pub(crate) fn located_floor(lib: &Library, model: &ModelFiles) -> u32 {
    if crate::write_estimate::basalt_pack_bytes(lib, model).exact {
        MIN_LOCATED_TENSORS
    } else {
        0
    }
}

/// Whether a tensor name is one of the fused families that the pack stores as two halves (`verify_split.py` checks them).
fn is_split_family(name: &str) -> bool {
    name.strip_prefix("blk.").and_then(|r| r.split_once('.')).map(|(_, r)| r.trim_end_matches(".weight")).is_some_and(|f| convert::SPLIT_FAMILIES.contains(&f))
}

/// How many tensors of the model file are fused split families: the most the pack verifier may report as nowhere in the pack.
/// A file whose tensor directory cannot be read counts none, so the verifier's report has to account for every tensor.
fn split_family_tensors(shards: &[PathBuf]) -> u32 {
    shard_tables(shards).map(|ts| ts.iter().flat_map(|t| &t.tensors).filter(|e| is_split_family(&e.name)).count() as u32).unwrap_or(0)
}

/// The names of the split tensors of every part, read by Plinth's own reader (`None` when a directory cannot be read). The split
/// check compares this list with what it found in the parts it read, so a part it did not read cannot go unnoticed.
fn split_family_names(shards: &[PathBuf]) -> Option<Vec<String>> {
    let tables = shard_tables(shards).ok()?;
    let mut names: Vec<String> = tables.iter().flat_map(|t| &t.tensors).filter(|e| is_split_family(&e.name)).map(|e| e.name.clone()).collect();
    names.sort();
    Some(names)
}
/// Equivalence check of the four split tensors (the prototype's `basalt-verify-split.py`).
const VERIFY_SPLIT_PY: &str = include_str!("verify_split.py");

/// The version of the rules a pack is accepted by: what `Accept::PackReport` and `Accept::SplitChecked` require of the verifier's report
/// and the split check's report. 1 was the first six names of the verifier and the first part only; 2 is every part, every split tensor
/// listed and reconciled with the verifier's report. Raise it whenever those rules change. The code of `verify_split.py` is part of
/// the rule too ([`verify_rule_id`]), so a changed checker also makes older packs and markers check again.
const VERIFY_RULE_VERSION: u32 = 2;

/// The rule a Basalt pack is accepted by now, as a stamp and a step marker record it.
pub fn verify_rule_id() -> String {
    let code = plinth_core::hash::sha256_bytes(VERIFY_SPLIT_PY.replace("\r\n", "\n").as_bytes());
    format!("basalt-verify-{VERIFY_RULE_VERSION}+{}", &code[..12])
}

/// Whether the finished pack in `dir` was accepted under the rule in force (a pack stamped before the rule existed was not).
pub fn pack_verified(dir: &Path) -> bool {
    convert::stamped_verify_rule(dir).as_deref() == Some(verify_rule_id().as_str())
}
/// Plinth's trunk adapter (`sitecustomize.py` of the convert and verify steps): it runs the pinned `convert.py` unchanged and
/// presents the GGUF with the trunk layers only (the file's next-token block is hidden), because Basalt v0.7.0 refuses a layer count
/// that is not whole groups. Its hash is part of the pack's identity.
pub const TRUNK_ADAPTER_PY: &str = include_str!("trunk_adapter.py");
/// The `convert.py` of the SC117 / PR #1258 converter (v0.6.2). It makes packs that v0.7.0 refuses, so a v0.7.0 build is never given
/// a conversion with it (see [`BasaltAdapter::pack_inputs`]).
const V062_CONVERT_PY_SHA256: &str = "80dfadd92ada6087d2ae4303c5a8456e01344533a575cfbee9e32b07a9bc894c";

/// The converter's own flags for a pack without pictures, and the ones every pack gets. The converter of v0.7.0 has no
/// `--no-draft`: it adds a drafter only when given a `--mtp-source`, so the plain GGUF conversion needs no flag for it.
fn text_only_flags(version: &str) -> Vec<String> {
    let flags: &[&str] = if has_parallel_key(version) { &["--no-draft", "--compat-bf16"] } else { &["--compat-bf16"] };
    flags.iter().map(|s| s.to_string()).collect()
}

/// What the converter is told about the model's pictures: `--mmproj <file>` when the pack is converted with the vision tower,
/// else `--no-vision`. `convert.py` refuses a run with neither (`--mmproj is required unless --no-vision`).
fn vision_flags(projector: Option<&Path>) -> Vec<String> {
    match projector {
        Some(p) => vec!["--mmproj".to_string(), p.to_string_lossy().into_owned()],
        None => vec!["--no-vision".to_string()],
    }
}

/// The conversion settings of a build's pack as its stamp records them: the same list [`vision_flags`] gives the converter,
/// with the projector named by the flag only. Its content is a source of the identity ([`BasaltAdapter::pack_inputs_for`]), so a
/// pack converted with the tower is another pack, and a projector moved to another folder (same bytes) is still the same pack.
fn prep_flags_for(version: &str, with_vision: bool) -> Vec<String> {
    let mut flags = vec![if with_vision { "--mmproj".to_string() } else { "--no-vision".to_string() }];
    flags.extend(text_only_flags(version));
    flags
}

/// The pack's size cost of the vision tower: the projector file itself (its GGUF is what the pack's `vision/mmproj` section
/// holds; the model card's BF16 tower is about 0.9 GB). `0` when the pack is converted without pictures.
fn tower_bytes(projector: Option<&Path>) -> u64 {
    projector.and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len())
}

/// Whether this start's pack is the one converted with the vision tower: the plan pinned the projector it showed in
/// `LaunchOptions.mmproj` (an explicit choice, never "look again"), and the pack the start uses is the pack that identity names.
fn vision_on(opts: &LaunchOptions) -> bool {
    matches!(opts.mmproj, Some(MmprojChoice::File(_)))
}

/// What a start of a **native** `.basalt` pack writes into the run config's `vision` key, and the sentence that says why.
///
/// A native pack is used as it is — Plinth does not convert it — so pictures come from the pack's own `vision/mmproj`
/// section (`pack_meta::vision_tower`), never from the extension and never from a projector file beside it. The
/// person's own choice is on top of that fact (issue #282):
///
/// * turned off — the key is left out whatever the pack holds;
/// * a projector chosen by hand — a manual attempt: it asks the engine for pictures, and the engine decides;
/// * otherwise the pack's own table decides, and a pack nobody could read asks for nothing rather than guessing.
///
/// `choice` is the person's setting (`None` = automatic).
pub(crate) fn native_vision_written(pack: &Path, choice: Option<&MmprojChoice>) -> (bool, String) {
    use pack_meta::{VisionTower, VISION_SECTION};
    if matches!(choice, Some(MmprojChoice::Off)) {
        return (false, "you turned pictures off for this model, so the run config says nothing about `vision` and Basalt's own default (off) applies: this pack runs text only.".to_string());
    }
    let asked = matches!(choice, Some(MmprojChoice::File(_)));
    match pack_meta::vision_tower(pack) {
        VisionTower::Tower { size } => (
            true,
            format!("the pack's own section table names a `{VISION_SECTION}` section of {size} bytes, so the run config sets \"vision\": \"dynamic\" and Basalt reads the tower from the pack itself (its own encoder, no separate program, and no video memory at rest)."),
        ),
        VisionTower::NoTower if asked => (
            true,
            format!("the pack's own section table has no `{VISION_SECTION}` section, but you asked for pictures yourself, so the run config sets \"vision\": \"dynamic\" and Basalt decides at load (this pack has no tower for it to read)."),
        ),
        VisionTower::NoTower => (
            false,
            format!("the pack's own section table has no `{VISION_SECTION}` section, so the run config says nothing about `vision` and Basalt's own default (off) applies: this pack runs text only."),
        ),
        VisionTower::Unknown if asked => (
            true,
            "Plinth could not read this pack's section table, so it cannot tell whether the pack holds the vision tower; you asked for pictures yourself, so the run config sets \"vision\": \"dynamic\" and Basalt decides at load.".to_string(),
        ),
        VisionTower::Unknown => (
            false,
            "Plinth could not read this pack's section table, so it cannot tell whether the pack holds the vision tower; the run config says nothing about `vision` and Basalt's own default (off) applies.".to_string(),
        ),
    }
}

/// The projector of a plan that is being carried out: the file the plan pinned, which has to be there still. A projector that was
/// there when the plan was approved and is gone now would turn the same approval into a text-only pack, converted again for
/// nobody, so it is a refusal.
fn checked_projector(plan: &PrepPlan) -> Result<Option<PathBuf>> {
    let pairing = crate::vision::resolve(plan.model.first(), plan.options.mmproj.as_ref());
    if let Some(MmprojChoice::File(p)) = &plan.options.mmproj {
        if pairing.file.is_none() {
            return Err(Error::Unsupported(format!(
                "The vision projector {} that this plan was approved for is gone ({}), so the pack would be converted without the vision tower. Put the file back and plan again. Nothing was converted.",
                p.display(),
                if pairing.warnings.is_empty() { "it cannot be read".to_string() } else { pairing.warnings.join(" ") }
            )));
        }
    }
    Ok(pairing.file)
}

/// The plan's one line about pictures, the way the reader engines have one ([`crate::vision::VisionDecision::sentence`]): what
/// this pack does with them, what that costs, and that a pack made before is converted again.
fn vision_sentence(pairing: &crate::vision::Vision) -> String {
    match &pairing.file {
        Some(p) => {
            let name = p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
            let gb = model_digest::gb(tower_bytes(Some(p)));
            format!(
                "Images are on: the pack is converted with the vision tower {name} ({gb}), so the pack gets about {gb} bigger, and a pack Plinth converted before is converted again (it was made without the tower), which takes about an hour. Basalt reads the tower from the pack itself (\"vision\": \"dynamic\": its own encoder, no separate program, and no video memory at rest)."
            )
        }
        None => match pairing.source {
            crate::vision::VisionSource::Off => "Images are off: you turned them off for this model, so the pack is converted without the vision tower (--no-vision) and this model runs text only on Basalt.".to_string(),
            crate::vision::VisionSource::Override => "Images are off: the vision projector you chose cannot be used (see the warning), so the pack is converted without the vision tower (--no-vision) and this model runs text only on Basalt.".to_string(),
            _ => "Images are off: no vision projector (mmproj) is next to this model, so the pack is converted without the vision tower (--no-vision) and this model runs text only on Basalt.".to_string(),
        },
    }
}
/// Builds from v0.7.0 on refuse a qwen4exp model whose layer count is not a whole number of groups of its full-attention interval
/// (`the layer count is not whole groups of 4`, `src/models/qwen4exp/meta.hpp`). Older builds do not look at it.
pub fn needs_whole_groups(version: &str) -> bool {
    !has_parallel_key(version)
}

/// The layer count of a model file that the build cannot take, and the group size it has to be a multiple of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayerGroups {
    pub layers: u64,
    pub group: u64,
}

/// Whether the trunk adapter ([`TRUNK_ADAPTER_PY`]) makes the model file with these header facts takeable by Basalt `version`: the
/// build needs whole groups, the file is a qwen4exp with next-token layers, its layer count is not whole groups and the trunk
/// (layers minus next-token layers) is. The adapter does the same test on the file itself.
pub fn trunk_adapter_for(version: &str, facts: &crate::gguf::GgufFacts) -> bool {
    if !needs_whole_groups(version) || facts.architecture.as_deref() != Some("qwen4exp") {
        return false;
    }
    let (Some(layers), Some(nextn), Some(group)) = (facts.block_count, facts.nextn_predict_layers, facts.full_attention_interval) else { return false };
    nextn > 0 && group > 0 && nextn < layers && layers % group != 0 && (layers - nextn) % group == 0
}

/// Whether the pinned files need Plinth's requantize step for Basalt `version`: the engine refuses the Q6_K downs of layers 16 to 39 at
/// start, and the Q5_K downs of layers 0 to 15 are re-encoded too unless the model asks to leave them (see [`requant`]). This is the
/// answer for the pinned file set as its defaults are (no `plinth.model.json` choice), which is what the stamps of existing libraries
/// were made with.
pub fn requant_for_pinned(version: &str) -> bool {
    let trunk = trunk_layers(version, &pinned_facts());
    requant::table_for(version).is_some_and(|t| {
        qwen4::pinned_expert_types().iter().any(|&(l, g, u, d)| {
            trunk.is_none_or(|trunk| l < trunk) && matches!(t.decide(g, u, d, requant::DEFAULT_DOWN_CHOICE), requant::LayerFix::DownTo(_))
        })
    })
}

/// What happens to the Q5_K down experts of this model file when Basalt converts it: its own setting in `plinth.model.json`
/// (`basalt_down_experts`), else [`requant::DEFAULT_DOWN_CHOICE`]. A file whose settings cannot be read uses the default: the setting
/// decides how good the pack is, not whether the model can run, so it never refuses anything.
pub fn down_choice_of(model: &ModelFiles) -> requant::DownChoice {
    let Some(first) = model.shards.first() else { return requant::DEFAULT_DOWN_CHOICE };
    let (Some(dir), Some(file)) = (first.parent(), first.file_name().and_then(|n| n.to_str())) else { return requant::DEFAULT_DOWN_CHOICE };
    crate::modelmeta::read_dir_entries(dir).get(file).and_then(|e| e.as_ref().ok()).and_then(|m| m.basalt_down_experts).unwrap_or_default()
}

/// The layers of a model file that the pack keeps, when the trunk adapter hides the next-token layers: the model's block count minus
/// `nextn_predict_layers`. `None` when every layer is part of the pack.
pub fn trunk_layers(version: &str, facts: &crate::gguf::GgufFacts) -> Option<u64> {
    trunk_adapter_for(version, facts).then(|| facts.block_count?.checked_sub(facts.nextn_predict_layers?))?
}

/// The Basalt builds whose converter interface for a drafter is the one this step was written against: v0.7.2 and v0.7.3
/// add no option and remove or rename none (`tools/convert/convert.py` still takes `--mtp-source` and `--draft-vocab` and
/// writes `mtp/dense`, `mtp/dense.index`, `mtp/experts`, `mtp/experts.layout`; `model_sections.py` still declares
/// `MTP_H, MTP_FF, MTP_NE`; the state document still offers `--drafter mtp` for Qwen4). Listing a build here is not a claim
/// that the step was run on it: that is [`mtp::for_build`], and [`MtpChoice::On`] is what asks for the step on the others.
pub const MTP_DRAFTER_BUILDS: &[&str] = &["v0.7.1", "v0.7.2", "v0.7.3"];

/// What the person's model setting (`basalt_mtp` in `plinth.model.json`) says about the drafter step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MtpChoice {
    /// Plinth's own choice: the step on the build it was proven for, and a note that says why a build with the same
    /// interface does not get it unless the person asks (with how to ask).
    #[default]
    Auto,
    /// Never make a drafter: the pack is built without one, and the plan says the person asked for that.
    Off,
    /// Ask for the drafter explicitly: the step runs on every build, measured here or not, with the plan saying which build it
    /// was measured on and that the engine's load is the engine's own answer. The build's version is not a gate: the installed
    /// converter is read for the options and sections the step needs ([`mtp_converter_can_draft`]), and a converter that does
    /// not show them stops the conversion with that concrete reason instead of dropping the drafter that was asked for.
    On,
}

impl MtpChoice {
    /// The word the model setting holds.
    pub fn as_str(self) -> &'static str {
        match self {
            MtpChoice::Auto => "auto",
            MtpChoice::Off => "off",
            MtpChoice::On => "on",
        }
    }
}
/// Whether this build's converter interface can make a pack with a drafter at all (see [`MTP_DRAFTER_BUILDS`]).
pub fn mtp_takes_drafter(version: &str) -> bool {
    MTP_DRAFTER_BUILDS.contains(&version)
}

/// Why the converter in `conv` cannot write the drafter this step produces, or `Ok(())` when it can. The installed files
/// are read, never the build's version: the step needs the converter's own `--mtp-source`/`--draft-vocab` options and the
/// `mtp/dense` and `mtp/experts` sections it writes, and the trunk adapter needs the `model_sections.py` constants it sets
/// to this model's widths. A converter that does not show them is refused before anything is converted.
pub fn mtp_converter_can_draft(conv: &Path) -> Result<()> {
    let read = |name: &str| -> Result<String> {
        let path = conv.join(name);
        std::fs::read_to_string(&path).map_err(|e| Error::Unsupported(format!("Basalt's MTP drafter step needs {name} in the converter folder {}, and it cannot be read: {e}. Nothing was converted.", conv.display())))
    };
    let convert = read("convert.py")?;
    let sections = read("model_sections.py")?;
    let mut missing: Vec<String> = Vec::new();
    for flag in ["--mtp-source", "--draft-vocab"] {
        if !convert.contains(flag) {
            missing.push(format!("`{flag}` in convert.py"));
        }
    }
    for section in ["mtp/dense", "mtp/experts"] {
        if !convert.contains(section) {
            missing.push(format!("the `{section}` section in convert.py"));
        }
    }
    if !sections.contains("MTP_H") || !sections.contains("MTP_FF") || !sections.contains("MTP_NE") {
        missing.push("the MTP_H, MTP_FF and MTP_NE widths in model_sections.py".into());
    }
    if missing.is_empty() {
        return Ok(());
    }
    Err(Error::Unsupported(format!(
        "The Basalt converter in {} cannot write the MTP drafter this model asks for ({} is missing), so Plinth did not convert anything. Use a converter from this build's own release that supports the drafter, or set `basalt_mtp` back to \"auto\" in the model's plinth.model.json to make the pack without one.",
        conv.display(),
        missing.join(", ")
    )))
}

/// The missing-vocabulary failure is raised inside the fingerprinted MTP source ([`mtp::code_digest`] hashes
/// `mtp.rs` before its tests). Its bytes and message stay exactly as released so existing MTP pack identities do not
/// change; this outer boundary rewrites only the user-visible guidance for builds other than the pinned v0.7.1 release.
fn accurate_mtp_step_error(build_version: &str, error: Error) -> Error {
    match error {
        Error::Unsupported(text) if build_version != crate::assets::BASALT_RELEASE_VERSION && text.contains("The Basalt converter folder has no draft vocabulary (") => {
            let old = "Install the converter component again: plinth engine install --engine basalt --only basalt-converter-071.";
            let accurate = "Put the draft vocabulary file that comes with this build's converter release in the converter folder.";
            if text.contains(old) {
                Error::Unsupported(text.replace(old, accurate))
            } else {
                Error::Unsupported(text)
            }
        }
        other => other,
    }
}

/// What the model's own settings say about the drafter step (`basalt_mtp` in `plinth.model.json`): `auto` (absent), `off`
/// or `on`. A file whose settings cannot be read uses `auto`: the setting decides whether the pack gets a drafter, never
/// whether the model can be converted.
pub fn mtp_choice_of(model: &ModelFiles) -> MtpChoice {
    let Some(first) = model.shards.first() else { return MtpChoice::Auto };
    let (Some(dir), Some(file)) = (first.parent(), first.file_name().and_then(|n| n.to_str())) else { return MtpChoice::Auto };
    crate::modelmeta::read_dir_entries(dir).get(file).and_then(|e| e.as_ref().ok()).and_then(|m| m.basalt_mtp).unwrap_or_default()
}

/// The next-token layer of the model file that the drafter step ([`mtp`]) reads for Basalt `version` and the person's
/// [`MtpChoice`]: the layer index, or none.
///
/// * `Auto`: the step on the build it was proven for ([`mtp::for_build`]), none on the others (the plan says why, and how
///   to ask);
/// * `Off`: never;
/// * `On`: on every build, measured or not. The converter interface is checked from the installed converter files before the
///   step runs ([`mtp_converter_can_draft`]), and whether the build loads the pack is the engine's own answer at start; a
///   file without the next-token layer gets the header fact in the plan instead of a refusal.
///
/// None of these reads a model file; a file without the next-token layer has no layer whatever the choice, which the plan
/// says in its own words.
pub fn mtp_layer_for(version: &str, facts: &crate::gguf::GgufFacts, choice: MtpChoice) -> std::result::Result<Option<u64>, String> {
    let layer = (facts.architecture.as_deref() == Some("qwen4exp"))
        .then(|| facts.block_count.zip(facts.nextn_predict_layers))
        .flatten()
        .and_then(|(blocks, nextn)| mtp::layer_of(blocks, nextn));
    match (choice, layer) {
        (MtpChoice::Off, _) => Ok(None),
        // An explicit request is the person's: the step is planned on any build, and the installed converter's own files are
        // the interface check (a version list is not evidence about the converter in front of Plinth).
        (MtpChoice::On, Some(layer)) => Ok(Some(layer)),
        (MtpChoice::On, None) => Ok(None),
        (MtpChoice::Auto, Some(layer)) if mtp::for_build(version) => Ok(Some(layer)),
        (MtpChoice::Auto, _) => Ok(None),
    }
}

/// Whether the pinned files get the drafter step for Basalt `version` and the person's choice ([`mtp_layer_for`]).
pub fn mtp_for_pinned(version: &str, choice: MtpChoice) -> Result<bool> {
    mtp_layer_for(version, &pinned_facts(), choice).map(|l| l.is_some()).map_err(|why| Error::Unsupported(why))
}

/// The tensor directories of the model's shards, for the requantize plan.
pub(crate) fn shard_tables(shards: &[PathBuf]) -> Result<Vec<crate::gguf::TensorTable>> {
    shards.iter().map(|p| crate::gguf::read_tensor_table(p)).collect()
}

/// The requantize plan of this model for Basalt `version`: the tensors to re-encode (none for a build without the check). A file
/// whose expert types the step cannot fix is refused in plain words.
pub fn requant_plan(version: &str, shards: &[PathBuf], trunk: Option<u64>, choice: requant::DownChoice) -> Result<requant::Plan> {
    if requant::table_for(version).is_none() {
        return Ok(requant::Plan::default());
    }
    requant::plan(version, &shard_tables(shards)?, trunk, choice).map_err(|why| Error::Unsupported(format!("Basalt {} cannot run this model file and Plinth cannot make it runnable: {why}.", version.trim_start_matches('v'))))
}

/// The same plan for a model outside the verified set: a layer the step cannot fix is reported as a warning and
/// the tensor is left as it is. The engine decides at load; nothing is refused before the conversion.
pub fn requant_plan_lenient(version: &str, shards: &[PathBuf], trunk: Option<u64>, choice: requant::DownChoice) -> (requant::Plan, Option<String>) {
    match requant_plan(version, shards, trunk, choice) {
        Ok(p) => (p, None),
        Err(e) => (
            requant::Plan::default(),
            Some(format!("{} Plinth leaves the expert tensors as they are and the engine decides at start.", e)),
        ),
    }
}

/// What this build's conversion of this model does: the trunk adapter, the requantize step for the down experts the device-planned
/// MoE tail cannot read, the MTP drafter, and the warnings to show before the user agrees. A step that cannot be planned for this
/// file is left out with a warning; only a file the converter cannot read at all is an error.
fn pack_decisions(version: &str, model: &ModelFiles) -> Result<(bool, requant::Plan, Option<mtp::Plan>, Vec<String>)> {
    let mut warnings = qwen4::gguf_warnings("Basalt", model);
    if !version_shape_known(version) {
        warnings.push(format!(
            "Plinth cannot tell which converter and config shape Basalt {version} takes (its version cannot be compared with v0.7.0), so it converts as it would for v0.7.0 and later: no `--no-draft` for the converter, and whole layer groups. If this build is older than v0.7.0 the engine says so in its own words; nothing is changed by Plinth."
        ));
    }
    if let Some(g) = layer_groups_problem(version, &model.facts) {
        warnings.push(format!("{} Plinth converts the file anyway and the engine decides at start.", layer_groups_sentence(version, g)));
    }
    let adapter = trunk_adapter_for(version, &model.facts);
    let (rq, rq_warning) = requant_plan_lenient(version, &model.shards, trunk_layers(version, &model.facts), down_choice_of(model));
    warnings.extend(rq_warning);
    let choice = mtp_choice_of(model);
    // What the file's own header says about a next-token layer: the drafter step needs it, and a person who asked for one
    // gets the reason in the plan when this file has none, instead of a pack that quietly lacks it.
    let nextn_layer = (model.facts.architecture.as_deref() == Some("qwen4exp"))
        .then(|| model.facts.block_count.zip(model.facts.nextn_predict_layers))
        .flatten()
        .and_then(|(blocks, nextn)| mtp::layer_of(blocks, nextn));
    let mtp = match mtp_layer_for(version, &model.facts, choice) {
        Ok(Some(layer)) if adapter => match mtp::plan(&shard_tables(&model.shards)?, layer) {
            Ok(p) => {
                if !mtp::for_build(version) {
                    // An explicit request on a build the step was not measured on: made, and said plainly. The converter's own
                    // options and sections are checked before the step runs (see `pack_job`), and the engine's load of the
                    // pack is the engine's own answer; nothing here claims this build was measured or that its converter was
                    // read from its source.
                    warnings.push(format!(
                        "You asked for the MTP drafter (`basalt_mtp: \"on\"`), and Plinth writes it for Basalt {version} too. The drafter step was run and its pack loaded on Basalt {} only; Plinth checks the installed converter for the `--mtp-source`/`--draft-vocab` options and the `mtp/*` sections before the step runs, and whether Basalt {version} loads the pack is the engine's own answer at start.",
                        mtp::BUILD
                    ));
                }
                Some(p)
            }
            Err(why) => {
                warnings.push(format!("Plinth cannot make the MTP drafter from this file ({why}); the pack is made without one."));
                None
            }
        },
        Ok(Some(_)) => {
            warnings.push("This file needs no trunk adapter, so the MTP drafter is left out; the pack is made without one.".into());
            None
        }
        Ok(None) => {
            match choice {
                // the person's own refusal is written as theirs, not as a capability of the file
                MtpChoice::Off => {
                    if nextn_layer.is_some() {
                        warnings.push(format!(
                            "You turned the MTP drafter off for this model (`basalt_mtp: \"off\"`), so the pack is made without one. This model file has a next-token layer (blk.{}), and the pack stays the smaller one; set `basalt_mtp` to \"auto\" if the pack should have one.",
                            nextn_layer.unwrap_or_default()
                        ));
                    }
                }
                // an explicit request that the file cannot satisfy is said, with the header fact that decides it
                MtpChoice::On => {
                    warnings.push(format!(
                        "You asked for the MTP drafter (`basalt_mtp: \"on\"`), but this model file has no next-token layer to take it from (its header asks for {} next-token layer(s) after {} blocks), so the pack is made without one.",
                        model.facts.nextn_predict_layers.unwrap_or(0),
                        model.facts.block_count.unwrap_or(0)
                    ));
                }
                // Plinth's own default: the step on the build it was proven for, and the reason a build with the same
                // interface does not get it unless the person asks. A pack made without a drafter is never a silent loss.
                MtpChoice::Auto => {
                    if let Some(layer) = nextn_layer {
                        if mtp_takes_drafter(version) {
                            warnings.push(format!(
                                "This model file has a next-token layer (blk.{layer}), but Plinth's MTP drafter step was run and its pack loaded on Basalt {} only, so this pack is made without a drafter. Basalt {version} has the same converter interface for one (no option removed or renamed, checked from the source), so an explicit `basalt_mtp: \"on\"` in this model's plinth.model.json asks for it; Plinth then reads the installed converter before the step runs. Plinth does not claim this build was measured.",
                                mtp::BUILD
                            ));
                        } else {
                            warnings.push(format!(
                                "This model file has a next-token layer (blk.{layer}), but Plinth's MTP drafter step is proven for Basalt {} only and {version} is not a build whose drafter interface Plinth has checked, so the pack is made without a drafter. Plinth does not know whether {version} takes one.",
                                mtp::BUILD
                            ));
                        }
                    }
                }
            }
            None
        }
        // An explicit request for a build that Plinth has not checked: refused, before anything is converted, rather
        // than a pack that lacks the drafter the person asked for.
        Err(why) => return Err(Error::Unsupported(why)),
    };
    Ok((adapter, rq, mtp, warnings))
}

/// Whether Basalt `version` refuses the model file with these header facts for its layer count, even with the trunk adapter. Only
/// the header is read (it is in `facts` already); nothing is hashed or converted.
pub fn layer_groups_problem(version: &str, facts: &crate::gguf::GgufFacts) -> Option<LayerGroups> {
    if !needs_whole_groups(version) || facts.architecture.as_deref() != Some("qwen4exp") || trunk_adapter_for(version, facts) {
        return None;
    }
    let layers = facts.block_count?;
    let group = facts.full_attention_interval.unwrap_or(qwen4::PINNED_ATTENTION_INTERVAL).max(1);
    (layers % group != 0).then_some(LayerGroups { layers, group })
}

/// The header facts of the pinned GGUF files, which every stamp and every update card is about.
fn pinned_facts() -> crate::gguf::GgufFacts {
    crate::gguf::GgufFacts {
        architecture: Some("qwen4exp".into()),
        block_count: Some(qwen4::PINNED_BLOCK_COUNT),
        full_attention_interval: Some(qwen4::PINNED_ATTENTION_INTERVAL),
        nextn_predict_layers: Some(qwen4::PINNED_NEXTN_LAYERS),
        ..Default::default()
    }
}

/// [`layer_groups_problem`] for the pinned GGUF files (none: the trunk adapter makes them 40 layers for v0.7.0 and later).
pub fn pinned_layer_groups_problem(version: &str) -> Option<LayerGroups> {
    layer_groups_problem(version, &pinned_facts())
}

/// The plain sentence for a file the build probably cannot take. It is a warning, never a refusal: the file is
/// converted anyway and the engine decides at start (its own error, if any, is shown by the host).
/// [`layer_groups_refusal`] keeps the coded form for callers that still need one; nothing in the run path raises it.
pub fn layer_groups_sentence(version: &str, g: LayerGroups) -> String {
    format!(
        "This model file has {} layers. Basalt {} needs a number of layers that is a multiple of {}, so it cannot run this file, and converting the file again would not change that. Use Basalt 0.6.2 or the official Basalt pack of this model.",
        g.layers,
        version.trim_start_matches('v'),
        g.group
    )
}

/// The coded form of [`layer_groups_sentence`], kept for the message catalog and older callers. The adapter no
/// longer raises it: a layer count that is not whole groups is warned about and converted anyway, and Basalt's own
/// error at load is the refusal the user sees.
pub fn layer_groups_refusal(version: &str, g: LayerGroups) -> Error {
    let mut params = serde_json::Map::new();
    params.insert("version".into(), version.trim_start_matches('v').into());
    params.insert("layers".into(), g.layers.into());
    params.insert("group".into(), g.group.into());
    Error::refused(plinth_core::msg::Code::BasaltLayersNotGroups, layer_groups_sentence(version, g), params)
}

/// The digest of the code in `text` (a source file of this module): the file's own bytes up to its tests. Part of the pack
/// identity ([`requant::code_digest`], [`mtp::code_digest`], [`crate::gguf::code_digest`]).
///
/// The bytes are the bytes: a checkout whose files end in CRLF and one whose files end in LF give two digests of the same
/// code. That is not normalised here, and must not be: a pack stamped by a released build carries the digest of the
/// checkout that build was made from, and a rule that normalised line endings now would make every such pack stale
/// without a line of conversion code having changed (issue #279 review). The `replace` that once stood here was a no-op
/// (a newline replaced by the same newline); it is gone, and the digests it produced are the ones this still produces.
pub(crate) fn source_digest(text: &str) -> String {
    let code = text.split("\n#[cfg(test)]").next().unwrap_or(text);
    plinth_core::hash::sha256_bytes(code.as_bytes())
}

/// The digests of Plinth's own conversion code that a pack's identity names.
struct CodeDigests {
    requant: String,
    mtp: String,
    /// The GGUF reader (`gguf.rs`) both steps plan with: the tensor table it reads decides where a tensor's bytes start and what
    /// type it is, so a change there can change the pack they make.
    gguf: String,
}

impl CodeDigests {
    fn current() -> Self {
        Self { requant: requant::code_digest().to_string(), mtp: mtp::code_digest().to_string(), gguf: crate::gguf::code_digest().to_string() }
    }
}

/// The converter files whose hashes are part of the pack's identity.
pub const CONVERTER_FILES: [&str; 15] = [
    "convert.py",
    "model_sections.py",
    "qwen4moe_spec.py",
    "model_file.py",
    "gguf_reader.py",
    "ggufq.py",
    "hc8.py",
    "tokenizer.py",
    "verify_pack.py",
    "qwen-community-license-1.0.txt",
    "arch/__init__.py",
    "arch/qwen4exp.py",
    "arch/deepseek41.py",
    "arch/hy4flash.py",
    "arch/glm5next.py",
];
const CUDA_DLLS: [&str; 4] = ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll", "nvblas64_13.dll"];

/// Records where a build's CUDA 13 runtime is and exactly which of [`CUDA_DLLS`] were found there, and returns the names that
/// are absent from that folder (issue #124).
///
/// The build's own folders are offered first (its `runtime\` and the executable's own `bin\`), then the runtime Plinth
/// installed; the folder with the most of the four wins, so a complete folder of the person's is never beaten by a partial
/// one. A partial set is accepted: three of the four DLLs is a build the engine can start (its own folder proves that), and
/// naming the fourth is what a person needs, so one absent name no longer drops the whole runtime record.
fn record_runtime(components: &mut BTreeMap<String, PathBuf>, candidates: Vec<PathBuf>) -> Vec<String> {
    let mut best: Option<(PathBuf, Vec<&'static str>)> = None;
    for dir in candidates {
        let found: Vec<&'static str> = CUDA_DLLS.iter().copied().filter(|n| dir.join(n).is_file()).collect();
        if found.is_empty() {
            continue;
        }
        if best.as_ref().is_none_or(|(_, b)| found.len() > b.len()) {
            best = Some((dir, found));
        }
    }
    let Some((dir, found)) = best else { return CUDA_DLLS.map(str::to_string).to_vec() };
    for name in &found {
        components.insert(format!("{}{name}", engine_build::RUNTIME_DLL_KEY), dir.join(name));
    }
    components.insert("runtime_dir".into(), dir);
    CUDA_DLLS.iter().filter(|n| !found.contains(n)).map(|n| n.to_string()).collect()
}

/// The sentence a scan shows for the CUDA 13 libraries a folder does not have: each one by name, and the folder it belongs in
/// (the executable's own, which is where Windows' loader looks first). `None` when nothing is absent.
fn missing_runtime_sentence(exe: &Path, absent: &[String]) -> Option<String> {
    if absent.is_empty() {
        return None;
    }
    let dir = exe.parent().map(|p| p.display().to_string()).unwrap_or_default();
    let them = if absent.len() == 1 { "it" } else { "them" };
    Some(format!(
        "CUDA 13 runtime libraries not in {dir} beside {}: {}. Basalt loads them from that folder, so put {them} there (or install all four with `plinth engine install --engine basalt --only basalt-cuda`) and import the folder again.",
        exe.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        absent.join(", ")
    ))
}

pub struct BasaltAdapter {
    library: Library,
    scan_dirs: Vec<(PathBuf, String)>,
    python: Option<PathBuf>,
    converter: Option<PathBuf>,
    downloader: Option<std::sync::Arc<dyn Downloader>>,
    /// Mirrors for the assets an install fetches; the shipped default until a caller with settings hands its list over.
    mirrors: crate::mirrors::EngineMirrors,
}

/// Is `root` (the folder holding `BUILD-RECEIPT.json` and `src/bin/basalt.exe`) the pinned build?
fn detect_build(root: &Path) -> Option<()> {
    let r: Value = serde_json::from_slice(&std::fs::read(root.join("BUILD-RECEIPT.json")).ok()?).ok()?;
    if r.get("version")?.as_str()? != VERSION || r.get("commit")?.as_str()? != COMMIT {
        return None;
    }
    let exe = root.join("src").join("bin").join("basalt.exe");
    if std::fs::metadata(&exe).ok()?.len() != EXE_SIZE || r.pointer("/binary/sha256")?.as_str()? != EXE_SHA256 {
        return None;
    }
    let (sha, _) = sha256_file(&exe).ok()?;
    (sha == EXE_SHA256).then_some(())
}

fn serve_ok(root: &Path) -> bool {
    let s = root.join("src");
    s.join("serve").join("__init__.py").is_file()
        && s.join("tools").join("model_file.py").is_file()
        && s.join("tools").join("gguf_reader.py").is_file()
        && s.join("data").join("profiles").join("qwen4exp-41x256.prof").is_file()
}

/// The official release zip's `basalt.exe` (windows-x64), by version: size and SHA-256, from the release assets
/// Plinth pins for the version it installs (v0.7.1) and from the v0.7.2 release asset digest. A folder build is
/// recognised by this table alone (issue #61); a build Plinth downloads itself still goes through the pinned asset
/// check in `install`, which is unchanged.
///
/// This table is not the only route any more: a release that has no row here is recognised through the install records
/// of the library ([`BasaltAdapter::detect_release_by_record`]), which is what lets a later official release Plinth has
/// itself installed from a checksum it trusts be recognised and imported without a new row being written by hand.
pub(crate) const RELEASE_EXE_PINS: &[(&str, u64, &str)] = &[
    ("v0.7.1", 272_913_920, "225294f893ab8b0832cd577948dd83bdd53524c8cb2ddf338ae844a332cc6450"),
    ("v0.7.2", 202_115_072, "71fb1cacb1106b264a4e7ad4c278a5b95b65fc199853b71de4109a8769ec307a"),
];

/// Test-only pin for a fixture exe: lets the layout tests exercise the positive route without a 200 MB stand-in.
/// Compiled out of release builds, so a shipped scan recognises only the releases above.
#[cfg(test)]
pub(crate) const FIXTURE_EXE: &[u8] = b"fixture-exe-v0.7.2";
#[cfg(test)]
pub(crate) const FIXTURE_PIN: (&str, u64, &str) = ("v0.7.2", 18, "dfa2f921067333603849fe79b99923ae5a6450cf7b71a6a82ecd3941f6ffdd67");

/// What an official-release folder says, when it is recognised.
struct ReleaseFolder {
    version: String,
    recognition: String,
}

/// The files an official release folder has beside its executable: the serve tree, the tool the converter imports and the Qwen4
/// profile the release ships. Every recognition route requires exactly these.
fn release_layout_ok(root: &Path) -> bool {
    root.join("serve").join("__init__.py").is_file()
        && root.join("tools").join("model_file.py").is_file()
        && root.join("data").join("profiles").join("qwen4exp-40x256.prof").is_file()
}

/// `v0.7.2`: the shape `basalt --version` answers and the one every version comparison in this crate reads
/// ([`crate::update::issues::compare_versions`], [`version_shape_known`]). A version that is not this shape is never the
/// version of a recognised folder, whichever route recognised it.
fn is_release_version(v: &str) -> bool {
    v.starts_with('v') && v.len() >= 4 && v[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
}

/// The shape of a release tag the update chain itself accepts (`crate::update::converter::valid_tag`): `v` and three
/// numbers. A version recorded by an install that is not this shape cannot have come from that chain, so it never
/// becomes the version of a folder.
fn is_release_tag(v: &str) -> bool {
    v.strip_prefix('v').is_some_and(|rest| rest.split('.').count() == 3 && rest.split('.').all(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())))
}

/// Where the checksums of an installed build came from, in the words the recognition sentence uses.
fn checksum_source_words(trust: crate::update::ChecksumTrust) -> &'static str {
    match trust {
        crate::update::ChecksumTrust::Pinned => "a checksum pinned in Plinth",
        crate::update::ChecksumTrust::SignedManifest => "the signed engine list",
        crate::update::ChecksumTrust::GithubOfficial => "the checksum api.github.com publishes",
        _ => "a checksum Plinth does not trust",
    }
}

/// Recognises an unpacked official Basalt release (issue #61): `<root>/bin/basalt.exe` whose size and SHA-256 are
/// exactly a pinned release exe, beside the serve tree, `tools/model_file.py` and the Qwen4 profile the release
/// ships. The version comes from the pin the exe matches, never from a folder name. The scan adds its second witness
/// (`basalt --version`, see `scan_release`); this is the on-disk half, used by tests with fixture exes.
#[cfg(test)]
fn detect_release_at(root: &Path, exe: &Path) -> Option<ReleaseFolder> {
    detect_release_with(root, exe, RELEASE_EXE_PINS)
}

fn detect_release_with(root: &Path, exe: &Path, pins: &[(&str, u64, &str)]) -> Option<ReleaseFolder> {
    let (version, _size, sha) = pins.iter().find(|(_, s, _)| std::fs::metadata(exe).map(|m| m.len()).ok() == Some(*s))?;
    let (got, _) = sha256_file(exe).ok()?;
    if got != *sha {
        return None;
    }
    if !release_layout_ok(root) {
        return None;
    }
    Some(ReleaseFolder {
        version: version.to_string(),
        recognition: format!("official Basalt {version} release: basalt.exe SHA-256 matches the pinned release exe ({sha})"),
    })
}

/// `basalt --version` (for example `v0.7.2`): the release folder's second witness. `None` when the exe will not answer.
fn basalt_version_of(exe: &Path) -> Option<String> {
    use std::process::{Command, Stdio};
    let mut cmd = Command::new(exe);
    cmd.arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() < std::time::Duration::from_secs(15) => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let mut text = String::new();
    use std::io::Read as _;
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut text);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut text);
    }
    let v = text.trim().lines().next()?.trim().to_string();
    // `v0.7.2` exactly: a banner with more words is not a version answer.
    is_release_version(&v).then_some(v)
}

/// What checking a Basalt build's Python environment against the build's own `uv.lock` found.
///
/// Older releases (v0.7.x and earlier) ship `requirements.txt` and no `uv.lock`: nothing is checked for them, exactly as before.
/// From v0.8.0 on, `basalt serve` checks the interpreter it chooses against the project dependencies in `uv.lock` before it
/// starts; this runs the same lock-file package check for the interpreter Plinth's launch would give it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ServePythonEnv {
    /// The build has no `uv.lock` (an older release), so there is no locked environment to check.
    NotApplicable,
    /// The selected interpreter has every dependency at the version `uv.lock` pins.
    Ready { python: PathBuf, packages: usize },
    /// The environment is missing packages, has another version, or could not be checked.
    Problem { detail: String },
}

/// The lock-file check run by the build's interpreter: the same Python version rule (`MIN_PYTHON = (3, 12)`,
/// checked before reading `uv.lock`) and project-dependency selection and wording as the official v0.8.0
/// `serve/doctor.py`, using only the standard library so a bare interpreter gets a clear result.
const SERVE_ENV_CHECK_PY: &str = r##"
import json, sys
MIN_PYTHON = (3, 12)
if sys.version_info[:2] < MIN_PYTHON:
    print(json.dumps({
        "python": sys.executable,
        "python_too_old": ".".join(str(v) for v in sys.version_info[:3]),
        "needs_python": ".".join(str(v) for v in MIN_PYTHON),
    }))
    sys.exit(3)
from pathlib import Path
root = Path(sys.argv[1])
try:
    import tomllib
    from importlib import metadata
    lock = tomllib.loads((root / "uv.lock").read_text(encoding="utf-8"))
    packages = lock.get("package", [])
    versions = {p.get("name", ""): p.get("version", "") for p in packages}
    project = next((p for p in packages if p.get("source", {}).get("virtual") == "."), None)
    if project is None:
        raise ValueError("uv.lock has no entry for the project itself")
    wanted = {d["name"]: versions.get(d["name"], "") for d in project.get("dependencies", [])}
    missing, mismatch = [], []
    for name, version in sorted(wanted.items()):
        try:
            have = metadata.version(name)
        except metadata.PackageNotFoundError:
            have = None
        if have is None:
            missing.append(name)
        elif version and have != version:
            mismatch.append(f"{name} {have} (uv.lock: {version})")
    print(json.dumps({"python": sys.executable, "wanted": len(wanted), "missing": missing, "mismatch": mismatch}))
    sys.exit(0 if not missing and not mismatch else 3)
except Exception as error:
    print(json.dumps({"python": sys.executable, "error": str(error)}))
    sys.exit(4)
"##;

/// The folder where the build's own `uv.lock` and `pyproject.toml` sit: the executable's grandparent
/// (`<root>/bin/basalt.exe` for a downloaded or hardlinked build, and the real source folder for a
/// cross-volume referenced build whose library folder holds only `engine.json`).
pub(crate) fn serve_root(build: &InstalledBuild) -> PathBuf {
    build
        .server_exe
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| build.root.clone())
}

/// Resolve a path from the calling directory, so a relative `--library` (or a relative build root kept in
/// memory before the child process changes its working directory) means the same folder to every step.
pub(crate) fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| std::env::current_dir().map(|cwd| cwd.join(path)).unwrap_or_else(|_| path.to_path_buf()))
    }
}

/// Why the isolated recovery folder could not be prepared. Every case names the exact path (and the OS error for an
/// I/O failure), so the caller reports what happened instead of claiming the project files were placed.
#[derive(Debug)]
pub(crate) enum PrepareIsolatedEnvError {
    NotADirectory { path: PathBuf, kind: &'static str },
    NotRegularFile { path: PathBuf, kind: &'static str },
    Inspect { path: PathBuf, source: std::io::Error },
    CreateDir { path: PathBuf, source: std::io::Error },
    MissingProjectFile { path: PathBuf, reason: &'static str },
    Copy { from: PathBuf, to: PathBuf, source: std::io::Error },
}

fn entry_kind(meta: &std::fs::Metadata) -> &'static str {
    let t = meta.file_type();
    if t.is_symlink() {
        "a link"
    } else if t.is_dir() {
        "a folder"
    } else if t.is_file() {
        "a regular file"
    } else {
        "a special file"
    }
}

impl std::fmt::Display for PrepareIsolatedEnvError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrepareIsolatedEnvError::NotADirectory { path, kind } => {
                write!(f, "{} already exists and is not a folder ({kind}); Plinth left it unchanged", path.display())
            }
            PrepareIsolatedEnvError::NotRegularFile { path, kind } => {
                write!(f, "{} already exists and is not a regular file ({kind}); Plinth left it unchanged", path.display())
            }
            PrepareIsolatedEnvError::Inspect { path, source } => write!(f, "could not inspect {}: {source}", path.display()),
            PrepareIsolatedEnvError::CreateDir { path, source } => {
                write!(f, "could not create the isolated environment folder {}: {source}", path.display())
            }
            PrepareIsolatedEnvError::MissingProjectFile { path, reason } => {
                write!(f, "the build has no {} to copy into the isolated environment ({reason})", path.display())
            }
            PrepareIsolatedEnvError::Copy { from, to, source } => {
                write!(f, "could not copy {} to {}: {source}", from.display(), to.display())
            }
        }
    }
}

/// Prepare the isolated recovery environment folder of a build: create it when missing and copy the
/// build's `uv.lock` and `pyproject.toml` there when they are not there yet. Never writes into the build
/// folder, never overwrites or deletes an existing file or environment. The caller points the person at
/// the returned folder to run `uv sync --locked`; a later update/rollback/launch uses its `.venv`.
///
/// Every failure (a regular file or link where the folder belongs, a failed directory creation, an unusable
/// destination, a missing project file or a failed copy) is returned as a precise error and never as a usable
/// folder. Files copied before a later failure are removed again, while anything that already existed is kept.
pub(crate) fn prepare_isolated_env(build: &InstalledBuild) -> std::result::Result<PathBuf, PrepareIsolatedEnvError> {
    let dir = engine_build::isolated_env_dir(build);
    let dir_exists = match std::fs::symlink_metadata(&dir) {
        Ok(meta) => {
            if !meta.file_type().is_dir() {
                return Err(PrepareIsolatedEnvError::NotADirectory { path: dir, kind: entry_kind(&meta) });
            }
            true
        }
        Err(_) => false,
    };
    let project = serve_root(build);
    let mut todo: Vec<(PathBuf, PathBuf)> = Vec::new();
    for name in ["uv.lock", "pyproject.toml"] {
        let dest = dir.join(name);
        let mut present = false;
        if dir_exists {
            match std::fs::symlink_metadata(&dest) {
                Ok(meta) => {
                    let usable = meta.file_type().is_file() || (meta.file_type().is_symlink() && dest.is_file());
                    if !usable {
                        return Err(PrepareIsolatedEnvError::NotRegularFile { path: dest, kind: entry_kind(&meta) });
                    }
                    present = true;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(source) => return Err(PrepareIsolatedEnvError::Inspect { path: dest, source }),
            }
        }
        if present {
            continue;
        }
        let src = project.join(name);
        match std::fs::metadata(&src) {
            Ok(meta) if meta.is_file() => todo.push((src, dest)),
            Ok(_) => return Err(PrepareIsolatedEnvError::MissingProjectFile { path: src, reason: "it is not a regular file" }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(PrepareIsolatedEnvError::MissingProjectFile { path: src, reason: "it does not exist" })
            }
            Err(source) => return Err(PrepareIsolatedEnvError::Inspect { path: src, source }),
        }
    }
    if !dir_exists {
        std::fs::create_dir_all(&dir).map_err(|source| PrepareIsolatedEnvError::CreateDir { path: dir.clone(), source })?;
    }
    let mut created: Vec<PathBuf> = Vec::new();
    for (src, dest) in todo {
        if let Err(source) = std::fs::copy(&src, &dest) {
            // Both destination paths were absent before this preparation (or unusable and refused earlier), so a
            // partial file a failed copy left behind is ours to take back; existing files were never touched.
            let _ = std::fs::remove_file(&dest);
            for p in &created {
                let _ = std::fs::remove_file(p);
            }
            return Err(PrepareIsolatedEnvError::Copy { from: src, to: dest, source });
        }
        created.push(dest);
    }
    Ok(dir)
}

/// The interpreter `basalt serve` will choose for this build. The official launcher prefers `.venv` in the directory above
/// `bin/`, else the `python`/`python3` Plinth puts first on the launch PATH. Plinth puts a downloaded build's isolated
/// recovery environment there before the carried/shared Python, then the build's recorded Python; this mirrors that order
/// so a repaired `.venv` is accepted and an inherited Python is checked as it will really run.
fn serve_python_and_root(build: &InstalledBuild) -> (PathBuf, PathBuf) {
    let root = absolute_path(&serve_root(build));
    let venv = if cfg!(windows) { root.join(".venv").join("Scripts").join("python.exe") } else { root.join(".venv").join("bin").join("python") };
    let python = if venv.is_file() {
        venv
    } else if let Some(p) = engine_build::isolated_env_python(build) {
        absolute_path(&p)
    } else if let Some(p) = build.components.get("python").filter(|p| p.is_file()) {
        absolute_path(p)
    } else {
        PathBuf::from(if cfg!(windows) { "python" } else { "python3" })
    };
    (root, python)
}

/// Check a Basalt build's Python environment against its own `uv.lock` when it has one. Read-only: runs the selected
/// interpreter with a fixed stdlib script (`-B`, no bytecode or other files written) and changes nothing.
pub(crate) fn serve_python_env(build: &InstalledBuild) -> ServePythonEnv {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    let (root, python) = serve_python_and_root(build);
    let lock = root.join("uv.lock");
    if !lock.is_file() {
        return ServePythonEnv::NotApplicable;
    }
    let mut cmd = Command::new(&python);
    cmd.arg("-B")
        .arg("-c")
        .arg(SERVE_ENV_CHECK_PY)
        .arg(&root)
        .current_dir(&root)
        .env(crate::platform::lib_path_var(), crate::platform::join_lib_path(&engine_build::dll_search_dirs(build)))
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    plinth_runtime::dialogs::no_system_error_dialogs();
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ServePythonEnv::Problem { detail: format!("Python ({}) could not be started to check uv.lock: {e}", python.display()) },
    };
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() < std::time::Duration::from_secs(20) => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let Some(status) = status else {
        return ServePythonEnv::Problem { detail: format!("Python ({}) did not finish checking uv.lock within 20 seconds", python.display()) };
    };
    let mut out = String::new();
    let mut err = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut out);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    let parsed: Option<Value> = serde_json::from_str(out.trim()).ok();
    let Some(v) = parsed else {
        let said = if err.trim().is_empty() { out.trim() } else { err.trim() };
        let said = said.lines().last().unwrap_or("").trim();
        return ServePythonEnv::Problem {
            detail: format!("could not check the Python environment of {} against uv.lock (exit {}): {}", python.display(), status.code().map_or("unknown".into(), |c| c.to_string()), if said.is_empty() { "no answer".into() } else { said.to_string() }),
        };
    };
    let exe = v.get("python").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| python.display().to_string());
    if let (Some(found), Some(need)) = (v.get("python_too_old").and_then(Value::as_str), v.get("needs_python").and_then(Value::as_str)) {
        return ServePythonEnv::Problem { detail: format!("{exe} is Python {found}; the server needs Python {need} or newer") };
    }
    if let Some(error) = v.get("error").and_then(Value::as_str) {
        return ServePythonEnv::Problem { detail: format!("uv.lock at {} cannot be read ({error}); the release's files are incomplete, so download Basalt again", lock.display()) };
    }
    let list = |key: &str| -> Vec<String> { v.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect() };
    let (missing, mismatch) = (list("missing"), list("mismatch"));
    if status.success() && missing.is_empty() && mismatch.is_empty() {
        return ServePythonEnv::Ready { python: PathBuf::from(exe), packages: v.get("wanted").and_then(Value::as_u64).unwrap_or(0) as usize };
    }
    let mut parts: Vec<String> = Vec::new();
    if !missing.is_empty() {
        parts.push(format!("lacks {}", missing.join(", ")));
    }
    if !mismatch.is_empty() {
        parts.push(format!("has {}", mismatch.join(", ")));
    }
    let what = if parts.is_empty() {
        format!("could not check the Python environment of {exe} against uv.lock (exit {})", status.code().map_or("unknown".into(), |c| c.to_string()))
    } else {
        format!("the Python environment of {} {} (pinned by uv.lock)", exe, parts.join(" and "))
    };
    ServePythonEnv::Problem { detail: what }
}

/// The desktop can relinquish its old host before the new host starts. Use the same Basalt
/// plan and input resolution as that start (native packs and GGUF builds are selected
/// differently, and an explicit build in `opts` stays the user's choice); keep the result
/// pinned only in these launch options, never in the saved profile.
pub fn checked_switch_options(adapter: &dyn EngineAdapter, model: &ModelFiles, mut opts: LaunchOptions) -> Result<LaunchOptions> {
    if adapter.id() != EngineId::Basalt {
        return Ok(opts);
    }
    let plan = adapter.plan(model, &opts)?;
    // Resolve the same inputs the host start resolves (hash the model files and the projector, then plan again)
    // before choosing and checking the build. A projector copied to a new path has a preview identity until it is
    // hashed, so a plan made before that finds no existing vision pack and would pick and pin the active build
    // instead of the older build that already has the matching pack. A native pack's build does not depend on
    // these conversion hashes, so its plan is kept as it is.
    let plan = if plan.native_pack.is_none() { adapter.resolve_inputs(plan, &crate::adapter::NoProgress)? } else { plan };
    check_serve_start(&plan.build)?;
    opts.build = Some(plan.build.build);
    Ok(opts)
}

/// Start-time check only. Do not reuse the updater's recovery path here: it may prepare files.
/// A release without a lock has no declared Python environment to validate.
pub(crate) fn check_serve_start(build: &InstalledBuild) -> Result<Option<PathBuf>> {
    use plinth_core::msg::Code;
    match serve_python_env(build) {
        ServePythonEnv::NotApplicable => Ok(None),
        ServePythonEnv::Ready { python, .. } => Ok(Some(python)),
        ServePythonEnv::Problem { detail } => {
            let (mode, next) = match build.mode {
                InstallMode::Downloaded => ("downloaded", "Use this build's isolated Basalt environment; do not modify the shared Python or the downloaded build folder."),
                InstallMode::Referenced | InstallMode::Hardlinked => ("imported", "Use this imported Basalt release's own .venv; do not modify the shared Python."),
            };
            let version = &build.build.version;
            let message = format!("Basalt {version} cannot start: {detail}. {next}");
            let params = serde_json::Map::from_iter([
                ("version".to_owned(), json!(version)),
                ("detail".to_owned(), json!(detail)),
                ("mode".to_owned(), json!(mode)),
            ]);
            Err(Error::refused(Code::BasaltServePythonUnready, message, params))
        }
    }
}

fn converter_ok(dir: &Path) -> bool {
    CONVERTER_FILES.iter().all(|f| dir.join(f).is_file())
}

/// Where the serve tree sits, relative to the build, when the executable is at `exe_rel`: it is beside the executable's parent
/// folder — `<build>/serve` for an official release (`bin/basalt.exe`) and `<build>/src/serve` for the pinned build
/// (`src/bin/basalt.exe`) — never inside `bin/`. Both layouts keep it there and the engine reads its profiles and tools from that
/// place, so a build whose tree is linked into `bin/` cannot serve.
fn serve_tree_rel(exe_rel: &Path) -> PathBuf {
    exe_rel.parent().and_then(Path::parent).unwrap_or(Path::new("")).join("serve")
}

/// The executable and the serve tree it reads, as the links an import makes: the tree and the `tools` and `data` beside it keep
/// their own relative path in the build (see [`serve_tree_rel`]), exactly as the release zip and the pinned tree lay them out.
fn exe_and_serve_items(r: &Path, exe_rel: &Path) -> Vec<LinkItem> {
    let serve = serve_tree_rel(exe_rel);
    vec![
        LinkItem { from: r.join(exe_rel), to: exe_rel.to_path_buf() },
        LinkItem { from: r.join(&serve), to: serve.clone() },
        LinkItem { from: r.join(serve.with_file_name("tools")), to: serve.with_file_name("tools") },
        LinkItem { from: r.join(serve.with_file_name("data")), to: serve.with_file_name("data") },
    ]
}

/// The serve-tree folders that are not beside a build's executable: `serve`, `tools` and `data` are the Python tree and the
/// profiles the engine reads, so a folder without them is not a whole build (the identity check already refuses a folder that
/// never had them; this names the case in one sentence instead of an IO error).
fn missing_serve_tree(root: &Path, exe_rel: &Path) -> Vec<String> {
    let serve = serve_tree_rel(exe_rel);
    ["serve", "tools", "data"].into_iter().filter(|d| !root.join(serve.with_file_name(d)).is_dir()).map(str::to_string).collect()
}

/// Runtime files absent from this build's search folders. Windows can still find them elsewhere.
pub fn missing_cuda_runtime(build: &InstalledBuild) -> Vec<String> {
    engine_build::missing_runtime_dlls(build, &CUDA_DLLS)
}

/// The missing-converter error for a conversion. Only the pinned v0.7.1 build can use Plinth's `basalt-converter-071`
/// component; any other build, such as v0.10.0 or v0.7.2/v0.7.3, needs a converter from its own release. An existing
/// compatible `.basalt` pack needs no GGUF conversion or converter; Python for serving is checked separately by the
/// build's version environment and is not guaranteed by this message.
fn missing_converter_error(build_version: &str) -> Error {
    if build_version == crate::assets::BASALT_RELEASE_VERSION {
        Error::Unsupported(format!(
            "The Basalt {build_version} build records no converter folder, so Plinth cannot convert a GGUF into the .basalt pack it runs. An existing compatible .basalt pack needs no GGUF conversion or converter; serving Python is separate and depends on this build's version environment (releases with uv.lock check it against the lock file), so this does not guarantee the pack starts as it is. Install the pinned converter with `plinth engine install --engine basalt --only basalt-converter-071`, then import the build folder again with --converter."
        ))
    } else {
        Error::Unsupported(format!(
            "The Basalt {build_version} build records no converter folder, so Plinth cannot convert a GGUF into the .basalt pack it runs. An existing compatible .basalt pack needs no GGUF conversion or converter; serving Python is separate and depends on this build's version environment (releases with uv.lock check it against the lock file), so this does not guarantee the pack starts as it is. To convert with this build, import the build folder again with --converter pointing to a converter folder from its own release; Plinth's pinned converter is only for Basalt v0.7.1 and is not a converter for this build."
        ))
    }
}

/// The error for a build from v0.7.0 on that was given the v0.6.2 converter, whose packs it refuses. The pinned
/// converter component is only the replacement for v0.7.1; other builds need a converter from their own release.
fn v062_converter_error(build_version: &str) -> Error {
    if build_version == crate::assets::BASALT_RELEASE_VERSION {
        Error::Unsupported(format!(
            "Basalt {build_version} still has the converter of v0.6.2, and the packs it makes are refused by {build_version} (\"the layer count is not whole groups of 4\"), so Plinth does not convert with it. Install the {build_version} converter first: plinth engine install --engine basalt --only basalt-converter-071, then put it in the build's converter folder."
        ))
    } else {
        Error::Unsupported(format!(
            "Basalt {build_version} still has the converter of v0.6.2, and the packs it makes are refused by {build_version} (\"the layer count is not whole groups of 4\"), so Plinth does not convert with it. Use a converter folder from Basalt {build_version}'s own release instead: import the build folder again with --converter pointing to it. Plinth's pinned converter is only for Basalt v0.7.1 and is not a converter for this build."
        ))
    }
}

/// What a Basalt build's folder does not have, as plan warnings and never as a refusal (issue #124). Python and the converter
/// are inputs of a *conversion*; newer releases also check the serving Python environment separately against `uv.lock`
/// (see [`serve_python_env`]), so lacking a conversion part does not promise a pack starts. The CUDA libraries are only
/// needed when the engine's loader does not find the DLLs elsewhere; an official release zip carries none of the three.
/// The pinned parts install with one command, and a start that cannot load reports the engine's own loader message plus
/// the names actually absent (see `update::other::probe_failure`).
fn missing_part_warnings(build: &InstalledBuild) -> Vec<String> {
    let mut out = Vec::new();
    let has = |k: &str| build.components.contains_key(k);
    // computed from disk, by name: a build whose folder holds three of the four DLLs is told about the fourth, never about all four
    let absent = missing_cuda_runtime(build);
    if !absent.is_empty() {
        out.push(format!(
            "Basalt {} does not have {} beside its executable ({}): Basalt loads its CUDA 13 libraries from that folder, so a start without them fails with a Windows error naming one. Put {} there (or install all four with `plinth engine install --engine basalt --only basalt-cuda`) and import the folder again.",
            build.build.version,
            absent.join(", "),
            build.bin_dir.display(),
            if absent.len() == 1 { "it" } else { "them" }
        ));
    }
    let (py, conv) = (has("python"), has("converter_dir"));
    if !py || !conv {
        let lacking = match (py, conv) {
            (false, false) => "Python interpreter or converter folder",
            (false, true) => "Python interpreter",
            _ => "converter folder",
        };
        let mut text = format!(
            "Basalt {} records no {lacking}, so Plinth cannot convert a GGUF file into a .basalt pack with this build. An existing compatible .basalt pack needs no GGUF conversion or converter; serving Python is separate and depends on this build's version environment (releases with uv.lock check it against the lock file), so this does not guarantee the pack starts as it is.",
            build.build.version
        );
        if build.build.version == crate::assets::BASALT_RELEASE_VERSION {
            let parts = match (py, conv) {
                (false, false) => "`plinth engine install --engine basalt --only strata-control` (the Python) and `--only basalt-converter-071` (the converter)",
                (false, true) => "`plinth engine install --engine basalt --only strata-control` (the Python)",
                _ => "`plinth engine install --engine basalt --only basalt-converter-071` (the converter)",
            };
            text.push_str(&format!(
                " To convert a GGUF with this build, install the pinned part{} with {parts}, then import this folder again (or give it with --python / --converter).",
                if py == conv { "s" } else { "" }
            ));
        } else {
            text.push_str(match (py, conv) {
                (false, false) => " To convert a GGUF with this build, it needs a converter folder from its own release (an official release zip carries none) and a Python interpreter: install the Python with `plinth engine install --engine basalt --only strata-control`, then import this folder again with --python and --converter pointing to a matching converter folder. Plinth's pinned converter is only for Basalt v0.7.1 and is not a converter for this build.",
                (false, true) => " To convert a GGUF with this build, install the Python with `plinth engine install --engine basalt --only strata-control`, then import this folder again with --python.",
                _ => " To convert a GGUF with this build, import this folder again with --converter pointing to a converter folder from its own release. Plinth has no pinned converter for this build; its pinned converter is only for Basalt v0.7.1.",
            });
        }
        out.push(text);
    }
    out
}

/// `p` below the library root, else `p` itself: a shared component recorded relative so a moved library still works
/// (the same rule `write_referenced` uses for `lib:` entries).
fn components_rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_else(|_| p.to_string_lossy().into_owned())
}

fn find_converter(root: &Path, explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return converter_ok(p).then(|| p.to_path_buf());
    }
    let d = control::data_dir(root);
    let Ok(rd) = std::fs::read_dir(&d) else { return None };
    rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with("basalt-v")).map(|e| e.path().join("src")).find(|p| converter_ok(p))
}

impl BasaltAdapter {
    pub fn new(library: Library) -> Self {
        Self { library, scan_dirs: vec![], python: None, converter: None, downloader: None, mirrors: crate::mirrors::EngineMirrors::defaults() }
    }

    /// Downloader used by [`install`](EngineAdapter::install); default is the `plinth-runtime` one.
    pub fn with_downloader(mut self, d: std::sync::Arc<dyn Downloader>) -> Self {
        self.downloader = Some(d);
        self
    }

    /// The GitHub mirrors of the person's settings (`Settings::github_mirrors`), in the order they are tried; the
    /// official address is always tried last. An empty list means the official address only, and `PLINTH_NO_MIRROR`
    /// turns every mirror off.
    pub fn with_mirrors(mut self, mirrors: crate::mirrors::EngineMirrors) -> Self {
        self.mirrors = mirrors.honouring_no_mirror();
        self
    }

    pub fn with_scan_dir(mut self, dir: impl Into<PathBuf>, origin: impl Into<String>) -> Self {
        self.scan_dirs.push((dir.into(), origin.into()));
        self
    }

    pub fn with_python(mut self, p: impl Into<PathBuf>) -> Self {
        self.python = Some(p.into());
        self
    }

    pub fn with_converter_dir(mut self, p: impl Into<PathBuf>) -> Self {
        self.converter = Some(p.into());
        self
    }

    pub fn library(&self) -> &Library {
        &self.library
    }

    fn pick_build(&self, opts: &LaunchOptions) -> Result<InstalledBuild> {
        let installed = self.installed();
        match &opts.build {
            Some(want) => installed.into_iter().find(|b| &b.build == want),
            None => installed.into_iter().next(),
        }
        .ok_or_else(|| Error::NoBuild { engine: "Basalt".into() })
    }

    /// The build whose pack this model uses. An explicit `opts.build` wins. Otherwise the first installed build (the active one
    /// first) that can read the prepared pack: the pack's stamp names the build's own Basalt version (and the converter files and settings), and the pack's single-file header format must be one the
    /// build's `tools/model_file.py` declares it reads (`VERSION` or `LEGACY_VERSION`). The format version alone is not enough, and a newer multi-part format is not claimed as supported. With none, the active build (the pack would be converted for it).
    pub fn pick_build_for(&self, opts: &LaunchOptions, model: &ModelFiles) -> Result<(InstalledBuild, Option<String>)> {
        if opts.build.is_some() {
            return Ok((self.pick_build(opts)?, None));
        }
        let installed = self.installed();
        let first = installed.first().cloned().ok_or_else(|| Error::NoBuild { engine: "Basalt".into() })?;
        // the pack this model is started on is the pack its own pictures choice makes (a pack with the vision tower is another
        // pack), so the build that has one for this start is the one picked
        let projector = crate::vision::resolve(model.first(), opts.mmproj.as_ref()).file;
        let usable = |b: &InstalledBuild| match self.pack_status_for(b, model, projector.as_deref()) {
            Ok((dir, st)) if st.usable() => match (find_pack(&dir).and_then(|p| pack_format_version(&p)), build_format_versions(b)) {
                (Some(p), Some(r)) => r.reads_single_file(p),
                _ => false,
            },
            _ => false,
        };
        if usable(&first) {
            return Ok((first, None));
        }
        match installed.iter().skip(1).find(|b| usable(b)) {
            Some(b) => {
                let why = format!(
                    "Basalt {} is the newest build, but it has no converted pack of this model: the pack that exists was made by Basalt {} (its stamp records that version, the converter files and the settings) and {} cannot be shown to read it, so this model runs on {}. Converting the pack again would take about an hour and 37 GB; Plinth never does that by itself.",
                    first.build.version, b.build.version, first.build.version, b.build.version
                );
                Ok((b.clone(), Some(why)))
            }
            None => Ok((first, None)),
        }
    }

    fn engine_version() -> String {
        format!("{VERSION}+{COMMIT}")
    }

    /// The Basalt version a pack made for this build is stamped with. The verified v0.6.2 keeps its pinned commit (so the packs
    /// adopted from the prototype stay valid for it); every other build is stamped with its own version and commit.
    fn pack_engine_version(build: &InstalledBuild) -> String {
        if build.build.version == VERSION {
            Self::engine_version()
        } else {
            format!("{}+{}", build.build.version, build.commit.clone().unwrap_or_default())
        }
    }

    /// The conversion that makes the `.basalt` pack from the two GGUF shards (about 37 GB, plus the vision tower when
    /// `projector` is given): convert, verify the tensors against the GGUF, then check the four split tensors by hash.
    pub fn pack_job(&self, build: &InstalledBuild, model: &ModelFiles, projector: Option<&Path>) -> Result<Job> {
        // A file outside the verified set is converted as it is: a step that cannot be planned for it is left out
        // with a warning (see `pack_decisions`), and the engine decides at start whether it can run the pack.
        let (adapter, rq, mtp_plan, _) = pack_decisions(&build.build.version, model)?;
        let requant_on = !rq.is_empty();
        let mtp_on = mtp_plan.is_some();
        let conv = build.components.get("converter_dir").ok_or_else(|| missing_converter_error(&build.build.version))?;
        let python = build.components.get("python").ok_or_else(|| {
            Error::Unsupported(
                "The Basalt build records no Python interpreter, so Plinth cannot run the converter that makes a .basalt pack from a GGUF. An existing compatible .basalt pack needs no GGUF conversion or converter; serving Python is separate and depends on this build's version environment (releases with uv.lock check it against the lock file), so this does not guarantee the pack starts as it is. Install the pinned Python with `plinth engine install --engine basalt --only strata-control`, then import the build folder again with --python.".into(),
            )
        })?;
        let conv_s = conv.to_string_lossy().into_owned();
        let convert_py = conv.join("convert.py").to_string_lossy().into_owned();
        // A pack with a drafter on a build the step was not run on goes only through a converter that shows the options and
        // sections the step was written against: the installed files are read, never the version's word ([`mtp_converter_can_draft`]).
        if mtp_on && !mtp::for_build(&build.build.version) {
            mtp_converter_can_draft(conv)?;
        }
        let shard1 = model.shards[0].to_string_lossy().into_owned();
        let pack = format!("{{work}}/{PACK_NAME}");
        let step = |name: &'static str, label: &str, args: Vec<String>, est: u64, outputs: Vec<&'static str>, accept: Accept, script: Option<(&'static str, &'static str)>, with_adapter: bool| Step {
            name,
            label: label.to_string(),
            program: python.clone(),
            args: std::iter::once("-u".to_string()).chain(args).collect(),
            env: {
                let mut e = vec![("PLINTH_BASALT_CONVERTER".to_string(), conv_s.clone())];
                if (adapter || requant_on || mtp_on) && with_adapter {
                    e.push(("PYTHONPATH".into(), "{work}/steps".into()));
                    if mtp_on {
                        e.push(("PLINTH_MTP_SHAPE".into(), mtp::SHAPE_ENV.into()));
                    }
                    if adapter {
                        e.push(("PLINTH_TRUNK_ADAPTER".into(), "1".into()));
                    }
                    if requant_on {
                        e.push(("PLINTH_REQUANT_MAP".into(), format!("{{work}}/{}", requant::INDEX_NAME)));
                    }
                } else {
                    // the split check of a build that needs whole groups also refuses a pack with another layer count, and a pack
                    // whose Q6_K experts or down-expert types the engine would refuse or run slowly
                    if needs_whole_groups(&build.build.version) {
                        e.push(("PLINTH_REQUIRE_WHOLE_GROUPS".into(), "1".into()));
                    }
                    if let Some(t) = requant::table_for(&build.build.version) {
                        let pairs: Vec<String> = t.pairs.iter().filter(|(g, d)| *g == requant::GGML_Q6_K || *d == requant::GGML_Q6_K).map(|(g, d)| format!("{g}/{d}")).collect();
                        e.push(("PLINTH_COVERED_Q6K_PAIRS".into(), pairs.join(",")));
                        // the down formats the device-planned MoE tail reads: a pack with another down type runs the slower tail
                        e.push(("PLINTH_COVERED_DOWN".into(), t.downs.iter().map(|d| d.to_string()).collect::<Vec<_>>().join(",")));
                    }
                }
                e
            },
            est_bytes: est,
            outputs,
            accept,
            script: if (adapter || requant_on || mtp_on) && with_adapter { Some(("sitecustomize.py", TRUNK_ADAPTER_PY)) } else { script },
            native: None,
        };
        let mut convert_args: Vec<String> = vec![convert_py.clone(), "--gguf".into(), shard1.clone(), "--out".into(), pack.clone()];
        // the pictures first: `--mmproj` takes the file right after it, or `--no-vision` leaves the tower out of the pack
        convert_args.extend(vision_flags(projector));
        convert_args.extend(text_only_flags(&build.build.version));
        convert_args.extend(["--name".to_string(), PACK_ALIAS.into(), "--workers".into(), "4".into()]);
        if mtp_on {
            // the drafter: the BF16 tensors of the layer Plinth wrote from the file, and the draft vocabulary of the Basalt source
            convert_args.extend(["--mtp-source".to_string(), format!("{{work}}/{}", mtp::DIR_NAME), "--draft-vocab".into(), format!("{{work}}/{}/{}", mtp::DIR_NAME, mtp::DRAFT_VOCAB_NAME)]);
        }
        // the Q8_0 down experts are bigger than the Q5_K and Q6_K ones they replace; the drafter adds its three sections
        let src_total: u64 = rq.tensors.iter().map(|t| t.src_bytes).sum();
        // the verified file set has the measured pack size; any other file gets the upper bound of its own tensors
        let base = crate::write_estimate::basalt_pack_bytes(&self.library, model);
        let pack_bytes = base.bytes + rq.side_bytes.saturating_sub(src_total) + if mtp_on { MTP_SECTIONS_BYTES } else { 0 } + tower_bytes(projector);
        // The split check is given every part of the model and the verifier's printed report (the verify step leaves it next to its
        // marker, see `convert::output_of`), and the list of split tensors of the model's own parts as Plinth's reader sees them.
        let mut split_args: Vec<String> = vec!["{work}/steps/verify_split.py".into(), pack.clone()];
        split_args.extend(model.shards.iter().map(|s| s.to_string_lossy().into_owned()));
        let mut split_check = step(
            "split-check",
            "Check every split tensor of every part byte by byte (verify_split.py)",
            split_args,
            0,
            vec![],
            Accept::SplitChecked { parts: model.shards.len() as u32 },
            Some(("verify_split.py", VERIFY_SPLIT_PY)),
            false,
        );
        split_check.env.push(("PLINTH_VERIFY_REPORT".into(), "{work}/steps/verify.out".into()));
        split_check.env.push(("PLINTH_SPLIT_EXPECTED".into(), split_family_names(&model.shards).map_or_else(|| "?".to_string(), |n| n.join(","))));
        let mut steps = vec![
                step(
                    "convert",
                    "Convert the GGUF files to a Basalt pack (convert.py)",
                    convert_args,
                    pack_bytes,
                    vec![PACK_NAME],
                    Accept::ExitZero,
                    None,
                    true,
                ),
                step(
                    "verify",
                    "Check every tensor of the pack against the GGUF (convert.py --verify)",
                    vec![convert_py, "--verify".into(), pack.clone(), "--gguf".into(), shard1.clone()],
                    0,
                    vec![],
                    // accepted by the verifier's own report of this file's tensors and its integrity results; the 754 of the
                    // reference model is a floor only for files whose content is proven to be the verified set
                    Accept::PackReport { min_located: located_floor(&self.library, model), split_tensors: split_family_tensors(&model.shards) },
                    None,
                    true,
                ),
                split_check,
        ];
        if let Some(mp) = mtp_plan {
            let vocab_txt = conv.join(mtp::DRAFT_VOCAB_TXT);
            let bytes = mp.total_bytes + MTP_VOCAB_BYTES;
            // The work is Plinth's own code, and it runs in a helper process (the converter starts it suspended inside the job with
            // the memory limits), never in this process: see `native_step`.
            let spec = native_step::Spec::Mtp { shards: model.shards.clone(), layer: mp.layer, vocab_txt };
            steps.insert(
                0,
                Step {
                    name: "mtp",
                    label: format!("Write the BF16 tensors of the MTP drafter layer (blk.{}) and its draft vocabulary into a temporary folder (Plinth)", mp.layer),
                    program: native_step::helper_exe()?,
                    args: vec![native_step::ARG.into()],
                    env: vec![spec.env()],
                    est_bytes: bytes,
                    outputs: vec![mtp::DIR_NAME, mtp::REPORT_NAME],
                    accept: Accept::NativeStepOk,
                    script: None,
                    native: None,
                },
            );
            steps.push(Step {
                name: "mtp-clean",
                label: "Delete the temporary BF16 folder of the drafter (the pack passed its checks)".into(),
                program: PathBuf::new(),
                args: vec![],
                env: vec![],
                est_bytes: 0,
                outputs: vec![],
                accept: Accept::ExitZero,
                script: None,
                native: Some(NativeStep::new(|ctx| {
                    let report = ctx.work.join(mtp::REPORT_NAME);
                    if let Ok(bytes) = std::fs::read(&report) {
                        if let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) {
                            v["side_folder_deleted"] = json!(true);
                            let _ = std::fs::write(&report, serde_json::to_vec_pretty(&v).unwrap_or_default());
                        }
                    }
                    let freed = mtp::remove_side_files(ctx.work)?;
                    Ok(format!("deleted {freed} bytes"))
                })),
            });
        }
        if requant_on {
            let table = requant::table_for(&build.build.version).expect("a plan exists only for a build with a table");
            // named by the content of the files being re-encoded (the published hashes when they are the verified set)
            let ids = qwen4::content_ids(&self.library, model);
            let hashes: Vec<&str> = ids.iter().map(String::as_str).collect();
            let choice = down_choice_of(model);
            let key = requant::side_key(&hashes, table, choice);
            let layers = rq.tensors.len();
            let targets: Vec<String> = {
                let mut v: Vec<(requant::DownEncoding, usize)> = Vec::new();
                for t in &rq.tensors {
                    match v.iter_mut().find(|(e, _)| *e == t.target) {
                        Some((_, n)) => *n += 1,
                        None => v.push((t.target, 1)),
                    }
                }
                v.iter().map(|(e, n)| format!("{n} as {}", e.name())).collect()
            };
            let spec = native_step::Spec::Requant { version: build.build.version.clone(), shards: model.shards.clone(), key, trunk: trunk_layers(&build.build.version, &model.facts), down: choice };
            steps.insert(
                0,
                Step {
                    name: "requant",
                    label: format!("Re-encode the down experts the engine's fast MoE tail cannot read ({layers} tensors: {}) into a temporary file (Plinth)", targets.join(", ")),
                    program: native_step::helper_exe()?,
                    args: vec![native_step::ARG.into()],
                    env: vec![spec.env()],
                    est_bytes: rq.side_bytes,
                    outputs: vec![requant::INDEX_NAME],
                    accept: Accept::NativeStepOk,
                    script: None,
                    native: None,
                },
            );
            steps.push(Step {
                name: "requant-clean",
                label: "Delete the temporary file of the re-encoded down experts (the pack passed its checks)".into(),
                program: PathBuf::new(),
                args: vec![],
                env: vec![],
                est_bytes: 0,
                outputs: vec![],
                accept: Accept::ExitZero,
                script: None,
                native: Some(NativeStep::new(|ctx| {
                    // keep what the step did and how well, next to the pack, and delete the side file
                    let index = ctx.work.join(requant::INDEX_NAME);
                    if let Ok(bytes) = std::fs::read(&index) {
                        if let Ok(mut v) = serde_json::from_slice::<Value>(&bytes) {
                            v["side_file_deleted"] = json!(true);
                            let _ = std::fs::write(ctx.work.join("requant-report.json"), serde_json::to_vec_pretty(&v).unwrap_or_default());
                        }
                    }
                    let freed = requant::remove_side_files(ctx.work)?;
                    Ok(format!("deleted {freed} bytes"))
                })),
            });
        }
        Ok(Job {
            engine: EngineId::Basalt,
            kind: KIND,
            inputs: self.pack_inputs_for(build, model, projector)?,
            steps,
            required: vec![PACK_NAME],
            sources: {
                // the model files, and the projector the tower is made of: `convert::verify_sources` compares each with the
                // identity its role carries, so a projector replaced after the plan is a refusal, not a pack of other pictures
                let mut sources = qwen4::conversion_files(&self.library, model);
                if let Some(p) = projector {
                    sources.push(("vision:projector".to_string(), p.to_path_buf(), None));
                }
                sources
            },
            write_exact: base.exact,
            verify: Some(convert::VerifyRule { id: verify_rule_id(), body: vec!["convert"] }),
        })
    }

    /// The identity the pack must have to be used with this build: the Basalt version, the converter files and the preparation
    /// flags. The file format version in the pack's header is not enough (v0.6.2 and v0.7.0 both write version 2, and v0.7.0
    /// refuses the pack v0.6.2 made), so the identity names the build's own version and a pack made by another version is not
    /// this build's pack.
    pub fn pack_inputs(&self, build: &InstalledBuild) -> Result<Inputs> {
        self.pack_inputs_with(build, &CodeDigests::current(), None, None)
    }

    /// The same identity for one model: the verified file set keeps its published hashes and its exact step list, so
    /// packs in existing libraries stay valid; any other file is named by its own size and modification time and the
    /// steps are the ones this build's conversion actually applies to it.
    ///
    /// `projector` is the vision projector the pack is converted with ([`crate::vision::resolve`] on the plan's own choice).
    /// `None` is the text-only pack: every pack Plinth made before pictures went into the converter is one, and a pack converted
    /// with the tower is found only through the identity that names it.
    pub fn pack_inputs_for(&self, build: &InstalledBuild, model: &ModelFiles, projector: Option<&Path>) -> Result<Inputs> {
        self.pack_inputs_with(build, &CodeDigests::current(), Some(model), projector)
    }

    fn pack_inputs_with(&self, build: &InstalledBuild, code: &CodeDigests, model: Option<&ModelFiles>, projector: Option<&Path>) -> Result<Inputs> {
        let shards = match model {
            Some(m) => qwen4::conversion_sources(&self.library, m),
            None => qwen4::gguf_sources(),
        };
        self.pack_inputs_from(build, code, shards, model, projector)
    }

    /// [`pack_inputs_with`] with the shard identities given. A model-less lookup asks once per accepted variant of the verified file
    /// set ([`qwen4::gguf_source_variants`]: shard 1 has two digests); everything else in the identity is the same.
    fn pack_inputs_from(&self, build: &InstalledBuild, code: &CodeDigests, mut sources: Vec<SourceInput>, model: Option<&ModelFiles>, projector: Option<&Path>) -> Result<Inputs> {
        let conv = build.components.get("converter_dir").ok_or_else(|| missing_converter_error(&build.build.version))?;
        // the converter of v0.6.2 makes the pack that v0.7.0 refuses; a v0.7.0 build with it gets no conversion
        if !has_parallel_key(&build.build.version) && sha256_file(&conv.join("convert.py")).is_ok_and(|(s, _)| s == V062_CONVERT_PY_SHA256) {
            return Err(v062_converter_error(&build.build.version));
        }
        for f in CONVERTER_FILES {
            let (sha, _) = sha256_file(&conv.join(f)).map_err(|e| Error::Unsupported(format!("could not hash {}: {e}", conv.join(f).display())))?;
            sources.push(SourceInput::new(format!("converter:{f}"), sha));
        }
        // the steps this build's conversion applies to this file (the pinned file set: the verified ones; the
        // constants keep every stamp in an existing library valid and read no model header)
        let choice = model.map(mtp_choice_of).unwrap_or_default();
        let pinned_steps = || -> Result<(bool, bool, bool)> {
            Ok((trunk_adapter_for(&build.build.version, &pinned_facts()), requant_for_pinned(&build.build.version), mtp_for_pinned(&build.build.version, choice)?))
        };
        let (adapter, requant_on, mtp_on) = match model {
            Some(m) if qwen4::set_state(&self.library, m) == qwen4::SetState::Verified => pinned_steps()?,
            Some(m) => {
                let (adapter, rq, mtp, _) = pack_decisions(&build.build.version, m)?;
                (adapter, !rq.is_empty(), mtp.is_some())
            }
            None => pinned_steps()?,
        };
        // a build that needs the trunk adapter for this file makes its pack with it: the adapter is part of the converter
        if adapter {
            sources.push(SourceInput::new("converter:plinth-trunk-adapter.py", plinth_core::hash::sha256_bytes(TRUNK_ADAPTER_PY.replace("
", "\n").as_bytes())));
        }
        // and the GGUF reader both steps plan with, by its code: it decides where a tensor starts and what type it is, so a change
        // here changes the pack those steps make. Named for the steps' plans only; a build that makes its pack without them has no
        // such source.
        if requant_on || mtp_on {
            sources.push(SourceInput::new("converter:plinth-gguf", plinth_core::hash::sha256_bytes(crate::gguf::identity_text_with(&code.gguf).as_bytes())));
        }
        // and the requantize step, by its code version, the pair table it decided with and what it does to the Q5_K downs (a model
        // that leaves them makes another pack than one that re-encodes them)
        if requant_on {
            if let Some(t) = requant::table_for(&build.build.version) {
                let choice = model.map(down_choice_of).unwrap_or_default();
                sources.push(SourceInput::new("converter:plinth-requant", plinth_core::hash::sha256_bytes(t.identity_text_with(&code.requant, choice).as_bytes())));
            }
        }
        // and the drafter step, by its code version, its tensor mapping and the draft vocabulary it uses
        if mtp_on {
            sources.push(SourceInput::new("converter:plinth-mtp", plinth_core::hash::sha256_bytes(mtp::identity_text_with(&code.mtp).as_bytes())));
        }
        // and the vision projector, by the content its tower is made of: a pack converted with a tower is another pack. A projector
        // nobody has hashed yet gets a preview identity that finds nothing, so the plan says "to be converted" until
        // `resolve_inputs` has read it once (the way the model files are named, see `qwen4::conversion_sources`).
        if let Some(p) = projector {
            sources.push(match model_digest::known(&self.library, p) {
                Some(sha) => SourceInput::new("vision:projector", sha),
                None => SourceInput::new(format!("{}projector", qwen4::UNHASHED), qwen4::file_identity(p)),
            });
        }
        Ok(Inputs { engine_id: "basalt".into(), engine_version: Self::pack_engine_version(build), format_version: 1, prep_flags: prep_flags_for(&build.build.version, projector.is_some()), sources })
    }

    pub fn pack_status(&self, build: &InstalledBuild) -> Result<(PathBuf, Status)> {
        // shard 1 has two accepted digests (before and after the 2026-12-07 MTP re-upload), and a pack made from either one is this
        // build's pack: look for both, a usable one first.
        let mut best: Option<(PathBuf, Status)> = None;
        for shards in qwen4::gguf_source_variants() {
            let inputs = self.pack_inputs_from(build, &CodeDigests::current(), shards, None, None)?;
            let (dir, st) = derived::lookup(&self.library, EngineId::Basalt, KIND, &inputs)?;
            if st.usable() {
                return Ok((dir, st));
            }
            let better = best.as_ref().is_none_or(|(_, b)| matches!(b, Status::Missing) && !matches!(st, Status::Missing));
            if better {
                best = Some((dir, st));
            }
        }
        Ok(best.expect("the verified file set has at least one accepted shard 1 digest"))
    }

    /// The same for one model. The old rule that hid a pinned pack from a build that refuses its layer count is gone:
    /// the pack is offered and the engine decides at start. `projector` is the plan's own projector choice, as for
    /// [`BasaltAdapter::pack_inputs_for`]: the pack with the vision tower and the text-only pack are two different packs.
    pub fn pack_status_for(&self, build: &InstalledBuild, model: &ModelFiles, projector: Option<&Path>) -> Result<(PathBuf, Status)> {
        derived::lookup(&self.library, EngineId::Basalt, KIND, &self.pack_inputs_for(build, model, projector)?)
    }

    /// Every stamped pack in the library and what its stamp says made it (version, settings, converter files). Packs whose
    /// stamp cannot be read are left out.
    pub fn packs_made(&self) -> Vec<PackMaker> {
        let dir = self.library.root().join("derived").join(EngineId::Basalt.as_str());
        let mut out: Vec<PackMaker> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(&format!("{KIND}-")))
            .filter_map(|e| {
                let bytes = std::fs::read(e.path().join(plinth_core::fingerprint::STAMP_FILE)).ok()?;
                let st: plinth_core::fingerprint::Stamp = serde_json::from_slice(&bytes).ok()?;
                let converter_files = st.inputs.sources.iter().filter(|s| s.role.starts_with("converter:")).count();
                let made_by = st.inputs.engine_version.split('+').next().unwrap_or("").to_string();
                Some(PackMaker { dir: e.path(), made_by, prep_flags: st.inputs.prep_flags.clone(), converter_files })
            })
            .collect();
        out.sort_by(|a, b| a.dir.cmp(&b.dir));
        out
    }

    /// The Basalt version that made the converted pack this model has, when it is not the version of `build` (`None` when the build
    /// has its own pack, or there is none).
    pub fn pack_made_by_other(&self, build: &InstalledBuild) -> Option<PackMaker> {
        if self.pack_status(build).is_ok_and(|(_, s)| s.usable()) {
            return None;
        }
        self.packs_made().into_iter().find(|p| p.made_by != build.build.version && find_pack(&p.dir).is_some())
    }

    /// Adopts a `.basalt` pack from an earlier build's `ready.json` (confirm, link, stamp).
    pub fn adopt_pack(&self, ready_json: &Path, verify_output_hash: bool, sink: &dyn Progress) -> Result<AdoptReport> {
        let ready = Ready::load(ready_json)?;
        // The record names the Basalt version that made the pack; it is stamped for that build and for no other.
        let made_by = ready.str_at("/identity/engine/version").unwrap_or("").to_string();
        let build = match self.installed().into_iter().find(|b| b.build.version == made_by) {
            Some(b) => b,
            None => self.pick_build(&LaunchOptions::default())?,
        };
        let mut expected = self.pack_inputs(&build)?;
        if ready.str_at("/identity/route") != Some("basalt") {
            return Err(Error::Unsupported(format!("{} is not a Basalt record.", ready_json.display())));
        }
        let recorded_sources = ready.get("/identity/sources").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut sources = Vec::new();
        for (i, rec) in recorded_sources.iter().enumerate() {
            sources.push(SourceInput::new(format!("weights:shard-{}", i + 1), rec.get("sha256").and_then(Value::as_str).unwrap_or("")));
        }
        // A pack may have been made before or after the 2026-12-07 MTP re-upload of shard 1; both digests are the verified file (see
        // [`qwen4::accepted_hashes`]). The pack's identity carries the one it was made from, so the expected identity takes the
        // record's accepted digest; the per-shard confirmation below still checks the bytes.
        for (i, rec) in recorded_sources.iter().enumerate() {
            let sha = rec.get("sha256").and_then(Value::as_str).unwrap_or("");
            let Some(accepted) = qwen4::accepted_hash(i, sha) else { continue };
            if let Some(s) = expected.sources.iter_mut().find(|s| s.role == format!("weights:shard-{}", i + 1)) {
                s.sha256 = accepted.to_string();
            }
        }
        if let Some(c) = ready.get("/identity/converter").and_then(Value::as_object) {
            for (k, v) in c {
                sources.push(SourceInput::new(format!("converter:{k}"), v.as_str().unwrap_or("")));
            }
        }
        let commit = ready.str_at("/identity/engine/source").and_then(|s| s.rsplit(' ').next()).unwrap_or("");
        let flags = ready.get("/identity/flags").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        let recorded = Inputs {
            engine_id: "basalt".into(),
            engine_version: format!("{}+{commit}", ready.str_at("/identity/engine/version").unwrap_or("")),
            format_version: 1,
            prep_flags: flags,
            sources,
        };
        derived::require_same_identity(EngineId::Basalt, KIND, &ready, &recorded, &expected)?;
        let mut notes = Vec::new();
        for (i, pin) in GGUF_SHARDS.iter().enumerate() {
            let rec = recorded_sources.get(i).ok_or_else(|| Error::Unsupported(format!("The record names no source for shard {}; identity not confirmed.", i + 1)))?;
            let path = PathBuf::from(rec.get("path").and_then(Value::as_str).unwrap_or(""));
            let c = derived::confirm_source(&format!("weights:shard-{}", i + 1), &path, pin.size, qwen4::accepted_hashes(i), rec.get("sha256").and_then(Value::as_str), &ready, sink)?;
            // a digest Plinth computed here is remembered for this version of the file; one only read from a record is not
            if let Some(at) = c.hashed_at {
                model_digest::record_at(&self.library, &path, &c.sha256, model_digest::Origin::Import, at)?;
            }
            notes.push(format!("{}: {}", c.role, c.how));
        }
        let pack = ready.str_at("/pack").ok_or_else(|| Error::Unsupported("The record names no pack file.".into()))?;
        if Path::new(pack).file_name().map(|n| n.to_string_lossy() != pack).unwrap_or(true) {
            return Err(Error::Unsupported(format!("Unexpected pack name {pack:?} in the record.")));
        }
        let outs = vec![OutFile {
            from: ready.dir().join(pack),
            rel: PathBuf::from(pack),
            size: ready.get("/size").and_then(Value::as_u64).unwrap_or(0),
            sha256: ready.str_at("/sha256").map(str::to_string),
        }];
        derived::adopt(&self.library, EngineId::Basalt, KIND, &recorded, &expected, &ready, &outs, verify_output_hash, notes, sink)
    }
}

/// The RAM copy of the experts is the engine's call, not Plinth's: a launch sends no
/// `--resident-budget-gib` at all, and Basalt sizes the resident set itself from the RAM it
/// actually sees once its session and its (auto) expert cache are up.
///
/// (That is the change this constant's removal records: Plinth used to guess the value from the
/// free RAM it sampled before launch -- `clamp(free - 7.8 GiB, 0.25, 4.0)`, the "verified" 4.0
/// with a tenth-rounded fallback. On the owner's RTX 5070 Ti (16 GB) run
/// `20261209-224040-basalt` it sampled 11.0 GiB free, wrote `"resident-budget-gib": 3.2`, and the
/// engine -- after bringing the session up with an 8.25 GiB auto expert cache -- then saw only
/// 9.0 GiB free against a 7.6 GiB reserve and refused: `error: --resident-budget-gib 3.1 too
/// high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3`.
/// The engine's free-RAM view at that moment is lower than any pre-launch sample (its own slots
/// and cache are already committed), so no subtraction Plinth makes beforehand can stay below
/// the engine's line. The engine running with no resident budget at all is the measured-good
/// configuration: `docs/evidence/basalt-official-vs-ours/README.md` ran both packs with
/// "Basalt made its own RAM and expert plan (no resident budget)" and logged
/// `warning: the whole complement does not fit in RAM (...); the hottest 6.07 GiB are kept in
/// RAM` -- it degrades by keeping fewer experts, never by refusing to start.)
///
/// `resident-experts: false` + `mmap-experts: true` + `expert-cache: auto` stay exactly as
/// before; only the guessed budget key goes away. If a build ever refuses a start over a
/// budget anyway (a stale save, a hand-edited config), [`crate::basalt::is_budget_refusal`]
/// recognizes it and the retry launches again with the key omitted (see `retry_launch`).

/// Whether a failure is the engine refusing a resident budget it was given
/// (`--resident-budget-gib 3.1 too high: ...; max 1.3`), wherever the words arrived: in its
/// refusal body, in its log, or in the `error:` line Plinth now surfaces. The retry drops the
/// budget entirely rather than echoing the engine's `max` back, because that `max` is computed
/// against the free RAM of a session that has already exited: the restarted engine allows a
/// different (usually higher) value, and a value 0.1 below the old refusal is still a guess
/// that a busy machine can tip over again.
pub fn is_budget_refusal(failure: &str) -> bool {
    failure.contains("--resident-budget-gib") && failure.contains("too high")
}

/// Basalt's server answers `/health` before the engine behind it has loaded the model, and a refused
/// RAM budget only shows up as a 503 on the first request ("... too high ...; max 0.4; the next
/// request restarts it"). One one-token request makes that visible at start-up.
fn warm_up_request(port: u16, alias: &str, timeout: std::time::Duration) -> Result<()> {
    use std::io::{Read, Write};
    let fail = |reason: String| Error::StartFailed { reason, log_tail: String::new(), run_dir: None };
    let body = json!({ "model": alias, "messages": [{ "role": "user", "content": "Hi" }], "max_tokens": 1, "stream": false }).to_string();
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).map_err(|e| fail(format!("could not reach the engine: {e}")))?;
    let _ = s.set_read_timeout(Some(timeout));
    let req = format!(
        "POST /v1/chat/completions HTTP/1.1
Host: 127.0.0.1:{port}
Content-Type: application/json
Connection: close
Content-Length: {}

{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).map_err(|e| fail(format!("could not send the first request: {e}")))?;
    let mut text = String::new();
    let mut raw = Vec::new();
    // `Connection: close` ends the answer with the connection. A read timeout is a failure too.
    s.read_to_end(&mut raw).map_err(|e| fail(format!("the engine did not answer its first request: {e}")))?;
    text.push_str(&String::from_utf8_lossy(&raw));
    let status: u16 = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    if (200..300).contains(&status) {
        return Ok(());
    }
    let body = text.split("

").nth(1).unwrap_or("").trim();
    Err(fail(format!("the engine refused its first request (HTTP {status}): {}", body.chars().take(600).collect::<String>())))
}

/// The largest safe value the engine names when it refuses the one it was given
/// (`--resident-budget-gib 4.0 too high: ... max 3.3`).
pub fn engine_max_budget(failure: &str) -> Option<f64> {
    let at = failure.rfind("too high")?;
    let rest = &failure[at..];
    let m = rest.find("; max ")? + "; max ".len();
    let num: String = rest[m..].chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
    num.trim_end_matches('.').parse().ok()
}

/// What the stamp of a converted pack says about how it was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackMaker {
    pub dir: PathBuf,
    /// The Basalt version that made it, `v0.6.2`.
    pub made_by: String,
    pub prep_flags: Vec<String>,
    /// How many converter files the stamp records.
    pub converter_files: usize,
}

/// `Prepared` for a plan that uses the native NVFP4 pack as it is: nothing is derived from the GGUF, the pack is the artifact and
/// the fingerprint names its published digest.
fn native_prepared(plan: &PrepPlan, pack: &Path, sha: &str) -> Result<Prepared> {
    let port = free_port().map_err(|e| Error::Io { path: PathBuf::from("127.0.0.1"), source: e })?;
    Ok(Prepared {
        engine: EngineId::Basalt,
        model: plan.model.clone(),
        options: plan.options.clone(),
        build: plan.build.clone(),
        port,
        fingerprint: format!("basalt-native-{}", &sha[..16.min(sha.len())]),
        artifacts: BTreeMap::from([("pack".to_string(), pack.to_path_buf())]),
    })
}

/// The first `.basalt` file in a folder.
pub fn find_pack(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e == "basalt"))
}

/// The pack format version in the 64-byte header of a `.basalt` file (`<8sIIQ40s`: magic `BASALTMF`, then a u32).
pub fn pack_format_version(pack: &Path) -> Option<u32> {
    use std::io::Read;
    let mut head = [0u8; 12];
    std::fs::File::open(pack).ok()?.read_exact(&mut head).ok()?;
    (&head[..8] == b"BASALTMF").then(|| u32::from_le_bytes([head[8], head[9], head[10], head[11]]))
}

/// The pack format versions declared by a build's `tools/model_file.py`: `VERSION = N` is the build's current
/// container version (v0.10 writes it for a pack in parts, and its `ModelFile` accepts it), and `LEGACY_VERSION = M`
/// (when present) is the older single-file version it also reads and writes for a one-file pack. Only these
/// declarations are used; the build's version string and pack file names are never guessed from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatVersions {
    pub writes: u32,
    pub legacy: Option<u32>,
}

impl FormatVersions {
    /// Whether the build declares it reads format `version` (its current `VERSION` or its `LEGACY_VERSION`).
    pub fn reads(&self, version: u32) -> bool {
        version == self.writes || self.legacy == Some(version)
    }

    /// Whether the build declares it reads `pack` as the single-file container version Plinth's converted-pack path can
    /// verify and use (`pack_meta::VERSION`, 2). A build that writes and reads a newer container in parts does not make
    /// those multi-part packs supported here: this stays `false` for them so they are never claimed as usable.
    pub fn reads_single_file(&self, pack: u32) -> bool {
        pack == pack_meta::VERSION && self.reads(pack)
    }
}

fn format_declarations_in(model_file_py: &str) -> Option<FormatVersions> {
    let mut writes: Option<u32> = None;
    let mut legacy: Option<u32> = None;
    for line in model_file_py.lines() {
        let line = line.split('#').next().unwrap_or("");
        let Some((name, value)) = line.split_once('=') else { continue };
        let name = name.trim();
        let value = || value.trim().parse::<u32>().ok();
        match name {
            "VERSION" => {
                let v = value()?;
                if writes.is_some_and(|old| old != v) {
                    return None;
                }
                writes = Some(v);
            }
            "LEGACY_VERSION" => {
                let v = value()?;
                if legacy.is_some_and(|old| old != v) {
                    return None;
                }
                legacy = Some(v);
            }
            _ => {}
        }
    }
    let writes = writes?;
    if legacy.is_some_and(|legacy| legacy >= writes) {
        return None;
    }
    Some(FormatVersions { writes, legacy })
}

/// The written `VERSION = N` of a `model_file.py` (kept for callers that only need the build's current format).
pub fn format_version_in(model_file_py: &str) -> Option<u32> {
    format_declarations_in(model_file_py).map(|f| f.writes)
}

/// The `VERSION = N` and optional `LEGACY_VERSION = M` a `model_file.py` declares. `None` when `VERSION` is missing or
/// unreadable, when declarations conflict (different values for the same name), or when `LEGACY_VERSION` is not older
/// than `VERSION`.
pub fn format_versions_in(model_file_py: &str) -> Option<FormatVersions> {
    format_declarations_in(model_file_py)
}

/// The format versions a build declares in its `tools/model_file.py`; the imported v0.6.2 build keeps `tools` under `src`.
pub fn build_format_versions(build: &InstalledBuild) -> Option<FormatVersions> {
    ["tools", "src/tools"].iter().find_map(|d| std::fs::read_to_string(build.root.join(d).join("model_file.py")).ok()).and_then(|s| format_declarations_in(&s))
}

/// The written pack format version a build declares (its `tools/model_file.py`; the imported v0.6.2 build keeps `tools`
/// under `src`).
pub fn build_format_version(build: &InstalledBuild) -> Option<u32> {
    build_format_versions(build).map(|f| f.writes)
}

/// Why an existing derived Basalt pack cannot be reused for this GGUF build, when that is provable from the pack's
/// header and the build's `tools/model_file.py`. A format header Plinth can read that is not its single-file version 2
/// (including the v3 multi-part format), or a known build declaration that does not read the pack's format, is
/// refused; an unreadable pack header or an unreadable/conflicting build declaration is unknown and adds no new gate.
/// Native `.basalt` packs never call this: they do not use derived packs.
fn derived_pack_reuse_refusal(build: &InstalledBuild, dir: &Path) -> Option<Error> {
    let pack = find_pack(dir)?;
    let version = pack_format_version(&pack)?;
    let tail = "Plinth did not convert or switch anything and left the existing pack, stamp and verify marker unchanged.";
    if version != pack_meta::VERSION {
        let problem = if version == 3 {
            "its header is format version 3, which is written in parts, and Plinth does not support multi-part converted packs (only single-file format version 2)".to_string()
        } else {
            format!("its header is format version {version}, and Plinth only supports single-file format version 2 converted packs")
        };
        return Some(Error::Unsupported(format!("Plinth cannot reuse the existing converted Basalt pack {} with Basalt {}: {problem}. {tail}", pack.display(), build.build.version)));
    }
    let formats = build_format_versions(build)?;
    if formats.reads_single_file(version) {
        return None;
    }
    let declared = match formats.legacy {
        Some(legacy) => format!("VERSION = {}, LEGACY_VERSION = {legacy}", formats.writes),
        None => format!("VERSION = {}", formats.writes),
    };
    Some(Error::Unsupported(format!(
        "Plinth cannot reuse the existing converted Basalt pack {} with Basalt {}: the pack is single-file format version {version}, but this build's tools/model_file.py declares {declared}, which does not include reading that format. {tail}",
        pack.display(),
        build.build.version
    )))
}

/// Builds from v0.7.0 on refuse a config that still has `parallel` (the batch and slot options are gone).
pub fn has_parallel_key(version: &str) -> bool {
    crate::update::issues::compare_versions(version, "v0.7.0") == Some(std::cmp::Ordering::Less)
}

/// Whether Plinth can tell from `version` which converter and config shape the build takes: `v0.7.0` and later dropped
/// the `parallel` key of the config and the converter's `--no-draft`, and refuse a layer count that is not whole groups.
///
/// `false` for a version string that cannot be compared with `v0.7.0` at all (an unknown build, a hand-written
/// `engine.json`, another version format). Then nothing is known, and [`has_parallel_key`] answers for the newer shape
/// without the caller knowing it was a guess: every place that acts on that guess says so ([`pack_decisions`] for the
/// converter flags and the layer groups, `launch_notes` for the config key), because the engine refuses the other
/// shape in its own words. The official release route cannot produce such a string (its version comes from
/// [`RELEASE_EXE_PINS`] and is checked against `basalt --version`, which answers `v` + digits and dots).
pub fn version_shape_known(version: &str) -> bool {
    crate::update::issues::compare_versions(version, "v0.7.0").is_some()
}

#[cfg(test)]
pub(crate) fn config_json(pack: &Path, alias: &str, ctx: u32, port: u16, budget_gib: f64) -> String {
    config_json_for(pack, alias, ctx, port, Some(budget_gib), true, false, 0, false)
}

/// The run config. `vision` puts `"vision": "dynamic"` in the model entry: the pack holds the vision tower (a pack
/// converted with the projector, or a native pack whose own section table names `vision/mmproj`) and the engine encodes
/// pictures itself, inside the engine, on the main card, with no sidecar program. Without it the key is left out, and
/// Basalt's own default (`off`) applies: a pack with no tower has no pictures to read.
/// `gpu` is the graphics card the engine is told to use, as the number it knows (`0`, `1`, ...): the card Plinth's plan names, not
/// always the first one. Basalt's config has one card key, so a launch that may use several is started on the first of them and says
/// so in its notes ([`BasaltAdapter::launch_notes`]); nothing is refused.
/// `thinking_off` is the app's Settings switch ("API requests: no thinking unless asked", issue #194) as this start applies it: `true`
/// writes the model entry's `reasoning-effort` key, `false` leaves it out and the pack's own template decides. Basalt reads no
/// extra arguments (`serve --config` refuses them), so there is no argument of the person's to yield to here; the key is a model
/// entry of Basalt's own config format from v0.4.1 on (`docs/changelog/0.4.1.md`), and every build Plinth accepts is newer
/// (the pinned receipt v0.6.2, the releases v0.7.1/v0.7.2).
pub(crate) fn config_json_for(pack: &Path, alias: &str, ctx: u32, port: u16, budget_gib: Option<f64>, with_parallel: bool, vision: bool, gpu: usize, thinking_off: bool) -> String {
    // Plinth's own default: the word every launch wrote before issue #279, byte for byte.
    config_json_kv(pack, alias, ctx, port, budget_gib, with_parallel, vision, gpu, thinking_off, "fp16")
}

/// [`config_json_for`] with the model entry's `kv` word: the engine's own word for the conversation cache precision the
/// launch asks for (`fp16`, `int8`, `q4_0`, `nvfp4`), decided by [`crate::kvsupport`] from the build, the pack and the
/// launch. Nothing else about the entry changes: a launch that asks for nothing writes exactly what it always wrote.
pub(crate) fn config_json_kv(pack: &Path, alias: &str, ctx: u32, port: u16, budget_gib: Option<f64>, with_parallel: bool, vision: bool, gpu: usize, thinking_off: bool, kv: &str) -> String {
    config_json_with(pack, alias, ctx, port, budget_gib, with_parallel, vision, gpu, thinking_off, kv, None)
}

/// [`config_json_kv`] with the request slots the person asked for (`max-running`, one instance's concurrency, 1..64).
///
/// `None` writes nothing: the engine's own default applies, and it differs by build (v0.7.1: the model's most, up to 64;
/// v0.7.2 and later: 1). Plinth does not choose a number for the person and does not guess video memory from it. `Some(n)`
/// writes the person's own value — `parallel` for a v0.6.2 build (the old name of the same count, kept at 1 when nothing is
/// asked, as before) and `max-running` for v0.7.0 and later.
pub(crate) fn config_json_with(pack: &Path, alias: &str, ctx: u32, port: u16, budget_gib: Option<f64>, with_parallel: bool, vision: bool, gpu: usize, thinking_off: bool, kv: &str, max_running: Option<u32>) -> String {
    let mut model = json!({ "model": pack.to_string_lossy(), "alias": alias, "gpu": gpu.to_string(), "kv": kv });
    if with_parallel {
        model["parallel"] = json!(max_running.unwrap_or(1));
    }
    if vision {
        model["vision"] = json!("dynamic");
    }
    if thinking_off {
        // the level for a request that names none (`serve/config.py`, MODEL_OPTIONS; `serve/service.py`, `thinking_kwargs`: a request
        // that names its own effort or thinking switch keeps it). "none" is the word its own --reasoning-effort takes.
        model["reasoning-effort"] = json!("none");
    }
    // `resident-budget-gib` is only written when a value is given (`Some`): a launch gives
    // none, so the key is absent and the engine sizes the resident set itself (see above).
    // Omitting beats sending 0 or a guess: the engine's own default is the measured path.
    let mut engine = json!({ "max-context": ctx, "resident-experts": false, "mmap-experts": true, "expert-cache": "auto" });
    if let Some(b) = budget_gib {
        engine["resident-budget-gib"] = json!(b);
    }
    // v0.7.0 and later: the slot count of this one instance (vLLM's `max_num_seqs`), written only when the person set it.
    // The older `parallel` key above is the same count under its old name and is not written twice.
    if !with_parallel {
        if let Some(n) = max_running {
            engine["max-running"] = json!(n);
        }
    }
    serde_json::to_string_pretty(&json!({
        "version": 2,
        "models": [model],
        "engine": engine,
        "server": { "host": "127.0.0.1", "port": port },
    }))
    .expect("json")
}

/// Forked resident-expert controls for native Basalt packs. The upstream writer deliberately kept
/// `resident-experts: false` + `mmap-experts: true` for every machine; on an 8 GB card with 32 GB of
/// system RAM that leaves most experts on the SSD and makes verification windows miss their deadline.
///
/// These keys are written only when the person set the corresponding tuning field, so a launch
/// without them stays byte-for-byte the upstream configuration.
pub(crate) fn apply_resident_tuning(contents: &str, tuning: &Tuning) -> String {
    let Ok(mut root) = serde_json::from_str::<Value>(contents) else {
        return contents.to_string();
    };
    let Some(engine) = root.get_mut("engine").and_then(Value::as_object_mut) else {
        return contents.to_string();
    };
    if let Some(on) = tuning.resident_experts {
        if on {
            // The resident copy replaces the plain file mapping. Leaving both would let the
            // mapping switch win and silently disable the RAM tier.
            engine.remove("mmap-experts");
            engine.insert("resident-experts".into(), json!(true));
        } else {
            engine.insert("resident-experts".into(), json!(false));
        }
    }
    if let Some(gib) = tuning.resident_budget_gib {
        engine.insert("resident-budget-gib".into(), json!(gib));
    }
    if let Some(mib) = tuning.checkpoint_pool_mib {
        engine.insert("checkpoint-pool-mib".into(), json!(mib));
    }
    if let Some(on) = tuning.fit_max_tokens {
        engine.insert("fit-max-tokens".into(), json!(on));
    }
    if let Some(n) = tuning.spec {
        engine.insert("spec".into(), json!(n));
    }
    serde_json::to_string_pretty(&root).unwrap_or_else(|_| contents.to_string())
}

/// What the generated config says about one instance's request slots (`max-running`, 1..64), in the engine's own words for
/// this build: the person's own number when they set one, or the fact that nothing is written and the engine's own default
/// decides. `parallel` is the v0.6.2 name of the same count, not a second setting and never the number of model instances.
fn max_running_sentence(version: &str, opts: &LaunchOptions) -> String {
    let v = version.trim_start_matches('v');
    let old_key = has_parallel_key(version);
    let key = if old_key { "parallel" } else { "max-running" };
    match (opts.tuning.parallel, old_key) {
        (Some(n), _) => format!(
            "The generated config asks Basalt {v} for {n} request slot(s) at once (`{key}: {n}`): the concurrent requests of the one instance Plinth starts, not {n} model instances."
        ),
        (None, true) => format!("The generated config keeps `parallel: 1` for Basalt {v} (the old name of this request-slot count): one request at a time, as before."),
        (None, false) if version == "v0.7.1" => format!(
            "The generated config does not set `max-running`, so Basalt {v}'s own default applies: the model's most, up to 64 request slots of the one instance Plinth starts (not more model instances). Basalt's start log says how many the card holds; Plinth writes a number only when you set Requests at once (1..64)."
        ),
        (None, false) if version == "v0.7.2" || version == "v0.7.3" => format!(
            "The generated config does not set `max-running`, so Basalt {v}'s own default applies: 1 request slot at a time for the one instance Plinth starts. Set Requests at once (1..64) to write a value."
        ),
        (None, false) => format!("The generated config does not set `max-running`, so Basalt {v}'s own default applies to the one instance Plinth starts. Set Requests at once (1..64) to write a value."),
    }
}

/// The plan sentence for the one build whose own default is more than the single request Plinth's measurements served:
/// v0.7.1's `max-running` defaults to the model's most (up to 64). Nothing is written or guessed; saying it is the fix, so a
/// start that runs more slots than the evidence covered is never a silent difference from the measured configuration.
fn max_running_plan_warning(version: &str, opts: &LaunchOptions) -> Option<String> {
    (opts.tuning.parallel.is_none() && version == "v0.7.1").then(|| {
        "Basalt 0.7.1's own default for `max-running` is the model's most (up to 64), and the generated config does not set it. That is the concurrent request slots of the one instance Plinth starts, not more model instances; the engine's start log says how many its KV pool holds beside a whole `max-context` conversation. Plinth's measurements of this model passed `--max-running 1`. Set Requests at once (1..64) in Parameters to write a value yourself; Plinth does not write one on its own.".to_string()
    })
}

/// What a plan says about the conversation cache precision this launch asks for: the engine's own word Plinth will write
/// into the config's model entry, and every reason the judge has (issue #279). A plan reads the pack's own metadata but
/// runs no program of the engine, so the build's flag list is unknown here; the start reads it and says so again.
fn kv_plan_warnings(build: &InstalledBuild, model: &ModelFiles, opts: &LaunchOptions) -> Vec<String> {
    let Some(requested) = opts.tuning.cache_type else { return Vec::new() };
    let decision = kv_decision_for(build, model, opts, false);
    let mut out = vec![match decision.word {
        Some(word) if decision.applied == Some(requested) => format!("The conversation cache precision is {word}: Plinth writes `kv: \"{word}\"` in the model entry of the generated basalt_config.json (the requested value; a running Basalt does not report the precision it uses over HTTP)."),
        Some(word) => format!("The conversation cache precision {} is not written: Plinth writes `kv: \"{word}\"` instead.", requested.as_str()),
        None => return Vec::new(),
    }];
    out.extend(decision.sentences());
    out
}

/// What the parameter catalog can say about the conversation cache precision of one Basalt model: the build that would
/// start it and the pack's own metadata, read without running any program of the engine (a catalog request never starts
/// one, so the build's own flag list stays unknown here and the start reads it).
pub fn kv_facts_of(lib: &Library, model: &ModelFiles) -> kvsupport::Facts {
    match BasaltAdapter::new(lib.clone()).installed().into_iter().next() {
        Some(build) => kv_facts(&build, model, false),
        None => kvsupport::Facts {
            pack: native_pack::is_basalt_pack(model).then(|| pack_meta::read(model.first()).ok()).flatten(),
            native_pack: native_pack::is_basalt_pack(model),
            cards: kvsupport::Evidence::Known(1),
            ..kvsupport::Facts::default()
        },
    }
}

/// The model entry's `kv` word of the config a launch writes, and every reason, from the one judge
/// ([`crate::kvsupport`]). `probe` allows running the build's own `--list-flags` (which touches no GPU and is what the
/// engine's own `serve` does); a preview passes `false` and gets `Unknown` instead, never a program.
fn kv_decision(prepared: &Prepared, probe: bool) -> kvsupport::Decision {
    kv_decision_for(&prepared.build, &prepared.model, &prepared.options, probe)
}

/// The decision of one launch, from the same writer the config comes from, so a plan, the launch notes and the config
/// cannot disagree about what is written.
fn kv_decision_for(build: &InstalledBuild, model: &ModelFiles, opts: &LaunchOptions, probe: bool) -> kvsupport::Decision {
    // The `kv-resident` fact is read from the **keys** of a config this same writer builds for this launch — never from
    // its text, so a model path or an alias that happens to hold the word decides nothing.
    let written = config_json_kv(model.first(), "", 2048, 0, None, has_parallel_key(&build.build.version), vision_on(opts), 0, control::thinking_off_by_default(), "fp16");
    let facts = kvsupport::Facts { kv_resident: config_kv_resident(&written), ..kv_facts(build, model, probe) };
    kvsupport::decide(EngineId::Basalt, opts.tuning.cache_type, &facts)
}

/// Whether a Basalt config carries an **effective** `kv-resident` setting: a real key of the engine block or of a model
/// entry, in the engine's own spelling (`kv-resident`, or `kv_resident` as a file may write it), whose value turns it on.
/// `0`, `false`, `off` and an empty word are off, as the engine reads them (`docs/configuration/index.md`: cells, or 0).
/// The text of a path, an alias or any other value is never looked at: only a key decides.
pub(crate) fn config_kv_resident(config: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(config) else { return false };
    let on = |entry: Option<&Value>| {
        let Some(value) = entry.and_then(|e| e.get("kv-resident").or_else(|| e.get("kv_resident"))) else { return false };
        match value {
            Value::Number(n) => n.as_f64().is_some_and(|x| x > 0.0),
            Value::Bool(b) => *b,
            Value::String(s) => {
                let s = s.trim();
                !s.is_empty() && s != "0" && !s.eq_ignore_ascii_case("off") && !s.eq_ignore_ascii_case("false") && !s.eq_ignore_ascii_case("none")
            }
            // a list or an object of cells is not something this engine documents; say so by treating it as on
            Value::Array(_) | Value::Object(_) => true,
            Value::Null => false,
        }
    };
    on(v.get("engine")) || v.get("models").and_then(Value::as_array).is_some_and(|models| models.iter().any(|m| on(Some(m))))
}

/// What the judge is given for one Basalt launch: the build's own version, backend and flag list, and the pack's own
/// `meta` section. Basalt's config names exactly one card and Plinth writes no `kv-resident` key, so those two facts are
/// what this launch writes (the guard in [`BasaltAdapter::spec_with_budget`] proves the second one on the config itself).
fn kv_facts(build: &InstalledBuild, model: &ModelFiles, probe: bool) -> kvsupport::Facts {
    kvsupport::Facts {
        build_version: Some(build.build.version.clone()),
        backend: Some(build.build.backend),
        kv_flag: build_kv_flag(build, probe),
        pack: native_pack::is_basalt_pack(model).then(|| pack_meta::read(model.first()).ok()).flatten(),
        native_pack: native_pack::is_basalt_pack(model),
        cards: kvsupport::Evidence::Known(1),
        kv_resident: false,
        ninfer: None,
    }
}

/// The build's own `--list-flags` answer, read once per executable and remembered for this process: `true` when the
/// build lists `--kv`. `probe = false` reads only what was already answered (a preview runs no program of the engine);
/// nothing is ever guessed from the version.
fn build_kv_flag(build: &InstalledBuild, probe: bool) -> kvsupport::Evidence<bool> {
    static ASKED: std::sync::OnceLock<std::sync::Mutex<BTreeMap<PathBuf, bool>>> = std::sync::OnceLock::new();
    let cache = ASKED.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    if let Some(known) = cache.lock().ok().and_then(|m| m.get(&build.server_exe).copied()) {
        return kvsupport::Evidence::Known(known);
    }
    if !probe {
        return kvsupport::Evidence::Unknown;
    }
    match list_flags_of(&build.server_exe) {
        Some(flags) => {
            let has = flags.iter().any(|f| f == "--kv");
            if let Ok(mut m) = cache.lock() {
                m.insert(build.server_exe.clone(), has);
            }
            kvsupport::Evidence::Known(has)
        }
        // the build could not be asked: unknown, never a "no"
        None => kvsupport::Evidence::Unknown,
    }
}

/// `basalt --list-flags` (the engine's own flag check, `serve/config.py: engine_flags_of`): the long flags it prints
/// before anything touches CUDA. `None` when the program cannot be run or answers nothing.
fn list_flags_of(exe: &Path) -> Option<Vec<String>> {
    use std::process::{Command, Stdio};
    let mut child = Command::new(exe).arg("--list-flags").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().ok()?;
    let start = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                break;
            }
            Ok(None) if start.elapsed() < std::time::Duration::from_secs(15) => std::thread::sleep(std::time::Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let out = child.wait_with_output().ok()?;
    let flags: Vec<String> = String::from_utf8_lossy(&out.stdout).split_whitespace().filter(|w| w.starts_with("--")).map(str::to_string).collect();
    (!flags.is_empty()).then_some(flags)
}

/// One folder the scan found, fully resolved.
struct Scanned {
    version: String,
    commit: Option<String>,
    root: PathBuf,
    exe: PathBuf,
    recognition: String,
    components: BTreeMap<String, PathBuf>,
    missing: Vec<String>,
    size: u64,
}

impl BasaltAdapter {
    /// [`EngineAdapter::import`] with the release exe pins given: the pin table alone decides which official release a folder is
    /// (size and SHA-256 of `bin/basalt.exe`), so a fixture can be imported with a test pin instead of a 272 MB stand-in. Nothing
    /// else about the import decision differs, and a release build ships only the real pins.
    fn import_with_pins(&self, found: &FoundBuild, pins: &[(&str, u64, &str)], sink: &dyn Progress) -> Result<InstalledBuild> {
        // Which route recognised this folder? The pinned receipt route keeps its exact check and layout; an official
        // release folder is recognised by its pinned exe hash (and, on the real scan, its `--version` answer), then by the
        // library's own install records.
        let is_pinned = detect_build(&found.root).is_some();
        let release = if is_pinned { None } else { detect_release_with(&found.root, &found.server_exe, pins).or_else(|| self.detect_release_by_record(&found.root, &found.server_exe)) };
        self.import_recognised(found, is_pinned, release, pins, sink)
    }

    /// The import itself, once a route has recognised the folder: `is_pinned` for the pinned build (its receipt and
    /// executable hash), or the `release` a release route established — the pinned table, the library's own install
    /// records, or an explicit verification against the official package ([`official`]). Nothing else about the import
    /// differs between the routes: the same links, the same record, the same refusals.
    pub(crate) fn import_recognised(&self, found: &FoundBuild, is_pinned: bool, release: Option<ReleaseFolder>, pins: &[(&str, u64, &str)], sink: &dyn Progress) -> Result<InstalledBuild> {
        if !is_pinned && release.is_none() {
            return Err(Error::Unsupported(format!(
                "{} is neither the pinned Basalt {VERSION} build (BUILD-RECEIPT.json / executable hash) nor an official Basalt release (bin/basalt.exe SHA-256). Recognised releases: {}. A later official release is recognised once Plinth has installed that release itself from a checksum it trusts (`plinth engine update`), which records its executable in this library. A folder of a release Plinth has never installed here can be checked against the official package with `plinth engine import --engine basalt --verify-official <folder> --release <tag>`, which shows the release, where its checksum comes from and what fetching the package would transfer, and downloads no engine package until you confirm (the release and its checksum may be looked up online).",
                found.root.display(),
                pins.iter().map(|(v, _, _)| *v).collect::<Vec<_>>().join(", ")
            )));
        }
        // Python, the converter and the CUDA runtime are not required here (issue #124). The converter and Python are inputs of
        // a *conversion* (a GGUF into a `.basalt` pack), and an official release zip carries neither; the CUDA runtime is only
        // needed when the engine's own loader does not find the DLLs elsewhere. A build that lacks them still imports: what it
        // records is what was found, the plan warns about the rest, and a start that cannot load says so in the engine's own
        // words. Only the identity above (the receipt, or the pinned release exe hash) decides whether this folder is a build.
        let comp = |k: &str| found.components.get(k).cloned();
        // The converter and runtime may be Plinth's own pinned components: record those by library-relative path so a
        // moved library still finds them, exactly as a downloaded build records them.
        let lib_converter = comp("converter_dir").and_then(|p| crate::install::basalt_converter_for(&self.library, &found.version).filter(|c| *c == p));
        let lib_runtime = comp("runtime_dir").and_then(|p| crate::install::basalt_runtime_dir(&self.library).filter(|r| *r == p));
        let r = &found.root;
        // The executable and its serve tree are the layout the identity check recognised; a build that lacks one of the folders is
        // refused here, in one sentence (a start could not run it), and a file a release merely ships beside them (the probe
        // helper, the licence files) is linked only when it is there (issue #124: a missing optional file is not a reason to
        // refuse a folder).
        let (exe_rel, parts, version) = if is_pinned {
            (
                PathBuf::from("src/bin/basalt.exe"),
                [("src/bin/basalt-probe.exe", r.join("src").join("bin").join("basalt-probe.exe")), ("src/LICENSE", r.join("src").join("LICENSE")), ("src/THIRD_PARTY_LICENSES", r.join("src").join("THIRD_PARTY_LICENSES"))],
                VERSION.to_string(),
            )
        } else {
            let found_rel = release.expect("checked above");
            (
                PathBuf::from("bin/basalt.exe"),
                [("bin/basalt-probe.exe", r.join("bin").join("basalt-probe.exe")), ("LICENSE", r.join("LICENSE")), ("THIRD_PARTY_LICENSES", r.join("THIRD_PARTY_LICENSES"))],
                found_rel.version,
            )
        };
        let missing = missing_serve_tree(r, &exe_rel);
        if !missing.is_empty() {
            return Err(Error::Unsupported(format!(
                "{} is not a whole Basalt build: {} beside {}. The serve tree is what the engine reads its profiles and tools from; nothing was imported.",
                found.root.display(),
                missing.join(", "),
                exe_rel.display()
            )));
        }
        let mut items = exe_and_serve_items(r, &exe_rel);
        // v0.8.0's server checks its Python environment against `uv.lock` at the build root, and `uv sync --locked` needs
        // `pyproject.toml` beside it. An import links only the folders above unless these files are brought with them.
        if !is_pinned {
            for name in ["uv.lock", "pyproject.toml"] {
                let from = r.join(name);
                if from.is_file() {
                    items.push(LinkItem { from, to: PathBuf::from(name) });
                }
            }
        }
        for (to, from) in parts {
            if from.exists() {
                items.push(LinkItem { from, to: PathBuf::from(to) });
            }
        }
        if is_pinned {
            items.push(LinkItem { from: r.join("BUILD-RECEIPT.json"), to: "BUILD-RECEIPT.json".into() });
        }
        let mut linked: Vec<(String, PathBuf)> = Vec::new();
        let mut library_components: Vec<(String, PathBuf)> = Vec::new();
        let root = self.library.root().to_path_buf();
        if let Some(conv) = comp("converter_dir") {
            match &lib_converter {
                Some(_) => library_components.push(("converter_dir".into(), PathBuf::from(components_rel(&root, &conv)))),
                None => {
                    items.push(LinkItem { from: conv, to: "converter".into() });
                    linked.push(("converter_dir".into(), "converter".into()));
                }
            }
        }
        // The CUDA 13 libraries the scan found, one record per name (issue #124). Each is linked beside the executable it
        // loads from — `<build>/bin` or `<build>/src/bin` — because Windows searches a program's own folder first: the engine
        // then starts with nothing on `PATH`, and no copy of the runtime is made for it (a hard link is the same bytes).
        let exe_dir_rel = exe_rel.parent().map(Path::to_path_buf).unwrap_or_default();
        let mut dll_dirs: Vec<PathBuf> = Vec::new();
        let found_dlls: Vec<(String, PathBuf)> =
            found.components.iter().filter_map(|(k, v)| k.strip_prefix(engine_build::RUNTIME_DLL_KEY).map(|n| (n.to_string(), v.clone()))).collect();
        for (name, src) in &found_dlls {
            let to = exe_dir_rel.join(name);
            items.push(LinkItem { from: src.clone(), to: to.clone() });
            if let Some(d) = src.parent().filter(|d| !dll_dirs.contains(&d.to_path_buf())) {
                dll_dirs.push(d.to_path_buf());
            }
            linked.push((format!("{}{name}", engine_build::RUNTIME_DLL_KEY), to));
        }
        // A release can ship libraries beside its executable that Plinth does not name (a C++ redistributable, a helper DLL),
        // and the executable loads those from its own folder too. When the runtime folder is the executable's own folder, every
        // other DLL in it is linked beside the build's executable as well — linked, never copied, and not recorded as a component
        // (only the named CUDA ones are).
        if let Some(rt) = comp("runtime_dir").filter(|rt| *rt == r.join(&exe_dir_rel)) {
            for e in std::fs::read_dir(&rt).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !name.to_ascii_lowercase().ends_with(".dll") || found_dlls.iter().any(|(n, _)| n.eq_ignore_ascii_case(&name)) {
                    continue;
                }
                if e.path().is_file() {
                    items.push(LinkItem { from: e.path(), to: exe_dir_rel.join(&name) });
                }
            }
        }
        if let Some(rt) = comp("runtime_dir") {
            // The DLLs were either beside the executable already or somewhere else; in the first case the runtime folder the
            // build records is the executable's own (the files are linked above), and no second copy of it is made.
            let beside_the_exe = !found_dlls.is_empty() && (rt == r.join(&exe_dir_rel) || dll_dirs.contains(&rt));
            match &lib_runtime {
                Some(_) => library_components.push(("runtime_dir".into(), PathBuf::from(components_rel(&root, &rt)))),
                None if beside_the_exe => linked.push(("runtime_dir".into(), exe_dir_rel.clone())),
                None => {
                    items.push(LinkItem { from: rt, to: "runtime".into() });
                    linked.push(("runtime_dir".into(), "runtime".into()));
                }
            }
        }
        let external_components: Vec<(String, PathBuf)> = comp("python").map(|py| vec![("python".into(), py)]).unwrap_or_default();
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Basalt, version, backend: Backend::Cuda13 },
            commit: found.commit.clone(),
            server_exe_rel: exe_rel.clone(),
            linked_components: linked,
            external_components,
            library_components,
            imported_from: found.root.clone(),
        };
        engine_build::import_build(&self.library, &meta, &items, sink)
    }
}

impl EngineAdapter for BasaltAdapter {
    fn id(&self) -> EngineId {
        EngineId::Basalt
    }

    fn probe_support(&self, hw: &HardwareFacts) -> Support {
        let (level, why) = GATE.check(hw);
        let mut reasons = vec![
            format!(
                "The official release v0.7.1 loaded this model here from a pack of its own, which Plinth converts with steps of its own (the trunk adapter, the re-encoding of the down-expert tensors its MoE kernels do not read, and the MTP drafter); it refuses the pack v0.6.2 made. The build {VERSION} (commit {}) is the one the first checks used and stays installed.",
                &COMMIT[..8]
            ),
            "The build was compiled only for RTX 50-series cards.".to_string(),
        ];
        reasons.extend(why);
        let level = if level == SupportLevel::Works { SupportLevel::Limited } else { level };
        qwen4::support(level, qwen4::scope_sentence("Basalt", WHAT), reasons)
    }

    fn probe_model(&self, model: &ModelFiles, hw: &HardwareFacts) -> Support {
        let base = self.probe_support(hw);
        // A `.basalt` pack is Basalt's file: any of them is offered. The published pack is verified and gets no
        // warning; any other — an upstream or third-party pack whose bytes Plinth cannot confirm — is offered as
        // unverified, named by its file, size and recorded digest when there is one. Whether Basalt can load it is
        // Basalt's answer at start, never a Plinth pre-check on its digest.
        if native_pack::is_basalt_pack(model) {
            if native_pack::is_verified(&self.library, model) {
                return base;
            }
            let file = model.first();
            let size = std::fs::metadata(file).map(|m| m.len()).unwrap_or(model.total_bytes);
            let sha = model_digest::known(&self.library, file);
            let mut s = base;
            s.warnings.push(native_pack::unverified_sentence(file, size, sha.as_deref()));
            return s;
        }
        match qwen4::require_gguf("Basalt", model) {
            Ok(()) => {
                let mut warnings = qwen4::gguf_warnings("Basalt", model);
                let version = self.installed().first().map(|b| b.build.version.clone()).unwrap_or_else(|| VERSION.to_string());
                if let Some(g) = layer_groups_problem(&version, &model.facts) {
                    warnings.push(format!("{} Plinth converts the file anyway and the engine decides at start.", layer_groups_sentence(&version, g)));
                }
                qwen4::gguf_support(&self.library, base, model, "Basalt", warnings)
            }
            Err(why) => Support { level: SupportLevel::Unsupported, reasons: vec![why], warnings: Vec::new() },
        }
    }



    fn discover_existing(&self) -> Vec<FoundBuild> {
        self.discover_with(true)
    }

    /// The scan reads receipts, hashes the executable and (for an official release folder) asks it `--version`;
    /// it never starts a server. The read-only scan hashes and lists by what is on disk alone.
    fn discover_existing_readonly(&self) -> Vec<FoundBuild> {
        self.discover_with(false)
    }

    /// The folders that hold a `basalt.exe` no route recognises, each with the concrete reason (issue #124: a folder someone
    /// pointed Plinth at is listed with what would make it usable, instead of being silently left out). Read-only: nothing
    /// in such a folder is started, nothing is downloaded and nothing is imported.
    fn discover_rejected(&self) -> Vec<RejectedBuild> {
        self.scan_all(false).1
    }

    /// The builds and the folders that are not (yet) builds, in one pass: hashing an engine executable twice per refresh
    /// would be paid by every refresh.
    fn discover_with_rejected(&self) -> (Vec<FoundBuild>, Vec<RejectedBuild>) {
        self.scan_all(false)
    }

    fn recommend_build(&self, hw: &HardwareFacts) -> Option<BuildRef> {
        GATE.package(hw).map(|backend| BuildRef { engine: EngineId::Basalt, version: crate::assets::BASALT_RELEASE_VERSION.into(), backend })
    }

    fn install(&self, version: &BuildRef, sink: &dyn Progress) -> Result<InstalledBuild> {
        if version.backend != Backend::Cuda13 {
            return Err(Error::Unsupported("Basalt is installed for CUDA 13 only (an NVIDIA RTX 50-series card).".into()));
        }
        install::with_ctx_and_mirrors(&self.library, &self.downloader, &self.mirrors, sink, install::install_basalt)
    }

    fn import(&self, found: &FoundBuild, sink: &dyn Progress) -> Result<InstalledBuild> {
        // The release exe pins are the identity rule; `import_with_pins` takes them so a test folder can use a fixture pin.
        self.import_with_pins(found, RELEASE_EXE_PINS, sink)
    }

    fn installed(&self) -> Vec<InstalledBuild> {
        engine_build::installed_builds(&self.library, EngineId::Basalt)
    }

    fn presets(&self) -> Vec<Preset> {
        vec![
            Preset {
                id: PresetId::Balanced,
                label: "Verified settings".into(),
                summary: "The settings Basalt was proven with: a conversation length of 2,048 tokens.".into(),
            },
            Preset { id: PresetId::LowVram, label: "Shorter conversation".into(), summary: "Same settings with a conversation length of 1,024 tokens.".into() },
        ]
    }

    /// Pictures reach Basalt through the converted pack's own `vision/mmproj` section (the projector is a converter input, see
    /// [`BasaltAdapter::pack_inputs_for`]); the plan states what the pack does with them and what it costs.
    fn supports_vision(&self) -> bool {
        true
    }

    fn plan(&self, model: &ModelFiles, opts: &LaunchOptions) -> Result<PrepPlan> {
        // Basalt is started with a generated config file, not an argument line, so it takes no extra arguments: refuse
        // them whole here, so a saved profile (or a CLI flag) says why instead of the arguments being dropped silently
        check_extra_args_for(EngineId::Basalt, false, &opts.extra_args).map_err(Error::Unsupported)?;
        // The seven new words are llama.cpp b12971's. A saved profile that asks for one here is refused with a sentence,
        // not written as a word this engine never listed.
        if let Some(c) = opts.tuning.cache_type {
            c.check_for(EngineId::Basalt).map_err(Error::Unsupported)?;
        }
        // A `.basalt` pack is a model of its own and is planned as it is: the published pack (verified), or any
        // other pack the user already has (unverified — named by its file, size and digest, and Basalt decides at
        // load). A GGUF, whatever its name or architecture, is never replaced by it; it converts below.
        if native_pack::is_basalt_pack(model) {
            let pack = model.first().to_path_buf();
            let build = self.pick_build(opts)?;
            let verified = native_pack::is_verified(&self.library, model);
            let mut warnings = vec!["The engine's result is recorded as it is, including a failed load.".to_string()];
            warnings.extend(missing_part_warnings(&build));
            warnings.extend(kv_plan_warnings(&build, model, opts));
            // `basalt_mtp` decides a conversion, not this pack: a native pack is run as it is and carries whatever drafter
            // its publisher put in it. Said, never silently ignored.
            if mtp_choice_of(model) != MtpChoice::Auto {
                warnings.push(format!(
                    "This is a native .basalt pack, used as it is: `basalt_mtp: \"{}\"` changes only how Plinth converts a GGUF, so it has no effect on this pack (the pack carries whatever drafter its publisher put in it, and Basalt's own default decides).",
                    mtp_choice_of(model).as_str()
                ));
            }
            if let Some(w) = max_running_plan_warning(&build.build.version, opts) {
                warnings.push(w);
            }
            let mut steps = vec![
                if verified {
                    format!("Run {} as it is (the published SHA-256 is checked; no conversion, and no GGUF file is read).", native_pack::MODEL_NAME)
                } else {
                    format!("Run {} as it is (no conversion, and no GGUF file is read). Plinth has not verified these bytes; Basalt decides at load.", pack.display())
                },
                format!("Start Basalt {} with a generated basalt_config.json.", build.build.version),
            ];
            if !verified {
                let size = std::fs::metadata(&pack).map(|m| m.len()).unwrap_or(model.total_bytes);
                let sha = model_digest::known(&self.library, &pack);
                warnings.push(native_pack::unverified_sentence(&pack, size, sha.as_deref()));
            }
            // A pack is used as it is: Plinth does not convert it, so it cannot put a tower in it, and a projector file
            // beside it or chosen by hand is not what the engine reads. What the start writes into the run config's
            // `vision` key is the pack's own fact (its section table) with the person's own choice on top — never the
            // extension (issue #282).
            let plan_options = opts.clone();
            let (_, why) = native_vision_written(&pack, opts.mmproj.as_ref());
            if let Some(MmprojChoice::File(p)) = &opts.mmproj {
                warnings.push(format!(
                    "This pack is used as it is: Plinth does not convert it, so the vision projector {} you chose is not put into it (the pack has whatever pictures its publisher converted in). {why}",
                    p.display()
                ));
            }
            steps.push(format!("Pictures: {why}"));
            return Ok(PrepPlan {
                engine: EngineId::Basalt,
                model: model.clone(),
                options: plan_options,
                build,
                steps,
                extra_disk_bytes: 0,
                warnings,
                derived: None,
                write_cap: None,
                input_identity: Some(qwen4::input_identity(&self.library, model)),
                native_pack: Some(pack),
            });
        }
        qwen4::require_gguf("Basalt", model).map_err(Error::Unsupported)?;
        // the one projector pairing of this plan (the same the build is picked with): the sentence below, the pack's identity and
        // the conversion are all built from it, and it is pinned in the plan's options so that a second resolution cannot pick
        // another file
        let pairing = crate::vision::resolve(model.first(), opts.mmproj.as_ref());
        let projector = pairing.file.clone();
        let (build, other_build) = self.pick_build_for(opts, model)?;
        let pinned_vision = Some(match &projector {
            Some(file) => MmprojChoice::File(file.clone()),
            None => MmprojChoice::Off,
        });
        let input_identity = Some(qwen4::basalt_input_identity(&self.library, model, pinned_vision.as_ref()));
        // A GGUF is always its own conversion on Basalt. The native pack is offered as a separate model on the prepare page and in
        // the notice (see `native_pack::offer`); it is never planned, prepared or started in place of this file.
        let (adapter, rq, mtp_plan, model_warnings) = pack_decisions(&build.build.version, model)?;
        let (dir, st) = self.pack_status_for(&build, model, projector.as_deref())?;
        if let Some(refused) = derived_pack_reuse_refusal(&build, &dir) {
            return Err(refused);
        }
        let mut steps = vec!["Basalt reads the converted pack; the GGUF files are not needed while it runs.".to_string()];
        let mut warnings = vec!["The engine's result is recorded as it is, including a failed load.".to_string()];
        warnings.extend(model_warnings);
        warnings.extend(missing_part_warnings(&build));
        warnings.extend(qwen4::content_warnings(&self.library, "Basalt", model));
        warnings.extend(other_build);
        warnings.extend(kv_plan_warnings(&build, model, opts));
        if let Some(w) = max_running_plan_warning(&build.build.version, opts) {
            warnings.push(w);
        }
        // pictures: the tower is a *converter* input (the pack's own `vision/mmproj` section), so the plan says what the pack becomes
        // and what it costs - after the steps that make it, the way the Strata plans end with their picture sentence.
        // `--no-vision` is what every pack made before this was converted with, and an existing pack stays the pack it is:
        // turning pictures on converts again.
        warnings.extend(pairing.warnings.iter().cloned());
        // a projector that is there but not used is said plainly instead of dropped in silence: the pack has no tower, the engine
        // itself reads pictures fine from a pack that has one
        if !pairing.is_on() {
            if let Some(found) = crate::vision::sibling_mmproj(model.first()).or_else(|| match &opts.mmproj {
                Some(MmprojChoice::File(p)) => Some(p.clone()),
                _ => None,
            }) {
                warnings.push(format!(
                    "The Basalt pack is converted without the vision tower (--no-vision), so this model runs text only on Basalt: the vision projector {} is not used by this pack.",
                    found.file_name().map_or_else(|| found.display().to_string(), |n| n.to_string_lossy().into_owned())
                ));
            }
        }
        let mut extra = 0;
        let mut derived_plan = None;
        // a pack stamped under an older verify rule is kept and checked again: its body is not converted again
        let reverify = st.usable() && !pack_verified(&dir);
        if st.usable() && !reverify {
            steps.push(format!("Use the converted pack in {} (stamp checked).", dir.display()));
        } else {
            let d = convert::plan(&self.library, &self.pack_job(&build, model, projector.as_deref())?)?;
            steps.push(if reverify {
                format!("The converted pack in {} was checked under an older rule. Plinth keeps it and runs the checks again over every part of the model (the pack is not converted again); it is used only when they pass.", dir.display())
            } else if requant_for_pinned(&build.build.version) {
                "The converted .basalt pack (about 38 GB, converted in about 10 minutes) is needed. Plinth makes it once, into the library; your model files are only read.".to_string()
            } else {
                "The converted .basalt pack (about 37 GB, converted in about an hour) is needed. Plinth makes it once, into the library; your model files are only read.".to_string()
            });
            if let Some(trunk) = model.facts.block_count.zip(model.facts.nextn_predict_layers).map(|(b, n)| b - n).filter(|_| adapter) {
                let drafter = if mtp_plan.is_some() {
                    "The next-token layer is not lost: Plinth writes it as the MTP drafter (next step)."
                } else {
                    "The pack has no MTP drafter."
                };
                steps.push(format!(
                    "Basalt {} needs whole groups of layers, so Plinth's trunk adapter presents the {trunk} trunk layers of this file to the converter and leaves out the next-token (MTP) layer. {drafter} The converter itself is not changed.",
                    build.build.version
                ));
            }
            if let Some(layer) = mtp_plan.as_ref().map(|p| p.layer) {
                steps.push(format!(
                    "Basalt {} has no way to read an MTP drafter from this kind of file, and the official one needs the 70 GB checkpoint. Plinth takes the drafter from the file's own next-token layer (blk.{layer}, 30 tensors, the same layer as the checkpoint's): it dequantizes the tensors as ggml does into a temporary folder of about 1.7 GB (BF16, deleted when the pack has passed its checks), and the converter builds the drafter sections from them with its own Q8_0 and 2-bit rounding, so the drafter is a little less exact than one made from the checkpoint. The pack gets about 0.3 GB bigger.",
                    build.build.version
                ));
                // An explicit request on a build the step was not run on is a step of this plan, said with the fact that
                // decides it: the converter is checked first, and the engine's load is the engine's own answer.
                if mtp_choice_of(model) == MtpChoice::On && !mtp::for_build(&build.build.version) {
                    steps.push(format!(
                        "Because you asked for the MTP drafter (`basalt_mtp: \"on\"`), the drafter is written for Basalt {} too. Plinth's step was run and its pack loaded on Basalt {} only; the installed converter is checked for the `--mtp-source`/`--draft-vocab` options and the `mtp/*` sections before this step runs, and Basalt {} is the one that says whether it loads the pack.",
                        build.build.version, mtp::BUILD, build.build.version
                    ));
                }
            }
            if !rq.is_empty() {
                let src_total: u64 = rq.tensors.iter().map(|t| t.src_bytes).sum();
                let mut per_target: Vec<(requant::DownEncoding, usize, u64)> = Vec::new();
                for t in &rq.tensors {
                    match per_target.iter_mut().find(|(e, _, _)| *e == t.target) {
                        Some((_, n, b)) => {
                            *n += 1;
                            *b += t.dst_bytes;
                        }
                        None => per_target.push((t.target, 1, t.dst_bytes)),
                    }
                }
                let made: Vec<String> = per_target.iter().map(|(e, n, b)| format!("{n} as {} ({:.1} GB)", e.name(), *b as f64 / 1e9)).collect();
                let tail = match down_choice_of(model) {
                    requant::DownChoice::AsIs => " The file's Q5_K down tensors, where it has them, are left as they are (the model's setting, or the default when it says nothing): the device-planned MoE tail stays off for those layers, so the engine reads their experts with its slower host-planned tail.".to_string(),
                    choice => format!(
                        " The file's Q5_K down tensors, where it has them, are re-encoded as {} because the model's setting ({}) asks for the device-planned MoE tail, which needs every down tensor in a format its kernels read.",
                        choice.encoding().map_or("Q8_0", |e| e.name()),
                        choice.text()
                    ),
                };
                steps.push(format!(
                    "Basalt {}'s device-planned MoE tail reads a layer's down experts only as one of the formats its kernels cover (IQ4_NL, Q2_0, NVFP4, Q5_1, Q5_0, Q8_0), and its start check refuses Q6_K down experts next to these gate/up formats. Plinth re-encodes {} down tensors of this file (layers {} to {}) the way ggml does it, into a temporary file of {:.1} GB that it deletes when the pack has passed its checks: {}.{} The pack gets about {:.1} GB bigger; nothing else in the model changes.",
                    build.build.version,
                    rq.tensors.len(),
                    rq.tensors.first().map_or(0, |t| t.layer),
                    rq.tensors.last().map_or(0, |t| t.layer),
                    rq.side_bytes as f64 / 1e9,
                    made.join(", "),
                    tail,
                    rq.side_bytes.saturating_sub(src_total) as f64 / 1e9
                ));
            }
            steps.extend(d.conversion_steps.iter().enumerate().map(|(i, s)| format!("Conversion step {} of {}: {s}", i + 1, d.conversion_steps.len())));
            extra = d.needs_bytes;
            derived_plan = Some(d);
        }
        steps.push(vision_sentence(&pairing));
        steps.push(format!("Start Basalt {} with a generated basalt_config.json.", build.build.version));
        // the projector is an explicit choice from here on: prepare converts with the very file this plan showed, and a file that
        // disappeared in between is a refusal, not a pack that quietly has no tower
        let mut plan_options = opts.clone();
        plan_options.mmproj = pinned_vision;
        Ok(PrepPlan { engine: EngineId::Basalt, model: model.clone(), options: plan_options, build, steps, extra_disk_bytes: extra, warnings, derived: derived_plan, write_cap: None, input_identity, native_pack: None })
    }

    fn resolve_inputs(&self, plan: PrepPlan, sink: &dyn Progress) -> Result<PrepPlan> {
        // A native pack is used as it is: the projector is not an input of this start (the engine reads the pack's own
        // tower, or nothing), so no projector file is looked for or read for it.
        if plan.native_pack.is_none() {
            // the projector is a converter input like the model files: its content is part of the pack's identity, so it is read once
            // (900 MB at worst) before the plan is carried out. A plan made before that has a preview identity, which finds no pack.
            if let Some(p) = checked_projector(&plan)? {
                model_digest::ensure(&self.library, "the vision projector", &p, sink)?;
            }
        }
        qwen4::resolve_plan(&self.library, plan, |m, o| self.plan(m, o), sink)
    }

    fn prepare(&self, plan: &PrepPlan, sink: &dyn Progress) -> Result<Prepared> {
        // Report a vanished pinned projector even for a preview. Never fall back to a
        // text-only conversion. Native packs use only their own embedded tower.
        let projector = if plan.native_pack.is_none() { checked_projector(plan)? } else { None };
        // the files must be the ones the plan was approved for, before any derived folder is looked up or reused
        qwen4::check_approved_inputs(&self.library, plan)?;
        // The plan chose the native pack: it is read once here when its digest record was lost (or the file was
        // replaced, which makes the record not fit), so the plan the user approved names these exact bytes. Any
        // `.basalt` file is then used as it is — published (verified) or not; Basalt decides at load.
        if let Some(pack) = &plan.native_pack {
            let sha = model_digest::ensure(&self.library, "basalt native pack", pack, sink)?;
            return native_prepared(plan, pack, &sha);
        }
        let (dir, st) = self.pack_status_for(&plan.build, &plan.model, projector.as_deref())?;
        if let Some(refused) = derived_pack_reuse_refusal(&plan.build, &dir) {
            return Err(refused);
        }
        // a pack that is not there is converted; a pack that was checked under an older rule is kept and its checks run again. Either
        // way the pack is used only when the checks of the rule in force passed (`prepared_readonly` says so).
        if matches!(st, Status::Missing) || (st.usable() && !pack_verified(&dir)) {
            if let Err(error) = convert::run_capped(&self.library, &self.pack_job(&plan.build, &plan.model, projector.as_deref())?, sink, plan.write_cap) {
                return Err(accurate_mtp_step_error(&plan.build.build.version, error));
            }
        }
        self.prepared_readonly(plan)
    }

    fn prepared_readonly(&self, plan: &PrepPlan) -> Result<Prepared> {
        // the files must be the ones the plan was approved for, before any derived folder is looked up or read
        qwen4::check_approved_inputs(&self.library, plan)?;
        // the plan chose the native pack: only the record (written by `prepare`, or when the file was read for the
        // plan) is read here. Whatever its digest — known or not — the pack is used as it is; a missing record is
        // the one thing that refuses, because nothing names which bytes were approved.
        if let Some(pack) = &plan.native_pack {
            let sha = model_digest::known(&self.library, pack);
            let sha = sha.ok_or_else(|| {
                Error::Unsupported(format!(
                    "The native Basalt pack {} has no SHA-256 on record, so Plinth does not know which bytes this start would run. Prepare it once (`plinth engine prepare`) to read it, then start it. Nothing was converted.",
                    pack.display()
                ))
            })?;
            return native_prepared(plan, pack, &sha);
        }
        let (dir, st) = self.pack_status_for(&plan.build, &plan.model, checked_projector(plan)?.as_deref())?;
        if let Some(refused) = derived_pack_reuse_refusal(&plan.build, &dir) {
            return Err(refused);
        }
        let fingerprint = match st {
            Status::Fresh { fingerprint } => fingerprint,
            Status::Missing => {
                return Err(Error::Unsupported(format!(
                    "The converted Basalt pack is not in {} yet; it has to be made once (`plinth engine prepare`) before a start can use it. Nothing was converted.",
                    dir.display()
                )))
            }
            Status::Stale { changes } => {
                return Err(Error::Unsupported(format!(
                    "The Basalt pack in {} no longer matches its inputs ({}); it will not be used.",
                    dir.display(),
                    changes.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; ")
                )))
            }
        };
        // a pack whose stamp was written under another rule is not a result until its checks passed again
        if !pack_verified(&dir) {
            return Err(Error::Unsupported(format!(
                "The Basalt pack in {} was checked under an older rule and has to be checked again before a start can use it (the checks run over its files; the pack is not converted again). Nothing was converted.",
                dir.display()
            )));
        }
        let pack = std::fs::read_dir(&dir)
            .map_err(|source| Error::Io { path: dir.clone(), source })?
            .flatten()
            .map(|e| e.path())
            .find(|p| p.extension().is_some_and(|e| e == "basalt"))
            .ok_or_else(|| Error::Unsupported(format!("No .basalt file in {}.", dir.display())))?;
        let port = free_port().map_err(|e| Error::Io { path: PathBuf::from("127.0.0.1"), source: e })?;
        Ok(Prepared {
            engine: EngineId::Basalt,
            model: plan.model.clone(),
            options: plan.options.clone(),
            build: plan.build.clone(),
            port,
            fingerprint,
            artifacts: BTreeMap::from([("pack".to_string(), pack)]),
        })
    }

    fn launch_notes(&self, prepared: &Prepared, hw: &HardwareFacts) -> Vec<String> {
        // No guessed budget means no budget note: the engine sizes the resident set itself and
        // says what it kept in its own log (`the hottest N GiB are kept in RAM`).
        let mut notes = basalt_plan(&prepared.build, &prepared.options, hw).notes;
        // What this launch writes into the model entry's `kv` key, and why. The build's own flag list is only read when a
        // start already asked it (`launch_spec`); a note computed on its own says so instead of running a program.
        notes.extend(kv_decision(prepared, false).sentences());
        // The person's own request-slot count, when they set one: the config asks for it, and the note says what the count
        // is (one instance's concurrent requests, never more instances). Nothing is said when they set none: the build's
        // own default applies, and the plan already named it where it differs from the measured single request.
        if prepared.options.tuning.parallel.is_some() {
            notes.push(max_running_sentence(&prepared.build.build.version, &prepared.options));
        }
        // A native pack says in its own notes what the run config says about pictures, so the plan and the start
        // cannot describe the same launch differently (issue #282).
        if native_pack::is_basalt_pack(&prepared.model) {
            if let Some(pack) = prepared.artifacts.get("pack") {
                notes.push(format!("Pictures: {}", native_vision_written(pack, prepared.options.mmproj.as_ref()).1));
            }
        }
        if !version_shape_known(&prepared.build.build.version) {
            notes.push(format!(
                "Plinth cannot tell whether Basalt {} still takes the `parallel` key in its config (its version cannot be compared with v0.7.0), so it writes the config of v0.7.0 and later, without the key. If the engine refuses the config, it says so in its own words.",
                prepared.build.build.version
            ));
        }
        notes
    }

    fn gpu_plan(&self, build: &InstalledBuild, _model: &ModelFiles, hw: &HardwareFacts, opts: &LaunchOptions) -> crate::gpuplan::GpuPlan {
        basalt_plan(build, opts, hw)
    }

    fn warm_up(&self, spec: &LaunchSpec, timeout: std::time::Duration) -> Result<()> {
        warm_up_request(spec.endpoint.port, &spec.endpoint.alias, timeout)
    }

    fn retry_launch(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, failure: &str) -> Option<(LaunchSpec, String)> {
        // A launch sends no budget, so this only fires when a refusal names one anyway (a stale
        // or hand-written value, or an older build's message in the log): drop the key entirely
        // and let the engine size the resident set. Echoing its `max` back (the old retry) is
        // still a guess made against a dead session's free RAM.
        if !is_budget_refusal(failure) {
            return None;
        }
        let spec = self.spec_with_budget(prepared, preset, hw, None);
        let max = engine_max_budget(failure).map(|m| format!(" (it allows at most {m:.1} GB right now)"));
        Some((spec, format!("Basalt refused to start over the resident RAM budget{}; Plinth started it again without one, so Basalt chooses how much of the model stays in RAM itself. The rest is read from disk, so answers can be slower.", max.unwrap_or_default())))
    }

    fn launch_spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchSpec {
        self.spec_with_budget(prepared, preset, hw, None)
    }

    /// A preview runs no program of the engine, so it does not ask the build for its flag list: the word is the same, and
    /// `probes` says what a real start would find out.
    fn launch_spec_preview(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts) -> LaunchPreview {
        LaunchPreview {
            spec: self.spec(prepared, preset, hw, None, false),
            plan: basalt_plan(&prepared.build, &prepared.options, hw),
            probes: vec!["a start runs `<basalt> --list-flags` (no GPU) to read the build's own flags, so it can say whether this build takes `--kv`; this preview ran no program".into()],
        }
    }
}

impl BasaltAdapter {
    /// An official release folder no row of [`RELEASE_EXE_PINS`] names, recognised by the install records of this library.
    ///
    /// A build Plinth installs itself (a first install, or an update to a later release) comes from a checksum it trusts and
    /// records what it unpacked: `plinth-build-manifest.json` lists every file of the folder with its size and SHA-256, the
    /// release it was made from and the source of those checksums. A folder whose `bin/basalt.exe` is, byte for byte, the
    /// executable such a record lists is that release — which is how a later official release becomes recognisable and
    /// importable without a new row being written into the client by hand.
    ///
    /// What this route never does:
    /// * **It never takes an archive's checksum for the executable's.** The download's digest is in `upstream.assets`; what is
    ///   compared is the per-file SHA-256 the install recorded for the executable *inside* the archive it had verified.
    /// * **It never starts anything it has not identified.** The executable is hashed and matched first; `basalt --version`
    ///   (the scan's second witness, `scan_release`) is reached only for a folder that already matched, and the read-only scan
    ///   runs nothing at all.
    /// * **It never takes a folder's word for anything.** The record has to be one a trusted install wrote (`engine.json` says a
    ///   manifest was written next to it, so a folder imported by hand is not a source), for Basalt's own repository, from a
    ///   checksum source Plinth trusts, naming a release version, and the installed folder has to verify file by file.
    /// * **It adds no trust source, no pin and no version table.** A release nobody has verified on this machine stays
    ///   unrecognised, and the version is the record's, never a folder's name.
    fn detect_release_by_record(&self, root: &Path, exe: &Path) -> Option<ReleaseFolder> {
        // the shape both recognition routes assume and the import links: the engine's own executable sits in `bin/`
        if !exe.parent()?.file_name()?.to_string_lossy().eq_ignore_ascii_case("bin") {
            return None;
        }
        if !release_layout_ok(root) {
            return None;
        }
        let rel = format!("bin/{}", exe.file_name()?.to_string_lossy());
        let size = std::fs::metadata(exe).ok()?.len();
        let (sha, _) = sha256_file(exe).ok()?;
        for b in engine_build::installed_builds(&self.library, EngineId::Basalt) {
            // a trusted install or an update writes the manifest next to the record; a folder imported by hand says `false`
            // and a record from before the feature has no field — neither may vouch for a folder
            if engine_build::install_record(&b.root).and_then(|r| r.manifest) != Some(true) {
                continue;
            }
            let crate::build_manifest::ManifestState::Present(m) = crate::build_manifest::read(&b.root) else { continue };
            if m.check_build(EngineId::Basalt, &b.build.version).is_err() || !is_release_tag(&m.version) {
                continue;
            }
            if m.upstream.repo != crate::update::BASALT_REPO || !m.upstream.trust.is_trusted() {
                continue;
            }
            // the folder's executable has to be where that build's own executable is recorded, so a file beside it (the probe
            // helper a release also ships) can never stand in for the engine
            let Some(recorded_rel) = b.server_exe.strip_prefix(&b.root).ok() else { continue };
            if recorded_rel.to_string_lossy().replace('\\', "/") != rel {
                continue;
            }
            let Some(f) = m.files.iter().find(|f| f.path == rel) else { continue };
            if f.size != size || f.sha256 != sha {
                continue;
            }
            // the decisive and the expensive check, the same one an update reuses an installed build with: the installed folder
            // is still, file by file, what that trusted install wrote
            if crate::build_manifest::verify(&b.root).is_err() {
                continue;
            }
            return Some(ReleaseFolder {
                version: m.version.clone(),
                recognition: format!(
                    "official Basalt {} release: basalt.exe SHA-256 matches the executable of the {} build Plinth installed from {} (that build's install record in this library, checked file by file)",
                    m.version,
                    m.version,
                    checksum_source_words(m.upstream.trust)
                ),
            });
        }
        None
    }

    fn scan_one(&self, root: &Path, exe: &Path, run_version: bool) -> Option<Scanned> {
        // Pinned prototype build: <build>/src/bin/basalt.exe with its receipt (unchanged route).
        if let Some(build_root) = exe.parent().and_then(Path::parent).and_then(Path::parent) {
            if detect_build(build_root).is_some() && serve_ok(build_root) {
                let mut components = BTreeMap::new();
                if let Some(py) = control::discover_python(root, self.python.as_deref()) {
                    components.insert("python".into(), py);
                }
                if let Some(c) = find_converter(root, self.converter.as_deref()) {
                    components.insert("converter_dir".into(), c);
                }
                let rt = build_root.join("cuda").join("root").join("bin").join("x64");
                let mut runtime_candidates = vec![rt];
                runtime_candidates.extend(exe.parent().map(Path::to_path_buf));
                runtime_candidates.extend(crate::install::basalt_runtime_dir(&self.library));
                let absent = record_runtime(&mut components, runtime_candidates);
                let mut missing: Vec<String> = Vec::new();
                for (k, what) in [("python", "Python interpreter (--python)"), ("converter_dir", "converter folder (--converter)")] {
                    if !components.contains_key(k) {
                        missing.push(what.to_string());
                    }
                }
                missing.extend(missing_runtime_sentence(exe, &absent));
                let size = engine_build::tree_size(&build_root.join("src").join("bin")) + components.iter().filter(|(k, _)| k.starts_with(engine_build::RUNTIME_DLL_KEY)).map(|(_, p)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum::<u64>() + engine_build::tree_size(&build_root.join("src").join("serve")) + engine_build::tree_size(&build_root.join("src").join("tools")) + engine_build::tree_size(&build_root.join("src").join("data"));
                return Some(Scanned {
                    version: VERSION.into(),
                    commit: Some(COMMIT.into()),
                    root: build_root.to_path_buf(),
                    exe: exe.to_path_buf(),
                    recognition: format!("pinned Basalt {VERSION}: BUILD-RECEIPT.json and the executable hash ({EXE_SHA256}) match"),
                    components,
                    missing,
                    size,
                });
            }
        }
        // Official release folder: <root>/bin/basalt.exe (the release zip's layout, no receipt).
        self.scan_release(root, exe, run_version, RELEASE_EXE_PINS)
    }

    /// The official-release route of the scan (its own method so a test can give it a fixture pin, exactly as `import_with_pins`
    /// takes one): `<root>/bin/basalt.exe` whose size and SHA-256 are a pinned release exe, beside the serve tree and the profile.
    fn scan_release(&self, root: &Path, exe: &Path, run_version: bool, pins: &[(&str, u64, &str)]) -> Option<Scanned> {
        let recognise = |rel_root: &Path, exe: &Path| detect_release_with(rel_root, exe, pins).or_else(|| self.detect_release_by_record(rel_root, exe));
        self.scan_release_with(root, exe, run_version, &recognise)
    }

    /// [`scan_release`](Self::scan_release) with the route that establishes what the folder is handed in: the pinned table
    /// and the library's install records here, the explicit verification against the official package in [`official`]. The
    /// rest of the scan is the same for every route — the components it finds, the parts it names as missing, and, when
    /// `run_version` is set, `basalt --version` as the second witness, which is reached only for a folder that already
    /// matched.
    pub(crate) fn scan_release_with(&self, root: &Path, exe: &Path, run_version: bool, recognise: &dyn Fn(&Path, &Path) -> Option<ReleaseFolder>) -> Option<Scanned> {
        let bin = exe.parent()?;
        if bin.file_name()?.to_string_lossy().eq_ignore_ascii_case("bin") {
            let rel_root = bin.parent()?.to_path_buf();
            let found = recognise(&rel_root, exe)?;
            let mut recognition = found.recognition;
            if run_version {
                let said = basalt_version_of(exe)?;
                if said != found.version {
                    return None;
                }
                recognition = format!("{recognition}; `basalt --version` answers {}", found.version);
            }
            let mut components = BTreeMap::new();
            // the build's own `runtime\` folder, then the DLLs beside the executable (the layout the reporter of issue #124 has),
            // then the runtime Plinth installed
            let mut runtime_candidates = vec![rel_root.join("runtime"), bin.to_path_buf()];
            runtime_candidates.extend(crate::install::basalt_runtime_dir(&self.library));
            let absent = record_runtime(&mut components, runtime_candidates);
            let mut python: Option<PathBuf> = None;
            for cand_root in [root.to_path_buf(), rel_root.clone(), rel_root.parent().map(Path::to_path_buf)?] {
                if let Some(py) = control::discover_python(&cand_root, self.python.as_deref()) {
                    python = Some(py);
                    break;
                }
            }
            if python.is_none() {
                python = crate::install::strata_control(&self.library).map(|sc| sc.python);
            }
            if let Some(py) = python {
                components.insert("python".into(), py);
            }
            let mut converter: Option<PathBuf> = None;
            if let Some(p) = self.converter.as_deref() {
                if converter_ok(p) {
                    converter = Some(p.to_path_buf());
                }
            } else {
                converter = find_converter(root, None);
                if converter.is_none() {
                    converter = crate::install::basalt_converter_for(&self.library, &found.version);
                }
            }
            if let Some(c) = converter {
                components.insert("converter_dir".into(), c);
            }
            let mut missing: Vec<String> = Vec::new();
            for (k, what) in [("python", "Python interpreter (--python)"), ("converter_dir", "converter folder (--converter; an official release zip carries none)")] {
                if !components.contains_key(k) {
                    missing.push(what.to_string());
                }
            }
            missing.extend(missing_runtime_sentence(exe, &absent));
            let size = engine_build::tree_size(&rel_root.join("bin")) + engine_build::tree_size(&rel_root.join("serve")) + engine_build::tree_size(&rel_root.join("tools")) + engine_build::tree_size(&rel_root.join("data")) + components.iter().filter(|(k, _)| k.starts_with(engine_build::RUNTIME_DLL_KEY)).map(|(_, p)| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)).sum::<u64>();
            return Some(Scanned { version: found.version, commit: None, root: rel_root, exe: exe.to_path_buf(), recognition, components, missing, size });
        }
        None
    }

    fn discover_with(&self, run_version: bool) -> Vec<FoundBuild> {
        self.scan_all(run_version).0
    }

    /// One pass over the scanned folders: the builds, and the folders that hold a `basalt.exe` no route recognises, each with
    /// the concrete reason (issue #124's "found, not yet usable"). `run_version` is the scan's second witness; the
    /// read-only listing and the rejected list never start anything and never touch the network.
    fn scan_all(&self, run_version: bool) -> (Vec<FoundBuild>, Vec<RejectedBuild>) {
        let mut out: Vec<FoundBuild> = Vec::new();
        let mut rejected: Vec<RejectedBuild> = Vec::new();
        for (root, origin) in &self.scan_dirs {
            for exe in engine_build::find_files(root, "basalt.exe", 5) {
                match self.scan_one(root, &exe, run_version) {
                    Some(s) => {
                        if out.iter().any(|f| f.root == s.root) {
                            continue;
                        }
                        out.push(FoundBuild {
                            engine: EngineId::Basalt,
                            version: s.version,
                            backend: Backend::Cuda13,
                            root: s.root,
                            server_exe: s.exe,
                            commit: s.commit,
                            origin: origin.clone(),
                            size_bytes: s.size,
                            components: s.components,
                            recognition: Some(s.recognition),
                            missing: s.missing,
                        });
                    }
                    None => {
                        let dir = exe.parent().and_then(Path::parent).map(Path::to_path_buf).unwrap_or_else(|| root.clone());
                        if rejected.iter().any(|r| r.root == dir) {
                            continue;
                        }
                        rejected.push(RejectedBuild { engine: EngineId::Basalt, root: dir, exe: Some(exe.clone()), origin: origin.clone(), reason: Self::rejection_reason(&exe) });
                    }
                }
            }
        }
        (out, rejected)
    }

    /// Why a folder that holds a `basalt.exe` is not a build Plinth can use, in one sentence a person can check. It reads
    /// what is on disk only: no program is started, nothing is downloaded, and the folder is not imported.
    fn rejection_reason(exe: &Path) -> String {
        let bin = exe.parent().unwrap_or(exe);
        let root = bin.parent().unwrap_or(bin);
        let in_bin = bin.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("bin"));
        if !in_bin {
            return format!(
                "{} is not in a bin folder, which is where an official Basalt release keeps its executable (bin/basalt.exe); Plinth does not guess a layout, so this folder is not a build.",
                exe.display()
            );
        }
        let absent: Vec<&str> = ["serve/__init__.py", "tools/model_file.py", "data/profiles/qwen4exp-40x256.prof"].into_iter().filter(|f| !root.join(f).is_file()).collect();
        if !absent.is_empty() {
            return format!(
                "{} is not a whole official Basalt release: {} {} missing beside {}. Nothing in it was started and nothing was imported.",
                root.display(),
                absent.join(", "),
                if absent.len() == 1 { "is" } else { "are" },
                exe.display()
            );
        }
        let size = std::fs::metadata(exe).map(|m| m.len()).unwrap_or(0);
        format!(
            "Plinth cannot tell which official Basalt release {} is: its executable ({} bytes) matches no release Plinth has pinned and no build this library's own install records vouch for, so it is listed and nothing more — nothing in it was started, nothing was downloaded and nothing was imported. To import it, check the folder against the official package first: `plinth engine import --engine basalt --verify-official {} --release <tag>` shows the release, where its checksum comes from and what fetching the package would transfer, and downloads no engine package until you confirm (the release and its checksum may be looked up online).",
            root.display(),
            size,
            root.display()
        )
    }
}

/// The graphics cards of one Basalt launch, and the sentences a plan shows about them (see [`crate::gpuplan`]).
///
/// Basalt's run config names **one** card (`"gpu": "0"` used to be hardcoded): the person's [`crate::hardware::Devices`] choice, else
/// every card that suits the build, decides which one it is — and it is the **best** of them (architecture and compute, free video
/// memory, the class of card), never the first in probe order, because nothing about the engine's own numbering says the probe's
/// order is meaningful. A request for several cards cannot all be named, so the launch starts on that one card and the note says
/// which cards stay idle; the estimate is that one card's, never the request's sum. Nothing is refused.
fn basalt_plan(build: &InstalledBuild, options: &LaunchOptions, hw: &HardwareFacts) -> crate::gpuplan::GpuPlan {
    use crate::gpuplan::{GpuPlan, Supported};
    use crate::hardware::Devices;
    let requested = options.tuning.devices.clone().unwrap_or(Devices::Auto);
    // Basalt's config says which card by number; the build's own vendor is NVIDIA (its CUDA 13 runtime)
    let vendor = crate::hardware::GpuVendor::Nvidia;
    let (cards, cpu_ignored) = hw.launch_gpus(&requested, Some(vendor), options.force_cpu, true);
    let supported = Supported::OneDevice { flag: "gpu" };
    let user = crate::multigpu::user_device_args(&options.extra_args);
    if cards.is_empty() {
        return GpuPlan::cpu(requested, supported).with_user_args(hw, &user);
    }
    let best = hw.best_card(&cards, Some(vendor), Some(vendor)).or_else(|| hw.best_card(&cards, None, None)).unwrap_or(cards.indices[0]);
    let number = hw.vendor_indices(&crate::hardware::GpuSet { indices: vec![best] }).first().copied().unwrap_or(0);
    let mut plan = GpuPlan::one_of(requested.clone(), supported, best, Vec::new());
    plan.notes.push(format!("Basalt's config names one graphics card (\"gpu\": \"{number}\"), so this launch uses {} and nothing else.", plan.effective.names(hw).join(" + ")));
    if cards.is_multi() {
        let idle = cards.without(best).names(hw).join(", ");
        plan.notes.push(format!("Basalt cannot be told to use more than one card, so cards {idle} stay idle; nothing is refused. Choose a card in Parameters (or `--devices`) to use another one."));
    }
    if cpu_ignored {
        plan.notes.push("Basalt runs on a graphics card only, so a CPU-only choice is not applied.".into());
    }
    if build.build.backend != crate::types::Backend::Cuda13 {
        plan.notes.push(format!("Basalt's config names a card of its CUDA build; this {} build is started with the same number.", build.build.backend.label()));
    }
    plan.with_user_args(hw, &user)
}

impl BasaltAdapter {
    fn spec_with_budget(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, budget_gib: Option<f64>) -> LaunchSpec {
        self.spec(prepared, preset, hw, budget_gib, true)
    }

    /// The launch spec; `probe` allows asking the build for its own flag list (a real start may, a preview may not).
    fn spec(&self, prepared: &Prepared, preset: &Preset, hw: &HardwareFacts, budget_gib: Option<f64>, probe: bool) -> LaunchSpec {        let ctx = control::context_for(preset.id, &prepared.options, 2048);
        let alias = prepared.options.alias.clone().unwrap_or_else(|| prepared.model.name.clone());
        // The folders the engine loads its own libraries from, in front of the loader's search variable — `PATH` on Windows
        // (where a program's own folder is the loader's first rule and `PATH` the last), `LD_LIBRARY_PATH` on Linux. These are
        // the build's folders, computed by `engine_build::dll_search_dirs`, so the person's own `PATH` is kept *after* them and
        // a stray copy of a DLL elsewhere can never win (issue #124).
        // The config path separator follows the platform too (`{run_dir}\…` is a Windows spelling;
        // a Linux path with a backslash in it names a different file).
        let lib_dirs = engine_build::dll_search_dirs(&prepared.build);
        let linux = crate::platform::HostPlatform::host() == crate::platform::HostPlatform::Linux;
        let (var, sep) = if linux { ("LD_LIBRARY_PATH", "/") } else { ("PATH", "\\") };
        let mut path: Vec<PathBuf> = lib_dirs.clone();
        path.extend(std::env::split_paths(&std::env::var_os(var).unwrap_or_default()));
        let path = std::env::join_paths(path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
        let mut env = BTreeMap::from([(var.to_string(), path)]);
        if linux {
            // Python's folder also on PATH, so a helper the service spawns by name is found.
            let mut dirs: Vec<PathBuf> = lib_dirs;
            dirs.extend(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()));
            if let Ok(v) = std::env::join_paths(dirs) {
                env.insert("PATH".into(), v.to_string_lossy().into_owned());
            }
        }
        // What the config says about pictures. A converted pack: the projector the plan pinned. A native pack: the
        // pack's own section table with the person's own choice on top ([`native_vision_written`]) — never the
        // extension, and never "off" just because Plinth does not convert the pack (issue #282).
        let vision = if native_pack::is_basalt_pack(&prepared.model) {
            native_vision_written(&prepared.artifacts["pack"], prepared.options.mmproj.as_ref()).0
        } else {
            vision_on(&prepared.options)
        };
        // The model entry's `kv` word: the engine's own word for the precision this launch asks for (issue #279), or the
        // default `fp16` when it asks for nothing. The guard after the config is written is the one rule that can change
        // it: Basalt refuses `nvfp4` together with `kv-resident`, so a config carrying that key never gets `nvfp4`.
        // The one config writer takes both facts: the `vision` key of #282 and the `kv` word of #279.
        let mut decision = kv_decision(prepared, probe);
        // The person's own `max-running` (one instance's request slots, 1..64), or none: the engine's default by build.
        // Never a number Plinth guessed, and never a video-memory estimate made from the old default of 64.
        let max_running = prepared.options.tuning.parallel;
        let write = |word: &str| {
            config_json_with(
                &prepared.artifacts["pack"],
                &alias,
                ctx,
                prepared.port,
                budget_gib,
                has_parallel_key(&prepared.build.build.version),
                vision,
                basalt_gpu_number(prepared, hw),
                control::thinking_off_by_default(),
                word,
                max_running,
            )
        };
        let mut contents = write(decision.word.unwrap_or("fp16"));
        // The config this launch really writes is the authority on its own keys: if it carries an effective `kv-resident`
        // and the word is `nvfp4`, the engine's own rule decides and the word is written again — never silently, because
        // the decision's own note says what happened (and the plan read the same keys from the same writer).
        if decision.word == Some("nvfp4") && config_kv_resident(&contents) {
            let facts = kvsupport::Facts { kv_resident: true, ..kv_facts(&prepared.build, &prepared.model, false) };
            decision = kvsupport::decide(EngineId::Basalt, prepared.options.tuning.cache_type, &facts);
            contents = write(decision.word.unwrap_or("fp16"));
        }
        contents = apply_resident_tuning(&contents, &prepared.options.tuning);
        let mut args = vec!["serve".into(), "--config".into(), format!("{RUN_DIR}{sep}basalt_config.json")];
        // v0.8's official serve launcher accepts --python. Bind the actual launch (and its retry)
        // to the interpreter which passed uv.lock, rather than searching PATH a second time.
        // No lock, and previews which must not execute Python, keep their previous command.
        if let Some(python) = prepared.artifacts.get("serve_python") {
            args.push("--python".into());
            args.push(python.to_string_lossy().into_owned());
        }
        LaunchSpec {
            engine: EngineId::Basalt,
            command: prepared.build.server_exe.clone(),
            args,
            env,
            cwd: PathBuf::from(RUN_DIR),
            endpoint: Endpoint { port: prepared.port, health_path: "/health".into(), alias: alias.clone() },
            files: vec![SpecFile { name: "basalt_config.json".into(), contents }],
        }
    }
}

/// The one card number Basalt's config names: the plan's effective card, as the engine's own number.
fn basalt_gpu_number(prepared: &Prepared, hw: &HardwareFacts) -> usize {
    let plan = basalt_plan(&prepared.build, &prepared.options, hw);
    hw.vendor_indices(&plan.effective).first().copied().or_else(|| hw.vendor_indices(&plan.assumed).first().copied()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A build that never answers `--list-flags` (the fixture executable is not a program), a pack whose own `meta` says
    /// what a Qwen4 pack says, and a launch that asks for a precision. Nothing here runs an engine, reads a model or
    /// touches a card.
    fn kv_fixture(dir: &Path, requested: Option<CacheType>) -> (BasaltAdapter, Prepared) {
        let a = BasaltAdapter::new(Library::new(dir));
        let exe = dir.join("basalt.exe");
        std::fs::write(&exe, b"basalt").unwrap();
        let build = InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: "v0.7.1".into(), backend: Backend::Cuda13 },
            root: dir.to_path_buf(),
            bin_dir: dir.to_path_buf(),
            server_exe: exe,
            mode: InstallMode::Hardlinked,
            commit: None,
            components: Default::default(),
        };
        let pack = dir.join("m.basalt");
        let meta = serde_json::json!({
            "gguf_kv": { "general.architecture": "qwen4exp", "qwen4exp.attention.key_length": 256, "qwen4exp.attention.head_count_kv": 2, "qwen4exp.context_length": 1048576 },
            "tensors": { "token_embd.weight": { "shape": [1, 2] } }
        });
        // a real container: the 64-byte header, the section table in the first 64 KiB, then the sections
        {
            use std::io::Write;
            let body = serde_json::to_vec(&meta).unwrap();
            let mut f = std::fs::File::create(&pack).unwrap();
            f.write_all(&[0u8; 65_536]).unwrap();
            let offset = f.stream_position().unwrap();
            f.write_all(&body).unwrap();
            let len = f.stream_position().unwrap();
            let mut head = [0u8; 64];
            head[..8].copy_from_slice(b"BASALTMF");
            head[8..12].copy_from_slice(&2u32.to_le_bytes());
            head[12..16].copy_from_slice(&1u32.to_le_bytes());
            head[16..24].copy_from_slice(&len.to_le_bytes());
            let mut entry = [0u8; 128];
            entry[..4].copy_from_slice(b"meta");
            entry[64..72].copy_from_slice(&offset.to_le_bytes());
            entry[72..80].copy_from_slice(&(body.len() as u64).to_le_bytes());
            use std::io::Seek;
            f.seek(std::io::SeekFrom::Start(0)).unwrap();
            f.write_all(&head).unwrap();
            f.write_all(&entry).unwrap();
        }
        let model = ModelFiles { name: "m".into(), shards: vec![pack.clone()], total_bytes: 4, facts: Default::default(), companions: vec![] };
        let prepared = Prepared {
            engine: EngineId::Basalt,
            model,
            options: LaunchOptions { tuning: Tuning { cache_type: requested, ..Default::default() }, ..Default::default() },
            build,
            port: 4001,
            fingerprint: "f".into(),
            artifacts: BTreeMap::from([("pack".to_string(), pack)]),
        };
        (a, prepared)
    }

    #[test]
    fn a_launch_that_asks_for_nothing_writes_exactly_what_it_always_wrote() {
        let t = tempfile::tempdir().unwrap();
        let (a, prepared) = kv_fixture(t.path(), None);
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "fp16");
        // byte for byte the config `config_json_for` writes
        assert_eq!(spec.files[0].contents, config_json_for(&prepared.artifacts["pack"], "m", 2048, prepared.port, None, has_parallel_key("v0.7.1"), false, 0, control::thinking_off_by_default()));
        assert!(a.launch_notes(&prepared, &HardwareFacts::default()).iter().all(|n| !n.contains("nvfp4")));
    }

    #[test]
    fn nvfp4_reaches_the_model_entry_and_says_what_is_not_measured() {
        let t = tempfile::tempdir().unwrap();
        let (a, prepared) = kv_fixture(t.path(), Some(CacheType::Nvfp4));
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4");
        // nothing else about the entry or the engine block changes
        assert_eq!(v["models"][0]["gpu"], "0");
        assert_eq!(v["engine"]["max-context"], 2048);
        assert!(v["engine"].get("kv-resident").is_none());
        let notes = a.launch_notes(&prepared, &HardwareFacts::default()).join("\n");
        // the pack's own metadata is read (256-wide heads), and the build could not be asked, so that stays unknown
        assert!(notes.contains("256 wide"), "{notes}");
        assert!(notes.contains("did not read"), "{notes}");
        assert!(notes.contains("not measured"), "{notes}");
        assert!(notes.contains("take turns"), "{notes}");
    }

    #[test]
    fn kv_evidence_copy_follows_the_build_version_without_changing_the_decision() {
        let t = tempfile::tempdir().unwrap();
        let (a, mut prepared) = kv_fixture(t.path(), Some(CacheType::Nvfp4));
        prepared.build.build.version = "v0.10.0".into();
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4", "the word and launch behavior are unchanged");
        let notes = a.launch_notes(&prepared, &HardwareFacts::default()).join("\n");
        assert!(notes.contains("Upstream Basalt v0.10.0") && notes.contains("Plinth has not tested this imported build"), "{notes}");
        assert!(notes.contains("upstream documentation is not a support promise") && notes.contains("does not check other GPUs"), "{notes}");
        assert!(!notes.contains("has no batch attention kernels") && !notes.contains("documents nvfp4 for one card only") && !notes.contains("was not measured on that model") && !notes.contains("stays idle") && !notes.contains("not changing"), "{notes}");
        let plan = kv_plan_warnings(&prepared.build, &prepared.model, &prepared.options).join("\n");
        assert!(plan.contains("kv: \"nvfp4\"") && plan.contains("Upstream Basalt v0.10.0"), "{plan}");
        // Another imported version is not assumed to inherit either v0.7.1 or v0.10.0 evidence.
        prepared.build.build.version = "v0.7.2".into();
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4", "the word and launch behavior are still unchanged");
        let notes = a.launch_notes(&prepared, &HardwareFacts::default()).join("\n");
        assert!(notes.contains("checked only the Basalt v0.7.1 guide/build") && notes.contains("has not measured nvfp4") && notes.contains("has no KV evidence for this build"), "{notes}");
        assert!(notes.contains("does not check other GPUs"), "{notes}");
        assert!(!notes.contains("Upstream Basalt v0.10.0") && !notes.contains("not measured on that model") && !notes.contains("verified nvfp4") && !notes.contains("has verified") && !notes.contains("stays idle"), "{notes}");
    }

    #[test]
    fn the_notes_say_the_value_is_the_requested_one_not_the_engines_report() {
        let t = tempfile::tempdir().unwrap();
        let (a, prepared) = kv_fixture(t.path(), Some(CacheType::Nvfp4));
        let notes = a.launch_notes(&prepared, &HardwareFacts::default()).join("\n");
        assert!(notes.contains("requested value"), "{notes}");
        // a plan reads the pack but runs no program, and says the same
        let plan = kv_plan_warnings(&prepared.build, &prepared.model, &prepared.options).join("\n");
        assert!(plan.contains("kv: \"nvfp4\"") && plan.contains("requested value"), "{plan}");
        // and a plan of a launch that asks for nothing says nothing about the precision at all
        let quiet = kv_plan_warnings(&prepared.build, &prepared.model, &LaunchOptions::default());
        assert!(quiet.is_empty(), "{quiet:?}");
    }

    #[test]
    fn a_word_the_screen_does_not_offer_is_still_written_as_the_engines_own() {
        let t = tempfile::tempdir().unwrap();
        let (a, prepared) = kv_fixture(t.path(), Some(CacheType::Q8_0));
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "int8");
        let notes = a.launch_notes(&prepared, &HardwareFacts::default()).join("\n");
        assert!(notes.contains("Parameters screen offers nvfp4"), "{notes}");
    }

    /// Request slots are one instance's concurrency (`max-running`, `parallel` on v0.6.2), never the number of model
    /// instances: the person's number is written when they set one, and nothing is written (the build's own default
    /// applies) when they did not. No number is guessed from the old default of 64, and no video-memory claim is made.
    #[test]
    fn the_request_slot_count_is_the_persons_when_set_and_the_engines_own_default_otherwise() {
        let cfg = |with_parallel: bool, n: Option<u32>| -> Value {
            serde_json::from_str(&config_json_with(Path::new("m.basalt"), "m", 2048, 4000, None, with_parallel, false, 0, false, "fp16", n)).unwrap()
        };
        // v0.7.0 and later: `max-running` only when the person set a number
        let none = cfg(false, None);
        assert!(none["engine"].get("max-running").is_none(), "{none}");
        assert!(none["models"][0].get("parallel").is_none(), "{none}");
        let four = cfg(false, Some(4));
        assert_eq!(four["engine"]["max-running"], 4, "{four}");
        assert!(four["models"][0].get("parallel").is_none(), "one key, not two: {four}");
        // v0.6.2: `parallel` is the old name of the same count and keeps 1 when nothing is asked (as before)
        let old = cfg(true, None);
        assert_eq!(old["models"][0]["parallel"], 1, "{old}");
        assert!(old["engine"].get("max-running").is_none(), "{old}");
        assert_eq!(cfg(true, Some(4))["models"][0]["parallel"], 4);
        // one instance's slots, never a number of instances
        assert!(four["engine"].get("instances").is_none() && four["server"].get("instances").is_none());

        // the adapter writes the person's number for a real launch and the notes say what it counts
        let t = tempfile::tempdir().unwrap();
        let (a, mut prepared) = kv_fixture(t.path(), None);
        prepared.options.tuning.parallel = Some(3);
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["engine"]["max-running"], 3, "{v}");
        let notes = a.launch_notes(&prepared, &HardwareFacts::default()).join("\n");
        assert!(notes.contains("3 request slot(s) at once") && notes.contains("not 3 model instances"), "{notes}");
        // the plan says v0.7.1's own default instead of writing a number for it; a build that defaults to 1 needs no warning
        let w = max_running_plan_warning("v0.7.1", &LaunchOptions::default()).unwrap();
        assert!(w.contains("up to 64") && w.contains("not more model instances") && w.contains("does not set it"), "{w}");
        assert!(max_running_plan_warning("v0.7.2", &LaunchOptions::default()).is_none());
        let set = LaunchOptions { tuning: Tuning { parallel: Some(2), ..Default::default() }, ..Default::default() };
        assert!(max_running_plan_warning("v0.7.1", &set).is_none());
    }

    #[test]
    fn only_a_real_kv_resident_key_decides_never_the_text_of_a_path_or_an_alias() {        // the word inside a model path, an alias or any other value is not a setting
        assert!(!config_kv_resident(&config_json_kv(Path::new(r"D:\packs\kv-resident-demo\m.basalt"), "kv-resident", 2048, 4000, None, true, false, 0, false, "nvfp4")));
        let v: Value = serde_json::from_str(&config_json_kv(Path::new(r"D:\packs\kv-resident\m.basalt"), "kv-resident", 2048, 4000, None, true, false, 0, false, "nvfp4")).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4", "the word is still written");
        // and a real key is read by its value, in the engine's own spellings
        let with = |block: &str| format!("{{\"version\":2,\"models\":[{{\"model\":\"m.basalt\",\"kv\":\"nvfp4\"}}],\"engine\":{block}}}");
        assert!(config_kv_resident(&with("{\"kv-resident\":20480}")));
        assert!(config_kv_resident(&with("{\"kv_resident\":20480}")));
        assert!(config_kv_resident(&with("{\"kv-resident\":true}")));
        assert!(config_kv_resident(&with("{\"kv-resident\":\"20480\"}")));
        // off, as the engine reads it: 0 cells, false, off, none, an empty word, or no key at all
        assert!(!config_kv_resident(&with("{\"kv-resident\":0}")));
        assert!(!config_kv_resident(&with("{\"kv-resident\":false}")));
        assert!(!config_kv_resident(&with("{\"kv-resident\":\"0\"}")));
        assert!(!config_kv_resident(&with("{\"kv-resident\":\"off\"}")));
        assert!(!config_kv_resident(&with("{\"kv-resident\":null}")));
        assert!(!config_kv_resident(&with("{\"max-context\":2048}")));
        // a model entry's own key counts as well
        assert!(config_kv_resident("{\"models\":[{\"kv\":\"nvfp4\",\"kv-resident\":20480}]}"));
        assert!(!config_kv_resident("{\"models\":[{\"kv\":\"nvfp4\",\"kv-resident\":0}]}"));
        // a file that is not JSON is not a setting either
        assert!(!config_kv_resident("kv-resident"));
    }

    #[test]
    fn a_path_or_an_alias_holding_the_word_never_falls_back_from_nvfp4() {
        let t = tempfile::tempdir().unwrap();
        let (a, mut prepared) = kv_fixture(t.path(), Some(CacheType::Nvfp4));
        // the pack's own path and the launch alias both hold the word: neither is a kv-resident setting
        let pack = t.path().join("kv-resident-demo.basalt");
        std::fs::copy(&prepared.artifacts["pack"], &pack).unwrap();
        prepared.artifacts.insert("pack".to_string(), pack.clone());
        prepared.model.shards = vec![pack];
        prepared.options.alias = Some("kv-resident".into());
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4", "an explicit choice is not replaced because of a word in a path or an alias");
        assert_eq!(v["models"][0]["alias"], "kv-resident");
        // and the plan says the same as the config
        let plan = kv_plan_warnings(&prepared.build, &prepared.model, &prepared.options).join("\n");
        assert!(plan.contains("kv: \"nvfp4\""), "{plan}");
    }

    #[test]
    fn a_config_that_carries_kv_resident_never_gets_nvfp4() {
        // the one hard rule: the engine refuses nvfp4 together with kv-resident, so the judge writes the default instead
        let facts = kvsupport::Facts { kv_resident: true, ..kvsupport::Facts::default() };
        let d = kvsupport::decide(EngineId::Basalt, Some(CacheType::Nvfp4), &facts);
        assert_eq!((d.word, d.applied), (Some("fp16"), None));
        // and the generated config of this adapter carries no such key, so the pair cannot be written by accident
        let t = tempfile::tempdir().unwrap();
        let (a, prepared) = kv_fixture(t.path(), Some(CacheType::Nvfp4));
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        assert!(!spec.files[0].contents.contains("kv-resident"));
    }

    #[test]
    fn a_preview_runs_no_program_and_says_what_a_start_would_ask() {
        let t = tempfile::tempdir().unwrap();
        let (a, prepared) = kv_fixture(t.path(), Some(CacheType::Nvfp4));
        let p = a.launch_spec_preview(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&p.spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4", "the preview writes the same word");
        assert!(p.probes.iter().any(|s| s.contains("--list-flags")), "{:?}", p.probes);
    }

    /// A model that is exactly the verified file set: the sizes, and the published hashes on record for these versions of the files, as
    /// a download leaves them. The files hold nothing and no test reads them.
    ///
    /// `None` when this machine has no room for stand-ins of the pinned sizes: the two parts are 36.2 GB together, and a shared
    /// Windows runner has less scratch than that. The caller says so and passes instead of failing on a full disk.
    fn pinned_model(lib: &Library, dir: &Path) -> Option<ModelFiles> {
        let mut shards: Vec<PathBuf> = Vec::new();
        for (i, p) in GGUF_SHARDS.iter().enumerate() {
            let f = dir.join(format!("pinned-{i}.gguf"));
            let file = std::fs::File::create(&f).unwrap();
            if let Err(e) = file.set_len(p.size) {
                if e.kind() == std::io::ErrorKind::StorageFull {
                    eprintln!("no room for a {} byte stand-in ({e}): skipped, this test needs about 40 GB of scratch", p.size);
                    return None;
                }
                panic!("{}: {e}", f.display());
            }
            shards.push(f);
        }
        for (f, p) in shards.iter().zip(GGUF_SHARDS.iter()) {
            crate::model_digest::record(lib, f, p.sha256, crate::model_digest::Origin::Download).unwrap();
        }
        Some(ModelFiles { name: "m".into(), shards, total_bytes: 0, facts: Default::default(), companions: vec![] })
    }

    #[test]
    fn config_is_the_verified_one() {
        let v: Value = serde_json::from_str(&config_json(Path::new(r"D:\p\m.basalt"), "alias", 2048, 4000, 4.0)).unwrap();
        assert_eq!(v["version"], 2);
        assert_eq!(v["models"][0]["model"], r"D:\p\m.basalt");
        assert_eq!(v["models"][0]["kv"], "fp16");
        assert_eq!(v["models"][0]["parallel"], 1);
        assert_eq!(v["engine"]["max-context"], 2048);
        assert_eq!(v["engine"]["mmap-experts"], true);
        assert_eq!(v["engine"]["resident-experts"], false);
        assert_eq!(v["server"]["port"], 4000);
    }

    #[test]
    fn resident_tuning_reaches_the_generated_basalt_config() {
        let base = config_json_for(Path::new(r"D:\p\m.basalt"), "alias", 2048, 4000, None, false, false, 0, false);
        // No tuning: byte-for-byte the upstream writer, so old profiles are not changed.
        assert_eq!(apply_resident_tuning(&base, &Tuning::default()), base);
        let tuning = Tuning {
            resident_experts: Some(true),
            resident_budget_gib: Some(10),
            checkpoint_pool_mib: Some(512),
            fit_max_tokens: Some(true),
            spec: Some(0),
            ..Default::default()
        };
        let v: Value = serde_json::from_str(&apply_resident_tuning(&base, &tuning)).unwrap();
        assert_eq!(v["engine"]["resident-experts"], true);
        assert!(v["engine"].get("mmap-experts").is_none(), "the resident copy replaces the plain mapping");
        assert_eq!(v["engine"]["resident-budget-gib"], 10);
        assert_eq!(v["engine"]["checkpoint-pool-mib"], 512);
        assert_eq!(v["engine"]["fit-max-tokens"], true);
        assert_eq!(v["engine"]["spec"], 0);
        // Explicitly turning the resident copy off keeps the upstream mmap configuration.
        let off = Tuning { resident_experts: Some(false), ..Default::default() };
        let v: Value = serde_json::from_str(&apply_resident_tuning(&base, &off)).unwrap();
        assert_eq!(v["engine"]["resident-experts"], false);
        assert_eq!(v["engine"]["mmap-experts"], true);
    }

    #[test]
    fn the_config_names_the_best_card_and_the_estimate_is_that_one_card() {
        use crate::hardware::{Devices, GpuFacts, GpuVendor};
        let t = tempfile::tempdir().unwrap();
        let a = BasaltAdapter::new(Library::new(t.path()));
        let exe = t.path().join("basalt.exe");
        std::fs::write(&exe, b"basalt").unwrap();
        let build = InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: VERSION.into(), backend: Backend::Cuda13 },
            root: t.path().into(),
            bin_dir: t.path().into(),
            server_exe: exe,
            mode: InstallMode::Hardlinked,
            commit: None,
            components: Default::default(),
        };
        let card = |name: &str, mib: u64, free: u64, cc| GpuFacts { name: name.into(), vendor: GpuVendor::Nvidia, vram_total_mib: mib, vram_free_mib: Some(free), compute_capability: Some(cc), driver_version: None };
        let hw = HardwareFacts { gpus: vec![card("RTX 4060", 8192, 7000, (8, 9)), card("RTX 5080", 16303, 15000, (12, 0))], ram_total_bytes: 64 << 30, ram_free_bytes: Some(48 << 30) };
        // one card in the config, the best of the request (the Blackwell one), and the figure is that card's, not the pair's
        let plan = a.gpu_plan(&build, &dummy_model_file(t.path()), &hw, &LaunchOptions::default());
        assert_eq!(plan.effective.indices, [1], "{plan:?}");
        assert_eq!(plan.memory(&hw), crate::gpuplan::GpuMemory::Known { total_mib: 16_303, free_mib: Some(15_000) });
        assert!(plan.notes.iter().any(|n| n.contains("names one graphics card")), "{:?}", plan.notes);
        assert!(plan.notes.iter().any(|n| n.contains("stay idle")), "the other card is named: {:?}", plan.notes);
        // a chosen card is the one the config names, even when it is the older one
        let opts = LaunchOptions { tuning: Tuning { devices: Some(Devices::Cards(vec![0])), ..Default::default() }, ..Default::default() };
        let plan = a.gpu_plan(&build, &dummy_model_file(t.path()), &hw, &opts);
        assert_eq!(plan.effective.indices, [0], "{plan:?}");
    }

    fn dummy_model_file(dir: &Path) -> ModelFiles {
        let p = dir.join("m.basalt");
        std::fs::write(&p, b"pack").unwrap();
        ModelFiles { name: "m".into(), shards: vec![p], total_bytes: 4, facts: Default::default(), companions: vec![] }
    }

    #[test]
    fn a_launch_sends_no_resident_budget_the_engine_cannot_honour() {
        // The owner's RTX 5070 Ti (16 GB) run `20261209-224040-basalt`, balanced preset:
        // Plinth sampled the free RAM before launch, wrote `"resident-budget-gib": 3.2`, and
        // the engine -- session up, 8.25 GiB auto expert cache committed -- saw 9.0 GiB free
        // against a 7.6 GiB reserve and refused it (`max 1.3`). Whatever free RAM is sampled
        // before launch, the launch now sends no budget at all, at every preset, so there is
        // nothing for the engine's own accounting to refuse.
        let t = tempfile::tempdir().unwrap();
        let a = BasaltAdapter::new(Library::new(t.path()));
        let mut build = InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: VERSION.into(), backend: Backend::Cuda13 },
            root: t.path().into(),
            bin_dir: t.path().into(),
            server_exe: t.path().join("basalt.exe"),
            mode: InstallMode::Hardlinked,
            commit: None,
            components: Default::default(),
        };
        build.components.insert("python".into(), PathBuf::from(r"D:\py\python.exe"));
        let model = ModelFiles { name: "m".into(), shards: vec![PathBuf::from("m.gguf")], total_bytes: 1, facts: Default::default(), companions: vec![] };
        let prepared = Prepared {
            engine: EngineId::Basalt,
            model,
            options: Default::default(),
            build,
            port: 4001,
            fingerprint: "f".into(),
            artifacts: BTreeMap::from([("pack".to_string(), PathBuf::from(r"D:\p\m.basalt"))]),
        };
        for preset in a.presets() {
            for free in [Some(6 * GIB), Some((11.0 * GIB as f64).round() as u64), Some(14 * GIB), Some(32 * GIB), None] {
                let hw = HardwareFacts { ram_free_bytes: free, ..Default::default() };
                let spec = a.launch_spec(&prepared, &preset, &hw);
                let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
                assert_eq!(v["engine"]["resident-experts"], false, "{preset:?} {free:?}");
                assert_eq!(v["engine"]["mmap-experts"], true, "{preset:?} {free:?}");
                assert_eq!(v["engine"]["expert-cache"], "auto", "{preset:?} {free:?}");
                assert!(v["engine"].get("resident-budget-gib").is_none(), "a budget was sent ({preset:?}, free {free:?}): {}", spec.files[0].contents);
                assert!(!spec.files[0].contents.contains("resident-budget-gib"), "{}", spec.files[0].contents);
            }
        }
        // and no launch note claims a budget Plinth no longer chooses
        assert!(a.launch_notes(&prepared, &HardwareFacts { ram_free_bytes: Some(11 * GIB), ..Default::default() }).is_empty());
    }

    const GIB: u64 = 1_073_741_824;

    #[test]
    fn the_converter_flags_follow_the_build_version() {
        assert_eq!(prep_flags_for("v0.6.2", false), ["--no-vision", "--no-draft", "--compat-bf16"]);
        // the converter of v0.7.0 has no --no-draft (a drafter needs --mtp-source), so asking for it would be refused
        assert_eq!(prep_flags_for("v0.7.0", false), ["--no-vision", "--compat-bf16"]);
        assert_eq!(prep_flags_for("v0.7.1", false), ["--no-vision", "--compat-bf16"]);
    }

    /// A version Plinth cannot compare with `v0.7.0` is not silently taken for a v0.7.0 or later build, and a next-token
    /// layer is not dropped in silence for a build the drafter step was not proven for. Both are said; neither is
    /// claimed as a capability of a build nothing was measured on.
    #[test]
    fn an_uncomparable_version_and_an_unproven_drafter_are_said_not_assumed() {
        let t = tempfile::tempdir().unwrap();
        // what the version string can and cannot tell
        for v in ["v0.6.2", "v0.7.0", "v0.7.1", "v0.7.2", "v0.10.0"] {
            assert!(version_shape_known(v), "{v}");
        }
        for v in ["unknown", "", "b12971"] {
            assert!(!version_shape_known(v), "{v}");
            // the guess itself is unchanged (v0.7.0 and later); what changed is that it is no longer silent
            assert!(!has_parallel_key(v), "{v}");
        }

        // a file with the header of the next-token layer: v0.7.1 is the build the step was proven for, v0.7.2 is not
        let m = fake_qwen4exp_gguf(t.path(), 41, Some(4), Some(1), "qwen4exp");
        assert!(mtp_layer_for("v0.7.1", &m.facts, MtpChoice::Auto).unwrap().is_some());
        assert!(mtp_layer_for("v0.7.2", &m.facts, MtpChoice::Auto).unwrap().is_none(), "auto does not take the step on a build it was not run on");
        let w72 = pack_decisions("v0.7.2", &m).unwrap().3.join(" ");
        assert!(w72.contains("next-token layer") && w72.contains("without a drafter") && w72.contains("v0.7.1"), "{w72}");
        // the way to ask is named, and no measurement is claimed for this build
        assert!(w72.contains("basalt_mtp") && w72.contains("does not claim this build was measured"), "{w72}");
        // the proven build says nothing of the kind (its own warning, when the file cannot give a drafter, is another one)
        let w71 = pack_decisions("v0.7.1", &m).unwrap().3.join(" ");
        assert!(!w71.contains("is not that build") && !w71.contains("basalt_mtp"), "{w71}");
        // a file without a next-token layer has no drafter to lose
        let plain = fake_qwen4exp_gguf(t.path(), 40, Some(4), Some(0), "qwen4exp");
        assert!(!pack_decisions("v0.7.2", &plain).unwrap().3.join(" ").contains("without a drafter"));

        // and a version Plinth cannot compare is converted as v0.7.0 and later, and says that this was a guess
        let w = pack_decisions("b12971", &m).unwrap().3.join(" ");
        assert!(w.contains("cannot tell which converter and config shape"), "{w}");
        // the pack's identity is not touched by a warning: it is still the pack of that build's flags and steps
        assert!(pack_decisions("b12971", &m).unwrap().2.is_none(), "no drafter is planned for a build the step is not proven for");
    }

    /// The person's `basalt_mtp`: `auto` is Plinth's choice, `off` never makes one and `on` asks for it on any build — the
    /// installed converter's own options and sections are the interface check, never the build's version.
    #[test]
    fn the_model_setting_decides_the_drafter_and_only_a_checked_build_gets_an_explicit_one() {
        let t = tempfile::tempdir().unwrap();
        let m = fake_pinned_gguf_with(t.path(), true);
        let name = m.shards[0].file_name().unwrap().to_str().unwrap().to_string();
        let set = |word: &str| {
            std::fs::write(
                m.shards[0].parent().unwrap().join(crate::modelmeta::FILE_NAME),
                format!("{{\"schema\":1,\"models\":{{\"{name}\":{{\"basalt_mtp\":\"{word}\"}}}}}}"),
            )
            .unwrap();
            assert_eq!(mtp_choice_of(&m), if word == "on" { MtpChoice::On } else if word == "off" { MtpChoice::Off } else { MtpChoice::Auto });
        };
        // the shipped marker file: still auto, and the layer is planned on the build it was proven for
        std::fs::write(m.shards[0].parent().unwrap().join(crate::modelmeta::FILE_NAME), format!("{{\"schema\":1,\"models\":{{\"{name}\":{{}}}}}}")).unwrap();
        assert_eq!(mtp_choice_of(&m), MtpChoice::Auto);
        assert_eq!(mtp_layer_for("v0.7.1", &m.facts, MtpChoice::Auto).unwrap(), Some(40));
        assert_eq!(mtp_layer_for("v0.7.2", &m.facts, MtpChoice::Auto).unwrap(), None);

        // `on`: an explicit request is the person's, so it is planned on every build; the plan says which build the step
        // was measured on, and the step itself only runs when the installed converter shows its options and sections (pack_job)
        set("on");
        for v in ["v0.7.0", "v0.7.1", "v0.7.2", "v0.7.3", "v0.8.0", "b12971"] {
            assert_eq!(mtp_layer_for(v, &m.facts, MtpChoice::On).unwrap(), Some(40), "{v}");
            assert!(pack_decisions(v, &m).unwrap().2.is_some(), "the drafter is planned for {v}: a version is not the interface check");
        }
        // a build whose pack shape needs no trunk adapter (v0.6.2) is not refused: the plan says the drafter step does not
        // apply to that pack shape, which is a converter fact and not a drafter gate
        assert_eq!(mtp_layer_for("v0.6.2", &m.facts, MtpChoice::On).unwrap(), Some(40));
        let w62 = pack_decisions("v0.6.2", &m).unwrap().3.join(" ");
        assert!(!w62.contains("is not a build whose drafter interface"), "{w62}");
        assert!(w62.contains("needs no trunk adapter"), "{w62}");
        let w = pack_decisions("v0.7.3", &m).unwrap().3.join(" ");
        assert!(w.contains("basalt_mtp") && w.contains("v0.7.1") && w.contains("engine's own answer"), "{w}");
        // the build the step was proven for gets no "not measured" warning, and a build nobody measured gets one that names
        // the measured build and the converter files instead of a refusal
        let w71 = pack_decisions("v0.7.1", &m).unwrap().3.join(" ");
        assert!(!w71.contains("loaded on Basalt v0.7.1 only"), "{w71}");
        for v in ["v0.7.0", "v0.8.0", "b12971"] {
            let w = pack_decisions(v, &m).unwrap().3.join(" ");
            assert!(w.contains("loaded on Basalt v0.7.1 only") && w.contains("--mtp-source") && w.contains("engine's own answer"), "{v}: {w}");
        }

        // `off`: the step is not planned on any build, and the plan says the person asked for that
        set("off");
        assert_eq!(mtp_layer_for("v0.7.1", &m.facts, MtpChoice::Off).unwrap(), None);
        let (_, _, none, off_warnings) = pack_decisions("v0.7.1", &m).unwrap();
        assert!(none.is_none());
        let off_warnings = off_warnings.join(" ");
        assert!(off_warnings.contains("turned the MTP drafter off") && off_warnings.contains("basalt_mtp"), "{off_warnings}");
        // a file whose header names no next-token layer says that header fact, not that a drafter was lost
        let none = fake_qwen4exp_gguf(t.path(), 40, Some(4), Some(0), "qwen4exp");
        std::fs::write(none.shards[0].parent().unwrap().join(crate::modelmeta::FILE_NAME), format!("{{\"schema\":1,\"models\":{{\"{}\":{{\"basalt_mtp\":\"on\"}}}}}}", none.shards[0].file_name().unwrap().to_str().unwrap())).unwrap();
        let (_, _, planned, warnings) = pack_decisions("v0.7.1", &none).unwrap();
        assert!(planned.is_none());
        let warnings = warnings.join(" ");
        assert!(warnings.contains("no next-token layer") && warnings.contains("without one"), "{warnings}");
        // a file whose header names the layer but does not hold its tensors (the "no weights" case) is reported, not
        // converted into a pack that silently lacks the drafter the person asked for
        let header_only = fake_pinned_gguf(t.path());
        std::fs::write(header_only.shards[0].parent().unwrap().join(crate::modelmeta::FILE_NAME), format!("{{\"schema\":1,\"models\":{{\"{}\":{{\"basalt_mtp\":\"on\"}}}}}}", header_only.shards[0].file_name().unwrap().to_str().unwrap())).unwrap();
        let (_, _, planned, warnings) = pack_decisions("v0.7.1", &header_only).unwrap();
        assert!(planned.is_none());
        let warnings = warnings.join(" ");
        assert!(warnings.contains("cannot make the MTP drafter") && warnings.contains("blk.40") && warnings.contains("without one"), "{warnings}");
    }

    /// The explicit drafter on a build it was not run on goes through the installed converter's own options and sections:
    /// a converter that does not show them stops the job before anything is converted, and one that does gets the step.
    #[test]
    fn an_explicit_drafter_on_a_later_build_reads_the_converter_before_it_converts() {
        let t = tempfile::tempdir().unwrap();
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        let m = fake_pinned_gguf_with(t.path(), true);
        let name = m.shards[0].file_name().unwrap().to_str().unwrap().to_string();
        std::fs::write(m.shards[0].parent().unwrap().join(crate::modelmeta::FILE_NAME), format!("{{\"schema\":1,\"models\":{{\"{name}\":{{\"basalt_mtp\":\"on\"}}}}}}")).unwrap();
        let conv = t.path().join("converter");
        std::fs::create_dir_all(&conv).unwrap();
        // the converter folder of a real library: every file of the identity is there (its hash is part of the stamp)
        for f in CONVERTER_FILES {
            let p = conv.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("# {f}")).unwrap();
        }
        let py = t.path().join("python.exe");
        std::fs::write(&py, b"py").unwrap();
        let exe = t.path().join("basalt.exe");
        std::fs::write(&exe, b"basalt").unwrap();
        let build = InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: "v0.7.2".into(), backend: Backend::Cuda13 },
            root: t.path().to_path_buf(),
            bin_dir: t.path().to_path_buf(),
            server_exe: exe,
            mode: InstallMode::Hardlinked,
            commit: None,
            components: BTreeMap::from([("converter_dir".to_string(), conv.clone()), ("python".to_string(), py)]),
        };
        // a converter of the v0.6.2 shape (no drafter options): refused before any step is built
        std::fs::write(conv.join("convert.py"), "ap.add_argument(\"--no-draft\")\n").unwrap();
        std::fs::write(conv.join("model_sections.py"), "MTP_H, MTP_FF, MTP_NE = 2560, 640, 512\n").unwrap();
        let e = ad.pack_job(&build, &m, None).unwrap_err().to_string();
        assert!(e.contains("--mtp-source") && e.contains("mtp/dense") && e.contains("did not convert anything"), "{e}");
        // the pinned converter's own declarations and sections: the job is offered, with the step and its inputs
        std::fs::write(
            conv.join("convert.py"),
            "ap.add_argument(\"--mtp-source\", metavar=\"DIR\")\nap.add_argument(\"--draft-vocab\", metavar=\"FILE\")\njob.chunks(\"mtp/dense\", c)\njob.bytes(\"mtp/experts.layout\", x)\n",
        )
        .unwrap();
        std::fs::write(conv.join("model_sections.py"), "MTP_H, MTP_FF, MTP_NE = 2560, 640, 512\n").unwrap();
        let job = ad.pack_job(&build, &m, None).expect("the converter shows what the step needs");
        let names: Vec<&str> = job.steps.iter().map(|s| s.name).collect();
        assert!(names.contains(&"mtp"), "{names:?}");
        let args = &job.steps.iter().find(|s| s.name == "convert").unwrap().args;
        assert!(args.contains(&"--mtp-source".to_string()) && args.contains(&"--draft-vocab".to_string()), "{args:?}");
        assert!(job.steps.iter().find(|s| s.name == "convert").unwrap().env.contains(&("PLINTH_MTP_SHAPE".to_string(), mtp::SHAPE_ENV.to_string())));
        // and the step is part of this pack's identity
        assert!(job.inputs.sources.iter().any(|s| s.role == "converter:plinth-mtp"));
    }

    /// The config of a build whose version cannot be compared is the v0.7.0 one, and the launch says it was a guess.
    #[test]
    fn a_launch_of_an_uncomparable_version_says_the_config_shape_was_a_guess() {
        let t = tempfile::tempdir().unwrap();
        let a = BasaltAdapter::new(Library::new(t.path()));
        let prepared = |version: &str| Prepared {
            engine: EngineId::Basalt,
            model: ModelFiles { name: "m".into(), shards: vec![PathBuf::from("m.gguf")], total_bytes: 1, facts: Default::default(), companions: vec![] },
            options: Default::default(),
            build: InstalledBuild {
                build: BuildRef { engine: EngineId::Basalt, version: version.into(), backend: Backend::Cuda13 },
                root: t.path().into(),
                bin_dir: t.path().into(),
                server_exe: t.path().join("basalt.exe"),
                mode: InstallMode::Hardlinked,
                commit: None,
                components: Default::default(),
            },
            port: 4001,
            fingerprint: "f".into(),
            artifacts: BTreeMap::from([("pack".to_string(), PathBuf::from(r"D:\p\m.basalt"))]),
        };
        let hw = HardwareFacts { ram_free_bytes: Some(11 * GIB), ..Default::default() };
        // a build Plinth can place says nothing
        assert!(a.launch_notes(&prepared("v0.7.1"), &hw).is_empty());
        // one it cannot place says the config was written for v0.7.0 and later
        let notes = a.launch_notes(&prepared("unknown"), &hw);
        assert!(notes.iter().any(|n| n.contains("cannot tell whether") && n.contains("parallel")), "{notes:?}");
        // and the config it writes is still the v0.7.0 one: no `parallel` key
        let spec = a.launch_spec(&prepared("unknown"), &a.presets()[0], &hw);
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert!(v["models"][0].get("parallel").is_none(), "{}", spec.files[0].contents);
    }

    #[test]
    fn the_conversion_asks_for_the_vision_tower_only_when_there_is_a_projector() {
        // the one flag that decides the pack's `vision/mmproj` section replaces `--no-vision` in place, so the stamp's difference
        // from an existing pack is exactly that flag
        assert_eq!(prep_flags_for("v0.6.2", true), ["--mmproj", "--no-draft", "--compat-bf16"]);
        assert_eq!(prep_flags_for("v0.7.0", true), ["--mmproj", "--compat-bf16"]);
        assert_eq!(prep_flags_for("v0.7.1", true), ["--mmproj", "--compat-bf16"]);
        assert_ne!(prep_flags_for("v0.7.1", true), prep_flags_for("v0.7.1", false));
        // the stamp records the flag, not the path: a projector that moved to another folder with the same bytes is the same pack
        // (its content is a source of the identity, see `a_pack_converted_with_the_tower_is_another_pack`)
        assert!(prep_flags_for("v0.7.1", true).iter().all(|f| !f.contains("mmproj-")));
        // the converter itself gets the file, right after the flag (the next token would be read as its value otherwise)
        let proj = Path::new(r"D:\p\mmproj-BF16.gguf");
        assert_eq!(vision_flags(Some(proj)), ["--mmproj", r"D:\p\mmproj-BF16.gguf"]);
        assert_eq!(vision_flags(None), ["--no-vision"]);
    }


    fn answer_once(reply: &'static str) -> u16 {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf);
            s.write_all(reply.as_bytes()).unwrap();
        });
        port
    }

    #[test]
    fn the_first_request_shows_a_refused_budget_as_a_failed_start_the_retry_can_read() {
        let port = answer_once("HTTP/1.1 503 Service Unavailable
Content-Type: application/json
Connection: close

{\"error\": {\"message\": \"--resident-budget-gib 4.0 too high: 8.4 GiB free, 8.0 GiB reserve; max 0.4; the next request restarts it\"}}");
        let e = warm_up_request(port, "m", std::time::Duration::from_secs(5)).unwrap_err();
        assert!(matches!(e, Error::StartFailed { .. }));
        assert_eq!(engine_max_budget(&e.to_string()), Some(0.4));
        let ok = answer_once("HTTP/1.1 200 OK
Content-Type: application/json
Connection: close

{}");
        warm_up_request(ok, "m", std::time::Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn the_engines_own_maximum_is_read_from_its_refusal() {
        let msg = "the engine did not start: --resident-budget-gib 4.0 too high: 10.1 GiB free, 6.7 GiB reserve, file cache and the driver's page tracking; max 3.3\n--- last log lines ---";
        assert_eq!(engine_max_budget(msg), Some(3.3));
        assert_eq!(engine_max_budget("--resident-budget-gib 4.0 too high: x; max 3.9"), Some(3.9));
        assert_eq!(engine_max_budget("crashed: out of memory"), None);
    }

    #[test]
    fn a_refused_start_is_retried_without_a_budget() {
        let t = tempfile::tempdir().unwrap();
        let a = BasaltAdapter::new(Library::new(t.path()));
        let mut build = InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: VERSION.into(), backend: Backend::Cuda13 },
            root: t.path().into(),
            bin_dir: t.path().into(),
            server_exe: t.path().join("basalt.exe"),
            mode: InstallMode::Hardlinked,
            commit: None,
            components: Default::default(),
        };
        build.components.insert("python".into(), PathBuf::from(r"D:\py\python.exe"));
        let model = ModelFiles { name: "m".into(), shards: vec![PathBuf::from("m.gguf")], total_bytes: 1, facts: Default::default(), companions: vec![] };
        let prepared = Prepared {
            engine: EngineId::Basalt,
            model,
            options: Default::default(),
            build,
            port: 4001,
            fingerprint: "f".into(),
            artifacts: BTreeMap::from([("pack".to_string(), PathBuf::from(r"D:\p\m.basalt"))]),
        };
        let preset = a.presets().remove(0);
        let hw = HardwareFacts { ram_free_bytes: Some(14 * GIB), ..Default::default() };
        let first = a.launch_spec(&prepared, &preset, &hw);
        assert!(!first.files[0].contents.contains("resident-budget-gib"), "{}", first.files[0].contents);
        // the owner's exact refusal: the retry sends no budget the engine could refuse again,
        // instead of echoing its (stale-session) maximum back minus a tenth
        let refused = "error: --resident-budget-gib 3.1 too high: 9.0 GiB free, 7.6 GiB reserve, file cache and the driver's page tracking; max 1.3";
        assert!(is_budget_refusal(refused));
        let (second, why) = a.retry_launch(&prepared, &preset, &hw, refused).unwrap();
        assert!(!second.files[0].contents.contains("resident-budget-gib"), "{}", second.files[0].contents);
        assert!(why.contains("1.3 GB") && why.contains("without one"), "{why}");
        assert!(!is_budget_refusal("crashed: out of memory"));
        assert!(a.retry_launch(&prepared, &preset, &hw, "crashed").is_none());
    }

    #[test]
    fn basalt_plans_without_a_switch_and_only_warns_about_an_unverified_model() {
        let t = tempfile::tempdir().unwrap();
        let m = ModelFiles { name: "x".into(), shards: vec![PathBuf::from("x.gguf")], total_bytes: 1, facts: Default::default(), companions: vec![] };
        let a = BasaltAdapter::new(Library::new(t.path()));
        let e = a.plan(&m, &LaunchOptions::default()).unwrap_err().to_string();
        assert!(!e.contains("experimental") && !e.contains("--experimental"), "{e}");
        // the warning is what says the model is outside the verified set; the plan does not refuse for that
        let w = qwen4::gguf_warnings("Basalt", &m).join(" ");
        assert!(w.contains("Only verified with Qwen4-35B-A3B") && w.contains("may not run this model"), "{w}");
    }

    #[test]
    fn support_names_the_official_release_and_says_what_was_verified() {
        let t = tempfile::tempdir().unwrap();
        let s = BasaltAdapter::new(Library::new(t.path())).probe_support(&HardwareFacts::default());
        let all = s.reasons.join(" ");
        assert!(all.contains("only been verified with one model") && all.contains("v0.7.1") && all.contains("5772b8e8"), "{all}");
        assert!(!all.contains("experimental") && !all.contains("switch"), "{all}");
        assert_eq!(s.level, SupportLevel::Unsupported);
    }

    #[test]
    fn the_pack_format_is_read_from_the_header_and_from_a_builds_model_file_py() {
        let t = tempfile::tempdir().unwrap();
        let pack = t.path().join("p.basalt");
        let mut head = b"BASALTMF".to_vec();
        head.extend_from_slice(&2u32.to_le_bytes());
        head.extend_from_slice(&[0u8; 52]);
        std::fs::write(&pack, &head).unwrap();
        assert_eq!(pack_format_version(&pack), Some(2));
        std::fs::write(&pack, b"NOTAPACK0000").unwrap();
        assert_eq!(pack_format_version(&pack), None);
        assert_eq!(find_pack(t.path()), Some(pack.clone()));
        assert_eq!(find_pack(&t.path().join("nothing")), None);
        assert_eq!(format_version_in("MAGIC = b\"BASALTMF\"\nVERSION = 2\nHEADER_BYTES = 64 << 10\n"), Some(2));
        assert_eq!(format_version_in("    VERSION = 3  # next\n"), Some(3));
        assert_eq!(format_version_in("VERSION_NOTE = 1\n"), None);
        // v0.10 declares VERSION = 3 (written for parts) and LEGACY_VERSION = 2 (the single-file pack it still reads).
        let v010 = format_versions_in("MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n").unwrap();
        assert_eq!(v010, FormatVersions { writes: 3, legacy: Some(2) });
        assert!(v010.reads(2) && v010.reads(3));
        assert!(v010.reads_single_file(2) && !v010.reads_single_file(3));
        assert_eq!(format_versions_in("VERSION = 2\n").unwrap(), FormatVersions { writes: 2, legacy: None });
        assert!(format_versions_in("VERSION = 2\n").unwrap().reads_single_file(2));
        assert!(!format_versions_in("VERSION = 3\n").unwrap().reads_single_file(2), "VERSION = 3 alone is not relaxed to read v2");
        assert!(!format_versions_in("VERSION = 2\n").unwrap().reads_single_file(3), "an old build does not read v3");
        assert!(format_versions_in("VERSION = 3\nLEGACY_VERSION = 3\n").is_none(), "legacy equal to written is conflicting");
        assert!(format_versions_in("VERSION = 3\nVERSION = 2\n").is_none(), "two written versions conflict");
        assert!(format_versions_in("VERSION = 3\nLEGACY_VERSION = 2\nLEGACY_VERSION = 1\n").is_none(), "two legacy versions conflict");
        assert!(format_versions_in("VERSION = 2\nLEGACY_VERSION = 3\n").is_none(), "legacy newer than written is conflicting");
        assert!(format_versions_in("VERSION = 3\nLEGACY_VERSION = nope\n").is_none());
        assert!(format_versions_in("VERSION = 3\nLEGACY_VERSION = 2\n").is_some(), "the real v0.10 declaration shape parses");
        // v0.10's tools/model_file.py reads v2 through LEGACY_VERSION, while build_format_version still reports the written VERSION.
        let root = t.path().join("v010");
        std::fs::create_dir_all(root.join("tools")).unwrap();
        std::fs::write(root.join("tools").join("model_file.py"), "VERSION = 3\nLEGACY_VERSION = 2\n").unwrap();
        let b = InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: "v0.10.0".into(), backend: Backend::Cuda13 },
            root: root.clone(),
            bin_dir: root.clone(),
            server_exe: root.join("basalt.exe"),
            commit: None,
            components: BTreeMap::new(),
            mode: InstallMode::Downloaded,
        };
        assert_eq!(build_format_version(&b), Some(3));
        assert_eq!(build_format_versions(&b), Some(FormatVersions { writes: 3, legacy: Some(2) }));
        // v0.7.0 keeps its tools at <build>/tools, the imported v0.6.2 at <build>/src/tools
        for dir in ["tools", "src/tools"] {
            let root = t.path().join(dir.replace('/', "_"));
            std::fs::create_dir_all(root.join(dir)).unwrap();
            std::fs::write(root.join(dir).join("model_file.py"), "VERSION = 2\n").unwrap();
            let b = InstalledBuild {
                build: BuildRef { engine: EngineId::Basalt, version: "v0.7.0".into(), backend: Backend::Cuda13 },
                root: root.clone(),
                bin_dir: root.clone(),
                server_exe: root.join("basalt.exe"),
                commit: None,
                components: BTreeMap::new(),
                mode: InstallMode::Downloaded,
            };
            assert_eq!(build_format_version(&b), Some(2), "{dir}");
        }
    }

    #[test]
    fn builds_from_v0_7_0_get_a_config_without_the_removed_parallel_key() {
        assert!(has_parallel_key("v0.6.2") && !has_parallel_key("v0.7.0") && !has_parallel_key("v0.7.1"));
        let pack = Path::new("D:/p.basalt");
        let old: Value = serde_json::from_str(&config_json_for(pack, "m", 2048, 17870, Some(20.0), true, false, 0, false)).unwrap();
        let new: Value = serde_json::from_str(&config_json_for(pack, "m", 2048, 17870, Some(20.0), false, false, 0, false)).unwrap();
        assert_eq!(old["models"][0]["parallel"], 1);
        assert!(new["models"][0].get("parallel").is_none());
        assert_eq!(new["version"], 2);
        assert_eq!(new["models"][0]["alias"], "m");
    }

    #[test]
    fn the_settings_switch_is_the_only_thing_that_writes_a_reasoning_effort() {
        // issue #194: "API requests: no thinking unless asked" off (the default) says nothing about reasoning, so the pack's own
        // template decides; on writes the model entry's `reasoning-effort`, the key Basalt's serve reads for a request that names
        // none (`serve/config.py`, MODEL_OPTIONS; `serve/service.py`, `thinking_kwargs`).
        let pack = Path::new(r"D:\p\m.basalt");
        let quiet: Value = serde_json::from_str(&config_json_for(pack, "m", 2048, 17870, Some(20.0), true, false, 0, false)).unwrap();
        assert!(quiet["models"][0].get("reasoning-effort").is_none(), "{quiet}");
        assert_eq!(quiet["models"][0]["kv"], "fp16", "nothing else about the entry changes");
        let on: Value = serde_json::from_str(&config_json_for(pack, "m", 2048, 17870, Some(20.0), true, false, 0, true)).unwrap();
        assert_eq!(on["models"][0]["reasoning-effort"], "none", "{on}");
        // one key, at the model entry only: the other two sections are the ones Basalt has always read
        assert!(on["server"].get("reasoning-effort").is_none() && on["engine"].get("reasoning-effort").is_none(), "{on}");
        let text = config_json_for(pack, "m", 2048, 17870, Some(20.0), true, false, 0, true);
        assert_eq!(text.matches("reasoning-effort").count(), 1, "one key, never a second spelling: {text}");
        // the rest of the file is the same file either way
        let changed: Vec<&str> = on["models"][0].as_object().unwrap().keys().filter(|k| quiet["models"][0].get(*k) != Some(&on["models"][0][*k])).map(|k| k.as_str()).collect();
        assert_eq!(changed, ["reasoning-effort"], "only that key differs: {on}");
    }

    #[test]
    fn the_config_asks_for_the_engines_own_encoder_only_when_the_pack_has_the_tower() {
        let pack = Path::new(r"D:\p\m.basalt");
        // the pack was converted with the projector: Basalt encodes pictures inside the engine, on the main card, and reads the
        // tower from the pack's own section. `dynamic` needs no sidecar program and no second file in the config.
        let on: Value = serde_json::from_str(&config_json_for(pack, "m", 2048, 17870, Some(20.0), true, true, 0, false)).unwrap();
        assert_eq!(on["models"][0]["vision"], "dynamic");
        assert!(on.get("vision").is_none() && on["engine"].get("vision").is_none() && on["server"].get("vision").is_none(), "{on}");
        // a pack converted without the tower says nothing about pictures: Basalt's own default (`off`) applies
        let off: Value = serde_json::from_str(&config_json_for(pack, "m", 2048, 17870, Some(20.0), true, false, 0, false)).unwrap();
        assert!(off["models"][0].get("vision").is_none(), "{off}");
        assert_eq!(off["models"][0]["kv"], "fp16");
        // what the launch reads is the plan's pinned choice, never the folder again (a projector added after the plan does not
        // turn a text-only pack into a picture-capable one)
        assert!(!vision_on(&LaunchOptions::default()));
        assert!(!vision_on(&LaunchOptions { mmproj: Some(MmprojChoice::Off), ..LaunchOptions::default() }));
        assert!(vision_on(&LaunchOptions { mmproj: Some(MmprojChoice::File(PathBuf::from(r"D:\p\mmproj-F16.gguf"))), ..LaunchOptions::default() }));
    }

    /// A version 2 `BASALTMF` container with the sections given, the way `tools/model_file.py` lays one out.
    fn write_v2_pack(path: &Path, sections: &[(&str, Vec<u8>)]) {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::File::create(path).unwrap();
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
        head.extend_from_slice(b"BASALTMF");
        head.extend_from_slice(&2u32.to_le_bytes());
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

    /// Issue #282: a native pack is configured from its own section table with the person's own choice on top. The
    /// extension never decides, a pack nobody could read asks for nothing rather than guessing, an explicit "off"
    /// wins over a tower that is there, and a projector chosen by hand stays a manual attempt.
    #[test]
    fn a_native_pack_is_configured_from_its_own_section_table_and_the_persons_choice() {
        let d = tempfile::tempdir().unwrap();
        let with = d.path().join("with-tower.basalt");
        write_v2_pack(&with, &[("experts", vec![1u8; 8]), (pack_meta::VISION_SECTION, vec![2u8; 64])]);
        let without = d.path().join("no-tower.basalt");
        write_v2_pack(&without, &[("experts", vec![1u8; 8])]);
        let junk = d.path().join("junk.basalt");
        std::fs::write(&junk, b"not a pack at all").unwrap();
        let chosen = MmprojChoice::File(d.path().join("mmproj-F16.gguf"));

        // the default: what the pack's own table says
        assert!(native_vision_written(&with, None).0, "a pack that names the tower asks for the engine's own encoder");
        assert!(!native_vision_written(&without, None).0, "a pack with no tower section says nothing about pictures");
        assert!(!native_vision_written(&junk, None).0, "a file that is not a readable pack is never assumed to see");
        // the person turned pictures off: that wins over a tower that is there
        assert!(!native_vision_written(&with, Some(&MmprojChoice::Off)).0);
        // the person asked for pictures themselves: a manual attempt, whatever the pack says
        assert!(native_vision_written(&without, Some(&chosen)).0);
        assert!(native_vision_written(&junk, Some(&chosen)).0);

        // the sentence says why, and a pack nobody could read is never described as text only
        assert!(native_vision_written(&junk, None).1.contains("could not read"), "{}", native_vision_written(&junk, None).1);
        assert!(native_vision_written(&with, None).1.contains(pack_meta::VISION_SECTION));
        assert!(native_vision_written(&without, None).1.contains("no `vision/mmproj` section"));
        assert!(native_vision_written(&with, Some(&MmprojChoice::Off)).1.contains("you turned pictures off"));

        // and the config written from it is the engine's own contract: the key is there or it is not, and nothing
        // else about the entry changes (the cache precision stays what it was)
        let on: Value = serde_json::from_str(&config_json_for(&with, "m", 2048, 17870, Some(20.0), false, native_vision_written(&with, None).0, 0, false)).unwrap();
        assert_eq!(on["models"][0]["vision"], "dynamic");
        assert_eq!(on["models"][0]["kv"], "fp16", "the cache precision is not this change's business");
        let off: Value = serde_json::from_str(&config_json_for(&without, "m", 2048, 17870, Some(20.0), false, native_vision_written(&without, None).0, 0, false)).unwrap();
        assert!(off["models"][0].get("vision").is_none(), "{off}");
        assert_eq!(off["models"][0]["kv"], "fp16");
    }

    /// The joint sample of the three branches: one native pack that states a 1,048,576-token context and 256-wide heads
    /// and names the vision tower. The config a real start generates carries both facts (`kv` and `vision`) from the one
    /// reader, a pack without the tower says nothing about pictures, and an explicit "off" wins over the tower that is
    /// there. Nothing here runs an engine, reads a model or touches a card.
    #[test]
    fn a_joint_sample_writes_the_precision_and_the_tower_into_the_one_config() {
        let t = tempfile::tempdir().unwrap();
        let (a, mut prepared) = kv_fixture(t.path(), Some(CacheType::Nvfp4));
        let meta = serde_json::to_vec(&serde_json::json!({
            "gguf_kv": { "general.architecture": "qwen4exp", "qwen4exp.attention.key_length": 256, "qwen4exp.attention.head_count_kv": 2, "qwen4exp.context_length": 1048576 },
            "tensors": { "token_embd.weight": { "shape": [1, 2] } }
        }))
        .unwrap();
        let with = t.path().join("joint.basalt");
        write_v2_pack(&with, &[("meta", meta.clone()), (pack_meta::VISION_SECTION, vec![7u8; 64])]);
        let without = t.path().join("plain.basalt");
        write_v2_pack(&without, &[("meta", meta)]);

        // one scan answers the three questions of the same file
        let c = pack_meta::scan(&with).unwrap();
        let m = c.meta.clone().expect("the `meta` section is JSON");
        assert_eq!(pack_meta::facts_of(&m).unwrap().context_length, Some(1_048_576), "1M tokens, the pack's own");
        assert_eq!(pack_meta::of(&m, c.header.version).head_dim, Some(256), "the width nvfp4 is judged against");
        assert!(matches!(pack_meta::vision_tower_of(&c.header), pack_meta::VisionTower::Tower { .. }), "and the tower its table names");

        // the config this start really writes carries both
        prepared.artifacts.insert("pack".to_string(), with.clone());
        prepared.model.shards = vec![with.clone()];
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4", "the precision the launch asked for: {v}");
        assert_eq!(v["models"][0]["vision"], "dynamic", "and the tower the pack's own table names: {v}");
        let notes = a.launch_notes(&prepared, &HardwareFacts::default()).join("\n");
        assert!(notes.contains("nvfp4") && notes.contains("Pictures:"), "the notes say both: {notes}");

        // the same pack without the tower: the precision stays and nothing is said about pictures
        prepared.artifacts.insert("pack".to_string(), without.clone());
        prepared.model.shards = vec![without];
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4");
        assert!(v["models"][0].get("vision").is_none(), "no tower, no key: {v}");

        // and the person turning pictures off wins over the tower that is there
        prepared.artifacts.insert("pack".to_string(), with.clone());
        prepared.model.shards = vec![with];
        prepared.options.mmproj = Some(MmprojChoice::Off);
        let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
        let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
        assert_eq!(v["models"][0]["kv"], "nvfp4");
        assert!(v["models"][0].get("vision").is_none(), "an explicit off is never overridden by the pack: {v}");
    }

    /// Issue #282, re-verified for #362 item 4: the native pack's pictures and the launch's own context and precision
    /// reach the one generated config over the whole matrix — Automatic and Off, a pack with a tower and one without,
    /// with no projector anywhere beside the pack and with one that must never decide. The `.strata` words are #377's
    /// subject and are not touched here (tools/test-vision-state.mjs checks the boundary).
    #[test]
    fn the_native_pack_vision_matrix_and_the_fixed_context_and_precision_reach_the_one_config() {
        let t = tempfile::tempdir().unwrap();
        let (a, mut prepared) = kv_fixture(t.path(), Some(CacheType::Q8_0));
        prepared.options.context = Some(8192);
        let meta = serde_json::to_vec(&serde_json::json!({
            "gguf_kv": { "general.architecture": "qwen4exp", "qwen4exp.attention.key_length": 256, "qwen4exp.attention.head_count_kv": 2, "qwen4exp.context_length": 1048576 },
            "tensors": { "token_embd.weight": { "shape": [1, 2] } }
        }))
        .unwrap();
        let with = t.path().join("matrix-with-tower.basalt");
        write_v2_pack(&with, &[("meta", meta.clone()), (pack_meta::VISION_SECTION, vec![9u8; 64])]);
        let without = t.path().join("matrix-no-tower.basalt");
        write_v2_pack(&without, &[("meta", meta)]);
        // nothing beside the packs names a projector
        assert!(crate::vision::sibling_mmproj(&with).is_none() && crate::vision::sibling_mmproj(&without).is_none());
        let mut config = |pack: &Path, choice: Option<MmprojChoice>| {
            prepared.artifacts.insert("pack".to_string(), pack.to_path_buf());
            prepared.model.shards = vec![pack.to_path_buf()];
            prepared.options.mmproj = choice;
            let spec = a.launch_spec(&prepared, &a.presets()[0], &HardwareFacts::default());
            let v: Value = serde_json::from_str(&spec.files[0].contents).unwrap();
            // the launch's own facts are the same in every case, whatever the pack says about pictures
            assert_eq!(v["engine"]["max-context"], 8192, "{v}");
            assert_eq!(v["models"][0]["kv"], "int8", "{v}");
            assert_eq!(v["models"][0]["gpu"], "0", "{v}");
            assert!(v["engine"].get("max-running").is_none(), "no request-slot key is written unless the person set one: {v}");
            v
        };
        // Automatic: the pack's own table decides, never the extension and never a file beside it
        assert_eq!(config(&with, None)["models"][0]["vision"], "dynamic");
        assert!(config(&without, None)["models"][0].get("vision").is_none());
        // Off: the person wins over a tower that is there
        assert!(config(&with, Some(MmprojChoice::Off))["models"][0].get("vision").is_none());
        assert!(config(&without, Some(MmprojChoice::Off))["models"][0].get("vision").is_none());
        // a projector chosen by hand is a manual attempt, whatever the pack holds
        let chosen = MmprojChoice::File(t.path().join("mmproj-F16.gguf"));
        assert_eq!(config(&without, Some(chosen.clone()))["models"][0]["vision"], "dynamic");
        // a projector beside the pack is still never what a native pack reads: the sibling exists, and the keys do not move
        let sibling = t.path().join("mmproj-F16.gguf");
        std::fs::write(&sibling, b"a projector beside the pack").unwrap();
        assert_eq!(crate::vision::sibling_mmproj(&without).as_deref(), Some(sibling.as_path()), "the file is there");
        assert!(config(&without, None)["models"][0].get("vision").is_none(), "a sibling projector never turns a native pack's pictures on");
        assert_eq!(config(&with, None)["models"][0]["vision"], "dynamic", "the pack's own tower still decides");
        // and the notes say the same thing the config says
        prepared.artifacts.insert("pack".to_string(), without.clone());
        prepared.model.shards = vec![without.clone()];
        prepared.options.mmproj = None;
        let notes = a.launch_notes(&prepared, &HardwareFacts::default()).join("\n");
        assert!(notes.contains("Pictures:") && notes.contains("no `vision/mmproj` section"), "{notes}");
    }

    /// A library with Basalt v0.6.2 and v0.7.0 (both write pack format 2) and a stamped pack made by v0.6.2, the shape of the real one.
    fn library_with_a_pack_made_by_v0_6_2(t: &Path) -> (Library, BasaltAdapter) {
        let lib = Library::new(t.join("lib"));
        for (version, commit, exe, tools) in [("v0.6.2", Some(COMMIT), "src/bin/basalt.exe", "src/tools"), ("v0.7.0", None, "bin/basalt.exe", "tools")] {
            let d = lib.build_dir(EngineId::Basalt, &format!("{version}-cuda13"));
            std::fs::create_dir_all(d.join(exe).parent().unwrap()).unwrap();
            std::fs::write(d.join(exe), b"exe").unwrap();
            std::fs::create_dir_all(d.join(tools)).unwrap();
            std::fs::write(d.join(tools).join("model_file.py"), "VERSION = 2\n").unwrap();
            // the converter folder is the same files for both builds, as in the real library
            for f in CONVERTER_FILES {
                let p = d.join("converter").join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, format!("# {f}")).unwrap();
            }
            let bin_dir = Path::new(exe).parent().unwrap().to_string_lossy().into_owned();
            let py = t.join(format!("python-{version}.exe"));
            std::fs::write(&py, b"py").unwrap();
            std::fs::write(
                d.join("engine.json"),
                json!({ "engine": "basalt", "version": version, "backend": "cuda13", "commit": commit, "mode": "downloaded", "server_exe": exe, "bin_dir": bin_dir,
                    "components": { "converter_dir": "root:converter", "python": py.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z" })
                .to_string(),
            )
            .unwrap();
        }
        let ad = BasaltAdapter::new(lib.clone());
        let old = ad.installed().into_iter().find(|b| b.build.version == "v0.6.2").unwrap();
        let dir = derived::derived_dir(&lib, EngineId::Basalt, KIND, &ad.pack_inputs(&old).unwrap()).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join(PACK_NAME);
        let mut head = b"BASALTMF".to_vec();
        head.extend_from_slice(&2u32.to_le_bytes());
        head.extend_from_slice(&[0u8; 52]);
        std::fs::write(&pack, &head).unwrap();
        plinth_core::fingerprint::write_stamp(&dir, &ad.pack_inputs(&old).unwrap(), &[pack]).unwrap();
        (lib, ad)
    }

    fn build_of(ad: &BasaltAdapter, version: &str) -> InstalledBuild {
        ad.installed().into_iter().find(|b| b.build.version == version).unwrap()
    }

    /// A pure synthetic installed Basalt build for the v0.10 format-version paths: a tiny GGUF fixture, dummy
    /// converter/python files and the build's own `tools/model_file.py` text.
    fn synthetic_build(library: &Library, t: &Path, version: &str, model_file_py: &str) -> InstalledBuild {
        let d = library.build_dir(EngineId::Basalt, &format!("{version}-cuda13"));
        let exe = d.join("bin").join("basalt.exe");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"exe").unwrap();
        let tools = d.join("tools");
        std::fs::create_dir_all(&tools).unwrap();
        std::fs::write(tools.join("model_file.py"), model_file_py).unwrap();
        let conv = d.join("converter");
        for f in CONVERTER_FILES {
            let p = conv.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, format!("# {f}")).unwrap();
        }
        let py = t.join(format!("python-{version}.exe"));
        std::fs::write(&py, b"py").unwrap();
        std::fs::write(
            d.join("engine.json"),
            json!({"engine": "basalt", "version": version, "backend": "cuda13", "commit": null, "mode": "downloaded",
                "server_exe": "bin/basalt.exe", "bin_dir": "bin",
                "components": {"converter_dir": "root:converter", "python": py.to_string_lossy()},
                "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"})
                .to_string(),
        )
        .unwrap();
        InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: version.into(), backend: Backend::Cuda13 },
            root: d.clone(),
            bin_dir: d.join("bin"),
            server_exe: exe,
            mode: InstallMode::Downloaded,
            commit: None,
            components: BTreeMap::from([("converter_dir".to_string(), conv), ("python".to_string(), py)]),
        }
    }

    /// A tiny synthetic GGUF fixture whose content digest is recorded, so its pack identity is a real content identity
    /// and derived lookup can find a stamp (no real model or pinned hashes are needed).
    fn synthetic_model(library: &Library, t: &Path) -> ModelFiles {
        let model = fake_qwen4exp_gguf(t, 41, Some(4), Some(1), "qwen4exp");
        for shard in &model.shards {
            let sha = plinth_core::hash::sha256_file(shard).unwrap().0;
            crate::model_digest::record(library, shard, &sha, crate::model_digest::Origin::Import).unwrap();
        }
        model
    }

    /// A stamped converted-pack folder for one synthetic build and model. Only the header's magic and version are
    /// used by `pick_build_for`; the stamp is the real `derived` lookup input for that build.
    fn synthetic_pack_for(ad: &BasaltAdapter, build: &InstalledBuild, model: &ModelFiles, format: u32) -> PathBuf {
        let inputs = ad.pack_inputs_for(build, model, None).unwrap();
        let dir = derived::derived_dir(&ad.library, EngineId::Basalt, KIND, &inputs).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join(PACK_NAME);
        let mut head = b"BASALTMF".to_vec();
        head.extend_from_slice(&format.to_le_bytes());
        head.extend_from_slice(&[0u8; 52]);
        std::fs::write(&pack, head).unwrap();
        plinth_core::fingerprint::write_stamp(&dir, &inputs, &[pack.clone()]).unwrap();
        pack
    }

    /// A fresh stamped converted pack with the verify-rule marker in force: the reusable shape the guard must
    /// refuse for v3 and keep for v2, without touching its stamp or marker.
    fn synthetic_verified_pack_for(ad: &BasaltAdapter, build: &InstalledBuild, model: &ModelFiles, format: u32) -> (PathBuf, PathBuf) {
        let inputs = ad.pack_inputs_for(build, model, None).unwrap();
        let dir = derived::derived_dir(&ad.library, EngineId::Basalt, KIND, &inputs).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join(PACK_NAME);
        let mut head = b"BASALTMF".to_vec();
        head.extend_from_slice(&format.to_le_bytes());
        head.extend_from_slice(&[0u8; 52]);
        std::fs::write(&pack, head).unwrap();
        plinth_core::fingerprint::write_stamp_with(&dir, &inputs, &[pack.clone()], BTreeMap::from([(convert::VERIFY_RULE_KEY.to_string(), verify_rule_id())])).unwrap();
        (dir, pack)
    }

    fn set_pack_format(pack: &Path, format: u32) {
        let mut bytes = std::fs::read(pack).unwrap();
        bytes[8..12].copy_from_slice(&format.to_le_bytes());
        std::fs::write(pack, bytes).unwrap();
    }

    fn derived_dirs_count(lib: &Library) -> usize {
        std::fs::read_dir(lib.root().join("derived").join("basalt")).map(|r| r.flatten().count()).unwrap_or(0)
    }

    fn error_text<T>(r: crate::Result<T>) -> String {
        match r {
            Ok(_) => panic!("expected a refusal"),
            Err(e) => e.to_string(),
        }
    }

    fn assert_v3_reuse_refusal(e: &str, version: &str) {
        assert!(e.contains("Plinth cannot reuse the existing converted Basalt pack"), "{e}");
        assert!(e.contains(&format!("with Basalt {version}")), "{e}");
        assert!(e.contains("format version 3") && e.contains("written in parts") && e.contains("does not support multi-part"), "{e}");
        assert!(e.contains("did not convert or switch") && e.contains("left the existing pack, stamp and verify marker unchanged"), "{e}");
    }

    #[test]
    fn v3_derived_pack_is_refused_in_plan_prepared_and_prepare_and_preserved() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let new = synthetic_build(&lib, t.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n");
        let model = synthetic_model(&lib, t.path());
        let (dir, pack) = synthetic_verified_pack_for(&ad, &new, &model, 2);
        assert_eq!(pack_format_version(&pack), Some(2));
        assert!(ad.pack_status_for(&new, &model, None).unwrap().1.usable());
        assert!(pack_verified(&dir));
        // v2 positive: a fresh verified single-file v2 pack keeps working through every reuse path.
        let plan_v2 = ad.plan(&model, &LaunchOptions::default()).unwrap();
        assert_eq!(plan_v2.build.build.version, "v0.10.0");
        assert!(plan_v2.derived.is_none(), "{plan_v2:?}");
        let ro_v2 = ad.prepared_readonly(&plan_v2).unwrap();
        assert_eq!(ro_v2.artifacts["pack"], pack);
        let prepared_v2 = ad.prepare(&plan_v2, &crate::adapter::NoProgress).unwrap();
        assert_eq!(prepared_v2.artifacts["pack"], pack);
        assert_eq!(prepared_v2.fingerprint, ro_v2.fingerprint);
        assert!(pack_verified(&dir));

        // Same fresh stamp and verify marker, artifact header now v3 (same byte size).
        set_pack_format(&pack, 3);
        assert_eq!(pack_format_version(&pack), Some(3));
        assert!(ad.pack_status_for(&new, &model, None).unwrap().1.usable());
        assert!(pack_verified(&dir));
        let pack_before = std::fs::read(&pack).unwrap();
        let stamp_before = std::fs::read(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap();
        let dirs_before = derived_dirs_count(&lib);
        // Selection itself is unchanged (single-build fallback); plan refuses with the same explicit explanation.
        let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(chosen.build.version, "v0.10.0");
        assert!(why.is_none());
        let e = error_text(ad.plan(&model, &LaunchOptions::default()));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        // Explicit selection is refused, never silently switched to another build or pack.
        let explicit = LaunchOptions { build: Some(new.build.clone()), ..LaunchOptions::default() };
        assert_eq!(ad.pick_build_for(&explicit, &model).unwrap().0.build.version, "v0.10.0");
        let e = error_text(ad.plan(&model, &explicit));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        // The readonly and prepare paths share the same refusal even for a plan approved before the header changed.
        let e = error_text(ad.prepared_readonly(&plan_v2));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        let e = error_text(ad.prepare(&plan_v2, &crate::adapter::NoProgress));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        // Nothing was converted, switched, deleted, moved or rewritten; the marker is still in force.
        assert_eq!(std::fs::read(&pack).unwrap(), pack_before);
        assert_eq!(std::fs::read(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap(), stamp_before);
        assert_eq!(derived_dirs_count(&lib), dirs_before);
        assert!(pack_verified(&dir));
        assert!(ad.pack_status_for(&new, &model, None).unwrap().1.usable());
    }

    #[test]
    fn v3_derived_pack_without_a_current_verify_marker_is_refused_not_silently_reconverted() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let new = synthetic_build(&lib, t.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n");
        let model = synthetic_model(&lib, t.path());
        let (dir, pack) = synthetic_verified_pack_for(&ad, &new, &model, 2);
        let plan_v2 = ad.plan(&model, &LaunchOptions::default()).unwrap();
        let inputs = ad.pack_inputs_for(&new, &model, None).unwrap();
        set_pack_format(&pack, 3);
        // Stamp lacks the current verify-rule marker: the old path would plan/re-run checks (and could rewrite).
        plinth_core::fingerprint::write_stamp(&dir, &inputs, &[pack.clone()]).unwrap();
        assert!(!pack_verified(&dir));
        assert!(ad.pack_status_for(&new, &model, None).unwrap().1.usable());
        let pack_before = std::fs::read(&pack).unwrap();
        let stamp_before = std::fs::read(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap();
        let dirs_before = derived_dirs_count(&lib);
        let e = error_text(ad.plan(&model, &LaunchOptions::default()));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        let e = error_text(ad.prepared_readonly(&plan_v2));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        let e = error_text(ad.prepare(&plan_v2, &crate::adapter::NoProgress));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        assert_eq!(std::fs::read(&pack).unwrap(), pack_before);
        assert_eq!(std::fs::read(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap(), stamp_before);
        assert_eq!(derived_dirs_count(&lib), dirs_before);
        assert!(!pack_verified(&dir), "the old marker was left as it was, not rewritten");
    }

    #[test]
    fn known_incompatible_declaration_is_refused_but_unknowns_get_no_new_gate() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let new = synthetic_build(&lib, t.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n");
        let model = synthetic_model(&lib, t.path());
        let (dir, pack) = synthetic_verified_pack_for(&ad, &new, &model, 2);
        let plan_v2 = ad.plan(&model, &LaunchOptions::default()).unwrap();
        // Known incompatible declaration: the build now declares only VERSION = 3 and no longer reads v2.
        std::fs::write(new.root.join("tools").join("model_file.py"), "VERSION = 3\n").unwrap();
        assert_eq!(build_format_versions(&new), Some(FormatVersions { writes: 3, legacy: None }));
        let pack_before = std::fs::read(&pack).unwrap();
        let stamp_before = std::fs::read(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap();
        let dirs_before = derived_dirs_count(&lib);
        for e in [
            error_text(ad.plan(&model, &LaunchOptions::default())),
            error_text(ad.plan(&model, &LaunchOptions { build: Some(new.build.clone()), ..LaunchOptions::default() })),
            error_text(ad.prepared_readonly(&plan_v2)),
            error_text(ad.prepare(&plan_v2, &crate::adapter::NoProgress)),
        ] {
            assert!(e.contains("tools/model_file.py declares VERSION = 3") && e.contains("does not include reading that format"), "{e}");
            assert!(e.contains("single-file format version 2") && e.contains("left the existing pack, stamp and verify marker unchanged"), "{e}");
        }
        assert_eq!(std::fs::read(&pack).unwrap(), pack_before);
        assert_eq!(std::fs::read(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap(), stamp_before);
        assert_eq!(derived_dirs_count(&lib), dirs_before);
        assert!(pack_verified(&dir));

        // Unknown declaration: unreadable model_file.py must not add a new gate; v2 still reuses as before.
        let t2 = tempfile::tempdir().unwrap();
        let lib2 = Library::new(t2.path().join("lib2"));
        let ad2 = BasaltAdapter::new(lib2.clone());
        let unknown = synthetic_build(&lib2, t2.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\n# no VERSION here\n");
        let model2 = synthetic_model(&lib2, t2.path());
        let (_dir_u, pack_u) = synthetic_verified_pack_for(&ad2, &unknown, &model2, 2);
        assert!(build_format_versions(&unknown).is_none());
        let plan_u = ad2.plan(&model2, &LaunchOptions::default()).unwrap();
        assert!(plan_u.derived.is_none());
        assert_eq!(ad2.prepared_readonly(&plan_u).unwrap().artifacts["pack"], pack_u);
        assert_eq!(ad2.prepare(&plan_u, &crate::adapter::NoProgress).unwrap().artifacts["pack"], pack_u);

        // Unknown pack header: an unreadable header gets no new gate either (existing fresh-stamp behavior kept).
        let t3 = tempfile::tempdir().unwrap();
        let lib3 = Library::new(t3.path().join("lib3"));
        let ad3 = BasaltAdapter::new(lib3.clone());
        let new3 = synthetic_build(&lib3, t3.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n");
        let model3 = synthetic_model(&lib3, t3.path());
        let (_dir_h, pack_h) = synthetic_verified_pack_for(&ad3, &new3, &model3, 2);
        let mut bytes = std::fs::read(&pack_h).unwrap();
        bytes[..8].copy_from_slice(b"NOTAPACK");
        std::fs::write(&pack_h, bytes).unwrap();
        assert_eq!(pack_format_version(&pack_h), None);
        assert!(pack_verified(&_dir_h));
        let plan_h = ad3.plan(&model3, &LaunchOptions::default()).unwrap();
        assert!(plan_h.derived.is_none());
        assert_eq!(ad3.prepared_readonly(&plan_h).unwrap().artifacts["pack"], pack_h);
        assert_eq!(ad3.prepare(&plan_h, &crate::adapter::NoProgress).unwrap().artifacts["pack"], pack_h);
    }

    #[test]
    fn explicit_v0_10_selection_is_refused_not_switched_to_an_older_v2_build() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let old = synthetic_build(&lib, t.path(), "v0.7.2", "VERSION = 2\n");
        let new = synthetic_build(&lib, t.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n");
        let model = synthetic_model(&lib, t.path());
        let (old_dir, old_pack) = synthetic_verified_pack_for(&ad, &old, &model, 2);
        let (new_dir, new_pack) = synthetic_verified_pack_for(&ad, &new, &model, 3);
        assert!(pack_verified(&old_dir) && pack_verified(&new_dir));
        // Default selection still chooses the usable older build and reuses its v2 pack.
        let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(chosen.build.version, "v0.7.2");
        assert!(why.as_deref().is_some_and(|w| w.contains("v0.10.0") && w.contains("v0.7.2")), "{why:?}");
        let old_plan = ad.plan(&model, &LaunchOptions::default()).unwrap();
        assert_eq!(old_plan.build.build.version, "v0.7.2");
        assert_eq!(ad.prepared_readonly(&old_plan).unwrap().artifacts["pack"], old_pack);
        // Explicit v0.10.0 selection is refused with v3 refusal; it is not silently switched to the older build.
        let explicit = LaunchOptions { build: Some(new.build.clone()), ..LaunchOptions::default() };
        assert_eq!(ad.pick_build_for(&explicit, &model).unwrap().0.build.version, "v0.10.0");
        let e = error_text(ad.plan(&model, &explicit));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        assert!(!e.contains("with Basalt v0.7.2"), "{e}");
        assert!(pack_verified(&new_dir));
        assert_eq!(pack_format_version(&new_pack), Some(3));
    }

    #[test]
    fn native_basalt_path_stays_independent_of_a_v3_derived_pack_refusal() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let new = synthetic_build(&lib, t.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n");
        let model = synthetic_model(&lib, t.path());
        let (dir, pack) = synthetic_verified_pack_for(&ad, &new, &model, 3);
        let pack_before = std::fs::read(&pack).unwrap();
        let stamp_before = std::fs::read(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap();
        let e = error_text(ad.plan(&model, &LaunchOptions::default()));
        assert_v3_reuse_refusal(&e, "v0.10.0");
        // Independent native .basalt model path: no derived lookup, no format refusal.
        let native = t.path().join("third-party-native.basalt");
        write_v2_pack(&native, &[("experts", vec![1u8; 8])]);
        let native_model = native_pack::model_files(&native).unwrap();
        assert!(native_pack::is_model(&lib, &native_model));
        let sha = plinth_core::hash::sha256_file(&native).unwrap().0;
        model_digest::record(&lib, &native, &sha, model_digest::Origin::Import).unwrap();
        let native_plan = ad.plan(&native_model, &LaunchOptions::default()).unwrap();
        assert_eq!(native_plan.build.build.version, "v0.10.0");
        assert_eq!(native_plan.native_pack.as_deref(), Some(native.as_path()));
        assert!(native_plan.derived.is_none());
        assert!(native_plan.steps.iter().any(|s| s.contains("no conversion")), "{:?}", native_plan.steps);
        let native_prepared = ad.prepare(&native_plan, &crate::adapter::NoProgress).unwrap();
        assert_eq!(native_prepared.artifacts["pack"], native);
        assert!(native_prepared.fingerprint.starts_with("basalt-native-"), "{}", native_prepared.fingerprint);
        assert_eq!(ad.prepared_readonly(&native_plan).unwrap().fingerprint, native_prepared.fingerprint);
        // The v3 derived pack and its fresh marker were untouched by the native path too.
        assert_eq!(std::fs::read(&pack).unwrap(), pack_before);
        assert_eq!(std::fs::read(dir.join(plinth_core::fingerprint::STAMP_FILE)).unwrap(), stamp_before);
        assert!(pack_verified(&dir));
        assert_eq!(pack_format_version(&pack), Some(3));
    }

    #[test]
    fn a_v0_10_build_with_legacy_v2_readability_uses_its_single_file_v2_pack() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let model = synthetic_model(&lib, t.path());
        let old = synthetic_build(&lib, t.path(), "v0.7.2", "MAGIC = b\"BASALTMF\"\nVERSION = 2\n");
        let new = synthetic_build(&lib, t.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\nVERSION = 3\nLEGACY_VERSION = 2\n");
        let _old_pack = synthetic_pack_for(&ad, &old, &model, 2);
        let _new_pack = synthetic_pack_for(&ad, &new, &model, 2);
        assert!(ad.pack_status_for(&old, &model, None).unwrap().1.usable(), "fixture pack is usable for the old build");
        assert!(ad.pack_status_for(&new, &model, None).unwrap().1.usable(), "fixture pack is usable for the new build");
        let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(chosen.build.version, "v0.10.0", "v0.10.0 reads the legacy v2 single-file pack; why={why:?}");
        assert!(why.is_none(), "no false 'cannot read' warning for v0.10.0");
        // Explicit selection still wins, regardless of the format check.
        let explicit = LaunchOptions { build: Some(old.build.clone()), ..LaunchOptions::default() };
        assert_eq!(ad.pick_build_for(&explicit, &model).unwrap().0.build.version, "v0.7.2");
    }

    #[test]
    fn a_v0_10_build_that_declares_only_v3_does_not_claim_a_v2_pack() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let model = synthetic_model(&lib, t.path());
        let old = synthetic_build(&lib, t.path(), "v0.7.2", "VERSION = 2\n");
        let new = synthetic_build(&lib, t.path(), "v0.10.0", "VERSION = 3\n");
        let _old_pack = synthetic_pack_for(&ad, &old, &model, 2);
        let _new_pack = synthetic_pack_for(&ad, &new, &model, 2);
        let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(chosen.build.version, "v0.7.2", "a build declaring only VERSION = 3 must not be relaxed to read v2");
        assert!(why.as_deref().is_some_and(|w| w.contains("v0.10.0") && w.contains("cannot be shown to read it")), "{why:?}");
        let explicit = LaunchOptions { build: Some(new.build.clone()), ..LaunchOptions::default() };
        assert_eq!(ad.pick_build_for(&explicit, &model).unwrap().0.build.version, "v0.10.0");
    }

    #[test]
    fn a_v3_parts_pack_is_not_claimed_as_supported_by_pick_build_for() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let model = synthetic_model(&lib, t.path());
        let old = synthetic_build(&lib, t.path(), "v0.7.2", "VERSION = 2\n");
        let new = synthetic_build(&lib, t.path(), "v0.10.0", "VERSION = 3\nLEGACY_VERSION = 2\n");
        let _old_pack = synthetic_pack_for(&ad, &old, &model, 2);
        let _new_pack = synthetic_pack_for(&ad, &new, &model, 3);
        let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(chosen.build.version, "v0.7.2", "Plinth does not support v3 packs in parts; do not claim v0.10.0 can use one");
        assert!(why.is_some(), "the unsupported v3 pack is named in the fallback reason");
    }

    #[test]
    fn a_conflicting_model_file_declaration_is_not_guessed_for_a_v2_pack() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let model = synthetic_model(&lib, t.path());
        let old = synthetic_build(&lib, t.path(), "v0.7.2", "VERSION = 2\n");
        let conflicting = synthetic_build(&lib, t.path(), "v0.10.0", "VERSION = 3\nLEGACY_VERSION = 3\n");
        let _old_pack = synthetic_pack_for(&ad, &old, &model, 2);
        let _new_pack = synthetic_pack_for(&ad, &conflicting, &model, 2);
        assert!(build_format_versions(&conflicting).is_none(), "conflicting declarations are unknown, not a readable set");
        let (chosen, why) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(chosen.build.version, "v0.7.2", "a conflicting model_file cannot claim the v2 pack");
        assert!(why.is_some());
        let explicit = LaunchOptions { build: Some(conflicting.build.clone()), ..LaunchOptions::default() };
        assert_eq!(ad.pick_build_for(&explicit, &model).unwrap().0.build.version, "v0.10.0");
    }

    #[test]
    fn an_unreadable_model_file_does_not_claim_a_pack_format() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let model = synthetic_model(&lib, t.path());
        let old = synthetic_build(&lib, t.path(), "v0.7.2", "VERSION = 2\n");
        let unknown = synthetic_build(&lib, t.path(), "v0.10.0", "MAGIC = b\"BASALTMF\"\n# no VERSION here\n");
        let _old_pack = synthetic_pack_for(&ad, &old, &model, 2);
        let _unknown_pack = synthetic_pack_for(&ad, &unknown, &model, 2);
        let (chosen, _) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(chosen.build.version, "v0.7.2", "an unknown format cannot be guessed from the version string or file name");
    }

    #[test]
    fn the_choice_for_the_q5_k_downs_comes_from_the_models_own_file_and_is_the_default_when_it_says_nothing() {
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("models").join("sc117").join("m");
        std::fs::create_dir_all(&dir).unwrap();
        let file = "m-00001-of-00001.gguf";
        let shard = dir.join(file);
        std::fs::write(&shard, crate::gguf::testutil::Builder::new().str("general.architecture", "qwen4exp").build()).unwrap();
        let model = ModelFiles { name: "m".into(), shards: vec![shard], total_bytes: 1, facts: Default::default(), companions: vec![] };
        // no settings file at all: the step's own default
        assert_eq!(down_choice_of(&model), requant::DEFAULT_DOWN_CHOICE);
        // each of the three choices is read from the file's entry, by the name serde gives it
        for (text, want) in [("as_is", requant::DownChoice::AsIs), ("q5_1", requant::DownChoice::Q5_1), ("q8_0", requant::DownChoice::Q8_0)] {
            let json = format!("{{\"schema\":1,\"models\":{{\"{file}\":{{\"basalt_down_experts\":\"{text}\"}}}}}}");
            std::fs::write(dir.join(crate::modelmeta::FILE_NAME), json).unwrap();
            assert_eq!(down_choice_of(&model), want, "{text}");
        }
        // the setting decides how good the pack is, never whether the model runs: a file that does not read, or a value the step does not
        // know, is the default instead of a refusal
        for broken in [
            "{\"schema\":1,\"models\":{\"m-00001-of-00001.gguf\":{\"basalt_down_experts\":\"q4_k\"}}}".to_string(),
            format!("{{\"schema\":1,\"models\":{{\"{file}\":{{\"basalt_down_experts\":7}}}}}}"),
            "{not json".to_string(),
        ] {
            std::fs::write(dir.join(crate::modelmeta::FILE_NAME), &broken).unwrap();
            assert_eq!(down_choice_of(&model), requant::DEFAULT_DOWN_CHOICE, "{broken}");
        }
        // an entry that is about another file does not decide this one
        std::fs::write(dir.join(crate::modelmeta::FILE_NAME), "{\"schema\":1,\"models\":{\"other.gguf\":{\"basalt_down_experts\":\"q8_0\"}}}").unwrap();
        assert_eq!(down_choice_of(&model), requant::DEFAULT_DOWN_CHOICE);
    }

    #[test]
    fn a_pack_stamped_by_other_conversion_code_than_the_running_one_is_not_fresh() {
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let mut b = build_of(&ad, "v0.7.0");
        b.build.version = "v0.7.1".into();
        let digests = |requant: &str, mtp: &str, gguf: &str| CodeDigests { requant: requant.into(), mtp: mtp.into(), gguf: gguf.into() };
        // a pack made while the code digests were A, M and G
        let made_with = ad.pack_inputs_with(&b, &digests("A", "M", "G"), None, None).unwrap();
        let dir = derived::derived_dir(&lib, EngineId::Basalt, KIND, &made_with).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join(PACK_NAME);
        let mut head = b"BASALTMF".to_vec();
        head.extend_from_slice(&2u32.to_le_bytes());
        head.extend_from_slice(&[0u8; 52]);
        std::fs::write(&pack, head).unwrap();
        plinth_core::fingerprint::write_stamp(&dir, &made_with, &[pack]).unwrap();
        let fresh = |d: &CodeDigests| derived::lookup(&lib, EngineId::Basalt, KIND, &ad.pack_inputs_with(&b, d, None, None).unwrap()).unwrap().1.usable();
        assert!(fresh(&digests("A", "M", "G")), "the same code finds its pack");
        assert!(!fresh(&digests("B", "M", "G")), "a changed requantize step makes the pack stale");
        assert!(!fresh(&digests("A", "N", "G")), "a changed drafter step makes the pack stale");
        assert!(!fresh(&digests("A", "M", "H")), "a changed GGUF reader makes the pack stale");
        // the digests are in the identity text, and the running code's own are what `pack_inputs` uses
        assert_ne!(mtp::identity_text_with("M"), mtp::identity_text_with("N"));
        let table = requant::table_for("v0.7.1").or_else(|| requant::table_for("v0.7.0")).unwrap();
        assert_ne!(table.identity_text_with("A", requant::DownChoice::Q5_1), table.identity_text_with("B", requant::DownChoice::Q5_1));
        assert_ne!(table.identity_text_with("A", requant::DownChoice::Q5_1), table.identity_text_with("A", requant::DownChoice::AsIs), "the choice is in the identity: two choices, two packs");
        assert_ne!(crate::gguf::identity_text_with("G"), crate::gguf::identity_text_with("H"));
        assert!(mtp::identity_text().contains(mtp::code_digest()) && table.identity_text().contains(requant::code_digest()));
        assert!(crate::gguf::identity_text_with(crate::gguf::code_digest()).contains(crate::gguf::code_digest()));
        // the GGUF reader is one source of the identity, named next to the two steps, and the running code is in it
        let source_of = |d: &CodeDigests| {
            let inputs = ad.pack_inputs_with(&b, d, None, None).unwrap();
            let s = inputs.sources.iter().find(|s| s.role == "converter:plinth-gguf").unwrap_or_else(|| panic!("the GGUF reader is a source: {inputs:?}"));
            s.sha256.clone()
        };
        assert_eq!(source_of(&digests("A", "M", "G")), plinth_core::hash::sha256_bytes(crate::gguf::identity_text_with("G").as_bytes()));
        assert_ne!(source_of(&digests("A", "M", "G")), source_of(&digests("A", "M", "H")));
        // Issue #279, the positive half: reading metadata beside the reader (the context and rope keys the screens show)
        // is not a source of the identity, so a change there leaves a made pack usable instead of silently re-converting it.
        let inputs = ad.pack_inputs_with(&b, &digests("A", "M", "G"), None, None).unwrap();
        assert!(inputs.sources.iter().all(|s| !s.role.contains("meta") && !s.role.contains("facts")), "metadata reading is not a source: {:?}", inputs.sources);
        // and the pack made with those digests is still the one the running code looks for
        assert!(fresh(&digests("A", "M", "G")), "nothing that only reads metadata makes the pack stale");
        assert_eq!(ad.pack_inputs(&b).unwrap().fingerprint().unwrap(), ad.pack_inputs_with(&b, &CodeDigests::current(), None, None).unwrap().fingerprint().unwrap());
        // the digest of source text ignores line endings and the tests that follow the code
        assert_eq!(source_digest("a
b\n#[cfg(test)]\nmod tests {}"), source_digest("a\nb"));
        assert_ne!(source_digest("a\nb"), source_digest("a\nc"));
    }

    #[test]
    fn a_pack_made_by_v0_6_2_is_not_a_v0_7_0_pack_although_both_write_format_2() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let (old, new) = (build_of(&ad, "v0.6.2"), build_of(&ad, "v0.7.0"));
        // the header and both builds say format 2, the converter files are the same files
        let pack = find_pack(&ad.pack_status(&old).unwrap().0).unwrap();
        assert_eq!((pack_format_version(&pack), build_format_version(&old), build_format_version(&new)), (Some(2), Some(2), Some(2)));
        // v0.7.0 adds only Plinth's trunk adapter to them (the pinned file needs it there, and v0.6.2 never gets it), and the GGUF
        // reader and requantize step its conversion plans with
        let (old_in, new_in) = (ad.pack_inputs(&old).unwrap(), ad.pack_inputs(&new).unwrap());
        assert_eq!(new_in.sources[..old_in.sources.len()], old_in.sources[..]);
        assert_eq!(new_in.sources.len(), old_in.sources.len() + 3);
        let adapter = &new_in.sources[old_in.sources.len()];
        assert_eq!((adapter.role.as_str(), adapter.sha256.as_str()), ("converter:plinth-trunk-adapter.py", plinth_core::hash::sha256_bytes(TRUNK_ADAPTER_PY.replace("
", "\n").as_bytes()).as_str()));
        let gg = &new_in.sources[old_in.sources.len() + 1];
        assert_eq!((gg.role.as_str(), gg.sha256.as_str()), ("converter:plinth-gguf", plinth_core::hash::sha256_bytes(crate::gguf::identity_text_with(crate::gguf::code_digest()).as_bytes()).as_str()));
        assert!(old_in.sources.iter().all(|s| s.role != "converter:plinth-gguf"), "a v0.6.2 pack is made without the tensor-table steps");
        let rq = new_in.sources.last().unwrap();
        assert_eq!((rq.role.as_str(), rq.sha256.as_str()), ("converter:plinth-requant", plinth_core::hash::sha256_bytes(requant::table_for("v0.7.0").unwrap().identity_text().as_bytes()).as_str()));
        assert_ne!(old_in.fingerprint().unwrap(), new_in.fingerprint().unwrap());
        // but the stamp names the version that made the pack
        assert!(ad.pack_status(&old).unwrap().1.usable());
        assert!(!ad.pack_status(&new).unwrap().1.usable(), "v0.7.0 has no pack of its own");
        let made = ad.pack_made_by_other(&new).expect("the pack of v0.6.2 is found and named");
        assert_eq!((made.made_by.as_str(), made.converter_files, made.prep_flags.len()), ("v0.6.2", 15, 3));
        assert!(ad.pack_made_by_other(&old).is_none(), "v0.6.2 has its own pack");
        // the model is started on v0.6.2, with the reason in words; nothing is converted
        let Some(model) = pinned_model(&ad.library, t.path()) else { return };
        let (b, why) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(b.build.version, "v0.6.2");
        let why = why.unwrap();
        assert!(why.contains("v0.7.0") && why.contains("made by Basalt v0.6.2") && why.contains("37 GB") && why.contains("never does that by itself"), "{why}");
        // naming the build explicitly still reaches the check at start: v0.7.0 has no pack
        let on_new = LaunchOptions { build: Some(new.build.clone()), ..LaunchOptions::default() };
        assert_eq!(ad.pick_build_for(&on_new, &model).unwrap().0.build.version, "v0.7.0");
        assert!(!ad.pack_status(&ad.pick_build_for(&on_new, &model).unwrap().0).unwrap().1.usable());
    }

    #[test]
    fn basalt_never_shares_a_pack_between_files_of_the_same_sizes() {
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let b = build_of(&ad, "v0.7.0");
        let s = crate::qwen4_tests::pinned_size_sets(t.path(), &lib);
        // a pack stamped for the verified set (the published hashes, shown by the download record)
        let iv = ad.pack_inputs_for(&b, &s.verified, None).unwrap();
        assert_eq!(iv.fingerprint().unwrap(), ad.pack_inputs(&b).unwrap().fingerprint().unwrap(), "stamps written before this stay valid");
        let (dir_v, _) = ad.pack_status_for(&b, &s.verified, None).unwrap();
        std::fs::create_dir_all(&dir_v).unwrap();
        std::fs::write(dir_v.join(PACK_NAME), b"pack").unwrap();
        plinth_core::fingerprint::write_stamp(&dir_v, &iv, &[PathBuf::from(PACK_NAME)]).unwrap();
        assert!(ad.pack_status_for(&b, &s.verified, None).unwrap().1.usable());
        // another file of the same sizes, and one nobody has hashed: neither finds that pack
        for (name, m) in [("another content", &s.other), ("content not looked at", &s.unhashed)] {
            let (dir, st) = ad.pack_status_for(&b, m, None).unwrap();
            assert!(!st.usable(), "Basalt reused the pack of the verified set for {name}");
            assert_ne!(dir, dir_v, "{name}");
        }
        // the side file of the requantize step is named by the content too, not by the published hashes
        assert_eq!(qwen4::content_ids(&lib, &s.verified), GGUF_SHARDS.iter().map(|p| p.sha256.to_string()).collect::<Vec<_>>());
        assert_ne!(qwen4::content_ids(&lib, &s.other), qwen4::content_ids(&lib, &s.verified));
    }

    #[test]
    fn the_reference_floor_of_located_tensors_is_for_proven_content_only() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let s = crate::qwen4_tests::pinned_size_sets(t.path(), &lib);
        let with_arch = |m: &ModelFiles| {
            let mut m = m.clone();
            m.facts.architecture = Some("qwen4exp".into());
            m
        };
        assert_eq!(located_floor(&lib, &with_arch(&s.verified)), MIN_LOCATED_TENSORS, "the SHA-256 of every part is the published one");
        // the same sizes with another content, and the same sizes nobody has looked at: the verifier's report of their own tensors decides
        assert_eq!(located_floor(&lib, &with_arch(&s.other)), 0);
        assert_eq!(located_floor(&lib, &with_arch(&s.unhashed)), 0);
        // the exact pack size goes the same way: an estimate for them
        assert!(crate::write_estimate::basalt_pack_bytes(&lib, &with_arch(&s.verified)).exact);
        assert!(!crate::write_estimate::basalt_pack_bytes(&lib, &with_arch(&s.other)).exact);
        assert!(!crate::write_estimate::basalt_pack_bytes(&lib, &with_arch(&s.unhashed)).exact);
    }

    #[test]
    fn basalt_refuses_a_preview_plan_and_a_file_replaced_after_approval() {
        use plinth_core::msg::{Code, HasCode};
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let mut build = build_of(&ad, "v0.7.0");
        build.components.insert("python".into(), t.path().join("python.exe"));
        let m = fake_pinned_gguf(t.path());
        let f = m.shards[0].clone();
        let plan_with = |id: InputIdentity| PrepPlan {
            engine: EngineId::Basalt,
            model: m.clone(),
            options: Default::default(),
            build: build.clone(),
            steps: vec![],
            extra_disk_bytes: 0,
            warnings: vec![],
            derived: None,
            write_cap: None,
            input_identity: Some(id),
            native_pack: None,
        };
        // nobody has read the file: the plan carries a preview, and prepare refuses it
        let preview = qwen4::basalt_input_identity(&lib, &m, None);
        assert!(!preview.hashed);
        let e = ad.prepare(&plan_with(preview), &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.coded().code, Code::PlanInputsUnresolved, "{e}");
        // read once, the plan carries the content identity the user approves
        qwen4::resolve_content(&lib, &m, &crate::adapter::NoProgress).unwrap();
        let approved = plan_with(qwen4::basalt_input_identity(&lib, &m, None));
        assert!(approved.input_identity.as_ref().unwrap().hashed);
        // another file of the same size takes the place of the model after the approval
        let mut bytes = std::fs::read(&f).unwrap();
        *bytes.last_mut().unwrap() ^= 0xff;
        std::fs::write(&f, bytes).unwrap();
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(30)).unwrap();
        let derived_before = std::fs::read_dir(lib.root().join("derived").join("basalt")).map(|d| d.count()).unwrap_or(0);
        let e = ad.prepare(&approved, &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.coded().code, Code::PlanInputChanged, "{e}");
        assert_eq!(std::fs::read_dir(lib.root().join("derived").join("basalt")).map(|d| d.count()).unwrap_or(0), derived_before, "nothing was written");
    }

    #[test]
    fn a_gguf_is_never_replaced_by_the_native_pack_and_the_pack_is_a_model_of_its_own() {
        use plinth_core::msg::{Code, HasCode};
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let m = fake_pinned_gguf(t.path());
        qwen4::resolve_content(&lib, &m, &crate::adapter::NoProgress).unwrap();
        // the published native pack in the library, with the record the get-pack action writes
        let pack = native_pack::target(&lib);
        std::fs::create_dir_all(pack.parent().unwrap()).unwrap();
        crate::qwen4_tests::sparse_file(&pack, native_pack::SIZE_BYTES);
        crate::model_digest::record(&lib, &pack, native_pack::SHA256, crate::model_digest::Origin::Download).unwrap();
        // 1. the selected GGUF is its own conversion, whatever is in the library
        let plan = ad.plan(&m, &LaunchOptions::default()).unwrap();
        assert!(plan.native_pack.is_none(), "a GGUF is never planned on the native pack");
        assert!(plan.derived.is_some(), "the GGUF gets its own conversion");
        assert_eq!(plan.model.name, m.name);
        // 2. next to it the pack is offered as another model: this file is not proven to be the SC117 weights
        let offer = native_pack::offer(&lib, &m, None, false, &crate::adapter::NoProgress).unwrap().unwrap();
        assert!(!offer.same_model, "a small same-name file is not the published set");
        // 3. the published pack itself is a model of its own: choosing it plans it as it is
        let entry = native_pack::model_entry(&lib);
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::hard_link(&pack, &entry).unwrap();
        crate::model_digest::record(&lib, &entry, native_pack::SHA256, crate::model_digest::Origin::Download).unwrap();
        let native = native_pack::model_files(&entry).unwrap();
        assert_eq!(native.name, native_pack::MODEL_NAME);
        assert!(native_pack::is_model(&lib, &native));
        assert_eq!(native_pack::installed_model(&lib), Some(entry.clone()));
        let np = ad.plan(&native, &LaunchOptions::default()).unwrap();
        assert_eq!(np.native_pack.as_deref(), Some(entry.as_path()));
        assert!(np.derived.is_none() && np.extra_disk_bytes == 0, "{np:?}");
        assert!(np.input_identity.as_ref().is_some_and(|i| i.hashed));
        let prepared = ad.prepare(&np, &crate::adapter::NoProgress).unwrap();
        assert_eq!(prepared.artifacts["pack"], entry);
        assert!(prepared.fingerprint.starts_with("basalt-native-"), "{}", prepared.fingerprint);
        // 4. a replaced pack is refused at prepare, never converted
        std::fs::write(&entry, b"another file, not the pack").unwrap();
        let e = ad.prepare(&np, &crate::adapter::NoProgress).unwrap_err();
        assert_eq!(e.coded().code, Code::PlanInputChanged, "{e}");
        // the replaced file is another`.basalt` pack now: it is planned as an unverified pack, not refused
        let native_now = native_pack::model_files(&entry).unwrap();
        let replanned = ad.plan(&native_now, &LaunchOptions::default()).unwrap();
        assert_eq!(replanned.native_pack.as_deref(), Some(entry.as_path()));
        assert!(replanned.warnings.iter().any(|w| w.contains("Unverified third-party pack")), "{:?}", replanned.warnings);
        // 5. and the GGUF is still its own conversion after all of that
        let again = ad.plan(&m, &LaunchOptions::default()).unwrap();
        assert!(again.native_pack.is_none(), "the pack never takes the selected file's place");
    }

    #[test]
    fn the_offer_says_same_model_only_for_the_sc117_files_proven_by_digest() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let dir = t.path().join("sc117");
        std::fs::create_dir_all(&dir).unwrap();
        let mut pinned = ModelFiles { name: "m".into(), shards: vec![], total_bytes: 0, facts: Default::default(), companions: vec![] };
        for (i, p) in GGUF_SHARDS.iter().enumerate() {
            let f = dir.join(format!("pinned-{i}.gguf"));
            crate::qwen4_tests::sparse_file(&f, p.size);
            crate::model_digest::record(&lib, &f, p.sha256, crate::model_digest::Origin::Download).unwrap();
            pinned.shards.push(f);
        }
        assert!(native_pack::selected_is_sc117(&lib, &pinned));
        let o = native_pack::offer(&lib, &pinned, None, false, &crate::adapter::NoProgress).unwrap().unwrap();
        assert!(o.same_model);
        // the same sizes with another digest are another model
        std::fs::write(&pinned.shards[0], b"other").unwrap();
        crate::model_digest::record(&lib, &pinned.shards[0], &"0".repeat(64), crate::model_digest::Origin::Download).unwrap();
        assert!(!native_pack::selected_is_sc117(&lib, &pinned));
        // and so is a small Qwen4-tagged file with the same name
        let other = fake_qwen4exp_gguf(&dir, 3, Some(1), None, "qwen4exp");
        assert!(!native_pack::selected_is_sc117(&lib, &other));
        let o = native_pack::offer(&lib, &other, None, false, &crate::adapter::NoProgress).unwrap().unwrap();
        assert!(!o.same_model);
    }

    fn fake_qwen4exp_gguf(dir: &Path, blocks: u32, interval: Option<u32>, nextn: Option<u32>, arch: &str) -> ModelFiles {
        let mut b = crate::gguf::testutil::Builder::new().str("general.architecture", arch).u32(&format!("{arch}.block_count"), blocks);
        if let Some(i) = interval {
            b = b.u32(&format!("{arch}.full_attention_interval"), i);
        }
        if let Some(n) = nextn {
            b = b.u32(&format!("{arch}.nextn_predict_layers"), n);
        }
        let p = dir.join(format!("{arch}-{blocks}-{}-{}.gguf", interval.unwrap_or(0), nextn.unwrap_or(0)));
        std::fs::write(&p, b.tensor("blk.0.w").build()).unwrap();
        ModelFiles::from_gguf(&p).unwrap()
    }

    /// A small file that has the pinned file's layer count, next-token block and expert types (the data is not there; nothing reads it).
    fn fake_pinned_gguf(dir: &Path) -> ModelFiles {
        fake_pinned_gguf_with(dir, false)
    }

    /// The same, with the tensors of the next-token layer the drafter step reads (and the token embedding) when `drafter` is set.
    fn fake_pinned_gguf_with(dir: &Path, drafter: bool) -> ModelFiles {
        let mut b = crate::gguf::testutil::Builder::new()
            .str("general.architecture", "qwen4exp")
            .u32("qwen4exp.block_count", qwen4::PINNED_BLOCK_COUNT as u32)
            .u32("qwen4exp.full_attention_interval", qwen4::PINNED_ATTENTION_INTERVAL as u32)
            .u32("qwen4exp.nextn_predict_layers", qwen4::PINNED_NEXTN_LAYERS as u32);
        for (l, g, u, d) in qwen4::pinned_expert_types() {
            if drafter && l == qwen4::PINNED_BLOCK_COUNT - 1 {
                continue; // the layer's own, full-size tensors come with the drafter's below
            }
            b = b.tensor_typed(&format!("blk.{l}.ffn_gate_exps.weight"), &[256, 2, 2], g, 0).tensor_typed(&format!("blk.{l}.ffn_up_exps.weight"), &[256, 2, 2], u, 0).tensor_typed(&format!("blk.{l}.ffn_down_exps.weight"), &[256, 2, 2], d, 0);
        }
        if drafter {
            for (name, dims, ty) in mtp::pinned_layer_tensors(qwen4::PINNED_BLOCK_COUNT - 1) {
                b = b.tensor_typed(&name, &dims, ty, 0);
            }
            b = b.tensor_typed("token_embd.weight", &[2048, 248_320], 12, 0);
        }
        let p = dir.join(if drafter { "pinned-like-with-layer.gguf" } else { "pinned-like.gguf" });
        std::fs::write(&p, b.build()).unwrap();
        let mut m = ModelFiles::from_gguf(&p).unwrap();
        if drafter {
            // the second shard is a file of its own (a tensor is in one shard only)
            let p2 = dir.join("pinned-like-with-layer-2.gguf");
            std::fs::write(&p2, crate::gguf::testutil::Builder::new().str("general.architecture", "qwen4exp").build()).unwrap();
            m.shards.push(p2);
        } else {
            m.shards.push(m.shards[0].clone()); // the job names both pinned shards
        }
        m
    }

    #[test]
    fn the_split_check_is_given_every_part_the_verifiers_report_and_the_models_own_list_of_split_tensors() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let mut b71 = build_of(&ad, "v0.7.0");
        b71.build.version = "v0.7.1".into();
        b71.components.insert("python".into(), t.path().join("python.exe"));
        let part = |name: &str, tensors: &[&str]| {
            let mut b = crate::gguf::testutil::Builder::new().str("general.architecture", "qwen4exp").u32("qwen4exp.block_count", 8).u32("qwen4exp.full_attention_interval", 4);
            for n in tensors {
                b = b.tensor(n);
            }
            let p = t.path().join(name);
            std::fs::write(&p, b.build()).unwrap();
            p
        };
        let first = part("m-1.gguf", &["blk.0.attn_qkv_gate.weight", "blk.0.attn_q.weight"]);
        let second = part("m-2.gguf", &["blk.5.ssm_beta_alpha.weight", "blk.6.hc_ffn_down_inject.weight", "blk.6.attn_k.weight"]);
        let mut m = ModelFiles::from_gguf(&first).unwrap();
        m.shards.push(second.clone());
        let job = ad.pack_job(&b71, &m, None).unwrap();
        let split = job.steps.iter().find(|s| s.name == "split-check").unwrap();
        let verify = job.steps.iter().find(|s| s.name == "verify").unwrap();
        // every part is an argument of the script, not only the first
        assert_eq!(&split.args[split.args.len() - 2..], [first.to_string_lossy().into_owned(), second.to_string_lossy().into_owned()]);
        assert!(matches!(split.accept, Accept::SplitChecked { parts: 2 }), "{:?}", split.accept);
        let env = |k: &str| split.env.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        // the report of the verify step is the file the executor leaves for it
        assert_eq!(env("PLINTH_VERIFY_REPORT").as_deref(), Some("{work}/steps/verify.out"));
        assert_eq!(verify.name, "verify");
        // the models own list, from every part, sorted
        assert_eq!(env("PLINTH_SPLIT_EXPECTED").as_deref(), Some("blk.0.attn_qkv_gate.weight,blk.5.ssm_beta_alpha.weight,blk.6.hc_ffn_down_inject.weight"));
        // a part whose tensor directory cannot be read gives no list, and the script refuses to pass without one
        std::fs::write(&second, b"not a gguf").unwrap();
        assert_eq!(split_family_names(&m.shards), None);
    }

    #[test]
    fn the_conversion_for_v0_7_1_writes_the_drafter_from_the_files_next_token_layer_and_hands_it_to_the_converter() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let mut b71 = build_of(&ad, "v0.7.0");
        b71.build.version = "v0.7.1".into();
        b71.components.insert("python".into(), t.path().join("python.exe"));
        let m = fake_pinned_gguf_with(t.path(), true);
        let job = ad.pack_job(&b71, &m, None).unwrap();
        let names: Vec<&str> = job.steps.iter().map(|s| s.name).collect();
        assert_eq!(names, ["requant", "mtp", "convert", "verify", "split-check", "mtp-clean", "requant-clean"]);
        // the heavy steps run in the helper process (inside the job), only the file cleanups stay in this one
        assert!(job.steps[5].native.is_some() && job.steps[6].native.is_some() && job.steps[2].native.is_none());
        for i in [0, 1] {
            let s = &job.steps[i];
            assert!(s.native.is_none() && s.args == [native_step::ARG] && matches!(s.accept, Accept::NativeStepOk), "{}", s.name);
        }
        assert_eq!(job.steps[1].outputs, [mtp::DIR_NAME, mtp::REPORT_NAME]);
        let step = |n: &str| job.steps.iter().find(|s| s.name == n).unwrap();
        // the converter is the pinned one, given the drafter's directory and vocabulary; the adapter gives it the drafter's sizes
        let args = &step("convert").args;
        let at = |flag: &str| args.iter().position(|a| a == flag).map(|i| args[i + 1].clone());
        assert_eq!(at("--mtp-source").as_deref(), Some("{work}/mtp-src"));
        assert_eq!(at("--draft-vocab").as_deref(), Some("{work}/mtp-src/draft-vocab.i32"));
        for n in ["convert", "verify"] {
            assert!(step(n).env.contains(&("PLINTH_MTP_SHAPE".to_string(), "2048,512,256".to_string())), "{n}");
            assert_eq!(step(n).script.map(|(n, _)| n), Some("sitecustomize.py"));
        }
        assert!(!step("split-check").env.iter().any(|(k, _)| k == "PLINTH_MTP_SHAPE"));
        assert!(!step("verify").args.iter().any(|a| a.starts_with("--mtp")), "the verifier is given no drafter input");
        // the step is part of the identity, by its mapping and the vocabulary
        let src = job.inputs.sources.iter().find(|s| s.role == "converter:plinth-mtp").expect("the drafter step is named in the stamp");
        assert_eq!(src.sha256, plinth_core::hash::sha256_bytes(mtp::identity_text().as_bytes()));
        assert_eq!(ad.pack_inputs(&b71).unwrap().sources.last().unwrap().role, "converter:plinth-mtp");
        // the pack is a different pack from the one without a drafter, and v0.7.0 does not get the step
        let mut other = b71.clone();
        other.build.version = "v0.7.0".into();
        assert!(!ad.pack_inputs(&other).unwrap().sources.iter().any(|s| s.role == "converter:plinth-mtp"));
        assert_ne!(ad.pack_inputs(&b71).unwrap().fingerprint().unwrap(), ad.pack_inputs(&other).unwrap().fingerprint().unwrap());
        // a file whose next-token layer has not the tensors the step reads is converted without a drafter, and says so
        let plain = fake_pinned_gguf(t.path());
        let w = pack_decisions(&b71.build.version, &plain).unwrap().3.join(" ");
        assert!(w.contains("cannot make the MTP drafter") && w.contains("blk.40"), "{w}");
        let jp = ad.pack_job(&b71, &plain, None).unwrap();
        assert!(!jp.steps.iter().any(|s| s.name == "mtp"), "{:?}", jp.steps.iter().map(|s| s.name).collect::<Vec<_>>());
    }

    #[test]
    fn the_layer_count_check_reads_the_header_and_only_v0_7_0_on_cares() {
        let t = tempfile::tempdir().unwrap();
        // the pinned file: 41 layers, the last one the next-token block
        let m41 = fake_qwen4exp_gguf(t.path(), 41, Some(4), Some(1), "qwen4exp");
        assert_eq!((m41.facts.block_count, m41.facts.full_attention_interval, m41.facts.nextn_predict_layers), (Some(41), Some(4), Some(1)));
        // the trunk adapter makes it 40 layers for v0.7.0 and later, so there is nothing to refuse
        assert!(trunk_adapter_for("v0.7.0", &m41.facts) && trunk_adapter_for("v0.7.1", &m41.facts));
        assert!(!trunk_adapter_for("v0.6.2", &m41.facts), "older builds do not look at the layer count and get no adapter");
        assert_eq!(layer_groups_problem("v0.7.0", &m41.facts), None);
        assert_eq!(layer_groups_problem("v0.7.1", &m41.facts), None);
        assert_eq!(layer_groups_problem("v0.6.2", &m41.facts), None);
        // a file that is already whole groups needs nothing
        let m40 = fake_qwen4exp_gguf(t.path(), 40, Some(4), Some(0), "qwen4exp");
        assert!(!trunk_adapter_for("v0.7.0", &m40.facts));
        assert_eq!(layer_groups_problem("v0.7.0", &m40.facts), None);
        let m44 = fake_qwen4exp_gguf(t.path(), 44, Some(4), Some(1), "qwen4exp");
        assert!(!trunk_adapter_for("v0.7.0", &m44.facts) && layer_groups_problem("v0.7.0", &m44.facts).is_none());
        // the adapter cannot fix these: no next-token layer to hide, or the trunk is not whole groups either
        let no_nextn = fake_qwen4exp_gguf(t.path(), 41, Some(4), None, "qwen4exp");
        assert!(!trunk_adapter_for("v0.7.0", &no_nextn.facts));
        assert_eq!(layer_groups_problem("v0.7.0", &no_nextn.facts), Some(LayerGroups { layers: 41, group: 4 }));
        let zero_nextn = fake_qwen4exp_gguf(t.path(), 41, Some(4), Some(0), "qwen4exp");
        assert_eq!(layer_groups_problem("v0.7.0", &zero_nextn.facts), Some(LayerGroups { layers: 41, group: 4 }));
        let m42 = fake_qwen4exp_gguf(t.path(), 42, Some(4), Some(1), "qwen4exp");
        assert!(!trunk_adapter_for("v0.7.0", &m42.facts));
        assert_eq!(layer_groups_problem("v0.7.0", &m42.facts), Some(LayerGroups { layers: 42, group: 4 }));
        assert_eq!(layer_groups_problem("v0.7.1", &m42.facts), Some(LayerGroups { layers: 42, group: 4 }));
        assert_eq!(layer_groups_problem("v0.6.2", &m42.facts), None, "older builds do not look at it");
        // no interval in the header: the adapter is not used (it needs the key), the check uses the architecture's 4
        let no_key = fake_qwen4exp_gguf(t.path(), 41, None, Some(1), "qwen4exp");
        assert!(!trunk_adapter_for("v0.7.0", &no_key.facts));
        assert_eq!(layer_groups_problem("v0.7.0", &no_key.facts), Some(LayerGroups { layers: 41, group: 4 }));
        // another architecture is not this engine's business here
        let other = fake_qwen4exp_gguf(t.path(), 41, Some(4), Some(1), "llama");
        assert!(!trunk_adapter_for("v0.7.0", &other.facts));
        assert_eq!(layer_groups_problem("v0.7.0", &other.facts), None);
        // the pinned files are 41 layers with one next-token layer: the check without a path says the same as the file's header
        assert_eq!(pinned_layer_groups_problem("v0.7.0"), None);
        assert_eq!(pinned_layer_groups_problem("v0.7.1"), None);
        assert_eq!(pinned_layer_groups_problem("v0.6.2"), None);
        assert!(trunk_adapter_for("v0.7.0", &pinned_facts()));
        // the refusal, for the files the adapter cannot fix, is coded and says it in plain words
        let e = layer_groups_refusal("v0.7.0", LayerGroups { layers: 42, group: 4 });
        let c = plinth_core::msg::HasCode::coded(&e);
        assert_eq!(c.code, plinth_core::msg::Code::BasaltLayersNotGroups);
        assert!(c.missing().is_empty() && c.params["layers"] == 42 && c.params["group"] == 4 && c.params["version"] == "0.7.0");
        let s = e.to_string();
        assert!(s.contains("42 layers") && s.contains("multiple of 4") && s.contains("Basalt 0.6.2") && s.contains("official Basalt pack"), "{s}");
    }

    #[test]
    fn the_conversion_for_v0_7_0_runs_both_python_steps_through_the_trunk_adapter_and_v0_6_2_does_not() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let (mut old, mut new) = (build_of(&ad, "v0.6.2"), build_of(&ad, "v0.7.0"));
        let python = t.path().join("python.exe");
        old.components.insert("python".into(), python.clone());
        new.components.insert("python".into(), python);
        let m41 = fake_pinned_gguf(t.path());
        let job = ad.pack_job(&new, &m41, None).unwrap();
        let env = |name: &str| job.steps.iter().find(|s| s.name == name).unwrap().env.clone();
        let script = |name: &str| job.steps.iter().find(|s| s.name == name).unwrap().script.map(|(n, _)| n);
        for step in ["convert", "verify"] {
            let e = env(step);
            assert!(e.contains(&("PLINTH_TRUNK_ADAPTER".to_string(), "1".to_string())) && e.contains(&("PYTHONPATH".to_string(), "{work}/steps".to_string())), "{step}: {e:?}");
            assert_eq!(script(step), Some("sitecustomize.py"), "{step}");
        }
        // the split check reads the raw GGUF, and refuses a pack that is not whole groups
        assert!(!env("split-check").iter().any(|(k, _)| k == "PLINTH_TRUNK_ADAPTER"));
        assert!(env("split-check").contains(&("PLINTH_REQUIRE_WHOLE_GROUPS".to_string(), "1".to_string())));
        assert!(env("split-check").contains(&("PLINTH_COVERED_Q6K_PAIRS".to_string(), "14/8".to_string())));
        // the requantize step runs first, the convert and verify steps are shown its side file, and it is cleaned up last
        let names: Vec<&str> = job.steps.iter().map(|s| s.name).collect();
        assert_eq!(names, ["requant", "convert", "verify", "split-check", "requant-clean"]);
        assert!(job.steps[4].native.is_some() && job.steps[1].native.is_none());
        assert!(job.steps[0].native.is_none() && job.steps[0].args == [native_step::ARG] && matches!(job.steps[0].accept, Accept::NativeStepOk));
        for step in ["convert", "verify"] {
            assert!(env(step).contains(&("PLINTH_REQUANT_MAP".to_string(), "{work}/requant.json".to_string())), "{step}");
        }
        assert!(job.inputs.sources.iter().any(|s| s.role == "converter:plinth-requant"));
        assert_eq!(script("split-check"), Some("verify_split.py"));
        // the convert command line is the pinned converter's own: the adapter changes nothing in it
        let args = &job.steps[1].args;
        assert!(args.iter().any(|a| a.ends_with("convert.py")) && args.contains(&"--gguf".to_string()) && args.contains(&"--compat-bf16".to_string()));
        // the adapter is part of the identity
        assert!(job.inputs.sources.iter().any(|s| s.role == "converter:plinth-trunk-adapter.py"));
        // v0.6.2 makes its pack as before: no adapter, no extra source
        let job62 = ad.pack_job(&old, &m41, None).unwrap();
        assert!(job62.steps.iter().all(|s| !s.env.iter().any(|(k, _)| k == "PLINTH_TRUNK_ADAPTER" || k == "PYTHONPATH" || k == "PLINTH_REQUIRE_WHOLE_GROUPS" || k == "PLINTH_REQUANT_MAP" || k == "PLINTH_COVERED_Q6K_PAIRS")));
        assert_eq!(job62.steps.iter().map(|s| s.name).collect::<Vec<_>>(), ["convert", "verify", "split-check"]);
        assert!(!job62.inputs.sources.iter().any(|s| s.role == "converter:plinth-requant"));
        assert_eq!(job62.steps[0].script, None);
        assert!(!job62.inputs.sources.iter().any(|s| s.role == "converter:plinth-trunk-adapter.py"));
        // a file with the pinned layers but other expert types gets its own identity, not the pinned one
        let mut m41_other = fake_qwen4exp_gguf(t.path(), 41, Some(4), Some(1), "qwen4exp");
        m41_other.shards.push(m41_other.shards[0].clone());
        let other_job = ad.pack_job(&new, &m41_other, None).expect("a file outside the verified set is converted as it is");
        assert_ne!(other_job.inputs.fingerprint().unwrap(), job.inputs.fingerprint().unwrap());
        // a file with another layer count likewise
        let mut m40 = fake_qwen4exp_gguf(t.path(), 40, Some(4), Some(0), "qwen4exp");
        m40.shards.push(m40.shards[0].clone());
        let job40 = ad.pack_job(&new, &m40, None).expect("the layer count is a warning, not a refusal");
        assert_ne!(job40.inputs.fingerprint().unwrap(), job.inputs.fingerprint().unwrap());
    }

    #[test]
    fn a_file_outside_the_verified_set_is_converted_with_a_warning_not_refused_for_its_layer_count() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let (old, new) = (build_of(&ad, "v0.6.2"), build_of(&ad, "v0.7.0"));
        let m42 = fake_qwen4exp_gguf(t.path(), 42, Some(4), Some(1), "qwen4exp");
        // the layer count is a warning before the conversion, and the engine decides at start
        let w = pack_decisions(&new.build.version, &m42).unwrap().3.join(" ");
        assert!(w.contains("42 layers") && w.contains("the engine decides at start"), "{w}");
        // the job is still offered (this fake library has no Python, so it may stop at that instead)
        for b in [&old, &new] {
            if let Err(e) = ad.pack_job(b, &m42, None) {
                assert_ne!(plinth_core::msg::HasCode::coded(&e).code, plinth_core::msg::Code::BasaltLayersNotGroups, "{e}");
            }
        }
    }
    #[test]
    fn a_pack_whose_stamp_has_other_converter_files_or_settings_is_not_used_by_its_own_build_either() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let old = build_of(&ad, "v0.6.2");
        assert!(ad.pack_status(&old).unwrap().1.usable());
        // a converter file changed since the pack was made
        let conv = old.components["converter_dir"].join("convert.py");
        std::fs::write(&conv, "# changed").unwrap();
        let st = ad.pack_status(&old).unwrap().1;
        // another converter file is another identity: the old pack is not found under it
        assert!(!st.usable() && matches!(st, Status::Missing), "{st:?}");
        std::fs::write(&conv, "# convert.py").unwrap();
        assert!(ad.pack_status(&old).unwrap().1.usable());
        // the same stamp is not the pack of a build with another commit of the same version
        let mut other = old.clone();
        other.commit = Some("0000000".into());
        other.build.version = "v0.6.2-x".into();
        assert!(!ad.pack_status(&other).unwrap().1.usable());
        // with no usable pack at all the plan is for the newest build (it can take the file with the adapter)
        std::fs::write(&conv, "# changed").unwrap();
        let Some(model) = pinned_model(&ad.library, t.path()) else { return };
        let (b, why) = ad.pick_build_for(&LaunchOptions::default(), &model).unwrap();
        assert_eq!(b.build.version, "v0.7.0");
        assert!(why.is_none());
    }

    #[test]
    fn adopting_a_record_of_v0_6_2_stamps_it_for_v0_6_2_even_when_v0_7_0_is_the_newest_build() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let ready = t.path().join("ready.json");
        std::fs::write(&ready, json!({ "identity": { "route": "basalt", "engine": { "version": "v0.6.2", "source": "x 5772b8e84038064f86d54643faea5e9a91197cc3" } } }).to_string()).unwrap();
        // the record is read against v0.6.2's identity; the refusal is about the missing pack inputs, not about the version
        let e = ad.adopt_pack(&ready, false, &crate::adapter::NoProgress).unwrap_err().to_string();
        assert!(!e.contains("engine/control version"), "{e}");
    }

    #[test]
    fn a_pack_stamped_under_either_shard_1_digest_is_found_without_a_model() {
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let b = build_of(&ad, "v0.6.2");
        let (canonical, _) = ad.pack_status(&b).unwrap();
        assert!(ad.pack_status(&b).unwrap().1.usable(), "the pack of the current digest is found");
        std::fs::remove_dir_all(&canonical).unwrap();
        // a pack made from shard 1 before the 2026-12-07 MTP re-upload has its own identity; it is this build's pack too
        let old_inputs = ad.pack_inputs_from(&b, &CodeDigests::current(), qwen4::gguf_source_variants()[1].clone(), None, None).unwrap();
        let dir = derived::derived_dir(&lib, EngineId::Basalt, KIND, &old_inputs).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join(PACK_NAME);
        std::fs::write(&pack, b"pack").unwrap();
        plinth_core::fingerprint::write_stamp(&dir, &old_inputs, &[pack]).unwrap();
        let (found, st) = ad.pack_status(&b).unwrap();
        assert!(st.usable() && found == dir, "{}", found.display());
    }

    #[test]
    fn an_adopted_record_may_name_either_shard_1_digest() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let b = build_of(&ad, "v0.6.2");
        let expected = ad.pack_inputs(&b).unwrap();
        let conv: serde_json::Map<String, Value> = expected
            .sources
            .iter()
            .filter(|s| s.role.starts_with("converter:"))
            .map(|s| (s.role.trim_start_matches("converter:").to_string(), json!(s.sha256)))
            .collect();
        let new_sha = qwen4::accepted_hashes(0)[0];
        let old_sha = qwen4::accepted_hashes(0)[1];
        let stranger = "00".repeat(32);
        for (tag, sha) in [("old", old_sha), ("new", new_sha), ("stranger", stranger.as_str())] {
            let mut sources: Vec<Value> = expected
                .sources
                .iter()
                .filter(|s| s.role.starts_with("weights:"))
                .map(|s| json!({ "role": s.role, "sha256": s.sha256, "path": "x" }))
                .collect();
            sources[0]["sha256"] = json!(sha);
            let ready = t.path().join(format!("ready-{tag}.json"));
            std::fs::write(
                &ready,
                json!({ "identity": { "route": "basalt", "engine": { "version": "v0.6.2", "source": "x 5772b8e84038064f86d54643faea5e9a91197cc3" }, "flags": expected.prep_flags.clone(), "sources": sources, "converter": conv } })
                    .to_string(),
            )
            .unwrap();
            let e = ad.adopt_pack(&ready, false, &crate::adapter::NoProgress).unwrap_err().to_string();
            if tag == "stranger" {
                assert!(e.contains("different identity"), "{tag}: {e}");
            } else {
                assert!(!e.contains("different identity"), "{tag}: {e}");
            }
        }
    }

    #[test]
    fn a_build_without_the_pinned_receipt_is_not_recognised() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("src/bin")).unwrap();
        std::fs::write(t.path().join("src/bin/basalt.exe"), b"x").unwrap();
        std::fs::write(t.path().join("BUILD-RECEIPT.json"), br#"{"version":"v0.7.0","commit":"abc"}"#).unwrap();
        assert!(detect_build(t.path()).is_none());
    }

    /// A fixture official-release folder (`bin/basalt.exe` + serve/tools/data). The exe bytes are written by the
    /// caller so the positive route can use the test-only [`FIXTURE_PIN`] instead of a 200 MB stand-in.
    fn release_layout(dir: &Path, exe_bytes: &[u8]) {
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("serve")).unwrap();
        std::fs::create_dir_all(dir.join("tools")).unwrap();
        std::fs::create_dir_all(dir.join("data/profiles")).unwrap();
        std::fs::write(dir.join("bin/basalt.exe"), exe_bytes).unwrap();
        std::fs::write(dir.join("serve/__init__.py"), b"x").unwrap();
        std::fs::write(dir.join("tools/model_file.py"), b"VERSION = 2\n").unwrap();
        std::fs::write(dir.join("data/profiles/qwen4exp-40x256.prof"), b"x").unwrap();
    }

    #[test]
    fn release_exe_pins_match_the_published_assets() {
        // v0.7.1 is the release Plinth pins (same zip the issue names: 113,947,537 bytes); v0.7.2 is the release
        // asset digest of basalt-v0.7.2-windows-x64.zip (80,145,993 bytes; exe 202,115,072 bytes).
        assert_eq!(crate::assets::BASALT_RELEASE.size, 113_947_537);
        assert_eq!(crate::assets::BASALT_RELEASE.sha256, "bc39b60e2929ca274f693b7c7a76e988698a052a37c36f90765d9bac1aebe65c");
        let v71 = RELEASE_EXE_PINS.iter().find(|(v, _, _)| *v == "v0.7.1").unwrap();
        assert_eq!((v71.1, v71.2), (272_913_920, "225294f893ab8b0832cd577948dd83bdd53524c8cb2ddf338ae844a332cc6450"));
        let v72 = RELEASE_EXE_PINS.iter().find(|(v, _, _)| *v == "v0.7.2").unwrap();
        assert_eq!((v72.1, v72.2), (202_115_072, "71fb1cacb1106b264a4e7ad4c278a5b95b65fc199853b71de4109a8769ec307a"));
    }

    #[test]
    fn an_official_release_folder_with_a_wrong_exe_is_not_recognised() {
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&rel, b"not the release exe");
        assert!(detect_release_at(&rel, &rel.join("bin/basalt.exe")).is_none());
        // ... and the scan lists nothing (the pinned receipt route does not claim it either)
        assert!(detect_build(&rel).is_none());
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(t.path(), "a folder you added");
        assert!(ad.discover_existing_readonly().is_empty());
    }

    #[test]
    fn a_release_folder_missing_the_profile_is_not_recognised() {
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&rel, FIXTURE_EXE);
        std::fs::remove_file(rel.join("data/profiles/qwen4exp-40x256.prof")).unwrap();
        assert!(detect_release_with(&rel, &rel.join("bin/basalt.exe"), &[FIXTURE_PIN]).is_none());
    }

    #[test]
    fn an_official_release_layout_is_recognised_by_its_pinned_exe() {
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&rel, FIXTURE_EXE);
        let f = detect_release_with(&rel, &rel.join("bin/basalt.exe"), &[FIXTURE_PIN]).expect("the layout + pinned exe");
        assert_eq!(f.version, "v0.7.2");
        assert!(f.recognition.contains("official Basalt v0.7.2"));
        // a tampered exe (same size, different bytes) is refused
        std::fs::write(rel.join("bin/basalt.exe"), b"fixture-exe-XXXXXX").unwrap();
        assert_eq!(std::fs::metadata(rel.join("bin/basalt.exe")).unwrap().len(), FIXTURE_PIN.1);
        assert!(detect_release_with(&rel, &rel.join("bin/basalt.exe"), &[FIXTURE_PIN]).is_none());
    }
    /// The upstream a trusted install of `version` records: Basalt's own repository, the release zip with its size and SHA-256
    /// (the *archive* digest, which is never the executable's), and where those checksums came from.
    fn trusted_upstream(version: &str, trust: crate::update::ChecksumTrust) -> crate::build_manifest::Upstream {
        crate::build_manifest::Upstream::new(
            crate::update::BASALT_REPO,
            version,
            vec![crate::build_manifest::UpstreamAsset { name: format!("basalt-{version}-windows-x64.zip"), size: 80_145_993, sha256: "ab".repeat(32) }],
            trust,
        )
    }

    /// A library build Plinth itself installed from a checksum it trusts, exactly as `install_engine_files` and the updater leave
    /// it: the release layout, the install record (`engine.json`, saying a manifest was written next to it) and the install
    /// manifest that lists every file of the folder with its size and SHA-256.
    fn trusted_install(lib: &Library, version: &str, exe_bytes: &[u8], upstream: crate::build_manifest::Upstream) -> PathBuf {
        let dir = lib.build_dir(EngineId::Basalt, &BuildRef { engine: EngineId::Basalt, version: version.into(), backend: Backend::Cuda13 }.dir_name());
        release_layout(&dir, exe_bytes);
        let meta = BuildMeta {
            build: BuildRef { engine: EngineId::Basalt, version: version.into(), backend: Backend::Cuda13 },
            commit: None,
            server_exe_rel: PathBuf::from("bin/basalt.exe"),
            linked_components: vec![],
            external_components: vec![],
            library_components: vec![],
            imported_from: PathBuf::new(),
        };
        engine_build::write_engine_json(&dir, &meta, InstallMode::Downloaded, true).unwrap();
        crate::build_manifest::write(&dir, EngineId::Basalt, version, upstream).unwrap();
        dir
    }

    fn sha_of(bytes: &[u8]) -> String {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("f");
        std::fs::write(&p, bytes).unwrap();
        sha256_file(&p).unwrap().0
    }

    /// The breakpoint of the version table: a later official release (here v0.7.3) that Plinth itself installed from a checksum it
    /// trusts is not recognised in a folder, and cannot be imported, until a row is added to `RELEASE_EXE_PINS` by hand.
    #[test]
    fn a_later_release_plinth_installed_itself_is_recognised_without_a_pin_row() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let exe = b"the v0.7.3 executable".to_vec();
        trusted_install(&lib, "v0.7.3", &exe, trusted_upstream("v0.7.3", crate::update::ChecksumTrust::SignedManifest));
        // the same release unpacked somewhere else, the way a person keeps it
        let rel = t.path().join("basalt-v0.7.3-windows-x64");
        release_layout(&rel, &exe);
        let ad = BasaltAdapter::new(lib.clone());
        // no row of the table names this executable ...
        assert!(RELEASE_EXE_PINS.iter().all(|(_, _, sha)| *sha != sha_of(&exe)));
        // ... so the pinned route alone does not see it (this is the breakpoint: the table is the only route today)
        assert!(detect_release_with(&rel, &rel.join("bin/basalt.exe"), RELEASE_EXE_PINS).is_none());
        // the read-only scan lists it by what is on disk alone, and the version is the one the record names
        let scanned = ad.scan_release(&rel, &rel.join("bin/basalt.exe"), false, RELEASE_EXE_PINS).expect("a release Plinth installed itself is recognised");
        assert_eq!(scanned.version, "v0.7.3");
        assert!(scanned.recognition.contains("v0.7.3") && scanned.recognition.contains("signed engine list"), "{}", scanned.recognition);
        // ... and it imports, as the release it is
        let found = FoundBuild {
            engine: EngineId::Basalt,
            version: scanned.version.clone(),
            backend: Backend::Cuda13,
            root: scanned.root.clone(),
            server_exe: scanned.exe.clone(),
            commit: None,
            origin: "a folder you added".into(),
            size_bytes: 0,
            components: scanned.components.clone(),
            recognition: Some(scanned.recognition.clone()),
            missing: scanned.missing.clone(),
        };
        let b = ad.import_with_pins(&found, RELEASE_EXE_PINS, &crate::adapter::NoProgress).expect("the folder imports");
        assert_eq!(b.build.version, "v0.7.3");
        assert!(b.server_exe.ends_with("bin/basalt.exe") && b.server_exe.is_file());
        // a version that comes from a record is a release version, so the shape questions have an answer and the one thing
        // Plinth does not know (the drafter step of a build that is not `mtp::BUILD`) stays said, not assumed
        assert!(version_shape_known(&b.build.version) && !has_parallel_key(&b.build.version));
        assert!(!mtp::for_build(&b.build.version), "the drafter step is still proven for one build only; #281's warning covers this one");
    }

    /// The evidence is the executable's own digest inside a verified archive, never the archive's digest: a record whose release
    /// asset carries the SHA-256 of the executable that is in the folder is still not a record of that executable.
    #[test]
    fn an_archive_digest_is_never_taken_for_the_executables() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let exe = b"the v0.7.3 executable".to_vec();
        let other = b"another executable entirely".to_vec();
        let dir = trusted_install(&lib, "v0.7.3", &exe, trusted_upstream("v0.7.3", crate::update::ChecksumTrust::SignedManifest));
        let m = match crate::build_manifest::read(&dir) {
            crate::build_manifest::ManifestState::Present(m) => m,
            other_state => panic!("{other_state:?}"),
        };
        let exe_entry = m.files.iter().find(|f| f.path == "bin/basalt.exe").expect("the manifest lists the executable");
        assert_eq!(exe_entry.sha256, sha_of(&exe), "what the install recorded is the executable's own digest");
        // a record whose *release asset* digest is the digest of another executable: the archive's checksum says nothing about
        // the executable inside it, so a folder holding that executable is not recognised by it
        let mut forged = m.clone();
        forged.upstream.assets[0].sha256 = sha_of(&other);
        std::fs::write(dir.join(crate::build_manifest::MANIFEST_FILE), serde_json::to_vec(&forged).unwrap()).unwrap();
        let ad = BasaltAdapter::new(lib);
        let rel = t.path().join("basalt-v0.7.3-windows-x64");
        release_layout(&rel, &other);
        assert!(ad.detect_release_by_record(&rel, &rel.join("bin/basalt.exe")).is_none(), "an archive digest is not the executable's");
        // ... and the folder that really holds the recorded executable is still recognised
        release_layout(&rel, &exe);
        assert!(ad.detect_release_by_record(&rel, &rel.join("bin/basalt.exe")).is_some());
    }

    /// Nothing that is not a trusted install of Basalt's own repository vouches for a folder: no manifest, a manifest written for
    /// a folder imported by hand, a checksum a mirror alone gave, another repository, a record from before manifests existed, and
    /// an installed build that no longer matches its own manifest.
    #[test]
    fn only_a_trusted_install_record_vouches_for_a_folder() {
        let exe = b"the v0.7.3 executable".to_vec();
        let other = b"another executable entirely".to_vec();
        let case = |name: &str, prepare: &dyn Fn(&Library, &Path)| {
            let t = tempfile::tempdir().unwrap();
            let lib = Library::new(t.path().join("lib"));
            let dir = trusted_install(&lib, "v0.7.3", &exe, trusted_upstream("v0.7.3", crate::update::ChecksumTrust::SignedManifest));
            prepare(&lib, &dir);
            let rel = t.path().join("basalt-v0.7.3-windows-x64");
            release_layout(&rel, &exe);
            let ad = BasaltAdapter::new(lib);
            assert!(ad.detect_release_by_record(&rel, &rel.join("bin/basalt.exe")).is_none(), "{name}: recognised without the evidence");
        };
        case("no manifest at all", &|_, dir| {
            std::fs::remove_file(dir.join(crate::build_manifest::MANIFEST_FILE)).unwrap();
        });
        case("a manifest that cannot be read", &|_, dir| {
            std::fs::write(dir.join(crate::build_manifest::MANIFEST_FILE), b"not json").unwrap();
        });
        case("a record that says the folder was imported by hand", &|_, dir| {
            let mut j: Value = serde_json::from_slice(&std::fs::read(dir.join("engine.json")).unwrap()).unwrap();
            j["manifest"] = json!(false);
            std::fs::write(dir.join("engine.json"), j.to_string()).unwrap();
        });
        case("a record from before manifests existed", &|_, dir| {
            let mut j: Value = serde_json::from_slice(&std::fs::read(dir.join("engine.json")).unwrap()).unwrap();
            j.as_object_mut().unwrap().remove("manifest");
            std::fs::write(dir.join("engine.json"), j.to_string()).unwrap();
        });
        case("a checksum only a mirror gave", &|_, dir| {
            let mut m = match crate::build_manifest::read(dir) {
                crate::build_manifest::ManifestState::Present(m) => m,
                other => panic!("{other:?}"),
            };
            m.upstream.trust = crate::update::ChecksumTrust::MirrorOnly;
            std::fs::write(dir.join(crate::build_manifest::MANIFEST_FILE), serde_json::to_vec(&m).unwrap()).unwrap();
        });
        case("another repository", &|_, dir| {
            let mut m = match crate::build_manifest::read(dir) {
                crate::build_manifest::ManifestState::Present(m) => m,
                other => panic!("{other:?}"),
            };
            m.upstream.repo = "someone/else".into();
            std::fs::write(dir.join(crate::build_manifest::MANIFEST_FILE), serde_json::to_vec(&m).unwrap()).unwrap();
        });
        case("an installed build that no longer matches its manifest", &|_, dir| {
            std::fs::write(dir.join("tools/model_file.py"), b"changed after the install").unwrap();
        });
        case("a version that is not a release version", &|_, dir| {
            let mut m = match crate::build_manifest::read(dir) {
                crate::build_manifest::ManifestState::Present(m) => m,
                other => panic!("{other:?}"),
            };
            m.version = "b12971".into();
            std::fs::write(dir.join(crate::build_manifest::MANIFEST_FILE), serde_json::to_vec(&m).unwrap()).unwrap();
        });
        case("a version the update chain would not accept", &|_, dir| {
            let mut m = match crate::build_manifest::read(dir) {
                crate::build_manifest::ManifestState::Present(m) => m,
                other => panic!("{other:?}"),
            };
            m.version = "v0.7".into();
            std::fs::write(dir.join(crate::build_manifest::MANIFEST_FILE), serde_json::to_vec(&m).unwrap()).unwrap();
        });
        // and a folder whose executable is not the recorded one (a tampered one of the same size included) is refused
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        trusted_install(&lib, "v0.7.3", &exe, trusted_upstream("v0.7.3", crate::update::ChecksumTrust::GithubOfficial));
        let rel = t.path().join("basalt-v0.7.3-windows-x64");
        release_layout(&rel, &other);
        let ad = BasaltAdapter::new(lib);
        assert!(ad.detect_release_by_record(&rel, &rel.join("bin/basalt.exe")).is_none(), "another executable");
        std::fs::write(rel.join("bin/basalt.exe"), b"the v0.7.3 executablE").unwrap();
        assert_eq!(std::fs::metadata(rel.join("bin/basalt.exe")).unwrap().len(), exe.len() as u64, "the same size");
        assert!(ad.detect_release_by_record(&rel, &rel.join("bin/basalt.exe")).is_none(), "the same size, other bytes");
        // a folder that lost the serve tree is not a build either
        release_layout(&rel, &exe);
        std::fs::remove_file(rel.join("data/profiles/qwen4exp-40x256.prof")).unwrap();
        assert!(ad.detect_release_by_record(&rel, &rel.join("bin/basalt.exe")).is_none(), "no profile");
        // an executable outside `bin/` is not the release layout the import links
        release_layout(&rel, &exe);
        std::fs::create_dir_all(rel.join("elsewhere")).unwrap();
        std::fs::write(rel.join("elsewhere/basalt.exe"), &exe).unwrap();
        assert!(ad.detect_release_by_record(&rel, &rel.join("elsewhere/basalt.exe")).is_none(), "not in bin/");
        // and another file beside it, holding the recorded executable's bytes, is not the engine's executable
        std::fs::write(rel.join("bin/basalt-probe.exe"), &exe).unwrap();
        assert!(ad.detect_release_by_record(&rel, &rel.join("bin/basalt-probe.exe")).is_none(), "not the engine's own executable");
        // ... while the folder's own executable is still recognised
        assert!(ad.detect_release_by_record(&rel, &rel.join("bin/basalt.exe")).is_some(), "the executable itself");
    }

    /// The version is the record's, never the folder's name: an older release Plinth installed is recognised as that release
    /// whatever the folder is called, and the table's own rows keep answering first.
    #[test]
    fn the_version_comes_from_the_record_and_the_pins_keep_answering_first() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old = b"the v0.7.0 executable".to_vec();
        trusted_install(&lib, "v0.7.0", &old, trusted_upstream("v0.7.0", crate::update::ChecksumTrust::Pinned));
        // a folder called v0.7.3 that holds the v0.7.0 executable
        let rel = t.path().join("basalt-v0.7.3-windows-x64");
        release_layout(&rel, &old);
        let ad = BasaltAdapter::new(lib.clone());
        let scanned = ad.scan_release(&rel, &rel.join("bin/basalt.exe"), false, RELEASE_EXE_PINS).unwrap();
        assert_eq!(scanned.version, "v0.7.0");
        // and the pinned route is unchanged where it has an answer: a fixture release whose exe is a pinned one
        let pinned = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&pinned, FIXTURE_EXE);
        let scanned = ad.scan_release(&pinned, &pinned.join("bin/basalt.exe"), false, &[FIXTURE_PIN]).unwrap();
        assert_eq!(scanned.version, "v0.7.2");
        assert!(scanned.recognition.contains("pinned release exe"), "{}", scanned.recognition);
    }

    /// The read-only scan runs nothing, and a folder Plinth cannot verify is refused by both scans. The version probe is the
    /// last step of the scan, after the identity is established, so nothing of an unrecognised folder is ever started.
    #[test]
    fn a_folder_plinth_cannot_verify_is_listed_by_nothing_and_started_by_nothing() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let rel = t.path().join("basalt-v0.7.3-windows-x64");
        release_layout(&rel, b"an executable nothing vouches for");
        let ad = BasaltAdapter::new(lib).with_scan_dir(t.path(), "a folder you added");
        assert!(ad.discover_existing_readonly().is_empty());
        assert!(ad.discover_existing().is_empty(), "not recognised, so not started: the probe is reached only after the identity");
        // ... and with the evidence in the library, the read-only scan lists it
        let lib = Library::new(t.path().join("lib2"));
        let exe = b"an executable nothing vouches for".to_vec();
        trusted_install(&lib, "v0.7.3", &exe, trusted_upstream("v0.7.3", crate::update::ChecksumTrust::SignedManifest));
        let ad = BasaltAdapter::new(lib).with_scan_dir(t.path(), "a folder you added");
        let found = ad.discover_existing_readonly();
        // the folder itself, and the library's own install of that release (which the scan reaches as well, and which the pinned
        // route alone did not list either)
        assert!(found.iter().any(|f| f.root == rel && f.version == "v0.7.3"), "{:?}", found);
        assert_eq!(found.len(), 2, "{:?}", found);
    }

    /// A folder no route recognises is listed as "found, not yet usable" with the reason (issue #124), and the listing is
    /// read-only: nothing in it is started, nothing is downloaded and nothing is imported. The sentence names the explicit
    /// way to give the folder its evidence.
    #[test]
    fn a_folder_no_route_recognises_is_listed_with_its_reason_and_nothing_in_it_is_started() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let rel = t.path().join("basalt-v0.7.3-windows-x64");
        release_layout(&rel, b"an executable nothing vouches for");
        let ad = BasaltAdapter::new(lib).with_scan_dir(t.path(), "a folder you added");
        assert!(ad.discover_existing_readonly().is_empty());
        assert!(ad.discover_existing().is_empty());
        let rejected = ad.discover_rejected();
        assert_eq!(rejected.len(), 1, "{rejected:?}");
        assert_eq!(rejected[0].root, rel);
        assert_eq!(rejected[0].engine, EngineId::Basalt);
        assert!(rejected[0].reason.contains("cannot tell which official Basalt release"), "{}", rejected[0].reason);
        assert!(rejected[0].reason.contains("--verify-official"), "{}", rejected[0].reason);
        // the one pass the engines page asks for is the same list, read-only
        let (found, rej) = ad.discover_with_rejected();
        assert!(found.is_empty());
        assert_eq!(rej.len(), 1);
        // a folder that is not a whole release says which part is missing, and one whose executable is not in bin/ says so
        std::fs::remove_file(rel.join("data/profiles/qwen4exp-40x256.prof")).unwrap();
        let why = ad.discover_rejected()[0].reason.clone();
        assert!(why.contains("data/profiles/qwen4exp-40x256.prof") && why.contains("not a whole official Basalt release"), "{why}");
        let elsewhere = t.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("basalt.exe"), b"an executable nothing vouches for").unwrap();
        let why = ad.discover_rejected().into_iter().find(|r| r.root == elsewhere.parent().unwrap()).map(|r| r.reason).unwrap_or_default();
        assert!(why.contains("not in a bin folder"), "{why}");
        // a recognised folder is never in the rejected list
        let lib = Library::new(t.path().join("lib2"));
        let exe = b"the v0.7.3 executable".to_vec();
        trusted_install(&lib, "v0.7.3", &exe, trusted_upstream("v0.7.3", crate::update::ChecksumTrust::SignedManifest));
        let known = t.path().join("basalt-v0.7.3-windows-x64");
        release_layout(&known, &exe);
        let ad = BasaltAdapter::new(lib).with_scan_dir(t.path(), "a folder you added");
        let (found, rej) = ad.discover_with_rejected();
        assert!(found.iter().any(|f| f.root == known), "{found:?}");
        assert!(rej.iter().all(|r| r.root != known), "{rej:?}");
    }

    /// Two versions in one library, an import and a rollback: the build recognised by a record is an ordinary build of the
    /// library, the older install stays what it was, and the pointer can go back to it.
    #[test]
    fn a_record_recognised_import_sits_beside_the_older_build_and_can_be_rolled_back() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let old_exe = b"the v0.7.1 executable".to_vec();
        let old = trusted_install(&lib, "v0.7.1", &old_exe, trusted_upstream("v0.7.1", crate::update::ChecksumTrust::Pinned));
        let new_exe = b"the v0.7.3 executable".to_vec();
        let rel = t.path().join("basalt-v0.7.3-windows-x64");
        release_layout(&rel, &new_exe);
        let ad = BasaltAdapter::new(lib.clone());
        // no record of v0.7.3 anywhere yet: the folder is not recognised and not imported
        assert!(ad.scan_release(&rel, &rel.join("bin/basalt.exe"), false, RELEASE_EXE_PINS).is_none());
        let found = FoundBuild {
            engine: EngineId::Basalt,
            version: "v0.7.3".into(),
            backend: Backend::Cuda13,
            root: rel.clone(),
            server_exe: rel.join("bin/basalt.exe"),
            commit: None,
            origin: "a folder you added".into(),
            size_bytes: 0,
            components: BTreeMap::new(),
            recognition: None,
            missing: vec![],
        };
        let e = ad.import_with_pins(&found, RELEASE_EXE_PINS, &crate::adapter::NoProgress).unwrap_err().to_string();
        assert!(e.contains("neither the pinned Basalt"), "{e}");
        // the update installs v0.7.3 from a checksum it trusts, which is what makes the folder recognisable
        let new = trusted_install(&lib, "v0.7.3", &new_exe, trusted_upstream("v0.7.3", crate::update::ChecksumTrust::GithubOfficial));
        let scanned = ad.scan_release(&rel, &rel.join("bin/basalt.exe"), false, RELEASE_EXE_PINS).expect("recognised by the record of the install");
        assert_eq!(scanned.version, "v0.7.3");
        crate::active::write(&lib, EngineId::Basalt, &new.file_name().unwrap().to_string_lossy(), Some(&old.file_name().unwrap().to_string_lossy()), "test").unwrap();
        let list = engine_build::installed_builds(&lib, EngineId::Basalt);
        assert_eq!(list.iter().map(|b| b.build.version.as_str()).collect::<Vec<_>>(), ["v0.7.3", "v0.7.1"], "the active build first");
        // the folder imports now, beside the two installs
        let b = ad.import_with_pins(&found, RELEASE_EXE_PINS, &crate::adapter::NoProgress).expect("the folder imports once Plinth has a record of that release");
        assert_eq!(b.build.version, "v0.7.3");
        assert_eq!(engine_build::installed_builds(&lib, EngineId::Basalt).len(), 2, "an import of a release already in the library is the build that is there");
        // ... and going back to the older one is the same pointer write it always was
        crate::active::write(&lib, EngineId::Basalt, &old.file_name().unwrap().to_string_lossy(), Some(&new.file_name().unwrap().to_string_lossy()), "rollback").unwrap();
        let list = engine_build::installed_builds(&lib, EngineId::Basalt);
        assert_eq!(list[0].build.version, "v0.7.1");
        // the older install is untouched by any of it
        assert!(crate::build_manifest::verify(&old).is_ok());
    }

    /// The `FoundBuild` a scan of a fixture release folder gives: the release route's identity, and the parts the fixture does
    /// not carry named as missing (which is exactly what the real scan of an extracted release zip reports).
    fn found_release(dir: &Path) -> FoundBuild {
        FoundBuild {
            engine: EngineId::Basalt,
            version: FIXTURE_PIN.0.to_string(),
            backend: Backend::Cuda13,
            root: dir.to_path_buf(),
            server_exe: dir.join("bin/basalt.exe"),
            commit: None,
            origin: "a folder you added".into(),
            size_bytes: 0,
            components: BTreeMap::new(),
            recognition: None,
            missing: vec![
                "Python interpreter (--python)".into(),
                "converter folder (--converter; an official release zip carries none)".into(),
                "CUDA 13 runtime libraries (cudart64_13.dll, cublas64_13.dll, cublasLt64_13.dll, nvblas64_13.dll beside basalt.exe)".into(),
            ],
        }
    }

    /// The harsher-sounding claims are wrong in the other direction too: a compatible pack needs no GGUF conversion or
    /// converter, but serving Python is a separate check against this build's environment and is not guaranteed here.
    fn accurate_pack_distinction(text: &str) -> bool {
        text.contains("existing compatible .basalt pack needs no GGUF conversion or converter")
            && text.contains("serving Python is separate")
            && text.contains("uv.lock")
            && text.contains("does not guarantee")
            && !text.contains("needs no Python")
            && !text.contains("needs no conversion, Python or converter")
            && !text.contains("runs as it is and needs no")
    }

    /// Issue #124: an official release zip carries no Python, no converter and no CUDA runtime, and Basalt serves without them.
    /// Their absence is a warning at the plan and the engine's own answer at start, never a refusal of the folder.
    #[test]
    fn an_official_release_without_python_converter_or_runtime_is_imported() {
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&rel, FIXTURE_EXE);
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        let found = found_release(&rel);
        assert!(!found.components.contains_key("python") && !found.components.contains_key("converter_dir") && !found.components.contains_key("runtime_dir"));
        let b = ad.import_with_pins(&found, &[FIXTURE_PIN], &crate::adapter::NoProgress).expect("the release layout imports without those parts");
        assert_eq!(b.build.version, "v0.7.2");
        assert!(b.server_exe.ends_with("bin/basalt.exe") && b.server_exe.is_file());
        // what the folder did not have is not recorded, and nothing is invented for it
        for k in ["python", "converter_dir", "runtime_dir"] {
            assert!(!b.components.contains_key(k), "{k}: {:?}", b.components);
        }
        // the CUDA hint stays; the converter/Python warning distinguishes GGUF conversion from running a compatible
        // pack (whose serving Python is checked separately) and does not send an imported v0.7.2 build to v0.7.1
        let w = missing_part_warnings(&b).join("\n");
        assert!(w.contains("cudart64_13.dll") && w.contains("--only basalt-cuda"), "{w}");
        assert!(!w.contains("basalt-converter-071"), "an imported v0.7.2 build is not told to install the v0.7.1 converter: {w}");
        assert!(accurate_pack_distinction(&w), "the warning separates conversion from the serving Python check: {w}");
        assert!(w.contains("converter folder from its own release") && w.contains("only for Basalt v0.7.1"), "{w}");
        assert!(w.contains("Python") && w.contains("--only strata-control"), "{w}");
        // the imported build keeps the release zip's layout: the serve tree is beside `bin/`, at the path the engine reads it
        // from (and where the release's own identity check looked), not linked into `bin/`
        for rel in ["serve/__init__.py", "tools/model_file.py", "data/profiles/qwen4exp-40x256.prof"] {
            assert!(b.root.join(rel).is_file(), "{rel} is not at that path in {}: the serve tree was linked somewhere else", b.root.display());
        }
        assert!(!b.root.join("bin").join("serve").exists(), "the serve tree belongs beside bin/, not inside it");
        assert!(!b.root.join("bin").join("tools").exists() && !b.root.join("bin").join("data").exists(), "tools and data belong beside bin/ too");
    }

    /// The pinned v0.7.1 converter hint is only valid for a v0.7.1 build; other imported builds (v0.10.0, v0.7.2)
    /// get accurate guidance: a compatible existing .basalt pack needs no GGUF conversion or converter (serving Python
    /// stays separate), while converting a GGUF needs a converter from the build's own release, and the pinned v0.7.1
    /// converter is not offered for them.
    #[test]
    fn converter_guidance_is_kept_for_v0_7_1_and_not_recommended_for_other_imported_builds() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let ad = BasaltAdapter::new(lib.clone());
        let exe = t.path().join("basalt.exe");
        std::fs::write(&exe, b"basalt").unwrap();
        let py = t.path().join("python.exe");
        std::fs::write(&py, b"py").unwrap();
        let conv = t.path().join("converter");
        std::fs::create_dir_all(&conv).unwrap();
        let make = |version: &str, components: BTreeMap<String, PathBuf>| InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: version.into(), backend: Backend::Cuda13 },
            root: t.path().to_path_buf(),
            bin_dir: t.path().to_path_buf(),
            server_exe: exe.clone(),
            mode: InstallMode::Hardlinked,
            commit: None,
            components,
        };
        // Missing both Python and converter: v0.7.1 keeps the pinned-component instructions.
        let w71 = missing_part_warnings(&make("v0.7.1", BTreeMap::new())).join("\n");
        assert!(accurate_pack_distinction(&w71), "the warning separates conversion from the serving Python check: {w71}");
        assert!(w71.contains("plinth engine install --engine basalt --only strata-control") && w71.contains("--only basalt-converter-071"), "{w71}");
        // v0.10.0 (and any other imported build): no pinned-converter recommendation; own-release converter is required.
        for version in ["v0.10.0", "v0.7.2"] {
            let w = missing_part_warnings(&make(version, BTreeMap::new())).join("\n");
            assert!(w.contains(version) && accurate_pack_distinction(&w), "{version}: {w}");
            assert!(!w.contains("basalt-converter-071"), "{version}: {w}");
            assert!(w.contains("converter folder from its own release") && w.contains("only for Basalt v0.7.1"), "{version}: {w}");
            assert!(w.contains("--only strata-control"), "{version}: {w}");
            // Missing only the converter: still no pinned hint, and the compatible-pack distinction stays.
            let only_conv = make(version, BTreeMap::from([("python".to_string(), py.clone())]));
            let wc = missing_part_warnings(&only_conv).join("\n");
            assert!(!wc.contains("basalt-converter-071") && accurate_pack_distinction(&wc) && wc.contains("converter folder from its own release"), "{version}: {wc}");
            // Missing only Python: the shared Python component guidance stays valid without a converter hint.
            let only_py = make(version, BTreeMap::from([("converter_dir".to_string(), conv.clone())]));
            let wp = missing_part_warnings(&only_py).join("\n");
            assert!(!wp.contains("basalt-converter-071") && accurate_pack_distinction(&wp) && wp.contains("--only strata-control"), "{version}: {wp}");
        }
        // The conversion paths (pack identity lookup and the build job) use the same version-aware guidance.
        let e71 = ad.pack_inputs(&make("v0.7.1", BTreeMap::new())).unwrap_err().to_string();
        assert!(accurate_pack_distinction(&e71) && e71.contains("--only basalt-converter-071") && e71.contains("--converter"), "{e71}");
        let e10 = ad.pack_inputs(&make("v0.10.0", BTreeMap::new())).unwrap_err().to_string();
        assert!(e10.contains("v0.10.0") && accurate_pack_distinction(&e10) && e10.contains("converter folder from its own release"), "{e10}");
        assert!(!e10.contains("basalt-converter-071") && !e10.contains("--only basalt-converter-071"), "{e10}");
        let model = fake_qwen4exp_gguf(t.path(), 40, Some(4), Some(0), "qwen4exp");
        let j71 = ad.pack_job(&make("v0.7.1", BTreeMap::new()), &model, None).unwrap_err().to_string();
        assert!(accurate_pack_distinction(&j71) && j71.contains("--only basalt-converter-071") && j71.contains("--converter"), "{j71}");
        let j10 = ad.pack_job(&make("v0.10.0", BTreeMap::new()), &model, None).unwrap_err().to_string();
        assert!(j10.contains("v0.10.0") && accurate_pack_distinction(&j10) && j10.contains("converter folder from its own release"), "{j10}");
        assert!(!j10.contains("basalt-converter-071") && !j10.contains("--only basalt-converter-071"), "{j10}");
        let no_py = make("v0.10.0", BTreeMap::from([("converter_dir".to_string(), conv.clone())]));
        let py10 = ad.pack_job(&no_py, &model, None).unwrap_err().to_string();
        assert!(py10.contains("records no Python interpreter") && accurate_pack_distinction(&py10), "{py10}");
        assert!(!py10.contains("needs no Python"), "{py10}");
        // The v0.6.2-converter refusal keeps the v0.7.1 replacement hint and sends other builds to their own release.
        let old71 = v062_converter_error("v0.7.1").to_string();
        assert!(old71.contains("basalt-converter-071") && old71.contains("put it in the build's converter folder"), "{old71}");
        let old10 = v062_converter_error("v0.10.0").to_string();
        assert!(old10.contains("v0.10.0") && old10.contains("converter folder from Basalt v0.10.0's own release"), "{old10}");
        assert!(!old10.contains("basalt-converter-071"), "{old10}");
    }

    /// The build's serve tree keeps the source folder's own relative path: `<build>/serve` and `<build>/tools` for an official
    /// release (`bin/basalt.exe`), `<build>/src/serve` and `<build>/src/tools` for the pinned build (`src/bin/basalt.exe`). A
    /// build that linked them into `bin/` (or `src/bin/`) imported without error and then could not serve, so the targets are
    /// asserted here for both routes: the pinned one needs the real 272 MB executable to import, and this is the layout it makes.
    #[test]
    fn the_serve_tree_is_linked_beside_the_build_and_never_inside_bin() {
        let r = Path::new("r");
        let release = exe_and_serve_items(r, Path::new("bin/basalt.exe"));
        let to: Vec<&Path> = release.iter().map(|i| i.to.as_path()).collect();
        assert_eq!(to, [Path::new("bin/basalt.exe"), Path::new("serve"), Path::new("tools"), Path::new("data")]);
        assert_eq!(release[1].from, Path::new("r/serve"));
        let pinned = exe_and_serve_items(r, Path::new("src/bin/basalt.exe"));
        let to: Vec<&Path> = pinned.iter().map(|i| i.to.as_path()).collect();
        assert_eq!(to, [Path::new("src/bin/basalt.exe"), Path::new("src/serve"), Path::new("src/tools"), Path::new("src/data")]);
        assert_eq!(pinned[1].from, Path::new("r/src/serve"));
        // the folders a build is refused for are looked for where it links them
        assert_eq!(serve_tree_rel(Path::new("bin/basalt.exe")), Path::new("serve"));
        assert_eq!(serve_tree_rel(Path::new("src/bin/basalt.exe")), Path::new("src/serve"));
        let t = tempfile::tempdir().unwrap();
        let pinned_root = t.path().join("basalt");
        assert_eq!(missing_serve_tree(&pinned_root, Path::new("src/bin/basalt.exe")), ["serve", "tools", "data"]);
        std::fs::create_dir_all(pinned_root.join("src").join("serve")).unwrap();
        std::fs::create_dir_all(pinned_root.join("src").join("tools")).unwrap();
        assert_eq!(missing_serve_tree(&pinned_root, Path::new("src/bin/basalt.exe")), ["data"]);
    }

    /// The identity is not weakened: a folder whose exe is not a pinned release exe, or that has no exe at all, is refused — and a
    /// release folder that lost a folder the engine serves from is refused with one sentence, not an IO error.
    #[test]
    fn a_release_folder_is_refused_only_for_its_identity_or_a_missing_serve_tree() {
        let t = tempfile::tempdir().unwrap();
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        let rel = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&rel, b"not the release exe");
        let e = ad.import_with_pins(&found_release(&rel), &[FIXTURE_PIN], &crate::adapter::NoProgress).unwrap_err().to_string();
        assert!(e.contains("neither the pinned Basalt") && e.contains("v0.7.2"), "{e}");
        // the exe is gone: the same refusal (no executable is fatal)
        std::fs::remove_file(rel.join("bin/basalt.exe")).unwrap();
        let e = ad.import_with_pins(&found_release(&rel), &[FIXTURE_PIN], &crate::adapter::NoProgress).unwrap_err().to_string();
        assert!(e.contains("neither the pinned Basalt"), "{e}");
        // a build that lost a folder it serves from is named in one sentence (the release layout's own identity check already
        // needs serve/, tools/model_file.py and the profile, so this guards the pinned route, whose receipt names only the exe)
        std::fs::remove_dir_all(rel.join("tools")).unwrap();
        assert_eq!(missing_serve_tree(&rel, Path::new("bin/basalt.exe")), ["tools"]);
        assert!(missing_serve_tree(&t.path().join("empty"), Path::new("bin/basalt.exe")) == ["serve", "tools", "data"]);
    }

    /// When the scan *did* find a Python, a converter and a runtime next to the release, they are recorded as before (a
    /// library-relative or absolute path), so the fix above takes nothing away from a complete folder.
    #[test]
    fn a_release_folder_with_its_parts_imports_with_them() {
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&rel, FIXTURE_EXE);
        let (conv, rt) = (t.path().join("converter-holder"), t.path().join("runtime-holder"));
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::create_dir_all(&rt).unwrap();
        std::fs::write(conv.join("convert.py"), b"x").unwrap();
        for dll in CUDA_DLLS {
            std::fs::write(rt.join(dll), b"dll").unwrap();
        }
        let py = t.path().join("python").join("python.exe");
        std::fs::create_dir_all(py.parent().unwrap()).unwrap();
        std::fs::write(&py, b"py").unwrap();
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        let mut found = found_release(&rel);
        found.components = BTreeMap::from([("python".to_string(), py.clone()), ("converter_dir".to_string(), conv.clone()), ("runtime_dir".to_string(), rt.clone())]);
        found.missing.clear();
        let b = ad.import_with_pins(&found, &[FIXTURE_PIN], &crate::adapter::NoProgress).unwrap();
        assert!(b.components["converter_dir"].join("convert.py").is_file(), "{:?}", b.components);
        assert!(b.components["converter_dir"].starts_with(&b.root));
        assert!(b.components["runtime_dir"].join("cudart64_13.dll").is_file(), "{:?}", b.components);
        assert_eq!(b.components["python"], py, "a Python is used where it is: it cannot be linked");
        assert!(missing_part_warnings(&b).is_empty(), "{:?}", missing_part_warnings(&b));
    }

    /// Issue #124, the reporter's own folder: an official-release folder whose CUDA 13 DLLs sit in `bin\` beside `basalt.exe`,
    /// with one of the four absent (`nvblas64_13.dll` may not be in such a folder at all, and it is not something the loader needs
    /// to start). The scan must still report the build and name only the DLL that is really absent, and the import must keep the
    /// three it does have reachable for the spawned process — beside the executable, which is the first folder Windows' loader
    /// searches, without anything on `PATH` and without a copy of the runtime in every build.
    #[test]
    fn a_release_with_cuda_dlls_in_bin_is_found_and_imports_with_them_beside_the_exe() {
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("basalt-v0.7.1-windows-x64");
        release_layout(&rel, FIXTURE_EXE);
        let present = ["cudart64_13.dll", "cublas64_13.dll", "cublasLt64_13.dll"];
        for dll in present {
            std::fs::write(rel.join("bin").join(dll), format!("{dll} bytes")).unwrap();
        }
        std::fs::write(rel.join("bin").join("basalt-vision.exe"), b"other file").unwrap();
        // a library the release ships beside its executable that Plinth does not name (a redistributable): the executable loads
        // it from its own folder, so the import has to bring it along
        std::fs::write(rel.join("bin").join("msvcp140.dll"), b"redistributable").unwrap();
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        let exe = rel.join("bin").join("basalt.exe");
        let scanned = ad.scan_release(&rel, &exe, false, &[FIXTURE_PIN]).expect("a build with three of the four DLLs is still a build");
        assert_eq!(scanned.version, FIXTURE_PIN.0);
        assert_eq!(scanned.components["runtime_dir"], rel.join("bin"));
        for dll in present {
            assert_eq!(scanned.components[&format!("{}{dll}", engine_build::RUNTIME_DLL_KEY)], rel.join("bin").join(dll), "the scan records each DLL it found, by name");
        }
        // nothing is invented for the one that is not there, and the sentence names it and where it belongs
        assert!(!scanned.components.contains_key(&format!("{}nvblas64_13.dll", engine_build::RUNTIME_DLL_KEY)));
        let said = scanned.missing.join("\n");
        assert!(said.contains("nvblas64_13.dll"), "{said}");
        assert!(!said.contains("cudart64_13.dll") && !said.contains("cublas64_13.dll"), "only the absent name is said: {said}");
        assert!(said.contains("bin") && said.contains("--only basalt-cuda"), "where it belongs, and the pinned part: {said}");

        let found = FoundBuild {
            engine: EngineId::Basalt,
            version: scanned.version.clone(),
            backend: Backend::Cuda13,
            root: scanned.root.clone(),
            server_exe: scanned.exe.clone(),
            commit: None,
            origin: "a folder you added".into(),
            size_bytes: 0,
            components: scanned.components.clone(),
            recognition: Some(scanned.recognition.clone()),
            missing: scanned.missing.clone(),
        };
        let b = ad.import_with_pins(&found, &[FIXTURE_PIN], &crate::adapter::NoProgress).unwrap();
        // the three DLLs are beside the imported executable (hardlinks: the same bytes, no copy of the runtime)
        for dll in present {
            let beside = b.bin_dir.join(dll);
            assert!(beside.is_file(), "{dll} is not beside {}: {:?}", b.server_exe.display(), b.components);
            assert_eq!(std::fs::read(&beside).unwrap(), format!("{dll} bytes").into_bytes());
            assert_eq!(b.components[&format!("{}{dll}", engine_build::RUNTIME_DLL_KEY)], beside);
        }
        assert_eq!(b.components["runtime_dir"], b.bin_dir, "the executable's own folder is the runtime the build records");
        assert_eq!(std::fs::read(b.bin_dir.join("msvcp140.dll")).unwrap(), b"redistributable", "a DLL the release ships beside its exe comes along, though Plinth does not name it");
        assert!(!b.components.contains_key(&format!("{}msvcp140.dll", engine_build::RUNTIME_DLL_KEY)), "only the CUDA libraries it names are recorded as such");
        assert!(!b.root.join("runtime").exists(), "nothing is linked into a second runtime folder when the DLLs are beside the exe");
        // ... and the search path a spawned process is given starts with that folder, so the loader's first rule finds them
        let dirs = engine_build::dll_search_dirs(&b);
        assert_eq!(dirs.first(), Some(&b.bin_dir), "{dirs:?}");
        for dll in present {
            assert!(dirs.iter().any(|d| d.join(dll).is_file()), "{dll} is on no folder the child is given: {dirs:?}");
        }
        assert_eq!(engine_build::missing_runtime_dlls(&b, &CUDA_DLLS), ["nvblas64_13.dll"], "only the absent one is reported, from disk");
        let warnings = missing_part_warnings(&b).join("\n");
        assert!(warnings.contains("nvblas64_13.dll") && !warnings.contains("cudart64_13.dll"), "{warnings}");
    }

    /// The other place a build keeps its runtime: a `runtime\` folder beside `bin\`. The DLLs are recorded there, and the import
    /// puts them beside the executable as well, so the loader's first rule holds even though the folder is also linked.
    #[test]
    fn a_release_with_a_runtime_folder_gets_its_dlls_beside_the_exe_too() {
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&rel, FIXTURE_EXE);
        for dll in CUDA_DLLS {
            std::fs::create_dir_all(rel.join("runtime")).unwrap();
            std::fs::write(rel.join("runtime").join(dll), b"dll").unwrap();
        }
        let ad = BasaltAdapter::new(Library::new(t.path().join("lib")));
        let exe = rel.join("bin").join("basalt.exe");
        let scanned = ad.scan_release(&rel, &exe, false, &[FIXTURE_PIN]).unwrap();
        assert_eq!(scanned.components["runtime_dir"], rel.join("runtime"));
        assert!(scanned.missing.iter().all(|m| !m.contains("cudart64_13.dll")), "a complete runtime folder is complete: {:?}", scanned.missing);
        let found = FoundBuild {
            engine: EngineId::Basalt,
            version: scanned.version.clone(),
            backend: Backend::Cuda13,
            root: scanned.root.clone(),
            server_exe: scanned.exe.clone(),
            commit: None,
            origin: "a folder you added".into(),
            size_bytes: 0,
            components: scanned.components.clone(),
            recognition: None,
            missing: scanned.missing.clone(),
        };
        let b = ad.import_with_pins(&found, &[FIXTURE_PIN], &crate::adapter::NoProgress).unwrap();
        for dll in CUDA_DLLS {
            assert!(b.bin_dir.join(dll).is_file(), "{dll} is not beside the executable: {:?}", b.components);
        }
        assert!(b.components["runtime_dir"].join("cudart64_13.dll").is_file(), "the folder is recorded as well");
        assert!(engine_build::missing_runtime_dlls(&b, &CUDA_DLLS).is_empty());
        let warnings = missing_part_warnings(&b).join("\n");
        assert!(!CUDA_DLLS.iter().any(|d| warnings.contains(d)), "a complete runtime folder says nothing about the DLLs: {warnings}");
    }

    /// A build Plinth's own runtime component supplies: the DLLs come from the library, and they are still linked beside the
    /// imported executable, so the build starts without the component folder having to be on the loader's path.
    #[test]
    fn dlls_recorded_from_plinth_own_runtime_are_linked_beside_the_exe() {
        let t = tempfile::tempdir().unwrap();
        let rel = t.path().join("basalt-v0.7.2-windows-x64");
        release_layout(&rel, FIXTURE_EXE);
        let lib = Library::new(t.path().join("lib"));
        let runtime = crate::install::component_dir(&lib, crate::install::basalt_cuda_component());
        std::fs::create_dir_all(&runtime).unwrap();
        std::fs::write(runtime.join("component.json"), b"{}").unwrap();
        for dll in CUDA_DLLS {
            std::fs::write(runtime.join(dll), b"dll").unwrap();
        }
        let ad = BasaltAdapter::new(lib.clone());
        let exe = rel.join("bin").join("basalt.exe");
        let scanned = ad.scan_release(&rel, &exe, false, &[FIXTURE_PIN]).unwrap();
        assert_eq!(scanned.components["runtime_dir"], runtime, "Plinth's own runtime is the folder reported when the build carries none");
        let found = FoundBuild {
            engine: EngineId::Basalt,
            version: scanned.version.clone(),
            backend: Backend::Cuda13,
            root: scanned.root.clone(),
            server_exe: scanned.exe.clone(),
            commit: None,
            origin: "a folder you added".into(),
            size_bytes: 0,
            components: scanned.components.clone(),
            recognition: None,
            missing: scanned.missing.clone(),
        };
        let b = ad.import_with_pins(&found, &[FIXTURE_PIN], &crate::adapter::NoProgress).unwrap();
        for dll in CUDA_DLLS {
            assert!(b.bin_dir.join(dll).is_file(), "{dll} is not beside the executable: {:?}", b.components);
        }
        // the runtime folder itself is still recorded where it lives in the library, so a moved library still finds it
        assert_eq!(b.components["runtime_dir"], runtime);
        assert!(engine_build::dll_search_dirs(&b).contains(&b.bin_dir));
    }

    #[test]
    fn the_pack_job_names_the_verify_rule_and_keeps_the_conversion_as_its_body() {
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let mut b = build_of(&ad, "v0.7.0");
        b.components.insert("python".into(), t.path().join("python.exe"));
        let s = crate::qwen4_tests::pinned_size_sets(t.path(), &lib);
        let job = ad.pack_job(&b, &s.verified, None).unwrap();
        let rule = job.verify.as_ref().expect("the pack job carries the rule its checks are accepted by");
        assert_eq!(rule.id, verify_rule_id());
        assert_eq!(rule.body, ["convert"], "the conversion is the body that an older pack keeps; every checking step runs again");
        assert!(rule.id.starts_with("basalt-verify-") && rule.id.contains(&VERIFY_RULE_VERSION.to_string()));
        // the checks that accept a pack are the steps that are not part of the body
        let checking: Vec<&str> = job.steps.iter().filter(|s| matches!(s.accept, Accept::PackReport { .. } | Accept::SplitChecked { .. })).map(|s| s.name).collect();
        assert_eq!(checking, ["verify", "split-check"]);
        // a changed checker is another rule
        assert_ne!(verify_rule_id(), format!("basalt-verify-{VERIFY_RULE_VERSION}+{}", "0".repeat(12)));
    }

    #[test]
    fn a_pack_stamped_before_the_verify_rule_is_planned_for_its_checks_and_is_ready_when_they_passed() {
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        // the plan builds the conversion job, which needs the build's Python
        let ej = lib.build_dir(EngineId::Basalt, "v0.7.0-cuda13").join("engine.json");
        let mut v: Value = serde_json::from_slice(&std::fs::read(&ej).unwrap()).unwrap();
        v["components"]["python"] = json!(t.path().join("python.exe").to_string_lossy());
        std::fs::write(&ej, v.to_string()).unwrap();
        let b = build_of(&ad, "v0.7.0");
        let s = crate::qwen4_tests::pinned_size_sets(t.path(), &lib);
        let iv = ad.pack_inputs_for(&b, &s.verified, None).unwrap();
        let (dir, _) = ad.pack_status_for(&b, &s.verified, None).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(PACK_NAME), b"pack").unwrap();
        // a stamp from before the rule existed
        plinth_core::fingerprint::write_stamp(&dir, &iv, &[PathBuf::from(PACK_NAME)]).unwrap();
        assert!(ad.pack_status_for(&b, &s.verified, None).unwrap().1.usable() && !pack_verified(&dir));
        let opts = LaunchOptions { build: Some(b.build.clone()), ..LaunchOptions::default() };
        let mut m = s.verified.clone();
        m.facts.architecture = Some("qwen4exp".into());
        let plan = ad.plan(&m, &opts).unwrap();
        let d = plan.derived.as_ref().expect("an unchecked pack is not ready: its checks are planned");
        assert_eq!(d.state, "missing");
        assert!(d.conversion_steps[0].contains("older rule") && d.conversion_steps.iter().any(|s| s.contains("already done")), "{:?}", d.conversion_steps);
        assert!(d.written_bytes >= 4, "the kept pack counts toward the cap");
        assert!(plan.steps.iter().any(|s| s.contains("checked under an older rule") && s.contains("not converted again")), "{:?}", plan.steps);
        let converting = d.conversion_steps.iter().filter(|s| s.contains("Convert the GGUF files") && !s.contains("already done")).count();
        assert_eq!(converting, 0, "the conversion step is kept, not planned again: {:?}", d.conversion_steps);
        // stamped under the rule in force, as a run that passed the checks leaves it: ready
        plinth_core::fingerprint::write_stamp_with(&dir, &iv, &[PathBuf::from(PACK_NAME)], std::collections::BTreeMap::from([(convert::VERIFY_RULE_KEY.to_string(), verify_rule_id())])).unwrap();
        assert!(pack_verified(&dir));
        let plan = ad.plan(&m, &opts).unwrap();
        assert!(plan.derived.is_none(), "{:?}", plan.derived);
        // a rule of an older version of the checker is not the rule in force
        plinth_core::fingerprint::write_stamp_with(&dir, &iv, &[PathBuf::from(PACK_NAME)], std::collections::BTreeMap::from([(convert::VERIFY_RULE_KEY.to_string(), "basalt-verify-1+000000000000".to_string())])).unwrap();
        assert!(!pack_verified(&dir));
        assert!(ad.plan(&m, &opts).unwrap().derived.is_some());
    }

    /// A projector file the pairing accepts (a GGUF whose header reads): a `clip` architecture, and `bytes` long (the file is
    /// extended with zeros, which no reader of the header looks at).
    fn projector_file(dir: &Path, name: &str, bytes: u64) -> PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, crate::gguf::testutil::Builder::new().str("general.architecture", "clip").tensor("t").build()).unwrap();
        if bytes > 0 {
            std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(bytes).unwrap();
        }
        p
    }

    #[test]
    fn a_pack_converted_with_the_tower_is_another_pack() {
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let b = build_of(&ad, "v0.7.0");
        let s = crate::qwen4_tests::pinned_size_sets(t.path(), &lib);
        let models = t.path().join("models");
        let proj = projector_file(&models, "mmproj-BF16.gguf", 0);
        let role = |i: &Inputs| i.sources.last().unwrap().role.clone();
        // the text-only pack is the pack every existing library has: its identity is what it always was
        let plain = ad.pack_inputs_for(&b, &s.verified, None).unwrap();
        assert_eq!(plain.prep_flags, ["--no-vision", "--compat-bf16"]);
        assert!(plain.sources.iter().all(|s| !s.role.contains("projector")), "a text-only pack names no projector: {:?}", plain.sources);
        // the projector is a converter input named by its content. Nobody has hashed it yet: a preview identity finds no pack, so the
        // plan says "to be converted" until `resolve_inputs` has read it once (the way an unhashed model file is named)
        let unhashed = ad.pack_inputs_for(&b, &s.verified, Some(&proj)).unwrap();
        assert_eq!(unhashed.prep_flags, ["--mmproj", "--compat-bf16"]);
        assert_eq!(role(&unhashed), "unhashed:projector");
        assert_eq!(ad.pack_status_for(&b, &s.verified, Some(&proj)).unwrap().1, Status::Missing);
        model_digest::ensure(&lib, "the vision projector", &proj, &crate::adapter::NoProgress).unwrap();
        let vision = ad.pack_inputs_for(&b, &s.verified, Some(&proj)).unwrap();
        assert_eq!(role(&vision), "vision:projector");
        assert_eq!(vision.sources.last().unwrap().sha256, model_digest::known(&lib, &proj).unwrap());
        // a pack made with a tower is a different pack: another identity, another folder, another prep flag
        assert_ne!(vision.fingerprint().unwrap(), plain.fingerprint().unwrap());
        let (d_plain, _) = ad.pack_status_for(&b, &s.verified, None).unwrap();
        let (d_vision, _) = ad.pack_status_for(&b, &s.verified, Some(&proj)).unwrap();
        assert_ne!(d_plain, d_vision);
        // the same bytes in another folder are the same pack (the path is nowhere in the identity)
        let moved = projector_file(&t.path().join("elsewhere"), "mmproj-BF16.gguf", 0);
        model_digest::record(&lib, &moved, &model_digest::known(&lib, &proj).unwrap(), model_digest::Origin::Import).unwrap();
        assert_eq!(ad.pack_inputs_for(&b, &s.verified, Some(&moved)).unwrap().fingerprint().unwrap(), vision.fingerprint().unwrap());
        // a pack stamped for the vision identity is found by it, and the text-only identity does not find it
        std::fs::create_dir_all(&d_vision).unwrap();
        std::fs::write(d_vision.join(PACK_NAME), b"pack").unwrap();
        plinth_core::fingerprint::write_stamp(&d_vision, &vision, &[PathBuf::from(PACK_NAME)]).unwrap();
        assert!(ad.pack_status_for(&b, &s.verified, Some(&proj)).unwrap().1.usable());
        assert!(!ad.pack_status_for(&b, &s.verified, None).unwrap().1.usable());
    }

    #[test]
    fn the_conversion_puts_the_tower_in_the_pack_and_only_then() {
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let mut b = build_of(&ad, "v0.7.0");
        b.components.insert("python".into(), t.path().join("python.exe"));
        let s = crate::qwen4_tests::pinned_size_sets(t.path(), &lib);
        let proj = projector_file(&t.path().join("models"), "mmproj-BF16.gguf", 902_800_000);
        let convert_args = |job: &Job| job.steps.iter().find(|s| s.name == "convert").unwrap().args.clone();
        let est = |job: &Job| job.steps.iter().find(|s| s.name == "convert").unwrap().est_bytes;
        let plain = ad.pack_job(&b, &s.verified, None).unwrap();
        let with = ad.pack_job(&b, &s.verified, Some(&proj)).unwrap();
        // the file is given to convert.py right after the flag, and `--no-vision` is not there at all
        let args = convert_args(&with);
        let i = args.iter().position(|a| a == "--mmproj").unwrap_or_else(|| panic!("the converter is given the projector: {args:?}"));
        assert_eq!(args[i + 1], proj.to_string_lossy());
        assert!(!args.iter().any(|a| a == "--no-vision"), "{args:?}");
        // its content is a source the checks compare, and it is in the pack's identity
        assert!(with.sources.iter().any(|(role, p, pin)| role == "vision:projector" && p == &proj && pin.is_none()), "{:?}", with.sources);
        assert!(with.inputs.sources.iter().any(|s| s.role.ends_with("projector")), "{:?}", with.inputs);
        // the pack gets about the projector's size bigger (the tower is stored as the clip GGUF the projector is)
        assert_eq!(est(&with), est(&plain) + 902_800_000);
        // without a projector the converter is told to leave the tower out, and the job names no projector
        let args = convert_args(&plain);
        assert!(args.iter().any(|a| a == "--no-vision") && !args.iter().any(|a| a == "--mmproj"), "{args:?}");
        assert!(!plain.sources.iter().any(|(role, _, _)| role == "vision:projector"));
        assert!(plain.inputs.sources.iter().all(|s| !s.role.contains("projector")));
    }

    #[test]
    fn the_plan_says_what_the_pack_does_with_pictures_and_what_it_costs() {
        let t = tempfile::tempdir().unwrap();
        let (lib, ad) = library_with_a_pack_made_by_v0_6_2(t.path());
        let models = t.path().join("models");
        std::fs::create_dir_all(&models).unwrap();
        let m = fake_pinned_gguf(&models);
        // the files are read once, as the plan page does before it shows the approval
        qwen4::resolve_content(&lib, &m, &crate::adapter::NoProgress).unwrap();
        let opts = LaunchOptions::default();
        // nothing next to the model: the pack is converted without the tower, and the sentence says which flag did that
        let plan = ad.plan(&m, &opts).unwrap();
        let line = plan.steps.iter().find(|s| s.contains("Images are off")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(line.contains("no vision projector") && line.contains("converted without the vision tower") && line.contains("--no-vision"), "{line}");
        assert_eq!(plan.options.mmproj, Some(MmprojChoice::Off), "the plan pins \"no pictures\" as a decision");
        // a projector that is there and not used is said plainly instead of dropped in silence
        let proj = projector_file(&models, "mmproj-BF16.gguf", 902_800_000);
        let off = LaunchOptions { mmproj: Some(MmprojChoice::Off), ..opts.clone() };
        let plan = ad.plan(&m, &off).unwrap();
        assert!(plan.steps.iter().any(|s| s.contains("you turned them off")), "{:?}", plan.steps);
        let w = plan.warnings.iter().find(|w| w.contains("converted without the vision tower")).unwrap_or_else(|| panic!("{:?}", plan.warnings));
        assert!(w.contains("mmproj-BF16.gguf") && w.contains("text only on Basalt"), "{w}");
        // with it: converted with the tower, the engine reads it from the pack (`dynamic`, no sidecar), the pack grows by the
        // projector's size, and an existing pack has to be converted again
        let plan = ad.plan(&m, &opts).unwrap();
        let line = plan.steps.iter().find(|s| s.contains("Images are on")).unwrap_or_else(|| panic!("{:?}", plan.steps));
        assert!(line.contains("mmproj-BF16.gguf") && line.contains("0.9 GB") && line.contains("dynamic") && line.contains("converted again"), "{line}");
        assert!(!line.contains("sidecar") && line.contains("no separate program"), "{line}");
        assert_eq!(plan.options.mmproj, Some(MmprojChoice::File(proj.clone())), "the plan pins the file it showed");
        assert!(plan.warnings.iter().all(|w| !w.contains("converted without the vision tower")), "{:?}", plan.warnings);
        // a plan pins one file, and prepare refuses a start whose projector is gone instead of converting a text-only pack
        std::fs::remove_file(&proj).unwrap();
        let e = ad.prepare(&plan, &crate::adapter::NoProgress).unwrap_err().to_string();
        assert!(e.contains("mmproj-BF16.gguf") && e.contains("plan again") && e.contains("Nothing was converted"), "{e}");
    }

    /// Two installed builds (the active v0.8.0 with a locked, unready Python and an older v0.7.1 without a lock) and a
    /// usable vision pack stamped for v0.7.1. The model is already hashed; the projector at the new path is a byte copy of
    /// the projector the old pack was made with and has not been hashed at that path yet.
    fn library_with_two_builds_and_an_old_vision_pack(t: &Path) -> (Library, BasaltAdapter, ModelFiles, PathBuf, InstalledBuild, InstalledBuild) {
        let lib = Library::new(t.join("lib"));
        for (version, locked) in [("v0.7.1", false), ("v0.8.0", true)] {
            let d = lib.build_dir(EngineId::Basalt, &format!("{version}-cuda13"));
            std::fs::create_dir_all(d.join("bin")).unwrap();
            std::fs::write(d.join("bin/basalt.exe"), b"exe").unwrap();
            std::fs::create_dir_all(d.join("tools")).unwrap();
            std::fs::write(d.join("tools/model_file.py"), "VERSION = 2\n").unwrap();
            for f in CONVERTER_FILES {
                let p = d.join("converter").join(f);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(p, format!("# {f}")).unwrap();
            }
            let py = t.join(format!("python-{version}.exe"));
            std::fs::write(&py, b"not a runnable interpreter").unwrap();
            if locked {
                std::fs::write(d.join("uv.lock"), "[[package]]\nname = \"basalt\"\nversion = \"0\"\nsource = { virtual = \".\" }\n").unwrap();
            }
            std::fs::write(
                d.join("engine.json"),
                json!({ "engine": "basalt", "version": version, "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "bin/basalt.exe", "bin_dir": "bin",
                    "components": { "converter_dir": "root:converter", "python": py.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z" })
                    .to_string(),
            )
            .unwrap();
        }
        let ad = BasaltAdapter::new(lib.clone());
        let old = build_of(&ad, "v0.7.1");
        let new = build_of(&ad, "v0.8.0");
        let models = t.join("models");
        std::fs::create_dir_all(&models).unwrap();
        let model = fake_qwen4exp_gguf(&models, 40, Some(4), Some(0), "qwen4exp");
        qwen4::resolve_content(&lib, &model, &crate::adapter::NoProgress).unwrap();
        let old_proj = projector_file(&t.join("old-projector"), "mmproj-BF16.gguf", 0);
        model_digest::ensure(&lib, "the vision projector", &old_proj, &crate::adapter::NoProgress).unwrap();
        let new_proj = t.join("copied-projector").join("mmproj-BF16.gguf");
        std::fs::create_dir_all(new_proj.parent().unwrap()).unwrap();
        std::fs::write(&new_proj, std::fs::read(&old_proj).unwrap()).unwrap();
        assert!(model_digest::known(&lib, &new_proj).is_none(), "the copied projector has not been hashed at its new path");
        let inputs = ad.pack_inputs_for(&old, &model, Some(&old_proj)).unwrap();
        let dir = derived::derived_dir(&lib, EngineId::Basalt, KIND, &inputs).unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let pack = dir.join(PACK_NAME);
        let mut head = b"BASALTMF".to_vec();
        head.extend_from_slice(&2u32.to_le_bytes());
        head.extend_from_slice(&[0u8; 52]);
        std::fs::write(&pack, head).unwrap();
        plinth_core::fingerprint::write_stamp_with(&dir, &inputs, &[pack], std::collections::BTreeMap::from([(convert::VERIFY_RULE_KEY.to_string(), verify_rule_id())])).unwrap();
        assert!(ad.pack_status_for(&old, &model, Some(&old_proj)).unwrap().1.usable(), "v0.7.1 has the matching vision pack");
        assert!(!ad.pack_status_for(&new, &model, Some(&old_proj)).unwrap().1.usable(), "v0.8.0 has no pack");
        (lib, ad, model, new_proj, old, new)
    }

    #[test]
    fn an_unhashed_projector_reuses_the_older_builds_vision_pack_before_pinning_the_switch() {
        use plinth_core::msg::{Code, HasCode};
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad, model, new_proj, old, new) = library_with_two_builds_and_an_old_vision_pack(t.path());
        let opts = LaunchOptions { mmproj: Some(MmprojChoice::File(new_proj.clone())), ..LaunchOptions::default() };
        let checked = checked_switch_options(&ad, &model, opts.clone()).expect("auto selection must find the older build with the matching vision pack");
        assert_eq!(checked.build.as_ref().map(|b| b.version.as_str()), Some(old.build.version.as_str()));
        assert!(opts.build.is_none(), "the check must not pin the saved options");
        // What the host start does with those checked options: the same build, the existing pack, and the old no-lock launch.
        let plan = ad.resolve_inputs(ad.plan(&model, &checked).unwrap(), &crate::adapter::NoProgress).unwrap();
        assert_eq!(plan.build.build, old.build);
        assert_ne!(plan.build.build, new.build);
        assert!(plan.derived.is_none(), "the matching pack is reused, not converted again: {:?}", plan.derived);
        assert_eq!(check_serve_start(&plan.build).unwrap(), None, "the old build has no lock and needs no interpreter check");
        let prepared = ad.prepared_readonly(&plan).unwrap();
        let spec = ad.launch_spec(&prepared, &ad.presets()[0], &HardwareFacts::default());
        assert!(!spec.args.iter().any(|a| a == "--python"), "the old no-lock build keeps its launch without --python: {:?}", spec.args);
        // Explicit selection still wins over the reusable pack: v0.8.0 is checked and its unready lock refuses the switch.
        let explicit = LaunchOptions { build: Some(new.build.clone()), ..opts };
        let checked_err = checked_switch_options(&ad, &model, explicit.clone()).unwrap_err();
        assert_eq!(checked_err.coded().code, Code::BasaltServePythonUnready, "{checked_err}");
        let host_plan = ad.resolve_inputs(ad.plan(&model, &explicit).unwrap(), &crate::adapter::NoProgress).unwrap();
        assert_eq!(host_plan.build.build, new.build);
        let host_err = check_serve_start(&host_plan.build).unwrap_err();
        assert_eq!(checked_err.coded().code, host_err.coded().code);
        assert_eq!(checked_err.coded().params["version"], host_err.coded().params["version"]);
        assert_eq!(checked_err.coded().params["detail"], host_err.coded().params["detail"]);
    }

    #[test]
    fn auto_selection_reuses_the_old_vision_pack_even_when_the_active_build_is_unlocked() {
        let t = tempfile::tempdir().unwrap();
        let (_lib, ad, model, new_proj, old, new) = library_with_two_builds_and_an_old_vision_pack(t.path());
        std::fs::remove_file(new.root.join("uv.lock")).unwrap();
        let opts = LaunchOptions { mmproj: Some(MmprojChoice::File(new_proj)), ..LaunchOptions::default() };
        let auto = checked_switch_options(&ad, &model, opts.clone()).unwrap();
        assert_eq!(auto.build.as_ref().map(|b| b.version.as_str()), Some(old.build.version.as_str()), "auto selection uses the build that already has the vision pack");
        let explicit = LaunchOptions { build: Some(new.build.clone()), ..opts };
        let checked = checked_switch_options(&ad, &model, explicit.clone()).unwrap();
        assert_eq!(checked.build, Some(new.build.clone()), "an explicit build choice is kept");
        let plan = ad.resolve_inputs(ad.plan(&model, &checked).unwrap(), &crate::adapter::NoProgress).unwrap();
        assert_eq!(plan.build.build, new.build);
    }

    /// The fingerprinted MTP source keeps its baseline bytes and message; the accurate same-release hint is applied at
    /// the outer conversion boundary so existing pack identities do not change.
    #[test]
    fn mtp_missing_vocabulary_keeps_baseline_identity_and_rewrites_hint_only_outside() {
        let t = tempfile::tempdir().unwrap();
        let missing = t.path().join("no-such-draft-vocab.txt");
        let baseline = mtp::draft_vocab(&missing).unwrap_err().to_string();
        assert!(baseline.contains("The Basalt converter folder has no draft vocabulary") && baseline.contains("Install the converter component again: plinth engine install --engine basalt --only basalt-converter-071."), "{baseline}");
        assert!(!baseline.contains("this build's converter release"), "{baseline}");
        let e71 = accurate_mtp_step_error("v0.7.1", mtp::draft_vocab(&missing).unwrap_err()).to_string();
        assert!(e71.contains("Install the converter component again") && e71.contains("basalt-converter-071"), "{e71}");
        let e10 = accurate_mtp_step_error("v0.10.0", mtp::draft_vocab(&missing).unwrap_err()).to_string();
        assert!(e10.contains("Put the draft vocabulary file that comes with this build's converter release in the converter folder."), "{e10}");
        assert!(!e10.contains("basalt-converter-071") && !e10.contains("Install the converter component again"), "{e10}");
        let wrapped = Error::Unsupported(format!("The step \"Write the BF16 tensors\" failed (exit status: 1). Last output: plinth-native-step: error: {baseline}"));
        let wrapped10 = accurate_mtp_step_error("v0.10.0", wrapped).to_string();
        assert!(wrapped10.contains("The step \"Write the BF16 tensors\" failed") && wrapped10.contains("this build's converter release") && !wrapped10.contains("basalt-converter-071"), "{wrapped10}");
        let unrelated = accurate_mtp_step_error("v0.10.0", Error::Unsupported("some other failure".into())).to_string();
        assert_eq!(unrelated, "some other failure");
        assert_eq!(mtp::code_digest().len(), 64);
        assert!(mtp::identity_text().contains(mtp::code_digest()));
        eprintln!("MTP_IDENTITY_BASELINE_CHECK code={} identity={}", mtp::code_digest(), mtp::identity_text());
    }
}

/// The Python environment check of a Basalt build with `uv.lock` (v0.8.0 and later): the fixture matrix distinguishes a
/// bare environment missing all nine packages, an older/partial environment (pypdf missing, Pillow 13 instead of 12.3.0),
/// a healthy environment, an older release with no lock file, and a broken environment repaired by adding its `.venv`.
#[cfg(test)]
mod serve_python_env_tests {
    use super::*;
    use std::process::Command;

    const DEPS: [(&str, &str); 9] = [
        ("jinja2", "3.1.6"),
        ("markupsafe", "3.0.3"),
        ("numpy", "2.5.3"),
        ("pillow", "12.3.0"),
        ("pypdf", "7.0.1"),
        ("psutil", "7.2.2"),
        ("pyyaml", "6.0.3"),
        ("regex", "2026.9.10"),
        ("tqdm", "4.70.1"),
    ];

    fn uv_lock_text() -> String {
        let deps: Vec<String> = DEPS.iter().map(|(n, _)| format!("{{ name = \"{n}\" }}")).collect();
        let mut s = format!("version = 1\n\n[[package]]\nname = \"basalt\"\nversion = \"0\"\nsource = {{ virtual = \".\" }}\ndependencies = [{}]\n", deps.join(", "));
        for (name, version) in DEPS {
            s.push_str(&format!("\n[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n"));
        }
        s
    }

    fn test_python() -> Option<PathBuf> {
        let candidates = std::env::var("PLINTH_TEST_PYTHON").ok().into_iter().chain(["python".to_string(), "python3".to_string(), "py".to_string()]);
        plinth_runtime::dialogs::no_system_error_dialogs();
        candidates.into_iter().find(|c| {
            Command::new(c).arg("--version").output().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).starts_with("Python 3"))
        }).map(PathBuf::from)
    }

    fn venv(py: &Path, dir: &Path) -> Option<(PathBuf, PathBuf)> {
        plinth_runtime::dialogs::no_system_error_dialogs();
        let out = Command::new(py).args(["-m", "venv", "--without-pip"]).arg(dir).output().ok()?;
        if !out.status.success() {
            return None;
        }
        if cfg!(windows) {
            let python = dir.join("Scripts").join("python.exe");
            let site = dir.join("Lib").join("site-packages");
            python.is_file().then(|| (python, site))
        } else {
            let python = dir.join("bin").join("python");
            let lib = dir.join("lib");
            let site = std::fs::read_dir(&lib).ok()?.flatten().map(|e| e.path().join("site-packages")).find(|p| p.is_dir())?;
            python.is_file().then_some((python, site))
        }
    }

    fn venv_copies(py: &Path, dir: &Path) -> Option<(PathBuf, PathBuf)> {
        plinth_runtime::dialogs::no_system_error_dialogs();
        let out = Command::new(py).args(["-m", "venv", "--without-pip", "--copies"]).arg(dir).output().ok()?;
        if !out.status.success() {
            return None;
        }
        if cfg!(windows) {
            let python = dir.join("Scripts").join("python.exe");
            let site = dir.join("Lib").join("site-packages");
            python.is_file().then(|| (python, site))
        } else {
            let python = dir.join("bin").join("python");
            let lib = dir.join("lib");
            let site = std::fs::read_dir(&lib).ok()?.flatten().map(|e| e.path().join("site-packages")).find(|p| p.is_dir())?;
            python.is_file().then_some((python, site))
        }
    }

    fn clear_packages(site: &Path) {
        let _ = std::fs::create_dir_all(site);
        for e in std::fs::read_dir(site).into_iter().flatten().flatten() {
            if e.file_name().to_string_lossy().ends_with(".dist-info") {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    }

    fn set_package(site: &Path, name: &str, version: &str) {
        let dir = site.join(format!("{}-{version}.dist-info", name.replace('-', "_")));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("METADATA"), format!("Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n")).unwrap();
    }

    /// Every path, kind, size and SHA-256 under a fixture folder: used to prove the old and new library copies are
    /// both complete before the old location is made unavailable.
    fn snapshot_tree(dir: &Path) -> Vec<(String, &'static str, u64, String)> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, &'static str, u64, String)>) {
            let mut entries: Vec<_> = std::fs::read_dir(dir).unwrap().flatten().collect();
            entries.sort_by_key(|e| e.file_name());
            for e in entries {
                let p = e.path();
                let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                if p.is_dir() {
                    out.push((rel, "dir", 0, String::new()));
                    walk(base, &p, out);
                } else if p.is_file() {
                    let bytes = std::fs::read(&p).unwrap();
                    out.push((rel, "file", bytes.len() as u64, plinth_core::hash::sha256_bytes(&bytes)));
                }
            }
        }
        let mut out = Vec::new();
        if dir.is_dir() {
            walk(dir, dir, &mut out);
        }
        out
    }

    fn build_at(root: &Path, python: Option<&Path>, locked: bool) -> InstalledBuild {
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin").join("basalt.exe"), b"exe").unwrap();
        if locked {
            std::fs::write(root.join("uv.lock"), uv_lock_text()).unwrap();
        }
        let mut components = BTreeMap::new();
        if let Some(p) = python {
            components.insert("python".into(), p.to_path_buf());
        }
        InstalledBuild {
            build: BuildRef { engine: EngineId::Basalt, version: "v0.8.0".into(), backend: Backend::Cuda13 },
            root: root.to_path_buf(),
            bin_dir: root.join("bin"),
            server_exe: root.join("bin").join("basalt.exe"),
            commit: None,
            components,
            mode: InstallMode::Downloaded,
        }
    }

    #[test]
    fn the_lock_file_check_follows_the_interpreter_basalt_will_use() {
        let Some(py) = test_python() else {
            eprintln!("no Python 3 here: the Basalt serve environment matrix is skipped");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("build");
        let Some((venv_py, site)) = venv(&py, &root.join(".venv")) else {
            eprintln!("python -m venv is not available: the Basalt serve environment matrix is skipped");
            return;
        };
        // A stand-in component Python that would fail if it won over the build's own .venv.
        let bad_component = root.join("components/python/python.exe");
        std::fs::create_dir_all(bad_component.parent().unwrap()).unwrap();
        std::fs::write(&bad_component, b"not python").unwrap();
        let build = build_at(&root, Some(&bad_component), true);

        // 1. bare environment: all nine locked packages are missing, and the official launcher's .venv wins over PATH.
        clear_packages(&site);
        match serve_python_env(&build) {
            ServePythonEnv::Problem { detail } => {
                assert!(detail.contains(&venv_py.display().to_string()), "{detail}");
                for name in ["jinja2", "markupsafe", "numpy", "pillow", "pypdf", "psutil", "pyyaml", "regex", "tqdm"] {
                    assert!(detail.contains(name), "{name}: {detail}");
                }
                assert!(detail.contains("lacks "), "{detail}");
                assert!(!detail.contains("has "), "{detail}");
            }
            other => panic!("bare environment must report all locked packages missing: {other:?}"),
        }

        // 2. the earliest observed environment shape: pypdf missing, Pillow 13.0.0 where uv.lock pins 12.3.0, other seven pinned.
        clear_packages(&site);
        for (name, version) in DEPS {
            if name == "pypdf" {
                continue;
            }
            if name == "pillow" {
                set_package(&site, name, "13.0.0");
            } else {
                set_package(&site, name, version);
            }
        }
        match serve_python_env(&build) {
            ServePythonEnv::Problem { detail } => {
                assert!(detail.contains("lacks pypdf"), "{detail}");
                assert!(detail.contains("pillow 13.0.0 (uv.lock: 12.3.0)"), "{detail}");
                assert!(!detail.contains("jinja2"), "{detail}");
            }
            other => panic!("older partial environment must name pypdf and Pillow: {other:?}"),
        }

        // 3. healthy environment: every pinned version is present -> ready.
        clear_packages(&site);
        for (name, version) in DEPS {
            set_package(&site, name, version);
        }
        match serve_python_env(&build) {
            ServePythonEnv::Ready { python, packages } => {
                assert_eq!(python, venv_py);
                assert_eq!(packages, 9);
            }
            other => panic!("the healthy .venv must pass: {other:?}"),
        }

        // 3b. an incomplete .venv (no python executable) is ignored by the official launcher, which falls back to the
        //     recorded/on-PATH interpreter; a .venv whose python executable exists but cannot run is reported, not skipped.
        let incomplete_root = t.path().join("incomplete");
        let incomplete = build_at(&incomplete_root, Some(&venv_py), true);
        let venv_bin = incomplete_root.join(".venv").join(if cfg!(windows) { "Scripts" } else { "bin" });
        std::fs::create_dir_all(&venv_bin).unwrap();
        match serve_python_env(&incomplete) {
            ServePythonEnv::Ready { python, packages } => {
                assert_eq!(python, venv_py);
                assert_eq!(packages, 9);
            }
            other => panic!("an incomplete .venv without python must fall back to the recorded interpreter: {other:?}"),
        }
        let broken = venv_bin.join(if cfg!(windows) { "python.exe" } else { "python" });
        std::fs::write(&broken, b"not a python executable").unwrap();
        match serve_python_env(&incomplete) {
            ServePythonEnv::Problem { detail } => assert!(detail.contains("could not be started to check uv.lock"), "{detail}"),
            other => panic!("a .venv with a broken python executable must be reported: {other:?}"),
        }

        // 4. old release compatibility: no uv.lock means no check, even if the environment would fail a v0.8 lock.
        let old_root = t.path().join("old");
        let old = build_at(&old_root, Some(&bad_component), false);
        clear_packages(&site);
        assert_eq!(serve_python_env(&old), ServePythonEnv::NotApplicable);

        // 5. no .venv: the build's recorded Python is checked; repairing that environment changes the same build from
        //    Problem to Ready. Nothing in the build or environment is modified by the check itself.
        let plain_root = t.path().join("plain");
        let plain = build_at(&plain_root, Some(&venv_py), true);
        match serve_python_env(&plain) {
            ServePythonEnv::Problem { detail } => assert!(detail.contains("lacks jinja2"), "{detail}"),
            other => panic!("a bare recorded interpreter must fail: {other:?}"),
        }
        for (name, version) in DEPS {
            set_package(&site, name, version);
        }
        match serve_python_env(&plain) {
            ServePythonEnv::Ready { python, packages } => {
                assert_eq!(python, venv_py);
                assert_eq!(packages, 9);
            }
            other => panic!("the repaired recorded interpreter must pass: {other:?}"),
        }
    }

    fn python_version(py: &Path) -> Option<(u32, u32)> {
        let out = Command::new(py).args(["-c", "import sys; print('%d.%d' % sys.version_info[:2])"]).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let s = String::from_utf8_lossy(&out.stdout);
        let mut it = s.trim().split('.');
        Some((it.next()?.parse().ok()?, it.next()?.parse().ok()?))
    }

    /// A real interpreter of the wanted major.minor, from the test environment or the machine's uv installs.
    fn find_python(want: (u32, u32)) -> Option<PathBuf> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Ok(v) = std::env::var(format!("PLINTH_TEST_PYTHON_{}{}", want.0, want.1)) {
            candidates.push(PathBuf::from(v));
        }
        candidates.push(PathBuf::from(format!("python{}.{}", want.0, want.1)));
        candidates.push(PathBuf::from(format!("python{}{}", want.0, want.1)));
        #[cfg(windows)]
        {
            for base in [
                std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("uv").join("python")),
                std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("uv").join("python")),
            ] {
                if let Some(base) = base {
                    if let Ok(rd) = std::fs::read_dir(&base) {
                        for e in rd.flatten() {
                            let name = e.file_name().to_string_lossy().into_owned();
                            if name.contains(&format!("{}.{}", want.0, want.1)) {
                                let p = e.path().join("python.exe");
                                if p.is_file() {
                                    candidates.push(p);
                                }
                            }
                        }
                    }
                }
            }
        }
        candidates.into_iter().find(|p| python_version(p) == Some(want))
    }

    /// Runs the fixed check script under a real interpreter with `sys.version_info` replaced, to test the
    /// upstream doctor's version boundary even where only one interpreter is installed.
    fn run_with_version(py: &Path, root: &Path, script: &Path, version: (u32, u32, u32)) -> (i32, String, String) {
        let script_s = serde_json::to_string(&script.to_string_lossy().replace('\\', "/")).unwrap();
        let root_s = serde_json::to_string(&root.to_string_lossy().replace('\\', "/")).unwrap();
        let code = format!(
            "import sys\nsys.version_info = ({}, {}, {}, 'final', 0)\nsys.argv = ['serve_env_check', {}]\nexec(compile(open({}, encoding='utf-8').read(), 'serve_env_check', 'exec'), {{'__name__': '__main__'}})",
            version.0, version.1, version.2, root_s, script_s
        );
        let out = Command::new(py).args(["-B", "-c", &code]).current_dir(root).env("PYTHONDONTWRITEBYTECODE", "1").output().expect("run version probe");
        (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
    }

    fn relative_from(from: &Path, to: &Path) -> Option<PathBuf> {
        let f: Vec<_> = from.components().collect();
        let t: Vec<_> = to.components().collect();
        if f.first() != t.first() {
            return None;
        }
        let mut common = 0;
        while common < f.len() && common < t.len() && f[common] == t[common] {
            common += 1;
        }
        let mut out = PathBuf::new();
        for _ in common..f.len() {
            out.push("..");
        }
        for c in &t[common..] {
            out.push(c.as_os_str());
        }
        Some(out)
    }

    /// The upstream v0.8.0 `serve/doctor.py` refuses Python before 3.12 before it reads `uv.lock`
    /// (`MIN_PYTHON = (3, 12)`), and older releases without `uv.lock` stay not-applicable.
    #[test]
    fn the_python_version_rule_matches_the_upstream_doctor() {
        let Some(py) = test_python() else {
            eprintln!("no Python 3 here: the upstream version rule test is skipped");
            return;
        };
        let t = tempfile::tempdir().unwrap();

        // 3.12 (or newer, the interpreter CI provides) with all nine pinned packages passes.
        let py312 = find_python((3, 12)).or_else(|| py.is_file().then_some(py.clone()).filter(|p| python_version(p).is_some_and(|v| v >= (3, 12))));
        if let Some(py312) = py312 {
            let root = t.path().join("py312-build");
            let Some((venv_py, site)) = venv(&py312, &root.join(".venv")) else {
                eprintln!("python -m venv is not available: the 3.12 side of the version test is skipped");
                return;
            };
            for (name, version) in DEPS {
                set_package(&site, name, version);
            }
            let build = build_at(&root, Some(&venv_py), true);
            match serve_python_env(&build) {
                ServePythonEnv::Ready { python, packages } => {
                    assert_eq!(python, venv_py);
                    assert_eq!(packages, 9);
                }
                other => panic!("Python 3.12 with the pinned packages must pass: {other:?}"),
            }
        }

        // 3.11 with every locked package pinned still fails: the server needs Python 3.12 or newer.
        if let Some(py311) = find_python((3, 11)) {
            let root = t.path().join("py311-build");
            let Some((venv_py, site)) = venv(&py311, &root.join(".venv")) else {
                panic!("python -m venv is not available for {}", py311.display());
            };
            for (name, version) in DEPS {
                set_package(&site, name, version);
            }
            let build = build_at(&root, Some(&venv_py), true);
            match serve_python_env(&build) {
                ServePythonEnv::Problem { detail } => {
                    assert!(detail.contains("Python 3.11") && detail.contains("3.12 or newer"), "{detail}");
                    assert!(!detail.contains("lacks ") && !detail.contains("has "), "the version rule fires before package checks: {detail}");
                }
                other => panic!("Python 3.11 must be refused even with every package pinned: {other:?}"),
            }
            // The upstream doctor's check order: version before uv.lock, so a broken lock does not hide it.
            std::fs::write(root.join("uv.lock"), "not a lock file [[[\n").unwrap();
            match serve_python_env(&build) {
                ServePythonEnv::Problem { detail } => {
                    assert!(detail.contains("Python 3.11") && detail.contains("3.12 or newer"), "{detail}");
                    assert!(!detail.contains("cannot be read"), "{detail}");
                }
                other => panic!("the version rule must be checked before uv.lock: {other:?}"),
            }
            // Old releases (v0.7.1) ship no uv.lock and are not subject to the v0.8 check.
            let old_root = t.path().join("py311-old");
            let old = build_at(&old_root, Some(&venv_py), false);
            assert_eq!(serve_python_env(&old), ServePythonEnv::NotApplicable);
        } else {
            eprintln!("no Python 3.11 found: the 3.11 binary case is checked only by the version probe below");
        }

        // The same 3.11/3.12 boundary through the exact script, with sys.version_info replaced.
        let script_root = t.path().join("boundary-build");
        let _script_build = build_at(&script_root, Some(&py), true);
        let script = script_root.join("serve_env_check.py");
        std::fs::write(&script, SERVE_ENV_CHECK_PY).unwrap();
        let (code, out, err) = run_with_version(&py, &script_root, &script, (3, 11, 15));
        assert_eq!(code, 3, "3.11 must be refused by the check script: stdout={out:?} stderr={err:?}");
        let v: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {out:?}"));
        assert_eq!(v["python_too_old"], "3.11.15", "{v}");
        assert_eq!(v["needs_python"], "3.12", "{v}");
        std::fs::write(script_root.join("uv.lock"), "not a lock file [[[\n").unwrap();
        let (code, out, err) = run_with_version(&py, &script_root, &script, (3, 11, 15));
        assert_eq!(code, 3, "the version rule fires before reading uv.lock: stdout={out:?} stderr={err:?}");
        let v: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {out:?}"));
        assert_eq!(v["python_too_old"], "3.11.15", "{v}");
        let (code, out, err) = run_with_version(&py, &script_root, &script, (3, 12, 0));
        assert_ne!(code, 3, "3.12 is not refused for its version: stdout={out:?} stderr={err:?}");
        let v: Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {out:?}"));
        assert!(v.get("python_too_old").is_none(), "{v}");
    }

    /// A relative build root (as a relative `--library` produces) is resolved from the calling directory
    /// before the check script's working directory changes.
    #[test]
    fn a_relative_build_root_is_resolved_before_spawning_the_check_python() {
        let Some(py) = test_python() else {
            eprintln!("no Python here: the relative build root test is skipped");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("nested").join("relative-build");
        let venv_holder = t.path().join("env-holder");
        let Some((venv_py, site)) = venv(&py, &venv_holder) else {
            eprintln!("python -m venv is not available: the relative build root test is skipped");
            return;
        };
        for (name, version) in DEPS {
            set_package(&site, name, version);
        }
        let build_abs = build_at(&root, Some(&venv_py), true);
        let Ok(cwd) = std::env::current_dir() else { return };
        let Some(rel_root) = relative_from(&cwd, &root) else {
            eprintln!("temp folder is on another volume: the relative build root test is skipped");
            return;
        };
        let rel_build = InstalledBuild {
            root: rel_root.clone(),
            bin_dir: rel_root.join("bin"),
            server_exe: rel_root.join("bin").join("basalt.exe"),
            ..build_abs
        };
        match serve_python_env(&rel_build) {
            ServePythonEnv::Ready { python, packages } => {
                assert_eq!(packages, 9);
                assert!(python.is_absolute(), "the checked interpreter is reported as an absolute path: {}", python.display());
            }
            other => panic!("a relative build root must resolve from the calling directory: {other:?}"),
        }
    }

    /// A downloaded build's repair environment lives in an isolated folder outside the build, so the build's
    /// install manifest and its later rollback stay intact; `.venv` inside the build is still tampering.
    #[test]
    fn an_isolated_environment_keeps_the_downloaded_build_manifest_intact() {
        let Some(py) = test_python() else {
            eprintln!("no Python here: the isolated recovery environment test is skipped");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        let root = lib.join("engines").join("basalt").join("v0.8.0-cuda13");
        let Some((recorded_py, recorded_site)) = venv(&py, &t.path().join("bare-venv")) else {
            eprintln!("python -m venv is not available: the isolated recovery environment test is skipped");
            return;
        };
        clear_packages(&recorded_site);
        let build = build_at(&root, Some(&recorded_py), true);
        std::fs::write(root.join("pyproject.toml"), b"[project]\nname = \"basalt\"\n").unwrap();
        crate::build_manifest::write(
            &root,
            EngineId::Basalt,
            "v0.8.0",
            crate::build_manifest::Upstream::new("jesdga95/basalt", "v0.8.0", vec![], crate::update::ChecksumTrust::GithubOfficial),
        )
        .unwrap();
        assert!(crate::build_manifest::verify(&root).is_ok(), "the downloaded build starts as its manifest says");

        let isolated = lib.join("venvs").join("basalt").join("v0.8.0-cuda13");
        std::fs::create_dir_all(&isolated).unwrap();
        std::fs::copy(root.join("uv.lock"), isolated.join("uv.lock")).unwrap();
        std::fs::copy(root.join("pyproject.toml"), isolated.join("pyproject.toml")).unwrap();
        let Some((isolated_py, isolated_site)) = venv(&py, &isolated.join(".venv")) else {
            eprintln!("python -m venv is not available: the isolated recovery environment test is skipped");
            return;
        };
        for (name, version) in DEPS {
            set_package(&isolated_site, name, version);
        }

        match serve_python_env(&build) {
            ServePythonEnv::Ready { python, packages } => {
                assert_eq!(python, isolated_py, "the build's isolated environment is used");
                assert_eq!(packages, 9);
            }
            other => panic!("the isolated environment must satisfy the build's uv.lock: {other:?}"),
        }
        assert!(crate::build_manifest::verify(&root).is_ok(), "checking did not change the build folder");
        assert!(!root.join(".venv").exists(), "no .venv is created inside the downloaded build");
        let dirs = crate::engine_build::dll_search_dirs(&build);
        assert!(
            dirs.iter().any(|d| d == isolated_py.parent().unwrap() && d.join(if cfg!(windows) { "python.exe" } else { "python" }).is_file()),
            "the launch search path includes the isolated environment: {dirs:?}"
        );

        // A .venv put inside the downloaded build itself is still an added file to its manifest: not exempt.
        let rogue = root.join(".venv").join("Lib").join("site-packages");
        std::fs::create_dir_all(&rogue).unwrap();
        std::fs::write(rogue.join("example.txt"), b"x").unwrap();
        let why = crate::build_manifest::verify(&root).expect_err("a .venv inside a manifest build is still tampering");
        assert!(why.contains(".venv/Lib/site-packages/example.txt") && why.contains("was added"), "{why}");
        assert!(rogue.join("example.txt").is_file(), "the existing environment is never deleted automatically");
    }

    /// Moving a library takes the repaired isolated environment with it. Once the old library location is gone the
    /// moved interpreter is still the one `serve_python_env` selects and still satisfies `uv.lock`; the downloaded
    /// build's manifest stays intact, the launch search path names the new environment and not the old library.
    #[cfg(windows)]
    #[test]
    fn a_moved_library_still_uses_its_moved_isolated_environment_when_the_old_location_is_gone() {
        let Some(py) = test_python() else {
            eprintln!("no Python here: the moved isolated environment test is skipped");
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("old lib");
        let root = lib.join("engines").join("basalt").join("v0.8.0-cuda13");
        let Some((recorded_py, recorded_site)) = venv(&py, &t.path().join("bare-venv")) else {
            eprintln!("python -m venv is not available: the moved isolated environment test is skipped");
            return;
        };
        clear_packages(&recorded_site);
        let _unused = build_at(&root, Some(&recorded_py), true);
        std::fs::write(root.join("pyproject.toml"), b"[project]\nname = \"basalt\"\n").unwrap();
        let meta = crate::engine_build::BuildMeta {
            build: BuildRef { engine: EngineId::Basalt, version: "v0.8.0".into(), backend: Backend::Cuda13 },
            commit: None,
            server_exe_rel: PathBuf::from("bin").join("basalt.exe"),
            linked_components: vec![],
            external_components: vec![("python".into(), recorded_py.clone())],
            library_components: vec![],
            imported_from: root.clone(),
        };
        crate::engine_build::write_engine_json(&root, &meta, InstallMode::Downloaded, true).unwrap();
        crate::build_manifest::write(
            &root,
            EngineId::Basalt,
            "v0.8.0",
            crate::build_manifest::Upstream::new("jesdga95/basalt", "v0.8.0", vec![], crate::update::ChecksumTrust::GithubOfficial),
        )
        .unwrap();
        let isolated = lib.join("venvs").join("basalt").join("v0.8.0-cuda13");
        std::fs::create_dir_all(&isolated).unwrap();
        std::fs::copy(root.join("uv.lock"), isolated.join("uv.lock")).unwrap();
        std::fs::copy(root.join("pyproject.toml"), isolated.join("pyproject.toml")).unwrap();
        let Some((isolated_py, isolated_site)) = venv_copies(&py, &isolated.join(".venv")) else {
            eprintln!("python -m venv --copies is not available: the moved isolated environment test is skipped");
            return;
        };
        for (name, version) in DEPS {
            set_package(&isolated_site, name, version);
        }
        let build = crate::engine_build::installed_from(&root).expect("the fixture build is complete before the move");
        match serve_python_env(&build) {
            ServePythonEnv::Ready { python, packages } => {
                assert_eq!(python, isolated_py);
                assert_eq!(packages, 9);
            }
            other => panic!("the isolated environment must be ready before the move: {other:?}"),
        }

        let build_before = snapshot_tree(&root);
        let env_before = snapshot_tree(&isolated);
        let new_lib = t.path().join("new lib");
        let plan = plinth_runtime::plan_move_with(&lib, &new_lib, plinth_runtime::MoveOptions { force_copy: true, available_bytes: None }).unwrap();
        assert!(plan.dirs.iter().any(|dir| dir == "venvs"), "the move plan includes the isolated environment folder: {:?}", plan.dirs);
        let out = plinth_runtime::move_library(&plan, &plinth_runtime::NullMoveSink, &plinth_runtime::CancelToken::default()).unwrap();
        assert!(out.copied);
        assert!(out.left_behind.contains(&lib.join("venvs")), "the kept source is reported: {:?}", out.left_behind);

        // A cross-volume move keeps the source copy: both the old root and the new root must be complete byte for byte
        // before the old location is made unavailable.
        let new_root = new_lib.join("engines").join("basalt").join("v0.8.0-cuda13");
        let new_env = new_lib.join("venvs").join("basalt").join("v0.8.0-cuda13");
        assert_eq!(snapshot_tree(&root), build_before, "the old build stays complete at the old root");
        assert_eq!(snapshot_tree(&isolated), env_before, "the old environment stays complete at the old root");
        assert_eq!(snapshot_tree(&new_root), build_before, "the moved build is complete and matches its source bytes");
        assert_eq!(snapshot_tree(&new_env), env_before, "the moved environment is complete and matches its source bytes");
        let expected_py = new_env.join(".venv").join("Scripts").join("python.exe");
        assert!(isolated.join(".venv").join("Scripts").join("python.exe").is_file(), "the source interpreter is still present");
        assert!(expected_py.is_file(), "the moved interpreter is present before hiding the old location");

        // Temporarily rename only the fixture's old library location so it is inaccessible while its verified copy
        // remains intact; the moved build must select the interpreter at the new target rather than falling back.
        let old_unavailable = t.path().join("old lib unavailable");
        std::fs::rename(&lib, &old_unavailable).unwrap();
        assert!(!lib.exists(), "the old library location is unavailable");

        let moved = crate::engine_build::installed_from(&new_root).expect("the moved build still has its record");
        match serve_python_env(&moved) {
            ServePythonEnv::Ready { python, packages } => {
                assert_eq!(python, expected_py, "the selected interpreter is the moved isolated environment, not the shared Python");
                assert_eq!(packages, 9);
            }
            other => panic!("the moved isolated environment must satisfy uv.lock after the old location is unavailable: {other:?}"),
        }
        let dirs = crate::engine_build::dll_search_dirs(&moved);
        assert!(dirs.iter().any(|d| d == expected_py.parent().unwrap()), "the launch search path names the moved environment: {dirs:?}");
        assert!(!dirs.iter().any(|d| d.starts_with(&lib)), "the launch search path no longer points at the old library: {dirs:?}");
        assert!(crate::build_manifest::verify(&moved.root).is_ok(), "the downloaded build still matches its manifest after the move");
        assert!(!moved.root.join(".venv").exists(), "the move did not create a .venv inside the downloaded build");

        let out = Command::new(&expected_py).args(["-B", "-c", "import sys; print(sys.prefix)"]).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let prefix = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(prefix.to_ascii_lowercase().contains(&new_lib.to_string_lossy().to_ascii_lowercase()), "the moved interpreter reports its new prefix: {prefix}");
        assert!(!prefix.to_ascii_lowercase().contains(&lib.to_string_lossy().to_ascii_lowercase()), "the moved interpreter does not name the old location: {prefix}");

        std::fs::rename(&old_unavailable, &lib).unwrap();
        assert_eq!(snapshot_tree(&lib.join("venvs").join("basalt").join("v0.8.0-cuda13")), env_before, "the temporarily renamed source fixture is restored intact");

        // Without the moved environment the recorded bare Python is checked and reported as not ready (the recovery
        // message then names the new isolated folder), never silently treated as healthy.
        std::fs::remove_dir_all(new_lib.join("venvs")).unwrap();
        match serve_python_env(&moved) {
            ServePythonEnv::Problem { detail } => assert!(detail.contains("lacks ") || detail.contains("could not"), "{detail}"),
            other => panic!("without its moved environment the recorded bare Python must fail the lock check: {other:?}"),
        }
    }

    /// Author comment 7800837291: preparing an isolated environment must report every failure precisely instead of
    /// returning the folder as if the files were placed. Existing user files/environments are never overwritten or
    /// deleted, and a failed copy/creation leaves no half-prepared project files behind.
    #[test]
    fn prepare_isolated_env_reports_blocking_paths_and_copy_failures_without_touching_existing_files() {
        let t = tempfile::tempdir().unwrap();
        let lib = t.path().join("lib");
        let root = lib.join("engines").join("basalt").join("v0.8.0-cuda13");
        let build = build_at(&root, None, true);
        std::fs::write(root.join("pyproject.toml"), b"[project]\nname = \"basalt\"\n").unwrap();
        let recovery = lib.join("venvs").join("basalt").join("v0.8.0-cuda13");

        // 1. the intended recovery folder is a user's regular file: exact failure, file kept as it is.
        std::fs::create_dir_all(recovery.parent().unwrap()).unwrap();
        std::fs::write(&recovery, b"a user's own file, keep it").unwrap();
        let err = prepare_isolated_env(&build).expect_err("a regular file at the recovery folder is a failure, not a prepared folder");
        let text = err.to_string();
        assert!(text.contains(&recovery.display().to_string()) && text.contains("regular file") && text.contains("not a folder"), "{text}");
        assert_eq!(std::fs::read(&recovery).unwrap(), b"a user's own file, keep it");
        std::fs::remove_file(&recovery).unwrap();

        // 2. a parent entry that is a file makes create_dir_all fail: the error names the folder and the OS failure.
        std::fs::remove_dir(recovery.parent().unwrap()).unwrap();
        let parent_blocker = lib.join("venvs").join("basalt");
        std::fs::write(&parent_blocker, b"blocking parent").unwrap();
        let err = prepare_isolated_env(&build).expect_err("a failed directory creation is not success");
        let text = err.to_string();
        assert!(text.contains("could not create") && text.contains(&recovery.display().to_string()), "{text}");
        assert_eq!(std::fs::read(&parent_blocker).unwrap(), b"blocking parent");
        std::fs::remove_file(&parent_blocker).unwrap();

        // 3. a destination that is a directory where a project file belongs cannot be copied onto: precise failure and
        //    the existing directory/content are untouched.
        std::fs::create_dir_all(recovery.join("uv.lock")).unwrap();
        std::fs::write(recovery.join("uv.lock").join("keep.txt"), b"keep").unwrap();
        let err = prepare_isolated_env(&build).expect_err("an unusable destination is reported, not silently skipped");
        let text = err.to_string();
        assert!(text.contains(&recovery.join("uv.lock").display().to_string()) && text.contains("not a regular file"), "{text}");
        assert_eq!(std::fs::read(recovery.join("uv.lock").join("keep.txt")).unwrap(), b"keep");
        std::fs::remove_dir_all(recovery.join("uv.lock")).unwrap();

        // 4. a missing project file is reported before anything is copied, so no half-prepared folder is left behind.
        std::fs::remove_file(root.join("pyproject.toml")).unwrap();
        let err = prepare_isolated_env(&build).expect_err("a missing project file is a preparation failure");
        let text = err.to_string();
        assert!(text.contains("pyproject.toml") && text.contains(&root.join("pyproject.toml").display().to_string()), "{text}");
        assert!(!recovery.join("uv.lock").exists(), "nothing was copied before the missing file was noticed");

        // 5. a fresh preparation copies both files, and an existing destination file is never overwritten.
        std::fs::write(root.join("pyproject.toml"), b"[project]\nname = \"basalt\"\n").unwrap();
        let dir = prepare_isolated_env(&build).expect("a fresh folder is prepared");
        assert_eq!(dir, recovery);
        assert_eq!(std::fs::read(recovery.join("uv.lock")).unwrap(), uv_lock_text().as_bytes());
        assert_eq!(std::fs::read(recovery.join("pyproject.toml")).unwrap(), b"[project]\nname = \"basalt\"\n");
        std::fs::write(recovery.join("uv.lock"), b"user edited lock").unwrap();
        let dir = prepare_isolated_env(&build).expect("an existing prepared folder is accepted without overwriting");
        assert_eq!(dir, recovery);
        assert_eq!(std::fs::read(recovery.join("uv.lock")).unwrap(), b"user edited lock", "an existing project file is preserved");
    }
}

/// Issue #279 review: a conversion step's digest is of its file's own bytes, so a checkout whose files end in CRLF and one
/// whose files end in LF are two identities of the same code. That is deliberate and pinned here: a pack stamped by a
/// released build carries the digest of the checkout that build was made from, and normalising line endings now would make
/// every such pack stale without a line of conversion code having changed.
#[cfg(test)]
mod source_digest_is_of_the_real_bytes {
    use super::source_digest;

    #[test]
    fn line_endings_are_part_of_the_digest() {
        assert_ne!(source_digest("a\r\nb"), source_digest("a\nb"));
        assert_eq!(source_digest("a\r\nb"), plinth_core::hash::sha256_bytes(b"a\r\nb"));
        assert_eq!(source_digest("a\nb"), plinth_core::hash::sha256_bytes(b"a\nb"));
    }

    #[test]
    fn the_tests_of_a_file_are_not_part_of_its_digest() {
        let code = "fn main() {}\n";
        let with_tests = format!("{code}\n#[cfg(test)]\nmod tests {{}}\n");
        assert_eq!(source_digest(&with_tests), plinth_core::hash::sha256_bytes(code.as_bytes()));
    }

    /// The three files a pack's identity names, read from disk exactly as this build compiled them.
    #[test]
    fn the_reader_and_the_two_steps_are_digested_from_their_own_bytes() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
        for (path, digest) in [
            (format!("{dir}/gguf.rs"), crate::gguf::code_digest()),
            (format!("{dir}/basalt/requant.rs"), super::requant::code_digest()),
            (format!("{dir}/basalt/mtp.rs"), super::mtp::code_digest()),
        ] {
            let on_disk = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
            assert_eq!(digest, source_digest(&on_disk), "{path}");
        }
    }
}
