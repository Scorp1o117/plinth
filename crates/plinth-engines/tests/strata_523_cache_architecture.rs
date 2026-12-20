//! Task 523 isolated regressions: Strata GGUF architecture/cache matrix and #394 non-pinned
//! adoption/reuse on a synthetic micro library. Tiny GGUF headers, a fake 0.1.79 CUDA13 build
//! with Control 0.1.80 and stub tools, and tiny stamped outputs; no real model, GPU, Python or
//! converter runs. Every file is created under PLINTH_TEST_ROOT when that variable is set,
//! otherwise in a private tempfile directory.

use std::path::{Path, PathBuf};

use plinth_core::fingerprint::{write_stamp, Inputs};
use plinth_engines::adapter::{EngineAdapter, NoProgress};
use plinth_engines::engine_build;
use plinth_engines::strata::{StrataAdapter, GGUF_TOOLS};
use plinth_engines::*;

struct Sandbox {
    _tmp: Option<tempfile::TempDir>,
    root: PathBuf,
}

fn sandbox() -> Sandbox {
    if let Ok(raw) = std::env::var("PLINTH_TEST_ROOT") {
        let root = PathBuf::from(raw);
        assert!(root.is_absolute(), "PLINTH_TEST_ROOT must be absolute: {}", root.display());
        std::fs::create_dir_all(&root).unwrap();
        Sandbox { _tmp: None, root }
    } else {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().to_path_buf();
        Sandbox { _tmp: Some(tmp), root }
    }
}

