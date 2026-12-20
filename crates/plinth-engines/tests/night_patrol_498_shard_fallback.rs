//! Night-patrol regression for the shard Fresh/Missing/Stale fallback (PR #394 @ a906c50).
//! Synthetic, metadata-only: sparse pinned-size shards with tiny valid GGUF headers, digests
//! injected through the library's own `.model-digests.json`, tiny stamped folders and stub
//! converter scripts. No real weights are read, nothing is downloaded, no GPU is probed and no
//! real conversion runs.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use plinth_core::fingerprint::{self, Change, Inputs, Status};
use plinth_engines::adapter::{EngineAdapter, NoProgress};
use plinth_engines::engine_build;
use plinth_engines::model_digest;
use plinth_engines::qwen4::{self, GGUF_SHARDS};
use plinth_engines::strata::StrataAdapter;
use plinth_engines::*;

const OUT_FILES: [(&str, &[u8]); 4] = [
    ("trunk40.gguf", b"synthetic trunk from external conversion"),
    ("expert-profile.bin", b"synthetic profile from external conversion"),
    ("pack/dense.bin", b"synthetic dense from external conversion"),
    ("pack/tokenizer/tokenizer.json", b"{}"),
];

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
    panic!("python is available for sparse synthetic fixtures and stub converters");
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
    b.extend(41u32.to_le_bytes());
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

fn sparse_with_header(python: &Path, path: &Path, size: u64, header: &[u8]) {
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
os.utime(p, (1580000000, 1580000000))
"#;
    let out = Command::new(python).args(["-c", script]).arg(path).arg(size.to_string()).output().unwrap();
    assert!(out.status.success(), "sparse helper failed: {}", String::from_utf8_lossy(&out.stderr));
    let mut f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.write_all(header).unwrap();
    f.flush().unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), size);
}

fn write_tools(ctl: &Path, log: Option<&Path>) {
    let tools = ctl.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    std::fs::create_dir_all(ctl.join("serve")).unwrap();
    std::fs::write(ctl.join("serve").join("server.py"), "# synthetic control\n").unwrap();
    match log {
        None => {
            std::fs::write(tools.join("qwen4_split_gguf.py"), "# synthetic split\n").unwrap();
            std::fs::write(tools.join("iq_pack.py"), "# synthetic pack\n").unwrap();
            std::fs::write(tools.join("make_profile.py"), "# synthetic profile\n").unwrap();
            std::fs::write(tools.join("strata_tokenizer.py"), "# synthetic tokenizer\n").unwrap();
        }
        Some(log) => {
            let log = log.to_string_lossy().replace('\\', "/");
            let split = format!(
                "import pathlib, sys\nopen({log:?}, 'a', encoding='utf-8').write('qwen4_split_gguf.py\\n')\nout = pathlib.Path(sys.argv[sys.argv.index('--out')+1])\nout.write_bytes(b'synthetic trunk')\n"
            );
            let pack = format!(
                "import pathlib, sys\nopen({log:?}, 'a', encoding='utf-8').write('iq_pack.py\\n')\nout = pathlib.Path(sys.argv[sys.argv.index('--out')+1])\n(out / 'tokenizer').mkdir(parents=True, exist_ok=True)\n(out / 'dense.bin').write_bytes(b'synthetic dense')\n(out / 'tokenizer' / 'tokenizer.json').write_bytes(b'{{}}')\n"
            );
            let profile = format!(
                "import pathlib, sys\nopen({log:?}, 'a', encoding='utf-8').write('make_profile.py\\n')\nout = pathlib.Path(sys.argv[sys.argv.index('--out')+1])\nout.write_bytes(b'synthetic profile')\n"
            );
            std::fs::write(tools.join("qwen4_split_gguf.py"), split).unwrap();
            std::fs::write(tools.join("iq_pack.py"), pack).unwrap();
            std::fs::write(tools.join("make_profile.py"), profile).unwrap();
            std::fs::write(tools.join("strata_tokenizer.py"), "# synthetic tokenizer\n").unwrap();
        }
    }
}

