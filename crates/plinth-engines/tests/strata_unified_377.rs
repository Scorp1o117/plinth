//! Issue #377 regression: official unified-main Strata q4_lite packages (manifest `shape=q4_lite`,
//! `features=["strata_on_main"]`, a single `strata[.exe]` entrypoint) inside the existing Strata adapter.
//!
//! Everything here is synthetic: packages are built in memory, the "engine" is `examples/fake_engine.rs` (a real process that
//! records its own executable path and argv for the capture assertions), and the release feed is served from a local loopback
//! server. No real archive is unpacked or run, no real model or engine is downloaded, and nothing leaves the machine.
#![cfg(windows)]

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use plinth_engines::adapter::{EngineAdapter, NoProgress};
use plinth_engines::download::{DownloadRequest, Downloader};
use plinth_engines::engine_build::{self, BuildMeta};
use plinth_engines::library::Library;
use plinth_engines::strata::StrataAdapter;
use plinth_engines::update::github::GithubClient;
use plinth_engines::update::{ChecksumTrust, UpdateOptions, UpdateOutcome, Updater};
use plinth_engines::*;
use sha2::{Digest, Sha256};

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn write_file(path: &Path, bytes: &[u8]) {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).unwrap();
    }
    std::fs::write(path, bytes).unwrap();
}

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

fn fake_engine() -> Vec<u8> {
    std::fs::read(example("fake_engine.exe")).unwrap()
}

fn make_tar_gz(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    for (path, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_size(data.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        b.append_data(&mut h, path.as_str(), data.as_slice()).unwrap();
    }
    let gz = b.into_inner().unwrap();
    gz.finish().unwrap()
}

fn make_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for (name, data) in entries {
        w.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

type Folder = BTreeMap<String, Vec<u8>>;

/// A package folder in memory: every file except the manifest, plus the manifest listing every one of them.
fn package(mut manifest: serde_json::Value, files: &[(&str, Vec<u8>)]) -> (Vec<u8>, Folder) {
    let entries: Vec<(String, Vec<u8>)> = files.iter().map(|(path, bytes)| ((*path).to_string(), bytes.clone())).collect();
    let listed: Vec<serde_json::Value> = entries
        .iter()
        .map(|(p, b)| serde_json::json!({"path": p, "sha256": sha256(b), "bytes": b.len() as u64}))
        .collect();
    manifest["files"] = serde_json::Value::Array(listed);
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).unwrap();
    let mut tar_entries: Vec<(String, Vec<u8>)> = entries.clone();
    tar_entries.push(("engine-component.json".into(), manifest_bytes.clone()));
    let archive = make_tar_gz(&tar_entries);
    let mut folder: Folder = entries.into_iter().collect();
    folder.insert("engine-component.json".into(), manifest_bytes);
    (archive, folder)
}

fn host_platform() -> &'static str {
    "windows-x86_64"
}

fn kind_for(backend: Backend) -> (&'static str, &'static str, Vec<&'static str>) {
    match backend {
        Backend::HipRdna4 => ("hip", "rx9070", vec!["gfx1200", "gfx1201"]),
        Backend::HipRdna3 => ("hip", "rdna3", vec!["gfx1100", "gfx1101", "gfx1102", "gfx1151"]),
        Backend::HipRdna2 => ("hip", "rdna2", vec!["gfx1030", "gfx1031", "gfx1032"]),
        Backend::Cuda13 => ("cuda", "cuda13", vec!["sm_75", "sm_86", "sm_89", "sm_120", "compute_120"]),
        Backend::Cuda12 => ("cuda", "cuda12", vec!["sm_60", "sm_61", "sm_70", "sm_75", "sm_89"]),
        Backend::Sycl => ("sycl", "", vec!["bmg-g31"]),
        other => panic!("no synthetic Strata package kind for {other:?}"),
    }
}

fn backend_suffix(backend: Backend) -> &'static str {
    match backend {
        Backend::HipRdna4 => "hip-rx9070",
        Backend::HipRdna3 => "hip-rdna3",
        Backend::HipRdna2 => "hip-rdna2",
        Backend::Cuda13 => "cuda-cuda13",
        Backend::Cuda12 => "cuda-cuda12",
        Backend::Sycl => "sycl",
        other => panic!("no synthetic Strata package suffix for {other:?}"),
    }
}

fn engine_archive_name(version: &str, backend: Backend) -> String {
    format!("strata-q4-lite-{version}-{}-{}.tar.gz", host_platform(), backend_suffix(backend))
}

fn unified_q4_package(version: &str, backend: Backend, min_runtime: Option<&str>, capture: &Path, engine_bytes: Vec<u8>, feature: Option<&str>) -> (Vec<u8>, Folder) {
    let (arch_backend, variant, archs) = kind_for(backend);
    let build = format!(r#"{{"version":"{version}","commit":"synthetic-{version}","backend":"{arch_backend}","variant":"{variant}"}}"#);
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("strata.exe", engine_bytes),
        ("strata-vision.exe", fake_engine()),
        ("version.txt", format!("{version}\n").into_bytes()),
        ("fake_capture.txt", capture.to_string_lossy().as_bytes().to_vec()),
        ("BUILD.json", build.into_bytes()),
    ];
    let mut manifest = serde_json::json!({
        "schema_version": 2, "id": "strata-q4-lite", "name": "strata-q4-lite", "version": version,
        "platform": host_platform(), "backend": arch_backend, "variant": variant, "archs": archs,
        "min_driver": {}, "build_id": format!("synthetic-{version}"), "min_runtime": min_runtime,
        "entrypoint": "strata.exe", "shape": "q4_lite",
        "features": feature.map(|f| serde_json::json!([f])).unwrap_or_else(|| serde_json::json!([])),
        "signature": null
    });
    if min_runtime.is_none() {
        manifest.as_object_mut().unwrap().remove("min_runtime");
    }
    package(manifest, &files)
}

