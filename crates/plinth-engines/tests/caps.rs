//! The capability core (`plinth_engines::caps`) against a stand-in engine (`examples/fake_strata.rs`, built by `cargo test`) and a small
//! control tree written into a temporary folder. The control self-test needs a real Python (`PLINTH_TEST_PYTHON`, else `python` or `py` on
//! the PATH; with none those tests say so and pass). No model is read, no engine is started, nothing leaves the machine.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

use plinth_engines::caps::probe::{self, Runner, StartupKind};
use plinth_engines::caps::record::{self, RECORD_FILE};
use plinth_engines::caps::verified::{Entry, Table};
use plinth_engines::caps::{self, Cap, Evidence, Mode, Tri};
use plinth_engines::{engine_build, EngineId, InstalledBuild, Library};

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

fn python() -> Option<PathBuf> {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(p) = std::env::var("PLINTH_TEST_PYTHON") {
        candidates.push(p);
    }
    candidates.extend(["python".to_string(), "py".to_string()]);
    plinth_runtime::dialogs::no_system_error_dialogs();
    candidates.into_iter().find(|c| Command::new(c).arg("--version").output().map(|o| o.status.success()).unwrap_or(false)).map(PathBuf::from)
}

/// A library with one Strata build whose `strata-q4-lite.exe` is the stand-in, and a model file next to it.
struct Fixture {
    _tmp: tempfile::TempDir,
    lib: Library,
    dir: PathBuf,
    exe: PathBuf,
    model: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        Self::with_components(serde_json::json!({}))
    }

    /// A build that carries `version` in its name and its `engine.json`, and nothing else that says what it can do.
    fn versioned(version: &str) -> Self {
        Self::with_version(version, serde_json::json!({}))
    }

    fn with_components(components: serde_json::Value) -> Self {
        Self::with_version("0.1.77", components)
    }

    fn with_version(version: &str, components: serde_json::Value) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let lib = Library::new(tmp.path().join("lib"));
        let dir = lib.root().join("engines").join("strata").join(format!("{version}-cuda13"));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("strata-q4-lite.exe");
        std::fs::copy(example("fake_strata.exe"), &exe).unwrap();
        std::fs::write(
            dir.join("engine.json"),
            serde_json::json!({
                "engine": "strata", "version": version, "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-q4-lite.exe",
                "bin_dir": "", "components": components, "imported_from": null, "created_at": "2026-12-08T00:00:00.000Z"
            })
            .to_string(),
        )
        .unwrap();
        let model = tmp.path().join("models").join("Qwen4-Test.strata");
        std::fs::create_dir_all(model.parent().unwrap()).unwrap();
        Self { _tmp: tmp, lib, dir, exe, model }
    }

    fn says(&self, first_line: &str) {
        std::fs::write(&self.model, format!("{first_line}\nthe rest of a model file is never read\n")).unwrap();
    }

    fn build(&self) -> InstalledBuild {
        engine_build::installed_from(&self.dir).expect("the fixture build")
    }

    /// How many times the stand-in was started by `--info <model>`.
    fn info_calls(&self) -> usize {
        let mut p = self.model.clone().into_os_string();
        p.push(".calls");
        std::fs::read_to_string(PathBuf::from(p)).map(|t| t.lines().count()).unwrap_or(0)
    }

    /// What the stand-in answers to `--features` (a `features ...` line, `old`, `silent` or `hang`); without this it exits 1.
    fn features(&self, answer: &str) {
        std::fs::write(self.exe.with_file_name("fake_strata.features"), format!("{answer}\n")).unwrap();
    }

    /// How many times the stand-in was started with `--features`.
    fn features_calls(&self) -> usize {
        std::fs::read_to_string(self.exe.with_file_name("fake_strata.calls")).map(|t| t.lines().filter(|l| *l == "features").count()).unwrap_or(0)
    }

    fn record_path(&self) -> PathBuf {
        self.dir.join(RECORD_FILE)
    }

    fn record(&self) -> serde_json::Value {
        serde_json::from_slice(&std::fs::read(self.record_path()).unwrap()).unwrap()
    }
}

fn quick() -> Runner {
    Runner { timeout: Duration::from_secs(20) }
}

fn run(f: &Fixture, model: Option<&Path>, mode: Mode, table: &Table) -> caps::Caps {
    caps::resolve(&f.lib, &f.build(), model, mode, table, &quick())
}

