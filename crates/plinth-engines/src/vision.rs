//! Vision projector (`mmproj`) pairing.
//!
//! A multimodal GGUF model is two files: the language model and a projector that turns images into
//! tokens. Repositories ship the projector next to the model as `mmproj-*.gguf`.
//!
//! * **Automatic:** a projector in the same folder as the model is used, else the one shared at the
//!   repository revision's root (a repository publishes one `mmproj` for the quantisation folders below
//!   it). With several, the preference is f16, then bf16, then q8_0, then the first by name.
//! * **Override** ([`MmprojChoice::File`]): any projector file, for example one shared by several
//!   fine-tunes of the same base model.
//! * **Off** ([`MmprojChoice::Off`]): the model runs as a text model.
//!
//! What an engine does with the projector differs (see [`VisionRoute`]):
//!
//! * **llama.cpp** takes the file itself, `--mmproj <file>` (its adapter adds it to the command line).
//! * **Strata's GGUF route** and **PolyStrata** never see the projector: a separate reader program
//!   (`strata-vision.exe`, [`READER_EXE`]) owns it, and the control server writes both files into the `"vision"`
//!   section of the run config ([`crate::control::VisionSection`]). Strata's `strata.exe` is then told only that images
//!   are allowed (a bare `--vision`); `strata-poly.exe` is told nothing at all.
//! * **Basalt** reads images from its own converted pack, not from a projector next to the model file.
//!
//! [`reader_decision`] is the one answer the plan describes and the launch carries out.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::gguf;
use crate::types::{EngineId, MmprojChoice};

/// Where the projector of a launch came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VisionSource {
    /// Found in the model's own folder.
    Folder,
    /// Chosen by the user (a file anywhere in the library).
    Override,
    /// The user turned vision off.
    Off,
    /// There is none.
    None,
}

/// The projector decision for one launch.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Vision {
    pub file: Option<PathBuf>,
    pub source: VisionSource,
    /// Plain-language problems: an override that is missing or not a GGUF file, a projector that is unreadable.
    pub warnings: Vec<String>,
}

impl Vision {
    pub fn is_on(&self) -> bool {
        self.file.is_some()
    }
}

/// `mmproj-F16.gguf`, `Model-mmproj-f16.gguf`, `...-vision-f16.gguf`: a `.gguf` whose name is one of the
/// spellings [`plinth_core::projector::is_projector`] reads (the same rule the repository listing uses, so a
/// projector the app offers to fetch is the one it pairs here).
pub fn is_mmproj_file(name: &str) -> bool {
    plinth_core::projector::is_projector(name)
}

fn preference(name: &str) -> u8 {
    let n = name.to_ascii_lowercase();
    // `bf16` contains `f16`, so it is tested first
    if n.contains("bf16") {
        1
    } else if n.contains("f16") {
        0
    } else if n.contains("q8_0") {
        2
    } else {
        3
    }
}

/// The projector in the same folder as `model_first`, if any. Never looks anywhere else.
///
/// The candidates are the files whose name says `mmproj` (in any spelling) and, since a projector can be
/// named after the vision tower instead (`...-vision-f16.gguf`), a file that proves it with its own header:
/// a weights file of a vision model carries that name too, and pairing it would hand llama.cpp the weights
/// as `--mmproj`.
pub fn sibling_mmproj(model_first: &Path) -> Option<PathBuf> {
    mmproj_in(model_first.parent()?)
}

/// The projector in `dir`, with the preference automatic pairing uses. Only a direct child is read: a
/// repository's shared projector sits at the revision root, never in a quantisation folder it does not belong to.
fn mmproj_in(dir: &Path) -> Option<PathBuf> {
    let mut found: Vec<(u8, String, PathBuf)> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            is_mmproj_file(&name).then(|| (preference(&name), name.to_ascii_lowercase(), e.path()))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, _, p)| p).find(|p| {
        let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        plinth_core::projector::is_named_mmproj(name) || is_projector_header(p)
    })
}

/// The folder every quantisation of one repository revision shares: the revision component of a library path
/// (`<root>/models/<owner>/<repo>/<revision>/...`), else the nearest ancestor that carries the model settings
/// file (`plinth.model.json`, for a model kept outside `<library>/models`). A path outside such a tree answers
/// `None`, so a projector from an unrelated folder is never paired.
pub fn revision_root(model_first: &Path) -> Option<PathBuf> {
    let parts: Vec<_> = model_first.components().collect();
    // A library path names the revision itself: <root>/models/<owner>/<repo>/<revision>/... . This is read
    // before the settings file because the settings of a model in a quantization folder are saved in that
    // folder (the deepest existing one), not at the revision root.
    if let Some(models) = parts.iter().rposition(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case("models")) {
        let revision = models + 3;
        if parts.len() > revision {
            let root: PathBuf = parts[..=revision].iter().fold(PathBuf::new(), |p, c| p.join(c.as_os_str()));
            if root.is_dir() {
                return Some(root);
            }
        }
    }
    // A model kept outside <library>/models (an import in place) is marked by the settings file the library
    // writes beside the model set; that folder is the nearest shared one.
    let dir = model_first.parent()?;
    let mut ancestor = Some(dir);
    while let Some(d) = ancestor {
        if d.join(crate::modelmeta::FILE_NAME).is_file() {
            return Some(d.to_path_buf());
        }
        ancestor = d.parent();
    }
    None
}

/// The projector automatic pairing uses: one beside the model, else the one shared at the revision root. The
/// same revision only, never a sibling revision or another repository, and never a network fetch.
pub fn auto_mmproj(model_first: &Path) -> Option<PathBuf> {
    if let Some(p) = sibling_mmproj(model_first) {
        return Some(p);
    }
    let dir = model_first.parent()?;
    let root = revision_root(model_first)?;
    (root != dir).then(|| mmproj_in(&root)).flatten()
}

/// `general.architecture` of a projector file, llama.cpp's `clip`. Read from the header only.
fn is_projector_header(p: &Path) -> bool {
    gguf::read_facts(p).ok().and_then(|f| f.architecture).is_some_and(|a| a.eq_ignore_ascii_case("clip"))
}

