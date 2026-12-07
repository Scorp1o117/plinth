//! Tests of what the three Qwen4 engines reuse and what Strata is given as its PLE table: content identity of the model files
//! (a derived folder is never shared by two different files because they have the same sizes) and the PLE source of the
//! Strata GGUF route (a single-file GGUF never reaches an index that is not there).
//!
//! The fixtures are tiny: GGUF headers a few hundred bytes long, and sparse files that have the sizes of the verified set and
//! hold nothing. No test reads those, converts anything or starts an engine.

use std::path::{Path, PathBuf};

use plinth_core::fingerprint::write_stamp;
use plinth_core::msg::{Code, HasCode};

use crate::adapter::{EngineAdapter, NoProgress};
use crate::error::Error;
use crate::hardware::HardwareFacts;
use crate::library::Library;
use crate::model_digest::{self, Origin};
use crate::polystrata::PolyStrataAdapter;
use crate::qwen4::{self, SetState, GGUF_SHARDS};
use crate::strata::StrataAdapter;
use crate::types::*;

/// A GGUF file a few hundred bytes long: the architecture, a block count and a tensor list that has the PLE table when `ple` is
/// set. `fill` is the last 32 bytes, so two files with the same size can differ in content.
pub(crate) fn gguf(dir: &Path, name: &str, ple: bool, fill: u8) -> PathBuf {
    let mut b = crate::gguf::testutil::Builder::new().str("general.architecture", "qwen4exp").u32("qwen4exp.block_count", 41).tensor("blk.0.attn_q.weight");
    if ple {
        b = b.tensor("per_layer_token_embd.weight");
    }
    let mut bytes = b.build();
    bytes.extend(vec![fill; 32]);
    std::fs::create_dir_all(dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

/// Sparse files with the sizes of the verified set (they hold nothing).
fn pinned_size_files(dir: &Path, tag: &str) -> Vec<PathBuf> {
    std::fs::create_dir_all(dir).unwrap();
    GGUF_SHARDS
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let f = dir.join(format!("{tag}-{i}.gguf"));
            std::fs::File::create(&f).unwrap().set_len(p.size).unwrap();
            f
        })
        .collect()
}

pub(crate) fn model_of(shards: Vec<PathBuf>) -> ModelFiles {
    let facts = crate::gguf::read_facts(&shards[0]).unwrap_or_default();
    ModelFiles { name: "m".into(), shards, total_bytes: 0, facts, companions: vec![] }
}

/// The three kinds of model that have the sizes of the verified set.
pub(crate) struct Sets {
    /// The content was shown to have the published hashes (as a download records them).
    pub verified: ModelFiles,
    /// The same sizes and another content, whose digest is known.
    pub other: ModelFiles,
    /// The same sizes, nobody has looked at the content.
    pub unhashed: ModelFiles,
}

pub(crate) fn pinned_size_sets(root: &Path, lib: &Library) -> Sets {
    // verified: the published hashes in the manifest of the download, written after the files
    let vdir = root.join("verified");
    let vfiles = pinned_size_files(&vdir, "v");
    let files = GGUF_SHARDS
        .iter()
        .enumerate()
        .map(|(i, p)| plinth_core::manifest::ManifestFile { path: format!("v-{i}.gguf"), role: plinth_core::manifest::Role::Weights, size: p.size, sha256: p.sha256.to_string(), shared: false })
        .collect();
    plinth_core::manifest::Variant {
        schema: plinth_core::manifest::MANIFEST_SCHEMA,
        id: "v".into(),
        family: "qwen4".into(),
        variant: plinth_core::manifest::VariantTag::Custom,
        name: "UD-Q4_K_XL".into(),
        engines: vec![],
        files,
    }
    .save(&vdir.join(plinth_runtime::library::MANIFEST_FILE))
    .unwrap();
    // other: same sizes, a digest that is not the published one
    let ofiles = pinned_size_files(&root.join("other"), "o");
    for (i, f) in ofiles.iter().enumerate() {
        model_digest::record(lib, f, &format!("{:064x}", 0xabcd_u64 + i as u64), Origin::Import).unwrap();
    }
    let ufiles = pinned_size_files(&root.join("unhashed"), "u");
    Sets { verified: model_of(vfiles), other: model_of(ofiles), unhashed: model_of(ufiles) }
}