/// Every file and folder under `dir` with its size and modification time: what a call left behind.
fn tree(dir: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            let m = e.metadata().unwrap();
            if m.is_dir() {
                out.insert(format!("{rel}/"), String::new());
                walk(base, &p, out);
            } else {
                out.insert(rel, format!("{} bytes, modified {:?}", m.len(), m.modified().ok()));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

const IMAGES_ON: &str = "arch=qwen4exp_q4_lite images=1 mtp=1 serve=1 batch_slots=4";
const IMAGES_OFF: &str = "arch=qwen4exp_q4_lite images=0 mtp=1 serve=1 batch_slots=4";

// ---- what the engine says -------------------------------------------------------------------------------------------------------

#[test]
fn an_engine_that_says_images_1_reads_pictures_and_the_evidence_is_its_own_line() {
    let f = Fixture::new();
    f.says(IMAGES_ON);
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    let fact = c.get(Cap::NativeVision);
    assert_eq!(fact.state, Tri::Yes, "{fact:?}");
    match &fact.evidence {
        Evidence::EngineSaid { probe, line } => {
            assert!(probe.contains("--info") && probe.contains("--kv"), "{probe}");
            assert_eq!(line, IMAGES_ON);
        }
        other => panic!("the engine said it, but the evidence is {other:?}"),
    }
    assert!(c.enabled(Cap::NativeVision));
    // the other words the engine said are kept as they were, per model
    let model = c.models.values().next().expect("the model is in the answer");
    assert!(model.asked);
    assert_eq!(model.level.raw.get("mtp").map(String::as_str), Some("1"));
    assert_eq!(model.level.raw.get("serve").map(String::as_str), Some("1"));
    assert_eq!(model.level.raw.get("batch_slots").map(String::as_str), Some("4"));
    // what the engine answered "yes" to is a fact about the build too
    assert_eq!(c.build.facts[&Cap::NativeVision].state, Tri::Yes);
    assert!(c.recorded && f.record_path().is_file());
}

#[test]
fn images_0_is_a_no_for_that_model_and_says_nothing_about_the_build() {
    let f = Fixture::new();
    f.says(IMAGES_OFF);
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    assert_eq!(c.get(Cap::NativeVision).state, Tri::No);
    assert!(matches!(c.get(Cap::NativeVision).evidence, Evidence::EngineSaid { .. }));
    assert!(!c.enabled(Cap::NativeVision));
    assert_eq!(c.build.facts[&Cap::NativeVision].state, Tri::Unknown, "a model without a picture file does not say what the engine cannot do");
}

#[test]
fn an_engine_that_cannot_be_asked_and_is_not_in_the_table_is_unknown_and_can_try_with_a_warning() {
    let f = Fixture::new();
    f.says("old"); // exits 2: `strata-q4-lite: unknown option <path>`
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    let fact = c.get(Cap::NativeVision);
    assert_eq!(fact.state, Tri::Unknown, "a failed question is not a no: {fact:?}");
    assert_eq!(fact.evidence, Evidence::None);
    assert!(c.enabled(Cap::NativeVision), "unknown allows an attempt");
    let policy = Cap::NativeVision.unknown_policy();
    assert!(policy.assume && policy.reason.len() > 40);
    assert!(c.sentence(Cap::NativeVision).contains(policy.reason), "{}", c.sentence(Cap::NativeVision));
    let model = c.models.values().next().unwrap();
    assert!(!model.asked && model.why.as_deref().unwrap_or("").contains("unknown option"), "{model:?}");
    // an exit 0 with no arch= line, and an answer that never comes, are cannot-be-asked too
    for (first, why) in [("silent", "no arch= line"), ("hang", "did not answer")] {
        let f = Fixture::new();
        f.says(first);
        let c = caps::resolve(&f.lib, &f.build(), Some(&f.model), Mode::Preview, &Table::default(), &Runner { timeout: Duration::from_millis(1500) });
        assert_eq!(c.get(Cap::NativeVision).state, Tri::Unknown);
        assert!(c.models.values().next().unwrap().why.as_deref().unwrap_or("").contains(why), "{first}: {:?}", c.models);
    }
}

#[test]
fn the_same_engine_added_to_the_table_is_no_with_the_proof_as_evidence() {
    let f = Fixture::new();
    f.says("old");
    let sha = plinth_engines::download::sha256_file(&f.exe).unwrap();
    let table = Table::new(vec![Entry {
        exe_sha256: sha.clone(),
        control_digest: None,
        cap: Cap::NativeVision,
        state: Tri::No,
        note: "the stand-in".into(),
        proof: "accepts --vision and reads nothing (measured by the test)".into(),
    }]);
    let c = run(&f, Some(&f.model), Mode::Record, &table);
    let fact = c.get(Cap::NativeVision);
    assert_eq!(fact.state, Tri::No);
    match fact.evidence {
        Evidence::Verified { exe_sha256, proof, .. } => {
            assert_eq!(exe_sha256, sha);
            assert!(proof.contains("reads nothing"));
        }
        other => panic!("{other:?}"),
    }
    assert!(!c.enabled(Cap::NativeVision));
    // the table is looked up live: another exe is not in it
    let other = Fixture::new();
    other.says("old");
    std::io::Write::write_all(&mut std::fs::OpenOptions::new().append(true).open(&other.exe).unwrap(), b"x").unwrap();
    assert_eq!(run(&other, Some(&other.model), Mode::Preview, &table).get(Cap::NativeVision).state, Tri::Unknown);
}

#[test]
fn what_the_engine_said_beats_the_table_and_a_declaration_never_decides() {
    let f = Fixture::new();
    f.says(IMAGES_ON);
    let sha = plinth_engines::download::sha256_file(&f.exe).unwrap();
    let table = Table::new(vec![Entry { exe_sha256: sha, control_digest: None, cap: Cap::NativeVision, state: Tri::No, note: "n".into(), proof: "p".into() }]);
    let c = run(&f, Some(&f.model), Mode::Preview, &table);
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Yes, "engine said > verified");
    assert!(matches!(c.get(Cap::NativeVision).evidence, Evidence::EngineSaid { .. }));

    // BUILD.json says "vision": "gpu-cuda13" and nothing else is known: still unknown, with the declaration shown beside it
    let f = Fixture::new();
    std::fs::write(f.dir.join("BUILD.json"), r#"{ "version": "0.1.77", "vision": "gpu-cuda13" }"#).unwrap();
    let c = run(&f, None, Mode::Preview, &Table::default());
    let fact = c.get(Cap::NativeVision);
    assert_eq!(fact.state, Tri::Unknown, "a declaration is not evidence: {fact:?}");
    assert_eq!(fact.evidence, Evidence::None);
    assert!(c.enabled(Cap::NativeVision));
    assert!(
        fact.declared.iter().any(|d| matches!(d, Evidence::Declared { file, key, value } if file == "BUILD.json" && key == "vision" && value.starts_with("gpu-cuda13"))),
        "{fact:?}"
    );
    assert!(c.sentence(Cap::NativeVision).contains("BUILD.json says vision"));
}

const FEATURES_077: &str = "features vision=1 mtp=1 loop=1 parallel=1 serve=1 dflash2=1 version=0.1.77";

fn verified_no_for(f: &Fixture) -> Table {
    let sha = plinth_engines::download::sha256_file(&f.exe).unwrap();
    Table::new(vec![Entry { exe_sha256: sha, control_digest: None, cap: Cap::NativeVision, state: Tri::No, note: "the stand-in".into(), proof: "measured by the test".into() }])
}

#[test]
fn what_features_says_beats_a_verified_no_for_the_same_exe_and_the_version_decides_nothing() {
    let f = Fixture::new();
    f.features(FEATURES_077);
    let table = verified_no_for(&f);
    // no model file at all: `--features` is a question about the build
    let c = run(&f, None, Mode::Record, &table);
    let fact = c.get(Cap::NativeVision);
    assert_eq!(fact.state, Tri::Yes, "engine said > verified: {fact:?}");
    match &fact.evidence {
        Evidence::EngineSaid { probe, line } => {
            assert!(probe.ends_with("--features"), "{probe}");
            assert_eq!(line, FEATURES_077, "the line as the engine printed it, which carries its own version for the person reading");
        }
        other => panic!("{other:?}"),
    }
    assert!(c.sentence(Cap::NativeVision).contains("version=0.1.77"));
    for cap in [Cap::Mtp, Cap::Parallel, Cap::Serve] {
        assert_eq!(c.get(cap).state, Tri::Yes, "{cap:?}");
        assert!(matches!(c.get(cap).evidence, Evidence::EngineSaid { .. }), "{cap:?}");
        assert!(c.enabled(cap));
    }
    // the rest is kept raw, and it is a fact of the build: nothing under `models`
    for (k, v) in [("loop", "1"), ("dflash2", "1"), ("version", "0.1.77"), ("vision", "1")] {
        assert_eq!(c.build.raw.get(k).map(String::as_str), Some(v), "{k}");
    }
    assert!(c.models.is_empty());
    let r = f.record();
    assert_eq!(r["features"]["asked"], true);
    assert_eq!(r["raw"]["version"], "0.1.77");
    assert!(r["models"].as_object().unwrap().is_empty());
    assert!(r["observations"].as_array().unwrap().iter().any(|o| o["cap"] == "native_vision" && o["state"] == "yes" && o["evidence"]["kind"] == "engine_said"));

    // the version is never read to decide: the same words with another version, and with a "lower" one, decide the same
    for (line, state) in [("features vision=1 version=0.0.1", Tri::Yes), ("features vision=1 version=9.9.9", Tri::Yes), ("features vision=0 version=9.9.9", Tri::No)] {
        let g = Fixture::new();
        g.features(line);
        assert_eq!(run(&g, None, Mode::Preview, &Table::default()).get(Cap::NativeVision).state, state, "{line}");
    }
}

#[test]
fn features_vision_0_is_a_no_the_engine_said_itself() {
    let f = Fixture::new();
    f.features("features vision=0 mtp=0 loop=1 parallel=0 serve=1 version=0.1.80");
    let c = run(&f, None, Mode::Preview, &Table::default());
    let fact = c.get(Cap::NativeVision);
    assert_eq!(fact.state, Tri::No);
    assert!(matches!(fact.evidence, Evidence::EngineSaid { .. }));
    assert!(!c.enabled(Cap::NativeVision) && !c.enabled(Cap::Mtp) && c.enabled(Cap::Serve));
    // a word the line does not carry stays unknown, and unknown follows the policy
    let g = Fixture::new();
    g.features("features vision=1 version=0.1.77");
    let c = run(&g, None, Mode::Preview, &Table::default());
    assert_eq!(c.get(Cap::Mtp).state, Tri::Unknown);
    assert!(!c.enabled(Cap::Mtp));
}

#[test]
fn an_engine_that_does_not_know_features_is_unknown_and_never_no_and_the_table_still_answers() {
    for answer in ["old", "silent", "hang"] {
        let f = Fixture::new();
        f.features(answer);
        let runner = Runner { timeout: Duration::from_millis(1500) };
        let c = caps::resolve(&f.lib, &f.build(), None, Mode::Preview, &Table::default(), &runner);
        for cap in [Cap::NativeVision, Cap::Mtp, Cap::Parallel, Cap::Serve] {
            assert_eq!(c.get(cap).state, Tri::Unknown, "{answer} {cap:?}");
            assert_eq!(c.get(cap).evidence, Evidence::None, "{answer}: nothing the engine said");
        }
        assert!(c.enabled(Cap::NativeVision));
        assert!(c.notes.iter().any(|n| n.contains("--features")), "{answer}: {:?}", c.notes);
        // and the measured table still decides for this exe
        assert_eq!(caps::resolve(&f.lib, &f.build(), None, Mode::Preview, &verified_no_for(&f), &runner).get(Cap::NativeVision).state, Tri::No, "{answer}");
    }
    // an exit 2 "unknown option" is recorded as such, with the reason
    let f = Fixture::new();
    f.features("old");
    caps::of(&f.lib, &f.build(), Mode::Record);
    let r = f.record();
    assert_eq!(r["features"]["asked"], false);
    assert!(r["features"]["why"].as_str().unwrap().contains("unknown option --features"), "{r}");
    // no sidecar at all: the stand-in exits 1 for a question it does not know
    let g = Fixture::new();
    assert_eq!(run(&g, None, Mode::Preview, &Table::default()).get(Cap::NativeVision).state, Tri::Unknown);
}

#[test]
fn features_is_asked_once_per_build_and_before_info_and_both_answers_are_kept() {
    let f = Fixture::new();
    f.features("features vision=0 mtp=1 loop=1 parallel=1 serve=1 version=0.1.77");
    f.says(IMAGES_ON);
    let first = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    assert_eq!((f.features_calls(), f.info_calls()), (1, 1));
    // the build said vision=0 for itself and the model said images=1: both are in the record, each where it belongs
    let r = f.record();
    assert!(r["observations"].as_array().unwrap().iter().any(|o| o["cap"] == "native_vision" && o["state"] == "no"), "{r}");
    let model = r["models"].as_object().unwrap().values().next().unwrap();
    assert_eq!(model["observations"][0]["state"], "yes");
    assert_eq!(model["raw"]["images"], "1");
    assert!(model["raw"].get("loop").is_none(), "the build's words are not copied under the model");
    assert_eq!(first.get(Cap::Mtp).state, Tri::Yes);
    // a valid record answers without starting the exe again, with or without a model
    caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Preview);
    caps::of(&f.lib, &f.build(), Mode::Preview);
    assert_eq!(f.features_calls(), 1, "a valid record is read, `--features` is not asked again");
    // records made under the earlier rules are ignored and ask again
    let mut r = f.record();
    r["rules"] = serde_json::json!(1);
    r.as_object_mut().unwrap().remove("features");
    std::fs::write(f.record_path(), r.to_string()).unwrap();
    let c = caps::of(&f.lib, &f.build(), Mode::Record);
    assert!(!c.from_record && f.features_calls() == 2, "{:?}", c.notes);
    assert_eq!(f.record()["rules"], record::RULES);
    assert!(record::RULES >= 2);
}

#[test]
fn only_a_strata_build_is_asked_features() {
    let f = Fixture::new();
    f.features(FEATURES_077);
    // the same exe as a PolyStrata build: not asked, nothing recorded about it
    let poly = f.lib.root().join("engines").join("polystrata").join("0.1.66-cuda13");
    std::fs::create_dir_all(&poly).unwrap();
    std::fs::copy(&f.exe, poly.join("strata-poly.exe")).unwrap();
    std::fs::copy(f.exe.with_file_name("fake_strata.features"), poly.join("fake_strata.features")).unwrap();
    std::fs::write(
        poly.join("engine.json"),
        serde_json::json!({
            "engine": "polystrata", "version": "0.1.66", "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": "strata-poly.exe",
            "bin_dir": "", "components": {}, "imported_from": null, "created_at": "2026-12-08T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    let build = engine_build::installed_from(&poly).expect("the polystrata build");
    let c = caps::of(&f.lib, &build, Mode::Record);
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Unknown);
    assert_eq!(f.features_calls(), 0);
    assert!(serde_json::from_slice::<serde_json::Value>(&std::fs::read(poly.join(RECORD_FILE)).unwrap()).unwrap()["features"].is_null());
}
#[test]
fn a_start_up_line_with_images_0_never_says_no_even_after_an_engine_said_yes() {
    // the 0.1.77 native engine prints images=0 when it was started without --vision and images=1 with it
    const WITHOUT: &str = "[strata] arch=qwen4exp_q4_lite images=0 mtp=1 serve=1 batch_slots=4";
    const WITH: &str = "[strata] arch=qwen4exp_q4_lite images=1 mtp=1 serve=1 batch_slots=4";
    let f = Fixture::new();
    let c = caps::record_startup(&f.lib, &f.build(), &[WITHOUT.to_string()]).unwrap();
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Unknown, "pictures were not asked for: that is not a no");
    assert!(f.record()["observations"].as_array().unwrap().iter().all(|o| o["cap"] != "native_vision"), "nothing is recorded as a statement about pictures");
    assert_eq!(c.build.raw["images"], "0", "it is kept as the engine said it");
    // with the picture file the same engine says yes, and a later start without it does not take that back
    let c = caps::record_startup(&f.lib, &f.build(), &[WITH.to_string()]).unwrap();
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Yes);
    let c = caps::record_startup(&f.lib, &f.build(), &[WITHOUT.to_string()]).unwrap();
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Yes, "images=0 never sets No: {:?}", c.get(Cap::NativeVision));
    // and the same for a decision made over a verified No: only a yes can change it
    let g = Fixture::new();
    let c = caps::resolve(&g.lib, &g.build(), None, Mode::Preview, &verified_no_for(&g), &Runner { timeout: Duration::from_secs(5) });
    assert_eq!(c.get(Cap::NativeVision).state, Tri::No);
    caps::record_startup(&g.lib, &g.build(), &[WITHOUT.to_string()]).unwrap();
    let c = caps::resolve(&g.lib, &g.build(), None, Mode::Preview, &verified_no_for(&g), &Runner { timeout: Duration::from_secs(5) });
    assert!(matches!(c.get(Cap::NativeVision).evidence, Evidence::Verified { .. }), "{:?}", c.get(Cap::NativeVision));
}