/// Decides the projector for a launch of `model_first` with the user's choice (`None` = automatic).
/// Reads only the header of the chosen file, to be sure it is a GGUF file.
pub fn resolve(model_first: &Path, choice: Option<&MmprojChoice>) -> Vision {
    let check = |p: &Path, source: VisionSource, what: &str| -> Vision {
        if !p.is_file() {
            return Vision { file: None, source: VisionSource::None, warnings: vec![format!("The vision projector {what} {} does not exist; the model runs without image input.", p.display())] };
        }
        match gguf::read_facts(p) {
            Ok(_) => Vision { file: Some(p.to_path_buf()), source, warnings: vec![] },
            Err(e) => Vision { file: None, source: VisionSource::None, warnings: vec![format!("The vision projector {what} {} cannot be read ({e}); the model runs without image input.", p.display())] },
        }
    };
    match choice {
        Some(MmprojChoice::Off) => Vision { file: None, source: VisionSource::Off, warnings: vec![] },
        Some(MmprojChoice::File(p)) => check(p, VisionSource::Override, "you chose"),
        None => match auto_mmproj(model_first) {
            Some(p) => check(&p, VisionSource::Folder, "next to the model or shared at the repository revision"),
            None => Vision { file: None, source: VisionSource::None, warnings: vec![] },
        },
    }
}

/// The program that reads a projector for the Strata-family engines. It ships next to the engine's own executables
/// (`strata.exe`, `strata-q4-lite.exe`, `strata-poly.exe`) in both packages.
pub const READER_EXE: &str = "strata-vision.exe";

/// [`READER_EXE`] in an engine folder, or `None` when that folder has no reader. The Windows name comes first, then the
/// bare name, so a package built elsewhere is found too.
pub fn reader_exe(engine_dir: &Path) -> Option<PathBuf> {
    [READER_EXE, "strata-vision"].into_iter().map(|n| engine_dir.join(n)).find(|p| p.is_file())
}

/// How an engine is given a projector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisionRoute {
    /// The engine takes the projector file itself (`--mmproj <file>`, llama.cpp).
    EngineArgument,
    /// A separate reader program reads the projector and hands the engine embeddings, through the run config's `"vision"`
    /// section; the engine itself is told nothing, or only that images are allowed.
    Reader,
    /// The engine reads images from its own converted pack, not from a projector next to the model file.
    Pack,
}

/// The model files' vision route, from the file itself: a native `.strata`/`.basalt` pack reads pictures
/// through the engine (its own picture companion, or the tower converted into the pack, see [`VisionRoute`]),
/// GGUF weights need a projector beside them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisionKind {
    /// GGUF weights: pictures need an `mmproj-*.gguf` (this folder's or the user's chosen one).
    Projector,
    /// A native pack: pictures come from the engine itself, and a missing `mmproj` is never a problem.
    NativePack,
}

/// What a native pack's own files say about pictures — the fact the start configures the engine from, and the one the
/// screens word. A pack is never called a vision pack because of its extension (issue #282): the tower is read from the
/// pack's own section table (`.basalt`, `basalt::pack_meta::vision_tower`) or from the picture companion beside it
/// (`.strata`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackVision {
    /// The pack carries the tower: a start asks the engine for pictures.
    Tower,
    /// The pack's own files were read and carry no tower: a start asks for text only.
    NoTower,
    /// The pack's own files could not be read, so nothing is known — and nothing is assumed.
    Unknown,
}

/// Whether a start of a native pack asks the engine for pictures: what the pack's own files say, with the user's own
/// choice on top of it. The three answers are kept apart:
///
/// * the user turned pictures off — that wins over everything, and it is a choice, not a missing tower;
/// * the user asked for pictures themselves (a projector file chosen by hand) — that is a manual attempt, and it wins
///   over what the pack's files say, because the person asked for it;
/// * otherwise the pack's own files decide, and a pack whose files could not be read asks for nothing.
pub fn pack_vision_requested(tower: PackVision, choice: Option<&MmprojChoice>) -> bool {
    match choice {
        Some(MmprojChoice::Off) => false,
        Some(MmprojChoice::File(_)) => true,
        None => tower == PackVision::Tower,
    }
}

/// What a model can do with pictures, from the facts a launch uses: whether the metadata says the model
/// understands images, whether a projector is there for it, and whether the engine supplies vision itself.
///
/// This is the one answer the model card, the library row and the prepare page show (issue #73), so the label
/// on screen and the launch agree: `vision` is the capability, `projector_missing` is the warning case.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MultimodalState {
    /// What a start of this model asks the engine for: pictures, or text only. For GGUF weights it is the header's own
    /// declaration (or the pairing that found a projector); for a native pack it is [`pack_vision_requested`] — the
    /// pack's own files with the user's choice on top. It is a request, never a proof: what the running engine says it
    /// can read is [`crate::modality::InputModalities`], read from this run's own `/v1/models`.
    pub understands_images: bool,
    /// The user turned vision off for this model: it runs text-only on purpose, so no warning fires.
    pub turned_off: bool,
    /// The local files hold a projector for this model (`mmproj-*.gguf` beside it, or the user's chosen one).
    pub projector_present: bool,
    /// The repository this model comes from ships a projector, so it can be fetched (a Hub model whose repo
    /// lists no `mmproj` has nothing to fetch; its vision is simply not available as a separate file).
    pub projector_fetchable: bool,
    /// How this model's pictures reach the engine.
    pub kind: VisionKind,
    /// The projector file the launch would use, when there is one.
    pub projector: Option<PathBuf>,
    /// What a native pack's own files say about the tower (`None` for a model that is not a native pack). The three
    /// answers are kept apart on purpose: a pack with no tower, a pack whose files could not be read, and a pack the
    /// user turned pictures off for are three different sentences on screen (issue #282).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pack_vision: Option<PackVision>,
}

impl MultimodalState {
    /// Whether images silently fail today: a vision model on GGUF weights whose files hold no projector.
    /// A native pack never warns (its engine supplies vision), and neither does a model the user turned
    /// vision off for — that choice makes it text-only on purpose.
    pub fn projector_missing(&self) -> bool {
        self.understands_images && !self.turned_off && self.kind == VisionKind::Projector && !self.projector_present
    }

    /// Whether the missing projector is one the model's repository ships: the card's "not downloaded yet"
    /// case, which has something to offer (fetch it) instead of claiming the repository has none.
    pub fn projector_can_be_fetched(&self) -> bool {
        self.projector_missing() && self.projector_fetchable
    }

