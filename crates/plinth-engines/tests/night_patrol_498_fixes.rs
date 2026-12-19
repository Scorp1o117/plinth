//! Night-patrol regression checks for PR #394 (0a0a0d55): four verified adoption defects.
//! Synthetic, isolated only: tiny GGUF headers, tiny stub converters, and sparse pinned-size
//! files with old mtimes and a future record timestamp so no real model is allocated or read.

use std::path::{Path, PathBuf};
use std::process::Command;

use plinth_core::fingerprint::{Inputs, SourceInput};
use plinth_engines::adapter::{EngineAdapter, NoProgress};
use plinth_engines::derived::{self, OutFile, Ready};
use plinth_engines::engine_build;
use plinth_engines::qwen4::GGUF_SHARDS;
use plinth_engines::strata::{StrataAdapter, GGUF_TOOLS};
use plinth_engines::*;

const A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn python_exe() -> PathBuf {
    if let Ok(p) = std::env::var("PLINTH_TEST_PYTHON") {
        return PathBuf::from(p);
    }
    for name in ["python", "python3"] {
        if let Ok(out) = Command::new(name).args(["-c", "import sys; print(sys.executable)"]).output() {
            if out.status.success() {
                return PathBuf::from(String::from_utf8_lossy(&out.stdout).trim().to_string());
            }
        }
    }
    panic!("python is available for synthetic fixtures");
}

fn shas(p: &Path) -> String {
    plinth_core::hash::sha256_file(p).unwrap().0
}

fn direct_inputs() -> Inputs {
    Inputs {
        engine_id: "strata".into(),
        engine_version: "1".into(),
        format_version: 1,
        prep_flags: vec!["x".into()],
        sources: vec![SourceInput::new("weights:s1", A)],
    }
}

fn direct_fixture(root: &Path, body: &[u8]) -> (Library, Ready, Vec<OutFile>, Inputs) {
    let lib = Library::new(root.join("lib"));
    let src = root.join("proto/key");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("trunk.gguf"), body).unwrap();
    let ready_path = src.join("ready.json");
    std::fs::write(&ready_path, br#"{"preparedAt":"2026-12-06T00:00:00.000Z"}"#).unwrap();
    let outs = vec![OutFile {
        from: src.join("trunk.gguf"),
        rel: PathBuf::from("trunk.gguf"),
        size: body.len() as u64,
        sha256: Some(plinth_core::hash::sha256_bytes(body)),
    }];
    (lib, Ready::load(&ready_path).unwrap(), outs, direct_inputs())
}

#[test]
fn same_size_unverified_target_is_refused_and_not_stamped_fresh() {
    let t = tempfile::tempdir().unwrap();
    let body = b"expected trunk bytes";
    let (lib, ready, outs, input) = direct_fixture(t.path(), body);
    let dir = derived::derived_dir(&lib, EngineId::Strata, "gguf", &input).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let corrupt = vec![b'X'; body.len()];
    std::fs::write(dir.join("trunk.gguf"), &corrupt).unwrap();

    let err = derived::adopt(&lib, EngineId::Strata, "gguf", &input, &input, &ready, &outs, true, vec![], &NoProgress)
        .expect_err("a same-size existing file with other content must not be stamped fresh")
        .to_string();
    assert!(err.contains("already exists") && err.contains("different content"), "{err}");
    assert_eq!(std::fs::read(dir.join("trunk.gguf")).unwrap(), corrupt, "the pre-existing file is left untouched");
    assert!(!dir.join("build_stamp.json").exists(), "no stamp on a refused same-size target");
    assert!(!dir.join("adopted.json").exists() && !dir.join("prototype-ready.json").exists(), "no adoption metadata on refusal");
    let (_, status) = derived::lookup(&lib, EngineId::Strata, "gguf", &input).unwrap();
    assert!(!status.usable(), "the folder is not fresh: {status:?}");
    assert_eq!(std::fs::read(ready.dir().join("trunk.gguf")).unwrap(), body, "the external source is untouched");

    // A same-size target whose content does match the record is still accepted without rewriting it.
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("trunk.gguf"), body).unwrap();
    let report = derived::adopt(&lib, EngineId::Strata, "gguf", &input, &input, &ready, &outs, true, vec![], &NoProgress).unwrap();
    assert!(!report.already_present);
    let (_, status) = derived::lookup(&lib, EngineId::Strata, "gguf", &input).unwrap();
    assert!(status.usable(), "{status:?}");
}

