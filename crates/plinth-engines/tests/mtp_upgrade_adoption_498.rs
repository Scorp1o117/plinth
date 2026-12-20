//! Night-patrol regression for "False adoption success after MTP upgrade" (PR #394).
//! Synthetic, metadata-only: sparse pinned-size shards with a tiny valid GGUF header,
//! a future-dated ready.json naming the old accepted shard-1 digest, and the upgraded
//! file's accepted digest injected through the library's own model-digest cache.
//! No real weights are read, no conversion runs, nothing is downloaded.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use plinth_engines::adapter::{EngineAdapter, NoProgress};
use plinth_engines::engine_build;
use plinth_engines::model_digest;
use plinth_engines::qwen4::{self, GGUF_SHARDS};
use plinth_engines::strata::{StrataAdapter, GGUF_TOOLS};
use plinth_engines::*;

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
    panic!("python is available for sparse synthetic fixtures");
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
os.utime(p, (1577836800, 1577836800))
"#;
    let out = Command::new(python).args(["-c", script]).arg(path).arg(size.to_string()).output().unwrap();
    assert!(out.status.success(), "sparse helper failed: {}", String::from_utf8_lossy(&out.stderr));
    let mut f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.write_all(header).unwrap();
    f.flush().unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), size);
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

const OUT_FILES: [(&str, &[u8]); 4] = [
    ("trunk40.gguf", b"synthetic trunk from external conversion"),
    ("expert-profile.bin", b"synthetic profile from external conversion"),
    ("pack/dense.bin", b"synthetic dense from external conversion"),
    ("pack/tokenizer/tokenizer.json", b"{}"),
];

fn shas(p: &Path) -> String {
    plinth_core::hash::sha256_file(p).unwrap().0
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

struct MtpFixture {
    _tmp: tempfile::TempDir,
    lib: Library,
    shard1: PathBuf,
    shard2: PathBuf,
    ready_path: PathBuf,
    out_root: PathBuf,
    header1: Vec<u8>,
    header2: Vec<u8>,
    adapter: StrataAdapter,
    build: InstalledBuild,
    record_sha1: String,
}

fn mtp_fixture(name: &str, record_sha1: &str, cached_sha1: &str) -> MtpFixture {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let lib = Library::new(root.join("lib"));
    let python = python_exe();
    let ctl = root.join("controls").join("ctl");
    write_tool_scripts(&ctl);
    let build = install_build(&lib, "0.1.76", &ctl, &python);
    let pins = root.join(format!("pinned-{name}"));
    std::fs::create_dir_all(&pins).unwrap();
    let shard1 = pins.join("UD-Q4_K_XL-00001-of-00002.gguf");
    let shard2 = pins.join("UD-Q4_K_XL-00002-of-00002.gguf");
    let header1 = gguf_bytes(&[("blk.0.attn_q.weight", &[64, 1], 8, 0)], 32, 1);
    let header2 = gguf_bytes(&[("per_layer_token_embd.weight", &[128, 2], 8, 0)], 272, 2);
    sparse_with_header(&python, &shard1, GGUF_SHARDS[0].size, &header1);
    sparse_with_header(&python, &shard2, GGUF_SHARDS[1].size, &header2);
    // Equivalent metadata for the upgraded file: the library's digest cache names the
    // file version that is in place now, without hashing the sparse 24 GB body.
    inject_digest(&lib, &shard1, cached_sha1);
    inject_digest(&lib, &shard2, GGUF_SHARDS[1].sha256);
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
                { "path": shard1.to_string_lossy(), "size": GGUF_SHARDS[0].size, "sha256": record_sha1 },
                { "path": shard2.to_string_lossy(), "size": GGUF_SHARDS[1].size, "sha256": GGUF_SHARDS[1].sha256 }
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
    MtpFixture { _tmp: tmp, lib, shard1, shard2, ready_path, out_root, header1, header2, adapter, build, record_sha1: record_sha1.to_string() }
}

fn assert_sources_untouched(f: &MtpFixture) {
    use std::io::Read;
    for (path, header) in [(&f.shard1, &f.header1), (&f.shard2, &f.header2)] {
        let mut bytes = vec![0u8; header.len()];
        std::fs::File::open(path).unwrap().read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, &header[..], "source header bytes changed: {}", path.display());
        assert_eq!(std::fs::metadata(path).unwrap().len(), if path == &f.shard1 { GGUF_SHARDS[0].size } else { GGUF_SHARDS[1].size });
    }
    for (rel, bytes) in OUT_FILES {
        assert_eq!(std::fs::read(f.out_root.join(rel)).unwrap(), bytes, "external output {rel} changed");
    }
}