    /// The plain label of the state: "text + images", "text only", or one of the two missing-projector
    /// cases: `vision_projector_available` when the repository ships the projector and it is only not here yet
    /// ([`MultimodalState::projector_can_be_fetched`]), `vision_without_projector` when the repository has none
    /// at all. The screen words the two differently (js/visionstate.js mirrors this), so it never claims a file
    /// is missing that the repository publishes.
    ///
    /// A native pack whose own files could not be read says `native_pack_unknown`: that is not "text only", it is
    /// nothing known, and the screens word it as such instead of calling a pack blind that nobody has read (issue #282).
    pub fn label(&self) -> &'static str {
        if self.projector_missing() {
            if self.projector_fetchable {
                "vision_projector_available"
            } else {
                "vision_without_projector"
            }
        } else if self.understands_images {
            "text_vision"
        } else if self.pack_vision == Some(PackVision::Unknown) {
            "native_pack_unknown"
        } else {
            "text"
        }
    }
}

/// GGUF architectures that read pictures with a projector beside them. The list is llama.cpp's own vision
/// architectures (the pinned build's `llama-archs.json` in `plinth-hub`, minus the projector's own `clip`):
/// a model of one of these architectures is a vision model even when its header says nothing about it.
const VISION_ARCHITECTURES: &[&str] = &[
    "chatglm", "cogvlm", "gemma3", "gemma3n", "glm4", "glm4moe", "hunyuan_vl", "llama4", "minicpm", "minicpm3",
    "minicpm5_moe", "mistral3", "qwen2vl", "qwen3vl", "qwen3vlmoe",
];

/// Whether a GGUF architecture is a vision architecture (one that reads pictures through a projector).
pub fn is_vision_architecture(architecture: &str) -> bool {
    VISION_ARCHITECTURES.iter().any(|a| a.eq_ignore_ascii_case(architecture))
}

/// What a native pack's own files say about its vision tower: the `.basalt` section table Basalt reads
/// ([`crate::basalt::pack_meta::vision_tower`]), the picture companion beside a `.strata` pack, or the vision
/// component inside a `.ninfer` pack. A file whose extension says `.strata`/`.basalt`/`.ninfer` and nothing else
/// answers [`PackVision::Unknown`] — the extension says which reader to use, never that the pack can see.
pub fn pack_vision_of(pack: &Path) -> PackVision {
    let name = pack.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
    if name.ends_with(".basalt") {
        return match crate::basalt::pack_meta::vision_tower(pack) {
            crate::basalt::pack_meta::VisionTower::Tower { .. } => PackVision::Tower,
            crate::basalt::pack_meta::VisionTower::NoTower => PackVision::NoTower,
            crate::basalt::pack_meta::VisionTower::Unknown => PackVision::Unknown,
        };
    }
    if name.ends_with(".ninfer") {
        if !pack.is_file() {
            return PackVision::Unknown;
        }
        return match crate::ninfer::model_files(pack) {
            Ok(model) => if crate::ninfer::model_components(&model).0 { PackVision::Tower } else { PackVision::NoTower },
            Err(_) => PackVision::Unknown,
        };
    }
    if !name.ends_with(".strata") {
        return PackVision::Unknown;
    }
    // A file that is not there is not a pack whose pictures were looked for: nothing is known about it.
    if !pack.is_file() {
        return PackVision::Unknown;
    }
    // A Strata pack reads pictures from a companion pack beside it (`Qwen4-35B-A3B-Vision.strata`, or any pack of the
    // package whose role is the picture file). A folder that cannot be read says nothing.
    let Some(dir) = pack.parent() else { return PackVision::Unknown };
    let Ok(entries) = std::fs::read_dir(dir) else { return PackVision::Unknown };
    let companion = entries.flatten().any(|e| {
        let p = e.path();
        p.is_file() && p != pack && plinth_core::native::is_pack(&p.to_string_lossy()) && plinth_core::native::pack_role(&p.to_string_lossy()) == plinth_core::native::PackRole::Vision
    });
    if companion { PackVision::Tower } else { PackVision::NoTower }
}

/// The multimodal state of the model file at `model_first`, for a launch with the user's choice (`None` =
/// automatic, the sibling projector). The same pairing [`resolve`] makes for the launch, plus the capability
/// the header and the file name declare.
///
/// A native pack is never answered from its extension (issue #282): its own files are read — the `.basalt` section
/// table, the picture companion beside a `.strata` pack, or the vision component of a `.ninfer` pack — and the
/// user's own choice is applied on top
/// ([`pack_vision_requested`]), so "the pack has no tower", "the pack could not be read" and "the user turned
/// pictures off" stay three different answers.
pub fn multimodal_state(model_first: &Path, choice: Option<&MmprojChoice>) -> MultimodalState {
    let name = model_first.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_ascii_lowercase();
    if name.ends_with(".strata") || name.ends_with(".basalt") || name.ends_with(".ninfer") {
        let tower = pack_vision_of(model_first);
        return MultimodalState {
            understands_images: pack_vision_requested(tower, choice),
            turned_off: matches!(choice, Some(MmprojChoice::Off)),
            projector_present: false,
            projector_fetchable: false,
            kind: VisionKind::NativePack,
            projector: None,
            pack_vision: Some(tower),
        };
    }
    let declared = gguf::read_facts(model_first).map(|f| {
        f.declares_vision || f.architecture.as_deref().is_some_and(is_vision_architecture)
    }).unwrap_or(false);
    let pairing = resolve(model_first, choice);
    MultimodalState {
        understands_images: declared || pairing.file.is_some(),
        turned_off: pairing.source == VisionSource::Off,
        projector_present: pairing.file.is_some(),
        projector_fetchable: false,
        kind: VisionKind::Projector,
        projector: pairing.file,
        pack_vision: None,
    }
}

/// The multimodal state of a model from what its repository declares. Two facts, kept apart on purpose:
/// whether the repository ships a projector at all (`repository_has_projector`, the fetchable fact the
/// card and the prepare screen's offer read) and whether this model's files are local already (`files_local`,
/// which makes the projector present). The two answers a card can give are therefore different: a repository
/// that ships no projector understands images on paper and has nothing to fetch, while one that ships a
/// projector the user has not downloaded yet can offer it ([`MultimodalState::label`] words them apart).
pub fn multimodal_state_declared(pipeline_tag: Option<&str>, repository_has_projector: bool, files_local: bool) -> MultimodalState {
    MultimodalState {
        understands_images: pipeline_tag == Some("image-text-to-text") || repository_has_projector,
        turned_off: false,
        projector_present: files_local && repository_has_projector,
        projector_fetchable: repository_has_projector,
        kind: VisionKind::Projector,
        projector: None,
        pack_vision: None,
    }
}