fn old_dual_package(version: &str, backend: Backend) -> (Vec<u8>, Folder) {
    let (arch_backend, variant, archs) = kind_for(backend);
    let build = format!(r#"{{"version":"{version}","commit":"synthetic-{version}","backend":"{arch_backend}","variant":"{variant}"}}"#);
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("strata-q4-lite.exe", fake_engine()),
        ("strata.exe", fake_engine()),
        ("version.txt", format!("{version}\n").into_bytes()),
        ("BUILD.json", build.into_bytes()),
    ];
    let manifest = serde_json::json!({
        "schema_version": 2, "id": "strata-q4-lite", "name": "strata-q4-lite", "version": version,
        "platform": host_platform(), "backend": arch_backend, "variant": variant, "archs": archs,
        "min_driver": {}, "build_id": format!("synthetic-{version}"), "entrypoint": "strata.exe",
        "shape": "q4_lite", "features": ["strata_on_main"], "signature": null
    });
    package(manifest, &files)
}

fn upstream_main_package(version: &str, backend: Backend) -> (Vec<u8>, Folder) {
    let (arch_backend, variant, archs) = kind_for(backend);
    let build = format!(r#"{{"version":"{version}","commit":"synthetic-main-{version}","backend":"{arch_backend}","variant":"{variant}"}}"#);
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("strata.exe", fake_engine()),
        ("strata-vision.exe", fake_engine()),
        ("version.txt", format!("{version}\n").into_bytes()),
        ("BUILD.json", build.into_bytes()),
    ];
    let manifest = serde_json::json!({
        "schema_version": 2, "id": "strata-engine", "name": "strata-engine", "version": version,
        "platform": host_platform(), "backend": arch_backend, "variant": variant, "archs": archs,
        "min_driver": {}, "build_id": format!("synthetic-main-{version}"), "min_runtime": null,
        "entrypoint": "strata.exe", "signature": null
    });
    package(manifest, &files)
}

fn control_zip(bundle_version: &str, label: &str) -> Vec<u8> {
    make_zip(&[
        ("python/python.exe", fake_engine()),
        ("serve/server.py", format!("# synthetic control {label}\n").into_bytes()),
        ("tools/qwen4_split_gguf.py", format!("# qwen4 split {label}\n").into_bytes()),
        ("tools/iq_pack.py", format!("# iq pack {label}\n").into_bytes()),
        ("tools/strata_tokenizer.py", format!("# tokenizer {label}\n").into_bytes()),
        ("tools/make_profile.py", format!("# profile {label}\n").into_bytes()),
        (
            "BUNDLE.json",
            serde_json::json!({"schema_version": 1, "component": "strata-control", "version": bundle_version}).to_string().into_bytes(),
        ),
    ])
}

fn control_folder(dir: &Path, bundle_version: &str, label: &str) {
    write_file(&dir.join("python/python.exe"), &fake_engine());
    write_file(&dir.join("serve/server.py"), format!("# synthetic control {label}\n").as_bytes());
    write_file(&dir.join("tools/qwen4_split_gguf.py"), format!("# qwen4 split {label}\n").as_bytes());
    write_file(&dir.join("tools/iq_pack.py"), format!("# iq pack {label}\n").as_bytes());
    write_file(&dir.join("tools/strata_tokenizer.py"), format!("# tokenizer {label}\n").as_bytes());
    write_file(&dir.join("tools/make_profile.py"), format!("# profile {label}\n").as_bytes());
    write_file(
        &dir.join("BUNDLE.json"),
        serde_json::json!({"schema_version": 1, "component": "strata-control", "version": bundle_version}).to_string().as_bytes(),
    );
}

fn terminal_bundle(scan: &Path) {
    control_folder(&scan.join("terminal"), "0.1.84", "scan");
}

/// A real installed old build (the 0.1.83 a reporter has): both programs, its own Control folder, `active.json`.
fn install_old_0183(lib: &Library, root: &Path, backend: Backend) -> (String, PathBuf) {
    let (_, folder) = old_dual_package("0.1.83", backend);
    let build_ref = BuildRef { engine: EngineId::Strata, version: "0.1.83".into(), backend };
    let dir_name = build_ref.dir_name();
    let dir = lib.build_dir(EngineId::Strata, &dir_name);
    for (rel, bytes) in &folder {
        write_file(&dir.join(rel), bytes);
    }
    let ctl_rel = PathBuf::from("components").join(format!("strata-control-0183-{}", backend.as_str()));
    let ctl = lib.root().join(&ctl_rel);
    control_folder(&ctl, "0.1.83", "0183");
    write_file(&root.join("models/user-secret.gguf"), b"user data must survive every update and rollback\n");
    let meta = BuildMeta {
        build: build_ref,
        commit: Some("synthetic-0.1.83".into()),
        server_exe_rel: PathBuf::from("strata-q4-lite.exe"),
        linked_components: vec![("gguf_exe".into(), PathBuf::from("strata.exe"))],
        external_components: vec![],
        library_components: vec![
            ("python".into(), ctl_rel.join("python/python.exe")),
            ("control_dir".into(), ctl_rel.clone()),
            ("release_json".into(), ctl_rel.join("BUNDLE.json")),
        ],
        imported_from: PathBuf::new(),
    };
    engine_build::write_engine_json(&dir, &meta, InstallMode::Downloaded, true).unwrap();
    plinth_engines::build_manifest::write(
        &dir,
        EngineId::Strata,
        "0.1.83",
        plinth_engines::build_manifest::Upstream::new("Niko1221/Strata", "v0.2.33", vec![], ChecksumTrust::Pinned),
    )
    .unwrap();
    active::write(lib, EngineId::Strata, &dir_name, None, "synthetic 0.1.83 install").unwrap();
    (dir_name, ctl)
}

struct FixtureDownloader {
    files: HashMap<String, Vec<u8>>,
    requested: Mutex<Vec<String>>,
}

impl Downloader for FixtureDownloader {
    fn download(&self, req: &DownloadRequest, _sink: &dyn plinth_engines::adapter::Progress) -> Result<()> {
        let name = req.dest.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
        self.requested.lock().unwrap().push(name.clone());
        let Some(bytes) = self.files.get(&name) else {
            return Err(Error::Unsupported(format!("fixture has no file named {name}")));
        };
        let actual = sha256(bytes);
        if bytes.len() as u64 != req.expected_size || actual != req.expected_sha256 {
            return Err(Error::HashMismatch { path: req.dest.clone(), expected: req.expected_sha256.clone(), actual });
        }
        write_file(&req.dest, bytes);
        Ok(())
    }
}