#[test]
fn metadata_names_never_write_through_hardlinks_or_overwrite_existing_files() {
    let t = tempfile::tempdir().unwrap();
    for name in ["adopted.json", "prototype-ready.json", "build_stamp.json"] {
        let root = t.path().join(format!("out-{}", name.replace('.', "_")));
        let lib = Library::new(root.join("lib"));
        let src = root.join("proto/key");
        std::fs::create_dir_all(&src).unwrap();
        let trunk = b"expected trunk bytes";
        let external = format!("EXTERNAL ORIGINAL {name} SENTINEL").into_bytes();
        std::fs::write(src.join("trunk.gguf"), trunk).unwrap();
        std::fs::write(src.join(name), &external).unwrap();
        let ready_path = src.join("ready.json");
        std::fs::write(&ready_path, br#"{"preparedAt":"2026-12-06T00:00:00.000Z"}"#).unwrap();
        let ready = Ready::load(&ready_path).unwrap();
        let input = direct_inputs();
        let outs = vec![
            OutFile { from: src.join("trunk.gguf"), rel: PathBuf::from("trunk.gguf"), size: trunk.len() as u64, sha256: Some(plinth_core::hash::sha256_bytes(trunk)) },
            OutFile { from: src.join(name), rel: PathBuf::from(name), size: external.len() as u64, sha256: Some(plinth_core::hash::sha256_bytes(&external)) },
        ];
        let err = derived::adopt(&lib, EngineId::Strata, "gguf", &input, &input, &ready, &outs, true, vec![], &NoProgress)
            .expect_err("an output named like Plinth metadata must be refused")
            .to_string();
        assert!(err.contains("metadata file name") && err.contains("nothing stamped"), "{name}: {err}");
        assert_eq!(std::fs::read(src.join(name)).unwrap(), external, "{name}: external source bytes untouched");
        assert_eq!(std::fs::read(src.join("trunk.gguf")).unwrap(), trunk, "{name}: external trunk untouched");
        assert!(!lib.root().join("derived").exists(), "{name}: nothing was linked or stamped");

        // Pre-existing metadata in the derived folder is also preserved, never overwritten.
        let root2 = t.path().join(format!("existing-{}", name.replace('.', "_")));
        let (lib2, ready2, outs2, input2) = direct_fixture(&root2, trunk);
        let dir2 = derived::derived_dir(&lib2, EngineId::Strata, "gguf", &input2).unwrap();
        std::fs::create_dir_all(&dir2).unwrap();
        let sentinel = b"existing user metadata sentinel";
        std::fs::write(dir2.join(name), sentinel).unwrap();
        let err2 = derived::adopt(&lib2, EngineId::Strata, "gguf", &input2, &input2, &ready2, &outs2, true, vec![], &NoProgress)
            .expect_err("existing metadata must not be overwritten")
            .to_string();
        assert!(err2.contains("does not overwrite an existing file"), "{name}: {err2}");
        assert_eq!(std::fs::read(dir2.join(name)).unwrap(), sentinel, "{name}: existing metadata preserved");
        assert!(!dir2.join("trunk.gguf").exists(), "{name}: no partial link created");
        for other in ["prototype-ready.json", "build_stamp.json", "adopted.json"] {
            if other != name {
                assert!(!dir2.join(other).exists(), "{name}: no other metadata {other} created");
            }
        }
        assert_eq!(std::fs::read(ready2.dir().join("trunk.gguf")).unwrap(), trunk, "{name}: source preserved");
    }
}

fn s(out: &mut Vec<u8>, v: &str) {
    out.extend((v.len() as u64).to_le_bytes());
    out.extend(v.as_bytes());
}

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

fn write_tool_scripts(ctl: &Path) {
    let tools = ctl.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    std::fs::write(ctl.join("serve").join("server.py"), "# synthetic control\n").unwrap();
    std::fs::write(tools.join("qwen4_split_gguf.py"), "# synthetic split\n").unwrap();
    std::fs::write(tools.join("iq_pack.py"), "# synthetic pack\n").unwrap();
    std::fs::write(tools.join("make_profile.py"), "# synthetic profile\n").unwrap();
    std::fs::write(tools.join("strata_tokenizer.py"), "# synthetic tokenizer\n").unwrap();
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

fn sparse_file(python: &Path, path: &Path, size: u64) {
    let script = r#"
import os, sys, ctypes
p = sys.argv[1]
n = int(sys.argv[2])
if os.name == 'nt':
    from ctypes import wintypes
    k = ctypes.WinDLL('kernel32', use_last_error=True)
    k.CreateFileW.restype = ctypes.c_void_p
    k.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p]
    h = k.CreateFileW(p, 0x40000000, 7, None, 2, 0x200, None)
    if h in (None, ctypes.c_void_p(-1).value):
        raise OSError(ctypes.get_last_error())
    dr = wintypes.DWORD(0)
    if not k.DeviceIoControl(ctypes.c_void_p(h), 0x900C4, None, 0, None, 0, ctypes.byref(dr), None):
        raise OSError(ctypes.get_last_error())
    k.SetFilePointerEx.argtypes = [ctypes.c_void_p, ctypes.c_longlong, ctypes.c_void_p, wintypes.DWORD]
    k.SetEndOfFile.argtypes = [ctypes.c_void_p]
    if not k.SetFilePointerEx(ctypes.c_void_p(h), n, None, 0):
        raise OSError(ctypes.get_last_error())
    if not k.SetEndOfFile(ctypes.c_void_p(h)):
        raise OSError(ctypes.get_last_error())
    k.CloseHandle.argtypes = [ctypes.c_void_p]
    k.CloseHandle(ctypes.c_void_p(h))
else:
    with open(p, 'wb') as f:
        f.truncate(n)
os.utime(p, (1577836800, 1577836800))
"#;
    let out = Command::new(python).args(["-c", script]).arg(path).arg(size.to_string()).output().unwrap();
    assert!(out.status.success(), "sparse helper failed: {}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(std::fs::metadata(path).unwrap().len(), size);
}

struct Fixture {
    _tmp: tempfile::TempDir,
    lib: Library,
    shard1: PathBuf,
    shard2: PathBuf,
    ready_path: PathBuf,
    out_root: PathBuf,
    out_files: Vec<(&'static str, &'static [u8])>,
    build: InstalledBuild,
    adapter: StrataAdapter,
    ready: serde_json::Value,
}

const OUT_FILES: [(&str, &[u8]); 4] = [
    ("trunk40.gguf", b"synthetic trunk from external conversion"),
    ("expert-profile.bin", b"synthetic profile from external conversion"),
    ("pack/dense.bin", b"synthetic dense from external conversion"),
    ("pack/tokenizer/tokenizer.json", b"{}"),
];

fn nonpinned_fixture(name: &str, bundle_version: &str, product: &str, identity: Option<&str>) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let _ = name;
    let lib = Library::new(root.join("lib"));
    let python = python_exe();
    let ctl = root.join("controls").join("ctl");
    write_tool_scripts(&ctl);
    let build = install_build(&lib, bundle_version, &ctl, &python, identity);
    let outside = root.join("models-outside");
    std::fs::create_dir_all(&outside).unwrap();
    let shard1 = outside.join("model-00001-of-00002.gguf");
    let shard2 = outside.join("model-00002-of-00002.gguf");
    std::fs::write(&shard1, gguf_bytes(&[("blk.0.attn_q.weight", &[10_700_000_000, 1], 8, 0)], 32, 1)).unwrap();
    std::fs::write(&shard2, gguf_bytes(&[("per_layer_token_embd.weight", &[128, 2], 8, 0)], 272, 2)).unwrap();
    let ext = root.join("external-conversion");
    let uuid = "prototype-run";
    let out_root = ext.join(uuid);
    std::fs::create_dir_all(out_root.join("pack").join("tokenizer")).unwrap();
    for (rel, bytes) in OUT_FILES {
        std::fs::write(out_root.join(rel), bytes).unwrap();
    }
    let tool_shas: serde_json::Map<String, serde_json::Value> = GGUF_TOOLS.iter().map(|t| ((*t).to_string(), serde_json::json!(shas(&ctl.join("tools").join(t))))).collect();
    let ready = serde_json::json!({
        "preparedAt": "2099-01-01T00:00:00.000Z",
        "identity": {
            "release": { "product_version": product },
            "options": { "trunk": 40, "compatBf16": true, "expertsBin": false, "profile": [40, 256] },
            "source": [
                { "path": shard1.to_string_lossy(), "size": std::fs::metadata(&shard1).unwrap().len(), "sha256": shas(&shard1) },
                { "path": shard2.to_string_lossy(), "size": std::fs::metadata(&shard2).unwrap().len(), "sha256": shas(&shard2) }
            ],
            "tools": tool_shas
        },
        "outputs": OUT_FILES.iter().map(|(rel, bytes)| serde_json::json!({
            "name": format!("{uuid}/{rel}"),
            "size": bytes.len(),
            "sha256": plinth_core::hash::sha256_bytes(bytes)
        })).collect::<Vec<_>>()
    });
    let ready_path = ext.join("ready.json");
    std::fs::write(&ready_path, serde_json::to_vec_pretty(&ready).unwrap()).unwrap();
    let adapter = StrataAdapter::new(lib.clone());
    Fixture { _tmp: tmp, lib, shard1, shard2, ready_path, out_root, out_files: OUT_FILES.to_vec(), build, adapter, ready }
}

#[test]
fn control_update_with_same_tools_accepts_actual_release_and_inherits_identity() {
    for (label, product, expect_ok) in [
        ("actual-release", "0.1.76", true),
        ("inherited-version", "0.1.75", true),
        ("unrelated-version", "0.1.77", false),
    ] {
        let f = nonpinned_fixture(label, "0.1.76", product, Some("strata-control 0.1.75"));
        let result = f.adapter.adopt_gguf(&f.ready_path, true, &NoProgress);
        if !expect_ok {
            let err = result.expect_err("an unrelated Control version must still be refused").to_string();
            assert!(err.contains("engine/control version") && err.contains("not stamped"), "{label}: {err}");
            assert!(!f.lib.root().join("derived").exists(), "{label}: nothing stamped");
            continue;
        }
        let report = result.unwrap_or_else(|e| panic!("{label}: valid same-tools adoption refused: {e}"));
        let stamp: serde_json::Value = serde_json::from_slice(&std::fs::read(report.dir.join("build_stamp.json")).unwrap()).unwrap();
        assert_eq!(stamp["inputs"]["engine_version"], "strata-control 0.1.75", "{label}: inherited cache identity is kept");
        let model = ModelFiles::from_gguf(&f.shard1).unwrap();
        let (dir, status) = f.adapter.gguf_status_for(&f.build, &model).unwrap();
        assert_eq!(dir, report.dir, "{label}: stamp is under the model's planned folder");
        assert!(status.usable(), "{label}: adopted folder is fresh: {status:?}");
        let plan = f.adapter.plan(&model, &LaunchOptions::default()).unwrap();
        assert!(plan.derived.is_none() && plan.extra_disk_bytes == 0, "{label}: reuse without reconverting: {:?}", plan.derived);
        for (rel, bytes) in &f.out_files {
            assert_eq!(&std::fs::read(f.out_root.join(rel)).unwrap(), bytes, "{label}: external source {rel} unchanged");
        }
        let again = f.adapter.adopt_gguf(&f.ready_path, true, &NoProgress).unwrap();
        assert!(again.already_present, "{label}: idempotent second adoption");
    }
}

#[test]
fn pinned_record_without_size_stays_in_pinned_identity() {
    let f = nonpinned_fixture("pinned-missing-size-mismatch", "0.1.76", "0.1.76", None);
    let mut ready = f.ready.clone();
    ready["identity"]["source"] = serde_json::json!([
        { "path": f.shard1.to_string_lossy(), "sha256": GGUF_SHARDS[0].sha256 },
        { "path": f.shard2.to_string_lossy(), "sha256": GGUF_SHARDS[1].sha256 }
    ]);
    let ready_path = f.ready_path.parent().unwrap().join("ready-pinned-missing-size.json");
    std::fs::write(&ready_path, serde_json::to_vec_pretty(&ready).unwrap()).unwrap();
    let err = f.adapter.adopt_gguf(&ready_path, true, &NoProgress).expect_err("the tiny files are not the published pinned files").to_string();
    assert!(err.contains("weights:shard-1") && err.contains("published file"), "missing size must keep the pinned role check: {err}");
    assert!(!err.contains("content:shard-1") && !err.contains("hashes to"), "missing size must not enter the content identity branch: {err}");
    assert!(!f.lib.root().join("derived").exists(), "nothing stamped on the refused pinned record");
}

#[test]
fn pinned_record_without_size_adopts_sparse_shards_as_weights() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let lib = Library::new(root.join("lib"));
    let python = python_exe();
    let ctl = root.join("controls").join("ctl");
    write_tool_scripts(&ctl);
    let build = install_build(&lib, "0.1.76", &ctl, &python, None);
    let pins = root.join("pinned");
    std::fs::create_dir_all(&pins).unwrap();
    let shard1 = pins.join("UD-Q4_K_XL-00001-of-00002.gguf");
    let shard2 = pins.join("UD-Q4_K_XL-00002-of-00002.gguf");
    sparse_file(&python, &shard1, GGUF_SHARDS[0].size);
    sparse_file(&python, &shard2, GGUF_SHARDS[1].size);
    let ext = root.join("external");
    let out_root = ext.join("prototype-run");
    std::fs::create_dir_all(out_root.join("pack").join("tokenizer")).unwrap();
    for (rel, bytes) in OUT_FILES {
        std::fs::write(out_root.join(rel), bytes).unwrap();
    }
    let tool_shas: serde_json::Map<String, serde_json::Value> = GGUF_TOOLS.iter().map(|t| ((*t).to_string(), serde_json::json!(shas(&ctl.join("tools").join(t))))).collect();
    let ready = serde_json::json!({
        "preparedAt": "2099-01-01T00:00:00.000Z",
        "identity": {
            "release": { "product_version": "0.1.76" },
            "options": { "trunk": 40, "compatBf16": true, "expertsBin": false, "profile": [40, 256] },
            "source": [
                { "path": shard1.to_string_lossy(), "sha256": GGUF_SHARDS[0].sha256 },
                { "path": shard2.to_string_lossy(), "sha256": GGUF_SHARDS[1].sha256 }
            ],
            "tools": tool_shas
        },
        "outputs": OUT_FILES.iter().map(|(rel, bytes)| serde_json::json!({
            "name": format!("prototype-run/{rel}"),
            "size": bytes.len(),
            "sha256": plinth_core::hash::sha256_bytes(bytes)
        })).collect::<Vec<_>>()
    });
    let ready_path = ext.join("ready.json");
    std::fs::write(&ready_path, serde_json::to_vec_pretty(&ready).unwrap()).unwrap();
    let adapter = StrataAdapter::new(lib.clone());
    let report = adapter.adopt_gguf(&ready_path, true, &NoProgress).expect("pinned record without size must adopt under weights roles");
    let stamp: serde_json::Value = serde_json::from_slice(&std::fs::read(report.dir.join("build_stamp.json")).unwrap()).unwrap();
    let roles: Vec<&str> = stamp["inputs"]["sources"].as_array().unwrap().iter().filter_map(|s| s["role"].as_str()).collect();
    assert!(roles.contains(&"weights:shard-1") && roles.contains(&"weights:shard-2"), "pinned roles recorded: {roles:?}");
    assert!(!roles.iter().any(|r| r.starts_with("content:shard-")), "no content role for the fixed set: {roles:?}");
    let (dir, status) = adapter.gguf_status(&build).unwrap();
    assert_eq!(dir, report.dir, "the pinned plan finds the adopted folder");
    assert!(status.usable(), "pinned plan sees the adopted folder fresh: {status:?}");
    assert_eq!(std::fs::metadata(&shard1).unwrap().len(), GGUF_SHARDS[0].size);
    assert_eq!(std::fs::metadata(&shard2).unwrap().len(), GGUF_SHARDS[1].size);
    let again = adapter.adopt_gguf(&ready_path, true, &NoProgress).unwrap();
    assert!(again.already_present, "second adoption is idempotent");
}