/// The route the engine with this id takes.
pub fn route_of(engine: EngineId) -> VisionRoute {
    match engine {
        EngineId::LlamaCpp => VisionRoute::EngineArgument,
        // NInfer switches on the vision tower built into the .ninfer artifact with its own `--vision` flag.
        EngineId::Ninfer => VisionRoute::Pack,
        EngineId::Strata | EngineId::Polystrata | EngineId::Kvmem => VisionRoute::Reader,
        EngineId::Basalt => VisionRoute::Pack,
    }
}

/// What one start does with the model's pictures: the decision the plan describes in a sentence and the launch carries out
/// (the reader's files in the run config, and the engine's own argument where it has one).
#[derive(Debug, Clone, PartialEq)]
pub enum VisionDecision {
    /// Images are on: `reader` reads `projector` and the engine is handed the embeddings. The reader runs on the CPU
    /// unless the engine's section says otherwise (`"gpu": true`, the reader's own `--gpu`), so it takes no video memory in the
    /// CPU case and its own video memory in the GPU case (the model's figures count neither).
    On { projector: PathBuf, reader: PathBuf },
    /// Images are on and the engine opens the model's own picture file itself (Strata's native pack route: `--vision
    /// <Vision.strata>`). No reader program and no run config section take part: `reader` is `None`, and nothing is written
    /// into the run config. `engine` is the build's version, a label for the plan's sentence; `evidence` is why Plinth believes the engine
    /// reads pictures (the build's own fact, [`crate::caps::sentence_of`]), and it is the reason, never the version.
    InEngine { file: PathBuf, engine: String, evidence: String },
    /// Images are off, and this says why in words a person can read.
    Off(String),
}

impl VisionDecision {
    pub fn is_on(&self) -> bool {
        matches!(self, VisionDecision::On { .. } | VisionDecision::InEngine { .. })
    }

    pub fn projector(&self) -> Option<&Path> {
        match self {
            VisionDecision::On { projector, .. } => Some(projector),
            VisionDecision::InEngine { file, .. } => Some(file),
            VisionDecision::Off(_) => None,
        }
    }

    /// The separate reader program, when this route has one: `None` for an engine that opens the picture file itself.
    pub fn reader(&self) -> Option<&Path> {
        match self {
            VisionDecision::On { reader, .. } => Some(reader),
            VisionDecision::InEngine { .. } | VisionDecision::Off(_) => None,
        }
    }

    /// The plan's one line about pictures: that they are on and who reads them, or that they are off and why. The engine that reads
    /// pictures itself has no separate reader program, so `reader_on_gpu` is only about the reader route (Strata's GGUF route's
    /// two parameters choices, issue #377; the other reader route, PolyStrata, always says the CPU).
    pub fn sentence(&self) -> String {
        self.sentence_with(false)
    }

    /// [`VisionDecision::sentence`] for a person who put the external picture reader on the card. The reader's memory is its own
    /// either way: on the CPU it is ordinary RAM, on the card it is the card's video memory, which the model's figures do not count.
    pub fn sentence_with(&self, reader_on_gpu: bool) -> String {
        match self {
            VisionDecision::On { projector, reader } if reader_on_gpu => format!(
                "Images are on: {} reads the vision projector {} on the card (its own video memory, which the model's figures do not include) and the engine is handed the picture embeddings.",
                file_name(reader),
                projector.display()
            ),
            VisionDecision::On { projector, reader } => format!(
                "Images are on: {} reads the vision projector {} on the CPU (no video memory) and the engine is handed the picture embeddings.",
                file_name(reader),
                projector.display()
            ),
            VisionDecision::InEngine { file, engine, evidence } => format!(
                "Images requested: Plinth asks engine {engine} to read the pack's picture file {} directly (--vision <file>), with no separate reader program and no run config section. Capability evidence: {evidence}.",
                file.display()
            ),
            VisionDecision::Off(why) => format!("Images are off: {why}."),
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().and_then(|n| n.to_str()).unwrap_or("the picture reader").to_string()
}

/// The decision for an engine whose route is [`VisionRoute::Reader`]: `v` is the pairing Plinth made ([`resolve`]), `reader`
/// the reader program in the engine's folder ([`reader_exe`]), and `build_key` the family build name the control server has
/// to be told through the run config's `model_name` when `needs_build_key` says it keeps `--vision` no other way (Strata's GGUF
/// route: the flag is dropped for a name it cannot place; PolyStrata asks for no name, so it passes `None` and `false`). Which
/// engines need it is [`crate::strata::caps_shim::gguf_vision_needs_family_name`]'s answer, never a comparison here.
pub fn reader_decision(v: &Vision, reader: Option<PathBuf>, build_key: Option<&str>, needs_build_key: bool) -> VisionDecision {
    let off = |why: &str| VisionDecision::Off(why.to_string());
    let Some(projector) = v.file.clone() else {
        // a chosen projector that is missing or unreadable leaves a warning (its `source` is no longer the override then)
        return VisionDecision::Off(if !v.warnings.is_empty() {
            "the vision projector you chose cannot be used".into()
        } else if v.source == VisionSource::Off {
            "you turned images off for this model".into()
        } else {
            "no vision projector (mmproj) is next to this model, so there is nothing for the picture reader to read".into()
        });
    };
    let Some(reader) = reader else { return off("the engine folder has no strata-vision.exe, the program that reads the projector") };
    if needs_build_key && build_key.is_none() {
        return off("the control server keeps pictures for a model name it knows (qwen4-35b-a3b-ud-q4_k_xl, -ud-iq4_xs or -ud-iq3_xxs) and silently drops image support for any other, and this file's name does not say which build it is");
    }
    VisionDecision::On { projector, reader }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::testutil::Builder;

    fn gguf_file(dir: &Path, name: &str, arch: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, Builder::new().str("general.architecture", arch).tensor("t").build()).unwrap();
        p
    }

    #[test]
    fn names() {
        for n in ["mmproj-F16.gguf", "Model-mmproj-f16.GGUF", "MMPROJ-model.gguf", "mm_proj-F16.gguf", "mm-proj-F16.gguf", "Qwen2.5-VL-7B-vision-projector.gguf", "Qwen3.8-27B-Uncensored-vision-f16.gguf"] {
            assert!(is_mmproj_file(n), "{n}");
        }
        for n in ["model-Q4_K_M.gguf", "mmproj.txt", "mmproj-F16.gguf.part", "Granite-Vision-3.3-2B-BE-F16.gguf", "qwen4-35b-a3b-Vision-Q4_K_XL.gguf"] {
            assert!(!is_mmproj_file(n), "{n}");
        }
        // the rule is the repository listing's: a projector offered for download is paired here as well
        for n in ["mmproj-BF16.gguf", "model-vision-f16.gguf"] {
            assert_eq!(is_mmproj_file(n), plinth_core::projector::is_projector(n), "{n}");
        }
    }

    /// A GGUF whose header declares vision (a `<arch>.vision.*` key) is a vision model, and with no projector
    /// beside it the state warns — the case the card must show instead of silently running text-only (#73).
    #[test]
    fn a_vision_model_without_a_projector_warns() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("vision-Q4_K_M.gguf");
        std::fs::write(&p, Builder::new().str("general.architecture", "qwen3").u32("qwen3.vision.block_count", 12).tensor("t").build()).unwrap();
        let state = multimodal_state(&p, None);
        assert!(state.understands_images, "{state:?}");
        assert!(!state.projector_present && state.projector.is_none());
        assert_eq!(state.kind, VisionKind::Projector);
        assert!(state.projector_missing(), "{state:?}");
        assert_eq!(state.label(), "vision_without_projector");
        // the projector beside it clears the warning
        gguf_file(d.path(), "mmproj-F16.gguf", "clip");
        let state = multimodal_state(&p, None);
        assert!(state.understands_images && state.projector_present && !state.projector_missing(), "{state:?}");
        assert_eq!(state.label(), "text_vision");
        // turning vision off is a choice, not a missing file: no warning
        let state = multimodal_state(&p, Some(&MmprojChoice::Off));
        assert!(!state.projector_present && !state.projector_missing(), "{state:?}");
    }

