//! The split probe (`plinth_engines::multigpu::read_split_in`) against a stand-in engine (`examples/fake_strata.rs`, built by
//! `cargo test`): the build that prints the flag's grammar takes `--layer-split`, the build that answers `unknown argument` does not,
//! an answer about `--serve` decides nothing, and the answer is written down once per build so a preview reads it without running the
//! engine. No model is read, no engine server starts and nothing leaves the machine.
//!
//! The evidence is the real `strata.exe` `0.1.77` output (`strata-0.1.77-layer-split.md`): `--serve --layer-split bogus` prints the
//! grammar line that lists `auto`, `--help` never prints the flag, and an `--gpu 0,1` start without the flag loaded on one card.

use std::path::PathBuf;

use plinth_engines::multigpu;

fn example(name: &str) -> PathBuf {
    let me = std::env::current_exe().unwrap();
    for a in me.ancestors().skip(1) {
        let p = a.join("examples").join(name);
        if p.is_file() {
            return p;
        }
    }
    panic!("{name} was not found above {}: run `cargo test -p plinth-engines` (it builds the examples)", me.display());
}

/// A build folder whose `strata.exe` is the stand-in, and the stand-in's own answer file beside it.
struct Fixture {
    _tmp: tempfile::TempDir,
    dir: PathBuf,
    exe: PathBuf,
}

impl Fixture {
    fn new(answer: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("engines").join("strata").join("0.1.77-cuda13");
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("strata.exe");
        std::fs::copy(example("fake_strata.exe"), &exe).unwrap();
        let f = Self { _tmp: tmp, dir, exe };
        std::fs::write(f.exe.with_file_name("fake_strata.split"), format!("{answer}\n")).unwrap();
        f
    }

    /// What the stand-in was started with (one line per run), in order.
    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.exe.with_file_name("fake_strata.calls")).map(|t| t.lines().map(String::from).collect()).unwrap_or_default()
    }

    fn written_answer(&self) -> PathBuf {
        self.dir.join("plinth-gpu-split-strata.exe.json")
    }
}

#[test]
fn a_build_that_prints_the_grammar_takes_the_flag_and_the_answer_is_written_down_for_a_preview() {
    let f = Fixture::new("supported");
    assert_eq!(multigpu::known_split_in(&f.dir, &f.exe), None, "nothing is known before the build is asked");
    // the smallest set that reaches the split parser, in this order: no model argument, no card, no server
    assert_eq!(multigpu::read_split_in(&f.dir, &f.exe), Some(true), "the grammar line it prints lists `auto`");
    assert_eq!(f.calls(), ["split --serve --layer-split bogus"], "the probe is exactly the split parser's smallest argument set");
    // written down for the build as it is now, so a preview (another process) decides the same launch without running it
    assert!(f.written_answer().is_file(), "{}", f.written_answer().display());
    assert_eq!(multigpu::known_split_in(&f.dir, &f.exe), Some(true));
    assert_eq!(multigpu::read_split_in(&f.dir, &f.exe), Some(true));
    assert_eq!(f.calls().len(), 1, "a remembered answer means the build is not asked again");
}

#[test]
fn a_build_that_says_unknown_argument_does_not_take_the_flag() {
    let f = Fixture::new("unsupported");
    assert_eq!(multigpu::read_split_in(&f.dir, &f.exe), Some(false), "`unknown argument: --layer-split` is the build's own no");
    assert!(f.written_answer().is_file(), "a no is an answer too, and a preview reads it");
    assert_eq!(multigpu::known_split_in(&f.dir, &f.exe), Some(false));
    assert_eq!(f.calls().len(), 1);
}

#[test]
fn an_answer_about_another_flag_or_no_answer_at_all_decides_nothing_and_writes_nothing() {
    // a build that does not even know `--serve` is not a no about `--layer-split`: unknown, and the launch stays the honest one card
    let f = Fixture::new("unknown-serve");
    assert_eq!(multigpu::read_split_in(&f.dir, &f.exe), None);
    assert!(!f.written_answer().is_file(), "an unknown is not a fact of the build: {}", f.written_answer().display());
    assert_eq!(multigpu::known_split_in(&f.dir, &f.exe), None);
    // and a program that exits without saying anything is not asked again in the same process either
    let quiet = Fixture::new("silent");
    assert_eq!(multigpu::read_split_in(&quiet.dir, &quiet.exe), None);
    assert!(!quiet.written_answer().is_file());
}

#[test]
fn a_changed_executable_is_another_build_and_is_asked_again() {
    let f = Fixture::new("supported");
    assert_eq!(multigpu::read_split_in(&f.dir, &f.exe), Some(true));
    assert_eq!(f.calls().len(), 1);
    // the file changed (a rebuild): the written answer is for the old one, so it is not read as this build's
    let mut bytes = std::fs::read(&f.exe).unwrap();
    bytes.push(0);
    std::fs::write(&f.exe, bytes).unwrap();
    let answer = std::fs::read_to_string(f.written_answer()).unwrap();
    assert!(answer.contains("strata.exe"), "{answer}");
    assert_eq!(multigpu::known_split_in(&f.dir, &f.exe), None, "an answer for another size of the file is another build's");
    assert_eq!(multigpu::read_split_in(&f.dir, &f.exe), Some(true));
    assert_eq!(f.calls().len(), 2, "the new build was asked once");
}

/// The probe reads the build's answer, never its `--help`: the real 0.1.77 help prints `--layer-split` only inside other flags'
/// descriptions, which is why the help probe recorded nothing and `--gpu 0,1` alone loaded on one card.
#[test]
fn the_real_help_of_the_build_is_not_read_as_a_split_answer() {
    let help = "  --gpu LIST           run on these GPUs, comma-separated nvidia-smi/PCI indices (default: every\n                       visible one); sets CUDA_VISIBLE_DEVICES/CUDA_DEVICE_ORDER inside the engine,\n  --trim-stage-weights an explicit --layer-split: each GPU loads only its own layers' dense weights\n";
    assert_eq!(multigpu::split_answer(help), None);
}