#[test]
fn pinned_record_old_accepted_digest_imports_and_lookup_finds_it() {
    let old_sha = plinth_engines::qwen4::accepted_hashes(0)[1];
    for label in ["missing-size", "published-size"] {
        let f = nonpinned_fixture(label, "0.1.76", "0.1.76", None);
        let python = python_exe();
        let _ = std::fs::remove_file(&f.shard1);
        let _ = std::fs::remove_file(&f.shard2);
        sparse_file(&python, &f.shard1, GGUF_SHARDS[0].size);
        sparse_file(&python, &f.shard2, GGUF_SHARDS[1].size);
        let mut s1 = serde_json::json!({ "path": f.shard1.to_string_lossy(), "sha256": old_sha });
        let mut s2 = serde_json::json!({ "path": f.shard2.to_string_lossy(), "sha256": GGUF_SHARDS[1].sha256 });
        if label == "published-size" {
            s1["size"] = serde_json::json!(GGUF_SHARDS[0].size);
            s2["size"] = serde_json::json!(GGUF_SHARDS[1].size);
        }
        let mut ready = f.ready.clone();
        ready["identity"]["source"] = serde_json::json!([s1, s2]);
        let ready_path = f.ready_path.parent().unwrap().join(format!("ready-{label}-old.json"));
        std::fs::write(&ready_path, serde_json::to_vec_pretty(&ready).unwrap()).unwrap();
        let report = f.adapter.adopt_gguf(&ready_path, true, &NoProgress).unwrap_or_else(|e| panic!("{label}: old accepted digest record must import: {e}"));
        let stamp: serde_json::Value = serde_json::from_slice(&std::fs::read(report.dir.join("build_stamp.json")).unwrap()).unwrap();
        let roles: Vec<&str> = stamp["inputs"]["sources"].as_array().unwrap().iter().filter_map(|s| s["role"].as_str()).collect();
        assert!(roles.contains(&"weights:shard-1") && roles.contains(&"weights:shard-2"), "{label}: pinned roles recorded: {roles:?}");
        assert!(!roles.iter().any(|r| r.starts_with("content:shard-")), "{label}: no content role for the fixed set: {roles:?}");
        let shard1 = stamp["inputs"]["sources"].as_array().unwrap().iter().find(|s| s["role"] == "weights:shard-1").unwrap();
        assert_eq!(shard1["sha256"], old_sha, "{label}: stamped under the accepted digest the record names");
        let (dir, status) = f.adapter.gguf_status(&f.build).unwrap();
        assert_eq!(dir, report.dir, "{label}: the model-less lookup finds the old-digest folder");
        assert!(status.usable(), "{label}: old-digest stamp is fresh: {status:?}");
        let again = f.adapter.adopt_gguf(&ready_path, true, &NoProgress).unwrap();
        assert!(again.already_present, "{label}: second adoption is idempotent");
    }
}