    /// A vision architecture needs no header declaration, and a plain text architecture never warns.
    #[test]
    fn a_vision_architecture_warns_without_a_projector_and_a_text_one_does_not() {
        let d = tempfile::tempdir().unwrap();
        let vl = gguf_file(d.path(), "vl.gguf", "qwen3vl");
        let state = multimodal_state(&vl, None);
        assert!(state.understands_images && state.projector_missing(), "{state:?}");
        let text = gguf_file(d.path(), "text.gguf", "llama");
        let state = multimodal_state(&text, None);
        assert!(!state.understands_images && !state.projector_missing(), "{state:?}");
        assert_eq!(state.label(), "text");
        assert!(is_vision_architecture("Qwen3VL") && !is_vision_architecture("llama"));
    }

    /// A native pack is never a vision pack because of its extension (issue #282): a `.basalt` pack answers from its
    /// own section table, a `.strata` pack from the picture companion beside it, and a pack nobody can read says so.
    #[test]
    fn a_native_pack_answers_from_its_own_files_never_from_its_extension() {
        let d = tempfile::tempdir().unwrap();
        // a `.strata` pack with no picture companion beside it: text only, and it never warns about a projector
        let plain = d.path().join("Qwen4-35B-A3B-Compact-abliterated.strata");
        std::fs::write(&plain, b"pack").unwrap();
        let state = multimodal_state(&plain, None);
        assert!(!state.understands_images, "{state:?}");
        assert_eq!(state.pack_vision, Some(PackVision::NoTower));
        assert_eq!(state.kind, VisionKind::NativePack);
        assert!(!state.projector_missing(), "{state:?}");
        assert_eq!(state.label(), "text");

        // the picture companion beside it is the fact: the engine reads it itself, so no projector is ever missing
        std::fs::write(d.path().join(plinth_core::native::VISION_PACK), b"pictures").unwrap();
        let state = multimodal_state(&plain, None);
        assert!(state.understands_images && state.pack_vision == Some(PackVision::Tower), "{state:?}");
        assert!(!state.projector_missing(), "{state:?}");
        assert_eq!(state.label(), "text_vision");

        // the user's own choice is applied on top: off wins, and it is a choice rather than a missing tower
        let off = multimodal_state(&plain, Some(&MmprojChoice::Off));
        assert!(!off.understands_images && off.turned_off && off.pack_vision == Some(PackVision::Tower), "{off:?}");
        // a projector chosen by hand is a manual attempt: it asks for pictures whatever the pack says
        let asked = multimodal_state(&plain, Some(&MmprojChoice::File(d.path().join("mmproj-F16.gguf"))));
        assert!(asked.understands_images && !asked.turned_off, "{asked:?}");

        // a file that is not there at all: nothing is known, and nothing is assumed
        let gone = multimodal_state(&d.path().join("not-here.strata"), None);
        assert_eq!(gone.pack_vision, Some(PackVision::Unknown));
        assert!(!gone.understands_images && !gone.turned_off, "{gone:?}");
        assert_eq!(gone.label(), "native_pack_unknown", "unknown is never called text only");
    }

    /// A `.ninfer` pack states vision in its own JSON header: with the vision component it reads pictures, without
    /// it the pack is text only, and the user's Off choice still wins. A file that is not a NInfer header is unknown.
    #[test]
    fn a_ninfer_pack_answers_from_its_own_header_vision_component() {
        let d = tempfile::tempdir().unwrap();
        let tower = d.path().join("vision.ninfer");
        write_ninfer(&tower, true);
        let state = multimodal_state(&tower, None);
        assert!(state.understands_images && !state.turned_off, "{state:?}");
        assert_eq!(state.kind, VisionKind::NativePack);
        assert_eq!(state.pack_vision, Some(PackVision::Tower));
        assert!(!state.projector_missing(), "{state:?}");
        assert_eq!(state.label(), "text_vision");

        let text = d.path().join("text.ninfer");
        write_ninfer(&text, false);
        let state = multimodal_state(&text, None);
        assert!(!state.understands_images && state.pack_vision == Some(PackVision::NoTower), "{state:?}");
        assert_eq!(state.label(), "text");

        let off = multimodal_state(&tower, Some(&MmprojChoice::Off));
        assert!(!off.understands_images && off.turned_off && off.pack_vision == Some(PackVision::Tower), "{off:?}");

        let junk = d.path().join("junk.ninfer");
        std::fs::write(&junk, b"not a NInfer header").unwrap();
        let state = multimodal_state(&junk, None);
        assert!(!state.understands_images && state.pack_vision == Some(PackVision::Unknown), "{state:?}");
        assert_eq!(state.label(), "native_pack_unknown");
    }