#[test]
fn a_native_start_with_a_missing_vision_file_says_so_and_that_is_the_only_evidence_for_it() {
    const LINE: &str = "[vision] pictures are off: Failed to open .strata file: D:\\models\\Vision.strata (os error 2)";
    let parsed = probe::parse_startup([LINE, "[vision] pictures are off: you did not give --vision"]);
    assert_eq!(parsed.len(), 1, "only the line that says it could not open the file: {parsed:#?}");
    assert_eq!(parsed[0].kind, StartupKind::VisionFileMissing);
    let f = Fixture::new();
    // unknown until an engine says it, and unknown means "check the file before the start" (assume false)
    let c = caps::of(&f.lib, &f.build(), Mode::Preview);
    assert_eq!(c.get(Cap::NativeVisionMissingFileDegrades).state, Tri::Unknown);
    assert!(!c.enabled(Cap::NativeVisionMissingFileDegrades));
    assert!(c.sentence(Cap::NativeVisionMissingFileDegrades).contains("checks that the file is there"));
    let c = caps::record_startup(&f.lib, &f.build(), &[LINE.to_string()]).expect("the line states a fact");
    let fact = c.get(Cap::NativeVisionMissingFileDegrades);
    assert_eq!(fact.state, Tri::Yes);
    assert!(matches!(&fact.evidence, Evidence::EngineSaid { probe, line } if probe == "start-up line" && line.starts_with("pictures are off: Failed to open")), "{fact:?}");
    assert!(c.enabled(Cap::NativeVisionMissingFileDegrades));
    // it is about the native route: it says nothing about pictures being readable, nor about the GGUF route's control
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Unknown);
    assert_eq!(c.get(Cap::VisionSectionFatal).state, Tri::Unknown);
    // a valid record keeps it
    assert_eq!(caps::of(&f.lib, &f.build(), Mode::Preview).get(Cap::NativeVisionMissingFileDegrades).state, Tri::Yes);
    // the GGUF route's fact is named for its route
    assert!(Cap::VisionSectionFatal.label().starts_with("GGUF route"));
    assert!(Cap::VisionSectionFatal.unknown_policy().reason.contains("GGUF route"));
    assert!(Cap::NativeVisionMissingFileDegrades.label().starts_with("native route"));
}
#[test]
fn the_real_0_1_77_start_up_log_lines_are_read() {
    // verbatim from the engine (the samples of a 0.1.77 native `--serve`, without, with, and with a missing --vision file)
    const NO_VISION: &str = "INFO engine=strata-q4-lite-serve-0 arch=qwen4exp_q4_lite backend=cuda model=Qwen4-35B-A3B-Compact-abliterated.strata layers=40 vocab=248320 chunk=512 session_reuse=1 tier=A vram_ranks=256 host_ranks=0 spec=off images=0 loop=0 vram_experts=10240 host_experts=0 embed_host=1";
    const WITH_VISION: &str = "INFO engine=strata-q4-lite-serve-0 arch=qwen4exp_q4_lite backend=cuda model=Qwen4-35B-A3B-Compact-abliterated.strata layers=40 vocab=248320 chunk=512 session_reuse=1 tier=A vram_ranks=256 host_ranks=0 spec=off images=1 loop=0 vram_experts=10240 host_experts=0 embed_host=1";
    const MISSING: &str = "[vision] pictures are off: Failed to open .strata file: D:\\none\\Qwen4-35B-A3B-Vision.strata";
    let f = probe::parse_startup(["READY 2048 stop", MISSING, NO_VISION, "model Qwen4-35B-A3B-Compact tier compact format strata_v1.2 geometry q4_lite, 894 trunk tensors"]);
    assert_eq!(f.len(), 2, "{f:#?}");
    assert_eq!(f[0].kind, StartupKind::VisionFileMissing);
    assert_eq!(f[1].kind, StartupKind::Info);
    assert_eq!((f[1].pairs["images"].as_str(), f[1].pairs["arch"].as_str()), ("0", "qwen4exp_q4_lite"));
    assert!(!f[1].pairs.contains_key("model") && !f[1].pairs.contains_key("engine"), "what program and which model are not facts of the build");
    // started with the picture file: a yes. Started without it, or with a missing one: nothing decided, and the missing file is its own fact
    let a = Fixture::new();
    assert_eq!(caps::record_startup(&a.lib, &a.build(), &[WITH_VISION.to_string()]).unwrap().get(Cap::NativeVision).state, Tri::Yes);
    let b = Fixture::new();
    let c = caps::record_startup(&b.lib, &b.build(), &[MISSING.to_string(), NO_VISION.to_string()]).unwrap();
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Unknown);
    assert_eq!(c.get(Cap::NativeVisionMissingFileDegrades).state, Tri::Yes);
    let d = Fixture::new();
    let c = caps::record_startup(&d.lib, &d.build(), &[NO_VISION.to_string()]).unwrap();
    assert_eq!((c.get(Cap::NativeVision).state, c.get(Cap::NativeVisionMissingFileDegrades).state), (Tri::Unknown, Tri::Unknown));
}
// ---- the Strata shim and the cost of asking for a plan --------------------------------------------------------------------------

use plinth_engines::strata::caps_shim;

#[test]
fn the_engines_word_decides_pictures_and_the_version_in_its_name_does_not() {
    // an imported build named 0.1.74 whose exe says vision=1 reads pictures: the name is not consulted
    let old_name = Fixture::versioned("0.1.74");
    old_name.features("features vision=1 mtp=1 loop=1 parallel=1 serve=1 version=0.1.74");
    let fact = caps_shim::native_vision(&old_name.lib, &old_name.build());
    assert_eq!(fact.state, Tri::Yes, "{fact:?}");
    assert!(matches!(fact.evidence, Evidence::EngineSaid { .. }));
    assert_eq!(old_name.build().build.version, "0.1.74");

    // a build named 0.1.99 that cannot be asked and is nobody's measured build: unknown, with a warning
    let new_name = Fixture::versioned("0.1.99");
    new_name.features("old");
    let fact = caps_shim::native_vision(&new_name.lib, &new_name.build());
    assert_eq!(fact.state, Tri::Unknown, "{fact:?}");
    let sentence = caps::sentence_of(Cap::NativeVision, &fact);
    assert!(sentence.starts_with("not known:") && sentence.contains("Plinth cannot tell whether this engine reads pictures"), "{sentence}");
    assert!(!sentence.contains("0.1.99"), "{sentence}");

    // an engine that says vision=0 is a no whatever it is called
    let no = Fixture::versioned("0.1.99");
    no.features("features vision=0 mtp=1 version=0.1.99");
    assert_eq!(caps_shim::native_vision(&no.lib, &no.build()).state, Tri::No);

    // the decision's own words, from the real fact, on a plan
    let table = verified_no_for(&old_name);
    let beaten = caps::fact_with(&old_name.lib, &old_name.build(), Cap::NativeVision, Mode::Preview, &table, &Runner { timeout: Duration::from_secs(5) });
    assert_eq!(beaten.state, Tri::Yes, "what the engine says beats the table for the same exe");
}

#[test]
fn a_plan_with_no_record_asks_only_features_once_and_writes_nothing() {
    let f = Fixture::new();
    f.features(FEATURES_077);
    let runner = Runner { timeout: Duration::from_secs(5) };
    let before = tree(f.lib.root());
    let first = caps::fact_with(&f.lib, &f.build(), Cap::NativeVision, Mode::Preview, &Table::default(), &runner);
    assert_eq!(first.state, Tri::Yes);
    assert_eq!(f.features_calls(), 1, "only the one question the plan needs");
    // the second plan of this process is answered from memory
    let second = caps::fact_with(&f.lib, &f.build(), Cap::NativeVision, Mode::Preview, &Table::default(), &runner);
    assert_eq!(second.state, Tri::Yes);
    assert_eq!(f.features_calls(), 1, "not asked again");
    // and so is every other capability the engine states about itself
    assert_eq!(caps::fact_with(&f.lib, &f.build(), Cap::Serve, Mode::Preview, &Table::default(), &runner).state, Tri::Yes);
    assert_eq!(f.features_calls(), 1);
    // nothing was written: no record, no file in the library, the build folder is as it was apart from the stand-in's own counter
    assert!(!f.record_path().exists());
    let strip = |mut t: BTreeMap<String, String>| {
        t.retain(|k, _| !k.ends_with(".calls"));
        t
    };
    assert_eq!(strip(tree(f.lib.root())), strip(before));

    // a changed exe is another key: it is asked again
    let mut exe = std::fs::OpenOptions::new().append(true).open(&f.exe).unwrap();
    std::io::Write::write_all(&mut exe, b"\0").unwrap();
    drop(exe);
    caps::fact_with(&f.lib, &f.build(), Cap::NativeVision, Mode::Preview, &Table::default(), &runner);
    assert_eq!(f.features_calls(), 2);

    // with a valid record the plan reads it and does not start the engine at all
    let g = Fixture::new();
    g.features(FEATURES_077);
    caps::of(&g.lib, &g.build(), Mode::Record);
    let asked = g.features_calls();
    assert_eq!(caps::fact_with(&g.lib, &g.build(), Cap::NativeVision, Mode::Preview, &Table::default(), &runner).state, Tri::Yes);
    assert_eq!(g.features_calls(), asked, "a valid record answers");
}