fn spawn_routes(listener: TcpListener, routes: HashMap<String, Vec<u8>>) {
    let routes = Arc::new(routes);
    thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(mut s) = s else { return };
            let routes = routes.clone();
            thread::spawn(move || {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                if r.read_line(&mut first).unwrap_or(0) == 0 {
                    return;
                }
                let mut line = String::new();
                loop {
                    line.clear();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                }
                let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                let head = first.starts_with("HEAD ");
                if let Some(body) = routes.get(&path) {
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                    if !head {
                        let _ = s.write_all(body);
                    }
                } else {
                    let _ = write!(s, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
            });
        }
    });
}

struct ReleaseFixture {
    base: String,
    engine_name: String,
    control_name: String,
}

/// Publish one synthetic Strata release with the unified q4_lite package selected from `shape_engines`, plus a main
/// `strata-engine` archive (which must never be selected) and the paired Control bundle. `feed_control_version` is the
/// version the feed declares for Control; the Control bundle itself can carry another one to exercise the actual check.
fn publish_release(
    listener: TcpListener,
    tag: &str,
    version: &str,
    backend: Backend,
    engine: &[u8],
    control: &[u8],
    feed_control_version: &str,
    min_runtime: Option<&str>,
    control_label: &str,
) -> (ReleaseFixture, HashMap<String, Vec<u8>>) {
    let base = format!("http://{}", listener.local_addr().unwrap());
    let url_of = |name: &str| format!("{base}/Niko1221/Strata/releases/download/{tag}/{name}");
    let engine_name = engine_archive_name(version, backend);
    let main_name = format!("strata-engine-{version}-{}-{}.tar.gz", host_platform(), backend_suffix(backend));
    let control_name = format!("strata-control-{version}-windows-x86_64.zip");
    let make_profile = format!("# synthetic make_profile {control_label}\n").into_bytes();
    let (main_archive, _) = upstream_main_package(version, backend);
    let engine_sha = sha256(engine);
    let main_sha = sha256(&main_archive);
    let control_sha = sha256(control);
    let mp_sha = sha256(&make_profile);
    let (arch_backend, variant, _) = kind_for(backend);
    let feed = serde_json::json!({
        "schema_version": 1,
        "sequence": 160,
        "control": { "version": feed_control_version, "packages": [
            { "platform": host_platform(), "url": control_name, "size": control.len(), "sha256": control_sha }
        ] },
        "engine": { "packages": [
            { "platform": host_platform(), "backend": arch_backend, "variant": variant, "version": version,
              "url": main_name, "size": main_archive.len(), "sha256": main_sha, "min_runtime": null }
        ] },
        "shape_engines": { "packages": [
            { "shape": "q4_lite", "platform": host_platform(), "backend": arch_backend, "variant": variant, "version": version,
              "url": engine_name, "size": engine.len(), "sha256": engine_sha, "min_runtime": min_runtime }
        ] }
    });
    let feed_bytes = serde_json::to_vec(&feed).unwrap();
    let feed_sha = sha256(&feed_bytes);
    let release = serde_json::json!({
        "tag_name": tag,
        "name": format!("Strata {tag}"),
        "html_url": format!("https://github.com/Niko1221/Strata/releases/tag/{tag}"),
        "published_at": "2026-12-18T07:00:04Z",
        "body": "Synthetic Strata release for issue #377 regression tests.",
        "prerelease": false,
        "assets": [
            { "name": "strata-feed.json", "size": feed_bytes.len(), "digest": format!("sha256:{feed_sha}"), "browser_download_url": url_of("strata-feed.json") },
            { "name": engine_name, "size": engine.len(), "digest": format!("sha256:{engine_sha}"), "browser_download_url": url_of(&engine_name) },
            { "name": main_name, "size": main_archive.len(), "digest": format!("sha256:{main_sha}"), "browser_download_url": url_of(&main_name) },
            { "name": control_name, "size": control.len(), "digest": format!("sha256:{control_sha}"), "browser_download_url": url_of(&control_name) },
            { "name": "make_profile.py", "size": make_profile.len(), "digest": format!("sha256:{mp_sha}"), "browser_download_url": url_of("make_profile.py") }
        ]
    });
    let mut routes = HashMap::new();
    routes.insert("/repos/Niko1221/Strata/releases/latest".to_string(), serde_json::to_vec(&release).unwrap());
    routes.insert(format!("/Niko1221/Strata/releases/download/{tag}/strata-feed.json"), feed_bytes);
    spawn_routes(listener, routes);
    let mut files = HashMap::new();
    files.insert(engine_name.clone(), engine.to_vec());
    files.insert(control_name.clone(), control.to_vec());
    files.insert("make_profile.py".to_string(), make_profile.clone());
    (ReleaseFixture { base, engine_name, control_name }, files)
}

fn updater_for(lib: &Library, base: &str, files: HashMap<String, Vec<u8>>) -> (Updater, Arc<FixtureDownloader>) {
    let dl = Arc::new(FixtureDownloader { files, requested: Mutex::new(Vec::new()) });
    let gh = GithubClient::new(lib, &[], None).unwrap().with_bases(base, base).with_token(None);
    let u = Updater::new(lib.clone(), &[], None).unwrap().with_github(gh).with_downloader(dl.clone());
    (u, dl)
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if let Ok(b) = std::fs::read(&p) {
                out.insert(p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/"), sha256(&b));
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn snapshot_excluding(root: &Path, skip_top: &[&str]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if skip_top.contains(&name.as_str()) {
            continue;
        }
        let p = e.path();
        if p.is_dir() {
            for (k, v) in snapshot_tree(&p) {
                out.insert(format!("{name}/{k}"), v);
            }
        } else if let Ok(b) = std::fs::read(&p) {
            out.insert(name, sha256(&b));
        }
    }
    out
}

fn captured_lines(path: &Path) -> Vec<(String, Vec<String>)> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let (exe, args) = l.split_once('\t')?;
            Some((exe.to_string(), if args.is_empty() { vec![] } else { args.split('\u{1f}').map(str::to_string).collect() }))
        })
        .collect()
}

fn config_of(spec: &LaunchSpec) -> serde_json::Value {
    let run = spec.files.iter().find(|f| f.name == "strata-run.json").expect("run config");
    serde_json::from_str(&run.contents).unwrap()
}