    /// A minimal valid NInfer v3 entry with one byte of payload and the requested vision component.
    fn write_ninfer(path: &Path, vision: bool) {
        let header = if vision {
            serde_json::json!({
                "components": {"text": {"config": {"model_type": "test"}}, "vision": {"config": {}}},
                "objects": [{"id": "weights", "kind": "resource", "encoding": "raw", "offset": 0, "bytes": 1}],
                "bindings": {}, "uses": [], "files": [{"path": null, "payload_bytes": 1}]
            })
        } else {
            serde_json::json!({
                "components": {"text": {"config": {"model_type": "test"}}},
                "objects": [{"id": "weights", "kind": "resource", "encoding": "raw", "offset": 0, "bytes": 1}],
                "bindings": {}, "uses": [], "files": [{"path": null, "payload_bytes": 1}]
            })
        };
        let body = serde_json::to_vec(&header).unwrap();
        let mut bytes = vec![0u8; 32];
        bytes[..8].copy_from_slice(b"NINFER\0\x03");
        bytes[8..16].copy_from_slice(&(body.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&body);
        bytes.resize(4097, 0);
        std::fs::write(path, bytes).unwrap();
    }

    /// A `.basalt` pack answers from its own section table (issue #282): the tower, no tower, and a file that is not
    /// a readable pack are three different answers.
    #[test]
    fn a_basalt_pack_answers_from_its_own_section_table() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("Qwen4-35B-A3B-abliterated-NVFP4.basalt");
        write_basalt(&pack, &[("experts", vec![1u8; 8]), (crate::basalt::pack_meta::VISION_SECTION, vec![2u8; 64])]);
        let state = multimodal_state(&pack, None);
        assert!(state.understands_images && state.pack_vision == Some(PackVision::Tower), "{state:?}");
        assert_eq!(state.kind, VisionKind::NativePack);

        let text = d.path().join("text.basalt");
        write_basalt(&text, &[("experts", vec![1u8; 8])]);
        let state = multimodal_state(&text, None);
        assert!(!state.understands_images && state.pack_vision == Some(PackVision::NoTower), "{state:?}");
        assert_eq!(state.label(), "text");

        // the extension alone says nothing: a file that is not a readable v2 pack is unknown, never "on"
        let junk = d.path().join("junk.basalt");
        std::fs::write(&junk, b"not a pack at all").unwrap();
        let state = multimodal_state(&junk, None);
        assert!(!state.understands_images && state.pack_vision == Some(PackVision::Unknown), "{state:?}");
        assert_eq!(state.label(), "native_pack_unknown");
        // ... unless the person asks for pictures themselves: that manual attempt is honoured, and it is the engine's
        // own answer afterwards that says whether the pack can really see
        let asked = multimodal_state(&junk, Some(&MmprojChoice::File(d.path().join("mmproj-F16.gguf"))));
        assert!(asked.understands_images && asked.pack_vision == Some(PackVision::Unknown), "{asked:?}");
    }

    /// A version 2 `BASALTMF` container with the sections given, the way `tools/model_file.py` lays one out.
    fn write_basalt(path: &Path, sections: &[(&str, Vec<u8>)]) {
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

    /// What a repository declares: an image-to-text pipeline, or a projector shipped in the repository.
    /// The three answers a card can show are different words: a projector that is here, one the
    /// repository ships but the user has not downloaded, and one the repository does not have at all.
    #[test]
    fn what_a_repository_declares_is_the_not_yet_downloaded_state() {
        // a vision model whose repository ships no projector: understands images, nothing to fetch
        let by_tag = multimodal_state_declared(Some("image-text-to-text"), false, true);
        assert!(by_tag.understands_images && !by_tag.projector_present && by_tag.projector_missing() && !by_tag.projector_can_be_fetched(), "{by_tag:?}");
        assert_eq!(by_tag.label(), "vision_without_projector", "the repository has none, so this is the warning case");
        // a repository that ships a projector whose files are not local yet: fetchable, not present
        let fetchable = multimodal_state_declared(Some("image-text-to-text"), true, false);
        assert!(fetchable.understands_images && !fetchable.projector_present && fetchable.projector_can_be_fetched(), "{fetchable:?}");
        assert_eq!(fetchable.label(), "vision_projector_available", "the repository ships one: the card says so instead of 缺投影文件");
        // the same repository with its files local: present, no warning
        let local = multimodal_state_declared(Some("image-text-to-text"), true, true);
        assert!(local.understands_images && local.projector_present && !local.projector_missing(), "{local:?}");
        assert_eq!(local.label(), "text_vision");
        let text = multimodal_state_declared(Some("text-generation"), false, true);
        assert!(!text.understands_images, "{text:?}");
        // the three repositories of the report: the catalog says "this repository ships a projector", and the
        // card must not read that as "no projector file"
        for pipeline in [None, Some("image-text-to-text")] {
            let state = multimodal_state_declared(pipeline, true, false);
            assert_eq!(state.label(), "vision_projector_available", "{pipeline:?}");
        }
    }

    #[test]
    fn a_projector_in_the_models_folder_is_paired_and_the_others_are_not() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf_file(d.path(), "m-Q4_K_M.gguf", "llama");
        assert_eq!(resolve(&model, None).source, VisionSource::None, "no projector, no vision");
        gguf_file(d.path(), "mmproj-F16.gguf", "clip");
        let v = resolve(&model, None);
        assert_eq!((v.source, v.file.as_deref().map(|p| p.file_name().unwrap().to_str().unwrap())), (VisionSource::Folder, Some("mmproj-F16.gguf")));
        assert!(v.is_on() && v.warnings.is_empty());
        // another folder does not count
        let other = tempfile::tempdir().unwrap();
        let m2 = gguf_file(other.path(), "n.gguf", "llama");
        assert_eq!(resolve(&m2, None).source, VisionSource::None);
    }