#[test]
fn a_plan_that_cannot_ask_the_engine_hashes_the_exe_for_the_table_and_only_then() {
    let f = Fixture::new();
    f.features("old");
    let table = verified_no_for(&f);
    let runner = Runner { timeout: Duration::from_secs(5) };
    let fact = caps::fact_with(&f.lib, &f.build(), Cap::NativeVision, Mode::Preview, &table, &runner);
    assert_eq!(fact.state, Tri::No, "the table answers for the exe the engine did not answer for");
    assert!(matches!(fact.evidence, Evidence::Verified { .. }));
    assert!(!f.record_path().exists());
    // a capability the engine cannot state about itself (a control quirk) is not answered by `--features`: the whole probe set runs in memory
    let c = caps::fact_with(&f.lib, &f.build(), Cap::BareVisionLast, Mode::Preview, &table, &runner);
    assert_eq!(c.state, Tri::Unknown, "this build has no control to ask");
    assert!(!f.record_path().exists());
}
#[test]
fn the_unknown_policy_of_every_capability_says_what_plinth_does() {
    for cap in Cap::ALL {
        let p = cap.unknown_policy();
        assert!(p.reason.len() > 30 && p.reason.ends_with('.'), "{cap:?}: {}", p.reason);
        assert!(!cap.key().is_empty() && !cap.label().is_empty());
    }
    assert!(!Cap::GgufVisionNeedsFamilyName.unknown_policy().assume);
    for cap in [Cap::NativeVision, Cap::NativeVisionKeptByControl, Cap::BareVisionLast, Cap::VisionSectionFatal] {
        assert!(cap.unknown_policy().assume, "{cap:?}");
    }
}

// ---- the record --------------------------------------------------------------------------------------------------------------------

#[test]
fn a_valid_record_is_read_without_running_the_exe_and_a_stale_key_probes_again() {
    let f = Fixture::new();
    f.says(IMAGES_ON);
    let first = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    assert!(!first.from_record && first.recorded);
    assert_eq!(f.info_calls(), 1);

    // the record is valid: same answer, the exe is not run, in both modes and with or without the model
    for mode in [Mode::Record, Mode::Preview] {
        let again = caps::of_with_model(&f.lib, &f.build(), &f.model, mode);
        assert!(again.from_record, "{:?}", again.notes);
        assert_eq!(again.get(Cap::NativeVision), first.get(Cap::NativeVision));
    }
    assert!(caps::of(&f.lib, &f.build(), Mode::Preview).from_record);
    assert_eq!(f.info_calls(), 1, "a valid record answers without starting the exe");

    // the shape of the record
    let r = f.record();
    assert_eq!(r["schema"], 1);
    assert_eq!(r["rules"], record::RULES);
    for k in ["exe_sha256", "exe_size", "exe_mtime_ns", "control_digest"] {
        assert!(r["key"].get(k).is_some(), "key.{k}: {r}");
    }
    assert_eq!(r["key"]["exe_sha256"].as_str().unwrap().len(), 64);
    let model = r["models"].as_object().unwrap().values().next().unwrap();
    assert_eq!(model["observations"][0]["cap"], "native_vision");
    assert_eq!(model["observations"][0]["evidence"]["kind"], "engine_said");
    assert!(model["observations"][0]["at"].as_str().unwrap().ends_with('Z'));

    // 1. the exe's size changed
    let mut exe = std::fs::OpenOptions::new().append(true).open(&f.exe).unwrap();
    std::io::Write::write_all(&mut exe, b"\0").unwrap();
    drop(exe);
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    assert!(!c.from_record && f.info_calls() == 2, "a changed exe is probed again: {:?}", c.notes);
    assert!(c.notes.iter().any(|n| n.contains("size changed")), "{:?}", c.notes);

    // 2. only its modification time changed
    let when = SystemTime::now() - Duration::from_secs(3600);
    std::fs::OpenOptions::new().write(true).open(&f.exe).unwrap().set_modified(when).unwrap();
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    assert!(!c.from_record && f.info_calls() == 3, "{:?}", c.notes);
    assert!(c.notes.iter().any(|n| n.contains("modification time")), "{:?}", c.notes);
    assert!(caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record).from_record);
    assert_eq!(f.info_calls(), 3);

    // 3. the rules were bumped since the record was made: an older number is ignored
    let mut r = f.record();
    r["rules"] = serde_json::json!(record::RULES - 1);
    std::fs::write(f.record_path(), r.to_string()).unwrap();
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    assert!(!c.from_record && f.info_calls() == 4, "{:?}", c.notes);
    assert!(c.notes.iter().any(|n| n.contains("rules")), "{:?}", c.notes);
    assert_eq!(f.record()["rules"], record::RULES, "and the record is made again under the rules of now");

    // 4. a model file that changed is asked about again; one that did not is not
    f.says(IMAGES_OFF);
    std::fs::OpenOptions::new().write(true).open(&f.model).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7200)).unwrap();
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    assert!(c.from_record && f.info_calls() == 5, "the exe is the same, the file is not");
    assert_eq!(c.get(Cap::NativeVision).state, Tri::No);

    // a record that is not JSON, or has another schema, is not used and not trusted
    std::fs::write(f.record_path(), b"{ not json").unwrap();
    assert!(!caps::of(&f.lib, &f.build(), Mode::Preview).from_record);
}

#[test]
fn a_preview_probes_in_memory_and_writes_nothing_in_the_build_or_the_library() {
    let f = Fixture::new();
    f.says(IMAGES_ON);
    std::fs::write(f.dir.join("BUILD.json"), "{}").unwrap();
    let before = (tree(f.lib.root()), tree(f.model.parent().unwrap()));
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Preview);
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Yes, "the probes ran");
    assert!(!c.recorded && !c.from_record);
    assert!(!f.record_path().exists(), "no plinth-caps.json after a preview");
    // `.calls` is the stand-in's own count beside the model; everything else must be as it was
    let strip = |mut t: BTreeMap<String, String>| {
        t.retain(|k, _| !k.ends_with(".calls"));
        t
    };
    assert_eq!((tree(f.lib.root()), strip(tree(f.model.parent().unwrap()))), (before.0, strip(before.1)));
    assert!(!std::fs::read_dir(&f.dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("plinth-caps")));
    // and without a model
    let _ = caps::of(&f.lib, &f.build(), Mode::Preview);
    assert!(!f.record_path().exists());
    // a Preview that finds a valid record reads it and still writes nothing
    caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    let kept = std::fs::read(f.record_path()).unwrap();
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Preview);
    assert!(c.from_record && c.recorded);
    assert_eq!(std::fs::read(f.record_path()).unwrap(), kept);
}

#[test]
fn a_preview_leaves_the_app_data_folder_as_it_was() {
    // `PLINTH_DATA_DIR` is where the app-data folder (`%APPDATA%\Plinth`) is for this process. Only this test sets it and it is set to a
    // temporary folder, so a write anywhere under it would show; the owner's real folder is never named.
    let f = Fixture::new();
    f.says(IMAGES_ON);
    let data = f._tmp.path().join("app-data");
    std::fs::create_dir_all(&data).unwrap();
    std::env::set_var("PLINTH_DATA_DIR", &data);
    let before = tree(&data);
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Preview);
    let _ = caps::of(&f.lib, &f.build(), Mode::Preview);
    std::env::remove_var("PLINTH_DATA_DIR");
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Yes, "the probes ran");
    assert_eq!(tree(&data), before, "a preview wrote under the app-data folder");
    assert!(before.is_empty(), "nothing was there to begin with");
}
#[test]
fn writing_the_record_does_not_make_a_verified_build_fail_its_check() {
    let f = Fixture::new();
    f.says(IMAGES_ON);
    let upstream = plinth_engines::build_manifest::Upstream::new("owner/repo", "v1", vec![], plinth_engines::update::ChecksumTrust::Pinned);
    plinth_engines::build_manifest::write(&f.dir, EngineId::Strata, "0.1.77", upstream).unwrap();
    plinth_engines::build_manifest::verify(&f.dir).expect("the build verifies before");
    let c = caps::of_with_model(&f.lib, &f.build(), &f.model, Mode::Record);
    assert!(c.recorded && f.record_path().is_file());
    plinth_engines::build_manifest::verify(&f.dir).expect("and still verifies with plinth-caps.json beside it");
    // the manifest does not list the record, nor the file it is written through
    let m = match plinth_engines::build_manifest::read(&f.dir) {
        plinth_engines::build_manifest::ManifestState::Present(m) => m,
        other => panic!("{other:?}"),
    };
    assert!(m.files.iter().all(|x| !x.path.contains("plinth-caps")), "{:?}", m.files);
    assert!(record::is_record_name(RECORD_FILE) && record::is_record_name("plinth-caps.json.123.456.tmp"));
    assert!(!record::is_record_name("plinth-caps.json.bak") && !record::is_record_name("engine.json"));
    // any other added file is still caught
    std::fs::write(f.dir.join("extra.txt"), b"x").unwrap();
    assert!(plinth_engines::build_manifest::verify(&f.dir).is_err());
}

#[test]
fn a_downloaded_build_takes_the_exe_sha_from_its_manifest_and_an_imported_one_is_hashed_once() {
    let f = Fixture::new();
    let upstream = plinth_engines::build_manifest::Upstream::new("owner/repo", "v1", vec![], plinth_engines::update::ChecksumTrust::Pinned);
    plinth_engines::build_manifest::write(&f.dir, EngineId::Strata, "0.1.77", upstream).unwrap();
    // the manifest's word is taken: a recognisable value that the file itself would never hash to shows no hashing took place
    let path = f.dir.join(plinth_engines::build_manifest::MANIFEST_FILE);
    let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for file in m["files"].as_array_mut().unwrap() {
        if file["path"] == "strata-q4-lite.exe" {
            file["sha256"] = serde_json::json!("ab".repeat(32));
        }
    }
    std::fs::write(&path, m.to_string()).unwrap();
    let c = caps::of(&f.lib, &f.build(), Mode::Preview);
    assert_eq!(c.exe_sha256, "ab".repeat(32), "the manifest says it, so the exe is not hashed again");

    // no manifest: hashed, and the record keeps it (valid again without a second hash: the key is size and time)
    let g = Fixture::new();
    let real = plinth_engines::download::sha256_file(&g.exe).unwrap();
    let c = caps::of(&g.lib, &g.build(), Mode::Record);
    assert_eq!(c.exe_sha256, real);
    assert_eq!(g.record()["key"]["exe_sha256"], real.as_str());
}