fn prepared_for(build: InstalledBuild, model_path: &Path, artifacts: BTreeMap<String, PathBuf>) -> Prepared {
    let model = ModelFiles {
        name: "m".into(),
        shards: vec![model_path.to_path_buf()],
        total_bytes: 1,
        facts: plinth_engines::gguf::GgufFacts::default(),
        companions: vec![],
    };
    Prepared { engine: EngineId::Strata, model, options: LaunchOptions::default(), build, port: 41234, fingerprint: "fixture".into(), artifacts }
}

#[test]
fn unified_q4_lite_update_installs_the_main_entrypoint_and_keeps_old_build_and_rollback() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let (old_dir_name, old_ctl) = install_old_0183(&lib, &root, Backend::HipRdna4);
    let old_dir = lib.build_dir(EngineId::Strata, &old_dir_name);
    let old_before = snapshot_tree(&old_dir);
    let old_ctl_before = snapshot_tree(&old_ctl);
    let old_active = std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap();
    let user_file = root.join("models/user-secret.gguf");
    let user_before = std::fs::read(&user_file).unwrap();

    let (engine, _) = unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main"));
    let control = control_zip("0.1.84", "0184");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.34", "0.1.84", Backend::HipRdna4, &engine, &control, "0.1.84", Some("0.1.84"), "0184");
    let (u, dl) = updater_for(&lib, &fx.base, files);

    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
    assert_eq!((r.from.as_deref(), r.to.as_deref(), r.active_version.as_deref()), (Some("0.1.83"), Some("0.1.84"), Some("0.1.84")));
    assert_eq!(r.backend, Some(Backend::HipRdna4));
    let requested = dl.requested.lock().unwrap().clone();
    assert!(requested.contains(&fx.engine_name), "the q4_lite shape package was selected: {requested:?}");
    assert!(requested.contains(&fx.control_name), "control was fetched: {requested:?}");
    assert!(requested.contains(&"make_profile.py".to_string()));
    assert!(!requested.iter().any(|n| n.starts_with("strata-engine-")), "the main strata-engine archive must not be selected: {requested:?}");

    let new_dir = lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna4");
    let new_build = engine_build::installed_from(&new_dir).expect("the updated build");
    let engine_json: serde_json::Value = serde_json::from_slice(&std::fs::read(new_dir.join("engine.json")).unwrap()).unwrap();
    assert_eq!(engine_json["server_exe"], "strata.exe", "{engine_json}");
    assert_eq!(engine_json["components"]["gguf_exe"], "root:strata.exe", "{engine_json}");
    assert_eq!(new_build.server_exe, new_dir.join("strata.exe"));
    assert_eq!(new_build.components["gguf_exe"], new_dir.join("strata.exe"));
    let new_ctl = new_build.components["control_dir"].clone();
    assert_eq!(new_ctl.parent(), Some(lib.root().join("components").as_path()));
    assert!(new_ctl.file_name().unwrap().to_string_lossy().starts_with("strata-control-"));
    let bundle: serde_json::Value = serde_json::from_slice(&std::fs::read(new_ctl.join("BUNDLE.json")).unwrap()).unwrap();
    assert_eq!(bundle["version"], "0.1.84");

    // old build, its Control references and its files are kept byte for byte; user data is untouched.
    assert_eq!(snapshot_tree(&old_dir), old_before, "the 0.1.83 engine folder is untouched");
    assert_eq!(snapshot_tree(&old_ctl), old_ctl_before, "the old Control folder is untouched");
    assert_eq!(std::fs::read(&user_file).unwrap(), user_before);
    assert_eq!(active::read(&lib, EngineId::Strata).unwrap().previous.as_deref(), Some(old_dir_name.as_str()));
    assert!(old_active != std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap());

    // A real process ran the installed manifest entrypoint (not a guessed q4-lite name) and recorded argv.
    let smoke = plinth_engines::update::other::start_up_test(&new_build, &t.path().join("smoke-final"));
    assert!(smoke.passed, "{:?}", smoke.failure);
    let calls = captured_lines(&capture);
    assert!(
        calls.iter().any(|(exe, args)| Path::new(exe) == new_build.server_exe && args == &["--version"]),
        "the installed strata.exe was the real process: {calls:?}"
    );
    assert!(!calls.iter().any(|(exe, _)| exe.ends_with("strata-q4-lite.exe")), "no guessed q4-lite executable: {calls:?}");

    // Preview and the effective launch config name the same actual entrypoint, with the existing native arguments.
    let adapter = StrataAdapter::new(lib.clone());
    let pack = t.path().join("model/Compact.strata");
    let ple = t.path().join("model/PLE.gguf");
    write_file(&pack, b"pack fixture");
    write_file(&ple, b"ple fixture");
    let mut native_artifacts = BTreeMap::new();
    native_artifacts.insert("ple".to_string(), ple.clone());
    native_artifacts.insert("tokenizer".to_string(), t.path().join("tokenizer"));
    let prepared = prepared_for(new_build.clone(), &pack, native_artifacts);
    let preview = adapter.launch_spec_preview(&prepared, &adapter.presets().remove(0), &HardwareFacts::default());
    let cfg = config_of(&preview.spec);
    assert_eq!(Path::new(cfg["exe"].as_str().unwrap()), new_build.server_exe, "{cfg}");
    let args: Vec<String> = cfg["args"].as_array().unwrap().iter().map(|v| v.as_str().unwrap().to_string()).collect();
    assert!(args.windows(2).any(|w| w[0] == "--model" && Path::new(&w[1]) == pack), "{args:?}");
    assert!(args.windows(2).any(|w| w[0] == "--ple-gguf" && Path::new(&w[1]) == ple), "{args:?}");
    assert!(args.iter().any(|a| a == "--max-ctx"), "existing native args preserved: {args:?}");
    // Run the final preview configuration as a real process and capture exactly its path and argv.
    let status = std::process::Command::new(cfg["exe"].as_str().unwrap()).args(&args).status().unwrap();
    assert!(status.success());
    let calls = captured_lines(&capture);
    assert!(
        calls.iter().any(|(exe, got)| Path::new(exe) == new_build.server_exe && got == &args),
        "the final launch path and arguments were captured from a real process: {calls:?}"
    );
    // GGUF preview also resolves to the same real entrypoint.
    let trunk = t.path().join("gguf/trunk40.gguf");
    let pack_dir = t.path().join("gguf/pack");
    let profile = t.path().join("gguf/expert-profile.bin");
    write_file(&trunk, b"fixture");
    std::fs::create_dir_all(&pack_dir).unwrap();
    write_file(&profile, b"fixture");
    let mut gguf_artifacts = BTreeMap::new();
    gguf_artifacts.insert("trunk".into(), trunk);
    gguf_artifacts.insert("pack".into(), pack_dir);
    gguf_artifacts.insert("tokenizer".into(), t.path().join("tokenizer"));
    gguf_artifacts.insert("profile".into(), profile);
    let gguf_prepared = prepared_for(new_build.clone(), &t.path().join("model/model.gguf"), gguf_artifacts);
    let gguf_preview = adapter.launch_spec_preview(&gguf_prepared, &adapter.presets().remove(0), &HardwareFacts::default());
    let gguf_cfg = config_of(&gguf_preview.spec);
    assert_eq!(Path::new(gguf_cfg["exe"].as_str().unwrap()), new_build.server_exe, "{gguf_cfg}");

    // Rollback returns to the untouched 0.1.83; going forward again reuses 0.1.84 without a new download.
    let back = u.rollback(EngineId::Strata, false).unwrap();
    assert_eq!((back.from.as_str(), back.to.as_str()), ("0.1.84", "0.1.83"));
    assert_eq!(engine_build::installed_builds(&lib, EngineId::Strata)[0].build.version, "0.1.83");
    let old_after_rollback: BTreeMap<String, String> = snapshot_tree(&old_dir).into_iter().filter(|(k, _)| k != "plinth-caps.json").collect();
    let old_without_caps: BTreeMap<String, String> = old_before.iter().filter(|(k, _)| k.as_str() != "plinth-caps.json").map(|(k, v)| (k.clone(), v.clone())).collect();
    assert_eq!(old_after_rollback, old_without_caps, "rollback only refreshes the capability record; every engine/control/reference file is unchanged");
    assert!(new_dir.join("strata.exe").is_file(), "0.1.84 stays in the library");
    let downloads_before = dl.requested.lock().unwrap().len();
    let fwd = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(fwd.outcome, UpdateOutcome::SwitchedToExisting, "{}", fwd.message);
    assert_eq!(fwd.active_version.as_deref(), Some("0.1.84"));
    assert_eq!(dl.requested.lock().unwrap().len(), downloads_before, "reused build downloads nothing");
    assert_eq!(std::fs::read(&user_file).unwrap(), user_before);
}