    /// A repository publishes one projector for every quantisation folder below it: the revision root is
    /// looked at only when the model's own folder has none, and only that revision (never a sibling revision,
    /// another repository, or a deeper quantisation's private projector).
    #[test]
    fn a_revision_root_projector_is_shared_by_the_quantisation_folders() {
        let d = tempfile::tempdir().unwrap();
        let rev = d.path().join("models/o/r/main");
        let quant = rev.join("UD-Q4_K_XL");
        std::fs::create_dir_all(&quant).unwrap();
        let model = gguf_file(&quant, "m-00001-of-00002.gguf", "qwen3vl");
        gguf_file(&quant, "m-00002-of-00002.gguf", "qwen3vl");
        assert_eq!(sibling_mmproj(&model), None, "the model's own folder has none");
        assert_eq!(auto_mmproj(&model), None, "no projector anywhere in this revision");
        assert_eq!(resolve(&model, None).source, VisionSource::None);
        gguf_file(&rev, "mmproj-BF16.gguf", "clip");
        assert!(auto_mmproj(&model).unwrap().ends_with("mmproj-BF16.gguf"));
        let v = resolve(&model, None);
        assert_eq!((v.source, v.file.as_deref().map(|p| p.file_name().unwrap().to_str().unwrap())), (VisionSource::Folder, Some("mmproj-BF16.gguf")));
        // an explicit off wins over the shared file, and a chosen file wins over it too
        let off = resolve(&model, Some(&MmprojChoice::Off));
        assert_eq!((off.source, off.file.is_some()), (VisionSource::Off, false));
        let chosen = rev.join("mmproj-F16.gguf");
        gguf_file(&rev, "mmproj-F16.gguf", "clip");
        let v = resolve(&model, Some(&MmprojChoice::File(chosen.clone())));
        assert_eq!((v.source, v.file), (VisionSource::Override, Some(chosen)));
        // two projectors at the root: the same preference as the model's own folder
        gguf_file(&rev, "mmproj-Q8_0.gguf", "clip");
        assert!(auto_mmproj(&model).unwrap().ends_with("mmproj-F16.gguf"), "f16 wins");
        std::fs::remove_file(rev.join("mmproj-F16.gguf")).unwrap();
        assert!(auto_mmproj(&model).unwrap().ends_with("mmproj-BF16.gguf"), "then bf16");
        std::fs::remove_file(rev.join("mmproj-BF16.gguf")).unwrap();
        assert!(auto_mmproj(&model).unwrap().ends_with("mmproj-Q8_0.gguf"), "then q8_0");
    }

    /// The shared lookup is one revision deep only: a projector left in another revision, another repository
    /// or another quantisation folder is not this model's.
    #[test]
    fn the_shared_lookup_stays_inside_one_revision_and_one_repository() {
        let d = tempfile::tempdir().unwrap();
        let rev = d.path().join("models/o/r/main");
        let quant = rev.join("UD-Q4_K_XL");
        std::fs::create_dir_all(&quant).unwrap();
        let model = gguf_file(&quant, "m.gguf", "qwen3vl");
        // a sibling revision's projector, and another repository's: neither is scanned
        std::fs::create_dir_all(d.path().join("models/o/r/old")).unwrap();
        gguf_file(&d.path().join("models/o/r/old"), "mmproj-F16.gguf", "clip");
        std::fs::create_dir_all(d.path().join("models/o/r2/main")).unwrap();
        gguf_file(&d.path().join("models/o/r2/main"), "mmproj-F16.gguf", "clip");
        assert_eq!(auto_mmproj(&model), None);
        // a deeper folder's projector is private to that folder, never found from the quant folder above it
        std::fs::create_dir_all(quant.join("inner")).unwrap();
        gguf_file(&quant.join("inner"), "mmproj-F16.gguf", "clip");
        assert_eq!(auto_mmproj(&model), None);
        // one in the model's own folder wins over the revision root
        gguf_file(&quant, "mmproj-Q8_0.gguf", "clip");
        gguf_file(&rev, "mmproj-F16.gguf", "clip");
        assert!(auto_mmproj(&model).unwrap().ends_with("mmproj-Q8_0.gguf"), "the model's own folder first");
    }

    /// The shared lookup never leaves the library the model is listed in: another library with the same repository
    /// and revision is a different tree, and its projector is not this model's. The lookup reads and writes nothing.
    #[test]
    fn a_projector_in_another_library_is_never_paired_and_nothing_is_written() {
        let d = tempfile::tempdir().unwrap();
        let lib = d.path().join("lib-a");
        let quant = lib.join("models/o/r/main/UD-Q4_K_XL");
        std::fs::create_dir_all(&quant).unwrap();
        let model = gguf_file(&quant, "m-00001-of-00002.gguf", "qwen3vl");
        // the same repository and revision in another library: its projector is not looked at from here
        let other = d.path().join("lib-b/models/o/r/main");
        std::fs::create_dir_all(&other).unwrap();
        gguf_file(&other, "mmproj-F16.gguf", "clip");
        assert_eq!(auto_mmproj(&model), None);
        assert_eq!(resolve(&model, None).source, VisionSource::None);
        assert_eq!(std::fs::read_dir(&lib).unwrap().count(), 1, "the lookup wrote nothing into the library: only models/ is there");
        // this library publishes one at its own revision root: that one is paired
        gguf_file(&lib.join("models/o/r/main"), "mmproj-BF16.gguf", "clip");
        assert!(auto_mmproj(&model).unwrap().ends_with("mmproj-BF16.gguf"));
    }

    /// A revision is also recognized by the settings file the library writes there, for a model kept
    /// outside `<library>/models` by an import in place.
    #[test]
    fn a_settings_file_marks_the_revision_for_a_model_kept_elsewhere() {
        let d = tempfile::tempdir().unwrap();
        let rev = d.path().join("elsewhere/r/main");
        let quant = rev.join("UD-Q4_K_XL");
        std::fs::create_dir_all(&quant).unwrap();
        std::fs::write(rev.join(crate::modelmeta::FILE_NAME), br#"{"schema":1,"models":{}}"#).unwrap();
        let model = gguf_file(&quant, "m.gguf", "qwen3vl");
        gguf_file(&rev, "mmproj-BF16.gguf", "clip");
        assert_eq!(revision_root(&model), Some(rev.clone()));
        assert!(auto_mmproj(&model).unwrap().ends_with("mmproj-BF16.gguf"));
    }

    #[test]
    fn with_several_projectors_f16_wins_then_bf16_then_q8() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf_file(d.path(), "m.gguf", "llama");
        for n in ["mmproj-Q8_0.gguf", "mmproj-BF16.gguf"] {
            gguf_file(d.path(), n, "clip");
        }
        assert!(sibling_mmproj(&model).unwrap().ends_with("mmproj-BF16.gguf"));
        gguf_file(d.path(), "mmproj-F16.gguf", "clip");
        assert!(sibling_mmproj(&model).unwrap().ends_with("mmproj-F16.gguf"));
    }

