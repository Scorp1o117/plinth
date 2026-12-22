//! Issue #377 regression: official unified-main Strata q4_lite packages (manifest `shape=q4_lite`,
//! `features=["strata_on_main"]`, a single `strata[.exe]` entrypoint) inside the existing Strata adapter.
//!
//! Everything here is synthetic: packages are built in memory, the "engine" is `examples/fake_engine.rs` (a real process that
//! records its own executable path and argv for the capture assertions), and the release feed is served from a local loopback
//! server. No real archive is unpacked or run, no real model or engine is downloaded, and nothing leaves the machine.
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

mod common;

use plinth_engines::adapter::{EngineAdapter, NoProgress};
use plinth_engines::gateway::{Gateway, GatewayConfig};
use plinth_engines::host::{EngineHost, IfRunning};
use plinth_engines::supervisor::StartOptions;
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
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755));
    }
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
    std::fs::read(example(&exe_name("fake_engine"))).unwrap()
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
    if cfg!(windows) { "windows-x86_64" } else { "linux-x86_64" }
}

fn exe_name(stem: &str) -> String {
    if cfg!(windows) { format!("{stem}.exe") } else { stem.to_string() }
}

fn control_python_rel() -> String {
    if cfg!(windows) { "python/python.exe".into() } else { "python/bin/python".into() }
}

fn control_archive_name(version: &str) -> String {
    if cfg!(windows) {
        format!("strata-control-{version}-windows-x86_64.zip")
    } else {
        format!("strata-control-{version}-linux-x86_64.tar.gz")
    }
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
    unified_q4_package_parts(version, arch_backend, variant, &archs, min_runtime, capture, engine_bytes, feature)
}