#[test]
fn an_import_records_the_build_in_the_library_and_leaves_the_source_alone() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("proto");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::copy(example("fake_strata.exe"), src.join("strata-q4-lite.exe")).unwrap();
    let before = tree(&src);
    let lib = Library::new(t.path().join("lib"));
    let meta = engine_build::BuildMeta {
        build: plinth_engines::BuildRef { engine: EngineId::Strata, version: "0.1.77".into(), backend: plinth_engines::Backend::Cuda13 },
        commit: None,
        server_exe_rel: PathBuf::from("strata-q4-lite.exe"),
        linked_components: vec![],
        external_components: vec![],
        library_components: vec![],
        imported_from: src.clone(),
    };
    let items = [engine_build::LinkItem { from: src.clone(), to: PathBuf::from(".") }];
    let b = engine_build::import_build(&lib, &meta, &items, &plinth_engines::NoProgress).unwrap();
    assert!(b.root.join(RECORD_FILE).is_file(), "an import writes the record");
    assert_eq!(tree(&src), before, "nothing is written where the build came from");
    let c = caps::of(&lib, &b, Mode::Preview);
    assert!(c.from_record && c.recorded);
    assert_eq!(c.exe_sha256, plinth_engines::download::sha256_file(&src.join("strata-q4-lite.exe")).unwrap());
}

// ---- the start-up line ---------------------------------------------------------------------------------------------------------

#[test]
fn the_startup_parser_reads_a_strata_facts_line_a_features_line_and_basalts_weights_line() {
    let lines = [
        "loading the model (the first start takes a minute or two) ...",
        "[strata] starting the engine: reading the model's weights ...",
        "[strata] arch=qwen4exp_q4_lite images=1 mtp=1 serve=1 batch_slots=4",
        "features vision=1 mtp=1 loop=1 parallel=1 serve=1 dflash2=1 version=0.1.77",
        "[server] weights  loaded, ctx=4096 images=off",
        "ready: http://127.0.0.1:61521/v1  (OpenAI: /v1/chat/completions, context 1536 tokens)",
        "weights loaded, ctx=2048 images=off",
    ];
    let f = probe::parse_startup(lines.iter().copied());
    assert_eq!(f.len(), 4, "{f:#?}");
    assert_eq!(f[0].kind, StartupKind::Info);
    assert_eq!(f[0].line, "arch=qwen4exp_q4_lite images=1 mtp=1 serve=1 batch_slots=4");
    assert_eq!(f[0].pairs["images"], "1");
    assert_eq!(f[0].pairs["batch_slots"], "4");
    assert_eq!(f[1].kind, StartupKind::Features);
    assert_eq!(f[1].pairs["vision"], "1");
    assert_eq!(f[2].kind, StartupKind::BasaltWeights);
    assert_eq!((f[2].pairs["ctx"].as_str(), f[2].pairs["images"].as_str()), ("4096", "off"));
    assert_eq!(f[3].pairs["ctx"], "2048");
    assert!(probe::parse_startup(["nothing here", "[x] ready: http://127.0.0.1:1/v1", "a=b but not a facts line"]).is_empty());
    // upstream's parse_info: the first line that starts with arch=, words with no = skipped, a failure has none
    let (line, pairs) = probe::parse_info("noise\narch=q images=1 junk mtp=0\narch=other images=0").unwrap();
    assert_eq!((line.as_str(), pairs["images"].as_str(), pairs["mtp"].as_str(), pairs.contains_key("junk")), ("arch=q images=1 junk mtp=0", "1", "0", false));
    assert!(probe::parse_info("images=1 but no arch").is_none());
}

#[test]
fn a_start_up_line_the_engine_printed_is_recorded_as_what_the_engine_said() {
    let f = Fixture::new();
    // a start with no record yet: the record is made first, then the line is added to it
    let c = caps::record_startup(&f.lib, &f.build(), &["noise".to_string(), format!("[strata] {IMAGES_ON}")]).expect("the line states facts");
    let fact = c.get(Cap::NativeVision);
    assert_eq!(fact.state, Tri::Yes);
    assert!(matches!(&fact.evidence, Evidence::EngineSaid { probe, line } if probe == "start-up line" && line == IMAGES_ON), "{fact:?}");
    assert_eq!(c.build.raw["mtp"], "1");
    assert_eq!(f.record()["raw"]["batch_slots"], "4");
    // a line with images=0 says what that start did, not what the engine cannot do: it is kept raw and decides nothing
    let g = Fixture::new();
    let c = caps::record_startup(&g.lib, &g.build(), &[IMAGES_OFF.to_string()]).unwrap();
    assert_eq!(c.get(Cap::NativeVision).state, Tri::Unknown);
    assert_eq!(c.build.raw["images"], "0");
    // Basalt's line is kept raw and decides nothing in this phase
    let h = Fixture::new();
    let c = caps::record_startup(&h.lib, &h.build(), &["[server] weights  loaded, ctx=4096 images=off".to_string()]).unwrap();
    assert_eq!((c.build.raw["images"].as_str(), c.build.raw["ctx"].as_str()), ("off", "4096"));
    assert!(Cap::ALL.iter().all(|cap| c.get(*cap).state == Tri::Unknown), "Basalt's line decides nothing yet");
    // nothing stated, nothing written
    let k = Fixture::new();
    assert!(caps::record_startup(&k.lib, &k.build(), &["ready".to_string()]).is_none());
    assert!(!k.record_path().exists());
    // the supervisor hands the head of the engine's log to the parser
    let run = tempfile::tempdir().unwrap();
    std::fs::write(run.path().join("stdout.log"), format!("loading ...\n{IMAGES_ON}\n")).unwrap();
    std::fs::write(run.path().join("stderr.log"), "weights loaded, ctx=2048 images=off\n").unwrap();
    let lines = plinth_engines::supervisor::startup_lines(run.path());
    assert_eq!(probe::parse_startup(lines.iter().map(String::as_str)).len(), 2);
    assert!(plinth_engines::supervisor::startup_lines(&run.path().join("nope")).is_empty());
}

#[test]
fn what_the_engine_said_at_start_up_beats_what_the_table_measured_and_a_newer_line_replaces_an_older_one() {
    let f = Fixture::new();
    let sha = plinth_engines::download::sha256_file(&f.exe).unwrap();
    let table = Table::new(vec![Entry { exe_sha256: sha, control_digest: None, cap: Cap::NativeVision, state: Tri::No, note: "n".into(), proof: "p".into() }]);
    assert_eq!(run(&f, None, Mode::Preview, &table).get(Cap::NativeVision).state, Tri::No);
    caps::record_startup(&f.lib, &f.build(), &[IMAGES_ON.to_string()]).unwrap();
    assert_eq!(run(&f, None, Mode::Preview, &table).get(Cap::NativeVision).state, Tri::Yes);
    caps::record_startup(&f.lib, &f.build(), &["features vision=0 mtp=1 parallel=0 serve=1".to_string()]).unwrap();
    let c = run(&f, None, Mode::Preview, &table);
    assert_eq!(c.get(Cap::NativeVision).state, Tri::No, "the newer line of the same kind wins");
    assert_eq!((c.get(Cap::Mtp).state, c.get(Cap::Parallel).state, c.get(Cap::Serve).state), (Tri::Yes, Tri::No, Tri::Yes));
    assert_eq!(f.record()["observations"].as_array().unwrap().iter().filter(|o| o["cap"] == "native_vision").count(), 1);
}

// ---- the verified table --------------------------------------------------------------------------------------------------------

#[test]
fn the_built_in_table_holds_the_measured_pinned_build_and_no_version_strings() {
    let t = Table::builtin();
    assert_eq!(t.entries().len(), 1, "only what was measured");
    let e = &t.entries()[0];
    assert_eq!((e.cap, e.state), (Cap::NativeVision, Tri::No));
    assert_eq!(e.exe_sha256, "50aa17af940a5825db019c0718a259eeee3c03649ffbf3e780f7177034dea03f");
    assert!(e.proof.contains("accepts --vision and reads nothing") && e.proof.contains("PR #12"), "{}", e.proof);
    for e in t.entries() {
        for text in [&e.note, &e.proof] {
            let digits: Vec<char> = text.chars().collect();
            let dotted = digits.windows(3).any(|w| w[0].is_ascii_digit() && w[1] == '.' && w[2].is_ascii_digit());
            assert!(!dotted, "a version string in the table: {text}");
        }
    }
    assert!(t.find(Cap::NativeVision, &e.exe_sha256.to_uppercase(), None).is_some());
    assert!(t.find(Cap::NativeVision, "00", None).is_none() && t.find(Cap::Mtp, &e.exe_sha256, None).is_none() && t.find(Cap::NativeVision, "", None).is_none());
    // an entry about the control's code applies only to that code
    let control = Table::new(vec![Entry { exe_sha256: "aa".into(), control_digest: Some("cc".into()), cap: Cap::BareVisionLast, state: Tri::No, note: String::new(), proof: String::new() }]);
    assert!(control.find(Cap::BareVisionLast, "aa", Some("cc")).is_some());
    assert!(control.find(Cap::BareVisionLast, "aa", Some("dd")).is_none() && control.find(Cap::BareVisionLast, "aa", None).is_none());
}

// ---- the control's own code ---------------------------------------------------------------------------------------------------

const FAMILY_PY: &str = r#"
TAG = "fake-family-"
GGUF_BUILDS = ("Q4",)
def build_of_model_name(name):
    return "Q4" if str(name or "").lower() == TAG + "q4" else None
"#;

/// The control before it learned to read a vision section: the flag stays only for the family's own name, and the filter eats the token
/// after `--vision`.
const OLD_KIND_PY: &str = r#"
from strata_control import qwen4_family
def _without(args, flags):
    out, i = [], 0
    while i < len(args):
        if args[i] in flags:
            i += 2 if i + 1 < len(args) and not str(args[i + 1]).startswith("--") else 1
            continue
        out.append(args[i])
        i += 1
    return out
def extra_args(cfg, base_args, exe=None, *, announce=True):
    args = list(base_args)
    if "--vision" in args and qwen4_family.build_of_model_name(cfg.get("model_name")) is None:
        args = _without(args, ("--vision",))
    return args
"#;

/// The control after: a usable vision section keeps the flag whatever the name, a missing picture file is left out with the flag, and the
/// filter drops only the flags it is given.
const NEW_KIND_PY: &str = r#"
import os
def _without(args, flags):
    return [a for a in args if a not in flags]
def mmproj_gone(cfg):
    section = cfg.get("vision")
    return isinstance(section, dict) and bool(section.get("mmproj")) and not os.path.isfile(section["mmproj"])
