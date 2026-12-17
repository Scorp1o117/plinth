//! The files a start reads, resolved once.
//!
//! A launch is not only the model's shards: llama.cpp also reads a vision projector paired from the model's folder (`--mmproj`) and
//! the draft model its saved launch names (`-md`), and a draft model may itself be a split GGUF whose every part the engine's model
//! loader opens. Resolving those again at launch time - after the resource estimate looked at them - lets a file that appeared or
//! was replaced in between be used without ever being estimated or locked. [`ResolvedInputs`] is that decision, made once: the
//! files and the identities the locks bind, the projector (including "no projector" as a decision, not "not looked yet") and every
//! part of the draft model. The estimate reads the same options, the Host locks and checks the same files, and the plan and the
//! launch are built from the same options: nothing resolves a projector or a draft model a second time. Only the side inputs the
//! chosen engine reads are resolved at all ([`SideInputs`]): a projector next to a model whose engine ignores it is not locked and
//! cannot block that engine's start.

use std::path::{Path, PathBuf};

use plinth_runtime::filelock::{identity_of, FileIdentity};

use crate::adapter::SideInputs;
use crate::error::{Error, Result};
use crate::types::{LaunchOptions, MmprojChoice, ModelFiles};
use crate::vision;

/// One file of a resolved set and the identity the estimate saw.
#[derive(Debug, Clone)]
pub struct InputFile {
    pub path: PathBuf,
    identity: FileIdentity,
}

/// The draft model of a launch: every part of a split GGUF, in order, and what they weigh together.
#[derive(Debug, Clone)]
pub struct DraftModel {
    parts: Vec<InputFile>,
    total_bytes: u64,
}

impl DraftModel {
    /// The file the launch passes with `-md`: the first part of the split.
    pub fn first(&self) -> &Path {
        &self.parts[0].path
    }

    /// Every part, in order (the first is the one the launch names).
    pub fn parts(&self) -> &[InputFile] {
        &self.parts
    }

    /// The bytes of every part together: what the engine's loader opens, and what the estimate counts.
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }
}

/// The files of one launch, resolved once (see the module comment).
#[derive(Debug, Clone)]
pub struct ResolvedInputs {
    /// `ModelFiles::shards` then `ModelFiles::companions`, in that order.
    model_files: Vec<InputFile>,
    /// The projector the launch uses; `None` is a decision ("no projector"), not a missing lookup. Always `None` for an engine that
    /// reads no projector.
    projector: Option<InputFile>,
    /// The projector setting this was resolved from (`None` = automatic): the Host re-runs the pairing for an automatic one, so a
    /// projector that appeared where the estimate saw none is refused instead of being silently ignored.
    mmproj: Option<MmprojChoice>,
    /// Every part of the draft model, or `None`. Always `None` for an engine that reads no draft model.
    draft: Option<DraftModel>,
    /// The PLE table the start reads (`--ple-gguf`): the person's chosen file (issue #62) when given,
    /// else the model's own shard that holds the tensor — which is already a model file and is not
    /// recorded again. `None` for an engine that reads no PLE table.
    ple: Option<InputFile>,
    /// The selected PLE table's size/time/file identity/byte-sample at resolve time (including a PLE held in a model
    /// shard), so [`check`](Self::check) also refuses an in-place edit after the estimate, not only a renamed replacement.
    ple_watch: Option<(PathBuf, String)>,
    /// What the engine this set was resolved for reads besides the model's own weights.
    side: SideInputs,
    /// A native `.basalt` pack carries its tower inside the pack: the Basalt *converted* route's projector is not a side
    /// input of this launch, so an automatic setting stays automatic (the pack's own section table decides) and a
    /// sibling `mmproj` is not locked or turned into a chosen file.
    native_basalt: bool,
    /// What the pairing had to say (a missing override, a projector that is not a GGUF file, ...); shown with the estimate.
    warnings: Vec<String>,
}