fn install(lib: &Library, scratch: &Path, engine: EngineId, version: &str, exe: &str, tools: &[&str]) -> InstalledBuild {
    let d = lib.build_dir(engine, &format!("{version}-cuda13"));
    std::fs::create_dir_all(&d).unwrap();
    std::fs::write(d.join(exe), b"exe").unwrap();
    let ctl = scratch.join(format!("ctl-{}", engine.as_str()));
    std::fs::create_dir_all(ctl.join("tools")).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    for t in tools {
        std::fs::write(ctl.join("tools").join(t), format!("# {t}")).unwrap();
    }
    std::fs::write(ctl.join("serve").join("server.py"), "# strata-poly").unwrap();
    let py = scratch.join("python.exe");
    std::fs::write(&py, b"py").unwrap();
    std::fs::write(
        d.join("engine.json"),
        serde_json::json!({
            "engine": engine.as_str(), "version": version, "backend": "cuda13", "commit": null, "mode": "downloaded", "server_exe": exe, "bin_dir": "",
            "components": { "python": py.to_string_lossy(), "control_dir": ctl.to_string_lossy() }, "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    // the control version of a Strata build is what its identity file says
    std::fs::write(d.join(crate::update::other::IDENTITY_FILE), serde_json::json!({ "control_version": "strata-control 0.1.74" }).to_string()).unwrap();
    crate::engine_build::installed_builds(lib, engine).into_iter().next().expect("the fake build is found")
}

pub(crate) fn strata_build(lib: &Library, scratch: &Path) -> InstalledBuild {
    install(lib, scratch, EngineId::Strata, "0.1.74", "strata-q4-lite.exe", &crate::strata::GGUF_TOOLS)
}

fn poly_build(lib: &Library, scratch: &Path) -> InstalledBuild {
    install(lib, scratch, EngineId::Polystrata, "0.1.66", "strata-poly.exe", &["strata_tokenizer.py"])
}

/// Stamps a derived folder for these inputs, as a finished conversion does.
fn stamp(dir: &Path, inputs: &plinth_core::fingerprint::Inputs, file: &str) {
    std::fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
    std::fs::write(dir.join(file), b"derived").unwrap();
    write_stamp(dir, inputs, &[PathBuf::from(file)]).unwrap();
}

// ---- the content of the model files names what is reused ------------------------------------------------------------------

#[test]
fn the_verified_set_is_recognized_by_content_and_nothing_else_by_size() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let s = pinned_size_sets(t.path(), &lib);
    assert_eq!(qwen4::set_state(&lib, &s.verified), SetState::Verified, "the published hashes are on record");
    assert_eq!(qwen4::set_state(&lib, &s.other), SetState::Other, "same sizes, another digest");
    assert_eq!(qwen4::set_state(&lib, &s.unhashed), SetState::SizesOnly, "same sizes, content not looked at");
    // the verified set keeps exactly the identity every stamp of an existing library has
    assert_eq!(qwen4::conversion_sources(&lib, &s.verified), qwen4::gguf_sources());
    let roles = |m: &ModelFiles| qwen4::conversion_sources(&lib, m).into_iter().map(|x| x.role).collect::<Vec<_>>();
    assert_eq!(roles(&s.other), ["content:shard-1", "content:shard-2"]);
    assert_eq!(roles(&s.unhashed), ["unhashed:shard-1", "unhashed:shard-2"]);
    // the label and the warning are not the digest's to change: the other file is still a different model
    let w = qwen4::content_warnings(&lib, "Strata", &s.other).join(" ");
    assert!(w.contains("same sizes") && w.contains("SHA-256") && w.contains("may not run them"), "{w}");
    assert!(qwen4::content_warnings(&lib, "Strata", &s.verified).is_empty());
    assert!(qwen4::content_warnings(&lib, "Strata", &s.unhashed).is_empty(), "nothing is claimed either way before the content is looked at");
    let base = Support { level: SupportLevel::Works, reasons: vec![], warnings: vec![] };
    let said = |m: &ModelFiles| qwen4::gguf_support(&lib, base.clone(), m, "Strata", vec![]);
    assert!(said(&s.verified).reasons.join(" ").contains("This is the verified"));
    assert!(!said(&s.unhashed).reasons.join(" ").contains("This is the verified"), "no claim before the content is checked");
    assert!(said(&s.unhashed).reasons.join(" ").contains("has not been checked yet"));
    assert!(!said(&s.other).warnings.is_empty() && !said(&s.other).reasons.join(" ").contains("This is the verified"));
}

#[test]
fn strata_and_polystrata_never_share_a_prepared_folder_between_files_of_the_same_sizes() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let s = pinned_size_sets(t.path(), &lib);
    let strata = StrataAdapter::new(lib.clone());
    let poly = PolyStrataAdapter::new(lib.clone());
    let sb = strata_build(&lib, t.path());
    let pb = poly_build(&lib, t.path());

    // Strata: a stamped folder of the verified set
    let iv = strata.gguf_inputs_for(&sb, Some(&s.verified)).unwrap();
    assert_eq!(iv.fingerprint().unwrap(), strata.gguf_inputs(&sb).unwrap().fingerprint().unwrap(), "stamps written before this stay valid");
    let (dir_v, _) = strata.gguf_status_for(&sb, &s.verified).unwrap();
    stamp(&dir_v, &iv, "trunk40.gguf");
    assert!(strata.gguf_status_for(&sb, &s.verified).unwrap().1.usable());
    for (name, m) in [("another content", &s.other), ("content not looked at", &s.unhashed)] {
        let (dir, st) = strata.gguf_status_for(&sb, m).unwrap();
        assert!(!st.usable(), "Strata reused the folder of the verified set for {name}");
        assert_ne!(dir, dir_v, "{name}");
    }
    assert_ne!(
        strata.gguf_inputs_for(&sb, Some(&s.other)).unwrap().fingerprint().unwrap(),
        strata.gguf_inputs_for(&sb, Some(&s.unhashed)).unwrap().fingerprint().unwrap()
    );

    // PolyStrata: the same for the tokenizer folder
    let pv = poly.tokenizer_inputs_for(&pb, Some(&s.verified)).unwrap();
    let (pdir_v, _) = poly.tokenizer_status_for(&pb, &s.verified).unwrap();
    stamp(&pdir_v, &pv, "tokenizer/tokenizer.json");
    assert!(poly.tokenizer_status_for(&pb, &s.verified).unwrap().1.usable());
    for (name, m) in [("another content", &s.other), ("content not looked at", &s.unhashed)] {
        let (dir, st) = poly.tokenizer_status_for(&pb, m).unwrap();
        assert!(!st.usable(), "PolyStrata reused the folder of the verified set for {name}");
        assert_ne!(dir, pdir_v, "{name}");
    }
}

#[test]
fn a_file_replaced_under_the_same_name_size_and_time_is_not_reused_once_its_digest_differs() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let strata = StrataAdapter::new(lib.clone());
    let sb = strata_build(&lib, t.path());
    let f = gguf(t.path(), "m.gguf", true, 1);
    let m = model_of(vec![f.clone()]);
    qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
    let inputs = strata.gguf_inputs_for(&sb, Some(&m)).unwrap();
    assert_eq!(inputs.sources[0].role, "content:shard-1");
    let (dir, _) = strata.gguf_status_for(&sb, &m).unwrap();
    stamp(&dir, &inputs, "trunk40.gguf");
    assert!(strata.gguf_status_for(&sb, &m).unwrap().1.usable());

    // another file of the same size takes the place of the first, and gets the first one's modification time
    let before = std::fs::metadata(&f).unwrap().modified().unwrap();
    let other = gguf(t.path(), "m.gguf", true, 2);
    assert_eq!(other, f);
    std::fs::File::options().write(true).open(&f).unwrap().set_modified(before).unwrap();
    // path, size and time cannot tell the two apart, so a digest cached by them still answers for the old content;
    // the digest of the file as it is now (read again) is what decides
    std::fs::remove_file(model_digest::cache_path(&lib)).unwrap();
    qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
    let st = strata.gguf_status_for(&sb, &m).unwrap().1;
    assert!(!st.usable(), "the folder stamped for the old content was reused for the new one");
    assert_ne!(strata.gguf_inputs_for(&sb, Some(&m)).unwrap().fingerprint().unwrap(), inputs.fingerprint().unwrap());
}