#[test]
fn mtp_upgraded_model_reuses_adopted_old_digest_conversion_and_restart() {
    let old_sha = qwen4::accepted_hashes(0)[1];
    let new_sha = qwen4::accepted_hashes(0)[0];
    let f = mtp_fixture("upgrade", old_sha, new_sha);
    let report = f.adapter.adopt_gguf(&f.ready_path, true, &NoProgress).expect("old record adoption must still be accepted");
    let stamp: serde_json::Value = serde_json::from_slice(&std::fs::read(report.dir.join("build_stamp.json")).unwrap()).unwrap();
    let shard1 = stamp["inputs"]["sources"].as_array().unwrap().iter().find(|s| s["role"] == "weights:shard-1").unwrap();

    let model = ModelFiles::from_gguf(&f.shard1).expect("valid synthetic GGUF header");
    assert_eq!(qwen4::set_state(&f.lib, &model), qwen4::SetState::Verified, "the upgraded file's cached digest is the verified published one");
    let (dir, status) = f.adapter.gguf_status_for(&f.build, &model).expect("status lookup");
    assert!(status.usable(), "adoption reported success but the upgraded model's status is {status:?} (stamp shard-1 {})", shard1["sha256"]);
    assert_eq!(dir, report.dir, "the adopted folder is the upgraded model's derived folder");
    let plan = f.adapter.plan(&model, &LaunchOptions::default()).expect("plan for upgraded model");
    assert!(plan.derived.is_none() && plan.extra_disk_bytes == 0, "adopted conversion must be reused, not planned for conversion: {:?}", plan.derived);
    assert!(plan.steps.iter().any(|s| s.contains("Use the converted trunk, pack and expert profile")), "{:?}", plan.steps);
    assert_eq!(f.record_sha1, old_sha);
    assert_eq!(shard1["sha256"], new_sha, "the stamp names the upgraded file's current published digest, not the stale record digest");
    assert_sources_untouched(&f);

    // Restart: a fresh adapter reads the stamp and cache back from disk.
    let restarted = StrataAdapter::new(f.lib.clone());
    let again = restarted.adopt_gguf(&f.ready_path, true, &NoProgress).expect("restart adoption");
    assert!(again.already_present, "second adoption is already present");
    let plan2 = restarted.plan(&model, &LaunchOptions::default()).expect("restart plan");
    assert!(plan2.derived.is_none() && plan2.extra_disk_bytes == 0, "restart reuses the adopted conversion: {:?}", plan2.derived);
    assert_sources_untouched(&f);
}

#[test]
fn mtp_upgrade_record_naming_unpublished_cached_digest_is_refused_without_residue() {
    let old_sha = qwen4::accepted_hashes(0)[1];
    let stranger = "c".repeat(64);
    let f = mtp_fixture("mismatch", old_sha, &stranger);
    let err = f.adapter.adopt_gguf(&f.ready_path, true, &NoProgress).expect_err("an unpublished current digest must not be stamped").to_string();
    assert!(err.contains("weights:shard-1") && err.contains("published file"), "{err}");
    assert!(!err.contains("content:shard-1"), "stays pinned: {err}");
    assert!(!f.lib.root().join("derived").join("strata").exists(), "no derived folder, link or stamp on refusal");
    assert_eq!(model_digest::known(&f.lib, &f.shard1).as_deref(), Some(stranger.as_str()), "the verified-once cache is not overwritten");
    assert_sources_untouched(&f);
}

#[test]
fn mtp_upgrade_new_digest_record_and_old_digest_record_compatibility() {
    let old_sha = qwen4::accepted_hashes(0)[1];
    let new_sha = qwen4::accepted_hashes(0)[0];
    // A record written after the upgrade names the new digest; it adopts under that digest and reuses.
    let fnew = mtp_fixture("new-record", new_sha, new_sha);
    let report = fnew.adapter.adopt_gguf(&fnew.ready_path, true, &NoProgress).expect("new-digest record adopts");
    let stamp: serde_json::Value = serde_json::from_slice(&std::fs::read(report.dir.join("build_stamp.json")).unwrap()).unwrap();
    let shard1 = stamp["inputs"]["sources"].as_array().unwrap().iter().find(|s| s["role"] == "weights:shard-1").unwrap();
    assert_eq!(shard1["sha256"], new_sha);
    let model = ModelFiles::from_gguf(&fnew.shard1).unwrap();
    assert!(fnew.adapter.plan(&model, &LaunchOptions::default()).unwrap().derived.is_none());
    assert!(fnew.adapter.adopt_gguf(&fnew.ready_path, true, &NoProgress).unwrap().already_present);
    assert_sources_untouched(&fnew);

    // Old accepted digest with the old file still on disk (cache says old): compatible and reused.
    let fold = mtp_fixture("old-record", old_sha, old_sha);
    let report = fold.adapter.adopt_gguf(&fold.ready_path, true, &NoProgress).expect("old-digest record with old file adopts");
    let stamp: serde_json::Value = serde_json::from_slice(&std::fs::read(report.dir.join("build_stamp.json")).unwrap()).unwrap();
    let shard1 = stamp["inputs"]["sources"].as_array().unwrap().iter().find(|s| s["role"] == "weights:shard-1").unwrap();
    assert_eq!(shard1["sha256"], old_sha);
    let model = ModelFiles::from_gguf(&fold.shard1).unwrap();
    assert!(fold.adapter.plan(&model, &LaunchOptions::default()).unwrap().derived.is_none());
    assert!(fold.adapter.adopt_gguf(&fold.ready_path, true, &NoProgress).unwrap().already_present);
    assert_sources_untouched(&fold);
}
