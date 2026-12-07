//! Plinth's own heavy conversion steps run as a helper process that the converter starts suspended inside the job (see
//! `docs/conversion-memory.md`). This starts the stand-in host (`examples/native_step_host.rs`, which calls
//! `native_step::maybe_run` as `plinth` and the desktop app do) through the launcher, with the same limits as a conversion.
//! Nothing here reads a model.

#![cfg(windows)]

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use plinth_engines::job::{JobObject, MemoryLimits};
use plinth_engines::native_step::{Spec, ARG, OK_LINE, SPEC_ENV};

fn host() -> PathBuf {
    let me = std::env::current_exe().unwrap();
    for a in me.ancestors().skip(1) {
        let p = a.join("examples").join("native_step_host.exe");
        if p.is_file() {
            return p;
        }
    }
    panic!("native_step_host.exe was not found above {}: run `cargo test -p plinth-engines` (it builds the examples)", me.display());
}

/// Runs the host as the helper, started by the launcher into a job with the conversion limits (the job tests prove membership and the
/// ceiling); returns its exit code, stdout and stderr.
fn run_as_helper(spec: Option<&Spec>, work: &std::path::Path) -> (i32, String, String) {
    let job = JobObject::with_memory_limits(MemoryLimits::for_conversion(16 << 30)).unwrap();
    let mut cmd = Command::new(host());
    cmd.arg(ARG).current_dir(work).env_remove(SPEC_ENV).stdout(Stdio::piped()).stderr(Stdio::piped());
    if let Some(s) = spec {
        let (k, v) = s.env();
        cmd.env(k, v);
    }
    let mut child = job.spawn(&mut cmd, 0x0800_0000).expect("the limits can be applied");
    let (mut out, mut err) = (String::new(), String::new());
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    child.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    let code = child.wait().unwrap().code().unwrap_or(-1);
    (code, out, err)
}

#[test]
fn the_helper_started_by_the_launcher_and_only_a_finished_step_prints_the_ok_line() {
    let t = tempfile::tempdir().unwrap();
    // a step that cannot be done (the model file is not there): exit code 1, a reason, no ok line
    let spec = Spec::Mtp { shards: vec![t.path().join("missing-00001-of-00002.gguf"), t.path().join("missing-00002-of-00002.gguf")], layer: 40, vocab_txt: t.path().join("vocab.txt") };
    let (code, out, err) = run_as_helper(Some(&spec), t.path());
    assert_eq!(code, 1, "{out}{err}");
    assert!(!out.contains(OK_LINE), "{out}");
    assert!(err.contains("plinth-native-step: error"), "{err}");
}

#[test]
fn a_helper_without_a_step_description_fails_and_a_normal_start_is_left_alone() {
    let t = tempfile::tempdir().unwrap();
    let (code, out, err) = run_as_helper(None, t.path());
    assert_eq!(code, 1, "{out}{err}");
    assert!(err.contains("PLINTH_NATIVE_STEP is not set") && !out.contains(OK_LINE), "{out}{err}");
    // started without the helper argument, the host carries on with its own work
    let o = Command::new(host()).output().unwrap();
    assert!(o.status.success() && String::from_utf8_lossy(&o.stdout).contains("not the helper"));
}