#[test]
fn files_with_the_same_sizes_and_different_content_get_different_content_identities() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let a = model_of(vec![gguf(&t.path().join("a"), "m.gguf", true, 1)]);
    let b = model_of(vec![gguf(&t.path().join("b"), "m.gguf", true, 2)]);
    assert_eq!(std::fs::metadata(&a.shards[0]).unwrap().len(), std::fs::metadata(&b.shards[0]).unwrap().len());
    // before anything is hashed, nothing can be found for either
    assert!(qwen4::conversion_sources(&lib, &a)[0].role.starts_with(qwen4::UNHASHED));
    assert!(!qwen4::hashing_sentences(&lib, &a).is_empty());
    qwen4::resolve_content(&lib, &a, &NoProgress).unwrap();
    qwen4::resolve_content(&lib, &b, &NoProgress).unwrap();
    assert!(qwen4::hashing_sentences(&lib, &a).is_empty(), "read once, remembered");
    let (sa, sb) = (qwen4::conversion_sources(&lib, &a), qwen4::conversion_sources(&lib, &b));
    assert_eq!((sa[0].role.as_str(), sb[0].role.as_str()), ("content:shard-1", "content:shard-1"));
    assert_ne!(sa[0].sha256, sb[0].sha256);
}

#[test]
fn the_plan_says_it_will_read_the_file_once_and_how_big_it_is() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let sb = strata_build(&lib, t.path());
    let strata = StrataAdapter::new(lib.clone());
    let m = model_of(vec![gguf(t.path(), "m.gguf", true, 1)]);
    let plan = strata.plan(&m, &LaunchOptions::default()).unwrap();
    let d = plan.derived.expect("the folder for content nobody has hashed does not exist");
    assert_eq!(d.state, "missing");
    let first = &d.conversion_steps[0];
    assert!(first.contains("SHA-256") && first.contains("GB") && first.contains("m.gguf"), "{first}");
    let _ = sb;
    // after the file was read once the plan does not ask for it again
    qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
    let plan = strata.plan(&m, &LaunchOptions::default()).unwrap();
    assert!(!plan.derived.unwrap().conversion_steps.iter().any(|s| s.contains("SHA-256")));
}