fn unified_q4_package_parts(version: &str, arch_backend: &str, variant: &str, archs: &[&str], min_runtime: Option<&str>, capture: &Path, engine_bytes: Vec<u8>, feature: Option<&str>) -> (Vec<u8>, Folder) {
    let build = format!(r#"{{"version":"{version}","commit":"synthetic-{version}","backend":"{arch_backend}","variant":"{variant}"}}"#);
    let strata = exe_name("strata");
    let vision = exe_name("strata-vision");
    let files: Vec<(&str, Vec<u8>)> = vec![
        (strata.as_str(), engine_bytes),
        (vision.as_str(), fake_engine()),
        ("version.txt", format!("{version}\n").into_bytes()),
        ("fake_capture.txt", capture.to_string_lossy().as_bytes().to_vec()),
        ("BUILD.json", build.into_bytes()),
    ];
    let mut manifest = serde_json::json!({
        "schema_version": 2, "id": "strata-q4-lite", "name": "strata-q4-lite", "version": version,
        "platform": host_platform(), "backend": arch_backend, "variant": variant, "archs": archs,
        "min_driver": {}, "build_id": format!("synthetic-{version}"), "min_runtime": min_runtime,
        "entrypoint": strata, "shape": "q4_lite",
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
    let q4 = exe_name("strata-q4-lite");
    let strata = exe_name("strata");
    let files: Vec<(&str, Vec<u8>)> = vec![
        (q4.as_str(), fake_engine()),
        (strata.as_str(), fake_engine()),
        ("version.txt", format!("{version}\n").into_bytes()),
        ("BUILD.json", build.into_bytes()),
    ];
    let manifest = serde_json::json!({
        "schema_version": 2, "id": "strata-q4-lite", "name": "strata-q4-lite", "version": version,
        "platform": host_platform(), "backend": arch_backend, "variant": variant, "archs": archs,
        "min_driver": {}, "build_id": format!("synthetic-{version}"), "entrypoint": strata,
        "shape": "q4_lite", "features": ["strata_on_main"], "signature": null
    });
    package(manifest, &files)
}

fn upstream_main_package(version: &str, backend: Backend) -> (Vec<u8>, Folder) {
    let (arch_backend, variant, archs) = kind_for(backend);
    let build = format!(r#"{{"version":"{version}","commit":"synthetic-main-{version}","backend":"{arch_backend}","variant":"{variant}"}}"#);
    let strata = exe_name("strata");
    let vision = exe_name("strata-vision");
    let files: Vec<(&str, Vec<u8>)> = vec![
        (strata.as_str(), fake_engine()),
        (vision.as_str(), fake_engine()),
        ("version.txt", format!("{version}\n").into_bytes()),
        ("BUILD.json", build.into_bytes()),
    ];
    let manifest = serde_json::json!({
        "schema_version": 2, "id": "strata-engine", "name": "strata-engine", "version": version,
        "platform": host_platform(), "backend": arch_backend, "variant": variant, "archs": archs,
        "min_driver": {}, "build_id": format!("synthetic-main-{version}"), "min_runtime": null,
        "entrypoint": strata, "signature": null
    });
    package(manifest, &files)
}

fn control_archive(bundle_version: &str, label: &str) -> Vec<u8> {
    let py = control_python_rel();
    let bundle = serde_json::json!({"schema_version": 1, "component": "strata-control", "version": bundle_version}).to_string().into_bytes();
    if cfg!(windows) {
        make_zip(&[
            (&py, fake_engine()),
            ("serve/server.py", format!("# synthetic control {label}\n").into_bytes()),
            ("tools/qwen4_split_gguf.py", format!("# qwen4 split {label}\n").into_bytes()),
            ("tools/iq_pack.py", format!("# iq pack {label}\n").into_bytes()),
            ("tools/strata_tokenizer.py", format!("# tokenizer {label}\n").into_bytes()),
            ("tools/make_profile.py", format!("# profile {label}\n").into_bytes()),
            ("BUNDLE.json", bundle),
        ])
    } else {
        make_tar_gz(&[
            (py, fake_engine()),
            ("serve/server.py".into(), format!("# synthetic control {label}\n").into_bytes()),
            ("tools/qwen4_split_gguf.py".into(), format!("# qwen4 split {label}\n").into_bytes()),
            ("tools/iq_pack.py".into(), format!("# iq pack {label}\n").into_bytes()),
            ("tools/strata_tokenizer.py".into(), format!("# tokenizer {label}\n").into_bytes()),
            ("tools/make_profile.py".into(), format!("# profile {label}\n").into_bytes()),
            ("BUNDLE.json".into(), bundle),
        ])
    }
}

fn control_folder(dir: &Path, bundle_version: &str, label: &str) {
    write_file(&dir.join(control_python_rel()), &fake_engine());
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
        server_exe_rel: PathBuf::from(exe_name("strata-q4-lite")),
        linked_components: vec![("gguf_exe".into(), PathBuf::from(exe_name("strata")))],
        external_components: vec![],
        library_components: vec![
            ("python".into(), ctl_rel.join(control_python_rel())),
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
    let control_name = control_archive_name(version);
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

fn control_component_digests(root: &Path) -> Vec<serde_json::Value> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<serde_json::Value>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(base, &p, out);
            } else if p.is_file() {
                let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
                if rel != "component.json" {
                    let bytes = std::fs::read(&p).unwrap();
                    out.push(serde_json::json!({"path": rel, "size": bytes.len() as u64, "sha256": sha256(&bytes)}));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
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


struct Existing0184 {
    dir: PathBuf,
    old_ctl: PathBuf,
    old_ctl_before: BTreeMap<String, String>,
    engine_files_before: BTreeMap<String, String>,
    user_file: PathBuf,
    user_before: Vec<u8>,
    old_active: Vec<u8>,
    old_manifest: Vec<u8>,
    engine_name: String,
}

fn setup_existing_0184(
    lib: &Library,
    root: &Path,
    capture: &Path,
    engine_archive: &[u8],
    old_release_tag: &str,
    trust: ChecksumTrust,
    old_control_label: &str,
    old_mp: &[u8],
) -> Existing0184 {
    setup_existing_strata(lib, root, capture, engine_archive, old_release_tag, trust, old_control_label, old_mp, "0.1.84")
}

#[allow(clippy::too_many_arguments)]
fn setup_existing_strata(
    lib: &Library,
    root: &Path,
    capture: &Path,
    engine_archive: &[u8],
    old_release_tag: &str,
    trust: ChecksumTrust,
    old_control_label: &str,
    old_mp: &[u8],
    version: &str,
) -> Existing0184 {
    let (_, folder) = unified_q4_package(version, Backend::HipRdna4, Some(version), capture, fake_engine(), Some("strata_on_main"));
    let dir_name = format!("{version}-hip_rdna4");
    let dir = lib.build_dir(EngineId::Strata, &dir_name);
    for (rel, bytes) in &folder {
        write_file(&dir.join(rel), bytes);
    }
    let old_ctl_rel = PathBuf::from("components").join("strata-control-v0234-shared");
    let old_ctl = lib.root().join(&old_ctl_rel);
    control_folder(&old_ctl, "0.1.84", old_control_label);
    write_file(&old_ctl.join("tools/make_profile.py"), old_mp);
    let meta = BuildMeta {
        build: BuildRef { engine: EngineId::Strata, version: version.into(), backend: Backend::HipRdna4 },
        commit: Some(format!("synthetic-{version}")),
        server_exe_rel: PathBuf::from(exe_name("strata")),
        linked_components: vec![("gguf_exe".into(), PathBuf::from(exe_name("strata")))],
        external_components: vec![],
        library_components: vec![
            ("python".into(), old_ctl_rel.join(control_python_rel())),
            ("control_dir".into(), old_ctl_rel.clone()),
            ("release_json".into(), old_ctl_rel.join("BUNDLE.json")),
        ],
        imported_from: PathBuf::new(),
    };
    engine_build::write_engine_json(&dir, &meta, InstallMode::Downloaded, true).unwrap();
    let engine_name = engine_archive_name(version, Backend::HipRdna4);
    let old_control = control_archive(version, old_control_label);
    let assets = vec![
        plinth_engines::build_manifest::UpstreamAsset { name: engine_name.clone(), size: engine_archive.len() as u64, sha256: sha256(engine_archive) },
        plinth_engines::build_manifest::UpstreamAsset { name: control_archive_name(version), size: old_control.len() as u64, sha256: sha256(&old_control) },
        plinth_engines::build_manifest::UpstreamAsset { name: "make_profile.py".into(), size: old_mp.len() as u64, sha256: sha256(old_mp) },
    ];
    plinth_engines::build_manifest::write(
        &dir,
        EngineId::Strata,
        version,
        plinth_engines::build_manifest::Upstream::new("Niko1221/Strata", old_release_tag, assets, trust),
    )
    .unwrap();
    let user_file = root.join("models/user-secret.gguf");
    write_file(&user_file, b"user data must survive companion repair and rejections\n");
    active::write(lib, EngineId::Strata, &dir_name, None, "synthetic Strata with an older companion").unwrap();
    let old_ctl_before = snapshot_tree(&old_ctl);
    let engine_files_before: BTreeMap<String, String> = snapshot_tree(&dir)
        .into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json"))
        .collect();
    let user_before = std::fs::read(&user_file).unwrap();
    let old_active = std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap();
    let old_manifest = std::fs::read(dir.join("plinth-build-manifest.json")).unwrap();
    Existing0184 { dir, old_ctl, old_ctl_before, engine_files_before, user_file, user_before, old_active, old_manifest, engine_name }
}

fn write_existing_0184_pointing_at(
    lib: &Library,
    root: &Path,
    capture: &Path,
    engine_archive: &[u8],
    release_tag: &str,
    ctl: &Path,
    control_bytes: &[u8],
    helper_bytes: &[u8],
) -> PathBuf {
    let version = "0.1.84";
    let (_, folder) = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), capture, fake_engine(), Some("strata_on_main"));
    let dir_name = "0.1.84-hip_rdna4";
    let dir = lib.build_dir(EngineId::Strata, dir_name);
    for (rel, bytes) in &folder {
        write_file(&dir.join(rel), bytes);
    }
    let ctl_rel = ctl.strip_prefix(lib.root()).unwrap().to_path_buf();
    let meta = BuildMeta {
        build: BuildRef { engine: EngineId::Strata, version: version.into(), backend: Backend::HipRdna4 },
        commit: Some("synthetic-0.1.84".into()),
        server_exe_rel: PathBuf::from(exe_name("strata")),
        linked_components: vec![("gguf_exe".into(), PathBuf::from(exe_name("strata")))],
        external_components: vec![],
        library_components: vec![
            ("python".into(), ctl_rel.join(control_python_rel())),
            ("control_dir".into(), ctl_rel.clone()),
            ("release_json".into(), ctl_rel.join("BUNDLE.json")),
        ],
        imported_from: PathBuf::new(),
    };
    engine_build::write_engine_json(&dir, &meta, InstallMode::Downloaded, true).unwrap();
    let assets = vec![
        plinth_engines::build_manifest::UpstreamAsset { name: engine_archive_name(version, Backend::HipRdna4), size: engine_archive.len() as u64, sha256: sha256(engine_archive) },
        plinth_engines::build_manifest::UpstreamAsset { name: control_archive_name(version), size: control_bytes.len() as u64, sha256: sha256(control_bytes) },
        plinth_engines::build_manifest::UpstreamAsset { name: "make_profile.py".into(), size: helper_bytes.len() as u64, sha256: sha256(helper_bytes) },
    ];
    plinth_engines::build_manifest::write(
        &dir,
        EngineId::Strata,
        version,
        plinth_engines::build_manifest::Upstream::new("Niko1221/Strata", release_tag, assets, ChecksumTrust::GithubOfficial),
    )
    .unwrap();
    write_file(&root.join("models/user-secret.gguf"), b"user data must survive companion repair\n");
    active::write(lib, EngineId::Strata, dir_name, None, "synthetic 0.1.84 referencing a cached control").unwrap();
    dir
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
    let control = control_archive("0.1.84", "0184");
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
    let strata = exe_name("strata");
    assert_eq!(engine_json["server_exe"], strata.as_str(), "{engine_json}");
    assert_eq!(engine_json["components"]["gguf_exe"], format!("root:{strata}").as_str(), "{engine_json}");
    assert_eq!(new_build.server_exe, new_dir.join(&strata));
    assert_eq!(new_build.components["gguf_exe"], new_dir.join(&strata));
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
        "the installed strata entrypoint was the real process: {calls:?}"
    );
    let legacy_name = exe_name("strata-q4-lite");
    assert!(!calls.iter().any(|(exe, _)| exe.ends_with(&legacy_name)), "no guessed q4-lite executable: {calls:?}");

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
    assert!(new_dir.join(exe_name("strata")).is_file(), "0.1.84 stays in the library");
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
        let control = control_archive("0.1.83", "actual-0183");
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
        let control = control_archive("0.1.83", "feed-0183");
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
    let ok_dir = scan.join(format!("0.1.84-{}-hip-rx9070", host_platform()));
    for (rel, bytes) in &folder {
        write_file(&ok_dir.join(rel), bytes);
    }
    // An unlisted leftover is never taken as the layout or the entrypoint.
    let strata = exe_name("strata");
    let q4 = exe_name("strata-q4-lite");
    write_file(&ok_dir.join(&q4), b"leftover not in the manifest");
    let a = StrataAdapter::new(Library::new(t.path().join("lib"))).with_scan_dir(&scan, "test folder");
    let (found, rejected) = a.discover_with_rejected();
    assert!(rejected.is_empty(), "{rejected:?}");
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].server_exe, ok_dir.join(&strata));
    assert_eq!(found[0].components["gguf_exe"], ok_dir.join(&strata));
    assert!(found[0].recognition.as_deref().is_some_and(|r| r.contains("strata-q4-lite")), "{:?}", found[0].recognition);
    let imported = a.import(&found[0], &NoProgress).unwrap();
    assert_eq!(imported.server_exe.file_name().unwrap().to_str().unwrap(), strata);
    assert_eq!(imported.components["gguf_exe"].file_name().unwrap().to_str().unwrap(), strata);
    let recorded: serde_json::Value = serde_json::from_slice(&std::fs::read(imported.root.join("engine.json")).unwrap()).unwrap();
    assert_eq!(recorded["server_exe"], strata.as_str(), "{recorded}");
    assert_eq!(recorded["components"]["gguf_exe"], format!("root:{strata}").as_str(), "{recorded}");

    // Each broken variant is rejected with a distinguished layout vs validation explanation.
    let vision_needle = exe_name("strata-vision");
    let cases: Vec<(&str, Box<dyn Fn(&Path)>, &str)> = vec![
        (
            "tampered file",
            Box::new(|dir| {
                // Same size, different bytes -> size passes, SHA-256 fails.
                let mut b = fake_engine();
                if let Some(last) = b.last_mut() {
                    *last ^= 0xff;
                }
                std::fs::write(dir.join(exe_name("strata")), b).unwrap();
            }),
            "SHA-256",
        ),
        (
            "missing listed file",
            Box::new(|dir| {
                std::fs::remove_file(dir.join(exe_name("strata-vision"))).unwrap();
            }),
            &vision_needle,
        ),
        (
            "unsafe manifest path",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["files"][0]["path"] = serde_json::json!(format!("../{}", exe_name("strata")));
                std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            }),
            "unsafe path",
        ),
        (
            "entrypoint not listed",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["entrypoint"] = serde_json::json!(exe_name("missing-entry"));
                std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            }),
            "entrypoint",
        ),
        (
            "entrypoint is not the main strata program",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["entrypoint"] = serde_json::json!(exe_name("strata-vision"));
                std::fs::write(dir.join("engine-component.json"), serde_json::to_vec_pretty(&m).unwrap()).unwrap();
            }),
            "entrypoint",
        ),
        (
            "platform mismatch",
            Box::new(|dir| {
                let mut m: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("engine-component.json")).unwrap()).unwrap();
                m["platform"] = serde_json::json!(if cfg!(windows) { "linux-x86_64" } else { "windows-x86_64" });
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
            assert!(reason.contains(&exe_name("strata-q4-lite")), "{name}: legacy name still named: {reason}");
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
    let control = control_archive("0.1.84", "0184");
    let make_profile = b"# synthetic make_profile repaired-0184\n".to_vec();
    let version = "0.1.84";
    let engine_name = engine_archive_name(version, Backend::HipRdna4);
    let control_name = control_archive_name(version);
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
        server_exe_rel: PathBuf::from(exe_name("strata")),
        linked_components: vec![("gguf_exe".into(), PathBuf::from(exe_name("strata")))],
        external_components: vec![],
        library_components: vec![
            ("python".into(), old_ctl_rel.join(control_python_rel())),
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
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json"))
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
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json"))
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
fn strata_0185_check_distinguishes_control_repair_from_an_engine_version_update() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let version = "0.1.85";
    let engine = unified_q4_package(version, Backend::HipRdna4, Some(version), &capture, fake_engine(), Some("strata_on_main")).0;
    let old_mp = b"# synthetic make_profile old-0185\n".to_vec();
    let existing = setup_existing_strata(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, "old-0185", &old_mp, version);
    let control = control_archive(version, "0185");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (_fx, files) = publish_release(listener, "v0.2.35", version, Backend::HipRdna4, &engine, &control, version, Some(version), "new-0185");
    let (u, _dl) = updater_for(&lib, &_fx.base, files);

    let before = u.check(EngineId::Strata, true);
    assert_eq!(before.installed_version.as_deref(), Some(version));
    assert_eq!(before.installed_backend, Some(Backend::HipRdna4));
    assert_eq!(before.upstream_version.as_deref(), Some("v0.2.35"));
    assert_eq!(before.latest_version.as_deref(), Some(version));
    assert_eq!(before.latest_release.as_deref(), Some("v0.2.35"));
    assert!(before.checksum_trust.is_some_and(|trust| trust.is_trusted()));
    assert!(before.update_available, "the outdated Control companion is a real same-package repair");
    assert!(before.control_repair, "the reason is exposed separately from a version upgrade");

    let repaired = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(repaired.outcome, UpdateOutcome::Updated, "{}", repaired.message);
    assert_eq!((repaired.from.as_deref(), repaired.to.as_deref()), (Some(version), Some(version)));
    let after = u.check(EngineId::Strata, true);
    assert!(!after.update_available, "the verified Control companion needs no further repair");
    assert!(!after.control_repair);
    assert_eq!(after.latest_version, after.installed_version);
    assert_eq!(std::fs::read(&existing.user_file).unwrap(), existing.user_before);
}

#[test]
fn same_engine_version_new_release_repairs_companion_and_records_new_provenance() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let version = "0.1.84";
    let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
    let old_label = "old-0184";
    let old_mp = format!("# synthetic make_profile {old_label}\n").into_bytes();
    let existing = setup_existing_0184(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, old_label, &old_mp);

    let new_label = "new-0184";
    let new_mp = format!("# synthetic make_profile {new_label}\n").into_bytes();
    let new_control = control_archive(version, "0184");
    let new_control_sha = sha256(&new_control);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.35", version, Backend::HipRdna4, &engine, &new_control, "0.1.84", Some("0.1.84"), new_label);
    assert_eq!(sha256(&new_mp), sha256(format!("# synthetic make_profile {new_label}\n").as_bytes()));
    let (u, dl) = updater_for(&lib, &fx.base, files);

    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
    assert_eq!((r.from.as_deref(), r.to.as_deref(), r.active_version.as_deref()), (Some("0.1.84"), Some("0.1.84"), Some("0.1.84")));
    assert!(r.smoke.as_ref().is_some_and(|s| s.passed), "{:?}", r.smoke);
    let requested = dl.requested.lock().unwrap().clone();
    assert!(requested.contains(&fx.control_name), "new companion Control was downloaded: {requested:?}");
    assert!(requested.contains(&"make_profile.py".to_string()), "new helper was downloaded: {requested:?}");
    assert!(!requested.contains(&existing.engine_name), "the unchanged engine archive is not downloaded again: {requested:?}");
    assert_eq!(r.downloaded_bytes, new_control.len() as u64 + new_mp.len() as u64);

    let repaired = engine_build::installed_from(&existing.dir).unwrap();
    let new_ctl = repaired.components["control_dir"].clone();
    assert_ne!(new_ctl, existing.old_ctl, "the repaired build points at the new Control component");
    assert_eq!(new_ctl.parent(), Some(lib.root().join("components").as_path()));
    assert!(new_ctl.file_name().unwrap().to_string_lossy().starts_with("strata-control-"));
    assert_eq!(std::fs::read(new_ctl.join("tools/make_profile.py")).unwrap(), new_mp);
    let receipt: serde_json::Value = serde_json::from_slice(&std::fs::read(new_ctl.join("component.json")).unwrap()).unwrap();
    assert!(receipt["files"].as_array().is_some_and(|a| !a.is_empty()), "fresh component carries its file digest record: {receipt}");
    let engine_files_after: BTreeMap<String, String> = snapshot_tree(&existing.dir)
        .into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json"))
        .collect();
    assert_eq!(engine_files_after, existing.engine_files_before, "the engine package files are untouched by the companion repair");
    assert_eq!(snapshot_tree(&existing.old_ctl), existing.old_ctl_before, "the older Control folder is kept untouched");
    assert_eq!(std::fs::read(&existing.user_file).unwrap(), existing.user_before);
    assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), existing.old_active);

    let manifest = plinth_engines::build_manifest::verify(&existing.dir).expect("the repaired build verifies against its rewritten manifest");
    assert_ne!(std::fs::read(existing.dir.join("plinth-build-manifest.json")).unwrap(), existing.old_manifest, "companion provenance was recorded");
    assert_eq!(manifest.upstream.release_tag, "v0.2.35", "new companion release provenance is recorded");
    assert!(manifest.upstream.trust.is_trusted());
    assert!(
        manifest.upstream.assets.iter().any(|a| a.name == existing.engine_name && a.sha256 == sha256(&engine)),
        "unchanged engine provenance remains present: {:?}",
        manifest.upstream.assets
    );
    assert!(
        manifest.upstream.assets.iter().any(|a| a.name == fx.control_name && a.sha256 == new_control_sha),
        "new Control provenance is recorded: {:?}",
        manifest.upstream.assets
    );
    assert!(
        manifest.upstream.assets.iter().any(|a| a.name == "make_profile.py" && a.sha256 == sha256(&new_mp)),
        "new helper provenance is recorded: {:?}",
        manifest.upstream.assets
    );
    plinth_engines::update::other::start_up_test(&repaired, &t.path().join("smoke-after-repair"))
        .passed
        .then_some(())
        .expect("the repaired build starts");

    let snapshot_before_second = snapshot_excluding(&root, &["updates", "cache"]);
    let requests_before = dl.requested.lock().unwrap().len();
    let again = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{}", again.message);
    assert_eq!(dl.requested.lock().unwrap().len(), requests_before, "a repaired build is idempotent: no second download");
    assert_eq!(snapshot_excluding(&root, &["updates", "cache"]), snapshot_before_second, "second update changes nothing");
    assert_eq!(std::fs::read(&existing.user_file).unwrap(), existing.user_before);
}