impl ResolvedInputs {
    /// The identities of the model's own files (shards then companions), read before anything reads the model itself.
    pub fn model_identities(model: &ModelFiles) -> Result<Vec<InputFile>> {
        let mut files = Vec::with_capacity(model.shards.len() + model.companions.len());
        for path in model.shards.iter().chain(model.companions.iter()) {
            files.push(InputFile { path: path.clone(), identity: identity_of(path)? });
        }
        Ok(files)
    }

    /// Resolves the launch's files for an engine that reads `side` and records their identities. The caller reads the estimate
    /// *after* this, so a file replaced in between is a different identity the Host refuses, never old facts paired with a new file.
    pub fn resolve(model: &ModelFiles, opts: &LaunchOptions, side: SideInputs) -> Result<Self> {
        let model_files = Self::model_identities(model)?;
        Self::resolve_with(model, opts, side, model_files)
    }

    /// [`resolve`](Self::resolve) with the model's identities read earlier (the first opening, before the facts the estimate uses):
    /// the record keeps those identities, so a file replaced while the facts were read is refused by the Host.
    pub fn resolve_with(model: &ModelFiles, opts: &LaunchOptions, side: SideInputs, model_files: Vec<InputFile>) -> Result<Self> {
        let recorded: Vec<&Path> = model_files.iter().map(|f| f.path.as_path()).collect();
        let now: Vec<&Path> = model.shards.iter().chain(model.companions.iter()).map(|p| p.as_path()).collect();
        if recorded != now {
            return Err(Error::Unsupported(format!(
                "{} names different files now than when Plinth opened it (a part was added or removed); nothing was started.",
                model.name
            )));
        }
        let native_basalt = crate::basalt::native_pack::is_basalt_pack(model);
        // A native `.basalt` pack's tower is a section inside the file, not the projector a converted Basalt pack is built
        // from. Resolving the side projector for it would turn automatic into Off (or a sibling into a chosen file) before
        // `native_vision_written` ever reads the pack. Every other engine and the GGUF route keep the side input.
        let (projector, warnings) = if side.projector && !native_basalt {
            let vision = vision::resolve(model.first(), opts.mmproj.as_ref());
            let projector = match vision.file {
                Some(path) => Some(InputFile { identity: identity_of(&path)?, path }),
                None => None,
            };
            (projector, vision.warnings)
        } else {
            // An engine that reads no projector gets none resolved or locked: the plan still says that the engine has no vision
            // support, so the setting is left in the options for it to report.
            (None, Vec::new())
        };
        let draft = match (&opts.draft_model, side.draft) {
            (Some(path), true) => {
                // The engine loads the draft with the normal model loader, which reads the first part's split count and opens every
                // part. An incomplete split is refused here, before anything is estimated or started.
                let model = ModelFiles::from_gguf(path)
                    .map_err(|e| Error::Unsupported(format!("The draft model {} cannot be used: {e}", path.display())))?;
                let mut parts = Vec::with_capacity(model.shards.len());
                for p in &model.shards {
                    parts.push(InputFile { identity: identity_of(p)?, path: p.clone() });
                }
                Some(DraftModel { parts, total_bytes: model.total_bytes })
            }
            _ => None,
        };
        // The PLE table feature (issue #62) and its selection rules: for Strata's GGUF route the one source the plan
        // will pass as --ple-gguf is resolved here, validated, and a conflict between an explicit choice and the
        // model's own part (or several holding parts) is refused before the estimate. The resolved file is locked and
        // identity-checked like every other file of the launch; one that is already a model file is not recorded twice.
        let mut ple_watch = None;
        let ple = if !side.ple {
            None
        } else if crate::qwen4::is_strata_native(model.first()) {
            match &opts.ple_gguf {
                Some(path) => {
                    let path = crate::qwen4::validate_ple_file(path)?;
                    if model.shards.iter().chain(model.companions.iter()).any(|p| crate::qwen4::same_file(p, &path)) {
                        None
                    } else {
                        Some(InputFile { identity: identity_of(&path)?, path })
                    }
                }
                None => None,
            }
        } else {
            match crate::qwen4::gguf_ple_source_with(model, opts.ple_gguf.as_deref())? {
                Some(path) => {
                    ple_watch = Some((path.clone(), crate::qwen4::ple_version(&path)));
                    if model.shards.iter().chain(model.companions.iter()).any(|p| crate::qwen4::same_file(p, &path)) {
                        None
                    } else {
                        Some(InputFile { identity: identity_of(&path)?, path })
                    }
                }
                None => None,
            }
        };
        Ok(Self { model_files, projector, mmproj: opts.mmproj.clone(), draft, ple, ple_watch, side, native_basalt, warnings })
    }