// ---- the PLE table of Strata -----------------------------------------------------------------------------------------------

fn run_args(spec: &LaunchSpec) -> Vec<String> {
    fn find(v: &serde_json::Value) -> Option<Vec<String>> {
        match v {
            serde_json::Value::Array(a) if a.iter().any(|x| x == "--ple-gguf") => Some(a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect()),
            serde_json::Value::Array(a) => a.iter().find_map(find),
            serde_json::Value::Object(o) => o.values().find_map(find),
            _ => None,
        }
    }
    spec.files.iter().find_map(|f| find(&serde_json::from_str(&f.contents).ok()?)).expect("the run file has the engine's arguments")
}

fn value_after(args: &[String], flag: &str) -> String {
    let i = args.iter().position(|a| a == flag).unwrap_or_else(|| panic!("{flag} is not an argument: {args:?}"));
    args[i + 1].clone()
}

/// Plans a model, then "prepares" it from a derived folder stamped for it (no conversion runs) and builds the launch.
fn plan_prepare_and_launch(lib: &Library, scratch: &Path, m: &ModelFiles) -> crate::Result<(PrepPlan, LaunchSpec)> {
    let strata = StrataAdapter::new(lib.clone());
    let sb = strata_build(lib, scratch);
    let first = strata.plan(m, &LaunchOptions::default())?;
    // the conversion's result, as a finished conversion leaves it
    qwen4::resolve_content(lib, m, &NoProgress)?;
    let inputs = strata.gguf_inputs_for(&sb, Some(m))?;
    let (dir, _) = strata.gguf_status_for(&sb, m)?;
    std::fs::create_dir_all(dir.join("pack").join("tokenizer")).unwrap();
    for f in ["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"] {
        std::fs::write(dir.join(f), b"x").unwrap();
    }
    write_stamp(&dir, &inputs, &["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"].map(PathBuf::from)).unwrap();
    let plan = strata.plan(m, &LaunchOptions::default())?;
    assert!(plan.derived.is_none(), "the stamped folder is used, nothing is converted");
    assert!(plan.steps.iter().any(|s| s.contains("--ple-gguf")), "{:?}", plan.steps);
    let _ = first;
    let prepared = strata.prepare(&plan, &NoProgress)?;
    let preset = strata.presets().remove(0);
    let spec = strata.launch_spec(&prepared, &preset, &HardwareFacts::default());
    Ok((plan, spec))
}