#[test]
fn same_engine_version_new_release_with_only_a_new_control_bundle_repairs() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let version = "0.1.84";
    let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
    let old_label = "old-control-only";
    let same_helper_label = "same-0184";
    let same_helper = format!("# synthetic make_profile {same_helper_label}\n").into_bytes();
    let existing = setup_existing_0184(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, old_label, &same_helper);
    let old_control = control_archive(version, old_label);
    let old_inputs = serde_json::json!([
        {"name": control_archive_name(version), "size": old_control.len(), "sha256": sha256(&old_control)},
        {"name": "make_profile.py", "size": same_helper.len(), "sha256": sha256(&same_helper)}
    ]);
    let receipt = serde_json::json!({"component": "strata-control-v0234-shared", "assets": old_inputs, "installed_at": "2026-12-18T00:00:00.000Z"});
    write_file(&existing.old_ctl.join("component.json"), &serde_json::to_vec_pretty(&receipt).unwrap());
    let old_ctl_before = snapshot_tree(&existing.old_ctl);

    let new_control = control_archive(version, "0184");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.35", version, Backend::HipRdna4, &engine, &new_control, "0.1.84", Some("0.1.84"), same_helper_label);
    let (u, dl) = updater_for(&lib, &fx.base, files);
    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
    let repaired = engine_build::installed_from(&existing.dir).unwrap();
    let new_ctl = repaired.components["control_dir"].clone();
    assert_ne!(new_ctl, existing.old_ctl, "the changed Control bundle is installed as its own component");
    assert_eq!(std::fs::read(new_ctl.join("tools/make_profile.py")).unwrap(), same_helper);
    assert_eq!(snapshot_tree(&existing.old_ctl), old_ctl_before, "the old Control component is reused by nothing but left untouched");
    let manifest = plinth_engines::build_manifest::verify(&existing.dir).unwrap();
    assert_eq!(manifest.upstream.release_tag, "v0.2.35");
    assert!(manifest.upstream.assets.iter().any(|a| a.name == fx.control_name && a.sha256 == sha256(&new_control)));
    assert_eq!(std::fs::read(&existing.user_file).unwrap(), existing.user_before);
    assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), existing.old_active);
    let requests = dl.requested.lock().unwrap().len();
    let again = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{}", again.message);
    assert_eq!(dl.requested.lock().unwrap().len(), requests, "the repaired companion is idempotent");
}

#[test]
fn companion_repair_rejects_changed_engine_forged_same_release_downgrade_and_untrusted_provenance() {
    #[derive(Clone, Copy, Debug)]
    enum Case {
        ChangedEngine,
        SameReleaseForgedCompanion,
        Downgrade,
        UntrustedOldProvenance,
    }
    for case in [Case::ChangedEngine, Case::SameReleaseForgedCompanion, Case::Downgrade, Case::UntrustedOldProvenance] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root.clone());
        let capture = t.path().join("capture.log");
        let old_label = "old-neg";
        let old_mp = format!("# synthetic make_profile {old_label}\n").into_bytes();
        let old_engine = unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
        let old_tag = match case {
            Case::SameReleaseForgedCompanion | Case::Downgrade => "v0.2.35",
            _ => "v0.2.34",
        };
        let trust = match case {
            Case::UntrustedOldProvenance => ChecksumTrust::MirrorOnly,
            _ => ChecksumTrust::GithubOfficial,
        };
        let existing = setup_existing_0184(&lib, &root, &capture, &old_engine, old_tag, trust, old_label, &old_mp);
        let target_tag = match case {
            Case::Downgrade => "v0.2.34",
            _ => "v0.2.35",
        };
        let target_engine = match case {
            Case::ChangedEngine => {
                let mut bytes = fake_engine();
                bytes[0] ^= 0xff;
                unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, bytes, Some("strata_on_main")).0
            }
            _ => old_engine.clone(),
        };
        let target_label = "new-neg";
        let target_control = control_archive("0.1.84", "0184");
        let before = snapshot_excluding(&root, &["downloads", "updates", "cache"]);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, target_tag, "0.1.84", Backend::HipRdna4, &target_engine, &target_control, "0.1.84", Some("0.1.84"), target_label);
        let (u, dl) = updater_for(&lib, &fx.base, files);
        let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(r.outcome, UpdateOutcome::Failed, "{case:?}: {}", r.message);
        assert_eq!(r.failed_step.as_deref(), Some("verify"), "{case:?}: {}", r.message);
        match case {
            Case::ChangedEngine => assert!(r.message.contains("engine") && r.message.contains("changed"), "{case:?}: {}", r.message),
            Case::SameReleaseForgedCompanion => assert!(r.message.contains("release") && r.message.contains("v0.2.35"), "{case:?}: {}", r.message),
            Case::Downgrade => assert!(r.message.contains("older"), "{case:?}: {}", r.message),
            Case::UntrustedOldProvenance => assert!(r.message.contains("trusted"), "{case:?}: {}", r.message),
        }
        assert!(dl.requested.lock().unwrap().is_empty(), "{case:?}: rejected before any download: {:?}", dl.requested.lock().unwrap());
        assert_eq!(snapshot_excluding(&root, &["downloads", "updates", "cache"]), before, "{case:?}: nothing changed on rejection");
        assert_eq!(std::fs::read(&existing.dir.join("plinth-build-manifest.json")).unwrap(), existing.old_manifest);
        assert_eq!(snapshot_tree(&existing.old_ctl), existing.old_ctl_before);
        assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), existing.old_active);
        assert_eq!(std::fs::read(&existing.user_file).unwrap(), existing.user_before);
    }
}