fn install_build(lib: &Library, version: &str, control: &Path, python: &Path) -> InstalledBuild {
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
    engine_build::installed_builds(lib, EngineId::Strata)
        .into_iter()
        .find(|b| b.build.version == version)
        .expect("synthetic build is listed")
}

fn inject_digest(lib: &Library, path: &Path, sha256: &str) {
    let meta = std::fs::metadata(path).unwrap();
    let mtime_ns = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as i64;
    let mut key = path.to_string_lossy().to_lowercase();
    if cfg!(windows) {
        key = key.replace('/', "\\");
    }
    let cp = model_digest::cache_path(lib);
    let mut cache: serde_json::Value = std::fs::read(&cp).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| serde_json::json!({"files": {}}));
    cache["files"][key] = serde_json::json!({"size": meta.len(), "mtime_ns": mtime_ns, "sha256": sha256, "how": "patch"});
    std::fs::create_dir_all(cp.parent().unwrap()).unwrap();
    std::fs::write(&cp, serde_json::to_vec_pretty(&cache).unwrap()).unwrap();
}

fn variant_inputs(adapter: &StrataAdapter, build: &InstalledBuild, shard1_sha: &str) -> Inputs {
    let mut inputs = adapter.gguf_inputs(build).unwrap();
    for s in &mut inputs.sources {
        if s.role == "weights:shard-1" {
            s.sha256 = shard1_sha.to_string();
        }
    }
    inputs
}

fn set_variant(lib: &Library, inputs: &Inputs, state: &str, stale_marker: &str) -> PathBuf {
    let dir = derived::derived_dir(lib, EngineId::Strata, "gguf", inputs).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    match state {
        "missing" => {}
        "fresh" | "stale" => {
            for (rel, bytes) in OUT_FILES {
                let p = dir.join(rel);
                std::fs::create_dir_all(p.parent().unwrap()).unwrap();
                std::fs::write(&p, bytes).unwrap();
            }
            let arts: Vec<PathBuf> = OUT_FILES.iter().map(|(rel, _)| PathBuf::from(rel)).collect();
            fingerprint::write_stamp(&dir, inputs, &arts).unwrap();
            if state == "stale" {
                std::fs::remove_file(dir.join(stale_marker)).unwrap();
            }
        }
        other => panic!("unknown variant state {other}"),
    }
    dir
}