#[test]
fn insufficient_control_fails_cleanly_and_keeps_0183_active_in_both_cases() {
    // Case 1: the feed says Control 0.1.84, but the actual bundle is 0.1.83 -> the actual paired Control is checked.
    {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root.clone());
        let capture = t.path().join("capture.log");
        let (old_dir_name, old_ctl) = install_old_0183(&lib, &root, Backend::HipRdna4);
        let old_dir = lib.build_dir(EngineId::Strata, &old_dir_name);
        let before = snapshot_excluding(&root, &["downloads", "updates", "cache"]);
        let old_dir_before = snapshot_tree(&old_dir);
        let old_ctl_before = snapshot_tree(&old_ctl);
        let active_before = std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap();

        let (engine, _) = unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main"));
        let control = control_zip("0.1.83", "actual-0183");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.34", "0.1.84", Backend::HipRdna4, &engine, &control, "0.1.84", Some("0.1.84"), "actual-0183");
        let (u, _) = updater_for(&lib, &fx.base, files);
        let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(report.outcome, UpdateOutcome::Failed, "{}", report.message);
        assert_eq!(report.failed_step.as_deref(), Some("unpack"), "{}", report.message);
        assert!(report.message.contains("Control") && report.message.contains("0.1.84") && report.message.contains("0.1.83"), "{}", report.message);
        assert!(report.message.contains("Your current Strata 0.1.83 is still active and unchanged"), "{}", report.message);
        assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), active_before);
        let after = snapshot_excluding(&root, &["downloads", "updates", "cache"]);
        for (path, hash) in &before {
            assert_eq!(after.get(path), Some(hash), "installed state or reference changed on failure: {path}");
        }
        assert_eq!(snapshot_tree(&old_dir), old_dir_before);
        assert_eq!(snapshot_tree(&old_ctl), old_ctl_before);
        assert!(!lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna4").exists());
        let engine_entries: Vec<String> = std::fs::read_dir(lib.engines_dir(EngineId::Strata)).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert!(engine_entries.iter().all(|n| n == &old_dir_name || n == "active.json"), "{engine_entries:?}");
    }
    // Case 2: the feed itself pairs engine min_runtime 0.1.84 with Control 0.1.83 -> refused at lookup before any download.
    {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root.clone());
        let capture = t.path().join("capture.log");
        let (_, old_ctl) = install_old_0183(&lib, &root, Backend::HipRdna4);
        let before = snapshot_excluding(&root, &["downloads", "updates", "cache"]);
        let old_ctl_before = snapshot_tree(&old_ctl);
        let (engine, _) = unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main"));
        let control = control_zip("0.1.83", "feed-0183");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.34", "0.1.84", Backend::HipRdna4, &engine, &control, "0.1.83", Some("0.1.84"), "feed-0183");
        let (u, dl) = updater_for(&lib, &fx.base, files);
        let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(report.outcome, UpdateOutcome::Failed, "{}", report.message);
        assert_eq!(report.failed_step.as_deref(), Some("lookup"), "{}", report.message);
        assert!(report.message.contains("Control") && report.message.contains("0.1.84") && report.message.contains("0.1.83"), "{}", report.message);
        assert_eq!(report.active_version.as_deref(), Some("0.1.83"));
        assert!(dl.requested.lock().unwrap().is_empty(), "nothing was downloaded: {:?}", dl.requested.lock().unwrap());
        assert_eq!(snapshot_excluding(&root, &["downloads", "updates", "cache"]), before);
        assert_eq!(snapshot_tree(&old_ctl), old_ctl_before);
    }
}