#[test]
fn damaged_content_addressed_control_is_reextracted_into_a_fresh_component_with_retry_and_idempotence() {
    for (damage, fail_first) in [("missing_python", true), ("missing_make_profile", false), ("wrong_make_profile", false), ("tampered_python", false)] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root.clone());
        let capture = t.path().join("capture.log");
        let version = "0.1.84";
        let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
        let control = control_archive(version, "0184");
        let control_name = control_archive_name(version);
        let target_label = "repaired-0184";
        let make_profile = format!("# synthetic make_profile {target_label}\n").into_bytes();
        let control_sha = sha256(&control);
        let mp_sha = sha256(&make_profile);
        let inputs = serde_json::json!([
            {"name": control_name, "size": control.len(), "sha256": control_sha},
            {"name": "make_profile.py", "size": make_profile.len(), "sha256": mp_sha}
        ]);
        let key = hex::encode(Sha256::digest(format!("{control_sha}:{mp_sha}").as_bytes()));
        let ctl_id = format!("strata-control-{}", &key[..32]);
        let canonical = root.join("components").join(&ctl_id);
        control_folder(&canonical, "0.1.84", "0184");
        write_file(&canonical.join("tools/make_profile.py"), &make_profile);
        let files_record = control_component_digests(&canonical);
        let receipt = serde_json::json!({"component": ctl_id, "assets": inputs, "files": files_record, "installed_at": "2026-12-18T00:00:00.000Z"});
        write_file(&canonical.join("component.json"), &serde_json::to_vec_pretty(&receipt).unwrap());

        // Another installed build still points at the content-addressed folder; repair must not touch it or delete it.
        let prev_dir_name = "0.1.83-hip_rdna4";
        let prev_dir = lib.build_dir(EngineId::Strata, prev_dir_name);
        let (_, old_folder) = old_dual_package("0.1.83", Backend::HipRdna4);
        for (rel, bytes) in &old_folder {
            write_file(&prev_dir.join(rel), bytes);
        }
        let ctl_rel = canonical.strip_prefix(lib.root()).unwrap().to_path_buf();
        let prev_meta = BuildMeta {
            build: BuildRef { engine: EngineId::Strata, version: "0.1.83".into(), backend: Backend::HipRdna4 },
            commit: Some("synthetic-0.1.83".into()),
            server_exe_rel: PathBuf::from(exe_name("strata-q4-lite")),
            linked_components: vec![("gguf_exe".into(), PathBuf::from(exe_name("strata")))],
            external_components: vec![],
            library_components: vec![
                ("python".into(), ctl_rel.join(control_python_rel())),
                ("control_dir".into(), ctl_rel.clone()),
                ("release_json".into(), ctl_rel.join("BUNDLE.json")),
            ],
            imported_from: PathBuf::new(),
        };
        engine_build::write_engine_json(&prev_dir, &prev_meta, InstallMode::Downloaded, false).unwrap();

        match damage {
            "missing_python" => std::fs::remove_file(canonical.join(control_python_rel())).unwrap(),
            "missing_make_profile" => std::fs::remove_file(canonical.join("tools/make_profile.py")).unwrap(),
            "wrong_make_profile" => std::fs::write(canonical.join("tools/make_profile.py"), b"damaged helper\n").unwrap(),
            "tampered_python" => write_file(&canonical.join(control_python_rel()), b"damaged interpreter bytes"),
            _ => unreachable!(),
        }
        let dir = write_existing_0184_pointing_at(&lib, &root, &capture, &engine, "v0.2.34", &canonical, &control, &make_profile);
        active::write(&lib, EngineId::Strata, "0.1.84-hip_rdna4", Some(prev_dir_name), "synthetic shared control").unwrap();
        let canonical_before = snapshot_tree(&canonical);
        let prev_before = snapshot_tree(&prev_dir);
        let engine_files_before: BTreeMap<String, String> = snapshot_tree(&dir)
            .into_iter()
            .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json"))
            .collect();
        let user_file = root.join("models/user-secret.gguf");
        let user_before = std::fs::read(&user_file).unwrap();
        let active_before = std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.34", version, Backend::HipRdna4, &engine, &control, "0.1.84", Some("0.1.84"), target_label);
        let (u, dl) = updater_for(&lib, &fx.base, files);

        if fail_first {
            let failed = u.update(EngineId::Strata, &UpdateOptions { test_fail_smoke: true, ..Default::default() }, &NoProgress).unwrap();
            assert_eq!(failed.outcome, UpdateOutcome::Failed, "{damage}: {}", failed.message);
            assert_eq!(failed.failed_step.as_deref(), Some("smoke_test"), "{damage}: {}", failed.message);
            let now = engine_build::installed_from(&dir).unwrap();
            assert_eq!(now.components["control_dir"], canonical, "{damage}: the failed repair leaves the build record alone");
            assert_eq!(snapshot_tree(&canonical), canonical_before, "{damage}: the failed repair leaves the cached folder alone");
            assert_eq!(snapshot_tree(&prev_dir), prev_before, "{damage}: the failed repair leaves the other build alone");
            assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), active_before);
            assert_eq!(plinth_engines::build_manifest::verify(&dir).unwrap().upstream.release_tag, "v0.2.34");
            assert_eq!(snapshot_tree(&dir).into_iter().filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json")).collect::<BTreeMap<_, _>>(), engine_files_before);
        }

        let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(r.outcome, UpdateOutcome::Updated, "{damage}: {}", r.message);
        assert!(r.smoke.as_ref().is_some_and(|s| s.passed), "{damage}: smoke did not pass: {:?}", r.smoke);
        let repaired = engine_build::installed_from(&dir).unwrap();
        let fresh = repaired.components["control_dir"].clone();
        assert_ne!(fresh, canonical, "{damage}: repair must publish a fresh isolated component, not reuse the damaged folder");
        assert_eq!(fresh.parent(), Some(lib.root().join("components").as_path()));
        assert!(fresh.file_name().unwrap().to_string_lossy().starts_with("strata-control-"));
        assert!(fresh.join(control_python_rel()).is_file(), "{damage}: fresh component has its Python");
        assert_eq!(std::fs::read(fresh.join("tools/make_profile.py")).unwrap(), make_profile, "{damage}: fresh component has the verified helper");
        let fresh_receipt: serde_json::Value = serde_json::from_slice(&std::fs::read(fresh.join("component.json")).unwrap()).unwrap();
        assert_eq!(fresh_receipt["assets"], inputs, "{damage}: fresh receipt records the verified inputs");
        assert!(fresh_receipt["files"].as_array().is_some_and(|a| !a.is_empty()), "{damage}: fresh receipt records file digests");
        assert_eq!(snapshot_tree(&canonical), canonical_before, "{damage}: the damaged cached folder is left exactly as it was");
        assert_eq!(snapshot_tree(&prev_dir), prev_before, "{damage}: the other build referencing the cached folder is untouched");
        let prev_engine_json: serde_json::Value = serde_json::from_slice(&std::fs::read(prev_dir.join("engine.json")).unwrap()).unwrap();
        assert_eq!(prev_engine_json["components"]["control_dir"], format!("lib:{}", ctl_rel.to_string_lossy().replace('\\', "/")), "{damage}: old build still references its own component");
        assert_eq!(std::fs::read(lib.engines_dir(EngineId::Strata).join("active.json")).unwrap(), active_before, "{damage}: active build and previous stay as they were");
        let engine_files_after: BTreeMap<String, String> = snapshot_tree(&dir)
            .into_iter()
            .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json"))
            .collect();
        assert_eq!(engine_files_after, engine_files_before, "{damage}: engine files untouched");
        assert_eq!(std::fs::read(&user_file).unwrap(), user_before);
        plinth_engines::build_manifest::verify(&dir).expect("the repaired build verifies against its install manifest");

        let before_second = snapshot_excluding(&root, &["updates", "cache"]);
        let requests_before = dl.requested.lock().unwrap().len();
        let again = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{damage}: {}", again.message);
        assert_eq!(dl.requested.lock().unwrap().len(), requests_before, "{damage}: a repaired build is idempotent");
        assert_eq!(snapshot_excluding(&root, &["updates", "cache"]), before_second, "{damage}: second update changes nothing");
    }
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
        let control = control_archive("0.1.81", "0181");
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
            server_exe_rel: PathBuf::from(exe_name("strata-q4-lite")),
            linked_components: vec![("gguf_exe".into(), PathBuf::from(exe_name("strata")))],
            external_components: vec![],
            library_components: vec![
                ("python".into(), old_ctl_rel.join(control_python_rel())),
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
        assert_eq!(build.server_exe.file_name().unwrap().to_str().unwrap(), exe_name("strata"));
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
    let exe_name_str = exe_name("strata");
    let exe = entries.iter_mut().find(|(k, _)| k == &exe_name_str).unwrap();
    *exe.1.last_mut().unwrap() ^= 0xff; // same size, wrong bytes: the embedded manifest still lists the original SHA-256
    let corrupt_archive = make_tar_gz(&entries);
    let control = control_archive("0.1.84", "0184");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.34", "0.1.84", Backend::HipRdna4, &corrupt_archive, &control, "0.1.84", Some("0.1.84"), "0184");
    let (u, _) = updater_for(&lib, &fx.base, files);
    let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(report.outcome, UpdateOutcome::Failed, "{}", report.message);
    assert_eq!(report.failed_step.as_deref(), Some("unpack"), "{}", report.message);
    assert!(report.message.contains("validation") && report.message.contains(&exe_name_str) && report.message.contains("SHA-256"), "{}", report.message);
    assert!(report.message.contains("Your current Strata 0.1.83 is still active and unchanged"), "{}", report.message);
    assert_eq!(snapshot_tree(&old_dir), old_dir_before);
    assert_eq!(snapshot_tree(&old_ctl), old_ctl_before);
    assert!(!lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna4").exists());
    let after = snapshot_excluding(&root, &["downloads", "updates", "cache"]);
    for (path, hash) in &before {
        assert_eq!(after.get(path), Some(hash), "installed state or reference changed on failure: {path}");
    }
}

#[test]
#[ignore]
fn fake_engine_process() {
    common::run_fake_engine();
}

/// Same engine version, same conversion tools, only the Control bundle's release/version changed: the repair must keep
/// the old conversion identity so the already converted GGUF files still apply without a reconversion.
#[test]
fn companion_repair_preserves_the_old_conversion_identity_when_tools_are_byte_identical() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let version = "0.1.84";
    let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
    let label = "same-tools";
    let helper = format!("# synthetic make_profile {label}\n").into_bytes();
    let existing = setup_existing_0184(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, label, &helper);
    // The installed companion's release file says Control 0.1.83, below the engine package's min_runtime 0.1.84.
    let bundle = serde_json::json!({"schema_version": 1, "component": "strata-control", "version": "0.1.83"});
    write_file(&existing.old_ctl.join("BUNDLE.json"), &serde_json::to_vec(&bundle).unwrap());
    let old_identity = StrataAdapter::control_version_of(&engine_build::installed_from(&existing.dir).unwrap()).unwrap();
    assert_eq!(old_identity, "strata-control 0.1.83");

    let new_control = control_archive(version, label);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.35", version, Backend::HipRdna4, &engine, &new_control, "0.1.84", Some("0.1.84"), label);
    let (u, dl) = updater_for(&lib, &fx.base, files);
    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "{}", r.message);
    let repaired = engine_build::installed_from(&existing.dir).unwrap();
    let new_ctl = repaired.components["control_dir"].clone();
    assert_ne!(new_ctl, existing.old_ctl, "the repaired build points at the new Control component");
    let new_bundle: serde_json::Value = serde_json::from_slice(&std::fs::read(new_ctl.join("BUNDLE.json")).unwrap()).unwrap();
    assert_eq!(new_bundle["version"], "0.1.84");
    let identity_path = existing.dir.join("derived-identity.json");
    let identity: serde_json::Value = serde_json::from_slice(&std::fs::read(&identity_path).expect("repair preserves conversion identity")).unwrap();
    assert_eq!(identity["control_version"], old_identity, "the old conversion identity is kept when the tools are identical");
    assert_eq!(StrataAdapter::control_version_of(&repaired).unwrap(), old_identity);
    let adapter = StrataAdapter::new(lib.clone());
    let inputs = adapter.gguf_inputs_for(&repaired, None).unwrap();
    assert_eq!(inputs.engine_version, old_identity, "the cache identity stays the same after the repair");
    plinth_engines::build_manifest::verify(&existing.dir).expect("the rewritten manifest lists the preserved identity");
    let before_second = snapshot_excluding(&root, &["updates", "cache"]);
    let requests = dl.requested.lock().unwrap().len();
    let again = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{}", again.message);
    assert_eq!(dl.requested.lock().unwrap().len(), requests);
    assert_eq!(snapshot_excluding(&root, &["updates", "cache"]), before_second);
}

/// Same-version Control repair must not be offered for an imported build, because it is not a Plinth-managed downloaded
/// build and repair refuses it before changing anything.
#[test]
fn imported_strata_builds_are_not_offered_an_unusable_companion_repair() {
    for mode in ["referenced", "hardlinked"] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root.clone());
        let capture = t.path().join("capture.log");
        let version = "0.1.84";
        let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
        let old_label = "old-import";
        let old_mp = format!("# synthetic make_profile {old_label}\n").into_bytes();
        let existing = setup_existing_0184(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, old_label, &old_mp);
        // Make the folder an imported build (hardlinked/referenced, not downloaded) and drop the install manifest a hand import has none of.
        let mut record: serde_json::Value = serde_json::from_slice(&std::fs::read(existing.dir.join("engine.json")).unwrap()).unwrap();
        record["mode"] = serde_json::json!(mode);
        record["imported_from"] = serde_json::json!(t.path().join("imported"));
        write_file(&existing.dir.join("engine.json"), &serde_json::to_vec_pretty(&record).unwrap());
        let _ = std::fs::remove_file(existing.dir.join("plinth-build-manifest.json"));

        let new_label = "new-import";
        let new_control = control_archive(version, new_label);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.34", version, Backend::HipRdna4, &engine, &new_control, "0.1.84", Some("0.1.84"), new_label);
        let (u, dl) = updater_for(&lib, &fx.base, files);
        let info = u.check(EngineId::Strata, false);
        assert!(!info.update_available, "{mode}: an imported build is not offered a repair that always fails: {info:?}");
        let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(report.outcome, UpdateOutcome::AlreadyLatest, "{mode}: {}", report.message);
        assert!(dl.requested.lock().unwrap().is_empty(), "{mode}: nothing downloaded: {:?}", dl.requested.lock().unwrap());
        assert!(engine_build::installed_from(&existing.dir).is_some(), "{mode}: the imported build folder is untouched");
    }
}