    /// A projector named after the vision tower is used when its own header says it is one; the weights
    /// of a vision model carry the same kind of name and are never paired as a projector.
    #[test]
    fn a_projector_named_after_the_vision_tower_is_proved_by_its_header() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf_file(d.path(), "Qwen3.8-27B-Uncensored-Q4_K_M.gguf", "qwen35");
        // weights that say "vision" are not a projector, and the next candidate is used instead
        let weights = gguf_file(d.path(), "Qwen3.8-27B-Uncensored-vision-f16.gguf", "qwen35");
        assert_eq!(sibling_mmproj(&model), None, "{weights:?}");
        assert_eq!(resolve(&model, None).source, VisionSource::None);
        gguf_file(d.path(), "mmproj-Q8_0.gguf", "clip");
        assert!(sibling_mmproj(&model).unwrap().ends_with("mmproj-Q8_0.gguf"), "the mmproj name needs no proof");
        std::fs::remove_file(d.path().join("mmproj-Q8_0.gguf")).unwrap();
        // the projector of that repository is the same name with the projector's own architecture
        std::fs::write(&weights, Builder::new().str("general.architecture", "clip").tensor("t").build()).unwrap();
        assert_eq!(sibling_mmproj(&model), Some(weights.clone()));
        assert_eq!(resolve(&model, None).source, VisionSource::Folder);
    }

    #[test]
    fn the_override_can_be_anywhere_and_off_wins_over_the_folder() {
        let d = tempfile::tempdir().unwrap();
        let shared = tempfile::tempdir().unwrap();
        let model = gguf_file(d.path(), "m.gguf", "llama");
        gguf_file(d.path(), "mmproj-F16.gguf", "clip");
        let big = gguf_file(shared.path(), "shared-mmproj.gguf", "clip");
        let v = resolve(&model, Some(&MmprojChoice::File(big.clone())));
        assert_eq!((v.source, v.file), (VisionSource::Override, Some(big)));
        let off = resolve(&model, Some(&MmprojChoice::Off));
        assert_eq!((off.source, off.file.is_some()), (VisionSource::Off, false));
        assert!(off.warnings.is_empty());
    }

    #[test]
    fn a_missing_or_broken_override_runs_text_only_with_a_warning() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf_file(d.path(), "m.gguf", "llama");
        let v = resolve(&model, Some(&MmprojChoice::File(d.path().join("gone.gguf"))));
        assert!(!v.is_on() && v.warnings[0].contains("does not exist"), "{v:?}");
        let junk = d.path().join("junk-mmproj.gguf");
        std::fs::write(&junk, b"not a gguf at all").unwrap();
        let v = resolve(&model, Some(&MmprojChoice::File(junk)));
        assert!(!v.is_on() && v.warnings[0].contains("cannot be read"), "{v:?}");
    }

    #[test]
    fn a_reader_engine_says_who_reads_the_projector_and_why_pictures_are_off() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf_file(d.path(), "m.gguf", "qwen4exp");
        let reader = d.path().join(READER_EXE);
        std::fs::write(&reader, b"exe").unwrap();
        assert_eq!(reader_exe(d.path()), Some(reader.clone()));
        assert_eq!(reader_exe(&d.path().join("no-engine-here")), None, "a folder with no reader says so");

        // no projector: off, and the sentence says what is missing
        let v = resolve(&model, None);
        let off = reader_decision(&v, Some(reader.clone()), Some("qwen4-35b-a3b-ud-q4_k_xl"), true);
        assert!(!off.is_on() && off.projector().is_none() && off.reader().is_none());
        assert!(off.sentence().starts_with("Images are off: no vision projector"), "{}", off.sentence());
        // the user turned it off: the sentence is about that, not about a missing file
        let v = resolve(&model, Some(&MmprojChoice::Off));
        assert!(reader_decision(&v, Some(reader.clone()), Some("k"), true).sentence().contains("you turned images off"));

        // one next to the model: on, and the sentence names both programs and the CPU
        let proj = gguf_file(d.path(), "mmproj-F16.gguf", "clip");
        let v = resolve(&model, None);
        let on = reader_decision(&v, Some(reader.clone()), Some("qwen4-35b-a3b-ud-q4_k_xl"), true);
        assert_eq!((on.projector(), on.reader()), (Some(proj.as_path()), Some(reader.as_path())));
        let s = on.sentence();
        assert!(s.starts_with("Images are on:") && s.contains(READER_EXE) && s.contains("mmproj-F16.gguf") && s.contains("CPU") && s.contains("no video memory"), "{s}");

        // an engine folder with no reader, and a name the control server cannot place: off, with that reason
        assert!(reader_decision(&v, None, Some("k"), true).sentence().contains("no strata-vision.exe"));
        assert!(reader_decision(&v, Some(reader.clone()), None, true).sentence().contains("does not say which build"));
        // an engine that does not need the name (PolyStrata) is on with the same file
        assert!(reader_decision(&v, Some(reader), None, false).is_on());
        // a chosen projector that is gone is off too, and the warning carries the detail
        let v = resolve(&model, Some(&MmprojChoice::File(d.path().join("gone.gguf"))));
        assert!(reader_decision(&v, None, Some("k"), true).sentence().contains("you chose cannot be used"));
    }

    #[test]
    fn an_engine_that_opens_the_picture_file_itself_needs_no_reader_and_no_section() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("Qwen4-35B-A3B-Vision.strata");
        std::fs::write(&file, b"shard").unwrap();
        let on = VisionDecision::InEngine { file: file.clone(), engine: "0.1.77".into(), evidence: "the engine said it".into() };
        assert!(on.is_on(), "pictures are on");
        assert_eq!(on.projector(), Some(file.as_path()), "the file is the picture input");
        assert_eq!(on.reader(), None, "there is no separate reader program");
        let s = on.sentence();
        assert!(s.starts_with("Images requested:") && s.contains("0.1.77") && s.contains("Qwen4-35B-A3B-Vision.strata") && s.contains("--vision"), "{s}");
        assert!(s.contains("no separate reader program") && s.contains("no run config section"), "{s}");
    }

    #[test]
    fn the_engines_that_read_a_projector_through_a_reader_program_say_so() {
        assert_eq!(route_of(EngineId::LlamaCpp), VisionRoute::EngineArgument);
        for engine in [EngineId::Strata, EngineId::Polystrata] {
            assert_eq!(route_of(engine), VisionRoute::Reader, "{engine:?}");
        }
        assert_eq!(route_of(EngineId::Basalt), VisionRoute::Pack);
    }
}