#[test]
fn pinned_record_without_size_old_digest_mismatch_stays_pinned_even_when_hash_is_skipped() {
    let old_sha = plinth_engines::qwen4::accepted_hashes(0)[1];
    for verify_output in [true, false] {
        let f = nonpinned_fixture("pinned-old-mismatch", "0.1.76", "0.1.76", None);
        let mut ready = f.ready.clone();
        ready["identity"]["source"] = serde_json::json!([
            { "path": f.shard1.to_string_lossy(), "sha256": old_sha },
            { "path": f.shard2.to_string_lossy(), "sha256": GGUF_SHARDS[1].sha256 }
        ]);
        let ready_path = f.ready_path.parent().unwrap().join(format!("ready-old-mismatch-{verify_output}.json"));
        std::fs::write(&ready_path, serde_json::to_vec_pretty(&ready).unwrap()).unwrap();
        let err = f.adapter.adopt_gguf(&ready_path, verify_output, &NoProgress).expect_err("mismatched files must be refused").to_string();
        assert!(err.contains("weights:shard-1") && err.contains("published file"), "verify={verify_output}: {err}");
        assert!(!err.contains("content:shard-1") && !err.contains("hashes to"), "verify={verify_output}: stays pinned: {err}");
        assert!(!f.lib.root().join("derived").exists(), "verify={verify_output}: nothing stamped or residual");
    }
}