/// A legacy receipt without the file-digest list cannot prove the cached files were not changed in place: the next
/// same-version update must not answer AlreadyLatest; it must verify the trusted bundle and publish a fresh component.
#[test]
fn legacy_receipt_without_files_and_tampered_tool_is_repaired_into_a_fresh_verified_component() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let version = "0.1.84";
    let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
    let target_label = "same-0184";
    let control = control_archive(version, target_label);
    let make_profile = format!("# synthetic make_profile {target_label}\n").into_bytes();
    let control_name = control_archive_name(version);
    let control_sha = sha256(&control);
    let mp_sha = sha256(&make_profile);
    let inputs = serde_json::json!([
        {"name": control_name, "size": control.len(), "sha256": control_sha},
        {"name": "make_profile.py", "size": make_profile.len(), "sha256": mp_sha}
    ]);
    let key = hex::encode(Sha256::digest(format!("{control_sha}:{mp_sha}").as_bytes()));
    let ctl_id = format!("strata-control-{}", &key[..32]);
    let canonical = root.join("components").join(&ctl_id);
    control_folder(&canonical, version, target_label);
    write_file(&canonical.join("tools/make_profile.py"), &make_profile);
    let receipt = serde_json::json!({"component": ctl_id, "assets": inputs, "installed_at": "2026-12-18T00:00:00.000Z"});
    write_file(&canonical.join("component.json"), &serde_json::to_vec_pretty(&receipt).unwrap());
    write_file(&canonical.join("tools/iq_pack.py"), b"# tampered body, still exists\n");

    let dir = write_existing_0184_pointing_at(&lib, &root, &capture, &engine, "v0.2.34", &canonical, &control, &make_profile);
    active::write(&lib, EngineId::Strata, "0.1.84-hip_rdna4", None, "synthetic legacy receipt").unwrap();
    let canonical_before = snapshot_tree(&canonical);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.34", version, Backend::HipRdna4, &engine, &control, "0.1.84", Some("0.1.84"), target_label);
    let (u, dl) = updater_for(&lib, &fx.base, files);
    let r = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(r.outcome, UpdateOutcome::Updated, "a legacy receipt without files cannot certify tampered content: {}", r.message);
    let repaired = engine_build::installed_from(&dir).unwrap();
    let fresh = repaired.components["control_dir"].clone();
    assert_ne!(fresh, canonical, "the repaired build points at a fresh verified component, not the legacy folder");
    assert_eq!(fresh.parent(), Some(lib.root().join("components").as_path()));
    let fresh_receipt: serde_json::Value = serde_json::from_slice(&std::fs::read(fresh.join("component.json")).unwrap()).unwrap();
    assert!(fresh_receipt["files"].as_array().is_some_and(|a| !a.is_empty()), "the fresh component has a file-digest record");
    assert_eq!(snapshot_tree(&canonical), canonical_before, "the legacy cached component is left untouched");
    plinth_engines::build_manifest::verify(&dir).expect("the repaired build verifies against its rewritten manifest");
    let before_second = snapshot_excluding(&root, &["updates", "cache"]);
    let requests = dl.requested.lock().unwrap().len();
    let again = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{}", again.message);
    assert_eq!(dl.requested.lock().unwrap().len(), requests);
    assert_eq!(snapshot_excluding(&root, &["updates", "cache"]), before_second);
}

/// A process exit between the engine.json write and the manifest write of a same-version Control repair must not leave
/// an inconsistent manifest that is reported as AlreadyLatest forever: the journaled repair is recovered to a consistent
/// v0.2.35 manifest (whether the next reader is verify/rollback or the next update), and the following update is a
/// zero-download no-op.
#[test]
fn interrupted_companion_repair_recovers_consistently_and_stays_idempotent() {
    for recover_via in ["verify", "update"] {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root.clone());
        let capture = t.path().join("capture.log");
        let version = "0.1.84";
        let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
        let old_label = "old-0184";
        let old_mp = format!("# synthetic make_profile {old_label}\n").into_bytes();
        let existing = setup_existing_0184(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, old_label, &old_mp);
        let new_control = control_archive(version, "0184");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.35", version, Backend::HipRdna4, &engine, &new_control, "0.1.84", Some("0.1.84"), "new-0184");
        let (u, dl) = updater_for(&lib, &fx.base, files);

        let interrupted = u
            .update(EngineId::Strata, &UpdateOptions { test_interrupt_repair_before_manifest: true, ..Default::default() }, &NoProgress)
            .unwrap();
        assert_eq!(interrupted.outcome, UpdateOutcome::Failed, "{recover_via}: {}", interrupted.message);
        assert_eq!(interrupted.failed_step.as_deref(), Some("switch"), "{recover_via}: {}", interrupted.message);
        // Read the raw partial state before any reader recovers it: engine.json already points at the new Control, the
        // manifest was not rewritten, and the recovery journal is present.
        let raw_engine: serde_json::Value = serde_json::from_slice(&std::fs::read(existing.dir.join("engine.json")).unwrap()).unwrap();
        let old_rel = existing.old_ctl.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/");
        assert_ne!(raw_engine["components"]["control_dir"].as_str().unwrap_or_default(), format!("lib:{old_rel}"), "{recover_via}: engine.json was rewritten first");
        assert_eq!(std::fs::read(existing.dir.join("plinth-build-manifest.json")).unwrap(), existing.old_manifest, "{recover_via}: the manifest write was interrupted");
        let journal_left = std::fs::read_dir(lib.engines_dir(EngineId::Strata))
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".plinth-build-record-journal-"));
        assert!(journal_left, "{recover_via}: the interrupted repair left its journal");

        if recover_via == "verify" {
            let m = plinth_engines::build_manifest::verify(&existing.dir).expect("verify recovers the interrupted repair");
            assert_eq!(m.upstream.release_tag, "v0.2.35", "{recover_via}: the prepared new manifest is completed");
        }
        let requests = dl.requested.lock().unwrap().len();
        let again = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(again.outcome, UpdateOutcome::AlreadyLatest, "{recover_via}: {}", again.message);
        assert_eq!(dl.requested.lock().unwrap().len(), requests, "{recover_via}: recovery needs no second download");
        let repaired = engine_build::installed_from(&existing.dir).unwrap();
        let new_ctl = repaired.components["control_dir"].clone();
        assert_ne!(new_ctl, existing.old_ctl, "{recover_via}: the recovered build uses the repaired Control");
        assert_eq!(new_ctl.parent(), Some(lib.root().join("components").as_path()));
        let manifest = plinth_engines::build_manifest::verify(&existing.dir).expect("the recovered build verifies");
        assert_eq!(manifest.upstream.release_tag, "v0.2.35");
        assert!(
            manifest.upstream.assets.iter().any(|a| a.name == fx.control_name && a.sha256 == sha256(&new_control)),
            "{recover_via}: repaired manifest records the new companion provenance: {:?}",
            manifest.upstream.assets
        );
        let journal_left = std::fs::read_dir(lib.engines_dir(EngineId::Strata))
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".plinth-build-record-journal-"));
        assert!(!journal_left, "{recover_via}: the journal is removed after recovery");
        let before_second = snapshot_excluding(&root, &["updates", "cache"]);
        let third = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(third.outcome, UpdateOutcome::AlreadyLatest, "{recover_via}: {}", third.message);
        assert_eq!(dl.requested.lock().unwrap().len(), requests, "{recover_via}: repeating the update is a no-op");
        assert_eq!(snapshot_excluding(&root, &["updates", "cache"]), before_second, "{recover_via}: a healed build is idempotent");
    }
}

/// A failed host restart after a same-version Control repair restored only the pointer, leaving the same build folder
/// with the repaired Control while `SmallRebuildOnly` refused to reconvert; the old activation must be recoverable.
#[tokio::test(flavor = "multi_thread")]
async fn failed_host_restart_after_control_repair_restores_the_old_activation_and_restarts_model() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let version = "0.1.84";
    let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
    let old_label = "old-0183-tools";
    let old_mp = format!("# synthetic make_profile {old_label}\n").into_bytes();
    let existing = setup_existing_0184(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, old_label, &old_mp);
    // Control 0.1.83 below min_runtime 0.1.84 triggers the repair; the target tools differ, so conversion identity changes.
    let bundle = serde_json::json!({"schema_version": 1, "component": "strata-control", "version": "0.1.83"});
    write_file(&existing.old_ctl.join("BUNDLE.json"), &serde_json::to_vec(&bundle).unwrap());
    let new_label = "new-0184-tools";
    let new_control = control_archive(version, new_label);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.35", version, Backend::HipRdna4, &engine, &new_control, "0.1.84", Some("0.1.84"), new_label);
    let (u, _dl) = updater_for(&lib, &fx.base, files);

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let lib_for_plan = lib.clone();
    let mut adapter = common::FakeAdapter::new(&lib, "strata-host");
    adapter.derived_state_fn = Some(Arc::new(move || {
        let b = engine_build::installed_builds(&lib_for_plan, EngineId::Strata).into_iter().next()?;
        let v = b.components.get("release_json").and_then(|p| plinth_engines::control::control_version_from_release(p)).unwrap_or_default();
        (v != "0.1.83").then(|| "missing".to_string())
    }));
    let adapter: Arc<dyn EngineAdapter> = Arc::new(adapter);
    let model = common::dummy_model();
    let start = StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) };
    host.switch_to(adapter.clone(), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &start, &NoProgress)
        .await
        .unwrap();
    assert!(host.running().is_some(), "the model runs on the old Control");

    let result = host.update_engine(&u, EngineId::Strata, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await.unwrap();
    let report = result.update.expect("update report");
    assert_eq!(report.outcome, UpdateOutcome::Failed, "{}", report.message);
    assert_eq!(result.restarted, Some(false), "the repaired build needs conversion and SmallRebuildOnly refuses");
    assert_eq!(result.rolled_back, Some(true), "{:?}", result.rollback_error);
    assert_eq!(result.old_build_restarted, Some(true), "the old activation must start again: {:?}", result.old_build_restart_error);
    let restored = engine_build::installed_from(&existing.dir).unwrap();
    assert_eq!(restored.components["control_dir"], existing.old_ctl, "the old Control reference is restored for the old activation");
    plinth_engines::build_manifest::verify(&existing.dir).expect("the restored build verifies against its old manifest");
    assert_eq!(std::fs::read(existing.dir.join("plinth-build-manifest.json")).unwrap(), existing.old_manifest);
    assert!(!existing.dir.join("derived-identity.json").exists(), "the old build had no replaced identity");
    assert!(host.running().is_some(), "the old model runs again");
    host.shutdown().await;
}