def extra_args(cfg, base_args, exe=None, *, announce=True):
    args = list(base_args)
    if mmproj_gone(cfg):
        args = _without(args, ("--vision",))
    return args
"#;

/// A control that refuses a vision section whose picture file is missing.
const REFUSING_KIND_PY: &str = r#"
import os
def _without(args, flags):
    return [a for a in args if a not in flags]
def mmproj_gone(cfg):
    section = cfg.get("vision")
    return isinstance(section, dict) and not os.path.isfile(section["mmproj"])
def extra_args(cfg, base_args, exe=None, *, announce=True):
    if mmproj_gone(cfg):
        raise SystemExit("the picture file is gone")
    return list(base_args)
"#;

fn control_tree(root: &Path, kind: Option<&str>) -> PathBuf {
    let dir = root.join("control");
    std::fs::create_dir_all(dir.join("serve")).unwrap();
    std::fs::create_dir_all(dir.join("strata_control")).unwrap();
    std::fs::write(dir.join("serve").join("__init__.py"), "").unwrap();
    std::fs::write(dir.join("strata_control").join("__init__.py"), "").unwrap();
    std::fs::write(dir.join("strata_control").join("qwen4_family.py"), FAMILY_PY).unwrap();
    std::fs::write(dir.join("strata_control").join("not_imported.py"), "# nothing imports this").unwrap();
    if let Some(k) = kind {
        std::fs::write(dir.join("serve").join("qwen4_kind.py"), k).unwrap();
    }
    dir
}

/// A fixture whose build has `py` as its Python and a control folder (inside the fixture's own temporary folder) with `kind` as
/// `serve/qwen4_kind.py`.
fn with_control(py: &Path, kind: Option<&str>) -> (Fixture, PathBuf) {
    let f = Fixture::new();
    let ctl = control_tree(f._tmp.path(), kind);
    let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(f.dir.join("engine.json")).unwrap()).unwrap();
    raw["components"] = serde_json::json!({ "python": py.to_string_lossy(), "control_dir": ctl.to_string_lossy() });
    std::fs::write(f.dir.join("engine.json"), raw.to_string()).unwrap();
    (f, ctl)
}

fn states(c: &caps::Caps) -> [Tri; 3] {
    [c.get(Cap::GgufVisionNeedsFamilyName).state, c.get(Cap::BareVisionLast).state, c.get(Cap::VisionSectionFatal).state]
}

#[test]
fn the_control_self_test_reads_both_behaviours_of_each_fact_from_the_controls_own_code() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    // the old control: the name matters, the filter eats the word, and no function says what a missing picture file does
    let (f, ctl) = with_control(&py, Some(OLD_KIND_PY));
    let before = tree(&ctl);
    let c = caps::of(&f.lib, &f.build(), Mode::Record);
    assert_eq!(states(&c), [Tri::Yes, Tri::Yes, Tri::Unknown], "{:?}", c.notes);
    match c.get(Cap::GgufVisionNeedsFamilyName).evidence {
        Evidence::ControlSaid { function, input, output } => {
            assert_eq!(function, "serve.qwen4_kind.extra_args");
            assert!(input.contains("fake-family-q4") && input.contains("plinth-caps-alias"), "{input}");
            assert!(output.contains("kept for the family key: true") && output.contains("kept for the alias: false"), "{output}");
        }
        other => panic!("{other:?}"),
    }
    let fatal = c.get(Cap::VisionSectionFatal);
    assert!(matches!(&fatal.evidence, Evidence::ControlSaid { output, .. } if output.contains("mmproj_gone")), "an unknown that says what was tried: {fatal:?}");
    assert!(c.enabled(Cap::VisionSectionFatal), "unknown is applied the careful way");
    assert_eq!(tree(&ctl), before, "the control folder is as it was: no bytecode, no file");
    // the record names the files the answer depends on, and the digest covers exactly those
    let r = f.record();
    let files: Vec<&str> = r["control"]["files"].as_array().unwrap().iter().map(|x| x.as_str().unwrap()).collect();
    assert_eq!(files, ["serve/__init__.py", "serve/qwen4_kind.py", "strata_control/__init__.py", "strata_control/qwen4_family.py"]);
    assert_eq!(r["control"]["state"], "ran");
    assert_eq!(r["key"]["control_digest"].as_str().unwrap().len(), 64);

    // a file the self-test did not import changes: the record holds; one it imported changes: the record is stale
    let again = caps::of(&f.lib, &f.build(), Mode::Preview);
    assert!(again.from_record);
    std::fs::write(ctl.join("strata_control").join("not_imported.py"), "# changed").unwrap();
    assert!(caps::of(&f.lib, &f.build(), Mode::Preview).from_record, "a file nothing imported does not matter");
    std::fs::write(ctl.join("serve").join("qwen4_kind.py"), NEW_KIND_PY).unwrap();
    let c = caps::of(&f.lib, &f.build(), Mode::Record);
    assert!(!c.from_record && c.notes.iter().any(|n| n.contains("control file")), "{:?}", c.notes);
    // and the new control says the other thing for each fact
    assert_eq!(states(&c), [Tri::No, Tri::No, Tri::No], "{:?}", c.notes);

    // a control that keeps the flag for the alias says the name does not matter (this tree keeps it either way: it is not a fact)
    let (f, _) = with_control(&py, Some(&NEW_KIND_PY.replace("    if mmproj_gone(cfg):\n        args = _without(args, (\"--vision\",))\n", "")));
    let c = caps::of(&f.lib, &f.build(), Mode::Preview);
    assert_eq!(c.get(Cap::GgufVisionNeedsFamilyName).state, Tri::No, "{:?}", c.get(Cap::GgufVisionNeedsFamilyName));
    assert_eq!(c.get(Cap::VisionSectionFatal).state, Tri::Unknown, "it keeps --vision for a missing file: not a statement");

    // a control that refuses a missing picture file
    let (f, _) = with_control(&py, Some(REFUSING_KIND_PY));
    let c = caps::of(&f.lib, &f.build(), Mode::Preview);
    assert_eq!(c.get(Cap::VisionSectionFatal).state, Tri::Yes, "{:?}", c.get(Cap::VisionSectionFatal));
}

#[test]
fn a_control_with_a_module_missing_is_unknown_for_every_fact_and_not_an_error() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let (f, _) = with_control(&py, None); // no serve/qwen4_kind.py
    let c = caps::of(&f.lib, &f.build(), Mode::Record);
    assert_eq!(states(&c), [Tri::Unknown; 3]);
    for cap in [Cap::GgufVisionNeedsFamilyName, Cap::BareVisionLast, Cap::VisionSectionFatal] {
        assert!(matches!(&c.get(cap).evidence, Evidence::ControlSaid { output, .. } if output.contains("serve.qwen4_kind could not be imported")), "{cap:?}: {:?}", c.get(cap));
    }
    assert_eq!(f.record()["control"]["state"], "ran", "the self-test ran; the tree had nothing to say");
    // a control folder without the other module, and one that is not Python at all
    let (g, ctl) = with_control(&py, Some(OLD_KIND_PY));
    std::fs::remove_file(ctl.join("strata_control").join("qwen4_family.py")).unwrap();
    assert_eq!(states(&caps::of(&g.lib, &g.build(), Mode::Preview)), [Tri::Unknown; 3]);
    // a build with no Python or no control folder: nothing is run, the self-test is "not available", and the facts are unknown
    let h = Fixture::new();
    let c = caps::of(&h.lib, &h.build(), Mode::Record);
    assert_eq!(states(&c), [Tri::Unknown; 3]);
    assert_eq!(h.record()["control"]["state"], "not_available");
    assert!(h.record()["key"]["control_digest"].is_null());
}

#[test]
fn the_control_self_test_that_cannot_run_is_a_note_and_not_a_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let ctl = control_tree(tmp.path(), Some(OLD_KIND_PY));
    let not_python = tmp.path().join("python.exe");
    std::fs::copy(example("fake_strata.exe"), &not_python).unwrap(); // a program that is not a Python: it exits 1
    let f = Fixture::with_components(serde_json::json!({ "python": not_python.to_string_lossy(), "control_dir": ctl.to_string_lossy() }));
    let c = caps::of(&f.lib, &f.build(), Mode::Record);
    assert_eq!(states(&c), [Tri::Unknown; 3]);
    assert!(c.notes.iter().any(|n| n.contains("control self-test did not run")), "{:?}", c.notes);
    assert_eq!(f.record()["control"]["state"], "failed");
    // it is not tried again at every start: the record holds until the control or the exe changes
    assert!(caps::of(&f.lib, &f.build(), Mode::Preview).from_record);
    assert!(probe::parse_selftest("no marker here").is_none());
    assert!(probe::control_selftest(Path::new("no-such-python.exe"), &ctl, &quick()).is_err());
}

// ---- the native route: does the control keep `--vision` for this pack, under the name and the view Plinth gives it ----------------

const NATIVE_FAMILY_PY: &str = r#"
import os
from strata_control import shape_engine
TAG = "qwen4-35b-a3b-"
BUILDS = ("Compact", "Balanced", "Ultra")
SHAPE = "q4_lite"
MODEL_FILES = {"qwen4-35b-a3b-compact.strata": "Compact", "qwen4-35b-a3b-balanced.strata": "Balanced", "qwen4-35b-a3b-ultra.strata": "Ultra"}
def build_of_file(path):
    return MODEL_FILES.get(os.path.basename(str(path)).lower())
def build_of_model_name(name):
    n = str(name or "").lower()
    for b in BUILDS:
        if n == TAG + b.lower():
            return b
    return None
def installed_engine_version():
    return shape_engine.installed(SHAPE)
def vision_ready(build):
    v = installed_engine_version()
    return bool(build) and bool(v) and tuple(int(x) for x in v.split(".")) >= (0, 1, 75)
"#;

const NATIVE_SHAPE_ENGINE_PY: &str = r#"
import os, json
from pathlib import Path
def root(shape, components):
    return Path(components) / "shapes" / shape
def installed(shape, components=None):
    components = components or os.environ.get("STRATA_COMPONENTS_DIR")
    if not components:
        return None
    base = root(shape, components) / "engine"
    if not base.is_dir():
        return None
    for d in sorted(base.iterdir()):
        m = d / "engine-component.json"
        if m.is_file():
            return str(json.loads(m.read_text(encoding="utf-8-sig")).get("version"))
    return None
