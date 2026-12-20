//! Isolated synthetic-library checks for issue #338 item 2 (conversion reuse / 21.7 GB prompt).
//! No real model, engine, Control or profile is used: tiny GGUF headers, a fake installed build,
//! stub converter scripts that only write small synthetic artifacts into a temporary library.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use plinth_engines::adapter::{EngineAdapter, NoProgress};
use plinth_engines::engine_build;
use plinth_engines::strata::{StrataAdapter, GGUF_TOOLS};
use plinth_engines::*;

static SERIAL: AtomicU64 = AtomicU64::new(0);

fn python_exe() -> PathBuf {
    if let Ok(p) = std::env::var("PLINTH_TEST_PYTHON") {
        return PathBuf::from(p);
    }
    let mut errors = Vec::new();
    for name in ["python", "python3"] {
        match Command::new(name).args(["-c", "import sys; print(sys.executable)"]).output() {
            Ok(out) if out.status.success() => return PathBuf::from(String::from_utf8_lossy(&out.stdout).trim().to_string()),
            Ok(out) => errors.push(format!("{name}: {}", String::from_utf8_lossy(&out.stderr))),
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    panic!("python is available for the synthetic stub converters: {}", errors.join("; "));
}

fn s(out: &mut Vec<u8>, v: &str) {
    out.extend((v.len() as u64).to_le_bytes());
    out.extend(v.as_bytes());
}

/// Tiny GGUF header with declared tensor shapes; the data section is a handful of bytes. The
/// estimate uses dims/type, so a large declared dense tensor yields the same ~21.7 GB upper bound
/// the original GSQ IQ3_XXS file showed without creating a large file.
fn gguf_bytes(tensors: &[(&str, &[u64], u32, u64)], data_len: usize, fill: u8) -> Vec<u8> {
    let mut b = b"GGUF".to_vec();
    b.extend(3u32.to_le_bytes());
    b.extend((tensors.len() as u64).to_le_bytes());
    b.extend(2u64.to_le_bytes());
    s(&mut b, "general.architecture");
    b.extend(8u32.to_le_bytes());
    s(&mut b, "qwen4exp");
    s(&mut b, "qwen4exp.block_count");
    b.extend(4u32.to_le_bytes());
    b.extend(40u32.to_le_bytes());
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

fn write_tool_scripts(ctl: &Path, log: &Path, tag: &str) {
    let tools = ctl.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    std::fs::write(ctl.join("serve").join("server.py"), "# synthetic control\n").unwrap();
    let log = log.to_string_lossy().replace('\\', "/");
    let split = format!(
        "import pathlib, sys\n# {tag}\nopen({log:?}, 'a', encoding='utf-8').write('qwen4_split_gguf.py\\n')\nout = pathlib.Path(sys.argv[sys.argv.index('--out')+1])\nout.write_bytes(b'synthetic trunk')\n"
    );
    let pack = format!(
        "import pathlib, sys\n# {tag}\nopen({log:?}, 'a', encoding='utf-8').write('iq_pack.py\\n')\nout = pathlib.Path(sys.argv[sys.argv.index('--out')+1])\n(out / 'tokenizer').mkdir(parents=True, exist_ok=True)\n(out / 'dense.bin').write_bytes(b'synthetic dense')\n(out / 'tokenizer' / 'tokenizer.json').write_bytes(b'{{}}')\n"
    );
    let profile = format!(
        "import pathlib, sys\n# {tag}\nopen({log:?}, 'a', encoding='utf-8').write('make_profile.py\\n')\nout = pathlib.Path(sys.argv[sys.argv.index('--out')+1])\nout.write_bytes(b'synthetic profile')\n"
    );
    std::fs::write(tools.join("qwen4_split_gguf.py"), split).unwrap();
    std::fs::write(tools.join("iq_pack.py"), pack).unwrap();
    std::fs::write(tools.join("make_profile.py"), profile).unwrap();
    std::fs::write(tools.join("strata_tokenizer.py"), format!("# synthetic tokenizer {tag}\n")).unwrap();
}

fn install_build(lib: &Library, version: &str, control: &Path, python: &Path, identity: Option<&str>) -> InstalledBuild {
    let dir = lib.build_dir(EngineId::Strata, &format!("{version}-cuda13"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("strata-q4-lite.exe"), b"synthetic exe").unwrap();
    let bundle = control.join("BUNDLE.json");
    std::fs::write(&bundle, serde_json::json!({"schema_version": 1, "component": "strata-control", "version": version}).to_string()).unwrap();
    std::fs::write(
        dir.join("engine.json"),
        serde_json::json!({
            "engine": "strata", "version": version, "backend": "cuda13", "commit": null,
            "mode": "downloaded", "server_exe": "strata-q4-lite.exe", "bin_dir": "",
            "components": {
                "python": python.to_string_lossy(),
                "control_dir": control.to_string_lossy(),
                "release_json": bundle.to_string_lossy()
            },
            "imported_from": null, "created_at": "2026-01-01T00:00:00.000Z"
        })
        .to_string(),
    )
    .unwrap();
    if let Some(v) = identity {
        std::fs::write(dir.join("derived-identity.json"), serde_json::json!({ "control_version": v }).to_string()).unwrap();
    }
    engine_build::installed_builds(lib, EngineId::Strata)
        .into_iter()
        .find(|b| b.build.version == version)
        .expect("synthetic build is listed")
}

fn tool_log_lines(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_string).collect()
}

#[test]
fn issue_338_item2_conversion_reuse_matrix_is_isolated() {
    let n = SERIAL.fetch_add(1, Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("patrol-498-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let lib = Library::new(root.join("lib"));
    let python = python_exe();
    let log = root.join("tool-calls.log");
    let ctl74 = root.join("controls").join("ctl-74");
    write_tool_scripts(&ctl74, &log, "same-tools");
    let build74 = install_build(&lib, "0.1.74", &ctl74, &python, Some("strata-control 0.1.74"));

    // Two hardlinked shards in the library; the external folder also holds the old, unmanaged
    // `trunk40-...gguf` the reporter saw. Nothing reads or converts them for real.
    let outside = root.join("Strata-models").join("Swift-Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS");
    std::fs::create_dir_all(&outside).unwrap();
    let name1 = "Swift-Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS-00001-of-00002.gguf";
    let name2 = "Swift-Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS-00002-of-00002.gguf";
    let shard1 = outside.join(name1);
    let shard2 = outside.join(name2);
    std::fs::write(&shard1, gguf_bytes(&[("blk.0.attn_q.weight", &[10_700_000_000, 1], 8, 0)], 32, 1)).unwrap();
    std::fs::write(&shard2, gguf_bytes(&[("per_layer_token_embd.weight", &[128, 2], 8, 0)], 272, 2)).unwrap();
    let decoy = outside.join("trunk40-GSQ-RCO-IQ3_XXS-abliterated.gguf");
    std::fs::write(&decoy, b"old external converted-looking file, not a managed stamp").unwrap();
    let in_lib = lib.root().join("models").join("ext").join("Swift-Qwen4-35B-A3B-GSQ-RCO-IQ3_XXS").join("main");
    std::fs::create_dir_all(&in_lib).unwrap();
    let lib_shard1 = in_lib.join(name1);
    let lib_shard2 = in_lib.join(name2);
    std::fs::hard_link(&shard1, &lib_shard1).unwrap();
    std::fs::hard_link(&shard2, &lib_shard2).unwrap();
    std::fs::hard_link(&decoy, in_lib.join("trunk40-GSQ-RCO-IQ3_XXS-abliterated.gguf")).unwrap();
    let model = ModelFiles::from_gguf(&lib_shard1).unwrap();
    assert_eq!(model.shards.len(), 2, "hardlinked split model is seen as two shards");
    assert!(plinth_engines::qwen4::gguf_ple_source(&model).unwrap().is_some(), "the model's own PLE shard is used");

    let adapter = StrataAdapter::new(lib.clone());
    let plan0 = adapter.plan(&model, &LaunchOptions::default()).unwrap();
    let d0 = plan0.derived.clone().expect("unmanaged external trunk40 is not the managed cache");
    assert_eq!(d0.state, "missing");
    assert!(d0.needs_bytes > 21_500_000_000 && d0.needs_bytes < 22_000_000_000, "estimate about 21.7 GB, got {} ({:.2} GB)", d0.needs_bytes, d0.needs_bytes as f64 / 1e9);
    assert!(d0.dir.starts_with(lib.root().join("derived").join("strata")), "managed derived directory: {}", d0.dir.display());
    assert!(!plan0.steps.join(" ").contains("abliterated.gguf"), "the scattered trunk40 file is not named as a reusable artifact");
    assert!(d0.conversion_steps.iter().any(|s| s.contains("SHA-256")), "an unhashed preview plans the one content read first: {:?}", d0.conversion_steps);
    assert!(!lib.root().join("derived").exists(), "planning writes nothing");
    assert!(tool_log_lines(&log).is_empty(), "planning runs no converter");

    let approved = adapter.resolve_inputs(plan0, &NoProgress).unwrap();
    assert!(approved.input_identity.as_ref().is_some_and(|i| i.hashed));
    let d1 = approved.derived.as_ref().expect("still missing before conversion").clone();
    assert_eq!(d1.state, "missing");
    assert!(!d1.conversion_steps.iter().any(|s| s.contains("SHA-256")), "files were read once, not asked again");
    let prepared = adapter.prepare(&approved, &NoProgress).unwrap();
    assert!(prepared.artifacts["trunk"].is_file() && prepared.artifacts["profile"].is_file(), "synthetic conversion wrote managed artifacts into {}", d1.dir.display());
    let calls_after_conversion = tool_log_lines(&log);
    assert_eq!(calls_after_conversion, ["qwen4_split_gguf.py", "iq_pack.py", "make_profile.py"], "conversion actually ran once");

    // Same process/build after conversion: read-only reuse, no second conversion invocation.
    let plan_ready = adapter.plan(&model, &LaunchOptions::default()).unwrap();
    assert!(plan_ready.derived.is_none() && plan_ready.extra_disk_bytes == 0, "converted files are reused: {:?}", plan_ready.derived);
    assert!(plan_ready.steps.iter().any(|s| s.contains("Use the converted trunk, pack and expert profile")), "{:?}", plan_ready.steps);
    adapter.prepare(&plan_ready, &NoProgress).unwrap();
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "reuse did not call the converter");

    // "Restart": fresh adapter instances read the same on-disk stamp/digests; no conversion is invoked.
    let restarted = StrataAdapter::new(lib.clone());
    let plan_restart = restarted.plan(&model, &LaunchOptions::default()).unwrap();
    assert!(plan_restart.derived.is_none() && plan_restart.extra_disk_bytes == 0, "restart reuses managed files");
    restarted.prepare(&plan_restart, &NoProgress).unwrap();
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "restart did not call the converter");

    // Losing only the digest cache is not a conversion trigger. A preview before the one content
    // read cannot trust anything, but after resolve_inputs the same content reuses the stamped folder.
    std::fs::remove_file(lib.root().join("derived").join(".model-digests.json")).unwrap();
    let preview_after_cache_loss = restarted.plan(&model, &LaunchOptions::default()).unwrap();
    assert!(preview_after_cache_loss.derived.as_ref().is_some_and(|d| d.state == "missing"), "unhashed preview cannot reuse until read once");
    let resolved = restarted.resolve_inputs(preview_after_cache_loss, &NoProgress).unwrap();
    assert!(resolved.derived.is_none() && resolved.extra_disk_bytes == 0, "after one read, the same stamped folder is reused");
    restarted.prepare(&resolved, &NoProgress).unwrap();
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "cache loss caused hashing only, never conversion");

    // A hardlink alias at another path has no path-keyed digest entry yet: one read, then the
    // same content identity reuses the managed conversion (same content, same tools, same Control).
    let alias_dir = root.join("alias");
    std::fs::create_dir_all(&alias_dir).unwrap();
    let alias1 = alias_dir.join(name1);
    std::fs::hard_link(&lib_shard1, &alias1).unwrap();
    std::fs::hard_link(&shard2, &alias_dir.join(name2)).unwrap();
    let alias_model = ModelFiles::from_gguf(&alias1).unwrap();
    let alias_preview = restarted.plan(&alias_model, &LaunchOptions::default()).unwrap();
    assert!(alias_preview.derived.as_ref().is_some_and(|d| d.state == "missing"), "a new hardlink path needs one content read first");
    let alias_resolved = restarted.resolve_inputs(alias_preview, &NoProgress).unwrap();
    assert!(alias_resolved.derived.is_none() && alias_resolved.extra_disk_bytes == 0, "same content via hardlink alias reuses conversion");
    restarted.prepare(&alias_resolved, &NoProgress).unwrap();
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "hardlink alias did not call the converter");

    // A converted model with the old incompatible launch setting: the setting is refused before
    // conversion planning, and does not damage or redo the managed conversion.
    let bad_opts = LaunchOptions {
        tuning: Tuning { conversation_cache_mib: Some(ConversationCache::Auto), ..Default::default() },
        ..Default::default()
    };
    let err = restarted.plan(&model, &bad_opts).unwrap_err().to_string();
    assert!(err.contains("--conversation-cache-mib auto") && err.contains("PolyStrata"), "configuration refusal names the setting: {err}");
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "post-conversion startup/config refusal did not invoke conversion");
    assert!(restarted.plan(&model, &LaunchOptions::default()).unwrap().derived.is_none(), "the managed conversion is still fresh after the refused start");

    // Simulated engine update whose Control conversion tools are byte-identical and which carries
    // the inherited derived-identity.json the updater writes: the new active build reuses the
    // conversion without asking for another ~21.7 GB.
    let ctl75 = root.join("controls").join("ctl-75");
    write_tool_scripts(&ctl75, &log, "same-tools");
    let build75 = install_build(&lib, "0.1.75", &ctl75, &python, Some("strata-control 0.1.74"));
    plinth_engines::active::write(&lib, EngineId::Strata, "0.1.75-cuda13", Some("0.1.74-cuda13"), "synthetic update").unwrap();
    let after_same_tools = StrataAdapter::new(lib.clone());
    let plan_update_same = after_same_tools.plan(&model, &LaunchOptions::default()).unwrap();
    assert_eq!(plan_update_same.build.build.version, "0.1.75", "the new build is chosen");
    assert!(plan_update_same.derived.is_none() && plan_update_same.extra_disk_bytes == 0, "same tools + inherited Control identity reuse the conversion: {:?}", plan_update_same.warnings);
    after_same_tools.prepare(&plan_update_same, &NoProgress).unwrap();
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "update with identical tools did not call the converter");
    assert_eq!(build74.build.version, "0.1.74");

    // Simulated update whose conversion tools changed: the new active build needs a new conversion,
    // but Plinth does not start it or require it while the previous build still has the stamped
    // files; the model keeps using the old build and states the reason. Explicitly picking the new
    // build plans a conversion only then.
    let ctl76 = root.join("controls").join("ctl-76");
    write_tool_scripts(&ctl76, &log, "changed-tools");
    let build76 = install_build(&lib, "0.1.76", &ctl76, &python, None);
    plinth_engines::active::write(&lib, EngineId::Strata, "0.1.76-cuda13", Some("0.1.75-cuda13"), "synthetic update").unwrap();
    let after_changed_tools = StrataAdapter::new(lib.clone());
    let plan_fallback = after_changed_tools.plan(&model, &LaunchOptions::default()).unwrap();
    assert_eq!(plan_fallback.build.build.version, "0.1.75", "the model keeps using the installed build with matching stamped files");
    assert!(plan_fallback.derived.is_none() && plan_fallback.extra_disk_bytes == 0, "no automatic rewrite is requested");
    let warning = plan_fallback.warnings.join(" ");
    assert!(warning.contains("Strata 0.1.76 is the newest build") && warning.contains("Plinth never does that by itself"), "the fallback is explained: {warning}");
    after_changed_tools.prepare(&plan_fallback, &NoProgress).unwrap();
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "fallback did not call the converter");
    let explicit_new = LaunchOptions {
        build: Some(BuildRef { engine: EngineId::Strata, version: "0.1.76".into(), backend: Backend::Cuda13 }),
        ..Default::default()
    };
    let plan_explicit_new = after_changed_tools.plan(&model, &explicit_new).unwrap();
    assert!(plan_explicit_new.derived.as_ref().is_some_and(|d| d.state == "missing"), "explicitly selecting a build with changed tools plans a conversion");
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "even explicit selection only plans unless approved");

    // Explicit external conversion adoption (CLI `engine adopt strata-gguf ready.json`): the
    // non-pinned model's own content hash, the build's tools and Control version are compared;
    // mismatches stamp nothing, a full match is hardlinked/stamped and reused read-only.
    let ext = root.join("external-conversion");
    let uuid = "prototype-run";
    let out_root = ext.join(uuid);
    std::fs::create_dir_all(out_root.join("pack").join("tokenizer")).unwrap();
    let out_files: Vec<(&str, &[u8])> = vec![
        ("trunk40.gguf", b"synthetic trunk from external conversion"),
        ("expert-profile.bin", b"synthetic profile from external conversion"),
        ("pack/dense.bin", b"synthetic dense from external conversion"),
        ("pack/tokenizer/tokenizer.json", b"{}"),
    ];
    for (rel, bytes) in &out_files {
        std::fs::write(out_root.join(rel), bytes).unwrap();
    }
    let shas = |p: &Path| plinth_core::hash::sha256_file(p).unwrap().0;
    let tool_shas: serde_json::Map<String, serde_json::Value> = GGUF_TOOLS.iter().map(|t| ((*t).to_string(), serde_json::json!(shas(&ctl76.join("tools").join(t))))).collect();
    let ready = serde_json::json!({
        "preparedAt": "2026-12-19T00:00:00.000Z",
        "identity": {
            "release": { "product_version": "0.1.76" },
            "options": { "trunk": 40, "compatBf16": true, "expertsBin": false, "profile": [40, 256] },
            "source": [
                { "path": shard1.to_string_lossy(), "size": std::fs::metadata(&shard1).unwrap().len(), "sha256": shas(&shard1) },
                { "path": shard2.to_string_lossy(), "size": std::fs::metadata(&shard2).unwrap().len(), "sha256": shas(&shard2) }
            ],
            "tools": tool_shas
        },
        "outputs": out_files.iter().map(|(rel, bytes)| serde_json::json!({
            "name": format!("{uuid}/{rel}"),
            "size": bytes.len(),
            "sha256": plinth_core::hash::sha256_bytes(bytes)
        })).collect::<Vec<_>>()
    });
    let ready_path = ext.join("ready.json");
    std::fs::write(&ready_path, serde_json::to_vec_pretty(&ready).unwrap()).unwrap();
    let (dir76, st76) = restarted.gguf_status_for(&build76, &model).unwrap();
    assert!(!st76.usable(), "the changed-tools build has no converted files yet");

    // Content, tools and Control version must each match: any mismatch is refused and stamps nothing.
    let mut negative_errors = Vec::new();
    let mut wrong_tool = ready.clone();
    wrong_tool["identity"]["tools"]["iq_pack.py"] = serde_json::json!("0".repeat(64));
    let wrong_tool_path = ext.join("ready-wrong-tool.json");
    std::fs::write(&wrong_tool_path, serde_json::to_vec_pretty(&wrong_tool).unwrap()).unwrap();
    let e = restarted.adopt_gguf(&wrong_tool_path, true, &NoProgress).unwrap_err().to_string();
    assert!(e.contains("tool:iq_pack.py") && e.contains("not stamped"), "wrong tool identity refused: {e}");
    assert!(!dir76.exists(), "a mismatched tool stamps nothing");
    negative_errors.push(format!("wrong-tool: {e}"));

    let mut wrong_source = ready.clone();
    wrong_source["identity"]["source"][0]["sha256"] = serde_json::json!("0".repeat(64));
    let wrong_source_path = ext.join("ready-wrong-source.json");
    std::fs::write(&wrong_source_path, serde_json::to_vec_pretty(&wrong_source).unwrap()).unwrap();
    let e = restarted.adopt_gguf(&wrong_source_path, true, &NoProgress).unwrap_err().to_string();
    assert!(e.contains("content:shard-1") && e.contains("hashes to") && e.contains("nothing stamped"), "wrong source content refused: {e}");
    assert!(!dir76.exists(), "a mismatched source stamps nothing");
    negative_errors.push(format!("wrong-source: {e}"));

    let mut wrong_control = ready.clone();
    wrong_control["identity"]["release"]["product_version"] = serde_json::json!("0.1.75");
    let wrong_control_path = ext.join("ready-wrong-control.json");
    std::fs::write(&wrong_control_path, serde_json::to_vec_pretty(&wrong_control).unwrap()).unwrap();
    let e = restarted.adopt_gguf(&wrong_control_path, true, &NoProgress).unwrap_err().to_string();
    assert!(e.contains("engine/control version") && e.contains("not stamped"), "wrong Control identity refused: {e}");
    assert!(!dir76.exists(), "a mismatched Control version stamps nothing");
    negative_errors.push(format!("wrong-control: {e}"));

    let mut wrong_size = ready.clone();
    wrong_size["identity"]["source"][1]["size"] = serde_json::json!(std::fs::metadata(&shard2).unwrap().len() + 1);
    let wrong_size_path = ext.join("ready-wrong-size.json");
    std::fs::write(&wrong_size_path, serde_json::to_vec_pretty(&wrong_size).unwrap()).unwrap();
    let e = restarted.adopt_gguf(&wrong_size_path, true, &NoProgress).unwrap_err().to_string();
    assert!(e.contains("content:shard-2") && e.contains("the record says") && e.contains("nothing stamped"), "wrong source size refused: {e}");
    assert!(!dir76.exists(), "a mismatched source size stamps nothing");
    negative_errors.push(format!("wrong-size: {e}"));

    let mut wrong_options = ready.clone();
    wrong_options["identity"]["options"]["trunk"] = serde_json::json!(32);
    let wrong_options_path = ext.join("ready-wrong-options.json");
    std::fs::write(&wrong_options_path, serde_json::to_vec_pretty(&wrong_options).unwrap()).unwrap();
    let e = restarted.adopt_gguf(&wrong_options_path, true, &NoProgress).unwrap_err().to_string();
    assert!(e.contains("preparation settings") && e.contains("not stamped"), "wrong preparation options refused: {e}");
    assert!(!dir76.exists(), "mismatched preparation options stamp nothing");
    negative_errors.push(format!("wrong-options: {e}"));

    // Any refusal must leave no cache entry, folder, link or converter call behind, including for
    // source paths Plinth had not hashed before this adoption attempt.
    assert!(plinth_engines::model_digest::known(&lib, &shard1).is_none(), "refused adoption records no shard-1 digest");
    assert!(plinth_engines::model_digest::known(&lib, &shard2).is_none(), "refused adoption records no shard-2 digest");
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "refused adoption calls no converter");

    // Output names must stay below the record's folder and the library's derived folder. These
    // names would escape through `..`, an absolute path or a drive prefix if they were joined.
    let escaped = ext.join("escaped.bin");
    let escaped_bytes = b"synthetic escaping output";
    std::fs::write(&escaped, escaped_bytes).unwrap();
    let mut traversal_errors = Vec::new();
    for (label, bad_name) in [
        ("slash-parent", format!("{uuid}/../escaped.bin")),
        ("backslash-parent", format!("{uuid}\\..\\escaped.bin")),
        ("absolute", "/escaped.bin".to_string()),
        ("drive-prefixed", "C:/escaped.bin".to_string()),
    ] {
        let mut bad = ready.clone();
        bad["outputs"][0]["name"] = serde_json::json!(bad_name);
        bad["outputs"][0]["size"] = serde_json::json!(escaped_bytes.len());
        bad["outputs"][0]["sha256"] = serde_json::json!(plinth_core::hash::sha256_bytes(escaped_bytes));
        let bad_path = ext.join(format!("ready-bad-path-{label}.json"));
        std::fs::write(&bad_path, serde_json::to_vec_pretty(&bad).unwrap()).unwrap();
        let e = restarted.adopt_gguf(&bad_path, true, &NoProgress).unwrap_err().to_string();
        assert!(e.contains("Unexpected output name") && e.contains("nothing stamped"), "unsafe output path {label} refused: {e}");
        assert!(!dir76.exists(), "unsafe output path {label} creates no derived folder");
        assert!(!lib.root().join("derived").join("strata").join("escaped.bin").exists(), "unsafe output path {label} creates nothing outside the derived folder");
        assert_eq!(std::fs::read(&escaped).unwrap(), escaped_bytes, "unsafe output path {label} leaves the external file unchanged");
        traversal_errors.push(format!("{label}: {e}"));
    }

    // A failure after the first hardlink (second output already present with another size) must
    // roll back the link it made, leave no stamp/record copy and never modify the source files.
    std::fs::create_dir_all(&dir76).unwrap();
    std::fs::write(dir76.join("expert-profile.bin"), b"blocker").unwrap();
    let link_error = restarted.adopt_gguf(&ready_path, true, &NoProgress).unwrap_err().to_string();
    assert!(link_error.contains("already exists with a different size"), "conflicting target refused: {link_error}");
    assert!(!dir76.join("trunk40.gguf").exists(), "partial hardlink is rolled back");
    assert!(!dir76.join("build_stamp.json").exists(), "no stamp after a failed link");
    assert!(!dir76.join("prototype-ready.json").exists(), "no copied record after a failed link");
    assert!(!dir76.join("adopted.json").exists(), "no adoption note after a failed link");
    for (rel, bytes) in &out_files {
        assert_eq!(std::fs::read(out_root.join(rel)).unwrap(), *bytes, "failed adoption left the source {rel} unchanged");
    }
    assert!(plinth_engines::model_digest::known(&lib, &shard1).is_none(), "failed link records no source digest");
    let plan_after_refusal = restarted.plan(&model, &explicit_new).unwrap();
    assert!(plan_after_refusal.derived.as_ref().is_some_and(|d| d.state == "missing"), "a refused adoption leaves the explicit build needing conversion without starting it");
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "a refused adoption never auto-converts");
    std::fs::remove_dir_all(&dir76).unwrap();

    // With source content, conversion tools and Control version matching the current build, an
    // explicitly chosen external conversion is adopted (hardlinked and stamped) under the same
    // content identity the plan computes for this non-pinned model; it then reuses read-only.
    let adopt_report = restarted.adopt_gguf(&ready_path, true, &NoProgress).unwrap();
    assert_eq!(adopt_report.dir, dir76, "adoption stamps the directory the current plan looks up");
    assert_eq!((adopt_report.files, adopt_report.already_present), (4, false));
    assert!(restarted.gguf_status_for(&build76, &model).unwrap().1.usable(), "the adopted folder checks fresh");
    for (rel, bytes) in &out_files {
        let source = out_root.join(rel);
        assert_eq!(std::fs::read(&source).unwrap(), *bytes, "adoption leaves the external source {rel} unchanged");
        assert_eq!(shas(&source), plinth_core::hash::sha256_bytes(bytes), "the external source {rel} still has its original content hash");
    }
    assert_eq!(plinth_engines::model_digest::known(&lib, &shard1).as_deref(), Some(shas(&shard1).as_str()), "successful adoption caches the verified shard-1 digest");
    assert_eq!(plinth_engines::model_digest::known(&lib, &shard2).as_deref(), Some(shas(&shard2).as_str()), "successful adoption caches the verified shard-2 digest");
    let plan_adopted = restarted.plan(&model, &explicit_new).unwrap();
    assert_eq!(plan_adopted.build.build.version, "0.1.76");
    assert!(plan_adopted.derived.is_none() && plan_adopted.extra_disk_bytes == 0, "the adopted conversion is reused read-only");
    restarted.prepare(&plan_adopted, &NoProgress).unwrap();
    assert_eq!(tool_log_lines(&log), calls_after_conversion, "adoption/reuse did not run a converter");
    let plan_default_after_adopt = restarted.plan(&model, &LaunchOptions::default()).unwrap();
    assert_eq!(plan_default_after_adopt.build.build.version, "0.1.76");
    assert!(plan_default_after_adopt.derived.is_none(), "the active build now reuses the adopted folder by default");

    // Evidence: paths are under the station; keep the summary JSON in the test output.
    let summary = serde_json::json!({
        "root": root.to_string_lossy(),
        "estimate_bytes": d0.needs_bytes,
        "estimate_gb": d0.needs_bytes as f64 / 1e9,
        "managed_dir": d0.dir.to_string_lossy(),
        "conversion_calls": calls_after_conversion,
        "adopt_negative_errors": negative_errors,
        "adopt_traversal_errors": traversal_errors,
        "adopt_link_failure": link_error,
        "adopt_dir": adopt_report.dir.to_string_lossy(),
        "adopt_files": adopt_report.files,
        "adopt_already_present": adopt_report.already_present,
        "update_same_tools_warning": plan_update_same.warnings,
        "update_changed_tools_warning": plan_fallback.warnings,
        "explicit_new_build_needs_bytes": plan_explicit_new.derived.as_ref().map(|d| d.needs_bytes),
        "build75": build75.build.version,
    });
    std::fs::write(root.join("summary.json"), serde_json::to_vec_pretty(&summary).unwrap()).unwrap();
    eprintln!("PATROL498_SUMMARY={}", serde_json::to_string(&summary).unwrap());
    if std::env::var("PATROL498_KEEP").is_err() {
        let _ = std::fs::remove_dir_all(&root);
    }
}