/// A tiny GGUF file for `StrataAdapter::plan`: the route check reads the header, and a `qwen35` architecture has no
/// per-layer token table to require, so planning needs no real weights or engine process.
fn plan_model(t: &tempfile::TempDir) -> ModelFiles {
    let path = t.path().join("Qwen4-35B-A3B-review.gguf");
    std::fs::write(&path, b"GGUF").unwrap();
    ModelFiles {
        name: "Qwen4-35B-A3B-review".into(),
        shards: vec![path],
        total_bytes: 4,
        facts: plinth_engines::gguf::GgufFacts { architecture: Some("qwen35".into()), ..Default::default() },
        companions: vec![],
    }
}

fn interrupted_repair_setup(
    same_tools: bool,
    before_engine_json: bool,
) -> (tempfile::TempDir, Library, PathBuf, Existing0184, ModelFiles, String, String) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let version = "0.1.84";
    let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
    let old_label = "old-0184";
    let old_mp = format!("# synthetic make_profile {old_label}\n").into_bytes();
    let existing = setup_existing_0184(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, old_label, &old_mp);
    // The installed companion's release file says Control 0.1.83, below the engine package's min_runtime 0.1.84.
    let bundle = serde_json::json!({"schema_version": 1, "component": "strata-control", "version": "0.1.83"});
    write_file(&existing.old_ctl.join("BUNDLE.json"), &serde_json::to_vec(&bundle).unwrap());
    let old_identity = StrataAdapter::control_version_of(&engine_build::installed_from(&existing.dir).unwrap()).unwrap();
    assert_eq!(old_identity, "strata-control 0.1.83");
    let new_label = if same_tools { old_label } else { "new-0184-tools" };
    let new_control = control_archive(version, new_label);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.35", version, Backend::HipRdna4, &engine, &new_control, "0.1.84", Some("0.1.84"), new_label);
    let (u, _dl) = updater_for(&lib, &fx.base, files);
    let opts = if before_engine_json {
        UpdateOptions { test_interrupt_repair_before_engine_json: true, ..Default::default() }
    } else {
        UpdateOptions { test_interrupt_repair_before_manifest: true, ..Default::default() }
    };
    let interrupted = u.update(EngineId::Strata, &opts, &NoProgress).unwrap();
    assert_eq!(interrupted.outcome, UpdateOutcome::Failed, "{}", interrupted.message);
    assert_eq!(interrupted.failed_step.as_deref(), Some("switch"), "{}", interrupted.message);
    let model = plan_model(&t);
    (t, lib, root, existing, model, old_identity, new_label.to_string())
}

fn journal_entries(lib: &Library) -> Vec<PathBuf> {
    std::fs::read_dir(lib.engines_dir(EngineId::Strata))
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".plinth-build-record-journal-"))
        .map(|e| e.path())
        .collect()
}

/// Interrupted after rewriting derived-identity.json and before replacing engine.json: direct launch planning (the first
/// reader) must recover the prepared record transaction itself, keep the inherited conversion identity when the tools are
/// byte-identical (and use the new Control identity when they differ), and stay idempotent.
#[test]
fn interrupted_repair_before_engine_json_recovers_on_direct_launch() {
    for same_tools in [true, false] {
        let (t, lib, _root, existing, model, old_identity, _label) = interrupted_repair_setup(same_tools, true);
        let journals = journal_entries(&lib);
        assert_eq!(journals.len(), 1, "the interrupted repair left its journal");
        let journal = journals[0].clone();
        // Raw partial state: identity written/removed, engine.json still the old Control, manifest old.
        let raw_engine: serde_json::Value = serde_json::from_slice(&std::fs::read(existing.dir.join("engine.json")).unwrap()).unwrap();
        let old_rel = existing.old_ctl.strip_prefix(lib.root()).unwrap().to_string_lossy().replace('\\', "/");
        assert_eq!(raw_engine["components"]["control_dir"].as_str().unwrap_or_default(), format!("lib:{old_rel}"), "same_tools={same_tools}: engine.json was not replaced yet");
        assert_eq!(std::fs::read(existing.dir.join("plinth-build-manifest.json")).unwrap(), existing.old_manifest);
        let identity_path = existing.dir.join("derived-identity.json");
        if same_tools {
            let raw_identity: serde_json::Value = serde_json::from_slice(&std::fs::read(&identity_path).unwrap()).unwrap();
            assert_eq!(raw_identity["control_version"], old_identity);
        } else {
            assert!(!identity_path.exists(), "the old identity was removed before engine.json was replaced");
        }

        // Direct launch planning is the first reader after the interruption: no update check runs first.
        let adapter = StrataAdapter::new(lib.clone());
        let plan = adapter.plan(&model, &LaunchOptions::default()).unwrap_or_else(|e| panic!("same_tools={same_tools}: direct plan recovers: {e}"));
        let repaired = &plan.build;
        let new_ctl = repaired.components["control_dir"].clone();
        assert_ne!(new_ctl, existing.old_ctl, "same_tools={same_tools}: the plan uses the repaired Control");
        assert_eq!(new_ctl.parent(), Some(lib.root().join("components").as_path()));
        assert!(!journal.exists(), "same_tools={same_tools}: the journal is removed by the recovery");
        let manifest = plinth_engines::build_manifest::verify(&existing.dir).expect("the recovered build verifies");
        assert_eq!(manifest.upstream.release_tag, "v0.2.35");
        let expected_identity = if same_tools { old_identity.clone() } else { "strata-control 0.1.84".to_string() };
        assert_eq!(StrataAdapter::control_version_of(repaired).unwrap(), expected_identity, "same_tools={same_tools}");
        assert_eq!(adapter.gguf_inputs(repaired).unwrap().engine_version, expected_identity, "same_tools={same_tools}: conversion identity seen by the launch");
        if same_tools {
            let identity: serde_json::Value = serde_json::from_slice(&std::fs::read(&identity_path).unwrap()).unwrap();
            assert_eq!(identity["control_version"], old_identity, "the inherited identity survives the interruption and recovery");
        } else {
            assert!(!identity_path.exists(), "the old identity stays removed when the tools differ");
        }
        // A second plan sees the same healed state and downloads nothing.
        let again = adapter.plan(&model, &LaunchOptions::default()).unwrap();
        assert_eq!(again.build.components["control_dir"], new_ctl);
        assert_eq!(StrataAdapter::control_version_of(&again.build).unwrap(), expected_identity);
        let _ = t;
    }
}

/// An explicit build selection reads the same records as the default plan: it must recover the pending journal before
/// checking the build's Control requirement, not refuse the old Control on a half-written record.
#[test]
fn interrupted_repair_before_engine_json_recovers_on_explicit_build_selection() {
    let (_t, lib, _root, existing, model, old_identity, _label) = interrupted_repair_setup(true, true);
    assert_eq!(journal_entries(&lib).len(), 1);
    let adapter = StrataAdapter::new(lib.clone());
    let opts = LaunchOptions {
        build: Some(BuildRef { engine: EngineId::Strata, version: "0.1.84".into(), backend: Backend::HipRdna4 }),
        ..Default::default()
    };
    let plan = adapter.plan(&model, &opts).unwrap_or_else(|e| panic!("explicit selection recovers: {e}"));
    assert_ne!(plan.build.components["control_dir"], existing.old_ctl);
    assert_eq!(StrataAdapter::control_version_of(&plan.build).unwrap(), old_identity);
    assert!(journal_entries(&lib).is_empty());
}

/// Concurrent launch planners reading the same interrupted repair must serialize the recovery: all see one consistent
/// repaired build with the preserved identity, and the journal is applied once and removed.
#[test]
fn interrupted_repair_recovers_once_under_concurrent_launch_planning() {
    let (_t, lib, _root, existing, model, old_identity, _label) = interrupted_repair_setup(true, true);
    assert_eq!(journal_entries(&lib).len(), 1);
    let barrier = Arc::new(std::sync::Barrier::new(4));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let (lib, model, barrier) = (lib.clone(), model.clone(), barrier.clone());
        handles.push(thread::spawn(move || {
            barrier.wait();
            let adapter = StrataAdapter::new(lib);
            let plan = adapter.plan(&model, &LaunchOptions::default())?;
            let identity = StrataAdapter::control_version_of(&plan.build)?;
            Ok::<_, Error>((plan.build.components["control_dir"].clone(), identity))
        }));
    }
    let results: Vec<_> = handles.into_iter().map(|h| h.join().unwrap().unwrap_or_else(|e| panic!("concurrent plan: {e}"))).collect();
    for (ctl, identity) in &results {
        assert_ne!(ctl, &existing.old_ctl);
        assert_eq!(ctl.parent(), Some(lib.root().join("components").as_path()));
        assert_eq!(identity, &old_identity);
    }
    assert!(journal_entries(&lib).is_empty(), "the journal is removed once");
    plinth_engines::build_manifest::verify(&existing.dir).expect("the concurrently recovered build verifies");
    let repaired = engine_build::installed_from(&existing.dir).unwrap();
    assert_eq!(repaired.components["control_dir"], results[0].0);
}

/// When recovery itself fails (here an unreadable journal), direct launch and verification refuse the half-written build
/// with that reason instead of starting on old records, and the journal and the partial records are kept untouched so the
/// repair can still be recovered by hand or a later fix.
#[test]
fn an_unrecoverable_record_journal_refuses_launch_and_keeps_its_data() {
    let (_t, lib, _root, existing, model, old_identity, _label) = interrupted_repair_setup(true, true);
    let journals = journal_entries(&lib);
    assert_eq!(journals.len(), 1);
    let journal = journals[0].clone();
    std::fs::write(&journal, b"this is not a build-record journal").unwrap();
    let raw_engine_before = std::fs::read(existing.dir.join("engine.json")).unwrap();
    let raw_manifest_before = std::fs::read(existing.dir.join("plinth-build-manifest.json")).unwrap();
    let raw_identity_before = std::fs::read(existing.dir.join("derived-identity.json")).unwrap();

    let adapter = StrataAdapter::new(lib.clone());
    let err = adapter.plan(&model, &LaunchOptions::default()).expect_err("an unrecoverable journal refuses the plan").to_string();
    assert!(err.contains("build records") && err.contains("could not be recovered") && err.contains("record journal"), "{err}");
    assert_eq!(std::fs::read(&journal).unwrap(), b"this is not a build-record journal", "the journal is kept for recovery");
    assert_eq!(std::fs::read(existing.dir.join("engine.json")).unwrap(), raw_engine_before, "records are not touched");
    assert_eq!(std::fs::read(existing.dir.join("plinth-build-manifest.json")).unwrap(), raw_manifest_before);
    assert_eq!(std::fs::read(existing.dir.join("derived-identity.json")).unwrap(), raw_identity_before);
    assert!(engine_build::installed_from(&existing.dir).is_none(), "a lossy reader does not use the half-written build either");
    let verify_err = plinth_engines::build_manifest::verify(&existing.dir).expect_err("verify names the unrecovered journal");
    assert!(verify_err.contains("cannot be recovered") && verify_err.contains("record journal"), "{verify_err}");
    assert_eq!(std::fs::read(&journal).unwrap(), b"this is not a build-record journal", "verification keeps the journal too");
    let raw_identity: serde_json::Value = serde_json::from_slice(&raw_identity_before).unwrap();
    assert_eq!(raw_identity["control_version"], old_identity);
}