#[test]
fn a_single_file_gguf_without_a_ple_table_is_refused_at_plan_time_and_names_the_file() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    strata_build(&lib, t.path());
    let f = gguf(t.path(), "single.gguf", false, 1);
    let m = ModelFiles::from_gguf(&f).unwrap();
    assert_eq!(m.shards.len(), 1);
    let strata = StrataAdapter::new(lib.clone());
    // no panic, a coded refusal that names the file, before any conversion or any read of the model
    let e = strata.plan(&m, &LaunchOptions::default()).unwrap_err();
    let c = e.coded();
    assert_eq!(c.code, Code::StrataNoPleSource, "{e}");
    assert!(c.missing().is_empty(), "{:?}", c.missing());
    let file = c.params["file"].as_str().unwrap();
    assert!(file.ends_with("single-00002-of-00002.gguf"), "{file}");
    assert!(c.params["model"].as_str().unwrap().ends_with("single.gguf") && c.params["tensor"] == "per_layer_token_embd.weight");
    assert!(e.to_string().contains("single-00002-of-00002.gguf") && e.to_string().contains("Nothing is converted"), "{e}");
    assert!(!lib.root().join("derived").exists(), "nothing was written");
    // starting it gets the same answer instead of a panic
    let again = strata.prepare(&PrepPlan { engine: EngineId::Strata, model: m.clone(), options: Default::default(), build: strata.installed().remove(0), steps: vec![], extra_disk_bytes: 0, warnings: vec![], derived: None, write_cap: None }, &NoProgress);
    assert_eq!(again.unwrap_err().coded().code, Code::StrataNoPleSource);
    assert!(matches!(e, Error::Refused { .. }));
}

#[test]
fn a_single_file_gguf_that_holds_the_ple_table_is_passed_to_strata_as_its_ple_input() {
    let t = tempfile::tempdir().unwrap();
    let lib = Library::new(t.path().join("lib"));
    let f = gguf(t.path(), "single.gguf", true, 1);
    let m = ModelFiles::from_gguf(&f).unwrap();
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), f);
    let (_plan, spec) = plan_prepare_and_launch(&lib, t.path(), &m).unwrap();
    let args = run_args(&spec);
    assert_eq!(PathBuf::from(value_after(&args, "--ple-gguf")), f, "{args:?}");
    assert_eq!(PathBuf::from(value_after(&args, "--pack")).file_name().unwrap(), "pack");
}