"#;

const NATIVE_ENGINE_COMPONENT_PY: &str = r#"
from pathlib import Path
def engine_dir(root):
    return Path(root) / "engine"
"#;

/// The control that drops `--vision` unless the model name is one of its builds and it sees an engine of 0.1.75 or newer.
const NATIVE_KIND_PY: &str = r#"
from strata_control import qwen4_family
def extra_args(cfg, base_args, exe=None, *, announce=True):
    args = list(base_args)
    if "--vision" in args and not qwen4_family.vision_ready(qwen4_family.build_of_model_name(cfg.get("model_name"))):
        i = args.index("--vision")
        del args[i:i + 2]
    return args
"#;

/// A newer control (0.1.83's main route, or a usable vision section) that keeps `--vision` for any alias: no family name rewrite is needed.
const NATIVE_KEEP_ALIAS_KIND_PY: &str = r#"
def extra_args(cfg, base_args, exe=None, *, announce=True):
    return list(base_args)
"#;

/// A control whose picture rule is backend-aware: it drops `--vision` on SYCL (an explicit unsupported backend).
const NATIVE_BACKEND_KIND_PY: &str = r#"
def extra_args(cfg, base_args, exe=None, *, announce=True):
    args = list(base_args)
    if cfg.get("backend") == "sycl" and "--vision" in args:
        i = args.index("--vision")
        del args[i:i + 2]
    return args
"#;

const KNOWN_PACK: &str = "Qwen4-35B-A3B-Compact.strata";

/// A fixture whose build has the Python `py`, a control tree that knows the native route, and an `engine-component.json` that says
/// `engine_version`; the pack is `pack_name` in its models folder.
fn native_fixture(py: &Path, engine_version: &str, pack_name: &str) -> (Fixture, PathBuf, PathBuf) {
    let (f, ctl) = with_control(py, Some(NATIVE_KIND_PY));
    let sc = ctl.join("strata_control");
    std::fs::write(sc.join("qwen4_family.py"), NATIVE_FAMILY_PY).unwrap();
    std::fs::write(sc.join("shape_engine.py"), NATIVE_SHAPE_ENGINE_PY).unwrap();
    std::fs::write(sc.join("engine_component.py"), NATIVE_ENGINE_COMPONENT_PY).unwrap();
    std::fs::write(f.dir.join("engine-component.json"), format!(r#"{{"version":"{engine_version}","files":[]}}"#)).unwrap();
    let pack = f.model.with_file_name(pack_name);
    std::fs::write(&pack, b"a pack").unwrap();
    (f, ctl, pack)
}

#[test]
fn the_control_keeps_vision_for_the_family_name_and_the_view_and_the_answer_is_asked_in_memory() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let (f, ctl, pack) = native_fixture(&py, "0.1.77", KNOWN_PACK);
    let (lib_before, ctl_before) = (tree(f.lib.root()), tree(&ctl));
    let got = caps::pack_caps_with(&f.lib, &f.build(), &pack, Mode::Preview, &quick());
    assert_eq!(got.kept.state, Tri::Yes, "{:?}", got.kept);
    assert_eq!(got.family_model_name.as_deref(), Some("qwen4-35b-a3b-compact"));
    match &got.kept.evidence {
        Evidence::ControlSaid { function, output, .. } => {
            assert_eq!(function, "serve.qwen4_kind.extra_args");
            assert!(output.contains("--vision kept") && output.contains("the control's own build_of_file") && output.contains("engine 0.1.77"), "{output}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(tree(f.lib.root()), lib_before, "a plan writes nothing in the library (not even the components folder)");
    assert_eq!(tree(&ctl), ctl_before, "and nothing in the control folder");
    assert!(!plinth_engines::strata::components::view_dir(&f.lib, &f.build()).exists());

    // a start records the answer for this file, with the name the control read, and a plan after it reads that
    let rec = caps::pack_caps_with(&f.lib, &f.build(), &pack, Mode::Record, &quick());
    assert_eq!((rec.kept.state, rec.family_model_name.as_deref()), (Tri::Yes, Some("qwen4-35b-a3b-compact")));
    let raw = f.record().to_string();
    assert!(raw.contains("native_vision_kept_by_control") && raw.contains("control_family_model_name") && raw.contains("the control's own build_of_file"), "{raw}");
    let again = caps::pack_caps_with(&f.lib, &f.build(), &pack, Mode::Preview, &quick());
    assert_eq!((again.kept.state, again.family_model_name.as_deref()), (Tri::Yes, Some("qwen4-35b-a3b-compact")));
    assert!(again.kept.at.is_some(), "it came from the record");
}

#[test]
fn the_control_drops_vision_when_it_sees_an_older_engine_or_does_not_know_the_pack() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    // the engine is too old for the control's picture rule
    let (f, _, pack) = native_fixture(&py, "0.1.74", KNOWN_PACK);
    let got = caps::pack_caps_with(&f.lib, &f.build(), &pack, Mode::Preview, &quick());
    assert_eq!(got.kept.state, Tri::No, "{:?}", got.kept);
    assert!(matches!(&got.kept.evidence, Evidence::ControlSaid { output, .. } if output.contains("--vision dropped") && output.contains("engine 0.1.74")), "{:?}", got.kept);
    // a file name the control does not know and Plinth has no name for: the alias stays, so the control drops the flag
    let (g, _, pack) = native_fixture(&py, "0.1.77", "Some-Other-Pack.strata");
    let got = caps::pack_caps_with(&g.lib, &g.build(), &pack, Mode::Preview, &quick());
    assert_eq!((got.kept.state, got.family_model_name), (Tri::No, None));
    assert!(matches!(&got.kept.evidence, Evidence::ControlSaid { output, .. } if output.contains("no family name")), "{:?}", got.kept);
    // a manifest that is not there: the control sees no engine
    let (h, _, pack) = native_fixture(&py, "0.1.77", KNOWN_PACK);
    std::fs::remove_file(h.dir.join("engine-component.json")).unwrap();
    let got = caps::pack_caps_with(&h.lib, &h.build(), &pack, Mode::Preview, &quick());
    assert_eq!(got.kept.state, Tri::No, "{:?}", got.kept);
}

/// Issue #386: SC117's renamed Balanced-v3 and Ultra packs are not in the control's exact `MODEL_FILES`, but their names start with
/// the control's own family tag and a build word. The family name lets control 0.1.77 keep `--vision`; an unrelated or similar
/// name must not be guessed, and an older engine still gets a No.
#[test]
fn renamed_build_packs_get_their_family_name_without_broad_name_matching() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    for (name, family) in [
        ("Qwen4-35B-A3B-Compact.strata", "qwen4-35b-a3b-compact"),
        ("Qwen4-35B-A3B-Compact-abliterated.strata", "qwen4-35b-a3b-compact"),
        ("Qwen4-35B-A3B-Balanced-v3-abliterated.strata", "qwen4-35b-a3b-balanced"),
        ("Qwen4-35B-A3B-Ultra-v3-abliterated.strata", "qwen4-35b-a3b-ultra"),
    ] {
        let (f, _, pack) = native_fixture(&py, "0.1.77", name);
        let got = caps::pack_caps_with(&f.lib, &f.build(), &pack, Mode::Preview, &quick());
        assert_eq!(got.kept.state, Tri::Yes, "{name}: {:?}", got.kept);
        assert_eq!(got.family_model_name.as_deref(), Some(family), "{name}");
        // the control read the build from the file name; the display/API alias only goes into `aliases`
        assert!(
            matches!(&got.kept.evidence, Evidence::ControlSaid { output, .. } if output.contains("--vision kept") && output.contains(family)),
            "{name}: {:?}",
            got.kept
        );
    }
    for name in [
        "Some-Other-Pack.strata",
        "Qwen4-35B-A3B-Balancedness.strata",
        "Qwen4-35B-A3B-Compact2.strata",
        "Qwen4-35B-A3B-Balanced2.strata",
        "Balanced-v3-abliterated.strata",
        "Qwen4-35B-A3B-XL-Balanced.strata",
    ] {
        let (f, _, pack) = native_fixture(&py, "0.1.77", name);
        let got = caps::pack_caps_with(&f.lib, &f.build(), &pack, Mode::Preview, &quick());
        assert_eq!((got.kept.state, got.family_model_name), (Tri::No, None), "{name}: {:?}", got.kept);
    }
    // the family name must not turn pictures on when the control's own engine check says the engine is too old
    let (old, _, pack) = native_fixture(&py, "0.1.74", "Qwen4-35B-A3B-Balanced-v3-abliterated.strata");
    let got = caps::pack_caps_with(&old.lib, &old.build(), &pack, Mode::Preview, &quick());
    assert_eq!(got.kept.state, Tri::No, "{:?}", got.kept);
}

/// A control that already keeps `--vision` for any alias (the newer main route or a usable section) needs no family name rewrite:
/// Plinth keeps the user's name as `model_name` and does not invent `aliases`.
#[test]
fn a_control_that_keeps_vision_for_an_alias_needs_no_family_name_rewrite() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let (f, ctl, pack) = native_fixture(&py, "0.1.83", "Qwen4-35B-A3B-Balanced-v3-abliterated.strata");
    std::fs::write(ctl.join("serve").join("qwen4_kind.py"), NATIVE_KEEP_ALIAS_KIND_PY).unwrap();
    let got = caps::pack_caps_with(&f.lib, &f.build(), &pack, Mode::Preview, &quick());
    assert_eq!((got.kept.state, got.family_model_name), (Tri::Yes, None), "{:?}", got.kept);
}

/// The control is asked with the build's own backend, so a backend-aware control's explicit No is not hidden behind a CUDA question.
#[test]
fn the_native_control_question_uses_the_builds_own_backend() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let (f, ctl, pack) = native_fixture(&py, "0.1.77", "Qwen4-35B-A3B-Balanced-v3-abliterated.strata");
    std::fs::write(ctl.join("serve").join("qwen4_kind.py"), NATIVE_BACKEND_KIND_PY).unwrap();
    let mut build = f.build();
    // first ask on CUDA: the control keeps --vision, and the in-process cache holds that answer
    let cuda = caps::pack_caps_with(&f.lib, &build, &pack, Mode::Preview, &quick());
    assert_eq!(cuda.kept.state, Tri::Yes, "the control keeps --vision on CUDA: {:?}", cuda.kept);
    // then the same build, pack and control on SYCL: the answer changes, so the cache must not hand back the CUDA Yes
    build.build.backend = plinth_engines::types::Backend::Sycl;
    let got = caps::pack_caps_with(&f.lib, &build, &pack, Mode::Preview, &quick());
    assert_eq!(got.kept.state, Tri::No, "the control said No for this backend: {:?}", got.kept);
    assert!(
        matches!(&got.kept.evidence, Evidence::ControlSaid { output, .. } if output.contains("engine 0.1.77") && output.contains("backend sycl")),
        "{:?}",
        got.kept
    );
}