/// Importing over a destination whose previous record transaction cannot be recovered must fail before replacing any
/// installed record. In particular, an unreadable journal is not evidence that the destination is empty.
#[test]
fn damaged_journal_import_preserves_installed_records() {
    let (t, lib, _root, existing, _model, _old_identity, _label) = interrupted_repair_setup(true, true);
    let journal = journal_entries(&lib).remove(0);
    let bad_journal = b"not a valid build record journal";
    std::fs::write(&journal, bad_journal).unwrap();
    let record_before = std::fs::read(existing.dir.join("engine.json")).unwrap();
    let manifest_before = std::fs::read(existing.dir.join("plinth-build-manifest.json")).unwrap();

    let capture = t.path().join("external-capture.log");
    let (_archive, folder) = unified_q4_package("0.1.84", Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main"));
    let external = t.path().join("external-engine");
    for (rel, bytes) in folder {
        write_file(&external.join(rel), &bytes);
    }
    let control = t.path().join("external-control");
    control_folder(&control, "0.1.84", "external-control");
    let found = FoundBuild {
        engine: EngineId::Strata,
        version: "0.1.84".into(),
        backend: Backend::HipRdna4,
        root: external.clone(),
        server_exe: external.join(exe_name("strata")),
        commit: Some("synthetic-external".into()),
        origin: "isolated damaged-journal regression".into(),
        size_bytes: 0,
        components: BTreeMap::from([
            ("python".into(), control.join(control_python_rel())),
            ("control_dir".into(), control.clone()),
            ("release_json".into(), control.join("BUNDLE.json")),
            ("gguf_exe".into(), external.join(exe_name("strata"))),
        ]),
        recognition: Some("synthetic validated package".into()),
        missing: vec![],
    };
    let adapter = StrataAdapter::new(lib.clone());
    let err = adapter.import(&found, &NoProgress).expect_err("the unreadable target journal must refuse import").to_string();
    assert_eq!(std::fs::read(existing.dir.join("engine.json")).unwrap(), record_before, "a failed import must not replace engine.json");
    assert_eq!(std::fs::read(existing.dir.join("plinth-build-manifest.json")).unwrap(), manifest_before, "a failed import must not replace the manifest");
    assert_eq!(std::fs::read(journal).unwrap(), bad_journal, "the damaged journal is kept for diagnosis and recovery");
    assert!(err.contains("could not be recovered") && err.contains("record journal"), "{err}");
}

/// A damaged build is scoped to its own selection: an unrelated bad journal cannot block an explicitly selected healthy
/// build or the healthy active default, while explicitly choosing the damaged target still reports its recovery error.
#[test]
fn damaged_unselected_journal_does_not_block_healthy_launch() {
    let (_t, lib, root, existing, model, _old_identity, _label) = interrupted_repair_setup(true, true);
    let journal = journal_entries(&lib).remove(0);
    std::fs::write(&journal, b"not a valid build record journal").unwrap();
    let (healthy_name, _healthy_control) = install_old_0183(&lib, &root, Backend::HipRdna4);
    assert_eq!(healthy_name, "0.1.83-hip_rdna4");
    assert_ne!(existing.dir, lib.build_dir(EngineId::Strata, &healthy_name));
    let adapter = StrataAdapter::new(lib.clone());
    let healthy = BuildRef { engine: EngineId::Strata, version: "0.1.83".into(), backend: Backend::HipRdna4 };
    let explicit = adapter.plan(&model, &LaunchOptions { build: Some(healthy), ..Default::default() })
        .expect("an unrelated damaged journal must not block the explicitly selected healthy build");
    assert_eq!(explicit.build.build.version, "0.1.83");
    let default = adapter.plan(&model, &LaunchOptions::default()).expect("the healthy active default must still start");
    assert_eq!(default.build.build.version, "0.1.83");

    let damaged = BuildRef { engine: EngineId::Strata, version: "0.1.84".into(), backend: Backend::HipRdna4 };
    let record_before = std::fs::read(existing.dir.join("engine.json")).unwrap();
    let err = adapter.plan(&model, &LaunchOptions { build: Some(damaged), ..Default::default() })
        .expect_err("explicitly selecting the damaged target must name its error").to_string();
    assert!(err.contains("could not be recovered") && err.contains("record journal"), "{err}");
    assert_eq!(std::fs::read(existing.dir.join("engine.json")).unwrap(), record_before, "the failed selection changes no records");
}

/// A failed host restart after an in-place Control repair whose saved records CANNOT be restored (here the record save
/// path cannot read the previous caps record because a directory sits where the file belongs): the rollback must not be
/// reported as completed, the restoration failure must be exposed through rollback_error, the update report must not say
/// the update was not kept, and the repaired records, both Control folders, the engine files and the user's data must stay
/// in place and consistent for a later recovery.
#[tokio::test(flavor = "multi_thread")]
async fn failed_host_restart_reports_record_restore_failure_and_keeps_recoverable_data() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    let version = "0.1.84";
    let engine = unified_q4_package(version, Backend::HipRdna4, Some("0.1.84"), &capture, fake_engine(), Some("strata_on_main")).0;
    let old_label = "old-0183-tools";
    let old_mp = format!("# synthetic make_profile {old_label}\n").into_bytes();
    let existing = setup_existing_0184(&lib, &root, &capture, &engine, "v0.2.34", ChecksumTrust::GithubOfficial, old_label, &old_mp);
    let bundle = serde_json::json!({"schema_version": 1, "component": "strata-control", "version": "0.1.83"});
    write_file(&existing.old_ctl.join("BUNDLE.json"), &serde_json::to_vec(&bundle).unwrap());
    let old_ctl_before = snapshot_tree(&existing.old_ctl);
    let new_label = "new-0184-tools";
    let new_control = control_archive(version, new_label);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(listener, "v0.2.35", version, Backend::HipRdna4, &engine, &new_control, "0.1.84", Some("0.1.84"), new_label);
    let (u, _dl) = updater_for(&lib, &fx.base, files);
    let engine_files_before: BTreeMap<String, String> = snapshot_tree(&existing.dir)
        .into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json"))
        .collect();

    let gw = Gateway::start(GatewayConfig { listen: "127.0.0.1:0".parse().unwrap(), ..Default::default() }).await.unwrap();
    let host = EngineHost::new(lib.clone(), gw);
    let lib_for_plan = lib.clone();
    let mut adapter = common::FakeAdapter::new(&lib, "strata-host");
    adapter.derived_state_fn = Some(Arc::new(move || {
        let b = engine_build::installed_builds(&lib_for_plan, EngineId::Strata).into_iter().next()?;
        let v = b.components.get("release_json").and_then(|p| plinth_engines::control::control_version_from_release(p)).unwrap_or_default();
        (v != "0.1.83").then(|| "missing".to_string())
    }));
    let adapter: Arc<dyn EngineAdapter> = Arc::new(adapter);
    let model = common::dummy_model();
    let start = StartOptions { ready_timeout: Duration::from_secs(30), poll_interval: Duration::from_millis(50) };
    host.switch_to(adapter.clone(), &model, &LaunchOptions::default(), PresetId::Balanced, &HardwareFacts::default(), &start, &NoProgress)
        .await
        .unwrap();
    assert!(host.running().is_some(), "the model runs on the old Control");
    // Real filesystem fault: the previous caps record cannot be read during restore, so restore_build_records fails with
    // an I/O error and leaves the repaired records untouched. The old Control, engine files and user data are untouched.
    let caps_path = existing.dir.join("plinth-caps.json");
    if caps_path.exists() {
        let _ = std::fs::remove_file(&caps_path);
    }
    std::fs::create_dir(&caps_path).unwrap();

    let result = host.update_engine(&u, EngineId::Strata, &UpdateOptions::default(), IfRunning::StopUpdateRestart, &NoProgress).await.unwrap();
    let report = result.update.expect("update report");
    assert_eq!(result.restarted, Some(false), "the repaired build needs conversion and SmallRebuildOnly refuses");
    assert_eq!(result.rolled_back, Some(false), "the undo is incomplete and must not be reported as done: {:?}", result.rollback_error);
    let rollback_error = result.rollback_error.as_deref().expect("the record-restoration failure is exposed as rollback_error");
    assert!(rollback_error.contains("previous build records could not be restored"), "{rollback_error}");
    assert_eq!(report.outcome, UpdateOutcome::Updated, "the update is not falsely reported as undone: {}", report.message);
    assert_eq!(report.failed_step.as_deref(), Some("restart"));
    assert!(report.message.contains("could not be restored") && report.message.contains("could not be fully undone"), "{}", report.message);
    assert!(report.message.contains("previous build and Control are kept"), "{}", report.message);
    assert_eq!(result.old_build_restarted, Some(false), "the old model still needs the old Control records that could not be restored");
    assert!(result.old_build_restart_error.as_deref().is_some_and(|e| e.contains("SmallRebuildOnly") || e.contains("converted files") || e.contains("could not")), "{:?}", result.old_build_restart_error);

    // The repaired records stay consistent and usable, and no user or previous-build data was deleted.
    let repaired = engine_build::installed_from(&existing.dir).unwrap();
    let new_ctl = repaired.components["control_dir"].clone();
    assert_ne!(new_ctl, existing.old_ctl, "the repaired Control references remain in place");
    assert!(new_ctl.is_dir() && existing.old_ctl.is_dir(), "both the repaired and the previous Control folders are kept");
    plinth_engines::build_manifest::verify(&existing.dir).expect("the repaired build still verifies after the failed restore");
    assert_eq!(snapshot_tree(&existing.old_ctl), old_ctl_before, "the previous Control folder is untouched");
    let engine_files_after: BTreeMap<String, String> = snapshot_tree(&existing.dir)
        .into_iter()
        .filter(|(k, _)| !matches!(k.as_str(), "engine.json" | "plinth-build-manifest.json" | "plinth-caps.json" | "derived-identity.json" | "plinth-caps.json/.."))
        .filter(|(k, _)| !k.starts_with("plinth-caps.json/"))
        .collect();
    assert_eq!(engine_files_after, engine_files_before, "the engine files are untouched");
    assert_eq!(std::fs::read(&existing.user_file).unwrap(), existing.user_before, "user data survives the failed restore");
    assert!(existing.dir.is_dir(), "the build folder is kept");
    assert!(lib.engines_dir(EngineId::Strata).join("active.json").is_file(), "the active pointer is still readable");
    host.shutdown().await;
    let _ = t;
}

