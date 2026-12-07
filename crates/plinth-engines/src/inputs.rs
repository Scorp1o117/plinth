//! The files a start reads, resolved once.
//!
//! A launch is not only the model's shards: llama.cpp also reads a vision projector paired from the model's folder (`--mmproj`) and
//! the draft model its saved launch names (`-md`). Resolving those again at launch time - after the resource estimate looked at them
//! - lets a file that appeared or was replaced in between be used without ever being estimated or locked. [`ResolvedInputs`] is
//! that decision, made once: the files and the identities the locks bind, the projector (including "no projector" as a decision, not
//! "not looked yet") and the draft model. The estimate reads the same options, the Host locks and checks the same files, and the plan
//! and the launch are built from the same options: nothing resolves a projector or a draft model a second time.

use std::path::{Path, PathBuf};

use plinth_runtime::filelock::{identity_of, FileIdentity};

use crate::error::{Error, Result};
use crate::types::{LaunchOptions, MmprojChoice, ModelFiles};
use crate::vision;

/// One file of a resolved set and the identity the estimate saw.
#[derive(Debug, Clone)]
pub struct InputFile {
    pub path: PathBuf,
    identity: FileIdentity,
}

/// The files of one launch, resolved once (see the module comment).
#[derive(Debug, Clone)]
pub struct ResolvedInputs {
    /// `ModelFiles::shards` then `ModelFiles::companions`, in that order.
    model_files: Vec<InputFile>,
    /// The projector the launch uses; `None` is a decision ("no projector"), not a missing lookup.
    projector: Option<InputFile>,
    /// The projector setting this was resolved from (`None` = automatic): the Host re-runs the pairing for an automatic one, so a
    /// projector that appeared where the estimate saw none is refused instead of being silently ignored.
    mmproj: Option<MmprojChoice>,
    /// The draft model the launch uses.
    draft: Option<InputFile>,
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

    /// Resolves the launch's files and records their identities. The caller reads the estimate *after* this, so a file replaced in
    /// between is a different identity the Host refuses, never old facts paired with a new file.
    pub fn resolve(model: &ModelFiles, opts: &LaunchOptions) -> Result<Self> {
        let model_files = Self::model_identities(model)?;
        Self::resolve_with(model, opts, model_files)
    }

    /// [`resolve`](Self::resolve) with the model's identities read earlier (the first opening, before the facts the estimate uses):
    /// the record keeps those identities, so a file replaced while the facts were read is refused by the Host.
    pub fn resolve_with(model: &ModelFiles, opts: &LaunchOptions, model_files: Vec<InputFile>) -> Result<Self> {
        let recorded: Vec<&Path> = model_files.iter().map(|f| f.path.as_path()).collect();
        let now: Vec<&Path> = model.shards.iter().chain(model.companions.iter()).map(|p| p.as_path()).collect();
        if recorded != now {
            return Err(Error::Unsupported(format!(
                "{} names different files now than when Plinth opened it (a part was added or removed); nothing was started.",
                model.name
            )));
        }
        let vision = vision::resolve(model.first(), opts.mmproj.as_ref());
        let projector = match vision.file {
            Some(path) => Some(InputFile { identity: identity_of(&path)?, path }),
            None => None,
        };
        let draft = match &opts.draft_model {
            Some(path) => Some(InputFile { identity: identity_of(path)?, path: path.clone() }),
            None => None,
        };
        Ok(Self { model_files, projector, mmproj: opts.mmproj.clone(), draft, warnings: vision.warnings })
    }

    /// Opens `path` for a launch: the identities are read from the first opening and the model (the headers and sizes the estimate
    /// reads) from a second one, so a file replaced in between is refused by the Host rather than started on the old facts.
    pub fn open(path: &Path, opts: &LaunchOptions) -> Result<(ModelFiles, Self)> {
        let first = ModelFiles::open(path)?;
        let model_files = Self::model_identities(&first)?;
        let model = ModelFiles::open(path)?;
        let inputs = Self::resolve_with(&model, opts, model_files)?;
        Ok((model, inputs))
    }

    /// Every file of the set, in lock order (sorted, the same file by two names is one entry).
    pub fn lock_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> =
            self.model_files.iter().chain(self.projector.iter()).chain(self.draft.iter()).map(|f| f.path.clone()).collect();
        paths.sort();
        paths.dedup();
        paths
    }

    /// The projector the launch uses, or `None` for "no projector".
    pub fn projector(&self) -> Option<&Path> {
        self.projector.as_ref().map(|f| f.path.as_path())
    }

    /// The draft model the launch uses.
    pub fn draft(&self) -> Option<&Path> {
        self.draft.as_ref().map(|f| f.path.as_path())
    }

    /// What the projector pairing had to say, for the estimate's notes.
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    /// The options the estimate, the plan and the launch use: the projector is the resolved one (an explicit file, or off when there
    /// is none), so neither can pair a projector that appeared later, and the draft model is the resolved one.
    pub fn options(&self, opts: &LaunchOptions) -> LaunchOptions {
        let mut effective = opts.clone();
        effective.mmproj = Some(match &self.projector {
            Some(p) => MmprojChoice::File(p.path.clone()),
            None => MmprojChoice::Off,
        });
        effective.draft_model = self.draft.as_ref().map(|f| f.path.clone());
        effective
    }

    /// Whether the files are still the ones this set was resolved from, and whether an automatic projector pairing still finds what
    /// the set says. The Host calls it with its shared locks on every file of the set held.
    pub fn check(&self, model: &ModelFiles) -> std::result::Result<(), String> {
        let recorded: Vec<&Path> = self.model_files.iter().map(|f| f.path.as_path()).collect();
        let now: Vec<&Path> = model.shards.iter().chain(model.companions.iter()).map(|p| p.as_path()).collect();
        if recorded != now {
            return Err(format!("{} names different files now; a part was added or removed", model.name));
        }
        for f in self.model_files.iter().chain(self.projector.iter()).chain(self.draft.iter()) {
            match identity_of(&f.path) {
                Ok(now) if now == f.identity => {}
                Ok(_) => return Err(format!("{} was replaced after the estimate", f.path.display())),
                Err(e) => return Err(format!("{} cannot be read any more: {e}", f.path.display())),
            }
        }
        // An automatic pairing resolved again under the locks: a projector that appeared where the estimate saw none (or a different
        // one that would now be preferred) is a configuration nobody estimated - refused, not silently ignored.
        if self.mmproj.is_none() {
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