fn snapshot_dir(root: &Path) -> Vec<(String, Vec<u8>)> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for entry in rd {
            let entry = entry.unwrap();
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else if path.is_file() {
                let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                out.push((rel, std::fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

struct Fixture {
    _tmp: tempfile::TempDir,
    lib: Library,
    ctl: PathBuf,
    shard1: PathBuf,
    shard2: PathBuf,
    header1: Vec<u8>,
    header2: Vec<u8>,
    stat1: (u64, i64),
    stat2: (u64, i64),
    log: PathBuf,
    build: InstalledBuild,
    adapter: StrataAdapter,
}

impl Fixture {
    fn new(name: &str, logging_tools: bool) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join(name);
        std::fs::create_dir_all(&root).unwrap();
        let lib = Library::new(root.join("lib"));
        let python = python_exe();
        let ctl = root.join("controls").join("ctl");
        let log = root.join("tool-calls.log");
        write_tools(&ctl, logging_tools.then_some(log.as_path()));
        let build = install_build(&lib, "0.1.76", &ctl, &python);
        let pins = root.join("pinned");
        std::fs::create_dir_all(&pins).unwrap();
        let shard1 = pins.join("UD-Q4_K_XL-00001-of-00002.gguf");
        let shard2 = pins.join("UD-Q4_K_XL-00002-of-00002.gguf");
        let header1 = gguf_bytes(&[("blk.0.attn_q.weight", &[64, 1], 8, 0)], 32, 1);
        let header2 = gguf_bytes(&[("per_layer_token_embd.weight", &[128, 2], 8, 0)], 272, 2);
        sparse_with_header(&python, &shard1, GGUF_SHARDS[0].size, &header1);
        sparse_with_header(&python, &shard2, GGUF_SHARDS[1].size, &header2);
        inject_digest(&lib, &shard1, &qwen4::accepted_hashes(0)[1]);
        inject_digest(&lib, &shard2, GGUF_SHARDS[1].sha256);
        let stat1 = model_digest::stat(&shard1).unwrap();
        let stat2 = model_digest::stat(&shard2).unwrap();
        let adapter = StrataAdapter::new(lib.clone());
        Fixture { _tmp: tmp, lib, ctl, shard1, shard2, header1, header2, stat1, stat2, log, build, adapter }
    }

    fn assert_sources_untouched(&self) {
        for (path, header, stat, want_len) in [
            (&self.shard1, &self.header1, self.stat1, GGUF_SHARDS[0].size),
            (&self.shard2, &self.header2, self.stat2, GGUF_SHARDS[1].size),
        ] {
            let mut bytes = vec![0u8; header.len()];
            std::fs::File::open(path).unwrap().read_exact(&mut bytes).unwrap();
            assert_eq!(&bytes, &header[..], "source header bytes changed: {}", path.display());
            assert_eq!(model_digest::stat(path), Some(stat), "source size/mtime changed: {}", path.display());
            assert_eq!(std::fs::metadata(path).unwrap().len(), want_len, "source length changed: {}", path.display());
        }
    }

    fn tool_log(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log).unwrap_or_default().lines().map(str::to_string).collect()
    }
}

fn assert_status_and_plan(
    adapter: &StrataAdapter,
    build: &InstalledBuild,
    model: &ModelFiles,
    dir: &Path,
    kind: &str,
    stale_marker: &str,
    current_dir: &Path,
    label: &str,
) {
    let (got_dir, status) = adapter.gguf_status_for(build, model).unwrap_or_else(|e| panic!("{label}: status lookup failed: {e}"));
    assert_eq!(got_dir, dir, "{label}: wrong target folder for status {status:?}");
    match kind {
        "fresh" => assert!(matches!(status, Status::Fresh { .. }), "{label}: expected Fresh, got {status:?}"),
        "missing" => assert!(matches!(status, Status::Missing), "{label}: expected Missing, got {status:?}"),
        "stale" => match &status {
            Status::Stale { changes } => assert!(
                changes.iter().any(|c| matches!(c, Change::ArtifactMissing { path } if path == stale_marker)),
                "{label}: expected current revision's Stale ({stale_marker}), got {status:?}"
            ),
            other => panic!("{label}: expected Stale, got {other:?}"),
        },
        _ => unreachable!(),
    }
    let plan = adapter.plan(model, &LaunchOptions::default()).unwrap_or_else(|e| panic!("{label}: plan failed: {e}"));
    if kind == "fresh" {
        assert!(plan.derived.is_none() && plan.extra_disk_bytes == 0, "{label}: fresh conversion must be reused, plan.derived={:?}", plan.derived);
        let use_dir = format!("Use the converted trunk, pack and expert profile in {}", dir.display());
        assert!(plan.steps.iter().any(|s| s.contains(&use_dir)), "{label}: plan does not name the reused folder {use_dir}: {:?}", plan.steps);
    } else {
        let d = plan.derived.as_ref().unwrap_or_else(|| panic!("{label}: non-fresh conversion must be planned"));
        assert_eq!(d.dir, current_dir, "{label}: plan must target the model's current identity folder");
        assert_eq!(d.state, kind, "{label}: plan state must match status");
        if kind == "missing" {
            assert!(!current_dir.exists(), "{label}: planning converted or created the target folder");
            assert!(!d.conversion_steps.is_empty(), "{label}: a missing conversion needs conversion steps");
        } else {
            assert!(current_dir.join("build_stamp.json").is_file(), "{label}: stale folder must be kept");
            assert!(!current_dir.join(stale_marker).exists(), "{label}: planning repaired or recreated a missing artifact");
        }
    }
}

#[test]
fn both_shard_variants_fresh_missing_stale_matrix_and_restart() {
    let f = Fixture::new("matrix", false);
    let new_sha = qwen4::accepted_hashes(0)[0];
    let old_sha = qwen4::accepted_hashes(0)[1];
    let shas = [new_sha, old_sha];
    let markers = ["expert-profile.bin", "trunk40.gguf"];
    let labels = ["new", "old"];
    let statuses = ["fresh", "missing", "stale"];
    for cur in 0..2 {
        let oth = 1 - cur;
        for cur_state in statuses {
            for oth_state in statuses {
                let label = format!("current={} {cur_state}, other={} {oth_state}", labels[cur], labels[oth]);
                let inputs_cur = variant_inputs(&f.adapter, &f.build, shas[cur]);
                let inputs_oth = variant_inputs(&f.adapter, &f.build, shas[oth]);
                let dir_cur = derived::derived_dir(&f.lib, EngineId::Strata, "gguf", &inputs_cur).unwrap();
                let dir_oth = derived::derived_dir(&f.lib, EngineId::Strata, "gguf", &inputs_oth).unwrap();
                assert_ne!(dir_cur, dir_oth, "{label}: the two accepted revisions need distinct folders");
                let _ = std::fs::remove_dir_all(&dir_cur);
                let _ = std::fs::remove_dir_all(&dir_oth);
                set_variant(&f.lib, &inputs_cur, cur_state, markers[cur]);
                set_variant(&f.lib, &inputs_oth, oth_state, markers[oth]);
                inject_digest(&f.lib, &f.shard1, shas[cur]);
                inject_digest(&f.lib, &f.shard2, GGUF_SHARDS[1].sha256);
                let model = ModelFiles::from_gguf(&f.shard1).unwrap();
                assert_eq!(qwen4::set_state(&f.lib, &model), qwen4::SetState::Verified, "{label}: current model is verified");
                let (want_dir, want_kind) = if cur_state == "fresh" {
                    (dir_cur.clone(), "fresh")
                } else if oth_state == "fresh" {
                    (dir_oth.clone(), "fresh")
                } else if cur_state == "missing" {
                    (dir_cur.clone(), "missing")
                } else {
                    (dir_cur.clone(), "stale")
                };
                assert_status_and_plan(&f.adapter, &f.build, &model, &want_dir, want_kind, markers[cur], &dir_cur, &format!("{label} (live)"));
                let restarted = StrataAdapter::new(f.lib.clone());
                assert_status_and_plan(&restarted, &f.build, &model, &want_dir, want_kind, markers[cur], &dir_cur, &format!("{label} (restart)"));
                f.assert_sources_untouched();
            }
        }
    }
}

#[test]
fn missing_converter_tool_error_is_propagated() {
    let f = Fixture::new("tool-error", false);
    let new_sha = qwen4::accepted_hashes(0)[0];
    inject_digest(&f.lib, &f.shard1, new_sha);
    inject_digest(&f.lib, &f.shard2, GGUF_SHARDS[1].sha256);
    let model = ModelFiles::from_gguf(&f.shard1).unwrap();
    std::fs::remove_file(f.ctl.join("tools").join("iq_pack.py")).unwrap();
    let err = f.adapter.gguf_status_for(&f.build, &model).expect_err("a missing conversion tool must be an error, not a fallback").to_string();
    assert!(err.contains("iq_pack.py") || err.contains("tools"), "error names the missing tool: {err}");
    f.assert_sources_untouched();
}

#[test]
fn prepare_runs_once_on_current_target_and_keeps_stale_other_folder_and_sources() {
    let f = Fixture::new("prepare", true);
    let new_sha = qwen4::accepted_hashes(0)[0];
    let old_sha = qwen4::accepted_hashes(0)[1];
    let inputs_new = variant_inputs(&f.adapter, &f.build, new_sha);
    let inputs_old = variant_inputs(&f.adapter, &f.build, old_sha);
    let current_dir = derived::derived_dir(&f.lib, EngineId::Strata, "gguf", &inputs_new).unwrap();
    let other_dir = set_variant(&f.lib, &inputs_old, "stale", "trunk40.gguf");
    std::fs::write(other_dir.join("external-sentinel.txt"), b"existing folder must stay complete").unwrap();
    let other_before = snapshot_dir(&other_dir);
    inject_digest(&f.lib, &f.shard1, new_sha);
    inject_digest(&f.lib, &f.shard2, GGUF_SHARDS[1].sha256);
    let model = ModelFiles::from_gguf(&f.shard1).unwrap();
    assert_eq!(qwen4::set_state(&f.lib, &model), qwen4::SetState::Verified);
    let (dir, status) = f.adapter.gguf_status_for(&f.build, &model).unwrap();
    assert_eq!((dir.as_path(), &status), (current_dir.as_path(), &Status::Missing), "current Missing must not be masked by the stale other revision");

    // Approval/planning alone never runs a converter or creates the target.
    let plan = f.adapter.plan(&model, &LaunchOptions::default()).unwrap();
    let d = plan.derived.as_ref().expect("missing current conversion is planned");
    assert_eq!(d.dir, current_dir);
    assert_eq!(d.state, "missing");
    assert!(d.needs_bytes > 0);
    assert!(f.tool_log().is_empty(), "planning ran no converter: {:?}", f.tool_log());
    assert!(!current_dir.exists(), "planning created the target folder");
    assert_eq!(snapshot_dir(&other_dir), other_before, "planning changed the stale folder");
    f.assert_sources_untouched();

    // Explicit approval (resolve_inputs + prepare) converts once into the current target.
    let resolved = f.adapter.resolve_inputs(plan, &NoProgress).unwrap();
    assert!(f.tool_log().is_empty(), "resolve_inputs ran no converter: {:?}", f.tool_log());
    assert!(!current_dir.exists(), "resolving inputs created the target folder");
    let prepared = f.adapter.prepare(&resolved, &NoProgress).unwrap();
    let calls = f.tool_log();
    assert_eq!(calls, ["qwen4_split_gguf.py", "iq_pack.py", "make_profile.py"], "conversion ran exactly once in order");
    for (name, path) in &prepared.artifacts {
        if name == "ple" {
            assert_eq!(path, &f.shard2, "the PLE artifact is the model's own source shard, not a converted file");
        } else {
            assert!(path.starts_with(&current_dir), "{name} was written outside the current target: {}", path.display());
        }
        assert!(path.exists(), "{name} missing after prepare: {}", path.display());
    }
    assert!(matches!(f.adapter.gguf_status_for(&f.build, &model).unwrap().1, Status::Fresh { .. }), "prepared current target is fresh");
    assert_eq!(snapshot_dir(&other_dir), other_before, "prepare changed or cleaned the existing stale folder");
    assert!(!other_dir.join("trunk40.gguf").exists(), "prepare must not repair another revision's folder");
    f.assert_sources_untouched();

    // Reuse, restart and another prepare invoke no converter.
    let plan_ready = f.adapter.plan(&model, &LaunchOptions::default()).unwrap();
    assert!(plan_ready.derived.is_none() && plan_ready.extra_disk_bytes == 0);
    f.adapter.prepare(&plan_ready, &NoProgress).unwrap();
    let restarted = StrataAdapter::new(f.lib.clone());
    let plan_restart = restarted.plan(&model, &LaunchOptions::default()).unwrap();
    assert!(plan_restart.derived.is_none() && plan_restart.extra_disk_bytes == 0, "restart reuses the converted current folder");
    restarted.prepare(&plan_restart, &NoProgress).unwrap();
    assert_eq!(f.tool_log(), calls, "reuse or restart reconverted");
    let (dir_again, status_again) = restarted.gguf_status_for(&f.build, &model).unwrap();
    assert_eq!(dir_again, current_dir);
    assert!(matches!(status_again, Status::Fresh { .. }));
    assert_eq!(snapshot_dir(&other_dir), other_before, "reuse changed the stale folder");
    f.assert_sources_untouched();
}

#[test]
fn prepare_reuses_equivalent_other_fresh_folder_without_converting() {
    let f = Fixture::new("other-fresh", true);
    let new_sha = qwen4::accepted_hashes(0)[0];
    let old_sha = qwen4::accepted_hashes(0)[1];
    let inputs_new = variant_inputs(&f.adapter, &f.build, new_sha);
    let inputs_old = variant_inputs(&f.adapter, &f.build, old_sha);
    let current_dir = derived::derived_dir(&f.lib, EngineId::Strata, "gguf", &inputs_new).unwrap();
    let other_dir = set_variant(&f.lib, &inputs_old, "fresh", "trunk40.gguf");
    let other_before = snapshot_dir(&other_dir);
    inject_digest(&f.lib, &f.shard1, new_sha);
    inject_digest(&f.lib, &f.shard2, GGUF_SHARDS[1].sha256);
    let model = ModelFiles::from_gguf(&f.shard1).unwrap();
    let (dir, status) = f.adapter.gguf_status_for(&f.build, &model).unwrap();
    assert_eq!(dir, other_dir, "a fresh accepted alternate revision is reuseable");
    assert!(matches!(status, Status::Fresh { .. }));
    let plan = f.adapter.plan(&model, &LaunchOptions::default()).unwrap();
    assert!(plan.derived.is_none() && plan.extra_disk_bytes == 0, "other fresh folder needs no conversion");
    let resolved = f.adapter.resolve_inputs(plan, &NoProgress).unwrap();
    let prepared = f.adapter.prepare(&resolved, &NoProgress).unwrap();
    assert_eq!(prepared.artifacts["trunk"].parent().unwrap(), other_dir, "prepare reused the other fresh folder");
    assert!(f.tool_log().is_empty(), "reusing an equivalent fresh folder must not convert: {:?}", f.tool_log());
    assert!(!current_dir.exists(), "reuse must not create an empty current folder");
    assert_eq!(snapshot_dir(&other_dir), other_before, "reused folder changed");
    f.assert_sources_untouched();
}

#[test]
fn current_stale_is_not_missing_and_prepare_does_not_auto_reconvert() {
    let f = Fixture::new("current-stale", true);
    let new_sha = qwen4::accepted_hashes(0)[0];
    let old_sha = qwen4::accepted_hashes(0)[1];
    let inputs_new = variant_inputs(&f.adapter, &f.build, new_sha);
    let inputs_old = variant_inputs(&f.adapter, &f.build, old_sha);
    let current_dir = derived::derived_dir(&f.lib, EngineId::Strata, "gguf", &inputs_new).unwrap();
    let other_dir = derived::derived_dir(&f.lib, EngineId::Strata, "gguf", &inputs_old).unwrap();
    let _ = std::fs::remove_dir_all(&other_dir);
    set_variant(&f.lib, &inputs_new, "stale", "expert-profile.bin");
    let before = snapshot_dir(&current_dir);
    inject_digest(&f.lib, &f.shard1, new_sha);
    inject_digest(&f.lib, &f.shard2, GGUF_SHARDS[1].sha256);
    let model = ModelFiles::from_gguf(&f.shard1).unwrap();
    let (dir, status) = f.adapter.gguf_status_for(&f.build, &model).unwrap();
    assert_eq!(dir, current_dir);
    assert!(matches!(status, Status::Stale { .. }), "current Stale must stay Stale: {status:?}");
    let plan = f.adapter.plan(&model, &LaunchOptions::default()).unwrap();
    let d = plan.derived.as_ref().expect("stale conversion is shown as a plan");
    assert_eq!(d.dir, current_dir);
    assert_eq!(d.state, "stale");
    let resolved = f.adapter.resolve_inputs(plan, &NoProgress).unwrap();
    let err = f.adapter.prepare(&resolved, &NoProgress).expect_err("prepare must refuse a stale current folder, not auto-reconvert").to_string();
    assert!(err.contains("no longer match") || err.contains("not be used"), "stale refusal explains itself: {err}");
    assert!(f.tool_log().is_empty(), "no converter may run for a stale folder: {:?}", f.tool_log());
    assert_eq!(snapshot_dir(&current_dir), before, "stale current folder was changed");
    assert!(!other_dir.exists(), "unrelated missing folder was created");
    f.assert_sources_untouched();
}