/// A multi-family Windows HIP archive must validate the requested backend against every gfx family
/// its signed manifest declares, not only the first one listed. The archive/feed here is synthetic
/// metadata and fixture content; no real engine archive is downloaded or run.
fn run_unified_update_with_manifest(
    target: Backend,
    arch_backend: &str,
    variant: &str,
    archs: &[&str],
    feature: Option<&str>,
    label: &str,
) -> (tempfile::TempDir, Library, plinth_engines::update::UpdateReport) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("lib");
    let lib = Library::new(root.clone());
    let capture = t.path().join("capture.log");
    install_old_0183(&lib, &root, target);
    let (engine, _) = unified_q4_package_parts(
        "0.1.84",
        arch_backend,
        variant,
        archs,
        Some("0.1.84"),
        &capture,
        fake_engine(),
        feature,
    );
    let control = control_archive("0.1.84", "0184");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let (fx, files) = publish_release(
        listener,
        "v0.2.34",
        "0.1.84",
        target,
        &engine,
        &control,
        "0.1.84",
        Some("0.1.84"),
        label,
    );
    let (u, _dl) = updater_for(&lib, &fx.base, files);
    let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
    (t, lib, report)
}

#[test]
fn unified_hip_multi_family_update_matches_any_declared_family_in_any_order_and_rejects_bad_manifests() {
    // RDNA 4 requested, while the archive lists RDNA 2 first: accepted through its declared gfx1201
    // family, and the installed record keeps the requested RDNA 4 backend.
    let (_t, lib, report) = run_unified_update_with_manifest(
        Backend::HipRdna4, "hip", "rx9070", &["gfx1030", "gfx1201"], Some("strata_on_main"), "rdna4-second",
    );
    assert_eq!(report.outcome, UpdateOutcome::Updated, "{}", report.message);
    assert_eq!(report.backend, Some(Backend::HipRdna4));
    let new_dir = lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna4");
    let installed = engine_build::installed_from(&new_dir).expect("multi-family update installed its record");
    assert_eq!(installed.build.backend, Backend::HipRdna4);
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(new_dir.join("engine.json")).unwrap()).unwrap();
    assert_eq!(json["backend"], "hip_rdna4", "{json}");

    // Order swapped: RDNA 2 requested, while the archive lists RDNA 4 first. Its declared gfx1030
    // family matches the requested backend and the persisted record stays RDNA 2.
    let (_t, lib, report) = run_unified_update_with_manifest(
        Backend::HipRdna2, "hip", "rdna2", &["gfx1201", "gfx1030"], Some("strata_on_main"), "rdna2-second",
    );
    assert_eq!(report.outcome, UpdateOutcome::Updated, "{}", report.message);
    assert_eq!(report.backend, Some(Backend::HipRdna2));
    let installed = engine_build::installed_from(&lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna2")).expect("swapped-order update installed its record");
    assert_eq!(installed.build.backend, Backend::HipRdna2);

    // The old dedicated package shape (one family, rx9070 variant) stays compatible.
    let (_t, lib, report) = run_unified_update_with_manifest(
        Backend::HipRdna4, "hip", "rx9070", &["gfx1200", "gfx1201"], Some("strata_on_main"), "old-dedicated",
    );
    assert_eq!(report.outcome, UpdateOutcome::Updated, "{}", report.message);
    assert_eq!(report.backend, Some(Backend::HipRdna4));
    assert!(lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna4").exists());

    // Missing target family: target RDNA 4 but archive declares only RDNA 2 and RDNA 3.
    let (_t, lib, report) = run_unified_update_with_manifest(
        Backend::HipRdna4, "hip", "rx9070", &["gfx1030", "gfx1100"], Some("strata_on_main"), "missing-rdna4",
    );
    assert_eq!(report.outcome, UpdateOutcome::Failed, "{}", report.message);
    assert_eq!(report.failed_step.as_deref(), Some("unpack"), "{}", report.message);
    assert!(report.message.contains("declares") && report.message.contains("RDNA 4"), "{}", report.message);
    assert_eq!(report.active_version.as_deref(), Some("0.1.83"));
    assert_eq!(engine_build::installed_builds(&lib, EngineId::Strata)[0].build.version, "0.1.83");
    assert!(!lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna4").exists());

    // Wrong backend: target RDNA 4 but the archive declares CUDA 13 instead of HIP.
    let (_t, lib, report) = run_unified_update_with_manifest(
        Backend::HipRdna4, "cuda", "cuda13", &["sm_89"], Some("strata_on_main"), "wrong-cuda",
    );
    assert_eq!(report.outcome, UpdateOutcome::Failed, "{}", report.message);
    assert_eq!(report.failed_step.as_deref(), Some("unpack"), "{}", report.message);
    assert!(report.message.contains("declares") && report.message.contains("CUDA 13"), "{}", report.message);
    assert_eq!(report.active_version.as_deref(), Some("0.1.83"));
    assert_eq!(engine_build::installed_builds(&lib, EngineId::Strata)[0].build.version, "0.1.83");
    assert!(!lib.build_dir(EngineId::Strata, "0.1.84-hip_rdna4").exists());
}

fn minimal_installed_strata(lib: &Library, mode: InstallMode, version: &str) -> PathBuf {
    let dir_name = format!("{version}-hip_rdna4");
    let dir = lib.engines_dir(EngineId::Strata).join(&dir_name);
    let exe = exe_name("strata");
    write_file(&dir.join(&exe), &fake_engine());
    let meta = BuildMeta {
        build: BuildRef { engine: EngineId::Strata, version: version.into(), backend: Backend::HipRdna4 },
        commit: Some(format!("synthetic-{version}")),
        server_exe_rel: PathBuf::from(&exe),
        linked_components: vec![],
        external_components: vec![],
        library_components: vec![],
        imported_from: PathBuf::from("synthetic-place"),
    };
    engine_build::write_engine_json(&dir, &meta, mode, mode == InstallMode::Downloaded).unwrap();
    active::write(lib, EngineId::Strata, &dir_name, None, "synthetic prerelease ordering fixture").unwrap();
    dir
}

/// The installed build's package version and the feed candidate must use the same Strata component order.
/// These fixtures mark the installed build Referenced (so companion repair cannot mask update_available),
/// or Downloaded with a missing companion only for the same-version repair checks.
#[test]
fn strata_installed_prerelease_order_controls_update_available_and_already_latest() {
    // A. Installed 0.1.89-rc.1, candidate final 0.1.89: the final build is an update.
    {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root);
        let rc_dir = minimal_installed_strata(&lib, InstallMode::Referenced, "0.1.89-rc.1");
        let capture = t.path().join("capture.log");
        let (engine, _) = unified_q4_package("0.1.89", Backend::HipRdna4, None, &capture, fake_engine(), Some("strata_on_main"));
        let control = control_archive("0.1.89", "0189-final");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.38", "0.1.89", Backend::HipRdna4, &engine, &control, "0.1.89", None, "0189-final");
        let (u, _dl) = updater_for(&lib, &fx.base, files);
        let info = u.check(EngineId::Strata, true);
        assert_eq!(info.installed_version.as_deref(), Some("0.1.89-rc.1"));
        assert_eq!(info.latest_version.as_deref(), Some("0.1.89"));
        assert!(!info.control_repair, "Referenced fixture must not trigger companion repair");
        assert!(info.problem.is_none() && info.blocked.is_none(), "check fixture is otherwise clean: {:?} {:?}", info.problem, info.blocked);
        assert!(info.update_available, "final 0.1.89 must be offered over installed 0.1.89-rc.1");
        let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(report.outcome, UpdateOutcome::Updated, "{}", report.message);
        assert_eq!(report.active_version.as_deref(), Some("0.1.89"));
        assert!(rc_dir.exists(), "the previous RC build folder is kept");
        assert!(lib.build_dir(EngineId::Strata, "0.1.89-hip_rdna4").exists());
    }
    // B. Installed final 0.1.89, feed candidate 0.1.89-rc.1: never offered and never a downgrade.
    {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root);
        minimal_installed_strata(&lib, InstallMode::Referenced, "0.1.89");
        let capture = t.path().join("capture.log");
        let (engine, _) = unified_q4_package("0.1.89-rc.1", Backend::HipRdna4, None, &capture, fake_engine(), Some("strata_on_main"));
        let control = control_archive("0.1.89-rc.1", "0189-rc");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.38", "0.1.89-rc.1", Backend::HipRdna4, &engine, &control, "0.1.89-rc.1", None, "0189-rc");
        let (u, dl) = updater_for(&lib, &fx.base, files);
        let info = u.check(EngineId::Strata, true);
        assert_eq!(info.installed_version.as_deref(), Some("0.1.89"));
        assert_eq!(info.latest_version.as_deref(), Some("0.1.89-rc.1"));
        assert!(!info.control_repair, "Referenced fixture must not trigger companion repair");
        assert!(!info.update_available, "a same-base RC must not be offered over final 0.1.89");
        let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(report.outcome, UpdateOutcome::AlreadyLatest, "{}", report.message);
        assert_eq!(report.active_version.as_deref(), Some("0.1.89"));
        assert!(dl.requested.lock().unwrap().is_empty(), "AlreadyLatest downloads nothing");
        assert!(!lib.build_dir(EngineId::Strata, "0.1.89-rc.1-hip_rdna4").exists(), "the RC build was not installed");
    }
    // C. Same-version companion repair is still recognised for installed final 0.1.89 + target final 0.1.89.
    {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root);
        minimal_installed_strata(&lib, InstallMode::Downloaded, "0.1.89");
        let capture = t.path().join("capture.log");
        let (engine, _) = unified_q4_package("0.1.89", Backend::HipRdna4, None, &capture, fake_engine(), Some("strata_on_main"));
        let control = control_archive("0.1.89", "0189-repair");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.38", "0.1.89", Backend::HipRdna4, &engine, &control, "0.1.89", None, "0189-repair");
        let (u, _dl) = updater_for(&lib, &fx.base, files);
        let info = u.check(EngineId::Strata, true);
        assert_eq!(info.installed_version.as_deref(), Some("0.1.89"));
        assert_eq!(info.latest_version.as_deref(), Some("0.1.89"));
        assert!(info.control_repair, "same final version with a missing companion is still a real same-version repair");
        assert!(info.update_available, "same-version repair path remains available");
    }
    // D. Downloaded installed final with missing companion + target RC is not a same-version repair.
    {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("lib");
        let lib = Library::new(root);
        minimal_installed_strata(&lib, InstallMode::Downloaded, "0.1.89");
        let capture = t.path().join("capture.log");
        let (engine, _) = unified_q4_package("0.1.89-rc.1", Backend::HipRdna4, None, &capture, fake_engine(), Some("strata_on_main"));
        let control = control_archive("0.1.89-rc.1", "0189-rc-downloaded");
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let (fx, files) = publish_release(listener, "v0.2.38", "0.1.89-rc.1", Backend::HipRdna4, &engine, &control, "0.1.89-rc.1", None, "0189-rc-downloaded");
        let (u, dl) = updater_for(&lib, &fx.base, files);
        let info = u.check(EngineId::Strata, true);
        assert!(!info.control_repair, "an RC is not the same version as installed final 0.1.89");
        assert!(!info.update_available, "no downgrade to a same-base RC");
        let report = u.update(EngineId::Strata, &UpdateOptions::default(), &NoProgress).unwrap();
        assert_eq!(report.outcome, UpdateOutcome::AlreadyLatest, "{}", report.message);
        assert_eq!(report.active_version.as_deref(), Some("0.1.89"));
        assert!(dl.requested.lock().unwrap().is_empty(), "AlreadyLatest downloads nothing");
    }
}