/// A same-size/same-mtime rename changes the name the control reads for a native pack: the in-memory cache and the persisted model
/// record must both ask again, in both directions (a No becomes Yes, and back to No), while an unchanged file still hits the record.
#[test]
fn a_renamed_native_pack_is_probed_again_in_both_directions_and_an_unchanged_file_hits() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let (f, _, old) = native_fixture(&py, "0.1.77", "MyModel.strata");
    let new = old.with_file_name("Qwen4-35B-A3B-Balanced-v3-abliterated.strata");
    let build = f.build();

    // Preview first: only the in-process native cache can answer after the rename (no record is written).
    let before = caps::pack_caps_with(&f.lib, &build, &old, Mode::Preview, &quick());
    assert_eq!((before.kept.state, before.family_model_name.as_deref()), (Tri::No, None), "{:?}", before.kept);
    let old_meta = std::fs::metadata(&old).unwrap();
    let old_mtime = record::mtime_ns(&old_meta);
    std::fs::rename(&old, &new).unwrap();
    let new_meta = std::fs::metadata(&new).unwrap();
    assert_eq!((new_meta.len(), record::mtime_ns(&new_meta)), (old_meta.len(), old_mtime), "the rename keeps size and modification time");
    let memory = caps::pack_caps_with(&f.lib, &build, &new, Mode::Preview, &quick());
    assert_eq!((memory.kept.state, memory.family_model_name.as_deref()), (Tri::Yes, Some("qwen4-35b-a3b-balanced")), "{:?}", memory.kept);

    // Record the renamed file: the persisted record holds the new name and backend.
    let recorded = caps::pack_caps_with(&f.lib, &build, &new, Mode::Record, &quick());
    assert_eq!((recorded.kept.state, recorded.family_model_name.as_deref()), (Tri::Yes, Some("qwen4-35b-a3b-balanced")), "{:?}", recorded.kept);
    let r = f.record();
    let model = r["models"].as_object().unwrap().values().next().unwrap();
    assert_eq!(model["file"], "Qwen4-35B-A3B-Balanced-v3-abliterated.strata", "{r}");
    assert_eq!(model["backend"], "cuda13", "{r}");
    assert_eq!(r["rules"], record::RULES);
    assert!(record::RULES > 5, "a record made before the name/backend guard is invalidated");

    // The unchanged file hits the record: neither a record rewrite nor a new answer time.
    let kept = std::fs::read(f.record_path()).unwrap();
    let again = caps::pack_caps_with(&f.lib, &build, &new, Mode::Record, &quick());
    assert_eq!((again.kept.state, again.family_model_name.as_deref()), (Tri::Yes, Some("qwen4-35b-a3b-balanced")));
    assert_eq!(again.kept.at, recorded.kept.at, "the unchanged answer comes from the record");
    assert_eq!(std::fs::read(f.record_path()).unwrap(), kept, "an unchanged hit does not rewrite the record");

    // Back to the old name with the same bytes, size and time: the persisted Yes must not be reused for it.
    std::fs::rename(&new, &old).unwrap();
    let back_meta = std::fs::metadata(&old).unwrap();
    assert_eq!((back_meta.len(), record::mtime_ns(&back_meta)), (old_meta.len(), old_mtime));
    let back = caps::pack_caps_with(&f.lib, &build, &old, Mode::Preview, &quick());
    assert_eq!((back.kept.state, back.family_model_name.as_deref()), (Tri::No, None), "{:?}", back.kept);
    let back_record = caps::pack_caps_with(&f.lib, &build, &old, Mode::Record, &quick());
    assert_eq!((back_record.kept.state, back_record.family_model_name.as_deref()), (Tri::No, None), "{:?}", back_record.kept);
    let r = f.record();
    let model = r["models"].as_object().unwrap().values().next().unwrap();
    assert_eq!(model["file"], "MyModel.strata", "{r}");
}

/// A persisted answer made on one backend must not answer for another backend of the same build, folder, pack and control.
#[test]
fn a_persisted_native_answer_is_isolated_by_backend() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let (f, ctl, pack) = native_fixture(&py, "0.1.77", "Qwen4-35B-A3B-Balanced-v3-abliterated.strata");
    std::fs::write(ctl.join("serve").join("qwen4_kind.py"), NATIVE_BACKEND_KIND_PY).unwrap();
    let mut build = f.build();

    let cuda = caps::pack_caps_with(&f.lib, &build, &pack, Mode::Record, &quick());
    assert_eq!(cuda.kept.state, Tri::Yes, "the control keeps --vision on CUDA: {:?}", cuda.kept);
    let r = f.record();
    assert_eq!(r["models"].as_object().unwrap().values().next().unwrap()["backend"], "cuda13", "{r}");

    // CUDA record stays valid for CUDA, but Preview on SYCL must not reuse it: the control says No for SYCL.
    build.build.backend = plinth_engines::types::Backend::Sycl;
    let sycl = caps::pack_caps_with(&f.lib, &build, &pack, Mode::Preview, &quick());
    assert_eq!(sycl.kept.state, Tri::No, "the control said No for this backend: {:?}", sycl.kept);
    assert!(matches!(&sycl.kept.evidence, Evidence::ControlSaid { output, .. } if output.contains("backend sycl")), "{:?}", sycl.kept);

    // Recording on SYCL replaces the persisted answer with the SYCL one; going back to CUDA asks again (and says Yes).
    let sycl_recorded = caps::pack_caps_with(&f.lib, &build, &pack, Mode::Record, &quick());
    assert_eq!(sycl_recorded.kept.state, Tri::No);
    let r = f.record();
    assert_eq!(r["models"].as_object().unwrap().values().next().unwrap()["backend"], "sycl", "{r}");
    build.build.backend = plinth_engines::types::Backend::Cuda13;
    let cuda_again = caps::pack_caps_with(&f.lib, &build, &pack, Mode::Preview, &quick());
    assert_eq!(cuda_again.kept.state, Tri::Yes, "the SYCL record must not answer for CUDA: {:?}", cuda_again.kept);
}

/// A stale record made under rules before the name/backend guard is ignored and the pack is asked again.
#[test]
fn an_old_rules_native_record_is_not_reused() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    let (f, _, pack) = native_fixture(&py, "0.1.77", KNOWN_PACK);
    let build = f.build();
    let first = caps::pack_caps_with(&f.lib, &build, &pack, Mode::Record, &quick());
    assert_eq!(first.kept.state, Tri::Yes, "{:?}", first.kept);
    let mut r = f.record();
    // Rules 5 is what 8eda3b0 wrote: a stale No under those rules must not be read by the fixed reader.
    r["rules"] = serde_json::json!(5);
    let model = r["models"].as_object_mut().unwrap().values_mut().next().unwrap();
    model["observations"] = serde_json::json!([{
        "cap": "native_vision_kept_by_control", "state": "no",
        "evidence": {"kind": "control_said", "function": "serve.qwen4_kind.extra_args", "input": "old", "output": "old stale No"},
        "at": "2026-12-19T00:00:00Z"
    }]);
    model["raw"] = serde_json::json!({});
    std::fs::write(f.record_path(), serde_json::to_vec(&r).unwrap()).unwrap();

    let c = caps::of_with_model(&f.lib, &build, &pack, Mode::Preview);
    assert!(!c.from_record, "the older rules must invalidate the whole record: {:?}", c.notes);
    assert!(c.notes.iter().any(|n| n.contains("rules")), "{:?}", c.notes);
    assert_eq!(c.get(Cap::NativeVisionKeptByControl).state, Tri::Yes, "the pack is asked again: {:?}", c.get(Cap::NativeVisionKeptByControl));
    let recorded = caps::pack_caps_with(&f.lib, &build, &pack, Mode::Record, &quick());
    assert_eq!((recorded.kept.state, recorded.family_model_name.as_deref()), (Tri::Yes, Some("qwen4-35b-a3b-compact")));
    assert_eq!(f.record()["rules"], record::RULES);
    assert!(record::RULES > 5);
}

#[test]
fn a_control_that_cannot_be_asked_is_unknown_for_the_native_route_and_never_a_no() {
    let Some(py) = python() else { return eprintln!("no python found (set PLINTH_TEST_PYTHON): skipped") };
    // no Python and no control folder
    let h = Fixture::new();
    let pack = h.model.with_file_name(KNOWN_PACK);
    std::fs::write(&pack, b"a pack").unwrap();
    let got = caps::pack_caps_with(&h.lib, &h.build(), &pack, Mode::Preview, &quick());
    assert_eq!((got.kept.state, got.family_model_name), (Tri::Unknown, None));
    // a Python that is not one
    let (f, ctl, pack) = native_fixture(&py, "0.1.77", KNOWN_PACK);
    let not_python = f._tmp.path().join("python.exe");
    std::fs::copy(example("fake_strata.exe"), &not_python).unwrap();
    let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(f.dir.join("engine.json")).unwrap()).unwrap();
    raw["components"] = serde_json::json!({ "python": not_python.to_string_lossy(), "control_dir": ctl.to_string_lossy() });
    std::fs::write(f.dir.join("engine.json"), raw.to_string()).unwrap();
    let got = caps::pack_caps_with(&f.lib, &f.build(), &pack, Mode::Preview, &quick());
    assert_eq!(got.kept.state, Tri::Unknown, "{:?}", got.kept);
    // a control without the module that holds the rule
    let (g, ctl, pack) = native_fixture(&py, "0.1.77", KNOWN_PACK);
    std::fs::remove_file(ctl.join("serve").join("qwen4_kind.py")).unwrap();
    let got = caps::pack_caps_with(&g.lib, &g.build(), &pack, Mode::Preview, &quick());
    assert_eq!(got.kept.state, Tri::Unknown, "{:?}", got.kept);
    assert!(matches!(&got.kept.evidence, Evidence::ControlSaid { output, .. } if output.contains("could not be imported")), "{:?}", got.kept);
}