#[test]
fn unified_detection_accepts_the_official_layout_and_rejects_bad_files_paths_entrypoints_and_platform() {
    let t = tempfile::tempdir().unwrap();
    let capture = t.path().join("capture.log");
    let scan = t.path().join("scan-ok");
    std::fs::create_dir_all(&scan).unwrap();
    terminal_bundle(&scan);
    let (_, folder) = unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main"));
    let ok_dir = scan.join("0.1.84-windows-x86_64-hip-rx9070");
    for (rel, bytes) in &folder {
        write_file(&ok_dir.join(rel), bytes);
    }
    // An unlisted leftover is never taken as the layout or the entrypoint.
    write_file(&ok_dir.join("strata-q4-lite.exe"), b"leftover not in the manifest");
    let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&scan, "test folder");
    let (found, rejected) = a.discover_with_rejected();
    assert!(rejected.is_empty(), "{rejected:?}");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].server_exe, ok_dir.join("strata.exe"));
    assert_eq!(found[0].components["gguf_exe"], ok_dir.join("strata.exe"));
    assert!(found[0].recognition.as_deref().is_some_and(|r| r.contains("strata-q4-lite")), "{:?}", found[0].recognition);
    let imported = a.import(&found[0], &NoProgress).unwrap();
    assert_eq!(imported.server_exe.file_name().unwrap(), "strata.exe");
    assert_eq!(imported.components["gguf_exe"].file_name().unwrap(), "strata.exe");
    let recorded: serde_json::Value = serde_json::from_slice(&std::fs::read(imported.root.join("engine.json")).unwrap()).unwrap();
    assert_eq!(recorded["server_exe"], "strata.exe", "{recorded}");
    assert_eq!(recorded["components"]["gguf_exe"], "root:strata.exe", "{recorded}");

    // Each broken variant is rejected with a distinguished layout vs validation explanation.
    let cases: Vec<(&str, Box<dyn Fn(&Path)>, &str)> = vec![
        (
            "tampered file",
            Box::new(|dir| {
                // Same size, different bytes -> size passes, SHA-256 fails.
                let mut b = fake_engine();
                if let Some(last) = b.last_mut() {
                    *last ^= 0xff;
                }
                std::fs::write(dir.join("strata.exe"), b).unwrap();
            }),
            "SHA-256",
        ),
        (
            "missing listed file",
            Box::new(|dir| {
                std::fs::remove_file(dir.join("strata-vision.exe")).unwrap();
            }),
            "strata-vision.exe",
        ),
        (
            "unsafe manifest path",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["files"][0]["path"] = serde_json::json!("../strata.exe");
                std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            }),
            "unsafe path",
        ),
        (
            "entrypoint not listed",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["entrypoint"] = serde_json::json!("missing-entry.exe");
                std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            }),
            "entrypoint",
        ),
        (
            "entrypoint is not the main strata program",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["entrypoint"] = serde_json::json!("strata-vision.exe");
                std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            }),
            "entrypoint",
        ),
        (
            "platform mismatch",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["platform"] = serde_json::json!("linux-x86_64");
                std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            }),
            "platform",
        ),
        (
            "single program without strata_on_main",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["features"] = serde_json::json!([]);
                std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            }),
            "strata_on_main",
        ),
    ];
    for (name, corrupt, needle) in cases {
        let slug: String = name.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
        let scan = t.path().join(format!("scan-bad-{slug}"));
        std::fs::create_dir_all(&scan).unwrap();
        terminal_bundle(&scan);
        let dir = scan.join("pkg");
        for (rel, bytes) in &folder {
            write_file(&dir.join(rel), bytes);
        }
        corrupt(&dir);
        let a = StrataAdapter::new(Library::new(t.path().join(format!("lib-bad-{slug}")))).with_scan_dir(&scan, "test folder");
        let (found, rejected) = a.discover_with_rejected();
        assert!(found.is_empty(), "{name}: accepted unexpectedly: {found:?}");
        assert_eq!(rejected.len(), 1, "{name}: {rejected:?}");
        let reason = &rejected[0].reason;
        let layout_or_validation = reason.contains("layout") || reason.contains("validation");
        assert!(layout_or_validation, "{name}: reason does not distinguish layout vs validation: {reason}");
        assert!(reason.contains(needle), "{name}: expected {needle:?} in {reason}");
        if name == "single program without strata_on_main" {
            assert!(reason.contains("layout"), "{name}: {reason}");
            assert!(reason.contains("strata-q4-lite.exe"), "{name}: legacy name still named: {reason}");
        } else {
            assert!(reason.contains("validation"), "{name}: expected validation reason: {reason}");
        }
    }
}

