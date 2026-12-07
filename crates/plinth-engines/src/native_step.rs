//! The heavy steps Plinth does itself (Basalt's requantize and drafter steps) as a child process.
//!
//! A conversion runs inside a job object with a working-set ceiling and a private-memory limit (see [`crate::job`]), and the
//! process that does the work has to be under it from its first instruction. These steps used to run inside the Plinth process
//! (the desktop window or the command line), which cannot be put in the job without limiting everything else it does. So they run
//! as a child: the same executable that is running now, started with [`ARG`] as its first argument and the work described in the
//! environment variable [`SPEC_ENV`]. The converter creates it suspended inside the job like any other conversion program.
//!
//! **Every executable that hosts conversions calls [`maybe_run`] first thing in `main`** (`plinth` and the desktop app do). A host
//! that does not would start itself again as the helper; the converter takes only a process that prints [`OK_LINE`] and exits 0 as
//! a finished step, so that fails the step instead of passing it. `PLINTH_NATIVE_STEP_EXE` names another executable that has
//! [`maybe_run`] in `main` (the tests use one).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::basalt::requant;
use crate::error::{Error, Result};

/// First argument of the helper process.
pub const ARG: &str = "__plinth-native-step";
/// The environment variable that carries the [`Spec`] as JSON.
pub const SPEC_ENV: &str = "PLINTH_NATIVE_STEP";
/// Names the executable that runs the steps instead of the current one.
pub const EXE_ENV: &str = "PLINTH_NATIVE_STEP_EXE";
/// The last line the helper prints when the step is done; the converter takes nothing else as success.
pub const OK_LINE: &str = "plinth-native-step: ok";

/// What a helper process does. Paths are the ones the step reads; the work folder is the helper's current folder.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Spec {
    /// Re-encode the down experts the engine's fast MoE tail cannot read into a side file ([`requant`]). `trunk` is the number of
    /// layers the pack keeps, when the trunk adapter hides next-token layers; `down` is what happens to the Q5_K downs.
    Requant {
        version: String,
        shards: Vec<PathBuf>,
        key: String,
        #[serde(default)]
        trunk: Option<u64>,
        #[serde(default)]
        down: crate::basalt::requant::DownChoice,
    },
    /// Write the BF16 tensors of the drafter layer and its draft vocabulary ([`crate::basalt::mtp`]).
    Mtp { shards: Vec<PathBuf>, layer: u64, vocab_txt: PathBuf },
}

impl Spec {
    /// `(name, value)` of the environment variable that hands the spec to the helper.
    pub fn env(&self) -> (String, String) {
        (SPEC_ENV.to_string(), serde_json::to_string(self).expect("a spec is plain data"))
    }
}

/// The executable that runs the steps: `PLINTH_NATIVE_STEP_EXE`, else this one.
pub fn helper_exe() -> Result<PathBuf> {
    match std::env::var_os(EXE_ENV) {
        Some(p) if !p.is_empty() => Ok(PathBuf::from(p)),
        _ => std::env::current_exe().map_err(|e| Error::Unsupported(format!("Plinth cannot tell which program it is, so it cannot start the helper for the conversion step: {e}"))),
    }
}

/// Call first thing in `main`. When this process was started as the helper (first argument [`ARG`]), runs the step it is given and
/// returns the exit code the process must end with; otherwise returns `None` at once and `main` carries on.
pub fn maybe_run() -> Option<i32> {
    let mut args = std::env::args_os();
    args.next();
    if args.next().as_deref() != Some(OsStr::new(ARG)) {
        return None;
    }
    let result = std::env::var(SPEC_ENV)
        .map_err(|_| Error::Unsupported(format!("{SPEC_ENV} is not set")))
        .and_then(|j| serde_json::from_str::<Spec>(&j).map_err(|e| Error::Unsupported(format!("the step description cannot be read: {e}"))))
        .and_then(|spec| std::env::current_dir().map_err(|e| Error::Unsupported(e.to_string())).and_then(|work| run(&spec, &work)));
    Some(match result {
        Ok(text) => {
            println!("{text}");
            println!("{OK_LINE}");
            0
        }
        Err(e) => {
            eprintln!("plinth-native-step: error: {e}");
            1
        }
    })
}

/// Does the step in `work`. Returns the text the step "printed". Progress goes to stdout, at most twice a second.
pub fn run(spec: &Spec, work: &Path) -> Result<String> {
    let last = Mutex::new(Instant::now() - Duration::from_secs(1));
    let hooks = requant::Hooks {
        cancelled: &|| false, // the converter ends the process (the job) when the person cancels
        progress: &|done, total, what| {
            let mut l = last.lock().unwrap();
            if l.elapsed() >= Duration::from_millis(500) {
                *l = Instant::now();
                println!("{what} {done}/{total}");
            }
        },
        wrote: &|_| Ok(()), // the converter counts the work folder against the disk budget while the process runs
    };
    match spec {
        Spec::Requant { version, shards, key, trunk, down } => {
            let plan = crate::basalt::requant_plan(version, shards, *trunk, *down)?;
            let idx = requant::run(&plan, shards, work, key, &hooks)?;
            Ok(format!("requant: {} tensors, {} bytes, worst error {:.3} steps, relative rms {:.5}", idx.tensors.len(), idx.file_bytes, idx.quality.max_error_steps, idx.quality.relative_rms()))
        }
        Spec::Mtp { shards, layer, vocab_txt } => {
            let plan = crate::basalt::mtp::plan(&crate::basalt::shard_tables(shards)?, *layer).map_err(|why| Error::Unsupported(format!("Plinth cannot make the MTP drafter from this model file: {why}.")))?;
            let r = crate::basalt::mtp::run(&plan, shards, work, vocab_txt, &hooks)?;
            Ok(format!("mtp: {} tensors, {} bytes BF16, {} draft vocabulary ids", r.tensors.len(), r.bf16_bytes, r.draft_vocab_ids))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spec_travels_through_the_environment_unchanged() {
        let s = Spec::Mtp { shards: vec![PathBuf::from("m/a-00001.gguf"), PathBuf::from("m/a-00002.gguf")], layer: 40, vocab_txt: PathBuf::from("x/vocab.txt") };
        let (k, v) = s.env();
        assert_eq!(k, SPEC_ENV);
        assert_eq!(serde_json::from_str::<Spec>(&v).unwrap(), s);
        let r = Spec::Requant {
            version: "v0.7.1".into(),
            shards: vec![PathBuf::from("a")],
            key: "k".into(),
            trunk: Some(40),
            down: crate::basalt::requant::DownChoice::Q5_1,
        };
        assert_eq!(serde_json::from_str::<Spec>(&r.env().1).unwrap(), r);
        assert!(r.env().1.contains("\"op\":\"requant\""));
    }

    #[test]
    fn a_process_that_is_not_the_helper_is_left_alone() {
        // the test binary was not started with the helper argument
        assert!(maybe_run().is_none());
    }
}