#[test]
fn of_a_multi_part_set_the_part_that_holds_the_ple_table_is_the_ple_input() {
    let t = tempfile::tempdir().unwrap();
    // the layout of the verified set: the table is in the second part
    let dir = t.path().join("two");
    let p1 = gguf(&dir, "set-00001-of-00002.gguf", false, 1);
    let p2 = gguf(&dir, "set-00002-of-00002.gguf", true, 1);
    let m = ModelFiles::from_gguf(&p1).unwrap();
    assert_eq!(m.shards, vec![p1.clone(), p2.clone()]);
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), p2);
    let lib = Library::new(t.path().join("lib"));
    let (plan, spec) = plan_prepare_and_launch(&lib, t.path(), &m).unwrap();
    let args = run_args(&spec);
    assert_eq!(PathBuf::from(value_after(&args, "--ple-gguf")), p2, "{args:?}");
    assert!(plan.steps.iter().any(|s| s.contains("set-00002-of-00002.gguf") && s.contains("--ple-gguf")), "{:?}", plan.steps);

    // not by position: a set whose first part holds the table gives the first part
    let dir = t.path().join("first");
    let q1 = gguf(&dir, "set-00001-of-00002.gguf", true, 1);
    let _q2 = gguf(&dir, "set-00002-of-00002.gguf", false, 1);
    let m = ModelFiles::from_gguf(&q1).unwrap();
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), q1);
    // three parts, the table in the third
    let dir = t.path().join("three");
    gguf(&dir, "set-00001-of-00003.gguf", false, 1);
    gguf(&dir, "set-00002-of-00003.gguf", false, 1);
    let r3 = gguf(&dir, "set-00003-of-00003.gguf", true, 1);
    let m = ModelFiles::from_gguf(&dir.join("set-00001-of-00003.gguf")).unwrap();
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap(), r3);
    // none of the parts has it
    let dir = t.path().join("none");
    gguf(&dir, "set-00001-of-00002.gguf", false, 1);
    gguf(&dir, "set-00002-of-00002.gguf", false, 1);
    let m = ModelFiles::from_gguf(&dir.join("set-00001-of-00002.gguf")).unwrap();
    assert_eq!(qwen4::gguf_ple_source(&m).unwrap_err().coded().code, Code::StrataNoPleSource);
}

#[test]
fn a_strata_native_pack_with_only_the_pack_in_its_parts_uses_the_ple_table_next_to_it() {
    let t = tempfile::tempdir().unwrap();
    let pack = t.path().join("m.strata");
    let m = ModelFiles { name: "m".into(), shards: vec![pack.clone()], total_bytes: 1, facts: Default::default(), companions: vec![] };
    assert_eq!(qwen4::native_ple(&m), t.path().join(qwen4::NATIVE_PLE.file_name()));
    let with = ModelFiles { shards: vec![pack, t.path().join("other-ple.gguf")], ..m };
    assert_eq!(qwen4::native_ple(&with), t.path().join("other-ple.gguf"));
}

// ---- a source that is replaced between the plan and the steps --------------------------------------------------------------

#[cfg(windows)]
mod conversion {
    use super::*;
    use crate::convert::{self, Accept, Job, Step};
    use plinth_core::fingerprint::{Inputs, SourceInput};

    fn step(name: &'static str, script: &str, out: &'static str) -> Step {
        Step {
            name,
            label: format!("step {name}"),
            program: PathBuf::from("cmd.exe"),
            args: vec!["/C".into(), script.replace("{out}", &format!("{{work}}\\{out}"))],
            env: vec![],
            est_bytes: 10,
            outputs: vec![out],
            accept: Accept::ExitZero,
            script: None,
            native: None,
        }
    }