#[test]
fn same_engine_version_with_a_missing_control_is_repaired_once_and_then_idempotent() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let (engine, folder) = unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main"));
    let control = control_zip("0.1.84", "0184");
    let make_profile = b"# synthetic make_profile repaired-0184\n".to_vec();
    let version = "0.1.84";
    let engine_name = engine_archive_name(version, Backend::HipRdna4);
    let control_name = "strata-control-0.1.84-windows-x86_64.zip".to_string();
    let engine_sha = sha256(&engine);
    let control_sha = sha256(&control);
    let mp_sha = sha256(&make_profile);

    // Plinth's own 0.1.84 install already in the library, but carrying an older Control 0.1.83 and old helper.
    let dir_name = "0.1.84-hip_rdna4";
    let dir = lib.build_dir(EngineId::Strata, dir_name);
    for (rel, bytes) in &folder {
        write_file(&dir.join(rel), bytes);
    }
    let old_ctl_rel = PathBuf::from("components").join("strata-control-0183-old");
    let old_ctl = lib.root().join(&old_ctl_rel);
    control_folder(&old_ctl, "0.1.83", "0183-old");
    let meta = BuildMeta {
        build: BuildRef { engine: EngineId::Strata, version: version.into(), backend: Backend::HipRdna4 },
        commit: Some("synthetic-0.1.84".into()),
        server_exe_rel: PathBuf::from("strata.exe"),
        linked_components: vec![("gguf_exe".into(), PathBuf::from("strata.exe"))],
        external_components: vec![],
        library_components: vec![
            ("python".into(), old_ctl_rel.join("python/python.exe")),
            ("control_dir".into(), old_ctl_rel.clone()),
            ("release_json".into(), old_ctl_rel.join("BUNDLE.json")),
        ],
        imported_from: PathBuf::new(),
    };
    engine_build::write_engine_json(&dir, &meta, InstallMode::Downloaded, true).unwrap();
    let assets = vec![
        plinth_engines::build_manifest::UpstreamAsset { name: engine_name.clone(), size: engine.len() as u64, sha256: engine_sha.clone() },
        plinth_engines::build_manifest::UpstreamAsset { name: control_name.clone(), size: control.len() as u64, sha256: control_sha.clone() },
        plinth_engines::build_manifest::UpstreamAsset { name: "make_profile.py".into(), size: make_profile.len() as u64, sha256: mp_sha.clone() },
    ];
    plinth_engines::build_manifest::write(
        &dir,
        EngineId::Strata,
        version,
        plinth_engines::build_manifest::Upstream::new("Niko1221/Strata", "v0.2.34", assets, ChecksumTrust::GithubOfficial),
    )
    .unwrap();
    active::write(&lib, EngineId::Strata, dir_name, None, "synthetic 0.1.84 with old control").unwrap();
    let old_ctl_before = snapshot_tree(&old_ctl);
    let engine_files_before: BTreeMap<String, String> = snapshot_tree(&dir)
        .into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json"))
        .collect();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let url_of = |name: &str| format!("{base}/Niko1221/Strata/releases/download/v0.2.34/{name}");
    let feed = serde_json::json!({
        "schema_version": 1, "sequence": 160,
        "control": { "version": "0.1.84", "packages": [
            { "platform": host_platform(), "url": control_name, "size": control.len(), "sha256": control_sha }
        ] },
        "shape_engines": { "packages": [
            { "shape": "q4_lite", "platform": host_platform(), "backend": "hip", "variant": "rx9070", "version": version,
              "url": engine_name, "size": engine.len(), "sha256": engine_sha, "min_runtime": "0.1.84" }
        ] }
    });
    let feed_bytes = serde_json::to_vec(&feed).unwrap();
    let feed_sha = sha256(&feed_bytes);
    let release = serde_json::json!({
        "tag_name": "v0.2.34", "name": "Strata 0.2.34",
        "html_url": "https://github.com/Niko1221/Strata/releases/tag/v0.2.34",
        "published_at": "2026-12-18T07:00:04Z", "body": "synthetic", "prerelease": false,
        "assets": [
            { "name": "strata-feed.json", "size": feed_bytes.len(), "digest": format!("sha256:{feed_sha}"), "browser_download_url": url_of("strata-feed.json") },
            { "name": engine_name, "size": engine.len(), "digest": format!("sha256:{engine_sha}"), "browser_download_url": url_of(&engine_name) },
            { "name": control_name, "size": control.len(), "digest": format!("sha256:{control_sha}"), "browser_download_url": url_of(&control_name) },
            { "name": "make_profile.py", "size": make_profile.len(), "digest": format!("sha256:{mp_sha}"), "browser_download_url": url_of("make_profile.py") },
        ]
    });
    let mut routes = HashMap::new();
    routes.insert("/repos/Niko1221/Strata/releases/latest".to_string(), serde_json::to_vec(&release).unwrap());
    routes.insert("/Niko1221/Strata/releases/download/v0.2.34/strata-feed.json".to_string(), feed_bytes);
    spawn_routes(listener, routes);
    let mut files = HashMap::new();
    files.insert(engine_name, engine);
    files.insert(control_name, control);
    files.insert("make_profile.py".to_string(), make_profile.clone());
    let (u, dl) = updater_for(&lib, &base, files);

    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
    assert_eq!((r.from.as_deref(), r.to.as_deref(), r.active_version.as_deref()), (Some("0.1.84"), Some("0.1.84"), Some("0.1.84")));
    assert!(r.message.contains("Control") || r.message.contains("control"), "{}", r.message);
    let repaired = engine_build::installed_from(&dir).unwrap();
    let new_ctl = repaired.components["control_dir"].clone();
    assert_ne!(new_ctl, old_ctl, "the repaired build points at the new Control");
    assert_eq!(new_ctl.parent(), Some(lib.root().join("components").as_path()));
    assert!(new_ctl.file_name().unwrap().to_string_lossy().starts_with("strata-control-"));
    let bundle: serde_json::Value = serde_json::from_slice(&std::fs::read(new_ctl.join("BUNDLE.json")).unwrap()).unwrap();
    assert_eq!(bundle["version"], "0.1.84");
    assert_eq!(std::fs::read(new_ctl.join("tools/make_profile.py")).unwrap(), make_profile);
    let engine_files_after: BTreeMap<String, String> = snapshot_tree(&dir)
        .into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json"))
        .collect();
    assert_eq!(engine_files_after, engine_files_before, "the engine package files are untouched by the companion repair");
    assert_eq!(snapshot_tree(&old_ctl), old_ctl_before, "the old Control folder is kept");
    plinth_engines::build_manifest::verify(&dir).expect("the repaired build still verifies against its install manifest");

    let snapshot_before_second = snapshot_excluding(&root, &["updates", "cache"]);
    let requests_before = dl.requested.lock().unwrap().len();
    let again = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{}", again.message);
    assert_eq!(dl.requested.lock().unwrap().len(), requests_before, "a repaired build is idempotent: no second download");
    assert_eq!(snapshot_excluding(&root, &["updates", "cache"]), snapshot_before_second, "second update changes nothing");
}