#[test]
fn skip_output_hash_reuses_existing_same_size_target_without_claiming_hash_verified() {
    let t = tempfile::tempdir().unwrap();
    // Existing same-size different-content target: explicit skip accepts on size, preserves the target.
    let root = t.path().join("same-size");
    let body = b"expected trunk bytes";
    let (lib, ready, outs, input) = direct_fixture(&root, body);
    let dir = derived::derived_dir(&lib, EngineId::Strata, "gguf", &input).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let corrupt = vec![b'X'; body.len()];
    std::fs::write(dir.join("trunk.gguf"), &corrupt).unwrap();
    let report = derived::adopt(&lib, EngineId::Strata, "gguf", &input, &input, &ready, &outs, false, vec![], &NoProgress).unwrap();
    assert!(!report.already_present && report.hashed_bytes == 0);
    assert_eq!(std::fs::read(dir.join("trunk.gguf")).unwrap(), corrupt, "existing same-size target is left untouched");
    let note: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("adopted.json")).unwrap()).unwrap();
    assert_eq!(note["outputs_hash_verified"], false, "skipped hashes are not recorded as verified");
    assert!(derived::lookup(&lib, EngineId::Strata, "gguf", &input).unwrap().1.usable());
    assert_eq!(std::fs::read(ready.dir().join("trunk.gguf")).unwrap(), body, "source unchanged");

    // Existing same-size hardlink with a hashless record: skip is honoured, no digest required.
    let root2 = t.path().join("hashless");
    let (lib2, ready2, mut outs2, input2) = direct_fixture(&root2, body);
    outs2[0].sha256 = None;
    let dir2 = derived::derived_dir(&lib2, EngineId::Strata, "gguf", &input2).unwrap();
    std::fs::create_dir_all(&dir2).unwrap();
    std::fs::hard_link(ready2.dir().join("trunk.gguf"), dir2.join("trunk.gguf")).unwrap();
    let report2 = derived::adopt(&lib2, EngineId::Strata, "gguf", &input2, &input2, &ready2, &outs2, false, vec![], &NoProgress).unwrap();
    assert!(!report2.already_present && report2.hashed_bytes == 0);
    let note2: serde_json::Value = serde_json::from_slice(&std::fs::read(dir2.join("adopted.json")).unwrap()).unwrap();
    assert_eq!(note2["outputs_hash_verified"], false);
    assert_eq!(std::fs::read(dir2.join("trunk.gguf")).unwrap(), body);

    // Default full hash still refuses the hashless existing target; skip still refuses a different size.
    let root3 = t.path().join("default-hashless");
    let (lib3, ready3, outs3, input3) = direct_fixture(&root3, body);
    let mut outs3_hashless = outs3.clone();
    outs3_hashless[0].sha256 = None;
    let dir3 = derived::derived_dir(&lib3, EngineId::Strata, "gguf", &input3).unwrap();
    std::fs::create_dir_all(&dir3).unwrap();
    std::fs::write(dir3.join("trunk.gguf"), body).unwrap();
    let err = derived::adopt(&lib3, EngineId::Strata, "gguf", &input3, &input3, &ready3, &outs3_hashless, true, vec![], &NoProgress).unwrap_err().to_string();
    assert!(err.contains("no hash") && err.contains("not stamped"), "{err}");
    assert!(!dir3.join("build_stamp.json").exists() && !dir3.join("adopted.json").exists());
    std::fs::write(dir3.join("trunk.gguf"), b"short").unwrap();
    let err = derived::adopt(&lib3, EngineId::Strata, "gguf", &input3, &input3, &ready3, &outs3,
        false, vec![], &NoProgress).unwrap_err().to_string();
    assert!(err.contains("different size") && err.contains("already exists"), "{err}");
    assert_eq!(std::fs::read(dir3.join("trunk.gguf")).unwrap(), b"short");
    assert!(!dir3.join("build_stamp.json").exists() && !dir3.join("adopted.json").exists());
}