fn fresh_dir(root: &Path, name: &str) -> PathBuf {
    let d = root.join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn s(out: &mut Vec<u8>, v: &str) {
    out.extend((v.len() as u64).to_le_bytes());
    out.extend(v.as_bytes());
}

fn gguf_bytes(arch: Option<&str>, tensors: &[(&str, &[u64], u32, u64)], data_len: usize, fill: u8) -> Vec<u8> {
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend((tensors.len() as u64).to_le_bytes());
    let mut kv = 1u64;
    if arch.is_some() {
        kv += 1;
    }
    b.extend(kv.to_le_bytes());
    if let Some(a) = arch {
        s(&mut b, "general.architecture");
        b.extend(8u32.to_le_bytes());
        s(&mut b, a);
        s(&mut b, &format!("{a}.block_count"));
        b.extend(4u32.to_le_bytes());
        b.extend(40u32.to_le_bytes());
    } else {
        s(&mut b, "general.name");
        b.extend(8u32.to_le_bytes());
        s(&mut b, "unknown-arch-probe");
    }
    for (name, dims, ty, offset) in tensors {
        s(&mut b, name);
        b.extend((dims.len() as u32).to_le_bytes());
        for d in *dims {
            b.extend(d.to_le_bytes());
        }
        b.extend(ty.to_le_bytes());
        b.extend(offset.to_le_bytes());
    }
    b.resize(b.len().div_ceil(32) * 32, 0);
    b.extend(vec![fill; data_len]);
    b
}

fn write(path: &Path, bytes: &[u8]) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

fn sha(path: &Path) -> String {
    plinth_core::hash::sha256_file(path).unwrap().0
}

fn snapshot(paths: &[PathBuf]) -> Vec<(String, u64, String)> {
    paths.iter().map(|p| (p.file_name().unwrap_or_default().to_string_lossy().into_owned(), std::fs::metadata(p).unwrap().len(), sha(p))).collect()
}

fn install_build(lib: &Library, dir: &Path) -> InstalledBuild {
    let bdir = lib.build_dir(EngineId::Strata, "0.1.79-cuda13");
    std::fs::create_dir_all(&bdir).unwrap();
    write(&bdir.join("strata-q4-lite.exe"), b"self-built fixture marker, never executed");
    let ctl = dir.join("control-0.1.80");
    for t in GGUF_TOOLS {
        write(&ctl.join("tools").join(t), format!("# synthetic {t}\n").as_bytes());
    }
    write(&ctl.join("serve").join("server.py"), b"# synthetic control\n");
    let bundle = ctl.join("BUNDLE.json");
    write(&bundle, br#"{"schema_version":1,"component":"strata-control","version":"0.1.80"}"#);
    // A marker, not an interpreter: these tests never start a converter.
    let python = dir.join("python-marker.exe");
    write(&python, b"self-built fixture marker, never executed");
    write(
        &bdir.join("engine.json"),
        serde_json::json!({
            "engine": "strata", "version": "0.1.79", "backend": "cuda13", "commit": null,
            "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "",
            "components": {
                "python": python.to_string_lossy(),
                "control_dir": ctl.to_string_lossy(),
                "release_json": bundle.to_string_lossy()
            },
            "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string()
        .as_bytes(),
    );
    engine_build::installed_builds(lib, EngineId::Strata)
        .into_iter()
        .find(|b| b.build.version == "0.1.79")
        .expect("synthetic build is listed")
}

struct Fixture {
    dir: PathBuf,
    lib: Library,
    adapter: StrataAdapter,
    build: InstalledBuild,
    model: ModelFiles,
    shard1: PathBuf,
    shard2: Option<PathBuf>,
}

/// `ple_mode`: "shard2" builds the GSQ-RCO-IQ3_XXS-shaped two-shard set with a Q8_0 PLE table
/// in the second shard; "none" builds a single file without one. `arch = None` removes the
/// architecture metadata.
fn fixture(root: &Path, name: &str, arch: Option<&str>, ple_mode: &str) -> Fixture {
    let dir = fresh_dir(root, name);
    let lib = Library::new(dir.join("lib"));
    let build = install_build(&lib, &dir);
    let model_dir = dir.join("model");
    let base = "Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS-abliterated";
    let (shard1, shard2) = if ple_mode == "shard2" {
        let s1 = model_dir.join(format!("{base}-00001-of-00002.gguf"));
        write(&s1, &gguf_bytes(arch, &[("blk.0.attn_q.weight", &[10_700_000_000, 1], 8, 0)], 32, 1));
        let s2 = model_dir.join(format!("{base}-00002-of-00002.gguf"));
        write(&s2, &gguf_bytes(arch, &[(qwen4::PLE_TENSOR, &[128, 2], 8, 0)], 128 / 32 * 34 * 2, 2));
        (s1, Some(s2))
    } else {
        let s1 = model_dir.join("probe-model.gguf");
        write(&s1, &gguf_bytes(arch, &[("blk.0.attn_q.weight", &[64, 1], 8, 0)], 32, 1));
        (s1, None)
    };
    let model = ModelFiles::from_gguf(&shard1).unwrap();
    let adapter = StrataAdapter::new(lib.clone());
    Fixture { dir, lib, adapter, build, model, shard1, shard2 }
}

const REQUIRED: [&str; 4] = ["trunk40.gguf", "expert-profile.bin", "pack/dense.bin", "pack/tokenizer/tokenizer.json"];

fn stamp_cache(f: &Fixture) -> (PathBuf, Inputs) {
    qwen4::resolve_content(&f.lib, &f.model, &NoProgress).unwrap();
    let inputs = f.adapter.gguf_inputs_for(&f.build, Some(&f.model)).unwrap();
    let (dir, _) = f.adapter.gguf_status_for(&f.build, &f.model).unwrap();
    for rel in REQUIRED {
        write(&dir.join(rel), format!("synthetic {rel}\n").as_bytes());
    }
    let arts: Vec<PathBuf> = REQUIRED.iter().map(PathBuf::from).collect();
    write_stamp(&dir, &inputs, &arts).unwrap();
    (dir, inputs)
}

fn msg<T>(r: plinth_engines::Result<T>) -> String {
    match r {
        Ok(_) => "ok".into(),
        Err(e) => e.to_string(),
    }
}

fn run_args(spec: &LaunchSpec) -> Vec<String> {
    let file = spec.files.iter().find(|f| f.name == "strata-run.json").expect("strata-run.json");
    let cfg: serde_json::Value = serde_json::from_str(&file.contents).unwrap();
    cfg["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect()
}

fn count_flag(args: &[String], flag: &str) -> usize {
    args.iter().filter(|a| *a == flag || a.starts_with(&format!("{flag}="))).count()
}

fn flag_value(args: &[String], flag: &str) -> Option<String> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1).cloned()
}

fn spec_for(f: &Fixture, opts: LaunchOptions) -> LaunchSpec {
    let plan = f.adapter.resolve_inputs(f.adapter.plan(&f.model, &opts).unwrap(), &NoProgress).unwrap();
    let prepared = f.adapter.prepare(&plan, &NoProgress).unwrap();
    let preset = f.adapter.presets().into_iter().find(|p| p.id == PresetId::Balanced).unwrap();
    f.adapter.launch_spec(&prepared, &preset, &HardwareFacts::default())
}

#[test]
fn known_wrong_architecture_rejects_new_conversion_but_reuses_a_valid_cache() {
    let sb = sandbox();

    // No cache: new conversion is refused explicitly before any write or source change.
    let g = fixture(&sb.root, "arch-no-cache", Some("qwen35moe"), "none");
    let before = snapshot(&[g.shard1.clone()]);
    let err = msg(g.adapter.plan(&g.model, &LaunchOptions::default()));
    assert!(err.contains("qwen35moe") && err.contains("qwen4exp") && err.contains("No conversion was started"), "{err}");
    assert_eq!(snapshot(&[g.shard1.clone()]), before);
    assert!(!g.lib.root().join("derived").exists(), "planning a refused conversion creates nothing");

    // Valid fresh stamped conversion: reuse is still allowed (prepared files, no new conversion).
    let g = fixture(&sb.root, "arch-valid-cache", Some("qwen35moe"), "none");
    stamp_cache(&g);
    let before = snapshot(&[g.shard1.clone()]);
    let plan = g.adapter.plan(&g.model, &LaunchOptions::default()).unwrap();
    assert!(plan.derived.is_none() && plan.extra_disk_bytes == 0, "a fresh stamped conversion is reused: {:?}", plan.derived);
    assert!(plan.steps.iter().any(|s| s.contains("Use the converted trunk, pack and expert profile")), "{:?}", plan.steps);
    let prepared = g.adapter.prepare(&plan, &NoProgress).unwrap();
    assert!(prepared.artifacts["trunk"].is_file() && prepared.artifacts["profile"].is_file());
    assert_eq!(snapshot(&[g.shard1.clone()]), before, "reuse leaves the source unchanged");

    // Stale cache (an output missing): it is not reusable, so the known incompatibility wins.
    let g = fixture(&sb.root, "arch-stale-cache", Some("qwen35moe"), "none");
    let (dir, _) = stamp_cache(&g);
    std::fs::remove_file(dir.join("pack/dense.bin")).unwrap();
    let before = snapshot(&[g.shard1.clone()]);
    let err = msg(g.adapter.plan(&g.model, &LaunchOptions::default()));
    assert!(err.contains("qwen35moe") && err.contains("qwen4exp") && err.contains("No conversion was started"), "stale cache must not mask the incompatibility: {err}");
    assert_eq!(snapshot(&[g.shard1.clone()]), before);
    // A plan made while the cache was fresh, prepared after it went stale, reports the same
    // incompatibility instead of only the stale-cache sentence or a conversion.
    let g2 = fixture(&sb.root, "arch-stale-prepare", Some("qwen35moe"), "none");
    let (dir2, _) = stamp_cache(&g2);
    let before2 = snapshot(&[g2.shard1.clone()]);
    let plan = g2.adapter.resolve_inputs(g2.adapter.plan(&g2.model, &LaunchOptions::default()).unwrap(), &NoProgress).unwrap();
    assert!(plan.derived.is_none(), "plan was made while the cache was valid");
    std::fs::remove_file(dir2.join("pack/dense.bin")).unwrap();
    let prep = msg(g2.adapter.prepare(&plan, &NoProgress));
    assert!(prep.contains("qwen35moe") && prep.contains("qwen4exp") && prep.contains("No conversion was started"), "stale cache masked the incompatibility in prepare: {prep}");
    assert_eq!(snapshot(&[g2.shard1.clone()]), before2, "source is untouched");

    // Mismatched cache stamp (its recorded inputs differ): also not reusable.
    let g = fixture(&sb.root, "arch-mismatched-cache", Some("qwen35moe"), "none");
    let (dir, _) = stamp_cache(&g);
    let stamp_path = dir.join("build_stamp.json");
    let mut stamp: serde_json::Value = serde_json::from_slice(&std::fs::read(&stamp_path).unwrap()).unwrap();
    stamp["inputs"]["engine_version"] = serde_json::json!("strata-control 0.1.80-mismatched");
    write(&stamp_path, serde_json::to_vec_pretty(&stamp).unwrap().as_slice());
    let err = msg(g.adapter.plan(&g.model, &LaunchOptions::default()));
    assert!(err.contains("qwen35moe") && err.contains("qwen4exp") && err.contains("No conversion was started"), "mismatched cache must not mask the incompatibility: {err}");
}

#[test]
fn missing_architecture_metadata_can_still_try_and_valid_cache_reuses() {
    let sb = sandbox();
    let g = fixture(&sb.root, "arch-unknown", None, "none");
    assert_eq!(g.model.facts.architecture, None);
    let before = snapshot(&[g.shard1.clone()]);
    let plan = g.adapter.plan(&g.model, &LaunchOptions::default()).unwrap();
    let d = plan.derived.expect("missing metadata still plans the new conversion");
    assert_eq!(d.state, "missing");
    assert!(!g.lib.root().join("derived").exists(), "planning writes nothing for unknown metadata");
    assert!(g.adapter.gguf_job(&g.build, &g.model).is_ok(), "missing metadata is tried, not refused");
    assert_eq!(snapshot(&[g.shard1.clone()]), before);

    let g2 = fixture(&sb.root, "arch-unknown-cache", None, "none");
    stamp_cache(&g2);
    let plan = g2.adapter.plan(&g2.model, &LaunchOptions::default()).unwrap();
    assert!(plan.derived.is_none() && plan.extra_disk_bytes == 0, "a valid cache is reused with unknown metadata");
    assert!(g2.adapter.prepare(&plan, &NoProgress).is_ok());
}

#[test]
fn non_pinned_gsq_adoption_reuses_and_refusals_do_not_convert_or_write_sources() {
    let sb = sandbox();
    let out_files: [(&str, &[u8]); 4] = [
        ("trunk40.gguf", b"synthetic trunk"),
        ("expert-profile.bin", b"synthetic profile"),
        ("pack/dense.bin", b"synthetic dense"),
        ("pack/tokenizer/tokenizer.json", b"{}"),
    ];
    let ready_for = |f: &Fixture, wrong_tool: bool| {
        let out_root = f.dir.join("external").join("prototype-run");
        for (rel, bytes) in out_files {
            write(&out_root.join(rel), bytes);
        }
        let tool_shas: serde_json::Map<String, serde_json::Value> = GGUF_TOOLS
            .iter()
            .map(|t| {
                let sha = if wrong_tool && *t == "iq_pack.py" { "0".repeat(64) } else { sha(&f.dir.join("control-0.1.80").join("tools").join(t)) };
                ((*t).to_string(), serde_json::json!(sha))
            })
            .collect();
        let s2 = f.shard2.as_ref().unwrap();
        let ready = serde_json::json!({
            "preparedAt": "2026-12-19T00:00:00.000Z",
            "identity": {
                "release": { "product_version": "0.1.80" },
                "options": { "trunk": 40, "compatBf16": true, "expertsBin": false, "profile": [40, 256] },
                "source": [
                    { "path": f.shard1.to_string_lossy(), "size": std::fs::metadata(&f.shard1).unwrap().len(), "sha256": sha(&f.shard1) },
                    { "path": s2.to_string_lossy(), "size": std::fs::metadata(s2).unwrap().len(), "sha256": sha(s2) }
                ],
                "tools": tool_shas
            },
            "outputs": out_files.iter().map(|(rel, bytes)| serde_json::json!({
                "name": format!("prototype-run/{rel}"), "size": bytes.len(), "sha256": plinth_core::hash::sha256_bytes(bytes)
            })).collect::<Vec<_>>()
        });
        let path = f.dir.join("external").join("ready.json");
        write(&path, serde_json::to_vec_pretty(&ready).unwrap().as_slice());
        (path, out_root)
    };

    // The non-pinned GSQ-RCO-IQ3_XXS set (second shard holding the Q8_0 PLE table) is adopted
    // from its own content identity and then reused read-only; source shards and external
    // outputs keep their exact bytes.
    let f = fixture(&sb.root, "adopt-ok", Some("qwen4exp"), "shard2");
    let (ready_path, out_root) = ready_for(&f, false);
    let sources_before = snapshot(&[f.shard1.clone(), f.shard2.clone().unwrap()]);
    let outputs_before = snapshot(&out_files.iter().map(|(rel, _)| out_root.join(rel)).collect::<Vec<_>>());
    let report = f.adapter.adopt_gguf(&ready_path, true, &NoProgress).unwrap();
    assert_eq!((report.files, report.already_present), (4, false));
    assert_eq!(snapshot(&[f.shard1.clone(), f.shard2.clone().unwrap()]), sources_before, "adoption leaves source shards unchanged");
    assert_eq!(snapshot(&out_files.iter().map(|(rel, _)| out_root.join(rel)).collect::<Vec<_>>()), outputs_before, "adoption leaves external outputs unchanged");
    let plan = f.adapter.plan(&f.model, &LaunchOptions::default()).unwrap();
    assert!(plan.derived.is_none() && plan.extra_disk_bytes == 0, "adopted conversion is reused: {:?}", plan.derived);
    let plan = f.adapter.resolve_inputs(plan, &NoProgress).unwrap();
    let prepared = f.adapter.prepare(&plan, &NoProgress).unwrap();
    assert!(prepared.artifacts["trunk"].is_file() && prepared.artifacts["ple"].is_file());

    // A mismatched adoption is refused before stamping, caches no digest, writes no source, and
    // neither the read-only start path nor planning a conversion runs a converter.
    let f = fixture(&sb.root, "adopt-refused", Some("qwen4exp"), "shard2");
    let (ready_path, _) = ready_for(&f, true);
    let sources_before = snapshot(&[f.shard1.clone(), f.shard2.clone().unwrap()]);
    let err = msg(f.adapter.adopt_gguf(&ready_path, true, &NoProgress));
    assert!(err.contains("tool:iq_pack.py") && err.contains("not stamped"), "{err}");
    assert!(!f.lib.root().join("derived").exists(), "refused adoption creates no derived folder");
    assert!(plinth_engines::model_digest::known(&f.lib, &f.shard1).is_none(), "refused adoption caches no source digest");
    let plan = f.adapter.plan(&f.model, &LaunchOptions::default()).unwrap();
    assert!(plan.derived.as_ref().is_some_and(|d| d.state == "missing"), "a refused adoption leaves conversion unstarted");
    assert!(f.adapter.prepared_readonly(&plan).is_err(), "the read-only start path refuses missing converted files");
    assert!(!f.lib.root().join("derived").exists(), "no converter or folder was created");
    assert_eq!(snapshot(&[f.shard1.clone(), f.shard2.clone().unwrap()]), sources_before, "refusal leaves source shards unchanged");
}

#[test]
fn generated_parameters_keep_prefill_default_and_explicit_overrides_once() {
    let sb = sandbox();
    let f = fixture(&sb.root, "params", Some("qwen4exp"), "shard2");
    stamp_cache(&f);
    let before = snapshot(&[f.shard1.clone(), f.shard2.clone().unwrap()]);

    let base = run_args(&spec_for(&f, LaunchOptions::default()));
    assert_eq!(flag_value(&base, "--prefill").as_deref(), Some("256"), "balanced default includes #328 prefill: {base:?}");
    assert_eq!(count_flag(&base, "--prefill"), 1);
    assert_eq!(flag_value(&base, "--max-context").as_deref(), Some("1536"));
    assert_eq!(flag_value(&base, "--spec").as_deref(), Some("2"));
    assert_eq!(flag_value(&base, "--expert-cache").as_deref(), Some("auto"));
    assert_eq!(flag_value(&base, "--expert-profile").as_deref().map(|s| s.ends_with("expert-profile.bin")), Some(true));
    assert_eq!(flag_value(&base, "--ple-gguf"), f.shard2.as_ref().map(|p| p.to_string_lossy().into_owned()));
    assert_eq!(flag_value(&base, "--ple-io").as_deref(), Some("direct"));
    assert_eq!(count_flag(&base, "--mmap-experts"), 1);

    let p = run_args(&spec_for(&f, LaunchOptions { tuning: Tuning { prefill: Some(1024), ..Default::default() }, ..Default::default() }));
    assert_eq!(flag_value(&p, "--prefill").as_deref(), Some("1024"));
    assert_eq!(count_flag(&p, "--prefill"), 1);
    let p = run_args(&spec_for(&f, LaunchOptions { extra_args: vec!["--prefill".into(), "1024".into()], ..Default::default() }));
    assert_eq!(flag_value(&p, "--prefill").as_deref(), Some("1024"));
    assert_eq!(count_flag(&p, "--prefill"), 1);
    let c = run_args(&spec_for(&f, LaunchOptions { context: Some(8192), ..Default::default() }));
    assert_eq!(flag_value(&c, "--max-context").as_deref(), Some("8192"));
    assert_eq!(count_flag(&c, "--max-context"), 1);
    let c = run_args(&spec_for(&f, LaunchOptions { extra_args: vec!["--max-context".into(), "8192".into()], ..Default::default() }));
    assert_eq!(flag_value(&c, "--max-context").as_deref(), Some("8192"));
    assert_eq!(count_flag(&c, "--max-context"), 1);
    let s = run_args(&spec_for(&f, LaunchOptions { extra_args: vec!["--spec".into(), "4".into()], ..Default::default() }));
    assert_eq!(flag_value(&s, "--spec").as_deref(), Some("4"));
    assert_eq!(count_flag(&s, "--spec"), 1);
    let s = run_args(&spec_for(&f, LaunchOptions { tuning: Tuning { drafting: Some(Drafting::Off), ..Default::default() }, ..Default::default() }));
    assert_eq!(flag_value(&s, "--spec").as_deref(), Some("0"));
    assert_eq!(count_flag(&s, "--spec"), 1);
    let ple = run_args(&spec_for(&f, LaunchOptions { ple_gguf: f.shard2.clone(), ..Default::default() }));
    assert_eq!(ple, base, "explicitly naming the model's own PLE shard changes nothing");
    let io = run_args(&spec_for(&f, LaunchOptions { extra_args: vec!["--ple-io".into(), "mmap".into()], ..Default::default() }));
    assert_eq!(flag_value(&io, "--ple-io").as_deref(), Some("mmap"));
    assert_eq!(count_flag(&io, "--ple-io"), 1);
    let off = run_args(&spec_for(&f, LaunchOptions { tuning: Tuning { mmap_experts: Some(false), ..Default::default() }, ..Default::default() }));
    assert_eq!(count_flag(&off, "--mmap-experts"), 0);
    assert_eq!(snapshot(&[f.shard1.clone(), f.shard2.clone().unwrap()]), before);
}

#[test]
fn real_cache_lookup_errors_are_not_swallowed_by_the_architecture_refusal() {
    let sb = sandbox();
    // No old plan: a missing tool while planning a known wrong architecture is a real build error.
    let g = fixture(&sb.root, "readerr-direct", Some("qwen35moe"), "none");
    let before = snapshot(&[g.shard1.clone()]);
    std::fs::remove_file(g.dir.join("control-0.1.80").join("tools").join("iq_pack.py")).unwrap();
    let err = msg(g.adapter.plan(&g.model, &LaunchOptions::default()));
    assert!(err.contains("iq_pack.py") || err.contains("tools"), "the read/build error must propagate, not be replaced by the architecture sentence: {err}");
    assert_eq!(snapshot(&[g.shard1.clone()]), before, "the refused/error path leaves the source unchanged");

    // Old fresh plan, then the tool disappears: both plan and prepare keep the real error and write nothing.
    let g = fixture(&sb.root, "readerr-old-plan", Some("qwen35moe"), "none");
    let (dir, _) = stamp_cache(&g);
    let before = snapshot(&[g.shard1.clone()]);
    let cache_before = snapshot(&[dir.join("build_stamp.json"), dir.join("pack/dense.bin")]);
    let plan = g.adapter.resolve_inputs(g.adapter.plan(&g.model, &LaunchOptions::default()).unwrap(), &NoProgress).unwrap();
    std::fs::remove_file(g.dir.join("control-0.1.80").join("tools").join("iq_pack.py")).unwrap();
    let plan_err = msg(g.adapter.plan(&g.model, &LaunchOptions::default()));
    let prep_err = msg(g.adapter.prepare(&plan, &NoProgress));
    assert!(plan_err.contains("iq_pack.py") || plan_err.contains("tools"), "plan must keep the real error: {plan_err}");
    assert!(prep_err.contains("iq_pack.py") || prep_err.contains("tools"), "prepare must keep the real error: {prep_err}");
    assert_eq!(snapshot(&[g.shard1.clone()]), before, "source shard unchanged");
    assert_eq!(snapshot(&[dir.join("build_stamp.json"), dir.join("pack/dense.bin")]), cache_before, "existing cache untouched");
}
