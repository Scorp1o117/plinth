//! Vision projector (`mmproj`) pairing.
//!
//! A multimodal GGUF model is two files: the language model and a projector that turns images into
//! tokens. Repositories ship the projector next to the model as `mmproj-*.gguf`.
//!
//! * **Automatic:** a projector in the same folder as the model is used. With several, the preference is
//!   f16, then bf16, then q8_0, then the first by name.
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

use serde::Serialize;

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

/// `mmproj-F16.gguf`, `Model-mmproj-f16.gguf`: a `.gguf` whose name has `mmproj` in it.
pub fn is_mmproj_file(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.ends_with(".gguf") && n.contains("mmproj")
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
pub fn sibling_mmproj(model_first: &Path) -> Option<PathBuf> {
    let dir = model_first.parent()?;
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
    found.into_iter().next().map(|(_, _, p)| p)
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
        None => match sibling_mmproj(model_first) {
            Some(p) => check(&p, VisionSource::Folder, "next to the model"),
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

/// The route the engine with this id takes.
pub fn route_of(engine: EngineId) -> VisionRoute {
    match engine {
        EngineId::LlamaCpp => VisionRoute::EngineArgument,
        EngineId::Strata | EngineId::Polystrata => VisionRoute::Reader,
        EngineId::Basalt => VisionRoute::Pack,
    }
}

/// What one start does with the model's pictures: the decision the plan describes in a sentence and the launch carries out
/// (the reader's files in the run config, and the engine's own argument where it has one).
#[derive(Debug, Clone, PartialEq)]
pub enum VisionDecision {
    /// Images are on: `reader` reads `projector` and the engine is handed the embeddings. The reader runs on the CPU
    /// unless the engine's section says otherwise, so it takes no video memory.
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

    /// The plan's one line about pictures: that they are on and who reads them, or that they are off and why.
    pub fn sentence(&self) -> String {
        match self {
            VisionDecision::On { projector, reader } => format!(
                "Images are on: {} reads the vision projector {} on the CPU (no video memory) and the engine is handed the picture embeddings.",
                file_name(reader),
                projector.display()
            ),
            VisionDecision::InEngine { file, engine, evidence } => format!(
                "Images are on: engine {engine} reads the pack's picture file {} itself (--vision <file>), so no separate reader program and no run config section take part. Why Plinth believes it: {evidence}.",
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
        for n in ["mmproj-F16.gguf", "Model-mmproj-f16.GGUF", "MMPROJ-model.gguf"] {
            assert!(is_mmproj_file(n), "{n}");
        }
        for n in ["model-Q4_K_M.gguf", "mmproj.txt", "mmproj-F16.gguf.part"] {
            assert!(!is_mmproj_file(n), "{n}");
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
        assert!(s.starts_with("Images are on:") && s.contains("0.1.77") && s.contains("Qwen4-35B-A3B-Vision.strata") && s.contains("--vision"), "{s}");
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