    fn job_for(lib: &Library, m: &ModelFiles, steps: Vec<Step>, required: Vec<&'static str>) -> Job {
        Job {
            engine: EngineId::Strata,
            kind: "gguf",
            inputs: Inputs { engine_id: "strata".into(), engine_version: "t 1".into(), format_version: 1, prep_flags: vec!["x".into()], sources: qwen4::conversion_sources(lib, m).into_iter().chain([SourceInput::new("tool:t", "ab".repeat(32))]).collect() },
            steps,
            required,
            sources: qwen4::conversion_files(lib, m),
            write_exact: false,
        }
    }

    #[test]
    fn a_conversion_refuses_content_nobody_has_hashed() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let m = model_of(vec![gguf(t.path(), "m.gguf", true, 1)]);
        let j = job_for(&lib, &m, vec![step("one", "echo a> {out}", "a.txt")], vec!["a.txt"]);
        let e = convert::run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("has not been hashed"), "{e}");
        assert!(!j.partial_dir(&lib).unwrap().exists() && !j.final_dir(&lib).unwrap().exists(), "nothing was written");
        assert_eq!(convert::plan(&lib, &j).unwrap().state, "missing");
    }

    #[test]
    fn a_source_replaced_between_the_plan_and_the_run_is_not_read() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let f = gguf(t.path(), "m.gguf", true, 1);
        let m = model_of(vec![f.clone()]);
        qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
        let ran = t.path().join("ran.txt");
        let j = job_for(&lib, &m, vec![step("one", &format!("echo x> {} & echo a> {{out}}", ran.display()), "a.txt")], vec!["a.txt"]);
        // another file takes the place of the model between the plan and the run
        gguf(t.path(), "m.gguf", true, 2);
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(30);
        std::fs::File::options().write(true).open(&f).unwrap().set_modified(later).unwrap();
        let e = convert::run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("planned for") && e.contains("replaced or changed"), "{e}");
        assert!(!ran.exists(), "no step ran");
        assert!(!j.final_dir(&lib).unwrap().exists());
    }

    #[test]
    fn a_source_replaced_while_the_steps_run_is_caught_before_the_next_step_reads_it() {
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let f = gguf(t.path(), "m.gguf", true, 1);
        let m = model_of(vec![f.clone()]);
        qwen4::resolve_content(&lib, &m, &NoProgress).unwrap();
        let ran = t.path().join("second-ran.txt");
        // the first step overwrites the model file (a program that writes where it should only read)
        let first = step("one", &format!("echo changed> {} & echo a> {{out}}", f.display()), "a.txt");
        let second = step("two", &format!("echo x> {} & echo b> {{out}}", ran.display()), "b.txt");
        let j = job_for(&lib, &m, vec![first, second], vec!["a.txt", "b.txt"]);
        let e = convert::run(&lib, &j, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("planned for") || e.contains("SHA-256"), "{e}");
        assert!(!ran.exists(), "the second step did not read the replaced file");
        assert!(!j.final_dir(&lib).unwrap().exists(), "no stamp for content that is not what was planned");
    }

    #[test]
    fn the_hashing_of_a_source_is_reported_where_conversion_steps_are_shown() {
        use std::sync::Mutex;
        struct Log(Mutex<Vec<crate::adapter::ProgressEvent>>);
        impl crate::adapter::Progress for Log {
            fn event(&self, ev: crate::adapter::ProgressEvent) {
                self.0.lock().unwrap().push(ev);
            }
        }
        let t = tempfile::tempdir().unwrap();
        let lib = Library::new(t.path().join("lib"));
        let m = model_of(vec![gguf(t.path(), "m.gguf", true, 1)]);
        let log = Log(Mutex::new(vec![]));
        qwen4::resolve_content(&lib, &m, &log).unwrap();
        let ev = log.0.lock().unwrap();
        let e = ev.first().expect("an event before the first byte is read");
        assert_eq!(e.task, "hash weights:shard-1");
        assert!(e.total_bytes.is_some_and(|n| n > 0) && e.message.as_deref().is_some_and(|m| m.contains("SHA-256") && m.contains("m.gguf") && m.contains("GB")), "{e:?}");
    }
}