    /// Opens `path` for a launch: the identities are read from the first opening and the model (the headers and sizes the estimate
    /// reads) from a second one, so a file replaced in between is refused by the Host rather than started on the old facts.
    pub fn open(path: &Path, opts: &LaunchOptions, side: SideInputs) -> Result<(ModelFiles, Self)> {
        let first = ModelFiles::open(path)?;
        let model_files = Self::model_identities(&first)?;
        let model = ModelFiles::open(path)?;
        let inputs = Self::resolve_with(&model, opts, side, model_files)?;
        Ok((model, inputs))
    }

    /// Every file of the set, in lock order (sorted, the same file by two names is one entry): the model's files, the projector
    /// and every part of the draft model.
    pub fn lock_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> =
            self.model_files.iter().chain(self.projector.iter()).chain(self.ple.iter()).map(|f| f.path.clone()).collect();
        if let Some(draft) = &self.draft {
            paths.extend(draft.parts.iter().map(|f| f.path.clone()));
        }
        paths.sort();
        paths.dedup();
        paths
    }

    /// The projector the launch uses, or `None` for "no projector".
    pub fn projector(&self) -> Option<&Path> {
        self.projector.as_ref().map(|f| f.path.as_path())
    }

    /// The draft model the launch uses, every part of it.
    pub fn draft(&self) -> Option<&DraftModel> {
        self.draft.as_ref()
    }

    /// The chosen PLE table the launch reads, when it is not one of the model's own files.
    pub fn ple(&self) -> Option<&Path> {
        self.ple.as_ref().map(|f| f.path.as_path())
    }

    /// The side inputs this set was resolved for.
    pub fn side(&self) -> SideInputs {
        self.side
    }

    /// What the projector pairing had to say, for the estimate's notes.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The options the estimate, the plan and the launch use: the projector is the resolved one (an explicit file, or off when there
    /// is none), so neither can pair a projector that appeared later, and the draft model is the resolved one - its first part, which
    /// is what the engine is given. For an engine that reads no projector or draft model its setting stays as the caller had it, so
    /// the plan still reports that the side input is not used.
    pub fn options(&self, opts: &LaunchOptions) -> LaunchOptions {
        let mut effective = opts.clone();
        // A native .basalt pack is not given a projector file: its own section table (with the person's Off/File on top)
        // is what the launch config reads, so an automatic setting is left automatic.
        if self.side.projector && !self.native_basalt {
            effective.mmproj = Some(match &self.projector {
                Some(p) => MmprojChoice::File(p.path.clone()),
                None => MmprojChoice::Off,
            });
        }
        if self.side.draft {
            effective.draft_model = self.draft.as_ref().map(|d| d.first().to_path_buf());
        }
        if self.side.ple {
            if let Some(p) = &self.ple {
                effective.ple_gguf = Some(p.path.clone());
            }
        }
        effective
    }

    /// Whether the files are still the ones this set was resolved from: the model's files, the projector, every part of the draft
    /// model (a part added or removed changes the set), and - for an automatic projector pairing - the pairing itself. The Host calls
    /// it with its shared locks on every file of the set held.
    pub fn check(&self, model: &ModelFiles) -> std::result::Result<(), String> {
        let recorded: Vec<&Path> = self.model_files.iter().map(|f| f.path.as_path()).collect();
        let now: Vec<&Path> = model.shards.iter().chain(model.companions.iter()).map(|p| p.as_path()).collect();
        if recorded != now {
            return Err(format!("{} names different files now; a part was added or removed", model.name));
        }
        for f in self.model_files.iter().chain(self.projector.iter()).chain(self.ple.iter()) {
            match identity_of(&f.path) {
                Ok(now) if now == f.identity => {}
                Ok(_) => return Err(format!("{} was replaced after the estimate", f.path.display())),
                Err(e) => return Err(format!("{} cannot be read any more: {e}", f.path.display())),
            }
        }
        if let Some((path, version)) = &self.ple_watch {
            if crate::qwen4::ple_version(path) != *version {
                return Err(format!("the PLE table {} was replaced or changed after the estimate", path.display()));
            }
        }
        if let Some(draft) = &self.draft {
            for f in &draft.parts {
                match identity_of(&f.path) {
                    Ok(now) if now == f.identity => {}
                    Ok(_) => return Err(format!("the draft model {} was replaced after the estimate", f.path.display())),
                    Err(e) => return Err(format!("the draft model {} cannot be read any more: {e}", f.path.display())),
                }
            }
            // The split itself, opened again under the locks: a part that appeared or disappeared is a different draft model.
            let again = ModelFiles::from_gguf(draft.first()).map_err(|e| {
                format!("the draft model {} no longer opens: {e}", draft.first().display())
            })?;
            let recorded: Vec<&Path> = draft.parts.iter().map(|f| f.path.as_path()).collect();
            let now: Vec<&Path> = again.shards.iter().map(|p| p.as_path()).collect();
            if recorded != now {
                return Err(format!("the draft model {} has different parts now (one part was added or removed)", draft.first().display()));
            }
        }
        // An automatic pairing resolved again under the locks: a projector that appeared where the estimate saw none (or a different
        // one that would now be preferred) is a configuration nobody estimated - refused, not silently ignored. Only an engine that
        // reads a projector has a pairing to re-run.
        if self.side.projector && self.mmproj.is_none() {
            let again = vision::resolve(model.first(), None);
            let same = again.file.as_deref() == self.projector();
            if !same {
                return Err(match (&again.file, &self.projector) {
                    (Some(appeared), None) => format!("the vision projector {} appeared next to the model after the estimate", appeared.display()),
                    (None, Some(gone)) => format!("the vision projector {} is no longer next to the model", gone.path.display()),
                    (Some(now), Some(_)) => format!("the vision projector next to the model is {} now, not the one the estimate used", now.display()),
                    (None, None) => unreachable!(),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gguf::testutil::Builder;
    use crate::types::EngineId;

    fn gguf(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, Builder::new().str("general.architecture", "llama").tensor("t").build()).unwrap();
        p
    }

    #[test]
    fn only_the_side_inputs_the_engine_reads_are_resolved_locked_and_checked() {
        let d = tempfile::tempdir().unwrap();
        let first = gguf(d.path(), "m-00001-of-00002.gguf");
        let second = gguf(d.path(), "m-00002-of-00002.gguf");
        let mmproj = gguf(d.path(), "mmproj-F16.gguf");
        let model = ModelFiles::from_gguf(&first).unwrap();
        assert_eq!(model.shards, vec![first.clone(), second.clone()]);
        let opts = LaunchOptions::default();

        // llama.cpp reads the projector: it is part of the set, locked, and a replacement is a change the Host refuses
        let llama = ResolvedInputs::resolve(&model, &opts, SideInputs::for_engine(EngineId::LlamaCpp)).unwrap();
        assert_eq!(llama.projector(), Some(mmproj.as_path()));
        assert!(llama.lock_paths().contains(&mmproj));
        // a same-name replace makes a new file (a write in place would keep the identity): the estimate named the old one
        let new_projector = mmproj.with_extension("gguf.new");
        std::fs::write(&new_projector, Builder::new().str("general.architecture", "clip").build()).unwrap();
        std::fs::rename(&new_projector, &mmproj).unwrap();
        assert!(llama.check(&model).unwrap_err().contains("replaced"));

        // Strata reads the projector itself, through its control server (`strata-vision.exe`, the run config's "vision" section): it
        // is resolved, part of the lock set, and a replacement is a change the Host refuses
        let strata = ResolvedInputs::resolve(&model, &opts, SideInputs::for_engine(EngineId::Strata)).unwrap();
        assert_eq!(strata.projector(), Some(mmproj.as_path()));
        assert!(strata.lock_paths().contains(&mmproj), "the resolved projector is in the lock set");
        assert_eq!(strata.options(&opts).mmproj, Some(MmprojChoice::File(mmproj.clone())));
        // another replacement after it was resolved is a file the estimate never saw, for Strata too
        let newer = mmproj.with_extension("gguf.new2");
        std::fs::write(&newer, Builder::new().str("general.architecture", "clip").tensor("u").build()).unwrap();
        std::fs::rename(&newer, &mmproj).unwrap();
        assert!(strata.check(&model).unwrap_err().contains("replaced"), "the estimate named the old projector");

        // An engine that reads neither side input gets none resolved or locked, and its setting is left as it was
        let none = ResolvedInputs::resolve(&model, &opts, SideInputs::NONE).unwrap();
        assert!(none.projector().is_none());
        assert!(!none.lock_paths().contains(&mmproj));
        assert_eq!(none.options(&opts).mmproj, None);
        none.check(&model).unwrap();
    }

    /// A native `.basalt` pack carries its tower inside the file: it is not a projector beside the model, so the
    /// `SideInputs` that says the *converted* Basalt route reads one must not turn its automatic setting into Off (or
    /// a sibling projector into a chosen one). The pack's own settings decide, and an explicit Off/File stays the person's.
    #[test]
    fn a_native_basalt_pack_resolves_no_projector_side_input_and_keeps_its_setting() {
        let d = tempfile::tempdir().unwrap();
        let pack = d.path().join("native.basalt");
        std::fs::write(&pack, b"BASALTMF a fixture pack, never read by this test").unwrap();
        let model = ModelFiles {
            name: "native".into(),
            shards: vec![pack.clone()],
            total_bytes: std::fs::metadata(&pack).unwrap().len(),
            facts: crate::gguf::GgufFacts::default(),
            companions: vec![],
        };
        // a projector beside it is not read by the native pack either
        std::fs::write(d.path().join("mmproj-F16.gguf"), b"not a projector the pack reads").unwrap();
        let opts = LaunchOptions::default();
        let inputs = ResolvedInputs::resolve(&model, &opts, SideInputs::for_engine(EngineId::Basalt)).unwrap();
        assert!(inputs.projector().is_none(), "a native pack reads its own tower, not a side file");
        assert!(!inputs.lock_paths().iter().any(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("mmproj"))));
        assert_eq!(inputs.options(&opts).mmproj, None, "automatic stays automatic for the pack's own section table");
        // the person's own choice is not overwritten
        let off = LaunchOptions { mmproj: Some(MmprojChoice::Off), ..Default::default() };
        assert_eq!(ResolvedInputs::resolve(&model, &off, SideInputs::for_engine(EngineId::Basalt)).unwrap().options(&off).mmproj, Some(MmprojChoice::Off));
        let chosen = d.path().join("mmproj-F16.gguf");
        let file = LaunchOptions { mmproj: Some(MmprojChoice::File(chosen.clone())), ..Default::default() };
        assert_eq!(ResolvedInputs::resolve(&model, &file, SideInputs::for_engine(EngineId::Basalt)).unwrap().options(&file).mmproj, Some(MmprojChoice::File(chosen)));
    }

    #[test]
    fn a_chosen_ple_table_is_validated_locked_and_checked() {
        let d = tempfile::tempdir().unwrap();
        let model = ModelFiles::from_gguf(&gguf(d.path(), "m.gguf")).unwrap();
        // a standalone PLE table beside the model (issue #62): a real table-only Q8_0 [128, 2] GGUF
        let ple = d.path().join("PLE-Q4.gguf");
        let table = |last: u8| {
            let mut bytes = Builder::new().tensor_typed("per_layer_token_embd.weight", &[128, 2], 8, 0).data(128 / 32 * 34 * 2).build();
            if let Some(b) = bytes.last_mut() {
                *b ^= last;
            }
            bytes
        };
        std::fs::write(&ple, table(1)).unwrap();
        let opts = LaunchOptions { ple_gguf: Some(ple.clone()), ..Default::default() };
        let strata = ResolvedInputs::resolve(&model, &opts, SideInputs::for_engine(EngineId::Strata)).unwrap();
        assert_eq!(strata.ple(), Some(ple.as_path()));
        assert!(strata.lock_paths().contains(&ple), "the chosen table is locked with the launch");
        assert_eq!(strata.options(&opts).ple_gguf, Some(ple.clone()));
        // replaced after the estimate: refused
        let newer = ple.with_extension("gguf.new");
        std::fs::write(&newer, table(2)).unwrap();
        std::fs::rename(&newer, &ple).unwrap();
        assert!(strata.check(&model).unwrap_err().contains("replaced"));

        // a file without the tensor is refused at resolve time, coded (issue #62)
        let bad = d.path().join("no-ple.gguf");
        std::fs::write(&bad, Builder::new().str("general.architecture", "llama").tensor("t").build()).unwrap();
        let opts = LaunchOptions { ple_gguf: Some(bad.clone()), ..Default::default() };
        let e = ResolvedInputs::resolve(&model, &opts, SideInputs::for_engine(EngineId::Strata)).unwrap_err();
        use plinth_core::msg::HasCode;
        assert_eq!(e.coded().code, plinth_core::msg::Code::StrataNoPleSource, "{e}");
        assert!(e.coded().missing().is_empty());
        // an engine that reads no PLE table does not resolve or judge one
        let llama = ResolvedInputs::resolve(&model, &opts, SideInputs::for_engine(EngineId::LlamaCpp)).unwrap();
        assert!(llama.ple().is_none());
        assert!(!llama.lock_paths().contains(&bad));
    }

    #[test]
    fn a_draft_model_is_all_of_its_parts() {
        let d = tempfile::tempdir().unwrap();
        let model = ModelFiles::from_gguf(&gguf(d.path(), "m.gguf")).unwrap();
        let first = gguf(d.path(), "draft-00001-of-00002.gguf");
        let second = gguf(d.path(), "draft-00002-of-00002.gguf");
        let opts = LaunchOptions { draft_model: Some(first.clone()), ..Default::default() };
        let inputs = ResolvedInputs::resolve(&model, &opts, SideInputs::for_engine(EngineId::LlamaCpp)).unwrap();
        let draft = inputs.draft().expect("the draft is resolved");
        let paths: Vec<PathBuf> = draft.parts().iter().map(|p| p.path.clone()).collect();
        assert_eq!(paths, vec![first.clone(), second.clone()]);
        let both = std::fs::metadata(&first).unwrap().len() + std::fs::metadata(&second).unwrap().len();
        assert_eq!(draft.total_bytes(), both);
        // the launch is given the first part only, but every part is locked
        assert_eq!(inputs.options(&opts).draft_model, Some(first.clone()));
        assert!(inputs.lock_paths().contains(&first) && inputs.lock_paths().contains(&second));

        // the second part replaced: a file the estimate never saw
        let new_part = second.with_extension("gguf.new");
        std::fs::write(&new_part, Builder::new().str("general.architecture", "llama").tensor("u").build()).unwrap();
        std::fs::rename(&new_part, &second).unwrap();
        let why = inputs.check(&model).unwrap_err();
        assert!(why.contains("draft model") && why.contains("replaced"), "{why}");
        // a part missing: refused before anything is estimated, with a readable reason
        std::fs::remove_file(&second).unwrap();
        let err = ResolvedInputs::resolve(&model, &opts, SideInputs::for_engine(EngineId::LlamaCpp)).unwrap_err();
        assert!(err.to_string().contains("draft model"), "{err}");
        assert!(err.to_string().contains("cannot be found"), "{err}");
    }
}
