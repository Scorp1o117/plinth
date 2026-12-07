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
//! llama.cpp takes the projector as `--mmproj <file>` (the llama.cpp adapter adds it to the command line and
//! says so in the plan). The other engines have no vision input: they ignore a projector and the plan
//! carries a warning ([`ignored_warning`]).

use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::gguf;
use crate::types::MmprojChoice;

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

/// For an engine that cannot use a projector: a sentence for the plan when one would have been used, or
/// when the user chose one.
pub fn ignored_warning(engine_label: &str, model_first: &Path, choice: Option<&MmprojChoice>) -> Option<String> {
    let has = match choice {
        Some(MmprojChoice::Off) => false,
        Some(MmprojChoice::File(_)) => true,
        None => sibling_mmproj(model_first).is_some(),
    };
    has.then(|| format!("{engine_label} does not take image input, so the vision projector of this model is ignored. Use llama.cpp for images."))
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
    fn other_engines_ignore_the_projector_and_say_so() {
        let d = tempfile::tempdir().unwrap();
        let model = gguf_file(d.path(), "m.gguf", "llama");
        assert!(ignored_warning("Strata", &model, None).is_none());
        gguf_file(d.path(), "mmproj-F16.gguf", "clip");
        let w = ignored_warning("Strata", &model, None).unwrap();
        assert!(w.contains("Strata") && w.contains("ignored"), "{w}");
        assert!(ignored_warning("Strata", &model, Some(&MmprojChoice::Off)).is_none());
    }
}