#[test]
fn other_declared_backends_use_their_own_min_runtime_and_upgrade() {
    // CUDA 13 and SYCL packages declare min_runtime 0.1.81; the release is paired with Control 0.1.81 (< 0.1.84).
    // This must succeed for them as long as the declaration is satisfied, proving no hard-coded 0.1.84 threshold.
    for backend in [Backend::Cuda13, Backend::Sycl] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root.clone());
        let capture = t.path().join("capture.log");
        let (engine, _) = unified_q4_package("0.1.84", backend, Some("0.1.81"), &capture, fake_engine(), Some("strata_on_main"));
        let control = control_zip("0.1.81", "0181");
        let (_, old_folder) = old_dual_package("0.1.83", backend);
        let old_ref = BuildRef { engine: EngineId::Strata, version: "0.1.83".into(), backend };
        let old_dir = lib.build_dir(EngineId::Strata, &old_ref.dir_name());
        for (rel, bytes) in &old_folder {
            write_file(&old_dir.join(rel), bytes);
        }
        let old_ctl_rel = PathBuf::from(format!("components/strata-control-0183-{}", backend.as_str()));
        let old_ctl = lib.root().join(&old_ctl_rel);
        control_folder(&old_ctl, "0.1.83", "0183");
        let meta = BuildMeta {
            build: old_ref.clone(),
            commit: None,
            server_exe_rel: PathBuf::from("strata-q4-lite.exe"),
            linked_components: vec![("gguf_exe".into(), PathBuf::from("strata.exe"))],
            external_components: vec![],
            library_components: vec![
                ("python".into(), old_ctl_rel.join("python/python.exe")),
                ("control_dir".into(), old_ctl_rel.clone()),
                ("release_json".into(), old_ctl_rel.join("BUNDLE.json")),
            ],
            imported_from: PathBuf::new(),
        };
        engine_build::write_engine_json(&old_dir, &meta, InstallMode::Downloaded, false).unwrap();
        active::write(&lib, EngineId::Strata, &old_ref.dir_name(), None, "old").unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.34", "0.1.84", backend, &engine, &control, "0.1.81", Some("0.1.81"), "0181");
        let (u, _) = updater_for(&lib, &fx.base, files);
        let report = match u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress) {
            Ok(r) => r,
            Err(e) => panic!("{backend:?}: update failed to run: {e}"),
        };
        assert_eq!(report.outcome, UpdateOutcome::Updated, "{backend:?}: {}", report.message);
        assert_eq!(report.active_version.as_deref(), Some("0.1.84"));
        let build = engine_build::installed_builds(&lib, EngineId::Strata).remove(0);
        assert_eq!(build.build.backend, backend);
        assert_eq!(build.server_exe.file_name().unwrap(), "strata.exe");
        let bundle: serde_json::Value = serde_json::from_slice(&std::fs::read(build.components["control_dir"].join("BUNDLE.json")).unwrap()).unwrap();
        assert_eq!(bundle["version"], "0.1.81");
    }
}

#[test]
fn unified_q4_lite_shape_still_conflicts_with_the_main_strata_engine_shape_in_both_directions() {
    for q4_first in [false, true] {
        let t = tempfile::tempdir().unwrap();
        let scan = t.path().join("scan");
        std::fs::create_dir_all(&scan).unwrap();
        terminal_bundle(&scan);
        let main_dir = scan.join("main");
        let (_, main_folder) = upstream_main_package("0.1.81", Backend::Cuda12);
        for (rel, bytes) in &main_folder {
            write_file(&main_dir.join(rel), bytes);
        }
        let q4_dir = scan.join("q4");
        let capture = t.path().join("capture.log");
        let (_, q4_folder) = unified_q4_package("0.1.81", Backend::Cuda12, Some("0.1.81"), &capture, fake_engine(), Some("strata_on_main"));
        for (rel, bytes) in &q4_folder {
            write_file(&q4_dir.join(rel), bytes);
        }
        let lib = Library::new(t.path().join("lib"));
        let a = StrataAdapter::new(lib.clone()).with_scan_dir(&scan, "test folder");
        let found = a.discover_existing();
        assert_eq!(found.len(), 2, "both package shapes are discoverable: {found:?}");
        let main = found.iter().find(|f| f.root == main_dir).unwrap();
        let q4 = found.iter().find(|f| f.root == q4_dir).unwrap();
        let (first, second) = if q4_first { (q4, main) } else { (main, q4) };
        let kept = a.import(first, &NoProgress).unwrap();
        let first_dir = if first.root == q4_dir { &q4_dir } else { &main_dir };
        let source_before = snapshot_tree(first_dir);
        let err = a.import(second, &NoProgress).unwrap_err();
        let text = err.to_string();
        assert!(matches!(err, Error::ImportConflict(_)), "{err:?}");
        assert!(text.contains("q4-lite") && text.contains("strata-engine") && text.contains("0.1.81"), "{text}");
        assert_eq!(engine_build::installed_builds(&lib, EngineId::Strata).len(), 1);
        assert!(kept.root.exists());
        assert_eq!(snapshot_tree(first_dir), source_before);
        let installed = &engine_build::installed_builds(&lib, EngineId::Strata)[0];
        assert_eq!(installed.server_exe, kept.server_exe);
    }
}

#[test]
fn a_corrupt_unified_archive_is_a_validation_failure_and_leaves_0183_active() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let (old_dir_name, old_ctl) = install_old_0183(&lib, &root, Backend::HipRdna4);
    let old_dir = lib.build_dir(EngineId::Strata, &old_dir_name);
    let old_dir_before = snapshot_tree(&old_dir);
    let old_ctl_before = snapshot_tree(&old_ctl);
    let before = snapshot_excluding(&root, &["downloads", "updates", "cache"]);

    let (_, folder) = unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main"));
    let mut entries: Vec<(String, Vec<u8>)> = folder.into_iter().collect();
    let exe = entries.iter_mut().find(|(k, _)| k == "strata.exe").unwrap();
    *exe.1.last_mut().unwrap() ^= 0xff; // same size, wrong bytes: the embedded manifest still lists the original SHA-256
    let corrupt_archive = make_tar_gz(&entries);
    let control = control_zip("0.1.84", "0184");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.34", "0.1.84", Backend::HipRdna4, &corrupt_archive, &control, "0.1.84", Some("0.1.84"), "0184");
    let (u, _) = updater_for(&lib, &fx.base, files);
    let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(report.outcome, UpdateOutcome::Failed, "{}", report.message);
    assert_eq!(report.failed_step.as_deref(), Some("unpack"), "{}", report.message);
    assert!(report.message.contains("validation") && report.message.contains("strata.exe") && report.message.contains("SHA-256"), "{}", report.message);
    assert!(report.message.contains("Your current Strata 0.1.83 is still active and unchanged"), "{}", report.message);
    assert_eq!(snapshot_tree(&old_dir), old_dir_before);
    assert_eq!(snapshot_tree(&old_ctl), old_ctl_before);
    assert!(!lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna4").exists());
    let after = snapshot_excluding(&root, &["downloads", "updates", "cache"]);
    for (path, hash) in &before {
        assert_eq!(after.get(path), Some(hash), "installed state or reference changed on failure: {path}");
    }
}
